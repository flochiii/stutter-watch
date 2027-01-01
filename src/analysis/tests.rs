use super::render::localized_metric_name;
use super::*;
use std::path::Path;

#[test]
fn frame_observation_working_set_interns_series_labels_and_uses_compact_rows() {
    let mut input = CompactObservationSeries::default();
    let first = input.intern_jank_type("JankAppDeadlineMissed");
    let second = input.intern_jank_type("JankAppDeadlineMissed");
    assert_eq!(first, second);
    assert_eq!(input.jank_types.len(), 1);
    assert!(std::mem::size_of::<CompactObservation>() < std::mem::size_of::<FrameObservation>());

    let observations = (1..=32).map(|index| FrameObservation {
        timestamp_ms: index as f64 * 16.0,
        duration_ms: 16.0,
        source: "frame_timeline_shared_provenance".into(),
        stream_id: Some("stream-shared".into()),
        jank_type: Some("JankAppDeadlineMissed".into()),
        completeness: FrameCompleteness::Complete,
        ..Default::default()
    });
    let records = vec![Record::Sample(Box::new(Sample {
        frames: Frames {
            observations: observations.collect(),
            ..Default::default()
        },
        ..Default::default()
    }))];
    let result = analyze_records(&records, &AnalysisOptions::default()).unwrap();
    let series = &result.series[0];
    assert_eq!(series.source, "frame_timeline_shared_provenance");
    assert_eq!(series.stream_id.as_deref(), Some("stream-shared"));
    assert!(
        series
            .points
            .iter()
            .all(|point| point.jank_type.as_deref() == Some("JankAppDeadlineMissed"))
    );
    assert_eq!(
        result
            .findings
            .iter()
            .filter(|finding| finding.category == "frame_classification")
            .count(),
        32
    );
}

