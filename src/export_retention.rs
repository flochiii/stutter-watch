//! Retention applies only to immutable internal copies registered by this module.
use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    fs::{self, File, OpenOptions},
    io::{Read, Write},
    path::{Path, PathBuf},
    sync::atomic::{AtomicU64, Ordering},
};

const MAX_BYTES: u64 = 100_000_000;
const MAX_AGE_MS: u64 = 7 * 86_400_000;
const MAX_MANIFEST_BYTES: u64 = 8 * 1024 * 1024;
const MANIFEST: &str = ".owned-exports.json";
static SERIAL: AtomicU64 = AtomicU64::new(0);

#[derive(Default, Serialize, Deserialize)]
struct Registry {
    schema_version: u32,
    entries: Vec<OwnedCopy>,
}
#[derive(Clone, Serialize, Deserialize)]
struct OwnedCopy {
    filename: String,
    sha256: String,
    bytes: u64,
    created_ms: u64,
}

#[derive(Clone, Debug, Default, Serialize)]
pub struct ExportCleanupReport {
    pub removed_copies: usize,
    pub deferred_copies: usize,
    pub managed_bytes: u64,
}

/// Perform periodic retention without creating a directory on a new installation.
pub fn maintain_exports(root: &Path) -> Result<ExportCleanupReport> {
    let candidate = root.join("exports");
    match fs::symlink_metadata(&candidate) {
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            return Ok(ExportCleanupReport::default());
        }
        Err(error) => return Err(error.into()),
        Ok(_) => {}
    }
    let directory = export_directory(root)?;
    let _registry_lock = registry_lock(&directory)?;
    let mut registry = load_registry(&directory)?;
    let report = cleanup(
        &directory,
        &mut registry,
        crate::model::now_ms(),
        0,
        MAX_BYTES,
        MAX_AGE_MS,
    )?;
    write_registry(&directory, &registry)?;
    Ok(report)
}

pub(super) struct SavedCopy {
    pub filename: String,
    pub removed_copies: usize,
}

/// Keep this guard alive while reading an internal copy (for example, Save As).
/// Cleanup also honors these shared locks across application processes.
pub struct ExportLease {
    _file: File,
}

/// Revoke internal ownership before writing a user-selected Save As destination.
/// An explicit user copy stays outside automatic retention even inside exports/.
pub fn preserve_destination(root: &Path, destination: &Path) -> Result<()> {
    let root = root.canonicalize()?;
    let candidate = root.join("exports");
    if !candidate.exists() {
        return Ok(());
    }
    let Some(parent) = destination.parent() else {
        return Ok(());
    };
    if parent.canonicalize()? != candidate.canonicalize()? {
        return Ok(());
    }
    let directory = export_directory(&root)?;
    let _registry_lock = registry_lock(&directory)?;
    let mut registry = load_registry(&directory)?;
    let name = destination
        .file_name()
        .context("Invalid export destination")?;
    let old_len = registry.entries.len();
    registry
        .entries
        .retain(|entry| !same_filename(&entry.filename, name));
    if old_len != registry.entries.len() {
        write_registry(&directory, &registry)?;
    }
    Ok(())
}

fn same_filename(owned: &str, destination: &std::ffi::OsStr) -> bool {
    #[cfg(windows)]
    {
        destination.to_string_lossy().eq_ignore_ascii_case(owned)
    }
    #[cfg(not(windows))]
    {
        std::ffi::OsStr::new(owned) == destination
    }
}

pub fn lease_export(root: &Path, filename: &str) -> Result<ExportLease> {
    let directory = export_directory(root)?;
    let _registry_lock = registry_lock(&directory)?;
    let registry = load_registry(&directory)?;
    let owned = registry
        .entries
        .iter()
        .find(|entry| entry.filename == filename)
        .context("Export is not a registered internal copy")?;
    let path = owned_path(&directory, owned)?;
    let mut file = File::open(&path)?;
    try_lock_file(&file, LockMode::Shared).context("Internal export is currently being cleaned")?;
    verify_copy(&mut file, owned)?;
    Ok(ExportLease { _file: file })
}

pub(super) fn save(root: &Path, format: &str, bytes: &[u8]) -> Result<SavedCopy> {
    save_with_limits(
        root,
        format,
        bytes,
        crate::model::now_ms(),
        MAX_BYTES,
        MAX_AGE_MS,
    )
}

