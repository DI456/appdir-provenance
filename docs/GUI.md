# GUI 架构（`crates/gui`）

入口：`crates/gui/src/main.rs`（`#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]`，release 无控制台）。
账本和监视目录每 2 秒自动刷新；注册表账本列表打开时同频刷新。符号链接任务运行中每 80ms 请求界面重绘。

## 模块划分

| 文件 | 职责 |
| --- | --- |
| `main.rs` | `main()`、`Tab`、`App` 状态、`reopen_db()`、顶部页签与 2s 轮询 |
| `fonts.rs` | `install_cjk_fonts`（加载微软雅黑/黑体/宋体，不可删） |
| `ledger_tab.rs` | 「账本总览」UI：三种视图切换（`ByApp`/`ByRoot`/`ByTime`）与明细列表 |
| `ledger_data.rs` | `reload_apps`、`open_app/open_root/open_time_view`、`load_rows`、`delete_checked` |
| `roots_tab.rs` | 「监视目录」页签：添加/启停/移除 `monitor_roots` |
| `settings_tab.rs` | 「设置」页签：账本路径、注册表三态、自启开关 |
| `startup.rs` | 开机自启：优先计划任务 `AppDirCore`（`/rl highest`），失败回退 `HKCU\...\Run` |
| `reg_tab.rs` | 「注册表账本」页签：列表、明细与静默清理失效条目 |
| `symlink_tab.rs` / `unlocker.rs` | 「符号链接」页签（见 [SYMLINK.md](SYMLINK.md)） |

## 关键语义

- **只删账本记录（`DirRowUi.ledger_only`）**：原目录已不存在（`gone`）或符号链接（`BlockReason::ReparsePoint`）允许勾选，但只调用 `Db::delete_dir_records`，绝不碰磁盘文件。
- **排序**：总览一级列表与明细统一按创建时间倒序（新的在上）。
