//! Offline CSV interchange, implemented from documented column names and units.
//! PresentMon format documentation: https://github.com/GameTechDev/PresentMon/blob/main/README-ConsoleApplication.md
//! MangoHud `elapsed` is nanoseconds, `frametime` is milliseconds; logging cadence may be sampled.
use crate::model::*;
use anyhow::{Context, Result, ensure};
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs::{self, File, OpenOptions},
    io::{BufRead, BufReader, Read, Write},
    path::{Path, PathBuf},
    sync::atomic::{AtomicU64, Ordering},
};

const MAX_BYTES: u64 = 64 * 1024 * 1024;
const MAX_ROW: u64 = 65536;
const MAX_ROWS: usize = 200_000;
const MAX_OUTPUT: u64 = 512 * 1024 * 1024;
static SERIAL: AtomicU64 = AtomicU64::new(0);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Format {
    MangoHud,
    PresentMon1,
    PresentMon2,
}
impl Format {
    fn source(self) -> &'static str {
        match self {
            Self::MangoHud => "mangohud",
            Self::PresentMon1 | Self::PresentMon2 => "presentmon",
        }
    }
}

/// Inputs are never modified. A fully validated, flushed archive becomes visible by one rename.
pub fn import(source: &Path, root: &Path, reserve: u64) -> Result<PathBuf> {
    let before = source.metadata()?;
    ensure!(
        before.is_file() && before.len() > 0 && before.len() <= MAX_BYTES,
        "CSV input must contain 1 byte to 64 MiB"
    );
    let mut bytes = Vec::with_capacity(before.len() as usize);
    File::open(source)?
        .take(MAX_BYTES + 1)
        .read_to_end(&mut bytes)?;
    ensure!(
        bytes.len() as u64 == before.len(),
        "CSV input changed or exceeded its size bound"
    );
    let hash = format!("{:x}", Sha256::digest(&bytes));
    let (format, header, offset) = detect(&bytes)?;
    fs::create_dir_all(root)?;
    let root = root.canonicalize()?;
    let protected = root.join("protected");
    if let Ok(meta) = fs::symlink_metadata(&protected) {
        ensure!(
            !meta.file_type().is_symlink(),
            "Import destination must not be a symbolic link"
        );
    }
    fs::create_dir_all(&protected)?;
    ensure!(
        protected.canonicalize()?.starts_with(&root),
        "Import destination escaped the library"
    );
    let destination = protected.join(format!("{}-{hash}.jsonl.lz4", format.source()));
    if destination.exists() {
        ensure!(
            !fs::symlink_metadata(&destination)?.file_type().is_symlink(),
            "Import archive must not be a symbolic link"
        );
        // Do not accept a corrupted or unrelated file as a successful deduplication.
        let mut reader = BufReader::new(crate::storage::decoded_reader(&destination)?);
        let mut first = String::new();
        let mut matched = false;
        for _ in 0..2 {
            first.clear();
            if reader.by_ref().take(16384).read_line(&mut first)? == 0 {
                break;
            }
            match serde_json::from_str::<Record>(&first)? {
                Record::Format { .. } => continue,
                Record::ExternalLog { sha256, source, .. }
                    if sha256 == hash && source == format.source() =>
                {
                    matched = true;
                    break;
                }
                _ => break,
            }
        }
        ensure!(matched, "Existing archive does not match this CSV");
        crate::analysis::analyze(&destination, &crate::analysis::AnalysisOptions::default())?;
        return Ok(destination);
    }
    ensure!(
        crate::storage::free_bytes(&root)?
            > reserve
                .saturating_add(before.len().saturating_mul(8))
                .saturating_add(1024 * 1024),
        "Insufficient disk space to import this recording"
    );
    let temporary = destination.with_extension(format!(
        "{}.{}.tmp",
        std::process::id(),
        SERIAL.fetch_add(1, Ordering::Relaxed)
    ));
    let result = (|| -> Result<()> {
        let output = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&temporary)?;
        let info = lz4_flex::frame::FrameInfo::new().content_checksum(true);
        let mut writer = lz4_flex::frame::FrameEncoder::with_frame_info(info, output);
        let imported_ms = now_ms();
        write_record(&mut writer, &crate::model::format_marker())?;
        write_record(
            &mut writer,
            &Record::ExternalLog {
                source: format.source().into(),
                basename: source
                    .file_name()
                    .unwrap_or_default()
                    .to_string_lossy()
                    .chars()
                    .take(255)
                    .collect(),
                sha256: hash.clone(),
                imported_ms,
                time_basis: "relative".into(),
            },
        )?;
        let mut emitted = 0u64;
        convert(&bytes[offset..], &header, format, |sample| {
            let record = serde_json::to_vec(&Record::Sample(Box::new(sample)))?;
            emitted = emitted.saturating_add(record.len() as u64 + 1);
            ensure!(
                emitted <= MAX_OUTPUT,
                "Imported capture exceeds the 512 MiB decoded bound"
            );
            writer.write_all(&record)?;
            writer.write_all(b"\n")?;
            if emitted % (4 * 1024 * 1024) < record.len() as u64 + 1 {
                ensure!(
                    crate::storage::free_bytes(&root)? > reserve.saturating_add(1024 * 1024),
                    "Disk reserve reached during import"
                );
            }
            Ok(())
        })?;
        let after = source.metadata()?;
        ensure!(
            before.len() == after.len() && before.modified()? == after.modified()?,
            "CSV input changed during import; close the writer and retry"
        );
        // Check bytes as well as metadata, since applications may preserve timestamps while replacing files.
        let mut current = Vec::new();
        File::open(source)?
            .take(MAX_BYTES + 1)
            .read_to_end(&mut current)?;
        ensure!(current == bytes, "CSV input changed during import");
        let output = writer.finish()?;
        output.sync_all()?;
        drop(output);
        ensure!(
            crate::storage::free_bytes(&root)? > reserve,
            "Disk reserve reached during import"
        );
        fs::rename(&temporary, &destination)?;
        Ok(())
    })();
    if let Err(error) = result {
        let _ = fs::remove_file(&temporary);
        return Err(error);
    }
    Ok(destination)
}

