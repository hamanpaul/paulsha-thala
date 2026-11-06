//! 約束測試（規格 §5、§11 C `constraints.rs`）：UNIQUE、CHECK、P4 insert trigger。

mod common;

use std::collections::BTreeSet;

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
fn s15_notification_event_id_unique_across_transactions() {
    let conn = seeded();
    let index_exists: i64 = conn
        .query_row(
            "SELECT count(*) FROM sqlite_master WHERE type = 'index' AND name = 'notifications_event_id_unique'",
            [],
            |row| row.get(0),
        )
        .expect("query event id index");
    assert_eq!(index_exists, 1, "named event id unique index is present");
    conn.execute_batch(
        "INSERT INTO notifications(claim_id, kind, cursor_seq, event_id, created_at_core)
         VALUES ('claim-1', 'snapshot_changed', 20, 'event-unique', 20);",
    )
    .expect("first event id");
    let err = conn
        .execute_batch(
            "INSERT INTO notifications(claim_id, kind, cursor_seq, event_id, created_at_core)
             VALUES ('claim-1', 'snapshot_changed', 21, 'event-unique', 21);",
        )
        .expect_err("duplicate non-null event id must be rejected");
    assert_constraint(&err, "UNIQUE constraint failed: notifications.event_id");

    let missing_event_id = conn
        .execute(
            "INSERT INTO notifications(claim_id, kind, cursor_seq, event_id, created_at_core)
             VALUES ('claim-1', 'snapshot_changed', 22, NULL, 22)",
            [],
        )
        .expect_err("new notifications require an event id");
    assert_constraint(
        &missing_event_id,
        "V7: notification kind 不在清單或缺 event_id／created_at_core",
    );
}

#[test]
fn job_result_isolation_check_accepts_only_declared_values() {
    let conn = seeded();
    let err = conn
        .execute(
            "INSERT INTO job_results(job_id, attempt, result_seq, binding_json, outcome, acceptance, isolation)
             VALUES ('job-1', 1, 20, '{}', 'completed', 'applied', 'shared_uid');",
            [],
        )
        .expect_err("unknown isolation mode must be rejected");
    assert_constraint(&err, "CHECK constraint failed");
    conn.execute_batch(
        "INSERT INTO job_results(job_id, attempt, result_seq, binding_json, outcome, acceptance, isolation)
         VALUES ('job-1', 1, 20, '{}', 'completed', 'applied', 'uid_separated');",
    )
    .expect("declared isolation mode is accepted");
}

#[test]
fn process_tree_exits_rejects_null_reason_foreign_instance_and_manual_origin() {
    for reason in ["NULL", "''", "'unknown_reason'"] {
        let conn = seeded();
        conn.execute_batch(
            "UPDATE jobs SET runtime_instance_id = 'runtime-check' WHERE job_id = 'job-1';",
        )
        .expect("runtime identity setup");
        let sql = format!(
            "INSERT INTO process_tree_exits(job_id, attempt, runtime_instance_id, origin, reason, observed_seq)
             VALUES ('job-1', 1, 'runtime-check', 'daemon', {reason}, 20);"
        );
        let err = conn
            .execute_batch(&sql)
            .expect_err("daemon reason must be non-empty and from the declared set");
        assert_constraint(
            &err,
            if reason == "NULL" {
                "NOT NULL constraint failed: process_tree_exits.reason"
            } else {
                "CHECK constraint failed"
            },
        );
    }

    let conn = seeded();
    conn.execute_batch(
        "UPDATE jobs SET runtime_instance_id = 'runtime-expected' WHERE job_id = 'job-1';",
    )
    .expect("runtime identity setup");
    let foreign = conn
        .execute(
            "INSERT INTO process_tree_exits(job_id, attempt, runtime_instance_id, origin, reason, observed_seq)
             VALUES ('job-1', 1, 'runtime-foreign', 'daemon', 'tree_exited', 20)",
            [],
        )
        .expect_err("exit must identify the job's runtime instance");
    assert_constraint(
        &foreign,
        "C8: 未 launch 或 runtime instance 不符的 job 不能有退出紀錄",
    );

    let manual = seeded();
    manual
        .execute_batch(
            "UPDATE jobs SET runtime_instance_id = 'runtime-manual' WHERE job_id = 'job-1';",
        )
        .expect("manual runtime identity setup");
    let manual_origin = manual
        .execute(
            "INSERT INTO process_tree_exits(job_id, attempt, runtime_instance_id, origin, reason, observed_seq)
             VALUES ('job-1', 1, 'runtime-manual', 'manual_recovery', 'tree_exited', 20)",
            [],
        )
        .expect_err("manual origin is no longer permitted");
    assert_constraint(&manual_origin, "CHECK constraint failed");

    for reason in ["tree_exited", "runtime_instance_changed"] {
        let conn = seeded();
        conn.execute_batch(
            "UPDATE jobs SET runtime_instance_id = 'runtime-valid' WHERE job_id = 'job-1';",
        )
        .expect("runtime identity setup");
        conn.execute(
            "INSERT INTO process_tree_exits(job_id, attempt, runtime_instance_id, origin, reason, observed_seq)
             VALUES ('job-1', 1, 'runtime-valid', 'daemon', ?1, 20)",
            [reason],
        )
        .unwrap_or_else(|error| panic!("declared daemon reason {reason} must be accepted: {error}"));
    }
}

#[test]
fn scan_freshness_enforces_kind_check_and_observed_not_null() {
    let conn = seeded();
    conn.execute(
        "INSERT INTO scan_freshness(kind, observed_unix) VALUES ('skill_list', 42)",
        [],
    )
    .expect("declared scan kind and timestamp are accepted");

    let bad_kind = conn
        .execute(
            "INSERT INTO scan_freshness(kind, observed_unix) VALUES ('quota', 43)",
            [],
        )
        .expect_err("unknown scan kind must be rejected");
    assert_constraint(&bad_kind, "CHECK constraint failed");

    let missing_observed = conn
        .execute(
            "INSERT INTO scan_freshness(kind, observed_unix) VALUES ('skill_list', NULL)",
            [],
        )
        .expect_err("scan freshness requires an observation time");
    assert_constraint(&missing_observed, "NOT NULL constraint failed");
}

#[test]
fn runtime_instances_source_check_accepts_only_declared_values() {
    let conn = seeded();
    let err = conn
        .execute(
            "INSERT INTO runtime_instances(runtime_instance_id, source, epoch, created_unix, created_seq)
             VALUES ('runtime-invalid', 'unknown', 'epoch-a', 10, 20)",
            [],
        )
        .expect_err("unknown runtime instance source must be rejected");
    assert_constraint(&err, "CHECK constraint failed");

    for source in ["injected", "boot_epoch"] {
        conn.execute(
            "INSERT INTO runtime_instances(runtime_instance_id, source, epoch, created_unix, created_seq)
             VALUES (?1, ?2, 'epoch-a', 10, 20)",
            [format!("runtime-{source}"), source.to_string()],
        )
        .unwrap_or_else(|error| panic!("declared runtime source {source} must be accepted: {error}"));
    }
}

#[test]
fn job_cancel_requests_reason_kind_and_origin_checks_reject_unknown_values() {
    for (reason_kind, origin) in [("unknown", "core"), ("timeout", "unknown")] {
        let conn = seeded();
        let err = conn
            .execute(
                "INSERT INTO job_cancel_requests(job_id, attempt, reason_kind, detail, origin, requested_seq)
                 VALUES ('job-1', 1, ?1, 'cancel requested', ?2, 20)",
                [reason_kind, origin],
            )
            .expect_err("unknown cancel reason kind or origin must be rejected");
        assert_constraint(&err, "CHECK constraint failed");
    }

    let conn = seeded();
    conn.execute(
        "INSERT INTO job_cancel_requests(job_id, attempt, reason_kind, detail, origin, requested_seq)
         VALUES ('job-1', 1, 'timeout', 'cancel requested', 'manual_recovery', 20)",
        [],
    )
    .expect("declared cancel reason kind and origin are accepted");
}

#[test]
fn answer_requests_outcome_check_rejects_unknown_value_and_accepts_null_or_known_values() {
    let conn = seeded();
    let err = conn
        .execute(
            "INSERT INTO answer_requests(request_id, claim_id, question_json, answer_json, origin, requested_seq, outcome)
             VALUES ('answer-invalid', 'claim-1', '{}', '{}', 'main_agent_cli', 20, 'unknown')",
            [],
        )
        .expect_err("unknown answer outcome must be rejected");
    assert_constraint(&err, "CHECK constraint failed");

    conn.execute_batch(
        "INSERT INTO answer_requests(request_id, claim_id, question_json, answer_json, origin, requested_seq, outcome)
         VALUES ('answer-null', 'claim-1', '{}', '{}', 'main_agent_cli', 20, NULL);
         INSERT INTO answer_requests(request_id, claim_id, question_json, answer_json, origin, requested_seq, outcome)
         VALUES ('answer-applied', 'claim-1', '{}', '{}', 'main_agent_cli', 21, 'applied');
         INSERT INTO answer_requests(request_id, claim_id, question_json, answer_json, origin, requested_seq, outcome)
         VALUES ('answer-question-not-open', 'claim-1', '{}', '{}', 'manual_recovery', 22, 'question_not_open');
         INSERT INTO answer_requests(request_id, claim_id, question_json, answer_json, origin, requested_seq, outcome)
         VALUES ('answer-not-applicable', 'claim-1', '{}', '{}', 'manual_recovery', 23, 'answer_not_applicable');
         INSERT INTO answer_requests(request_id, claim_id, question_json, answer_json, origin, requested_seq, outcome)
         VALUES ('answer-unsupported', 'claim-1', '{}', '{}', 'main_agent_cli', 24, 'unsupported');
         INSERT INTO answer_requests(request_id, claim_id, question_json, answer_json, origin, requested_seq, outcome)
         VALUES ('answer-claim-closed', 'claim-1', '{}', '{}', 'main_agent_cli', 25, 'claim_closed');",
    )
    .expect("NULL and declared answer outcomes are accepted");
}

