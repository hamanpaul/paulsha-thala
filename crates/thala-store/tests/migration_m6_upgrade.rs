//! 驗證正式 0007 的升級、備份、相容性與交易回滾。
mod common;

use rusqlite::Connection;
use tempfile::tempdir;
use thala_domain::ids::JobId;
use thala_domain::job::JobRef;
use thala_domain::release::{schema_open_verdict, SchemaOpenVerdict, SchemaRangeRecord};
use thala_domain::resource::FallbackTrace;
use thala_store::connection::{open_checked, open_for_migration, StoreError};
use thala_store::migrate::{
    fixture_schema_version, migrate, migrate_with, registered_migrations, MIGRATIONS,
};
use thala_store::{facts, write};

const OLD: SchemaRangeRecord = SchemaRangeRecord {
    readable_min: 5,
    readable_max: 6,
    writable_min: 5,
    writable_max: 6,
    migrates_to: None,
};

fn version(conn: &Connection) -> u32 {
    conn.pragma_query_value(None, "user_version", |r| r.get(0))
        .unwrap()
}
fn count(conn: &Connection, table: &str) -> i64 {
    conn.query_row(&format!("SELECT count(*) FROM {table}"), [], |r| r.get(0))
        .unwrap()
}

#[test]
fn upgrade_preserves_selection_trace_and_old_rows() {
    let mut conn = Connection::open_in_memory().unwrap();
    migrate_with(
        &mut conn,
        &MIGRATIONS[..6],
        Some(&|tx| {
            tx.execute_batch(common::BASE_SEED)?;
            Ok(())
        }),
    )
    .unwrap();
    let job = JobRef {
        job: JobId("job-1".into()),
        attempt: 1,
    };
    let trace = FallbackTrace {
        candidates: vec![],
        excluded: vec![],
        reason: None,
        skipped: vec![],
        selected: None,
        entered_api: false,
        api_budget_remaining: None,
        api_estimate: None,
        refusal: None,
        tier: None,
        quota_gate_notes: vec![],
        scheduling: None,
    };
    write::record_job_selection_trace(&conn, &job, &trace).unwrap();
    let before = facts::load_job_selection_trace(&conn, &job).unwrap();
    assert_eq!(before, Some(trace));
    let tables = [
        "specs",
        "workflows",
        "claims",
        "jobs",
        "budgets",
        "candidates",
        "evidence",
        "job_selection_traces",
    ];
    let counts: Vec<_> = tables.iter().map(|table| count(&conn, table)).collect();
    migrate(&mut conn).unwrap();
    assert_eq!(version(&conn), 9);
    assert_eq!(
        counts,
        tables
            .iter()
            .map(|table| count(&conn, table))
            .collect::<Vec<_>>()
    );
    assert_eq!(
        facts::load_job_selection_trace(&conn, &job).unwrap(),
        before
    );
    for table in ["scheduling_policy_versions", "scheduling_events"] {
        assert_eq!(count(&conn, table), 0);
    }
    assert!(facts::witness_check(&conn).unwrap().is_empty());
    assert!(facts::mutation_audit_findings(&conn).unwrap().is_empty());
}

