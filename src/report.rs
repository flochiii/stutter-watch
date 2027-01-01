use crate::{
    config::Config,
    model::*,
    storage::{managed_files, segments_for_range},
};
use anyhow::{Context, Result, ensure};
use chrono::{DateTime, NaiveDate, NaiveDateTime, Utc};
use std::{
    collections::{BTreeMap, HashSet},
    fs,
    path::{Path, PathBuf},
};

#[derive(Default)]
struct Analysis {
    incidents: usize,
    manual: usize,
    tests: usize,
    incomplete: usize,
    malformed: usize,
    samples: usize,
    reasons: BTreeMap<String, usize>,
    suspects: BTreeMap<String, usize>,
    correlations: BTreeMap<&'static str, usize>,
    drivers: BTreeMap<String, usize>,
    boot: BTreeMap<(u32, u64), BootProcess>,
    timeline: Vec<(u64, String)>,
    warnings: HashSet<String>,
    wakes: HashSet<(u64, String)>,
    stable: Option<u64>,
    seen_manual: HashSet<u64>,
}

pub fn generate(config: &Config, hours: u64, output: Option<&Path>) -> Result<PathBuf> {
    ensure!((1..=24 * 365).contains(&hours), "hours must be 1..8760");
    let end = now_ms();
    let start = end.saturating_sub(hours * 3_600_000);
    generate_range(config, start, end, output)
}

pub fn generate_range(
    config: &Config,
    start_ms: u64,
    end_ms: u64,
    output: Option<&Path>,
) -> Result<PathBuf> {
    ensure!(
        start_ms <= end_ms,
        "start_ms ({start_ms}) must be <= end_ms ({end_ms})"
    );
    let mut analysis = Analysis::default();
    for path in segments_for_range(&config.logs_dir, start_ms, end_ms)? {
        analyze_file(&path, start_ms, end_ms, config, &mut analysis)?;
    }
    let path = output.map(Path::to_path_buf).unwrap_or_else(|| {
        config
            .logs_dir
            .join(format!("report_{}.md", time(end_ms, "%Y-%m-%d")))
    });
    if let Some(parent) = path.parent().filter(|p| !p.as_os_str().is_empty()) {
        fs::create_dir_all(parent)?;
    }
    fs::write(&path, render(&analysis, start_ms, end_ms, &config.language))?;
    Ok(path)
}

pub fn parse_timestamp_ms(value: &str) -> Result<u64> {
    let trimmed = value.trim();
    if let Ok(ms) = trimmed.parse::<u64>() {
        return Ok(ms);
    }
    if let Ok(dt) = DateTime::parse_from_rfc3339(trimmed) {
        let ms = dt.timestamp_millis();
        ensure!(ms >= 0, "Timestamp '{value}' is before Unix epoch");
        return Ok(ms as u64);
    }
    for fmt in [
        "%Y-%m-%dT%H:%M:%S%.f",
        "%Y-%m-%dT%H:%M:%S",
        "%Y-%m-%d %H:%M:%S%.f",
        "%Y-%m-%d %H:%M:%S",
    ] {
        if let Ok(ndt) = NaiveDateTime::parse_from_str(trimmed, fmt) {
            let ms = ndt.and_utc().timestamp_millis();
            ensure!(ms >= 0, "Timestamp '{value}' is before Unix epoch");
            return Ok(ms as u64);
        }
    }
    if let Ok(date) = NaiveDate::parse_from_str(trimmed, "%Y-%m-%d")
        && let Some(ndt) = date.and_hms_opt(0, 0, 0)
    {
        let ms = ndt.and_utc().timestamp_millis();
        ensure!(ms >= 0, "Timestamp '{value}' is before Unix epoch");
        return Ok(ms as u64);
    }
    anyhow::bail!(
        "Invalid timestamp '{value}': expected Unix epoch milliseconds or RFC3339/ISO-8601 UTC date-time"
    )
}