#[test]
fn worktree_cleanup_failure_checks_attempt_and_reason() {
    let conn = seeded();
    conn.execute_batch(
        "INSERT INTO worktrees(worktree_id, job_id, attempt, claim_id, path, created_seq, deleted_seq)
         VALUES ('wt-cleanup-check', 'job-1', 1, 'claim-1', '/tmp/wt-cleanup-check', 20, 21);",
    )
    .expect("deleted worktree setup");
    for sql in [
        "INSERT INTO worktree_cleanup_failures(worktree_id, attempt_no, reason, observed_seq)
         VALUES ('wt-cleanup-check', 0, 'remove failed', 22);",
        "INSERT INTO worktree_cleanup_failures(worktree_id, attempt_no, reason, observed_seq)
         VALUES ('wt-cleanup-check', 1, '', 22);",
    ] {
        let err = conn
            .execute_batch(sql)
            .expect_err("invalid cleanup observation must fail its CHECK");
        assert_constraint(&err, "CHECK constraint failed");
    }
    conn.execute_batch(
        "INSERT INTO worktree_cleanup_failures(worktree_id, attempt_no, reason, observed_seq)
         VALUES ('wt-cleanup-check', 1, 'remove failed', 22);",
    )
    .expect("valid cleanup observation is accepted");
}

#[test]
fn process_tree_exits_requires_launched_job() {
    let conn = seeded();
    let err = conn
        .execute(
            "INSERT INTO process_tree_exits(job_id, attempt, runtime_instance_id, origin, reason, observed_seq)
             VALUES ('job-1', 1, 'runtime-unlaunched', 'daemon', 'tree_exited', 20)",
            [],
        )
        .expect_err("unlaunched job cannot have an exit record");
    assert_constraint(
        &err,
        "C8: 未 launch 或 runtime instance 不符的 job 不能有退出紀錄",
    );
}

#[test]
fn notifications_kind_known_requires_known_kind_and_event_metadata() {
    let conn = seeded();
    for (kind, event_id, created_at_core) in [
        ("unknown_kind", "'event-1'", "20"),
        ("snapshot_changed", "NULL", "20"),
        ("snapshot_changed", "'event-3'", "NULL"),
    ] {
        let sql = format!(
            "INSERT INTO notifications(claim_id, kind, cursor_seq, event_id, created_at_core)
             VALUES ('claim-1', '{kind}', 20, {event_id}, {created_at_core});"
        );
        let err = conn
            .execute_batch(&sql)
            .expect_err("notification kind and event metadata are required");
        assert_constraint(
            &err,
            "V7: notification kind 不在清單或缺 event_id／created_at_core",
        );
    }
    conn.execute(
        "INSERT INTO notifications(claim_id, kind, cursor_seq, event_id, created_at_core)
         VALUES ('claim-1', 'snapshot_changed', 20, 'valid-event', 20)",
        [],
    )
    .expect("declared notification kind with metadata is accepted");
}

#[test]
fn worktree_cleanup_failure_requires_deleted_worktree() {
    let conn = seeded();
    conn.execute_batch(
        "INSERT INTO worktrees(worktree_id, job_id, attempt, claim_id, path, created_seq)
         VALUES ('wt-cleanup-pending', 'job-1', 1, 'claim-1', '/tmp/wt-cleanup-pending', 20);",
    )
    .expect("live worktree setup");
    let err = conn
        .execute(
            "INSERT INTO worktree_cleanup_failures(worktree_id, attempt_no, reason, observed_seq)
             VALUES ('wt-cleanup-pending', 1, 'remove failed', 21)",
            [],
        )
        .expect_err("cleanup failure requires deleted_seq");
    assert_constraint(
        &err,
        "S8: 只有已記 deleted 的 worktree 才有實體刪除失敗紀錄",
    );
}

#[test]
fn decisions_origin_known_accepts_only_declared_origins() {
    let conn = seeded();
    let err = conn
        .execute(
            "INSERT INTO decisions(decision_id, claim_id, kind, content_json, origin, created_seq)
             VALUES ('decision-origin-bad', 'claim-1', 'final_approval', '{}', 'unknown', 20)",
            [],
        )
        .expect_err("unknown decision origin must be rejected");
    assert_constraint(&err, "Q-23: decision origin 不在清單");
    conn.execute_batch(
        "INSERT INTO decisions(decision_id, claim_id, kind, content_json, origin, created_seq)
         VALUES ('decision-origin-good', 'claim-1', 'blocked_resolved', '{}', 'manual_recovery', 21);",
    )
    .expect("declared decision origin is accepted");
}

#[test]
fn git_operations_child_candidate_only_for_resync() {
    let conn = seeded();
    let err = conn
        .execute(
            "INSERT INTO git_operations(operation_id, claim_id, kind, child_candidate_id, requested_seq)
             VALUES ('operation-child-bad', 'claim-1', 'archive', 'cand-child', 20)",
            [],
        )
        .expect_err("child candidate is only valid for resync");
    assert_constraint(&err, "m2-adv-08: 只有 resync 可預先指派子代 candidate");
    conn.execute_batch(
        "INSERT INTO git_operations(operation_id, claim_id, kind, expected_source_commit,
                                    expected_target_commit, child_candidate_id, requested_seq)
         VALUES ('operation-child-good', 'claim-1', 'resync', 'source-a', 'target-a', 'cand-child', 21);",
    )
    .expect("resync may identify its child candidate");
}

#[test]
fn git_operation_child_candidate_is_immutable() {
    let conn = seeded();
    conn.execute_batch(
        "INSERT INTO git_operations(operation_id, claim_id, kind, expected_source_commit,
                                    expected_target_commit, child_candidate_id, requested_seq)
         VALUES ('operation-child-immutable', 'claim-1', 'resync', 'source-a', 'target-a', 'cand-child', 20);",
    )
    .expect("resync setup");
    let err = conn
        .execute(
            "UPDATE git_operations SET child_candidate_id = 'cand-other'
             WHERE operation_id = 'operation-child-immutable'",
            [],
        )
        .expect_err("operation child candidate cannot be rewritten");
    assert_constraint(&err, "V1: git 操作請求不可改寫");
}

#[test]
fn evidence_requires_applied_gate_result_on_update() {
    let conn = seeded();
    let err = conn
        .execute(
            "UPDATE evidence SET accepted = 1, accepted_seq = 40 WHERE evidence_id = 'ev-1'",
            [],
        )
        .expect_err("accepted gate evidence needs an applied result");
    assert_constraint(&err, "C4: gate evidence");
}

#[test]
fn evidence_update_guard_accepts_applied_pass_with_zero_exit() {
    let conn = seeded();
    conn.execute(
        "INSERT INTO job_results(job_id, attempt, result_seq, binding_json, outcome, payload_json,
                                 used_skills_json, acceptance, terminal_exit)
         VALUES ('job-1', 1, 39, '{}', 'completed', '{}', '[]', 'applied', 0)",
        [],
    )
    .unwrap();
    conn.execute(
        "UPDATE evidence SET accepted = 1, accepted_seq = 40 WHERE evidence_id = 'ev-1'",
        [],
    )
    .expect("applied completed result with exit zero permits accepted Pass evidence");
}

#[test]
fn evidence_requires_applied_gate_result_on_insert() {
    let conn = seeded();
    let err = conn
        .execute(
            "INSERT INTO evidence(evidence_id, claim_id, subject_kind, subject_id, producer_kind,
                                  gate_identity, origin_job_id, origin_attempt, criteria_json,
                                  required_surfaces_json, verdict, provenance_json, accepted,
                                  created_seq, accepted_seq)
             VALUES ('ev-insert', 'claim-1', 'candidate', 'cand-1', 'gate', 'gate-1',
                     'job-1', 1, '[]', '{}', 'pass', '{}', 1, 40, 41)",
            [],
        )
        .expect_err("accepted gate evidence insert needs an applied result");
    assert_constraint(&err, "C4: gate evidence");
}

