use crate::collectors::{cpu_mem, pdh};
use crate::config::Config;
use crate::model::*;
use crate::{
    autostart, config, detector, history, i18n, identity, panel, recorder, report, sources,
    startup, storage, tray,
};
use anyhow::{Context, Result, ensure};
use clap::{Parser, Subcommand};
use std::{
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};
use windows::{
    Win32::{
        Foundation::*,
        System::{Console::*, Threading::*},
    },
    core::{BOOL, PCWSTR},
};

static STOP: AtomicBool = AtomicBool::new(false);
static FINISHED: AtomicBool = AtomicBool::new(false);

#[derive(Parser)]
#[command(version, about = "Low-overhead Windows stutter flight recorder")]
struct Cli {
    #[arg(long, global = true, default_value = "config.toml")]
    config: PathBuf,
    #[arg(long, value_name = "SECONDS")]
    self_test: Option<u64>,
    #[arg(long, global = true)]
    boot_trace: bool,
    #[arg(long, global = true)]
    no_tray: bool,
    /// Disable ETW, NVML, and HUD overlays for troubleshooting.
    #[arg(long, global = true)]
    safe_mode: bool,
    /// Open the native live panel on startup. Closing it leaves the recorder running.
    #[arg(long)]
    panel: bool,
    /// Wait for the previous recorder PID to exit before acquiring the single-instance lock.
    #[arg(long, hide = true)]
    wait_pid: Option<u32>,
    #[command(subcommand)]
    command: Option<Command>,
}
#[derive(Subcommand)]
enum Command {
    /// Run the local MCP server (stdio default, opt-in loopback HTTP, or client config helper).
    Mcp(stutter_watch::mcp::McpArgs),
    /// Analyze a finished local capture without starting recording.
    Analyze(stutter_watch::analysis_cli::AnalyzeArgs),
    /// Compare measured captures or selected time regions.
    Compare(stutter_watch::analysis_cli::CompareArgs),
    /// Summarize the spread of independent benchmark runs.
    Summarize(stutter_watch::analysis_cli::SummarizeArgs),
    /// Search locally saved capture metadata.
    Library(stutter_watch::analysis_cli::LibraryArgs),
    /// Verify capture integrity without modifying files.
    Verify(stutter_watch::analysis_cli::VerifyArgs),
    /// Inspect existing configuration and recorder status without starting or repairing anything.
    Doctor {
        #[arg(long)]
        json: bool,
    },
    /// Import a documented local frame capture CSV.
    ImportCapture {
        file: PathBuf,
    },
    /// Import a finished local MangoHud CSV without changing the source file.
    ImportMangohud {
        file: PathBuf,
    },
    /// Installer lifecycle commands; recordings and user configuration are preserved.
    #[command(hide = true)]
    Maintenance {
        #[arg(value_parser = ["prepare", "resume", "rollback", "uninstall"])]
        operation: String,
        #[arg(long)]
        directory: PathBuf,
        #[arg(long)]
        receipt: PathBuf,
    },
    Run,
    /// Open the panel of the existing recorder.
    Show,
    /// Flush and stop the existing recorder for a controlled update.
    Shutdown,
    /// Read a small, recent status summary without exporting log contents.
    Status,
    /// Compress legacy JSONL losslessly while the recorder is stopped.
    CompressHistory,
    /// Repair the per-user notification identity and application shortcut.
    RepairNotifications,
    /// Save a schema-2 configuration before installing an update.
    MigrateConfig {
        #[arg(long)]
        history_defaults: bool,
    },
    Report {
        #[arg(long, default_value_t = 24)]
        hours: u64,
        /// Start of report window (Unix epoch ms or RFC3339/ISO-8601 UTC timestamp).
        #[arg(long, value_name = "EPOCH_MS_OR_ISO")]
        since: Option<String>,
        /// End of report window (Unix epoch ms or RFC3339/ISO-8601 UTC timestamp).
        #[arg(long, value_name = "EPOCH_MS_OR_ISO")]
        until: Option<String>,
        #[arg(long)]
        output: Option<PathBuf>,
    },
    InstallAutostart {
        #[arg(long)]
        elevated: bool,
        #[arg(long)]
        start: bool,
    },
    RemoveAutostart,
}

