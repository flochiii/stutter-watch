#[cfg(windows)]
use super::verify::write_new_file;
#[cfg(any(windows, test))]
use super::{
    install::allocate_backup_path,
    verify::{MAX_STAGE_DIR_ATTEMPTS, random_hex},
};
#[cfg(any(windows, target_os = "linux", test))]
use anyhow::{Context, Result, ensure};
#[cfg(any(windows, target_os = "linux", test))]
use std::{
    fs,
    path::{Path, PathBuf},
};

#[cfg(any(windows, test))]
pub(super) const UPDATE_RECEIPT_FILE: &str = ".stutter-watch-update.json";
#[cfg(any(windows, test))]
pub(super) const UPDATE_RECEIPT_TEMP_PREFIX: &str = ".stutter-watch-update.json.tmp-";
#[cfg(any(windows, test))]
const UPDATE_RECOVERY_LOCK_FILE: &str = ".stutter-watch-update.lock";
#[cfg(any(windows, test))]
pub(super) const UPDATE_RECEIPT_SCHEMA_VERSION: u32 = 3;

#[cfg(any(windows, test))]
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum ReceiptPhase {
    Staging,
    Replacing,
    AwaitingStartup,
    Launching,
    Done,
}

#[cfg(any(windows, test))]
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub(super) struct UpdateReceiptEntry {
    pub(super) dest: String,
    pub(super) backup: Option<String>,
    #[serde(default)]
    pub(super) old_sha256: Option<String>,
    #[serde(default)]
    pub(super) new_sha256: Option<String>,
    #[serde(default)]
    pub(super) staged: Option<String>,
}

#[cfg(any(windows, test))]
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub(super) struct UpdateReceipt {
    pub(super) schema_version: u32,
    pub(super) from_version: String,
    pub(super) to_version: String,
    pub(super) started_ms: u64,
    pub(super) phase: ReceiptPhase,
    pub(super) entries: Vec<UpdateReceiptEntry>,
    #[serde(default)]
    pub(super) executable: Option<String>,
    #[serde(default)]
    pub(super) launch_pid: Option<u32>,
    #[serde(default)]
    pub(super) launch_process_created: Option<u64>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RecoveryLogLevel {
    Info,
    Warn,
    Error,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RecoveryLogEntry {
    pub level: RecoveryLogLevel,
    pub message: String,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct UpdateRecoveryReport {
    pub restored_count: usize,
    pub cleaned_count: usize,
    pub error_count: usize,
    pub entries: Vec<RecoveryLogEntry>,
    /// Set after a failed new-version launch is fully rolled back. Startup must
    /// relaunch this restored executable and exit before starting collection.
    pub relaunch_executable: Option<PathBuf>,
    /// Rollback is incomplete, so the current executable must not start recording.
    pub startup_blocked: bool,
    /// A child PowerShell helper must finish rollback after the current image exits.
    pub rollback_helper_required: bool,
}

#[cfg(any(windows, test))]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum LaunchProcessStatus {
    Alive,
    Exited,
    Unknown,
}

#[cfg(any(windows, test))]
pub(super) struct UpdateRecoveryLock {
    #[cfg(not(windows))]
    path: PathBuf,
    file: Option<fs::File>,
}

#[cfg(any(windows, test))]
impl UpdateRecoveryLock {
    fn acquire(directory: &Path) -> Result<Option<Self>> {
        let path = directory.join(UPDATE_RECOVERY_LOCK_FILE);
        let mut options = fs::OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(windows)]
        {
            use std::os::windows::fs::OpenOptionsExt;
            options
                .share_mode(0)
                .access_mode(0x4001_0000) // GENERIC_WRITE | DELETE
                .custom_flags(0x04000000); // FILE_FLAG_DELETE_ON_CLOSE
        }
        match options.open(&path) {
            Ok(file) => Ok(Some(Self {
                #[cfg(not(windows))]
                path,
                file: Some(file),
            })),
            Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => Ok(None),
            Err(err) => Err(err.into()),
        }
    }
}

#[cfg(any(windows, test))]
pub(super) fn acquire_update_recovery_lock(directory: &Path) -> Result<UpdateRecoveryLock> {
    UpdateRecoveryLock::acquire(directory)?
        .context("Another update or recovery operation is already active")
}

#[cfg(any(windows, test))]
impl Drop for UpdateRecoveryLock {
    fn drop(&mut self) {
        self.file.take();
        #[cfg(not(windows))]
        {
            let _ = fs::remove_file(&self.path);
        }
    }
}

impl UpdateRecoveryReport {
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    #[cfg(windows)]
    pub fn panicked() -> Self {
        let mut report = Self::default();
        report.push_error("Update recovery panicked; startup blocked to protect update state");
        report.startup_blocked = true;
        report
    }

    #[cfg(windows)]
    pub fn summary_phase(&self) -> Option<String> {
        if self.is_empty() {
            return None;
        }
        Some(format!(
            "updater.recovery:restored={},cleaned={},errors={}",
            self.restored_count, self.cleaned_count, self.error_count
        ))
    }

    #[cfg(windows)]
    pub fn log_to_diag(&self) {
        for entry in &self.entries {
            match entry.level {
                RecoveryLogLevel::Info => crate::diag_log::info("updater", &entry.message),
                RecoveryLogLevel::Warn => crate::diag_log::warn("updater", &entry.message),
                RecoveryLogLevel::Error => crate::diag_log::error("updater", &entry.message),
            }
        }
    }

    #[cfg(any(windows, test))]
    fn push_info(&mut self, message: impl Into<String>) {
        self.entries.push(RecoveryLogEntry {
            level: RecoveryLogLevel::Info,
            message: message.into(),
        });
    }

    #[cfg(any(windows, test))]
    fn push_warn(&mut self, message: impl Into<String>) {
        self.entries.push(RecoveryLogEntry {
            level: RecoveryLogLevel::Warn,
            message: message.into(),
        });
    }

    #[cfg(any(windows, test))]
    fn push_error(&mut self, message: impl Into<String>) {
        self.error_count += 1;
        self.entries.push(RecoveryLogEntry {
            level: RecoveryLogLevel::Error,
            message: message.into(),
        });
    }
}

/// Refuse links and Windows reparse points in every existing ancestor. Updates
/// must never cross into another tree through a junction or a symlink.
#[cfg(any(windows, target_os = "linux", test))]
fn plain_metadata(path: &Path) -> Result<fs::Metadata> {
    let meta = fs::symlink_metadata(path)?;
    ensure!(
        !meta.file_type().is_symlink(),
        "Update path is a symlink: {}",
        path.display()
    );
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        ensure!(
            meta.file_attributes() & 0x400 == 0,
            "Update path is a reparse point: {}",
            path.display()
        );
    }
    Ok(meta)
}

