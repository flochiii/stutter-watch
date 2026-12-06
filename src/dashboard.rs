use crate::{
    config::{Config, RateMode},
    model::*,
    recorder::Status,
};
use std::{collections::VecDeque, path::PathBuf, sync::Arc};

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
            hud_frames: VecDeque::with_capacity(120),
            game_active: false,
        }
    }
    pub fn publish(&mut self, s: Arc<Sample>) {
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
                if self.hud_frames.len() >= 120 {
                    self.hud_frames.pop_front();
                }
                self.hud_frames.push_back(obs.duration_ms as f32);
            }
        } else if let Some(ms) = s.frames.frame_time_ms.filter(|v| v.is_finite() && *v > 0.0) {
            if self.hud_frames.len() >= 120 {
                self.hud_frames.pop_front();
            }
            self.hud_frames.push_back(ms as f32);
        }
        self.latest = Some(s);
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

/// Hysteresis tracker that detects active 3D rendering so telemetry boosts to high-rate mode.
#[derive(Clone, Debug, Default)]
pub struct GameActivityTracker {
    active_since_ms: Option<u64>,
    idle_since_ms: Option<u64>,
    pub game_active: bool,
}

impl GameActivityTracker {
    pub fn update(&mut self, now_ms: u64, fps: Option<f64>, is_system_shell: bool) -> bool {
        let rendering = !is_system_shell && fps.is_some_and(|v| v.is_finite() && v >= 15.0);
        if rendering {
            self.idle_since_ms = None;
            let start = *self.active_since_ms.get_or_insert(now_ms);
            if now_ms.saturating_sub(start) >= 2_000 {
                self.game_active = true;
            }
        } else {
            self.active_since_ms = None;
            if self.game_active {
                let idle_start = *self.idle_since_ms.get_or_insert(now_ms);
                if now_ms.saturating_sub(idle_start) >= 5_000 {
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
        let mut tracker = GameActivityTracker::default();
        let config = Config::default();
        assert!(!tracker.update(0, Some(120.0), true));
        assert!(!tracker.update(500, Some(120.0), false));
        assert!(!tracker.update(2_000, Some(120.0), false));
        assert!(tracker.update(2_500, Some(120.0), false));
        assert_eq!(tracker.effective_sample_ms(&config), 100);
        assert!(tracker.update(6_000, Some(0.0), false));
        assert!(!tracker.update(11_000, Some(0.0), false));
        assert_eq!(tracker.effective_sample_ms(&config), 500);
    }
}
