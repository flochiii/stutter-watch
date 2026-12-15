use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

pub fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as u64
}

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

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Collection {
    pub cpu_total: bool,
    pub cpu_cores: bool,
    pub memory: bool,
    pub disks: bool,
    pub process_cpu: bool,
    pub process_memory: bool,
    pub process_io: bool,
    pub window_response: bool,
    pub frames: bool,
    pub gpu: bool,
    pub gpu_details: bool,
    pub dpc: bool,
    pub dpc_events: bool,
    pub boot: bool,
    pub process_limit: usize,
    pub rate_mode: RateMode,
    pub game_sample_ms: u64,
}
impl Default for Collection {
    fn default() -> Self {
        Self {
            cpu_total: true,
            cpu_cores: false,
            memory: true,
            disks: true,
            process_cpu: true,
            process_memory: true,
            process_io: true,
            window_response: true,
            frames: true,
            gpu: true,
            gpu_details: false,
            dpc: true,
            dpc_events: true,
            boot: true,
            process_limit: 5,
            rate_mode: RateMode::AutoGame,
            game_sample_ms: 100,
        }
    }
}

impl Collection {
    pub fn gpu_source(&self) -> bool {
        self.gpu || self.gpu_details
    }
    pub fn foreground_identity(&self) -> bool {
        self.window_response || self.frames || self.gpu_source()
    }
    pub fn process_snapshot(&self, boot_active: bool) -> bool {
        self.process_cpu
            || self.process_memory
            || self.process_io
            || self.frames
            || (self.boot && boot_active)
    }
    pub fn flags(&self) -> [bool; 14] {
        [
            self.cpu_total,
            self.cpu_cores,
            self.memory,
            self.disks,
            self.process_cpu,
            self.process_memory,
            self.process_io,
            self.window_response,
            self.frames,
            self.gpu,
            self.gpu_details,
            self.dpc,
            self.dpc_events,
            self.boot,
        ]
    }
    pub fn set_flags(&mut self, f: [bool; 14]) {
        self.cpu_total = f[0];
        self.cpu_cores = f[1];
        self.memory = f[2];
        self.disks = f[3];
        self.process_cpu = f[4];
        self.process_memory = f[5];
        self.process_io = f[6];
        self.window_response = f[7];
        self.frames = f[8];
        self.gpu = f[9];
        self.gpu_details = f[10];
        self.dpc = f[11];
        self.dpc_events = f[12];
        self.boot = f[13];
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RateMode {
    Standard,
    High,
    #[default]
    AutoGame,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum HistoryMode {
    Lossless,
    Summary,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Process {
    pub pid: u32,
    pub parent_pid: u32,
    pub created_ms: u64,
    pub name: String,
    pub cpu_pct: f64,
    pub threads: u32,
    pub base_priority: i32,
    pub working_set_bytes: u64,
    pub private_bytes: Option<u64>,
    pub io_read_bytes_sec: Option<f64>,
    pub io_write_bytes_sec: Option<f64>,
    /// Includes soft faults. Windows does not expose per-process hard faults in this counter.
    pub page_faults_sec: Option<f64>,
    pub hard_page_faults_sec: Option<f64>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Core {
    pub logical_processor: String,
    pub efficiency_class: Option<u8>,
    pub usage_pct: Option<f64>,
    pub frequency_mhz: Option<f64>,
    pub effective_frequency_mhz: Option<f64>,
    pub performance_pct: Option<f64>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct Cpu {
    pub usage_pct: Option<f64>,
    pub cores: Vec<Core>,
    pub top: Vec<Process>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct Memory {
    pub total_bytes: u64,
    pub available_bytes: u64,
    pub used_bytes: u64,
    pub standby_bytes: Option<f64>,
    pub cache_bytes: Option<f64>,
    pub commit_bytes: Option<f64>,
    pub commit_limit_bytes: Option<f64>,
    pub pagefile_used_bytes: Option<u64>,
    pub page_reads_sec: Option<f64>,
    pub pages_input_sec: Option<f64>,
    pub top: Vec<Process>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct DiskDevice {
    pub name: String,
    pub read_mb_sec: Option<f64>,
    pub write_mb_sec: Option<f64>,
    pub read_latency_ms: Option<f64>,
    pub write_latency_ms: Option<f64>,
    pub queue: Option<f64>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct Disk {
    pub devices: Vec<DiskDevice>,
    pub top: Vec<Process>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct Foreground {
    pub hwnd: u64,
    pub pid: u32,
    pub title: String,
    #[serde(default)]
    pub program: String,
    pub responsive: Option<bool>,
    pub unresponsive_ms: u64,
    pub fullscreen: bool,
    #[serde(default)]
    pub response_peak_ms: Option<u64>,
    #[serde(default)]
    pub response_events: Vec<WindowDelay>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct WindowDelay {
    pub ts_ms: u64,
    pub pid: u32,
    pub duration_ms: u64,
    pub probe_interval_ms: u64,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct GpuProcess {
    pub pid: u32,
    pub name: Option<String>,
    pub engine: String,
    pub usage_pct: f64,
    pub dedicated_bytes: Option<f64>,
    pub shared_bytes: Option<f64>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct NvmlMetrics {
    pub core_mhz: Option<u32>,
    pub memory_mhz: Option<u32>,
    pub temperature_c: Option<u32>,
    pub power_w: Option<f64>,
    pub tgp_w: f64,
    pub power_tgp_pct: Option<f64>,
    pub vram_used_bytes: Option<u64>,
    pub vram_total_bytes: Option<u64>,
    pub clocks_throttle_reasons: Option<u64>,
    pub throttle_reasons: Vec<String>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct Adapter {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sensors: Option<NvmlMetrics>,
    pub name: String,
    pub vendor_id: u32,
    pub luid: String,
    /// Utilization of the busiest physical engine, summed across processes.
    pub usage_pct: Option<f64>,
    /// active, sleeping, idle_d0 or unknown; PDH silence alone never means sleep.
    pub state: String,
    pub most_recent_power_state: Option<u32>,
    pub processes: Vec<GpuProcess>,
    pub nvml: Option<NvmlMetrics>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct GpuTransition {
    pub ts_ms: u64,
    pub adapter: String,
    pub from: String,
    pub to: String,
    pub process_candidates: Vec<u32>,
    pub attribution: String,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct Gpu {
    pub adapters: Vec<Adapter>,
    pub transitions: Vec<GpuTransition>,
    pub nvml_status: String,
}

/// Clock of a raw observation. An anchor is the Unix time of this clock's zero.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FrameTimeBasis {
    #[default]
    Relative,
    UnixEpoch,
    Monotonic,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FrameKind {
    #[default]
    PresentInterval,
    CpuFrameInterval,
    WorkDuration,
    DisplayInterval,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FrameCompleteness {
    Complete,
    Partial,
    #[default]
    Unknown,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FrameSampling {
    #[default]
    PerFrame,
    Sampled,
}

/// One measured interval or amount of work, never an aggregate low or percentile.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct FrameObservation {
    pub timestamp_ms: f64,
    pub time_basis: FrameTimeBasis,
    pub source: String,
    pub process_id: Option<u32>,
    pub stream_id: Option<String>,
    pub kind: FrameKind,
    pub duration_ms: f64,
    pub completeness: FrameCompleteness,
    pub lost_events: u64,
    pub utc_anchor_ms: Option<u64>,
    pub sampling: FrameSampling,
    /// An explicit OS classification, when supplied by a frame timeline provider.
    pub jank_type: Option<String>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct Frames {
    pub status: String,
    pub source: String,
    pub pid: u32,
    pub fps: Option<f64>,
    pub frame_time_ms: Option<f64>,
    pub max_frame_time_ms: Option<f64>,
    pub low_1pct_fps: Option<f64>,
    pub low_01pct_fps: Option<f64>,
    pub dropped_frames: Option<u64>,
    pub dwm_max_gap_ms: Option<f64>,
    pub dwm_work_ms: Option<f64>,
    #[serde(default)]
    pub events_lost: u32,
    #[serde(default)]
    pub present_work_ms: Option<f64>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub observations: Vec<FrameObservation>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct ProcessHardFaults {
    pub pid: u32,
    pub process_start_ms: Option<u64>,
    pub name: String,
    pub count: u64,
    pub read_bytes: u64,
    pub total_io_ms: f64,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct HardFaults {
    pub status: String,
    pub lost_events: u64,
    pub unmapped_events: u64,
    pub processes: Vec<ProcessHardFaults>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct ProcessDelay {
    pub pid: u32,
    pub process_start_ms: Option<u64>,
    pub name: String,
    pub cpu_wait_ms: Option<f64>,
    pub io_wait_ms: Option<f64>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct TaskDelays {
    pub status: String,
    pub processes: Vec<ProcessDelay>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct SensorReading {
    pub source: String,
    pub name: String,
    pub value: f64,
    pub unit: String,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct SensorReadings {
    pub status: String,
    pub readings: Vec<SensorReading>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct RecorderResources {
    pub cpu_pct: Option<f64>,
    pub working_set_bytes: Option<u64>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Diagnostics {
    pub hard_faults: HardFaults,
    pub task_delays: TaskDelays,
    pub sensors: SensorReadings,
    pub recorder: RecorderResources,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct DriverSpike {
    #[serde(default)]
    pub processor: Option<u16>,
    #[serde(default)]
    pub process_id: Option<u32>,
    #[serde(default)]
    pub thread_id: Option<u32>,
    #[serde(default)]
    pub interrupt_vector: Option<u8>,
    #[serde(default)]
    pub interrupt_claimed: Option<bool>,
    pub ts_ms: u64,
    pub kind: String,
    pub duration_ms: f64,
    pub routine: String,
    pub module: Option<String>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct Dpc {
    #[serde(default)]
    pub events_lost: u64,
    #[serde(default)]
    pub discarded_events: u64,
    #[serde(default)]
    pub threshold_ms: Option<f64>,
    pub time_pct: Option<f64>,
    pub interrupt_pct: Option<f64>,
    pub queued_sec: Option<f64>,
    pub kernel_status: String,
    pub spikes: Vec<DriverSpike>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct BootProcess {
    pub pid: u32,
    pub created_ms: u64,
    pub first_seen_ms: u64,
    pub name: String,
    pub peak_cpu_pct: f64,
    pub peak_io_bytes_sec: f64,
    pub already_running: bool,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct Boot {
    pub active: bool,
    pub stable_at_ms: Option<u64>,
    pub processes: Vec<BootProcess>,
    pub observation: String,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct Sample {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub diagnostics: Option<Diagnostics>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub android: Option<Metrics>,
    pub ts_ms: u64,
    pub elapsed_ms: u64,
    pub uptime_ms: u64,
    pub interval_ms: u64,
    pub collection_ms: f64,
    pub cpu: Cpu,
    pub memory: Memory,
    pub disk: Disk,
    pub foreground: Foreground,
    pub gpu: Gpu,
    pub frames: Frames,
    pub dpc: Dpc,
    pub boot: Boot,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sources: Option<Collection>,
    #[serde(default)]
    pub interactive: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pressure: Option<Pressure>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub source_status: BTreeMap<String, SourceStatus>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct SourceStatus {
    pub available: bool,
    pub reason: String,
    #[serde(default)]
    pub partial: bool,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct Pressure {
    pub cpu: Option<PressureResource>,
    pub memory: Option<PressureResource>,
    pub io: Option<PressureResource>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct PressureResource {
    pub some_pct: Option<f64>,
    pub full_pct: Option<f64>,
    pub avg10: Option<f64>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum MetricKey {
    CpuPct,
    RamUsedPct,
    RamUsedBytes,
    RamAvailableBytes,
    PageReadsSec,
    DpcPct,
    IsrPct,
    ReportedFps,
    SampledFrameTimeMs,
    SampledMaxFrameTimeMs,
    PresentWorkMs,
    DwmGapMs,
    DwmWorkMs,
    CollectionMs,
    SampleIntervalMs,
    WindowResponseMs,
}

impl MetricKey {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::CpuPct => "cpu_pct",
            Self::RamUsedPct => "ram_used_pct",
            Self::RamUsedBytes => "ram_used_bytes",
            Self::RamAvailableBytes => "ram_available_bytes",
            Self::PageReadsSec => "page_reads_sec",
            Self::DpcPct => "dpc_pct",
            Self::IsrPct => "isr_pct",
            Self::ReportedFps => "reported_fps",
            Self::SampledFrameTimeMs => "sampled_frame_time_ms",
            Self::SampledMaxFrameTimeMs => "sampled_max_frame_time_ms",
            Self::PresentWorkMs => "present_work_ms",
            Self::DwmGapMs => "dwm_gap_ms",
            Self::DwmWorkMs => "dwm_work_ms",
            Self::CollectionMs => "collection_ms",
            Self::SampleIntervalMs => "sample_interval_ms",
            Self::WindowResponseMs => "window_response_ms",
        }
    }

    pub fn from_summary_key(key: &str) -> Option<Self> {
        match key {
            "cpu_pct" => Some(Self::CpuPct),
            "ram_used_pct" => Some(Self::RamUsedPct),
            "ram_used_bytes" => Some(Self::RamUsedBytes),
            "ram_available_bytes" => Some(Self::RamAvailableBytes),
            "page_reads_sec" => Some(Self::PageReadsSec),
            "dpc_pct" => Some(Self::DpcPct),
            "isr_pct" | "interrupt_pct" => Some(Self::IsrPct),
            "reported_fps" | "fps" => Some(Self::ReportedFps),
            "sampled_frame_time_ms" => Some(Self::SampledFrameTimeMs),
            "sampled_max_frame_time_ms" | "frame_time_ms" => Some(Self::SampledMaxFrameTimeMs),
            "present_work_ms" => Some(Self::PresentWorkMs),
            "dwm_gap_ms" => Some(Self::DwmGapMs),
            "dwm_work_ms" => Some(Self::DwmWorkMs),
            "collection_ms" => Some(Self::CollectionMs),
            "sample_interval_ms" => Some(Self::SampleIntervalMs),
            "window_response_ms" => Some(Self::WindowResponseMs),
            _ => None,
        }
    }

    pub fn canonical_summary_key(key: &str) -> &str {
        Self::from_summary_key(key).map(Self::as_str).unwrap_or(key)
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Stats {
    #[serde(default)]
    pub count: usize,
    #[serde(default, alias = "min_ts_ms")]
    pub min_value_ts_ms: u64,
    #[serde(default, alias = "max_ts_ms")]
    pub max_value_ts_ms: u64,
    pub min: f64,
    pub avg: f64,
    pub p95: f64,
    pub max: f64,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Summary {
    pub start_ms: u64,
    pub end_ms: u64,
    pub samples: usize,
    pub metrics: BTreeMap<String, Stats>,
    pub top_cpu: Vec<Process>,
    pub top_memory: Vec<Process>,
    pub top_io: Vec<Process>,
    pub gpu_transitions: Vec<GpuTransition>,
    pub boot: Boot,
    pub capabilities: Vec<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Trigger {
    pub ts_ms: u64,
    pub reason: String,
    pub foreground: Foreground,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct Incident {
    pub id: String,
    pub start_ms: u64,
    pub end_ms: u64,
    pub complete: bool,
    pub triggers: Vec<Trigger>,
    #[serde(default)]
    pub protected: bool,
    #[serde(default)]
    pub requested_start_ms: u64,
    #[serde(default)]
    pub requested_end_ms: u64,
}

pub const RECORD_SCHEMA_VERSION: u32 = 1;

pub fn format_marker() -> Record {
    Record::Format {
        schema_version: RECORD_SCHEMA_VERSION,
        app_version: env!("CARGO_PKG_VERSION").into(),
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Record {
    /// First record of every capture file; identifies the on-disk record format.
    Format {
        schema_version: u32,
        #[serde(default)]
        app_version: String,
    },
    ExternalLog {
        source: String,
        basename: String,
        sha256: String,
        imported_ms: u64,
        time_basis: String,
    },
    ExternalFrame {
        elapsed_ns: u64,
        fps: f64,
        frametime_ms: f64,
    },
    Session {
        ts_ms: u64,
        version: String,
        warnings: Vec<String>,
        #[serde(default)]
        pid: u32,
        #[serde(default)]
        elevated: bool,
        #[serde(default)]
        sample_ms: u64,
        #[serde(default)]
        flush_seconds: u64,
        #[serde(default)]
        detailed_logs: bool,
    },
    Summary(Box<Summary>),
    Incident(Incident),
    Sample(Box<Sample>),
    Mark(Trigger),
    Event {
        ts_ms: u64,
        name: String,
        detail: String,
    },
}

pub fn top_processes(processes: &[Process], metric: impl Fn(&Process) -> f64) -> Vec<Process> {
    let mut rows: Vec<_> = processes.iter().collect();
    rows.sort_unstable_by(|a, b| metric(b).total_cmp(&metric(a)));
    rows.into_iter().take(5).cloned().collect()
}

/// Mean FPS of the slowest `fraction` (e.g. 0.01 for 1% low, 0.001 for 0.1% low)
/// of finite positive frame times in milliseconds.
pub fn low_fps_from_frame_times(frame_times_ms: &[f64], fraction: f64) -> Option<f64> {
    if !fraction.is_finite() || fraction <= 0.0 || fraction > 1.0 {
        return None;
    }
    let mut valid: Vec<f64> = frame_times_ms
        .iter()
        .copied()
        .filter(|ft| ft.is_finite() && *ft > 0.0)
        .collect();
    if valid.is_empty() {
        return None;
    }
    valid.sort_by(|a, b| b.total_cmp(a));
    let count = ((valid.len() as f64 * fraction).ceil() as usize).clamp(1, valid.len());
    let mean = valid[..count].iter().sum::<f64>() / count as f64;
    (mean.is_finite() && mean > 0.0).then_some(1000.0 / mean)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeSet;

    #[test]
    fn record_schema_envelope_covers_every_variant() {
        let variants = [
            Record::Format {
                schema_version: RECORD_SCHEMA_VERSION,
                app_version: "0.0.0".into(),
            },
            Record::ExternalLog {
                source: "mangohud".into(),
                basename: "a.csv".into(),
                sha256: "0".into(),
                imported_ms: 1,
                time_basis: "relative".into(),
            },
            Record::ExternalFrame {
                elapsed_ns: 1,
                fps: 60.0,
                frametime_ms: 16.6,
            },
            Record::Session {
                ts_ms: 1,
                version: "0.0.0".into(),
                warnings: Vec::new(),
                pid: 1,
                elevated: false,
                sample_ms: 500,
                flush_seconds: 5,
                detailed_logs: false,
            },
            Record::Summary(Box::new(Summary {
                start_ms: 1,
                end_ms: 2,
                samples: 1,
                metrics: BTreeMap::new(),
                top_cpu: Vec::new(),
                top_memory: Vec::new(),
                top_io: Vec::new(),
                gpu_transitions: Vec::new(),
                boot: Boot::default(),
                capabilities: Vec::new(),
            })),
            Record::Incident(Incident::default()),
            Record::Sample(Box::default()),
            Record::Mark(Trigger {
                ts_ms: 1,
                reason: "manual_mark".into(),
                foreground: Foreground::default(),
            }),
            Record::Event {
                ts_ms: 1,
                name: "test".into(),
                detail: String::new(),
            },
        ];
        let actual: BTreeSet<String> = variants
            .iter()
            .map(|record| {
                let value = serde_json::to_value(record).unwrap();
                value["type"].as_str().unwrap().to_owned()
            })
            .collect();
        let schema: serde_json::Value =
            serde_json::from_str(include_str!("../../../schema/record.schema.json")).unwrap();
        let required = schema["required"].as_array().unwrap();
        assert!(required.iter().any(|v| v.as_str() == Some("type")));
        let expected: BTreeSet<String> = schema["properties"]["type"]["enum"]
            .as_array()
            .unwrap()
            .iter()
            .map(|v| v.as_str().unwrap().to_owned())
            .collect();
        assert_eq!(actual, expected);
    }

    #[test]
    fn low_fps_from_frame_times_handles_edge_cases_and_counts() {
        assert_eq!(low_fps_from_frame_times(&[], 0.01), None);
        assert_eq!(
            low_fps_from_frame_times(&[f64::NAN, 0.0, -5.0, f64::INFINITY], 0.01),
            None
        );
        assert_eq!(low_fps_from_frame_times(&[10.0, 20.0], 0.0), None);
        assert_eq!(low_fps_from_frame_times(&[10.0, 20.0], -0.1), None);
        assert_eq!(low_fps_from_frame_times(&[10.0, 20.0], 1.1), None);
        assert_eq!(low_fps_from_frame_times(&[10.0, 20.0], f64::NAN), None);

        let mixed = [f64::NAN, 0.0, 20.0, 10.0, -1.0];
        let mixed_low = low_fps_from_frame_times(&mixed, 0.5).unwrap();
        assert!((mixed_low - 1000.0 / 20.0).abs() < 1e-12);

        let mut hundred = vec![8.0; 99];
        hundred.push(40.0);
        let low_100 = low_fps_from_frame_times(&hundred, 0.01).unwrap();
        assert!((low_100 - 1000.0 / 40.0).abs() < 1e-12);

        let mut two_hundred = vec![8.0; 198];
        two_hundred.push(40.0);
        two_hundred.push(20.0);
        let low_200 = low_fps_from_frame_times(&two_hundred, 0.01).unwrap();
        assert!((low_200 - 1000.0 / 30.0).abs() < 1e-12);
    }
}
