# 注册表监视与账本

## 1. 事件采集（`crates/capture/src/registry.rs`）

- Provider：`Microsoft-Windows-Kernel-Registry` `{70EB4F03-C1DE-4F73-A051-33D13D5413BD}`，会话名 `appdir-reg`。
- 经典回调 `Class.Type = manifest ID + 32`：
  - `1+32` KcbCreate：维护 `KCB → 键路径`
  - `2+32` KcbDelete：移除映射
  - `6+32` SetValue：值名在偏移 **22**（非 24）
  - `7+32` DeleteValue
- 键路径归一化为 `HKLM\...` / `HKU\...`；冷启动前已存在的 KCB 无法解析会丢弃并计数（约 15% 原理性损耗）。
- 输出 `RegistryEvent { ts_unix_ms, pid, op("set"|"delval"), key, value }`。

## 2. 归属与入库（`crates/daemon/src/main.rs`）

`spawn_registry_ingest(ledger_path, prefixes, instant)` 与目录采集并行运行：

1. 每 5 秒 `Db::known_apps()` 全量加载 `exe_key → app_id` 到内存 `HashMap`（热路径不查 SQLite）。
2. `pid_to_exe(pid)` 带进程缓存，每 60 秒清空防 PID 复用。
3. 三态模式（`appdir.json` 的 `reg_mode`，修改后需重启 `appdir-core.exe`）：
   - `off`：关闭。
   - `cache`：事件进 5 秒缓存，窗口结束统一判定（覆盖“先写注册表、后建目录”的安装器）。
   - `instant`：每条立即判定，未命中直接丢弃，内存极小。
4. 命中事件每 1 秒或满 256 条批量调用 `Db::reg_insert`（`INSERT OR IGNORE`，按 `app+op+key+value` 去重）。

## 3. 查询与失效清理

- DB API（`crates/core/src/db/registry.rs`）：`reg_apps`、`reg_events_of_app`、`reg_delete_ids`、`reg_delete_app`。
- 失效检查（`crates/core/src/regcheck.rs`）：`value_exists(key_path, value)` 查询当前注册表值是否存在。
- GUI 打开某 exe 明细时，对 `op="set"` 且值已不存在的条目静默删除。
