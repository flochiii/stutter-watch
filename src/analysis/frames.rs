use super::{
    Builder, CompactObservation, DISPLAY_POINTS, EvidenceLevel, FramePoint, FrameSeries,
    FrameStatistics, HistogramBin, MAX_OBSERVATIONS, MAX_SERIES, SeriesKey, finding,
};
use crate::model::{FrameCompleteness, FrameKind, FrameObservation, FrameSampling, FrameTimeBasis};
use anyhow::{Result, ensure};
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::Arc,
};

impl<'a> Builder<'a> {
    pub(super) fn observe(&mut self, observation: &FrameObservation) -> Result<()> {
        if self
            .options
            .process_id
            .is_some_and(|p| observation.process_id != Some(p))
            || self
                .options
                .stream_id
                .as_ref()
                .is_some_and(|s| observation.stream_id.as_ref() != Some(s))
        {
            return Ok(());
        }
        if !self.options.selected_sources.is_empty()
            && !self
                .options
                .selected_sources
                .iter()
                .any(|s| s == &observation.source || s == "frames")
        {
            return Ok(());
        }
        ensure!(
            observation.timestamp_ms.is_finite()
                && observation.timestamp_ms >= 0.0
                && observation.duration_ms.is_finite()
                && (observation.duration_ms > 0.0
                    || (observation.kind == FrameKind::WorkDuration
                        && observation.duration_ms == 0.0))
                && observation.duration_ms <= 3_600_000.0,
            "Invalid raw frame observation"
        );
        ensure!(
            observation.source.len() <= 128
                && observation
                    .stream_id
                    .as_ref()
                    .is_none_or(|s| s.len() <= 1024)
                && observation
                    .jank_type
                    .as_ref()
                    .is_none_or(|s| s.len() <= 1024),
            "Frame provenance exceeds its size bound"
        );
        self.observation_count += 1;
        ensure!(
            self.observation_count <= MAX_OBSERVATIONS,
            "Capture exceeds one million frame observations"
        );
        let key = SeriesKey {
            source: observation.source.clone(),
            basis: observation.time_basis,
            anchor: observation.utc_anchor_ms,
            process: observation.process_id,
            stream: observation.stream_id.clone(),
            kind: observation.kind,
            sampling: observation.sampling,
        };
        ensure!(
            self.observations.contains_key(&key) || self.observations.len() < MAX_SERIES,
            "Capture exceeds 256 frame series"
        );
        if observation.time_basis == FrameTimeBasis::UnixEpoch
            || observation.utc_anchor_ms.is_some()
        {
            let start = observation.timestamp_ms
                + if observation.time_basis == FrameTimeBasis::UnixEpoch {
                    0.0
                } else {
                    observation.utc_anchor_ms.unwrap_or(0) as f64
                }
                - observation.duration_ms;
            self.utc_origin = Some(self.utc_origin.map_or(start, |v| v.min(start)));
        }
        let series = self.observations.entry(key).or_default();
        let jank_type_index = observation
            .jank_type
            .as_deref()
            .map(|value| series.intern_jank_type(value));
        series.observations.push(CompactObservation {
            timestamp_ms: observation.timestamp_ms,
            duration_ms: observation.duration_ms,
            completeness: observation.completeness,
            lost_events: observation.lost_events,
            jank_type_index,
        });
        Ok(())
    }

