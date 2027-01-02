//! migration runner 測試（規格 §5、§11 C `migration.rs`）。
//! 一律 in-memory，不碰 `$HOME`。

use std::collections::BTreeSet;

use rusqlite::types::ValueRef;
use rusqlite::Connection;
use thala_domain::digest::Digest;
use thala_store::connection::{open_in_memory, StoreError};
use thala_store::migrate::{migrate, migrate_with, MIGRATIONS};
use thala_store::schema::{TABLES, TRIGGERS};

mod common;

const INIT_SQL: &str = include_str!("../migrations/0001_init.sql");
const M2_SQL: &str = include_str!("../migrations/0002_m2.sql");
const M3_SQL: &str = include_str!("../migrations/0003_m2_evidence_guards.sql");
const M4_SQL: &str = include_str!("../migrations/0004_m3.sql");
const M5_SQL: &str = include_str!("../migrations/0005_m4.sql");
const M6_SQL: &str = include_str!("../migrations/0006_m5.sql");
const MISSING_SCHEMA_COMPAT_SQL: &str = include_str!("fixtures/0006_missing_schema_compat.sql");
const BROKEN_0002_SQL: &str =
    "CREATE TABLE broken_extra (id INTEGER PRIMARY KEY);\nTHIS IS NOT SQL;\n";
const BROKEN_0005_SQL: &str =
    "CREATE TABLE broken_0005 (id INTEGER PRIMARY KEY);\nTHIS IS NOT SQL;\n";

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

fn trigger_names_from_migrations(migrations: &[(u32, &str)]) -> BTreeSet<String> {
    migrations
        .iter()
        .flat_map(|(_, sql)| sql.lines())
        .filter_map(|line| {
            let mut parts = line.split_whitespace();
            if parts.next()? != "CREATE" || parts.next()? != "TRIGGER" {
                return None;
            }
            parts.next().map(|name| name.trim_matches('(').to_owned())
        })
        .collect()
}

const M1_TABLES: &[&str] = &[
    "sequence",
    "specs",
    "workflows",
    "claims",
    "authorization",
    "preparations",
    "budgets",
    "plans",
    "candidates",
    "candidate_edges",
    "ship_candidates",
    "jobs",
    "job_results",
    "evidence",
    "snapshots",
    "judgements",
    "decisions",
    "git_operations",
    "budget_ledger",
    "merge_queue",
    "notifications",
];

fn columns_of(conn: &Connection, table: &str) -> Vec<String> {
    let mut stmt = conn
        .prepare(&format!("PRAGMA table_info({table})"))
        .expect("prepare table_info");
    stmt.query_map([], |row| row.get::<_, String>(1))
        .expect("query table_info")
        .map(|row| row.expect("column row"))
        .collect()
}

fn assert_trigger_bodies_resolve(conn: &Connection, before_rename: &str) {
    let mut stmt = conn
        .prepare("SELECT name, sql FROM sqlite_master WHERE type = 'trigger'")
        .expect("prepare trigger SQL query");
    let triggers = stmt
        .query_map([], |row| {
            Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
        })
        .expect("query trigger SQL")
        .map(|row| row.expect("trigger row"))
        .collect::<Vec<_>>();

    for (name, sql) in triggers {
        let words = sql.split_whitespace().collect::<Vec<_>>();
        let on = words
            .iter()
            .position(|word| word.eq_ignore_ascii_case("ON"))
            .unwrap_or_else(|| panic!("trigger {name} has no ON clause"));
        let table = words
            .get(on + 1)
            .unwrap_or_else(|| panic!("trigger {name} has no target table"))
            .trim_matches(|ch: char| !ch.is_ascii_alphanumeric() && ch != '_');
        let event = words[..on]
            .iter()
            .rev()
            .find(|word| {
                word.eq_ignore_ascii_case("INSERT")
                    || word.eq_ignore_ascii_case("UPDATE")
                    || word.eq_ignore_ascii_case("DELETE")
            })
            .unwrap_or_else(|| panic!("trigger {name} has no event"));

        let explain = if event.eq_ignore_ascii_case("INSERT") {
            format!("EXPLAIN INSERT INTO \"{table}\" DEFAULT VALUES")
        } else if event.eq_ignore_ascii_case("DELETE") {
            format!("EXPLAIN DELETE FROM \"{table}\" WHERE 0")
        } else {
            let columns = columns_of(conn, table);
            let assignments = columns
                .iter()
                .map(|column| format!("\"{column}\" = \"{column}\""))
                .collect::<Vec<_>>()
                .join(", ");
            format!("EXPLAIN UPDATE \"{table}\" SET {assignments} WHERE 0")
        };
        conn.prepare(&explain).unwrap_or_else(|error| {
            panic!("trigger {name} does not resolve before {before_rename}: {error}")
        });
    }
}

