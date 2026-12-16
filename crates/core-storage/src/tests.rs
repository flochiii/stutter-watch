use super::*;
use crate::index::read_segment_index_map;

fn test_config(logs_dir: PathBuf) -> StorageConfig {
    StorageConfig {
        logs_dir,
        rotate_mb: 16,
        ordinary_budget_bytes: 500_000_000,
        retention_hours: 24,
        reserve_free_bytes: 256_000_000,
        mode: HistoryMode::Lossless,
        summary_seconds: 5,
    }
}

#[test]
fn legacy_compression_verifies_exact_bytes_and_preserves_age_and_protection() {
    let directory = tempfile::tempdir().unwrap();
    fs::create_dir(directory.path().join("incidents")).unwrap();
    let source = directory.path().join("incidents/incident-legacy.jsonl");
    let record = Record::Incident(Incident {
        id: "legacy".into(),
        triggers: vec![Trigger {
            reason: "manual_mark".into(),
            ts_ms: 1,
            foreground: Foreground::default(),
        }],
        ..Default::default()
    });
    let data = serde_json::to_string(&record).unwrap() + "\n  \n";
    fs::write(&source, &data).unwrap();
    File::options()
        .write(true)
        .open(&source)
        .unwrap()
        .set_modified(SystemTime::now() - Duration::from_secs(10 * 86400))
        .unwrap();
    let modified = fs::metadata(&source).unwrap().modified().unwrap();
    let result = compress_history(directory.path()).unwrap();
    assert_eq!(result.files, 1);
    assert!(!source.exists());
    let target = source.with_extension("jsonl.lz4");
    let mut restored = String::new();
    decoded_reader(&target)
        .unwrap()
        .read_to_string(&mut restored)
        .unwrap();
    assert_eq!(restored, data);
    assert_eq!(fs::metadata(&target).unwrap().modified().unwrap(), modified);
    assert!(is_protected(directory.path(), &target));
    assert_eq!(incident_header(&target).unwrap().id, "legacy");
    assert_eq!(compress_history(directory.path()).unwrap().files, 0);
}
#[test]
fn compression_never_removes_original_when_existing_archive_does_not_match() {
    let directory = tempfile::tempdir().unwrap();
    let source = directory.path().join("stutter-old.jsonl");
    let target = source.with_extension("jsonl.lz4");
    fs::write(&source, b"original recording\n").unwrap();
    fs::write(&target, b"not a valid compressed recording").unwrap();
    assert!(compress_history(directory.path()).is_err());
    assert_eq!(fs::read(&source).unwrap(), b"original recording\n");
    assert_eq!(
        fs::read(&target).unwrap(),
        b"not a valid compressed recording"
    );
}
fn records(path: &Path) -> Vec<Record> {
    let mut rows = Vec::new();
    let reader = BufReader::new(decoded_reader(path).unwrap());
    for line in reader.lines() {
        let line = line.unwrap();
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let record: Record = serde_json::from_str(trimmed).unwrap();
        if !matches!(record, Record::Format { .. }) {
            rows.push(record);
        }
    }
    rows
}
fn samples() -> Vec<Arc<Sample>> {
    (0..120)
        .map(|i| {
            Arc::new(Sample {
                ts_ms: 1_000_000 + i * 500,
                elapsed_ms: i * 500,
                cpu: Cpu {
                    usage_pct: Some(if i == 73 {
                        250.1234567890123
                    } else {
                        f64::from_bits(0x3fd5555555555555)
                    }),
                    ..Default::default()
                },
                ..Default::default()
            })
        })
        .collect()
}
#[test]
fn legacy_manual_dumps_are_also_protected() {
    let temp = tempfile::tempdir().unwrap();
    std::fs::create_dir(temp.path().join("incidents")).unwrap();
    let path = temp.path().join("incidents/incident-old.jsonl");
    let header = Record::Incident(Incident {
        triggers: vec![Trigger {
            ts_ms: 1,
            reason: "manual_mark".into(),
            foreground: Foreground::default(),
        }],
        ..Default::default()
    });
    fs::write(&path, serde_json::to_string(&header).unwrap() + "\n").unwrap();
    File::options()
        .write(true)
        .open(&path)
        .unwrap()
        .set_modified(SystemTime::now() - Duration::from_secs(365 * 86400))
        .unwrap();
    let mut store = Storage::new(&test_config(temp.path().into())).unwrap();
    store.max_bytes = 1;
    store.maintain().unwrap();
    assert!(path.exists());
    assert!(store.usage.protected_bytes > 0);
    assert_eq!(store.usage.ordinary_bytes, 0);
}
#[test]
fn lossless_round_trip_preserves_every_selected_value_and_timestamp() {
    let tmp = tempfile::tempdir().unwrap();
    let mut store = Storage::new(&test_config(tmp.path().into())).unwrap();
    let original = samples();
    store.flush_samples(&original).unwrap();
    let decoded: Vec<_> = managed_files(tmp.path())
        .unwrap()
        .iter()
        .flat_map(|(p, _, _)| records(p))
        .collect();
    assert_eq!(decoded.len(), original.len());
    for (record, sample) in decoded.into_iter().zip(original) {
        let Record::Sample(decoded) = record else {
            panic!()
        };
        assert_eq!(decoded.ts_ms, sample.ts_ms);
        assert_eq!(
            decoded.cpu.usage_pct.unwrap().to_bits(),
            sample.cpu.usage_pct.unwrap().to_bits()
        );
    }
}
#[test]
fn summary_mode_keeps_short_peaks_counts_and_peak_time() {
    let tmp = tempfile::tempdir().unwrap();
    let mut config = test_config(tmp.path().into());
    config.mode = HistoryMode::Summary;
    let mut store = Storage::new(&config).unwrap();
    store.flush_samples(&samples()).unwrap();
    let rows: Vec<_> = managed_files(tmp.path())
        .unwrap()
        .iter()
        .flat_map(|(p, _, _)| records(p))
        .collect();
    assert_eq!(rows.len(), 12);
    let mut counts = 0;
    let mut peak = 0.0f64;
    let mut peak_ts = 0;
    for row in rows {
        let Record::Summary(s) = row else { panic!() };
        let cpu = &s.metrics[MetricKey::CpuPct.as_str()];
        counts += cpu.count;
        if cpu.max > peak {
            peak = cpu.max;
            peak_ts = cpu.max_value_ts_ms;
        }
        assert!(!s.metrics.contains_key(MetricKey::RamUsedBytes.as_str()));
    }
    assert_eq!(counts, 120);
    assert_eq!(peak, 250.1234567890123);
    assert_eq!(peak_ts, 1_036_500);
}
#[test]
fn manual_incident_survives_both_size_and_age_rotation() {
    let tmp = tempfile::tempdir().unwrap();
    let mut store = Storage::new(&test_config(tmp.path().into())).unwrap();
    let mut header = Incident {
        id: "manual".into(),
        protected: true,
        ..Default::default()
    };
    let samples = samples();
    let path = store.incident(&header, &samples).unwrap();
    header.complete = true;
    store.incident(&header, &samples).unwrap();
    assert!(matches!(&records(&path)[0], Record::Incident(h) if h.complete));
    File::options()
        .write(true)
        .open(&path)
        .unwrap()
        .set_modified(SystemTime::now() - Duration::from_secs(365 * 86400))
        .unwrap();
    store
        .append(&Record::Event {
            ts_ms: 1,
            name: "test".into(),
            detail: "x".repeat(70),
        })
        .unwrap();
    store.max_bytes = 1;
    store.retention = Duration::ZERO;
    store.maintain().unwrap();
    assert!(path.exists());
    assert_eq!(store.usage.ordinary_bytes, 0);
    assert!(store.usage.protected_bytes > 0);
}
#[test]
fn format_marker_is_first_line_of_each_segment() {
    let tmp = tempfile::tempdir().unwrap();
    let mut store = Storage::new(&test_config(tmp.path().into())).unwrap();
    store.rotate_bytes = 100;
    store.flush_samples(&samples()[..2]).unwrap();
    let files = managed_files(tmp.path()).unwrap();
    assert_eq!(files.len(), 2);
    for (path, _, _) in files {
        let mut first = String::new();
        BufReader::new(decoded_reader(&path).unwrap())
            .read_line(&mut first)
            .unwrap();
        assert!(
            first.starts_with("{\"type\":\"format\",\"schema_version\":1,"),
            "unexpected first line: {first}"
        );
        let parsed: Record = serde_json::from_str(&first).unwrap();
        assert!(matches!(
            parsed,
            Record::Format {
                schema_version: 1,
                ..
            }
        ));
    }
}

