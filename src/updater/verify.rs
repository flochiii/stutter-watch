use anyhow::{Context, Result, ensure};
use sha2::{Digest, Sha256};
use std::{
    fs,
    path::{Path, PathBuf},
};

const USER_AGENT: &str = concat!("stutter-watch/", env!("CARGO_PKG_VERSION"));
pub(super) const UPDATE_STAGE_DIR_PREFIX: &str = "stutter-watch-update-";
pub(super) const UPDATE_STAGE_DIR_RANDOM_BYTES: usize = 16;
pub(super) const MAX_STAGE_DIR_ATTEMPTS: usize = 16;

pub fn parse_version(raw: &str) -> Option<(u64, u64, u64)> {
    let trimmed = raw.trim().strip_prefix('v').unwrap_or(raw.trim());
    if trimmed.is_empty() || trimmed.contains('-') || trimmed.contains('+') {
        return None;
    }
    let mut parts = trimmed.split('.');
    let major = parts.next()?.parse().ok()?;
    let minor = parts.next()?.parse().ok()?;
    let patch = parts.next()?.parse().ok()?;
    if parts.next().is_some() {
        return None;
    }
    Some((major, minor, patch))
}

pub fn is_newer(current: &str, candidate: &str) -> bool {
    match (parse_version(current), parse_version(candidate)) {
        (Some(cur), Some(cand)) => cand > cur,
        _ => false,
    }
}

pub fn is_allowed_github_url(url: &str) -> bool {
    http::allowed_host_url(url)
}

pub fn parse_sha256sums(text: &str, asset_name: &str) -> Option<String> {
    for line in text.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let mut parts = trimmed.split_whitespace();
        let Some(hash) = parts.next() else {
            continue;
        };
        let Some(name) = parts.next() else {
            continue;
        };
        let clean_name = name.trim_start_matches('*');
        if (clean_name == asset_name || clean_name.ends_with(&format!("/{asset_name}")))
            && hash.len() == 64
            && hash.bytes().all(|b| b.is_ascii_hexdigit())
        {
            return Some(hash.to_ascii_lowercase());
        }
    }
    None
}

#[cfg(test)]
pub(super) use crate::update_manifest::verify_with_key as verify_manifest_with_key;

pub(super) fn sha256_hex(bytes: &[u8]) -> String {
    let mut hasher = Sha256::new();
    hasher.update(bytes);
    format!("{:x}", hasher.finalize())
}

pub fn verify_sha256(bytes: &[u8], expected_hex: &str) -> Result<()> {
    let actual = sha256_hex(bytes);
    ensure!(
        actual.eq_ignore_ascii_case(expected_hex),
        "SHA-256 checksum mismatch for downloaded release asset"
    );
    Ok(())
}

#[cfg(windows)]
fn fill_csprng(buf: &mut [u8]) -> Result<()> {
    const BCRYPT_USE_SYSTEM_PREFERRED_RNG: u32 = 0x0000_0002;
    #[link(name = "bcrypt")]
    unsafe extern "system" {
        fn BCryptGenRandom(
            h_algorithm: *mut std::ffi::c_void,
            pb_buffer: *mut u8,
            cb_buffer: u32,
            dw_flags: u32,
        ) -> i32;
    }
    let len = u32::try_from(buf.len()).context("CSPRNG buffer too large")?;
    let status = unsafe {
        BCryptGenRandom(
            std::ptr::null_mut(),
            buf.as_mut_ptr(),
            len,
            BCRYPT_USE_SYSTEM_PREFERRED_RNG,
        )
    };
    ensure!(
        status >= 0,
        "BCryptGenRandom failed with NTSTATUS 0x{status:08x}"
    );
    Ok(())
}

#[cfg(not(windows))]
fn fill_csprng(buf: &mut [u8]) -> Result<()> {
    use std::io::Read;
    let mut rng = fs::File::open("/dev/urandom").context("Failed to open /dev/urandom")?;
    rng.read_exact(buf)
        .context("Failed to read random bytes from /dev/urandom")?;
    Ok(())
}

