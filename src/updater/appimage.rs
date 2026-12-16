//! Crash recovery for in-place Linux AppImage updates.

use super::{
    recovery::{ensure_plain_directory, ensure_plain_file, regular_file_sha256},
    verify::random_hex,
};
use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use std::{
    fs,
    io::{Read, Write},
    os::fd::{AsRawFd, RawFd},
    os::unix::fs::OpenOptionsExt,
    path::{Path, PathBuf},
};

const APPIMAGE_RECEIPT: &str = ".stutter-watch-appimage-update.json";
const APPIMAGE_LOCK: &str = ".stutter-watch-appimage-update.lock";
const APPIMAGE_TOKEN_ENV: &str = "STUTTER_WATCH_APPIMAGE_UPDATE_TOKEN";
const APPIMAGE_LOCK_FD_ENV: &str = "STUTTER_WATCH_APPIMAGE_UPDATE_LOCK_FD";
const MAX_RECEIPT_BYTES: u64 = 16 * 1024;

#[derive(Clone, Debug, Deserialize, Serialize)]
pub(super) struct AppImageReceipt {
    pub(super) schema_version: u8,
    pub(super) backup: String,
    pub(super) old_sha256: String,
    pub(super) new_sha256: String,
    pub(super) launch_token: String,
}

pub(super) struct AppImageLock {
    file: fs::File,
}

impl AppImageLock {
    pub(super) fn acquire(directory: &Path) -> Result<Self> {
        ensure_plain_directory(directory)?;
        let path = directory.join(APPIMAGE_LOCK);
        ensure_plain_file(&path, true)?;
        let file = fs::OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .mode(0o600)
            .custom_flags(libc::O_NOFOLLOW)
            .open(&path)
            .with_context(|| format!("Could not open AppImage update lock {}", path.display()))?;
        ensure!(
            file.metadata()?.is_file(),
            "AppImage update lock is not a regular file"
        );
        let result = unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) };
        ensure!(
            result == 0,
            "Another AppImage update or startup recovery is active"
        );
        Ok(Self { file })
    }

    pub(super) fn fd(&self) -> RawFd {
        self.file.as_raw_fd()
    }

    fn make_inheritable(&self) -> Result<()> {
        let fd = self.fd();
        let flags = unsafe { libc::fcntl(fd, libc::F_GETFD) };
        ensure!(
            flags >= 0,
            "Could not read AppImage update lock descriptor flags"
        );
        let result = unsafe { libc::fcntl(fd, libc::F_SETFD, flags & !libc::FD_CLOEXEC) };
        ensure!(
            result == 0,
            "Could not pass AppImage update lock to updated process"
        );
        Ok(())
    }
}

