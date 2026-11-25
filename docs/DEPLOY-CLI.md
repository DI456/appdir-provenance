# 便携部署与 CLI

## 1. 便携性（直接复制即可运行）

- 编译目标为 `x86_64-pc-windows-gnu`，SQLite（`rusqlite` bundled）与运行时均静态链接，仅依赖 Windows 系统自带 DLL（`kernel32.dll` / `msvcrt.dll` / `opengl32.dll` / `rstrtmgr.dll` 等），**无需安装 VC++ 运行库或额外 DLL**。
- 将 `appdir-gui.exe` 与 `appdir-core.exe` 放在同一可写目录即可直接运行；首次运行会在同目录自动生成 `appdir.json` 与 `ledger.db`。

### 本地更新

- `target\release\` 是标准构建产物目录，使用 `cargo build --release --workspace`；不要另外保留常驻 Release 目录。
- `deploy\` 是日常运行目录。更新前关闭该目录中的 GUI 与后台采集，只把 `appdir-gui.exe`、`appdir-core.exe` 和可选的 `appdir.exe` 从构建目录复制过去，随后按原方式恢复后台采集。
- 保留 `deploy\appdir.json`、`ledger.db`、`ledger.db-wal`、`ledger.db-shm` 和旧 `backups\`。不要从构建目录覆盖这些数据；直接从构建目录运行 GUI 会使用另一份配置。

## 2. 配置（`crates/core/src/config.rs`）

`appdir.json`（无 BOM UTF-8）：
- `version`: `1`（`CONFIG_VERSION`）
- `ledger_path`: SQLite 路径（默认同目录 `ledger.db`）
- `reg_mode`: `"off"` / `"cache"` / `"instant"`（旧字段 `registry_monitor` 仅作兼容）
- `reg_prefixes`: 注册表键小写前缀过滤，空数组表示全收

## 3. 后台进程（`crates/daemon/src/main.rs`）

- 4 秒后自动隐藏控制台；参数支持 `--config`、`--source watch|etw|registry`、`--seconds N`、`--reg-prefix`。
- ETW 会话名：`appdir-etw`、`appdir-proc`、`appdir-reg`。排查残留：`logman query -ets | findstr appdir`。

## 4. CLI（`crates/cli/src/main.rs`）

手写参数解析器（无 `clap`）。数据目录默认 `%LOCALAPPDATA%\appdir-provenance`（可用 `--data-dir` 或 `APPDIR_DATA_DIR` 覆盖，独立于 `deploy/`）。
常用命令：`monitor add|list|remove|enable|disable`、`query exe|directory|all|ignored`、`clean --exe|--directory [--dry-run --yes]`、`daemon`、`status`、`reconcile`、`selftest [--keep]`。
