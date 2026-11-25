//! Symlink records persistence (`symlink_records` table).

use super::{Db, SymlinkRecord};
use crate::error::{Error, Result};
use rusqlite::params;

impl Db {
    /// 记录一次符号链接创建; 同一 link_path 重复创建时覆盖旧记录。
    pub fn add_symlink_record(&self, link_path: &str, target_path: &str) -> Result<()> {
        let db = self.lock();
        db.execute(
            "INSERT INTO symlink_records(link_path, target_path, created_at_ms) VALUES(?1, ?2, ?3)
             ON CONFLICT(link_path) DO UPDATE SET
               target_path = excluded.target_path,
               created_at_ms = excluded.created_at_ms",
            params![link_path, target_path, crate::timefmt::now_ms()],
        )
        .map_err(|e| Error::Sqlite(e.to_string()))?;
        Ok(())
    }

    pub fn symlink_records(&self) -> Result<Vec<SymlinkRecord>> {
        let db = self.lock();
        let mut st = db
            .prepare(
                "SELECT link_path, target_path, created_at_ms
                 FROM symlink_records ORDER BY created_at_ms DESC, record_id DESC",
            )
            .map_err(|e| Error::Sqlite(e.to_string()))?;
        let rows = st
            .query_map([], |r| {
                Ok(SymlinkRecord {
                    link_path: r.get(0)?,
                    target_path: r.get(1)?,
                    created_at_ms: r.get(2)?,
                })
            })
            .map_err(|e| Error::Sqlite(e.to_string()))?;
        rows.collect::<std::result::Result<Vec<_>, _>>()
            .map_err(|e| Error::Sqlite(e.to_string()))
    }

    /// 删除指定 link_path 的记录, 返回删除行数。
    pub fn delete_symlink_records(&self, links: &[String]) -> Result<usize> {
        let db = self.lock();
        let mut n = 0;
        for l in links {
            n += db
                .execute("DELETE FROM symlink_records WHERE link_path = ?1", params![l])
                .map_err(|e| Error::Sqlite(e.to_string()))?;
        }
        Ok(n)
    }
}
