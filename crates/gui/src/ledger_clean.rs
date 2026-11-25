//! 账本清理后台任务。仅在明确占用时暂停并等待用户决定。

use crate::lock_prompt::{self, Choice, Prompt};
use appdir_core::{clean, force_delete, Candidate, CleanOptions, Db};
use eframe::egui;
use std::{
    path::{Path, PathBuf},
    sync::{mpsc, Arc},
    time::{Duration, Instant},
};

#[derive(Default)]
pub(crate) struct State {
    rx: Option<mpsc::Receiver<Message>>,
    prompt: Option<Prompt>,
    current: String,
    started: Option<Instant>,
}

enum Message {
    Progress(String),
    Locked(Prompt),
    Done(String),
}

pub(crate) struct Plan {
    pub db: Arc<Db>,
    pub live: Vec<Candidate>,
    pub record_only: Vec<(Candidate, RecordOnlyKind)>,
    pub remove_record: bool,
    pub config: PathBuf,
    pub ledger: PathBuf,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum RecordOnlyKind {
    Missing,
    Link,
}

impl RecordOnlyKind {
    pub fn at(path: &Path) -> Option<Self> {
        use std::os::windows::fs::MetadataExt;
        match path.symlink_metadata() {
            Ok(meta) if meta.file_attributes() & appdir_core::winfile::FILE_ATTRIBUTE_REPARSE_POINT != 0 => Some(Self::Link),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Some(Self::Missing),
            _ => None,
        }
    }
}

impl Plan {
    pub fn counts(&self) -> (usize, usize) {
        let live = self.live.len();
        (live, self.record_only.len() + if self.remove_record { live } else { 0 })
    }
}

impl State {
    pub fn busy(&self) -> bool {
        self.rx.is_some()
    }

    pub fn start(&mut self, plan: Plan) {
        let (tx, rx) = mpsc::channel();
        self.rx = Some(rx);
        self.started = Some(Instant::now());
        self.current = "正在启动账本清理…".into();
        std::thread::spawn(move || {
            let mut parts = Vec::new();
            let mut removed_records = 0;
            for (item, kind) in &plan.record_only {
                if RecordOnlyKind::at(Path::new(&item.directory_path)) != Some(*kind) {
                    parts.push(format!("目录状态已变化，已跳过：{}", item.directory_path));
                    continue;
                }
                match plan.db.delete_cleaned_record(item.directory_id, &item.directory_path, item.created_at_ms) {
                    Ok(true) => removed_records += 1,
                    Ok(false) => parts.push(format!("账本记录已变化，已跳过：{}", item.directory_path)),
                    Err(e) => parts.push(format!("删除账本记录失败：{}：{e}", item.directory_path)),
                }
            }
            if removed_records > 0 {
                parts.push(format!("仅删除账本记录 {removed_records} 条"));
            }
            if !plan.live.is_empty() {
                let protected = force_delete::protected_paths(&plan.config, &plan.ledger);
                let opts = CleanOptions {
                    commit: true,
                    protected_prefixes: protected.iter().map(|p| p.display().to_string()).collect(),
                };
                let mut deleted = 0;
                let mut not_deleted = Vec::new();
                for (index, item) in plan.live.iter().enumerate() {
                    let progress = |text| {
                        let _ = tx.send(Message::Progress(format!(
                            "{}/{} · {text}",
                            index + 1,
                            plan.live.len()
                        )));
                    };
                    progress(format!("正在清理 {}", item.directory_path));
                    if let Err(e) = force_delete::prepare(
                        std::path::Path::new(&item.directory_path),
                        &protected,
                    ) {
                        not_deleted.push(format!("{}：{e}", item.directory_path));
                        continue;
                    }
                    let result = clean::clean_one_interactive(
                        &plan.db,
                        item,
                        &opts,
                        &protected,
                        if plan.remove_record { clean::CleanRecord::Remove } else { clean::CleanRecord::KeepMissing },
                        appdir_core::timefmt::now_ms(),
                        |path, error| {
                            let request = |prompt| {
                                let _ = tx.send(Message::Locked(prompt));
                            };
                            let choice = if force_delete::is_lock_error(error) {
                                lock_prompt::resolve(
                                    path,
                                    &protected,
                                    "移到回收站",
                                    true,
                                    &progress,
                                    request,
                                )?
                            } else {
                                lock_prompt::confirm_permanent(path, error, request)
                            };
                            Ok(match choice {
                                Choice::Retry => clean::CleanChoice::RetryRecycle,
                                Choice::Force => clean::CleanChoice::PermanentlyDelete,
                                Choice::Cancel => clean::CleanChoice::Skip,
                            })
                        },
                        &progress,
                    );
                    match result {
                        Ok(action) if action.deleted => {
                            deleted += 1;
                            if action.detail.contains('；') {
                                parts.push(format!("{}：{}", item.directory_path, action.detail));
                            }
                        }
                        other => {
                            let detail = match other {
                                Ok(a) => a.detail,
                                Err(e) => e.to_string(),
                            };
                            not_deleted.push(format!("{}：{detail}", item.directory_path));
                        }
                    }
                }
                parts.push(format!(
                    "删除目录 {deleted} 个，未完成 {} 个",
                    not_deleted.len()
                ));
                if !not_deleted.is_empty() {
                    parts.push(not_deleted.join("；"));
                }
            }
            let _ = tx.send(Message::Done(parts.join("；")));
        });
    }

    pub fn poll(&mut self, ctx: &egui::Context) -> Option<String> {
        let rx = self.rx.as_ref()?;
        let mut result = None;
        loop {
            match rx.try_recv() {
                Ok(Message::Progress(s)) => self.current = s,
                Ok(Message::Locked(prompt)) => {
                    self.current = "等待确认如何处理占用…".into();
                    self.prompt = Some(prompt);
                }
                Ok(Message::Done(s)) => {
                    result = Some(s);
                    break;
                }
                Err(mpsc::TryRecvError::Disconnected) => {
                    result = Some("账本清理后台任务异常结束".into());
                    break;
                }
                Err(mpsc::TryRecvError::Empty) => break,
            }
        }
        if result.is_some() {
            self.rx = None;
            self.started = None;
            self.prompt = None;
        } else {
            ctx.request_repaint_after(Duration::from_millis(120));
        }
        result
    }

    pub fn status(&self) -> Option<String> {
        self.started.map(|start| {
            format!(
                "{}（{:.1} 秒）",
                self.current,
                start.elapsed().as_secs_f32()
            )
        })
    }

    pub fn show_prompt(&mut self, ctx: &egui::Context) {
        lock_prompt::show(ctx, "ledger-clean-lock", &mut self.prompt);
    }
}