pub fn resolve_report_window(
    hours: u64,
    since: Option<&str>,
    until: Option<&str>,
) -> Result<(u64, u64)> {
    if since.is_none() && until.is_none() {
        ensure!((1..=24 * 365).contains(&hours), "hours must be 1..8760");
        let end = now_ms();
        let start = end.saturating_sub(hours * 3_600_000);
        return Ok((start, end));
    }
    let end = match until {
        Some(raw) => parse_timestamp_ms(raw)?,
        None => now_ms(),
    };
    let start = match since {
        Some(raw) => parse_timestamp_ms(raw)?,
        None => {
            ensure!((1..=24 * 365).contains(&hours), "hours must be 1..8760");
            end.saturating_sub(hours * 3_600_000)
        }
    };
    ensure!(
        start <= end,
        "Invalid range: --since ({start}) must be <= --until ({end})"
    );
    Ok((start, end))
}
pub fn runtime_status(config: &Config) -> Result<serde_json::Value> {
    let mut files = managed_files(&config.logs_dir)?;
    files.retain(|(p, _, _)| {
        p.parent() == Some(config.logs_dir.as_path()) && p.extension().is_some_and(|e| e == "swlog")
    });
    files.sort_by_key(|(_, m, _)| std::cmp::Reverse(*m));
    let mut samples = 0;
    let mut latest: Option<Box<Sample>> = None;
    let mut elevated = None;
    let mut newest_session = 0;
    let mut malformed = 0;
    for (path, _, _) in files.into_iter().take(8) {
        malformed += read_records(&path, |record| match record {
            Record::Sample(sample) => {
                samples += 1;
                if latest.as_ref().is_none_or(|old| sample.ts_ms > old.ts_ms) {
                    latest = Some(sample);
                }
            }
            Record::Session {
                ts_ms,
                elevated: admin,
                ..
            } if ts_ms >= newest_session => {
                newest_session = ts_ms;
                elevated = Some(admin);
            }
            _ => {}
        })?;
    }
    Ok(
        serde_json::json!({"ram_total_bytes":latest.as_ref().map(|s|s.memory.total_bytes),"ram_used_bytes":latest.as_ref().map(|s|s.memory.used_bytes),"recent_samples":samples,"newest_sample_ms":latest.as_ref().map(|s|s.ts_ms),"elevated":elevated,"malformed_records":malformed,"frame_etw":latest.as_ref().map(|s|&s.frames.status),"kernel_etw":latest.as_ref().map(|s|&s.dpc.kernel_status),"nvml":latest.as_ref().map(|s|&s.gpu.nvml_status)}),
    )
}

/// Return up to `limit` most recent recorded incidents from disk (`incidents/` and `protected/`).
pub fn recent_incidents(config: &Config, limit: usize) -> Result<Vec<serde_json::Value>> {
    let mut files = managed_files(&config.logs_dir)?;
    files.retain(|(p, _, _)| {
        p.extension().is_some_and(|e| e == "swlog")
            && p.parent()
                .and_then(|d| d.file_name())
                .is_some_and(|n| n == "incidents" || n == "protected")
    });
    files.sort_by_key(|(_, m, _)| std::cmp::Reverse(*m));
    let mut out = Vec::new();
    for (path, _, _) in files.into_iter().take(limit) {
        let mut header: Option<Incident> = None;
        let _ = read_records(&path, |record| {
            if header.is_none()
                && let Record::Incident(inc) = record
            {
                header = Some(inc);
            }
        });
        if let Some(inc) = header {
            let triggers: Vec<String> = inc.triggers.iter().map(|t| t.reason.clone()).collect();
            let ts_ms = inc
                .triggers
                .first()
                .map(|t| t.ts_ms)
                .unwrap_or(inc.start_ms);
            out.push(serde_json::json!({
                "id": inc.id,
                "ts_ms": ts_ms,
                "start_ms": inc.start_ms,
                "end_ms": inc.end_ms,
                "complete": inc.complete,
                "protected": inc.protected,
                "triggers": triggers,
            }));
        }
    }
    Ok(out)
}

/// Return a bounded recent telemetry time series for the last `minutes`.
pub fn recent_series(config: &Config, minutes: u64) -> Result<serde_json::Value> {
    let end = now_ms();
    let start = end.saturating_sub(minutes.saturating_mul(60_000));
    let mut raw = Vec::new();
    let mut files = managed_files(&config.logs_dir)?;
    files.retain(|(p, _, _)| {
        p.parent() == Some(config.logs_dir.as_path()) && p.extension().is_some_and(|e| e == "swlog")
    });
    files.sort_by_key(|(_, m, _)| std::cmp::Reverse(*m));
    for (path, _, _) in files.into_iter().take(48) {
        let _ = read_records(&path, |record| {
            if let Record::Sample(s) = record
                && s.ts_ms >= start
                && s.ts_ms <= end
            {
                let ram_pct = if s.memory.total_bytes > 0 {
                    Some(
                        (s.memory.used_bytes as f64 * 100.0 / s.memory.total_bytes as f64 * 10.0)
                            .round()
                            / 10.0,
                    )
                } else {
                    None
                };
                let disk_latency_ms = s
                    .disk
                    .devices
                    .iter()
                    .filter_map(|d| match (d.read_latency_ms, d.write_latency_ms) {
                        (Some(r), Some(w)) => Some(r.max(w)),
                        (Some(r), None) => Some(r),
                        (None, Some(w)) => Some(w),
                        (None, None) => None,
                    })
                    .reduce(f64::max);
                let disk_queue = s
                    .disk
                    .devices
                    .iter()
                    .filter_map(|d| d.queue)
                    .reduce(f64::max);
                let gpu_pct = s
                    .gpu
                    .adapters
                    .iter()
                    .filter_map(|a| a.usage_pct)
                    .reduce(f64::max);
                raw.push(serde_json::json!({
                    "ts_ms": s.ts_ms,
                    "cpu_pct": s.cpu.usage_pct,
                    "ram_pct": ram_pct,
                    "gpu_pct": gpu_pct,
                    "disk_latency_ms": disk_latency_ms,
                    "disk_queue": disk_queue,
                    "dpc_pct": s.dpc.time_pct,
                    "frame_ms": s.frames.max_frame_time_ms.or(s.frames.frame_time_ms),
                }));
            }
        });
    }
    raw.sort_by_key(|p| p.get("ts_ms").and_then(|v| v.as_u64()).unwrap_or(0));
    const MAX_POINTS: usize = 120;
    let total = raw.len();
    let points: Vec<serde_json::Value> = if total > MAX_POINTS {
        let step = (total as f64 / MAX_POINTS as f64).ceil() as usize;
        raw.into_iter()
            .step_by(step.max(1))
            .take(MAX_POINTS)
            .collect()
    } else {
        raw
    };
    Ok(serde_json::json!({
        "minutes": minutes,
        "start_ms": start,
        "end_ms": end,
        "sample_count": total,
        "points": points,
    }))
}

