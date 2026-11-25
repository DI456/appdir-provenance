//! Parallel Kernel-Process ETW session feeding the PID -> image path cache.

use super::{EtwSource, EtwStats, SessionCtl, DEBUG_DUMP, KERNEL_PROCESS_GUID};
use appdir_core::path;
use appdir_core::winfile::process_image_path;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use windows::Win32::Foundation::WIN32_ERROR;

const PROC_CACHE_CAP: usize = 8192;
static PROC_ACTIVE: OnceLock<AtomicBool> = OnceLock::new();
static PROC_STATS: OnceLock<Arc<EtwStats>> = OnceLock::new();
static PROC_CACHE: std::sync::LazyLock<Mutex<std::collections::HashMap<u32, (String, i64)>>> =
    std::sync::LazyLock::new(|| Mutex::new(std::collections::HashMap::new()));
static PROC_DEVICE_MAP: std::sync::LazyLock<appdir_core::path::DeviceMap> =
    std::sync::LazyLock::new(appdir_core::winfile::device_map);

fn proc_cache_put(pid: u32, image: String) {
    let now = EtwSource::pending_now_ms();
    let mut cache = PROC_CACHE.lock().unwrap();
    if cache.len() >= PROC_CACHE_CAP && !cache.contains_key(&pid) {
        let mut oldest: Vec<(i64, u32)> = cache.iter().map(|(k, (_, t))| (*t, *k)).collect();
        oldest.sort_unstable();
        for (_, k) in oldest.into_iter().take(256) {
            cache.remove(&k);
        }
    }
    cache.insert(pid, (image, now));
}

pub(super) fn proc_cache_get(pid: u32) -> Option<String> {
    PROC_CACHE.lock().unwrap().get(&pid).map(|(p, _)| p.clone())
}

impl EtwSource {
    /// Parallel Kernel-Process session feeding the PID->image cache.
    pub(super) fn start_process_session(&mut self) {
        use windows::Win32::System::Diagnostics::Etw::*;
        let session = "appdir-proc".to_string();
        Self::stop_existing_session(&session);
        let mut session_w: Vec<u16> = session.encode_utf16().collect();
        session_w.push(0);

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
        props.LogFileMode = EVENT_TRACE_REAL_TIME_MODE;
        props.LoggerNameOffset = props_size as u32;
        props.LogFileNameOffset = 0;

        let session_name = windows::core::PCWSTR(session_w.as_ptr());
        let mut handle = CONTROLTRACE_HANDLE::default();
        let start = unsafe { StartTraceW(&mut handle, session_name, props) };
        if start != WIN32_ERROR(0) {
            self.stats
                .stop_errors
                .lock()
                .unwrap()
                .push(format!("proc StartTraceW 0x{:x}", start.0));
            return;
        }
        let enable = unsafe {
            EnableTraceEx2(
                handle,
                &KERNEL_PROCESS_GUID,
                EVENT_CONTROL_CODE_ENABLE_PROVIDER.0,
                5,
                0x10,
                0,
                0,
                None,
            )
        };
        if enable != WIN32_ERROR(0) {
            let _ = unsafe { ControlTraceW(handle, session_name, props, EVENT_TRACE_CONTROL_STOP) };
            self.stats
                .stop_errors
                .lock()
                .unwrap()
                .push(format!("proc EnableTraceEx2 0x{:x}", enable.0));
            return;
        }

        let ctl = Arc::new(SessionCtl {
            handle: AtomicU64::new(handle.Value),
            session_name: session_w,
            props: Mutex::new(prop_bytes),
            stop: AtomicBool::new(false),
        });
        self.proc_ctl = Some(ctl.clone());

        let active = PROC_ACTIVE.get_or_init(|| AtomicBool::new(false));
        active.store(true, Ordering::Relaxed);
        let _ = PROC_STATS.set(self.stats.clone());

        let ctl_for_thread = ctl;
        std::thread::spawn(move || {
            let mut logger_w = ctl_for_thread.session_name.clone();
            logger_w.push(0);
            let mut logfile = EVENT_TRACE_LOGFILEW::default();
            logfile.LoggerName = windows::core::PWSTR(logger_w.as_mut_ptr());
            logfile.Anonymous1.ProcessTraceMode = EVENT_TRACE_REAL_TIME_MODE;
            logfile.Anonymous2.EventCallback = Some(proc_callback);
            let open = unsafe { OpenTraceW(&mut logfile) };
            if open.Value == u64::MAX {
                let err = unsafe { windows::Win32::Foundation::GetLastError() };
                if let Some(s) = PROC_STATS.get() {
                    s.stop_errors
                        .lock()
                        .unwrap()
                        .push(format!("proc OpenTraceW 失败 0x{:x}", err.0));
                }
                PROC_ACTIVE.get().unwrap().store(false, Ordering::Relaxed);
                return;
            }
            let handles = [open];
            let pt = unsafe { ProcessTrace(&handles, None, None) };
            if let Some(s) = PROC_STATS.get() {
                s.stop_errors
                    .lock()
                    .unwrap()
                    .push(format!("proc ProcessTrace 返回 0x{:x}", pt.0));
            }
            let _ = unsafe { CloseTrace(open) };
            PROC_ACTIVE.get().unwrap().store(false, Ordering::Relaxed);
            let _ = ctl_for_thread;
        });
    }
}

