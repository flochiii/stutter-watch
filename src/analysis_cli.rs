//! Offline commands; analysis never starts the recorder or another capture tool.
use crate::analysis::{self, AnalysisOptions};
use anyhow::{Context, Result, ensure};
use clap::{Args, ValueEnum};
use serde::Serialize;
use serde_json::json;
use std::io::Write;
use std::path::{Path, PathBuf};

#[derive(Clone, Copy, Debug, Default, ValueEnum)]
pub enum OutputFormat {
    #[default]
    Json,
    Markdown,
    Png,
}
#[derive(Args, Debug)]
pub struct Selection {
    #[arg(long, default_value_t = 60.0)]
    pub target_fps: f64,
    #[arg(long)]
    pub start_ms: Option<f64>,
    #[arg(long)]
    pub end_ms: Option<f64>,
    #[arg(long)]
    pub process_id: Option<u32>,
    #[arg(long)]
    pub stream_id: Option<String>,
    #[arg(long)]
    pub strict: bool,
}
impl Selection {
    fn options(&self) -> Result<AnalysisOptions> {
        Ok(serde_json::from_value(
            json!({"target_fps":self.target_fps,"start_ms":self.start_ms,"end_ms":self.end_ms,"process_id":self.process_id,"stream_id":self.stream_id}),
        )?)
    }
}
#[derive(Args, Debug)]
pub struct AnalyzeArgs {
    pub file: PathBuf,
    #[command(flatten)]
    pub selection: Selection,
    #[arg(long, value_enum, default_value = "json")]
    pub format: OutputFormat,
    #[arg(long)]
    pub output: Option<PathBuf>,
}
#[derive(Args, Debug)]
pub struct CompareArgs {
    pub before: PathBuf,
    pub after: PathBuf,
    #[command(flatten)]
    pub selection: Selection,
    #[arg(long, value_enum, default_value = "json")]
    pub format: OutputFormat,
    #[arg(long)]
    pub output: Option<PathBuf>,
    #[arg(
        long,
        help = "Exit with code 3 when p99 frame time regresses beyond threshold"
    )]
    pub fail_on_regression: bool,
    #[arg(
        long,
        default_value_t = 5.0,
        help = "Allowed p99 regression percentage before failing"
    )]
    pub max_regression_pct: f64,
}
#[derive(Args, Debug)]
pub struct LibraryArgs {
    #[arg(long, default_value = "")]
    pub query: String,
    #[arg(long)]
    pub target: Option<String>,
    #[arg(long)]
    pub scene: Option<String>,
}

#[derive(Args, Debug)]
pub struct SummarizeArgs {
    #[arg(num_args=2..=16)]
    pub files: Vec<PathBuf>,
    #[command(flatten)]
    pub selection: Selection,
    #[arg(long, value_enum, default_value = "json")]
    pub format: OutputFormat,
    #[arg(long)]
    pub output: Option<PathBuf>,
}

pub fn summarize(args: &SummarizeArgs) -> Result<()> {
    let options = args.selection.options()?;
    let mut runs = Vec::new();
    for file in &args.files {
        let mut run = if args.selection.strict {
            analysis::analyze_many_strict(std::slice::from_ref(file), &options)?
        } else {
            analysis::analyze(file, &options)?
        };
        crate::workflow::compact_run(&mut run);
        runs.push(run);
    }
    let result = analysis::summarize_runs(&runs);
    emit(
        &json!({"schema_version":1,"result":result}),
        &crate::workflow::run_markdown(&result),
        args.format,
        args.output.as_deref(),
    )
}

