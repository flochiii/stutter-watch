//! GitHub Releases update checker, minisign manifest verifier, SHA-256 verifier, and platform-safe installer.
use crate::config::Updates;
use anyhow::{Context, Result, ensure};
use minisign_verify::{PublicKey, Signature};
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::{
    fs,
    path::{Path, PathBuf},
    process::{Command, Stdio},
    sync::{
        Arc,
        atomic::{AtomicU8, Ordering},
        mpsc::{self, Receiver},
    },
    time::{SystemTime, UNIX_EPOCH},
};

pub const RELEASES_API_URL: &str =
    "https://api.github.com/repos/flochiii/stutter-watch/releases/latest";
pub const RELEASES_PAGE_URL: &str = "https://github.com/flochiii/stutter-watch/releases/latest";
const USER_AGENT: &str = concat!("stutter-watch/", env!("CARGO_PKG_VERSION"));
const MAX_METADATA_BYTES: usize = 2 * 1024 * 1024;
const MAX_ASSET_BYTES: usize = 256 * 1024 * 1024;
const UPDATE_STAGE_DIR_PREFIX: &str = "stutter-watch-update-";
const UPDATE_STAGE_DIR_RANDOM_BYTES: usize = 16;
const MAX_STAGE_DIR_ATTEMPTS: usize = 16;

