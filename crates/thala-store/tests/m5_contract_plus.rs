//! m5-contract-plus（§4 additive 增補）：store 唯讀查詢 `decision_kind_for_op_id`（§6.4、F-AUD4／F-AUD10 用）
//! 與 `trial_job_usage_since_freeze`（§9.6 試跑自身用量）。只驗唯讀查詢；資料以原始 SQL 種入。

mod common;

use rusqlite::{params, Connection};
use thala_domain::decision::{DecisionKind, FinalApproval};
use thala_domain::digest::Digest;
use thala_domain::ids::{CandidateId, NonEmptyString, WorkDiffId};
use thala_store::connection::StoreError;
use thala_store::facts::{decision_kind_for_op_id, trial_job_usage_since_freeze};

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
