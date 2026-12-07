use crate::{
    capacity,
    collectors::pdh::wide,
    config::{Config, HistoryMode},
    i18n::{LANGUAGE_NAMES, LANGUAGES, Text},
    model::*,
    recorder::Status,
    theme::{self, Kind, Theme},
    tray::Command,
};
use anyhow::Result;
use std::{
    path::PathBuf,
    sync::{Arc, Mutex, mpsc::SyncSender},
};
use windows::Win32::UI::{Input::KeyboardAndMouse::EnableWindow, Shell::Common::COMDLG_FILTERSPEC};
use windows::{
    Win32::{
        Foundation::*,
        Graphics::Gdi::*,
        System::LibraryLoader::GetModuleHandleW,
        UI::{Controls::*, HiDpi::GetDpiForWindow, WindowsAndMessaging::*},
    },
    core::{PCWSTR, PWSTR, w},
};
#[path = "node_editor_win.rs"]
mod node_editor_win;
#[path = "workbench_window.rs"]
mod workbench_window;

unsafe fn send(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    unsafe { SendMessageW(hwnd, msg, Some(wp), Some(lp)) }
}
pub const SOURCE_KEYS: [&str; 14] = [
    "cpu_total",
    "cpu_cores",
    "memory",
    "disks",
    "process_cpu",
    "process_memory",
    "process_io",
    "window_response",
    "frames",
    "gpu",
    "gpu_details",
    "dpc",
    "dpc_events",
    "boot",
];
pub const TRAY_KEYS: [&str; 7] = [
    "tray_status",
    "cpu_total",
    "memory",
    "gpu",
    "disks",
    "dpc",
    "window_response",
];
pub const CONFIG_CHANGED: u32 = WM_APP + 10;
const ANALYSIS_CLOSED: u32 = WM_APP + 11;
const TBM_GETPOS: u32 = WM_USER;

/// Route modeless analysis controls through the same dialog keyboard navigation.
///
/// # Safety
/// Must run on the thread that owns the panel and its analysis window.
pub unsafe fn dialog_message(panel: HWND, message: &MSG) -> bool {
    unsafe {
        if !IsWindow(Some(panel)).as_bool() {
            return false;
        }
        let pointer = GetWindowLongPtrW(panel, GWLP_USERDATA) as *const State;
        let analysis = pointer
            .as_ref()
            .map(|state| state.analysis_window)
            .unwrap_or_default();
        dialog_target(panel, analysis, message.hwnd)
            .is_some_and(|target| IsDialogMessageW(target, message).as_bool())
    }
}
unsafe fn dialog_target(panel: HWND, analysis: HWND, source: HWND) -> Option<HWND> {
    unsafe {
        [analysis, panel].into_iter().find(|&target| {
            IsWindow(Some(target)).as_bool()
                && (source == target || IsChild(target, source).as_bool())
        })
    }
}
struct Surface {
    dc: HDC,
    bitmap: HBITMAP,
    previous: HGDIOBJ,
    width: i32,
    height: i32,
}
impl Surface {
    unsafe fn new(target: HDC, width: i32, height: i32) -> Option<Self> {
        unsafe {
            let dc = CreateCompatibleDC(Some(target));
            if dc.is_invalid() {
                return None;
            }
            let bitmap = CreateCompatibleBitmap(target, width.max(1), height.max(1));
            if bitmap.is_invalid() {
                let _ = DeleteDC(dc);
                return None;
            }
            let previous = SelectObject(dc, HGDIOBJ(bitmap.0));
            Some(Self {
                dc,
                bitmap,
                previous,
                width,
                height,
            })
        }
    }
}
impl Drop for Surface {
    fn drop(&mut self) {
        unsafe {
            SelectObject(self.dc, self.previous);
            let _ = DeleteObject(HGDIOBJ(self.bitmap.0));
            let _ = DeleteDC(self.dc);
        }
    }
}
pub use crate::dashboard::{Dashboard, Point, envelope};

struct State {
    shared: Arc<Mutex<Dashboard>>,
    sender: SyncSender<Command>,
    text: Text,
    page: usize,
    font: HFONT,
    small_font: HFONT,
    fonts: theme::Fonts,
    controls: Vec<(HWND, usize)>,
    checks: Vec<HWND>,
    tray_checks: Vec<HWND>,
    tray_preview: HWND,
    preview_width: i32,
    mode: HWND,
    budget: HWND,
    retention: HWND,
    language: HWND,
    footer: HWND,
    list: HWND,
    paths: Vec<PathBuf>,
    rows: Vec<String>,
    incident_rows: std::collections::HashMap<PathBuf, (std::time::SystemTime, u64, String)>,
    tooltip: HWND,
    help_texts: Vec<Vec<u16>>,
    incident: Vec<Point>,
    selected_header: Option<Incident>,
    selected_insight: Option<crate::incident_analysis::IncidentInsight>,
    mango_view: bool,
    importing: Option<std::sync::mpsc::Receiver<Result<Option<PathBuf>>>>,
    saving_png: Option<std::sync::mpsc::Receiver<Result<Option<PathBuf>>>>,
    copied_until: Option<std::time::Instant>,
    saved_png_until: Option<std::time::Instant>,
    card_preview: Option<(HBITMAP, i32, i32)>,
    incident_message: Option<&'static str>,
    dpi: i32,
    last_incident_refresh: std::time::Instant,
    shown: [bool; 8],
    surface: Option<Surface>,
    theme: Theme,
    details_window: HWND,
    details_edit: HWND,
    analysis_window: HWND,
    node_window: HWND,
    updater: stutter_watch::updater::UpdateController,
    autostart_check: HWND,
    auto_update_check: HWND,
    update_status_label: HWND,
    banner_label: HWND,
    banner_action: HWND,
    banner_dismiss: HWND,
}
impl Drop for State {
    fn drop(&mut self) {
        unsafe {
            if let Some((bmp, _, _)) = self.card_preview.take() {
                let _ = DeleteObject(HGDIOBJ(bmp.0));
            }
            let _ = DeleteObject(HGDIOBJ(self.font.0));
            let _ = DeleteObject(HGDIOBJ(self.small_font.0));
        }
        let mut d = self.shared.lock().unwrap_or_else(|p| p.into_inner());
        d.visible = false;
    }
}