fn save_with_limits(
    root: &Path,
    format: &str,
    bytes: &[u8],
    now: u64,
    maximum: u64,
    age: u64,
) -> Result<SavedCopy> {
    ensure!(
        ["json", "md", "png"].contains(&format),
        "Unsupported export format"
    );
    ensure!(
        bytes.len() as u64 <= maximum,
        "Report exceeds the internal export budget; choose a smaller report"
    );
    let directory = export_directory(root)?;
    let _registry_lock = registry_lock(&directory)?;
    let mut registry = load_registry(&directory)?;
    let cleaned = cleanup(
        &directory,
        &mut registry,
        now,
        bytes.len() as u64,
        maximum,
        age,
    )?;
    // Persist cleanup even if creating the new copy fails.
    write_registry(&directory, &registry)?;
    let serial = SERIAL.fetch_add(1, Ordering::Relaxed);
    let name = format!("analysis-{now}-{}-{serial}.{format}", std::process::id());
    let path = directory.join(&name);
    let partial = directory.join(format!(
        ".export-partial-{}-{now}-{serial}",
        std::process::id()
    ));
    let mut partial_guard = write_partial(&partial, bytes)?;
    // Publish without replacing any existing file, including a concurrent Save As.
    if let Err(error) = crate::file_publish::rename_no_replace(&partial, &path) {
        return Err(partial_cleanup_error(
            &partial,
            error,
            "Unable to publish internal export",
        ));
    }
    partial_guard.0 = None;
    let owned = OwnedCopy {
        filename: name.clone(),
        sha256: format!("{:x}", Sha256::digest(bytes)),
        bytes: bytes.len() as u64,
        created_ms: now,
    };
    registry.entries.push(owned.clone());
    if let Err(error) = write_registry(&directory, &registry) {
        // The path is ours only while the original immutable contents still match.
        let cleanup_result = (|| -> Result<()> {
            let path = owned_path(&directory, &owned)?;
            verify_copy(&mut File::open(&path)?, &owned)?;
            fs::remove_file(&path)?;
            Ok(())
        })();
        return match cleanup_result {
            Ok(()) => Err(error.context("Unable to register internal export; partial output removed")),
            Err(cleanup) => Err(error.context(format!("Unable to register internal export; removing the created copy also failed: {cleanup:#}"))),
        };
    }
    Ok(SavedCopy {
        filename: name,
        removed_copies: cleaned.removed_copies,
    })
}

fn write_partial(path: &Path, bytes: &[u8]) -> Result<PartialCopy> {
    write_partial_with(path, bytes, |file, bytes| {
        file.write_all(bytes)?;
        file.sync_all()
    })
}

fn write_partial_with<F>(path: &Path, bytes: &[u8], write: F) -> Result<PartialCopy>
where
    F: FnOnce(&mut File, &[u8]) -> std::io::Result<()>,
{
    let mut file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(path)
        .context("Unable to create internal export staging file")?;
    let guard = PartialCopy(Some(path.to_path_buf()));
    if let Err(error) = write(&mut file, bytes) {
        drop(file);
        return Err(partial_cleanup_error(
            path,
            error,
            "Unable to write or sync internal export",
        ));
    }
    Ok(guard)
}

fn partial_cleanup_error(path: &Path, error: std::io::Error, context: &str) -> anyhow::Error {
    match fs::remove_file(path) {
        Ok(()) => anyhow::Error::new(error).context(format!("{context}; partial output removed")),
        Err(cleanup) if cleanup.kind() == std::io::ErrorKind::NotFound => {
            anyhow::Error::new(error).context(context.to_owned())
        }
        Err(cleanup) => anyhow::Error::new(error).context(format!(
            "{context}; removing partial output also failed: {cleanup}"
        )),
    }
}

struct PartialCopy(Option<PathBuf>);
impl Drop for PartialCopy {
    fn drop(&mut self) {
        if let Some(path) = &self.0 {
            let _ = fs::remove_file(path);
        }
    }
}

