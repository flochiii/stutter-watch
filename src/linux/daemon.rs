use super::*;
use std::{
    os::unix::net::UnixListener,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
};
use stutter_watch::{detector::Detector, recorder::Recorder};
static STOP: AtomicBool = AtomicBool::new(false);
extern "C" fn stop_signal(_: libc::c_int) {
    STOP.store(true, Ordering::Relaxed);
}
pub type Shared = Arc<Mutex<Snapshot>>;

struct ServerShutdownGuard {
    running: Arc<AtomicBool>,
    server: Option<std::thread::JoinHandle<()>>,
}

impl ServerShutdownGuard {
    fn new(running: Arc<AtomicBool>, server: std::thread::JoinHandle<()>) -> Self {
        Self {
            running,
            server: Some(server),
        }
    }

    fn join(&mut self) -> std::thread::Result<()> {
        self.server
            .take()
            .map_or(Ok(()), std::thread::JoinHandle::join)
    }
}

impl Drop for ServerShutdownGuard {
    fn drop(&mut self) {
        self.running.store(false, Ordering::Relaxed);
        if let Some(server) = self.server.take() {
            let _ = server.join();
        }
    }
}

pub fn run(config: Config, path: &Path, seconds: Option<u64>, no_tray: bool) -> Result<()> {
    let lock = std::fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .read(true)
        .write(true)
        .open(runtime(path)?.with_extension("lock"))?;
    lock.try_lock().context("Recorder already running")?;
    stutter_watch::startup::begin(path);
    let endpoint = socket(path, false)?;
    if endpoint.exists() {
        std::fs::remove_file(&endpoint)?;
    }
    let listener = UnixListener::bind(&endpoint)?;
    listener.set_nonblocking(true)?;
    let shared = Arc::new(Mutex::new(Snapshot {
        observed_seconds: 0.0,
        config: config.clone(),
        latest: None,
        points: Vec::new(),
        recording: Status::default(),
        paused: false,
        integrations: Default::default(),
        error: String::new(),
        game_active: false,
        history_generation: 0,
        history_cursor: 0,
        history_reset: false,
        history_more: false,
    }));
    let history = Arc::new(Mutex::new(super::history_stream::History::new(
        now_ms() ^ ((std::process::id() as u64) << 32),
    )));
    let recorder_ready = Arc::new(AtomicBool::new(false));
    let server_recorder_ready = recorder_ready.clone();
    let (tx, rx) = std::sync::mpsc::sync_channel::<(
        String,
        std::sync::mpsc::Sender<Result<serde_json::Value>>,
    )>(16);
    let running = Arc::new(AtomicBool::new(true));
    let alive = running.clone();
    let state = shared.clone();
    let history_reader = history.clone();
    let server = std::thread::spawn(move || {
        while alive.load(Ordering::Relaxed) {
            match listener.accept() {
                Ok((mut socket, _)) => {
                    let _ = socket.set_read_timeout(Some(Duration::from_millis(200)));
                    let _ = socket.set_write_timeout(Some(Duration::from_secs(2)));
                    let mut bytes = Vec::new();
                    if std::io::Read::by_ref(&mut socket)
                        .take(64 * 1024 + 1)
                        .read_to_end(&mut bytes)
                        .is_err()
                    {
                        continue;
                    }
                    if bytes.len() > 64 * 1024 {
                        let _ = serde_json::to_writer(
                            &mut socket,
                            &serde_json::json!({"error":"Recorder request exceeds 64 KiB"}),
                        );
                        continue;
                    }
                    let request = String::from_utf8_lossy(&bytes);
                    let reply = if request == "ping" {
                        if server_recorder_ready.load(Ordering::Acquire) {
                            serde_json::json!({"ok":true})
                        } else {
                            serde_json::json!({"error":"Recorder is not ready"})
                        }
                    } else if request == "status" {
                        let snapshot = state.lock().unwrap_or_else(|p| p.into_inner()).clone();
                        serde_json::to_value(snapshot).unwrap_or_default()
                    } else if request.starts_with("snapshot2 ") {
                        let fields: Vec<_> = request.split_whitespace().collect();
                        match fields.as_slice() {
                            [_, generation, cursor] => {
                                match (generation.parse::<u64>(), cursor.parse::<u64>()) {
                                    (Ok(generation), Ok(cursor)) => {
                                        let mut snapshot =
                                            state.lock().unwrap_or_else(|p| p.into_inner()).clone();
                                        let page = history_reader
                                            .lock()
                                            .unwrap_or_else(|p| p.into_inner())
                                            .page(generation, cursor);
                                        snapshot.points = page.points;
                                        snapshot.history_generation = page.generation;
                                        snapshot.history_cursor = page.cursor;
                                        snapshot.history_reset = page.reset;
                                        snapshot.history_more = page.more;
                                        serde_json::to_value(snapshot).unwrap_or_default()
                                    }
                                    _ => serde_json::json!({"error":"Invalid history cursor"}),
                                }
                            }
                            _ => {
                                serde_json::json!({"error":"Expected snapshot2 GENERATION CURSOR"})
                            }
                        }
                    } else if request.starts_with("snapshot ") {
                        let since = request
                            .trim_start_matches("snapshot ")
                            .trim()
                            .parse::<u64>()
                            .unwrap_or(0);
                        let mut s = state.lock().unwrap_or_else(|p| p.into_inner()).clone();
                        s.points = history_reader
                            .lock()
                            .unwrap_or_else(|p| p.into_inner())
                            .legacy_since(since);
                        serde_json::to_value(s).unwrap_or_default()
                    } else {
                        let (reply_tx, reply_rx) = std::sync::mpsc::channel();
                        match tx.try_send((request.into_owned(), reply_tx)) {
                            Ok(()) => match reply_rx.recv_timeout(Duration::from_secs(3)) {
                                Ok(Ok(value)) => value,
                                Ok(Err(e)) => serde_json::json!({"error":e.to_string()}),
                                _ => serde_json::json!({"error":"Recorder control timeout"}),
                            },
                            Err(_) => serde_json::json!({"error":"Recorder control queue is full"}),
                        }
                    };
                    let _ = serde_json::to_writer(&mut socket, &reply);
                }
                Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                    std::thread::sleep(Duration::from_millis(15))
                }
                Err(_) => break,
            }
        }
    });
    let mut server = ServerShutdownGuard::new(running.clone(), server);
    stutter_watch::startup::phase("ipc.ready");
    unsafe {
        libc::signal(
            libc::SIGTERM,
            stop_signal as *const () as libc::sighandler_t,
        );
        libc::signal(libc::SIGINT, stop_signal as *const () as libc::sighandler_t);
    }
    let mut c = config;
    super::keystore::ensure_log_key(&c.logs_dir);
    stutter_watch::diag_log::init(&c.logs_dir);
    stutter_watch::diag_log::install_panic_hook();
    stutter_watch::diag_log::info("recorder", "Linux daemon initialized");
    let mut store = Recorder::new(&c)?;
    stutter_watch::updater::confirm_appimage_update_startup()
        .context("Could not confirm AppImage startup after recorder initialization")?;
    recorder_ready.store(true, Ordering::Release);
    let mut detector = Detector::new(&c);
    let mut sampler = stutter_watch::procfs::Procfs::new(
        "/proc".into(),
        "/sys".into(),
        unsafe { libc::sysconf(libc::_SC_CLK_TCK) }.max(1) as u64,
        unsafe { libc::sysconf(libc::_SC_PAGESIZE) }.max(1) as u64,
    );
    let mut gpu = super::gpu::Collector::new();
    let integration_stop = running.clone();
    super::integrations::start(
        path.to_path_buf(),
        shared.clone(),
        integration_stop,
        !no_tray && seconds.is_none(),
        seconds.is_none(),
    );
    let cleanup_state = shared.clone();
    let cleanup_running = running.clone();
    std::thread::spawn(move || {
        while cleanup_running.load(Ordering::Relaxed) {
            let root = cleanup_state
                .lock()
                .unwrap_or_else(|p| p.into_inner())
                .config
                .logs_dir
                .clone();
            let result = stutter_watch::workflow::maintain_exports(&root);
            let mut state = cleanup_state.lock().unwrap_or_else(|p| p.into_inner());
            match result {
                Ok(_) => {
                    state.integrations.remove("exports");
                }
                Err(error) => {
                    state.integrations.insert(
                        "exports".into(),
                        format!("Internal export cleanup failed: {error:#}"),
                    );
                }
            }
            drop(state);
            let until = Instant::now() + Duration::from_secs(3600);
            while cleanup_running.load(Ordering::Relaxed) && Instant::now() < until {
                std::thread::sleep(Duration::from_secs(1));
            }
        }
    });
    let restore = restore(&c);
    for point in restore.unwrap_or_default() {
        history
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .push(point);
    }
    let start = Instant::now();
    let mut observed_start = Instant::now();
    let mut previous = now_ms();
    let mut flush = Instant::now();
    let mut batch = Vec::new();
    let mut count = 0usize;
    let mut paused = false;
    let mut game_tracker = stutter_watch::dashboard::GameActivityTracker::default();
    store.append(Record::Session {
        ts_ms: now_ms(),
        version: env!("CARGO_PKG_VERSION").into(),
        warnings: Vec::new(),
        pid: std::process::id(),
        elevated: unsafe { libc::geteuid() } == 0,
        sample_ms: c.sample_ms,
        flush_seconds: c.flush_seconds,
        detailed_logs: c.history.mode == stutter_watch::config::HistoryMode::Lossless,
    });
    stutter_watch::startup::phase("recorder.running");
    if seconds.is_none() {
        supervise_hud(path.to_path_buf(), shared.clone(), running.clone());
    }
    while !STOP.load(Ordering::Relaxed)
        && !seconds.is_some_and(|s| start.elapsed() >= Duration::from_secs(s))
    {
        let tick = Instant::now();
        while let Ok((command, reply)) = rx.try_recv() {
            let result = (|| -> Result<serde_json::Value> {
                // Older clients load a file before asking to apply it. Normalize
                // their request to the same owner transaction used by the UI.
                let command = if command == "apply" || command == "apply_tray" {
                    let loaded = Config::read_existing(path)?;
                    let mut after = c.clone();
                    if command == "apply" {
                        after = loaded;
                    } else {
                        after.tray_display = loaded.tray_display;
                        after.tray = loaded.tray;
                        after.hud = loaded.hud;
                        after.collection.rate_mode = loaded.collection.rate_mode;
                        after.collection.game_sample_ms = loaded.collection.game_sample_ms;
                        after.language = loaded.language;
                    }
                    format!(
                        "apply_patch {}",
                        serde_json::json!({"before":c,"after":after})
                    )
                } else {
                    command
                };
                match command.as_str() {
                    "shutdown" => STOP.store(true, Ordering::Relaxed),
                    "mark" => {
                        if detector.mark("manual")
                            && let Some(p) = &detector.pending
                        {
                            store.incident(p);
                        }
                    }
                    "pause" => {
                        paused = !paused;
                        store.append(Record::Event {
                            ts_ms: now_ms(),
                            name: "pause".into(),
                            detail: paused.to_string(),
                        });
                        history
                            .lock()
                            .unwrap_or_else(|p| p.into_inner())
                            .push(Point {
                                ts: now_ms(),
                                values: [None; 9],
                                alerts: 0,
                            });
                        if paused {
                            sampler.pause();
                            detector.shutdown_snapshot();
                            detector.clear_history();
                        }
                    }
                    "show" => open_panel(path)?,
                    request if request.starts_with("apply_patch ") => {
                        #[derive(Deserialize)]
                        #[serde(deny_unknown_fields)]
                        struct Edit {
                            before: Config,
                            after: Config,
                        }
                        let edit: Edit =
                            serde_json::from_str(request.trim_start_matches("apply_patch "))?;
                        let next =
                            stutter_watch::config::ConfigPatch::between(&edit.before, &edit.after)?
                                .apply_to(&c)?;
                        let storage_changed = next.requires_storage_reconfigure(&c)?;
                        let policy_changed = sampling_policy(&next)? != sampling_policy(&c)?;
                        if storage_changed {
                            store.prepare_configure(&next)?;
                        }
                        if let Err(error) = next.save(path) {
                            if storage_changed {
                                store
                                    .cancel_configure()
                                    .context("Could not cancel rejected writer configuration")?;
                            }
                            return Err(error);
                        }
                        let commit = (|| -> Result<()> {
                            if policy_changed {
                                detector.shutdown_snapshot();
                                while let Some(pending) = detector.take_ready(true) {
                                    store.incident(&pending);
                                }
                                store.samples(std::mem::take(&mut batch));
                                store.barrier()?;
                            }
                            if storage_changed {
                                store.commit_configure()?;
                            }
                            Ok(())
                        })();
                        if let Err(error) = commit {
                            if storage_changed {
                                let _ = store.cancel_configure();
                            }
                            c.save(path).context("Writer commit failed and previous configuration could not be restored")?;
                            return Err(error);
                        }
                        c = next;
                        if policy_changed {
                            sampler.pause();
                            observed_start = Instant::now();
                            detector = Detector::new(&c);
                        }
                        let mut state = shared.lock().unwrap_or_else(|p| p.into_inner());
                        state.config = c.clone();
                        state.recording = store.status();
                        return Ok(serde_json::json!({"ok":true,"config":c}));
                    }
                    _ => anyhow::bail!("Unknown recorder command"),
                };
                Ok(serde_json::json!({"ok":true}))
            })();
            let _ = reply.send(result);
        }
        let next_sleep_ms = if !paused {
            let wall = now_ms();
            let interval = wall.saturating_sub(previous);
            previous = wall;
            let mut sample = sampler.collect(&c, start.elapsed().as_millis() as u64, interval);
            sample.interactive = super::integrations::interactive();
            if c.collection.gpu_source() {
                sample.gpu = gpu.collect(&c, &mut sample.source_status);
            }
            sample.collection_ms = tick.elapsed().as_secs_f64() * 1000.0;
            let sample = Arc::new(sample);
            history
                .lock()
                .unwrap_or_else(|p| p.into_inner())
                .push(Point::from_sample(&sample, &c));
            if detector.push(sample.clone())
                && let Some(p) = &detector.pending
            {
                store.incident(p);
            }
            while let Some(p) = detector.take_ready(false) {
                store.incident(&p);
            }
            batch.push(sample.clone());
            count += 1;
            let mut snapshot = shared.lock().unwrap_or_else(|p| p.into_inner());
            snapshot.latest = Some((*sample).clone());
            snapshot.observed_seconds = observed_start.elapsed().as_secs_f64();
            snapshot.recording = store.status();
            snapshot.config = c.clone();
            snapshot.paused = paused;
            let was_active = game_tracker.game_active;
            let (game_now, decision) = update_linux_game_activity(
                &mut game_tracker,
                &sample,
                &c,
                &mut snapshot.integrations,
            );
            if was_active != game_now {
                stutter_watch::diag_log::info(
                    "game_activity",
                    &format!("active={game_now}; {}", decision.diagnostic_summary()),
                );
            }
            snapshot.game_active = game_now;
            game_tracker.effective_sample_ms(&c)
        } else {
            shared.lock().unwrap_or_else(|p| p.into_inner()).paused = true;
            previous = now_ms();
            c.sample_ms
        };
        if batch.len() >= 64 || flush.elapsed() >= Duration::from_secs(c.flush_seconds) {
            store.samples(std::mem::take(&mut batch));
            flush = Instant::now();
        }
        std::thread::sleep(Duration::from_millis(next_sleep_ms).saturating_sub(tick.elapsed()));
    }
    detector.shutdown_snapshot();
    while let Some(p) = detector.take_ready(true) {
        store.incident(&p);
    }
    store.samples(batch);
    store.barrier()?;
    running.store(false, Ordering::Relaxed);
    let _ = server.join();
    let _ = std::fs::remove_file(endpoint);
    if seconds.is_some() {
        let mut records = 0;
        let mut malformed = 0;
        for (file, _, _) in stutter_watch::storage::managed_files(&c.logs_dir)? {
            malformed += stutter_watch::report::read_records(&file, |_| records += 1)?;
        }
        let status = store.status();
        let receipt = serde_json::json!({"samples":count,"records_validated":records,"malformed_records":malformed,"omitted_jobs":status.omitted_jobs,"recording_error":status.error});
        std::fs::write(
            c.logs_dir.join("self-test-last.json"),
            serde_json::to_vec_pretty(&receipt)?,
        )?;
        println!("{receipt}");
        ensure!(
            count >= 2 && malformed == 0 && status.omitted_jobs == 0 && status.error.is_empty(),
            "Self-test did not complete cleanly"
        );
    }
    Ok(())
}
fn sampling_policy(config: &Config) -> Result<serde_json::Value> {
    let mut policy = serde_json::to_value(config)?;
    let object = policy
        .as_object_mut()
        .context("Configuration is not an object")?;
    for key in [
        "hud",
        "tray_display",
        "updates",
        "language",
        "tray",
        "autostart_elevated",
        "hotkey",
    ] {
        object.remove(key);
    }
    if let Some(linux) = object
        .get_mut("linux")
        .and_then(serde_json::Value::as_object_mut)
    {
        linux.remove("global_shortcut");
    }
    Ok(policy)
}