#[test]
fn evidence_insert_guard_accepts_applied_pass_with_zero_exit() {
    let conn = seeded();
    conn.execute(
        "INSERT INTO job_results(job_id, attempt, result_seq, binding_json, outcome, payload_json,
                                 used_skills_json, acceptance, terminal_exit)
         VALUES ('job-1', 1, 39, '{}', 'completed', '{}', '[]', 'applied', 0)",
        [],
    )
    .unwrap();
    conn.execute(
        "INSERT INTO evidence(evidence_id, claim_id, subject_kind, subject_id, producer_kind,
                              gate_identity, origin_job_id, origin_attempt, criteria_json,
                              required_surfaces_json, verdict, provenance_json, accepted,
                              created_seq, accepted_seq)
         VALUES ('ev-insert-valid', 'claim-1', 'candidate', 'cand-1', 'gate', 'gate-1',
                 'job-1', 1, '[]', '{}', 'pass', '{}', 1, 40, 41)",
        [],
    )
    .expect("applied completed result with exit zero permits accepted Pass insert");
}

#[test]
fn evidence_fail_with_nonzero_exit_does_not_require_zero_exit() {
    let conn = seeded();
    conn.execute(
        "INSERT INTO job_results(job_id, attempt, result_seq, binding_json, outcome, payload_json,
                                 used_skills_json, acceptance, terminal_exit)
         VALUES ('job-1', 1, 39, '{}', 'completed', '{}', '[]', 'applied', 2)",
        [],
    )
    .unwrap();
    conn.execute(
        "INSERT INTO evidence(evidence_id, claim_id, subject_kind, subject_id, producer_kind,
                              gate_identity, origin_job_id, origin_attempt, criteria_json,
                              required_surfaces_json, verdict, findings_json, provenance_json,
                              accepted, created_seq, accepted_seq)
         VALUES ('ev-insert-fail', 'claim-1', 'candidate', 'cand-1', 'gate', 'gate-1',
                 'job-1', 1, '[]', '{}', 'fail', '[]', '{}', 1, 40, 41)",
        [],
    )
    .expect("non-Pass gate evidence only requires applied completed result");
}

#[test]
fn evidence_pass_requires_terminal_exit_zero() {
    let conn = seeded();
    conn.execute(
        "INSERT INTO job_results(job_id, attempt, result_seq, binding_json, outcome, payload_json,
                                 used_skills_json, acceptance, terminal_exit)
         VALUES ('job-1', 1, 39, '{}', 'completed', '{}', '[]', 'applied', 2)",
        [],
    )
    .unwrap();
    let err = conn
        .execute(
            "UPDATE evidence SET accepted = 1, accepted_seq = 40 WHERE evidence_id = 'ev-1'",
            [],
        )
        .expect_err("Pass evidence requires terminal_exit = 0");
    assert_constraint(&err, "C4: gate evidence");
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

// ---- WP2 schema 0002 ----

const EMPTY_WORK_DIFF: &str = "e6845188b1d2aebdf19d13c1613d7a49b5806a7fe336ec775fa182b36719bbc1";

#[test]
fn jobs_expected_build_must_match_manifest_json() {
    let conn = seeded();
    let err = conn
        .execute_batch(
            r#"INSERT INTO jobs(job_id, attempt, claim_id, stage_id, persona, agent_harness, agent_model, shell,
                                stage_contract_digest, input_manifest_digest, input_manifest_json,
                                skill_list_digest, reservation_id, state, expected_build_id, created_seq)
               VALUES ('job-manifest-null', 1, 'claim-1', 'stage-x', 'builder', 'codex', 'model-x', 'bash',
                       'd-stage', 'd-manifest', '{"expected_build":"build-a"}',
                       'd-skills', 'res-x', 'ready', NULL, 30);"#,
        )
        .expect_err("manifest expected_build cannot be hidden by a NULL mirror");
    assert_constraint(&err, "V4: expected_build_id 必須等於 input manifest 內容");

    let conn = seeded();
    let err = conn
        .execute_batch(
            r#"INSERT INTO jobs(job_id, attempt, claim_id, stage_id, persona, agent_harness, agent_model, shell,
                                stage_contract_digest, input_manifest_digest, input_manifest_json,
                                skill_list_digest, reservation_id, state, expected_build_id, created_seq)
               VALUES ('job-manifest-extra', 1, 'claim-1', 'stage-x', 'builder', 'codex', 'model-x', 'bash',
                       'd-stage', 'd-manifest', '{}',
                       'd-skills', 'res-x', 'ready', 'build-a', 30);"#,
        )
        .expect_err("mirror cannot invent a missing manifest expected_build");
    assert_constraint(&err, "V4: expected_build_id 必須等於 input manifest 內容");

    let conn = seeded();
    conn.execute_batch(
        r#"INSERT INTO jobs(job_id, attempt, claim_id, stage_id, persona, agent_harness, agent_model, shell,
                            stage_contract_digest, input_manifest_digest, input_manifest_json,
                            skill_list_digest, reservation_id, state, expected_build_id, created_seq)
           VALUES ('job-manifest-match', 1, 'claim-1', 'stage-x', 'builder', 'codex', 'model-x', 'bash',
                   'd-stage', 'd-manifest', '{"expected_build":"build-a"}',
                   'd-skills', 'res-x', 'ready', 'build-a', 30);"#,
    )
    .expect("matching expected_build mirror is accepted");
}

#[test]
fn job_results_actual_build_must_match_binding_json() {
    let conn = seeded();
    let err = conn
        .execute_batch(
            r#"INSERT INTO job_results(job_id, attempt, result_seq, binding_json, outcome, acceptance,
                                      actual_build_id, terminal_exit)
               VALUES ('job-1', 1, 1, '{"actual_build":"build-a"}', 'completed', 'applied', 'build-b', 0);"#,
        )
        .expect_err("actual_build_id must mirror result binding");
    assert_constraint(&err, "V4: actual_build_id 必須等於 binding 內容");

    conn.execute_batch(
        r#"INSERT INTO job_results(job_id, attempt, result_seq, binding_json, outcome, acceptance,
                                  actual_build_id, terminal_exit)
           VALUES ('job-1', 1, 2, '{"actual_build":"build-a"}', 'completed', 'applied', 'build-a', 0);"#,
    )
    .expect("matching actual_build mirror is accepted");
}

#[test]
fn job_results_build_id_mismatch_must_be_history_only() {
    let conn = seeded();
    conn.execute_batch(
        r#"INSERT INTO jobs(job_id, attempt, claim_id, stage_id, persona, agent_harness, agent_model, shell,
                            stage_contract_digest, input_manifest_digest, input_manifest_json,
                            skill_list_digest, reservation_id, state, expected_build_id, created_seq)
           VALUES ('job-pinned', 1, 'claim-1', 'stage-x', 'builder', 'codex', 'model-x', 'bash',
                   'd-stage', 'd-manifest', '{"expected_build":"build-a"}',
                   'd-skills', 'res-x', 'ready', 'build-a', 30);"#,
    )
    .expect("job binding setup");
    let err = conn
        .execute_batch(
            r#"INSERT INTO job_results(job_id, attempt, result_seq, binding_json, outcome, acceptance,
                                      mismatch_json, actual_build_id, terminal_exit)
               VALUES ('job-pinned', 1, 1, '{"actual_build":"build-b"}', 'completed', 'applied', NULL, 'build-b', 0);"#,
        )
        .expect_err("a mismatched build must not be applied");
    assert_constraint(&err, "C4: test-target-mismatch 的結果只能留歷史");

    conn.execute_batch(
        r#"INSERT INTO job_results(job_id, attempt, result_seq, binding_json, outcome, acceptance,
                                  mismatch_json, actual_build_id, terminal_exit)
           VALUES ('job-pinned', 1, 2, '{"actual_build":"build-b"}', 'completed', 'history_only', '{"build_id":true}', 'build-b', 0);"#,
    )
    .expect("mismatch with build_id evidence is retained as history");
}

#[test]
fn evidence_candidate_pair_requires_sorted_right() {
    let conn = seeded();
    let err = conn
        .execute_batch(
            r#"INSERT INTO evidence(evidence_id, claim_id, subject_kind, subject_id, subject_right_id,
                                    producer_kind, review_round, origin_job_id, origin_attempt,
                                    criteria_json, required_surfaces_json, verdict, winner_candidate_id,
                                    provenance_json, created_seq)
               VALUES ('ev-pair-bad', 'claim-1', 'candidate_pair', 'cand-z', 'cand-a',
                       'reviewer', 1, 'job-1', 1, '[]', '{}', 'preferred', 'cand-z', '{}', 31);"#,
        )
        .expect_err("candidate pair left must sort before right");
    assert_constraint(&err, "CHECK constraint failed");

    conn.execute_batch(
        r#"INSERT INTO evidence(evidence_id, claim_id, subject_kind, subject_id, subject_right_id,
                                producer_kind, review_round, origin_job_id, origin_attempt,
                                criteria_json, required_surfaces_json, verdict, winner_candidate_id,
                                provenance_json, created_seq)
           VALUES ('ev-pair-ok', 'claim-1', 'candidate_pair', 'cand-a', 'cand-z',
                   'reviewer', 1, 'job-1', 1, '[]', '{}', 'preferred', 'cand-a', '{}', 31);"#,
    )
    .expect("sorted candidate pair is accepted");
}

