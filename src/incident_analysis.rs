//! Single-incident analysis and privacy-safe summary formatting.
use crate::{
    assessment,
    config::Config,
    i18n::Text,
    model::{Incident, RECORD_SCHEMA_VERSION, Record, Sample},
};
use anyhow::Result;
use chrono::{DateTime, Utc};
use std::{
    collections::{BTreeMap, BTreeSet},
    path::Path,
};

pub const SHARE_SUMMARY_MAX_CHARS: usize = 1950;
const PROJECT_URL: &str = "https://github.com/flochiii/stutter-watch";

#[derive(Clone, Debug, Default)]
pub struct IncidentPeaks {
    pub cpu_pct: Option<f64>,
    pub ram_pct: Option<f64>,
    pub disk_latency_ms: Option<f64>,
    pub present_ms: Option<f64>,
    pub ui_ms: Option<f64>,
    pub dpc_pct: Option<f64>,
    pub isr_pct: Option<f64>,
    pub gpu_pct: Option<f64>,
    pub fps_min: Option<f64>,
}

#[derive(Clone, Debug, Default)]
pub struct DriverCulprit {
    pub name: String,
    pub unresolved: bool,
    pub max_ms: f64,
    pub count: usize,
}

#[derive(Clone, Debug, Default)]
pub struct ProcessCulprit {
    pub name: String,
    pub kind: ProcessCulpritKind,
    pub peak: f64,
    pub hits: usize,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ProcessCulpritKind {
    #[default]
    Cpu,
    Io,
    Gpu,
}

#[derive(Clone, Debug, Default)]
pub struct IncidentInsight {
    pub header: Option<Incident>,
    pub flags: u16,
    pub trigger_reasons: Vec<String>,
    pub drivers: Vec<DriverCulprit>,
    pub processes: Vec<ProcessCulprit>,
    pub correlations: Vec<&'static str>,
    pub foreground_programs: Vec<String>,
    pub peaks: IncidentPeaks,
    pub start_ms: u64,
    pub end_ms: u64,
    pub samples: usize,
    pub external_log: bool,
    pub malformed_records: usize,
    pub truncated: bool,
    pub source_loss_unknown: bool,
    pub source_loss_observed: bool,
    pub partial_sources: bool,
}

#[derive(Default)]
struct WindowSignals {
    drivers: BTreeMap<(String, bool), (f64, usize)>,
    cpu: BTreeMap<String, (f64, usize)>,
    io: BTreeMap<String, (f64, usize)>,
    gpu: BTreeMap<String, (f64, usize)>,
    correlations: BTreeSet<&'static str>,
    foregrounds: BTreeSet<String>,
}

impl WindowSignals {
    fn is_empty(&self) -> bool {
        self.drivers.is_empty()
            && self.cpu.is_empty()
            && self.io.is_empty()
            && self.gpu.is_empty()
            && self.correlations.is_empty()
    }
}

/// Analyzes a single incident archive or JSONL capture file.
pub fn analyze_incident(path: &Path, config: &Config) -> Result<IncidentInsight> {
    let mut records = Vec::new();
    let stats = crate::analysis::read_records_tolerant(path, |record| records.push(record))?;
    let mut insight = analyze_records(&records, config);
    insight.malformed_records = stats.corrupt_lines;
    insight.truncated = stats.truncated;
    Ok(insight)
}

/// Analyzes decoded records from a single incident capture.
pub fn analyze_records(records: &[Record], config: &Config) -> IncidentInsight {
    let mut header: Option<Incident> = None;
    let mut samples: Vec<&Sample> = Vec::new();
    let mut flags: u16 = 0;
    let mut peaks = IncidentPeaks::default();
    let mut start_ms = u64::MAX;
    let mut end_ms = 0u64;
    let mut external_log = false;
    let mut source_loss_unknown = !matches!(records.first(), Some(Record::Format { schema_version, .. }) if *schema_version == RECORD_SCHEMA_VERSION);
    let mut source_loss_observed = false;
    let mut partial_sources = false;

    for record in records {
        match record {
            Record::Format { schema_version, .. } => {
                source_loss_unknown |= *schema_version != RECORD_SCHEMA_VERSION;
            }
            Record::Incident(h) => header = Some(h.clone()),
            Record::Event { name, detail, .. } if name == "android_trace_derivation" => {
                source_loss_unknown |= detail.split(';').any(|field| field == "loss=unknown");
                partial_sources |= detail.split(';').any(|field| field == "complete=false");
            }
            Record::ExternalLog { .. } => external_log = true,
            Record::ExternalFrame {
                elapsed_ns,
                fps,
                frametime_ms,
            } => {
                external_log = true;
                let ts = elapsed_ns / 1_000_000;
                start_ms = start_ms.min(ts);
                end_ms = end_ms.max(ts);
                update_max(&mut peaks.present_ms, Some(*frametime_ms));
                update_min(&mut peaks.fps_min, Some(*fps));
                if *frametime_ms > config.frame_ms {
                    flags |= assessment::PRESENT;
                }
            }
            Record::Sample(sample) => {
                source_loss_observed |= sample.frames.events_lost > 0
                    || sample
                        .frames
                        .observations
                        .iter()
                        .any(|frame| frame.lost_events > 0)
                    || sample.dpc.events_lost > 0
                    || sample.dpc.discarded_events > 0
                    || sample
                        .diagnostics
                        .as_ref()
                        .is_some_and(|diagnostics| diagnostics.hard_faults.lost_events > 0);
                partial_sources |= sample.source_status.values().any(|source| source.partial);
                samples.push(sample);
                start_ms = start_ms.min(sample.ts_ms);
                end_ms = end_ms.max(sample.ts_ms);
                flags |= assessment::signals(config, sample);
                collect_peaks(&mut peaks, sample);
            }
            _ => {}
        }
    }

    if let Some(h) = &header {
        for trigger in &h.triggers {
            flags |= assessment::reason_flag(&trigger.reason);
        }
        if h.start_ms > 0 {
            start_ms = start_ms.min(h.start_ms);
        }
        if h.end_ms > 0 {
            end_ms = end_ms.max(h.end_ms);
        }
    }
    if start_ms == u64::MAX {
        start_ms = 0;
    }

    let trigger_reasons = header
        .as_ref()
        .map(|h| {
            h.triggers
                .iter()
                .map(|t| t.reason.clone())
                .collect::<BTreeSet<_>>()
                .into_iter()
                .collect::<Vec<_>>()
        })
        .unwrap_or_default();

    let mut chosen = WindowSignals::default();
    if let Some(h) = &header {
        let auto_triggers: Vec<u64> = h
            .triggers
            .iter()
            .filter(|t| !matches!(t.reason.as_str(), "manual_mark" | "self_test" | "shutdown"))
            .map(|t| t.ts_ms)
            .collect();
        if !auto_triggers.is_empty() {
            chosen = scan_samples(
                samples
                    .iter()
                    .copied()
                    .filter(|s| auto_triggers.iter().any(|ts| ts.abs_diff(s.ts_ms) <= 1500)),
                config,
            );
        }
    }
    if chosen.is_empty() {
        let flagged = scan_samples(
            samples
                .iter()
                .copied()
                .filter(|s| assessment::signals(config, s) != 0),
            config,
        );
        if !flagged.is_empty() {
            chosen = flagged;
        } else {
            chosen = scan_samples(samples.iter().copied(), config);
        }
    }
    if chosen.foregrounds.is_empty()
        && let Some(h) = &header
    {
        for t in &h.triggers {
            if let Some(program) = sanitize_program(&t.foreground.program) {
                chosen.foregrounds.insert(program);
            }
        }
    }

    let mut drivers: Vec<DriverCulprit> = chosen
        .drivers
        .into_iter()
        .map(|((name, unresolved), (max_ms, count))| DriverCulprit {
            name,
            unresolved,
            max_ms,
            count,
        })
        .collect();
    drivers.sort_by(|a, b| {
        b.max_ms
            .total_cmp(&a.max_ms)
            .then_with(|| b.count.cmp(&a.count))
            .then_with(|| a.name.cmp(&b.name))
    });

    let mut processes: Vec<ProcessCulprit> = Vec::new();
    for (name, (peak, hits)) in chosen.io {
        processes.push(ProcessCulprit {
            name,
            kind: ProcessCulpritKind::Io,
            peak,
            hits,
        });
    }
    for (name, (peak, hits)) in chosen.gpu {
        processes.push(ProcessCulprit {
            name,
            kind: ProcessCulpritKind::Gpu,
            peak,
            hits,
        });
    }
    for (name, (peak, hits)) in chosen.cpu {
        processes.push(ProcessCulprit {
            name,
            kind: ProcessCulpritKind::Cpu,
            peak,
            hits,
        });
    }
    processes.sort_by(|a, b| {
        culprit_rank(b)
            .total_cmp(&culprit_rank(a))
            .then_with(|| b.hits.cmp(&a.hits))
            .then_with(|| a.name.cmp(&b.name))
    });

    IncidentInsight {
        header,
        flags,
        trigger_reasons,
        drivers,
        processes,
        correlations: chosen.correlations.into_iter().collect(),
        foreground_programs: chosen.foregrounds.into_iter().collect(),
        peaks,
        start_ms,
        end_ms,
        samples: samples.len(),
        external_log,
        malformed_records: 0,
        truncated: false,
        source_loss_unknown: source_loss_unknown || external_log,
        source_loss_observed,
        partial_sources,
    }
}

fn culprit_rank(p: &ProcessCulprit) -> f64 {
    match p.kind {
        ProcessCulpritKind::Io => 200.0 + p.peak,
        ProcessCulpritKind::Gpu => 100.0 + p.peak,
        ProcessCulpritKind::Cpu => p.peak,
    }
}

fn is_self_process(name: &str) -> bool {
    let lower = name.trim().to_ascii_lowercase();
    let stem = lower.strip_suffix(".exe").unwrap_or(&lower);
    stem == "stutter-watch" || stem == "stutter_watch"
}

fn scan_samples<'a>(samples: impl Iterator<Item = &'a Sample>, config: &Config) -> WindowSignals {
    let mut out = WindowSignals::default();
    for sample in samples {
        for spike in &sample.dpc.spikes {
            if spike.duration_ms > config.driver_spike_ms
                && sample.ts_ms.abs_diff(spike.ts_ms) <= 3_000
            {
                let (name, unresolved) = match &spike.module {
                    Some(module) => (strip_path(module), false),
                    None => (spike.routine.clone(), true),
                };
                if !name.is_empty() {
                    let entry = out.drivers.entry((name, unresolved)).or_insert((0.0, 0));
                    entry.0 = entry.0.max(spike.duration_ms);
                    entry.1 += 1;
                }
            }
        }
        for p in &sample.cpu.top {
            if p.cpu_pct > 2.0
                && let Some(name) = sanitize_program(&p.name)
                && !is_self_process(&name)
            {
                let entry = out.cpu.entry(name).or_insert((0.0, 0));
                entry.0 = entry.0.max(p.cpu_pct);
                entry.1 += 1;
            }
        }
        for p in &sample.disk.top {
            let mb_s = (p.io_read_bytes_sec.unwrap_or(0.0) + p.io_write_bytes_sec.unwrap_or(0.0))
                / 1_048_576.0;
            if mb_s > 1.0
                && let Some(name) = sanitize_program(&p.name)
                && !is_self_process(&name)
            {
                let entry = out.io.entry(name).or_insert((0.0, 0));
                entry.0 = entry.0.max(mb_s);
                entry.1 += 1;
            }
        }
        for adapter in &sample.gpu.adapters {
            for p in &adapter.processes {
                if p.usage_pct > 10.0
                    && let Some(name) = p.name.as_deref().and_then(sanitize_program)
                    && !is_self_process(&name)
                {
                    let entry = out.gpu.entry(name).or_insert((0.0, 0));
                    entry.0 = entry.0.max(p.usage_pct);
                    entry.1 += 1;
                }
            }
        }
        if sample.memory.page_reads_sec.is_some_and(|v| v > 50.0) {
            out.correlations.insert("report_page_reads");
        }
        if sample.disk.devices.iter().any(|d| {
            d.read_latency_ms
                .is_some_and(|v| v > config.disk_latency_ms)
                || d.write_latency_ms
                    .is_some_and(|v| v > config.disk_latency_ms)
                || d.queue.is_some_and(|v| v > config.disk_queue)
        }) {
            out.correlations.insert("report_disk_signal");
        }
        if sample.dpc.time_pct.is_some_and(|v| v > config.dpc_pct)
            || sample.dpc.interrupt_pct.is_some_and(|v| v > config.dpc_pct)
        {
            out.correlations.insert("event_dpc");
        }
        if sample
            .gpu
            .transitions
            .iter()
            .any(|t| t.from == "sleeping" && matches!(t.to.as_str(), "active" | "idle_d0"))
        {
            out.correlations.insert("report_gpu_wake");
        }
        if let Some(android) = &sample.android {
            if android.low_memory == Some(true) {
                out.correlations.insert("event_memory");
            }
            if android.thermal_status.is_some_and(|v| v >= 3) {
                out.correlations.insert("android_thermal");
            }
        }
        if let Some(program) = sanitize_program(&sample.foreground.program) {
            out.foregrounds.insert(program);
        }
    }
    out
}