/// Replace the AppImage while retaining a verified rollback copy until the
/// updated process confirms that the recorder initialized.
pub(super) fn replace_appimage_with_launch<F>(
    staged: &Path,
    appimage: &Path,
    launch: F,
) -> Result<()>
where
    F: FnOnce(&str, RawFd) -> Result<()>,
{
    ensure_plain_file(appimage, false)?;
    ensure_plain_file(staged, false)?;
    let parent = appimage.parent().context("AppImage parent unavailable")?;
    let _lock = AppImageLock::acquire(parent)?;
    let backup = parent.join(format!(".stutter-watch-old-{}.AppImage", random_hex(16)?));
    let receipt_path = parent.join(APPIMAGE_RECEIPT);
    ensure_plain_file(&receipt_path, true)?;
    ensure!(
        !receipt_path.exists(),
        "A previous AppImage update still needs startup confirmation or recovery"
    );

    let receipt = AppImageReceipt {
        schema_version: 1,
        backup: backup
            .file_name()
            .context("AppImage backup name unavailable")?
            .to_string_lossy()
            .into_owned(),
        old_sha256: regular_file_sha256(appimage)?,
        new_sha256: regular_file_sha256(staged)?,
        launch_token: random_hex(16)?,
    };
    fs::hard_link(appimage, &backup)
        .context("Cannot preserve original AppImage; leaving it unchanged")?;
    if let Err(err) = write_receipt(parent, &receipt) {
        let _ = fs::remove_file(&backup);
        return Err(err).context("Could not persist AppImage rollback receipt");
    }
    if let Err(err) = fs::rename(staged, appimage) {
        let _ = fs::remove_file(&receipt_path);
        let _ = fs::remove_file(&backup);
        return Err(err).context("Failed to replace AppImage");
    }
    if let Err(err) = sync_directory(parent) {
        rollback_appimage(parent, appimage, &receipt).with_context(|| {
            format!("Could not sync AppImage replacement; rollback failed ({err:#})")
        })?;
        return Err(err).context("Could not make AppImage replacement durable");
    }

    let lock_fd = _lock.fd();
    if let Err(err) = _lock.make_inheritable() {
        rollback_appimage(parent, appimage, &receipt).with_context(|| {
            format!("Could not pass rollback lock to updated process; rollback failed ({err:#})")
        })?;
        return Err(err);
    }
    let launch_result = launch(&receipt.launch_token, lock_fd);
    // The child inherited the descriptor at spawn time. Keep the parent's
    // descriptor close-on-exec after launch so later children do not inherit it.
    let flags = unsafe { libc::fcntl(lock_fd, libc::F_GETFD) };
    if flags >= 0 {
        let _ = unsafe { libc::fcntl(lock_fd, libc::F_SETFD, flags | libc::FD_CLOEXEC) };
    }
    if let Err(err) = launch_result {
        rollback_appimage(parent, appimage, &receipt).with_context(|| {
            format!("Launch failed ({err:#}); restoring original AppImage also failed")
        })?;
        return Err(err).context("Updated AppImage failed to launch; original restored");
    }
    Ok(())
}

/// Returns true when a failed, unconfirmed image was restored. The caller must
/// relaunch the restored AppImage and exit before initializing this process.
pub(super) fn recover_pending_at_startup(appimage: &Path) -> Result<bool> {
    recover_pending_in_dir(appimage, std::env::var(APPIMAGE_TOKEN_ENV).ok())
}

pub(super) fn recover_pending_in_dir(
    appimage: &Path,
    launch_token: Option<String>,
) -> Result<bool> {
    ensure_plain_file(appimage, false)?;
    let parent = appimage.parent().context("AppImage parent unavailable")?;
    let receipt_path = parent.join(APPIMAGE_RECEIPT);
    ensure_plain_file(&receipt_path, true)?;
    let Some(receipt) = read_receipt(parent)? else {
        return Ok(false);
    };
    validate_receipt_name(&receipt)?;
    if launch_token.as_deref() == Some(receipt.launch_token.as_str()) {
        verify_receipt_files(parent, appimage, &receipt)?;
        let fd = inherited_lock_fd(parent)?;
        let result = unsafe { libc::flock(fd, libc::LOCK_EX | libc::LOCK_NB) };
        ensure!(
            result == 0,
            "Updated process does not hold the AppImage recovery lock"
        );
        return Ok(false);
    }

    let _lock = AppImageLock::acquire(parent)?;
    // Re-read after locking so recovery acts on the receipt that is still
    // active after any competing confirmation or cleanup.
    let Some(receipt) = read_receipt(parent)? else {
        return Ok(false);
    };
    validate_receipt_name(&receipt)?;
    // A crash can leave the durable receipt before the rename, or after the
    // rollback rename but before receipt cleanup. In either case the original
    // image is already the target, so finish cleanup only after checking both
    // copies against the recorded original hash.
    if regular_file_sha256(appimage)?.eq_ignore_ascii_case(&receipt.old_sha256) {
        cleanup_already_restored(parent, appimage, &receipt)?;
        return Ok(false);
    }
    verify_receipt_files(parent, appimage, &receipt)?;
    rollback_appimage(parent, appimage, &receipt)?;
    Ok(true)
}

