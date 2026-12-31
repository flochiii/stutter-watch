//! Portable report rendering using the application's bundled typeface and palette.
use ab_glyph::{Font, FontRef, ScaleFont, point};
use anyhow::Result;
use serde_json::Value;

pub const WIDTH: u32 = 1280;

/// A compact private-safe report card; full evidence remains in Markdown/JSON.
pub fn render(report: &str, result: &Value) -> Result<Vec<u8>> {
    render_for_language(report, result, "en")
}

pub fn render_for_language(report: &str, result: &Value, language: &str) -> Result<Vec<u8>> {
    let font_bytes = if language.starts_with("zh") {
        crate::design::CJK_SC_FONT
    } else if language.starts_with("ja") {
        crate::design::CJK_JP_FONT
    } else {
        crate::design::LATIN_FONT
    };
    let font = FontRef::try_from_slice(font_bytes)?;
    let scaled = font.as_scaled(19.0);
    #[derive(Clone)]
    enum Row {
        Heading(String),
        Table(Vec<String>, bool),
        Text(String),
    }
    let mut rows = Vec::new();
    let mut in_table = false;
    for raw in report.lines().take(200) {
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
            let is_sep = cells
                .iter()
                .all(|c| !c.is_empty() && c.chars().all(|ch| ch == '-' || ch == ':'));
            if is_sep {
                continue;
            }
            let header = !in_table;
            in_table = true;
            rows.push(Row::Table(cells, header));
        } else if let Some(heading) = trimmed.strip_prefix("# ") {
            in_table = false;
            rows.push(Row::Heading(heading.to_owned()));
        } else {
            in_table = false;
            let mut line = String::new();
            let mut width = 0.0;
            for word in trimmed.split_whitespace() {
                let advance: f32 = word
                    .chars()
                    .map(|c| scaled.h_advance(scaled.glyph_id(c)))
                    .sum::<f32>()
                    + 6.0;
                if width + advance > 1190.0 && !line.is_empty() {
                    rows.push(Row::Text(std::mem::take(&mut line)));
                    width = 0.0;
                }
                if !line.is_empty() {
                    line.push(' ');
                }
                line.push_str(word);
                width += advance;
            }
            if !line.is_empty() {
                rows.push(Row::Text(line));
            }
        }
        if rows.len() >= 48 {
            break;
        }
    }
    let height = (510 + (rows.len().min(48) as u32 + 2) * 30).max(560);
    let mut rgba = crate::design::BACKGROUND
        .into_iter()
        .chain([255])
        .cycle()
        .take((WIDTH * height * 4) as usize)
        .collect::<Vec<_>>();
    text(
        &mut rgba,
        &font,
        34.0,
        32,
        24,
        "Stutter Watch",
        crate::design::FOREGROUND,
    );
    let subtitle = if language.starts_with("uk") {
        "Синій — базовий / вибраний, жовтий — порівняння"
    } else if language.starts_with("ru") {
        "Синий — базовый / выбранный, жёлтый — сравнение"
    } else {
        "Blue — baseline / selected, amber — comparison"
    };
    text(
        &mut rgba,
        &font,
        19.0,
        32,
        68,
        subtitle,
        crate::design::MUTED,
    );
    draw_four_charts(&mut rgba, &font, result, language);
    for (index, row) in rows.iter().take(48).enumerate() {
        let y = 456 + index as i32 * 30;
        match row {
            Row::Heading(h) => {
                text(&mut rgba, &font, 22.0, 32, y, h, crate::design::FOREGROUND);
            }
            Row::Table(cells, header) => {
                if *header {
                    fill_rect(&mut rgba, WIDTH, 32, y - 4, 1216, 26, crate::design::FIELD);
                } else if index % 2 == 1 {
                    fill_rect(&mut rgba, WIDTH, 32, y - 4, 1216, 26, [18, 24, 31]);
                }
                let cols = cells.len().max(1);
                let first_w = if cols == 2 { 560 } else { 420 };
                let rest_w = (1190 - first_w) / (cols.saturating_sub(1)).max(1) as i32;
                for (ci, cell) in cells.iter().enumerate() {
                    let cx = if ci == 0 {
                        40
                    } else {
                        40 + first_w + (ci as i32 - 1) * rest_w
                    };
                    let color = if cols == 5 && ci == 1 {
                        crate::design::BLUE
                    } else if cols == 5 && ci == 2 {
                        crate::design::AMBER
                    } else if *header {
                        crate::design::MUTED
                    } else {
                        crate::design::FOREGROUND
                    };
                    text(&mut rgba, &font, 18.0, cx, y, cell, color);
                }
            }
            Row::Text(line) => {
                text(
                    &mut rgba,
                    &font,
                    19.0,
                    32,
                    y,
                    line,
                    crate::design::FOREGROUND,
                );
            }
        }
    }
    let footer_y = height as i32 - 36;
    fill_rect(
        &mut rgba,
        WIDTH,
        32,
        footer_y - 10,
        1216,
        1,
        crate::design::GRID,
    );
    text(
        &mut rgba,
        &font,
        16.0,
        32,
        footer_y,
        "Captured locally with Stutter Watch (no hooks, GPLv3) · github.com/flochiii/stutter-watch",
        crate::design::MUTED,
    );
    crate::incident_card::encode_rgba_png(WIDTH, height, &rgba)
}

