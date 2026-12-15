mod decode;
mod session;
#[cfg(test)]
mod tests;

pub use decode::{property, property_u64};
pub use session::flush_etw_session;

use super::{dpc::KernelData, hard_faults};
use crate::{
    config::Config,
    model::{
        FrameCompleteness, FrameKind, FrameObservation, FrameSampling, FrameTimeBasis, Frames,
        HardFaults, Process,
    },
};
use session::Session;
use std::{
    collections::{HashMap, HashSet, VecDeque},
    sync::{
        Arc, Mutex,
        atomic::{AtomicU32, Ordering},
    },
};
use windows::{
    Win32::System::Performance::{QueryPerformanceCounter, QueryPerformanceFrequency},
    core::GUID,
};

const DXGI: GUID = GUID::from_u128(0xca11c036_0102_4a2d_a6ad_f03cfed5d3c9);
const DWM: GUID = GUID::from_u128(0x9e9bba3c_2e38_40cb_99f4_9e8281425164);
const DXGK: GUID = GUID::from_u128(0x802ec45a_1e99_4b83_9920_87c98277ba9d);
const WIN32K: GUID = GUID::from_u128(0x8c416c79_d49b_4f01_a467_e56d3aa8234c);

pub fn qpc() -> i64 {
    let mut count = 0;
    unsafe {
        let _ = QueryPerformanceCounter(&mut count);
    }
    count
}
pub fn frequency() -> i64 {
    let mut count = 0;
    unsafe {
        let _ = QueryPerformanceFrequency(&mut count);
    }
    count.max(1)
}