fn capture(durations: &[f64]) -> Vec<Record> {
    let mut timestamp = 0.0;
    let observations = durations
        .iter()
        .map(|duration| {
            timestamp += duration;
            FrameObservation {
                timestamp_ms: timestamp,
                duration_ms: *duration,
                source: "synthetic".into(),
                completeness: FrameCompleteness::Complete,
                ..Default::default()
            }
        })
        .collect();
    vec![Record::Sample(Box::new(Sample {
        frames: Frames {
            observations,
            ..Default::default()
        },
        ..Default::default()
    }))]
}
#[test]
fn nearest_rank_lows_budget_and_coverage_use_the_full_population() {
    let mut durations = vec![10.0; 998];
    durations.extend([20.0, 100.0]);
    let result = analyze_records(&capture(&durations), &AnalysisOptions::default()).unwrap();
    let stats = result.frame_statistics.unwrap();
    assert_eq!(stats.p50_ms, Some(10.0));
    assert_eq!(stats.p99_ms, Some(10.0));
    assert!((stats.low_1pct_fps.unwrap() - 50.0).abs() < 0.0001);
    assert_eq!(stats.low_01pct_fps, Some(10.0));
    assert_eq!(stats.budget_breaches, 2);
    assert!((stats.fps.unwrap() - 1000.0 * 1000.0 / 10100.0).abs() < 0.0001);
}
#[test]
fn legacy_aggregate_samples_do_not_become_frames_or_percentile_lows() {
    let records = vec![Record::Sample(Box::new(Sample {
        ts_ms: 1000,
        frames: Frames {
            frame_time_ms: Some(10.0),
            low_1pct_fps: Some(50.0),
            fps: Some(100.0),
            ..Default::default()
        },
        ..Default::default()
    }))];
    let result = analyze_records(&records, &AnalysisOptions::default()).unwrap();
    assert_eq!(result.frame_count, 0);
    assert!(result.frame_statistics.is_none());
    assert!(result.series[0].statistics.p95_ms.is_none());
    assert!(result.series[0].statistics.fps.is_none());
}
#[test]
fn duplicates_gaps_kinds_and_streams_are_not_collapsed() {
    let mut records = capture(&[10.0, 10.0, 10.0]);
    if let Record::Sample(sample) = &mut records[0] {
        let mut duplicate = sample.frames.observations[1].clone();
        sample.frames.observations.push(duplicate.clone());
        duplicate.timestamp_ms = 100.0;
        sample.frames.observations.push(duplicate.clone());
        duplicate.kind = FrameKind::WorkDuration;
        sample.frames.observations.push(duplicate.clone());
        duplicate.kind = FrameKind::PresentInterval;
        duplicate.stream_id = Some("other".into());
        sample.frames.observations.push(duplicate);
    }
    let result = analyze_records(&records, &AnalysisOptions::default()).unwrap();
    assert!(result.frame_statistics.is_none());
    assert_eq!(result.series.len(), 3);
    let main = result
        .series
        .iter()
        .find(|s| s.kind == FrameKind::PresentInterval && s.stream_id.is_none())
        .unwrap();
    assert_eq!(main.duplicate_count, 1);
    assert_eq!(main.points.last().unwrap().gap_before_ms, Some(60.0));
    assert_eq!(main.statistics.fps, Some(40.0));
    let filtered = analyze_records(
        &records,
        &AnalysisOptions {
            stream_id: Some("other".into()),
            ..Default::default()
        },
    )
    .unwrap();
    assert!(filtered.frame_statistics.is_some());
}
#[test]
fn clocks_correlation_and_throttle_evidence_are_explicit() {
    let mut records = capture(&[40.0]);
    if let Record::Sample(sample) = &mut records[0] {
        sample.ts_ms = 1_000_000;
        sample.cpu.usage_pct = Some(99.0);
    }
    let result = analyze_records(&records, &AnalysisOptions::default()).unwrap();
    assert!(result.warnings.iter().any(|s| s.contains("synchronized")));
    assert!(
        !result
            .findings
            .iter()
            .any(|f| f.level == EvidenceLevel::Correlated)
    );
    let mut a = Sample {
        ts_ms: 2000,
        interval_ms: 1000,
        ..Default::default()
    };
    a.cpu.cores.push(Core {
        frequency_mhz: Some(3000.0),
        ..Default::default()
    });
    let mut b = a.clone();
    b.ts_ms = 3000;
    b.cpu.cores[0].frequency_mhz = Some(1000.0);
    let result = analyze_records(
        &[Record::Sample(Box::new(a)), Record::Sample(Box::new(b))],
        &AnalysisOptions::default(),
    )
    .unwrap();
    assert!(
        result
            .findings
            .iter()
            .any(|f| f.level == EvidenceLevel::Insufficient && f.category == "frequency")
    );
    assert!(!result.findings.iter().any(|f| f.category == "thermal"));
}
#[test]
fn regions_comparisons_spread_and_markdown_remain_honest_and_private() {
    let options = AnalysisOptions {
        start_ms: Some(10.0),
        end_ms: Some(30.0),
        metadata: Some(CaptureMetadata {
            name: "PRIVATE TITLE".into(),
            target: "PRIVATE PROCESS".into(),
            ..Default::default()
        }),
        ..Default::default()
    };
    let before = analyze_records(&capture(&[10.0, 10.0, 10.0, 50.0]), &options).unwrap();
    assert_eq!(before.frame_count, 2);
    assert!(!before.markdown().contains("PRIVATE"));
    let after = analyze_records(
        &capture(&[20.0, 20.0]),
        &AnalysisOptions {
            target_fps: 120.0,
            ..Default::default()
        },
    )
    .unwrap();
    let comparison = compare(&before, &after);
    assert_eq!(comparison.metrics["p50_ms"].absolute_change, Some(10.0));
    assert_eq!(
        comparison.metrics["p50_ms"].relative_change_pct,
        Some(100.0)
    );
    assert!(!comparison.markdown().contains("PRIVATE"));
    let summary = summarize_runs(&[before, after]);
    assert_eq!(summary.metrics["p50_ms"].median, 15.0);
}
#[test]
fn downsampled_timelines_preserve_extrema_and_gap_edges() {
    let mut points: Vec<_> = (0..10000)
        .map(|n| TimelinePoint {
            timestamp_ms: n as f64,
            metrics: BTreeMap::from([("cpu_pct".into(), if n == 1234 { 99.0 } else { 1.0 })]),
            gap_before_ms: (n == 5555).then_some(5000.0),
            ..Default::default()
        })
        .collect();
    reduce_timeline(&mut points);
    assert!(points.len() <= DISPLAY_POINTS + 2);
    assert!(points.iter().any(|p| p.metrics["cpu_pct"] == 99.0));
    assert!(points.iter().any(|p| p.timestamp_ms == 5554.0));
    assert!(points.iter().any(|p| p.timestamp_ms == 5555.0));
}
#[test]
fn cumulative_provider_loss_is_counted_once_and_anchored_clocks_stay_relative() {
    let mut records = capture(&[10.0]);
    if let Record::Sample(sample) = &mut records[0] {
        sample.ts_ms = 1000;
        sample.interval_ms = 1000;
        sample.frames.events_lost = 7;
        sample.frames.observations[0].lost_events = 7;
        sample.dpc.events_lost = 3;
        sample.diagnostics = Some(Diagnostics {
            hard_faults: HardFaults {
                lost_events: 3,
                ..Default::default()
            },
            ..Default::default()
        });
        let mut later = sample.clone();
        later.ts_ms = 2000;
        later.frames.observations[0].lost_events = 0;
        later.frames.observations[0].timestamp_ms = 20.0;
        later.diagnostics.as_mut().unwrap().hard_faults.lost_events = 0;
        records.push(Record::Sample(later));
    }
    let result = analyze_records(&records, &Default::default()).unwrap();
    assert_eq!(result.source_loss, 10);
    assert_eq!(result.completeness, FrameCompleteness::Partial);
    let anchored = vec![Record::Sample(Box::new(Sample {
        frames: Frames {
            observations: vec![FrameObservation {
                timestamp_ms: 5000.0,
                time_basis: FrameTimeBasis::Monotonic,
                utc_anchor_ms: Some(1_000_000),
                duration_ms: 20.0,
                source: "synthetic".into(),
                ..Default::default()
            }],
            ..Default::default()
        },
        ..Default::default()
    }))];
    let result = analyze_records(&anchored, &Default::default()).unwrap();
    assert_eq!(result.series[0].points[0].timestamp_ms, 20.0);
    assert_eq!(
        result.series[0].original_time_basis,
        FrameTimeBasis::Monotonic
    );
}
#[test]
fn zero_work_is_valid_but_zero_intervals_and_oversized_lines_are_rejected() {
    let mut records = capture(&[10.0]);
    if let Record::Sample(sample) = &mut records[0] {
        sample.frames.observations[0].kind = FrameKind::WorkDuration;
        sample.frames.observations[0].duration_ms = 0.0;
    }
    assert_eq!(
        analyze_records(&records, &Default::default())
            .unwrap()
            .series[0]
            .statistics
            .mean_ms,
        Some(0.0)
    );
    if let Record::Sample(sample) = &mut records[0] {
        sample.frames.observations[0].kind = FrameKind::PresentInterval;
    }
    assert!(analyze_records(&records, &Default::default()).is_err());
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("too-large.swlog");
    write_swlog(&path, &[" ".repeat(MAX_LINE as usize + 1)]);
    assert!(analyze(&path, &Default::default()).is_err());
}

