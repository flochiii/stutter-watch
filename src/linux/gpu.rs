use super::*;
use nvml_wrapper::{
    Nvml,
    bitmasks::InitFlags,
    enum_wrappers::device::{Clock, TemperatureSensor},
};
use std::{
    collections::{BTreeMap, HashSet},
    io::Read,
    sync::mpsc::{Receiver, SyncSender, sync_channel},
};

const MAX_PROCESSES: usize = 4096;
const MAX_FD_FILES: usize = 4096;
const MAX_FD_BYTES: usize = 8 * 1024 * 1024;
const MAX_FD_FILE_BYTES: usize = 64 * 1024;
const SCAN_SLICE: Duration = Duration::from_millis(50);

struct GpuResult {
    gpu: Gpu,
    sampled_at: Instant,
    limited: bool,
}

struct ScanBudget {
    started: Instant,
    files: usize,
    bytes: usize,
    limited: bool,
}

impl ScanBudget {
    fn new() -> Self {
        Self {
            started: Instant::now(),
            files: 0,
            bytes: 0,
            limited: false,
        }
    }
    fn exhausted(&mut self) -> bool {
        if self.started.elapsed() >= SCAN_SLICE
            || self.files >= MAX_FD_FILES
            || self.bytes >= MAX_FD_BYTES
        {
            self.limited = true;
        }
        self.limited
    }
    fn read(&mut self, path: &Path) -> Option<String> {
        if self.exhausted() {
            return None;
        }
        self.files += 1;
        let mut bytes = Vec::new();
        std::fs::File::open(path)
            .ok()?
            .take((MAX_FD_FILE_BYTES + 1) as u64)
            .read_to_end(&mut bytes)
            .ok()?;
        self.bytes = self.bytes.saturating_add(bytes.len());
        if bytes.len() > MAX_FD_FILE_BYTES || self.bytes > MAX_FD_BYTES {
            self.limited = true;
            return None;
        }
        String::from_utf8(bytes).ok()
    }
}

fn read_small(path: &Path) -> Option<String> {
    let mut bytes = Vec::new();
    std::fs::File::open(path)
        .ok()?
        .take(4097)
        .read_to_end(&mut bytes)
        .ok()?;
    if bytes.len() > 4096 {
        return None;
    }
    String::from_utf8(bytes).ok()
}

