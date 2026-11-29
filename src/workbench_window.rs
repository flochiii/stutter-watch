//! Native analysis workspace; uses the same background state as the Linux desktop.
use super::*;
use stutter_watch::workbench::Workbench;

struct Window {
    work: Workbench,
    shared: Arc<Mutex<Dashboard>>,
    sender: SyncSender<Command>,
    text: Text,
    theme: Theme,
    fonts: theme::Fonts,
    font: HFONT,
    list: HWND,
    report: HWND,
    status: HWND,
    dpi: i32,
    details_open: bool,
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
            text: Text::new(&config.language),
            theme: Theme::new(),
            fonts,
            font,
            list: HWND::default(),
            report: HWND::default(),
            status: HWND::default(),
            dpi: 96,
            details_open: false,
        });
        let title = wide(&format!(
            "{} — {}",
            crate::branding::NAME,
            state.text.get("analysis_workspace")
        ));
        // WM_NCCREATE transfers ownership. If creation fails before that message,
        // Creation drops the box; after it, WM_NCDESTROY owns the only drop.
        let mut creation = Creation { state: Some(state) };
        let hwnd = CreateWindowExW(
            WS_EX_APPWINDOW,
            class,
            PCWSTR(title.as_ptr()),
            WS_OVERLAPPEDWINDOW | WS_CLIPCHILDREN,
            CW_USEDEFAULT,
            CW_USEDEFAULT,
            1280,
            900,
            Some(owner),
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
        let _ = SetTimer(Some(hwnd), 1, 150, None);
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
    s: &mut Window,
    id: usize,
    class: PCWSTR,
    key: &str,
    style: WINDOW_STYLE,
) -> HWND {
    unsafe {
        let caption = if key.is_empty() { "" } else { s.text.get(key) };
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
        send(control, WM_SETFONT, WPARAM(s.font.0 as usize), LPARAM(0));
        if class == w!("BUTTON") {
            s.theme.attach(
                control,
                if style.0 & 15 == BS_AUTOCHECKBOX as u32 {
                    Kind::Checkbox
                } else {
                    Kind::Button
                },
                s.font,
            );
        }
        control
    }
}
unsafe fn setup(hwnd: HWND, s: &mut Window, c: &Config) {
    unsafe {
        add(
            hwnd,
            s,
            100,
            w!("EDIT"),
            "",
            WS_BORDER | WINDOW_STYLE(ES_AUTOHSCROLL as u32),
        );
        add(
            hwnd,
            s,
            101,
            w!("BUTTON"),
            "analysis_search",
            WINDOW_STYLE(0),
        );
        s.list = add(
            hwnd,
            s,
            102,
            w!("LISTBOX"),
            "",
            WS_BORDER | WS_VSCROLL | WINDOW_STYLE((LBS_NOTIFY | LBS_NOINTEGRALHEIGHT) as u32),
        );
        for (id, key) in [
            (110, "analysis_name"),
            (112, "analysis_target"),
            (114, "analysis_notes"),
            (116, "analysis_scene"),
            (118, "analysis_range_start"),
            (120, "analysis_range_end"),
            (122, "analysis_fps"),
            (124, "analysis_profile"),
        ] {
            add(hwnd, s, id, w!("STATIC"), key, WINDOW_STYLE(0));
            let edit = add(
                hwnd,
                s,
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
        for (id, key) in [
            (160, "analysis_hardware"),
            (162, "analysis_os"),
            (164, "analysis_driver"),
            (166, "analysis_power_mode"),
            (168, "analysis_process_id"),
            (170, "analysis_stream_id"),
        ] {
            add(hwnd, s, id, w!("STATIC"), key, WINDOW_STYLE(0));
            add(
                hwnd,
                s,
                id + 1,
                w!("EDIT"),
                "",
                WS_BORDER | WINDOW_STYLE(ES_AUTOHSCROLL as u32),
            );
        }
        add(
            hwnd,
            s,
            127,
            w!("STATIC"),
            "analysis_region",
            WINDOW_STYLE(0),
        );
        add(
            hwnd,
            s,
            126,
            w!("COMBOBOX"),
            "",
            WS_VSCROLL | WINDOW_STYLE((CBS_DROPDOWNLIST | CBS_HASSTRINGS) as u32),
        );
        add(
            hwnd,
            s,
            143,
            w!("BUTTON"),
            "analysis_details",
            WINDOW_STYLE(0),
        );
        for (id, key) in [
            (130, "analysis_run"),
            (131, "analysis_save"),
            (132, "analysis_baseline"),
            (133, "analysis_compare"),
            (134, "analysis_load_profile"),
            (135, "analysis_save_profile"),
            (136, "analysis_export_json"),
            (137, "analysis_export_md"),
            (138, "analysis_export_png"),
            (139, "analysis_apply_sources"),
        ] {
            add(hwnd, s, id, w!("BUTTON"), key, WINDOW_STYLE(0));
        }
        for (i, key) in [
            "analysis_hard_faults",
            "analysis_task_delays",
            "analysis_sensors",
        ]
        .iter()
        .enumerate()
        {
            let check = add(
                hwnd,
                s,
                140 + i,
                w!("BUTTON"),
                key,
                WINDOW_STYLE(BS_AUTOCHECKBOX as u32),
            );
            send(
                check,
                BM_SETCHECK,
                WPARAM(usize::from(
                    [
                        c.diagnostics.hard_faults,
                        c.diagnostics.task_delays,
                        c.diagnostics.sensors,
                    ][i],
                )),
                LPARAM(0),
            );
        }
        s.report = add(
            hwnd,
            s,
            150,
            w!("EDIT"),
            "",
            WS_BORDER
                | WS_VSCROLL
                | WINDOW_STYLE((ES_MULTILINE | ES_READONLY | ES_AUTOVSCROLL) as u32),
        );
        s.status = add(hwnd, s, 151, w!("STATIC"), "analysis_hint", WINDOW_STYLE(0));
    }
}
unsafe fn layout(hwnd: HWND, s: &mut Window) {
    unsafe {
        let mut rect = RECT::default();
        let _ = GetClientRect(hwnd, &mut rect);
        let k = s.dpi as f64 / 96.0;
        let width = (rect.right as f64 / k) as i32;
        let height = (rect.bottom as f64 / k) as i32;
        let right = (width - 306).max(400);
        let half = (right - 12) / 2;
        for id in (100..=171).filter(|id| GetDlgItem(Some(hwnd), *id).is_ok()) {
            let control = GetDlgItem(Some(hwnd), id).unwrap();
            let (x, mut y, w, h) = match id {
                100 => (18, 18, 246, 28),
                101 => (18, 54, 246, 30),
                102 => (18, 96, 246, (height - 154).max(100)),
                110 => (288, 18, half, 22),
                111 => (288, 42, half, 28),
                112 => (300 + half, 18, half, 22),
                113 => (300 + half, 42, half, 28),
                114 => (288, 80, right, 22),
                115 => (288, 104, right, 28),
                160 => (288, 140, half, 22),
                161 => (288, 164, half, 28),
                162 => (300 + half, 140, half, 22),
                163 => (300 + half, 164, half, 28),
                164 => (288, 198, half, 22),
                165 => (288, 222, half, 28),
                166 => (300 + half, 198, half, 22),
                167 => (300 + half, 222, half, 28),
                116 => (288, 256, 180, 22),
                117 => (288, 280, 180, 28),
                118 => (480, 256, 125, 22),
                119 => (480, 280, 125, 28),
                120 => (617, 256, 125, 22),
                121 => (617, 280, 125, 28),
                122 => (754, 256, 110, 22),
                123 => (754, 280, 110, 28),
                127 => (876, 256, (width - 894).max(100), 22),
                126 => (876, 280, (width - 894).max(100), 200),
                124 => (288, 314, 180, 22),
                125 => (288, 338, 180, 28),
                134 => (480, 338, 150, 30),
                135 => (642, 338, 150, 30),
                143 => (804, 338, (width - 822).max(100), 30),
                168 => (288, 374, 180, 22),
                169 => (288, 398, 180, 28),
                170 => (480, 374, right - 192, 22),
                171 => (480, 398, right - 192, 28),
                140..=142 => (288 + (id - 140) * 200, 438, 195, 26),
                139 => (900, 436, (width - 918).max(100), 30),
                130..=133 => (288 + (id - 130) * 166, 478, 158, 32),
                136..=138 => (288 + (id - 136) * 166, 520, 158, 32),
                150 => (
                    288,
                    708,
                    right,
                    (height - if s.details_open { 766 } else { 592 }).max(80),
                ),
                151 => (18, height - 42, width - 36, 28),
                _ => continue,
            };
            if !s.details_open && !(160..=171).contains(&id) {
                if y >= 374 && id != 151 {
                    y -= 174;
                } else if y >= 256 && id != 151 {
                    y -= 116;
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
            if (160..=171).contains(&id) {
                let _ = ShowWindow(control, if s.details_open { SW_SHOW } else { SW_HIDE });
            }
        }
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
        s.work.driver = get(165);
        s.work.power_mode = get(167);
        s.work.process_id = get(169);
        s.work.stream_id = get(171);
    }
}
unsafe fn update(hwnd: HWND, s: &mut Window) {
    unsafe {
        send(s.list, LB_RESETCONTENT, WPARAM(0), LPARAM(0));
        for (index, capture) in s.work.captures.iter().enumerate() {
            let name = capture["metadata"]["name"]
                .as_str()
                .filter(|v| !v.is_empty())
                .unwrap_or_else(|| capture["id"].as_str().unwrap_or("Capture"));
            let label = format!(
                "{}{}",
                if s.work.baseline.as_deref() == capture["id"].as_str() {
                    "● "
                } else {
                    ""
                },
                name
            );
            send(
                s.list,
                LB_ADDSTRING,
                WPARAM(0),
                LPARAM(wide(&label).as_ptr() as isize),
            );
            if s.work.selected.as_deref() == capture["id"].as_str() {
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
        ] {
            if let Ok(control) = GetDlgItem(Some(hwnd), id) {
                set_text(control, value);
            }
        }
        for (id, value) in [
            (161, &s.work.hardware),
            (163, &s.work.os),
            (165, &s.work.driver),
            (167, &s.work.power_mode),
            (169, &s.work.process_id),
            (171, &s.work.stream_id),
        ] {
            if let Ok(control) = GetDlgItem(Some(hwnd), id) {
                set_text(control, value);
            }
        }
        if let Ok(combo) = GetDlgItem(Some(hwnd), 126) {
            send(combo, CB_RESETCONTENT, WPARAM(0), LPARAM(0));
            send(
                combo,
                CB_ADDSTRING,
                WPARAM(0),
                LPARAM(wide(s.text.get("analysis_whole_capture")).as_ptr() as isize),
            );
            let range = s
                .work
                .start
                .parse::<f64>()
                .ok()
                .zip(s.work.end.parse::<f64>().ok());
            let mut selected = 0;
            for (index, region) in s.work.regions.iter().enumerate() {
                send(
                    combo,
                    CB_ADDSTRING,
                    WPARAM(0),
                    LPARAM(wide(region["name"].as_str().unwrap_or_default()).as_ptr() as isize),
                );
                if range.is_some_and(|(start, end)| {
                    region["start_ms"].as_f64() == Some(start)
                        && region["end_ms"].as_f64() == Some(end)
                }) {
                    selected = index + 1;
                }
            }
            if selected == 0 && (!s.work.start.trim().is_empty() || !s.work.end.trim().is_empty()) {
                selected = s.work.regions.len() + 1;
                send(
                    combo,
                    CB_ADDSTRING,
                    WPARAM(0),
                    LPARAM(wide(s.text.get("analysis_custom_range")).as_ptr() as isize),
                );
            }
            send(combo, CB_SETCURSEL, WPARAM(selected), LPARAM(0));
        }
        set_text(s.report, &s.work.report.replace('\n', "\r\n"));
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
            135, 136, 137, 138, 139, 140, 141, 142, 143, 161, 163, 165, 167, 169, 171,
        ] {
            if let Ok(control) = GetDlgItem(Some(hwnd), id) {
                let has_selection = s.work.selected.is_some();
                let ready = !s.work.busy()
                    && match id {
                        130..=133 => has_selection,
                        136..=138 => has_selection && !s.work.report.is_empty(),
                        _ => true,
                    };
                let _ = EnableWindow(control, ready);
            }
        }
        let _ = InvalidateRect(Some(hwnd), None, true);
    }
}
unsafe fn paint_graph(hwnd: HWND, s: &Window) {
    unsafe {
        let mut ps = PAINTSTRUCT::default();
        let dc = BeginPaint(hwnd, &mut ps);
        let mut rect = RECT::default();
        let _ = GetClientRect(hwnd, &mut rect);
        FillRect(dc, &rect, s.theme.background);
        let offset = if s.details_open { 0.0 } else { 174.0 };
        let k = s.dpi as f64 / 96.0;
        let left = (300.0 * k) as i32;
        let right = rect.right - (30.0 * k) as i32;
        let top = ((600.0 - offset) * k) as i32;
        let bottom = ((686.0 - offset) * k) as i32;
        SetTextColor(dc, theme::MUTED);
        SetBkMode(dc, TRANSPARENT);
        let old_font = SelectObject(dc, HGDIOBJ(s.font.0));
        draw_text(
            dc,
            left,
            ((576.0 - offset) * k) as i32,
            s.text.get("analysis_graph"),
        );
        let curves = stutter_watch::analysis_card::curves(&s.work.result);
        let max_x = curves.iter().flatten().map(|p| p.0).fold(1.0, f64::max);
        let max_y = curves.iter().flatten().map(|p| p.1).fold(1.0, f64::max);
        for (index, points) in curves.iter().enumerate() {
            let pen = CreatePen(
                PS_SOLID,
                2,
                if index == 0 {
                    theme::BLUE
                } else {
                    theme::AMBER
                },
            );
            let old = SelectObject(dc, HGDIOBJ(pen.0));
            let mut has_previous = false;
            for &(time, value, gap) in points {
                let x = left + (time / max_x * (right - left) as f64) as i32;
                let y = bottom - (value / max_y * (bottom - top) as f64) as i32;
                if has_previous && !gap {
                    let _ = LineTo(dc, x, y);
                } else {
                    let _ = MoveToEx(dc, x, y, None);
                }
                has_previous = true;
            }
            SelectObject(dc, old);
            let _ = DeleteObject(HGDIOBJ(pen.0));
        }
        draw_text(dc, left, top, &format!("{max_y:.1} ms"));
        draw_text(
            dc,
            right - (90.0 * k) as i32,
            bottom,
            &format!("{max_x:.1} s"),
        );
        SelectObject(dc, old_font);
        let _ = EndPaint(hwnd, &ps);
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
                info.ptMinTrackSize.x = 1120 * s.dpi / 96;
                info.ptMinTrackSize.y = if s.details_open { 940 } else { 760 } * s.dpi / 96;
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
                    update(hwnd, s);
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
            WM_ERASEBKGND => return LRESULT(1),
            WM_PAINT => {
                paint_graph(hwnd, s);
                return LRESULT(0);
            }
            WM_COMMAND => {
                let id = wp.0 & 0xffff;
                let code = (wp.0 >> 16) & 0xffff;
                if !(id == 102 && code == LBN_SELCHANGE as usize
                    || id == 126 && code == CBN_SELCHANGE as usize
                    || (id == 101 || (130..=143).contains(&id)) && code == BN_CLICKED as usize)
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
                match id {
                    143 => {
                        s.details_open = !s.details_open;
                        if s.details_open {
                            let mut r = RECT::default();
                            let _ = GetWindowRect(hwnd, &mut r);
                            let _ = SetWindowPos(
                                hwnd,
                                None,
                                0,
                                0,
                                r.right - r.left,
                                (1000 * s.dpi / 96).max(r.bottom - r.top),
                                SWP_NOMOVE | SWP_NOZORDER,
                            );
                        }
                        layout(hwnd, s);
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
                        updated.diagnostics.task_delays = checked(141);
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
                    136..=138 if !s.work.report.is_empty() => s.work.action(
                        config.logs_dir,
                        match id {
                            136 => "export_json",
                            137 => "export_md",
                            _ => "export_png",
                        },
                    ),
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
                if let Ok(owner) = GetWindow(hwnd, GW_OWNER) {
                    let _ = PostMessageW(
                        Some(owner),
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
