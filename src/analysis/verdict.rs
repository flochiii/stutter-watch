//! Deterministic, traceable hypothesis engine for stutter root-cause investigation.
use serde::{Deserialize, Serialize};
use serde_json::Value;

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

/// Build a deterministic verdict from a serialized `AnalysisResult` JSON value.
pub fn build_verdict_from_json(result: &Value) -> Verdict {
    let frame_count = result
        .pointer("/frame_statistics/count")
        .and_then(Value::as_u64)
        .unwrap_or(0);
    let timeline = result.get("timeline").and_then(Value::as_array);
    let system_samples = timeline.map(|t| t.len() as u64).unwrap_or(0);
    let corrupt_lines = result
        .get("corrupt_lines")
        .and_then(Value::as_u64)
        .unwrap_or(0);
    let p99_ms = result
        .pointer("/frame_statistics/p99_ms")
        .and_then(Value::as_f64);
    let p95_ms = result
        .pointer("/frame_statistics/p95_ms")
        .and_then(Value::as_f64);
    let max_frame_ms = result
        .pointer("/frame_statistics/max_ms")
        .and_then(Value::as_f64);
    let target_fps = result
        .get("target_fps")
        .and_then(Value::as_f64)
        .unwrap_or(60.0)
        .max(1.0);
    let budget_ms = 1000.0 / target_fps;

    let mut peak_dpc = 0.0_f64;
    let mut peak_dpc_ts = None;
    let mut peak_gpu = 0.0_f64;
    let mut peak_gpu_ts = None;
    let mut peak_disk_ms = 0.0_f64;
    let mut peak_disk_ts = None;
    let mut peak_ram = 0.0_f64;
    let mut peak_ram_ts = None;
    let mut peak_cpu = 0.0_f64;
    let mut peak_cpu_ts = None;
    let mut peak_temp = 0.0_f64;
    let mut has_dpc = false;
    let mut has_gpu = false;
    let mut has_disk = false;

    if let Some(points) = timeline {
        for pt in points {
            let ts = pt.get("ts_ms").and_then(Value::as_f64);
            let Some(metrics) = pt.get("metrics").and_then(Value::as_object) else {
                continue;
            };
            if let Some(v) = metrics.get("dpc_pct").and_then(Value::as_f64) {
                has_dpc = true;
                if v > peak_dpc {
                    peak_dpc = v;
                    peak_dpc_ts = ts;
                }
            }
            if let Some(v) = metrics.get("gpu_pct").and_then(Value::as_f64) {
                has_gpu = true;
                if v > peak_gpu {
                    peak_gpu = v;
                    peak_gpu_ts = ts;
                }
            }
            if let Some(v) = metrics
                .get("disk_read_latency_ms")
                .or_else(|| metrics.get("disk_write_latency_ms"))
                .and_then(Value::as_f64)
            {
                has_disk = true;
                if v > peak_disk_ms {
                    peak_disk_ms = v;
                    peak_disk_ts = ts;
                }
            }
            if let Some(v) = metrics.get("ram_used_pct").and_then(Value::as_f64)
                && v > peak_ram
            {
                peak_ram = v;
                peak_ram_ts = ts;
            }
            if let Some(v) = metrics.get("cpu_pct").and_then(Value::as_f64)
                && v > peak_cpu
            {
                peak_cpu = v;
                peak_cpu_ts = ts;
            }
            if let Some(v) = metrics.get("gpu_temp_c").and_then(Value::as_f64)
                && v > peak_temp
            {
                peak_temp = v;
            }
        }
    }

    let coverage = CoverageReport {
        frame_samples: frame_count,
        system_samples,
        has_dpc,
        has_gpu,
        has_disk,
        corrupt_lines,
        dropped_events_known: false,
        dropped_events: None,
        gaps: 0,
    };

    let mut facts = Vec::new();
    if let Some(p99) = p99_ms {
        facts.push(format!(
            "p99 frame time is {p99:.2} ms (target budget {budget_ms:.2} ms)"
        ));
    }
    if let Some(max) = max_frame_ms {
        facts.push(format!("Worst observed frame time is {max:.2} ms"));
    }
    if has_dpc {
        facts.push(format!("Peak DPC utilization reached {peak_dpc:.1}%"));
    }
    if has_gpu {
        facts.push(format!("Peak GPU utilization reached {peak_gpu:.1}%"));
    }
    if has_disk {
        facts.push(format!("Peak disk latency reached {peak_disk_ms:.1} ms"));
    }
    if corrupt_lines > 0 {
        facts.push(format!(
            "{corrupt_lines} damaged record(s) were skipped during analysis"
        ));
    }

    if frame_count == 0 && system_samples == 0 {
        return Verdict {
            schema_version: 1,
            status: VerdictStatus::InsufficientData,
            summary_eli5: "Not enough recorded samples to diagnose stutter causes.".into(),
            coverage,
            facts,
            hypotheses: Vec::new(),
        };
    }

    let mut hypotheses = Vec::new();

    if has_dpc && peak_dpc >= 10.0 {
        let conf = ((peak_dpc - 5.0) / 25.0).clamp(0.25, 0.9);
        hypotheses.push(Hypothesis {
            id: "dpc_isr_spike".into(),
            title: "Driver DPC/ISR interrupt latency spike".into(),
            confidence: (conf * 100.0).round() / 100.0,
            evidence: vec![EvidenceItem {
                metric: "dpc_pct".into(),
                ts_ms: peak_dpc_ts,
                value: Some(peak_dpc),
                detail: format!("DPC time peaked at {peak_dpc:.1}%"),
            }],
            contradictions: Vec::new(),
            actions: vec![
                "Update GPU, network, and storage drivers.".into(),
                "Check power management settings (avoid aggressive PCIe ASPM during play).".into(),
            ],
        });
    }

    if has_disk && peak_disk_ms >= 35.0 {
        let conf = ((peak_disk_ms - 20.0) / 100.0).clamp(0.25, 0.85);
        hypotheses.push(Hypothesis {
            id: "disk_contention".into(),
            title: "Storage I/O contention or streaming stall".into(),
            confidence: (conf * 100.0).round() / 100.0,
            evidence: vec![EvidenceItem {
                metric: "disk_latency_ms".into(),
                ts_ms: peak_disk_ts,
                value: Some(peak_disk_ms),
                detail: format!("Disk latency peaked at {peak_disk_ms:.1} ms"),
            }],
            contradictions: if peak_gpu >= 95.0 {
                vec!["GPU was also near saturation during this capture.".into()]
            } else {
                Vec::new()
            },
            actions: vec![
                "Pause background downloads, indexing, or antivirus scans during gameplay.".into(),
                "Verify SSD health and keep at least 15% free space.".into(),
            ],
        });
    }

    if peak_ram >= 90.0 {
        hypotheses.push(Hypothesis {
            id: "memory_pressure".into(),
            title: "System memory pressure / paging".into(),
            confidence: 0.72,
            evidence: vec![EvidenceItem {
                metric: "ram_used_pct".into(),
                ts_ms: peak_ram_ts,
                value: Some(peak_ram),
                detail: format!("RAM utilization peaked at {peak_ram:.1}%"),
            }],
            contradictions: Vec::new(),
            actions: vec![
                "Close memory-heavy background apps (browsers, overlays, launchers).".into(),
                "Lower texture pool / view distance if RAM remains above 90%.".into(),
            ],
        });
    }

    if has_gpu && peak_gpu >= 97.0 {
        let mut contradictions = Vec::new();
        if peak_dpc >= 15.0 {
            contradictions.push("High DPC latency was also observed in the same capture.".into());
        }
        hypotheses.push(Hypothesis {
            id: "gpu_bound_hitch".into(),
            title: "GPU saturation / render-bound frame pacing".into(),
            confidence: if contradictions.is_empty() {
                0.65
            } else {
                0.45
            },
            evidence: vec![EvidenceItem {
                metric: "gpu_pct".into(),
                ts_ms: peak_gpu_ts,
                value: Some(peak_gpu),
                detail: format!("GPU utilization peaked at {peak_gpu:.1}%"),
            }],
            contradictions,
            actions: vec![
                "Test a slightly lower resolution, shadow quality, or frame rate cap.".into(),
            ],
        });
    }

    if peak_temp >= 88.0 {
        hypotheses.push(Hypothesis {
            id: "thermal_throttling".into(),
            title: "Potential GPU thermal throttling".into(),
            confidence: 0.55,
            evidence: vec![EvidenceItem {
                metric: "gpu_temp_c".into(),
                ts_ms: None,
                value: Some(peak_temp),
                detail: format!("GPU temperature reached {peak_temp:.1} °C"),
            }],
            contradictions: Vec::new(),
            actions: vec!["Check airflow, fan curve, and ambient temperature.".into()],
        });
    }

    if peak_cpu >= 92.0 && peak_gpu < 85.0 {
        hypotheses.push(Hypothesis {
            id: "background_process".into(),
            title: "CPU contention or background process spike".into(),
            confidence: 0.58,
            evidence: vec![EvidenceItem {
                metric: "cpu_pct".into(),
                ts_ms: peak_cpu_ts,
                value: Some(peak_cpu),
                detail: format!(
                    "Total CPU reached {peak_cpu:.1}% while GPU peaked at {peak_gpu:.1}%"
                ),
            }],
            contradictions: Vec::new(),
            actions: vec!["Inspect top CPU consumers in the incident window.".into()],
        });
    }

    hypotheses.sort_by(|a, b| b.confidence.total_cmp(&a.confidence));
    hypotheses.truncate(3);

    let severe_frame_spike = max_frame_ms.is_some_and(|m| m > budget_ms * 2.0)
        || p95_ms.is_some_and(|p| p > budget_ms * 1.35);

    let (status, summary_eli5) = if hypotheses.is_empty() && !severe_frame_spike {
        (
            VerdictStatus::NoSignificantStutter,
            "No major stutter pattern or hardware bottleneck was detected in this capture.".into(),
        )
    } else if hypotheses.is_empty() {
        (
            VerdictStatus::InsufficientData,
            "Frame-time spikes were observed, but available system signals cannot pinpoint one cause.".into(),
        )
    } else if hypotheses.len() == 1 || hypotheses[0].confidence - hypotheses[1].confidence >= 0.15 {
        (
            VerdictStatus::LikelyCause,
            format!("Most likely cause: {}.", hypotheses[0].title),
        )
    } else {
        (
            VerdictStatus::MultipleCandidates,
            format!(
                "Multiple overlapping candidates: {} and {}.",
                hypotheses[0].title, hypotheses[1].title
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

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn empty_capture_returns_insufficient_data() {
        let v = build_verdict_from_json(&json!({}));
        assert_eq!(v.status, VerdictStatus::InsufficientData);
        assert!(v.hypotheses.is_empty());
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
    fn calm_capture_reports_no_significant_stutter() {
        let v = build_verdict_from_json(&json!({
            "target_fps": 60.0,
            "frame_statistics": { "count": 600, "p95_ms": 16.9, "p99_ms": 17.5, "max_ms": 19.0 },
            "timeline": [
                { "ts_ms": 1000.0, "metrics": { "dpc_pct": 1.0, "gpu_pct": 72.0, "ram_used_pct": 55.0 } }
            ]
        }));
        assert_eq!(v.status, VerdictStatus::NoSignificantStutter);
    }
}
