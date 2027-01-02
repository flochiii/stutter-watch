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
mod layout;
#[path = "../node_editor_win.rs"]
mod node_editor_win;
mod render;
mod state;
#[cfg(test)]
mod tests;
#[path = "../workbench_window/mod.rs"]
mod workbench_window;

use layout::*;
use render::*;
use state::*;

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
pub(super) struct Surface {
    pub(super) dc: HDC,
    pub(super) bitmap: HBITMAP,
    pub(super) previous: HGDIOBJ,
    pub(super) width: i32,
    pub(super) height: i32,
}
impl Surface {
    pub(super) unsafe fn new(target: HDC, width: i32, height: i32) -> Option<Self> {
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

pub(super) struct State {
    pub(super) shared: Arc<Mutex<Dashboard>>,
    pub(super) sender: SyncSender<Command>,
    pub(super) text: Text,
    pub(super) page: usize,
    pub(super) font: HFONT,
    pub(super) small_font: HFONT,
    pub(super) fonts: theme::Fonts,
    pub(super) controls: Vec<(HWND, usize)>,
    pub(super) checks: Vec<HWND>,
    pub(super) tray_checks: Vec<HWND>,
    pub(super) tray_preview: HWND,
    pub(super) preview_width: i32,
    pub(super) mode: HWND,
    pub(super) budget: HWND,
    pub(super) retention: HWND,
    pub(super) language: HWND,
    pub(super) footer: HWND,
    pub(super) list: HWND,
    pub(super) paths: Vec<PathBuf>,
    pub(super) rows: Vec<String>,
    pub(super) incident_rows:
        std::collections::HashMap<PathBuf, (std::time::SystemTime, u64, String)>,
    pub(super) tooltip: HWND,
    pub(super) help_texts: Vec<Vec<u16>>,
    pub(super) incident: Vec<Point>,
    pub(super) selected_header: Option<Incident>,
    pub(super) selected_insight: Option<crate::incident_analysis::IncidentInsight>,
    pub(super) mango_view: bool,
    pub(super) importing: Option<std::sync::mpsc::Receiver<Result<Option<PathBuf>>>>,
    pub(super) saving_png: Option<std::sync::mpsc::Receiver<Result<Option<PathBuf>>>>,
    pub(super) copied_until: Option<std::time::Instant>,
    pub(super) saved_png_until: Option<std::time::Instant>,
    pub(super) card_preview: Option<(HBITMAP, i32, i32)>,
    pub(super) incident_message: Option<&'static str>,
    pub(super) dpi: i32,
    pub(super) last_incident_refresh: std::time::Instant,
    pub(super) shown: [bool; 10],
    pub(super) scroll_y: i32,
    pub(super) content_height: i32,
    pub(super) scroll_host: HWND,
    pub(super) scroll_viewport_h: i32,
    pub(super) scroll_content_h: i32,
    pub(super) scroll_dragging: bool,
    pub(super) scroll_drag_offset: i32,
    pub(super) scroll_thumb_hover: bool,
    pub(super) list_scroll: HWND,
    pub(super) list_scroll_dragging: bool,
    pub(super) list_scroll_offset: i32,
    pub(super) list_scroll_hover: bool,
    pub(super) ui_k: f64,
    pub(super) surface: Option<Surface>,
    pub(super) theme: Theme,
    pub(super) details_window: HWND,
    pub(super) details_edit: HWND,
    pub(super) analysis_window: HWND,
    pub(super) node_window: HWND,
    pub(super) updater: stutter_watch::updater::UpdateController,
    pub(super) autostart_check: HWND,
    pub(super) auto_update_check: HWND,
    pub(super) mcp_enabled_check: HWND,
    pub(super) mcp_additive_check: HWND,
    pub(super) mcp_configure_check: HWND,
    pub(super) mcp_destructive_check: HWND,
    pub(super) update_status_label: HWND,
    pub(super) banner_label: HWND,
    pub(super) banner_action: HWND,
    pub(super) banner_dismiss: HWND,
    pub(super) syncing_hud: bool,
    pub(super) pending_slider: Option<(Config, Config)>,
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

pub(super) struct Snapshot {
    pub(super) config: Config,
    pub(super) paused: bool,
    pub(super) latest: Option<Arc<Sample>>,
    pub(super) recording: Status,
    pub(super) observed_seconds: f64,
    pub(super) warnings: Vec<String>,
    pub(super) samples: u64,
    pub(super) game_decision: Option<crate::dashboard::GameDecision>,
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
            hbrBackground: CreateSolidBrush(theme::BACKGROUND),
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
            shown: [true; 10],
            scroll_y: 0,
            content_height: 0,
            scroll_host: HWND::default(),
            scroll_viewport_h: 0,
            scroll_content_h: 0,
            scroll_dragging: false,
            scroll_drag_offset: 0,
            scroll_thumb_hover: false,
            list_scroll: HWND::default(),
            list_scroll_dragging: false,
            list_scroll_offset: 0,
            list_scroll_hover: false,
            ui_k: 0.85,
            surface: None,
            theme: Theme::new(),
            details_window: HWND::default(),
            analysis_window: HWND::default(),
            node_window: HWND::default(),
            details_edit: HWND::default(),
            updater: stutter_watch::updater::UpdateController::default(),
            autostart_check: HWND::default(),
            auto_update_check: HWND::default(),
            mcp_enabled_check: HWND::default(),
            mcp_additive_check: HWND::default(),
            mcp_configure_check: HWND::default(),
            mcp_destructive_check: HWND::default(),
            update_status_label: HWND::default(),
            banner_label: HWND::default(),
            banner_action: HWND::default(),
            banner_dismiss: HWND::default(),
            syncing_hud: false,
            pending_slider: None,
        });
        let raw = Box::into_raw(state);
        let result = CreateWindowExW(
            WINDOW_EX_STYLE::default(),
            class,
            PCWSTR(wide(crate::branding::NAME).as_ptr()),
            WS_OVERLAPPEDWINDOW | WS_CLIPCHILDREN,
            CW_USEDEFAULT,
            CW_USEDEFAULT,
            crate::design::DEFAULT_WIDTH,
            crate::design::DEFAULT_HEIGHT,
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
            let width = (crate::design::DEFAULT_WIDTH as f64 * k) as i32;
            let height = (crate::design::DEFAULT_HEIGHT as f64 * k) as i32;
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
        let mut client_rect = RECT::default();
        let _ = GetClientRect(hwnd, &mut client_rect);
        let initial_k = crate::design::ui_scale((*raw).dpi, client_rect.right, client_rect.bottom);
        (*raw).ui_k = initial_k;
        let font_dpi = (initial_k * 96.0).round().max(68.0) as i32;
        (*raw).font = (*raw)
            .fonts
            .font(crate::design::BODY_SIZE, font_dpi, &config.language);
        (*raw).small_font =
            (*raw)
                .fonts
                .font(crate::design::SMALL_SIZE, font_dpi, &config.language);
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
        let _ = RedrawWindow(
            Some(hwnd),
            None,
            None,
            RDW_INVALIDATE | RDW_UPDATENOW | RDW_ALLCHILDREN,
        );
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
                        let eff_dpi = (s.ui_k * 96.0).round().max(68.0) as i32;
                        s.theme.combo_item(item, s.font, eff_dpi);
                        return LRESULT(1);
                    }
                }
                WM_MEASUREITEM => {
                    let item = &mut *(lp.0 as *mut MEASUREITEMSTRUCT);
                    if item.CtlType == ODT_COMBOBOX {
                        item.itemHeight = ((20.0 * s.ui_k).round().max(16.0)) as u32;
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
                        x: crate::design::MIN_WIDTH * s.dpi / 96,
                        y: crate::design::MIN_HEIGHT * s.dpi / 96,
                    };
                    return LRESULT(0);
                }
                WM_VSCROLL => {
                    if matches!(s.page, 1 | 3) {
                        let code = (wp.0 & 0xffff) as u32;
                        let max_pos = s.content_height.max(0);
                        let page = s.scroll_viewport_h.max(1);
                        let next = match code {
                            x if x == SB_LINEUP.0 as u32 => s.scroll_y - 28,
                            x if x == SB_LINEDOWN.0 as u32 => s.scroll_y + 28,
                            x if x == SB_PAGEUP.0 as u32 => s.scroll_y - page,
                            x if x == SB_PAGEDOWN.0 as u32 => s.scroll_y + page,
                            _ => s.scroll_y,
                        }
                        .clamp(0, max_pos);
                        if next != s.scroll_y {
                            s.scroll_y = next;
                            layout(hwnd, s);
                        }
                    }
                    return LRESULT(0);
                }
                WM_MOUSEWHEEL => {
                    if matches!(s.page, 1 | 3) {
                        let delta = ((wp.0 >> 16) as i16) as i32;
                        let step = -delta * 48 / 120;
                        let max_scroll = (s.content_height).max(0);
                        let next = (s.scroll_y + step).clamp(0, max_scroll);
                        if next != s.scroll_y {
                            s.scroll_y = next;
                            layout(hwnd, s);
                        }
                    }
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
                    if let Some((before, after)) = s.pending_slider.take() {
                        queue_slider_config(hwnd, s, before, after);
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
                    if !(s.page == 2 && s.card_preview.is_some()) {
                        let _ = InvalidateRect(Some(hwnd), None, false);
                    }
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
                    if matches!(cid, 638 | 647 | 650 | 690) {
                        let pos = send(ctrl, TBM_GETPOS, WPARAM(0), LPARAM(0)).0 as i32;
                        let (opacity, gw, scale, ui_scale, before, cfg_snap) = {
                            let before = s
                                .shared
                                .lock()
                                .unwrap_or_else(|p| p.into_inner())
                                .config
                                .clone();
                            let mut config = before.clone();
                            match cid {
                                638 => config.hud.opacity_pct = pos.clamp(0, 100) as u8,
                                647 => config.hud.graph_width = pos.clamp(120, 600) as u16,
                                650 => config.hud.scale_pct = pos.clamp(75, 200) as u8,
                                690 => config.ui_scale_pct = pos.clamp(75, 150) as u8,
                                _ => {}
                            }
                            (
                                config.hud.opacity_pct,
                                config.hud.graph_width,
                                config.hud.scale_pct,
                                config.ui_scale_pct,
                                before,
                                config,
                            )
                        };
                        match cid {
                            638 => {
                                if let Some(ed) = control_by_id(s, 693) {
                                    s.syncing_hud = true;
                                    set_text(ed, &opacity.to_string());
                                    let _ = RedrawWindow(
                                        Some(ed),
                                        None,
                                        None,
                                        RDW_INVALIDATE | RDW_UPDATENOW,
                                    );
                                    s.syncing_hud = false;
                                }
                            }
                            647 => {
                                if let Some(ed) = control_by_id(s, 648) {
                                    s.syncing_hud = true;
                                    set_text(ed, &gw.to_string());
                                    let _ = RedrawWindow(
                                        Some(ed),
                                        None,
                                        None,
                                        RDW_INVALIDATE | RDW_UPDATENOW,
                                    );
                                    s.syncing_hud = false;
                                }
                            }
                            650 => {
                                if let Some(lbl) = control_by_id(s, 651) {
                                    set_text(
                                        lbl,
                                        &format!("{}: {}%", s.text.get("hud_scale"), scale),
                                    );
                                }
                            }
                            690 => {
                                if let Some(ed) = control_by_id(s, 692) {
                                    s.syncing_hud = true;
                                    set_text(ed, &ui_scale.to_string());
                                    let _ = RedrawWindow(
                                        Some(ed),
                                        None,
                                        None,
                                        RDW_INVALIDATE | RDW_UPDATENOW,
                                    );
                                    s.syncing_hud = false;
                                }
                            }
                            _ => {}
                        }
                        let code = (wp.0 & 0xffff) as u32;
                        if code != 5 {
                            queue_slider_config(hwnd, s, before, cfg_snap);
                            if cid == 690 {
                                layout(hwnd, s);
                            }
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
                            s.scroll_y = 0;
                            if s.page == 2 {
                                load_incidents(s);
                            }
                            if let Some((before, after)) = s.pending_slider.take() {
                                queue_slider_config(hwnd, s, before, after);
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
                                    let export_root = s
                                        .shared
                                        .lock()
                                        .unwrap_or_else(|poisoned| poisoned.into_inner())
                                        .config
                                        .logs_dir
                                        .clone();
                                    std::thread::spawn(move || {
                                        let _ = tx.send(save_incident_png(
                                            owner,
                                            default_name,
                                            png_bytes,
                                            export_root,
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
                            let before = s
                                .shared
                                .lock()
                                .unwrap_or_else(|p| p.into_inner())
                                .config
                                .clone();
                            let mut cfg = before.clone();
                            cfg.tray_display = display.clone();
                            cfg.language = next_lang.to_owned();
                            cfg.updates.auto_check = auto_check;
                            cfg.mcp.enabled =
                                send(s.mcp_enabled_check, BM_GETCHECK, WPARAM(0), LPARAM(0)).0 == 1;
                            cfg.mcp.scopes.additive =
                                send(s.mcp_additive_check, BM_GETCHECK, WPARAM(0), LPARAM(0)).0
                                    == 1;
                            cfg.mcp.scopes.configure =
                                send(s.mcp_configure_check, BM_GETCHECK, WPARAM(0), LPARAM(0)).0
                                    == 1;
                            cfg.mcp.scopes.destructive =
                                send(s.mcp_destructive_check, BM_GETCHECK, WPARAM(0), LPARAM(0)).0
                                    == 1;
                            submit_config(hwnd, s, before, cfg);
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
                            let enabled =
                                send(s.auto_update_check, BM_GETCHECK, WPARAM(0), LPARAM(0)).0 == 1;
                            if let Err(error) = s.sender.try_send(Command::SaveUpdates(
                                crate::tray::UpdateSetting::AutoCheck(enabled),
                            )) {
                                show_config_error(hwnd, s, &error.to_string());
                            }
                        }
                        626 => {
                            s.updater.check_now();
                            update_banner_ui(hwnd, s);
                        }
                        671..=674 => {
                            let before = s
                                .shared
                                .lock()
                                .unwrap_or_else(|p| p.into_inner())
                                .config
                                .clone();
                            let mut cfg = before.clone();
                            cfg.mcp.enabled =
                                send(s.mcp_enabled_check, BM_GETCHECK, WPARAM(0), LPARAM(0)).0 == 1;
                            cfg.mcp.scopes.additive =
                                send(s.mcp_additive_check, BM_GETCHECK, WPARAM(0), LPARAM(0)).0
                                    == 1;
                            cfg.mcp.scopes.configure =
                                send(s.mcp_configure_check, BM_GETCHECK, WPARAM(0), LPARAM(0)).0
                                    == 1;
                            cfg.mcp.scopes.destructive =
                                send(s.mcp_destructive_check, BM_GETCHECK, WPARAM(0), LPARAM(0)).0
                                    == 1;
                            submit_config(hwnd, s, before, cfg);
                        }
                        692 | 693 => {
                            if s.syncing_hud || (wp.0 >> 16) as u32 != EN_CHANGE {
                                return LRESULT(0);
                            }
                            let cid = wp.0 & 0xffff;
                            let val = control_by_id(s, cid as i32)
                                .and_then(|c| window_text(c).trim().parse::<u8>().ok());
                            let Some(val) = val else {
                                return LRESULT(0);
                            };
                            let (valid, before, after, slider_id) = {
                                let before = s
                                    .shared
                                    .lock()
                                    .unwrap_or_else(|p| p.into_inner())
                                    .config
                                    .clone();
                                let mut config = before.clone();
                                if cid == 692 && (75..=150).contains(&val) {
                                    config.ui_scale_pct = val;
                                    (true, before, config, 690)
                                } else if cid == 693 && val <= 100 {
                                    config.hud.opacity_pct = val;
                                    (true, before, config, 638)
                                } else {
                                    (false, before.clone(), before, 0)
                                }
                            };
                            if valid {
                                if let Some(sl) = control_by_id(s, slider_id) {
                                    send(sl, TBM_SETPOS, WPARAM(1), LPARAM(val as isize));
                                    let _ = RedrawWindow(
                                        Some(sl),
                                        None,
                                        None,
                                        RDW_INVALIDATE | RDW_UPDATENOW,
                                    );
                                }
                                queue_slider_config(hwnd, s, before, after);
                                if cid == 692 {
                                    layout(hwnd, s);
                                }
                            }
                        }
                        631..=663 => {
                            if s.syncing_hud {
                                return LRESULT(0);
                            }
                            let cid = wp.0 & 0xffff;
                            if cid == 656 {
                                if IsWindow(Some(s.node_window)).as_bool() {
                                    let _ = SetForegroundWindow(s.node_window);
                                } else if let Ok(w) = node_editor_win::open(
                                    hwnd,
                                    Arc::clone(&s.shared),
                                    s.sender.clone(),
                                ) {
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
                                control_by_id(s, id).is_some_and(|c| {
                                    send(c, BM_GETCHECK, WPARAM(0), LPARAM(0)).0 == 1
                                })
                            };
                            let combo_sel = |id: i32| {
                                control_by_id(s, id)
                                    .map(|c| send(c, CB_GETCURSEL, WPARAM(0), LPARAM(0)).0 as usize)
                                    .unwrap_or(0)
                            };
                            let edit_u16 = |id: i32| {
                                control_by_id(s, id)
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
                            let (sync_slider_gw, before, cfg_snap) = {
                                let before = s
                                    .shared
                                    .lock()
                                    .unwrap_or_else(|p| p.into_inner())
                                    .config
                                    .clone();
                                let mut config = before.clone();
                                config.hud.enabled = is_checked(631);
                                config.hud.auto_show_in_game = is_checked(632);
                                config.hud.text_outline = is_checked(653);
                                config.hud.layout = if is_checked(634) {
                                    crate::config::HudLayout::CompactBar
                                } else {
                                    crate::config::HudLayout::StackedGraph
                                };
                                config.hud.show_fps = is_checked(640);
                                config.hud.show_low_1pct = is_checked(641);
                                config.hud.show_frame_ms = is_checked(642);
                                config.hud.show_cpu = is_checked(643);
                                config.hud.show_gpu = is_checked(644);
                                config.hud.show_ram = is_checked(645);
                                config.hud.show_dpc_delay = is_checked(646);
                                config.hud.show_gpu_temp = is_checked(660);
                                config.hud.show_gpu_clock = is_checked(661);
                                config.hud.show_gpu_power = is_checked(662);
                                config.hud.show_vram = is_checked(663);
                                config.hud.corner = match combo_sel(635) {
                                    1 => crate::config::HudCorner::TopRight,
                                    2 => crate::config::HudCorner::BottomLeft,
                                    3 => crate::config::HudCorner::BottomRight,
                                    _ => crate::config::HudCorner::TopLeft,
                                };
                                config.collection.rate_mode = match combo_sel(636) {
                                    1 => crate::config::RateMode::High,
                                    2 => crate::config::RateMode::Standard,
                                    _ => crate::config::RateMode::AutoGame,
                                };
                                config.hud.accent = match combo_sel(652) {
                                    1 => crate::config::HudAccent::Severity,
                                    2 => crate::config::HudAccent::Cyan,
                                    3 => crate::config::HudAccent::Green,
                                    4 => crate::config::HudAccent::White,
                                    _ => crate::config::HudAccent::RtssOrange,
                                };
                                let mut sync_gw = None;
                                if let Some(gw) = gw_edit
                                    && config.hud.graph_width != gw
                                {
                                    config.hud.graph_width = gw;
                                    sync_gw = Some(gw);
                                }
                                if let Some(mx) = mx_edit {
                                    config.hud.margin_x = mx;
                                }
                                if let Some(my) = my_edit {
                                    config.hud.margin_y = my;
                                }
                                (sync_gw, before, config)
                            };
                            if let Some(gw) = sync_slider_gw
                                && let Some(sl) = control_by_id(s, 647)
                            {
                                send(sl, TBM_SETPOS, WPARAM(1), LPARAM(gw as isize));
                                let _ = RedrawWindow(
                                    Some(sl),
                                    None,
                                    None,
                                    RDW_INVALIDATE | RDW_UPDATENOW,
                                );
                            }
                            submit_config(hwnd, s, before, cfg_snap);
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
                            if let Some(version) = s.updater.dismiss()
                                && let Err(error) = s.sender.try_send(Command::SaveUpdates(
                                    crate::tray::UpdateSetting::Dismiss(version),
                                ))
                            {
                                show_config_error(hwnd, s, &error.to_string());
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
                        400..=409 => {
                            let id = wp.0 & 0xffff;
                            s.shown[id - 400] =
                                send(HWND(lp.0 as *mut _), BM_GETCHECK, WPARAM(0), LPARAM(0)).0
                                    == 1;
                            let _ = InvalidateRect(Some(hwnd), None, false);
                        }
                        681..=684 if (wp.0 >> 16) as u32 == CBN_SELCHANGE => {
                            let slot = (wp.0 & 0xffff) - 681;
                            let idx =
                                send(HWND(lp.0 as *mut _), CB_GETCURSEL, WPARAM(0), LPARAM(0)).0;
                            if (0..crate::config::MonitorChart::ALL.len() as isize).contains(&idx) {
                                let chosen = crate::config::MonitorChart::ALL[idx as usize];
                                let (before, mut cfg) = {
                                    let d = s.shared.lock().unwrap_or_else(|p| p.into_inner());
                                    (d.config.clone(), d.config.clone())
                                };
                                cfg.monitor_charts[slot] = chosen;
                                {
                                    let mut d = s.shared.lock().unwrap_or_else(|p| p.into_inner());
                                    d.config.monitor_charts[slot] = chosen;
                                }
                                submit_config(hwnd, s, before, cfg);
                                layout::layout(hwnd, s);
                                let _ = InvalidateRect(Some(hwnd), None, false);
                            }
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
