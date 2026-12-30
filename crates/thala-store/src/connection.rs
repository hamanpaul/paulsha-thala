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

use std::fs::{self, File, OpenOptions};
use std::io;
use std::ops::{Deref, DerefMut};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

pub use rusqlite::Connection;

use crate::migrate::{migrate, MIGRATIONS};
use rusqlite::OptionalExtension;
use thala_domain::release::{schema_open_verdict, SchemaOpenVerdict, SchemaRangeRecord};

/// `PRAGMA busy_timeout`（毫秒）；Windows 的排程粒度會放大雙寫入者飢餓，由 BEGIN 重試處理。
pub const BUSY_TIMEOUT_MS: u32 = 5000;

/// store 層錯誤。
#[derive(Debug, thiserror::Error)]
pub enum StoreError {
    #[error("claim 或所屬 repo 已暫停")]
    ClaimPaused,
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
    /// 執行中的 binary 不認得資料庫 schema 版本。
    #[error("資料庫 schema 較新：db={db}, binary_max={max_known}")]
    SchemaNewerThanBinary { db: u32, max_known: u32 },
    /// 資料庫 schema 需要由 Core 升級，或目前 binary 不可寫入。
    #[error("資料庫 schema 需要 migration：db={db}, required={required}")]
    SchemaNeedsMigration { db: u32, required: u32 },
    /// 維護排他鎖仍由還原程序持有。
    #[error("資料庫維護進行中")]
    MaintenanceInProgress,
    /// 維護鎖檔無效或不可安全建立。
    #[error("資料庫維護鎖無效：{0}")]
    MaintenanceLockInvalid(String),
    /// CLI intake is closed by the durable dispatch gate.
    #[error("目前不收新 claim")]
    IntakeClosed,
    /// Business writes are frozen while a release switch is in progress.
    #[error("維護中")]
    ReleaseSwitchInProgress,
    /// A UID pool has no unleased identity available for this launch.
    #[error("UID pool exhausted: {pool:?}")]
    UidPoolExhausted {
        pool: thala_domain::job::UidPoolKind,
    },
    /// A subscription cannot accept another slot or quota reservation.
    #[error("subscription reservation rejected: {0}")]
    SubscriptionReservation(thala_domain::resource::SubscriptionReservationError),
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

/// SQLite 連線與維護共享鎖的生命週期憑據。
///
/// Drop 先關閉 SQLite，再明確釋放共享鎖（含 fork 繼承描述元的情況）。
pub struct StoreConnectionReceipt {
    connection: Option<Box<Connection>>,
    maintenance_lock: File,
    reader: Option<Arc<Mutex<crate::facts::RuntimeSnapshotFacts>>>,
}

impl std::fmt::Debug for StoreConnectionReceipt {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("StoreConnectionReceipt")
            .field("connection", &self.connection)
            .field("maintenance_lock", &self.maintenance_lock)
            .finish()
    }
}

impl StoreConnectionReceipt {
    fn new(connection: Connection, maintenance_lock: File, track_reads: bool) -> Self {
        let connection = Box::new(connection);
        let reader = track_reads.then(|| crate::facts::register_reader(&connection));
        Self {
            connection: Some(connection),
            maintenance_lock,
            reader,
        }
    }
}

impl Deref for StoreConnectionReceipt {
    type Target = Connection;

    fn deref(&self) -> &Self::Target {
        self.connection.as_deref().expect("live store connection")
    }
}

impl DerefMut for StoreConnectionReceipt {
    fn deref_mut(&mut self) -> &mut Self::Target {
        // 可透過 &mut Connection 交換整條連線，之後一律走完整讀取。
        self.reader = None;
        self.connection
            .as_deref_mut()
            .expect("live store connection")
    }
}

impl Drop for StoreConnectionReceipt {
    #[allow(clippy::incompatible_msrv)] // Workspace pins the std file-lock API.
    fn drop(&mut self) {
        // Close SQLite before releasing its protection. close(fd) alone is insufficient when
        // another thread forked: that child can still own the same open-file description.
        self.reader = None;
        drop(self.connection.take());
        let _ = self.maintenance_lock.unlock();
    }
}

