use super::*;

pub(super) fn save_incident_png(
    owner: usize,
    default_name: String,
    png_bytes: Vec<u8>,
    export_root: PathBuf,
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
        stutter_watch::workflow::preserve_destination(&export_root, &path)?;
        std::fs::write(&path, png_bytes)?;
        Ok(Some(path))
    }
}
pub(super) struct CardRender {
    pub(super) png: Vec<u8>,
    pub(super) bitmap: HBITMAP,
    pub(super) width: i32,
    pub(super) height: i32,
}
pub(super) unsafe fn render_incident_png_card(s: &State) -> Result<CardRender> {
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

pub(super) unsafe fn render_card_bytes(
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
        let card_footer = text.format(
            "recorded_with",
            &[
                ("name", crate::branding::NAME.to_owned()),
                (
                    "url",
                    stutter_watch::incident_analysis::PROJECT_URL.to_owned(),
                ),
            ],
        );
        draw_text(dc, 20, card_h - 26, &card_footer);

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
pub(super) fn alert_bands(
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
pub(super) unsafe fn draw_text(dc: HDC, x: i32, y: i32, text: &str) {
    let text: Vec<_> = text.encode_utf16().collect();
    unsafe {
        let _ = TextOutW(dc, x, y, &text);
    }
}
// For each horizontal pixel retain both extremes; narrow peaks never become an average.

pub(super) unsafe fn paint(hwnd: HWND, s: &mut State) {
    unsafe {
        let mut ps = PAINTSTRUCT::default();
        let target = BeginPaint(hwnd, &mut ps);
        let mut client = RECT::default();
        let _ = GetClientRect(hwnd, &mut client);
        if matches!(s.page, 1 | 3) {
            FillRect(target, &client, s.theme.background);
            paint_dividers(target, client, s.ui_k);
            let _ = EndPaint(hwnd, &ps);
            return;
        }
        if s.page == 2
            && let Some((bmp, cw, ch)) = s.card_preview
        {
            if s.surface
                .as_ref()
                .is_none_or(|b| b.width != client.right || b.height != client.bottom)
            {
                s.surface = Surface::new(target, client.right, client.bottom);
            }
            let dc = s.surface.as_ref().map(|b| b.dc).unwrap_or(target);
            let dim_brush = CreateSolidBrush(theme::ACTIVE);
            FillRect(dc, &client, dim_brush);
            let _ = DeleteObject(HGDIOBJ(dim_brush.0));
            let k = s.ui_k;
            paint_dividers(dc, client, k);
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
            let mem = CreateCompatibleDC(Some(dc));
            if !mem.is_invalid() {
                let prev = SelectObject(mem, HGDIOBJ(bmp.0));
                let _ = SetStretchBltMode(dc, HALFTONE);
                let _ = StretchBlt(dc, dx, dy, dw, dh, Some(mem), 0, 0, cw, ch, SRCCOPY);
                SelectObject(mem, prev);
                let _ = DeleteDC(mem);
            }
            if dc != target {
                let _ = BitBlt(
                    target,
                    0,
                    0,
                    client.right,
                    client.bottom,
                    Some(dc),
                    0,
                    0,
                    SRCCOPY,
                );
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
        let k = s.ui_k;
        let (top, logical_width, logical_height) = plot_geometry(
            s,
            (client.right as f64 / k) as i32,
            (client.bottom as f64 / k) as i32,
        );
        let height = (logical_height as f64 * k).ceil() as i32;
        let width = (logical_width as f64 * k).ceil() as i32;
        let mut charts = Vec::new();
        let mango = s.page == 2 && s.mango_view;
        let chart_slots = s
            .shared
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .config
            .monitor_charts;
        let definitions: Vec<(&'static str, Vec<usize>)> = if mango {
            vec![("frame_time", vec![3]), ("fps", vec![4])]
        } else {
            chart_slots
                .iter()
                .map(|c| (c.label_key(), c.series().to_vec()))
                .collect()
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
        paint_dividers(target, client, k);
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
unsafe fn paint_dividers(dc: HDC, client: RECT, k: f64) {
    unsafe {
        let pen = CreatePen(PS_SOLID, 1, theme::BORDER);
        let old = SelectObject(dc, HGDIOBJ(pen.0));
        for y in [
            (62.0 * k).round() as i32,
            client.bottom - (48.0 * k).round() as i32,
        ] {
            let _ = MoveToEx(
                dc,
                (crate::design::MARGIN as f64 * k).round() as i32,
                y,
                None,
            );
            let _ = LineTo(
                dc,
                client.right - (crate::design::MARGIN as f64 * k).round() as i32,
                y,
            );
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
        let max = if !relative && series.iter().any(|&metric| matches!(metric, 0 | 1 | 8 | 9)) {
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
            let color = if matches!(metric, 1 | 4 | 6 | 7 | 9) {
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
