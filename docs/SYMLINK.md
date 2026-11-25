# 符号链接工具（`symlink_tab.rs` + `move_item.rs`）

在 GUI 壳层实现“多源 → 单目标目录 B → 每源一个同名符号链接”，不改动 `core` 业务逻辑。

## 模块

- `crates/gui/src/symlink_tab.rs`：`SymlinkState`、`View::{Operate, History}`、后台任务线程（`mpsc` 汇报进度）
- `crates/gui/src/symlink_tab/move_item.rs`：整批复制、建链、回滚和暂存清理
- `crates/core/src/db/symlink.rs`：`symlink_records` 表读写

## 核心行为

1. **创建**：在目标 B 下一级创建同名链接（`symlink_dir` / `symlink_file`），原件不动；单条失败仅红字标出，其余继续。
2. **移动并创建**：同盘和跨盘都先把整批复制到目标侧暂存目录，不覆盖已有文件；复制完成才提交目标、移开源并在原位建链。移动不使用强力删除的保护路径清单。同盘和跨盘复制目前遇到 Junction 等重解析点都会中止。
3. **失败与取消**：复制或移开源遇到占用时，可选择解除占用后重试一次，或回退。复制阶段失败时源不动，只清理本次副本；移动或建链阶段失败时尝试恢复源，恢复失败会报告原件位置。
4. **源清理**：全部链接创建后再清理源侧原件；清理失败会报告保留位置。
5. **历史记录**：可勾选「删除选中」，先用 `symlink_metadata` 校验确实为符号链接后再删链接本身（不递归删本体），并清理 `symlink_records`。