fn collect_peaks(peaks: &mut IncidentPeaks, sample: &Sample) {
    update_max(&mut peaks.cpu_pct, sample.cpu.usage_pct);
    let ram_pct = (sample.memory.total_bytes > 0)
        .then(|| sample.memory.used_bytes as f64 / sample.memory.total_bytes as f64 * 100.0);
    update_max(&mut peaks.ram_pct, ram_pct);
    for dev in &sample.disk.devices {
        update_max(&mut peaks.disk_latency_ms, dev.read_latency_ms);
        update_max(&mut peaks.disk_latency_ms, dev.write_latency_ms);
    }
    update_max(&mut peaks.present_ms, sample.frames.present_work_ms);
    update_min(&mut peaks.fps_min, sample.frames.fps);
    let ui_ms = sample
        .foreground
        .response_peak_ms
        .map(|v| v as f64)
        .or_else(|| {
            sample
                .foreground
                .responsive
                .map(|_| sample.foreground.unresponsive_ms as f64)
        });
    update_max(&mut peaks.ui_ms, ui_ms);
    update_max(&mut peaks.dpc_pct, sample.dpc.time_pct);
    update_max(&mut peaks.isr_pct, sample.dpc.interrupt_pct);
    for adapter in &sample.gpu.adapters {
        update_max(&mut peaks.gpu_pct, adapter.usage_pct);
    }
    if let Some(android) = &sample.android {
        update_max(&mut peaks.present_ms, android.frame_duration_ms);
        update_min(&mut peaks.fps_min, android.fps);
    }
}

