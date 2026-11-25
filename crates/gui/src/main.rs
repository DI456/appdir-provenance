//! appdir-gui.exe - 按需打开的图形界面 (egui/eframe, 纯 Rust)。
//!
//! 职责:
//!   1. 管理监视目录列表 (账本 monitor_roots 表) -> `roots_tab.rs`
//!   2. 设置账本存放路径/备份/注册表模式/自启 -> `settings_tab.rs` + `startup.rs`
//!   3. 账本总览与清理 -> `ledger_tab.rs` + `ledger_data.rs`
//!   4. 注册表账本 -> `reg_tab.rs`
//!   5. 符号链接工具 -> `symlink_tab.rs` + `lock_prompt.rs`
//!
//! 仅调用 appdir-core 现有 API (Db / clean), 不重复实现业务逻辑。

#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use appdir_core::{config, Candidate, Db, MonitorRoot, RegAppSummary, RegRow};
use eframe::egui;
use std::path::PathBuf;

mod fonts;
mod force_tab;
mod ledger_data;
mod ledger_tab;
mod reg_tab;
mod roots_tab;
mod settings_tab;
mod startup;
mod symlink_tab;
mod ledger_clean;
mod lock_prompt;

fn main() -> eframe::Result<()> {
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_inner_size([900.0, 620.0])
            .with_title("appdir 目录溯源"),
        ..Default::default()
    };
    eframe::run_native("appdir-gui", options, Box::new(|cc| Ok(Box::new(App::new(cc)))))
}

#[derive(PartialEq)]
enum Tab {
    Roots,
    Settings,
    Ledger,
    RegLedger,
    Symlink,
    ForceDelete,
}

#[derive(PartialEq, Clone, Copy)]
pub(crate) enum LedgerView {
    ByApp,
    ByRoot,
    ByTime,
}

pub(crate) struct DirRowUi {
    pub(crate) candidate: Candidate,
    pub(crate) checked: bool,
    pub(crate) gone: bool,
    pub(crate) ledger_only: bool,
}

impl DirRowUi {
    pub(crate) fn checkable(&self) -> bool {
        self.ledger_only || self.candidate.deletable()
    }
}

#[derive(Clone)]
pub(crate) struct AppSummary {
    pub app_id: i64,
    pub exe_path: String,
    pub exe_name: String,
    pub dir_count: usize,
    pub stale_count: usize,
    pub last_ms: i64,
}

#[derive(Clone)]
pub(crate) struct RootSummary {
    pub root: String,
    pub dir_count: usize,
    pub stale_count: usize,
    pub exe_count: usize,
    pub last_ms: i64,
}

pub(crate) struct App {
    tab: Tab,
    pub(crate) config_path: PathBuf,
    pub(crate) config: appdir_core::config::AppConfig,
    pub(crate) db: Option<std::sync::Arc<Db>>,
    pub(crate) status: String,

    // roots tab
    pub(crate) new_root: String,
    pub(crate) roots: Vec<MonitorRoot>,

    // settings tab
    pub(crate) ledger_edit: String,
    pub(crate) startup_checked: bool,

    // ledger tab
    pub(crate) apps: Vec<AppSummary>,
    pub(crate) root_groups: Vec<RootSummary>,
    pub(crate) ledger_view: LedgerView,
    pub(crate) selected: Option<i64>,
    pub(crate) selected_root: Option<String>,
    pub(crate) results: Vec<DirRowUi>,

    // registry ledger tab
    pub(crate) reg_apps: Vec<RegAppSummary>,
    pub(crate) reg_selected: Option<i64>,
    pub(crate) reg_rows: Vec<RegRow>,

    last_refresh: std::time::Instant,
    symlink: symlink_tab::SymlinkState,
    force_delete: force_tab::State,
    pub(crate) ledger_clean: ledger_clean::State,
}

