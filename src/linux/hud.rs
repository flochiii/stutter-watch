use eframe::egui::{self, Color32, FontId, Pos2, Stroke, Vec2};
use std::collections::VecDeque;
use stutter_watch::{
    config::{Config, HudCorner, HudLayout},
    i18n::Text,
    model::Sample,
};

const MAX_HUD_FRAMES: usize = 420;

pub fn should_show(config: &Config, game_active: bool) -> bool {
    config.hud.enabled || (config.hud.auto_show_in_game && game_active)
}

pub fn push_frame_samples(
    frames: &mut VecDeque<f32>,
    sample: Option<&Sample>,
    last_ts: &mut Option<u64>,
) {
    let Some(sample) = sample else {
        return;
    };
    if *last_ts == Some(sample.ts_ms) {
        return;
    }
    *last_ts = Some(sample.ts_ms);
    if !sample.frames.observations.is_empty() {
        for obs in sample.frames.observations.iter().take(60) {
            let ft = obs.duration_ms;
            if ft.is_finite() && ft > 0.0 {
                if frames.len() >= MAX_HUD_FRAMES {
                    frames.pop_front();
                }
                frames.push_back(ft as f32);
            }
        }
    } else if let Some(ft) = sample.frames.frame_time_ms
        && ft.is_finite()
        && ft > 0.0
    {
        if frames.len() >= MAX_HUD_FRAMES {
            frames.pop_front();
        }
        frames.push_back(ft as f32);
    }
}