fn supervise_hud(path: PathBuf, shared: Shared, running: Arc<AtomicBool>) {
    std::thread::spawn(move || {
        let mut attempts = 0;
        while running.load(Ordering::Relaxed) {
            let enabled = {
                let state = shared.lock().unwrap_or_else(|p| p.into_inner());
                state.config.hud.enabled || state.config.hud.auto_show_in_game
            };
            if enabled {
                let value = match ensure_hud_host(&path) {
                    Ok(true) if std::env::var_os("WAYLAND_DISPLAY").is_some() => {
                        attempts = 0;
                        "linux_hud_wayland_limit"
                    }
                    Ok(true) => {
                        attempts = 0;
                        "active"
                    }
                    Ok(false) => {
                        attempts += 1;
                        if attempts <= 6 {
                            "linux_hud_starting"
                        } else {
                            "linux_hud_unavailable"
                        }
                    }
                    Err(_) => "linux_hud_unavailable",
                };
                shared
                    .lock()
                    .unwrap_or_else(|p| p.into_inner())
                    .integrations
                    .insert("hud".into(), value.into());
            }
            for _ in 0..10 {
                if !running.load(Ordering::Relaxed) {
                    return;
                }
                std::thread::sleep(Duration::from_millis(500));
            }
        }
    });
}