    pub(super) fn build_frame_series(
        &mut self,
        utc_origin: f64,
    ) -> (Vec<FrameSeries>, BTreeMap<FrameTimeBasis, Vec<f64>>, bool) {
        let mut series = Vec::new();
        let mut breaches: BTreeMap<FrameTimeBasis, Vec<f64>> = BTreeMap::new();
        let mut has_unknown = false;
        let observations_map = std::mem::take(&mut self.observations);
        for (key, mut input) in observations_map {
            let mut observations = std::mem::take(&mut input.observations);
            let jank_types = std::mem::take(&mut input.jank_types);
            observations.sort_by(|a, b| a.timestamp_ms.total_cmp(&b.timestamp_ms));
            let original_count = observations.len();
            if observations.windows(2).any(|pair| {
                pair[0].timestamp_ms == pair[1].timestamp_ms
                    && pair[0].duration_ms != pair[1].duration_ms
            }) {
                self.warnings.insert("Conflicting duplicate frame identities were found; one observation per identity was retained.".into());
            }
            observations.dedup_by(|a, b| a.timestamp_ms == b.timestamp_ms);
            let duplicate_count = original_count - observations.len();
            let monotonic_origin = observations
                .first()
                .map_or(0.0, |o| (o.timestamp_ms - o.duration_ms).max(0.0));
            let basis = if key.basis == FrameTimeBasis::UnixEpoch || key.anchor.is_some() {
                FrameTimeBasis::UnixEpoch
            } else {
                key.basis
            };
            let mut points = Vec::new();
            let mut lost = 0u64;
            let mut complete = FrameCompleteness::Complete;
            let mut previous = None;
            let mut classifications: Vec<(f64, Arc<str>)> = Vec::new();
            for observation in observations {
                let timestamp = normalize_time(
                    observation.timestamp_ms,
                    key.basis,
                    key.anchor,
                    utc_origin,
                    monotonic_origin,
                );
                if !self.options.contains(timestamp) {
                    continue;
                }
                // Exclude boundary-straddling intervals from region distributions and denominators.
                if key.kind != FrameKind::WorkDuration
                    && self
                        .options
                        .start_ms
                        .is_some_and(|start| timestamp - observation.duration_ms < start - 0.000001)
                {
                    continue;
                }
                let gap = previous
                    .map(|last: f64| (timestamp - last - observation.duration_ms).max(0.0))
                    .filter(|v| *v > 0.1);
                previous = Some(timestamp);
                lost = lost.saturating_add(observation.lost_events);
                complete = merge_completeness(complete, observation.completeness);
                let jank_type = observation
                    .jank_type_index
                    .and_then(|index| jank_types.get(index as usize));
                if jank_type.is_some_and(|j| {
                    !matches!(
                        j.as_ref(),
                        "" | "0" | "None" | "none" | "Unspecified" | "unspecified"
                    )
                }) && self.findings.len() < 8192
                {
                    self.findings.push(finding(timestamp, basis, "frame_classification", EvidenceLevel::Observed, "The OS frame timeline supplied an explicit classification, retained with the observation. Advisory classes such as buffer stuffing alone do not confirm visible jank.", "os_frame_classification", None));
                }
                if let Some(jank_type) = jank_type {
                    classifications.push((timestamp, Arc::clone(jank_type)));
                }
                points.push(FramePoint {
                    timestamp_ms: timestamp,
                    duration_ms: observation.duration_ms,
                    gap_before_ms: gap,
                    complete: observation.completeness == FrameCompleteness::Complete
                        && observation.lost_events == 0,
                    jank_type: None,
                });
            }
            if points.is_empty() {
                continue;
            }
            if lost > 0 || points.iter().any(|p| p.gap_before_ms.is_some()) {
                complete = FrameCompleteness::Partial;
            }
            has_unknown |=
                complete == FrameCompleteness::Unknown || key.sampling == FrameSampling::Sampled;
            let statistics = statistics(&points, key.kind, key.sampling, self.options.target_fps);
            if key.sampling == FrameSampling::Sampled {
                self.limitations.insert("Sampled frame values are not a per-frame population. Their percentiles, FPS and percentile lows are intentionally unavailable.".into());
            }
            if basis != FrameTimeBasis::UnixEpoch
                && self
                    .timeline
                    .iter()
                    .any(|p| p.time_basis == FrameTimeBasis::UnixEpoch)
            {
                self.warnings.insert("Unanchored relative or monotonic frames cannot be synchronized with UTC telemetry.".into());
            }
            if complete != FrameCompleteness::Complete {
                self.limitations.insert("Frame statistics describe observed frames; provider loss, unknown completeness or gaps can omit frames.".into());
            }
            self.incomplete |= complete == FrameCompleteness::Partial;
            if matches!(
                key.kind,
                FrameKind::PresentInterval | FrameKind::CpuFrameInterval
            ) && key.sampling == FrameSampling::PerFrame
            {
                breaches.entry(basis).or_default().extend(
                    points
                        .iter()
                        .filter(|p| p.duration_ms > 1000.0 / self.options.target_fps)
                        .map(|p| p.timestamp_ms),
                );
            }
            let downsampled = points.len() > DISPLAY_POINTS;
            reduce_frames(&mut points);
            // Materialize provider labels only for timeline points retained after downsampling.
            // The working set stores a numeric intern index rather than cloning a string per frame.
            let mut classification_index = 0;
            for point in &mut points {
                while classification_index < classifications.len()
                    && classifications[classification_index]
                        .0
                        .total_cmp(&point.timestamp_ms)
                        .is_lt()
                {
                    classification_index += 1;
                }
                if classifications
                    .get(classification_index)
                    .is_some_and(|(timestamp, _)| timestamp.total_cmp(&point.timestamp_ms).is_eq())
                {
                    point.jank_type = Some(classifications[classification_index].1.to_string());
                }
            }
            series.push(FrameSeries {
                source: key.source,
                time_basis: basis,
                original_time_basis: key.basis,
                process_id: key.process,
                stream_id: key.stream,
                kind: key.kind,
                sampling: key.sampling,
                statistics,
                points,
                duplicate_count,
                source_loss: lost,
                completeness: complete,
                timeline_downsampled: downsampled,
            });
        }
        (series, breaches, has_unknown)
    }
}

