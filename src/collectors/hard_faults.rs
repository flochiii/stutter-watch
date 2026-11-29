//! Documented kernel HardFault (opcode 32) attribution via the payload's TThreadId.
//! https://learn.microsoft.com/windows/win32/etw/pagefault-hardfault
//! https://learn.microsoft.com/windows/win32/etw/thread-v2-typegroup1
use super::etw_frames::{property, property_u64};
use crate::model::{HardFaults, ProcessHardFaults};
use std::collections::HashMap;
use windows::{Win32::System::Diagnostics::Etw::*, core::GUID};

const PAGE_FAULT: GUID = GUID::from_u128(0x3d6fa8d3_fe05_11d0_9dda_00c04fd7ba7c);
const THREAD: GUID = GUID::from_u128(0x3d6fa8d1_fe05_11d0_9dda_00c04fd7ba7c);
const PROCESS: GUID = GUID::from_u128(0x3d6fa8d0_fe05_11d0_9dda_00c04fd7ba7c);
const MAX_PROCESSES: usize = 65_536;
const MAX_THREADS: usize = 131_072;
const MAX_ROWS: usize = 4096;

struct ProcessLife {
    generation: i64,
    start_ms: Option<u64>,
    name: String,
}
struct ThreadLife {
    pid: u32,
    generation: i64,
    began: i64,
}
#[derive(Default)]
pub struct State {
    processes: HashMap<u32, ProcessLife>,
    threads: HashMap<u32, ThreadLife>,
    rows: HashMap<(u32, i64), ProcessHardFaults>,
    unmapped: u64,
    discarded: u64,
    last_lost: u64,
}
impl State {
    fn process_start(&mut self, pid: u32, time: i64, start_ms: Option<u64>, name: String) {
        if self
            .processes
            .get(&pid)
            .is_some_and(|p| p.generation > time)
        {
            return;
        }
        self.threads.retain(|_, thread| thread.pid != pid);
        if self.processes.len() >= MAX_PROCESSES && !self.processes.contains_key(&pid) {
            self.discarded += 1;
            return;
        }
        self.processes.insert(
            pid,
            ProcessLife {
                generation: time,
                start_ms,
                name,
            },
        );
    }
    fn thread_start(&mut self, pid: u32, tid: u32, began: i64) {
        if self.threads.get(&tid).is_some_and(|t| t.began > began) {
            return;
        }
        self.threads.remove(&tid);
        let Some(process) = self.processes.get(&pid) else {
            return;
        };
        if self.threads.len() >= MAX_THREADS {
            self.discarded += 1;
            return;
        }
        self.threads.insert(
            tid,
            ThreadLife {
                pid,
                generation: process.generation,
                began,
            },
        );
    }
    fn fault(&mut self, tid: u32, initial: i64, end: i64, bytes: u64, freq: i64) {
        let Some(thread) = self.threads.get(&tid) else {
            self.unmapped += 1;
            return;
        };
        let Some(process) = self.processes.get(&thread.pid).filter(|p| {
            p.generation == thread.generation && initial >= thread.began && end >= initial
        }) else {
            self.unmapped += 1;
            return;
        };
        let key = (thread.pid, process.generation);
        if self.rows.len() >= MAX_ROWS && !self.rows.contains_key(&key) {
            self.discarded += 1;
            return;
        }
        let row = self.rows.entry(key).or_insert_with(|| ProcessHardFaults {
            pid: thread.pid,
            process_start_ms: process.start_ms,
            name: process.name.clone(),
            ..Default::default()
        });
        row.count = row.count.saturating_add(1);
        row.read_bytes = row.read_bytes.saturating_add(bytes);
        row.total_io_ms += (end - initial) as f64 * 1000.0 / freq.max(1) as f64;
    }
    pub fn event(&mut self, event: &EVENT_RECORD, freq: i64, qpc_origin: i64, utc_origin: u64) {
        let h = &event.EventHeader;
        let opcode = h.EventDescriptor.Opcode;
        if h.ProviderId == PROCESS && matches!(opcode, 1..=4) {
            let Some(pid) = property_u64(event, "ProcessId").and_then(|p| u32::try_from(p).ok())
            else {
                return;
            };
            if matches!(opcode, 2 | 4) {
                if self
                    .processes
                    .get(&pid)
                    .is_some_and(|p| h.TimeStamp >= p.generation)
                {
                    self.processes.remove(&pid);
                    self.threads.retain(|_, t| t.pid != pid);
                }
            } else {
                let name = property(event, "ImageFileName")
                    .map(|b| {
                        String::from_utf8_lossy(&b)
                            .trim_end_matches('\0')
                            .rsplit('\\')
                            .next()
                            .unwrap_or("")
                            .chars()
                            .take(260)
                            .collect()
                    })
                    .unwrap_or_default();
                let start = (opcode == 1).then(|| {
                    utc_origin.saturating_add(
                        ((h.TimeStamp - qpc_origin).max(0) as f64 * 1000.0 / freq.max(1) as f64)
                            as u64,
                    )
                });
                self.process_start(pid, h.TimeStamp, start, name);
            }
        } else if h.ProviderId == THREAD && matches!(opcode, 1..=4) {
            // The event header can be the creating thread: only payload identities are valid.
            let Some(tid) = property_u64(event, "TThreadId").and_then(|p| u32::try_from(p).ok())
            else {
                return;
            };
            if matches!(opcode, 2 | 4) {
                if self
                    .threads
                    .get(&tid)
                    .is_some_and(|t| h.TimeStamp >= t.began)
                {
                    self.threads.remove(&tid);
                }
            } else if let Some(pid) =
                property_u64(event, "ProcessId").and_then(|p| u32::try_from(p).ok())
            {
                self.thread_start(pid, tid, if opcode == 3 { i64::MIN } else { h.TimeStamp });
            }
        } else if h.ProviderId == PAGE_FAULT && opcode == 32 {
            // Never count transition/demand-zero/COW faults or use the emitting header PID.
            if let Some((tid, initial, bytes)) = decode_fault(event) {
                self.fault(tid, initial, h.TimeStamp, bytes, freq);
            } else {
                self.unmapped += 1;
            }
        }
    }
    pub fn drain(&mut self, status: &str, lost: u64) -> HardFaults {
        let newly_lost = lost.saturating_sub(self.last_lost);
        if lost != self.last_lost {
            // Lost lifecycle events can invalidate any retained TID/PID relationship.
            self.threads.clear();
            self.processes.clear();
            self.last_lost = lost;
            self.unmapped = self
                .unmapped
                .saturating_add(self.rows.values().map(|row| row.count).sum::<u64>());
            self.rows.clear();
        }
        let mut processes: Vec<_> = self.rows.drain().map(|(_, row)| row).collect();
        processes.sort_unstable_by_key(|row| std::cmp::Reverse(row.count));
        let unmapped = std::mem::take(&mut self.unmapped);
        let discarded = std::mem::take(&mut self.discarded);
        HardFaults {
            status: if lost > 0 || unmapped > 0 || discarded > 0 {
                format!("{status}; partial (unmapped events or bounded/lost trace data)")
            } else {
                status.into()
            },
            lost_events: newly_lost.saturating_add(discarded),
            unmapped_events: unmapped,
            processes,
        }
    }
}
fn decode_fault(event: &EVENT_RECORD) -> Option<(u32, i64, u64)> {
    if event.EventHeader.EventDescriptor.Version == 2 && !event.UserData.is_null() {
        let bytes = unsafe {
            std::slice::from_raw_parts(event.UserData.cast::<u8>(), event.UserDataLength as usize)
        };
        let pointer = if event.EventHeader.Flags & EVENT_HEADER_FLAG_32_BIT_HEADER as u16 != 0 {
            4
        } else {
            8
        };
        let offset = 16 + pointer * 2;
        Some((
            u32::from_le_bytes(bytes.get(offset..offset + 4)?.try_into().ok()?),
            i64::from_le_bytes(bytes.get(..8)?.try_into().ok()?),
            u32::from_le_bytes(bytes.get(offset + 4..offset + 8)?.try_into().ok()?) as u64,
        ))
    } else {
        Some((
            u32::try_from(property_u64(event, "TThreadId")?).ok()?,
            i64::try_from(property_u64(event, "InitialTime")?).ok()?,
            property_u64(event, "ByteCount")?,
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn attributes_only_mapped_thread_lifetimes_and_handles_reuse() {
        let mut state = State::default();
        state.process_start(5, 10, Some(1000), "old".into());
        state.thread_start(5, 77, 10);
        state.fault(77, 20, 25, 4096, 1000);
        state.fault(999, 20, 25, 4096, 1000);
        state.process_start(5, 40, Some(2000), "new".into());
        state.thread_start(5, 77, 40);
        state.fault(77, 20, 45, 4096, 1000); // late old-TID completion
        state.fault(77, 42, 46, 8192, 1000);
        let result = state.drain("active", 0);
        assert_eq!(result.unmapped_events, 2);
        assert_eq!(result.processes.len(), 2);
        assert_eq!(result.processes.iter().map(|p| p.count).sum::<u64>(), 2);
        assert!(state.drain("active", 0).processes.is_empty());
        state.drain("active", 1);
        assert!(state.threads.is_empty());
    }
    #[test]
    fn fault_schema_uses_payload_tid_and_rejects_short_records() {
        let mut bytes = vec![0u8; 40];
        bytes[..8].copy_from_slice(&100i64.to_le_bytes());
        bytes[32..36].copy_from_slice(&55u32.to_le_bytes());
        bytes[36..40].copy_from_slice(&4096u32.to_le_bytes());
        let mut event = EVENT_RECORD {
            UserData: bytes.as_mut_ptr().cast(),
            UserDataLength: 40,
            ..Default::default()
        };
        event.EventHeader.ThreadId = 999;
        event.EventHeader.EventDescriptor.Version = 2;
        assert_eq!(decode_fault(&event), Some((55, 100, 4096)));
        let mut state = State::default();
        state.process_start(42, 10, Some(1), "fixture".into());
        state.thread_start(42, 55, 10);
        event.EventHeader.ProviderId = PAGE_FAULT;
        event.EventHeader.ProcessId = 999;
        event.EventHeader.TimeStamp = 110;
        event.EventHeader.EventDescriptor.Opcode = 14;
        state.event(&event, 1000, 0, 0);
        assert!(state.rows.is_empty());
        event.EventHeader.EventDescriptor.Opcode = 32;
        state.event(&event, 1000, 0, 0);
        let out = state.drain("active", 0);
        assert_eq!(out.processes.len(), 1);
        assert_eq!(out.processes[0].pid, 42);
        assert_eq!(out.processes[0].total_io_ms, 10.0);
        assert_eq!(out.processes[0].read_bytes, 4096);
        event.UserDataLength = 20;
        assert!(decode_fault(&event).is_none());
    }
}
