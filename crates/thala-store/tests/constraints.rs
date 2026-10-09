//! 約束測試（規格 §5、§11 C `constraints.rs`）：UNIQUE、CHECK、P4 insert trigger。

mod common;

use common::{assert_constraint, seeded};
use rusqlite::ffi::ErrorCode;

const DIGEST64: &str = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";

/// P4 所需的前置資料：final approval、conflict_resolution 子代 candidate、
/// 已採用的 conflict_resolution_scope 判斷，以及若干不合格判斷。
const P4_SETUP: &str = r#"
INSERT INTO decisions(decision_id, claim_id, kind, content_json, source_candidate_id, created_seq)
  VALUES ('dec-final', 'claim-1', 'final_approval', '{}', 'cand-1', 21);
INSERT INTO candidates(candidate_id, claim_id, kind, tree_id, base_commit, work_diff_id,
                       spec_version, lineage_json, created_seq)
  VALUES ('cand-conf', 'claim-1', 'git', 'tree-c', 'base-1', 'wd-c', 1,
          '{"origin":{"kind":"conflict_resolution"}}', 22);
INSERT INTO judgements(judgment_id, claim_id, point, request_json, reply_kind, answer_json,
                       qualification_json, outcome, created_seq)
  VALUES ('j-conf', 'claim-1', 'conflict_resolution_scope', '{}', 'answer',
          '{"scope_unchanged":true}', '{"key":"K"}', 'adopted', 23);
INSERT INTO judgements(judgment_id, claim_id, point, request_json, reply_kind, outcome, created_seq)
  VALUES ('j-fb', 'claim-1', 'conflict_resolution_scope', '{}', 'unavailable', 'fallback', 24);
INSERT INTO judgements(judgment_id, claim_id, point, request_json, reply_kind, answer_json,
                       qualification_json, outcome, created_seq)
  VALUES ('j-other', 'claim-1', 'claim_or_skip', '{}', 'answer', '{}', '{"key":"K"}', 'adopted', 25);
"#;

/// 完整六綁定的 derived_approval INSERT，各欄位以佔位符替換（`NULL` 表示省略）。
fn derived_insert(
    original: &str,
    source: &str,
    digest: &str,
    evidence: &str,
    judgment: &str,
    auth: &str,
) -> String {
    format!(
        "INSERT INTO decisions(decision_id, claim_id, kind, content_json, original_decision_id,
                              source_candidate_id, resolution_diff_digest, reviewer_evidence_id,
                              judgment_id, authorization_version, created_seq)
         VALUES ('dec-d', 'claim-1', 'derived_approval', '{{}}', {original}, {source}, {digest},
                 {evidence}, {judgment}, {auth}, 26);"
    )
}

fn q(s: &str) -> String {
    format!("'{s}'")
}

// ---- UNIQUE ----

#[test]
fn settlement_key_is_unique() {
    let conn = seeded();
    conn.execute_batch(
        "INSERT INTO budget_ledger(entry_id, budget_id, reservation_id, kind, amount, job_id, attempt, settlement_key, seq)
         VALUES ('l-s1', 'b-1', 'res-1', 'settle', 5, 'job-1', 1, 'job-1:1:terminal', 20);",
    )
    .expect("first settle");
    let err = conn
        .execute_batch(
            "INSERT INTO budget_ledger(entry_id, budget_id, reservation_id, kind, amount, job_id, attempt, settlement_key, seq)
             VALUES ('l-s2', 'b-1', 'res-1', 'settle', 5, 'job-1', 1, 'job-1:1:terminal', 21);",
        )
        .expect_err("duplicate settlement must be rejected");
    assert_constraint(&err, "UNIQUE constraint failed");
}