#[cfg(any(windows, target_os = "linux", test))]
pub(super) fn ensure_plain_directory(path: &Path) -> Result<()> {
    for ancestor in path.ancestors() {
        if ancestor.as_os_str().is_empty() {
            continue;
        }
        ensure!(
            plain_metadata(ancestor)?.is_dir(),
            "Update ancestor is not a directory: {}",
            ancestor.display()
        );
    }
    Ok(())
}

#[cfg(any(windows, target_os = "linux", test))]
pub(super) fn ensure_plain_file(path: &Path, allow_missing: bool) -> Result<()> {
    ensure_plain_directory(path.parent().context("Update file has no parent")?)?;
    match plain_metadata(path) {
        Ok(meta) => ensure!(
            meta.is_file(),
            "Update path is not a regular file: {}",
            path.display()
        ),
        Err(err)
            if allow_missing
                && err
                    .downcast_ref::<std::io::Error>()
                    .is_some_and(|e| e.kind() == std::io::ErrorKind::NotFound) => {}
        Err(err) => return Err(err),
    }
    Ok(())
}

#[cfg(any(windows, target_os = "linux", test))]
pub(super) fn regular_file_sha256(path: &Path) -> Result<String> {
    use sha2::{Digest, Sha256};
    ensure_plain_file(path, false)?;
    let mut opts = fs::OpenOptions::new();
    opts.read(true);
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        opts.share_mode(1);
    }
    #[cfg(target_os = "linux")]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.custom_flags(libc::O_NOFOLLOW);
    }
    let mut file = opts.open(path)?;
    ensure!(
        file.metadata()?.is_file(),
        "Update path is not a regular file"
    );
    let mut hash = Sha256::new();
    std::io::copy(&mut file, &mut hash)?;
    Ok(format!("{:x}", hash.finalize()))
}

#[cfg(any(windows, test))]
pub(super) fn relative_receipt_path(base_dir: &Path, path: &Path) -> Result<String> {
    let rel = path.strip_prefix(base_dir).with_context(|| {
        format!(
            "Update path {} is outside executable directory {}",
            path.display(),
            base_dir.display()
        )
    })?;
    let mut parts = Vec::new();
    for comp in rel.components() {
        match comp {
            std::path::Component::Normal(s) => parts.push(s.to_string_lossy().into_owned()),
            _ => anyhow::bail!(
                "Unsupported path component in update receipt: {}",
                rel.display()
            ),
        }
    }
    ensure!(!parts.is_empty(), "Empty relative path in update receipt");
    Ok(parts.join("/"))
}

#[cfg(any(windows, test))]
pub(super) fn resolve_receipt_relative_path(base_dir: &Path, rel: &str) -> Result<PathBuf> {
    ensure!(!rel.is_empty(), "Empty relative path in update receipt");
    let mut out = base_dir.to_path_buf();
    let mut count = 0usize;
    for comp in Path::new(rel).components() {
        match comp {
            std::path::Component::Normal(part) => {
                #[cfg(windows)]
                {
                    let value = part.to_string_lossy();
                    ensure!(
                        !value.contains(':') && !value.ends_with(['.', ' ']),
                        "Unsafe Windows path component in update receipt: {rel}"
                    );
                }
                out.push(part);
                count += 1;
            }
            _ => anyhow::bail!("Unsafe relative path in update receipt: {rel}"),
        }
    }
    ensure!(count > 0, "Empty relative path in update receipt");
    Ok(out)
}

#[cfg(any(windows, test))]
pub(super) fn write_update_receipt(target_dir: &Path, receipt: &UpdateReceipt) -> Result<()> {
    write_update_receipt_with(target_dir, receipt, |_| Ok(()))
}

#[cfg(any(windows, test))]
pub(super) fn write_update_receipt_with<F>(
    target_dir: &Path,
    receipt: &UpdateReceipt,
    mut before_rename: F,
) -> Result<()>
where
    F: FnMut(&Path) -> Result<()>,
{
    use std::io::Write;

    ensure_plain_directory(target_dir)?;
    let json = serde_json::to_vec_pretty(receipt).context("Failed to serialize update receipt")?;
    let receipt_path = target_dir.join(UPDATE_RECEIPT_FILE);
    ensure_plain_file(&receipt_path, true)?;

    for _ in 0..MAX_STAGE_DIR_ATTEMPTS {
        let tmp_path = target_dir.join(format!("{UPDATE_RECEIPT_TEMP_PREFIX}{}", random_hex(16)?));
        let mut opts = fs::OpenOptions::new();
        opts.write(true).create_new(true);
        #[cfg(windows)]
        {
            use std::os::windows::fs::OpenOptionsExt;
            opts.share_mode(0);
        }
        match opts.open(&tmp_path) {
            Ok(mut file) => {
                let write_res = (|| -> Result<()> {
                    file.write_all(&json)
                        .context("Failed to write temporary update receipt")?;
                    file.flush()
                        .context("Failed to flush temporary update receipt")?;
                    file.sync_all()
                        .context("Failed to sync temporary update receipt")?;
                    drop(file);
                    before_rename(&tmp_path)?;
                    fs::rename(&tmp_path, &receipt_path)
                        .context("Failed to atomically replace update receipt")?;
                    Ok(())
                })();
                if let Err(err) = write_res {
                    let _ = fs::remove_file(&tmp_path);
                    return Err(err);
                }
                return Ok(());
            }
            Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(err) => {
                return Err(err).context("Failed to create temporary update receipt");
            }
        }
    }
    anyhow::bail!(
        "Failed to allocate a unique temporary update receipt after {MAX_STAGE_DIR_ATTEMPTS} attempts"
    );
}

#[cfg(any(windows, test))]
fn hash_matches(path: &Path, expected: &str) -> Result<bool> {
    ensure!(
        expected.len() == 64 && expected.bytes().all(|b| b.is_ascii_hexdigit()),
        "Invalid receipt SHA-256"
    );
    Ok(regular_file_sha256(path)?.eq_ignore_ascii_case(expected))
}

#[cfg(any(windows, test))]
fn remove_verified(path: &Path, expected: &str) -> Result<bool> {
    ensure_plain_file(path, true)?;
    if !path.try_exists()? {
        return Ok(false);
    }
    ensure!(
        hash_matches(path, expected)?,
        "Update cleanup conflict at {}",
        path.display()
    );
    fs::remove_file(path)?;
    Ok(true)
}

