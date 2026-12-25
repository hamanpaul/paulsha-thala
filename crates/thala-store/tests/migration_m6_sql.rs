use rusqlite::{params, Connection};
use thala_domain::intervention::{WitnessMismatchKind, WitnessVerdict};
use thala_store::{connection, facts, write::witness_bump};

const SQL: &str = include_str!("../migrations/0007_m6.sql");
const D1: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
const D2: &str = "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";
const D3: &str = "cccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccc";

fn policy(conn: &Connection, revision: &str, digest: &str, seq: i64) {
    conn.execute(
        "INSERT INTO scheduling_policy_versions VALUES (?1, ?2, 1, '{}', 0, ?3)",
        params![revision, digest, seq],
    )
    .unwrap();
}

fn rejected(conn: &Connection, sql: &str, message: &str) {
    let error = conn.execute_batch(sql).unwrap_err().to_string();
    assert!(error.contains(message), "{sql}: {error}");
}

#[test]
fn sql_constraints_and_immutable_rows() {
    let conn = connection::open_in_memory().unwrap();
    policy(&conn, "r1", D1, 1);
    conn.execute("INSERT INTO scheduling_events(kind,input_digest,reason,detail_json,recorded_unix,recorded_seq) VALUES ('rejected',?1,'reason','{}',0,1)", [D1]).unwrap();
    for (sql, message) in [
        ("UPDATE scheduling_policy_versions SET revision='r2'", "M6: 策略版本不可更新"),
        ("DELETE FROM scheduling_policy_versions", "M6: 策略版本不可刪除"),
        ("UPDATE scheduling_events SET reason='other'", "M6: 調度事件不可更新"),
        ("DELETE FROM scheduling_events", "M6: 調度事件不可刪除"),
        ("INSERT INTO scheduling_policy_versions SELECT revision, 'bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb', 1, '{}', 0, 2 FROM scheduling_policy_versions", "UNIQUE constraint failed"),
        ("INSERT INTO scheduling_policy_versions SELECT 'r2', policy_digest, 1, '{}', 0, 2 FROM scheduling_policy_versions", "UNIQUE constraint failed"),
        ("INSERT INTO scheduling_events SELECT kind,input_digest,reason,claim_id,job_id,attempt,successor_job_id,successor_attempt,policy_digest,profile,authorization_version,detail_json,recorded_unix,2 FROM scheduling_events", "UNIQUE constraint failed"),
        ("INSERT INTO scheduling_events(kind,input_digest,reason,detail_json,recorded_unix,recorded_seq) VALUES ('policy_activated', printf('%064d',1),'r','{}',0,2)", "CHECK constraint failed"),
        ("INSERT INTO scheduling_events(kind,input_digest,reason,detail_json,recorded_unix,recorded_seq) VALUES ('rejected', printf('%064d',1),'r','[]',0,2)", "CHECK constraint failed"),
        ("INSERT INTO scheduling_events(kind,input_digest,reason,profile,detail_json,recorded_unix,recorded_seq) VALUES ('rejected', printf('%064d',1),'r','invalid','{}',0,2)", "CHECK constraint failed"),
        ("INSERT INTO scheduling_events(kind,input_digest,reason,claim_id,detail_json,recorded_unix,recorded_seq) VALUES ('rejected', printf('%064d',1),'r','missing','{}',0,2)", "FOREIGN KEY constraint failed"),
        ("INSERT INTO scheduling_events(kind,input_digest,reason,job_id,attempt,detail_json,recorded_unix,recorded_seq) VALUES ('rejected', printf('%064d',1),'r','missing',1,'{}',0,2)", "FOREIGN KEY constraint failed"),
        ("INSERT INTO scheduling_events(kind,input_digest,reason,policy_digest,detail_json,recorded_unix,recorded_seq) VALUES ('rejected', printf('%064d',1),'r',printf('%064d',2),'{}',0,2)", "FOREIGN KEY constraint failed"),
    ] { rejected(&conn, sql, message); }
}

