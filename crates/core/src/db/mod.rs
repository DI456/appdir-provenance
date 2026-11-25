//! SQLite persistence: monitor configuration, application registry, directory ledger.

mod ledger;
mod registry;
mod roots;
mod schema;
mod symlink;

pub use schema::{
    AppRow, DirRow, IgnoredRow, InsertOutcome, RegAppSummary, RegRow, SymlinkRecord, SCHEMA_VERSION,
};

use crate::error::{Error, Result};
use rusqlite::{params, Connection};
use std::path::Path;
use std::sync::Mutex;

/// One connection, guarded so the daemon thread and the CLI can share it.
pub struct Db {
    conn: Mutex<Connection>,
}

impl Db {
    pub fn open(file: &Path) -> Result<Db> {
        let conn = Connection::open(file).map_err(|e| Error::Sqlite(e.to_string()))?;
        conn.execute_batch(schema::DDL)
            .map_err(|e| Error::Sqlite(format!("schema init failed: {e}")))?;
        schema::migrate(&conn)?;
        conn.execute(
            "INSERT INTO meta(key, value) VALUES('schema_version', ?1)
             ON CONFLICT(key) DO UPDATE SET value = excluded.value",
            params![SCHEMA_VERSION.to_string()],
        )
        .map_err(|e| Error::Sqlite(e.to_string()))?;
        Ok(Db {
            conn: Mutex::new(conn),
        })
    }

    pub fn in_memory() -> Result<Db> {
        let conn = Connection::open_in_memory().map_err(|e| Error::Sqlite(e.to_string()))?;
        conn.execute_batch(schema::DDL)
            .map_err(|e| Error::Sqlite(format!("schema init failed: {e}")))?;
        schema::migrate(&conn)?;
        Ok(Db {
            conn: Mutex::new(conn),
        })
    }

    pub(super) fn lock(&self) -> std::sync::MutexGuard<'_, Connection> {
        self.conn.lock().unwrap_or_else(|p| p.into_inner())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::{DirCreateRecord, RecordStatus, SourceKind};

    fn seed(db: &Db) -> i64 {
        db.add_root(r"C:\appdir-test", 1_000).unwrap();
        let rec = DirCreateRecord {
            directory_path: r"C:\appdir-test\created".to_string(),
            monitor_root: r"C:\appdir-test".to_string(),
            exe_path: r"C:\tools\setup.exe".to_string(),
            exe_name: "setup.exe".to_string(),
            creator_pid: 1234,
            created_at_ms: 2_000,
            observed_at_ms: 2_000,
            capture_source: SourceKind::Sim,
            attribution_confidence: "sim".to_string(),
        };
        match db.insert_or_reregister(&rec).unwrap() {
            InsertOutcome::Recorded { directory_id } => directory_id,
            other => panic!("unexpected insert outcome: {other:?}"),
        }
    }

    /// 删除账本记录只动 SQLite: 目录行消失, 应用行保留 (exe 仍是已知程序)。
    #[test]
    fn delete_dir_records_removes_rows_only() {
        let db = Db::in_memory().unwrap();
        let id = seed(&db);
        assert_eq!(db.all_dirs().unwrap().len(), 1);

        assert_eq!(db.delete_dir_records(&[id]).unwrap(), 1);
        assert!(db.all_dirs().unwrap().is_empty());
        assert!(db.dir_by_path(r"C:\appdir-test\created").unwrap().is_none());
        // 程序条目保留, 仍可被注册表采集当作已知 exe。
        assert!(db.known_apps().unwrap().iter().any(|(_, a)| *a >= 1));
    }

    #[test]
    fn clean_does_not_erase_a_replaced_registration() {
        let db = Db::in_memory().unwrap();
        let id = seed(&db);
        assert!(!db.delete_cleaned_record(id, r"C:\appdir-test\created", 1_999).unwrap());
        assert!(db.dir_by_path(r"C:\appdir-test\created").unwrap().is_some());
        let path = db.all_dirs().unwrap().pop().unwrap().directory_path;
        assert!(db.delete_cleaned_record(id, &path, 2_000).unwrap());
        assert!(db.all_dirs().unwrap().is_empty());
    }

    /// 删除不存在的 id 不报错, 返回 0。
    #[test]
    fn delete_dir_records_missing_id_is_noop() {
        let db = Db::in_memory().unwrap();
        assert_eq!(db.delete_dir_records(&[424242]).unwrap(), 0);
    }

    /// 目录被标记 Missing 后仍然保留在账本里, 直到显式删除记录。
    #[test]
    fn missing_rows_survive_until_record_deleted() {
        let db = Db::in_memory().unwrap();
        let id = seed(&db);
        db.set_status(id, RecordStatus::Missing, 3_000).unwrap();
        let rows = db.all_dirs().unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].record_status, RecordStatus::Missing);

        db.delete_dir_records(&[id]).unwrap();
        assert!(db.all_dirs().unwrap().is_empty());
    }
}
