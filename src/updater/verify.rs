use anyhow::{Context, Result, ensure};
use minisign_verify::{PublicKey, Signature};
use sha2::{Digest, Sha256};
#[cfg(target_os = "linux")]
use std::process::Command;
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
    let Some(rest) = url.strip_prefix("https://") else {
        return false;
    };
    let host = rest.split('/').next().unwrap_or("");
    matches!(
        host,
        "api.github.com"
            | "github.com"
            | "objects.githubusercontent.com"
            | "release-assets.githubusercontent.com"
    )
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

pub fn verify_manifest(manifest: &[u8], signature: &[u8]) -> Result<()> {
    verify_manifest_with_key(manifest, signature, super::RELEASE_SIGNING_PUBLIC_KEY)
}

pub(super) fn verify_manifest_with_key(
    manifest: &[u8],
    signature: &[u8],
    public_key_b64: &str,
) -> Result<()> {
    ensure!(
        !manifest.is_empty(),
        "Release manifest SHA256SUMS.txt is empty"
    );
    ensure!(
        !signature.is_empty(),
        "Release manifest signature SHA256SUMS.txt.minisig is empty"
    );
    let public_key = PublicKey::from_base64(public_key_b64)
        .map_err(|e| anyhow::anyhow!("Invalid embedded release signing public key: {e}"))?;
    let sig_text =
        std::str::from_utf8(signature).context("Invalid SHA256SUMS.txt.minisig UTF-8 encoding")?;
    let sig = Signature::decode(sig_text)
        .map_err(|e| anyhow::anyhow!("Invalid SHA256SUMS.txt.minisig signature format: {e}"))?;
    public_key
        .verify(manifest, &sig, false)
        .map_err(|e| anyhow::anyhow!("Release manifest signature verification failed: {e}"))?;
    Ok(())
}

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

pub(super) fn http_get<F>(url: &str, max_bytes: usize, progress: F) -> Result<Vec<u8>>
where
    F: Fn(u8),
{
    ensure!(is_allowed_github_url(url), "Disallowed GitHub URL");
    #[cfg(windows)]
    {
        winhttp_get(url, max_bytes, progress)
    }
    #[cfg(target_os = "linux")]
    {
        linux_http_get(url, max_bytes, progress)
    }
}