#[test]
fn witness_detects_direct_replace_and_insert() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("state.db");
    let store = connection::open_path(&path).unwrap();
    policy(&store, "r1", D1, 1);
    policy(&store, "r2", D2, 2);
    witness_bump(&store, "scheduling_policy_versions", 2).unwrap();
    assert!(facts::witness_check(&store).unwrap().is_empty());
    rejected(
        &store,
        &format!(
            "INSERT OR REPLACE INTO scheduling_policy_versions VALUES ('r1','{D3}',1,'{{}}',0,3)"
        ),
        "M6: 策略版本不可刪除",
    );
    let raw = Connection::open(&path).unwrap();
    raw.pragma_update(None, "recursive_triggers", false)
        .unwrap();
    raw.execute(
        "INSERT OR REPLACE INTO scheduling_policy_versions VALUES ('r1',?1,1,'{}',0,3)",
        [D3],
    )
    .unwrap();
    let count: i64 = raw
        .query_row("SELECT count(*) FROM scheduling_policy_versions", [], |r| {
            r.get(0)
        })
        .unwrap();
    assert_eq!(count, 2);
    assert!(facts::witness_check(&store).unwrap().iter().any(|v| matches!(v, WitnessVerdict::Mismatch { table, kind: WitnessMismatchKind::RowidGapGrew, .. } if table == "scheduling_policy_versions")));
    raw.execute(
        "INSERT INTO scheduling_policy_versions VALUES ('r3',?1,1,'{}',0,4)",
        [D1],
    )
    .unwrap();
    assert!(facts::witness_check(&store).unwrap().iter().any(|v| matches!(v, WitnessVerdict::Mismatch { table, kind: WitnessMismatchKind::RowsAdded, .. } if table == "scheduling_policy_versions")));
}

fn additive(sql: &str) -> bool {
    let mut statement = String::new();
    let mut tables = Vec::new();
    let mut dropped_triggers = Vec::new();
    for line in sql
        .lines()
        .filter(|l| !l.trim().is_empty() && !l.trim_start().starts_with("--"))
    {
        statement.push_str(line.trim());
        statement.push(' ');
        let upper = statement.to_ascii_uppercase();
        let trigger = upper.starts_with("CREATE TRIGGER ");
        if !(if trigger {
            line.trim_end().ends_with("END;")
        } else {
            line.trim_end().ends_with(';')
        }) {
            continue;
        }
        if upper.starts_with("CREATE TABLE ") {
            tables.push(upper.split_whitespace().nth(2).unwrap().to_owned());
        } else if trigger {
            let Some((_, body)) = upper.split_once("BEGIN") else {
                return false;
            };
            if !body.trim().starts_with("SELECT RAISE(ABORT,") || !body.trim().ends_with("END;") {
                return false;
            }
            if body.matches(';').count() != 2 {
                return false;
            }
            if let Some(name) = upper.split_whitespace().nth(2) {
                dropped_triggers.retain(|dropped| dropped != name);
            }
        } else if upper.starts_with("DROP TRIGGER IF EXISTS ") {
            let parts: Vec<_> = upper.split_whitespace().collect();
            if parts.len() != 5 {
                return false;
            }
            let Some(name) = parts[4].strip_suffix(';') else {
                return false;
            };
            if name.is_empty() || !name.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'_') {
                return false;
            }
            dropped_triggers.push(name.to_owned());
        } else if upper.starts_with("INSERT INTO STATE_WITNESS") {
            if !tables.contains(&"SCHEDULING_POLICY_VERSIONS".to_string())
                || !tables.contains(&"SCHEDULING_EVENTS".to_string())
            {
                return false;
            }
        } else if !(upper.starts_with("CREATE INDEX ")
            || upper.starts_with("INSERT INTO SCHEMA_COMPAT"))
        {
            return false;
        }
        statement.clear();
    }
    statement.trim().is_empty() && dropped_triggers.is_empty()
}

#[test]
fn migration_0007_is_additive() {
    assert!(additive(SQL));
    assert!(additive("DROP TRIGGER IF EXISTS x;\nCREATE TRIGGER x BEFORE INSERT ON t BEGIN SELECT RAISE(ABORT, 'x'); END;"));
    for bad in [
        "DROP TRIGGER IF EXISTS x;",
        "DROP TRIGGER IF EXISTS x;\nCREATE TRIGGER y BEFORE INSERT ON t BEGIN SELECT RAISE(ABORT, 'x'); END;",
        "DROP TRIGGER x;",
        "ALTER TABLE x ADD y;",
        "DROP TABLE x;",
        "UPDATE x SET y=1;",
        "DELETE FROM x;",
        "INSERT INTO other VALUES (1);",
    ] {
        assert!(!additive(&format!("{SQL}\n{bad}")), "{bad}");
    }
    assert!(!additive("INSERT INTO state_witness VALUES ('x',0,0);"));
}
