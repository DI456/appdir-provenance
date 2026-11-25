//! Directory provenance ledger (`applications`, `directories`, `ignored_events`).

use super::{AppRow, Db, DirRow, IgnoredRow, InsertOutcome};
use crate::error::{Error, Result};
use crate::path;
use crate::types::{DirCreateRecord, RecordStatus};
use rusqlite::{params, OptionalExtension};

impl Db {
    fn upsert_app(&self, rec: &DirCreateRecord) -> Result<i64> {
        let key = rec.exe_path.to_ascii_lowercase();
        let db = self.lock();
        db.execute(
            "INSERT INTO applications(exe_path, exe_key, exe_name, first_seen_ms, last_seen_ms)
             VALUES(?1, ?2, ?3, ?4, ?4)
             ON CONFLICT(exe_key) DO UPDATE SET last_seen_ms = max(excluded.last_seen_ms, applications.last_seen_ms)",
            params![rec.exe_path, key, rec.exe_name, rec.observed_at_ms],
        )
        .map_err(|e| Error::Sqlite(e.to_string()))?;
        db.query_row(
            "SELECT app_id FROM applications WHERE exe_key = ?1",
            params![key],
            |r| r.get::<_, i64>(0),
        )
        .map_err(|e| Error::Sqlite(e.to_string()))
    }

    pub fn dir_by_path(&self, raw: &str) -> Result<Option<DirRow>> {
        let key = match path::key_of(raw) {
            Some(k) => k,
            None => return Ok(None),
        };
        let db = self.lock();
        db.query_row(
            "SELECT d.directory_id, d.app_id, d.directory_path, d.monitor_root, d.creator_pid,
                    d.created_at_ms, d.updated_at_ms, d.record_status, d.capture_source, d.confidence
               FROM directories d WHERE d.dir_key = ?1",
            params![key],
            DirRow::from_row,
        )
        .optional()
        .map_err(|e| Error::Sqlite(e.to_string()))
    }

    pub fn app_by_id(&self, app_id: i64) -> Result<Option<AppRow>> {
        let db = self.lock();
        db.query_row(
            "SELECT app_id, exe_path, exe_name, first_seen_ms, last_seen_ms FROM applications WHERE app_id = ?1",
            params![app_id],
            |r| {
                Ok(AppRow {
                    app_id: r.get(0)?,
                    exe_path: r.get(1)?,
                    exe_name: r.get(2)?,
                    first_seen_ms: r.get(3)?,
                    last_seen_ms: r.get(4)?,
                })
            },
        )
        .optional()
        .map_err(|e| Error::Sqlite(e.to_string()))
    }

    pub fn set_status(&self, directory_id: i64, status: RecordStatus, now_ms: i64) -> Result<()> {
        let db = self.lock();
        db.execute(
            "UPDATE directories SET record_status = ?2, updated_at_ms = ?3 WHERE directory_id = ?1",
            params![directory_id, status.as_str(), now_ms],
        )
        .map_err(|e| Error::Sqlite(e.to_string()))?;
        Ok(())
    }

    pub fn log_ignored(&self, reason: &str, rec: &DirCreateRecord, pid: u32, exe: Option<&str>) -> Result<()> {
        let db = self.lock();
        db.execute(
            "INSERT INTO ignored_events(observed_at_ms, reason, directory_path, creator_pid, exe_path)
             VALUES(?1, ?2, ?3, ?4, ?5)",
            params![rec.observed_at_ms, reason, rec.directory_path, pid, exe],
        )
        .map_err(|e| Error::Sqlite(e.to_string()))?;
        Ok(())
    }

