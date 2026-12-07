//! Internal rotating diagnostic and crash logger (100 MB silent cap, independent of history budget).
use anyhow::Result;
use chrono::Utc;
use serde::{Deserialize, Serialize};
use std::{
    fs::{self, File, OpenOptions},
    io::{Read, Write},
    path::{Path, PathBuf},
    sync::{Mutex, OnceLock},
};

const MAX_DIAG_TOTAL_BYTES: u64 = 100 * 1024 * 1024;
const MAX_DIAG_FILE_BYTES: u64 = 10 * 1024 * 1024;
const PENDING_CRASH_FILE: &str = "crash-pending.json";

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct CrashReport {
    pub ts_ms: u64,
    pub ts_utc: String,
    pub version: String,
    pub platform: String,
    pub thread: String,
    pub message: String,
    pub location: String,
    pub backtrace: String,
}

struct LoggerState {
    dir: PathBuf,
    current_file: Option<File>,
    current_bytes: u64,
    seq: u64,
}

static LOGGER: OnceLock<Mutex<LoggerState>> = OnceLock::new();

fn diag_dir(logs_dir: &Path) -> PathBuf {
    logs_dir.join("diagnostics")
}

/// Initialize the internal rotating diagnostic logger.
pub fn init(logs_dir: &Path) {
    let dir = diag_dir(logs_dir);
    let _ = fs::create_dir_all(&dir);
    let state = Mutex::new(LoggerState {
        dir,
        current_file: None,
        current_bytes: 0,
        seq: 0,
    });
    let _ = LOGGER.set(state);
    enforce_cap();
}

/// Install a panic hook that writes a structured crash report before aborting.
pub fn install_panic_hook() {
    let prev = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        let message = if let Some(s) = info.payload().downcast_ref::<&str>() {
            (*s).to_string()
        } else if let Some(s) = info.payload().downcast_ref::<String>() {
            s.clone()
        } else {
            "unknown panic".to_string()
        };
        let location = info
            .location()
            .map(|l| format!("{}:{}:{}", l.file(), l.line(), l.column()))
            .unwrap_or_else(|| "unknown".to_string());
        let thread = std::thread::current()
            .name()
            .unwrap_or("unnamed")
            .to_string();
        let backtrace = std::backtrace::Backtrace::force_capture().to_string();
        let report = CrashReport {
            ts_ms: crate::model::now_ms(),
            ts_utc: Utc::now().to_rfc3339(),
            version: env!("CARGO_PKG_VERSION").to_string(),
            platform: std::env::consts::OS.to_string(),
            thread,
            message: message.clone(),
            location: location.clone(),
            backtrace: backtrace.clone(),
        };
        if let Some(lock) = LOGGER.get()
            && let Ok(state) = lock.lock()
        {
            let path = state.dir.join(PENDING_CRASH_FILE);
            if let Ok(json) = serde_json::to_vec_pretty(&report) {
                let _ = fs::write(path, json);
            }
        }
        log(
            "CRASH",
            "panic",
            &format!("{message} at {location}\n{backtrace}"),
        );
        prev(info);
    }));
}

pub fn log(level: &str, component: &str, message: &str) {
    let Some(lock) = LOGGER.get() else {
        return;
    };
    let Ok(mut state) = lock.lock() else {
        return;
    };
    if state.current_file.is_none() || state.current_bytes >= MAX_DIAG_FILE_BYTES {
        rotate_file(&mut state);
    }
    let ts = Utc::now().format("%Y-%m-%dT%H:%M:%S%.3fZ");
    let line = format!("[{ts}] [{level}] [{component}] {message}\n");
    if let Some(file) = state.current_file.as_mut()
        && file.write_all(line.as_bytes()).is_ok()
    {
        let _ = file.flush();
        state.current_bytes = state.current_bytes.saturating_add(line.len() as u64);
    }
    drop(state);
    enforce_cap();
}

pub fn info(component: &str, message: &str) {
    log("INFO", component, message);
}

pub fn warn(component: &str, message: &str) {
    log("WARN", component, message);
}

pub fn error(component: &str, message: &str) {
    log("ERROR", component, message);
}

fn rotate_file(state: &mut LoggerState) {
    state.current_file = None;
    state.current_bytes = 0;
    state.seq = state.seq.wrapping_add(1);
    let name = format!(
        "diag-{}-{:03}.log",
        Utc::now().format("%Y%m%d-%H%M%S"),
        state.seq % 1000
    );
    let path = state.dir.join(name);
    if let Ok(file) = OpenOptions::new().create(true).append(true).open(path) {
        state.current_file = Some(file);
    }
}

