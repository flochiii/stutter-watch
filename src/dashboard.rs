use crate::{
    config::{Config, HudMetric, RateMode},
    model::*,
    recorder::Status,
};
use std::{
    collections::VecDeque,
    path::PathBuf,
    sync::{Arc, Mutex},
};

pub const HUD_HISTORY_CAP: usize = 360;

#[derive(Clone, Debug)]
pub struct HudLiveBuffer {
    pub series: [VecDeque<f32>; 13],
    pub latest: [Option<f64>; 13],
    pub display_fps: Option<f64>,
    pub display_ft_ms: Option<f64>,
    pub display_low_1pct: Option<f64>,
    recent_frames: VecDeque<(u64, f64)>,
    last_frame_ts: u64,
}

impl Default for HudLiveBuffer {
    fn default() -> Self {
        Self {
            series: std::array::from_fn(|_| VecDeque::with_capacity(HUD_HISTORY_CAP)),
            latest: [None; 13],
            display_fps: None,
            display_ft_ms: None,
            display_low_1pct: None,
            recent_frames: VecDeque::with_capacity(256),
            last_frame_ts: 0,
        }
    }
}

impl HudLiveBuffer {
    fn push_ring(&mut self, metric: HudMetric, value: f64) {
        if !value.is_finite() {
            return;
        }
        let idx = metric as usize;
        self.latest[idx] = Some(value);
        let ring = &mut self.series[idx];
        if ring.len() >= HUD_HISTORY_CAP {
            ring.pop_front();
        }
        ring.push_back(value as f32);
    }

    pub fn push_frame(&mut self, ts_ms: u64, ft_ms: f64) {
        if !ft_ms.is_finite() || ft_ms <= 0.0 || ft_ms > 5000.0 {
            return;
        }
        self.last_frame_ts = ts_ms;
        self.push_ring(HudMetric::FrametimeMs, ft_ms);
        let inst_fps = (1000.0 / ft_ms).min(999.0);
        self.push_ring(HudMetric::Fps, inst_fps);

        self.recent_frames.push_back((ts_ms, ft_ms));
        let cutoff_2s = ts_ms.saturating_sub(2_000);
        while self
            .recent_frames
            .front()
            .is_some_and(|(t, _)| *t < cutoff_2s)
            || self.recent_frames.len() > 4096
        {
            self.recent_frames.pop_front();
        }
        let cutoff_avg = ts_ms.saturating_sub(350);
        let mut sum_avg = 0.0;
        let mut cnt_avg = 0usize;
        let mut all_ft = Vec::with_capacity(self.recent_frames.len());
        for &(t, ft) in &self.recent_frames {
            all_ft.push(ft);
            if t >= cutoff_avg {
                sum_avg += ft;
                cnt_avg += 1;
            }
        }
        if cnt_avg > 0 {
            let avg_ft = sum_avg / cnt_avg as f64;
            self.display_ft_ms = Some(avg_ft);
            self.display_fps = Some(1000.0 / avg_ft);
        }
        if !all_ft.is_empty() {
            self.display_low_1pct = crate::model::low_fps_from_frame_times(&all_ft, 0.01);
        }
    }

    pub fn expire_stale_frames(&mut self, now_ms: u64) {
        if self.last_frame_ts > 0 && now_ms.saturating_sub(self.last_frame_ts) > 2_000 {
            self.display_fps = None;
            self.display_ft_ms = None;
            self.display_low_1pct = None;
            self.latest[HudMetric::Fps as usize] = None;
            self.latest[HudMetric::FrametimeMs as usize] = None;
        }
    }