fn write_swlog(path: &Path, lines: &[String]) {
    use std::io::Write;
    let file = std::fs::File::create(path).unwrap();
    let root = path.parent().unwrap();
    let mut encoder = crate::storage::SwlogWriter::new(file, root);
    for line in lines {
        writeln!(encoder, "{line}").unwrap();
    }
    encoder.finish().unwrap();
}

#[test]
fn corrupt_json_in_the_middle_is_skipped() {
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("mid_corrupt.swlog");
    let rec1 = serde_json::to_string(&capture(&[10.0])[0]).unwrap();
    let rec2 = serde_json::to_string(&capture(&[12.0])[0]).unwrap();
    write_swlog(&path, &[rec1, "{not valid json".into(), rec2]);
    let result = analyze(&path, &Default::default()).unwrap();
    assert_eq!(result.frame_count, 2);
    assert_eq!(result.corrupt_lines, 1);
    assert_eq!(result.records_read, 2);
    assert!(result.warnings.iter().any(|w| w.contains("unreadable")));
}

#[test]
fn truncated_swlog_segment_keeps_preceding_chunks() {
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("truncated.swlog");
    let rec = serde_json::to_string(&capture(&[10.0])[0]).unwrap();
    let lines: Vec<String> = (0..50).map(|_| rec.clone()).collect();
    {
        use std::io::Write;
        let file = std::fs::File::create(&path).unwrap();
        let mut encoder = crate::storage::SwlogWriter::with_chunk_size(file, temp.path(), 1024);
        for line in &lines {
            writeln!(encoder, "{line}").unwrap();
        }
        encoder.finish().unwrap();
    }
    let mut bytes = std::fs::read(&path).unwrap();
    bytes.truncate(bytes.len().saturating_sub(16));
    std::fs::write(&path, bytes).unwrap();
    let result = analyze(&path, &Default::default()).unwrap();
    assert!(result.frame_count > 0);
    assert_eq!(result.segments_failed, 1);
    assert!(result.warnings.iter().any(|w| w.contains("segment")));
}