/// Finalize the rollback material only after the recorder was constructed.
pub(super) fn confirm_startup() -> Result<()> {
    let Some(appimage) = std::env::var_os("APPIMAGE").map(PathBuf::from) else {
        return Ok(());
    };
    ensure_plain_file(&appimage, false)?;
    let parent = appimage.parent().context("AppImage parent unavailable")?;
    let Some(receipt) = read_receipt(parent)? else {
        return Ok(());
    };
    validate_receipt_name(&receipt)?;
    ensure!(
        std::env::var(APPIMAGE_TOKEN_ENV).is_ok_and(|value| value == receipt.launch_token),
        "Only the launched updated AppImage can confirm startup"
    );
    let fd = inherited_lock_fd(parent)?;
    confirm_in_dir(parent, &appimage, &receipt.launch_token, fd)?;
    let close = unsafe { libc::close(fd) };
    ensure!(close == 0, "Could not close inherited AppImage update lock");
    Ok(())
}

fn inherited_lock_fd(parent: &Path) -> Result<RawFd> {
    let fd = std::env::var(APPIMAGE_LOCK_FD_ENV)
        .context("Updated AppImage did not inherit its recovery lock")?
        .parse::<RawFd>()
        .context("Invalid inherited AppImage recovery lock descriptor")?;
    ensure!(
        fd >= 0,
        "Invalid inherited AppImage recovery lock descriptor"
    );
    let link = fs::read_link(format!("/proc/self/fd/{fd}"))
        .context("Could not verify inherited AppImage recovery lock")?;
    let expected = parent.join(APPIMAGE_LOCK);
    ensure!(
        fs::canonicalize(link)? == fs::canonicalize(expected)?,
        "Inherited descriptor does not refer to the AppImage recovery lock"
    );
    Ok(fd)
}

fn rollback_appimage(parent: &Path, appimage: &Path, receipt: &AppImageReceipt) -> Result<()> {
    verify_receipt_files(parent, appimage, receipt)?;
    let backup = parent.join(&receipt.backup);
    fs::rename(&backup, appimage).context("Could not restore original AppImage")?;
    sync_directory(parent)?;
    ensure!(
        regular_file_sha256(appimage)?.eq_ignore_ascii_case(&receipt.old_sha256),
        "Restored AppImage checksum does not match rollback receipt"
    );
    fs::remove_file(parent.join(APPIMAGE_RECEIPT))
        .context("Could not remove recovered AppImage update receipt")?;
    sync_directory(parent)?;
    Ok(())
}

fn cleanup_already_restored(
    parent: &Path,
    appimage: &Path,
    receipt: &AppImageReceipt,
) -> Result<()> {
    ensure!(
        regular_file_sha256(appimage)?.eq_ignore_ascii_case(&receipt.old_sha256),
        "Current AppImage does not match the original update receipt"
    );
    let backup = parent.join(&receipt.backup);
    ensure_plain_file(&backup, true)?;
    if backup.exists() {
        ensure!(
            regular_file_sha256(&backup)?.eq_ignore_ascii_case(&receipt.old_sha256),
            "AppImage rollback copy checksum does not match receipt"
        );
        fs::remove_file(&backup).context("Could not clean duplicate restored AppImage")?;
    }
    fs::remove_file(parent.join(APPIMAGE_RECEIPT))
        .context("Could not clear completed AppImage rollback receipt")?;
    sync_directory(parent)
}

fn verify_receipt_files(parent: &Path, appimage: &Path, receipt: &AppImageReceipt) -> Result<()> {
    ensure!(
        receipt.schema_version == 1,
        "Unsupported AppImage receipt schema"
    );
    validate_receipt_name(receipt)?;
    let backup = parent.join(&receipt.backup);
    ensure_plain_file(&backup, false)?;
    ensure!(
        regular_file_sha256(&backup)?.eq_ignore_ascii_case(&receipt.old_sha256),
        "AppImage rollback copy checksum does not match receipt"
    );
    ensure!(
        regular_file_sha256(appimage)?.eq_ignore_ascii_case(&receipt.new_sha256),
        "Installed AppImage checksum does not match pending update receipt"
    );
    Ok(())
}

