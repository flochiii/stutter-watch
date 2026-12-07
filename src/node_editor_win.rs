//! Interactive Win32 GDI Node Graph Builder for wiring HUD metrics to HUD graphs.
use crate::{
    collectors::pdh::wide,
    config::{HudGraphConfig, HudGraphStyle, HudMetric},
    dashboard::Dashboard,
    i18n::Text,
    theme::{self, Theme},
};
use anyhow::Result;
use std::sync::{Arc, Mutex};
use windows::{
    Win32::{
        Foundation::*,
        Graphics::Gdi::*,
        System::LibraryLoader::GetModuleHandleW,
        UI::{
            HiDpi::GetDpiForWindow,
            Input::KeyboardAndMouse::{ReleaseCapture, SetCapture},
            WindowsAndMessaging::*,
        },
    },
    core::{PCWSTR, w},
};

const SERIES_COLORS: [COLORREF; 6] = [
    COLORREF(0x002898ff),
    COLORREF(0x00ffad76),
    COLORREF(0x0096dc72),
    COLORREF(0x0048c8ff),
    COLORREF(0x006058ff),
    COLORREF(0x00ebe5e1),
];

struct NodeState {
    shared: Arc<Mutex<Dashboard>>,
    text: Text,
    theme: Theme,
    font: HFONT,
    _fonts: theme::Fonts,
    dpi: i32,
    selected_metric: Option<HudMetric>,
    dragging_metric: Option<HudMetric>,
    drag_pos: POINT,
    metric_rects: Vec<(HudMetric, RECT)>,
    graph_rects: Vec<(usize, RECT, RECT, RECT)>, // (idx, card_rect, style_rect, del_rect)
    chip_rects: Vec<(usize, HudMetric, RECT)>,
    add_rect: RECT,
}

impl Drop for NodeState {
    fn drop(&mut self) {
        unsafe {
            let _ = DeleteObject(HGDIOBJ(self.font.0));
        }
    }
}

pub fn open(owner: HWND, shared: Arc<Mutex<Dashboard>>) -> Result<HWND> {
    unsafe {
        let instance = HINSTANCE(GetModuleHandleW(None)?.0);
        let class = w!("stutter-watch-nodes");
        let _ = RegisterClassW(&WNDCLASSW {
            lpfnWndProc: Some(node_proc),
            hInstance: instance,
            lpszClassName: class,
            hCursor: LoadCursorW(None, IDC_ARROW)?,
            ..Default::default()
        });
        let lang = shared
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .config
            .language
            .clone();
        let dpi = GetDpiForWindow(owner).max(96) as i32;
        let fonts = theme::Fonts::new();
        let font = fonts.font(12, dpi, &lang);
        let text = Text::new(&lang);
        let title = wide(text.get("hud_node_editor"));
        let state = Box::new(NodeState {
            shared,
            text,
            theme: Theme::new(),
            font,
            _fonts: fonts,
            dpi,
            selected_metric: None,
            dragging_metric: None,
            drag_pos: POINT::default(),
            metric_rects: Vec::new(),
            graph_rects: Vec::new(),
            chip_rects: Vec::new(),
            add_rect: RECT::default(),
        });
        let raw = Box::into_raw(state);
        let hwnd = CreateWindowExW(
            WINDOW_EX_STYLE::default(),
            class,
            PCWSTR(title.as_ptr()),
            WS_OVERLAPPEDWINDOW | WS_VISIBLE,
            CW_USEDEFAULT,
            CW_USEDEFAULT,
            760 * dpi / 96,
            540 * dpi / 96,
            Some(owner),
            None,
            Some(instance),
            Some(raw.cast()),
        )?;
        (*raw).theme.titlebar(hwnd);
        theme::window_icon(hwnd);
        let _ = InvalidateRect(Some(hwnd), None, true);
        Ok(hwnd)
    }
}

fn save_graphs(shared: &Arc<Mutex<Dashboard>>, mut f: impl FnMut(&mut Vec<HudGraphConfig>)) {
    let mut d = shared.lock().unwrap_or_else(|p| p.into_inner());
    f(&mut d.config.hud.graphs);
    if !d.config_path.as_os_str().is_empty() {
        let _ = d.config.save(&d.config_path);
    }
}

fn pt_in(r: RECT, x: i32, y: i32) -> bool {
    x >= r.left && x <= r.right && y >= r.top && y <= r.bottom
}

