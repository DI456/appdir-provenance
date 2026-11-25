# appdir-provenance 入口索引（AI 维护版）

> **先查表定位，只读对应子文档与相关源码**，不要通读全仓。

## 1. Crate 结构

- `crates/core`（`appdir-core`）：全部业务逻辑（路径、过滤、记账、SQLite `db/`、查询、安全清理、配置、注册表校验）
- `crates/capture`（`appdir-capture`）：事件采集（`etw/`、`watch.rs`、`registry.rs`）
- `crates/daemon`（`appdir-core.exe`）：无窗口后台采集进程
- `crates/gui`（`appdir-gui.exe`）：按需图形界面（eframe/egui，release 无控制台）
- `crates/cli`（`appdir.exe`）：命令行诊断与自检

**原则**：采集和共享底层逻辑放在 `capture`、`core`；GUI 负责交互和批量任务编排。占用检测、解锁和永久删除由 `core::force_delete` 提供，强力删除页、账本清理、符号链接移动按需复用。

## 2. 快速定位表

| 领域 | 源码入口 | 子文档 |
| --- | --- | --- |
| 目录采集（ETW + Watch） | `crates/capture/src/etw/{mod,file_session,proc_session}.rs`、`watch.rs` | [ETW.md](docs/ETW.md) |
| 目录过滤 / 记账 / 表结构 | `crates/core/src/{filter,ledger,types}.rs`、`crates/core/src/db/{mod,schema,roots,ledger}.rs` | [LEDGER.md](docs/LEDGER.md) |
| 账本清理 / 回收 / 拦截 | `crates/core/src/{clean,recycle,winfile,query}.rs` | [SECURITY.md](docs/SECURITY.md) |
| 注册表监视与账本 | `crates/capture/src/registry.rs`、`crates/daemon/src/main.rs`、`crates/core/src/db/registry.rs`、`regcheck.rs` | [REGISTRY.md](docs/REGISTRY.md) |
| GUI 主框架与各页签 | `crates/gui/src/{main,ledger_tab,ledger_data,roots_tab,settings_tab,reg_tab,startup,fonts}.rs` | [GUI.md](docs/GUI.md) |
| 符号链接工具与占用解锁 | `crates/gui/src/{symlink_tab,lock_prompt}.rs`、`symlink_tab/move_item.rs`、`crates/core/src/db/symlink.rs` | [SYMLINK.md](docs/SYMLINK.md) |
| 手动强力删除与占用检索 | `crates/core/src/force_delete.rs`、`crates/gui/src/force_tab.rs` | [FORCE-DELETE.md](docs/FORCE-DELETE.md) |
| GUI 与 Core 职责边界 | — | [GUI-CORE.md](docs/GUI-CORE.md) |
| 命令行与便携部署 | `crates/cli/src/main.rs`、`crates/core/src/config.rs`、`assets/appdir.{ico,rc}` | [DEPLOY-CLI.md](docs/DEPLOY-CLI.md) |
| 未来内核驱动方案（未实现） | — | [MINIFILTER.md](docs/MINIFILTER.md) |

## 3. 改动前必看的硬约束

1. **ETW 经典回调**：内核 provider 必须走 `EventCallback + MofData`；Kernel-Process 必须 `level=5 + keyword=0x10`。
2. **watch 确认不可省**：ETW Create 无法区分新建/打开已有目录，必须配对非递归 `FILE_ACTION_ADDED`（15s 窗口）。
3. **注册表事件布局**：`SetValue` 值名在偏移 **22**（不是 24）；热路径只查内存 `HashMap`，不逐条查 SQLite；PID 缓存每 60s 清空。
4. **删除安全**：CLI 默认 dry-run；GUI 普通删除回收并保留「不存在」记录，Shift 点击回收并移除记录；`protected` 必须含账本与配置路径；符号链接只清记录不删文件。
5. **配置编码**：`appdir.json` 必须无 BOM UTF-8（PowerShell 默认带 BOM 会导致 `serde_json` 报错）。
6. **WAL 三件套**：`ledger.db`、`-wal`、`-shm` 是一体的，运行中不可单独删除。
7. **CJK 字体**：egui 默认字体无中文，`crates/gui/src/fonts.rs` 不可删。
8. **图标资源**：`assets/appdir.ico` 通过 `crates/{gui,daemon}/build.rs` 嵌入 exe（支持 gnu `windres` / msvc `rc`）。

## 4. 构建与测试

```powershell
cargo test --workspace
cargo build --release --workspace
```

标准构建产物在 `target\release\{appdir-core.exe, appdir-gui.exe, appdir.exe}`。日常运行固定用 `deploy\`；更新前关闭部署目录中的 GUI 与后台采集，只覆盖 EXE，不覆盖配置、账本、WAL/SHM 或旧备份。详见 [DEPLOY-CLI.md](docs/DEPLOY-CLI.md)。