fn fill_rect(pixels: &mut [u8], width: u32, x: i32, y: i32, w: i32, h: i32, color: [u8; 3]) {
    for py in y.max(0)..(y + h) {
        for px in x.max(0)..(x + w).min(width as i32) {
            let offset = (py as usize * width as usize + px as usize) * 4;
            if offset + 3 < pixels.len() {
                pixels[offset] = color[0];
                pixels[offset + 1] = color[1];
                pixels[offset + 2] = color[2];
                pixels[offset + 3] = 255;
            }
        }
    }
}

fn text(
    pixels: &mut [u8],
    font: &FontRef<'_>,
    size: f32,
    x: i32,
    y: i32,
    label: &str,
    color: [u8; 3],
) {
    let scaled = font.as_scaled(size);
    let mut cursor = x as f32;
    for c in label.chars().take(2000) {
        let id = scaled.glyph_id(c);
        let glyph = id.with_scale_and_position(size, point(cursor, y as f32 + scaled.ascent()));
        if let Some(outline) = font.outline_glyph(glyph) {
            let bounds = outline.px_bounds();
            outline.draw(|gx, gy, coverage| {
                let px = bounds.min.x as i32 + gx as i32;
                let py = bounds.min.y as i32 + gy as i32;
                if px < 0 || px >= WIDTH as i32 || py < 0 {
                    return;
                }
                let offset = (py as usize * WIDTH as usize + px as usize) * 4;
                if offset + 3 >= pixels.len() {
                    return;
                }
                for i in 0..3 {
                    pixels[offset + i] = (pixels[offset + i] as f32 * (1.0 - coverage)
                        + color[i] as f32 * coverage)
                        .round() as u8;
                }
            });
        }
        cursor += scaled.h_advance(id);
        if cursor >= WIDTH as f32 - 25.0 {
            break;
        }
    }
}

pub fn curves(value: &Value) -> Vec<Vec<(f64, f64, bool)>> {
    curves_for(value, "frames")
}

