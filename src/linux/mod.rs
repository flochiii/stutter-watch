use anyhow::{Context, Result, ensure};
use clap::{Parser, Subcommand};
use serde::{Deserialize, Serialize};
use std::sync::{Mutex, OnceLock};
use std::{
    io::{Read, Write},
    os::unix::{
        fs::{DirBuilderExt, MetadataExt},
        net::UnixStream,
    },
    path::{Path, PathBuf},
    process::{Command, Stdio},
    time::{Duration, Instant},
};
use stutter_watch::{config::Config, model::*, recorder::Status};
mod daemon;
mod gpu;
mod history_stream;
mod hud;
mod integrations;
mod keystore;
mod ui;

#[derive(Parser)]
#[command(version, about = "Local stutter recorder and desktop monitor")]
struct Cli {
    #[arg(long, global = true)]
    config: Option<PathBuf>,
    #[arg(long)]
    self_test: Option<u64>,
    #[arg(long, global = true)]
    no_tray: bool,
    /// Disable GPU NVML and HUD overlays for troubleshooting.
    #[arg(long, global = true)]
    safe_mode: bool,
    #[arg(long)]
    panel: bool,
    #[arg(long, hide = true)]
    hud_host: bool,
    #[command(subcommand)]
    command: Option<Action>,
}

#[cfg(test)]
mod runtime_tests {
    use super::*;
    #[test]
    fn long_desktop_runtime_paths_still_fit_unix_socket_limit() {
        use std::os::unix::ffi::OsStrExt;
        let base = PathBuf::from(format!("/tmp/{}", "desktop".repeat(30)));
        let root = runtime_root(&base, 1000);
        let socket = root.join(format!("{}.gui.sock", "a".repeat(32)));
        assert!(socket.as_os_str().as_bytes().len() < 108);
        assert_eq!(root, Path::new("/tmp/stutter-watch-1000"));
    }
    #[test]
    fn status_probe_does_not_create_a_config_or_runtime_path() {
        let directory = tempfile::tempdir().unwrap();
        let config = directory.path().join("missing/config.toml");
        let identity = runtime_identity(&config);
        let parent = identity.parent().unwrap();
        let existed = parent.exists();
        assert!(probe_status(&config).is_err());
        assert!(!config.parent().unwrap().exists());
        assert!(!identity.with_extension("sock").exists());
        assert_eq!(parent.exists(), existed);
    }

