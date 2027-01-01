use super::*;

fn is_detail_control(id: i32) -> bool {
    matches!(
        id,
        110..=125 | 131 | 134 | 135 | 139 | 140 | 142 | 160..=171
    )
}
fn extra_details_offset(details_open: bool) -> i32 {
    if details_open { 216 } else { 0 }
}
pub(super) fn right_pane_rect_logical(width: i32, height: i32) -> (i32, i32, i32, i32) {
    (320, 96, (width - 338).max(400), (height - 152).max(160))
}
pub(super) fn graph_rect_logical(
    width: i32,
    details_open: bool,
    scroll_y: i32,
    scroll_pad: i32,
) -> (i32, i32, i32, i32) {
    let extra = extra_details_offset(details_open);
    (
        320,
        96 + extra - scroll_y,
        (width - 338 - scroll_pad).max(400),
        214,
    )
}
pub(super) fn report_rect_logical(
    width: i32,
    height: i32,
    details_open: bool,
    scroll_y: i32,
    rows_count: usize,
    scroll_pad: i32,
) -> (i32, i32, i32, i32) {
    let extra = extra_details_offset(details_open);
    let min_h = (height - 376 - extra).max(140);
    let full_h = (rows_count as i32 * 26 + 24).max(min_h);
    (
        320,
        320 + extra - scroll_y,
        (width - 338 - scroll_pad).max(400),
        full_h,
    )
}
pub(super) fn max_right_scroll(s: &Window, height: i32) -> i32 {
    let extra = extra_details_offset(s.details_open);
    let rows_count = build_report_rows(s).len();
    let report_h = (rows_count as i32 * 26 + 24).max(140);
    let total_h = extra + 224 + report_h;
    let viewport_h = (height - 152).max(160);
    (total_h - viewport_h).max(0)
}
pub(super) fn progress_rect_logical(width: i32, height: i32) -> (i32, i32, i32, i32) {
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
pub(super) unsafe fn layout(hwnd: HWND, s: &mut Window) {
    unsafe {
        let mut rect = RECT::default();
        let _ = GetClientRect(hwnd, &mut rect);
        let k = s.dpi as f64 / 96.0;
        let width = (rect.right as f64 / k) as i32;
        let height = (rect.bottom as f64 / k) as i32;
        let right = (width - 338).max(400);
        let max_s = max_right_scroll(s, height);
        let scroll_pad = if max_s > 0 { 14 } else { 0 };
        let detail_right = (right - scroll_pad).max(400);
        let half = (detail_right - 12) / 2;
        let top_btn = ((right - 20) / 3).max(140);
        let exp_btn = ((right - 24) / 3).max(140);
        let col4_w = ((detail_right - 36) / 4).max(90);

        let load_prof_w = measure_btn(hwnd, s.font, k, 134, 150);
        let save_prof_w = measure_btn(hwnd, s.font, k, 135, 140);
        let save_meta_w = measure_btn(hwnd, s.font, k, 131, 130);
        let apply_src_w = measure_btn(hwnd, s.font, k, 139, 150);
        let analyze_w = measure_btn(hwnd, s.font, k, 130, 140);
        let delete_w = measure_btn(hwnd, s.font, k, 144, 84).min(126);
        s.report_scroll = s.report_scroll.clamp(0, max_s);

        for id in (100..=171).filter(|id| GetDlgItem(Some(hwnd), *id).is_ok()) {
            let control = GetDlgItem(Some(hwnd), id).unwrap();
            let (x, mut y, w, h) = match id {
                // Left column: Search + Captures list
                100 => (18, 18, 284, 28),
                101 => (18, 52, 284 - delete_w - 8, 30),
                144 => (18 + 284 - delete_w, 52, delete_w, 30),
                102 => (18, 92, 284, (height - 190).max(100)),
                145 => (18, height - 90, 284, 30),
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
                122 => (356 + col4_w * 3, 150, detail_right - (36 + col4_w * 3), 20),
                123 => (356 + col4_w * 3, 172, detail_right - (36 + col4_w * 3), 26),
                124 => (320, 204, 140, 20),
                125 => (320, 226, 140, 28),
                134 => (470, 224, load_prof_w, 30),
                135 => (480 + load_prof_w, 224, save_prof_w, 30),
                131 => (
                    490 + load_prof_w + save_prof_w,
                    224,
                    save_meta_w
                        .min((320 + detail_right - (490 + load_prof_w + save_prof_w)).max(110)),
                    30,
                ),
                140 => (320, 266, 200, 26),
                142 => (530, 266, 180, 26),
                139 => (320 + detail_right - apply_src_w, 264, apply_src_w, 30),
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
pub(super) fn scaled_rect(rect: (i32, i32, i32, i32), dpi: i32) -> RECT {
    let k = dpi as f64 / 96.0;
    RECT {
        left: (rect.0 as f64 * k) as i32,
        top: (rect.1 as f64 * k) as i32,
        right: ((rect.0 + rect.2) as f64 * k) as i32,
        bottom: ((rect.1 + rect.3) as f64 * k) as i32,
    }
}
