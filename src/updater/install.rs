#[cfg(any(target_os = "linux", all(unix, test)))]
pub(super) use super::appimage::replace_appimage_with_launch;
#[cfg(windows)]
use super::recovery::{
    ReceiptPhase, UPDATE_RECEIPT_FILE, UPDATE_RECEIPT_SCHEMA_VERSION, UpdateReceipt,
    UpdateReceiptEntry, acquire_update_recovery_lock, clear_receipt_after_local_rollback,
    relative_receipt_path, restore_backup_over_dest, write_update_receipt,
};
#[cfg(any(windows, target_os = "linux", test))]
use super::recovery::{ensure_plain_directory, ensure_plain_file, regular_file_sha256};
#[cfg(any(windows, test))]
use super::verify::MAX_STAGE_DIR_ATTEMPTS;
#[cfg(any(windows, target_os = "linux"))]
use super::verify::StageDirGuard;
#[cfg(target_os = "linux")]
use super::verify::create_exclusive_stage_dir_in;
use super::verify::random_hex;
use anyhow::{Context, Result, ensure};
#[cfg(unix)]
use sha2::{Digest, Sha256};
#[cfg(any(windows, target_os = "linux"))]
use std::process::{Command, Stdio};
use std::{
    fs,
    path::{Path, PathBuf},
};

#[cfg(windows)]
pub(super) fn install_windows_portable(
    archive: &Path,
    stage_dir: &Path,
    config_path: &Path,
    to_version: &str,
) -> Result<()> {
    use std::os::windows::process::CommandExt;
    let extract_dir = stage_dir.join("extracted");
    fs::create_dir(&extract_dir)?;
    let _extract_guard = StageDirGuard::new(extract_dir.clone());
    let tar_ok = Command::new("tar.exe")
        .arg("-xf")
        .arg(archive)
        .arg("-C")
        .arg(&extract_dir)
        .creation_flags(0x08000000)
        .stdin(Stdio::null())
        .status()
        .is_ok_and(|s| s.success());
    if !tar_ok {
        let status = Command::new("powershell.exe")
            .args([
                "-NoProfile",
                "-NonInteractive",
                "-Command",
                "Expand-Archive -LiteralPath $env:STUTTER_WATCH_ARCHIVE -DestinationPath $env:STUTTER_WATCH_DEST -Force",
            ])
            .env("STUTTER_WATCH_ARCHIVE", archive)
            .env("STUTTER_WATCH_DEST", &extract_dir)
            .creation_flags(0x08000000)
            .stdin(Stdio::null())
            .status()?;
        ensure!(status.success(), "Failed to extract portable archive");
    }
    let payload_dir = find_portable_root(&extract_dir)?;
    let exe = std::env::current_exe()?;
    let target_dir = exe.parent().context("Missing executable parent")?;
    ensure_plain_directory(target_dir)?;
    let _update_lock = acquire_update_recovery_lock(target_dir)?;
    ensure!(
        !target_dir.join(UPDATE_RECEIPT_FILE).try_exists()?,
        "A pending update must be recovered or confirmed before installing another update"
    );
    let pid = std::process::id();
    let probe_old_exe = target_dir.join(format!(".stutter-watch-old-{}.exe", "0".repeat(32)));
    let _ = build_windows_relaunch_spec(pid, &exe, config_path, stage_dir, Some(&probe_old_exe))?;

    let mut staged = Vec::new();
    let mut created_dirs = Vec::new();
    if let Err(err) = collect_and_stage_portable_payload(
        &payload_dir,
        target_dir,
        &exe,
        &mut staged,
        &mut created_dirs,
    ) {
        cleanup_staged_and_dirs(&staged, &created_dirs);
        return Err(err);
    }

    let entries = staged
        .iter()
        .map(|item| {
            let dest = relative_receipt_path(target_dir, &item.dest_path)?;
            let backup = item
                .backup_path
                .as_deref()
                .map(|path| relative_receipt_path(target_dir, path))
                .transpose()?;
            Ok(UpdateReceiptEntry {
                dest,
                backup,
                old_sha256: item.old_sha256.clone(),
                new_sha256: Some(item.new_sha256.clone()),
                staged: Some(relative_receipt_path(target_dir, &item.tmp_path)?),
            })
        })
        .collect::<Result<Vec<_>>>();
    let entries = match entries {
        Ok(entries) => entries,
        Err(err) => {
            cleanup_staged_and_dirs(&staged, &created_dirs);
            return Err(err);
        }
    };

    let receipt = UpdateReceipt {
        schema_version: UPDATE_RECEIPT_SCHEMA_VERSION,
        from_version: env!("CARGO_PKG_VERSION").to_string(),
        to_version: to_version.to_string(),
        started_ms: crate::model::now_ms(),
        phase: ReceiptPhase::Replacing,
        entries,
        executable: Some(relative_receipt_path(target_dir, &exe)?),
        launch_pid: None,
        launch_process_created: None,
    };
    if let Err(err) = write_update_receipt(target_dir, &receipt)
        .context("Aborting update before file replacement: failed to write update receipt")
    {
        cleanup_staged_and_dirs(&staged, &created_dirs);
        return Err(err);
    }

    let applied_payload =
        match apply_staged_portable_payload_with(&staged, &created_dirs, |_, _| Ok(())) {
            Ok(applied) => applied,
            Err(err) => {
                let full = format!("{err:#}");
                if !full.contains("Rollback encountered errors") {
                    let _ = clear_receipt_after_local_rollback(target_dir, &receipt);
                }
                return Err(err);
            }
        };

    finish_portable_update_with(
        target_dir,
        receipt,
        &applied_payload,
        write_update_receipt,
        || {
            let spec = build_windows_relaunch_spec(
                pid,
                &exe,
                config_path,
                stage_dir,
                applied_payload.old_exe.as_deref(),
            )?;
            let mut cmd = Command::new("powershell.exe");
            cmd.args(&spec.args)
                .env_remove("STUTTER_WATCH_OLD_EXE")
                .creation_flags(0x08000000)
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null());
            for (key, val) in &spec.envs {
                cmd.env(key, val);
            }
            cmd.spawn().context("Failed to spawn PowerShell relaunch")?;
            Ok(())
        },
    )
}

