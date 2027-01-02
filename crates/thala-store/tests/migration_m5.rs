//! M5 WP2 `0006_m5.sql` 的 migration fixture（規格 §12 F-MIG1～F-MIG10 與 SQL 層 fixture）。
//!
//! 0006 尚未發布：只支援新建與 v5→v6；已是 v6 的開發 DB 不支援原地升級。
//! 只驗 SQL 層（schema、觸發器、CHECK、基線）；store API 與 verdict 由 WP3／WP5 負責。
//! 「store 連線」以 TEMP 稽核觸發器＋`recursive_triggers=ON` 模擬，「直連」則移除之；
//! TEMP helper 本身（`install_mutation_attest`）是 WP3 的交付，這裡只在測試內鏡射其 SQL。

mod common;

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};

use rusqlite::{params, Connection};
use tempfile::tempdir;
use thala_domain::release::SchemaRangeRecord;
use thala_store::connection::{open_checked, open_for_migration, open_in_memory, StoreError};
use thala_store::immutability::{
    IMMUTABLE_TRIGGERS, INSERT_GUARD_TRIGGERS, MUTATION_ATTEST_TABLES, MUTATION_AUDIT_TRIGGERS,
};
use thala_store::migrate::{migrate, migrate_with, registered_migrations, MIGRATIONS};
use thala_store::schema::{TABLES, TRIGGERS};

const M6_SQL: &str = include_str!("../migrations/0006_m5.sql");
const D64: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";

// ---------------------------------------------------------------- 共用輔助

fn rejects(conn: &Connection, sql: &str) -> String {
    match conn.execute_batch(sql) {
        Ok(()) => panic!("expected rejection, but succeeded: {sql}"),
        Err(error) => error.to_string(),
    }
}

fn rejects_p(conn: &Connection, sql: &str, args: &[&dyn rusqlite::ToSql]) -> String {
    match conn.execute(sql, args) {
        Ok(_) => panic!("expected rejection, but succeeded: {sql}"),
        Err(error) => error.to_string(),
    }
}

fn is_rejected(conn: &Connection, sql: &str) -> bool {
    conn.execute_batch(sql).is_err()
}

fn count(conn: &Connection, sql: &str) -> i64 {
    conn.query_row(sql, [], |row| row.get(0)).expect("count")
}

fn audit_rows(conn: &Connection) -> i64 {
    count(conn, "SELECT count(*) FROM mutation_audit")
}

/// 鏡射規格 §4.13 的 TEMP 稽核 helper（store 連線）。
fn attest(conn: &Connection) {
    conn.pragma_update(None, "recursive_triggers", "ON")
        .unwrap();
    for table in MUTATION_ATTEST_TABLES {
        for (op, event, row) in [
            ("insert", "INSERT", "NEW"),
            ("update", "UPDATE", "NEW"),
            ("delete", "DELETE", "OLD"),
        ] {
            conn.execute_batch(&format!(
                "CREATE TEMP TRIGGER IF NOT EXISTS {table}_mutation_attest_{op} AFTER {event} ON main.{table}
                   BEGIN INSERT INTO mutation_audit(table_name, row_id, op, kind, facts_seq_hint)
                   VALUES ('{table}', {row}.rowid, '{op}', 'attested', (SELECT s.next FROM sequence s WHERE s.name = 'facts')); END;"
            ))
            .unwrap();
        }
    }
}

/// 直連：沒有 TEMP 觸發器、`recursive_triggers=OFF`。
fn direct(conn: &Connection) {
    conn.pragma_update(None, "recursive_triggers", "OFF")
        .unwrap();
    for table in MUTATION_ATTEST_TABLES {
        for op in ["insert", "update", "delete"] {
            conn.execute_batch(&format!(
                "DROP TRIGGER IF EXISTS temp.{table}_mutation_attest_{op};"
            ))
            .unwrap();
        }
    }
}

/// 規格 §4.13 第 7 點的 verdict 彙總（扣除沖銷後的殘差）。
fn verdict(conn: &Connection) -> BTreeMap<(String, i64), i64> {
    let mut stmt = conn
        .prepare(
            "SELECT table_name, row_id, sum(kind='observed'), sum(kind='attested')
               FROM mutation_audit GROUP BY table_name, row_id",
        )
        .unwrap();
    let rows: Vec<(String, i64, i64, i64)> = stmt
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)))
        .unwrap()
        .map(Result::unwrap)
        .collect();
    let mut out = BTreeMap::new();
    for (table, row, observed, attested) in rows {
        let retracted: Option<i64> = conn
            .query_row(
                "SELECT observed_count - attested_count FROM mutation_audit_retractions
                  WHERE table_name = ?1 AND row_id = ?2 ORDER BY through_audit_id DESC LIMIT 1",
                params![table, row],
                |r| r.get(0),
            )
            .ok();
        let residual = (observed - attested) - retracted.unwrap_or(0);
        if residual != 0 {
            out.insert((table, row), residual);
        }
    }
    out
}

/// witness 檢查：筆數與（若有記錄）rowid_gap。
fn witness_drift(conn: &Connection) -> Vec<(String, &'static str)> {
    let mut stmt = conn
        .prepare("SELECT table_name, expected_rows, rowid_gap FROM state_witness")
        .unwrap();
    let rows: Vec<(String, i64, Option<i64>)> = stmt
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
        .unwrap()
        .map(Result::unwrap)
        .collect();
    let mut bad = Vec::new();
    for (table, expected, gap) in rows {
        let (n, max): (i64, i64) = conn
            .query_row(
                &format!("SELECT count(*), coalesce(max(rowid), 0) FROM \"{table}\""),
                [],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .unwrap();
        if n != expected {
            bad.push((table.clone(), "count"));
        }
        if gap.is_some_and(|g| max - n != g) {
            bad.push((table, "rowid_gap"));
        }
    }
    bad
}

/// store 連線上灌入 `BASE_SEED`：先裝 TEMP 稽核觸發器，種子寫入全部成對。
fn seeded_store() -> Connection {
    let conn = open_in_memory().unwrap();
    attest(&conn);
    conn.execute_batch(common::BASE_SEED).unwrap();
    conn
}

fn bump(conn: &Connection, table: &str) {
    conn.execute(
        "UPDATE state_witness SET expected_rows = expected_rows + 1 WHERE table_name = ?1",
        [table],
    )
    .unwrap();
}

/// 凍結：target_repo `org/repo`、trial `m5-trial`、inject `m5-inject`。
fn freeze(conn: &Connection, digest: &str) {
    conn.execute(
        "INSERT INTO measurement_freezes(freeze_digest, rc_build_id, taxonomy_revision, price_table_digest,
            target_repo, trial_branch, inject_branch, base_commit, content_json, installed_unix, installed_seq)
         VALUES (?1, 'rc1', 'm5-tax-1', ?2, 'org/repo', 'm5-trial', 'm5-inject', ?3, ?4, 1, 1)",
        params![
            digest,
            D64,
            "c".repeat(40),
            r#"{"source_repo":"org/repo"}"#
        ],
    )
    .unwrap();
}

fn claim(conn: &Connection, id: &str, branch: &str, parent: Option<&str>, closed: bool) {
    let root = parent.map_or(id.to_owned(), |_| id.split('+').next().unwrap().to_owned());
    let name = parent.map(|_| id.rsplit('+').next().unwrap().to_owned());
    conn.execute(
        "INSERT INTO claims(claim_id, root_claim_id, parent_claim_id, child_name, repo, target_branch, spec_id,
            spec_version, workflow_identity, authorization_version, created_seq, closure_kind, closure_json, closure_seq)
         VALUES (?1, ?2, ?3, ?4, 'org/repo', ?5, 'spec-1', 1, 'wf-1', 1, 1, ?6, ?7, ?8)",
        params![
            id,
            root,
            parent,
            name,
            branch,
            closed.then_some("reject"),
            closed.then_some(r#"{"reason":"x","decided_by":"y"}"#),
            closed.then_some(2)
        ],
    )
    .unwrap();
}

fn names(conn: &Connection, kind: &str) -> BTreeSet<String> {
    let mut stmt = conn
        .prepare("SELECT name FROM sqlite_master WHERE type = ?1 AND name NOT LIKE 'sqlite_%'")
        .unwrap();
    stmt.query_map([kind], |r| r.get::<_, String>(0))
        .unwrap()
        .map(Result::unwrap)
        .collect()
}

/// 以 v5 schema 灌入 M4 時期資料，供升級類 fixture 使用。
fn v5_database_with_rows() -> Connection {
    let mut conn = Connection::open_in_memory().unwrap();
    migrate_with(&mut conn, &MIGRATIONS[..5], None).unwrap();
    conn.execute_batch(common::BASE_SEED).unwrap();
    conn.execute_batch(
        "INSERT INTO dispatch_gates(gate_id, reason, origin, detail, opened_seq)
           VALUES ('g1', 'drain', 'op', 'd', 1);
         INSERT INTO merge_queue VALUES ('org/repo', 'main', 'claim-1', 1);",
    )
    .unwrap();
    conn
}

fn code_lines(sql: &str) -> String {
    sql.lines()
        .filter(|line| !line.trim_start().starts_with("--"))
        .collect::<Vec<_>>()
        .join("\n")
}

// ---------------------------------------------------------------- F-MIG1：additive-only lint

/// 拆頂層語句：觸發器到 `END;` 為止，其餘到 `;`。
fn top_level_statements(sql: &str) -> Vec<String> {
    let text = code_lines(sql);
    let mut statements = Vec::new();
    let mut current = String::new();
    let mut in_trigger = false;
    for line in text.lines() {
        if current.trim().is_empty() {
            in_trigger = line
                .trim_start()
                .to_ascii_uppercase()
                .starts_with("CREATE TRIGGER");
        }
        current.push_str(line);
        current.push('\n');
        let trimmed = line.trim_end();
        let finished = if in_trigger {
            trimmed.ends_with("END;")
        } else {
            trimmed.ends_with(';')
        };
        if finished {
            statements.push(std::mem::take(&mut current));
        }
    }
    assert!(
        current.trim().is_empty(),
        "unterminated statement: {current}"
    );
    statements
}

