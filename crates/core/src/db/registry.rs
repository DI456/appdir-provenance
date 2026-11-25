//! Registry ledger persistence (`registry_events` table).

use super::{Db, RegAppSummary, RegRow};
use crate::error::{Error, Result};
use rusqlite::{params, OptionalExtension};

impl Db {
    /// 目录账本中所有已归属 exe 的 (exe_key, app_id)。
    /// 注册表采集用它一次性建内存索引, 避免每条事件查一次 SQLite。
    pub fn known_apps(&self) -> Result<Vec<(String, i64)>> {
        let db = self.lock();
        let mut stmt = db
            .prepare("SELECT exe_key, app_id FROM applications")
            .map_err(|e| Error::Sqlite(e.to_string()))?;
        let rows = stmt
            .query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?)))
            .map_err(|e| Error::Sqlite(e.to_string()))?
            .collect::<std::result::Result<Vec<_>, _>>()
            .map_err(|e| Error::Sqlite(e.to_string()))?;
        Ok(rows)
    }

    /// exe 路径是否已被目录监视捕获过 (在 applications 表中); 命中返回 app_id。
    pub fn reg_known_app(&self, exe_path: &str) -> Result<Option<i64>> {
        let lower = exe_path.to_ascii_lowercase();
        let db = self.lock();
        db.query_row(
            "SELECT app_id FROM applications WHERE exe_key = ?1 OR exe_key = ?2",
            params![exe_path, lower],
            |r| r.get::<_, i64>(0),
        )
        .optional()
        .map_err(|e| Error::Sqlite(e.to_string()))
    }

    /// 插入注册表事件。同 app+op+键+值 视为同一条, 重复写入忽略。
    /// 返回是否新插入了行。
    pub fn reg_insert(
        &self,
        app_id: i64,
        pid: u32,
        op: &str,
        key_path: &str,
        value_name: &str,
        at_ms: i64,
    ) -> Result<bool> {
        let db = self.lock();
        let n = db
            .execute(
                "INSERT OR IGNORE INTO registry_events(app_id, pid, op, key_path, value_name, event_at_ms)
                 VALUES(?1, ?2, ?3, ?4, ?5, ?6)",
                params![app_id, pid, op, key_path, value_name, at_ms],
            )
            .map_err(|e| Error::Sqlite(e.to_string()))?;
        Ok(n > 0)
    }

    /// 按 exe 聚合的注册表账本概览。
    pub fn reg_apps(&self) -> Result<Vec<RegAppSummary>> {
        let db = self.lock();
        let mut stmt = db
            .prepare(
                "SELECT a.app_id, a.exe_path, a.exe_name, COUNT(r.reg_id) AS cnt
                   FROM registry_events r JOIN applications a ON a.app_id = r.app_id
                  GROUP BY a.app_id ORDER BY cnt DESC, a.exe_name",
            )
            .map_err(|e| Error::Sqlite(e.to_string()))?;
        let rows = stmt
            .query_map([], |r| {
                Ok(RegAppSummary {
                    app_id: r.get(0)?,
                    exe_path: r.get(1)?,
                    exe_name: r.get(2)?,
                    event_count: r.get(3)?,
                })
            })
            .map_err(|e| Error::Sqlite(e.to_string()))?
            .collect::<std::result::Result<Vec<_>, _>>()
            .map_err(|e| Error::Sqlite(e.to_string()))?;
        Ok(rows)
    }

    /// 某 exe 的全部注册表记录。
    pub fn reg_events_of_app(&self, app_id: i64) -> Result<Vec<RegRow>> {
        let db = self.lock();
        let mut stmt = db
            .prepare(
                "SELECT reg_id, app_id, pid, op, key_path, value_name, event_at_ms
                   FROM registry_events WHERE app_id = ?1 ORDER BY event_at_ms DESC, reg_id DESC",
            )
            .map_err(|e| Error::Sqlite(e.to_string()))?;
        let rows = stmt
            .query_map(params![app_id], |r| {
                Ok(RegRow {
                    reg_id: r.get(0)?,
                    app_id: r.get(1)?,
                    pid: r.get::<_, i64>(2)? as u32,
                    op: r.get(3)?,
                    key_path: r.get(4)?,
                    value_name: r.get(5)?,
                    event_at_ms: r.get(6)?,
                })
            })
            .map_err(|e| Error::Sqlite(e.to_string()))?
            .collect::<std::result::Result<Vec<_>, _>>()
            .map_err(|e| Error::Sqlite(e.to_string()))?;
        Ok(rows)
    }

    /// 删除指定 reg_id 的记录, 返回实际删除数。
    pub fn reg_delete_ids(&self, ids: &[i64]) -> Result<usize> {
        let db = self.lock();
        let mut n = 0;
        for id in ids {
            n += db
                .execute("DELETE FROM registry_events WHERE reg_id = ?1", params![id])
                .map_err(|e| Error::Sqlite(e.to_string()))?;
        }
        Ok(n)
    }

    /// 清空某 exe 的全部注册表记录 (不动 applications/directories)。
    pub fn reg_delete_app(&self, app_id: i64) -> Result<usize> {
        let db = self.lock();
        db.execute("DELETE FROM registry_events WHERE app_id = ?1", params![app_id])
            .map_err(|e| Error::Sqlite(e.to_string()))
    }
}