fn write_record(writer: &mut impl Write, record: &Record) -> Result<()> {
    serde_json::to_writer(&mut *writer, record)?;
    writer.write_all(b"\n")?;
    Ok(())
}

fn detect(bytes: &[u8]) -> Result<(Format, csv::StringRecord, usize)> {
    let mut reader = BufReader::new(bytes);
    let mut line = Vec::new();
    let mut offset = 0;
    for _ in 0..128 {
        line.clear();
        let count = reader
            .by_ref()
            .take(MAX_ROW + 1)
            .read_until(b'\n', &mut line)?;
        ensure!(
            count as u64 <= MAX_ROW,
            "CSV header or metadata line exceeds 64 KiB"
        );
        ensure!(
            count > 0,
            "A documented MangoHud or PresentMon CSV header is required"
        );
        offset += count;
        let text = std::str::from_utf8(&line)?.trim_start_matches('\u{feff}');
        let mut csv = csv::ReaderBuilder::new()
            .has_headers(false)
            .trim(csv::Trim::All)
            .from_reader(text.as_bytes());
        let Some(header) = csv.records().next().transpose()? else {
            continue;
        };
        let has = |name| header.iter().any(|v| v == name);
        let format = if has("elapsed") && has("frametime") && has("fps") {
            Some(Format::MangoHud)
        } else if has("ProcessID") && has("TimeInSeconds") && has("MsBetweenPresents") {
            Some(Format::PresentMon1)
        } else if has("ProcessID")
            && (has("CPUStartTime") || has("CPUStartQPC"))
            && (has("CPUFrameTime") || has("FrameTime"))
        {
            Some(Format::PresentMon2)
        } else {
            None
        };
        if let Some(format) = format {
            let unique: BTreeSet<_> = header.iter().collect();
            ensure!(
                unique.len() == header.len() && header.len() <= 256,
                "CSV has duplicate or excessive headers"
            );
            return Ok((format, header, offset));
        }
    }
    anyhow::bail!(
        "Unsupported CSV columns. PresentMon QPC ticks and date-time variants require an explicit clock conversion before import"
    )
}

