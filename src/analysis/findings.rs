use super::{
    AnalysisResult, Builder, DISPLAY_POINTS, EvidenceLevel, Finding, TimelinePoint, maximum,
    render_comparison_markdown,
};
use crate::model::{FrameCompleteness, FrameTimeBasis, MetricKey};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

impl<'a> Builder<'a> {
    pub(super) fn detect_findings(&mut self, breaches: &BTreeMap<FrameTimeBasis, Vec<f64>>) {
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
    }
}

pub(super) fn finding(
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

pub(super) fn reduce_timeline(points: &mut Vec<TimelinePoint>) {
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

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct StatisticalVerdict {
    pub before_median: f64,
    pub after_median: f64,
    pub delta: f64,
    pub ci_low: f64,
    pub ci_high: f64,
    pub mde: f64,
    pub within_noise: bool,
}

/// Deterministic bootstrap 95% confidence interval for the median difference using an LCG PRNG.
pub fn bootstrap_ci_median(before: &[f64], after: &[f64], iterations: usize) -> (f64, f64) {
    if before.is_empty() || after.is_empty() || iterations == 0 {
        return (0.0, 0.0);
    }
    let median = |vals: &mut Vec<f64>| -> f64 {
        vals.sort_by(f64::total_cmp);
        let n = vals.len();
        if n.is_multiple_of(2) {
            (vals[n / 2 - 1] + vals[n / 2]) / 2.0
        } else {
            vals[n / 2]
        }
    };
    let mut state: u64 = 0x5EED_CAFE_BABE_1234;
    let mut next_idx = |len: usize| -> usize {
        state = state
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        ((state >> 33) as usize) % len
    };
    let mut diffs = Vec::with_capacity(iterations);
    let mut sa = Vec::with_capacity(before.len());
    let mut sb = Vec::with_capacity(after.len());
    for _ in 0..iterations {
        sa.clear();
        sb.clear();
        for _ in 0..before.len() {
            sa.push(before[next_idx(before.len())]);
        }
        for _ in 0..after.len() {
            sb.push(after[next_idx(after.len())]);
        }
        diffs.push(median(&mut sb) - median(&mut sa));
    }
    diffs.sort_by(f64::total_cmp);
    let lo = diffs[(diffs.len() * 25 / 1000).min(diffs.len() - 1)];
    let hi = diffs[(diffs.len() * 975 / 1000).min(diffs.len() - 1)];
    (lo, hi)
}

/// Evaluate whether two sets of repeated run values differ beyond measurement noise.
pub fn evaluate_run_difference(before: &[f64], after: &[f64]) -> Option<StatisticalVerdict> {
    if before.is_empty() || after.is_empty() {
        return None;
    }
    let median = |input: &[f64]| -> f64 {
        let mut vals = input.to_vec();
        vals.sort_by(f64::total_cmp);
        let n = vals.len();
        if n.is_multiple_of(2) {
            (vals[n / 2 - 1] + vals[n / 2]) / 2.0
        } else {
            vals[n / 2]
        }
    };
    let before_median = median(before);
    let after_median = median(after);
    let delta = after_median - before_median;
    let (ci_low, ci_high) = bootstrap_ci_median(before, after, 400);
    let mde = (ci_high - ci_low) * 0.5;
    let within_noise = ci_low <= 0.0 && ci_high >= 0.0;
    Some(StatisticalVerdict {
        before_median,
        after_median,
        delta,
        ci_low,
        ci_high,
        mde,
        within_noise,
    })
}
