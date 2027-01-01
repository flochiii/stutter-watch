mod crypto;
mod index;
mod rotation;
#[cfg(test)]
mod tests;

pub use crypto::{
    KEY_FILE_NAME, LOG_EXT, SwlogReader, SwlogWriter, load_or_create_key, set_master_key_override,
};
pub use index::*;
pub use rotation::*;

use anyhow::{Context, Result, ensure};
use core_model::*;
use index::{
    relative_index_path, remove_index_entries, system_time_ms, update_incident_ts_bounds,
    update_record_ts_bounds, update_ts_bounds, upsert_index_entries,
};
use rotation::is_protected;
use std::{
    collections::{BTreeMap, HashMap, HashSet},
    fs::{self, File, OpenOptions},
    io::{BufRead, BufReader, BufWriter, Read, Write},
    path::{Path, PathBuf},
    sync::Arc,
    time::{Duration, Instant, SystemTime},
};

struct TempFileGuard {
    path: PathBuf,
    armed: bool,
}

impl TempFileGuard {
    fn new(path: PathBuf) -> Self {
        Self { path, armed: true }
    }

    fn disarm(&mut self) {
        self.armed = false;
    }
}

impl Drop for TempFileGuard {
    fn drop(&mut self) {
        if self.armed {
            let _ = fs::remove_file(&self.path);
        }
    }
}

const MAINTAIN_INTERVAL: Duration = Duration::from_secs(300);

#[derive(Clone, Debug, Default, serde::Serialize, serde::Deserialize)]
pub struct Usage {
    pub ordinary_bytes: u64,
    pub protected_bytes: u64,
    pub written_bytes: u64,
    pub free_bytes: u64,
}

#[derive(Clone, Debug)]
pub struct StorageConfig {
    pub logs_dir: PathBuf,
    pub rotate_mb: u64,
    pub ordinary_budget_bytes: u64,
    pub retention_hours: u64,
    pub reserve_free_bytes: u64,
    pub mode: HistoryMode,
    pub summary_seconds: u64,
}

pub struct Storage {
    pub root: PathBuf,
    rotate_bytes: u64,
    max_bytes: u64,
    retention: Duration,
    reserve_bytes: u64,
    pub written_files: HashSet<PathBuf>,
    pub track_writes: bool,
    mode: HistoryMode,
    summary_seconds: u64,
    protection_cache: HashMap<PathBuf, (SystemTime, u64, bool)>,
    last_maintain: Option<Instant>,
    serial: u64,
    pub usage: Usage,
}

impl Storage {
    pub fn new(config: &StorageConfig) -> Result<Self> {
        let mut storage = Self::initialize(config)?;
        storage.maintain()?;
        storage.usage.free_bytes = free_bytes(&storage.root)?;
        Ok(storage)
    }

    fn initialize(config: &StorageConfig) -> Result<Self> {
        fs::create_dir_all(config.logs_dir.join("incidents"))?;
        fs::create_dir_all(config.logs_dir.join("protected"))?;
        let storage = Self {
            root: config.logs_dir.clone(),
            rotate_bytes: config.rotate_mb * 1024 * 1024,
            max_bytes: config.ordinary_budget_bytes,
            retention: Duration::from_secs(config.retention_hours * 3600),
            reserve_bytes: config.reserve_free_bytes,
            written_files: HashSet::new(),
            track_writes: false,
            mode: config.mode,
            summary_seconds: config.summary_seconds,
            protection_cache: HashMap::new(),
            last_maintain: None,
            serial: 0,
            usage: Usage::default(),
        };
        Ok(storage)
    }

    /// Inspect a replacement destination without rotating or deleting existing history.
    pub fn open_prepared(config: &StorageConfig) -> Result<Self> {
        let mut storage = Self::initialize(config)?;
        for (path, _, bytes) in managed_files(&storage.root)? {
            if is_protected(&storage.root, &path) {
                storage.usage.protected_bytes = storage.usage.protected_bytes.saturating_add(bytes);
            } else {
                storage.usage.ordinary_bytes = storage.usage.ordinary_bytes.saturating_add(bytes);
            }
        }
        storage.usage.free_bytes = free_bytes(&storage.root)?;
        Ok(storage)
    }