#[test]
fn strict_mode_reports_the_file_and_line() {
    let temp = tempfile::tempdir().unwrap();
    let corrupt_path = temp.path().join("strict_corrupt.swlog");
    let rec = serde_json::to_string(&capture(&[10.0])[0]).unwrap();
    write_swlog(&corrupt_path, &[rec.clone(), "{bad".into(), rec.clone()]);
    let err =
        analyze_many_strict(std::slice::from_ref(&corrupt_path), &Default::default()).unwrap_err();
    assert!(
        err.to_string()
            .contains(&corrupt_path.display().to_string())
    );

    let trunc_path = temp.path().join("strict_trunc.swlog");
    let lines: Vec<String> = (0..50).map(|_| rec.clone()).collect();
    write_swlog(&trunc_path, &lines);
    let mut bytes = std::fs::read(&trunc_path).unwrap();
    bytes.truncate(bytes.len().saturating_sub(16));
    std::fs::write(&trunc_path, bytes).unwrap();
    let err =
        analyze_many_strict(std::slice::from_ref(&trunc_path), &Default::default()).unwrap_err();
    assert!(err.to_string().contains(&trunc_path.display().to_string()));
}

#[test]
fn oversized_line_is_skipped_and_reading_continues() {
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("oversized_mid.swlog");
    let rec1 = serde_json::to_string(&capture(&[10.0])[0]).unwrap();
    let rec2 = serde_json::to_string(&capture(&[12.0])[0]).unwrap();
    let big = "x".repeat(MAX_LINE as usize + 64);
    write_swlog(&path, &[rec1, big, rec2]);
    let result = analyze(&path, &Default::default()).unwrap();
    assert_eq!(result.frame_count, 2);
    assert_eq!(result.corrupt_lines, 1);
}

#[test]
fn blank_file_reports_no_readable_records() {
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("blank.swlog");
    write_swlog(&path, &["   ".into(), "\t".into(), "  ".into()]);
    let stats = read_records_tolerant(&path, |_| {}).unwrap();
    assert_eq!(stats.records, 0);
    assert_eq!(stats.corrupt_lines, 0);
    let err = analyze(&path, &Default::default()).unwrap_err();
    assert!(err.to_string().contains("No readable capture records"));
}

