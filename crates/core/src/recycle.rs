//! 单目标回收：Shell 如果不打算回收，在删除前回调中拒绝操作。

use std::{cell::Cell, io, os::windows::ffi::OsStrExt, path::Path, rc::Rc};
use windows::{
    core::{implement, Error, HRESULT, PCWSTR},
    Win32::{
        Foundation::E_ABORT,
        System::Com::{
            CoCreateInstance, CoInitializeEx, CoUninitialize, CLSCTX_INPROC_SERVER,
            COINIT_APARTMENTTHREADED,
        },
        UI::Shell::{
            FileOperation, IFileOperation, IFileOperationProgressSink,
            IFileOperationProgressSink_Impl, IShellItem, SHCreateItemFromParsingName,
            FOFX_EARLYFAILURE, FOFX_RECYCLEONDELETE, FOF_NOERRORUI, FOF_NO_CONNECTED_ELEMENTS,
            FOF_SILENT, TSF_DELETE_RECYCLE_IF_POSSIBLE,
        },
    },
};

#[derive(Default)]
struct Outcome {
    rejected: Cell<bool>,
    result: Cell<Option<(HRESULT, bool)>>,
}

#[implement(IFileOperationProgressSink)]
struct Sink(Rc<Outcome>);

impl IFileOperationProgressSink_Impl for Sink_Impl {
    fn PreDeleteItem(&self, flags: u32, _: Option<&IShellItem>) -> windows::core::Result<()> {
        if flags & TSF_DELETE_RECYCLE_IF_POSSIBLE.0 as u32 == 0 {
            self.0.rejected.set(true);
            return Err(Error::from_hresult(E_ABORT));
        }
        Ok(())
    }
    fn PostDeleteItem(
        &self,
        _: u32,
        _: Option<&IShellItem>,
        status: HRESULT,
        recycled: Option<&IShellItem>,
    ) -> windows::core::Result<()> {
        self.0.result.set(Some((status, recycled.is_some())));
        Ok(())
    }
    fn StartOperations(&self) -> windows::core::Result<()> {
        Ok(())
    }
    fn FinishOperations(&self, _: HRESULT) -> windows::core::Result<()> {
        Ok(())
    }
    fn PreRenameItem(
        &self,
        _: u32,
        _: Option<&IShellItem>,
        _: &PCWSTR,
    ) -> windows::core::Result<()> {
        Ok(())
    }
    fn PostRenameItem(
        &self,
        _: u32,
        _: Option<&IShellItem>,
        _: &PCWSTR,
        _: HRESULT,
        _: Option<&IShellItem>,
    ) -> windows::core::Result<()> {
        Ok(())
    }
    fn PreMoveItem(
        &self,
        _: u32,
        _: Option<&IShellItem>,
        _: Option<&IShellItem>,
        _: &PCWSTR,
    ) -> windows::core::Result<()> {
        Ok(())
    }
    fn PostMoveItem(
        &self,
        _: u32,
        _: Option<&IShellItem>,
        _: Option<&IShellItem>,
        _: &PCWSTR,
        _: HRESULT,
        _: Option<&IShellItem>,
    ) -> windows::core::Result<()> {
        Ok(())
    }
    fn PreCopyItem(
        &self,
        _: u32,
        _: Option<&IShellItem>,
        _: Option<&IShellItem>,
        _: &PCWSTR,
    ) -> windows::core::Result<()> {
        Ok(())
    }
    fn PostCopyItem(
        &self,
        _: u32,
        _: Option<&IShellItem>,
        _: Option<&IShellItem>,
        _: &PCWSTR,
        _: HRESULT,
        _: Option<&IShellItem>,
    ) -> windows::core::Result<()> {
        Ok(())
    }
    fn PreNewItem(&self, _: u32, _: Option<&IShellItem>, _: &PCWSTR) -> windows::core::Result<()> {
        Ok(())
    }
    fn PostNewItem(
        &self,
        _: u32,
        _: Option<&IShellItem>,
        _: &PCWSTR,
        _: &PCWSTR,
        _: u32,
        _: HRESULT,
        _: Option<&IShellItem>,
    ) -> windows::core::Result<()> {
        Ok(())
    }
    fn UpdateProgress(&self, _: u32, _: u32) -> windows::core::Result<()> {
        Ok(())
    }
    fn ResetTimer(&self) -> windows::core::Result<()> {
        Ok(())
    }
    fn PauseTimer(&self) -> windows::core::Result<()> {
        Ok(())
    }
    fn ResumeTimer(&self) -> windows::core::Result<()> {
        Ok(())
    }
}

struct Apartment;
impl Drop for Apartment {
    fn drop(&mut self) {
        unsafe { CoUninitialize() };
    }
}

fn io_error(e: Error) -> io::Error {
    let code = e.code().0 as u32;
    match code {
        0x80270027 | 0x80270028 => io::Error::from_raw_os_error(32), // COPYENGINE_E_SHARING_VIOLATION_SRC/DEST
        0x80070000..=0x8007ffff => io::Error::from_raw_os_error((code & 0xffff) as i32),
        _ => io::Error::other(format!("Windows 回收失败：{e}")),
    }
}

