//! GitHub Releases update checker, minisign manifest verifier, SHA-256 verifier, and platform-safe installer.
#[cfg(any(target_os = "linux", all(unix, test)))]
mod appimage;
mod install;
mod recovery;
#[cfg(test)]
mod tests;
mod verify;

pub use crate::update_manifest::{RELEASE_SIGNING_PUBLIC_KEY, verify as verify_manifest};
pub use recovery::{RecoveryLogEntry, RecoveryLogLevel, UpdateRecoveryReport};
#[cfg(windows)]
pub use recovery::{
    confirm_update_startup, recover_pending_update_at_startup, spawn_pending_update_rollback_helper,
};
pub use verify::{is_allowed_github_url, is_newer, parse_sha256sums, parse_version, verify_sha256};

use crate::config::Updates;
use anyhow::{Context, Result, ensure};
#[cfg(target_os = "linux")]
use install::install_linux_appimage;
#[cfg(windows)]
use install::install_windows_portable;
use serde_json::Value;
#[cfg(windows)]
use std::fs;
use std::{
    path::{Path, PathBuf},
    process::{Command, Stdio},
    sync::{
        Arc,
        atomic::{AtomicU8, Ordering},
        mpsc::{self, Receiver},
    },
    time::{SystemTime, UNIX_EPOCH},
};
use verify::{
    StageDirGuard, create_exclusive_stage_dir_in, http_get, is_release_asset_url,
    is_release_page_url, open_read_locked_and_verify_sha256, write_new_file,
};

pub const RELEASES_API_URL: &str =
    "https://api.github.com/repos/flochiii/stutter-watch/releases/latest";
pub const RELEASES_PAGE_URL: &str = "https://github.com/flochiii/stutter-watch/releases/latest";
const MAX_METADATA_BYTES: usize = 2 * 1024 * 1024;
const MAX_ASSET_BYTES: usize = 256 * 1024 * 1024;

/// Recover an AppImage whose updated process exited before recorder startup.
/// `true` means the caller must relaunch the restored AppImage and exit.
#[cfg(target_os = "linux")]
pub fn recover_pending_appimage_update_at_startup() -> Result<bool> {
    let Some(appimage) = std::env::var_os("APPIMAGE") else {
        return Ok(false);
    };
    appimage::recover_pending_at_startup(Path::new(&appimage))
}

/// Remove AppImage rollback material after the recorder is initialized.
#[cfg(target_os = "linux")]
pub fn confirm_appimage_update_startup() -> Result<()> {
    appimage::confirm_startup()
}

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

pub(super) fn expected_asset_name(version: &str, kind: InstallKind) -> Option<String> {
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
        .filter(|u| is_release_page_url(u))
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
            .filter(|u| is_release_asset_url(u, &tag, name))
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
    ensure!(is_release_page_url(url), "Disallowed update URL");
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

pub(super) fn download_and_install_with<F, G>(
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
    ensure!(
        is_release_asset_url(asset_url, &info.tag, asset_name)
            && is_release_asset_url(sums_url, &info.tag, "SHA256SUMS.txt")
            && is_release_asset_url(sig_url, &info.tag, "SHA256SUMS.txt.minisig"),
        "Update assets must belong to the selected repository and release tag"
    );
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