#[cfg(test)]
mod policy_tests {
    use super::*;
    #[test]
    fn cosmetic_edits_do_not_reset_capture_policy() {
        let original = Config::default();
        let mut updated = original.clone();
        updated.hud.enabled = !updated.hud.enabled;
        updated.updates.last_checked_epoch_s = 123;
        updated.tray = !updated.tray;
        assert_eq!(
            sampling_policy(&original).unwrap(),
            sampling_policy(&updated).unwrap()
        );
        updated.sample_ms += 100;
        assert_ne!(
            sampling_policy(&original).unwrap(),
            sampling_policy(&updated).unwrap()
        );
    }
}

pub fn restore(c: &Config) -> Result<Vec<Point>> {
    let end = now_ms();
    let cutoff = end.saturating_sub(600_000);
    let mut files = stutter_watch::storage::managed_files(&c.logs_dir)?;
    files.retain(|(p, _, _)| p.parent() == Some(c.logs_dir.as_path()));
    files.sort_by_key(|(_, m, _)| std::cmp::Reverse(*m));
    let mut points = std::collections::BTreeMap::new();
    let mut bytes = 0;
    for (path, _, size) in files.into_iter().take(2048) {
        bytes += size;
        if bytes > 64 * 1024 * 1024 {
            break;
        }
        stutter_watch::report::read_records(&path, |r| match r {
            Record::Sample(s) if s.ts_ms >= cutoff && s.ts_ms <= end => {
                points.insert(s.ts_ms, Point::from_sample(&s, c));
            }
            Record::Summary(s) if s.end_ms >= cutoff => {
                for p in summary_points(&s, c) {
                    points
                        .entry(p.ts)
                        .and_modify(|old: &mut Point| {
                            old.alerts |= p.alerts;
                            for (old, new) in old.values.iter_mut().zip(p.values) {
                                if new.is_some() {
                                    *old = new;
                                }
                            }
                        })
                        .or_insert(p);
                }
            }
            Record::Event { ts_ms, name, .. } if name == "pause" && ts_ms >= cutoff => {
                points.insert(
                    ts_ms,
                    Point {
                        ts: ts_ms,
                        values: [None; 9],
                        alerts: 0,
                    },
                );
            }
            _ => {}
        })?;
        while points.len() > 6002 {
            points.pop_first();
        }
    }
    Ok(points.into_values().collect())
}