#[cfg(windows)]
pub(super) fn finish_portable_update_with<W, F>(
    target_dir: &Path,
    mut receipt: UpdateReceipt,
    applied: &PortablePayloadApplied,
    mut write_receipt: W,
    launch: F,
) -> Result<()>
where
    W: FnMut(&Path, &UpdateReceipt) -> Result<()>,
    F: FnOnce() -> Result<()>,
{
    receipt.phase = ReceiptPhase::AwaitingStartup;
    if let Err(err) = write_receipt(target_dir, &receipt) {
        let failures = applied.rollback();
        if failures.is_empty() {
            let _ = clear_receipt_after_local_rollback(target_dir, &receipt);
        }
        return if failures.is_empty() {
            Err(err.context("Failed to persist pending startup; original payload restored"))
        } else {
            Err(err.context(format!(
                "Rollback encountered errors: {}",
                failures.join("; ")
            )))
        };
    }
    if let Err(err) = launch() {
        // Persist the rollback intent before moving files back. Never mistake a
        // failed relaunch for a payload awaiting successful initialization.
        receipt.phase = ReceiptPhase::Replacing;
        let receipt_error = write_receipt(target_dir, &receipt).err();
        let mut failures = applied.rollback();
        if let Some(write_error) = receipt_error {
            failures.push(format!(
                "could not persist rollback intent: {write_error:#}"
            ));
        }
        if failures.is_empty()
            && let Err(recovery_error) = clear_receipt_after_local_rollback(target_dir, &receipt)
        {
            failures.push(format!(
                "rollback verification or receipt cleanup failed: {recovery_error:#}"
            ));
        }
        return if failures.is_empty() {
            Err(err.context("Relaunch failed; original payload restored"))
        } else {
            Err(err.context(format!(
                "Rollback encountered errors: {}",
                failures.join("; ")
            )))
        };
    }
    Ok(())
}

