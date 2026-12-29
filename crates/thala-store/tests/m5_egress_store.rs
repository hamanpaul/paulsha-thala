//! WP8 第四次審查裁決：`egress_resolutions`／`egress_verdicts` 兩張 append-only 表與 store 入口
//! （寫入、讀回、不可刪改、witness 計數、拒絕衝突）。

mod common;

use std::collections::BTreeSet;

use rusqlite::Connection;
use thala_domain::agent::HarnessKind;
use thala_domain::ids::{JobId, Seq};
use thala_domain::job::JobRef;
use thala_domain::trial::{EgressResolutionRecord, EgressVerdict, EgressVerdictRecord};
use thala_store::facts::{load_egress_resolutions, load_egress_verdicts, visit_egress_verdicts};
use thala_store::write::{record_egress_resolution, record_egress_verdicts};

fn job() -> JobRef {
    JobRef {
        job: JobId::from("job-1"),
        attempt: 1,
    }
}

fn resolution() -> EgressResolutionRecord {
    EgressResolutionRecord {
        job: job(),
        harness: HarnessKind::Codex,
        hosts: BTreeSet::from(["api.openai.com".to_owned()]),
        ips: BTreeSet::from(["203.0.113.9".to_owned()]),
        unresolved: vec!["missing.example".into()],
        recorded_unix: 1_700_000_000,
        recorded_seq: Seq(0),
    }
}

fn verdict(session: &str, job: Option<JobRef>, value: EgressVerdict) -> EgressVerdictRecord {
    EgressVerdictRecord {
        session: session.into(),
        job,
        egress_suspect: value != EgressVerdict::Clean,
        verdict: value,
        recorded_unix: 1_700_000_100,
        recorded_seq: Seq(0),
    }
}

fn witness(conn: &Connection, table: &str) -> (i64, Option<i64>) {
    conn.query_row(
        "SELECT expected_rows, rowid_gap FROM state_witness WHERE table_name = ?1",
        [table],
        |row| Ok((row.get(0)?, row.get(1)?)),
    )
    .unwrap()
}

#[test]
fn egress_resolution_round_trips_with_witness_and_is_idempotent() {
    let conn = common::seeded();
    assert_eq!(witness(&conn, "egress_resolutions"), (0, Some(0)));
    let written = record_egress_resolution(&conn, &resolution()).unwrap();
    assert!(written.recorded_seq.0 > 0);
    assert_eq!(
        load_egress_resolutions(&conn, Some(&job())).unwrap(),
        vec![written.clone()]
    );
    assert_eq!(
        load_egress_resolutions(&conn, None).unwrap(),
        vec![written.clone()]
    );
    assert_eq!(witness(&conn, "egress_resolutions"), (1, Some(0)));
    // 相同內容重送 → 冪等，不新增列。
    assert_eq!(
        record_egress_resolution(&conn, &resolution()).unwrap(),
        written
    );
    assert_eq!(witness(&conn, "egress_resolutions"), (1, Some(0)));
    // 內容不同 → REFUSED，不改寫。
    let mut changed = resolution();
    changed.ips.insert("198.51.100.1".into());
    let error = record_egress_resolution(&conn, &changed).unwrap_err();
    assert!(error.to_string().contains("REFUSED"), "{error}");
    assert_eq!(load_egress_resolutions(&conn, None).unwrap(), vec![written]);
}

#[test]
fn egress_resolution_requires_existing_job() {
    let conn = common::seeded();
    let mut orphan = resolution();
    orphan.job.job = JobId::from("no-such-job");
    assert!(record_egress_resolution(&conn, &orphan).is_err());
    assert_eq!(witness(&conn, "egress_resolutions"), (0, Some(0)));
}

#[test]
fn egress_verdicts_round_trip_in_order_with_witness() {
    let conn = common::seeded();
    assert_eq!(witness(&conn, "egress_verdicts"), (0, None));
    let records = vec![
        verdict("s1", Some(job()), EgressVerdict::Clean),
        verdict(
            "s1",
            None,
            EgressVerdict::Violation {
                job: None,
                remote_addrs: vec!["203.0.113.9:443".into()],
                hosts: vec!["evil.example".into()],
            },
        ),
        verdict("s2", None, EgressVerdict::NoHostEvidence),
    ];
    assert_eq!(record_egress_verdicts(&conn, &records).unwrap(), 3);
    assert_eq!(record_egress_verdicts(&conn, &[]).unwrap(), 0);
    let loaded = load_egress_verdicts(&conn, None).unwrap();
    assert_eq!(loaded.len(), 3);
    for (loaded, expected) in loaded.iter().zip(&records) {
        assert_eq!(
            EgressVerdictRecord {
                recorded_seq: Seq(0),
                ..loaded.clone()
            },
            *expected
        );
        assert!(loaded.recorded_seq.0 > 0);
    }
    let s1 = load_egress_verdicts(&conn, Some("s1")).unwrap();
    assert_eq!(s1.len(), 2);
    assert_eq!(witness(&conn, "egress_verdicts"), (3, None));
    // 追加：同 session 再寫一批，讀取端以最後一批為準（順序保留）。
    record_egress_verdicts(&conn, &[verdict("s1", None, EgressVerdict::Clean)]).unwrap();
    let s1 = load_egress_verdicts(&conn, Some("s1")).unwrap();
    assert_eq!(s1.len(), 3);
    assert_eq!(s1.last().unwrap().verdict, EgressVerdict::Clean);
    assert_eq!(witness(&conn, "egress_verdicts"), (4, None));
}