pub fn show(
    root: &egui::Ui,
    config: &Config,
    snapshot: Option<&super::Snapshot>,
    frames: &VecDeque<f32>,
    _t: &Text,
) {
    let compact = config.hud.layout == HudLayout::CompactBar;
    let width = if compact { 440.0 } else { 316.0 };
    let mut graph_h = 0.0;
    if !compact {
        if config.hud.show_frametime_graph {
            graph_h += 58.0;
        }
        if config.hud.show_fps_graph {
            graph_h += 50.0;
        }
    }
    let height = if compact {
        32.0
    } else {
        let mut rows = 0usize;
        if config.hud.show_fps || config.hud.show_low_1pct || config.hud.show_frame_ms {
            rows += 1;
        }
        if config.hud.show_cpu {
            rows += 1;
        }
        if config.hud.show_gpu {
            rows += 1;
        }
        if config.hud.show_ram {
            rows += 1;
        }
        rows = rows.max(1);
        16.0 + rows as f32 * 19.0 + graph_h
    };

    let monitor = root.ctx().input(|i| i.viewport().monitor_size);
    let margin = 16.0;
    let pos = monitor.map(|m| {
        let x = match config.hud.corner {
            HudCorner::TopLeft | HudCorner::BottomLeft => margin,
            HudCorner::TopRight | HudCorner::BottomRight => (m.x - width - margin).max(margin),
        };
        let y = match config.hud.corner {
            HudCorner::TopLeft | HudCorner::TopRight => margin,
            HudCorner::BottomLeft | HudCorner::BottomRight => (m.y - height - margin).max(margin),
        };
        Pos2::new(x, y)
    });

    let mut builder = egui::ViewportBuilder::default()
        .with_title("Stutter Watch HUD")
        .with_decorations(false)
        .with_transparent(true)
        .with_always_on_top()
        .with_mouse_passthrough(true)
        .with_taskbar(false)
        .with_resizable(false)
        .with_inner_size([width, height]);
    if let Some(p) = pos {
        builder = builder.with_position(p);
    }

    let id = egui::ViewportId::from_hash_of("stutter_watch_hud");
    let latest = snapshot.and_then(|s| s.latest.as_ref());
    let alpha = ((config.hud.opacity_pct.min(100) as f32 / 100.0) * 238.0).round() as u8;
    let bg = if alpha == 0 {
        Color32::TRANSPARENT
    } else {
        Color32::from_rgba_unmultiplied(18, 22, 27, alpha)
    };
    let border = if alpha == 0 {
        Color32::TRANSPARENT
    } else {
        Color32::from_rgba_unmultiplied(54, 62, 74, alpha)
    };
    let amber = Color32::from_rgb(255, 200, 72);
    let cyan = Color32::from_rgb(118, 173, 255);
    let green = Color32::from_rgb(114, 220, 150);
    let red = Color32::from_rgb(255, 88, 96);
    let muted = Color32::from_rgb(156, 167, 183);

    let fps_val = latest.and_then(|s| s.frames.fps);
    let ft_val = latest.and_then(|s| s.frames.frame_time_ms);
    let low_1pct = compute_low_1pct(frames);
    let cpu_val = latest.and_then(|s| s.cpu.usage_pct);
    let gpu_val = latest.and_then(|s| {
        s.gpu
            .adapters
            .iter()
            .filter_map(|a| a.usage_pct)
            .reduce(f64::max)
    });
    let ram_val = latest.and_then(|s| {
        (s.memory.total_bytes > 0)
            .then(|| s.memory.used_bytes as f64 / s.memory.total_bytes as f64 * 100.0)
    });

    let fps_col = fps_val.map_or(muted, |v| {
        if v < 30.0 {
            red
        } else if v < 60.0 {
            amber
        } else {
            green
        }
    });
    let ft_col = ft_val.map_or(muted, |v| {
        if v > 33.3 {
            red
        } else if v > 16.7 {
            amber
        } else {
            green
        }
    });
    let cpu_col = cpu_val.map_or(muted, |v| usage_color(v, 75.0, 90.0, cyan, amber, red));
    let gpu_col = gpu_val.map_or(muted, |v| usage_color(v, 75.0, 90.0, green, amber, red));
    let ram_col = ram_val.map_or(muted, |v| {
        usage_color(v, 80.0, 90.0, Color32::WHITE, amber, red)
    });

    root.show_viewport_immediate(id, builder, |ui, _| {
        let frame = egui::Frame::NONE
            .fill(bg)
            .stroke(Stroke::new(1.0, border))
            .corner_radius(3.0)
            .inner_margin(egui::Margin::symmetric(8, 5));
        egui::CentralPanel::default().frame(frame).show(ui, |ui| {
            let mono = FontId::monospace(12.0);
            if compact {
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 9.0;
                    if config.hud.show_fps {
                        let txt = fps_val.map_or("--".to_owned(), |v| format!("{v:.0}"));
                        ui.colored_label(
                            fps_col,
                            egui::RichText::new(format!("FPS {txt}")).font(mono.clone()),
                        );
                    }
                    if config.hud.show_frame_ms {
                        let txt = ft_val.map_or("--".to_owned(), |v| format!("{v:.1}ms"));
                        ui.colored_label(ft_col, egui::RichText::new(txt).font(mono.clone()));
                    }
                    if config.hud.show_low_1pct {
                        let txt = low_1pct.map_or("--".to_owned(), |v| format!("{v:.0}"));
                        ui.colored_label(
                            amber,
                            egui::RichText::new(format!("1% {txt}")).font(mono.clone()),
                        );
                    }
                    if config.hud.show_cpu {
                        let txt = cpu_val.map_or("--".to_owned(), |v| format!("{v:.0}%"));
                        ui.colored_label(
                            cpu_col,
                            egui::RichText::new(format!("CPU {txt}")).font(mono.clone()),
                        );
                    }
                    if config.hud.show_gpu {
                        let txt = gpu_val.map_or("--".to_owned(), |v| format!("{v:.0}%"));
                        ui.colored_label(
                            gpu_col,
                            egui::RichText::new(format!("GPU {txt}")).font(mono.clone()),
                        );
                    }
                    if config.hud.show_ram {
                        let txt = ram_val.map_or("--".to_owned(), |v| format!("{v:.0}%"));
                        ui.colored_label(
                            ram_col,
                            egui::RichText::new(format!("RAM {txt}")).font(mono),
                        );
                    }
                });
                return;
            }

            if config.hud.show_fps || config.hud.show_low_1pct || config.hud.show_frame_ms {
                ui.horizontal(|ui| {
                    if config.hud.show_fps {
                        let fps_str = fps_val.map_or("--".to_owned(), |v| format!("{v:.0} FPS"));
                        ui.colored_label(fps_col, egui::RichText::new(fps_str).font(mono.clone()));
                    }
                    if config.hud.show_frame_ms {
                        let ft_str = ft_val.map_or("--".to_owned(), |v| format!("{v:.1}ms"));
                        ui.colored_label(ft_col, egui::RichText::new(ft_str).font(mono.clone()));
                    }
                    if config.hud.show_low_1pct {
                        let txt = low_1pct.map_or("--".to_owned(), |v| format!("{v:.0}"));
                        ui.colored_label(
                            amber,
                            egui::RichText::new(format!("1% {txt}")).font(mono.clone()),
                        );
                    }
                });
            }
            if config.hud.show_cpu {
                let txt = cpu_val.map_or("--".to_owned(), |v| format!("{v:.0}%"));
                metric_row(ui, "CPU", &txt, cpu_col, &mono);
            }
            if config.hud.show_gpu {
                let txt = gpu_val.map_or("--".to_owned(), |v| format!("{v:.0}%"));
                metric_row(ui, "GPU", &txt, gpu_col, &mono);
            }
            if config.hud.show_ram {
                let txt = ram_val.map_or("--".to_owned(), |v| format!("{v:.0}%"));
                metric_row(ui, "RAM", &txt, ram_col, &mono);
            }
            if config.hud.show_frametime_graph {
                ui.add_space(4.0);
                draw_frametime_polyline(ui, frames, 52.0, green, amber, red, cyan);
            }
            if config.hud.show_fps_graph {
                ui.add_space(4.0);
                draw_fps_polyline(ui, frames, 44.0, green, amber, red, cyan);
            }
        });
    });
}