fn canonical_rows(conn: &Connection, table: &str, columns: &[String]) -> Digest {
    let projection = columns
        .iter()
        .map(|column| format!("\"{column}\""))
        .collect::<Vec<_>>()
        .join(", ");
    let mut stmt = conn
        .prepare(&format!("SELECT {projection} FROM \"{table}\""))
        .expect("prepare canonical row query");
    let mut rows = stmt.query([]).expect("query canonical rows");
    let mut values = Vec::<Vec<serde_json::Value>>::new();
    while let Some(row) = rows.next().expect("next row") {
        let mut value = Vec::with_capacity(columns.len());
        for index in 0..columns.len() {
            let item = match row.get_ref(index).expect("column value") {
                ValueRef::Null => serde_json::Value::Null,
                ValueRef::Integer(number) => serde_json::json!(number),
                ValueRef::Real(number) => serde_json::Number::from_f64(number)
                    .map(serde_json::Value::Number)
                    .unwrap_or(serde_json::Value::Null),
                ValueRef::Text(bytes) => {
                    serde_json::Value::String(String::from_utf8_lossy(bytes).into_owned())
                }
                ValueRef::Blob(bytes) => serde_json::Value::Array(
                    bytes
                        .iter()
                        .copied()
                        .map(|byte| serde_json::json!(byte))
                        .collect(),
                ),
            };
            value.push(item);
        }
        values.push(value);
    }
    values.sort_by_key(|row| serde_json::to_string(row).expect("canonical row json"));
    Digest::of(&values)
}

fn seed_v1_with_cross_table_references(
    conn: &mut Connection,
) -> Vec<(String, Vec<String>, i64, Digest)> {
    migrate_with(conn, &[(1, INIT_SQL)], None).expect("apply M1 only");
    conn.execute_batch(common::BASE_SEED).expect("M1 base seed");
    conn.execute_batch(
        "UPDATE candidates SET accepted_seq=6, accepted_job_id='job-1', accepted_attempt=1, acceptance_json='{}'
           WHERE candidate_id='cand-1';
         INSERT INTO ship_candidates(ship_candidate_id, claim_id, source_candidate_id, repo, target_branch, expected_target_commit, strategy, result_tree, created_seq)
         VALUES ('sc-1', 'claim-1', 'cand-1', 'org/repo', 'main', 'base-1', 'squash', 'result-tree-1', 6);
         INSERT INTO decisions(decision_id, claim_id, kind, content_json, source_candidate_id, reviewer_evidence_id, created_seq)
         VALUES ('decision-1', 'claim-1', 'final_approval', '{}', 'cand-1', 'ev-1', 7);
         INSERT INTO git_operations(operation_id, claim_id, kind, ship_candidate_id, requested_seq)
         VALUES ('operation-1', 'claim-1', 'archive', 'sc-1', 8);",
    )
    .expect("cross-table seed");

    M1_TABLES
        .iter()
        .map(|table| {
            let columns = columns_of(conn, table);
            let count: i64 = conn
                .query_row(&format!("SELECT count(*) FROM \"{table}\""), [], |row| {
                    row.get(0)
                })
                .expect("table count");
            let digest = canonical_rows(conn, table, &columns);
            ((*table).to_string(), columns, count, digest)
        })
        .collect()
}

#[test]
fn empty_database_migrates_to_latest_user_version() {
    let mut conn = Connection::open_in_memory().expect("raw in-memory connection");
    assert_eq!(user_version(&conn), 0, "fresh database starts at version 0");
    migrate(&mut conn).expect("migrate empty database");
    assert_eq!(user_version(&conn), i64::from(MIGRATIONS.last().unwrap().0));
}

