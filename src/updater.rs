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

pub fn verify_sha256(bytes: &[u8], expected_hex: &str) -> Result<()> {
    let mut hasher = Sha256::new();
    hasher.update(bytes);
    let actual = format!("{:x}", hasher.finalize());
    ensure!(
        actual.eq_ignore_ascii_case(expected_hex),
        "SHA-256 checksum mismatch for downloaded release asset"
    );
    Ok(())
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

    let stage_dir = std::env::temp_dir().join(format!(
        "stutter-watch-update-{}-{}",
        info.version,
        std::process::id()
    ));
    let _ = fs::remove_dir_all(&stage_dir);
    fs::create_dir_all(&stage_dir)?;
    let asset_path = stage_dir.join(asset_name);
    fs::write(&asset_path, &asset_bytes)?;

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
                Ok(InstallOutcome::LaunchedInstaller)
            }
            #[cfg(not(windows))]
            unreachable!()
        }
        InstallKind::WindowsPortable => {
            #[cfg(windows)]
            {
                install_windows_portable(&asset_path, &stage_dir, config_path)?;
                let _ = fs::write(config_path.with_file_name(".reopen-panel"), b"1");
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
                install_linux_appimage(&asset_path, config_path)?;
                Ok(InstallOutcome::RelaunchedSelf)
            }
            #[cfg(not(target_os = "linux"))]
            {
                let _ = (config_path, &asset_path);
                unreachable!()
            }
        }
        InstallKind::ManualOnly => Ok(InstallOutcome::OpenBrowser(info.html_url.clone())),
    }
}

#[cfg(windows)]
fn install_windows_portable(archive: &Path, stage_dir: &Path, config_path: &Path) -> Result<()> {
    use std::os::windows::process::CommandExt;
    let extract_dir = stage_dir.join("extracted");
    fs::create_dir_all(&extract_dir)?;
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
                &format!(
                    "Expand-Archive -LiteralPath '{}' -DestinationPath '{}' -Force",
                    ps_escape(archive),
                    ps_escape(&extract_dir)
                ),
            ])
            .creation_flags(0x08000000)
            .stdin(Stdio::null())
            .status()?;
        ensure!(status.success(), "Failed to extract portable archive");
    }
    let payload_dir = find_portable_root(&extract_dir)?;
    let exe = std::env::current_exe()?;
    let target_dir = exe.parent().context("Missing executable parent")?;
    let pid = std::process::id();
    let script_path = stage_dir.join("apply-update.ps1");
    let script = format!(
        "$ErrorActionPreference = 'Stop'\n\
         $pidToWait = {pid}\n\
         $deadline = [DateTime]::UtcNow.AddSeconds(30)\n\
         while ([DateTime]::UtcNow -lt $deadline) {{\n\
           if (-not (Get-Process -Id $pidToWait -ErrorAction SilentlyContinue)) {{ break }}\n\
           Start-Sleep -Milliseconds 150\n\
         }}\n\
         Get-ChildItem -LiteralPath '{src}' -Force | ForEach-Object {{\n\
           if ($_.Name -in @('config.toml','logs')) {{ return }}\n\
           if ($_.Name -like '*.instance.json' -or $_.Name -like '*.startup.json') {{ return }}\n\
           $dest = Join-Path '{dst}' $_.Name\n\
           Copy-Item -LiteralPath $_.FullName -Destination $dest -Recurse -Force\n\
         }}\n\
         Start-Process -FilePath '{exe}' -ArgumentList @('--config','{cfg}','--panel')\n\
         Remove-Item -LiteralPath '{stage}' -Recurse -Force -ErrorAction SilentlyContinue\n",
        pid = pid,
        src = ps_escape(&payload_dir),
        dst = ps_escape(target_dir),
        exe = ps_escape(&exe),
        cfg = ps_escape(config_path),
        stage = ps_escape(stage_dir),
    );
    fs::write(&script_path, script)?;
    Command::new("powershell.exe")
        .args([
            "-NoProfile",
            "-NonInteractive",
            "-ExecutionPolicy",
            "Bypass",
            "-File",
        ])
        .arg(&script_path)
        .creation_flags(0x08000000)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()?;
    Ok(())
}

#[cfg(windows)]
fn ps_escape(path: &Path) -> String {
    path.to_string_lossy().replace('\'', "''")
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

#[cfg(target_os = "linux")]
fn install_linux_appimage(downloaded: &Path, config_path: &Path) -> Result<()> {
    use std::os::unix::fs::PermissionsExt;
    let appimage =
        PathBuf::from(std::env::var_os("APPIMAGE").context("APPIMAGE path unavailable")?);
    let parent = appimage.parent().context("AppImage parent unavailable")?;
    let staged = parent.join(format!(
        ".stutter-watch-update-{}.AppImage",
        std::process::id()
    ));
    fs::copy(downloaded, &staged)?;
    fs::set_permissions(&staged, fs::Permissions::from_mode(0o755))?;
    fs::rename(&staged, &appimage)?;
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
}