fn draw_frametime_polyline(
    ui: &mut egui::Ui,
    frames: &VecDeque<f32>,
    height: f32,
    green: Color32,
    amber: Color32,
    red: Color32,
    cyan: Color32,
) {
    let (rect, _) = ui.allocate_exact_size(
        Vec2::new(ui.available_width(), height),
        egui::Sense::hover(),
    );
    let painter = ui.painter_at(rect);
    painter.rect_stroke(
        rect,
        2.0,
        Stroke::new(1.0, Color32::from_rgb(54, 62, 74)),
        egui::StrokeKind::Inside,
    );
    let max_ft = frames
        .iter()
        .copied()
        .fold(35.0_f32, f32::max)
        .clamp(35.0, 100.0);
    let budget_y = rect.bottom() - (16.67 / max_ft) * rect.height();
    painter.line_segment(
        [
            Pos2::new(rect.left(), budget_y),
            Pos2::new(rect.right(), budget_y),
        ],
        Stroke::new(
            1.0,
            Color32::from_rgba_unmultiplied(cyan.r(), cyan.g(), cyan.b(), 120),
        ),
    );
    if !frames.is_empty() {
        let n = frames.len();
        let mut pts = Vec::with_capacity(n);
        let mut peak = 0.0_f32;
        for (i, &ft) in frames.iter().enumerate() {
            peak = peak.max(ft);
            let x = if n <= 1 {
                rect.right() - 1.0
            } else {
                rect.left() + (i as f32 / (n - 1) as f32) * rect.width()
            };
            let y = rect.bottom() - (ft / max_ft).clamp(0.02, 1.0) * (rect.height() - 2.0);
            pts.push(Pos2::new(x, y));
        }
        let col = if peak > 33.3 {
            red
        } else if peak > 16.7 {
            amber
        } else {
            green
        };
        painter.add(egui::Shape::line(pts, Stroke::new(1.5, col)));
    }
}

fn draw_fps_polyline(
    ui: &mut egui::Ui,
    frames: &VecDeque<f32>,
    height: f32,
    green: Color32,
    amber: Color32,
    red: Color32,
    cyan: Color32,
) {
    let (rect, _) = ui.allocate_exact_size(
        Vec2::new(ui.available_width(), height),
        egui::Sense::hover(),
    );
    let painter = ui.painter_at(rect);
    painter.rect_stroke(
        rect,
        2.0,
        Stroke::new(1.0, Color32::from_rgb(54, 62, 74)),
        egui::StrokeKind::Inside,
    );
    let fps_vals: Vec<f32> = frames
        .iter()
        .filter_map(|&ft| (ft > 0.5).then_some((1000.0 / ft).min(360.0)))
        .collect();
    let max_fps = fps_vals.iter().copied().fold(90.0_f32, f32::max).max(60.0);
    let line60_y = rect.bottom() - (60.0 / max_fps) * rect.height();
    painter.line_segment(
        [
            Pos2::new(rect.left(), line60_y),
            Pos2::new(rect.right(), line60_y),
        ],
        Stroke::new(
            1.0,
            Color32::from_rgba_unmultiplied(cyan.r(), cyan.g(), cyan.b(), 120),
        ),
    );
    if !fps_vals.is_empty() {
        let n = fps_vals.len();
        let mut pts = Vec::with_capacity(n);
        let mut min_fps = f32::MAX;
        for (i, &fv) in fps_vals.iter().enumerate() {
            min_fps = min_fps.min(fv);
            let x = if n <= 1 {
                rect.right() - 1.0
            } else {
                rect.left() + (i as f32 / (n - 1) as f32) * rect.width()
            };
            let y = rect.bottom() - (fv / max_fps).clamp(0.02, 1.0) * (rect.height() - 2.0);
            pts.push(Pos2::new(x, y));
        }
        let col = if min_fps < 30.0 {
            red
        } else if min_fps < 60.0 {
            amber
        } else {
            green
        };
        painter.add(egui::Shape::line(pts, Stroke::new(1.5, col)));
    }
}

fn usage_color(
    val: f64,
    warn: f64,
    crit: f64,
    normal: Color32,
    amber: Color32,
    red: Color32,
) -> Color32 {
    if val >= crit {
        red
    } else if val >= warn {
        amber
    } else {
        normal
    }
}

fn metric_row(ui: &mut egui::Ui, label: &str, value: &str, color: Color32, font: &FontId) {
    ui.horizontal(|ui| {
        ui.colored_label(
            Color32::from_rgb(156, 167, 183),
            egui::RichText::new(format!("{label:<4}")).font(font.clone()),
        );
        ui.colored_label(color, egui::RichText::new(value).font(font.clone()));
    });
}

fn compute_low_1pct(frames: &VecDeque<f32>) -> Option<f32> {
    if frames.len() < 10 {
        return None;
    }
    let mut sorted: Vec<f32> = frames.iter().copied().collect();
    sorted.sort_by(|a, b| a.total_cmp(b));
    let idx = ((sorted.len() as f32 * 0.99).floor() as usize).min(sorted.len() - 1);
    let ft = sorted[idx];
    if ft > 0.0 { Some(1000.0 / ft) } else { None }
}