#[cfg(windows)]
fn winhttp_get<F>(url: &str, max_bytes: usize, progress: F) -> Result<Vec<u8>>
where
    F: Fn(u8),
{
    use std::ffi::c_void;
    use windows::{
        Win32::Networking::WinHttp::{
            WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY, WINHTTP_FLAG_SECURE, WINHTTP_QUERY_CONTENT_LENGTH,
            WINHTTP_QUERY_FLAG_NUMBER, WINHTTP_QUERY_STATUS_CODE, WinHttpCloseHandle,
            WinHttpConnect, WinHttpOpen, WinHttpOpenRequest, WinHttpQueryDataAvailable,
            WinHttpQueryHeaders, WinHttpReadData, WinHttpReceiveResponse, WinHttpSendRequest,
        },
        core::PCWSTR,
    };

    struct Handle(*mut c_void);
    impl Drop for Handle {
        fn drop(&mut self) {
            if !self.0.is_null() {
                unsafe {
                    let _ = WinHttpCloseHandle(self.0);
                }
            }
        }
    }

    let rest = url
        .strip_prefix("https://")
        .context("Only HTTPS URLs are supported")?;
    let (host_port, path_part) = match rest.find('/') {
        Some(idx) => (&rest[..idx], &rest[idx..]),
        None => (rest, "/"),
    };
    let (host, port) = match host_port.split_once(':') {
        Some((h, p)) => (h, p.parse::<u16>().context("Invalid HTTPS port")?),
        None => (host_port, 443),
    };
    let wide = |s: &str| -> Vec<u16> { s.encode_utf16().chain([0]).collect() };

    let agent_w = wide(USER_AGENT);
    let host_w = wide(host);
    let path_w = wide(path_part);
    let method_w = wide("GET");
    let headers_w =
        wide("Accept: application/vnd.github+json\r\nX-GitHub-Api-Version: 2022-11-28\r\n");

    unsafe {
        let session = WinHttpOpen(
            PCWSTR(agent_w.as_ptr()),
            WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY,
            None,
            None,
            0,
        );
        ensure!(!session.is_null(), "WinHttpOpen failed");
        let session = Handle(session);

        let connect = WinHttpConnect(session.0, PCWSTR(host_w.as_ptr()), port, 0);
        ensure!(!connect.is_null(), "WinHttpConnect failed");
        let connect = Handle(connect);

        let request = WinHttpOpenRequest(
            connect.0,
            PCWSTR(method_w.as_ptr()),
            PCWSTR(path_w.as_ptr()),
            None,
            None,
            std::ptr::null(),
            WINHTTP_FLAG_SECURE,
        );
        ensure!(!request.is_null(), "WinHttpOpenRequest failed");
        let request = Handle(request);

        WinHttpSendRequest(
            request.0,
            Some(&headers_w[..headers_w.len() - 1]),
            None,
            0,
            0,
            0,
        )?;
        WinHttpReceiveResponse(request.0, std::ptr::null_mut())?;

        let mut status: u32 = 0;
        let mut status_len = std::mem::size_of::<u32>() as u32;
        WinHttpQueryHeaders(
            request.0,
            WINHTTP_QUERY_STATUS_CODE | WINHTTP_QUERY_FLAG_NUMBER,
            None,
            Some((&mut status as *mut u32).cast()),
            &mut status_len,
            std::ptr::null_mut(),
        )?;
        ensure!(status == 200, "Unexpected HTTP status {status}");

        let mut content_length: u32 = 0;
        let mut cl_len = std::mem::size_of::<u32>() as u32;
        let total = if WinHttpQueryHeaders(
            request.0,
            WINHTTP_QUERY_CONTENT_LENGTH | WINHTTP_QUERY_FLAG_NUMBER,
            None,
            Some((&mut content_length as *mut u32).cast()),
            &mut cl_len,
            std::ptr::null_mut(),
        )
        .is_ok()
        {
            content_length as usize
        } else {
            0
        };
        ensure!(total <= max_bytes, "Download exceeds size limit");

        let mut data = Vec::with_capacity(total.min(1024 * 1024));
        loop {
            let mut avail: u32 = 0;
            WinHttpQueryDataAvailable(request.0, &mut avail)?;
            if avail == 0 {
                break;
            }
            let chunk_len = avail as usize;
            ensure!(
                data.len().saturating_add(chunk_len) <= max_bytes,
                "Download exceeds size limit"
            );
            let mut buf = vec![0u8; chunk_len];
            let mut read: u32 = 0;
            WinHttpReadData(request.0, buf.as_mut_ptr().cast(), avail, &mut read)?;
            if read == 0 {
                break;
            }
            data.extend_from_slice(&buf[..read as usize]);
            if total > 0 {
                let pct = ((data.len() as u64 * 99) / total as u64).min(99) as u8;
                progress(pct);
            }
        }
        Ok(data)
    }
}

#[cfg(target_os = "linux")]
fn linux_http_get<F>(url: &str, max_bytes: usize, progress: F) -> Result<Vec<u8>>
where
    F: Fn(u8),
{
    progress(5);
    let output = Command::new("curl")
        .args([
            "-fsSL",
            "--proto",
            "=https",
            "--max-time",
            "120",
            "-A",
            USER_AGENT,
            "-H",
            "Accept: application/vnd.github+json",
            url,
        ])
        .output();
    let bytes = match output {
        Ok(res) if res.status.success() => res.stdout,
        _ => {
            let wget = Command::new("wget")
                .args([
                    "-qO-",
                    "--https-only",
                    "--timeout=120",
                    "-U",
                    USER_AGENT,
                    url,
                ])
                .output()
                .context("Neither curl nor wget succeeded")?;
            ensure!(wget.status.success(), "Update download failed");
            wget.stdout
        }
    };
    ensure!(bytes.len() <= max_bytes, "Download exceeds size limit");
    progress(99);
    Ok(bytes)
}