#[test]
fn v4_database_migrates_to_v5_preserving_rows() {
    let mut conn = Connection::open_in_memory().expect("raw in-memory connection");
    migrate_with(&mut conn, &MIGRATIONS[..4], None).expect("apply M1 through M3 schema");
    conn.execute_batch(common::BASE_SEED).expect("M3 base seed");
    conn.execute_batch(
        "INSERT INTO notifications(notification_seq, claim_id, kind, cursor_seq, event_id, created_at_core)
         VALUES (17, 'claim-1', 'claim_submitted', 20, 'event-v4', 21);",
    )
    .expect("M3 notification seed");

    let tables_before = names_of(&conn, "table");
    let rows_before = tables_before
        .iter()
        .map(|table| {
            let columns = columns_of(&conn, table);
            let count: i64 = conn
                .query_row(&format!("SELECT count(*) FROM \"{table}\""), [], |row| {
                    row.get(0)
                })
                .expect("v4 table count");
            (
                table.clone(),
                columns.clone(),
                count,
                canonical_rows(&conn, table, &columns),
            )
        })
        .collect::<Vec<_>>();

    migrate(&mut conn).expect("migrate v4 database to v5");

    assert_eq!(user_version(&conn), i64::from(MIGRATIONS.last().unwrap().0));
    assert_eq!(names_of(&conn, "table"), set_of(TABLES));
    assert_eq!(names_of(&conn, "trigger"), set_of(TRIGGERS));
    for (table, columns, expected_count, expected_digest) in rows_before {
        let count: i64 = conn
            .query_row(&format!("SELECT count(*) FROM \"{table}\""), [], |row| {
                row.get(0)
            })
            .expect("migrated table count");
        assert_eq!(count, expected_count, "row count changed in {table}");
        assert_eq!(
            canonical_rows(&conn, &table, &columns),
            expected_digest,
            "canonical row digest changed in {table}"
        );
    }
    let compat: (i64, i64, i64) = conn
        .query_row(
            "SELECT version, min_reader, min_writer FROM schema_compat WHERE version = 5",
            [],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        )
        .expect("schema compatibility row");
    assert_eq!(compat, (5, 5, 5));
    let budget_unit: String = conn
        .query_row("SELECT unit_kind FROM budgets LIMIT 1", [], |row| {
            row.get(0)
        })
        .expect("legacy budget row receives the job_units default");
    assert_eq!(budget_unit, "job_units");
    assert_eq!(
        conn.query_row("SELECT count(*) FROM pragma_foreign_key_check", [], |row| {
            row.get::<_, i64>(0)
        })
        .expect("foreign_key_check"),
        0
    );
}

#[test]
fn migration_runner_rejects_database_newer_than_binary() {
    let fixture = thala_store::migrate::fixture_schema_version();
    let latest = MIGRATIONS.last().unwrap().0;
    let mut conn = Connection::open_in_memory().expect("raw in-memory connection");
    migrate(&mut conn).expect("migrate to current version");
    conn.pragma_update(None, "user_version", fixture)
        .expect("mark newer schema");

    let error = migrate_with(&mut conn, MIGRATIONS, None)
        .expect_err("a v6 binary must refuse a v7 database");
    assert!(matches!(
        error,
        StoreError::SchemaNewerThanBinary {
            db,
            max_known
        } if db == fixture && max_known == latest
    ));
    assert_eq!(
        user_version(&conn),
        i64::from(fixture),
        "refusal must not change the schema version"
    );
}

#[test]
fn migrate_with_seed_checks_foreign_keys_after_seed_and_rolls_back() {
    let mut conn = Connection::open_in_memory().expect("raw in-memory connection");
    conn.pragma_update(None, "foreign_keys", "ON")
        .expect("enable foreign keys");
    let seed = |tx: &rusqlite::Transaction<'_>| -> Result<(), StoreError> {
        tx.execute(
            "INSERT INTO job_usage(job_id, attempt, agent_harness, agent_model, source,
                                   input_tokens, output_tokens, cache_read_tokens,
                                   cache_write_tokens, settled_units, recorded_seq)
             VALUES ('missing-job', 1, 'codex', 'model-x', 'unobservable', 0, 0, 0, 0, 0, 1)",
            [],
        )?;
        Ok(())
    };

    let error = migrate_with(&mut conn, MIGRATIONS, Some(&seed))
        .expect_err("seed foreign-key violations must abort initialization");
    assert!(matches!(
        error,
        StoreError::ForeignKeyCheck {
            version,
            violations: 1
        } if version == MIGRATIONS.last().unwrap().0
    ));
    assert_eq!(user_version(&conn), 0, "schema and seed roll back together");
    assert!(names_of(&conn, "table").is_empty());
    assert_eq!(
        conn.pragma_query_value(None, "foreign_keys", |row| row.get::<_, i64>(0))
            .expect("foreign keys remain enabled after rollback"),
        1
    );
}

