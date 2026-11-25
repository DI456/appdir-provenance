//! 「设置」页签。

use crate::{startup, App};
use appdir_core::config;
use eframe::egui;
use std::path::PathBuf;

impl App {
    pub(crate) fn ui_settings(&mut self, ui: &mut egui::Ui) {
        ui.heading("设置");
        ui.label(format!("配置文件: {}", self.config_path.display()));
        ui.add_space(8.0);
        ui.label("账本 SQLite 路径 (appdir-core.exe 与本 GUI 共享同一配置):");
        ui.horizontal(|ui| {
            let resp = ui.add(egui::TextEdit::singleline(&mut self.ledger_edit).desired_width(600.0));
            if ui.button("保存并重新打开账本").clicked()
                || (resp.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)))
            {
                let p = PathBuf::from(self.ledger_edit.trim());
                if p.as_os_str().is_empty() {
                    self.status = "路径为空".into();
                } else {
                    self.config.ledger_path = p;
                    match config::save(&self.config_path, &self.config) {
                        Ok(()) => {
                            self.reopen_db();
                            self.status
                                .push_str(" (后台 appdir-core.exe 需重启后使用新路径)");
                        }
                        Err(e) => self.status = format!("保存配置失败: {e}"),
                    }
                }
            }
        });
        ui.add_space(12.0);

        ui.label("注册表监视 (只记录目录账本中已知 exe 的注册表写入; 修改后需重启 appdir-core.exe 生效):");
        let cur = self.config.reg_mode_effective().to_string();
        let mut mode = cur.clone();
        ui.horizontal(|ui| {
            ui.selectable_value(&mut mode, "off".to_string(), "关");
            ui.selectable_value(&mut mode, "cache".to_string(), "cache (5 秒缓存)");
            ui.selectable_value(&mut mode, "instant".to_string(), "instant (高性能)");
        });
        ui.small(match mode.as_str() {
            "cache" => "cache: 事件缓存 5 秒后判定, 可覆盖“注册表先写、目录后建”的安装器。",
            "instant" => "instant: 每条事件立即判定, 未命中目录账本直接丢弃; 内存几乎为零, 但不覆盖目标 exe 尚未建目录的场景。",
            _ => "关: 不启动注册表 ETW 会话 (默认)。",
        });
        if mode != cur {
            self.config.set_reg_mode(&mode);
            match config::save(&self.config_path, &self.config) {
                Ok(()) => {
                    self.status = match mode.as_str() {
                        "cache" => "已开启 cache 模式 (重启 appdir-core.exe 后生效)".into(),
                        "instant" => "已开启 instant 模式 (重启 appdir-core.exe 后生效)".into(),
                        _ => "已关闭注册表监视 (重启 appdir-core.exe 后生效)".into(),
                    };
                }
                Err(e) => self.status = format!("保存配置失败: {e}"),
            }
        }
        ui.add_space(12.0);
        ui.label("开机自启 appdir-core.exe (登录后自动启动后台采集):");
        let mut want = self.startup_checked;
        if ui.checkbox(&mut want, "开机自启").changed() {
            match startup::set_enabled(want) {
                Ok(msg) => {
                    self.startup_checked = startup::is_installed();
                    self.status = msg;
                }
                Err(e) => self.status = format!("设置开机自启失败: {e}"),
            }
        }
        if !self.startup_checked {
            ui.label("提示: ETW 采集需要管理员权限; 若开关以注册表方式启用, ETW 可能拿不到管理员令牌。建议将两个 exe 放同一目录。");
        }
    }
}
