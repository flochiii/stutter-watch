use super::{Context, DWM, DXGI, DXGK, Start, WIN32K, observe};
use crate::{
    collectors::{dpc, pdh::wide},
    model::FrameKind,
};
use std::sync::atomic::Ordering;
use windows::Win32::System::Diagnostics::Etw::*;

pub(super) unsafe extern "system" fn buffer_callback(log: *mut EVENT_TRACE_LOGFILEW) -> u32 {
    // SAFETY: ETW supplies the live log and Context originally registered by Session.
    unsafe {
        if let Some(log) = log.as_ref()
            && let Some(context) = log.Context.cast::<Context>().as_ref()
        {
            context.lost.fetch_max(log.EventsLost, Ordering::Relaxed);
        }
    }
    1
}
pub(super) unsafe extern "system" fn callback(record: *mut EVENT_RECORD) {
    // Never panic across an FFI callback; poisoned state is recovered and payloads bounded.
    let Some(event) = (unsafe { record.as_ref() }) else {
        return;
    };
    let Some(context) = (unsafe { event.UserContext.cast::<Context>().as_ref() }) else {
        return;
    };
    let h = &event.EventHeader;
    let time = h.TimeStamp;
    let id = h.EventDescriptor.Id;
    if h.ProviderId != DXGI && h.ProviderId != DWM && h.ProviderId != DXGK && h.ProviderId != WIN32K
    {
        // Providers are enabled independently; do not decode unselected event groups.
        if let Some(state) = &context.hard_faults {
            state.lock().unwrap_or_else(|p| p.into_inner()).event(
                event,
                context.freq,
                context.qpc_origin,
                context.utc_origin,
            );
        }
        if !context.driver_events && !context.process_events {
            return;
        }
        dpc::handle_event(
            event,
            &context.kernel,
            context.freq,
            context.qpc_origin,
            context.utc_origin,
            context.driver_threshold,
        );
        return;
    }
    let mut state = context.frames.lock().unwrap_or_else(|p| p.into_inner());
    if h.ProviderId == DWM {
        if h.EventDescriptor.Task == 13 && h.EventDescriptor.Opcode == 1 {
            if state.dwm_last > 0 {
                let gap = (time - state.dwm_last) as f64 * 1000.0 / context.freq as f64;
                if gap > 0.0 {
                    state.dwm_gap = Some(state.dwm_gap.unwrap_or(0.0).max(gap));
                }
            }
            state.dwm_last = time;
            state.dwm_start.insert(h.ThreadId, time);
        } else if h.EventDescriptor.Task == 13
            && h.EventDescriptor.Opcode == 2
            && let Some(start) = state.dwm_start.remove(&h.ThreadId)
        {
            let ms = (time - start) as f64 * 1000.0 / context.freq as f64;
            if ms >= 0.0 {
                state.dwm_work = Some(state.dwm_work.unwrap_or(0.0).max(ms));
                observe(
                    &mut state,
                    context,
                    time,
                    h.ProcessId,
                    h.ThreadId as u64,
                    FrameKind::WorkDuration,
                    "etw_dwm_work",
                    ms,
                );
            }
        }
        return;
    }
    if h.ProviderId == DXGI && state.targets.contains(&h.ProcessId) {
        if matches!(id, 42 | 55) {
            let Some((chain, flags)) = dxgi_start(event) else {
                return;
            };
            if flags & 1 != 0 {
                return;
            }
            {
                if state.starts.len() > 256 {
                    state.starts.clear();
                }
                state.starts.insert(
                    h.ThreadId,
                    Start {
                        time,
                        chain,
                        pid: h.ProcessId,
                    },
                );
            }
        } else if matches!(id, 43 | 56)
            && let Some(start) = state.starts.remove(&h.ThreadId)
        {
            let Some(result) = dxgi_result(event) else {
                return;
            };
            if (result as i32) < 0 || result == 0x087a0001 {
                return;
            }
            let work = (time - start.time) as f64 * 1000.0 / context.freq as f64;
            if (0.0..60_000.0).contains(&work) {
                state.present_work = Some(state.present_work.unwrap_or(0.0).max(work));
                observe(
                    &mut state,
                    context,
                    time,
                    start.pid,
                    start.chain,
                    FrameKind::WorkDuration,
                    "etw_dxgi_present_work",
                    work,
                );
            }
            if state.chains.len() >= 8 && !state.chains.contains_key(&(start.pid, start.chain)) {
                state.chains.clear();
            }
            if state.dxgi_last.len() >= 256 && !state.dxgi_last.contains_key(&start.pid) {
                state.dxgi_last.clear();
            }
            state.dxgi_last.insert(start.pid, time);
            let last = state
                .chains
                .get(&(start.pid, start.chain))
                .map(|c| c.last)
                .unwrap_or(0);
            if last > 0 {
                let ms = (start.time - last) as f64 * 1000.0 / context.freq as f64;
                if ms > 0.0 {
                    observe(
                        &mut state,
                        context,
                        start.time,
                        start.pid,
                        start.chain,
                        FrameKind::PresentInterval,
                        "etw_dxgi_present",
                        ms,
                    );
                    let chain = state.chains.entry((start.pid, start.chain)).or_default();
                    chain.times.push_back((time, ms));
                    chain.maximum = Some(chain.maximum.unwrap_or(0.0).max(ms));
                }
                let chain = state.chains.entry((start.pid, start.chain)).or_default();
                while chain.times.len() > 4096 {
                    chain.times.pop_front();
                }
            }
            let chain = state.chains.entry((start.pid, start.chain)).or_default();
            chain.source = "DXGI";
            chain.last = start.time;
        }
    } else if h.ProviderId == DXGK && id == 184 && state.targets.contains(&h.ProcessId) {
        // Kernel-present fallback also sees non-DXGI APIs (e.g. Vulkan/OpenGL).
        // This still measures submission cadence, not confirmed scan-out.
        if let Some(window) = property_u64(event, "hWindow") {
            let key = (h.ProcessId, window);
            if state
                .dxgi_last
                .get(&h.ProcessId)
                .is_some_and(|last| time - *last < context.freq * 2)
            {
                if let Some(chain) = state.chains.get_mut(&key)
                    && chain.source != "DXGI"
                {
                    chain.last = 0;
                }
                return;
            }
            if state
                .chains
                .get(&key)
                .is_some_and(|chain| chain.source == "DXGI")
            {
                return;
            }
            if state.chains.len() >= 8 && !state.chains.contains_key(&key) {
                return;
            }
            let last = state.chains.get(&key).map(|c| c.last).unwrap_or(0);
            if last > 0 {
                let ms = (time - last) as f64 * 1000.0 / context.freq as f64;
                if ms > 0.0 {
                    observe(
                        &mut state,
                        context,
                        time,
                        h.ProcessId,
                        window,
                        FrameKind::PresentInterval,
                        "etw_dxgkrnl_present",
                        ms,
                    );
                }
            }
            let chain = state.chains.entry(key).or_default();
            chain.source = "DxgKrnl";
            if chain.last > 0 {
                let ms = (time - chain.last) as f64 * 1000.0 / context.freq as f64;
                if ms > 0.0 {
                    chain.times.push_back((time, ms));
                    chain.maximum = Some(chain.maximum.unwrap_or(0.0).max(ms));
                }
            }
            chain.last = time;
            while chain.times.len() > 4096 {
                chain.times.pop_front();
            }
        }
    } else if h.ProviderId == WIN32K && id == 201 && state.targets.contains(&h.ProcessId) {
        if let Some(key) = token_key(event) {
            if state.tokens.len() >= 4096 {
                state.tokens.clear();
            }
            state.tokens.insert(key, false);
            state.token_seen = true;
        }
    } else if h.ProviderId == WIN32K
        && id == 301
        && let Some(key) = token_key(event)
        && state.tokens.contains_key(&key)
    {
        match property_u64(event, "NewState") {
            Some(6) => {
                if state.tokens.remove(&key) == Some(false) {
                    state.dropped += 1;
                }
            }
            Some(3) => {
                state.tokens.insert(key, true);
            }
            Some(5) => {
                state.tokens.remove(&key);
            }
            _ => {}
        }
    }
}

