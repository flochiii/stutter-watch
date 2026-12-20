//! Internal rotating diagnostic and crash logger (100 MB silent cap, independent of history budget).
use anyhow::Result;
use chrono::Utc;
use serde::{Deserialize, Serialize};
use std::{
    fs::{self, File, OpenOptions},
    io::{Read, Seek, SeekFrom, Write},
    path::{Path, PathBuf},
    sync::{Mutex, OnceLock},
};

const MAX_DIAG_TOTAL_BYTES: u64 = 100 * 1024 * 1024;
const MAX_DIAG_FILE_BYTES: u64 = 10 * 1024 * 1024;
const PENDING_CRASH_FILE: &str = "crash-pending.json";
const MAX_EXPORT_TAIL_BYTES: usize = 512 * 1024;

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
    current_path: Option<PathBuf>,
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
        current_path: None,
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
            && let Ok(json) = serde_json::to_vec_pretty(&report)
        {
            let _ = write_pending_crash(&state.dir, &json);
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
    state.current_path = None;
    state.current_bytes = 0;
    if !fs::symlink_metadata(&state.dir)
        .is_ok_and(|metadata| metadata.is_dir() && !is_link(&metadata))
    {
        return;
    }
    for _ in 0..1000 {
        state.seq = state.seq.wrapping_add(1);
        let name = format!(
            "diag-{}-{:03}.log",
            Utc::now().format("%Y%m%d-%H%M%S"),
            state.seq % 1000
        );
        let path = state.dir.join(name);
        match OpenOptions::new().create_new(true).write(true).open(&path) {
            Ok(file) => {
                state.current_file = Some(file);
                state.current_path = Some(path);
                return;
            }
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(_) => return,
        }
    }
}

fn write_pending_crash(dir: &Path, bytes: &[u8]) -> std::io::Result<()> {
    if !fs::symlink_metadata(dir).is_ok_and(|metadata| metadata.is_dir() && !is_link(&metadata)) {
        return Err(std::io::Error::other(
            "Diagnostic directory is not a regular directory",
        ));
    }
    let temporary = dir.join(format!(
        "crash-pending-{}-{}.tmp",
        std::process::id(),
        crate::model::now_ms()
    ));
    let mut file = OpenOptions::new()
        .create_new(true)
        .write(true)
        .open(&temporary)?;
    let result = file.write_all(bytes).and_then(|()| file.sync_all());
    drop(file);
    let result = result.and_then(|()| fs::rename(&temporary, dir.join(PENDING_CRASH_FILE)));
    if result.is_err() {
        let _ = fs::remove_file(&temporary);
    }
    result
}

fn enforce_cap() {
    let Some(lock) = LOGGER.get() else {
        return;
    };
    let (dir, current_path) = {
        let Ok(state) = lock.lock() else {
            return;
        };
        (state.dir.clone(), state.current_path.clone())
    };
    enforce_cap_in_dir(&dir, current_path.as_deref(), MAX_DIAG_TOTAL_BYTES);
}

fn is_link(metadata: &fs::Metadata) -> bool {
    if metadata.file_type().is_symlink() {
        return true;
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        metadata.file_attributes() & 0x400 != 0
    }
    #[cfg(not(windows))]
    {
        false
    }
}

fn owned_archive_name(name: &str) -> bool {
    name.strip_prefix("crash-")
        .and_then(|name| name.strip_suffix(".json"))
        .is_some_and(|timestamp| {
            !timestamp.is_empty() && timestamp.bytes().all(|byte| byte.is_ascii_digit())
        })
}

fn owned_log_name(name: &str) -> bool {
    let Some(stem) = name
        .strip_prefix("diag-")
        .and_then(|name| name.strip_suffix(".log"))
    else {
        return false;
    };
    stem.len() == 19
        && stem.bytes().enumerate().all(|(index, byte)| {
            if index == 8 || index == 15 {
                byte == b'-'
            } else {
                byte.is_ascii_digit()
            }
        })
}

fn diagnostic_files(dir: &Path) -> Vec<(PathBuf, std::time::SystemTime, u64)> {
    if !fs::symlink_metadata(dir).is_ok_and(|metadata| metadata.is_dir() && !is_link(&metadata)) {
        return Vec::new();
    }
    let Ok(entries) = fs::read_dir(dir) else {
        return Vec::new();
    };
    entries
        .filter_map(|e| e.ok())
        .filter_map(|e| {
            let path = e.path();
            let name = path.file_name()?.to_string_lossy();
            if !owned_log_name(&name) && !owned_archive_name(&name) && name != PENDING_CRASH_FILE {
                return None;
            }
            let meta = fs::symlink_metadata(&path).ok()?;
            if !meta.is_file() || is_link(&meta) {
                return None;
            }
            let modified = meta.modified().unwrap_or(std::time::UNIX_EPOCH);
            Some((path, modified, meta.len()))
        })
        .collect()
}

