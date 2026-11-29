use crate::model::RecorderResources;
use std::{mem::size_of, time::Instant};
use windows::Win32::{
    Foundation::FILETIME,
    System::{
        ProcessStatus::{GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS},
        Threading::{GetCurrentProcess, GetProcessTimes},
    },
};

#[derive(Default)]
pub struct Collector {
    previous: Option<(u64, Instant)>,
}
impl Collector {
    pub fn collect(&mut self) -> RecorderResources {
        let now = Instant::now();
        let mut created = FILETIME::default();
        let mut exited = FILETIME::default();
        let mut kernel = FILETIME::default();
        let mut user = FILETIME::default();
        let mut out = RecorderResources::default();
        let time = |v: FILETIME| ((v.dwHighDateTime as u64) << 32) | v.dwLowDateTime as u64;
        unsafe {
            let process = GetCurrentProcess();
            if GetProcessTimes(process, &mut created, &mut exited, &mut kernel, &mut user).is_ok() {
                let ticks = time(kernel).saturating_add(time(user));
                out.cpu_pct = self.previous.and_then(|(old, last)| {
                    let elapsed = now.duration_since(last).as_secs_f64();
                    ticks
                        .checked_sub(old)
                        .filter(|_| elapsed > 0.0)
                        .map(|delta| {
                            delta as f64
                                / 100_000.0
                                / elapsed
                                / std::thread::available_parallelism()
                                    .map(usize::from)
                                    .unwrap_or(1) as f64
                        })
                });
                self.previous = Some((ticks, now));
            }
            let mut memory = PROCESS_MEMORY_COUNTERS {
                cb: size_of::<PROCESS_MEMORY_COUNTERS>() as u32,
                ..Default::default()
            };
            if GetProcessMemoryInfo(
                process,
                &mut memory,
                size_of::<PROCESS_MEMORY_COUNTERS>() as u32,
            )
            .is_ok()
            {
                out.working_set_bytes = Some(memory.WorkingSetSize as u64);
            }
        }
        out
    }
}