#[cfg(windows)]
fn should_skip_portable_entry(name: &str) -> bool {
    name.eq_ignore_ascii_case("config.toml")
        || name.eq_ignore_ascii_case("logs")
        || name.to_ascii_lowercase().ends_with(".instance.json")
        || name.to_ascii_lowercase().ends_with(".startup.json")
}

#[cfg(windows)]
fn resolve_portable_file_target(
    dest_dir: &Path,
    file_name: &std::ffi::OsStr,
    current_exe: &Path,
) -> (PathBuf, bool) {
    // Match the payload root executable by role (stutter-watch.exe in the same directory as
    // current_exe) rather than by filename, so user-renamed binaries are replaced in place.
    let is_payload_exe = file_name
        .to_string_lossy()
        .eq_ignore_ascii_case("stutter-watch.exe");
    if is_payload_exe && current_exe.parent() == Some(dest_dir) {
        (current_exe.to_path_buf(), true)
    } else {
        (dest_dir.join(file_name), false)
    }
}

#[cfg(windows)]
fn create_exclusive_temp_copy(src_path: &Path, target_dir: &Path) -> Result<PathBuf> {
    use std::io::Write;
    use std::os::windows::fs::OpenOptionsExt;

    for _ in 0..MAX_STAGE_DIR_ATTEMPTS {
        let tmp_path = target_dir.join(format!(".stutter-watch-tmp-{}", random_hex(16)?));
        let mut opts = fs::OpenOptions::new();
        opts.write(true).create_new(true).share_mode(0);
        match opts.open(&tmp_path) {
            Ok(mut dst) => {
                let copy_res = (|| -> Result<()> {
                    let mut src = fs::File::open(src_path).with_context(|| {
                        format!("Failed to open extracted file {}", src_path.display())
                    })?;
                    std::io::copy(&mut src, &mut dst).with_context(|| {
                        format!("Failed to stage update file {}", tmp_path.display())
                    })?;
                    dst.flush().with_context(|| {
                        format!("Failed to flush staged update file {}", tmp_path.display())
                    })?;
                    Ok(())
                })();
                if let Err(err) = copy_res {
                    drop(dst);
                    let _ = fs::remove_file(&tmp_path);
                    return Err(err);
                }
                return Ok(tmp_path);
            }
            Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(err) => {
                return Err(err).with_context(|| {
                    format!("Failed to create temp update file {}", tmp_path.display())
                });
            }
        }
    }
    anyhow::bail!(
        "Failed to allocate a unique temporary file in {} after {MAX_STAGE_DIR_ATTEMPTS} attempts",
        target_dir.display()
    );
}

#[cfg(windows)]
pub(super) struct StagedReplacement {
    tmp_path: PathBuf,
    pub(super) dest_path: PathBuf,
    backup_path: Option<PathBuf>,
    pub(super) is_current_exe: bool,
    old_sha256: Option<String>,
    new_sha256: String,
}

#[cfg(windows)]
#[derive(Debug)]
pub(super) struct AppliedReplacement {
    dest_path: PathBuf,
    backup_path: Option<PathBuf>,
    is_current_exe: bool,
    old_sha256: Option<String>,
    new_sha256: String,
    staged_path: PathBuf,
}

#[cfg(windows)]
#[derive(Debug)]
pub(super) struct PortablePayloadApplied {
    pub(super) old_exe: Option<PathBuf>,
    applied: Vec<AppliedReplacement>,
}