fn enforce_cap_in_dir(dir: &Path, current_path: Option<&Path>, max_total: u64) {
    let mut files = diagnostic_files(dir);
    files.sort_by(|a, b| a.1.cmp(&b.1).then_with(|| a.0.cmp(&b.0)));
    let mut total = files
        .iter()
        .fold(0u64, |total, (_, _, size)| total.saturating_add(*size));
    for (path, _, sz) in files {
        if total <= max_total {
            break;
        }
        if Some(path.as_path()) == current_path
            || path
                .file_name()
                .is_some_and(|name| name == PENDING_CRASH_FILE)
        {
            continue;
        }
        if fs::remove_file(&path).is_ok() {
            total = total.saturating_sub(sz);
        }
    }
}

fn open_regular_file(path: &Path) -> std::io::Result<File> {
    let metadata = fs::symlink_metadata(path)?;
    if !metadata.is_file() || is_link(&metadata) {
        return Err(std::io::Error::other(
            "Diagnostic file is not a regular file",
        ));
    }
    let mut options = OpenOptions::new();
    options.read(true);
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        options.custom_flags(0x0020_0000); // FILE_FLAG_OPEN_REPARSE_POINT
    }
    #[cfg(any(target_os = "linux", target_os = "android"))]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.custom_flags(libc::O_NOFOLLOW);
    }
    let file = options.open(path)?;
    let metadata = file.metadata()?;
    if !metadata.is_file() || is_link(&metadata) {
        return Err(std::io::Error::other(
            "Diagnostic file is not a regular file",
        ));
    }
    Ok(file)
}

fn read_tail(file: &mut File, max_bytes: usize) -> std::io::Result<String> {
    let length = file.metadata()?.len();
    let start = length.saturating_sub(max_bytes as u64);
    file.seek(SeekFrom::Start(start))?;
    let mut bytes =
        Vec::with_capacity(max_bytes.min(usize::try_from(length).unwrap_or(usize::MAX)));
    file.take(max_bytes as u64).read_to_end(&mut bytes)?;
    let mut skip = 0;
    if start > 0 {
        while skip < bytes.len().min(3) && bytes[skip] & 0xc0 == 0x80 {
            skip += 1;
        }
    }
    Ok(String::from_utf8_lossy(&bytes[skip..]).into_owned())
}

pub fn pending_crash(logs_dir: &Path) -> Option<CrashReport> {
    let dir = diag_dir(logs_dir);
    if !fs::symlink_metadata(&dir).is_ok_and(|metadata| metadata.is_dir() && !is_link(&metadata)) {
        return None;
    }
    let mut file = open_regular_file(&dir.join(PENDING_CRASH_FILE)).ok()?;
    let mut bytes = Vec::new();
    Read::by_ref(&mut file)
        .take(MAX_DIAG_FILE_BYTES + 1)
        .read_to_end(&mut bytes)
        .ok()?;
    if bytes.len() as u64 > MAX_DIAG_FILE_BYTES {
        return None;
    }
    serde_json::from_slice(&bytes).ok()
}