pub fn curves_for(value: &Value, metric: &str) -> Vec<Vec<(f64, f64, bool)>> {
    let get = |analysis: &Value| -> Vec<(f64, f64, bool)> {
        let selected = analysis["series"].as_array().and_then(|series| {
            series
                .iter()
                .filter(|s| {
                    matches!(
                        s["kind"].as_str(),
                        Some("present_interval" | "cpu_frame_interval")
                    )
                })
                .max_by_key(|s| s["points"].as_array().map_or(0, Vec::len))
                .filter(|s| s["points"].as_array().is_some_and(|p| !p.is_empty()))
                .or_else(|| {
                    series
                        .iter()
                        .max_by_key(|s| s["points"].as_array().map_or(0, Vec::len))
                })
        });
        if metric == "histogram" {
            let bins = analysis["frame_statistics"]["histogram"]
                .as_array()
                .or_else(|| selected.and_then(|s| s["statistics"]["histogram"].as_array()));
            return bins
                .map(|bins| {
                    bins.iter()
                        .filter_map(|p| {
                            Some((p["lower_ms"].as_f64()?, p["count"].as_u64()? as f64, true))
                        })
                        .collect()
                })
                .unwrap_or_default();
        }
        let points = if metric == "frames" {
            selected.and_then(|s| s["points"].as_array())
        } else {
            analysis["timeline"].as_array()
        };
        let Some(points) = points else {
            return Vec::new();
        };
        let basis = if metric == "frames" {
            None
        } else {
            points
                .iter()
                .find(|p| p["metrics"][metric].as_f64().is_some())
                .map(|p| p["time_basis"].clone())
        };
        let mut missing = false;
        let mut out = Vec::new();
        for point in points.iter().take(12000) {
            if basis
                .as_ref()
                .is_some_and(|basis| point["time_basis"] != *basis)
            {
                continue;
            }
            let value = if metric == "frames" {
                point["duration_ms"].as_f64()
            } else {
                point["metrics"][metric].as_f64()
            };
            if let (Some(time), Some(value)) = (point["timestamp_ms"].as_f64(), value) {
                out.push((
                    time / 1000.0,
                    value,
                    missing || point["gap_before_ms"].as_f64().is_some_and(|v| v > 0.0),
                ));
                missing = false;
            } else {
                missing = true;
            }
        }
        out
    };
    if value.get("before").is_some() {
        vec![get(&value["before"]), get(&value["after"])]
    } else {
        vec![get(&value["result"])]
    }
}
pub type CurveSeries = Vec<Vec<(f64, f64, bool)>>;

pub fn best_curves(value: &Value) -> (CurveSeries, &'static str) {
    for (metric, unit) in [
        ("frames", "ms"),
        ("frame_ms", "ms"),
        ("cpu_pct", "%"),
        ("ram_used_pct", "%"),
    ] {
        let c = curves_for(value, metric);
        let has_signal = c.iter().any(|s| s.len() >= 2)
            && c.iter().flatten().map(|p| p.1).fold(0.0_f64, f64::max) > 0.0;
        if has_signal {
            return (c, unit);
        }
    }
    (Vec::new(), "ms")
}

fn draw_four_charts(pixels: &mut [u8], font: &FontRef<'_>, value: &Value, language: &str) {
    let uk = language.starts_with("uk");
    let ru = language.starts_with("ru");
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
    let gap = 16;
    let cell_w = (1216 - gap) / 2;
    let cell_h = 152;
    for (idx, (metric, title, unit)) in slots.iter().enumerate() {
        let col = (idx % 2) as i32;
        let row = (idx / 2) as i32;
        let bx = 32 + col * (cell_w + gap);
        let by = 104 + row * (cell_h + gap);
        fill_rect(pixels, WIDTH, bx, by, cell_w, cell_h, crate::design::FIELD);
        text(
            pixels,
            font,
            16.0,
            bx + 10,
            by + 6,
            title,
            crate::design::MUTED,
        );
        let curves = if *metric == "frames" {
            let f = curves(value);
            if f.iter().any(|c| c.len() >= 2) {
                f
            } else {
                curves_for(value, "frame_ms")
            }
        } else {
            curves_for(value, metric)
        };
        if curves.iter().any(|c| !c.is_empty()) {
            let max_x = curves.iter().flatten().map(|p| p.0).fold(1.0, f64::max);
            let max_y = curves.iter().flatten().map(|p| p.1).fold(1.0, f64::max);
            let px0 = bx + 68;
            let px1 = bx + cell_w - 12;
            let py0 = by + 32;
            let py1 = by + cell_h - 14;
            let pym = (py0 + py1) / 2;
            for gy in [py0, pym, py1] {
                line(
                    pixels,
                    WIDTH,
                    20000,
                    (px0, gy),
                    (px1, gy),
                    crate::design::GRID,
                );
            }
            text(
                pixels,
                font,
                14.0,
                bx + 10,
                py0 - 6,
                &format!("{max_y:.0}{unit}"),
                crate::design::MUTED,
            );
            text(
                pixels,
                font,
                14.0,
                bx + 10,
                pym - 7,
                &format!("{:.0}{unit}", max_y / 2.0),
                crate::design::MUTED,
            );
            text(
                pixels,
                font,
                14.0,
                bx + 10,
                py1 - 10,
                &format!("0{unit}"),
                crate::design::MUTED,
            );
            for index in (0..curves.len()).rev() {
                let mut previous = None;
                for &(time, val, gap_flag) in &curves[index] {
                    let next = (
                        px0 + (time / max_x * (px1 - px0) as f64) as i32,
                        (py1 - (val / max_y * (py1 - py0) as f64) as i32).clamp(py0 + 1, py1 - 1),
                    );
                    if let Some(old) = previous
                        && !gap_flag
                    {
                        line(
                            pixels,
                            WIDTH,
                            20000,
                            old,
                            next,
                            if index == 0 {
                                crate::design::BLUE
                            } else {
                                crate::design::AMBER
                            },
                        );
                    }
                    previous = Some(next);
                }
            }
        }
    }
}