#[cfg(windows)]
impl PortablePayloadApplied {
    fn rollback(&self) -> Vec<String> {
        rollback_applied_replacements(&self.applied)
    }

    #[cfg(test)]
    pub(super) fn cleanup_non_exe_backups(&self) {
        for entry in &self.applied {
            if !entry.is_current_exe
                && let Some(bak) = &entry.backup_path
            {
                let _ = fs::remove_file(bak);
            }
        }
    }
}

#[cfg(any(windows, test))]
pub(super) fn allocate_backup_path(dest_dir: &Path, is_current_exe: bool) -> Result<PathBuf> {
    for _ in 0..MAX_STAGE_DIR_ATTEMPTS {
        let candidate = if is_current_exe {
            dest_dir.join(format!(".stutter-watch-old-{}.exe", random_hex(16)?))
        } else {
            dest_dir.join(format!(".stutter-watch-bak-{}", random_hex(16)?))
        };
        if fs::symlink_metadata(&candidate)
            .is_err_and(|err| err.kind() == std::io::ErrorKind::NotFound)
        {
            return Ok(candidate);
        }
    }
    anyhow::bail!(
        "Failed to allocate a unique backup path in {} after {MAX_STAGE_DIR_ATTEMPTS} attempts",
        dest_dir.display()
    );
}

#[cfg(windows)]
pub(super) fn cleanup_staged_and_dirs(staged: &[StagedReplacement], created_dirs: &[PathBuf]) {
    for item in staged {
        let _ = fs::remove_file(&item.tmp_path);
    }
    for dir in created_dirs.iter().rev() {
        let _ = fs::remove_dir(dir);
    }
}

#[cfg(windows)]
fn rollback_applied_replacements(applied: &[AppliedReplacement]) -> Vec<String> {
    let mut errors = Vec::new();
    for entry in applied.iter().rev() {
        let result = (|| -> Result<()> {
            ensure_plain_file(&entry.dest_path, true)?;
            let exists = entry.dest_path.try_exists()?;
            if let Some(backup) = &entry.backup_path {
                ensure_plain_file(backup, true)?;
                if !backup.try_exists()? {
                    ensure!(
                        exists && Some(regular_file_sha256(&entry.dest_path)?) == entry.old_sha256,
                        "Original and backup are both unavailable or changed"
                    );
                } else {
                    ensure!(
                        Some(regular_file_sha256(backup)?) == entry.old_sha256,
                        "Original backup checksum conflict"
                    );
                    if exists {
                        let current = regular_file_sha256(&entry.dest_path)?;
                        ensure!(
                            current == entry.new_sha256 || Some(current) == entry.old_sha256,
                            "Update target changed during rollback"
                        );
                    }
                    restore_backup_over_dest(
                        backup,
                        &entry.dest_path,
                        entry.dest_path.parent().context("Missing target parent")?,
                        Some(&entry.staged_path),
                    )?;
                }
            } else if exists {
                ensure!(
                    regular_file_sha256(&entry.dest_path)? == entry.new_sha256,
                    "New target changed during rollback"
                );
                fs::remove_file(&entry.dest_path)?;
            }
            Ok(())
        })();
        if let Err(err) = result {
            errors.push(format!(
                "failed to restore {}: {err:#}",
                entry.dest_path.display()
            ));
        }
    }
    errors
}