pub fn main() -> Result<()> {
    // GUI launches (including Task Scheduler) never allocate a console. CLI
    // launches can still use their parent's console or redirected standard I/O.
    unsafe {
        let _ = AttachConsole(ATTACH_PARENT_PROCESS);
    }
    let mut cli = Cli::parse();
    if std::env::args_os().len() == 1 {
        portable_launch(&mut cli, &std::env::current_exe()?);
    }
    if let Some(Command::Doctor { json }) = cli.command.as_ref() {
        let result = (|| -> Result<stutter_watch::doctor::DoctorReport> {
            let mut report = stutter_watch::doctor::inspect(&cli.config)?;
            report = report.with_live_status(tray::probe_status(&cli.config));
            Ok(report)
        })();
        match result {
            Ok(report) if *json => {
                let code = report.exit_code();
                let envelope = if code == stutter_watch::command_result::SUCCESS {
                    stutter_watch::command_result::CommandResult::success(serde_json::to_value(
                        report,
                    )?)
                } else {
                    stutter_watch::command_result::CommandResult::degraded(serde_json::to_value(
                        report,
                    )?)
                };
                envelope.print()?;
                std::process::exit(code.into());
            }
            Ok(report) => {
                println!("{}", serde_json::to_string_pretty(&report)?);
                std::process::exit(report.exit_code().into());
            }
            Err(error) if *json => {
                stutter_watch::command_result::CommandResult::error(
                    "doctor.config",
                    format!("{error:#}"),
                )
                .print()?;
                std::process::exit(stutter_watch::command_result::ARGUMENT_ERROR.into());
            }
            Err(error) => return Err(error),
        }
    }
    let update_recovery =
        std::panic::catch_unwind(stutter_watch::updater::recover_pending_update_at_startup)
            .unwrap_or_else(|_| stutter_watch::updater::UpdateRecoveryReport::panicked());
    if update_recovery.startup_blocked {
        if let Ok(config) = config::Config::read_existing(&cli.config) {
            stutter_watch::diag_log::init(&config.logs_dir);
            update_recovery.log_to_diag();
        }
        if update_recovery.rollback_helper_required {
            match stutter_watch::updater::spawn_pending_update_rollback_helper(&cli.config) {
                Ok(()) => return Ok(()),
                Err(error) => {
                    stutter_watch::diag_log::error(
                        "updater",
                        &format!("Could not start deferred rollback helper: {error:#}"),
                    );
                    anyhow::bail!(
                        "Update recovery is incomplete and deferred rollback could not start: {error:#}. Recovery files were preserved."
                    );
                }
            }
        }
        anyhow::bail!(
            "Update recovery is incomplete. Startup stopped to protect the installation and preserve recovery files. Check diagnostics before retrying."
        );
    }
    if let Some(restored_executable) = &update_recovery.relaunch_executable {
        std::process::Command::new(restored_executable)
            .arg("--config")
            .arg(&cli.config)
            .arg("--panel")
            .spawn()
            .with_context(|| {
                format!(
                    "Update was rolled back, but the restored executable could not be relaunched: {}",
                    restored_executable.display()
                )
            })?;
        return Ok(());
    }
    identity::set_process_id();
    if let Some(wait_pid) = cli.wait_pid {
        wait_for_previous_pid(wait_pid, Duration::from_secs(90));
    }
    // Reopening a portable app activates its existing panel without replacing
    // that recorder's startup diagnostics or starting another set of sources.
    let recording = matches!(cli.command, None | Some(Command::Run));
    if recording && cli.panel && cli.self_test.is_none() && tray::signal(&cli.config, false).is_ok()
    {
        return Ok(());
    }
    if recording {
        startup::begin(&cli.config);
        if let Some(phase) = update_recovery.summary_phase() {
            startup::phase(&phase);
        }
        startup::phase("configuration.loading");
    }
    let result = execute(cli, &update_recovery);
    if recording {
        match &result {
            Ok(()) => startup::phase("recorder.stopped"),
            Err(error) => startup::failed(&format!("{error:#}")),
        }
    }
    result
}

fn wait_for_previous_pid(pid: u32, timeout: Duration) {
    if pid == 0 || pid == std::process::id() {
        return;
    }
    unsafe {
        if let Ok(handle) = OpenProcess(PROCESS_SYNCHRONIZE, false, pid) {
            let ms = timeout.as_millis().min(u32::MAX as u128) as u32;
            let _ = WaitForSingleObject(handle, ms);
            let _ = CloseHandle(handle);
        }
    }
}

fn portable_launch(cli: &mut Cli, executable: &Path) {
    cli.config = executable.with_file_name("config.toml");
    cli.panel = true;
}

