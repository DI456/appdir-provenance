//! ETW capture backend: real-time session on `Microsoft-Windows-Kernel-File`
//! paired with a `WatchSource` appearance watcher and a parallel
//! `Microsoft-Windows-Kernel-Process` PID->image cache.

mod file_session;
mod proc_session;

use crate::watch::WatchSource;
use appdir_core::filter::{CreateRequest, IO_FILE_CREATED};
use appdir_core::path::{self, DeviceMap};
use appdir_core::winfile::process_image_path;
use appdir_core::{
    Attribution, EventSource, LinkState, ProcessIdentity, RawCreateEvent, SourceError, SourceKind,
};
use std::collections::{HashSet, VecDeque};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use windows::Win32::Foundation::WIN32_ERROR;

/// Microsoft-Windows-Kernel-File
pub(super) const KERNEL_FILE_GUID: windows::core::GUID =
    windows::core::GUID::from_u128(0xEDD08927_9CC4_4E65_B970_C2560FB5C289);
/// Microsoft-Windows-Kernel-Process (manifest provider)
pub(super) const KERNEL_PROCESS_GUID: windows::core::GUID =
    windows::core::GUID::from_u128(0x22FB2CD6_0E7B_422B_A0C7_2FAD1FD0E716);
/// How long we keep an unconfirmed candidate before dropping it as unconfirmable.
const CONFIRM_WINDOW_MS: i64 = 15_000;

#[derive(Debug, Clone)]
pub struct PendingCreate {
    /// Normalized drive-letter path of the requested directory.
    pub target: String,
    pub pid: u32,
    pub observed_at_ms: i64,
    pub exe_path: Option<String>,
}

pub(super) static DEBUG_DUMP: Mutex<Vec<String>> = Mutex::new(Vec::new());

pub fn debug_dump() -> Vec<String> {
    DEBUG_DUMP.lock().unwrap().clone()
}

#[derive(Debug, Default)]
pub struct EtwStats {
    pub kernel_file_events: AtomicU64,
    pub create_events: AtomicU64,
    pub dir_candidates: AtomicU64,
    pub unparsed: AtomicU64,
    pub schema_mismatch: AtomicU64,
    pub reject_version: AtomicU64,
    pub reject_short: AtomicU64,
    pub confirmed: AtomicU64,
    pub unconfirmed_expired: AtomicU64,
    pub no_creator: AtomicU64,
    pub watcher_seen: AtomicU64,
    pub event_loss_reports: AtomicU64,
    pub proc_cache_hits: AtomicU64,
    pub proc_events: AtomicU64,
    pub proc_parsed: AtomicU64,
    pub late_resolved: AtomicU64,
    pub stop_errors: Mutex<Vec<String>>,
}

impl EtwStats {
    pub fn snapshot(&self) -> String {
        let g = |a: &AtomicU64| a.load(Ordering::Relaxed);
        format!(
            "kernel-file事件 {} create事件 {} 目录候选 {} 解析失败 {} 确认成功 {} 未确认过期 {} 无创建者 {} 监听器可见 {} 丢失报告 {} 缓存命中 {} 进程事件 {} 进程解析 {} 迟到归属 {}",
            g(&self.kernel_file_events),
            g(&self.create_events),
            g(&self.dir_candidates),
            g(&self.unparsed),
            g(&self.confirmed),
            g(&self.unconfirmed_expired),
            g(&self.no_creator),
            g(&self.watcher_seen),
            g(&self.event_loss_reports),
            g(&self.proc_cache_hits),
            g(&self.proc_events),
            g(&self.proc_parsed),
            g(&self.late_resolved),
        )
    }

    pub fn events_lost(&self) -> bool {
        self.event_loss_reports.load(Ordering::Relaxed) > 0
    }
}

pub(super) struct SessionCtl {
    pub(super) handle: AtomicU64,
    pub(super) session_name: Vec<u16>,
    pub(super) props: Mutex<Vec<u8>>,
    pub(super) stop: AtomicBool,
}

