//! m5-contract-plus（§4 additive 增補）：store 唯讀查詢 `decision_kind_for_op_id`（§6.4、F-AUD4／F-AUD10 用）
//! 與 `trial_job_usage_since_freeze`（§9.6 試跑自身用量）。只驗唯讀查詢；資料以原始 SQL 種入。

mod common;

use rusqlite::{params, Connection};
use thala_domain::decision::{DecisionKind, FinalApproval};
use thala_domain::digest::Digest;
use thala_domain::ids::{CandidateId, JobId, NonEmptyString, WorkDiffId};
use thala_domain::job::JobRef;
use thala_domain::trial::EgressSampleRecord;
use thala_store::connection::StoreError;
use thala_store::facts::{
    decision_kind_for_op_id, load_egress_samples, trial_job_usage_since_freeze,
};
use thala_store::write::record_egress_samples;

fn decision(conn: &Connection, id: &str, kind: &DecisionKind, seq: i64, op_id: Option<&str>) {
    let value = serde_json::to_value(kind).unwrap();
    let (tag, content) = match value {
        serde_json::Value::Object(map) => {
            let (tag, payload) = map.into_iter().next().unwrap();
            let content = if tag == "reject" {
                payload.to_string()
            } else {
                serde_json::to_string(kind).unwrap()
            };
            (tag, content)
        }
        other => panic!("unexpected decision kind shape: {other}"),
    };
    let source = matches!(kind, DecisionKind::FinalApproval(_)).then_some("cand-1");
    conn.execute(
        "INSERT INTO decisions(decision_id, claim_id, kind, content_json, source_candidate_id, origin, created_seq)
         VALUES (?1, 'claim-1', ?2, ?3, ?4, 'main_agent_cli', ?5)",
        params![id, tag, content, source, seq],
    )
    .unwrap();
    conn.execute(
        "INSERT INTO decision_clock(decision_id, decided_unix, op_id) VALUES (?1, 1700000000, ?2)",
        params![id, op_id],
    )
    .unwrap();
}

fn final_approval() -> DecisionKind {
    DecisionKind::FinalApproval(FinalApproval {
        work_diff: WorkDiffId::from("wd-1"),
        spec_version: 1,
        source_candidate: CandidateId::from("cand-1"),
        ship_candidate_id: None,
    })
}

fn reject() -> DecisionKind {
    DecisionKind::Reject {
        reason: NonEmptyString::new("not this one").unwrap(),
    }
}

fn blocked_resolved() -> DecisionKind {
    DecisionKind::BlockedResolved {
        reason_resolved: "unblocked".into(),
    }
}

#[test]
fn decision_kind_for_op_id_empty_store_is_none() {
    let conn = common::seeded();
    assert_eq!(
        decision_kind_for_op_id(&conn, "1700000000000-1").unwrap(),
        None
    );
    assert_eq!(decision_kind_for_op_id(&conn, "").unwrap(), None);
}

#[test]
fn decision_kind_for_op_id_maps_op_id_to_decision_kind() {
    let conn = common::seeded();
    decision(&conn, "dec-final", &final_approval(), 20, Some("op-final"));
    decision(&conn, "dec-reject", &reject(), 21, Some("op-reject"));
    decision(
        &conn,
        "dec-blocked",
        &blocked_resolved(),
        22,
        Some("op-blocked"),
    );
    decision(&conn, "dec-no-op", &final_approval(), 23, None);

    assert_eq!(
        decision_kind_for_op_id(&conn, "op-final").unwrap(),
        Some(final_approval())
    );
    assert_eq!(
        decision_kind_for_op_id(&conn, "op-reject").unwrap(),
        Some(reject())
    );
    // 反例（F-AUD10）：非最終核准的 decide 對到的是 blocked_resolved，不得被當成 final_approval。
    assert_eq!(
        decision_kind_for_op_id(&conn, "op-blocked").unwrap(),
        Some(blocked_resolved())
    );
    // 反例：op_id 缺（NULL）的 decision 不會被任何 op_id 對到；未知 op_id → None。
    assert_eq!(decision_kind_for_op_id(&conn, "").unwrap(), None);
    assert_eq!(decision_kind_for_op_id(&conn, "op-unknown").unwrap(), None);
    // 唯讀：不寫任何表。
    let decisions: i64 = conn
        .query_row("SELECT count(*) FROM decisions", [], |row| row.get(0))
        .unwrap();
    assert_eq!(decisions, 4);
}

#[test]
fn decision_kind_for_op_id_same_op_id_returns_earliest_decision() {
    let conn = common::seeded();
    decision(&conn, "dec-b", &blocked_resolved(), 31, Some("op-shared"));
    decision(&conn, "dec-a", &reject(), 30, Some("op-shared"));
    assert_eq!(
        decision_kind_for_op_id(&conn, "op-shared").unwrap(),
        Some(reject())
    );
}

