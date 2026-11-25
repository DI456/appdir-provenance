//! 「账本总览」页签 UI（按程序 / 按目录 / 按时间 + 明细删除）。

use crate::{App, LedgerView};
use appdir_core::timefmt;
use eframe::egui;

impl App {
    pub(crate) fn ui_ledger(&mut self, ui: &mut egui::Ui) {
        if let Some(app_id) = self.selected {
            self.ui_app_detail(ui, app_id);
        } else if let Some(root) = self.selected_root.clone() {
            self.ui_root_detail(ui, &root);
        } else {
            match self.ledger_view {
                LedgerView::ByApp => self.ui_app_list(ui),
                LedgerView::ByRoot => self.ui_root_list(ui),
                LedgerView::ByTime => self.ui_time_list(ui),
            }
        }
    }

    /// 按时间视图: 全部记录平铺, 无一级菜单。
    fn ui_time_list(&mut self, ui: &mut egui::Ui) {
        self.ui_view_switch(ui);
        ui.add_space(4.0);
        let title = format!(
            "全部目录记录 (按时间倒序, 共 {} 条{})",
            self.results.len(),
            self.stale_suffix()
        );
        self.ui_dir_detail(ui, title, "", true, false);
    }

    fn ui_app_list(&mut self, ui: &mut egui::Ui) {
        let total: usize = self.apps.iter().map(|a| a.dir_count).sum();
        let stale_total: usize = self.apps.iter().map(|a| a.stale_count).sum();
        ui.heading(format!(
            "账本总览: {} 个程序, 累计 {} 条目录记录{}",
            self.apps.len(),
            total,
            if stale_total > 0 {
                format!(" + {stale_total} 条已失效")
            } else {
                String::new()
            }
        ));
        self.ui_view_switch(ui);
        ui.label("按各程序最近一次捕获时间排列（新的在上）。点击某个程序查看它创建的目录并可删除。");
        ui.add_space(8.0);
        egui::ScrollArea::vertical()
            .auto_shrink([false, false])
            .show(ui, |ui| {
                for a in self.apps.clone() {
                    ui.horizontal(|ui| {
                        if ui.button("查看").clicked() {
                            self.open_app(a.app_id, false);
                        }
                        ui.vertical(|ui| {
                            ui.label(format!(
                                "{}  ({} 个目录{})",
                                a.exe_name,
                                a.dir_count,
                                if a.stale_count > 0 {
                                    format!(", {} 条已失效", a.stale_count)
                                } else {
                                    String::new()
                                }
                            ));
                            ui.small(&a.exe_path);
                            if a.last_ms > 0 {
                                ui.small(format!("最近一次: {}", timefmt::format_local(a.last_ms)));
                            }
                        });
                    });
                    ui.separator();
                }
                if self.apps.is_empty() {
                    ui.label("(账本为空; 等 appdir-core 采集到事件后点\"刷新\")");
                }
            });
    }

    /// 总览顶部的分类方式切换开关。切换时立即重建对应列表。
    fn ui_view_switch(&mut self, ui: &mut egui::Ui) {
        let mut want = self.ledger_view;
        ui.horizontal(|ui| {
            ui.label("分类方式:");
            ui.selectable_value(&mut want, LedgerView::ByApp, "按程序 (exe)");
            ui.selectable_value(&mut want, LedgerView::ByRoot, "按目录 (监视根)");
            ui.selectable_value(&mut want, LedgerView::ByTime, "按时间");
        });
        if want != self.ledger_view {
            self.ledger_view = want;
            self.selected = None;
            self.selected_root = None;
            self.results.clear();
            if want == LedgerView::ByTime {
                self.open_time_view(false);
            }
        }
    }

    /// 按监视根分类的总览列表。
    fn ui_root_list(&mut self, ui: &mut egui::Ui) {
        let total: usize = self.root_groups.iter().map(|g| g.dir_count).sum();
        let stale_total: usize = self.root_groups.iter().map(|g| g.stale_count).sum();
        ui.heading(format!(
            "账本总览: {} 个监视目录, 累计 {} 条目录记录{}",
            self.root_groups.len(),
            total,
            if stale_total > 0 {
                format!(" + {stale_total} 条已失效")
            } else {
                String::new()
            }
        ));
        self.ui_view_switch(ui);
        ui.label(
            "按监视目录下最近一次捕获时间排列（新的在上）。点击某个监视目录查看其下捕获到的目录（含创建它的 exe），可勾选删除。",
        );
        ui.add_space(8.0);
        egui::ScrollArea::vertical()
            .auto_shrink([false, false])
            .show(ui, |ui| {
                for g in self.root_groups.clone() {
                    let rows = g.dir_count + g.stale_count;
                    ui.horizontal(|ui| {
                        if ui
                            .add_enabled(rows > 0, egui::Button::new("查看"))
                            .clicked()
                        {
                            self.open_root(&g.root, false);
                        }
                        ui.vertical(|ui| {
                            ui.label(format!(
                                "{}  ({} 个目录{}, {} 个程序)",
                                g.root,
                                g.dir_count,
                                if g.stale_count > 0 {
                                    format!(", {} 条已失效", g.stale_count)
                                } else {
                                    String::new()
                                },
                                g.exe_count
                            ));
                            if g.last_ms > 0 {
                                ui.small(format!(
                                    "最近一次: {}",
                                    timefmt::format_local(g.last_ms)
                                ));
                            }
                        });
                    });
                    ui.separator();
                }
                if self.root_groups.is_empty() {
                    ui.label("(尚未配置监视根目录; 到\"监视目录\"页添加)");
                }
            });
    }

