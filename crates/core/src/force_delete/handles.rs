//! 深度扫描系统句柄，不依赖 Restart Manager 的进程名单。

use crate::winfile::{CloseHandle, Handle, OpenProcess};
use std::mem::size_of;
use std::{
    collections::HashMap,
    ffi::{c_void, OsString},
    fs, io,
    os::windows::ffi::OsStringExt,
    path::{Path, PathBuf},
    ptr,
};

#[link(name = "ntdll")]
extern "system" {
    fn NtQuerySystemInformation(class: u32, data: *mut c_void, size: u32, needed: *mut u32) -> i32;
}

#[link(name = "kernel32")]
extern "system" {
    fn GetCurrentProcess() -> Handle;
    fn DuplicateHandle(
        process: Handle,
        handle: Handle,
        dest: Handle,
        out: *mut Handle,
        access: u32,
        inherit: i32,
        flags: u32,
    ) -> i32;
    fn GetFileType(handle: Handle) -> u32;
    fn GetFinalPathNameByHandleW(handle: Handle, buffer: *mut u16, size: u32, flags: u32) -> u32;
    fn CompareObjectHandles(a: Handle, b: Handle) -> i32;
}

const PROCESS_DUP_HANDLE: u32 = 0x0040;
const DUPLICATE_CLOSE_SOURCE: u32 = 1;
const DUPLICATE_SAME_ACCESS: u32 = 2;
const SYSTEM_EXTENDED_HANDLE_INFORMATION: u32 = 64;
const STATUS_INFO_LENGTH_MISMATCH: u32 = 0xc0000004;
const FILE_TYPE_DISK: u32 = 1;

#[repr(C)]
struct Entry {
    object: usize,
    pid: usize,
    handle: usize,
    access: u32,
    backtrace: u16,
    kind: u16,
    attributes: u32,
    reserved: u32,
}

struct Owned(Handle);
impl Drop for Owned {
    fn drop(&mut self) {
        unsafe {
            CloseHandle(self.0);
        }
    }
}

#[derive(Debug)]
pub struct Holder {
    pub pid: u32,
    pub path: PathBuf,
    pub image: Option<String>,
}

#[derive(Default)]
pub struct Scan {
    pub holders: Vec<Holder>,
    pub inaccessible_processes: usize,
}

fn snapshot() -> io::Result<Vec<usize>> {
    let mut bytes: usize = 1024 * 1024;
    loop {
        let mut data = vec![0usize; bytes.div_ceil(size_of::<usize>())];
        let mut needed = 0;
        let result = unsafe {
            NtQuerySystemInformation(
                SYSTEM_EXTENDED_HANDLE_INFORMATION,
                data.as_mut_ptr().cast(),
                bytes as u32,
                &mut needed,
            )
        };
        if result == 0 {
            if (needed as usize) < 2 * size_of::<usize>()
                || needed as usize > bytes
                || data[0] > (needed as usize - 2 * size_of::<usize>()) / size_of::<Entry>()
            {
                return Err(io::Error::other("系统句柄快照长度异常"));
            }
            return Ok(data);
        }
        if result as u32 != STATUS_INFO_LENGTH_MISMATCH {
            return Err(io::Error::other(format!(
                "无法查询系统句柄：NTSTATUS 0x{:08X}",
                result as u32
            )));
        }
        bytes = (bytes * 2).max(needed as usize);
        if bytes > 128 * 1024 * 1024 {
            return Err(io::Error::other("系统句柄快照超过内存上限"));
        }
    }
}

fn duplicate(process: &Owned, source: usize, flags: u32) -> Option<Owned> {
    let mut local = ptr::null_mut();
    let ok = unsafe {
        DuplicateHandle(
            process.0,
            source as Handle,
            GetCurrentProcess(),
            &mut local,
            0,
            0,
            DUPLICATE_SAME_ACCESS | flags,
        )
    };
    (ok != 0 && !local.is_null()).then(|| Owned(local))
}