#[test]
fn migrate_with_seed_runs_when_no_migration_is_applied() {
    let mut conn = Connection::open_in_memory().expect("raw in-memory connection");
    migrate(&mut conn).expect("migrate to current version");
    let seed = |tx: &rusqlite::Transaction<'_>| -> Result<(), StoreError> {
        tx.execute(
            "INSERT INTO volume_identity(singleton, volume_set_key, created_unix)
             VALUES (1, 'unexpected-reseed', 1)",
            [],
        )?;
        Ok(())
    };

    migrate_with(&mut conn, MIGRATIONS, Some(&seed))
        .expect("seed callback runs in the migration transaction even at current version");
    assert_eq!(user_version(&conn), i64::from(MIGRATIONS.last().unwrap().0));
    assert_eq!(
        conn.query_row("SELECT count(*) FROM volume_identity", [], |row| row
            .get::<_, i64>(0))
            .expect("read volume identity"),
        1
    );
}

#[test]
fn every_migration_after_0005_declares_schema_compat() {
    let migrations_dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("migrations");
    let mut versions = std::fs::read_dir(&migrations_dir)
        .expect("read migration directory")
        .map(|entry| entry.expect("migration entry").path())
        .filter(|path| path.extension().is_some_and(|extension| extension == "sql"))
        .filter_map(|path| {
            let file_stem = path.file_stem()?.to_str()?;
            let version = file_stem.get(..4)?.parse::<u32>().ok()?;
            (version >= 5).then_some((version, path))
        })
        .collect::<Vec<_>>();
    versions.sort_by_key(|(version, _)| *version);
    assert!(!versions.is_empty(), "0005 migration must be present");
    for (version, path) in versions {
        let sql = std::fs::read_to_string(&path).expect("read migration SQL");
        assert!(
            declares_schema_compat(&sql, version),
            "migration {version} must insert its schema_compat row"
        );
    }
    assert!(
        !declares_schema_compat(MISSING_SCHEMA_COMPAT_SQL, 6),
        "the counterexample migration must be rejected"
    );
}

fn declares_schema_compat(sql: &str, version: u32) -> bool {
    let without_comments = sql
        .lines()
        .filter(|line| !line.trim_start().starts_with("--"))
        .collect::<Vec<_>>()
        .join(" ")
        .to_ascii_uppercase();
    let normalized = without_comments
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");
    normalized.contains(&format!("INSERT INTO SCHEMA_COMPAT VALUES ({version},"))
        || normalized.contains(&format!(
            "INSERT INTO SCHEMA_COMPAT(VERSION, MIN_READER, MIN_WRITER) VALUES ({version},"
        ))
}

#[test]
fn table_names_equal_schema_tables_constant() {
    let conn = open_in_memory().expect("open_in_memory");
    assert_eq!(names_of(&conn, "table"), set_of(TABLES));
    assert_eq!(
        TABLES.len(),
        98,
        "M1～M3 的 34 張表、0005 的 20 張表、0006 的 38 張表、0007 的 3 張表、0008 的 1 張表及 0009 的 2 張表"
    );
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
    assert_eq!(user_version(&conn), i64::from(MIGRATIONS.last().unwrap().0));
    assert_eq!(names_of(&conn, "table"), before);
}

#[test]
fn broken_0002_migration_fails_and_leaves_version_and_tables_unchanged() {
    let mut conn = Connection::open_in_memory().expect("raw in-memory connection");
    migrate_with(&mut conn, &[(1, INIT_SQL)], None).expect("apply 0001 only");
    let tables_before = names_of(&conn, "table");
    let triggers_before = names_of(&conn, "trigger");

    let injected: &[(u32, &str)] = &[(1, INIT_SQL), (2, BROKEN_0002_SQL)];
    let result = migrate_with(&mut conn, injected, None);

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
    assert!(migrate_with(&mut conn, injected, None).is_err());
    assert_eq!(user_version(&conn), 0, "整批 rollback，版本維持 0");
    assert!(
        names_of(&conn, "table").is_empty(),
        "0001 的表也一併 rollback"
    );
}