fn emit(
    value: &serde_json::Value,
    markdown: &str,
    format: OutputFormat,
    output: Option<&Path>,
) -> Result<()> {
    ensure!(
        !matches!(format, OutputFormat::Png) || output.is_some(),
        "PNG export requires --output FILE.png"
    );
    let bytes = match format {
        OutputFormat::Json => serde_json::to_vec_pretty(value)?,
        OutputFormat::Markdown => markdown.as_bytes().to_vec(),
        OutputFormat::Png => crate::analysis_card::render(markdown, value)?,
    };
    if let Some(path) = output {
        std::fs::write(path, bytes)?;
    } else {
        println!("{}", String::from_utf8(bytes)?);
    }
    Ok(())
}
pub fn analyze(args: &AnalyzeArgs) -> Result<()> {
    let options = args.selection.options()?;
    let result = if args.selection.strict {
        analysis::analyze_many_strict(std::slice::from_ref(&args.file), &options)?
    } else {
        analysis::analyze(&args.file, &options)?
    };
    emit(
        &json!({"schema_version":1,"result":result.privacy_safe()}),
        &result.markdown(),
        args.format,
        args.output.as_deref(),
    )
}
pub fn compare(args: &CompareArgs) -> Result<()> {
    let options = args.selection.options()?;
    let (before, after) = if args.selection.strict {
        (
            analysis::analyze_many_strict(std::slice::from_ref(&args.before), &options)?,
            analysis::analyze_many_strict(std::slice::from_ref(&args.after), &options)?,
        )
    } else {
        (
            analysis::analyze(&args.before, &options)?,
            analysis::analyze(&args.after, &options)?,
        )
    };
    let result = analysis::compare(&before, &after);
    emit(
        &json!({"schema_version":1,"result":result.privacy_safe(),"before":before.privacy_safe(),"after":after.privacy_safe()}),
        &result.markdown(),
        args.format,
        args.output.as_deref(),
    )?;
    if args.fail_on_regression && p99_regressed(&result, args.max_regression_pct) {
        std::process::exit(3);
    }
    Ok(())
}

fn p99_regressed(result: &analysis::ComparisonResult, max_pct: f64) -> bool {
    let threshold = max_pct.max(0.0);
    result
        .metrics
        .get("p99_ms")
        .and_then(|c| c.relative_change_pct)
        .is_some_and(|pct| pct > threshold)
}
pub fn library(root: &Path, args: &LibraryArgs) -> Result<()> {
    let result = crate::workflow::command(
        root,
        "list",
        &json!({"query":args.query,"target":args.target,"scene":args.scene}).to_string(),
    )?;
    println!("{}", serde_json::to_string_pretty(&result)?);
    Ok(())
}

#[derive(Args, Debug)]
pub struct VerifyArgs {
    /// Files to inspect. When empty, every capture in the configured logs directory is checked.
    #[arg(value_name = "FILE")]
    pub files: Vec<PathBuf>,
    #[arg(long)]
    pub json: bool,
    /// Rebuild index.jsonl from all managed capture files in the configured logs directory.
    #[arg(long)]
    pub rebuild_index: bool,
}

#[derive(Clone, Debug, Serialize)]
pub struct CaptureHealth {
    pub path: PathBuf,
    pub bytes: u64,
    pub records: usize,
    pub corrupt_lines: usize,
    pub truncated: bool,
    pub empty: bool,
    pub error: Option<String>,
    pub first_record: Option<String>,
    pub incident_complete: Option<bool>,
    pub format_version: Option<u32>,
    pub first_ts_ms: Option<u64>,
    pub last_ts_ms: Option<u64>,
}

#[derive(Clone, Debug, Serialize)]
struct VerifySummary {
    files: usize,
    records: usize,
    corrupt_lines: usize,
    damaged_files: usize,
}

fn is_open_error(err: &anyhow::Error) -> bool {
    err.chain().any(|cause| {
        cause
            .downcast_ref::<std::io::Error>()
            .is_some_and(|io_err| {
                matches!(
                    io_err.kind(),
                    std::io::ErrorKind::NotFound | std::io::ErrorKind::PermissionDenied
                )
            })
    })
}

pub fn inspect_capture(path: &Path) -> Result<CaptureHealth> {
    if path.extension().and_then(|e| e.to_str()) == Some(crate::storage::LOG_EXT)
        && let Ok(meta) = std::fs::metadata(path)
        && meta.is_file()
        && meta.len() == 0
    {
        return Ok(CaptureHealth {
            path: path.to_path_buf(),
            bytes: 0,
            records: 0,
            corrupt_lines: 0,
            truncated: false,
            empty: true,
            error: None,
            first_record: None,
            incident_complete: None,
            format_version: None,
            first_ts_ms: None,
            last_ts_ms: None,
        });
    }
    match analysis::read_records_tolerant(path, |_| {}) {
        Ok(stats) => Ok(CaptureHealth {
            path: path.to_path_buf(),
            bytes: stats.bytes,
            records: stats.records,
            corrupt_lines: stats.corrupt_lines,
            truncated: stats.truncated,
            empty: stats.records == 0,
            error: None,
            first_record: stats.first_record.map(str::to_owned),
            incident_complete: stats.incident_complete,
            format_version: stats.format_version,
            first_ts_ms: stats.first_ts_ms,
            last_ts_ms: stats.last_ts_ms,
        }),
        Err(err) => {
            if is_open_error(&err) {
                return Err(err);
            }
            Ok(CaptureHealth {
                path: path.to_path_buf(),
                bytes: 0,
                records: 0,
                corrupt_lines: 0,
                truncated: false,
                empty: false,
                error: Some(format!("{err:#}")),
                first_record: None,
                incident_complete: None,
                format_version: None,
                first_ts_ms: None,
                last_ts_ms: None,
            })
        }
    }
}