    pub fn push_sample(&mut self, s: &Sample, has_live_frames: bool) {
        let live_stale = self.last_frame_ts == 0
            || s.ts_ms.saturating_sub(self.last_frame_ts) > 500
            || self.display_fps.is_none();
        if !has_live_frames || live_stale {
            if !s.frames.observations.is_empty() {
                for obs in s
                    .frames
                    .observations
                    .iter()
                    .filter(|o| o.kind != FrameKind::WorkDuration && o.duration_ms.is_finite())
                {
                    self.push_frame(s.ts_ms, obs.duration_ms);
                }
            } else if let Some(ft) = s.frames.frame_time_ms.filter(|v| v.is_finite() && *v > 0.0) {
                self.push_frame(s.ts_ms, ft);
            } else if let Some(fps) = s.frames.fps.filter(|v| v.is_finite() && *v > 0.0) {
                self.push_frame(s.ts_ms, 1000.0 / fps);
            }
            if let Some(fps) = s.frames.fps {
                self.display_fps = Some(fps);
            }
            if let Some(ft) = s.frames.frame_time_ms {
                self.display_ft_ms = Some(ft);
            }
        }
        if let Some(v) = s.cpu.usage_pct {
            self.push_ring(HudMetric::CpuPct, v);
        }
        if let Some(v) = s
            .gpu
            .adapters
            .iter()
            .filter_map(|a| a.usage_pct)
            .max_by(f64::total_cmp)
        {
            self.push_ring(HudMetric::GpuPct, v);
        }
        if let Some(nv) = s
            .gpu
            .adapters
            .iter()
            .find_map(|a| a.nvml.as_ref().or(a.sensors.as_ref()))
        {
            if let Some(t) = nv.temperature_c {
                self.push_ring(HudMetric::GpuTempC, t as f64);
            }
            if let Some(c) = nv.core_mhz {
                self.push_ring(HudMetric::GpuClockMHz, c as f64);
            }
            if let Some(p) = nv.power_w {
                self.push_ring(HudMetric::GpuPowerW, p);
            }
            if let (Some(used), Some(total)) = (nv.vram_used_bytes, nv.vram_total_bytes)
                && total > 0
            {
                self.push_ring(HudMetric::VramPct, used as f64 / total as f64 * 100.0);
            }
        }
        if s.memory.total_bytes > 0 {
            self.push_ring(
                HudMetric::RamPct,
                s.memory.used_bytes as f64 / s.memory.total_bytes as f64 * 100.0,
            );
        }
        if let Some(v) = s.dpc.time_pct {
            self.push_ring(HudMetric::DpcPct, v);
        }
        if let Some(v) = s
            .disk
            .devices
            .iter()
            .filter_map(|d| match (d.read_latency_ms, d.write_latency_ms) {
                (Some(r), Some(w)) => Some(r.max(w)),
                (Some(r), None) => Some(r),
                (None, Some(w)) => Some(w),
                (None, None) => None,
            })
            .max_by(f64::total_cmp)
        {
            self.push_ring(HudMetric::DiskLatencyMs, v);
        }
        if let Some(v) = s.frames.present_work_ms {
            self.push_ring(HudMetric::PresentWorkMs, v);
        }
        if let Some(v) = s.foreground.response_peak_ms.map(|x| x as f64).or_else(|| {
            s.foreground
                .responsive
                .map(|_| s.foreground.unresponsive_ms as f64)
        }) {
            self.push_ring(HudMetric::WindowResponseMs, v);
        }
    }
}

