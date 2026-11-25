//! 移动与账本清理共用的占用确认。扫描和等待决定都在后台线程。

use appdir_core::force_delete;
use eframe::egui;
use std::{
    io,
    path::{Path, PathBuf},
    sync::mpsc,
};

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Choice {
    Cancel,
    Retry,
    Force,
}

pub(crate) struct Prompt {
    path: PathBuf,
    stage: &'static str,
    reason: Reason,
    allow_force: bool,
    answer: mpsc::Sender<Choice>,
}

enum Reason {
    Occupied(io::Result<force_delete::Scan>),
    CannotRecycle(String),
}

pub(crate) fn confirm_permanent(
    path: &Path,
    error: &io::Error,
    request: impl FnOnce(Prompt),
) -> Choice {
    let (answer, reply) = mpsc::channel();
    request(Prompt {
        path: path.to_owned(),
        stage: "移到回收站",
        reason: Reason::CannotRecycle(error.to_string()),
        allow_force: true,
        answer,
    });
    reply.recv().unwrap_or(Choice::Cancel)
}

/// 先显示本次查到的进程，再确认是否解除占用；确认后重新核对目标。
pub(crate) fn resolve(
    path: &Path,
    protected: &[PathBuf],
    stage: &'static str,
    allow_force: bool,
    mut progress: impl FnMut(String),
    request: impl FnOnce(Prompt),
) -> io::Result<Choice> {
    let target = force_delete::prepare(path, protected)?;
    let expected = force_delete::identity(&target)?;
    progress(format!("{stage}遇到占用，正在检索：{}", path.display()));
    let scan = force_delete::scan(&target, &mut progress);
    let (answer, reply) = mpsc::channel();
    request(Prompt {
        path: path.to_owned(),
        stage,
        reason: Reason::Occupied(scan),
        allow_force,
        answer,
    });
    let choice = reply.recv().unwrap_or(Choice::Cancel);
    if choice == Choice::Retry {
        let count = force_delete::unlock(&target, protected, expected, &mut progress)?;
        progress(format!("已关闭 {count} 个占用句柄，正在重试{stage}…"));
    }
    Ok(choice)
}

pub(crate) fn show(ctx: &egui::Context, id: &'static str, state: &mut Option<Prompt>) {
    let Some(prompt) = state.as_ref() else { return };
    let width = (ctx.screen_rect().width() - 38.0).clamp(200.0, 540.0);
    let mut choice = None;
    let mut open = true;
    let occupied = matches!(&prompt.reason, Reason::Occupied(_));
    egui::Window::new(if occupied {
        "发现文件占用"
    } else {
        "无法移到回收站"
    })
    .id(egui::Id::new(id))
    .open(&mut open)
    .anchor(egui::Align2::CENTER_CENTER, egui::Vec2::ZERO)
    .collapsible(false)
    .resizable(false)
    .default_width(width)
    .min_width(width)
    .max_width(width)
    .show(ctx, |ui| {
        if occupied {
            ui.label(format!("{}遇到占用：", prompt.stage));
        }
        ui.add(egui::Label::new(prompt.path.display().to_string()).wrap());
        match &prompt.reason {
            Reason::CannotRecycle(error) => {
                ui.add(egui::Label::new(error).wrap());
            }
            Reason::Occupied(Ok(report)) => {
                if report.holders.is_empty() {
                    ui.label("Windows 报告目标被占用，但未找到具体程序。");
                }
                egui::ScrollArea::vertical()
                    .max_height(180.0)
                    .show(ui, |ui| {
                        for holder in &report.holders {
                            ui.add(
                                egui::Label::new(format!(
                                    "PID {} · {}\n{}",
                                    holder.pid,
                                    holder.image.as_deref().unwrap_or("程序路径不可用"),
                                    holder.path.display()
                                ))
                                .wrap(),
                            );
                        }
                    });
                if report.inaccessible_processes > 0 {
                    ui.weak(format!(
                        "有 {} 个进程未能检查。",
                        report.inaccessible_processes
                    ));
                }
            }
            Reason::Occupied(Err(e)) => {
                ui.add(egui::Label::new(format!("暂时无法列出占用程序：{e}")).wrap());
            }
        }
        ui.separator();
        if prompt.allow_force {
            ui.weak("永久删除不进回收站，也不备份。");
        }
        ui.horizontal_wrapped(|ui| {
            let cancel = if prompt.allow_force {
                "跳过此目录"
            } else {
                "回退本次移动"
            };
            if ui.button(cancel).clicked() {
                choice = Some(Choice::Cancel);
            }
            let retry = if prompt.allow_force {
                "解除占用并移到回收站"
            } else {
                "解除占用并重试移动"
            };
            if occupied && ui.button(retry).clicked() {
                choice = Some(Choice::Retry);
            }
            if prompt.allow_force && ui.button("永久强力删除").clicked() {
                choice = Some(Choice::Force);
            }
        });
    });
    if !open || ctx.input(|i| i.key_pressed(egui::Key::Escape)) {
        choice = Some(Choice::Cancel);
    }
    if let Some(choice) = choice {
        if let Some(prompt) = state.take() {
            let _ = prompt.answer.send(choice);
        }
    }
}
