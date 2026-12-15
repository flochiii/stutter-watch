//! Bounded offline analysis of observations, with explicit clocks and measurement semantics.
use crate::{model::*, session_library::CaptureMetadata};
use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, BTreeSet},
    io::{BufRead, BufReader, Read},
    path::{Path, PathBuf},
};

const MAX_BYTES: u64 = 512 * 1024 * 1024;
const MAX_LINE: u64 = 4 * 1024 * 1024;
const MAX_RECORDS: usize = 1_000_000;
const LIMIT_ERROR: &str = "Capture exceeds the bounded analysis limit";
const MAX_OBSERVATIONS: usize = 1_000_000;
const MAX_TIMELINE: usize = 200_000;
const MAX_SERIES: usize = 256;
const DISPLAY_POINTS: usize = 4096;
const PUBLIC_FRAME_SOURCES: &[&str] = &[
    "presentmon_present_interval",
    "presentmon_cpu_interval",
    "presentmon_cpu_busy",
    "presentmon_gpu_busy",
    "presentmon_present_api",
    "presentmon_display_interval",
    "presentmon_display_cpu_associated",
    "mangohud_sample",
    "mangohud_legacy_sample",
    "etw_dwm_work",
    "etw_dxgi_present_work",
    "etw_dxgi_present",
    "etw_dxgkrnl_present",
    "surfaceflinger_present",
    "android_frametimeline",
    "gfxinfo",
    "native_sample",
];

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct AnalysisOptions {
    pub target_fps: f64,
    pub start_ms: Option<f64>,
    pub end_ms: Option<f64>,
    pub process_id: Option<u32>,
    pub stream_id: Option<String>,
    pub selected_sources: Vec<String>,
    pub metadata: Option<CaptureMetadata>,
}
impl Default for AnalysisOptions {
    fn default() -> Self {
        Self {
            target_fps: 60.0,
            start_ms: None,
            end_ms: None,
            process_id: None,
            stream_id: None,
            selected_sources: Vec::new(),
            metadata: None,
        }
    }
}
impl AnalysisOptions {
    pub fn validate(&self) -> Result<()> {
        ensure!(
            self.target_fps.is_finite() && (1.0..=10000.0).contains(&self.target_fps),
            "Target FPS must be between 1 and 10000"
        );
        ensure!(
            self.start_ms.is_none_or(|v| v.is_finite() && v >= 0.0)
                && self.end_ms.is_none_or(|v| v.is_finite() && v >= 0.0),
            "Region times must be finite and nonnegative"
        );
        ensure!(
            self.end_ms
                .is_none_or(|end| end > self.start_ms.unwrap_or(0.0)),
            "Region end must follow its start"
        );
        ensure!(
            self.selected_sources.len() <= 128
                && self.selected_sources.iter().all(|s| s.len() <= 128),
            "Invalid source selection"
        );
        ensure!(
            self.stream_id.as_ref().is_none_or(|s| s.len() <= 1024),
            "Stream filter is too long"
        );
        if let Some(metadata) = &self.metadata {
            crate::session_library::validate_metadata(metadata)?;
        }
        Ok(())
    }
    fn contains(&self, time: f64) -> bool {
        self.start_ms.is_none_or(|v| time >= v) && self.end_ms.is_none_or(|v| time <= v)
    }
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct HistogramBin {
    pub lower_ms: f64,
    pub upper_ms: Option<f64>,
    pub count: usize,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct FrameStatistics {
    pub sample_count: usize,
    pub frame_count: usize,
    pub mean_ms: Option<f64>,
    pub p50_ms: Option<f64>,
    pub p95_ms: Option<f64>,
    pub p99_ms: Option<f64>,
    pub low_1pct_fps: Option<f64>,
    pub low_01pct_fps: Option<f64>,
    pub fps: Option<f64>,
    pub max_ms: Option<f64>,
    pub covered_duration_ms: f64,
    pub budget_ms: f64,
    pub budget_breaches: usize,
    pub budget_breach_pct: Option<f64>,
    pub histogram: Vec<HistogramBin>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct FramePoint {
    pub timestamp_ms: f64,
    pub duration_ms: f64,
    pub gap_before_ms: Option<f64>,
    pub complete: bool,
    pub jank_type: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct FrameSeries {
    pub source: String,
    pub time_basis: FrameTimeBasis,
    pub original_time_basis: FrameTimeBasis,
    pub process_id: Option<u32>,
    pub stream_id: Option<String>,
    pub kind: FrameKind,
    pub sampling: FrameSampling,
    pub statistics: FrameStatistics,
    pub points: Vec<FramePoint>,
    pub duplicate_count: usize,
    pub source_loss: u64,
    pub completeness: FrameCompleteness,
    pub timeline_downsampled: bool,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct TimelinePoint {
    pub timestamp_ms: f64,
    pub time_basis: FrameTimeBasis,
    pub metrics: BTreeMap<String, f64>,
    pub collection_ms: f64,
    pub source_loss: u64,
    pub partial: bool,
    pub gap_before_ms: Option<f64>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EvidenceLevel {
    Observed,
    Correlated,
    Insufficient,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Finding {
    pub timestamp_ms: f64,
    pub time_basis: FrameTimeBasis,
    pub category: String,
    pub level: EvidenceLevel,
    pub summary: String,
    pub metric: String,
    pub value: Option<f64>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct AnalysisResult {
    pub schema_version: u32,
    pub timestamp_basis: String,
    pub target_fps: f64,
    pub metadata: CaptureMetadata,
    pub sample_count: usize,
    pub frame_count: usize,
    pub duration_ms: f64,
    pub frame_statistics: Option<FrameStatistics>,
    pub series: Vec<FrameSeries>,
    pub timeline: Vec<TimelinePoint>,
    pub findings: Vec<Finding>,
    pub warnings: Vec<String>,
    pub limitations: Vec<String>,
    pub source_loss: u64,
    pub completeness: FrameCompleteness,
    #[serde(default)]
    pub records_read: usize,
    #[serde(default)]
    pub corrupt_lines: usize,
    #[serde(default)]
    pub segments_read: usize,
    #[serde(default)]
    pub segments_failed: usize,
    #[serde(default)]
    pub record_schema_versions: Vec<u32>,
    #[serde(default)]
    pub loss_counters_known: bool,
}
impl AnalysisResult {
    pub fn markdown(&self) -> String {
        render_markdown(self)
    }
    pub fn privacy_safe(&self) -> Self {
        let mut result = self.clone();
        result.metadata = CaptureMetadata::default();
        for series in &mut result.series {
            series.process_id = None;
            series.stream_id = None;
            if !PUBLIC_FRAME_SOURCES.contains(&series.source.as_str()) {
                series.source = "frame_provider".into();
            }
            for point in &mut series.points {
                point.jank_type = None;
            }
        }
        result
    }
}

#[derive(Clone, Debug, Default)]
pub struct ReadStats {
    pub records: usize,
    pub corrupt_lines: usize,
    pub truncated: bool,
    pub bytes: u64,
    pub first_ts_ms: Option<u64>,
    pub last_ts_ms: Option<u64>,
    pub first_record: Option<&'static str>,
    pub incident_complete: Option<bool>,
    pub format_version: Option<u32>,
    pub format_versions: BTreeSet<u32>,
}

fn record_kind(record: &Record) -> &'static str {
    match record {
        Record::Format { .. } => "format",
        Record::ExternalLog { .. } => "external_log",
        Record::ExternalFrame { .. } => "external_frame",
        Record::Session { .. } => "session",
        Record::Summary(_) => "summary",
        Record::Incident(_) => "incident",
        Record::Sample(_) => "sample",
        Record::Mark(_) => "mark",
        Record::Event { .. } => "event",
    }
}

fn record_ts_ms(record: &Record) -> Option<u64> {
    match record {
        Record::Sample(s) => Some(s.ts_ms),
        Record::Session { ts_ms, .. } | Record::Event { ts_ms, .. } => Some(*ts_ms),
        Record::Mark(t) => Some(t.ts_ms),
        Record::Incident(i) => Some(i.start_ms),
        Record::Summary(s) => Some(s.end_ms),
        Record::ExternalLog { imported_ms, .. } => Some(*imported_ms),
        Record::Format { .. } | Record::ExternalFrame { .. } => None,
    }
}

/// Reads one capture file, skipping damaged lines while preserving bounded memory limits.
pub fn read_records_tolerant(path: &Path, mut visit: impl FnMut(Record)) -> Result<ReadStats> {
    let input = crate::storage::decoded_reader(path)?;
    let mut reader = BufReader::new(input.take(MAX_BYTES + 1));
    let mut stats = ReadStats::default();
    let mut seen_non_format = false;
    let mut line = Vec::new();
    let mut lines_read = 0usize;
    loop {
        line.clear();
        let bytes = match reader
            .by_ref()
            .take(MAX_LINE + 1)
            .read_until(b'\n', &mut line)
        {
            Ok(bytes) => bytes,
            Err(err) => {
                if stats.bytes > 0 || !line.is_empty() {
                    stats.truncated = true;
                    break;
                }
                return Err(err.into());
            }
        };
        if bytes == 0 {
            break;
        }
        stats.bytes += bytes as u64;
        lines_read += 1;
        ensure!(
            stats.bytes <= MAX_BYTES && lines_read <= MAX_RECORDS,
            "{LIMIT_ERROR}"
        );
        if bytes as u64 > MAX_LINE {
            while line.last() != Some(&b'\n') {
                line.clear();
                match reader.by_ref().take(MAX_LINE).read_until(b'\n', &mut line) {
                    Ok(0) => break,
                    Ok(chunk) => {
                        stats.bytes += chunk as u64;
                        ensure!(stats.bytes <= MAX_BYTES, "{LIMIT_ERROR}");
                    }
                    Err(_) => {
                        stats.truncated = true;
                        break;
                    }
                }
            }
            stats.corrupt_lines += 1;
            if stats.truncated {
                break;
            }
            continue;
        }
        if line.iter().all(u8::is_ascii_whitespace) {
            continue;
        }
        match serde_json::from_slice::<Record>(&line) {
            Ok(record) => {
                if let Record::Format { schema_version, .. } = &record {
                    stats.format_version.get_or_insert(*schema_version);
                    stats.format_versions.insert(*schema_version);
                }
                if stats.records == 0 {
                    stats.first_record = Some(record_kind(&record));
                }
                if !seen_non_format && !matches!(&record, Record::Format { .. }) {
                    seen_non_format = true;
                    if let Record::Incident(incident) = &record {
                        stats.incident_complete = Some(incident.complete);
                    }
                }
                if let Some(ts) = record_ts_ms(&record) {
                    stats.first_ts_ms = Some(stats.first_ts_ms.map_or(ts, |prev| prev.min(ts)));
                    stats.last_ts_ms = Some(stats.last_ts_ms.map_or(ts, |prev| prev.max(ts)));
                }
                visit(record);
                stats.records += 1;
            }
            Err(_) => stats.corrupt_lines += 1,
        }
    }
    Ok(stats)
}

/// Reads plain JSONL and native LZ4 archives without an unbounded decompression or line allocation.
pub fn analyze(path: &Path, options: &AnalysisOptions) -> Result<AnalysisResult> {
    analyze_many(&[path.to_path_buf()], options)
}

pub fn analyze_many(paths: &[PathBuf], options: &AnalysisOptions) -> Result<AnalysisResult> {
    options.validate()?;
    ensure!(!paths.is_empty(), "No capture files selected");
    let mut builder = Builder::new(options);
    let mut total_bytes = 0u64;
    let mut records_read = 0usize;
    let mut corrupt_lines = 0usize;
    let mut segments_read = 0usize;
    let mut segments_failed = 0usize;
    let mut segment_errors = Vec::new();
    let mut format_versions = BTreeSet::new();
    let mut has_legacy_segment = false;
    for path in paths {
        if let Ok(meta) = path.metadata() {
            ensure!(meta.len() <= MAX_BYTES, "Capture exceeds 512 MiB");
        }
        let mut push_err: Option<anyhow::Error> = None;
        match read_records_tolerant(path, |record| {
            if push_err.is_none()
                && let Err(err) = builder.push(&record)
            {
                push_err = Some(err);
            }
        }) {
            Ok(stats) => {
                if let Some(err) = push_err {
                    return Err(err);
                }
                if stats.format_versions.is_empty() {
                    has_legacy_segment = true;
                } else {
                    format_versions.extend(&stats.format_versions);
                }
                total_bytes = total_bytes.saturating_add(stats.bytes);
                records_read += stats.records;
                corrupt_lines += stats.corrupt_lines;
                ensure!(
                    total_bytes <= MAX_BYTES && records_read <= MAX_RECORDS,
                    "{LIMIT_ERROR}"
                );
                if stats.truncated {
                    segments_failed += 1;
                } else {
                    segments_read += 1;
                }
            }
            Err(err) => {
                if err.to_string().contains(LIMIT_ERROR) {
                    return Err(err);
                }
                segments_failed += 1;
                let name = path
                    .file_name()
                    .and_then(|n| n.to_str())
                    .unwrap_or("segment");
                segment_errors.push(format!("Capture segment {name} could not be read: {err}"));
            }
        }
    }
    ensure!(records_read > 0, "No readable capture records");
    let mut result = builder.finish()?;
    result.records_read = records_read;
    result.corrupt_lines = corrupt_lines;
    result.segments_read = segments_read;
    result.segments_failed = segments_failed;
    apply_format_metadata(&mut result, &format_versions, has_legacy_segment);
    if corrupt_lines > 0 {
        result.warnings.push(format!(
            "Skipped {corrupt_lines} unreadable capture record(s)."
        ));
    }
    if segments_failed > 0 {
        result.warnings.push(format!(
            "{segments_failed} capture segment(s) could not be read completely."
        ));
    }
    result.warnings.extend(segment_errors);
    Ok(result)
}

pub fn analyze_many_strict(paths: &[PathBuf], options: &AnalysisOptions) -> Result<AnalysisResult> {
    options.validate()?;
    ensure!(!paths.is_empty(), "No capture files selected");
    let mut builder = Builder::new(options);
    let mut line = Vec::new();
    let mut total = 0u64;
    let mut count = 0usize;
    let mut records_read = 0usize;
    let mut format_versions = BTreeSet::new();
    let mut has_legacy_segment = false;
    for path in paths {
        ensure!(
            path.metadata()?.len() <= MAX_BYTES,
            "Capture exceeds 512 MiB"
        );
        let mut reader = BufReader::new(crate::storage::decoded_reader(path)?.take(MAX_BYTES + 1));
        let mut line_no = 0usize;
        let mut segment_formats = BTreeSet::new();
        loop {
            line.clear();
            line_no += 1;
            let bytes = reader
                .by_ref()
                .take(MAX_LINE + 1)
                .read_until(b'\n', &mut line)
                .with_context(|| format!("{}: read error at line {line_no}", path.display()))?;
            if bytes == 0 {
                break;
            }
            total += bytes as u64;
            count += 1;
            ensure!(total <= MAX_BYTES && count <= MAX_RECORDS, "{LIMIT_ERROR}");
            ensure!(
                bytes as u64 <= MAX_LINE,
                "{}: capture record at line {line_no} exceeds 4 MiB",
                path.display()
            );
            if line.iter().all(u8::is_ascii_whitespace) {
                continue;
            }
            let record: Record = serde_json::from_slice(&line).with_context(|| {
                format!(
                    "{}: malformed capture record at line {line_no}",
                    path.display()
                )
            })?;
            if let Record::Format { schema_version, .. } = &record {
                segment_formats.insert(*schema_version);
            }
            builder.push(&record)?;
            records_read += 1;
        }
        if segment_formats.is_empty() {
            has_legacy_segment = true;
        } else {
            format_versions.extend(segment_formats);
        }
    }
    ensure!(records_read > 0, "No readable capture records");
    let mut result = builder.finish()?;
    result.records_read = records_read;
    result.segments_read = paths.len();
    apply_format_metadata(&mut result, &format_versions, has_legacy_segment);
    Ok(result)
}

fn apply_format_metadata(
    result: &mut AnalysisResult,
    format_versions: &BTreeSet<u32>,
    has_legacy_segment: bool,
) {
    result.record_schema_versions = format_versions.iter().copied().collect();
    let mut known = !has_legacy_segment;
    if has_legacy_segment {
        let msg =
            "This capture predates the record format marker; loss counters are treated as unknown."
                .to_string();
        if !result.limitations.contains(&msg) {
            result.limitations.push(msg);
        }
    }
    for &version in format_versions {
        if version > RECORD_SCHEMA_VERSION {
            known = false;
            let msg =
                format!("The capture was written by a newer record format (version {version}).");
            if !result.warnings.contains(&msg) {
                result.warnings.push(msg);
            }
        } else if version == 0 {
            known = false;
            let msg = "The capture uses an unsupported record format (version 0).".to_string();
            if !result.warnings.contains(&msg) {
                result.warnings.push(msg);
            }
        }
    }
    result.loss_counters_known = known;
}

pub fn analyze_records(records: &[Record], options: &AnalysisOptions) -> Result<AnalysisResult> {
    options.validate()?;
    ensure!(records.len() <= MAX_RECORDS, "Too many records to analyze");
    let mut builder = Builder::new(options);
    let mut format_versions = BTreeSet::new();
    for record in records {
        if let Record::Format { schema_version, .. } = record {
            format_versions.insert(*schema_version);
        }
        builder.push(record)?;
    }
    let mut result = builder.finish()?;
    apply_format_metadata(&mut result, &format_versions, false);
    Ok(result)
}

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
struct SeriesKey {
    source: String,
    basis: FrameTimeBasis,
    anchor: Option<u64>,
    process: Option<u32>,
    stream: Option<String>,
    kind: FrameKind,
    sampling: FrameSampling,
}

struct Builder<'a> {
    options: &'a AnalysisOptions,
    observations: BTreeMap<SeriesKey, Vec<FrameObservation>>,
    timeline: Vec<TimelinePoint>,
    findings: Vec<Finding>,
    count: usize,
    observation_count: usize,
    utc_origin: Option<f64>,
    imported_relative: bool,
    warnings: BTreeSet<String>,
    limitations: BTreeSet<String>,
    source_loss: u64,
    incomplete: bool,
    loss_counters: BTreeMap<String, u64>,
    recorded_hardware: BTreeSet<String>,
    recorded_os: BTreeSet<String>,
}
impl<'a> Builder<'a> {
    fn new(options: &'a AnalysisOptions) -> Self {
        Self {
            options,
            observations: BTreeMap::new(),
            timeline: Vec::new(),
            findings: Vec::new(),
            count: 0,
            observation_count: 0,
            utc_origin: None,
            imported_relative: false,
            warnings: BTreeSet::new(),
            limitations: BTreeSet::new(),
            source_loss: 0,
            incomplete: false,
            loss_counters: BTreeMap::new(),
            recorded_hardware: BTreeSet::new(),
            recorded_os: BTreeSet::new(),
        }
    }
    fn loss_delta(&mut self, key: String, current: u64) -> u64 {
        let previous = self.loss_counters.insert(key, current).unwrap_or(0);
        if current >= previous {
            current - previous
        } else {
            current
        }
    }
    fn observe(&mut self, observation: &FrameObservation) -> Result<()> {
        if self
            .options
            .process_id
            .is_some_and(|p| observation.process_id != Some(p))
            || self
                .options
                .stream_id
                .as_ref()
                .is_some_and(|s| observation.stream_id.as_ref() != Some(s))
        {
            return Ok(());
        }
        if !self.options.selected_sources.is_empty()
            && !self
                .options
                .selected_sources
                .iter()
                .any(|s| s == &observation.source || s == "frames")
        {
            return Ok(());
        }
        ensure!(
            observation.timestamp_ms.is_finite()
                && observation.timestamp_ms >= 0.0
                && observation.duration_ms.is_finite()
                && (observation.duration_ms > 0.0
                    || (observation.kind == FrameKind::WorkDuration
                        && observation.duration_ms == 0.0))
                && observation.duration_ms <= 3_600_000.0,
            "Invalid raw frame observation"
        );
        ensure!(
            observation.source.len() <= 128
                && observation
                    .stream_id
                    .as_ref()
                    .is_none_or(|s| s.len() <= 1024)
                && observation
                    .jank_type
                    .as_ref()
                    .is_none_or(|s| s.len() <= 1024),
            "Frame provenance exceeds its size bound"
        );
        self.observation_count += 1;
        ensure!(
            self.observation_count <= MAX_OBSERVATIONS,
            "Capture exceeds one million frame observations"
        );
        let key = SeriesKey {
            source: observation.source.clone(),
            basis: observation.time_basis,
            anchor: observation.utc_anchor_ms,
            process: observation.process_id,
            stream: observation.stream_id.clone(),
            kind: observation.kind,
            sampling: observation.sampling,
        };
        ensure!(
            self.observations.contains_key(&key) || self.observations.len() < MAX_SERIES,
            "Capture exceeds 256 frame series"
        );
        if observation.time_basis == FrameTimeBasis::UnixEpoch
            || observation.utc_anchor_ms.is_some()
        {
            let start = observation.timestamp_ms
                + if observation.time_basis == FrameTimeBasis::UnixEpoch {
                    0.0
                } else {
                    observation.utc_anchor_ms.unwrap_or(0) as f64
                }
                - observation.duration_ms;
            self.utc_origin = Some(self.utc_origin.map_or(start, |v| v.min(start)));
        }
        self.observations
            .entry(key)
            .or_default()
            .push(observation.clone());
        Ok(())
    }
    fn push(&mut self, record: &Record) -> Result<()> {
        match record {
            Record::ExternalLog {
                time_basis, source, ..
            } => {
                self.imported_relative = time_basis == "relative";
                if source == "presentmon" {
                    self.recorded_os.insert("Windows".into());
                }
            }
            Record::ExternalFrame {
                elapsed_ns,
                frametime_ms,
                ..
            } => {
                self.observe(&FrameObservation {
                    timestamp_ms: *elapsed_ns as f64 / 1_000_000.0,
                    duration_ms: *frametime_ms,
                    source: "mangohud_legacy_sample".into(),
                    sampling: FrameSampling::Sampled,
                    ..Default::default()
                })?;
                self.limitations.insert("Legacy MangoHud rows have unknown logging cadence; full-frame percentiles and lows are unavailable.".into());
            }
            Record::Sample(sample) => self.sample(sample)?,
            Record::Summary(summary) => self.summary(summary)?,
            Record::Incident(header) if !header.complete => {
                self.incomplete = true;
                self.warnings
                    .insert("The capture window is incomplete.".into());
            }
            Record::Session { warnings, .. } if !warnings.is_empty() => {
                self.warnings
                    .insert("The recording session reported provider warnings.".into());
            }
            _ => {}
        }
        Ok(())
    }
    fn summary(&mut self, summary: &Summary) -> Result<()> {
        self.limitations.insert("Summary records contain aggregate samples; raw frame distributions cannot be reconstructed.".into());
        self.count += summary.samples;
        let basis = if (summary.start_ms == 0 && summary.end_ms == 0) || self.imported_relative {
            FrameTimeBasis::Relative
        } else {
            FrameTimeBasis::UnixEpoch
        };
        if basis == FrameTimeBasis::UnixEpoch && summary.start_ms > 0 {
            let origin = summary.start_ms as f64;
            self.utc_origin = Some(self.utc_origin.map_or(origin, |v| v.min(origin)));
        }
        let mut by_ts: BTreeMap<u64, TimelinePoint> = BTreeMap::new();
        let mut insert_metric = |ts_ms: u64, key: &str, value: f64| {
            if !value.is_finite() {
                return;
            }
            if basis == FrameTimeBasis::UnixEpoch && ts_ms > 0 {
                let ts_f = ts_ms as f64;
                self.utc_origin = Some(self.utc_origin.map_or(ts_f, |v| v.min(ts_f)));
            }
            let point = by_ts.entry(ts_ms).or_insert_with(|| TimelinePoint {
                timestamp_ms: ts_ms as f64,
                time_basis: basis,
                ..Default::default()
            });
            if key == MetricKey::CollectionMs.as_str() {
                point.collection_ms = value;
            }
            point.metrics.insert(key.into(), value);
        };
        for (raw_key, stats) in &summary.metrics {
            let Some(metric) = MetricKey::from_summary_key(raw_key) else {
                continue;
            };
            let canonical = metric.as_str();
            let min_ts = if stats.min_value_ts_ms == 0 {
                summary.start_ms
            } else {
                stats.min_value_ts_ms
            };
            let max_ts = if stats.max_value_ts_ms == 0 {
                summary.end_ms
            } else {
                stats.max_value_ts_ms
            };
            insert_metric(min_ts, canonical, stats.min);
            insert_metric(max_ts, canonical, stats.max);
        }
        for point in by_ts.into_values() {
            ensure!(
                self.timeline.len() < MAX_TIMELINE,
                "Capture exceeds 200000 telemetry samples"
            );
            self.timeline.push(point);
        }
        Ok(())
    }
    fn sample(&mut self, sample: &Sample) -> Result<()> {
        self.count += 1;
        if sample.android.is_some() {
            self.recorded_os.insert("Android".into());
        }
        if sample
            .frames
            .observations
            .iter()
            .any(|o| o.source.starts_with("etw_"))
        {
            self.recorded_os.insert("Windows".into());
        }
        for adapter in &sample.gpu.adapters {
            if self.recorded_hardware.len() < 8
                && !adapter.name.is_empty()
                && adapter.name != "Imported GPU telemetry"
            {
                self.recorded_hardware
                    .insert(adapter.name.chars().take(128).collect());
            }
        }
        ensure!(
            self.timeline.len() < MAX_TIMELINE,
            "Capture exceeds 200000 telemetry samples"
        );
        let basis = if sample.ts_ms == 0 || self.imported_relative {
            FrameTimeBasis::Relative
        } else {
            FrameTimeBasis::UnixEpoch
        };
        let timestamp = if basis == FrameTimeBasis::Relative {
            sample.elapsed_ms as f64
        } else {
            sample.ts_ms as f64
        };
        if basis == FrameTimeBasis::UnixEpoch {
            self.utc_origin = Some(self.utc_origin.map_or(timestamp, |v| v.min(timestamp)));
        }
        let frame_delta = self.loss_delta(
            format!("frames:{}", sample.frames.source),
            u64::from(sample.frames.events_lost),
        );
        let kernel_delta = self.loss_delta("kernel".into(), sample.dpc.events_lost);
        let raw_frame_loss = sample
            .frames
            .observations
            .iter()
            .map(|o| o.lost_events)
            .fold(0u64, u64::saturating_add);
        let frame_loss = frame_delta.max(raw_frame_loss);
        let mut point = TimelinePoint {
            timestamp_ms: timestamp,
            time_basis: basis,
            collection_ms: finite(Some(sample.collection_ms)).unwrap_or(0.0),
            source_loss: frame_loss
                .saturating_add(kernel_delta)
                .saturating_add(sample.dpc.discarded_events),
            partial: sample.source_status.values().any(|s| s.partial),
            ..Default::default()
        };
        let mut add = |key: &str, value: Option<f64>| {
            if let Some(v) = finite(value) {
                point.metrics.insert(key.into(), v);
            }
        };
        add(MetricKey::CpuPct.as_str(), sample.cpu.usage_pct);
        add(
            MetricKey::RamUsedPct.as_str(),
            (sample.memory.total_bytes > 0).then(|| {
                sample.memory.used_bytes as f64 / sample.memory.total_bytes as f64 * 100.0
            }),
        );
        add(
            MetricKey::RamAvailableBytes.as_str(),
            (sample.memory.total_bytes > 0).then_some(sample.memory.available_bytes as f64),
        );
        add(
            MetricKey::RamUsedBytes.as_str(),
            (sample.memory.total_bytes > 0 || sample.memory.used_bytes > 0)
                .then_some(sample.memory.used_bytes as f64),
        );
        add(
            MetricKey::PageReadsSec.as_str(),
            sample.memory.page_reads_sec,
        );
        add(MetricKey::DpcPct.as_str(), sample.dpc.time_pct);
        add(MetricKey::IsrPct.as_str(), sample.dpc.interrupt_pct);
        add(
            "dpc_events_lost",
            (sample.dpc.events_lost > 0).then_some(sample.dpc.events_lost as f64),
        );
        add(MetricKey::CollectionMs.as_str(), Some(sample.collection_ms));
        add(
            MetricKey::SampleIntervalMs.as_str(),
            Some(sample.interval_ms as f64),
        );
        add(MetricKey::ReportedFps.as_str(), sample.frames.fps);
        add(
            MetricKey::SampledFrameTimeMs.as_str(),
            sample.frames.frame_time_ms,
        );
        add(
            MetricKey::SampledMaxFrameTimeMs.as_str(),
            sample.frames.max_frame_time_ms,
        );
        add(
            "cpu_frequency_mhz",
            maximum(sample.cpu.cores.iter().filter_map(|c| c.frequency_mhz)),
        );
        add(
            "cpu_effective_frequency_mhz",
            maximum(
                sample
                    .cpu
                    .cores
                    .iter()
                    .filter_map(|c| c.effective_frequency_mhz),
            ),
        );
        add(
            "disk_read_latency_ms",
            maximum(sample.disk.devices.iter().filter_map(|d| d.read_latency_ms)),
        );
        add(
            "disk_write_latency_ms",
            maximum(
                sample
                    .disk
                    .devices
                    .iter()
                    .filter_map(|d| d.write_latency_ms),
            ),
        );
        add(
            "disk_queue",
            maximum(sample.disk.devices.iter().filter_map(|d| d.queue)),
        );
        add(
            "disk_read_mb_sec",
            sum_options(sample.disk.devices.iter().filter_map(|d| d.read_mb_sec)),
        );
        add(
            "disk_write_mb_sec",
            sum_options(sample.disk.devices.iter().filter_map(|d| d.write_mb_sec)),
        );
        add(
            "gpu_pct",
            maximum(sample.gpu.adapters.iter().filter_map(|a| a.usage_pct)),
        );
        for adapter in &sample.gpu.adapters {
            if let Some(sensor) = adapter.sensors.as_ref().or(adapter.nvml.as_ref()) {
                for (key, value) in [
                    ("gpu_frequency_mhz", sensor.core_mhz.map(f64::from)),
                    ("gpu_temperature_c", sensor.temperature_c.map(f64::from)),
                    ("gpu_power_w", sensor.power_w),
                ] {
                    if let Some(v) = finite(value) {
                        point
                            .metrics
                            .entry(key.into())
                            .and_modify(|old| *old = old.max(v))
                            .or_insert(v);
                    }
                }
                if let Some(flags) = sensor.clocks_throttle_reasons.filter(|v| *v != 0) {
                    point
                        .metrics
                        .insert("gpu_throttle_flags".into(), flags as f64);
                    self.findings.push(finding(timestamp, basis, "throttling", EvidenceLevel::Observed, "The GPU provider reported active clock-throttling flags; this does not identify the cause of a frame delay.", "gpu_throttle_flags", Some(flags as f64)));
                }
                if sensor
                    .clocks_throttle_reasons
                    .is_some_and(|flags| flags & 0x60 != 0)
                    || sensor
                        .throttle_reasons
                        .iter()
                        .any(|s| s.to_ascii_lowercase().contains("thermal"))
                {
                    point
                        .metrics
                        .insert("thermal_throttling_confirmed".into(), 1.0);
                    self.findings.push(finding(
                        timestamp,
                        basis,
                        "thermal",
                        EvidenceLevel::Observed,
                        "The GPU provider explicitly reported a thermal throttling condition.",
                        "thermal_throttling_confirmed",
                        Some(1.0),
                    ));
                }
            }
        }
        for spike in &sample.dpc.spikes {
            if !spike.duration_ms.is_finite() {
                continue;
            }
            let spike_time = if basis == FrameTimeBasis::UnixEpoch {
                spike.ts_ms as f64
            } else {
                timestamp
            };
            let is_isr = spike.kind.eq_ignore_ascii_case("isr");
            let metric = if is_isr {
                "isr_duration_ms"
            } else {
                "dpc_duration_ms"
            };
            point
                .metrics
                .entry(metric.into())
                .and_modify(|v| *v = v.max(spike.duration_ms))
                .or_insert(spike.duration_ms);
            self.findings.push(finding(spike_time, basis, if is_isr { "isr" } else { "dpc" }, EvidenceLevel::Observed, "A kernel callback exceeded the recorder threshold; only threshold crossings were retained.", metric, Some(spike.duration_ms)));
        }
        if let Some(android) = &sample.android {
            for (key, value) in [
                (MetricKey::ReportedFps.as_str(), android.fps),
                (MetricKey::SampledFrameTimeMs.as_str(), android.frame_ms),
                ("cpu_frequency_mhz", android.cpu_frequency_mhz),
                ("gpu_frequency_mhz", android.gpu_frequency_mhz),
                ("cpu_temperature_c", android.cpu_temperature_c),
                ("gpu_temperature_c", android.gpu_temperature_c),
                ("thermal_status", android.thermal_status.map(f64::from)),
                ("battery_temperature_c", android.battery_temperature_c),
            ] {
                if let Some(value) = finite(value) {
                    point.metrics.insert(key.into(), value);
                }
            }
            for (key, value) in [
                ("battery_current_ma", android.battery_current_ma),
                ("battery_voltage_v", android.battery_voltage_v),
                ("battery_power_w", android.battery_power_w),
                ("recorder_cpu_pct", android.own_cpu_pct),
                (
                    "recorder_working_set_bytes",
                    android.own_memory_bytes.map(|v| v as f64),
                ),
            ] {
                if let Some(value) = finite(value) {
                    point.metrics.insert(key.into(), value);
                }
            }
            if android.thermal_status.is_some_and(|s| s >= 3) {
                self.findings.push(finding(timestamp, basis, "thermal", EvidenceLevel::Observed, "Android reported severe or higher thermal status; the platform status is retained as thermal evidence.", "thermal_status", android.thermal_status.map(f64::from)));
            }
        }
        if let Some(diagnostics) = &sample.diagnostics {
            let faults = &diagnostics.hard_faults;
            // DPC and hard-fault providers share one kernel ETW session; count its loss once.
            point.source_loss = frame_loss
                .saturating_add(kernel_delta.max(faults.lost_events))
                .saturating_add(sample.dpc.discarded_events);
            if !faults.processes.is_empty() {
                point.metrics.insert(
                    "hard_faults".into(),
                    faults.processes.iter().map(|p| p.count as f64).sum(),
                );
                point.metrics.insert(
                    "hard_fault_io_ms".into(),
                    faults
                        .processes
                        .iter()
                        .filter_map(|p| finite(Some(p.total_io_ms)))
                        .sum(),
                );
            }
            if let Some(value) = maximum(
                diagnostics
                    .task_delays
                    .processes
                    .iter()
                    .filter_map(|p| p.cpu_wait_ms),
            ) {
                point.metrics.insert("task_cpu_wait_ms".into(), value);
            }
            if let Some(value) = maximum(
                diagnostics
                    .task_delays
                    .processes
                    .iter()
                    .filter_map(|p| p.io_wait_ms),
            ) {
                point.metrics.insert("task_io_wait_ms".into(), value);
            }
            if let Some(value) = finite(diagnostics.recorder.cpu_pct) {
                point.metrics.insert("recorder_cpu_pct".into(), value);
            }
            if let Some(value) = diagnostics.recorder.working_set_bytes {
                point
                    .metrics
                    .insert("recorder_working_set_bytes".into(), value as f64);
            }
            for sensor in &diagnostics.sensors.readings {
                if !sensor.value.is_finite() {
                    continue;
                }
                let name = sensor.name.to_ascii_lowercase();
                let key = match sensor.unit.as_str() {
                    "C" | "°C" | "celsius" => {
                        if name.contains("cpu") {
                            "cpu_temperature_c"
                        } else if name.contains("gpu") {
                            "gpu_temperature_c"
                        } else {
                            "temperature_c"
                        }
                    }
                    "MHz" | "mhz" => {
                        if name.contains("memory") {
                            "gpu_memory_frequency_mhz"
                        } else if name.contains("cpu") {
                            "cpu_frequency_mhz"
                        } else if name.contains("gpu") {
                            "gpu_frequency_mhz"
                        } else {
                            "frequency_mhz"
                        }
                    }
                    "W" | "watts" => {
                        if name.contains("cpu") {
                            "cpu_power_w"
                        } else if name.contains("gpu") {
                            "gpu_power_w"
                        } else {
                            "power_w"
                        }
                    }
                    _ => continue,
                };
                point
                    .metrics
                    .entry(key.into())
                    .and_modify(|v| *v = v.max(sensor.value))
                    .or_insert(sensor.value);
            }
        }
        self.timeline.push(point);
        if sample.frames.observations.is_empty() {
            if let Some(duration) = sample
                .frames
                .frame_time_ms
                .filter(|v| v.is_finite() && *v > 0.0)
            {
                self.observe(&FrameObservation {
                    timestamp_ms: timestamp,
                    time_basis: basis,
                    duration_ms: duration,
                    source: if sample.frames.source.is_empty() {
                        "native_sample".into()
                    } else {
                        format!("{}_sample", sample.frames.source)
                    },
                    process_id: (sample.frames.pid > 0).then_some(sample.frames.pid),
                    sampling: FrameSampling::Sampled,
                    ..Default::default()
                })?;
            }
            self.limitations.insert("Aggregate recorder samples are sampled telemetry. They cannot establish a complete frame distribution, frame percentiles, or lows.".into());
        } else {
            for observation in &sample.frames.observations {
                self.observe(observation)?;
            }
        }
        if self.findings.len() > 8192 {
            self.findings.truncate(8192);
            self.limitations.insert("Repeated provider findings were bounded; retained measurements preserve peaks and gaps.".into());
        }
        Ok(())
    }
    fn finish(mut self) -> Result<AnalysisResult> {
        let utc_origin = self.utc_origin.unwrap_or(0.0);
        let mut series = Vec::new();
        let mut breaches: BTreeMap<FrameTimeBasis, Vec<f64>> = BTreeMap::new();
        let mut has_unknown = false;
        for (key, mut observations) in self.observations {
            observations.sort_by(|a, b| a.timestamp_ms.total_cmp(&b.timestamp_ms));
            let original_count = observations.len();
            if observations.windows(2).any(|pair| {
                pair[0].timestamp_ms == pair[1].timestamp_ms
                    && pair[0].duration_ms != pair[1].duration_ms
            }) {
                self.warnings.insert("Conflicting duplicate frame identities were found; one observation per identity was retained.".into());
            }
            observations.dedup_by(|a, b| a.timestamp_ms == b.timestamp_ms);
            let duplicate_count = original_count - observations.len();
            let monotonic_origin = observations
                .first()
                .map_or(0.0, |o| (o.timestamp_ms - o.duration_ms).max(0.0));
            let basis = if key.basis == FrameTimeBasis::UnixEpoch || key.anchor.is_some() {
                FrameTimeBasis::UnixEpoch
            } else {
                key.basis
            };
            let mut points = Vec::new();
            let mut lost = 0u64;
            let mut complete = FrameCompleteness::Complete;
            let mut previous = None;
            for observation in observations {
                let timestamp = normalize_time(
                    observation.timestamp_ms,
                    key.basis,
                    key.anchor,
                    utc_origin,
                    monotonic_origin,
                );
                if !self.options.contains(timestamp) {
                    continue;
                }
                // Exclude boundary-straddling intervals from region distributions and denominators.
                if key.kind != FrameKind::WorkDuration
                    && self
                        .options
                        .start_ms
                        .is_some_and(|start| timestamp - observation.duration_ms < start - 0.000001)
                {
                    continue;
                }
                let gap = previous
                    .map(|last: f64| (timestamp - last - observation.duration_ms).max(0.0))
                    .filter(|v| *v > 0.1);
                previous = Some(timestamp);
                lost = lost.saturating_add(observation.lost_events);
                complete = merge_completeness(complete, observation.completeness);
                if observation.jank_type.as_ref().is_some_and(|j| {
                    !matches!(
                        j.as_str(),
                        "" | "0" | "None" | "none" | "Unspecified" | "unspecified"
                    )
                }) && self.findings.len() < 8192
                {
                    self.findings.push(finding(timestamp, basis, "frame_classification", EvidenceLevel::Observed, "The OS frame timeline supplied an explicit classification, retained with the observation. Advisory classes such as buffer stuffing alone do not confirm visible jank.", "os_frame_classification", None));
                }
                points.push(FramePoint {
                    timestamp_ms: timestamp,
                    duration_ms: observation.duration_ms,
                    gap_before_ms: gap,
                    complete: observation.completeness == FrameCompleteness::Complete
                        && observation.lost_events == 0,
                    jank_type: observation.jank_type,
                });
            }
            if points.is_empty() {
                continue;
            }
            if lost > 0 || points.iter().any(|p| p.gap_before_ms.is_some()) {
                complete = FrameCompleteness::Partial;
            }
            has_unknown |=
                complete == FrameCompleteness::Unknown || key.sampling == FrameSampling::Sampled;
            let statistics = statistics(&points, key.kind, key.sampling, self.options.target_fps);
            if key.sampling == FrameSampling::Sampled {
                self.limitations.insert("Sampled frame values are not a per-frame population. Their percentiles, FPS and percentile lows are intentionally unavailable.".into());
            }
            if basis != FrameTimeBasis::UnixEpoch
                && self
                    .timeline
                    .iter()
                    .any(|p| p.time_basis == FrameTimeBasis::UnixEpoch)
            {
                self.warnings.insert("Unanchored relative or monotonic frames cannot be synchronized with UTC telemetry.".into());
            }
            if complete != FrameCompleteness::Complete {
                self.limitations.insert("Frame statistics describe observed frames; provider loss, unknown completeness or gaps can omit frames.".into());
            }
            self.incomplete |= complete == FrameCompleteness::Partial;
            if matches!(
                key.kind,
                FrameKind::PresentInterval | FrameKind::CpuFrameInterval
            ) && key.sampling == FrameSampling::PerFrame
            {
                breaches.entry(basis).or_default().extend(
                    points
                        .iter()
                        .filter(|p| p.duration_ms > 1000.0 / self.options.target_fps)
                        .map(|p| p.timestamp_ms),
                );
            }
            let downsampled = points.len() > DISPLAY_POINTS;
            reduce_frames(&mut points);
            series.push(FrameSeries {
                source: key.source,
                time_basis: basis,
                original_time_basis: key.basis,
                process_id: key.process,
                stream_id: key.stream,
                kind: key.kind,
                sampling: key.sampling,
                statistics,
                points,
                duplicate_count,
                source_loss: lost,
                completeness: complete,
                timeline_downsampled: downsampled,
            });
        }
        self.timeline.sort_by(|a, b| {
            a.time_basis
                .cmp(&b.time_basis)
                .then(a.timestamp_ms.total_cmp(&b.timestamp_ms))
        });
        let mut previous: BTreeMap<FrameTimeBasis, f64> = BTreeMap::new();
        for point in &mut self.timeline {
            if point.time_basis == FrameTimeBasis::UnixEpoch {
                point.timestamp_ms -= utc_origin;
            }
            let expected = point
                .metrics
                .get(MetricKey::SampleIntervalMs.as_str())
                .copied()
                .unwrap_or(0.0)
                .max(1.0);
            point.gap_before_ms = previous
                .insert(point.time_basis, point.timestamp_ms)
                .map(|last| point.timestamp_ms - last)
                .filter(|gap| *gap > expected * 1.5);
        }
        self.timeline
            .retain(|p| self.options.contains(p.timestamp_ms));
        let selected_samples = self.timeline.len();
        self.incomplete |= self.timeline.iter().any(|p| p.partial || p.source_loss > 0);
        self.source_loss = self.source_loss.saturating_add(
            self.timeline
                .iter()
                .map(|p| p.source_loss)
                .fold(0u64, u64::saturating_add),
        );
        for times in breaches.values_mut() {
            times.sort_by(f64::total_cmp);
        }
        // Filters for process/stream constrain frame statistics. System telemetry remains system-wide.
        if self.options.process_id.is_some() || self.options.stream_id.is_some() {
            self.limitations.insert("Process and stream filters apply to frame observations. CPU, RAM, disks and other system telemetry remain system-wide.".into());
        }
        for finding in &mut self.findings {
            if finding.time_basis == FrameTimeBasis::UnixEpoch {
                finding.timestamp_ms -= utc_origin;
            }
        }
        self.findings
            .retain(|f| self.options.contains(f.timestamp_ms));
        for point in &self.timeline {
            for (metric, threshold, category, summary) in [
                (
                    MetricKey::CpuPct.as_str(),
                    90.0,
                    "cpu",
                    "High CPU utilization was observed.",
                ),
                (
                    MetricKey::RamUsedPct.as_str(),
                    90.0,
                    "memory",
                    "High RAM use was observed; use alone does not establish memory pressure.",
                ),
                (
                    "disk_read_latency_ms",
                    20.0,
                    "disk",
                    "Elevated disk read latency was observed.",
                ),
                (
                    "disk_write_latency_ms",
                    20.0,
                    "disk",
                    "Elevated disk write latency was observed.",
                ),
                (
                    MetricKey::DpcPct.as_str(),
                    5.0,
                    "dpc",
                    "Elevated DPC CPU time was observed.",
                ),
                (
                    MetricKey::IsrPct.as_str(),
                    5.0,
                    "isr",
                    "Elevated interrupt CPU time was observed.",
                ),
                ("gpu_pct", 95.0, "gpu", "High GPU utilization was observed."),
                (
                    "hard_faults",
                    1.0,
                    "memory",
                    "Hard page faults were observed by the event provider.",
                ),
            ] {
                if let Some(value) = point
                    .metrics
                    .get(metric)
                    .filter(|v| **v >= threshold && self.findings.len() < 8192)
                {
                    self.findings.push(finding(
                        point.timestamp_ms,
                        point.time_basis,
                        category,
                        EvidenceLevel::Observed,
                        summary,
                        metric,
                        Some(*value),
                    ));
                    let window = point
                        .metrics
                        .get(MetricKey::SampleIntervalMs.as_str())
                        .copied()
                        .unwrap_or(1000.0)
                        .max(1.0);
                    let nearby_frame = breaches.get(&point.time_basis).is_some_and(|times| {
                        let i = times.partition_point(|t| *t < point.timestamp_ms - window);
                        times
                            .get(i)
                            .is_some_and(|t| *t <= point.timestamp_ms + window)
                    });
                    if nearby_frame {
                        self.findings.push(finding(point.timestamp_ms, point.time_basis, category, EvidenceLevel::Correlated, "This measurement coincided with a frame budget breach. Timing correlation does not establish causation.", metric, Some(*value)));
                    }
                }
            }
        }
        for pair in self.timeline.windows(2) {
            if pair[0].time_basis != pair[1].time_basis || pair[1].gap_before_ms.is_some() {
                continue;
            }
            for key in ["cpu_frequency_mhz", "gpu_frequency_mhz", "frequency_mhz"] {
                if let (Some(before), Some(after)) =
                    (pair[0].metrics.get(key), pair[1].metrics.get(key))
                    && *before > 0.0
                    && *after < before * 0.8
                    && self.findings.len() < 8192
                {
                    self.findings.push(finding(pair[1].timestamp_ms, pair[1].time_basis, "frequency", EvidenceLevel::Insufficient, "A clock frequency reduction was observed. A frequency change alone cannot confirm thermal throttling.", key, Some(*after)));
                }
            }
        }
        self.findings.sort_by(|a, b| {
            a.time_basis
                .cmp(&b.time_basis)
                .then(a.timestamp_ms.total_cmp(&b.timestamp_ms))
        });
        let findings_truncated = self.findings.len() > 4096;
        // Keep rare categories and confirmed state reports when a long busy trace is bounded.
        if findings_truncated {
            let mut counts = BTreeMap::new();
            self.findings.retain(|f| {
                let n = counts
                    .entry((f.category.clone(), format!("{:?}", f.level)))
                    .or_insert(0usize);
                *n += 1;
                *n <= 256
            });
            self.findings.truncate(4096);
            self.limitations.insert("Repeated findings were bounded; complete measurements remain represented in statistics and the retained timeline.".into());
        }
        let candidates: Vec<_> = series
            .iter()
            .filter(|s| {
                matches!(
                    s.kind,
                    FrameKind::PresentInterval | FrameKind::CpuFrameInterval
                ) && s.sampling == FrameSampling::PerFrame
            })
            .collect();
        let frame_statistics = if candidates.len() == 1 {
            Some(candidates[0].statistics.clone())
        } else {
            if candidates.len() > 1 {
                self.warnings.insert("Multiple frame streams are present. Select a process, stream or source before interpreting one overall FPS or low.".into());
            }
            None
        };
        let frame_count = series
            .iter()
            .filter(|s| {
                matches!(
                    s.kind,
                    FrameKind::PresentInterval | FrameKind::CpuFrameInterval
                ) && s.sampling == FrameSampling::PerFrame
            })
            .map(|s| s.statistics.frame_count)
            .sum();
        let duration_ms = self
            .timeline
            .iter()
            .map(|p| p.timestamp_ms)
            .chain(
                series
                    .iter()
                    .flat_map(|s| s.points.iter().map(|p| p.timestamp_ms)),
            )
            .fold(0.0f64, f64::max)
            - self.options.start_ms.unwrap_or(0.0);
        if self.timeline.len() > DISPLAY_POINTS {
            self.limitations.insert("The displayed telemetry timeline retains per-bucket extrema and gap boundaries; statistics use all accepted observations.".into());
        }
        reduce_timeline(&mut self.timeline);
        self.limitations.insert("Resource peaks and temporal correlations are evidence for investigation, not proof of a root cause.".into());
        let mut metadata = self.options.metadata.clone().unwrap_or_default();
        if metadata.hardware.is_empty() && !self.recorded_hardware.is_empty() {
            metadata.hardware = format!(
                "GPU: {}",
                self.recorded_hardware
                    .into_iter()
                    .collect::<Vec<_>>()
                    .join("; ")
            )
            .chars()
            .take(1024)
            .collect();
        }
        if metadata.os.is_empty() {
            metadata.os = self.recorded_os.into_iter().collect::<Vec<_>>().join(" / ");
        }
        Ok(AnalysisResult {
            schema_version: 1,
            timestamp_basis: "capture_relative_ms_per_clock_domain".into(),
            target_fps: self.options.target_fps,
            metadata,
            sample_count: selected_samples,
            frame_count,
            duration_ms: duration_ms.max(0.0),
            frame_statistics,
            series,
            timeline: self.timeline,
            findings: self.findings,
            warnings: self.warnings.into_iter().collect(),
            limitations: self.limitations.into_iter().collect(),
            source_loss: self.source_loss,
            completeness: if self.incomplete {
                FrameCompleteness::Partial
            } else if has_unknown || self.observation_count == 0 {
                FrameCompleteness::Unknown
            } else {
                FrameCompleteness::Complete
            },
            records_read: 0,
            corrupt_lines: 0,
            segments_read: 0,
            segments_failed: 0,
            record_schema_versions: Vec::new(),
            loss_counters_known: true,
        })
    }
}

fn finite(value: Option<f64>) -> Option<f64> {
    value.filter(|v| v.is_finite())
}
fn maximum(values: impl Iterator<Item = f64>) -> Option<f64> {
    values.filter(|v| v.is_finite()).reduce(f64::max)
}
fn sum_options(values: impl Iterator<Item = f64>) -> Option<f64> {
    values.filter(|v| v.is_finite()).reduce(|a, b| a + b)
}
fn finding(
    timestamp_ms: f64,
    time_basis: FrameTimeBasis,
    category: &str,
    level: EvidenceLevel,
    summary: &str,
    metric: &str,
    value: Option<f64>,
) -> Finding {
    Finding {
        timestamp_ms,
        time_basis,
        category: category.into(),
        level,
        summary: summary.into(),
        metric: metric.into(),
        value,
    }
}
fn merge_completeness(a: FrameCompleteness, b: FrameCompleteness) -> FrameCompleteness {
    if a == FrameCompleteness::Partial || b == FrameCompleteness::Partial {
        FrameCompleteness::Partial
    } else if a == FrameCompleteness::Unknown || b == FrameCompleteness::Unknown {
        FrameCompleteness::Unknown
    } else {
        FrameCompleteness::Complete
    }
}
fn normalize_time(
    time: f64,
    basis: FrameTimeBasis,
    anchor: Option<u64>,
    utc_origin: f64,
    monotonic_origin: f64,
) -> f64 {
    if basis == FrameTimeBasis::UnixEpoch {
        time - utc_origin
    } else if let Some(anchor) = anchor {
        anchor as f64 + time - utc_origin
    } else if basis == FrameTimeBasis::Monotonic {
        time - monotonic_origin
    } else {
        time
    }
}
fn nearest_rank(sorted: &[f64], percentile: f64) -> Option<f64> {
    (!sorted.is_empty()).then(|| {
        sorted[((sorted.len() as f64 * percentile).ceil() as usize)
            .saturating_sub(1)
            .min(sorted.len() - 1)]
    })
}
fn statistics(
    points: &[FramePoint],
    kind: FrameKind,
    sampling: FrameSampling,
    target: f64,
) -> FrameStatistics {
    let mut durations: Vec<_> = points.iter().map(|p| p.duration_ms).collect();
    durations.sort_by(f64::total_cmp);
    let frame = sampling == FrameSampling::PerFrame;
    let interval = kind != FrameKind::WorkDuration;
    let covered = points
        .first()
        .zip(points.last())
        .map_or(0.0, |(first, last)| {
            (last.timestamp_ms - first.timestamp_ms
                + if interval { first.duration_ms } else { 0.0 })
            .max(0.0)
        });
    let budget = 1000.0 / target;
    let breaches = durations.iter().filter(|v| **v > budget).count();
    let bounds = [0.0, 4.0, 8.0, 16.0, 20.0, 33.333333, 50.0, 100.0, 250.0];
    let histogram = bounds
        .iter()
        .enumerate()
        .map(|(i, lower)| {
            let upper = bounds.get(i + 1).copied();
            HistogramBin {
                lower_ms: *lower,
                upper_ms: upper,
                count: durations
                    .iter()
                    .filter(|v| **v >= *lower && upper.is_none_or(|u| **v < u))
                    .count(),
            }
        })
        .collect();
    FrameStatistics {
        sample_count: points.len(),
        frame_count: if frame { points.len() } else { 0 },
        mean_ms: (!points.is_empty()).then(|| durations.iter().sum::<f64>() / points.len() as f64),
        p50_ms: if frame {
            nearest_rank(&durations, 0.50)
        } else {
            None
        },
        p95_ms: if frame {
            nearest_rank(&durations, 0.95)
        } else {
            None
        },
        p99_ms: if frame {
            nearest_rank(&durations, 0.99)
        } else {
            None
        },
        low_1pct_fps: if frame && interval {
            crate::model::low_fps_from_frame_times(&durations, 0.01)
        } else {
            None
        },
        low_01pct_fps: if frame && interval {
            crate::model::low_fps_from_frame_times(&durations, 0.001)
        } else {
            None
        },
        fps: (frame && interval && covered > 0.0).then(|| points.len() as f64 * 1000.0 / covered),
        max_ms: durations.last().copied(),
        covered_duration_ms: covered,
        budget_ms: budget,
        budget_breaches: breaches,
        budget_breach_pct: (!points.is_empty())
            .then(|| breaches as f64 / points.len() as f64 * 100.0),
        histogram,
    }
}

fn reduce_frames(points: &mut Vec<FramePoint>) {
    if points.len() <= DISPLAY_POINTS {
        return;
    }
    let bucket = points.len().div_ceil(DISPLAY_POINTS / 4);
    let mut keep = BTreeSet::from([0, points.len() - 1]);
    for (offset, chunk) in points.chunks(bucket).enumerate() {
        let base = offset * bucket;
        if let Some((i, _)) = chunk
            .iter()
            .enumerate()
            .max_by(|a, b| a.1.duration_ms.total_cmp(&b.1.duration_ms))
        {
            keep.insert(base + i);
        }
        if let Some((i, _)) = chunk
            .iter()
            .enumerate()
            .min_by(|a, b| a.1.duration_ms.total_cmp(&b.1.duration_ms))
        {
            keep.insert(base + i);
        }
        if let Some((i, _)) = chunk
            .iter()
            .enumerate()
            .filter(|(_, p)| p.gap_before_ms.is_some())
            .max_by(|a, b| {
                a.1.gap_before_ms
                    .unwrap_or(0.0)
                    .total_cmp(&b.1.gap_before_ms.unwrap_or(0.0))
            })
        {
            keep.insert(base + i);
            if base + i > 0 {
                keep.insert(base + i - 1);
            }
        }
    }
    *points = keep.into_iter().map(|i| points[i].clone()).collect();
}
fn reduce_timeline(points: &mut Vec<TimelinePoint>) {
    if points.len() <= DISPLAY_POINTS {
        return;
    }
    let keys: BTreeSet<_> = points
        .iter()
        .flat_map(|p| p.metrics.keys().cloned())
        .collect();
    let per_bucket = keys.len().saturating_mul(2).saturating_add(4).max(4);
    let buckets = (DISPLAY_POINTS / per_bucket).max(1);
    let bucket = points.len().div_ceil(buckets);
    let mut keep = BTreeSet::from([0, points.len() - 1]);
    for (offset, chunk) in points.chunks(bucket).enumerate() {
        let base = offset * bucket;
        keep.insert(base);
        keep.insert(base + chunk.len() - 1);
        for key in &keys {
            let values: Vec<_> = chunk
                .iter()
                .enumerate()
                .filter_map(|(i, p)| p.metrics.get(key).map(|v| (i, *v)))
                .collect();
            if let Some((i, _)) = values.iter().max_by(|a, b| a.1.total_cmp(&b.1)) {
                keep.insert(base + i);
            }
            if let Some((i, _)) = values.iter().min_by(|a, b| a.1.total_cmp(&b.1)) {
                keep.insert(base + i);
            }
        }
        if let Some((i, _)) = chunk
            .iter()
            .enumerate()
            .filter(|(_, p)| p.gap_before_ms.is_some())
            .max_by(|a, b| {
                a.1.gap_before_ms
                    .unwrap_or(0.0)
                    .total_cmp(&b.1.gap_before_ms.unwrap_or(0.0))
            })
        {
            keep.insert(base + i);
            if base + i > 0 {
                keep.insert(base + i - 1);
            }
        }
    }
    *points = keep.into_iter().map(|i| points[i].clone()).collect();
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct MetricChange {
    pub before: Option<f64>,
    pub after: Option<f64>,
    pub absolute_change: Option<f64>,
    pub relative_change_pct: Option<f64>,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ComparisonResult {
    pub schema_version: u32,
    pub metrics: BTreeMap<String, MetricChange>,
    pub before_timeline: Vec<TimelinePoint>,
    pub after_timeline: Vec<TimelinePoint>,
    pub warnings: Vec<String>,
}
impl ComparisonResult {
    pub fn markdown(&self) -> String {
        render_comparison_markdown(self)
    }
    pub fn privacy_safe(&self) -> Self {
        self.clone()
    }
}

fn comparison_metrics(result: &AnalysisResult) -> BTreeMap<String, f64> {
    let mut metrics = BTreeMap::new();
    if let Some(stats) = &result.frame_statistics {
        for (key, value) in [
            ("fps", stats.fps),
            ("p50_ms", stats.p50_ms),
            ("p95_ms", stats.p95_ms),
            ("p99_ms", stats.p99_ms),
            ("low_1pct_fps", stats.low_1pct_fps),
            ("low_01pct_fps", stats.low_01pct_fps),
            ("max_frame_ms", stats.max_ms),
            ("budget_breach_pct", stats.budget_breach_pct),
        ] {
            if let Some(v) = value {
                metrics.insert(key.into(), v);
            }
        }
    }
    for (key, metric) in [
        ("peak_cpu_pct", MetricKey::CpuPct.as_str()),
        ("peak_ram_used_pct", MetricKey::RamUsedPct.as_str()),
        ("peak_gpu_pct", "gpu_pct"),
        ("peak_collection_ms", MetricKey::CollectionMs.as_str()),
    ] {
        if let Some(v) = maximum(
            result
                .timeline
                .iter()
                .filter_map(|p| p.metrics.get(metric).copied()),
        ) {
            metrics.insert(key.into(), v);
        }
    }
    metrics
}
pub fn compare(before: &AnalysisResult, after: &AnalysisResult) -> ComparisonResult {
    let a = comparison_metrics(before);
    let b = comparison_metrics(after);
    let mut warnings = BTreeSet::new();
    if before.target_fps != after.target_fps {
        warnings.insert("Target FPS differs between runs.".into());
    }
    for (key, a, b) in [
        ("target", &before.metadata.target, &after.metadata.target),
        (
            "hardware",
            &before.metadata.hardware,
            &after.metadata.hardware,
        ),
        ("OS", &before.metadata.os, &after.metadata.os),
        ("driver", &before.metadata.driver, &after.metadata.driver),
        (
            "power mode",
            &before.metadata.power_mode,
            &after.metadata.power_mode,
        ),
    ] {
        if a != b {
            warnings.insert(format!("The {key} metadata differs between runs."));
        } else if a.is_empty() {
            warnings.insert(format!(
                "The {key} metadata is missing; matching conditions cannot be verified."
            ));
        }
    }
    if before.metadata.scenes != after.metadata.scenes {
        warnings.insert("Scene labels differ between runs.".into());
    }
    if before.completeness != FrameCompleteness::Complete
        || after.completeness != FrameCompleteness::Complete
    {
        warnings
            .insert("At least one run has incomplete or unknown measurement completeness.".into());
    }
    if before.frame_statistics.is_none() || after.frame_statistics.is_none() {
        warnings.insert(
            "Comparable per-frame interval statistics are unavailable for at least one run.".into(),
        );
    }
    if before
        .series
        .iter()
        .map(|s| (s.kind, s.sampling, &s.source))
        .collect::<Vec<_>>()
        != after
            .series
            .iter()
            .map(|s| (s.kind, s.sampling, &s.source))
            .collect::<Vec<_>>()
    {
        warnings.insert("The frame providers or measurement semantics differ between runs.".into());
    }
    if before.duration_ms.min(after.duration_ms) > 0.0
        && (before.duration_ms - after.duration_ms).abs()
            / before.duration_ms.min(after.duration_ms)
            > 0.1
    {
        warnings.insert(
            "Run coverage differs by more than 10%; compare equivalent scenes and regions.".into(),
        );
    }
    let keys: BTreeSet<_> = a.keys().chain(b.keys()).cloned().collect();
    let metrics = keys
        .into_iter()
        .map(|key| {
            let left = a.get(&key).copied();
            let right = b.get(&key).copied();
            let absolute_change = left.zip(right).map(|(a, b)| b - a);
            let relative_change_pct = left
                .zip(absolute_change)
                .and_then(|(a, d)| (a != 0.0).then_some(d / a.abs() * 100.0));
            (
                key,
                MetricChange {
                    before: left,
                    after: right,
                    absolute_change,
                    relative_change_pct,
                },
            )
        })
        .collect();
    let align = |timeline: &[TimelinePoint]| {
        let mut origins = BTreeMap::new();
        timeline
            .iter()
            .map(|point| {
                let origin = *origins
                    .entry(point.time_basis)
                    .or_insert(point.timestamp_ms);
                let mut point = point.clone();
                point.timestamp_ms -= origin;
                point
            })
            .collect()
    };
    ComparisonResult {
        schema_version: 1,
        metrics,
        before_timeline: align(&before.timeline),
        after_timeline: align(&after.timeline),
        warnings: warnings.into_iter().collect(),
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct RunSpread {
    pub runs: usize,
    pub min: f64,
    pub median: f64,
    pub max: f64,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct RunSummary {
    pub schema_version: u32,
    pub runs: usize,
    pub metrics: BTreeMap<String, RunSpread>,
    pub warnings: Vec<String>,
}
/// Per-run spread is deliberately not represented as a pooled frame population or a mean of lows.
pub fn summarize_runs(runs: &[AnalysisResult]) -> RunSummary {
    let mut grouped: BTreeMap<String, Vec<f64>> = BTreeMap::new();
    for run in runs {
        for (key, value) in comparison_metrics(run) {
            grouped.entry(key).or_default().push(value);
        }
    }
    let metrics = grouped
        .into_iter()
        .map(|(key, mut values)| {
            values.sort_by(f64::total_cmp);
            let n = values.len();
            let median = if n % 2 == 0 {
                (values[n / 2 - 1] + values[n / 2]) / 2.0
            } else {
                values[n / 2]
            };
            (
                key,
                RunSpread {
                    runs: n,
                    min: values[0],
                    median,
                    max: values[n - 1],
                },
            )
        })
        .collect();
    let mut warnings = BTreeSet::from(["Spread summarizes independent run statistics; it does not pool frames or average percentile lows.".into()]);
    if let Some(first) = runs.first() {
        for run in &runs[1..] {
            warnings.extend(compare(first, run).warnings);
        }
    }
    RunSummary {
        schema_version: 1,
        runs: runs.len(),
        metrics,
        warnings: warnings.into_iter().collect(),
    }
}

/// Sharing output intentionally omits paths, titles, metadata text and process/stream identities.
pub fn render_markdown(result: &AnalysisResult) -> String {
    use std::fmt::Write;
    let mut text = format!(
        "# Capture analysis\n\nSchema: {}. Target: {:.1} FPS. Telemetry samples: {}. Observed frame intervals: {}.\n\n",
        result.schema_version, result.target_fps, result.sample_count, result.frame_count
    );
    if let Some(stats) = &result.frame_statistics {
        text.push_str("| Metric | Value |\n| --- | ---: |\n");
        for (name, value) in [
            ("Observed FPS", stats.fps),
            ("p50 (ms)", stats.p50_ms),
            ("p95 (ms)", stats.p95_ms),
            ("p99 (ms)", stats.p99_ms),
            ("1% low (full window, FPS)", stats.low_1pct_fps),
            ("0.1% low (full window, FPS)", stats.low_01pct_fps),
            ("Budget breaches (%)", stats.budget_breach_pct),
        ] {
            if let Some(value) = value {
                let _ = writeln!(text, "| {name} | {value:.3} |");
            }
        }
        text.push('\n');
    } else {
        text.push_str("One per-frame interval population was not selected; overall frame percentiles and lows are unavailable.\n\n");
    }
    if !result.series.is_empty() {
        text.push_str("Per-series observations (work durations do not measure presentation or display cadence):\n\n| Source | Kind | Sampling | N | Mean (ms) | p95 (ms) | Max (ms) | FPS |\n| --- | --- | --- | ---: | ---: | ---: | ---: | ---: |\n");
        let number = |value: Option<f64>| value.map_or_else(|| "n/a".into(), |v| format!("{v:.3}"));
        for series in &result.series {
            let source = if PUBLIC_FRAME_SOURCES.contains(&series.source.as_str()) {
                series.source.as_str()
            } else {
                "frame_provider"
            };
            let _ = writeln!(
                text,
                "| {source} | {:?} | {:?} | {} | {} | {} | {} | {} |",
                series.kind,
                series.sampling,
                series.statistics.sample_count,
                number(series.statistics.mean_ms),
                number(series.statistics.p95_ms),
                number(series.statistics.max_ms),
                number(series.statistics.fps)
            );
        }
        text.push('\n');
    }
    if let Some(stats) = result
        .frame_statistics
        .as_ref()
        .or_else(|| (result.series.len() == 1).then(|| &result.series[0].statistics))
    {
        text.push_str("Duration histogram of selected observations:\n\n| Duration (ms) | Count |\n| --- | ---: |\n");
        for bin in &stats.histogram {
            let range = bin.upper_ms.map_or_else(
                || format!("{:.3}+", bin.lower_ms),
                |upper| format!("{:.3} to <{upper:.3}", bin.lower_ms),
            );
            let _ = writeln!(text, "| {range} | {} |", bin.count);
        }
        text.push('\n');
    }
    if result.loss_counters_known {
        let _ = writeln!(
            text,
            "Source loss: {}. Completeness: {:?}.\n",
            result.source_loss, result.completeness
        );
    } else {
        text.push_str("Source loss: unknown. Completeness: Unknown.\n\n");
    }
    for finding in result.findings.iter().take(20) {
        let _ = writeln!(
            text,
            "- {:.3} s [{:?}, {:?}]: {}",
            finding.timestamp_ms / 1000.0,
            finding.time_basis,
            finding.level,
            finding.summary
        );
    }
    if !result.findings.is_empty() {
        text.push('\n');
    }
    for warning in result.warnings.iter().chain(result.limitations.iter()) {
        let _ = writeln!(text, "- {warning}");
    }
    if result.corrupt_lines > 0 || result.segments_failed > 0 {
        let _ = writeln!(
            text,
            "\n## Data integrity\n\n- Records read: {}\n- Corrupt lines skipped: {}\n- Segments read: {}\n- Segments failed: {}",
            result.records_read, result.corrupt_lines, result.segments_read, result.segments_failed
        );
    }
    text
}
pub fn render_comparison_markdown(result: &ComparisonResult) -> String {
    use std::fmt::Write;
    let mut text = "# Capture comparison\n\n| Metric | Before | After | Change | Change (%) |\n| --- | ---: | ---: | ---: | ---: |\n".to_owned();
    let number = |v: Option<f64>| v.map_or_else(|| "n/a".into(), |v| format!("{v:.3}"));
    for (key, change) in &result.metrics {
        let _ = writeln!(
            text,
            "| {key} | {} | {} | {} | {} |",
            number(change.before),
            number(change.after),
            number(change.absolute_change),
            number(change.relative_change_pct)
        );
    }
    text.push('\n');
    for warning in &result.warnings {
        let _ = writeln!(text, "- {warning}");
    }
    text
}

fn localized_metric_name<'a>(key: &'a str, language: &str) -> &'a str {
    let uk = language.starts_with("uk");
    let ru = language.starts_with("ru");
    match key {
        "fps" => {
            if uk {
                "Середній FPS"
            } else if ru {
                "Средний FPS"
            } else {
                "Observed FPS"
            }
        }
        "p50_ms" => {
            if uk {
                "Медіана кадру p50 (мс)"
            } else if ru {
                "Медиана кадра p50 (мс)"
            } else {
                "Frame p50 (ms)"
            }
        }
        "p95_ms" => {
            if uk || ru {
                "95-й перцентиль p95 (мс)"
            } else {
                "Frame p95 (ms)"
            }
        }
        "p99_ms" => {
            if uk || ru {
                "99-й перцентиль p99 (мс)"
            } else {
                "Frame p99 (ms)"
            }
        }
        "low_1pct_fps" => {
            if uk {
                "1% low (усе вікно, FPS)"
            } else if ru {
                "1% low (всё окно, FPS)"
            } else {
                "1% low (full window, FPS)"
            }
        }
        "low_01pct_fps" => {
            if uk {
                "0.1% low (усе вікно, FPS)"
            } else if ru {
                "0.1% low (всё окно, FPS)"
            } else {
                "0.1% low (full window, FPS)"
            }
        }
        "max_frame_ms" => {
            if uk {
                "Найдовший кадр (мс)"
            } else if ru {
                "Макс. кадр (мс)"
            } else {
                "Max frame (ms)"
            }
        }
        "budget_breach_pct" => {
            if uk {
                "Вихід за бюджет кадру (%)"
            } else if ru {
                "Превышение бюджета (%)"
            } else {
                "Budget breaches (%)"
            }
        }
        "peak_cpu_pct" => {
            if uk {
                "Пік CPU (%)"
            } else if ru {
                "Пик CPU (%)"
            } else {
                "Peak CPU (%)"
            }
        }
        "peak_ram_used_pct" => {
            if uk {
                "Пік RAM (%)"
            } else if ru {
                "Пик RAM (%)"
            } else {
                "Peak RAM (%)"
            }
        }
        "peak_gpu_pct" => {
            if uk {
                "Пік GPU (%)"
            } else if ru {
                "Пик GPU (%)"
            } else {
                "Peak GPU (%)"
            }
        }
        "peak_collection_ms" => {
            if uk {
                "Пік витрат збору (мс)"
            } else if ru {
                "Пик затрат сбора (мс)"
            } else {
                "Peak collector cost (ms)"
            }
        }
        _ => key,
    }
}

pub fn render_localized_markdown(result: &AnalysisResult, language: &str) -> String {
    use std::fmt::Write;
    let uk = language.starts_with("uk");
    let ru = language.starts_with("ru");
    let title = if uk {
        "Аналіз запису"
    } else if ru {
        "Анализ записи"
    } else {
        "Capture analysis"
    };
    let mut text = if uk {
        format!(
            "# {title}\n\nЦільовий FPS: {:.1} · Вибірок телеметрії: {} · Інтервалів кадрів: {}.\n\n",
            result.target_fps, result.sample_count, result.frame_count
        )
    } else if ru {
        format!(
            "# {title}\n\nЦелевой FPS: {:.1} · Выборок телеметрии: {} · Интервалов кадров: {}.\n\n",
            result.target_fps, result.sample_count, result.frame_count
        )
    } else {
        format!(
            "# {title}\n\nTarget: {:.1} FPS · Telemetry samples: {} · Observed frame intervals: {}.\n\n",
            result.target_fps, result.sample_count, result.frame_count
        )
    };
    let metric_hdr = if uk {
        "Показник"
    } else if ru {
        "Показатель"
    } else {
        "Metric"
    };
    let val_hdr = if uk {
        "Значення"
    } else if ru {
        "Значение"
    } else {
        "Value"
    };

    // System situation & peaks from timeline (matches Incidents summary style)
    let peak = |key: &str| -> Option<f64> {
        result
            .timeline
            .iter()
            .filter_map(|p| p.metrics.get(key).copied())
            .reduce(f64::max)
    };
    let mean = |key: &str| -> Option<f64> {
        let vals: Vec<f64> = result
            .timeline
            .iter()
            .filter_map(|p| p.metrics.get(key).copied())
            .collect();
        (!vals.is_empty()).then(|| vals.iter().sum::<f64>() / vals.len() as f64)
    };
    let mut sys_rows = Vec::new();
    if let (Some(avg), Some(mx)) = (
        mean(MetricKey::CpuPct.as_str()),
        peak(MetricKey::CpuPct.as_str()),
    ) {
        let lbl = if uk {
            "CPU (середнє / пік, %)"
        } else if ru {
            "CPU (среднее / пик, %)"
        } else {
            "CPU (mean / peak, %)"
        };
        sys_rows.push((lbl, format!("{avg:.1} / {mx:.1}")));
    }
    if let Some(mx) = peak(MetricKey::RamUsedPct.as_str()) {
        let lbl = if uk {
            "Пам’ять RAM (пік, %)"
        } else if ru {
            "Память RAM (пик, %)"
        } else {
            "Memory RAM (peak, %)"
        };
        sys_rows.push((lbl, format!("{mx:.1}")));
    }
    if let Some(mx) = peak("gpu_pct") {
        let lbl = if uk {
            "GPU (пік, %)"
        } else if ru {
            "GPU (пик, %)"
        } else {
            "GPU (peak, %)"
        };
        sys_rows.push((lbl, format!("{mx:.1}")));
    }
    if let Some(mx) = peak("disk_ms") {
        let lbl = if uk {
            "Затримка диска (пік, мс)"
        } else if ru {
            "Задержка диска (пик, мс)"
        } else {
            "Disk latency (peak, ms)"
        };
        sys_rows.push((lbl, format!("{mx:.2}")));
    }
    if let Some(mx) = peak("dpc_ms") {
        let lbl = if uk {
            "DPC/ISR (пік, мс)"
        } else if ru {
            "DPC/ISR (пик, мс)"
        } else {
            "DPC/ISR (peak, ms)"
        };
        sys_rows.push((lbl, format!("{mx:.2}")));
    }
    if !sys_rows.is_empty() {
        let _ = writeln!(text, "| {metric_hdr} | {val_hdr} |\n| --- | ---: |");
        for (lbl, val) in sys_rows {
            let _ = writeln!(text, "| {lbl} | {val} |");
        }
        text.push('\n');
    }

    if let Some(stats) = &result.frame_statistics {
        let _ = writeln!(text, "| {metric_hdr} | {val_hdr} |\n| --- | ---: |");
        for (key, value) in [
            ("fps", stats.fps),
            ("p50_ms", stats.p50_ms),
            ("p95_ms", stats.p95_ms),
            ("p99_ms", stats.p99_ms),
            ("low_1pct_fps", stats.low_1pct_fps),
            ("low_01pct_fps", stats.low_01pct_fps),
            ("budget_breach_pct", stats.budget_breach_pct),
        ] {
            if let Some(value) = value {
                let _ = writeln!(
                    text,
                    "| {} | {value:.3} |",
                    localized_metric_name(key, language)
                );
            }
        }
        text.push('\n');
    } else if uk {
        text.push_str(
            "Покадрових інтервалів у цьому записі немає (лише фонова телеметрія системи).\n\n",
        );
    } else if ru {
        text.push_str(
            "Покадровых интервалов в этой записи нет (только фоновая телеметрия системы).\n\n",
        );
    } else {
        text.push_str(
            "Per-frame intervals were not recorded in this capture (system telemetry only).\n\n",
        );
    }

    let loc = crate::i18n::Text::new(language);
    for finding in result.findings.iter().take(20) {
        let localized = match finding.summary.as_str() {
            "Elevated disk read latency was observed." => loc.get("finding_disk_read"),
            "Elevated disk write latency was observed." => loc.get("finding_disk_write"),
            "Elevated DPC CPU time was observed." => loc.get("finding_dpc"),
            "Elevated interrupt CPU time was observed." => loc.get("finding_isr"),
            "High GPU utilization was observed." => loc.get("finding_gpu"),
            "Hard page faults were observed by the event provider." => {
                loc.get("finding_hard_faults")
            }
            "This measurement coincided with a frame budget breach. Timing correlation does not establish causation." => {
                loc.get("finding_budget_coincided")
            }
            other => other,
        };
        let _ = writeln!(
            text,
            "- {:.1} s: {localized}",
            finding.timestamp_ms / 1000.0
        );
    }
    if result.loss_counters_known && result.source_loss > 0 {
        let msg = if uk {
            format!("\nВтрачено подій джерела: {}.", result.source_loss)
        } else if ru {
            format!("\nПотеряно событий источника: {}.", result.source_loss)
        } else {
            format!("\nSource events lost: {}.", result.source_loss)
        };
        text.push_str(&msg);
    }
    text
}

pub fn render_localized_comparison_markdown(result: &ComparisonResult, language: &str) -> String {
    use std::fmt::Write;
    let uk = language.starts_with("uk");
    let ru = language.starts_with("ru");
    let mut text = if uk {
        "# Порівняння записів\n\n| Показник | Базовий | Поточний | Різниця | Зміна (%) |\n| --- | ---: | ---: | ---: | ---: |\n".to_owned()
    } else if ru {
        "# Сравнение записей\n\n| Показатель | Базовый | Текущий | Разница | Изменение (%) |\n| --- | ---: | ---: | ---: | ---: |\n".to_owned()
    } else {
        "# Capture comparison\n\n| Metric | Baseline | Current | Change | Change (%) |\n| --- | ---: | ---: | ---: | ---: |\n".to_owned()
    };
    let na = if uk || ru { "н/д" } else { "n/a" };
    let number = |v: Option<f64>| v.map_or_else(|| na.into(), |v| format!("{v:.3}"));
    for (key, change) in &result.metrics {
        let _ = writeln!(
            text,
            "| {} | {} | {} | {} | {} |",
            localized_metric_name(key, language),
            number(change.before),
            number(change.after),
            number(change.absolute_change),
            number(change.relative_change_pct)
        );
    }
    text
}

#[cfg(test)]
mod tests {
    use super::*;
    fn capture(durations: &[f64]) -> Vec<Record> {
        let mut timestamp = 0.0;
        let observations = durations
            .iter()
            .map(|duration| {
                timestamp += duration;
                FrameObservation {
                    timestamp_ms: timestamp,
                    duration_ms: *duration,
                    source: "synthetic".into(),
                    completeness: FrameCompleteness::Complete,
                    ..Default::default()
                }
            })
            .collect();
        vec![Record::Sample(Box::new(Sample {
            frames: Frames {
                observations,
                ..Default::default()
            },
            ..Default::default()
        }))]
    }
    #[test]
    fn nearest_rank_lows_budget_and_coverage_use_the_full_population() {
        let mut durations = vec![10.0; 998];
        durations.extend([20.0, 100.0]);
        let result = analyze_records(&capture(&durations), &AnalysisOptions::default()).unwrap();
        let stats = result.frame_statistics.unwrap();
        assert_eq!(stats.p50_ms, Some(10.0));
        assert_eq!(stats.p99_ms, Some(10.0));
        assert!((stats.low_1pct_fps.unwrap() - 50.0).abs() < 0.0001);
        assert_eq!(stats.low_01pct_fps, Some(10.0));
        assert_eq!(stats.budget_breaches, 2);
        assert!((stats.fps.unwrap() - 1000.0 * 1000.0 / 10100.0).abs() < 0.0001);
    }
    #[test]
    fn legacy_aggregate_samples_do_not_become_frames_or_percentile_lows() {
        let records = vec![Record::Sample(Box::new(Sample {
            ts_ms: 1000,
            frames: Frames {
                frame_time_ms: Some(10.0),
                low_1pct_fps: Some(50.0),
                fps: Some(100.0),
                ..Default::default()
            },
            ..Default::default()
        }))];
        let result = analyze_records(&records, &AnalysisOptions::default()).unwrap();
        assert_eq!(result.frame_count, 0);
        assert!(result.frame_statistics.is_none());
        assert!(result.series[0].statistics.p95_ms.is_none());
        assert!(result.series[0].statistics.fps.is_none());
    }
    #[test]
    fn duplicates_gaps_kinds_and_streams_are_not_collapsed() {
        let mut records = capture(&[10.0, 10.0, 10.0]);
        if let Record::Sample(sample) = &mut records[0] {
            let mut duplicate = sample.frames.observations[1].clone();
            sample.frames.observations.push(duplicate.clone());
            duplicate.timestamp_ms = 100.0;
            sample.frames.observations.push(duplicate.clone());
            duplicate.kind = FrameKind::WorkDuration;
            sample.frames.observations.push(duplicate.clone());
            duplicate.kind = FrameKind::PresentInterval;
            duplicate.stream_id = Some("other".into());
            sample.frames.observations.push(duplicate);
        }
        let result = analyze_records(&records, &AnalysisOptions::default()).unwrap();
        assert!(result.frame_statistics.is_none());
        assert_eq!(result.series.len(), 3);
        let main = result
            .series
            .iter()
            .find(|s| s.kind == FrameKind::PresentInterval && s.stream_id.is_none())
            .unwrap();
        assert_eq!(main.duplicate_count, 1);
        assert_eq!(main.points.last().unwrap().gap_before_ms, Some(60.0));
        assert_eq!(main.statistics.fps, Some(40.0));
        let filtered = analyze_records(
            &records,
            &AnalysisOptions {
                stream_id: Some("other".into()),
                ..Default::default()
            },
        )
        .unwrap();
        assert!(filtered.frame_statistics.is_some());
    }
    #[test]
    fn clocks_correlation_and_throttle_evidence_are_explicit() {
        let mut records = capture(&[40.0]);
        if let Record::Sample(sample) = &mut records[0] {
            sample.ts_ms = 1_000_000;
            sample.cpu.usage_pct = Some(99.0);
        }
        let result = analyze_records(&records, &AnalysisOptions::default()).unwrap();
        assert!(result.warnings.iter().any(|s| s.contains("synchronized")));
        assert!(
            !result
                .findings
                .iter()
                .any(|f| f.level == EvidenceLevel::Correlated)
        );
        let mut a = Sample {
            ts_ms: 2000,
            interval_ms: 1000,
            ..Default::default()
        };
        a.cpu.cores.push(Core {
            frequency_mhz: Some(3000.0),
            ..Default::default()
        });
        let mut b = a.clone();
        b.ts_ms = 3000;
        b.cpu.cores[0].frequency_mhz = Some(1000.0);
        let result = analyze_records(
            &[Record::Sample(Box::new(a)), Record::Sample(Box::new(b))],
            &AnalysisOptions::default(),
        )
        .unwrap();
        assert!(
            result
                .findings
                .iter()
                .any(|f| f.level == EvidenceLevel::Insufficient && f.category == "frequency")
        );
        assert!(!result.findings.iter().any(|f| f.category == "thermal"));
    }
    #[test]
    fn regions_comparisons_spread_and_markdown_remain_honest_and_private() {
        let options = AnalysisOptions {
            start_ms: Some(10.0),
            end_ms: Some(30.0),
            metadata: Some(CaptureMetadata {
                name: "PRIVATE TITLE".into(),
                target: "PRIVATE PROCESS".into(),
                ..Default::default()
            }),
            ..Default::default()
        };
        let before = analyze_records(&capture(&[10.0, 10.0, 10.0, 50.0]), &options).unwrap();
        assert_eq!(before.frame_count, 2);
        assert!(!before.markdown().contains("PRIVATE"));
        let after = analyze_records(
            &capture(&[20.0, 20.0]),
            &AnalysisOptions {
                target_fps: 120.0,
                ..Default::default()
            },
        )
        .unwrap();
        let comparison = compare(&before, &after);
        assert_eq!(comparison.metrics["p50_ms"].absolute_change, Some(10.0));
        assert_eq!(
            comparison.metrics["p50_ms"].relative_change_pct,
            Some(100.0)
        );
        assert!(!comparison.markdown().contains("PRIVATE"));
        let summary = summarize_runs(&[before, after]);
        assert_eq!(summary.metrics["p50_ms"].median, 15.0);
    }
    #[test]
    fn downsampled_timelines_preserve_extrema_and_gap_edges() {
        let mut points: Vec<_> = (0..10000)
            .map(|n| TimelinePoint {
                timestamp_ms: n as f64,
                metrics: BTreeMap::from([("cpu_pct".into(), if n == 1234 { 99.0 } else { 1.0 })]),
                gap_before_ms: (n == 5555).then_some(5000.0),
                ..Default::default()
            })
            .collect();
        reduce_timeline(&mut points);
        assert!(points.len() <= DISPLAY_POINTS + 2);
        assert!(points.iter().any(|p| p.metrics["cpu_pct"] == 99.0));
        assert!(points.iter().any(|p| p.timestamp_ms == 5554.0));
        assert!(points.iter().any(|p| p.timestamp_ms == 5555.0));
    }
    #[test]
    fn cumulative_provider_loss_is_counted_once_and_anchored_clocks_stay_relative() {
        let mut records = capture(&[10.0]);
        if let Record::Sample(sample) = &mut records[0] {
            sample.ts_ms = 1000;
            sample.interval_ms = 1000;
            sample.frames.events_lost = 7;
            sample.frames.observations[0].lost_events = 7;
            sample.dpc.events_lost = 3;
            sample.diagnostics = Some(Diagnostics {
                hard_faults: HardFaults {
                    lost_events: 3,
                    ..Default::default()
                },
                ..Default::default()
            });
            let mut later = sample.clone();
            later.ts_ms = 2000;
            later.frames.observations[0].lost_events = 0;
            later.frames.observations[0].timestamp_ms = 20.0;
            later.diagnostics.as_mut().unwrap().hard_faults.lost_events = 0;
            records.push(Record::Sample(later));
        }
        let result = analyze_records(&records, &Default::default()).unwrap();
        assert_eq!(result.source_loss, 10);
        assert_eq!(result.completeness, FrameCompleteness::Partial);
        let anchored = vec![Record::Sample(Box::new(Sample {
            frames: Frames {
                observations: vec![FrameObservation {
                    timestamp_ms: 5000.0,
                    time_basis: FrameTimeBasis::Monotonic,
                    utc_anchor_ms: Some(1_000_000),
                    duration_ms: 20.0,
                    source: "synthetic".into(),
                    ..Default::default()
                }],
                ..Default::default()
            },
            ..Default::default()
        }))];
        let result = analyze_records(&anchored, &Default::default()).unwrap();
        assert_eq!(result.series[0].points[0].timestamp_ms, 20.0);
        assert_eq!(
            result.series[0].original_time_basis,
            FrameTimeBasis::Monotonic
        );
    }
    #[test]
    fn zero_work_is_valid_but_zero_intervals_and_oversized_lines_are_rejected() {
        let mut records = capture(&[10.0]);
        if let Record::Sample(sample) = &mut records[0] {
            sample.frames.observations[0].kind = FrameKind::WorkDuration;
            sample.frames.observations[0].duration_ms = 0.0;
        }
        assert_eq!(
            analyze_records(&records, &Default::default())
                .unwrap()
                .series[0]
                .statistics
                .mean_ms,
            Some(0.0)
        );
        if let Record::Sample(sample) = &mut records[0] {
            sample.frames.observations[0].kind = FrameKind::PresentInterval;
        }
        assert!(analyze_records(&records, &Default::default()).is_err());
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("too-large.jsonl");
        std::fs::write(&path, vec![b' '; MAX_LINE as usize + 1]).unwrap();
        assert!(analyze(&path, &Default::default()).is_err());
    }

    fn write_jsonl(path: &Path, lines: &[String]) {
        std::fs::write(path, lines.join("\n") + "\n").unwrap();
    }

    fn write_lz4(path: &Path, lines: &[String]) {
        use std::io::Write;
        let file = std::fs::File::create(path).unwrap();
        let mut encoder = lz4_flex::frame::FrameEncoder::new(file);
        for line in lines {
            writeln!(encoder, "{line}").unwrap();
        }
        encoder.finish().unwrap();
    }

    #[test]
    fn corrupt_json_in_the_middle_is_skipped() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("mid_corrupt.jsonl");
        let rec1 = serde_json::to_string(&capture(&[10.0])[0]).unwrap();
        let rec2 = serde_json::to_string(&capture(&[12.0])[0]).unwrap();
        write_jsonl(&path, &[rec1, "{not valid json".into(), rec2]);
        let result = analyze(&path, &Default::default()).unwrap();
        assert_eq!(result.frame_count, 2);
        assert_eq!(result.corrupt_lines, 1);
        assert_eq!(result.records_read, 2);
        assert!(result.warnings.iter().any(|w| w.contains("unreadable")));
    }

    #[test]
    fn truncated_lz4_segment_keeps_preceding_records() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("truncated.jsonl.lz4");
        let rec = serde_json::to_string(&capture(&[10.0])[0]).unwrap();
        let lines: Vec<String> = (0..50).map(|_| rec.clone()).collect();
        write_lz4(&path, &lines);
        let mut bytes = std::fs::read(&path).unwrap();
        bytes.truncate(bytes.len().saturating_sub(16));
        std::fs::write(&path, bytes).unwrap();
        let result = analyze(&path, &Default::default()).unwrap();
        assert!(result.frame_count > 0);
        assert_eq!(result.segments_failed, 1);
        assert!(result.warnings.iter().any(|w| w.contains("segment")));
    }

    #[test]
    fn strict_mode_reports_the_file_and_line() {
        let temp = tempfile::tempdir().unwrap();
        let corrupt_path = temp.path().join("strict_corrupt.jsonl");
        let rec = serde_json::to_string(&capture(&[10.0])[0]).unwrap();
        write_jsonl(&corrupt_path, &[rec.clone(), "{bad".into(), rec.clone()]);
        let err = analyze_many_strict(std::slice::from_ref(&corrupt_path), &Default::default())
            .unwrap_err();
        assert!(
            err.to_string()
                .contains(&corrupt_path.display().to_string())
        );

        let lz4_path = temp.path().join("strict_trunc.jsonl.lz4");
        let lines: Vec<String> = (0..50).map(|_| rec.clone()).collect();
        write_lz4(&lz4_path, &lines);
        let mut bytes = std::fs::read(&lz4_path).unwrap();
        bytes.truncate(bytes.len().saturating_sub(16));
        std::fs::write(&lz4_path, bytes).unwrap();
        let err =
            analyze_many_strict(std::slice::from_ref(&lz4_path), &Default::default()).unwrap_err();
        assert!(err.to_string().contains(&lz4_path.display().to_string()));
    }

    #[test]
    fn oversized_line_is_skipped_and_reading_continues() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("oversized_mid.jsonl");
        let rec1 = serde_json::to_string(&capture(&[10.0])[0]).unwrap();
        let rec2 = serde_json::to_string(&capture(&[12.0])[0]).unwrap();
        let big = "x".repeat(MAX_LINE as usize + 64);
        write_jsonl(&path, &[rec1, big, rec2]);
        let result = analyze(&path, &Default::default()).unwrap();
        assert_eq!(result.frame_count, 2);
        assert_eq!(result.corrupt_lines, 1);
    }

    #[test]
    fn blank_file_reports_no_readable_records() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("blank.jsonl");
        std::fs::write(&path, "   \n\t\n  ").unwrap();
        let stats = read_records_tolerant(&path, |_| {}).unwrap();
        assert_eq!(stats.records, 0);
        assert_eq!(stats.corrupt_lines, 0);
        let err = analyze(&path, &Default::default()).unwrap_err();
        assert!(err.to_string().contains("No readable capture records"));
    }

    #[test]
    fn legacy_analysis_json_still_deserializes() {
        let legacy = serde_json::json!({
            "schema_version": 1,
            "timestamp_basis": "capture_relative_ms_per_clock_domain",
            "target_fps": 60.0,
            "metadata": {
                "name": "",
                "target": "",
                "notes": "",
                "scenes": [],
                "hardware": "",
                "os": "",
                "driver": "",
                "power_mode": ""
            },
            "sample_count": 0,
            "frame_count": 0,
            "duration_ms": 0.0,
            "frame_statistics": null,
            "series": [],
            "timeline": [],
            "findings": [],
            "warnings": [],
            "limitations": [],
            "source_loss": 0,
            "completeness": "unknown"
        });
        let parsed: AnalysisResult = serde_json::from_value(legacy).unwrap();
        assert_eq!(parsed.records_read, 0);
        assert_eq!(parsed.corrupt_lines, 0);
        assert_eq!(parsed.segments_read, 0);
        assert_eq!(parsed.segments_failed, 0);
        let roundtrip = serde_json::to_value(&parsed).unwrap();
        assert!(roundtrip.get("records_read").is_some());
        assert!(roundtrip.get("corrupt_lines").is_some());
        assert!(roundtrip.get("segments_read").is_some());
        assert!(roundtrip.get("segments_failed").is_some());
    }

    #[test]
    fn missing_file_is_an_error_and_partial_last_line_is_corruption() {
        let temp = tempfile::tempdir().unwrap();
        let missing = temp.path().join("does_not_exist.jsonl");
        assert!(read_records_tolerant(&missing, |_| {}).is_err());

        let partial = temp.path().join("no_newline.jsonl");
        let rec = serde_json::to_string(&capture(&[10.0])[0]).unwrap();
        std::fs::write(&partial, format!("{rec}\n{{\"incomplete\":")).unwrap();
        let stats = read_records_tolerant(&partial, |_| {}).unwrap();
        assert_eq!(stats.records, 1);
        assert_eq!(stats.corrupt_lines, 1);
        assert!(!stats.truncated);
    }

    #[test]
    fn clean_report_markdown_is_unchanged() {
        let result = analyze_records(&capture(&[10.0, 20.0]), &Default::default()).unwrap();
        let golden = "\
# Capture analysis

Schema: 1. Target: 60.0 FPS. Telemetry samples: 1. Observed frame intervals: 2.

| Metric | Value |
| --- | ---: |
| Observed FPS | 66.667 |
| p50 (ms) | 10.000 |
| p95 (ms) | 20.000 |
| p99 (ms) | 20.000 |
| 1% low (full window, FPS) | 50.000 |
| 0.1% low (full window, FPS) | 50.000 |
| Budget breaches (%) | 50.000 |

Per-series observations (work durations do not measure presentation or display cadence):

| Source | Kind | Sampling | N | Mean (ms) | p95 (ms) | Max (ms) | FPS |
| --- | --- | --- | ---: | ---: | ---: | ---: | ---: |
| frame_provider | PresentInterval | PerFrame | 2 | 15.000 | 20.000 | 20.000 | 66.667 |

Duration histogram of selected observations:

| Duration (ms) | Count |
| --- | ---: |
| 0.000 to <4.000 | 0 |
| 4.000 to <8.000 | 0 |
| 8.000 to <16.000 | 1 |
| 16.000 to <20.000 | 0 |
| 20.000 to <33.333 | 1 |
| 33.333 to <50.000 | 0 |
| 50.000 to <100.000 | 0 |
| 100.000 to <250.000 | 0 |
| 250.000+ | 0 |

Source loss: 0. Completeness: Complete.

- Resource peaks and temporal correlations are evidence for investigation, not proof of a root cause.
";
        assert_eq!(result.markdown(), golden);
    }

    #[test]
    fn legacy_file_without_marker_treats_loss_as_unknown() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("legacy.jsonl");
        let rec = serde_json::to_string(&capture(&[10.0, 20.0])[0]).unwrap();
        std::fs::write(&path, format!("{rec}\n")).unwrap();

        let result = analyze(&path, &Default::default()).unwrap();
        assert!(!result.loss_counters_known);
        assert!(result.record_schema_versions.is_empty());
        assert_eq!(result.corrupt_lines, 0);
        assert!(result.limitations.iter().any(|l| {
            l == "This capture predates the record format marker; loss counters are treated as unknown."
        }));
        let md = result.markdown();
        assert!(md.contains("Source loss: unknown. Completeness: Unknown."));
        assert!(!md.contains("Source loss: 0"));
    }

    #[test]
    fn marked_file_reports_known_loss_counters_and_unchanged_markdown() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("marked.jsonl");
        let marker = serde_json::to_string(&format_marker()).unwrap();
        let rec = serde_json::to_string(&capture(&[10.0, 20.0])[0]).unwrap();
        std::fs::write(&path, format!("{marker}\n{rec}\n")).unwrap();

        let result = analyze(&path, &Default::default()).unwrap();
        assert!(result.loss_counters_known);
        assert_eq!(result.record_schema_versions, vec![RECORD_SCHEMA_VERSION]);
        let md = result.markdown();
        assert!(md.contains("Source loss: 0. Completeness: Complete."));
    }

    #[test]
    fn newer_format_version_warns_and_treats_loss_as_unknown() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("future.jsonl");
        let marker = serde_json::to_string(&Record::Format {
            schema_version: 99,
            app_version: "9.9.9".into(),
        })
        .unwrap();
        let rec = serde_json::to_string(&capture(&[10.0, 20.0])[0]).unwrap();
        std::fs::write(&path, format!("{marker}\n{rec}\n")).unwrap();

        let result = analyze(&path, &Default::default()).unwrap();
        assert!(!result.loss_counters_known);
        assert_eq!(result.record_schema_versions, vec![99]);
        assert!(
            result
                .warnings
                .iter()
                .any(|w| { w == "The capture was written by a newer record format (version 99)." })
        );
    }

    #[test]
    fn multiple_format_markers_in_single_file_detect_newer_version() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("multi-format.jsonl");
        let marker_v1 = serde_json::to_string(&format_marker()).unwrap();
        let marker_v99 = serde_json::to_string(&Record::Format {
            schema_version: 99,
            app_version: "9.9.9".into(),
        })
        .unwrap();
        let rec = serde_json::to_string(&capture(&[10.0, 20.0])[0]).unwrap();
        std::fs::write(&path, format!("{marker_v1}\n{rec}\n{marker_v99}\n{rec}\n")).unwrap();

        for result in [
            analyze(&path, &Default::default()).unwrap(),
            analyze_many_strict(std::slice::from_ref(&path), &Default::default()).unwrap(),
        ] {
            assert!(!result.loss_counters_known);
            assert_eq!(result.record_schema_versions, vec![1, 99]);
            assert!(result.warnings.iter().any(|w| {
                w == "The capture was written by a newer record format (version 99)."
            }));
        }
    }

    #[test]
    fn zero_format_version_warns_and_treats_loss_as_unknown() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("zero-format.jsonl");
        let marker_v0 = serde_json::to_string(&Record::Format {
            schema_version: 0,
            app_version: "0.0.0".into(),
        })
        .unwrap();
        let rec = serde_json::to_string(&capture(&[10.0, 20.0])[0]).unwrap();
        std::fs::write(&path, format!("{marker_v0}\n{rec}\n")).unwrap();

        let result = analyze(&path, &Default::default()).unwrap();
        assert!(!result.loss_counters_known);
        assert_eq!(result.record_schema_versions, vec![0]);
        assert!(
            result
                .warnings
                .iter()
                .any(|w| { w == "The capture uses an unsupported record format (version 0)." })
        );
    }