#[test]
fn evidence_preferred_requires_pair_and_member_winner() {
    let conn = seeded();
    let err = conn
        .execute_batch(
            r#"INSERT INTO evidence(evidence_id, claim_id, subject_kind, subject_id,
                                    producer_kind, review_round, origin_job_id, origin_attempt,
                                    criteria_json, required_surfaces_json, verdict, winner_candidate_id,
                                    provenance_json, created_seq)
               VALUES ('ev-preferred-single', 'claim-1', 'candidate', 'cand-1',
                       'reviewer', 1, 'job-1', 1, '[]', '{}', 'preferred', 'cand-1', '{}', 32);"#,
        )
        .expect_err("preferred verdict is only valid for candidate_pair");
    assert_constraint(&err, "CHECK constraint failed");

    let conn = seeded();
    let err = conn
        .execute_batch(
            r#"INSERT INTO evidence(evidence_id, claim_id, subject_kind, subject_id, subject_right_id,
                                    producer_kind, review_round, origin_job_id, origin_attempt,
                                    criteria_json, required_surfaces_json, verdict, winner_candidate_id,
                                    provenance_json, created_seq)
               VALUES ('ev-preferred-outsider', 'claim-1', 'candidate_pair', 'cand-a', 'cand-z',
                       'reviewer', 1, 'job-1', 1, '[]', '{}', 'preferred', 'cand-x', '{}', 32);"#,
        )
        .expect_err("preferred winner must be a member of the pair");
    assert_constraint(&err, "CHECK constraint failed");
}

#[test]
fn decisions_candidate_not_retained_requires_commit_and_job() {
    let conn = seeded();
    let err = conn
        .execute_batch(
            "INSERT INTO decisions(decision_id, claim_id, kind, content_json, not_retained_commit, created_seq)
             VALUES ('dec-not-retained-bad', 'claim-1', 'candidate_not_retained', '{}', 'commit-a', 33);",
        )
        .expect_err("candidate_not_retained requires commit, job, and attempt");
    assert_constraint(&err, "CHECK constraint failed");

    conn.execute_batch(
        "INSERT INTO decisions(decision_id, claim_id, kind, content_json, not_retained_commit,
                               not_retained_job_id, not_retained_attempt, created_seq)
         VALUES ('dec-not-retained-ok', 'claim-1', 'candidate_not_retained', '{}',
                 'commit-a', 'job-1', 1, 34);",
    )
    .expect("complete not-retained decision is accepted");
}

#[test]
fn decisions_plan_adopted_review_subject_must_be_plan() {
    let conn = seeded();
    conn.execute_batch(
        "INSERT INTO evidence(evidence_id, claim_id, subject_kind, subject_id, producer_kind, review_round,
                             origin_job_id, origin_attempt, criteria_json, required_surfaces_json,
                             verdict, provenance_json, created_seq)
         VALUES ('ev-plan-review', 'claim-1', 'plan', 'plan-1@1', 'reviewer', 1,
                 'job-1', 1, '[]', '{}', 'pass', '{}', 35);
         INSERT INTO decisions(decision_id, claim_id, kind, content_json, reviewer_evidence_id, created_seq)
         VALUES ('dec-plan-review', 'claim-1', 'plan_adopted',
                 '{\"plan_adopted\":{\"plan\":\"plan-1\",\"revision\":1}}', 'ev-plan-review', 36);",
    )
    .expect("review evidence for adopted plan revision is accepted");

    let conn = seeded();
    conn.execute_batch(
        "INSERT INTO evidence(evidence_id, claim_id, subject_kind, subject_id, producer_kind, review_round,
                             origin_job_id, origin_attempt, criteria_json, required_surfaces_json,
                             verdict, provenance_json, created_seq)
         VALUES ('ev-spec-review', 'claim-1', 'spec', 'plan-1@1', 'reviewer', 1,
                 'job-1', 1, '[]', '{}', 'pass', '{}', 35);",
    )
    .expect("spec evidence setup");
    let err = conn
        .execute_batch(
            "INSERT INTO decisions(decision_id, claim_id, kind, content_json, reviewer_evidence_id, created_seq)
             VALUES ('dec-plan-review-bad', 'claim-1', 'plan_adopted',
                     '{\"plan_adopted\":{\"plan\":\"plan-1\",\"revision\":1}}', 'ev-spec-review', 36);",
        )
        .expect_err("plan adoption cannot cite non-plan evidence");
    assert_constraint(
        &err,
        "G13: plan review evidence 必須以被審 plan revision 為 subject",
    );
}

#[test]
fn candidates_acceptance_by_job_xor_operation() {
    let conn = seeded();
    conn.execute_batch(
        "INSERT INTO git_operations(operation_id, claim_id, kind, requested_seq)
         VALUES ('op-accept', 'claim-1', 'archive', 37);",
    )
    .expect("operation setup");
    let err = conn
        .execute_batch(
            "INSERT INTO candidates(candidate_id, claim_id, kind, tree_id, base_commit, work_diff_id,
                                    spec_version, lineage_json, created_seq, accepted_seq,
                                    accepted_job_id, accepted_attempt, acceptance_json, accepted_operation_id)
             VALUES ('cand-accepted-bad', 'claim-1', 'git', 'tree-a', 'base-a', 'wd-a', 1, '{}', 38,
                     39, 'job-1', 1, '{}', 'op-accept');",
        )
        .expect_err("candidate acceptance must be by exactly one job or operation");
    assert_constraint(&err, "CHECK constraint failed");

    conn.execute_batch(
        "INSERT INTO candidates(candidate_id, claim_id, kind, tree_id, base_commit, work_diff_id,
                                spec_version, lineage_json, created_seq, accepted_seq,
                                accepted_operation_id, acceptance_json)
         VALUES ('cand-accepted-op', 'claim-1', 'git', 'tree-b', 'base-a', 'wd-b', 1, '{}', 38,
                 39, 'op-accept', '{}');",
    )
    .expect("acceptance by operation is valid");
}

#[test]
fn candidates_nonempty_work_diff_rejects_empty_touched_paths() {
    let conn = seeded();
    let err = conn
        .execute_batch(
            "INSERT INTO candidates(candidate_id, claim_id, kind, tree_id, base_commit, work_diff_id,
                                    spec_version, lineage_json, created_seq, touched_paths_json)
             VALUES ('cand-fake-empty', 'claim-1', 'git', 'tree-empty', 'base-1', 'wd-nonempty',
                     1, '{}', 40, '[]');",
        )
        .expect_err("nonempty git diff cannot claim zero touched paths");
    assert_constraint(&err, "CHECK constraint failed");

    let empty_diff_sql = format!(
        "INSERT INTO candidates(candidate_id, claim_id, kind, tree_id, base_commit, work_diff_id,
                                spec_version, lineage_json, created_seq, touched_paths_json)
         VALUES ('cand-path-unknown', 'claim-1', 'git', 'tree-null', 'base-1', 'wd-null', 1, '{{}}', 41, NULL);
         INSERT INTO candidates(candidate_id, claim_id, kind, tree_id, base_commit, work_diff_id,
                                spec_version, lineage_json, created_seq, touched_paths_json)
         VALUES ('cand-path-known', 'claim-1', 'git', 'tree-path', 'base-1', 'wd-path', 1, '{{}}', 42, '[\"src/lib.rs\"]');
         INSERT INTO candidates(candidate_id, claim_id, kind, tree_id, base_commit, work_diff_id,
                                spec_version, lineage_json, created_seq, touched_paths_json)
         VALUES ('cand-empty-diff', 'claim-1', 'git', 'tree-noop', 'base-1', '{EMPTY_WORK_DIFF}', 1, '{{}}', 43, '[]');"
    );
    conn.execute_batch(&empty_diff_sql)
        .expect("unknown/nonempty paths and empty diff with [] are accepted");
}

#[test]
fn candidate_edges_accept_archive_kind() {
    let conn = seeded();
    conn.execute_batch(
        "INSERT INTO candidates(candidate_id, claim_id, kind, tree_id, base_commit, work_diff_id,
                                spec_version, lineage_json, created_seq)
         VALUES ('cand-archive', 'claim-1', 'git', 'tree-archive', 'base-1', 'wd-archive', 1, '{}', 44);
         INSERT INTO candidate_edges(parent_candidate_id, child_candidate_id, kind)
         VALUES ('cand-1', 'cand-archive', 'archive');",
    )
    .expect("archive is a valid candidate edge kind");
}

#[test]
fn git_operations_resync_success_requires_result_columns() {
    let conn = seeded();
    let err = conn
        .execute_batch(
            "INSERT INTO git_operations(operation_id, claim_id, kind, expected_source_commit,
                                        expected_target_commit, requested_seq, result_kind, completed_seq)
             VALUES ('op-resync-bad', 'claim-1', 'resync', 'source-a', 'target-a', 45, 'succeeded', 46);",
        )
        .expect_err("successful resync requires result candidate, tree, and work diff");
    assert_constraint(&err, "CHECK constraint failed");

    conn.execute_batch(
        "INSERT INTO git_operations(operation_id, claim_id, kind, expected_source_commit,
                                   expected_target_commit, requested_seq, result_kind, completed_seq,
                                   result_candidate_id, result_tree, result_work_diff_id)
         VALUES ('op-resync-ok', 'claim-1', 'resync', 'source-a', 'target-a', 45, 'succeeded', 46,
                 'cand-1', 'tree-result', 'wd-result');",
    )
    .expect("complete successful resync is accepted");
}

