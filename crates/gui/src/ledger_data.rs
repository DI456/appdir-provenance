//! 「账本总览」的数据加载、聚合与删除执行。

use crate::{App, AppSummary, DirRowUi, LedgerView, RootSummary};
use appdir_core::{clean, timefmt, AppRow, Candidate, RecordStatus};
use std::collections::BTreeMap;
use std::path::Path;

impl App {
    pub(crate) fn reload_apps(&mut self) {
        self.apps.clear();
        self.root_groups.clear();
        self.selected = None;
        self.selected_root = None;
        self.results.clear();
        let Some(db) = &self.db else { return };
        // 按 app / 按监视根 同时聚合目录记录。仍存在的记为 dir_count,
        // 原目录已不在 (Missing) 的单独计为 stale_count: 它们只能删账本记录,
        // 但程序仍会出现在列表里, 否则这些孤儿记录就无处可清。
        // last_ms = 该组内最近一次创建目录的时间, 一级列表按它倒序 (新的在上)。
        let mut by_app: BTreeMap<i64, (usize, usize, i64)> = BTreeMap::new();
        // key = 小写路径 (Windows 大小写不敏感),
        // value = (显示路径, 存在数, 失效数, 程序集合, 最近创建时间)。
        let mut by_root: BTreeMap<
            String,
            (String, usize, usize, std::collections::BTreeSet<i64>, i64),
        > = BTreeMap::new();
        match db.all_dirs() {
            Ok(dirs) => {
                for d in dirs {
                    let stale = d.record_status == RecordStatus::Missing;
                    let entry = by_root
                        .entry(d.monitor_root.to_ascii_lowercase())
                        .or_insert_with(|| {
                            (
                                d.monitor_root.clone(),
                                0,
                                0,
                                std::collections::BTreeSet::new(),
                                0,
                            )
                        });
                    if stale {
                        entry.2 += 1;
                    } else {
                        entry.1 += 1;
                    }
                    entry.3.insert(d.app_id);
                    entry.4 = entry.4.max(d.created_at_ms);
                    let a = by_app.entry(d.app_id).or_insert((0, 0, 0));
                    if stale {
                        a.1 += 1;
                    } else {
                        a.0 += 1;
                    }
                    a.2 = a.2.max(d.created_at_ms);
                }
            }
            Err(e) => {
                self.status = format!("读取账本失败: {e}");
                return;
            }
        }
        for (app_id, (live, stale, last_ms)) in by_app {
            let app: Option<AppRow> = db.app_by_id(app_id).ok().flatten();
            let (exe_path, exe_name) = match &app {
                Some(a) => (a.exe_path.clone(), a.exe_name.clone()),
                None => (format!("#{app_id}"), format!("未知程序 #{app_id}")),
            };
            self.apps.push(AppSummary {
                app_id,
                exe_path,
                exe_name,
                dir_count: live,
                stale_count: stale,
                last_ms,
            });
        }
        self.apps.sort_by(|a, b| {
            b.last_ms
                .cmp(&a.last_ms)
                .then(b.dir_count.cmp(&a.dir_count))
                .then(b.stale_count.cmp(&a.stale_count))
                .then_with(|| {
                    a.exe_name
                        .to_ascii_lowercase()
                        .cmp(&b.exe_name.to_ascii_lowercase())
                })
        });
        // 监视根分组: 以配置中的根为准 (0 条也显示), 再补上账本里残留的旧根。
        for r in &self.roots {
            let (root, dir_count, stale_count, apps, last_ms) = by_root
                .remove(&r.path.to_ascii_lowercase())
                .unwrap_or_else(|| {
                    (
                        r.path.clone(),
                        0,
                        0,
                        std::collections::BTreeSet::new(),
                        0,
                    )
                });
            self.root_groups.push(RootSummary {
                root,
                dir_count,
                stale_count,
                exe_count: apps.len(),
                last_ms,
            });
        }
        for (_, (root, dir_count, stale_count, apps, last_ms)) in by_root {
            self.root_groups.push(RootSummary {
                root,
                dir_count,
                stale_count,
                exe_count: apps.len(),
                last_ms,
            });
        }
        // 一级列表也按最近创建时间倒序 (新的在上)。
        self.root_groups.sort_by(|a, b| b.last_ms.cmp(&a.last_ms));
    }

    pub(crate) fn open_app(&mut self, app_id: i64, preserve_checks: bool) {
        self.selected = Some(app_id);
        self.selected_root = None;
        let Some(db) = &self.db else { return };
        let dirs: Vec<appdir_core::DirRow> = match db.all_dirs() {
            Ok(ds) => ds.into_iter().filter(|d| d.app_id == app_id).collect(),
            Err(e) => {
                self.status = format!("读取账本失败: {e}");
                return;
            }
        };
        self.load_rows(dirs, preserve_checks);
    }

    /// 按监视根打开明细: 该根下捕获到的全部目录, 每行标注创建它的 exe。
    pub(crate) fn open_root(&mut self, root: &str, preserve_checks: bool) {
        self.selected = None;
        self.selected_root = Some(root.to_string());
        let Some(db) = &self.db else { return };
        let dirs: Vec<appdir_core::DirRow> = match db.all_dirs() {
            Ok(ds) => ds
                .into_iter()
                .filter(|d| d.monitor_root.eq_ignore_ascii_case(root))
                .collect(),
            Err(e) => {
                self.status = format!("读取账本失败: {e}");
                return;
            }
        };
        self.load_rows(dirs, preserve_checks);
    }

