use super::*;

pub(super) fn action_button(ui: &mut egui::Ui, label: &str, index: usize) -> egui::Response {
    let font = egui::TextStyle::Button.resolve(ui.style());
    let width = ui
        .painter()
        .layout_no_wrap(label.to_owned(), font, color(design::FOREGROUND))
        .size()
        .x;
    ui.add_sized(
        [
            design::action_width(width, design::ACTION_MIN_WIDTHS[index]),
            design::NAV_HEIGHT as f32,
        ],
        egui::Button::new(label),
    )
}
pub(super) fn check_row(
    ui: &mut egui::Ui,
    checked: &mut bool,
    label: &str,
    width: f32,
    height: f32,
) -> egui::Response {
    let size = Vec2::new(width.min(ui.available_width().max(width)), height);
    ui.allocate_ui_with_layout(
        size,
        egui::Layout::left_to_right(egui::Align::Center),
        |ui| {
            ui.set_min_size(Vec2::new(
                width.min(ui.available_width().max(120.0)),
                height,
            ));
            ui.style_mut().wrap_mode = Some(egui::TextWrapMode::Wrap);
            ui.checkbox(checked, label)
        },
    )
    .inner
}
pub(super) fn tray_preview(ui: &mut egui::Ui, text: &str) {
    let height = 64.0 + text.lines().count().saturating_sub(1) as f32 * 22.0;
    let content_width = text
        .lines()
        .enumerate()
        .map(|(i, line)| {
            ui.painter()
                .layout_no_wrap(
                    line.to_owned(),
                    FontId::proportional(if i == 0 {
                        16.0
                    } else {
                        design::BODY_SIZE as f32
                    }),
                    color(design::FOREGROUND),
                )
                .size()
                .x
                + if i == 0 { 70.0 } else { 36.0 }
        })
        .fold(0.0, f32::max);
    let width = (((content_width + 47.0) / 32.0).floor() * 32.0).clamp(220.0, 460.0);
    let (rect, _) = ui.allocate_exact_size(
        Vec2::new(ui.available_width().min(width), height),
        egui::Sense::hover(),
    );
    let painter = ui.painter().clone();
    painter.rect(
        rect,
        4.0,
        color(design::FIELD),
        Stroke::new(1.0, color(design::BORDER)),
        egui::StrokeKind::Inside,
    );
    for (x, y) in [(18.0, 28.0), (25.0, 20.0), (32.0, 24.0)] {
        painter.rect_filled(
            egui::Rect::from_min_max(
                rect.min + Vec2::new(x, y),
                rect.min + Vec2::new(x + 4.0, 36.0),
            ),
            0.0,
            color(design::BLUE),
        );
    }
    let mut lines = text.lines();
    painter.text(
        rect.min + Vec2::new(52.0, 20.0),
        Align2::LEFT_TOP,
        lines.next().unwrap_or(""),
        FontId::proportional(16.0),
        color(design::FOREGROUND),
    );
    for (i, line) in lines.enumerate() {
        painter.text(
            rect.min + Vec2::new(18.0, 50.0 + i as f32 * 22.0),
            Align2::LEFT_TOP,
            line,
            FontId::proportional(design::BODY_SIZE as f32),
            color(if line.contains("ms/") {
                design::MUTED
            } else {
                design::FOREGROUND
            }),
        );
    }
}
pub(super) fn chart(
    ui: &mut egui::Ui,
    points: &[Point],
    series: &[(usize, &str)],
    shown: &[bool; 9],
    group: usize,
    size: Vec2,
) {
    let (rect, _) = ui.allocate_exact_size(size, egui::Sense::hover());
    let painter = ui.painter().clone();
    painter.rect_filled(rect, 0.0, color(design::BACKGROUND));
    let plot = egui::Rect::from_min_max(
        rect.min + Vec2::new(42.0, 8.0),
        rect.max - Vec2::new(8.0, 22.0),
    );
    let end = points.last().map(|p| p.ts).unwrap_or(now_ms());
    let first = points.first().map(|p| p.ts).unwrap_or(end);
    let start = if group >= 4 {
        first
    } else {
        first.max(end.saturating_sub(600_000))
    };
    let span = end.saturating_sub(start).max(1000) as f32;
    let max = if group == 1 || group >= 4 {
        points
            .iter()
            .flat_map(|p| series.iter().filter_map(|(s, _)| p.values[*s]))
            .filter(|v| v.is_finite())
            .fold(1.0, f64::max)
            * 1.1
    } else {
        100.0
    };
    for i in 0..=4 {
        let y = plot.bottom() - plot.height() * i as f32 / 4.0;
        painter.line_segment(
            [Pos2::new(plot.left(), y), Pos2::new(plot.right(), y)],
            Stroke::new(1.0, color(design::GRID)),
        );
        painter.text(
            Pos2::new(rect.left(), y),
            Align2::LEFT_CENTER,
            format!("{:.0}", max * i as f64 / 4.0),
            FontId::proportional(design::SMALL_SIZE as f32),
            color(design::MUTED),
        );
    }
    for p in points {
        let red = match group {
            0 => p.alerts & stutter_watch::assessment::RAM_LOW != 0,
            1 => p.alerts & stutter_watch::assessment::DISK != 0,
            2 => {
                p.alerts
                    & (stutter_watch::assessment::MEMORY_STALL
                        | stutter_watch::assessment::IO_STALL)
                    != 0
            }
            4 | 5 => p.alerts & stutter_watch::assessment::PRESENT != 0,
            _ => false,
        };
        let yellow = match group {
            0 => {
                p.alerts
                    & (stutter_watch::assessment::CPU_BUSY | stutter_watch::assessment::RAM_BUSY)
                    != 0
            }
            2 => p.alerts & stutter_watch::assessment::CPU_STALL != 0,
            _ => false,
        };
        if red || yellow {
            let x = plot.left() + (p.ts.saturating_sub(start) as f32 / span) * plot.width();
            painter.rect_filled(
                egui::Rect::from_min_size(
                    Pos2::new(x, plot.top()),
                    Vec2::new((plot.width() * 500.0 / span).max(1.0), plot.height()),
                ),
                0.0,
                if red {
                    color(design::DANGER_BG)
                } else {
                    color(design::WARNING_BG)
                },
            );
        }
    }
    for (j, (index, _)) in series.iter().enumerate() {
        if !shown[*index] {
            continue;
        }
        let mut previous: Option<(u64, Pos2)> = None;
        for p in points {
            if p.ts < start {
                continue;
            }
            let Some(value) = p.values[*index].filter(|v| v.is_finite()) else {
                previous = None;
                continue;
            };
            let position = Pos2::new(
                plot.left() + (p.ts.saturating_sub(start) as f32 / span) * plot.width(),
                plot.bottom() - (value / max).clamp(0.0, 1.0) as f32 * plot.height(),
            );
            if let Some((time, prev)) = previous
                && p.ts.saturating_sub(time)
                    <= if group >= 4 {
                        (span * 8.0 / plot.width()).max(3000.0) as u64
                    } else {
                        3000
                    }
            {
                painter.line_segment([prev, position], Stroke::new(1.3, COLORS[j]));
            } else {
                painter.circle_filled(position, 1.0, COLORS[j]);
            }
            previous = Some((p.ts, position));
        }
    }
    let time = |value: u64| {
        if value < 946684800000 {
            format!("{}:{:02}", value / 60000, value / 1000 % 60)
        } else {
            chrono::DateTime::from_timestamp_millis(value as i64)
                .map(|t| {
                    t.with_timezone(&chrono::Local)
                        .format("%H:%M:%S")
                        .to_string()
                })
                .unwrap_or_default()
        }
    };
    painter.text(
        Pos2::new(plot.left(), rect.bottom()),
        Align2::LEFT_BOTTOM,
        time(start),
        FontId::proportional(design::SMALL_SIZE as f32),
        color(design::MUTED),
    );
    painter.text(
        Pos2::new(plot.right(), rect.bottom()),
        Align2::RIGHT_BOTTOM,
        time(end),
        FontId::proportional(design::SMALL_SIZE as f32),
        color(design::MUTED),
    );
}