#[test]
fn legacy_analysis_json_still_deserializes() {
    let legacy = serde_json::json!({
        "schema_version": 1,
        "timestamp_basis": "capture_relative_ms_per_clock_domain",
        "target_fps": 60.0,
        "metadata": {
            "name": "",
            "target": "",
            "notes": "",
            "scenes": [],
            "hardware": "",
            "os": "",
            "driver": "",
            "power_mode": ""
        },
        "sample_count": 0,
        "frame_count": 0,
        "duration_ms": 0.0,
        "frame_statistics": null,
        "series": [],
        "timeline": [],
        "findings": [],
        "warnings": [],
        "limitations": [],
        "source_loss": 0,
        "completeness": "unknown"
    });
    let parsed: AnalysisResult = serde_json::from_value(legacy).unwrap();
    assert_eq!(parsed.records_read, 0);
    assert_eq!(parsed.corrupt_lines, 0);
    assert_eq!(parsed.segments_read, 0);
    assert_eq!(parsed.segments_failed, 0);
    let roundtrip = serde_json::to_value(&parsed).unwrap();
    assert!(roundtrip.get("records_read").is_some());
    assert!(roundtrip.get("corrupt_lines").is_some());
    assert!(roundtrip.get("segments_read").is_some());
    assert!(roundtrip.get("segments_failed").is_some());
}

#[test]
fn missing_file_is_an_error_and_partial_last_line_is_corruption() {
    let temp = tempfile::tempdir().unwrap();
    let missing = temp.path().join("does_not_exist.swlog");
    assert!(read_records_tolerant(&missing, |_| {}).is_err());

    let partial = temp.path().join("no_newline.swlog");
    let rec = serde_json::to_string(&capture(&[10.0])[0]).unwrap();
    write_swlog(&partial, &[rec, "{\"incomplete\":".into()]);
    let stats = read_records_tolerant(&partial, |_| {}).unwrap();
    assert_eq!(stats.records, 1);
    assert_eq!(stats.corrupt_lines, 1);
    assert!(!stats.truncated);
}

#[test]
fn clean_report_markdown_is_unchanged() {
    let result = analyze_records(&capture(&[10.0, 20.0]), &Default::default()).unwrap();
    let golden = "\
# Capture analysis

Schema: 1. Target: 60.0 FPS. Telemetry samples: 1. Observed frame intervals: 2.

| Metric | Value |
| --- | ---: |
| Observed FPS | 66.667 |
| p50 (ms) | 10.000 |
| p95 (ms) | 20.000 |
| p99 (ms) | 20.000 |
| 1% low (full window, FPS) | 50.000 |
| 0.1% low (full window, FPS) | 50.000 |
| Budget breaches (%) | 50.000 |

Per-series observations (work durations do not measure presentation or display cadence):

| Source | Kind | Sampling | N | Mean (ms) | p95 (ms) | Max (ms) | FPS |
| --- | --- | --- | ---: | ---: | ---: | ---: | ---: |
| frame_provider | PresentInterval | PerFrame | 2 | 15.000 | 20.000 | 20.000 | 66.667 |

Duration histogram of selected observations:

| Duration (ms) | Count |
| --- | ---: |
| 0.000 to <4.000 | 0 |
| 4.000 to <8.000 | 0 |
| 8.000 to <16.000 | 1 |
| 16.000 to <20.000 | 0 |
| 20.000 to <33.333 | 1 |
| 33.333 to <50.000 | 0 |
| 50.000 to <100.000 | 0 |
| 100.000 to <250.000 | 0 |
| 250.000+ | 0 |

Source loss: 0. Completeness: Complete.

- Resource peaks and temporal correlations are evidence for investigation, not proof of a root cause.

---
Captured locally with Stutter Watch (no hooks, GPLv3)
";
    assert_eq!(result.markdown(), golden);
}

#[test]
fn legacy_file_without_marker_treats_loss_as_unknown() {
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("legacy.swlog");
    let rec = serde_json::to_string(&capture(&[10.0, 20.0])[0]).unwrap();
    write_swlog(&path, &[rec]);

    let result = analyze(&path, &Default::default()).unwrap();
    assert!(!result.loss_counters_known);
    assert!(result.record_schema_versions.is_empty());
    assert_eq!(result.corrupt_lines, 0);
    assert!(result.limitations.iter().any(|l| {
        l == "This capture predates the record format marker; loss counters are treated as unknown."
    }));
    let md = result.markdown();
    assert!(md.contains("Source loss: unknown. Completeness: Unknown."));
    assert!(!md.contains("Source loss: 0"));
}

