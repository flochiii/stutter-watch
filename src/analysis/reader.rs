use super::{
    AnalysisOptions, AnalysisResult, Builder, LIMIT_ERROR, MAX_BYTES, MAX_LINE, MAX_RECORDS,
};
use crate::model::{RECORD_SCHEMA_VERSION, Record};
use anyhow::{Context, Result, ensure};
use std::{
    collections::BTreeSet,
    io::{BufRead, BufReader, Read},
    path::{Path, PathBuf},
};

#[derive(Clone, Debug, Default)]
pub struct ReadStats {
    pub records: usize,
    pub corrupt_lines: usize,
    pub truncated: bool,
    pub bytes: u64,
    pub first_ts_ms: Option<u64>,
    pub last_ts_ms: Option<u64>,
    pub first_record: Option<&'static str>,
    pub incident_complete: Option<bool>,
    pub format_version: Option<u32>,
    pub format_versions: BTreeSet<u32>,
}

fn record_kind(record: &Record) -> &'static str {
    match record {
        Record::Format { .. } => "format",
        Record::ExternalLog { .. } => "external_log",
        Record::ExternalFrame { .. } => "external_frame",
        Record::Session { .. } => "session",
        Record::Summary(_) => "summary",
        Record::Incident(_) => "incident",
        Record::Sample(_) => "sample",
        Record::Mark(_) => "mark",
        Record::Event { .. } => "event",
    }
}

fn record_ts_ms(record: &Record) -> Option<u64> {
    match record {
        Record::Sample(s) => Some(s.ts_ms),
        Record::Session { ts_ms, .. } | Record::Event { ts_ms, .. } => Some(*ts_ms),
        Record::Mark(t) => Some(t.ts_ms),
        Record::Incident(i) => Some(i.start_ms),
        Record::Summary(s) => Some(s.end_ms),
        Record::ExternalLog { imported_ms, .. } => Some(*imported_ms),
        Record::Format { .. } | Record::ExternalFrame { .. } => None,
    }
}

/// Reads one capture file, skipping damaged lines while preserving bounded memory limits.
pub fn read_records_tolerant(path: &Path, mut visit: impl FnMut(Record)) -> Result<ReadStats> {
    let input = crate::storage::decoded_reader(path)?;
    let mut reader = BufReader::new(input.take(MAX_BYTES + 1));
    let mut stats = ReadStats::default();
    let mut seen_non_format = false;
    let mut line = Vec::new();
    let mut lines_read = 0usize;
    loop {
        line.clear();
        let bytes = match reader
            .by_ref()
            .take(MAX_LINE + 1)
            .read_until(b'\n', &mut line)
        {
            Ok(bytes) => bytes,
            Err(err) => {
                if stats.bytes > 0 || !line.is_empty() {
                    stats.truncated = true;
                    break;
                }
                return Err(err.into());
            }
        };
        if bytes == 0 {
            break;
        }
        stats.bytes += bytes as u64;
        lines_read += 1;
        ensure!(
            stats.bytes <= MAX_BYTES && lines_read <= MAX_RECORDS,
            "{LIMIT_ERROR}"
        );
        if bytes as u64 > MAX_LINE {
            while line.last() != Some(&b'\n') {
                line.clear();
                match reader.by_ref().take(MAX_LINE).read_until(b'\n', &mut line) {
                    Ok(0) => break,
                    Ok(chunk) => {
                        stats.bytes += chunk as u64;
                        ensure!(stats.bytes <= MAX_BYTES, "{LIMIT_ERROR}");
                    }
                    Err(_) => {
                        stats.truncated = true;
                        break;
                    }
                }
            }
            stats.corrupt_lines += 1;
            if stats.truncated {
                break;
            }
            continue;
        }
        if line.iter().all(u8::is_ascii_whitespace) {
            continue;
        }
        match serde_json::from_slice::<Record>(&line) {
            Ok(record) => {
                if let Record::Format { schema_version, .. } = &record {
                    stats.format_version.get_or_insert(*schema_version);
                    stats.format_versions.insert(*schema_version);
                }
                if stats.records == 0 {
                    stats.first_record = Some(record_kind(&record));
                }
                if !seen_non_format && !matches!(&record, Record::Format { .. }) {
                    seen_non_format = true;
                    if let Record::Incident(incident) = &record {
                        stats.incident_complete = Some(incident.complete);
                    }
                }
                if let Some(ts) = record_ts_ms(&record) {
                    stats.first_ts_ms = Some(stats.first_ts_ms.map_or(ts, |prev| prev.min(ts)));
                    stats.last_ts_ms = Some(stats.last_ts_ms.map_or(ts, |prev| prev.max(ts)));
                }
                visit(record);
                stats.records += 1;
            }
            Err(_) => stats.corrupt_lines += 1,
        }
    }
    Ok(stats)
}