    fn ui_app_detail(&mut self, ui: &mut egui::Ui, app_id: i64) {
        let exe = self
            .apps
            .iter()
            .find(|a| a.app_id == app_id)
            .map(|a| a.exe_path.clone())
            .unwrap_or_default();
        let title = format!(
            "该程序创建的目录 (共 {} 条{})",
            self.results.len(),
            self.stale_suffix()
        );
        self.ui_dir_detail(ui, title, &exe, false, true);
    }

    fn ui_root_detail(&mut self, ui: &mut egui::Ui, root: &str) {
        let title = format!(
            "该监视目录下的目录 (共 {} 条{})",
            self.results.len(),
            self.stale_suffix()
        );
        self.ui_dir_detail(ui, title, root, true, true);
    }

    fn stale_suffix(&self) -> String {
        let gone = self.results.iter().filter(|r| r.gone).count();
        let links = self.results.iter().filter(|r| !r.gone && r.ledger_only).count();
        let mut parts: Vec<String> = Vec::new();
        if gone > 0 {
            parts.push(format!("{gone} 条原目录已不在"));
        }
        if links > 0 {
            parts.push(format!("{links} 条为符号链接"));
        }
        if parts.is_empty() {
            String::new()
        } else {
            format!(", 其中 {}", parts.join("、"))
        }
    }

    /// 明细列表的共用界面; show_exe 为真时每行额外显示创建它的程序。
    fn ui_dir_detail(
        &mut self,
        ui: &mut egui::Ui,
        title: String,
        subtitle: &str,
        show_exe: bool,
        show_back: bool,
    ) {
        if show_back {
            ui.horizontal(|ui| {
                if ui.button("← 返回总览").clicked() {
                    self.back_to_list();
                }
            });
        }
        ui.heading(title);
        if !subtitle.is_empty() {
            ui.monospace(subtitle);
        }
        ui.add_space(6.0);
        ui.horizontal(|ui| {
            if ui.button("全选").clicked() {
                for r in &mut self.results {
                    r.checked = r.checkable();
                }
            }
            if ui.button("全不选").clicked() {
                for r in &mut self.results {
                    r.checked = false;
                }
            }
            let shift = ui.input(|i| i.modifiers.shift);
            let plan = self.selected_delete_plan(shift);
            let (directories, records) = plan.as_ref().map_or((0, 0), |plan| plan.counts());
            let clicked = ui.add_enabled(
                !self.ledger_clean.busy() && (directories > 0 || records > 0),
                egui::Button::new("删除选中"),
            ).on_hover_text("按住 Shift 同时删除被回收目录的账本记录").clicked();
            ui.label(format!("回收 {directories} 个目录 · 删除 {records} 条记录"));
            if clicked {
                if let Some(plan) = plan {
                    self.ledger_clean.start(plan);
                }
            }
        });
        ui.add_space(6.0);
        egui::ScrollArea::vertical()
            .auto_shrink([false, false])
            .show(ui, |ui| {
                for row in &mut self.results {
                    ui.horizontal(|ui| {
                        if row.checkable() {
                            ui.checkbox(&mut row.checked, "");
                        } else {
                            let mut off = false;
                            ui.add_enabled(false, egui::Checkbox::without_text(&mut off))
                                .on_disabled_hover_text(row.candidate.block_text());
                        }
                        ui.vertical(|ui| {
                            if row.gone {
                                ui.label(egui::RichText::new(&row.candidate.directory_path).weak());
                            } else {
                                ui.label(&row.candidate.directory_path);
                            }
                            if show_exe {
                                ui.small(format!("创建者: {}", row.candidate.app_exe_path));
                            }
                            let status_text = if row.gone {
                                "原目录已不在（仅剩账本记录）".to_string()
                            } else if row.ledger_only {
                                format!(
                                    "状态: {}  符号链接，只能清理账本记录",
                                    row.candidate.record_status.as_str()
                                )
                            } else if row.candidate.deletable() {
                                format!("状态: {}  可删除", row.candidate.record_status.as_str())
                            } else {
                                format!(
                                    "状态: {}  不可删除: {}",
                                    row.candidate.record_status.as_str(),
                                    row.candidate.block_text()
                                )
                            };
                            ui.small(format!(
                                "创建于 {}  {}",
                                timefmt::format_local(row.candidate.created_at_ms),
                                status_text
                            ));
                            if row.gone {
                                ui.small("勾选后只能删除账本中的记录，不会影响任何文件");
                            } else if row.ledger_only {
                                ui.small("勾选后只清掉账本记录；链接本身保留不动");
                            }
                        });
                    });
                    ui.separator();
                }
                if self.results.is_empty() {
                    ui.label("(无记录)");
                }
            });
    }
}
