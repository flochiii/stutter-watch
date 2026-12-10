//! Read-only Linux counters. Parsers accept explicit roots for deterministic fixtures.
use crate::{config::Config, model::*};
use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
};
#[path = "linux/sensors.rs"]
mod sensors;
#[cfg(target_os = "linux")]
#[path = "linux/taskstats.rs"]
mod taskstats;

/// Resolves a Linux process executable/comm name from `/proc/<pid>/cmdline` (preferred,
/// because `/proc/<pid>/comm` is truncated to 15 bytes by the kernel) or `/proc/<pid>/comm`.
pub fn process_program_from_proc(root: &Path, pid: u32) -> Option<String> {
    if pid == 0 {
        return None;
    }
    let dir = root.join(pid.to_string());
    if let Ok(bytes) = std::fs::read(dir.join("cmdline")) {
        let first = bytes.split(|&b| b == 0).next().unwrap_or_default();
        let arg0 = String::from_utf8_lossy(first);
        let base = arg0.trim().rsplit(['/', '\\']).next().unwrap_or("").trim();
        if !base.is_empty() {
            return Some(base.to_string());
        }
    }
    if let Ok(comm) = std::fs::read_to_string(dir.join("comm")) {
        let name = comm.trim();
        if !name.is_empty() {
            return Some(name.to_string());
        }
    }
    None
}

#[cfg(target_os = "linux")]
mod x11_foreground {
    use super::process_program_from_proc;
    use crate::model::{Foreground, SourceStatus};
    use std::path::Path;
    use x11rb::{
        connection::Connection,
        protocol::xproto::{Atom, AtomEnum, ConnectionExt},
        rust_connection::RustConnection,
    };

    #[derive(Default)]
    pub struct Collector {
        conn: Option<ConnectionState>,
    }

    struct ConnectionState {
        conn: RustConnection,
        root: u32,
        net_active_window: Atom,
        net_wm_pid: Atom,
        net_wm_state: Atom,
        net_wm_state_fullscreen: Atom,
    }

    fn is_wayland_session() -> bool {
        std::env::var_os("WAYLAND_DISPLAY").is_some_and(|v| !v.is_empty())
            || std::env::var("XDG_SESSION_TYPE").is_ok_and(|v| v.eq_ignore_ascii_case("wayland"))
    }

    fn connect() -> Option<ConnectionState> {
        let (conn, screen) = x11rb::connect(None).ok()?;
        let root = conn.setup().roots.get(screen)?.root;
        let net_active_window = conn
            .intern_atom(false, b"_NET_ACTIVE_WINDOW")
            .ok()?
            .reply()
            .ok()?
            .atom;
        let net_wm_pid = conn
            .intern_atom(false, b"_NET_WM_PID")
            .ok()?
            .reply()
            .ok()?
            .atom;
        let net_wm_state = conn
            .intern_atom(false, b"_NET_WM_STATE")
            .ok()?
            .reply()
            .ok()?
            .atom;
        let net_wm_state_fullscreen = conn
            .intern_atom(false, b"_NET_WM_STATE_FULLSCREEN")
            .ok()?
            .reply()
            .ok()?
            .atom;
        Some(ConnectionState {
            conn,
            root,
            net_active_window,
            net_wm_pid,
            net_wm_state,
            net_wm_state_fullscreen,
        })
    }

