//! 連線契約測試（規格 §5、§11 C `connection.rs`）。
//! 檔案測試一律使用 tempfile，不碰 `$HOME`。

use rusqlite::ffi::ErrorCode;
use rusqlite::Connection;
#[cfg(unix)]
use thala_store::connection::open_for_restore;
use thala_store::connection::{
    open_in_memory, open_path, open_read_only, try_lock_maintenance_exclusive, StoreError,
};
use thala_store::migrate::MIGRATIONS;

fn pragma_i64(conn: &Connection, name: &str) -> i64 {
    conn.pragma_query_value(None, name, |row| row.get(0))
        .expect("read pragma")
}

fn pragma_string(conn: &Connection, name: &str) -> String {
    conn.pragma_query_value(None, name, |row| row.get(0))
        .expect("read pragma")
}

#[test]
fn in_memory_connection_has_foreign_keys_on() {
    let conn = open_in_memory().expect("open_in_memory");
    assert_eq!(pragma_i64(&conn, "foreign_keys"), 1);
}

#[test]
fn every_open_connection_enables_recursive_triggers() {
    let memory = open_in_memory().expect("open_in_memory");
    assert_eq!(pragma_i64(&memory, "recursive_triggers"), 1);

    let dir = tempfile::tempdir().expect("tempdir");
    let file = open_path(&dir.path().join("recursive.db")).expect("open_path");
    assert_eq!(pragma_i64(&file, "recursive_triggers"), 1);
}

#[test]
fn file_connection_has_foreign_keys_on_and_wal_journal() {
    let dir = tempfile::tempdir().expect("tempdir");
    let conn = open_path(&dir.path().join("thala.db")).expect("open_path");
    assert_eq!(pragma_i64(&conn, "foreign_keys"), 1);
    assert_eq!(pragma_string(&conn, "journal_mode"), "wal");
}

#[test]
fn file_connection_busy_timeout_is_5000() {
    let dir = tempfile::tempdir().expect("tempdir");
    let conn = open_path(&dir.path().join("thala.db")).expect("open_path");
    assert_eq!(pragma_i64(&conn, "busy_timeout"), 5000);
}

#[test]
fn legacy_alter_table_is_off() {
    let memory = open_in_memory().expect("open_in_memory");
    assert_eq!(pragma_i64(&memory, "legacy_alter_table"), 0);

    let dir = tempfile::tempdir().expect("tempdir");
    let file = open_path(&dir.path().join("legacy-alter.db")).expect("open_path");
    assert_eq!(pragma_i64(&file, "legacy_alter_table"), 0);
}

#[test]
fn foreign_keys_on_after_migrate() {
    let conn = open_in_memory().expect("open_in_memory");
    assert_eq!(
        pragma_i64(&conn, "user_version"),
        i64::from(MIGRATIONS.last().unwrap().0)
    );
    assert_eq!(pragma_i64(&conn, "foreign_keys"), 1);
}

#[test]
fn foreign_key_violation_is_rejected_when_enabled() {
    let conn = open_in_memory().expect("open_in_memory");
    // evidence 指向不存在的 claim 與 job；FK 生效時必須失敗。
    let err = conn
        .execute(
            "INSERT INTO evidence(evidence_id, claim_id, subject_kind, subject_id, producer_kind, gate_identity, origin_job_id, origin_attempt, criteria_json, required_surfaces_json, verdict, provenance_json, created_seq)
             VALUES ('ev-x', 'ghost-claim', 'candidate', 'c', 'gate', 'g', 'ghost-job', 1, '[]', '{}', 'pass', '{}', 1)",
            [],
        )
        .expect_err("FK must reject dangling references");
    assert_eq!(
        err.sqlite_error_code(),
        Some(ErrorCode::ConstraintViolation)
    );
    assert!(
        err.to_string().contains("FOREIGN KEY constraint failed"),
        "got: {err}"
    );
}

#[test]
fn foreign_keys_pragma_is_per_connection() {
    // 注意：rusqlite bundled 預設 SQLITE_DEFAULT_FOREIGN_KEYS=1，因此不能假設「未設定即為 0」。
    // 這裡改證明：某條連線把 foreign_keys 關掉，不影響之後經契約開啟的另一條連線（per-connection）。
    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join("thala.db");
    drop(open_path(&path).expect("first open_path"));

    let raw = Connection::open(&path).expect("raw open");
    raw.pragma_update(None, "foreign_keys", "OFF")
        .expect("turn off on raw");
    assert_eq!(pragma_i64(&raw, "foreign_keys"), 0);

    let second = open_path(&path).expect("second open_path");
    assert_eq!(
        pragma_i64(&second, "foreign_keys"),
        1,
        "經契約開啟的連線必為 1"
    );
    assert_eq!(
        pragma_i64(&raw, "foreign_keys"),
        0,
        "其他連線的設定不被改寫"
    );
}