/// Production Minisign public key embedded in the binary to verify `SHA256SUMS.txt.minisig`
/// (Ed25519, key id `E6BC4360509367AF`). The private signing key is kept offline by the maintainer.
pub const RELEASE_SIGNING_PUBLIC_KEY: &str =
    "RWSvZ5NQYEO85tMh+CMU8dexpMQCiDxWm9Wcb2dSbNKzxU6GT6ovZ7h3";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum InstallKind {
    WindowsInstaller,
    WindowsPortable,
    LinuxAppImage,
    ManualOnly,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ReleaseInfo {
    pub version: String,
    pub tag: String,
    pub html_url: String,
    pub asset_name: Option<String>,
    pub asset_url: Option<String>,
    pub checksums_url: Option<String>,
    pub signature_url: Option<String>,
    pub install_kind: InstallKind,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum InstallOutcome {
    LaunchedInstaller,
    RelaunchedSelf,
    OpenBrowser(String),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum UpdatePhase {
    Idle,
    Checking,
    UpToDate,
    Available(ReleaseInfo),
    Downloading(ReleaseInfo),
    Installing(ReleaseInfo),
    Error(String),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum UpdateEvent {
    Checked(u64),
    InstallSucceeded(InstallOutcome),
    Changed,
}

type CheckRx = Receiver<(u64, std::result::Result<Option<ReleaseInfo>, String>)>;

pub struct UpdateController {
    pub phase: UpdatePhase,
    progress: Arc<AtomicU8>,
    check_rx: Option<CheckRx>,
    install_rx: Option<Receiver<std::result::Result<InstallOutcome, String>>>,
    auto_checked: bool,
    ignore_dismissed: bool,
}

impl Default for UpdateController {
    fn default() -> Self {
        Self {
            phase: UpdatePhase::Idle,
            progress: Arc::new(AtomicU8::new(0)),
            check_rx: None,
            install_rx: None,
            auto_checked: false,
            ignore_dismissed: false,
        }
    }
}

impl UpdateController {
    pub fn maybe_auto_check(&mut self, cfg: &Updates) {
        if self.auto_checked {
            return;
        }
        self.auto_checked = true;
        if should_auto_check(cfg, now_epoch_s()) {
            self.start_check(false);
        }
    }

    pub fn check_now(&mut self) {
        self.start_check(true);
    }

    fn start_check(&mut self, ignore_dismissed: bool) {
        if self.check_rx.is_some() || self.install_rx.is_some() {
            return;
        }
        self.ignore_dismissed = ignore_dismissed;
        self.phase = UpdatePhase::Checking;
        let (tx, rx) = mpsc::channel();
        self.check_rx = Some(rx);
        std::thread::spawn(move || {
            let now = now_epoch_s();
            let result = check_latest(env!("CARGO_PKG_VERSION")).map_err(|e| format!("{e:#}"));
            let _ = tx.send((now, result));
        });
    }

    pub fn start_install(&mut self, config_path: PathBuf) {
        if self.install_rx.is_some() {
            return;
        }
        let info = match &self.phase {
            UpdatePhase::Available(info) => info.clone(),
            _ => return,
        };
        self.progress.store(0, Ordering::Relaxed);
        self.phase = UpdatePhase::Downloading(info.clone());
        let progress = Arc::clone(&self.progress);
        let (tx, rx) = mpsc::channel();
        self.install_rx = Some(rx);
        std::thread::spawn(move || {
            let result = download_and_install(&info, &config_path, move |pct| {
                progress.store(pct, Ordering::Relaxed);
            })
            .map_err(|e| format!("{e:#}"));
            let _ = tx.send(result);
        });
    }

    pub fn dismiss(&mut self) -> Option<String> {
        match &self.phase {
            UpdatePhase::Available(info) => {
                let version = info.version.clone();
                self.phase = UpdatePhase::Idle;
                Some(version)
            }
            UpdatePhase::Error(_) => {
                self.phase = UpdatePhase::Idle;
                None
            }
            _ => None,
        }
    }

    pub fn progress_pct(&self) -> u8 {
        self.progress.load(Ordering::Relaxed)
    }

    pub fn is_busy(&self) -> bool {
        self.check_rx.is_some() || self.install_rx.is_some()
    }

    pub fn banner_visible(&self) -> bool {
        matches!(
            self.phase,
            UpdatePhase::Available(_)
                | UpdatePhase::Downloading(_)
                | UpdatePhase::Installing(_)
                | UpdatePhase::Error(_)
        )
    }

    pub fn poll(&mut self, dismissed_version: &str) -> Option<UpdateEvent> {
        if let Some(rx) = &self.check_rx
            && let Ok((checked_at, res)) = rx.try_recv()
        {
            self.check_rx = None;
            match res {
                Ok(Some(info)) => {
                    if !self.ignore_dismissed && info.version == dismissed_version {
                        self.phase = UpdatePhase::UpToDate;
                    } else {
                        self.phase = UpdatePhase::Available(info);
                    }
                    return Some(UpdateEvent::Checked(checked_at));
                }
                Ok(None) => {
                    self.phase = UpdatePhase::UpToDate;
                    return Some(UpdateEvent::Checked(checked_at));
                }
                Err(err) => {
                    self.phase = if self.ignore_dismissed {
                        UpdatePhase::Error(err)
                    } else {
                        UpdatePhase::Idle
                    };
                    return Some(UpdateEvent::Changed);
                }
            }
        }
        if let Some(rx) = &self.install_rx {
            if let UpdatePhase::Downloading(info) = &self.phase
                && self.progress.load(Ordering::Relaxed) >= 100
            {
                self.phase = UpdatePhase::Installing(info.clone());
                return Some(UpdateEvent::Changed);
            }
            if let Ok(res) = rx.try_recv() {
                self.install_rx = None;
                match res {
                    Ok(outcome) => {
                        self.phase = UpdatePhase::Idle;
                        return Some(UpdateEvent::InstallSucceeded(outcome));
                    }
                    Err(err) => {
                        self.phase = UpdatePhase::Error(err);
                        return Some(UpdateEvent::Changed);
                    }
                }
            }
        }
        None
    }
}

pub fn now_epoch_s() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}

pub fn should_auto_check(cfg: &Updates, now_s: u64) -> bool {
    if !cfg.auto_check {
        return false;
    }
    let interval = cfg.check_interval_hours.max(1).saturating_mul(3600);
    now_s.saturating_sub(cfg.last_checked_epoch_s) >= interval
}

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
    verify_manifest_with_key(manifest, signature, RELEASE_SIGNING_PUBLIC_KEY)
}

fn verify_manifest_with_key(manifest: &[u8], signature: &[u8], public_key_b64: &str) -> Result<()> {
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

fn sha256_hex(bytes: &[u8]) -> String {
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

fn random_hex(num_bytes: usize) -> Result<String> {
    let mut bytes = vec![0u8; num_bytes];
    fill_csprng(&mut bytes)?;
    let mut hex = String::with_capacity(num_bytes * 2);
    for b in bytes {
        use std::fmt::Write as _;
        let _ = write!(&mut hex, "{b:02x}");
    }
    Ok(hex)
}

fn generate_stage_dir_name() -> Result<String> {
    let hex = random_hex(UPDATE_STAGE_DIR_RANDOM_BYTES)?;
    Ok(format!("{UPDATE_STAGE_DIR_PREFIX}{hex}"))
}

fn create_stage_dir_at(path: &Path) -> std::io::Result<()> {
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

fn create_exclusive_stage_dir_in(parent: &Path) -> Result<PathBuf> {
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

fn write_new_file(path: &Path, bytes: &[u8]) -> Result<()> {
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

fn open_read_locked_and_verify_sha256(path: &Path, expected_hex: &str) -> Result<fs::File> {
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

pub fn detect_install_kind() -> InstallKind {
    #[cfg(windows)]
    {
        if let Ok(exe) = std::env::current_exe()
            && let Some(dir) = exe.parent()
            && dir.join("unins000.exe").is_file()
        {
            return InstallKind::WindowsInstaller;
        }
        InstallKind::WindowsPortable
    }
    #[cfg(target_os = "linux")]
    {
        if std::env::var_os("APPIMAGE").is_some() {
            InstallKind::LinuxAppImage
        } else {
            InstallKind::ManualOnly
        }
    }
}

fn target_arch_label() -> &'static str {
    match std::env::consts::ARCH {
        "aarch64" => "arm64",
        _ => "x64",
    }
}

fn expected_asset_name(version: &str, kind: InstallKind) -> Option<String> {
    let arch = target_arch_label();
    match kind {
        InstallKind::WindowsInstaller => {
            Some(format!("stutter-watch-{version}-windows-{arch}-setup.exe"))
        }
        InstallKind::WindowsPortable => Some(format!("stutter-watch-{version}-windows-{arch}.zip")),
        InstallKind::LinuxAppImage => {
            Some(format!("stutter-watch-{version}-linux-{arch}.AppImage"))
        }
        InstallKind::ManualOnly => None,
    }
}

pub fn release_from_json(current_version: &str, body: &[u8]) -> Result<Option<ReleaseInfo>> {
    let doc: Value = serde_json::from_slice(body).context("Invalid GitHub release JSON")?;
    if doc["draft"].as_bool() == Some(true) || doc["prerelease"].as_bool() == Some(true) {
        return Ok(None);
    }
    let tag = doc["tag_name"]
        .as_str()
        .context("Release tag_name missing")?
        .trim()
        .to_owned();
    let Some(parsed) = parse_version(&tag) else {
        return Ok(None);
    };
    if !is_newer(current_version, &tag) {
        return Ok(None);
    }
    let version = format!("{}.{}.{}", parsed.0, parsed.1, parsed.2);
    let html_url = doc["html_url"]
        .as_str()
        .filter(|u| is_allowed_github_url(u))
        .unwrap_or(RELEASES_PAGE_URL)
        .to_owned();
    let kind = detect_install_kind();
    let wanted = expected_asset_name(&version, kind);
    let assets = doc["assets"].as_array().map(Vec::as_slice).unwrap_or(&[]);
    let mut asset_url = None;
    let mut checksums_url = None;
    let mut signature_url = None;
    for asset in assets {
        let Some(name) = asset["name"].as_str() else {
            continue;
        };
        let Some(url) = asset["browser_download_url"]
            .as_str()
            .filter(|u| is_allowed_github_url(u))
        else {
            continue;
        };
        if wanted.as_deref() == Some(name) {
            asset_url = Some(url.to_owned());
        } else if name == "SHA256SUMS.txt" {
            checksums_url = Some(url.to_owned());
        } else if name == "SHA256SUMS.txt.minisig" {
            signature_url = Some(url.to_owned());
        }
    }
    Ok(Some(ReleaseInfo {
        version,
        tag,
        html_url,
        asset_name: wanted,
        asset_url,
        checksums_url,
        signature_url,
        install_kind: kind,
    }))
}

pub fn check_latest(current_version: &str) -> Result<Option<ReleaseInfo>> {
    let body = http_get(RELEASES_API_URL, MAX_METADATA_BYTES, |_| {})?;
    release_from_json(current_version, &body)
}

pub fn open_url(url: &str) -> Result<()> {
    ensure!(is_allowed_github_url(url), "Disallowed update URL");
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        Command::new("rundll32.exe")
            .args(["url.dll,FileProtocolHandler", url])
            .creation_flags(0x08000000)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()?;
    }
    #[cfg(target_os = "linux")]
    {
        Command::new("xdg-open")
            .arg(url)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()?;
    }
    Ok(())
}

pub fn download_and_install<F>(
    info: &ReleaseInfo,
    config_path: &Path,
    progress: F,
) -> Result<InstallOutcome>
where
    F: Fn(u8),
{
    download_and_install_with(info, config_path, progress, |url, max_bytes, cb| {
        http_get(url, max_bytes, cb)
    })
}

fn download_and_install_with<F, G>(
    info: &ReleaseInfo,
    config_path: &Path,
    progress: F,
    mut fetch: G,
) -> Result<InstallOutcome>
where
    F: Fn(u8),
    G: FnMut(&str, usize, &dyn Fn(u8)) -> Result<Vec<u8>>,
{
    if info.install_kind == InstallKind::ManualOnly {
        open_url(&info.html_url)?;
        return Ok(InstallOutcome::OpenBrowser(info.html_url.clone()));
    }
    let (Some(asset_name), Some(asset_url), Some(sums_url)) =
        (&info.asset_name, &info.asset_url, &info.checksums_url)
    else {
        open_url(&info.html_url)?;
        return Ok(InstallOutcome::OpenBrowser(info.html_url.clone()));
    };
    let sig_url = info
        .signature_url
        .as_deref()
        .context("Update rejected: release is missing SHA256SUMS.txt.minisig signature")?;
    progress(1);
    let sums_bytes = fetch(sums_url, MAX_METADATA_BYTES, &|_| {})?;
    let sig_bytes = fetch(sig_url, MAX_METADATA_BYTES, &|_| {})?;
    verify_manifest(&sums_bytes, &sig_bytes)?;

    let sums_text = String::from_utf8(sums_bytes).context("Invalid SHA256SUMS.txt encoding")?;
    let expected_hash = parse_sha256sums(&sums_text, asset_name)
        .with_context(|| format!("Missing checksum for {asset_name}"))?;

    let asset_bytes = fetch(asset_url, MAX_ASSET_BYTES, &|pct| progress(pct.max(2)))?;
    verify_sha256(&asset_bytes, &expected_hash)?;
    progress(100);

    #[cfg_attr(not(windows), allow(unused_mut))]
    let mut stage_guard = StageDirGuard::new(create_exclusive_stage_dir_in(&std::env::temp_dir())?);
    let asset_path = stage_guard.path().join(asset_name);
    write_new_file(&asset_path, &asset_bytes)?;
    let _locked_asset = open_read_locked_and_verify_sha256(&asset_path, &expected_hash)?;

    match info.install_kind {
        InstallKind::WindowsInstaller => {
            #[cfg(windows)]
            {
                let exe = std::env::current_exe()?;
                let dir = exe.parent().context("Missing executable parent")?;
                let dir_arg = format!("/DIR={}", dir.display());
                use std::os::windows::process::CommandExt;
                Command::new(&asset_path)
                    .args([
                        "/VERYSILENT",
                        "/SUPPRESSMSGBOXES",
                        "/NORESTART",
                        "/CURRENTUSER",
                        &dir_arg,
                    ])
                    .creation_flags(0x08000000)
                    .stdin(Stdio::null())
                    .stdout(Stdio::null())
                    .stderr(Stdio::null())
                    .spawn()?;
                let _ = fs::write(config_path.with_file_name(".reopen-panel"), b"1");
                stage_guard.disarm();
                Ok(InstallOutcome::LaunchedInstaller)
            }
            #[cfg(not(windows))]
            unreachable!()
        }
        InstallKind::WindowsPortable => {
            #[cfg(windows)]
            {
                install_windows_portable(
                    &asset_path,
                    stage_guard.path(),
                    config_path,
                    &info.version,
                )?;
                let _ = fs::write(config_path.with_file_name(".reopen-panel"), b"1");
                stage_guard.disarm();
                Ok(InstallOutcome::RelaunchedSelf)
            }
            #[cfg(not(windows))]
            {
                let _ = (config_path, &asset_path);
                unreachable!()
            }
        }
        InstallKind::LinuxAppImage => {
            #[cfg(target_os = "linux")]
            {
                install_linux_appimage(&asset_path, &expected_hash, config_path)?;
                Ok(InstallOutcome::RelaunchedSelf)
            }
            #[cfg(not(target_os = "linux"))]
            {
                let _ = (config_path, &asset_path, &expected_hash);
                unreachable!()
            }
        }
        InstallKind::ManualOnly => Ok(InstallOutcome::OpenBrowser(info.html_url.clone())),
    }
}

struct StageDirGuard {
    path: Option<PathBuf>,
}

impl StageDirGuard {
    fn new(path: PathBuf) -> Self {
        Self { path: Some(path) }
    }

    fn path(&self) -> &Path {
        self.path
            .as_deref()
            .expect("StageDirGuard accessed after disarm")
    }

    #[cfg(any(windows, test))]
    fn disarm(&mut self) {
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

#[cfg(any(windows, test))]
const UPDATE_RECEIPT_FILE: &str = ".stutter-watch-update.json";
#[cfg(any(windows, test))]
const UPDATE_RECEIPT_TEMP_PREFIX: &str = ".stutter-watch-update.json.tmp-";
#[cfg(any(windows, test))]
const UPDATE_RECEIPT_SCHEMA_VERSION: u32 = 1;

#[cfg(any(windows, test))]
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
enum ReceiptPhase {
    Staging,
    Replacing,
    Done,
}

#[cfg(any(windows, test))]
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
struct UpdateReceiptEntry {
    dest: String,
    backup: Option<String>,
}

#[cfg(any(windows, test))]
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
struct UpdateReceipt {
    schema_version: u32,
    from_version: String,
    to_version: String,
    started_ms: u64,
    phase: ReceiptPhase,
    entries: Vec<UpdateReceiptEntry>,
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
fn relative_receipt_path(base_dir: &Path, path: &Path) -> Result<String> {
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
fn resolve_receipt_relative_path(base_dir: &Path, rel: &str) -> Result<PathBuf> {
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
fn write_update_receipt(target_dir: &Path, receipt: &UpdateReceipt) -> Result<()> {
    write_update_receipt_with(target_dir, receipt, |_| Ok(()))
}

#[cfg(any(windows, test))]
fn write_update_receipt_with<F>(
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
fn recover_pending_update_in_dir(exe_dir: &Path) -> UpdateRecoveryReport {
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

#[cfg(windows)]
fn install_windows_portable(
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
struct StagedReplacement {
    tmp_path: PathBuf,
    dest_path: PathBuf,
    backup_path: Option<PathBuf>,
    is_current_exe: bool,
}

#[cfg(windows)]
#[derive(Debug)]
struct AppliedReplacement {
    dest_path: PathBuf,
    backup_path: Option<PathBuf>,
    is_current_exe: bool,
}

#[cfg(windows)]
#[derive(Debug)]
struct PortablePayloadApplied {
    old_exe: Option<PathBuf>,
    applied: Vec<AppliedReplacement>,
}

#[cfg(windows)]
impl PortablePayloadApplied {
    fn rollback(&self) -> Vec<String> {
        rollback_applied_replacements(&self.applied)
    }

    fn cleanup_non_exe_backups(&self) {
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
fn allocate_backup_path(dest_dir: &Path, is_current_exe: bool) -> Result<PathBuf> {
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
fn cleanup_staged_and_dirs(staged: &[StagedReplacement], created_dirs: &[PathBuf]) {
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
fn collect_and_stage_portable_payload(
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
fn copy_portable_payload(
    src_dir: &Path,
    dest_dir: &Path,
    current_exe: &Path,
) -> Result<PortablePayloadApplied> {
    copy_portable_payload_with(src_dir, dest_dir, current_exe, |_, _| Ok(()))
}

#[cfg(all(windows, test))]
fn copy_portable_payload_with<F>(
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
const MAX_WINDOWS_COMMAND_LINE_UTF16: usize = 32_000;

#[cfg(any(windows, test))]
struct PowerShellRelaunchSpec {
    #[cfg(test)]
    script: String,
    args: [String; 6],
    envs: Vec<(&'static str, std::ffi::OsString)>,
}

#[cfg(any(windows, test))]
fn windows_command_line_utf16_len(program: &str, args: &[String]) -> usize {
    let mut len = program.encode_utf16().count();
    for arg in args {
        len += 1 + arg.encode_utf16().count();
    }
    len + 1
}

#[cfg(any(windows, test))]
fn validate_windows_command_line_length(program: &str, args: &[String]) -> Result<usize> {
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
fn build_windows_relaunch_spec(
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
fn stage_verified_appimage(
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
fn install_linux_appimage(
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

fn http_get<F>(url: &str, max_bytes: usize, progress: F) -> Result<Vec<u8>>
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn compares_semver_tags_and_ignores_prereleases() {
        assert_eq!(parse_version("v0.5.0"), Some((0, 5, 0)));
        assert_eq!(parse_version("0.10.2"), Some((0, 10, 2)));
        assert_eq!(parse_version("v0.5.1-rc.1"), None);
        assert!(is_newer("0.5.0", "v0.5.1"));
        assert!(is_newer("0.5.0", "v0.10.0"));
        assert!(!is_newer("0.5.0", "v0.5.0"));
        assert!(!is_newer("0.5.1", "v0.5.0"));
    }

    #[test]
    fn enforces_cooldown_and_auto_check_flag() {
        let mut cfg = Updates::default();
        assert!(should_auto_check(&cfg, 100_000));
        cfg.last_checked_epoch_s = 100_000;
        assert!(!should_auto_check(&cfg, 100_000 + 3600));
        assert!(should_auto_check(&cfg, 100_000 + 12 * 3600));
        cfg.auto_check = false;
        assert!(!should_auto_check(&cfg, 100_000 + 24 * 3600));
    }

    #[test]
    fn parses_release_json_and_verifies_sha256() {
        let kind = detect_install_kind();
        let asset_name = expected_asset_name("0.5.1", kind)
            .unwrap_or_else(|| "stutter-watch-0.5.1-windows-x64.zip".into());
        let body = serde_json::json!({
            "tag_name": "v0.5.1",
            "draft": false,
            "prerelease": false,
            "html_url": "https://github.com/flochiii/stutter-watch/releases/tag/v0.5.1",
            "assets": [
                {
                    "name": asset_name,
                    "browser_download_url": format!("https://github.com/flochiii/stutter-watch/releases/download/v0.5.1/{asset_name}")
                },
                {
                    "name": "SHA256SUMS.txt",
                    "browser_download_url": "https://github.com/flochiii/stutter-watch/releases/download/v0.5.1/SHA256SUMS.txt"
                }
            ]
        });
        let info = release_from_json("0.5.0", body.to_string().as_bytes())
            .unwrap()
            .expect("expected newer release");
        assert_eq!(info.version, "0.5.1");
        assert!(info.checksums_url.is_some());

        let payload = b"synthetic installer payload";
        let digest = format!("{:x}", Sha256::digest(payload));
        let sums = format!("{digest}  {asset_name}\n");
        let parsed = parse_sha256sums(&sums, &asset_name).unwrap();
        assert!(verify_sha256(payload, &parsed).is_ok());
        assert!(verify_sha256(b"tampered", &parsed).is_err());
    }

    #[test]
    fn rejects_disallowed_update_hosts() {
        assert!(is_allowed_github_url(
            "https://api.github.com/repos/flochiii/stutter-watch/releases/latest"
        ));
        assert!(is_allowed_github_url(
            "https://objects.githubusercontent.com/abc"
        ));
        assert!(!is_allowed_github_url(
            "http://github.com/flochiii/stutter-watch"
        ));
        assert!(!is_allowed_github_url("https://evil.example.com/setup.exe"));
    }

    const FIXTURE_PUBLIC_KEY: &str = "RWQrIOEcucfGV7Ho9BpFFuY1bt0DvTo438nUM93u92YQUT+IMprRfiyo";
    const FIXTURE_MANIFEST: &[u8] = b"e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855  stutter-watch-0.7.0-windows-x64-setup.exe\n";
    const FIXTURE_SIGNATURE: &[u8] = b"\
untrusted comment: signature from rsign secret key\n\
RUQrIOEcucfGVyiPpG2IqxJ+qTxDzw2M7WDEwZGO/pSOAUm459OnPKw2PwDSh0K3B6+FkvrBFIQATvf93UXFipk+UaLePDWa9QA=\n\
trusted comment: SHA256SUMS.txt\n\
UALK+Dnl/6y8jBH0VRxhtz9QsaUVKt19jOpxmGLAwsTZJK16doctmje7ZefQKfJFr7Ib9M+HLWCHn3jU+NihAQ==\n";
    const FIXTURE_OTHER_KEY_SIGNATURE: &[u8] = b"\
untrusted comment: signature from rsign secret key\n\
RUS9xRcrw35PfbuT37RifWJ/6pOymPyN0uQmxMs6knMTEv+ZwUKyE+aUj+TC4+z52SXN4IZWP8Z6mqaPHFoV0gZPURg1aLGTPAI=\n\
trusted comment: SHA256SUMS.txt\n\
fyU+kHh4e/o2SdXkk2GBkdPlNpl9X02+WF8Ut1/YNJHznvfaMcVR2YTgYB23D8T6mT/7bp7sPy0bj/l3FsJVAQ==\n";

    #[test]
    fn verifies_valid_manifest_signature() {
        assert!(
            verify_manifest_with_key(FIXTURE_MANIFEST, FIXTURE_SIGNATURE, FIXTURE_PUBLIC_KEY)
                .is_ok()
        );
    }

    #[test]
    fn rejects_modified_manifest_byte() {
        let mut tampered = FIXTURE_MANIFEST.to_vec();
        tampered[0] ^= 0x01;
        assert!(
            verify_manifest_with_key(&tampered, FIXTURE_SIGNATURE, FIXTURE_PUBLIC_KEY).is_err()
        );
    }

    #[test]
    fn rejects_signature_from_other_key() {
        assert!(
            verify_manifest_with_key(
                FIXTURE_MANIFEST,
                FIXTURE_OTHER_KEY_SIGNATURE,
                FIXTURE_PUBLIC_KEY,
            )
            .is_err()
        );
        assert!(verify_manifest(FIXTURE_MANIFEST, FIXTURE_OTHER_KEY_SIGNATURE).is_err());
    }

    #[test]
    fn rejects_missing_or_truncated_signature() {
        assert!(verify_manifest_with_key(FIXTURE_MANIFEST, b"", FIXTURE_PUBLIC_KEY).is_err());
        assert!(verify_manifest(FIXTURE_MANIFEST, b"").is_err());

        let truncated = &FIXTURE_SIGNATURE[..FIXTURE_SIGNATURE.len() / 2];
        assert!(verify_manifest_with_key(FIXTURE_MANIFEST, truncated, FIXTURE_PUBLIC_KEY).is_err());
        assert!(verify_manifest(FIXTURE_MANIFEST, truncated).is_err());
    }

    #[test]
    fn rejects_empty_manifest() {
        assert!(verify_manifest_with_key(b"", FIXTURE_SIGNATURE, FIXTURE_PUBLIC_KEY).is_err());
        assert!(verify_manifest(b"", FIXTURE_SIGNATURE).is_err());
    }

    #[test]
    fn rejects_release_without_minisig_and_skips_asset_download() {
        let asset_name = "stutter-watch-0.7.0-windows-x64.zip";
        let asset_url = format!(
            "https://github.com/flochiii/stutter-watch/releases/download/v0.7.0/{asset_name}"
        );
        let sums_url =
            "https://github.com/flochiii/stutter-watch/releases/download/v0.7.0/SHA256SUMS.txt";
        let body = serde_json::json!({
            "tag_name": "v0.7.0",
            "draft": false,
            "prerelease": false,
            "html_url": "https://github.com/flochiii/stutter-watch/releases/tag/v0.7.0",
            "assets": [
                {
                    "name": asset_name,
                    "browser_download_url": asset_url
                },
                {
                    "name": "SHA256SUMS.txt",
                    "browser_download_url": sums_url
                }
            ]
        });
        let mut info = release_from_json("0.6.21", body.to_string().as_bytes())
            .unwrap()
            .expect("expected newer release");
        assert!(info.checksums_url.is_some());
        assert!(info.signature_url.is_none());

        info.install_kind = InstallKind::WindowsPortable;
        info.asset_name = Some(asset_name.to_owned());
        info.asset_url = Some(asset_url.clone());

        let mut requested_urls = Vec::new();
        let err = download_and_install_with(
            &info,
            Path::new("config.toml"),
            |_| {},
            |url, _, _| {
                requested_urls.push(url.to_owned());
                Ok(FIXTURE_MANIFEST.to_vec())
            },
        )
        .unwrap_err();
        assert!(
            err.to_string().contains("SHA256SUMS.txt.minisig"),
            "unexpected error: {err:#}"
        );
        assert!(
            !requested_urls.contains(&asset_url),
            "asset must not be downloaded when signature is missing"
        );
        assert!(requested_urls.is_empty());
    }

    #[test]
    fn rejects_release_with_invalid_minisig_and_skips_asset_download() {
        let asset_name = "stutter-watch-0.7.0-windows-x64.zip";
        let asset_url = format!(
            "https://github.com/flochiii/stutter-watch/releases/download/v0.7.0/{asset_name}"
        );
        let sums_url =
            "https://github.com/flochiii/stutter-watch/releases/download/v0.7.0/SHA256SUMS.txt";
        let sig_url = "https://github.com/flochiii/stutter-watch/releases/download/v0.7.0/SHA256SUMS.txt.minisig";
        let body = serde_json::json!({
            "tag_name": "v0.7.0",
            "draft": false,
            "prerelease": false,
            "html_url": "https://github.com/flochiii/stutter-watch/releases/tag/v0.7.0",
            "assets": [
                {
                    "name": asset_name,
                    "browser_download_url": asset_url
                },
                {
                    "name": "SHA256SUMS.txt",
                    "browser_download_url": sums_url
                },
                {
                    "name": "SHA256SUMS.txt.minisig",
                    "browser_download_url": sig_url
                }
            ]
        });
        let mut info = release_from_json("0.6.21", body.to_string().as_bytes())
            .unwrap()
            .expect("expected newer release");
        assert_eq!(info.signature_url.as_deref(), Some(sig_url));

        info.install_kind = InstallKind::WindowsPortable;
        info.asset_name = Some(asset_name.to_owned());
        info.asset_url = Some(asset_url.clone());

        let mut requested_urls = Vec::new();
        let err = download_and_install_with(
            &info,
            Path::new("config.toml"),
            |_| {},
            |url, _, _| {
                requested_urls.push(url.to_owned());
                if url == sums_url {
                    Ok(FIXTURE_MANIFEST.to_vec())
                } else if url == sig_url {
                    Ok(FIXTURE_OTHER_KEY_SIGNATURE.to_vec())
                } else {
                    panic!("unexpected download of {url}");
                }
            },
        )
        .unwrap_err();
        assert!(
            err.to_string().contains("signature verification failed"),
            "unexpected error: {err:#}"
        );
        assert_eq!(
            requested_urls,
            vec![sums_url.to_owned(), sig_url.to_owned()]
        );
    }

    #[test]
    fn stage_dir_name_uses_16_random_bytes_and_is_unique() {
        let first = generate_stage_dir_name().expect("first random stage dir name");
        let second = generate_stage_dir_name().expect("second random stage dir name");
        let expected_len = UPDATE_STAGE_DIR_PREFIX.len() + UPDATE_STAGE_DIR_RANDOM_BYTES * 2;
        assert_eq!(first.len(), expected_len);
        assert_eq!(second.len(), expected_len);
        assert!(first.starts_with(UPDATE_STAGE_DIR_PREFIX));
        assert!(second.starts_with(UPDATE_STAGE_DIR_PREFIX));
        assert!(
            first[UPDATE_STAGE_DIR_PREFIX.len()..]
                .bytes()
                .all(|b| b.is_ascii_hexdigit())
        );
        assert!(
            second[UPDATE_STAGE_DIR_PREFIX.len()..]
                .bytes()
                .all(|b| b.is_ascii_hexdigit())
        );
        assert_ne!(first, second);
    }

    #[test]
    fn exclusive_stage_dir_creation_rejects_existing_directory() {
        let temp = tempfile::tempdir().expect("create tempdir");
        let existing = temp.path().join("stutter-watch-update-existing");
        create_stage_dir_at(&existing).expect("initial create_dir succeeds");
        let err = create_stage_dir_at(&existing).expect_err("duplicate create_dir must fail");
        assert_eq!(err.kind(), std::io::ErrorKind::AlreadyExists);

        let unique = create_exclusive_stage_dir_in(temp.path()).expect("exclusive dir succeeds");
        assert!(unique.is_dir());
        assert_ne!(unique, existing);
    }

    #[test]
    fn write_new_file_rejects_existing_file_without_overwriting() {
        let temp = tempfile::tempdir().expect("create tempdir");
        let file_path = temp.path().join("payload.bin");
        write_new_file(&file_path, b"original").expect("initial write_new_file succeeds");

        let err = write_new_file(&file_path, b"tampered").expect_err("overwrite must fail");
        assert!(
            err.chain().any(|cause| cause
                .downcast_ref::<std::io::Error>()
                .is_some_and(|io| io.kind() == std::io::ErrorKind::AlreadyExists)),
            "expected AlreadyExists error, got: {err:#}"
        );
        assert_eq!(fs::read(&file_path).unwrap(), b"original");
    }

    #[test]
    fn open_read_locked_and_verify_sha256_detects_mismatch_and_accepts_valid() {
        let temp = tempfile::tempdir().expect("create tempdir");
        let file_path = temp.path().join("staged.bin");
        let payload = b"verified-installer-bytes";
        write_new_file(&file_path, payload).expect("write staged file");

        let valid_hash = sha256_hex(payload);
        let locked =
            open_read_locked_and_verify_sha256(&file_path, &valid_hash).expect("valid hash");
        drop(locked);

        let wrong_hash = sha256_hex(b"tampered-bytes");
        let err =
            open_read_locked_and_verify_sha256(&file_path, &wrong_hash).expect_err("wrong hash");
        assert!(
            err.to_string().contains("SHA-256 checksum mismatch"),
            "unexpected error: {err:#}"
        );
    }

    fn decode_base64_for_test(input: &str) -> Vec<u8> {
        let mut out = Vec::new();
        let bytes = input.as_bytes();
        assert_eq!(bytes.len() % 4, 0, "base64 length must be multiple of 4");
        let val = |b: u8| -> u8 {
            match b {
                b'A'..=b'Z' => b - b'A',
                b'a'..=b'z' => b - b'a' + 26,
                b'0'..=b'9' => b - b'0' + 52,
                b'+' => 62,
                b'/' => 63,
                _ => panic!("unexpected base64 char: {b:?}"),
            }
        };
        for chunk in bytes.chunks_exact(4) {
            let b0 = val(chunk[0]) as u32;
            let b1 = val(chunk[1]) as u32;
            let b2 = if chunk[2] == b'=' {
                0
            } else {
                val(chunk[2]) as u32
            };
            let b3 = if chunk[3] == b'=' {
                0
            } else {
                val(chunk[3]) as u32
            };
            let triple = (b0 << 18) | (b1 << 12) | (b2 << 6) | b3;
            out.push(((triple >> 16) & 0xff) as u8);
            if chunk[2] != b'=' {
                out.push(((triple >> 8) & 0xff) as u8);
            }
            if chunk[3] != b'=' {
                out.push((triple & 0xff) as u8);
            }
        }
        out
    }

    #[test]
    fn powershell_relaunch_args_use_encoded_command_without_temp_script_and_roundtrip() {
        let exe = Path::new(r"C:\Program Files\O'Brien\stutter-watch.exe");
        let cfg = Path::new(r"C:\Users\test\AppData\Roaming\stutter-watch\config.toml");
        let stage = Path::new(r"C:\Users\test\AppData\Local\Temp\stutter-watch-update-0123");
        let old = Path::new(r"C:\Program Files\O'Brien\.stutter-watch-old-abcd.exe");

        let spec = build_windows_relaunch_spec(4242, exe, cfg, stage, Some(old))
            .expect("valid relaunch spec");

        assert!(!spec.args.iter().any(|a| a == "-File" || a.contains(".ps1")));
        assert_eq!(spec.args[4], "-EncodedCommand");
        assert!(
            windows_command_line_utf16_len("powershell.exe", &spec.args)
                <= MAX_WINDOWS_COMMAND_LINE_UTF16
        );

        let raw_utf16 = decode_base64_for_test(&spec.args[5]);
        assert_eq!(raw_utf16.len() % 2, 0);
        let units: Vec<u16> = raw_utf16
            .chunks_exact(2)
            .map(|pair| u16::from_le_bytes([pair[0], pair[1]]))
            .collect();
        let decoded = String::from_utf16(&units).expect("valid UTF-16LE");
        assert_eq!(decoded, spec.script);
        assert!(!decoded.contains("O'Brien"));
        assert!(!decoded.contains("config.toml"));
        assert!(decoded.contains("$env:STUTTER_WATCH_EXE"));
        assert!(decoded.contains("$env:STUTTER_WATCH_CONFIG"));
        assert!(decoded.contains("$env:STUTTER_WATCH_STAGE_DIR"));
        assert!(decoded.contains("$env:STUTTER_WATCH_OLD_EXE"));
        assert!(!decoded.contains("Copy-Item"));
        assert_eq!(
            spec.envs,
            vec![
                ("STUTTER_WATCH_EXE", exe.as_os_str().to_os_string()),
                ("STUTTER_WATCH_CONFIG", cfg.as_os_str().to_os_string()),
                ("STUTTER_WATCH_STAGE_DIR", stage.as_os_str().to_os_string()),
                ("STUTTER_WATCH_OLD_EXE", old.as_os_str().to_os_string()),
            ]
        );
    }

    #[test]
    fn powershell_relaunch_spec_isolates_unicode_quotes_and_injection_payloads() {
        let malicious_exe = Path::new(
            "C:\\Users\\O\u{2019}Brien\\O\u{2018}Connor\u{2019}; Start-Process calc; #\\stutter-watch.exe",
        );
        let malicious_cfg =
            Path::new("C:\\Users\\test\u{201A}dir\u{201B}\\config\nStart-Process calc.toml");
        let stage = Path::new("C:\\Temp\\stutter\u{2019}stage");

        let spec = build_windows_relaunch_spec(1337, malicious_exe, malicious_cfg, stage, None)
            .expect("unicode quotes in paths must not fail");

        assert!(!spec.script.contains('\u{2019}'));
        assert!(!spec.script.contains('\u{2018}'));
        assert!(!spec.script.contains('\u{201A}'));
        assert!(!spec.script.contains('\u{201B}'));
        assert!(!spec.script.contains("Start-Process calc"));
        assert!(!spec.script.contains("STUTTER_WATCH_OLD_EXE"));

        let raw_utf16 = decode_base64_for_test(&spec.args[5]);
        let units: Vec<u16> = raw_utf16
            .chunks_exact(2)
            .map(|pair| u16::from_le_bytes([pair[0], pair[1]]))
            .collect();
        let decoded = String::from_utf16(&units).expect("valid UTF-16LE");
        assert_eq!(decoded, spec.script);
        assert_eq!(spec.envs[0].1, malicious_exe.as_os_str());
        assert_eq!(spec.envs[1].1, malicious_cfg.as_os_str());
        assert_eq!(spec.envs[2].1, stage.as_os_str());
    }

    #[test]
    fn windows_command_line_length_rejects_oversized_command_and_long_paths() {
        let oversized_arg = "A".repeat(MAX_WINDOWS_COMMAND_LINE_UTF16);
        let args = [oversized_arg];
        let err = validate_windows_command_line_length("powershell.exe", &args)
            .expect_err("command line exceeding 32,000 UTF-16 units must fail");
        assert!(err.to_string().contains("exceeds safe length"));

        let huge_dir = "x".repeat(MAX_WINDOWS_COMMAND_LINE_UTF16 + 100);
        let huge_exe = PathBuf::from(format!(r"C:\{huge_dir}\stutter-watch.exe"));
        let cfg = Path::new(r"C:\cfg\config.toml");
        let stage = Path::new(r"C:\stage");
        let err = build_windows_relaunch_spec(99, &huge_exe, cfg, stage, None)
            .err()
            .expect("oversized path must fail before any disk changes");
        assert!(err.to_string().contains("exceeds maximum length"));
    }

    #[test]
    fn stage_dir_guard_cleans_up_on_drop_unless_disarmed() {
        let temp = tempfile::tempdir().expect("create tempdir");
        let leaked_dir = create_exclusive_stage_dir_in(temp.path()).expect("create stage dir");
        fs::write(leaked_dir.join("payload.bin"), b"bytes").expect("write staged file");
        {
            let _guard = StageDirGuard::new(leaked_dir.clone());
        }
        assert!(
            !leaked_dir.exists(),
            "StageDirGuard must remove stage_dir on error/drop"
        );

        let kept_dir = create_exclusive_stage_dir_in(temp.path()).expect("create kept dir");
        {
            let mut guard = StageDirGuard::new(kept_dir.clone());
            guard.disarm();
        }
        assert!(
            kept_dir.exists(),
            "disarmed StageDirGuard must preserve stage_dir"
        );
    }

    #[cfg(windows)]
    #[test]
    fn portable_payload_partial_phase2_failure_rolls_back_all_changes() {
        let temp = tempfile::tempdir().expect("create tempdir");
        let src_dir = temp.path().join("src");
        let dest_dir = temp.path().join("dest");
        fs::create_dir_all(src_dir.join("sub")).expect("create src");
        fs::create_dir_all(&dest_dir).expect("create dest");

        let current_exe = dest_dir.join("stutter-watch.exe");
        let existing_dll = dest_dir.join("helper.dll");
        let untouched_cfg = dest_dir.join("config.toml");
        fs::write(&current_exe, b"old-exe").expect("write old exe");
        fs::write(&existing_dll, b"old-dll").expect("write old dll");
        fs::write(&untouched_cfg, b"user-config").expect("write config");

        fs::write(src_dir.join("stutter-watch.exe"), b"new-exe").expect("write new exe");
        fs::write(src_dir.join("helper.dll"), b"new-dll").expect("write new dll");
        fs::write(src_dir.join("sub").join("extra.dat"), b"new-extra").expect("write extra");
        fs::write(src_dir.join("config.toml"), b"default-config").expect("write src config");

        let err = copy_portable_payload_with(&src_dir, &dest_dir, &current_exe, |path, idx| {
            if idx >= 2 {
                anyhow::bail!("simulated sharing violation on {}", path.display());
            }
            Ok(())
        })
        .expect_err("simulated phase 2 failure must fail");
        assert!(err.to_string().contains("simulated sharing violation"));

        assert_eq!(fs::read(&current_exe).unwrap(), b"old-exe");
        assert_eq!(fs::read(&existing_dll).unwrap(), b"old-dll");
        assert_eq!(fs::read(&untouched_cfg).unwrap(), b"user-config");
        assert!(!dest_dir.join("sub").exists());

        let leftovers: Vec<_> = fs::read_dir(&dest_dir)
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        assert!(
            !leftovers
                .iter()
                .any(|name| name.starts_with(".stutter-watch-")),
            "unexpected leftover temp/backup files: {leftovers:?}"
        );
    }

    fn parse_windows_command_line_args(cmd: &str) -> Vec<String> {
        let chars: Vec<char> = cmd.chars().collect();
        let mut args = Vec::new();
        let mut i = 0;
        while i < chars.len() {
            while i < chars.len() && (chars[i] == ' ' || chars[i] == '\t') {
                i += 1;
            }
            if i >= chars.len() {
                break;
            }
            let mut arg = String::new();
            let mut in_quotes = false;
            while i < chars.len() {
                if !in_quotes && (chars[i] == ' ' || chars[i] == '\t') {
                    break;
                }
                if chars[i] == '\\' {
                    let mut backslashes = 0;
                    while i < chars.len() && chars[i] == '\\' {
                        backslashes += 1;
                        i += 1;
                    }
                    if i < chars.len() && chars[i] == '"' {
                        arg.extend(std::iter::repeat_n('\\', backslashes / 2));
                        if backslashes % 2 == 0 {
                            in_quotes = !in_quotes;
                        } else {
                            arg.push('"');
                        }
                        i += 1;
                    } else {
                        arg.extend(std::iter::repeat_n('\\', backslashes));
                    }
                } else if chars[i] == '"' {
                    if in_quotes && i + 1 < chars.len() && chars[i + 1] == '"' {
                        arg.push('"');
                        i += 2;
                    } else {
                        in_quotes = !in_quotes;
                        i += 1;
                    }
                } else {
                    arg.push(chars[i]);
                    i += 1;
                }
            }
            args.push(arg);
        }
        args
    }

    #[test]
    fn powershell_relaunch_args_quote_config_path_with_spaces_and_reject_double_quotes() {
        let exe = Path::new(r"C:\Program Files\Stutter Watch\stutter-watch.exe");
        let cfg_with_spaces =
            Path::new(r"C:\Users\Alice Smith\AppData\Roaming\stutter watch\config.toml");
        let stage = Path::new(r"C:\Users\Alice Smith\AppData\Local\Temp\stage");

        let spec = build_windows_relaunch_spec(4242, exe, cfg_with_spaces, stage, None)
            .expect("path with spaces must succeed");

        assert!(spec.script.contains("AddSeconds(90)"));
        assert!(spec.script.contains("Get-Process -Id $pidToWait"));
        assert!(!spec.script.contains("@("));
        assert!(!spec.script.contains("Alice Smith"));
        assert!(
            spec.script.contains(
                "$relaunchArgs = '--config \"' + $env:STUTTER_WATCH_CONFIG + '\" --panel'"
            )
        );
        assert!(spec.script.contains(
            "Start-Process -FilePath $env:STUTTER_WATCH_EXE -ArgumentList $relaunchArgs"
        ));

        let cfg_env = spec
            .envs
            .iter()
            .find(|(k, _)| *k == "STUTTER_WATCH_CONFIG")
            .map(|(_, v)| v.to_string_lossy().into_owned())
            .expect("STUTTER_WATCH_CONFIG env present");
        let evaluated_args = format!("--config \"{cfg_env}\" --panel");
        assert!(evaluated_args.contains(&format!("\"{}\"", cfg_with_spaces.display())));

        let parsed = parse_windows_command_line_args(&evaluated_args);
        assert_eq!(
            parsed,
            vec![
                "--config".to_owned(),
                cfg_with_spaces.to_string_lossy().into_owned(),
                "--panel".to_owned(),
            ]
        );

        let bad_cfg = Path::new(r#"C:\Users\bad"dir\config.toml"#);
        let err = build_windows_relaunch_spec(4242, exe, bad_cfg, stage, None)
            .err()
            .expect("path containing double quote must fail");
        assert!(err.to_string().contains('"'));

        let bad_exe = Path::new(r#"C:\Program Files\bad"exe\stutter-watch.exe"#);
        let err = build_windows_relaunch_spec(4242, bad_exe, cfg_with_spaces, stage, None)
            .err()
            .expect("exe path containing double quote must fail");
        assert!(err.to_string().contains('"'));
    }

    #[cfg(windows)]
    #[test]
    fn portable_payload_replaces_renamed_current_exe_in_place() {
        let temp = tempfile::tempdir().expect("create tempdir");
        let src_dir = temp.path().join("src");
        let dest_dir = temp.path().join("dest");
        fs::create_dir_all(&src_dir).expect("create src");
        fs::create_dir_all(&dest_dir).expect("create dest");

        let current_exe = dest_dir.join("stutter-watch-custom.exe");
        let helper_dll = dest_dir.join("helper.dll");
        fs::write(&current_exe, b"old-custom-exe").expect("write old custom exe");
        fs::write(&helper_dll, b"old-dll").expect("write old dll");

        fs::write(src_dir.join("stutter-watch.exe"), b"new-exe").expect("write new exe");
        fs::write(src_dir.join("helper.dll"), b"new-dll").expect("write new dll");

        let mut staged = Vec::new();
        let mut created_dirs = Vec::new();
        collect_and_stage_portable_payload(
            &src_dir,
            &dest_dir,
            &current_exe,
            &mut staged,
            &mut created_dirs,
        )
        .expect("stage renamed exe plan");
        let exe_entry = staged
            .iter()
            .find(|item| item.is_current_exe)
            .expect("payload stutter-watch.exe must map to current_exe");
        assert_eq!(exe_entry.dest_path, current_exe);
        cleanup_staged_and_dirs(&staged, &created_dirs);

        let applied = copy_portable_payload(&src_dir, &dest_dir, &current_exe)
            .expect("copy portable payload");
        let old_exe = applied
            .old_exe
            .clone()
            .expect("renamed current_exe must produce old_exe backup");
        assert!(old_exe.exists());
        applied.cleanup_non_exe_backups();
        assert_eq!(fs::read(&current_exe).unwrap(), b"new-exe");
        assert_eq!(fs::read(&helper_dll).unwrap(), b"new-dll");
        assert!(
            !dest_dir.join("stutter-watch.exe").exists(),
            "must not leave unrenamed stutter-watch.exe alongside renamed binary"
        );
    }

    #[cfg(windows)]
    #[test]
    fn portable_payload_phase1_staging_failure_cleans_up_temps_and_dirs() {
        let temp = tempfile::tempdir().expect("create tempdir");
        let src_dir = temp.path().join("src");
        let dest_dir = temp.path().join("dest");
        fs::create_dir_all(src_dir.join("aaa_new_dir")).expect("create new_dir");
        fs::create_dir_all(src_dir.join("zzz_conflict")).expect("create conflict dir");
        fs::create_dir_all(&dest_dir).expect("create dest");

        let current_exe = dest_dir.join("stutter-watch.exe");
        let existing_file = dest_dir.join("existing.txt");
        let conflict_file = dest_dir.join("zzz_conflict");
        fs::write(&current_exe, b"old-exe").expect("write old exe");
        fs::write(&existing_file, b"keep-me").expect("write existing");
        fs::write(&conflict_file, b"not-a-dir").expect("write conflict file");

        fs::write(src_dir.join("aaa_new_dir").join("staged.dat"), b"new-data")
            .expect("write staged.dat");
        fs::write(src_dir.join("zzz_conflict").join("child.dat"), b"conflict")
            .expect("write child.dat");

        let err = copy_portable_payload(&src_dir, &dest_dir, &current_exe)
            .expect_err("directory-over-file conflict in phase 1 must fail");
        assert!(err.to_string().contains("not a regular directory"));

        assert!(
            !dest_dir.join("aaa_new_dir").exists(),
            "created directory must be removed on phase 1 failure"
        );
        assert_eq!(fs::read(&existing_file).unwrap(), b"keep-me");
        assert_eq!(fs::read(&conflict_file).unwrap(), b"not-a-dir");
        let leftovers: Vec<_> = fs::read_dir(&dest_dir)
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        assert!(
            !leftovers
                .iter()
                .any(|name| name.starts_with(".stutter-watch-")),
            "unexpected leftover temp files after phase 1 failure: {leftovers:?}"
        );
    }

    #[cfg(windows)]
    #[test]
    fn portable_payload_rollback_failure_is_reported_in_error() {
        let temp = tempfile::tempdir().expect("create tempdir");
        let src_dir = temp.path().join("src");
        let dest_dir = temp.path().join("dest");
        fs::create_dir_all(&src_dir).expect("create src");
        fs::create_dir_all(&dest_dir).expect("create dest");

        let current_exe = dest_dir.join("stutter-watch.exe");
        let first = dest_dir.join("a_first.dll");
        let second = dest_dir.join("b_second.dll");
        fs::write(&current_exe, b"old-exe").expect("write old exe");
        fs::write(&first, b"old-first").expect("write first");
        fs::write(&second, b"old-second").expect("write second");

        fs::write(src_dir.join("a_first.dll"), b"new-first").expect("write new first");
        fs::write(src_dir.join("b_second.dll"), b"new-second").expect("write new second");

        let err = copy_portable_payload_with(&src_dir, &dest_dir, &current_exe, |_, idx| {
            if idx == 1 {
                // Sabotage backup of the first file so rollback_applied_replacements fails.
                for entry in fs::read_dir(&dest_dir)? {
                    let entry = entry?;
                    if entry
                        .file_name()
                        .to_string_lossy()
                        .starts_with(".stutter-watch-bak-")
                    {
                        fs::remove_file(entry.path())?;
                    }
                }
                anyhow::bail!("simulated phase 2 failure");
            }
            Ok(())
        })
        .expect_err("phase 2 failure with broken rollback must fail");

        let full_err = format!("{err:#}");
        assert!(
            full_err.contains("Rollback encountered errors"),
            "missing rollback error summary in: {full_err}"
        );
        assert!(
            full_err.contains("failed to restore"),
            "missing restore failure detail in: {full_err}"
        );
        assert!(
            full_err.contains("simulated phase 2 failure"),
            "missing root cause in: {full_err}"
        );
    }

    #[cfg(unix)]
    #[test]
    fn linux_stage_verified_appimage_rejects_existing_file_and_verifies_sha256() {
        use std::os::unix::fs::PermissionsExt;

        let temp = tempfile::tempdir().expect("create tempdir");
        let downloaded = temp.path().join("downloaded.AppImage");
        let payload = b"synthetic-appimage-bytes";
        fs::write(&downloaded, payload).expect("write downloaded appimage");
        let valid_hash = sha256_hex(payload);

        let existing = temp.path().join(".stutter-watch-update-existing.AppImage");
        fs::write(&existing, b"pre-existing").expect("create existing file");
        let err = stage_verified_appimage(&downloaded, &valid_hash, &existing)
            .expect_err("exclusive creation must reject existing file");
        assert!(
            err.chain().any(|cause| cause
                .downcast_ref::<std::io::Error>()
                .is_some_and(|io| io.kind() == std::io::ErrorKind::AlreadyExists)),
            "expected AlreadyExists error, got: {err:#}"
        );
        assert_eq!(fs::read(&existing).unwrap(), b"pre-existing");

        let staged = temp.path().join(".stutter-watch-update-fresh.AppImage");
        stage_verified_appimage(&downloaded, &valid_hash, &staged).expect("valid staging");
        assert_eq!(fs::read(&staged).unwrap(), payload);
        let mode = fs::metadata(&staged).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o755);

        let bad_staged = temp.path().join(".stutter-watch-update-bad.AppImage");
        let wrong_hash = sha256_hex(b"other-bytes");
        let err = stage_verified_appimage(&downloaded, &wrong_hash, &bad_staged)
            .expect_err("wrong hash must fail");
        assert!(err.to_string().contains("SHA-256 checksum mismatch"));
        assert!(!bad_staged.exists());
    }

    #[test]
    fn receipt_paths_stay_inside_the_executable_directory() {
        let base = std::env::temp_dir().join("sw-receipt-base");
        let inside = base.join("sub").join("helper.dll");
        let stored = relative_receipt_path(&base, &inside).expect("nested path is accepted");
        assert!(
            stored.ends_with("helper.dll"),
            "unexpected stored path: {stored}"
        );
        assert!(!stored.contains(".."));
        let restored = resolve_receipt_relative_path(&base, &stored).expect("stored path resolves");
        assert_eq!(restored, inside);

        let separator = std::path::MAIN_SEPARATOR;
        let mut rejected = vec![
            "..".to_owned(),
            format!("..{separator}outside.dll"),
            format!("sub{separator}..{separator}..{separator}outside.dll"),
        ];
        if cfg!(windows) {
            rejected.push("C:\\Windows\\evil.dll".to_owned());
        } else {
            rejected.push("/etc/passwd".to_owned());
        }
        for stored in rejected {
            assert!(
                resolve_receipt_relative_path(&base, &stored).is_err(),
                "traversal or absolute path must be rejected: {stored}"
            );
        }

        let outside = base.join("..").join("outside.dll");
        assert!(relative_receipt_path(&base, &outside).is_err());
    }

    #[test]
    fn update_receipt_roundtrip_and_ignores_unknown_fields() {
        let receipt = UpdateReceipt {
            schema_version: UPDATE_RECEIPT_SCHEMA_VERSION,
            from_version: "0.6.21".to_owned(),
            to_version: "0.7.0".to_owned(),
            started_ms: 1_733_000_000_000,
            phase: ReceiptPhase::Replacing,
            entries: vec![
                UpdateReceiptEntry {
                    dest: "stutter-watch.exe".to_owned(),
                    backup: Some(".stutter-watch-old-deadbeef.exe".to_owned()),
                },
                UpdateReceiptEntry {
                    dest: "sub/new.dll".to_owned(),
                    backup: None,
                },
            ],
        };
        let json = serde_json::to_string_pretty(&receipt).expect("serialize receipt");
        let parsed: UpdateReceipt = serde_json::from_str(&json).expect("deserialize receipt");
        assert_eq!(parsed, receipt);

        let with_extra = r#"{
            "schema_version": 1,
            "from_version": "0.6.21",
            "to_version": "0.7.0",
            "started_ms": 1733000000000,
            "phase": "done",
            "extra_future_field": { "nested": [1, 2, 3] },
            "entries": [
                {
                    "dest": "stutter-watch.exe",
                    "backup": null,
                    "future_entry_flag": true
                }
            ]
        }"#;
        let parsed_extra: UpdateReceipt =
            serde_json::from_str(with_extra).expect("deserialize receipt with unknown fields");
        assert_eq!(parsed_extra.schema_version, 1);
        assert_eq!(parsed_extra.phase, ReceiptPhase::Done);
        assert_eq!(parsed_extra.entries.len(), 1);
        assert_eq!(parsed_extra.entries[0].dest, "stutter-watch.exe");
        assert_eq!(parsed_extra.entries[0].backup, None);
    }

    #[test]
    fn write_update_receipt_is_atomic_and_removes_temp_on_error() {
        let temp = tempfile::tempdir().expect("create tempdir");
        let dir = temp.path();
        let receipt_path = dir.join(UPDATE_RECEIPT_FILE);
        fs::write(&receipt_path, b"previous-receipt-content").expect("write initial receipt");

        let receipt = UpdateReceipt {
            schema_version: UPDATE_RECEIPT_SCHEMA_VERSION,
            from_version: "0.6.21".to_owned(),
            to_version: "0.7.0".to_owned(),
            started_ms: 42,
            phase: ReceiptPhase::Replacing,
            entries: vec![],
        };

        let err = write_update_receipt_with(dir, &receipt, |tmp_path| {
            assert!(
                tmp_path.exists(),
                "temp receipt must exist before rename hook"
            );
            anyhow::bail!("simulated failure before rename");
        })
        .expect_err("simulated failure must abort receipt write");
        assert!(err.to_string().contains("simulated failure before rename"));
        assert_eq!(
            fs::read(&receipt_path).unwrap(),
            b"previous-receipt-content",
            "existing receipt must remain untouched on failed atomic write"
        );

        let leftovers: Vec<_> = fs::read_dir(dir)
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        assert!(
            !leftovers
                .iter()
                .any(|name| name.starts_with(UPDATE_RECEIPT_TEMP_PREFIX)),
            "temporary receipt file must be removed on error: {leftovers:?}"
        );

        write_update_receipt(dir, &receipt).expect("valid receipt write must succeed");
        let persisted: UpdateReceipt = serde_json::from_slice(&fs::read(&receipt_path).unwrap())
            .expect("parse written receipt");
        assert_eq!(persisted, receipt);
    }

    #[test]
    fn startup_recovery_replacing_restores_backups_in_reverse_and_removes_receipt() {
        let temp = tempfile::tempdir().expect("create tempdir");
        let dir = temp.path();
        fs::create_dir_all(dir.join("sub")).expect("create subdir");

        fs::write(dir.join("stutter-watch.exe"), b"new-exe").expect("write new exe");
        fs::write(dir.join(".stutter-watch-old-1111.exe"), b"old-exe").expect("write old exe");
        fs::write(dir.join("sub/helper.dll"), b"new-dll").expect("write new dll");
        fs::write(dir.join("sub/.stutter-watch-bak-2222"), b"old-dll").expect("write old dll");
        fs::write(dir.join(".stutter-watch-tmp-3333"), b"leftover-tmp")
            .expect("write leftover tmp");

        let receipt = UpdateReceipt {
            schema_version: UPDATE_RECEIPT_SCHEMA_VERSION,
            from_version: "0.6.21".to_owned(),
            to_version: "0.7.0".to_owned(),
            started_ms: 100,
            phase: ReceiptPhase::Replacing,
            entries: vec![
                UpdateReceiptEntry {
                    dest: "stutter-watch.exe".to_owned(),
                    backup: Some(".stutter-watch-old-1111.exe".to_owned()),
                },
                UpdateReceiptEntry {
                    dest: "sub/helper.dll".to_owned(),
                    backup: Some("sub/.stutter-watch-bak-2222".to_owned()),
                },
            ],
        };
        write_update_receipt(dir, &receipt).expect("write receipt");

        let report = recover_pending_update_in_dir(dir);
        assert_eq!(report.restored_count, 2);
        assert_eq!(report.error_count, 0);
        assert_eq!(fs::read(dir.join("stutter-watch.exe")).unwrap(), b"old-exe");
        assert_eq!(fs::read(dir.join("sub/helper.dll")).unwrap(), b"old-dll");
        assert!(!dir.join(UPDATE_RECEIPT_FILE).exists());
        assert!(!dir.join(".stutter-watch-old-1111.exe").exists());
        assert!(!dir.join("sub/.stutter-watch-bak-2222").exists());
        assert!(!dir.join(".stutter-watch-tmp-3333").exists());
    }

    #[test]
    fn startup_recovery_replacing_partial_missing_backups_is_best_effort() {
        let temp = tempfile::tempdir().expect("create tempdir");
        let dir = temp.path();

        fs::write(dir.join("first.dll"), b"new-first").expect("write first");
        fs::write(dir.join(".stutter-watch-bak-first"), b"old-first").expect("write first bak");
        fs::write(dir.join("second.dll"), b"existing-second").expect("write second");
        // third.dll has neither backup nor target on disk.

        let receipt = UpdateReceipt {
            schema_version: UPDATE_RECEIPT_SCHEMA_VERSION,
            from_version: "0.6.21".to_owned(),
            to_version: "0.7.0".to_owned(),
            started_ms: 100,
            phase: ReceiptPhase::Replacing,
            entries: vec![
                UpdateReceiptEntry {
                    dest: "first.dll".to_owned(),
                    backup: Some(".stutter-watch-bak-first".to_owned()),
                },
                UpdateReceiptEntry {
                    dest: "second.dll".to_owned(),
                    backup: Some(".stutter-watch-bak-missing".to_owned()),
                },
                UpdateReceiptEntry {
                    dest: "third.dll".to_owned(),
                    backup: Some(".stutter-watch-bak-third-missing".to_owned()),
                },
            ],
        };
        write_update_receipt(dir, &receipt).expect("write receipt");

        let report = recover_pending_update_in_dir(dir);
        assert_eq!(
            report.restored_count, 1,
            "available backup must still be restored"
        );
        assert_eq!(
            report.error_count, 1,
            "missing backup + missing target must record an error"
        );
        assert!(
            report
                .entries
                .iter()
                .any(|e| { e.level == RecoveryLogLevel::Warn && e.message.contains("second.dll") })
        );
        assert_eq!(fs::read(dir.join("first.dll")).unwrap(), b"old-first");
        assert_eq!(
            fs::read(dir.join("second.dll")).unwrap(),
            b"existing-second"
        );
        assert!(!dir.join(UPDATE_RECEIPT_FILE).exists());
    }

    #[test]
    fn startup_recovery_staging_removes_temps_without_touching_targets() {
        let temp = tempfile::tempdir().expect("create tempdir");
        let dir = temp.path();

        fs::write(dir.join("stutter-watch.exe"), b"original-exe").expect("write exe");
        fs::write(dir.join(".stutter-watch-tmp-aaaa"), b"staged-exe").expect("write tmp");
        fs::write(
            dir.join(format!("{UPDATE_RECEIPT_TEMP_PREFIX}bbbb")),
            b"partial-receipt",
        )
        .expect("write partial receipt");

        let receipt = UpdateReceipt {
            schema_version: UPDATE_RECEIPT_SCHEMA_VERSION,
            from_version: "0.6.21".to_owned(),
            to_version: "0.7.0".to_owned(),
            started_ms: 100,
            phase: ReceiptPhase::Staging,
            entries: vec![UpdateReceiptEntry {
                dest: "stutter-watch.exe".to_owned(),
                backup: None,
            }],
        };
        write_update_receipt(dir, &receipt).expect("write receipt");

        let report = recover_pending_update_in_dir(dir);
        assert_eq!(report.error_count, 0);
        assert_eq!(
            fs::read(dir.join("stutter-watch.exe")).unwrap(),
            b"original-exe"
        );
        assert!(!dir.join(".stutter-watch-tmp-aaaa").exists());
        assert!(
            !dir.join(format!("{UPDATE_RECEIPT_TEMP_PREFIX}bbbb"))
                .exists()
        );
        assert!(!dir.join(UPDATE_RECEIPT_FILE).exists());
    }

    #[test]
    fn startup_recovery_done_removes_receipt_and_leftovers() {
        let temp = tempfile::tempdir().expect("create tempdir");
        let dir = temp.path();

        fs::write(dir.join("stutter-watch.exe"), b"updated-exe").expect("write exe");
        fs::write(dir.join(".stutter-watch-old-9999.exe"), b"old-exe").expect("write old exe");
        fs::write(dir.join(".stutter-watch-bak-8888"), b"old-bak").expect("write old bak");
        fs::write(dir.join(".stutter-watch-tmp-7777"), b"old-tmp").expect("write old tmp");

        let receipt = UpdateReceipt {
            schema_version: UPDATE_RECEIPT_SCHEMA_VERSION,
            from_version: "0.6.21".to_owned(),
            to_version: "0.7.0".to_owned(),
            started_ms: 100,
            phase: ReceiptPhase::Done,
            entries: vec![],
        };
        write_update_receipt(dir, &receipt).expect("write receipt");

        let report = recover_pending_update_in_dir(dir);
        assert_eq!(report.error_count, 0);
        assert_eq!(report.cleaned_count, 3);
        assert_eq!(
            fs::read(dir.join("stutter-watch.exe")).unwrap(),
            b"updated-exe"
        );
        assert!(!dir.join(UPDATE_RECEIPT_FILE).exists());
        assert!(!dir.join(".stutter-watch-old-9999.exe").exists());
        assert!(!dir.join(".stutter-watch-bak-8888").exists());
        assert!(!dir.join(".stutter-watch-tmp-7777").exists());
    }
}