    #[test]
    fn existing_daemon_ping_does_not_authorize_appimage_confirmation() {
        let mut confirmed = false;
        confirm_appimage_if_recorder_started(false, || {
            confirmed = true;
            Ok(())
        })
        .unwrap();
        assert!(!confirmed);

        confirm_appimage_if_recorder_started(true, || {
            confirmed = true;
            Ok(())
        })
        .unwrap();
        assert!(confirmed);
    }
}
#[derive(Subcommand)]
enum Action {
    Mcp(stutter_watch::mcp::McpArgs),
    Doctor {
        #[arg(long)]
        json: bool,
    },
    Analyze(stutter_watch::analysis_cli::AnalyzeArgs),
    Compare(stutter_watch::analysis_cli::CompareArgs),
    Summarize(stutter_watch::analysis_cli::SummarizeArgs),
    Library(stutter_watch::analysis_cli::LibraryArgs),
    Verify(stutter_watch::analysis_cli::VerifyArgs),
    ImportCapture {
        file: PathBuf,
    },
    ImportMangohud {
        file: PathBuf,
    },
    Run,
    Show,
    Shutdown,
    Status,
    Mark,
    Pause,
    Report {
        #[arg(long, default_value_t = 24)]
        hours: u64,
        /// Start of report window (Unix epoch ms or RFC3339/ISO-8601 UTC timestamp).
        #[arg(long, value_name = "EPOCH_MS_OR_ISO")]
        since: Option<String>,
        /// End of report window (Unix epoch ms or RFC3339/ISO-8601 UTC timestamp).
        #[arg(long, value_name = "EPOCH_MS_OR_ISO")]
        until: Option<String>,
    },
    InstallAutostart,
    RemoveAutostart,
    CompressHistory,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Point {
    pub ts: u64,
    pub values: [Option<f64>; 9],
    pub alerts: u16,
}
impl Point {
    pub fn from_sample(s: &Sample, c: &Config) -> Self {
        let max = |select: fn(&DiskDevice) -> Option<f64>| {
            s.disk
                .devices
                .iter()
                .filter_map(select)
                .max_by(f64::total_cmp)
        };
        let pressure = s.pressure.as_ref();
        let gpu = s
            .gpu
            .adapters
            .iter()
            .filter_map(|a| a.usage_pct)
            .max_by(f64::total_cmp);
        let vram = s
            .gpu
            .adapters
            .iter()
            .filter_map(|a| a.nvml.as_ref().or(a.sensors.as_ref()))
            .filter_map(|n| {
                Some(n.vram_used_bytes? as f64 / n.vram_total_bytes?.max(1) as f64 * 100.0)
            })
            .max_by(f64::total_cmp);
        Self {
            ts: s.ts_ms,
            alerts: stutter_watch::assessment::signals(c, s),
            values: [
                s.cpu.usage_pct,
                (s.memory.total_bytes > 0)
                    .then(|| s.memory.used_bytes as f64 / s.memory.total_bytes as f64 * 100.0),
                max(|d| d.read_latency_ms),
                max(|d| d.write_latency_ms),
                pressure
                    .and_then(|p| p.cpu.as_ref())
                    .and_then(|p| p.some_pct),
                pressure
                    .and_then(|p| p.memory.as_ref())
                    .and_then(|p| p.full_pct),
                pressure
                    .and_then(|p| p.io.as_ref())
                    .and_then(|p| p.full_pct),
                gpu,
                vram,
            ],
        }
    }
}
#[derive(Clone, Serialize, Deserialize)]
pub struct Snapshot {
    pub observed_seconds: f64,
    pub config: Config,
    pub latest: Option<Sample>,
    pub points: Vec<Point>,
    pub recording: Status,
    pub paused: bool,
    pub integrations: std::collections::BTreeMap<String, String>,
    pub error: String,
    #[serde(default)]
    pub game_active: bool,
    #[serde(default)]
    pub history_generation: u64,
    #[serde(default)]
    pub history_cursor: u64,
    #[serde(default)]
    pub history_reset: bool,
    #[serde(default)]
    pub history_more: bool,
}

pub fn launch_executable() -> Result<PathBuf> {
    // An AppImage child needs its own runtime/mount after its parent GUI closes.
    Ok(std::env::var_os("APPIMAGE")
        .map(PathBuf::from)
        .filter(|p| p.is_absolute() && p.is_file())
        .unwrap_or(std::env::current_exe()?))
}

pub fn xdg(variable: &str, fallback: &str) -> Result<PathBuf> {
    if let Some(path) = std::env::var_os(variable)
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
    {
        return Ok(path.join("stutter-watch"));
    }
    let home = PathBuf::from(std::env::var_os("HOME").context("HOME is unavailable")?);
    ensure!(home.is_absolute(), "HOME must be absolute");
    Ok(home.join(fallback).join("stutter-watch"))
}
pub fn runtime(config: &Path) -> Result<PathBuf> {
    let identity = runtime_identity(config);
    let root = identity.parent().context("Missing runtime parent")?;
    match std::fs::DirBuilder::new().mode(0o700).create(root) {
        Ok(()) => {}
        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {}
        Err(e) => return Err(e.into()),
    }
    validate_runtime_root(root)?;
    Ok(identity)
}

fn runtime_identity(config: &Path) -> PathBuf {
    use sha2::{Digest, Sha256};
    use std::os::unix::ffi::OsStrExt;
    // IPC identity must survive compiler upgrades; DefaultHasher is unspecified.
    let hash = format!("{:x}", Sha256::digest(config.as_os_str().as_bytes()));
    let base = std::env::var_os("XDG_RUNTIME_DIR")
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .unwrap_or_else(std::env::temp_dir);
    let root = runtime_root(&base, unsafe { libc::getuid() });
    root.join(&hash[..32])
}

fn validate_runtime_root(root: &Path) -> Result<()> {
    let meta = std::fs::symlink_metadata(root)?;
    ensure!(
        meta.is_dir() && meta.uid() == unsafe { libc::getuid() } && meta.mode() & 0o077 == 0,
        "Runtime directory must be private and owned by this user"
    );
    Ok(())
}
fn runtime_root(base: &Path, uid: u32) -> PathBuf {
    use std::os::unix::ffi::OsStrExt;
    let name = format!("stutter-watch-{uid}");
    let root = base.join(&name);
    // sockaddr_un has 108 bytes, including the terminator. Keep the same
    // ownership/mode checks when a long desktop runtime path needs /tmp.
    if root.as_os_str().as_bytes().len() + 1 + 32 + ".gui.sock".len() >= 108 {
        Path::new("/tmp").join(name)
    } else {
        root
    }
}
pub fn socket(config: &Path, gui: bool) -> Result<PathBuf> {
    Ok(runtime(config)?.with_extension(if gui { "gui.sock" } else { "sock" }))
}
pub fn rpc(config: &Path, request: &str) -> Result<serde_json::Value> {
    rpc_at(&socket(config, false)?, request)
}

/// Observe the existing daemon without creating runtime paths or starting it.
pub fn probe_status(config: &Path) -> Result<serde_json::Value> {
    let config = config.canonicalize()?;
    let identity = runtime_identity(&config);
    validate_runtime_root(identity.parent().context("Missing runtime parent")?)?;
    rpc_at(&identity.with_extension("sock"), "status")
}

fn rpc_at(endpoint: &Path, request: &str) -> Result<serde_json::Value> {
    let mut stream = UnixStream::connect(endpoint)?;
    stream.set_read_timeout(Some(Duration::from_secs(2)))?;
    stream.set_write_timeout(Some(Duration::from_secs(2)))?;
    stream.write_all(request.as_bytes())?;
    stream.shutdown(std::net::Shutdown::Write)?;
    let mut bytes = Vec::new();
    stream.take(4 * 1024 * 1024 + 1).read_to_end(&mut bytes)?;
    ensure!(
        bytes.len() <= 4 * 1024 * 1024,
        "Recorder response exceeds 4 MiB"
    );
    let value: serde_json::Value = serde_json::from_slice(&bytes)?;
    if let Some(error) = value
        .get("error")
        .and_then(|e| e.as_str())
        .filter(|e| !e.is_empty())
    {
        anyhow::bail!("{error}");
    }
    Ok(value)
}
/// Ensure a recorder is available and report whether this call started one.
/// AppImage update confirmation must only rely on a daemon that this binary
/// started and that answered ping after its Recorder was initialized.
pub fn ensure_recorder(config: &Path, no_tray: bool) -> Result<bool> {
    if rpc(config, "ping").is_ok() {
        return Ok(false);
    }
    let mut cmd = Command::new(launch_executable()?);
    cmd.arg("--config")
        .arg(config)
        .arg("run")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    if no_tray {
        cmd.arg("--no-tray");
    }
    let mut child = cmd.spawn()?;
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        if rpc(config, "ping").is_ok() {
            return Ok(true);
        }
        if let Some(code) = child.try_wait()? {
            ensure!(
                code.success(),
                "Recorder failed to start; check its startup diagnostic"
            );
        }
        ensure!(Instant::now() < deadline, "Recorder did not become ready");
        std::thread::sleep(Duration::from_millis(50));
    }
}