#[cfg(any(windows, test))]
pub(super) fn restore_backup_over_dest(
    bak_path: &Path,
    dest_path: &Path,
    dest_dir: &Path,
    known_staging: Option<&Path>,
) -> Result<()> {
    ensure_plain_file(bak_path, false)?;
    ensure_plain_file(dest_path, true)?;
    match fs::rename(bak_path, dest_path) {
        Ok(()) => Ok(()),
        Err(first_err) => {
            if dest_path.try_exists()? {
                let aside_path = match known_staging {
                    Some(path) => {
                        ensure_plain_file(path, true)?;
                        ensure!(!path.try_exists()?, "Rollback staging path is occupied");
                        path.to_path_buf()
                    }
                    None => allocate_backup_path(dest_dir, false)?,
                };
                if fs::rename(dest_path, &aside_path).is_ok() {
                    if let Err(err) = fs::rename(bak_path, dest_path) {
                        fs::rename(&aside_path, dest_path).with_context(|| {
                            format!(
                                "Restore failed ({err}); replacement remains at {}",
                                aside_path.display()
                            )
                        })?;
                        return Err(err.into());
                    }
                    // The running executable may remain locked until process exit.
                    // Receipt-owned staging is cleaned by hash, on this or a later startup.
                    if known_staging.is_none() {
                        fs::remove_file(&aside_path)?;
                    }
                    return Ok(());
                }
            }
            Err(first_err.into())
        }
    }
}

#[cfg(any(windows, test))]
fn read_update_receipt(exe_dir: &Path) -> Result<Option<UpdateReceipt>> {
    use std::io::Read;
    let path = exe_dir.join(UPDATE_RECEIPT_FILE);
    ensure_plain_file(&path, true)?;
    let file = match fs::File::open(&path) {
        Ok(file) => file,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(err) => return Err(err.into()),
    };
    let mut bytes = Vec::new();
    file.take(1_048_577).read_to_end(&mut bytes)?;
    ensure!(
        bytes.len() <= 1_048_576,
        "Update receipt exceeds size limit"
    );
    let receipt: UpdateReceipt =
        serde_json::from_slice(&bytes).context("Failed to parse update receipt")?;
    ensure!(
        (1..=UPDATE_RECEIPT_SCHEMA_VERSION).contains(&receipt.schema_version),
        "Unsupported update receipt schema_version={}",
        receipt.schema_version
    );
    ensure!(
        receipt.entries.len() <= 4096,
        "Too many update receipt entries"
    );
    let mut paths = std::collections::HashSet::new();
    for entry in &receipt.entries {
        let path_key = |path: PathBuf| {
            #[cfg(windows)]
            {
                path.to_string_lossy().to_lowercase()
            }
            #[cfg(not(windows))]
            {
                path.to_string_lossy().into_owned()
            }
        };
        let dest = resolve_receipt_relative_path(exe_dir, &entry.dest)?;
        ensure!(
            paths.insert(path_key(dest)),
            "Duplicate target in update receipt"
        );
        for rel in [entry.backup.as_deref(), entry.staged.as_deref()]
            .into_iter()
            .flatten()
        {
            let path = resolve_receipt_relative_path(exe_dir, rel)?;
            ensure!(
                paths.insert(path_key(path)),
                "Overlapping paths in update receipt"
            );
        }
    }
    Ok(Some(receipt))
}

#[cfg(any(windows, test))]
pub(super) fn rollback_receipt_entry(exe_dir: &Path, entry: &UpdateReceiptEntry) -> Result<bool> {
    let dest = resolve_receipt_relative_path(exe_dir, &entry.dest)?;
    ensure_plain_file(&dest, true)?;
    let new_hash = entry
        .new_sha256
        .as_deref()
        .context("Legacy receipt lacks hashes; preserving files for manual recovery")?;
    if let Some(old_hash) = entry.old_sha256.as_deref() {
        let backup = resolve_receipt_relative_path(
            exe_dir,
            entry.backup.as_deref().context("Missing backup path")?,
        )?;
        ensure_plain_file(&backup, true)?;
        // A previous attempt can have restored this entry before failing later.
        if !backup.try_exists()? {
            ensure!(
                dest.try_exists()? && hash_matches(&dest, old_hash)?,
                "Backup unavailable and original target not verified: {}",
                entry.dest
            );
            return Ok(false);
        }
        ensure!(
            hash_matches(&backup, old_hash)?,
            "Backup checksum conflict: {}",
            entry.dest
        );
        if dest.try_exists()? {
            ensure!(
                hash_matches(&dest, new_hash)? || hash_matches(&dest, old_hash)?,
                "Target changed since update; preserving target and backup: {}",
                entry.dest
            );
        }
        let staging = entry
            .staged
            .as_deref()
            .map(|rel| resolve_receipt_relative_path(exe_dir, rel))
            .transpose()?;
        restore_backup_over_dest(
            &backup,
            &dest,
            dest.parent().context("Missing target parent")?,
            staging.as_deref(),
        )?;
        Ok(true)
    } else {
        ensure!(
            entry.backup.is_none(),
            "Backup without original hash; preserving recovery material"
        );
        // Newly added files may be removed only while still identical to the update.
        remove_verified(&dest, new_hash)
    }
}

#[cfg(any(windows, test))]
fn cleanup_owned_staging(
    exe_dir: &Path,
    receipt: &UpdateReceipt,
    report: &mut UpdateRecoveryReport,
) {
    for entry in &receipt.entries {
        if let (Some(rel), Some(hash)) = (&entry.staged, &entry.new_sha256) {
            let result = resolve_receipt_relative_path(exe_dir, rel).and_then(|path| {
                match remove_verified(&path, hash) {
                    Err(err) if Some(entry.dest.as_str()) == receipt.executable.as_deref() => {
                        report.push_warn(format!(
                            "Receipt-owned executable staging remains in use and was preserved: {err:#}"
                        ));
                        Ok(false)
                    }
                    result => result,
                }
            });
            match result {
                Ok(true) => report.cleaned_count += 1,
                Ok(false) => (),
                Err(err) => {
                    report.push_error(format!("Could not clean receipt-owned staging: {err:#}"))
                }
            }
        }
    }
}

#[cfg(any(windows, test))]
fn cleanup_incomplete_receipt_temps(exe_dir: &Path, report: &mut UpdateRecoveryReport) {
    let entries = match fs::read_dir(exe_dir) {
        Ok(entries) => entries,
        Err(err) => {
            report.push_error(format!(
                "Could not inspect receipt staging directory: {err}"
            ));
            return;
        }
    };
    for entry in entries.flatten() {
        let name = entry.file_name();
        if !name
            .to_string_lossy()
            .starts_with(UPDATE_RECEIPT_TEMP_PREFIX)
        {
            continue;
        }
        let path = entry.path();
        if let Err(err) = ensure_plain_file(&path, false) {
            report.push_warn(format!(
                "Preserving unverified temporary receipt {}: {err:#}",
                name.to_string_lossy()
            ));
            continue;
        }
        match fs::remove_file(&path) {
            Ok(()) => report.cleaned_count += 1,
            Err(err) => report.push_error(format!(
                "Could not remove incomplete update receipt {}: {err}",
                name.to_string_lossy()
            )),
        }
    }
}