// ---- trial_job_usage_since_freeze ----

/// (harness, api profile)。
type UsageKey = (String, Option<String>);

fn freeze(conn: &Connection, name: &str, installed_seq: i64) -> Digest {
    let digest = Digest::of(name);
    conn.execute(
        "INSERT INTO measurement_freezes(freeze_digest, rc_build_id, taxonomy_revision, price_table_digest,
           target_repo, trial_branch, inject_branch, base_commit, content_json, installed_unix, installed_seq)
         VALUES (?1, 'rc-1', 'tax-1', ?2, 'org/repo', 'm5-trial', 'm5-inject', ?3, '{}', 1700000000, ?4)",
        params![
            digest.to_string(),
            Digest::of("prices").to_string(),
            "a".repeat(40),
            installed_seq
        ],
    )
    .unwrap();
    digest
}

fn job(conn: &Connection, id: &str, harness: &str, created_seq: i64) {
    conn.execute(
        "INSERT INTO jobs(job_id, attempt, claim_id, stage_id, persona, agent_harness, agent_model, shell,
                          stage_contract_digest, input_manifest_digest, input_manifest_json,
                          skill_list_digest, reservation_id, generation, state, is_current,
                          terminal_collected, created_seq)
         VALUES (?1, 1, 'claim-2', ?2, 'builder', ?3, 'model-y', 'bash',
                 'd-stage', 'd-manifest', '{}', 'd-skills', ?4, 0, 'ready', 1, 0, ?5)",
        params![
            id,
            format!("stage-{id}"),
            harness,
            format!("res-{id}"),
            created_seq
        ],
    )
    .unwrap();
}

fn usage(conn: &Connection, id: &str, harness: &str, input: i64) {
    conn.execute(
        "INSERT INTO job_usage(job_id, attempt, agent_harness, agent_model, source, input_tokens, output_tokens,
           cache_read_tokens, cache_write_tokens, settled_units, cost_micros, recorded_seq)
         VALUES (?1, 1, ?2, 'model-y', 'harness_events', ?3, 7, 0, 0, 1, NULL, 100)",
        params![id, harness, input],
    )
    .unwrap();
}

fn api_profile(conn: &Connection, id: &str, profile: &str) {
    conn.execute(
        "INSERT INTO job_api_reservations(job_id, attempt, budget_id, reservation_id, profile)
         VALUES (?1, 1, 'b-1', ?2, ?3)",
        params![id, format!("api-{id}"), profile],
    )
    .unwrap();
}

#[test]
fn trial_job_usage_since_freeze_unknown_freeze_refused() {
    let conn = common::seeded();
    let result = trial_job_usage_since_freeze(&conn, &Digest::of("no-such-freeze"));
    assert!(
        matches!(result, Err(StoreError::InvalidData(_))),
        "未知凍結不得回空用量：{result:?}"
    );
}

#[test]
fn trial_job_usage_since_freeze_empty_when_no_job_after_install() {
    let conn = common::seeded();
    // job-1（seed，created_seq 3）在凍結之前；有 usage 也不算。
    usage(&conn, "job-1", "codex", 999);
    let digest = freeze(&conn, "freeze-a", 10);
    assert!(trial_job_usage_since_freeze(&conn, &digest)
        .unwrap()
        .is_empty());
    // 凍結後開始但尚無 usage 的 job 也不出現。
    job(&conn, "job-pending", "claude", 11);
    assert!(trial_job_usage_since_freeze(&conn, &digest)
        .unwrap()
        .is_empty());
}

#[test]
fn trial_usage_checks_detail_access_only_for_matching_jobs_and_on_every_call() {
    use rusqlite::hooks::{AuthAction, AuthContext, Authorization};
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::Arc;

    let conn = common::seeded();
    let digest = freeze(&conn, "early", 10);
    let late = freeze_inactive(&conn, "late", 12);
    for (id, seq) in [("one", 11), ("two", 12)] {
        job(&conn, id, "pi", seq);
        usage(&conn, id, "pi", seq * 10);
    }
    let denied = Arc::new(AtomicBool::new(false));
    let guard = denied.clone();
    conn.authorizer(Some(move |ctx: AuthContext<'_>| match ctx.action {
        AuthAction::Read {
            table_name: "job_usage",
            column_name: "input_tokens",
        } if guard.load(Ordering::SeqCst) => Authorization::Deny,
        _ => Authorization::Allow,
    }));
    let original = trial_job_usage_since_freeze(&conn, &digest).unwrap();
    assert_eq!(original[&("pi".to_string(), None)].len(), 2);
    denied.store(true, Ordering::SeqCst);
    assert!(trial_job_usage_since_freeze(&conn, &late)
        .unwrap()
        .is_empty());
    assert!(matches!(
        trial_job_usage_since_freeze(&conn, &digest),
        Err(StoreError::Sqlite(_))
    ));
    denied.store(false, Ordering::SeqCst);
    assert_eq!(
        trial_job_usage_since_freeze(&conn, &digest).unwrap(),
        original
    );
}

