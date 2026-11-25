//! 整批复制完成后才改名、建链，提交失败时用改名恢复原件。

use appdir_core::force_delete::{identity, is_lock_error, prepare};
use appdir_core::winfile::{to_wide, FILE_ATTRIBUTE_REPARSE_POINT};
use std::{
    fs, io,
    os::windows::fs::MetadataExt,
    path::{Path, PathBuf},
    sync::atomic::{AtomicBool, AtomicU64, Ordering},
};

#[link(name = "kernel32")]
extern "system" {
    fn MoveFileExW(source: *const u16, target: *const u16, flags: u32) -> i32;
    fn CopyFileW(source: *const u16, target: *const u16, fail_if_exists: i32) -> i32;
}

fn rename(src: &Path, dst: &Path) -> io::Result<()> {
    let (a, b) = (to_wide(src), to_wide(dst));
    if unsafe { MoveFileExW(a.as_ptr(), b.as_ptr(), 0) } == 0 {
        Err(io::Error::last_os_error())
    } else {
        Ok(())
    }
}

fn cancelled(cancel: &AtomicBool) -> io::Result<()> {
    if cancel.load(Ordering::Relaxed) {
        Err(io::Error::new(io::ErrorKind::Interrupted, "已取消"))
    } else {
        Ok(())
    }
}

