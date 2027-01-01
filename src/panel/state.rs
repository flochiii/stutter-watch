use super::*;

pub(super) fn refresh(s: &mut State) {
    // Copy only status data. The graph's 10-minute point buffer stays in place.
    let d = {
        let d = s.shared.lock().unwrap_or_else(|p| p.into_inner());
        Snapshot {
            config: d.config.clone(),
            paused: d.paused,
            latest: d.latest.clone(),
            recording: d.recording.clone(),
            observed_seconds: d.observed_seconds,
            warnings: d.warnings.clone(),
            samples: d.samples,
            game_decision: d.game_decision.clone(),
        }
    };
    if let Some((btn, _)) = s
        .controls
        .iter()
        .find(|(c, _)| unsafe { GetDlgCtrlID(*c) } == 631)
    {
        unsafe {
            let expected = usize::from(d.config.hud.enabled);
            if send(*btn, BM_GETCHECK, WPARAM(0), LPARAM(0)).0 as usize != expected {
                send(*btn, BM_SETCHECK, WPARAM(expected), LPARAM(0));
            }
        }
    }
    if let Some(button) = s
        .controls
        .iter()
        .find(|(c, _)| unsafe { GetDlgCtrlID(*c) } == 21)
        .map(|(button, _)| *button)
    {
        let label = s
            .text
            .get(if d.paused { "resume" } else { "pause" })
            .to_owned();
        let changed = window_text(button) != label;
        set_text(button, &label);
        if changed {
            unsafe {
                if let Ok(parent) = GetParent(button) {
                    layout(parent, s);
                }
            }
        }
    }
    let e = capacity::estimate(d.recording.usage.written_bytes, d.observed_seconds);
    let number = |v: Option<f64>| v.map(|v| format!("{v:.1}")).unwrap_or_else(|| "—".into());
    let mut bottom = format!(
        "{}: {} / {} MB · {}: {} MB · {} MB/{}",
        s.text.get("ordinary"),
        number(Some(d.recording.usage.ordinary_bytes as f64 / 1e6)),
        budget_text(d.config.history.ordinary_budget_bytes),
        s.text.get("protected"),
        number(Some(d.recording.usage.protected_bytes as f64 / 1e6)),
        number(e.bytes_per_hour.map(|v| v / 1e6)),
        s.text.get("unit_hour"),
    );
    if !d.recording.error.is_empty() {
        bottom = format!(
            "{} · {}",
            s.text.get("recording_error"),
            s.text.get("details_hint")
        );
    }
    set_text(s.footer, &bottom);
    if s.page == 3 {
        let autostart_on = s.shared.lock().unwrap_or_else(|p| p.into_inner()).autostart;
        unsafe {
            let _ = send(
                s.autostart_check,
                BM_SETCHECK,
                WPARAM(usize::from(autostart_on)),
                LPARAM(0),
            );
        }
        let mut preview_config = d.config.clone();
        preview_config.tray_display = unsafe { draft_tray(s) };
        let preview = crate::tray_display::tooltip(
            &preview_config,
            &s.text,
            d.latest.as_deref(),
            d.paused,
            !d.warnings.is_empty() || !d.recording.error.is_empty(),
        )
        .replace('\n', "\r\n");
        let old_height = theme::preview_height(&window_text(s.tray_preview));
        let new_height = theme::preview_height(&preview);
        let old_width = s.preview_width;
        s.preview_width = unsafe { theme::preview_width(s.tray_preview, s.font, &preview, s.dpi) };
        set_text(s.tray_preview, &preview);
        if old_height != new_height || old_width != s.preview_width {
            unsafe {
                let root = GetAncestor(s.tray_preview, GA_ROOT);
                if !root.is_invalid() {
                    layout(root, s);
                }
            }
        }
    }
    if s.page == 1 {
        let mut lines = Vec::new();
        for (i, key) in SOURCE_KEYS.iter().enumerate() {
            let selected = d.config.collection.flags()[i];
            let available = d.latest.as_ref().is_some_and(|v| match i {
                0 => v.cpu.usage_pct.is_some(),
                1 => !v.cpu.cores.is_empty(),
                2 => v.memory.total_bytes > 0,
                3 => !v.disk.devices.is_empty(),
                4 => !v.cpu.top.is_empty(),
                5 => !v.memory.top.is_empty(),
                6 => !v.disk.top.is_empty(),
                7 => v.foreground.responsive.is_some(),
                8 => v.frames.status.starts_with("active"),
                9 => !v.gpu.adapters.is_empty(),
                10 => v.gpu.adapters.iter().any(|a| a.nvml.is_some()),
                11 => v.dpc.time_pct.is_some(),
                12 => v.dpc.kernel_status == "active",
                13 => v.boot.active,
                _ => false,
            });
            let status = if !selected {
                "disabled"
            } else if available {
                "active"
            } else if i == 10 || i == 13 {
                "waiting"
            } else {
                "unknown"
            };
            set_text(s.checks[i], s.text.get(key));
            let help = format!(
                "{}{}",
                s.text.get(&format!("help_{key}")),
                if selected && !available {
                    format!(
                        "\r\n\r\n{}: {}",
                        s.text.get(status),
                        source_reason(s, &d, i)
                    )
                } else {
                    String::new()
                }
            );
            unsafe {
                update_help(s, i, &help);
            }
            if unsafe { IsWindow(Some(s.details_window)).as_bool() } {
                lines.push(format!(
                    "{}: {}{}",
                    s.text.get(key),
                    s.text.get(status),
                    if selected && !available {
                        format!(" — {}", source_reason(s, &d, i))
                    } else {
                        String::new()
                    }
                ));
            }
        }
        if unsafe { IsWindow(Some(s.details_window)).as_bool() } {
            lines.push(format!(
                "\r\n{} {} · {} {} · {}: {:.0} MB",
                d.config.sample_ms,
                s.text.get("unit_ms"),
                d.samples,
                s.text.get("samples"),
                s.text.get("free"),
                d.recording.usage.free_bytes as f64 / 1e6
            ));
            lines.extend(
                d.warnings
                    .iter()
                    .map(|w| s.text.diagnostic(w))
                    .collect::<std::collections::BTreeSet<_>>(),
            );
            if !d.recording.error.is_empty() {
                lines.push(s.text.recording_issue(&d.recording.error));
            }
            if let Some(decision) = &d.game_decision {
                lines.push(s.text.format(
                    "game_score_summary",
                    &[("score", decision.score.to_string())],
                ));
                lines.extend(
                    decision
                        .reasons
                        .iter()
                        .map(|reason| s.text.get(reason).to_owned()),
                );
            }
            unsafe {
                details_text(s.details_edit, &lines.join("\r\n"));
            }
        }
    }
}
fn source_reason<'a>(s: &'a State, d: &Snapshot, index: usize) -> &'a str {
    let access_denied = d.warnings.iter().any(|w| {
        w.contains("WIN32_ERROR(5)")
            && w.starts_with(if index == 8 {
                "Frame ETW"
            } else {
                "Kernel ETW"
            })
    });
    s.text.get(match index {
        8 | 12 if access_denied => "reason_etw_permissions",
        8 | 12 => "reason_etw",
        9 => "reason_gpu",
        10 => "reason_nvml",
        13 => "reason_boot",
        _ => "reason_missing",
    })
}
unsafe fn update_help(s: &mut State, index: usize, text: &str) {
    unsafe {
        let value = wide(text);
        if s.help_texts[index] == value {
            return;
        }
        s.help_texts[index] = value;
        if let Some(&(help, _)) = s
            .controls
            .iter()
            .find(|(c, _)| GetDlgCtrlID(*c) == 500 + index as i32)
        {
            let info = TTTOOLINFOW {
                cbSize: std::mem::size_of::<TTTOOLINFOW>() as u32,
                hwnd: GetParent(help).unwrap_or_default(),
                uId: help.0 as usize,
                lpszText: PWSTR(s.help_texts[index].as_mut_ptr()),
                ..Default::default()
            };
            send(
                s.tooltip,
                TTM_UPDATETIPTEXTW,
                WPARAM(0),
                LPARAM((&info as *const TTTOOLINFOW) as isize),
            );
        }
    }
}
pub(super) fn update_banner_ui(hwnd: HWND, s: &mut State) {
    use stutter_watch::updater::{InstallKind, UpdatePhase};
    let was_visible = unsafe { IsWindowVisible(s.banner_label).as_bool() };
    let now_visible = s.updater.banner_visible();
    let status_text = match &s.updater.phase {
        UpdatePhase::Idle => format!("v{}", env!("CARGO_PKG_VERSION")),
        UpdatePhase::Checking => s.text.get("updates_checking").to_owned(),
        UpdatePhase::UpToDate => format!(
            "v{} · {}",
            env!("CARGO_PKG_VERSION"),
            s.text.get("updates_up_to_date")
        ),
        UpdatePhase::Available(info) => s
            .text
            .format("updates_available", &[("version", info.version.clone())]),
        UpdatePhase::Downloading(_) => s.text.format(
            "updates_downloading",
            &[("percent", s.updater.progress_pct().to_string())],
        ),
        UpdatePhase::Installing(_) => s.text.get("updates_installing").to_owned(),
        UpdatePhase::Error(err) => format!("{}: {err}", s.text.get("updates_failed")),
    };
    set_text(s.update_status_label, &status_text);
    set_text(s.banner_label, &status_text);
    if let UpdatePhase::Available(info) = &s.updater.phase {
        let action_key = if info.install_kind == InstallKind::ManualOnly || info.asset_url.is_none()
        {
            "updates_open_release"
        } else {
            "updates_install"
        };
        set_text(s.banner_action, s.text.get(action_key));
    }
    unsafe {
        let _ = EnableWindow(
            s.banner_action,
            matches!(s.updater.phase, UpdatePhase::Available(_)),
        );
        let _ = EnableWindow(
            s.banner_dismiss,
            matches!(
                s.updater.phase,
                UpdatePhase::Available(_) | UpdatePhase::Error(_)
            ),
        );
        if let Some(btn) = control_by_id(s, 626) {
            let _ = EnableWindow(btn, !s.updater.is_busy());
        }
    }
    if was_visible != now_visible {
        unsafe {
            layout(hwnd, s);
        }
    }
}

