//! 「注册表账本」页签。

use crate::App;
use appdir_core::{regcheck, timefmt};
use eframe::egui;

impl App {
    pub(crate) fn ui_reg_ledger(&mut self, ui: &mut egui::Ui) {
        if let Some(app_id) = self.reg_selected {
            self.ui_reg_detail(ui, app_id);
        } else {
            self.ui_reg_list(ui);
        }
    }

    pub(crate) fn reload_reg_apps(&mut self) {
        self.reg_apps.clear();
        self.reg_selected = None;
        self.reg_rows.clear();
        let Some(db) = &self.db else { return };
        match db.reg_apps() {
            Ok(a) => self.reg_apps = a,
            Err(e) => self.status = format!("读取注册表账本失败: {e}"),
        }
    }

    /// 打开某 exe 的注册表明细; 顺带静默清理注册表中已不存在的值条目
    /// (op=set 且当前查不到该键值 -> 视为失效, 直接从账本删除)。
    fn open_reg_detail(&mut self, app_id: i64) {
        self.reg_selected = Some(app_id);
        self.reload_reg_rows(app_id);
    }

    fn reload_reg_rows(&mut self, app_id: i64) {
        self.reg_rows.clear();
        let Some(db) = &self.db else { return };
        let rows = match db.reg_events_of_app(app_id) {
            Ok(r) => r,
            Err(e) => {
                self.status = format!("读取注册表记录失败: {e}");
                return;
            }
        };
        let stale: Vec<i64> = rows
            .iter()
            .filter(|r| r.op == "set" && !regcheck::value_exists(&r.key_path, &r.value_name))
            .map(|r| r.reg_id)
            .collect();
        if !stale.is_empty() {
            match db.reg_delete_ids(&stale) {
                Ok(n) if n > 0 => self.status = format!("已静默清理 {n} 条注册表中已不存在的条目"),
                Ok(_) => {}
                Err(e) => self.status = format!("清理失效条目失败: {e}"),
            }
        }
        self.reg_rows = rows.into_iter().filter(|r| !stale.contains(&r.reg_id)).collect();
    }

    fn ui_reg_list(&mut self, ui: &mut egui::Ui) {
        let total: i64 = self.reg_apps.iter().map(|a| a.event_count).sum();
        ui.heading(format!(
            "注册表账本: {} 个程序, 共 {total} 条记录",
            self.reg_apps.len()
        ));
        ui.label("只收录目录账本中已知 exe 的注册表写入 (需在设置中开启注册表监视并重启 core)。点击查看可静默清理已失效条目。");
        ui.add_space(8.0);
        egui::ScrollArea::vertical()
            .auto_shrink([false, false])
            .show(ui, |ui| {
                for a in self.reg_apps.clone() {
                    ui.horizontal(|ui| {
                        if ui.button("查看").clicked() {
                            self.open_reg_detail(a.app_id);
                        }
                        ui.label(format!("{}  ({} 条)", a.exe_name, a.event_count));
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            ui.small(&a.exe_path);
                        });
                    });
                    ui.separator();
                }
            });
    }

    fn ui_reg_detail(&mut self, ui: &mut egui::Ui, app_id: i64) {
        if ui.button("← 返回").clicked() {
            self.reg_selected = None;
            return;
        }
        ui.add_space(4.0);
        if let Some(a) = self.reg_apps.iter().find(|a| a.app_id == app_id) {
            ui.heading(format!("{} 的注册表记录 ({} 条)", a.exe_name, a.event_count));
            ui.small(&a.exe_path);
        }
        ui.add_space(4.0);
        ui.horizontal(|ui| {
            if ui.button("刷新").clicked() {
                self.open_reg_detail(app_id);
            }
            if ui.button("清空该程序记录").clicked() {
                let res = self.db.as_ref().map(|db| db.reg_delete_app(app_id));
                match res {
                    Some(Ok(n)) => self.status = format!("已清空 {n} 条记录"),
                    Some(Err(e)) => self.status = format!("清空失败: {e}"),
                    None => {}
                }
                self.reload_reg_apps();
                return;
            }
        });
        ui.add_space(4.0);
        egui::ScrollArea::vertical()
            .auto_shrink([false, false])
            .show(ui, |ui| {
                for r in self.reg_rows.clone() {
                    ui.horizontal(|ui| {
                        ui.monospace(format!(
                            "[{}] {}{}",
                            if r.op == "set" { "写" } else { "删值" },
                            r.key_path,
                            if r.value_name.is_empty() {
                                String::new()
                            } else {
                                format!("\\{}", r.value_name)
                            },
                        ));
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            if ui.small("删除").clicked() {
                                let res = self.db.as_ref().map(|db| db.reg_delete_ids(&[r.reg_id]));
                                match res {
                                    Some(Ok(n)) if n > 0 => {
                                        self.reg_rows.retain(|x| x.reg_id != r.reg_id);
                                    }
                                    Some(Ok(_)) => {}
                                    Some(Err(e)) => self.status = format!("删除失败: {e}"),
                                    None => {}
                                }
                            }
                            ui.small(timefmt::format_local(r.event_at_ms));
                        });
                    });
                }
            });
    }
}
