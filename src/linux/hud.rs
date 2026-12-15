use eframe::egui::{self, Color32, FontId, Pos2, Stroke, Vec2};
use stutter_watch::{
    config::{Config, HudAccent, HudCorner, HudGraphConfig, HudGraphStyle, HudLayout, HudMetric},
    dashboard::HudLiveBuffer,
    i18n::Text,
    model::Sample,
};

const RTSS_ORANGE: Color32 = Color32::from_rgb(255, 152, 40);
const GREEN: Color32 = Color32::from_rgb(114, 220, 150);
const BLUE: Color32 = Color32::from_rgb(118, 173, 255);
const AMBER: Color32 = Color32::from_rgb(255, 200, 72);
const RED: Color32 = Color32::from_rgb(255, 88, 96);
const MUTED: Color32 = Color32::from_rgb(156, 167, 183);
const OUTLINE: Color32 = Color32::from_rgb(4, 5, 6);
const SERIES_COLORS: [Color32; 6] = [RTSS_ORANGE, BLUE, GREEN, AMBER, RED, Color32::WHITE];

pub fn should_show(config: &Config, game_active: bool) -> bool {
    config.hud.enabled || (config.hud.auto_show_in_game && game_active)
}

pub fn push_live_sample(
    live: &mut HudLiveBuffer,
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
    live.push_sample(sample, false);
    live.expire_stale_frames(sample.ts_ms);
}