pub struct EtwSource {
    watcher: WatchSource,
    pending: Vec<PendingCreate>,
    confirmed: HashSet<String>,
    queue: VecDeque<RawCreateEvent>,
    grace: Vec<PendingCreate>,
    pub(super) device_map: DeviceMap,
    pub(super) ctl: Option<Arc<SessionCtl>>,
    pub(super) proc_ctl: Option<Arc<SessionCtl>>,
    pub(super) stats: Arc<EtwStats>,
    pub(super) start_error: Mutex<Option<String>>,
    pub(super) session_started: bool,
    pub(super) pending_rx: Option<std::sync::mpsc::Receiver<PendingCreate>>,
}

impl EtwSource {
    /// Create the backend and start the ETW session + appearance watcher. Fails softly:
    /// a session start failure (e.g. no admin rights) is surfaced by `start_error()`.
    pub fn new<I, S>(roots: I) -> Result<EtwSource, SourceError>
    where
        I: IntoIterator<Item = S>,
        S: AsRef<str>,
    {
        let roots: Vec<String> = roots.into_iter().map(|r| r.as_ref().to_string()).collect();
        let watcher = WatchSource::new(roots.iter().cloned());
        let stats = Arc::new(EtwStats::default());
        let mut src = EtwSource {
            watcher,
            pending: Vec::new(),
            confirmed: HashSet::new(),
            queue: VecDeque::new(),
            grace: Vec::new(),
            device_map: appdir_core::winfile::device_map(),
            ctl: None,
            proc_ctl: None,
            stats,
            start_error: Mutex::new(None),
            session_started: false,
            pending_rx: None,
        };
        src.watcher_mut().start()?;
        src.start_session();
        src.start_process_session();
        Ok(src)
    }

    pub fn stats(&self) -> &Arc<EtwStats> {
        &self.stats
    }

    pub fn start_error(&self) -> Option<String> {
        self.start_error.lock().unwrap().clone()
    }

    pub fn watcher_mut(&mut self) -> &mut WatchSource {
        &mut self.watcher
    }

    pub fn watcher(&self) -> &WatchSource {
        &self.watcher
    }

    /// Stop a leftover session with the same name (from a force-killed previous run).
    pub(super) fn stop_existing_session(session: &str) {
        use windows::Win32::System::Diagnostics::Etw::*;
        let mut session_w: Vec<u16> = session.encode_utf16().collect();
        session_w.push(0);
        let props_size = std::mem::size_of::<EVENT_TRACE_PROPERTIES>();
        let name_space = (session_w.len() + 8) * 2 + 128;
        let mut prop_bytes: Vec<u8> = vec![0; props_size + name_space];
        let props = unsafe { &mut *(prop_bytes.as_mut_ptr() as *mut EVENT_TRACE_PROPERTIES) };
        props.Wnode.BufferSize = (props_size + name_space) as u32;
        props.LoggerNameOffset = props_size as u32;
        let session_name = windows::core::PCWSTR(session_w.as_ptr());
        unsafe {
            let _ = ControlTraceW(
                CONTROLTRACE_HANDLE::default(),
                session_name,
                props,
                EVENT_TRACE_CONTROL_STOP,
            );
        }
    }

