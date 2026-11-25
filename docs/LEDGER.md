# 目录账本与数据库（`core`）

## 数据链路

```
事件源 (EtwSource / WatchSource)
  → RawCreateEvent
  → filter::admit(ev, view)   # 只认监视根下的“直接子目录”新建
  → Ledger::ingest            # 去重/重注册 → 写 SQLite
```

## 核心文件

| 文件 | 职责 |
| --- | --- |
| `crates/core/src/filter.rs` | `CreateRequest`、`MonitorView`、`admit()`；过滤非目录、深层子目录、未归属事件 |
| `crates/core/src/ledger.rs` | `Ledger::ingest/reconcile`、`IngestOutcome` |
| `crates/core/src/types.rs` | `RawCreateEvent`、`ProcessIdentity`、`DirCreateRecord`、`MonitorRoot`、`RecordStatus`、`SourceKind` |
| `crates/core/src/source.rs` | `EventSource` trait、`LinkState`、`SourceError` |
| `crates/core/src/path.rs` | Windows 路径规范化、`device_to_dos`、`is_direct_child`、`is_within` |
| `crates/core/src/query.rs` | `ExeQuery`、`QueryItem`（GUI/CLI 共用，不重复写 SQL） |

## SQLite 持久化（`crates/core/src/db/`）

`SCHEMA_VERSION = 3`，WAL 模式：

| 文件 | 表 / 职责 |
| --- | --- |
| `db/mod.rs` | `Db::open/in_memory`、互斥锁、单元测试 |
| `db/schema.rs` | `DDL`、`migrate()`、所有行结构体（`AppRow`, `DirRow`, `IgnoredRow`, `RegRow`, `SymlinkRecord` 等） |
| `db/roots.rs` | `monitor_roots`：`add_root/remove_root/set_root_enabled/roots/has_root_key` |
| `db/ledger.rs` | `applications`、`directories`、`ignored_events` 增删查与状态更新 |
| `db/registry.rs` | `registry_events`（见 [REGISTRY.md](REGISTRY.md)） |
| `db/symlink.rs` | `symlink_records`（见 [SYMLINK.md](SYMLINK.md)） |

- `directories.dir_key` 为规范化小写路径，用于唯一去重；已删除目录再次创建走 `insert_or_reregister`。
- `Ledger::reconcile` 按磁盘现状将不存在的目录标记为 `Missing`（仍保留记录供人工清理）。
