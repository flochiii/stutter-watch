//! Interactive Win32 GDI Node Graph Builder for wiring HUD metrics to HUD graphs.
use crate::{
    collectors::pdh::wide,
    config::{HudGraphConfig, HudGraphEdit, HudGraphStyle, HudMetric},
    dashboard::Dashboard,
    i18n::Text,
    theme::{self, Theme},
};
use anyhow::Result;
use std::sync::{Arc, Mutex, mpsc::SyncSender};
use windows::{
    Win32::{
        Foundation::*,
        Graphics::Gdi::*,
        System::LibraryLoader::GetModuleHandleW,
        UI::{
            Controls::{SetScrollInfo, WM_MOUSELEAVE},
            HiDpi::GetDpiForWindow,
            Input::KeyboardAndMouse::{
                ReleaseCapture, SetCapture, TME_LEAVE, TRACKMOUSEEVENT, TrackMouseEvent, VK_END,
                VK_HOME, VK_NEXT, VK_PRIOR,
            },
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
    sender: SyncSender<crate::tray::Command>,
    graph_ids: Vec<String>,
    last_graphs: Vec<HudGraphConfig>,
    scroll: i32,
    scroll_to_end: bool,
    scroll_dragging: bool,
    scroll_drag_offset: i32,
    scroll_hover: bool,
    hover_chip_close: Option<(usize, HudMetric)>,
    error: String,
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

pub fn open(
    owner: HWND,
    shared: Arc<Mutex<Dashboard>>,
    sender: SyncSender<crate::tray::Command>,
) -> Result<HWND> {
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
            sender,
            graph_ids: Vec::new(),
            last_graphs: Vec::new(),
            scroll: 0,
            scroll_to_end: false,
            scroll_dragging: false,
            scroll_drag_offset: 0,
            scroll_hover: false,
            hover_chip_close: None,
            error: String::new(),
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
        SetTimer(Some(hwnd), 1, 100, None);
        let _ = InvalidateRect(Some(hwnd), None, true);
        Ok(hwnd)
    }
}

fn submit_edit(s: &mut NodeState, edit: HudGraphEdit) {
    s.error = s
        .sender
        .try_send(crate::tray::Command::EditGraph(edit))
        .err()
        .map(|error| error.to_string())
        .unwrap_or_default();
}

fn scroll_bounds(dpi: i32, height: i32, graph_count: usize) -> (i32, i32, i32) {
    let top = 48 * dpi / 96;
    let extent = ((HudMetric::ALL.len() as i32 * 30).max(graph_count as i32 * 72) + 14) * dpi / 96;
    let page = (height - top).max(1);
    (top, extent, (extent - page).max(0))
}

unsafe fn update_scroll(hwnd: HWND, s: &mut NodeState, graph_count: usize) {
    unsafe {
        let mut client = RECT::default();
        let _ = GetClientRect(hwnd, &mut client);
        let (top, extent, maximum) = scroll_bounds(s.dpi, client.bottom, graph_count);
        if s.scroll_to_end {
            s.scroll = maximum;
            s.scroll_to_end = false;
        }
        s.scroll = s.scroll.clamp(0, maximum);
        let info = SCROLLINFO {
            cbSize: std::mem::size_of::<SCROLLINFO>() as u32,
            fMask: SIF_RANGE | SIF_PAGE | SIF_POS,
            nMin: 0,
            nMax: extent - 1,
            nPage: (client.bottom - top).max(1) as u32,
            nPos: s.scroll,
            ..Default::default()
        };
        SetScrollInfo(hwnd, SB_VERT, &info, false);
    }
}

const NODE_SCROLLBAR_W: i32 = 10;

fn node_thumb_rect(w: i32, h: i32, s: &NodeState, graph_count: usize) -> Option<RECT> {
    let (top, extent, maximum) = scroll_bounds(s.dpi, h, graph_count);
    if maximum <= 0 {
        return None;
    }
    let track_top = top + 4;
    let track_h = (h - track_top - 4).max(20);
    let page = (h - top).max(1);
    let ratio = (page as f64 / extent.max(1) as f64).clamp(0.1, 1.0);
    let thumb_h = ((track_h as f64 * ratio).round() as i32).max(28);
    let travel = (track_h - thumb_h).max(0);
    let frac = (s.scroll as f64 / maximum.max(1) as f64).clamp(0.0, 1.0);
    let y = track_top + (travel as f64 * frac).round() as i32;
    let left = (w - NODE_SCROLLBAR_W).max(0);
    Some(RECT {
        left,
        top: y,
        right: (w - 2).max(left + 4),
        bottom: y + thumb_h,
    })
}

unsafe fn draw_cross(dc: HDC, cx: i32, cy: i32, half: i32, color: COLORREF, width: i32) {
    unsafe {
        let pen = CreatePen(PS_SOLID, width.max(1), color);
        let old = SelectObject(dc, HGDIOBJ(pen.0));
        let _ = MoveToEx(dc, cx - half, cy - half, None);
        let _ = LineTo(dc, cx + half + 1, cy + half + 1);
        let _ = MoveToEx(dc, cx + half, cy - half, None);
        let _ = LineTo(dc, cx - half - 1, cy + half + 1);
        SelectObject(dc, old);
        let _ = DeleteObject(HGDIOBJ(pen.0));
    }
}

unsafe fn draw_chevron(dc: HDC, cx: i32, cy: i32, size: i32, color: COLORREF) {
    unsafe {
        let pen = CreatePen(PS_SOLID, 1, color);
        let old = SelectObject(dc, HGDIOBJ(pen.0));
        let _ = MoveToEx(dc, cx - size, cy - size / 2, None);
        let _ = LineTo(dc, cx, cy + size / 2);
        let _ = LineTo(dc, cx + size + 1, cy - size / 2 - 1);
        SelectObject(dc, old);
        let _ = DeleteObject(HGDIOBJ(pen.0));
    }
}

unsafe fn content_hit(hwnd: HWND, dpi: i32, y: i32) -> bool {
    let mut client = RECT::default();
    unsafe {
        let _ = GetClientRect(hwnd, &mut client);
    }
    y >= 48 * dpi / 96 && y < client.bottom
}

fn pt_in(r: RECT, x: i32, y: i32) -> bool {
    x >= r.left && x <= r.right && y >= r.top && y <= r.bottom
}

unsafe fn draw_box(dc: HDC, r: RECT, fill: COLORREF, border: COLORREF) {
    unsafe {
        let brush = CreateSolidBrush(fill);
        let pen = CreatePen(PS_SOLID, 1, border);
        let old_pen = SelectObject(dc, HGDIOBJ(pen.0));
        let old_brush = SelectObject(dc, HGDIOBJ(brush.0));
        let _ = RoundRect(dc, r.left, r.top, r.right, r.bottom, 6, 6);
        SelectObject(dc, old_brush);
        SelectObject(dc, old_pen);
        let _ = DeleteObject(HGDIOBJ(pen.0));
        let _ = DeleteObject(HGDIOBJ(brush.0));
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
        draw_label(
            mem,
            pad,
            pad,
            if s.error.is_empty() {
                s.text.get("hud_node_hint")
            } else {
                &s.error
            },
            if s.error.is_empty() {
                theme::MUTED
            } else {
                theme::DANGER
            },
        );

        let add_w = (145.0 * k) as i32;
        let add_h = (28.0 * k) as i32;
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

        update_scroll(hwnd, s, graphs.len());
        s.graph_ids = graphs.iter().map(|graph| graph.id.clone()).collect();
        s.last_graphs.clone_from(&graphs);
        s.metric_rects.clear();
        s.graph_rects.clear();
        s.chip_rects.clear();

        let left_x = pad;
        let left_w = (190.0 * k) as i32;
        let row_h = (26.0 * k) as i32;
        let top_y = (48.0 * k) as i32;
        IntersectClipRect(mem, 0, top_y, w, h);
        for (i, &m) in HudMetric::ALL.iter().enumerate() {
            let r = RECT {
                left: left_x,
                top: top_y + i as i32 * (row_h + (4.0 * k) as i32) - s.scroll,
                right: left_x + left_w,
                bottom: top_y + i as i32 * (row_h + (4.0 * k) as i32) + row_h - s.scroll,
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

        let right_pad = if node_thumb_rect(w, h, s, graphs.len()).is_some() {
            NODE_SCROLLBAR_W + 6
        } else {
            0
        };
        let right_x =
            (w - pad - right_pad - (260.0 * k) as i32).max(left_x + left_w + (80.0 * k) as i32);
        let right_w = (w - pad - right_pad - right_x).max(160);
        let mut gy = top_y - s.scroll;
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
                card.left + (10.0 * k) as i32,
                card.top + (6.0 * k) as i32,
                &format!("G{}", gi + 1),
                theme::BLUE,
            );
            let style_r = RECT {
                left: card.left + (42.0 * k) as i32,
                top: card.top + (4.0 * k) as i32,
                right: card.left + (122.0 * k) as i32,
                bottom: card.top + (26.0 * k) as i32,
            };
            let style_s = match g.style {
                HudGraphStyle::Line => "Line",
                HudGraphStyle::Area => "Area",
                HudGraphStyle::Bars => "Bars",
            };
            draw_box(mem, style_r, theme::BUTTON, theme::BORDER);
            let mut st_text = RECT {
                left: style_r.left + (8.0 * k) as i32,
                top: style_r.top,
                right: style_r.right - (18.0 * k) as i32,
                bottom: style_r.bottom,
            };
            let st_w = wide(style_s);
            SetTextColor(mem, theme::FOREGROUND);
            DrawTextW(
                mem,
                &mut st_w[..st_w.len().saturating_sub(1)].to_vec(),
                &mut st_text,
                DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
            );
            draw_chevron(
                mem,
                style_r.right - (11.0 * k) as i32,
                (style_r.top + style_r.bottom) / 2,
                (4.0 * k).round() as i32,
                theme::MUTED,
            );
            let del_sz = (20.0 * k).round() as i32;
            let del_r = RECT {
                left: card.right - (6.0 * k) as i32 - del_sz,
                top: card.top + (5.0 * k) as i32,
                right: card.right - (6.0 * k) as i32,
                bottom: card.top + (5.0 * k) as i32 + del_sz,
            };
            draw_box(mem, del_r, theme::BUTTON, theme::DANGER);
            draw_cross(
                mem,
                (del_r.left + del_r.right) / 2,
                (del_r.top + del_r.bottom) / 2,
                (4.0 * k).round().max(3.0) as i32,
                theme::DANGER,
                (1.5 * k).round().max(1.0) as i32,
            );
            let mut cx = card.left + (10.0 * k) as i32;
            let cy = card.top + (34.0 * k) as i32;
            let chip_h = (22.0 * k).round() as i32;
            for (mi, &m) in g.metrics.iter().enumerate() {
                let name = m.short_label();
                let mut nw = SIZE::default();
                let nw_units = wide(name);
                let _ = GetTextExtentPoint32W(
                    mem,
                    &nw_units[..nw_units.len().saturating_sub(1)],
                    &mut nw,
                );
                let cw = nw.cx + (34.0 * k).round() as i32;
                let cr = RECT {
                    left: cx,
                    top: cy,
                    right: (cx + cw).min(card.right - (6.0 * k) as i32),
                    bottom: cy + chip_h,
                };
                let hovered = s.hover_chip_close == Some((gi, m));
                draw_box(
                    mem,
                    cr,
                    theme::BUTTON,
                    if hovered {
                        theme::DANGER
                    } else {
                        theme::BORDER
                    },
                );
                let dot_r = (3.0 * k).round().max(2.0) as i32;
                let dot_cx = cr.left + (8.0 * k).round() as i32;
                let dot_cy = (cr.top + cr.bottom) / 2;
                let dc_color = SERIES_COLORS[mi % SERIES_COLORS.len()];
                let db = CreateSolidBrush(dc_color);
                let dp = CreatePen(PS_SOLID, 1, dc_color);
                let ob = SelectObject(mem, HGDIOBJ(db.0));
                let op = SelectObject(mem, HGDIOBJ(dp.0));
                let _ = Ellipse(
                    mem,
                    dot_cx - dot_r,
                    dot_cy - dot_r,
                    dot_cx + dot_r,
                    dot_cy + dot_r,
                );
                SelectObject(mem, ob);
                SelectObject(mem, op);
                let _ = DeleteObject(HGDIOBJ(db.0));
                let _ = DeleteObject(HGDIOBJ(dp.0));

                let mut ch_rect = RECT {
                    left: dot_cx + dot_r + (5.0 * k).round() as i32,
                    top: cr.top,
                    right: cr.right - (16.0 * k).round() as i32,
                    bottom: cr.bottom,
                };
                SetTextColor(mem, theme::FOREGROUND);
                DrawTextW(
                    mem,
                    &mut nw_units[..nw_units.len().saturating_sub(1)].to_vec(),
                    &mut ch_rect,
                    DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
                );
                draw_cross(
                    mem,
                    cr.right - (9.0 * k).round() as i32,
                    dot_cy,
                    (3.0 * k).round().max(2.0) as i32,
                    if hovered { theme::DANGER } else { theme::MUTED },
                    1,
                );
                s.chip_rects.push((gi, m, cr));
                cx += cw + (5.0 * k) as i32;
                if cx + (40.0 * k) as i32 > card.right {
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
        if let Some(thumb) = node_thumb_rect(w, h, s, graphs.len()) {
            let track = RECT {
                left: w - NODE_SCROLLBAR_W - 1,
                top: top_y + 2,
                right: w - 1,
                bottom: h - 2,
            };
            let tb = CreateSolidBrush(theme::FIELD);
            FillRect(mem, &track, tb);
            let _ = DeleteObject(HGDIOBJ(tb.0));
            let col = if s.scroll_dragging || s.scroll_hover {
                theme::BLUE
            } else {
                theme::BORDER
            };
            let brush = CreateSolidBrush(col);
            let pen = CreatePen(PS_SOLID, 1, col);
            let ob = SelectObject(mem, HGDIOBJ(brush.0));
            let op = SelectObject(mem, HGDIOBJ(pen.0));
            let _ = RoundRect(mem, thumb.left, thumb.top, thumb.right, thumb.bottom, 6, 6);
            SelectObject(mem, ob);
            SelectObject(mem, op);
            let _ = DeleteObject(HGDIOBJ(brush.0));
            let _ = DeleteObject(HGDIOBJ(pen.0));
        }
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
                WM_GETMINMAXINFO => {
                    let limits = &mut *(lp.0 as *mut MINMAXINFO);
                    limits.ptMinTrackSize = POINT {
                        x: 520 * s.dpi / 96,
                        y: 260 * s.dpi / 96,
                    };
                    return LRESULT(0);
                }
                WM_TIMER => {
                    let count = {
                        let d = s.shared.lock().unwrap_or_else(|p| p.into_inner());
                        (d.config.hud.graphs != s.last_graphs).then_some(d.config.hud.graphs.len())
                    };
                    if let Some(count) = count {
                        update_scroll(hwnd, s, count);
                        let _ = InvalidateRect(Some(hwnd), None, false);
                    }
                    return LRESULT(0);
                }
                WM_SIZE => {
                    update_scroll(hwnd, s, s.graph_ids.len());
                    let _ = InvalidateRect(Some(hwnd), None, false);
                    return LRESULT(0);
                }
                WM_VSCROLL | WM_MOUSEWHEEL | WM_KEYDOWN => {
                    let mut client = RECT::default();
                    let _ = GetClientRect(hwnd, &mut client);
                    let (_, _, maximum) = scroll_bounds(s.dpi, client.bottom, s.graph_ids.len());
                    let line = 30 * s.dpi / 96;
                    let page = (client.bottom - 48 * s.dpi / 96).max(line);
                    if message == WM_MOUSEWHEEL {
                        s.scroll -= ((wp.0 >> 16) as u16 as i16 as i32) * line * 3 / 120;
                    } else if message == WM_KEYDOWN {
                        match wp.0 as u16 {
                            key if key == VK_HOME.0 => s.scroll = 0,
                            key if key == VK_END.0 => s.scroll = maximum,
                            key if key == VK_PRIOR.0 => s.scroll -= page,
                            key if key == VK_NEXT.0 => s.scroll += page,
                            _ => return DefWindowProcW(hwnd, message, wp, lp),
                        }
                    } else {
                        match wp.0 as u32 & 0xffff {
                            value if value == SB_LINEUP.0 as u32 => s.scroll -= line,
                            value if value == SB_LINEDOWN.0 as u32 => s.scroll += line,
                            value if value == SB_PAGEUP.0 as u32 => s.scroll -= page,
                            value if value == SB_PAGEDOWN.0 as u32 => s.scroll += page,
                            value if value == SB_TOP.0 as u32 => s.scroll = 0,
                            value if value == SB_BOTTOM.0 as u32 => s.scroll = maximum,
                            value
                                if value == SB_THUMBTRACK.0 as u32
                                    || value == SB_THUMBPOSITION.0 as u32 =>
                            {
                                let mut info = SCROLLINFO {
                                    cbSize: std::mem::size_of::<SCROLLINFO>() as u32,
                                    fMask: SIF_TRACKPOS,
                                    ..Default::default()
                                };
                                let _ = GetScrollInfo(hwnd, SB_VERT, &mut info);
                                s.scroll = info.nTrackPos;
                            }
                            _ => (),
                        }
                    }
                    s.scroll = s.scroll.clamp(0, maximum);
                    update_scroll(hwnd, s, s.graph_ids.len());
                    let _ = InvalidateRect(Some(hwnd), None, false);
                    return LRESULT(0);
                }
                WM_PAINT => {
                    paint_nodes(hwnd, s);
                    return LRESULT(0);
                }
                WM_LBUTTONDOWN => {
                    let x = (lp.0 & 0xffff) as i16 as i32;
                    let y = ((lp.0 >> 16) & 0xffff) as i16 as i32;
                    if pt_in(s.add_rect, x, y) {
                        s.scroll_to_end = true;
                        submit_edit(s, HudGraphEdit::Add);
                        let _ = InvalidateRect(Some(hwnd), None, false);
                        return LRESULT(0);
                    }
                    let mut client = RECT::default();
                    let _ = GetClientRect(hwnd, &mut client);
                    if let Some(thumb) =
                        node_thumb_rect(client.right, client.bottom, s, s.graph_ids.len())
                        && x >= client.right - NODE_SCROLLBAR_W - 4
                    {
                        let (top, _, maximum) =
                            scroll_bounds(s.dpi, client.bottom, s.graph_ids.len());
                        if y >= thumb.top && y <= thumb.bottom {
                            s.scroll_dragging = true;
                            s.scroll_drag_offset = y - thumb.top;
                            SetCapture(hwnd);
                        } else {
                            let thumb_h = thumb.bottom - thumb.top;
                            let track_h = (client.bottom - top - 8).max(20);
                            let travel = (track_h - thumb_h).max(1);
                            let target_y = (y - top - 4 - thumb_h / 2).clamp(0, travel);
                            s.scroll =
                                ((target_y as f64 / travel as f64) * maximum as f64).round() as i32;
                            update_scroll(hwnd, s, s.graph_ids.len());
                        }
                        let _ = InvalidateRect(Some(hwnd), None, false);
                        return LRESULT(0);
                    }
                    if !content_hit(hwnd, s.dpi, y) {
                        return LRESULT(0);
                    }
                    for (gi, m, r) in s.chip_rects.clone() {
                        if pt_in(r, x, y) {
                            if let Some(id) = s.graph_ids.get(gi).cloned() {
                                submit_edit(s, HudGraphEdit::RemoveMetric(id, m));
                            }
                            let _ = InvalidateRect(Some(hwnd), None, false);
                            return LRESULT(0);
                        }
                    }
                    for (gi, card, style_r, del_r) in s.graph_rects.clone() {
                        if pt_in(del_r, x, y) {
                            if let Some(id) = s.graph_ids.get(gi).cloned() {
                                submit_edit(s, HudGraphEdit::Remove(id));
                            }
                            let _ = InvalidateRect(Some(hwnd), None, false);
                            return LRESULT(0);
                        }
                        if pt_in(style_r, x, y) {
                            if let Some(id) = s.graph_ids.get(gi).cloned() {
                                submit_edit(s, HudGraphEdit::CycleStyle(id));
                            }
                            let _ = InvalidateRect(Some(hwnd), None, false);
                            return LRESULT(0);
                        }
                        if pt_in(card, x, y)
                            && let Some(m) = s.selected_metric.take()
                        {
                            if let Some(id) = s.graph_ids.get(gi).cloned() {
                                submit_edit(s, HudGraphEdit::AddMetric(id, m));
                            }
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
                WM_MOUSEMOVE => {
                    let x = (lp.0 & 0xffff) as i16 as i32;
                    let y = ((lp.0 >> 16) & 0xffff) as i16 as i32;
                    if s.scroll_dragging {
                        let mut client = RECT::default();
                        let _ = GetClientRect(hwnd, &mut client);
                        if let Some(thumb) =
                            node_thumb_rect(client.right, client.bottom, s, s.graph_ids.len())
                        {
                            let (top, _, maximum) =
                                scroll_bounds(s.dpi, client.bottom, s.graph_ids.len());
                            let thumb_h = thumb.bottom - thumb.top;
                            let track_h = (client.bottom - top - 8).max(20);
                            let travel = (track_h - thumb_h).max(1);
                            let target_y = (y - top - 4 - s.scroll_drag_offset).clamp(0, travel);
                            let next =
                                ((target_y as f64 / travel as f64) * maximum as f64).round() as i32;
                            if next != s.scroll {
                                s.scroll = next;
                                update_scroll(hwnd, s, s.graph_ids.len());
                                let _ = InvalidateRect(Some(hwnd), None, false);
                            }
                        }
                        return LRESULT(0);
                    }
                    if s.dragging_metric.is_some() {
                        s.drag_pos = POINT { x, y };
                        let _ = InvalidateRect(Some(hwnd), None, false);
                        return LRESULT(0);
                    }
                    let mut client = RECT::default();
                    let _ = GetClientRect(hwnd, &mut client);
                    let sb_hover =
                        node_thumb_rect(client.right, client.bottom, s, s.graph_ids.len())
                            .is_some_and(|t| {
                                x >= client.right - NODE_SCROLLBAR_W - 4
                                    && y >= t.top
                                    && y <= t.bottom
                            });
                    let chip_hover = s
                        .chip_rects
                        .iter()
                        .find(|(_, _, r)| pt_in(*r, x, y))
                        .map(|(gi, m, _)| (*gi, *m));
                    if sb_hover != s.scroll_hover || chip_hover != s.hover_chip_close {
                        s.scroll_hover = sb_hover;
                        s.hover_chip_close = chip_hover;
                        let mut tracking = TRACKMOUSEEVENT {
                            cbSize: std::mem::size_of::<TRACKMOUSEEVENT>() as u32,
                            dwFlags: TME_LEAVE,
                            hwndTrack: hwnd,
                            ..Default::default()
                        };
                        let _ = TrackMouseEvent(&mut tracking);
                        let _ = InvalidateRect(Some(hwnd), None, false);
                    }
                }
                WM_MOUSELEAVE => {
                    if s.scroll_hover || s.hover_chip_close.is_some() {
                        s.scroll_hover = false;
                        s.hover_chip_close = None;
                        let _ = InvalidateRect(Some(hwnd), None, false);
                    }
                }
                WM_LBUTTONUP if s.scroll_dragging => {
                    s.scroll_dragging = false;
                    let _ = ReleaseCapture();
                    let _ = InvalidateRect(Some(hwnd), None, false);
                    return LRESULT(0);
                }
                WM_LBUTTONUP if s.dragging_metric.is_some() => {
                    let x = (lp.0 & 0xffff) as i16 as i32;
                    let y = ((lp.0 >> 16) & 0xffff) as i16 as i32;
                    let _ = ReleaseCapture();
                    if let Some(m) = s.dragging_metric.take() {
                        for (gi, card, _, _) in s.graph_rects.clone() {
                            if content_hit(hwnd, s.dpi, y) && pt_in(card, x, y) {
                                if let Some(id) = s.graph_ids.get(gi).cloned() {
                                    submit_edit(s, HudGraphEdit::AddMetric(id, m));
                                }
                                s.selected_metric = None;
                                break;
                            }
                        }
                    }
                    let _ = InvalidateRect(Some(hwnd), None, false);
                    return LRESULT(0);
                }
                WM_NCDESTROY => {
                    let _ = KillTimer(Some(hwnd), 1);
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

#[cfg(test)]
mod tests {
    use super::*;
    use windows::Win32::Graphics::Gdi::UpdateWindow;

    #[test]
    fn sixteen_graphs_are_reachable_with_native_scrollbar_and_keyboard() {
        let mut config = crate::config::Config::default();
        config.hud.graphs = (0..16)
            .map(|index| HudGraphConfig {
                id: format!("g{index}"),
                style: HudGraphStyle::Line,
                metrics: vec![HudMetric::Fps],
            })
            .collect();
        let shared = Arc::new(Mutex::new(Dashboard::new(&config)));
        let (sender, _receiver) = std::sync::mpsc::sync_channel(64);
        let hwnd = open(HWND::default(), shared, sender).unwrap();
        struct Guard(HWND);
        impl Drop for Guard {
            fn drop(&mut self) {
                unsafe {
                    let _ = DestroyWindow(self.0);
                }
            }
        }
        let _guard = Guard(hwnd);
        unsafe {
            let _ = UpdateWindow(hwnd);
            SendMessageW(
                hwnd,
                WM_VSCROLL,
                Some(WPARAM(SB_BOTTOM.0 as usize)),
                Some(LPARAM(0)),
            );
            let _ = UpdateWindow(hwnd);
            let state = &*(GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *const NodeState);
            let mut client = RECT::default();
            GetClientRect(hwnd, &mut client).unwrap();
            let (top, _, maximum) = scroll_bounds(state.dpi, client.bottom, 16);
            assert_eq!(state.scroll, maximum);
            let last = state.graph_rects.last().unwrap().1;
            assert!(last.bottom <= client.bottom && last.bottom > top);
            SendMessageW(
                hwnd,
                WM_KEYDOWN,
                Some(WPARAM(VK_HOME.0 as usize)),
                Some(LPARAM(0)),
            );
            let _ = UpdateWindow(hwnd);
            let state = &*(GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *const NodeState);
            assert_eq!(state.scroll, 0);
            assert_eq!(state.graph_rects[0].1.top, top);
        }
    }
}
