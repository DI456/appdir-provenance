//! Kernel-File ETW session & Create(12) payload parsing.

use super::proc_session::proc_cache_get;
use super::{EtwSource, EtwStats, PendingCreate, SessionCtl, KERNEL_FILE_GUID};
use appdir_core::path::{self, DeviceMap};
use appdir_core::winfile::process_image_path;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use windows::Win32::Foundation::WIN32_ERROR;

struct CallbackShared {
    tx: std::sync::mpsc::Sender<PendingCreate>,
    device_map: DeviceMap,
    stats: Arc<EtwStats>,
    active: AtomicBool,
}

static CALLBACK: OnceLock<Mutex<Option<CallbackShared>>> = OnceLock::new();

impl EtwSource {
    pub(super) fn start_session(&mut self) {
        let session = "appdir-etw".to_string();
        Self::stop_existing_session(&session);
        let mut session_w: Vec<u16> = session.encode_utf16().collect();
        session_w.push(0);

        use windows::Win32::System::Diagnostics::Etw::*;
        let props_size = std::mem::size_of::<EVENT_TRACE_PROPERTIES>();
        let name_space = (session_w.len() + 8) * 2 + 128;
        let mut prop_bytes: Vec<u8> = vec![0; props_size + name_space];
        let props = unsafe { &mut *(prop_bytes.as_mut_ptr() as *mut EVENT_TRACE_PROPERTIES) };
        props.Wnode.BufferSize = (props_size + name_space) as u32;
        props.Wnode.Flags = WNODE_FLAG_TRACED_GUID;
        props.Wnode.ClientContext = 1;
        props.BufferSize = 64;
        props.MinimumBuffers = 4;
        props.MaximumBuffers = 16;
        props.LogFileMode =
            EVENT_TRACE_REAL_TIME_MODE | EVENT_TRACE_NO_PER_PROCESSOR_BUFFERING | EVENT_TRACE_SYSTEM_LOGGER_MODE;
        props.LoggerNameOffset = props_size as u32;
        props.LogFileNameOffset = 0;

        let session_name = windows::core::PCWSTR(session_w.as_ptr());
        let mut handle = CONTROLTRACE_HANDLE::default();
        let start = unsafe { StartTraceW(&mut handle, session_name, props) };
        if start != WIN32_ERROR(0) {
            *self.start_error.lock().unwrap() = Some(format!(
                "StartTraceW 失败 (0x{:x}): 内核提供者需要管理员权限",
                start.0
            ));
            return;
        }

        let enable = unsafe {
            EnableTraceEx2(
                handle,
                &KERNEL_FILE_GUID,
                EVENT_CONTROL_CODE_ENABLE_PROVIDER.0,
                5,
                0x10 | 0x80,
                0,
                0,
                None,
            )
        };
        if enable != WIN32_ERROR(0) {
            let _ = unsafe { ControlTraceW(handle, session_name, props, EVENT_TRACE_CONTROL_STOP) };
            *self.start_error.lock().unwrap() =
                Some(format!("EnableTraceEx2 失败 (0x{:x})", enable.0));
            return;
        }
        self.session_started = true;

        let ctl = Arc::new(SessionCtl {
            handle: AtomicU64::new(handle.Value),
            session_name: session_w,
            props: Mutex::new(prop_bytes),
            stop: AtomicBool::new(false),
        });
        self.ctl = Some(ctl.clone());

        let consumer_ctl = ctl.clone();
        let consumer_stats = self.stats.clone();
        let (tx, rx) = std::sync::mpsc::channel::<PendingCreate>();
        let device_map = self.device_map.clone();
        let slot = CALLBACK.get_or_init(|| Mutex::new(None));
        {
            let mut guard = slot.lock().unwrap();
            if guard.is_some() {
                *self.start_error.lock().unwrap() =
                    Some("本进程已有一个 ETW 采集会话在运行".to_string());
                self.stop_session(&consumer_ctl, &KERNEL_FILE_GUID);
                return;
            }
            *guard = Some(CallbackShared {
                tx,
                device_map,
                stats: consumer_stats,
                active: AtomicBool::new(true),
            });
        }

        let ctl_for_thread = ctl;
        std::thread::spawn(move || {
            let mut logger_w = consumer_ctl.session_name.clone();
            logger_w.push(0);
            let mut logfile = EVENT_TRACE_LOGFILEW::default();
            logfile.LoggerName = windows::core::PWSTR(logger_w.as_mut_ptr());
            logfile.Anonymous1.ProcessTraceMode = EVENT_TRACE_REAL_TIME_MODE;
            logfile.Anonymous2.EventCallback = Some(etw_callback);

            let open = unsafe { OpenTraceW(&mut logfile) };
            if open.Value == u64::MAX {
                if let Some(shared) = CALLBACK.get().and_then(|s| s.lock().unwrap().take()) {
                    shared.active.store(false, Ordering::Relaxed);
                }
                return;
            }
            let handles = [open];
            let _ = unsafe { ProcessTrace(&handles, None, None) };
            let _ = unsafe { CloseTrace(open) };
            if let Some(shared) = CALLBACK.get().and_then(|s| s.lock().unwrap().take()) {
                shared.active.store(false, Ordering::Relaxed);
            }
            let _ = ctl_for_thread;
        });

        self.pending_rx = Some(rx);
    }
}