#[test]
fn shipped_migration_list_is_exactly_0001_to_0009() {
    assert_eq!(MIGRATIONS.len(), 9);
    assert_eq!(MIGRATIONS[0].0, 1);
    assert_eq!(MIGRATIONS[0].1, INIT_SQL);
    assert_eq!(MIGRATIONS[1].0, 2);
    assert_eq!(MIGRATIONS[1].1, M2_SQL);
    assert_eq!(MIGRATIONS[2].0, 3);
    assert_eq!(MIGRATIONS[2].1, M3_SQL);
    assert_eq!(MIGRATIONS[3].0, 4);
    assert_eq!(MIGRATIONS[3].1, M4_SQL);
    assert_eq!(MIGRATIONS[4].0, 5);
    assert_eq!(MIGRATIONS[4].1, M5_SQL);
    assert_eq!(MIGRATIONS[5].0, 6);
    assert_eq!(MIGRATIONS[5].1, M6_SQL);
    assert_eq!(
        MIGRATIONS[6],
        (7, include_str!("../migrations/0007_m6.sql"))
    );
    assert_eq!(
        MIGRATIONS[7],
        (8, include_str!("../migrations/0008_pauses.sql"))
    );
    assert_eq!(
        MIGRATIONS[8],
        (9, include_str!("../migrations/0009_memory.sql"))
    );
}

#[test]
fn v1_database_migrates_to_v2_preserving_rows() {
    let mut conn = Connection::open_in_memory().expect("raw in-memory connection");
    conn.pragma_update(None, "foreign_keys", "ON")
        .expect("enable foreign keys");
    let before = seed_v1_with_cross_table_references(&mut conn);

    migrate_with(&mut conn, &MIGRATIONS[..4], None).expect("migrate M1 database to v4");
    assert_eq!(user_version(&conn), 4);
    for (table, columns, expected_count, expected_digest) in before {
        let count: i64 = conn
            .query_row(&format!("SELECT count(*) FROM \"{table}\""), [], |row| {
                row.get(0)
            })
            .expect("migrated table count");
        assert_eq!(count, expected_count, "row count changed in {table}");
        assert_eq!(
            canonical_rows(&conn, &table, &columns),
            expected_digest,
            "canonical row digest changed in {table}"
        );
    }
    let violations: i64 = conn
        .query_row("SELECT count(*) FROM pragma_foreign_key_check", [], |row| {
            row.get(0)
        })
        .expect("foreign_key_check");
    assert_eq!(violations, 0);
    let integrity: String = conn
        .pragma_query_value(None, "integrity_check", |row| row.get(0))
        .expect("integrity_check");
    assert_eq!(integrity, "ok");
    assert_eq!(
        names_of(&conn, "trigger"),
        trigger_names_from_migrations(&MIGRATIONS[..4])
    );
}