fn summary_points(s: &Summary, c: &Config) -> Vec<Point> {
    let mut points = Vec::new();
    for (key, stats) in &s.metrics {
        let index = match stutter_watch::model::MetricKey::canonical_summary_key(key) {
            k if k == stutter_watch::model::MetricKey::CpuPct.as_str() => 0,
            k if k == stutter_watch::model::MetricKey::RamUsedPct.as_str() => 1,
            "pressure.cpu.some_pct" => 4,
            "pressure.memory.full_pct" => 5,
            "pressure.io.full_pct" => 6,
            k if k.starts_with("disk.") && k.ends_with(".read_latency_ms") => 2,
            k if k.starts_with("disk.") && k.ends_with(".write_latency_ms") => 3,
            k if k.starts_with("gpu.") && k.ends_with(".usage_pct") => 7,
            k if k.starts_with("gpu.") && k.ends_with(".vram_pct") => 8,
            _ => continue,
        };
        for (ts, value) in [
            (stats.min_value_ts_ms, stats.min),
            (stats.max_value_ts_ms, stats.max),
        ] {
            let mut values = [None; 9];
            values[index] = Some(value);
            let alerts = match index {
                0 if value >= 95.0 => stutter_watch::assessment::CPU_BUSY,
                1 if value >= 90.0 => stutter_watch::assessment::RAM_BUSY,
                2 | 3 if value > c.disk_latency_ms => stutter_watch::assessment::DISK,
                4 if value >= 10.0 => stutter_watch::assessment::CPU_STALL,
                5 if value >= 5.0 => stutter_watch::assessment::MEMORY_STALL,
                6 if value >= 5.0 => stutter_watch::assessment::IO_STALL,
                _ => 0,
            };
            points.push(Point {
                ts: if ts == 0 { s.start_ms } else { ts },
                values,
                alerts,
            });
        }
    }
    points
}