/// Reads chunked, encrypted `.swlog` (`SWLOG2`) archives one authenticated chunk at a time
/// while enforcing bounded line and total-read limits.
pub fn analyze(path: &Path, options: &AnalysisOptions) -> Result<AnalysisResult> {
    analyze_many(&[path.to_path_buf()], options)
}

pub fn analyze_many(paths: &[PathBuf], options: &AnalysisOptions) -> Result<AnalysisResult> {
    options.validate()?;
    ensure!(!paths.is_empty(), "No capture files selected");
    let mut builder = Builder::new(options);
    let mut total_bytes = 0u64;
    let mut records_read = 0usize;
    let mut corrupt_lines = 0usize;
    let mut segments_read = 0usize;
    let mut segments_failed = 0usize;
    let mut segment_errors = Vec::new();
    let mut format_versions = BTreeSet::new();
    let mut has_legacy_segment = false;
    let mut source_loss_unknown = false;
    for path in paths {
        if let Ok(meta) = path.metadata() {
            ensure!(meta.len() <= MAX_BYTES, "Capture exceeds 512 MiB");
        }
        let mut push_err: Option<anyhow::Error> = None;
        match read_records_tolerant(path, |record| {
            source_loss_unknown |= source_declares_unknown_loss(&record);
            if push_err.is_none()
                && let Err(err) = builder.push(&record)
            {
                push_err = Some(err);
            }
        }) {
            Ok(stats) => {
                if let Some(err) = push_err {
                    return Err(err);
                }
                if stats.format_versions.is_empty() {
                    has_legacy_segment = true;
                } else {
                    format_versions.extend(&stats.format_versions);
                }
                total_bytes = total_bytes.saturating_add(stats.bytes);
                records_read += stats.records;
                corrupt_lines += stats.corrupt_lines;
                ensure!(
                    total_bytes <= MAX_BYTES && records_read <= MAX_RECORDS,
                    "{LIMIT_ERROR}"
                );
                if stats.truncated {
                    segments_failed += 1;
                } else {
                    segments_read += 1;
                }
            }
            Err(err) => {
                if err.to_string().contains(LIMIT_ERROR) {
                    return Err(err);
                }
                segments_failed += 1;
                let name = path
                    .file_name()
                    .and_then(|n| n.to_str())
                    .unwrap_or("segment");
                segment_errors.push(format!("Capture segment {name} could not be read: {err}"));
            }
        }
    }
    ensure!(records_read > 0, "No readable capture records");
    let mut result = builder.finish()?;
    result.records_read = records_read;
    result.corrupt_lines = corrupt_lines;
    result.segments_read = segments_read;
    result.segments_failed = segments_failed;
    apply_format_metadata(&mut result, &format_versions, has_legacy_segment);
    apply_source_loss_metadata(&mut result, source_loss_unknown);
    if corrupt_lines > 0 {
        result.warnings.push(format!(
            "Skipped {corrupt_lines} unreadable capture record(s)."
        ));
    }
    if segments_failed > 0 {
        result.warnings.push(format!(
            "{segments_failed} capture segment(s) could not be read completely."
        ));
    }
    result.warnings.extend(segment_errors);
    Ok(result)
}

pub fn analyze_many_strict(paths: &[PathBuf], options: &AnalysisOptions) -> Result<AnalysisResult> {
    options.validate()?;
    ensure!(!paths.is_empty(), "No capture files selected");
    let mut builder = Builder::new(options);
    let mut line = Vec::new();
    let mut total = 0u64;
    let mut count = 0usize;
    let mut records_read = 0usize;
    let mut format_versions = BTreeSet::new();
    let mut has_legacy_segment = false;
    let mut source_loss_unknown = false;
    for path in paths {
        ensure!(
            path.metadata()?.len() <= MAX_BYTES,
            "Capture exceeds 512 MiB"
        );
        let mut reader = BufReader::new(crate::storage::decoded_reader(path)?.take(MAX_BYTES + 1));
        let mut line_no = 0usize;
        let mut segment_formats = BTreeSet::new();
        loop {
            line.clear();
            line_no += 1;
            let bytes = reader
                .by_ref()
                .take(MAX_LINE + 1)
                .read_until(b'\n', &mut line)
                .with_context(|| format!("{}: read error at line {line_no}", path.display()))?;
            if bytes == 0 {
                break;
            }
            total += bytes as u64;
            count += 1;
            ensure!(total <= MAX_BYTES && count <= MAX_RECORDS, "{LIMIT_ERROR}");
            ensure!(
                bytes as u64 <= MAX_LINE,
                "{}: capture record at line {line_no} exceeds 4 MiB",
                path.display()
            );
            if line.iter().all(u8::is_ascii_whitespace) {
                continue;
            }
            let record: Record = serde_json::from_slice(&line).with_context(|| {
                format!(
                    "{}: malformed capture record at line {line_no}",
                    path.display()
                )
            })?;
            if let Record::Format { schema_version, .. } = &record {
                segment_formats.insert(*schema_version);
            }
            builder.push(&record)?;
            source_loss_unknown |= source_declares_unknown_loss(&record);
            records_read += 1;
        }
        if segment_formats.is_empty() {
            has_legacy_segment = true;
        } else {
            format_versions.extend(segment_formats);
        }
    }
    ensure!(records_read > 0, "No readable capture records");
    let mut result = builder.finish()?;
    result.records_read = records_read;
    result.segments_read = paths.len();
    apply_format_metadata(&mut result, &format_versions, has_legacy_segment);
    apply_source_loss_metadata(&mut result, source_loss_unknown);
    Ok(result)
}