pub fn show(root: &egui::Ui, config: &Config, live: &HudLiveBuffer, _t: &Text) {
    let cfg = &config.hud;
    let scale = cfg.scale_pct as f32 / 100.0;
    let row_h = ((cfg.font_size as f32 + 4.0).max(14.0)) * scale;
    let compact = cfg.layout == HudLayout::CompactBar;
    let gw = cfg.graph_width.clamp(120, 600) as f32 * scale;
    let gh = cfg.graph_height.clamp(24, 140) as f32 * scale;
    let has_fps = cfg.show_fps || cfg.show_low_1pct || cfg.show_frame_ms;
    let has_gpu = cfg.show_gpu
        || cfg.show_gpu_temp
        || cfg.show_gpu_clock
        || cfg.show_gpu_power
        || cfg.show_vram;

    let width = if compact {
        let mut w = 16.0 * scale;
        if cfg.show_fps {
            w += 54.0 * scale;
        }
        if cfg.show_frame_ms {
            w += 46.0 * scale;
        }
        if cfg.show_low_1pct {
            w += 88.0 * scale;
        }
        if has_gpu {
            w += 68.0 * scale;
        }
        if cfg.show_cpu {
            w += 54.0 * scale;
        }
        if cfg.show_ram {
            w += 54.0 * scale;
        }
        if !cfg.graphs.is_empty() {
            w += gw + 8.0 * scale;
        }
        w.max(120.0 * scale)
    } else {
        let mut text_w = 196.0 * scale;
        if has_gpu {
            let extras = cfg.show_gpu_temp as i32
                + cfg.show_gpu_clock as i32
                + cfg.show_gpu_power as i32
                + cfg.show_vram as i32;
            text_w = text_w.max((120.0 + extras as f32 * 46.0) * scale);
        }
        if !cfg.graphs.is_empty() {
            (gw + 12.0 * scale).max(text_w)
        } else {
            text_w
        }
    };

    let height = if compact {
        (row_h + 10.0 * scale).max(if cfg.graphs.is_empty() {
            24.0 * scale
        } else {
            30.0 * scale
        })
    } else {
        let rows = [has_fps, has_gpu, cfg.show_cpu, cfg.show_ram]
            .into_iter()
            .filter(|v| *v)
            .count() as f32;
        let graphs_h = cfg.graphs.len() as f32 * (gh + 4.0 * scale);
        (8.0 * scale + rows * row_h + graphs_h).max(26.0 * scale)
    };

    let monitor = root.ctx().input(|i| i.viewport().monitor_size);
    let mx = cfg.margin_x as f32;
    let my = cfg.margin_y as f32;
    let pos = monitor.map(|m| {
        let x = match cfg.corner {
            HudCorner::TopLeft | HudCorner::BottomLeft => mx,
            HudCorner::TopRight | HudCorner::BottomRight => (m.x - width - mx).max(mx),
        };
        let y = match cfg.corner {
            HudCorner::TopLeft | HudCorner::TopRight => my,
            HudCorner::BottomLeft | HudCorner::BottomRight => (m.y - height - my).max(my),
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
    let alpha = ((cfg.opacity_pct.min(100) as f32 / 100.0) * 232.0).round() as u8;
    let bg = if alpha == 0 {
        Color32::TRANSPARENT
    } else {
        Color32::from_rgba_unmultiplied(14, 17, 22, alpha)
    };
    let border = if alpha <= 20 {
        Color32::TRANSPARENT
    } else {
        Color32::from_rgba_unmultiplied(54, 62, 74, alpha)
    };

    let label_col = match cfg.accent {
        HudAccent::RtssOrange => RTSS_ORANGE,
        HudAccent::Severity => MUTED,
        HudAccent::Cyan => BLUE,
        HudAccent::Green => GREEN,
        HudAccent::White => Color32::WHITE,
    };
    let fps_val = live.display_fps;
    let ft_val = live.display_ft_ms;
    let low_1pct = live.display_low_1pct;
    let cpu_val = live.latest[HudMetric::CpuPct as usize];
    let gpu_val = live.latest[HudMetric::GpuPct as usize];
    let gpu_temp = live.latest[HudMetric::GpuTempC as usize];
    let gpu_clk = live.latest[HudMetric::GpuClockMHz as usize];
    let gpu_pwr = live.latest[HudMetric::GpuPowerW as usize];
    let vram_val = live.latest[HudMetric::VramPct as usize];
    let ram_val = live.latest[HudMetric::RamPct as usize];

    let fps_col = match cfg.accent {
        HudAccent::Severity => fps_val.map_or(MUTED, |v| {
            if v < 30.0 {
                RED
            } else if v < 60.0 {
                AMBER
            } else {
                GREEN
            }
        }),
        _ => Color32::WHITE,
    };
    let ft_col = match cfg.accent {
        HudAccent::Severity => ft_val.map_or(MUTED, |v| {
            if v > 33.3 {
                RED
            } else if v > 16.7 {
                AMBER
            } else {
                GREEN
            }
        }),
        _ => Color32::WHITE,
    };
    let cpu_col = match cfg.accent {
        HudAccent::Severity => {
            cpu_val.map_or(MUTED, |v| usage_color(v, 75.0, 90.0, BLUE, AMBER, RED))
        }
        _ => Color32::WHITE,
    };
    let gpu_col = match cfg.accent {
        HudAccent::Severity => {
            gpu_val.map_or(MUTED, |v| usage_color(v, 75.0, 90.0, GREEN, AMBER, RED))
        }
        _ => Color32::WHITE,
    };
    let ram_col = match cfg.accent {
        HudAccent::Severity => ram_val.map_or(MUTED, |v| {
            usage_color(v, 80.0, 90.0, Color32::WHITE, AMBER, RED)
        }),
        _ => Color32::WHITE,
    };

    root.show_viewport_immediate(id, builder, |ui, _| {
        let frame = egui::Frame::NONE
            .fill(bg)
            .stroke(Stroke::new(1.0, border))
            .corner_radius(2.0)
            .inner_margin(egui::Margin::symmetric(6, 4));
        egui::CentralPanel::default().frame(frame).show(ui, |ui| {
            let font_px = ((cfg.font_size as f32) * scale).clamp(8.0, 28.0);
            let mono = FontId::monospace(font_px);
            let small = FontId::monospace((font_px - 3.0).max(7.0));
            let outline = cfg.text_outline;
            if compact {
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 6.0 * scale;
                    if cfg.show_fps {
                        let txt = fps_val.map_or("—".to_owned(), |v| format!("{v:.0}"));
                        outlined_kv(ui, "FPS ", &txt, label_col, fps_col, &mono, outline);
                    }
                    if cfg.show_frame_ms {
                        let txt = ft_val.map_or("—ms".to_owned(), |v| format!("{v:.1}ms"));
                        outlined_text(ui, &txt, ft_col, &mono, outline);
                    }
                    if cfg.show_low_1pct {
                        let txt = low_1pct.map_or("—".to_owned(), |v| format!("{v:.0}"));
                        outlined_kv(
                            ui,
                            "1% (2s) ",
                            &txt,
                            label_col,
                            Color32::WHITE,
                            &mono,
                            outline,
                        );
                    }
                    if cfg.show_gpu {
                        let txt = gpu_val.map_or("—".to_owned(), |v| format!("{v:.0}%"));
                        outlined_kv(ui, "GPU ", &txt, label_col, gpu_col, &mono, outline);
                    }
                    if cfg.show_cpu {
                        let txt = cpu_val.map_or("—".to_owned(), |v| format!("{v:.0}%"));
                        outlined_kv(ui, "CPU ", &txt, label_col, cpu_col, &mono, outline);
                    }
                    if cfg.show_ram {
                        let txt = ram_val.map_or("—".to_owned(), |v| format!("{v:.0}%"));
                        outlined_kv(ui, "RAM ", &txt, label_col, ram_col, &mono, outline);
                    }
                    if !cfg.graphs.is_empty() {
                        let each = ((gw - (cfg.graphs.len().saturating_sub(1) as f32 * 4.0))
                            / cfg.graphs.len() as f32)
                            .max(24.0);
                        for g in &cfg.graphs {
                            draw_multi_graph(ui, live, g, each, row_h, false, &small, outline);
                        }
                    }
                });
                return;
            }

            if has_fps {
                ui.horizontal(|ui| {
                    if cfg.show_fps {
                        let txt = fps_val.map_or("—".to_owned(), |v| format!("{v:.0}"));
                        outlined_kv(ui, "FPS ", &txt, label_col, fps_col, &mono, outline);
                    }
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        let right_s = match (cfg.show_low_1pct, low_1pct, cfg.show_frame_ms, ft_val)
                        {
                            (true, Some(l), true, Some(ms)) => {
                                format!("1% (2s) {l:.0}  {ms:.1}ms")
                            }
                            (true, Some(l), _, _) => format!("1% (2s) {l:.0}"),
                            (_, _, true, Some(ms)) => format!("{ms:.1}ms"),
                            _ => String::new(),
                        };
                        if !right_s.is_empty() {
                            outlined_text(ui, &right_s, ft_col, &mono, outline);
                        }
                    });
                });
            }
            if has_gpu {
                let mut parts = Vec::new();
                if cfg.show_gpu_temp {
                    parts.push(gpu_temp.map_or("—°C".into(), |v| format!("{v:.0}°C")));
                }
                if cfg.show_gpu {
                    parts.push(gpu_val.map_or("—%".into(), |v| format!("{v:.0}%")));
                }
                if cfg.show_gpu_power {
                    parts.push(gpu_pwr.map_or("—W".into(), |v| format!("{v:.0}W")));
                }
                if cfg.show_gpu_clock {
                    parts.push(gpu_clk.map_or("—MHz".into(), |v| format!("{v:.0}MHz")));
                }
                if cfg.show_vram {
                    parts.push(vram_val.map_or("V:—".into(), |v| format!("V:{v:.0}%")));
                }
                metric_row(
                    ui,
                    "GPU",
                    &parts.join("  "),
                    label_col,
                    gpu_col,
                    &mono,
                    outline,
                );
            }
            if cfg.show_cpu {
                let txt = cpu_val.map_or("—".to_owned(), |v| format!("{v:.0}%"));
                metric_row(ui, "CPU", &txt, label_col, cpu_col, &mono, outline);
            }
            if cfg.show_ram {
                let txt = ram_val.map_or("—".to_owned(), |v| format!("{v:.0}%"));
                metric_row(ui, "RAM", &txt, label_col, ram_col, &mono, outline);
            }
            for g in &cfg.graphs {
                ui.add_space(3.0 * scale);
                draw_multi_graph(ui, live, g, ui.available_width(), gh, true, &small, outline);
            }
        });
    });
}