#[test]
fn candidate_refs_name_is_canonical() {
    let conn = seeded();
    conn.execute_batch(
        "INSERT INTO git_operations(operation_id, claim_id, kind, candidate_id,
                                    expected_source_commit, expected_result_kind,
                                    expected_result_id, requested_seq)
         VALUES ('op-ref', 'claim-1', 'create_candidate_ref', 'cand-1',
                 'base-1', 'result_tree', 'tree-1', 47);",
    )
    .expect("operation setup");
    let err = conn
        .execute_batch(
            "INSERT INTO candidate_refs(ref_name, claim_id, candidate_id, created_by)
             VALUES ('refs/thala/candidates/wrong/cand-1', 'claim-1', 'cand-1', 'op-ref');",
        )
        .expect_err("candidate ref name must embed claim and candidate ids");
    assert_constraint(&err, "CHECK constraint failed");

    conn.execute_batch(
        "INSERT INTO candidate_refs(ref_name, claim_id, candidate_id, created_by)
         VALUES ('refs/thala/candidates/claim-1/cand-1', 'claim-1', 'cand-1', 'op-ref');",
    )
    .expect("canonical candidate ref is accepted");
}

#[test]
fn worktree_events_deleted_requires_preserved() {
    let conn = seeded();
    conn.execute_batch(
        "INSERT INTO candidates(candidate_id, claim_id, kind, tree_id, base_commit, work_diff_id,
                                spec_version, lineage_json, created_seq, accepted_seq,
                                accepted_job_id, accepted_attempt, acceptance_json)
         VALUES ('cand-worktree', 'claim-1', 'git', 'tree-worktree', 'base-1', 'wd-worktree', 1, '{}', 48,
                 49, 'job-1', 1, '{}');
         INSERT INTO worktrees(worktree_id, job_id, attempt, claim_id, path, created_seq)
         VALUES ('wt-delete', 'job-1', 1, 'claim-1', '/tmp/worktree', 50);",
    )
    .expect("accepted candidate and worktree setup");
    let err = conn
        .execute_batch(
            "INSERT INTO worktree_events(worktree_id, seq, kind) VALUES ('wt-delete', 51, 'deleted');",
        )
        .expect_err("accepted candidate must be retained before worktree deletion");
    assert_constraint(
        &err,
        "V1: 已接受 candidate 須先以 candidate ref 保留再刪 worktree",
    );
}

#[test]
fn worktree_events_deleted_rejects_not_retained_for_accepted_candidate() {
    let conn = seeded();
    let err = conn.execute_batch(
        "INSERT INTO candidates(candidate_id, claim_id, kind, tree_id, base_commit, work_diff_id,
                                spec_version, lineage_json, created_seq, accepted_seq,
                                accepted_job_id, accepted_attempt, acceptance_json)
         VALUES ('cand-worktree', 'claim-1', 'git', 'tree-worktree', 'base-1', 'wd-worktree', 1, '{}', 48,
                 49, 'job-1', 1, '{}');
         INSERT INTO worktrees(worktree_id, job_id, attempt, claim_id, path, created_seq)
         VALUES ('wt-delete', 'job-1', 1, 'claim-1', '/tmp/worktree', 50);
         INSERT INTO decisions(decision_id, claim_id, kind, content_json, not_retained_commit,
                               not_retained_job_id, not_retained_attempt, created_seq)
         VALUES ('dec-not-retained', 'claim-1', 'candidate_not_retained', '{}',
                 'commit-a', 'job-1', 1, 51);
         INSERT INTO worktree_events(worktree_id, seq, kind) VALUES ('wt-delete', 52, 'deleted');",
    ).expect_err("CandidateNotRetained cannot substitute for an accepted candidate ref");
    assert_constraint(&err, "V1: 已接受 candidate 不可記錄 CandidateNotRetained");
}

#[test]
fn worktree_events_deleted_requires_ref_even_with_prior_not_retained_decision() {
    let conn = seeded();
    let err = conn.execute_batch(
        "INSERT INTO decisions(decision_id, claim_id, kind, content_json, not_retained_commit,
                               not_retained_job_id, not_retained_attempt, created_seq)
         VALUES ('dec-not-retained', 'claim-1', 'candidate_not_retained', '{}',
                 'commit-a', 'job-1', 1, 47);
         INSERT INTO candidates(candidate_id, claim_id, kind, tree_id, base_commit, work_diff_id,
                                spec_version, lineage_json, created_seq, accepted_seq,
                                accepted_job_id, accepted_attempt, acceptance_json)
         VALUES ('cand-worktree', 'claim-1', 'git', 'tree-worktree', 'base-1', 'wd-worktree', 1, '{}', 48,
                 49, 'job-1', 1, '{}');
         INSERT INTO worktrees(worktree_id, job_id, attempt, claim_id, path, created_seq)
         VALUES ('wt-delete', 'job-1', 1, 'claim-1', '/tmp/worktree', 50);
         INSERT INTO worktree_events(worktree_id, seq, kind) VALUES ('wt-delete', 51, 'deleted');",
    )
    .expect_err("a prior CandidateNotRetained decision cannot preserve an accepted candidate");
    assert_constraint(
        &err,
        "V1: 已接受 candidate 須先以 candidate ref 保留再刪 worktree",
    );
}

#[test]
fn worktree_events_deleted_allowed_with_not_retained_decision_without_accepted_output() {
    let conn = seeded();
    conn.execute_batch(
        "INSERT INTO worktrees(worktree_id, job_id, attempt, claim_id, path, created_seq)
         VALUES ('wt-delete', 'job-1', 1, 'claim-1', '/tmp/worktree', 50);
         INSERT INTO decisions(decision_id, claim_id, kind, content_json, not_retained_commit,
                               not_retained_job_id, not_retained_attempt, created_seq)
         VALUES ('dec-not-retained', 'claim-1', 'candidate_not_retained', '{}',
                 'commit-a', 'job-1', 1, 51);
         INSERT INTO worktree_events(worktree_id, seq, kind) VALUES ('wt-delete', 52, 'deleted');",
    )
    .expect("unaccepted output can be explicitly not retained before deletion");
}

#[test]
fn create_candidate_ref_requires_candidate_source_and_result_tree() {
    let conn = seeded();
    let missing_candidate = conn
        .execute(
            "INSERT INTO git_operations(operation_id, claim_id, kind, expected_source_commit,
                                        expected_result_kind, expected_result_id, requested_seq)
             VALUES ('op-ref-missing-candidate', 'claim-1', 'create_candidate_ref', 'commit-a',
                    'result_tree', 'tree-a', 60)",
            [],
        )
        .expect_err("CreateCandidateRef must identify its candidate");
    assert_constraint(
        &missing_candidate,
        "M2: create_candidate_ref 須綁 candidate、source commit 與 result tree",
    );

    conn.execute_batch(
        "INSERT INTO candidates(candidate_id, claim_id, kind, tree_id, base_commit, work_diff_id,
                                spec_version, lineage_json, created_seq)
         VALUES ('cand-ref', 'claim-1', 'git', 'tree-a', 'base-a', 'wd-a', 1, '{}', 61);",
    )
    .unwrap();
    let missing_tree = conn
        .execute(
            "INSERT INTO git_operations(operation_id, claim_id, kind, candidate_id,
                                        expected_source_commit, requested_seq)
             VALUES ('op-ref-missing-tree', 'claim-1', 'create_candidate_ref', 'cand-ref',
                    'commit-a', 62)",
            [],
        )
        .expect_err("CreateCandidateRef must include expected result tree");
    assert_constraint(
        &missing_tree,
        "M2: create_candidate_ref 須綁 candidate、source commit 與 result tree",
    );

    let missing_source = conn
        .execute(
            "INSERT INTO git_operations(operation_id, claim_id, kind, candidate_id,
                                        expected_result_kind, expected_result_id, requested_seq)
             VALUES ('op-ref-missing-source', 'claim-1', 'create_candidate_ref', 'cand-ref',
                    'result_tree', 'tree-a', 63)",
            [],
        )
        .expect_err("CreateCandidateRef must include expected source commit");
    assert_constraint(
        &missing_source,
        "M2: create_candidate_ref 須綁 candidate、source commit 與 result tree",
    );

    let empty_source = conn
        .execute(
            "INSERT INTO git_operations(operation_id, claim_id, kind, candidate_id,
                                        expected_source_commit, expected_result_kind,
                                        expected_result_id, requested_seq)
             VALUES ('op-ref-empty-source', 'claim-1', 'create_candidate_ref', 'cand-ref',
                    '  ', 'result_tree', 'tree-a', 64)",
            [],
        )
        .expect_err("CreateCandidateRef source commit must be nonblank");
    assert_constraint(
        &empty_source,
        "M2: create_candidate_ref 須綁 candidate、source commit 與 result tree",
    );

    let wrong_result_kind = conn
        .execute(
            "INSERT INTO git_operations(operation_id, claim_id, kind, candidate_id,
                                        expected_source_commit, expected_result_kind,
                                        expected_result_id, requested_seq)
             VALUES ('op-ref-wrong-result-kind', 'claim-1', 'create_candidate_ref', 'cand-ref',
                    'commit-a', 'merge_commit', 'tree-a', 65)",
            [],
        )
        .expect_err("CreateCandidateRef expected result kind must be result_tree");
    assert_constraint(
        &wrong_result_kind,
        "M2: create_candidate_ref 須綁 candidate、source commit 與 result tree",
    );

    let wrong_candidate_tree = conn
        .execute(
            "INSERT INTO git_operations(operation_id, claim_id, kind, candidate_id,
                                        expected_source_commit, expected_result_kind,
                                        expected_result_id, requested_seq)
             VALUES ('op-ref-wrong-candidate-tree', 'claim-1', 'create_candidate_ref', 'cand-ref',
                    'commit-a', 'result_tree', 'other-tree', 66)",
            [],
        )
        .expect_err("CreateCandidateRef result tree must match candidate identity");
    assert_constraint(
        &wrong_candidate_tree,
        "M2: create_candidate_ref 須綁 candidate、source commit 與 result tree",
    );
}

