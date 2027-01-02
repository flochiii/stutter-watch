use super::*;

pub(super) unsafe fn send(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    unsafe { SendMessageW(hwnd, msg, Some(wp), Some(lp)) }
}

pub(super) fn control_by_id(s: &State, id: i32) -> Option<HWND> {
    s.controls
        .iter()
        .find(|(c, _)| unsafe { GetDlgCtrlID(*c) } == id)
        .map(|(c, _)| *c)
}

const SCROLLBAR_W: i32 = 10;

fn scrollbar_thumb_rect(host_w: i32, host_h: i32, s: &State) -> Option<RECT> {
    if !matches!(s.page, 1 | 3)
        || s.content_height <= 0
        || s.scroll_content_h <= s.scroll_viewport_h
    {
        return None;
    }
    let track_h = (host_h - 8).max(20);
    let ratio = (s.scroll_viewport_h as f64 / s.scroll_content_h.max(1) as f64).clamp(0.1, 1.0);
    let thumb_h = ((track_h as f64 * ratio).round() as i32).max(28);
    let travel = (track_h - thumb_h).max(0);
    let frac = (s.scroll_y as f64 / s.content_height.max(1) as f64).clamp(0.0, 1.0);
    let y = 4 + (travel as f64 * frac).round() as i32;
    let x = (host_w - SCROLLBAR_W + 1).max(0);
    Some(RECT {
        left: x,
        top: y,
        right: (host_w - 2).max(x + 4),
        bottom: y + thumb_h,
    })
}