#[test]
fn release_upgrade_backup_and_old_image_restore() {
    let dir = tempdir().unwrap();
    let path = dir.path().join("state.db");
    let backup = dir.path().join("backup.db");
    {
        let mut conn = Connection::open(&path).unwrap();
        migrate_with(&mut conn, &MIGRATIONS[..6], Some(&|tx| { tx.execute_batch(common::BASE_SEED)?; tx.execute_batch("INSERT INTO release_records(release_id, manifest_json, binary_sha256, installed_seq) VALUES ('build-test', '{}', 'sha-test', 1); INSERT INTO release_promotions(promotion_id, to_release, approved_sha256, origin, state, requested_seq, updated_seq) VALUES ('promotion-test', 'build-test', 'sha-test', 'test', 'switched', 1, 1);")?; Ok(()) })).unwrap();
        conn.execute("VACUUM INTO ?1", [backup.to_str().unwrap()])
            .unwrap();
    }
    let latest = SchemaRangeRecord {
        readable_max: 9,
        writable_max: 9,
        ..OLD
    };
    drop(open_checked(&path, &latest, true).unwrap());
    let conn = open_for_migration(&path, Some("promotion-test"), None).unwrap();
    assert_eq!(version(&conn), 9);
    assert_eq!(count(&conn, "claims"), 2);
    drop(conn);
    assert_eq!(version(&Connection::open(&backup).unwrap()), 6);
    for write in [false, true] {
        assert!(matches!(
            open_checked(&path, &OLD, write),
            Err(StoreError::SchemaNewerThanBinary {
                db: 9,
                max_known: 6
            })
        ));
    }
    assert_eq!(
        schema_open_verdict(&OLD, 7, Some((7, 7))),
        SchemaOpenVerdict::TooNew {
            db: 7,
            max_known: 6
        }
    );
    for suffix in ["-wal", "-shm"] {
        let _ = std::fs::remove_file(format!("{}{suffix}", path.display()));
    }
    std::fs::copy(&backup, &path).unwrap();
    drop(open_checked(&path, &OLD, false).unwrap());
    let conn = open_checked(&path, &OLD, true).unwrap();
    assert_eq!(version(&conn), 6);
    conn.execute("INSERT INTO workflows(workflow_identity, kind, version, definition_json) VALUES ('restored', 'classify_children', 1, '{}')", []).unwrap();
    assert_eq!(count(&conn, "workflows"), 2);
}

#[test]
fn fixture_version_follows_shipped_versions() {
    assert_eq!(fixture_schema_version(), 10);
    assert_eq!(fixture_schema_version(), MIGRATIONS.last().unwrap().0 + 1);
    let registered = registered_migrations();
    assert!(registered.windows(2).all(|pair| pair[0].0 < pair[1].0));
}

#[cfg(feature = "test-support")]
#[test]
fn fixture_migration_has_distinct_compatibility() {
    let mut conn = Connection::open_in_memory().unwrap();
    migrate_with(&mut conn, &registered_migrations(), None).unwrap();
    assert_eq!(version(&conn), 10);
    for v in [7, 8, 9, 10] {
        let compat: (u32, u32, u32) = conn
            .query_row(
                "SELECT version, min_reader, min_writer FROM schema_compat WHERE version = ?1",
                [v],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .unwrap();
        assert_eq!(compat, (v, v, v));
    }
}

#[test]
fn failed_seventh_migration_rolls_back_everything() {
    let mut conn = Connection::open_in_memory().unwrap();
    migrate_with(&mut conn, &MIGRATIONS[..6], None).unwrap();
    let tables = || -> Vec<String> {
        let mut stmt = conn
            .prepare("SELECT name FROM sqlite_master WHERE type='table' ORDER BY name")
            .unwrap();
        stmt.query_map([], |r| r.get(0))
            .unwrap()
            .map(Result::unwrap)
            .collect()
    };
    let before_tables = tables();
    let before_witness: Vec<(String, i64, Option<i64>)> = conn
        .prepare(
            "SELECT table_name, expected_rows, rowid_gap FROM state_witness ORDER BY table_name",
        )
        .unwrap()
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
        .unwrap()
        .map(Result::unwrap)
        .collect();
    let before_audit = count(&conn, "mutation_audit");
    let mut broken = MIGRATIONS[..6].to_vec();
    broken.push((7, "CREATE TABLE half_applied (x INTEGER); INSERT INTO state_witness(table_name, expected_rows, rowid_gap) VALUES ('half_applied', 0, 0); THIS IS NOT SQL;"));
    assert!(matches!(
        migrate_with(&mut conn, &broken, None),
        Err(StoreError::Migration { version: 7, .. })
    ));
    assert_eq!(version(&conn), 6);
    let after_tables: Vec<String> = conn
        .prepare("SELECT name FROM sqlite_master WHERE type='table' ORDER BY name")
        .unwrap()
        .query_map([], |r| r.get(0))
        .unwrap()
        .map(Result::unwrap)
        .collect();
    let after_witness: Vec<(String, i64, Option<i64>)> = conn
        .prepare(
            "SELECT table_name, expected_rows, rowid_gap FROM state_witness ORDER BY table_name",
        )
        .unwrap()
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
        .unwrap()
        .map(Result::unwrap)
        .collect();
    assert_eq!(before_tables, after_tables);
    assert_eq!(before_witness, after_witness);
    assert_eq!(before_audit, count(&conn, "mutation_audit"));
}
