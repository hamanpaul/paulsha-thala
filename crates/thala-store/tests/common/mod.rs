//! store 測試共用的原始 SQL 種子資料（WP10 只驗 schema，不經 domain 型別）。
//!
//! `BASE_SEED` 建立：spec-1、wf-1、claim-1、claim-2、job-1（attempt 1）、budget b-1、
//! 未採納的 git candidate cand-1（builder origin）、evidence ev-1（未採納）。
//! 每個測試在獨立的空白資料庫執行完整種子 SQL，只重用 migration 已完成的空白 main。

#![allow(dead_code)]

use rusqlite::ffi::ErrorCode;
use rusqlite::Connection;
use thala_store::connection::open_fixture_in_memory;

pub mod m3;

pub const BASE_SEED: &str = r#"
INSERT INTO specs(spec_id, version, content_json, content_digest, created_seq)
  VALUES ('spec-1', 1, '{}', 'd-spec', 1);
INSERT INTO workflows(workflow_identity, kind, version, definition_json)
  VALUES ('wf-1', 'classify_children', 1, '{}');
INSERT INTO claims(claim_id, root_claim_id, parent_claim_id, issue_ref, repo, target_branch,
                   spec_id, spec_version, workflow_identity, authorization_version, created_seq)
  VALUES ('claim-1', 'claim-1', NULL, NULL, 'org/repo', 'main', 'spec-1', 1, 'wf-1', 1, 2);
INSERT INTO claims(claim_id, root_claim_id, parent_claim_id, issue_ref, repo, target_branch,
                   spec_id, spec_version, workflow_identity, authorization_version, created_seq)
  VALUES ('claim-2', 'claim-2', NULL, NULL, 'org/repo', 'main', 'spec-1', 1, 'wf-1', 1, 3);
INSERT INTO jobs(job_id, attempt, claim_id, stage_id, persona, agent_harness, agent_model, shell,
                 stage_contract_digest, input_manifest_digest, input_manifest_json,
                 skill_list_digest, reservation_id, generation, state, is_current,
                 terminal_collected, created_seq)
  VALUES ('job-1', 1, 'claim-1', 'stage-1', 'builder', 'codex', 'model-x', 'bash',
          'd-stage', 'd-manifest', '{}', 'd-skills', 'res-1', 0, 'ready', 1, 0, 3);
INSERT INTO budgets(budget_id, scope, claim_id, limit_units)
  VALUES ('b-1', 'claim', 'claim-1', 100);
INSERT INTO candidates(candidate_id, claim_id, kind, tree_id, base_commit, work_diff_id,
                       spec_version, lineage_json, created_seq)
  VALUES ('cand-1', 'claim-1', 'git', 'tree-1', 'base-1', 'wd-1', 1,
          '{"origin":{"kind":"builder"}}', 4);
INSERT INTO evidence(evidence_id, claim_id, subject_kind, subject_id, producer_kind, gate_identity,
                     origin_job_id, origin_attempt, criteria_json, required_surfaces_json,
                     verdict, provenance_json, created_seq)
  VALUES ('ev-1', 'claim-1', 'candidate', 'cand-1', 'gate', 'gate-1', 'job-1', 1, '[]', '{}',
          'pass', '{}', 5);
"#;

/// 全新 in-memory 資料庫，已套用連線契約與 migration，並灌入 `BASE_SEED`。
pub fn seeded() -> Connection {
    let conn = open_fixture_in_memory().expect("open_fixture_in_memory");
    conn.execute_batch(BASE_SEED).expect("base seed");
    conn
}

/// 斷言錯誤為 ConstraintViolation，且訊息含 `needle`。
pub fn assert_constraint(err: &rusqlite::Error, needle: &str) {
    assert_eq!(
        err.sqlite_error_code(),
        Some(ErrorCode::ConstraintViolation),
        "expected ConstraintViolation, got: {err}"
    );
    let msg = err.to_string();
    assert!(
        msg.contains(needle),
        "expected message containing {needle:?}, got: {msg}"
    );
}