#[test]
fn egress_tables_are_append_only() {
    let conn = common::seeded();
    record_egress_resolution(&conn, &resolution()).unwrap();
    record_egress_verdicts(&conn, &[verdict("s1", None, EgressVerdict::Clean)]).unwrap();
    for (sql, message) in [
        (
            "UPDATE egress_resolutions SET harness = 'x'",
            "M5: 外連白名單解析不可改寫",
        ),
        (
            "DELETE FROM egress_resolutions",
            "M5: 外連白名單解析 append-only",
        ),
        (
            "UPDATE egress_verdicts SET egress_suspect = 1",
            "M5: 外連判定不可改寫",
        ),
        ("DELETE FROM egress_verdicts", "M5: 外連判定 append-only"),
    ] {
        let error = conn.execute_batch(sql).unwrap_err();
        assert!(error.to_string().contains(message), "{sql}: {error}");
    }
    assert_eq!(witness(&conn, "egress_resolutions"), (1, Some(0)));
    assert_eq!(witness(&conn, "egress_verdicts"), (1, None));
}

#[test]
fn egress_verdicts_reject_half_job_reference() {
    let conn = common::seeded();
    let error = conn
        .execute(
            "INSERT INTO egress_verdicts(session, job_id, attempt, egress_suspect, verdict_json, recorded_unix, recorded_seq)
             VALUES ('s', 'job-1', NULL, 0, '\"clean\"', 1, 1)",
            [],
        )
        .unwrap_err();
    assert!(error.to_string().contains("CHECK"), "{error}");
}

#[test]
fn egress_verdict_batch_preserves_error_order_and_rolls_back_every_row() {
    use thala_store::connection::StoreError;
    let conn = common::seeded();
    let next = || -> i64 {
        conn.query_row(
            "SELECT next FROM sequence WHERE name = 'facts'",
            [],
            |row| row.get(0),
        )
        .unwrap()
    };
    let before = next();
    let good = verdict("first", Some(job()), EgressVerdict::Clean);
    let mut invalid = verdict("second", None, EgressVerdict::NoHostEvidence);
    invalid.recorded_unix = u64::MAX;
    assert!(matches!(
        record_egress_verdicts(&conn, &[good.clone(), invalid.clone()]),
        Err(StoreError::InvalidData(message)) if message.contains("recorded_unix")
    ));
    assert!(load_egress_verdicts(&conn, None).unwrap().is_empty());
    assert_eq!(witness(&conn, "egress_verdicts"), (0, None));
    assert_eq!(next(), before);

    // 暫存表遮蔽主表，讓準備 SQL 必定失敗。第一列的參數錯誤優先，第二列則不應提早檢查。
    conn.execute_batch("CREATE TEMP TABLE egress_verdicts(unexpected INTEGER)")
        .unwrap();
    assert!(matches!(
        record_egress_verdicts(&conn, std::slice::from_ref(&invalid)),
        Err(StoreError::InvalidData(message)) if message.contains("recorded_unix")
    ));
    assert!(matches!(
        record_egress_verdicts(&conn, &[good.clone(), invalid]),
        Err(StoreError::Sqlite(_))
    ));
    assert_eq!(next(), before);
    conn.execute_batch("DROP TABLE temp.egress_verdicts")
        .unwrap();

    let second = verdict("second", None, EgressVerdict::NoHostEvidence);
    assert_eq!(record_egress_verdicts(&conn, &[good, second]).unwrap(), 2);
    let rows = load_egress_verdicts(&conn, None).unwrap();
    assert_eq!(rows.len(), 2);
    assert_eq!(rows[0].recorded_seq, rows[1].recorded_seq);
    assert_eq!(witness(&conn, "egress_verdicts"), (2, None));
    assert_eq!(next(), before + 1);
}

#[test]
fn visiting_egress_verdicts_checks_late_rows_and_filters_sessions_in_write_order() {
    let conn = common::seeded();
    let records = [
        verdict("s1", Some(job()), EgressVerdict::NoSamples),
        verdict("s2", None, EgressVerdict::Clean),
        verdict("s1", None, EgressVerdict::NoHostEvidence),
    ];
    record_egress_verdicts(&conn, &records).unwrap();
    let all = load_egress_verdicts(&conn, None).unwrap();
    conn.execute_batch(
        r#"INSERT INTO egress_verdicts(session,egress_suspect,verdict_json,recorded_unix,recorded_seq)
           VALUES ('s2',0,'"invalid"',-1,0), ('s2',0,'"clean"',-1,0)"#,
    ).unwrap();
    let mut selected = Vec::new();
    visit_egress_verdicts(&conn, Some("s1"), |row| selected.push(row)).unwrap();
    assert_eq!(selected, [all[0].clone(), all[2].clone()]);
    let mut seen = Vec::new();
    assert!(matches!(
        visit_egress_verdicts(&conn, None, |row| seen.push(row)),
        Err(thala_store::connection::StoreError::Json(_))
    ));
    assert_eq!(seen, all);
    assert!(matches!(
        load_egress_verdicts(&conn, None),
        Err(thala_store::connection::StoreError::Json(_))
    ));
}