    #[test]
    fn analyze_many_mixed_segments_treat_loss_as_unknown() {
        let temp = tempfile::tempdir().unwrap();
        let marked = temp.path().join("marked.jsonl");
        let legacy = temp.path().join("legacy.jsonl");
        let newer = temp.path().join("newer.jsonl");

        let marker_v1 = serde_json::to_string(&format_marker()).unwrap();
        let marker_v99 = serde_json::to_string(&Record::Format {
            schema_version: 99,
            app_version: "9.9.9".into(),
        })
        .unwrap();
        let rec = serde_json::to_string(&capture(&[10.0, 20.0])[0]).unwrap();

        std::fs::write(&marked, format!("{marker_v1}\n{rec}\n")).unwrap();
        std::fs::write(&legacy, format!("{rec}\n")).unwrap();
        std::fs::write(&newer, format!("{marker_v99}\n{rec}\n")).unwrap();

        let mixed_legacy = analyze_many(&[marked.clone(), legacy], &Default::default()).unwrap();
        assert!(!mixed_legacy.loss_counters_known);
        assert_eq!(mixed_legacy.record_schema_versions, vec![1]);
        assert!(mixed_legacy.limitations.iter().any(|l| {
            l == "This capture predates the record format marker; loss counters are treated as unknown."
        }));

        let mixed_newer = analyze_many(&[marked, newer], &Default::default()).unwrap();
        assert!(!mixed_newer.loss_counters_known);
        assert_eq!(mixed_newer.record_schema_versions, vec![1, 99]);
        assert!(
            mixed_newer
                .warnings
                .iter()
                .any(|w| { w == "The capture was written by a newer record format (version 99)." })
        );
    }