fn update_max(slot: &mut Option<f64>, value: Option<f64>) {
    if let Some(v) = value.filter(|v| v.is_finite()) {
        *slot = Some(slot.map_or(v, |cur| cur.max(v)));
    }
}

fn update_min(slot: &mut Option<f64>, value: Option<f64>) {
    if let Some(v) = value.filter(|v| v.is_finite() && *v > 0.0) {
        *slot = Some(slot.map_or(v, |cur| cur.min(v)));
    }
}

fn strip_path(raw: &str) -> String {
    raw.trim()
        .rsplit(['\\', '/'])
        .next()
        .unwrap_or("")
        .trim()
        .to_owned()
}

fn sanitize_program(raw: &str) -> Option<String> {
    let cleaned = strip_path(raw);
    (!cleaned.is_empty()).then_some(cleaned)
}

fn format_number(value: f64) -> String {
    let text = format!("{value:.1}");
    text.trim_end_matches('0').trim_end_matches('.').to_owned()
}

/// Formats localized peak metrics for display or sharing.
pub fn format_peaks(peaks: &IncidentPeaks, text: &Text) -> String {
    let ms = format!(" {}", text.get("unit_ms"));
    let mut parts = Vec::new();
    for (name, value, unit) in [
        ("CPU", peaks.cpu_pct, "%"),
        ("RAM", peaks.ram_pct, "%"),
        ("I/O", peaks.disk_latency_ms, ms.as_str()),
        ("Present", peaks.present_ms, ms.as_str()),
        ("UI", peaks.ui_ms, ms.as_str()),
        ("DPC", peaks.dpc_pct, "%"),
        ("ISR", peaks.isr_pct, "%"),
        ("GPU", peaks.gpu_pct, "%"),
        ("FPS min", peaks.fps_min, ""),
    ] {
        if let Some(val) = value {
            parts.push(format!("{name}: {}{unit}", format_number(val)));
        }
    }
    parts.join(" · ")
}