fn token_key(event: &EVENT_RECORD) -> Option<(u64, u64, u64)> {
    Some((
        property_u64(event, "CompositionSurfaceLuid")?,
        property_u64(event, "PresentCount")?,
        property_u64(event, "BindId")?,
    ))
}

fn payload(event: &EVENT_RECORD) -> Option<&[u8]> {
    if event.UserData.is_null() {
        return None;
    }
    // ETW guarantees this borrowed payload is live for the duration of its callback.
    Some(unsafe {
        std::slice::from_raw_parts(event.UserData.cast(), event.UserDataLength as usize)
    })
}

pub(super) fn dxgi_start(event: &EVENT_RECORD) -> Option<(u64, u64)> {
    // Version 0 schemas were checked against the installed DXGI manifest.
    // Decode the hot path directly; unknown versions use TDH's schema decoder.
    if event.EventHeader.EventDescriptor.Version == 0 {
        let bytes = payload(event)?;
        let pointer = if event.EventHeader.Flags & EVENT_HEADER_FLAG_32_BIT_HEADER as u16 != 0 {
            4
        } else {
            8
        };
        if bytes.len() < pointer + 8 {
            return None;
        }
        let chain = if pointer == 4 {
            u32::from_le_bytes(bytes[..4].try_into().ok()?) as u64
        } else {
            u64::from_le_bytes(bytes[..8].try_into().ok()?)
        };
        let flags = u32::from_le_bytes(bytes[pointer..pointer + 4].try_into().ok()?) as u64;
        Some((chain, flags))
    } else {
        Some((
            property_u64(event, "pIDXGISwapChain")?,
            property_u64(event, "Flags")?,
        ))
    }
}
pub(super) fn dxgi_result(event: &EVENT_RECORD) -> Option<u32> {
    if event.EventHeader.EventDescriptor.Version == 0 {
        Some(u32::from_le_bytes(
            payload(event)?.get(..4)?.try_into().ok()?,
        ))
    } else {
        property_u64(event, "Result").map(|r| r as u32)
    }
}

pub fn property(event: &EVENT_RECORD, name: &str) -> Option<Vec<u8>> {
    let name = wide(name);
    let descriptor = PROPERTY_DATA_DESCRIPTOR {
        PropertyName: name.as_ptr() as u64,
        ArrayIndex: u32::MAX,
        ..Default::default()
    };
    let mut length = 0;
    unsafe {
        if TdhGetPropertySize(event, None, &[descriptor], &mut length) != 0 || length > 64 * 1024 {
            return None;
        }
    }
    let mut bytes = vec![0u8; length as usize];
    (unsafe { TdhGetProperty(event, None, &[descriptor], &mut bytes) } == 0).then_some(bytes)
}
pub fn property_u64(event: &EVENT_RECORD, name: &str) -> Option<u64> {
    let bytes = property(event, name)?;
    match bytes.len() {
        1 => Some(bytes[0] as u64),
        2 => Some(u16::from_le_bytes(bytes.try_into().ok()?) as u64),
        4 => Some(u32::from_le_bytes(bytes.try_into().ok()?) as u64),
        8 => Some(u64::from_le_bytes(bytes.try_into().ok()?)),
        _ => None,
    }
}