/// §13.4「TEMP 稽核觸發器」（規格 §4.13、§13.5 第 12 列；r3 finding 3）。
///
/// 對 `MUTATION_ATTEST_TABLES`逐表建立三個 TEMP 觸發器 `<t>_mutation_attest_{insert,update,delete}`；
/// 冪等（`IF NOT EXISTS`）。`require_all=true`：任一表不在 main 或建立失敗 → Err（開檔失敗，fail-closed），
/// 並以 `sqlite_temp_master` 斷言每張表三個觸發器的總數。`require_all=false`：只為已存在於 main 的表建立（供 migration
/// 前段使用）；main 尚無 `mutation_audit`（schema < 6）時不建立任何觸發器。
pub(crate) fn install_mutation_attest(
    conn: &Connection,
    require_all: bool,
) -> Result<(), StoreError> {
    use crate::immutability::MUTATION_ATTEST_TABLES;
    // migration 的每一階段仍須核對 main 和 TEMP。一次讀取各自的名稱，
    // 避免對每張表重掃 sqlite_master，以及重複解析已安裝的觸發器 SQL。
    let names = |sql: &str| -> Result<std::collections::BTreeSet<String>, StoreError> {
        let mut statement = conn.prepare(sql)?;
        let rows = statement.query_map([], |row| row.get(0))?;
        Ok(rows.collect::<Result<_, _>>()?)
    };
    let tables = names("SELECT name FROM main.sqlite_master WHERE type = 'table'")?;
    if !tables.contains("mutation_audit") {
        if require_all {
            return Err(StoreError::InvalidData(
                "TEMP 稽核觸發器無法安裝：main 缺少 mutation_audit".into(),
            ));
        }
        return Ok(());
    }
    let triggers = names("SELECT name FROM sqlite_temp_master WHERE type = 'trigger'")?;
    for table in MUTATION_ATTEST_TABLES {
        if !table
            .bytes()
            .all(|byte| byte.is_ascii_lowercase() || byte == b'_')
        {
            return Err(StoreError::InvalidData(format!(
                "TEMP 稽核觸發器的表名不合法：{table}"
            )));
        }
        if !tables.contains(*table) {
            if require_all {
                return Err(StoreError::InvalidData(format!(
                    "TEMP 稽核觸發器無法安裝：main 缺少 {table}"
                )));
            }
            continue;
        }
        for (op, event, row) in [
            ("insert", "INSERT", "NEW"),
            ("update", "UPDATE", "NEW"),
            ("delete", "DELETE", "OLD"),
        ] {
            let name = format!("{table}_mutation_attest_{op}");
            if triggers.contains(&name) {
                continue;
            }
            conn.execute_batch(&format!(
                "CREATE TEMP TRIGGER IF NOT EXISTS {name} AFTER {event} ON main.{table}
                   BEGIN INSERT INTO mutation_audit(table_name, row_id, op, kind, facts_seq_hint) VALUES ('{table}', {row}.rowid, '{op}', 'attested', (SELECT s.next FROM sequence s WHERE s.name = 'facts')); END;"
            ))?;
        }
    }
    if require_all {
        let installed: i64 = conn.query_row(
            "SELECT count(*) FROM sqlite_temp_master WHERE type = 'trigger'",
            [],
            |row| row.get(0),
        )?;
        let expected = MUTATION_ATTEST_TABLES.len() * 3;
        if usize::try_from(installed).ok() != Some(expected) {
            return Err(StoreError::InvalidData(format!(
                "TEMP 稽核觸發器數量不符：expected={expected}, actual={installed}"
            )));
        }
    }
    Ok(())
}

/// 開啟 in-memory 資料庫，套用連線契約與全部 migration。
pub fn open_in_memory() -> Result<Connection, StoreError> {
    #[cfg(feature = "fixtures")]
    let mut seed = {
        // 只有 fixture 建立期間會共用範本。等到各自的 TEMP 觸發器就緒才讓下一個副本
        // 初始化，避免多個執行緒同時編譯整組 DDL。回傳前釋放鎖，後續交易各自執行。
        static EMPTY: Mutex<Option<Connection>> = Mutex::new(None);
        if COPY_FIXTURE.replace(false) {
            EMPTY.lock().ok()
        } else {
            None
        }
    };
    let mut conn = Connection::open_in_memory()?;
    configure(&conn, false)?;
    #[cfg(feature = "fixtures")]
    let copied = match &mut seed {
        Some(seed) => copy_fixture_main(seed, &mut conn)?,
        None => false,
    };
    #[cfg(not(feature = "fixtures"))]
    let copied = false;
    if !copied {
        migrate(&mut conn)?;
    }
    install_mutation_attest(&conn, true)?;
    assert_foreign_keys_enabled(&conn)?;
    Ok(conn)
}

