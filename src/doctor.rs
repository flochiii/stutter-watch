//! Read-only diagnostics: never load-or-create configuration, start providers or repair data.
use crate::config::Config;
use anyhow::{Context, Result, ensure};
use serde::Serialize;
use serde_json::{Value, json};
use std::{collections::BTreeMap, fs, io::Read, path::Path};

const MAX_STATUS_BYTES: u64 = 2 * 1024 * 1024;
const MAX_SCAN_ENTRIES: usize = 100_000;

#[derive(Debug, Serialize)]
pub struct Check {
    pub code: &'static str,
    pub status: &'static str,
    pub message: String,
    pub evidence: Value,
}

#[derive(Debug, Serialize)]
pub struct DoctorReport {
    pub schema_version: u32,
    pub version: &'static str,
    pub platform: &'static str,
    pub architecture: &'static str,
    pub status: &'static str,
    pub checks: Vec<Check>,
}

impl DoctorReport {
    pub fn exit_code(&self) -> u8 {
        if self.status == "ok" {
            crate::command_result::SUCCESS
        } else {
            crate::command_result::DEGRADED
        }
    }

    fn push(
        &mut self,
        code: &'static str,
        status: &'static str,
        message: impl Into<String>,
        evidence: Value,
    ) {
        if status != "ok" {
            self.status = "degraded";
        }
        self.checks.push(Check {
            code,
            status,
            message: message.into(),
            evidence,
        });
    }

    pub fn with_live_status(mut self, status: Result<Value>) -> Self {
        match status {
            Ok(value) => {
                let error = value
                    .pointer("/recording/error")
                    .or_else(|| value.pointer("/recorder/error"))
                    .or_else(|| value.pointer("/status/error"))
                    .and_then(Value::as_str);
                self.push(
                    "recorder.ipc",
                    "ok",
                    "The recorder responded to a read-only status request.",
                    json!({}),
                );
                match error {
                    Some("") => self.push(
                        "recorder.last_error",
                        "ok",
                        "The running writer reports no current error.",
                        json!({"source":"live_status"}),
                    ),
                    Some(error) => self.push(
                        "recorder.last_error",
                        "degraded",
                        error,
                        json!({"source":"live_status"}),
                    ),
                    None => self.push(
                        "recorder.last_error",
                        "unavailable",
                        "The status response does not contain writer error evidence.",
                        json!({}),
                    ),
                }
            }
            Err(error) => self.push(
                "recorder.ipc",
                "unavailable",
                format!("Recorder status is unavailable: {error:#}"),
                json!({}),
            ),
        }
        self
    }
}