#[test]
fn v3_database_migrates_to_v4_preserving_rows() {
    let mut conn = Connection::open_in_memory().expect("raw in-memory connection");
    conn.pragma_update(None, "foreign_keys", "ON")
        .expect("enable foreign keys");
    migrate_with(&mut conn, &[(1, INIT_SQL), (2, M2_SQL), (3, M3_SQL)], None)
        .expect("apply migrations through v3");
    conn.execute_batch(common::BASE_SEED)
        .expect("M1 and M2 base seed");
    conn.execute_batch(
        "INSERT INTO notifications(notification_seq, claim_id, kind, cursor_seq)
         VALUES (17, 'claim-1', 'legacy-kind', 20);
         INSERT INTO decisions(decision_id, claim_id, kind, content_json, created_seq)
         VALUES ('decision-v3', 'claim-1', 'blocked_resolved', '{}', 21);
         INSERT INTO job_results(job_id, attempt, result_seq, binding_json, outcome, acceptance)
         VALUES ('job-1', 1, 22, '{}', 'completed', 'applied');
         INSERT INTO git_operations(operation_id, claim_id, kind, requested_seq)
         VALUES ('operation-v3', 'claim-1', 'archive', 23);",
    )
    .expect("v3 rows seed");

    let tables_before = names_of(&conn, "table");
    let rows_before = tables_before
        .iter()
        .map(|table| {
            let columns = columns_of(&conn, table);
            let count: i64 = conn
                .query_row(&format!("SELECT count(*) FROM \"{table}\""), [], |row| {
                    row.get(0)
                })
                .expect("v3 table count");
            let digest = canonical_rows(&conn, table, &columns);
            (table.clone(), columns, count, digest)
        })
        .collect::<Vec<_>>();
    let notification_sequence: i64 = conn
        .query_row(
            "SELECT seq FROM sqlite_sequence WHERE name = 'notifications'",
            [],
            |row| row.get(0),
        )
        .expect("v3 notifications sequence");
    assert_eq!(user_version(&conn), 3);

    migrate_with(&mut conn, &MIGRATIONS[..4], None).expect("migrate v3 database to v4");

    assert_eq!(user_version(&conn), 4);
    for (table, columns, expected_count, expected_digest) in rows_before {
        let count: i64 = conn
            .query_row(&format!("SELECT count(*) FROM \"{table}\""), [], |row| {
                row.get(0)
            })
            .expect("migrated table count");
        assert_eq!(count, expected_count, "row count changed in {table}");
        assert_eq!(
            canonical_rows(&conn, &table, &columns),
            expected_digest,
            "canonical row digest changed in {table}"
        );
    }
    let notification_sequence_after: i64 = conn
        .query_row(
            "SELECT seq FROM sqlite_sequence WHERE name = 'notifications'",
            [],
            |row| row.get(0),
        )
        .expect("v4 notifications sequence");
    assert_eq!(notification_sequence_after, notification_sequence);
    assert_eq!(names_of(&conn, "table"), set_of(&TABLES[..34]));
    let scan_freshness_rows: i64 = conn
        .query_row("SELECT count(*) FROM scan_freshness", [], |row| row.get(0))
        .expect("new scan_freshness table");
    assert_eq!(scan_freshness_rows, 0);
    for (table, column) in [
        ("notifications", "event_id"),
        ("notifications", "created_at_core"),
        ("decisions", "origin"),
        ("job_results", "isolation"),
        ("jobs", "launched_unix"),
        ("jobs", "launch_pending_seq"),
        ("git_operations", "child_candidate_id"),
    ] {
        let non_null: i64 = conn
            .query_row(
                &format!("SELECT count(*) FROM \"{table}\" WHERE \"{column}\" IS NOT NULL"),
                [],
                |row| row.get(0),
            )
            .expect("new-column null check");
        assert_eq!(non_null, 0, "legacy values in {table}.{column}");
    }
}

#[test]
fn migration_rebuild_with_cross_table_trigger_reference_succeeds() {
    let mut conn = Connection::open_in_memory().expect("raw in-memory connection");
    conn.pragma_update(None, "foreign_keys", "ON")
        .expect("enable foreign keys");
    seed_v1_with_cross_table_references(&mut conn);

    migrate(&mut conn).expect("cross-table triggers must survive table rebuild");
    let decisions: i64 = conn
        .query_row(
            "SELECT count(*) FROM decisions WHERE decision_id = 'decision-1'",
            [],
            |row| row.get(0),
        )
        .expect("decision row retained");
    let candidates: i64 = conn
        .query_row(
            "SELECT count(*) FROM candidates WHERE candidate_id = 'cand-1'",
            [],
            |row| row.get(0),
        )
        .expect("candidate row retained");
    assert_eq!((decisions, candidates), (1, 1));
}

#[test]
fn broken_0005_migration_fails_and_leaves_version_4() {
    let mut conn = Connection::open_in_memory().expect("raw in-memory connection");
    migrate_with(&mut conn, &MIGRATIONS[..4], None).expect("migrate through 0004");
    let tables_before = names_of(&conn, "table");
    let triggers_before = names_of(&conn, "trigger");
    let injected = [&MIGRATIONS[..4], &[(5, BROKEN_0005_SQL)][..]].concat();

    let result = migrate_with(&mut conn, &injected, None);

    assert!(result.is_err(), "broken 0005 must fail");
    assert_eq!(user_version(&conn), 4);
    assert_eq!(names_of(&conn, "table"), tables_before);
    assert_eq!(names_of(&conn, "trigger"), triggers_before);
}