extern "system" fn proc_callback(
    event_ptr: *mut windows::Win32::System::Diagnostics::Etw::EVENT_TRACE,
) {
    if event_ptr.is_null() {
        return;
    }
    let event = unsafe { &*event_ptr };
    let active = PROC_ACTIVE
        .get()
        .map(|a| a.load(Ordering::Relaxed))
        .unwrap_or(false);
    if !active {
        return;
    }
    let stats = PROC_STATS.get();
    let guid = unsafe { event.Header.Anonymous3.Guid };
    if guid != KERNEL_PROCESS_GUID {
        return;
    }
    if let Some(s) = stats {
        s.proc_events.fetch_add(1, Ordering::Relaxed);
    }
    if event.MofData.is_null() {
        return;
    }
    let type_ = unsafe { event.Header.Anonymous2.Class.Type };
    if type_ != 1 {
        return;
    }
    let bytes = unsafe {
        std::slice::from_raw_parts(event.MofData as *const u8, event.MofLength as usize)
    };
    if bytes.len() < 4 {
        return;
    }
    let pid = u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]);
    let mut resolved = false;
    if let Some((pid, image)) = extract_proc_fields(bytes) {
        proc_cache_put(pid, image);
        resolved = true;
    } else if pid >= 4 {
        if let Some(image) = process_image_path(pid) {
            proc_cache_put(pid, image);
            resolved = true;
        }
    }
    if resolved {
        if let Some(s) = stats {
            s.proc_parsed.fetch_add(1, Ordering::Relaxed);
        }
    }
    let mut dump = DEBUG_DUMP.lock().unwrap();
    if dump.len() < 4 {
        let hex: String = bytes.iter().take(170).map(|b| format!("{b:02x}")).collect();
        dump.push(format!(
            "procstart type={type_} len={} pid0={pid} ok={resolved} hex={hex}",
            bytes.len()
        ));
    }
}

/// Extract (pid, image dos path) from a classic Kernel-Process Start(1) payload.
fn extract_proc_fields(bytes: &[u8]) -> Option<(u32, String)> {
    if bytes.len() < 8 {
        return None;
    }
    let pid = u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]);
    if pid < 4 {
        return None;
    }
    let words: Vec<u16> = bytes
        .chunks_exact(2)
        .map(|c| u16::from_le_bytes([c[0], c[1]]))
        .collect();
    let is_word = |w: u16, c: u8| u16_lower(w) == u16_lower(c as u16);

    let mut start = None;
    for i in 0..words.len().saturating_sub(7) {
        if is_word(words[i], b'\\')
            && is_word(words[i + 1], b'D')
            && is_word(words[i + 2], b'e')
            && is_word(words[i + 3], b'v')
            && is_word(words[i + 4], b'i')
            && is_word(words[i + 5], b'c')
            && is_word(words[i + 6], b'e')
            && is_word(words[i + 7], b'\\')
        {
            start = Some(i);
            break;
        }
        if is_word(words[i], b'\\')
            && is_word(words[i + 1], b'?')
            && is_word(words[i + 2], b'?')
            && is_word(words[i + 3], b'\\')
        {
            start = Some(i);
            break;
        }
        if i > 0 && u16_is_alpha(words[i - 1]) && is_word(words[i], b':') && is_word(words[i + 1], b'\\')
        {
            start = Some(i - 1);
            break;
        }
    }
    let start = start?;

    let mut end = None;
    for i in start..words.len().saturating_sub(4) {
        if is_word(words[i], b'.')
            && is_word(words[i + 1], b'e')
            && is_word(words[i + 2], b'x')
            && is_word(words[i + 3], b'e')
        {
            end = Some(i + 4);
            break;
        }
    }
    let end = end?;
    let plen = end - start;
    if !(6..=300).contains(&plen) {
        return None;
    }
    let image_utf16 = String::from_utf16_lossy(&words[start..end]);
    let lower = image_utf16.to_ascii_lowercase();
    if !lower.ends_with(".exe") || image_utf16.bytes().any(|c| c < 0x20) {
        return None;
    }
    let dos = if lower.starts_with("\\device\\") {
        path::device_to_dos(&image_utf16, &PROC_DEVICE_MAP)?
    } else if lower.starts_with("\\??\\") {
        image_utf16.trim_start_matches("\\??\\").to_string()
    } else {
        image_utf16
    };
    let norm = path::normalize(&dos)?;
    let b = norm.as_bytes();
    if b.len() < 7 || !b[0].is_ascii_alphabetic() || b[1] != b':' || b[2] != b'\\' {
        return None;
    }
    Some((pid, norm))
}

fn u16_lower(w: u16) -> u16 {
    if (0x41..=0x5A).contains(&w) {
        w + 32
    } else {
        w
    }
}

fn u16_is_alpha(w: u16) -> bool {
    (0x41..=0x5A).contains(&w) || (0x61..=0x7A).contains(&w)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extracts_cmd_exe_from_real_payload() {
        let hex = "ac350000691100000000000015e18207c85edd01184000006611000000000000010000000000000001000000010000000101000000000010003000005c004400650076006900630065005c0048006100720064006400690073006b0056006f006c0075006d00650033005c00570069006e0064006f00770073005c00530079007300740065006d00330032005c0063006d0064002e0065007800650000000c36050000d457d500";
        let mut bytes = Vec::new();
        for i in (0..hex.len()).step_by(2) {
            bytes.push(u8::from_str_radix(&hex[i..i + 2], 16).unwrap());
        }
        let r = extract_proc_fields(&bytes);
        assert!(r.is_some(), "extract failed for real cmd.exe payload");
        let (pid, img) = r.unwrap();
        assert_eq!(pid, 0x35ac);
        assert!(img.to_ascii_lowercase().ends_with("cmd.exe"), "img={img}");
    }
}