    impl Collector {
        pub fn collect(&mut self, proc_root: &Path) -> (Foreground, SourceStatus) {
            if is_wayland_session() {
                self.conn = None;
                return (
                    Foreground::default(),
                    SourceStatus {
                        available: false,
                        reason: "wayland_active_window_unavailable".into(),
                        partial: false,
                    },
                );
            }
            if std::env::var_os("DISPLAY").is_none_or(|v| v.is_empty()) {
                self.conn = None;
                return (
                    Foreground::default(),
                    SourceStatus {
                        available: false,
                        reason: "x11_display_unavailable".into(),
                        partial: false,
                    },
                );
            }
            if self.conn.is_none() {
                self.conn = connect();
            }
            let Some(state) = self.conn.as_ref() else {
                return (
                    Foreground::default(),
                    SourceStatus {
                        available: false,
                        reason: "x11_connect_failed".into(),
                        partial: false,
                    },
                );
            };
            let Ok(active_cookie) = state.conn.get_property(
                false,
                state.root,
                state.net_active_window,
                AtomEnum::WINDOW,
                0,
                1,
            ) else {
                self.conn = None;
                return (
                    Foreground::default(),
                    SourceStatus {
                        available: false,
                        reason: "x11_property_query_failed".into(),
                        partial: false,
                    },
                );
            };
            let Ok(active_reply) = active_cookie.reply() else {
                self.conn = None;
                return (
                    Foreground::default(),
                    SourceStatus {
                        available: false,
                        reason: "x11_reply_failed".into(),
                        partial: false,
                    },
                );
            };
            let Some(win) = active_reply
                .value32()
                .and_then(|mut it| it.next())
                .filter(|&w| w != 0)
            else {
                return (
                    Foreground::default(),
                    SourceStatus {
                        available: false,
                        reason: "x11_no_active_window".into(),
                        partial: false,
                    },
                );
            };
            let pid_cookie = match state.conn.get_property(
                false,
                win,
                state.net_wm_pid,
                AtomEnum::CARDINAL,
                0,
                1,
            ) {
                Ok(cookie) => cookie,
                Err(_) => {
                    return (
                        Foreground::default(),
                        SourceStatus {
                            available: false,
                            reason: "x11_property_query_failed".into(),
                            partial: false,
                        },
                    );
                }
            };
            let pid_reply = match pid_cookie.reply() {
                Ok(reply) => reply,
                Err(_) => {
                    return (
                        Foreground::default(),
                        SourceStatus {
                            available: false,
                            reason: "x11_reply_failed".into(),
                            partial: false,
                        },
                    );
                }
            };
            let Some(pid) = pid_reply
                .value32()
                .and_then(|mut it| it.next())
                .filter(|&p| p != 0)
            else {
                return (
                    Foreground {
                        hwnd: u64::from(win),
                        ..Default::default()
                    },
                    SourceStatus {
                        available: false,
                        reason: "x11_pid_unavailable".into(),
                        partial: false,
                    },
                );
            };
            let Some(program) = process_program_from_proc(proc_root, pid) else {
                return (
                    Foreground {
                        hwnd: u64::from(win),
                        pid,
                        ..Default::default()
                    },
                    SourceStatus {
                        available: false,
                        reason: "proc_program_unavailable".into(),
                        partial: false,
                    },
                );
            };
            let (fullscreen, partial, reason) = match state
                .conn
                .get_property(false, win, state.net_wm_state, AtomEnum::ATOM, 0, 64)
                .ok()
                .and_then(|cookie| cookie.reply().ok())
            {
                Some(reply) if reply.type_ != 0 => (
                    reply
                        .value32()
                        .is_some_and(|mut it| it.any(|atom| atom == state.net_wm_state_fullscreen)),
                    false,
                    String::new(),
                ),
                Some(_) => (false, false, String::new()),
                None => (false, true, "x11_wm_state_unavailable".into()),
            };
            (
                Foreground {
                    hwnd: u64::from(win),
                    pid,
                    program,
                    fullscreen,
                    ..Default::default()
                },
                SourceStatus {
                    available: true,
                    reason,
                    partial,
                },
            )
        }
    }
}

