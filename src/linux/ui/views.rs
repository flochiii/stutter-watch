use super::*;

impl App {
    fn data_page(&mut self, ui: &mut egui::Ui, t: &Text, snapshot: Option<&Snapshot>) {
        ui.label(t.get("collect_hint"));
        let mut flags = self.config.collection.flags();
        let keys = [
            "cpu_total",
            "cpu_cores",
            "memory",
            "disks",
            "process_cpu",
            "process_memory",
            "process_io",
            "window_response",
            "frames",
            "gpu",
            "gpu_details",
            "dpc",
            "dpc_events",
            "boot",
        ];
        egui::Grid::new("sources")
            .num_columns(4)
            .spacing([8.0, 4.0])
            .show(ui, |ui| {
                for row in 0..7 {
                    for col in 0..2 {
                        let i = col * 7 + row;
                        let key = keys[i];
                        let supported = !matches!(i, 7 | 8 | 11 | 12 | 13);
                        ui.add_enabled_ui(supported, |ui| {
                            check_row(
                                ui,
                                &mut flags[i],
                                t.get(key),
                                if col == 0 { 170.0 } else { 195.0 },
                                26.0,
                            );
                        });
                        let help = t.get(&format!("help_{key}")).to_owned();
                        let status = snapshot
                            .and_then(|s| s.latest.as_ref())
                            .and_then(|s| s.source_status.get(key));
                        let reason = status
                            .filter(|s| !s.available || s.partial)
                            .map(|s| t.get(&s.reason))
                            .unwrap_or("");
                        ui.add_sized([24.0, 26.0], egui::Label::new("ⓘ"))
                            .on_hover_text(format!("{help}\n{reason}"));
                    }
                    ui.end_row();
                }
            });
        self.config.collection.set_flags(flags);
        ui.horizontal(|ui| {
            ui.checkbox(&mut self.config.linux.pressure, t.get("linux_pressure"));
            ui.label("ⓘ").on_hover_text(t.get("linux_pressure_help"));
        });
        ui.checkbox(
            &mut self.config.linux.global_shortcut,
            t.get("linux_global_shortcut"),
        );
        ui.horizontal(|ui| {
            ui.label(t.get("history_mode"));
            egui::ComboBox::from_id_salt("history-mode")
                .selected_text(t.get(
                    if self.config.history.mode == stutter_watch::config::HistoryMode::Lossless {
                        "lossless"
                    } else {
                        "summary"
                    },
                ))
                .show_ui(ui, |ui| {
                    ui.selectable_value(
                        &mut self.config.history.mode,
                        stutter_watch::config::HistoryMode::Lossless,
                        t.get("lossless"),
                    );
                    ui.selectable_value(
                        &mut self.config.history.mode,
                        stutter_watch::config::HistoryMode::Summary,
                        t.get("summary"),
                    );
                });
        });
        ui.horizontal(|ui| {
            ui.label(t.get("budget"));
            let mut budget = self.config.history.ordinary_budget_bytes / 1_000_000;
            if ui
                .add(egui::DragValue::new(&mut budget).range(1..=100000))
                .changed()
            {
                self.config.history.ordinary_budget_bytes = budget * 1_000_000;
            }
            ui.label(t.get("retention"));
            ui.add(
                egui::DragValue::new(&mut self.config.history.retention_hours).range(1..=876000),
            );
        });
        ui.add_space(10.0);
        if ui
            .add_sized([90.0, 30.0], egui::Button::new(t.get("apply")))
            .clicked()
        {
            self.apply();
        }
        ui.add_space(10.0);
        ui.label(t.get("monitor_charts_heading"));
        let mut charts_changed = false;
        egui::Grid::new("monitor_charts")
            .num_columns(2)
            .spacing([design::GAP as f32, 6.0])
            .show(ui, |ui| {
                for slot in 0..4usize {
                    let current = self.config.monitor_charts[slot];
                    egui::ComboBox::from_id_salt(("monitor-chart-slot", slot))
                        .width(190.0)
                        .selected_text(t.get(current.label_key()))
                        .show_ui(ui, |ui| {
                            for chart_opt in stutter_watch::config::MonitorChart::ALL {
                                if ui
                                    .selectable_value(
                                        &mut self.config.monitor_charts[slot],
                                        chart_opt,
                                        t.get(chart_opt.label_key()),
                                    )
                                    .changed()
                                {
                                    charts_changed = true;
                                }
                            }
                        });
                    if slot % 2 == 1 {
                        ui.end_row();
                    }
                }
            });
        if charts_changed {
            self.apply();
        }
        ui.add_space(10.0);
        ui.horizontal_wrapped(|ui| {
            if ui.button(t.get("logs")).clicked() {
                let _ = std::process::Command::new("xdg-open")
                    .arg(&self.config.logs_dir)
                    .stdin(std::process::Stdio::null())
                    .stdout(std::process::Stdio::null())
                    .stderr(std::process::Stdio::null())
                    .spawn();
            }
            if ui.button(t.get("report")).clicked() {
                let path = self.path.clone();
                let errors = self.error.clone();
                std::thread::spawn(move || {
                    if let Err(e) = open_report(&path) {
                        *errors.lock().unwrap_or_else(|p| p.into_inner()) = e.to_string();
                    }
                });
            }
            if ui.button(t.get("export_log_report")).clicked() {
                let dest = self.config.logs_dir.join(format!(
                    "stutter-watch-report-{}.log",
                    stutter_watch::model::now_ms()
                ));
                match stutter_watch::diag_log::export_bundle(
                    &dest,
                    &self.config.logs_dir,
                    "Linux desktop",
                ) {
                    Ok(()) => {
                        self.diag_feedback =
                            Some(format!("{}: {}", t.get("saved_png"), dest.display()));
                    }
                    Err(e) => self.diag_feedback = Some(e.to_string()),
                }
            }
        });
        if let Some(msg) = &self.diag_feedback {
            ui.colored_label(color(design::GREEN), msg);
        }
        ui.add_space(10.0);
        egui::CollapsingHeader::new(t.get("source_status"))
            .default_open(true)
            .show(ui, |ui| {
                if let Some(s) = snapshot {
                    if std::env::var_os("WAYLAND_DISPLAY").is_some()
                        && s.latest
                            .as_ref()
                            .and_then(|sample| sample.source_status.get("foreground"))
                            .is_none_or(|source| !source.available)
                    {
                        ui.label(t.get("linux_wayland_foreground_limit"));
                    }
                    for (key, value) in &s.integrations {
                        if key.ends_with("_value") {
                            continue;
                        }
                        ui.label(format!("{}: {}", t.get(key), t.get(value)));
                    }
                    if let Some(score) = s
                        .integrations
                        .get("game_score_value")
                        .and_then(|value| value.parse::<i16>().ok())
                    {
                        ui.label(t.format("game_score_summary", &[("score", score.to_string())]));
                        if let Some(reasons) = s.integrations.get("game_reasons_value") {
                            ui.horizontal_wrapped(|ui| {
                                for reason in reasons.split(',').filter(|reason| !reason.is_empty())
                                {
                                    ui.label(t.get(reason));
                                }
                            });
                        }
                    }
                    if let Some(sample) = &s.latest {
                        for (key, status) in &sample.source_status {
                            ui.label(format!(
                                "{}: {}",
                                t.get(key),
                                if status.available {
                                    t.get("active")
                                } else {
                                    t.get(&status.reason)
                                }
                            ));
                        }
                    }
                }
            });
    }
    fn settings_page(&mut self, ui: &mut egui::Ui, t: &Text, snapshot: Option<&Snapshot>) {
        ui.columns(2, |columns| {
            let left = &mut columns[0];
            left.label(t.get("tray_choose"));
            left.add_space(8.0);
            for (key, selected) in [
                ("tray_status", &mut self.config.tray_display.status),
                ("cpu_total", &mut self.config.tray_display.cpu),
                ("memory", &mut self.config.tray_display.memory),
                ("gpu", &mut self.config.tray_display.gpu),
                ("disks", &mut self.config.tray_display.disk_latency),
                ("dpc", &mut self.config.tray_display.dpc),
                (
                    "window_response",
                    &mut self.config.tray_display.window_response,
                ),
            ] {
                left.add_enabled_ui(!matches!(key, "dpc" | "window_response"), |ui| {
                    check_row(ui, selected, t.get(key), 420.0, 22.0);
                })
                .response
                .on_hover_text(if matches!(key, "dpc" | "window_response") {
                    t.get("linux_platform_source")
                } else {
                    ""
                });
            }
            let preview = stutter_watch::tray_display::tooltip(
                &self.config,
                t,
                snapshot.and_then(|s| s.latest.as_ref()),
                snapshot.is_some_and(|s| s.paused),
                snapshot.is_some_and(|s| !s.recording.error.is_empty()),
            );
            left.label(t.get("tray_preview"));
            tray_preview(left, &preview);

            let right = &mut columns[1];
            egui::ScrollArea::vertical().show(right, |right| {
                if let Some(crash) = stutter_watch::diag_log::pending_crash(&self.config.logs_dir) {
                    egui::Frame::NONE
                        .fill(color(design::DANGER_BG))
                        .stroke(egui::Stroke::new(1.0, color(design::DANGER)))
                        .inner_margin(8.0)
                        .show(right, |ui| {
                            ui.colored_label(color(design::DANGER), t.get("crash_detected"));
                            ui.label(format!("{}: {}", crash.ts_utc, crash.message));
                            ui.horizontal(|ui| {
                                if ui.button(t.get("export_log_report")).clicked() {
                                    let dest = self.config.logs_dir.join(format!(
                                        "stutter-watch-report-{}.log",
                                        stutter_watch::model::now_ms()
                                    ));
                                    match stutter_watch::diag_log::export_bundle(
                                        &dest,
                                        &self.config.logs_dir,
                                        "Linux desktop",
                                    ) {
                                        Ok(()) => {
                                            stutter_watch::diag_log::acknowledge_crash(
                                                &self.config.logs_dir,
                                            );
                                            self.diag_feedback = Some(format!(
                                                "{}: {}",
                                                t.get("saved_png"),
                                                dest.display()
                                            ));
                                        }
                                        Err(e) => self.diag_feedback = Some(e.to_string()),
                                    }
                                }
                                if ui.button(t.get("updates_dismiss")).clicked() {
                                    stutter_watch::diag_log::acknowledge_crash(
                                        &self.config.logs_dir,
                                    );
                                }
                            });
                        });
                    right.add_space(8.0);
                }
                right.colored_label(color(design::BLUE), t.get("settings_general"));
                right.add_space(6.0);
                right.horizontal(|ui| {
                    ui.label(t.get("language"));
                    egui::ComboBox::from_id_salt("language")
                        .selected_text(
                            LANGUAGE_NAMES[LANGUAGES
                                .iter()
                                .position(|l| *l == self.config.language)
                                .unwrap_or(1)],
                        )
                        .height(170.0)
                        .show_ui(ui, |ui| {
                            for (code, name) in LANGUAGES.iter().zip(LANGUAGE_NAMES) {
                                ui.selectable_value(
                                    &mut self.config.language,
                                    code.to_string(),
                                    name,
                                );
                            }
                        });
                });
                right.add_space(6.0);
                right.horizontal(|ui| {
                    ui.label(t.get("ui_scale"));
                    if ui
                        .add(egui::Slider::new(&mut self.config.ui_scale_pct, 75..=150).suffix("%"))
                        .changed()
                    {
                        self.save_updates();
                    }
                });
                right.add_space(6.0);
                right.horizontal(|ui| {
                    if ui.button(t.get("linux_enable_autostart")).clicked()
                        && let Err(e) = autostart(&self.path, true)
                    {
                        *self.error.lock().unwrap_or_else(|p| p.into_inner()) = e.to_string();
                    }
                    if ui.button(t.get("linux_disable_autostart")).clicked() {
                        let _ = autostart(&self.path, false);
                    }
                });
                if let Some(s) = snapshot
                    && let Some(status) = s.integrations.get("tray")
                {
                    right.label(t.get(status));
                }
                right.add_space(16.0);
                right.colored_label(color(design::BLUE), t.get("settings_updates"));
                right.add_space(6.0);
                if check_row(
                    right,
                    &mut self.config.updates.auto_check,
                    t.get("updates_auto_check"),
                    360.0,
                    22.0,
                )
                .changed()
                {
                    self.save_updates();
                }
                right.add_space(6.0);
                right.horizontal(|ui| {
                    if ui
                        .add_enabled(
                            !self.updater.is_busy(),
                            egui::Button::new(t.get("updates_check_now")),
                        )
                        .clicked()
                    {
                        self.updater.check_now();
                    }
                    ui.label(self.update_status_text(t));
                });
                right.add_space(12.0);
                right.colored_label(color(design::BLUE), t.get("mcp_heading"));
                right.add_space(6.0);
                let mut mcp_changed = false;
                right.horizontal_wrapped(|ui| {
                    mcp_changed |= ui
                        .checkbox(&mut self.config.mcp.enabled, t.get("mcp_enable"))
                        .changed();
                    ui.small_button("ⓘ").on_hover_text(t.get("mcp_enable_tip"));
                });
                if self.config.mcp.enabled {
                    let mcp_scope_row =
                        |ui: &mut egui::Ui, value: &mut bool, label: &str, tip: &str| -> bool {
                            ui.horizontal_wrapped(|ui| {
                                let changed = ui.checkbox(value, label).changed();
                                ui.small_button("ⓘ").on_hover_text(tip);
                                changed
                            })
                            .inner
                        };
                    mcp_changed |= mcp_scope_row(
                        right,
                        &mut self.config.mcp.scopes.read,
                        t.get("mcp_t0"),
                        t.get("mcp_t0_tip"),
                    );
                    mcp_changed |= mcp_scope_row(
                        right,
                        &mut self.config.mcp.scopes.additive,
                        t.get("mcp_t1"),
                        t.get("mcp_t1_tip"),
                    );
                    mcp_changed |= mcp_scope_row(
                        right,
                        &mut self.config.mcp.scopes.configure,
                        t.get("mcp_t2"),
                        t.get("mcp_t2_tip"),
                    );
                    mcp_changed |= mcp_scope_row(
                        right,
                        &mut self.config.mcp.scopes.destructive,
                        t.get("mcp_t3"),
                        t.get("mcp_t3_tip"),
                    );
                    mcp_changed |= right
                        .checkbox(
                            &mut self.config.mcp.redact_private,
                            t.get("mcp_redact_private"),
                        )
                        .changed();
                    right.horizontal_wrapped(|ui| {
                        if ui.button(t.get("mcp_copy_config")).clicked() {
                            let exe = std::env::current_exe()
                                .unwrap_or_else(|_| std::path::PathBuf::from("stutter-watch"));
                            let snippet = stutter_watch::mcp::format_client_config(
                                stutter_watch::mcp::McpClient::Claude,
                                &exe,
                                &self.path,
                            );
                            ui.ctx().copy_text(snippet);
                        }
                        if ui.button(t.get("mcp_revoke")).clicked() {
                            self.config.mcp.enabled = false;
                            self.config.mcp.scopes = stutter_watch::config::McpScopes::default();
                            mcp_changed = true;
                        }
                    });
                }
                if mcp_changed {
                    self.save_updates();
                }
                right.add_space(12.0);
                right.colored_label(color(design::BLUE), t.get("settings_hud"));
                right.add_space(6.0);
                let mut hud_changed = false;
                hud_changed |= check_row(
                    right,
                    &mut self.config.hud.enabled,
                    t.get("hud_enabled"),
                    360.0,
                    22.0,
                )
                .changed();
                right.colored_label(color(design::BLUE), t.get("game_profiles"));
                let current_program = snapshot
                    .and_then(|snapshot| snapshot.latest.as_ref())
                    .filter(|sample| {
                        sample
                            .source_status
                            .get("foreground")
                            .is_some_and(|status| status.available)
                    })
                    .map(|sample| sample.foreground.program.clone());
                if let Some(current_program) = current_program
                    && let Some(key) =
                        stutter_watch::game_profile::canonical_program_key(&current_program)
                {
                    let selected = self.config.game_profiles.get(&key).copied();
                    right.label(t.format("game_profile_current", &[("program", key)]));
                    let mut next_profile = None;
                    right.horizontal(|ui| {
                        if ui
                            .selectable_label(
                                selected == Some(stutter_watch::game_profile::GameProfile::Game),
                                t.get("game_profile_game"),
                            )
                            .clicked()
                        {
                            next_profile =
                                Some(Some(stutter_watch::game_profile::GameProfile::Game));
                        }
                        if ui
                            .selectable_label(
                                selected == Some(stutter_watch::game_profile::GameProfile::NotGame),
                                t.get("game_profile_not_game"),
                            )
                            .clicked()
                        {
                            next_profile =
                                Some(Some(stutter_watch::game_profile::GameProfile::NotGame));
                        }
                        if ui
                            .selectable_label(selected.is_none(), t.get("game_profile_automatic"))
                            .clicked()
                        {
                            next_profile = Some(None);
                        }
                    });
                    if let Some(next_profile) = next_profile {
                        if let Err(error) =
                            self.config.set_game_profile(&current_program, next_profile)
                        {
                            *self.error.lock().unwrap_or_else(|p| p.into_inner()) =
                                format!("Game profile: {error:#}");
                        } else {
                            self.apply();
                        }
                    }
                }
                hud_changed |= check_row(
                    right,
                    &mut self.config.hud.auto_show_in_game,
                    t.get("hud_auto_game"),
                    360.0,
                    22.0,
                )
                .changed();
                hud_changed |= check_row(
                    right,
                    &mut self.config.hud.text_outline,
                    t.get("hud_text_outline"),
                    360.0,
                    22.0,
                )
                .changed();
                let mut compact =
                    self.config.hud.layout == stutter_watch::config::HudLayout::CompactBar;
                if check_row(right, &mut compact, t.get("hud_compact"), 360.0, 22.0).changed() {
                    self.config.hud.layout = if compact {
                        stutter_watch::config::HudLayout::CompactBar
                    } else {
                        stutter_watch::config::HudLayout::StackedGraph
                    };
                    hud_changed = true;
                }
                right.horizontal(|ui| {
                    ui.label(format!(
                        "{}: {}%",
                        t.get("hud_opacity"),
                        self.config.hud.opacity_pct
                    ));
                    let mut op = self.config.hud.opacity_pct as f32;
                    if ui
                        .add(egui::Slider::new(&mut op, 0.0..=100.0).show_value(false))
                        .changed()
                    {
                        self.config.hud.opacity_pct = op.round() as u8;
                        hud_changed = true;
                    }
                });
                right.horizontal(|ui| {
                    ui.label(format!("{}:", t.get("hud_graph_width")));
                    let mut gw = self.config.hud.graph_width as f32;
                    if ui
                        .add(egui::Slider::new(&mut gw, 120.0..=600.0).show_value(false))
                        .changed()
                    {
                        self.config.hud.graph_width = gw.round() as u16;
                        hud_changed = true;
                    }
                    let mut gw_num = self.config.hud.graph_width;
                    if ui
                        .add(
                            egui::DragValue::new(&mut gw_num)
                                .range(120..=600)
                                .suffix(" px"),
                        )
                        .changed()
                    {
                        self.config.hud.graph_width = gw_num;
                        hud_changed = true;
                    }
                });
                right.horizontal(|ui| {
                    ui.label(format!(
                        "{}: {}%",
                        t.get("hud_scale"),
                        self.config.hud.scale_pct
                    ));
                    let mut sc = self.config.hud.scale_pct as f32;
                    if ui
                        .add(egui::Slider::new(&mut sc, 75.0..=200.0).show_value(false))
                        .changed()
                    {
                        self.config.hud.scale_pct = sc.round() as u8;
                        hud_changed = true;
                    }
                });
                right.horizontal(|ui| {
                    ui.label(t.get("hud_accent"));
                    egui::ComboBox::from_id_salt("hud_accent_combo")
                        .selected_text(match self.config.hud.accent {
                            stutter_watch::config::HudAccent::RtssOrange => "RTSS Orange",
                            stutter_watch::config::HudAccent::Severity => "Severity",
                            stutter_watch::config::HudAccent::Cyan => "Cyan",
                            stutter_watch::config::HudAccent::Green => "Green",
                            stutter_watch::config::HudAccent::White => "White",
                        })
                        .show_ui(ui, |ui| {
                            for (val, name) in [
                                (stutter_watch::config::HudAccent::RtssOrange, "RTSS Orange"),
                                (stutter_watch::config::HudAccent::Severity, "Severity"),
                                (stutter_watch::config::HudAccent::Cyan, "Cyan"),
                                (stutter_watch::config::HudAccent::Green, "Green"),
                                (stutter_watch::config::HudAccent::White, "White"),
                            ] {
                                if ui
                                    .selectable_value(&mut self.config.hud.accent, val, name)
                                    .changed()
                                {
                                    hud_changed = true;
                                }
                            }
                        });
                });
                right.horizontal(|ui| {
                    ui.label(t.get("hud_margins"));
                    hud_changed |= ui
                        .add(
                            egui::DragValue::new(&mut self.config.hud.margin_x)
                                .range(0..=500)
                                .prefix("X "),
                        )
                        .changed();
                    hud_changed |= ui
                        .add(
                            egui::DragValue::new(&mut self.config.hud.margin_y)
                                .range(0..=500)
                                .prefix("Y "),
                        )
                        .changed();
                });
                right.horizontal_wrapped(|ui| {
                    hud_changed |= ui
                        .checkbox(&mut self.config.hud.show_fps, t.get("hud_show_fps"))
                        .changed();
                    hud_changed |= ui
                        .checkbox(&mut self.config.hud.show_low_1pct, t.get("hud_show_1pct"))
                        .changed();
                    hud_changed |= ui
                        .checkbox(
                            &mut self.config.hud.show_frame_ms,
                            t.get("hud_show_framems"),
                        )
                        .changed();
                    hud_changed |= ui
                        .checkbox(&mut self.config.hud.show_cpu, t.get("cpu_total"))
                        .changed();
                    hud_changed |= ui
                        .checkbox(&mut self.config.hud.show_gpu, t.get("gpu"))
                        .changed();
                    hud_changed |= ui
                        .checkbox(&mut self.config.hud.show_gpu_temp, t.get("metric_gpu_temp"))
                        .changed();
                    hud_changed |= ui
                        .checkbox(
                            &mut self.config.hud.show_gpu_clock,
                            t.get("metric_gpu_clock"),
                        )
                        .changed();
                    hud_changed |= ui
                        .checkbox(
                            &mut self.config.hud.show_gpu_power,
                            t.get("metric_gpu_power"),
                        )
                        .changed();
                    hud_changed |= ui
                        .checkbox(&mut self.config.hud.show_vram, t.get("linux_vram"))
                        .changed();
                    hud_changed |= ui
                        .checkbox(&mut self.config.hud.show_ram, t.get("memory"))
                        .changed();
                });
                right.add_space(6.0);
                if right.button(t.get("hud_node_editor")).clicked() {
                    self.node_editor_open = !self.node_editor_open;
                }
                if self.node_editor_open {
                    hud_changed |= draw_linux_node_editor(
                        right,
                        &mut self.config.hud.graphs,
                        &mut self.node_selected_metric,
                        t,
                    );
                }
                right.add_space(4.0);
                right.horizontal(|ui| {
                    ui.label(t.get("hud_corner"));
                    let corner_label = match self.config.hud.corner {
                        stutter_watch::config::HudCorner::TopLeft => t.get("hud_corner_tl"),
                        stutter_watch::config::HudCorner::TopRight => t.get("hud_corner_tr"),
                        stutter_watch::config::HudCorner::BottomLeft => t.get("hud_corner_bl"),
                        stutter_watch::config::HudCorner::BottomRight => t.get("hud_corner_br"),
                    };
                    egui::ComboBox::from_id_salt("hud_corner_combo")
                        .selected_text(corner_label)
                        .show_ui(ui, |ui| {
                            for (val, key) in [
                                (stutter_watch::config::HudCorner::TopLeft, "hud_corner_tl"),
                                (stutter_watch::config::HudCorner::TopRight, "hud_corner_tr"),
                                (
                                    stutter_watch::config::HudCorner::BottomLeft,
                                    "hud_corner_bl",
                                ),
                                (
                                    stutter_watch::config::HudCorner::BottomRight,
                                    "hud_corner_br",
                                ),
                            ] {
                                if ui
                                    .selectable_value(&mut self.config.hud.corner, val, t.get(key))
                                    .changed()
                                {
                                    hud_changed = true;
                                }
                            }
                        });
                });
                right.horizontal(|ui| {
                    ui.label(t.get("rate_mode"));
                    let rate_label = match self.config.collection.rate_mode {
                        stutter_watch::config::RateMode::AutoGame => t.get("rate_mode_auto"),
                        stutter_watch::config::RateMode::High => t.get("rate_mode_high"),
                        stutter_watch::config::RateMode::Standard => t.get("rate_mode_standard"),
                    };
                    egui::ComboBox::from_id_salt("rate_mode_combo")
                        .selected_text(rate_label)
                        .show_ui(ui, |ui| {
                            for (val, key) in [
                                (stutter_watch::config::RateMode::AutoGame, "rate_mode_auto"),
                                (stutter_watch::config::RateMode::High, "rate_mode_high"),
                                (
                                    stutter_watch::config::RateMode::Standard,
                                    "rate_mode_standard",
                                ),
                            ] {
                                if ui
                                    .selectable_value(
                                        &mut self.config.collection.rate_mode,
                                        val,
                                        t.get(key),
                                    )
                                    .changed()
                                {
                                    hud_changed = true;
                                }
                            }
                        });
                });
                if hud_changed {
                    self.apply_tray();
                }
            });
        });
        ui.add_space(10.0);
        if ui
            .add_sized([90.0, 30.0], egui::Button::new(t.get("apply")))
            .clicked()
        {
            self.apply_tray();
            self.apply();
        }
    }
}
impl eframe::App for App {
    fn ui(&mut self, root: &mut egui::Ui, _: &mut eframe::Frame) {
        if !self.alive.load(Ordering::Relaxed) {
            self.exit_requested = true;
            root.ctx().send_viewport_cmd(egui::ViewportCommand::Close);
            return;
        }
        if root.ctx().input(|i| i.viewport().close_requested()) && !self.exit_requested {
            self.panel_visible.store(false, Ordering::Relaxed);
            root.ctx()
                .send_viewport_cmd(egui::ViewportCommand::CancelClose);
            root.ctx()
                .send_viewport_cmd(egui::ViewportCommand::Visible(false));
        }
        let snapshot = self.data.lock().unwrap_or_else(|p| p.into_inner()).clone();
        if let Some(feedback) = self.config_client.poll(&mut self.config) {
            let mut error = self.error.lock().unwrap_or_else(|p| p.into_inner());
            if !feedback.is_empty() || error.starts_with("Configuration:") {
                *error = feedback;
            }
        }
        let text = Text::new(&self.config.language);
        let native_ppp = root.ctx().native_pixels_per_point().unwrap_or(1.0).max(0.5);
        if let Some(inner) = root.ctx().input(|i| i.viewport().inner_rect) {
            let px_w = (inner.width() * native_ppp).round() as i32;
            let px_h = (inner.height() * native_ppp).round() as i32;
            let user_scale = self.config.ui_scale_pct.clamp(75, 150) as f32 / 100.0;
            let target_zoom = ((design::ui_scale((native_ppp * 96.0).round() as i32, px_w, px_h)
                as f32
                / native_ppp)
                * user_scale)
                .clamp(0.55, 1.5);
            if (target_zoom - root.ctx().zoom_factor()).abs() > 0.03 {
                root.ctx().set_zoom_factor(target_zoom);
            }
        }
        if root
            .ctx()
            .input(|i| i.modifiers.ctrl && i.modifiers.shift && i.key_pressed(egui::Key::F11))
        {
            self.config.hud.enabled = !self.config.hud.enabled;
            self.apply_tray();
        }
        crate::linux::hud::push_live_sample(
            &mut self.hud_live,
            snapshot.as_ref().and_then(|s| s.snapshot.latest.as_ref()),
            &mut self.hud_last_ts,
        );
        let hud_config = snapshot.as_deref().map_or(&self.config, |s| &s.config);
        if self
            .received
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .elapsed()
            < Duration::from_secs(3)
            && crate::linux::hud::should_show(
                hud_config,
                snapshot.as_ref().is_some_and(|s| {
                    s.integrations
                        .get("game_target_active_value")
                        .is_some_and(|value| value == "true")
                }),
            )
        {
            crate::linux::hud::show(root, hud_config, &self.hud_live, &text);
            root.ctx().request_repaint_after(Duration::from_millis(33));
        }
        if !self.panel_visible.load(Ordering::Relaxed) {
            root.ctx().request_repaint_after(Duration::from_millis(100));
            return;
        }
        if self.work.poll() {
            root.request_repaint();
        }
        if let Some(event) = self.updater.poll(&self.config.updates.dismissed_version) {
            match event {
                stutter_watch::updater::UpdateEvent::Checked(ts) => {
                    self.config.updates.last_checked_epoch_s = ts;
                    self.save_updates();
                }
                stutter_watch::updater::UpdateEvent::InstallSucceeded(outcome) => {
                    if matches!(
                        outcome,
                        stutter_watch::updater::InstallOutcome::LaunchedInstaller
                            | stutter_watch::updater::InstallOutcome::RelaunchedSelf
                    ) {
                        self.action("shutdown");
                        self.exit_requested = true;
                        root.ctx().send_viewport_cmd(egui::ViewportCommand::Close);
                    }
                }
                stutter_watch::updater::UpdateEvent::Changed => {}
            }
            root.request_repaint();
        }
        if self.analysis_open {
            let mut open = true;
            egui::Window::new(text.get("analysis_workspace"))
                .open(&mut open)
                .default_size(egui::vec2(1060.0, 800.0))
                .min_width(900.0)
                .show(root, |ui| {
                    self.analysis_ui(ui, &text);
                });
            self.analysis_open = open;
        }
        if let Some(receiver) = &self.pending
            && let Ok(result) = receiver.try_recv()
        {
            match result {
                Ok(capture) => {
                    self.incident = capture.points;
                    self.mango_view = capture.mango;
                    self.selected_header = capture.header;
                    self.selected_insight = capture.insight;
                }
                Err(e) => *self.error.lock().unwrap_or_else(|p| p.into_inner()) = e.to_string(),
            };
            self.pending = None;
        }
        if let Some(receiver) = &self.saving_png
            && let Ok(result) = receiver.try_recv()
        {
            match result {
                Ok(Some(path)) => self.pending_png_path = Some(path),
                Ok(None) => self.card_preview_open = false,
                Err(e) => {
                    self.card_preview_open = false;
                    *self.error.lock().unwrap_or_else(|p| p.into_inner()) = e.to_string();
                }
            };
            self.saving_png = None;
        }
        let now = Instant::now();
        if self.copied_until.is_some_and(|until| now >= until) {
            self.copied_until = None;
        }
        if self.saved_png_until.is_some_and(|until| now >= until) {
            self.saved_png_until = None;
        }
        if let Some(path) = self.pending_png_path.take() {
            let rect = self.incident_card_rect;
            let ppp = root.ctx().pixels_per_point();
            let errors = self.error.clone();
            let ctx = root.ctx().clone();
            let export_root = self.config.logs_dir.clone();
            root.ctx().request_screenshot(move |image| {
                let save = (|| -> Result<()> {
                    let [iw, ih] = image.size;
                    ensure!(iw > 0 && ih > 0, "Screenshot has no pixels");
                    let (x0, y0, x1, y1) = if let Some(r) = rect {
                        (
                            (r.min.x * ppp).floor().max(0.0) as usize,
                            (r.min.y * ppp).floor().max(0.0) as usize,
                            (r.max.x * ppp).ceil().min(iw as f32) as usize,
                            (r.max.y * ppp).ceil().min(ih as f32) as usize,
                        )
                    } else {
                        (0, 0, iw, ih)
                    };
                    ensure!(
                        x0 < x1 && y0 < y1,
                        "Incident card is outside the screenshot; keep it on screen while saving"
                    );
                    let cw = x1 - x0;
                    let ch = y1 - y0;
                    let mut rgba = Vec::with_capacity(cw * ch * 4);
                    for y in y0..y0 + ch {
                        for x in x0..x0 + cw {
                            let c = image.pixels[y * iw + x];
                            rgba.extend_from_slice(&[c.r(), c.g(), c.b(), 255]);
                        }
                    }
                    let png =
                        stutter_watch::incident_card::encode_rgba_png(cw as u32, ch as u32, &rgba)?;
                    stutter_watch::workflow::preserve_destination(&export_root, &path)?;
                    std::fs::write(&path, png)?;
                    Ok(())
                })();
                if let Err(e) = save {
                    *errors.lock().unwrap_or_else(|p| p.into_inner()) = e.to_string();
                }
                ctx.request_repaint();
            });
            self.card_preview_open = false;
            self.saved_png_until = Some(Instant::now() + Duration::from_secs(2));
        }
        if let Some(receiver) = &self.importing
            && let Ok(result) = receiver.try_recv()
        {
            match result {
                Ok(Some(path)) => {
                    self.page = 2;
                    self.last_scan = Instant::now() - Duration::from_secs(5);
                    self.select(path);
                }
                Ok(None) => {}
                Err(e) => *self.error.lock().unwrap_or_else(|p| p.into_inner()) = e.to_string(),
            };
            self.importing = None;
        }
        egui::CentralPanel::default()
            .frame(
                egui::Frame::default()
                    .inner_margin(design::MARGIN as f32)
                    .fill(color(design::BACKGROUND)),
            )
            .show(root, |ui| {
                ui.horizontal(|ui| {
                    for (i, key) in ["live", "data", "incidents", "settings"]
                        .iter()
                        .enumerate()
                    {
                        let label = text.get(key);
                        let font = egui::TextStyle::Button.resolve(ui.style());
                        let text_w = ui
                            .painter()
                            .layout_no_wrap(label.to_owned(), font, color(design::FOREGROUND))
                            .size()
                            .x;
                        let nav_w = design::action_width(text_w, design::NAV_WIDTH as f32);
                        let response = ui.add_sized(
                            [nav_w, design::NAV_HEIGHT as f32],
                            egui::Button::new(label).fill(if self.page == i {
                                color(design::ACTIVE)
                            } else {
                                color(design::BUTTON)
                            }),
                        );
                        if self.page == i {
                            ui.painter().line_segment(
                                [response.rect.left_bottom(), response.rect.right_bottom()],
                                Stroke::new(2.0, color(design::BLUE)),
                            );
                        }
                        if response.clicked() {
                            self.page = i;
                        }
                    }
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if action_button(ui, text.get("quit"), 2).clicked() {
                            self.action("shutdown");
                            self.exit_requested = true;
                            ui.ctx().send_viewport_cmd(egui::ViewportCommand::Close);
                        }
                        if action_button(
                            ui,
                            text.get(if snapshot.as_ref().is_some_and(|s| s.paused) {
                                "resume"
                            } else {
                                "pause"
                            }),
                            1,
                        )
                        .clicked()
                        {
                            self.action("pause");
                        }
                        if action_button(ui, text.get("mark"), 0).clicked() {
                            self.action("mark");
                        }
                    });
                });
                ui.separator();
                let pressed = ui.input(|input| {
                    input.key_pressed(egui::Key::F12)
                        && input.modifiers.ctrl
                        && input.modifiers.shift
                });
                if pressed {
                    self.action("mark");
                }
                let error = self.error.lock().unwrap_or_else(|p| p.into_inner()).clone();
                if !error.is_empty() {
                    egui::CollapsingHeader::new(
                        egui::RichText::new(text.get("operation_failed")).color(Color32::LIGHT_RED),
                    )
                    .show(ui, |ui| {
                        ui.label(error);
                    });
                }
                if self.updater.banner_visible() {
                    let banner_text = self.update_status_text(&text);
                    egui::Frame::default()
                        .fill(color(design::FIELD))
                        .stroke(Stroke::new(1.0, color(design::BORDER)))
                        .inner_margin(8.0)
                        .show(ui, |ui| {
                            ui.horizontal(|ui| {
                                ui.colored_label(
                                    color(
                                        if matches!(
                                            self.updater.phase,
                                            stutter_watch::updater::UpdatePhase::Error(_)
                                        ) {
                                            design::DANGER
                                        } else {
                                            design::AMBER
                                        },
                                    ),
                                    banner_text,
                                );
                                ui.with_layout(
                                    egui::Layout::right_to_left(egui::Align::Center),
                                    |ui| {
                                        if ui
                                            .add_enabled(
                                                matches!(
                                                    self.updater.phase,
                                                    stutter_watch::updater::UpdatePhase::Available(_)
                                                        | stutter_watch::updater::UpdatePhase::Error(_)
                                                ),
                                                egui::Button::new(text.get("updates_dismiss")),
                                            )
                                            .clicked()
                                            && let Some(ver) = self.updater.dismiss()
                                        {
                                            self.config.updates.dismissed_version = ver;
                                            self.save_updates();
                                        }
                                        if let stutter_watch::updater::UpdatePhase::Available(
                                            info,
                                        ) = &self.updater.phase
                                        {
                                            let key = if info.install_kind
                                                == stutter_watch::updater::InstallKind::ManualOnly
                                                || info.asset_url.is_none()
                                            {
                                                "updates_open_release"
                                            } else {
                                                "updates_install"
                                            };
                                            if ui.button(text.get(key)).clicked() {
                                                self.updater.start_install(self.path.clone());
                                            }
                                        }
                                    },
                                );
                            });
                        });
                    ui.add_space(4.0);
                }
                if self.page == 1 {
                    self.data_page(ui, &text, snapshot.as_deref().map(|snapshot| &**snapshot));
                } else if self.page == 3 {
                    self.settings_page(ui, &text, snapshot.as_deref().map(|snapshot| &**snapshot));
                } else {
                    let mut summary_rect: Option<egui::Rect> = None;
                    if self.page == 2 {
                        ui.horizontal(|ui| {
                            if ui.button(text.get("analysis_workspace")).clicked(){
                                self.analysis_open=true;
                                self.work.sources=stutter_watch::workbench::SOURCE_KEYS.iter().zip(self.config.collection.flags()).filter(|(_,on)|*on).map(|(key,_)|(*key).to_owned()).collect();
                                self.work.action(self.config.logs_dir.clone(),"list");
                            }
                            if ui
                                .add_enabled(
                                    self.importing.is_none(),
                                    egui::Button::new(text.get("import_mangohud")),
                                )
                                .clicked()
                            {
                                self.import_mangohud();
                            }
                            if ui
                                .add_enabled(
                                    self.selected_insight.is_some() && !self.mango_view,
                                    egui::Button::new(text.get("copy_summary")),
                                )
                                .clicked()
                                && let Some(insight) = &self.selected_insight
                            {
                                let summary =
                                    stutter_watch::incident_analysis::format_share_summary(
                                        insight, &text,
                                    );
                                ui.ctx().copy_text(summary);
                                self.copied_until = Some(Instant::now() + Duration::from_secs(2));
                            }
                            let save_label = text.get(if self.saved_png_until.is_some() {
                                "saved_png"
                            } else {
                                "save_png"
                            });
                            if ui
                                .add_enabled(
                                    !self.incident.is_empty() && self.saving_png.is_none(),
                                    egui::Button::new(save_label),
                                )
                                .clicked()
                            {
                                let default_name = self
                                    .selected_insight
                                    .as_ref()
                                    .filter(|i| i.start_ms > 0)
                                    .map(|i| {
                                        let ts =
                                            chrono::DateTime::<chrono::Utc>::from_timestamp_millis(
                                                i.start_ms as i64,
                                            )
                                            .unwrap_or_default()
                                            .format("%Y%m%d-%H%M%S");
                                        format!("stutter-watch-incident-{ts}.png")
                                    })
                                    .unwrap_or_else(|| "stutter-watch-incident.png".into());
                                self.card_preview_open = true;
                                self.save_png(text.get("save_png").into(), default_name);
                            }
                            if self.copied_until.is_some() {
                                ui.colored_label(color(design::GREEN), text.get("copied"));
                            }
                        });
                        self.scan();
                        egui::ScrollArea::vertical()
                            .id_salt("incidents")
                            .max_height(120.0)
                            .show(ui, |ui| {
                                let entries = self.entries.clone();
                                for (path, name) in entries {
                                    if ui
                                        .selectable_label(
                                            self.selected.as_ref() == Some(&path),
                                            name,
                                        )
                                        .clicked()
                                    {
                                        self.select(path);
                                    }
                                }
                            });
                        if self.entries.is_empty() {
                            ui.label(text.get("linux_no_incidents"));
                        }
                        if self.mango_view {
                            summary_rect = Some(ui.label(text.get("relative_time")).rect);
                        } else if let Some(insight) = &self.selected_insight {
                            let summary = stutter_watch::incident_analysis::format_panel_summary(
                                insight, &text, "\n",
                            );
                            summary_rect = Some(ui.label(summary).rect);
                        } else if !self.incident.is_empty() {
                            let flags = self.incident.iter().fold(0, |mask, p| mask | p.alerts)
                                | self.selected_header.iter().flat_map(|h| &h.triggers).fold(
                                    0,
                                    |mask, t| {
                                        mask | stutter_watch::assessment::reason_flag(&t.reason)
                                    },
                                );
                            summary_rect = Some(
                                ui.label(
                                    text.get(stutter_watch::assessment::conclusion_key(flags)),
                                )
                                .rect,
                            );
                        }
                    }
                    let live_points = snapshot.as_ref().map(|s| Arc::clone(&s.history_points));
                    let live_points_guard = live_points
                        .as_ref()
                        .map(|points| points.lock().unwrap_or_else(|p| p.into_inner()));
                    let points = if self.page == 2 {
                        self.incident.as_slice()
                    } else {
                        live_points_guard.as_deref().map(Vec::as_slice).unwrap_or(&[])
                    };
                    let (width, height) = design::chart_size(
                        ui.available_width(),
                        ui.available_height(),
                        if self.page == 2 && self.mango_view {
                            1
                        } else {
                            2
                        },
                    );
                    let (width, height) = (width.max(240.0), height.max(100.0));
                    let grid = egui::Grid::new("charts")
                        .spacing([design::CHART_GAP, design::CHART_GAP])
                        .show(ui, |ui| {
                            let charts: Vec<LinuxChartSpec> =
                                if self.page == 2 && self.mango_view {
                                    vec![
                                        ("frame_time", vec![(2, "frame_time")], 4),
                                        ("fps", vec![(0, "fps")], 5),
                                    ]
                                } else if self.page == 2 {
                                    vec![
                                        ("graph_cpu", vec![(0, "cpu_total"), (1, "memory")], 0),
                                        (
                                            "graph_disk",
                                            vec![(2, "linux_read"), (3, "linux_write")],
                                            1,
                                        ),
                                        (
                                            "linux_pressure",
                                            vec![
                                                (4, "linux_cpu_wait"),
                                                (5, "linux_memory_stall"),
                                                (6, "linux_io_stall"),
                                            ],
                                            2,
                                        ),
                                        (
                                            "linux_gpu_graph",
                                            vec![(7, "gpu"), (8, "linux_vram")],
                                            3,
                                        ),
                                    ]
                                } else {
                                    self.config
                                        .monitor_charts
                                        .iter()
                                        .map(|slot| linux_chart_spec(*slot))
                                        .collect()
                                };
                            for (i, (title, series, chart_group)) in charts.into_iter().enumerate()
                            {
                                ui.allocate_ui_with_layout(
                                    Vec2::new(width, height),
                                    egui::Layout::top_down(egui::Align::Min),
                                    |ui| {
                                        let header_top = ui.cursor().top();
                                        ui.label(text.get(title));
                                        ui.horizontal(|ui| {
                                            for (j, (index, name)) in series.iter().enumerate() {
                                                ui.visuals_mut().widgets.active.bg_fill = COLORS[j];
                                                ui.checkbox(
                                                    &mut self.shown[*index],
                                                    egui::RichText::new(text.get(name))
                                                        .color(COLORS[j]),
                                                );
                                            }
                                        });
                                        ui.add_space(
                                            (design::CHART_HEADER as f32
                                                - (ui.cursor().top() - header_top))
                                                .max(0.0),
                                        );
                                        chart(
                                            ui,
                                            points,
                                            &series,
                                            &self.shown,
                                            chart_group,
                                            Vec2::new(
                                                width,
                                                (height - design::CHART_HEADER as f32).max(60.0),
                                            ),
                                        );
                                    },
                                );
                                if i % 2 == 1 {
                                    ui.end_row();
                                }
                            }
                        });
                    if self.page == 2 && !self.card_preview_open {
                        let rect = summary_rect
                            .map(|r| r.union(grid.response.rect))
                            .unwrap_or(grid.response.rect);
                        self.incident_card_rect = Some(rect.expand(8.0));
                    }
                    if self.page == 2 && self.card_preview_open {
                        let screen = ui.ctx().content_rect();
                        egui::Area::new(egui::Id::unique("card_preview_backdrop"))
                            .fixed_pos(screen.min)
                            .show(ui.ctx(), |ui| {
                                let (rect, _) = ui.allocate_exact_size(
                                    screen.size(),
                                    egui::Sense::hover(),
                                );
                                ui.painter().rect_filled(
                                    rect,
                                    0.0,
                                    Color32::from_rgba_unmultiplied(10, 12, 16, 175),
                                );
                            });
                        let card_resp = egui::Area::new(egui::Id::unique("card_preview_modal"))
                            .anchor(Align2::CENTER_CENTER, Vec2::ZERO)
                            .show(ui.ctx(), |ui| {
                                egui::Frame::default()
                                    .fill(color(design::BACKGROUND))
                                    .stroke(Stroke::new(1.5, color(design::BORDER)))
                                    .inner_margin(18.0)
                                    .show(ui, |ui| {
                                        ui.set_width(820.0);
                                        ui.horizontal(|ui| {
                                            ui.colored_label(
                                                color(design::BLUE),
                                                stutter_watch::branding::NAME,
                                            );
                                            ui.with_layout(
                                                egui::Layout::right_to_left(egui::Align::Center),
                                                |ui| {
                                                    if let Some(insight) = &self.selected_insight
                                                        && insight.start_ms > 0
                                                    {
                                                        let ts = chrono::DateTime::<chrono::Utc>::from_timestamp_millis(
                                                            insight.start_ms as i64,
                                                        )
                                                        .unwrap_or_default()
                                                        .format("%Y-%m-%d %H:%M:%S UTC")
                                                        .to_string();
                                                        ui.colored_label(color(design::MUTED), ts);
                                                    }
                                                },
                                            );
                                        });
                                        ui.add_space(8.0);
                                        if let Some(insight) = &self.selected_insight {
                                            let is_delay = insight.flags & stutter_watch::assessment::DELAYS != 0;
                                            let bg = if is_delay {
                                                design::DANGER_BG
                                            } else if insight.flags
                                                & (stutter_watch::assessment::RAM_LOW
                                                    | stutter_watch::assessment::DISK
                                                    | stutter_watch::assessment::DPC
                                                    | stutter_watch::assessment::DRIVER
                                                    | stutter_watch::assessment::MEMORY_STALL
                                                    | stutter_watch::assessment::IO_STALL)
                                                != 0
                                            {
                                                design::WARNING_BG
                                            } else {
                                                design::FIELD
                                            };
                                            egui::Frame::default()
                                                .fill(color(bg))
                                                .stroke(Stroke::new(1.0, color(design::BORDER)))
                                                .inner_margin(10.0)
                                                .show(ui, |ui| {
                                                    ui.set_width(ui.available_width());
                                                    ui.add(
                                                        egui::Label::new(
                                                            egui::RichText::new(
                                                                stutter_watch::incident_analysis::format_panel_summary(
                                                                    insight,
                                                                    &text,
                                                                    "\n",
                                                                ),
                                                            )
                                                            .size(13.0),
                                                        )
                                                        .wrap(),
                                                    );
                                                });
                                        }
                                        ui.add_space(10.0);
                                        let card_charts: Vec<(&str, Vec<(usize, &str)>)> =
                                            if self.mango_view {
                                                vec![
                                                    ("frame_time", vec![(2, "frame_time")]),
                                                    ("fps", vec![(0, "fps")]),
                                                ]
                                            } else {
                                                vec![
                                                    ("graph_cpu", vec![(0, "cpu_total"), (1, "memory")]),
                                                    ("graph_disk", vec![(2, "linux_read"), (3, "linux_write")]),
                                                    (
                                                        "linux_pressure",
                                                        vec![
                                                            (4, "linux_cpu_wait"),
                                                            (5, "linux_memory_stall"),
                                                            (6, "linux_io_stall"),
                                                        ],
                                                    ),
                                                    ("linux_gpu_graph", vec![(7, "gpu"), (8, "linux_vram")]),
                                                ]
                                            };
                                        for (row_idx, row) in card_charts.chunks(2).enumerate() {
                                            ui.horizontal(|ui| {
                                                for (col_idx, (title, series)) in
                                                    row.iter().enumerate()
                                                {
                                                    let idx = row_idx * 2 + col_idx;
                                                    egui::Frame::default()
                                                        .fill(color(design::FIELD))
                                                        .stroke(Stroke::new(
                                                            1.0,
                                                            color(design::BORDER),
                                                        ))
                                                        .inner_margin(8.0)
                                                        .show(ui, |ui| {
                                                            ui.set_width(384.0);
                                                            ui.label(text.get(title));
                                                            chart(
                                                                ui,
                                                                self.incident.as_slice(),
                                                                series,
                                                                &[true; 9],
                                                                if self.mango_view {
                                                                    idx + 4
                                                                } else {
                                                                    idx
                                                                },
                                                                Vec2::new(384.0, 120.0),
                                                            );
                                                        });
                                                }
                                            });
                                        }
                                        ui.add_space(8.0);
                                        ui.colored_label(
                                            color(design::MUTED),
                                            "github.com/flochiii/stutter-watch",
                                        );
                                    });
                            });
                        self.incident_card_rect = Some(card_resp.response.rect);
                    }
                }
                if let Some(s) = &snapshot {
                    ui.add_space((ui.available_height() - 34.0).max(0.0));
                    ui.separator();
                    ui.label(format!(
                        "{}: {:.1} / {:.0} MB · {}: {:.1} MB · {} MB/{}",
                        text.get("ordinary"),
                        s.recording.usage.ordinary_bytes as f64 / 1e6,
                        s.config.history.ordinary_budget_bytes as f64 / 1e6,
                        text.get("protected"),
                        s.recording.usage.protected_bytes as f64 / 1e6,
                        stutter_watch::capacity::estimate(
                            s.recording.usage.written_bytes,
                            s.observed_seconds
                        )
                        .bytes_per_hour
                        .map(|v| format!("{:.1}", v / 1e6))
                        .unwrap_or_else(|| "—".into()),
                        text.get("unit_hour")
                    ));
                    if !s.recording.error.is_empty() {
                        ui.colored_label(
                            Color32::LIGHT_RED,
                            text.recording_issue(&s.recording.error),
                        );
                    }
                }
            });
        root.ctx().request_repaint_after(Duration::from_millis(500));
    }
}

type LinuxChartSpec = (&'static str, Vec<(usize, &'static str)>, usize);

fn linux_chart_spec(slot: stutter_watch::config::MonitorChart) -> LinuxChartSpec {
    use stutter_watch::config::MonitorChart;
    match slot {
        MonitorChart::CpuRam => ("graph_cpu", vec![(0, "cpu_total"), (1, "memory")], 0),
        MonitorChart::DiskLatency => ("graph_disk", vec![(2, "linux_read"), (3, "linux_write")], 1),
        MonitorChart::DpcIsr => (
            "linux_pressure",
            vec![
                (4, "linux_cpu_wait"),
                (5, "linux_memory_stall"),
                (6, "linux_io_stall"),
            ],
            2,
        ),
        MonitorChart::GpuVram => ("linux_gpu_graph", vec![(7, "gpu"), (8, "linux_vram")], 3),
        MonitorChart::PresentUi => ("graph_response", Vec::new(), 0),
    }
}
