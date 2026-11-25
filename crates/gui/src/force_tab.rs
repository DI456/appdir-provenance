//! 强力删除页：目标列表、确认弹窗与后台任务进度。

mod clipboard;

use appdir_core::force_delete;
use eframe::egui;
use std::{
    path::PathBuf,
    sync::mpsc,
    time::{Duration, Instant},
};

#[derive(Default)]
pub struct State {
    targets: Vec<PathBuf>,
    confirmation: bool,
    worker: Option<mpsc::Receiver<Message>>,
    started: Option<Instant>,
    status: String,
    results: Vec<String>,
}

enum Message {
    Progress(String),
    Result(String),
    Removed(PathBuf),
    Done,
}

impl State {
    fn import(&mut self) {
        self.status = match clipboard::paths() {
            Ok(paths) if paths.is_empty() => "剪贴板没有文件列表或绝对路径。".into(),
            Ok(paths) => {
                let before = self.targets.len();
                for path in paths {
                    if !self.targets.contains(&path) {
                        self.targets.push(path);
                    }
                }
                format!("已导入 {} 项。", self.targets.len() - before)
            }
            Err(e) => format!("读取剪贴板失败：{e}"),
        };
    }

    fn start(&mut self, delete: bool, protected: Vec<PathBuf>, ctx: egui::Context) {
        self.results.clear();
        self.status = "正在启动后台任务…".into();
        self.started = Some(Instant::now());
        let (tx, rx) = mpsc::channel();
        self.worker = Some(rx);
        let targets = self.targets.clone();
        std::thread::spawn(move || {
            let send = |msg| {
                let _ = tx.send(msg);
                ctx.request_repaint();
            };
            for (i, path) in targets.iter().enumerate() {
                let label = path.display();
                let mut progress = |stage| {
                    send(Message::Progress(format!(
                        "{}/{}  {label}\n{stage}",
                        i + 1,
                        targets.len()
                    )))
                };
                if delete {
                    match force_delete::delete(path, &protected, &mut progress) {
                        Ok(n) => {
                            send(Message::Removed(path.clone()));
                            send(Message::Result(format!(
                                "已删除：{label}（关闭 {n} 个句柄）"
                            )));
                        }
                        Err(e) => send(Message::Result(format!("删除未完成：{label}\n{e}"))),
                    }
                } else {
                    match force_delete::prepare(path, &protected)
                        .and_then(|p| force_delete::scan(&p, &mut progress))
                    {
                        Ok(report) => {
                            let count = report.holders.len();
                            let summary = if count == 0 {
                                "未发现有程序占用此项目。".into()
                            } else {
                                format!("发现 {count} 条占用记录，详情见下方。")
                            };
                            let note = if report.inaccessible_processes == 0 {
                                String::new()
                            } else {
                                format!(
                                    "\n有 {} 个进程未能检查，不能排除它们也在占用。",
                                    report.inaccessible_processes
                                )
                            };
                            send(Message::Result(format!("{label}\n{summary}{note}")));
                            for h in report.holders {
                                send(Message::Result(format!(
                                    "PID {} · {}\n{}",
                                    h.pid,
                                    h.image.as_deref().unwrap_or("进程路径不可用"),
                                    h.path.display()
                                )));
                            }
                        }
                        Err(e) => send(Message::Result(format!("检索失败：{label}\n{e}"))),
                    }
                }
            }
            send(Message::Done);
        });
    }

    pub fn poll(&mut self) {
        let Some(rx) = &self.worker else { return };
        loop {
            match rx.try_recv() {
                Ok(Message::Progress(s)) => self.status = s,
                Ok(Message::Result(s)) => self.results.push(s),
                Ok(Message::Removed(path)) => self.targets.retain(|p| p != &path),
                Ok(Message::Done) => {
                    self.worker = None;
                    self.started = None;
                    self.status = "任务结束，请查看逐项结果。".into();
                    break;
                }
                Err(mpsc::TryRecvError::Empty) => break,
                Err(mpsc::TryRecvError::Disconnected) => {
                    self.worker = None;
                    self.started = None;
                    self.status = "后台任务异常退出；请核对目标状态。".into();
                    break;
                }
            }
        }
    }