    /// Insert the record fresh, or re-validate an existing path whose directory was
    /// deleted and created again. Never blindly overwrites an active record.
    pub fn insert_or_reregister(&self, rec: &DirCreateRecord) -> Result<InsertOutcome> {
        let dir_key = rec.directory_path.to_ascii_lowercase();
        let app_id = self.upsert_app(rec)?;
        let db = self.lock();
        let existing: Option<(i64, i64, String)> = db
            .query_row(
                "SELECT directory_id, app_id, record_status FROM directories WHERE dir_key = ?1",
                params![dir_key],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .optional()
            .map_err(|e| Error::Sqlite(e.to_string()))?;
        match existing {
            Some((id, _app, status)) if status == RecordStatus::Active.as_str() => {
                Ok(InsertOutcome::AlreadyRegistered { directory_id: id })
            }
            Some((id, _, _status)) => {
                db.execute(
                    "UPDATE directories
                        SET app_id = ?2, monitor_root = ?3, creator_pid = ?4,
                            created_at_ms = ?5, updated_at_ms = ?6, record_status = 'active',
                            directory_path = ?7
                      WHERE directory_id = ?1",
                    params![id, app_id, rec.monitor_root, rec.creator_pid as i64,
                           rec.created_at_ms, rec.observed_at_ms, rec.directory_path],
                )
                .map_err(|e| Error::Sqlite(e.to_string()))?;
                Ok(InsertOutcome::Reregistered { directory_id: id })
            }
            None => {
                db.execute(
                    "INSERT INTO directories(app_id, directory_path, dir_key, monitor_root, creator_pid,
                                            created_at_ms, updated_at_ms, record_status, capture_source, confidence)
                     VALUES(?1, ?2, ?3, ?4, ?5, ?6, ?7, 'active', ?8, ?9)",
                    params![app_id, rec.directory_path, dir_key, rec.monitor_root,
                            rec.creator_pid as i64, rec.created_at_ms, rec.observed_at_ms,
                            rec.capture_source.as_str(), rec.attribution_confidence],
                )
                .map_err(|e| Error::Sqlite(e.to_string()))?;
                let id = db.last_insert_rowid();
                Ok(InsertOutcome::Recorded { directory_id: id })
            }
        }
    }

    /// Directories created by one EXE path, active first, then by path.
    pub fn dirs_of_exe(&self, exe_path: &str, include_stale: bool) -> Result<Vec<DirRow>> {
        let key = path::key_of(exe_path).ok_or_else(|| Error::InvalidPath(exe_path.to_string()))?;
        let db = self.lock();
        let sql = format!(
            "SELECT d.directory_id, d.app_id, d.directory_path, d.monitor_root, d.creator_pid,
                    d.created_at_ms, d.updated_at_ms, d.record_status, d.capture_source, d.confidence
               FROM directories d JOIN applications a ON a.app_id = d.app_id
              WHERE a.exe_key = ?1 {}
           ORDER BY CASE d.record_status WHEN 'active' THEN 0 ELSE 1 END, d.directory_path",
            if include_stale { "" } else { "AND d.record_status = 'active'" }
        );
        let mut st = db.prepare(&sql).map_err(|e| Error::Sqlite(e.to_string()))?;
        let rows = st
            .query_map(params![key], DirRow::from_row)
            .map_err(|e| Error::Sqlite(e.to_string()))?;
        rows.collect::<std::result::Result<Vec<_>, _>>()
            .map_err(|e| Error::Sqlite(e.to_string()))
    }

    pub fn all_dirs(&self) -> Result<Vec<DirRow>> {
        let db = self.lock();
        let mut st = db
            .prepare(
                "SELECT directory_id, app_id, directory_path, monitor_root, creator_pid,
                        created_at_ms, updated_at_ms, record_status, capture_source, confidence
                   FROM directories ORDER BY directory_path",
            )
            .map_err(|e| Error::Sqlite(e.to_string()))?;
        let rows = st
            .query_map([], DirRow::from_row)
            .map_err(|e| Error::Sqlite(e.to_string()))?;
        rows.collect::<std::result::Result<Vec<_>, _>>()
            .map_err(|e| Error::Sqlite(e.to_string()))
    }

