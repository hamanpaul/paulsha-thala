#[path = "common/snapshot_scan.rs"]
mod snapshot_scan;

use rusqlite::Connection;
use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

#[derive(Clone, Default)]
struct StepTiming {
    total_ns: u128,
    calls: usize,
}

fn record_timing(stats: &mut BTreeMap<String, StepTiming>, name: &str, elapsed: Duration) {
    let entry = stats.entry(name.to_owned()).or_default();
    entry.total_ns += elapsed.as_nanos();
    entry.calls += 1;
}

fn time_step<T, F>(stats: &mut BTreeMap<String, StepTiming>, name: &str, f: F) -> T
where
    F: FnOnce() -> T,
{
    let start = Instant::now();
    let value = f();
    record_timing(stats, name, start.elapsed());
    value
}

fn explain_query(conn: &Connection, sql: &str) -> Vec<String> {
    let mut statement = conn
        .prepare(&format!("EXPLAIN QUERY PLAN {sql}"))
        .unwrap_or_else(|error| panic!("EXPLAIN QUERY PLAN failed for {sql}: {error}"));
    let rows = statement
        .query_map([], |row| row.get::<_, String>(3))
        .unwrap_or_else(|error| panic!("query_map on EXPLAIN failed: {error}"));
    let mut plan = Vec::new();
    for row in rows {
        plan.push(row.unwrap_or_else(|error| panic!("row decode failed: {error}")));
    }
    plan
}

fn raw_count<P>(conn: &Connection, sql: &str, params: P) -> usize
where
    P: rusqlite::Params,
{
    let mut statement = conn
        .prepare(sql)
        .unwrap_or_else(|error| panic!("prepare {sql} failed: {error}"));
    let count: i64 = statement
        .query_row(params, |row| row.get(0))
        .unwrap_or_else(|error| panic!("query {sql} failed: {error}"));
    usize::try_from(count).unwrap_or(usize::MAX)
}

// 每輪照原順序走完查詢並驗證每個 ID，只計數，不保留整批字串。
fn scan_ids(
    conn: &Connection,
    sql: &str,
    params: impl rusqlite::Params,
) -> rusqlite::Result<usize> {
    let mut statement = conn.prepare(sql)?;
    let mut rows = statement.query(params)?;
    let mut count = 0;
    while let Some(row) = rows.next()? {
        // 有效的文字直接借用。欄位型別或 UTF-8 不符時仍讓原解碼器回報相同的錯誤。
        if row.get_ref(0)?.as_str().is_err() {
            row.get::<_, String>(0)?;
        }
        count += 1;
    }
    Ok(count)
}

// 和 runtime 相同，每次查詢在同一個 SQLite snapshot 判斷隔離表是否為空。
// 三組掃描仍逐列核對 ID，保留原有的排序與觀測種類條件。
fn scan_snapshot_ids(conn: &Connection, kind: Option<&str>) -> usize {
    let filter = if kind.is_some() {
        "s.kind = ?1 AND"
    } else {
        ""
    };
    let from = format!(
        "FROM snapshots s WHERE {filter} (
           NOT EXISTS (SELECT snapshot_id FROM isolated_snapshots)
           OR NOT EXISTS (SELECT 1 FROM isolated_snapshots i WHERE i.snapshot_id = s.snapshot_id)
         )"
    );
    // 按種類讀取時先沿用 (kind, observed_seq) 索引。全表順序及序號相同時的
    // ID 順序都要逐筆驗證，不能假設插入順序必然符合觀測順序。
    let order = if kind.is_some() {
        " ORDER BY s.observed_seq"
    } else {
        ""
    };
    let sql = format!("SELECT s.snapshot_id, s.observed_seq {from}{order}");
    let mut statement = conn.prepare(&sql).unwrap();
    let mut rows = statement.query(rusqlite::params_from_iter(kind)).unwrap();
    if let Some(count) = snapshot_scan::ordered_ids(&mut rows, |_| {}).unwrap() {
        return count;
    }
    let sorted = format!("SELECT s.snapshot_id {from} ORDER BY s.observed_seq, s.snapshot_id");
    scan_ids(conn, &sorted, rusqlite::params_from_iter(kind)).unwrap()
}