impl App {
    fn new(cc: &eframe::CreationContext<'_>) -> Self {
        fonts::install_cjk_fonts(&cc.egui_ctx);
        {
            let mut style = (*cc.egui_ctx.style()).clone();
            for ts in [
                egui::TextStyle::Small,
                egui::TextStyle::Body,
                egui::TextStyle::Button,
                egui::TextStyle::Heading,
                egui::TextStyle::Monospace,
            ] {
                if let Some(f) = style.text_styles.get_mut(&ts) {
                    f.size *= 1.10;
                }
            }
            style.spacing.item_spacing.y = 6.0;
            cc.egui_ctx.set_style(style);
        }
        let exe = std::env::current_exe().unwrap_or_else(|_| PathBuf::from("."));
        let config_path = config::config_path_for_exe(&exe);
        let (config, db, status) = match config::load_or_create(&config_path) {
            Ok(cfg) => match open_db(&cfg.ledger_path) {
                Ok(db) => (cfg, Some(db), String::new()),
                Err(e) => (cfg, None, format!("账本打开失败: {e}")),
            },
            Err(e) => (
                appdir_core::config::AppConfig {
                    version: config::CONFIG_VERSION,
                    ledger_path: config::default_ledger_path(&config_path),
                    registry_monitor: false,
                    reg_mode: "off".into(),
                    reg_prefixes: Vec::new(),
                },
                None,
                format!("配置加载失败: {e}"),
            ),
        };
        let db = db.map(std::sync::Arc::new);
        let ledger_edit = config.ledger_path.display().to_string();
        let mut app = Self {
            tab: Tab::Ledger,
            config_path,
            config,
            db: db.clone(),
            status,
            new_root: String::new(),
            roots: Vec::new(),
            ledger_edit,
            startup_checked: startup::is_installed(),
            apps: Vec::new(),
            root_groups: Vec::new(),
            ledger_view: LedgerView::ByApp,
            selected: None,
            selected_root: None,
            results: Vec::new(),
            reg_apps: Vec::new(),
            reg_selected: None,
            reg_rows: Vec::new(),
            last_refresh: std::time::Instant::now(),
            symlink: symlink_tab::SymlinkState::new(db),
            force_delete: force_tab::State::default(),
            ledger_clean: ledger_clean::State::default(),
        };
        app.reload_roots();
        app.reload_apps();
        app.reload_reg_apps();
        app
    }

    pub(crate) fn reopen_db(&mut self) {
        self.db = None;
        self.roots.clear();
        self.results.clear();
        self.apps.clear();
        match open_db(&self.config.ledger_path) {
            Ok(db) => {
                self.db = Some(std::sync::Arc::new(db));
                self.symlink.set_db(self.db.as_ref().unwrap().clone());
                self.status = format!("账本已切换: {}", self.config.ledger_path.display());
                self.reload_roots();
                self.reload_apps();
            }
            Err(e) => self.status = format!("账本打开失败: {e}"),
        }
    }
}

fn open_db(p: &std::path::Path) -> appdir_core::Result<Db> {
    if let Some(parent) = p.parent() {
        std::fs::create_dir_all(parent)?;
    }
    Db::open(p)
}

impl eframe::App for App {
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        if self.last_refresh.elapsed() >= std::time::Duration::from_secs(2) {
            self.last_refresh = std::time::Instant::now();
            if let Some(id) = self.selected {
                self.open_app(id, true);
            } else if let Some(root) = self.selected_root.clone() {
                self.open_root(&root, true);
            } else if self.ledger_view == LedgerView::ByTime {
                self.open_time_view(true);
            } else {
                self.reload_apps();
            }
            self.reload_roots();
            if self.tab == Tab::RegLedger && self.reg_selected.is_none() {
                self.reload_reg_apps();
            }
        }
        ctx.request_repaint_after(if self.tab == Tab::Symlink && self.symlink.is_busy() {
            std::time::Duration::from_millis(80)
        } else {
            std::time::Duration::from_secs(2)
        });
        self.force_delete.poll();
        self.symlink.poll();
        if let Some(status) = self.ledger_clean.poll(ctx) {
            self.finish_ledger_clean(status);
        }
        egui::TopBottomPanel::top("tabs").show(ctx, |ui| {
            ui.horizontal_wrapped(|ui| {
                ui.selectable_value(&mut self.tab, Tab::Ledger, "账本总览");
                ui.selectable_value(&mut self.tab, Tab::Roots, "监视目录");
                ui.selectable_value(&mut self.tab, Tab::Settings, "设置");
                ui.selectable_value(&mut self.tab, Tab::RegLedger, "注册表账本");
                ui.selectable_value(&mut self.tab, Tab::Symlink, "符号链接");
                ui.selectable_value(&mut self.tab, Tab::ForceDelete, "强力删除");

            });
        });
        egui::TopBottomPanel::bottom("status").show(ctx, |ui| {
            ui.add_space(4.0);
            if let Some(progress) = self.ledger_clean.status() {
                ui.horizontal_wrapped(|ui| {
                    ui.spinner();
                    ui.label(progress);
                });
            } else {
                ui.colored_label(egui::Color32::LIGHT_BLUE, &self.status);
            }
            ui.add_space(4.0);
        });
        egui::CentralPanel::default().show(ctx, |ui| match self.tab {
            Tab::Ledger => self.ui_ledger(ui),
            Tab::Roots => self.ui_roots(ui),
            Tab::Settings => { ui.add_enabled_ui(!self.ledger_clean.busy(), |ui| self.ui_settings(ui)); },
            Tab::RegLedger => self.ui_reg_ledger(ui),
            Tab::ForceDelete => self.force_delete.ui(ui, &self.config_path, &self.config.ledger_path),
            Tab::Symlink => {
                self.symlink.ui(ui, &self.config_path, &self.config.ledger_path);
            }
        });

        self.symlink.show_lock_prompt(ctx);
        self.ledger_clean.show_prompt(ctx);
    }
}
