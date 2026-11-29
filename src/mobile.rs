//! Android's service adapter uses the same bounded recorder, LZ4 storage and incident windows.
use crate::{
    assessment, config::Config, detector::Detector, i18n::Text, incident_analysis, model::*,
    recorder::Recorder, storage,
};
use anyhow::{Result, ensure};
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, BTreeSet, VecDeque},
    path::PathBuf,
    sync::Arc,
};

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Metrics {
    pub provider: String,
    pub session_id: String,
    pub elapsed_realtime_ns: u64,
    pub low_memory: Option<bool>,
    pub low_memory_threshold_bytes: Option<u64>,
    pub battery_pct: Option<f64>,
    pub battery_temperature_c: Option<f64>,
    pub battery_current_ma: Option<f64>,
    pub battery_voltage_v: Option<f64>,
    pub battery_power_w: Option<f64>,
    pub charging: Option<bool>,
    pub thermal_status: Option<u32>,
    pub thermal_headroom: Option<f64>,
    pub cpu_headroom: Option<f64>,
    pub gpu_headroom: Option<f64>,
    pub own_cpu_pct: Option<f64>,
    pub own_memory_bytes: Option<u64>,
    pub cpu_frequency_mhz: Option<f64>,
    pub gpu_frequency_mhz: Option<f64>,
    pub cpu_temperature_c: Option<f64>,
    pub gpu_temperature_c: Option<f64>,
    pub fps: Option<f64>,
    pub frame_ms: Option<f64>,
    pub frame_duration_ms: Option<f64>,
    pub frame_source: String,
    pub fps_sample_elapsed_ms: Option<u64>,
    pub fps_task_id: Option<i32>,
    pub deadline_misses: u64,
    pub deadline_source: String,
    pub target_package: String,
    pub layer: String,
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct Input {
    ts_ms: u64,
    elapsed_ms: u64,
    uptime_ms: u64,
    interactive: bool,
    collection_ms: f64,
    cpu_pct: Option<f64>,
    ram_total_bytes: u64,
    ram_available_bytes: u64,
    android: Metrics,
    status: BTreeMap<String, SourceStatus>,
    frame_stats: Option<String>,
    frame_observations: Vec<FrameObservation>,
}

/// SurfaceFlinger presentation timestamps are distinct from its refresh-period header.
#[derive(Default)]
pub struct FrameTracker {
    layer: String,
    last_ns: u64,
    observations: Vec<(u64, f64)>,
}

impl FrameTracker {
    pub fn read(&mut self, layer: &str, text: &str, uptime_ns: u64) -> Option<(f64, f64)> {
        self.observations.clear();
        if layer != self.layer {
            self.layer = layer.to_owned();
            self.last_ns = 0;
        }
        let mut lines = text.lines();
        // This line describes display refresh, NOT application frame delivery.
        lines.next()?.trim().parse::<u64>().ok()?;
        let frames: BTreeSet<u64> = lines
            .take(512)
            .filter_map(|line| {
                let values: Vec<u64> = line
                    .split_whitespace()
                    .map(str::parse)
                    .collect::<std::result::Result<_, _>>()
                    .ok()?;
                let actual = *values.get(1)?;
                (values.len() == 3
                    && actual > 0
                    && actual < i64::MAX as u64
                    && actual <= uptime_ns
                    && uptime_ns - actual <= 5_000_000_000)
                    .then_some(actual)
            })
            .collect();
        let latest = frames.last().copied()?;
        if latest <= self.last_ns {
            return None;
        }
        let mut previous = frames.iter().copied().rfind(|&v| v <= self.last_ns);
        let mut intervals = Vec::new();
        for actual in frames.iter().copied().filter(|&v| v > self.last_ns) {
            if let Some(before) = previous {
                let delta = actual.saturating_sub(before);
                if delta > 0 && delta <= 1_000_000_000 {
                    intervals.push(delta);
                    self.observations.push((actual, delta as f64 / 1_000_000.0));
                }
            }
            previous = Some(actual);
        }
        self.last_ns = latest;
        if intervals.is_empty() {
            return None;
        }
        let total: u64 = intervals.iter().sum();
        let fps = intervals.len() as f64 * 1_000_000_000.0 / total as f64;
        let peak = *intervals.iter().max()? as f64 / 1_000_000.0;
        (fps.is_finite() && fps <= 1000.0).then_some((fps, peak))
    }
}

#[derive(Deserialize)]
struct Open {
    directory: PathBuf,
    #[serde(default = "default_budget")]
    budget_mb: u64,
    #[serde(default = "default_retention")]
    retention_hours: u64,
    #[serde(default)]
    external_ordinary_bytes: u64,
}
fn default_budget() -> u64 {
    500
}
fn default_retention() -> u64 {
    24
}

pub struct Session {
    config: Config,
    recorder: Recorder,
    detector: Detector,
    history: VecDeque<Arc<Sample>>,
    batch: Vec<Arc<Sample>>,
    frames: FrameTracker,
    frame_keys: BTreeSet<String>,
    frame_key_order: VecDeque<String>,
    previous_elapsed: Option<u64>,
    finished: bool,
    started: bool,
}

impl Session {
    pub fn open(input: &str) -> Result<Self> {
        let open: Open = serde_json::from_str(input)?;
        ensure!(
            open.directory.is_absolute(),
            "Recording directory must be absolute"
        );
        ensure!(
            (10..=4096).contains(&open.budget_mb),
            "History limit must be 10..4096 MB"
        );
        ensure!(
            (1..=168).contains(&open.retention_hours),
            "Retention must be 1..168 hours"
        );
        let mut config = Config {
            logs_dir: open.directory,
            sample_ms: 1000,
            ring_seconds: 45,
            pre_seconds: 30,
            post_seconds: 10,
            manual_seconds: 30,
            manual_post_seconds: 10,
            ..Config::default()
        };
        config.history.ordinary_budget_bytes =
            (open.budget_mb * 1_000_000).saturating_sub(open.external_ordinary_bytes);
        config.history.retention_hours = open.retention_hours;
        config.history.reserve_free_bytes = 64 * 1024 * 1024;
        let mut session = Self {
            recorder: Recorder::new(&config)?,
            detector: Detector::new(&config),
            config,
            history: VecDeque::new(),
            batch: Vec::new(),
            frames: FrameTracker::default(),
            frame_keys: BTreeSet::new(),
            frame_key_order: VecDeque::new(),
            previous_elapsed: None,
            finished: false,
            started: false,
        };
        session.restore()?;
        Ok(session)
    }

    fn restore(&mut self) -> Result<()> {
        let cutoff = now_ms().saturating_sub(600_000);
        let mut files = storage::managed_files(&self.config.logs_dir)?;
        files.retain(|(p, _, _)| {
            p.file_name()
                .is_some_and(|n| n.to_string_lossy().starts_with("stutter-"))
        });
        files.sort_by_key(|(_, modified, _)| std::cmp::Reverse(*modified));
        let mut bytes = 0u64;
        let mut points = BTreeMap::new();
        for (path, _, size) in files.into_iter().take(1024) {
            bytes = bytes.saturating_add(size);
            if bytes > 64 * 1024 * 1024 {
                break;
            }
            crate::report::read_records(&path, |record| {
                if let Record::Sample(s) = record
                    && s.android.is_some()
                    && s.ts_ms >= cutoff
                {
                    points.insert(s.ts_ms, Arc::new(*s));
                    if points.len() > 6002 {
                        points.pop_first();
                    }
                }
            })?;
        }
        self.history = points.into_values().collect();
        Ok(())
    }

    pub fn command(&mut self, command: &str, payload: &str) -> Result<String> {
        let value = match command {
            "ingest" => {
                self.ingest(serde_json::from_str(payload)?)?;
                json!({})
            }
            "snapshot" => self.snapshot(),
            "latest" => self.latest(),
            "mark" => {
                let marked = self.detector.mark("manual_mark");
                if let Some(pending) = &self.detector.pending {
                    self.recorder.incident(pending);
                }
                json!({"marked": marked})
            }
            "flush" => {
                self.flush();
                self.recorder.barrier()?;
                json!({})
            }
            "configure" => {
                let open: Open = serde_json::from_str(payload)?;
                ensure!(
                    open.directory == self.config.logs_dir,
                    "Recording directory cannot change while open"
                );
                ensure!(
                    (10..=4096).contains(&open.budget_mb)
                        && (1..=168).contains(&open.retention_hours),
                    "Invalid history limits"
                );
                self.config.history.ordinary_budget_bytes =
                    (open.budget_mb * 1_000_000).saturating_sub(open.external_ordinary_bytes);
                self.config.history.retention_hours = open.retention_hours;
                self.recorder.configure(&self.config);
                json!({})
            }
            "gap" => {
                while let Some(pending) = self.detector.take_ready(true) {
                    self.recorder.incident(&pending);
                }
                self.detector.clear_history();
                self.previous_elapsed = None;
                self.frames = FrameTracker::default();
                self.frame_keys.clear();
                self.frame_key_order.clear();
                self.flush();
                self.recorder.append(Record::Event {
                    ts_ms: now_ms(),
                    name: "android_gap".into(),
                    detail: payload.chars().take(256).collect(),
                });
                json!({})
            }
            "incidents" => json!(self.incidents()?),
            "incident" => {
                let (id, language) = match serde_json::from_str::<Value>(payload)? {
                    Value::String(id) => (id, "en".to_owned()),
                    Value::Object(map) => (
                        map.get("id")
                            .and_then(Value::as_str)
                            .unwrap_or_default()
                            .to_owned(),
                        map.get("language")
                            .and_then(Value::as_str)
                            .unwrap_or("en")
                            .to_owned(),
                    ),
                    _ => anyhow::bail!("Invalid incident request"),
                };
                self.incident_detail(&id, &language)?
            }
            _ => anyhow::bail!("Unknown recorder command"),
        };
        Ok(serde_json::to_string(&value)?)
    }

    fn ingest(&mut self, mut input: Input) -> Result<()> {
        ensure!(
            input.ts_ms > 0 && input.ram_available_bytes <= input.ram_total_bytes,
            "Invalid sample"
        );
        for value in [
            input.cpu_pct,
            input.android.fps,
            input.android.frame_ms,
            input.android.frame_duration_ms,
            input.android.battery_pct,
            input.android.battery_temperature_c,
            input.android.battery_current_ma,
            input.android.battery_voltage_v,
            input.android.battery_power_w,
            input.android.cpu_headroom,
            input.android.gpu_headroom,
            Some(input.collection_ms),
        ] {
            ensure!(value.is_none_or(f64::is_finite), "Non-finite metric");
        }
        if !self.started {
            self.started = true;
            self.recorder.append(Record::Event {
                ts_ms: input.ts_ms,
                name: "android_session".into(),
                detail: "clock=elapsed_realtime; platform=android".into(),
            });
        }
        let interval = self
            .previous_elapsed
            .map(|p| input.elapsed_ms.saturating_sub(p))
            .unwrap_or(1000);
        if self.previous_elapsed.is_some_and(|p| input.elapsed_ms <= p) {
            self.frames = FrameTracker::default();
            self.detector.clear_history();
        }
        self.previous_elapsed = Some(input.elapsed_ms);
        if input.android.frame_source != "android_task_fps"
            || input
                .android
                .fps_sample_elapsed_ms
                .is_none_or(|ts| ts > input.elapsed_ms || input.elapsed_ms - ts > 3000)
            || input
                .android
                .fps
                .is_some_and(|v| !(0.0..=1000.0).contains(&v))
        {
            input.android.fps = None;
        }
        input.android.frame_ms = None;
        if let Some(text) = &input.frame_stats
            && let Some((fps, frame_ms)) =
                self.frames
                    .read(&input.android.layer, text, input.uptime_ms * 1_000_000)
        {
            input.android.fps = Some(fps);
            input.android.frame_ms = Some(frame_ms);
            input.android.frame_source = "surfaceflinger_present".into();
        }
        // A missing frame deadline provider cannot confirm a jank from a long static gap.
        if !matches!(
            input.android.deadline_source.as_str(),
            "frametimeline" | "gfxinfo"
        ) {
            input.android.deadline_misses = 0;
        }
        let mut observations = Vec::new();
        if input.interactive {
            let anchor = input.ts_ms.saturating_sub(input.uptime_ms);
            for &(ts, duration_ms) in &self.frames.observations {
                input.frame_observations.push(FrameObservation {
                    timestamp_ms: anchor as f64 + ts as f64 / 1_000_000.0,
                    time_basis: FrameTimeBasis::UnixEpoch,
                    source: "surfaceflinger_present".into(),
                    stream_id: Some(format!(
                        "{}:{}",
                        input.android.target_package, input.android.layer
                    )),
                    kind: FrameKind::PresentInterval,
                    duration_ms,
                    completeness: FrameCompleteness::Partial,
                    sampling: FrameSampling::PerFrame,
                    ..Default::default()
                });
            }
            for frame in input.frame_observations.into_iter().take(2048) {
                if !frame.timestamp_ms.is_finite()
                    || !frame.duration_ms.is_finite()
                    || frame.duration_ms <= 0.0
                    || frame.duration_ms > 10000.0
                    || frame.source.len() > 128
                    || frame.stream_id.as_ref().is_some_and(|s| s.len() > 1024)
                {
                    continue;
                }
                let key = format!(
                    "{}:{:?}:{}:{:?}:{:?}:{}",
                    frame.source,
                    frame.process_id,
                    frame.stream_id.as_deref().unwrap_or(""),
                    frame.kind,
                    frame.time_basis,
                    frame.timestamp_ms
                );
                if self.frame_keys.insert(key.clone()) {
                    self.frame_key_order.push_back(key);
                    observations.push(frame);
                }
                while self.frame_key_order.len() > 8192 {
                    if let Some(old) = self.frame_key_order.pop_front() {
                        self.frame_keys.remove(&old);
                    }
                }
            }
        }
        // No fresh frames means no observations; static apps and screen-off are never synthesized.
        self.frames.observations.clear();
        let sample = Arc::new(Sample {
            ts_ms: input.ts_ms,
            elapsed_ms: input.elapsed_ms,
            uptime_ms: input.uptime_ms,
            interval_ms: interval,
            collection_ms: input.collection_ms.max(0.0),
            interactive: Some(input.interactive),
            cpu: Cpu {
                usage_pct: input.cpu_pct.filter(|v| (0.0..=100.0).contains(v)),
                ..Default::default()
            },
            memory: Memory {
                total_bytes: input.ram_total_bytes,
                available_bytes: input.ram_available_bytes,
                used_bytes: input.ram_total_bytes - input.ram_available_bytes,
                ..Default::default()
            },
            foreground: Foreground {
                program: input.android.target_package.clone(),
                ..Default::default()
            },
            android: Some(input.android),
            frames: Frames {
                observations,
                ..Default::default()
            },
            source_status: input.status,
            ..Default::default()
        });
        if self.detector.push(Arc::clone(&sample))
            && let Some(pending) = &self.detector.pending
        {
            self.recorder.incident(pending);
        }
        while let Some(pending) = self.detector.take_ready(false) {
            self.recorder.incident(&pending);
        }
        let cutoff = sample.ts_ms.saturating_sub(600_000);
        while self.history.front().is_some_and(|p| p.ts_ms < cutoff) || self.history.len() >= 6002 {
            self.history.pop_front();
        }
        self.history.push_back(Arc::clone(&sample));
        self.batch.push(sample);
        if self.batch.len() >= 60 {
            self.flush();
        }
        Ok(())
    }

    fn flush(&mut self) {
        self.recorder.samples(std::mem::take(&mut self.batch));
    }

    fn point(&self, s: &Sample) -> Value {
        // Chart snapshots omit diagnostic-only fields; full measurements remain in storage.
        let metrics = s.android.as_ref().map(|a| {
            let mut values = serde_json::Map::new();
            values.insert("session_id".into(), json!(a.session_id));
            values.insert("target_package".into(), json!(a.target_package));
            values.insert("provider".into(), json!(a.provider));
            for (key, value) in [
                ("fps", a.fps),
                ("frame_ms", a.frame_ms),
                ("frame_duration_ms", a.frame_duration_ms),
                ("battery_pct", a.battery_pct),
                ("battery_temperature_c", a.battery_temperature_c),
                ("battery_current_ma", a.battery_current_ma),
                ("battery_voltage_v", a.battery_voltage_v),
                ("battery_power_w", a.battery_power_w),
                ("own_cpu_pct", a.own_cpu_pct),
                ("own_memory_bytes", a.own_memory_bytes.map(|v| v as f64)),
                ("cpu_frequency_mhz", a.cpu_frequency_mhz),
                ("gpu_frequency_mhz", a.gpu_frequency_mhz),
                ("cpu_temperature_c", a.cpu_temperature_c),
                ("gpu_temperature_c", a.gpu_temperature_c),
                ("cpu_headroom", a.cpu_headroom),
                ("gpu_headroom", a.gpu_headroom),
            ] {
                if let Some(value) = value {
                    values.insert(key.into(), json!(value));
                }
            }
            Value::Object(values)
        });
        json!({"ts": s.ts_ms, "elapsed": s.elapsed_ms, "interval": s.interval_ms,
            "interactive": s.interactive, "cpu": s.cpu.usage_pct,
            "ram": (s.memory.total_bytes > 0).then(|| s.memory.used_bytes as f64 / s.memory.total_bytes as f64 * 100.0),
            "metrics": metrics, "alerts": assessment::signals(&self.config, s)})
    }
    fn snapshot(&self) -> Value {
        json!({"points": self.history.iter().map(|s| self.point(s)).collect::<Vec<_>>(),
            "status": self.history.back().map(|s| &s.source_status), "writer": self.recorder.status(),
            "latest": self.history.back().map(|s| self.point(s)), "pending": self.detector.pending.as_ref().map(|p| &p.header)})
    }
    fn latest(&self) -> Value {
        json!({"status": self.history.back().map(|s| &s.source_status),
            "writer": self.recorder.status(),
            "latest": self.history.back().map(|s| self.point(s)),
            "pending": self.detector.pending.as_ref().map(|p| &p.header)})
    }
    fn incidents(&self) -> Result<Vec<Incident>> {
        let mut files = storage::managed_files(&self.config.logs_dir)?;
        files.sort_by_key(|(_, modified, _)| std::cmp::Reverse(*modified));
        Ok(files
            .into_iter()
            .filter(|(p, _, _)| {
                p.file_name()
                    .is_some_and(|n| n.to_string_lossy().starts_with("incident-"))
            })
            .take(512)
            .filter_map(|(p, _, _)| storage::incident_header(&p).ok())
            .collect())
    }
    fn incident_detail(&self, id: &str, language: &str) -> Result<Value> {
        ensure!(
            !id.is_empty() && id.len() <= 100 && id.chars().all(|c| c.is_ascii_digit() || c == '-'),
            "Invalid incident ID"
        );
        let path = ["protected", "incidents"]
            .into_iter()
            .map(|dir| {
                self.config
                    .logs_dir
                    .join(dir)
                    .join(format!("incident-{id}.jsonl.lz4"))
            })
            .find(|p| p.is_file())
            .ok_or_else(|| anyhow::anyhow!("Incident unavailable"))?;
        let mut points = Vec::new();
        let mut records = Vec::new();
        crate::report::read_records(&path, |record| {
            if let Record::Sample(ref s) = record
                && points.len() < 6002
            {
                points.push(self.point(s));
            }
            if records.len() < 6004 {
                records.push(record);
            }
        })?;
        let header = storage::incident_header(&path)?;
        let insight = incident_analysis::analyze_records(&records, &self.config);
        let text = Text::new(language);
        let conclusion = if insight.samples == 0 && !insight.external_log {
            text.get("incident_hint").to_owned()
        } else {
            text.get(assessment::conclusion_key(insight.flags))
                .to_owned()
        };
        let events = incident_analysis::format_events(&insight, &text, 3);
        let suspects = incident_analysis::format_suspects(&insight, &text, 4);
        let has_suspects = !suspects.is_empty();
        let suspects_line = if has_suspects {
            suspects.join(" · ")
        } else {
            text.get("analysis_no_suspects").to_owned()
        };
        let peaks = incident_analysis::format_peaks(&insight.peaks, &text);
        let foreground = insight
            .foreground_programs
            .iter()
            .take(3)
            .cloned()
            .collect::<Vec<_>>()
            .join(", ");
        let timestamp_utc = if insight.start_ms > 0 {
            DateTime::<Utc>::from_timestamp_millis(insight.start_ms as i64)
                .unwrap_or_default()
                .format("%Y-%m-%d %H:%M:%S UTC")
                .to_string()
        } else {
            "UTC".into()
        };
        let severity = if insight.flags & assessment::DELAYS != 0 {
            "critical"
        } else if insight.flags != 0 {
            "warning"
        } else {
            "info"
        };
        let share_markdown = incident_analysis::format_share_summary(&insight, &text);
        let measured = crate::analysis::analyze_records(
            &records,
            &crate::analysis::AnalysisOptions::default(),
        )?;
        let measured_markdown = measured.markdown();
        Ok(json!({
            "header": header,
            "points": points,
            "measured_analysis": measured,
            "measured_markdown": measured_markdown,
            "analysis": {
                "conclusion": conclusion,
                "events": events,
                "suspects": suspects,
                "suspects_line": suspects_line,
                "has_suspects": has_suspects,
                "foreground": foreground,
                "peaks": peaks,
                "timestamp_utc": timestamp_utc,
                "protected": header.protected,
                "severity": severity,
                "share_markdown": share_markdown,
            }
        }))
    }
    pub fn finish(&mut self) -> Result<()> {
        if self.finished {
            return Ok(());
        }
        self.finished = true;
        while let Some(pending) = self.detector.take_ready(true) {
            self.recorder.incident(&pending);
        }
        self.flush();
        self.recorder.barrier()
    }
}
impl Drop for Session {
    fn drop(&mut self) {
        let _ = self.finish();
    }
}

/// Offline work never opens a recorder or takes the service's recorder mutex.
pub fn offline_command(input: &str) -> Result<String> {
    #[derive(Deserialize)]
    struct Request {
        directory: PathBuf,
        command: String,
        #[serde(default)]
        payload: Value,
    }
    ensure!(input.len() <= 1024 * 1024, "Request exceeds limit");
    let request: Request = serde_json::from_str(input)?;
    ensure!(
        request.directory.is_absolute()
            && !request
                .directory
                .components()
                .any(|c| matches!(c, std::path::Component::ParentDir)),
        "Invalid private recording root"
    );
    #[cfg(target_os = "android")]
    ensure!(
        is_private_android_root(&request.directory),
        "Recording root is not app-private"
    );
    std::fs::create_dir_all(&request.directory)?;
    let root = request.directory.canonicalize()?;
    #[cfg(target_os = "android")]
    {
        ensure!(
            is_private_android_root(&root),
            "Recording root is not app-private"
        );
    }
    let value = if request.command == "import_frames" {
        let name = request.payload["path"]
            .as_str()
            .ok_or_else(|| anyhow::anyhow!("Derived file is required"))?;
        ensure!(
            name.len() <= 240
                && name.ends_with(".frames.json")
                && name
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '.' | '_')),
            "Invalid derived capture ID"
        );
        let source = root.join(name).canonicalize()?;
        ensure!(
            source.starts_with(&root)
                && source.is_file()
                && std::fs::metadata(&source)?.len() <= 16 * 1024 * 1024,
            "Derived capture exceeds limit"
        );
        #[derive(Deserialize)]
        struct Derived {
            observations: Vec<FrameObservation>,
            source_file: String,
            complete: bool,
        }
        let derived: Derived = serde_json::from_reader(std::fs::File::open(source)?)?;
        ensure!(
            derived.source_file.len() <= 240 && !derived.source_file.contains(['/', '\\']),
            "Invalid source provenance"
        );
        ensure!(
            derived.observations.len() <= 20000,
            "Too many frame observations"
        );
        let derived_root = if request.payload["protected"].as_bool().unwrap_or(false) {
            root.join("protected")
        } else {
            root.clone()
        };
        ensure!(
            !std::fs::symlink_metadata(&derived_root)
                .is_ok_and(|meta| meta.file_type().is_symlink()),
            "Derived directory cannot be a link"
        );
        std::fs::create_dir_all(&derived_root)?;
        let destination = derived_root.join(format!(
            "stutter-{}.jsonl.lz4",
            name.trim_end_matches(".frames.json")
        ));
        ensure!(
            !std::fs::symlink_metadata(&destination)
                .is_ok_and(|meta| meta.file_type().is_symlink()),
            "Derived capture cannot be a link"
        );
        let temporary = destination.with_extension(format!("jsonl.{}.tmp", now_ms()));
        let file = std::io::BufWriter::new(
            std::fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(&temporary)?,
        );
        let mut writer = lz4_flex::frame::FrameEncoder::with_frame_info(
            lz4_flex::frame::FrameInfo::new()
                .block_size(lz4_flex::frame::BlockSize::Max64KB)
                .content_checksum(true),
            file,
        );
        use std::io::Write;
        let start = request.payload["start_ms"].as_u64().unwrap_or(0);
        let provenance = Record::Event {
            ts_ms: start,
            name: "android_trace_derivation".into(),
            detail: format!(
                "source={};complete={};kind=work_duration;timebase=boot_monotonic;loss=unknown",
                derived.source_file, derived.complete
            ),
        };
        serde_json::to_writer(&mut writer, &provenance)?;
        writer.write_all(b"\n")?;
        for frames in derived.observations.chunks(1024) {
            let sample = Sample {
                ts_ms: start,
                frames: Frames {
                    observations: frames.to_vec(),
                    ..Default::default()
                },
                foreground: Foreground {
                    program: request.payload["target"]
                        .as_str()
                        .unwrap_or_default()
                        .into(),
                    ..Default::default()
                },
                ..Default::default()
            };
            serde_json::to_writer(&mut writer, &Record::Sample(Box::new(sample)))?;
            writer.write_all(b"\n")?;
        }
        let mut writer = writer.finish()?;
        writer.flush()?;
        writer.get_ref().sync_all()?;
        drop(writer);
        std::fs::rename(&temporary, &destination)?;
        let library = crate::session_library::SessionLibrary::new(&root)?;
        let id = crate::session_library::capture_id(&destination)?;
        let mut metadata = library.load_metadata(&id)?;
        if metadata.name.is_empty() && metadata.target.is_empty() {
            metadata.name = name.trim_end_matches(".frames.json").into();
            metadata.target = request.payload["target"]
                .as_str()
                .unwrap_or_default()
                .into();
            metadata.hardware = request.payload["hardware"]
                .as_str()
                .unwrap_or_default()
                .into();
            metadata.os = request.payload["os"].as_str().unwrap_or_default().into();
            metadata.power_mode = request.payload["power_mode"]
                .as_str()
                .unwrap_or_default()
                .into();
            library.save_metadata(&id, &metadata)?;
        }
        json!({"saved":true,"file":destination.file_name().unwrap_or_default().to_string_lossy()})
    } else {
        // Import accepts only the picker-created file below this app's recording root.
        let mut payload = request.payload;
        if request.command == "import" {
            let name = payload["path"]
                .as_str()
                .ok_or_else(|| anyhow::anyhow!("Import file is required"))?;
            ensure!(
                name.len() <= 240
                    && name
                        .chars()
                        .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '.' | '_')),
                "Invalid import filename"
            );
            let source = root.join(name).canonicalize()?;
            ensure!(source.starts_with(&root), "Import escaped private root");
            payload["path"] = json!(source);
        }
        crate::workflow::command(&root, &request.command, &payload.to_string())?
    };
    Ok(serde_json::to_string(&value)?)
}