#[test]
fn merge_queue_ready_seq_is_unique_per_target() {
    let conn = seeded();
    conn.execute_batch(
        "INSERT INTO merge_queue(repo, target_branch, claim_id, ready_seq) VALUES ('org/repo', 'main', 'claim-1', 1);",
    )
    .expect("first queue entry");
    let err = conn
        .execute_batch(
            "INSERT INTO merge_queue(repo, target_branch, claim_id, ready_seq) VALUES ('org/repo', 'main', 'claim-2', 1);",
        )
        .expect_err("same ready_seq on same target must be rejected");
    assert_constraint(&err, "UNIQUE constraint failed");
    // 不同 target 的相同 ready_seq 允許。
    conn.execute_batch(
        "INSERT INTO merge_queue(repo, target_branch, claim_id, ready_seq) VALUES ('org/repo', 'dev', 'claim-2', 1);",
    )
    .expect("other target may reuse seq");
}

#[test]
fn git_candidate_identity_is_unique_per_claim_tree_base() {
    let conn = seeded();
    let err = conn
        .execute_batch(
            "INSERT INTO candidates(candidate_id, claim_id, kind, tree_id, base_commit, work_diff_id,
                                    spec_version, lineage_json, created_seq)
             VALUES ('cand-dup', 'claim-1', 'git', 'tree-1', 'base-1', 'wd-other', 1, '{}', 30);",
        )
        .expect_err("same (claim, tree, base) git candidate must be rejected");
    assert_constraint(&err, "UNIQUE constraint failed");
}

// ---- CHECK ----

#[test]
fn judgement_adopted_requires_answer_with_key() {
    let conn = seeded();
    let err = conn
        .execute_batch(
            "INSERT INTO judgements(judgment_id, claim_id, point, request_json, reply_kind, outcome, created_seq)
             VALUES ('j-bad', 'claim-1', 'claim_or_skip', '{}', 'unavailable', 'adopted', 31);",
        )
        .expect_err("adopted without answer must be rejected");
    assert_eq!(
        err.sqlite_error_code(),
        Some(ErrorCode::ConstraintViolation)
    );
    assert!(
        err.to_string().contains("CHECK constraint failed"),
        "got: {err}"
    );
}

#[test]
fn reject_claim_requires_non_blank_reason() {
    let conn = seeded();
    let err = conn
        .execute_batch(
            r#"INSERT INTO claims(claim_id, root_claim_id, repo, target_branch, spec_id, spec_version,
                                  workflow_identity, authorization_version, created_seq,
                                  closure_kind, closure_json, closure_seq)
               VALUES ('claim-r1', 'claim-r1', 'org/repo', 'main', 'spec-1', 1, 'wf-1', 1, 40,
                       'reject', '{"reason":"   "}', 41);"#,
        )
        .expect_err("blank reason must be rejected");
    assert_constraint(&err, "CHECK constraint failed");
}

#[test]
fn reject_claim_without_reason_key_is_rejected() {
    let conn = seeded();
    let err = conn
        .execute_batch(
            r#"INSERT INTO claims(claim_id, root_claim_id, repo, target_branch, spec_id, spec_version,
                                  workflow_identity, authorization_version, created_seq,
                                  closure_kind, closure_json, closure_seq)
               VALUES ('claim-r2', 'claim-r2', 'org/repo', 'main', 'spec-1', 1, 'wf-1', 1, 40,
                       'reject', '{}', 41);"#,
        )
        .expect_err("reject without reason key must be rejected");
    assert_constraint(&err, "CHECK constraint failed");
}

#[test]
fn reject_decision_without_reason_key_is_rejected() {
    let conn = seeded();
    let err = conn
        .execute_batch(
            "INSERT INTO decisions(decision_id, claim_id, kind, content_json, created_seq)
             VALUES ('dec-r', 'claim-1', 'reject', '{}', 42);",
        )
        .expect_err("reject decision without reason must be rejected");
    assert_constraint(&err, "CHECK constraint failed");
}

// ---- P4：derived approval ----

#[test]
fn derived_approval_with_all_six_bindings_is_accepted() {
    let conn = seeded();
    conn.execute_batch(P4_SETUP).expect("p4 setup");
    let sql = derived_insert(
        &q("dec-final"),
        &q("cand-conf"),
        &q(DIGEST64),
        &q("ev-1"),
        &q("j-conf"),
        "1",
    );
    conn.execute_batch(&sql)
        .expect("valid derived approval must be accepted");
    let n: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM decisions WHERE kind = 'derived_approval'",
            [],
            |r| r.get(0),
        )
        .expect("count");
    assert_eq!(n, 1);
}

