//! 連線契約（規格 §2.3、§5）。
//!
//! 開啟順序：在任何交易之前、交易之外，依序執行
//! 1. `PRAGMA foreign_keys = ON`（per-connection，不持久化，交易內無效）
//! 2. `PRAGMA recursive_triggers = ON`（讓 REPLACE 的隱含 DELETE 觸發歷史保護）
//! 3. 檔案時 `PRAGMA journal_mode = WAL`（用 `pragma_update_and_check`，它會回傳一列）
//! 4. `PRAGMA busy_timeout = 5000`（Windows 雙寫者遇到飢餓時由 BEGIN 重試延長等待）
//! 5. 斷言 `foreign_keys=1`、`recursive_triggers=1`、`legacy_alter_table=0`
//! 6. 套用 migration（migration 交易外暫關 FK，結束後恢復為 1）
//! 7. 再斷言 migration 後 `foreign_keys=1`
//!
//! 所有寫入 API 一律 `BEGIN IMMEDIATE`（WAL 下避免 `BUSY_SNAPSHOT`），由各寫入函式負責。
//! 路徑只出現在 [`open_path`]；測試一律 in-memory 或 tempfile。

use std::path::Path;
use std::time::Duration;

pub use rusqlite::Connection;

use crate::migrate::migrate;

/// `PRAGMA busy_timeout`（毫秒）；Windows 的排程粒度會放大雙寫入者飢餓，由 BEGIN 重試處理。
pub const BUSY_TIMEOUT_MS: u32 = 5000;

/// store 層錯誤。
#[derive(Debug, thiserror::Error)]
pub enum StoreError {
    /// 底層 SQLite 錯誤。
    #[error("sqlite 錯誤：{0}")]
    Sqlite(#[from] rusqlite::Error),
    /// 連線契約違反：開啟後 `PRAGMA foreign_keys` 不是 1。
    #[error("連線契約違反：foreign_keys 未啟用")]
    ForeignKeysDisabled,
    /// 連線契約違反：開啟後 `PRAGMA recursive_triggers` 不是 1。
    #[error("連線契約違反：recursive_triggers 未啟用")]
    RecursiveTriggersDisabled,
    /// Root mode refused a state database whose owner does not match the configured Core UID.
    #[error("state database owner 與 Core UID 不符")]
    StateOwnershipMismatch,
    /// 指定版本的 migration 執行失敗（整批已 rollback）。
    #[error("migration {version} 失敗：{source}")]
    Migration {
        /// 失敗的 migration 版本號。
        version: u32,
        /// 底層 SQLite 錯誤。
        #[source]
        source: rusqlite::Error,
    },
    /// 指定版本的 migration 留下外鍵違反（整批已 rollback）。
    #[error("migration {version} 留下外鍵違反：{violations} 列")]
    ForeignKeyCheck {
        /// 失敗的 migration 版本號。
        version: u32,
        /// 違反外鍵的列數。
        violations: usize,
    },
    /// JSON data persisted in the schema is malformed or cannot be encoded.
    #[error("JSON 資料錯誤：{0}")]
    Json(#[from] serde_json::Error),
    /// A persisted row violates a domain-level invariant.
    #[error("持久化資料不符合領域契約：{0}")]
    InvalidData(String),
    /// A HeadMerged event did not identify the current queue head.
    #[error("merge queue head mismatch：預期 {claim}@{ready_seq}，目前 head={actual_head:?}")]
    MergeQueueHeadMismatch {
        claim: String,
        ready_seq: u64,
        actual_head: Option<(String, u64)>,
    },
}

/// 開啟 in-memory 資料庫，套用連線契約與全部 migration。
pub fn open_in_memory() -> Result<Connection, StoreError> {
    let mut conn = Connection::open_in_memory()?;
    configure(&conn, false)?;
    migrate(&mut conn)?;
    assert_foreign_keys_enabled(&conn)?;
    Ok(conn)
}

/// 開啟（或建立）檔案資料庫，套用連線契約（含 WAL）與全部 migration。
pub fn open_path(path: &Path) -> Result<Connection, StoreError> {
    let mut conn = Connection::open(path)?;
    configure(&conn, true)?;
    migrate(&mut conn)?;
    assert_foreign_keys_enabled(&conn)?;
    Ok(conn)
}

/// Open an existing database without migration or write access for monitor reads.
pub fn open_read_only(path: &Path) -> Result<Connection, StoreError> {
    let conn = Connection::open_with_flags(
        path,
        rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY | rusqlite::OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )?;
    conn.busy_timeout(Duration::from_millis(u64::from(BUSY_TIMEOUT_MS)))?;
    conn.pragma_update(None, "foreign_keys", "ON")?;
    conn.pragma_update(None, "recursive_triggers", "ON")?;
    let fk: i64 = conn.pragma_query_value(None, "foreign_keys", |row| row.get(0))?;
    if fk != 1 {
        return Err(StoreError::ForeignKeysDisabled);
    }
    let recursive: i64 = conn.pragma_query_value(None, "recursive_triggers", |row| row.get(0))?;
    if recursive != 1 {
        return Err(StoreError::RecursiveTriggersDisabled);
    }
    conn.pragma_update(None, "query_only", "ON")?;
    Ok(conn)
}

fn configure(conn: &Connection, file_backed: bool) -> Result<(), StoreError> {
    conn.pragma_update(None, "foreign_keys", "ON")?;
    conn.pragma_update(None, "recursive_triggers", "ON")?;
    if file_backed {
        let _mode: String =
            conn.pragma_update_and_check(None, "journal_mode", "WAL", |row| row.get(0))?;
    }
    conn.pragma_update(None, "busy_timeout", BUSY_TIMEOUT_MS)?;

    let fk: i64 = conn.pragma_query_value(None, "foreign_keys", |row| row.get(0))?;
    if fk != 1 {
        return Err(StoreError::ForeignKeysDisabled);
    }
    let recursive: i64 = conn.pragma_query_value(None, "recursive_triggers", |row| row.get(0))?;
    if recursive != 1 {
        return Err(StoreError::RecursiveTriggersDisabled);
    }
    let legacy_alter_table: i64 =
        conn.pragma_query_value(None, "legacy_alter_table", |row| row.get(0))?;
    if legacy_alter_table != 0 {
        return Err(StoreError::InvalidData(
            "連線契約違反：legacy_alter_table 必須為 0".to_string(),
        ));
    }
    Ok(())
}

fn assert_foreign_keys_enabled(conn: &Connection) -> Result<(), StoreError> {
    let fk: i64 = conn.pragma_query_value(None, "foreign_keys", |row| row.get(0))?;
    if fk != 1 {
        return Err(StoreError::ForeignKeysDisabled);
    }
    Ok(())
}
