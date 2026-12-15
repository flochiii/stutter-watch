#[cfg(any(windows, test))]
use super::{
    install::allocate_backup_path,
    verify::{MAX_STAGE_DIR_ATTEMPTS, random_hex},
};
#[cfg(any(windows, test))]
use anyhow::{Context, Result, ensure};
#[cfg(any(windows, test))]
use std::{
    fs,
    path::{Path, PathBuf},
};

#[cfg(any(windows, test))]
pub(super) const UPDATE_RECEIPT_FILE: &str = ".stutter-watch-update.json";
#[cfg(any(windows, test))]
pub(super) const UPDATE_RECEIPT_TEMP_PREFIX: &str = ".stutter-watch-update.json.tmp-";
#[cfg(any(windows, test))]
pub(super) const UPDATE_RECEIPT_SCHEMA_VERSION: u32 = 1;

#[cfg(any(windows, test))]
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum ReceiptPhase {
    Staging,
    Replacing,
    Done,
}

#[cfg(any(windows, test))]
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub(super) struct UpdateReceiptEntry {
    pub(super) dest: String,
    pub(super) backup: Option<String>,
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
}

impl UpdateRecoveryReport {
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    #[cfg(windows)]
    pub fn panicked() -> Self {
        let mut report = Self::default();
        report.push_error("Update recovery panicked; continuing startup");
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

    let json = serde_json::to_vec_pretty(receipt).context("Failed to serialize update receipt")?;
    let receipt_path = target_dir.join(UPDATE_RECEIPT_FILE);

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
fn is_temp_update_artifact_name(name: &str) -> bool {
    name.starts_with(".stutter-watch-tmp-") || name.starts_with(UPDATE_RECEIPT_TEMP_PREFIX)
}

#[cfg(any(windows, test))]
fn is_leftover_backup_artifact_name(name: &str) -> bool {
    (name.starts_with(".stutter-watch-old-") && name.ends_with(".exe"))
        || name.starts_with(".stutter-watch-bak-")
}

#[cfg(any(windows, test))]
fn cleanup_update_files_matching<P>(dir: &Path, predicate: &P, report: &mut UpdateRecoveryReport)
where
    P: Fn(&str) -> bool,
{
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        let name = entry.file_name();
        let name_str = name.to_string_lossy();
        let Ok(meta) = fs::symlink_metadata(&path) else {
            continue;
        };
        if meta.file_type().is_symlink() {
            continue;
        }
        if meta.is_dir() {
            if !name_str.eq_ignore_ascii_case("logs") {
                cleanup_update_files_matching(&path, predicate, report);
            }
            continue;
        }
        if meta.is_file() && predicate(&name_str) {
            match fs::remove_file(&path) {
                Ok(()) => {
                    report.cleaned_count += 1;
                    report.push_info(format!("Removed leftover update artifact {name_str}"));
                }
                Err(err) => {
                    report.push_warn(format!(
                        "Could not remove leftover update artifact {name_str}: {:?}",
                        err.kind()
                    ));
                }
            }
        }
    }
}

#[cfg(any(windows, test))]
fn cleanup_leftover_update_artifacts(exe_dir: &Path, report: &mut UpdateRecoveryReport) {
    cleanup_update_files_matching(
        exe_dir,
        &|name| is_leftover_backup_artifact_name(name) || is_temp_update_artifact_name(name),
        report,
    );
}

#[cfg(any(windows, test))]
fn restore_backup_over_dest(bak_path: &Path, dest_path: &Path, dest_dir: &Path) -> Result<()> {
    match fs::rename(bak_path, dest_path) {
        Ok(()) => Ok(()),
        Err(first_err) => {
            if fs::symlink_metadata(dest_path).is_ok() {
                let aside_path = allocate_backup_path(dest_dir, false)?;
                if fs::rename(dest_path, &aside_path).is_ok() {
                    if let Err(err) = fs::rename(bak_path, dest_path) {
                        let _ = fs::rename(&aside_path, dest_path);
                        return Err(err.into());
                    }
                    let _ = fs::remove_file(&aside_path);
                    return Ok(());
                }
            }
            Err(first_err.into())
        }
    }
}

#[cfg(windows)]
pub fn recover_pending_update_at_startup() -> UpdateRecoveryReport {
    let exe = match std::env::current_exe() {
        Ok(path) => path,
        Err(err) => {
            let mut report = UpdateRecoveryReport::default();
            report.push_error(format!(
                "Update recovery could not resolve current executable: {:?}",
                err.kind()
            ));
            return report;
        }
    };
    let Some(exe_dir) = exe.parent() else {
        let mut report = UpdateRecoveryReport::default();
        report.push_error("Update recovery could not resolve executable directory");
        return report;
    };
    recover_pending_update_in_dir(exe_dir)
}

#[cfg(any(windows, test))]
pub(super) fn recover_pending_update_in_dir(exe_dir: &Path) -> UpdateRecoveryReport {
    let mut report = UpdateRecoveryReport::default();
    let receipt_path = exe_dir.join(UPDATE_RECEIPT_FILE);

    let receipt_bytes = match fs::read(&receipt_path) {
        Ok(bytes) => bytes,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
            cleanup_leftover_update_artifacts(exe_dir, &mut report);
            return report;
        }
        Err(err) => {
            report.push_error(format!(
                "Failed to read update receipt {UPDATE_RECEIPT_FILE}: {:?}",
                err.kind()
            ));
            return report;
        }
    };