fn measured_scan(connection: &Connection, kind: Option<&str>) -> (usize, Duration) {
    let start = Instant::now();
    let count = scan_snapshot_ids(connection, kind);
    (count, start.elapsed())
}

fn scan_round(connection: &Connection, stats: &mut BTreeMap<String, StepTiming>) -> [usize; 3] {
    let results = [
        measured_scan(connection, None),
        measured_scan(connection, Some("agent_capability")),
        measured_scan(connection, Some("quota")),
    ];
    let names = [
        "snapshots_scan",
        "runtime_discovery_scan",
        "runtime_subscription_scan",
    ];
    for (name, (_, time)) in names.into_iter().zip(results) {
        record_timing(stats, name, time);
    }
    results.map(|(count, _)| count)
}

#[test]
fn scan_round_keeps_three_counts_and_sees_new_isolations() {
    use thala_domain::{
        ids::Seq,
        snapshot::{Snapshot, SnapshotBody, SnapshotKind},
    };
    use thala_store::{
        connection::{open_path, open_read_only},
        write::{insert_snapshot, isolate_snapshot},
    };
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("scan.db");
    let writer = open_path(&path).unwrap();
    let quota = thala_domain::resource::SubscriptionAvailability {
        subscription: "codex".into(),
        agent_model: thala_testkit::builders::builder_model(),
        weekly_remaining_pct: Some(50),
        five_hour_exhausted: false,
        rate_limited_retry_after_secs: None,
        credential_ok: true,
        cli_present: true,
        weekly_reset_unix: None,
        five_hour_reset_unix: None,
        observed_unix: None,
        valid_until_unix: None,
        weekly_observed_unix: None,
        five_hour_observed_unix: None,
    };
    let capability = Snapshot::new(
        SnapshotKind::AgentCapability,
        Seq(1),
        SnapshotBody::AgentCapability {
            available: Vec::new(),
            discovered: Vec::new(),
        },
    )
    .unwrap();
    insert_snapshot(&writer, &capability).unwrap();
    for i in 2..=3 {
        let snapshot = Snapshot::new(
            SnapshotKind::Quota,
            Seq(i),
            SnapshotBody::Quota(quota.clone()),
        )
        .unwrap();
        insert_snapshot(&writer, &snapshot).unwrap();
    }
    let reader = open_read_only(&path).unwrap();
    let mut stats = BTreeMap::new();
    assert_eq!(scan_round(&reader, &mut stats), [3, 1, 2]);
    isolate_snapshot(&writer, &capability.id, "fixture").unwrap();
    assert_eq!(scan_round(&reader, &mut stats), [2, 0, 2]);
    for name in [
        "snapshots_scan",
        "runtime_discovery_scan",
        "runtime_subscription_scan",
    ] {
        assert_eq!(stats[name].calls, 2);
    }
}