pub(super) fn poll_updates(hwnd: HWND, s: &mut State) {
    use stutter_watch::updater::{InstallOutcome, UpdateEvent};
    let dismissed = s
        .shared
        .lock()
        .unwrap_or_else(|p| p.into_inner())
        .config
        .updates
        .dismissed_version
        .clone();
    if let Some(event) = s.updater.poll(&dismissed) {
        match event {
            UpdateEvent::Checked(ts) => {
                if let Err(error) =
                    s.sender
                        .try_send(Command::SaveUpdates(crate::tray::UpdateSetting::Checked(
                            ts,
                        )))
                {
                    show_config_error(hwnd, s, &error.to_string());
                }
            }
            UpdateEvent::InstallSucceeded(outcome) => {
                if matches!(
                    outcome,
                    InstallOutcome::LaunchedInstaller | InstallOutcome::RelaunchedSelf
                ) {
                    let _ = s.sender.try_send(Command::Quit);
                    unsafe {
                        let _ = DestroyWindow(hwnd);
                    }
                    return;
                }
            }
            UpdateEvent::Changed => {}
        }
    }
    update_banner_ui(hwnd, s);
}

pub(super) unsafe fn draft_tray(s: &State) -> crate::config::TrayDisplay {
    let mut flags = [false; 7];
    for (i, &c) in s.tray_checks.iter().enumerate() {
        flags[i] = unsafe { send(c, BM_GETCHECK, WPARAM(0), LPARAM(0)).0 == 1 };
    }
    let mut display = crate::config::TrayDisplay::default();
    display.set_flags(flags);
    display
}
pub(super) unsafe fn apply(s: &mut State) -> Result<()> {
    unsafe {
        let before = s
            .shared
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .config
            .clone();
        let mut config = before.clone();
        let mut flags = [false; 14];
        for (i, c) in s.checks.iter().enumerate() {
            flags[i] = send(*c, BM_GETCHECK, WPARAM(0), LPARAM(0)).0 == 1;
        }
        config.collection.set_flags(flags);
        config.history.mode = if send(s.mode, CB_GETCURSEL, WPARAM(0), LPARAM(0)).0 == 0 {
            HistoryMode::Lossless
        } else {
            HistoryMode::Summary
        };
        let mb = window_text(s.budget)
            .replace(',', ".")
            .parse::<f64>()
            .map_err(|_| anyhow::anyhow!(s.text.get("invalid_budget").to_owned()))?;
        anyhow::ensure!(
            mb.is_finite() && (1.0..=100_000.0).contains(&mb),
            "{}",
            s.text.get("invalid_budget")
        );
        config.history.ordinary_budget_bytes = (mb * 1_000_000.0).round() as u64;
        config.history.retention_hours = window_text(s.retention)
            .parse()
            .map_err(|_| anyhow::anyhow!(s.text.get("invalid_retention").to_owned()))?;
        let language = send(s.language, CB_GETCURSEL, WPARAM(0), LPARAM(0)).0 as usize;
        config.language = LANGUAGES.get(language).unwrap_or(&"en").to_string();
        config
            .validate()
            .map_err(|_| anyhow::anyhow!(s.text.get("invalid_settings").to_owned()))?;
        s.sender
            .try_send(Command::Apply(Box::new(before), Box::new(config)))
            .map_err(|_| anyhow::anyhow!(s.text.get("operation_failed").to_owned()))?;
        Ok(())
    }
}
pub(super) unsafe fn config_changed(hwnd: HWND, s: &mut State) {
    unsafe {
        let config = s
            .shared
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .config
            .clone();
        s.text = Text::new(&config.language);
        update_fonts(s);
        s.incident_rows.clear();
        let visible: Vec<_> = s
            .controls
            .iter()
            .filter(|(control, _)| IsWindowVisible(*control).as_bool())
            .map(|(control, _)| *control)
            .collect();
        send(hwnd, WM_SETREDRAW, WPARAM(0), LPARAM(0));
        for &control in &visible {
            send(control, WM_SETREDRAW, WPARAM(0), LPARAM(0));
        }
        for &(control, _) in &s.controls {
            let id = GetDlgCtrlID(control) as usize;
            let key = match id {
                10 => Some("live"),
                11 => Some("data"),
                12 => Some("incidents"),
                13 => Some("settings"),
                610 => Some("tray_choose"),
                612 => Some("apply"),
                613 => Some("tray_preview"),
                620 => Some("settings_general"),
                621 => Some("autostart"),
                622 => Some("logs"),
                623 => Some("report"),
                624 => Some("settings_updates"),
                625 => Some("updates_auto_check"),
                626 => Some("updates_check_now"),
                630 => Some("settings_hud"),
                631 => Some("hud_enabled"),
                632 => Some("hud_auto_game"),
                633 => Some("hud_graph"),
                637 => Some("hud_fps_graph"),
                634 => Some("hud_compact"),
                640 => Some("hud_show_fps"),
                641 => Some("hud_show_1pct"),
                642 => Some("hud_show_framems"),
                643 => Some("cpu_total"),
                644 => Some("gpu"),
                645 => Some("memory"),
                646 => Some("dpc"),
                702 => Some("updates_dismiss"),
                600..=606 => Some(TRAY_KEYS[id - 600]),
                20 => Some("mark"),
                21 => Some("pause"),
                22 => Some("quit"),
                40 => Some("collect_hint"),
                42 => Some("budget"),
                43 => Some("retention"),
                45 => Some("incident_hint"),
                46 => Some("history_mode"),
                47 => Some("language"),
                205 => Some("details"),
                301 => Some("import_mangohud"),
                305 => Some("analysis_workspace"),
                302 => Some("copy_summary"),
                303 => Some(if s.saved_png_until.is_some() {
                    "saved_png"
                } else {
                    "save_png"
                }),
                304 => Some("copied"),
                402 => Some("linux_read"),
                401 => Some("memory"),
                407 => Some("linux_write"),
                100..=113 => Some(SOURCE_KEYS[id - 100]),
                204 => Some("apply"),
                _ => None,
            };
            if let Some(key) = key {
                set_text(control, s.text.get(key));
            }
            if (600..=606).contains(&id) {
                send(
                    control,
                    BM_SETCHECK,
                    WPARAM(usize::from(config.tray_display.flags()[id - 600])),
                    LPARAM(0),
                );
            }
            if (100..=113).contains(&id) {
                send(
                    control,
                    BM_SETCHECK,
                    WPARAM(usize::from(config.collection.flags()[id - 100])),
                    LPARAM(0),
                );
            }
        }
        send(s.mode, CB_RESETCONTENT, WPARAM(0), LPARAM(0));
        for key in ["lossless", "summary"] {
            let text = wide(s.text.get(key));
            send(
                s.mode,
                CB_ADDSTRING,
                WPARAM(0),
                LPARAM(text.as_ptr() as isize),
            );
        }
        send(
            s.mode,
            CB_SETCURSEL,
            WPARAM(usize::from(config.history.mode == HistoryMode::Summary)),
            LPARAM(0),
        );
        set_text(s.budget, &budget_text(config.history.ordinary_budget_bytes));
        set_text(s.retention, &config.history.retention_hours.to_string());
        send(
            s.language,
            CB_SETCURSEL,
            WPARAM(
                LANGUAGES
                    .iter()
                    .position(|&l| l == config.language)
                    .unwrap_or(0),
            ),
            LPARAM(0),
        );
        send(
            s.auto_update_check,
            BM_SETCHECK,
            WPARAM(usize::from(config.updates.auto_check)),
            LPARAM(0),
        );
        refresh(s);
        update_banner_ui(hwnd, s);
        update_incident_caption(s);
        for &control in &visible {
            send(control, WM_SETREDRAW, WPARAM(1), LPARAM(0));
        }
        send(hwnd, WM_SETREDRAW, WPARAM(1), LPARAM(0));
        let _ = RedrawWindow(Some(hwnd), None, None, RDW_INVALIDATE | RDW_ALLCHILDREN);
    }
}
pub(super) unsafe fn load_incidents(s: &mut State) {
    unsafe {
        let root = s
            .shared
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .config
            .logs_dir
            .clone();
        let mut paths = crate::storage::managed_files(&root).unwrap_or_default();
        paths.retain(|(p, _, _)| {
            p.file_name().is_some_and(|n| {
                let n = n.to_string_lossy();
                n.starts_with("incident-") || n.starts_with("mangohud-")
            })
        });
        paths.sort_by_key(|(_, m, _)| std::cmp::Reverse(*m));
        paths.truncate(200);
        let present: std::collections::HashSet<_> =
            paths.iter().map(|(p, _, _)| p.clone()).collect();
        s.incident_rows.retain(|p, _| present.contains(p));
        let mut next_paths = Vec::new();
        let mut next_rows = Vec::new();
        for (path, modified, bytes) in paths {
            if let Some((old_modified, old_bytes, row)) = s.incident_rows.get(&path)
                && *old_modified == modified
                && *old_bytes == bytes
            {
                next_rows.push(row.clone());
                next_paths.push(path);
                continue;
            }
            if let Ok((name, timestamp)) = stutter_watch::mangohud::header(&path) {
                let time = chrono::DateTime::from_timestamp_millis(timestamp as i64)
                    .unwrap_or_default()
                    .with_timezone(&chrono::Local)
                    .format("%m-%d %H:%M:%S");
                let row = format!(
                    "{time}   MangoHud   {}",
                    name.chars().take(180).collect::<String>()
                );
                s.incident_rows
                    .insert(path.clone(), (modified, bytes, row.clone()));
                next_rows.push(row);
                next_paths.push(path);
            } else if let Ok(header) = crate::storage::incident_header(&path) {
                let time = chrono::DateTime::from_timestamp_millis(header.start_ms as i64)
                    .unwrap_or_default()
                    .with_timezone(&chrono::Local)
                    .format("%m-%d %H:%M:%S")
                    .to_string();
                let text = wide(&format!(
                    "{}   {}   {}   {}",
                    time,
                    header
                        .triggers
                        .iter()
                        .map(|t| s.text.get(crate::assessment::reason_key(&t.reason)))
                        .collect::<Vec<_>>()
                        .join(", "),
                    if header.protected {
                        s.text.get("protected")
                    } else {
                        ""
                    },
                    if !header.complete {
                        s.text.get("provisional")
                    } else {
                        ""
                    }
                ));
                let row: String = String::from_utf16_lossy(&text[..text.len() - 1])
                    .chars()
                    .take(2048)
                    .collect();
                s.incident_rows
                    .insert(path.clone(), (modified, bytes, row.clone()));
                next_rows.push(row);
                next_paths.push(path);
            }
        }
        if s.paths == next_paths && s.rows == next_rows {
            if !s.paths.is_empty() && send(s.list, LB_GETCURSEL, WPARAM(0), LPARAM(0)).0 < 0 {
                send(s.list, LB_SETCURSEL, WPARAM(0), LPARAM(0));
                select_incident(s);
            } else if s.incident_message.is_some() {
                select_incident(s);
            }
            return;
        }
        let selected = send(s.list, LB_GETCURSEL, WPARAM(0), LPARAM(0)).0;
        let top = send(s.list, LB_GETTOPINDEX, WPARAM(0), LPARAM(0)).0.max(0) as usize;
        let next_selected = incident_selection(&s.paths, &next_paths, selected);
        let next_top = s
            .paths
            .get(top)
            .and_then(|p| next_paths.iter().position(|n| n == p))
            .unwrap_or(top.min(next_paths.len().saturating_sub(1)));
        let next_top = if selected < 0 { 0 } else { next_top };
        let visible = IsWindowVisible(s.list).as_bool();
        if visible {
            send(s.list, WM_SETREDRAW, WPARAM(0), LPARAM(0));
        }
        send(s.list, LB_RESETCONTENT, WPARAM(0), LPARAM(0));
        for row in &next_rows {
            let row = wide(row);
            send(
                s.list,
                LB_ADDSTRING,
                WPARAM(0),
                LPARAM(row.as_ptr() as isize),
            );
        }
        s.paths = next_paths;
        s.rows = next_rows;
        if let Some(selected) = next_selected {
            send(s.list, LB_SETCURSEL, WPARAM(selected), LPARAM(0));
            select_incident(s);
        } else {
            s.incident.clear();
            s.selected_header = None;
            s.selected_insight = None;
            s.incident_message = None;
            update_incident_actions(s);
            if let Some(&(caption, _)) = s.controls.iter().find(|(c, _)| GetDlgCtrlID(*c) == 45) {
                set_text(caption, s.text.get("incident_hint"));
            }
        }
        send(s.list, LB_SETTOPINDEX, WPARAM(next_top), LPARAM(0));
        if visible {
            send(s.list, WM_SETREDRAW, WPARAM(1), LPARAM(0));
            let _ = InvalidateRect(Some(s.list), None, false);
        }
    }
}
pub(super) fn import_mangohud(config: Config, owner: usize) -> Result<Option<PathBuf>> {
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
        let dialog: IFileOpenDialog =
            CoCreateInstance(&FileOpenDialog, None, CLSCTX_INPROC_SERVER)?;
        dialog.SetOptions(FOS_FILEMUSTEXIST | FOS_FORCEFILESYSTEM | FOS_NOCHANGEDIR)?;
        dialog.SetFileTypes(&[COMDLG_FILTERSPEC {
            pszName: w!("Frame capture CSV"),
            pszSpec: w!("*.csv"),
        }])?;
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
        Ok(Some(stutter_watch::capture_import::import(
            &path,
            &config.logs_dir,
            config.history.reserve_free_bytes,
        )?))
    }
}
pub(super) fn incident_selection(
    previous: &[PathBuf],
    next: &[PathBuf],
    selected: isize,
) -> Option<usize> {
    usize::try_from(selected)
        .ok()
        .and_then(|i| previous.get(i))
        .and_then(|p| next.iter().position(|n| n == p))
        .or_else(|| (!next.is_empty()).then_some(0))
}
pub(super) unsafe fn update_incident_actions(s: &State) {
    unsafe {
        let can_copy =
            s.selected_insight.is_some() && !s.mango_view && s.incident_message.is_none();
        let can_save =
            !s.incident.is_empty() && s.saving_png.is_none() && s.incident_message.is_none();
        for &(control, _) in &s.controls {
            let id = GetDlgCtrlID(control);
            if id == 302 {
                let _ = EnableWindow(control, can_copy);
            } else if id == 303 {
                let _ = EnableWindow(control, can_save);
            }
        }
    }
}
pub(super) unsafe fn update_incident_caption(s: &State) {
    unsafe {
        if let Some(&(caption, _)) = s.controls.iter().find(|(c, _)| GetDlgCtrlID(*c) == 45) {
            let text = if s.mango_view {
                s.text.get("relative_time").to_owned()
            } else {
                s.incident_message
                    .map(|key| s.text.get(key).to_owned())
                    .unwrap_or_else(|| {
                        s.selected_insight
                            .as_ref()
                            .map(|insight| {
                                crate::incident_analysis::format_panel_summary(
                                    insight, &s.text, "\r\n",
                                )
                            })
                            .unwrap_or_else(|| s.text.get("incident_hint").to_owned())
                    })
            };
            set_text(caption, &text);
        }
    }
}
pub(super) unsafe fn select_incident(s: &mut State) {
    unsafe {
        let config = s
            .shared
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .config
            .clone();
        let selected = send(s.list, LB_GETCURSEL, WPARAM(0), LPARAM(0)).0 as usize;
        s.incident.clear();
        s.selected_header = None;
        s.selected_insight = None;
        s.mango_view = false;
        s.incident_message = None;
        if let Some(path) = s.paths.get(selected) {
            let mut records = Vec::new();
            let result = crate::report::read_records(path, |r| {
                match &r {
                    Record::Sample(sample) if s.incident.len() < 6002 => {
                        s.incident.push(Point::from_sample(sample, &config));
                    }
                    Record::Incident(h) => s.selected_header = Some(h.clone()),
                    Record::ExternalLog { .. } => s.mango_view = true,
                    Record::ExternalFrame {
                        elapsed_ns,
                        fps,
                        frametime_ms,
                    } => {
                        let mut values = [None; 10];
                        values[3] = Some(*frametime_ms);
                        values[4] = Some(*fps);
                        s.incident.push(Point {
                            ts: elapsed_ns / 1_000_000,
                            values,
                            alerts: if *frametime_ms > config.frame_ms {
                                crate::assessment::PRESENT
                            } else {
                                0
                            },
                            span_ms: 100,
                        });
                        stutter_watch::mangohud::reduce(&mut s.incident);
                    }
                    _ => {}
                }
                if matches!(r, Record::Incident(_) | Record::Sample(_)) && records.len() < 6005 {
                    records.push(r);
                }
            });
            s.incident_message = if result.is_err() {
                Some("incident_unreadable")
            } else if s.incident.is_empty() {
                Some("incident_no_samples")
            } else {
                if !s.mango_view {
                    s.selected_insight =
                        Some(crate::incident_analysis::analyze_records(&records, &config));
                }
                None
            };
        }
        update_incident_actions(s);
        update_incident_caption(s);
        let parent = GetParent(s.list).unwrap_or_default();
        if !parent.is_invalid() {
            layout(parent, s);
        }
    }
}
pub(super) fn copy_to_clipboard(owner: HWND, text: &str) -> Result<()> {
    use windows::Win32::System::{DataExchange::*, Memory::*};
    const CF_UNICODETEXT: u32 = 13;
    let utf16 = wide(text);
    let bytes = utf16.len() * std::mem::size_of::<u16>();
    unsafe {
        OpenClipboard(Some(owner))?;
        let copy_result = (|| -> Result<()> {
            EmptyClipboard()?;
            let mem = GlobalAlloc(GMEM_MOVEABLE, bytes)?;
            let ptr = GlobalLock(mem);
            if ptr.is_null() {
                let _ = GlobalFree(Some(mem));
                anyhow::bail!("GlobalLock failed");
            }
            std::ptr::copy_nonoverlapping(utf16.as_ptr(), ptr.cast::<u16>(), utf16.len());
            let _ = GlobalUnlock(mem);
            if SetClipboardData(CF_UNICODETEXT, Some(HANDLE(mem.0))).is_err() {
                let _ = GlobalFree(Some(mem));
                anyhow::bail!("SetClipboardData failed");
            }
            Ok(())
        })();
        let _ = CloseClipboard();
        copy_result
    }
}
pub(super) unsafe fn poll_save_png_and_timers(hwnd: HWND, s: &mut State) {
    unsafe {
        let mut relayout = false;
        if let Some(receiver) = &s.saving_png
            && let Ok(result) = receiver.try_recv()
        {
            s.saving_png = None;
            if let Some((bmp, _, _)) = s.card_preview.take() {
                let _ = DeleteObject(HGDIOBJ(bmp.0));
                relayout = true;
            }
            update_incident_actions(s);
            match result {
                Ok(Some(_)) => {
                    s.saved_png_until =
                        Some(std::time::Instant::now() + std::time::Duration::from_secs(2));
                    if let Ok(btn) = GetDlgItem(Some(hwnd), 303) {
                        set_text(btn, s.text.get("saved_png"));
                        relayout = true;
                    }
                }
                Ok(None) => {}
                Err(e) => {
                    let message = wide(&format!("{}\n\n{e:#}", s.text.get("operation_failed")));
                    let _ = MessageBoxW(
                        Some(hwnd),
                        PCWSTR(message.as_ptr()),
                        PCWSTR(wide(crate::branding::NAME).as_ptr()),
                        MB_OK | MB_ICONERROR,
                    );
                }
            }
        }
        let now = std::time::Instant::now();
        if s.copied_until.is_some_and(|until| now >= until) {
            s.copied_until = None;
            relayout = true;
        }
        if s.saved_png_until.is_some_and(|until| now >= until) {
            s.saved_png_until = None;
            if let Ok(btn) = GetDlgItem(Some(hwnd), 303) {
                set_text(btn, s.text.get("save_png"));
                relayout = true;
            }
        }
        if relayout {
            layout(hwnd, s);
        }
    }
}