fn convert(
    bytes: &[u8],
    header: &csv::StringRecord,
    format: Format,
    mut visit: impl FnMut(Sample) -> Result<()>,
) -> Result<usize> {
    let columns: BTreeMap<_, _> = header
        .iter()
        .enumerate()
        .map(|(i, name)| (name, i))
        .collect();
    let mut reader = csv::ReaderBuilder::new()
        .has_headers(false)
        .trim(csv::Trim::All)
        .from_reader(bytes);
    let mut previous: BTreeMap<(u32, String), f64> = BTreeMap::new();
    let mut count = 0;
    let mut first_qpc: Option<f64> = None;
    let mut pm2_raw_times: Vec<(f64, f64)> = Vec::new();
    let mut mangohud_steps: Vec<(f64, f64)> = Vec::new();
    let mut samples: Vec<Sample> = Vec::new();
    let has_qpc_freq = columns.contains_key("QPCFrequency");
    let has_time_in_seconds = columns.contains_key("TimeInSeconds");
    for record in reader.records() {
        let record = record.context("Malformed CSV row")?;
        ensure!(
            record.len() == header.len() && record.as_slice().len() as u64 <= MAX_ROW,
            "CSV row has the wrong number of fields or exceeds 64 KiB"
        );
        count += 1;
        ensure!(count <= MAX_ROWS, "CSV exceeds 200000 rows");
        let get = |names: &[&str]| -> Option<&str> {
            names
                .iter()
                .find_map(|name| columns.get(name).and_then(|index| record.get(*index)))
        };
        let number = |names: &[&str]| -> Result<Option<f64>> {
            let Some(raw) = get(names) else {
                return Ok(None);
            };
            if matches!(raw, "" | "NA" | "N/A" | "na" | "n/a") {
                return Ok(None);
            }
            let value: f64 = raw.parse().context("CSV metric is not numeric")?;
            ensure!(value.is_finite(), "CSV contains a non-finite value");
            Ok(Some(value))
        };
        let required = |names: &[&str]| -> Result<f64> {
            number(names)?.context("Required CSV metric is missing")
        };
        let (timestamp, duration, pid, stream) = match format {
            Format::MangoHud => (
                required(&["elapsed"])? / 1_000_000.0,
                required(&["frametime"])?,
                0,
                String::new(),
            ),
            Format::PresentMon1 | Format::PresentMon2 => {
                let raw_pid = required(&["ProcessID"])?;
                ensure!(
                    raw_pid.fract() == 0.0 && (0.0..=u32::MAX as f64).contains(&raw_pid),
                    "Invalid PresentMon process ID"
                );
                let time = if format == Format::PresentMon1 {
                    required(&["TimeInSeconds"])? * 1000.0
                } else if has_qpc_freq {
                    let qpc_freq = required(&["QPCFrequency"])?;
                    ensure!(
                        qpc_freq > 0.0 && qpc_freq.is_finite(),
                        "Invalid PresentMon QPCFrequency"
                    );
                    let qpc = required(&["CPUStartTime", "CPUStartQPC"])?;
                    let base = *first_qpc.get_or_insert(qpc);
                    (qpc - base) * 1000.0 / qpc_freq
                } else if has_time_in_seconds {
                    required(&["TimeInSeconds"])? * 1000.0
                } else {
                    let raw_time = required(&["CPUStartTime", "CPUStartQPC"])?;
                    ensure!(
                        raw_time < 1.0e9,
                        "Ambiguous PresentMon CPUStartTime clock basis (likely QPC ticks or non-millisecond units); provide QPCFrequency or TimeInSeconds"
                    );
                    raw_time
                };
                let duration = if format == Format::PresentMon1 {
                    number(&["MsBetweenPresents"])?
                } else {
                    number(&["CPUFrameTime", "FrameTime"])?
                }
                .unwrap_or(0.0);
                if format == Format::PresentMon2 && !has_qpc_freq && !has_time_in_seconds {
                    pm2_raw_times.push((time, duration));
                }
                (
                    time,
                    duration,
                    raw_pid as u32,
                    get(&["SwapChainAddress"]).unwrap_or_default().to_owned(),
                )
            }
        };
        ensure!(
            timestamp.is_finite()
                && (0.0..=1.0e12).contains(&timestamp)
                && (0.0..=3_600_000.0).contains(&duration),
            "CSV timestamp or frame duration is out of range"
        );
        ensure!(
            stream.len() <= 1024,
            "PresentMon stream identity is too long"
        );
        let identity = (pid, stream.clone());
        let interval = previous.get(&identity).map_or(0.0, |p| timestamp - p);
        ensure!(
            interval >= 0.0,
            "CSV timestamps regress within one process/stream"
        );
        previous.insert(identity, timestamp);
        ensure!(
            previous.len() <= 256,
            "CSV exceeds 256 process/stream identities"
        );
        let mut sample = Sample {
            elapsed_ms: timestamp.floor() as u64,
            interval_ms: interval.floor() as u64,
            frames: Frames {
                source: format.source().into(),
                pid,
                status: if format == Format::MangoHud {
                    "imported_sampled"
                } else {
                    "imported_per_frame"
                }
                .into(),
                ..Default::default()
            },
            ..Default::default()
        };
        let observation = |source: &str, kind, time, duration, sampling| FrameObservation {
            timestamp_ms: time,
            duration_ms: duration,
            source: source.into(),
            process_id: (format != Format::MangoHud).then_some(pid),
            stream_id: (!stream.is_empty()).then(|| stream.clone()),
            kind,
            sampling,
            completeness: FrameCompleteness::Unknown,
            ..Default::default()
        };
        if duration > 0.0 {
            let frame_end = if format == Format::PresentMon2 {
                timestamp + duration
            } else {
                timestamp
            };
            sample.frames.observations.push(observation(
                match format {
                    Format::MangoHud => "mangohud_sample",
                    Format::PresentMon1 => "presentmon_present_interval",
                    Format::PresentMon2 => "presentmon_cpu_interval",
                },
                if format == Format::PresentMon2 {
                    FrameKind::CpuFrameInterval
                } else {
                    FrameKind::PresentInterval
                },
                frame_end,
                duration,
                if format == Format::MangoHud {
                    FrameSampling::Sampled
                } else {
                    FrameSampling::PerFrame
                },
            ));
        }
        if format == Format::MangoHud {
            mangohud_steps.push((timestamp, duration));
            let fps = required(&["fps"])?;
            ensure!(
                (0.0..=1_000_000.0).contains(&fps),
                "MangoHud FPS is out of range"
            );
            sample.frames.fps = Some(fps);
            sample.cpu.usage_pct = percent(number(&["cpu_load"])?)?;
            sample.memory.used_bytes = gibibytes(number(&["ram_used"])?)?;
        } else {
            for (names, source) in [
                (&["CPUBusy", "MsCPUBusy"][..], "presentmon_cpu_busy"),
                (&["GPUBusy", "MsGPUBusy"][..], "presentmon_gpu_busy"),
                (&["MsInPresentAPI"][..], "presentmon_present_api"),
            ] {
                if let Some(value) = number(names)? {
                    ensure!(
                        (0.0..=3_600_000.0).contains(&value),
                        "CSV work duration is out of range"
                    );
                    sample.frames.observations.push(observation(
                        source,
                        FrameKind::WorkDuration,
                        timestamp,
                        value,
                        FrameSampling::PerFrame,
                    ));
                }
            }
            if let Some(value) =
                duration_value(number(&["DisplayedTime", "MsBetweenDisplayChange"])?)?
            {
                let latency = number(&["DisplayLatency", "MsUntilDisplayed"])?;
                let end = if format == Format::PresentMon1 {
                    timestamp + latency.unwrap_or(0.0)
                } else {
                    timestamp + latency.unwrap_or(0.0) + value
                };
                sample.frames.observations.push(observation(
                    if latency.is_some() {
                        "presentmon_display_interval"
                    } else {
                        "presentmon_display_cpu_associated"
                    },
                    FrameKind::DisplayInterval,
                    end,
                    value,
                    FrameSampling::PerFrame,
                ));
            }
            sample.cpu.usage_pct = percent(number(&["CPUUtilization"])?)?;
        }
        let gpu_pct = percent(number(&["gpu_load", "GPUUtilization"])?)?;
        let core = positive(number(&["gpu_core_clock", "GPUFrequency"])?)?;
        let memory = positive(number(&["gpu_mem_clock", "GPUMemoryFrequency"])?)?;
        let temperature = number(&["gpu_temp", "GPUTemperature"])?;
        if let Some(v) = temperature {
            ensure!(
                (-273.15..=1000.0).contains(&v),
                "GPU temperature is out of range"
            );
        }
        let power = positive(number(&["gpu_power", "GPUPower"])?)?;
        let mut thermal_flags = None;
        if let Some(limited) = number(&["GPUTemperatureLimited"])? {
            ensure!(
                limited == 0.0 || limited == 1.0,
                "Invalid thermal limit flag"
            );
            if limited == 1.0 {
                thermal_flags = Some(0x20);
            }
        }
        if gpu_pct.is_some()
            || core.is_some()
            || temperature.is_some()
            || power.is_some()
            || thermal_flags.is_some()
        {
            sample.gpu.adapters.push(Adapter {
                name: "Imported GPU telemetry".into(),
                usage_pct: gpu_pct,
                sensors: Some(NvmlMetrics {
                    core_mhz: core.map(|v| v.min(u32::MAX as f64) as u32),
                    memory_mhz: memory.map(|v| v.min(u32::MAX as f64) as u32),
                    temperature_c: temperature.filter(|v| *v >= 0.0).map(|v| v as u32),
                    power_w: power,
                    clocks_throttle_reasons: thermal_flags,
                    vram_used_bytes: if format == Format::MangoHud {
                        number(&["gpu_vram_used"])?
                            .map(|v| gibibytes(Some(v)))
                            .transpose()?
                    } else {
                        None
                    },
                    ..Default::default()
                }),
                ..Default::default()
            });
        }
        let mut diagnostics = Diagnostics::default();
        for (names, name, unit) in [
            (&["cpu_temp", "CPUTemperature"][..], "CPU temperature", "C"),
            (&["cpu_mhz", "CPUFrequency"][..], "CPU frequency", "MHz"),
            (&["cpu_power", "CPUPower"][..], "CPU power", "W"),
            (&["gpu_temp", "GPUTemperature"][..], "GPU temperature", "C"),
            (
                &["gpu_core_clock", "GPUFrequency"][..],
                "GPU frequency",
                "MHz",
            ),
            (
                &["gpu_mem_clock", "GPUMemoryFrequency"][..],
                "GPU memory frequency",
                "MHz",
            ),
            (&["gpu_power", "GPUPower"][..], "GPU power", "W"),
            (&["gpu_vram_used"][..], "GPU memory used", "GiB"),
            (&["ram_used"][..], "RAM used", "GiB"),
            (&["swap_used"][..], "Swap used", "GiB"),
            (&["process_rss"][..], "Process RSS", "GiB"),
        ] {
            if let Some(value) = number(names)? {
                diagnostics.sensors.readings.push(SensorReading {
                    source: format.source().into(),
                    name: name.into(),
                    value,
                    unit: unit.into(),
                });
            }
        }
        if !diagnostics.sensors.readings.is_empty() {
            diagnostics.sensors.status = "imported".into();
            sample.diagnostics = Some(diagnostics);
        }
        samples.push(sample);
    }
    ensure!(count > 0, "CSV contains no measurement rows");
    if format == Format::PresentMon2
        && !has_qpc_freq
        && !has_time_in_seconds
        && let (Some(first), Some(last)) = (pm2_raw_times.first(), pm2_raw_times.last())
        && pm2_raw_times.len() >= 2
    {
        let delta_cpu = last.0 - first.0;
        let sum_frame_ms: f64 = pm2_raw_times
            .iter()
            .map(|(_, d)| *d)
            .filter(|d| *d > 0.0)
            .sum();
        if sum_frame_ms > 0.0 {
            let ratio = delta_cpu / sum_frame_ms;
            ensure!(
                (0.01..=10.0).contains(&ratio),
                "Ambiguous PresentMon CPUStartTime clock basis (likely QPC ticks or non-millisecond units); provide QPCFrequency or TimeInSeconds"
            );
        }
    }
    if format == Format::MangoHud && is_mangohud_per_frame(&mangohud_steps) {
        for sample in &mut samples {
            sample.frames.status = "imported_frames".into();
            for obs in &mut sample.frames.observations {
                obs.sampling = FrameSampling::PerFrame;
                obs.kind = FrameKind::PresentInterval;
            }
        }
    }
    for sample in samples {
        visit(sample)?;
    }
    Ok(count)
}

