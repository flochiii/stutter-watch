//! Atomic publication of completed staging files on the same filesystem.
use std::{io, path::Path};

/// Consume `source` only on success. Existing destinations are never replaced;
/// unsupported filesystems return an error instead of exposing a partial file.
#[cfg(target_os = "android")]
pub(crate) fn rename_no_replace(source: &Path, destination: &Path) -> io::Result<()> {
    use std::{ffi::CString, os::unix::ffi::OsStrExt};
    let source = CString::new(source.as_os_str().as_bytes())
        .map_err(|error| io::Error::new(io::ErrorKind::InvalidInput, error))?;
    let destination = CString::new(destination.as_os_str().as_bytes())
        .map_err(|error| io::Error::new(io::ErrorKind::InvalidInput, error))?;
    // Use the raw syscall because bionic only exports renameat2() as a libc
    // symbol from API 30, while the application supports API 29.
    // SAFETY: both strings are NUL-terminated and remain alive for the syscall.
    let result = unsafe {
        libc::syscall(
            libc::SYS_renameat2,
            libc::AT_FDCWD as libc::c_long,
            source.as_ptr(),
            libc::AT_FDCWD as libc::c_long,
            destination.as_ptr(),
            libc::RENAME_NOREPLACE as libc::c_long,
        )
    };
    if result == 0 {
        Ok(())
    } else {
        Err(io::Error::last_os_error())
    }
}

#[cfg(target_os = "linux")]
pub(crate) fn rename_no_replace(source: &Path, destination: &Path) -> io::Result<()> {
    use std::{ffi::CString, os::unix::ffi::OsStrExt};
    let source = CString::new(source.as_os_str().as_bytes())
        .map_err(|error| io::Error::new(io::ErrorKind::InvalidInput, error))?;
    let destination = CString::new(destination.as_os_str().as_bytes())
        .map_err(|error| io::Error::new(io::ErrorKind::InvalidInput, error))?;
    // SAFETY: both strings are NUL-terminated and remain alive for the syscall.
    let result = unsafe {
        libc::renameat2(
            libc::AT_FDCWD,
            source.as_ptr(),
            libc::AT_FDCWD,
            destination.as_ptr(),
            libc::RENAME_NOREPLACE as libc::c_uint,
        )
    };
    if result == 0 {
        Ok(())
    } else {
        Err(io::Error::last_os_error())
    }
}

#[cfg(windows)]
pub(crate) fn rename_no_replace(source: &Path, destination: &Path) -> io::Result<()> {
    use std::os::windows::ffi::OsStrExt;
    use windows::{Win32::Storage::FileSystem::MoveFileW, core::PCWSTR};
    fn wide(path: &Path) -> io::Result<Vec<u16>> {
        let mut path = path.as_os_str().encode_wide().collect::<Vec<_>>();
        if path.contains(&0) {
            return Err(io::Error::new(io::ErrorKind::InvalidInput, "NUL in path"));
        }
        path.push(0);
        Ok(path)
    }
    let source = wide(source)?;
    let destination = wide(destination)?;
    // SAFETY: both paths are NUL-terminated and remain alive for the call.
    unsafe { MoveFileW(PCWSTR(source.as_ptr()), PCWSTR(destination.as_ptr())) }
        .map_err(|error| io::Error::other(error.to_string()))
}

#[cfg(not(any(target_os = "android", target_os = "linux", windows)))]
pub(crate) fn rename_no_replace(_: &Path, _: &Path) -> io::Result<()> {
    Err(io::Error::new(
        io::ErrorKind::Unsupported,
        "Atomic publication is unsupported on this platform",
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn publication_consumes_staging_and_preserves_a_colliding_destination() {
        let root = tempfile::tempdir().unwrap();
        let staging = root.path().join("staging.partial");
        let destination = root.path().join("capture.jsonl.lz4");
        std::fs::write(&staging, b"complete capture").unwrap();
        rename_no_replace(&staging, &destination).unwrap();
        assert!(!staging.exists());
        assert_eq!(std::fs::read(&destination).unwrap(), b"complete capture");
        std::fs::write(&staging, b"another capture").unwrap();
        assert!(rename_no_replace(&staging, &destination).is_err());
        assert_eq!(std::fs::read(staging).unwrap(), b"another capture");
        assert_eq!(std::fs::read(destination).unwrap(), b"complete capture");
    }
}