fn collect_capture_files(logs_dir: &Path) -> Result<Vec<PathBuf>> {
    if !logs_dir.exists() {
        return Ok(Vec::new());
    }
    let mut paths = Vec::new();
    for entry in std::fs::read_dir(logs_dir)? {
        let entry = entry?;
        if !entry.file_type()?.is_file() {
            continue;
        }
        let path = entry.path();
        if path.file_name().and_then(|n| n.to_str()) == Some("index.jsonl") {
            continue;
        }
        if path
            .extension()
            .and_then(|e| e.to_str())
            .is_some_and(|ext| ext == crate::storage::LOG_EXT)
        {
            paths.push(path);
        }
    }
    paths.sort();
    Ok(paths)
}

fn verify_into(args: &VerifyArgs, logs_dir: Option<&Path>, out: &mut impl Write) -> Result<usize> {
    let rebuilt_segments = if args.rebuild_index {
        ensure!(
            args.files.is_empty(),
            "--rebuild-index operates on the configured logs directory; do not pass explicit file arguments"
        );
        let dir = logs_dir.context("No logs directory configured")?;
        Some((dir, crate::storage::rebuild_segment_index(dir)?))
    } else {
        None
    };
    let paths = if args.files.is_empty() {
        let dir = logs_dir.context("No capture files selected")?;
        collect_capture_files(dir)?
    } else {
        args.files.clone()
    };
    let mut results = Vec::with_capacity(paths.len());
    let mut total_records = 0usize;
    let mut total_corrupt = 0usize;
    let mut damaged_files = 0usize;
    for path in &paths {
        let health = inspect_capture(path)?;
        total_records += health.records;
        total_corrupt += health.corrupt_lines;
        if health.error.is_some() || health.empty || health.corrupt_lines > 0 || health.truncated {
            damaged_files += 1;
        }
        results.push(health);
    }
    if args.json {
        let mut payload = json!({
            "schema_version": 1,
            "files": results,
            "summary": VerifySummary {
                files: results.len(),
                records: total_records,
                corrupt_lines: total_corrupt,
                damaged_files,
            }
        });
        if let Some((_, count)) = rebuilt_segments
            && let Some(obj) = payload.as_object_mut()
        {
            obj.insert("rebuilt_segments".into(), json!(count));
        }
        writeln!(out, "{}", serde_json::to_string_pretty(&payload)?)?;
    } else {
        if let Some((dir, count)) = rebuilt_segments {
            writeln!(
                out,
                "rebuilt index: {count} segment(s) in {}",
                dir.display()
            )?;
        }
        for h in &results {
            if let Some(err) = &h.error {
                let first_line = err.lines().next().unwrap_or(err.as_str());
                writeln!(out, "{}: error={}", h.path.display(), first_line)?;
            } else {
                let truncated = if h.truncated { "yes" } else { "no" };
                let first = h.first_ts_ms.map_or_else(|| "-".into(), |v| v.to_string());
                let last = h.last_ts_ms.map_or_else(|| "-".into(), |v| v.to_string());
                let first_record = h.first_record.as_deref().unwrap_or("none");
                let header = match h.incident_complete {
                    Some(true) => "complete",
                    Some(false) => "incomplete",
                    None => "absent",
                };
                let empty_suffix = if h.empty { " empty=yes" } else { "" };
                let format = h
                    .format_version
                    .map_or_else(|| "legacy".into(), |v| v.to_string());
                writeln!(
                    out,
                    "{}: records={} corrupt={} truncated={} format={} window={}..{} first={} header={}{}",
                    h.path.display(),
                    h.records,
                    h.corrupt_lines,
                    truncated,
                    format,
                    first,
                    last,
                    first_record,
                    header,
                    empty_suffix
                )?;
            }
        }
        writeln!(
            out,
            "checked {} file(s): {} records, {} corrupt line(s), {} damaged file(s)",
            results.len(),
            total_records,
            total_corrupt,
            damaged_files
        )?;
    }
    out.flush()?;
    Ok(damaged_files)
}