    /// Preserve filename uniqueness and lifetime write accounting across reconfiguration.
    pub fn inherit_runtime_counters(&mut self, previous: &Self) {
        self.serial = previous.serial;
        self.usage.written_bytes = previous.usage.written_bytes;
    }
    pub fn append(&mut self, record: &Record) -> Result<()> {
        self.write_segment(std::iter::once(serde_json::to_vec(record)))
    }
    pub fn flush_samples(&mut self, samples: &[Arc<Sample>]) -> Result<()> {
        if samples.is_empty() {
            return Ok(());
        }
        if self.mode == HistoryMode::Lossless {
            self.write_segment(
                samples
                    .iter()
                    .map(|s| serde_json::to_vec(&Record::Sample(Box::new((**s).clone())))),
            )
        } else {
            let mut start = 0;
            while start < samples.len() {
                let end = (start + 1..samples.len())
                    .find(|&i| {
                        samples[i]
                            .elapsed_ms
                            .saturating_sub(samples[start].elapsed_ms)
                            >= self.summary_seconds * 1000
                    })
                    .unwrap_or(samples.len());
                let refs: Vec<_> = samples[start..end].iter().map(Arc::as_ref).collect();
                if let Some(summary) = summarize(&refs) {
                    self.append(&Record::Summary(Box::new(summary)))?;
                }
                start = end;
            }
            Ok(())
        }
    }
    fn check_space(&mut self) -> Result<()> {
        self.usage.free_bytes = free_bytes(&self.root)?;
        ensure!(
            self.usage.free_bytes > self.reserve_bytes + self.rotate_bytes,
            "Recording stopped: free disk space is below the configured reserve; collection continues in bounded RAM"
        );
        Ok(())
    }
    fn write_segment(
        &mut self,
        lines: impl IntoIterator<Item = serde_json::Result<Vec<u8>>>,
    ) -> Result<()> {
        self.check_space()?;
        let limit = self.rotate_bytes.min(16 * 1024 * 1024);
        let mut lines = lines.into_iter().peekable();
        let mut new_entries = Vec::new();
        while lines.peek().is_some() {
            self.serial += 1;
            let path = self.root.join(format!(
                "stutter-{}-{}-{:06}.swlog",
                now_ms(),
                std::process::id(),
                self.serial
            ));
            let temp = path.with_extension("tmp");
            let mut guard = TempFileGuard::new(temp.clone());
            let file = OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(&temp)?;
            let mut writer = SwlogWriter::new(file, &self.root);
            write_record(&mut writer, &format_marker())?;
            let mut raw = 0;
            let mut records = 1usize;
            let mut first_ts = None;
            let mut last_ts = None;
            for line in lines.by_ref() {
                let bytes = line?;
                ensure!(
                    bytes.len() <= 4 * 1024 * 1024,
                    "Record exceeds bounded decoder limit"
                );
                if let Ok(record) = serde_json::from_slice::<Record>(&bytes) {
                    update_record_ts_bounds(&record, &mut first_ts, &mut last_ts);
                }
                records += 1;
                writer.write_all(&bytes)?;
                writer.write_all(b"\n")?;
                raw += bytes.len() as u64 + 1;
                if raw >= limit {
                    break;
                }
            }
            let file = writer.finish()?;
            drop(file);
            fs::rename(&temp, &path)?;
            guard.disarm();
            let meta = fs::metadata(&path)?;
            self.usage.written_bytes += meta.len();
            self.usage.ordinary_bytes = self.usage.ordinary_bytes.saturating_add(meta.len());
            if let Some(rel) = relative_index_path(&self.root, &path) {
                new_entries.push(SegmentIndexEntry {
                    path: rel,
                    first_ts,
                    last_ts,
                    records,
                    compressed_bytes: meta.len(),
                    protected: false,
                    modified_ms: meta.modified().map(system_time_ms).unwrap_or(0),
                });
            }
            if self.track_writes {
                self.written_files.insert(path);
            }
        }
        if !new_entries.is_empty()
            && let Err(err) = upsert_index_entries(&self.root, &new_entries)
        {
            eprintln!("stutter-watch: failed to update segment index: {err:#}");
        }
        self.maybe_maintain()
    }
    pub fn incident(&mut self, header: &Incident, samples: &[Arc<Sample>]) -> Result<PathBuf> {
        self.check_space()?;
        let directory = if header.protected {
            "protected"
        } else {
            "incidents"
        };
        let path = self
            .root
            .join(directory)
            .join(format!("incident-{}.swlog", header.id));
        let tmp = path.with_extension("tmp");
        let mut guard = TempFileGuard::new(tmp.clone());
        let old_size = fs::metadata(&path).map(|m| m.len()).unwrap_or(0);
        let mut writer = SwlogWriter::new(BufWriter::new(File::create(&tmp)?), &self.root);
        write_record(&mut writer, &format_marker())?;
        write_record(&mut writer, &Record::Incident(header.clone()))?;
        for sample in samples {
            write_record(&mut writer, &Record::Sample(Box::new((**sample).clone())))?;
        }
        let mut writer = writer.finish()?;
        writer.flush()?;
        if header.protected {
            writer.get_ref().sync_all()?;
        }
        drop(writer);
        fs::rename(&tmp, &path)?;
        guard.disarm();
        let meta = fs::metadata(&path)?;
        let delta = meta.len().saturating_sub(old_size);
        if header.protected {
            self.usage.protected_bytes = self.usage.protected_bytes.saturating_add(delta);
        } else {
            self.usage.written_bytes += delta;
            self.usage.ordinary_bytes = self.usage.ordinary_bytes.saturating_add(delta);
        }
        let mut first_ts = None;
        let mut last_ts = None;
        update_incident_ts_bounds(header, &mut first_ts, &mut last_ts);
        for sample in samples {
            update_ts_bounds(sample.ts_ms, &mut first_ts, &mut last_ts);
        }
        if let Some(rel) = relative_index_path(&self.root, &path) {
            let entry = SegmentIndexEntry {
                path: rel,
                first_ts,
                last_ts,
                records: 2 + samples.len(),
                compressed_bytes: meta.len(),
                protected: header.protected
                    || header.triggers.iter().any(|t| t.reason == "manual_mark"),
                modified_ms: meta.modified().map(system_time_ms).unwrap_or(0),
            };
            if let Err(err) = upsert_index_entries(&self.root, &[entry]) {
                eprintln!("stutter-watch: failed to update segment index: {err:#}");
            }
        }
        if self.track_writes {
            self.written_files.insert(path.clone());
        }
        self.maybe_maintain()?;
        Ok(path)
    }