pub(super) fn draw_linux_node_editor(
    ui: &mut egui::Ui,
    graphs: &mut Vec<stutter_watch::config::HudGraphConfig>,
    selected_metric: &mut Option<stutter_watch::config::HudMetric>,
    t: &Text,
) -> bool {
    use stutter_watch::config::{HudGraphConfig, HudGraphStyle, HudMetric};
    let mut changed = false;
    egui::Frame::NONE
        .fill(color(design::FIELD))
        .stroke(egui::Stroke::new(1.0, color(design::BORDER)))
        .inner_margin(8.0)
        .show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.label(t.get("hud_node_hint"));
                if ui.button(t.get("hud_add_graph")).clicked() && graphs.len() < 16 {
                    graphs.push(HudGraphConfig {
                        id: format!("g{}", graphs.len() + 1),
                        style: HudGraphStyle::Line,
                        metrics: Vec::new(),
                    });
                    changed = true;
                }
            });
            ui.add_space(6.0);
            let mut metric_ports = Vec::<(HudMetric, egui::Pos2)>::new();
            let mut graph_ports = Vec::<(usize, egui::Pos2)>::new();
            let mut remove_idx = None;
            ui.columns(2, |cols| {
                for &m in &HudMetric::ALL {
                    let supported = !matches!(
                        m,
                        HudMetric::DpcPct | HudMetric::PresentWorkMs | HudMetric::WindowResponseMs
                    );
                    let active = *selected_metric == Some(m);
                    let resp = cols[0].add_enabled_ui(supported, |ui| {
                        ui.selectable_label(active, t.get(m.key()))
                    });
                    if supported && resp.inner.clicked() {
                        *selected_metric = if active { None } else { Some(m) };
                    }
                    if !supported {
                        resp.response.on_hover_text(t.get("linux_platform_source"));
                    }
                    let r = resp.inner.rect;
                    metric_ports.push((m, egui::pos2(r.right() + 2.0, r.center().y)));
                }
                for (gi, g) in graphs.iter_mut().enumerate() {
                    let frame_resp = egui::Frame::NONE
                        .fill(color(design::BUTTON))
                        .stroke(egui::Stroke::new(1.0, color(design::BORDER)))
                        .inner_margin(4.0)
                        .show(&mut cols[1], |ui| {
                            ui.horizontal(|ui| {
                                if ui.button(format!("G{}", gi + 1)).clicked()
                                    && let Some(m) = *selected_metric
                                {
                                    if !g.metrics.contains(&m) {
                                        g.metrics.push(m);
                                        changed = true;
                                    }
                                    *selected_metric = None;
                                }
                                let style_txt = match g.style {
                                    HudGraphStyle::Line => "Line",
                                    HudGraphStyle::Area => "Area",
                                    HudGraphStyle::Bars => "Bars",
                                };
                                if ui.button(style_txt).clicked() {
                                    g.style = match g.style {
                                        HudGraphStyle::Line => HudGraphStyle::Area,
                                        HudGraphStyle::Area => HudGraphStyle::Bars,
                                        HudGraphStyle::Bars => HudGraphStyle::Line,
                                    };
                                    changed = true;
                                }
                                if ui.button("×").clicked() {
                                    remove_idx = Some(gi);
                                }
                            });
                            ui.horizontal_wrapped(|ui| {
                                let mut drop_m = None;
                                for &m in &g.metrics {
                                    if ui.small_button(format!("{} ×", m.short_label())).clicked()
                                    {
                                        drop_m = Some(m);
                                    }
                                }
                                if let Some(m) = drop_m {
                                    g.metrics.retain(|x| *x != m);
                                    changed = true;
                                }
                            });
                        });
                    let r = frame_resp.response.rect;
                    graph_ports.push((gi, egui::pos2(r.left() - 2.0, r.center().y)));
                }
            });
            if let Some(idx) = remove_idx {
                graphs.remove(idx);
                changed = true;
            }
            let painter = ui.painter();
            let colors = [
                Color32::from_rgb(255, 152, 40),
                Color32::from_rgb(118, 173, 255),
                Color32::from_rgb(114, 220, 150),
                Color32::from_rgb(255, 200, 72),
            ];
            for (gi, g) in graphs.iter().enumerate() {
                let Some(&(_, gp)) = graph_ports.iter().find(|(i, _)| *i == gi) else {
                    continue;
                };
                for (mi, &m) in g.metrics.iter().enumerate() {
                    if let Some(&(_, mp)) = metric_ports.iter().find(|(mm, _)| *mm == m) {
                        let c1 = egui::pos2(mp.x + 28.0, mp.y);
                        let c2 = egui::pos2(gp.x - 28.0, gp.y);
                        painter.add(egui::epaint::CubicBezierShape::from_points_stroke(
                            [mp, c1, c2, gp],
                            false,
                            Color32::TRANSPARENT,
                            egui::Stroke::new(1.5, colors[mi % colors.len()]),
                        ));
                    }
                }
            }
        });
    changed
}
