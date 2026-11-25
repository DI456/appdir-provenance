//! 手动删除与占用诊断：不读写账本，不创建备份或临时文件。

mod handles;

use std::os::windows::{ffi::OsStrExt, fs::MetadataExt};
use std::path::{Component, Path, PathBuf, Prefix};
use std::{fs, io};

pub use handles::{scan, Holder, Scan};

fn blocked(message: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::PermissionDenied, message)
}

fn within(path: &Path, root: &Path) -> bool {
    #[link(name = "kernel32")]
    extern "system" {
        fn CompareStringOrdinal(
            a: *const u16,
            an: i32,
            b: *const u16,
            bn: i32,
            ignore_case: i32,
        ) -> i32;
    }
    let mut path = path.components();
    root.components().all(|part| {
        let Some(other) = path.next() else {
            return false;
        };
        let a: Vec<_> = other.as_os_str().encode_wide().collect();
        let b: Vec<_> = part.as_os_str().encode_wide().collect();
        (unsafe { CompareStringOrdinal(a.as_ptr(), a.len() as i32, b.as_ptr(), b.len() as i32, 1) })
            == 2
    })
}

/// 只接受本地盘符的绝对路径；保留末尾点和空格，不穿过重解析点。
pub fn prepare(input: &Path, protected: &[PathBuf]) -> io::Result<PathBuf> {
    let mut parts = input.components();
    let Some(Component::Prefix(prefix)) = parts.next() else {
        return Err(blocked("只接受本地盘符的绝对路径"));
    };
    let disk = match prefix.kind() {
        Prefix::Disk(disk) | Prefix::VerbatimDisk(disk) => disk,
        _ => return Err(blocked("不接受网络或设备路径")),
    };
    if parts.next() != Some(Component::RootDir) {
        return Err(blocked("只接受绝对路径"));
    }
    let mut path = PathBuf::from(format!(r"\\?\{}:\", char::from(disk)));
    let mut count = 0;
    for part in parts {
        let Component::Normal(name) = part else {
            return Err(blocked("路径包含相对段"));
        };
        if name.encode_wide().any(|ch| matches!(ch, 0 | 47 | 58 | 92)) {
            return Err(blocked("路径包含不允许的字符或备用数据流"));
        }
        path.push(name);
        count += 1;
        if fs::symlink_metadata(&path)?.file_attributes()
            & crate::winfile::FILE_ATTRIBUTE_REPARSE_POINT
            != 0
        {
            return Err(blocked("目标路径包含重解析点"));
        }
    }
    if count == 0 {
        return Err(blocked("不能操作卷根目录"));
    }
    let path = fs::canonicalize(path)?;
    for item in protected {
        if within(&path, item) || within(item, &path) {
            return Err(blocked("目标与受保护路径重叠"));
        }
    }
    Ok(path)
}

pub fn protected_paths(config: &Path, ledger: &Path) -> Vec<PathBuf> {
    let mut paths = vec![config.to_owned(), ledger.to_owned()];
    for suffix in ["-wal", "-shm", "-journal"] {
        let mut path = ledger.as_os_str().to_owned();
        path.push(suffix);
        paths.push(path.into());
    }
    if let Some(parent) = ledger.parent() {
        paths.push(parent.join("backups"));
    }
    if let Some(parent) = config.parent() {
        for name in ["appdir-core.exe", "appdir-gui.exe", "appdir.exe", "backups"] {
            paths.push(parent.join(name));
        }
    }
    paths.extend(std::env::current_exe());
    paths.extend(
        [
            "SystemRoot",
            "ProgramFiles",
            "ProgramFiles(x86)",
            "ProgramData",
        ]
        .into_iter()
        .filter_map(std::env::var_os)
        .map(PathBuf::from),
    );
    paths
        .into_iter()
        .filter_map(|p| {
            let absolute = std::path::absolute(p).ok()?;
            if let Ok(path) = fs::canonicalize(&absolute) {
                return Some(path);
            }
            Some(
                fs::canonicalize(absolute.parent()?)
                    .ok()?
                    .join(absolute.file_name()?),
            )
        })
        .collect()
}

/// Windows 明确报告共享或锁冲突；权限不足不算占用。
pub fn is_lock_error(error: &io::Error) -> bool {
    matches!(error.raw_os_error(), Some(32 | 33 | 1224))
}

pub fn identity(path: &Path) -> io::Result<u128> {
    crate::winfile::stat(path)
        .map(|info| crate::winfile::file_index(&info))
        .map_err(|code| io::Error::from_raw_os_error(code as i32))
}

fn remove(path: &Path) -> io::Result<()> {
    let meta = fs::symlink_metadata(path)?;
    if meta.file_attributes() & crate::winfile::FILE_ATTRIBUTE_REPARSE_POINT != 0 {
        return Err(blocked("目标已变为重解析点"));
    }
    // Windows 标准库不会进入目录树中的符号链接或联接点。
    if meta.is_dir() {
        fs::remove_dir_all(path)
    } else {
        fs::remove_file(path)
    }
}

/// 先正常删除；仅在共享/锁冲突时尝试解除占用，不把 ACL 拒绝当成占用。
pub fn delete(
    input: &Path,
    protected: &[PathBuf],
    mut progress: impl FnMut(String),
) -> io::Result<usize> {
    let path = prepare(input, protected)?;
    let id = identity(&path)?;
    progress("正在尝试删除…".into());
    match remove(&path) {
        Ok(()) => return Ok(0),
        Err(e) if is_lock_error(&e) => {}
        Err(e) => return Err(e),
    }
    let path = prepare(&path, protected)?;
    if identity(&path)? != id {
        return Err(blocked("目标身份已变化"));
    }
    let closed = handles::release(&path, &mut progress)?;
    let path = prepare(&path, protected)?;
    if identity(&path)? != id {
        return Err(blocked("目标身份已变化"));
    }
    progress(format!("已关闭 {closed} 个句柄，正在重试删除…"));
    remove(&path)?;
    Ok(closed)
}

/// 用户确认后只解除占用，不删除或移动目标。确认期间被换掉的对象不处理。
pub fn unlock(input: &Path, protected: &[PathBuf], expected: u128, mut progress: impl FnMut(String)) -> io::Result<usize> {
    let path = prepare(input, protected)?;
    if identity(&path)? != expected {
        return Err(blocked("目标身份已变化"));
    }
    handles::release(&path, &mut progress)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn path_scope_uses_component_boundaries() {
        assert!(within(
            Path::new(r"\\?\C:\目录\文件"),
            Path::new(r"\\?\c:\目录")
        ));
        assert!(!within(
            Path::new(r"\\?\C:\目录副本"),
            Path::new(r"\\?\C:\目录")
        ));
    }

    #[test]
    fn rejects_root_and_relative_paths() {
        for path in [r"C:\", r"C:foo", r"..\foo", r"\\server\share\foo"] {
            assert!(prepare(Path::new(path), &[]).is_err(), "{path}");
        }
    }
}