fn update_linux_game_activity(
    tracker: &mut stutter_watch::dashboard::GameActivityTracker,
    sample: &Sample,
    config: &Config,
    integrations: &mut std::collections::BTreeMap<String, String>,
) -> (bool, stutter_watch::dashboard::GameDecision) {
    let fg_status = sample.source_status.get("foreground");
    let fg_available = fg_status.is_some_and(|s| s.available);
    let program = if fg_available {
        sample.foreground.program.as_str()
    } else {
        ""
    };
    let frame_fps =
        (fg_available && sample.foreground.pid != 0 && sample.frames.pid == sample.foreground.pid)
            .then_some(sample.frames.fps)
            .flatten();
    let decision = stutter_watch::dashboard::game_decision(
        program,
        config.game_profile_for(program),
        &stutter_watch::dashboard::Signals {
            fps: frame_fps,
            gpu_pct: None, // No process-attributed GPU signal is available on Linux.
            fullscreen: fg_available && sample.foreground.fullscreen,
            listed: false,
        },
        fg_status,
    );
    match stutter_watch::dashboard::auto_show_limit_reason(fg_status) {
        Some(reason) => {
            integrations.insert("auto_show_limit".into(), reason);
        }
        None => {
            integrations.remove("auto_show_limit");
        }
    }
    let active = tracker.update_decision(sample.ts_ms, &decision);
    integrations.insert("game_score_value".into(), decision.score.to_string());
    integrations.insert("game_reasons_value".into(), decision.reasons.join(","));
    integrations.insert(
        "game_target_active_value".into(),
        decision.foreground_is_game_target().to_string(),
    );
    (active, decision)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn summary_recovery_keeps_short_disk_and_pressure_peaks() {
        let c = Config::default();
        let samples: Vec<_> = (0..10)
            .map(|i| Sample {
                ts_ms: 1_000 + i * 500,
                elapsed_ms: i * 500,
                interval_ms: 500,
                disk: Disk {
                    devices: vec![DiskDevice {
                        name: "test".into(),
                        read_latency_ms: Some(if i == 4 { 125.0 } else { 1.0 }),
                        ..Default::default()
                    }],
                    ..Default::default()
                },
                pressure: Some(Pressure {
                    io: Some(PressureResource {
                        full_pct: Some(if i == 4 { 8.0 } else { 0.0 }),
                        ..Default::default()
                    }),
                    ..Default::default()
                }),
                ..Default::default()
            })
            .collect();
        let summary =
            stutter_watch::storage::summarize(&samples.iter().collect::<Vec<_>>()).unwrap();
        let points = summary_points(&summary, &c);
        assert!(points.iter().any(|p| p.ts == 3_000
            && p.values[2] == Some(125.0)
            && p.alerts & stutter_watch::assessment::DISK != 0));
        assert!(points.iter().any(|p| p.ts == 3_000
            && p.values[6] == Some(8.0)
            && p.alerts & stutter_watch::assessment::IO_STALL != 0));
    }

    #[test]
    fn foreground_unavailable_forces_unknown_and_records_reason() {
        let mut tracker = stutter_watch::dashboard::GameActivityTracker::default();
        let mut integrations = std::collections::BTreeMap::new();
        let mut config = Config::default();
        let mut sample = Sample {
            ts_ms: 0,
            foreground: Foreground {
                program: String::new(),
                fullscreen: false,
                ..Default::default()
            },
            ..Default::default()
        };
        sample.source_status.insert(
            "foreground".into(),
            SourceStatus {
                available: false,
                reason: "wayland_active_window_unavailable".into(),
                partial: false,
            },
        );
        let (active, decision) =
            update_linux_game_activity(&mut tracker, &sample, &config, &mut integrations);
        assert!(!active);
        assert_eq!(decision.foreground_state, "unavailable");
        sample.ts_ms = 600;
        assert!(!update_linux_game_activity(&mut tracker, &sample, &config, &mut integrations).0);
        assert!(!tracker.game_active);
        assert_eq!(
            integrations.get("auto_show_limit").map(String::as_str),
            Some("wayland_active_window_unavailable")
        );

        // An explicit user profile takes priority when the compositor exposes only a target name.
        sample.source_status.insert(
            "foreground".into(),
            SourceStatus {
                available: true,
                reason: String::new(),
                partial: false,
            },
        );
        sample.foreground.program = "cs2".into();
        sample.foreground.fullscreen = true;
        config
            .set_game_profile("cs2", Some(stutter_watch::game_profile::GameProfile::Game))
            .unwrap();
        sample.ts_ms = 700;
        assert!(!update_linux_game_activity(&mut tracker, &sample, &config, &mut integrations).0);
        sample.ts_ms = 1_499;
        assert!(!update_linux_game_activity(&mut tracker, &sample, &config, &mut integrations).0);
        sample.ts_ms = 1_500;
        assert!(update_linux_game_activity(&mut tracker, &sample, &config, &mut integrations).0);
        assert!(!integrations.contains_key("auto_show_limit"));
        assert_eq!(
            integrations.get("game_score_value").map(String::as_str),
            Some("100")
        );
    }

    #[test]
    fn linux_game_decision_only_uses_frame_fps_attributed_to_foreground_pid() {
        let config = Config::default();
        let mut sample = Sample {
            ts_ms: 0,
            foreground: Foreground {
                pid: 42,
                program: "cs2".into(),
                fullscreen: false,
                ..Default::default()
            },
            frames: Frames {
                pid: 43,
                fps: Some(120.0),
                ..Default::default()
            },
            ..Default::default()
        };
        sample.source_status.insert(
            "foreground".into(),
            SourceStatus {
                available: true,
                reason: String::new(),
                partial: false,
            },
        );
        let mut tracker = stutter_watch::dashboard::GameActivityTracker::default();
        let mut integrations = std::collections::BTreeMap::new();
        let (active, decision) =
            update_linux_game_activity(&mut tracker, &sample, &config, &mut integrations);
        assert!(!active);
        assert_eq!(decision.score, 0);
        assert!(decision.reasons.contains(&"target_process_fps_unavailable"));

        sample.frames.pid = sample.foreground.pid;
        sample.foreground.fullscreen = true;
        sample.ts_ms = 1_000;
        let (active, decision) =
            update_linux_game_activity(&mut tracker, &sample, &config, &mut integrations);
        assert_eq!(decision.score, 70);
        assert!(!active, "entry still requires the 800ms threshold");
        assert_eq!(
            integrations
                .get("game_target_active_value")
                .map(String::as_str),
            Some("true")
        );
        sample.ts_ms = 1_800;
        assert!(update_linux_game_activity(&mut tracker, &sample, &config, &mut integrations).0);
    }
}