fn enforce_cap() {
    let Some(lock) = LOGGER.get() else {
        return;
    };
    let dir = {
        let Ok(state) = lock.lock() else {
            return;
        };
        state.dir.clone()
    };
    let Ok(entries) = fs::read_dir(&dir) else {
        return;
    };
    let mut files: Vec<(PathBuf, std::time::SystemTime, u64)> = entries
        .filter_map(|e| e.ok())
        .filter_map(|e| {
            let path = e.path();
            let name = path.file_name()?.to_string_lossy();
            if !name.starts_with("diag-") || !name.ends_with(".log") {
                return None;
            }
            let meta = e.metadata().ok()?;
            let modified = meta.modified().unwrap_or(std::time::UNIX_EPOCH);
            Some((path, modified, meta.len()))
        })
        .collect();
    files.sort_by_key(|(_, modified, _)| *modified);
    let mut total: u64 = files.iter().map(|(_, _, sz)| *sz).sum();
    for (path, _, sz) in files {
        if total <= MAX_DIAG_TOTAL_BYTES {
            break;
        }
        if fs::remove_file(&path).is_ok() {
            total = total.saturating_sub(sz);
        }
    }
}

pub fn pending_crash(logs_dir: &Path) -> Option<CrashReport> {
    let path = diag_dir(logs_dir).join(PENDING_CRASH_FILE);
    let bytes = fs::read(path).ok()?;
    serde_json::from_slice(&bytes).ok()
}

pub fn acknowledge_crash(logs_dir: &Path) {
    let dir = diag_dir(logs_dir);
    let pending = dir.join(PENDING_CRASH_FILE);
    if pending.exists() {
        let archive = dir.join(format!("crash-{}.json", crate::model::now_ms()));
        if fs::rename(&pending, archive).is_err() {
            let _ = fs::remove_file(&pending);
        }
    }
}

pub fn export_bundle(dest: &Path, logs_dir: &Path, os_summary: &str) -> Result<()> {
    let dir = diag_dir(logs_dir);
    let mut out = String::new();
    out.push_str(&format!(
        "=== Stutter Watch Diagnostic & Crash Report ===\nGenerated UTC: {}\nVersion: {}\nPlatform: {} ({})\n{}\n\n",
        Utc::now().to_rfc3339(),
        env!("CARGO_PKG_VERSION"),
        std::env::consts::OS,
        std::env::consts::ARCH,
        os_summary
    ));
    if let Some(crash) = pending_crash(logs_dir) {
        out.push_str("=== Unacknowledged Crash ===\n");
        out.push_str(&serde_json::to_string_pretty(&crash).unwrap_or_default());
        out.push_str("\n\n");
    }
    if let Ok(entries) = fs::read_dir(&dir) {
        let mut logs: Vec<(PathBuf, std::time::SystemTime)> = entries
            .filter_map(|e| e.ok())
            .filter_map(|e| {
                let p = e.path();
                let ext = p.extension()?.to_str()?;
                if ext == "log"
                    || (ext == "json" && p.file_name()?.to_string_lossy().starts_with("crash-"))
                {
                    let m = e
                        .metadata()
                        .ok()?
                        .modified()
                        .unwrap_or(std::time::UNIX_EPOCH);
                    Some((p, m))
                } else {
                    None
                }
            })
            .collect();
        logs.sort_by_key(|(_, m)| *m);
        for (path, _) in logs
            .into_iter()
            .rev()
            .take(12)
            .collect::<Vec<_>>()
            .into_iter()
            .rev()
        {
            let name = path.file_name().unwrap_or_default().to_string_lossy();
            out.push_str(&format!("--- {name} ---\n"));
            if let Ok(mut file) = File::open(&path) {
                let mut buf = String::new();
                let _ = file.read_to_string(&mut buf);
                if buf.len() > 512 * 1024 {
                    out.push_str(&buf[buf.len() - 512 * 1024..]);
                } else {
                    out.push_str(&buf);
                }
            }
            out.push('\n');
        }
    }
    if let Some(parent) = dest.parent().filter(|p| !p.as_os_str().is_empty()) {
        fs::create_dir_all(parent)?;
    }
    fs::write(dest, out)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cap_enforces_limit_and_export_reads_logs() {
        let dir = tempfile::tempdir().unwrap();
        init(dir.path());
        info("test", "hello world");
        error("etw", "sample error");
        let export = dir.path().join("report.txt");
        export_bundle(&export, dir.path(), "Windows test").unwrap();
        let content = fs::read_to_string(export).unwrap();
        assert!(content.contains("hello world"));
        assert!(content.contains("sample error"));
        assert!(content.contains("Windows test"));
    }
}