unsafe fn draw_box(dc: HDC, r: RECT, fill: COLORREF, border: COLORREF) {
    unsafe {
        let brush = CreateSolidBrush(fill);
        let _ = FillRect(dc, &r, brush);
        let _ = DeleteObject(HGDIOBJ(brush.0));
        let pen = CreatePen(PS_SOLID, 1, border);
        let old = SelectObject(dc, HGDIOBJ(pen.0));
        let _ = MoveToEx(dc, r.left, r.top, None);
        let _ = LineTo(dc, r.right - 1, r.top);
        let _ = LineTo(dc, r.right - 1, r.bottom - 1);
        let _ = LineTo(dc, r.left, r.bottom - 1);
        let _ = LineTo(dc, r.left, r.top);
        SelectObject(dc, old);
        let _ = DeleteObject(HGDIOBJ(pen.0));
    }
}

unsafe fn draw_label(dc: HDC, x: i32, y: i32, text: &str, col: COLORREF) {
    unsafe {
        SetTextColor(dc, col);
        let w = wide(text);
        let _ = TextOutW(dc, x, y, &w[..w.len().saturating_sub(1)]);
    }
}

unsafe fn paint_nodes(hwnd: HWND, s: &mut NodeState) {
    unsafe {
        let mut ps = PAINTSTRUCT::default();
        let hdc = BeginPaint(hwnd, &mut ps);
        let mut rc = RECT::default();
        let _ = GetClientRect(hwnd, &mut rc);
        let w = rc.right.max(1);
        let h = rc.bottom.max(1);
        let mem = CreateCompatibleDC(Some(hdc));
        let bmp = CreateCompatibleBitmap(hdc, w, h);
        let old_bmp = SelectObject(mem, HGDIOBJ(bmp.0));
        let old_font = SelectObject(mem, HGDIOBJ(s.font.0));
        SetBkMode(mem, TRANSPARENT);

        let bg = CreateSolidBrush(theme::BACKGROUND);
        let _ = FillRect(mem, &rc, bg);
        let _ = DeleteObject(HGDIOBJ(bg.0));

        let k = s.dpi as f64 / 96.0;
        let pad = (14.0 * k) as i32;
        draw_label(mem, pad, pad, s.text.get("hud_node_hint"), theme::MUTED);

        let add_w = (120.0 * k) as i32;
        let add_h = (26.0 * k) as i32;
        s.add_rect = RECT {
            left: w - pad - add_w,
            top: pad - 2,
            right: w - pad,
            bottom: pad - 2 + add_h,
        };
        draw_box(mem, s.add_rect, theme::BUTTON, theme::BLUE);
        draw_label(
            mem,
            s.add_rect.left + (10.0 * k) as i32,
            s.add_rect.top + (5.0 * k) as i32,
            s.text.get("hud_add_graph"),
            theme::FOREGROUND,
        );

        let graphs = s
            .shared
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .config
            .hud
            .graphs
            .clone();

        s.metric_rects.clear();
        s.graph_rects.clear();
        s.chip_rects.clear();

        let left_x = pad;
        let left_w = (190.0 * k) as i32;
        let row_h = (26.0 * k) as i32;
        let top_y = (48.0 * k) as i32;
        for (i, &m) in HudMetric::ALL.iter().enumerate() {
            let r = RECT {
                left: left_x,
                top: top_y + i as i32 * (row_h + (4.0 * k) as i32),
                right: left_x + left_w,
                bottom: top_y + i as i32 * (row_h + (4.0 * k) as i32) + row_h,
            };
            let selected = s.selected_metric == Some(m) || s.dragging_metric == Some(m);
            draw_box(
                mem,
                r,
                if selected {
                    theme::ACTIVE
                } else {
                    theme::FIELD
                },
                if selected {
                    SERIES_COLORS[0]
                } else {
                    theme::BORDER
                },
            );
            draw_label(
                mem,
                r.left + (8.0 * k) as i32,
                r.top + (5.0 * k) as i32,
                s.text.get(m.key()),
                theme::FOREGROUND,
            );
            s.metric_rects.push((m, r));
        }

        let right_x = (w - pad - (260.0 * k) as i32).max(left_x + left_w + (80.0 * k) as i32);
        let right_w = (w - pad - right_x).max(160);
        let mut gy = top_y;
        for (gi, g) in graphs.iter().enumerate() {
            let card_h = (64.0 * k) as i32;
            let card = RECT {
                left: right_x,
                top: gy,
                right: right_x + right_w,
                bottom: gy + card_h,
            };
            draw_box(mem, card, theme::FIELD, theme::BORDER);
            draw_label(
                mem,
                card.left + (8.0 * k) as i32,
                card.top + (6.0 * k) as i32,
                &format!("G{}", gi + 1),
                theme::BLUE,
            );
            let style_r = RECT {
                left: card.left + (44.0 * k) as i32,
                top: card.top + (4.0 * k) as i32,
                right: card.left + (104.0 * k) as i32,
                bottom: card.top + (24.0 * k) as i32,
            };
            let style_s = match g.style {
                HudGraphStyle::Line => "Line",
                HudGraphStyle::Area => "Area",
                HudGraphStyle::Bars => "Bars",
            };
            draw_box(mem, style_r, theme::BUTTON, theme::BORDER);
            draw_label(
                mem,
                style_r.left + (8.0 * k) as i32,
                style_r.top + (2.0 * k) as i32,
                style_s,
                theme::FOREGROUND,
            );
            let del_r = RECT {
                left: card.right - (28.0 * k) as i32,
                top: card.top + (4.0 * k) as i32,
                right: card.right - (6.0 * k) as i32,
                bottom: card.top + (24.0 * k) as i32,
            };
            draw_box(mem, del_r, theme::BUTTON, theme::DANGER);
            draw_label(
                mem,
                del_r.left + (6.0 * k) as i32,
                del_r.top + (2.0 * k) as i32,
                "×",
                theme::DANGER,
            );
            let mut cx = card.left + (8.0 * k) as i32;
            let cy = card.top + (32.0 * k) as i32;
            for &m in &g.metrics {
                let lbl = format!("{} ×", m.short_label());
                let cw = (52.0 * k) as i32;
                let cr = RECT {
                    left: cx,
                    top: cy,
                    right: (cx + cw).min(card.right - 6),
                    bottom: cy + (22.0 * k) as i32,
                };
                draw_box(mem, cr, theme::BUTTON, theme::BORDER);
                draw_label(mem, cr.left + 4, cr.top + 3, &lbl, theme::FOREGROUND);
                s.chip_rects.push((gi, m, cr));
                cx += cw + (4.0 * k) as i32;
                if cx + cw > card.right {
                    break;
                }
            }
            s.graph_rects.push((gi, card, style_r, del_r));
            gy += card_h + (8.0 * k) as i32;
        }

        // Draw bezier wires from metrics to wired graphs.
        for (gi, g) in graphs.iter().enumerate() {
            let Some(&(_, gr, _, _)) = s.graph_rects.iter().find(|x| x.0 == gi) else {
                continue;
            };
            let gx = gr.left;
            let gy_mid = (gr.top + gr.bottom) / 2;
            for (mi, &m) in g.metrics.iter().enumerate() {
                let Some(&(_, mr)) = s.metric_rects.iter().find(|x| x.0 == m) else {
                    continue;
                };
                let mx = mr.right;
                let my_mid = (mr.top + mr.bottom) / 2;
                let mid_x = (mx + gx) / 2;
                let pen = CreatePen(PS_SOLID, 2, SERIES_COLORS[mi % SERIES_COLORS.len()]);
                let old = SelectObject(mem, HGDIOBJ(pen.0));
                let pts = [
                    POINT { x: mx, y: my_mid },
                    POINT {
                        x: mid_x,
                        y: my_mid,
                    },
                    POINT {
                        x: mid_x,
                        y: gy_mid,
                    },
                    POINT { x: gx, y: gy_mid },
                ];
                let _ = PolyBezier(mem, &pts);
                SelectObject(mem, old);
                let _ = DeleteObject(HGDIOBJ(pen.0));
            }
        }
        if let Some(m) = s.dragging_metric
            && let Some(&(_, mr)) = s.metric_rects.iter().find(|x| x.0 == m)
        {
            let mx = mr.right;
            let my = (mr.top + mr.bottom) / 2;
            let mid_x = (mx + s.drag_pos.x) / 2;
            let pen = CreatePen(PS_SOLID, 2, SERIES_COLORS[0]);
            let old = SelectObject(mem, HGDIOBJ(pen.0));
            let pts = [
                POINT { x: mx, y: my },
                POINT { x: mid_x, y: my },
                POINT {
                    x: mid_x,
                    y: s.drag_pos.y,
                },
                s.drag_pos,
            ];
            let _ = PolyBezier(mem, &pts);
            SelectObject(mem, old);
            let _ = DeleteObject(HGDIOBJ(pen.0));
        }

        let _ = BitBlt(hdc, 0, 0, w, h, Some(mem), 0, 0, SRCCOPY);
        SelectObject(mem, old_font);
        SelectObject(mem, old_bmp);
        let _ = DeleteObject(HGDIOBJ(bmp.0));
        let _ = DeleteDC(mem);
        let _ = EndPaint(hwnd, &ps);
    }
}