#[cfg(windows)]
pub(super) fn collect_and_stage_portable_payload(
    src_dir: &Path,
    dest_dir: &Path,
    current_exe: &Path,
    staged: &mut Vec<StagedReplacement>,
    created_dirs: &mut Vec<PathBuf>,
) -> Result<()> {
    ensure_plain_directory(src_dir)?;
    ensure_plain_directory(dest_dir)?;
    for entry in fs::read_dir(src_dir)? {
        let entry = entry?;
        let name = entry.file_name();
        let name_str = name.to_string_lossy();
        if should_skip_portable_entry(&name_str) {
            continue;
        }
        let src_path = entry.path();
        let meta = fs::symlink_metadata(&src_path)?;
        ensure!(
            !meta.file_type().is_symlink(),
            "Refusing to copy symlink from update payload: {}",
            src_path.display()
        );
        if meta.is_dir() {
            let dest_path = dest_dir.join(&name);
            if !dest_path.exists() {
                fs::create_dir(&dest_path)?;
                created_dirs.push(dest_path.clone());
            } else {
                let dmeta = fs::symlink_metadata(&dest_path)?;
                ensure!(
                    !dmeta.file_type().is_symlink() && dmeta.is_dir(),
                    "Update target {} is not a regular directory",
                    dest_path.display()
                );
            }
            collect_and_stage_portable_payload(
                &src_path,
                &dest_path,
                current_exe,
                staged,
                created_dirs,
            )?;
        } else if meta.is_file() {
            let (dest_path, is_current_exe) =
                resolve_portable_file_target(dest_dir, &name, current_exe);
            ensure_plain_file(&src_path, false)?;
            ensure_plain_file(&dest_path, true)?;
            let backup_path = match fs::symlink_metadata(&dest_path) {
                Ok(_) => Some(allocate_backup_path(dest_dir, is_current_exe)?),
                Err(err) if err.kind() == std::io::ErrorKind::NotFound => None,
                Err(err) => {
                    return Err(err).with_context(|| {
                        format!("Failed to inspect update target {}", dest_path.display())
                    });
                }
            };
            let old_sha256 = if backup_path.is_some() {
                Some(regular_file_sha256(&dest_path)?)
            } else {
                None
            };
            let tmp_path = create_exclusive_temp_copy(&src_path, dest_dir)?;
            let new_sha256 = match regular_file_sha256(&tmp_path) {
                Ok(hash) => hash,
                Err(err) => {
                    let _ = fs::remove_file(&tmp_path);
                    return Err(err);
                }
            };
            staged.push(StagedReplacement {
                tmp_path,
                dest_path,
                backup_path,
                is_current_exe,
                old_sha256,
                new_sha256,
            });
        }
    }
    Ok(())
}

#[cfg(all(windows, test))]
pub(super) fn copy_portable_payload(
    src_dir: &Path,
    dest_dir: &Path,
    current_exe: &Path,
) -> Result<PortablePayloadApplied> {
    copy_portable_payload_with(src_dir, dest_dir, current_exe, |_, _| Ok(()))
}

#[cfg(all(windows, test))]
pub(super) fn copy_portable_payload_with<F>(
    src_dir: &Path,
    dest_dir: &Path,
    current_exe: &Path,
    before_replace: F,
) -> Result<PortablePayloadApplied>
where
    F: FnMut(&Path, usize) -> Result<()>,
{
    let mut staged = Vec::new();
    let mut created_dirs = Vec::new();
    if let Err(err) = collect_and_stage_portable_payload(
        src_dir,
        dest_dir,
        current_exe,
        &mut staged,
        &mut created_dirs,
    ) {
        cleanup_staged_and_dirs(&staged, &created_dirs);
        return Err(err);
    }

    let applied = apply_staged_portable_payload_with(&staged, &created_dirs, before_replace)?;
    Ok(applied)
}

