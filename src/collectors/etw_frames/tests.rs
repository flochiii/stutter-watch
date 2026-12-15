use super::decode::{callback, dxgi_result, dxgi_start};
use super::*;
use crate::collectors::dpc::KernelData;
use crate::config::Config;
use crate::model::{FrameCompleteness, FrameKind, FrameTimeBasis};
use std::collections::VecDeque;
use std::sync::atomic::AtomicU32;
use std::sync::{Arc, Mutex};
use windows::Win32::System::Diagnostics::Etw::{EVENT_HEADER_FLAG_32_BIT_HEADER, EVENT_RECORD};

#[test]
fn lows_use_mean_of_slowest_frames() {
    assert_eq!(tail_fps(&[], 0.01), None);
    assert_eq!(tail_fps(&[100.0, 50.0, 10.0], 0.5), Some(1000.0 / 75.0));
}

#[test]
fn dxgi_callback_measures_cadence_and_ignores_present_test() {
    let frames = Arc::new(Mutex::new(FrameState::default()));
    frames.lock().unwrap().targets.insert(123);
    let mut context = Context {
        frames: Arc::clone(&frames),
        kernel: Arc::new(Mutex::new(KernelData::default())),
        lost: Arc::new(AtomicU32::new(0)),
        freq: 1000,
        qpc_origin: 0,
        utc_origin: 0,
        driver_threshold: 2.0,
        driver_events: true,
        process_events: true,
        hard_faults: None,
        live_hud_frames: Arc::new(Mutex::new(VecDeque::new())),
    };
    let mut start = Vec::new();
    start.extend_from_slice(&1234u64.to_le_bytes());
    start.extend_from_slice(&0u32.to_le_bytes());
    start.extend_from_slice(&1u32.to_le_bytes());
    let mut stop = 0u32.to_le_bytes();
    let mut event = EVENT_RECORD {
        UserContext: (&mut context as *mut Context).cast(),
        ..Default::default()
    };
    event.EventHeader.ProviderId = DXGI;
    event.EventHeader.ProcessId = 123;
    event.EventHeader.ThreadId = 7;
    for timestamp in [100, 116, 232] {
        event.EventHeader.TimeStamp = timestamp;
        event.EventHeader.EventDescriptor.Id = 42;
        event.UserData = start.as_mut_ptr().cast();
        event.UserDataLength = start.len() as u16;
        unsafe {
            callback(&mut event);
        }
        event.EventHeader.EventDescriptor.Id = 43;
        event.UserData = stop.as_mut_ptr().cast();
        event.UserDataLength = 4;
        unsafe {
            callback(&mut event);
        }
    }
    let state = frames.lock().unwrap();
    let chain = &state.chains[&(123, 1234)];
    assert_eq!(chain.maximum, Some(116.0));
    assert_eq!(chain.times.len(), 2);
    assert_eq!(state.observations.len(), 5);
    assert_eq!(
        state
            .observations
            .iter()
            .filter(|o| o.kind == FrameKind::PresentInterval)
            .map(|o| o.duration_ms)
            .collect::<Vec<_>>(),
        vec![16.0, 116.0]
    );
    assert!(
        state
            .observations
            .iter()
            .all(|o| o.time_basis == FrameTimeBasis::UnixEpoch && o.process_id == Some(123))
    );
    drop(state);
    start[8..12].copy_from_slice(&1u32.to_le_bytes());
    event.EventHeader.EventDescriptor.Id = 42;
    event.UserData = start.as_mut_ptr().cast();
    event.UserDataLength = start.len() as u16;
    unsafe {
        callback(&mut event);
    }
    assert!(frames.lock().unwrap().starts.is_empty());
}

#[test]
fn raw_observations_are_unique_bounded_and_drain_once() {
    let mut config = Config::default();
    config.collection.set_flags([false; 14]);
    let mut collector = Collector::new(&config);
    let context = Context {
        frames: Arc::clone(&collector.frames),
        kernel: Arc::clone(&collector.kernel),
        lost: Arc::clone(&collector.lost),
        freq: 1000,
        qpc_origin: 100,
        utc_origin: 1_000_000,
        driver_threshold: 2.0,
        driver_events: false,
        process_events: false,
        hard_faults: None,
        live_hud_frames: Arc::new(Mutex::new(VecDeque::new())),
    };
    let mut state = collector.frames.lock().unwrap();
    for time in 0..16_400 {
        observe(
            &mut state,
            &context,
            time,
            123,
            7,
            FrameKind::PresentInterval,
            "fixture",
            16.0,
        );
        observe(
            &mut state,
            &context,
            time,
            123,
            7,
            FrameKind::PresentInterval,
            "fixture",
            16.0,
        );
    }
    assert_eq!(state.observations.len(), 16_384);
    assert_eq!(state.observation_drops, 16);
    drop(state);
    let first = collector.collect(123, &[]);
    assert_eq!(first.observations.len(), 16_384);
    assert_eq!(first.observations.last().unwrap().timestamp_ms, 1_016_299.0);
    assert!(
        first
            .observations
            .iter()
            .all(|o| o.completeness == FrameCompleteness::Partial)
    );
    assert_eq!(
        first
            .observations
            .iter()
            .map(|o| o.lost_events)
            .sum::<u64>(),
        16
    );
    assert!(collector.collect(123, &[]).observations.is_empty());
    collector.pause();
    assert!(collector.frames.lock().unwrap().seen.is_empty());
}

#[test]
fn dxgi_decoder_supports_32bit_and_rejects_short_payloads() {
    let mut bytes = [0u8; 12];
    bytes[..4].copy_from_slice(&0x1234u32.to_le_bytes());
    bytes[4..8].copy_from_slice(&7u32.to_le_bytes());
    let mut event = EVENT_RECORD {
        UserData: bytes.as_mut_ptr().cast(),
        UserDataLength: 12,
        ..Default::default()
    };
    event.EventHeader.Flags = EVENT_HEADER_FLAG_32_BIT_HEADER as u16;
    assert_eq!(dxgi_start(&event), Some((0x1234, 7)));
    event.UserDataLength = 3;
    assert_eq!(dxgi_start(&event), None);
    assert_eq!(dxgi_result(&event), None);
}