fn walk(
    target: &Path,
    close: bool,
    progress: &mut impl FnMut(String),
) -> io::Result<(Scan, usize)> {
    // 用自己的文件句柄确定当前系统的文件对象类型编号，避免复制其他类型的句柄。
    use std::os::windows::{fs::OpenOptionsExt, io::AsRawHandle};
    let marker = fs::OpenOptions::new()
        .access_mode(0)
        .share_mode(7)
        .custom_flags(0x02000000)
        .open(target)?;
    let me = std::process::id() as usize;
    progress("正在读取系统句柄快照…".into());
    let data = snapshot()?;
    // 快照前两个指针宽度字段是数量和保留值，后续条目和缓冲区同对齐。
    let entries =
        unsafe { std::slice::from_raw_parts(data.as_ptr().add(2).cast::<Entry>(), data[0]) };
    let kind = entries
        .iter()
        .find(|e| e.pid == me && e.handle == marker.as_raw_handle() as usize)
        .ok_or_else(|| io::Error::other("无法识别系统文件句柄类型"))?
        .kind;
    drop(marker);
    let mut procs = HashMap::new();
    let mut report = Scan::default();
    let mut closed = 0;
    let mut buf = vec![0u16; 32768];
    for (index, e) in entries.iter().enumerate() {
        if index % 1024 == 0 {
            progress(format!(
                "正在{}文件/目录句柄：{index}/{}",
                if close { "解除" } else { "检查" },
                entries.len()
            ));
        }
        if e.kind != kind || e.pid == me || e.pid <= 4 {
            continue;
        }
        let Ok(pid) = u32::try_from(e.pid) else {
            continue;
        };
        let process = procs.entry(pid).or_insert_with(|| {
            let handle = unsafe { OpenProcess(PROCESS_DUP_HANDLE, 0, pid) };
            if handle.is_null() {
                report.inaccessible_processes += 1;
                None
            } else {
                Some(Owned(handle))
            }
        });
        let Some(process) = process else { continue };
        let Some(handle) = duplicate(process, e.handle, 0) else {
            continue;
        };
        if unsafe { GetFileType(handle.0) } != FILE_TYPE_DISK {
            continue;
        }
        // FILE_NAME_OPENED 避免为每个句柄走完整路径规范化，后续按路径组件匹配。
        let n =
            unsafe { GetFinalPathNameByHandleW(handle.0, buf.as_mut_ptr(), buf.len() as u32, 8) }
                as usize;
        if n == 0 || n >= buf.len() {
            continue;
        }
        let path = PathBuf::from(OsString::from_wide(&buf[..n]));
        if !super::within(&path, target) {
            continue;
        }
        if close {
            // 对候选项再读规范路径。破坏性操作使用大小写精确匹配，避免误关大小写敏感目录中的同名对象。
            let n = unsafe {
                GetFinalPathNameByHandleW(handle.0, buf.as_mut_ptr(), buf.len() as u32, 0)
            } as usize;
            if n == 0
                || n >= buf.len()
                || !PathBuf::from(OsString::from_wide(&buf[..n])).starts_with(target)
            {
                continue;
            }
            // 句柄值可以被进程复用；再次复制并核对对象，缩小检查到关闭之间的竞态窗口。
            let Some(current) = duplicate(process, e.handle, 0) else {
                continue;
            };
            if unsafe { CompareObjectHandles(handle.0, current.0) } != 0
                && duplicate(process, e.handle, DUPLICATE_CLOSE_SOURCE).is_some()
            {
                closed += 1;
            }
        } else if !report
            .holders
            .iter()
            .any(|item| item.pid == pid && item.path == path)
        {
            report.holders.push(Holder {
                pid,
                path,
                image: crate::winfile::process_image_path(pid),
            });
        }
    }
    Ok((report, closed))
}

pub fn scan(target: &Path, progress: &mut impl FnMut(String)) -> io::Result<Scan> {
    walk(target, false, progress).map(|(report, _)| report)
}

pub(super) fn release(target: &Path, progress: &mut impl FnMut(String)) -> io::Result<usize> {
    walk(target, true, progress).map(|(_, closed)| closed)
}