pub fn inspect(config_path: &Path) -> Result<DoctorReport> {
    let config =
        Config::read_existing(config_path).context("Cannot read existing configuration")?;
    let mut report = DoctorReport {
        schema_version: 1,
        version: env!("CARGO_PKG_VERSION"),
        platform: std::env::consts::OS,
        architecture: std::env::consts::ARCH,
        status: "ok",
        checks: Vec::new(),
    };
    report.push(
        "config.valid",
        "ok",
        "Existing configuration is valid; no migration was written.",
        json!({"schema_version":config.schema_version}),
    );
    let root = &config.logs_dir;
    let existing = root.ancestors().find(|path| path.exists()).unwrap_or(root);
    match crate::storage::free_bytes(existing) {
        Ok(bytes) => {
            let required = config
                .history
                .reserve_free_bytes
                .saturating_add(config.rotate_mb.saturating_mul(1024 * 1024));
            report.push("disk.reserve", if bytes > required {"ok"} else {"degraded"}, "Free space must exceed the reserve plus one rotation segment.",
                json!({"free_bytes":bytes,"required_bytes":required,"ordinary_budget_bytes":config.history.ordinary_budget_bytes,"protected_outside_ordinary_budget":true}));
        }
        Err(error) => report.push(
            "disk.reserve",
            "unavailable",
            format!("Cannot query free disk space: {error:#}"),
            json!({}),
        ),
    }
    match disk_usage(root) {
        Ok((bytes, partial)) => report.push("disk.usage", if partial {"partial"} else {"ok"},
            "Usage includes protected captures and auxiliary files outside the ordinary history quota; links are skipped.", json!({"bytes":bytes,"scan_limit":MAX_SCAN_ENTRIES})),
        Err(error) => report.push("disk.usage", "unavailable", format!("Cannot scan recording storage: {error:#}"), json!({})),
    }
    let index = root.join("index.jsonl");
    if index.exists() {
        match bounded_read(&index).and_then(|bytes| {
            let mut count = 0;
            for line in bytes
                .split(|byte| *byte == b'\n')
                .filter(|line| !line.iter().all(u8::is_ascii_whitespace))
            {
                let entry: crate::storage::SegmentIndexEntry = serde_json::from_slice(line)?;
                ensure!(
                    Path::new(&entry.path)
                        .components()
                        .all(|part| matches!(part, std::path::Component::Normal(_))),
                    "Unsafe path in segment index"
                );
                count += 1;
            }
            Ok(count)
        }) {
            Ok(count) => report.push(
                "index.readable",
                "ok",
                "Segment index is readable; no rebuild was performed.",
                json!({"entries":count}),
            ),
            Err(error) => report.push(
                "index.readable",
                "degraded",
                format!("Index could not be fully checked: {error:#}"),
                json!({"read_limit_bytes":MAX_STATUS_BYTES}),
            ),
        }
    } else {
        report.push(
            "index.readable",
            "unavailable",
            "Segment index is absent; doctor did not create it.",
            json!({}),
        );
    }
    #[cfg(windows)]
    {
        let elevated = unsafe { windows::Win32::UI::Shell::IsUserAnAdmin() }.as_bool();
        let requested = config.collection.frames || config.collection.dpc_events;
        report.push(
            "providers.permissions",
            if requested && !elevated {
                "partial"
            } else {
                "ok"
            },
            "Some Windows ETW sources require elevation. This check does not start an ETW session.",
            json!({"elevated":elevated,"etw_requested":requested}),
        );
    }
    #[cfg(target_os = "linux")]
    {
        let available =
            fs::File::open("/proc/stat").is_ok() && fs::File::open("/proc/meminfo").is_ok();
        report.push(
            "providers.procfs",
            if available { "ok" } else { "unavailable" },
            "Checked procfs readability without starting collection.",
            json!({}),
        );
        if std::env::var_os("WAYLAND_DISPLAY").is_some() {
            report.push("providers.foreground", "partial", "Wayland has no universal foreground-window provider; manual target selection remains available.", json!({}));
        }
    }
    let history = root.join("self-test-last.json");
    if history.is_file() {
        match bounded_read(&history).and_then(|bytes| Ok(serde_json::from_slice::<Value>(&bytes)?)) {
            Ok(value) => report.push("recorder.historical_error", "ok", "Last saved self-test evidence is historical, not live writer status.",
                json!({"recording_error":value.get("recording_error"),"omitted_jobs":value.get("omitted_jobs")})),
            Err(error) => report.push("recorder.historical_error", "unavailable", format!("Historical writer evidence could not be read: {error:#}"), json!({})),
        }
    }
    Ok(report)
}

fn bounded_read(path: &Path) -> Result<Vec<u8>> {
    let metadata = fs::symlink_metadata(path)?;
    ensure!(
        metadata.is_file() && !is_link(&metadata),
        "Diagnostic path must be a regular non-link file"
    );
    let mut bytes = Vec::new();
    fs::File::open(path)?
        .take(MAX_STATUS_BYTES + 1)
        .read_to_end(&mut bytes)?;
    ensure!(
        bytes.len() as u64 <= MAX_STATUS_BYTES,
        "Read-only diagnostic byte limit reached"
    );
    Ok(bytes)
}