fn execute(cli: Cli, update_recovery: &stutter_watch::updater::UpdateRecoveryReport) -> Result<()> {
    if let Some(seconds) = cli.self_test {
        ensure!(
            (1..=3600).contains(&seconds),
            "--self-test must be 1..3600 seconds"
        );
        ensure!(
            matches!(cli.command, None | Some(Command::Run)),
            "--self-test is only valid for run"
        );
    }
    match cli.command {
        Some(Command::Analyze(args)) => stutter_watch::analysis_cli::analyze(&args),
        Some(Command::Compare(args)) => stutter_watch::analysis_cli::compare(&args),
        Some(Command::Summarize(args)) => stutter_watch::analysis_cli::summarize(&args),
        Some(Command::Library(args)) => {
            stutter_watch::analysis_cli::library(&Config::load(&cli.config)?.logs_dir, &args)
        }
        Some(Command::Verify(args)) => {
            if args.files.is_empty() {
                let config = Config::load(&cli.config)?;
                stutter_watch::analysis_cli::verify(&args, Some(&config.logs_dir))
            } else {
                stutter_watch::analysis_cli::verify(&args, None)
            }
        }
        Some(Command::Doctor { .. }) => unreachable!(),
        Some(Command::ImportCapture { file }) => {
            let config = Config::load(&cli.config)?;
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
        Some(Command::ImportMangohud { file }) => {
            let config = Config::load(&cli.config)?;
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
        Some(Command::Maintenance {
            operation,
            directory,
            receipt,
        }) => crate::maintenance::execute(&operation, &directory, &receipt),
        Some(Command::Mcp(args)) => {
            struct WinLiveBridge<'a>(&'a Path);
            impl stutter_watch::control::LiveBridge for WinLiveBridge<'_> {
                fn request(
                    &self,
                    op: &str,
                    _args: &serde_json::Value,
                ) -> Result<serde_json::Value> {
                    match op {
                        "show_panel" => {
                            tray::signal(self.0, false)?;
                            Ok(serde_json::json!({"ok": true}))
                        }
                        "shutdown" => {
                            tray::signal(self.0, true)?;
                            Ok(serde_json::json!({"shutdown": true}))
                        }
                        other => anyhow::bail!(
                            "Live Windows IPC operation `{other}` requires the panel UI"
                        ),
                    }
                }
            }
            let bridge = WinLiveBridge(&cli.config);
            stutter_watch::mcp::run(&args, &cli.config, &bridge)
        }
        Some(Command::Show) => tray::signal(&cli.config, false),
        Some(Command::Shutdown) => tray::signal(&cli.config, true),
        Some(Command::Status) => {
            let config = Config::load(&cli.config)?;
            println!(
                "{}",
                serde_json::to_string_pretty(&report::runtime_status(&config)?)?
            );
            Ok(())
        }
        Some(Command::CompressHistory) => {
            let config = Config::load(&cli.config)?;
            let _instance = Instance::acquire(&cli.config)?;
            let result = storage::compress_history(&config.logs_dir)?;
            println!("{}", serde_json::to_string_pretty(&result)?);
            Ok(())
        }
        Some(Command::RepairNotifications) => identity::install_shortcut(&cli.config),
        Some(Command::MigrateConfig { history_defaults }) => {
            let mut config = Config::load(&cli.config)?;
            if history_defaults {
                config.history.ordinary_budget_bytes = 500_000_000;
                config.history.retention_hours = 24;
            }
            config.save(&cli.config)
        }
        Some(Command::Report {
            hours,
            since,
            until,
            output,
        }) => {
            let config = Config::load(&cli.config)?;
            let path = if since.is_some() || until.is_some() {
                let (start, end) =
                    report::resolve_report_window(hours, since.as_deref(), until.as_deref())?;
                report::generate_range(&config, start, end, output.as_deref())?
            } else {
                report::generate(&config, hours, output.as_deref())?
            };
            println!("{}", path.display());
            Ok(())
        }
        Some(Command::InstallAutostart { elevated, start }) => {
            let _ = Config::load(&cli.config)?;
            let result = (|| -> Result<()> {
                identity::install_shortcut(&cli.config)?;
                autostart::install(&cli.config, elevated)?;
                if start {
                    autostart::start()?;
                }
                Ok(())
            })();
            let receipt = serde_json::json!({"ts_ms":now_ms(),"success":result.is_ok(),"elevated":elevated,"started":start&&result.is_ok(),"error":result.as_ref().err().map(|e|format!("{e:#}"))});
            std::fs::write(
                cli.config
                    .parent()
                    .unwrap_or(Path::new("."))
                    .join("install-result.json"),
                serde_json::to_vec_pretty(&receipt)?,
            )?;
            result?;
            println!("Autostart installed (elevated: {elevated}).");
            Ok(())
        }
        Some(Command::RemoveAutostart) => {
            autostart::remove()?;
            println!("Autostart removed.");
            Ok(())
        }
        _ => {
            let mut config = Config::load(&cli.config)?;
            if cli.no_tray {
                config.tray = false;
            }
            if cli.safe_mode || stutter_watch::startup::check_and_arm_crash_breaker(&cli.config) {
                config.etw = false;
                config.kernel_etw = false;
                config.nvml = false;
                config.collection.frames = false;
                config.collection.dpc_events = false;
                config.collection.gpu_details = false;
                config.hud.enabled = false;
                config.hud.auto_show_in_game = false;
            }
            let result = run(
                config,
                &cli.config,
                cli.self_test,
                cli.boot_trace,
                cli.panel,
                update_recovery,
            );
            if result.is_ok() {
                stutter_watch::startup::clear_crash_breaker(&cli.config);
            }
            result
        }
    }
}

struct Instance(HANDLE);
impl Instance {
    fn acquire(config: &Path) -> Result<Self> {
        use std::hash::{Hash, Hasher};
        let mut hash = std::collections::hash_map::DefaultHasher::new();
        config
            .canonicalize()?
            .to_string_lossy()
            .to_lowercase()
            .hash(&mut hash);
        let name = pdh::wide(&format!("Local\\stutter-watch-{:016x}", hash.finish()));
        let handle = unsafe { CreateMutexW(None, false, PCWSTR(name.as_ptr())) }?;
        if unsafe { GetLastError() } == ERROR_ALREADY_EXISTS {
            unsafe {
                let _ = CloseHandle(handle);
            }
            anyhow::bail!("stutter-watch is already running with this config");
        }
        Ok(Self(handle))
    }
}
impl Drop for Instance {
    fn drop(&mut self) {
        unsafe {
            let _ = CloseHandle(self.0);
        }
    }
}
unsafe extern "system" fn console_control(kind: u32) -> BOOL {
    STOP.store(true, Ordering::Relaxed);
    if matches!(
        kind,
        CTRL_CLOSE_EVENT | CTRL_LOGOFF_EVENT | CTRL_SHUTDOWN_EVENT
    ) {
        for _ in 0..250 {
            if FINISHED.load(Ordering::Relaxed) {
                break;
            }
            unsafe {
                Sleep(10);
            }
        }
    }
    BOOL(1)
}

fn flush(store: &recorder::Recorder, batch: &mut Vec<Arc<Sample>>) {
    store.samples(std::mem::take(batch));
}
fn notify_error(ui: &tray::Ui, store: &recorder::Recorder, text: &i18n::Text, error: &str) {
    ui.notify(&text.diagnostic(error));
    store.append(Record::Event {
        ts_ms: now_ms(),
        name: "warning".into(),
        detail: error.into(),
    });
}
fn dump_ready(store: &recorder::Recorder, detector: &mut detector::Detector, shutdown: bool) {
    while let Some(pending) = detector.take_ready(shutdown) {
        store.incident(&pending);
    }
}
fn desired_configuration(command: tray::Command, current: &Config) -> Result<Config> {
    let mut updated = current.clone();
    match command {
        tray::Command::Apply(before, after) => {
            updated = config::ConfigPatch::between(&before, &after)?.apply_to(current)?;
        }
        tray::Command::SaveUpdates(setting) => match setting {
            tray::UpdateSetting::AutoCheck(enabled) => updated.updates.auto_check = enabled,
            tray::UpdateSetting::Checked(timestamp) => {
                updated.updates.last_checked_epoch_s = timestamp
            }
            tray::UpdateSetting::Dismiss(version) => updated.updates.dismissed_version = version,
        },
        tray::Command::ToggleHud => updated.hud.enabled = !updated.hud.enabled,
        tray::Command::SetGameProfile(program, profile) => {
            updated.set_game_profile(&program, profile)?;
        }
        tray::Command::EditGraph(edit) => edit.apply_to(&mut updated)?,
        _ => anyhow::bail!("Command is not a configuration edit"),
    }
    updated.validate()?;
    Ok(updated)
}