#[cfg(windows)]
fn apply_staged_portable_payload_with<F>(
    staged: &[StagedReplacement],
    created_dirs: &[PathBuf],
    mut before_replace: F,
) -> Result<PortablePayloadApplied>
where
    F: FnMut(&Path, usize) -> Result<()>,
{
    let mut applied = Vec::with_capacity(staged.len());
    for (idx, item) in staged.iter().enumerate() {
        let step = (|| -> Result<()> {
            before_replace(&item.dest_path, idx)?;
            ensure_plain_file(&item.tmp_path, false)?;
            ensure_plain_file(&item.dest_path, true)?;
            ensure!(
                regular_file_sha256(&item.tmp_path)? == item.new_sha256,
                "Staged update file changed"
            );
            if let Some(backup) = &item.backup_path {
                ensure_plain_file(backup, true)?;
                ensure!(!backup.try_exists()?, "Backup path already exists");
                ensure!(
                    Some(regular_file_sha256(&item.dest_path)?) == item.old_sha256,
                    "Update target changed during staging"
                );
                fs::rename(&item.dest_path, backup)
                    .context("Failed to move original target to backup")?;
                // Record the move before placing the new file, so a failed placement
                // restores this original through the same idempotent rollback path.
                applied.push(AppliedReplacement {
                    dest_path: item.dest_path.clone(),
                    backup_path: Some(backup.clone()),
                    is_current_exe: item.is_current_exe,
                    old_sha256: item.old_sha256.clone(),
                    new_sha256: item.new_sha256.clone(),
                    staged_path: item.tmp_path.clone(),
                });
                fs::rename(&item.tmp_path, &item.dest_path)
                    .context("Failed to place updated file")?;
            } else {
                ensure!(
                    !item.dest_path.try_exists()?,
                    "New update target already exists"
                );
                fs::rename(&item.tmp_path, &item.dest_path)
                    .context("Failed to place new update file")?;
                applied.push(AppliedReplacement {
                    dest_path: item.dest_path.clone(),
                    backup_path: None,
                    is_current_exe: item.is_current_exe,
                    old_sha256: None,
                    new_sha256: item.new_sha256.clone(),
                    staged_path: item.tmp_path.clone(),
                });
            }
            Ok(())
        })();
        if let Err(err) = step {
            let failures = rollback_applied_replacements(&applied);
            cleanup_staged_and_dirs(staged, created_dirs);
            return if failures.is_empty() {
                Err(err)
            } else {
                Err(err.context(format!(
                    "Rollback encountered errors: {}",
                    failures.join("; ")
                )))
            };
        }
    }
    let old_exe = applied
        .iter()
        .find(|entry| entry.is_current_exe)
        .and_then(|entry| entry.backup_path.clone());
    Ok(PortablePayloadApplied { old_exe, applied })
}

#[cfg(any(windows, test))]
fn encode_base64(input: &[u8]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(input.len().div_ceil(3) * 4);
    for chunk in input.chunks(3) {
        let b0 = chunk[0] as usize;
        let b1 = chunk.get(1).copied().unwrap_or(0) as usize;
        let b2 = chunk.get(2).copied().unwrap_or(0) as usize;
        let triple = (b0 << 16) | (b1 << 8) | b2;
        out.push(TABLE[(triple >> 18) & 0x3f] as char);
        out.push(TABLE[(triple >> 12) & 0x3f] as char);
        out.push(if chunk.len() > 1 {
            TABLE[(triple >> 6) & 0x3f] as char
        } else {
            '='
        });
        out.push(if chunk.len() > 2 {
            TABLE[triple & 0x3f] as char
        } else {
            '='
        });
    }
    out
}

#[cfg(any(windows, test))]
pub(super) const MAX_WINDOWS_COMMAND_LINE_UTF16: usize = 32_000;