unsafe extern "system" fn scroll_host_proc(
    hwnd: HWND,
    message: u32,
    wp: WPARAM,
    lp: LPARAM,
) -> LRESULT {
    unsafe {
        use windows::Win32::UI::Input::KeyboardAndMouse::{
            ReleaseCapture, SetCapture, TME_LEAVE, TRACKMOUSEEVENT, TrackMouseEvent,
        };
        let Ok(parent) = GetParent(hwnd) else {
            return DefWindowProcW(hwnd, message, wp, lp);
        };
        let ptr = GetWindowLongPtrW(parent, GWLP_USERDATA) as *mut State;
        let Some(s) = ptr.as_mut() else {
            return DefWindowProcW(hwnd, message, wp, lp);
        };
        match message {
            WM_COMMAND | WM_HSCROLL | WM_CTLCOLORSTATIC | WM_CTLCOLORBTN | WM_CTLCOLOREDIT
            | WM_CTLCOLORLISTBOX | WM_DRAWITEM | WM_MEASUREITEM | WM_NOTIFY | WM_MOUSEWHEEL => {
                return SendMessageW(parent, message, Some(wp), Some(lp));
            }
            WM_ERASEBKGND => return LRESULT(1),
            WM_PAINT => {
                let mut ps = PAINTSTRUCT::default();
                let dc = BeginPaint(hwnd, &mut ps);
                let mut r = RECT::default();
                let _ = GetClientRect(hwnd, &mut r);
                FillRect(dc, &r, s.theme.background);
                if let Some(thumb) = scrollbar_thumb_rect(r.right, r.bottom, s) {
                    let track = RECT {
                        left: r.right - SCROLLBAR_W,
                        top: 2,
                        right: r.right - 1,
                        bottom: r.bottom - 2,
                    };
                    let track_brush = CreateSolidBrush(theme::FIELD);
                    FillRect(dc, &track, track_brush);
                    let _ = DeleteObject(HGDIOBJ(track_brush.0));

                    let thumb_color = if s.scroll_dragging || s.scroll_thumb_hover {
                        theme::BLUE
                    } else {
                        theme::BORDER
                    };
                    let brush = CreateSolidBrush(thumb_color);
                    let pen = CreatePen(PS_SOLID, 1, thumb_color);
                    let old_b = SelectObject(dc, HGDIOBJ(brush.0));
                    let old_p = SelectObject(dc, HGDIOBJ(pen.0));
                    let _ = RoundRect(dc, thumb.left, thumb.top, thumb.right, thumb.bottom, 6, 6);
                    SelectObject(dc, old_b);
                    SelectObject(dc, old_p);
                    let _ = DeleteObject(HGDIOBJ(brush.0));
                    let _ = DeleteObject(HGDIOBJ(pen.0));
                }
                let _ = EndPaint(hwnd, &ps);
                return LRESULT(0);
            }
            WM_LBUTTONDOWN => {
                let mut r = RECT::default();
                let _ = GetClientRect(hwnd, &mut r);
                let x = (lp.0 & 0xffff) as i16 as i32;
                let y = ((lp.0 >> 16) & 0xffff) as i16 as i32;
                if let Some(thumb) = scrollbar_thumb_rect(r.right, r.bottom, s)
                    && x >= r.right - SCROLLBAR_W - 4
                {
                    if y >= thumb.top && y <= thumb.bottom {
                        s.scroll_dragging = true;
                        s.scroll_drag_offset = y - thumb.top;
                        SetCapture(hwnd);
                    } else {
                        let thumb_h = thumb.bottom - thumb.top;
                        let track_h = (r.bottom - 8).max(20);
                        let travel = (track_h - thumb_h).max(1);
                        let target_y = (y - thumb_h / 2 - 4).clamp(0, travel);
                        s.scroll_y = ((target_y as f64 / travel as f64)
                            * s.content_height.max(0) as f64)
                            .round() as i32;
                        layout(parent, s);
                    }
                    let _ = InvalidateRect(Some(hwnd), None, false);
                    return LRESULT(0);
                }
            }
            WM_MOUSEMOVE => {
                let mut r = RECT::default();
                let _ = GetClientRect(hwnd, &mut r);
                let x = (lp.0 & 0xffff) as i16 as i32;
                let y = ((lp.0 >> 16) & 0xffff) as i16 as i32;
                if s.scroll_dragging {
                    if let Some(thumb) = scrollbar_thumb_rect(r.right, r.bottom, s) {
                        let thumb_h = thumb.bottom - thumb.top;
                        let track_h = (r.bottom - 8).max(20);
                        let travel = (track_h - thumb_h).max(1);
                        let target_y = (y - s.scroll_drag_offset - 4).clamp(0, travel);
                        let next = ((target_y as f64 / travel as f64)
                            * s.content_height.max(0) as f64)
                            .round() as i32;
                        if next != s.scroll_y {
                            s.scroll_y = next;
                            layout(parent, s);
                        }
                    }
                    return LRESULT(0);
                }
                let hover = scrollbar_thumb_rect(r.right, r.bottom, s)
                    .is_some_and(|t| x >= r.right - SCROLLBAR_W - 4 && y >= t.top && y <= t.bottom);
                if hover != s.scroll_thumb_hover {
                    s.scroll_thumb_hover = hover;
                    if hover {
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
            WM_MOUSELEAVE => {
                if s.scroll_thumb_hover {
                    s.scroll_thumb_hover = false;
                    let _ = InvalidateRect(Some(hwnd), None, false);
                }
            }
            WM_LBUTTONUP if s.scroll_dragging => {
                s.scroll_dragging = false;
                let _ = ReleaseCapture();
                let _ = InvalidateRect(Some(hwnd), None, false);
                return LRESULT(0);
            }
            _ => {}
        }
        DefWindowProcW(hwnd, message, wp, lp)
    }
}

fn list_thumb_rect(bar_h: i32, bar_w: i32, list: HWND) -> Option<(RECT, i32, i32)> {
    unsafe {
        let count = send(list, LB_GETCOUNT, WPARAM(0), LPARAM(0)).0 as i32;
        if count <= 0 {
            return None;
        }
        let item_h = (send(list, LB_GETITEMHEIGHT, WPARAM(0), LPARAM(0)).0 as i32).max(1);
        let mut lr = RECT::default();
        let _ = GetClientRect(list, &mut lr);
        let visible = (lr.bottom / item_h).max(1);
        let max_top = (count - visible).max(0);
        if max_top <= 0 {
            return None;
        }
        let top = (send(list, LB_GETTOPINDEX, WPARAM(0), LPARAM(0)).0 as i32).clamp(0, max_top);
        let track_h = (bar_h - 4).max(16);
        let ratio = (visible as f64 / count.max(1) as f64).clamp(0.12, 1.0);
        let thumb_h = ((track_h as f64 * ratio).round() as i32).max(24);
        let travel = (track_h - thumb_h).max(0);
        let frac = top as f64 / max_top.max(1) as f64;
        let y = 2 + (travel as f64 * frac).round() as i32;
        let rect = RECT {
            left: 1,
            top: y,
            right: (bar_w - 1).max(4),
            bottom: y + thumb_h,
        };
        Some((rect, max_top, travel))
    }
}

unsafe extern "system" fn list_scroll_proc(
    hwnd: HWND,
    message: u32,
    wp: WPARAM,
    lp: LPARAM,
) -> LRESULT {
    unsafe {
        use windows::Win32::UI::Input::KeyboardAndMouse::{
            ReleaseCapture, SetCapture, TME_LEAVE, TRACKMOUSEEVENT, TrackMouseEvent,
        };
        let Ok(parent) = GetParent(hwnd) else {
            return DefWindowProcW(hwnd, message, wp, lp);
        };
        let ptr = GetWindowLongPtrW(parent, GWLP_USERDATA) as *mut State;
        let Some(s) = ptr.as_mut() else {
            return DefWindowProcW(hwnd, message, wp, lp);
        };
        match message {
            WM_ERASEBKGND => return LRESULT(1),
            WM_PAINT => {
                let mut ps = PAINTSTRUCT::default();
                let dc = BeginPaint(hwnd, &mut ps);
                let mut r = RECT::default();
                let _ = GetClientRect(hwnd, &mut r);
                let tb = CreateSolidBrush(theme::FIELD);
                FillRect(dc, &r, tb);
                let _ = DeleteObject(HGDIOBJ(tb.0));
                if let Some((thumb, _, _)) = list_thumb_rect(r.bottom, r.right, s.list) {
                    let col = if s.list_scroll_dragging || s.list_scroll_hover {
                        theme::BLUE
                    } else {
                        theme::BORDER
                    };
                    let brush = CreateSolidBrush(col);
                    let pen = CreatePen(PS_SOLID, 1, col);
                    let ob = SelectObject(dc, HGDIOBJ(brush.0));
                    let op = SelectObject(dc, HGDIOBJ(pen.0));
                    let _ = RoundRect(dc, thumb.left, thumb.top, thumb.right, thumb.bottom, 6, 6);
                    SelectObject(dc, ob);
                    SelectObject(dc, op);
                    let _ = DeleteObject(HGDIOBJ(brush.0));
                    let _ = DeleteObject(HGDIOBJ(pen.0));
                }
                let _ = EndPaint(hwnd, &ps);
                return LRESULT(0);
            }
            WM_LBUTTONDOWN => {
                let mut r = RECT::default();
                let _ = GetClientRect(hwnd, &mut r);
                let y = ((lp.0 >> 16) & 0xffff) as i16 as i32;
                if let Some((thumb, max_top, travel)) = list_thumb_rect(r.bottom, r.right, s.list) {
                    if y >= thumb.top && y <= thumb.bottom {
                        s.list_scroll_dragging = true;
                        s.list_scroll_offset = y - thumb.top;
                        SetCapture(hwnd);
                    } else if travel > 0 {
                        let thumb_h = thumb.bottom - thumb.top;
                        let target_y = (y - thumb_h / 2 - 2).clamp(0, travel);
                        let next =
                            ((target_y as f64 / travel as f64) * max_top as f64).round() as i32;
                        send(s.list, LB_SETTOPINDEX, WPARAM(next as usize), LPARAM(0));
                    }
                    let _ = InvalidateRect(Some(hwnd), None, false);
                    return LRESULT(0);
                }
            }
            WM_MOUSEMOVE => {
                let mut r = RECT::default();
                let _ = GetClientRect(hwnd, &mut r);
                let y = ((lp.0 >> 16) & 0xffff) as i16 as i32;
                if s.list_scroll_dragging {
                    if let Some((thumb, max_top, travel)) =
                        list_thumb_rect(r.bottom, r.right, s.list)
                        && travel > 0
                    {
                        let thumb_h = thumb.bottom - thumb.top;
                        let _ = thumb_h;
                        let target_y = (y - s.list_scroll_offset - 2).clamp(0, travel);
                        let next =
                            ((target_y as f64 / travel as f64) * max_top as f64).round() as i32;
                        send(s.list, LB_SETTOPINDEX, WPARAM(next as usize), LPARAM(0));
                        let _ = InvalidateRect(Some(hwnd), None, false);
                    }
                    return LRESULT(0);
                }
                let hover = list_thumb_rect(r.bottom, r.right, s.list)
                    .is_some_and(|(t, _, _)| y >= t.top && y <= t.bottom);
                if hover != s.list_scroll_hover {
                    s.list_scroll_hover = hover;
                    if hover {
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
            WM_MOUSELEAVE => {
                if s.list_scroll_hover {
                    s.list_scroll_hover = false;
                    let _ = InvalidateRect(Some(hwnd), None, false);
                }
            }
            WM_LBUTTONUP if s.list_scroll_dragging => {
                s.list_scroll_dragging = false;
                let _ = ReleaseCapture();
                let _ = InvalidateRect(Some(hwnd), None, false);
                return LRESULT(0);
            }
            WM_MOUSEWHEEL => {
                return SendMessageW(s.list, message, Some(wp), Some(lp));
            }
            _ => {}
        }
        DefWindowProcW(hwnd, message, wp, lp)
    }
}

unsafe extern "system" fn listbox_sync_proc(
    hwnd: HWND,
    message: u32,
    wp: WPARAM,
    lp: LPARAM,
    _id: usize,
    data: usize,
) -> LRESULT {
    unsafe {
        use windows::Win32::UI::Shell::DefSubclassProc;
        let bar = HWND(data as *mut _);
        if message == WM_MOUSEWHEEL {
            let delta = ((wp.0 >> 16) & 0xffff) as i16 as i32;
            let lines = if delta > 0 { -3 } else { 3 };
            let count = send(hwnd, LB_GETCOUNT, WPARAM(0), LPARAM(0)).0 as i32;
            let item_h = send(hwnd, LB_GETITEMHEIGHT, WPARAM(0), LPARAM(0)).0.max(1) as i32;
            let mut r = RECT::default();
            let _ = GetClientRect(hwnd, &mut r);
            let visible = (r.bottom / item_h).max(1);
            let max_top = (count - visible).max(0);
            if max_top > 0 {
                let first = send(hwnd, LB_GETTOPINDEX, WPARAM(0), LPARAM(0)).0 as i32;
                let next = (first + lines).clamp(0, max_top);
                send(hwnd, LB_SETTOPINDEX, WPARAM(next as usize), LPARAM(0));
                if !bar.is_invalid() {
                    let _ = InvalidateRect(Some(bar), None, false);
                }
                return LRESULT(0);
            }
        }
        let res = DefSubclassProc(hwnd, message, wp, lp);
        if matches!(
            message,
            WM_MOUSEWHEEL
                | WM_KEYDOWN
                | LB_ADDSTRING
                | LB_DELETESTRING
                | LB_RESETCONTENT
                | LB_SETCURSEL
                | LB_SETTOPINDEX
        ) && !bar.is_invalid()
        {
            let _ = InvalidateRect(Some(bar), None, false);
        }
        res
    }
}

pub(super) unsafe fn control(
    hwnd: HWND,
    s: &mut State,
    class: PCWSTR,
    label: &str,
    id: usize,
    style: WINDOW_STYLE,
    page: usize,
) -> HWND {
    unsafe {
        let parent = if matches!(page, 1 | 3) && !s.scroll_host.is_invalid() {
            s.scroll_host
        } else {
            hwnd
        };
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
            Some(parent),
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
pub(super) unsafe fn setup(hwnd: HWND, s: &mut State) {
    unsafe {
        let language = s
            .shared
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .config
            .language
            .clone();
        let instance = HINSTANCE(GetModuleHandleW(None).unwrap_or_default().0);
        let host_class = w!("stutter-watch-scroll-host");
        let _ = RegisterClassW(&WNDCLASSW {
            lpfnWndProc: Some(scroll_host_proc),
            hInstance: instance,
            lpszClassName: host_class,
            hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
            hbrBackground: CreateSolidBrush(theme::BACKGROUND),
            ..Default::default()
        });
        s.scroll_host = CreateWindowExW(
            WINDOW_EX_STYLE::default(),
            host_class,
            w!(""),
            WS_CHILD | WS_CLIPCHILDREN | WS_CLIPSIBLINGS,
            0,
            0,
            100,
            100,
            Some(hwnd),
            None,
            Some(instance),
            None,
        )
        .unwrap_or_default();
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
        let _ =
            windows::Win32::UI::Shell::SetWindowSubclass(s.footer, Some(footer_static_proc), 31, 0);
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
            "GPU",
            "VRAM",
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
            WS_BORDER | WS_TABSTOP | WINDOW_STYLE((LBS_NOTIFY | LBS_NOINTEGRALHEIGHT) as u32),
            2,
        );
        let bar_class = w!("stutter-watch-list-scroll");
        let _ = RegisterClassW(&WNDCLASSW {
            lpfnWndProc: Some(list_scroll_proc),
            hInstance: instance,
            lpszClassName: bar_class,
            hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
            hbrBackground: CreateSolidBrush(theme::BACKGROUND),
            ..Default::default()
        });
        s.list_scroll = CreateWindowExW(
            WINDOW_EX_STYLE::default(),
            bar_class,
            w!(""),
            WS_CHILD | WS_CLIPSIBLINGS,
            0,
            0,
            SCROLLBAR_W,
            100,
            Some(hwnd),
            None,
            Some(instance),
            None,
        )
        .unwrap_or_default();
        let _ = windows::Win32::UI::Shell::SetWindowSubclass(
            s.list,
            Some(listbox_sync_proc),
            3,
            s.list_scroll.0 as usize,
        );
        let init_item_h = ((20.0 * s.ui_k).round().max(16.0)) as isize;
        send(
            s.mode,
            CB_SETITEMHEIGHT,
            WPARAM(usize::MAX),
            LPARAM(init_item_h),
        );
        send(
            s.language,
            CB_SETITEMHEIGHT,
            WPARAM(usize::MAX),
            LPARAM(init_item_h),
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
            1,
        );
        control(
            hwnd,
            s,
            w!("BUTTON"),
            labels.get("report"),
            623,
            WS_TABSTOP,
            1,
        );
        control(
            hwnd,
            s,
            w!("BUTTON"),
            labels.get("export_log_report"),
            657,
            WS_TABSTOP,
            1,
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
            w!("STATIC"),
            labels.get("monitor_charts_heading"),
            680,
            WINDOW_STYLE(0),
            1,
        );
        for slot in 0..4usize {
            let combo = control(
                hwnd,
                s,
                w!("COMBOBOX"),
                "",
                681 + slot,
                WINDOW_STYLE(CBS_DROPDOWNLIST as u32) | WS_TABSTOP | WS_VSCROLL,
                1,
            );
            for chart in crate::config::MonitorChart::ALL {
                let label = wide(labels.get(chart.label_key()));
                send(
                    combo,
                    CB_ADDSTRING,
                    WPARAM(0),
                    LPARAM(label.as_ptr() as isize),
                );
            }
            let selected = crate::config::MonitorChart::ALL
                .iter()
                .position(|c| *c == config.monitor_charts[slot])
                .unwrap_or(slot);
            send(combo, CB_SETCURSEL, WPARAM(selected), LPARAM(0));
        }
        control(
            hwnd,
            s,
            w!("STATIC"),
            labels.get("mcp_heading"),
            670,
            WINDOW_STYLE(0),
            3,
        );
        s.mcp_enabled_check = control(
            hwnd,
            s,
            w!("BUTTON"),
            labels.get("mcp_enable"),
            671,
            WINDOW_STYLE(BS_AUTOCHECKBOX as u32) | WS_TABSTOP,
            3,
        );
        send(
            s.mcp_enabled_check,
            BM_SETCHECK,
            WPARAM(usize::from(config.mcp.enabled)),
            LPARAM(0),
        );
        s.mcp_additive_check = control(
            hwnd,
            s,
            w!("BUTTON"),
            labels.get("mcp_t1"),
            672,
            WINDOW_STYLE(BS_AUTOCHECKBOX as u32) | WS_TABSTOP,
            3,
        );
        send(
            s.mcp_additive_check,
            BM_SETCHECK,
            WPARAM(usize::from(config.mcp.scopes.additive)),
            LPARAM(0),
        );
        s.mcp_configure_check = control(
            hwnd,
            s,
            w!("BUTTON"),
            labels.get("mcp_t2"),
            673,
            WINDOW_STYLE(BS_AUTOCHECKBOX as u32) | WS_TABSTOP,
            3,
        );
        send(
            s.mcp_configure_check,
            BM_SETCHECK,
            WPARAM(usize::from(config.mcp.scopes.configure)),
            LPARAM(0),
        );
        s.mcp_destructive_check = control(
            hwnd,
            s,
            w!("BUTTON"),
            labels.get("mcp_t3"),
            674,
            WINDOW_STYLE(BS_AUTOCHECKBOX as u32) | WS_TABSTOP,
            3,
        );
        send(
            s.mcp_destructive_check,
            BM_SETCHECK,
            WPARAM(usize::from(config.mcp.scopes.destructive)),
            LPARAM(0),
        );
        for (id, tip) in [
            (679usize, labels.get("mcp_enable_tip")),
            (675usize, labels.get("mcp_t1_tip")),
            (676usize, labels.get("mcp_t2_tip")),
            (677usize, labels.get("mcp_t3_tip")),
        ] {
            let help = control(
                hwnd,
                s,
                w!("STATIC"),
                "ⓘ",
                id,
                WINDOW_STYLE(windows::Win32::System::SystemServices::SS_NOTIFY.0),
                3,
            );
            s.help_texts.push(wide(tip));
            let text_idx = s.help_texts.len() - 1;
            let info = TTTOOLINFOW {
                cbSize: std::mem::size_of::<TTTOOLINFOW>() as u32,
                uFlags: TTF_IDISHWND | TTF_SUBCLASS,
                hwnd,
                uId: help.0 as usize,
                lpszText: PWSTR(s.help_texts[text_idx].as_mut_ptr()),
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
            &labels.format(
                "defender_tip",
                &[("path", config.logs_dir.display().to_string())],
            ),
            678,
            WINDOW_STYLE(0),
            3,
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
        let scale_lbl = control(
            hwnd,
            s,
            w!("STATIC"),
            &format!("{}:", labels.get("ui_scale")),
            691,
            WINDOW_STYLE(0),
            3,
        );
        let _ = scale_lbl;
        let ui_scale_slider = control(
            hwnd,
            s,
            TRACKBAR_CLASSW,
            "",
            690,
            WINDOW_STYLE(TBS_HORZ | TBS_NOTICKS) | WS_TABSTOP,
            3,
        );
        theme::attach_slider(ui_scale_slider, 75, 150, config.ui_scale_pct as i32);
        control(
            hwnd,
            s,
            w!("EDIT"),
            &config.ui_scale_pct.to_string(),
            692,
            WS_BORDER | WS_TABSTOP | WINDOW_STYLE(ES_NUMBER as u32),
            3,
        );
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
            &format!("{}:", labels.get("hud_opacity")),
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
        theme::attach_slider(opacity_slider, 0, 100, config.hud.opacity_pct as i32);
        control(
            hwnd,
            s,
            w!("EDIT"),
            &config.hud.opacity_pct.to_string(),
            693,
            WS_BORDER | WS_TABSTOP | WINDOW_STYLE(ES_NUMBER as u32),
            3,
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
        theme::attach_slider(width_slider, 120, 600, config.hud.graph_width as i32);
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
        theme::attach_slider(scale_slider, 75, 200, config.hud.scale_pct as i32);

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
pub(super) fn banner_offset(s: &State) -> i32 {
    if s.updater.banner_visible() { 46 } else { 0 }
}
pub(super) fn plot_geometry(s: &State, width: i32, height: i32) -> (f32, f32, f32) {
    let top = (if s.page == 2 {
        352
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
pub(super) unsafe fn legend_geometry(
    s: &State,
    index: usize,
    width: i32,
    height: i32,
) -> (i32, i32, i32, i32) {
    let (top, w, h) = plot_geometry(s, width, height);
    let (group, first, second) = {
        let slots = s
            .shared
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .config
            .monitor_charts;
        let Some((slot_idx, chart)) = slots
            .iter()
            .enumerate()
            .find(|(_, c)| c.series().contains(&index))
        else {
            return (0, 0, 0, 0);
        };
        let series = chart.series();
        (slot_idx as i32, series[0], index != series[0])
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
        ((size.cx as f64 / s.ui_k.max(0.5)).ceil() as i32) + 26
    };
    let x = crate::design::MARGIN
        + (group % 2) * (w + crate::design::CHART_GAP) as i32
        + if second { measure(first) } else { 0 };
    let y = top as i32 + (group / 2) * (h + crate::design::CHART_GAP) as i32 + 24;
    (x, y, measure(index), 22)
}
pub(super) unsafe fn update_fonts(s: &mut State) {
    let language = s
        .shared
        .lock()
        .unwrap_or_else(|p| p.into_inner())
        .config
        .language
        .clone();
    let old = s.font;
    let small = s.small_font;
    let font_dpi = (s.ui_k * 96.0).round().max(68.0) as i32;
    s.font = s.fonts.font(crate::design::BODY_SIZE, font_dpi, &language);
    s.small_font = s.fonts.font(crate::design::SMALL_SIZE, font_dpi, &language);
    let item_h = ((20.0 * s.ui_k).round().max(16.0)) as isize;
    for &(control, _) in &s.controls {
        unsafe {
            send(control, WM_SETFONT, WPARAM(s.font.0 as usize), LPARAM(0));
            let cid = GetDlgCtrlID(control) as usize;
            if matches!(cid, 200 | 203 | 635 | 636 | 652 | 681..=684) {
                send(
                    control,
                    CB_SETITEMHEIGHT,
                    WPARAM(usize::MAX),
                    LPARAM(item_h),
                );
            }
        }
    }
    unsafe {
        let _ = DeleteObject(HGDIOBJ(old.0));
        let _ = DeleteObject(HGDIOBJ(small.0));
    }
}
pub(super) unsafe fn layout(hwnd: HWND, s: &mut State) {
    unsafe {
        let mut r = RECT::default();
        let _ = GetClientRect(hwnd, &mut r);
        let user_scale = s
            .shared
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .config
            .ui_scale_pct
            .clamp(75, 150) as f64
            / 100.0;
        let k = (crate::design::ui_scale(s.dpi, r.right, r.bottom) * user_scale).clamp(0.75, 1.85);
        if (k - s.ui_k).abs() > 0.03 {
            s.ui_k = k;
            update_fonts(s);
        }
        let width = ((r.right as f64 / k).round() as i32).max(400);
        let height = ((r.bottom as f64 / k).round() as i32).max(300);
        let margin = crate::design::MARGIN;
        let gap = crate::design::GAP;
        let b = banner_offset(s);
        let banner_visible = s.updater.banner_visible();
        let top_bar_bottom = margin + crate::design::NAV_HEIGHT + gap;
        let viewport_top = 63 + b;
        let footer_y = height - 36;
        let viewport_bottom = height - 49;
        let viewport_h = (viewport_bottom - viewport_top).max(120);

        let measure_text = |ctrl_id: usize, pad: i32| -> i32 {
            let txt = s
                .controls
                .iter()
                .find(|(c, _)| GetDlgCtrlID(*c) as usize == ctrl_id)
                .map(|(c, _)| window_text(*c))
                .unwrap_or_default();
            if txt.is_empty() {
                return pad;
            }
            let wide_txt: Vec<u16> = txt.encode_utf16().collect();
            let dc = GetDC(Some(hwnd));
            let old = SelectObject(dc, HGDIOBJ(s.font.0));
            let mut sz = SIZE::default();
            let _ = GetTextExtentPoint32W(dc, &wide_txt, &mut sz);
            SelectObject(dc, old);
            ReleaseDC(Some(hwnd), dc);
            ((sz.cx as f64 / k).ceil() as i32) + pad
        };

        // 1. Dynamic header bar: give generous padding so buttons expand into free space,
        //    only shrinking proportionally if the window is genuinely too narrow.
        let mut nav_widths = [crate::design::NAV_WIDTH; 4];
        for (i, w) in nav_widths.iter_mut().enumerate() {
            *w = measure_text(10 + i, 34).max(84);
        }
        let mut action_widths = [108, 108, 76];
        for (i, w) in action_widths.iter_mut().enumerate() {
            *w = measure_text(20 + i, 32).max(68);
        }
        let total_header =
            nav_widths.iter().sum::<i32>() + action_widths.iter().sum::<i32>() + gap * 6;
        let avail_header = (width - 2 * margin).max(320);
        if total_header > avail_header {
            let scale = (avail_header - gap * 6).max(200) as f64
                / (nav_widths.iter().sum::<i32>() + action_widths.iter().sum::<i32>()).max(1)
                    as f64;
            for w in nav_widths.iter_mut() {
                *w = ((*w as f64) * scale).floor().max(54.0) as i32;
            }
            for w in action_widths.iter_mut() {
                *w = ((*w as f64) * scale).floor().max(48.0) as i32;
            }
        }
        let mut nav_x = [margin; 4];
        for i in 1..4 {
            nav_x[i] = nav_x[i - 1] + nav_widths[i - 1] + gap;
        }
        let mut action_x = [0; 3];
        let mut right = width - margin;
        for i in (0..3).rev() {
            right -= action_widths[i];
            action_x[i] = right;
            right -= gap;
        }

        // Measure reusable widths for Data/Incidents/Settings with generous padding.
        let incident_action_widths = [
            measure_text(301, 36).max(128),
            measure_text(302, 36).max(118),
            measure_text(303, 36).max(112),
        ];
        let label_widths = [
            measure_text(46, 6).max(80),
            measure_text(47, 6).max(52),
            measure_text(42, 6).max(80),
            measure_text(43, 6).max(60),
        ];
        let apply_w = measure_text(204, 28).max(96);

        // Precompute flow-based rects in a map for Data (page 1) and Settings (page 3).
        let mut placed: std::collections::HashMap<usize, (i32, i32, i32, i32)> =
            std::collections::HashMap::new();
        let scrollable = matches!(s.page, 1 | 3);
        let scrollbar_pad = if scrollable {
            (SCROLLBAR_W as f64 / k).ceil() as i32 + 4
        } else {
            0
        };
        let inner_w = (width - 2 * margin - scrollbar_pad).max(320);
        let two_col = inner_w >= 680;
        let col_gap = 20;
        let mut max_content_y = viewport_top;

        if s.page == 1 {
            // === DATA TAB (page 1): Sources, History, Monitor Charts, Logs & Reports ===
            let mut y = viewport_top + 6;
            placed.insert(40, (margin, y, inner_w, 22));
            y += 28;
            let src_cols = if two_col { 2 } else { 1 };
            let src_col_w = if src_cols == 2 {
                (inner_w - col_gap) / 2
            } else {
                inner_w
            };
            let rows_per_col = if src_cols == 2 { 7 } else { 14 };
            for i in 0..14usize {
                let col = i / rows_per_col;
                let row = i % rows_per_col;
                let x = margin + col as i32 * (src_col_w + col_gap);
                let ry = y + row as i32 * 26;
                placed.insert(100 + i, (x, ry, (src_col_w - 28).max(140), 22));
                placed.insert(500 + i, (x + src_col_w - 22, ry + 2, 20, 20));
            }
            y += rows_per_col as i32 * 26 + 14;

            // History mode row
            let mode_w = 210.min((inner_w - label_widths[0] - gap).max(130));
            placed.insert(46, (margin, y + 4, label_widths[0], 22));
            placed.insert(200, (margin + label_widths[0] + gap, y, mode_w, 120));
            y += 34;

            // Budget & retention row (wraps if narrow)
            let bx = margin + label_widths[2] + gap;
            placed.insert(42, (margin, y + 4, label_widths[2], 22));
            placed.insert(201, (bx, y, 64, 26));
            let rx_label = bx + 78;
            if rx_label + label_widths[3] + gap + 64 <= width - margin {
                placed.insert(43, (rx_label, y + 4, label_widths[3], 22));
                placed.insert(202, (rx_label + label_widths[3] + gap, y, 64, 26));
                y += 34;
            } else {
                y += 32;
                placed.insert(43, (margin, y + 4, label_widths[3], 22));
                placed.insert(202, (margin + label_widths[3] + gap, y, 64, 26));
                y += 34;
            }

            // Apply & Details buttons
            let details_w = measure_text(205, 24).max(140);
            placed.insert(204, (margin, y, apply_w, 28));
            placed.insert(205, (margin + apply_w + gap, y, details_w, 28));
            y += 42;

            // Monitor charts (moved from Settings -> Data!)
            placed.insert(680, (margin, y, inner_w, 22));
            y += 26;
            let slot_cols = if two_col { 2 } else { 1 };
            let slot_w = if slot_cols == 2 {
                ((inner_w - gap) / 2).min(260)
            } else {
                inner_w.min(320)
            };
            for slot in 0..4usize {
                let col = (slot % slot_cols) as i32;
                let row = (slot / slot_cols) as i32;
                placed.insert(
                    681 + slot,
                    (margin + col * (slot_w + gap), y + row * 32, slot_w, 160),
                );
            }
            y += (4 / slot_cols) as i32 * 32 + 16;

            // Log & report buttons (moved from Settings -> Data!)
            let mut bx_btn = margin;
            let btn_ids = [(622, 136), (623, 150), (657, 164)];
            for &(bid, min_w) in &btn_ids {
                let bw = measure_text(bid, 24).max(min_w).min(inner_w);
                if bx_btn > margin && bx_btn + bw > width - margin {
                    bx_btn = margin;
                    y += 34;
                }
                placed.insert(bid, (bx_btn, y, bw, 28));
                bx_btn += bw + gap;
            }
            y += 42;
            max_content_y = y;
        } else if s.page == 3 {
            // === SETTINGS TAB (page 3): Decluttered, proportional 2-column -> 1-column ===
            let left_w = if two_col {
                (inner_w * 38 / 100).clamp(240, 380)
            } else {
                inner_w
            };
            let right_x = if two_col {
                margin + left_w + col_gap
            } else {
                margin
            };
            let right_w = if two_col {
                (width - margin - right_x).max(260)
            } else {
                inner_w
            };

            // Left column: Tray tooltip display & preview
            let mut ly = viewport_top + 6;
            placed.insert(610, (margin, ly, left_w, 22));
            ly += 26;
            for i in 0..7usize {
                placed.insert(600 + i, (margin, ly, left_w, 22));
                ly += 24;
            }
            ly += 8;
            placed.insert(613, (margin, ly, left_w, 20));
            ly += 22;
            let preview_h = theme::preview_height(&window_text(s.tray_preview));
            placed.insert(
                614,
                (margin, ly, left_w.min(s.preview_width.max(220)), preview_h),
            );
            ly += preview_h + 12;
            placed.insert(612, (margin, ly, apply_w, 28));
            ly += 38;

            // General section (clean vertical spacing so combo never crowds checkbox)
            let mut ry = if two_col { viewport_top + 6 } else { ly + 8 };
            placed.insert(620, (right_x, ry, right_w, 20));
            ry += 24;
            let lang_w = (right_w - label_widths[1] - gap).clamp(120, 220);
            placed.insert(47, (right_x, ry + 3, label_widths[1], 20));
            placed.insert(203, (right_x + label_widths[1] + gap, ry, lang_w, 200));
            ry += 30;
            let ui_lbl_w = (right_w * 34 / 100).clamp(135, 180);
            let ui_edit_w = 50;
            placed.insert(691, (right_x, ry + 3, ui_lbl_w, 20));
            placed.insert(
                690,
                (
                    right_x + ui_lbl_w + gap,
                    ry,
                    (right_w - ui_lbl_w - 2 * gap - ui_edit_w).max(70),
                    24,
                ),
            );
            placed.insert(692, (right_x + right_w - ui_edit_w, ry, ui_edit_w, 24));
            ry += 32;
            placed.insert(621, (right_x, ry, right_w, 22));
            ry += 32;

            // Updates section
            placed.insert(624, (right_x, ry, right_w, 20));
            ry += 24;
            placed.insert(625, (right_x, ry, right_w, 22));
            ry += 26;
            let check_w = measure_text(626, 24).max(130).min(right_w);
            placed.insert(626, (right_x, ry, check_w, 28));
            if right_x + check_w + gap + 120 <= right_x + right_w {
                placed.insert(
                    627,
                    (
                        right_x + check_w + gap,
                        ry + 5,
                        (right_w - check_w - gap).max(100),
                        20,
                    ),
                );
                ry += 36;
            } else {
                ry += 32;
                placed.insert(627, (right_x, ry, right_w, 20));
                ry += 26;
            }

            // FPS HUD section
            placed.insert(630, (right_x, ry, right_w, 20));
            ry += 24;
            let hud_pair_w = (right_w - gap) / 2;
            placed.insert(631, (right_x, ry, hud_pair_w, 22));
            placed.insert(632, (right_x + hud_pair_w + gap, ry, hud_pair_w, 22));
            ry += 24;
            placed.insert(634, (right_x, ry, hud_pair_w, 22));
            placed.insert(653, (right_x + hud_pair_w + gap, ry, hud_pair_w, 22));
            ry += 28;

            let combo_w = ((right_w - 2 * gap) / 3).max(90);
            placed.insert(635, (right_x, ry, combo_w, 160));
            placed.insert(636, (right_x + combo_w + gap, ry, combo_w, 160));
            placed.insert(652, (right_x + 2 * (combo_w + gap), ry, combo_w, 160));
            ry += 32;

            // Sliders: guaranteed non-overlapping label | trackbar | edit box(es)
            let lbl_w = (right_w * 34 / 100).clamp(135, 180);
            let edit_w = 50;
            // Opacity slider + edit box
            placed.insert(639, (right_x, ry + 3, lbl_w, 20));
            placed.insert(
                638,
                (
                    right_x + lbl_w + gap,
                    ry,
                    (right_w - lbl_w - 2 * gap - edit_w).max(70),
                    24,
                ),
            );
            placed.insert(693, (right_x + right_w - edit_w, ry, edit_w, 24));
            ry += 28;
            // Graph width slider + edit box
            placed.insert(649, (right_x, ry + 3, lbl_w, 20));
            placed.insert(
                647,
                (
                    right_x + lbl_w + gap,
                    ry,
                    (right_w - lbl_w - 2 * gap - edit_w).max(70),
                    24,
                ),
            );
            placed.insert(648, (right_x + right_w - edit_w, ry, edit_w, 24));
            ry += 28;
            // Scale slider + margin X/Y edit boxes
            placed.insert(651, (right_x, ry + 3, lbl_w, 20));
            let two_edits = 2 * edit_w + gap;
            placed.insert(
                650,
                (
                    right_x + lbl_w + gap,
                    ry,
                    (right_w - lbl_w - 2 * gap - two_edits).max(60),
                    24,
                ),
            );
            placed.insert(654, (right_x + right_w - two_edits, ry, edit_w, 24));
            placed.insert(655, (right_x + right_w - edit_w, ry, edit_w, 24));
            ry += 30;

            // HUD metric checkboxes (dynamic 3 or 2 columns)
            let m_ids = [640, 641, 642, 643, 644, 645, 646, 660, 661, 662, 663];
            let m_cols = if right_w >= 410 { 3 } else { 2 };
            let m_col_w = (right_w - (m_cols - 1) * gap) / m_cols;
            for (idx, &mid) in m_ids.iter().enumerate() {
                let col = (idx as i32) % m_cols;
                let row = (idx as i32) / m_cols;
                placed.insert(
                    mid,
                    (right_x + col * (m_col_w + gap), ry + row * 22, m_col_w, 20),
                );
            }
            let m_rows = (m_ids.len() as i32 + m_cols - 1) / m_cols;
            ry += m_rows * 22 + 8;

            // Graph nodes button
            let node_w = measure_text(656, 26).max(160).min(right_w);
            placed.insert(656, (right_x, ry, node_w, 28));
            ry += 38;

            // AI Access (MCP) section with generous checkbox width + wrapping
            placed.insert(670, (right_x, ry, right_w, 20));
            ry += 24;
            let w671 = measure_text(671, 32).min((right_w - 24).max(140));
            placed.insert(671, (right_x, ry, w671, 22));
            placed.insert(679, (right_x + w671 + 4, ry + 2, 18, 18));
            ry += 26;
            let mut tx = right_x;
            for (cid, tip_id) in [(672, 675), (673, 676), (674, 677)] {
                let cw = measure_text(cid, 32).min((right_w - 26).max(110));
                let gw = cw + 22;
                if tx > right_x && tx + gw > right_x + right_w {
                    tx = right_x;
                    ry += 24;
                }
                placed.insert(cid, (tx, ry, cw, 22));
                placed.insert(tip_id, (tx + cw + 2, ry + 2, 18, 18));
                tx += gw + 10;
            }
            ry += 28;
            if !defender_logs_excluded(
                &s.shared
                    .lock()
                    .unwrap_or_else(|p| p.into_inner())
                    .config
                    .logs_dir,
            ) {
                placed.insert(678, (right_x, ry, right_w, 38));
                ry += 48;
            }
            max_content_y = ly.max(ry);
        }

        // Position clipped child viewport container (`scroll_host`) strictly between
        // the top header divider and bottom footer divider so controls clip pixel-cleanly.
        let content_h = (max_content_y - viewport_top).max(0);
        let max_scroll = if scrollable {
            (content_h - viewport_h).max(0)
        } else {
            0
        };
        s.content_height = max_scroll;
        s.scroll_viewport_h = viewport_h;
        s.scroll_content_h = content_h;
        s.scroll_y = s.scroll_y.clamp(0, max_scroll);
        if !s.scroll_host.is_invalid() {
            let vp_top_px = (viewport_top as f64 * k).round() as i32;
            let vp_bot_px = (viewport_bottom as f64 * k).round() as i32;
            send(s.scroll_host, WM_SETREDRAW, WPARAM(0), LPARAM(0));
            let _ = MoveWindow(
                s.scroll_host,
                0,
                vp_top_px,
                r.right,
                (vp_bot_px - vp_top_px).max(1),
                false,
            );
            let _ = ShowWindow(s.scroll_host, if scrollable { SW_SHOW } else { SW_HIDE });
        }

        let scroll = if scrollable { s.scroll_y } else { 0 };
        let inc_btn_row = 72 + b;
        let inc_w305 = 212.min(inner_w);
        let inc_wrap = incident_action_widths[0]
            + incident_action_widths[1]
            + incident_action_widths[2]
            + gap * 3
            + inc_w305
            > inner_w;
        for &(c, page) in &s.controls {
            let id = GetDlgCtrlID(c) as usize;
            if (10..=13).contains(&id) {
                theme::set_active(c, id - 10 == s.page);
            }
            let (x, y, w, h) = if let Some(&(px, py, pw, ph)) = placed.get(&id) {
                // Coordinates inside `scroll_host` are relative to `viewport_top`.
                (px, py - viewport_top - scroll, pw, ph)
            } else {
                match id {
                    10..=13 => (
                        nav_x[id - 10],
                        margin,
                        nav_widths[id - 10],
                        crate::design::NAV_HEIGHT,
                    ),
                    20..=22 => (
                        action_x[id - 20],
                        margin,
                        action_widths[id - 20],
                        crate::design::NAV_HEIGHT,
                    ),
                    31 => (margin, footer_y, width - 2 * margin, 24),
                    700 => (
                        margin,
                        top_bar_bottom + 16,
                        (width - 2 * margin - 260).max(120),
                        24,
                    ),
                    701 => (width - margin - 246, top_bar_bottom + 12, 124, 28),
                    702 => (width - margin - 114, top_bar_bottom + 12, 114, 28),
                    44 => (
                        margin,
                        (500 + b).min(footer_y - 40).max(viewport_top),
                        inner_w,
                        (height - 586 - b).max(35),
                    ),
                    45 => (margin, 242 + b, inner_w, 102),
                    301 => (margin, inc_btn_row, incident_action_widths[0], 30),
                    302 => (
                        margin + incident_action_widths[0] + gap,
                        inc_btn_row,
                        incident_action_widths[1],
                        30,
                    ),
                    303 => (
                        margin + incident_action_widths[0] + gap + incident_action_widths[1] + gap,
                        inc_btn_row,
                        incident_action_widths[2],
                        30,
                    ),
                    304 => {
                        let left = margin
                            + incident_action_widths[0]
                            + gap
                            + incident_action_widths[1]
                            + gap
                            + incident_action_widths[2]
                            + 14;
                        let max_w = if inc_wrap {
                            (width - margin - left).max(80)
                        } else {
                            (width - margin - inc_w305 - gap - left).max(80)
                        };
                        (left, inc_btn_row + 4, max_w, 24)
                    }
                    305 => {
                        if inc_wrap {
                            (margin, inc_btn_row + 34, inc_w305, 30)
                        } else {
                            (width - margin - inc_w305, inc_btn_row, inc_w305, 30)
                        }
                    }
                    300 => (
                        margin,
                        if inc_wrap { 146 + b } else { 112 + b },
                        (width - 2 * margin - SCROLLBAR_W - 2).max(160),
                        if inc_wrap { 86 } else { 120 },
                    ),
                    400..=409 => legend_geometry(s, id - 400, width, height),
                    _ => (0, 0, 0, 0),
                }
            };

            let _ = MoveWindow(
                c,
                (x as f64 * k) as i32,
                (y as f64 * k) as i32,
                (w as f64 * k) as i32,
                (h as f64 * k) as i32,
                false,
            );
            let visible =
                (page == usize::MAX || page == s.page || (page == 4 && matches!(s.page, 0 | 2)))
                    && !((700..=702).contains(&id) && !banner_visible)
                    && !((400..=409).contains(&id)
                        && ((s.page == 2 && s.mango_view)
                            || (matches!(s.page, 0 | 2)
                                && !s
                                    .shared
                                    .lock()
                                    .unwrap_or_else(|p| p.into_inner())
                                    .config
                                    .monitor_charts
                                    .iter()
                                    .any(|c| c.series().contains(&(id - 400))))))
                    && !(s.page == 2 && id == 304 && s.copied_until.is_none())
                    && !(s.page == 2 && s.card_preview.is_some() && page != usize::MAX);
            let _ = ShowWindow(c, if visible { SW_SHOW } else { SW_HIDE });
        }
        if !s.list_scroll.is_invalid() {
            let show_list_bar = s.page == 2 && s.card_preview.is_none();
            let list_y = if inc_wrap { 146 + b } else { 112 + b };
            let list_h = if inc_wrap { 86 } else { 120 };
            let list_w = (width - 2 * margin - SCROLLBAR_W - 2).max(160);
            let _ = MoveWindow(
                s.list_scroll,
                ((margin + list_w + 2) as f64 * k) as i32,
                (list_y as f64 * k) as i32,
                ((SCROLLBAR_W as f64 * k).round().max(8.0)) as i32,
                (list_h as f64 * k) as i32,
                false,
            );
            let show_thumb = show_list_bar
                && list_thumb_rect(
                    (list_h as f64 * k) as i32,
                    ((SCROLLBAR_W as f64 * k).round().max(8.0)) as i32,
                    s.list,
                )
                .is_some();
            let _ = ShowWindow(s.list_scroll, if show_thumb { SW_SHOW } else { SW_HIDE });
            if show_thumb {
                let _ = InvalidateRect(Some(s.list_scroll), None, false);
            }
        }
        if !s.scroll_host.is_invalid() {
            send(s.scroll_host, WM_SETREDRAW, WPARAM(1), LPARAM(0));
            if scrollable {
                let _ = RedrawWindow(
                    Some(s.scroll_host),
                    None,
                    None,
                    RDW_INVALIDATE | RDW_ERASE | RDW_ALLCHILDREN | RDW_UPDATENOW,
                );
            }
        }
        let _ = RedrawWindow(
            Some(hwnd),
            None,
            None,
            RDW_INVALIDATE | RDW_ALLCHILDREN | RDW_UPDATENOW,
        );
    }
}
unsafe extern "system" fn footer_static_proc(
    hwnd: HWND,
    msg: u32,
    wp: WPARAM,
    lp: LPARAM,
    _uid: usize,
    _data: usize,
) -> LRESULT {
    unsafe {
        match msg {
            WM_ERASEBKGND => LRESULT(1),
            WM_SETTEXT => {
                let res = windows::Win32::UI::Shell::DefSubclassProc(hwnd, msg, wp, lp);
                let _ = InvalidateRect(Some(hwnd), None, false);
                res
            }
            WM_PAINT => {
                let mut ps = PAINTSTRUCT::default();
                let dc = BeginPaint(hwnd, &mut ps);
                let mut r = RECT::default();
                let _ = GetClientRect(hwnd, &mut r);
                let w = r.right.max(1);
                let h = r.bottom.max(1);
                let mem = CreateCompatibleDC(Some(dc));
                let bmp = CreateCompatibleBitmap(dc, w, h);
                let old_bmp = SelectObject(mem, HGDIOBJ(bmp.0));
                let bg = CreateSolidBrush(theme::BACKGROUND);
                FillRect(mem, &r, bg);
                let _ = DeleteObject(HGDIOBJ(bg.0));
                let font = HFONT(send(hwnd, WM_GETFONT, WPARAM(0), LPARAM(0)).0 as *mut _);
                let old_font = if !font.is_invalid() {
                    SelectObject(mem, HGDIOBJ(font.0))
                } else {
                    HGDIOBJ::default()
                };
                SetBkMode(mem, TRANSPARENT);
                SetTextColor(mem, theme::FOREGROUND);
                let mut text = wide(&window_text(hwnd));
                if text.len() > 1 {
                    let text_len = text.len() - 1;
                    let _ = DrawTextW(
                        mem,
                        &mut text[..text_len],
                        &mut r,
                        DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS,
                    );
                }
                if !old_font.is_invalid() {
                    SelectObject(mem, old_font);
                }
                let _ = BitBlt(dc, 0, 0, w, h, Some(mem), 0, 0, SRCCOPY);
                SelectObject(mem, old_bmp);
                let _ = DeleteObject(HGDIOBJ(bmp.0));
                let _ = DeleteDC(mem);
                let _ = EndPaint(hwnd, &ps);
                LRESULT(0)
            }
            WM_NCDESTROY => {
                let _ = windows::Win32::UI::Shell::RemoveWindowSubclass(
                    hwnd,
                    Some(footer_static_proc),
                    31,
                );
                windows::Win32::UI::Shell::DefSubclassProc(hwnd, msg, wp, lp)
            }
            _ => windows::Win32::UI::Shell::DefSubclassProc(hwnd, msg, wp, lp),
        }
    }
}
pub(super) fn set_text(hwnd: HWND, text: &str) {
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
pub(super) fn window_text(hwnd: HWND) -> String {
    unsafe {
        let len = GetWindowTextLengthW(hwnd).max(0) as usize;
        if len == 0 {
            return String::new();
        }
        let mut buf = vec![0u16; len + 1];
        let n = GetWindowTextW(hwnd, &mut buf).max(0) as usize;
        String::from_utf16_lossy(&buf[..n])
    }
}
pub(super) unsafe fn details_text(edit: HWND, text: &str) {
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
unsafe fn details_scrollbar(_edit: HWND) {}

fn defender_logs_excluded(logs_dir: &std::path::Path) -> bool {
    use windows::Win32::System::Registry::{
        HKEY, HKEY_LOCAL_MACHINE, KEY_READ, RegCloseKey, RegEnumValueW, RegOpenKeyExW,
    };
    let logs = logs_dir
        .to_string_lossy()
        .replace('/', "\\")
        .trim_end_matches('\\')
        .to_ascii_lowercase();
    if logs.is_empty() {
        return false;
    }
    unsafe {
        let mut key = HKEY::default();
        let subkey = w!(r"SOFTWARE\Microsoft\Windows Defender\Exclusions\Paths");
        if RegOpenKeyExW(HKEY_LOCAL_MACHINE, subkey, Some(0), KEY_READ, &mut key).is_err() {
            return false;
        }
        let mut found = false;
        let mut index = 0u32;
        let mut name_buf = vec![0u16; 1024];
        loop {
            let mut name_len = name_buf.len() as u32;
            let status = RegEnumValueW(
                key,
                index,
                Some(PWSTR(name_buf.as_mut_ptr())),
                &mut name_len,
                None,
                None,
                None,
                None,
            );
            if status.is_err() {
                break;
            }
            let entry = String::from_utf16_lossy(&name_buf[..name_len as usize])
                .replace('/', "\\")
                .trim_end_matches('\\')
                .to_ascii_lowercase();
            if !entry.is_empty() && (logs == entry || logs.starts_with(&format!("{entry}\\"))) {
                found = true;
                break;
            }
            index += 1;
        }
        let _ = RegCloseKey(key);
        found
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
pub(super) unsafe fn open_details(owner: HWND, s: &mut State) {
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
            let _ = theme::attach_dark_scrollbar(hwnd, edit, true);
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
pub(super) fn budget_text(bytes: u64) -> String {
    let fraction = format!("{:06}", bytes % 1_000_000);
    let fraction = fraction.trim_end_matches('0');
    if fraction.is_empty() {
        (bytes / 1_000_000).to_string()
    } else {
        format!("{}.{fraction}", bytes / 1_000_000)
    }
}
