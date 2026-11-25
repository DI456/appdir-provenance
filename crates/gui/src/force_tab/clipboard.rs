//! 资源管理器剪贴板：优先读取 CF_HDROP，其次才读取路径文本。

use std::{
    ffi::{c_void, OsString},
    io,
    os::windows::ffi::OsStringExt,
    path::PathBuf,
    ptr,
};

type Handle = *mut c_void;
const CF_HDROP: u32 = 15;
const CF_UNICODETEXT: u32 = 13;

#[link(name = "user32")]
extern "system" {
    fn OpenClipboard(owner: Handle) -> i32;
    fn CloseClipboard() -> i32;
    fn GetClipboardData(format: u32) -> Handle;
    fn IsClipboardFormatAvailable(format: u32) -> i32;
}
#[link(name = "shell32")]
extern "system" {
    fn DragQueryFileW(drop: Handle, index: u32, name: *mut u16, len: u32) -> u32;
}
#[link(name = "kernel32")]
extern "system" {
    fn GlobalLock(memory: Handle) -> Handle;
    fn GlobalUnlock(memory: Handle) -> i32;
    fn GlobalSize(memory: Handle) -> usize;
}

struct Clipboard;
impl Drop for Clipboard {
    fn drop(&mut self) {
        unsafe {
            CloseClipboard();
        }
    }
}

pub fn paths() -> io::Result<Vec<PathBuf>> {
    unsafe {
        if OpenClipboard(ptr::null_mut()) == 0 {
            return Err(io::Error::last_os_error());
        }
        let _clipboard = Clipboard;
        if IsClipboardFormatAvailable(CF_HDROP) != 0 {
            let drop = GetClipboardData(CF_HDROP);
            if drop.is_null() {
                return Err(io::Error::last_os_error());
            }
            let count = DragQueryFileW(drop, u32::MAX, ptr::null_mut(), 0);
            let mut paths = Vec::new();
            for i in 0..count {
                let len = DragQueryFileW(drop, i, ptr::null_mut(), 0);
                if len == 0 || len > 32767 {
                    return Err(io::Error::other("剪贴板文件名长度无效"));
                }
                let mut name = vec![0; len as usize + 1];
                if DragQueryFileW(drop, i, name.as_mut_ptr(), len + 1) != len {
                    return Err(io::Error::other("无法读取剪贴板文件名"));
                }
                paths.push(PathBuf::from(OsString::from_wide(&name[..len as usize])));
            }
            return Ok(paths);
        }
        if IsClipboardFormatAvailable(CF_UNICODETEXT) == 0 {
            return Ok(Vec::new());
        }
        let memory = GetClipboardData(CF_UNICODETEXT);
        if memory.is_null() {
            return Err(io::Error::last_os_error());
        }
        let count = (GlobalSize(memory) / 2).min(1024 * 1024);
        let data = GlobalLock(memory);
        if data.is_null() {
            return Err(io::Error::last_os_error());
        }
        let text = std::slice::from_raw_parts(data.cast::<u16>(), count);
        let end = text.iter().position(|&c| c == 0).unwrap_or(text.len());
        let text = String::from_utf16_lossy(&text[..end]);
        GlobalUnlock(memory);
        Ok(text
            .lines()
            .filter_map(|line| {
                let line = line
                    .strip_prefix('"')
                    .and_then(|s| s.strip_suffix('"'))
                    .unwrap_or(line);
                let path = PathBuf::from(line);
                path.is_absolute().then_some(path)
            })
            .collect())
    }
}