fn outlined_text(ui: &mut egui::Ui, text: &str, col: Color32, font: &FontId, outline: bool) {
    let galley = ui
        .painter()
        .layout_no_wrap(text.to_owned(), font.clone(), col);
    let (rect, _) = ui.allocate_exact_size(galley.size(), egui::Sense::hover());
    if outline {
        let shadow = ui
            .painter()
            .layout_no_wrap(text.to_owned(), font.clone(), OUTLINE);
        for (dx, dy) in [(1.0, 0.0), (-1.0, 0.0), (0.0, 1.0), (0.0, -1.0)] {
            ui.painter()
                .galley(rect.min + Vec2::new(dx, dy), shadow.clone(), OUTLINE);
        }
    }
    ui.painter().galley(rect.min, galley, col);
}

fn outlined_kv(
    ui: &mut egui::Ui,
    label: &str,
    val: &str,
    label_col: Color32,
    val_col: Color32,
    font: &FontId,
    outline: bool,
) {
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 0.0;
        outlined_text(ui, label, label_col, font, outline);
        outlined_text(ui, val, val_col, font, outline);
    });
}

fn metric_row(
    ui: &mut egui::Ui,
    label: &str,
    value: &str,
    label_col: Color32,
    color: Color32,
    mono: &FontId,
    outline: bool,
) {
    ui.horizontal(|ui| {
        outlined_text(ui, label, label_col, mono, outline);
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            outlined_text(ui, value, color, mono, outline);
        });
    });
}