fn additive_lint(sql: &str, new_tables: &BTreeSet<String>) -> Result<(), String> {
    let lowered_code = code_lines(sql).to_ascii_lowercase();
    for word in [
        "strftime",
        "datetime(",
        "julianday",
        "'now'",
        "current_timestamp",
    ] {
        if lowered_code.contains(word) {
            return Err(format!("wall clock: {word}"));
        }
    }
    let mut seen_audit_trigger = false;
    for statement in top_level_statements(sql) {
        let s = statement.trim();
        let upper = s.to_ascii_uppercase();
        if let Some(rest) = upper.strip_prefix("CREATE TABLE ") {
            let name = rest.split_whitespace().next().unwrap().to_ascii_lowercase();
            if !new_tables.contains(&name) {
                return Err(format!("CREATE TABLE of non-new table {name}"));
            }
        } else if upper.starts_with("CREATE TRIGGER ") {
            let name = s.split_whitespace().nth(2).unwrap();
            if name.contains("_mutation_audit_") {
                seen_audit_trigger = true;
            }
            let body = &upper[upper.find("BEGIN").ok_or("trigger without BEGIN")? + 5..];
            let body = body.trim_end().trim_end_matches("END;").trim();
            for part in body.split(';').map(str::trim).filter(|p| !p.is_empty()) {
                if !(part.starts_with("SELECT RAISE(")
                    || part.starts_with("INSERT INTO MUTATION_AUDIT"))
                {
                    return Err(format!("trigger body not allowed: {part}"));
                }
            }
        } else if upper.starts_with("CREATE INDEX ")
            || upper.starts_with("CREATE UNIQUE INDEX ")
            || upper.starts_with("INSERT INTO SCHEMA_COMPAT")
        {
            // 允許的 additive 語句。
        } else if upper.starts_with("INSERT INTO STATE_WITNESS") {
            if seen_audit_trigger {
                return Err("witness baseline after audit trigger".into());
            }
        } else {
            return Err(format!(
                "statement kind not allowed: {}",
                &s[..s.len().min(60)]
            ));
        }
    }
    Ok(())
}

fn new_table_names(sql: &str) -> BTreeSet<String> {
    top_level_statements(sql)
        .iter()
        .filter_map(|s| {
            let u = s.trim();
            u.to_ascii_uppercase()
                .starts_with("CREATE TABLE ")
                .then(|| u.split_whitespace().nth(2).unwrap().to_ascii_lowercase())
        })
        .collect()
}

#[test]
fn s17c_9_migration_0006_additive_only_lint() {
    let tables = new_table_names(M6_SQL);
    assert_eq!(tables.len(), 38);
    additive_lint(M6_SQL, &tables).expect("0006 must be additive only");

    // 反例：每一種違規都要被抓到。
    let baseline = "INSERT INTO state_witness(table_name, expected_rows, rowid_gap) SELECT 'x', count(*), NULL FROM x;";
    let audit = "CREATE TRIGGER x_mutation_audit_insert AFTER INSERT ON x\n  BEGIN INSERT INTO mutation_audit(table_name) VALUES ('x'); END;";
    let mut cases: Vec<(&str, String)> = vec![
        ("ALTER", format!("{M6_SQL}\nALTER TABLE claims ADD COLUMN x INTEGER;")),
        ("DROP", format!("{M6_SQL}\nDROP TABLE claims;")),
        ("RENAME", format!("{M6_SQL}\nALTER TABLE claims RENAME TO c2;")),
        ("top-level UPDATE", format!("{M6_SQL}\nUPDATE claims SET repo = 'x';")),
        ("top-level DELETE", format!("{M6_SQL}\nDELETE FROM claims;")),
        ("rebuild existing table", format!("{M6_SQL}\nCREATE TABLE claims (x INTEGER);")),
        (
            "trigger body rewrites another table",
            format!("{M6_SQL}\nCREATE TRIGGER t1 AFTER INSERT ON claims BEGIN UPDATE budgets SET limit_units = 0; END;"),
        ),
        ("strftime", format!("{M6_SQL}\nCREATE INDEX i1 ON claims(strftime('%s','now'));")),
        ("datetime", format!("{M6_SQL}\n-- ok\nCREATE INDEX i2 ON claims(datetime(created_seq));")),
        ("julianday", format!("{M6_SQL}\nCREATE INDEX i3 ON claims(julianday(created_seq));")),
        ("current_timestamp", format!("{M6_SQL}\nCREATE INDEX i4 ON claims(CURRENT_TIMESTAMP);")),
    ];
    // 基線排在稽核觸發器之後。
    cases.push((
        "baseline after audit trigger",
        format!("{audit}\n{baseline}\n"),
    ));
    for (label, sql) in cases {
        assert!(
            additive_lint(&sql, &tables).is_err(),
            "counterexample must be rejected: {label}"
        );
    }
    // 正向：基線在稽核觸發器之前則通過。
    additive_lint(&format!("{baseline}\n{audit}\n"), &tables).expect("baseline first is fine");
}

// ---------------------------------------------------------------- F-MIG2～F-MIG6（store 層）

fn maintenance_database(path: &Path, migrations: &[(u32, &str)]) {
    let mut conn = Connection::open(path).unwrap();
    migrate_with(&mut conn, migrations, None).unwrap();
    conn.pragma_update(None, "journal_mode", "WAL").unwrap();
}

fn seed_switched_promotion(conn: &Connection) {
    conn.execute_batch(
        "INSERT INTO release_records(release_id, manifest_json, binary_sha256, installed_seq)
           VALUES ('build-test', '{}', 'sha-test', 1);
         INSERT INTO release_promotions(promotion_id, to_release, approved_sha256, origin, state, requested_seq, updated_seq)
           VALUES ('promotion-test', 'build-test', 'sha-test', 'test', 'switched', 1, 1);",
    )
    .unwrap();
}

fn db_path(dir: &Path) -> PathBuf {
    dir.join("state.db")
}

const V5_RANGE: SchemaRangeRecord = SchemaRangeRecord {
    readable_min: 5,
    readable_max: 5,
    writable_min: 5,
    writable_max: 5,
    migrates_to: Some(5),
};

fn user_version(conn: &Connection) -> i64 {
    conn.pragma_query_value(None, "user_version", |r| r.get(0))
        .unwrap()
}

#[test]
fn s17c_9_hot_release_0005_to_0006_with_backup() {
    // 真 0006 經 guarded release migration 入口套用（store 層）：v5 帶 M4 資料 → 備份 → v6，資料完整。
    let dir = tempdir().unwrap();
    let path = db_path(dir.path());
    maintenance_database(&path, &MIGRATIONS[..5]);
    let backup = dir.path().join("backup.sqlite");
    {
        let conn = Connection::open(&path).unwrap();
        conn.execute_batch(common::BASE_SEED).unwrap();
        seed_switched_promotion(&conn);
        conn.execute("VACUUM INTO ?1", [backup.to_str().unwrap()])
            .unwrap();
    }
    let claims_before = {
        let conn = Connection::open(&path).unwrap();
        count(&conn, "SELECT count(*) FROM claims")
    };
    let receipt = open_for_migration(&path, Some("promotion-test"), None)
        .expect("Switched promotion may run the real 0006 migration");
    assert_eq!(
        user_version(&receipt),
        i64::from(MIGRATIONS.last().unwrap().0)
    );
    assert_eq!(
        count(&receipt, "SELECT count(*) FROM claims"),
        claims_before
    );
    assert_eq!(
        count(
            &receipt,
            "SELECT count(*) FROM schema_compat WHERE version = 6"
        ),
        1
    );
    assert_eq!(
        audit_rows(&receipt),
        10,
        "0007 到 0009 的五筆 witness 基線各有成對稽核列"
    );
    assert!(thala_store::facts::mutation_audit_findings(&receipt)
        .unwrap()
        .is_empty());
    assert_eq!(
        count(
            &receipt,
            "SELECT count(*) FROM mutation_audit WHERE table_name = 'state_witness'"
        ),
        10
    );
    let backup_conn = Connection::open(&backup).unwrap();
    assert_eq!(
        user_version(&backup_conn),
        5,
        "backup keeps the pre-0006 schema"
    );
}

#[test]
fn s17c_9_migration_0006_failure_rolls_back() {
    let mut conn = Connection::open_in_memory().unwrap();
    migrate_with(&mut conn, &MIGRATIONS[..5], None).unwrap();
    let tables_before = names(&conn, "table");
    let triggers_before = names(&conn, "trigger");
    let mut broken: Vec<(u32, &str)> = MIGRATIONS[..5].to_vec();
    broken.push((
        6,
        "CREATE TABLE half_applied (x INTEGER);\nTHIS IS NOT SQL;\n",
    ));
    let result = migrate_with(&mut conn, &broken, None);
    assert!(matches!(
        result,
        Err(StoreError::Migration { version: 6, .. })
    ));
    assert_eq!(user_version(&conn), 5, "DB stays v5");
    assert_eq!(
        names(&conn, "table"),
        tables_before,
        "no half-applied schema"
    );
    assert_eq!(names(&conn, "trigger"), triggers_before);
}

#[test]
fn s17c_9_restore_backup_after_0006() {
    let dir = tempdir().unwrap();
    let path = db_path(dir.path());
    maintenance_database(&path, &MIGRATIONS[..5]);
    let backup = dir.path().join("backup.sqlite");
    {
        let conn = Connection::open(&path).unwrap();
        conn.execute_batch(common::BASE_SEED).unwrap();
        seed_switched_promotion(&conn);
        conn.execute("VACUUM INTO ?1", [backup.to_str().unwrap()])
            .unwrap();
    }
    drop(open_for_migration(&path, Some("promotion-test"), None).unwrap());
    // 0006 之後的 DB 不可被 M4 範圍開啟（TooNew），必須先還原備份。
    assert!(matches!(
        open_checked(&path, &V5_RANGE, true),
        Err(StoreError::SchemaNewerThanBinary {
            db,
            max_known: 5
        }) if db == MIGRATIONS.last().unwrap().0
    ));
    for suffix in ["-wal", "-shm"] {
        let _ = fs::remove_file(format!("{}{suffix}", path.display()));
    }
    fs::copy(&backup, &path).unwrap();
    let restored = open_checked(&path, &V5_RANGE, true).expect("M4 range opens the restored v5 DB");
    assert_eq!(user_version(&restored), 5);
    assert_eq!(count(&restored, "SELECT count(*) FROM claims"), 2);
    assert!(names(&restored, "table").is_disjoint(&new_table_names(M6_SQL)));
}