#[test]
fn worktree_events_created_requires_intended() {
    let conn = seeded();
    conn.execute_batch(
        "INSERT INTO worktrees(worktree_id, job_id, attempt, claim_id, path, created_seq)
         VALUES ('wt-created', 'job-1', 1, 'claim-1', '/tmp/worktree', 53);",
    )
    .expect("worktree setup");
    let err = conn
        .execute_batch(
            "INSERT INTO worktree_events(worktree_id, seq, kind) VALUES ('wt-created', 54, 'created');",
        )
        .expect_err("created event requires intended event");
    assert_constraint(&err, "V1: worktree 須先登記建立意圖");
}

#[test]
fn worktree_path_reusable_after_deleted() {
    let conn = seeded();
    conn.execute_batch(
        r#"INSERT INTO jobs(job_id, attempt, claim_id, stage_id, persona, agent_harness, agent_model, shell,
                            stage_contract_digest, input_manifest_digest, input_manifest_json,
                            skill_list_digest, reservation_id, state, created_seq)
           VALUES ('job-2', 1, 'claim-1', 'stage-y', 'builder', 'codex', 'model-x', 'bash',
                   'd-stage', 'd-manifest', '{}', 'd-skills', 'res-y', 'ready', 55);
           INSERT INTO worktrees(worktree_id, job_id, attempt, claim_id, path, created_seq)
           VALUES ('wt-old', 'job-1', 1, 'claim-1', '/tmp/reusable', 56);
           INSERT INTO worktree_events(worktree_id, seq, kind) VALUES ('wt-old', 1, 'intended');
           INSERT INTO worktree_events(worktree_id, seq, kind) VALUES ('wt-old', 2, 'created');
           -- §13.8 m2-adv-34：builder worktree 無已接受產出，刪除前須有 CandidateNotRetained（輸入補齊，期望不變）
           INSERT INTO decisions(decision_id, claim_id, kind, content_json, not_retained_commit,
                                 not_retained_job_id, not_retained_attempt, created_seq)
           VALUES ('dec-reuse-not-retained', 'claim-1', 'candidate_not_retained', '{}',
                   'commit-a', 'job-1', 1, 56);
           INSERT INTO worktree_events(worktree_id, seq, kind) VALUES ('wt-old', 3, 'deleted');
           UPDATE worktrees SET deleted_seq = 3 WHERE worktree_id = 'wt-old';
           INSERT INTO worktrees(worktree_id, job_id, attempt, claim_id, path, created_seq)
           VALUES ('wt-new', 'job-2', 1, 'claim-1', '/tmp/reusable', 57);"#,
    )
    .expect("path becomes reusable after deleted_seq is recorded");
}

#[test]
fn gates_how_to_execute_nonempty() {
    let conn = seeded();
    let err = conn
        .execute_batch(
            "INSERT INTO gates(gate_id, revision, how_to_execute, required_environment,
                               evidence_surfaces_json, source_commit, content_digest, created_seq)
             VALUES ('gate-empty', 1, '  ', '{}', '[\"test\"]', 'commit-a',
                     '0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef', 58);",
        )
        .expect_err("how_to_execute must be nonblank");
    assert_constraint(&err, "CHECK constraint failed");
}

#[test]
fn gates_ship_required_requires_implementation_paths() {
    let conn = seeded();
    let err = conn
        .execute_batch(
            "INSERT INTO gates(gate_id, revision, how_to_execute, required_environment,
                               evidence_surfaces_json, ship_required, implementation_paths_json,
                               source_commit, content_digest, created_seq)
             VALUES ('gate-ship', 1, 'cargo test', '{}', '[\"test\"]', 1, '[]', 'commit-a',
                     '0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef', 59);",
        )
        .expect_err("ship-required gate must name implementation paths");
    assert_constraint(&err, "CHECK constraint failed");
}

fn insert_accepted_review_evidence(conn: &rusqlite::Connection, evidence_id: &str) {
    conn.execute(
        "INSERT INTO evidence(evidence_id, claim_id, subject_kind, subject_id, producer_kind,
                             review_round, origin_job_id, origin_attempt, criteria_json,
                             required_surfaces_json, verdict, provenance_json, accepted,
                             created_seq, accepted_seq)
         VALUES (?1, 'claim-1', 'candidate', 'cand-1', 'reviewer', 1, 'job-1', 1, '[]',
                 '{}', 'pass', '{}', 1, 60, 61)",
        [evidence_id],
    )
    .expect("accepted review evidence setup");
}

#[test]
fn jobs_binding_columns_reject_update_after_evidence_accept() {
    let conn = seeded();
    insert_accepted_review_evidence(&conn, "accepted-review-contract-lock");

    let err = conn
        .execute(
            "UPDATE jobs SET stage_contract_digest = 'accepted-review-contract-lock' WHERE job_id = 'job-1' AND attempt = 1",
            [],
        )
        .expect_err("accepted evidence does not permit contract replacement");
    assert_constraint(&err, "V4: job 綁定欄位不可改寫");

    let err = conn
        .execute(
            "UPDATE jobs SET input_manifest_digest = 'accepted-review-contract-lock' WHERE job_id = 'job-1' AND attempt = 1",
            [],
        )
        .expect_err("accepted evidence does not permit input replacement");
    assert_constraint(&err, "V4: job 綁定欄位不可改寫");
}