#[derive(Clone, Debug, Default)]
pub struct CpuTicks {
    pub total: u64,
    pub idle: u64,
}
pub fn cpu_ticks(line: &str) -> Option<CpuTicks> {
    let numbers: Vec<u64> = line
        .split_whitespace()
        .skip(1)
        .take(8)
        .map(str::parse)
        .collect::<Result<_, _>>()
        .ok()?;
    (numbers.len() >= 4).then(|| CpuTicks {
        total: numbers.iter().sum(),
        idle: numbers[3] + numbers.get(4).copied().unwrap_or(0),
    })
}
pub fn cpu_usage(old: &CpuTicks, new: &CpuTicks) -> Option<f64> {
    let total = new.total.checked_sub(old.total)?;
    let idle = new.idle.checked_sub(old.idle)?;
    (total > 0 && idle <= total).then(|| 100.0 * (total - idle) as f64 / total as f64)
}
pub fn memory(text: &str) -> Option<Memory> {
    let values: BTreeMap<&str, u64> = text
        .lines()
        .filter_map(|l| {
            let (k, v) = l.split_once(':')?;
            Some((
                k,
                v.split_whitespace()
                    .next()?
                    .parse::<u64>()
                    .ok()?
                    .checked_mul(1024)?,
            ))
        })
        .collect();
    let total = *values.get("MemTotal")?;
    let available = *values.get("MemAvailable")?;
    if total == 0 || available > total {
        return None;
    }
    Some(Memory {
        total_bytes: total,
        available_bytes: available,
        used_bytes: total - available,
        cache_bytes: values
            .get("Cached")
            .map(|v| (*v + values.get("SReclaimable").copied().unwrap_or(0)) as f64),
        commit_bytes: values.get("Committed_AS").map(|v| *v as f64),
        commit_limit_bytes: values.get("CommitLimit").map(|v| *v as f64),
        pagefile_used_bytes: values
            .get("SwapTotal")
            .zip(values.get("SwapFree"))
            .map(|(a, b)| a.saturating_sub(*b)),
        ..Default::default()
    })
}
#[derive(Clone, Debug)]
pub struct ProcessTicks {
    pub process: Process,
    pub ticks: u64,
    pub start: u64,
}
pub fn process_stat(
    text: &str,
    ticks_per_second: u64,
    page_size: u64,
    boot_ms: u64,
) -> Option<ProcessTicks> {
    let (pid, rest) = text.split_once(" (")?;
    let end = rest.rfind(") ")?;
    let name = rest[..end].to_owned();
    let fields: Vec<_> = rest[end + 2..].split_whitespace().collect();
    let n = |i: usize| fields.get(i)?.parse::<u64>().ok();
    let start = n(19)?;
    Some(ProcessTicks {
        ticks: n(11)?.checked_add(n(12)?)?,
        start,
        process: Process {
            pid: pid.parse().ok()?,
            parent_pid: n(1)? as u32,
            name,
            created_ms: boot_ms + start.saturating_mul(1000) / ticks_per_second.max(1),
            threads: n(17)? as u32,
            working_set_bytes: n(21)?.saturating_mul(page_size),
            ..Default::default()
        },
    })
}
#[derive(Clone, Debug, Default)]
pub struct DiskTicks {
    pub reads: u64,
    pub read_sectors: u64,
    pub read_ms: u64,
    pub writes: u64,
    pub write_sectors: u64,
    pub write_ms: u64,
    pub weighted_ms: u64,
}
pub fn disks(text: &str) -> BTreeMap<String, (String, DiskTicks)> {
    text.lines()
        .filter_map(|l| {
            let f: Vec<_> = l.split_whitespace().collect();
            let n = |i: usize| f.get(i)?.parse().ok();
            Some((
                f.get(2)?.to_string(),
                (
                    format!("{}:{}", f.first()?, f.get(1)?),
                    DiskTicks {
                        reads: n(3)?,
                        read_sectors: n(5)?,
                        read_ms: n(6)?,
                        writes: n(7)?,
                        write_sectors: n(9)?,
                        write_ms: n(10)?,
                        weighted_ms: n(13)?,
                    },
                ),
            ))
        })
        .collect()
}
pub fn disk_delta(name: &str, a: &DiskTicks, b: &DiskTicks, interval_ms: u64) -> DiskDevice {
    let latency = |ops: Option<u64>, ms: Option<u64>| {
        ops.filter(|v| *v > 0)
            .zip(ms)
            .map(|(ops, ms)| ms as f64 / ops as f64)
    };
    let rate = |x: u64, y: u64| {
        y.checked_sub(x)
            .filter(|_| interval_ms > 0)
            .map(|v| v as f64 * 512.0 / 1_000_000.0 * 1000.0 / interval_ms as f64)
    };
    DiskDevice {
        name: name.into(),
        read_mb_sec: rate(a.read_sectors, b.read_sectors),
        write_mb_sec: rate(a.write_sectors, b.write_sectors),
        read_latency_ms: latency(
            b.reads.checked_sub(a.reads),
            b.read_ms.checked_sub(a.read_ms),
        ),
        write_latency_ms: latency(
            b.writes.checked_sub(a.writes),
            b.write_ms.checked_sub(a.write_ms),
        ),
        queue: b
            .weighted_ms
            .checked_sub(a.weighted_ms)
            .filter(|_| interval_ms > 0)
            .map(|v| v as f64 / interval_ms as f64),
    }
}
#[derive(Clone, Debug, Default)]
pub struct PressureTicks {
    some: Option<u64>,
    full: Option<u64>,
    avg10: Option<f64>,
}
pub fn pressure(text: &str) -> PressureTicks {
    let mut result = PressureTicks::default();
    for l in text.lines() {
        let mut f = l.split_whitespace();
        let kind = f.next();
        let fields: BTreeMap<_, _> = f.filter_map(|v| v.split_once('=')).collect();
        match kind {
            Some("some") => {
                result.some = fields.get("total").and_then(|v| v.parse().ok());
                result.avg10 = fields
                    .get("avg10")
                    .and_then(|v| v.parse::<f64>().ok())
                    .filter(|v| v.is_finite() && (0.0..=100.0).contains(v));
            }
            Some("full") => result.full = fields.get("total").and_then(|v| v.parse().ok()),
            _ => {}
        }
    }
    result
}
pub fn pressure_delta(a: &PressureTicks, b: &PressureTicks, interval_ms: u64) -> PressureResource {
    let delta = |a: Option<u64>, b: Option<u64>| {
        a.zip(b)
            .and_then(|(a, b)| b.checked_sub(a))
            .filter(|_| (100..=3000).contains(&interval_ms))
            .map(|v| (v as f64 / interval_ms as f64 / 10.0).clamp(0.0, 100.0))
    };
    PressureResource {
        some_pct: delta(a.some, b.some),
        full_pct: delta(a.full, b.full),
        avg10: b.avg10,
    }
}