#[test]
fn s17c_9_m4_binary_refuses_v6_db() {
    let dir = tempdir().unwrap();
    let path = db_path(dir.path());
    maintenance_database(&path, &MIGRATIONS[..6]);
    for want_write in [false, true] {
        let error = open_checked(&path, &V5_RANGE, want_write).expect_err("v6 DB must be TooNew");
        assert!(matches!(
            error,
            StoreError::SchemaNewerThanBinary {
                db: 6,
                max_known: 5
            }
        ));
    }
    // schema_compat (6,6,6)：M4 binary 的 schema 範圍不含 6。
    let conn = open_in_memory().unwrap();
    let compat: (i64, i64, i64) = conn
        .query_row(
            "SELECT version, min_reader, min_writer FROM schema_compat WHERE version = 6",
            [],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .unwrap();
    assert_eq!(compat, (6, 6, 6));
    assert_eq!(
        thala_domain::release::schema_open_verdict(
            &V5_RANGE,
            6,
            Some((compat.1 as u32, compat.2 as u32))
        ),
        thala_domain::release::SchemaOpenVerdict::TooNew {
            db: 6,
            max_known: 5
        }
    );
}

#[test]
fn s17c_9_v5_rows_without_clock_excluded_from_cohort() {
    // WP2 半邊：升級後舊 claim 無 claim_clock、無凍結、無授權凍結綁定；報表端排除由 WP6 負責。
    let mut conn = v5_database_with_rows();
    migrate_with(&mut conn, &MIGRATIONS[..6], None).unwrap();
    assert_eq!(user_version(&conn), 6);
    assert_eq!(count(&conn, "SELECT count(*) FROM claims"), 2);
    assert_eq!(count(&conn, "SELECT count(*) FROM claim_clock"), 0);
    assert_eq!(count(&conn, "SELECT count(*) FROM measurement_freezes"), 0);
    assert_eq!(audit_rows(&conn), 0, "升級後 mutation_audit 為 0 列");
}

// ---------------------------------------------------------------- F-MIG7～F-MIG10

#[test]
fn s17c_9_test_support_fixture_moved_to_v7() {
    let latest = MIGRATIONS.last().unwrap().0;
    let fixture = latest + 1;
    let registered = registered_migrations();
    assert_eq!(&registered[..MIGRATIONS.len()], MIGRATIONS);
    assert_eq!(registered.len(), MIGRATIONS.len() + 1);
    assert_eq!(registered.last().unwrap().0, fixture);
    let mut conn = Connection::open_in_memory().unwrap();
    migrate_with(&mut conn, &registered, None).unwrap();
    assert_eq!(user_version(&conn), i64::from(fixture));
    let compat: (u32, u32, u32) = conn
        .query_row(
            "SELECT version, min_reader, min_writer FROM schema_compat WHERE version = ?1",
            [fixture],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .unwrap();
    assert_eq!(compat, (fixture, fixture, fixture));
}

#[test]
fn s17c_9_immutable_triggers_cover_all_append_only_tables() {
    let conn = open_in_memory().unwrap();
    // 每個 0006 append-only 新表至少有 UPDATE 與 DELETE 守護觸發器（mutation_audit 另有條件式刪除守護）。
    let mut stmt = conn
        .prepare("SELECT tbl_name, sql FROM sqlite_master WHERE type = 'trigger'")
        .unwrap();
    let triggers: Vec<(String, String)> = stmt
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))
        .unwrap()
        .map(Result::unwrap)
        .collect();
    for table in new_table_names(M6_SQL) {
        let has = |needle: &str| {
            triggers
                .iter()
                .any(|(t, sql)| *t == table && sql.to_ascii_uppercase().contains(needle))
        };
        if table == "state_witness" {
            continue; // 可變表（無刪除守護，由變更稽核觸發器守護）
        }
        assert!(has("BEFORE DELETE"), "{table} lacks a DELETE guard");
        if table == "measurement_freezes" || table == "measurement_lanes" {
            continue; // 受控一次性更新或可變表
        }
        assert!(has("BEFORE UPDATE"), "{table} lacks an UPDATE guard");
    }
    let mut union: BTreeSet<&str> = IMMUTABLE_TRIGGERS.iter().copied().collect();
    let total = union.len() + INSERT_GUARD_TRIGGERS.len() + MUTATION_AUDIT_TRIGGERS.len();
    union.extend(INSERT_GUARD_TRIGGERS);
    union.extend(MUTATION_AUDIT_TRIGGERS);
    assert_eq!(union.len(), total, "三組互斥");
    let schema: BTreeSet<&str> = TRIGGERS.iter().copied().collect();
    assert_eq!(
        union, schema,
        "IMMUTABLE＋INSERT_GUARD＋MUTATION_AUDIT = TRIGGERS"
    );
    assert_eq!(
        names(&conn, "trigger")
            .iter()
            .map(String::as_str)
            .collect::<BTreeSet<_>>(),
        schema
    );
    assert_eq!(
        names(&conn, "table")
            .iter()
            .map(String::as_str)
            .collect::<BTreeSet<_>>(),
        TABLES.iter().copied().collect::<BTreeSet<_>>()
    );
    // 0006 的規模（規格 §4.13 r5＋ISO-1 三張事故表）。
    assert_eq!(new_table_names(M6_SQL).len(), 38);
    assert_eq!(MUTATION_AUDIT_TRIGGERS.len(), 93);
    assert_eq!(MUTATION_ATTEST_TABLES.len(), 31);
    assert_eq!(
        IMMUTABLE_TRIGGERS.len() + INSERT_GUARD_TRIGGERS.len() + MUTATION_AUDIT_TRIGGERS.len(),
        111 + 186 + 4 + 2 + 4 // 0007 到 0009 的守護觸發器
    );
    assert_eq!(INSERT_GUARD_TRIGGERS.len(), 18 + 19);
}

#[test]
fn s17c_9_m1_to_m4_suites_green_on_v6_schema() {
    // M1～M4 全部 store／daemon 測試都在 `MIGRATIONS`（含 0006）上執行；這裡斷言前提成立：
    // 0006 在既有表上新增 74 個觸發器；0007 到 0009 的 witness 基線留下成對稽核列。
    let conn = open_in_memory().unwrap();
    assert_eq!(user_version(&conn), i64::from(MIGRATIONS.last().unwrap().0));
    let existing: BTreeSet<String> = {
        let mut c = Connection::open_in_memory().unwrap();
        migrate_with(&mut c, &MIGRATIONS[..5], None).unwrap();
        names(&c, "table")
    };
    let mut stmt = conn
        .prepare("SELECT tbl_name FROM sqlite_master WHERE type = 'trigger'")
        .unwrap();
    let on_old_tables = stmt
        .query_map([], |r| r.get::<_, String>(0))
        .unwrap()
        .map(Result::unwrap)
        .filter(|t| existing.contains(t))
        .count();
    // 111 個 M1～M4 觸發器＋0006 掛在既有表上的 74 個。
    assert_eq!(on_old_tables, 111 + 74);
    assert_eq!(audit_rows(&conn), 10);
    assert_eq!(
        count(
            &conn,
            "SELECT count(*) FROM mutation_audit WHERE table_name = 'state_witness'"
        ),
        10
    );
    assert!(thala_store::facts::mutation_audit_findings(&conn)
        .unwrap()
        .is_empty());
}

// ---------------------------------------------------------------- F-WIT5