#[test]
fn prepared_storage_does_not_rotate_existing_captures() {
    let temp = tempfile::tempdir().unwrap();
    let mut config = test_config(temp.path().into());
    config.ordinary_budget_bytes = 1;
    let capture = temp.path().join("stutter-existing.jsonl.lz4");
    fs::write(&capture, b"existing capture survives prepare").unwrap();
    let modified = fs::metadata(&capture).unwrap().modified().unwrap();
    let prepared = Storage::open_prepared(&config).unwrap();
    assert_eq!(
        fs::read(&capture).unwrap(),
        b"existing capture survives prepare"
    );
    assert_eq!(
        fs::metadata(&capture).unwrap().modified().unwrap(),
        modified
    );
    assert!(
        managed_files(temp.path())
            .unwrap()
            .iter()
            .any(|(path, _, _)| path == &capture)
    );
    drop(prepared);
    assert!(
        capture.exists(),
        "dropping an uncommitted preparation cannot rotate captures"
    );
}
#[test]
fn independent_segments_rotate_and_keep_unrelated_files() {
    let tmp = tempfile::tempdir().unwrap();
    let mut store = Storage::new(&test_config(tmp.path().into())).unwrap();
    store.rotate_bytes = 100;
    store.flush_samples(&samples()[..3]).unwrap();
    assert_eq!(managed_files(tmp.path()).unwrap().len(), 3);
    fs::write(tmp.path().join("user.txt"), "keep").unwrap();
    store.max_bytes = 1;
    store.maintain().unwrap();
    assert!(managed_files(tmp.path()).unwrap().is_empty());
    assert!(tmp.path().join("user.txt").exists());
}
#[test]
fn reads_old_jsonl_and_rotates_old_ordinary_logs() {
    let tmp = tempfile::tempdir().unwrap();
    let path = tmp.path().join("stutter-old.jsonl");
    let mut old = serde_json::to_value(Record::Sample(Box::default())).unwrap();
    old.as_object_mut().unwrap().remove("sources");
    old.as_object_mut().unwrap().remove("interactive");
    fs::write(&path, serde_json::to_string(&old).unwrap() + "\n").unwrap();
    assert_eq!(records(&path).len(), 1);
    File::options()
        .write(true)
        .open(&path)
        .unwrap()
        .set_modified(SystemTime::now() - Duration::from_secs(8 * 86400))
        .unwrap();
    let _ = Storage::new(&test_config(tmp.path().into())).unwrap();
    assert!(!path.exists());
}
#[test]
fn full_disk_reserve_stops_writing_without_deleting_protected_data() {
    let tmp = tempfile::tempdir().unwrap();
    let mut c = test_config(tmp.path().into());
    c.reserve_free_bytes = u64::MAX / 2;
    let mut store = Storage::new(&c).unwrap();
    assert!(store.flush_samples(&samples()).is_err());
    assert!(managed_files(tmp.path()).unwrap().is_empty());
}