pub struct Collector {
    request: SyncSender<Config>,
    reply: Receiver<GpuResult>,
    last: Option<GpuResult>,
}
impl Collector {
    pub fn new() -> Self {
        let (tx, rx) = sync_channel::<Config>(1);
        let (result_tx, result_rx) = sync_channel(1);
        std::thread::spawn(move || {
            let mut worker = Worker {
                old: BTreeMap::new(),
                previous: Instant::now(),
            };
            while let Ok(c) = rx.recv() {
                let result = worker.collect(&c);
                let _ = result_tx.try_send(result);
            }
        });
        Self {
            request: tx,
            reply: result_rx,
            last: None,
        }
    }
    pub fn collect(&mut self, c: &Config, status: &mut BTreeMap<String, SourceStatus>) -> Gpu {
        while let Ok(value) = self.reply.try_recv() {
            self.last = Some(value);
        }
        let _ = self.request.try_send(c.clone());
        let fresh = self
            .last
            .as_ref()
            .filter(|result| result.sampled_at.elapsed() < Duration::from_secs(3));
        let limited = fresh.is_some_and(|result| result.limited);
        let result = fresh.map(|result| result.gpu.clone()).unwrap_or_default();
        status.insert(
            "gpu".into(),
            SourceStatus {
                available: result.adapters.iter().any(|a| a.usage_pct.is_some()),
                reason: if result.adapters.is_empty() {
                    "linux_gpu_unavailable".into()
                } else if limited {
                    "linux_gpu_scan_limited".into()
                } else {
                    "linux_gpu_partial".into()
                },
                partial: true,
            },
        );
        status.insert(
            "gpu_details".into(),
            SourceStatus {
                available: result
                    .adapters
                    .iter()
                    .any(|a| a.nvml.is_some() || a.sensors.is_some()),
                reason: "linux_gpu_power_guard".into(),
                partial: true,
            },
        );
        result
    }
}
struct Worker {
    old: BTreeMap<(String, String), u64>,
    previous: Instant,
}
impl Worker {
    fn collect(&mut self, c: &Config) -> GpuResult {
        let mut budget = ScanBudget::new();
        let elapsed = self.previous.elapsed().as_nanos() as f64;
        self.previous = Instant::now();
        let mut current = BTreeMap::new();
        let mut engine_usage: BTreeMap<String, BTreeMap<String, f64>> = BTreeMap::new();
        let mut seen = HashSet::new();
        if let Ok(processes) = std::fs::read_dir("/proc") {
            'processes: for (index, process) in
                processes.flatten().take(MAX_PROCESSES + 1).enumerate()
            {
                if index == MAX_PROCESSES || budget.exhausted() {
                    budget.limited = true;
                    break;
                }
                if process
                    .file_name()
                    .to_str()
                    .and_then(|v| v.parse::<u32>().ok())
                    .is_none()
                {
                    continue;
                }
                let Ok(fds) = std::fs::read_dir(process.path().join("fdinfo")) else {
                    continue;
                };
                for fd in fds.flatten().take(MAX_FD_FILES + 1) {
                    if budget.exhausted() {
                        break 'processes;
                    }
                    let Some(raw) = budget.read(&fd.path()) else {
                        continue;
                    };
                    if !raw.contains("drm-driver:") {
                        continue;
                    }
                    let m: BTreeMap<_, _> = raw
                        .lines()
                        .filter_map(|l| l.split_once(':').map(|(k, v)| (k.trim(), v.trim())))
                        .collect();
                    let Some(pci) = m.get("drm-pdev").copied() else {
                        continue;
                    };
                    let Some(client) = m.get("drm-client-id").copied() else {
                        continue;
                    };
                    if !seen.insert((pci.to_string(), client.to_string())) {
                        continue;
                    }
                    for (key, value) in &m {
                        if !key.starts_with("drm-engine-")
                            || key.starts_with("drm-engine-capacity-")
                        {
                            continue;
                        }
                        let Some(ticks) = value
                            .split_whitespace()
                            .next()
                            .and_then(|v| v.parse::<u64>().ok())
                        else {
                            continue;
                        };
                        let history_key = (pci.to_string(), format!("{client}:{key}"));
                        if let Some(delta) = self
                            .old
                            .get(&history_key)
                            .and_then(|old| ticks.checked_sub(*old))
                            .filter(|_| elapsed > 0.0)
                        {
                            let capacity = m
                                .get(
                                    format!(
                                        "drm-engine-capacity-{}",
                                        key.trim_start_matches("drm-engine-")
                                    )
                                    .as_str(),
                                )
                                .and_then(|v| v.parse::<f64>().ok())
                                .filter(|v| *v > 0.0)
                                .unwrap_or(1.0);
                            *engine_usage
                                .entry(pci.into())
                                .or_default()
                                .entry(key.to_string())
                                .or_default() += delta as f64 / elapsed / capacity * 100.0;
                        }
                        current.insert(history_key, ticks);
                    }
                }
            }
        }
        self.old = current;
        let mut adapters = Vec::new();
        let mut pci_seen = HashSet::new();
        if let Ok(cards) = std::fs::read_dir("/sys/class/drm") {
            for (index, card) in cards.flatten().take(33).enumerate() {
                if index == 32 {
                    budget.limited = true;
                    break;
                }
                let name = card.file_name();
                let name = name.to_string_lossy();
                if !name.starts_with("card") || !name[4..].chars().all(|c| c.is_ascii_digit()) {
                    continue;
                }
                let device = card.path().join("device");
                let Ok(device) = device.canonicalize() else {
                    continue;
                };
                let Some(pci) = device.file_name().map(|v| v.to_string_lossy().into_owned()) else {
                    continue;
                };
                if !pci_seen.insert(pci.clone()) {
                    continue;
                }
                let read = |name: &str| read_small(&device.join(name)).map(|v| v.trim().to_owned());
                let vendor = read("vendor")
                    .and_then(|v| u32::from_str_radix(v.trim_start_matches("0x"), 16).ok())
                    .unwrap_or(0);
                let usage = engine_usage
                    .get(&pci)
                    .and_then(|m| m.values().copied().max_by(f64::total_cmp))
                    .map(|v| v.clamp(0.0, 100.0));
                let active = read("power/runtime_status").as_deref() == Some("active");
                let busy = usage.is_some_and(|v| v > 0.5);
                let mut adapter = Adapter {
                    name: format!(
                        "{} ({pci})",
                        match vendor {
                            0x10de => "NVIDIA",
                            0x1002 => "AMD",
                            0x8086 => "Intel",
                            _ => "DRM GPU",
                        }
                    ),
                    vendor_id: vendor,
                    luid: pci.clone(),
                    usage_pct: usage,
                    state: if active {
                        if busy { "active" } else { "idle_d0" }
                    } else {
                        "unknown"
                    }
                    .into(),
                    ..Default::default()
                };
                if c.collection.gpu_details
                    && active
                    && busy
                    && read("power/runtime_status").as_deref() == Some("active")
                {
                    if vendor == 0x10de && std::env::var_os("NVML_MPS_DEVICE_ENUMERATION").is_none()
                    {
                        if let Ok(nvml) = Nvml::builder()
                            .flags(InitFlags::NO_GPUS | InitFlags::NO_ATTACH)
                            .init()
                            && let Ok(gpu) = nvml.device_by_pci_bus_id(pci.as_str())
                        {
                            let memory = gpu.memory_info().ok();
                            let throttle = gpu.current_throttle_reasons().ok();
                            adapter.nvml = Some(NvmlMetrics {
                                core_mhz: gpu.clock_info(Clock::Graphics).ok(),
                                memory_mhz: gpu.clock_info(Clock::Memory).ok(),
                                temperature_c: gpu.temperature(TemperatureSensor::Gpu).ok(),
                                power_w: gpu.power_usage().ok().map(|v| v as f64 / 1000.0),
                                vram_used_bytes: memory.as_ref().map(|m| m.used),
                                vram_total_bytes: memory.map(|m| m.total),
                                clocks_throttle_reasons: throttle.map(|t| t.bits()),
                                throttle_reasons: throttle
                                    .map(|t| t.iter_names().map(|(name, _)| name.into()).collect())
                                    .unwrap_or_default(),
                                ..Default::default()
                            });
                        }
                    } else if vendor == 0x1002 || vendor == 0x8086 {
                        let mut sensor = NvmlMetrics {
                            vram_used_bytes: read("mem_info_vram_used")
                                .and_then(|v| v.parse().ok()),
                            vram_total_bytes: read("mem_info_vram_total")
                                .and_then(|v| v.parse().ok()),
                            ..Default::default()
                        };
                        if let Ok(entries) = std::fs::read_dir(device.join("hwmon")) {
                            for entry in entries.flatten().take(8) {
                                let number = |file: &str| {
                                    read_small(&entry.path().join(file))
                                        .and_then(|v| v.trim().parse::<f64>().ok())
                                };
                                sensor.temperature_c = number("temp1_input")
                                    .filter(|v| *v >= 0.0)
                                    .map(|v| (v / 1000.0) as u32)
                                    .or(sensor.temperature_c);
                                sensor.power_w = number("power1_average")
                                    .or_else(|| number("power1_input"))
                                    .map(|v| v / 1_000_000.0)
                                    .or(sensor.power_w);
                                sensor.core_mhz = number("freq1_input")
                                    .filter(|v| *v >= 0.0)
                                    .map(|v| (v / 1_000_000.0) as u32)
                                    .or(sensor.core_mhz);
                                sensor.memory_mhz = number("freq2_input")
                                    .filter(|v| *v >= 0.0)
                                    .map(|v| (v / 1_000_000.0) as u32)
                                    .or(sensor.memory_mhz);
                            }
                        }
                        adapter.sensors = Some(sensor);
                    }
                }
                adapters.push(adapter);
            }
        }
        GpuResult {
            gpu: Gpu {
                adapters,
                nvml_status: "guarded_active_only".into(),
                ..Default::default()
            },
            sampled_at: budget.started,
            limited: budget.limited,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn fd_scan_bounds_single_files_and_the_pass_budget() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("fdinfo");
        std::fs::write(&path, vec![b'x'; MAX_FD_FILE_BYTES + 1]).unwrap();
        let mut budget = ScanBudget::new();
        assert!(budget.read(&path).is_none());
        assert!(budget.limited);
        std::fs::write(&path, b"drm-driver: fixture\n").unwrap();
        let mut budget = ScanBudget::new();
        budget.files = MAX_FD_FILES;
        assert!(budget.read(&path).is_none());
        assert!(budget.limited);
        let mut budget = ScanBudget::new();
        budget.started = Instant::now() - SCAN_SLICE;
        assert!(budget.read(&path).is_none());
    }
}