fn export_directory(root: &Path) -> Result<PathBuf> {
    let root = root
        .canonicalize()
        .context("Recording root is unavailable")?;
    let directory = root.join("exports");
    ensure_regular(&directory, true)?;
    match fs::create_dir(&directory) {
        Ok(()) => {}
        Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {}
        Err(error) => return Err(error.into()),
    }
    ensure_regular(&directory, true)?;
    ensure!(
        directory.canonicalize()? == directory,
        "Export directory must not redirect outside its recording root"
    );
    Ok(directory)
}

fn ensure_regular(path: &Path, directory: bool) -> Result<()> {
    match fs::symlink_metadata(path) {
        Ok(metadata) => {
            #[cfg(windows)]
            let reparse = {
                use std::os::windows::fs::MetadataExt;
                metadata.file_attributes() & 0x400 != 0
            };
            #[cfg(not(windows))]
            let reparse = false;
            ensure!(
                !metadata.file_type().is_symlink() && !reparse,
                "Internal export paths must not be links or reparse points"
            );
            ensure!(
                if directory {
                    metadata.is_dir()
                } else {
                    metadata.is_file()
                },
                "Invalid internal export file type"
            );
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        Err(error) => return Err(error.into()),
    }
    Ok(())
}

fn registry_lock(directory: &Path) -> Result<File> {
    let path = directory.join(".owned-exports.lock");
    ensure_regular(&path, false)?;
    let file = OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(path)?;
    for attempt in 0..100 {
        match try_lock_file(&file, LockMode::Exclusive) {
            Ok(()) => return Ok(file),
            Err(error) if error.kind() == std::io::ErrorKind::WouldBlock && attempt < 99 => {
                std::thread::sleep(std::time::Duration::from_millis(20));
            }
            Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                anyhow::bail!("Another export operation is in progress; retry after it completes",);
            }
            Err(error) => {
                return Err(error).context("Could not lock the internal export registry");
            }
        }
    }
    unreachable!("registry lock retry loop returns on success or final error")
}

fn owned_path(directory: &Path, entry: &OwnedCopy) -> Result<PathBuf> {
    let name = &entry.filename;
    ensure!(
        name.starts_with("analysis-")
            && name.len() <= 160
            && name
                .bytes()
                .all(|c| c.is_ascii_alphanumeric() || c == b'-' || c == b'.')
            && [".json", ".md", ".png"]
                .iter()
                .any(|suffix| name.ends_with(suffix)),
        "Invalid registered export filename"
    );
    ensure!(
        entry.sha256.len() == 64 && entry.sha256.bytes().all(|b| b.is_ascii_hexdigit()),
        "Invalid registered export digest"
    );
    let path = directory.join(name);
    ensure_regular(&path, false)?;
    Ok(path)
}

fn load_registry(directory: &Path) -> Result<Registry> {
    let path = directory.join(MANIFEST);
    ensure_regular(&path, false)?;
    let mut file = match File::open(&path) {
        Ok(file) => file,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            return Ok(Registry {
                schema_version: 1,
                entries: Vec::new(),
            });
        }
        Err(error) => return Err(error.into()),
    };
    let mut bytes = Vec::new();
    Read::by_ref(&mut file)
        .take(MAX_MANIFEST_BYTES + 1)
        .read_to_end(&mut bytes)?;
    ensure!(
        bytes.len() as u64 <= MAX_MANIFEST_BYTES,
        "Internal export registry exceeds its size bound"
    );
    let registry: Registry = serde_json::from_slice(&bytes)
        .context("Internal export registry is damaged; no files were selected for cleanup")?;
    ensure!(
        registry.schema_version == 1,
        "Unsupported internal export registry version"
    );
    let mut names = std::collections::BTreeSet::new();
    for entry in &registry.entries {
        owned_path(directory, entry)?;
        ensure!(
            names.insert(&entry.filename),
            "Duplicate entry in internal export registry"
        );
    }
    Ok(registry)
}

fn write_registry(directory: &Path, registry: &Registry) -> Result<()> {
    let path = directory.join(MANIFEST);
    ensure_regular(&path, false)?;
    let bytes = serde_json::to_vec(registry)?;
    ensure!(
        bytes.len() as u64 <= MAX_MANIFEST_BYTES,
        "Internal export registry exceeds its size bound"
    );
    let partial = directory.join(format!(
        ".export-registry-{}-{}.tmp",
        std::process::id(),
        SERIAL.fetch_add(1, Ordering::Relaxed)
    ));
    let _guard = write_partial(&partial, &bytes)?;
    if let Err(error) = fs::rename(&partial, path) {
        return Err(partial_cleanup_error(
            &partial,
            error,
            "Unable to commit internal export registry",
        ));
    }
    Ok(())
}