pub(crate) fn send(path: &Path) -> io::Result<()> {
    unsafe {
        CoInitializeEx(None, COINIT_APARTMENTTHREADED)
            .ok()
            .map_err(io_error)?;
        let _apartment = Apartment;
        // Shell 以普通 DOS 路径解析。解析后检查对象身份，防止异常拼写指向另一对象。
        let prefix: Vec<_> = r"\\?\".encode_utf16().collect();
        let wide: Vec<_> = path.as_os_str().encode_wide().collect();
        let shell: Vec<_> = wide
            .strip_prefix(&prefix[..])
            .unwrap_or(&wide)
            .iter()
            .copied()
            .chain([0])
            .collect();
        let item: IShellItem =
            SHCreateItemFromParsingName(PCWSTR(shell.as_ptr()), None).map_err(io_error)?;
        let parsed = item
            .GetDisplayName(windows::Win32::UI::Shell::SIGDN_FILESYSPATH)
            .map_err(io_error)?;
        let parsed_path = std::path::PathBuf::from(
            <std::ffi::OsString as std::os::windows::ffi::OsStringExt>::from_wide(parsed.as_wide()),
        );
        CoTaskMemFree(Some(parsed.0.cast()));
        if crate::force_delete::identity(&parsed_path)? != crate::force_delete::identity(path)? {
            return Err(io::Error::other("Windows 解析到不同的目标，未执行回收"));
        }
        let operation: IFileOperation =
            CoCreateInstance(&FileOperation, None, CLSCTX_INPROC_SERVER).map_err(io_error)?;
        // 不使用 FOF_NOCONFIRMATION（替用户选「是」）。无错误 UI，且在回调中拒绝永久删除。
        operation
            .SetOperationFlags(
                FOFX_RECYCLEONDELETE
                    | FOFX_EARLYFAILURE
                    | FOF_NOERRORUI
                    | FOF_SILENT
                    | FOF_NO_CONNECTED_ELEMENTS,
            )
            .map_err(io_error)?;
        let outcome = Rc::new(Outcome::default());
        let sink: IFileOperationProgressSink = Sink(outcome.clone()).into();
        operation.DeleteItem(&item, &sink).map_err(io_error)?;
        let run = operation.PerformOperations();
        if outcome.rejected.get() {
            return Err(io::Error::other(
                "Windows 不支持将此目录移到回收站，未执行永久删除",
            ));
        }
        if let Some((status, true)) = outcome.result.get() {
            if status.is_ok() {
                return Ok(());
            }
        }
        if let Some((status, _)) = outcome.result.get() {
            status.ok().map_err(io_error)?;
        }
        run.map_err(io_error)?;
        if operation
            .GetAnyOperationsAborted()
            .map_err(io_error)?
            .as_bool()
        {
            return Err(io::Error::other("Windows 取消了回收操作"));
        }
        Err(io::Error::other(
            "Windows 未确认目标已进入回收站，请核对原路径",
        ))
    }
}

use windows::Win32::System::Com::CoTaskMemFree;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejects_non_recycle_callback() {
        let outcome = Rc::new(Outcome::default());
        let sink: IFileOperationProgressSink = Sink(outcome.clone()).into();
        assert!(unsafe { sink.PreDeleteItem(0, None) }.is_err());
        assert!(outcome.rejected.get());
    }

    #[test]
    fn windows_keeps_locked_test_directory() {
        use std::os::windows::fs::OpenOptionsExt;
        let root = std::env::current_exe()
            .unwrap()
            .parent()
            .unwrap()
            .join(format!("appdir-recycle-locked-{}", std::process::id()));
        std::fs::create_dir(&root).unwrap();
        let handle = std::fs::OpenOptions::new()
            .read(true)
            .share_mode(3)
            .custom_flags(0x02000000)
            .open(&root)
            .unwrap();
        let result = send(&std::fs::canonicalize(&root).unwrap());
        let retained = root.exists();
        drop(handle);
        if retained {
            std::fs::remove_dir(&root).unwrap();
        }
        let error = result.unwrap_err();
        assert!(retained);
        assert!(
            crate::force_delete::is_lock_error(&error),
            "无法识别回收站占用：{error}"
        );
    }

    #[test]
    #[ignore = "Windows 实机测试，会在回收站留下一个专用空目录"]
    fn windows_recycles_test_directory() {
        let root = std::env::current_exe()
            .unwrap()
            .parent()
            .unwrap()
            .join(format!("appdir-recycle-smoke-{}", std::process::id()));
        std::fs::create_dir(&root).unwrap();
        let path = root.display().to_string();
        let monitor = root.parent().unwrap().display().to_string();
        let now = crate::timefmt::now_ms();
        let db = crate::Db::in_memory().unwrap();
        db.add_root(&monitor, now).unwrap();
        db.insert_or_reregister(&crate::DirCreateRecord {
            directory_path: path.clone(),
            monitor_root: monitor,
            exe_path: r"C:\appdir-test\setup.exe".into(),
            exe_name: "setup.exe".into(),
            creator_pid: 1,
            created_at_ms: now,
            observed_at_ms: now,
            capture_source: crate::SourceKind::Sim,
            attribution_confidence: "sim".into(),
        })
        .unwrap();
        let candidate = crate::clean::verify(&db, &path, None, &[]).unwrap();
        let opts = crate::CleanOptions {
            commit: true,
            protected_prefixes: vec![],
        };
        let result = crate::clean_one(&db, &candidate, &opts, now).unwrap();
        if !result.deleted {
            let _ = std::fs::remove_dir(&root);
        }
        assert!(result.deleted, "{}", result.detail);
        assert!(!root.exists());
        assert!(db.dir_by_path(&path).unwrap().is_none());
    }
}