pub fn open(shared: Arc<Mutex<Dashboard>>, sender: SyncSender<Command>) -> Result<HWND> {
    unsafe {
        let instance = HINSTANCE(GetModuleHandleW(None)?.0);
        let class = w!("stutter-watch-panel");
        let _ = RegisterClassW(&WNDCLASSW {
            lpfnWndProc: Some(window_proc),
            hInstance: instance,
            lpszClassName: class,
            hIcon: LoadIconW(Some(instance), PCWSTR(std::ptr::without_provenance(1)))
                .unwrap_or_default(),
            hCursor: LoadCursorW(None, IDC_ARROW)?,
            ..Default::default()
        });
        let config = shared
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .config
            .clone();
        let state = Box::new(State {
            shared: Arc::clone(&shared),
            sender,
            text: Text::new(&config.language),
            page: 0,
            font: HFONT::default(),
            small_font: HFONT::default(),
            fonts: theme::Fonts::new(),
            controls: Vec::new(),
            checks: Vec::new(),
            tray_checks: Vec::new(),
            tray_preview: HWND::default(),
            preview_width: 220,
            mode: HWND::default(),
            budget: HWND::default(),
            retention: HWND::default(),
            language: HWND::default(),
            footer: HWND::default(),
            list: HWND::default(),
            paths: Vec::new(),
            rows: Vec::new(),
            incident_rows: std::collections::HashMap::new(),
            tooltip: HWND::default(),
            help_texts: Vec::new(),
            incident: Vec::new(),
            selected_header: None,
            selected_insight: None,
            mango_view: false,
            importing: None,
            saving_png: None,
            copied_until: None,
            saved_png_until: None,
            card_preview: None,
            incident_message: None,
            dpi: 96,
            last_incident_refresh: std::time::Instant::now(),
            shown: [true; 8],
            surface: None,
            theme: Theme::new(),
            details_window: HWND::default(),
            analysis_window: HWND::default(),
            node_window: HWND::default(),
            details_edit: HWND::default(),
            updater: stutter_watch::updater::UpdateController::default(),
            autostart_check: HWND::default(),
            auto_update_check: HWND::default(),
            update_status_label: HWND::default(),
            banner_label: HWND::default(),
            banner_action: HWND::default(),
            banner_dismiss: HWND::default(),
        });
        let raw = Box::into_raw(state);
        let result = CreateWindowExW(
            WINDOW_EX_STYLE::default(),
            class,
            PCWSTR(wide(crate::branding::NAME).as_ptr()),
            WS_OVERLAPPEDWINDOW | WS_CLIPCHILDREN,
            CW_USEDEFAULT,
            CW_USEDEFAULT,
            1120,
            800,
            None,
            None,
            Some(instance),
            Some(raw.cast()),
        );
        let hwnd = match result {
            Ok(hwnd) => hwnd,
            Err(e) => {
                drop(Box::from_raw(raw));
                return Err(e.into());
            }
        };
        (*raw).theme.titlebar(hwnd);
        theme::window_icon(hwnd);
        (*raw).dpi = GetDpiForWindow(hwnd) as i32;
        let mut monitor = MONITORINFO {
            cbSize: std::mem::size_of::<MONITORINFO>() as u32,
            ..Default::default()
        };
        if GetMonitorInfoW(
            MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST),
            &mut monitor,
        )
        .as_bool()
        {
            let k = (*raw).dpi as f64 / 96.0;
            let width = (1120.0 * k) as i32;
            let height = (800.0 * k) as i32;
            let _ = SetWindowPos(
                hwnd,
                None,
                monitor.rcWork.left
                    + (monitor.rcWork.right
                        - monitor.rcWork.left
                        - width.min(monitor.rcWork.right - monitor.rcWork.left))
                        / 2,
                monitor.rcWork.top
                    + (monitor.rcWork.bottom
                        - monitor.rcWork.top
                        - height.min(monitor.rcWork.bottom - monitor.rcWork.top))
                        / 2,
                width.min(monitor.rcWork.right - monitor.rcWork.left),
                height.min(monitor.rcWork.bottom - monitor.rcWork.top),
                SWP_NOZORDER | SWP_NOACTIVATE,
            );
        }
        (*raw).font = (*raw)
            .fonts
            .font(crate::design::BODY_SIZE, (*raw).dpi, &config.language);
        (*raw).small_font =
            (*raw)
                .fonts
                .font(crate::design::SMALL_SIZE, (*raw).dpi, &config.language);
        setup(hwnd, &mut *raw);
        (*raw).updater.maybe_auto_check(&config.updates);
        update_banner_ui(hwnd, &mut *raw);
        layout(hwnd, &mut *raw);
        refresh(&mut *raw);
        (*raw)
            .shared
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .visible = true;
        let _ = SetTimer(Some(hwnd), 1, 500, None);
        let _ = ShowWindow(hwnd, SW_SHOW);
        // A launcher may set STARTF_USESHOWWINDOW/SW_HIDE for the console.
        // Explicitly show this window independently of that first-call override.
        let _ = SetWindowPos(
            hwnd,
            None,
            0,
            0,
            0,
            0,
            SWP_NOMOVE | SWP_NOSIZE | SWP_NOZORDER | SWP_SHOWWINDOW,
        );
        let _ = SetForegroundWindow(hwnd);
        Ok(hwnd)
    }
}
unsafe fn control(
    hwnd: HWND,
    s: &mut State,
    class: PCWSTR,
    label: &str,
    id: usize,
    style: WINDOW_STYLE,
    page: usize,
) -> HWND {
    unsafe {
        let text = wide(label);
        let c = CreateWindowExW(
            WINDOW_EX_STYLE::default(),
            class,
            PCWSTR(text.as_ptr()),
            WS_CHILD | WS_VISIBLE | style,
            0,
            0,
            0,
            0,
            Some(hwnd),
            Some(HMENU(id as *mut _)),
            None,
            None,
        )
        .unwrap_or_default();
        let _ = send(c, WM_SETFONT, WPARAM(s.font.0 as usize), LPARAM(1));
        if class.to_string().is_ok_and(|name| name == "BUTTON") {
            s.theme.attach(
                c,
                if style.0 & 15 == BS_AUTOCHECKBOX as u32 {
                    Kind::Checkbox
                } else {
                    Kind::Button
                },
                s.font,
            );
        } else if class.to_string().is_ok_and(|name| name == "COMBOBOX") {
            s.theme.attach(c, Kind::Combo, s.font);
        }
        s.controls.push((c, page));
        c
    }
}
unsafe fn setup(hwnd: HWND, s: &mut State) {
    unsafe {
        let language = s
            .shared
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .config
            .language
            .clone();
        let labels = Text::new(&language);
        for (i, key) in ["live", "data", "incidents", "settings"].iter().enumerate() {
            control(
                hwnd,
                s,
                w!("BUTTON"),
                labels.get(key),
                10 + i,
                WS_TABSTOP,
                usize::MAX,
            );
        }
        control(
            hwnd,
            s,
            w!("BUTTON"),
            labels.get("mark"),
            20,
            WS_TABSTOP,
            usize::MAX,
        );
        control(
            hwnd,
            s,
            w!("BUTTON"),
            labels.get("pause"),
            21,
            WS_TABSTOP,
            usize::MAX,
        );
        control(
            hwnd,
            s,
            w!("BUTTON"),
            labels.get("quit"),
            22,
            WS_TABSTOP,
            usize::MAX,
        );
        s.footer = control(hwnd, s, w!("STATIC"), "", 31, WINDOW_STYLE(0), usize::MAX);
        s.tooltip = CreateWindowExW(
            WS_EX_TOPMOST,
            TOOLTIPS_CLASSW,
            None,
            WINDOW_STYLE(TTS_ALWAYSTIP | TTS_NOPREFIX),
            CW_USEDEFAULT,
            CW_USEDEFAULT,
            CW_USEDEFAULT,
            CW_USEDEFAULT,
            Some(hwnd),
            None,
            None,
            None,
        )
        .unwrap_or_default();
        send(
            s.tooltip,
            TTM_SETMAXTIPWIDTH,
            WPARAM(0),
            LPARAM(360 * s.dpi as isize / 96),
        );
        send(
            s.tooltip,
            TTM_SETDELAYTIME,
            WPARAM(TTDT_INITIAL as usize),
            LPARAM(350),
        );
        for (i, label) in [
            "CPU",
            labels.get("memory"),
            labels.get("linux_read"),
            "Present API",
            "UI",
            "DPC",
            "ISR",
            labels.get("linux_write"),
        ]
        .iter()
        .enumerate()
        {
            let c = control(
                hwnd,
                s,
                w!("BUTTON"),
                label,
                400 + i,
                WS_TABSTOP | WINDOW_STYLE(BS_AUTOCHECKBOX as u32),
                4,
            );
            send(c, BM_SETCHECK, WPARAM(1), LPARAM(0));
        }
        let config = s
            .shared
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .config
            .clone();
        control(
            hwnd,
            s,
            w!("STATIC"),
            labels.get("collect_hint"),
            40,
            WINDOW_STYLE(0),
            1,
        );
        for (i, key) in SOURCE_KEYS.iter().enumerate() {
            let c = control(
                hwnd,
                s,
                w!("BUTTON"),
                labels.get(key),
                100 + i,
                WINDOW_STYLE(BS_AUTOCHECKBOX as u32) | WS_TABSTOP,
                1,
            );
            let _ = send(
                c,
                BM_SETCHECK,
                WPARAM(usize::from(config.collection.flags()[i])),
                LPARAM(0),
            );
            s.checks.push(c);
            let help = control(
                hwnd,
                s,
                w!("STATIC"),
                "ⓘ",
                500 + i,
                WINDOW_STYLE(windows::Win32::System::SystemServices::SS_NOTIFY.0),
                1,
            );
            s.help_texts.push(wide(labels.get(&format!("help_{key}"))));
            let info = TTTOOLINFOW {
                cbSize: std::mem::size_of::<TTTOOLINFOW>() as u32,
                uFlags: TTF_IDISHWND | TTF_SUBCLASS,
                hwnd,
                uId: help.0 as usize,
                lpszText: PWSTR(s.help_texts[i].as_mut_ptr()),
                ..Default::default()
            };
            send(
                s.tooltip,
                TTM_ADDTOOLW,
                WPARAM(0),
                LPARAM((&info as *const TTTOOLINFOW) as isize),
            );
        }
        control(
            hwnd,
            s,
            w!("STATIC"),
            labels.get("history_mode"),
            46,
            WINDOW_STYLE(0),
            1,
        );
        s.mode = control(
            hwnd,
            s,
            w!("COMBOBOX"),
            "",
            200,
            WINDOW_STYLE((CBS_DROPDOWNLIST | CBS_OWNERDRAWFIXED | CBS_HASSTRINGS) as u32)
                | WS_TABSTOP,
            1,
        );
        for key in ["lossless", "summary"] {
            let text = wide(s.text.get(key));
            send(
                s.mode,
                CB_ADDSTRING,
                WPARAM(0),
                LPARAM(text.as_ptr() as isize),
            );
        }
        send(
            s.mode,
            CB_SETCURSEL,
            WPARAM(usize::from(config.history.mode == HistoryMode::Summary)),
            LPARAM(0),
        );
        control(
            hwnd,
            s,
            w!("STATIC"),
            labels.get("budget"),
            42,
            WINDOW_STYLE(0),
            1,
        );
        s.budget = control(
            hwnd,
            s,
            w!("EDIT"),
            &budget_text(config.history.ordinary_budget_bytes),
            201,
            WS_BORDER | WS_TABSTOP,
            1,
        );
        control(
            hwnd,
            s,
            w!("STATIC"),
            labels.get("retention"),
            43,
            WINDOW_STYLE(0),
            1,
        );
        s.retention = control(
            hwnd,
            s,
            w!("EDIT"),
            &config.history.retention_hours.to_string(),
            202,
            WS_BORDER | WS_TABSTOP | WINDOW_STYLE(ES_NUMBER as u32),
            1,
        );
        control(
            hwnd,
            s,
            w!("STATIC"),
            labels.get("language"),
            47,
            WINDOW_STYLE(0),
            3,
        );
        s.language = control(
            hwnd,
            s,
            w!("COMBOBOX"),
            "",
            203,
            WINDOW_STYLE(
                (CBS_DROPDOWNLIST | CBS_OWNERDRAWFIXED | CBS_HASSTRINGS | CBS_NOINTEGRALHEIGHT)
                    as u32,
            ) | WS_TABSTOP
                | WS_VSCROLL,
            3,
        );
        for name in LANGUAGE_NAMES {
            let text = wide(name);
            send(
                s.language,
                CB_ADDSTRING,
                WPARAM(0),
                LPARAM(text.as_ptr() as isize),
            );
        }
        send(
            s.language,
            CB_SETCURSEL,
            WPARAM(
                LANGUAGES
                    .iter()
                    .position(|&l| l == config.language)
                    .unwrap_or(0),
            ),
            LPARAM(0),
        );
        control(
            hwnd,
            s,
            w!("BUTTON"),
            labels.get("apply"),
            204,
            WS_TABSTOP | WINDOW_STYLE(BS_DEFPUSHBUTTON as u32),
            1,
        );
        control(
            hwnd,
            s,
            w!("BUTTON"),
            labels.get("details"),
            205,
            WS_TABSTOP,
            1,
        );
        control(
            hwnd,
            s,
            w!("STATIC"),
            labels.get("incident_hint"),
            45,
            WINDOW_STYLE(0),
            2,
        );
        control(
            hwnd,
            s,
            w!("BUTTON"),
            labels.get("import_mangohud"),
            301,
            WS_TABSTOP,
            2,
        );
        let copy_btn = control(
            hwnd,
            s,
            w!("BUTTON"),
            labels.get("copy_summary"),
            302,
            WS_TABSTOP,
            2,
        );
        let _ = EnableWindow(copy_btn, false);
        let png_btn = control(
            hwnd,
            s,
            w!("BUTTON"),
            labels.get("save_png"),
            303,
            WS_TABSTOP,
            2,
        );
        let _ = EnableWindow(png_btn, false);
        control(
            hwnd,
            s,
            w!("STATIC"),
            labels.get("copied"),
            304,
            WINDOW_STYLE(0),
            2,
        );
        control(
            hwnd,
            s,
            w!("BUTTON"),
            labels.get("analysis_workspace"),
            305,
            WS_TABSTOP,
            2,
        );
        s.list = control(
            hwnd,
            s,
            w!("LISTBOX"),
            "",
            300,
            WS_BORDER
                | WS_VSCROLL
                | WS_TABSTOP
                | WINDOW_STYLE((LBS_NOTIFY | LBS_NOINTEGRALHEIGHT) as u32),
            2,
        );
        send(
            s.mode,
            CB_SETITEMHEIGHT,
            WPARAM(usize::MAX),
            LPARAM((26 * s.dpi / 96) as isize),
        );
        send(
            s.language,
            CB_SETITEMHEIGHT,
            WPARAM(usize::MAX),
            LPARAM((26 * s.dpi / 96) as isize),
        );
        control(
            hwnd,
            s,
            w!("STATIC"),
            labels.get("tray_choose"),
            610,
            WINDOW_STYLE(0),
            3,
        );
        for (i, key) in TRAY_KEYS.iter().enumerate() {
            let c = control(
                hwnd,
                s,
                w!("BUTTON"),
                labels.get(key),
                600 + i,
                WINDOW_STYLE(BS_AUTOCHECKBOX as u32) | WS_TABSTOP,
                3,
            );
            send(
                c,
                BM_SETCHECK,
                WPARAM(usize::from(config.tray_display.flags()[i])),
                LPARAM(0),
            );
            s.tray_checks.push(c);
        }
        control(
            hwnd,
            s,
            w!("BUTTON"),
            labels.get("apply"),
            612,
            WS_TABSTOP,
            3,
        );
        control(
            hwnd,
            s,
            w!("STATIC"),
            labels.get("tray_preview"),
            613,
            WINDOW_STYLE(0),
            3,
        );
        s.tray_preview = control(hwnd, s, w!("STATIC"), "", 614, WINDOW_STYLE(0), 3);
        s.theme.attach(s.tray_preview, Kind::Preview, s.font);
        control(
            hwnd,
            s,
            w!("STATIC"),
            labels.get("settings_general"),
            620,
            WINDOW_STYLE(0),
            3,
        );
        let autostart_on = s.shared.lock().unwrap_or_else(|p| p.into_inner()).autostart;
        s.autostart_check = control(
            hwnd,
            s,
            w!("BUTTON"),
            labels.get("autostart"),
            621,
            WINDOW_STYLE(BS_AUTOCHECKBOX as u32) | WS_TABSTOP,
            3,
        );
        send(
            s.autostart_check,
            BM_SETCHECK,
            WPARAM(usize::from(autostart_on)),
            LPARAM(0),
        );
        control(
            hwnd,
            s,
            w!("BUTTON"),
            labels.get("logs"),
            622,
            WS_TABSTOP,
            3,
        );
        control(
            hwnd,
            s,
            w!("BUTTON"),
            labels.get("report"),
            623,
            WS_TABSTOP,
            3,
        );
        control(
            hwnd,
            s,
            w!("BUTTON"),
            labels.get("export_log_report"),
            657,
            WS_TABSTOP,
            3,
        );
        control(
            hwnd,
            s,
            w!("STATIC"),
            labels.get("settings_updates"),
            624,
            WINDOW_STYLE(0),
            3,
        );
        s.auto_update_check = control(
            hwnd,
            s,
            w!("BUTTON"),
            labels.get("updates_auto_check"),
            625,
            WINDOW_STYLE(BS_AUTOCHECKBOX as u32) | WS_TABSTOP,
            3,
        );
        send(
            s.auto_update_check,
            BM_SETCHECK,
            WPARAM(usize::from(config.updates.auto_check)),
            LPARAM(0),
        );
        control(
            hwnd,
            s,
            w!("BUTTON"),
            labels.get("updates_check_now"),
            626,
            WS_TABSTOP,
            3,
        );
        s.update_status_label = control(
            hwnd,
            s,
            w!("STATIC"),
            &format!("v{}", env!("CARGO_PKG_VERSION")),
            627,
            WINDOW_STYLE(0),
            3,
        );
        control(
            hwnd,
            s,
            w!("STATIC"),
            labels.get("settings_hud"),
            630,
            WINDOW_STYLE(0),
            3,
        );
        for (cid, key, checked) in [
            (631, "hud_enabled", config.hud.enabled),
            (632, "hud_auto_game", config.hud.auto_show_in_game),
            (653, "hud_text_outline", config.hud.text_outline),
            (
                634,
                "hud_compact",
                config.hud.layout == crate::config::HudLayout::CompactBar,
            ),
            (640, "hud_show_fps", config.hud.show_fps),
            (641, "hud_show_1pct", config.hud.show_low_1pct),
            (642, "hud_show_framems", config.hud.show_frame_ms),
            (643, "cpu_total", config.hud.show_cpu),
            (644, "gpu", config.hud.show_gpu),
            (645, "memory", config.hud.show_ram),
            (646, "dpc", config.hud.show_dpc_delay),
            (660, "metric_gpu_temp", config.hud.show_gpu_temp),
            (661, "metric_gpu_clock", config.hud.show_gpu_clock),
            (662, "metric_gpu_power", config.hud.show_gpu_power),
            (663, "linux_vram", config.hud.show_vram),
        ] {
            let cb = control(
                hwnd,
                s,
                w!("BUTTON"),
                labels.get(key),
                cid,
                WINDOW_STYLE(BS_AUTOCHECKBOX as u32) | WS_TABSTOP,
                3,
            );
            send(cb, BM_SETCHECK, WPARAM(usize::from(checked)), LPARAM(0));
        }
        let corner_combo = control(
            hwnd,
            s,
            w!("COMBOBOX"),
            "",
            635,
            WINDOW_STYLE(CBS_DROPDOWNLIST as u32) | WS_TABSTOP,
            3,
        );
        for k in [
            "hud_corner_tl",
            "hud_corner_tr",
            "hud_corner_bl",
            "hud_corner_br",
        ] {
            let item = wide(labels.get(k));
            send(
                corner_combo,
                CB_ADDSTRING,
                WPARAM(0),
                LPARAM(item.as_ptr() as isize),
            );
        }
        let corner_idx = match config.hud.corner {
            crate::config::HudCorner::TopLeft => 0,
            crate::config::HudCorner::TopRight => 1,
            crate::config::HudCorner::BottomLeft => 2,
            crate::config::HudCorner::BottomRight => 3,
        };
        send(corner_combo, CB_SETCURSEL, WPARAM(corner_idx), LPARAM(0));

        let rate_combo = control(
            hwnd,
            s,
            w!("COMBOBOX"),
            "",
            636,
            WINDOW_STYLE(CBS_DROPDOWNLIST as u32) | WS_TABSTOP,
            3,
        );
        for k in ["rate_auto_game", "rate_high", "rate_standard"] {
            let item = wide(labels.get(k));
            send(
                rate_combo,
                CB_ADDSTRING,
                WPARAM(0),
                LPARAM(item.as_ptr() as isize),
            );
        }
        let rate_idx = match config.collection.rate_mode {
            crate::config::RateMode::AutoGame => 0,
            crate::config::RateMode::High => 1,
            crate::config::RateMode::Standard => 2,
        };
        send(rate_combo, CB_SETCURSEL, WPARAM(rate_idx), LPARAM(0));
        control(
            hwnd,
            s,
            w!("STATIC"),
            &format!("{}: {}%", labels.get("hud_opacity"), config.hud.opacity_pct),
            639,
            WINDOW_STYLE(0),
            3,
        );
        let opacity_slider = control(
            hwnd,
            s,
            TRACKBAR_CLASSW,
            "",
            638,
            WINDOW_STYLE(TBS_HORZ | TBS_NOTICKS) | WS_TABSTOP,
            3,
        );
        send(
            opacity_slider,
            TBM_SETRANGE,
            WPARAM(1),
            LPARAM((100 << 16) as isize),
        );
        send(
            opacity_slider,
            TBM_SETPOS,
            WPARAM(1),
            LPARAM(config.hud.opacity_pct as isize),
        );

        control(
            hwnd,
            s,
            w!("STATIC"),
            &format!("{}:", labels.get("hud_graph_width")),
            649,
            WINDOW_STYLE(0),
            3,
        );
        let width_slider = control(
            hwnd,
            s,
            TRACKBAR_CLASSW,
            "",
            647,
            WINDOW_STYLE(TBS_HORZ | TBS_NOTICKS) | WS_TABSTOP,
            3,
        );
        send(
            width_slider,
            TBM_SETRANGE,
            WPARAM(1),
            LPARAM(((600 << 16) | 120) as isize),
        );
        send(
            width_slider,
            TBM_SETPOS,
            WPARAM(1),
            LPARAM(config.hud.graph_width as isize),
        );
        control(
            hwnd,
            s,
            w!("EDIT"),
            &config.hud.graph_width.to_string(),
            648,
            WS_BORDER | WS_TABSTOP | WINDOW_STYLE(ES_NUMBER as u32),
            3,
        );

        control(
            hwnd,
            s,
            w!("STATIC"),
            &format!("{}: {}%", labels.get("hud_scale"), config.hud.scale_pct),
            651,
            WINDOW_STYLE(0),
            3,
        );
        let scale_slider = control(
            hwnd,
            s,
            TRACKBAR_CLASSW,
            "",
            650,
            WINDOW_STYLE(TBS_HORZ | TBS_NOTICKS) | WS_TABSTOP,
            3,
        );
        send(
            scale_slider,
            TBM_SETRANGE,
            WPARAM(1),
            LPARAM(((200 << 16) | 75) as isize),
        );
        send(
            scale_slider,
            TBM_SETPOS,
            WPARAM(1),
            LPARAM(config.hud.scale_pct as isize),
        );

        let accent_combo = control(
            hwnd,
            s,
            w!("COMBOBOX"),
            "",
            652,
            WINDOW_STYLE(CBS_DROPDOWNLIST as u32) | WS_TABSTOP,
            3,
        );
        for name in ["RTSS Orange", "Severity", "Cyan", "Green", "White"] {
            let item = wide(name);
            send(
                accent_combo,
                CB_ADDSTRING,
                WPARAM(0),
                LPARAM(item.as_ptr() as isize),
            );
        }
        let accent_idx = match config.hud.accent {
            crate::config::HudAccent::RtssOrange => 0,
            crate::config::HudAccent::Severity => 1,
            crate::config::HudAccent::Cyan => 2,
            crate::config::HudAccent::Green => 3,
            crate::config::HudAccent::White => 4,
        };
        send(accent_combo, CB_SETCURSEL, WPARAM(accent_idx), LPARAM(0));

        control(
            hwnd,
            s,
            w!("EDIT"),
            &config.hud.margin_x.to_string(),
            654,
            WS_BORDER | WS_TABSTOP | WINDOW_STYLE(ES_NUMBER as u32),
            3,
        );
        control(
            hwnd,
            s,
            w!("EDIT"),
            &config.hud.margin_y.to_string(),
            655,
            WS_BORDER | WS_TABSTOP | WINDOW_STYLE(ES_NUMBER as u32),
            3,
        );
        control(
            hwnd,
            s,
            w!("BUTTON"),
            labels.get("hud_node_editor"),
            656,
            WS_TABSTOP,
            3,
        );
        s.banner_label = control(hwnd, s, w!("STATIC"), "", 700, WINDOW_STYLE(0), usize::MAX);
        s.banner_action = control(
            hwnd,
            s,
            w!("BUTTON"),
            labels.get("updates_install"),
            701,
            WS_TABSTOP,
            usize::MAX,
        );
        s.banner_dismiss = control(
            hwnd,
            s,
            w!("BUTTON"),
            labels.get("updates_dismiss"),
            702,
            WS_TABSTOP,
            usize::MAX,
        );
        load_incidents(s);
    }
}
fn banner_offset(s: &State) -> i32 {
    if s.updater.banner_visible() { 40 } else { 0 }
}
fn plot_geometry(s: &State, width: i32, height: i32) -> (f32, f32, f32) {
    let top = (if s.page == 2 {
        330
    } else {
        crate::design::LIVE_TOP
    } + banner_offset(s)) as f32;
    let (w, h) = crate::design::chart_size(
        (width - 2 * crate::design::MARGIN) as f32,
        height as f32 - top,
        if s.page == 2 && s.mango_view { 1 } else { 2 },
    );
    (top, w.max(100.0), h.max(110.0))
}
unsafe fn legend_geometry(
    s: &State,
    index: usize,
    width: i32,
    height: i32,
) -> (i32, i32, i32, i32) {
    let (top, w, h) = plot_geometry(s, width, height);
    let (group, first, second) = match index {
        0 | 1 => (0, 0, index == 1),
        2 | 7 => (1, 2, index == 7),
        3 | 4 => (2, 3, index == 4),
        _ => (3, 5, index == 6),
    };
    let measure = |metric: usize| unsafe {
        let text = s
            .controls
            .iter()
            .find(|(c, _)| GetDlgCtrlID(*c) == 400 + metric as i32)
            .map(|(c, _)| window_text(*c))
            .unwrap_or_default();
        let text: Vec<_> = text.encode_utf16().collect();
        let dc = GetDC(None);
        let previous = SelectObject(dc, HGDIOBJ(s.font.0));
        let mut size = SIZE::default();
        let _ = GetTextExtentPoint32W(dc, &text, &mut size);
        SelectObject(dc, previous);
        ReleaseDC(None, dc);
        (size.cx * 96 / s.dpi.max(1)) + 26
    };
    let x = crate::design::MARGIN
        + (group % 2) * (w + crate::design::CHART_GAP) as i32
        + if second { measure(first) } else { 0 };
    let y = top as i32 + (group / 2) * (h + crate::design::CHART_GAP) as i32 + 24;
    (x, y, measure(index), 22)
}
unsafe fn update_fonts(s: &mut State) {
    let language = s
        .shared
        .lock()
        .unwrap_or_else(|p| p.into_inner())
        .config
        .language
        .clone();
    let old = s.font;
    let small = s.small_font;
    s.font = s.fonts.font(crate::design::BODY_SIZE, s.dpi, &language);
    s.small_font = s.fonts.font(crate::design::SMALL_SIZE, s.dpi, &language);
    for (control, _) in &s.controls {
        unsafe {
            send(*control, WM_SETFONT, WPARAM(s.font.0 as usize), LPARAM(0));
        }
    }
    unsafe {
        let _ = DeleteObject(HGDIOBJ(old.0));
        let _ = DeleteObject(HGDIOBJ(small.0));
    }
}
unsafe fn layout(hwnd: HWND, s: &mut State) {
    unsafe {
        let mut r = RECT::default();
        let _ = GetClientRect(hwnd, &mut r);
        let k = s.dpi as f64 / 96.0;
        let width = (r.right as f64 / k) as i32;
        let height = (r.bottom as f64 / k) as i32;
        let mut nav_widths = [crate::design::NAV_WIDTH; 4];
        let mut action_widths = crate::design::ACTION_MIN_WIDTHS.map(|w| w as i32);
        let mut incident_action_widths = [180, 120, 120];
        let mut label_widths = [108, 64, 110, 74];
        if !s.controls.is_empty() {
            let dc = GetDC(Some(hwnd));
            let old = SelectObject(dc, HGDIOBJ(s.font.0));
            for (i, w) in nav_widths.iter_mut().enumerate() {
                if let Some((button, _)) = s
                    .controls
                    .iter()
                    .find(|(c, _)| GetDlgCtrlID(*c) == 10 + i as i32)
                {
                    let text: Vec<_> = window_text(*button).encode_utf16().collect();
                    let mut size = SIZE::default();
                    let _ = GetTextExtentPoint32W(dc, &text, &mut size);
                    *w = crate::design::action_width(
                        size.cx as f32 / k as f32,
                        crate::design::NAV_WIDTH as f32,
                    ) as i32;
                }
            }
            for (i, w) in action_widths.iter_mut().enumerate() {
                if let Some((button, _)) = s
                    .controls
                    .iter()
                    .find(|(c, _)| GetDlgCtrlID(*c) == 20 + i as i32)
                {
                    let text: Vec<_> = window_text(*button).encode_utf16().collect();
                    let mut size = SIZE::default();
                    let _ = GetTextExtentPoint32W(dc, &text, &mut size);
                    *w = crate::design::action_width(
                        size.cx as f32 / k as f32,
                        crate::design::ACTION_MIN_WIDTHS[i],
                    ) as i32;
                }
            }
            for (i, w) in incident_action_widths.iter_mut().enumerate() {
                if let Some((button, _)) = s
                    .controls
                    .iter()
                    .find(|(c, _)| GetDlgCtrlID(*c) == 301 + i as i32)
                {
                    let text: Vec<_> = window_text(*button).encode_utf16().collect();
                    let mut size = SIZE::default();
                    let _ = GetTextExtentPoint32W(dc, &text, &mut size);
                    *w = crate::design::action_width(size.cx as f32 / k as f32, 112.0) as i32;
                }
            }
            for (i, id) in [46, 47, 42, 43].into_iter().enumerate() {
                if let Some((label, _)) = s.controls.iter().find(|(c, _)| GetDlgCtrlID(*c) == id) {
                    let text: Vec<_> = window_text(*label).encode_utf16().collect();
                    let mut size = SIZE::default();
                    let _ = GetTextExtentPoint32W(dc, &text, &mut size);
                    label_widths[i] = (size.cx as f64 / k).ceil() as i32 + 2;
                }
            }
            SelectObject(dc, old);
            ReleaseDC(Some(hwnd), dc);
        }
        let mut nav_x = [crate::design::MARGIN; 4];
        for i in 1..4 {
            nav_x[i] = nav_x[i - 1] + nav_widths[i - 1] + crate::design::GAP;
        }
        let mut action_x = [0; 3];
        let mut right = width - crate::design::MARGIN;
        for i in (0..3).rev() {
            right -= action_widths[i];
            action_x[i] = right;
            right -= crate::design::GAP;
        }
        let mode_x = crate::design::MARGIN + label_widths[0] + crate::design::GAP;
        let settings_x = 468;
        let language_x = settings_x + label_widths[1] + crate::design::GAP;
        let budget_x = crate::design::MARGIN + label_widths[2] + crate::design::GAP;
        let retention_label_x = budget_x + 60 + 14;
        let retention_x = retention_label_x + label_widths[3] + crate::design::GAP;
        let b = banner_offset(s);
        let banner_visible = s.updater.banner_visible();
        let apply_w = {
            let mut w = 90;
            if let Some((btn, _)) = s.controls.iter().find(|(c, _)| GetDlgCtrlID(*c) == 204) {
                let dc = GetDC(Some(hwnd));
                let old = SelectObject(dc, HGDIOBJ(s.font.0));
                let text: Vec<_> = window_text(*btn).encode_utf16().collect();
                let mut size = SIZE::default();
                let _ = GetTextExtentPoint32W(dc, &text, &mut size);
                w = crate::design::action_width(size.cx as f32 / k as f32, 90.0) as i32;
                SelectObject(dc, old);
                ReleaseDC(Some(hwnd), dc);
            }
            w
        };
        for &(c, page) in &s.controls {
            let id = GetDlgCtrlID(c) as usize;
            if (10..=13).contains(&id) {
                theme::set_active(c, id - 10 == s.page);
            }
            let (x, y, w, h) = match id {
                10..=13 => (
                    nav_x[id - 10],
                    crate::design::MARGIN,
                    nav_widths[id - 10],
                    crate::design::NAV_HEIGHT,
                ),
                20..=22 => (
                    action_x[id - 20],
                    crate::design::MARGIN,
                    action_widths[id - 20],
                    crate::design::NAV_HEIGHT,
                ),
                31 => (18, height - 38, width - 36, 24),
                700 => (18, 64, (width - 296).max(160), 24),
                701 => (width - 266, 58, 126, 30),
                702 => (width - 132, 58, 114, 30),
                40 => (18, 76 + b, width - 36, 24),
                100..=113 => {
                    let i = id - 100;
                    (
                        18 + (i / 7) as i32 * 210,
                        104 + b + (i % 7) as i32 * 30,
                        if i < 7 { 170 } else { 195 },
                        26,
                    )
                }
                500..=513 => {
                    let i = id - 500;
                    (
                        if i < 7 { 196 } else { 431 },
                        104 + b + (i % 7) as i32 * 30,
                        24,
                        26,
                    )
                }
                46 => (18, 368 + b, label_widths[0], 22),
                47 => (settings_x, 108 + b, label_widths[1], 24),
                200 => (mode_x, 364 + b, 230, 100),
                42 => (18, 402 + b, label_widths[2], 22),
                201 => (budget_x, 398 + b, 60, 30),
                43 => (retention_label_x, 402 + b, label_widths[3], 22),
                202 => (retention_x, 398 + b, 60, 30),
                203 => (language_x, 104 + b, 170, 202),
                204 => (18, 444 + b, apply_w.max(115), 30),
                205 => (18, 486 + b, 180, 28),
                44 => (18, 500 + b, width - 36, (height - 586 - b).max(35)),
                45 => (18, 242 + b, width - 36, 80),
                301 => (18, 72 + b, incident_action_widths[0], 30),
                302 => (
                    18 + incident_action_widths[0] + crate::design::GAP,
                    72 + b,
                    incident_action_widths[1],
                    30,
                ),
                303 => (
                    18 + incident_action_widths[0]
                        + crate::design::GAP
                        + incident_action_widths[1]
                        + crate::design::GAP,
                    72 + b,
                    incident_action_widths[2],
                    30,
                ),
                304 => {
                    let left = 18
                        + incident_action_widths[0]
                        + crate::design::GAP
                        + incident_action_widths[1]
                        + crate::design::GAP
                        + incident_action_widths[2]
                        + 14;
                    (left, 76 + b, (width - 18 - left).max(80), 24)
                }
                305 => (width - 230, 72 + b, 212, 30),
                300 => (18, 112 + b, width - 36, 120),
                610 => (18, 76 + b, 420, 24),
                600..=606 => {
                    let i = id - 600;
                    (18, 106 + b + i as i32 * 28, 420, 24)
                }
                613 => (18, 314 + b, 420, 20),
                614 => (
                    18,
                    336 + b,
                    420.min(s.preview_width),
                    theme::preview_height(&window_text(c)),
                ),
                612 => (
                    18,
                    350 + b + theme::preview_height(&window_text(s.tray_preview)),
                    apply_w.max(115),
                    30,
                ),
                620 => (settings_x, 76 + b, (width - settings_x - 18).max(200), 22),
                621 => (settings_x, 148 + b, (width - settings_x - 18).max(200), 26),
                622 => (settings_x, 184 + b, 155, 30),
                623 => (settings_x + 165, 184 + b, 185, 30),
                657 => (
                    settings_x + 360,
                    184 + b,
                    (width - settings_x - 378).max(165),
                    30,
                ),
                624 => (settings_x, 224 + b, (width - settings_x - 18).max(200), 22),
                625 => (settings_x, 250 + b, (width - settings_x - 18).max(200), 26),
                626 => (settings_x, 282 + b, 175, 30),
                627 => (
                    settings_x + 185,
                    286 + b,
                    (width - settings_x - 203).max(160),
                    22,
                ),
                630 => (settings_x, 322 + b, (width - settings_x - 18).max(200), 22),
                631 => (settings_x, 346 + b, 185, 22),
                632 => (
                    settings_x + 190,
                    346 + b,
                    (width - settings_x - 208).max(150),
                    22,
                ),
                634 => (settings_x, 370 + b, 185, 22),
                653 => (
                    settings_x + 190,
                    370 + b,
                    (width - settings_x - 208).max(150),
                    22,
                ),
                635 => (settings_x, 396 + b, 138, 160),
                636 => (settings_x + 144, 396 + b, 138, 160),
                652 => (
                    settings_x + 288,
                    396 + b,
                    (width - settings_x - 306).max(130),
                    160,
                ),
                639 => (settings_x, 428 + b, 145, 22),
                638 => (
                    settings_x + 150,
                    426 + b,
                    (width - settings_x - 168).max(160),
                    24,
                ),
                649 => (settings_x, 456 + b, 145, 22),
                647 => (
                    settings_x + 150,
                    454 + b,
                    (width - settings_x - 230).max(120),
                    24,
                ),
                648 => (width - 74, 454 + b, 56, 24),
                651 => (settings_x, 484 + b, 145, 22),
                650 => (
                    settings_x + 150,
                    482 + b,
                    (width - settings_x - 280).max(120),
                    24,
                ),
                654 => (width - 124, 482 + b, 48, 24),
                655 => (width - 68, 482 + b, 48, 24),
                640..=646 => {
                    let i = (id - 640) as i32;
                    let col = i % 3;
                    let row = i / 3;
                    (settings_x + col * 145, 514 + b + row * 22, 140, 20)
                }
                660..=663 => {
                    let i = (id - 660 + 7) as i32;
                    let col = i % 3;
                    let row = i / 3;
                    (settings_x + col * 145, 514 + b + row * 22, 140, 20)
                }
                656 => (settings_x, 604 + b, 230, 28),
                400..=407 => legend_geometry(s, id - 400, width, height),
                _ => (0, 0, 0, 0),
            };
            let _ = MoveWindow(
                c,
                (x as f64 * k) as i32,
                (y as f64 * k) as i32,
                (w as f64 * k) as i32,
                (h as f64 * k) as i32,
                true,
            );
            let _ = ShowWindow(
                c,
                if (page == usize::MAX || page == s.page || (page == 4 && matches!(s.page, 0 | 2)))
                    && !((700..=702).contains(&id) && !banner_visible)
                    && !(s.page == 2 && s.mango_view && (400..=407).contains(&id))
                    && !(s.page == 2 && id == 304 && s.copied_until.is_none())
                    && !(s.page == 2 && s.card_preview.is_some() && page != usize::MAX)
                {
                    SW_SHOW
                } else {
                    SW_HIDE
                },
            );
        }
        let _ = RedrawWindow(
            Some(hwnd),
            None,
            None,
            RDW_ERASE | RDW_INVALIDATE | RDW_ALLCHILDREN,
        );
    }
}
fn set_text(hwnd: HWND, text: &str) {
    unsafe {
        let mut old = vec![0u16; GetWindowTextLengthW(hwnd).max(0) as usize + 1];
        let count = GetWindowTextW(hwnd, &mut old).max(0) as usize;
        if old[..count].iter().copied().eq(text.encode_utf16()) {
            return;
        }
        let text = wide(text);
        let _ = SetWindowTextW(hwnd, PCWSTR(text.as_ptr()));
    }
}
fn window_text(hwnd: HWND) -> String {
    let mut text = [0u16; 128];
    let n = unsafe { GetWindowTextW(hwnd, &mut text) }.max(0) as usize;
    String::from_utf16_lossy(&text[..n])
}
unsafe fn details_text(edit: HWND, text: &str) {
    unsafe {
        let mut previous = vec![0u16; GetWindowTextLengthW(edit).max(0) as usize + 1];
        let n = GetWindowTextW(edit, &mut previous).max(0) as usize;
        if previous[..n].iter().copied().eq(text.encode_utf16()) {
            return;
        }
        let top = send(edit, EM_GETFIRSTVISIBLELINE, WPARAM(0), LPARAM(0)).0;
        let (mut start, mut end) = (0u32, 0u32);
        send(
            edit,
            EM_GETSEL,
            WPARAM((&mut start as *mut u32) as usize),
            LPARAM((&mut end as *mut u32) as isize),
        );
        send(edit, WM_SETREDRAW, WPARAM(0), LPARAM(0));
        set_text(edit, text);
        send(
            edit,
            EM_SETSEL,
            WPARAM(start as usize),
            LPARAM(end as isize),
        );
        let now = send(edit, EM_GETFIRSTVISIBLELINE, WPARAM(0), LPARAM(0)).0;
        send(edit, EM_LINESCROLL, WPARAM(0), LPARAM(top - now));
        details_scrollbar(edit);
        send(edit, WM_SETREDRAW, WPARAM(1), LPARAM(0));
        let _ = InvalidateRect(Some(edit), None, false);
    }
}
unsafe fn details_scrollbar(edit: HWND) {
    unsafe {
        let mut rect = RECT::default();
        let _ = GetClientRect(edit, &mut rect);
        let dc = GetDC(Some(edit));
        let old = SelectObject(
            dc,
            HGDIOBJ(send(edit, WM_GETFONT, WPARAM(0), LPARAM(0)).0 as *mut _),
        );
        let mut metrics = TEXTMETRICW::default();
        let _ = GetTextMetricsW(dc, &mut metrics);
        SelectObject(dc, old);
        ReleaseDC(Some(edit), dc);
        let lines = send(edit, EM_GETLINECOUNT, WPARAM(0), LPARAM(0)).0 as i32;
        let needed = lines * (metrics.tmHeight + metrics.tmExternalLeading) > rect.bottom - 4;
        let visible = GetWindowLongPtrW(edit, GWL_STYLE) as u32 & WS_VSCROLL.0 != 0;
        if needed != visible {
            let _ = ShowScrollBar(edit, SB_VERT, needed);
        }
    }
}
struct Details {
    edit: HWND,
    font: HFONT,
    theme: Theme,
}
impl Drop for Details {
    fn drop(&mut self) {
        unsafe {
            let _ = DeleteObject(HGDIOBJ(self.font.0));
        }
    }
}
unsafe fn open_details(owner: HWND, s: &mut State) {
    unsafe {
        if IsWindow(Some(s.details_window)).as_bool() {
            let _ = ShowWindow(s.details_window, SW_RESTORE);
            let _ = SetForegroundWindow(s.details_window);
            return;
        }
        let instance = HINSTANCE(GetModuleHandleW(None).unwrap_or_default().0);
        let class = w!("stutter-watch-details");
        let _ = RegisterClassW(&WNDCLASSW {
            lpfnWndProc: Some(details_proc),
            hInstance: instance,
            lpszClassName: class,
            hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
            ..Default::default()
        });
        let mut lf = LOGFONTW::default();
        GetObjectW(
            HGDIOBJ(s.font.0),
            std::mem::size_of::<LOGFONTW>() as i32,
            Some((&mut lf as *mut LOGFONTW).cast()),
        );
        let details = Box::new(Details {
            edit: HWND::default(),
            font: CreateFontIndirectW(&lf),
            theme: Theme::new(),
        });
        let raw = Box::into_raw(details);
        let title = wide(s.text.get("details"));
        let Ok(hwnd) = CreateWindowExW(
            WINDOW_EX_STYLE::default(),
            class,
            PCWSTR(title.as_ptr()),
            WS_OVERLAPPEDWINDOW | WS_CLIPCHILDREN,
            CW_USEDEFAULT,
            CW_USEDEFAULT,
            820 * s.dpi / 96,
            520 * s.dpi / 96,
            Some(owner),
            None,
            Some(instance),
            Some(raw.cast()),
        ) else {
            drop(Box::from_raw(raw));
            return;
        };
        (*raw).theme.titlebar(hwnd);
        theme::window_icon(hwnd);
        if let Ok(edit) = CreateWindowExW(
            WINDOW_EX_STYLE::default(),
            w!("EDIT"),
            w!(""),
            WS_CHILD
                | WS_VISIBLE
                | WS_VSCROLL
                | WS_TABSTOP
                | WINDOW_STYLE((ES_MULTILINE | ES_READONLY | ES_AUTOVSCROLL) as u32),
            12,
            12,
            100,
            100,
            Some(hwnd),
            None,
            Some(instance),
            None,
        ) {
            (*raw).edit = edit;
            send(edit, WM_SETFONT, WPARAM((*raw).font.0 as usize), LPARAM(1));
            s.details_edit = edit;
        }
        s.details_window = hwnd;
        let mut r = RECT::default();
        let _ = GetClientRect(hwnd, &mut r);
        let _ = MoveWindow((*raw).edit, 14, 14, r.right - 28, r.bottom - 28, true);
        let _ = ShowWindow(hwnd, SW_SHOW);
        let _ = SetWindowPos(
            hwnd,
            None,
            0,
            0,
            0,
            0,
            SWP_NOMOVE | SWP_NOSIZE | SWP_NOZORDER | SWP_SHOWWINDOW,
        );
        let _ = SetForegroundWindow(hwnd);
    }
}
unsafe extern "system" fn details_proc(
    hwnd: HWND,
    message: u32,
    wp: WPARAM,
    lp: LPARAM,
) -> LRESULT {
    unsafe {
        if message == WM_NCCREATE {
            SetWindowLongPtrW(
                hwnd,
                GWLP_USERDATA,
                (*(lp.0 as *const CREATESTRUCTW)).lpCreateParams as isize,
            );
        }
        let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut Details;
        if let Some(details) = ptr.as_mut() {
            match message {
                WM_SIZE => {
                    let mut r = RECT::default();
                    let _ = GetClientRect(hwnd, &mut r);
                    let _ = MoveWindow(
                        details.edit,
                        14,
                        14,
                        (r.right - 28).max(1),
                        (r.bottom - 28).max(1),
                        true,
                    );
                    details_scrollbar(details.edit);
                    return LRESULT(0);
                }
                WM_GETMINMAXINFO => {
                    let m = &mut *(lp.0 as *mut MINMAXINFO);
                    m.ptMinTrackSize = POINT { x: 480, y: 300 };
                    return LRESULT(0);
                }
                WM_CTLCOLORSTATIC | WM_CTLCOLOREDIT => {
                    let dc = HDC(wp.0 as *mut _);
                    SetTextColor(dc, theme::FOREGROUND);
                    SetBkColor(dc, theme::FIELD);
                    return LRESULT(details.theme.field.0 as isize);
                }
                WM_ERASEBKGND => return LRESULT(1),
                WM_PAINT => {
                    let mut p = PAINTSTRUCT::default();
                    let dc = BeginPaint(hwnd, &mut p);
                    let mut r = RECT::default();
                    let _ = GetClientRect(hwnd, &mut r);
                    FillRect(dc, &r, details.theme.background);
                    let _ = EndPaint(hwnd, &p);
                    return LRESULT(0);
                }
                WM_CLOSE => {
                    let _ = DestroyWindow(hwnd);
                    return LRESULT(0);
                }
                WM_NCDESTROY => {
                    SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
                    drop(Box::from_raw(ptr));
                    return DefWindowProcW(hwnd, message, wp, lp);
                }
                _ => {}
            }
        }
        DefWindowProcW(hwnd, message, wp, lp)
    }
}
fn budget_text(bytes: u64) -> String {
    let fraction = format!("{:06}", bytes % 1_000_000);
    let fraction = fraction.trim_end_matches('0');
    if fraction.is_empty() {
        (bytes / 1_000_000).to_string()
    } else {
        format!("{}.{fraction}", bytes / 1_000_000)
    }
}
struct Snapshot {
    config: Config,
    paused: bool,
    latest: Option<Arc<Sample>>,
    recording: Status,
    observed_seconds: f64,
    warnings: Vec<String>,
    samples: u64,
}
fn refresh(s: &mut State) {
    // Copy only status data. The graph's 10-minute point buffer stays in place.
    let d = {
        let d = s.shared.lock().unwrap_or_else(|p| p.into_inner());
        Snapshot {
            config: d.config.clone(),
            paused: d.paused,
            latest: d.latest.clone(),
            recording: d.recording.clone(),
            observed_seconds: d.observed_seconds,
            warnings: d.warnings.clone(),
            samples: d.samples,
        }
    };
    if let Some((btn, _)) = s
        .controls
        .iter()
        .find(|(c, _)| unsafe { GetDlgCtrlID(*c) } == 631)
    {
        unsafe {
            let expected = usize::from(d.config.hud.enabled);
            if send(*btn, BM_GETCHECK, WPARAM(0), LPARAM(0)).0 as usize != expected {
                send(*btn, BM_SETCHECK, WPARAM(expected), LPARAM(0));
            }
        }
    }
    if let Some(button) = s
        .controls
        .iter()
        .find(|(c, _)| unsafe { GetDlgCtrlID(*c) } == 21)
        .map(|(button, _)| *button)
    {
        let label = s
            .text
            .get(if d.paused { "resume" } else { "pause" })
            .to_owned();
        let changed = window_text(button) != label;
        set_text(button, &label);
        if changed {
            unsafe {
                if let Ok(parent) = GetParent(button) {
                    layout(parent, s);
                }
            }
        }
    }
    let e = capacity::estimate(d.recording.usage.written_bytes, d.observed_seconds);
    let number = |v: Option<f64>| v.map(|v| format!("{v:.1}")).unwrap_or_else(|| "—".into());
    let mut bottom = format!(
        "{}: {} / {} MB · {}: {} MB · {} MB/{}",
        s.text.get("ordinary"),
        number(Some(d.recording.usage.ordinary_bytes as f64 / 1e6)),
        budget_text(d.config.history.ordinary_budget_bytes),
        s.text.get("protected"),
        number(Some(d.recording.usage.protected_bytes as f64 / 1e6)),
        number(e.bytes_per_hour.map(|v| v / 1e6)),
        s.text.get("unit_hour"),
    );
    if !d.recording.error.is_empty() {
        bottom = format!(
            "{} · {}",
            s.text.get("recording_error"),
            s.text.get("details_hint")
        );
    }
    set_text(s.footer, &bottom);
    if s.page == 3 {
        let autostart_on = s.shared.lock().unwrap_or_else(|p| p.into_inner()).autostart;
        unsafe {
            let _ = send(
                s.autostart_check,
                BM_SETCHECK,
                WPARAM(usize::from(autostart_on)),
                LPARAM(0),
            );
        }
        let mut preview_config = d.config.clone();
        preview_config.tray_display = unsafe { draft_tray(s) };
        let preview = crate::tray_display::tooltip(
            &preview_config,
            &s.text,
            d.latest.as_deref(),
            d.paused,
            !d.warnings.is_empty() || !d.recording.error.is_empty(),
        )
        .replace('\n', "\r\n");
        let old_height = theme::preview_height(&window_text(s.tray_preview));
        let new_height = theme::preview_height(&preview);
        let old_width = s.preview_width;
        s.preview_width = s
            .preview_width
            .max(unsafe { theme::preview_width(s.tray_preview, s.font, &preview, s.dpi) });
        set_text(s.tray_preview, &preview);
        if old_height != new_height || old_width != s.preview_width {
            unsafe {
                if let Ok(parent) = GetParent(s.tray_preview) {
                    layout(parent, s);
                }
            }
        }
    }
    if s.page == 1 {
        let mut lines = Vec::new();
        for (i, key) in SOURCE_KEYS.iter().enumerate() {
            let selected = d.config.collection.flags()[i];
            let available = d.latest.as_ref().is_some_and(|v| match i {
                0 => v.cpu.usage_pct.is_some(),
                1 => !v.cpu.cores.is_empty(),
                2 => v.memory.total_bytes > 0,
                3 => !v.disk.devices.is_empty(),
                4 => !v.cpu.top.is_empty(),
                5 => !v.memory.top.is_empty(),
                6 => !v.disk.top.is_empty(),
                7 => v.foreground.responsive.is_some(),
                8 => v.frames.status.starts_with("active"),
                9 => !v.gpu.adapters.is_empty(),
                10 => v.gpu.adapters.iter().any(|a| a.nvml.is_some()),
                11 => v.dpc.time_pct.is_some(),
                12 => v.dpc.kernel_status == "active",
                13 => v.boot.active,
                _ => false,
            });
            let status = if !selected {
                "disabled"
            } else if available {
                "active"
            } else if i == 10 || i == 13 {
                "waiting"
            } else {
                "unknown"
            };
            set_text(s.checks[i], s.text.get(key));
            let help = format!(
                "{}{}",
                s.text.get(&format!("help_{key}")),
                if selected && !available {
                    format!(
                        "\r\n\r\n{}: {}",
                        s.text.get(status),
                        source_reason(s, &d, i)
                    )
                } else {
                    String::new()
                }
            );
            unsafe {
                update_help(s, i, &help);
            }
            if unsafe { IsWindow(Some(s.details_window)).as_bool() } {
                lines.push(format!(
                    "{}: {}{}",
                    s.text.get(key),
                    s.text.get(status),
                    if selected && !available {
                        format!(" — {}", source_reason(s, &d, i))
                    } else {
                        String::new()
                    }
                ));
            }
        }
        if unsafe { IsWindow(Some(s.details_window)).as_bool() } {
            lines.push(format!(
                "\r\n{} {} · {} {} · {}: {:.0} MB",
                d.config.sample_ms,
                s.text.get("unit_ms"),
                d.samples,
                s.text.get("samples"),
                s.text.get("free"),
                d.recording.usage.free_bytes as f64 / 1e6
            ));
            lines.extend(
                d.warnings
                    .iter()
                    .map(|w| s.text.diagnostic(w))
                    .collect::<std::collections::BTreeSet<_>>(),
            );
            if !d.recording.error.is_empty() {
                lines.push(s.text.recording_issue(&d.recording.error));
            }
            unsafe {
                details_text(s.details_edit, &lines.join("\r\n"));
            }
        }
    }
}
fn source_reason<'a>(s: &'a State, d: &Snapshot, index: usize) -> &'a str {
    let access_denied = d.warnings.iter().any(|w| {
        w.contains("WIN32_ERROR(5)")
            && w.starts_with(if index == 8 {
                "Frame ETW"
            } else {
                "Kernel ETW"
            })
    });
    s.text.get(match index {
        8 | 12 if access_denied => "reason_etw_permissions",
        8 | 12 => "reason_etw",
        9 => "reason_gpu",
        10 => "reason_nvml",
        13 => "reason_boot",
        _ => "reason_missing",
    })
}
unsafe fn update_help(s: &mut State, index: usize, text: &str) {
    unsafe {
        let value = wide(text);
        if s.help_texts[index] == value {
            return;
        }
        s.help_texts[index] = value;
        if let Some(&(help, _)) = s
            .controls
            .iter()
            .find(|(c, _)| GetDlgCtrlID(*c) == 500 + index as i32)
        {
            let info = TTTOOLINFOW {
                cbSize: std::mem::size_of::<TTTOOLINFOW>() as u32,
                hwnd: GetParent(help).unwrap_or_default(),
                uId: help.0 as usize,
                lpszText: PWSTR(s.help_texts[index].as_mut_ptr()),
                ..Default::default()
            };
            send(
                s.tooltip,
                TTM_UPDATETIPTEXTW,
                WPARAM(0),
                LPARAM((&info as *const TTTOOLINFOW) as isize),
            );
        }
    }
}
fn update_banner_ui(hwnd: HWND, s: &mut State) {
    use stutter_watch::updater::{InstallKind, UpdatePhase};
    let was_visible = unsafe { IsWindowVisible(s.banner_label).as_bool() };
    let now_visible = s.updater.banner_visible();
    let status_text = match &s.updater.phase {
        UpdatePhase::Idle => format!("v{}", env!("CARGO_PKG_VERSION")),
        UpdatePhase::Checking => s.text.get("updates_checking").to_owned(),
        UpdatePhase::UpToDate => format!(
            "v{} · {}",
            env!("CARGO_PKG_VERSION"),
            s.text.get("updates_up_to_date")
        ),
        UpdatePhase::Available(info) => s
            .text
            .format("updates_available", &[("version", info.version.clone())]),
        UpdatePhase::Downloading(_) => s.text.format(
            "updates_downloading",
            &[("percent", s.updater.progress_pct().to_string())],
        ),
        UpdatePhase::Installing(_) => s.text.get("updates_installing").to_owned(),
        UpdatePhase::Error(err) => format!("{}: {err}", s.text.get("updates_failed")),
    };
    set_text(s.update_status_label, &status_text);
    set_text(s.banner_label, &status_text);
    if let UpdatePhase::Available(info) = &s.updater.phase {
        let action_key = if info.install_kind == InstallKind::ManualOnly || info.asset_url.is_none()
        {
            "updates_open_release"
        } else {
            "updates_install"
        };
        set_text(s.banner_action, s.text.get(action_key));
    }
    unsafe {
        let _ = EnableWindow(
            s.banner_action,
            matches!(s.updater.phase, UpdatePhase::Available(_)),
        );
        let _ = EnableWindow(
            s.banner_dismiss,
            matches!(
                s.updater.phase,
                UpdatePhase::Available(_) | UpdatePhase::Error(_)
            ),
        );
        if let Ok(btn) = GetDlgItem(Some(hwnd), 626) {
            let _ = EnableWindow(btn, !s.updater.is_busy());
        }
    }
    if was_visible != now_visible {
        unsafe {
            layout(hwnd, s);
        }
    }
}