/// Formats the localized event list (up to `limit` items, plus `+N` overflow).
pub fn format_events(insight: &IncidentInsight, text: &Text, limit: usize) -> String {
    let items: Vec<&str> = insight
        .trigger_reasons
        .iter()
        .map(|r| text.get(assessment::reason_key(r)))
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect();
    if items.is_empty() {
        return "—".into();
    }
    let shown: Vec<&str> = items.iter().copied().take(limit).collect();
    if items.len() > limit {
        format!("{} +{}", shown.join(", "), items.len() - limit)
    } else {
        shown.join(", ")
    }
}

/// Formats top coinciding drivers, processes, and signals without exposing window titles or paths.
pub fn format_suspects(insight: &IncidentInsight, text: &Text, max_items: usize) -> Vec<String> {
    let mut items = Vec::new();
    for driver in &insight.drivers {
        if items.len() >= max_items {
            break;
        }
        let label = if driver.unresolved {
            format!("{} {}", text.get("report_unresolved"), driver.name)
        } else {
            driver.name.clone()
        };
        items.push(format!(
            "DPC/ISR: {label} ({} {})",
            format_number(driver.max_ms),
            text.get("unit_ms")
        ));
    }
    for proc in &insight.processes {
        if items.len() >= max_items {
            break;
        }
        let entry = match proc.kind {
            ProcessCulpritKind::Io => format!("I/O: {} ({:.1} MB/s)", proc.name, proc.peak),
            ProcessCulpritKind::Gpu => {
                format!("GPU: {} ({}%)", proc.name, format_number(proc.peak))
            }
            ProcessCulpritKind::Cpu => {
                format!("CPU: {} ({}%)", proc.name, format_number(proc.peak))
            }
        };
        items.push(entry);
    }
    for key in &insight.correlations {
        if items.len() >= max_items {
            break;
        }
        items.push(text.get(key).to_owned());
    }
    items
}