#[derive(Default)]
struct Chain {
    source: &'static str,
    last: i64,
    times: VecDeque<(i64, f64)>,
    maximum: Option<f64>,
}
struct Start {
    time: i64,
    chain: u64,
    pid: u32,
}
#[derive(Default)]
struct FrameState {
    targets: HashSet<u32>,
    foreground: u32,
    chains: HashMap<(u32, u64), Chain>,
    starts: HashMap<u32, Start>,
    dwm_last: i64,
    dwm_gap: Option<f64>,
    dwm_start: HashMap<u32, i64>,
    dwm_work: Option<f64>,
    tokens: HashMap<(u64, u64, u64), bool>,
    dropped: u64,
    token_seen: bool,
    present_work: Option<f64>,
    observations: VecDeque<FrameObservation>,
    seen: HashSet<(u32, u64, i64, &'static str, u8)>,
    seen_order: VecDeque<(u32, u64, i64, &'static str, u8)>,
    observation_drops: u64,
    dxgi_last: HashMap<u32, i64>,
}

struct Context {
    frames: Arc<Mutex<FrameState>>,
    kernel: Arc<Mutex<KernelData>>,
    lost: Arc<AtomicU32>,
    freq: i64,
    qpc_origin: i64,
    utc_origin: u64,
    driver_threshold: f64,
    driver_events: bool,
    process_events: bool,
    hard_faults: Option<Arc<Mutex<hard_faults::State>>>,
    live_hud_frames: Arc<Mutex<VecDeque<(u64, f64)>>>,
}

pub struct Collector {
    frames: Arc<Mutex<FrameState>>,
    pub kernel: Arc<Mutex<KernelData>>,
    _sessions: Vec<Session>,
    lost: Arc<AtomicU32>,
    kernel_lost: Arc<AtomicU32>,
    hard_faults: Option<Arc<Mutex<hard_faults::State>>>,
    live_hud_frames: Arc<Mutex<VecDeque<(u64, f64)>>>,
    freq: i64,
    previous_lost: u32,
    pub status: String,
    pub kernel_status: String,
    pub warnings: Vec<String>,
}
impl Collector {
    pub fn flush_handle(&self) -> Option<u64> {
        self._sessions
            .iter()
            .find(|s| !s.kernel)
            .map(|s| s.control.Value)
    }
    pub fn live_frames_handle(&self) -> Arc<Mutex<VecDeque<(u64, f64)>>> {
        Arc::clone(&self.live_hud_frames)
    }
    #[allow(dead_code)]
    pub fn drain_live_frames(&self) -> Vec<(u64, f64)> {
        let mut q = self
            .live_hud_frames
            .lock()
            .unwrap_or_else(|p| p.into_inner());
        q.drain(..).collect()
    }
    pub fn pause(&mut self) {
        self._sessions.clear();
        *self.frames.lock().unwrap_or_else(|p| p.into_inner()) = FrameState::default();
        if let Some(state) = &self.hard_faults {
            *state.lock().unwrap_or_else(|p| p.into_inner()) = hard_faults::State::default();
        }
        self.status = "paused".into();
        self.kernel_status = "paused".into();
    }
    pub fn new(config: &Config) -> Self {
        let frames = Arc::new(Mutex::new(FrameState::default()));
        let kernel = Arc::new(Mutex::new(if config.collection.dpc_events {
            KernelData::new()
        } else {
            KernelData::default()
        }));
        let lost = Arc::new(AtomicU32::new(0));
        let kernel_lost = Arc::new(AtomicU32::new(0));
        let hard_faults = config
            .diagnostics
            .hard_faults
            .then(|| Arc::new(Mutex::new(hard_faults::State::default())));
        let live_hud_frames = Arc::new(Mutex::new(VecDeque::with_capacity(512)));
        let freq = frequency();
        let mut this = Self {
            frames,
            kernel,
            _sessions: Vec::new(),
            lost,
            kernel_lost,
            hard_faults,
            live_hud_frames: Arc::clone(&live_hud_frames),
            freq,
            previous_lost: 0,
            status: "disabled".into(),
            kernel_status: "disabled".into(),
            warnings: Vec::new(),
        };
        let qpc_origin = qpc();
        let utc_origin = crate::model::now_ms();
        for (enabled, is_kernel) in [
            (config.collection.frames, false),
            (
                config.collection.dpc_events
                    || config.collection.boot
                    || config.diagnostics.hard_faults,
                true,
            ),
        ] {
            if !enabled {
                continue;
            }
            let context = Box::new(Context {
                frames: Arc::clone(&this.frames),
                kernel: Arc::clone(&this.kernel),
                lost: Arc::clone(if is_kernel {
                    &this.kernel_lost
                } else {
                    &this.lost
                }),
                freq,
                qpc_origin,
                utc_origin,
                driver_threshold: config.driver_spike_ms,
                driver_events: config.collection.dpc_events,
                process_events: config.collection.boot,
                hard_faults: if is_kernel {
                    this.hard_faults.clone()
                } else {
                    None
                },
                live_hud_frames: Arc::clone(&this.live_hud_frames),
            });
            let name = format!(
                "stutter-watch-{}-{}-{}",
                if is_kernel { "kernel" } else { "frames" },
                std::process::id(),
                utc_origin
            );
            match Session::start(&name, is_kernel, context) {
                Ok(session) => {
                    let degraded = !session.warnings.is_empty();
                    this.warnings.extend(session.warnings.iter().cloned());
                    this._sessions.push(session);
                    if is_kernel {
                        this.kernel_status = "active".into();
                    } else {
                        this.status = if degraded {
                            "active (some providers unavailable)"
                        } else {
                            "active"
                        }
                        .into();
                    }
                }
                Err(e) => {
                    let warning = format!(
                        "{} unavailable: {e:#}",
                        if is_kernel { "Kernel ETW" } else { "Frame ETW" }
                    );
                    this.warnings.push(warning.clone());
                    if is_kernel {
                        this.kernel_status = warning;
                    } else {
                        this.status = warning;
                    }
                }
            }
        }
        this
    }
    pub fn hard_faults(&mut self) -> HardFaults {
        self.refresh_status();
        let Some(state) = &self.hard_faults else {
            return HardFaults {
                status: "disabled".into(),
                ..Default::default()
            };
        };
        state.lock().unwrap_or_else(|p| p.into_inner()).drain(
            &self.kernel_status,
            self.kernel_lost.load(Ordering::Relaxed) as u64,
        )
    }
    pub fn kernel_lost(&self) -> u64 {
        self.kernel_lost.load(Ordering::Relaxed) as u64
    }
    fn refresh_status(&mut self) {
        for session in &self._sessions {
            let result = session.result.load(Ordering::Relaxed);
            if result != u32::MAX {
                let status =
                    format!("ETW consumer stopped (status {result}); PDH collection continues");
                if session.kernel {
                    self.kernel_status = status;
                } else {
                    self.status = status;
                }
            }
        }
    }
    pub fn collect(&mut self, pid: u32, processes: &[Process]) -> Frames {
        self.refresh_status();
        let mut state = self.frames.lock().unwrap_or_else(|p| p.into_inner());
        if state.foreground != pid {
            state.foreground = pid;
            state.chains.clear();
            state.starts.clear();
            state.tokens.clear();
            state.token_seen = false;
            state.dropped = 0;
            state.present_work = None;
            state.dxgi_last.clear();
        }
        let mut targets = HashSet::from([pid]);
        for _ in 0..8 {
            let old = targets.len();
            for p in processes {
                if targets.len() < 256 && targets.contains(&p.parent_pid) {
                    targets.insert(p.pid);
                }
            }
            if targets.len() == old {
                break;
            }
        }
        state.targets = targets;
        let cutoff = qpc() - self.freq * 30;
        for chain in state.chains.values_mut() {
            while chain.times.front().is_some_and(|(ts, _)| *ts < cutoff) {
                chain.times.pop_front();
            }
        }
        let best = state
            .chains
            .iter()
            .filter(|(_, chain)| !chain.times.is_empty() && qpc() - chain.last < self.freq * 2)
            .max_by_key(|(_, chain)| (chain.source == "DXGI", chain.times.len()))
            .map(|(key, _)| *key);
        let mut output=Frames{status:self.status.clone(),source:"DXGI successful Present cadence (foreground process family); discarded tokens cover composed flip only".into(),pid,
            events_lost:self.lost.load(Ordering::Relaxed),dwm_max_gap_ms:state.dwm_gap.take(),dwm_work_ms:state.dwm_work.take(),..Default::default()};
        if let Some(key) = best {
            output.pid = key.0;
            let chain = state.chains.get_mut(&key).expect("existing chain");
            output.source = format!(
                "{} Present cadence (foreground process family); composed-flip discard-token coverage only",
                chain.source
            );
            // Do not report stale FPS for an application that stopped presenting.
            if qpc() - chain.last < self.freq * 2 {
                let mut times: Vec<_> = chain.times.iter().map(|(_, t)| *t).collect();
                output.frame_time_ms = times.last().copied();
                output.max_frame_time_ms = chain.maximum.take();
                if !times.is_empty() {
                    output.fps = Some(1000.0 / (times.iter().sum::<f64>() / times.len() as f64));
                }
                times.sort_by(|a, b| b.total_cmp(a));
                output.low_1pct_fps = tail_fps(&times, 0.01);
                output.low_01pct_fps = tail_fps(&times, 0.001);
            } else {
                chain.maximum = None;
            }
        }
        output.dropped_frames = state.token_seen.then_some(state.dropped);
        output.present_work_ms = state.present_work.take();
        output.observations = state.observations.drain(..).collect();
        let new_lost = output.events_lost.saturating_sub(self.previous_lost) as u64;
        self.previous_lost = output.events_lost;
        if state.observation_drops > 0 || output.events_lost > 0 {
            for observation in &mut output.observations {
                observation.completeness = FrameCompleteness::Partial;
            }
        }
        if let Some(first) = output.observations.first_mut() {
            first.lost_events = new_lost.saturating_add(state.observation_drops);
        }
        state.observation_drops = 0;
        for chain in state.chains.values_mut() {
            chain.maximum = None;
        }
        state.dropped = 0;
        output
    }
}

#[allow(clippy::too_many_arguments)]
fn observe(
    state: &mut FrameState,
    context: &Context,
    time: i64,
    pid: u32,
    stream: u64,
    kind: FrameKind,
    source: &'static str,
    duration_ms: f64,
) {
    const LIMIT: usize = 16_384;
    let tag = match kind {
        FrameKind::PresentInterval => 0,
        FrameKind::WorkDuration => 1,
        FrameKind::DisplayInterval => 2,
        FrameKind::CpuFrameInterval => 3,
    };
    let key = (pid, stream, time, source, tag);
    if !duration_ms.is_finite() || duration_ms < 0.0 || !state.seen.insert(key) {
        return;
    }
    state.seen_order.push_back(key);
    while state.seen_order.len() > LIMIT {
        if let Some(old) = state.seen_order.pop_front() {
            state.seen.remove(&old);
        }
    }
    if state.observations.len() >= LIMIT {
        state.observations.pop_front();
        state.observation_drops += 1;
    }
    let lost = context.lost.load(Ordering::Relaxed) as u64;
    let ts_ms = context.utc_origin as f64
        + (time - context.qpc_origin) as f64 * 1000.0 / context.freq as f64;
    if kind == FrameKind::PresentInterval
        && duration_ms > 0.0
        && let Ok(mut live) = context.live_hud_frames.lock()
    {
        if live.len() >= 4096 {
            live.pop_front();
        }
        live.push_back((ts_ms.max(0.0) as u64, duration_ms));
    }
    state.observations.push_back(FrameObservation {
        timestamp_ms: ts_ms,
        time_basis: FrameTimeBasis::UnixEpoch,
        source: source.into(),
        process_id: Some(pid),
        stream_id: Some(format!("{source}:{stream:x}")),
        kind,
        duration_ms,
        completeness: if lost == 0 {
            FrameCompleteness::Complete
        } else {
            FrameCompleteness::Partial
        },
        lost_events: 0,
        utc_anchor_ms: None,
        sampling: FrameSampling::PerFrame,
        jank_type: None,
    });
}

fn tail_fps(times: &[f64], fraction: f64) -> Option<f64> {
    crate::model::low_fps_from_frame_times(times, fraction)
}