fn poll_updates(hwnd: HWND, s: &mut State) {
    use stutter_watch::updater::{InstallOutcome, UpdateEvent};
    let (dismissed, mut updates_cfg) = {
        let d = s.shared.lock().unwrap_or_else(|p| p.into_inner());
        (
            d.config.updates.dismissed_version.clone(),
            d.config.updates.clone(),
        )
    };
    if let Some(event) = s.updater.poll(&dismissed) {
        match event {
            UpdateEvent::Checked(ts) => {
                updates_cfg.last_checked_epoch_s = ts;
                let _ = s.sender.try_send(Command::SaveUpdates(updates_cfg));
            }
            UpdateEvent::InstallSucceeded(outcome) => {
                if matches!(
                    outcome,
                    InstallOutcome::LaunchedInstaller | InstallOutcome::RelaunchedSelf
                ) {
                    let _ = s.sender.try_send(Command::Quit);
                    unsafe {
                        let _ = DestroyWindow(hwnd);
                    }
                    return;
                }
            }
            UpdateEvent::Changed => {}
        }
    }
    update_banner_ui(hwnd, s);
}

unsafe fn draft_tray(s: &State) -> crate::config::TrayDisplay {
    let mut flags = [false; 7];
    for (i, &c) in s.tray_checks.iter().enumerate() {
        flags[i] = unsafe { send(c, BM_GETCHECK, WPARAM(0), LPARAM(0)).0 == 1 };
    }
    let mut display = crate::config::TrayDisplay::default();
    display.set_flags(flags);
    display
}
unsafe fn apply(s: &mut State) -> Result<()> {
    unsafe {
        let mut config = s
            .shared
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .config
            .clone();
        let mut flags = [false; 14];
        for (i, c) in s.checks.iter().enumerate() {
            flags[i] = send(*c, BM_GETCHECK, WPARAM(0), LPARAM(0)).0 == 1;
        }
        config.collection.set_flags(flags);
        config.history.mode = if send(s.mode, CB_GETCURSEL, WPARAM(0), LPARAM(0)).0 == 0 {
            HistoryMode::Lossless
        } else {
            HistoryMode::Summary
        };
        let mb = window_text(s.budget)
            .replace(',', ".")
            .parse::<f64>()
            .map_err(|_| anyhow::anyhow!(s.text.get("invalid_budget").to_owned()))?;
        anyhow::ensure!(
            mb.is_finite() && (1.0..=100_000.0).contains(&mb),
            "{}",
            s.text.get("invalid_budget")
        );
        config.history.ordinary_budget_bytes = (mb * 1_000_000.0).round() as u64;
        config.history.retention_hours = window_text(s.retention)
            .parse()
            .map_err(|_| anyhow::anyhow!(s.text.get("invalid_retention").to_owned()))?;
        let language = send(s.language, CB_GETCURSEL, WPARAM(0), LPARAM(0)).0 as usize;
        config.language = LANGUAGES.get(language).unwrap_or(&"en").to_string();
        config
            .validate()
            .map_err(|_| anyhow::anyhow!(s.text.get("invalid_settings").to_owned()))?;
        s.sender
            .try_send(Command::Apply(Box::new(config)))
            .map_err(|_| anyhow::anyhow!(s.text.get("operation_failed").to_owned()))?;
        Ok(())
    }
}
unsafe fn config_changed(hwnd: HWND, s: &mut State) {
    unsafe {
        let config = s
            .shared
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .config
            .clone();
        s.text = Text::new(&config.language);
        update_fonts(s);
        s.incident_rows.clear();
        let visible: Vec<_> = s
            .controls
            .iter()
            .filter(|(control, _)| IsWindowVisible(*control).as_bool())
            .map(|(control, _)| *control)
            .collect();
        send(hwnd, WM_SETREDRAW, WPARAM(0), LPARAM(0));
        for &control in &visible {
            send(control, WM_SETREDRAW, WPARAM(0), LPARAM(0));
        }
        for &(control, _) in &s.controls {
            let id = GetDlgCtrlID(control) as usize;
            let key = match id {
                10 => Some("live"),
                11 => Some("data"),
                12 => Some("incidents"),
                13 => Some("settings"),
                610 => Some("tray_choose"),
                612 => Some("apply"),
                613 => Some("tray_preview"),
                620 => Some("settings_general"),
                621 => Some("autostart"),
                622 => Some("logs"),
                623 => Some("report"),
                624 => Some("settings_updates"),
                625 => Some("updates_auto_check"),
                626 => Some("updates_check_now"),
                630 => Some("settings_hud"),
                631 => Some("hud_enabled"),
                632 => Some("hud_auto_game"),
                633 => Some("hud_graph"),
                637 => Some("hud_fps_graph"),
                634 => Some("hud_compact"),
                640 => Some("hud_show_fps"),
                641 => Some("hud_show_1pct"),
                642 => Some("hud_show_framems"),
                643 => Some("cpu_total"),
                644 => Some("gpu"),
                645 => Some("memory"),
                646 => Some("dpc"),
                702 => Some("updates_dismiss"),
                600..=606 => Some(TRAY_KEYS[id - 600]),
                20 => Some("mark"),
                21 => Some("pause"),
                22 => Some("quit"),
                40 => Some("collect_hint"),
                42 => Some("budget"),
                43 => Some("retention"),
                45 => Some("incident_hint"),
                46 => Some("history_mode"),
                47 => Some("language"),
                205 => Some("details"),
                301 => Some("import_mangohud"),
                305 => Some("analysis_workspace"),
                302 => Some("copy_summary"),
                303 => Some(if s.saved_png_until.is_some() {
                    "saved_png"
                } else {
                    "save_png"
                }),
                304 => Some("copied"),
                402 => Some("linux_read"),
                401 => Some("memory"),
                407 => Some("linux_write"),
                100..=113 => Some(SOURCE_KEYS[id - 100]),
                204 => Some("apply"),
                _ => None,
            };
            if let Some(key) = key {
                set_text(control, s.text.get(key));
            }
            if (600..=606).contains(&id) {
                send(
                    control,
                    BM_SETCHECK,
                    WPARAM(usize::from(config.tray_display.flags()[id - 600])),
                    LPARAM(0),
                );
            }
            if (100..=113).contains(&id) {
                send(
                    control,
                    BM_SETCHECK,
                    WPARAM(usize::from(config.collection.flags()[id - 100])),
                    LPARAM(0),
                );
            }
        }
        send(s.mode, CB_RESETCONTENT, WPARAM(0), LPARAM(0));
        for key in ["lossless", "summary"] {
            let text = wide(s.text.get(key));
            send(
                s.mode,
                CB_ADDSTRING,
                WPARAM(0),
                LPARAM(text.as_ptr() as isize),
            );
        }
        send(
            s.mode,
            CB_SETCURSEL,
            WPARAM(usize::from(config.history.mode == HistoryMode::Summary)),
            LPARAM(0),
        );
        set_text(s.budget, &budget_text(config.history.ordinary_budget_bytes));
        set_text(s.retention, &config.history.retention_hours.to_string());
        send(
            s.language,
            CB_SETCURSEL,
            WPARAM(
                LANGUAGES
                    .iter()
                    .position(|&l| l == config.language)
                    .unwrap_or(0),
            ),
            LPARAM(0),
        );
        send(
            s.auto_update_check,
            BM_SETCHECK,
            WPARAM(usize::from(config.updates.auto_check)),
            LPARAM(0),
        );
        refresh(s);
        update_banner_ui(hwnd, s);
        update_incident_caption(s);
        for &control in &visible {
            send(control, WM_SETREDRAW, WPARAM(1), LPARAM(0));
        }
        send(hwnd, WM_SETREDRAW, WPARAM(1), LPARAM(0));
        let _ = RedrawWindow(Some(hwnd), None, None, RDW_INVALIDATE | RDW_ALLCHILDREN);
    }
}
unsafe fn load_incidents(s: &mut State) {
    unsafe {
        let root = s
            .shared
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .config
            .logs_dir
            .clone();
        let mut paths = crate::storage::managed_files(&root).unwrap_or_default();
        paths.retain(|(p, _, _)| {
            p.file_name().is_some_and(|n| {
                let n = n.to_string_lossy();
                n.starts_with("incident-") || n.starts_with("mangohud-")
            })
        });
        paths.sort_by_key(|(_, m, _)| std::cmp::Reverse(*m));
        paths.truncate(200);
        let present: std::collections::HashSet<_> =
            paths.iter().map(|(p, _, _)| p.clone()).collect();
        s.incident_rows.retain(|p, _| present.contains(p));
        let mut next_paths = Vec::new();
        let mut next_rows = Vec::new();
        for (path, modified, bytes) in paths {
            if let Some((old_modified, old_bytes, row)) = s.incident_rows.get(&path)
                && *old_modified == modified
                && *old_bytes == bytes
            {
                next_rows.push(row.clone());
                next_paths.push(path);
                continue;
            }
            if let Ok((name, timestamp)) = stutter_watch::mangohud::header(&path) {
                let time = chrono::DateTime::from_timestamp_millis(timestamp as i64)
                    .unwrap_or_default()
                    .with_timezone(&chrono::Local)
                    .format("%m-%d %H:%M:%S");
                let row = format!(
                    "{time}   MangoHud   {}",
                    name.chars().take(180).collect::<String>()
                );
                s.incident_rows
                    .insert(path.clone(), (modified, bytes, row.clone()));
                next_rows.push(row);
                next_paths.push(path);
            } else if let Ok(header) = crate::storage::incident_header(&path) {
                let time = chrono::DateTime::from_timestamp_millis(header.start_ms as i64)
                    .unwrap_or_default()
                    .with_timezone(&chrono::Local)
                    .format("%m-%d %H:%M:%S")
                    .to_string();
                let text = wide(&format!(
                    "{}   {}   {}   {}",
                    time,
                    header
                        .triggers
                        .iter()
                        .map(|t| s.text.get(crate::assessment::reason_key(&t.reason)))
                        .collect::<Vec<_>>()
                        .join(", "),
                    if header.protected {
                        s.text.get("protected")
                    } else {
                        ""
                    },
                    if !header.complete {
                        s.text.get("provisional")
                    } else {
                        ""
                    }
                ));
                let row: String = String::from_utf16_lossy(&text[..text.len() - 1])
                    .chars()
                    .take(2048)
                    .collect();
                s.incident_rows
                    .insert(path.clone(), (modified, bytes, row.clone()));
                next_rows.push(row);
                next_paths.push(path);
            }
        }
        if s.paths == next_paths && s.rows == next_rows {
            if !s.paths.is_empty() && send(s.list, LB_GETCURSEL, WPARAM(0), LPARAM(0)).0 < 0 {
                send(s.list, LB_SETCURSEL, WPARAM(0), LPARAM(0));
                select_incident(s);
            } else if s.incident_message.is_some() {
                select_incident(s);
            }
            return;
        }
        let selected = send(s.list, LB_GETCURSEL, WPARAM(0), LPARAM(0)).0;
        let top = send(s.list, LB_GETTOPINDEX, WPARAM(0), LPARAM(0)).0.max(0) as usize;
        let next_selected = incident_selection(&s.paths, &next_paths, selected);
        let next_top = s
            .paths
            .get(top)
            .and_then(|p| next_paths.iter().position(|n| n == p))
            .unwrap_or(top.min(next_paths.len().saturating_sub(1)));
        let next_top = if selected < 0 { 0 } else { next_top };
        let visible = IsWindowVisible(s.list).as_bool();
        if visible {
            send(s.list, WM_SETREDRAW, WPARAM(0), LPARAM(0));
        }
        send(s.list, LB_RESETCONTENT, WPARAM(0), LPARAM(0));
        for row in &next_rows {
            let row = wide(row);
            send(
                s.list,
                LB_ADDSTRING,
                WPARAM(0),
                LPARAM(row.as_ptr() as isize),
            );
        }
        s.paths = next_paths;
        s.rows = next_rows;
        if let Some(selected) = next_selected {
            send(s.list, LB_SETCURSEL, WPARAM(selected), LPARAM(0));
            select_incident(s);
        } else {
            s.incident.clear();
            s.selected_header = None;
            s.selected_insight = None;
            s.incident_message = None;
            update_incident_actions(s);
            if let Some(&(caption, _)) = s.controls.iter().find(|(c, _)| GetDlgCtrlID(*c) == 45) {
                set_text(caption, s.text.get("incident_hint"));
            }
        }
        send(s.list, LB_SETTOPINDEX, WPARAM(next_top), LPARAM(0));
        if visible {
            send(s.list, WM_SETREDRAW, WPARAM(1), LPARAM(0));
            let _ = InvalidateRect(Some(s.list), None, false);
        }
    }
}
fn import_mangohud(config: Config, owner: usize) -> Result<Option<PathBuf>> {
    use windows::Win32::{System::Com::*, UI::Shell::*};
    unsafe {
        CoInitializeEx(None, COINIT_APARTMENTTHREADED).ok()?;
        struct Apartment;
        impl Drop for Apartment {
            fn drop(&mut self) {
                unsafe {
                    CoUninitialize();
                }
            }
        }
        let _apartment = Apartment;
        let dialog: IFileOpenDialog =
            CoCreateInstance(&FileOpenDialog, None, CLSCTX_INPROC_SERVER)?;
        dialog.SetOptions(FOS_FILEMUSTEXIST | FOS_FORCEFILESYSTEM | FOS_NOCHANGEDIR)?;
        dialog.SetFileTypes(&[COMDLG_FILTERSPEC {
            pszName: w!("Frame capture CSV"),
            pszSpec: w!("*.csv"),
        }])?;
        if let Err(error) = dialog.Show(Some(HWND(owner as *mut _))) {
            if error.code().0 as u32 == 0x800704c7 {
                return Ok(None);
            }
            return Err(error.into());
        }
        let raw = dialog.GetResult()?.GetDisplayName(SIGDN_FILESYSPATH)?;
        let path = raw.to_string();
        CoTaskMemFree(Some(raw.0.cast()));
        let path = PathBuf::from(path?);
        Ok(Some(stutter_watch::capture_import::import(
            &path,
            &config.logs_dir,
            config.history.reserve_free_bytes,
        )?))
    }
}
fn incident_selection(previous: &[PathBuf], next: &[PathBuf], selected: isize) -> Option<usize> {
    usize::try_from(selected)
        .ok()
        .and_then(|i| previous.get(i))
        .and_then(|p| next.iter().position(|n| n == p))
        .or_else(|| (!next.is_empty()).then_some(0))
}
unsafe fn update_incident_actions(s: &State) {
    unsafe {
        let can_copy =
            s.selected_insight.is_some() && !s.mango_view && s.incident_message.is_none();
        let can_save =
            !s.incident.is_empty() && s.saving_png.is_none() && s.incident_message.is_none();
        for &(control, _) in &s.controls {
            let id = GetDlgCtrlID(control);
            if id == 302 {
                let _ = EnableWindow(control, can_copy);
            } else if id == 303 {
                let _ = EnableWindow(control, can_save);
            }
        }
    }
}
unsafe fn update_incident_caption(s: &State) {
    unsafe {
        if let Some(&(caption, _)) = s.controls.iter().find(|(c, _)| GetDlgCtrlID(*c) == 45) {
            let text = if s.mango_view {
                s.text.get("relative_time").to_owned()
            } else {
                s.incident_message
                    .map(|key| s.text.get(key).to_owned())
                    .unwrap_or_else(|| {
                        s.selected_insight
                            .as_ref()
                            .map(|insight| {
                                crate::incident_analysis::format_panel_summary(
                                    insight, &s.text, "\r\n",
                                )
                            })
                            .unwrap_or_else(|| s.text.get("incident_hint").to_owned())
                    })
            };
            set_text(caption, &text);
        }
    }
}
unsafe fn select_incident(s: &mut State) {
    unsafe {
        let config = s
            .shared
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .config
            .clone();
        let selected = send(s.list, LB_GETCURSEL, WPARAM(0), LPARAM(0)).0 as usize;
        s.incident.clear();
        s.selected_header = None;
        s.selected_insight = None;
        s.mango_view = false;
        s.incident_message = None;
        if let Some(path) = s.paths.get(selected) {
            let mut records = Vec::new();
            let result = crate::report::read_records(path, |r| {
                match &r {
                    Record::Sample(sample) if s.incident.len() < 6002 => {
                        s.incident.push(Point::from_sample(sample, &config));
                    }
                    Record::Incident(h) => s.selected_header = Some(h.clone()),
                    Record::ExternalLog { .. } => s.mango_view = true,
                    Record::ExternalFrame {
                        elapsed_ns,
                        fps,
                        frametime_ms,
                    } => {
                        let mut values = [None; 8];
                        values[3] = Some(*frametime_ms);
                        values[4] = Some(*fps);
                        s.incident.push(Point {
                            ts: elapsed_ns / 1_000_000,
                            values,
                            alerts: if *frametime_ms > config.frame_ms {
                                crate::assessment::PRESENT
                            } else {
                                0
                            },
                            span_ms: 100,
                        });
                        stutter_watch::mangohud::reduce(&mut s.incident);
                    }
                    _ => {}
                }
                if matches!(r, Record::Incident(_) | Record::Sample(_)) && records.len() < 6005 {
                    records.push(r);
                }
            });
            s.incident_message = if result.is_err() {
                Some("incident_unreadable")
            } else if s.incident.is_empty() {
                Some("incident_no_samples")
            } else {
                if !s.mango_view {
                    s.selected_insight =
                        Some(crate::incident_analysis::analyze_records(&records, &config));
                }
                None
            };
        }
        update_incident_actions(s);
        update_incident_caption(s);
        let parent = GetParent(s.list).unwrap_or_default();
        if !parent.is_invalid() {
            layout(parent, s);
        }
    }
}
fn copy_to_clipboard(owner: HWND, text: &str) -> Result<()> {
    use windows::Win32::System::{DataExchange::*, Memory::*};
    const CF_UNICODETEXT: u32 = 13;
    let utf16 = wide(text);
    let bytes = utf16.len() * std::mem::size_of::<u16>();
    unsafe {
        OpenClipboard(Some(owner))?;
        let copy_result = (|| -> Result<()> {
            EmptyClipboard()?;
            let mem = GlobalAlloc(GMEM_MOVEABLE, bytes)?;
            let ptr = GlobalLock(mem);
            if ptr.is_null() {
                let _ = GlobalFree(Some(mem));
                anyhow::bail!("GlobalLock failed");
            }
            std::ptr::copy_nonoverlapping(utf16.as_ptr(), ptr.cast::<u16>(), utf16.len());
            let _ = GlobalUnlock(mem);
            if SetClipboardData(CF_UNICODETEXT, Some(HANDLE(mem.0))).is_err() {
                let _ = GlobalFree(Some(mem));
                anyhow::bail!("SetClipboardData failed");
            }
            Ok(())
        })();
        let _ = CloseClipboard();
        copy_result
    }
}
fn save_incident_png(
    owner: usize,
    default_name: String,
    png_bytes: Vec<u8>,
) -> Result<Option<PathBuf>> {
    use windows::Win32::{System::Com::*, UI::Shell::*};
    unsafe {
        CoInitializeEx(None, COINIT_APARTMENTTHREADED).ok()?;
        struct Apartment;
        impl Drop for Apartment {
            fn drop(&mut self) {
                unsafe {
                    CoUninitialize();
                }
            }
        }
        let _apartment = Apartment;
        let dialog: IFileSaveDialog =
            CoCreateInstance(&FileSaveDialog, None, CLSCTX_INPROC_SERVER)?;
        dialog.SetOptions(FOS_OVERWRITEPROMPT | FOS_FORCEFILESYSTEM | FOS_NOCHANGEDIR)?;
        dialog.SetFileTypes(&[COMDLG_FILTERSPEC {
            pszName: w!("PNG Image"),
            pszSpec: w!("*.png"),
        }])?;
        dialog.SetDefaultExtension(w!("png"))?;
        let file_name = wide(&default_name);
        dialog.SetFileName(PCWSTR(file_name.as_ptr()))?;
        if let Err(error) = dialog.Show(Some(HWND(owner as *mut _))) {
            if error.code().0 as u32 == 0x800704c7 {
                return Ok(None);
            }
            return Err(error.into());
        }
        let raw = dialog.GetResult()?.GetDisplayName(SIGDN_FILESYSPATH)?;
        let path = raw.to_string();
        CoTaskMemFree(Some(raw.0.cast()));
        let path = PathBuf::from(path?);
        std::fs::write(&path, png_bytes)?;
        Ok(Some(path))
    }
}
struct CardRender {
    png: Vec<u8>,
    bitmap: HBITMAP,
    width: i32,
    height: i32,
}
unsafe fn render_incident_png_card(s: &State) -> Result<CardRender> {
    unsafe {
        render_card_bytes(
            &s.incident,
            s.selected_header.as_ref(),
            s.selected_insight.as_ref(),
            s.mango_view,
            &s.text,
            s.font,
            s.small_font,
        )
    }
}
struct CardRowLayout {
    text: String,
    color: COLORREF,
    font: HFONT,
    height: i32,
    wrap: bool,
}

