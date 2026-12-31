//! Bounded offline analysis of observations, with explicit clocks and measurement semantics.
mod findings;
mod frames;
mod reader;
mod render;
#[cfg(test)]
mod tests;
pub mod verdict;

pub use findings::{
    ComparisonResult, MetricChange, RunSpread, RunSummary, StatisticalVerdict, bootstrap_ci_median,
    compare, evaluate_run_difference, summarize_runs,
};
pub use reader::{
    ReadStats, analyze, analyze_many, analyze_many_strict, analyze_records, read_records_tolerant,
};
pub use render::{
    render_comparison_markdown, render_localized_comparison_markdown, render_localized_markdown,
    render_markdown,
};
pub use verdict::{
    CoverageReport, EvidenceItem, Hypothesis, Verdict, VerdictStatus, build_verdict_from_json,
    build_verdict_from_json_localized,
};

use crate::{model::*, session_library::CaptureMetadata};
use anyhow::{Result, ensure};
use findings::{finding, reduce_timeline};
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, BTreeSet, HashMap},
    sync::Arc,
};

pub(super) const MAX_BYTES: u64 = 512 * 1024 * 1024;
pub(super) const MAX_LINE: u64 = 4 * 1024 * 1024;
pub(super) const MAX_RECORDS: usize = 1_000_000;
pub(super) const LIMIT_ERROR: &str = "Capture exceeds the bounded analysis limit";
pub(super) const MAX_OBSERVATIONS: usize = 1_000_000;
const MAX_TIMELINE: usize = 200_000;
pub(super) const MAX_SERIES: usize = 256;
pub(super) const DISPLAY_POINTS: usize = 4096;
pub(super) const PUBLIC_FRAME_SOURCES: &[&str] = &[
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
    pub(super) fn contains(&self, time: f64) -> bool {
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

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(super) struct SeriesKey {
    pub(super) source: String,
    pub(super) basis: FrameTimeBasis,
    pub(super) anchor: Option<u64>,
    pub(super) process: Option<u32>,
    pub(super) stream: Option<String>,
    pub(super) kind: FrameKind,
    pub(super) sampling: FrameSampling,
}

/// Compact working representation: the source and stream stay in `SeriesKey`, and repeated OS
/// frame classifications share one allocation per series.
#[derive(Default)]
pub(super) struct CompactObservationSeries {
    pub observations: Vec<CompactObservation>,
    pub jank_types: Vec<Arc<str>>,
    jank_type_indices: HashMap<Arc<str>, u32>,
}

pub(super) struct CompactObservation {
    pub timestamp_ms: f64,
    pub duration_ms: f64,
    pub completeness: FrameCompleteness,
    pub lost_events: u64,
    pub jank_type_index: Option<u32>,
}

impl CompactObservationSeries {
    pub(super) fn intern_jank_type(&mut self, value: &str) -> u32 {
        if let Some(index) = self.jank_type_indices.get(value) {
            return *index;
        }
        let index = self.jank_types.len() as u32;
        let value: Arc<str> = Arc::from(value);
        self.jank_type_indices.insert(Arc::clone(&value), index);
        self.jank_types.push(value);
        index
    }
}

pub(super) struct Builder<'a> {
    pub(super) options: &'a AnalysisOptions,
    pub(super) observations: BTreeMap<SeriesKey, CompactObservationSeries>,
    pub(super) timeline: Vec<TimelinePoint>,
    pub(super) findings: Vec<Finding>,
    pub(super) count: usize,
    pub(super) observation_count: usize,
    pub(super) utc_origin: Option<f64>,
    pub(super) imported_relative: bool,
    pub(super) warnings: BTreeSet<String>,
    pub(super) limitations: BTreeSet<String>,
    pub(super) source_loss: u64,
    pub(super) incomplete: bool,
    pub(super) loss_counters: BTreeMap<String, u64>,
    pub(super) recorded_hardware: BTreeSet<String>,
    pub(super) recorded_os: BTreeSet<String>,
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
        let (series, mut breaches, has_unknown) = self.build_frame_series(utc_origin);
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
        self.detect_findings(&breaches);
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
pub(super) fn maximum(values: impl Iterator<Item = f64>) -> Option<f64> {
    values.filter(|v| v.is_finite()).reduce(f64::max)
}
fn sum_options(values: impl Iterator<Item = f64>) -> Option<f64> {
    values.filter(|v| v.is_finite()).reduce(|a, b| a + b)
}