#[test]
fn c2_501_contract_columns_immutable_store() {
    use thala_store::connection::open_in_memory;
    use thala_store::facts::load_claim_facts;
    use thala_testkit::builders::{write_claim_facts_fixture, ClaimFactsBuilder};

    use thala_domain::evidence::EvidenceProducer;
    use thala_domain::evidence::EvidenceVerdict;
    use thala_domain::ids::{BuildId, GateId, JobId, ReservationId, StageId};
    use thala_domain::job::{
        InputManifest, Job, JobOutcome, JobRef, JobResult, JobResultBinding, JobState,
        RuntimeEnvelope, Shell,
    };
    use thala_domain::persona::Persona;
    use thala_domain::plan::StageInput;
    use thala_testkit::builders::reviewer_model;

    for verdict in [
        EvidenceVerdict::Pass,
        EvidenceVerdict::Fail {
            findings: Vec::new(),
        },
    ] {
        let conn = open_in_memory().unwrap();
        let mut input = ClaimFactsBuilder::development_m2()
            .accepted_candidate("c2-501-contract-tree", "T0")
            .build();
        let original_evidence = input
            .evidence
            .iter()
            .find(|evidence| {
                evidence
                    .criteria
                    .contains(&thala_domain::ids::AcceptanceCriterionId::from("AC-1"))
            })
            .expect("#501 fixture includes the original accepted E1")
            .clone();
        let expected_evidence = original_evidence.id.clone();
        input
            .evidence
            .retain(|evidence| evidence.id != expected_evidence);

        let source = input.candidates[0].clone();
        let stage = input
            .plan
            .as_ref()
            .unwrap()
            .stages
            .iter()
            .find(|stage| stage.id == StageId::from("unit-gate"))
            .unwrap()
            .clone();
        assert!(stage
            .inputs
            .iter()
            .any(|stage_input| matches!(stage_input, StageInput::CurrentCandidate)));
        let unit_pin = input
            .plan
            .as_ref()
            .unwrap()
            .gate_pins
            .iter()
            .find(|pin| pin.gate == GateId::from("unit"))
            .unwrap()
            .identity();
        let origin = JobRef {
            job: JobId::from("c2-501-contract-j1"),
            attempt: 1,
        };
        let runtime = RuntimeEnvelope {
            runtime_instance_id: "c2-501-contract-runtime".into(),
            pid: 501,
            process_start_time: 502,
            process_group_id: 503,
            nonce: "c2-501-contract-nonce".into(),
        };
        let manifest = InputManifest {
            skill_list_digest: input.plan.as_ref().unwrap().skill_list_digest,
            required_skill_digests: stage.required_skill_digests.clone(),
            seed_inputs: Default::default(),
            candidate_input: Some(source.id.clone()),
            ship_candidate_input: None,
            memory_bundle: None,
            expected_build: Some(BuildId::of_candidate(&source.identity)),
            child_inputs: Default::default(),
        };
        let job = Job {
            r#ref: origin.clone(),
            claim: input.claim.id.clone(),
            stage: stage.id.clone(),
            persona: Persona::Reviewer,
            agent_model: reviewer_model(),
            shell: Shell::Bash,
            stage_contract_digest: stage.contract_digest(),
            input: manifest.clone(),
            reservation: ReservationId::from("c2-501-contract-reservation"),
            generation: 1,
            state: JobState::Terminal { collected: true },
            last_runtime_envelope: Some(runtime.clone()),
            current: false,
        };
        let contract_before = job.stage_contract_digest.to_string();
        let input_before = job.input.digest().to_string();
        let skills_before = job.input.skill_list_digest.to_string();
        input.jobs.push(job.clone());
        input.pending_results.push(JobResult {
            binding: JobResultBinding {
                job: origin.clone(),
                stage_contract_digest: job.stage_contract_digest,
                input_manifest_digest: manifest.digest(),
                runtime_instance_id: runtime.runtime_instance_id,
                resolved_agent_model: job.agent_model.clone(),
                actual_build: manifest.expected_build,
            },
            outcome: JobOutcome::Completed {
                payload: serde_json::json!({"unit":"pass"}),
            },
            used_skills: Vec::new(),
            result_seq: thala_domain::ids::Seq(input.observed_seq.0 + 1),
            terminal_exit: Some(0),
        });
        let persisted = write_claim_facts_fixture(&conn, &input).unwrap();
        let origin_job = origin.job.to_string();
        let origin_attempt = origin.attempt;
        let before: (String, String, String) = conn
            .query_row(
                "SELECT stage_contract_digest, input_manifest_digest, skill_list_digest
             FROM jobs WHERE job_id = ?1 AND attempt = ?2",
                rusqlite::params![origin_job, origin_attempt],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
            )
            .unwrap();
        assert_eq!(before, (contract_before, input_before, skills_before));

        let mut evidence = original_evidence;
        evidence.origin = origin.clone();
        evidence.producer = EvidenceProducer::Gate { identity: unit_pin };
        evidence.verdict = verdict;
        evidence.accepted = false;
        thala_store::write::insert_evidence(&conn, &evidence).unwrap();
        thala_store::write::accept_evidence(&conn, &evidence.id)
            .expect("production acceptance preserves the input job contract");
        let loaded = load_claim_facts(&conn, &persisted.claim.id).unwrap();
        let evidence = loaded
            .evidence
            .iter()
            .find(|evidence| evidence.id == expected_evidence)
            .expect("production accept_evidence persists E1");
        assert!(evidence.accepted);
        let evidence_id = evidence.id.to_string();
        assert!(loaded.jobs.iter().all(|job| {
            job.stage_contract_digest.to_string() != evidence_id
                && job.input.digest().to_string() != evidence_id
                && job.input.skill_list_digest.to_string() != evidence_id
        }));

        for (column, evidence_id) in [
            ("stage_contract_digest", evidence.id.to_string()),
            ("input_manifest_digest", evidence.id.to_string()),
        ] {
            let sql = format!("UPDATE jobs SET {column} = ?1 WHERE job_id = ?2 AND attempt = ?3");
            let err = conn
                .execute(
                    &sql,
                    rusqlite::params![evidence_id, origin_job, origin_attempt],
                )
                .expect_err("evidence identity cannot overwrite a job contract");
            assert_constraint(&err, "V4: job 綁定欄位不可改寫");
        }
        let after: (String, String, String) = conn
            .query_row(
                "SELECT stage_contract_digest, input_manifest_digest, skill_list_digest
             FROM jobs WHERE job_id = ?1 AND attempt = ?2",
                rusqlite::params![origin_job, origin_attempt],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
            )
            .unwrap();
        assert_eq!(after, before);
    }
}

const BUILDER_DISPOSITION_GUARD: &str =
    "V1: builder worktree 無已接受產出時須先記錄 CandidateNotRetained 才能刪除";

#[test]
fn m2_adv_34_created_builder_worktree_deletion_requires_disposition() {
    let conn = seeded();
    conn.execute_batch(
        "INSERT INTO worktrees(worktree_id, job_id, attempt, claim_id, path, created_seq)
         VALUES ('wt-builder', 'job-1', 1, 'claim-1', '/tmp/wt-builder', 60);
         INSERT INTO worktree_events(worktree_id, seq, kind) VALUES ('wt-builder', 61, 'intended');
         INSERT INTO worktree_events(worktree_id, seq, kind) VALUES ('wt-builder', 62, 'created');",
    )
    .unwrap();
    let err = conn
        .execute_batch(
            "INSERT INTO worktree_events(worktree_id, seq, kind) VALUES ('wt-builder', 63, 'deleted');",
        )
        .expect_err("created builder worktree without accepted output or decision must be kept");
    assert_constraint(&err, BUILDER_DISPOSITION_GUARD);
}

#[test]
fn m2_adv_34_not_retained_decision_must_match_the_attempt() {
    let conn = seeded();
    conn.execute_batch(
        r#"INSERT INTO jobs(job_id, attempt, claim_id, stage_id, persona, agent_harness, agent_model, shell,
                            stage_contract_digest, input_manifest_digest, input_manifest_json,
                            skill_list_digest, reservation_id, state, created_seq)
           VALUES ('job-1', 2, 'claim-1', 'stage-1', 'builder', 'codex', 'model-x', 'bash',
                   'd-stage', 'd-manifest-2', '{}', 'd-skills', 'res-1-attempt-2', 'ready', 64);
           INSERT INTO decisions(decision_id, claim_id, kind, content_json, not_retained_commit,
                                 not_retained_job_id, not_retained_attempt, created_seq)
           VALUES ('dec-attempt-1', 'claim-1', 'candidate_not_retained', '{}',
                   'commit-a', 'job-1', 1, 65);
           INSERT INTO worktrees(worktree_id, job_id, attempt, claim_id, path, created_seq)
           VALUES ('wt-attempt-2', 'job-1', 2, 'claim-1', '/tmp/wt-attempt-2', 66);
           INSERT INTO worktree_events(worktree_id, seq, kind) VALUES ('wt-attempt-2', 67, 'intended');
           INSERT INTO worktree_events(worktree_id, seq, kind) VALUES ('wt-attempt-2', 68, 'created');"#,
    )
    .unwrap();
    let err = conn
        .execute_batch(
            "INSERT INTO worktree_events(worktree_id, seq, kind) VALUES ('wt-attempt-2', 69, 'deleted');",
        )
        .expect_err("a decision for attempt 1 does not cover attempt 2");
    assert_constraint(&err, BUILDER_DISPOSITION_GUARD);
    conn.execute_batch(
        "INSERT INTO decisions(decision_id, claim_id, kind, content_json, not_retained_commit,
                               not_retained_job_id, not_retained_attempt, created_seq)
         VALUES ('dec-attempt-2', 'claim-1', 'candidate_not_retained', '{}',
                 'commit-b', 'job-1', 2, 70);
         INSERT INTO worktree_events(worktree_id, seq, kind) VALUES ('wt-attempt-2', 71, 'deleted');",
    )
    .expect("the matching attempt's decision allows deletion");
}

#[test]
fn m2_adv_34_non_builder_worktree_deletes_without_disposition() {
    let conn = seeded();
    conn.execute_batch(
        r#"INSERT INTO jobs(job_id, attempt, claim_id, stage_id, persona, agent_harness, agent_model, shell,
                            stage_contract_digest, input_manifest_digest, input_manifest_json,
                            skill_list_digest, reservation_id, state, created_seq)
           VALUES ('job-review', 1, 'claim-1', 'stage-review', 'reviewer', 'claude', 'model-r', 'bash',
                   'd-stage-r', 'd-manifest-r', '{}', 'd-skills', 'res-review', 'ready', 72);
           INSERT INTO worktrees(worktree_id, job_id, attempt, claim_id, path, created_seq)
           VALUES ('wt-review', 'job-review', 1, 'claim-1', '/tmp/wt-review', 73);
           INSERT INTO worktree_events(worktree_id, seq, kind) VALUES ('wt-review', 74, 'intended');
           INSERT INTO worktree_events(worktree_id, seq, kind) VALUES ('wt-review', 75, 'created');
           INSERT INTO worktree_events(worktree_id, seq, kind) VALUES ('wt-review', 76, 'deleted');"#,
    )
    .expect("read-only (non-builder) worktrees need no CandidateNotRetained");
}