#[test]
fn id_scans_filter_isolated_snapshots_and_preserve_decoding_errors() {
    let conn = Connection::open_in_memory().unwrap();
    conn.execute_batch(
        "CREATE TABLE snapshots(snapshot_id, kind, observed_seq);
         CREATE TABLE isolated_snapshots(snapshot_id);
         INSERT INTO snapshots VALUES
           ('q', 'quota', 2), ('中文', 'quota', 1), ('', 'agent_capability', 1),
           ('other', 'other', 3), (x'ff', 'quota', 4);
         INSERT INTO isolated_snapshots VALUES (x'ff');",
    )
    .unwrap();
    assert_eq!(scan_snapshot_ids(&conn, None), 4);
    assert_eq!(scan_snapshot_ids(&conn, Some("quota")), 2);
    assert_eq!(scan_snapshot_ids(&conn, Some("agent_capability")), 1);
    conn.execute_batch(
        "DELETE FROM snapshots WHERE typeof(snapshot_id) = 'blob';
         DELETE FROM isolated_snapshots;",
    )
    .unwrap();
    assert_eq!(scan_snapshot_ids(&conn, None), 4);
    assert_eq!(scan_snapshot_ids(&conn, Some("quota")), 2);
    assert_eq!(scan_snapshot_ids(&conn, Some("agent_capability")), 1);
    conn.execute("INSERT INTO isolated_snapshots VALUES ('中文')", [])
        .unwrap();
    assert_eq!(scan_snapshot_ids(&conn, None), 3);
    assert_eq!(scan_snapshot_ids(&conn, Some("quota")), 1);
    assert_eq!(scan_snapshot_ids(&conn, Some("agent_capability")), 1);
    for invalid in ["NULL", "1", "1.5", "x'ff'", "CAST(x'ff' AS TEXT)"] {
        let sql = format!("SELECT 'ok' UNION ALL SELECT {invalid}");
        let expected = conn
            .prepare(&sql)
            .unwrap()
            .query_map([], |row| row.get::<_, String>(0))
            .unwrap()
            .collect::<Result<Vec<_>, _>>()
            .unwrap_err();
        let actual = scan_ids(&conn, &sql, []).unwrap_err();
        assert_eq!(format!("{actual:?}"), format!("{expected:?}"), "{invalid}");
    }
}

#[test]
fn id_order_accepts_sorted_ties_and_defers_out_of_order_or_invalid_rows() {
    let conn = Connection::open_in_memory().unwrap();
    let scan = |values: &str| {
        let mut stmt = conn.prepare(&format!("VALUES {values}")).unwrap();
        let mut rows = stmt.query([]).unwrap();
        let mut seen = Vec::new();
        snapshot_scan::ordered_ids(&mut rows, |id| seen.push(id.to_owned()))
            .unwrap()
            .map(|count| (count, seen))
    };
    assert_eq!(
        scan("('b', 1), ('a', 2), ('中', 2)"),
        Some((3, vec!["b".into(), "a".into(), "中".into()]))
    );
    for invalid in [
        "('b', 1), ('a', 1)",
        "('a', 2), ('b', 1)",
        "('a', NULL)",
        "('a', '2')",
        "(NULL, 1)",
        "(1, 1)",
        "(CAST(x'ff' AS TEXT), 1)",
        "(printf('%065d', 1), 1)",
    ] {
        assert_eq!(scan(invalid), None, "{invalid}");
    }
}