fn commit_configuration(
    path: &Path,
    current: &mut Config,
    updated: Config,
    ui: &tray::Ui,
    store: &mut recorder::Recorder,
    sources: &mut sources::Sources,
    restart: bool,
) -> Result<()> {
    let hotkeys_changed =
        current.hotkey != updated.hotkey || current.hud.hotkey != updated.hud.hotkey;
    let storage_changed = updated.requires_storage_reconfigure(current)?;
    if hotkeys_changed {
        ui.configure_hotkeys(&updated.hotkey, &updated.hud.hotkey)?;
    }
    let mut storage_prepared = false;
    let mut sources_paused = false;
    let mut configuration_saved = false;
    let mut prepared_sources = None;
    let prepared = (|| -> Result<()> {
        if storage_changed {
            store.prepare_configure(&updated)?;
            storage_prepared = true;
        }
        if restart {
            sources.pause();
            sources_paused = true;
            let mut replacement = sources::Sources::new(&updated, false)?;
            if ui.paused.load(Ordering::Relaxed) {
                replacement.pause();
            }
            prepared_sources = Some(replacement);
        }
        updated.save(path)?;
        configuration_saved = true;
        if storage_prepared {
            store.commit_configure()?;
        }
        Ok(())
    })();
    if let Err(error) = prepared {
        drop(prepared_sources);
        let mut rollback_errors = Vec::new();
        if configuration_saved && let Err(rollback) = current.save(path) {
            rollback_errors.push(format!("Configuration rollback: {rollback:#}"));
        }
        if storage_prepared && let Err(rollback) = store.cancel_configure() {
            rollback_errors.push(format!("Storage preparation cancellation: {rollback:#}"));
        }
        if sources_paused {
            match sources::Sources::new(current, false) {
                Ok(mut restored) => {
                    if ui.paused.load(Ordering::Relaxed) {
                        restored.pause();
                    }
                    *sources = restored;
                }
                Err(rollback) => {
                    let warning =
                        format!("Source rollback failed; providers are degraded: {rollback:#}");
                    sources.warnings.push(warning.clone());
                    rollback_errors.push(warning);
                }
            }
        }
        if hotkeys_changed
            && let Err(rollback) = ui.configure_hotkeys(&current.hotkey, &current.hud.hotkey)
        {
            rollback_errors.push(format!("Hotkey rollback: {rollback:#}"));
        }
        return if rollback_errors.is_empty() {
            Err(error)
        } else {
            Err(error.context(rollback_errors.join("; ")))
        };
    }
    if let Some(replacement) = prepared_sources {
        *sources = replacement;
    }
    *current = updated;
    Ok(())
}