#[test]
fn write_segment_and_incident_maintain_segment_index_with_summary_bounds() {
    let tmp = tempfile::tempdir().unwrap();
    let mut config = test_config(tmp.path().into());
    config.mode = HistoryMode::Summary;
    config.summary_seconds = 60;
    let mut store = Storage::new(&config).unwrap();
    store.track_writes = true;

    // Write a Summary segment covering 1_000_000..=1_059_500.
    store.flush_samples(&samples()).unwrap();
    assert_eq!(store.written_files.len(), 1);
    let summary_path = store.written_files.iter().next().unwrap().clone();
    let summary_meta = fs::metadata(&summary_path).unwrap();

    // Write a protected incident covering 2_000_000..=2_005_000.
    let header = Incident {
        id: "idx-inc".into(),
        start_ms: 2_000_000,
        end_ms: 2_005_000,
        protected: true,
        complete: true,
        triggers: vec![Trigger {
            ts_ms: 2_002_000,
            reason: "manual_mark".into(),
            foreground: Foreground::default(),
        }],
        ..Default::default()
    };
    let inc_samples = vec![Arc::new(Sample {
        ts_ms: 2_001_000,
        ..Default::default()
    })];
    let inc_path = store.incident(&header, &inc_samples).unwrap();
    let inc_meta = fs::metadata(&inc_path).unwrap();

    let map = read_segment_index_map(tmp.path());
    assert_eq!(map.len(), 2);

    let summary_rel = relative_index_path(tmp.path(), &summary_path).unwrap();
    let summary_entry = &map[&summary_rel];
    assert_eq!(summary_entry.first_ts, Some(1_000_000));
    assert_eq!(summary_entry.last_ts, Some(1_059_500));
    assert_eq!(summary_entry.records, 2); // format + summary
    assert_eq!(summary_entry.compressed_bytes, summary_meta.len());
    assert!(!summary_entry.protected);

    let inc_rel = relative_index_path(tmp.path(), &inc_path).unwrap();
    let inc_entry = &map[&inc_rel];
    assert_eq!(inc_entry.first_ts, Some(2_000_000));
    assert_eq!(inc_entry.last_ts, Some(2_005_000));
    assert_eq!(inc_entry.records, 3); // format + incident + sample
    assert_eq!(inc_entry.compressed_bytes, inc_meta.len());
    assert!(inc_entry.protected);

    // Rotate ordinary files out; index.jsonl should drop the deleted summary segment.
    store.max_bytes = 1;
    store.maintain().unwrap();
    let map_after = read_segment_index_map(tmp.path());
    assert!(!map_after.contains_key(&summary_rel));
    assert!(map_after.contains_key(&inc_rel));
}

