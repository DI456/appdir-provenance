//! 「监视目录」页签。

use crate::App;
use appdir_core::{path, timefmt};
use eframe::egui;

impl App {
    pub(crate) fn reload_roots(&mut self) {
        self.roots.clear();
        if let Some(db) = &self.db {
            match db.roots() {
                Ok(rs) => self.roots = rs,
                Err(e) => self.status = format!("读取监视目录失败: {e}"),
            }
        }
    }

    pub(crate) fn ui_roots(&mut self, ui: &mut egui::Ui) {
        ui.heading("监视根目录");
        ui.label("后台 appdir-core.exe 只采集这些根目录下的子目录创建事件。");
        ui.add_space(8.0);
        ui.horizontal(|ui| {
            let resp = ui.add(
                egui::TextEdit::singleline(&mut self.new_root)
                    .hint_text("例如 D:\\toss pc")
                    .desired_width(480.0),
            );
            if ui.button("添加").clicked()
                || (resp.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)))
            {
                if let Some(db) = &self.db {
                    match path::normalize(self.new_root.trim()) {
                        Some(abs) if std::fs::metadata(&abs).map(|m| m.is_dir()).unwrap_or(false) => {
                            match db.add_root(&abs, timefmt::now_ms()) {
                                Ok((row, added)) => {
                                    self.status = if added {
                                        format!("已添加: {}", row.path)
                                    } else {
                                        format!("已存在: {}", row.path)
                                    };
                                    self.new_root.clear();
                                    self.reload_roots();
                                }
                                Err(e) => self.status = format!("添加失败: {e}"),
                            }
                        }
                        Some(abs) => self.status = format!("不是可用目录: {abs}"),
                        None => self.status = "请输入存在的绝对目录路径".into(),
                    }
                }
            }
        });
        ui.add_space(8.0);
        egui::ScrollArea::vertical()
            .auto_shrink([false, false])
            .show(ui, |ui| {
                let mut changed = false;
                for r in self.roots.clone() {
                    ui.horizontal(|ui| {
                        let mut enabled = r.enabled;
                        if ui.checkbox(&mut enabled, &r.path).changed() {
                            if let Some(db) = &self.db {
                                match db.set_root_enabled(&r.path, enabled) {
                                    Ok(_) => changed = true,
                                    Err(e) => self.status = format!("切换失败: {e}"),
                                }
                            }
                        }
                        if ui.button("移除").clicked() {
                            if let Some(db) = &self.db {
                                match db.remove_root(&r.path) {
                                    Ok(_) => {
                                        changed = true;
                                        self.status = format!("已移除: {}", r.path);
                                    }
                                    Err(e) => self.status = format!("移除失败: {e}"),
                                }
                            }
                        }
                    });
                }
                if changed {
                    self.reload_roots();
                }
                if self.roots.is_empty() {
                    ui.label("(尚未配置监视根目录)");
                }
            });
    }
}
