//! migration runner 測試（規格 §5、§11 C `migration.rs`）。
//! 一律 in-memory，不碰 `$HOME`。

use std::collections::BTreeSet;

use rusqlite::Connection;
use thala_store::connection::open_in_memory;
use thala_store::migrate::{migrate, migrate_with, MIGRATIONS};
use thala_store::schema::{TABLES, TRIGGERS};

const INIT_SQL: &str = include_str!("../migrations/0001_init.sql");
const BROKEN_0002_SQL: &str =
    "CREATE TABLE broken_extra (id INTEGER PRIMARY KEY);\nTHIS IS NOT SQL;\n";

fn user_version(conn: &Connection) -> i64 {
    conn.pragma_query_value(None, "user_version", |row| row.get(0))
        .expect("read user_version")
}

fn names_of(conn: &Connection, kind: &str) -> BTreeSet<String> {
    let mut stmt = conn
        .prepare("SELECT name FROM sqlite_master WHERE type = ?1")
        .expect("prepare sqlite_master query");
    stmt.query_map([kind], |row| row.get::<_, String>(0))
        .expect("query sqlite_master")
        .map(|r| r.expect("row"))
        // `notifications` 使用 AUTOINCREMENT，會產生 sqlite_sequence；屬 SQLite 內部表，排除。
        .filter(|name| !name.starts_with("sqlite_"))
        .collect()
}

fn set_of(names: &[&str]) -> BTreeSet<String> {
    names.iter().map(|s| (*s).to_string()).collect()
}

#[test]
fn empty_database_migrates_to_user_version_1() {
    let mut conn = Connection::open_in_memory().expect("raw in-memory connection");
    assert_eq!(user_version(&conn), 0, "fresh database starts at version 0");
    migrate(&mut conn).expect("migrate empty database");
    assert_eq!(user_version(&conn), 1);
}

#[test]
fn table_names_equal_schema_tables_constant() {
    let conn = open_in_memory().expect("open_in_memory");
    assert_eq!(names_of(&conn, "table"), set_of(TABLES));
    assert_eq!(TABLES.len(), 21, "§5：16 核心表＋5 小表");
}

#[test]
fn trigger_names_equal_schema_triggers_constant() {
    let conn = open_in_memory().expect("open_in_memory");
    assert_eq!(names_of(&conn, "trigger"), set_of(TRIGGERS));
}

#[test]
fn workflows_table_has_exactly_four_columns() {
    let conn = open_in_memory().expect("open_in_memory");
    let mut stmt = conn
        .prepare("PRAGMA table_info(workflows)")
        .expect("prepare table_info");
    let cols: BTreeSet<String> = stmt
        .query_map([], |row| row.get::<_, String>(1))
        .expect("query table_info")
        .map(|r| r.expect("row"))
        .collect();
    assert_eq!(
        cols,
        set_of(&["workflow_identity", "kind", "version", "definition_json"]),
        "V5：workflows 恰四欄，無 runtime／retry／agent／model 欄"
    );
}

#[test]
fn migrate_is_idempotent_on_already_migrated_database() {
    let mut conn = Connection::open_in_memory().expect("raw in-memory connection");
    migrate(&mut conn).expect("first migrate");
    let before = names_of(&conn, "table");
    migrate(&mut conn).expect("second migrate must be a no-op");
    assert_eq!(user_version(&conn), 1);
    assert_eq!(names_of(&conn, "table"), before);
}

#[test]
fn broken_0002_migration_fails_and_leaves_version_and_tables_unchanged() {
    let mut conn = Connection::open_in_memory().expect("raw in-memory connection");
    migrate(&mut conn).expect("apply 0001");
    let tables_before = names_of(&conn, "table");
    let triggers_before = names_of(&conn, "trigger");

    let injected: &[(u32, &str)] = &[(1, INIT_SQL), (2, BROKEN_0002_SQL)];
    let result = migrate_with(&mut conn, injected);

    assert!(result.is_err(), "broken 0002 must fail");
    assert_eq!(user_version(&conn), 1, "user_version 仍為 1");
    assert_eq!(
        names_of(&conn, "table"),
        tables_before,
        "表集合不變（0002 的 CREATE 已 rollback）"
    );
    assert_eq!(names_of(&conn, "trigger"), triggers_before);
}

#[test]
fn failed_first_migration_rolls_back_everything() {
    let mut conn = Connection::open_in_memory().expect("raw in-memory connection");
    let injected: &[(u32, &str)] = &[(1, INIT_SQL), (2, BROKEN_0002_SQL)];
    assert!(migrate_with(&mut conn, injected).is_err());
    assert_eq!(user_version(&conn), 0, "整批 rollback，版本維持 0");
    assert!(
        names_of(&conn, "table").is_empty(),
        "0001 的表也一併 rollback"
    );
}

#[test]
fn shipped_migration_list_is_exactly_0001() {
    assert_eq!(MIGRATIONS.len(), 1);
    assert_eq!(MIGRATIONS[0].0, 1);
    assert_eq!(MIGRATIONS[0].1, INIT_SQL);
}
