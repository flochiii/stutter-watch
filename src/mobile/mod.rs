//! Android's service adapter uses the same bounded recorder, encrypted `.swlog` storage and incident windows.
mod offline;
mod session;
#[cfg(test)]
mod tests;

use crate::model::{FrameObservation, SourceStatus};
use serde::Deserialize;
use std::{
    collections::{BTreeMap, BTreeSet},
    path::PathBuf,
};

pub use core_model::Metrics;
pub use offline::offline_command;
pub use session::Session;

#[derive(Default, Deserialize)]
#[serde(default)]
struct Input {
    ts_ms: u64,
    elapsed_ms: u64,
    uptime_ms: u64,
    interactive: bool,
    collection_ms: f64,
    cpu_pct: Option<f64>,
    ram_total_bytes: u64,
    ram_available_bytes: u64,
    android: Metrics,
    status: BTreeMap<String, SourceStatus>,
    frame_stats: Option<String>,
    frame_observations: Vec<FrameObservation>,
}

/// SurfaceFlinger presentation timestamps are distinct from its refresh-period header.
#[derive(Default)]
pub struct FrameTracker {
    layer: String,
    last_ns: u64,
    observations: Vec<(u64, f64)>,
}

impl FrameTracker {
    pub fn read(&mut self, layer: &str, text: &str, uptime_ns: u64) -> Option<(f64, f64)> {
        self.observations.clear();
        if layer != self.layer {
            self.layer = layer.to_owned();
            self.last_ns = 0;
        }
        let mut lines = text.lines();
        // This line describes display refresh, NOT application frame delivery.
        lines.next()?.trim().parse::<u64>().ok()?;
        let frames: BTreeSet<u64> = lines
            .take(512)
            .filter_map(|line| {
                let values: Vec<u64> = line
                    .split_whitespace()
                    .map(str::parse)
                    .collect::<std::result::Result<_, _>>()
                    .ok()?;
                let actual = *values.get(1)?;
                (values.len() == 3
                    && actual > 0
                    && actual < i64::MAX as u64
                    && actual <= uptime_ns
                    && uptime_ns - actual <= 5_000_000_000)
                    .then_some(actual)
            })
            .collect();
        let latest = frames.last().copied()?;
        if latest <= self.last_ns {
            return None;
        }
        let mut previous = frames.iter().copied().rfind(|&v| v <= self.last_ns);
        let mut intervals = Vec::new();
        for actual in frames.iter().copied().filter(|&v| v > self.last_ns) {
            if let Some(before) = previous {
                let delta = actual.saturating_sub(before);
                if delta > 0 && delta <= 1_000_000_000 {
                    intervals.push(delta);
                    self.observations.push((actual, delta as f64 / 1_000_000.0));
                }
            }
            previous = Some(actual);
        }
        self.last_ns = latest;
        if intervals.is_empty() {
            return None;
        }
        let total: u64 = intervals.iter().sum();
        let fps = intervals.len() as f64 * 1_000_000_000.0 / total as f64;
        let peak = *intervals.iter().max()? as f64 / 1_000_000.0;
        (fps.is_finite() && fps <= 1000.0).then_some((fps, peak))
    }
}

#[derive(Deserialize)]
struct Open {
    directory: PathBuf,
    #[serde(default = "session::default_budget")]
    budget_mb: u64,
    #[serde(default = "session::default_retention")]
    retention_hours: u64,
    #[serde(default)]
    external_ordinary_bytes: u64,
}