fn merge_completeness(a: FrameCompleteness, b: FrameCompleteness) -> FrameCompleteness {
    if a == FrameCompleteness::Partial || b == FrameCompleteness::Partial {
        FrameCompleteness::Partial
    } else if a == FrameCompleteness::Unknown || b == FrameCompleteness::Unknown {
        FrameCompleteness::Unknown
    } else {
        FrameCompleteness::Complete
    }
}
fn normalize_time(
    time: f64,
    basis: FrameTimeBasis,
    anchor: Option<u64>,
    utc_origin: f64,
    monotonic_origin: f64,
) -> f64 {
    if basis == FrameTimeBasis::UnixEpoch {
        time - utc_origin
    } else if let Some(anchor) = anchor {
        anchor as f64 + time - utc_origin
    } else if basis == FrameTimeBasis::Monotonic {
        time - monotonic_origin
    } else {
        time
    }
}
fn nearest_rank(sorted: &[f64], percentile: f64) -> Option<f64> {
    (!sorted.is_empty()).then(|| {
        sorted[((sorted.len() as f64 * percentile).ceil() as usize)
            .saturating_sub(1)
            .min(sorted.len() - 1)]
    })
}
fn statistics(
    points: &[FramePoint],
    kind: FrameKind,
    sampling: FrameSampling,
    target: f64,
) -> FrameStatistics {
    let mut durations: Vec<_> = points.iter().map(|p| p.duration_ms).collect();
    durations.sort_by(f64::total_cmp);
    let frame = sampling == FrameSampling::PerFrame;
    let interval = kind != FrameKind::WorkDuration;
    let covered = points
        .first()
        .zip(points.last())
        .map_or(0.0, |(first, last)| {
            (last.timestamp_ms - first.timestamp_ms
                + if interval { first.duration_ms } else { 0.0 })
            .max(0.0)
        });
    let budget = 1000.0 / target;
    let breaches = durations.iter().filter(|v| **v > budget).count();
    let bounds = [0.0, 4.0, 8.0, 16.0, 20.0, 33.333333, 50.0, 100.0, 250.0];
    let histogram = bounds
        .iter()
        .enumerate()
        .map(|(i, lower)| {
            let upper = bounds.get(i + 1).copied();
            HistogramBin {
                lower_ms: *lower,
                upper_ms: upper,
                count: durations
                    .iter()
                    .filter(|v| **v >= *lower && upper.is_none_or(|u| **v < u))
                    .count(),
            }
        })
        .collect();
    FrameStatistics {
        sample_count: points.len(),
        frame_count: if frame { points.len() } else { 0 },
        mean_ms: (!points.is_empty()).then(|| durations.iter().sum::<f64>() / points.len() as f64),
        p50_ms: if frame {
            nearest_rank(&durations, 0.50)
        } else {
            None
        },
        p95_ms: if frame {
            nearest_rank(&durations, 0.95)
        } else {
            None
        },
        p99_ms: if frame {
            nearest_rank(&durations, 0.99)
        } else {
            None
        },
        low_1pct_fps: if frame && interval {
            crate::model::low_fps_from_frame_times(&durations, 0.01)
        } else {
            None
        },
        low_01pct_fps: if frame && interval {
            crate::model::low_fps_from_frame_times(&durations, 0.001)
        } else {
            None
        },
        fps: (frame && interval && covered > 0.0).then(|| points.len() as f64 * 1000.0 / covered),
        max_ms: durations.last().copied(),
        covered_duration_ms: covered,
        budget_ms: budget,
        budget_breaches: breaches,
        budget_breach_pct: (!points.is_empty())
            .then(|| breaches as f64 / points.len() as f64 * 100.0),
        histogram,
    }
}

fn reduce_frames(points: &mut Vec<FramePoint>) {
    if points.len() <= DISPLAY_POINTS {
        return;
    }
    let bucket = points.len().div_ceil(DISPLAY_POINTS / 4);
    let mut keep = BTreeSet::from([0, points.len() - 1]);
    for (offset, chunk) in points.chunks(bucket).enumerate() {
        let base = offset * bucket;
        if let Some((i, _)) = chunk
            .iter()
            .enumerate()
            .max_by(|a, b| a.1.duration_ms.total_cmp(&b.1.duration_ms))
        {
            keep.insert(base + i);
        }
        if let Some((i, _)) = chunk
            .iter()
            .enumerate()
            .min_by(|a, b| a.1.duration_ms.total_cmp(&b.1.duration_ms))
        {
            keep.insert(base + i);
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
