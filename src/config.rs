use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MonitorChart {
    CpuRam,
    DiskLatency,
    DpcIsr,
    GpuVram,
    PresentUi,
}

impl MonitorChart {
    pub const ALL: [MonitorChart; 5] = [
        Self::CpuRam,
        Self::DiskLatency,
        Self::DpcIsr,
        Self::GpuVram,
        Self::PresentUi,
    ];

    pub fn label_key(self) -> &'static str {
        match self {
            Self::CpuRam => "graph_cpu",
            Self::DiskLatency => "graph_disk",
            Self::DpcIsr => "graph_dpc",
            Self::GpuVram => "graph_gpu",
            Self::PresentUi => "graph_response",
        }
    }

    pub fn series(self) -> &'static [usize] {
        match self {
            Self::CpuRam => &[0, 1],
            Self::DiskLatency => &[2, 7],
            Self::DpcIsr => &[5, 6],
            Self::GpuVram => &[8, 9],
            Self::PresentUi => &[3, 4],
        }
    }
}

pub fn default_monitor_charts() -> [MonitorChart; 4] {
    [
        MonitorChart::CpuRam,
        MonitorChart::DiskLatency,
        MonitorChart::PresentUi,
        MonitorChart::GpuVram,
    ]
}

pub fn default_ui_scale_pct() -> u8 {
    100
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Config {
    pub linux: Linux,
    pub diagnostics: Diagnostics,
    pub schema_version: u32,
    pub collection: Collection,
    pub history: History,
    pub privacy: Privacy,
    pub tray_display: TrayDisplay,
    pub updates: Updates,
    pub mcp: McpConfig,
    #[serde(default)]
    pub game_profiles: BTreeMap<String, crate::game_profile::GameProfile>,
    #[serde(default = "default_monitor_charts")]
    pub monitor_charts: [MonitorChart; 4],
    #[serde(default = "default_ui_scale_pct")]
    pub ui_scale_pct: u8,
    pub hud: HudConfig,
    pub language: String,
    pub sample_ms: u64,
    pub ring_seconds: u64,
    pub flush_seconds: u64,
    pub detailed_logs: bool,
    pub logs_dir: PathBuf,
    pub rotate_mb: u64,
    pub max_disk_mb: u64,
    pub retention_days: u64,
    pub pre_seconds: u64,
    pub post_seconds: u64,
    pub manual_seconds: u64,
    pub manual_post_seconds: u64,
    pub cooldown_seconds: u64,
    pub frame_ms: f64,
    pub dwm_ms: f64,
    pub hung_ms: u64,
    pub disk_latency_ms: f64,
    pub disk_queue: f64,
    pub dpc_pct: f64,
    pub driver_spike_ms: f64,
    pub hotkey: String,
    pub tray: bool,
    pub autostart_elevated: bool,
    pub nvml: bool,
    pub nvidia_tgp_w: f64,
    pub etw: bool,
    pub kernel_etw: bool,
    pub boot_seconds: u64,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            linux: Linux::default(),
            diagnostics: Diagnostics::default(),
            schema_version: 2,
            collection: Collection::default(),
            history: History::default(),
            privacy: Privacy::default(),
            tray_display: TrayDisplay::default(),
            updates: Updates::default(),
            mcp: McpConfig::default(),
            game_profiles: BTreeMap::new(),
            monitor_charts: default_monitor_charts(),
            ui_scale_pct: default_ui_scale_pct(),
            hud: HudConfig::default(),
            language: "en".into(),
            sample_ms: 500,
            ring_seconds: 35,
            flush_seconds: 60,
            detailed_logs: true,
            logs_dir: "logs".into(),
            rotate_mb: 20,
            max_disk_mb: 500,
            retention_days: 7,
            pre_seconds: 15,
            post_seconds: 5,
            manual_seconds: 30,
            manual_post_seconds: 10,
            cooldown_seconds: 10,
            frame_ms: 100.0,
            dwm_ms: 100.0,
            hung_ms: 150,
            disk_latency_ms: 50.0,
            disk_queue: 4.0,
            dpc_pct: 15.0,
            driver_spike_ms: 2.0,
            hotkey: "Ctrl+Shift+F12".into(),
            tray: true,
            autostart_elevated: false,
            nvml: true,
            nvidia_tgp_w: 40.0,
            etw: true,
            kernel_etw: true,
            boot_seconds: 180,
        }
    }
}