    pub(super) fn stop_session(&self, ctl: &Arc<SessionCtl>, provider: &windows::core::GUID) {
        use windows::Win32::System::Diagnostics::Etw::*;
        if ctl.stop.swap(true, Ordering::SeqCst) {
            return;
        }
        let handle = CONTROLTRACE_HANDLE {
            Value: ctl.handle.load(Ordering::SeqCst),
        };
        if handle.Value != 0 {
            let _ = unsafe {
                EnableTraceEx2(
                    handle,
                    provider,
                    EVENT_CONTROL_CODE_DISABLE_PROVIDER.0,
                    0,
                    0,
                    0,
                    0,
                    None,
                )
            };
            let props_bytes = ctl.props.lock().unwrap();
            let props = unsafe { &*(props_bytes.as_ptr() as *const EVENT_TRACE_PROPERTIES) };
            let session_name = windows::core::PCWSTR(ctl.session_name.as_ptr());
            let stop = unsafe {
                ControlTraceW(
                    handle,
                    session_name,
                    props as *const _ as *mut _,
                    EVENT_TRACE_CONTROL_STOP,
                )
            };
            if stop != WIN32_ERROR(0) {
                self.stats
                    .stop_errors
                    .lock()
                    .unwrap()
                    .push(format!("ControlTraceW(stop) 返回 0x{:x}", stop.0));
            }
            let lost = props.EventsLost;
            let rt_lost = props.RealTimeBuffersLost;
            if lost > 0 || rt_lost > 0 {
                self.stats
                    .event_loss_reports
                    .fetch_add(lost as u64 + rt_lost as u64, Ordering::Relaxed);
            }
        }
    }

    pub(super) fn pending_now_ms() -> i64 {
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_millis() as i64)
            .unwrap_or(0)
    }

    /// Pure decision logic, unit-testable without a session.
    fn match_pending(
        pending: &mut Vec<PendingCreate>,
        confirmed: &mut HashSet<String>,
        stats: &EtwStats,
    ) -> Vec<PendingCreate> {
        let now = Self::pending_now_ms();
        let mut matched = Vec::new();
        let mut kept = Vec::new();
        for p in pending.drain(..) {
            let key = p.target.to_ascii_lowercase();
            if confirmed.contains(&key) {
                stats.confirmed.fetch_add(1, Ordering::Relaxed);
                confirmed.remove(&key);
                matched.push(p);
            } else if now - p.observed_at_ms > CONFIRM_WINDOW_MS {
                stats.unconfirmed_expired.fetch_add(1, Ordering::Relaxed);
            } else {
                kept.push(p);
            }
        }
        *pending = kept;
        matched
    }
}

impl EventSource for EtwSource {
    fn kind(&self) -> SourceKind {
        SourceKind::Etw
    }

    fn attribution(&self) -> Attribution {
        Attribution::Exact
    }

    fn drain(&mut self, out: &mut Vec<RawCreateEvent>) -> Result<(), SourceError> {
        // 1) absorb watcher appearances into the confirmation set
        let mut watcher_events = Vec::new();
        self.watcher.drain(&mut watcher_events)?;
        self.stats
            .watcher_seen
            .fetch_add(watcher_events.len() as u64, Ordering::Relaxed);
        for ev in watcher_events {
            if let Some(norm) = path::normalize(&ev.target_path) {
                self.confirmed.insert(norm.to_ascii_lowercase());
            }
        }
        if self.watcher.resync_count() > 0 {
            self.stats
                .event_loss_reports
                .store(self.watcher.resync_count(), Ordering::Relaxed);
        }

        // 2) pull new ETW candidates
        if let Some(rx) = &self.pending_rx {
            while let Ok(p) = rx.try_recv() {
                self.pending.push(p);
            }
        }

        // 3) pair candidates with confirmed appearances
        let matched = Self::match_pending(&mut self.pending, &mut self.confirmed, &self.stats);

        // 4) build pipeline events with 3s grace retry for short-lived creators
        const GRACE_WINDOW_MS: i64 = 3_000;
        let now = Self::pending_now_ms();
        let mut still_grace: Vec<PendingCreate> = Vec::new();
        let mut grace_done: Vec<PendingCreate> = Vec::new();
        for mut p in std::mem::take(&mut self.grace) {
            if p.exe_path.is_none() {
                p.exe_path =
                    process_image_path(p.pid).or_else(|| proc_session::proc_cache_get(p.pid));
            }
            if p.exe_path.is_some() {
                grace_done.push(p);
            } else if now - p.observed_at_ms >= GRACE_WINDOW_MS {
                self.stats.no_creator.fetch_add(1, Ordering::Relaxed);
            } else {
                still_grace.push(p);
            }
        }
        self.grace = still_grace;
        let mut matched_all = matched;
        matched_all.extend(grace_done);
        for p in matched_all {
            let exe = match p.exe_path.clone() {
                Some(e) => Some(e),
                None => {
                    let late =
                        process_image_path(p.pid).or_else(|| proc_session::proc_cache_get(p.pid));
                    if late.is_some() {
                        self.stats.late_resolved.fetch_add(1, Ordering::Relaxed);
                    }
                    late
                }
            };
            let exe = match exe {
                Some(e) => e,
                None => {
                    self.grace.push(p);
                    continue;
                }
            };
            self.queue.push_back(RawCreateEvent {
                target_path: p.target,
                request: CreateRequest::dir_create(),
                information: IO_FILE_CREATED,
                success: true,
                creator: ProcessIdentity {
                    pid: p.pid,
                    exe_path: Some(exe),
                },
                observed_at_ms: p.observed_at_ms,
                source: SourceKind::Etw,
            });
        }
        out.extend(self.queue.drain(..));
        Ok(())
    }