    fn maybe_maintain(&mut self) -> Result<()> {
        let overdue = self
            .last_maintain
            .is_none_or(|t| t.elapsed() >= MAINTAIN_INTERVAL);
        if overdue || self.usage.ordinary_bytes > self.max_bytes {
            self.maintain()?;
        }
        Ok(())
    }

    pub fn maintain(&mut self) -> Result<()> {
        self.last_maintain = Some(Instant::now());
        let now = SystemTime::now();
        let mut files = managed_files(&self.root)?;
        files.sort_by_key(|(_, modified, _)| *modified);
        let present: HashSet<_> = files.iter().map(|(p, _, _)| p.clone()).collect();
        self.protection_cache.retain(|p, _| present.contains(p));
        let protected: HashSet<_> = files
            .iter()
            .filter(|(path, modified, bytes)| {
                let cached = self
                    .protection_cache
                    .entry(path.clone())
                    .or_insert_with(|| (*modified, *bytes, is_protected(&self.root, path)));
                if cached.0 != *modified || cached.1 != *bytes {
                    *cached = (*modified, *bytes, is_protected(&self.root, path));
                }
                cached.2
            })
            .map(|(path, _, _)| path.clone())
            .collect();
        let mut total: u64 = files
            .iter()
            .filter(|(p, _, _)| !protected.contains(p))
            .map(|(_, _, s)| s)
            .sum();
        let mut removed = Vec::new();
        for (path, modified, size) in &files {
            if protected.contains(path) {
                continue;
            }
            if now.duration_since(*modified).unwrap_or_default() > self.retention
                || total > self.max_bytes
            {
                fs::remove_file(path)
                    .with_context(|| format!("Cannot rotate {}", path.display()))?;
                total = total.saturating_sub(*size);
                if let Some(rel) = relative_index_path(&self.root, path) {
                    removed.push(rel);
                }
            }
        }
        if !removed.is_empty()
            && let Err(err) = remove_index_entries(&self.root, &removed)
        {
            eprintln!("stutter-watch: failed to prune segment index: {err:#}");
        }
        self.usage.ordinary_bytes = total;
        self.usage.protected_bytes = files
            .iter()
            .filter(|(p, _, _)| protected.contains(p))
            .map(|(_, _, s)| s)
            .sum();
        Ok(())
    }
}