#[test]
fn trial_usage_rejects_late_corruption_in_the_same_order_as_one_job() {
    let conn = common::seeded();
    let digest = freeze(&conn, "first", 10);
    job(&conn, "one", "pi", 11);
    usage(&conn, "one", "pi", 100);
    job(&conn, "two", "pi", 12);
    conn.execute_batch("PRAGMA ignore_check_constraints=ON")
        .unwrap();
    usage(&conn, "two", "pi", -2);
    conn.execute_batch("PRAGMA ignore_check_constraints=OFF")
        .unwrap();
    let second = JobRef {
        job: JobId::from("two"),
        attempt: 1,
    };
    let single = thala_store::facts::load_job_usage(&conn, &second).unwrap_err();
    let grouped = trial_job_usage_since_freeze(&conn, &digest).unwrap_err();
    assert!(matches!(&grouped, StoreError::InvalidData(reason) if reason == "input tokens 為負值"));
    assert_eq!(single.to_string(), grouped.to_string());
}

#[test]
fn trial_job_usage_since_freeze_groups_by_harness_and_profile() {
    let conn = common::seeded();
    usage(&conn, "job-1", "codex", 999);
    let digest = freeze(&conn, "freeze-a", 10);
    job(&conn, "job-claude-a", "claude", 11);
    usage(&conn, "job-claude-a", "claude", 100);
    job(&conn, "job-vertex", "pi", 12);
    api_profile(&conn, "job-vertex", "google-vertex");
    usage(&conn, "job-vertex", "pi", 200);
    job(&conn, "job-anthropic", "pi", 13);
    api_profile(&conn, "job-anthropic", "anthropic");
    usage(&conn, "job-anthropic", "pi", 300);
    job(&conn, "job-claude-b", "claude", 14);
    usage(&conn, "job-claude-b", "claude", 400);

    let grouped = trial_job_usage_since_freeze(&conn, &digest).unwrap();
    let summary: Vec<(UsageKey, Vec<(String, u64)>)> = grouped
        .iter()
        .map(|(key, records)| {
            (
                key.clone(),
                records
                    .iter()
                    .map(|record| (record.job.job.to_string(), record.input_tokens))
                    .collect(),
            )
        })
        .collect();
    assert_eq!(
        summary,
        vec![
            (
                ("claude".to_owned(), None),
                vec![
                    ("job-claude-a".to_owned(), 100),
                    ("job-claude-b".to_owned(), 400)
                ]
            ),
            (
                ("pi".to_owned(), Some("anthropic".to_owned())),
                vec![("job-anthropic".to_owned(), 300)]
            ),
            (
                ("pi".to_owned(), Some("google-vertex".to_owned())),
                vec![("job-vertex".to_owned(), 200)]
            ),
        ]
    );
    // 反例：凍結前的 job-1（codex）不得混入。
    assert!(!grouped.keys().any(|(harness, _)| harness == "codex"));
    // 較晚安裝的凍結只計其後開始的 job。
    let later = freeze_inactive(&conn, "freeze-b", 13);
    let later_grouped = trial_job_usage_since_freeze(&conn, &later).unwrap();
    assert_eq!(
        later_grouped.keys().cloned().collect::<Vec<_>>(),
        vec![("claude".to_owned(), None)]
    );
    assert_eq!(later_grouped[&("claude".to_owned(), None)].len(), 1);
}

/// 第二筆凍結（`measurement_freezes_one_active`：同時只能一筆 active，先停用前一筆）。
fn freeze_inactive(conn: &Connection, name: &str, installed_seq: i64) -> Digest {
    conn.execute(
        "UPDATE measurement_freezes SET active = 0, superseded_seq = ?1, superseded_reason = 'test'
         WHERE active = 1",
        params![installed_seq],
    )
    .unwrap();
    freeze(conn, name, installed_seq)
}

// ---- egress_samples.uid（§4 additive；0006 egress_samples 加可空 uid 欄）----

fn egress_sample(job: Option<&str>, uid: Option<u32>, remote: &str) -> EgressSampleRecord {
    EgressSampleRecord {
        job: job.map(|id| JobRef {
            job: JobId::from(id),
            attempt: 1,
        }),
        proto: "tcp".into(),
        socket_state: "01".into(),
        observed_unix_ms: 1_000,
        remote_addr: remote.into(),
        uid,
        local_addr: None,
    }
}