/// Formats the multi-line summary shown above the incident charts on Windows and Linux.
pub fn format_panel_summary(insight: &IncidentInsight, text: &Text, line_ending: &str) -> String {
    let quality = format_quality_warning(insight, text);
    if insight.samples == 0 && !insight.external_log {
        return [quality.as_str(), text.get("incident_hint")]
            .into_iter()
            .filter(|line| !line.is_empty())
            .collect::<Vec<_>>()
            .join(line_ending);
    }
    if insight.external_log {
        return [quality.as_str(), text.get("relative_time")]
            .into_iter()
            .filter(|line| !line.is_empty())
            .collect::<Vec<_>>()
            .join(line_ending);
    }
    let conclusion = text.get(assessment::conclusion_key(insight.flags));
    let events = format_events(insight, text, 3);
    let fg_suffix = if insight.foreground_programs.is_empty() {
        String::new()
    } else {
        format!(
            " · {}: {}",
            text.get("analysis_foreground"),
            insight
                .foreground_programs
                .iter()
                .take(3)
                .cloned()
                .collect::<Vec<_>>()
                .join(", ")
        )
    };
    let suspects = format_suspects(insight, text, 4);
    let suspects_line = if suspects.is_empty() {
        text.get("analysis_no_suspects").to_owned()
    } else {
        suspects.join(" · ")
    };
    let peaks = format_peaks(&insight.peaks, text);
    let summary = format!(
        "{conclusion}{line_ending}{}: {events}{fg_suffix}{line_ending}{}: {suspects_line}{line_ending}{}: {peaks}",
        text.get("analysis_events"),
        text.get("analysis_suspects"),
        text.get("analysis_peaks"),
    );
    if quality.is_empty() {
        summary
    } else {
        format!("{quality}{line_ending}{summary}")
    }
}

fn quality_text(text: &Text, key: &str, fallback: &str) -> String {
    let translated = text.get(key);
    if translated == key {
        fallback.to_owned()
    } else {
        translated.to_owned()
    }
}

fn format_quality_warning(insight: &IncidentInsight, text: &Text) -> String {
    let mut issues = Vec::new();
    if insight.malformed_records > 0 {
        issues.push(
            quality_text(
                text,
                "incident_quality_corrupt",
                "{count} invalid records skipped",
            )
            .replace("{count}", &insight.malformed_records.to_string()),
        );
    }
    for (present, key, fallback) in [
        (
            insight.truncated,
            "incident_quality_truncated",
            "capture stream was truncated",
        ),
        (
            insight
                .header
                .as_ref()
                .is_some_and(|header| !header.complete),
            "incident_quality_incomplete",
            "requested capture window is incomplete",
        ),
        (
            insight.source_loss_observed,
            "incident_quality_loss",
            "source events were lost",
        ),
        (
            insight.source_loss_unknown,
            "incident_quality_loss_unknown",
            "source loss is unknown",
        ),
        (
            insight.partial_sources,
            "incident_quality_partial",
            "one or more data sources are partial",
        ),
    ] {
        if present {
            issues.push(quality_text(text, key, fallback));
        }
    }
    if issues.is_empty() {
        return String::new();
    }
    quality_text(
        text,
        "incident_quality_warning",
        "Capture quality: {issues}. Conclusions describe available evidence only.",
    )
    .replace("{issues}", &issues.join("; "))
}

