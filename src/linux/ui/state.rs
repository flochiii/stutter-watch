use super::*;

impl App {
    pub(super) fn action(&self, command: &str) {
        let path = self.path.clone();
        let command = command.to_owned();
        let errors = self.error.clone();
        std::thread::spawn(move || {
            if let Err(e) = rpc(&path, &command) {
                *errors.lock().unwrap_or_else(|p| p.into_inner()) = e.to_string();
            }
        });
    }
    pub(super) fn scan(&mut self) {
        if self.last_scan.elapsed() < Duration::from_secs(2) {
            return;
        }
        self.last_scan = Instant::now();
        let mut files =
            stutter_watch::storage::managed_files(&self.config.logs_dir).unwrap_or_default();
        files.retain(|(p, _, _)| {
            p.parent()
                .is_some_and(|p| p.ends_with("incidents") || p.ends_with("protected"))
        });
        files.sort_by_key(|(_, m, _)| std::cmp::Reverse(*m));
        files.truncate(200);
        let next: Vec<_> = files
            .into_iter()
            .map(|(p, _, _)| {
                let name = p
                    .file_name()
                    .unwrap_or_default()
                    .to_string_lossy()
                    .into_owned();
                (p, name)
            })
            .collect();
        if self.entries != next {
            self.entries = next;
        }
        if self.selected.is_none()
            && let Some((path, _)) = self.entries.first()
        {
            self.select(path.clone());
        }
        if self.pending.is_none()
            && let Some(path) = self.selected.clone()
        {
            let modified = path.metadata().ok().and_then(|m| m.modified().ok());
            if modified != self.selected_modified {
                self.select(path);
            }
        }
    }
    pub(super) fn select(&mut self, path: PathBuf) {
        self.selected = Some(path.clone());
        self.selected_modified = path.metadata().ok().and_then(|m| m.modified().ok());
        let c = self.config.clone();
        let (tx, rx) = std::sync::mpsc::channel();
        self.pending = Some(rx);
        std::thread::spawn(move || {
            let result = (|| {
                let mut points = Vec::new();
                let mut mango = false;
                let mut header = None;
                let mut records = Vec::new();
                stutter_watch::report::read_records(&path, |r| {
                    match &r {
                        Record::Sample(s) => points.push(Point::from_sample(s, &c)),
                        Record::ExternalLog { .. } => mango = true,
                        Record::Incident(value) => header = Some(value.clone()),
                        Record::ExternalFrame {
                            elapsed_ns,
                            fps,
                            frametime_ms,
                        } => {
                            let mut values = [None; 9];
                            values[0] = Some(*fps);
                            values[2] = Some(*frametime_ms);
                            points.push(Point {
                                ts: elapsed_ns / 1_000_000,
                                values,
                                alerts: if *frametime_ms > c.frame_ms {
                                    stutter_watch::assessment::PRESENT
                                } else {
                                    0
                                },
                            });
                        }
                        _ => {}
                    }
                    if matches!(r, Record::Incident(_) | Record::Sample(_)) && records.len() < 6005
                    {
                        records.push(r);
                    }
                    if points.len() > 6002 {
                        let mut reduced = Vec::new();
                        for chunk in points.chunks(4) {
                            let min = chunk
                                .iter()
                                .min_by(|a, b| {
                                    a.values[2]
                                        .unwrap_or(0.0)
                                        .total_cmp(&b.values[2].unwrap_or(0.0))
                                })
                                .unwrap();
                            let max = chunk
                                .iter()
                                .max_by(|a, b| {
                                    a.values[2]
                                        .unwrap_or(0.0)
                                        .total_cmp(&b.values[2].unwrap_or(0.0))
                                })
                                .unwrap();
                            if min.ts <= max.ts {
                                reduced.push(min.clone());
                                if min.ts != max.ts {
                                    reduced.push(max.clone());
                                }
                            } else {
                                reduced.push(max.clone());
                                reduced.push(min.clone());
                            }
                        }
                        points = reduced;
                    }
                })?;
                let insight = (!mango)
                    .then(|| stutter_watch::incident_analysis::analyze_records(&records, &c));
                Ok(Capture {
                    points,
                    mango,
                    header,
                    insight,
                })
            })();
            let _ = tx.send(result);
        });
    }
    pub(super) fn apply(&mut self) {
        match self.config.save(&self.path) {
            Ok(()) => self.action("apply"),
            Err(e) => *self.error.lock().unwrap_or_else(|p| p.into_inner()) = e.to_string(),
        }
    }
    pub(super) fn apply_tray(&mut self) {
        match Config::load(&self.path).and_then(|mut c| {
            c.tray_display = self.config.tray_display.clone();
            c.hud = self.config.hud.clone();
            c.collection.rate_mode = self.config.collection.rate_mode;
            c.collection.game_sample_ms = self.config.collection.game_sample_ms;
            c.save(&self.path)
        }) {
            Ok(()) => self.action("apply_tray"),
            Err(e) => *self.error.lock().unwrap_or_else(|p| p.into_inner()) = e.to_string(),
        }
    }
    pub(super) fn save_updates(&mut self) {
        if let Err(e) = Config::load(&self.path).and_then(|mut c| {
            c.updates = self.config.updates.clone();
            c.save(&self.path)
        }) {
            *self.error.lock().unwrap_or_else(|p| p.into_inner()) = e.to_string();
        }
    }
    pub(super) fn import_mangohud(&mut self) {
        let (tx, rx) = std::sync::mpsc::channel();
        self.importing = Some(rx);
        let config = self.config.clone();
        std::thread::spawn(move || {
            let result = (|| -> Result<Option<PathBuf>> {
                let runtime = tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .build()?;
                let selected = runtime.block_on(async {
                    ashpd::desktop::file_chooser::OpenFileRequest::default()
                        .title(Some("Frame capture CSV"))
                        .multiple(Some(false))
                        .send()
                        .await?
                        .response()
                });
                let selected = match selected {
                    Ok(value) => value,
                    Err(e) if e.to_string().to_lowercase().contains("cancel") => return Ok(None),
                    Err(e) => return Err(e.into()),
                };
                let uri = selected.uris().first().context("No file selected")?;
                let path = url::Url::parse(uri.as_str())?
                    .to_file_path()
                    .map_err(|_| anyhow::anyhow!("Select a local CSV file"))?;
                Ok(Some(stutter_watch::capture_import::import(
                    &path,
                    &config.logs_dir,
                    config.history.reserve_free_bytes,
                )?))
            })();
            let _ = tx.send(result);
        });
    }
    pub(super) fn save_png(&mut self, title: String, default_name: String) {
        let (tx, rx) = std::sync::mpsc::channel();
        self.saving_png = Some(rx);
        std::thread::spawn(move || {
            let result = (|| -> Result<Option<PathBuf>> {
                let runtime = tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .build()?;
                let selected = runtime.block_on(async {
                    ashpd::desktop::file_chooser::SaveFileRequest::default()
                        .title(Some(title.as_str()))
                        .current_name(Some(default_name.as_str()))
                        .send()
                        .await?
                        .response()
                });
                let selected = match selected {
                    Ok(value) => value,
                    Err(e) if e.to_string().to_lowercase().contains("cancel") => return Ok(None),
                    Err(e) => return Err(e.into()),
                };
                let uri = selected.uris().first().context("No file selected")?;
                let path = url::Url::parse(uri.as_str())?
                    .to_file_path()
                    .map_err(|_| anyhow::anyhow!("Select a local PNG path"))?;
                Ok(Some(path))
            })();
            let _ = tx.send(result);
        });
    }
    pub(super) fn update_status_text(&self, t: &Text) -> String {
        use stutter_watch::updater::UpdatePhase;
        match &self.updater.phase {
            UpdatePhase::Idle => format!("v{}", env!("CARGO_PKG_VERSION")),
            UpdatePhase::Checking => t.get("updates_checking").to_owned(),
            UpdatePhase::UpToDate => {
                format!(
                    "v{} · {}",
                    env!("CARGO_PKG_VERSION"),
                    t.get("updates_up_to_date")
                )
            }
            UpdatePhase::Available(info) => {
                t.format("updates_available", &[("version", info.version.clone())])
            }
            UpdatePhase::Downloading(_) => t.format(
                "updates_downloading",
                &[("percent", self.updater.progress_pct().to_string())],
            ),
            UpdatePhase::Installing(_) => t.get("updates_installing").to_owned(),
            UpdatePhase::Error(err) => format!("{}: {err}", t.get("updates_failed")),
        }
    }
}
