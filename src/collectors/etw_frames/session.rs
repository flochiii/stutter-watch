use super::{
    Context, DWM, DXGI, DXGK, WIN32K,
    decode::{buffer_callback, callback},
};
use crate::collectors::pdh::wide;
use anyhow::{Result, bail};
use std::{
    mem::size_of,
    sync::{
        Arc,
        atomic::{AtomicU32, Ordering},
    },
    thread::{self, JoinHandle},
};
use windows::{
    Win32::{
        Foundation::*,
        System::{Diagnostics::Etw::*, Threading::*},
    },
    core::{GUID, PCWSTR, PWSTR},
};

pub(super) struct Session {
    pub(super) control: CONTROLTRACE_HANDLE,
    consumer: PROCESSTRACE_HANDLE,
    properties: Vec<u64>,
    thread: Option<JoinHandle<()>>,
    _context: Box<Context>,
    pub(super) kernel: bool,
    pub(super) result: Arc<AtomicU32>,
    pub(super) warnings: Vec<String>,
}
impl Session {
    pub(super) fn start(name: &str, kernel: bool, context: Box<Context>) -> Result<Self> {
        let name_w = wide(name);
        let name_offset = size_of::<EVENT_TRACE_PROPERTIES>();
        let mut properties = vec![0u64; (name_offset + name_w.len() * 2).div_ceil(8)];
        let ptr = properties.as_mut_ptr().cast::<EVENT_TRACE_PROPERTIES>();
        // SAFETY: aligned buffer includes EVENT_TRACE_PROPERTIES followed by its UTF-16 name.
        unsafe {
            (*ptr).Wnode.BufferSize = (properties.len() * 8) as u32;
            (*ptr).Wnode.Flags = WNODE_FLAG_TRACED_GUID;
            (*ptr).Wnode.ClientContext = 1; // QPC clock for all timestamps including DPC InitialTime.
            (*ptr).Wnode.Guid = GUID::from_u128(
                0x97de5c74_1686_4340_af58_3524e6583000 | (crate::model::now_ms() as u128 & 0xfff),
            );
            (*ptr).BufferSize = 64;
            (*ptr).MinimumBuffers = 2;
            (*ptr).MaximumBuffers = 16;
            (*ptr).FlushTimer = 1;
            (*ptr).LogFileMode = EVENT_TRACE_REAL_TIME_MODE
                | if kernel {
                    EVENT_TRACE_SYSTEM_LOGGER_MODE
                } else {
                    EVENT_TRACE_NO_PER_PROCESSOR_BUFFERING
                };
            if kernel {
                (*ptr).EnableFlags = if context.driver_events {
                    EVENT_TRACE_FLAG_DPC | EVENT_TRACE_FLAG_INTERRUPT | EVENT_TRACE_FLAG_IMAGE_LOAD
                } else {
                    EVENT_TRACE_FLAG(0)
                } | if context.process_events || context.hard_faults.is_some()
                {
                    EVENT_TRACE_FLAG_PROCESS
                } else {
                    EVENT_TRACE_FLAG(0)
                } | if context.hard_faults.is_some() {
                    EVENT_TRACE_FLAG_THREAD | EVENT_TRACE_FLAG_MEMORY_HARD_FAULTS
                } else {
                    EVENT_TRACE_FLAG(0)
                };
            }
            (*ptr).LoggerNameOffset = name_offset as u32;
            std::ptr::copy_nonoverlapping(
                name_w.as_ptr(),
                properties
                    .as_mut_ptr()
                    .cast::<u8>()
                    .add(name_offset)
                    .cast::<u16>(),
                name_w.len(),
            );
        }
        let mut control = CONTROLTRACE_HANDLE::default();
        let status = unsafe { StartTraceW(&mut control, PCWSTR(name_w.as_ptr()), ptr) };
        if status != ERROR_SUCCESS {
            bail!(
                "ETW {name}: {status:?} (administrator or Performance Log Users may be required)"
            );
        }
        let mut session = Self {
            control,
            consumer: PROCESSTRACE_HANDLE::default(),
            properties,
            thread: None,
            _context: context,
            kernel,
            result: Arc::new(AtomicU32::new(u32::MAX)),
            warnings: Vec::new(),
        };
        if !kernel {
            let mut enabled = 0;
            for (guid, keywords, ids) in [
                (DXGI, 0x8000000000000002, &[42, 43, 55, 56][..]),
                (DWM, 0x8000000000000080, &[15, 16][..]),
                (DXGK, 0x4000000008000001, &[184][..]),
                (WIN32K, 0x8000000400001000, &[201, 301][..]),
            ] {
                match session.enable(&guid, keywords, ids) {
                    Ok(()) => enabled += 1,
                    Err(e) => session.warnings.push(format!("{e:#}")),
                }
            }
            if enabled == 0 {
                bail!(
                    "No frame providers enabled: {}",
                    session.warnings.join("; ")
                );
            }
        }
        let mut logfile = EVENT_TRACE_LOGFILEW {
            LoggerName: PWSTR(name_w.as_ptr() as *mut _),
            Context: (&mut *session._context as *mut Context).cast(),
            ..Default::default()
        };
        logfile.Anonymous1.ProcessTraceMode = PROCESS_TRACE_MODE_REAL_TIME
            | PROCESS_TRACE_MODE_EVENT_RECORD
            | PROCESS_TRACE_MODE_RAW_TIMESTAMP;
        logfile.Anonymous2.EventRecordCallback = Some(callback);
        logfile.BufferCallback = Some(buffer_callback);
        session.consumer = unsafe { OpenTraceW(&mut logfile) };
        if session.consumer.Value == u64::MAX {
            bail!("OpenTraceW: {}", windows::core::Error::from_thread());
        }
        let handle = session.consumer;
        let result = Arc::clone(&session.result);
        session.thread = Some(
            thread::Builder::new()
                .name(if kernel { "etw-kernel" } else { "etw-frames" }.into())
                .stack_size(256 * 1024)
                .spawn(move || {
                    // SAFETY: Session owns the handle/context and joins before freeing either.
                    unsafe {
                        let _ = SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_BELOW_NORMAL);
                        let status = ProcessTrace(&[handle], None, None);
                        result.store(status.0, Ordering::Relaxed);
                    }
                })?,
        );
        Ok(session)
    }
    fn enable(&mut self, provider: &GUID, keywords: u64, ids: &[u16]) -> Result<()> {
        // EVENT_FILTER_EVENT_ID's variable-sized EventId array starts after its 4-byte header.
        let mut filter = vec![0u64; (4 + ids.len() * 2).div_ceil(8)];
        let ptr = filter.as_mut_ptr().cast::<u8>();
        unsafe {
            ptr.write(1);
            ptr.add(2).cast::<u16>().write(ids.len() as u16);
            std::ptr::copy_nonoverlapping(ids.as_ptr(), ptr.add(4).cast::<u16>(), ids.len());
        }
        let mut descriptor = EVENT_FILTER_DESCRIPTOR {
            Ptr: ptr as u64,
            Size: (4 + ids.len() * 2) as u32,
            Type: EVENT_FILTER_TYPE_EVENT_ID,
        };
        let params = ENABLE_TRACE_PARAMETERS {
            Version: 2,
            EnableFilterDesc: &mut descriptor,
            FilterDescCount: 1,
            ..Default::default()
        };
        let status = unsafe {
            EnableTraceEx2(
                self.control,
                provider,
                EVENT_CONTROL_CODE_ENABLE_PROVIDER.0,
                5,
                keywords,
                0,
                0,
                Some(&params),
            )
        };
        if status != ERROR_SUCCESS {
            bail!("EnableTraceEx2 {provider:?}: {status:?}");
        }
        Ok(())
    }
}
impl Drop for Session {
    fn drop(&mut self) {
        unsafe {
            let _ = ControlTraceW(
                self.control,
                PCWSTR::null(),
                self.properties.as_mut_ptr().cast(),
                EVENT_TRACE_CONTROL_STOP,
            );
            if self.consumer.Value != 0 && self.consumer.Value != u64::MAX {
                let _ = CloseTrace(self.consumer);
            }
        }
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

/// Flushes an active real-time ETW trace session so events arrive without waiting for FlushTimer.
pub fn flush_etw_session(control_value: u64) {
    if control_value == 0 {
        return;
    }
    let mut props = vec![0u64; (size_of::<EVENT_TRACE_PROPERTIES>() + 256).div_ceil(8)];
    let ptr = props.as_mut_ptr().cast::<EVENT_TRACE_PROPERTIES>();
    unsafe {
        (*ptr).Wnode.BufferSize = (props.len() * 8) as u32;
        let _ = ControlTraceW(
            CONTROLTRACE_HANDLE {
                Value: control_value,
            },
            PCWSTR::null(),
            ptr,
            EVENT_TRACE_CONTROL_FLUSH,
        );
    }
}