/// Deeper sources are explicit opt-ins and never change OS permissions or policies.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Diagnostics {
    pub hard_faults: bool,
    pub task_delays: bool,
    pub sensors: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Linux {
    pub pressure: bool,
    pub global_shortcut: bool,
}
impl Default for Linux {
    fn default() -> Self {
        Self {
            pressure: true,
            global_shortcut: true,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum UpdateChannel {
    #[default]
    Stable,
    Beta,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Updates {
    pub auto_check: bool,
    pub check_interval_hours: u64,
    pub last_checked_epoch_s: u64,
    pub dismissed_version: String,
    pub channel: UpdateChannel,
}
impl Default for Updates {
    fn default() -> Self {
        Self {
            auto_check: true,
            check_interval_hours: 12,
            last_checked_epoch_s: 0,
            dismissed_version: String::new(),
            channel: UpdateChannel::Stable,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct McpScopes {
    pub read: bool,
    pub additive: bool,
    pub configure: bool,
    pub destructive: bool,
}
impl Default for McpScopes {
    fn default() -> Self {
        Self {
            read: true,
            additive: false,
            configure: false,
            destructive: false,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct McpConfig {
    /// Disabled by default; users explicitly enable MCP in Settings -> AI Access.
    pub enabled: bool,
    pub allow_stdio: bool,
    pub allow_http: bool,
    pub http_port: u16,
    pub bearer_token: String,
    pub scopes: McpScopes,
    pub redact_private: bool,
    pub audit_log: bool,
    pub import_allowlist: Vec<PathBuf>,
}
impl Default for McpConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            allow_stdio: true,
            allow_http: false,
            http_port: 47821,
            bearer_token: String::new(),
            scopes: McpScopes::default(),
            redact_private: true,
            audit_log: true,
            import_allowlist: Vec::new(),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct TrayDisplay {
    pub status: bool,
    pub cpu: bool,
    pub memory: bool,
    pub gpu: bool,
    pub disk_latency: bool,
    pub dpc: bool,
    pub window_response: bool,
}
impl Default for TrayDisplay {
    fn default() -> Self {
        Self {
            status: true,
            cpu: true,
            memory: true,
            gpu: false,
            disk_latency: false,
            dpc: false,
            window_response: false,
        }
    }
}
impl TrayDisplay {
    pub fn flags(&self) -> [bool; 7] {
        [
            self.status,
            self.cpu,
            self.memory,
            self.gpu,
            self.disk_latency,
            self.dpc,
            self.window_response,
        ]
    }
    pub fn set_flags(&mut self, flags: [bool; 7]) {
        [
            self.status,
            self.cpu,
            self.memory,
            self.gpu,
            self.disk_latency,
            self.dpc,
            self.window_response,
        ] = flags;
    }
}

impl Config {
    pub fn load(path: &Path) -> Result<Self> {
        if !path.exists() {
            if let Some(parent) = path.parent().filter(|p| !p.as_os_str().is_empty()) {
                std::fs::create_dir_all(parent)?;
            }
            std::fs::write(path, toml::to_string_pretty(&Self::default())?)?;
        }
        Self::read_existing(path)
    }

    /// Read and migrate an existing configuration without writing anything.
    pub fn read_existing(path: &Path) -> Result<Self> {
        use std::io::Read;
        const MAX_CONFIG_BYTES: u64 = 2 * 1024 * 1024;
        let link_metadata = std::fs::symlink_metadata(path)?;
        ensure!(
            link_metadata.is_file() && !link_metadata.file_type().is_symlink(),
            "Configuration is not a plain file"
        );
        #[cfg(windows)]
        {
            use std::os::windows::fs::MetadataExt;
            ensure!(
                link_metadata.file_attributes() & 0x400 == 0,
                "Configuration is a reparse point"
            );
        }
        ensure!(
            std::fs::metadata(path)?.is_file(),
            "Configuration is not a plain file"
        );
        let file = std::fs::File::open(path)?;
        ensure!(
            file.metadata()?.is_file(),
            "Configuration is not a regular file"
        );
        let mut text = String::new();
        file.take(MAX_CONFIG_BYTES + 1).read_to_string(&mut text)?;
        ensure!(
            text.len() as u64 <= MAX_CONFIG_BYTES,
            "Configuration exceeds 2 MiB limit"
        );
        let document: toml::Value = toml::from_str(&text)?;
        let mut config: Self =
            toml::from_str(&text).with_context(|| format!("Invalid config: {}", path.display()))?;
        if document.get("schema_version").is_none() {
            // Legacy max_disk_mb was MiB. Preserve explicitly supplied limits exactly.
            if document.get("max_disk_mb").is_some() {
                config.history.ordinary_budget_bytes = config.max_disk_mb.saturating_mul(1_048_576);
            }
            if document.get("retention_days").is_some() {
                config.history.retention_hours = config.retention_days.saturating_mul(24);
            }
            if document.get("detailed_logs").is_some() && !config.detailed_logs {
                config.history.mode = HistoryMode::Summary;
            }
            if document.get("etw").is_some() {
                config.collection.frames = config.etw;
            }
            if document.get("kernel_etw").is_some() {
                config.collection.dpc_events = config.kernel_etw;
            }
            if document.get("nvml").is_some() {
                config.collection.gpu_details = config.nvml;
            }
            if document.get("boot_seconds").is_some() {
                config.collection.boot = config.boot_seconds > 0;
            }
        }
        if document.get("hud").and_then(|h| h.get("graphs")).is_none() {
            config.hud.sync_graphs_from_legacy();
        }
        // Older releases accepted identical recording and HUD bindings. Windows
        // cannot register that pair twice, so repair it in memory before startup
        // validation instead of making an otherwise readable user config fatal.
        if let (Ok(recording), Ok(hud)) = (
            crate::hotkey::parse_hotkey(&config.hotkey),
            crate::hotkey::parse_hotkey(&config.hud.hotkey),
        ) && recording == hud
        {
            config.hud.hotkey = (1..=24)
                .map(|number| format!("Ctrl+Shift+F{number}"))
                .find(|candidate| {
                    crate::hotkey::parse_hotkey(candidate).is_ok_and(|binding| binding != recording)
                })
                .context("No distinct HUD hotkey is available")?;
        }
        config.canonicalize_game_profiles()?;
        config.validate()?;
        config.hud.normalize_graph_ids();
        if config.logs_dir.is_relative() {
            config.logs_dir = std::path::absolute(path)?
                .parent()
                .unwrap_or(Path::new("."))
                .join(&config.logs_dir);
        }
        Ok(config)
    }

    pub fn validate(&self) -> Result<()> {
        ensure!(
            self.game_profiles.len() <= 256,
            "At most 256 game profiles are supported"
        );
        for key in self.game_profiles.keys() {
            crate::game_profile::validate_key(key)?;
        }
        ensure!(
            self.schema_version == 2,
            "Unsupported config schema_version"
        );
        ensure!(
            (1_000_000..=100_000_000_000).contains(&self.history.ordinary_budget_bytes),
            "Invalid ordinary history budget"
        );
        ensure!(
            (1..=876_000).contains(&self.history.retention_hours),
            "Invalid history retention"
        );
        ensure!(
            (1..=60).contains(&self.history.summary_seconds),
            "Invalid summary interval"
        );
        ensure!(
            self.history.reserve_free_bytes >= 1_000_000,
            "Invalid disk reserve"
        );
        ensure!(
            (1..=30).contains(&self.manual_post_seconds),
            "manual_post_seconds must be 1..30"
        );
        ensure!(
            (1..=20).contains(&self.collection.process_limit),
            "process_limit must be 1..20"
        );
        ensure!(
            ["uk", "en", "pl", "de", "fr", "es", "pt", "ru", "zh", "ja"]
                .contains(&self.language.as_str()),
            "Unsupported language"
        );
        ensure!(
            (100..=5000).contains(&self.sample_ms),
            "sample_ms must be 100..5000"
        );
        ensure!(
            (10..=300).contains(&self.flush_seconds),
            "flush_seconds must be 10..300"
        );
        ensure!(
            self.ring_seconds >= self.manual_seconds.max(self.pre_seconds)
                && self.ring_seconds <= 120,
            "ring_seconds must cover pre_seconds and manual_seconds and be <= 120"
        );
        ensure!(
            self.pre_seconds > 0
                && self.manual_seconds > 0
                && (1..=30).contains(&self.post_seconds),
            "invalid incident window"
        );
        ensure!(
            self.rotate_mb > 0 && self.rotate_mb <= self.max_disk_mb && self.max_disk_mb <= 100_000,
            "invalid disk limits"
        );
        ensure!(
            (1..=36500).contains(&self.retention_days)
                && (1..=3600).contains(&self.cooldown_seconds)
                && self.boot_seconds <= 600,
            "invalid retention, cooldown or boot duration"
        );
        for value in [
            self.frame_ms,
            self.dwm_ms,
            self.disk_latency_ms,
            self.disk_queue,
            self.dpc_pct,
            self.driver_spike_ms,
            self.nvidia_tgp_w,
        ] {
            ensure!(
                value.is_finite() && value > 0.0,
                "thresholds must be finite and positive"
            );
        }
        ensure!(
            (100..=10_000).contains(&self.hung_ms),
            "hung_ms must be 100..10000"
        );
        ensure!(
            (1..=720).contains(&self.updates.check_interval_hours),
            "updates.check_interval_hours must be 1..720"
        );
        ensure!(
            self.mcp.http_port >= 1024,
            "mcp.http_port must be 1024..65535"
        );
        ensure!(
            self.mcp.bearer_token.len() <= 256,
            "mcp.bearer_token must be at most 256 bytes"
        );
        ensure!(
            !self.mcp.allow_http || self.mcp.bearer_token.len() >= 16,
            "mcp.bearer_token must be at least 16 characters when mcp.allow_http is enabled"
        );
        ensure!(
            self.mcp.import_allowlist.len() <= 32,
            "mcp.import_allowlist may contain at most 32 paths"
        );
        ensure!(
            self.hud.opacity_pct <= 100,
            "hud.opacity_pct must be 0..100"
        );
        ensure!(
            (8..=20).contains(&self.hud.font_size),
            "hud.font_size must be 8..20"
        );
        ensure!(
            (75..=150).contains(&self.ui_scale_pct),
            "ui_scale_pct must be 75..150"
        );
        ensure!(
            (75..=200).contains(&self.hud.scale_pct),
            "hud.scale_pct must be 75..200"
        );
        ensure!(
            (120..=600).contains(&self.hud.graph_width),
            "hud.graph_width must be 120..600"
        );
        ensure!(
            (24..=140).contains(&self.hud.graph_height),
            "hud.graph_height must be 24..140"
        );
        ensure!(
            self.hud.margin_x <= 500 && self.hud.margin_y <= 500,
            "hud.margin_x/y must be 0..500"
        );
        ensure!(
            self.hud.graphs.len() <= 16,
            "hud.graphs must have at most 16 graphs"
        );
        ensure!(
            (50..=500).contains(&self.collection.game_sample_ms),
            "collection.game_sample_ms must be 50..500"
        );
        crate::hotkey::parse_hotkey(&self.hotkey)?;
        crate::hotkey::parse_hotkey(&self.hud.hotkey)?;
        ensure!(
            crate::hotkey::parse_hotkey(&self.hotkey)?
                != crate::hotkey::parse_hotkey(&self.hud.hotkey)?,
            "Recording and HUD hotkeys must be different"
        );
        Ok(())
    }

    /// Add, change, or remove the local override for an executable basename.
    pub fn set_game_profile(
        &mut self,
        program: &str,
        profile: Option<crate::game_profile::GameProfile>,
    ) -> Result<()> {
        let key = crate::game_profile::canonical_program_key(program)
            .ok_or_else(|| anyhow::anyhow!("Invalid game profile executable name"))?;
        match profile {
            Some(profile) => {
                ensure!(
                    self.game_profiles.contains_key(&key) || self.game_profiles.len() < 256,
                    "At most 256 game profiles are supported"
                );
                self.game_profiles.insert(key, profile);
            }
            None => {
                self.game_profiles.remove(&key);
            }
        }
        Ok(())
    }

    fn canonicalize_game_profiles(&mut self) -> Result<()> {
        let mut canonical = BTreeMap::new();
        for (key, profile) in std::mem::take(&mut self.game_profiles) {
            let normalized = crate::game_profile::canonical_program_key(&key)
                .ok_or_else(|| anyhow::anyhow!("Invalid game profile executable name"))?;
            ensure!(
                canonical.insert(normalized, profile).is_none(),
                "Duplicate game profile after executable name normalization"
            );
        }
        self.game_profiles = canonical;
        Ok(())
    }

    pub fn game_profile_for(&self, program: &str) -> Option<crate::game_profile::GameProfile> {
        crate::game_profile::canonical_program_key(program)
            .and_then(|key| self.game_profiles.get(&key).copied())
    }

    pub fn save(&self, path: &Path) -> Result<()> {
        use std::io::Write;
        use std::sync::atomic::{AtomicU64, Ordering};
        static NEXT_TEMP: AtomicU64 = AtomicU64::new(0);
        self.validate()?;
        let text = toml::to_string_pretty(self)?;
        let parent = path
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .unwrap_or(Path::new("."));
        let name = path
            .file_name()
            .context("Configuration path has no filename")?
            .to_string_lossy();
        let stamp = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)?
            .as_nanos();
        let mut temporary = None;
        for _ in 0..16 {
            let sequence = NEXT_TEMP.fetch_add(1, Ordering::Relaxed);
            let candidate = parent.join(format!(
                ".{name}.tmp-{}-{stamp}-{sequence}",
                std::process::id()
            ));
            match std::fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(&candidate)
            {
                Ok(file) => {
                    temporary = Some((candidate, file));
                    break;
                }
                Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => (),
                Err(error) => return Err(error).context("Could not prepare configuration save"),
            }
        }
        let (temp, mut file) =
            temporary.context("Could not allocate configuration temporary file")?;
        let saved = (|| -> Result<()> {
            file.write_all(text.as_bytes())?;
            file.sync_all()?;
            drop(file);
            if let Ok(metadata) = std::fs::symlink_metadata(path) {
                ensure!(
                    metadata.is_file() && !metadata.file_type().is_symlink(),
                    "Configuration target is not a regular file"
                );
                #[cfg(windows)]
                {
                    use std::os::windows::fs::MetadataExt;
                    ensure!(
                        metadata.file_attributes() & 0x400 == 0,
                        "Configuration target is a reparse point"
                    );
                }
                let backup = path.with_extension("toml.bak");
                match std::fs::OpenOptions::new()
                    .write(true)
                    .create_new(true)
                    .open(&backup)
                {
                    Ok(mut backup_file) => {
                        let backed_up = (|| -> Result<()> {
                            std::io::copy(&mut std::fs::File::open(path)?, &mut backup_file)?;
                            backup_file.sync_all()?;
                            Ok(())
                        })();
                        drop(backup_file);
                        if let Err(error) = backed_up {
                            let _ = std::fs::remove_file(backup);
                            return Err(error).context("Could not preserve previous configuration");
                        }
                    }
                    Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => (),
                    Err(error) => {
                        return Err(error).context("Could not create configuration backup");
                    }
                }
            }
            std::fs::rename(&temp, path).context("Could not replace configuration")
        })();
        if saved.is_err() {
            let _ = std::fs::remove_file(temp);
        }
        saved
    }

    /// Display, update-check and sampling-rate edits do not restart providers.
    pub fn requires_collection_restart(&self, previous: &Self) -> Result<bool> {
        let mut current = serde_json::to_value(self)?;
        let mut previous = serde_json::to_value(previous)?;
        for value in [&mut current, &mut previous] {
            let fields = value.as_object_mut().context("Invalid config object")?;
            for key in [
                "hud",
                "updates",
                "tray_display",
                "language",
                "hotkey",
                "tray",
                "autostart_elevated",
            ] {
                fields.remove(key);
            }
            if let Some(collection) = fields
                .get_mut("collection")
                .and_then(serde_json::Value::as_object_mut)
            {
                collection.remove("rate_mode");
                collection.remove("game_sample_ms");
            }
        }
        Ok(current != previous)
    }

    pub fn requires_storage_reconfigure(&self, previous: &Self) -> Result<bool> {
        Ok(self.logs_dir != previous.logs_dir
            || self.rotate_mb != previous.rotate_mb
            || serde_json::to_value(&self.history)? != serde_json::to_value(&previous.history)?)
    }
}

/// Only explicitly edited fields are applied to the current configuration.
/// A queued editor snapshot must never replace unrelated, newer settings.
#[derive(Clone, Debug, Default)]
pub struct ConfigPatch {
    changes: Vec<ConfigChange>,
}
type ConfigChange = (Vec<String>, Option<serde_json::Value>);

#[derive(Clone, Debug)]
pub enum HudGraphEdit {
    Add,
    Remove(String),
    CycleStyle(String),
    AddMetric(String, HudMetric),
    RemoveMetric(String, HudMetric),
}

impl HudGraphEdit {
    pub fn apply_to(&self, config: &mut Config) -> Result<()> {
        let graphs = &mut config.hud.graphs;
        if matches!(self, Self::Add) {
            ensure!(graphs.len() < 16, "At most 16 HUD graphs are supported");
            static NEXT_GRAPH: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
            let id = (0..17)
                .map(|_| {
                    format!(
                        "g-{}-{}-{}",
                        std::process::id(),
                        std::time::SystemTime::now()
                            .duration_since(std::time::UNIX_EPOCH)
                            .unwrap_or_default()
                            .as_nanos(),
                        NEXT_GRAPH.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
                    )
                })
                .find(|id| !graphs.iter().any(|graph| &graph.id == id))
                .context("No free HUD graph identifier")?;
            graphs.push(HudGraphConfig {
                id,
                style: HudGraphStyle::Line,
                metrics: Vec::new(),
            });
            return Ok(());
        }
        let id = match self {
            Self::Remove(id)
            | Self::CycleStyle(id)
            | Self::AddMetric(id, _)
            | Self::RemoveMetric(id, _) => id,
            Self::Add => unreachable!(),
        };
        let matches: Vec<_> = graphs
            .iter()
            .enumerate()
            .filter(|(_, graph)| &graph.id == id)
            .map(|(index, _)| index)
            .collect();
        ensure!(
            matches.len() == 1,
            "HUD graph was removed or has an ambiguous identifier"
        );
        let index = matches[0];
        match self {
            Self::Remove(_) => {
                graphs.remove(index);
            }
            Self::CycleStyle(_) => {
                graphs[index].style = match graphs[index].style {
                    HudGraphStyle::Line => HudGraphStyle::Area,
                    HudGraphStyle::Area => HudGraphStyle::Bars,
                    HudGraphStyle::Bars => HudGraphStyle::Line,
                }
            }
            Self::AddMetric(_, metric) => {
                if !graphs[index].metrics.contains(metric) {
                    graphs[index].metrics.push(*metric);
                }
            }
            Self::RemoveMetric(_, metric) => {
                graphs[index].metrics.retain(|existing| existing != metric)
            }
            Self::Add => unreachable!(),
        }
        Ok(())
    }
}

impl ConfigPatch {
    pub fn between(before: &Config, after: &Config) -> Result<Self> {
        after.validate()?;
        let before = serde_json::to_value(before)?;
        let after = serde_json::to_value(after)?;
        let mut patch = Self::default();
        diff_config(&before, &after, &mut Vec::new(), &mut patch.changes);
        Ok(patch)
    }

    pub fn apply_to(&self, current: &Config) -> Result<Config> {
        let mut value = serde_json::to_value(current)?;
        for (path, replacement) in &self.changes {
            let (name, parents) = path.split_last().context("Empty config patch path")?;
            let mut parent = &mut value;
            for part in parents {
                parent = parent
                    .as_object_mut()
                    .context("Config patch parent is not an object")?
                    .entry(part)
                    .or_insert_with(|| serde_json::json!({}));
            }
            let object = parent
                .as_object_mut()
                .context("Config patch target is not an object")?;
            if let Some(replacement) = replacement {
                object.insert(name.clone(), replacement.clone());
            } else {
                object.remove(name);
            }
        }
        let updated: Config = serde_json::from_value(value)?;
        updated.validate()?;
        Ok(updated)
    }
}

fn diff_config(
    before: &serde_json::Value,
    after: &serde_json::Value,
    path: &mut Vec<String>,
    changes: &mut Vec<ConfigChange>,
) {
    if before == after {
        return;
    }
    if let (Some(before), Some(after)) = (before.as_object(), after.as_object()) {
        for (key, value) in after {
            path.push(key.clone());
            if let Some(previous) = before.get(key) {
                diff_config(previous, value, path, changes);
            } else {
                changes.push((path.clone(), Some(value.clone())));
            }
            path.pop();
        }
        for key in before.keys().filter(|key| !after.contains_key(*key)) {
            path.push(key.clone());
            changes.push((path.clone(), None));
            path.pop();
        }
    } else {
        changes.push((path.clone(), Some(after.clone())));
    }
}

pub use core_model::HistoryMode;

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct History {
    pub mode: HistoryMode,
    pub ordinary_budget_bytes: u64,
    pub retention_hours: u64,
    pub summary_seconds: u64,
    pub reserve_free_bytes: u64,
}
impl Default for History {
    fn default() -> Self {
        Self {
            mode: HistoryMode::Lossless,
            ordinary_budget_bytes: 1_000_000_000,
            retention_hours: 168,
            summary_seconds: 5,
            reserve_free_bytes: 256_000_000,
        }
    }
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Privacy {
    pub window_titles: bool,
}

pub use core_model::{Collection, RateMode};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum HudCorner {
    #[default]
    TopLeft,
    TopRight,
    BottomLeft,
    BottomRight,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum HudLayout {
    #[default]
    StackedGraph,
    CompactBar,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum HudMetric {
    #[default]
    FrametimeMs,
    Fps,
    CpuPct,
    GpuPct,
    GpuTempC,
    GpuClockMHz,
    GpuPowerW,
    VramPct,
    RamPct,
    DpcPct,
    DiskLatencyMs,
    PresentWorkMs,
    WindowResponseMs,
}

impl HudMetric {
    pub const ALL: [HudMetric; 13] = [
        HudMetric::FrametimeMs,
        HudMetric::Fps,
        HudMetric::CpuPct,
        HudMetric::GpuPct,
        HudMetric::GpuTempC,
        HudMetric::GpuClockMHz,
        HudMetric::GpuPowerW,
        HudMetric::VramPct,
        HudMetric::RamPct,
        HudMetric::DpcPct,
        HudMetric::DiskLatencyMs,
        HudMetric::PresentWorkMs,
        HudMetric::WindowResponseMs,
    ];

    pub fn key(self) -> &'static str {
        match self {
            Self::FrametimeMs => "metric_frametime",
            Self::Fps => "fps",
            Self::CpuPct => "cpu_total",
            Self::GpuPct => "gpu",
            Self::GpuTempC => "metric_gpu_temp",
            Self::GpuClockMHz => "metric_gpu_clock",
            Self::GpuPowerW => "metric_gpu_power",
            Self::VramPct => "linux_vram",
            Self::RamPct => "memory",
            Self::DpcPct => "dpc",
            Self::DiskLatencyMs => "metric_disk_latency",
            Self::PresentWorkMs => "metric_present_work",
            Self::WindowResponseMs => "window_response",
        }
    }

    pub fn short_label(self) -> &'static str {
        match self {
            Self::FrametimeMs => "FT",
            Self::Fps => "FPS",
            Self::CpuPct => "CPU",
            Self::GpuPct => "GPU",
            Self::GpuTempC => "GTMP",
            Self::GpuClockMHz => "GCLK",
            Self::GpuPowerW => "GPWR",
            Self::VramPct => "VRAM",
            Self::RamPct => "RAM",
            Self::DpcPct => "DPC",
            Self::DiskLatencyMs => "DISK",
            Self::PresentWorkMs => "PRES",
            Self::WindowResponseMs => "WND",
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum HudGraphStyle {
    #[default]
    Line,
    Area,
    Bars,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum HudAccent {
    #[default]
    RtssOrange,
    Severity,
    Cyan,
    Green,
    White,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct HudGraphConfig {
    pub id: String,
    pub style: HudGraphStyle,
    pub metrics: Vec<HudMetric>,
}

impl Default for HudGraphConfig {
    fn default() -> Self {
        Self {
            id: "g1".into(),
            style: HudGraphStyle::Line,
            metrics: vec![HudMetric::FrametimeMs],
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct HudConfig {
    pub enabled: bool,
    pub hotkey: String,
    pub auto_show_in_game: bool,
    pub corner: HudCorner,
    pub layout: HudLayout,
    pub opacity_pct: u8,
    pub font_size: u8,
    pub scale_pct: u8,
    pub accent: HudAccent,
    pub text_outline: bool,
    pub margin_x: u16,
    pub margin_y: u16,
    pub graph_width: u16,
    pub graph_height: u16,
    pub show_fps: bool,
    pub show_low_1pct: bool,
    pub show_frame_ms: bool,
    pub show_frametime_graph: bool,
    pub show_fps_graph: bool,
    pub show_cpu: bool,
    pub show_gpu: bool,
    pub show_gpu_temp: bool,
    pub show_gpu_clock: bool,
    pub show_gpu_power: bool,
    pub show_vram: bool,
    pub show_ram: bool,
    pub show_dpc_delay: bool,
    pub graphs: Vec<HudGraphConfig>,
}
impl Default for HudConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            hotkey: "Ctrl+Shift+F11".into(),
            auto_show_in_game: false,
            corner: HudCorner::TopLeft,
            layout: HudLayout::StackedGraph,
            opacity_pct: 85,
            font_size: 11,
            scale_pct: 100,
            accent: HudAccent::RtssOrange,
            text_outline: true,
            margin_x: 14,
            margin_y: 14,
            graph_width: 220,
            graph_height: 42,
            show_fps: true,
            show_low_1pct: true,
            show_frame_ms: true,
            show_frametime_graph: true,
            show_fps_graph: true,
            show_cpu: true,
            show_gpu: true,
            show_gpu_temp: true,
            show_gpu_clock: false,
            show_gpu_power: false,
            show_vram: false,
            show_ram: true,
            show_dpc_delay: false,
            graphs: vec![
                HudGraphConfig {
                    id: "g1".into(),
                    style: HudGraphStyle::Line,
                    metrics: vec![HudMetric::FrametimeMs],
                },
                HudGraphConfig {
                    id: "g2".into(),
                    style: HudGraphStyle::Line,
                    metrics: vec![HudMetric::Fps],
                },
            ],
        }
    }
}
impl HudConfig {
    fn normalize_graph_ids(&mut self) {
        let mut reserved: std::collections::HashSet<_> =
            self.graphs.iter().map(|graph| graph.id.clone()).collect();
        let mut seen = std::collections::HashSet::new();
        // Older editors could reuse an ID after deleting a graph. Preserve every graph,
        // assigning a deterministic unused ID only where identity is empty or ambiguous.
        for graph in &mut self.graphs {
            if (graph.id.is_empty() || !seen.insert(graph.id.clone()))
                && let Some(id) = (1..=17)
                    .map(|index| format!("g{index}"))
                    .find(|id| !reserved.contains(id))
            {
                reserved.insert(id.clone());
                seen.insert(id.clone());
                graph.id = id;
            }
        }
    }

    pub fn sync_graphs_from_legacy(&mut self) {
        let mut list = Vec::new();
        if self.show_frametime_graph {
            list.push(HudGraphConfig {
                id: "g1".into(),
                style: HudGraphStyle::Line,
                metrics: vec![HudMetric::FrametimeMs],
            });
        }
        if self.show_fps_graph {
            list.push(HudGraphConfig {
                id: "g2".into(),
                style: HudGraphStyle::Line,
                metrics: vec![HudMetric::Fps],
            });
        }
        self.graphs = list;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn old_configs_get_tray_defaults_and_choices_survive_save() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("config.toml");
        std::fs::write(&path, "schema_version = 2\nsample_ms = 1000\n").unwrap();
        let mut config = Config::load(&path).unwrap();
        assert_eq!(config.tray_display, TrayDisplay::default());
        assert_eq!(config.diagnostics, Diagnostics::default());
        config.diagnostics.task_delays = true;
        config.diagnostics.hard_faults = true;
        config.diagnostics.sensors = true;
        config
            .tray_display
            .set_flags([false, false, true, true, true, false, true]);
        config.save(&path).unwrap();
        let restored = Config::load(&path).unwrap();
        assert_eq!(restored.tray_display, config.tray_display);
        assert_eq!(restored.diagnostics, config.diagnostics);
        assert_eq!(restored.sample_ms, 1000);
        assert_eq!(restored.collection.flags(), config.collection.flags());
    }
    #[test]
    fn migration_preserves_explicit_mib_and_age_without_overwriting_the_file() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("old.toml");
        let original = "max_disk_mb = 500\nretention_days = 7\ndetailed_logs = false\netw = false\nnvml = false\n";
        std::fs::write(&path, original).unwrap();
        let c = Config::load(&path).unwrap();
        assert_eq!(c.history.ordinary_budget_bytes, 524_288_000);
        assert_eq!(c.history.retention_hours, 168);
        assert_eq!(c.history.mode, HistoryMode::Summary);
        assert!(!c.collection.frames);
        assert!(!c.collection.gpu_details);
        assert!(!c.privacy.window_titles);
        assert_eq!(std::fs::read_to_string(&path).unwrap(), original);
        c.save(&path).unwrap();
        let reopened = Config::load(&path).unwrap();
        assert_eq!(c.logs_dir, reopened.logs_dir);
        assert_eq!(
            std::fs::read_to_string(path.with_extension("toml.bak")).unwrap(),
            original
        );
    }
    #[test]
    fn new_install_has_decimal_1gb_7d_and_private_titles() {
        let dir = tempfile::tempdir().unwrap();
        let c = Config::load(&dir.path().join("config.toml")).unwrap();
        assert_eq!(c.history.ordinary_budget_bytes, 1_000_000_000);
        assert_eq!(c.history.retention_hours, 168);
        assert!(!c.privacy.window_titles);
        assert!(!c.collection.gpu_details);
        assert_eq!(c.manual_post_seconds, 10);
    }
    #[test]
    fn rejects_invalid_thresholds_and_overflowing_retention() {
        let mut config = Config::default();
        assert!(config.validate().is_ok());
        config.frame_ms = f64::NAN;
        assert!(config.validate().is_err());
        config.frame_ms = 100.0;
        config.retention_days = u64::MAX;
        assert!(config.validate().is_err());
        config.retention_days = 7;
        config.ring_seconds = 10;
        assert!(config.validate().is_err());
        assert!(toml::from_str::<Config>("sample_mss = 500").is_err());
    }
    #[test]
    fn creates_config_and_resolves_log_paths_relative_to_it() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("sub/config.toml");
        let config = Config::load(&path).unwrap();
        assert_eq!(config.logs_dir, path.parent().unwrap().join("logs"));
        assert!(Config::load(&path).is_ok());
    }
    #[test]
    fn old_config_without_updates_loads_defaults_and_rejects_bad_interval() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("legacy.toml");
        std::fs::write(&path, "schema_version = 2\nlanguage = \"en\"\n").unwrap();
        let mut config = Config::load(&path).unwrap();
        assert!(config.updates.auto_check);
        assert_eq!(config.updates.check_interval_hours, 12);
        config.updates.check_interval_hours = 0;
        assert!(config.validate().is_err());
    }
    #[test]
    fn old_config_without_hud_loads_defaults_and_validates_bounds() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("legacy_hud.toml");
        std::fs::write(&path, "schema_version = 2\n").unwrap();
        let mut config = Config::load(&path).unwrap();
        assert!(!config.hud.enabled);
        assert_eq!(config.hud.hotkey, "Ctrl+Shift+F11");
        assert_eq!(config.hud.corner, HudCorner::TopLeft);
        assert_eq!(config.collection.rate_mode, RateMode::AutoGame);
        assert_eq!(config.collection.game_sample_ms, 100);
        config.hud.opacity_pct = 0;
        assert!(config.validate().is_ok());
        config.hud.opacity_pct = 101;
        assert!(config.validate().is_err());
        config.hud.opacity_pct = 85;
        config.collection.game_sample_ms = 10;
        assert!(config.validate().is_err());
    }
    #[test]
    fn legacy_hud_graph_flags_migrate_and_new_fields_validate() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("legacy_hud_graphs.toml");
        std::fs::write(
            &path,
            "schema_version = 2\n[hud]\nshow_frametime_graph = true\nshow_fps_graph = false\n",
        )
        .unwrap();
        let mut config = Config::load(&path).unwrap();
        assert_eq!(config.hud.graphs.len(), 1);
        assert_eq!(config.hud.graphs[0].metrics, vec![HudMetric::FrametimeMs]);
        config.hud.graph_width = 119;
        assert!(config.validate().is_err());
        config.hud.graph_width = 240;
        config.hud.scale_pct = 201;
        assert!(config.validate().is_err());
        config.hud.scale_pct = 100;
        assert!(config.validate().is_ok());
    }
}

#[cfg(test)]
mod transaction_tests {
    use super::*;

    #[test]
    fn read_existing_never_creates_or_rewrites_configuration() {
        let dir = tempfile::tempdir().unwrap();
        let missing = dir.path().join("missing/config.toml");
        assert!(Config::read_existing(&missing).is_err());
        assert!(!missing.parent().unwrap().exists());
        let path = dir.path().join("legacy.toml");
        let original = "max_disk_mb = 500\nretention_days = 7\netw = false\n";
        std::fs::write(&path, original).unwrap();
        let config = Config::read_existing(&path).unwrap();
        assert_eq!(config.history.ordinary_budget_bytes, 524_288_000);
        assert_eq!(std::fs::read_to_string(&path).unwrap(), original);
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 1);
    }

    #[test]
    fn read_existing_repairs_legacy_duplicate_hotkeys_in_memory() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("legacy_duplicate_hotkeys.toml");
        let original =
            "schema_version = 2\nhotkey = \"Ctrl+Shift+F11\"\n[hud]\nhotkey = \"Ctrl+Shift+F11\"\n";
        std::fs::write(&path, original).unwrap();

        let config = Config::read_existing(&path).unwrap();

        assert_eq!(config.hotkey, "Ctrl+Shift+F11");
        assert_eq!(config.hud.hotkey, "Ctrl+Shift+F1");
        assert!(config.validate().is_ok());
        assert_eq!(std::fs::read_to_string(&path).unwrap(), original);
    }

    #[test]
    fn queued_edits_preserve_other_editors_and_survive_restart() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.toml");
        let before = Config::default();
        let mut hud = before.clone();
        hud.hud.enabled = true;
        let mut tray = before.clone();
        tray.tray_display.cpu = false;
        let mut updates = before.clone();
        updates.updates.last_checked_epoch_s = 42;
        let mut settings = before.clone();
        settings.collection.frames = false;
        let mut current = before.clone();
        for desired in [hud, tray, updates, settings] {
            current = ConfigPatch::between(&before, &desired)
                .unwrap()
                .apply_to(&current)
                .unwrap();
            current.save(&path).unwrap();
        }
        let restored = Config::read_existing(&path).unwrap();
        assert!(restored.hud.enabled);
        assert!(!restored.tray_display.cpu);
        assert_eq!(restored.updates.last_checked_epoch_s, 42);
        assert!(!restored.collection.frames);
    }

    #[test]
    fn display_edits_do_not_restart_storage_or_providers() {
        let before = Config::default();
        let mut after = before.clone();
        after.hud.enabled = true;
        after.hud.graphs.clear();
        after.tray_display.cpu = false;
        after.collection.rate_mode = RateMode::High;
        after.updates.last_checked_epoch_s = 42;
        assert!(!after.requires_collection_restart(&before).unwrap());
        assert!(!after.requires_storage_reconfigure(&before).unwrap());
        after.history.ordinary_budget_bytes += 1;
        assert!(after.requires_storage_reconfigure(&before).unwrap());
    }

    #[test]
    fn failed_atomic_save_preserves_unrelated_files_and_cleans_own_temporary() {
        let dir = tempfile::tempdir().unwrap();
        let target = dir.path().join("config.toml");
        std::fs::create_dir(&target).unwrap();
        let keep = target.join("keep");
        std::fs::write(&keep, b"preserve").unwrap();
        assert!(Config::default().save(&target).is_err());
        assert_eq!(std::fs::read(&keep).unwrap(), b"preserve");
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 1);
    }

    #[test]
    fn graph_edits_are_serialized_by_identity_and_never_reuse_an_existing_id() {
        let mut config = Config::default();
        config.hud.graphs.clear();
        for _ in 0..16 {
            HudGraphEdit::Add.apply_to(&mut config).unwrap();
        }
        let first_id = config.hud.graphs[0].id.clone();
        let deleted_id = config.hud.graphs[2].id.clone();
        assert!(HudGraphEdit::Add.apply_to(&mut config).is_err());
        HudGraphEdit::Remove(deleted_id.clone())
            .apply_to(&mut config)
            .unwrap();
        HudGraphEdit::Add.apply_to(&mut config).unwrap();
        assert!(!config.hud.graphs.iter().any(|graph| graph.id == deleted_id));
        let ids: std::collections::HashSet<_> = config
            .hud
            .graphs
            .iter()
            .map(|graph| graph.id.as_str())
            .collect();
        assert_eq!(ids.len(), 16);
        for _ in 0..2 {
            HudGraphEdit::AddMetric(first_id.clone(), HudMetric::CpuPct)
                .apply_to(&mut config)
                .unwrap();
        }
        assert_eq!(config.hud.graphs[0].metrics, [HudMetric::CpuPct]);
        HudGraphEdit::CycleStyle(first_id)
            .apply_to(&mut config)
            .unwrap();
        assert_eq!(config.hud.graphs[0].style, HudGraphStyle::Area);
        assert!(
            HudGraphEdit::Remove("missing".into())
                .apply_to(&mut config)
                .is_err()
        );
    }

    #[test]
    fn game_profiles_canonicalize_on_read_setter_and_round_trip() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.toml");
        std::fs::write(
            &path,
            "[game_profiles]\n\"CS2.EXE\" = \"game\"\n\"C:\\\\Games\\\\Chrome.exe\" = \"not_game\"\n",
        )
        .unwrap();
        let mut config = Config::read_existing(&path).unwrap();
        assert_eq!(
            config.game_profiles.get("cs2"),
            Some(&crate::game_profile::GameProfile::Game)
        );
        assert_eq!(
            config.game_profiles.get("chrome"),
            Some(&crate::game_profile::GameProfile::NotGame)
        );
        config
            .set_game_profile(
                "C:\\Games\\Foo.EXE",
                Some(crate::game_profile::GameProfile::NotGame),
            )
            .unwrap();
        assert_eq!(
            config.game_profile_for("/Games/FOO.exe"),
            Some(crate::game_profile::GameProfile::NotGame)
        );
        config.save(&path).unwrap();
        let restored = Config::read_existing(&path).unwrap();
        assert_eq!(
            restored.game_profile_for("foo"),
            Some(crate::game_profile::GameProfile::NotGame)
        );
    }

    #[test]
    fn game_profile_paths_are_bounded_and_normalization_collisions_are_rejected() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.toml");
        std::fs::write(
            &path,
            "[game_profiles]\ncs2 = \"game\"\n\"CS2.EXE\" = \"not_game\"\n",
        )
        .unwrap();
        assert!(Config::read_existing(&path).is_err());
        let mut config = Config::default();
        assert!(
            config
                .set_game_profile(
                    &format!("{}.exe", "x".repeat(129)),
                    Some(crate::game_profile::GameProfile::Game)
                )
                .is_err()
        );
        assert!(
            config
                .set_game_profile("C:\\", Some(crate::game_profile::GameProfile::Game))
                .is_err()
        );
    }
}