#[cfg(any(windows, test))]
pub(super) struct PowerShellRelaunchSpec {
    #[cfg(test)]
    pub(super) script: String,
    pub(super) args: [String; 4],
    pub(super) envs: Vec<(&'static str, std::ffi::OsString)>,
}

#[cfg(any(windows, test))]
pub(super) fn windows_command_line_utf16_len(program: &str, args: &[String]) -> usize {
    let mut len = program.encode_utf16().count();
    for arg in args {
        len += 1 + arg.encode_utf16().count();
    }
    len + 1
}

#[cfg(any(windows, test))]
pub(super) fn validate_windows_command_line_length(
    program: &str,
    args: &[String],
) -> Result<usize> {
    let utf16_len = windows_command_line_utf16_len(program, args);
    ensure!(
        utf16_len <= MAX_WINDOWS_COMMAND_LINE_UTF16,
        "Windows PowerShell command line exceeds safe length ({utf16_len} > {MAX_WINDOWS_COMMAND_LINE_UTF16} UTF-16 code units)"
    );
    Ok(utf16_len)
}

#[cfg(any(windows, test))]
fn build_windows_relaunch_script(pid: u32) -> String {
    format!(
        "$ErrorActionPreference = 'Stop'\n\
         $pidToWait = {pid}\n\
         $deadline = [DateTime]::UtcNow.AddSeconds(90)\n\
         while ([DateTime]::UtcNow -lt $deadline) {{\n\
           if (-not (Get-Process -Id $pidToWait -ErrorAction SilentlyContinue)) {{ break }}\n\
           Start-Sleep -Milliseconds 150\n\
         }}\n\
         # If the previous process is still alive after the 90s deadline (e.g. slow shutdown under\n\
         # antivirus or indexing), still launch the updated exe so the user is not left without\n\
         # the application.\n\
         if (Get-Process -Id $pidToWait -ErrorAction SilentlyContinue) {{\n\
           # Proceed with relaunch anyway.\n\
         }}\n\
         $relaunchArgs = '--config \"' + $env:STUTTER_WATCH_CONFIG + '\" --panel'\n\
         Start-Process -FilePath $env:STUTTER_WATCH_EXE -ArgumentList $relaunchArgs\n\
         Remove-Item -LiteralPath $env:STUTTER_WATCH_STAGE_DIR -Recurse -Force -ErrorAction SilentlyContinue\n",
    )
}

#[cfg(any(windows, test))]
fn encode_powershell_encoded_command(script: &str) -> String {
    let utf16_le: Vec<u8> = script
        .encode_utf16()
        .flat_map(|unit| unit.to_le_bytes())
        .collect();
    encode_base64(&utf16_le)
}

#[cfg(any(windows, test))]
fn build_powershell_relaunch_args(script: &str) -> [String; 4] {
    [
        "-NoProfile".to_owned(),
        "-NonInteractive".to_owned(),
        "-EncodedCommand".to_owned(),
        encode_powershell_encoded_command(script),
    ]
}

#[cfg(any(windows, test))]
pub(super) fn build_windows_relaunch_spec(
    pid: u32,
    exe: &Path,
    config_path: &Path,
    stage_dir: &Path,
    _old_exe: Option<&Path>,
) -> Result<PowerShellRelaunchSpec> {
    let envs = vec![
        ("STUTTER_WATCH_EXE", exe.as_os_str().to_os_string()),
        (
            "STUTTER_WATCH_CONFIG",
            config_path.as_os_str().to_os_string(),
        ),
        (
            "STUTTER_WATCH_STAGE_DIR",
            stage_dir.as_os_str().to_os_string(),
        ),
    ];
    for (key, val) in &envs {
        let val_str = val.to_string_lossy();
        ensure!(
            !val_str.contains('"'),
            "Windows update path in {key} contains unsupported '\"' character"
        );
        let utf16_len = val_str.encode_utf16().count();
        ensure!(
            utf16_len <= MAX_WINDOWS_COMMAND_LINE_UTF16,
            "Windows update path in {key} exceeds maximum length ({utf16_len} > {MAX_WINDOWS_COMMAND_LINE_UTF16} UTF-16 code units)"
        );
    }

    let script = build_windows_relaunch_script(pid);
    let args = build_powershell_relaunch_args(&script);
    validate_windows_command_line_length("powershell.exe", &args)?;
    Ok(PowerShellRelaunchSpec {
        #[cfg(test)]
        script,
        args,
        envs,
    })
}

#[cfg(windows)]
fn find_portable_root(dir: &Path) -> Result<PathBuf> {
    if dir.join("stutter-watch.exe").is_file() {
        return Ok(dir.to_path_buf());
    }
    for entry in fs::read_dir(dir)? {
        let path = entry?.path();
        if path.is_dir() && path.join("stutter-watch.exe").is_file() {
            return Ok(path);
        }
    }
    anyhow::bail!("Extracted archive does not contain stutter-watch.exe")
}

#[cfg(unix)]
pub(super) fn stage_verified_appimage(
    downloaded: &Path,
    expected_hash: &str,
    staged_path: &Path,
) -> Result<()> {
    use std::io::{Seek, Write};
    use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};