#[test]
fn m4_store_schema_checks_reject_invalid_values_and_accept_manual_restore() {
    let conn = seeded();
    let invalid_rows = [
        (
            "INSERT INTO budgets(budget_id, scope, claim_id, limit_units, unit_kind)
             VALUES ('b-unit-bad', 'claim', 'claim-1', 100, 'unknown');",
            "CHECK constraint failed",
        ),
        (
            "INSERT INTO subscription_reservations(job_id, attempt, subscription, slot, quota_pct,
                                                   ledger_reservation_id, reserved_seq)
             VALUES ('job-1', 1, 'sub-1', 2, 50, 'ledger-res-bad', 20);",
            "CHECK constraint failed",
        ),
        (
            "INSERT INTO job_usage(job_id, attempt, agent_harness, agent_model, source, input_tokens,
                                   output_tokens, cache_read_tokens, cache_write_tokens, settled_units, recorded_seq)
             VALUES ('job-1', 1, 'codex', 'model-x', 'api_response', -1, 0, 0, 0, 0, 20);",
            "CHECK constraint failed",
        ),
        (
            "INSERT INTO uid_leases(lease_id, pool, uid, gid, job_id, attempt, leased_seq)
             VALUES ('lease-pool-bad', 'unknown', 51001, 51001, 'job-1', 1, 20);",
            "CHECK constraint failed",
        ),
        (
            "INSERT INTO release_requests(request_seq, kind, payload_json, origin, requested_unix)
             VALUES (20, 'unknown', '{}', 'test', 20);",
            "CHECK constraint failed",
        ),
        (
            "INSERT INTO dispatch_gates(gate_id, reason, origin, detail, opened_seq)
             VALUES ('gate-reason-bad', 'unknown', 'test', '', 20);",
            "CHECK constraint failed",
        ),
        (
            "INSERT INTO forge_refresh_requests(request_id, object_key, reason, requested_seq)
             VALUES ('refresh-reason-bad', 'pr:bad', 'unknown', 20);",
            "CHECK constraint failed",
        ),
        (
            "INSERT INTO forge_api_windows(window_start_unix, requests) VALUES (20, -1);",
            "CHECK constraint failed",
        ),
        (
            "INSERT INTO refresh_freshness(kind) VALUES ('unknown');",
            "CHECK constraint failed",
        ),
    ];
    for (sql, needle) in invalid_rows {
        let error = conn
            .execute_batch(sql)
            .expect_err("0005 CHECK constraint must reject invalid row");
        assert_constraint(&error, needle);
    }

    conn.execute(
        "INSERT INTO release_requests(request_seq, kind, payload_json, origin, requested_unix,
                                      processed_unix, outcome)
         VALUES (21, 'manual_restore', '{}', 'operator', 20, 20, 'done')",
        [],
    )
    .expect("manual_restore is a valid completed release request kind");

    for (sequence, kind) in [
        (30, "dispatch_gate_changed"),
        (31, "release_changed"),
        (32, "disk_alert"),
    ] {
        conn.execute(
            "INSERT INTO notifications(claim_id, kind, cursor_seq, event_id, created_at_core)
             VALUES ('claim-1', ?1, ?2, ?3, ?2)",
            rusqlite::params![kind, sequence, format!("event-{sequence}")],
        )
        .expect("0005 notification kind remains allowed");
    }
}

#[test]
fn m4_partial_indexes_have_expected_names_and_live_uniqueness() {
    let conn = seeded();
    let names: BTreeSet<String> = conn
        .prepare(
            "SELECT name FROM sqlite_master
             WHERE type = 'index' AND name NOT LIKE 'sqlite_autoindex_%'
               AND tbl_name IN ('subscription_reservations', 'uid_leases',
                                'dispatch_gates', 'forge_refresh_requests')",
        )
        .expect("prepare named M4 index query")
        .query_map([], |row| row.get(0))
        .expect("query named M4 indexes")
        .map(|row| row.expect("index row"))
        .collect();
    assert_eq!(
        names,
        BTreeSet::from([
            "subscription_reservations_active".to_owned(),
            "uid_leases_one_active_per_uid".to_owned(),
            "dispatch_gates_one_open_per_reason".to_owned(),
            "forge_refresh_requests_one_pending_per_key".to_owned(),
        ])
    );

    let reservation_index: (i64, i64) = conn
        .query_row(
            "SELECT \"unique\", partial FROM pragma_index_list('subscription_reservations')
             WHERE name = 'subscription_reservations_active'",
            [],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .expect("inspect the active reservation index");
    assert_eq!(
        reservation_index,
        (0, 1),
        "this is a partial non-unique index"
    );
    let reservation_index_sql: String = conn
        .query_row(
            "SELECT sql FROM sqlite_master WHERE type = 'index'
             AND name = 'subscription_reservations_active'",
            [],
            |row| row.get(0),
        )
        .expect("read the active reservation index definition");
    assert!(
        reservation_index_sql
            .to_ascii_lowercase()
            .contains("where released_seq is null"),
        "only active subscription reservations are indexed"
    );

    conn.execute_batch(
        "INSERT INTO jobs(job_id, attempt, claim_id, stage_id, persona, agent_harness,
                          agent_model, shell, stage_contract_digest, input_manifest_digest,
                          input_manifest_json, skill_list_digest, reservation_id, generation,
                          state, is_current, terminal_collected, created_seq)
         VALUES ('job-2', 1, 'claim-2', 'stage-2', 'builder', 'codex', 'model-x', 'bash',
                 'd-stage-2', 'd-manifest-2', '{}', 'd-skills-2', 'res-2', 0, 'ready', 1, 0, 6);",
    )
    .expect("second job for reservation index coverage");
    for (job_id, ledger_id) in [("job-1", "ledger-1"), ("job-2", "ledger-2")] {
        conn.execute(
            "INSERT INTO subscription_reservations(job_id, attempt, subscription, slot,
                                                   quota_pct, ledger_reservation_id, reserved_seq)
             VALUES (?1, 1, 'sub-shared', 0, 50, ?2, 20)",
            rusqlite::params![job_id, ledger_id],
        )
        .expect("different attempts may share a subscription index key");
    }

    conn.execute(
        "INSERT INTO uid_leases(lease_id, pool, uid, gid, job_id, attempt, leased_seq)
         VALUES ('lease-1', 'builder', 51001, 51001, 'job-1', 1, 20)",
        [],
    )
    .expect("first active lease for uid");
    let error = conn
        .execute(
            "INSERT INTO uid_leases(lease_id, pool, uid, gid, job_id, attempt, leased_seq)
             VALUES ('lease-2', 'reviewer', 51001, 51001, 'job-2', 1, 21)",
            [],
        )
        .expect_err("an active uid may have only one lease");
    assert_constraint(&error, "UNIQUE constraint failed");
    conn.execute(
        "UPDATE uid_leases SET released_seq = 22 WHERE lease_id = 'lease-1'",
        [],
    )
    .expect("release the first lease");
    conn.execute(
        "INSERT INTO uid_leases(lease_id, pool, uid, gid, job_id, attempt, leased_seq)
         VALUES ('lease-2', 'reviewer', 51001, 51001, 'job-2', 1, 23)",
        [],
    )
    .expect("released uid may be leased again");

    conn.execute(
        "INSERT INTO dispatch_gates(gate_id, reason, origin, detail, opened_seq)
         VALUES ('gate-1', 'drain', 'test', '', 20)",
        [],
    )
    .expect("first open gate for reason");
    let error = conn
        .execute(
            "INSERT INTO dispatch_gates(gate_id, reason, origin, detail, opened_seq)
             VALUES ('gate-2', 'drain', 'test', '', 21)",
            [],
        )
        .expect_err("a reason may have only one open gate");
    assert_constraint(&error, "UNIQUE constraint failed");
    conn.execute(
        "UPDATE dispatch_gates SET closed_seq = 22 WHERE gate_id = 'gate-1'",
        [],
    )
    .expect("close the first gate");
    conn.execute(
        "INSERT INTO dispatch_gates(gate_id, reason, origin, detail, opened_seq)
         VALUES ('gate-2', 'drain', 'test', '', 23)",
        [],
    )
    .expect("closed reason may be opened again");

    conn.execute(
        "INSERT INTO forge_refresh_requests(request_id, object_key, reason, requested_seq)
         VALUES ('refresh-1', 'issue:1', 'periodic', 20)",
        [],
    )
    .expect("first pending refresh for key");
    let error = conn
        .execute(
            "INSERT INTO forge_refresh_requests(request_id, object_key, reason, requested_seq)
             VALUES ('refresh-2', 'issue:1', 'manual', 21)",
            [],
        )
        .expect_err("a key may have only one pending refresh");
    assert_constraint(&error, "UNIQUE constraint failed");
    conn.execute(
        "UPDATE forge_refresh_requests SET served_seq = 22 WHERE request_id = 'refresh-1'",
        [],
    )
    .expect("serve the first refresh");
    conn.execute(
        "INSERT INTO forge_refresh_requests(request_id, object_key, reason, requested_seq)
         VALUES ('refresh-2', 'issue:1', 'manual', 23)",
        [],
    )
    .expect("served key may be requested again");
}