pub(super) fn run_batch(
    entries: &[super::Entry],
    parent: &Path,
    cancel: &AtomicBool,
    mut progress: impl FnMut(String),
    mut on_lock: impl FnMut(&Path, &'static str) -> io::Result<bool>,
) -> Result<Vec<String>, Vec<String>> {
    let errors = |e: io::Error| vec![e.to_string()];
    let parent = if parent.is_absolute() && parent.file_name().is_none() {
        fs::canonicalize(parent)
    } else {
        prepare(parent, &[])
    }
    .map_err(errors)?;
    let mut items: Vec<Move> = Vec::new();
    for entry in entries {
        cancelled(cancel).map_err(errors)?;
        let src = prepare(&entry.src, &[]).map_err(errors)?;
        let dst = parent.join(&entry.name);
        if under(&parent, &src)
            || under(&src, &dst)
            || items
                .iter()
                .any(|x| under(&x.src, &src) || under(&src, &x.src))
        {
            return Err(vec![format!(
                "源目录相互重叠或与目标重叠：{}",
                src.display()
            )]);
        }
        if super::exists_any(&dst) {
            return Err(vec![format!("目标已存在：{}", dst.display())]);
        }
        items.push(Move {
            id: identity(&src).map_err(errors)?,
            src,
            dst,
            is_dir: entry.is_dir,
            published: None,
            saved: None,
            linked: false,
            manifest: Vec::new(),
        });
    }
    let stage = new_stage(&parent).map_err(errors)?;
    for (index, item) in items.iter_mut().enumerate() {
        progress(format!(
            "复制 {}/{}：{}",
            index + 1,
            entries.len(),
            item.src.display()
        ));
        let payload = stage.join(index.to_string());
        let result = retry_lock(item, "复制", cancel, &mut on_lock, |retry| {
            if retry && super::exists_any(&payload) {
                remove(&payload)?;
            }
            copy_tree(&item.src, &payload, cancel)
        });
        match result {
            Ok(manifest) => item.manifest = manifest,
            Err(e) => {
                let mut notes = vec![format!(
                    "复制失败，所有源均未修改：{}：{e}",
                    item.src.display()
                )];
                clean_stage(&stage, &mut notes);
                return Err(notes);
            }
        }
    }
    let attempt = (|| -> io::Result<()> {
        for (index, item) in items.iter_mut().enumerate() {
            cancelled(cancel)?;
            let payload = stage.join(index.to_string());
            let copied_id = identity(&payload)?;
            rename(&payload, &item.dst)?;
            item.published = Some(copied_id);
        }
        for item in &mut items {
            cancelled(cancel)?;
            progress(format!("核对并创建链接：{}", item.src.display()));
            if identity(&prepare(&item.src, &[])?)? != item.id
                || manifest(&item.src, cancel)? != item.manifest
            {
                return Err(io::Error::other(format!(
                    "源在复制期间有变动：{}",
                    item.src.display()
                )));
            }
            let hold = new_stage(item.src.parent().unwrap())?;
            let saved = hold.join("original");
            if let Err(e) = retry_lock(item, "移开源", cancel, &mut on_lock, |retry| {
                if retry && manifest(&item.src, cancel)? != item.manifest {
                    return Err(io::Error::other("源在等待解除占用时有变动"));
                }
                rename(&item.src, &saved)
            }) {
                let _ = fs::remove_dir(&hold);
                return Err(io::Error::other(format!(
                    "无法移开源 {}：{e}",
                    item.src.display()
                )));
            }
            item.saved = Some(saved);
            let target = super::relative_target(item.src.parent().unwrap(), &item.dst)
                .unwrap_or_else(|| item.dst.clone());
            super::create_symlink(&item.src, &target, item.is_dir)?;
            item.linked = true;
        }
        Ok(())
    })();
    if let Err(e) = attempt {
        let mut notes = vec![format!("移动未完成：{e}")];
        let mut recovered = true;
        for item in items.iter_mut().rev() {
            let Some(saved) = &item.saved else { continue };
            let restore = (|| {
                if item.linked {
                    let expected = super::relative_target(item.src.parent().unwrap(), &item.dst)
                        .unwrap_or_else(|| item.dst.clone());
                    if fs::read_link(&item.src)? != expected {
                        return Err(io::Error::other("原位链接已变化"));
                    }
                    super::remove_symlink(&item.src)?;
                }
                rename(saved, &item.src)
            })();
            if let Err(e) = restore {
                recovered = false;
                notes.push(format!(
                    "恢复失败：{}；原件在 {}：{e}",
                    item.src.display(),
                    saved.display()
                ));
            } else {
                let _ = fs::remove_dir(saved.parent().unwrap());
            }
        }
        if recovered {
            for item in &items {
                if let Some(id) = item.published {
                    let cleanup = prepare(&item.dst, &[]).and_then(|p| {
                        if identity(&p)? != id {
                            return Err(io::Error::other("目标身份已变化"));
                        }
                        remove(&p)
                    });
                    if let Err(e) = cleanup {
                        notes.push(format!("无法清理目标副本 {}：{e}", item.dst.display()));
                    }
                }
            }
            notes.push("源文件未删除，已恢复原位。".into());
            clean_stage(&stage, &mut notes);
        } else {
            notes.push(format!("已保留目标副本和暂存目录：{}", stage.display()));
        }
        return Err(notes);
    }
    let mut notes = Vec::new();
    // 所有目标和链接就绪后，才清理源侧暂存的原件。
    for item in &items {
        if let Some(saved) = &item.saved {
            clean_stage(saved.parent().unwrap(), &mut notes);
        }
    }
    clean_stage(&stage, &mut notes);
    Ok(notes)
}

/// 每个阶段最多解锁重试一次，取消则交给整批回退。
fn retry_lock<T>(
    item: &Move,
    stage: &'static str,
    cancel: &AtomicBool,
    on_lock: &mut impl FnMut(&Path, &'static str) -> io::Result<bool>,
    mut operation: impl FnMut(bool) -> io::Result<T>,
) -> io::Result<T> {
    match operation(false) {
        Err(e) if is_lock_error(&e) => {
            cancelled(cancel)?;
            if identity(&prepare(&item.src, &[])?)? != item.id {
                return Err(io::Error::other("源已变化"));
            }
            if !on_lock(&item.src, stage)? {
                return Err(e);
            }
            cancelled(cancel)?;
            if identity(&prepare(&item.src, &[])?)? != item.id {
                return Err(io::Error::other("源已变化"));
            }
            operation(true)
        }
        other => other,
    }
}

struct Move {
    src: PathBuf,
    dst: PathBuf,
    id: u128,
    is_dir: bool,
    published: Option<u128>,
    saved: Option<PathBuf>,
    linked: bool,
    manifest: Vec<Stamp>,
}

fn under(path: &Path, root: &Path) -> bool {
    appdir_core::path::is_within(&root.to_string_lossy(), &path.to_string_lossy())
}

fn remove(path: &Path) -> io::Result<()> {
    if fs::symlink_metadata(path)?.is_dir() {
        fs::remove_dir_all(path)
    } else {
        fs::remove_file(path)
    }
}

fn clean_stage(path: &Path, notes: &mut Vec<String>) {
    if let Err(e) = fs::remove_dir_all(path) {
        notes.push(format!("未能清理暂存目录 {}：{e}", path.display()));
    }
}

fn new_stage(parent: &Path) -> io::Result<PathBuf> {
    static NEXT: AtomicU64 = AtomicU64::new(0);
    for _ in 0..100 {
        let path = parent.join(format!(
            ".appdir-move-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        match fs::create_dir(&path) {
            Ok(()) => return Ok(path),
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(e),
        }
    }
    Err(io::Error::other("无法创建独占临时目录"))
}

#[derive(PartialEq, Eq, PartialOrd, Ord)]
struct Stamp(PathBuf, bool, u64, u64, u64);

fn copy_tree(src: &Path, dst: &Path, cancel: &AtomicBool) -> io::Result<Vec<Stamp>> {
    walk(src, Some(dst), cancel)
}

fn manifest(src: &Path, cancel: &AtomicBool) -> io::Result<Vec<Stamp>> {
    walk(src, None, cancel)
}

fn walk(root: &Path, output: Option<&Path>, cancel: &AtomicBool) -> io::Result<Vec<Stamp>> {
    let mut pending = vec![root.to_owned()];
    let mut stamps = Vec::new();
    while let Some(src) = pending.pop() {
        cancelled(cancel)?;
        let meta = fs::symlink_metadata(&src)?;
        if meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
            return Err(io::Error::other(format!(
                "跨盘复制不进入重解析点：{}",
                src.display()
            )));
        }
        let rel = src.strip_prefix(root).unwrap();
        stamps.push(Stamp(
            rel.to_owned(),
            meta.is_dir(),
            meta.file_size(),
            meta.last_write_time(),
            meta.creation_time(),
        ));
        let dst = output.map(|base| {
            if rel.as_os_str().is_empty() {
                base.to_owned()
            } else {
                base.join(rel)
            }
        });
        if meta.is_dir() {
            if let Some(dst) = dst {
                fs::create_dir(&dst)?;
            }
            for entry in fs::read_dir(&src)? {
                pending.push(entry?.path());
            }
        } else if let Some(dst) = dst {
            let (a, b) = (to_wide(&src), to_wide(&dst));
            if unsafe { CopyFileW(a.as_ptr(), b.as_ptr(), 1) } == 0 {
                return Err(io::Error::last_os_error());
            }
        }
    }
    stamps.sort_unstable();
    Ok(stamps)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::windows::fs::OpenOptionsExt;

    #[test]
    fn second_copy_fails_without_touching_either_source() {
        let root = new_stage(&std::env::temp_dir()).unwrap();
        let first = root.join("first.txt");
        let second = root.join("second.txt");
        let dest = root.join("dest");
        fs::create_dir(&dest).unwrap();
        fs::write(&first, "first").unwrap();
        fs::write(&second, "second").unwrap();
        let lock = fs::OpenOptions::new()
            .read(true)
            .share_mode(0)
            .open(&second)
            .unwrap();
        let entries = [
            super::super::Entry {
                src: first.clone(),
                name: "first.txt".into(),
                is_dir: false,
            },
            super::super::Entry {
                src: second.clone(),
                name: "second.txt".into(),
                is_dir: false,
            },
        ];
        let result = run_batch(
            &entries,
            &dest,
            &AtomicBool::new(false),
            |_| {},
            |_, _| Ok(false),
        );
        drop(lock);
        let intact = fs::read_to_string(&first).unwrap() == "first"
            && fs::read_to_string(&second).unwrap() == "second";
        let empty = fs::read_dir(&dest).unwrap().next().is_none();
        fs::remove_dir_all(&root).unwrap();
        assert!(result.is_err() && intact && empty);
    }

    #[test]
    fn approved_retry_retries_the_failed_operation_once() {
        let root = new_stage(&std::env::temp_dir()).unwrap();
        let src = root.join("source.txt");
        fs::write(&src, "source").unwrap();
        let src = prepare(&src, &[]).unwrap();
        let item = Move {
            id: identity(&src).unwrap(),
            src,
            dst: root.join("target.txt"),
            is_dir: false,
            published: None,
            saved: None,
            linked: false,
            manifest: Vec::new(),
        };
        let mut asked = 0;
        let mut attempts = 0;
        let result = retry_lock(
            &item,
            "复制",
            &AtomicBool::new(false),
            &mut |path, stage| {
                assert_eq!(path, item.src);
                assert_eq!(stage, "复制");
                asked += 1;
                Ok(true)
            },
            |retry| {
                attempts += 1;
                if retry {
                    Ok(())
                } else {
                    Err(io::Error::from_raw_os_error(32))
                }
            },
        );
        fs::remove_dir_all(root).unwrap();
        assert!(result.is_ok());
        assert_eq!((asked, attempts), (1, 2));
    }

    #[test]
    fn late_target_conflict_rolls_back_other_published_copy() {
        let root = new_stage(&std::env::temp_dir()).unwrap();
        let first = root.join("first.txt");
        let second = root.join("second.txt");
        let dest = root.join("dest");
        fs::create_dir(&dest).unwrap();
        fs::write(&first, "first").unwrap();
        fs::write(&second, "second").unwrap();
        let entries = [
            super::super::Entry {
                src: first.clone(),
                name: "first.txt".into(),
                is_dir: false,
            },
            super::super::Entry {
                src: second.clone(),
                name: "second.txt".into(),
                is_dir: false,
            },
        ];
        let result = run_batch(
            &entries,
            &dest,
            &AtomicBool::new(false),
            |s| {
                if s.starts_with("复制 2/") {
                    fs::write(dest.join("second.txt"), "existing").unwrap();
                }
            },
            |_, _| Ok(false),
        );
        let intact = first.exists()
            && second.exists()
            && !dest.join("first.txt").exists()
            && fs::read_to_string(dest.join("second.txt")).unwrap() == "existing";
        fs::remove_dir_all(&root).unwrap();
        assert!(result.is_err() && intact);
    }
}