fn run(
    mut config: Config,
    config_path: &Path,
    seconds: Option<u64>,
    boot_trace: bool,
    show_panel: bool,
    update_recovery: &stutter_watch::updater::UpdateRecoveryReport,
) -> Result<()> {
    let _instance = Instance::acquire(config_path)?;
    startup::phase("instance.acquired");
    let wall_start = Instant::now();
    let (_, initial_cpu) = cpu_mem::own_usage()?;
    unsafe {
        let _ = SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_BELOW_NORMAL);
        if GetConsoleProcessList(&mut [0u32; 1]) > 0 {
            SetConsoleCtrlHandler(Some(console_control), true)?;
        }
    }
    let mut initial_dashboard = panel::Dashboard::new(&config);
    initial_dashboard.config_path =
        std::path::absolute(config_path).unwrap_or_else(|_| config_path.to_path_buf());
    let dashboard = Arc::new(Mutex::new(initial_dashboard));
    // Show a usable tray and publish show/shutdown before initializing providers.
    let (mut ui, receiver) = tray::Ui::start(
        Arc::clone(&dashboard),
        config.tray,
        &config.hotkey,
        false,
        false,
    )?;
    ui.publish_endpoint(config_path)?;
    startup::phase("tray.ready");
    let reopen_marker = config_path.with_file_name(".reopen-panel");
    let reopen_panel = reopen_marker.exists() && std::fs::remove_file(&reopen_marker).is_ok();
    if show_panel || reopen_panel {
        ui.open_panel();
    }
    startup::phase("autostart.query");
    let autostart_on = seconds.is_none() && autostart::enabled();
    ui.autostart.store(autostart_on, Ordering::Relaxed);
    dashboard
        .lock()
        .unwrap_or_else(|p| p.into_inner())
        .autostart = autostart_on;
    let mut sources = sources::Sources::new(&config, boot_trace)?;
    stutter_watch::diag_log::init(&config.logs_dir);
    stutter_watch::diag_log::install_panic_hook();
    update_recovery.log_to_diag();
    stutter_watch::diag_log::info("recorder", "Windows recorder initialized");
    startup::phase("writer.initializing");
    let mut store = recorder::Recorder::new(&config)?;
    let mut detector = detector::Detector::new(&config);
    dashboard.lock().unwrap_or_else(|p| p.into_inner()).warnings = sources.warnings.clone();
    if let Err(error) = stutter_watch::workflow::maintain_exports(&config.logs_dir) {
        let message = format!("Export retention could not be checked: {error:#}");
        stutter_watch::diag_log::warn("exports", &message);
        dashboard
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .warnings
            .push(message);
        ui.set_warning(true);
    }
    let history_config = config.clone();
    let history_dashboard = Arc::clone(&dashboard);
    let history_worker = std::thread::Builder::new()
        .name("graph-history".into())
        .stack_size(256 * 1024)
        .spawn(move || {
            let result = history::restore(&history_config, now_ms());
            let mut d = history_dashboard.lock().unwrap_or_else(|p| p.into_inner());
            match result {
                Ok(points) => d.merge_history(points),
                Err(e) => {
                    d.history_loading = false;
                    d.warnings.push(format!("History: {e:#}"));
                }
            }
        })?;
    for warning in &sources.warnings {
        eprintln!("Warning: {warning}");
        stutter_watch::diag_log::warn("sources", warning);
    }
    store.append(Record::Session {
        ts_ms: now_ms(),
        version: env!("CARGO_PKG_VERSION").into(),
        warnings: sources.warnings.clone(),
        pid: std::process::id(),
        elevated: unsafe { windows::Win32::UI::Shell::IsUserAnAdmin() }.as_bool(),
        sample_ms: config.sample_ms,
        flush_seconds: config.flush_seconds,
        detailed_logs: config.history.mode == config::HistoryMode::Lossless,
    });
    ui.set_warning(!sources.warnings.is_empty());
    startup::phase("recorder.running");
    let start = Instant::now();
    let (_, steady_cpu) = cpu_mem::own_usage()?;
    let update_confirmation = stutter_watch::updater::confirm_update_startup();
    update_confirmation.log_to_diag();
    if update_confirmation.error_count > 0 {
        dashboard.lock().unwrap_or_else(|p| p.into_inner()).warnings.push(
            "Update startup confirmation failed; recovery files have been preserved. See diagnostics.".into(),
        );
        ui.set_warning(true);
    }
    let mut last = start;
    let mut last_flush = start;
    let mut next_tick = start;
    let mut calibration = start;
    let mut game_tracker = stutter_watch::dashboard::GameActivityTracker::default();
    let mut batch = Vec::new();
    let mut total_samples = 0usize;
    let mut peak_memory = 0u64;
    let mut last_recording_error = String::new();
    let mut last_recording_notice: Option<Instant> = None;
    let mut last_export_maintenance = start;
    let mut report_worker: Option<std::thread::JoinHandle<Result<PathBuf>>> = None;
    let hud_active_flag = Arc::new(AtomicBool::new(
        config.hud.enabled || config.hud.auto_show_in_game,
    ));
    let etw_flush_ctl = Arc::new(std::sync::atomic::AtomicU64::new(
        sources.frames.flush_handle().unwrap_or(0),
    ));
    let live_frames_slot = Arc::new(Mutex::new(Some(sources.frames.live_frames_handle())));
    let pacer_stop = Arc::new(AtomicBool::new(false));
    let pacer_thread = {
        let flush_ctl = Arc::clone(&etw_flush_ctl);
        let frames_slot = Arc::clone(&live_frames_slot);
        let pacer_dash = Arc::clone(&dashboard);
        let stop = Arc::clone(&pacer_stop);
        let pacer_hwnd = ui.hwnd_handle();
        std::thread::Builder::new()
            .name("hud-pacer".into())
            .stack_size(256 * 1024)
            .spawn(move || {
                let mut ticks = 0u32;
                while !stop.load(Ordering::Relaxed) {
                    let (hud_on, hud_live) = {
                        let d = pacer_dash.lock().unwrap_or_else(|p| p.into_inner());
                        let vis = !d.paused
                            && (d.config.hud.enabled
                                || (d.config.hud.auto_show_in_game && d.game_active));
                        (vis, Arc::clone(&d.hud_live))
                    };
                    if hud_on {
                        ticks = ticks.wrapping_add(1);
                        if ticks.is_multiple_of(2) {
                            let ctl = flush_ctl.load(Ordering::Relaxed);
                            if ctl != 0 {
                                crate::collectors::etw_frames::flush_etw_session(ctl);
                            }
                        }
                        let drained: Vec<(u64, f64)> = frames_slot
                            .lock()
                            .ok()
                            .and_then(|g| g.as_ref().cloned())
                            .map(|q| {
                                let mut lock = q.lock().unwrap_or_else(|p| p.into_inner());
                                lock.drain(..).collect()
                            })
                            .unwrap_or_default();
                        let now = now_ms();
                        if let Ok(mut live) = hud_live.lock() {
                            for (ts, ft) in drained {
                                live.push_frame(ts, ft);
                            }
                            live.expire_stale_frames(now);
                        }
                        tray::post_hud_tick(pacer_hwnd);
                        std::thread::sleep(Duration::from_millis(16));
                    } else {
                        std::thread::sleep(Duration::from_millis(100));
                    }
                }
            })?
    };
    let result = (|| -> Result<()> {
        loop {
            if STOP.load(Ordering::Relaxed)
                || seconds.is_some_and(|s| start.elapsed() >= Duration::from_secs(s))
            {
                break;
            }
            if last_export_maintenance.elapsed() >= Duration::from_secs(3600) {
                last_export_maintenance = Instant::now();
                if let Err(error) = stutter_watch::workflow::maintain_exports(&config.logs_dir) {
                    let message = format!("Export retention could not be checked: {error:#}");
                    stutter_watch::diag_log::warn("exports", &message);
                    let mut dashboard = dashboard
                        .lock()
                        .unwrap_or_else(|poisoned| poisoned.into_inner());
                    if !dashboard.warnings.iter().any(|warning| warning == &message) {
                        dashboard.warnings.push(message);
                        ui.set_warning(true);
                    }
                }
            }
            if report_worker.as_ref().is_some_and(|w| w.is_finished()) {
                match report_worker
                    .take()
                    .expect("report worker")
                    .join()
                    .map_err(|_| anyhow::anyhow!("Report worker failed"))?
                {
                    Ok(path) => ui.notify(&format!(
                        "{}: {}",
                        i18n::Text::new(&config.language).get("report"),
                        path.display()
                    )),
                    Err(e) => notify_error(
                        &ui,
                        &store,
                        &i18n::Text::new(&config.language),
                        &format!("{e:#}"),
                    ),
                }
            }
            let timeout = if ui.paused.load(Ordering::Relaxed) {
                Duration::from_millis(100)
            } else {
                next_tick
                    .saturating_duration_since(Instant::now())
                    .min(Duration::from_millis(100))
            };
            match receiver.recv_timeout(timeout) {
                Ok(command) => {
                    let text = i18n::Text::new(&config.language);
                    match command {
                        tray::Command::Quit => break,
                        edit @ (tray::Command::Apply(..)
                        | tray::Command::SaveUpdates(_)
                        | tray::Command::ToggleHud
                        | tray::Command::SetGameProfile(..)
                        | tray::Command::EditGraph(_)) => {
                            let announce = matches!(&edit, tray::Command::Apply(..));
                            let profile_changed =
                                matches!(&edit, tray::Command::SetGameProfile(..));
                            let updated = match desired_configuration(edit, &config) {
                                Ok(updated) => updated,
                                Err(error) => {
                                    notify_error(&ui, &store, &text, &format!("{error:#}"));
                                    continue;
                                }
                            };
                            let restart = match updated.requires_collection_restart(&config) {
                                Ok(restart) => restart,
                                Err(error) => {
                                    notify_error(&ui, &store, &text, &format!("{error:#}"));
                                    continue;
                                }
                            };
                            let rebuild = restart || updated.language != config.language;
                            if restart {
                                dump_ready(&store, &mut detector, true);
                                flush(&store, &mut batch);
                                store.barrier()?;
                            }
                            if let Err(error) = commit_configuration(
                                config_path,
                                &mut config,
                                updated,
                                &ui,
                                &mut store,
                                &mut sources,
                                restart,
                            ) {
                                etw_flush_ctl.store(
                                    sources.frames.flush_handle().unwrap_or(0),
                                    Ordering::Relaxed,
                                );
                                if let Ok(mut slot) = live_frames_slot.lock() {
                                    *slot = Some(sources.frames.live_frames_handle());
                                }
                                dashboard
                                    .lock()
                                    .unwrap_or_else(|p| p.into_inner())
                                    .warnings
                                    .clone_from(&sources.warnings);
                                notify_error(&ui, &store, &text, &format!("{error:#}"));
                                continue;
                            }
                            if restart {
                                etw_flush_ctl.store(
                                    sources.frames.flush_handle().unwrap_or(0),
                                    Ordering::Relaxed,
                                );
                                if let Ok(mut slot) = live_frames_slot.lock() {
                                    *slot = Some(sources.frames.live_frames_handle());
                                }
                                detector = detector::Detector::new(&config);
                                calibration = Instant::now();
                                last_flush = Instant::now();
                                next_tick = Instant::now();
                                last = Instant::now();
                            }
                            {
                                let mut d = dashboard.lock().unwrap_or_else(|p| p.into_inner());
                                d.config = config.clone();
                                if restart {
                                    d.warnings = sources.warnings.clone();
                                }
                            }
                            ui.set_warning(
                                !sources.warnings.is_empty() || !store.status().error.is_empty(),
                            );
                            ui.tick_hud();
                            if rebuild {
                                ui.rebuild_panel();
                            }
                            if announce {
                                ui.notify(i18n::Text::new(&config.language).get("changed"));
                            } else if profile_changed {
                                ui.notify(
                                    i18n::Text::new(&config.language).get("game_profile_saved"),
                                );
                            }
                        }
                        tray::Command::Pause => {
                            let paused = !ui.paused.load(Ordering::Relaxed);
                            ui.paused.store(paused, Ordering::Relaxed);
                            if paused {
                                dump_ready(&store, &mut detector, true);
                                flush(&store, &mut batch);
                                detector.clear_history();
                                sources.pause();
                                etw_flush_ctl.store(0, Ordering::Relaxed);
                            } else {
                                sources = sources::Sources::new(&config, false)?;
                                etw_flush_ctl.store(
                                    sources.frames.flush_handle().unwrap_or(0),
                                    Ordering::Relaxed,
                                );
                                if let Ok(mut slot) = live_frames_slot.lock() {
                                    *slot = Some(sources.frames.live_frames_handle());
                                }
                                next_tick = Instant::now();
                                last = Instant::now();
                            }
                            dashboard.lock().unwrap_or_else(|p| p.into_inner()).paused = paused;
                            store.append(Record::Event {
                                ts_ms: now_ms(),
                                name: if paused { "paused" } else { "resumed" }.into(),
                                detail: String::new(),
                            });
                            ui.notify(text.get(if paused { "pause" } else { "resume" }));
                        }
                        tray::Command::Mark => {
                            let active = detector
                                .ring
                                .latest()
                                .map(|s| s.foreground.clone())
                                .unwrap_or_default();
                            if detector.mark_now("manual_mark", active) {
                                if let Some(pending) = detector.pending.as_ref() {
                                    if let Some(marker) = pending.header.triggers.last() {
                                        store.append(Record::Mark(marker.clone()));
                                    }
                                    store.incident(pending);
                                }
                                ui.notify(text.get("marked"));
                            } else {
                                ui.notify(text.get("unknown"));
                            }
                        }
                        tray::Command::Report => {
                            if report_worker.is_none() {
                                flush(&store, &mut batch);
                                store.barrier()?;
                                let config = config.clone();
                                report_worker = Some(std::thread::spawn(move || {
                                    report::generate(&config, 24, None)
                                }));
                            }
                        }
                        tray::Command::OpenLogs => {
                            if let Err(e) = tray::open(&store.root) {
                                notify_error(&ui, &store, &text, &format!("{e:#}"));
                            }
                        }
                        tray::Command::Autostart => {
                            let enabled = ui.autostart.load(Ordering::Relaxed);
                            match if enabled {
                                autostart::remove()
                            } else {
                                autostart::install(config_path, config.autostart_elevated)
                            } {
                                Ok(()) => {
                                    ui.autostart.store(!enabled, Ordering::Relaxed);
                                    dashboard
                                        .lock()
                                        .unwrap_or_else(|p| p.into_inner())
                                        .autostart = !enabled;
                                    ui.notify(text.get("autostart"));
                                }
                                Err(e) => notify_error(&ui, &store, &text, &format!("{e:#}")),
                            }
                        }
                        tray::Command::Warning(detail) => {
                            eprintln!("Warning: {detail}");
                            ui.notify(&text.diagnostic(&detail));
                            store.append(Record::Event {
                                ts_ms: now_ms(),
                                name: "warning".into(),
                                detail,
                            });
                        }
                    }
                }
                Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => break,
                Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {}
            }
            if ui.paused.load(Ordering::Relaxed) || Instant::now() < next_tick {
                continue;
            }
            let tick = Instant::now();
            let sample = sources.collect(start, tick.duration_since(last).as_millis() as u64);
            last = tick;
            let foreground_status = sample.source_status.get("foreground");
            let fg_pid = sample.foreground.pid;
            let attributed_fps = (fg_pid != 0 && sample.frames.pid == fg_pid)
                .then_some(sample.frames.fps)
                .flatten();
            let attributed_gpu_pct = (fg_pid != 0)
                .then(|| {
                    sample
                        .gpu
                        .adapters
                        .iter()
                        .flat_map(|a| &a.processes)
                        .filter(|p| p.pid == fg_pid)
                        .map(|p| p.usage_pct)
                        .fold(0.0f64, f64::max)
                })
                .filter(|v| v.is_finite() && *v > 0.0);
            let game_decision = stutter_watch::dashboard::game_decision(
                &sample.foreground.program,
                config.game_profile_for(&sample.foreground.program),
                &stutter_watch::dashboard::Signals {
                    fps: attributed_fps,
                    gpu_pct: attributed_gpu_pct,
                    fullscreen: sample.foreground.fullscreen,
                    listed: false,
                },
                foreground_status,
            );
            let was_game_active = game_tracker.game_active;
            let game_active = game_tracker.update_decision(sample.ts_ms, &game_decision);
            let game_target = game_decision.foreground_is_game_target();
            if was_game_active != game_active {
                stutter_watch::diag_log::info(
                    "game",
                    &format!(
                        "sampling_active={game_active}; {}",
                        game_decision.diagnostic_summary()
                    ),
                );
            }
            let sample = Arc::new(sample);
            {
                let mut d = dashboard.lock().unwrap_or_else(|p| p.into_inner());
                d.observed_seconds = calibration.elapsed().as_secs_f64();
                d.recording = store.status();
                d.warnings = sources.warnings.clone();
                d.game_active = game_active;
                d.game_target = game_target;
                d.game_decision = Some(game_decision);
                if !sample.foreground.program.is_empty()
                    && !stutter_watch::dashboard::is_shell_or_self(&sample.foreground.program)
                {
                    d.last_user_program = sample.foreground.program.clone();
                }
                let hud_visible = !d.paused
                    && (d.config.hud.enabled || (d.config.hud.auto_show_in_game && game_active));
                hud_active_flag.store(hud_visible, Ordering::Relaxed);
                d.publish_with_live(Arc::clone(&sample), hud_visible);
            }
            let recording_error = store.status().error;
            ui.set_warning(!recording_error.is_empty() || !sources.warnings.is_empty());
            if recording_error != last_recording_error {
                if !recording_error.is_empty()
                    && last_recording_notice.is_none_or(|t| t.elapsed() >= Duration::from_secs(30))
                {
                    ui.notify(&i18n::Text::new(&config.language).recording_issue(&recording_error));
                    last_recording_notice = Some(Instant::now());
                }
                last_recording_error = recording_error;
            }
            batch.push(Arc::clone(&sample));
            if detector.push(sample)
                && let Some(pending) = detector.pending.as_ref()
            {
                store.incident(pending);
            }
            dump_ready(&store, &mut detector, false);
            // Bound both the retained batch and the two-slot disk queue, independently of UI.
            if batch.len() >= 64
                || last_flush.elapsed() >= Duration::from_secs(config.flush_seconds)
            {
                flush(&store, &mut batch);
                last_flush = Instant::now();
            }
            if seconds.is_some() {
                peak_memory = peak_memory.max(cpu_mem::own_usage()?.0);
            }
            total_samples += 1;
            let step_ms = game_tracker.effective_sample_ms(&config);
            next_tick += Duration::from_millis(step_ms);
            if next_tick < Instant::now() {
                next_tick = Instant::now() + Duration::from_millis(step_ms);
            }
        }
        Ok(())
    })();
    pacer_stop.store(true, Ordering::Relaxed);
    let _ = pacer_thread.join();
    if seconds.is_some() {
        detector.mark("self_test");
    } else {
        detector.shutdown_snapshot();
    }
    dump_ready(&store, &mut detector, true);
    flush(&store, &mut batch);
    store.barrier()?;
    if let Some(worker) = report_worker {
        let _ = worker.join();
    }
    let _ = history_worker.join();
    FINISHED.store(true, Ordering::Relaxed);
    result?;
    if seconds.is_some() {
        let (memory, cpu) = cpu_mem::own_usage()?;
        peak_memory = peak_memory
            .max(memory)
            .max(cpu_mem::own_peak_working_set()?);
        let processors = std::thread::available_parallelism()
            .map(usize::from)
            .unwrap_or(1) as f64;
        let cpu_pct =
            (cpu - steady_cpu) as f64 / 10_000_000.0 / start.elapsed().as_secs_f64() / processors
                * 100.0;
        let total_cpu_pct = (cpu - initial_cpu) as f64
            / 10_000_000.0
            / wall_start.elapsed().as_secs_f64()
            / processors
            * 100.0;
        let mut rows = 0usize;
        let mut malformed = 0;
        for (path, _, _) in storage::managed_files(&store.root)? {
            malformed += report::read_records(&path, |_| rows += 1)?;
        }
        let state = store.status();
        let output = serde_json::json!({"self_test_seconds":start.elapsed().as_secs_f64(),"samples":total_samples,"records_validated":rows,"malformed_records":malformed,"working_set_bytes":memory,"peak_working_set_bytes":peak_memory,"cpu_pct":cpu_pct,"cpu_including_startup_pct":total_cpu_pct,"cpu_basis":"all logical processors (Task Manager convention)","resource_limits":"not yet established; measurement only","frame_etw":sources.frames.status,"kernel_etw":sources.frames.kernel_status,"ordinary_bytes":state.usage.ordinary_bytes,"protected_bytes":state.usage.protected_bytes,"omitted_jobs":state.omitted_jobs,"recording_error":state.error});
        std::fs::write(
            store.root.join("self-test-last.json"),
            serde_json::to_vec_pretty(&output)?,
        )?;
        println!("{}", serde_json::to_string_pretty(&output)?);
        ensure!(
            total_samples >= 2,
            "Self-test did not collect enough samples"
        );
        ensure!(malformed == 0, "Malformed stored records");
        ensure!(
            state.omitted_jobs == 0 && state.error.is_empty(),
            "Recording incomplete; see self-test-last.json"
        );
    }
    Ok(())
}