pub fn decoded_reader(path: &Path) -> Result<Box<dyn Read>> {
    crypto::decoded_reader(path)
}

pub fn incident_header(path: &Path) -> Result<Incident> {
    let mut reader = BufReader::new(decoded_reader(path)?);
    let mut header = String::new();
    for _ in 0..2 {
        header.clear();
        if reader.by_ref().take(262_144).read_line(&mut header)? == 0 {
            break;
        }
        match serde_json::from_str::<Record>(&header)? {
            Record::Format { .. } => continue,
            Record::Incident(header) => return Ok(header),
            _ => anyhow::bail!("Missing incident header"),
        }
    }
    anyhow::bail!("Missing incident header")
}

fn write_record(writer: &mut impl Write, record: &Record) -> Result<()> {
    serde_json::to_writer(&mut *writer, record)?;
    writer.write_all(b"\n")?;
    Ok(())
}

pub fn summarize(samples: &[&Sample]) -> Option<Summary> {
    let first = samples.first()?;
    let last = samples.last()?;
    let mut series: BTreeMap<String, Vec<(u64, f64)>> = BTreeMap::new();
    let mut add = |ts: u64, key: String, value: Option<f64>| {
        if let Some(value) = value.filter(|v| v.is_finite()) {
            series.entry(key).or_default().push((ts, value));
        }
    };
    for s in samples {
        for (key, value) in [
            (MetricKey::CpuPct.as_str(), s.cpu.usage_pct),
            (
                MetricKey::RamUsedPct.as_str(),
                (s.memory.total_bytes > 0)
                    .then(|| s.memory.used_bytes as f64 / s.memory.total_bytes as f64 * 100.0),
            ),
            (
                MetricKey::WindowResponseMs.as_str(),
                s.foreground.response_peak_ms.map(|v| v as f64),
            ),
            (
                MetricKey::RamUsedBytes.as_str(),
                (s.memory.total_bytes > 0).then_some(s.memory.used_bytes as f64),
            ),
            (
                MetricKey::RamAvailableBytes.as_str(),
                (s.memory.total_bytes > 0).then_some(s.memory.available_bytes as f64),
            ),
            ("standby_bytes", s.memory.standby_bytes),
            ("cache_bytes", s.memory.cache_bytes),
            ("commit_bytes", s.memory.commit_bytes),
            ("commit_limit_bytes", s.memory.commit_limit_bytes),
            (
                "pagefile_used_bytes",
                s.memory.pagefile_used_bytes.map(|v| v as f64),
            ),
            (MetricKey::PageReadsSec.as_str(), s.memory.page_reads_sec),
            ("pages_input_sec", s.memory.pages_input_sec),
            (MetricKey::DpcPct.as_str(), s.dpc.time_pct),
            (MetricKey::IsrPct.as_str(), s.dpc.interrupt_pct),
            ("dpcs_queued_sec", s.dpc.queued_sec),
            (MetricKey::ReportedFps.as_str(), s.frames.fps),
            (
                MetricKey::SampledFrameTimeMs.as_str(),
                s.frames.frame_time_ms,
            ),
            (
                MetricKey::SampledMaxFrameTimeMs.as_str(),
                s.frames.max_frame_time_ms,
            ),
            (MetricKey::PresentWorkMs.as_str(), s.frames.present_work_ms),
            (MetricKey::DwmGapMs.as_str(), s.frames.dwm_max_gap_ms),
            (MetricKey::DwmWorkMs.as_str(), s.frames.dwm_work_ms),
            (MetricKey::CollectionMs.as_str(), Some(s.collection_ms)),
            (
                MetricKey::SampleIntervalMs.as_str(),
                Some(s.interval_ms as f64),
            ),
        ] {
            add(s.ts_ms, key.into(), value);
        }
        if let Some(p) = &s.pressure {
            for (name, resource) in [("cpu", &p.cpu), ("memory", &p.memory), ("io", &p.io)] {
                if let Some(resource) = resource {
                    add(
                        s.ts_ms,
                        format!("pressure.{name}.some_pct"),
                        resource.some_pct,
                    );
                    add(
                        s.ts_ms,
                        format!("pressure.{name}.full_pct"),
                        resource.full_pct,
                    );
                }
            }
        }
        for core in &s.cpu.cores {
            for (key, value) in [
                ("cpu_pct", core.usage_pct),
                ("mhz", core.frequency_mhz),
                ("effective_mhz", core.effective_frequency_mhz),
                ("performance_pct", core.performance_pct),
            ] {
                add(
                    s.ts_ms,
                    format!("core.{}.{key}", core.logical_processor),
                    value,
                );
            }
        }
        for disk in &s.disk.devices {
            for (key, value) in [
                ("read_mb_sec", disk.read_mb_sec),
                ("write_mb_sec", disk.write_mb_sec),
                ("read_latency_ms", disk.read_latency_ms),
                ("write_latency_ms", disk.write_latency_ms),
                ("queue", disk.queue),
            ] {
                add(s.ts_ms, format!("disk.{}.{key}", disk.name), value);
            }
        }
        for adapter in &s.gpu.adapters {
            add(
                s.ts_ms,
                format!("gpu.{}.usage_pct", adapter.luid),
                adapter.usage_pct,
            );
            let mut engine_totals: BTreeMap<&str, f64> = BTreeMap::new();
            for p in &adapter.processes {
                *engine_totals.entry(&p.engine).or_default() += p.usage_pct;
            }
            for (engine, value) in engine_totals {
                add(
                    s.ts_ms,
                    format!("gpu.{}.engine_group_pct.{engine}", adapter.luid),
                    Some(value.min(100.0)),
                );
            }
            if let Some(nvml) = adapter.nvml.as_ref().or(adapter.sensors.as_ref()) {
                for (key, value) in [
                    ("power_w", nvml.power_w),
                    (
                        "vram_pct",
                        nvml.vram_used_bytes
                            .zip(nvml.vram_total_bytes)
                            .filter(|(_, total)| *total > 0)
                            .map(|(used, total)| used as f64 / total as f64 * 100.0),
                    ),
                    ("temperature_c", nvml.temperature_c.map(|v| v as f64)),
                    ("core_mhz", nvml.core_mhz.map(|v| v as f64)),
                    ("memory_mhz", nvml.memory_mhz.map(|v| v as f64)),
                    ("vram_used_bytes", nvml.vram_used_bytes.map(|v| v as f64)),
                ] {
                    add(s.ts_ms, format!("gpu.{}.{key}", adapter.luid), value);
                }
            }
        }
    }
    let metrics = series
        .into_iter()
        .map(|(key, mut values)| {
            values.sort_by(|a, b| a.1.total_cmp(&b.1));
            let count = values.len();
            let stats = Stats {
                count,
                min_value_ts_ms: values[0].0,
                max_value_ts_ms: values[count - 1].0,
                min: values[0].1,
                avg: values.iter().map(|v| v.1).sum::<f64>() / count as f64,
                p95: values[((count as f64 * 0.95).ceil() as usize).saturating_sub(1)].1,
                max: values[count - 1].1,
            };
            (key, stats)
        })
        .collect();
    let combine = |select: fn(&Sample) -> &[Process], metric: fn(&Process) -> f64| {
        let mut map: BTreeMap<(u32, u64), Process> = BTreeMap::new();
        for p in samples.iter().flat_map(|s| select(s)) {
            let entry = map
                .entry((p.pid, p.created_ms))
                .or_insert_with(|| p.clone());
            if metric(p) > metric(entry) {
                *entry = p.clone();
            }
        }
        top_processes(&map.into_values().collect::<Vec<_>>(), metric)
    };
    let mut boot = last.boot.clone();
    let mut processes = BTreeMap::new();
    for s in samples {
        for p in &s.boot.processes {
            processes.insert((p.pid, p.created_ms), p.clone());
        }
    }
    boot.processes = processes.into_values().collect();
    Some(Summary {
        start_ms: first.ts_ms,
        end_ms: last.ts_ms,
        samples: samples.len(),
        metrics,
        top_cpu: combine(|s| &s.cpu.top, |p| p.cpu_pct),
        top_memory: combine(|s| &s.memory.top, |p| p.working_set_bytes as f64),
        top_io: combine(
            |s| &s.disk.top,
            |p| p.io_read_bytes_sec.unwrap_or(0.0) + p.io_write_bytes_sec.unwrap_or(0.0),
        ),
        gpu_transitions: samples
            .iter()
            .flat_map(|s| s.gpu.transitions.clone())
            .collect(),
        boot,
        capabilities: vec![
            last.frames.status.clone(),
            last.dpc.kernel_status.clone(),
            last.gpu.nvml_status.clone(),
        ],
    })
}