fn is_mangohud_per_frame(steps: &[(f64, f64)]) -> bool {
    let positive_frames = steps.iter().filter(|(_, d)| *d > 0.0).count();
    if positive_frames < 2 || steps.len() < 2 {
        return false;
    }
    let mut total_transitions = 0usize;
    let mut matched_transitions = 0usize;
    for pair in steps.windows(2) {
        let (t0, d0) = pair[0];
        let (t1, d1) = pair[1];
        let delta = t1 - t0;
        if delta <= 0.0 {
            continue;
        }
        total_transitions += 1;
        let tol_curr = (d1 * 0.35).max(2.0);
        let tol_prev = (d0 * 0.35).max(2.0);
        if (delta - d1).abs() <= tol_curr || (delta - d0).abs() <= tol_prev {
            matched_transitions += 1;
        }
    }
    total_transitions >= 1 && matched_transitions * 100 >= total_transitions * 85
}
fn duration_value(value: Option<f64>) -> Result<Option<f64>> {
    if let Some(v) = value {
        ensure!(
            (0.0..=3_600_000.0).contains(&v),
            "CSV duration is out of range"
        );
    }
    Ok(value.filter(|v| *v > 0.0))
}
fn percent(value: Option<f64>) -> Result<Option<f64>> {
    if let Some(v) = value {
        ensure!(
            (0.0..=100.0).contains(&v),
            "CSV utilization is outside 0 to 100 percent"
        );
    }
    Ok(value)
}
fn positive(value: Option<f64>) -> Result<Option<f64>> {
    if let Some(v) = value {
        ensure!(v >= 0.0, "CSV sensor value is negative");
    }
    Ok(value)
}
fn gibibytes(value: Option<f64>) -> Result<u64> {
    let value = positive(value)?.unwrap_or(0.0) * 1_073_741_824.0;
    ensure!(value <= u64::MAX as f64, "CSV memory value is out of range");
    Ok(value as u64)
}