#[test]
fn marked_file_reports_known_loss_counters_and_unchanged_markdown() {
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("marked.swlog");
    let marker = serde_json::to_string(&format_marker()).unwrap();
    let rec = serde_json::to_string(&capture(&[10.0, 20.0])[0]).unwrap();
    write_swlog(&path, &[marker, rec]);

    let result = analyze(&path, &Default::default()).unwrap();
    assert!(result.loss_counters_known);
    assert_eq!(result.record_schema_versions, vec![RECORD_SCHEMA_VERSION]);
    let md = result.markdown();
    assert!(md.contains("Source loss: 0. Completeness: Complete."));
}

#[test]
fn newer_format_version_warns_and_treats_loss_as_unknown() {
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("future.swlog");
    let marker = serde_json::to_string(&Record::Format {
        schema_version: 99,
        app_version: "9.9.9".into(),
    })
    .unwrap();
    let rec = serde_json::to_string(&capture(&[10.0, 20.0])[0]).unwrap();
    write_swlog(&path, &[marker, rec]);

    let result = analyze(&path, &Default::default()).unwrap();
    assert!(!result.loss_counters_known);
    assert_eq!(result.record_schema_versions, vec![99]);
    assert!(
        result
            .warnings
            .iter()
            .any(|w| { w == "The capture was written by a newer record format (version 99)." })
    );
}

#[test]
fn multiple_format_markers_in_single_file_detect_newer_version() {
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("multi-format.swlog");
    let marker_v1 = serde_json::to_string(&format_marker()).unwrap();
    let marker_v99 = serde_json::to_string(&Record::Format {
        schema_version: 99,
        app_version: "9.9.9".into(),
    })
    .unwrap();
    let rec = serde_json::to_string(&capture(&[10.0, 20.0])[0]).unwrap();
    write_swlog(&path, &[marker_v1, rec.clone(), marker_v99, rec]);

    for result in [
        analyze(&path, &Default::default()).unwrap(),
        analyze_many_strict(std::slice::from_ref(&path), &Default::default()).unwrap(),
    ] {
        assert!(!result.loss_counters_known);
        assert_eq!(result.record_schema_versions, vec![1, 99]);
        assert!(
            result
                .warnings
                .iter()
                .any(|w| { w == "The capture was written by a newer record format (version 99)." })
        );
    }
}

#[test]
fn zero_format_version_warns_and_treats_loss_as_unknown() {
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("zero-format.swlog");
    let marker_v0 = serde_json::to_string(&Record::Format {
        schema_version: 0,
        app_version: "0.0.0".into(),
    })
    .unwrap();
    let rec = serde_json::to_string(&capture(&[10.0, 20.0])[0]).unwrap();
    write_swlog(&path, &[marker_v0, rec]);

    let result = analyze(&path, &Default::default()).unwrap();
    assert!(!result.loss_counters_known);
    assert_eq!(result.record_schema_versions, vec![0]);
    assert!(
        result
            .warnings
            .iter()
            .any(|w| { w == "The capture uses an unsupported record format (version 0)." })
    );
}

#[test]
fn analyze_many_mixed_segments_treat_loss_as_unknown() {
    let temp = tempfile::tempdir().unwrap();
    let marked = temp.path().join("marked.swlog");
    let legacy = temp.path().join("legacy.swlog");
    let newer = temp.path().join("newer.swlog");

    let marker_v1 = serde_json::to_string(&format_marker()).unwrap();
    let marker_v99 = serde_json::to_string(&Record::Format {
        schema_version: 99,
        app_version: "9.9.9".into(),
    })
    .unwrap();
    let rec = serde_json::to_string(&capture(&[10.0, 20.0])[0]).unwrap();

    write_swlog(&marked, &[marker_v1, rec.clone()]);
    write_swlog(&legacy, std::slice::from_ref(&rec));
    write_swlog(&newer, &[marker_v99, rec]);

    let mixed_legacy = analyze_many(&[marked.clone(), legacy], &Default::default()).unwrap();
    assert!(!mixed_legacy.loss_counters_known);
    assert_eq!(mixed_legacy.record_schema_versions, vec![1]);
    assert!(mixed_legacy.limitations.iter().any(|l| {
        l == "This capture predates the record format marker; loss counters are treated as unknown."
    }));

    let mixed_newer = analyze_many(&[marked, newer], &Default::default()).unwrap();
    assert!(!mixed_newer.loss_counters_known);
    assert_eq!(mixed_newer.record_schema_versions, vec![1, 99]);
    assert!(
        mixed_newer
            .warnings
            .iter()
            .any(|w| { w == "The capture was written by a newer record format (version 99)." })
    );
}