pub(super) fn show_config_error(hwnd: HWND, s: &State, error: &str) {
    let message = wide(error);
    let title = wide(s.text.get("operation_failed"));
    unsafe {
        let _ = MessageBoxW(
            Some(hwnd),
            PCWSTR(message.as_ptr()),
            PCWSTR(title.as_ptr()),
            MB_OK | MB_ICONERROR,
        );
    }
}

pub(super) fn submit_config(
    hwnd: HWND,
    s: &State,
    before: crate::config::Config,
    after: crate::config::Config,
) {
    let result = after.validate().and_then(|()| {
        s.sender
            .try_send(Command::Apply(Box::new(before), Box::new(after)))
            .map_err(anyhow::Error::new)
    });
    if let Err(error) = result {
        show_config_error(hwnd, s, &format!("{error:#}"));
    }
}

pub(super) fn queue_slider_config(
    hwnd: HWND,
    s: &mut State,
    before: crate::config::Config,
    after: crate::config::Config,
) {
    if let Err(error) = after.validate() {
        show_config_error(hwnd, s, &format!("{error:#}"));
        return;
    }
    match s.sender.try_send(Command::Apply(
        Box::new(before.clone()),
        Box::new(after.clone()),
    )) {
        Ok(()) => s.pending_slider = None,
        Err(std::sync::mpsc::TrySendError::Full(_)) => {
            s.pending_slider = Some((before, after));
        }
        Err(err @ std::sync::mpsc::TrySendError::Disconnected(_)) => {
            show_config_error(hwnd, s, &err.to_string());
        }
    }
}