fn verify_copy(file: &mut File, entry: &OwnedCopy) -> Result<()> {
    use std::io::{Seek, SeekFrom};
    ensure!(
        file.metadata()?.len() == entry.bytes,
        "An internal export was changed; preserve it and remove it manually if desired"
    );
    file.seek(SeekFrom::Start(0))?;
    let mut hash = Sha256::new();
    let mut remaining = entry.bytes;
    let mut buffer = [0u8; 65_536];
    while remaining > 0 {
        let count = file.read(&mut buffer[..remaining.min(65_536) as usize])?;
        ensure!(count > 0, "Internal export ended unexpectedly");
        hash.update(&buffer[..count]);
        remaining -= count as u64;
    }
    ensure!(
        format!("{:x}", hash.finalize()).eq_ignore_ascii_case(&entry.sha256),
        "An internal export was changed; preserve it and remove it manually if desired"
    );
    Ok(())
}

fn cleanup(
    directory: &Path,
    registry: &mut Registry,
    now: u64,
    incoming: u64,
    maximum: u64,
    age: u64,
) -> Result<ExportCleanupReport> {
    registry.entries.sort_by(|a, b| {
        a.created_ms
            .cmp(&b.created_ms)
            .then_with(|| a.filename.cmp(&b.filename))
    });
    let mut present = Vec::new();
    for entry in std::mem::take(&mut registry.entries) {
        let path = owned_path(directory, &entry)?;
        match fs::symlink_metadata(&path) {
            Ok(_) => present.push(entry),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => return Err(error.into()),
        }
    }
    registry.entries = present;
    let mut total = registry.entries.iter().try_fold(0u64, |total, entry| {
        total
            .checked_add(entry.bytes)
            .context("Internal export size overflow")
    })?;
    let mut removed = std::collections::BTreeSet::new();
    let mut deferred_copies = 0;
    for entry in &registry.entries {
        if now.saturating_sub(entry.created_ms) <= age && total.saturating_add(incoming) <= maximum
        {
            continue;
        }
        let path = owned_path(directory, entry)?;
        let mut file = File::open(&path)?;
        match try_lock_file(&file, LockMode::Exclusive) {
            Ok(()) => {}
            Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                deferred_copies += 1;
                continue;
            }
            Err(error) => return Err(error.into()),
        }
        verify_copy(&mut file, entry)?;
        ensure_regular(&path, false)?;
        fs::remove_file(&path)
            .context("Unable to clean an expired internal export; no new report was written")?;
        total = total.saturating_sub(entry.bytes);
        removed.insert(entry.filename.clone());
    }
    registry
        .entries
        .retain(|entry| !removed.contains(&entry.filename));
    ensure!(
        total.saturating_add(incoming) <= maximum,
        "Internal export budget is full with copies currently in use; finish reading them and retry"
    );
    Ok(ExportCleanupReport {
        removed_copies: removed.len(),
        deferred_copies,
        managed_bytes: total,
    })
}

#[derive(Clone, Copy)]
enum LockMode {
    Shared,
    Exclusive,
}