#[derive(Clone, Debug)]
pub struct Point {
    pub ts: u64,
    pub values: [Option<f64>; 8],
    pub alerts: u16,
    pub span_ms: u16,
}
impl Point {
    pub fn from_sample(s: &Sample, config: &Config) -> Self {
        Self {
            ts: s.ts_ms,
            alerts: crate::assessment::signals(config, s),
            span_ms: s.interval_ms.max(config.sample_ms).min(3000) as u16,
            values: [
                s.cpu.usage_pct,
                (s.memory.total_bytes > 0)
                    .then(|| s.memory.used_bytes as f64 / s.memory.total_bytes as f64 * 100.0),
                s.disk
                    .devices
                    .iter()
                    .filter_map(|d| d.read_latency_ms)
                    .max_by(f64::total_cmp),
                s.frames.present_work_ms,
                s.foreground.response_peak_ms.map(|v| v as f64).or_else(|| {
                    s.foreground
                        .responsive
                        .map(|_| s.foreground.unresponsive_ms as f64)
                }),
                s.dpc.time_pct,
                s.dpc.interrupt_pct,
                s.disk
                    .devices
                    .iter()
                    .filter_map(|d| d.write_latency_ms)
                    .max_by(f64::total_cmp),
            ],
        }
    }
}
#[derive(Clone)]
pub struct Dashboard {
    pub config: Config,
    pub config_path: PathBuf,
    pub autostart: bool,
    pub visible: bool,
    pub paused: bool,
    pub points: VecDeque<Point>,
    pub latest: Option<Arc<Sample>>,
    pub recording: Status,
    pub observed_seconds: f64,
    pub warnings: Vec<String>,
    pub samples: u64,
    pub history_loading: bool,
    pub hud_frames: VecDeque<f32>,
    pub hud_live: Arc<Mutex<HudLiveBuffer>>,
    pub game_active: bool,
}
impl Dashboard {
    pub fn new(config: &Config) -> Self {
        Self {
            config: config.clone(),
            config_path: PathBuf::new(),
            autostart: false,
            visible: false,
            paused: false,
            points: VecDeque::new(),
            latest: None,
            recording: Status::default(),
            observed_seconds: 0.0,
            warnings: Vec::new(),
            samples: 0,
            history_loading: true,
            hud_frames: VecDeque::with_capacity(420),
            hud_live: Arc::new(Mutex::new(HudLiveBuffer::default())),
            game_active: false,
        }
    }
    pub fn publish_with_live(&mut self, s: Arc<Sample>, has_live_frames: bool) {
        self.samples += 1;
        let point = Point::from_sample(&s, &self.config);
        let cutoff = point.ts.saturating_sub(600_000);
        while self.points.front().is_some_and(|p| p.ts < cutoff) || self.points.len() >= 6002 {
            self.points.pop_front();
        }
        self.points.push_back(point);
        if !s.frames.observations.is_empty() {
            for obs in s
                .frames
                .observations
                .iter()
                .filter(|o| o.kind != FrameKind::WorkDuration && o.duration_ms.is_finite())
            {
                if self.hud_frames.len() >= 420 {
                    self.hud_frames.pop_front();
                }
                self.hud_frames.push_back(obs.duration_ms as f32);
            }
        } else if let Some(ms) = s.frames.frame_time_ms.filter(|v| v.is_finite() && *v > 0.0) {
            if self.hud_frames.len() >= 420 {
                self.hud_frames.pop_front();
            }
            self.hud_frames.push_back(ms as f32);
        }
        if let Ok(mut live) = self.hud_live.lock() {
            live.push_sample(&s, has_live_frames);
        }
        self.latest = Some(s);
    }
    pub fn publish(&mut self, s: Arc<Sample>) {
        self.publish_with_live(s, false);
    }
    pub fn merge_history(&mut self, history: Vec<Point>) {
        let mut points = std::collections::BTreeMap::new();
        for p in history.into_iter().chain(self.points.drain(..)) {
            points
                .entry(p.ts)
                .and_modify(|old: &mut Point| {
                    old.alerts |= p.alerts;
                    for i in 0..8 {
                        if p.values[i].is_some() {
                            old.values[i] = p.values[i];
                        }
                    }
                })
                .or_insert(p);
        }
        let cutoff = points
            .last_key_value()
            .map(|(&ts, _)| ts.saturating_sub(600_000))
            .unwrap_or(0);
        self.points = points
            .into_values()
            .filter(|p| p.ts >= cutoff)
            .rev()
            .take(6002)
            .collect::<Vec<_>>()
            .into_iter()
            .rev()
            .collect();
        self.history_loading = false;
    }
}

