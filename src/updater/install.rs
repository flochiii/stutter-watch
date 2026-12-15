#[cfg(windows)]
use super::recovery::{
    ReceiptPhase, UPDATE_RECEIPT_FILE, UPDATE_RECEIPT_SCHEMA_VERSION, UpdateReceipt,
    UpdateReceiptEntry, relative_receipt_path, write_update_receipt,
};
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
            Ok(UpdateReceiptEntry { dest, backup })
        })
        .collect::<Result<Vec<_>>>();
    let entries = match entries {
        Ok(entries) => entries,
        Err(err) => {
            cleanup_staged_and_dirs(&staged, &created_dirs);
            return Err(err);
        }
    };

    let mut receipt = UpdateReceipt {
        schema_version: UPDATE_RECEIPT_SCHEMA_VERSION,
        from_version: env!("CARGO_PKG_VERSION").to_string(),
        to_version: to_version.to_string(),
        started_ms: crate::model::now_ms(),
        phase: ReceiptPhase::Replacing,
        entries,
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
                    let _ = fs::remove_file(target_dir.join(UPDATE_RECEIPT_FILE));
                }
                return Err(err);
            }
        };

    receipt.phase = ReceiptPhase::Done;
    if let Err(err) =
        write_update_receipt(target_dir, &receipt).context("Failed to finalize update receipt")
    {
        let rb_errors = applied_payload.rollback();
        let _ = fs::remove_file(target_dir.join(UPDATE_RECEIPT_FILE));
        return if rb_errors.is_empty() {
            Err(err)
        } else {
            Err(err.context(format!(
                "Rollback encountered errors: {}",
                rb_errors.join("; ")
            )))
        };
    }

    let spawn_res: Result<()> = (|| {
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
    })();
    if let Err(err) = spawn_res {
        let rb_errors = applied_payload.rollback();
        let _ = fs::remove_file(target_dir.join(UPDATE_RECEIPT_FILE));
        return if rb_errors.is_empty() {
            Err(err)
        } else {
            Err(err.context(format!(
                "Rollback encountered errors: {}",
                rb_errors.join("; ")
            )))
        };
    }

    applied_payload.cleanup_non_exe_backups();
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
}

#[cfg(windows)]
#[derive(Debug)]
pub(super) struct AppliedReplacement {
    dest_path: PathBuf,
    backup_path: Option<PathBuf>,
    is_current_exe: bool,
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
        if !candidate.exists() {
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
        match &entry.backup_path {
            Some(backup_path) => {
                if let Err(err) = fs::rename(backup_path, &entry.dest_path) {
                    errors.push(format!(
                        "failed to restore {} from {}: {err}",
                        entry.dest_path.display(),
                        backup_path.display()
                    ));
                }
            }
            None => {
                if let Err(err) = fs::remove_file(&entry.dest_path)
                    && err.kind() != std::io::ErrorKind::NotFound
                {
                    errors.push(format!(
                        "failed to remove newly placed {}: {err}",
                        entry.dest_path.display()
                    ));
                }
            }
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
            let backup_path = match fs::symlink_metadata(&dest_path) {
                Ok(_) => Some(allocate_backup_path(dest_dir, is_current_exe)?),
                Err(err) if err.kind() == std::io::ErrorKind::NotFound => None,
                Err(err) => {
                    return Err(err).with_context(|| {
                        format!("Failed to inspect update target {}", dest_path.display())
                    });
                }
            };
            let tmp_path = create_exclusive_temp_copy(&src_path, dest_dir)?;
            staged.push(StagedReplacement {
                tmp_path,
                dest_path,
                backup_path,
                is_current_exe,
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
    let mut applied: Vec<AppliedReplacement> = Vec::with_capacity(staged.len());
    for (idx, item) in staged.iter().enumerate() {
        let step_res: Result<()> = (|| {
            before_replace(&item.dest_path, idx)?;
            match &item.backup_path {
                Some(backup_path) => {
                    fs::rename(&item.dest_path, backup_path).with_context(|| {
                        format!(
                            "Failed to move existing target {} aside",
                            item.dest_path.display()
                        )
                    })?;
                    if let Err(err) = fs::rename(&item.tmp_path, &item.dest_path) {
                        let mut rb_errors = Vec::new();
                        if let Err(rb_err) = fs::rename(backup_path, &item.dest_path) {
                            rb_errors.push(format!(
                                "failed to restore {} from {}: {rb_err}",
                                item.dest_path.display(),
                                backup_path.display()
                            ));
                        }
                        rb_errors.extend(rollback_applied_replacements(&applied));
                        cleanup_staged_and_dirs(&staged[idx..], created_dirs);
                        let base_err = anyhow::Error::new(err).context(format!(
                            "Failed to place updated file at {}",
                            item.dest_path.display()
                        ));
                        return if rb_errors.is_empty() {
                            Err(base_err)
                        } else {
                            Err(base_err.context(format!(
                                "Rollback encountered errors: {}",
                                rb_errors.join("; ")
                            )))
                        };
                    }
                    applied.push(AppliedReplacement {
                        dest_path: item.dest_path.clone(),
                        backup_path: Some(backup_path.clone()),
                        is_current_exe: item.is_current_exe,
                    });
                }
                None => {
                    fs::rename(&item.tmp_path, &item.dest_path).with_context(|| {
                        format!(
                            "Failed to place new update file at {}",
                            item.dest_path.display()
                        )
                    })?;
                    applied.push(AppliedReplacement {
                        dest_path: item.dest_path.clone(),
                        backup_path: None,
                        is_current_exe: item.is_current_exe,
                    });
                }
            }
            Ok(())
        })();

        if let Err(err) = step_res {
            let rb_errors = rollback_applied_replacements(&applied);
            cleanup_staged_and_dirs(&staged[idx..], created_dirs);
            return if rb_errors.is_empty() {
                Err(err)
            } else {
                Err(err.context(format!(
                    "Rollback encountered errors: {}",
                    rb_errors.join("; ")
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
    pub(super) args: [String; 6],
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
fn build_windows_relaunch_script(pid: u32, has_old_exe: bool) -> String {
    let mut script = format!(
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
    );
    if has_old_exe {
        script.push_str(
            "Remove-Item -LiteralPath $env:STUTTER_WATCH_OLD_EXE -Force -ErrorAction SilentlyContinue\n",
        );
    }
    script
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
fn build_powershell_relaunch_args(script: &str) -> [String; 6] {
    [
        "-NoProfile".to_owned(),
        "-NonInteractive".to_owned(),
        "-ExecutionPolicy".to_owned(),
        "Bypass".to_owned(),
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
    old_exe: Option<&Path>,
) -> Result<PowerShellRelaunchSpec> {
    let mut envs = vec![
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
    if let Some(old) = old_exe {
        envs.push(("STUTTER_WATCH_OLD_EXE", old.as_os_str().to_os_string()));
    }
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

    let script = build_windows_relaunch_script(pid, old_exe.is_some());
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
    fs::rename(&staged, &appimage).with_context(|| {
        format!(
            "Failed to replace AppImage {} with staged update",
            appimage.display()
        )
    })?;
    drop(_linux_stage_guard);
    Command::new(&appimage)
        .arg("--config")
        .arg(config_path)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()?;
    Ok(())
}