    #[test]
    fn report_and_locale_labels_specify_windows() {
        let result = analyze_records(&capture(&[10.0, 20.0]), &Default::default()).unwrap();
        let md = render_markdown(&result);
        assert!(md.contains("1% low (full window, FPS)"));
        assert!(md.contains("0.1% low (full window, FPS)"));

        assert_eq!(
            localized_metric_name("low_1pct_fps", "en"),
            "1% low (full window, FPS)"
        );
        assert_eq!(
            localized_metric_name("low_01pct_fps", "en"),
            "0.1% low (full window, FPS)"
        );
        assert_eq!(
            localized_metric_name("low_1pct_fps", "uk"),
            "1% low (усе вікно, FPS)"
        );
        assert_eq!(
            localized_metric_name("low_1pct_fps", "ru"),
            "1% low (всё окно, FPS)"
        );

        let en: serde_json::Value =
            serde_json::from_str(include_str!("../locales/en.json")).unwrap();
        let ru: serde_json::Value =
            serde_json::from_str(include_str!("../locales/ru.json")).unwrap();
        let uk: serde_json::Value =
            serde_json::from_str(include_str!("../locales/uk.json")).unwrap();
        assert!(en["hud_show_1pct"].as_str().unwrap().contains("(2s)"));
        assert!(ru["hud_show_1pct"].as_str().unwrap().contains("(2 с)"));
        assert!(uk["hud_show_1pct"].as_str().unwrap().contains("(2 с)"));
    }