    pub fn ui(&mut self, ui: &mut egui::Ui, config: &std::path::Path, ledger: &std::path::Path) {
        let active = self.worker.is_some();
        if !active && !self.confirmation {
            // egui-winit 0.28 会吞掉 Ctrl+V 的按下事件，只对文本生成 Paste；释放事件仍会到达。
            let paste = ui.input(|i| i.events.iter().any(|e| matches!(e,
                egui::Event::Key { key: egui::Key::V, pressed: false, modifiers, .. } if modifiers.ctrl)));
            if paste {
                self.import();
            }
        }
        ui.heading("强力删除");
        ui.horizontal_wrapped(|ui| {
            ui.label("在资源管理器复制文件或文件夹，再按 Ctrl+V。");
            if ui
                .add_enabled(
                    !active && !self.confirmation,
                    egui::Link::new("从剪贴板导入"),
                )
                .clicked()
            {
                self.import();
            }
        });
        ui.label(format!("待处理：{} 项", self.targets.len()));
        let mut remove = None;
        egui::ScrollArea::vertical()
            .id_source("force_targets")
            .max_height((ui.available_height() * 0.36).clamp(72.0, 200.0))
            .show(ui, |ui| {
                if self.targets.is_empty() {
                    ui.weak("列表为空");
                }
                for (index, path) in self.targets.iter().enumerate() {
                    ui.horizontal_top(|ui| {
                        if ui
                            .add_enabled(!active && !self.confirmation, egui::Link::new("移出"))
                            .clicked()
                        {
                            remove = Some(index);
                        }
                        ui.add(egui::Label::new(path.display().to_string()).wrap());
                    });
                }
            });
        if let Some(index) = remove {
            self.targets.remove(index);
        }
        ui.separator();
        let mut search = false;
        ui.horizontal_wrapped(|ui| {
            let enabled = !active && !self.confirmation && !self.targets.is_empty();
            search = ui
                .add_enabled(enabled, egui::Button::new("检索占用"))
                .clicked();
            if ui
                .add_enabled(enabled, egui::Button::new("强力删除"))
                .clicked()
            {
                self.confirmation = true;
            }
        });
        if search {
            self.start(
                false,
                force_delete::protected_paths(config, ledger),
                ui.ctx().clone(),
            );
        }
        if let Some(started) = self.started {
            ui.horizontal(|ui| {
                ui.spinner();
                ui.label(format!("已耗时 {:.1} 秒", started.elapsed().as_secs_f32()));
            });
            ui.ctx().request_repaint_after(Duration::from_millis(150));
        }
        ui.add(egui::Label::new(&self.status).wrap());
        egui::ScrollArea::vertical()
            .id_source("force_results")
            .show(ui, |ui| {
                for result in &self.results {
                    ui.add(egui::Label::new(result).wrap().selectable(true));
                    ui.separator();
                }
            });
        if self.confirmation {
            let mut action = None;
            let width = (ui.ctx().screen_rect().width() - 40.0).clamp(220.0, 560.0);
            egui::Window::new("确认永久删除")
                .collapsible(false)
                .resizable(false)
                .anchor(egui::Align2::CENTER_CENTER, egui::Vec2::ZERO)
                .default_width(width)
                .min_width(width)
                .max_width(width)
                .show(ui.ctx(), |ui| {
                    ui.label("不会备份或移入回收站。遇到共享冲突时，会尝试强行关闭占用句柄。");
                    ui.label(format!("以下 {} 项将被永久删除：", self.targets.len()));
                    egui::ScrollArea::vertical()
                        .max_height(180.0)
                        .show(ui, |ui| {
                            for path in &self.targets {
                                ui.add(egui::Label::new(path.display().to_string()).wrap());
                            }
                        });
                    ui.separator();
                    ui.horizontal(|ui| {
                        if ui.button("取消").clicked() {
                            action = Some(false);
                        }
                        if ui
                            .button(
                                egui::RichText::new("确认永久删除").color(egui::Color32::LIGHT_RED),
                            )
                            .clicked()
                        {
                            action = Some(true);
                        }
                    });
                });
            if let Some(confirm) = action {
                self.confirmation = false;
                if confirm {
                    self.start(
                        true,
                        force_delete::protected_paths(config, ledger),
                        ui.ctx().clone(),
                    );
                }
            }
        }
    }
}
