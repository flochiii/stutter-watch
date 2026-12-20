//! Small local startup diagnostics, independent of the telemetry writer.
use serde::Serialize;
use std::{
    path::{Path, PathBuf},
    sync::{Mutex, OnceLock},
    time::Instant,
};

static TRACE: OnceLock<Mutex<Trace>> = OnceLock::new();

#[derive(Serialize)]
struct Event {
    ts_ms: u64,
    elapsed_ms: u64,
    phase: String,
}

#[derive(Serialize)]
struct Trace {
    pid: u32,
    events: Vec<Event>,
    error: Option<String>,
    #[serde(skip)]
    path: PathBuf,
    #[serde(skip)]
    started: Option<Instant>,
}

pub fn begin(config: &Path) {
    let mut name = config.file_name().unwrap_or_default().to_os_string();
    name.push(".startup.json");
    let path = config.with_file_name(name);
    if let Some(parent) = path.parent().filter(|p| !p.as_os_str().is_empty()) {
        let _ = std::fs::create_dir_all(parent);
    }
    let _ = TRACE.set(Mutex::new(Trace {
        pid: std::process::id(),
        events: Vec::new(),
        error: None,
        path,
        started: Some(Instant::now()),
    }));
    phase("process.started");
}

pub fn phase(name: &str) {
    record(name, None);
}

pub fn failed(error: &str) {
    record("recorder.failed", Some(error));
}

fn record(name: &str, error: Option<&str>) {
    let Some(trace) = TRACE.get() else { return };
    let mut trace = trace.lock().unwrap_or_else(|p| p.into_inner());
    let elapsed_ms = trace.started.map_or(0, |t| t.elapsed().as_millis() as u64);
    if trace.events.len() >= 64 {
        trace.events.remove(1); // Retain the process start and most recent phases.
    }
    trace.events.push(Event {
        ts_ms: crate::model::now_ms(),
        elapsed_ms,
        phase: name.chars().take(160).collect(),
    });
    if let Some(error) = error {
        trace.error = Some(error.chars().take(2048).collect());
    }
    if let Ok(json) = serde_json::to_vec_pretty(&*trace) {
        let temporary = trace.path.with_extension("json.tmp");
        if std::fs::write(&temporary, json).is_ok() {
            let _ = std::fs::rename(temporary, &trace.path);
        }
    }
}

/// Crash-loop breaker state stored alongside config as `<config>.crash-loop.json`.
#[derive(Default, serde::Serialize, serde::Deserialize)]
struct CrashLoopState {
    consecutive_failures: u32,
    last_ts_ms: u64,
}

fn crash_loop_path(config: &Path) -> PathBuf {
    let mut name = config.file_name().unwrap_or_default().to_os_string();
    name.push(".crash-loop.json");
    config.with_file_name(name)
}

/// Record a startup attempt and return `true` if recent rapid failures suggest safe mode.
pub fn check_and_arm_crash_breaker(config: &Path) -> bool {
    let path = crash_loop_path(config);
    let now = crate::model::now_ms();
    let mut state: CrashLoopState = std::fs::read_to_string(&path)
        .ok()
        .and_then(|s| serde_json::from_str(&s).ok())
        .unwrap_or_default();
    if now.saturating_sub(state.last_ts_ms) > 120_000 {
        state.consecutive_failures = 0;
    }
    state.consecutive_failures = state.consecutive_failures.saturating_add(1);
    state.last_ts_ms = now;
    if let Ok(bytes) = serde_json::to_vec_pretty(&state) {
        let _ = std::fs::write(&path, bytes);
    }
    state.consecutive_failures >= 3
}

/// Clear the crash-loop counter after a healthy run or controlled shutdown.
pub fn clear_crash_breaker(config: &Path) {
    let _ = std::fs::remove_file(crash_loop_path(config));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn crash_breaker_triggers_on_third_consecutive_failure_and_clears() {
        let dir = tempfile::tempdir().unwrap();
        let cfg = dir.path().join("config.toml");
        assert!(!check_and_arm_crash_breaker(&cfg));
        assert!(!check_and_arm_crash_breaker(&cfg));
        assert!(check_and_arm_crash_breaker(&cfg));
        clear_crash_breaker(&cfg);
        assert!(!check_and_arm_crash_breaker(&cfg));
    }
}