fn is_link(metadata: &fs::Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        if metadata.file_attributes() & 0x400 != 0 {
            return true;
        }
    }
    metadata.file_type().is_symlink()
}

fn disk_usage(root: &Path) -> Result<(BTreeMap<&'static str, u64>, bool)> {
    let mut bytes = BTreeMap::<&'static str, u64>::new();
    let mut stack = vec![(root.to_path_buf(), 0usize, "other")];
    let mut visited = 0;
    while let Some((directory, depth, category)) = stack.pop() {
        let metadata = fs::symlink_metadata(&directory)?;
        if is_link(&metadata) {
            continue;
        }
        for entry in fs::read_dir(directory)? {
            let entry = entry?;
            visited += 1;
            if visited > MAX_SCAN_ENTRIES {
                return Ok((bytes, true));
            }
            let metadata = fs::symlink_metadata(entry.path())?;
            if is_link(&metadata) {
                continue;
            }
            let name = entry.file_name();
            let name = name.to_string_lossy();
            let category = if depth == 0 {
                match name.as_ref() {
                    "protected" => "protected",
                    "incidents" => "ordinary",
                    "diagnostics" => "diagnostics",
                    "traces" | "android-traces" => "traces",
                    "exports" => "exports",
                    ".android-derived-imports" | ".import-staging" => "temporary",
                    _ => category,
                }
            } else {
                category
            };
            if metadata.is_dir() {
                if depth >= 16 {
                    return Ok((bytes, true));
                }
                stack.push((entry.path(), depth + 1, category));
            } else if metadata.is_file() {
                let category = if name.ends_with(".tmp") || name.ends_with(".partial") {
                    "temporary"
                } else if category == "other"
                    && name.starts_with("stutter-")
                    && (name.ends_with(".jsonl") || name.ends_with(".jsonl.lz4"))
                {
                    "ordinary"
                } else {
                    category
                };
                let usage = bytes.entry(category).or_default();
                *usage = usage.saturating_add(metadata.len());
            }
        }
    }
    Ok((bytes, false))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn doctor_never_creates_a_missing_config_or_storage() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("missing/config.toml");
        assert!(inspect(&path).is_err());
        assert!(!path.parent().unwrap().exists());
        let path = directory.path().join("config.toml");
        let config = Config {
            logs_dir: directory.path().join("uninitialized"),
            ..Config::default()
        };
        let original = toml::to_string(&config).unwrap();
        fs::write(&path, &original).unwrap();
        let result = inspect(&path).unwrap();
        assert_eq!(result.exit_code(), crate::command_result::DEGRADED);
        assert_eq!(fs::read_to_string(&path).unwrap(), original);
        assert!(!config.logs_dir.exists());
        assert!(!path.with_extension("toml.bak").exists());
        assert_eq!(fs::read_dir(directory.path()).unwrap().count(), 1);
    }

    #[test]
    fn read_only_probe_accepts_linux_and_windows_status_shapes() {
        let report = DoctorReport {
            schema_version: 1,
            version: env!("CARGO_PKG_VERSION"),
            platform: std::env::consts::OS,
            architecture: std::env::consts::ARCH,
            status: "ok",
            checks: Vec::new(),
        }
        .with_live_status(Ok(json!({"recorder":{"reachable":true,"error":""}})));
        assert_eq!(report.exit_code(), crate::command_result::SUCCESS);
        assert!(
            report
                .checks
                .iter()
                .any(|check| check.code == "recorder.last_error" && check.status == "ok")
        );
        let degraded = DoctorReport {
            schema_version: 1,
            version: env!("CARGO_PKG_VERSION"),
            platform: std::env::consts::OS,
            architecture: std::env::consts::ARCH,
            status: "ok",
            checks: Vec::new(),
        }
        .with_live_status(Ok(json!({"recording":{"error":"disk_full"}})));
        assert_eq!(degraded.exit_code(), crate::command_result::DEGRADED);
    }
}