    #[test]
    fn summary_and_lossless_agree_on_timeline_extrema_for_shared_metrics() {
        let samples = [
            Sample {
                ts_ms: 10_000,
                elapsed_ms: 0,
                interval_ms: 500,
                collection_ms: 1.5,
                cpu: Cpu {
                    usage_pct: Some(25.0),
                    ..Default::default()
                },
                memory: Memory {
                    total_bytes: 1_000,
                    used_bytes: 400,
                    available_bytes: 600,
                    ..Default::default()
                },
                dpc: Dpc {
                    interrupt_pct: Some(1.0),
                    ..Default::default()
                },
                frames: Frames {
                    fps: Some(120.0),
                    frame_time_ms: Some(8.3),
                    max_frame_time_ms: Some(12.0),
                    ..Default::default()
                },
                ..Default::default()
            },
            Sample {
                ts_ms: 10_500,
                elapsed_ms: 500,
                interval_ms: 500,
                collection_ms: 3.0,
                cpu: Cpu {
                    usage_pct: Some(85.0),
                    ..Default::default()
                },
                memory: Memory {
                    total_bytes: 1_000,
                    used_bytes: 700,
                    available_bytes: 300,
                    ..Default::default()
                },
                dpc: Dpc {
                    interrupt_pct: Some(6.0),
                    ..Default::default()
                },
                frames: Frames {
                    fps: Some(60.0),
                    frame_time_ms: Some(16.6),
                    max_frame_time_ms: Some(33.0),
                    ..Default::default()
                },
                ..Default::default()
            },
            Sample {
                ts_ms: 11_000,
                elapsed_ms: 1000,
                interval_ms: 500,
                collection_ms: 2.0,
                cpu: Cpu {
                    usage_pct: Some(50.0),
                    ..Default::default()
                },
                memory: Memory {
                    total_bytes: 1_000,
                    used_bytes: 550,
                    available_bytes: 450,
                    ..Default::default()
                },
                dpc: Dpc {
                    interrupt_pct: Some(2.5),
                    ..Default::default()
                },
                frames: Frames {
                    fps: Some(90.0),
                    frame_time_ms: Some(11.1),
                    max_frame_time_ms: Some(18.0),
                    ..Default::default()
                },
                ..Default::default()
            },
        ];

        let lossless_records: Vec<Record> = samples
            .iter()
            .cloned()
            .map(|s| Record::Sample(Box::new(s)))
            .collect();
        let lossless = analyze_records(&lossless_records, &AnalysisOptions::default()).unwrap();

        let sample_refs: Vec<&Sample> = samples.iter().collect();
        let summary = crate::storage::summarize(&sample_refs).unwrap();
        let summarized = analyze_records(
            &[Record::Summary(Box::new(summary))],
            &AnalysisOptions::default(),
        )
        .unwrap();

        let extrema = |timeline: &[TimelinePoint], key: &str| -> (f64, f64) {
            let mut min = f64::INFINITY;
            let mut max = f64::NEG_INFINITY;
            for pt in timeline {
                if let Some(&v) = pt.metrics.get(key) {
                    min = min.min(v);
                    max = max.max(v);
                }
            }
            (min, max)
        };

        for key in [
            MetricKey::CpuPct,
            MetricKey::RamUsedPct,
            MetricKey::SampledFrameTimeMs,
            MetricKey::SampledMaxFrameTimeMs,
            MetricKey::ReportedFps,
            MetricKey::IsrPct,
        ] {
            let (l_min, l_max) = extrema(&lossless.timeline, key.as_str());
            let (s_min, s_max) = extrema(&summarized.timeline, key.as_str());
            assert_eq!(
                (l_min, l_max),
                (s_min, s_max),
                "mismatch for {}",
                key.as_str()
            );
        }
    }