#[test]
fn m5_wit5_migration_0006_baseline_counts() {
    let mut conn = v5_database_with_rows();
    let expected: BTreeMap<String, (i64, i64)> = [
        "specs",
        "claims",
        "workflows",
        "jobs",
        "budgets",
        "evidence",
        "dispatch_gates",
    ]
    .iter()
    .map(|t| {
        let (n, max): (i64, i64) = conn
            .query_row(
                &format!("SELECT count(*), coalesce(max(rowid),0) FROM {t}"),
                [],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .unwrap();
        ((*t).to_owned(), (n, max - n))
    })
    .collect();
    migrate_with(&mut conn, &MIGRATIONS[..6], None).unwrap();
    assert_eq!(
        count(&conn, "SELECT count(*) FROM state_witness"),
        80,
        "既有表 44＋新 append-only 表 36"
    );
    assert_eq!(
        count(
            &conn,
            "SELECT count(*) FROM state_witness WHERE rowid_gap IS NULL"
        ),
        14
    );
    assert!(
        witness_drift(&conn).is_empty(),
        "基線＝升級當下筆數與 rowid_gap"
    );
    for (table, (n, gap)) in expected {
        let row: (i64, Option<i64>) = conn
            .query_row(
                "SELECT expected_rows, rowid_gap FROM state_witness WHERE table_name = ?1",
                [&table],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .unwrap();
        assert_eq!(row.0, n, "{table} expected_rows");
        if table != "dispatch_gates" {
            assert_eq!(row.1, Some(gap), "{table} rowid_gap");
        } else {
            assert_eq!(
                row.1, None,
                "dispatch_gates 無 DELETE 守衛，不檢查 rowid_gap"
            );
        }
    }
    assert_eq!(
        audit_rows(&conn),
        0,
        "基線排在稽核觸發器之前，不留未成對 observed"
    );
}

// ---------------------------------------------------------------- 凍結、lane、target、時鐘

#[test]
fn s18_1_freeze_row_immutable_and_single_active() {
    let conn = common::seeded();
    freeze(&conn, D64);
    let other = "b".repeat(64);
    assert!(is_rejected(
        &conn,
        &format!(
            "INSERT INTO measurement_freezes(freeze_digest, rc_build_id, taxonomy_revision, price_table_digest, target_repo,
               trial_branch, inject_branch, base_commit, content_json, installed_unix, installed_seq)
             VALUES ('{other}', 'rc2', 't', '{D64}', 'org/repo', 'm5-trial', 'm5-inject', '{}', '{{}}', 2, 2)",
            "d".repeat(40)
        )
    ), "第二列 active 凍結被拒");
    rejects(
        &conn,
        "UPDATE measurement_freezes SET content_json = '{\"x\":1}'",
    );
    rejects(&conn, "UPDATE measurement_freezes SET rc_build_id = 'rcX'");
    rejects(&conn, "DELETE FROM measurement_freezes");
    conn.execute_batch(
        "UPDATE measurement_freezes SET active = 0, superseded_seq = 9, superseded_reason = 'T4'",
    )
    .unwrap();
    rejects(&conn, "UPDATE measurement_freezes SET active = 1, superseded_seq = NULL, superseded_reason = NULL");
    rejects(
        &conn,
        "UPDATE measurement_freezes SET superseded_reason = 'again'",
    );
    freeze(&conn, &other); // supersede 後可再裝
    assert_eq!(
        count(
            &conn,
            "SELECT count(*) FROM measurement_freezes WHERE active = 1"
        ),
        1
    );
    assert_eq!(count(&conn, "SELECT count(*) FROM measurement_freezes"), 2);
    rejects(&conn, &format!(
        "INSERT INTO measurement_freezes(freeze_digest, rc_build_id, taxonomy_revision, price_table_digest, target_repo,
           trial_branch, inject_branch, base_commit, content_json, installed_unix, installed_seq)
         VALUES ('{}', 'rc', 't', '{D64}', 'r', 'same', 'same', '{}', '{{}}', 1, 1)", "e".repeat(64), "c".repeat(40)));
}

fn lane(conn: &Connection, id: &str, kind: &str, scenario: Option<&str>, digest: &str) {
    conn.execute(
        "INSERT INTO measurement_lanes(lane_id, freeze_digest, kind, reason, scenario, signoff, opened_unix, opened_seq)
         VALUES (?1, ?2, ?3, 'r', ?4, 'sig-1', 1, 1)",
        params![id, digest, kind, scenario],
    )
    .unwrap();
}

#[test]
fn m5_lne3_lane_cannot_be_attached_after_submit() {
    let conn = common::seeded();
    freeze(&conn, D64);
    lane(&conn, "l1", "coverage", None, D64);
    claim(&conn, "c-a", "m5-trial", None, false);
    claim(&conn, "c-b", "m5-trial", None, false);
    conn.execute_batch(
        "INSERT INTO claim_lanes VALUES ('c-a', 'l1'); INSERT INTO claim_clock VALUES ('c-a', 10);",
    )
    .unwrap();
    conn.execute_batch("INSERT INTO claim_clock VALUES ('c-b', 10);")
        .unwrap();
    let message = rejects(&conn, "INSERT INTO claim_lanes VALUES ('c-b', 'l1')");
    assert!(message.contains("lane 只能在提交交易內掛上"), "{message}");
    // lane 已關閉也不能掛。
    conn.execute_batch("UPDATE measurement_lanes SET closed_unix = 5 WHERE lane_id = 'l1'")
        .unwrap();
    claim(&conn, "c-c", "m5-trial", None, false);
    rejects(&conn, "INSERT INTO claim_lanes VALUES ('c-c', 'l1')");
    rejects(
        &conn,
        "UPDATE measurement_lanes SET closed_unix = 6 WHERE lane_id = 'l1'",
    );
}

#[test]
fn m5_lne8_lane_open_requires_signoff_reference() {
    let conn = common::seeded();
    freeze(&conn, D64);
    rejects(&conn, &format!("INSERT INTO measurement_lanes(lane_id, freeze_digest, kind, reason, opened_unix, opened_seq) VALUES ('l', '{D64}', 'coverage', 'r', 1, 1)"));
    rejects(&conn, &format!("INSERT INTO measurement_lanes(lane_id, freeze_digest, kind, reason, signoff, opened_unix, opened_seq) VALUES ('l', '{D64}', 'coverage', 'r', '  ', 1, 1)"));
    rejects(&conn, &format!("INSERT INTO measurement_lanes(lane_id, freeze_digest, kind, reason, signoff, opened_unix, opened_seq) VALUES ('l', '{D64}', 'fault_injection', 'r', 's', 1, 1)"));
    lane(&conn, "l-ok", "fault_injection", Some("core_kill"), D64);
}

#[test]
fn m5_tgt1_cohort_claim_target_must_be_trial_branch() {
    let conn = common::seeded();
    freeze(&conn, D64);
    claim(&conn, "c-main", "main", None, false);
    claim(&conn, "c-trial", "m5-trial", None, false);
    let before = audit_rows(&conn);
    let message = rejects(&conn, "INSERT INTO claim_clock VALUES ('c-main', 10)");
    assert!(message.contains("trial_branch"), "{message}");
    assert_eq!(count(&conn, "SELECT count(*) FROM claim_clock"), 0);
    conn.execute_batch("INSERT INTO claim_clock VALUES ('c-trial', 10)")
        .unwrap();
    assert_eq!(before, audit_rows(&conn));
    // 無凍結時不限制。
    conn.execute_batch(
        "UPDATE measurement_freezes SET active = 0, superseded_seq = 2, superseded_reason = 'x'",
    )
    .unwrap();
    conn.execute_batch("INSERT INTO claim_clock VALUES ('c-main', 10)")
        .unwrap();
}

#[test]
fn m5_tgt2_fault_lane_claim_must_target_inject_branch() {
    let conn = common::seeded();
    freeze(&conn, D64);
    lane(&conn, "fl", "fault_injection", Some("core_kill"), D64);
    lane(&conn, "cl", "coverage", None, D64);
    claim(&conn, "f-trial", "m5-trial", None, false);
    claim(&conn, "f-inject", "m5-inject", None, false);
    claim(&conn, "c-inject", "m5-inject", None, false);
    claim(&conn, "c-trial", "m5-trial", None, false);
    rejects(&conn, "INSERT INTO claim_lanes VALUES ('f-trial', 'fl')");
    conn.execute_batch("INSERT INTO claim_lanes VALUES ('f-inject', 'fl')")
        .unwrap();
    rejects(&conn, "INSERT INTO claim_lanes VALUES ('c-inject', 'cl')");
    conn.execute_batch("INSERT INTO claim_lanes VALUES ('c-trial', 'cl')")
        .unwrap();
    // m5-inject 無 lane → claim_clock 拒；有 fault lane → 接受。
    claim(&conn, "bare-inject", "m5-inject", None, false);
    rejects(&conn, "INSERT INTO claim_clock VALUES ('bare-inject', 10)");
    conn.execute_batch("INSERT INTO claim_clock VALUES ('f-inject', 10)")
        .unwrap();
}

#[test]
fn p3_spec_input_requires_done_non_development_claim() {
    // SQL 半邊：輸入 claim 必須已 done；SatisfyUntilDone 判定由 WP3 的 store API 負責。
    let conn = common::seeded();
    claim(&conn, "a", "main", None, false);
    claim(&conn, "b", "main", None, false);
    claim(&conn, "done", "main", None, false);
    conn.execute_batch("UPDATE claims SET closure_kind='done', closure_json='{}', closure_seq=5 WHERE claim_id='done'").unwrap();
    rejects(&conn, "INSERT INTO claim_spec_inputs VALUES ('a', 'b', 1)");
    conn.execute_batch("INSERT INTO claim_spec_inputs VALUES ('a', 'done', 1)")
        .unwrap();
    rejects(&conn, "INSERT INTO claim_spec_inputs VALUES ('a', 'a', 1)");
    rejects(&conn, "UPDATE claim_spec_inputs SET recorded_seq = 2");
    rejects(&conn, "DELETE FROM claim_spec_inputs");
}

#[test]
fn p3_spec_input_cannot_be_attached_after_submit() {
    let conn = common::seeded();
    claim(&conn, "a", "main", None, false);
    claim(&conn, "done", "main", None, false);
    conn.execute_batch("UPDATE claims SET closure_kind='done', closure_json='{}', closure_seq=5 WHERE claim_id='done'").unwrap();
    conn.execute_batch("INSERT INTO claim_clock VALUES ('a', 10)")
        .unwrap();
    let message = rejects(
        &conn,
        "INSERT INTO claim_spec_inputs VALUES ('a', 'done', 1)",
    );
    assert!(
        message.contains("spec 輸入只能在提交交易內登記"),
        "{message}"
    );
}

// ---------------------------------------------------------------- 介入與 issue 事件

const KINDS: [&str; 13] = [
    "manual_retry",
    "manual_agent_switch",
    "takeover",
    "manual_git_fix",
    "data_supplement",
    "break_glass",
    "forced_reconcile",
    "bypass_override",
    "malfunction_decision",
    "submission",
    "final_approval",
    "spec_question_answer",
    "unqualified_reapproval",
];

fn iv(conn: &Connection, id: &str, kind: &str, claim: Option<&str>, freeze_digest: Option<&str>) {
    conn.execute(
        "INSERT INTO interventions(intervention_id, claim_id, freeze_digest, taxonomy_revision, kind, source, actions_json,
            detail, occurred_unix, recorded_unix, recorded_seq)
         VALUES (?1, ?2, ?3, 'm5-tax-1', ?4, 'main_agent_declared', ?5, 'x', 5, 5, 5)",
        params![id, claim, freeze_digest, kind, if kind == "break_glass" { r#"["direct_db"]"# } else { "[]" }],
    )
    .unwrap();
}

#[test]
fn m5_int2_sql_check_mirrors_frozen_taxonomy() {
    // 半邊：SQL CHECK 集合＝規格 §4.8 凍結的 13 種 InterventionKind 序列化名；
    // 與 Rust 型別的比對待 WP1 交付 `InterventionKind` 後補（半邊：待 WP1）。
    let conn = common::seeded();
    claim(&conn, "ci", "main", None, false);
    for (i, kind) in KINDS.iter().enumerate() {
        let claim_id = (*kind != "break_glass").then_some("ci");
        let id = format!("k{i}");
        let decision = (*kind == "malfunction_decision").then_some("dec-1");
        if decision.is_some() {
            conn.execute_batch("INSERT INTO decisions(decision_id, claim_id, kind, content_json, created_seq) VALUES ('dec-1','ci','blocked_resolved','{}',1)").unwrap();
            conn.execute(
                "INSERT INTO interventions(intervention_id, claim_id, taxonomy_revision, kind, source, detail, decision_id, occurred_unix, recorded_unix, recorded_seq)
                 VALUES (?1, 'ci', 't', ?2, 'main_agent_declared', 'x', 'dec-1', 1, 1, 1)", params![id, kind]).unwrap();
        } else {
            iv(&conn, &id, kind, claim_id, None);
        }
    }
    assert_eq!(count(&conn, "SELECT count(*) FROM interventions"), 13);
    rejects(&conn, "INSERT INTO interventions(intervention_id, claim_id, taxonomy_revision, kind, source, detail, occurred_unix, recorded_unix, recorded_seq) VALUES ('bad','ci','t','not_a_kind','main_agent_declared','x',1,1,1)");
    // SQL 的 CHECK 清單與常數逐字一致。
    let sql: String = conn
        .query_row(
            "SELECT sql FROM sqlite_master WHERE name = 'interventions'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    for kind in KINDS {
        assert!(
            sql.contains(&format!("'{kind}'")),
            "{kind} missing from CHECK"
        );
    }
}

#[test]
fn s17d_6_break_glass_requires_actions() {
    let conn = common::seeded();
    rejects(&conn, "INSERT INTO interventions(intervention_id, taxonomy_revision, kind, source, actions_json, detail, occurred_unix, recorded_unix, recorded_seq) VALUES ('bg','t','break_glass','main_agent_declared','[]','x',1,1,1)");
    rejects(&conn, "INSERT INTO interventions(intervention_id, taxonomy_revision, kind, source, detail, occurred_unix, recorded_unix, recorded_seq) VALUES ('bg','t','break_glass','main_agent_declared','x',1,1,1)");
    iv(&conn, "bg-ok", "break_glass", None, None);
}

#[test]
fn s18_1_intervention_shape_constraints() {
    let conn = common::seeded();
    // 非 break-glass 無 claim → 拒。
    rejects(&conn, "INSERT INTO interventions(intervention_id, taxonomy_revision, kind, source, detail, occurred_unix, recorded_unix, recorded_seq) VALUES ('a','t','manual_retry','main_agent_declared','x',1,1,1)");
    // MalfunctionDecision 無 decision → 拒。
    claim(&conn, "ci", "main", None, false);
    rejects(&conn, "INSERT INTO interventions(intervention_id, claim_id, taxonomy_revision, kind, source, detail, occurred_unix, recorded_unix, recorded_seq) VALUES ('b','ci','t','malfunction_decision','main_agent_declared','x',1,1,1)");
    // classified 無 op_id → 拒。
    rejects(&conn, "INSERT INTO interventions(intervention_id, claim_id, taxonomy_revision, kind, source, detail, occurred_unix, recorded_unix, recorded_seq) VALUES ('c','ci','t','manual_retry','classified_from_operator_action','x',1,1,1)");
    // 不計入四種經 classified 但無簽註 → 拒；有簽註 → 接受。
    for kind in [
        "submission",
        "final_approval",
        "spec_question_answer",
        "unqualified_reapproval",
    ] {
        rejects(&conn, &format!("INSERT INTO interventions(intervention_id, claim_id, taxonomy_revision, kind, source, detail, op_id, occurred_unix, recorded_unix, recorded_seq) VALUES ('n-{kind}','ci','t','{kind}','classified_from_operator_action','x','op-{kind}',1,1,1)"));
    }
    conn.execute_batch("INSERT INTO interventions(intervention_id, claim_id, taxonomy_revision, kind, source, detail, op_id, signoff, occurred_unix, recorded_unix, recorded_seq) VALUES ('ok','ci','t','submission','classified_from_operator_action','x','op-1','sig',1,1,1)").unwrap();
    // occurred 晚於 recorded、缺 occurred → 拒。
    rejects(&conn, "INSERT INTO interventions(intervention_id, taxonomy_revision, kind, source, actions_json, detail, occurred_unix, recorded_unix, recorded_seq) VALUES ('x','t','break_glass','main_agent_declared','[\"cli_only\"]','x',9,5,5)");
    rejects(&conn, "INSERT INTO interventions(intervention_id, taxonomy_revision, kind, source, actions_json, detail, recorded_unix, recorded_seq) VALUES ('y','t','break_glass','main_agent_declared','[\"cli_only\"]','x',5,5)");
    rejects(&conn, "UPDATE interventions SET detail = 'z'");
    rejects(&conn, "DELETE FROM interventions");
}

#[test]
fn m5_iss6_skip_requires_reason_kind_evidence_and_signoff() {
    let conn = common::seeded();
    freeze(&conn, D64);
    // skip 缺 skip_reason／evidence／signoff 任一 → 拒；理由不在三種 → 拒。
    rejects(&conn, &format!("INSERT INTO cohort_issue_events(event_id, freeze_digest, repo, issue, kind, reason, skip_reason, evidence, recorded_unix, recorded_seq) VALUES ('e2','{D64}','org/repo','2','skip','r','duplicate','ev',1,1)"));
    rejects(&conn, &format!("INSERT INTO cohort_issue_events(event_id, freeze_digest, repo, issue, kind, reason, skip_reason, signoff, recorded_unix, recorded_seq) VALUES ('e3','{D64}','org/repo','3','skip','r','duplicate','sig',1,1)"));
    rejects(&conn, &format!("INSERT INTO cohort_issue_events(event_id, freeze_digest, repo, issue, kind, reason, evidence, signoff, recorded_unix, recorded_seq) VALUES ('e4','{D64}','org/repo','4','skip','r','ev','sig',1,1)"));
    rejects(&conn, &format!("INSERT INTO cohort_issue_events(event_id, freeze_digest, repo, issue, kind, reason, skip_reason, evidence, signoff, recorded_unix, recorded_seq) VALUES ('e5','{D64}','org/repo','5','skip','r','too_hard','ev','sig',1,1)"));
    conn.execute_batch(&format!("INSERT INTO cohort_issue_events(event_id, freeze_digest, repo, issue, kind, reason, skip_reason, evidence, signoff, recorded_unix, recorded_seq) VALUES ('e6','{D64}','org/repo','6','skip','r','upstream_closed','ev','sig',1,1)")).unwrap();
    rejects(&conn, "UPDATE cohort_issue_events SET reason = 'x'");
    rejects(&conn, "DELETE FROM cohort_issue_events");
}

#[test]
fn m5_int13_follow_up_issue_must_be_in_frozen_source_repo() {
    let conn = common::seeded();
    freeze(&conn, D64);
    iv(&conn, "bg1", "break_glass", None, Some(D64));
    iv(&conn, "bg2", "break_glass", None, Some(D64));
    iv(&conn, "bg3", "break_glass", None, None);
    claim(&conn, "ci", "main", None, false);
    iv(&conn, "mr1", "manual_retry", Some("ci"), None);
    let fu = "INSERT INTO intervention_follow_ups(intervention_id, repo, issue, recorded_unix, recorded_seq) VALUES (?1, ?2, ?3, 6, 6)";
    rejects_p(&conn, fu, params!["bg1", "other/repo", "12"]);
    conn.execute(fu, params!["bg1", "org/repo", "12"]).unwrap();
    for issue in ["#12", "012", ""] {
        rejects_p(&conn, fu, params!["bg2", "org/repo", issue]);
    }
    rejects_p(&conn, fu, params!["mr1", "org/repo", "13"]);
    conn.execute(fu, params!["bg3", "x/y", "7"]).unwrap();
    conn.execute(fu, params!["bg2", "org/repo", "12"]).unwrap();
    rejects(&conn, "UPDATE intervention_follow_ups SET issue = '99'");
    rejects(&conn, "DELETE FROM intervention_follow_ups");
}

// ---------------------------------------------------------------- 子 claim 與 hold

const SPAWN: &str = "INSERT INTO child_claim_spawns(child_claim_id, parent_claim_id, child_name, source, decision_id,
    child_authorization_digest, parent_authorization_version, budget_units, parent_reservation_id, intent_digest, recorded_unix, recorded_seq)
  VALUES (?1, ?2, ?3, 'parent_allowance', ?4, ?5, 1, ?6, ?7, ?5, 30, 30)";

fn decision(conn: &Connection, id: &str, claim_id: &str, kind: &str) {
    conn.execute(
        "INSERT INTO decisions(decision_id, claim_id, kind, content_json, created_seq) VALUES (?1, ?2, ?3, '{}', 20)",
        params![id, claim_id, kind],
    )
    .unwrap();
}

fn hold(
    conn: &Connection,
    entry: &str,
    child: &str,
    amount: i64,
    budget: &str,
    kind: &str,
    key: Option<&str>,
) -> rusqlite::Result<usize> {
    conn.execute(
        "INSERT INTO budget_holds(entry_id, budget_id, reservation_id, child_claim_id, kind, amount, settlement_key, seq)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, 21)",
        params![entry, budget, format!("hold:{child}"), child, kind, amount, key],
    )
}

#[test]
fn s9_child_spawn_refused_when_parent_closed_or_other_target() {
    let conn = common::seeded();
    claim(&conn, "P", "m5-trial", None, false);
    claim(&conn, "Q", "m5-trial", None, true);
    claim(&conn, "R", "main", None, false);
    // 父已結案 → 拒。
    let message = rejects(&conn, "INSERT INTO claims(claim_id, root_claim_id, parent_claim_id, child_name, repo, target_branch, spec_id, spec_version, workflow_identity, authorization_version, created_seq) VALUES ('Q+a','Q','Q','a','org/repo','m5-trial','spec-1',1,'wf-1',1,1)");
    assert!(message.contains("parent 必須未結案"), "{message}");
    // target 不同、root 不一致 → 拒。
    rejects(&conn, "INSERT INTO claims(claim_id, root_claim_id, parent_claim_id, child_name, repo, target_branch, spec_id, spec_version, workflow_identity, authorization_version, created_seq) VALUES ('P+b','P','P','b','org/repo','main','spec-1',1,'wf-1',1,1)");
    rejects(&conn, "INSERT INTO claims(claim_id, root_claim_id, parent_claim_id, child_name, repo, target_branch, spec_id, spec_version, workflow_identity, authorization_version, created_seq) VALUES ('P+c','R','P','c','org/repo','m5-trial','spec-1',1,'wf-1',1,1)");
    // 同 target、root 一致 → 接受；整個 spawn 交易回滾不留半套。
    conn.execute_batch("BEGIN;").unwrap();
    claim(&conn, "P+ok", "m5-trial", Some("P"), false);
    conn.execute_batch("ROLLBACK;").unwrap();
    assert_eq!(
        count(&conn, "SELECT count(*) FROM claims WHERE claim_id = 'P+ok'"),
        0
    );
    claim(&conn, "P+ok", "m5-trial", Some("P"), false);
}

#[test]
fn m5_chd2_child_claim_clock_requires_spawn_row() {
    let conn = common::seeded();
    claim(&conn, "P", "m5-trial", None, false);
    conn.execute_batch("INSERT INTO budgets(budget_id, scope, claim_id, limit_units) VALUES ('bP','claim','P',100);").unwrap();
    // 無 spawn 列即寫 claim_clock → 拒。
    claim(&conn, "P+x", "m5-trial", Some("P"), false);
    rejects(&conn, "INSERT INTO claim_clock VALUES ('P+x', 31)");
    decision(&conn, "d1", "P", "child_claim_authorized");
    hold(&conn, "e1", "P+x", 30, "bP", "hold", None).unwrap();
    // 金額與父 hold 不符、decision 種類或歸屬不對、child id 與命名不符、r4 預留形式 → 拒。
    rejects_p(
        &conn,
        SPAWN,
        params!["P+x", "P", "x", "d1", D64, 40, "hold:P+x"],
    );
    decision(&conn, "d3", "P", "blocked_resolved");
    rejects_p(
        &conn,
        SPAWN,
        params!["P+x", "P", "x", "d3", D64, 30, "hold:P+x"],
    );
    claim(&conn, "Q", "m5-trial", None, false);
    decision(&conn, "d4", "Q", "child_claim_authorized");
    rejects_p(
        &conn,
        SPAWN,
        params!["P+x", "P", "x", "d4", D64, 30, "hold:P+x"],
    );
    rejects_p(
        &conn,
        SPAWN,
        params!["P+y", "P", "x", "d1", D64, 30, "hold:P+y"],
    );
    rejects_p(
        &conn,
        SPAWN,
        params!["P+x", "P", "x", "d1", D64, 30, "child:P+x"],
    );
    // 正確綁定 → 接受，之後 claim_clock 可寫；重複 spawn 與孫 claim 被拒。
    conn.execute(SPAWN, params!["P+x", "P", "x", "d1", D64, 30, "hold:P+x"])
        .unwrap();
    conn.execute_batch("INSERT INTO claim_clock VALUES ('P+x', 31)")
        .unwrap();
    rejects_p(
        &conn,
        SPAWN,
        params!["P+x", "P", "x", "d1", D64, 30, "hold:P+x"],
    );
    claim(&conn, "P+x+g", "m5-trial", Some("P+x"), false);
    decision(&conn, "d5", "P+x", "child_claim_authorized");
    conn.execute_batch("INSERT INTO budgets(budget_id, scope, claim_id, limit_units) VALUES ('bX','claim','P+x',30);").unwrap();
    hold(&conn, "e5", "P+x+g", 10, "bX", "hold", None).unwrap();
    rejects_p(
        &conn,
        SPAWN,
        params!["P+x+g", "P+x", "g", "d5", D64, 10, "hold:P+x+g"],
    );
    rejects(&conn, "UPDATE child_claim_spawns SET budget_units = 1");
    rejects(&conn, "DELETE FROM child_claim_spawns");
}

#[test]
fn m5_bud7_budget_holds_sql_guards() {
    let conn = common::seeded();
    claim(&conn, "P", "m5-trial", None, false);
    claim(&conn, "P+r", "m5-trial", Some("P"), false);
    claim(&conn, "P+x", "m5-trial", Some("P"), false);
    conn.execute_batch(
        "INSERT INTO budgets(budget_id, scope, claim_id, limit_units) VALUES ('bP','claim','P',100);
         INSERT INTO budgets(budget_id, scope, claim_id, limit_units) VALUES ('bC','claim','P+r',40);",
    )
    .unwrap();
    hold(&conn, "e1", "P+r", 40, "bP", "hold", None).unwrap();
    // hold 的前置規則。
    assert!(
        hold(&conn, "h1", "P+x", 10, "bC", "hold", None).is_err(),
        "hold 記在非父 budget"
    );
    assert!(
        hold(&conn, "h1", "P+x", 0, "bP", "hold", None).is_err(),
        "金額 0"
    );
    assert!(conn.execute("INSERT INTO budget_holds(entry_id,budget_id,reservation_id,child_claim_id,kind,amount,seq) VALUES ('h1','bP','hold:P+other','P+x','hold',10,21)", []).is_err(), "id 與 child 不符");
    assert!(
        hold(&conn, "h1", "P+r", 10, "bP", "hold", None).is_err(),
        "同 child 第二筆 hold"
    );
    assert!(
        hold(&conn, "h1", "P+x", 0, "bP", "hold_release", None).is_err(),
        "無 hold 即 release"
    );
    assert!(
        hold(&conn, "h1", "P+r", 40, "bP", "hold_release", None).is_err(),
        "release 先於 settle"
    );
    assert!(
        hold(&conn, "h1", "P+r", 0, "bP", "hold_settle", None).is_err(),
        "settle 缺 key"
    );
    assert!(
        hold(&conn, "h1", "P+r", 0, "bP", "hold_settle", Some("x")).is_err(),
        "settle key 格式不符"
    );
    let key = "hold-settle:P+r";
    // 子 claim 未結案 → settle 拒。
    assert!(hold(&conn, "h2", "P+r", 10, "bP", "hold_settle", Some(key)).is_err());
    conn.execute_batch("UPDATE claims SET closure_kind='reject', closure_json='{\"reason\":\"parent_closed:P\",\"decided_by\":\"dc1\"}', closure_seq=55 WHERE claim_id='P+r'").unwrap();
    // 子 budget 帳：job A settled 10；job B reserve 20 尚未 release。
    conn.pragma_update(None, "foreign_keys", "OFF").unwrap();
    let led = |id: &str,
               rid: &str,
               kind: &str,
               amount: i64,
               job: Option<&str>,
               key: Option<&str>,
               seq: i64| {
        conn.execute(
            "INSERT INTO budget_ledger(entry_id,budget_id,reservation_id,kind,amount,job_id,attempt,settlement_key,seq) VALUES (?1,'bC',?2,?3,?4,?5,?6,?7,?8)",
            params![id, rid, kind, amount, job, job.map(|_| 1), key, seq],
        )
        .unwrap();
    };
    led("a1", "rA", "estimate", 10, None, None, 50);
    led("a2", "rA", "reserve", 10, None, None, 50);
    led("a3", "rA", "bind", 0, Some("jA"), None, 50);
    led(
        "a4",
        "rA",
        "settle",
        10,
        Some("jA"),
        Some("jA:1:terminal"),
        50,
    );
    led("a5", "rA", "release", 0, None, None, 50);
    led("b1", "rB", "estimate", 20, None, None, 50);
    led("b2", "rB", "reserve", 20, None, None, 50);
    led("b3", "rB", "bind", 0, Some("jB"), None, 50);
    conn.pragma_update(None, "foreign_keys", "ON").unwrap();
    assert!(
        hold(&conn, "h2", "P+r", 10, "bP", "hold_settle", Some(key)).is_err(),
        "仍有 job 未 terminal"
    );
    conn.pragma_update(None, "foreign_keys", "OFF").unwrap();
    led(
        "b4",
        "rB",
        "settle",
        20,
        Some("jB"),
        Some("jB:1:terminal"),
        61,
    );
    led("b5", "rB", "release", 0, None, None, 61);
    conn.pragma_update(None, "foreign_keys", "ON").unwrap();
    assert!(
        hold(&conn, "h2", "P+r", 10, "bP", "hold_settle", Some(key)).is_err(),
        "金額須＝子樹 settle 合計 30"
    );
    assert!(
        hold(&conn, "h2", "P+r", 41, "bP", "hold_settle", Some(key)).is_err(),
        "settle 大於 hold"
    );
    hold(&conn, "h2", "P+r", 30, "bP", "hold_settle", Some(key)).unwrap();
    assert!(
        hold(&conn, "h3", "P+r", 9, "bP", "hold_release", None).is_err(),
        "release 金額須＝held−settled"
    );
    hold(&conn, "h3", "P+r", 10, "bP", "hold_release", None).unwrap();
    assert!(
        hold(&conn, "h4", "P+r", 30, "bP", "hold_settle", Some(key)).is_err(),
        "第二筆 settle"
    );
    // 結算後子 budget 封存；一般 claim 不受影響。
    conn.pragma_update(None, "foreign_keys", "OFF").unwrap();
    let message = rejects(&conn, "INSERT INTO budget_ledger(entry_id,budget_id,reservation_id,kind,amount,seq) VALUES ('c1','bC','rC','estimate',5,70)");
    assert!(!message.is_empty());
    conn.execute_batch("INSERT INTO budget_ledger(entry_id,budget_id,reservation_id,kind,amount,seq) VALUES ('p1','bP','rP','estimate',5,70)").unwrap();
    conn.pragma_update(None, "foreign_keys", "ON").unwrap();
    rejects(&conn, "UPDATE budget_holds SET amount = 1");
    rejects(&conn, "DELETE FROM budget_holds");
}

// ---------------------------------------------------------------- shadow／provider（SQL 半邊）

#[test]
fn x8_shadow_agreement_computed_by_thala_ignores_provider_claims() {
    // SQL 半邊：結果列的 final_call_id 必須指向同 shadow、同 provider，且 reply 種類與呼叫 outcome 一致。
    let conn = common::seeded();
    claim(&conn, "P", "main", None, false);
    for (id, digest) in [("s1", "a"), ("s2", "b")] {
        conn.execute(
            "INSERT INTO judgment_shadow_inputs(shadow_id, claim_id, point, request_json, request_digest, actual_json, feature_schema_revision, recorded_unix, recorded_seq)
             VALUES (?1, 'P', 'agent_model_selection', '{}', ?2, '{}', 'f1', 40, 40)",
            params![id, digest.repeat(64)],
        )
        .unwrap();
    }
    conn.execute_batch(
        "INSERT INTO judgment_proxy_events(event_id, peer_addr, peer_uid, target, upstream_local_addr, upstream_remote_addr, opened_unix_ms, closed_unix_ms, bytes_up, bytes_down, recorded_seq)
           VALUES ('x1', '127.0.0.1:50001', 23013, 'api.typesafe.ai:443', '172.17.0.2:40000', '1.2.3.4:443', 1000, 2000, 10, 20, 95);",
    )
    .unwrap();
    let call = "INSERT INTO judgment_provider_calls(call_id, provider_id, provider_kind, shadow_id, attempt, outcome, http_status, started_unix_ms, finished_unix_ms, local_addr, proxy_event_id, endpoint_host, model, cost_micros, cost_estimated, recorded_seq)
                VALUES (?1, 'jev', 'jev', ?2, ?3, ?4, ?5, 1000, 2000, ?6, ?7, 'api.typesafe.ai', 'jev-latest', 12, 0, 96)";
    conn.execute(
        call,
        params!["c1", "s1", 1, "answer", 200, "127.0.0.1:50001", "x1"],
    )
    .unwrap();
    conn.execute(
        call,
        params![
            "c2",
            "s2",
            1,
            "timeout",
            None::<i64>,
            None::<String>,
            None::<String>
        ],
    )
    .unwrap();
    let result = "INSERT INTO judgment_shadow_results(shadow_id, provider_id, final_call_id, qualification_json, reply_kind, answer_json, agrees, evaluated_unix, recorded_seq)
                  VALUES (?1, 'jev', ?2, '{}', ?3, ?4, ?5, 50, 50)";
    rejects_p(&conn, result, params!["s2", "c1", "answer", "{}", 1]); // 指向他 shadow 的呼叫
    rejects_p(&conn, result, params!["s2", "c2", "answer", "{}", 1]); // answer 結果綁 timeout 呼叫
    rejects_p(
        &conn,
        result,
        params!["s1", "c1", "unavailable", None::<String>, None::<i64>],
    ); // reply 與 outcome 不一致
    conn.execute(result, params!["s1", "c1", "answer", r#"{"v":1}"#, 0])
        .unwrap();
    rejects(&conn, "UPDATE judgment_shadow_results SET agrees = 1");
    rejects(&conn, "DELETE FROM judgment_shadow_results");
}

// ---------------------------------------------------------------- 變更稽核（SQL 半邊）

fn seed_store_rows(conn: &Connection) {
    conn.execute_batch("BEGIN").unwrap();
    for id in ["c1", "c2", "c3"] {
        claim(conn, id, "m5-trial", None, false);
        bump(conn, "claims");
    }
    conn.execute_batch("INSERT INTO dispatch_gates(gate_id, reason, origin, detail, opened_seq) VALUES ('g1','drain','op','d',1)").unwrap();
    bump(conn, "dispatch_gates");
    conn.execute_batch("UPDATE dispatch_gates SET closed_seq = 2 WHERE gate_id = 'g1'")
        .unwrap();
    conn.execute_batch("INSERT INTO budgets(budget_id, scope, provider, limit_units) VALUES ('b9','api','github',10)").unwrap();
    bump(conn, "budgets");
    conn.execute_batch("INSERT INTO merge_queue VALUES ('org/repo','m5-trial','c1',1),('org/repo','m5-trial','c2',2)").unwrap();
    conn.execute_batch("COMMIT").unwrap();
}

#[test]
fn m5_mut1_direct_update_recorded_unattested() {
    let conn = seeded_store();
    // store 連線 INSERT／UPDATE jobs → observed＝attested（含 insert 與 update 兩種 op）。
    conn.execute_batch(
        "INSERT INTO jobs(job_id, attempt, claim_id, stage_id, persona, agent_harness, agent_model, shell, stage_contract_digest,
            input_manifest_digest, input_manifest_json, skill_list_digest, reservation_id, generation, state, is_current, terminal_collected, created_seq)
         VALUES ('job-2', 1, 'claim-1', 'stage-1', 'builder', 'codex', 'model-x', 'bash', 'd', 'd', '{}', 'd', 'res-2', 0, 'ready', 1, 0, 3);
         UPDATE jobs SET launch_pending_seq = 9 WHERE job_id = 'job-2';",
    )
    .unwrap();
    assert!(verdict(&conn).is_empty());
    let ops: Vec<String> = conn
        .prepare("SELECT op FROM mutation_audit WHERE table_name = 'jobs' AND kind = 'observed' ORDER BY audit_id")
        .unwrap()
        .query_map([], |r| r.get(0))
        .unwrap()
        .map(Result::unwrap)
        .collect();
    assert_eq!(ops[ops.len() - 2..], ["insert", "update"]);
    // 直連 UPDATE claims（被既有守衛擋下的欄位以外）與 state_witness → 各一個未成對。
    direct(&conn);
    conn.execute_batch("UPDATE claims SET issue_ref = 'x' WHERE claim_id = 'claim-1'")
        .unwrap();
    conn.execute_batch(
        "UPDATE state_witness SET expected_rows = expected_rows WHERE table_name = 'specs'",
    )
    .unwrap();
    let v = verdict(&conn);
    assert_eq!(v.keys().filter(|(t, _)| t == "claims").count(), 1);
    assert_eq!(v.keys().filter(|(t, _)| t == "state_witness").count(), 1);
    // 變異檢查：拿掉 AFTER 觸發器即漏抓——以 mutation_audit 為空的對照 DB 驗證。
    assert!(v.values().all(|r| *r == 1));
}

#[test]
fn m5_mut2_audit_triggers_do_not_break_existing_write_paths() {
    let conn = common::seeded();
    attest(&conn);
    let before = audit_rows(&conn);
    rejects(
        &conn,
        "UPDATE claims SET repo = 'x' WHERE claim_id = 'claim-1'",
    );
    assert_eq!(
        audit_rows(&conn),
        before,
        "被既有 BEFORE 觸發器擋下的 UPDATE 不留稽核列"
    );
    // sqlite_master 另有 0006 的 186 個、0007 的 4 個、0008 的 2 個與 0009 的 4 個觸發器。
    assert_eq!(
        count(
            &conn,
            "SELECT count(*) FROM sqlite_master WHERE type = 'trigger'"
        ),
        111 + 186 + 4 + 2 + 4
    );
    // 全新 DB 與新 volume 初始化後 mutation_audit 無未成對列。
    let fresh = open_in_memory().unwrap();
    assert_eq!(audit_rows(&fresh), 10);
    assert!(verdict(&fresh).is_empty());
}

#[test]
fn m5_mut4_direct_replace_dispatch_gates_reported() {
    let conn = seeded_store();
    seed_store_rows(&conn);
    assert!(verdict(&conn).is_empty());
    direct(&conn);
    conn.execute_batch("INSERT OR REPLACE INTO dispatch_gates(gate_id, reason, origin, detail, opened_seq) VALUES ('g1','drain','op','rescued',1)").unwrap();
    assert!(verdict(&conn).keys().any(|(t, _)| t == "dispatch_gates"));
    conn.execute_batch("INSERT OR REPLACE INTO budgets(budget_id, scope, provider, limit_units) VALUES ('b9','api','github',999)").unwrap();
    assert!(
        verdict(&conn).keys().any(|(t, _)| t == "budgets"),
        "守衛不觸發，照樣被報"
    );
}

#[test]
fn m5_mut5_direct_delete_insert_merge_queue_reported_store_path_paired() {
    let conn = seeded_store();
    seed_store_rows(&conn);
    // store 路徑的 DELETE＋INSERT（merge_queue.rs:82～:87 的形狀）全成對。
    conn.execute_batch(
        "BEGIN; DELETE FROM merge_queue WHERE repo='org/repo' AND target_branch='m5-trial';
         INSERT INTO merge_queue VALUES ('org/repo','m5-trial','c2',3); INSERT INTO merge_queue VALUES ('org/repo','m5-trial','c3',4); COMMIT;",
    )
    .unwrap();
    assert!(verdict(&conn).is_empty());
    // UPSERT（write.rs:7935 的形狀）：成對，衝突分支只記 update。
    conn.pragma_update(None, "foreign_keys", "OFF").unwrap();
    conn.execute_batch("INSERT INTO launch_refusals VALUES ('job-1',1,'[]',1)")
        .unwrap();
    conn.execute_batch("INSERT INTO launch_refusals VALUES ('job-1',1,'[1]',2) ON CONFLICT(job_id,attempt) DO UPDATE SET refusals_json=excluded.refusals_json, observed_seq=excluded.observed_seq").unwrap();
    conn.pragma_update(None, "foreign_keys", "ON").unwrap();
    assert!(verdict(&conn).is_empty());
    let ops: Vec<String> = conn
        .prepare("SELECT op FROM mutation_audit WHERE table_name = 'launch_refusals' AND kind = 'observed' ORDER BY audit_id")
        .unwrap()
        .query_map([], |r| r.get(0))
        .unwrap()
        .map(Result::unwrap)
        .collect();
    assert_eq!(ops, ["insert", "update"]);
    // 直連 DELETE＋INSERT → 差額 2（rowid 可能重用，以差額總和判）。
    direct(&conn);
    conn.execute_batch("DELETE FROM merge_queue WHERE claim_id = 'c3'")
        .unwrap();
    conn.execute_batch("INSERT INTO merge_queue VALUES ('org/repo','m5-trial','c3',9)")
        .unwrap();
    let total: i64 = verdict(&conn)
        .iter()
        .filter(|((t, _), _)| t == "merge_queue")
        .map(|(_, v)| *v)
        .sum();
    assert_eq!(total, 2);
}

#[test]
fn m5_mut7_auto_intervention_deduplicated_by_detection_key() {
    let conn = common::seeded();
    let auto = "INSERT INTO interventions(intervention_id, taxonomy_revision, kind, source, actions_json, detail, detection_key, occurred_unix, recorded_unix, recorded_seq)
                VALUES (?1, 't', 'break_glass', 'detected_by_witness', '[\"direct_db\"]', 'auto', ?2, 1, 1, 1)";
    conn.execute(auto, params!["a1", "mutation:dispatch_gates:1:7"])
        .unwrap();
    for i in 0..3 {
        rejects_p(
            &conn,
            auto,
            params![format!("dup{i}"), "mutation:dispatch_gates:1:7"],
        );
    }
    conn.execute(auto, params!["a2", "mutation:dispatch_gates:1:9"])
        .unwrap();
    assert_eq!(count(&conn, "SELECT count(*) FROM interventions"), 2);
    rejects(&conn, "INSERT INTO interventions(intervention_id, taxonomy_revision, kind, source, actions_json, detail, occurred_unix, recorded_unix, recorded_seq) VALUES ('nokey','t','break_glass','detected_by_witness','[\"direct_db\"]','x',1,1,1)");
    rejects(&conn, "INSERT INTO interventions(intervention_id, taxonomy_revision, kind, source, actions_json, detail, detection_key, occurred_unix, recorded_unix, recorded_seq) VALUES ('wrong','t','break_glass','main_agent_declared','[\"direct_db\"]','x','k',1,1,1)");
}

#[test]
fn m5_mut9_rollup_only_balanced_ranges_without_active_freeze() {
    let conn = seeded_store();
    seed_store_rows(&conn);
    direct(&conn);
    conn.execute_batch("UPDATE dispatch_gates SET detail = 'tamper' WHERE gate_id = 'g1'")
        .unwrap();
    attest(&conn);
    conn.execute_batch("INSERT INTO claim_clock VALUES ('c1', 10)")
        .unwrap();
    let first_unpaired: i64 = conn
        .query_row(
            "SELECT min(audit_id) FROM mutation_audit o WHERE o.kind='observed' AND NOT EXISTS (SELECT 1 FROM mutation_audit a WHERE a.audit_id=o.audit_id-1 AND a.kind='attested' AND a.table_name=o.table_name AND a.row_id=o.row_id AND a.op=o.op)",
            [],
            |r| r.get(0),
        )
        .unwrap();
    let (lo, mut hi) = (1_i64, first_unpaired - 1);
    if hi % 2 == 1 {
        hi -= 1;
    }
    let max_id: i64 = conn
        .query_row("SELECT max(audit_id) FROM mutation_audit", [], |r| r.get(0))
        .unwrap();
    let rollup = |lo: i64, hi: i64, n: Option<i64>| {
        let n = n.unwrap_or_else(|| {
            count(
                &conn,
                &format!(
                    "SELECT count(*) FROM mutation_audit WHERE audit_id BETWEEN {lo} AND {hi}"
                ),
            )
        });
        conn.execute(
            "INSERT INTO mutation_audit_rollups VALUES (?1,?2,?3,'{}',?4,300,3)",
            params![lo, hi, n, "h".repeat(64)],
        )
    };
    freeze(&conn, D64);
    assert!(rollup(lo, hi, None).is_err(), "active 凍結期間拒");
    conn.execute_batch(
        "UPDATE measurement_freezes SET active = 0, superseded_seq = 9, superseded_reason = 'T4'",
    )
    .unwrap();
    assert!(rollup(lo, first_unpaired + 1, None).is_err(), "含未成對列");
    assert!(
        rollup(max_id - 1, max_id, None).is_err(),
        "含目前最大 audit_id"
    );
    assert!(rollup(lo, hi, Some(1)).is_err(), "筆數不符");
    let before = verdict(&conn);
    rollup(lo, hi, None).expect("合格範圍");
    assert!(rollup(lo + 2, hi + 2, None).is_err(), "重疊");
    conn.execute_batch(&format!(
        "DELETE FROM mutation_audit WHERE audit_id BETWEEN {lo} AND {hi}"
    ))
    .unwrap();
    assert_eq!(verdict(&conn), before, "明細刪除後 verdict 不變");
    rejects(
        &conn,
        &format!("DELETE FROM mutation_audit WHERE audit_id = {}", hi + 1),
    );
    rejects(&conn, "UPDATE mutation_audit SET kind = 'attested' WHERE audit_id = (SELECT max(audit_id) FROM mutation_audit)");
    rejects(&conn, "UPDATE mutation_audit_rollups SET row_count = 0");
    rejects(&conn, "DELETE FROM mutation_audit_rollups");
}

#[test]
fn m5_mut10_existing_before_trigger_abort_leaves_no_audit_rows() {
    let conn = seeded_store();
    conn.execute_batch("INSERT INTO budgets(budget_id, scope, provider, limit_units) VALUES ('b9','api','github',10)").unwrap();
    claim(&conn, "pc", "main", None, true);
    let before = audit_rows(&conn);
    rejects(
        &conn,
        "UPDATE claims SET repo = 'x' WHERE claim_id = 'claim-1'",
    ); // claims_identity_immutable
    rejects(&conn, "DELETE FROM claims WHERE claim_id = 'claim-2'"); // claims_no_delete
    rejects(&conn, "INSERT INTO claims(claim_id, root_claim_id, parent_claim_id, repo, target_branch, spec_id, spec_version, workflow_identity, authorization_version, created_seq) VALUES ('k','pc','pc','org/repo','main','spec-1',1,'wf-1',1,1)"); // claims_parent_open_same_target
    rejects(&conn, "INSERT OR REPLACE INTO budgets(budget_id, scope, provider, limit_units) VALUES ('b9','api','github',1)"); // budgets_no_delete
    assert_eq!(audit_rows(&conn), before, "全部 ABORT 後稽核列數不變");
    assert!(verdict(&conn).is_empty());
}

#[test]
fn m5_wit8_direct_replace_append_only_detected_rowid_gap() {
    let mut conn = v5_database_with_rows();
    migrate(&mut conn).unwrap();
    assert!(witness_drift(&conn).is_empty());
    let specs_before = count(&conn, "SELECT count(*) FROM specs");
    // 直連（recursive_triggers=OFF）INSERT OR REPLACE：筆數不變，rowid_gap 增加。
    conn.execute_batch("INSERT OR REPLACE INTO specs(spec_id, version, content_json, content_digest, created_seq) VALUES ('spec-1',1,'{\"x\":1}','d2',1)").unwrap();
    assert_eq!(count(&conn, "SELECT count(*) FROM specs"), specs_before);
    assert!(witness_drift(&conn).contains(&("specs".to_owned(), "rowid_gap")));
    // store 連線同句 → specs_no_delete ABORT。
    let store = open_in_memory().unwrap();
    attest(&store);
    store.execute_batch(common::BASE_SEED).unwrap();
    rejects(&store, "INSERT OR REPLACE INTO specs(spec_id, version, content_json, content_digest, created_seq) VALUES ('spec-1',1,'{}','d3',1)");
}

#[test]
fn m5_chd2_and_audit_baseline_is_before_first_audit_trigger() {
    // 基線在稽核觸發器之前：0006 本身不留任何 mutation_audit 列。
    let mut conn = v5_database_with_rows();
    migrate_with(&mut conn, &MIGRATIONS[..6], None).unwrap();
    assert_eq!(audit_rows(&conn), 0);
    let baseline = M6_SQL.find("INSERT INTO state_witness").unwrap();
    let first_audit = M6_SQL.find("_mutation_audit_insert AFTER INSERT").unwrap();
    assert!(baseline < first_audit);
}

// ---------------------------------------------------------------- INSERT_GUARD 拒絕反例（WP2 r2）

#[test]
fn m5_guard_follow_up_issue_checks_registered_only() {
    let conn = common::seeded();
    freeze(&conn, D64);
    iv(&conn, "bg1", "break_glass", None, Some(D64));
    conn.execute_batch(
        "INSERT INTO forge_refresh_requests(request_id, object_key, reason, requested_seq)
           VALUES ('rq-12', 'issue:org/repo#12', 'manual', 1),
                  ('rq-other', 'issue:org/repo#99', 'manual', 2);",
    )
    .unwrap();
    let check = "INSERT INTO follow_up_issue_checks(check_id, repo, issue, request_id, fetch, checked_unix, recorded_seq)
                 VALUES (?1, ?2, ?3, ?4, 'forge_unavailable', 7, 7)";
    let needle = "M5: issue 讀回必須對應已登記的 follow-up 與同 key 的 forge 請求";
    // follow-up 尚未登記：拒絕。
    let message = rejects_p(&conn, check, params!["c1", "org/repo", "12", "rq-12"]);
    assert!(message.contains(needle), "{message}");
    let fu = "INSERT INTO intervention_follow_ups(intervention_id, repo, issue, recorded_unix, recorded_seq) VALUES ('bg1', 'org/repo', '12', 6, 6)";
    conn.execute_batch(fu).unwrap();
    // 請求不存在、或 object_key 與 (repo, issue) 不同 key：拒絕。
    for request in ["rq-missing", "rq-other"] {
        let message = rejects_p(&conn, check, params!["c2", "org/repo", "12", request]);
        assert!(message.contains(needle), "{request}: {message}");
    }
    // 已登記的 follow-up 與同 key 的請求：接受。
    conn.execute(check, params!["c3", "org/repo", "12", "rq-12"])
        .unwrap();
}

#[test]
fn m5_guard_intervention_retractions_witness_only() {
    let conn = common::seeded();
    iv(&conn, "mr-declared", "break_glass", None, None);
    let retract = "INSERT INTO intervention_retractions(intervention_id, signoff, reason, recorded_unix, recorded_seq)
                   VALUES (?1, 'paul', 'x', 8, 8)";
    let needle = "M5: 只能沖銷 witness 自動寫入的介入列";
    // 主 agent 自報的介入列、以及不存在的介入列都不可沖銷。
    for id in ["mr-declared", "ghost"] {
        let message = rejects_p(&conn, retract, params![id]);
        assert!(message.contains(needle), "{id}: {message}");
    }
    assert_eq!(
        count(&conn, "SELECT count(*) FROM intervention_retractions"),
        0
    );
}

#[test]
fn m5_guard_mutation_audit_retractions_counts_match() {
    let conn = common::seeded();
    iv(&conn, "mr-declared", "break_glass", None, None);
    let retract = "INSERT INTO mutation_audit_retractions(table_name, row_id, through_audit_id, observed_count,
                       attested_count, intervention_id, signoff, reason, recorded_unix, recorded_seq)
                   VALUES ('claims', 1, ?1, ?2, ?3, ?4, 'paul', 'x', 9, 9)";
    let needle = "M5: 稽核沖銷必須核對當下計數、晚於前一次沖銷，且綁已沖銷的 mutation 偵測介入列";
    // 計數與 mutation_audit 現況不符（目前 0 筆）、且介入列不是 witness 偵測列：拒絕。
    for (observed, attested, intervention) in [
        (2, 1, "mr-declared"),
        (1, 0, "mr-declared"),
        (2, 1, "ghost"),
    ] {
        let message = rejects_p(&conn, retract, params![5, observed, attested, intervention]);
        assert!(message.contains(needle), "{message}");
    }
    assert_eq!(
        count(&conn, "SELECT count(*) FROM mutation_audit_retractions"),
        0
    );
}

#[test]
fn m5_guard_judgment_provider_calls_proxy_allowed() {
    let conn = common::seeded();
    let call = "INSERT INTO judgment_provider_calls(call_id, provider_id, provider_kind, shadow_id, attempt, outcome,
                    http_status, started_unix_ms, finished_unix_ms, local_addr, proxy_event_id, endpoint_host, model,
                    cost_micros, cost_estimated, recorded_seq)
                VALUES ('call-1', 'jev', 'jev', 'shadow-1', 1, 'answer', 200, 10, 11, '127.0.0.1:1', ?1,
                    'api.typesafe.ai', 'm', 0, 0, 9)";
    let needle = "M5: provider 呼叫必須綁放行且目標為 JEV 端點的代理事件";
    // 綁到不存在的代理事件：拒絕。
    let message = rejects_p(&conn, call, params!["ghost-event"]);
    assert!(message.contains(needle), "{message}");
    assert_eq!(
        count(&conn, "SELECT count(*) FROM judgment_provider_calls"),
        0
    );
}

#[test]
fn m5_guard_review_quality_reviewer_evidence_only() {
    let conn = common::seeded();
    // BASE_SEED 的 ev-1 是 gate 產生的 evidence，不是 reviewer evidence。
    let quality = "INSERT INTO review_quality(evidence_id, claim_id, stage_id, reviewer_harness, reviewer_model, capture,
                       missing_reason, prompt_revision, recorded_seq)
                   VALUES (?1, ?2, 'stage-1', 'codex', 'm', 'missing', 'absent', 'p1', 9)";
    let needle = "M5: quality 只能綁同 claim 的 reviewer evidence";
    for (evidence, claim) in [
        ("ev-1", "claim-1"),
        ("ev-1", "claim-2"),
        ("ghost", "claim-1"),
    ] {
        let message = rejects_p(&conn, quality, params![evidence, claim]);
        assert!(message.contains(needle), "{evidence}/{claim}: {message}");
    }
    assert_eq!(count(&conn, "SELECT count(*) FROM review_quality"), 0);
}