/// Generate a structured JSON summary matching `report --hours N`.
pub fn report_summary_json(
    config: &Config,
    hours: u64,
    language: &str,
) -> Result<serde_json::Value> {
    let hours = hours.clamp(1, 24 * 365);
    let end_ms = now_ms();
    let start_ms = end_ms.saturating_sub(hours * 3_600_000);
    let mut analysis = Analysis::default();
    for path in segments_for_range(&config.logs_dir, start_ms, end_ms)? {
        analyze_file(&path, start_ms, end_ms, config, &mut analysis)?;
    }
    let recent: Vec<serde_json::Value> = analysis
        .timeline
        .iter()
        .rev()
        .take(20)
        .map(|(ts, summary)| serde_json::json!({"ts_ms": ts, "summary": summary}))
        .collect();
    let mut warnings: Vec<String> = analysis.warnings.iter().cloned().collect();
    warnings.sort();
    Ok(serde_json::json!({
        "hours": hours,
        "start_ms": start_ms,
        "end_ms": end_ms,
        "language": language,
        "incidents": analysis.incidents,
        "manual": analysis.manual,
        "tests": analysis.tests,
        "incomplete": analysis.incomplete,
        "malformed": analysis.malformed,
        "samples": analysis.samples,
        "reasons": analysis.reasons,
        "suspects": analysis.suspects,
        "correlations": analysis.correlations,
        "recent": recent,
        "warnings": warnings,
        "markdown": render(&analysis, start_ms, end_ms, language),
    }))
}

pub fn read_records(path: &Path, visit: impl FnMut(Record)) -> Result<usize> {
    let stats = crate::analysis::read_records_tolerant(path, visit)?;
    Ok(stats.corrupt_lines)
}

