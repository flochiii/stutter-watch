use crate::incident_header;
use anyhow::{Result, ensure};
use std::{
    fs,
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

/// Legacy offline migration is a no-op now that all new segments are written
/// directly as encrypted, zstd-compressed `.swlog` files.
pub fn compress_history(_root: &Path) -> Result<CompressionResult> {
    Ok(CompressionResult::default())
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
                && name.ends_with(".swlog")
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