    #[test]
    fn summary_reads_legacy_metric_aliases() {
        let mut metrics = BTreeMap::new();
        metrics.insert(
            "frame_time_ms".into(),
            Stats {
                count: 2,
                min_value_ts_ms: 1000,
                max_value_ts_ms: 2000,
                min: 10.0,
                avg: 15.0,
                p95: 20.0,
                max: 20.0,
            },
        );
        metrics.insert(
            "interrupt_pct".into(),
            Stats {
                count: 2,
                min_value_ts_ms: 1000,
                max_value_ts_ms: 2000,
                min: 1.0,
                avg: 2.0,
                p95: 3.0,
                max: 3.0,
            },
        );
        metrics.insert(
            "fps".into(),
            Stats {
                count: 2,
                min_value_ts_ms: 2000,
                max_value_ts_ms: 1000,
                min: 50.0,
                avg: 75.0,
                p95: 100.0,
                max: 100.0,
            },
        );
        let summary = Summary {
            start_ms: 1000,
            end_ms: 2000,
            samples: 2,
            metrics,
            top_cpu: Vec::new(),
            top_memory: Vec::new(),
            top_io: Vec::new(),
            gpu_transitions: Vec::new(),
            boot: Boot::default(),
            capabilities: Vec::new(),
        };
        let result = analyze_records(
            &[Record::Summary(Box::new(summary))],
            &AnalysisOptions::default(),
        )
        .unwrap();
        assert!(
            result
                .limitations
                .iter()
                .any(|l| l.contains("Summary records contain aggregate samples"))
        );
        assert!(result.series.is_empty());
        assert_eq!(
            result.timeline[0]
                .metrics
                .get(MetricKey::SampledMaxFrameTimeMs.as_str())
                .copied(),
            Some(10.0)
        );
        assert_eq!(
            result.timeline[1]
                .metrics
                .get(MetricKey::SampledMaxFrameTimeMs.as_str())
                .copied(),
            Some(20.0)
        );
        assert_eq!(
            result.timeline[1]
                .metrics
                .get(MetricKey::IsrPct.as_str())
                .copied(),
            Some(3.0)
        );
        assert_eq!(
            result.timeline[0]
                .metrics
                .get(MetricKey::ReportedFps.as_str())
                .copied(),
            Some(100.0)
        );
    }
}