fn analyze_file(
    path: &Path,
    start: u64,
    end: u64,
    config: &Config,
    a: &mut Analysis,
) -> Result<()> {
    let mut header: Option<Incident> = None;
    let mut candidates = HashSet::new();
    let mut correlations = HashSet::new();
    let mut counted = false;
    let malformed = read_records(path, |record| match record {
        Record::Incident(mut incident) => {
            incident
                .triggers
                .retain(|t| t.ts_ms >= start && t.ts_ms <= end);
            if incident.triggers.is_empty() {
                return;
            }
            let auto = incident
                .triggers
                .iter()
                .any(|t| !matches!(t.reason.as_str(), "manual_mark" | "self_test" | "shutdown"));
            a.incidents += usize::from(auto);
            a.incomplete += usize::from(!incident.complete);
            for t in &incident.triggers {
                match t.reason.as_str() {
                    "manual_mark" => {
                        if a.seen_manual.insert(t.ts_ms) {
                            a.manual += 1;
                        }
                    }
                    "self_test" => a.tests += 1,
                    "shutdown" => {}
                    _ => *a.reasons.entry(t.reason.clone()).or_default() += 1,
                }
            }
            let names = incident
                .triggers
                .iter()
                .map(|t| t.reason.as_str())
                .collect::<Vec<_>>()
                .join(", ");
            a.timeline.push((
                incident.triggers[0].ts_ms,
                format!(
                    "{} — {}",
                    names,
                    escape(if config.privacy.window_titles {
                        &incident.triggers[0].foreground.title
                    } else {
                        &incident.triggers[0].foreground.program
                    })
                ),
            ));
            counted = auto || incident.triggers.iter().any(|t| t.reason == "manual_mark");
            header = Some(incident);
        }
        Record::Sample(sample) => {
            if !counted {
                return;
            }
            let Some(h) = &header else {
                return;
            };
            if !h
                .triggers
                .iter()
                .any(|t| t.ts_ms.abs_diff(sample.ts_ms) <= 1000)
            {
                return;
            }
            a.samples += 1;
            for p in &sample.cpu.top {
                if p.cpu_pct > 0.5 {
                    candidates.insert(format!("{} (CPU)", p.name));
                }
            }
            for p in &sample.disk.top {
                if p.io_read_bytes_sec.unwrap_or(0.0) + p.io_write_bytes_sec.unwrap_or(0.0)
                    > 1_048_576.0
                {
                    candidates.insert(format!("{} (I/O)", p.name));
                }
            }
            for adapter in &sample.gpu.adapters {
                for p in &adapter.processes {
                    if p.usage_pct > 10.0 {
                        candidates.insert(format!(
                            "{} ({})",
                            p.name.as_deref().unwrap_or("unknown"),
                            adapter.name
                        ));
                    }
                }
            }
            if sample.memory.page_reads_sec.is_some_and(|v| v > 50.0) {
                correlations.insert("Page Reads >50/s");
            }
            if sample.disk.devices.iter().any(|d| {
                d.read_latency_ms
                    .is_some_and(|v| v > config.disk_latency_ms)
                    || d.write_latency_ms
                        .is_some_and(|v| v > config.disk_latency_ms)
                    || d.queue.is_some_and(|v| v > config.disk_queue)
            }) {
                correlations.insert("Disk latency/queue");
            }
            if sample.dpc.time_pct.is_some_and(|v| v > config.dpc_pct)
                || sample.dpc.interrupt_pct.is_some_and(|v| v > config.dpc_pct)
                || sample.dpc.spikes.iter().any(|s| {
                    s.duration_ms > config.driver_spike_ms
                        && h.triggers.iter().any(|t| t.ts_ms.abs_diff(s.ts_ms) <= 1000)
                })
            {
                correlations.insert("DPC/ISR");
            }
            if sample
                .gpu
                .transitions
                .iter()
                .any(|t| t.from == "sleeping" && matches!(t.to.as_str(), "active" | "idle_d0"))
            {
                correlations.insert("NVIDIA wake transition");
            }
            for spike in sample
                .dpc
                .spikes
                .iter()
                .filter(|s| h.triggers.iter().any(|t| t.ts_ms.abs_diff(s.ts_ms) <= 1000))
            {
                let name = spike
                    .module
                    .clone()
                    .unwrap_or_else(|| format!("unresolved {}", spike.routine))
                    .rsplit('\\')
                    .next()
                    .unwrap_or("")
                    .to_owned();
                *a.drivers.entry(name).or_default() += 1;
            }
        }
        Record::Mark(mark)
            if mark.ts_ms >= start && mark.ts_ms <= end && mark.reason == "manual_mark" =>
        {
            if a.seen_manual.insert(mark.ts_ms) {
                a.manual += 1;
            }
        }
        Record::Summary(summary) if summary.end_ms >= start && summary.start_ms <= end => {
            for warning in &summary.capabilities {
                if !warning.is_empty() {
                    a.warnings.insert(warning.clone());
                }
            }
            if summary.boot.stable_at_ms.is_some() {
                a.stable = summary.boot.stable_at_ms;
            }
            for p in summary.boot.processes {
                let key = (p.pid, p.created_ms);
                let entry = a.boot.entry(key).or_insert_with(|| p.clone());
                entry.peak_cpu_pct = entry.peak_cpu_pct.max(p.peak_cpu_pct);
                entry.peak_io_bytes_sec = entry.peak_io_bytes_sec.max(p.peak_io_bytes_sec);
                entry.first_seen_ms = entry.first_seen_ms.min(p.first_seen_ms);
            }
            for t in summary.gpu_transitions {
                if t.ts_ms >= start
                    && t.ts_ms <= end
                    && t.from == "sleeping"
                    && matches!(t.to.as_str(), "active" | "idle_d0")
                {
                    a.wakes.insert((t.ts_ms, t.adapter));
                }
            }
        }
        Record::Event {
            ts_ms,
            name,
            detail,
        } if ts_ms >= start
            && ts_ms <= end
            && matches!(
                name.as_str(),
                "warning" | "pdh_error" | "cpu_memory_error" | "recording_incomplete"
            ) =>
        {
            a.warnings.insert(format!("{name}: {detail}"));
        }
        Record::Session {
            ts_ms, warnings, ..
        } if ts_ms >= start && ts_ms <= end => {
            a.warnings.extend(warnings);
        }
        _ => {}
    })
    .with_context(|| format!("Read log {}", path.display()))?;
    a.malformed += malformed;
    for name in candidates {
        *a.suspects.entry(name).or_default() += 1;
    }
    for name in correlations {
        *a.correlations.entry(name).or_default() += 1;
    }
    Ok(())
}