#[test]
fn derived_approval_missing_any_binding_is_rejected() {
    // 六欄各省略一次；CHECK 或 P4 trigger 任一擋下即可，但必須是 ConstraintViolation。
    let cases: &[(&str, String)] = &[
        (
            "original_decision_id",
            derived_insert(
                "NULL",
                &q("cand-conf"),
                &q(DIGEST64),
                &q("ev-1"),
                &q("j-conf"),
                "1",
            ),
        ),
        (
            "source_candidate_id",
            derived_insert(
                &q("dec-final"),
                "NULL",
                &q(DIGEST64),
                &q("ev-1"),
                &q("j-conf"),
                "1",
            ),
        ),
        (
            "resolution_diff_digest",
            derived_insert(
                &q("dec-final"),
                &q("cand-conf"),
                "NULL",
                &q("ev-1"),
                &q("j-conf"),
                "1",
            ),
        ),
        (
            "reviewer_evidence_id",
            derived_insert(
                &q("dec-final"),
                &q("cand-conf"),
                &q(DIGEST64),
                "NULL",
                &q("j-conf"),
                "1",
            ),
        ),
        (
            "judgment_id",
            derived_insert(
                &q("dec-final"),
                &q("cand-conf"),
                &q(DIGEST64),
                &q("ev-1"),
                "NULL",
                "1",
            ),
        ),
        (
            "authorization_version",
            derived_insert(
                &q("dec-final"),
                &q("cand-conf"),
                &q(DIGEST64),
                &q("ev-1"),
                &q("j-conf"),
                "NULL",
            ),
        ),
    ];
    for (missing, sql) in cases {
        let conn = seeded();
        conn.execute_batch(P4_SETUP).expect("p4 setup");
        let err = conn
            .execute_batch(sql)
            .expect_err(&format!("missing {missing} must be rejected"));
        assert_eq!(
            err.sqlite_error_code(),
            Some(ErrorCode::ConstraintViolation),
            "missing {missing}: {err}"
        );
        let msg = err.to_string();
        assert!(
            msg.contains("CHECK constraint failed") || msg.contains("P4:"),
            "missing {missing}: unexpected message {msg}"
        );
    }
}

#[test]
fn empty_resolution_diff_digest_is_rejected() {
    let conn = seeded();
    conn.execute_batch(P4_SETUP).expect("p4 setup");
    let sql = derived_insert(
        &q("dec-final"),
        &q("cand-conf"),
        &q(""),
        &q("ev-1"),
        &q("j-conf"),
        "1",
    );
    let err = conn
        .execute_batch(&sql)
        .expect_err("empty digest must be rejected");
    assert_constraint(&err, "CHECK constraint failed");
}

#[test]
fn derived_approval_requires_adopted_conflict_scope_judgment() {
    for judgment in ["j-fb", "j-other"] {
        let conn = seeded();
        conn.execute_batch(P4_SETUP).expect("p4 setup");
        let sql = derived_insert(
            &q("dec-final"),
            &q("cand-conf"),
            &q(DIGEST64),
            &q("ev-1"),
            &q(judgment),
            "1",
        );
        let err = conn.execute_batch(&sql).expect_err(&format!(
            "judgment {judgment} must not bind a derived approval"
        ));
        assert_constraint(
            &err,
            "P4: derived approval 必須綁已採用的 conflict_resolution_scope 判斷",
        );
    }
}

#[test]
fn derived_approval_source_must_be_conflict_resolution_child() {
    let conn = seeded();
    conn.execute_batch(P4_SETUP).expect("p4 setup");
    // cand-1 是 builder origin，不是 conflict_resolution 子代。
    let sql = derived_insert(
        &q("dec-final"),
        &q("cand-1"),
        &q(DIGEST64),
        &q("ev-1"),
        &q("j-conf"),
        "1",
    );
    let err = conn
        .execute_batch(&sql)
        .expect_err("non conflict-resolution source must be rejected");
    assert_constraint(
        &err,
        "P4: derived approval 的 source candidate 必須是 conflict resolution 子代",
    );
}