unsafe fn layout_card_rows(
    dc: HDC,
    avail_w: i32,
    base_font: HFONT,
    rows: Vec<(String, COLORREF)>,
    temp_fonts: &mut Vec<HFONT>,
) -> Vec<CardRowLayout> {
    unsafe {
        let mut lf = LOGFONTW::default();
        let has_lf = GetObjectW(
            HGDIOBJ(base_font.0),
            std::mem::size_of::<LOGFONTW>() as i32,
            Some((&mut lf as *mut LOGFONTW).cast()),
        ) != 0;
        let base_h = lf.lfHeight.abs().max(12);
        let mut candidates: Vec<HFONT> = vec![base_font];
        if has_lf {
            for target_h in [base_h - 1, base_h - 2, base_h - 3, 11] {
                if target_h < base_h && target_h >= 10 {
                    let mut scaled = lf;
                    scaled.lfHeight = if lf.lfHeight < 0 { -target_h } else { target_h };
                    let hfont = CreateFontIndirectW(&scaled);
                    if !hfont.0.is_null() {
                        temp_fonts.push(hfont);
                        candidates.push(hfont);
                    }
                }
            }
        }
        let mut out = Vec::with_capacity(rows.len());
        for (text, color) in rows {
            let wtext = wide(&text);
            let mut chosen_font = *candidates.last().unwrap_or(&base_font);
            let mut chosen_h = 18;
            let mut needs_wrap = true;
            for &candidate in &candidates {
                let _ = SelectObject(dc, HGDIOBJ(candidate.0));
                let mut sz = SIZE::default();
                let _ = GetTextExtentPoint32W(dc, &wtext, &mut sz);
                if sz.cx <= avail_w {
                    chosen_font = candidate;
                    chosen_h = sz.cy.max(16);
                    needs_wrap = false;
                    break;
                }
            }
            if needs_wrap {
                let _ = SelectObject(dc, HGDIOBJ(chosen_font.0));
                let mut calc = RECT {
                    left: 0,
                    top: 0,
                    right: avail_w,
                    bottom: 0,
                };
                let mut buf = wtext;
                DrawTextW(
                    dc,
                    &mut buf,
                    &mut calc,
                    DT_LEFT | DT_WORDBREAK | DT_CALCRECT | DT_NOPREFIX,
                );
                chosen_h = (calc.bottom - calc.top).max(16);
            }
            out.push(CardRowLayout {
                text,
                color,
                font: chosen_font,
                height: chosen_h,
                wrap: needs_wrap,
            });
        }
        out
    }
}