    fn link_state(&self) -> LinkState {
        if self.session_started {
            LinkState::Running
        } else {
            LinkState::Disconnected
        }
    }

    fn shutdown(&mut self) -> Result<(), SourceError> {
        if let Some(ctl) = self.proc_ctl.take() {
            self.stop_session(&ctl, &KERNEL_PROCESS_GUID);
        }
        if let Some(ctl) = self.ctl.take() {
            self.stop_session(&ctl, &KERNEL_FILE_GUID);
        }
        self.watcher.shutdown()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn named_payload(name: &str) -> Vec<u8> {
        let mut data = vec![0u8; 32];
        for w in name.encode_utf16().chain(std::iter::once(0)) {
            data.extend_from_slice(&w.to_le_bytes());
        }
        data
    }

    #[test]
    fn parses_named_create_payload() {
        let bytes = named_payload(r"\Device\HarddiskVolume3\Temp\Alpha");
        let path = file_session::parse_named_create(&bytes).unwrap();
        assert!(path.ends_with("Alpha"));
        assert!(path.starts_with(r"\Device\"));
    }

    #[test]
    fn rejects_short_and_nameless_payloads() {
        assert!(file_session::parse_named_create(&[0u8; 20]).is_none());
        assert!(file_session::parse_named_create(&[0u8; 30]).is_none());
        assert!(file_session::parse_named_create(&named_payload("")).is_none());
    }

    #[test]
    fn match_pending_pairs_confirms_and_expires() {
        let stats = EtwStats::default();
        let mut confirmed: HashSet<String> = HashSet::new();
        confirmed.insert(r"c:\watched\alpha".to_ascii_lowercase());
        let mut pending = vec![PendingCreate {
            target: r"C:\Watched\Alpha".to_string(),
            pid: 1,
            observed_at_ms: EtwSource::pending_now_ms(),
            exe_path: Some("C:\\app.exe".to_string()),
        }];
        let matched = EtwSource::match_pending(&mut pending, &mut confirmed, &stats);
        assert_eq!(matched.len(), 1);
        assert_eq!(matched[0].target, r"C:\Watched\Alpha");
        assert!(pending.is_empty() && confirmed.is_empty());

        let mut pending = vec![PendingCreate {
            target: r"C:\Watched\Gone".to_string(),
            pid: 1,
            observed_at_ms: EtwSource::pending_now_ms() - CONFIRM_WINDOW_MS - 1,
            exe_path: Some("C:\\app.exe".to_string()),
        }];
        let matched = EtwSource::match_pending(&mut pending, &mut confirmed, &stats);
        assert!(matched.is_empty());
        assert_eq!(stats.unconfirmed_expired.load(Ordering::Relaxed), 1);
    }

    #[test]
    fn source_kind_and_confidence_are_wired() {
        assert_eq!(SourceKind::Etw.as_str(), "etw");
        assert_eq!(SourceKind::parse("etw"), Some(SourceKind::Etw));
        assert_eq!(SourceKind::Etw.default_confidence(), "etw-create-confirmed");
    }
}
