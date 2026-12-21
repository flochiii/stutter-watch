use std::collections::VecDeque;

/// Minimum observation window (seconds) before showing an extrapolated hourly write rate.
pub const MIN_OBSERVED_SECONDS: f64 = 60.0;

/// Rolling window duration (seconds) used to smooth transient startup/incident bursts.
pub const ROLLING_WINDOW_SECONDS: f64 = 600.0;

#[derive(Debug)]
pub struct Estimate {
    pub bytes_per_hour: Option<f64>,
}

/// Estimates hourly write rate from cumulative written bytes and elapsed time.
/// Requires at least [`MIN_OBSERVED_SECONDS`] of observation so early flushes do not
/// extrapolate into multi-GB/h spikes.
pub fn estimate(written_bytes: u64, observed_seconds: f64) -> Estimate {
    let rate = (observed_seconds >= MIN_OBSERVED_SECONDS && written_bytes > 0)
        .then(|| written_bytes as f64 / observed_seconds * 3600.0);
    Estimate {
        bytes_per_hour: rate,
    }
}

/// Rolling-window write-rate tracker that damps short startup and incident bursts.
#[derive(Debug, Default)]
pub struct RateTracker {
    samples: VecDeque<(f64, u64)>,
}

impl RateTracker {
    pub fn new() -> Self {
        Self::default()
    }

    /// Record cumulative `written_bytes` at monotonically increasing `elapsed_seconds`.
    pub fn record(&mut self, elapsed_seconds: f64, written_bytes: u64) {
        if !elapsed_seconds.is_finite() || elapsed_seconds < 0.0 {
            return;
        }
        // Reset cleanly if the clock or counter went backwards (e.g. recorder restart).
        if let Some(&(last_t, last_b)) = self.samples.back() {
            if elapsed_seconds < last_t || written_bytes < last_b {
                self.samples.clear();
            } else if (elapsed_seconds - last_t) < 1.0 && written_bytes == last_b {
                return;
            }
        }
        self.samples.push_back((elapsed_seconds, written_bytes));
        let cutoff = elapsed_seconds - ROLLING_WINDOW_SECONDS;
        while self.samples.len() > 2 && self.samples[1].0 <= cutoff {
            self.samples.pop_front();
        }
    }

    /// Estimate bytes/hour using the rolling window (or `None` during warm-up).
    pub fn estimate(&self) -> Estimate {
        let (Some(&(t0, b0)), Some(&(t1, b1))) = (self.samples.front(), self.samples.back()) else {
            return Estimate {
                bytes_per_hour: None,
            };
        };
        let dt = t1 - t0;
        let db = b1.saturating_sub(b0);
        estimate(db, dt)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn waits_for_warmup_and_scales_bytes_per_hour() {
        assert!(estimate(0, 120.0).bytes_per_hour.is_none());
        assert!(estimate(1_000_000, 0.0).bytes_per_hour.is_none());
        assert!(estimate(10_000_000, 15.0).bytes_per_hour.is_none());
        assert_eq!(
            estimate(50_000_000, 1800.0).bytes_per_hour,
            Some(100_000_000.0)
        );
    }

    #[test]
    fn rolling_tracker_damps_early_bursts_and_recovers() {
        let mut tracker = RateTracker::new();
        tracker.record(0.0, 0);
        tracker.record(10.0, 8_000_000); // big initial burst
        assert!(tracker.estimate().bytes_per_hour.is_none());

        tracker.record(120.0, 9_000_000);
        let rate = tracker.estimate().bytes_per_hour.unwrap();
        assert!((rate - 270_000_000.0).abs() < 1.0);

        // Advance beyond the 10-minute rolling window with steady 10 KB/s (36 MB/h) writes.
        tracker.record(720.0, 15_000_000);
        let steady = tracker.estimate().bytes_per_hour.unwrap();
        assert!((steady - 36_000_000.0).abs() < 1.0);
    }

    #[test]
    fn rolling_tracker_resets_when_counter_decreases() {
        let mut tracker = RateTracker::new();
        tracker.record(0.0, 10_000);
        tracker.record(120.0, 50_000);
        assert!(tracker.estimate().bytes_per_hour.is_some());

        tracker.record(130.0, 1_000);
        assert!(tracker.estimate().bytes_per_hour.is_none());
    }
}