#[cfg(test)]
mod launch_tests {
    use super::*;

    #[test]
    fn portable_launch_keeps_data_beside_executable() {
        let mut cli = Cli::parse_from(["stutter-watch"]);
        portable_launch(
            &mut cli,
            Path::new(r"C:\Portable Apps\Stutter Watch\stutter-watch.exe"),
        );
        assert_eq!(
            cli.config,
            Path::new(r"C:\Portable Apps\Stutter Watch\config.toml")
        );
        assert!(cli.panel);
        assert!(cli.command.is_none());
        assert!(cli.self_test.is_none());
    }

    #[test]
    fn explicit_run_remains_background_and_uses_selected_config() {
        let cli = Cli::parse_from(["stutter-watch", "--config", "custom.toml", "run"]);
        assert!(!cli.panel);
        assert_eq!(cli.config, Path::new("custom.toml"));
        assert!(matches!(cli.command, Some(Command::Run)));
    }
}

#[cfg(test)]
mod configuration_tests {
    use super::*;
    use std::os::windows::fs::OpenOptionsExt;

    #[test]
    fn failed_save_cancels_lower_quota_without_losing_configuration_or_captures() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("config.toml");
        let mut current = Config {
            logs_dir: temp.path().join("logs"),
            hotkey: "Ctrl+Shift+F24".into(),
            ..Config::default()
        };
        current.hud.hotkey = "Ctrl+Shift+F23".into();
        current.collection.set_flags([false; 14]);
        current.save(&path).unwrap();
        let original = std::fs::read(&path).unwrap();
        let mut recorder = recorder::Recorder::new(&current).unwrap();
        let capture = current.logs_dir.join("stutter-existing.swlog");
        std::fs::write(&capture, vec![b'x'; 2_000_001]).unwrap();
        let dashboard = Arc::new(Mutex::new(panel::Dashboard::new(&current)));
        let (ui, _receiver) =
            tray::Ui::start(dashboard, false, &current.hotkey, false, false).unwrap();
        let mut sources = sources::Sources::new(&current, false).unwrap();
        let mut updated = current.clone();
        updated.history.ordinary_budget_bytes = 1_000_000;
        let guard = std::fs::OpenOptions::new()
            .read(true)
            .share_mode(0)
            .open(&path)
            .unwrap();
        assert!(
            commit_configuration(
                &path,
                &mut current,
                updated,
                &ui,
                &mut recorder,
                &mut sources,
                true
            )
            .is_err()
        );
        drop(guard);
        assert_eq!(std::fs::read(&path).unwrap(), original);
        assert_eq!(current.history.ordinary_budget_bytes, 1_000_000_000);
        assert_eq!(recorder.root, current.logs_dir);
        recorder.append(Record::Event {
            ts_ms: now_ms(),
            name: "after_failed_apply".into(),
            detail: String::new(),
        });
        recorder.barrier().unwrap();
        assert_eq!(std::fs::metadata(capture).unwrap().len(), 2_000_001);
    }
}