#[test]
fn report_and_locale_labels_specify_windows() {
    let result = analyze_records(&capture(&[10.0, 20.0]), &Default::default()).unwrap();
    let md = render_markdown(&result);
    assert!(md.contains("1% low (full window, FPS)"));
    assert!(md.contains("0.1% low (full window, FPS)"));

    assert_eq!(
        localized_metric_name("low_1pct_fps", "en"),
        "1% low (full window, FPS)"
    );
    assert_eq!(
        localized_metric_name("low_01pct_fps", "en"),
        "0.1% low (full window, FPS)"
    );
    assert_eq!(
        localized_metric_name("low_1pct_fps", "uk"),
        "1% low (усе вікно, FPS)"
    );
    assert_eq!(
        localized_metric_name("low_1pct_fps", "ru"),
        "1% low (всё окно, FPS)"
    );

    let en: serde_json::Value =
        serde_json::from_str(include_str!("../../locales/en.json")).unwrap();
    let ru: serde_json::Value =
        serde_json::from_str(include_str!("../../locales/ru.json")).unwrap();
    let uk: serde_json::Value =
        serde_json::from_str(include_str!("../../locales/uk.json")).unwrap();
    assert!(en["hud_show_1pct"].as_str().unwrap().contains("(2s)"));
    assert!(ru["hud_show_1pct"].as_str().unwrap().contains("(2 с)"));
    assert!(uk["hud_show_1pct"].as_str().unwrap().contains("(2 с)"));
}

#[test]
fn summary_and_lossless_agree_on_timeline_extrema_for_shared_metrics() {
    let samples = [
        Sample {
            ts_ms: 10_000,
            elapsed_ms: 0,
            interval_ms: 500,
            collection_ms: 1.5,
            cpu: Cpu {
                usage_pct: Some(25.0),
                ..Default::default()
            },
            memory: Memory {
                total_bytes: 1_000,
                used_bytes: 400,
                available_bytes: 600,
                ..Default::default()
            },
            dpc: Dpc {
                interrupt_pct: Some(1.0),
                ..Default::default()
            },
            frames: Frames {
                fps: Some(120.0),
                frame_time_ms: Some(8.3),
                max_frame_time_ms: Some(12.0),
                ..Default::default()
            },
            ..Default::default()
        },
        Sample {
            ts_ms: 10_500,
            elapsed_ms: 500,
            interval_ms: 500,
            collection_ms: 3.0,
            cpu: Cpu {
                usage_pct: Some(85.0),
                ..Default::default()
            },
            memory: Memory {
                total_bytes: 1_000,
                used_bytes: 700,
                available_bytes: 300,
                ..Default::default()
            },
            dpc: Dpc {
                interrupt_pct: Some(6.0),
                ..Default::default()
            },
            frames: Frames {
                fps: Some(60.0),
                frame_time_ms: Some(16.6),
                max_frame_time_ms: Some(33.0),
                ..Default::default()
            },
            ..Default::default()
        },
        Sample {
            ts_ms: 11_000,
            elapsed_ms: 1000,
            interval_ms: 500,
            collection_ms: 2.0,
            cpu: Cpu {
                usage_pct: Some(50.0),
                ..Default::default()
            },
            memory: Memory {
                total_bytes: 1_000,
                used_bytes: 550,
                available_bytes: 450,
                ..Default::default()
            },
            dpc: Dpc {
                interrupt_pct: Some(2.5),
                ..Default::default()
            },
            frames: Frames {
                fps: Some(90.0),
                frame_time_ms: Some(11.1),
                max_frame_time_ms: Some(18.0),
                ..Default::default()
            },
            ..Default::default()
        },
    ];

    let lossless_records: Vec<Record> = samples
        .iter()
        .cloned()
        .map(|s| Record::Sample(Box::new(s)))
        .collect();
    let lossless = analyze_records(&lossless_records, &AnalysisOptions::default()).unwrap();

    let sample_refs: Vec<&Sample> = samples.iter().collect();
    let summary = crate::storage::summarize(&sample_refs).unwrap();
    let summarized = analyze_records(
        &[Record::Summary(Box::new(summary))],
        &AnalysisOptions::default(),
    )
    .unwrap();

    let extrema = |timeline: &[TimelinePoint], key: &str| -> (f64, f64) {
        let mut min = f64::INFINITY;
        let mut max = f64::NEG_INFINITY;
        for pt in timeline {
            if let Some(&v) = pt.metrics.get(key) {
                min = min.min(v);
                max = max.max(v);
            }
        }
        (min, max)
    };

    for key in [
        MetricKey::CpuPct,
        MetricKey::RamUsedPct,
        MetricKey::SampledFrameTimeMs,
        MetricKey::SampledMaxFrameTimeMs,
        MetricKey::ReportedFps,
        MetricKey::IsrPct,
    ] {
        let (l_min, l_max) = extrema(&lossless.timeline, key.as_str());
        let (s_min, s_max) = extrema(&summarized.timeline, key.as_str());
        assert_eq!(
            (l_min, l_max),
            (s_min, s_max),
            "mismatch for {}",
            key.as_str()
        );
    }
}

