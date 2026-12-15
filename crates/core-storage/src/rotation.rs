use crate::{
    incident_header,
    index::{relative_index_path, system_time_ms, update_compressed_index_entry},
};
use anyhow::{Result, ensure};
use lz4_flex::frame::{BlockSize, FrameEncoder, FrameInfo};
use std::{
    fs::{self, File, FileTimes, OpenOptions},
    io::{BufRead, BufReader, BufWriter, Write},
    path::{Path, PathBuf},
    time::SystemTime,
};

pub(crate) fn is_protected(root: &Path, path: &Path) -> bool {
    if path.parent() == Some(root.join("protected").as_path()) {
        return true;
    }
    if path.parent() != Some(root.join("incidents").as_path()) {
        return false;
    }
    match incident_header(path) {
        Ok(header) => header.protected || header.triggers.iter().any(|t| t.reason == "manual_mark"),
        _ => true,
    }
}

#[derive(Default, serde::Serialize)]
pub struct CompressionResult {
    pub files: usize,
    pub original_bytes: u64,
    pub compressed_bytes: u64,
}

/// Offline migration. The caller must hold the recorder's single-instance lock.
/// Verify every decoded byte and preserve modification times before removing a
/// source file. Unrecognized files, symlinks, and existing mismatched archives
/// are never replaced.
pub fn compress_history(root: &Path) -> Result<CompressionResult> {
    let mut result = CompressionResult::default();
    for (path, modified, size) in managed_files(root)? {
        if path.extension().is_none_or(|e| e != "jsonl") {
            continue;
        }
        let target = path.with_extension("jsonl.lz4");
        if !target.exists() {
            let temporary = path.with_extension(format!("jsonl.lz4.{}.tmp", std::process::id()));
            let file = OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(&temporary)?;
            let info = FrameInfo::new()
                .block_size(BlockSize::Max64KB)
                .content_checksum(true);
            let mut writer = FrameEncoder::with_frame_info(info, BufWriter::new(file));
            std::io::copy(&mut File::open(&path)?, &mut writer)?;
            let mut writer = writer.finish()?;
            writer.flush()?;
            writer
                .get_ref()
                .set_times(FileTimes::new().set_modified(modified))?;
            writer.get_ref().sync_all()?;
            drop(writer);
            ensure_same_bytes(&path, &temporary)?;
            ensure_unchanged(&path, modified, size)?;
            fs::rename(&temporary, &target)?;
        }
        ensure_same_bytes(&path, &target)?;
        ensure_unchanged(&path, modified, size)?;
        let target_meta = fs::metadata(&target)?;
        let compressed = target_meta.len();
        let compressed_modified_ms = target_meta.modified().map(system_time_ms).unwrap_or(0);
        fs::remove_file(&path)?;
        if let (Some(old_rel), Some(new_rel)) = (
            relative_index_path(root, &path),
            relative_index_path(root, &target),
        ) && let Err(err) = update_compressed_index_entry(
            root,
            &old_rel,
            &new_rel,
            compressed,
            compressed_modified_ms,
        ) {
            eprintln!("stutter-watch: failed to update compressed segment index: {err:#}");
        }
        result.files += 1;
        result.original_bytes += size;
        result.compressed_bytes += compressed;
    }
    Ok(result)
}

fn ensure_unchanged(path: &Path, modified: SystemTime, size: u64) -> Result<()> {
    let current = fs::metadata(path)?;
    ensure!(
        current.modified()? == modified && current.len() == size,
        "Recording changed during compression"
    );
    Ok(())
}

fn ensure_same_bytes(source: &Path, compressed: &Path) -> Result<()> {
    let mut original = BufReader::new(File::open(source)?);
    // Temporary archives do not have the final .lz4 extension yet.
    let mut decoded = BufReader::new(lz4_flex::frame::FrameDecoder::new(File::open(compressed)?));
    loop {
        let left = original.fill_buf()?;
        let right = decoded.fill_buf()?;
        ensure!(
            !left.is_empty() || right.is_empty(),
            "Compressed recording has extra data"
        );
        ensure!(
            !right.is_empty() || left.is_empty(),
            "Compressed recording is truncated"
        );
        if left.is_empty() {
            break;
        }
        let count = left.len().min(right.len());
        ensure!(
            left[..count] == right[..count],
            "Compressed recording does not match original bytes"
        );
        original.consume(count);
        decoded.consume(count);
    }
    Ok(())
}

#[cfg(windows)]
pub fn free_bytes(path: &Path) -> Result<u64> {
    let absolute = path.canonicalize()?;
    let wide: Vec<u16> = absolute
        .to_string_lossy()
        .encode_utf16()
        .chain(Some(0))
        .collect();
    let mut available = 0;
    unsafe {
        windows::Win32::Storage::FileSystem::GetDiskFreeSpaceExW(
            windows::core::PCWSTR(wide.as_ptr()),
            Some(&mut available),
            None,
            None,
        )?;
    }
    Ok(available)
}

#[cfg(any(target_os = "linux", target_os = "android"))]
pub fn free_bytes(path: &Path) -> Result<u64> {
    use std::os::unix::ffi::OsStrExt;
    let name = std::ffi::CString::new(path.as_os_str().as_bytes())?;
    let mut info = std::mem::MaybeUninit::<libc::statvfs>::uninit();
    if unsafe { libc::statvfs(name.as_ptr(), info.as_mut_ptr()) } != 0 {
        return Err(std::io::Error::last_os_error().into());
    }
    let info = unsafe { info.assume_init() };
    #[cfg(target_pointer_width = "32")]
    let available = u64::from(info.f_bavail).saturating_mul(u64::from(info.f_frsize));
    #[cfg(target_pointer_width = "64")]
    let available = info.f_bavail.saturating_mul(info.f_frsize);
    Ok(available)
}

pub fn managed_files(root: &Path) -> Result<Vec<(PathBuf, SystemTime, u64)>> {
    let mut result = Vec::new();
    for dir in [
        root.to_path_buf(),
        root.join("incidents"),
        root.join("protected"),
    ] {
        if !dir.exists() {
            continue;
        }
        ensure!(
            !fs::symlink_metadata(&dir)?.file_type().is_symlink(),
            "Log directory must not be a symlink: {}",
            dir.display()
        );
        for entry in fs::read_dir(dir)? {
            let entry = entry?;
            let meta = entry.metadata()?;
            let name = entry.file_name();
            let name = name.to_string_lossy();
            if entry.file_type()?.is_file()
                && !meta.file_type().is_symlink()
                && (name.ends_with(".jsonl") || name.ends_with(".jsonl.lz4"))
                && (name.starts_with("stutter-")
                    || name.starts_with("incident-")
                    || ((name.starts_with("mangohud-") || name.starts_with("presentmon-"))
                        && entry.path().parent() == Some(root.join("protected").as_path())))
            {
                result.push((entry.path(), meta.modified()?, meta.len()));
            }
        }
    }
    Ok(result)
}