#[ignore]
#[test]
fn prod_snapshot_tick_load_path_benchmark() {
    let source_db = std::env::var("THALA_PROD_SNAPSHOT_DB").unwrap_or_else(|_| {
        "/srv/thala-e/rehearsal/cargo-targets/r103-fix-tick/prod-snapshot.db".to_owned()
    });
    let copy_db = std::env::var("THALA_PROD_SNAPSHOT_COPY")
        .map(PathBuf::from)
        .unwrap_or_else(|_| {
            let src = Path::new(&source_db);
            let stem = src
                .file_stem()
                .and_then(|name| name.to_str())
                .unwrap_or("prod-snapshot");
            let mut copy = src.to_path_buf();
            copy.set_file_name(format!("{stem}-bench.db"));
            copy
        });
    if !copy_db.exists() {
        fs::copy(&source_db, &copy_db).unwrap_or_else(|error| {
            panic!("copy {source_db} -> {} failed: {error}", copy_db.display());
        });
    }

    let connection = thala_store::connection::open_read_only(&copy_db)
        .unwrap_or_else(|error| panic!("open read-only {} failed: {error}", copy_db.display()));
    let runtime_now = std::env::var("THALA_PROD_TICK_NOW")
        .ok()
        .and_then(|value| value.parse::<u64>().ok())
        .unwrap_or(1_700_000_000);

    let replay_count = std::env::var("THALA_PROD_TICK_REPLAY_COUNT")
        .ok()
        .and_then(|value| value.parse::<usize>().ok())
        .unwrap_or(25);

    let open_claims = thala_store::facts::load_open_claims(&connection)
        .unwrap_or_else(|error| panic!("load_open_claims failed: {error}"));

    let mut total_ns: u128 = 0;
    let mut first_claim_facts = Vec::new();
    let mut step_stats: BTreeMap<String, StepTiming> = BTreeMap::new();

    for replay in 0..replay_count {
        let mut per_replay: BTreeMap<String, StepTiming> = BTreeMap::new();
        for claim in &open_claims {
            let facts = time_step(&mut per_replay, "load_claim_facts_with_runtime", || {
                thala_store::facts::load_claim_facts_with_runtime(
                    &connection,
                    &claim.id,
                    "bench-runtime",
                    runtime_now,
                )
                .unwrap_or_else(|error| {
                    panic!(
                        "load_claim_facts_with_runtime failed for {}: {error}",
                        claim.id
                    )
                })
            });
            if replay == 0 {
                first_claim_facts.push((claim.id.clone(), facts.clone()));
            }
            total_ns += time_step(&mut per_replay, "load_claim_facts_roundtrip", || {
                let start = Instant::now();
                let roundtrip = thala_store::facts::load_claim_facts_with_runtime(
                    &connection,
                    &claim.id,
                    "bench-runtime",
                    runtime_now,
                )
                .unwrap_or_else(|error| {
                    panic!("claim-fact roundtrip failed for {}: {error}", claim.id)
                });
                assert_eq!(facts, roundtrip, "claim-facts should be deterministic");
                assert_eq!(
                    facts.resources.subscriptions, roundtrip.resources.subscriptions,
                    "runtime subscriptions should be deterministic"
                );
                start.elapsed()
            })
            .as_nanos();

            for count in scan_round(&connection, &mut per_replay) {
                debug_assert!(count > 0);
            }
            let _ = time_step(&mut per_replay, "jobs_query", || {
                let start = Instant::now();
                let _ = raw_count(
                    &connection,
                    "SELECT count(*) FROM jobs WHERE claim_id = ?1",
                    [claim.id.as_ref()],
                );
                start.elapsed()
            });
            let _ = time_step(&mut per_replay, "job_results_query", || {
                let start = Instant::now();
                let _ = raw_count(
                    &connection,
                    "SELECT count(*) FROM job_results r JOIN jobs j ON j.job_id = r.job_id AND j.attempt = r.attempt WHERE j.claim_id = ?1",
                    [claim.id.as_ref()],
                );
                start.elapsed()
            });
            let _ = time_step(&mut per_replay, "evidence_query", || {
                let start = Instant::now();
                let _ = raw_count(
                    &connection,
                    "SELECT count(*) FROM evidence WHERE claim_id = ?1",
                    [claim.id.as_ref()],
                );
                start.elapsed()
            });
            let _ = time_step(&mut per_replay, "candidates_query", || {
                let start = Instant::now();
                let _ = raw_count(
                    &connection,
                    "SELECT count(*) FROM candidates WHERE claim_id = ?1",
                    [claim.id.as_ref()],
                );
                start.elapsed()
            });
            let _ = time_step(&mut per_replay, "budgets_query", || {
                let start = Instant::now();
                let _ = raw_count(
                    &connection,
                    "SELECT count(*) FROM budgets WHERE claim_id = ?1",
                    [claim.id.as_ref()],
                );
                start.elapsed()
            });
            let _ = time_step(&mut per_replay, "ledger_query", || {
                let start = Instant::now();
                let _ = raw_count(
                    &connection,
                    "SELECT count(*) FROM budget_ledger l JOIN budgets b ON b.budget_id = l.budget_id WHERE b.claim_id = ?1 OR b.scope = 'api'",
                    [claim.id.as_ref()],
                );
                start.elapsed()
            });
            let _ = time_step(&mut per_replay, "slot_usage_query", || {
                let start = Instant::now();
                let _ = thala_store::facts::load_slot_usage(&connection).unwrap_or_else(|error| {
                    panic!("load_slot_usage failed on replay {replay}: {error}")
                });
                start.elapsed()
            });
        }

        let runtime_discoveries = time_step(&mut per_replay, "runtime_discoveries_total", || {
            thala_store::facts::load_runtime_agent_observations(&connection).unwrap_or_else(
                |error| {
                    panic!("load_runtime_agent_observations failed on replay {replay}: {error}")
                },
            )
        });
        let first = runtime_discoveries.clone();
        let second = time_step(&mut per_replay, "runtime_discoveries_roundtrip", || {
            thala_store::facts::load_runtime_agent_observations(&connection).unwrap_or_else(
                |error| panic!("runtime-discovery roundtrip failed on replay {replay}: {error}"),
            )
        });
        assert_eq!(first, second, "runtime discovery should be deterministic");

        let _ = time_step(&mut per_replay, "slot_usage_total", || {
            let start = Instant::now();
            let _ = thala_store::facts::load_slot_usage(&connection).unwrap_or_else(|error| {
                panic!("load_slot_usage failed on replay {replay}: {error}")
            });
            start.elapsed()
        });

        for (name, timing) in &per_replay {
            let entry = step_stats.entry(name.clone()).or_default();
            entry.total_ns += timing.total_ns;
            entry.calls += timing.calls;
        }
    }

    for (claim_id, facts) in first_claim_facts {
        let roundtrip = thala_store::facts::load_claim_facts_with_runtime(
            &connection,
            &claim_id,
            "bench-runtime",
            runtime_now,
        )
        .unwrap_or_else(|error| {
            panic!("final claim-fact roundtrip failed for {claim_id}: {error}")
        });
        assert_eq!(
            facts, roundtrip,
            "final claim-fact reproduction should be deterministic"
        );
    }

    let total_ms = total_ns as f64 / 1_000_000.0;
    let mut ordered_steps: Vec<_> = step_stats
        .iter()
        .map(|(name, timing)| {
            (
                name.clone(),
                timing.total_ns as f64 / 1_000_000.0,
                timing.calls,
            )
        })
        .collect();
    ordered_steps.sort_by(|left, right| right.1.partial_cmp(&left.1).unwrap());
    let top_steps = ordered_steps
        .into_iter()
        .take(10)
        .map(|(name, total_ms, calls)| {
            format!("{{\"name\":{name:?},\"total_ms\":{total_ms},\"calls\":{calls}}}")
        })
        .collect::<Vec<_>>()
        .join(",");

    let query_plans = {
        let latest = explain_query(
            &connection,
            "SELECT snapshot_id, kind, body_json FROM snapshots s WHERE NOT EXISTS (SELECT 1 FROM isolated_snapshots i WHERE i.snapshot_id = s.snapshot_id) ORDER BY observed_seq, snapshot_id",
        );
        let agent = explain_query(
            &connection,
            "SELECT s.snapshot_id FROM snapshots s WHERE s.kind = 'agent_capability' AND NOT EXISTS (SELECT 1 FROM isolated_snapshots i WHERE i.snapshot_id = s.snapshot_id) ORDER BY s.observed_seq, s.snapshot_id",
        );
        let quota = explain_query(
            &connection,
            "SELECT s.snapshot_id FROM snapshots s WHERE s.kind = 'quota' AND NOT EXISTS (SELECT 1 FROM isolated_snapshots i WHERE i.snapshot_id = s.snapshot_id) ORDER BY s.observed_seq, s.snapshot_id",
        );
        format!(
            "{{\"latest_snapshots\":{latest:?},\"agent_capability\":{agent:?},\"quota\":{quota:?}}}"
        )
    };

    println!(
        "{{\"db\":{:?},\"copy_db\":{:?},\"replays\":{replay_count},\"open_claims\":{},\"total_ms\":{total_ms},\"top_steps\":[{top_steps}],\"query_plans\":{query_plans}}}",
        source_db,
        copy_db,
        open_claims.len(),
    );
}