/// `std::fs::File::{try_lock,try_lock_shared}` is unsupported on Android in
/// Rust 1.97, so use the platform advisory-lock syscall there.
fn try_lock_file(file: &File, mode: LockMode) -> std::io::Result<()> {
    #[cfg(target_os = "android")]
    {
        use std::os::fd::AsRawFd;
        let operation = match mode {
            LockMode::Shared => libc::LOCK_SH | libc::LOCK_NB,
            LockMode::Exclusive => libc::LOCK_EX | libc::LOCK_NB,
        };
        // SAFETY: file owns a live descriptor for the call; flock retains the
        // advisory lock until the descriptor is closed.
        let result = unsafe { libc::flock(file.as_raw_fd(), operation) };
        if result == 0 {
            Ok(())
        } else {
            Err(std::io::Error::last_os_error())
        }
    }
    #[cfg(not(target_os = "android"))]
    {
        match mode {
            LockMode::Shared => file.try_lock_shared(),
            LockMode::Exclusive => file.try_lock(),
        }
        .map_err(|error| match error {
            std::fs::TryLockError::WouldBlock => {
                std::io::Error::from(std::io::ErrorKind::WouldBlock)
            }
            std::fs::TryLockError::Error(error) => error,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn export_registry_lock_reports_contention_and_releases_with_the_file() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join(".lock");
        let first = OpenOptions::new()
            .read(true)
            .write(true)
            .create_new(true)
            .open(&path)
            .unwrap();
        try_lock_file(&first, LockMode::Exclusive).unwrap();
        let second = OpenOptions::new()
            .read(true)
            .write(true)
            .open(&path)
            .unwrap();
        assert_eq!(
            try_lock_file(&second, LockMode::Exclusive)
                .unwrap_err()
                .kind(),
            std::io::ErrorKind::WouldBlock
        );
        drop(first);
        try_lock_file(&second, LockMode::Exclusive).unwrap();
    }

    #[test]
    fn quota_removes_oldest_owned_copy_and_preserves_legacy_and_user_files() {
        let root = tempfile::tempdir().unwrap();
        let directory = export_directory(root.path()).unwrap();
        fs::write(directory.join("analysis-legacy.json"), b"legacy").unwrap();
        let selected_destination = root.path().join("my-report.json");
        fs::write(&selected_destination, b"user").unwrap();
        let first = save_with_limits(root.path(), "json", b"one", 1, 6, 100).unwrap();
        let second = save_with_limits(root.path(), "json", b"two", 2, 6, 100).unwrap();
        let third = save_with_limits(root.path(), "json", b"new", 3, 6, 100).unwrap();
        assert_eq!(third.removed_copies, 1);
        assert!(!directory.join(first.filename).exists());
        assert!(directory.join(second.filename).exists());
        assert!(directory.join(third.filename).exists());
        assert_eq!(
            fs::read(directory.join("analysis-legacy.json")).unwrap(),
            b"legacy"
        );
        assert_eq!(fs::read(selected_destination).unwrap(), b"user");
    }
    #[test]
    fn age_cleanup_and_leases_are_respected() {
        let root = tempfile::tempdir().unwrap();
        let first = save_with_limits(root.path(), "md", b"old", 1, 100, 10).unwrap();
        let lease = lease_export(root.path(), &first.filename).unwrap();
        let second = save_with_limits(root.path(), "md", b"new", 20, 100, 10).unwrap();
        assert_eq!(second.removed_copies, 0);
        assert!(root.path().join("exports").join(&first.filename).exists());
        drop(lease);
        let third = save_with_limits(root.path(), "md", b"end", 21, 100, 10).unwrap();
        assert_eq!(third.removed_copies, 1);
        assert!(!root.path().join("exports").join(first.filename).exists());
    }
    #[test]
    fn modified_owned_copy_and_full_in_use_budget_fail_explicitly() {
        let root = tempfile::tempdir().unwrap();
        let saved = save_with_limits(root.path(), "json", b"one", 1, 3, 100).unwrap();
        let path = root.path().join("exports").join(&saved.filename);
        let lease = lease_export(root.path(), &saved.filename).unwrap();
        assert!(save_with_limits(root.path(), "json", b"two", 2, 3, 100).is_err());
        assert_eq!(fs::read(&path).unwrap(), b"one");
        drop(lease);
        fs::write(&path, b"MODIFIED").unwrap();
        assert!(save_with_limits(root.path(), "json", b"two", 3, 3, 100).is_err());
        assert_eq!(fs::read(&path).unwrap(), b"MODIFIED");
    }
    #[test]
    fn damaged_or_unknown_registry_never_selects_legacy_files_for_cleanup() {
        let root = tempfile::tempdir().unwrap();
        let directory = export_directory(root.path()).unwrap();
        let legacy = directory.join("analysis-legacy.json");
        fs::write(&legacy, b"keep").unwrap();
        for bytes in [
            b"broken".as_slice(),
            br#"{"schema_version":2,"entries":[]}"#.as_slice(),
        ] {
            fs::write(directory.join(MANIFEST), bytes).unwrap();
            assert!(save_with_limits(root.path(), "json", b"new", 10, 3, 1).is_err());
            assert_eq!(fs::read(&legacy).unwrap(), b"keep");
        }
    }
    #[cfg(unix)]
    #[test]
    fn linked_directory_and_registered_link_targets_are_never_cleaned() {
        use std::os::unix::fs::symlink;
        let root = tempfile::tempdir().unwrap();
        let outside = tempfile::tempdir().unwrap();
        fs::write(outside.path().join("analysis-private.json"), b"private").unwrap();
        symlink(outside.path(), root.path().join("exports")).unwrap();
        assert!(save_with_limits(root.path(), "json", b"new", 1, 3, 10).is_err());
        fs::remove_file(root.path().join("exports")).unwrap();
        let saved = save_with_limits(root.path(), "json", b"old", 1, 3, 10).unwrap();
        let path = root.path().join("exports").join(saved.filename);
        fs::remove_file(&path).unwrap();
        symlink(outside.path().join("analysis-private.json"), path).unwrap();
        assert!(save_with_limits(root.path(), "json", b"new", 20, 3, 10).is_err());
        assert_eq!(
            fs::read(outside.path().join("analysis-private.json")).unwrap(),
            b"private"
        );
    }
}

#[cfg(test)]
mod failure_tests {
    use super::*;

    #[test]
    fn failing_write_removes_only_its_own_partial_copy() {
        let root = tempfile::tempdir().unwrap();
        let partial = root.path().join("partial");
        let error = match write_partial_with(&partial, b"report", |file, _| {
            file.write_all(b"partial")?;
            Err(std::io::Error::other("simulated disk full"))
        }) {
            Ok(_) => panic!("injected write failure must fail"),
            Err(error) => error,
        };
        assert!(format!("{error:#}").contains("partial output removed"));
        assert!(!partial.exists());
        fs::write(&partial, b"foreign file").unwrap();
        assert!(write_partial(&partial, b"must not overwrite").is_err());
        assert_eq!(fs::read(partial).unwrap(), b"foreign file");
    }

    #[test]
    fn explicit_save_as_destination_is_removed_from_automatic_retention() {
        let root = tempfile::tempdir().unwrap();
        let saved =
            save_with_limits(root.path(), "json", b"old", 1, MAX_BYTES, MAX_AGE_MS).unwrap();
        let destination = root.path().join("exports").join(saved.filename);
        preserve_destination(root.path(), &destination).unwrap();
        fs::write(&destination, b"user-selected copy").unwrap();
        assert_eq!(maintain_exports(root.path()).unwrap().removed_copies, 0);
        assert_eq!(fs::read(destination).unwrap(), b"user-selected copy");
    }

    #[cfg(windows)]
    #[test]
    fn save_as_revokes_ownership_using_windows_case_insensitive_filename_rules() {
        let root = tempfile::tempdir().unwrap();
        let saved =
            save_with_limits(root.path(), "json", b"old", 1, MAX_BYTES, MAX_AGE_MS).unwrap();
        let destination = root
            .path()
            .join("exports")
            .join(saved.filename.to_ascii_uppercase());
        preserve_destination(root.path(), &destination).unwrap();
        // Windows path lookup resolves this case variant to the owned file.
        fs::write(&destination, b"user-selected copy").unwrap();
        assert_eq!(maintain_exports(root.path()).unwrap().removed_copies, 0);
        assert_eq!(fs::read(destination).unwrap(), b"user-selected copy");
    }

    #[test]
    fn periodic_cleanup_preserves_legacy_and_does_not_create_new_exports_directory() {
        let root = tempfile::tempdir().unwrap();
        assert_eq!(maintain_exports(root.path()).unwrap().removed_copies, 0);
        assert!(!root.path().join("exports").exists());
        let saved =
            save_with_limits(root.path(), "json", b"old", 1, MAX_BYTES, MAX_AGE_MS).unwrap();
        let legacy = root.path().join("exports/analysis-legacy.json");
        fs::write(&legacy, b"user copy").unwrap();
        let report = maintain_exports(root.path()).unwrap();
        assert_eq!(report.removed_copies, 1);
        assert_eq!(report.managed_bytes, 0);
        assert!(!root.path().join("exports").join(saved.filename).exists());
        assert_eq!(fs::read(legacy).unwrap(), b"user copy");
    }
}