fn apply_format_metadata(
    result: &mut AnalysisResult,
    format_versions: &BTreeSet<u32>,
    has_legacy_segment: bool,
) {
    result.record_schema_versions = format_versions.iter().copied().collect();
    let mut known = !has_legacy_segment;
    if has_legacy_segment {
        let msg =
            "This capture predates the record format marker; loss counters are treated as unknown."
                .to_string();
        if !result.limitations.contains(&msg) {
            result.limitations.push(msg);
        }
    }
    for &version in format_versions {
        if version > RECORD_SCHEMA_VERSION {
            known = false;
            let msg =
                format!("The capture was written by a newer record format (version {version}).");
            if !result.warnings.contains(&msg) {
                result.warnings.push(msg);
            }
        } else if version == 0 {
            known = false;
            let msg = "The capture uses an unsupported record format (version 0).".to_string();
            if !result.warnings.contains(&msg) {
                result.warnings.push(msg);
            }
        }
    }
    result.loss_counters_known = known;
}

fn source_declares_unknown_loss(record: &Record) -> bool {
    match record {
        Record::ExternalLog { .. } => true,
        Record::Event { name, detail, .. } if name == "android_trace_derivation" => detail
            .split(';')
            .any(|field| field.trim() == "loss=unknown"),
        _ => false,
    }
}

fn apply_source_loss_metadata(result: &mut AnalysisResult, unknown: bool) {
    if unknown {
        result.loss_counters_known = false;
        result.limitations.push(
            "Source loss counters are unavailable; a record format marker does not establish source completeness.".into(),
        );
    }
}

pub fn analyze_records(records: &[Record], options: &AnalysisOptions) -> Result<AnalysisResult> {
    options.validate()?;
    ensure!(records.len() <= MAX_RECORDS, "Too many records to analyze");
    let mut builder = Builder::new(options);
    let mut format_versions = BTreeSet::new();
    let mut source_loss_unknown = false;
    for record in records {
        source_loss_unknown |= source_declares_unknown_loss(record);
        if let Record::Format { schema_version, .. } = record {
            format_versions.insert(*schema_version);
        }
        builder.push(record)?;
    }
    let mut result = builder.finish()?;
    apply_format_metadata(&mut result, &format_versions, false);
    apply_source_loss_metadata(&mut result, source_loss_unknown);
    Ok(result)
}

#[cfg(test)]
mod provenance_tests {
    use super::*;

    #[test]
    fn marked_android_derivation_keeps_source_loss_unknown_in_every_reader() {
        let records = vec![
            crate::model::format_marker(),
            Record::Event {
                ts_ms: 1000,
                name: "android_trace_derivation".into(),
                detail: "source=trace;complete=true;kind=work_duration;loss=unknown".into(),
            },
            Record::Sample(Box::new(crate::model::Sample {
                ts_ms: 1000,
                ..Default::default()
            })),
        ];
        let options = AnalysisOptions::default();
        assert!(
            !analyze_records(&records, &options)
                .unwrap()
                .loss_counters_known
        );
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("derived.swlog");
        let file = std::fs::File::create(&path).unwrap();
        let mut writer = crate::storage::SwlogWriter::new(file, temp.path());
        for record in &records {
            use std::io::Write;
            serde_json::to_writer(&mut writer, record).unwrap();
            writer.write_all(b"\n").unwrap();
        }
        writer.finish().unwrap();
        assert!(!analyze(&path, &options).unwrap().loss_counters_known);
        assert!(
            !analyze_many_strict(&[path], &options)
                .unwrap()
                .loss_counters_known
        );
    }
}