#[cfg(any(windows, test))]
fn verify_new_targets(exe_dir: &Path, receipt: &UpdateReceipt) -> Result<()> {
    ensure!(
        receipt.schema_version == UPDATE_RECEIPT_SCHEMA_VERSION && !receipt.entries.is_empty(),
        "Receipt has no verifiable new payload"
    );
    for entry in &receipt.entries {
        let hash = entry
            .new_sha256
            .as_deref()
            .context("Missing new payload hash")?;
        let path = resolve_receipt_relative_path(exe_dir, &entry.dest)?;
        ensure!(
            hash_matches(&path, hash)?,
            "New payload checksum conflict: {}",
            entry.dest
        );
    }
    Ok(())
}

#[cfg(any(windows, test))]
fn finish_confirmed_receipt(
    exe_dir: &Path,
    receipt: &UpdateReceipt,
    report: &mut UpdateRecoveryReport,
) {
    if let Err(err) = verify_new_targets(exe_dir, receipt) {
        report.push_error(format!("Cannot finalize update: {err:#}"));
        return;
    }
    for entry in &receipt.entries {
        if let Some(rel) = &entry.backup {
            let result = (|| {
                let hash = entry
                    .old_sha256
                    .as_deref()
                    .context("Unverified legacy backup; preserving it")?;
                let path = resolve_receipt_relative_path(exe_dir, rel)?;
                remove_verified(&path, hash)
            })();
            match result {
                Ok(true) => report.cleaned_count += 1,
                Ok(false) => (),
                Err(err) => report.push_error(format!("Could not clean verified backup: {err:#}")),
            }
        }
    }
    cleanup_owned_staging(exe_dir, receipt, report);
    remove_receipt_if_success(exe_dir, report);
}

#[cfg(any(windows, test))]
fn remove_receipt_if_success(exe_dir: &Path, report: &mut UpdateRecoveryReport) {
    if report.error_count != 0 {
        report.push_warn("Update receipt and remaining backups retained for retry");
        return;
    }
    if let Err(err) = fs::remove_file(exe_dir.join(UPDATE_RECEIPT_FILE)) {
        report.push_error(format!("Could not remove update receipt: {err}"));
    }
}

#[cfg(windows)]
pub fn recover_pending_update_at_startup() -> UpdateRecoveryReport {
    match std::env::current_exe() {
        Ok(exe) => match exe.parent() {
            Some(dir) => recover_pending_update_in_dir(dir),
            None => UpdateRecoveryReport::panicked(),
        },
        Err(err) => {
            let mut report = UpdateRecoveryReport::default();
            report.push_error(format!(
                "Could not resolve update recovery directory: {err}"
            ));
            report.startup_blocked = true;
            report
        }
    }
}

/// Call only after the new recorder has initialized successfully.
#[cfg(windows)]
pub fn confirm_update_startup() -> UpdateRecoveryReport {
    match std::env::current_exe() {
        Ok(exe) => match exe.parent() {
            Some(dir) => confirm_update_startup_in_dir(dir, &exe, env!("CARGO_PKG_VERSION")),
            None => UpdateRecoveryReport::panicked(),
        },
        Err(err) => {
            let mut report = UpdateRecoveryReport::default();
            report.push_error(format!("Could not confirm updated executable: {err}"));
            report
        }
    }
}

#[cfg(any(windows, test))]
pub(super) fn confirm_update_startup_in_dir(
    exe_dir: &Path,
    executable: &Path,
    version: &str,
) -> UpdateRecoveryReport {
    let mut report = UpdateRecoveryReport::default();
    let _lock = match acquire_update_recovery_lock(exe_dir) {
        Ok(lock) => lock,
        Err(err) => {
            report.push_error(format!("Could not lock update recovery: {err:#}"));
            return report;
        }
    };
    let mut receipt = match read_update_receipt(exe_dir) {
        Ok(Some(receipt)) => receipt,
        Ok(None) => return report,
        Err(err) => {
            report.push_error(format!("{err:#}"));
            return report;
        }
    };
    if receipt.phase != ReceiptPhase::Launching {
        return report;
    }
    let confirmation = (|| -> Result<()> {
        ensure!(
            receipt.to_version == version,
            "Running version does not match pending update"
        );
        let exe_rel = relative_receipt_path(exe_dir, executable)?;
        ensure!(
            receipt.executable.as_deref() == Some(exe_rel.as_str()),
            "Running executable is not the receipt executable"
        );
        ensure!(
            receipt.launch_pid == Some(std::process::id()),
            "Update startup can only be confirmed by the process that claimed the launch attempt"
        );
        ensure!(
            receipt.launch_process_created == Some(current_process_creation_marker()?),
            "Update startup process identity does not match its durable launch marker"
        );
        ensure!(
            receipt.entries.iter().any(|entry| entry.dest == exe_rel),
            "Running executable is not part of pending payload"
        );
        verify_new_targets(exe_dir, &receipt)?;
        receipt.phase = ReceiptPhase::Done;
        write_update_receipt(exe_dir, &receipt)
    })();
    if let Err(err) = confirmation {
        report.push_error(format!("Update startup confirmation failed: {err:#}"));
        return report;
    }
    report.push_info("Updated recorder initialized; finalizing verified recovery material");
    finish_confirmed_receipt(exe_dir, &receipt, &mut report);
    report
}

#[cfg(any(windows, test))]
pub(super) fn recover_pending_update_in_dir(exe_dir: &Path) -> UpdateRecoveryReport {
    recover_pending_update_in_dir_with(exe_dir, process_marker_status)
}