type ProcessHistory = BTreeMap<u32, (u64, u64, Option<(u64, u64)>)>;

pub struct Procfs {
    root: PathBuf,
    sys: PathBuf,
    old_cpu: BTreeMap<String, CpuTicks>,
    old_disks: BTreeMap<String, (String, DiskTicks)>,
    old_pressure: BTreeMap<String, PressureTicks>,
    old_processes: ProcessHistory,
    ticks: u64,
    pages: u64,
    own_previous: Option<(u64, u64)>,
    #[cfg(target_os = "linux")]
    task_delays: taskstats::Collector,
    #[cfg(target_os = "linux")]
    foreground: x11_foreground::Collector,
}
impl Procfs {
    pub fn new(root: PathBuf, sys: PathBuf, ticks: u64, pages: u64) -> Self {
        Self {
            root,
            sys,
            ticks,
            pages,
            old_cpu: BTreeMap::new(),
            old_disks: BTreeMap::new(),
            old_pressure: BTreeMap::new(),
            old_processes: BTreeMap::new(),
            own_previous: None,
            #[cfg(target_os = "linux")]
            task_delays: taskstats::Collector::default(),
            #[cfg(target_os = "linux")]
            foreground: x11_foreground::Collector::default(),
        }
    }
    pub fn collect(&mut self, c: &Config, elapsed_ms: u64, interval_ms: u64) -> Sample {
        let mut s = Sample {
            ts_ms: now_ms(),
            elapsed_ms,
            interval_ms,
            sources: Some(c.collection.clone()),
            ..Default::default()
        };
        let stat = std::fs::read_to_string(self.root.join("stat")).unwrap_or_default();
        let boot_ms = stat
            .lines()
            .find_map(|l| l.strip_prefix("btime "))
            .and_then(|v| v.parse::<u64>().ok())
            .unwrap_or(0)
            .saturating_mul(1000);
        s.uptime_ms = std::fs::read_to_string(self.root.join("uptime"))
            .ok()
            .and_then(|v| v.split_whitespace().next()?.parse::<f64>().ok())
            .map(|v| (v * 1000.0) as u64)
            .unwrap_or(0);
        let cpu: BTreeMap<_, _> = stat
            .lines()
            .filter(|l| l.starts_with("cpu"))
            .filter_map(|l| Some((l.split_whitespace().next()?.to_string(), cpu_ticks(l)?)))
            .collect();
        let total_delta = self
            .old_cpu
            .get("cpu")
            .zip(cpu.get("cpu"))
            .and_then(|(a, b)| b.total.checked_sub(a.total))
            .filter(|v| *v > 0);
        if c.collection.cpu_total {
            s.cpu.usage_pct = self
                .old_cpu
                .get("cpu")
                .zip(cpu.get("cpu"))
                .and_then(|(a, b)| cpu_usage(a, b));
        }
        if c.collection.cpu_cores {
            for (name, b) in cpu.iter().filter(|(n, _)| n.as_str() != "cpu") {
                s.cpu.cores.push(Core {
                    logical_processor: name.trim_start_matches("cpu").into(),
                    usage_pct: self.old_cpu.get(name).and_then(|a| cpu_usage(a, b)),
                    ..Default::default()
                });
            }
        }
        self.old_cpu = cpu;
        if c.collection.memory
            && let Some(mem) = std::fs::read_to_string(self.root.join("meminfo"))
                .ok()
                .and_then(|v| memory(&v))
        {
            s.memory = mem;
        }
        if c.collection.disks {
            let current =
                disks(&std::fs::read_to_string(self.root.join("diskstats")).unwrap_or_default());
            for (name, (device, b)) in &current {
                if name.starts_with("loop")
                    || name.starts_with("ram")
                    || self
                        .sys
                        .join("dev/block")
                        .join(device)
                        .join("partition")
                        .exists()
                {
                    continue;
                }
                if let Some((_, a)) = self.old_disks.get(name) {
                    s.disk.devices.push(disk_delta(name, a, b, interval_ms));
                }
            }
            self.old_disks = current;
        }
        if c.linux.pressure {
            let mut out = Pressure::default();
            for name in ["cpu", "memory", "io"] {
                if let Ok(raw) = std::fs::read_to_string(self.root.join("pressure").join(name)) {
                    let current = pressure(&raw);
                    let value = self
                        .old_pressure
                        .get(name)
                        .map(|a| pressure_delta(a, &current, interval_ms));
                    match name {
                        "cpu" => out.cpu = value,
                        "memory" => out.memory = value,
                        _ => out.io = value,
                    }
                    self.old_pressure.insert(name.into(), current);
                }
            }
            s.pressure = Some(out);
        }
        let mut delay_targets = Vec::new();
        if c.collection.process_cpu
            || c.collection.process_memory
            || c.collection.process_io
            || c.diagnostics.task_delays
        {
            let mut current = BTreeMap::new();
            let mut rows = Vec::new();
            let mut io_rows = Vec::new();
            if let Ok(entries) = std::fs::read_dir(&self.root) {
                for entry in entries.flatten().take(65536) {
                    let Some(pid) = entry
                        .file_name()
                        .to_str()
                        .and_then(|v| v.parse::<u32>().ok())
                    else {
                        continue;
                    };
                    let Some(mut value) = std::fs::read_to_string(entry.path().join("stat"))
                        .ok()
                        .and_then(|v| process_stat(&v, self.ticks, self.pages, boot_ms))
                    else {
                        continue;
                    };
                    let old = self
                        .old_processes
                        .get(&pid)
                        .filter(|(start, _, _)| *start == value.start);
                    let io = if c.collection.process_io {
                        std::fs::read_to_string(entry.path().join("io"))
                            .ok()
                            .and_then(|raw| {
                                let m: BTreeMap<_, _> = raw
                                    .lines()
                                    .filter_map(|l| {
                                        let (k, v) = l.split_once(':')?;
                                        Some((k, v.trim().parse::<u64>().ok()?))
                                    })
                                    .collect();
                                Some((*m.get("read_bytes")?, *m.get("write_bytes")?))
                            })
                    } else {
                        None
                    };
                    if let Some(delta) = old
                        .and_then(|(_, ticks, _)| value.ticks.checked_sub(*ticks))
                        .zip(total_delta)
                    {
                        value.process.cpu_pct =
                            (delta.0 as f64 / delta.1 as f64 * 100.0).clamp(0.0, 100.0);
                    }
                    if let Some(((ar, aw), (br, bw))) =
                        old.and_then(|v| v.2).zip(io).filter(|_| interval_ms > 0)
                        && let Some((r, w)) = br.checked_sub(ar).zip(bw.checked_sub(aw))
                    {
                        value.process.io_read_bytes_sec =
                            Some(r as f64 * 1000.0 / interval_ms as f64);
                        value.process.io_write_bytes_sec =
                            Some(w as f64 * 1000.0 / interval_ms as f64);
                        io_rows.push(value.process.clone());
                    }
                    current.insert(pid, (value.start, value.ticks, io));
                    rows.push(value.process);
                }
            }
            self.old_processes = current;
            let top = |rows: &[Process], metric: fn(&Process) -> f64| {
                let mut rows = rows.to_vec();
                rows.sort_unstable_by(|a, b| metric(b).total_cmp(&metric(a)));
                rows.truncate(c.collection.process_limit);
                rows
            };
            if c.collection.process_cpu {
                s.cpu.top = top(&rows, |p| p.cpu_pct);
            }
            if c.collection.process_memory {
                s.memory.top = top(&rows, |p| p.working_set_bytes as f64);
            }
            if c.collection.process_io {
                s.disk.top = top(&io_rows, |p| {
                    p.io_read_bytes_sec.unwrap_or(0.0) + p.io_write_bytes_sec.unwrap_or(0.0)
                });
            }
            if c.diagnostics.task_delays {
                delay_targets = top(&rows, |p| {
                    p.cpu_pct
                        + (p.io_read_bytes_sec.unwrap_or(0.0) + p.io_write_bytes_sec.unwrap_or(0.0))
                            / 1_000_000.0
                });
            }
        }
        let mut diagnostics = Diagnostics {
            hard_faults: HardFaults {
                status: if c.diagnostics.hard_faults {
                    "linux_etw_unavailable"
                } else {
                    "disabled"
                }
                .into(),
                ..Default::default()
            },
            task_delays: TaskDelays {
                status: "disabled".into(),
                ..Default::default()
            },
            sensors: if c.diagnostics.sensors {
                sensors::collect(&self.sys)
            } else {
                SensorReadings {
                    status: "disabled".into(),
                    ..Default::default()
                }
            },
            ..Default::default()
        };
        #[cfg(target_os = "linux")]
        if c.diagnostics.task_delays {
            diagnostics.task_delays = self.task_delays.collect(&self.root, &delay_targets);
        } else {
            self.task_delays.pause();
        }
        #[cfg(not(target_os = "linux"))]
        {
            let _ = delay_targets;
        }
        let own = self.root.join(std::process::id().to_string()).join("stat");
        if let Some(own) = std::fs::read_to_string(own)
            .ok()
            .and_then(|v| process_stat(&v, self.ticks, self.pages, boot_ms))
        {
            diagnostics.recorder.working_set_bytes = Some(own.process.working_set_bytes);
            diagnostics.recorder.cpu_pct = self
                .own_previous
                .filter(|(identity, _)| *identity == own.start)
                .and_then(|(_, ticks)| own.ticks.checked_sub(ticks))
                .zip(total_delta)
                .map(|(ticks, total)| (ticks as f64 / total as f64 * 100.0).clamp(0.0, 100.0));
            self.own_previous = Some((own.start, own.ticks));
        } else {
            self.own_previous = None;
        }
        for (name, enabled, available, reason) in [
            (
                "hard_faults",
                c.diagnostics.hard_faults,
                false,
                diagnostics.hard_faults.status.clone(),
            ),
            (
                "task_delays",
                c.diagnostics.task_delays,
                diagnostics.task_delays.status.starts_with("active"),
                diagnostics.task_delays.status.clone(),
            ),
            (
                "sensors",
                c.diagnostics.sensors,
                !diagnostics.sensors.readings.is_empty(),
                diagnostics.sensors.status.clone(),
            ),
        ] {
            s.source_status.insert(
                name.into(),
                SourceStatus {
                    available: enabled && available,
                    reason,
                    partial: enabled && available,
                },
            );
        }
        s.diagnostics = Some(diagnostics);
        for name in ["frames", "dpc", "dpc_events", "boot", "window_response"] {
            s.source_status.insert(
                name.into(),
                SourceStatus {
                    available: false,
                    reason: "linux_platform_source".into(),
                    partial: false,
                },
            );
        }
        #[cfg(target_os = "linux")]
        {
            let (fg, fg_status) = self.foreground.collect(&self.root);
            s.foreground = fg;
            s.source_status.insert("foreground".into(), fg_status);
        }
        #[cfg(not(target_os = "linux"))]
        {
            s.source_status.insert(
                "foreground".into(),
                SourceStatus {
                    available: false,
                    reason: "linux_platform_source".into(),
                    partial: false,
                },
            );
        }
        for (name, available) in [
            ("cpu_total", s.cpu.usage_pct.is_some()),
            ("memory", s.memory.total_bytes > 0),
            ("disks", !s.disk.devices.is_empty()),
            (
                "pressure",
                s.pressure
                    .as_ref()
                    .is_some_and(|p| p.cpu.is_some() || p.memory.is_some() || p.io.is_some()),
            ),
        ] {
            s.source_status.insert(
                name.into(),
                SourceStatus {
                    available,
                    reason: if available {
                        String::new()
                    } else {
                        "linux_initializing_or_unavailable".into()
                    },
                    partial: false,
                },
            );
        }
        s
    }
    pub fn pause(&mut self) {
        self.old_processes.clear();
        self.old_cpu.clear();
        self.old_pressure.clear();
        self.old_disks.clear();
        self.own_previous = None;
        #[cfg(target_os = "linux")]
        self.task_delays.pause();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn cpu_excludes_double_counted_guest_and_handles_resets() {
        let a = cpu_ticks("cpu 10 0 10 80 0 0 0 0 8 0").unwrap();
        assert_eq!(a.total, 100);
        let b = cpu_ticks("cpu 20 0 20 160 0 0 0 0 16 0").unwrap();
        assert_eq!(cpu_usage(&a, &b), Some(20.0));
        assert!(cpu_usage(&b, &a).is_none());
    }
    #[test]
    fn memory_requires_available_and_converts_kib() {
        let m =
            memory("MemTotal: 1000 kB\nMemAvailable: 250 kB\nSwapTotal: 100 kB\nSwapFree: 20 kB")
                .unwrap();
        assert_eq!(m.used_bytes, 750 * 1024);
        assert_eq!(m.pagefile_used_bytes, Some(80 * 1024));
        assert!(memory("MemTotal: 1000 kB").is_none());
    }
    #[test]
    fn pressure_uses_total_deltas_and_rejects_clock_gaps() {
        let a = pressure("some avg10=1.00 total=100000\nfull avg10=0 total=1000");
        let b = pressure("some avg10=2.00 total=200000\nfull avg10=0 total=26000");
        let p = pressure_delta(&a, &b, 500);
        assert_eq!(p.some_pct, Some(20.0));
        assert_eq!(p.full_pct, Some(5.0));
        assert!(pressure_delta(&b, &a, 500).some_pct.is_none());
        assert!(pressure_delta(&a, &b, 6000).full_pct.is_none());
    }
    #[test]
    fn disk_latency_is_per_completed_operation() {
        let a = DiskTicks::default();
        let b = DiskTicks {
            reads: 2,
            read_ms: 100,
            read_sectors: 2048,
            weighted_ms: 250,
            ..Default::default()
        };
        let d = disk_delta("disk", &a, &b, 500);
        assert_eq!(d.read_latency_ms, Some(50.0));
        assert_eq!(d.queue, Some(0.5));
        assert!(d.write_latency_ms.is_none());
        assert!(disk_delta("disk", &b, &a, 500).read_mb_sec.is_none());
    }
    #[test]
    fn process_program_from_proc_reads_comm_and_cmdline_without_panicking() {
        let dir = tempfile::tempdir().unwrap();
        let pid_dir = dir.path().join("1234");
        std::fs::create_dir_all(&pid_dir).unwrap();
        std::fs::write(pid_dir.join("comm"), "cs2\n").unwrap();
        assert_eq!(
            process_program_from_proc(dir.path(), 1234),
            Some("cs2".to_string())
        );

        // Fallback to cmdline argv[0] basename when comm is empty.
        let pid2_dir = dir.path().join("5678");
        std::fs::create_dir_all(&pid2_dir).unwrap();
        std::fs::write(pid2_dir.join("comm"), "\n").unwrap();
        std::fs::write(
            pid2_dir.join("cmdline"),
            b"/opt/games/cyberpunk2077\0--flag\0",
        )
        .unwrap();
        assert_eq!(
            process_program_from_proc(dir.path(), 5678),
            Some("cyberpunk2077".to_string())
        );

        // Missing or zero PID returns None (Unknown) without panicking.
        assert_eq!(process_program_from_proc(dir.path(), 9999), None);
        assert_eq!(process_program_from_proc(dir.path(), 0), None);
    }

    #[test]
    fn process_program_prefers_cmdline_over_truncated_comm() {
        let dir = tempfile::tempdir().unwrap();
        let pid_dir = dir.path().join("4321");
        std::fs::create_dir_all(&pid_dir).unwrap();
        std::fs::write(pid_dir.join("comm"), "telegram-deskto\n").unwrap();
        std::fs::write(pid_dir.join("cmdline"), b"/usr/bin/telegram-desktop\0").unwrap();

        let program = process_program_from_proc(dir.path(), 4321).unwrap();
        assert_eq!(program, "telegram-desktop");
        assert_eq!(
            crate::dashboard::classify_app(&program),
            crate::dashboard::AppKind::NonGame
        );
    }
}