#[cfg(feature = "fixtures")]
thread_local! {
    // 只供緊接著的單次開啟使用，進入開檔點即取走，連線出錯或初始化範本也不會沿用。
    static COPY_FIXTURE: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// fixture 與一般連線共用唯一的開檔及稽核流程。只有 fixture 可複製初始 main。
#[cfg(feature = "fixtures")]
pub fn open_fixture_in_memory() -> Result<Connection, StoreError> {
    COPY_FIXTURE.set(true);
    open_in_memory()
}

#[cfg(feature = "fixtures")]
fn copy_fixture_main(
    seed: &mut Option<Connection>,
    conn: &mut Connection,
) -> Result<bool, StoreError> {
    use rusqlite::backup::{Backup, StepResult};

    let template = match seed.as_ref() {
        Some(template) => template,
        None => seed.insert(open_in_memory()?),
    };
    Ok(matches!(
        Backup::new(template, conn).and_then(|backup| backup.step(-1)),
        Ok(StepResult::Done)
    ))
}

/// 開啟既有資料庫並檢查編譯期 schema 相容範圍；此入口不執行 migration。
pub fn open_checked(
    path: &Path,
    range: &SchemaRangeRecord,
    want_write: bool,
) -> Result<StoreConnectionReceipt, StoreError> {
    let maintenance_lock = lock_maintenance_shared(path)?;
    let flags = if want_write {
        rusqlite::OpenFlags::SQLITE_OPEN_READ_WRITE | rusqlite::OpenFlags::SQLITE_OPEN_NO_MUTEX
    } else {
        rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY | rusqlite::OpenFlags::SQLITE_OPEN_NO_MUTEX
    };
    let connection = Connection::open_with_flags(path, flags)?;
    test_support_pause_after_open()?;
    configure_checked(&connection)?;

    let db_version: u32 = connection.pragma_query_value(None, "user_version", |row| row.get(0))?;
    let compat = if db_version > range.readable_max {
        schema_compat(&connection, db_version)?
    } else {
        None
    };
    match schema_open_verdict(range, db_version, compat) {
        SchemaOpenVerdict::TooNew { db, max_known } => {
            return Err(StoreError::SchemaNewerThanBinary { db, max_known });
        }
        SchemaOpenVerdict::NeedsMigration { db, target } => {
            return Err(StoreError::SchemaNeedsMigration {
                db,
                required: target,
            });
        }
        SchemaOpenVerdict::ReadOnly if want_write => {
            return Err(StoreError::SchemaNeedsMigration {
                db: db_version,
                required: range.writable_min,
            });
        }
        SchemaOpenVerdict::ReadWrite | SchemaOpenVerdict::ReadOnly => {}
    }

    if want_write {
        let _mode: String =
            connection.pragma_update_and_check(None, "journal_mode", "WAL", |row| row.get(0))?;
        // 只有 schema ≥ 6 才有 mutation_audit；更舊的版本只會在模擬舊 binary 範圍的測試中以寫入模式開啟。
        install_mutation_attest(&connection, db_version >= 6)?;
    } else {
        connection.pragma_update(None, "query_only", "ON")?;
    }
    Ok(StoreConnectionReceipt::new(
        connection,
        maintenance_lock,
        true,
    ))
}

/// 只供 Core 初始化或經 Switched promotion 啟動時升級 schema。
///
/// `guard` 為 None 時只接受尚未初始化的資料庫；有 promotion id 時，該 promotion
/// 必須在 migration 交易內仍處於 `switched`。初始化資料由 `seed` 在同一交易提交前寫入。
#[allow(clippy::type_complexity)]
pub fn open_for_migration(
    path: &Path,
    guard: Option<&str>,
    seed: Option<&dyn Fn(&rusqlite::Transaction<'_>) -> Result<(), StoreError>>,
) -> Result<StoreConnectionReceipt, StoreError> {
    open_migration(path, guard, None, seed, MIGRATIONS)
}

/// Same as [`open_for_migration`], with a check that runs inside the migration transaction
/// before any schema SQL. The post-migration `seed` still runs after `user_version` advances.
#[allow(clippy::type_complexity)]
pub fn open_for_migration_with_prelude(
    path: &Path,
    guard: Option<&str>,
    prelude: &dyn Fn(&rusqlite::Transaction<'_>) -> Result<(), StoreError>,
    seed: Option<&dyn Fn(&rusqlite::Transaction<'_>) -> Result<(), StoreError>>,
) -> Result<StoreConnectionReceipt, StoreError> {
    open_migration(path, guard, Some(prelude), seed, MIGRATIONS)
}

/// release fixture 接在最後一個正式 migration 之後；呼叫端在同一交易提供完整的 release guard。
#[cfg(feature = "test-support")]
pub fn open_for_fixture_migration(
    path: &Path,
    guard: &str,
    seed: &dyn Fn(&rusqlite::Transaction<'_>) -> Result<(), StoreError>,
) -> Result<StoreConnectionReceipt, StoreError> {
    open_migration(
        path,
        Some(guard),
        None,
        Some(seed),
        &crate::migrate::registered_migrations(),
    )
}

/// Fixture migration whose prelude sees the pre-upgrade `user_version` in the same transaction.
#[cfg(feature = "test-support")]
#[allow(clippy::type_complexity)]
pub fn open_for_fixture_migration_with_prelude(
    path: &Path,
    guard: &str,
    prelude: &dyn Fn(&rusqlite::Transaction<'_>) -> Result<(), StoreError>,
    seed: &dyn Fn(&rusqlite::Transaction<'_>) -> Result<(), StoreError>,
) -> Result<StoreConnectionReceipt, StoreError> {
    open_migration(
        path,
        Some(guard),
        Some(prelude),
        Some(seed),
        &crate::migrate::registered_migrations(),
    )
}

#[allow(clippy::type_complexity)]
fn open_migration(
    path: &Path,
    guard: Option<&str>,
    prelude: Option<&dyn Fn(&rusqlite::Transaction<'_>) -> Result<(), StoreError>>,
    seed: Option<&dyn Fn(&rusqlite::Transaction<'_>) -> Result<(), StoreError>>,
    migrations: &[(u32, &str)],
) -> Result<StoreConnectionReceipt, StoreError> {
    let maintenance_lock = lock_maintenance_shared(path)?;
    let max_known = migrations
        .iter()
        .map(|(version, _)| *version)
        .max()
        .unwrap_or(0);
    let database_exists = match fs::symlink_metadata(path) {
        Ok(_) => true,
        Err(error) if error.kind() == io::ErrorKind::NotFound => false,
        Err(error) => {
            return Err(StoreError::InvalidData(format!(
                "無法檢查資料庫路徑：{error}"
            )))
        }
    };
    if !database_exists && guard.is_some() {
        return Err(StoreError::SchemaNeedsMigration {
            db: 0,
            required: max_known,
        });
    }

    let mut flags =
        rusqlite::OpenFlags::SQLITE_OPEN_READ_WRITE | rusqlite::OpenFlags::SQLITE_OPEN_NO_MUTEX;
    if !database_exists {
        flags |= rusqlite::OpenFlags::SQLITE_OPEN_CREATE;
    }
    let connection = Connection::open_with_flags(path, flags)?;
    test_support_pause_after_open()?;
    let before: u32 = connection.pragma_query_value(None, "user_version", |row| row.get(0))?;
    if before > max_known {
        return Err(StoreError::SchemaNewerThanBinary {
            db: before,
            max_known,
        });
    }
    if guard.is_none() && before != 0 {
        return Err(StoreError::SchemaNeedsMigration {
            db: before,
            required: max_known,
        });
    }
    configure(&connection, true)?;

    let guard_and_seed = |tx: &rusqlite::Transaction<'_>| -> Result<(), StoreError> {
        if let Some(promotion_id) = guard {
            let state: Option<String> = tx
                .query_row(
                    "SELECT state FROM release_promotions WHERE promotion_id = ?1",
                    [promotion_id],
                    |row| row.get(0),
                )
                .optional()?;
            if state.as_deref() != Some("switched") {
                return Err(StoreError::SchemaNeedsMigration {
                    db: before,
                    required: max_known,
                });
            }
        }
        if let Some(seed) = seed {
            seed(tx)?;
        }
        Ok(())
    };

    let mut connection = connection;
    crate::migrate::migrate_with_hooks(
        &mut connection,
        migrations,
        prelude,
        Some(&guard_and_seed),
    )?;
    install_mutation_attest(&connection, true)?;
    assert_foreign_keys_enabled(&connection)?;
    Ok(StoreConnectionReceipt::new(
        connection,
        maintenance_lock,
        false,
    ))
}

/// 嘗試取得 `<db>.maint` 的非阻塞維護排他鎖。
// M4 §9.7 requires std file locking; the pinned toolchain is newer than the workspace MSRV.
#[allow(clippy::incompatible_msrv)]
pub fn try_lock_maintenance_exclusive(path: &Path) -> Result<File, StoreError> {
    let lock = open_maintenance_lock(path)?;
    match lock.try_lock() {
        Ok(()) => Ok(lock),
        Err(std::fs::TryLockError::WouldBlock) => Err(StoreError::MaintenanceInProgress),
        Err(std::fs::TryLockError::Error(error)) => {
            Err(StoreError::MaintenanceLockInvalid(error.to_string()))
        }
    }
}

/// 以已持有的 `<db>.maint` 排他鎖開啟原始資料庫，不做 schema 檢查或另取共享鎖。
pub fn open_for_restore(path: &Path, lock: &File) -> Result<Connection, StoreError> {
    #[cfg(not(unix))]
    {
        let _ = (path, lock);
        Err(StoreError::MaintenanceLockInvalid(
            "此平台無法驗證維護鎖描述元的檔案身分".to_owned(),
        ))
    }
    #[cfg(unix)]
    {
        let lock_path = maintenance_path(path);
        let path_metadata = fs::symlink_metadata(&lock_path)
            .map_err(|error| StoreError::MaintenanceLockInvalid(error.to_string()))?;
        let lock_metadata = lock
            .metadata()
            .map_err(|error| StoreError::MaintenanceLockInvalid(error.to_string()))?;
        if path_metadata.file_type().is_symlink()
            || !path_metadata.file_type().is_file()
            || !same_file(&path_metadata, &lock_metadata)
        {
            return Err(StoreError::MaintenanceLockInvalid(
                "描述元不是此資料庫的維護鎖".to_owned(),
            ));
        }
        let connection = Connection::open_with_flags(
            path,
            rusqlite::OpenFlags::SQLITE_OPEN_READ_WRITE | rusqlite::OpenFlags::SQLITE_OPEN_NO_MUTEX,
        )?;
        test_support_pause_after_open()?;
        Ok(connection)
    }
}

/// 開啟（或建立）檔案資料庫，套用連線契約（含 WAL）與全部 migration。
#[cfg(any(test, feature = "test-support"))]
pub fn open_path(path: &Path) -> Result<StoreConnectionReceipt, StoreError> {
    let maintenance_lock = lock_maintenance_shared(path)?;
    let mut conn = Connection::open(path)?;
    test_support_pause_after_open()?;
    configure(&conn, true)?;
    migrate(&mut conn)?;
    install_mutation_attest(&conn, true)?;
    assert_foreign_keys_enabled(&conn)?;
    Ok(StoreConnectionReceipt::new(conn, maintenance_lock, false))
}

/// Open an existing database without migration or write access for monitor reads.
pub fn open_read_only(path: &Path) -> Result<StoreConnectionReceipt, StoreError> {
    let maintenance_lock = lock_maintenance_shared(path)?;
    let conn = Connection::open_with_flags(
        path,
        rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY | rusqlite::OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )?;
    test_support_pause_after_open()?;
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
    Ok(StoreConnectionReceipt::new(conn, maintenance_lock, true))
}

#[cfg(feature = "test-support")]
fn test_support_pause_after_open() -> Result<(), StoreError> {
    let Some(marker) = std::env::var_os("THALA_TEST_STORE_OPEN_PAUSE") else {
        return Ok(());
    };
    let marker = PathBuf::from(marker);
    let entered = PathBuf::from(format!("{}.entered", marker.display()));
    fs::write(&entered, b"opened")
        .map_err(|error| StoreError::InvalidData(format!("test-support pause marker: {error}")))?;
    let started = Instant::now();
    while marker.exists() && started.elapsed() < Duration::from_secs(60) {
        thread::sleep(Duration::from_millis(10));
    }
    Ok(())
}

#[cfg(not(feature = "test-support"))]
fn test_support_pause_after_open() -> Result<(), StoreError> {
    Ok(())
}

/// 檢查讀取是否排除髒讀與主庫以外的資料表。可寫連線會安裝 TEMP 稽核觸發器。
/// 呼叫端仍須確認讀取交易、資料版本及同一連線的寫入。
pub fn main_reads_are_isolated(connection: &Connection) -> rusqlite::Result<bool> {
    if connection
        .prepare_cached("PRAGMA read_uncommitted")?
        .query_row([], |r| r.get::<_, bool>(0))?
    {
        return Ok(false);
    }
    let mut dbs = connection.prepare_cached("PRAGMA database_list")?;
    let mut rows = dbs.query([])?;
    let Some(main) = rows.next()? else {
        return Ok(false);
    };
    if main.get_ref(1)? != rusqlite::types::ValueRef::Text(b"main") {
        return Ok(false);
    }
    let Some(temp) = rows.next()? else {
        return Ok(true);
    };
    if temp.get_ref(1)? != rusqlite::types::ValueRef::Text(b"temp") || rows.next()?.is_some() {
        return Ok(false);
    }
    connection
        .prepare_cached(
            "SELECT NOT EXISTS (SELECT 1 FROM temp.sqlite_schema WHERE type <> 'trigger')",
        )?
        .query_row([], |r| r.get(0))
}

fn configure_checked(conn: &Connection) -> Result<(), StoreError> {
    conn.pragma_update(None, "foreign_keys", "ON")?;
    conn.pragma_update(None, "recursive_triggers", "ON")?;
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

fn schema_compat(conn: &Connection, version: u32) -> Result<Option<(u32, u32)>, StoreError> {
    let table_exists: bool = conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = 'schema_compat')",
        [],
        |row| row.get(0),
    )?;
    if !table_exists {
        return Ok(None);
    }
    conn.query_row(
        "SELECT min_reader, min_writer FROM schema_compat WHERE version = ?1",
        [version],
        |row| Ok((row.get(0)?, row.get(1)?)),
    )
    .optional()
    .map_err(StoreError::from)
}

fn maintenance_path(path: &Path) -> PathBuf {
    let mut lock_path = path.as_os_str().to_os_string();
    lock_path.push(".maint");
    PathBuf::from(lock_path)
}

// M4 §9.7 requires std file locking; the pinned toolchain is newer than the workspace MSRV.
#[allow(clippy::incompatible_msrv)]
fn lock_maintenance_shared(path: &Path) -> Result<File, StoreError> {
    let lock = open_maintenance_lock(path)?;
    let started = Instant::now();
    loop {
        match lock.try_lock_shared() {
            Ok(()) => return Ok(lock),
            Err(std::fs::TryLockError::WouldBlock) => {
                if started.elapsed() >= Duration::from_millis(u64::from(BUSY_TIMEOUT_MS)) {
                    return Err(StoreError::MaintenanceInProgress);
                }
                thread::sleep(Duration::from_millis(50));
            }
            Err(std::fs::TryLockError::Error(error)) => {
                return Err(StoreError::MaintenanceLockInvalid(error.to_string()));
            }
        }
    }
}

fn open_maintenance_lock(database: &Path) -> Result<File, StoreError> {
    let lock_path = maintenance_path(database);
    let database_metadata = fs::metadata(database).ok();
    #[cfg(target_os = "linux")]
    let is_root = effective_uid().map_err(lock_file_error)? == 0;
    #[cfg(not(target_os = "linux"))]
    let is_root = false;

    if is_root && database_metadata.is_none() {
        return Err(StoreError::MaintenanceLockInvalid(
            "root 不可在 state database 不存在時建立維護鎖".to_owned(),
        ));
    }

    let (lock, _created) = match open_lock_file(&lock_path, true) {
        Ok(file) => (file, true),
        Err(error) if error.kind() == io::ErrorKind::AlreadyExists => (
            open_lock_file(&lock_path, false).map_err(lock_file_error)?,
            false,
        ),
        Err(error) => return Err(lock_file_error(error)),
    };
    let metadata = lock.metadata().map_err(lock_file_error)?;
    let path_metadata = fs::symlink_metadata(&lock_path).map_err(lock_file_error)?;
    if !metadata.file_type().is_file()
        || path_metadata.file_type().is_symlink()
        || !path_metadata.file_type().is_file()
        || !same_file(&metadata, &path_metadata)
    {
        return Err(StoreError::MaintenanceLockInvalid(
            "鎖檔必須是未連結的一般檔案".to_owned(),
        ));
    }

    #[cfg(unix)]
    {
        use std::os::unix::fs::{MetadataExt, PermissionsExt};
        if _created {
            if let Some(database_metadata) = &database_metadata {
                if is_root {
                    let raw_fd = std::os::fd::AsRawFd::as_raw_fd(&lock);
                    let descriptor_path = PathBuf::from(format!("/proc/self/fd/{raw_fd}"));
                    std::os::unix::fs::chown(
                        descriptor_path,
                        Some(database_metadata.uid()),
                        Some(database_metadata.gid()),
                    )
                    .map_err(lock_file_error)?;
                }
            }
            lock.set_permissions(fs::Permissions::from_mode(0o600))
                .map_err(lock_file_error)?;
        }
        let metadata = lock.metadata().map_err(lock_file_error)?;
        if let Some(database_metadata) = &database_metadata {
            if (metadata.uid(), metadata.gid())
                != (database_metadata.uid(), database_metadata.gid())
            {
                return Err(StoreError::MaintenanceLockInvalid(
                    "鎖檔 owner 必須與 state database 相同".to_owned(),
                ));
            }
        }
        if metadata.permissions().mode() & 0o7777 != 0o600 {
            return Err(StoreError::MaintenanceLockInvalid(
                "鎖檔權限必須為 0600".to_owned(),
            ));
        }
    }
    Ok(lock)
}

fn open_lock_file(path: &Path, create_new: bool) -> io::Result<File> {
    let mut options = OpenOptions::new();
    options.read(true).write(true);
    if create_new {
        options.create_new(true);
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
        options.custom_flags(libc::O_NOFOLLOW | libc::O_CLOEXEC);
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        options.custom_flags(0x00200000); // FILE_FLAG_OPEN_REPARSE_POINT
    }
    options.open(path)
}

fn lock_file_error(error: io::Error) -> StoreError {
    StoreError::MaintenanceLockInvalid(error.to_string())
}

#[cfg(target_os = "linux")]
fn effective_uid() -> io::Result<u32> {
    let status = fs::read_to_string("/proc/self/status")?;
    effective_uid_from_status(&status).ok_or_else(|| {
        io::Error::new(
            io::ErrorKind::InvalidData,
            "無法從 /proc/self/status 的 Uid 行解析 euid",
        )
    })
}

#[cfg(any(target_os = "linux", test))]
fn effective_uid_from_status(status: &str) -> Option<u32> {
    status.lines().find_map(|line| {
        let values = line
            .strip_prefix("Uid:")?
            .split_whitespace()
            .collect::<Vec<_>>();
        values.get(1)?.parse().ok()
    })
}

#[cfg(unix)]
fn same_file(left: &fs::Metadata, right: &fs::Metadata) -> bool {
    use std::os::unix::fs::MetadataExt;
    left.dev() == right.dev() && left.ino() == right.ino()
}

#[cfg(not(unix))]
fn same_file(_left: &fs::Metadata, _right: &fs::Metadata) -> bool {
    true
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

#[cfg(test)]
mod tests {
    use super::effective_uid_from_status;

    #[cfg(feature = "fixtures")]
    #[test]
    fn fixture_copies_have_the_migrated_schema_and_independent_state() {
        use rusqlite::Connection;

        fn schema(conn: &Connection) -> Vec<(String, String)> {
            conn.prepare(
                "SELECT name, sql FROM sqlite_master WHERE sql IS NOT NULL
                 UNION ALL SELECT name, sql FROM sqlite_temp_master WHERE sql IS NOT NULL
                 ORDER BY name, sql",
            )
            .unwrap()
            .query_map([], |row| Ok((row.get(0)?, row.get(1)?)))
            .unwrap()
            .collect::<Result<_, _>>()
            .unwrap()
        }

        fn next(conn: &Connection) -> i64 {
            conn.query_row("SELECT next FROM sequence WHERE name='facts'", [], |row| {
                row.get(0)
            })
            .unwrap()
        }

        let regular = super::open_in_memory().unwrap();
        let first = super::open_fixture_in_memory().unwrap();
        let second = super::open_fixture_in_memory().unwrap();
        assert_eq!(schema(&regular), schema(&first));
        assert_eq!(schema(&regular), schema(&second));
        // 一般開啟仍執行全部 migration，fixture 的要求不可留給下一次呼叫。
        let changes = |conn: &Connection| {
            conn.query_row("SELECT total_changes()", [], |row| row.get::<_, u64>(0))
                .unwrap()
        };
        assert!(changes(&regular) > 0);
        assert_eq!(
            changes(&regular),
            changes(&super::open_in_memory().unwrap())
        );
        for conn in [&first, &second] {
            conn.execute(
                "INSERT INTO dispatch_gates(gate_id, reason, origin, detail, opened_seq)
                 VALUES ('fixture', 'intake_closed', 'installer', 'x', 1)",
                [],
            )
            .unwrap();
            let rows: i64 = conn
                .query_row(
                    "SELECT count(*) FROM mutation_audit WHERE table_name='dispatch_gates'
                 AND row_id=(SELECT rowid FROM dispatch_gates WHERE gate_id='fixture')",
                    [],
                    |row| row.get(0),
                )
                .unwrap();
            assert_eq!(rows, 2);
        }
        for name in [
            "user_version",
            "foreign_keys",
            "recursive_triggers",
            "busy_timeout",
        ] {
            let value = |conn: &Connection| {
                conn.pragma_query_value(None, name, |row| row.get::<_, i64>(0))
                    .unwrap()
            };
            assert_eq!(value(&regular), value(&first), "{name}");
            assert_eq!(value(&regular), value(&second), "{name}");
        }
        first
            .execute(
                "UPDATE sequence SET next = next + 1 WHERE name = 'facts'",
                [],
            )
            .unwrap();
        assert_eq!(next(&first), next(&regular) + 1);
        assert_eq!(next(&second), next(&regular));
        assert_eq!(
            next(&super::open_fixture_in_memory().unwrap()),
            next(&regular)
        );
    }

    #[cfg(feature = "fixtures")]
    #[test]
    fn fixture_copies_open_concurrently_without_repeating_migrations() {
        let start = std::sync::Barrier::new(4);
        std::thread::scope(|scope| {
            for _ in 0..4 {
                scope.spawn(|| {
                    start.wait();
                    let conn = super::open_fixture_in_memory().unwrap();
                    let changes: i64 = conn
                        .query_row("SELECT total_changes()", [], |row| row.get(0))
                        .unwrap();
                    assert_eq!(changes, 0);
                    // 每個連線都從同一份空白狀態開始，可以寫入相同主鍵。
                    conn.execute(
                        "INSERT INTO dispatch_gates(gate_id, reason, origin, detail, opened_seq)
                         VALUES ('simultaneous', 'intake_closed', 'installer', 'x', 1)",
                        [],
                    )
                    .unwrap();
                });
            }
        });
    }

    #[test]
    fn c8_d3_closed_connection_releases_inherited_maintenance_descriptor() {
        let directory = tempfile::tempdir().unwrap();
        let database = directory.path().join("state.db");
        let connection = super::open_path(&database).unwrap();
        // dup and fork share the same open-file description. A drained worker must release
        // its lock even while a concurrently forked child has not reached exec yet.
        let inherited = connection.maintenance_lock.try_clone().unwrap();
        drop(connection);
        let exclusive = super::try_lock_maintenance_exclusive(&database)
            .expect("a closed worker connection must not leave an inherited shared lock");
        drop(inherited);
        drop(exclusive);
    }

    #[test]
    fn effective_uid_parser_uses_the_second_uid_column() {
        let status = "Name:\ttest\nUid:\t1000\t0\t0\t0\nGid:\t1000\t1000\t1000\t1000\n";
        assert_eq!(effective_uid_from_status(status), Some(0));
        assert_eq!(
            effective_uid_from_status("Uid:\t1000\t1000\t1000\t1000\n"),
            Some(1000)
        );
    }

    #[test]
    fn effective_uid_parser_rejects_missing_or_malformed_uid_lines() {
        assert_eq!(effective_uid_from_status("Name:\ttest\n"), None);
        assert_eq!(effective_uid_from_status("Uid:\t1000\n"), None);
        assert_eq!(
            effective_uid_from_status("Uid:\t1000\troot\t1000\t1000"),
            None
        );
    }
}