#[cfg(test)]
mod tests {
    use super::*;
    fn run(csv: &str) -> (tempfile::TempDir, PathBuf) {
        let temp = tempfile::tempdir().unwrap();
        let source = temp.path().join("input.csv");
        fs::write(&source, csv).unwrap();
        let imported = import(&source, &temp.path().join("library"), 0).unwrap();
        assert_eq!(fs::read_to_string(source).unwrap(), csv);
        (temp, imported)
    }
    #[test]
    fn presentmon_legacy_respects_seconds_and_separates_work_from_presentation() {
        let (temp, path) = run(
            "Application,ProcessID,SwapChainAddress,TimeInSeconds,MsBetweenPresents,MsInPresentAPI\nsynthetic,12,0x123,1.0,10,2\nsynthetic,12,0x123,1.02,20,3\n",
        );
        let analysis = crate::analysis::analyze(&path, &Default::default()).unwrap();
        assert_eq!(analysis.frame_count, 2);
        assert_eq!(analysis.series.len(), 2);
        let frames = analysis
            .series
            .iter()
            .find(|s| s.kind == FrameKind::PresentInterval)
            .unwrap();
        assert_eq!(frames.points[0].timestamp_ms, 1000.0);
        assert_eq!(frames.statistics.p95_ms, Some(20.0));
        assert!(
            analysis
                .series
                .iter()
                .find(|s| s.kind == FrameKind::WorkDuration)
                .unwrap()
                .statistics
                .fps
                .is_none()
        );
        let source = temp.path().join("input.csv");
        assert_eq!(
            import(&source, &temp.path().join("library"), 0).unwrap(),
            path
        );
    }
    #[test]
    fn presentmon_v2_quoted_rows_optional_na_and_sensor_flags() {
        let (_temp, path) = run(
            "Application,ProcessID,SwapChainAddress,CPUStartTime,CPUFrameTime,CPUBusy,GPUBusy,DisplayedTime,DisplayLatency,GPUUtilization,GPUTemperatureLimited\n\"synthetic,game\",5,0xabc,0,10,3,5,NA,NA,99,1\n\"synthetic,game\",5,0xabc,10,20,4,8,20,3,98,0\n",
        );
        let analysis = crate::analysis::analyze(&path, &Default::default()).unwrap();
        assert_eq!(analysis.frame_count, 2);
        assert_eq!(analysis.series.len(), 4);
        assert_eq!(analysis.frame_statistics.unwrap().p95_ms, Some(20.0));
        assert!(analysis.findings.iter().any(|f| f.category == "thermal"));
    }
    #[test]
    fn mangohud_keeps_nanoseconds_and_never_claims_a_full_frame_population() {
        let (_temp, path) = run(
            "metadata,value\nfps,frametime,cpu_load,gpu_load,cpu_temp,gpu_temp,gpu_core_clock,ram_used,elapsed\n100,10,35,88,65,70,1200,4,1000000000\n50,20,45,90,66,71,1100,4.1,1100000000\n",
        );
        let analysis = crate::analysis::analyze(&path, &Default::default()).unwrap();
        assert_eq!(analysis.frame_count, 0);
        assert!(analysis.frame_statistics.is_none());
        assert_eq!(analysis.series[0].points[0].timestamp_ms, 1000.0);
        assert!(analysis.series[0].statistics.p99_ms.is_none());
        assert_eq!(analysis.timeline[0].metrics["cpu_pct"], 35.0);
    }
    #[test]
    fn malformed_rows_regressing_clocks_and_space_failure_leave_no_archive_or_temporary() {
        for csv in [
            "ProcessID,TimeInSeconds,MsBetweenPresents\n1,1,10\n1,0.9,10\n",
            "ProcessID,CPUStartTime,FrameTime\n1,0,NaN\n",
            "ProcessID,CPUStartTime,FrameTime\n1,0,10,extra\n",
        ] {
            let temp = tempfile::tempdir().unwrap();
            let source = temp.path().join("bad.csv");
            fs::write(&source, csv).unwrap();
            let root = temp.path().join("library");
            assert!(import(&source, &root, 0).is_err());
            assert_eq!(fs::read_dir(root.join("protected")).unwrap().count(), 0);
            assert_eq!(fs::read_to_string(source).unwrap(), csv);
        }
        let temp = tempfile::tempdir().unwrap();
        let source = temp.path().join("good.csv");
        fs::write(&source, "fps,frametime,elapsed\n100,10,0\n").unwrap();
        let root = temp.path().join("library");
        assert!(import(&source, &root, u64::MAX).is_err());
        assert_eq!(fs::read_dir(root.join("protected")).unwrap().count(), 0);
    }
    #[test]
    fn presentmon_v2_rejects_qpc_ticks_without_qpc_frequency_and_leaves_no_archive() {
        for csv in [
            "ProcessID,CPUStartTime,CPUFrameTime\n1,10000000,16.6\n1,10166000,16.6\n",
            "ProcessID,CPUStartTime,CPUFrameTime\n1,100000000000,16.6\n1,100000166000,16.6\n",
        ] {
            let temp = tempfile::tempdir().unwrap();
            let source = temp.path().join("pm2_qpc.csv");
            fs::write(&source, csv).unwrap();
            let root = temp.path().join("library");
            let err = import(&source, &root, 0).unwrap_err();
            assert!(
                err.to_string().contains("QPCFrequency") || err.to_string().contains("clock basis"),
                "unexpected error: {err}"
            );
            assert_eq!(fs::read_dir(root.join("protected")).unwrap().count(), 0);
        }
    }
    #[test]
    fn presentmon_v2_with_qpc_frequency_converts_ticks_to_relative_ms() {
        let temp = tempfile::tempdir().unwrap();
        let source = temp.path().join("pm2_qpc_freq.csv");
        fs::write(
            &source,
            "ProcessID,CPUStartTime,CPUFrameTime,QPCFrequency\n\
             1,100000000,10.0,10000000\n\
             1,100100000,10.0,10000000\n\
             1,100200000,20.0,10000000\n",
        )
        .unwrap();
        let root = temp.path().join("library");
        let output = import(&source, &root, 0).unwrap();
        let mut timestamps = Vec::new();
        crate::report::read_records(&output, |record| {
            if let Record::Sample(sample) = record {
                timestamps.push(sample.elapsed_ms);
            }
        })
        .unwrap();
        assert_eq!(timestamps, vec![0, 10, 20]);
        let analysis = crate::analysis::analyze(&output, &Default::default()).unwrap();
        assert_eq!(analysis.frame_count, 3);
        let stats = analysis.frame_statistics.unwrap();
        assert!(stats.p95_ms.is_some());
        assert!(stats.low_1pct_fps.is_some());
    }
    #[test]
    fn mangohud_per_frame_log_is_detected_as_per_frame_population() {
        let temp = tempfile::tempdir().unwrap();
        let source = temp.path().join("mangohud_per_frame.csv");
        fs::write(
            &source,
            "fps,frametime,elapsed\n\
             60,16.6,0\n\
             60,16.6,16600000\n\
             50,20.0,36600000\n\
             62,16.0,52600000\n",
        )
        .unwrap();
        let root = temp.path().join("library");
        let output = import(&source, &root, 0).unwrap();
        let analysis = crate::analysis::analyze(&output, &Default::default()).unwrap();
        assert_eq!(analysis.frame_count, 4);
        let stats = analysis.frame_statistics.unwrap();
        assert!(stats.p50_ms.is_some());
        assert!(stats.p95_ms.is_some());
        assert!(stats.p99_ms.is_some());
        assert!(stats.low_1pct_fps.is_some());
    }
}