pub fn acknowledge_crash(logs_dir: &Path) {
    let dir = diag_dir(logs_dir);
    if !fs::symlink_metadata(&dir).is_ok_and(|metadata| metadata.is_dir() && !is_link(&metadata)) {
        return;
    }
    let pending = dir.join(PENDING_CRASH_FILE);
    if fs::symlink_metadata(&pending)
        .is_ok_and(|metadata| metadata.is_file() && !is_link(&metadata))
    {
        let archive = dir.join(format!("crash-{}.json", crate::model::now_ms()));
        let _ = fs::rename(&pending, archive);
    }
    let current = LOGGER
        .get()
        .and_then(|logger| logger.lock().ok())
        .filter(|state| state.dir == dir)
        .and_then(|state| state.current_path.clone());
    enforce_cap_in_dir(&dir, current.as_deref(), MAX_DIAG_TOTAL_BYTES);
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
    {
        let mut logs = diagnostic_files(&dir);
        logs.retain(|(path, _, _)| {
            path.file_name()
                .is_none_or(|name| name != PENDING_CRASH_FILE)
        });
        logs.sort_by(|a, b| a.1.cmp(&b.1).then_with(|| a.0.cmp(&b.0)));
        for (path, _, _) in logs
            .into_iter()
            .rev()
            .take(12)
            .collect::<Vec<_>>()
            .into_iter()
            .rev()
        {
            let name = path.file_name().unwrap_or_default().to_string_lossy();
            out.push_str(&format!("--- {name} ---\n"));
            if let Ok(mut file) = open_regular_file(&path) {
                match read_tail(&mut file, MAX_EXPORT_TAIL_BYTES) {
                    Ok(tail) => out.push_str(&tail),
                    Err(_) => out.push_str("[Diagnostic file could not be read]"),
                }
            } else {
                out.push_str("[Diagnostic file could not be read]");
            }
            out.push('\n');
        }
    }
    let out = crate::control::redact::redact_string(&out);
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
    fn export_reads_only_a_bounded_unicode_tail_from_large_logs() {
        let root = tempfile::tempdir().unwrap();
        let diagnostics = diag_dir(root.path());
        fs::create_dir(&diagnostics).unwrap();
        let path = diagnostics.join("diag-20261215-120000-001.log");
        let mut file = File::create(path).unwrap();
        file.write_all(b"PREFIX_MUST_NOT_BE_EXPORTED").unwrap();
        file.set_len(64 * 1024 * 1024).unwrap();
        file.seek(SeekFrom::End(0)).unwrap();
        file.write_all(("🙂".repeat(MAX_EXPORT_TAIL_BYTES / 4 + 4) + "END").as_bytes())
            .unwrap();
        drop(file);

        let destination = root.path().join("bundle.txt");
        export_bundle(&destination, root.path(), "synthetic test").unwrap();
        let output = fs::read_to_string(destination).unwrap();
        assert!(output.ends_with("END\n"));
        assert!(!output.contains("PREFIX_MUST_NOT_BE_EXPORTED"));
        assert!(!output.contains('\u{fffd}'));
        assert!(output.len() < MAX_EXPORT_TAIL_BYTES + 4096);
    }

    #[test]
    fn tail_tolerates_invalid_utf8_without_losing_the_valid_suffix() {
        let mut file = tempfile::tempfile().unwrap();
        file.write_all(b"ignored\xffvalid suffix").unwrap();
        assert_eq!(read_tail(&mut file, 12).unwrap(), "valid suffix");
        let tail = read_tail(&mut file, 13).unwrap();
        assert!(tail.ends_with("valid suffix"));
        assert!(tail.starts_with('\u{fffd}'));
    }

    #[test]
    fn quota_includes_owned_crash_archives_and_preserves_unknown_files() {
        let root = tempfile::tempdir().unwrap();
        let archive = root.path().join("crash-123.json");
        let log = root.path().join("diag-20261215-120000-001.log");
        let unknown = root.path().join("crash-personal.json");
        let unrelated = root.path().join("personal.log");
        for path in [&archive, &log, &unknown, &unrelated] {
            fs::write(path, [b'x'; 64]).unwrap();
        }
        File::options()
            .write(true)
            .open(&archive)
            .unwrap()
            .set_modified(std::time::UNIX_EPOCH)
            .unwrap();
        fs::create_dir(root.path().join("crash-999.json")).unwrap();
        enforce_cap_in_dir(root.path(), None, 64);
        assert!(!archive.exists());
        assert!(log.exists());
        assert!(unknown.exists());
        assert!(unrelated.exists());
        assert!(root.path().join("crash-999.json").is_dir());
    }

    #[test]
    fn quota_preserves_active_log_and_unacknowledged_crash() {
        let root = tempfile::tempdir().unwrap();
        let archive = root.path().join("crash-123.json");
        let current = root.path().join("diag-20261215-120000-001.log");
        let pending = root.path().join(PENDING_CRASH_FILE);
        for path in [&archive, &current, &pending] {
            fs::write(path, [b'x'; 64]).unwrap();
        }
        enforce_cap_in_dir(root.path(), Some(&current), 128);
        assert!(!archive.exists());
        assert!(current.exists());
        assert!(pending.exists());
    }

    #[cfg(unix)]
    #[test]
    fn quota_and_export_do_not_follow_file_or_directory_links() {
        use std::os::unix::fs::symlink;
        let root = tempfile::tempdir().unwrap();
        let outside = tempfile::tempdir().unwrap();
        let secret = outside.path().join("secret.txt");
        fs::write(&secret, "PRIVATE_LINK_TARGET").unwrap();
        let diagnostics = diag_dir(root.path());
        fs::create_dir(&diagnostics).unwrap();
        symlink(&secret, diagnostics.join("crash-123.json")).unwrap();
        enforce_cap_in_dir(&diagnostics, None, 0);
        let destination = root.path().join("bundle.txt");
        export_bundle(&destination, root.path(), "test").unwrap();
        assert!(
            !fs::read_to_string(&destination)
                .unwrap()
                .contains("PRIVATE_LINK_TARGET")
        );
        assert_eq!(fs::read_to_string(&secret).unwrap(), "PRIVATE_LINK_TARGET");
        fs::remove_file(diagnostics.join("crash-123.json")).unwrap();
        fs::remove_dir(&diagnostics).unwrap();
        fs::write(
            outside.path().join("crash-456.json"),
            "PRIVATE_DIRECTORY_TARGET",
        )
        .unwrap();
        symlink(outside.path(), &diagnostics).unwrap();
        enforce_cap_in_dir(&diagnostics, None, 0);
        export_bundle(&destination, root.path(), "test").unwrap();
        assert!(
            !fs::read_to_string(destination)
                .unwrap()
                .contains("PRIVATE_DIRECTORY_TARGET")
        );
        assert!(outside.path().join("crash-456.json").exists());
    }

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