/// Formats a privacy-safe Markdown summary guaranteed to stay within Discord's 2000-character limit.
pub fn format_share_summary(insight: &IncidentInsight, text: &Text) -> String {
    let timestamp = if insight.start_ms > 0 {
        DateTime::<Utc>::from_timestamp_millis(insight.start_ms as i64)
            .unwrap_or_default()
            .format("%Y-%m-%d %H:%M:%S UTC")
            .to_string()
    } else {
        "UTC".into()
    };
    let protected_tag = if insight.header.as_ref().is_some_and(|h| h.protected) {
        format!(" · {}", text.get("protected"))
    } else {
        String::new()
    };
    let conclusion = text.get(assessment::conclusion_key(insight.flags));
    let events = format_events(insight, text, 5);
    let suspects = format_suspects(insight, text, 5);
    let suspects_text = if suspects.is_empty() {
        text.get("analysis_no_suspects").to_owned()
    } else {
        suspects.join(" · ")
    };
    let peaks = format_peaks(&insight.peaks, text);
    let foreground = if insight.foreground_programs.is_empty() {
        None
    } else {
        Some(
            insight
                .foreground_programs
                .iter()
                .take(3)
                .cloned()
                .collect::<Vec<_>>()
                .join(", "),
        )
    };

    let mut lines = vec![format!(
        "**{} — Incident Summary** ({timestamp}{protected_tag})",
        crate::branding::NAME
    )];
    let quality = format_quality_warning(insight, text);
    if !quality.is_empty() {
        lines.push(format!("- **{quality}**"));
    }
    lines.extend([
        format!("- **{}:** {conclusion}", text.get("analysis_delay")),
        format!("- **{}:** {events}", text.get("analysis_events")),
        format!("- **{}:** {suspects_text}", text.get("analysis_suspects")),
    ]);
    if let Some(fg) = foreground {
        lines.push(format!("- **{}:** {fg}", text.get("analysis_foreground")));
    }
    if !peaks.is_empty() {
        lines.push(format!("- **{}:** {peaks}", text.get("analysis_peaks")));
    }

    let footer = format!(
        "\n\nRecorded with {} — {PROJECT_URL}",
        crate::branding::NAME
    );
    let max_body = SHARE_SUMMARY_MAX_CHARS.saturating_sub(footer.chars().count());
    let mut body = lines.join("\n");
    if body.chars().count() > max_body {
        let keep = max_body.saturating_sub(1);
        body = body.chars().take(keep).collect::<String>() + "…";
    }
    format!("{body}{footer}")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{
        Adapter, Cpu, Disk, DiskDevice, Dpc, DriverSpike, Foreground, Frames, Gpu, GpuProcess,
        Memory, Process, Trigger,
    };

    #[test]
    fn corrupt_incomplete_capture_warns_before_conclusions_in_every_summary() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("incident.swlog");
        let header = Incident {
            complete: false,
            ..Default::default()
        };
        let records = [
            crate::model::format_marker(),
            Record::Incident(header),
            Record::Sample(Box::default()),
        ];
        let mut content = records
            .iter()
            .map(|record| serde_json::to_string(record).unwrap())
            .collect::<Vec<_>>()
            .join("\n");
        content.push_str("\n{broken record\n");
        let mut writer =
            crate::storage::SwlogWriter::new(std::fs::File::create(&path).unwrap(), root.path());
        std::io::Write::write_all(&mut writer, content.as_bytes()).unwrap();
        writer.finish().unwrap();
        let insight = analyze_incident(&path, &Config::default()).unwrap();
        assert_eq!(insight.malformed_records, 1);
        assert!(!insight.source_loss_unknown);
        for summary in [
            format_panel_summary(&insight, &Text::new("en"), "\n"),
            format_share_summary(&insight, &Text::new("en")),
        ] {
            let text = Text::new("en");
            assert!(
                summary.contains(&text.get("incident_quality_corrupt").replace("{count}", "1"))
            );
            assert!(summary.contains(text.get("incident_quality_incomplete")));
            let quality_label = text
                .get("incident_quality_warning")
                .split("{issues}")
                .next()
                .unwrap();
            let evidence_caveat = text
                .get("incident_quality_warning")
                .split("{issues}")
                .nth(1)
                .unwrap();
            assert!(summary.contains(evidence_caveat.trim_start_matches('.').trim()));
            assert!(
                summary.find(quality_label.trim()).unwrap()
                    < summary
                        .find(evidence_caveat.trim_start_matches('.').trim())
                        .unwrap()
            );
        }
    }

    #[test]
    fn legacy_and_imported_loss_stays_unknown_without_fabricating_zero() {
        let legacy = [Record::Sample(Box::default())];
        let insight = analyze_records(&legacy, &Config::default());
        assert!(insight.source_loss_unknown);
        let summary = format_share_summary(&insight, &Text::new("en"));
        assert!(summary.contains(Text::new("en").get("incident_quality_loss_unknown")));
        assert!(!summary.contains("Source loss: 0"));
        let imported = [
            crate::model::format_marker(),
            Record::ExternalFrame {
                elapsed_ns: 1,
                fps: 60.0,
                frametime_ms: 16.7,
            },
        ];
        assert!(analyze_records(&imported, &Config::default()).source_loss_unknown);
        let derived = [
            crate::model::format_marker(),
            Record::Event {
                ts_ms: 0,
                name: "android_trace_derivation".into(),
                detail: "complete=false;loss=unknown".into(),
            },
            Record::Sample(Box::default()),
        ];
        let insight = analyze_records(&derived, &Config::default());
        assert!(insight.source_loss_unknown);
        assert!(insight.partial_sources);
    }

    #[test]
    fn complete_supported_capture_has_no_quality_warning_but_partial_evidence_does() {
        let mut sample = Sample::default();
        let header = Incident {
            complete: true,
            ..Default::default()
        };
        let records = [
            crate::model::format_marker(),
            Record::Incident(header.clone()),
            Record::Sample(Box::new(sample.clone())),
        ];
        let complete = analyze_records(&records, &Config::default());
        assert!(format_quality_warning(&complete, &Text::new("en")).is_empty());
        sample.frames.events_lost = 3;
        sample.source_status.insert(
            "frames".into(),
            crate::model::SourceStatus {
                partial: true,
                ..Default::default()
            },
        );
        let partial = analyze_records(
            &[
                crate::model::format_marker(),
                Record::Incident(header),
                Record::Sample(Box::new(sample)),
            ],
            &Config::default(),
        );
        let warning = format_quality_warning(&partial, &Text::new("en"));
        let text = Text::new("en");
        assert!(warning.contains(text.get("incident_quality_loss")));
        assert!(warning.contains(text.get("incident_quality_partial")));
        let truncated = IncidentInsight {
            truncated: true,
            ..partial
        };
        assert!(
            format_quality_warning(&truncated, &Text::new("en"))
                .contains(text.get("incident_quality_truncated"))
        );
    }

    #[test]
    fn desktop_fps_minimum_uses_recorded_sample_values() {
        let records = [Some(60.0), None, Some(24.5), Some(90.0), Some(0.0)]
            .into_iter()
            .enumerate()
            .map(|(index, fps)| {
                Record::Sample(Box::new(Sample {
                    ts_ms: index as u64 * 500,
                    frames: Frames {
                        fps,
                        ..Default::default()
                    },
                    ..Default::default()
                }))
            })
            .collect::<Vec<_>>();

        let insight = analyze_records(&records, &Config::default());
        assert_eq!(insight.peaks.fps_min, Some(24.5));
        let text = Text::new("en");
        assert!(format_panel_summary(&insight, &text, "\n").contains("FPS min: 24.5"));
        assert!(format_share_summary(&insight, &text).contains("FPS min: 24.5"));
    }

    #[test]
    fn analyzes_suspects_without_leaking_window_titles_or_paths() {
        let mut s = Sample {
            ts_ms: 10_000,
            interval_ms: 500,
            interactive: Some(true),
            cpu: Cpu {
                usage_pct: Some(78.5),
                top: vec![Process {
                    name: "C:\\Games\\Shooter\\game.exe".into(),
                    cpu_pct: 61.2,
                    ..Default::default()
                }],
                ..Default::default()
            },
            memory: Memory {
                total_bytes: 16_000_000_000,
                used_bytes: 10_000_000_000,
                available_bytes: 6_000_000_000,
                page_reads_sec: Some(120.0),
                ..Default::default()
            },
            disk: Disk {
                devices: vec![DiskDevice {
                    name: "C:".into(),
                    read_latency_ms: Some(88.4),
                    ..Default::default()
                }],
                top: vec![Process {
                    name: "shader_worker.exe".into(),
                    io_read_bytes_sec: Some(42.0 * 1_048_576.0),
                    ..Default::default()
                }],
            },
            foreground: Foreground {
                title: "PRIVATE_DOCUMENT_SECRET_TITLE".into(),
                program: "C:\\Games\\Shooter\\game.exe".into(),
                ..Default::default()
            },
            frames: Frames {
                present_work_ms: Some(145.0),
                ..Default::default()
            },
            dpc: Dpc {
                time_pct: Some(18.5),
                spikes: vec![DriverSpike {
                    ts_ms: 10_000,
                    kind: "DPC".into(),
                    duration_ms: 14.2,
                    routine: "0xffff".into(),
                    module: Some("\\SystemRoot\\System32\\DriverStore\\nvlddmkm.sys".into()),
                    ..Default::default()
                }],
                ..Default::default()
            },
            gpu: Gpu {
                adapters: vec![Adapter {
                    name: "RTX".into(),
                    processes: vec![GpuProcess {
                        pid: 1,
                        name: Some("game.exe".into()),
                        engine: "3D".into(),
                        usage_pct: 84.0,
                        ..Default::default()
                    }],
                    ..Default::default()
                }],
                ..Default::default()
            },
            ..Default::default()
        };
        s.gpu.transitions.clear();

        let header = Incident {
            id: "inc-1".into(),
            start_ms: 9_000,
            end_ms: 15_000,
            complete: true,
            protected: true,
            triggers: vec![Trigger {
                ts_ms: 10_000,
                reason: "present_block".into(),
                foreground: s.foreground.clone(),
            }],
            ..Default::default()
        };

        let records = [Record::Incident(header), Record::Sample(Box::new(s))];
        let insight = analyze_records(&records, &Config::default());
        let text = Text::new("en");
        let panel = format_panel_summary(&insight, &text, "\n");
        let share = format_share_summary(&insight, &text);

        assert!(panel.contains("nvlddmkm.sys (14.2 ms)"));
        assert!(panel.contains("shader_worker.exe"));
        assert!(!panel.contains("PRIVATE_DOCUMENT_SECRET_TITLE"));
        assert!(!panel.contains("SystemRoot"));
        assert!(!share.contains("PRIVATE_DOCUMENT_SECRET_TITLE"));
        assert!(!share.contains("C:\\Games"));
        assert!(share.contains("game.exe"));
        assert!(share.contains(PROJECT_URL));
        assert!(share.chars().count() <= SHARE_SUMMARY_MAX_CHARS);
    }

    #[test]
    fn share_summary_stays_within_discord_limit_even_with_long_names() {
        let long_name = "very_long_process_name_".repeat(30) + ".exe";
        let sample = Sample {
            ts_ms: 5_000,
            interval_ms: 500,
            interactive: Some(true),
            cpu: Cpu {
                usage_pct: Some(98.0),
                top: (0..8)
                    .map(|i| Process {
                        name: format!("{i}_{long_name}"),
                        cpu_pct: 12.0,
                        ..Default::default()
                    })
                    .collect(),
                ..Default::default()
            },
            frames: Frames {
                present_work_ms: Some(250.0),
                ..Default::default()
            },
            ..Default::default()
        };
        let records = [Record::Sample(Box::new(sample))];
        let insight = analyze_records(&records, &Config::default());
        let share = format_share_summary(&insight, &Text::new("en"));
        assert!(share.chars().count() <= SHARE_SUMMARY_MAX_CHARS);
        assert!(share.ends_with(PROJECT_URL));
    }

    #[test]
    fn manual_mark_captures_earlier_flagged_sample_in_prebuffer() {
        let early_stutter = Sample {
            ts_ms: 5_000,
            interval_ms: 500,
            interactive: Some(true),
            frames: Frames {
                present_work_ms: Some(180.0),
                ..Default::default()
            },
            dpc: Dpc {
                spikes: vec![DriverSpike {
                    ts_ms: 5_000,
                    kind: "DPC".into(),
                    duration_ms: 9.5,
                    routine: "0x1".into(),
                    module: Some("ndis.sys".into()),
                    ..Default::default()
                }],
                ..Default::default()
            },
            ..Default::default()
        };
        let mark_sample = Sample {
            ts_ms: 12_000,
            interval_ms: 500,
            interactive: Some(true),
            ..Default::default()
        };
        let header = Incident {
            id: "manual".into(),
            start_ms: 1_000,
            end_ms: 22_000,
            complete: true,
            protected: true,
            triggers: vec![Trigger {
                ts_ms: 12_000,
                reason: "manual_mark".into(),
                foreground: Foreground::default(),
            }],
            ..Default::default()
        };
        let records = [
            Record::Incident(header),
            Record::Sample(Box::new(early_stutter)),
            Record::Sample(Box::new(mark_sample)),
        ];
        let insight = analyze_records(&records, &Config::default());
        assert_eq!(insight.drivers.len(), 1);
        assert_eq!(insight.drivers[0].name, "ndis.sys");
    }
}