#[cfg(any(windows, test))]
pub(super) fn recover_pending_update_in_dir_with<F>(
    exe_dir: &Path,
    mut marker_status: F,
) -> UpdateRecoveryReport
where
    F: FnMut(u32, u64) -> LaunchProcessStatus,
{
    let mut report = UpdateRecoveryReport::default();
    let _lock = match acquire_update_recovery_lock(exe_dir) {
        Ok(lock) => lock,
        Err(err) => {
            report.push_error(format!("Could not lock update recovery: {err:#}"));
            report.startup_blocked = true;
            return report;
        }
    };
    let mut receipt = match read_update_receipt(exe_dir) {
        Ok(Some(receipt)) => receipt,
        Ok(None) => return report, // Names alone never establish ownership.
        Err(err) => {
            report.push_error(format!("{err:#}"));
            report.startup_blocked = true;
            return report;
        }
    };
    match receipt.phase {
        ReceiptPhase::Staging => {
            cleanup_owned_staging(exe_dir, &receipt, &mut report);
            cleanup_incomplete_receipt_temps(exe_dir, &mut report);
            remove_receipt_if_success(exe_dir, &mut report);
        }
        ReceiptPhase::AwaitingStartup => {
            if verify_new_targets(exe_dir, &receipt).is_err() {
                rollback_unconfirmed_launch(exe_dir, &receipt, &mut report);
                return report;
            }
            let result = (|| -> Result<()> {
                let executable = receipt
                    .executable
                    .as_deref()
                    .context("Missing executable in update receipt")?;
                let executable_path = resolve_receipt_relative_path(exe_dir, executable)?;
                let matching_executable = receipt.entries.iter().any(|entry| {
                    entry.dest == executable
                        && entry.new_sha256.as_deref().is_some_and(|hash| {
                            hash_matches(&executable_path, hash).unwrap_or(false)
                        })
                });
                ensure!(
                    matching_executable,
                    "Receipt executable is not a verified payload file"
                );
                receipt.phase = ReceiptPhase::Launching;
                receipt.launch_pid = Some(std::process::id());
                receipt.launch_process_created = Some(current_process_creation_marker()?);
                write_update_receipt(exe_dir, &receipt)
            })();
            match result {
                Ok(()) => report.push_info("First verified startup recorded; preserving rollback files until recorder initialization succeeds"),
                Err(err) => {
                    report.push_error(format!("Could not durably mark update startup attempt: {err:#}"));
                    report.startup_blocked = true;
                }
            }
        }
        ReceiptPhase::Launching => {
            let status = receipt
                .launch_pid
                .zip(receipt.launch_process_created)
                .map(|(pid, created)| marker_status(pid, created))
                .unwrap_or(LaunchProcessStatus::Unknown);
            match status {
                LaunchProcessStatus::Alive => report.push_info("Another process still owns the unconfirmed update startup; leaving receipt and backups untouched"),
                LaunchProcessStatus::Unknown => {
                    report.push_error("Could not establish whether the previous update startup is still running; preserving recovery material");
                    report.startup_blocked = true;
                }
                LaunchProcessStatus::Exited => rollback_unconfirmed_launch(exe_dir, &receipt, &mut report),
            }
        }
        ReceiptPhase::Replacing => rollback_unconfirmed_launch(exe_dir, &receipt, &mut report),
        ReceiptPhase::Done => finish_confirmed_receipt(exe_dir, &receipt, &mut report),
    }
    report
}

#[cfg(any(windows, test))]
fn rollback_unconfirmed_launch(
    exe_dir: &Path,
    receipt: &UpdateReceipt,
    report: &mut UpdateRecoveryReport,
) {
    report.push_warn(format!(
        "Recovering interrupted update ({} -> {})",
        receipt.from_version, receipt.to_version
    ));
    let mut executable_restore_failed = false;
    for entry in receipt.entries.iter().rev() {
        match rollback_receipt_entry(exe_dir, entry) {
            Ok(true) => {
                report.restored_count += 1;
                report.push_info(format!("Rolled back {}", entry.dest));
            }
            Ok(false) => (),
            Err(err) => {
                executable_restore_failed |= receipt.executable.as_deref() == Some(&entry.dest);
                report.push_error(format!("Could not roll back {}: {err:#}", entry.dest));
            }
        }
    }
    cleanup_owned_staging(exe_dir, receipt, report);
    if report.error_count != 0 {
        report.startup_blocked = true;
        report.rollback_helper_required =
            executable_restore_failed && rollback_can_be_deferred(receipt);
        remove_receipt_if_success(exe_dir, report);
        return;
    }
    if let Err(err) = verify_rolled_back_targets(exe_dir, receipt) {
        report.push_error(format!("Rollback verification failed: {err:#}"));
        report.startup_blocked = true;
        report.rollback_helper_required =
            executable_restore_failed && rollback_can_be_deferred(receipt);
        remove_receipt_if_success(exe_dir, report);
        return;
    }
    if let Some(executable) = &receipt.executable {
        match resolve_receipt_relative_path(exe_dir, executable) {
            Ok(path) => report.relaunch_executable = Some(path),
            Err(err) => {
                report.push_error(format!("Invalid restored executable path: {err:#}"));
                report.startup_blocked = true;
            }
        }
    } else if receipt.phase == ReceiptPhase::AwaitingStartup {
        report.push_error("Legacy update receipt has no executable identity; restored files require manual relaunch");
        report.startup_blocked = true;
    }
    remove_receipt_if_success(exe_dir, report);
    if report.error_count != 0 {
        report.relaunch_executable = None;
        report.startup_blocked = true;
        report.rollback_helper_required =
            executable_restore_failed && rollback_can_be_deferred(receipt);
    }
}

#[cfg(any(windows, test))]
fn rollback_can_be_deferred(receipt: &UpdateReceipt) -> bool {
    receipt.executable.is_some()
        && matches!(
            receipt.phase,
            ReceiptPhase::Replacing | ReceiptPhase::AwaitingStartup | ReceiptPhase::Launching
        )
}

/// A mapped Windows executable cannot always be replaced by the process that
/// loaded it. In that case an out-of-process helper rolls the complete receipt
/// back after this process exits, then launches the restored executable.
#[cfg(windows)]
pub fn spawn_pending_update_rollback_helper(config_path: &Path) -> Result<()> {
    use std::os::windows::process::CommandExt;

    let executable = std::env::current_exe()?.canonicalize()?;
    let directory = executable
        .parent()
        .context("Running executable has no parent directory")?
        .canonicalize()?;
    let receipt = read_update_receipt(&directory)?
        .context("Pending update receipt disappeared before deferred recovery")?;
    ensure!(
        rollback_can_be_deferred(&receipt),
        "Pending update receipt cannot be recovered by a deferred helper"
    );
    let executable_rel = receipt
        .executable
        .as_deref()
        .context("Pending update receipt lacks executable identity")?;
    let receipt_executable = resolve_receipt_relative_path(&directory, executable_rel)?;
    ensure!(
        receipt_executable
            .canonicalize()?
            .to_string_lossy()
            .eq_ignore_ascii_case(&executable.to_string_lossy()),
        "Pending update executable does not match this process"
    );
    let executable_entry = receipt
        .entries
        .iter()
        .find(|entry| entry.dest.eq_ignore_ascii_case(executable_rel))
        .context("Pending update receipt has no executable entry")?;
    ensure!(
        executable_entry.backup.is_some()
            && executable_entry.old_sha256.is_some()
            && executable_entry.new_sha256.is_some(),
        "Pending executable receipt lacks verified old/new hashes or backup"
    );
    let config_path = std::path::absolute(config_path)?;
    let system_root = std::env::var_os("SystemRoot").context("SystemRoot is unavailable")?;
    let powershell = PathBuf::from(system_root)
        .join("System32")
        .join("WindowsPowerShell")
        .join("v1.0")
        .join("powershell.exe");
    ensure!(powershell.is_file(), "Windows PowerShell is unavailable");

    let helper_directory = std::env::temp_dir().canonicalize()?;
    ensure_plain_directory(&helper_directory)?;
    let script_path =
        helper_directory.join(format!(".stutter-watch-rollback-{}.ps1", random_hex(16)?));
    write_new_file(&script_path, &rollback_helper_file_contents())?;
    let mut command = std::process::Command::new(powershell);
    command
        .args([
            "-NoLogo",
            "-NoProfile",
            "-NonInteractive",
            "-ExecutionPolicy",
            "Bypass",
            "-WindowStyle",
            "Hidden",
            "-File",
        ])
        .arg(&script_path)
        .env("STUTTER_WATCH_ROLLBACK_ROOT", &directory)
        .env("STUTTER_WATCH_ROLLBACK_CONFIG", config_path)
        .env(
            "STUTTER_WATCH_ROLLBACK_PARENT_PID",
            std::process::id().to_string(),
        )
        .env("STUTTER_WATCH_ROLLBACK_LAUNCH_RESTORED", "1")
        .env(
            "STUTTER_WATCH_ROLLBACK_PARENT_CREATED",
            current_process_creation_marker()?.to_string(),
        )
        .creation_flags(0x08000000)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null());
    if let Err(error) = command.spawn() {
        let _ = std::fs::remove_file(&script_path);
        return Err(error).context("Could not start deferred update recovery");
    }
    Ok(())
}

