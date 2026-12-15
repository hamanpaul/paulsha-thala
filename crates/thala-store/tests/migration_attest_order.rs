use rusqlite::Connection;
use thala_store::connection::StoreError;
use thala_store::facts::mutation_audit_findings;
use thala_store::migrate::{migrate_with, MIGRATIONS};

const SYNTHETIC: &str = "
CREATE TABLE synthetic_witness (value INTEGER);
INSERT INTO state_witness(table_name, expected_rows, rowid_gap)
SELECT 'synthetic_witness', count(*), NULL FROM synthetic_witness;
UPDATE state_witness SET expected_rows = expected_rows WHERE table_name = 'jobs';
";

fn migrations(sql: &str) -> Vec<(u32, &str)> {
    let mut migrations = MIGRATIONS.to_vec();
    migrations.push((MIGRATIONS.last().unwrap().0 + 1, sql));
    migrations
}

fn count(conn: &Connection, sql: &str) -> i64 {
    conn.query_row(sql, [], |row| row.get(0)).unwrap()
}

fn check_upgrade(initial: usize) {
    let mut conn = Connection::open_in_memory().unwrap();
    if initial > 0 {
        migrate_with(&mut conn, &MIGRATIONS[..initial], None).unwrap();
    }
    migrate_with(&mut conn, &migrations(SYNTHETIC), None).unwrap();
    assert_eq!(
        count(&conn, "PRAGMA user_version"),
        i64::from(MIGRATIONS.last().unwrap().0 + 1)
    );
    assert_eq!(
        count(
            &conn,
            "SELECT count(*) FROM state_witness WHERE table_name = 'synthetic_witness'"
        ),
        1
    );
    let observed = count(&conn, "SELECT count(*) FROM mutation_audit WHERE table_name = 'state_witness' AND kind = 'observed'");
    let attested = count(&conn, "SELECT count(*) FROM mutation_audit WHERE table_name = 'state_witness' AND kind = 'attested'");
    // 移除迴圈內安裝時，全新安裝與 v5 升級都會出現 state_witness 的 UnattestedMutation。
    assert!(
        mutation_audit_findings(&conn).unwrap().is_empty(),
        "findings: {:?}",
        mutation_audit_findings(&conn).unwrap()
    );
    assert!(observed > 0);
    assert_eq!(observed, attested);
}

#[test]
fn fresh_install_attests_later_migration() {
    check_upgrade(0);
}
#[test]
fn upgrade_from_v5_attests_later_migration() {
    check_upgrade(5);
}
#[test]
fn upgrade_from_v6_attests_later_migration() {
    check_upgrade(6);
}

#[test]
fn failed_migration_rolls_back_witness_and_audit() {
    let mut conn = Connection::open_in_memory().unwrap();
    migrate_with(&mut conn, MIGRATIONS, None).unwrap();
    let before = (
        count(&conn, "PRAGMA user_version"),
        count(&conn, "SELECT count(*) FROM state_witness"),
        count(&conn, "SELECT count(*) FROM mutation_audit"),
    );
    let sql = format!("{SYNTHETIC}\nINVALID SQL;");
    let error = migrate_with(&mut conn, &migrations(&sql), None).unwrap_err();
    assert!(
        matches!(error, StoreError::Migration { version, .. } if version == MIGRATIONS.last().unwrap().0 + 1)
    );
    let after = (
        count(&conn, "PRAGMA user_version"),
        count(&conn, "SELECT count(*) FROM state_witness"),
        count(&conn, "SELECT count(*) FROM mutation_audit"),
    );
    assert_eq!(before, after);
}

#[test]
fn v5_has_no_temp_attestation_triggers() {
    let mut conn = Connection::open_in_memory().unwrap();
    migrate_with(&mut conn, &MIGRATIONS[..5], None).unwrap();
    assert_eq!(count(&conn, "PRAGMA user_version"), 5);
    assert_eq!(count(&conn, "SELECT count(*) FROM main.sqlite_master WHERE type = 'table' AND name = 'mutation_audit'"), 0);
    assert_eq!(
        count(
            &conn,
            "SELECT count(*) FROM sqlite_temp_master WHERE type = 'trigger'"
        ),
        0
    );
}