    /// 删除账本中的目录记录 (只动 SQLite, 不碰文件系统)。返回删除行数。
    /// 用于清理“原目录已不存在、仅剩账本记录”的失效条目。
    pub fn delete_dir_records(&self, ids: &[i64]) -> Result<usize> {
        let db = self.lock();
        let mut n = 0;
        for id in ids {
            n += db
                .execute("DELETE FROM directories WHERE directory_id = ?1", params![id])
                .map_err(|e| Error::Sqlite(e.to_string()))?;
        }
        Ok(n)
    }

    /// 清理完成才移除原登记；不删除同一路径后来重新登记的记录。
    pub fn delete_cleaned_record(&self, id: i64, path: &str, created_at_ms: i64) -> Result<bool> {
        Ok(self.lock().execute(
            "DELETE FROM directories WHERE directory_id = ?1 AND directory_path = ?2 AND created_at_ms = ?3",
            params![id, path, created_at_ms],
        )? != 0)
    }

    pub(crate) fn mark_cleaned_record_missing(&self, id: i64, path: &str, created_at_ms: i64, now_ms: i64) -> Result<bool> {
        Ok(self.lock().execute(
            "UPDATE directories SET record_status = ?4, updated_at_ms = ?5 WHERE directory_id = ?1 AND directory_path = ?2 AND created_at_ms = ?3",
            params![id, path, created_at_ms, RecordStatus::Missing.as_str(), now_ms],
        )? != 0)
    }

    pub fn ignored_counts(&self) -> Result<Vec<(String, i64)>> {
        let db = self.lock();
        let mut st = db
            .prepare("SELECT reason, COUNT(*) FROM ignored_events GROUP BY reason ORDER BY 2 DESC")
            .map_err(|e| Error::Sqlite(e.to_string()))?;
        let rows = st
            .query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?)))
            .map_err(|e| Error::Sqlite(e.to_string()))?;
        rows.collect::<std::result::Result<Vec<_>, _>>()
            .map_err(|e| Error::Sqlite(e.to_string()))
    }

    pub fn recent_ignored(&self, limit: i64) -> Result<Vec<IgnoredRow>> {
        let db = self.lock();
        let mut st = db
            .prepare(
                "SELECT observed_at_ms, reason, directory_path, creator_pid, exe_path
                   FROM ignored_events ORDER BY ignored_id DESC LIMIT ?1",
            )
            .map_err(|e| Error::Sqlite(e.to_string()))?;
        let rows = st
            .query_map(params![limit], |r| {
                Ok(IgnoredRow {
                    observed_at_ms: r.get(0)?,
                    reason: r.get(1)?,
                    directory_path: r.get(2)?,
                    creator_pid: r.get::<_, i64>(3)? as u32,
                    exe_path: r.get(4)?,
                })
            })
            .map_err(|e| Error::Sqlite(e.to_string()))?;
        rows.collect::<std::result::Result<Vec<_>, _>>()
            .map_err(|e| Error::Sqlite(e.to_string()))
    }

    pub fn dir_count(&self, status: Option<RecordStatus>) -> Result<i64> {
        let db = self.lock();
        match status {
            Some(s) => db
                .query_row(
                    "SELECT COUNT(*) FROM directories WHERE record_status = ?1",
                    params![s.as_str()],
                    |r| r.get(0),
                )
                .map_err(|e| Error::Sqlite(e.to_string())),
            None => db
                .query_row("SELECT COUNT(*) FROM directories", [], |r| r.get(0))
                .map_err(|e| Error::Sqlite(e.to_string())),
        }
    }

    pub fn app_count(&self) -> Result<i64> {
        let db = self.lock();
        db.query_row("SELECT COUNT(*) FROM applications", [], |r| r.get(0))
            .map_err(|e| Error::Sqlite(e.to_string()))
    }
}