fn time(ms: u64, format: &str) -> String {
    DateTime::<Utc>::from_timestamp_millis(ms as i64)
        .unwrap_or_default()
        .format(format)
        .to_string()
}
fn escape(text: &str) -> String {
    text.replace('|', "\\|").replace(['\r', '\n'], " ")
}
fn ranked<K: Ord>(map: &BTreeMap<K, usize>) -> Vec<(&K, &usize)> {
    let mut rows: Vec<_> = map.iter().collect();
    rows.sort_by(|a, b| b.1.cmp(a.1).then_with(|| a.0.cmp(b.0)));
    rows
}

fn render(a: &Analysis, start: u64, end: u64, language: &str) -> String {
    let labels = crate::i18n::Text::new(language);
    let mut out = format!(
        "# {} — {}\n\nUTC: {} → {}\n\n",
        crate::branding::NAME,
        time(end, "%Y-%m-%d"),
        time(start, "%F %T"),
        time(end, "%F %T")
    );
    out.push_str(&labels.format(
        "report_summary",
        &[
            ("auto", a.incidents.to_string()),
            ("manual", a.manual.to_string()),
            ("tests", a.tests.to_string()),
            ("incomplete", a.incomplete.to_string()),
            ("wakes", a.wakes.len().to_string()),
            ("malformed", a.malformed.to_string()),
        ],
    ));
    let measured_delays: usize = ["present_block", "dwm_stall", "ui_hang"]
        .iter()
        .map(|key| a.reasons.get(*key).copied().unwrap_or(0))
        .sum();
    let memory_warnings = a.reasons.get("memory_pressure").copied().unwrap_or(0);
    out.push('\n');
    out.push_str(&labels.format(
        "report_assessment",
        &[
            ("delays", measured_delays.to_string()),
            ("memory", memory_warnings.to_string()),
        ],
    ));
    out.push('\n');
    out.push_str(labels.get("report_triggers"));
    for (name, count) in ranked(&a.reasons) {
        out.push_str(&format!(
            "| {} | {count} |\n",
            escape(labels.get(crate::assessment::reason_key(name)))
        ));
    }
    out.push('\n');
    out.push_str(labels.get("report_processes"));
    for (name, count) in ranked(&a.suspects).into_iter().take(8) {
        out.push_str(&format!("| {} | {count} |\n", escape(name)));
    }
    out.push('\n');
    out.push_str(labels.get("report_correlations"));
    for (name, count) in &a.correlations {
        let name = labels.get(match *name {
            "Page Reads >50/s" => "report_page_reads",
            "Disk latency/queue" => "report_disk_signal",
            "NVIDIA wake transition" => "report_gpu_wake",
            other => other,
        });
        out.push_str(&format!("| {name} | {count} |\n"));
    }
    for (name, count) in ranked(&a.drivers).into_iter().take(5) {
        let name = name
            .strip_prefix("unresolved ")
            .map(|n| format!("{} {n}", labels.get("report_unresolved")))
            .unwrap_or_else(|| name.clone());
        out.push_str(&format!(
            "| DPC/ISR: {} | {count} {} |\n",
            escape(&name),
            labels.get("analysis_events")
        ));
    }
    out.push('\n');
    out.push_str(labels.get("report_boot"));
    let mut boot: Vec<_> = a.boot.values().collect();
    boot.sort_by(|a, b| {
        (b.peak_io_bytes_sec + b.peak_cpu_pct * 1_048_576.0)
            .total_cmp(&(a.peak_io_bytes_sec + a.peak_cpu_pct * 1_048_576.0))
    });
    boot.truncate(10);
    boot.sort_by_key(|p| p.created_ms);
    for p in boot {
        out.push_str(&format!(
            "| {}{} | {} ({}) | {:.2} | {:.2} |\n",
            time(p.created_ms, "%T%.3f"),
            if p.already_running { " *" } else { "" },
            escape(&p.name),
            p.pid,
            p.peak_cpu_pct,
            p.peak_io_bytes_sec / 1_048_576.0
        ));
    }
    out.push_str(&format!("\n\\* {}\n", labels.get("report_boot_note")));
    if let Some(stable) = a.stable {
        out.push_str(&format!(
            "\n{}: {} UTC.\n",
            labels.get("report_stable"),
            time(stable, "%T")
        ));
    }
    out.push('\n');
    out.push_str(labels.get("report_recent"));
    let mut timeline = a.timeline.clone();
    timeline.sort_by_key(|(ts, _)| std::cmp::Reverse(*ts));
    for (ts, label) in timeline.iter().take(8) {
        let (reasons, window) = label.split_once(" — ").unwrap_or((label.as_str(), ""));
        let reasons = reasons
            .split(", ")
            .map(|reason| labels.get(crate::assessment::reason_key(reason)))
            .collect::<Vec<_>>()
            .join(", ");
        out.push_str(&format!(
            "| {} | {} — {} |\n",
            time(*ts, "%T%.3f"),
            escape(&reasons),
            window
        ));
    }
    out.push_str(&format!("\n## {}\n\n", labels.get("report_availability")));
    let warnings: std::collections::BTreeSet<_> =
        a.warnings.iter().map(|w| labels.diagnostic(w)).collect();
    for warning in warnings.iter().take(12) {
        out.push_str(&format!("- {}\n", escape(warning)));
    }
    out.push_str(&format!("\n{}\n", labels.get("report_technical_note")));
    out
}