pub fn envelope(
    points: &[Point],
    series: usize,
    start: u64,
    end: u64,
    width: usize,
) -> Vec<(usize, f64, f64)> {
    let mut buckets = vec![None::<(f64, f64)>; width.max(1)];
    for p in points {
        if p.ts < start || p.ts > end {
            continue;
        }
        if let Some(v) = p.values[series].filter(|v| v.is_finite()) {
            let x = ((p.ts - start) as f64 / (end - start).max(1) as f64
                * (width.saturating_sub(1)) as f64) as usize;
            let b = &mut buckets[x];
            *b = Some(b.map(|(lo, hi)| (lo.min(v), hi.max(v))).unwrap_or((v, v)));
        }
    }
    buckets
        .into_iter()
        .enumerate()
        .filter_map(|(i, b)| b.map(|(lo, hi)| (i, lo, hi)))
        .collect()
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AppKind {
    NonGame,
    Unknown,
    Candidate,
}

pub fn classify_app(program: &str) -> AppKind {
    let name = program
        .rsplit(['\\', '/'])
        .next()
        .unwrap_or(program)
        .trim()
        .to_ascii_lowercase();
    let stem = name.strip_suffix(".exe").unwrap_or(&name);
    if stem.is_empty() {
        return AppKind::Unknown;
    }
    let known_non_game = matches!(
        stem,
        "explorer"
            | "dwm"
            | "lockapp"
            | "searchhost"
            | "shellexperiencehost"
            | "startmenuexperiencehost"
            | "applicationframehost"
            | "textinputhost"
            | "systemsettings"
            | "taskmgr"
            | "stutter-watch"
            | "antigravity"
            | "code"
            | "cursor"
            | "windsurf"
            | "zed"
            | "devenv"
            | "rider64"
            | "idea64"
            | "clion64"
            | "pycharm64"
            | "zoom"
            | "teams"
            | "ms-teams"
            | "slack"
            | "discord"
            | "telegram"
            | "telegram-desktop"
            | "skype"
            | "chrome"
            | "msedge"
            | "msedgewebview2"
            | "firefox"
            | "brave"
            | "opera"
            | "vivaldi"
            | "obs64"
            | "obs32"
            | "windowsterminal"
            | "wt"
            | "powershell"
            | "pwsh"
            | "cmd"
            | "conhost"
            | "spotify"
            | "vlc"
            | "obsidian"
            | "notion"
            | "notepad"
            | "notepad++"
    );
    if known_non_game {
        AppKind::NonGame
    } else {
        AppKind::Candidate
    }
}

pub fn is_non_game_app(program: &str) -> bool {
    classify_app(program) == AppKind::NonGame
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Platform {
    Windows,
    Linux,
}

#[derive(Clone, Copy, Debug, Default)]
pub struct Signals {
    pub fps: Option<f64>,
    pub gpu_pct: Option<f64>,
    pub fullscreen: bool,
    pub listed: bool,
}

const MIN_RENDER_FPS: f64 = 20.0;
const MIN_RENDER_GPU_PCT: f64 = 20.0;

fn is_rendering(app_kind: AppKind, platform: Platform, s: &Signals) -> bool {
    if s.listed {
        return true;
    }
    let has_fps = s.fps.is_some_and(|v| v.is_finite() && v >= MIN_RENDER_FPS);
    let has_gpu = s
        .gpu_pct
        .is_some_and(|g| g.is_finite() && g >= MIN_RENDER_GPU_PCT);
    let (activity, other_positive) = match platform {
        Platform::Windows => (has_fps, has_gpu),
        Platform::Linux => (has_gpu, false),
    };
    match app_kind {
        AppKind::NonGame => false,
        AppKind::Candidate => activity && (s.fullscreen || other_positive),
        AppKind::Unknown => activity && s.fullscreen,
    }
}

/// Returns the user-facing `auto_show_limit` reason for the foreground source, if any.
pub fn auto_show_limit_reason(status: Option<&SourceStatus>) -> Option<String> {
    match status {
        None => Some("foreground_unavailable".into()),
        Some(s) if !s.available => Some(
            if s.reason.is_empty() {
                "foreground_unavailable"
            } else {
                s.reason.as_str()
            }
            .into(),
        ),
        Some(s) if s.partial => Some(
            if s.reason.is_empty() {
                "x11_wm_state_unavailable"
            } else {
                s.reason.as_str()
            }
            .into(),
        ),
        Some(_) => None,
    }
}

/// Hysteresis tracker that detects active 3D rendering so telemetry boosts to high-rate mode.
#[derive(Clone, Debug, Default)]
pub struct GameActivityTracker {
    active_since_ms: Option<u64>,
    idle_since_ms: Option<u64>,
    pub game_active: bool,
}

impl GameActivityTracker {
    fn apply_hysteresis(&mut self, now_ms: u64, rendering: bool) -> bool {
        if rendering {
            self.idle_since_ms = None;
            let start = *self.active_since_ms.get_or_insert(now_ms);
            if now_ms.saturating_sub(start) >= 500 {
                self.game_active = true;
            }
        } else {
            self.active_since_ms = None;
            if self.game_active {
                let idle_start = *self.idle_since_ms.get_or_insert(now_ms);
                if now_ms.saturating_sub(idle_start) >= 1_500 {
                    self.game_active = false;
                }
            }
        }
        self.game_active
    }

    pub fn update(
        &mut self,
        now_ms: u64,
        platform: Platform,
        app_kind: AppKind,
        signals: &Signals,
    ) -> bool {
        let rendering = is_rendering(app_kind, platform, signals);
        self.apply_hysteresis(now_ms, rendering)
    }

    pub fn effective_sample_ms(&self, config: &Config) -> u64 {
        match config.collection.rate_mode {
            RateMode::Standard => config.sample_ms,
            RateMode::High => config.collection.game_sample_ms.min(config.sample_ms),
            RateMode::AutoGame => {
                if self.game_active {
                    config.collection.game_sample_ms.min(config.sample_ms)
                } else {
                    config.sample_ms
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn game_activity_tracker_applies_hysteresis_and_rate_modes() {
        assert!(is_non_game_app("Antigravity.exe"));
        assert!(is_non_game_app("C:\\Program Files\\Zoom\\bin\\Zoom.exe"));
        assert!(!is_non_game_app("cs2.exe"));

        let mut tracker = GameActivityTracker::default();
        let config = Config::default();
        assert!(!tracker.update(
            0,
            Platform::Windows,
            AppKind::NonGame,
            &Signals {
                fps: Some(120.0),
                gpu_pct: Some(80.0),
                fullscreen: true,
                listed: false,
            },
        ));
        assert!(!tracker.update(
            100,
            Platform::Windows,
            AppKind::Candidate,
            &Signals {
                fps: Some(120.0),
                gpu_pct: Some(5.0),
                fullscreen: false,
                listed: false,
            },
        ));
        assert!(!tracker.update(
            200,
            Platform::Windows,
            AppKind::Candidate,
            &Signals {
                fps: Some(120.0),
                gpu_pct: Some(45.0),
                fullscreen: false,
                listed: false,
            },
        ));
        assert!(tracker.update(
            750,
            Platform::Windows,
            AppKind::Candidate,
            &Signals {
                fps: Some(120.0),
                gpu_pct: Some(45.0),
                fullscreen: false,
                listed: false,
            },
        ));
        assert_eq!(tracker.effective_sample_ms(&config), 100);
        assert!(tracker.update(
            1_200,
            Platform::Windows,
            AppKind::Candidate,
            &Signals {
                fps: Some(0.0),
                gpu_pct: Some(0.0),
                fullscreen: false,
                listed: false,
            },
        ));
        assert!(!tracker.update(
            2_800,
            Platform::Windows,
            AppKind::Candidate,
            &Signals {
                fps: Some(0.0),
                gpu_pct: Some(0.0),
                fullscreen: false,
                listed: false,
            },
        ));
        assert_eq!(tracker.effective_sample_ms(&config), 500);
    }

    #[test]
    fn empty_program_is_unknown_not_non_game() {
        assert_eq!(classify_app(""), AppKind::Unknown);
        assert_eq!(classify_app("   "), AppKind::Unknown);
        assert!(!is_non_game_app(""));
        assert!(!is_non_game_app("   "));
        assert_eq!(classify_app("chrome"), AppKind::NonGame);
        assert_eq!(classify_app("cs2"), AppKind::Candidate);
    }

    #[test]
    fn linux_signals_matrix_and_hysteresis() {
        // Candidate + gpu=60 + fullscreen=true -> true (with hysteresis)
        let mut tracker = GameActivityTracker::default();
        let cand_fs = Signals {
            fps: None,
            gpu_pct: Some(60.0),
            fullscreen: true,
            listed: false,
        };
        assert!(!tracker.update(0, Platform::Linux, classify_app("cs2"), &cand_fs));
        assert!(tracker.update(550, Platform::Linux, classify_app("cs2"), &cand_fs));
        // Exit hysteresis: still active before 1500 ms of idle.
        let idle = Signals {
            fps: None,
            gpu_pct: Some(5.0),
            fullscreen: false,
            listed: false,
        };
        assert!(tracker.update(1_000, Platform::Linux, classify_app("cs2"), &idle));
        assert!(!tracker.update(2_600, Platform::Linux, classify_app("cs2"), &idle));

        // Candidate + gpu=60 + fullscreen=false -> false
        let mut cand_win = GameActivityTracker::default();
        let s_cand_win = Signals {
            fps: None,
            gpu_pct: Some(60.0),
            fullscreen: false,
            listed: false,
        };
        assert!(!cand_win.update(0, Platform::Linux, AppKind::Candidate, &s_cand_win));
        assert!(!cand_win.update(600, Platform::Linux, AppKind::Candidate, &s_cand_win));

        // Unknown + gpu=60 + fullscreen=true -> true
        let mut unk_fs = GameActivityTracker::default();
        let s_unk_fs = Signals {
            fps: None,
            gpu_pct: Some(60.0),
            fullscreen: true,
            listed: false,
        };
        assert!(!unk_fs.update(0, Platform::Linux, AppKind::Unknown, &s_unk_fs));
        assert!(unk_fs.update(550, Platform::Linux, AppKind::Unknown, &s_unk_fs));

        // Unknown + gpu=60 + fullscreen=false -> false
        let mut unk_win = GameActivityTracker::default();
        let s_unk_win = Signals {
            fps: None,
            gpu_pct: Some(60.0),
            fullscreen: false,
            listed: false,
        };
        assert!(!unk_win.update(0, Platform::Linux, AppKind::Unknown, &s_unk_win));
        assert!(!unk_win.update(600, Platform::Linux, AppKind::Unknown, &s_unk_win));

        // Candidate + gpu=None + fullscreen=true -> false
        let mut cand_no_gpu = GameActivityTracker::default();
        let s_cand_no_gpu = Signals {
            fps: None,
            gpu_pct: None,
            fullscreen: true,
            listed: false,
        };
        assert!(!cand_no_gpu.update(0, Platform::Linux, AppKind::Candidate, &s_cand_no_gpu));
        assert!(!cand_no_gpu.update(600, Platform::Linux, AppKind::Candidate, &s_cand_no_gpu));

        // Known non-game app stays inactive even under heavy GPU load in fullscreen.
        let mut chrome = GameActivityTracker::default();
        assert!(!chrome.update(
            0,
            Platform::Linux,
            classify_app("chrome"),
            &Signals {
                fps: None,
                gpu_pct: Some(90.0),
                fullscreen: true,
                listed: false,
            },
        ));
        assert!(!chrome.update(
            1_000,
            Platform::Linux,
            classify_app("chrome"),
            &Signals {
                fps: None,
                gpu_pct: Some(90.0),
                fullscreen: true,
                listed: false,
            },
        ));
    }

    #[test]
    fn windows_signals_matrix_and_non_finite_safety() {
        // Candidate + fps=60 + gpu=None + fullscreen=true -> true
        let mut cand_fs = GameActivityTracker::default();
        let s_cand_fs = Signals {
            fps: Some(60.0),
            gpu_pct: None,
            fullscreen: true,
            listed: false,
        };
        assert!(!cand_fs.update(0, Platform::Windows, AppKind::Candidate, &s_cand_fs));
        assert!(cand_fs.update(550, Platform::Windows, AppKind::Candidate, &s_cand_fs));

        // Candidate + fps=None + gpu=90 + fullscreen=true -> false (no activity)
        let mut cand_no_fps = GameActivityTracker::default();
        let s_cand_no_fps = Signals {
            fps: None,
            gpu_pct: Some(90.0),
            fullscreen: true,
            listed: false,
        };
        assert!(!cand_no_fps.update(0, Platform::Windows, AppKind::Candidate, &s_cand_no_fps));
        assert!(!cand_no_fps.update(600, Platform::Windows, AppKind::Candidate, &s_cand_no_fps));

        // Unknown + fps=60 + fullscreen=true -> true (conscious risk, option a)
        let mut unk_fs = GameActivityTracker::default();
        let s_unk_fs = Signals {
            fps: Some(60.0),
            gpu_pct: None,
            fullscreen: true,
            listed: false,
        };
        assert!(!unk_fs.update(0, Platform::Windows, AppKind::Unknown, &s_unk_fs));
        assert!(unk_fs.update(550, Platform::Windows, AppKind::Unknown, &s_unk_fs));

        // Unknown + fps=60 + fullscreen=false + gpu=80 -> false
        let mut unk_win = GameActivityTracker::default();
        let s_unk_win = Signals {
            fps: Some(60.0),
            gpu_pct: Some(80.0),
            fullscreen: false,
            listed: false,
        };
        assert!(!unk_win.update(0, Platform::Windows, AppKind::Unknown, &s_unk_win));
        assert!(!unk_win.update(600, Platform::Windows, AppKind::Unknown, &s_unk_win));

        // NaN / Infinity do not trigger rendering on either platform.
        for bad in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
            assert!(!is_rendering(
                AppKind::Candidate,
                Platform::Windows,
                &Signals {
                    fps: Some(bad),
                    gpu_pct: Some(bad),
                    fullscreen: true,
                    listed: false,
                },
            ));
            assert!(!is_rendering(
                AppKind::Candidate,
                Platform::Linux,
                &Signals {
                    fps: None,
                    gpu_pct: Some(bad),
                    fullscreen: true,
                    listed: false,
                },
            ));
        }
    }

    #[test]
    fn listed_overrides_non_game_and_linux_candidate_matches_unknown() {
        // Manual game list overrides NonGame heuristic even with all other signals off.
        assert!(is_rendering(
            AppKind::NonGame,
            Platform::Linux,
            &Signals {
                fps: None,
                gpu_pct: None,
                fullscreen: false,
                listed: true,
            },
        ));
        assert!(is_rendering(
            AppKind::NonGame,
            Platform::Windows,
            &Signals {
                fps: None,
                gpu_pct: None,
                fullscreen: false,
                listed: true,
            },
        ));

        // Listed Candidate without fullscreen or GPU still counts as rendering.
        assert!(is_rendering(
            AppKind::Candidate,
            Platform::Linux,
            &Signals {
                fps: None,
                gpu_pct: None,
                fullscreen: false,
                listed: true,
            },
        ));

        // On Linux, Candidate without fullscreen is false (same as Unknown).
        assert!(!is_rendering(
            AppKind::Candidate,
            Platform::Linux,
            &Signals {
                fps: None,
                gpu_pct: Some(60.0),
                fullscreen: false,
                listed: false,
            },
        ));

        // On Linux, Unknown with gpu=60 and fullscreen=true is true.
        assert!(is_rendering(
            AppKind::Unknown,
            Platform::Linux,
            &Signals {
                fps: None,
                gpu_pct: Some(60.0),
                fullscreen: true,
                listed: false,
            },
        ));
    }

    #[test]
    fn auto_show_limit_reason_covers_missing_unavailable_partial_and_ok() {
        assert_eq!(
            auto_show_limit_reason(None).as_deref(),
            Some("foreground_unavailable")
        );

        let unavailable_named = SourceStatus {
            available: false,
            reason: "wayland_active_window_unavailable".into(),
            partial: false,
        };
        assert_eq!(
            auto_show_limit_reason(Some(&unavailable_named)).as_deref(),
            Some("wayland_active_window_unavailable")
        );

        let unavailable_empty = SourceStatus {
            available: false,
            reason: String::new(),
            partial: false,
        };
        assert_eq!(
            auto_show_limit_reason(Some(&unavailable_empty)).as_deref(),
            Some("foreground_unavailable")
        );

        let partial_named = SourceStatus {
            available: true,
            reason: "x11_wm_state_unavailable".into(),
            partial: true,
        };
        assert_eq!(
            auto_show_limit_reason(Some(&partial_named)).as_deref(),
            Some("x11_wm_state_unavailable")
        );

        let partial_empty = SourceStatus {
            available: true,
            reason: String::new(),
            partial: true,
        };
        assert_eq!(
            auto_show_limit_reason(Some(&partial_empty)).as_deref(),
            Some("x11_wm_state_unavailable")
        );

        let ok = SourceStatus {
            available: true,
            reason: String::new(),
            partial: false,
        };
        assert_eq!(auto_show_limit_reason(Some(&ok)), None);
    }

    #[test]
    fn hud_live_buffer_low_1pct_matches_analysis_for_2s_window() {
        let mut buf = HudLiveBuffer::default();
        let mut observations = Vec::with_capacity(200);
        let mut ts_ms = 10_000u64;
        for i in 0..200 {
            let ft_ms = match i {
                10 => 40.0,
                75 => 25.0,
                140 => 18.0,
                _ => 8.0,
            };
            ts_ms += 8;
            buf.push_frame(ts_ms, ft_ms);
            observations.push(FrameObservation {
                timestamp_ms: ts_ms as f64,
                duration_ms: ft_ms,
                source: "synthetic".into(),
                kind: FrameKind::PresentInterval,
                sampling: FrameSampling::PerFrame,
                completeness: FrameCompleteness::Complete,
                ..Default::default()
            });
        }
        let records = vec![Record::Sample(Box::new(Sample {
            ts_ms,
            frames: Frames {
                observations,
                ..Default::default()
            },
            ..Default::default()
        }))];
        let analysis = crate::analysis::analyze_records(&records, &Default::default()).unwrap();
        let hud_low1 = buf.display_low_1pct.unwrap();
        let analysis_low1 = analysis.frame_statistics.unwrap().low_1pct_fps.unwrap();
        assert!((hud_low1 - analysis_low1).abs() < 1e-9);
    }

    #[test]
    fn push_sample_does_not_overwrite_2s_low_1pct_with_30s_sample() {
        let mut buf = HudLiveBuffer::default();
        let sample = Sample {
            ts_ms: 5_000,
            frames: Frames {
                low_1pct_fps: Some(42.0),
                ..Default::default()
            },
            ..Default::default()
        };
        buf.push_sample(&sample, false);
        assert_eq!(buf.display_low_1pct, None);

        buf.push_frame(1_000, 10.0);
        buf.expire_stale_frames(5_000);
        assert_eq!(buf.display_low_1pct, None);
        buf.push_sample(&sample, true);
        assert_eq!(buf.display_low_1pct, None);
    }
}
