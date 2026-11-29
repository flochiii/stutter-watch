//! Read-only TGID taskstats client. No exit subscriptions or sysctl changes.
//! Wire contract: Linux include/uapi/linux/{genetlink,taskstats}.h.
//! https://docs.kernel.org/accounting/taskstats.html
//! https://docs.kernel.org/accounting/delay-accounting.html
use crate::model::{Process, ProcessDelay, TaskDelays};
use std::{
    collections::BTreeMap,
    io,
    mem::size_of,
    os::fd::{AsRawFd, FromRawFd, OwnedFd},
    path::Path,
    time::{Duration, Instant},
};

#[derive(Clone, Copy, Debug)]
struct Counters {
    cpu_count: u64,
    cpu_ns: u64,
    io_count: u64,
    io_ns: u64,
}
fn delay_delta(before: (u64, u64), after: (u64, u64)) -> Option<f64> {
    (after.0 > 0 && after.0 >= before.0)
        .then(|| after.1.checked_sub(before.1))
        .flatten()
        .map(|v| v as f64 / 1_000_000.0)
}
fn u16_at(b: &[u8], offset: usize) -> Option<u16> {
    Some(u16::from_ne_bytes(
        b.get(offset..offset + 2)?.try_into().ok()?,
    ))
}
fn u32_at(b: &[u8], offset: usize) -> Option<u32> {
    Some(u32::from_ne_bytes(
        b.get(offset..offset + 4)?.try_into().ok()?,
    ))
}
fn u64_at(b: &[u8], offset: usize) -> Option<u64> {
    Some(u64::from_ne_bytes(
        b.get(offset..offset + 8)?.try_into().ok()?,
    ))
}
fn counters(b: &[u8]) -> Option<Counters> {
    let version = u16_at(b, 0)?;
    // v15 briefly inserted fields into the prefix; v16 restored the stable layout.
    if version == 0 || version == 15 {
        return None;
    }
    Some(Counters {
        cpu_count: u64_at(b, 16)?,
        cpu_ns: u64_at(b, 24)?,
        io_count: u64_at(b, 32)?,
        io_ns: u64_at(b, 40)?,
    })
}
fn attributes(mut b: &[u8]) -> Vec<(u16, &[u8])> {
    let mut out = Vec::new();
    while b.len() >= 4 && out.len() < 128 {
        let Some(length) = u16_at(b, 0)
            .map(usize::from)
            .filter(|n| *n >= 4 && *n <= b.len())
        else {
            break;
        };
        out.push((u16_at(b, 2).unwrap_or(0) & 0x3fff, &b[4..length]));
        let next = (length + 3) & !3;
        if next > b.len() {
            break;
        }
        b = &b[next..];
    }
    out
}
fn stats_reply(b: &[u8], pid: u32) -> Option<Counters> {
    let nested = attributes(b).into_iter().find(|(t, _)| *t == 5)?.1; // AGGR_TGID
    let attrs = attributes(nested);
    if attrs
        .iter()
        .find(|(t, _)| *t == 2)
        .and_then(|(_, b)| u32_at(b, 0))?
        != pid
    {
        return None;
    }
    counters(attrs.iter().find(|(t, _)| *t == 3)?.1)
}
fn request(family: u16, command: u8, sequence: u32, attr: u16, value: &[u8]) -> Vec<u8> {
    let length = 24 + value.len();
    let mut out = vec![0u8; (length + 3) & !3];
    out[..4].copy_from_slice(&(length as u32).to_ne_bytes());
    out[4..6].copy_from_slice(&family.to_ne_bytes());
    out[6..8].copy_from_slice(&1u16.to_ne_bytes()); // NLM_F_REQUEST
    out[8..12].copy_from_slice(&sequence.to_ne_bytes());
    out[16] = command;
    out[17] = 1;
    out[20..22].copy_from_slice(&((value.len() + 4) as u16).to_ne_bytes());
    out[22..24].copy_from_slice(&attr.to_ne_bytes());
    out[24..length].copy_from_slice(value);
    out
}
struct Client {
    socket: OwnedFd,
    family: u16,
    sequence: u32,
}
impl Client {
    fn new(deadline: Instant) -> io::Result<Self> {
        let fd = unsafe {
            libc::socket(
                libc::AF_NETLINK,
                libc::SOCK_RAW | libc::SOCK_CLOEXEC | libc::SOCK_NONBLOCK,
                libc::NETLINK_GENERIC,
            )
        };
        if fd < 0 {
            return Err(io::Error::last_os_error());
        }
        let socket = unsafe { OwnedFd::from_raw_fd(fd) };
        let mut address: libc::sockaddr_nl = unsafe { std::mem::zeroed() };
        address.nl_family = libc::AF_NETLINK as u16;
        if unsafe {
            libc::bind(
                fd,
                (&address as *const libc::sockaddr_nl).cast(),
                size_of::<libc::sockaddr_nl>() as u32,
            )
        } < 0
        {
            return Err(io::Error::last_os_error());
        }
        let mut client = Self {
            socket,
            family: 0x10,
            sequence: 0,
        };
        let reply = client.exchange(3, 2, b"TASKSTATS\0", deadline)?; // CTRL_CMD_GETFAMILY / FAMILY_NAME
        client.family = attributes(&reply)
            .into_iter()
            .find(|(t, _)| *t == 1)
            .and_then(|(_, b)| u16_at(b, 0))
            .ok_or_else(|| {
                io::Error::new(io::ErrorKind::InvalidData, "TASKSTATS family missing")
            })?;
        Ok(client)
    }
    fn exchange(
        &mut self,
        command: u8,
        attr: u16,
        value: &[u8],
        deadline: Instant,
    ) -> io::Result<Vec<u8>> {
        self.sequence = self.sequence.wrapping_add(1);
        let bytes = request(self.family, command, self.sequence, attr, value);
        let mut address: libc::sockaddr_nl = unsafe { std::mem::zeroed() };
        address.nl_family = libc::AF_NETLINK as u16;
        let fd = self.socket.as_raw_fd();
        if unsafe {
            libc::sendto(
                fd,
                bytes.as_ptr().cast(),
                bytes.len(),
                0,
                (&address as *const libc::sockaddr_nl).cast(),
                size_of::<libc::sockaddr_nl>() as u32,
            )
        } < 0
        {
            return Err(io::Error::last_os_error());
        }
        let mut buffer = [0u8; 16_384];
        for _ in 0..64 {
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                break;
            }
            let mut poll = libc::pollfd {
                fd,
                events: libc::POLLIN,
                revents: 0,
            };
            let result = unsafe { libc::poll(&mut poll, 1, remaining.as_millis().min(20) as i32) };
            if result < 0 {
                let error = io::Error::last_os_error();
                if error.kind() == io::ErrorKind::Interrupted {
                    continue;
                }
                return Err(error);
            }
            if result == 0 {
                break;
            }
            let mut sender: libc::sockaddr_nl = unsafe { std::mem::zeroed() };
            let mut size = size_of::<libc::sockaddr_nl>() as u32;
            let count = unsafe {
                libc::recvfrom(
                    fd,
                    buffer.as_mut_ptr().cast(),
                    buffer.len(),
                    libc::MSG_TRUNC,
                    (&mut sender as *mut libc::sockaddr_nl).cast(),
                    &mut size,
                )
            };
            if count < 0 {
                return Err(io::Error::last_os_error());
            }
            if sender.nl_pid != 0 || count as usize > buffer.len() {
                continue;
            }
            let mut b = &buffer[..count as usize];
            while b.len() >= 16 {
                let Some(length) = u32_at(b, 0)
                    .map(|v| v as usize)
                    .filter(|n| *n >= 16 && *n <= b.len())
                else {
                    break;
                };
                if u32_at(b, 8) == Some(self.sequence) {
                    if u16_at(b, 4) == Some(2) {
                        // NLMSG_ERROR contains signed errno
                        let error = u32_at(b, 16).unwrap_or(libc::EIO as u32) as i32;
                        if error != 0 {
                            return Err(io::Error::from_raw_os_error(error.saturating_neg()));
                        }
                    } else if u16_at(b, 4) == Some(self.family) && length >= 20 {
                        return Ok(b[20..length].to_vec());
                    }
                }
                let next = (length + 3) & !3;
                if next > b.len() {
                    break;
                }
                b = &b[next..];
            }
        }
        Err(io::Error::new(
            io::ErrorKind::TimedOut,
            "taskstats 20ms collection budget exhausted",
        ))
    }
}
#[derive(Default)]
pub struct Collector {
    client: Option<Client>,
    previous: BTreeMap<u32, (u64, Counters)>,
    retry: Option<(Instant, String)>,
}
impl Collector {
    pub fn pause(&mut self) {
        self.client = None;
        self.previous.clear();
        self.retry = None;
    }
    pub fn collect(&mut self, root: &Path, targets: &[Process]) -> TaskDelays {
        // This file is only read. Tasks born before delayacct was enabled may lack counters.
        if std::fs::read_to_string(root.join("sys/kernel/task_delayacct"))
            .ok()
            .as_deref()
            .map(str::trim)
            != Some("1")
        {
            self.pause();
            return TaskDelays { status: "unavailable: kernel.task_delayacct is disabled or unreadable; CONFIG_TASK_DELAY_ACCT and CONFIG_TASKSTATS required".into(), ..Default::default() };
        }
        if let Some((when, status)) = &self.retry
            && when.elapsed() < Duration::from_secs(30)
        {
            return TaskDelays {
                status: status.clone(),
                ..Default::default()
            };
        }
        self.retry = None;
        let deadline = Instant::now() + Duration::from_millis(20);
        if self.client.is_none() {
            match Client::new(deadline) {
                Ok(client) => self.client = Some(client),
                Err(e) => return self.failed(e),
            }
        }
        let mut processes = Vec::new();
        let mut current = BTreeMap::new();
        let mut incomplete = false;
        for process in targets.iter().take(20) {
            let path = root.join(process.pid.to_string()).join("stat");
            let identity = || {
                std::fs::read_to_string(&path)
                    .ok()
                    .and_then(|text| start_ticks(&text))
            };
            let Some(start) = identity() else {
                incomplete = true;
                continue;
            };
            let reply = self.client.as_mut().expect("initialized").exchange(
                1,
                2,
                &process.pid.to_ne_bytes(),
                deadline,
            );
            let stats = match reply {
                Ok(bytes) => stats_reply(&bytes, process.pid),
                Err(e) if matches!(e.raw_os_error(), Some(libc::EPERM | libc::EACCES)) => {
                    return self.failed(e);
                }
                Err(e) => {
                    incomplete = true;
                    if e.kind() == io::ErrorKind::TimedOut {
                        break;
                    } else {
                        continue;
                    }
                }
            };
            let Some(stats) = stats else {
                incomplete = true;
                continue;
            };
            if identity() != Some(start) {
                incomplete = true;
                continue;
            }
            let old = self
                .previous
                .get(&process.pid)
                .filter(|(old_start, _)| *old_start == start)
                .map(|(_, stats)| *stats);
            processes.push(ProcessDelay {
                pid: process.pid,
                process_start_ms: Some(process.created_ms),
                name: process.name.clone(),
                cpu_wait_ms: old.and_then(|old| {
                    delay_delta((old.cpu_count, old.cpu_ns), (stats.cpu_count, stats.cpu_ns))
                }),
                io_wait_ms: old.and_then(|old| {
                    delay_delta((old.io_count, old.io_ns), (stats.io_count, stats.io_ns))
                }),
            });
            current.insert(process.pid, (start, stats));
        }
        self.previous = current;
        TaskDelays {
            status: format!(
                "active; selected process groups only; {}",
                if incomplete {
                    "partial or collection budget reached"
                } else {
                    "initial counters may be unavailable for tasks predating delayacct"
                }
            ),
            processes,
        }
    }
    fn failed(&mut self, error: io::Error) -> TaskDelays {
        let status = format!(
            "unavailable: taskstats {error}; kernel netlink permission (typically CAP_NET_ADMIN) required"
        );
        self.client = None;
        self.previous.clear();
        self.retry = Some((Instant::now(), status.clone()));
        TaskDelays {
            status,
            ..Default::default()
        }
    }
}
fn start_ticks(text: &str) -> Option<u64> {
    text.get(text.rfind(')')? + 2..)?
        .split_whitespace()
        .nth(19)?
        .parse()
        .ok()
}

