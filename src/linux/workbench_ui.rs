use super::*;

impl App {
    pub(super) fn analysis_ui(&mut self, ui: &mut egui::Ui, text: &Text) {
        self.work.language = self.config.language.clone();
        egui::ScrollArea::vertical()
            .id_salt("analysis_workspace_scroll")
            .show(ui, |ui| {
                let root = self.config.logs_dir.clone();
                ui.horizontal(|ui| {
                    ui.label(text.get("analysis_search"));
                    ui.text_edit_singleline(&mut self.work.query);
                    if ui
                        .add_enabled(
                            !self.work.busy(),
                            egui::Button::new(text.get("analysis_search")),
                        )
                        .clicked()
                    {
                        self.work.action(root.clone(), "list");
                    }
                });
                ui.separator();
                ui.columns(2, |columns| {
                    egui::ScrollArea::vertical()
                        .id_salt("analysis_captures")
                        .max_height(190.0)
                        .show(&mut columns[0], |ui| {
                            let mut selected = None;
                            for capture in &self.work.captures {
                                let Some(id) = capture["id"].as_str() else {
                                    continue;
                                };
                                let name = capture["metadata"]["name"]
                                    .as_str()
                                    .filter(|v| !v.is_empty())
                                    .unwrap_or(id);
                                let indexing = capture["indexing"].as_bool().unwrap_or(false);
                                let title = format!(
                                    "{}{}",
                                    if self.work.baseline.as_deref() == Some(id) {
                                        "● "
                                    } else {
                                        ""
                                    },
                                    name
                                );
                                if ui
                                    .add_enabled(
                                        !indexing,
                                        egui::Button::selectable(
                                            self.work.selected.as_deref() == Some(id),
                                            title,
                                        ),
                                    )
                                    .clicked()
                                {
                                    selected = Some(id.to_owned());
                                }
                            }
                            if let Some(id) = selected {
                                self.work.select(root.clone(), id);
                            }
                            if self.work.indexing_count > 0 {
                                ui.label(
                                    text.get("analysis_indexing")
                                        .replace("{count}", &self.work.indexing_count.to_string()),
                                );
                            }
                            if self.work.next_offset.is_some()
                                && ui
                                    .add_enabled(
                                        !self.work.busy(),
                                        egui::Button::new(text.get("analysis_load_more")),
                                    )
                                    .clicked()
                            {
                                self.work.action(root.clone(), "list_more");
                            }
                        });
                    egui::Grid::new("analysis_metadata").num_columns(2).show(
                        &mut columns[1],
                        |ui| {
                            for (key, value) in [
                                ("analysis_name", &mut self.work.name),
                                ("analysis_target", &mut self.work.target),
                                ("analysis_notes", &mut self.work.notes),
                                ("analysis_scene", &mut self.work.scene),
                                ("analysis_hardware", &mut self.work.hardware),
                                ("analysis_os", &mut self.work.os),
                                ("analysis_driver", &mut self.work.driver),
                                ("analysis_power_mode", &mut self.work.power_mode),
                            ] {
                                ui.label(text.get(key));
                                ui.text_edit_singleline(value);
                                ui.end_row();
                            }
                        },
                    );
                });
                ui.horizontal(|ui| {
                    ui.label(text.get("analysis_region"));
                    let selected = self.work.regions.iter().position(|region| {
                        self.work.start.parse::<f64>().ok() == region["start_ms"].as_f64()
                            && self.work.end.parse::<f64>().ok() == region["end_ms"].as_f64()
                    });
                    let title = selected
                        .and_then(|index| self.work.regions[index]["name"].as_str())
                        .unwrap_or_else(|| {
                            text.get(
                                if self.work.start.trim().is_empty()
                                    && self.work.end.trim().is_empty()
                                {
                                    "analysis_whole_capture"
                                } else {
                                    "analysis_custom_range"
                                },
                            )
                        });
                    let mut choice = None;
                    egui::ComboBox::from_id_salt("analysis_saved_region")
                        .selected_text(title)
                        .show_ui(ui, |ui| {
                            if ui
                                .selectable_label(
                                    self.work.start.trim().is_empty()
                                        && self.work.end.trim().is_empty(),
                                    text.get("analysis_whole_capture"),
                                )
                                .clicked()
                            {
                                choice = Some(None);
                            }
                            for (index, region) in self.work.regions.iter().enumerate() {
                                let Some(name) = region["name"].as_str() else {
                                    continue;
                                };
                                if ui.selectable_label(selected == Some(index), name).clicked() {
                                    choice = Some(Some(index));
                                }
                            }
                        });
                    if let Some(choice) = choice {
                        if let Some(index) = choice {
                            let region = &self.work.regions[index];
                            self.work.start = region["start_ms"]
                                .as_f64()
                                .map(|v| v.to_string())
                                .unwrap_or_default();
                            self.work.end = region["end_ms"]
                                .as_f64()
                                .map(|v| v.to_string())
                                .unwrap_or_default();
                            self.work.scene = region["name"].as_str().unwrap_or_default().into();
                        } else {
                            self.work.start.clear();
                            self.work.end.clear();
                            self.work.scene.clear();
                        }
                    }
                });
                ui.horizontal(|ui| {
                    for (key, value) in [
                        ("analysis_range_start", &mut self.work.start),
                        ("analysis_range_end", &mut self.work.end),
                        ("analysis_fps", &mut self.work.target_fps),
                    ] {
                        ui.label(text.get(key));
                        ui.add(egui::TextEdit::singleline(value).desired_width(85.0));
                    }
                });
                ui.horizontal(|ui| {
                    for (key, value) in [
                        ("analysis_process_id", &mut self.work.process_id),
                        ("analysis_stream_id", &mut self.work.stream_id),
                    ] {
                        ui.label(text.get(key));
                        ui.add(egui::TextEdit::singleline(value).desired_width(180.0));
                    }
                });
                ui.horizontal(|ui| {
                    ui.label(text.get("analysis_profile"));
                    ui.add(egui::TextEdit::singleline(&mut self.work.profile).desired_width(150.0));
                    for (key, operation) in [
                        ("analysis_load_profile", "load_profile"),
                        ("analysis_save_profile", "save_profile"),
                    ] {
                        if ui
                            .add_enabled(!self.work.busy(), egui::Button::new(text.get(key)))
                            .clicked()
                        {
                            self.work.action(root.clone(), operation);
                        }
                    }
                });
                egui::CollapsingHeader::new(text.get("analysis_sources")).show(ui, |ui| {
                    egui::Grid::new("analysis_selected_sources")
                        .num_columns(4)
                        .show(ui, |ui| {
                            for (index, key) in
                                stutter_watch::workbench::SOURCE_KEYS.iter().enumerate()
                            {
                                let mut enabled =
                                    self.work.sources.iter().any(|source| source == key);
                                if ui.checkbox(&mut enabled, text.get(key)).changed() {
                                    self.work.sources.retain(|source| source != key);
                                    if enabled {
                                        self.work.sources.push((*key).into());
                                    }
                                }
                                if index % 4 == 3 {
                                    ui.end_row();
                                }
                            }
                        });
                });
                ui.horizontal_wrapped(|ui| {
                    ui.checkbox(
                        &mut self.config.diagnostics.hard_faults,
                        text.get("analysis_hard_faults"),
                    );
                    ui.checkbox(
                        &mut self.config.diagnostics.task_delays,
                        text.get("analysis_task_delays"),
                    );
                    ui.checkbox(
                        &mut self.config.diagnostics.sensors,
                        text.get("analysis_sensors"),
                    );
                    if ui.button(text.get("analysis_apply_sources")).clicked() {
                        self.config.collection.set_flags(
                            stutter_watch::workbench::SOURCE_KEYS
                                .map(|key| self.work.sources.iter().any(|v| v == key)),
                        );
                        self.apply();
                    }
                });
                ui.horizontal_wrapped(|ui| {
                    for (key, operation) in [
                        ("analysis_run", "analyze"),
                        ("analysis_save", "save_metadata"),
                        ("analysis_compare", "compare"),
                    ] {
                        if ui
                            .add_enabled(
                                !self.work.busy() && self.work.selected.is_some(),
                                egui::Button::new(text.get(key)),
                            )
                            .clicked()
                        {
                            self.work.action(root.clone(), operation);
                        }
                    }
                    if ui.button(text.get("analysis_baseline")).clicked() {
                        self.work.baseline = self.work.selected.clone();
                    }
                    if ui
                        .add_enabled(
                            !self.work.busy() && self.work.selected.is_some(),
                            egui::Button::new(text.get("delete_capture")),
                        )
                        .clicked()
                    {
                        self.confirm_delete = true;
                    }
                    for (key, operation) in [
                        ("analysis_export_json", "export_json"),
                        ("analysis_export_md", "export_md"),
                        ("analysis_export_png", "export_png"),
                    ] {
                        if ui
                            .add_enabled(
                                !self.work.busy() && !self.work.report.is_empty(),
                                egui::Button::new(text.get(key)),
                            )
                            .clicked()
                        {
                            self.work.action(root.clone(), operation);
                        }
                    }
                });
                ui.label(text.get(if self.work.busy() {
                    "analysis_busy"
                } else {
                    "analysis_hint"
                }));
                if !self.work.error.is_empty() {
                    ui.colored_label(color(design::AMBER), &self.work.error);
                }
                if self.confirm_delete {
                    egui::Frame::default()
                        .fill(color(design::DANGER_BG))
                        .stroke(Stroke::new(1.0, color(design::DANGER)))
                        .inner_margin(8.0)
                        .show(ui, |ui| {
                            ui.label(text.get("delete_confirm_body"));
                            ui.horizontal(|ui| {
                                if ui.button(text.get("delete_capture")).clicked() {
                                    self.confirm_delete = false;
                                    self.work.action(root.clone(), "delete");
                                }
                                if ui.button(text.get("cancel")).clicked() {
                                    self.confirm_delete = false;
                                }
                            });
                        });
                }
                ui.separator();
                ui.label(text.get("analysis_graph"));
                let curves = stutter_watch::analysis_card::curves(&self.work.result);
                let max_x = curves.iter().flatten().map(|p| p.0).fold(1.0, f64::max);
                let max_y = curves.iter().flatten().map(|p| p.1).fold(1.0, f64::max);
                let (response, painter) = ui.allocate_painter(
                    egui::vec2(ui.available_width(), 150.0),
                    egui::Sense::hover(),
                );
                let area = response.rect.shrink2(egui::vec2(45.0, 16.0));
                for (index, points) in curves.iter().enumerate() {
                    let mut previous = None;
                    for &(time, value, gap) in points {
                        let next = egui::pos2(
                            area.left() + (time / max_x) as f32 * area.width(),
                            area.bottom() - (value / max_y) as f32 * area.height(),
                        );
                        if let Some(old) = previous
                            && !gap
                        {
                            painter.line_segment(
                                [old, next],
                                egui::Stroke::new(
                                    1.5,
                                    color(if index == 0 {
                                        design::BLUE
                                    } else {
                                        design::AMBER
                                    }),
                                ),
                            );
                        }
                        previous = Some(next);
                    }
                }
                painter.text(
                    area.left_top(),
                    egui::Align2::LEFT_TOP,
                    format!("{max_y:.1} ms"),
                    egui::FontId::proportional(12.0),
                    color(design::MUTED),
                );
                painter.text(
                    area.right_bottom(),
                    egui::Align2::RIGHT_BOTTOM,
                    format!("{max_x:.1} s"),
                    egui::FontId::proportional(12.0),
                    color(design::MUTED),
                );
                egui::ScrollArea::vertical()
                    .id_salt("analysis_report")
                    .max_height(280.0)
                    .show(ui, |ui| {
                        ui.add(egui::Label::new(&self.work.report).selectable(true));
                    });
            });
    }
}