unsafe fn render_card_bytes(
    points: &[Point],
    header: Option<&Incident>,
    insight: Option<&crate::incident_analysis::IncidentInsight>,
    mango_view: bool,
    text: &Text,
    font: HFONT,
    small_font: HFONT,
) -> Result<CardRender> {
    const W: i32 = 948;
    unsafe {
        let screen = GetDC(None);
        let dc = CreateCompatibleDC(Some(screen));
        if dc.is_invalid() {
            ReleaseDC(None, screen);
            anyhow::bail!("CreateCompatibleDC failed");
        }
        let prev_font = SelectObject(dc, HGDIOBJ(font.0));
        let mut temp_fonts: Vec<HFONT> = Vec::new();
        let avail_w = W - 64;

        let raw_rows: Vec<(String, COLORREF)> = if mango_view {
            vec![(text.get("relative_time").to_owned(), theme::FOREGROUND)]
        } else if let Some(i) = insight {
            let flags = i.flags;
            let is_delay = flags & crate::assessment::DELAYS != 0;
            let is_warn = flags
                & (crate::assessment::RAM_LOW
                    | crate::assessment::DISK
                    | crate::assessment::DPC
                    | crate::assessment::DRIVER)
                != 0;
            let verdict_color = if is_delay {
                theme::DANGER
            } else if is_warn {
                theme::AMBER
            } else {
                theme::FOREGROUND
            };
            let conclusion = text.get(crate::assessment::conclusion_key(i.flags));
            let events = crate::incident_analysis::format_events(i, text, 4);
            let fg_suffix = if i.foreground_programs.is_empty() {
                String::new()
            } else {
                format!(
                    " · {}: {}",
                    text.get("analysis_foreground"),
                    i.foreground_programs
                        .iter()
                        .take(3)
                        .cloned()
                        .collect::<Vec<_>>()
                        .join(", ")
                )
            };
            let suspects = crate::incident_analysis::format_suspects(i, text, 4);
            let suspects_text = if suspects.is_empty() {
                text.get("analysis_no_suspects").to_owned()
            } else {
                suspects.join(" · ")
            };
            let peaks = crate::incident_analysis::format_peaks(&i.peaks, text);
            vec![
                (conclusion.to_owned(), verdict_color),
                (
                    format!("{}: {events}{fg_suffix}", text.get("analysis_events")),
                    theme::FOREGROUND,
                ),
                (
                    format!("{}: {suspects_text}", text.get("analysis_suspects")),
                    theme::FOREGROUND,
                ),
                (
                    format!("{}: {peaks}", text.get("analysis_peaks")),
                    theme::MUTED,
                ),
            ]
        } else {
            Vec::new()
        };

        let laid_rows = layout_card_rows(dc, avail_w, font, raw_rows, &mut temp_fonts);
        let row_gap = 6;
        let text_height: i32 = if laid_rows.is_empty() {
            92
        } else {
            laid_rows.iter().map(|r| r.height).sum::<i32>()
                + row_gap * (laid_rows.len().saturating_sub(1) as i32)
        };
        let box_top = 46;
        let box_bottom = (box_top + 20 + text_height).max(146);
        let charts_top = box_bottom + 14;
        let chart_h = if mango_view { 178 } else { 158 };
        let chart_gap_y = 14;
        let card_h: i32 = if mango_view {
            charts_top + chart_h + 38
        } else {
            charts_top + chart_h * 2 + chart_gap_y + 38
        };

        let bmi = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: W,
                biHeight: -card_h,
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB.0,
                ..Default::default()
            },
            ..Default::default()
        };
        let mut bits: *mut std::ffi::c_void = std::ptr::null_mut();
        let bitmap =
            match CreateDIBSection(Some(screen), &bmi, DIB_RGB_COLORS, &raw mut bits, None, 0) {
                Ok(bmp) => bmp,
                Err(e) => {
                    for f in temp_fonts {
                        let _ = DeleteObject(HGDIOBJ(f.0));
                    }
                    SelectObject(dc, prev_font);
                    let _ = DeleteDC(dc);
                    ReleaseDC(None, screen);
                    return Err(e.into());
                }
            };
        let prev_bmp = SelectObject(dc, HGDIOBJ(bitmap.0));

        let bg_brush = CreateSolidBrush(theme::BACKGROUND);
        let field_brush = CreateSolidBrush(theme::FIELD);
        let border_brush = CreateSolidBrush(theme::BORDER);
        let full = RECT {
            left: 0,
            top: 0,
            right: W,
            bottom: card_h,
        };
        FillRect(dc, &full, bg_brush);
        FrameRect(dc, &full, border_brush);

        SetBkMode(dc, TRANSPARENT);
        SetTextColor(dc, theme::BLUE);
        let _ = SelectObject(dc, HGDIOBJ(font.0));
        draw_text(dc, 20, 14, crate::branding::NAME);

        let timestamp = insight
            .filter(|i| i.start_ms > 0)
            .map(|i| {
                let ts = chrono::DateTime::<chrono::Utc>::from_timestamp_millis(i.start_ms as i64)
                    .unwrap_or_default()
                    .format("%Y-%m-%d %H:%M:%S UTC")
                    .to_string();
                if i.header.as_ref().is_some_and(|h| h.protected) {
                    format!("{ts} · {}", text.get("protected"))
                } else {
                    ts
                }
            })
            .unwrap_or_default();
        if !timestamp.is_empty() {
            SetTextColor(dc, theme::MUTED);
            let _ = SelectObject(dc, HGDIOBJ(small_font.0));
            let mut ts_rect = RECT {
                left: 160,
                top: 16,
                right: W - 20,
                bottom: 38,
            };
            let mut ts_wide = wide(&timestamp);
            DrawTextW(
                dc,
                &mut ts_wide,
                &mut ts_rect,
                DT_RIGHT | DT_SINGLELINE | DT_NOPREFIX,
            );
            let _ = SelectObject(dc, HGDIOBJ(font.0));
        }

        let flags = insight.map(|i| i.flags).unwrap_or(0);
        let is_delay = flags & crate::assessment::DELAYS != 0;
        let is_warn = flags
            & (crate::assessment::RAM_LOW
                | crate::assessment::DISK
                | crate::assessment::DPC
                | crate::assessment::DRIVER)
            != 0;
        let summary_bg = if is_delay {
            CreateSolidBrush(theme::DANGER_BG)
        } else if is_warn {
            CreateSolidBrush(theme::WARNING_BG)
        } else {
            CreateSolidBrush(theme::FIELD)
        };
        let box_rect = RECT {
            left: 20,
            top: box_top,
            right: W - 20,
            bottom: box_bottom,
        };
        FillRect(dc, &box_rect, summary_bg);
        FrameRect(dc, &box_rect, border_brush);

        let mut y_cursor = box_top + 10;
        for row in &laid_rows {
            SetTextColor(dc, row.color);
            let _ = SelectObject(dc, HGDIOBJ(row.font.0));
            let mut r = RECT {
                left: 32,
                top: y_cursor,
                right: W - 32,
                bottom: y_cursor + row.height + 2,
            };
            let mut wline = wide(&row.text);
            let flags = DT_LEFT
                | DT_NOPREFIX
                | if row.wrap {
                    DT_WORDBREAK
                } else {
                    DT_SINGLELINE
                };
            DrawTextW(dc, &mut wline, &mut r, flags);
            y_cursor += row.height + row_gap;
        }
        let _ = SelectObject(dc, HGDIOBJ(font.0));

        let chart_defs: Vec<(&str, &[(usize, &str)])> = if mango_view {
            vec![("frame_time", &[(3, "frame_time")]), ("fps", &[(4, "fps")])]
        } else {
            vec![
                ("graph_cpu", &[(0, "CPU"), (1, "memory")]),
                ("graph_disk", &[(2, "linux_read"), (7, "linux_write")]),
                ("graph_response", &[(3, "Present API"), (4, "UI")]),
                ("graph_dpc", &[(5, "DPC"), (6, "ISR")]),
            ]
        };
        for (idx, (title_key, pair)) in chart_defs.into_iter().enumerate() {
            let left = 20 + (idx % 2) as i32 * 464;
            let top = charts_top + (idx / 2) as i32 * (chart_h + chart_gap_y);
            let card = RECT {
                left,
                top,
                right: left + 444,
                bottom: top + chart_h,
            };
            FillRect(dc, &card, field_brush);
            FrameRect(dc, &card, border_brush);
            let series: Vec<usize> = pair.iter().map(|(s, _)| *s).collect();
            let cr = RECT {
                left: left + 10,
                top: top + 6,
                right: left + 434,
                bottom: top + chart_h - 6,
            };
            SetTextColor(dc, theme::FOREGROUND);
            chart(
                dc,
                cr,
                text.get(title_key),
                points,
                &series,
                header,
                false,
                mango_view,
                text,
                1.0,
                small_font,
            );
            let mut lx = cr.left;
            let _ = SelectObject(dc, HGDIOBJ(small_font.0));
            for &(metric, key) in pair {
                let label = if matches!(key, "CPU" | "Present API" | "UI" | "DPC" | "ISR") {
                    key
                } else {
                    text.get(key)
                };
                SetTextColor(dc, theme::series_color(metric));
                draw_text(dc, lx, cr.top + 22, label);
                let wlabel = wide(label);
                let mut sz = SIZE::default();
                let _ = GetTextExtentPoint32W(dc, &wlabel, &mut sz);
                lx += sz.cx.max(20) + 16;
            }
            let _ = SelectObject(dc, HGDIOBJ(font.0));
        }

        SetTextColor(dc, theme::MUTED);
        let _ = SelectObject(dc, HGDIOBJ(small_font.0));
        draw_text(dc, 20, card_h - 26, "github.com/flochiii/stutter-watch");

        let _ = GdiFlush();
        let mut rgba = vec![0u8; (W * card_h * 4) as usize];
        if !bits.is_null() {
            std::ptr::copy_nonoverlapping(bits.cast::<u8>(), rgba.as_mut_ptr(), rgba.len());
        }
        crate::incident_card::bgra_to_rgba_in_place(&mut rgba, true);

        for f in temp_fonts {
            let _ = DeleteObject(HGDIOBJ(f.0));
        }
        let _ = DeleteObject(HGDIOBJ(summary_bg.0));
        let _ = DeleteObject(HGDIOBJ(bg_brush.0));
        let _ = DeleteObject(HGDIOBJ(field_brush.0));
        let _ = DeleteObject(HGDIOBJ(border_brush.0));
        SelectObject(dc, prev_font);
        SelectObject(dc, prev_bmp);
        let _ = DeleteDC(dc);
        ReleaseDC(None, screen);

        let png = match crate::incident_card::encode_rgba_png(W as u32, card_h as u32, &rgba) {
            Ok(png) => png,
            Err(e) => {
                let _ = DeleteObject(HGDIOBJ(bitmap.0));
                return Err(e);
            }
        };
        Ok(CardRender {
            png,
            bitmap,
            width: W,
            height: card_h,
        })
    }
}
/// Screen-space bins preserve short events without bridging unmeasured gaps.
fn alert_bands(
    points: &[Point],
    series: &[usize],
    start: u64,
    end: u64,
    width: usize,
) -> Vec<(usize, usize, u8)> {
    let width = width.max(1);
    let mut bins = vec![0u8; width];
    for point in points.iter().filter(|p| p.ts >= start && p.ts <= end) {
        let severity = crate::assessment::severity(point.alerts, series);
        if severity == 0 {
            continue;
        }
        let left = ((point.ts.saturating_sub(point.span_ms as u64).max(start) - start) as f64
            / (end - start).max(1) as f64
            * (width - 1) as f64) as usize;
        let right = (((point.ts - start) as f64 / (end - start).max(1) as f64 * (width - 1) as f64)
            .ceil() as usize
            + 1)
        .max(left + 2)
        .min(width);
        for bin in &mut bins[left..right] {
            *bin = (*bin).max(severity);
        }
    }
    let mut bands = Vec::new();
    let mut x = 0;
    while x < width {
        let severity = bins[x];
        let start = x;
        while x < width && bins[x] == severity {
            x += 1;
        }
        if severity != 0 {
            bands.push((start, x, severity));
        }
    }
    bands
}
unsafe fn draw_text(dc: HDC, x: i32, y: i32, text: &str) {
    let text: Vec<_> = text.encode_utf16().collect();
    unsafe {
        let _ = TextOutW(dc, x, y, &text);
    }
}
// For each horizontal pixel retain both extremes; narrow peaks never become an average.

