use eframe::egui::{self, Color32, FontId, Pos2, Rect, Stroke, Vec2};
use std::collections::VecDeque;
use stutter_watch::{
    config::{Config, HudCorner, HudLayout},
    i18n::Text,
    model::Sample,
};

const MAX_HUD_FRAMES: usize = 120;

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
    let width = if compact { 390.0 } else { 248.0 };
    let graph_h = if !compact && config.hud.show_frametime_graph {
        56.0
    } else {
        0.0
    };
    let height = if compact {
        30.0
    } else {
        let mut rows = 1usize;
        if config.hud.show_cpu {
            rows += 1;
        }
        if config.hud.show_gpu {
            rows += 1;
        }
        if config.hud.show_ram {
            rows += 1;
        }
        14.0 + rows as f32 * 18.0 + if graph_h > 0.0 { graph_h + 10.0 } else { 0.0 }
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
    let alpha = ((config.hud.opacity_pct.clamp(25, 100) as f32 / 100.0) * 242.0).round() as u8;
    let bg = Color32::from_rgba_unmultiplied(12, 16, 22, alpha);
    let border = Color32::from_rgba_unmultiplied(46, 58, 76, alpha);
    let amber = Color32::from_rgb(255, 168, 56);
    let cyan = Color32::from_rgb(106, 158, 216);
    let green = Color32::from_rgb(86, 204, 132);
    let red = Color32::from_rgb(235, 92, 92);
    let muted = Color32::from_rgb(154, 166, 184);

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
                    ui.spacing_mut().item_spacing.x = 10.0;
                    if config.hud.show_fps {
                        let txt = fps_val.map_or("--".to_owned(), |v| format!("{v:.0}"));
                        ui.colored_label(
                            amber,
                            egui::RichText::new(format!("FPS {txt}")).font(mono.clone()),
                        );
                    }
                    if config.hud.show_low_1pct {
                        let txt = low_1pct.map_or("--".to_owned(), |v| format!("{v:.0}"));
                        ui.colored_label(
                            cyan,
                            egui::RichText::new(format!("1%L {txt}")).font(mono.clone()),
                        );
                    }
                    if config.hud.show_cpu {
                        let txt = cpu_val.map_or("--".to_owned(), |v| format!("{v:.0}%"));
                        ui.colored_label(
                            Color32::WHITE,
                            egui::RichText::new(format!("CPU {txt}")).font(mono.clone()),
                        );
                    }
                    if config.hud.show_gpu {
                        let txt = gpu_val.map_or("--".to_owned(), |v| format!("{v:.0}%"));
                        ui.colored_label(
                            green,
                            egui::RichText::new(format!("GPU {txt}")).font(mono.clone()),
                        );
                    }
                    if config.hud.show_ram {
                        let txt = ram_val.map_or("--".to_owned(), |v| format!("{v:.0}%"));
                        ui.colored_label(
                            muted,
                            egui::RichText::new(format!("RAM {txt}")).font(mono),
                        );
                    }
                });
                return;
            }

            if config.hud.show_fps || config.hud.show_low_1pct {
                ui.horizontal(|ui| {
                    if config.hud.show_fps {
                        let fps_str = fps_val.map_or("--".to_owned(), |v| format!("{v:.0}"));
                        let ft_str = ft_val.map_or("--".to_owned(), |v| format!("{v:.1}ms"));
                        ui.colored_label(
                            amber,
                            egui::RichText::new(format!("FPS {fps_str}  {ft_str}"))
                                .font(mono.clone()),
                        );
                    }
                    if config.hud.show_low_1pct {
                        let txt = low_1pct.map_or("--".to_owned(), |v| format!("{v:.0}"));
                        ui.colored_label(
                            cyan,
                            egui::RichText::new(format!("1%L {txt}")).font(mono.clone()),
                        );
                    }
                });
            }
            if config.hud.show_cpu {
                let txt = cpu_val.map_or("--".to_owned(), |v| format!("{v:.1}%"));
                metric_row(ui, "CPU", &txt, Color32::WHITE, &mono);
            }
            if config.hud.show_gpu {
                let txt = gpu_val.map_or("--".to_owned(), |v| format!("{v:.1}%"));
                metric_row(ui, "GPU", &txt, green, &mono);
            }
            if config.hud.show_ram {
                let txt = ram_val.map_or("--".to_owned(), |v| format!("{v:.0}%"));
                metric_row(ui, "RAM", &txt, muted, &mono);
            }
            if config.hud.show_frametime_graph {
                ui.add_space(4.0);
                let (rect, _) = ui.allocate_exact_size(
                    Vec2::new(ui.available_width(), graph_h),
                    egui::Sense::hover(),
                );
                let painter = ui.painter_at(rect);
                painter.rect_filled(rect, 2.0, Color32::from_rgba_unmultiplied(8, 11, 16, alpha));
                painter.rect_stroke(
                    rect,
                    2.0,
                    Stroke::new(1.0, Color32::from_rgba_unmultiplied(36, 46, 62, alpha)),
                    egui::StrokeKind::Inside,
                );
                let max_ft = frames.iter().copied().fold(33.3_f32, f32::max).min(80.0);
                let budget_y = rect.bottom() - (16.67 / max_ft) * rect.height();
                painter.line_segment(
                    [
                        Pos2::new(rect.left(), budget_y),
                        Pos2::new(rect.right(), budget_y),
                    ],
                    Stroke::new(1.0, Color32::from_rgba_unmultiplied(106, 158, 216, 110)),
                );
                if !frames.is_empty() {
                    let count = frames.len().min(90);
                    let start = frames.len() - count;
                    let step = rect.width() / count.max(1) as f32;
                    for (idx, &ft) in frames.iter().skip(start).enumerate() {
                        let frac = (ft / max_ft).clamp(0.04, 1.0);
                        let x0 = rect.left() + idx as f32 * step;
                        let x1 = (x0 + (step - 0.5).max(1.0)).min(rect.right());
                        let y0 = rect.bottom() - frac * (rect.height() - 2.0);
                        let bar_color = if ft <= 16.7 {
                            green
                        } else if ft <= 33.3 {
                            amber
                        } else {
                            red
                        };
                        painter.rect_filled(
                            Rect::from_min_max(
                                Pos2::new(x0, y0),
                                Pos2::new(x1, rect.bottom() - 1.0),
                            ),
                            0.0,
                            bar_color,
                        );
                    }
                }
            }
        });
    });
}

fn metric_row(ui: &mut egui::Ui, label: &str, value: &str, color: Color32, font: &FontId) {
    ui.horizontal(|ui| {
        ui.colored_label(
            Color32::from_rgb(154, 166, 184),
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
