//! Native analysis workspace; uses the same background state as the Linux desktop.
use super::*;
use chrono::{DateTime, Local};
use serde_json::Value;
use stutter_watch::workbench::Workbench;
use windows::Win32::System::Com::{
    CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED, CoCreateInstance, CoInitializeEx,
    CoTaskMemFree, CoUninitialize,
};
use windows::Win32::UI::Shell::Common::COMDLG_FILTERSPEC;
use windows::Win32::UI::Shell::{
    FOS_FORCEFILESYSTEM, FOS_NOCHANGEDIR, FOS_OVERWRITEPROMPT, FileSaveDialog, IFileSaveDialog,
};

struct Window {
    work: Workbench,
    shared: Arc<Mutex<Dashboard>>,
    sender: SyncSender<Command>,
    owner_panel: HWND,
    text: Text,
    theme: Theme,
    fonts: theme::Fonts,
    font: HFONT,
    list: HWND,
    status: HWND,
    dpi: i32,
    details_open: bool,
    busy_tick: usize,
    report_scroll: i32,
    list_signature: Vec<String>,
    region_signature: Vec<String>,
}
impl Drop for Window {
    fn drop(&mut self) {
        unsafe {
            let _ = DeleteObject(HGDIOBJ(self.font.0));
        }
    }
}
struct Creation {
    state: Option<Box<Window>>,
}
pub fn open(
    owner: HWND,
    shared: Arc<Mutex<Dashboard>>,
    sender: SyncSender<Command>,
) -> Result<HWND> {
    create(owner, shared, sender, true)
}
fn create(
    owner: HWND,
    shared: Arc<Mutex<Dashboard>>,
    sender: SyncSender<Command>,
    visible: bool,
) -> Result<HWND> {
    unsafe {
        let config = shared
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .config
            .clone();
        let instance = HINSTANCE(GetModuleHandleW(None)?.0);
        let class = w!("stutter-watch-analysis");
        let _ = RegisterClassW(&WNDCLASSW {
            lpfnWndProc: Some(proc),
            hInstance: instance,
            lpszClassName: class,
            hCursor: LoadCursorW(None, IDC_ARROW)?,
            ..Default::default()
        });
        let fonts = theme::Fonts::new();
        let font = fonts.font(crate::design::BODY_SIZE, 96, &config.language);
        let mut work = Workbench::default();
        work.language = config.language.clone();
        work.sources = SOURCE_KEYS
            .iter()
            .zip(config.collection.flags())
            .filter(|(_, on)| *on)
            .map(|(key, _)| (*key).to_owned())
            .collect();
        work.action(config.logs_dir.clone(), "list");
        let state = Box::new(Window {
            work,
            shared,
            sender,
            owner_panel: owner,
            text: Text::new(&config.language),
            theme: Theme::new(),
            fonts,
            font,
            list: HWND::default(),
            status: HWND::default(),
            dpi: 96,
            details_open: false,
            busy_tick: 0,
            report_scroll: 0,
            list_signature: Vec::new(),
            region_signature: Vec::new(),
        });
        let title = wide(&format!(
            "{} — {}",
            crate::branding::NAME,
            state.text.get("analysis_workspace")
        ));
        // Create as an independent top-level window so closing it never closes the main panel.
        let mut creation = Creation { state: Some(state) };
        let hwnd = CreateWindowExW(
            WS_EX_APPWINDOW,
            class,
            PCWSTR(title.as_ptr()),
            WS_OVERLAPPEDWINDOW | WS_CLIPCHILDREN,
            CW_USEDEFAULT,
            CW_USEDEFAULT,
            1220,
            820,
            None,
            None,
            Some(instance),
            Some((&mut creation as *mut Creation).cast()),
        )?;
        let pointer = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut Window;
        if pointer.is_null() {
            let _ = DestroyWindow(hwnd);
            anyhow::bail!("Analysis window state unavailable");
        }
        (*pointer).dpi = GetDpiForWindow(hwnd).max(96) as i32;
        let old = (*pointer).font;
        (*pointer).font =
            (*pointer)
                .fonts
                .font(crate::design::BODY_SIZE, (*pointer).dpi, &config.language);
        let _ = DeleteObject(HGDIOBJ(old.0));
        setup(hwnd, &mut *pointer, &config);
        layout(hwnd, &mut *pointer);
        (*pointer).theme.titlebar(hwnd);
        theme::window_icon(hwnd);
        let _ = SetTimer(Some(hwnd), 1, 80, None);
        update(hwnd, &mut *pointer);
        if visible {
            let _ = ShowWindow(hwnd, SW_SHOW);
            let _ = SetForegroundWindow(hwnd);
        }
        Ok(hwnd)
    }
}
unsafe fn add(
    hwnd: HWND,
    theme: &mut Theme,
    font: HFONT,
    id: usize,
    class: PCWSTR,
    caption: &str,
    style: WINDOW_STYLE,
) -> HWND {
    unsafe {
        let control = CreateWindowExW(
            WINDOW_EX_STYLE::default(),
            class,
            PCWSTR(wide(caption).as_ptr()),
            WS_CHILD | WS_VISIBLE | WS_TABSTOP | style,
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
        send(control, WM_SETFONT, WPARAM(font.0 as usize), LPARAM(0));
        if class == w!("BUTTON") {
            theme.attach(
                control,
                if style.0 & 15 == BS_AUTOCHECKBOX as u32 {
                    Kind::Checkbox
                } else {
                    Kind::Button
                },
                font,
            );
        }
        control
    }
}
unsafe fn setup(hwnd: HWND, s: &mut Window, c: &Config) {
    unsafe {
        let font = s.font;
        let text = &s.text;
        let theme = &mut s.theme;
        add(
            hwnd,
            theme,
            font,
            100,
            w!("EDIT"),
            "",
            WS_BORDER | WINDOW_STYLE(ES_AUTOHSCROLL as u32),
        );
        add(
            hwnd,
            theme,
            font,
            101,
            w!("BUTTON"),
            text.get("analysis_search"),
            WINDOW_STYLE(0),
        );
        add(
            hwnd,
            theme,
            font,
            144,
            w!("BUTTON"),
            text.get("delete_capture"),
            WINDOW_STYLE(0),
        );
        s.list = add(
            hwnd,
            theme,
            font,
            102,
            w!("LISTBOX"),
            "",
            WS_BORDER | WS_VSCROLL | WINDOW_STYLE((LBS_NOTIFY | LBS_NOINTEGRALHEIGHT) as u32),
        );

        // Primary action bar
        let base_label = format!("1. {}", text.get("analysis_baseline"));
        let cmp_label = format!("2. {}", text.get("analysis_compare"));
        for (id, caption) in [
            (132, base_label.as_str()),
            (133, cmp_label.as_str()),
            (143, text.get("analysis_details")),
            (138, text.get("analysis_export_png")),
            (137, text.get("analysis_export_md")),
            (136, text.get("analysis_export_json")),
            (130, text.get("analysis_run")),
        ] {
            add(
                hwnd,
                theme,
                font,
                id,
                w!("BUTTON"),
                caption,
                WINDOW_STYLE(0),
            );
        }

        // Optional metadata / filters / diagnostics (hidden until "Details & filters" is toggled)
        for (id, key) in [
            (110, "analysis_name"),
            (112, "analysis_target"),
            (114, "analysis_notes"),
            (116, "analysis_scene"),
            (118, "analysis_range_start"),
            (120, "analysis_range_end"),
            (122, "analysis_fps"),
            (124, "analysis_profile"),
            (160, "analysis_hardware"),
            (162, "analysis_os"),
            (164, "analysis_driver"),
            (166, "analysis_power_mode"),
            (168, "analysis_process_id"),
            (170, "analysis_stream_id"),
        ] {
            add(
                hwnd,
                theme,
                font,
                id,
                w!("STATIC"),
                text.get(key),
                WINDOW_STYLE(0),
            );
            let edit = add(
                hwnd,
                theme,
                font,
                id + 1,
                w!("EDIT"),
                "",
                WS_BORDER | WINDOW_STYLE(ES_AUTOHSCROLL as u32),
            );
            if id == 122 {
                set_text(edit, "60");
            }
            if id == 124 {
                set_text(edit, "Default");
            }
        }
        add(
            hwnd,
            theme,
            font,
            127,
            w!("STATIC"),
            text.get("analysis_region"),
            WINDOW_STYLE(0),
        );
        add(
            hwnd,
            theme,
            font,
            126,
            w!("COMBOBOX"),
            "",
            WS_VSCROLL | WINDOW_STYLE((CBS_DROPDOWNLIST | CBS_HASSTRINGS) as u32),
        );
        for (id, key) in [
            (131, "analysis_save"),
            (134, "analysis_load_profile"),
            (135, "analysis_save_profile"),
            (139, "analysis_apply_sources"),
        ] {
            add(
                hwnd,
                theme,
                font,
                id,
                w!("BUTTON"),
                text.get(key),
                WINDOW_STYLE(0),
            );
        }
        for (id, key, checked) in [
            (140, "analysis_hard_faults", c.diagnostics.hard_faults),
            (142, "analysis_sensors", c.diagnostics.sensors),
        ] {
            let check = add(
                hwnd,
                theme,
                font,
                id,
                w!("BUTTON"),
                text.get(key),
                WINDOW_STYLE(BS_AUTOCHECKBOX as u32),
            );
            send(check, BM_SETCHECK, WPARAM(usize::from(checked)), LPARAM(0));
        }

        s.status = add(
            hwnd,
            theme,
            font,
            151,
            w!("STATIC"),
            text.get("analysis_hint"),
            WINDOW_STYLE(0),
        );
    }
}
fn is_detail_control(id: i32) -> bool {
    matches!(
        id,
        110..=125 | 131 | 134 | 135 | 139 | 140 | 142 | 160..=171
    )
}
fn extra_details_offset(details_open: bool) -> i32 {
    if details_open { 216 } else { 0 }
}
fn right_pane_rect_logical(width: i32, height: i32) -> (i32, i32, i32, i32) {
    (320, 96, (width - 338).max(400), (height - 152).max(160))
}
fn graph_rect_logical(width: i32, details_open: bool, scroll_y: i32) -> (i32, i32, i32, i32) {
    let extra = extra_details_offset(details_open);
    (320, 96 + extra - scroll_y, (width - 338).max(400), 214)
}
fn report_rect_logical(
    width: i32,
    height: i32,
    details_open: bool,
    scroll_y: i32,
    rows_count: usize,
) -> (i32, i32, i32, i32) {
    let extra = extra_details_offset(details_open);
    let min_h = (height - 376 - extra).max(140);
    let full_h = (rows_count as i32 * 26 + 24).max(min_h);
    (320, 320 + extra - scroll_y, (width - 338).max(400), full_h)
}
fn build_report_rows(s: &Window) -> Vec<ReportRow> {
    let mut rows = Vec::new();
    if s.work.result.get("before").is_some()
        && let Some(base_id) = s.work.baseline.as_deref()
        && let Some(cmp_id) = s.work.selected.as_deref()
    {
        let find_name = |target_id: &str| {
            s.work
                .captures
                .iter()
                .find(|c| c["id"].as_str() == Some(target_id))
                .map(|c| format_capture_label(c, false, false, &s.text))
                .unwrap_or_else(|| target_id[..target_id.len().min(8)].to_owned())
        };
        rows.push(ReportRow::CompareLine(
            format!("● {}", find_name(base_id)),
            true,
        ));
        rows.push(ReportRow::CompareLine(
            format!("◆ {}", find_name(cmp_id)),
            false,
        ));
        rows.push(ReportRow::Text(String::new()));
    }
    rows.extend(parse_report_rows(&s.work.report));
    rows
}
fn max_right_scroll(s: &Window, height: i32) -> i32 {
    let extra = extra_details_offset(s.details_open);
    let rows_count = build_report_rows(s).len();
    let report_h = (rows_count as i32 * 26 + 24).max(140);
    let total_h = extra + 224 + report_h;
    let viewport_h = (height - 152).max(160);
    (total_h - viewport_h).max(0)
}
fn progress_rect_logical(width: i32, height: i32) -> (i32, i32, i32, i32) {
    (width - 418, height - 40, 220, 20)
}
unsafe fn measure_btn(hwnd: HWND, font: HFONT, k: f64, id: i32, min_w: i32) -> i32 {
    unsafe {
        let Ok(ctrl) = GetDlgItem(Some(hwnd), id) else {
            return min_w;
        };
        let dc = GetDC(Some(hwnd));
        let old = SelectObject(dc, HGDIOBJ(font.0));
        let txt: Vec<u16> = window_text(ctrl).encode_utf16().collect();
        let mut size = SIZE::default();
        let _ = GetTextExtentPoint32W(dc, &txt, &mut size);
        SelectObject(dc, old);
        ReleaseDC(Some(hwnd), dc);
        crate::design::action_width(size.cx as f32 / k as f32, min_w as f32) as i32
    }
}
unsafe fn layout(hwnd: HWND, s: &mut Window) {
    unsafe {
        let mut rect = RECT::default();
        let _ = GetClientRect(hwnd, &mut rect);
        let k = s.dpi as f64 / 96.0;
        let width = (rect.right as f64 / k) as i32;
        let height = (rect.bottom as f64 / k) as i32;
        let right = (width - 338).max(400);
        let half = (right - 12) / 2;
        let top_btn = ((right - 20) / 3).max(140);
        let exp_btn = ((right - 24) / 3).max(140);
        let col4_w = ((right - 36) / 4).max(90);

        let load_prof_w = measure_btn(hwnd, s.font, k, 134, 150);
        let save_prof_w = measure_btn(hwnd, s.font, k, 135, 140);
        let save_meta_w = measure_btn(hwnd, s.font, k, 131, 130);
        let apply_src_w = measure_btn(hwnd, s.font, k, 139, 150);
        let analyze_w = measure_btn(hwnd, s.font, k, 130, 140);
        let delete_w = measure_btn(hwnd, s.font, k, 144, 84).min(126);
        s.report_scroll = s.report_scroll.clamp(0, max_right_scroll(s, height));

        for id in (100..=171).filter(|id| GetDlgItem(Some(hwnd), *id).is_ok()) {
            let control = GetDlgItem(Some(hwnd), id).unwrap();
            let (x, mut y, w, h) = match id {
                // Left column: Search + Captures list
                100 => (18, 18, 284, 28),
                101 => (18, 52, 284 - delete_w - 8, 30),
                144 => (18 + 284 - delete_w, 52, delete_w, 30),
                102 => (18, 92, 284, (height - 148).max(120)),
                // Primary action bar (1. Set baseline | 2. Compare | Details & filters)
                132 => (320, 18, top_btn, 32),
                133 => (330 + top_btn, 18, top_btn, 32),
                143 => (340 + top_btn * 2, 18, right - (20 + top_btn * 2), 32),
                // Export bar
                138 => (320, 56, exp_btn, 30),
                137 => (332 + exp_btn, 56, exp_btn, 30),
                136 => (344 + exp_btn * 2, 56, right - (24 + exp_btn * 2), 30),
                // Compact collapsible Details & filters (y = 96..320 when open)
                110 => (320, 96, half, 20),
                111 => (320, 118, half, 26),
                112 => (332 + half, 96, half, 20),
                113 => (332 + half, 118, half, 26),
                116 => (320, 150, col4_w, 20),
                117 => (320, 172, col4_w, 26),
                118 => (332 + col4_w, 150, col4_w, 20),
                119 => (332 + col4_w, 172, col4_w, 26),
                120 => (344 + col4_w * 2, 150, col4_w, 20),
                121 => (344 + col4_w * 2, 172, col4_w, 26),
                122 => (356 + col4_w * 3, 150, right - (36 + col4_w * 3), 20),
                123 => (356 + col4_w * 3, 172, right - (36 + col4_w * 3), 26),
                124 => (320, 204, 140, 20),
                125 => (320, 226, 140, 28),
                134 => (470, 224, load_prof_w, 30),
                135 => (480 + load_prof_w, 224, save_prof_w, 30),
                131 => (
                    490 + load_prof_w + save_prof_w,
                    224,
                    save_meta_w.min((320 + right - (490 + load_prof_w + save_prof_w)).max(110)),
                    30,
                ),
                140 => (320, 266, 200, 26),
                142 => (530, 266, 180, 26),
                139 => (320 + right - apply_src_w, 264, apply_src_w, 30),
                114 | 115 | 126 | 127 | 160..=171 => {
                    let _ = ShowWindow(control, SW_HIDE);
                    continue;
                }
                // Bottom bar: status left, progress bar (when busy), Analyze button right
                151 => (18, height - 42, (width - analyze_w - 270).max(200), 26),
                130 => (width - analyze_w - 18, height - 44, analyze_w, 30),
                _ => continue,
            };
            if is_detail_control(id) {
                y -= s.report_scroll;
                let show =
                    s.details_open && !(164..=171).contains(&id) && y >= 96 && y + h <= height - 56;
                let _ = ShowWindow(control, if show { SW_SHOW } else { SW_HIDE });
                if !show {
                    continue;
                }
            }
            let _ = MoveWindow(
                control,
                (x as f64 * k) as i32,
                (y as f64 * k) as i32,
                (w as f64 * k) as i32,
                (h as f64 * k) as i32,
                true,
            );
        }
        let _ = RedrawWindow(
            Some(hwnd),
            None,
            None,
            RDW_INVALIDATE | RDW_ERASE | RDW_ALLCHILDREN | RDW_UPDATENOW,
        );
    }
}
unsafe fn read_fields(hwnd: HWND, s: &mut Window) {
    unsafe {
        let get = |id| {
            GetDlgItem(Some(hwnd), id)
                .map(window_text)
                .unwrap_or_default()
        };
        s.work.query = get(100);
        s.work.name = get(111);
        s.work.target = get(113);
        s.work.notes = get(115);
        s.work.scene = get(117);
        s.work.start = get(119);
        s.work.end = get(121);
        s.work.target_fps = get(123);
        s.work.profile = get(125);
        s.work.hardware = get(161);
        s.work.os = get(163);
    }
}
fn format_bytes(bytes: u64) -> String {
    if bytes >= 1024 * 1024 {
        format!("{:.1} MB", bytes as f64 / (1024.0 * 1024.0))
    } else if bytes >= 1024 {
        format!("{} KB", (bytes + 512) / 1024)
    } else {
        format!("{bytes} B")
    }
}
fn describe_summary(summary: &str, text: &Text) -> String {
    let lang = text.get("analysis_run");
    let uk = lang == "Аналізувати";
    let ru = lang == "Анализировать";
    if summary == "manual" {
        if uk {
            "Ручна мітка".into()
        } else if ru {
            "Ручная метка".into()
        } else {
            "Manual bookmark".into()
        }
    } else if summary == "imported" {
        if uk {
            "Імпорт".into()
        } else if ru {
            "Импорт".into()
        } else {
            "Imported".into()
        }
    } else if let Some(rest) = summary.strip_prefix("incident:")
        && let Ok(flags) = rest.parse::<u16>()
    {
        let mut parts = Vec::new();
        if flags & (crate::assessment::CPU_BUSY | crate::assessment::CPU_STALL) != 0 {
            parts.push("CPU");
        }
        if flags
            & (crate::assessment::RAM_BUSY
                | crate::assessment::RAM_LOW
                | crate::assessment::MEMORY_STALL)
            != 0
        {
            parts.push("RAM");
        }
        if flags & (crate::assessment::DISK | crate::assessment::IO_STALL) != 0 {
            parts.push(if uk || ru { "Диск" } else { "Disk" });
        }
        if flags & (crate::assessment::DPC | crate::assessment::DRIVER) != 0 {
            parts.push("DPC");
        }
        if flags
            & (crate::assessment::PRESENT | crate::assessment::FRAME_JANK | crate::assessment::DWM)
            != 0
        {
            parts.push(if uk {
                "Кадри"
            } else if ru {
                "Кадры"
            } else {
                "Frames"
            });
        }
        if parts.is_empty() {
            if uk {
                "Інцидент".into()
            } else if ru {
                "Инцидент".into()
            } else {
                "Incident".into()
            }
        } else {
            let kind = parts.join("/");
            if uk {
                format!("Інцидент: {kind}")
            } else if ru {
                format!("Инцидент: {kind}")
            } else {
                format!("Incident: {kind}")
            }
        }
    } else if summary == "frames" {
        if uk {
            "Кадри + Телеметрія".into()
        } else if ru {
            "Кадры + Телеметрия".into()
        } else {
            "Frames + Telemetry".into()
        }
    } else if uk {
        "Телеметрія".into()
    } else if ru {
        "Телеметрия".into()
    } else {
        "Telemetry".into()
    }
}
fn format_capture_label(
    capture: &Value,
    is_baseline: bool,
    is_compared: bool,
    text: &Text,
) -> String {
    let lang = text.get("analysis_run");
    let uk = lang == "Аналізувати";
    let ru = lang == "Анализировать";
    let prefix = if is_baseline {
        if uk || ru {
            "● [БАЗА] "
        } else {
            "● [BASE] "
        }
    } else if is_compared {
        if uk {
            "◆ [ПОРІВН.] "
        } else if ru {
            "◆ [СРАВН.] "
        } else {
            "◆ [CMP] "
        }
    } else {
        ""
    };
    let when = capture["modified_ms"]
        .as_u64()
        .and_then(|ms| DateTime::from_timestamp_millis(ms as i64))
        .map(|dt| {
            dt.with_timezone(&Local)
                .format("%m-%d %H:%M:%S")
                .to_string()
        })
        .unwrap_or_default();
    let custom = capture["metadata"]["name"]
        .as_str()
        .map(str::trim)
        .filter(|v| !v.is_empty())
        .map(str::to_owned);
    let kind = describe_summary(capture["summary"].as_str().unwrap_or("continuous"), text);
    let size = format_bytes(capture["bytes"].as_u64().unwrap_or(0));
    let segs = capture["segments"].as_u64().unwrap_or(1);
    let size_label = if segs > 1 {
        format!("{size} ({segs})")
    } else {
        size
    };
    let label = match custom {
        Some(name) => format!("{name} · {size_label}"),
        None => format!("{kind} · {size_label}"),
    };
    if when.is_empty() {
        format!("{prefix}{label}")
    } else {
        format!("{prefix}{when} · {label}")
    }
}
enum ReportRow {
    Heading(String),
    CompareLine(String, bool),
    Table(Vec<String>, bool),
    Text(String),
}
fn parse_report_rows(markdown: &str) -> Vec<ReportRow> {
    let mut rows = Vec::new();
    let mut in_table = false;
    for raw in markdown.lines() {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            in_table = false;
            continue;
        }
        if trimmed.starts_with('|') && trimmed.ends_with('|') {
            let cells: Vec<String> = trimmed
                .trim_matches('|')
                .split('|')
                .map(|c| c.trim().to_owned())
                .collect();
            if cells
                .iter()
                .all(|c| !c.is_empty() && c.chars().all(|ch| ch == '-' || ch == ':'))
            {
                continue;
            }
            let header = !in_table;
            in_table = true;
            rows.push(ReportRow::Table(cells, header));
        } else if let Some(h) = trimmed.strip_prefix("# ") {
            in_table = false;
            rows.push(ReportRow::Heading(h.to_owned()));
        } else {
            in_table = false;
            rows.push(ReportRow::Text(trimmed.to_owned()));
        }
    }
    rows
}
unsafe fn update(hwnd: HWND, s: &mut Window) {
    unsafe {
        let compared_id = s
            .work
            .result
            .get("before")
            .is_some()
            .then_some(s.work.selected.as_deref())
            .flatten();
        let next_list: Vec<String> = s
            .work
            .captures
            .iter()
            .map(|capture| {
                let id = capture["id"].as_str();
                format_capture_label(
                    capture,
                    s.work.baseline.as_deref() == id && id.is_some(),
                    compared_id == id && id.is_some() && s.work.baseline.as_deref() != id,
                    &s.text,
                )
            })
            .collect();
        if next_list != s.list_signature {
            s.list_signature = next_list;
            send(s.list, LB_RESETCONTENT, WPARAM(0), LPARAM(0));
            for (index, label) in s.list_signature.iter().enumerate() {
                send(
                    s.list,
                    LB_ADDSTRING,
                    WPARAM(0),
                    LPARAM(wide(label).as_ptr() as isize),
                );
                if s.work.selected.as_deref()
                    == s.work.captures.get(index).and_then(|c| c["id"].as_str())
                {
                    send(s.list, LB_SETCURSEL, WPARAM(index), LPARAM(0));
                }
            }
        } else if let Some(selected_id) = s.work.selected.as_deref()
            && let Some(index) = s
                .work
                .captures
                .iter()
                .position(|c| c["id"].as_str() == Some(selected_id))
        {
            let current = send(s.list, LB_GETCURSEL, WPARAM(0), LPARAM(0)).0;
            if current != index as isize {
                send(s.list, LB_SETCURSEL, WPARAM(index), LPARAM(0));
            }
        }

        for (id, value) in [
            (111, &s.work.name),
            (113, &s.work.target),
            (115, &s.work.notes),
            (117, &s.work.scene),
            (119, &s.work.start),
            (121, &s.work.end),
            (123, &s.work.target_fps),
            (125, &s.work.profile),
            (161, &s.work.hardware),
            (163, &s.work.os),
        ] {
            if let Ok(control) = GetDlgItem(Some(hwnd), id) {
                set_text(control, value);
            }
        }

        if let Ok(combo) = GetDlgItem(Some(hwnd), 126) {
            let mut next_regions = vec![s.text.get("analysis_whole_capture").to_owned()];
            let range = s
                .work
                .start
                .parse::<f64>()
                .ok()
                .zip(s.work.end.parse::<f64>().ok());
            let mut selected = 0;
            for (index, region) in s.work.regions.iter().enumerate() {
                next_regions.push(region["name"].as_str().unwrap_or_default().to_owned());
                if range.is_some_and(|(start, end)| {
                    region["start_ms"].as_f64() == Some(start)
                        && region["end_ms"].as_f64() == Some(end)
                }) {
                    selected = index + 1;
                }
            }
            if selected == 0 && (!s.work.start.trim().is_empty() || !s.work.end.trim().is_empty()) {
                selected = s.work.regions.len() + 1;
                next_regions.push(s.text.get("analysis_custom_range").to_owned());
            }
            if next_regions != s.region_signature {
                s.region_signature = next_regions;
                send(combo, CB_RESETCONTENT, WPARAM(0), LPARAM(0));
                for label in &s.region_signature {
                    send(
                        combo,
                        CB_ADDSTRING,
                        WPARAM(0),
                        LPARAM(wide(label).as_ptr() as isize),
                    );
                }
            }
            let current = send(combo, CB_GETCURSEL, WPARAM(0), LPARAM(0)).0;
            if current != selected as isize {
                send(combo, CB_SETCURSEL, WPARAM(selected), LPARAM(0));
            }
        }

        if s.work.report.is_empty() {
            s.report_scroll = 0;
        }
        set_text(
            s.status,
            if !s.work.error.is_empty() {
                &s.work.error
            } else if s.work.busy() {
                s.text.get("analysis_busy")
            } else {
                s.text.get("analysis_hint")
            },
        );
        for id in [
            100, 101, 102, 111, 113, 115, 117, 119, 121, 123, 125, 126, 130, 131, 132, 133, 134,
            135, 136, 137, 138, 139, 140, 142, 143, 144, 161, 163,
        ] {
            if let Ok(control) = GetDlgItem(Some(hwnd), id) {
                let has_selection = s.work.selected.is_some();
                let ready = !s.work.busy()
                    && match id {
                        130..=132 | 144 => has_selection,
                        133 => has_selection && s.work.baseline.is_some(),
                        136..=138 => has_selection && !s.work.report.is_empty(),
                        _ => true,
                    };
                let _ = EnableWindow(control, ready);
            }
        }
        invalidate_painted_regions(hwnd, s);
    }
}
fn scaled_rect(rect: (i32, i32, i32, i32), dpi: i32) -> RECT {
    let k = dpi as f64 / 96.0;
    RECT {
        left: (rect.0 as f64 * k) as i32,
        top: (rect.1 as f64 * k) as i32,
        right: ((rect.0 + rect.2) as f64 * k) as i32,
        bottom: ((rect.1 + rect.3) as f64 * k) as i32,
    }
}
unsafe fn invalidate_painted_regions(hwnd: HWND, s: &Window) {
    unsafe {
        let mut client = RECT::default();
        let _ = GetClientRect(hwnd, &mut client);
        let k = s.dpi as f64 / 96.0;
        let width = (client.right as f64 / k) as i32;
        let height = (client.bottom as f64 / k) as i32;
        let vp = scaled_rect(right_pane_rect_logical(width, height), s.dpi);
        let p = scaled_rect(progress_rect_logical(width, height), s.dpi);
        let _ = InvalidateRect(Some(hwnd), Some(&vp), false);
        let _ = InvalidateRect(Some(hwnd), Some(&p), false);
    }
}
unsafe fn paint_window(hwnd: HWND, s: &Window) {
    unsafe {
        let mut ps = PAINTSTRUCT::default();
        let dc = BeginPaint(hwnd, &mut ps);
        let mut client = RECT::default();
        let _ = GetClientRect(hwnd, &mut client);
        let w = (client.right - client.left).max(1);
        let h = (client.bottom - client.top).max(1);
        let mem = CreateCompatibleDC(Some(dc));
        let bmp = CreateCompatibleBitmap(dc, w, h);
        let old_bmp = SelectObject(mem, HGDIOBJ(bmp.0));
        FillRect(mem, &client, s.theme.background);

        let k = s.dpi as f64 / 96.0;
        let width = (w as f64 / k) as i32;
        let height = (h as f64 / k) as i32;
        let scroll_y = s.report_scroll.clamp(0, max_right_scroll(s, height));
        let vp = scaled_rect(right_pane_rect_logical(width, height), s.dpi);
        let pane_clip = SaveDC(mem);
        let _ = IntersectClipRect(mem, vp.left, vp.top, vp.right, vp.bottom);

        // Draw 2x2 Grid of 4 Charts
        let g = scaled_rect(graph_rect_logical(width, s.details_open, scroll_y), s.dpi);
        SetTextColor(mem, theme::MUTED);
        SetBkMode(mem, TRANSPARENT);
        let old_font = SelectObject(mem, HGDIOBJ(s.font.0));
        draw_text(mem, g.left, g.top, s.text.get("analysis_graph"));

        let top_y = g.top + (22.0 * k) as i32;
        let gap = (8.0 * k) as i32;
        let cell_w = ((g.right - g.left - gap) / 2).max(100);
        let cell_h = ((g.bottom - top_y - gap) / 2).max(40);
        let uk = s.text.get("analysis_run") == "Аналізувати";
        let ru = s.text.get("analysis_run") == "Анализировать";
        let slots = [
            (
                "frames",
                if uk {
                    "Кадри (мс)"
                } else if ru {
                    "Кадры (мс)"
                } else {
                    "Frames (ms)"
                },
                "ms",
            ),
            ("cpu_pct", "CPU (%)", "%"),
            ("gpu_pct", "GPU (%)", "%"),
            ("ram_used_pct", "RAM (%)", "%"),
        ];
        for (slot_idx, (metric, title, unit)) in slots.iter().enumerate() {
            let col = (slot_idx % 2) as i32;
            let row = (slot_idx / 2) as i32;
            let box_rect = RECT {
                left: g.left + col * (cell_w + gap),
                top: top_y + row * (cell_h + gap),
                right: g.left + col * (cell_w + gap) + cell_w,
                bottom: top_y + row * (cell_h + gap) + cell_h,
            };
            FillRect(mem, &box_rect, s.theme.field);
            let border = CreatePen(PS_SOLID, 1, theme::BORDER);
            let old_pen = SelectObject(mem, HGDIOBJ(border.0));
            let _ = MoveToEx(mem, box_rect.left, box_rect.top, None);
            let _ = LineTo(mem, box_rect.right - 1, box_rect.top);
            let _ = LineTo(mem, box_rect.right - 1, box_rect.bottom - 1);
            let _ = LineTo(mem, box_rect.left, box_rect.bottom - 1);
            let _ = LineTo(mem, box_rect.left, box_rect.top);
            SelectObject(mem, old_pen);
            let _ = DeleteObject(HGDIOBJ(border.0));

            let curves = if *metric == "frames" {
                let f = stutter_watch::analysis_card::curves(&s.work.result);
                if f.iter().any(|c| c.len() >= 2) {
                    f
                } else {
                    stutter_watch::analysis_card::curves_for(&s.work.result, "frame_ms")
                }
            } else {
                stutter_watch::analysis_card::curves_for(&s.work.result, metric)
            };
            let has_points = curves.iter().any(|c| !c.is_empty());
            SetTextColor(mem, theme::MUTED);
            draw_text(
                mem,
                box_rect.left + (6.0 * k) as i32,
                box_rect.top + (3.0 * k) as i32,
                title,
            );
            if has_points {
                let max_x = curves.iter().flatten().map(|p| p.0).fold(1.0, f64::max);
                let max_y = curves.iter().flatten().map(|p| p.1).fold(1.0, f64::max);
                let plot_left = box_rect.left + (56.0 * k) as i32;
                let plot_right = box_rect.right - (8.0 * k) as i32;
                let plot_top = box_rect.top + (24.0 * k) as i32;
                let plot_bottom = box_rect.bottom - (8.0 * k) as i32;
                let plot_mid = (plot_top + plot_bottom) / 2;
                let grid_pen = CreatePen(PS_SOLID, 1, theme::GRID);
                let old_g = SelectObject(mem, HGDIOBJ(grid_pen.0));
                for gy in [plot_top, plot_mid, plot_bottom] {
                    let _ = MoveToEx(mem, plot_left, gy, None);
                    let _ = LineTo(mem, plot_right, gy);
                }
                SelectObject(mem, old_g);
                let _ = DeleteObject(HGDIOBJ(grid_pen.0));
                draw_text(
                    mem,
                    box_rect.left + (6.0 * k) as i32,
                    plot_top - (6.0 * k) as i32,
                    &format!("{max_y:.0}{unit}"),
                );
                draw_text(
                    mem,
                    box_rect.left + (6.0 * k) as i32,
                    plot_mid - (7.0 * k) as i32,
                    &format!("{:.0}{unit}", max_y / 2.0),
                );
                draw_text(
                    mem,
                    box_rect.left + (6.0 * k) as i32,
                    plot_bottom - (10.0 * k) as i32,
                    &format!("0{unit}"),
                );
                // Draw amber (index 1) first so blue (index 0) remains visible on overlap.
                for index in (0..curves.len()).rev() {
                    let points = &curves[index];
                    let pen = CreatePen(
                        PS_SOLID,
                        2,
                        if index == 0 {
                            theme::BLUE
                        } else {
                            theme::AMBER
                        },
                    );
                    let old = SelectObject(mem, HGDIOBJ(pen.0));
                    let mut has_previous = false;
                    for &(time, value, gap) in points {
                        let x = plot_left + (time / max_x * (plot_right - plot_left) as f64) as i32;
                        let y = (plot_bottom
                            - (value / max_y * (plot_bottom - plot_top) as f64) as i32)
                            .clamp(plot_top + 1, plot_bottom - 1);
                        if has_previous && !gap {
                            let _ = LineTo(mem, x, y);
                        } else {
                            let _ = MoveToEx(mem, x, y, None);
                        }
                        has_previous = true;
                    }
                    SelectObject(mem, old);
                    let _ = DeleteObject(HGDIOBJ(pen.0));
                }
                let max_label = format!("{max_y:.1} {unit}");
                draw_text(
                    mem,
                    box_rect.right - (78.0 * k) as i32,
                    box_rect.top + (3.0 * k) as i32,
                    &max_label,
                );
            } else {
                draw_text(
                    mem,
                    box_rect.left + (8.0 * k) as i32,
                    (box_rect.top + box_rect.bottom) / 2 - (4.0 * k) as i32,
                    "—",
                );
            }
        }

        // Draw Styled Report Box
        let rows = build_report_rows(s);
        let r_box = scaled_rect(
            report_rect_logical(width, height, s.details_open, scroll_y, rows.len()),
            s.dpi,
        );
        FillRect(mem, &r_box, s.theme.field);
        let r_border = CreatePen(PS_SOLID, 1, theme::BORDER);
        let old_r_pen = SelectObject(mem, HGDIOBJ(r_border.0));
        let _ = MoveToEx(mem, r_box.left, r_box.top, None);
        let _ = LineTo(mem, r_box.right - 1, r_box.top);
        let _ = LineTo(mem, r_box.right - 1, r_box.bottom - 1);
        let _ = LineTo(mem, r_box.left, r_box.bottom - 1);
        let _ = LineTo(mem, r_box.left, r_box.top);
        SelectObject(mem, old_r_pen);
        let _ = DeleteObject(HGDIOBJ(r_border.0));

        let row_h = (26.0 * k) as i32;
        let pad_x = (12.0 * k) as i32;
        let pad_y = (10.0 * k) as i32;

        let saved_clip = SaveDC(mem);
        let _ = IntersectClipRect(
            mem,
            r_box.left + 1,
            r_box.top + 1,
            r_box.right - 1,
            r_box.bottom - 1,
        );
        for (vis_idx, row) in rows.iter().enumerate() {
            let y = r_box.top + pad_y + vis_idx as i32 * row_h;
            match row {
                ReportRow::Heading(h) => {
                    SetTextColor(mem, theme::FOREGROUND);
                    draw_text(mem, r_box.left + pad_x, y, h);
                }
                ReportRow::CompareLine(label, is_base) => {
                    SetTextColor(mem, if *is_base { theme::BLUE } else { theme::AMBER });
                    draw_text(mem, r_box.left + pad_x, y, label);
                }
                ReportRow::Table(cells, header) => {
                    let row_rect = RECT {
                        left: r_box.left + pad_x - (4.0 * k) as i32,
                        top: y - (2.0 * k) as i32,
                        right: r_box.right - pad_x + (4.0 * k) as i32,
                        bottom: y + row_h - (2.0 * k) as i32,
                    };
                    if *header {
                        let hdr = CreateSolidBrush(theme::BUTTON);
                        FillRect(mem, &row_rect, hdr);
                        let _ = DeleteObject(HGDIOBJ(hdr.0));
                    } else if vis_idx % 2 == 1 {
                        FillRect(mem, &row_rect, s.theme.background);
                    }
                    let cols = cells.len().max(1);
                    let avail = r_box.right - r_box.left - pad_x * 2;
                    let first_w = if cols == 2 {
                        avail * 55 / 100
                    } else {
                        avail * 38 / 100
                    };
                    let rest_w = (avail - first_w) / (cols.saturating_sub(1)).max(1) as i32;
                    for (ci, cell) in cells.iter().enumerate() {
                        let color = if cols == 5 && ci == 1 {
                            theme::BLUE
                        } else if cols == 5 && ci == 2 {
                            theme::AMBER
                        } else if *header {
                            theme::MUTED
                        } else {
                            theme::FOREGROUND
                        };
                        SetTextColor(mem, color);
                        let cx = if ci == 0 {
                            r_box.left + pad_x
                        } else {
                            r_box.left + pad_x + first_w + (ci as i32 - 1) * rest_w
                        };
                        draw_text(mem, cx, y, cell);
                    }
                }
                ReportRow::Text(line) => {
                    SetTextColor(mem, theme::FOREGROUND);
                    draw_text(mem, r_box.left + pad_x, y, line);
                }
            }
        }
        let _ = RestoreDC(mem, saved_clip);
        let _ = RestoreDC(mem, pane_clip);

        // Draw Progress Bar at bottom-right ONLY while busy
        if s.work.busy() {
            let p = scaled_rect(progress_rect_logical(width, height), s.dpi);
            FillRect(mem, &p, s.theme.field);
            let p_border = CreatePen(PS_SOLID, 1, theme::BORDER);
            let old_p_pen = SelectObject(mem, HGDIOBJ(p_border.0));
            let _ = MoveToEx(mem, p.left, p.top, None);
            let _ = LineTo(mem, p.right - 1, p.top);
            let _ = LineTo(mem, p.right - 1, p.bottom - 1);
            let _ = LineTo(mem, p.left, p.bottom - 1);
            let _ = LineTo(mem, p.left, p.top);
            SelectObject(mem, old_p_pen);
            let _ = DeleteObject(HGDIOBJ(p_border.0));

            let track_w = (p.right - p.left - 4).max(20);
            let chunk_w = (track_w / 3).max(24);
            let span = track_w - chunk_w;
            let pos = if span > 0 {
                let phase = (s.busy_tick * 12) % (span as usize * 2);
                if phase <= span as usize {
                    phase as i32
                } else {
                    (span as usize * 2 - phase) as i32
                }
            } else {
                0
            };
            let bar = RECT {
                left: p.left + 2 + pos,
                top: p.top + 2,
                right: p.left + 2 + pos + chunk_w,
                bottom: p.bottom - 2,
            };
            let brush = CreateSolidBrush(theme::BLUE);
            FillRect(mem, &bar, brush);
            let _ = DeleteObject(HGDIOBJ(brush.0));
        }

        SelectObject(mem, old_font);
        let _ = BitBlt(dc, 0, 0, w, h, Some(mem), 0, 0, SRCCOPY);
        SelectObject(mem, old_bmp);
        let _ = DeleteObject(HGDIOBJ(bmp.0));
        let _ = DeleteDC(mem);
        let _ = EndPaint(hwnd, &ps);
    }
}
unsafe fn choose_export_path(
    owner: HWND,
    default_name: &str,
    filter_name: &str,
    filter_spec: &str,
    ext: &str,
) -> Option<PathBuf> {
    unsafe {
        let init = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        let result = (|| -> Result<Option<PathBuf>> {
            let dialog: IFileSaveDialog =
                CoCreateInstance(&FileSaveDialog, None, CLSCTX_INPROC_SERVER)?;
            dialog.SetOptions(FOS_OVERWRITEPROMPT | FOS_FORCEFILESYSTEM | FOS_NOCHANGEDIR)?;
            let name_w = wide(filter_name);
            let spec_w = wide(filter_spec);
            dialog.SetFileTypes(&[COMDLG_FILTERSPEC {
                pszName: PCWSTR(name_w.as_ptr()),
                pszSpec: PCWSTR(spec_w.as_ptr()),
            }])?;
            let ext_w = wide(ext);
            dialog.SetDefaultExtension(PCWSTR(ext_w.as_ptr()))?;
            let file_w = wide(default_name);
            dialog.SetFileName(PCWSTR(file_w.as_ptr()))?;
            if let Err(error) = dialog.Show(Some(owner)) {
                if error.code().0 as u32 == 0x800704c7 {
                    return Ok(None);
                }
                return Err(error.into());
            }
            let item = dialog.GetResult()?;
            let raw = item.GetDisplayName(windows::Win32::UI::Shell::SIGDN_FILESYSPATH)?;
            let path = PathBuf::from(raw.to_string()?);
            CoTaskMemFree(Some(raw.0.cast()));
            Ok(Some(path))
        })();
        if init.is_ok() {
            CoUninitialize();
        }
        result.ok().flatten()
    }
}
unsafe fn export_with_dialog(hwnd: HWND, s: &mut Window, format: &str) {
    unsafe {
        let stamp = Local::now().format("%Y-%m-%d_%H-%M-%S");
        let kind = if s.work.result.get("before").is_some() {
            "comparison"
        } else {
            "analysis"
        };
        let default_name = format!("{kind}-{stamp}.{format}");
        let (filter_name, filter_spec) = match format {
            "png" => ("PNG Image", "*.png"),
            "md" => ("Markdown Document", "*.md"),
            _ => ("JSON Report", "*.json"),
        };
        let Some(path) = choose_export_path(hwnd, &default_name, filter_name, filter_spec, format)
        else {
            return;
        };
        let bytes = match format {
            "png" => {
                match stutter_watch::analysis_card::render_for_language(
                    &s.work.report,
                    &s.work.result,
                    &s.work.language,
                ) {
                    Ok(bytes) => bytes,
                    Err(error) => {
                        s.work.error = error.to_string();
                        return;
                    }
                }
            }
            "md" => s.work.report.as_bytes().to_vec(),
            _ => match serde_json::to_vec_pretty(&s.work.result) {
                Ok(bytes) => bytes,
                Err(error) => {
                    s.work.error = error.to_string();
                    return;
                }
            },
        };
        match std::fs::write(&path, bytes) {
            Ok(()) => s.work.error = format!("Saved: {}", path.display()),
            Err(error) => s.work.error = error.to_string(),
        }
    }
}
unsafe extern "system" fn proc(hwnd: HWND, message: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    unsafe {
        if message == WM_NCCREATE {
            let create = &*(lp.0 as *const CREATESTRUCTW);
            let Some(creation) = create.lpCreateParams.cast::<Creation>().as_mut() else {
                return LRESULT(0);
            };
            let Some(state) = creation.state.take() else {
                return LRESULT(0);
            };
            SetWindowLongPtrW(hwnd, GWLP_USERDATA, Box::into_raw(state) as isize);
        }
        let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut Window;
        if ptr.is_null() {
            return DefWindowProcW(hwnd, message, wp, lp);
        }
        let s = &mut *ptr;
        match message {
            WM_SIZE => {
                layout(hwnd, s);
                return LRESULT(0);
            }
            WM_GETMINMAXINFO => {
                let info = &mut *(lp.0 as *mut MINMAXINFO);
                info.ptMinTrackSize.x = 960 * s.dpi / 96;
                info.ptMinTrackSize.y = 620 * s.dpi / 96;
                return LRESULT(0);
            }
            WM_DPICHANGED => {
                s.dpi = ((wp.0 & 0xffff) as i32).max(96);
                let rect = &*(lp.0 as *const RECT);
                let _ = SetWindowPos(
                    hwnd,
                    None,
                    rect.left,
                    rect.top,
                    rect.right - rect.left,
                    rect.bottom - rect.top,
                    SWP_NOZORDER,
                );
                let old = s.font;
                s.font = s.fonts.font(
                    crate::design::BODY_SIZE,
                    s.dpi,
                    &s.shared
                        .lock()
                        .unwrap_or_else(|p| p.into_inner())
                        .config
                        .language,
                );
                for id in 100..=171 {
                    if let Ok(control) = GetDlgItem(Some(hwnd), id) {
                        send(control, WM_SETFONT, WPARAM(s.font.0 as usize), LPARAM(1));
                    }
                }
                let _ = DeleteObject(HGDIOBJ(old.0));
                layout(hwnd, s);
                return LRESULT(0);
            }
            WM_TIMER => {
                if s.work.poll() {
                    if s.work.selected.is_none()
                        && let Some(first_id) =
                            s.work.captures.first().and_then(|c| c["id"].as_str())
                    {
                        let logs_dir = s
                            .shared
                            .lock()
                            .unwrap_or_else(|p| p.into_inner())
                            .config
                            .logs_dir
                            .clone();
                        s.work.select(logs_dir, first_id.to_owned());
                    } else if s.work.selected.is_some()
                        && s.work.report.is_empty()
                        && s.work.error.is_empty()
                        && !s.work.busy()
                    {
                        let logs_dir = s
                            .shared
                            .lock()
                            .unwrap_or_else(|p| p.into_inner())
                            .config
                            .logs_dir
                            .clone();
                        s.work.action(logs_dir, "analyze");
                    }
                    update(hwnd, s);
                } else if s.work.busy() {
                    s.busy_tick = s.busy_tick.wrapping_add(1);
                    let mut client = RECT::default();
                    let _ = GetClientRect(hwnd, &mut client);
                    let k = s.dpi as f64 / 96.0;
                    let width = (client.right as f64 / k) as i32;
                    let height = (client.bottom as f64 / k) as i32;
                    let p = scaled_rect(progress_rect_logical(width, height), s.dpi);
                    let _ = InvalidateRect(Some(hwnd), Some(&p), false);
                }
                return LRESULT(0);
            }
            WM_CTLCOLORSTATIC | WM_CTLCOLOREDIT | WM_CTLCOLORLISTBOX => {
                let dc = HDC(wp.0 as *mut _);
                SetTextColor(dc, theme::FOREGROUND);
                let field = message != WM_CTLCOLORSTATIC;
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
            WM_MOUSEWHEEL => {
                let delta = ((wp.0 >> 16) & 0xffff) as i16 as i32;
                let mut client = RECT::default();
                let _ = GetClientRect(hwnd, &mut client);
                let k = s.dpi as f64 / 96.0;
                let height = (client.bottom as f64 / k) as i32;
                let max_s = max_right_scroll(s, height);
                let step = if delta > 0 { -48 } else { 48 };
                s.report_scroll = (s.report_scroll + step).clamp(0, max_s);
                layout(hwnd, s);
                return LRESULT(0);
            }
            WM_ERASEBKGND => {
                let dc = HDC(wp.0 as *mut _);
                let mut client = RECT::default();
                let _ = GetClientRect(hwnd, &mut client);
                let k = s.dpi as f64 / 96.0;
                let width = (client.right as f64 / k) as i32;
                let height = (client.bottom as f64 / k) as i32;
                let vp = scaled_rect(right_pane_rect_logical(width, height), s.dpi);
                let p = scaled_rect(progress_rect_logical(width, height), s.dpi);
                let saved = SaveDC(dc);
                let _ = ExcludeClipRect(dc, vp.left, vp.top, vp.right, vp.bottom);
                let _ = ExcludeClipRect(dc, p.left, p.top, p.right, p.bottom);
                FillRect(dc, &client, s.theme.background);
                let _ = RestoreDC(dc, saved);
                return LRESULT(1);
            }
            WM_PAINT => {
                paint_window(hwnd, s);
                return LRESULT(0);
            }
            WM_COMMAND => {
                let id = wp.0 & 0xffff;
                let code = (wp.0 >> 16) & 0xffff;
                if !(id == 102 && code == LBN_SELCHANGE as usize
                    || id == 126 && code == CBN_SELCHANGE as usize
                    || (id == 101 || (130..=144).contains(&id)) && code == BN_CLICKED as usize)
                {
                    return DefWindowProcW(hwnd, message, wp, lp);
                }
                let config = s
                    .shared
                    .lock()
                    .unwrap_or_else(|p| p.into_inner())
                    .config
                    .clone();
                if s.work.busy() {
                    return LRESULT(0);
                }
                read_fields(hwnd, s);
                if s.work.selected.is_none() {
                    let idx = send(s.list, LB_GETCURSEL, WPARAM(0), LPARAM(0)).0;
                    if idx >= 0
                        && let Some(selected_id) = s
                            .work
                            .captures
                            .get(idx as usize)
                            .and_then(|c| c["id"].as_str())
                    {
                        s.work.selected = Some(selected_id.to_owned());
                    }
                }
                match id {
                    143 => {
                        s.details_open = !s.details_open;
                        s.report_scroll = 0;
                        layout(hwnd, s);
                    }
                    144 => {
                        if s.work.selected.is_some()
                            && MessageBoxW(
                                Some(hwnd),
                                PCWSTR(wide(s.text.get("delete_confirm_body")).as_ptr()),
                                PCWSTR(wide(s.text.get("delete_confirm_title")).as_ptr()),
                                MB_YESNO | MB_ICONWARNING | MB_DEFBUTTON2,
                            ) == IDYES
                        {
                            s.work.action(config.logs_dir, "delete");
                        }
                    }
                    126 => {
                        let index = GetDlgItem(Some(hwnd), 126)
                            .map(|c| send(c, CB_GETCURSEL, WPARAM(0), LPARAM(0)).0)
                            .unwrap_or(0);
                        if index == 0 {
                            s.work.start.clear();
                            s.work.end.clear();
                            s.work.scene.clear();
                        } else if index > 0
                            && let Some(region) = s.work.regions.get(index as usize - 1)
                        {
                            s.work.start = region["start_ms"]
                                .as_f64()
                                .map(|v| v.to_string())
                                .unwrap_or_default();
                            s.work.end = region["end_ms"]
                                .as_f64()
                                .map(|v| v.to_string())
                                .unwrap_or_default();
                            s.work.scene = region["name"].as_str().unwrap_or_default().into();
                        }
                    }
                    102 if code == LBN_SELCHANGE as usize => {
                        let i = send(s.list, LB_GETCURSEL, WPARAM(0), LPARAM(0)).0 as usize;
                        if let Some(id) = s
                            .work
                            .captures
                            .get(i)
                            .and_then(|c| c["id"].as_str())
                            .map(str::to_owned)
                        {
                            s.work.select(config.logs_dir.clone(), id);
                        }
                    }
                    101 => s.work.action(config.logs_dir, "list"),
                    130 => s.work.action(config.logs_dir, "analyze"),
                    131 => s.work.action(config.logs_dir, "save_metadata"),
                    132 => s.work.baseline = s.work.selected.clone(),
                    133 => s.work.action(config.logs_dir, "compare"),
                    134 => s.work.action(config.logs_dir, "load_profile"),
                    135 => s.work.action(config.logs_dir, "save_profile"),
                    139 => {
                        let mut updated = config;
                        let checked = |id| {
                            GetDlgItem(Some(hwnd), id)
                                .is_ok_and(|c| send(c, BM_GETCHECK, WPARAM(0), LPARAM(0)).0 == 1)
                        };
                        updated.diagnostics.hard_faults = checked(140);
                        updated.diagnostics.sensors = checked(142);
                        updated.collection.set_flags(
                            stutter_watch::workbench::SOURCE_KEYS
                                .map(|key| s.work.sources.iter().any(|v| v == key)),
                        );
                        match s.sender.try_send(Command::Apply(Box::new(updated))) {
                            Ok(()) => s.work.error = s.text.get("changed").into(),
                            Err(error) => s.work.error = error.to_string(),
                        };
                    }
                    136..=138 if !s.work.report.is_empty() => {
                        export_with_dialog(
                            hwnd,
                            s,
                            match id {
                                136 => "json",
                                137 => "md",
                                _ => "png",
                            },
                        );
                    }
                    _ => {}
                }
                update(hwnd, s);
                return LRESULT(0);
            }
            WM_CLOSE => {
                let _ = DestroyWindow(hwnd);
                return LRESULT(0);
            }
            WM_NCDESTROY => {
                SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
                let _ = KillTimer(Some(hwnd), 1);
                if IsWindow(Some(s.owner_panel)).as_bool() {
                    let _ = PostMessageW(
                        Some(s.owner_panel),
                        super::ANALYSIS_CLOSED,
                        WPARAM(hwnd.0 as usize),
                        LPARAM(0),
                    );
                }
                drop(Box::from_raw(ptr));
                return DefWindowProcW(hwnd, message, wp, lp);
            }
            _ => {}
        }
        DefWindowProcW(hwnd, message, wp, lp)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use stutter_watch::model::{Record, Sample};
    use windows::Win32::UI::Input::KeyboardAndMouse::IsWindowEnabled;

    #[test]
    fn opens_auto_selects_and_analyzes_recording() {
        let dir = tempfile::tempdir().unwrap();
        let raw = dir.path().join("continuous-test.jsonl");
        let s1 = Sample {
            ts_ms: 1_700_000_000_000,
            elapsed_ms: 1_000,
            cpu: stutter_watch::model::Cpu {
                usage_pct: Some(20.0),
                ..Default::default()
            },
            ..Default::default()
        };
        let s2 = Sample {
            ts_ms: 1_700_000_001_000,
            elapsed_ms: 2_000,
            cpu: stutter_watch::model::Cpu {
                usage_pct: Some(25.0),
                ..Default::default()
            },
            ..Default::default()
        };
        std::fs::write(
            &raw,
            format!(
                "{}\n{}\n",
                serde_json::to_string(&Record::Sample(Box::new(s1))).unwrap(),
                serde_json::to_string(&Record::Sample(Box::new(s2))).unwrap()
            ),
        )
        .unwrap();

        let config = Config {
            logs_dir: dir.path().to_path_buf(),
            language: "uk".into(),
            ..Default::default()
        };
        let shared = Arc::new(Mutex::new(Dashboard::new(&config)));
        let (tx, _rx) = std::sync::mpsc::sync_channel(8);
        let hwnd = create(HWND::default(), shared, tx, false).unwrap();
        unsafe {
            let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut Window;
            let s = &mut *ptr;
            for _ in 0..100 {
                if s.work.poll() {
                    if s.work.selected.is_none()
                        && let Some(first_id) =
                            s.work.captures.first().and_then(|c| c["id"].as_str())
                    {
                        let logs_dir = s
                            .shared
                            .lock()
                            .unwrap_or_else(|p| p.into_inner())
                            .config
                            .logs_dir
                            .clone();
                        s.work.select(logs_dir, first_id.to_owned());
                    }
                    update(hwnd, s);
                }
                if s.work.selected.is_some() && !s.work.busy() {
                    break;
                }
                std::thread::sleep(std::time::Duration::from_millis(20));
            }
            assert!(
                s.work.selected.is_some(),
                "auto-select failed: {}",
                s.work.error
            );
            let btn = GetDlgItem(Some(hwnd), 130).unwrap();
            assert!(IsWindowEnabled(btn).as_bool(), "Analyze button disabled");
            let _ = SendMessageW(
                hwnd,
                WM_COMMAND,
                Some(WPARAM((BN_CLICKED as usize) << 16 | 130)),
                Some(LPARAM(btn.0 as isize)),
            );
            for _ in 0..100 {
                if s.work.poll() {
                    update(hwnd, s);
                }
                if !s.work.busy() {
                    break;
                }
                std::thread::sleep(std::time::Duration::from_millis(20));
            }
            assert!(
                !s.work.report.is_empty(),
                "report empty, error={}",
                s.work.error
            );
            assert!(s.work.report.contains("Аналіз запису"));
            let _ = DestroyWindow(hwnd);
        }
    }
}