#[allow(clippy::too_many_arguments)]
fn draw_multi_graph(
    ui: &mut egui::Ui,
    live: &HudLiveBuffer,
    graph: &HudGraphConfig,
    width: f32,
    height: f32,
    show_labels: bool,
    small_font: &FontId,
    outline: bool,
) {
    let (rect, _) =
        ui.allocate_exact_size(Vec2::new(width.max(20.0), height), egui::Sense::hover());
    let painter = ui.painter_at(rect);
    painter.rect_stroke(
        rect,
        1.0,
        Stroke::new(1.0, Color32::from_rgb(54, 62, 74)),
        egui::StrokeKind::Inside,
    );

    let mut min_v = f32::MAX;
    let mut max_v = f32::MIN;
    for &m in &graph.metrics {
        for &v in &live.series[m as usize] {
            min_v = min_v.min(v);
            max_v = max_v.max(v);
        }
    }
    if min_v > max_v {
        min_v = 0.0;
        max_v = 100.0;
    }
    let is_pct_only = graph.metrics.iter().all(|m| {
        matches!(
            m,
            HudMetric::CpuPct | HudMetric::GpuPct | HudMetric::RamPct | HudMetric::VramPct
        )
    });
    let lo = if is_pct_only {
        0.0_f32
    } else {
        (min_v * 0.9).min(0.0)
    };
    let hi = if is_pct_only {
        100.0_f32
    } else {
        (max_v * 1.1).max(lo + 10.0)
    };
    let span = (hi - lo).max(1.0);

    if graph.metrics.contains(&HudMetric::FrametimeMs) {
        for (target, col) in [(16.67_f32, BLUE), (33.3_f32, AMBER)] {
            if target <= hi {
                let norm = ((target - lo) / span).clamp(0.0, 1.0);
                let y = rect.bottom() - norm * rect.height();
                painter.line_segment(
                    [Pos2::new(rect.left(), y), Pos2::new(rect.right(), y)],
                    Stroke::new(
                        1.0,
                        Color32::from_rgba_unmultiplied(col.r(), col.g(), col.b(), 100),
                    ),
                );
            }
        }
    } else if graph.metrics.contains(&HudMetric::Fps) && 60.0 <= hi {
        let norm = ((60.0 - lo) / span).clamp(0.0, 1.0);
        let y = rect.bottom() - norm * rect.height();
        painter.line_segment(
            [Pos2::new(rect.left(), y), Pos2::new(rect.right(), y)],
            Stroke::new(
                1.0,
                Color32::from_rgba_unmultiplied(BLUE.r(), BLUE.g(), BLUE.b(), 100),
            ),
        );
    }

    for (idx, &m) in graph.metrics.iter().enumerate() {
        let ring = &live.series[m as usize];
        if ring.is_empty() {
            continue;
        }
        let col = SERIES_COLORS[idx % SERIES_COLORS.len()];
        let n = ring.len();
        let mut pts = Vec::with_capacity(n);
        for (i, &v) in ring.iter().enumerate() {
            let x = if n <= 1 {
                rect.right() - 1.0
            } else {
                rect.left() + (i as f32 / (n - 1) as f32) * rect.width()
            };
            let norm = ((v - lo) / span).clamp(0.02, 1.0);
            let y = rect.bottom() - norm * (rect.height() - 2.0);
            pts.push(Pos2::new(x, y));
        }
        match graph.style {
            HudGraphStyle::Line => {
                painter.add(egui::Shape::line(pts, Stroke::new(1.5, col)));
            }
            HudGraphStyle::Area => {
                let fill = Color32::from_rgba_unmultiplied(col.r(), col.g(), col.b(), 55);
                for p in &pts {
                    painter
                        .line_segment([*p, Pos2::new(p.x, rect.bottom())], Stroke::new(1.5, fill));
                }
                painter.add(egui::Shape::line(pts, Stroke::new(1.5, col)));
            }
            HudGraphStyle::Bars => {
                for p in &pts {
                    painter
                        .line_segment([*p, Pos2::new(p.x, rect.bottom())], Stroke::new(1.5, col));
                }
            }
        }
    }

    if show_labels {
        let val_txt = graph
            .metrics
            .first()
            .and_then(|&m| live.series[m as usize].back().map(|&v| format!("{v:.0}")));
        let val_w = if let Some(ref txt) = val_txt {
            let g = painter.layout_no_wrap(txt.clone(), small_font.clone(), Color32::WHITE);
            let w = g.size().x + 6.0;
            painter.galley(
                Pos2::new(rect.right() - 3.0 - g.size().x, rect.top() + 1.0),
                g,
                Color32::WHITE,
            );
            w
        } else {
            0.0
        };
        let max_x = rect.right() - 3.0 - val_w;
        let mut lx = rect.left() + 3.0;
        if graph.metrics.is_empty() {
            painter.text(
                Pos2::new(lx, rect.top() + 1.0),
                egui::Align2::LEFT_TOP,
                "—",
                small_font.clone(),
                MUTED,
            );
        } else {
            for (idx, &m) in graph.metrics.iter().enumerate() {
                if idx > 0 {
                    let sg = painter.layout_no_wrap("+".to_owned(), small_font.clone(), MUTED);
                    if lx + sg.size().x + 4.0 > max_x {
                        break;
                    }
                    let sw = sg.size().x;
                    painter.galley(Pos2::new(lx, rect.top() + 1.0), sg, MUTED);
                    lx += sw;
                }
                let col = SERIES_COLORS[idx % SERIES_COLORS.len()];
                let lg =
                    painter.layout_no_wrap(m.short_label().to_owned(), small_font.clone(), col);
                if lx + lg.size().x > max_x {
                    painter.text(
                        Pos2::new(lx, rect.top() + 1.0),
                        egui::Align2::LEFT_TOP,
                        "…",
                        small_font.clone(),
                        MUTED,
                    );
                    break;
                }
                let lw = lg.size().x;
                if outline {
                    let sh = painter.layout_no_wrap(
                        m.short_label().to_owned(),
                        small_font.clone(),
                        OUTLINE,
                    );
                    painter.galley(Pos2::new(lx + 1.0, rect.top() + 2.0), sh, OUTLINE);
                }
                painter.galley(Pos2::new(lx, rect.top() + 1.0), lg, col);
                lx += lw;
            }
        }
    }
}

fn usage_color(
    v: f64,
    warn: f64,
    crit: f64,
    normal: Color32,
    amber: Color32,
    red: Color32,
) -> Color32 {
    if v >= crit {
        red
    } else if v >= warn {
        amber
    } else {
        normal
    }
}