    let mut staged_file = fs::OpenOptions::new()
        .read(true)
        .write(true)
        .create_new(true)
        .mode(0o700)
        .open(staged_path)
        .with_context(|| {
            format!(
                "Failed to create exclusive staged AppImage {}",
                staged_path.display()
            )
        })?;

    let stage_res = (|| -> Result<()> {
        let mut src_opts = fs::OpenOptions::new();
        src_opts.read(true);
        #[cfg(target_os = "linux")]
        src_opts.custom_flags(libc::O_NOFOLLOW);
        let mut src = src_opts.open(downloaded).with_context(|| {
            format!(
                "Failed to open downloaded AppImage {}",
                downloaded.display()
            )
        })?;
        std::io::copy(&mut src, &mut staged_file).with_context(|| {
            format!(
                "Failed to copy AppImage to staged file {}",
                staged_path.display()
            )
        })?;
        staged_file.flush().with_context(|| {
            format!("Failed to flush staged AppImage {}", staged_path.display())
        })?;
        staged_file.rewind().with_context(|| {
            format!("Failed to rewind staged AppImage {}", staged_path.display())
        })?;

        let mut hasher = Sha256::new();
        std::io::copy(&mut staged_file, &mut hasher).with_context(|| {
            format!(
                "Failed to verify staged AppImage {} before rename",
                staged_path.display()
            )
        })?;
        let actual = format!("{:x}", hasher.finalize());
        ensure!(
            actual.eq_ignore_ascii_case(expected_hash),
            "SHA-256 checksum mismatch for staged AppImage {} before rename",
            staged_path.display()
        );
        staged_file
            .set_permissions(fs::Permissions::from_mode(0o755))
            .with_context(|| {
                format!(
                    "Failed to set executable permissions on {}",
                    staged_path.display()
                )
            })?;
        Ok(())
    })();

    if let Err(err) = stage_res {
        drop(staged_file);
        let _ = fs::remove_file(staged_path);
        return Err(err);
    }
    Ok(())
}

#[cfg(target_os = "linux")]
pub(super) fn install_linux_appimage(
    downloaded: &Path,
    expected_hash: &str,
    config_path: &Path,
) -> Result<()> {
    let appimage =
        PathBuf::from(std::env::var_os("APPIMAGE").context("APPIMAGE path unavailable")?);
    let parent = appimage.parent().context("AppImage parent unavailable")?;
    let linux_stage_dir = create_exclusive_stage_dir_in(parent)?;
    let _linux_stage_guard = StageDirGuard::new(linux_stage_dir.clone());
    let staged = linux_stage_dir.join(format!(
        ".stutter-watch-update-{}.AppImage",
        random_hex(16)?
    ));
    stage_verified_appimage(downloaded, expected_hash, &staged)?;
    replace_appimage_with_launch(&staged, &appimage, |token, lock_fd| {
        Command::new(&appimage)
            .arg("--config")
            .arg(config_path)
            .env("STUTTER_WATCH_APPIMAGE_UPDATE_TOKEN", token)
            .env("STUTTER_WATCH_APPIMAGE_UPDATE_LOCK_FD", lock_fd.to_string())
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .context("Failed to launch updated AppImage")?;
        Ok(())
    })?;
    Ok(())
}