fn confirm_appimage_if_recorder_started<F>(started_here: bool, confirm: F) -> Result<()>
where
    F: FnOnce() -> Result<()>,
{
    if started_here {
        confirm()?;
    }
    Ok(())
}
pub fn open_panel(config: &Path) -> Result<()> {
    if let Ok(mut socket) = UnixStream::connect(socket(config, true)?) {
        socket.write_all(b"show")?;
        socket.shutdown(std::net::Shutdown::Write)?;
        return Ok(());
    }
    Command::new(launch_executable()?)
        .arg("--config")
        .arg(config)
        .arg("--panel")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()?;
    Ok(())
}

pub fn ensure_hud_host(config: &Path) -> Result<bool> {
    static RETRY_AT: OnceLock<Mutex<Instant>> = OnceLock::new();
    if std::env::var_os("DISPLAY").is_none() && std::env::var_os("WAYLAND_DISPLAY").is_none() {
        anyhow::bail!("No desktop display is available for the HUD");
    }
    if let Ok(mut stream) = UnixStream::connect(socket(config, true)?) {
        stream.write_all(b"ping")?;
        stream.shutdown(std::net::Shutdown::Write)?;
        return Ok(true);
    }
    let retry_at = RETRY_AT.get_or_init(|| Mutex::new(Instant::now() - Duration::from_secs(5)));
    {
        let mut last_attempt = retry_at.lock().unwrap_or_else(|p| p.into_inner());
        if last_attempt.elapsed() < Duration::from_secs(5) {
            return Ok(false);
        }
        *last_attempt = Instant::now();
    }
    Command::new(launch_executable()?)
        .arg("--config")
        .arg(config)
        .arg("--hud-host")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()?;
    Ok(false)
}
pub fn open_report(config: &Path) -> Result<()> {
    let config = Config::load(config)?;
    let path = stutter_watch::report::generate(&config, 24, None)?;
    Command::new("xdg-open")
        .arg(path)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()?;
    Ok(())
}
pub fn autostart(config: &Path, enable: bool) -> Result<()> {
    let root = xdg("XDG_CONFIG_HOME", ".config")?
        .parent()
        .unwrap()
        .join("autostart");
    std::fs::create_dir_all(&root)?;
    let file = root.join("io.github.flochiii.StutterWatch.desktop");
    if enable {
        let exe = std::env::var_os("APPIMAGE")
            .map(PathBuf::from)
            .unwrap_or(std::env::current_exe()?);
        let quote = |p: &Path| {
            format!(
                "\"{}\"",
                p.to_string_lossy()
                    .replace('\\', "\\\\")
                    .replace('"', "\\\"")
                    .replace('`', "\\`")
                    .replace('$', "\\$")
                    .replace('%', "%%")
            )
        };
        std::fs::write(
            file,
            format!(
                "[Desktop Entry]\nType=Application\nName=Stutter Watch\nExec={} --config {} run\nIcon=io.github.flochiii.StutterWatch\nTerminal=false\nX-StutterWatch-Owned=true\n",
                quote(&exe),
                quote(config)
            ),
        )?;
    } else if file.exists() {
        let content = std::fs::read_to_string(&file)?;
        ensure!(
            content.contains("X-StutterWatch-Owned=true"),
            "Autostart file belongs to another application"
        );
        std::fs::remove_file(file)?;
    }
    Ok(())
}
pub fn main() -> Result<()> {
    unsafe {
        libc::umask(0o077);
    }
    if stutter_watch::updater::recover_pending_appimage_update_at_startup()? {
        let appimage = std::env::var_os("APPIMAGE").context("APPIMAGE path unavailable")?;
        let mut command = std::process::Command::new(appimage);
        command
            .args(std::env::args_os().skip(1))
            .env_remove("STUTTER_WATCH_APPIMAGE_UPDATE_TOKEN")
            .env_remove("STUTTER_WATCH_APPIMAGE_UPDATE_LOCK_FD")
            .spawn()
            .context("Restored AppImage could not be relaunched")?;
        return Ok(());
    }
    let cli = Cli::parse();
    if let Some(seconds) = cli.self_test {
        ensure!(
            (1..=3600).contains(&seconds),
            "--self-test must be 1..3600 seconds"
        );
    }
    let default_config = cli.config.is_none();
    let path = match cli.config {
        Some(path) => path,
        None => xdg("XDG_CONFIG_HOME", ".config")?.join("config.toml"),
    };
    if let Some(Action::Doctor { json }) = &cli.command {
        let path = std::path::absolute(&path)?;
        let result = stutter_watch::doctor::inspect(&path)
            .map(|report| report.with_live_status(probe_status(&path)));
        let exit_code = match result {
            Ok(report) => {
                let exit = report.exit_code();
                if *json {
                    let result = serde_json::to_value(&report)?;
                    if exit == 0 {
                        stutter_watch::command_result::CommandResult::success(result)
                    } else {
                        stutter_watch::command_result::CommandResult::degraded(result)
                    }
                    .print()?;
                } else {
                    println!("Stutter Watch {}: {}", report.version, report.status);
                    for check in &report.checks {
                        println!("{} [{}]: {}", check.code, check.status, check.message);
                    }
                }
                exit
            }
            Err(error) => {
                if *json {
                    stutter_watch::command_result::CommandResult::error(
                        "configuration.invalid",
                        format!("{error:#}"),
                    )
                    .print()?;
                } else {
                    eprintln!("doctor: {error:#}");
                }
                stutter_watch::command_result::ARGUMENT_ERROR
            }
        };
        std::process::exit(exit_code.into());
    }
    if let Some(Action::Verify(args)) = &cli.command {
        let logs_dir = if args.files.is_empty() {
            let dir = Config::load(&path)?.logs_dir;
            keystore::ensure_log_key(&dir);
            Some(dir)
        } else {
            None
        };
        return stutter_watch::analysis_cli::verify(args, logs_dir.as_deref());
    }
    if cli.hud_host {
        return ui::run_hidden(&path.canonicalize()?);
    }
    let fresh = !path.exists();
    let mut config = Config::load(&path)?;
    if fresh && default_config {
        config.logs_dir = xdg("XDG_STATE_HOME", ".local/state")?.join("logs");
        config.save(&path)?;
    }
    if cli.safe_mode {
        config.nvml = false;
        config.collection.gpu_details = false;
        config.hud.enabled = false;
        config.hud.auto_show_in_game = false;
    }
    let path = path.canonicalize()?;
    keystore::ensure_log_key(&config.logs_dir);
    match cli.command {
        Some(Action::Mcp(args)) => {
            struct LinuxLiveBridge<'a>(&'a Path);
            impl stutter_watch::control::LiveBridge for LinuxLiveBridge<'_> {
                fn request(
                    &self,
                    op: &str,
                    _args: &serde_json::Value,
                ) -> Result<serde_json::Value> {
                    let cmd = match op {
                        "mark" => "mark",
                        "shutdown" => "shutdown",
                        other => {
                            anyhow::bail!("Live Linux IPC operation `{other}` is not available")
                        }
                    };
                    rpc(self.0, cmd)?;
                    Ok(serde_json::json!({"ok": true, "op": cmd}))
                }
            }
            let bridge = LinuxLiveBridge(&path);
            stutter_watch::mcp::run(&args, &path, &bridge)
        }
        Some(Action::Doctor { .. }) => unreachable!(),
        Some(Action::Analyze(args)) => stutter_watch::analysis_cli::analyze(&args),
        Some(Action::Compare(args)) => stutter_watch::analysis_cli::compare(&args),
        Some(Action::Summarize(args)) => stutter_watch::analysis_cli::summarize(&args),
        Some(Action::Library(args)) => {
            stutter_watch::analysis_cli::library(&config.logs_dir, &args)
        }
        Some(Action::Verify(_)) => unreachable!(),
        Some(Action::ImportCapture { file }) => {
            println!(
                "{}",
                stutter_watch::capture_import::import(
                    &file,
                    &config.logs_dir,
                    config.history.reserve_free_bytes
                )?
                .display()
            );
            Ok(())
        }
        Some(Action::ImportMangohud { file }) => {
            println!(
                "{}",
                stutter_watch::capture_import::import(
                    &file,
                    &config.logs_dir,
                    config.history.reserve_free_bytes
                )?
                .display()
            );
            Ok(())
        }
        Some(Action::Run) => daemon::run(config, &path, cli.self_test, cli.no_tray),
        None if cli.self_test.is_some() => daemon::run(config, &path, cli.self_test, true),
        None | Some(Action::Show) => {
            let started_here = ensure_recorder(&path, cli.no_tray)?;
            confirm_appimage_if_recorder_started(started_here, || {
                stutter_watch::updater::confirm_appimage_update_startup()
                    .context("Could not confirm AppImage startup after recorder readiness")
            })?;
            ui::run(&path)
        }
        Some(Action::Shutdown) => rpc(&path, "shutdown").map(|_| ()),
        Some(Action::Mark) => rpc(&path, "mark").map(|_| ()),
        Some(Action::Pause) => rpc(&path, "pause").map(|_| ()),
        Some(Action::Status) => {
            println!(
                "{}",
                serde_json::to_string_pretty(&stutter_watch::report::runtime_status(&config)?)?
            );
            Ok(())
        }
        Some(Action::Report {
            hours,
            since,
            until,
        }) => {
            let path = if since.is_some() || until.is_some() {
                let (start, end) = stutter_watch::report::resolve_report_window(
                    hours,
                    since.as_deref(),
                    until.as_deref(),
                )?;
                stutter_watch::report::generate_range(&config, start, end, None)?
            } else {
                stutter_watch::report::generate(&config, hours, None)?
            };
            println!("{}", path.display());
            Ok(())
        }
        Some(Action::InstallAutostart) => autostart(&path, true),
        Some(Action::RemoveAutostart) => autostart(&path, false),
        Some(Action::CompressHistory) => {
            let lock = std::fs::File::create(runtime(&path)?.with_extension("lock"))?;
            lock.try_lock()?;
            println!(
                "{}",
                serde_json::to_string(&stutter_watch::storage::compress_history(
                    &config.logs_dir
                )?)?
            );
            Ok(())
        }
    }
}