pub(super) fn random_hex(num_bytes: usize) -> Result<String> {
    let mut bytes = vec![0u8; num_bytes];
    fill_csprng(&mut bytes)?;
    let mut hex = String::with_capacity(num_bytes * 2);
    for b in bytes {
        use std::fmt::Write as _;
        let _ = write!(&mut hex, "{b:02x}");
    }
    Ok(hex)
}

pub(super) fn generate_stage_dir_name() -> Result<String> {
    let hex = random_hex(UPDATE_STAGE_DIR_RANDOM_BYTES)?;
    Ok(format!("{UPDATE_STAGE_DIR_PREFIX}{hex}"))
}

pub(super) fn create_stage_dir_at(path: &Path) -> std::io::Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        let mut builder = fs::DirBuilder::new();
        builder.mode(0o700);
        builder.create(path)
    }
    #[cfg(not(unix))]
    {
        fs::create_dir(path)
    }
}

pub(super) fn create_exclusive_stage_dir_in(parent: &Path) -> Result<PathBuf> {
    for _ in 0..MAX_STAGE_DIR_ATTEMPTS {
        let candidate = parent.join(generate_stage_dir_name()?);
        match create_stage_dir_at(&candidate) {
            Ok(()) => return Ok(candidate),
            Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(err) => {
                return Err(err).with_context(|| {
                    format!(
                        "Failed to create exclusive update stage directory {}",
                        candidate.display()
                    )
                });
            }
        }
    }
    anyhow::bail!(
        "Failed to allocate a unique update stage directory in {} after {MAX_STAGE_DIR_ATTEMPTS} attempts",
        parent.display()
    );
}

pub(super) fn write_new_file(path: &Path, bytes: &[u8]) -> Result<()> {
    use std::io::Write;
    let mut opts = fs::OpenOptions::new();
    opts.write(true).create_new(true);
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        opts.share_mode(0);
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(0o600);
    }
    let mut file = opts
        .open(path)
        .with_context(|| format!("Failed to create new update file {}", path.display()))?;
    file.write_all(bytes)
        .with_context(|| format!("Failed to write update file {}", path.display()))?;
    file.flush()
        .with_context(|| format!("Failed to flush update file {}", path.display()))?;
    Ok(())
}

pub(super) fn open_read_locked_and_verify_sha256(
    path: &Path,
    expected_hex: &str,
) -> Result<fs::File> {
    let mut opts = fs::OpenOptions::new();
    opts.read(true);
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        use windows::Win32::Storage::FileSystem::FILE_SHARE_READ;
        opts.share_mode(FILE_SHARE_READ.0);
    }
    let mut file = opts.open(path).with_context(|| {
        format!(
            "Failed to lock update file {} for verification",
            path.display()
        )
    })?;
    let mut hasher = Sha256::new();
    std::io::copy(&mut file, &mut hasher).with_context(|| {
        format!(
            "Failed to read update file {} for SHA-256 verification",
            path.display()
        )
    })?;
    let actual = format!("{:x}", hasher.finalize());
    ensure!(
        actual.eq_ignore_ascii_case(expected_hex),
        "SHA-256 checksum mismatch for staged update file {} before launch",
        path.display()
    );
    Ok(file)
}

pub(super) struct StageDirGuard {
    path: Option<PathBuf>,
}

impl StageDirGuard {
    pub(super) fn new(path: PathBuf) -> Self {
        Self { path: Some(path) }
    }

    pub(super) fn path(&self) -> &Path {
        self.path
            .as_deref()
            .expect("StageDirGuard accessed after disarm")
    }

    #[cfg(any(windows, test))]
    pub(super) fn disarm(&mut self) {
        self.path = None;
    }
}

impl Drop for StageDirGuard {
    fn drop(&mut self) {
        if let Some(path) = self.path.take() {
            let _ = fs::remove_dir_all(path);
        }
    }
}

#[path = "http.rs"]
mod http;
pub(super) use http::{http_get, is_release_asset_url, is_release_page_url};