#[cfg(target_os = "android")]
fn is_private_android_root(root: &std::path::Path) -> bool {
    let path = root.to_string_lossy();
    (path.starts_with("/data/user/") || path.starts_with("/data/data/"))
        && (path.ends_with("/io.github.flochiii.stutterwatch/files/recordings")
            || path.ends_with("/io.github.flochiii.stutterwatch.debug/files/recordings"))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn app_fps_is_not_the_display_refresh_rate_and_old_frames_are_not_recounted() {
        let mut t = FrameTracker::default();
        let data = "8333333\n1000000000 1000000000 999000000\n1033333333 1033333333 1032000000\n1066666666 1066666666 1065000000\n";
        let (fps, ms) = t.read("game", data, 1_100_000_000).unwrap();
        assert!((fps - 30.0).abs() < 0.01);
        assert!((ms - 33.3333).abs() < 0.01);
        assert!(t.read("game", data, 1_200_000_000).is_none());
        assert!(
            t.read(
                "other",
                "8333333\n0 0 0\n0 9223372036854775807 0",
                2_000_000_000
            )
            .is_none()
        );
    }
    #[test]
    fn offline_library_works_without_recorder_and_import_cannot_traverse() {
        let temp = tempfile::tempdir().unwrap();
        let request = json!({"directory":temp.path(),"command":"list","payload":{}}).to_string();
        let output: Value = serde_json::from_str(&offline_command(&request).unwrap()).unwrap();
        assert!(output["captures"].is_array());
        for name in [
            "../secret.frames.json",
            "C:\\secret.frames.json",
            "/secret.frames.json",
        ] {
            let request =
                json!({"directory":temp.path(),"command":"import_frames","payload":{"path":name}})
                    .to_string();
            assert!(offline_command(&request).is_err());
        }
    }
    #[test]
    fn repeated_per_frame_poll_observations_are_persisted_once() {
        let temp = tempfile::tempdir().unwrap();
        let mut session = Session::open(&json!({"directory":temp.path()}).to_string()).unwrap();
        let now = now_ms();
        for n in 0..3 {
            let input = json!({"ts_ms":now+n*1000,"elapsed_ms":n*1000,"uptime_ms":n*1000,"interactive":true,"frame_observations":[{"timestamp_ms":now as f64,"time_basis":"unix_epoch","source":"gfxinfo","kind":"work_duration","duration_ms":22.0,"process_id":123,"stream_id":"com.example.game"}]});
            session.command("ingest", &input.to_string()).unwrap();
        }
        assert_eq!(
            session
                .history
                .iter()
                .map(|s| s.frames.observations.len())
                .sum::<usize>(),
            1
        );
        session.command("gap", "process_restart").unwrap();
        let input = json!({"ts_ms":now+4000,"elapsed_ms":4000,"uptime_ms":4000,"interactive":false,"frame_observations":[{"timestamp_ms":now+4000,"source":"gfxinfo","duration_ms":44.0}]});
        session.command("ingest", &input.to_string()).unwrap();
        assert!(
            session
                .history
                .back()
                .unwrap()
                .frames
                .observations
                .is_empty()
        );
    }
    #[test]
    fn android_cached_ram_and_static_frame_gaps_are_not_desktop_incidents() {
        let mut s = Sample {
            interval_ms: 1000,
            android: Some(Metrics::default()),
            memory: Memory {
                total_bytes: 1000,
                used_bytes: 999,
                available_bytes: 1,
                ..Default::default()
            },
            ..Default::default()
        };
        assert_eq!(assessment::signals(&Config::default(), &s), 0);
        s.android.as_mut().unwrap().frame_ms = Some(1000.0);
        assert!(assessment::reasons(&Config::default(), &s).is_empty());
        s.android.as_mut().unwrap().deadline_misses = 1;
        s.android.as_mut().unwrap().frame_duration_ms = Some(24.0);
        assert!(assessment::reasons(&Config::default(), &s).is_empty());
        assert_eq!(
            assessment::signals(&Config::default(), &s),
            assessment::FRAME_JANK
        );
        s.android.as_mut().unwrap().frame_duration_ms = Some(150.0);
        assert_eq!(
            assessment::reasons(&Config::default(), &s),
            vec!["android_frame_jank"]
        );
        s.interactive = Some(false);
        assert_eq!(assessment::signals(&Config::default(), &s), 0);
    }
    #[test]
    fn mobile_history_and_protected_mark_restore_after_service_restart() {
        let temp = tempfile::tempdir().unwrap();
        let open = json!({"directory":temp.path()}).to_string();
        let start = now_ms() - 60_000;
        let mut session = Session::open(&open).unwrap();
        for n in 0..45 {
            session.command("ingest", &json!({"ts_ms":start+n*1000,"elapsed_ms":n*1000,"uptime_ms":n*1000,"interactive":true,"ram_total_bytes":1000,"ram_available_bytes":400,"android":{"session_id":"test"}}).to_string()).unwrap();
            if n == 32 {
                session.command("mark", "").unwrap();
            }
        }
        session.finish().unwrap();
        drop(session);
        let mut restored = Session::open(&open).unwrap();
        let snapshot: Value =
            serde_json::from_str(&restored.command("snapshot", "").unwrap()).unwrap();
        assert_eq!(snapshot["points"].as_array().unwrap().len(), 45);
        let incidents: Value =
            serde_json::from_str(&restored.command("incidents", "").unwrap()).unwrap();
        assert!(incidents[0]["protected"].as_bool().unwrap());
        assert!(incidents[0]["complete"].as_bool().unwrap());
    }
    #[test]
    fn external_trace_pressure_rotates_ordinary_history_but_keeps_marked_incidents() {
        let temp = tempfile::tempdir().unwrap();
        let open = json!({"directory":temp.path(),"budget_mb":10}).to_string();
        let start = now_ms() - 60_000;
        let mut session = Session::open(&open).unwrap();
        for n in 0..45 {
            session.command("ingest", &json!({"ts_ms":start+n*1000,"elapsed_ms":n*1000,"uptime_ms":n*1000,"interactive":true,"android":{"session_id":"budget-test"}}).to_string()).unwrap();
            if n == 32 {
                session.command("mark", "").unwrap();
            }
        }
        session.finish().unwrap();
        drop(session);
        let pressure =
            json!({"directory":temp.path(),"budget_mb":10,"external_ordinary_bytes":20_000_000})
                .to_string();
        let mut restored = Session::open(&pressure).unwrap();
        restored.recorder.barrier().unwrap();
        assert_eq!(restored.config.history.ordinary_budget_bytes, 0);
        let incidents: Value =
            serde_json::from_str(&restored.command("incidents", "").unwrap()).unwrap();
        assert!(
            incidents
                .as_array()
                .unwrap()
                .iter()
                .any(|incident| incident["protected"] == true && incident["complete"] == true)
        );
    }
    #[test]
    fn mobile_incident_returns_localized_analysis_and_markdown() {
        let temp = tempfile::tempdir().unwrap();
        let open = json!({"directory": temp.path()}).to_string();
        let start = now_ms() - 60_000;
        let mut session = Session::open(&open).unwrap();
        for n in 0..45 {
            let thermal = if n == 20 { Some(3) } else { Some(0) };
            let low_mem = n == 20;
            let misses = if n == 20 { 2 } else { 0 };
            let frame_dur = if n == 20 { Some(145.0) } else { Some(16.0) };
            session
                .command(
                    "ingest",
                    &json!({
                        "ts_ms": start + n * 1000,
                        "elapsed_ms": n * 1000,
                        "uptime_ms": n * 1000,
                        "interactive": true,
                        "cpu_pct": 88.0,
                        "ram_total_bytes": 1000,
                        "ram_available_bytes": 300,
                        "android": {
                            "session_id": "analysis-test",
                            "target_package": "com.example.game",
                            "fps": 24.5,
                            "frame_source": "android_task_fps",
                            "fps_sample_elapsed_ms": n * 1000,
                            "frame_duration_ms": frame_dur,
                            "deadline_misses": misses,
                            "deadline_source": "frametimeline",
                            "thermal_status": thermal,
                            "low_memory": low_mem
                        }
                    })
                    .to_string(),
                )
                .unwrap();
        }
        session.finish().unwrap();
        drop(session);

        let mut reopened = Session::open(&open).unwrap();
        let incidents: Value =
            serde_json::from_str(&reopened.command("incidents", "").unwrap()).unwrap();
        let id = incidents[0]["id"].as_str().unwrap().to_owned();
        let detail: Value = serde_json::from_str(
            &reopened
                .command("incident", &json!({"id": id, "language": "uk"}).to_string())
                .unwrap(),
        )
        .unwrap();
        let analysis = &detail["analysis"];
        assert_eq!(analysis["has_suspects"], true);
        assert_eq!(analysis["severity"], "critical");
        assert!(
            analysis["peaks"]
                .as_str()
                .unwrap()
                .contains("FPS min: 24.5")
        );
        let md = analysis["share_markdown"].as_str().unwrap();
        assert!(md.chars().count() <= incident_analysis::SHARE_SUMMARY_MAX_CHARS);
        assert!(md.contains("com.example.game"));
        assert!(md.contains("https://github.com/flochiii/stutter-watch"));
        // String-only request remains backward compatible.
        let detail_en: Value = serde_json::from_str(
            &reopened
                .command("incident", &json!(id).to_string())
                .unwrap(),
        )
        .unwrap();
        assert_eq!(detail_en["analysis"]["severity"], "critical");
    }
}