#[test]
fn reopening_an_existing_file_keeps_schema_version() {
    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join("thala.db");
    drop(open_path(&path).expect("first open"));
    let conn = open_path(&path).expect("reopen must succeed and be idempotent");
    assert_eq!(
        pragma_i64(&conn, "user_version"),
        i64::from(MIGRATIONS.last().unwrap().0)
    );
}

#[test]
fn read_only_connection_does_not_migrate_or_allow_writes() {
    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join("thala.db");
    drop(open_path(&path).expect("create and migrate state db"));

    let conn = open_read_only(&path).expect("open existing database read-only");
    assert_eq!(
        pragma_i64(&conn, "user_version"),
        i64::from(MIGRATIONS.last().unwrap().0)
    );
    assert_eq!(pragma_i64(&conn, "query_only"), 1);
    let error = conn
        .execute(
            "INSERT INTO sequence(name, next) VALUES ('read-only', 1)",
            [],
        )
        .expect_err("read-only connection cannot write");
    assert_eq!(error.sqlite_error_code(), Some(ErrorCode::ReadOnly));
}

#[test]
fn s17c_9_open_path_and_read_only_hold_maintenance_shared_lock() {
    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join("locked.db");
    drop(open_path(&path).expect("create database"));

    let writable = open_path(&path).expect("open writable database");
    assert!(matches!(
        try_lock_maintenance_exclusive(&path),
        Err(StoreError::MaintenanceInProgress)
    ));
    drop(writable);
    let lock = try_lock_maintenance_exclusive(&path).expect("exclusive lock after close");
    drop(lock);

    let readonly = open_read_only(&path).expect("open read-only database");
    assert!(matches!(
        try_lock_maintenance_exclusive(&path),
        Err(StoreError::MaintenanceInProgress)
    ));
    drop(readonly);
    let lock = try_lock_maintenance_exclusive(&path).expect("exclusive lock after close");
    drop(lock);
}

#[cfg(unix)]
#[test]
fn s17c_9_open_for_restore_rejects_lock_path_replaced_by_symlink() {
    use std::os::unix::fs::symlink;

    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join("restore-lock-swap.db");
    drop(open_path(&path).expect("create database"));
    let lock = try_lock_maintenance_exclusive(&path).expect("hold original lock file");
    let lock_path = std::path::PathBuf::from(format!("{}.maint", path.display()));
    let target = dir.path().join("unrelated-target");
    std::fs::write(&target, b"target remains untouched").expect("write symlink target");

    std::fs::remove_file(&lock_path).expect("remove path while old descriptor stays open");
    symlink(&target, &lock_path).expect("replace lock path with symlink");

    assert!(matches!(
        open_for_restore(&path, &lock),
        Err(StoreError::MaintenanceLockInvalid(_))
    ));
    assert!(std::fs::symlink_metadata(&lock_path)
        .expect("read replacement metadata")
        .file_type()
        .is_symlink());
    assert_eq!(std::fs::read_link(&lock_path).unwrap(), target);
    assert_eq!(
        std::fs::read(&target).unwrap(),
        b"target remains untouched",
        "restore open must not follow the swapped symlink"
    );
}

#[cfg(unix)]
#[test]
fn s17c_9_open_for_restore_rejects_swapped_maintenance_lock_symlink() {
    use std::os::unix::fs::symlink;

    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join("restore.db");
    drop(open_path(&path).expect("create database"));
    let lock = try_lock_maintenance_exclusive(&path).expect("exclusive maintenance lock");
    let lock_path = dir.path().join("restore.db.maint");
    let old_lock_path = dir.path().join("restore.db.maint.old");
    std::fs::rename(&lock_path, &old_lock_path).expect("move held lock path");
    symlink(&old_lock_path, &lock_path).expect("replace lock path with symlink");

    assert!(matches!(
        thala_store::connection::open_for_restore(&path, &lock),
        Err(StoreError::MaintenanceLockInvalid(_))
    ));
}
