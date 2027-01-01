//! Native analysis workspace; uses the same background state as the Linux desktop.
mod actions;
mod layout;
mod render;
#[cfg(test)]
mod tests;

use super::*;
use actions::*;
use layout::layout;
use layout::*;
use render::*;
use stutter_watch::workbench::Workbench;

pub(super) struct Window {
    pub(super) work: Workbench,
    pub(super) shared: Arc<Mutex<Dashboard>>,
    pub(super) sender: SyncSender<Command>,
    pub(super) owner_panel: HWND,
    pub(super) text: Text,
    pub(super) theme: Theme,
    pub(super) fonts: theme::Fonts,
    pub(super) font: HFONT,
    pub(super) list: HWND,
    pub(super) status: HWND,
    pub(super) dpi: i32,
    pub(super) details_open: bool,
    pub(super) busy_tick: usize,
    pub(super) report_scroll: i32,
    pub(super) report_scroll_dragging: bool,
    pub(super) report_scroll_offset: i32,
    pub(super) report_scroll_hover: bool,
    pub(super) list_signature: Vec<String>,
    pub(super) region_signature: Vec<String>,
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
pub(super) enum ReportRow {
    Heading(String),
    CompareLine(String, bool),
    Table(Vec<String>, bool),
    Text(String),
}
pub fn open(
    owner: HWND,
    shared: Arc<Mutex<Dashboard>>,
    sender: SyncSender<Command>,
) -> Result<HWND> {
    create(owner, shared, sender, true)
}
pub(super) fn create(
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
            report_scroll_dragging: false,
            report_scroll_offset: 0,
            report_scroll_hover: false,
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
            WS_BORDER | WINDOW_STYLE((LBS_NOTIFY | LBS_NOINTEGRALHEIGHT) as u32),
        );
        let _ = crate::theme::attach_dark_scrollbar(hwnd, s.list, false);
        add(
            hwnd,
            theme,
            font,
            145,
            w!("BUTTON"),
            text.get("analysis_load_more"),
            WINDOW_STYLE(0),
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
            WM_LBUTTONDOWN => {
                let mut client = RECT::default();
                let _ = GetClientRect(hwnd, &mut client);
                let k = s.dpi as f64 / 96.0;
                let width = (client.right as f64 / k) as i32;
                let height = (client.bottom as f64 / k) as i32;
                let x = (lp.0 & 0xffff) as i16 as i32;
                let y = ((lp.0 >> 16) & 0xffff) as i16 as i32;
                if let Some((thumb, max_s, track_top, travel)) =
                    right_pane_thumb_rect(s, width, height)
                    && x >= thumb.left - 4
                    && x <= thumb.right + 4
                {
                    use windows::Win32::UI::Input::KeyboardAndMouse::SetCapture;
                    if y >= thumb.top && y <= thumb.bottom {
                        s.report_scroll_dragging = true;
                        s.report_scroll_offset = y - thumb.top;
                        SetCapture(hwnd);
                    } else if travel > 0 {
                        let thumb_h = thumb.bottom - thumb.top;
                        let target_y = (y - track_top - thumb_h / 2).clamp(0, travel);
                        s.report_scroll =
                            ((target_y as f64 / travel as f64) * max_s as f64).round() as i32;
                        layout(hwnd, s);
                    }
                    let _ = InvalidateRect(Some(hwnd), None, false);
                    return LRESULT(0);
                }
            }
            WM_MOUSEMOVE => {
                let mut client = RECT::default();
                let _ = GetClientRect(hwnd, &mut client);
                let k = s.dpi as f64 / 96.0;
                let width = (client.right as f64 / k) as i32;
                let height = (client.bottom as f64 / k) as i32;
                let x = (lp.0 & 0xffff) as i16 as i32;
                let y = ((lp.0 >> 16) & 0xffff) as i16 as i32;
                if s.report_scroll_dragging {
                    if let Some((_, max_s, track_top, travel)) =
                        right_pane_thumb_rect(s, width, height)
                        && travel > 0
                    {
                        let target_y = (y - track_top - s.report_scroll_offset).clamp(0, travel);
                        let next =
                            ((target_y as f64 / travel as f64) * max_s as f64).round() as i32;
                        if next != s.report_scroll {
                            s.report_scroll = next;
                            layout(hwnd, s);
                        }
                    }
                    return LRESULT(0);
                }
                let hover = right_pane_thumb_rect(s, width, height).is_some_and(|(t, _, _, _)| {
                    x >= t.left - 4 && x <= t.right + 4 && y >= t.top && y <= t.bottom
                });
                if hover != s.report_scroll_hover {
                    s.report_scroll_hover = hover;
                    if hover {
                        use windows::Win32::UI::Input::KeyboardAndMouse::{
                            TME_LEAVE, TRACKMOUSEEVENT, TrackMouseEvent,
                        };
                        let mut tracking = TRACKMOUSEEVENT {
                            cbSize: std::mem::size_of::<TRACKMOUSEEVENT>() as u32,
                            dwFlags: TME_LEAVE,
                            hwndTrack: hwnd,
                            ..Default::default()
                        };
                        let _ = TrackMouseEvent(&mut tracking);
                    }
                    let _ = InvalidateRect(Some(hwnd), None, false);
                }
            }
            msg if msg == windows::Win32::UI::Controls::WM_MOUSELEAVE => {
                if s.report_scroll_hover {
                    s.report_scroll_hover = false;
                    let _ = InvalidateRect(Some(hwnd), None, false);
                }
            }
            WM_LBUTTONUP if s.report_scroll_dragging => {
                use windows::Win32::UI::Input::KeyboardAndMouse::ReleaseCapture;
                s.report_scroll_dragging = false;
                let _ = ReleaseCapture();
                let _ = InvalidateRect(Some(hwnd), None, false);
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
                if let Some(res) = handle_command(hwnd, s, wp) {
                    return res;
                }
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