#[cfg(test)]
mod tests {
    use super::*;
    fn attr(kind: u16, data: &[u8]) -> Vec<u8> {
        request(0, 0, 0, kind, data)[20..].to_vec()
    }
    #[test]
    fn decodes_nested_tgid_stats_and_rejects_malformed_or_changed_layout() {
        let mut stats = vec![0u8; 80];
        stats[..2].copy_from_slice(&16u16.to_ne_bytes());
        stats[24..32].copy_from_slice(&7_000_000u64.to_ne_bytes());
        let mut nested = attr(2, &42u32.to_ne_bytes());
        nested.extend(attr(3, &stats));
        let bytes = attr(5, &nested);
        assert_eq!(stats_reply(&bytes, 42).unwrap().cpu_ns, 7_000_000);
        assert!(stats_reply(&bytes, 99).is_none());
        assert!(stats_reply(&bytes[..8], 42).is_none());
        stats[..2].copy_from_slice(&15u16.to_ne_bytes());
        assert!(counters(&stats).is_none());
        assert!(attributes(&[0, 0, 5, 0]).is_empty());
    }
    #[test]
    fn disabled_delayacct_creates_no_socket_or_zero_measurements() {
        let temp = tempfile::tempdir().unwrap();
        let mut collector = Collector::default();
        let result = collector.collect(temp.path(), &[]);
        assert!(result.processes.is_empty());
        assert!(result.status.contains("kernel.task_delayacct"));
        assert!(collector.client.is_none());
    }
    #[test]
    fn counter_deltas_require_known_accounting_and_reject_resets() {
        assert_eq!(delay_delta((2, 1_000_000), (4, 3_500_000)), Some(2.5));
        assert_eq!(delay_delta((2, 1_000_000), (2, 1_000_000)), Some(0.0));
        assert!(delay_delta((2, 1_000_000), (1, 2_000_000)).is_none());
        assert!(delay_delta((2, 2_000_000), (3, 1_000_000)).is_none());
        assert!(delay_delta((0, 0), (0, 0)).is_none());
    }
}
