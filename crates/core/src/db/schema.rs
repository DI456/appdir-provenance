//! SQLite schema, row structs, and migrations.

use crate::error::{Error, Result};
use crate::types::{DbPath, RecordStatus};
use rusqlite::Connection;

pub const SCHEMA_VERSION: i64 = 3;

#[derive(Debug, Clone)]
pub struct AppRow {
    pub app_id: i64,
    pub exe_path: DbPath,
    pub exe_name: String,
    pub first_seen_ms: i64,
    pub last_seen_ms: i64,
}

#[derive(Debug, Clone)]
pub struct DirRow {
    pub directory_id: i64,
    pub app_id: i64,
    pub directory_path: DbPath,
    pub monitor_root: DbPath,
    pub creator_pid: u32,
    pub created_at_ms: i64,
    pub updated_at_ms: i64,
    pub record_status: RecordStatus,
    pub capture_source: String,
    pub attribution_confidence: String,
}

impl DirRow {
    pub(super) fn from_row(r: &rusqlite::Row<'_>) -> rusqlite::Result<Self> {
        let status: String = r.get(7)?;
        let capture_source: String = r.get(8)?;
        let attribution_confidence: String = r.get(9)?;
        Ok(DirRow {
            directory_id: r.get(0)?,
            app_id: r.get(1)?,
            directory_path: r.get(2)?,
            monitor_root: r.get(3)?,
            creator_pid: r.get::<_, i64>(4)? as u32,
            created_at_ms: r.get(5)?,
            updated_at_ms: r.get(6)?,
            record_status: RecordStatus::parse(&status).unwrap_or(RecordStatus::NeedsReview),
            capture_source,
            attribution_confidence,
        })
    }
}

#[derive(Debug, Clone)]
pub struct IgnoredRow {
    pub observed_at_ms: i64,
    pub reason: String,
    pub directory_path: DbPath,
    pub creator_pid: u32,
    pub exe_path: Option<DbPath>,
}

/// 注册表账本中的一条记录 (对应 registry_events 行)。
#[derive(Debug, Clone)]
pub struct RegRow {
    pub reg_id: i64,
    pub app_id: i64,
    pub pid: u32,
    pub op: String,
    pub key_path: String,
    pub value_name: String,
    pub event_at_ms: i64,
}

/// 注册表账本按 exe 聚合的概览行。
#[derive(Debug, Clone)]
pub struct RegAppSummary {
    pub app_id: i64,
    pub exe_path: String,
    pub exe_name: String,
    pub event_count: i64,
}

/// 符号链接账本中的一条记录 (GUI 符号链接页签创建时写入)。
#[derive(Debug, Clone)]
pub struct SymlinkRecord {
    pub link_path: DbPath,
    pub target_path: DbPath,
    pub created_at_ms: i64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InsertOutcome {
    Recorded { directory_id: i64 },
    Reregistered { directory_id: i64 },
    AlreadyRegistered { directory_id: i64 },
}

pub(super) const DDL: &str = r#"
PRAGMA journal_mode = WAL;
PRAGMA synchronous = NORMAL;
PRAGMA foreign_keys = ON;

CREATE TABLE IF NOT EXISTS meta (
    key   TEXT PRIMARY KEY,
    value TEXT NOT NULL
);

CREATE TABLE IF NOT EXISTS monitor_roots (
    root_id       INTEGER PRIMARY KEY,
    root_path     TEXT NOT NULL UNIQUE,
    root_key      TEXT NOT NULL UNIQUE,
    enabled       INTEGER NOT NULL DEFAULT 1,
    added_at_ms   INTEGER NOT NULL
);

CREATE TABLE IF NOT EXISTS applications (
    app_id        INTEGER PRIMARY KEY,
    exe_path      TEXT NOT NULL UNIQUE,
    exe_key       TEXT NOT NULL UNIQUE,
    exe_name      TEXT NOT NULL,
    first_seen_ms INTEGER NOT NULL,
    last_seen_ms  INTEGER NOT NULL
);

CREATE TABLE IF NOT EXISTS directories (
    directory_id   INTEGER PRIMARY KEY,
    app_id         INTEGER NOT NULL REFERENCES applications(app_id),
    directory_path TEXT NOT NULL UNIQUE,
    dir_key        TEXT NOT NULL UNIQUE,
    monitor_root   TEXT NOT NULL,
    creator_pid    INTEGER NOT NULL,
    capture_source TEXT NOT NULL DEFAULT 'sim',
    confidence     TEXT NOT NULL DEFAULT 'scripted-exact',
    created_at_ms  INTEGER NOT NULL,
    updated_at_ms  INTEGER NOT NULL,
    record_status  TEXT NOT NULL
);

CREATE TABLE IF NOT EXISTS symlink_records (
    record_id     INTEGER PRIMARY KEY,
    link_path     TEXT NOT NULL UNIQUE,
    target_path   TEXT NOT NULL,
    created_at_ms INTEGER NOT NULL
);

CREATE INDEX IF NOT EXISTS idx_directories_app    ON directories(app_id);
CREATE INDEX IF NOT EXISTS idx_directories_status ON directories(record_status);
CREATE INDEX IF NOT EXISTS idx_applications_name  ON applications(exe_name);

CREATE TABLE IF NOT EXISTS ignored_events (
    ignored_id      INTEGER PRIMARY KEY,
    observed_at_ms  INTEGER NOT NULL,
    reason          TEXT NOT NULL,
    directory_path  TEXT NOT NULL,
    creator_pid     INTEGER NOT NULL,
    exe_path        TEXT
);

CREATE INDEX IF NOT EXISTS idx_ignored_reason ON ignored_events(reason);

CREATE TABLE IF NOT EXISTS registry_events (
    reg_id        INTEGER PRIMARY KEY,
    app_id        INTEGER NOT NULL REFERENCES applications(app_id) ON DELETE CASCADE,
    pid           INTEGER NOT NULL,
    op            TEXT NOT NULL,
    key_path      TEXT NOT NULL,
    value_name    TEXT NOT NULL,
    event_at_ms   INTEGER NOT NULL
);

CREATE INDEX IF NOT EXISTS idx_reg_app ON registry_events(app_id);
CREATE UNIQUE INDEX IF NOT EXISTS idx_reg_dedup
    ON registry_events(app_id, op, key_path, value_name);
"#;

/// Migration for databases created before source/confidence columns existed. Old rows
/// were all written by the sim source, so the backfill values match their provenance.
pub(super) fn migrate(conn: &Connection) -> Result<()> {
    let has_source: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM pragma_table_info('directories') WHERE name = 'capture_source'",
            [],
            |r| r.get(0),
        )
        .map_err(|e| Error::Sqlite(e.to_string()))?;
    if has_source == 0 {
        conn.execute_batch(
            "ALTER TABLE directories ADD COLUMN capture_source TEXT NOT NULL DEFAULT 'sim';
             ALTER TABLE directories ADD COLUMN confidence TEXT NOT NULL DEFAULT 'scripted-exact';",
        )
        .map_err(|e| Error::Sqlite(format!("schema migration failed: {e}")))?;
    }
    Ok(())
}