/// Render a report markdown body into a template flavor (`personal`, `discord`, `support`, `studio`).
pub fn render_template(template: &str, markdown: &str) -> String {
    match template {
        "discord" => {
            let trimmed: String = markdown.lines().take(28).collect::<Vec<_>>().join("\n");
            format!("**Stutter Watch Summary**\n```md\n{trimmed}\n```\n")
        }
        "support" => {
            format!(
                "# Technical Support Report\n\n> Generated locally by Stutter Watch with privacy redaction.\n\n{markdown}\n"
            )
        }
        "studio" => {
            format!(
                "# Developer / Studio Performance Report\n\n> Deterministic local capture; verify methodology before comparing across hardware.\n\n{markdown}\n"
            )
        }
        _ => markdown.to_owned(),
    }
}

/// Render a self-contained single-file interactive HTML report (no external assets or server).
pub fn render_html_report(capture_id: &str, markdown: &str, data: &serde_json::Value) -> String {
    let esc = |s: &str| {
        s.replace('&', "&amp;")
            .replace('<', "&lt;")
            .replace('>', "&gt;")
            .replace('"', "&quot;")
    };
    let verdict_summary = data
        .pointer("/verdict/summary_eli5")
        .and_then(serde_json::Value::as_str)
        .unwrap_or("See detailed metrics below.");
    let json_pretty = serde_json::to_string_pretty(data).unwrap_or_else(|_| "{}".into());
    format!(
        r#"<!doctype html>
<html lang="en">
<head>
<meta charset="utf-8">
<meta name="viewport" content="width=device-width,initial-scale=1">
<title>Stutter Watch Report — {title}</title>
<style>
  :root {{ color-scheme: dark; }}
  body {{ font-family: system-ui, -apple-system, sans-serif; background:#0f1115; color:#e6e8ec; margin:0; padding:24px; line-height:1.5; }}
  .card {{ max-width:960px; margin:0 auto 16px; background:#171a21; border:1px solid #2a2f3a; border-radius:10px; padding:18px 20px; }}
  .verdict {{ border-left:4px solid #f59e0b; }}
  pre {{ background:#0b0d11; padding:12px; border-radius:8px; overflow:auto; max-height:420px; font-size:12px; }}
  button {{ background:#2563eb; color:#fff; border:none; border-radius:6px; padding:6px 12px; cursor:pointer; }}
</style>
</head>
<body>
  <div class="card verdict">
    <h1 style="margin:0 0 8px">Stutter Watch — {title}</h1>
    <p style="margin:0"><strong>Verdict:</strong> {verdict}</p>
  </div>
  <div class="card">
    <h2 style="margin-top:0">Summary</h2>
    <pre>{md}</pre>
  </div>
  <div class="card">
    <h2 style="margin-top:0">Raw JSON Evidence <button onclick="const p=document.getElementById('raw');p.hidden=!p.hidden;">Toggle</button></h2>
    <pre id="raw" hidden>{json}</pre>
  </div>
</body>
</html>
"#,
        title = esc(capture_id),
        verdict = esc(verdict_summary),
        md = esc(markdown),
        json = esc(&json_pretty)
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn reports_use_selected_language_for_sections_and_reasons() {
        let mut analysis = Analysis::default();
        analysis.reasons.insert("manual_mark".into(), 1);
        for language in crate::i18n::LANGUAGES {
            let text = crate::i18n::Text::new(language);
            let output = render(&analysis, 0, 2000, language);
            assert!(output.contains(text.get("event_manual")), "{language}");
            assert!(
                output.contains(text.get("report_availability")),
                "{language}"
            );
            assert!(!output.contains("{auto}") && !output.contains("{memory}"));
        }
        let en = render(&analysis, 0, 2000, "en");
        assert!(en.contains("Automatic assessment"));
        assert!(!en.contains("Автоматична оцінка"));
    }
    #[test]
    fn report_does_not_export_legacy_private_window_titles() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("incident-private.jsonl");
        let record = Record::Incident(Incident {
            id: "privacy".into(),
            triggers: vec![Trigger {
                ts_ms: 1000,
                reason: "manual_mark".into(),
                foreground: Foreground {
                    title: "SECRET chat or document title".into(),
                    program: "editor.exe".into(),
                    ..Default::default()
                },
            }],
            ..Default::default()
        });
        fs::write(&path, serde_json::to_string(&record).unwrap()).unwrap();
        let mut a = Analysis::default();
        analyze_file(&path, 0, 2000, &Config::default(), &mut a).unwrap();
        let output = render(&a, 0, 2000, "en");
        assert!(!output.contains("SECRET"));
        assert!(output.contains("editor.exe"));
    }
    #[test]
    fn continuous_log_bookmark_is_counted_once_with_or_without_incident() {
        let directory = tempfile::tempdir().unwrap();
        let marker = Trigger {
            ts_ms: 1000,
            reason: "manual_mark".into(),
            foreground: Foreground::default(),
        };
        let main = directory.path().join("stutter-main.jsonl");
        fs::write(
            &main,
            serde_json::to_string(&Record::Mark(marker.clone())).unwrap() + "\n",
        )
        .unwrap();
        let incident = directory.path().join("incident-one.jsonl");
        fs::write(
            &incident,
            serde_json::to_string(&Record::Incident(Incident {
                id: "1".into(),
                start_ms: 0,
                end_ms: 1000,
                complete: true,
                triggers: vec![marker],
                ..Default::default()
            }))
            .unwrap()
                + "\n",
        )
        .unwrap();
        for paths in [[&main, &incident], [&incident, &main]] {
            let mut analysis = Analysis::default();
            for path in paths {
                analyze_file(path, 0, 2000, &Config::default(), &mut analysis).unwrap();
            }
            assert_eq!(analysis.manual, 1);
            assert_eq!(analysis.incidents, 0);
            assert_eq!(analysis.malformed, 0);
        }
        let mut analysis = Analysis::default();
        analyze_file(&main, 0, 2000, &Config::default(), &mut analysis).unwrap();
        assert_eq!(analysis.manual, 1);
    }
    #[test]
    fn parser_handles_truncated_unknown_and_blank_lines() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("stutter-test.jsonl");
        fs::write(&path,"\n{\"type\":\"event\",\"ts_ms\":1,\"name\":\"test\",\"detail\":\"ok\"}\n{\"type\":\"future\"}\n{\"type\":").unwrap();
        let mut count = 0;
        assert_eq!(read_records(&path, |_| count += 1).unwrap(), 2);
        assert_eq!(count, 1);
    }
    #[test]
    fn report_filters_trigger_time_counts_manual_and_deduplicates_candidates() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("incident-test.jsonl");
        let foreground = Foreground::default();
        let header = Incident {
            id: "test".into(),
            start_ms: 0,
            end_ms: 20_000,
            complete: true,
            triggers: vec![
                Trigger {
                    ts_ms: 10_000,
                    reason: "manual_mark".into(),
                    foreground: foreground.clone(),
                },
                Trigger {
                    ts_ms: 10_000,
                    reason: "disk_queue".into(),
                    foreground,
                },
            ],
            ..Default::default()
        };
        let mut s = Sample {
            ts_ms: 10_000,
            ..Default::default()
        };
        s.cpu.top.push(Process {
            name: "test.exe".into(),
            cpu_pct: 5.0,
            ..Default::default()
        });
        let rows = [
            Record::Incident(header),
            Record::Sample(Box::new(s.clone())),
            Record::Sample(Box::new(s)),
        ];
        fs::write(
            &path,
            rows.iter()
                .map(|r| serde_json::to_string(r).unwrap() + "\n")
                .collect::<String>(),
        )
        .unwrap();
        let mut a = Analysis::default();
        analyze_file(&path, 9000, 11_000, &Config::default(), &mut a).unwrap();
        assert_eq!(a.manual, 1);
        assert_eq!(a.incidents, 1);
        assert_eq!(a.suspects["test.exe (CPU)"], 1);
        let mut excluded = Analysis::default();
        analyze_file(&path, 11_000, 15_000, &Config::default(), &mut excluded).unwrap();
        assert_eq!(excluded.incidents, 0);
    }

    fn write_test_lz4_segment(path: &Path, records: &[Record]) {
        use std::io::Write;
        let file = fs::File::create(path).unwrap();
        let root = path.parent().unwrap();
        let mut enc = crate::storage::SwlogWriter::new(file, root);
        for record in records {
            writeln!(enc, "{}", serde_json::to_string(record).unwrap()).unwrap();
        }
        enc.finish().unwrap();
    }

    #[test]
    fn range_selection_prunes_24h_corpus_and_skips_out_of_window_corrupt_lz4() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        let hour = 3_600_000u64;
        let base = 1_700_000_000_000u64;

        for h in 0..24u64 {
            let t0 = base + h * hour;
            let t1 = t0 + hour - 1_000;
            let seg = root.join(format!("stutter-{h:02}.swlog"));
            write_test_lz4_segment(
                &seg,
                &[
                    format_marker(),
                    Record::Sample(Box::new(Sample {
                        ts_ms: t0,
                        ..Default::default()
                    })),
                    Record::Sample(Box::new(Sample {
                        ts_ms: t1,
                        ..Default::default()
                    })),
                ],
            );
        }

        // Rebuild index for the 24 hourly segments.
        assert_eq!(crate::storage::rebuild_segment_index(root).unwrap(), 24);

        // Select a 1-hour window around hour 10..11: should select at most 3 segments.
        let win_start = base + 10 * hour + 10_000;
        let win_end = base + 11 * hour - 10_000;
        let selected = crate::storage::segments_for_range(root, win_start, win_end).unwrap();
        assert!(!selected.is_empty() && selected.len() <= 3);

        // Add a deliberately invalid LZ4 file outside the window with an accurate index entry.
        let corrupt_out = root.join("stutter-corrupt-outside.swlog");
        fs::write(&corrupt_out, b"not valid lz4 bytes at all").unwrap();
        let meta = fs::metadata(&corrupt_out).unwrap();
        let modified_ms = meta
            .modified()
            .unwrap()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_millis() as u64;
        let corrupt_entry = crate::storage::SegmentIndexEntry {
            path: "stutter-corrupt-outside.swlog".into(),
            first_ts: Some(base),
            last_ts: Some(base + 1_000),
            records: 1,
            compressed_bytes: meta.len(),
            protected: false,
            modified_ms,
        };
        let mut index_data = fs::read_to_string(root.join("index.jsonl")).unwrap();
        index_data.push_str(&serde_json::to_string(&corrupt_entry).unwrap());
        index_data.push('\n');
        fs::write(root.join("index.jsonl"), index_data).unwrap();

        // generate_range for hour 10..11 must succeed without opening the out-of-window corrupt file.
        let config = Config {
            logs_dir: root.to_path_buf(),
            ..Default::default()
        };
        let out_md = root.join("range-report.md");
        let generated = generate_range(&config, win_start, win_end, Some(&out_md)).unwrap();
        assert_eq!(generated, out_md);
        let md = fs::read_to_string(&out_md).unwrap();
        assert!(!md.contains("Malformed lines"));
    }

    #[test]
    fn generate_range_falls_back_safely_when_index_missing_corrupt_or_stale() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        let seg = root.join("stutter-1.swlog");
        write_test_lz4_segment(
            &seg,
            &[
                format_marker(),
                Record::Event {
                    ts_ms: 50_000,
                    name: "test".into(),
                    detail: "ok".into(),
                },
            ],
        );

        let config = Config {
            logs_dir: root.to_path_buf(),
            ..Default::default()
        };

        // 1. Missing index.jsonl -> fallback includes the segment.
        assert!(!root.join("index.jsonl").exists());
        assert_eq!(
            crate::storage::segments_for_range(root, 40_000, 60_000).unwrap(),
            vec![seg.clone()]
        );
        generate_range(&config, 40_000, 60_000, Some(&root.join("r1.md"))).unwrap();

        // 2. Completely corrupt index.jsonl + stale entry for a deleted file -> fallback still works.
        fs::write(
            root.join("index.jsonl"),
            "not json at all\n{\"path\":\"deleted.swlog\",\"first_ts\":45000,\"last_ts\":55000,\"records\":1,\"compressed_bytes\":10,\"protected\":false,\"modified_ms\":1}\n",
        )
        .unwrap();
        assert_eq!(
            crate::storage::segments_for_range(root, 40_000, 60_000).unwrap(),
            vec![seg]
        );
        generate_range(&config, 40_000, 60_000, Some(&root.join("r2.md"))).unwrap();
    }

    #[test]
    fn resolve_report_window_parses_epoch_ms_and_rfc3339_and_rejects_inverted_range() {
        assert_eq!(
            parse_timestamp_ms("1700000000000").unwrap(),
            1_700_000_000_000
        );
        assert_eq!(
            parse_timestamp_ms("2026-12-01T10:00:00Z").unwrap(),
            DateTime::parse_from_rfc3339("2026-12-01T10:00:00Z")
                .unwrap()
                .timestamp_millis() as u64
        );
        let (s, e) = resolve_report_window(
            24,
            Some("2026-12-01T10:00:00Z"),
            Some("2026-12-01T12:00:00Z"),
        )
        .unwrap();
        assert_eq!(e - s, 2 * 3_600_000);
        assert!(
            resolve_report_window(
                24,
                Some("2026-12-01T12:00:00Z"),
                Some("2026-12-01T10:00:00Z"),
            )
            .is_err()
        );
    }
}