pub fn verify(args: &VerifyArgs, logs_dir: Option<&Path>) -> Result<()> {
    let mut stdout = std::io::stdout();
    let damaged_files = verify_into(args, logs_dir, &mut stdout)?;
    if damaged_files > 0 {
        std::process::exit(3);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{Boot, Incident, Record, Sample, Summary};

    #[test]
    fn inspect_capture_distinguishes_clean_and_damaged() {
        let temp = tempfile::tempdir().unwrap();
        let write_swlog = |path: &Path, lines: &[&str]| {
            let file = std::fs::File::create(path).unwrap();
            let mut enc = crate::storage::SwlogWriter::new(file, path.parent().unwrap());
            for line in lines {
                writeln!(enc, "{line}").unwrap();
            }
            enc.finish().unwrap();
        };
        let clean = temp.path().join("clean.swlog");
        let header = serde_json::to_string(&Record::Incident(Incident {
            id: "inc-1".into(),
            start_ms: 100,
            end_ms: 200,
            complete: true,
            ..Default::default()
        }))
        .unwrap();
        let sample = serde_json::to_string(&Record::Sample(Box::new(Sample {
            ts_ms: 150,
            ..Default::default()
        })))
        .unwrap();
        write_swlog(&clean, &[&header, &sample]);

        let health = inspect_capture(&clean).unwrap();
        assert_eq!(health.corrupt_lines, 0);
        assert!(!health.truncated);
        assert_eq!(health.first_record.as_deref(), Some("incident"));
        assert_eq!(health.incident_complete, Some(true));
        assert_eq!(health.first_ts_ms, Some(100));
        assert_eq!(health.last_ts_ms, Some(150));

        let damaged = temp.path().join("damaged.swlog");
        write_swlog(&damaged, &[&sample, "{bad"]);
        let bad = inspect_capture(&damaged).unwrap();
        assert_eq!(bad.corrupt_lines, 1);
        assert_eq!(bad.first_record.as_deref(), Some("sample"));
        assert_eq!(bad.incident_complete, None);
    }

    #[test]
    fn verify_empty_directory_reports_zero_files() {
        let temp = tempfile::tempdir().unwrap();
        let mut buf = Vec::new();
        let args = VerifyArgs {
            files: Vec::new(),
            json: false,
            rebuild_index: false,
        };
        let damaged = verify_into(&args, Some(temp.path()), &mut buf).unwrap();
        assert_eq!(damaged, 0);
        let text = String::from_utf8(buf).unwrap();
        assert!(text.contains("checked 0 file(s)"));
        verify(&args, Some(temp.path())).unwrap();
    }

    #[test]
    fn verify_treats_rotated_segments_as_intact() {
        let temp = tempfile::tempdir().unwrap();
        let dir_clean = temp.path().join("clean");
        std::fs::create_dir_all(&dir_clean).unwrap();

        let session = serde_json::to_string(&Record::Session {
            ts_ms: 100,
            version: "0.7.0".into(),
            warnings: Vec::new(),
            pid: 1,
            elevated: false,
            sample_ms: 500,
            flush_seconds: 5,
            detailed_logs: false,
        })
        .unwrap();
        let sample = serde_json::to_string(&Record::Sample(Box::new(Sample {
            ts_ms: 200,
            ..Default::default()
        })))
        .unwrap();
        let summary = serde_json::to_string(&Record::Summary(Box::new(Summary {
            start_ms: 100,
            end_ms: 300,
            samples: 1,
            metrics: Default::default(),
            top_cpu: Vec::new(),
            top_memory: Vec::new(),
            top_io: Vec::new(),
            gpu_transitions: Vec::new(),
            boot: Boot::default(),
            capabilities: Vec::new(),
        })))
        .unwrap();

        let write_swlog = |path: &Path, lines: &[&str]| {
            let file = std::fs::File::create(path).unwrap();
            let mut enc = crate::storage::SwlogWriter::new(file, path.parent().unwrap());
            for line in lines {
                writeln!(enc, "{line}").unwrap();
            }
            enc.finish().unwrap();
        };

        let a = dir_clean.join("seg-a.swlog");
        let b = dir_clean.join("seg-b.swlog");
        let c = dir_clean.join("seg-c.swlog");
        write_swlog(&a, &[&session, &sample]);
        let b_lines: Vec<&str> = std::iter::repeat_n(sample.as_str(), 500).collect();
        {
            let file = std::fs::File::create(&b).unwrap();
            let mut enc =
                crate::storage::SwlogWriter::with_chunk_size(file, b.parent().unwrap(), 1024);
            for line in &b_lines {
                writeln!(enc, "{line}").unwrap();
            }
            enc.finish().unwrap();
        }
        write_swlog(&c, &[&summary]);

        for path in [&a, &b, &c] {
            let health = inspect_capture(path).unwrap();
            assert_eq!(health.corrupt_lines, 0);
            assert!(!health.truncated);
        }
        let clean_damaged = verify_into(
            &VerifyArgs {
                files: Vec::new(),
                json: false,
                rebuild_index: false,
            },
            Some(&dir_clean),
            &mut Vec::new(),
        )
        .unwrap();
        assert_eq!(clean_damaged, 0);

        let dir_trunc = temp.path().join("trunc");
        std::fs::create_dir_all(&dir_trunc).unwrap();
        std::fs::copy(
            dir_clean.join(crate::storage::KEY_FILE_NAME),
            dir_trunc.join(crate::storage::KEY_FILE_NAME),
        )
        .unwrap();
        let d = dir_trunc.join("seg-d.swlog");
        let mut bytes = std::fs::read(&b).unwrap();
        bytes.truncate(bytes.len().saturating_sub(16));
        std::fs::write(&d, bytes).unwrap();
        let d_health = inspect_capture(&d).unwrap();
        assert!(d_health.truncated);
        let trunc_damaged = verify_into(
            &VerifyArgs {
                files: Vec::new(),
                json: false,
                rebuild_index: false,
            },
            Some(&dir_trunc),
            &mut Vec::new(),
        )
        .unwrap();
        assert_eq!(trunc_damaged, 1);
    }

    #[test]
    fn verify_reports_undecodable_capture_as_damaged() {
        let temp = tempfile::tempdir().unwrap();
        let fake = temp.path().join("fake.swlog");
        std::fs::write(
            &fake,
            "{\"type\":\"event\",\"ts_ms\":1,\"name\":\"a\",\"detail\":\"b\"}\n",
        )
        .unwrap();
        let health = inspect_capture(&fake).unwrap();
        assert!(health.error.is_some());

        let mut buf = Vec::new();
        let damaged = verify_into(
            &VerifyArgs {
                files: Vec::new(),
                json: false,
                rebuild_index: false,
            },
            Some(temp.path()),
            &mut buf,
        )
        .unwrap();
        assert_eq!(damaged, 1);
        let text = String::from_utf8(buf).unwrap();
        assert!(text.contains("error="));
    }

    #[test]
    fn verify_reports_empty_capture_as_damaged() {
        let temp = tempfile::tempdir().unwrap();
        let empty = temp.path().join("empty.swlog");
        std::fs::write(&empty, b"").unwrap();
        let health = inspect_capture(&empty).unwrap();
        assert!(health.empty);

        let mut buf = Vec::new();
        let damaged = verify_into(
            &VerifyArgs {
                files: Vec::new(),
                json: false,
                rebuild_index: false,
            },
            Some(temp.path()),
            &mut buf,
        )
        .unwrap();
        assert_eq!(damaged, 1);
        let text = String::from_utf8(buf).unwrap();
        assert!(text.contains("empty=yes"));
    }

    #[test]
    fn verify_continues_past_undecodable_capture() {
        let temp = tempfile::tempdir().unwrap();
        let event = serde_json::to_string(&Record::Event {
            ts_ms: 100,
            name: "ok".into(),
            detail: String::new(),
        })
        .unwrap();
        let write_swlog = |path: &Path, lines: &[&str]| {
            let file = std::fs::File::create(path).unwrap();
            let mut enc = crate::storage::SwlogWriter::new(file, path.parent().unwrap());
            for line in lines {
                writeln!(enc, "{line}").unwrap();
            }
            enc.finish().unwrap();
        };
        let a = temp.path().join("01-clean.swlog");
        let b = temp.path().join("02-fake.swlog");
        let c = temp.path().join("03-clean.swlog");
        write_swlog(&a, &[&event]);
        std::fs::write(&b, format!("{event}\n")).unwrap();
        write_swlog(&c, &[&event]);

        let mut buf = Vec::new();
        let damaged = verify_into(
            &VerifyArgs {
                files: Vec::new(),
                json: false,
                rebuild_index: false,
            },
            Some(temp.path()),
            &mut buf,
        )
        .unwrap();
        assert_eq!(damaged, 1);
        let text = String::from_utf8(buf).unwrap();
        assert!(text.contains("01-clean.swlog"));
        assert!(text.contains("02-fake.swlog"));
        assert!(text.contains("03-clean.swlog"));
    }

    #[test]
    fn inspect_capture_errors_on_missing_file() {
        let temp = tempfile::tempdir().unwrap();
        let missing = temp.path().join("does-not-exist.swlog");
        assert!(inspect_capture(&missing).is_err());
    }

    #[test]
    fn verify_reports_format_for_marked_legacy_and_newer_captures() {
        let dir = tempfile::tempdir().unwrap();
        let sample = serde_json::to_string(&Record::Sample(Box::default())).unwrap();
        let marked = dir.path().join("marked.swlog");
        let legacy = dir.path().join("legacy.swlog");
        let newer = dir.path().join("newer.swlog");

        let marker_v1 = serde_json::to_string(&crate::model::format_marker()).unwrap();
        let marker_v99 = serde_json::to_string(&Record::Format {
            schema_version: 99,
            app_version: "9.9.9".into(),
        })
        .unwrap();

        let write_swlog = |path: &Path, lines: &[&str]| {
            let file = std::fs::File::create(path).unwrap();
            let mut enc = crate::storage::SwlogWriter::new(file, path.parent().unwrap());
            for line in lines {
                writeln!(enc, "{line}").unwrap();
            }
            enc.finish().unwrap();
        };

        write_swlog(&marked, &[&marker_v1, &sample]);
        write_swlog(&legacy, &[&sample]);
        write_swlog(&newer, &[&marker_v99, &sample]);

        let mut text_out = Vec::new();
        let damaged = verify_into(
            &VerifyArgs {
                files: vec![marked.clone(), legacy.clone(), newer.clone()],
                json: false,
                rebuild_index: false,
            },
            None,
            &mut text_out,
        )
        .unwrap();
        assert_eq!(damaged, 0);
        let text = String::from_utf8(text_out).unwrap();
        assert!(text.contains("format=1 "));
        assert!(text.contains("format=legacy "));
        assert!(text.contains("format=99 "));
        assert!(text.contains("0 damaged file(s)"));

        let mut json_out = Vec::new();
        let damaged_json = verify_into(
            &VerifyArgs {
                files: vec![marked, legacy, newer],
                json: true,
                rebuild_index: false,
            },
            None,
            &mut json_out,
        )
        .unwrap();
        assert_eq!(damaged_json, 0);
        let payload: serde_json::Value = serde_json::from_slice(&json_out).unwrap();
        assert_eq!(payload["summary"]["damaged_files"], 0);
        assert_eq!(payload["files"][0]["format_version"], 1);
        assert!(payload["files"][1]["format_version"].is_null());
        assert_eq!(payload["files"][2]["format_version"], 99);
    }

    #[test]
    fn verify_reports_header_complete_for_format_marked_incident() {
        let dir = tempfile::tempdir().unwrap();
        let incident_path = dir.path().join("incident.swlog");

        let marker = serde_json::to_string(&crate::model::format_marker()).unwrap();
        let header = serde_json::to_string(&Record::Incident(Incident {
            id: "inc-marked".into(),
            start_ms: 100,
            end_ms: 200,
            complete: true,
            ..Default::default()
        }))
        .unwrap();
        let sample = serde_json::to_string(&Record::Sample(Box::new(Sample {
            ts_ms: 150,
            ..Default::default()
        })))
        .unwrap();

        let file = std::fs::File::create(&incident_path).unwrap();
        let mut enc = crate::storage::SwlogWriter::new(file, dir.path());
        for line in [&marker, &header, &sample] {
            writeln!(enc, "{line}").unwrap();
        }
        enc.finish().unwrap();

        let health = inspect_capture(&incident_path).unwrap();
        assert_eq!(health.corrupt_lines, 0);
        assert!(!health.truncated);
        assert_eq!(health.first_record.as_deref(), Some("format"));
        assert_eq!(health.format_version, Some(1));
        assert_eq!(health.incident_complete, Some(true));

        let mut text_out = Vec::new();
        let damaged = verify_into(
            &VerifyArgs {
                files: vec![incident_path.clone()],
                json: false,
                rebuild_index: false,
            },
            None,
            &mut text_out,
        )
        .unwrap();
        assert_eq!(damaged, 0);
        let text = String::from_utf8(text_out).unwrap();
        assert!(text.contains("format=1 "));
        assert!(text.contains("first=format "));
        assert!(text.contains("header=complete"));
        assert!(text.contains("0 damaged file(s)"));

        let mut json_out = Vec::new();
        let damaged_json = verify_into(
            &VerifyArgs {
                files: vec![incident_path],
                json: true,
                rebuild_index: false,
            },
            None,
            &mut json_out,
        )
        .unwrap();
        assert_eq!(damaged_json, 0);
        let payload: serde_json::Value = serde_json::from_slice(&json_out).unwrap();
        assert_eq!(payload["summary"]["damaged_files"], 0);
        assert_eq!(payload["files"][0]["format_version"], 1);
        assert_eq!(payload["files"][0]["incident_complete"], true);
    }

    #[test]
    fn verify_rebuild_index_rebuilds_managed_files_while_plain_verify_is_read_only() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        std::fs::create_dir_all(root.join("incidents")).unwrap();
        std::fs::create_dir_all(root.join("protected")).unwrap();

        let write_swlog = |path: &Path, records: &[Record]| {
            let file = std::fs::File::create(path).unwrap();
            let mut enc = crate::storage::SwlogWriter::new(file, root);
            for r in records {
                writeln!(enc, "{}", serde_json::to_string(r).unwrap()).unwrap();
            }
            enc.finish().unwrap();
        };

        let s1 = root.join("stutter-1.swlog");
        let s2 = root.join("incidents/incident-2.swlog");
        let s3 = root.join("protected/incident-3.swlog");
        write_swlog(
            &s1,
            &[
                crate::model::format_marker(),
                Record::Sample(Box::new(Sample {
                    ts_ms: 1_000,
                    ..Default::default()
                })),
            ],
        );
        write_swlog(
            &s2,
            &[
                crate::model::format_marker(),
                Record::Incident(Incident {
                    id: "2".into(),
                    start_ms: 5_000,
                    end_ms: 6_000,
                    complete: true,
                    ..Default::default()
                }),
            ],
        );
        write_swlog(
            &s3,
            &[
                crate::model::format_marker(),
                Record::Sample(Box::new(Sample {
                    ts_ms: 10_000,
                    ..Default::default()
                })),
            ],
        );

        let index_file = root.join("index.jsonl");
        assert!(!index_file.exists());

        // Plain verify must remain strictly read-only.
        let mut out = Vec::new();
        let damaged = verify_into(
            &VerifyArgs {
                files: Vec::new(),
                json: false,
                rebuild_index: false,
            },
            Some(root),
            &mut out,
        )
        .unwrap();
        assert_eq!(damaged, 0);
        assert!(!index_file.exists());

        // Passing explicit files with --rebuild-index must fail clearly.
        assert!(
            verify_into(
                &VerifyArgs {
                    files: vec![s1.clone()],
                    json: false,
                    rebuild_index: true,
                },
                Some(root),
                &mut Vec::new(),
            )
            .is_err()
        );

        // --rebuild-index indexes all managed files (root + incidents + protected).
        let mut json_out = Vec::new();
        let damaged = verify_into(
            &VerifyArgs {
                files: Vec::new(),
                json: true,
                rebuild_index: true,
            },
            Some(root),
            &mut json_out,
        )
        .unwrap();
        assert_eq!(damaged, 0);
        assert!(index_file.exists());
        let payload: serde_json::Value = serde_json::from_slice(&json_out).unwrap();
        assert_eq!(payload["rebuilt_segments"], 3);

        // segments_for_range now prunes non-overlapping segments.
        let selected = crate::storage::segments_for_range(root, 4_500, 6_500).unwrap();
        assert_eq!(selected, vec![s2]);
    }
}
