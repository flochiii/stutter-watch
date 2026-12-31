//! Deterministic, traceable, temporally correlated hypothesis engine for stutter root-cause investigation.
use crate::i18n::Text;
use serde::{Deserialize, Serialize};
use serde_json::Value;

const TIGHT_CORRELATION_MS: f64 = 500.0;
const LOOSE_CORRELATION_MS: f64 = 2000.0;

const AV_INDEXER_NAMES: &[&str] = &[
    "msmpeng",
    "mpcmdrun",
    "searchindexer",
    "searchprotocolhost",
    "tiworker",
    "trustedinstaller",
    "windowsdefender",
    "clamd",
    "clamscan",
    "tracker-miner",
    "baloo_file",
    "mdworker",
];

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum VerdictStatus {
    LikelyCause,
    MultipleCandidates,
    InsufficientData,
    NoSignificantStutter,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct CoverageReport {
    pub frame_samples: u64,
    pub system_samples: u64,
    pub has_dpc: bool,
    pub has_gpu: bool,
    pub has_disk: bool,
    pub corrupt_lines: u64,
    pub dropped_events_known: bool,
    pub dropped_events: Option<u64>,
    pub gaps: u64,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct EvidenceItem {
    pub metric: String,
    pub ts_ms: Option<f64>,
    pub value: Option<f64>,
    pub detail: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Hypothesis {
    pub id: String,
    pub title: String,
    pub confidence: f64,
    pub evidence: Vec<EvidenceItem>,
    pub contradictions: Vec<String>,
    pub actions: Vec<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Verdict {
    pub schema_version: u32,
    pub status: VerdictStatus,
    pub summary_eli5: String,
    pub coverage: CoverageReport,
    pub facts: Vec<String>,
    pub hypotheses: Vec<Hypothesis>,
}

#[derive(Clone, Debug)]
struct SignalSample {
    ts_ms: Option<f64>,
    value: f64,
    in_spike_window: bool,
    tight_match: bool,
    top_process: Option<String>,
}

/// Build a deterministic English verdict from a serialized `AnalysisResult` JSON value.
pub fn build_verdict_from_json(result: &Value) -> Verdict {
    build_verdict_from_json_localized(result, "en")
}

/// Build a deterministic, localized verdict from a serialized `AnalysisResult` JSON value.
pub fn build_verdict_from_json_localized(result: &Value, language: &str) -> Verdict {
    let loc = Text::new(language);
    let target_fps = result
        .get("target_fps")
        .and_then(Value::as_f64)
        .unwrap_or(60.0)
        .max(1.0);
    let budget_ms = 1000.0 / target_fps;

    let frame_count = result
        .pointer("/frame_statistics/frame_count")
        .or_else(|| result.pointer("/frame_statistics/count"))
        .or_else(|| result.get("frame_count"))
        .and_then(Value::as_u64)
        .unwrap_or(0);
    let timeline = result.get("timeline").and_then(Value::as_array);
    let system_samples = timeline
        .map(|t| t.len() as u64)
        .or_else(|| result.get("sample_count").and_then(Value::as_u64))
        .unwrap_or(0);
    let corrupt_lines = result
        .get("corrupt_lines")
        .and_then(Value::as_u64)
        .unwrap_or(0);

    let dropped_events_known = result
        .get("loss_counters_known")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let dropped_events = if dropped_events_known {
        result.get("source_loss").and_then(Value::as_u64)
    } else {
        None
    };

    let p99_ms = result
        .pointer("/frame_statistics/p99_ms")
        .and_then(Value::as_f64);
    let p95_ms = result
        .pointer("/frame_statistics/p95_ms")
        .and_then(Value::as_f64);
    let max_frame_ms = result
        .pointer("/frame_statistics/max_ms")
        .and_then(Value::as_f64);

    let spike_times = collect_spike_times(result, budget_ms);
    let has_spike_times = !spike_times.is_empty();
    let gaps = count_gaps(result, timeline);

    let mut dpc_samples: Vec<SignalSample> = Vec::new();
    let mut isr_samples: Vec<SignalSample> = Vec::new();
    let mut gpu_samples: Vec<SignalSample> = Vec::new();
    let mut disk_samples: Vec<SignalSample> = Vec::new();
    let mut ram_samples: Vec<SignalSample> = Vec::new();
    let mut cpu_samples: Vec<SignalSample> = Vec::new();
    let mut temp_samples: Vec<SignalSample> = Vec::new();
    let mut gpu_clocks: Vec<(Option<f64>, f64)> = Vec::new();
    let mut cpu_clocks: Vec<(Option<f64>, f64)> = Vec::new();
    let mut power_events: Vec<SignalSample> = Vec::new();
    let mut foreground_events: Vec<SignalSample> = Vec::new();
    let mut av_events: Vec<SignalSample> = Vec::new();
    let mut named_cpu_events: Vec<SignalSample> = Vec::new();

    if let Some(points) = timeline {
        for pt in points {
            let ts = sample_ts(pt);
            let (in_window, tight) = spike_proximity(ts, &spike_times);
            let top_proc = extract_top_process(pt);

            let Some(metrics) = pt.get("metrics").and_then(Value::as_object) else {
                continue;
            };

            if let Some(v) = metric_f64(metrics, &["dpc_pct"]) {
                dpc_samples.push(SignalSample {
                    ts_ms: ts,
                    value: v,
                    in_spike_window: in_window,
                    tight_match: tight,
                    top_process: top_proc.clone(),
                });
            } else if let Some(v) = metric_f64(metrics, &["dpc_ms"]) {
                // Normalize ms spike into rough percentage-equivalent score only for presence;
                // actual threshold check handles both metrics below.
                dpc_samples.push(SignalSample {
                    ts_ms: ts,
                    value: v * 2.5,
                    in_spike_window: in_window,
                    tight_match: tight,
                    top_process: top_proc.clone(),
                });
            }

            if let Some(v) = metric_f64(metrics, &["isr_pct"]) {
                isr_samples.push(SignalSample {
                    ts_ms: ts,
                    value: v,
                    in_spike_window: in_window,
                    tight_match: tight,
                    top_process: top_proc.clone(),
                });
            } else if let Some(v) = metric_f64(metrics, &["isr_ms"]) {
                isr_samples.push(SignalSample {
                    ts_ms: ts,
                    value: v * 2.5,
                    in_spike_window: in_window,
                    tight_match: tight,
                    top_process: top_proc.clone(),
                });
            }

            if let Some(v) = metric_f64(metrics, &["gpu_pct"]) {
                gpu_samples.push(SignalSample {
                    ts_ms: ts,
                    value: v,
                    in_spike_window: in_window,
                    tight_match: tight,
                    top_process: top_proc.clone(),
                });
            }

            if let Some(v) = metric_f64(
                metrics,
                &["disk_read_latency_ms", "disk_write_latency_ms", "disk_ms"],
            ) {
                disk_samples.push(SignalSample {
                    ts_ms: ts,
                    value: v,
                    in_spike_window: in_window,
                    tight_match: tight,
                    top_process: top_proc.clone(),
                });
            }

            if let Some(v) = metric_f64(metrics, &["ram_used_pct"]) {
                ram_samples.push(SignalSample {
                    ts_ms: ts,
                    value: v,
                    in_spike_window: in_window,
                    tight_match: tight,
                    top_process: top_proc.clone(),
                });
            }

            if let Some(v) = metric_f64(metrics, &["cpu_pct"]) {
                cpu_samples.push(SignalSample {
                    ts_ms: ts,
                    value: v,
                    in_spike_window: in_window,
                    tight_match: tight,
                    top_process: top_proc.clone(),
                });
            }

            if let Some(v) = metric_f64(metrics, &["gpu_temp_c", "cpu_temp_c"]) {
                temp_samples.push(SignalSample {
                    ts_ms: ts,
                    value: v,
                    in_spike_window: in_window,
                    tight_match: tight,
                    top_process: top_proc.clone(),
                });
            }

            if let Some(v) = metric_f64(metrics, &["gpu_clock_mhz", "gpu_core_clock_mhz"]) {
                gpu_clocks.push((ts, v));
            }
            if let Some(v) = metric_f64(metrics, &["cpu_clock_mhz"]) {
                cpu_clocks.push((ts, v));
            }

            if metric_f64(metrics, &["power_event", "wake_event", "sleep_transition"])
                .is_some_and(|v| v > 0.0)
            {
                power_events.push(SignalSample {
                    ts_ms: ts,
                    value: 1.0,
                    in_spike_window: in_window,
                    tight_match: tight,
                    top_process: top_proc.clone(),
                });
            }

            if metric_f64(metrics, &["foreground_changed", "foreground_switch"])
                .is_some_and(|v| v > 0.0)
            {
                foreground_events.push(SignalSample {
                    ts_ms: ts,
                    value: 1.0,
                    in_spike_window: in_window,
                    tight_match: tight,
                    top_process: top_proc.clone(),
                });
            }

            if let Some(proc_name) = &top_proc {
                let lower = proc_name.to_ascii_lowercase();
                if AV_INDEXER_NAMES.iter().any(|n| lower.contains(n)) {
                    let intensity = metric_f64(
                        metrics,
                        &[
                            "disk_read_latency_ms",
                            "disk_write_latency_ms",
                            "disk_ms",
                            "cpu_pct",
                        ],
                    )
                    .unwrap_or(50.0);
                    av_events.push(SignalSample {
                        ts_ms: ts,
                        value: intensity,
                        in_spike_window: in_window,
                        tight_match: tight,
                        top_process: Some(proc_name.clone()),
                    });
                } else if metric_f64(metrics, &["cpu_pct"]).is_some_and(|v| v >= 35.0) || in_window
                {
                    let cpu_val = metric_f64(metrics, &["cpu_pct"]).unwrap_or(0.0);
                    if cpu_val >= 35.0 {
                        named_cpu_events.push(SignalSample {
                            ts_ms: ts,
                            value: cpu_val,
                            in_spike_window: in_window,
                            tight_match: tight,
                            top_process: Some(proc_name.clone()),
                        });
                    }
                }
            }
        }
    }

    // Also harvest structured findings for power / foreground / process / hard faults.
    let mut hard_fault_seen = false;
    if let Some(findings) = result.get("findings").and_then(Value::as_array) {
        for f in findings {
            let category = f
                .get("category")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_ascii_lowercase();
            let summary = f
                .get("summary")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_ascii_lowercase();
            let ts = sample_ts(f);
            let (in_window, tight) = spike_proximity(ts, &spike_times);
            let proc_name = f
                .get("process_name")
                .or_else(|| f.get("process"))
                .and_then(Value::as_str)
                .map(str::to_owned);

            if category == "power" || summary.contains("sleep") || summary.contains("wake") {
                power_events.push(SignalSample {
                    ts_ms: ts,
                    value: f.get("value").and_then(Value::as_f64).unwrap_or(1.0),
                    in_spike_window: in_window,
                    tight_match: tight,
                    top_process: proc_name.clone(),
                });
            }
            if category == "foreground"
                || summary.contains("foreground")
                || summary.contains("alt-tab")
            {
                foreground_events.push(SignalSample {
                    ts_ms: ts,
                    value: 1.0,
                    in_spike_window: in_window,
                    tight_match: tight,
                    top_process: proc_name.clone(),
                });
            }
            if summary.contains("hard page fault") || category == "memory" {
                hard_fault_seen = true;
            }
            if let Some(name) = proc_name {
                let lower = name.to_ascii_lowercase();
                if AV_INDEXER_NAMES.iter().any(|n| lower.contains(n)) {
                    av_events.push(SignalSample {
                        ts_ms: ts,
                        value: f.get("value").and_then(Value::as_f64).unwrap_or(50.0),
                        in_spike_window: in_window,
                        tight_match: tight,
                        top_process: Some(name),
                    });
                }
            }
        }
    }

    let has_dpc = !dpc_samples.is_empty() || !isr_samples.is_empty();
    let has_gpu = !gpu_samples.is_empty();
    let has_disk = !disk_samples.is_empty();

    let best_dpc = pick_best(&dpc_samples, has_spike_times);
    let best_isr = pick_best(&isr_samples, has_spike_times);
    let best_gpu = pick_best(&gpu_samples, has_spike_times);
    let best_disk = pick_best(&disk_samples, has_spike_times);
    let best_ram = pick_best(&ram_samples, has_spike_times);
    let best_cpu = pick_best(&cpu_samples, has_spike_times);
    let best_temp = pick_best(&temp_samples, has_spike_times);
    let best_av = pick_best(&av_events, has_spike_times);
    let best_power = pick_best(&power_events, has_spike_times);
    let best_fg = pick_best(&foreground_events, has_spike_times);
    let best_named_cpu = pick_best(&named_cpu_events, has_spike_times);

    let peak_dpc = best_dpc.map_or(0.0, |s| s.value);
    let peak_gpu = best_gpu.map_or(0.0, |s| s.value);

    let coverage = CoverageReport {
        frame_samples: frame_count,
        system_samples,
        has_dpc,
        has_gpu,
        has_disk,
        corrupt_lines,
        dropped_events_known,
        dropped_events,
        gaps,
    };

    let mut facts = Vec::new();
    if let Some(p99) = p99_ms {
        facts.push(loc.format(
            "verdict_fact_p99",
            &[
                ("p99", format!("{p99:.2}")),
                ("budget", format!("{budget_ms:.2}")),
            ],
        ));
    }
    if let Some(max) = max_frame_ms {
        facts.push(loc.format("verdict_fact_max_frame", &[("max", format!("{max:.2}"))]));
    }
    if has_spike_times {
        facts.push(loc.format(
            "verdict_fact_spikes",
            &[("count", spike_times.len().to_string())],
        ));
    }
    if let Some(s) = best_dpc {
        facts.push(loc.format("verdict_fact_dpc", &[("value", format!("{:.1}", s.value))]));
    }
    if let Some(s) = best_gpu {
        facts.push(loc.format("verdict_fact_gpu", &[("value", format!("{:.1}", s.value))]));
    }
    if let Some(s) = best_disk {
        facts.push(loc.format("verdict_fact_disk", &[("value", format!("{:.1}", s.value))]));
    }
    if corrupt_lines > 0 {
        facts.push(loc.format(
            "verdict_fact_corrupt",
            &[("count", corrupt_lines.to_string())],
        ));
    }
    if dropped_events_known
        && let Some(lost) = dropped_events
        && lost > 0
    {
        facts.push(loc.format("verdict_fact_dropped", &[("count", lost.to_string())]));
    }

    if frame_count == 0 && system_samples == 0 {
        return Verdict {
            schema_version: 1,
            status: VerdictStatus::InsufficientData,
            summary_eli5: loc.get("verdict_insufficient_samples").into(),
            coverage,
            facts,
            hypotheses: Vec::new(),
        };
    }

    let mut hypotheses = Vec::new();

    // 1. DPC / ISR driver interrupt latency spike
    let dpc_candidate = match (best_dpc, best_isr) {
        (Some(d), Some(i)) if i.value > d.value => Some(("isr_pct", i)),
        (Some(d), _) => Some(("dpc_pct", d)),
        (None, Some(i)) => Some(("isr_pct", i)),
        (None, None) => None,
    };
    if let Some((metric, s)) = dpc_candidate
        && s.value >= 10.0
    {
        let mut conf = ((s.value - 5.0) / 25.0).clamp(0.25, 0.88);
        let mut contradictions = Vec::new();
        apply_temporal_adjustment(&loc, has_spike_times, s, &mut conf, &mut contradictions);
        let mut evidence = vec![EvidenceItem {
            metric: metric.into(),
            ts_ms: s.ts_ms,
            value: Some(s.value),
            detail: loc.format("verdict_ev_dpc", &[("value", format!("{:.1}", s.value))]),
        }];
        if let Some(proc_name) = &s.top_process {
            evidence.push(EvidenceItem {
                metric: "top_process".into(),
                ts_ms: s.ts_ms,
                value: None,
                detail: loc.format("verdict_ev_process", &[("process", proc_name.clone())]),
            });
        }
        hypotheses.push(Hypothesis {
            id: "dpc_isr_spike".into(),
            title: loc.get("verdict_h_dpc_title").into(),
            confidence: round2(conf),
            evidence,
            contradictions,
            actions: vec![
                loc.get("verdict_a_dpc_1").into(),
                loc.get("verdict_a_dpc_2").into(),
            ],
        });
    }

    // 2. Background antivirus / indexer scan
    if let Some(s) = best_av {
        let proc_name = s
            .top_process
            .clone()
            .unwrap_or_else(|| "AV/Indexer".to_owned());
        let mut conf = 0.72;
        let mut contradictions = Vec::new();
        apply_temporal_adjustment(&loc, has_spike_times, s, &mut conf, &mut contradictions);
        hypotheses.push(Hypothesis {
            id: "av_or_indexer_scan".into(),
            title: loc.get("verdict_h_av_title").into(),
            confidence: round2(conf),
            evidence: vec![EvidenceItem {
                metric: "top_process".into(),
                ts_ms: s.ts_ms,
                value: Some(s.value),
                detail: loc.format("verdict_ev_av", &[("process", proc_name)]),
            }],
            contradictions,
            actions: vec![
                loc.get("verdict_a_av_1").into(),
                loc.get("verdict_a_av_2").into(),
            ],
        });
    }

    // 3. Storage I/O contention or streaming stall
    if let Some(s) = best_disk
        && s.value >= 35.0
    {
        let mut conf = ((s.value - 20.0) / 100.0).clamp(0.25, 0.85);
        let mut contradictions = Vec::new();
        apply_temporal_adjustment(&loc, has_spike_times, s, &mut conf, &mut contradictions);
        if peak_gpu >= 95.0 {
            contradictions.push(loc.get("verdict_c_gpu_saturated").into());
        }
        // Avoid double-claiming generic disk contention above a clear AV scan at the same spike.
        if best_av.is_some_and(|av| av.in_spike_window || !has_spike_times) {
            conf = (conf - 0.22).max(0.2);
        }
        let mut evidence = vec![EvidenceItem {
            metric: "disk_latency_ms".into(),
            ts_ms: s.ts_ms,
            value: Some(s.value),
            detail: loc.format("verdict_ev_disk", &[("value", format!("{:.1}", s.value))]),
        }];
        if let Some(proc_name) = &s.top_process {
            evidence.push(EvidenceItem {
                metric: "top_process".into(),
                ts_ms: s.ts_ms,
                value: None,
                detail: loc.format("verdict_ev_process", &[("process", proc_name.clone())]),
            });
        }
        hypotheses.push(Hypothesis {
            id: "disk_contention".into(),
            title: loc.get("verdict_h_disk_title").into(),
            confidence: round2(conf),
            evidence,
            contradictions,
            actions: vec![
                loc.get("verdict_a_disk_1").into(),
                loc.get("verdict_a_disk_2").into(),
            ],
        });
    }

    // 4. Memory pressure / paging
    if best_ram.is_some_and(|s| s.value >= 90.0) || hard_fault_seen {
        let (ts, val, in_win, tight) = best_ram.map_or((None, None, false, false), |s| {
            (s.ts_ms, Some(s.value), s.in_spike_window, s.tight_match)
        });
        let mut conf = if hard_fault_seen && val.is_some_and(|v| v >= 90.0) {
            0.8
        } else if val.is_some_and(|v| v >= 90.0) {
            0.70
        } else {
            0.52
        };
        let mut contradictions = Vec::new();
        if let Some(s) = best_ram {
            apply_temporal_adjustment(&loc, has_spike_times, s, &mut conf, &mut contradictions);
        } else if has_spike_times && !in_win && !tight {
            // Hard faults without RAM percentage telemetry.
            conf = (conf - 0.1).max(0.25);
        }
        let detail = val.map_or_else(
            || loc.get("verdict_ev_hard_faults").into(),
            |v| loc.format("verdict_ev_ram", &[("value", format!("{v:.1}"))]),
        );
        hypotheses.push(Hypothesis {
            id: "memory_pressure".into(),
            title: loc.get("verdict_h_ram_title").into(),
            confidence: round2(conf),
            evidence: vec![EvidenceItem {
                metric: "ram_used_pct".into(),
                ts_ms: ts,
                value: val,
                detail,
            }],
            contradictions,
            actions: vec![
                loc.get("verdict_a_ram_1").into(),
                loc.get("verdict_a_ram_2").into(),
            ],
        });
    }

    // 5. GPU saturation / render-bound frame pacing
    if let Some(s) = best_gpu
        && s.value >= 97.0
    {
        let mut conf = 0.65;
        let mut contradictions = Vec::new();
        apply_temporal_adjustment(&loc, has_spike_times, s, &mut conf, &mut contradictions);
        if peak_dpc >= 15.0 {
            contradictions.push(loc.get("verdict_c_high_dpc").into());
            conf = (conf - 0.18).max(0.2);
        }
        hypotheses.push(Hypothesis {
            id: "gpu_bound_hitch".into(),
            title: loc.get("verdict_h_gpu_title").into(),
            confidence: round2(conf),
            evidence: vec![EvidenceItem {
                metric: "gpu_pct".into(),
                ts_ms: s.ts_ms,
                value: Some(s.value),
                detail: loc.format("verdict_ev_gpu", &[("value", format!("{:.1}", s.value))]),
            }],
            contradictions,
            actions: vec![loc.get("verdict_a_gpu_1").into()],
        });
    }

    // 6. Thermal throttling (high temp + optional clock drop verification)
    if let Some(s) = best_temp
        && s.value >= 88.0
    {
        let clock_drop_pct = detect_clock_drop_pct(&gpu_clocks, s.ts_ms)
            .or_else(|| detect_clock_drop_pct(&cpu_clocks, s.ts_ms));
        let mut conf = if let Some(drop) = clock_drop_pct {
            if drop >= 10.0 { 0.82 } else { 0.42 }
        } else {
            0.52
        };
        let mut contradictions = Vec::new();
        apply_temporal_adjustment(&loc, has_spike_times, s, &mut conf, &mut contradictions);
        let mut evidence = vec![EvidenceItem {
            metric: "gpu_temp_c".into(),
            ts_ms: s.ts_ms,
            value: Some(s.value),
            detail: loc.format("verdict_ev_temp", &[("value", format!("{:.1}", s.value))]),
        }];
        if let Some(drop) = clock_drop_pct {
            if drop >= 10.0 {
                evidence.push(EvidenceItem {
                    metric: "clock_drop_pct".into(),
                    ts_ms: s.ts_ms,
                    value: Some(round2(drop)),
                    detail: loc.format("verdict_ev_clock_drop", &[("value", format!("{drop:.1}"))]),
                });
            } else {
                contradictions.push(loc.get("verdict_c_no_clock_drop").into());
            }
        } else {
            contradictions.push(loc.get("verdict_c_clock_unavailable").into());
        }
        hypotheses.push(Hypothesis {
            id: "thermal_throttling".into(),
            title: loc.get("verdict_h_thermal_title").into(),
            confidence: round2(conf),
            evidence,
            contradictions,
            actions: vec![loc.get("verdict_a_thermal_1").into()],
        });
    }

    // 7. Power / sleep-wake transition
    if let Some(s) = best_power {
        let mut conf = 0.68;
        let mut contradictions = Vec::new();
        apply_temporal_adjustment(&loc, has_spike_times, s, &mut conf, &mut contradictions);
        hypotheses.push(Hypothesis {
            id: "power_transition".into(),
            title: loc.get("verdict_h_power_title").into(),
            confidence: round2(conf),
            evidence: vec![EvidenceItem {
                metric: "power_event".into(),
                ts_ms: s.ts_ms,
                value: Some(s.value),
                detail: loc.get("verdict_ev_power").into(),
            }],
            contradictions,
            actions: vec![loc.get("verdict_a_power_1").into()],
        });
    }

    // 8. Foreground window switch (alt-tab / overlay popup)
    if let Some(s) = best_fg {
        let mut conf = 0.60;
        let mut contradictions = Vec::new();
        apply_temporal_adjustment(&loc, has_spike_times, s, &mut conf, &mut contradictions);
        hypotheses.push(Hypothesis {
            id: "foreground_switch".into(),
            title: loc.get("verdict_h_fg_title").into(),
            confidence: round2(conf),
            evidence: vec![EvidenceItem {
                metric: "foreground_switch".into(),
                ts_ms: s.ts_ms,
                value: Some(s.value),
                detail: loc.get("verdict_ev_fg").into(),
            }],
            contradictions,
            actions: vec![loc.get("verdict_a_fg_1").into()],
        });
    }

    // 9. CPU contention or named background process spike
    if let Some(s) = best_cpu
        && s.value >= 92.0
        && peak_gpu < 85.0
    {
        let mut conf = 0.58;
        let mut contradictions = Vec::new();
        apply_temporal_adjustment(&loc, has_spike_times, s, &mut conf, &mut contradictions);
        let mut evidence = vec![EvidenceItem {
            metric: "cpu_pct".into(),
            ts_ms: s.ts_ms,
            value: Some(s.value),
            detail: loc.format(
                "verdict_ev_cpu",
                &[
                    ("cpu", format!("{:.1}", s.value)),
                    ("gpu", format!("{peak_gpu:.1}")),
                ],
            ),
        }];
        if let Some(proc_name) = s
            .top_process
            .as_ref()
            .or_else(|| best_named_cpu.and_then(|n| n.top_process.as_ref()))
        {
            evidence.push(EvidenceItem {
                metric: "top_process".into(),
                ts_ms: s.ts_ms,
                value: None,
                detail: loc.format("verdict_ev_process", &[("process", proc_name.clone())]),
            });
        }
        hypotheses.push(Hypothesis {
            id: "background_process".into(),
            title: loc.get("verdict_h_cpu_title").into(),
            confidence: round2(conf),
            evidence,
            contradictions,
            actions: vec![loc.get("verdict_a_cpu_1").into()],
        });
    }

    hypotheses.sort_by(|a, b| b.confidence.total_cmp(&a.confidence));
    hypotheses.truncate(3);

    let severe_frame_spike = has_spike_times
        || max_frame_ms.is_some_and(|m| m > budget_ms * 2.0)
        || p95_ms.is_some_and(|p| p > budget_ms * 1.35);

    let (status, summary_eli5) = if hypotheses.is_empty() && !severe_frame_spike {
        (
            VerdictStatus::NoSignificantStutter,
            loc.get("verdict_no_stutter").into(),
        )
    } else if hypotheses.is_empty() {
        (
            VerdictStatus::InsufficientData,
            loc.get("verdict_insufficient_pinpoint").into(),
        )
    } else if hypotheses.len() == 1 || hypotheses[0].confidence - hypotheses[1].confidence >= 0.15 {
        (
            VerdictStatus::LikelyCause,
            loc.format(
                "verdict_likely_cause",
                &[("title", hypotheses[0].title.clone())],
            ),
        )
    } else {
        (
            VerdictStatus::MultipleCandidates,
            loc.format(
                "verdict_multiple_candidates",
                &[
                    ("first", hypotheses[0].title.clone()),
                    ("second", hypotheses[1].title.clone()),
                ],
            ),
        )
    };

    Verdict {
        schema_version: 1,
        status,
        summary_eli5,
        coverage,
        facts,
        hypotheses,
    }
}

fn round2(v: f64) -> f64 {
    (v * 100.0).round() / 100.0
}

fn sample_ts(v: &Value) -> Option<f64> {
    v.get("timestamp_ms")
        .or_else(|| v.get("ts_ms"))
        .and_then(Value::as_f64)
}

fn metric_f64(metrics: &serde_json::Map<String, Value>, keys: &[&str]) -> Option<f64> {
    for key in keys {
        if let Some(v) = metrics.get(*key).and_then(Value::as_f64) {
            return Some(v);
        }
    }
    None
}

fn extract_top_process(pt: &Value) -> Option<String> {
    pt.get("top_process")
        .or_else(|| pt.get("process_name"))
        .and_then(Value::as_str)
        .filter(|s| !s.trim().is_empty())
        .map(str::to_owned)
        .or_else(|| {
            pt.get("metrics")
                .and_then(|m| m.get("top_process"))
                .and_then(Value::as_str)
                .filter(|s| !s.trim().is_empty())
                .map(str::to_owned)
        })
}

fn collect_spike_times(result: &Value, budget_ms: f64) -> Vec<f64> {
    let threshold = budget_ms * 2.0;
    let mut spikes = Vec::new();
    if let Some(series) = result.get("series").and_then(Value::as_array) {
        for s in series {
            if let Some(points) = s.get("points").and_then(Value::as_array) {
                for p in points {
                    let dur = p.get("duration_ms").and_then(Value::as_f64).unwrap_or(0.0);
                    if dur > threshold
                        && let Some(ts) = sample_ts(p)
                    {
                        spikes.push(ts);
                    }
                }
            }
        }
    }
    if spikes.is_empty()
        && let Some(findings) = result.get("findings").and_then(Value::as_array)
    {
        for f in findings {
            let level = f.get("level").and_then(Value::as_str).unwrap_or_default();
            let category = f
                .get("category")
                .and_then(Value::as_str)
                .unwrap_or_default();
            if (level == "correlated" || category == "frame_budget" || category == "frame")
                && let Some(ts) = sample_ts(f)
            {
                spikes.push(ts);
            }
        }
    }
    spikes
}

fn spike_proximity(ts: Option<f64>, spike_times: &[f64]) -> (bool, bool) {
    if spike_times.is_empty() {
        return (false, false);
    }
    let Some(t) = ts else {
        return (false, false);
    };
    let mut min_dist = f64::INFINITY;
    for &st in spike_times {
        let d = (t - st).abs();
        if d < min_dist {
            min_dist = d;
        }
    }
    (
        min_dist <= LOOSE_CORRELATION_MS,
        min_dist <= TIGHT_CORRELATION_MS,
    )
}

fn pick_best(samples: &[SignalSample], has_spike_times: bool) -> Option<&SignalSample> {
    if samples.is_empty() {
        return None;
    }
    if has_spike_times {
        samples
            .iter()
            .filter(|s| s.in_spike_window)
            .max_by(|a, b| a.value.total_cmp(&b.value))
            .or_else(|| samples.iter().max_by(|a, b| a.value.total_cmp(&b.value)))
    } else {
        samples.iter().max_by(|a, b| a.value.total_cmp(&b.value))
    }
}

fn apply_temporal_adjustment(
    loc: &Text,
    has_spike_times: bool,
    sample: &SignalSample,
    conf: &mut f64,
    contradictions: &mut Vec<String>,
) {
    if !has_spike_times {
        return;
    }
    if sample.tight_match {
        *conf = (*conf + 0.08).min(0.95);
    } else if !sample.in_spike_window {
        *conf = (*conf - 0.35).max(0.15);
        contradictions.push(loc.get("verdict_c_outside_spike").into());
    }
}

fn detect_clock_drop_pct(clocks: &[(Option<f64>, f64)], target_ts: Option<f64>) -> Option<f64> {
    if clocks.len() < 2 {
        return None;
    }
    let mut values: Vec<f64> = clocks
        .iter()
        .map(|(_, v)| *v)
        .filter(|v| *v > 0.0)
        .collect();
    if values.len() < 2 {
        return None;
    }
    values.sort_by(f64::total_cmp);
    let baseline = values[values.len() / 2];
    if baseline <= 0.0 {
        return None;
    }
    let sample_at = if let Some(ts) = target_ts {
        clocks
            .iter()
            .filter_map(|(t, v)| t.map(|tv| ((tv - ts).abs(), *v)))
            .filter(|(d, _)| *d <= LOOSE_CORRELATION_MS)
            .min_by(|a, b| a.0.total_cmp(&b.0))
            .map(|(_, v)| v)
    } else {
        values.first().copied()
    }?;
    Some(((baseline - sample_at) / baseline * 100.0).max(0.0))
}

fn count_gaps(result: &Value, timeline: Option<&Vec<Value>>) -> u64 {
    if let Some(explicit) = result.pointer("/coverage/gaps").and_then(Value::as_u64) {
        return explicit;
    }
    let mut gaps = 0_u64;
    if let Some(points) = timeline {
        for pt in points {
            if pt
                .get("gap_before_ms")
                .and_then(Value::as_f64)
                .is_some_and(|g| g > 0.0)
            {
                gaps += 1;
            }
        }
    }
    if let Some(series) = result.get("series").and_then(Value::as_array) {
        for s in series {
            if let Some(points) = s.get("points").and_then(Value::as_array) {
                for p in points {
                    if p.get("gap_before_ms")
                        .and_then(Value::as_f64)
                        .is_some_and(|g| g > 0.0)
                    {
                        gaps += 1;
                    }
                }
            }
        }
    }
    gaps
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn empty_capture_returns_insufficient_data() {
        let v = build_verdict_from_json(&json!({}));
        assert_eq!(v.status, VerdictStatus::InsufficientData);
        assert!(v.hypotheses.is_empty());
        assert!(!v.coverage.dropped_events_known);
        assert_eq!(v.coverage.dropped_events, None);
    }

    #[test]
    fn calm_capture_reports_no_significant_stutter() {
        let v = build_verdict_from_json(&json!({
            "target_fps": 60.0,
            "frame_statistics": { "frame_count": 600, "p95_ms": 16.9, "p99_ms": 17.5, "max_ms": 19.0 },
            "timeline": [
                { "timestamp_ms": 1000.0, "metrics": { "dpc_pct": 1.0, "gpu_pct": 72.0, "ram_used_pct": 55.0 } }
            ]
        }));
        assert_eq!(v.status, VerdictStatus::NoSignificantStutter);
    }

    #[test]
    fn dpc_spike_produces_likely_cause_with_citation() {
        let v = build_verdict_from_json(&json!({
            "target_fps": 60.0,
            "frame_statistics": { "count": 500, "p95_ms": 24.0, "p99_ms": 48.0, "max_ms": 95.0 },
            "timeline": [
                { "ts_ms": 1000.0, "metrics": { "dpc_pct": 26.5, "gpu_pct": 60.0, "disk_read_latency_ms": 4.0 } }
            ]
        }));
        assert_eq!(v.status, VerdictStatus::LikelyCause);
        assert_eq!(v.hypotheses[0].id, "dpc_isr_spike");
        assert_eq!(v.hypotheses[0].evidence[0].metric, "dpc_pct");
    }

    #[test]
    fn dpc_tight_correlation_beats_unrelated_loading_disk_spike() {
        let v = build_verdict_from_json(&json!({
            "target_fps": 60.0,
            "frame_statistics": { "frame_count": 600, "p95_ms": 18.0, "p99_ms": 45.0, "max_ms": 80.0 },
            "series": [{
                "points": [
                    { "timestamp_ms": 25000.0, "duration_ms": 80.0 }
                ]
            }],
            "timeline": [
                { "timestamp_ms": 2000.0, "metrics": { "disk_read_latency_ms": 180.0 } },
                { "timestamp_ms": 25100.0, "metrics": { "dpc_pct": 20.0 } }
            ]
        }));
        assert_eq!(v.hypotheses[0].id, "dpc_isr_spike");
        assert!(v.hypotheses[0].confidence > 0.6);
        let disk = v
            .hypotheses
            .iter()
            .find(|h| h.id == "disk_contention")
            .unwrap();
        assert!(!disk.contradictions.is_empty());
        assert!(disk.confidence < v.hypotheses[0].confidence);
    }

    #[test]
    fn unrelated_disk_spike_far_from_hitch_adds_contradiction() {
        let v = build_verdict_from_json(&json!({
            "target_fps": 60.0,
            "frame_statistics": { "frame_count": 500, "max_ms": 75.0 },
            "series": [{
                "points": [{ "timestamp_ms": 30000.0, "duration_ms": 75.0 }]
            }],
            "timeline": [
                { "timestamp_ms": 1000.0, "metrics": { "disk_write_latency_ms": 95.0 } }
            ]
        }));
        let disk = &v.hypotheses[0];
        assert_eq!(disk.id, "disk_contention");
        assert!(disk.confidence <= 0.45);
        assert!(disk.contradictions.iter().any(|c| c.contains("outside")));
    }

    #[test]
    fn av_scan_process_ranks_above_generic_disk_contention() {
        let v = build_verdict_from_json(&json!({
            "target_fps": 60.0,
            "frame_statistics": { "frame_count": 400, "max_ms": 65.0 },
            "series": [{ "points": [{ "timestamp_ms": 5000.0, "duration_ms": 65.0 }] }],
            "timeline": [
                {
                    "timestamp_ms": 5100.0,
                    "top_process": "MsMpEng.exe",
                    "metrics": { "disk_read_latency_ms": 80.0, "cpu_pct": 45.0 }
                }
            ]
        }));
        assert_eq!(v.hypotheses[0].id, "av_or_indexer_scan");
        assert!(v.hypotheses[0].evidence[0].detail.contains("MsMpEng.exe"));
    }

    #[test]
    fn search_indexer_triggers_av_or_indexer_hypothesis() {
        let v = build_verdict_from_json(&json!({
            "target_fps": 60.0,
            "frame_statistics": { "frame_count": 300, "max_ms": 55.0 },
            "series": [{ "points": [{ "timestamp_ms": 4000.0, "duration_ms": 55.0 }] }],
            "timeline": [
                {
                    "timestamp_ms": 4050.0,
                    "top_process": "SearchIndexer.exe",
                    "metrics": { "disk_read_latency_ms": 60.0 }
                }
            ]
        }));
        assert_eq!(v.hypotheses[0].id, "av_or_indexer_scan");
    }

    #[test]
    fn memory_pressure_detected_above_90_percent() {
        let v = build_verdict_from_json(&json!({
            "target_fps": 60.0,
            "frame_statistics": { "frame_count": 600, "max_ms": 90.0 },
            "timeline": [
                { "timestamp_ms": 1000.0, "metrics": { "ram_used_pct": 94.5 } }
            ]
        }));
        assert_eq!(v.hypotheses[0].id, "memory_pressure");
    }

    #[test]
    fn hard_page_fault_finding_triggers_memory_pressure() {
        let v = build_verdict_from_json(&json!({
            "target_fps": 60.0,
            "frame_statistics": { "frame_count": 600, "max_ms": 70.0 },
            "findings": [
                { "timestamp_ms": 2000.0, "category": "memory", "level": "observed", "summary": "Hard page faults were observed by the event provider." }
            ]
        }));
        assert!(v.hypotheses.iter().any(|h| h.id == "memory_pressure"));
    }

    #[test]
    fn gpu_bound_hitch_detected_with_high_gpu_utilization() {
        let v = build_verdict_from_json(&json!({
            "target_fps": 60.0,
            "frame_statistics": { "frame_count": 600, "max_ms": 40.0 },
            "timeline": [
                { "timestamp_ms": 1000.0, "metrics": { "gpu_pct": 99.0, "dpc_pct": 1.0 } }
            ]
        }));
        assert_eq!(v.hypotheses[0].id, "gpu_bound_hitch");
        assert!(v.hypotheses[0].contradictions.is_empty());
    }

    #[test]
    fn gpu_bound_notes_high_dpc_contradiction() {
        let v = build_verdict_from_json(&json!({
            "target_fps": 60.0,
            "frame_statistics": { "frame_count": 600, "max_ms": 40.0 },
            "timeline": [
                { "timestamp_ms": 1000.0, "metrics": { "gpu_pct": 99.0, "dpc_pct": 22.0 } }
            ]
        }));
        let gpu = v
            .hypotheses
            .iter()
            .find(|h| h.id == "gpu_bound_hitch")
            .unwrap();
        assert!(!gpu.contradictions.is_empty());
    }

    #[test]
    fn thermal_throttling_confirmed_by_clock_drop() {
        let v = build_verdict_from_json(&json!({
            "target_fps": 60.0,
            "frame_statistics": { "frame_count": 600, "max_ms": 60.0 },
            "series": [{ "points": [{ "timestamp_ms": 3000.0, "duration_ms": 60.0 }] }],
            "timeline": [
                { "timestamp_ms": 1000.0, "metrics": { "gpu_temp_c": 70.0, "gpu_clock_mhz": 2000.0 } },
                { "timestamp_ms": 2000.0, "metrics": { "gpu_temp_c": 75.0, "gpu_clock_mhz": 2000.0 } },
                { "timestamp_ms": 3000.0, "metrics": { "gpu_temp_c": 92.0, "gpu_clock_mhz": 1400.0 } }
            ]
        }));
        assert_eq!(v.hypotheses[0].id, "thermal_throttling");
        assert!(v.hypotheses[0].confidence >= 0.85);
        assert!(
            v.hypotheses[0]
                .evidence
                .iter()
                .any(|e| e.metric == "clock_drop_pct")
        );
    }

    #[test]
    fn thermal_without_clock_drop_lowers_confidence() {
        let v = build_verdict_from_json(&json!({
            "target_fps": 60.0,
            "frame_statistics": { "frame_count": 600, "max_ms": 50.0 },
            "series": [{ "points": [{ "timestamp_ms": 3000.0, "duration_ms": 50.0 }] }],
            "timeline": [
                { "timestamp_ms": 1000.0, "metrics": { "gpu_temp_c": 80.0, "gpu_clock_mhz": 2000.0 } },
                { "timestamp_ms": 2000.0, "metrics": { "gpu_temp_c": 85.0, "gpu_clock_mhz": 2000.0 } },
                { "timestamp_ms": 3000.0, "metrics": { "gpu_temp_c": 91.0, "gpu_clock_mhz": 1990.0 } }
            ]
        }));
        let thermal = v
            .hypotheses
            .iter()
            .find(|h| h.id == "thermal_throttling")
            .unwrap();
        assert!(thermal.confidence <= 0.55);
        assert!(!thermal.contradictions.is_empty());
    }

    #[test]
    fn thermal_without_clock_telemetry_notes_missing_clocks() {
        let v = build_verdict_from_json(&json!({
            "target_fps": 60.0,
            "frame_statistics": { "frame_count": 600, "max_ms": 50.0 },
            "timeline": [
                { "timestamp_ms": 1000.0, "metrics": { "gpu_temp_c": 90.0 } }
            ]
        }));
        let thermal = v
            .hypotheses
            .iter()
            .find(|h| h.id == "thermal_throttling")
            .unwrap();
        assert!(!thermal.contradictions.is_empty());
    }

    #[test]
    fn power_transition_detected_from_timeline() {
        let v = build_verdict_from_json(&json!({
            "target_fps": 60.0,
            "frame_statistics": { "frame_count": 300, "max_ms": 150.0 },
            "series": [{ "points": [{ "timestamp_ms": 2000.0, "duration_ms": 150.0 }] }],
            "timeline": [
                { "timestamp_ms": 2100.0, "metrics": { "power_event": 1.0 } }
            ]
        }));
        assert_eq!(v.hypotheses[0].id, "power_transition");
    }

    #[test]
    fn foreground_switch_detected_from_timeline() {
        let v = build_verdict_from_json(&json!({
            "target_fps": 60.0,
            "frame_statistics": { "frame_count": 300, "max_ms": 120.0 },
            "series": [{ "points": [{ "timestamp_ms": 5000.0, "duration_ms": 120.0 }] }],
            "timeline": [
                { "timestamp_ms": 5050.0, "metrics": { "foreground_switch": 1.0 } }
            ]
        }));
        assert_eq!(v.hypotheses[0].id, "foreground_switch");
    }

    #[test]
    fn background_cpu_process_includes_process_name() {
        let v = build_verdict_from_json(&json!({
            "target_fps": 60.0,
            "frame_statistics": { "frame_count": 500, "max_ms": 80.0 },
            "series": [{ "points": [{ "timestamp_ms": 7000.0, "duration_ms": 80.0 }] }],
            "timeline": [
                {
                    "timestamp_ms": 7020.0,
                    "top_process": "7z.exe",
                    "metrics": { "cpu_pct": 96.0, "gpu_pct": 35.0 }
                }
            ]
        }));
        assert_eq!(v.hypotheses[0].id, "background_process");
        assert!(
            v.hypotheses[0]
                .evidence
                .iter()
                .any(|e| e.metric == "top_process" && e.detail.contains("7z.exe"))
        );
    }

    #[test]
    fn high_cpu_with_high_gpu_does_not_claim_background_process() {
        let v = build_verdict_from_json(&json!({
            "target_fps": 60.0,
            "frame_statistics": { "frame_count": 500, "max_ms": 40.0 },
            "timeline": [
                { "timestamp_ms": 1000.0, "metrics": { "cpu_pct": 95.0, "gpu_pct": 98.0 } }
            ]
        }));
        assert!(!v.hypotheses.iter().any(|h| h.id == "background_process"));
        assert!(v.hypotheses.iter().any(|h| h.id == "gpu_bound_hitch"));
    }

    #[test]
    fn severe_spike_without_system_signals_returns_insufficient_data() {
        let v = build_verdict_from_json(&json!({
            "target_fps": 60.0,
            "frame_statistics": { "frame_count": 500, "max_ms": 120.0, "p99_ms": 60.0 },
            "timeline": [
                { "timestamp_ms": 1000.0, "metrics": { "cpu_pct": 25.0, "gpu_pct": 40.0 } }
            ]
        }));
        assert_eq!(v.status, VerdictStatus::InsufficientData);
        assert!(v.hypotheses.is_empty());
    }

    #[test]
    fn coverage_reads_real_loss_counters_and_gaps() {
        let v = build_verdict_from_json(&json!({
            "target_fps": 60.0,
            "loss_counters_known": true,
            "source_loss": 12,
            "corrupt_lines": 3,
            "frame_statistics": { "frame_count": 200, "max_ms": 20.0 },
            "series": [{
                "points": [
                    { "timestamp_ms": 1000.0, "duration_ms": 16.0, "gap_before_ms": 500.0 }
                ]
            }],
            "timeline": [
                { "timestamp_ms": 1000.0, "gap_before_ms": 1200.0, "metrics": { "dpc_pct": 1.0 } }
            ]
        }));
        assert!(v.coverage.dropped_events_known);
        assert_eq!(v.coverage.dropped_events, Some(12));
        assert_eq!(v.coverage.corrupt_lines, 3);
        assert_eq!(v.coverage.gaps, 2);
    }

    #[test]
    fn multiple_overlapping_causes_report_multiple_candidates() {
        let v = build_verdict_from_json(&json!({
            "target_fps": 60.0,
            "frame_statistics": { "frame_count": 600, "max_ms": 80.0 },
            "timeline": [
                { "timestamp_ms": 1000.0, "metrics": { "gpu_pct": 98.0, "ram_used_pct": 93.0 } }
            ]
        }));
        assert_eq!(v.status, VerdictStatus::MultipleCandidates);
        assert!(v.hypotheses.len() >= 2);
    }

    #[test]
    fn hypotheses_are_capped_at_three() {
        let v = build_verdict_from_json(&json!({
            "target_fps": 60.0,
            "frame_statistics": { "frame_count": 600, "max_ms": 100.0 },
            "timeline": [
                {
                    "timestamp_ms": 1000.0,
                    "top_process": "MsMpEng.exe",
                    "metrics": {
                        "dpc_pct": 30.0,
                        "disk_read_latency_ms": 120.0,
                        "ram_used_pct": 96.0,
                        "gpu_pct": 99.0,
                        "gpu_temp_c": 94.0,
                        "power_event": 1.0,
                        "foreground_switch": 1.0
                    }
                }
            ]
        }));
        assert_eq!(v.hypotheses.len(), 3);
    }

    #[test]
    fn localized_verdict_uses_requested_language() {
        let input = json!({
            "target_fps": 60.0,
            "frame_statistics": { "frame_count": 500, "max_ms": 95.0 },
            "timeline": [
                { "timestamp_ms": 1000.0, "metrics": { "dpc_pct": 25.0 } }
            ]
        });
        let ru = build_verdict_from_json_localized(&input, "ru");
        let uk = build_verdict_from_json_localized(&input, "uk");
        assert!(ru.summary_eli5.contains("причина"));
        assert!(uk.summary_eli5.contains("причина"));
    }

    #[test]
    fn dpc_ms_and_disk_ms_alternate_keys_are_supported() {
        let v = build_verdict_from_json(&json!({
            "target_fps": 60.0,
            "frame_statistics": { "frame_count": 400, "max_ms": 60.0 },
            "timeline": [
                { "timestamp_ms": 1000.0, "metrics": { "dpc_ms": 8.0, "disk_ms": 40.0 } }
            ]
        }));
        assert!(v.hypotheses.iter().any(|h| h.id == "dpc_isr_spike"));
        assert!(v.hypotheses.iter().any(|h| h.id == "disk_contention"));
    }
}
