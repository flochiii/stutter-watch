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
            || self.recent_frames.len() > 600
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
            all_ft.sort_by(|a, b| b.total_cmp(a));
            let n = ((all_ft.len() as f64 * 0.01).ceil() as usize).max(1);
            let mean_worst = all_ft[..n].iter().sum::<f64>() / n as f64;
            self.display_low_1pct = (mean_worst > 0.0).then_some(1000.0 / mean_worst);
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
            if let Some(low1) = s.frames.low_1pct_fps {
                self.display_low_1pct = Some(low1);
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

pub fn is_non_game_app(program: &str) -> bool {
    let name = program
        .rsplit(['\\', '/'])
        .next()
        .unwrap_or(program)
        .trim()
        .to_ascii_lowercase();
    let stem = name.strip_suffix(".exe").unwrap_or(&name);
    if stem.is_empty() {
        return true;
    }
    matches!(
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
    )
}

/// Hysteresis tracker that detects active 3D rendering so telemetry boosts to high-rate mode.
#[derive(Clone, Debug, Default)]
pub struct GameActivityTracker {
    active_since_ms: Option<u64>,
    idle_since_ms: Option<u64>,
    pub game_active: bool,
}

impl GameActivityTracker {
    pub fn update(
        &mut self,
        now_ms: u64,
        fps: Option<f64>,
        gpu_pct: Option<f64>,
        fullscreen: bool,
        is_non_game: bool,
    ) -> bool {
        let rendering = !is_non_game
            && fps.is_some_and(|v| v.is_finite() && v >= 20.0)
            && (fullscreen || gpu_pct.is_some_and(|g| g >= 20.0));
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
        assert!(!tracker.update(0, Some(120.0), Some(80.0), true, true));
        assert!(!tracker.update(100, Some(120.0), Some(5.0), false, false));
        assert!(!tracker.update(200, Some(120.0), Some(45.0), false, false));
        assert!(tracker.update(750, Some(120.0), Some(45.0), false, false));
        assert_eq!(tracker.effective_sample_ms(&config), 100);
        assert!(tracker.update(1_200, Some(0.0), Some(0.0), false, false));
        assert!(!tracker.update(2_800, Some(0.0), Some(0.0), false, false));
        assert_eq!(tracker.effective_sample_ms(&config), 500);
    }
}
