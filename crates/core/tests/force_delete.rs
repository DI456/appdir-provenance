//! Windows 实机冒烟测试：只操作 cargo target 下的独立测试目录。

use appdir_core::force_delete;
use std::{
    fs::{self, OpenOptions},
    io::{self, BufRead, BufReader, Write},
    os::windows::fs::OpenOptionsExt,
    path::PathBuf,
    process::{Child, Command, Stdio},
};

struct Fixture(PathBuf);
impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

struct ChildGuard(Child);
impl Drop for ChildGuard {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

#[test]
fn hold_file_for_smoke_test() {
    let Some(path) = std::env::var_os("APPDIR_TEST_LOCK_FIXTURE") else {
        return;
    };
    let path = PathBuf::from(path);
    let _directory = OpenOptions::new()
        .read(true)
        .share_mode(1 | 2)
        .custom_flags(0x02000000) // FILE_FLAG_BACKUP_SEMANTICS：允许打开目录。
        .open(path.parent().unwrap())
        .unwrap();
    let _file = OpenOptions::new()
        .read(true)
        .share_mode(1)
        .open(path)
        .unwrap();
    println!("APPDIR_TEST_LOCK_READY");
    io::stdout().flush().unwrap();
    let _ = io::stdin().read_line(&mut String::new());
}

#[test]
fn scan_then_remove_only_fixture() {
    let base = PathBuf::from(env!("CARGO_TARGET_TMPDIR"));
    fs::create_dir_all(&base).unwrap();
    let root = base.join(format!("appdir-force-delete-{}", std::process::id()));
    fs::create_dir(&root).unwrap();
    let fixture = Fixture(root);
    let target = fixture.0.join("测试目录");
    fs::create_dir(&target).unwrap();
    let file = target.join("占用.txt");
    fs::write(&file, "测试").unwrap();
    let neighbor = fixture.0.join("测试目录-保留.txt");
    fs::write(&neighbor, "保留").unwrap();
    let child = Command::new(std::env::current_exe().unwrap())
        .args(["--exact", "hold_file_for_smoke_test", "--nocapture"])
        .env("APPDIR_TEST_LOCK_FIXTURE", &file)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut child = ChildGuard(child);
    let stdout = child.0.stdout.take().unwrap();
    let mut reader = BufReader::new(stdout);
    let mut line = String::new();
    loop {
        line.clear();
        assert_ne!(
            reader.read_line(&mut line).unwrap(),
            0,
            "占用测试子进程没有启动"
        );
        if line.contains("APPDIR_TEST_LOCK_READY") {
            break;
        }
    }
    let protected = fs::canonicalize(&file).unwrap();
    assert!(force_delete::delete(&target, &[protected], |_| {}).is_err());
    let path = force_delete::prepare(&target, &[]).unwrap();
    let report = force_delete::scan(&path, &mut |_| {}).unwrap();
    assert!(report
        .holders
        .iter()
        .any(|h| h.pid == child.0.id() && h.path.ends_with("占用.txt")));
    assert!(report
        .holders
        .iter()
        .any(|h| h.pid == child.0.id() && h.path == path));
    assert!(fs::remove_file(&file).is_err(), "只读扫描不能解除占用");
    let closed = force_delete::delete(&target, &[], |_| {}).unwrap();
    assert!(closed > 0);
    assert!(child.0.try_wait().unwrap().is_none());
    assert!(!target.exists());
    assert!(neighbor.exists());
}