extern "system" fn etw_callback(
    event_ptr: *mut windows::Win32::System::Diagnostics::Etw::EVENT_TRACE,
) {
    if event_ptr.is_null() {
        return;
    }
    let event = unsafe { &*event_ptr };
    let shared = CALLBACK
        .get()
        .and_then(|s| s.lock().ok())
        .and_then(|g| match g.as_ref() {
            Some(s) if s.active.load(Ordering::Relaxed) => {
                Some(unsafe { &*(s as *const CallbackShared) })
            }
            _ => None,
        });
    let shared = match shared {
        Some(p) => p,
        None => return,
    };
    let guid = unsafe { event.Header.Anonymous3.Guid };
    if guid != KERNEL_FILE_GUID {
        return;
    }
    shared.stats.kernel_file_events.fetch_add(1, Ordering::Relaxed);
    let version = unsafe { event.Header.Anonymous2.Class.Version };
    if event.MofData.is_null() {
        return;
    }
    let bytes = unsafe {
        std::slice::from_raw_parts(event.MofData as *const u8, event.MofLength as usize)
    };
    if version != 1 || bytes.len() < 34 || bytes.len() % 2 != 0 {
        shared.stats.unparsed.fetch_add(1, Ordering::Relaxed);
        return;
    }
    let dev = match parse_named_create(bytes) {
        Some(d) => d,
        None => {
            shared.stats.unparsed.fetch_add(1, Ordering::Relaxed);
            return;
        }
    };
    shared.stats.create_events.fetch_add(1, Ordering::Relaxed);

    let target = match path::device_to_dos(&dev, &shared.device_map).and_then(|p| path::normalize(&p))
    {
        Some(t) => t,
        None => {
            shared.stats.unparsed.fetch_add(1, Ordering::Relaxed);
            return;
        }
    };
    let pid = event.Header.ProcessId;
    let exe_path = match process_image_path(pid) {
        Some(p) => Some(p),
        None => {
            let hit = proc_cache_get(pid);
            if hit.is_some() {
                shared.stats.proc_cache_hits.fetch_add(1, Ordering::Relaxed);
            }
            hit
        }
    };
    let observed_at_ms = EtwSource::pending_now_ms();
    shared.stats.dir_candidates.fetch_add(1, Ordering::Relaxed);
    let _ = shared.tx.send(PendingCreate {
        target,
        pid,
        observed_at_ms,
        exe_path,
    });
}

/// Testable payload helper: parse a named Create payload (verified layout: 32-byte
/// header + null-terminated UTF-16 device path). Returns the device path.
pub(super) fn parse_named_create(bytes: &[u8]) -> Option<String> {
    if bytes.len() < 34 || bytes.len() % 2 != 0 {
        return None;
    }
    let tail = &bytes[32..];
    let words: Vec<u16> = tail
        .chunks_exact(2)
        .map(|c| u16::from_le_bytes([c[0], c[1]]))
        .collect();
    let end = words.iter().position(|w| *w == 0)?;
    if end == 0 {
        return None;
    }
    Some(String::from_utf16_lossy(&words[..end]))
}