    /// 按时间视图: 不分组, 账本里的全部记录 (含已删除/符号链接) 平铺, 新的在上。
    pub(crate) fn open_time_view(&mut self, preserve_checks: bool) {
        self.selected = None;
        self.selected_root = None;
        let Some(db) = &self.db else { return };
        let dirs = match db.all_dirs() {
            Ok(ds) => ds,
            Err(e) => {
                self.status = format!("读取账本失败: {e}");
                return;
            }
        };
        self.load_rows(dirs, preserve_checks);
    }

    /// 两个明细视图共用的行构建: verify + 失效判定 + 勾选状态。
    fn load_rows(&mut self, dirs: Vec<appdir_core::DirRow>, preserve_checks: bool) {
        let old_checks: std::collections::HashMap<i64, bool> = self
            .results
            .iter()
            .map(|r| (r.candidate.directory_id, r.checked))
            .collect();
        self.results.clear();
        let Some(db) = &self.db else { return };
        let protected: Vec<String> = vec![
            self.config.ledger_path.display().to_string(),
            self.config_path.display().to_string(),
        ];
        let mut exe_cache: std::collections::HashMap<i64, String> = std::collections::HashMap::new();
        for d in dirs {
            let exe_path = match exe_cache.get(&d.app_id) {
                Some(p) => p.clone(),
                None => {
                    let p = db
                        .app_by_id(d.app_id)
                        .ok()
                        .flatten()
                        .map(|a| a.exe_path)
                        .unwrap_or_default();
                    exe_cache.insert(d.app_id, p.clone());
                    p
                }
            };
            let mut cand = Candidate {
                directory_path: d.directory_path.clone(),
                monitor_root: d.monitor_root,
                directory_id: d.directory_id,
                app_exe_path: exe_path.clone(),
                created_at_ms: d.created_at_ms,
                record_status: d.record_status,
                identity: None,
                blocked: None,
            };
            if let Ok(v) = clean::verify(db, &d.directory_path, Some(&exe_path), &protected) {
                cand = v;
            }
            let on_disk = path_exists(&cand.directory_path);
            let gone = !on_disk || cand.record_status == RecordStatus::Missing;
            if !on_disk && cand.record_status != RecordStatus::Missing && cand.directory_id >= 0 {
                let parent_ok = Path::new(&cand.directory_path)
                    .parent()
                    .map(|p| p.is_dir())
                    .unwrap_or(false);
                if parent_ok {
                    let _ =
                        db.set_status(cand.directory_id, RecordStatus::Missing, timefmt::now_ms());
                    cand.record_status = RecordStatus::Missing;
                }
            }
            let checked = if preserve_checks {
                old_checks
                    .get(&cand.directory_id)
                    .copied()
                    .unwrap_or(false)
            } else {
                false
            };
            let reparse = matches!(cand.blocked, Some((clean::BlockReason::ReparsePoint, _)));
            let ledger_only = gone || reparse;
            self.results.push(DirRowUi {
                candidate: cand,
                checked,
                gone,
                ledger_only,
            });
        }
        self.results
            .sort_by(|a, b| b.candidate.created_at_ms.cmp(&a.candidate.created_at_ms));
    }

    pub(crate) fn back_to_list(&mut self) {
        self.selected = None;
        self.selected_root = None;
        self.results.clear();
        self.reload_apps();
    }

    pub(crate) fn selected_delete_plan(&self, remove_record: bool) -> Option<crate::ledger_clean::Plan> {
        let db = self.db.as_ref()?.clone();
        let mut plan = crate::ledger_clean::Plan {
            db,
            live: Vec::new(),
            record_only: Vec::new(),
            remove_record,
            config: self.config_path.clone(),
            ledger: self.config.ledger_path.clone(),
        };
        for row in self.results.iter().filter(|row| row.checked) {
            if row.ledger_only && row.candidate.directory_id >= 0 {
                let kind = crate::ledger_clean::RecordOnlyKind::at(Path::new(&row.candidate.directory_path));
                if let Some(kind) = kind {
                    plan.record_only.push((row.candidate.clone(), kind));
                }
            } else if !row.ledger_only && row.candidate.deletable() {
                plan.live.push(row.candidate.clone());
            }
        }
        Some(plan)
    }

    pub(crate) fn finish_ledger_clean(&mut self, status: String) {
        self.status = status;
        let current_app = self.selected;
        let current_root = self.selected_root.clone();
        self.reload_apps();
        if let Some(id) = current_app {
            self.open_app(id, false);
            if self.results.is_empty() {
                self.back_to_list();
                self.status.push_str(" (该程序已无剩余记录)");
            }
        } else if let Some(root) = current_root {
            self.open_root(&root, false);
            if self.results.is_empty() {
                self.back_to_list();
                self.status.push_str(" (该监视目录已无剩余记录)");
            }
        } else if self.ledger_view == LedgerView::ByTime {
            self.open_time_view(false);
        }
    }
}

/// 路径在磁盘上是否还存在 (不看权限/可打开性, 只看目录项)。
fn path_exists(p: &str) -> bool {
    Path::new(p).symlink_metadata().is_ok()
}