#[test]
fn migration_0002_statement_order_passes_rename_test() {
    let mut conn = Connection::open_in_memory().expect("raw in-memory connection");
    conn.pragma_update(None, "foreign_keys", "ON")
        .expect("enable foreign keys");
    seed_v1_with_cross_table_references(&mut conn);
    conn.pragma_update(None, "foreign_keys", "OFF")
        .expect("disable foreign keys for migration");
    conn.execute_batch("BEGIN IMMEDIATE;")
        .expect("begin migration");

    let renames = [
        ("candidates_m2", "candidates"),
        ("candidate_edges_m2", "candidate_edges"),
        ("evidence_m2", "evidence"),
        ("decisions_m2", "decisions"),
        ("git_operations_m2", "git_operations"),
    ];
    let mut cursor = 0;
    for (temporary, table) in renames {
        let rename = format!("ALTER TABLE {temporary} RENAME TO {table};");
        let relative = M2_SQL[cursor..]
            .find(&rename)
            .expect("expected rebuild rename order");
        let rename_at = cursor + relative;
        conn.execute_batch(&M2_SQL[cursor..rename_at])
            .unwrap_or_else(|error| panic!("SQL before {rename} failed: {error}"));

        for old_trigger in [
            "decisions_derived_requires_adopted_conflict_judgment",
            "decisions_derived_requires_conflict_resolution_candidate",
        ] {
            let exists: i64 = conn
                .query_row(
                    "SELECT count(*) FROM sqlite_master WHERE type='trigger' AND name=?1",
                    [old_trigger],
                    |row| row.get(0),
                )
                .expect("check cross-table trigger order");
            assert_eq!(
                exists, 0,
                "cross-table trigger {old_trigger} survived before {rename}"
            );
        }
        assert_trigger_bodies_resolve(&conn, &rename);
        conn.execute_batch(&rename)
            .unwrap_or_else(|error| panic!("{rename} failed: {error}"));
        cursor = rename_at + rename.len();
    }
    conn.execute_batch(&M2_SQL[cursor..])
        .expect("finish migration statements");
    conn.execute_batch("COMMIT;").expect("commit migration");
    conn.pragma_update(None, "foreign_keys", "ON")
        .expect("restore foreign keys");
    assert_eq!(
        user_version(&conn),
        1,
        "statement-order fixture runs DDL only"
    );
}

#[test]
fn migration_runner_rejects_fk_violation_introduced_by_migration() {
    let mut conn = Connection::open_in_memory().expect("raw in-memory connection");
    conn.pragma_update(None, "foreign_keys", "ON")
        .expect("enable foreign keys");
    seed_v1_with_cross_table_references(&mut conn);

    let result = migrate_with(
        &mut conn,
        &[
            (1, INIT_SQL),
            (
                2,
                "DROP TRIGGER candidates_no_delete; DELETE FROM candidates WHERE candidate_id='cand-1';",
            ),
        ],
        None,
    );
    let error = result.expect_err("foreign-key violation must reject migration");
    assert!(
        matches!(error, StoreError::ForeignKeyCheck { version: 2, violations } if violations > 0),
        "unexpected error: {error}"
    );
    assert_eq!(user_version(&conn), 1, "failed migration is rolled back");
    let candidate: i64 = conn
        .query_row(
            "SELECT count(*) FROM candidates WHERE candidate_id='cand-1'",
            [],
            |row| row.get(0),
        )
        .expect("candidate restored by rollback");
    assert_eq!(candidate, 1);
    assert_eq!(
        conn.pragma_query_value(None, "foreign_keys", |row| row.get::<_, i64>(0))
            .unwrap(),
        1,
        "foreign keys must be restored after failure"
    );
}

#[test]
fn migration_runner_restores_foreign_keys_on() {
    let mut conn = Connection::open_in_memory().expect("raw in-memory connection");
    conn.pragma_update(None, "foreign_keys", "ON")
        .expect("enable foreign keys");
    migrate(&mut conn).expect("migrate");
    assert_eq!(
        conn.pragma_query_value(None, "foreign_keys", |row| row.get::<_, i64>(0))
            .unwrap(),
        1
    );
}
