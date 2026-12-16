use super::{FrameTracker, Input, Open};
use crate::{
    assessment, config::Config, detector::Detector, i18n::Text, incident_analysis, model::*,
    recorder::Recorder, storage,
};
use anyhow::{Result, ensure};
use chrono::{DateTime, Utc};
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, BTreeSet, VecDeque},
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
    },
};

static SESSION_SERIAL: AtomicU64 = AtomicU64::new(0);

pub(super) fn default_budget() -> u64 {
    500
}

pub(super) fn default_retention() -> u64 {
    24
}

pub struct Session {
    pub(super) config: Config,
    pub(super) recorder: Recorder,
    detector: Detector,
    pub(super) history: VecDeque<Arc<Sample>>,
    generation: String,
    history_first: u64,
    history_next: u64,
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
            generation: format!(
                "{}-{}",
                now_ms(),
                SESSION_SERIAL.fetch_add(1, Ordering::Relaxed)
            ),
            history_first: 0,
            history_next: 0,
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
        self.history_next = self.history.len() as u64;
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
            "delta" => {
                ensure!(payload.len() <= 512, "Chart cursor exceeds limit");
                self.delta(&serde_json::from_str(payload)?)
            }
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
                let mut replacement = self.config.clone();
                replacement.history.ordinary_budget_bytes =
                    (open.budget_mb * 1_000_000).saturating_sub(open.external_ordinary_bytes);
                replacement.history.retention_hours = open.retention_hours;
                self.recorder.configure(&replacement)?;
                self.config = replacement;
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
            self.history_first += 1;
        }
        self.history.push_back(Arc::clone(&sample));
        self.history_next += 1;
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

    fn delta(&self, request: &Value) -> Value {
        let cursor = request["cursor"].as_u64().unwrap_or(0);
        let reset = request["generation"].as_str() != Some(self.generation.as_str())
            || cursor < self.history_first
            || cursor > self.history_next;
        let start = if reset { self.history_first } else { cursor };
        let end = start.saturating_add(1024).min(self.history_next);
        let mut value = self.latest();
        value["points"] = json!(
            self.history
                .iter()
                .skip((start - self.history_first) as usize)
                .take((end - start) as usize)
                .map(|sample| self.point(sample))
                .collect::<Vec<_>>()
        );
        value["generation"] = json!(self.generation);
        value["reset"] = json!(reset);
        value["cursor"] = json!(end);
        value["oldest_cursor"] = json!(self.history_first);
        value["has_more"] = json!(end < self.history_next);
        value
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

#[cfg(test)]
mod delta_tests {
    use super::*;

    #[test]
    fn chart_cursor_is_bounded_and_survives_wall_clock_reversal() {
        let directory = tempfile::tempdir().unwrap();
        let mut session =
            Session::open(&json!({"directory":directory.path()}).to_string()).unwrap();
        let start = now_ms();
        for n in 0..1100 {
            session
                .command(
                    "ingest",
                    &json!({"ts_ms":start-n,"elapsed_ms":n+1,"uptime_ms":n+1}).to_string(),
                )
                .unwrap();
        }
        let first = session.delta(&json!({}));
        assert_eq!(first["points"].as_array().unwrap().len(), 1024);
        assert_eq!(first["has_more"], true);
        let request = json!({"cursor":first["cursor"],"generation":first["generation"]});
        let second = session.delta(&request);
        assert_eq!(second["points"].as_array().unwrap().len(), 76);
        assert_eq!(second["reset"], false);
        assert!(session.delta(&json!({"cursor":second["cursor"],"generation":second["generation"]}))["points"].as_array().unwrap().is_empty());
        let stale =
            session.delta(&json!({"cursor":second["cursor"],"generation":"previous-session"}));
        assert_eq!(stale["reset"], true);
        // Cursor recovery depends on sequence, never wall-clock ordering.
        assert_eq!(second["points"][0]["ts"], start - 1024);
    }
}