#[test]
fn summarize_uses_canonical_metric_keys_and_value_timestamps() {
    let s1 = Sample {
        ts_ms: 10_000,
        dpc: Dpc {
            interrupt_pct: Some(1.5),
            ..Default::default()
        },
        frames: Frames {
            fps: Some(120.0),
            frame_time_ms: Some(8.3),
            max_frame_time_ms: Some(12.0),
            ..Default::default()
        },
        ..Default::default()
    };
    let s2 = Sample {
        ts_ms: 11_000,
        dpc: Dpc {
            interrupt_pct: Some(4.5),
            ..Default::default()
        },
        frames: Frames {
            fps: Some(60.0),
            frame_time_ms: Some(16.6),
            max_frame_time_ms: Some(25.0),
            ..Default::default()
        },
        ..Default::default()
    };
    let summary = summarize(&[&s1, &s2]).unwrap();
    assert!(!summary.metrics.contains_key("frame_time_ms"));
    assert!(!summary.metrics.contains_key("fps"));
    assert!(!summary.metrics.contains_key("interrupt_pct"));

    let max_ft = &summary.metrics[MetricKey::SampledMaxFrameTimeMs.as_str()];
    assert_eq!(max_ft.min, 12.0);
    assert_eq!(max_ft.max, 25.0);
    assert_eq!(max_ft.min_value_ts_ms, 10_000);
    assert_eq!(max_ft.max_value_ts_ms, 11_000);

    let avg_ft = &summary.metrics[MetricKey::SampledFrameTimeMs.as_str()];
    assert_eq!(avg_ft.min, 8.3);
    assert_eq!(avg_ft.max, 16.6);

    let fps = &summary.metrics[MetricKey::ReportedFps.as_str()];
    assert_eq!(fps.min, 60.0);
    assert_eq!(fps.max, 120.0);
    assert_eq!(fps.min_value_ts_ms, 11_000);
    assert_eq!(fps.max_value_ts_ms, 10_000);

    let isr = &summary.metrics[MetricKey::IsrPct.as_str()];
    assert_eq!(isr.min, 1.5);
    assert_eq!(isr.max, 4.5);
}

#[test]
fn stats_deserializes_legacy_min_and_max_ts_ms() {
    let legacy_json =
        r#"{"count":3,"min_ts_ms":1100,"max_ts_ms":1500,"min":1.0,"avg":2.0,"p95":3.0,"max":3.0}"#;
    let stats: Stats = serde_json::from_str(legacy_json).unwrap();
    assert_eq!(stats.count, 3);
    assert_eq!(stats.min_value_ts_ms, 1100);
    assert_eq!(stats.max_value_ts_ms, 1500);
    assert_eq!(stats.min, 1.0);
    assert_eq!(stats.max, 3.0);
}
