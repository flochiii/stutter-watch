use super::*;

pub(super) unsafe fn invalidate_painted_regions(hwnd: HWND, s: &Window) {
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
pub(super) unsafe fn paint_window(hwnd: HWND, s: &Window) {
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
        let max_s = max_right_scroll(s, height);
        let scroll_y = s.report_scroll.clamp(0, max_s);
        let scroll_pad = if max_s > 0 { 14 } else { 0 };
        let vp = scaled_rect(right_pane_rect_logical(width, height), s.dpi);
        let pane_clip = SaveDC(mem);
        let _ = IntersectClipRect(mem, vp.left, vp.top, vp.right, vp.bottom);

        // Draw 2x2 Grid of 4 Charts
        let g = scaled_rect(
            graph_rect_logical(width, s.details_open, scroll_y, scroll_pad),
            s.dpi,
        );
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
            report_rect_logical(
                width,
                height,
                s.details_open,
                scroll_y,
                rows.len(),
                scroll_pad,
            ),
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
        paint_right_scrollbar(mem, s, width, height);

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

pub(super) fn right_pane_thumb_rect(
    s: &Window,
    width: i32,
    height: i32,
) -> Option<(RECT, i32, i32, i32)> {
    let max_s = max_right_scroll(s, height);
    if max_s <= 0 {
        return None;
    }
    let vp = scaled_rect(right_pane_rect_logical(width, height), s.dpi);
    let k = s.dpi as f64 / 96.0;
    let bar_w = (10.0 * k).round().max(8.0) as i32;
    let track_top = vp.top + 4;
    let track_h = (vp.bottom - vp.top - 8).max(24);
    let vp_h = (vp.bottom - vp.top).max(1) as f64;
    let total_h = vp_h + (max_s as f64 * k);
    let ratio = (vp_h / total_h.max(1.0)).clamp(0.12, 1.0);
    let thumb_h = ((track_h as f64 * ratio).round() as i32).max(28);
    let travel = (track_h - thumb_h).max(0);
    let frac = (s.report_scroll.clamp(0, max_s) as f64 / max_s.max(1) as f64).clamp(0.0, 1.0);
    let y = track_top + (travel as f64 * frac).round() as i32;
    let right = (vp.right - 2).max(bar_w + 2);
    Some((
        RECT {
            left: right - bar_w + 2,
            top: y,
            right,
            bottom: y + thumb_h,
        },
        max_s,
        track_top,
        travel,
    ))
}

unsafe fn paint_right_scrollbar(dc: HDC, s: &Window, width: i32, height: i32) {
    unsafe {
        let Some((thumb, _, track_top, _)) = right_pane_thumb_rect(s, width, height) else {
            return;
        };
        let vp = scaled_rect(right_pane_rect_logical(width, height), s.dpi);
        let track = RECT {
            left: thumb.left - 1,
            top: track_top - 2,
            right: thumb.right + 1,
            bottom: vp.bottom - 2,
        };
        let tb = CreateSolidBrush(theme::FIELD);
        FillRect(dc, &track, tb);
        let _ = DeleteObject(HGDIOBJ(tb.0));
        let col = if s.report_scroll_dragging || s.report_scroll_hover {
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
}