#[test]
fn summary_reads_legacy_metric_aliases() {
    let mut metrics = BTreeMap::new();
    metrics.insert(
        "frame_time_ms".into(),
        Stats {
            count: 2,
            min_value_ts_ms: 1000,
            max_value_ts_ms: 2000,
            min: 10.0,
            avg: 15.0,
            p95: 20.0,
            max: 20.0,
        },
    );
    metrics.insert(
        "interrupt_pct".into(),
        Stats {
            count: 2,
            min_value_ts_ms: 1000,
            max_value_ts_ms: 2000,
            min: 1.0,
            avg: 2.0,
            p95: 3.0,
            max: 3.0,
        },
    );
    metrics.insert(
        "fps".into(),
        Stats {
            count: 2,
            min_value_ts_ms: 2000,
            max_value_ts_ms: 1000,
            min: 50.0,
            avg: 75.0,
            p95: 100.0,
            max: 100.0,
        },
    );
    let summary = Summary {
        start_ms: 1000,
        end_ms: 2000,
        samples: 2,
        metrics,
        top_cpu: Vec::new(),
        top_memory: Vec::new(),
        top_io: Vec::new(),
        gpu_transitions: Vec::new(),
        boot: Boot::default(),
        capabilities: Vec::new(),
    };
    let result = analyze_records(
        &[Record::Summary(Box::new(summary))],
        &AnalysisOptions::default(),
    )
    .unwrap();
    assert!(
        result
            .limitations
            .iter()
            .any(|l| l.contains("Summary records contain aggregate samples"))
    );
    assert!(result.series.is_empty());
    assert_eq!(
        result.timeline[0]
            .metrics
            .get(MetricKey::SampledMaxFrameTimeMs.as_str())
            .copied(),
        Some(10.0)
    );
    assert_eq!(
        result.timeline[1]
            .metrics
            .get(MetricKey::SampledMaxFrameTimeMs.as_str())
            .copied(),
        Some(20.0)
    );
    assert_eq!(
        result.timeline[1]
            .metrics
            .get(MetricKey::IsrPct.as_str())
            .copied(),
        Some(3.0)
    );
    assert_eq!(
        result.timeline[0]
            .metrics
            .get(MetricKey::ReportedFps.as_str())
            .copied(),
        Some(100.0)
    );
}