fn validate_receipt_name(receipt: &AppImageReceipt) -> Result<()> {
    let path = Path::new(&receipt.backup);
    ensure!(
        path.components().count() == 1
            && path
                .file_name()
                .is_some_and(|name| name.to_string_lossy() == receipt.backup)
            && receipt.backup.starts_with(".stutter-watch-old-")
            && receipt.backup.ends_with(".AppImage"),
        "Unsafe AppImage rollback path in receipt"
    );
    ensure!(
        receipt
            .backup
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'-')),
        "Unsafe character in AppImage rollback path"
    );
    for hash in [&receipt.old_sha256, &receipt.new_sha256] {
        ensure!(
            hash.len() == 64 && hash.bytes().all(|byte| byte.is_ascii_hexdigit()),
            "Invalid AppImage checksum in receipt"
        );
    }
    ensure!(
        receipt.launch_token.len() == 32
            && receipt
                .launch_token
                .bytes()
                .all(|byte| byte.is_ascii_hexdigit()),
        "Invalid AppImage launch token in receipt"
    );
    Ok(())
}

pub(super) fn read_receipt(directory: &Path) -> Result<Option<AppImageReceipt>> {
    let path = directory.join(APPIMAGE_RECEIPT);
    ensure_plain_file(&path, true)?;
    let mut options = fs::OpenOptions::new();
    options.read(true).custom_flags(libc::O_NOFOLLOW);
    let mut file = match options.open(&path) {
        Ok(file) => file,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error.into()),
    };
    let metadata = file.metadata()?;
    ensure!(
        metadata.len() <= MAX_RECEIPT_BYTES,
        "AppImage update receipt is too large"
    );
    let mut bytes = Vec::with_capacity(metadata.len() as usize);
    std::io::Read::by_ref(&mut file)
        .take(MAX_RECEIPT_BYTES + 1)
        .read_to_end(&mut bytes)?;
    ensure!(
        bytes.len() as u64 <= MAX_RECEIPT_BYTES,
        "AppImage update receipt is too large"
    );
    let receipt: AppImageReceipt =
        serde_json::from_slice(&bytes).context("Invalid AppImage update receipt")?;
    ensure!(
        receipt.schema_version == 1,
        "Unsupported AppImage receipt schema"
    );
    validate_receipt_name(&receipt)?;
    Ok(Some(receipt))
}

pub(super) fn write_receipt(directory: &Path, receipt: &AppImageReceipt) -> Result<()> {
    let path = directory.join(APPIMAGE_RECEIPT);
    let temp = directory.join(format!("{APPIMAGE_RECEIPT}.tmp-{}", random_hex(16)?));
    let bytes = serde_json::to_vec_pretty(receipt)?;
    let mut file = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(&temp)?;
    let result = (|| -> Result<()> {
        file.write_all(&bytes)?;
        file.flush()?;
        file.sync_all()?;
        drop(file);
        fs::rename(&temp, &path)?;
        sync_directory(directory)?;
        Ok(())
    })();
    if result.is_err() {
        let _ = fs::remove_file(temp);
    }
    result
}

fn sync_directory(directory: &Path) -> Result<()> {
    fs::File::open(directory)?.sync_all()?;
    Ok(())
}

#[cfg(test)]
pub(super) fn confirm_in_dir(
    directory: &Path,
    appimage: &Path,
    token: &str,
    fd: RawFd,
) -> Result<()> {
    let Some(receipt) = read_receipt(directory)? else {
        return Ok(());
    };
    ensure!(
        token == receipt.launch_token,
        "Invalid AppImage startup token"
    );
    verify_receipt_files(directory, appimage, &receipt)?;
    fs::remove_file(directory.join(APPIMAGE_RECEIPT))?;
    sync_directory(directory)?;
    fs::remove_file(directory.join(receipt.backup))?;
    sync_directory(directory)?;
    ensure!(
        unsafe { libc::flock(fd, libc::LOCK_UN) } == 0,
        "Could not release AppImage update lock"
    );
    Ok(())
}