unsafe extern "system" fn node_proc(hwnd: HWND, message: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    unsafe {
        if message == WM_NCCREATE {
            SetWindowLongPtrW(
                hwnd,
                GWLP_USERDATA,
                (*(lp.0 as *const CREATESTRUCTW)).lpCreateParams as isize,
            );
        }
        let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut NodeState;
        if let Some(s) = ptr.as_mut() {
            match message {
                WM_PAINT => {
                    paint_nodes(hwnd, s);
                    return LRESULT(0);
                }
                WM_LBUTTONDOWN => {
                    let x = (lp.0 & 0xffff) as i16 as i32;
                    let y = ((lp.0 >> 16) & 0xffff) as i16 as i32;
                    if pt_in(s.add_rect, x, y) {
                        save_graphs(&s.shared, |gs| {
                            if gs.len() < 16 {
                                gs.push(HudGraphConfig {
                                    id: format!("g{}", gs.len() + 1),
                                    style: HudGraphStyle::Line,
                                    metrics: Vec::new(),
                                });
                            }
                        });
                        let _ = InvalidateRect(Some(hwnd), None, false);
                        return LRESULT(0);
                    }
                    for &(gi, m, r) in &s.chip_rects {
                        if pt_in(r, x, y) {
                            save_graphs(&s.shared, |gs| {
                                if let Some(g) = gs.get_mut(gi) {
                                    g.metrics.retain(|x| *x != m);
                                }
                            });
                            let _ = InvalidateRect(Some(hwnd), None, false);
                            return LRESULT(0);
                        }
                    }
                    for &(gi, card, style_r, del_r) in &s.graph_rects {
                        if pt_in(del_r, x, y) {
                            save_graphs(&s.shared, |gs| {
                                if gi < gs.len() {
                                    gs.remove(gi);
                                }
                            });
                            let _ = InvalidateRect(Some(hwnd), None, false);
                            return LRESULT(0);
                        }
                        if pt_in(style_r, x, y) {
                            save_graphs(&s.shared, |gs| {
                                if let Some(g) = gs.get_mut(gi) {
                                    g.style = match g.style {
                                        HudGraphStyle::Line => HudGraphStyle::Area,
                                        HudGraphStyle::Area => HudGraphStyle::Bars,
                                        HudGraphStyle::Bars => HudGraphStyle::Line,
                                    };
                                }
                            });
                            let _ = InvalidateRect(Some(hwnd), None, false);
                            return LRESULT(0);
                        }
                        if pt_in(card, x, y)
                            && let Some(m) = s.selected_metric.take()
                        {
                            save_graphs(&s.shared, |gs| {
                                if let Some(g) = gs.get_mut(gi)
                                    && !g.metrics.contains(&m)
                                {
                                    g.metrics.push(m);
                                }
                            });
                            let _ = InvalidateRect(Some(hwnd), None, false);
                            return LRESULT(0);
                        }
                    }
                    for &(m, r) in &s.metric_rects {
                        if pt_in(r, x, y) {
                            s.selected_metric = if s.selected_metric == Some(m) {
                                None
                            } else {
                                Some(m)
                            };
                            s.dragging_metric = Some(m);
                            s.drag_pos = POINT { x, y };
                            let _ = SetCapture(hwnd);
                            let _ = InvalidateRect(Some(hwnd), None, false);
                            return LRESULT(0);
                        }
                    }
                }
                WM_MOUSEMOVE if s.dragging_metric.is_some() => {
                    let x = (lp.0 & 0xffff) as i16 as i32;
                    let y = ((lp.0 >> 16) & 0xffff) as i16 as i32;
                    s.drag_pos = POINT { x, y };
                    let _ = InvalidateRect(Some(hwnd), None, false);
                    return LRESULT(0);
                }
                WM_LBUTTONUP if s.dragging_metric.is_some() => {
                    let x = (lp.0 & 0xffff) as i16 as i32;
                    let y = ((lp.0 >> 16) & 0xffff) as i16 as i32;
                    let _ = ReleaseCapture();
                    if let Some(m) = s.dragging_metric.take() {
                        for &(gi, card, _, _) in &s.graph_rects {
                            if pt_in(card, x, y) {
                                save_graphs(&s.shared, |gs| {
                                    if let Some(g) = gs.get_mut(gi)
                                        && !g.metrics.contains(&m)
                                    {
                                        g.metrics.push(m);
                                    }
                                });
                                s.selected_metric = None;
                                break;
                            }
                        }
                    }
                    let _ = InvalidateRect(Some(hwnd), None, false);
                    return LRESULT(0);
                }
                WM_NCDESTROY => {
                    drop(Box::from_raw(ptr));
                    SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
                    return LRESULT(0);
                }
                _ => {}
            }
        }
        DefWindowProcW(hwnd, message, wp, lp)
    }
}