#[allow(dead_code)]
fn draw_curves(pixels: &mut [u8], font: &FontRef<'_>, width: u32, height: u32, value: &Value) {
    let (curves, unit) = best_curves(value);
    let max_x = curves.iter().flatten().map(|p| p.0).fold(1.0, f64::max);
    let max_y = curves.iter().flatten().map(|p| p.1).fold(1.0, f64::max);
    for y in [110, 170, 230, 290, 350] {
        line(
            pixels,
            width,
            height,
            (50, y),
            (1230, y),
            crate::design::GRID,
        );
    }
    for (index, points) in curves.iter().enumerate() {
        let mut previous = None;
        for &(time, value, gap) in points {
            let next = (
                50 + (time / max_x * 1180.0) as i32,
                350 - (value / max_y * 230.0) as i32,
            );
            if let Some(old) = previous
                && !gap
            {
                line(
                    pixels,
                    width,
                    height,
                    old,
                    next,
                    if index == 0 {
                        crate::design::BLUE
                    } else {
                        crate::design::AMBER
                    },
                );
            }
            previous = Some(next);
        }
    }
    if curves.iter().any(|c| !c.is_empty()) {
        text(
            pixels,
            font,
            16.0,
            54,
            112,
            &format!("{max_y:.1} {unit}"),
            crate::design::MUTED,
        );
        text(
            pixels,
            font,
            16.0,
            54,
            232,
            &format!("{:.1} {unit}", max_y / 2.0),
            crate::design::MUTED,
        );
        text(
            pixels,
            font,
            16.0,
            54,
            328,
            &format!("0 {unit}"),
            crate::design::MUTED,
        );
        text(
            pixels,
            font,
            16.0,
            1160,
            328,
            &format!("{max_x:.1} s"),
            crate::design::MUTED,
        );
    }
}
fn line(
    pixels: &mut [u8],
    width: u32,
    height: u32,
    start: (i32, i32),
    end: (i32, i32),
    color: [u8; 3],
) {
    let dx = (end.0 - start.0).abs();
    let dy = (end.1 - start.1).abs();
    let steps = dx.max(dy).max(1);
    for n in 0..=steps {
        let x = start.0 + (end.0 - start.0) * n / steps;
        let y = start.1 + (end.1 - start.1) * n / steps;
        if x >= 0 && y >= 0 && x < width as i32 && y < height as i32 {
            let i = (y as usize * width as usize + x as usize) * 4;
            pixels[i..i + 3].copy_from_slice(&color);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn empty_report_is_a_valid_bounded_png() {
        let png = render("No measured frames", &serde_json::json!({})).unwrap();
        assert_eq!(&png[..8], b"\x89PNG\r\n\x1a\n");
        assert!(png.len() < 100_000);
    }
}