    let receipt: UpdateReceipt = match serde_json::from_slice(&receipt_bytes) {
        Ok(parsed) => parsed,
        Err(err) => {
            report.push_error(format!("Failed to parse update receipt: {err}"));
            return report;
        }
    };

    if receipt.schema_version != UPDATE_RECEIPT_SCHEMA_VERSION {
        report.push_warn(format!(
            "Unsupported update receipt schema_version={}; skipping recovery",
            receipt.schema_version
        ));
        return report;
    }

    match receipt.phase {
        ReceiptPhase::Staging => {
            cleanup_update_files_matching(exe_dir, &is_temp_update_artifact_name, &mut report);
            if let Err(err) = fs::remove_file(&receipt_path) {
                report.push_error(format!(
                    "Failed to remove staging update receipt: {:?}",
                    err.kind()
                ));
            } else {
                report.push_info(format!(
                    "Cleaned up interrupted update staging ({} -> {})",
                    receipt.from_version, receipt.to_version
                ));
            }
        }
        ReceiptPhase::Replacing => {
            report.push_warn(format!(
                "Recovering interrupted update ({} -> {})",
                receipt.from_version, receipt.to_version
            ));
            for entry in receipt.entries.iter().rev() {
                let dest_path = match resolve_receipt_relative_path(exe_dir, &entry.dest) {
                    Ok(path) => path,
                    Err(err) => {
                        report.push_error(format!("Invalid receipt target path: {err}"));
                        continue;
                    }
                };
                let dest_parent = dest_path.parent().unwrap_or(exe_dir);
                let bak_path = match entry.backup.as_deref() {
                    Some(bak_rel) => match resolve_receipt_relative_path(exe_dir, bak_rel) {
                        Ok(path) => Some((bak_rel, path)),
                        Err(err) => {
                            report.push_error(format!("Invalid receipt backup path: {err}"));
                            continue;
                        }
                    },
                    None => None,
                };

                if let Some((bak_rel, bak)) = bak_path
                    && fs::symlink_metadata(&bak).is_ok()
                {
                    match restore_backup_over_dest(&bak, &dest_path, dest_parent) {
                        Ok(()) => {
                            report.restored_count += 1;
                            report.push_info(format!("Restored {} from {bak_rel}", entry.dest));
                        }
                        Err(err) => {
                            report.push_error(format!(
                                "Failed to restore {} from {bak_rel}: {err}",
                                entry.dest
                            ));
                        }
                    }
                } else if fs::symlink_metadata(&dest_path).is_ok() {
                    report.push_warn(format!(
                        "Backup missing for {}; keeping existing target",
                        entry.dest
                    ));
                } else {
                    report.push_error(format!("Both backup and target missing for {}", entry.dest));
                }
            }
            cleanup_update_files_matching(exe_dir, &is_temp_update_artifact_name, &mut report);
            if let Err(err) = fs::remove_file(&receipt_path) {
                report.push_error(format!(
                    "Failed to remove replacing update receipt: {:?}",
                    err.kind()
                ));
            }
            cleanup_leftover_update_artifacts(exe_dir, &mut report);
        }
        ReceiptPhase::Done => {
            if let Err(err) = fs::remove_file(&receipt_path) {
                report.push_error(format!(
                    "Failed to remove completed update receipt: {:?}",
                    err.kind()
                ));
            } else {
                report.push_info(format!(
                    "Finalized completed update receipt ({} -> {})",
                    receipt.from_version, receipt.to_version
                ));
            }
            cleanup_leftover_update_artifacts(exe_dir, &mut report);
        }
    }

    report
}
