//! Monitor roots persistence (`monitor_roots` table).

use super::Db;
use crate::error::{Error, Result};
use crate::path;
use crate::types::MonitorRoot;
use rusqlite::{params, OptionalExtension};

impl Db {
    /// Add a watch root. Returns false when it was already configured.
    pub fn add_root(&self, raw: &str, now_ms: i64) -> Result<(MonitorRoot, bool)> {
        let norm = path::normalize(raw).ok_or_else(|| Error::InvalidPath(raw.to_string()))?;
        let key = norm.to_ascii_lowercase();
        let db = self.lock();
        let changed = db
            .execute(
                "INSERT INTO monitor_roots(root_path, root_key, enabled, added_at_ms)
                 VALUES(?1, ?2, 1, ?3) ON CONFLICT(root_key) DO NOTHING",
                params![norm, key, now_ms],
            )
            .map_err(|e| Error::Sqlite(e.to_string()))?;
        let row = db
            .query_row(
                "SELECT root_path, enabled, added_at_ms FROM monitor_roots WHERE root_key = ?1",
                params![key],
                |r| {
                    Ok(MonitorRoot {
                        path: r.get(0)?,
                        enabled: r.get::<_, i64>(1)? != 0,
                        added_at_ms: r.get(2)?,
                    })
                },
            )
            .map_err(|e| Error::Sqlite(e.to_string()))?;
        Ok((row, changed == 1))
    }

    pub fn remove_root(&self, raw: &str) -> Result<bool> {
        let key = path::key_of(raw).ok_or_else(|| Error::InvalidPath(raw.to_string()))?;
        let db = self.lock();
        // Ledger rows are kept: history survives configuration changes.
        let n = db
            .execute("DELETE FROM monitor_roots WHERE root_key = ?1", params![key])
            .map_err(|e| Error::Sqlite(e.to_string()))?;
        Ok(n == 1)
    }

    pub fn set_root_enabled(&self, raw: &str, enabled: bool) -> Result<bool> {
        let key = path::key_of(raw).ok_or_else(|| Error::InvalidPath(raw.to_string()))?;
        let db = self.lock();
        let n = db
            .execute(
                "UPDATE monitor_roots SET enabled = ?2 WHERE root_key = ?1",
                params![key, enabled as i64],
            )
            .map_err(|e| Error::Sqlite(e.to_string()))?;
        Ok(n == 1)
    }

    pub fn roots(&self) -> Result<Vec<MonitorRoot>> {
        let db = self.lock();
        let mut st = db
            .prepare("SELECT root_path, enabled, added_at_ms FROM monitor_roots ORDER BY added_at_ms")
            .map_err(|e| Error::Sqlite(e.to_string()))?;
        let rows = st
            .query_map([], |r| {
                Ok(MonitorRoot {
                    path: r.get(0)?,
                    enabled: r.get::<_, i64>(1)? != 0,
                    added_at_ms: r.get(2)?,
                })
            })
            .map_err(|e| Error::Sqlite(e.to_string()))?;
        rows.collect::<std::result::Result<Vec<_>, _>>()
            .map_err(|e| Error::Sqlite(e.to_string()))
    }

    pub fn has_root_key(&self, raw: &str) -> Result<bool> {
        let key = match path::key_of(raw) {
            Some(k) => k,
            None => return Ok(false),
        };
        let db = self.lock();
        db.query_row(
            "SELECT 1 FROM monitor_roots WHERE root_key = ?1",
            params![key],
            |_| Ok(()),
        )
        .optional()
        .map(|o| o.is_some())
        .map_err(|e| Error::Sqlite(e.to_string()))
    }
}