unsafe fn paint(hwnd: HWND, s: &mut State) {
    unsafe {
        let mut ps = PAINTSTRUCT::default();
        let target = BeginPaint(hwnd, &mut ps);
        let mut client = RECT::default();
        let _ = GetClientRect(hwnd, &mut client);
        if matches!(s.page, 1 | 3) {
            FillRect(target, &client, s.theme.background);
            paint_dividers(target, client, s.dpi);
            let _ = EndPaint(hwnd, &ps);
            return;
        }
        if s.page == 2
            && let Some((bmp, cw, ch)) = s.card_preview
        {
            let dim_brush = CreateSolidBrush(theme::ACTIVE);
            FillRect(target, &client, dim_brush);
            let _ = DeleteObject(HGDIOBJ(dim_brush.0));
            paint_dividers(target, client, s.dpi);
            let k = s.dpi as f64 / 96.0;
            let top_pad = (72.0 * k) as i32;
            let bot_pad = (58.0 * k) as i32;
            let avail_w = (client.right - 36).max(1);
            let avail_h = (client.bottom - top_pad - bot_pad).max(1);
            let scale = (avail_w as f64 / cw as f64)
                .min(avail_h as f64 / ch as f64)
                .min(k);
            let dw = ((cw as f64 * scale).round() as i32).max(1);
            let dh = ((ch as f64 * scale).round() as i32).max(1);
            let dx = (client.right - dw) / 2;
            let dy = top_pad + (avail_h - dh) / 2;
            let mem = CreateCompatibleDC(Some(target));
            if !mem.is_invalid() {
                let prev = SelectObject(mem, HGDIOBJ(bmp.0));
                let _ = SetStretchBltMode(target, HALFTONE);
                let _ = StretchBlt(target, dx, dy, dw, dh, Some(mem), 0, 0, cw, ch, SRCCOPY);
                SelectObject(mem, prev);
                let _ = DeleteDC(mem);
            }
            let _ = EndPaint(hwnd, &ps);
            return;
        }
        let points: Vec<_> = if s.page == 2 {
            s.incident.clone()
        } else {
            s.shared
                .lock()
                .unwrap_or_else(|p| p.into_inner())
                .points
                .iter()
                .cloned()
                .collect()
        };
        let k = s.dpi as f64 / 96.0;
        let (top, logical_width, logical_height) = plot_geometry(
            s,
            (client.right as f64 / k) as i32,
            (client.bottom as f64 / k) as i32,
        );
        let height = (logical_height as f64 * k).ceil() as i32;
        let width = (logical_width as f64 * k).ceil() as i32;
        let mut charts = Vec::new();
        let mango = s.page == 2 && s.mango_view;
        let definitions = if mango {
            vec![("frame_time", vec![3]), ("fps", vec![4])]
        } else {
            vec![
                ("graph_cpu", vec![0, 1]),
                ("graph_disk", vec![2, 7]),
                ("graph_response", vec![3, 4]),
                ("graph_dpc", vec![5, 6]),
            ]
        };
        for (i, (key, series)) in definitions.into_iter().enumerate() {
            let left = (crate::design::MARGIN as f64 * k) as i32
                + (i % 2) as i32 * (width + (crate::design::CHART_GAP as f64 * k) as i32);
            let y = (top as f64 * k) as i32
                + (i / 2) as i32 * (height + (crate::design::CHART_GAP as f64 * k) as i32);
            charts.push((
                RECT {
                    left,
                    top: y,
                    right: left + width,
                    bottom: y + height,
                },
                key,
                series
                    .into_iter()
                    .filter(|&i| mango || s.shown[i])
                    .collect::<Vec<_>>(),
            ));
        }
        // Clear only the margins on screen. Graph rectangles are replaced by a
        // completed image, never by an intermediate white background.
        let saved = SaveDC(target);
        for (r, _, _) in &charts {
            ExcludeClipRect(target, r.left, r.top, r.right, r.bottom);
        }
        FillRect(target, &client, s.theme.background);
        paint_dividers(target, client, s.dpi);
        let _ = RestoreDC(target, saved);
        if s.surface
            .as_ref()
            .is_none_or(|surface| surface.width != width || surface.height != height)
        {
            s.surface = Surface::new(target, width, height);
        }
        if let Some(surface) = s.surface.as_ref() {
            let dc = surface.dc;
            for (r, key, series) in charts {
                let local = RECT {
                    left: 0,
                    top: 0,
                    right: width,
                    bottom: height,
                };
                FillRect(dc, &local, s.theme.background);
                let _ = SetViewportOrgEx(dc, -r.left, -r.top, None);
                let previous = SelectObject(dc, HGDIOBJ(s.font.0));
                SetBkMode(dc, TRANSPARENT);
                SetTextColor(dc, theme::FOREGROUND);
                if !series.is_empty() {
                    chart(
                        dc,
                        r,
                        s.text.get(key),
                        &points,
                        &series,
                        s.selected_header.as_ref().filter(|_| s.page == 2),
                        s.page == 0,
                        mango,
                        &s.text,
                        k,
                        s.small_font,
                    );
                } else {
                    draw_text(dc, r.left, r.top, s.text.get(key));
                }
                SelectObject(dc, previous);
                let _ = SetViewportOrgEx(dc, 0, 0, None);
                let _ = BitBlt(
                    target,
                    r.left,
                    r.top,
                    width,
                    height,
                    Some(dc),
                    0,
                    0,
                    SRCCOPY,
                );
            }
        }
        let _ = EndPaint(hwnd, &ps);
    }
}
unsafe fn paint_dividers(dc: HDC, client: RECT, dpi: i32) {
    unsafe {
        let pen = CreatePen(PS_SOLID, 1, theme::BORDER);
        let old = SelectObject(dc, HGDIOBJ(pen.0));
        for y in [62 * dpi / 96, client.bottom - 48 * dpi / 96] {
            let _ = MoveToEx(dc, crate::design::MARGIN * dpi / 96, y, None);
            let _ = LineTo(dc, client.right - crate::design::MARGIN * dpi / 96, y);
        }
        SelectObject(dc, old);
        let _ = DeleteObject(HGDIOBJ(pen.0));
    }
}
#[allow(clippy::too_many_arguments)]
unsafe fn chart(
    dc: HDC,
    r: RECT,
    title: &str,
    points: &[Point],
    series: &[usize],
    header: Option<&Incident>,
    live: bool,
    relative: bool,
    text: &Text,
    k: f64,
    small_font: HFONT,
) {
    unsafe {
        draw_text(dc, r.left, r.top, title);
        if points.is_empty() {
            return;
        }
        let plot = RECT {
            left: r.left + (42.0 * k) as i32,
            top: r.top + (crate::design::CHART_HEADER as f64 * k) as i32,
            right: r.right - 8,
            bottom: r.bottom - (22.0 * k) as i32,
        };
        if plot.right <= plot.left || plot.bottom <= plot.top {
            return;
        }
        let end = points.last().map(|p| p.ts).unwrap_or(1);
        let start = if live {
            end.saturating_sub(600_000)
                .max(points.first().map(|p| p.ts).unwrap_or(0))
        } else {
            points.first().map(|p| p.ts).unwrap_or(0)
        };
        let max = if !relative && series.iter().any(|&metric| metric < 2) {
            100.0
        } else {
            points
                .iter()
                .flat_map(|p| series.iter().filter_map(|&i| p.values[i]))
                .fold(
                    if series[0] == 3 && !relative {
                        250.0f64
                    } else if series[0] == 2 {
                        10.0
                    } else {
                        5.0
                    },
                    f64::max,
                )
                * 1.15
        };
        let bands = alert_bands(
            points,
            series,
            start,
            end,
            (plot.right - plot.left) as usize,
        );
        for &(left, right, severity) in &bands {
            let area = RECT {
                left: plot.left + left as i32,
                top: plot.top,
                right: plot.left + right as i32,
                bottom: plot.bottom,
            };
            let previous = SetDCBrushColor(
                dc,
                if severity == 2 {
                    theme::DANGER_BG
                } else {
                    theme::WARNING_BG
                },
            );
            FillRect(dc, &area, HBRUSH(GetStockObject(DC_BRUSH).0));
            SetDCBrushColor(
                dc,
                if severity == 2 {
                    theme::DANGER
                } else {
                    theme::AMBER
                },
            );
            FillRect(
                dc,
                &RECT {
                    bottom: area.top + (2.0 * k) as i32,
                    ..area
                },
                HBRUSH(GetStockObject(DC_BRUSH).0),
            );
            SetDCBrushColor(dc, previous);
        }
        if let Some(severity) = bands.iter().map(|b| b.2).max() {
            let key = if severity == 1 {
                "analysis_load"
            } else if series.contains(&1) {
                "event_memory"
            } else if series.contains(&2) {
                "event_disk"
            } else if series.contains(&3) || series.contains(&4) {
                "analysis_delay"
            } else {
                "event_dpc"
            };
            SetTextColor(
                dc,
                if severity == 2 {
                    theme::DANGER
                } else {
                    theme::AMBER
                },
            );
            theme::label(
                dc,
                RECT {
                    left: r.left + (220.0 * k) as i32,
                    top: r.top,
                    right: r.right - 8,
                    bottom: r.top + (20.0 * k) as i32,
                },
                text.get(key),
                DT_RIGHT | DT_VCENTER,
            );
            SetTextColor(dc, theme::FOREGROUND);
        }
        let old_font = SelectObject(dc, HGDIOBJ(small_font.0));
        SetTextColor(dc, theme::MUTED);
        let grid = CreatePen(PS_SOLID, 1, theme::GRID);
        let old = SelectObject(dc, HGDIOBJ(grid.0));
        for i in 0..=4 {
            let y = plot.top + (plot.bottom - plot.top) * i / 4;
            let _ = MoveToEx(dc, plot.left, y, None);
            let _ = LineTo(dc, plot.right, y);
            draw_text(
                dc,
                r.left,
                y - 7,
                &format!("{:.0}", max * (1.0 - i as f64 / 4.0)),
            );
        }
        SelectObject(dc, old);
        let _ = DeleteObject(HGDIOBJ(grid.0));
        for &metric in series {
            let color = if matches!(metric, 1 | 4 | 6 | 7) {
                theme::AMBER
            } else {
                theme::BLUE
            };
            let pen = CreatePen(PS_SOLID, (1.5 * k).max(1.0) as i32, color);
            let old = SelectObject(dc, HGDIOBJ(pen.0));
            let max_gap = ((1500.0 * (plot.right - plot.left) as f64 / (end - start).max(1) as f64)
                .ceil() as i32)
                .max(3);
            let mut path: Vec<POINT> = Vec::new();
            let draw = |path: &mut Vec<POINT>| {
                if path.len() > 1 {
                    let _ = Polyline(dc, path);
                } else if let Some(p) = path.first() {
                    let _ = SetPixelV(dc, p.x, p.y, color);
                }
                path.clear();
            };
            for (x, lo, hi) in envelope(
                points,
                metric,
                start,
                end,
                (plot.right - plot.left) as usize,
            ) {
                let x = plot.left + x as i32;
                let y = |v: f64| {
                    plot.bottom
                        - ((v / max).clamp(0.0, 1.0) * (plot.bottom - plot.top) as f64) as i32
                };
                if path.last().is_some_and(|p| x - p.x > max_gap) {
                    draw(&mut path);
                }
                path.push(POINT { x, y: y(lo) });
                if y(lo) != y(hi) {
                    path.push(POINT { x, y: y(hi) });
                }
            }
            draw(&mut path);
            SelectObject(dc, old);
            let _ = DeleteObject(HGDIOBJ(pen.0));
        }
        if let Some(header) = header {
            for trigger in &header.triggers {
                let flags = crate::assessment::reason_flag(&trigger.reason);
                if trigger.ts_ms < start
                    || trigger.ts_ms > end
                    || (flags != 0 && crate::assessment::severity(flags, series) == 0)
                {
                    continue;
                }
                let pen = CreatePen(
                    PS_DOT,
                    1,
                    if flags == 0 {
                        theme::AMBER
                    } else {
                        theme::DANGER
                    },
                );
                let old = SelectObject(dc, HGDIOBJ(pen.0));
                let x = plot.left
                    + ((trigger.ts_ms - start) as f64 / (end - start).max(1) as f64
                        * (plot.right - plot.left) as f64) as i32;
                let _ = MoveToEx(dc, x, plot.top, None);
                let _ = LineTo(dc, x, plot.bottom);
                SelectObject(dc, old);
                let _ = DeleteObject(HGDIOBJ(pen.0));
            }
        }
        let time = |ts| {
            if relative {
                return format!("{:.1} s", ts as f64 / 1000.0);
            }
            chrono::DateTime::from_timestamp_millis(ts as i64)
                .unwrap_or_default()
                .with_timezone(&chrono::Local)
                .format("%H:%M:%S")
                .to_string()
        };
        draw_text(dc, plot.left, plot.bottom + 3, &time(start));
        draw_text(
            dc,
            plot.right - (64.0 * k) as i32,
            plot.bottom + 3,
            &time(end),
        );
        SelectObject(dc, old_font);
    }
}
unsafe fn poll_save_png_and_timers(hwnd: HWND, s: &mut State) {
    unsafe {
        let mut relayout = false;
        if let Some(receiver) = &s.saving_png
            && let Ok(result) = receiver.try_recv()
        {
            s.saving_png = None;
            if let Some((bmp, _, _)) = s.card_preview.take() {
                let _ = DeleteObject(HGDIOBJ(bmp.0));
                relayout = true;
            }
            update_incident_actions(s);
            match result {
                Ok(Some(_)) => {
                    s.saved_png_until =
                        Some(std::time::Instant::now() + std::time::Duration::from_secs(2));
                    if let Ok(btn) = GetDlgItem(Some(hwnd), 303) {
                        set_text(btn, s.text.get("saved_png"));
                        relayout = true;
                    }
                }
                Ok(None) => {}
                Err(e) => {
                    let message = wide(&format!("{}\n\n{e:#}", s.text.get("operation_failed")));
                    let _ = MessageBoxW(
                        Some(hwnd),
                        PCWSTR(message.as_ptr()),
                        PCWSTR(wide(crate::branding::NAME).as_ptr()),
                        MB_OK | MB_ICONERROR,
                    );
                }
            }
        }
        let now = std::time::Instant::now();
        if s.copied_until.is_some_and(|until| now >= until) {
            s.copied_until = None;
            relayout = true;
        }
        if s.saved_png_until.is_some_and(|until| now >= until) {
            s.saved_png_until = None;
            if let Ok(btn) = GetDlgItem(Some(hwnd), 303) {
                set_text(btn, s.text.get("save_png"));
                relayout = true;
            }
        }
        if relayout {
            layout(hwnd, s);
        }
    }
}
unsafe extern "system" fn window_proc(hwnd: HWND, message: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    unsafe {
        if message == WM_NCCREATE {
            let create = &*(lp.0 as *const CREATESTRUCTW);
            SetWindowLongPtrW(hwnd, GWLP_USERDATA, create.lpCreateParams as isize);
        }
        let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut State;
        if let Some(s) = ptr.as_mut() {
            match message {
                WM_DRAWITEM => {
                    let item = &*(lp.0 as *const DRAWITEMSTRUCT);
                    if item.CtlType == ODT_COMBOBOX {
                        s.theme.combo_item(item, s.font, s.dpi);
                        return LRESULT(1);
                    }
                }
                WM_MEASUREITEM => {
                    let item = &mut *(lp.0 as *mut MEASUREITEMSTRUCT);
                    if item.CtlType == ODT_COMBOBOX {
                        item.itemHeight = (28 * s.dpi / 96) as u32;
                        return LRESULT(1);
                    }
                }
                CONFIG_CHANGED => {
                    config_changed(hwnd, s);
                    return LRESULT(0);
                }
                ANALYSIS_CLOSED => {
                    if s.analysis_window.0 as usize == wp.0 {
                        s.analysis_window = HWND::default();
                    }
                    return LRESULT(0);
                }
                WM_SIZE => {
                    layout(hwnd, s);
                    return LRESULT(0);
                }
                WM_GETMINMAXINFO => {
                    let info = &mut *(lp.0 as *mut MINMAXINFO);
                    info.ptMinTrackSize = POINT {
                        x: 940 * s.dpi / 96,
                        y: 780 * s.dpi / 96,
                    };
                    return LRESULT(0);
                }
                WM_DPICHANGED => {
                    s.dpi = (wp.0 & 0xffff) as i32;
                    update_fonts(s);
                    let r = &*(lp.0 as *const RECT);
                    let _ = SetWindowPos(
                        hwnd,
                        None,
                        r.left,
                        r.top,
                        r.right - r.left,
                        r.bottom - r.top,
                        SWP_NOZORDER | SWP_NOACTIVATE,
                    );
                    layout(hwnd, s);
                    return LRESULT(0);
                }
                WM_TIMER => {
                    if let Some(receiver) = &s.importing
                        && let Ok(result) = receiver.try_recv()
                    {
                        s.importing = None;
                        let _ = EnableWindow(GetDlgItem(Some(hwnd), 301).unwrap_or_default(), true);
                        match result {
                            Ok(Some(path)) => {
                                load_incidents(s);
                                if let Some(index) = s.paths.iter().position(|p| *p == path) {
                                    send(s.list, LB_SETCURSEL, WPARAM(index), LPARAM(0));
                                    select_incident(s);
                                }
                            }
                            Ok(None) => {}
                            Err(e) => {
                                let message =
                                    wide(&format!("{}\n\n{e:#}", s.text.get("operation_failed")));
                                let _ = MessageBoxW(
                                    Some(hwnd),
                                    PCWSTR(message.as_ptr()),
                                    PCWSTR(wide(crate::branding::NAME).as_ptr()),
                                    MB_OK | MB_ICONERROR,
                                );
                            }
                        }
                    }
                    poll_save_png_and_timers(hwnd, s);
                    poll_updates(hwnd, s);
                    refresh(s);
                    if s.page == 2
                        && s.last_incident_refresh.elapsed() >= std::time::Duration::from_secs(5)
                    {
                        load_incidents(s);
                        s.last_incident_refresh = std::time::Instant::now();
                    }
                    let _ = InvalidateRect(Some(hwnd), None, false);
                    return LRESULT(0);
                }
                WM_ERASEBKGND => return LRESULT(1),
                WM_CTLCOLORSTATIC | WM_CTLCOLORBTN | WM_CTLCOLOREDIT | WM_CTLCOLORLISTBOX => {
                    let dc = HDC(wp.0 as *mut _);
                    let ctl = HWND(lp.0 as *mut _);
                    let id = GetDlgCtrlID(ctl);
                    SetBkMode(dc, TRANSPARENT);
                    SetTextColor(
                        dc,
                        match id {
                            304 => theme::GREEN,
                            620 | 624 | 630 => theme::BLUE,
                            700 if matches!(
                                s.updater.phase,
                                stutter_watch::updater::UpdatePhase::Error(_)
                            ) =>
                            {
                                theme::DANGER
                            }
                            700 => theme::AMBER,
                            _ => theme::FOREGROUND,
                        },
                    );
                    let field = message == WM_CTLCOLOREDIT || message == WM_CTLCOLORLISTBOX;
                    SetBkColor(
                        dc,
                        if field {
                            theme::FIELD
                        } else {
                            theme::BACKGROUND
                        },
                    );
                    return LRESULT(if field {
                        s.theme.field.0
                    } else {
                        s.theme.background.0
                    } as isize);
                }
                WM_HSCROLL => {
                    let ctrl = HWND(lp.0 as *mut _);
                    let cid = GetDlgCtrlID(ctrl);
                    if matches!(cid, 638 | 647 | 650) {
                        let pos = send(ctrl, TBM_GETPOS, WPARAM(0), LPARAM(0)).0 as i32;
                        let (opacity, gw, scale, cfg_path, cfg_snap) = {
                            let mut d = s.shared.lock().unwrap_or_else(|p| p.into_inner());
                            match cid {
                                638 => d.config.hud.opacity_pct = pos.clamp(0, 100) as u8,
                                647 => d.config.hud.graph_width = pos.clamp(120, 600) as u16,
                                650 => d.config.hud.scale_pct = pos.clamp(75, 200) as u8,
                                _ => {}
                            }
                            (
                                d.config.hud.opacity_pct,
                                d.config.hud.graph_width,
                                d.config.hud.scale_pct,
                                d.config_path.clone(),
                                d.config.clone(),
                            )
                        };
                        match cid {
                            638 => {
                                if let Ok(lbl) = GetDlgItem(Some(hwnd), 639) {
                                    set_text(
                                        lbl,
                                        &format!("{}: {}%", s.text.get("hud_opacity"), opacity),
                                    );
                                }
                            }
                            647 => {
                                if let Ok(ed) = GetDlgItem(Some(hwnd), 648) {
                                    set_text(ed, &gw.to_string());
                                }
                            }
                            650 => {
                                if let Ok(lbl) = GetDlgItem(Some(hwnd), 651) {
                                    set_text(
                                        lbl,
                                        &format!("{}: {}%", s.text.get("hud_scale"), scale),
                                    );
                                }
                            }
                            _ => {}
                        }
                        if !cfg_path.as_os_str().is_empty() {
                            let _ = cfg_snap.save(&cfg_path);
                        }
                        return LRESULT(0);
                    }
                }
                WM_PAINT => {
                    paint(hwnd, s);
                    return LRESULT(0);
                }
                WM_COMMAND => {
                    match wp.0 & 0xffff {
                        2 => {
                            let _ = DestroyWindow(hwnd);
                        }
                        10..=13 => {
                            s.page = (wp.0 & 0xffff) - 10;
                            if s.page == 2 {
                                load_incidents(s);
                            }
                            poll_save_png_and_timers(hwnd, s);
                            refresh(s);
                            layout(hwnd, s);
                        }
                        20 => {
                            let _ = s.sender.try_send(Command::Mark);
                        }
                        21 => {
                            let _ = s.sender.try_send(Command::Pause);
                        }
                        22 => {
                            let _ = s.sender.try_send(Command::Quit);
                            let _ = DestroyWindow(hwnd);
                        }
                        301 if s.importing.is_none() => {
                            let config = s
                                .shared
                                .lock()
                                .unwrap_or_else(|p| p.into_inner())
                                .config
                                .clone();
                            let (tx, rx) = std::sync::mpsc::channel();
                            s.importing = Some(rx);
                            let owner = hwnd.0 as usize;
                            let _ = EnableWindow(HWND(lp.0 as *mut _), false);
                            std::thread::spawn(move || {
                                let _ = tx.send(import_mangohud(config, owner));
                            });
                        }
                        305 => {
                            if IsWindow(Some(s.analysis_window)).as_bool() {
                                let _ = SetForegroundWindow(s.analysis_window);
                            } else {
                                match workbench_window::open(
                                    hwnd,
                                    Arc::clone(&s.shared),
                                    s.sender.clone(),
                                ) {
                                    Ok(window) => s.analysis_window = window,
                                    Err(error) => {
                                        let _ = MessageBoxW(
                                            Some(hwnd),
                                            PCWSTR(wide(&error.to_string()).as_ptr()),
                                            PCWSTR(wide(s.text.get("operation_failed")).as_ptr()),
                                            MB_OK | MB_ICONERROR,
                                        );
                                    }
                                }
                            }
                        }
                        302 => {
                            if let Some(insight) = &s.selected_insight {
                                let summary = crate::incident_analysis::format_share_summary(
                                    insight, &s.text,
                                );
                                match copy_to_clipboard(hwnd, &summary) {
                                    Ok(()) => {
                                        s.copied_until = Some(
                                            std::time::Instant::now()
                                                + std::time::Duration::from_secs(2),
                                        );
                                        layout(hwnd, s);
                                    }
                                    Err(e) => {
                                        let message = wide(&format!(
                                            "{}\n\n{e:#}",
                                            s.text.get("operation_failed")
                                        ));
                                        let _ = MessageBoxW(
                                            Some(hwnd),
                                            PCWSTR(message.as_ptr()),
                                            PCWSTR(wide(crate::branding::NAME).as_ptr()),
                                            MB_OK | MB_ICONERROR,
                                        );
                                    }
                                }
                            }
                        }
                        303 if s.saving_png.is_none() && !s.incident.is_empty() => {
                            match render_incident_png_card(s) {
                                Ok(card) => {
                                    if let Some((old, _, _)) = s.card_preview.replace((
                                        card.bitmap,
                                        card.width,
                                        card.height,
                                    )) {
                                        let _ = DeleteObject(HGDIOBJ(old.0));
                                    }
                                    layout(hwnd, s);
                                    let _ = RedrawWindow(
                                        Some(hwnd),
                                        None,
                                        None,
                                        RDW_INVALIDATE | RDW_UPDATENOW,
                                    );
                                    let default_name = s
                                        .selected_insight
                                        .as_ref()
                                        .filter(|i| i.start_ms > 0)
                                        .map(|i| {
                                            let ts = chrono::DateTime::<chrono::Utc>::from_timestamp_millis(
                                                i.start_ms as i64,
                                            )
                                            .unwrap_or_default()
                                            .format("%Y%m%d-%H%M%S");
                                            format!("stutter-watch-incident-{ts}.png")
                                        })
                                        .unwrap_or_else(|| "stutter-watch-incident.png".into());
                                    let (tx, rx) = std::sync::mpsc::channel();
                                    s.saving_png = Some(rx);
                                    update_incident_actions(s);
                                    let owner = hwnd.0 as usize;
                                    let png_bytes = card.png;
                                    std::thread::spawn(move || {
                                        let _ = tx.send(save_incident_png(
                                            owner,
                                            default_name,
                                            png_bytes,
                                        ));
                                    });
                                }
                                Err(e) => {
                                    let message = wide(&format!(
                                        "{}\n\n{e:#}",
                                        s.text.get("operation_failed")
                                    ));
                                    let _ = MessageBoxW(
                                        Some(hwnd),
                                        PCWSTR(message.as_ptr()),
                                        PCWSTR(wide(crate::branding::NAME).as_ptr()),
                                        MB_OK | MB_ICONERROR,
                                    );
                                }
                            }
                        }
                        600..=606 => {
                            if let Some(receiver) = &s.saving_png
                                && let Ok(result) = receiver.try_recv()
                            {
                                s.saving_png = None;
                                update_incident_actions(s);
                                match result {
                                    Ok(Some(_)) => {
                                        s.saved_png_until = Some(
                                            std::time::Instant::now()
                                                + std::time::Duration::from_secs(2),
                                        );
                                        if let Ok(btn) = GetDlgItem(Some(hwnd), 303) {
                                            set_text(btn, s.text.get("saved_png"));
                                            layout(hwnd, s);
                                        }
                                    }
                                    Ok(None) => {}
                                    Err(e) => {
                                        let message = wide(&format!(
                                            "{}\n\n{e:#}",
                                            s.text.get("operation_failed")
                                        ));
                                        let _ = MessageBoxW(
                                            Some(hwnd),
                                            PCWSTR(message.as_ptr()),
                                            PCWSTR(wide(crate::branding::NAME).as_ptr()),
                                            MB_OK | MB_ICONERROR,
                                        );
                                    }
                                }
                            }
                            let now = std::time::Instant::now();
                            let mut relayout = false;
                            if s.copied_until.is_some_and(|until| now >= until) {
                                s.copied_until = None;
                                if let Ok(btn) = GetDlgItem(Some(hwnd), 302) {
                                    set_text(btn, s.text.get("copy_summary"));
                                    relayout = true;
                                }
                            }
                            if s.saved_png_until.is_some_and(|until| now >= until) {
                                s.saved_png_until = None;
                                if let Ok(btn) = GetDlgItem(Some(hwnd), 303) {
                                    set_text(btn, s.text.get("save_png"));
                                    relayout = true;
                                }
                            }
                            if relayout {
                                layout(hwnd, s);
                            }
                            refresh(s);
                        }
                        612 => {
                            let display = draft_tray(s);
                            let selected_lang =
                                send(s.language, CB_GETCURSEL, WPARAM(0), LPARAM(0)).0 as usize;
                            let next_lang = LANGUAGES.get(selected_lang).copied().unwrap_or("en");
                            let auto_check =
                                send(s.auto_update_check, BM_GETCHECK, WPARAM(0), LPARAM(0)).0 == 1;
                            let mut cfg = s
                                .shared
                                .lock()
                                .unwrap_or_else(|p| p.into_inner())
                                .config
                                .clone();
                            let lang_changed = cfg.language != next_lang;
                            cfg.tray_display = display.clone();
                            cfg.language = next_lang.to_owned();
                            cfg.updates.auto_check = auto_check;
                            if lang_changed {
                                let _ = s.sender.try_send(Command::Apply(Box::new(cfg)));
                            } else {
                                let _ = s.sender.try_send(Command::ApplyTray(display));
                                let _ = s.sender.try_send(Command::SaveUpdates(cfg.updates));
                            }
                        }
                        621 => {
                            let _ = s.sender.try_send(Command::Autostart);
                        }
                        622 => {
                            let _ = s.sender.try_send(Command::OpenLogs);
                        }
                        623 => {
                            let _ = s.sender.try_send(Command::Report);
                        }
                        625 => {
                            let auto_check =
                                send(s.auto_update_check, BM_GETCHECK, WPARAM(0), LPARAM(0)).0 == 1;
                            let mut updates_cfg = s
                                .shared
                                .lock()
                                .unwrap_or_else(|p| p.into_inner())
                                .config
                                .updates
                                .clone();
                            updates_cfg.auto_check = auto_check;
                            let _ = s.sender.try_send(Command::SaveUpdates(updates_cfg));
                        }
                        626 => {
                            s.updater.check_now();
                            update_banner_ui(hwnd, s);
                        }
                        631..=663 => {
                            let cid = wp.0 & 0xffff;
                            if cid == 656 {
                                if IsWindow(Some(s.node_window)).as_bool() {
                                    let _ = SetForegroundWindow(s.node_window);
                                } else if let Ok(w) =
                                    node_editor_win::open(hwnd, Arc::clone(&s.shared))
                                {
                                    s.node_window = w;
                                }
                                return LRESULT(0);
                            }
                            if cid == 657 {
                                let logs_dir = s
                                    .shared
                                    .lock()
                                    .unwrap_or_else(|p| p.into_inner())
                                    .config
                                    .logs_dir
                                    .clone();
                                let dest = logs_dir.join(format!(
                                    "stutter-watch-report-{}.log",
                                    stutter_watch::model::now_ms()
                                ));
                                match stutter_watch::diag_log::export_bundle(
                                    &dest,
                                    &logs_dir,
                                    "Windows desktop",
                                ) {
                                    Ok(()) => {
                                        stutter_watch::diag_log::acknowledge_crash(&logs_dir);
                                        let msg = wide(&format!(
                                            "{}: {}",
                                            s.text.get("saved_png"),
                                            dest.display()
                                        ));
                                        let _ = MessageBoxW(
                                            Some(hwnd),
                                            PCWSTR(msg.as_ptr()),
                                            PCWSTR(wide(crate::branding::NAME).as_ptr()),
                                            MB_OK | MB_ICONINFORMATION,
                                        );
                                    }
                                    Err(e) => {
                                        let msg = wide(&format!("{e:#}"));
                                        let _ = MessageBoxW(
                                            Some(hwnd),
                                            PCWSTR(msg.as_ptr()),
                                            PCWSTR(wide(crate::branding::NAME).as_ptr()),
                                            MB_OK | MB_ICONERROR,
                                        );
                                    }
                                }
                                return LRESULT(0);
                            }
                            if cid == 658 {
                                if let Err(e) = apply(s) {
                                    let text = wide(&format!("{e:#}"));
                                    let _ = MessageBoxW(
                                        Some(hwnd),
                                        PCWSTR(text.as_ptr()),
                                        PCWSTR(wide(crate::branding::NAME).as_ptr()),
                                        MB_OK | MB_ICONERROR,
                                    );
                                }
                                return LRESULT(0);
                            }
                            let is_checked = |id: i32| {
                                GetDlgItem(Some(hwnd), id).is_ok_and(|c| {
                                    send(c, BM_GETCHECK, WPARAM(0), LPARAM(0)).0 == 1
                                })
                            };
                            let combo_sel = |id: i32| {
                                GetDlgItem(Some(hwnd), id)
                                    .map(|c| send(c, CB_GETCURSEL, WPARAM(0), LPARAM(0)).0 as usize)
                                    .unwrap_or(0)
                            };
                            let edit_u16 = |id: i32| {
                                GetDlgItem(Some(hwnd), id)
                                    .ok()
                                    .and_then(|c| window_text(c).trim().parse::<u16>().ok())
                            };
                            let gw_edit = if cid == 648 && (wp.0 >> 16) as u32 == EN_CHANGE {
                                edit_u16(648).filter(|v| (120..=600).contains(v))
                            } else {
                                None
                            };
                            let mx_edit =
                                if matches!(cid, 654 | 655) && (wp.0 >> 16) as u32 == EN_CHANGE {
                                    edit_u16(654).filter(|v| *v <= 500)
                                } else {
                                    None
                                };
                            let my_edit =
                                if matches!(cid, 654 | 655) && (wp.0 >> 16) as u32 == EN_CHANGE {
                                    edit_u16(655).filter(|v| *v <= 500)
                                } else {
                                    None
                                };
                            let (sync_slider_gw, cfg_path, cfg_snap) = {
                                let mut d = s.shared.lock().unwrap_or_else(|p| p.into_inner());
                                d.config.hud.enabled = is_checked(631);
                                d.config.hud.auto_show_in_game = is_checked(632);
                                d.config.hud.text_outline = is_checked(653);
                                d.config.hud.layout = if is_checked(634) {
                                    crate::config::HudLayout::CompactBar
                                } else {
                                    crate::config::HudLayout::StackedGraph
                                };
                                d.config.hud.show_fps = is_checked(640);
                                d.config.hud.show_low_1pct = is_checked(641);
                                d.config.hud.show_frame_ms = is_checked(642);
                                d.config.hud.show_cpu = is_checked(643);
                                d.config.hud.show_gpu = is_checked(644);
                                d.config.hud.show_ram = is_checked(645);
                                d.config.hud.show_dpc_delay = is_checked(646);
                                d.config.hud.show_gpu_temp = is_checked(660);
                                d.config.hud.show_gpu_clock = is_checked(661);
                                d.config.hud.show_gpu_power = is_checked(662);
                                d.config.hud.show_vram = is_checked(663);
                                d.config.hud.corner = match combo_sel(635) {
                                    1 => crate::config::HudCorner::TopRight,
                                    2 => crate::config::HudCorner::BottomLeft,
                                    3 => crate::config::HudCorner::BottomRight,
                                    _ => crate::config::HudCorner::TopLeft,
                                };
                                d.config.collection.rate_mode = match combo_sel(636) {
                                    1 => crate::config::RateMode::High,
                                    2 => crate::config::RateMode::Standard,
                                    _ => crate::config::RateMode::AutoGame,
                                };
                                d.config.hud.accent = match combo_sel(652) {
                                    1 => crate::config::HudAccent::Severity,
                                    2 => crate::config::HudAccent::Cyan,
                                    3 => crate::config::HudAccent::Green,
                                    4 => crate::config::HudAccent::White,
                                    _ => crate::config::HudAccent::RtssOrange,
                                };
                                let mut sync_gw = None;
                                if let Some(gw) = gw_edit
                                    && d.config.hud.graph_width != gw
                                {
                                    d.config.hud.graph_width = gw;
                                    sync_gw = Some(gw);
                                }
                                if let Some(mx) = mx_edit {
                                    d.config.hud.margin_x = mx;
                                }
                                if let Some(my) = my_edit {
                                    d.config.hud.margin_y = my;
                                }
                                (sync_gw, d.config_path.clone(), d.config.clone())
                            };
                            if let Some(gw) = sync_slider_gw
                                && let Ok(sl) = GetDlgItem(Some(hwnd), 647)
                            {
                                send(sl, TBM_SETPOS, WPARAM(1), LPARAM(gw as isize));
                            }
                            if !cfg_path.as_os_str().is_empty() {
                                let _ = cfg_snap.save(&cfg_path);
                            }
                        }
                        701 => {
                            let config_path = s
                                .shared
                                .lock()
                                .unwrap_or_else(|p| p.into_inner())
                                .config_path
                                .clone();
                            s.updater.start_install(config_path);
                            update_banner_ui(hwnd, s);
                        }
                        702 => {
                            if let Some(version) = s.updater.dismiss() {
                                let mut updates_cfg = s
                                    .shared
                                    .lock()
                                    .unwrap_or_else(|p| p.into_inner())
                                    .config
                                    .updates
                                    .clone();
                                updates_cfg.dismissed_version = version;
                                let _ = s.sender.try_send(Command::SaveUpdates(updates_cfg));
                            }
                            update_banner_ui(hwnd, s);
                            layout(hwnd, s);
                        }
                        205 => {
                            open_details(hwnd, s);
                            if let Some(receiver) = &s.saving_png
                                && let Ok(result) = receiver.try_recv()
                            {
                                s.saving_png = None;
                                update_incident_actions(s);
                                match result {
                                    Ok(Some(_)) => {
                                        s.saved_png_until = Some(
                                            std::time::Instant::now()
                                                + std::time::Duration::from_secs(2),
                                        );
                                        if let Ok(btn) = GetDlgItem(Some(hwnd), 303) {
                                            set_text(btn, s.text.get("saved_png"));
                                            layout(hwnd, s);
                                        }
                                    }
                                    Ok(None) => {}
                                    Err(e) => {
                                        let message = wide(&format!(
                                            "{}\n\n{e:#}",
                                            s.text.get("operation_failed")
                                        ));
                                        let _ = MessageBoxW(
                                            Some(hwnd),
                                            PCWSTR(message.as_ptr()),
                                            PCWSTR(wide(crate::branding::NAME).as_ptr()),
                                            MB_OK | MB_ICONERROR,
                                        );
                                    }
                                }
                            }
                            let now = std::time::Instant::now();
                            let mut relayout = false;
                            if s.copied_until.is_some_and(|until| now >= until) {
                                s.copied_until = None;
                                if let Ok(btn) = GetDlgItem(Some(hwnd), 302) {
                                    set_text(btn, s.text.get("copy_summary"));
                                    relayout = true;
                                }
                            }
                            if s.saved_png_until.is_some_and(|until| now >= until) {
                                s.saved_png_until = None;
                                if let Ok(btn) = GetDlgItem(Some(hwnd), 303) {
                                    set_text(btn, s.text.get("save_png"));
                                    relayout = true;
                                }
                            }
                            if relayout {
                                layout(hwnd, s);
                            }
                            refresh(s);
                        }
                        204 => {
                            if let Err(e) = apply(s) {
                                let text = wide(&format!("{e:#}"));
                                let _ = MessageBoxW(
                                    Some(hwnd),
                                    PCWSTR(text.as_ptr()),
                                    PCWSTR(wide(crate::branding::NAME).as_ptr()),
                                    MB_OK | MB_ICONERROR,
                                );
                            }
                        }
                        300 if (wp.0 >> 16) as u32 == LBN_SELCHANGE => {
                            select_incident(s);
                            let _ = InvalidateRect(Some(hwnd), None, false);
                        }
                        400..=407 => {
                            let id = wp.0 & 0xffff;
                            s.shown[id - 400] =
                                send(HWND(lp.0 as *mut _), BM_GETCHECK, WPARAM(0), LPARAM(0)).0
                                    == 1;
                            let _ = InvalidateRect(Some(hwnd), None, false);
                        }
                        _ => {}
                    }
                    return LRESULT(0);
                }
                WM_CLOSE => {
                    let _ = DestroyWindow(hwnd);
                    return LRESULT(0);
                }
                WM_NCDESTROY => {
                    SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
                    let _ = KillTimer(Some(hwnd), 1);
                    if IsWindow(Some(s.details_window)).as_bool() {
                        let _ = DestroyWindow(s.details_window);
                    }
                    drop(Box::from_raw(ptr));
                    return DefWindowProcW(hwnd, message, wp, lp);
                }
                _ => {}
            }
        }
        DefWindowProcW(hwnd, message, wp, lp)
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn incidents_open_with_a_selection_and_keep_it_when_new_rows_arrive() {
        let a = PathBuf::from("incident-a.jsonl");
        let b = PathBuf::from("incident-b.jsonl");
        let new = PathBuf::from("incident-new.jsonl");
        assert_eq!(
            incident_selection(&[], &[a.clone(), b.clone()], -1),
            Some(0)
        );
        assert_eq!(
            incident_selection(
                &[a.clone(), b.clone()],
                &[new.clone(), a.clone(), b.clone()],
                1
            ),
            Some(2)
        );
        assert_eq!(incident_selection(&[a, b], &[new], 1), Some(0));
        assert_eq!(incident_selection(&[], &[], -1), None);
    }
    #[test]
    fn short_alerts_keep_their_color_and_do_not_bridge_quiet_time() {
        let points = vec![
            Point {
                ts: 1000,
                values: [None; 8],
                alerts: crate::assessment::WINDOW,
                span_ms: 50,
            },
            Point {
                ts: 9000,
                values: [None; 8],
                alerts: crate::assessment::CPU_BUSY,
                span_ms: 500,
            },
        ];
        let delay = alert_bands(&points, &[4], 0, 10_000, 100);
        assert_eq!(delay.len(), 1);
        assert_eq!(delay[0].2, 2);
        assert!(delay[0].1 - delay[0].0 >= 2);
        let load = alert_bands(&points, &[0], 0, 10_000, 100);
        assert_eq!(load.len(), 1);
        assert_eq!(load[0].2, 1);
        assert!(delay[0].1 < load[0].0);
        assert!(alert_bands(&points, &[1], 0, 10_000, 100).is_empty());
    }
    #[test]
    fn envelope_preserves_a_single_short_peak() {
        let points: Vec<_> = (0..1000)
            .map(|i| Point {
                ts: i,
                values: [Some(if i == 513 { 250.0 } else { 1.0 }); 8],
                alerts: 0,
                span_ms: 1,
            })
            .collect();
        let e = envelope(&points, 0, 0, 999, 10);
        assert_eq!(e.len(), 10);
        assert_eq!(e.iter().map(|v| v.2).max_by(f64::total_cmp), Some(250.0));
    }
    #[test]
    fn renders_dark_incident_card_png() {
        let fonts = theme::Fonts::new();
        let font = fonts.font(crate::design::BODY_SIZE, 96, "en");
        let small = fonts.font(crate::design::SMALL_SIZE, 96, "en");
        let points = vec![
            Point {
                ts: 1_000,
                values: [
                    Some(22.0),
                    Some(61.0),
                    None,
                    Some(16.0),
                    Some(12.0),
                    None,
                    None,
                    None,
                ],
                alerts: 0,
                span_ms: 500,
            },
            Point {
                ts: 2_000,
                values: [
                    Some(84.0),
                    Some(64.0),
                    None,
                    Some(142.0),
                    Some(165.0),
                    None,
                    None,
                    None,
                ],
                alerts: crate::assessment::PRESENT,
                span_ms: 500,
            },
        ];
        let mut insight = crate::incident_analysis::IncidentInsight {
            flags: crate::assessment::PRESENT,
            start_ms: 1_000,
            end_ms: 2_000,
            samples: 2,
            ..Default::default()
        };
        insight
            .drivers
            .push(crate::incident_analysis::DriverCulprit {
                name: "nvlddmkm.sys".into(),
                unresolved: false,
                max_ms: 14.2,
                count: 1,
            });
        let card = unsafe {
            render_card_bytes(
                &points,
                None,
                Some(&insight),
                false,
                &Text::new("en"),
                font,
                small,
            )
            .unwrap()
        };
        unsafe {
            let _ = DeleteObject(HGDIOBJ(card.bitmap.0));
            let _ = DeleteObject(HGDIOBJ(font.0));
            let _ = DeleteObject(HGDIOBJ(small.0));
        }
        assert_eq!(&card.png[..8], b"\x89PNG\r\n\x1a\n");
        assert!(card.png.len() > 2000);
        assert!(card.height >= 490);
    }
}