#[test]
fn egress_samples_local_addr_nullable_text_round_trip_and_witness() {
    let conn = common::seeded();
    let column: (String, i64) = conn.query_row(
        "SELECT type, \"notnull\" FROM pragma_table_info('egress_samples') WHERE name = 'local_addr'",
        [], |row| Ok((row.get(0)?, row.get(1)?)),
    ).unwrap();
    assert_eq!(column, ("TEXT".into(), 0));
    let before: i64 = conn
        .query_row(
            "SELECT expected_rows FROM state_witness WHERE table_name = 'egress_samples'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    let legacy = egress_sample(Some("job-1"), Some(24100), "203.0.113.9:443");
    let mut samples = vec![legacy.clone()];
    for local in ["10.89.0.2:40000", "[2001:db8::1]:40001"] {
        let mut value = serde_json::to_value(&legacy).unwrap();
        value["local_addr"] = serde_json::json!(local);
        samples.push(serde_json::from_value(value).unwrap());
    }
    assert_eq!(record_egress_samples(&conn, &samples).unwrap(), 3);
    assert_eq!(load_egress_samples(&conn).unwrap(), samples);
    // 既有 INSERT 省略新欄位仍合法；舊樣本保留為 None，不能捏造來源 port。
    conn.execute(
        "INSERT INTO egress_samples(job_id, attempt, proto, socket_state, observed_unix_ms, remote_addr, uid)
         VALUES ('job-1', 1, 'tcp', '01', 1000, '203.0.113.9:443', 24100)", [],
    ).unwrap();
    assert_eq!(load_egress_samples(&conn).unwrap().last(), Some(&legacy));
    let after: i64 = conn
        .query_row(
            "SELECT expected_rows FROM state_witness WHERE table_name = 'egress_samples'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(
        after,
        before + 3,
        "store 批次寫入維持 witness 計數；直連不自動簽收"
    );
    assert!(conn
        .execute("UPDATE egress_samples SET local_addr = NULL", [])
        .is_err());
    assert!(conn.execute("DELETE FROM egress_samples", []).is_err());
}

#[test]
fn egress_samples_uid_column_is_nullable_integer() {
    let conn = common::seeded();
    let columns: Vec<(String, String, i64)> = conn
        .prepare("PRAGMA table_info(egress_samples)")
        .unwrap()
        .query_map([], |row| Ok((row.get(1)?, row.get(2)?, row.get(3)?)))
        .unwrap()
        .map(Result::unwrap)
        .collect();
    let uid = columns
        .iter()
        .find(|(name, _, _)| name == "uid")
        .expect("egress_samples 應有 uid 欄");
    assert_eq!(uid.1, "INTEGER");
    assert_eq!(uid.2, 0, "uid 欄必須可空（舊列與無 uid 的取樣皆為 NULL）");
}

#[test]
fn egress_samples_uid_round_trips_some_and_none() {
    let conn = common::seeded();
    record_egress_samples(
        &conn,
        &[
            egress_sample(Some("job-1"), Some(23_013), "1.2.3.4:443"),
            egress_sample(None, Some(23_014), "5.6.7.8:443"),
            egress_sample(Some("job-1"), None, "9.9.9.9:443"),
        ],
    )
    .unwrap();
    let loaded = load_egress_samples(&conn).unwrap();
    assert_eq!(loaded.len(), 3);
    assert_eq!(loaded[0].uid, Some(23_013));
    assert_eq!(loaded[0].job, egress_sample(Some("job-1"), None, "").job);
    assert_eq!(loaded[1].uid, Some(23_014));
    assert_eq!(loaded[1].job, None);
    assert_eq!(loaded[2].uid, None);
    assert_eq!(
        loaded,
        vec![
            egress_sample(Some("job-1"), Some(23_013), "1.2.3.4:443"),
            egress_sample(None, Some(23_014), "5.6.7.8:443"),
            egress_sample(Some("job-1"), None, "9.9.9.9:443"),
        ]
    );
}

#[test]
fn egress_samples_legacy_row_without_uid_reads_none() {
    let conn = common::seeded();
    // 舊列：寫入時不含 uid 欄（既有 DML 不帶 uid 仍合法）。
    conn.execute(
        "INSERT INTO egress_samples(job_id, attempt, proto, socket_state, observed_unix_ms, remote_addr)
         VALUES ('job-1', 1, 'tcp', '06', 900, '1.2.3.4:443')",
        [],
    )
    .unwrap();
    let loaded = load_egress_samples(&conn).unwrap();
    assert_eq!(loaded.len(), 1);
    assert_eq!(loaded[0].uid, None);
    assert_eq!(loaded[0].socket_state, "06");
}