#[cfg(windows)]
pub(super) fn rollback_helper_script() -> &'static str {
    r#"
$ErrorActionPreference = 'Stop'
Set-StrictMode -Version Latest
$root = [IO.Path]::GetFullPath($env:STUTTER_WATCH_ROLLBACK_ROOT).TrimEnd('\')
$rootPrefix = $root + '\'
$config = [IO.Path]::GetFullPath($env:STUTTER_WATCH_ROLLBACK_CONFIG)
$parentPid = [uint32]$env:STUTTER_WATCH_ROLLBACK_PARENT_PID
$parentCreated = [int64]$env:STUTTER_WATCH_ROLLBACK_PARENT_CREATED

function Assert-PlainDirectory([string]$path) {
    $item = Get-Item -LiteralPath $path -Force
    if (-not $item.PSIsContainer -or (($item.Attributes -band [IO.FileAttributes]::ReparsePoint) -ne 0)) {
        throw "Recovery directory is not a plain directory: $path"
    }
}
function Resolve-SafePath([string]$relative, [bool]$mustExist) {
    if ([string]::IsNullOrWhiteSpace($relative) -or [IO.Path]::IsPathRooted($relative)) { throw 'Unsafe receipt path' }
    $parts = $relative -split '[\\/]'
    if ($parts.Count -eq 0) { throw 'Empty receipt path' }
    foreach ($part in $parts) {
        if ([string]::IsNullOrWhiteSpace($part) -or $part -eq '.' -or $part -eq '..' -or $part.Contains(':') -or $part.EndsWith('.') -or $part.EndsWith(' ')) { throw 'Unsafe receipt path component' }
    }
    $path = [IO.Path]::GetFullPath([IO.Path]::Combine($root, ($relative -replace '/', '\')))
    if (-not $path.StartsWith($rootPrefix, [StringComparison]::OrdinalIgnoreCase)) { throw 'Receipt path escaped installation directory' }
    $cursor = $root
    for ($i = 0; $i -lt $parts.Count; $i++) {
        $cursor = [IO.Path]::Combine($cursor, $parts[$i])
        $exists = [IO.File]::Exists($cursor) -or [IO.Directory]::Exists($cursor)
        if (-not $exists) {
            if ($mustExist) { throw "Recovery path is missing: $cursor" }
            continue
        }
        $item = Get-Item -LiteralPath $cursor -Force
        if (($item.Attributes -band [IO.FileAttributes]::ReparsePoint) -ne 0) { throw "Recovery path is a reparse point: $cursor" }
        if ($i -lt ($parts.Count - 1) -and -not $item.PSIsContainer) { throw "Recovery parent is not a directory: $cursor" }
        if ($i -eq ($parts.Count - 1) -and $item.PSIsContainer) { throw "Recovery target is a directory: $cursor" }
    }
    return $path
}
function Get-Hash([string]$path) {
    $algorithm = [Security.Cryptography.SHA256]::Create()
    $stream = [IO.File]::OpenRead($path)
    try { return [BitConverter]::ToString($algorithm.ComputeHash($stream)).Replace('-', '').ToLowerInvariant() }
    finally { $stream.Dispose(); $algorithm.Dispose() }
}
function Assert-Restorable($entry) {
    $target = Resolve-SafePath ([string]$entry.dest) $false
    $newHash = [string]$entry.new_sha256
    if ($newHash -notmatch '^[0-9a-fA-F]{64}$') { throw "Invalid new hash: $($entry.dest)" }
    $targetExists = [IO.File]::Exists($target)
    if ($null -ne $entry.old_sha256) {
        $oldHash = [string]$entry.old_sha256
        if ($oldHash -notmatch '^[0-9a-fA-F]{64}$' -or [string]::IsNullOrWhiteSpace([string]$entry.backup)) { throw "Invalid backup identity: $($entry.dest)" }
        $backup = Resolve-SafePath ([string]$entry.backup) $false
        $backupExists = [IO.File]::Exists($backup)
        if ($backupExists -and (Get-Hash $backup) -ne $oldHash.ToLowerInvariant()) { throw "Backup hash conflict: $($entry.dest)" }
        if (-not $backupExists -and (-not $targetExists -or (Get-Hash $target) -ne $oldHash.ToLowerInvariant())) { throw "Verified original and backup are both unavailable: $($entry.dest)" }
        if ($targetExists) {
            $targetHash = Get-Hash $target
            if ($targetHash -ne $newHash.ToLowerInvariant() -and $targetHash -ne $oldHash.ToLowerInvariant()) { throw "Target hash conflict: $($entry.dest)" }
        }
    } else {
        if ($null -ne $entry.backup) { throw "Unverified backup path: $($entry.dest)" }
        if ($targetExists -and (Get-Hash $target) -ne $newHash.ToLowerInvariant()) { throw "New file changed since update: $($entry.dest)" }
    }
    if ($null -ne $entry.staged) {
        $staged = Resolve-SafePath ([string]$entry.staged) $false
        if ([IO.File]::Exists($staged) -and (Get-Hash $staged) -ne $newHash.ToLowerInvariant()) { throw "Staged file hash conflict: $($entry.staged)" }
    }
}
function Test-SameProcess([uint32]$processId, [int64]$created) {
    try { $process = [Diagnostics.Process]::GetProcessById([int]$processId) }
    catch [ArgumentException] { return $false }
    try { return ($process.StartTime.ToUniversalTime().ToFileTimeUtc() -eq $created) }
    finally { $process.Dispose() }
}
function Wait-ForParentExit {
    $deadline = [DateTime]::UtcNow.AddMinutes(3)
    while (Test-SameProcess $parentPid $parentCreated) {
        if ([DateTime]::UtcNow -ge $deadline) { throw 'Recovery parent did not exit' }
        Start-Sleep -Milliseconds 200
    }
}
function Move-VerifiedBackup([string]$backup, [string]$target) {
    if (-not [StutterWatchRecoveryMove]::MoveFileEx($backup, $target, 9)) {
        $code = [Runtime.InteropServices.Marshal]::GetLastWin32Error()
        throw "Could not atomically restore update payload (Win32 $code)"
    }
}
function Restore-Entry($entry, [string]$exeRelative) {
    $target = Resolve-SafePath ([string]$entry.dest) $false
    $newHash = [string]$entry.new_sha256
    if ($newHash -notmatch '^[0-9a-fA-F]{64}$') { throw "Invalid new hash: $($entry.dest)" }
    $targetExists = [IO.File]::Exists($target)
    if ($null -ne $entry.old_sha256) {
        $oldHash = [string]$entry.old_sha256
        if ($oldHash -notmatch '^[0-9a-fA-F]{64}$' -or [string]::IsNullOrWhiteSpace([string]$entry.backup)) { throw "Invalid backup identity: $($entry.dest)" }
        $backup = Resolve-SafePath ([string]$entry.backup) $false
        if ([IO.File]::Exists($backup)) {
            if ((Get-Hash $backup) -ne $oldHash.ToLowerInvariant()) { throw "Backup hash conflict: $($entry.dest)" }
            if ($targetExists) {
                $targetHash = Get-Hash $target
                if ($targetHash -ne $newHash.ToLowerInvariant() -and $targetHash -ne $oldHash.ToLowerInvariant()) { throw "Target hash conflict: $($entry.dest)" }
                if ($targetHash -eq $oldHash.ToLowerInvariant()) { [IO.File]::Delete($backup) }
                else { Move-VerifiedBackup $backup $target }
            } else { Move-VerifiedBackup $backup $target }
        } elseif (-not $targetExists -or (Get-Hash $target) -ne $oldHash.ToLowerInvariant()) {
            throw "Verified original and backup are both unavailable: $($entry.dest)"
        }
    } else {
        if ($null -ne $entry.backup) { throw "Unverified backup path: $($entry.dest)" }
        if ($targetExists) {
            if ((Get-Hash $target) -ne $newHash.ToLowerInvariant()) { throw "New file changed since update: $($entry.dest)" }
            [IO.File]::Delete($target)
        }
    }
}
function Verify-Entry($entry) {
    $target = Resolve-SafePath ([string]$entry.dest) $false
    if ($null -ne $entry.old_sha256) {
        if (-not [IO.File]::Exists($target) -or (Get-Hash $target) -ne ([string]$entry.old_sha256).ToLowerInvariant()) { throw "Original target was not restored: $($entry.dest)" }
    } elseif ([IO.File]::Exists($target)) { throw "New payload file remains after rollback: $($entry.dest)" }
}

function Read-Receipt {
    if (-not [IO.File]::Exists($receiptPath)) { throw 'Update receipt disappeared' }
    $item = Get-Item -LiteralPath $receiptPath -Force
    if (($item.Attributes -band [IO.FileAttributes]::ReparsePoint) -ne 0 -or $item.Length -gt 1048576) { throw 'Unsafe or oversized update receipt' }
    $value = Get-Content -LiteralPath $receiptPath -Raw | ConvertFrom-Json
    if ($value.schema_version -ne 3 -or $value.phase -notin @('replacing', 'launching', 'awaiting_startup') -or @($value.entries).Count -gt 4096) { throw 'Receipt cannot be recovered by helper' }
    return $value
}
Assert-PlainDirectory $root
$moveSource = @'
using System.Runtime.InteropServices;
public static class StutterWatchRecoveryMove {
    [DllImport("kernel32.dll", CharSet = CharSet.Unicode, SetLastError = true, EntryPoint = "MoveFileExW")]
    public static extern bool MoveFileEx(string existing, string destination, int flags);
}
'@
Add-Type -TypeDefinition $moveSource
$receiptPath = [IO.Path]::Combine($root, '.stutter-watch-update.json')
$receipt = Read-Receipt
$exeRelative = [string]$receipt.executable
if ([string]::IsNullOrWhiteSpace($exeRelative)) { throw 'Receipt lacks executable identity' }
$exeEntry = @($receipt.entries | Where-Object { ([string]$_.dest).Equals($exeRelative, [StringComparison]::OrdinalIgnoreCase) })
if ($exeEntry.Count -ne 1 -or $null -eq $exeEntry[0].old_sha256) { throw 'Receipt has no recoverable original executable' }
$targetExe = Resolve-SafePath $exeRelative $true
if ($receipt.phase -eq 'launching' -and $null -ne $receipt.launch_pid -and $null -ne $receipt.launch_process_created -and (Test-SameProcess ([uint32]$receipt.launch_pid) ([int64]$receipt.launch_process_created))) { throw 'Unconfirmed update process is still active' }

$lockPath = [IO.Path]::Combine($root, '.stutter-watch-update.lock')
$lock = New-Object System.IO.FileStream -ArgumentList @($lockPath, [IO.FileMode]::CreateNew, [IO.FileAccess]::Write, [IO.FileShare]::None, 1, [IO.FileOptions]::DeleteOnClose)
$shouldLaunch = $false
try {
    Wait-ForParentExit
    # Re-read after waiting. A helper only acts on a still-valid receipt and
    # checks every target and backup hash before making any replacement.
    $receipt = Read-Receipt
    if (-not ([string]$receipt.executable).Equals($exeRelative, [StringComparison]::OrdinalIgnoreCase)) { throw 'Receipt executable identity changed' }
    if (@($receipt.entries).Count -eq 0) { throw 'Receipt has no payload entries' }
    $entries = @($receipt.entries)
    $destinations = @{}
    foreach ($entry in $entries) {
        $null = Resolve-SafePath ([string]$entry.dest) $false
        $destKey = ([string]$entry.dest).ToLowerInvariant()
        if ($destinations.ContainsKey($destKey)) { throw "Duplicate receipt target: $($entry.dest)" }
        $destinations[$destKey] = $true
        if ($null -ne $entry.backup) { $null = Resolve-SafePath ([string]$entry.backup) $false }
        if ($null -ne $entry.staged) { $null = Resolve-SafePath ([string]$entry.staged) $false }
        if ([string]$entry.new_sha256 -notmatch '^[0-9a-fA-F]{64}$') { throw "Invalid new hash: $($entry.dest)" }
        if ($null -ne $entry.old_sha256 -and ([string]$entry.old_sha256 -notmatch '^[0-9a-fA-F]{64}$' -or [string]::IsNullOrWhiteSpace([string]$entry.backup))) { throw "Invalid original hash or backup: $($entry.dest)" }
        Assert-Restorable $entry
    }
    $freshExeEntries = @($entries | Where-Object { ([string]$_.dest).Equals($exeRelative, [StringComparison]::OrdinalIgnoreCase) })
    if ($freshExeEntries.Count -ne 1 -or $null -eq $freshExeEntries[0].old_sha256) { throw 'Executable receipt identity changed' }
    $exeEntry = $freshExeEntries
    if ($receipt.phase -eq 'launching' -and $null -ne $receipt.launch_pid -and $null -ne $receipt.launch_process_created -and (Test-SameProcess ([uint32]$receipt.launch_pid) ([int64]$receipt.launch_process_created))) { throw 'Unconfirmed update process is still active' }
    $rollbackEntries = @($entries | Where-Object { -not ([string]$_.dest).Equals($exeRelative, [StringComparison]::OrdinalIgnoreCase) })
    [Array]::Reverse($rollbackEntries)
    foreach ($entry in $rollbackEntries) {
        Restore-Entry $entry $exeRelative
    }
    foreach ($entry in $entries) {
        if ($null -ne $entry.staged -and $null -ne $entry.new_sha256) {
            $staged = Resolve-SafePath ([string]$entry.staged) $false
            if ([IO.File]::Exists($staged)) {
                if ((Get-Hash $staged) -ne ([string]$entry.new_sha256).ToLowerInvariant()) { throw "Staged file hash conflict: $($entry.staged)" }
                [IO.File]::Delete($staged)
            }
        }
    }
    foreach ($entry in $entries) {
        if (-not ([string]$entry.dest).Equals($exeRelative, [StringComparison]::OrdinalIgnoreCase)) { Verify-Entry $entry }
    }
    Restore-Entry $exeEntry[0] $exeRelative
    foreach ($entry in $entries) { Verify-Entry $entry }
    if ((Get-Hash $targetExe) -ne ([string]$exeEntry[0].old_sha256).ToLowerInvariant()) { throw 'Restored executable hash does not match receipt' }
    [IO.File]::Delete($receiptPath)
    $shouldLaunch = $true
} finally {
    $lock.Dispose()
}
if ($shouldLaunch -and $env:STUTTER_WATCH_ROLLBACK_LAUNCH_RESTORED -eq '1') {
    $argumentLine = '--config "' + $config.Replace('"', '\"') + '" --panel'
    Start-Process -FilePath $targetExe -ArgumentList $argumentLine -WorkingDirectory $root
}
"#
}

#[cfg(windows)]
pub(super) fn rollback_helper_file_contents() -> Vec<u8> {
    let mut contents = b"\xef\xbb\xbf$helperScriptPath = $PSCommandPath\ntry {\n".to_vec();
    contents.extend_from_slice(rollback_helper_script().as_bytes());
    contents.extend_from_slice(
        b"\n} finally { if ($helperScriptPath) { Remove-Item -LiteralPath $helperScriptPath -Force -ErrorAction SilentlyContinue } }\n",
    );
    contents
}

#[cfg(any(windows, test))]
fn verify_rolled_back_targets(exe_dir: &Path, receipt: &UpdateReceipt) -> Result<()> {
    for entry in &receipt.entries {
        let dest = resolve_receipt_relative_path(exe_dir, &entry.dest)?;
        ensure_plain_file(&dest, true)?;
        match entry.old_sha256.as_deref() {
            Some(old_hash) => ensure!(
                hash_matches(&dest, old_hash)?,
                "Original target not restored: {}",
                entry.dest
            ),
            None => ensure!(
                !dest.try_exists()?,
                "New payload target remains after rollback: {}",
                entry.dest
            ),
        }
    }
    Ok(())
}

#[cfg(windows)]
pub(super) fn clear_receipt_after_local_rollback(
    exe_dir: &Path,
    receipt: &UpdateReceipt,
) -> Result<()> {
    verify_rolled_back_targets(exe_dir, receipt)?;
    fs::remove_file(exe_dir.join(UPDATE_RECEIPT_FILE))
        .context("Could not remove verified rollback receipt")
}

#[cfg(windows)]
fn current_process_creation_marker() -> Result<u64> {
    use windows::Win32::{
        Foundation::FILETIME,
        System::Threading::{GetCurrentProcess, GetProcessTimes},
    };
    let (mut created, mut exited, mut kernel, mut user) = (
        FILETIME::default(),
        FILETIME::default(),
        FILETIME::default(),
        FILETIME::default(),
    );
    unsafe {
        GetProcessTimes(
            GetCurrentProcess(),
            &mut created,
            &mut exited,
            &mut kernel,
            &mut user,
        )
    }
    .context("Could not read current process creation time")?;
    Ok((u64::from(created.dwHighDateTime) << 32) | u64::from(created.dwLowDateTime))
}

#[cfg(all(test, not(windows)))]
fn current_process_creation_marker() -> Result<u64> {
    Ok(u64::from(std::process::id()))
}

#[cfg(windows)]
fn process_marker_status(pid: u32, expected_created: u64) -> LaunchProcessStatus {
    use windows::Win32::{
        Foundation::{CloseHandle, FILETIME, STILL_ACTIVE},
        System::Threading::{
            GetExitCodeProcess, GetProcessTimes, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION,
        },
    };
    if pid == std::process::id() {
        return match current_process_creation_marker() {
            Ok(created) if created == expected_created => LaunchProcessStatus::Alive,
            Ok(_) => LaunchProcessStatus::Exited,
            Err(_) => LaunchProcessStatus::Unknown,
        };
    }
    let handle = match unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) } {
        Ok(handle) => handle,
        Err(err)
            if err.code() == windows::Win32::Foundation::ERROR_INVALID_PARAMETER.to_hresult() =>
        {
            return LaunchProcessStatus::Exited;
        }
        Err(_) => return LaunchProcessStatus::Unknown,
    };
    let status = (|| {
        let mut code = 0;
        unsafe { GetExitCodeProcess(handle, &mut code) }.ok()?;
        if code != STILL_ACTIVE.0 as u32 {
            return Some(LaunchProcessStatus::Exited);
        }
        let (mut created, mut exited, mut kernel, mut user) = (
            FILETIME::default(),
            FILETIME::default(),
            FILETIME::default(),
            FILETIME::default(),
        );
        unsafe { GetProcessTimes(handle, &mut created, &mut exited, &mut kernel, &mut user) }
            .ok()?;
        let actual = (u64::from(created.dwHighDateTime) << 32) | u64::from(created.dwLowDateTime);
        Some(if actual == expected_created {
            LaunchProcessStatus::Alive
        } else {
            LaunchProcessStatus::Exited
        })
    })()
    .unwrap_or(LaunchProcessStatus::Unknown);
    unsafe {
        let _ = CloseHandle(handle);
    }
    status
}

#[cfg(all(test, not(windows)))]
fn process_marker_status(pid: u32, _expected_created: u64) -> LaunchProcessStatus {
    if pid == std::process::id() {
        LaunchProcessStatus::Alive
    } else {
        LaunchProcessStatus::Exited
    }
}
