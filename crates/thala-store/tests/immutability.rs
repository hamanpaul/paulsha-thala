//! 不可變性 trigger 測試（規格 §5 設計要點 1、§11 C `immutability.rs`）。
//!
//! 每個守護 trigger 一個案例：先 insert（setup），再 UPDATE 或 DELETE（action），
//! 期望 `ConstraintViolation` 且訊息為該 trigger 的 RAISE 文字（確認確實是該 trigger 擋下）。
//! 另有「允許的一次性寫入」正向案例，證明 trigger 不會誤擋合法的 0→1 寫入。

mod common;

use std::collections::BTreeSet;

use common::{assert_constraint, seeded};
use rusqlite::ffi::ErrorCode;
use thala_store::immutability::{IMMUTABLE_TRIGGERS, INSERT_GUARD_TRIGGERS};
use thala_store::schema::TRIGGERS;

struct Case {
    trigger: &'static str,
    setup: &'static str,
    action: &'static str,
    /// trigger 的 RAISE(ABORT) 訊息（逐字取自 migrations/0001_init.sql）。
    needle: &'static str,
}

const CASES: &[Case] = &[
    Case {
        trigger: "specs_immutable",
        setup: r#"INSERT INTO specs(spec_id, version, content_json, content_digest, created_seq)
                  VALUES ('spec-2', 1, '{}', 'd-s2', 2);"#,
        action: "UPDATE specs SET content_digest = 'd-x' WHERE spec_id = 'spec-2';",
        needle: "V1: spec 版本不可就地修改",
    },
    Case {
        trigger: "specs_no_delete",
        setup: "",
        action: "DELETE FROM specs WHERE spec_id = 'spec-1' AND version = 1;",
        needle: "V1: spec versions append-only",
    },
    Case {
        trigger: "workflows_immutable",
        setup: r#"INSERT INTO workflows(workflow_identity, kind, version, definition_json)
                  VALUES ('wf-2', 'generate_select', 1, '{}');"#,
        action: "UPDATE workflows SET version = 2 WHERE workflow_identity = 'wf-2';",
        needle: "V5: workflow 定義不可變",
    },
    Case {
        trigger: "workflows_no_delete",
        setup: "",
        action: "DELETE FROM workflows WHERE workflow_identity = 'wf-1';",
        needle: "V1: workflows append-only",
    },
    Case {
        trigger: "claims_closure_immutable",
        setup: r#"INSERT INTO claims(claim_id, root_claim_id, repo, target_branch, spec_id, spec_version,
                                     workflow_identity, authorization_version, created_seq,
                                     closure_kind, closure_json, closure_seq)
                  VALUES ('claim-c', 'claim-c', 'org/repo', 'main', 'spec-1', 1, 'wf-1', 1, 10,
                          'done', '{}', 11);"#,
        action: r#"UPDATE claims SET closure_json = '{"x":1}' WHERE claim_id = 'claim-c';"#,
        needle: "V1: 結案不可改寫",
    },
    Case {
        trigger: "claims_identity_immutable",
        setup: "",
        action: "UPDATE claims SET repo = 'org/other' WHERE claim_id = 'claim-1';",
        needle: "V1: claim 身分不可改寫",
    },
    Case {
        trigger: "claims_no_delete",
        setup: "",
        action: "DELETE FROM claims WHERE claim_id = 'claim-1';",
        needle: "V1: claims append-only",
    },
    Case {
        trigger: "claims_child_name_immutable",
        setup: "UPDATE claims SET child_name = 'declared-child' WHERE claim_id = 'claim-2';",
        action: "UPDATE claims SET child_name = 'renamed-child' WHERE claim_id = 'claim-2';",
        needle: "V1: child 名稱不可改寫",
    },
    Case {
        trigger: "authorization_immutable",
        setup: "INSERT INTO authorization(claim_id, version, content_json, content_digest, created_seq)
                VALUES ('claim-1', 1, '{}', 'd-auth', 6);",
        action: r#"UPDATE authorization SET content_json = '{"x":1}' WHERE claim_id = 'claim-1';"#,
        needle: "V1: 授權版本不可就地修改",
    },
    Case {
        trigger: "authorization_no_delete",
        setup: "INSERT INTO authorization(claim_id, version, content_json, content_digest, created_seq)
                VALUES ('claim-1', 2, '{}', 'd-auth-2', 6);",
        action: "DELETE FROM authorization WHERE claim_id = 'claim-1' AND version = 2;",
        needle: "V1: authorization append-only",
    },
    Case {
        trigger: "preparations_no_delete",
        setup: "INSERT INTO preparations(preparation_id, spec_draft_json, created_seq)
                VALUES ('prep-1', '{}', 6);",
        action: "DELETE FROM preparations WHERE preparation_id = 'prep-1';",
        needle: "V1: preparations append-only",
    },
    Case {
        trigger: "budgets_no_delete",
        setup: "",
        action: "DELETE FROM budgets WHERE budget_id = 'b-1';",
        needle: "V1: budgets append-only",
    },
    Case {
        trigger: "plans_immutable_once_adopted",
        setup: r#"INSERT INTO plans(plan_id, revision, claim_id, spec_version, workflow_identity,
                                    content_json, content_digest, adopted_decision_id, created_seq)
                  VALUES ('plan-a', 1, 'claim-1', 1, 'wf-1', '{}', 'd-plan-a', 'dec-adopt', 7);"#,
        action: "UPDATE plans SET adopted_decision_id = 'dec-other' WHERE plan_id = 'plan-a';",
        needle: "V1: 已採信 plan 不可變",
    },
    Case {
        trigger: "plans_content_immutable",
        setup: r#"INSERT INTO plans(plan_id, revision, claim_id, spec_version, workflow_identity,
                                    content_json, content_digest, adopted_decision_id, created_seq)
                  VALUES ('plan-b', 1, 'claim-1', 1, 'wf-1', '{}', 'd-plan-b', NULL, 7);"#,
        action: r#"UPDATE plans SET content_json = '{"x":1}' WHERE plan_id = 'plan-b';"#,
        needle: "V1: plan 內容不可改寫；請建新 revision",
    },
    Case {
        trigger: "plans_no_delete",
        setup: "INSERT INTO plans(plan_id, revision, claim_id, spec_version, workflow_identity,
                                 content_json, content_digest, adopted_decision_id, created_seq)
                VALUES ('plan-delete', 1, 'claim-1', 1, 'wf-1', '{}', 'd-plan-del', NULL, 7);",
        action: "DELETE FROM plans WHERE plan_id = 'plan-delete' AND revision = 1;",
        needle: "V1: plans append-only",
    },
    Case {
        trigger: "candidates_immutable_when_accepted",
        setup: r#"INSERT INTO candidates(candidate_id, claim_id, kind, tree_id, base_commit, work_diff_id,
                                         spec_version, lineage_json, created_seq,
                                         accepted_seq, accepted_job_id, accepted_attempt, acceptance_json)
                  VALUES ('cand-acc', 'claim-1', 'git', 'tree-2', 'base-1', 'wd-2', 1, '{}', 4,
                          8, 'job-1', 1, '{}');"#,
        action: r#"UPDATE candidates SET acceptance_json = '{"x":1}' WHERE candidate_id = 'cand-acc';"#,
        needle: "V1: 已接受 candidate 不可變",
    },
    Case {
        trigger: "candidates_identity_immutable",
        setup: "",
        action: "UPDATE candidates SET tree_id = 'tree-x' WHERE candidate_id = 'cand-1';",
        needle: "V1: candidate 身分不可改寫",
    },
    Case {
        trigger: "candidates_no_delete",
        setup: "",
        action: "DELETE FROM candidates WHERE candidate_id = 'cand-1';",
        needle: "V1: candidates append-only",
    },
    Case {
        trigger: "candidate_edges_no_delete",
        setup: "INSERT INTO candidate_edges(parent_candidate_id, child_candidate_id, kind)
                VALUES ('cand-1', 'cand-1', 'chain_input');",
        action: "DELETE FROM candidate_edges WHERE parent_candidate_id = 'cand-1' AND child_candidate_id = 'cand-1';",
        needle: "V1: candidate edges append-only",
    },
    Case {
        trigger: "ship_candidates_immutable",
        setup: "INSERT INTO ship_candidates(ship_candidate_id, claim_id, source_candidate_id, repo,
                                            target_branch, expected_target_commit, strategy,
                                            result_tree, created_seq)
                VALUES ('sc-1', 'claim-1', 'cand-1', 'org/repo', 'main', 'T0', 'squash', 'RT-1', 12);",
        action: "UPDATE ship_candidates SET result_tree = 'RT-2' WHERE ship_candidate_id = 'sc-1';",
        needle: "V8: ship candidate 不可變",
    },
    Case {
        trigger: "ship_candidates_no_delete",
        setup: "INSERT INTO ship_candidates(ship_candidate_id, claim_id, source_candidate_id, repo,
                                            target_branch, expected_target_commit, strategy,
                                            result_tree, created_seq)
                VALUES ('sc-2', 'claim-1', 'cand-1', 'org/repo', 'main', 'T0', 'squash', 'RT-1', 12);",
        action: "DELETE FROM ship_candidates WHERE ship_candidate_id = 'sc-2';",
        needle: "V8: ship candidates append-only",
    },
    Case {
        trigger: "jobs_binding_immutable",
        setup: "",
        action: "UPDATE jobs SET stage_id = 'stage-2' WHERE job_id = 'job-1';",
        needle: "V4: job 綁定欄位不可改寫",
    },
    Case {
        trigger: "jobs_no_delete",
        setup: "",
        action: "DELETE FROM jobs WHERE job_id = 'job-1' AND attempt = 1;",
        needle: "V1: jobs append-only",
    },
    Case {
        trigger: "jobs_expected_build_immutable",
        setup: "",
        action: "UPDATE jobs SET expected_build_id = 'build-x' WHERE job_id = 'job-1' AND attempt = 1;",
        needle: "V4: job 綁定欄位不可改寫",
    },
    Case {
        trigger: "job_results_immutable",
        setup: "INSERT INTO job_results(job_id, attempt, result_seq, binding_json, outcome, payload_json, acceptance)
                VALUES ('job-1', 1, 1, '{}', 'completed', '{}', 'applied');",
        action: r#"UPDATE job_results SET payload_json = '{"x":1}' WHERE job_id = 'job-1';"#,
        needle: "V1: job 結果不可改寫",
    },
    Case {
        trigger: "job_results_no_delete",
        setup: "INSERT INTO job_results(job_id, attempt, result_seq, binding_json, outcome, payload_json, acceptance)
                VALUES ('job-1', 1, 1, '{}', 'completed', '{}', 'applied');",
        action: "DELETE FROM job_results WHERE job_id = 'job-1';",
        needle: "V1: job 結果 append-only",
    },
    Case {
        trigger: "evidence_requires_applied_gate_result",
        setup: "",
        action: "UPDATE evidence SET accepted = 1, accepted_seq = 7 WHERE evidence_id = 'ev-1';",
        needle: "C4: gate evidence 的 origin job 結果必須已套用、成功且 terminal exit 0",
    },
    Case {
        trigger: "evidence_immutable_when_accepted",
        setup: "INSERT INTO job_results(job_id, attempt, result_seq, binding_json, outcome, payload_json,
                                       acceptance, terminal_exit)
                VALUES ('job-1', 1, 1, '{}', 'completed', '{}', 'applied', 0);
                INSERT INTO evidence(evidence_id, claim_id, subject_kind, subject_id, producer_kind,
                                     gate_identity, origin_job_id, origin_attempt, criteria_json,
                                     required_surfaces_json, verdict, provenance_json,
                                     accepted, created_seq, accepted_seq)
                VALUES ('ev-acc', 'claim-1', 'candidate', 'cand-1', 'gate', 'gate-2', 'job-1', 1,
                        '[]', '{}', 'pass', '{}', 1, 6, 7);",
        action: "UPDATE evidence SET accepted_seq = 8 WHERE evidence_id = 'ev-acc';",
        needle: "V1: 已接受 evidence 不可變",
    },
    Case {
        trigger: "evidence_content_immutable",
        setup: "",
        action: "UPDATE evidence SET verdict = 'fail' WHERE evidence_id = 'ev-1';",
        needle: "V1: evidence 內容不可改寫",
    },
    Case {
        trigger: "evidence_no_delete",
        setup: "",
        action: "DELETE FROM evidence WHERE evidence_id = 'ev-1';",
        needle: "V1: evidence append-only",
    },
    Case {
        trigger: "snapshots_immutable",
        setup: "INSERT INTO snapshots(snapshot_id, kind, observed_seq, freshness_class, body_json, body_digest)
                VALUES ('snap-1', 'git_target_tip', 13, 'correctness', '{}', 'd-snap');",
        action: r#"UPDATE snapshots SET body_json = '{"x":1}' WHERE snapshot_id = 'snap-1';"#,
        needle: "V1: snapshot 不可改寫",
    },
    Case {
        trigger: "snapshots_no_delete",
        setup: "INSERT INTO snapshots(snapshot_id, kind, observed_seq, freshness_class, body_json, body_digest)
                VALUES ('snap-2', 'git_target_tip', 13, 'correctness', '{}', 'd-snap2');",
        action: "DELETE FROM snapshots WHERE snapshot_id = 'snap-2';",
        needle: "V1: snapshots append-only",
    },
    Case {
        trigger: "judgements_immutable",
        setup: "INSERT INTO judgements(judgment_id, claim_id, point, request_json, reply_kind, outcome, created_seq)
                VALUES ('j-1', 'claim-1', 'claim_or_skip', '{}', 'unavailable', 'fallback', 14);",
        action: r#"UPDATE judgements SET request_json = '{"x":1}' WHERE judgment_id = 'j-1';"#,
        needle: "V1: 判斷不可改寫",
    },
    Case {
        trigger: "judgements_no_delete",
        setup: "INSERT INTO judgements(judgment_id, claim_id, point, request_json, reply_kind, outcome, created_seq)
                VALUES ('j-2', 'claim-1', 'claim_or_skip', '{}', 'unavailable', 'fallback', 14);",
        action: "DELETE FROM judgements WHERE judgment_id = 'j-2';",
        needle: "V1: 判斷 append-only",
    },
    Case {
        trigger: "decisions_immutable",
        setup: r#"INSERT INTO decisions(decision_id, claim_id, kind, content_json, created_seq)
                  VALUES ('dec-1', 'claim-1', 'reject', '{"reason":"no"}', 15);"#,
        action: r#"UPDATE decisions SET content_json = '{"reason":"x"}' WHERE decision_id = 'dec-1';"#,
        needle: "V1: 主 agent 決定不可改寫",
    },
    Case {
        trigger: "decisions_no_delete",
        setup: r#"INSERT INTO decisions(decision_id, claim_id, kind, content_json, created_seq)
                  VALUES ('dec-2', 'claim-1', 'reject', '{"reason":"no"}', 15);"#,
        action: "DELETE FROM decisions WHERE decision_id = 'dec-2';",
        needle: "V1: 主 agent 決定 append-only",
    },
    Case {
        trigger: "git_operations_result_immutable",
        setup: "INSERT INTO git_operations(operation_id, claim_id, kind, requested_seq, result_kind, completed_seq)
                VALUES ('op-1', 'claim-1', 'archive', 16, 'succeeded', 17);",
        action: "UPDATE git_operations SET receipt_commit = 'c-1' WHERE operation_id = 'op-1';",
        needle: "V1: git 操作結果不可改寫",
    },
    Case {
        trigger: "git_operations_request_immutable",
        setup: "INSERT INTO git_operations(operation_id, claim_id, kind, requested_seq)
                VALUES ('op-2', 'claim-1', 'archive', 18);",
        action: "UPDATE git_operations SET requested_seq = 99 WHERE operation_id = 'op-2';",
        needle: "V1: git 操作請求不可改寫",
    },
    Case {
        trigger: "git_operations_no_delete",
        setup: "INSERT INTO git_operations(operation_id, claim_id, kind, requested_seq)
                VALUES ('op-3', 'claim-1', 'archive', 18);",
        action: "DELETE FROM git_operations WHERE operation_id = 'op-3';",
        needle: "V1: git 操作 append-only",
    },
    Case {
        trigger: "gates_immutable",
        setup: "INSERT INTO gates(gate_id, revision, how_to_execute, required_environment,
                                 evidence_surfaces_json, source_commit, content_digest, created_seq)
                VALUES ('gate-immut', 1, 'cargo test', '{}', '[\"test\"]', 'commit-a',
                        '0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef', 20);",
        action: "UPDATE gates SET source_commit = 'commit-b' WHERE gate_id = 'gate-immut' AND revision = 1;",
        needle: "V1: gate 定義不可改寫",
    },
    Case {
        trigger: "gates_no_delete",
        setup: "INSERT INTO gates(gate_id, revision, how_to_execute, required_environment,
                                 evidence_surfaces_json, source_commit, content_digest, created_seq)
                VALUES ('gate-delete', 1, 'cargo test', '{}', '[\"test\"]', 'commit-a',
                        '0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef', 20);",
        action: "DELETE FROM gates WHERE gate_id = 'gate-delete' AND revision = 1;",
        needle: "V1: gates append-only",
    },
    Case {
        trigger: "worktrees_immutable",
        setup: "INSERT INTO worktrees(worktree_id, job_id, attempt, claim_id, path, created_seq)
                VALUES ('wt-immut', 'job-1', 1, 'claim-1', '/tmp/wt-immut', 20);",
        action: "UPDATE worktrees SET path = '/tmp/changed' WHERE worktree_id = 'wt-immut';",
        needle: "V1: worktree 登記不可改寫",
    },
    Case {
        trigger: "worktrees_deleted_once",
        setup: "INSERT INTO worktrees(worktree_id, job_id, attempt, claim_id, path, created_seq, deleted_seq)
                VALUES ('wt-deleted', 'job-1', 1, 'claim-1', '/tmp/wt-deleted', 20, 21);",
        action: "UPDATE worktrees SET deleted_seq = 22 WHERE worktree_id = 'wt-deleted';",
        needle: "V1: worktree 刪除紀錄不可改寫",
    },
    Case {
        trigger: "worktrees_no_delete",
        setup: "INSERT INTO worktrees(worktree_id, job_id, attempt, claim_id, path, created_seq)
                VALUES ('wt-delete', 'job-1', 1, 'claim-1', '/tmp/wt-delete', 20);",
        action: "DELETE FROM worktrees WHERE worktree_id = 'wt-delete';",
        needle: "V1: worktrees append-only",
    },
    Case {
        trigger: "worktree_events_immutable",
        setup: "INSERT INTO worktrees(worktree_id, job_id, attempt, claim_id, path, created_seq)
                VALUES ('wt-event-immut', 'job-1', 1, 'claim-1', '/tmp/wt-event-immut', 20);
                INSERT INTO worktree_events(worktree_id, seq, kind) VALUES ('wt-event-immut', 1, 'intended');",
        action: "UPDATE worktree_events SET detail_json = '{\"changed\":true}' WHERE worktree_id = 'wt-event-immut';",
        needle: "V1: worktree 事件不可改寫",
    },
    Case {
        trigger: "worktree_events_no_delete",
        setup: "INSERT INTO worktrees(worktree_id, job_id, attempt, claim_id, path, created_seq)
                VALUES ('wt-event-delete', 'job-1', 1, 'claim-1', '/tmp/wt-event-delete', 20);
                INSERT INTO worktree_events(worktree_id, seq, kind) VALUES ('wt-event-delete', 1, 'intended');",
        action: "DELETE FROM worktree_events WHERE worktree_id = 'wt-event-delete';",
        needle: "V1: worktree 事件 append-only",
    },
    Case {
        trigger: "candidate_refs_recycle_once",
        setup: "INSERT INTO git_operations(operation_id, claim_id, kind, candidate_id,
                                            expected_source_commit, expected_result_kind,
                                            expected_result_id, requested_seq)
                VALUES ('op-ref-create', 'claim-1', 'create_candidate_ref', 'cand-1',
                        'base-1', 'result_tree', 'tree-1', 20);
                INSERT INTO git_operations(operation_id, claim_id, kind, candidate_id, requested_seq)
                VALUES ('op-ref-recycle', 'claim-1', 'recycle_candidate_ref', 'cand-1', 21);
                INSERT INTO candidate_refs(ref_name, claim_id, candidate_id, created_by, recycled_by)
                VALUES ('refs/thala/candidates/claim-1/cand-1', 'claim-1', 'cand-1', 'op-ref-create', 'op-ref-recycle');",
        action: "UPDATE candidate_refs SET recycled_by = 'op-ref-create' WHERE candidate_id = 'cand-1';",
        needle: "V1: candidate ref 回收紀錄不可改寫",
    },
    Case {
        trigger: "candidate_refs_identity_immutable",
        setup: "INSERT INTO git_operations(operation_id, claim_id, kind, candidate_id,
                                            expected_source_commit, expected_result_kind,
                                            expected_result_id, requested_seq)
                VALUES ('op-ref-identity', 'claim-1', 'create_candidate_ref', 'cand-1',
                        'base-1', 'result_tree', 'tree-1', 20);
                INSERT INTO candidate_refs(ref_name, claim_id, candidate_id, created_by)
                VALUES ('refs/thala/candidates/claim-1/cand-1', 'claim-1', 'cand-1', 'op-ref-identity');",
        action: "UPDATE candidate_refs SET ref_name = 'refs/thala/candidates/claim-1/changed' WHERE candidate_id = 'cand-1';",
        needle: "V1: candidate ref 身分不可改寫",
    },
    Case {
        trigger: "candidate_refs_no_delete",
        setup: "INSERT INTO git_operations(operation_id, claim_id, kind, candidate_id,
                                            expected_source_commit, expected_result_kind,
                                            expected_result_id, requested_seq)
                VALUES ('op-ref-delete', 'claim-1', 'create_candidate_ref', 'cand-1',
                        'base-1', 'result_tree', 'tree-1', 20);
                INSERT INTO candidate_refs(ref_name, claim_id, candidate_id, created_by)
                VALUES ('refs/thala/candidates/claim-1/cand-1', 'claim-1', 'cand-1', 'op-ref-delete');",
        action: "DELETE FROM candidate_refs WHERE candidate_id = 'cand-1';",
        needle: "V1: candidate_refs append-only",
    },
    Case {
        trigger: "budget_ledger_immutable",
        setup: "INSERT INTO budget_ledger(entry_id, budget_id, reservation_id, kind, amount, seq)
                VALUES ('l-1', 'b-1', 'res-1', 'estimate', 10, 19);",
        action: "UPDATE budget_ledger SET amount = 11 WHERE entry_id = 'l-1';",
        needle: "V1: ledger append-only",
    },
    Case {
        trigger: "budget_ledger_no_delete",
        setup: "INSERT INTO budget_ledger(entry_id, budget_id, reservation_id, kind, amount, seq)
                VALUES ('l-2', 'b-1', 'res-1', 'estimate', 10, 19);",
        action: "DELETE FROM budget_ledger WHERE entry_id = 'l-2';",
        needle: "V1: ledger append-only",
    },
    Case {
        trigger: "runtime_instances_immutable",
        setup: "INSERT INTO runtime_instances(runtime_instance_id, source, epoch, created_unix, created_seq)
                VALUES ('runtime-immut', 'injected', 'epoch-a', 10, 20);",
        action: "UPDATE runtime_instances SET epoch = 'epoch-b' WHERE runtime_instance_id = 'runtime-immut';",
        needle: "C8: runtime instance 不可改寫",
    },
    Case {
        trigger: "runtime_instances_no_delete",
        setup: "INSERT INTO runtime_instances(runtime_instance_id, source, epoch, created_unix, created_seq)
                VALUES ('runtime-delete', 'injected', 'epoch-a', 10, 20);",
        action: "DELETE FROM runtime_instances WHERE runtime_instance_id = 'runtime-delete';",
        needle: "C8: runtime instance 不可刪除",
    },
    Case {
        trigger: "process_tree_exits_immutable",
        setup: "UPDATE jobs SET runtime_instance_id = 'runtime-exit' WHERE job_id = 'job-1';
                INSERT INTO process_tree_exits(job_id, attempt, runtime_instance_id, origin, reason, observed_seq)
                VALUES ('job-1', 1, 'runtime-exit', 'daemon', 'tree_exited', 20);",
        action: "UPDATE process_tree_exits SET observed_seq = 21 WHERE job_id = 'job-1' AND attempt = 1;",
        needle: "C8: process tree 退出紀錄不可改寫",
    },
    Case {
        trigger: "process_tree_exits_no_delete",
        setup: "UPDATE jobs SET runtime_instance_id = 'runtime-exit' WHERE job_id = 'job-1';
                INSERT INTO process_tree_exits(job_id, attempt, runtime_instance_id, origin, reason, observed_seq)
                VALUES ('job-1', 1, 'runtime-exit', 'daemon', 'tree_exited', 20);",
        action: "DELETE FROM process_tree_exits WHERE job_id = 'job-1' AND attempt = 1;",
        needle: "C8: process tree 退出紀錄不可刪除",
    },
    Case {
        trigger: "job_cancel_requests_immutable",
        setup: "INSERT INTO job_cancel_requests(job_id, attempt, reason_kind, detail, origin, requested_seq)
                VALUES ('job-1', 1, 'timeout', 'timed out', 'core', 20);",
        action: "UPDATE job_cancel_requests SET detail = 'changed' WHERE job_id = 'job-1' AND attempt = 1;",
        needle: "wp9-gap-05: 取消要求不可改寫",
    },
    Case {
        trigger: "job_cancel_requests_no_delete",
        setup: "INSERT INTO job_cancel_requests(job_id, attempt, reason_kind, detail, origin, requested_seq)
                VALUES ('job-1', 1, 'timeout', 'timed out', 'core', 20);",
        action: "DELETE FROM job_cancel_requests WHERE job_id = 'job-1' AND attempt = 1;",
        needle: "wp9-gap-05: 取消要求不可刪除",
    },
    Case {
        trigger: "answer_requests_outcome_once",
        setup: "INSERT INTO answer_requests(request_id, claim_id, question_json, answer_json, origin, requested_seq)
                VALUES ('answer-once', 'claim-1', '{}', '{}', 'main_agent_cli', 20);
                UPDATE answer_requests SET outcome = 'applied', processed_seq = 21
                WHERE request_id = 'answer-once';",
        action: "UPDATE answer_requests SET outcome = 'unsupported' WHERE request_id = 'answer-once';",
        needle: "S7: 回答要求只能由未處理寫為已處理一次",
    },
    Case {
        trigger: "answer_requests_no_delete",
        setup: "INSERT INTO answer_requests(request_id, claim_id, question_json, answer_json, origin, requested_seq)
                VALUES ('answer-delete', 'claim-1', '{}', '{}', 'main_agent_cli', 20);",
        action: "DELETE FROM answer_requests WHERE request_id = 'answer-delete';",
        needle: "S7: 回答要求不可刪除",
    },
    Case {
        trigger: "isolated_snapshots_immutable",
        setup: "INSERT INTO snapshots(snapshot_id, kind, observed_seq, freshness_class, body_json, body_digest)
                VALUES ('snapshot-isolated', 'git_target_tip', 20, 'correctness', '{}', 'digest');
                INSERT INTO isolated_snapshots(snapshot_id, reason, isolated_seq)
                VALUES ('snapshot-isolated', 'invalid json', 21);",
        action: "UPDATE isolated_snapshots SET reason = 'changed' WHERE snapshot_id = 'snapshot-isolated';",
        needle: "C6: snapshot 隔離紀錄不可改寫",
    },
    Case {
        trigger: "isolated_snapshots_no_delete",
        setup: "INSERT INTO snapshots(snapshot_id, kind, observed_seq, freshness_class, body_json, body_digest)
                VALUES ('snapshot-isolated-delete', 'git_target_tip', 20, 'correctness', '{}', 'digest');
                INSERT INTO isolated_snapshots(snapshot_id, reason, isolated_seq)
                VALUES ('snapshot-isolated-delete', 'invalid json', 21);",
        action: "DELETE FROM isolated_snapshots WHERE snapshot_id = 'snapshot-isolated-delete';",
        needle: "C6: snapshot 隔離紀錄不可刪除",
    },
    Case {
        trigger: "jobs_state_forward_only",
        setup: "",
        action: "UPDATE jobs SET state = 'terminal' WHERE job_id = 'job-1' AND attempt = 1;",
        needle: "C8: job state 只能 ready→launched→terminal",
    },
    Case {
        trigger: "jobs_runtime_written_once",
        setup: "UPDATE jobs SET runtime_instance_id = 'runtime-first' WHERE job_id = 'job-1' AND attempt = 1;",
        action: "UPDATE jobs SET runtime_instance_id = 'runtime-second' WHERE job_id = 'job-1' AND attempt = 1;",
        needle: "C8: runtime envelope 只能寫一次",
    },
    Case {
        trigger: "jobs_launch_pending_only_while_ready",
        setup: "UPDATE jobs SET state = 'launched' WHERE job_id = 'job-1' AND attempt = 1;",
        action: "UPDATE jobs SET launch_pending_seq = 20 WHERE job_id = 'job-1' AND attempt = 1;",
        needle: "C8: launch 中登記只能在 ready 時改且只能登記 current 列",
    },
    Case {
        trigger: "jobs_generation_immutable",
        setup: "",
        action: "UPDATE jobs SET generation = 1 WHERE job_id = 'job-1' AND attempt = 1;",
        needle: "C8: generation 於建立時決定、不可修改",
    },
    Case {
        trigger: "jobs_terminal_collected_requires_result",
        setup: "",
        action: "UPDATE jobs SET terminal_collected = 1 WHERE job_id = 'job-1' AND attempt = 1;",
        needle: "C8: terminal 收取需先有結果且不可撤回",
    },
];

const NEW_INSERT_CASES: &[Case] = &[
    Case {
        trigger: "process_tree_exits_requires_launched",
        setup: "",
        action: "INSERT INTO process_tree_exits(job_id, attempt, runtime_instance_id, origin, reason, observed_seq)
                VALUES ('job-1', 1, 'runtime-unlaunched', 'daemon', 'tree_exited', 20);",
        needle: "C8: 未 launch 或 runtime instance 不符的 job 不能有退出紀錄",
    },
    Case {
        trigger: "worktree_cleanup_failures_requires_deleted",
        setup: "INSERT INTO worktrees(worktree_id, job_id, attempt, claim_id, path, created_seq)
                VALUES ('wt-cleanup-pending', 'job-1', 1, 'claim-1', '/tmp/wt-cleanup-pending', 20);",
        action: "INSERT INTO worktree_cleanup_failures(worktree_id, attempt_no, reason, observed_seq)
                VALUES ('wt-cleanup-pending', 1, 'remove failed', 21);",
        needle: "S8: 只有已記 deleted 的 worktree 才有實體刪除失敗紀錄",
    },
    Case {
        trigger: "decisions_origin_known",
        setup: "",
        action: "INSERT INTO decisions(decision_id, claim_id, kind, content_json, origin, created_seq)
                VALUES ('decision-origin-bad', 'claim-1', 'final_approval', '{}', 'unknown', 20);",
        needle: "Q-23: decision origin 不在清單",
    },
    Case {
        trigger: "git_operations_child_candidate_only_for_resync",
        setup: "",
        action: "INSERT INTO git_operations(operation_id, claim_id, kind, child_candidate_id, requested_seq)
                VALUES ('operation-child-bad', 'claim-1', 'archive', 'cand-child', 20);",
        needle: "m2-adv-08: 只有 resync 可預先指派子代 candidate",
    },
    Case {
        trigger: "notifications_kind_known",
        setup: "",
        action: "INSERT INTO notifications(claim_id, kind, cursor_seq, event_id, created_at_core)
                VALUES ('claim-1', 'unknown_kind', 20, 'event-bad', 20);",
        needle: "V7: notification kind 不在清單或缺 event_id／created_at_core",
    },
];

#[test]
fn every_update_or_delete_guard_aborts_with_its_own_message() {
    for case in CASES {
        let conn = seeded();
        if !case.setup.is_empty() {
            conn.execute_batch(case.setup)
                .unwrap_or_else(|e| panic!("[{}] setup failed: {e}", case.trigger));
        }
        let err = match conn.execute_batch(case.action) {
            Ok(()) => panic!("[{}] action was not blocked", case.trigger),
            Err(e) => e,
        };
        assert_eq!(
            err.sqlite_error_code(),
            Some(ErrorCode::ConstraintViolation),
            "[{}] expected ConstraintViolation, got: {err}",
            case.trigger
        );
        let msg = err.to_string();
        assert!(
            msg.contains(case.needle),
            "[{}] expected message containing {:?}, got: {msg}",
            case.trigger,
            case.needle
        );
    }
}

#[test]
fn every_new_insert_guard_aborts_with_its_own_message() {
    let expected = [
        "process_tree_exits_requires_launched",
        "worktree_cleanup_failures_requires_deleted",
        "decisions_origin_known",
        "git_operations_child_candidate_only_for_resync",
        "notifications_kind_known",
    ];
    let actual = NEW_INSERT_CASES
        .iter()
        .map(|case| case.trigger)
        .collect::<BTreeSet<_>>();
    assert_eq!(
        actual.len(),
        NEW_INSERT_CASES.len(),
        "duplicate insert guard case"
    );
    assert_eq!(actual, expected.into_iter().collect());

    for case in NEW_INSERT_CASES {
        assert!(
            INSERT_GUARD_TRIGGERS.contains(&case.trigger),
            "{} is not registered as an insert guard",
            case.trigger
        );
        let conn = seeded();
        if !case.setup.is_empty() {
            conn.execute_batch(case.setup)
                .unwrap_or_else(|error| panic!("[{}] setup failed: {error}", case.trigger));
        }
        let err = match conn.execute_batch(case.action) {
            Ok(()) => panic!("[{}] insert was not blocked", case.trigger),
            Err(error) => error,
        };
        assert_eq!(
            err.sqlite_error_code(),
            Some(ErrorCode::ConstraintViolation),
            "[{}] expected ConstraintViolation, got: {err}",
            case.trigger
        );
        assert!(
            err.to_string().contains(case.needle),
            "[{}] expected message containing {:?}, got: {err}",
            case.trigger,
            case.needle
        );
    }
}

#[test]
fn replace_cannot_rewrite_historical_rows_by_primary_or_unique_conflict() {
    let conn = seeded();
    conn.execute(
        "INSERT INTO snapshots(snapshot_id, kind, observed_seq, freshness_class, body_json, body_digest)
         VALUES ('astra-snapshot', 'git_target_tip', 20, 'correctness', '{}', 'body_digest_old')",
        [],
    )
    .unwrap();
    let before: (String, String) = conn
        .query_row(
            "SELECT body_json, body_digest FROM snapshots WHERE snapshot_id = 'astra-snapshot'",
            [],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .unwrap();
    let replace = conn.execute(
        "INSERT OR REPLACE INTO snapshots(snapshot_id, kind, observed_seq, freshness_class, body_json, body_digest)
         SELECT snapshot_id, kind, observed_seq, freshness_class, body_json || ' ', 'body_digest_new'
         FROM snapshots WHERE snapshot_id = 'astra-snapshot'",
        [],
    );
    assert!(
        replace.is_err(),
        "REPLACE must not replace the old snapshot"
    );
    let after: (String, String) = conn
        .query_row(
            "SELECT body_json, body_digest FROM snapshots WHERE snapshot_id = 'astra-snapshot'",
            [],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .unwrap();
    assert_eq!(after, before);

    for (table, sql, predicate) in [
        (
            "evidence primary key",
            "INSERT OR REPLACE INTO evidence SELECT evidence_id, claim_id, subject_kind, subject_id, producer_kind, gate_identity, review_round, origin_job_id, origin_attempt, criteria_json, required_surfaces_json, 'fail', findings_json, provenance_json, freshness_json, accepted, created_seq, accepted_seq FROM evidence WHERE evidence_id = 'ev-1'",
            "SELECT count(*) FROM evidence WHERE evidence_id = 'ev-1' AND verdict = 'pass'",
        ),
        (
            "candidate unique identity",
            "INSERT OR REPLACE INTO candidates SELECT 'astra-candidate', claim_id, kind, tree_id, base_commit, work_diff_id, content_hash, artifact_type, spec_version, lineage_json, created_seq, accepted_seq, accepted_job_id, accepted_attempt, acceptance_json FROM candidates WHERE candidate_id = 'cand-1'",
            "SELECT count(*) FROM candidates WHERE candidate_id = 'cand-1'",
        ),
    ] {
        let conn = seeded();
        let result = conn.execute_batch(sql);
        assert!(result.is_err(), "REPLACE bypassed the {table} guard");
        let intact: i64 = conn.query_row(predicate, [], |row| row.get(0)).unwrap();
        assert_eq!(intact, 1, "REPLACE changed the {table} row");
    }

    let conn = seeded();
    let replace = conn.execute_batch(
        "INSERT OR REPLACE INTO jobs (
             job_id, attempt, claim_id, stage_id, persona, agent_harness, agent_model, shell,
             stage_contract_digest, input_manifest_digest, input_manifest_json, skill_list_digest,
             reservation_id, generation, state, is_current, terminal_collected,
             runtime_instance_id, pid, process_start_time, process_group_id, nonce, created_seq
         )
         SELECT job_id, attempt, claim_id, stage_id || '-replaced', persona, agent_harness,
                agent_model, shell, stage_contract_digest, input_manifest_digest,
                input_manifest_json, skill_list_digest, reservation_id, generation, state,
                is_current, terminal_collected, runtime_instance_id, pid, process_start_time,
                process_group_id, nonce, created_seq
         FROM jobs WHERE job_id = 'job-1' AND attempt = 1",
    );
    let err = replace.expect_err("REPLACE must not replace a historical job");
    assert_constraint(&err, "V1: jobs append-only");
    let intact: i64 = conn
        .query_row(
            "SELECT count(*) FROM jobs WHERE job_id = 'job-1' AND attempt = 1 AND stage_id = 'stage-1'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(intact, 1, "REPLACE changed the job row");
}

#[test]
fn jobs_state_forward_only_allows_progress_and_same_state_updates() {
    let conn = seeded();
    conn.execute_batch(
        "UPDATE jobs SET state = 'launched' WHERE job_id = 'job-1' AND attempt = 1;",
    )
    .expect("ready to launched is allowed");
    conn.execute_batch(
        "UPDATE jobs SET state = 'launched' WHERE job_id = 'job-1' AND attempt = 1;",
    )
    .expect("same-state launched update is allowed");
    conn.execute_batch(
        "UPDATE jobs SET state = 'terminal' WHERE job_id = 'job-1' AND attempt = 1;",
    )
    .expect("launched to terminal is allowed");
    conn.execute_batch(
        "UPDATE jobs SET state = 'terminal' WHERE job_id = 'job-1' AND attempt = 1;",
    )
    .expect("same-state terminal update is allowed");
}

#[test]
fn jobs_runtime_columns_allow_first_write_and_reject_each_overwrite() {
    let initial_write = seeded();
    initial_write
        .execute_batch(
            "UPDATE jobs SET runtime_instance_id = 'runtime-first', pid = 101,
                             process_start_time = 202, process_group_id = 303,
                             nonce = 'nonce-first', launched_unix = 404
             WHERE job_id = 'job-1' AND attempt = 1;",
        )
        .expect("initial runtime envelope write is allowed");

    for assignment in [
        "runtime_instance_id = 'runtime-second'",
        "pid = 102",
        "process_start_time = 203",
        "process_group_id = 304",
        "nonce = 'nonce-second'",
        "launched_unix = 405",
    ] {
        let conn = seeded();
        conn.execute_batch(
            "UPDATE jobs SET runtime_instance_id = 'runtime-first', pid = 101,
                             process_start_time = 202, process_group_id = 303,
                             nonce = 'nonce-first', launched_unix = 404
             WHERE job_id = 'job-1' AND attempt = 1;",
        )
        .expect("initial runtime envelope write is allowed");
        let sql = format!("UPDATE jobs SET {assignment} WHERE job_id = 'job-1' AND attempt = 1;");
        let err = conn
            .execute_batch(&sql)
            .expect_err("runtime envelope fields are immutable after first write");
        assert_constraint(&err, "C8: runtime envelope 只能寫一次");
    }
}

#[test]
fn jobs_terminal_collected_requires_result_and_cannot_be_reversed() {
    let conn = seeded();
    conn.execute_batch(
        "INSERT INTO job_results(job_id, attempt, result_seq, binding_json, outcome, acceptance, terminal_exit)
         VALUES ('job-1', 1, 20, '{}', 'completed', 'applied', 0);",
    )
    .expect("result setup");
    conn.execute_batch(
        "UPDATE jobs SET terminal_collected = 1 WHERE job_id = 'job-1' AND attempt = 1;",
    )
    .expect("0 to 1 is allowed when a result exists");
    conn.execute_batch(
        "UPDATE jobs SET terminal_collected = 1 WHERE job_id = 'job-1' AND attempt = 1;",
    )
    .expect("same-value update is allowed");
    let err = conn
        .execute_batch(
            "UPDATE jobs SET terminal_collected = 0 WHERE job_id = 'job-1' AND attempt = 1;",
        )
        .expect_err("terminal collection cannot be reversed");
    assert_constraint(&err, "C8: terminal 收取需先有結果且不可撤回");
}

#[test]
fn answer_requests_outcome_requires_one_complete_immutable_update() {
    for action in [
        "UPDATE answer_requests SET outcome = NULL, processed_seq = 21 WHERE request_id = 'answer-once'",
        "UPDATE answer_requests SET outcome = 'applied', processed_seq = NULL WHERE request_id = 'answer-once'",
        "UPDATE answer_requests SET outcome = 'applied', processed_seq = 21, claim_id = 'claim-2' WHERE request_id = 'answer-once'",
        "UPDATE answer_requests SET outcome = 'applied', processed_seq = 21, question_json = '{\"changed\":true}' WHERE request_id = 'answer-once'",
    ] {
        let conn = seeded();
        conn.execute_batch(
            "INSERT INTO answer_requests(request_id, claim_id, question_json, answer_json, origin, requested_seq)
             VALUES ('answer-once', 'claim-1', '{}', '{}', 'main_agent_cli', 20);",
        )
        .expect("pending answer request setup");
        let sql = format!("{action};");
        let err = conn
            .execute_batch(&sql)
            .expect_err("incomplete or identity-changing answer update must be rejected");
        assert_constraint(&err, "S7: 回答要求只能由未處理寫為已處理一次");
    }

    let conn = seeded();
    conn.execute_batch(
        "INSERT INTO answer_requests(request_id, claim_id, question_json, answer_json, origin, requested_seq)
         VALUES ('answer-once', 'claim-1', '{}', '{}', 'main_agent_cli', 20);
         UPDATE answer_requests SET outcome = 'applied', processed_seq = 21
         WHERE request_id = 'answer-once';",
    )
    .expect("one complete outcome write is allowed");
}

#[test]
fn cases_cover_every_update_or_delete_trigger_exactly_once() {
    let mut seen: Vec<&str> = CASES.iter().map(|c| c.trigger).collect();
    seen.sort_unstable();
    let before = seen.len();
    seen.dedup();
    assert_eq!(seen.len(), before, "duplicate trigger case");

    let covered: BTreeSet<&str> = CASES.iter().map(|c| c.trigger).collect();
    let expected: BTreeSet<&str> = IMMUTABLE_TRIGGERS.iter().copied().collect();
    assert_eq!(covered, expected);
}

#[test]
fn launch_pending_trigger_requires_current_for_set_and_ready_for_clear() {
    let conn = seeded();
    conn.execute_batch("UPDATE jobs SET is_current = 0 WHERE job_id = 'job-1' AND attempt = 1;")
        .unwrap();
    let err = conn
        .execute_batch(
            "UPDATE jobs SET launch_pending_seq = 20 WHERE job_id = 'job-1' AND attempt = 1;",
        )
        .expect_err("non-current jobs cannot enter launch-pending");
    assert_constraint(
        &err,
        "C8: launch 中登記只能在 ready 時改且只能登記 current 列",
    );

    let conn = seeded();
    conn.execute_batch(
        "UPDATE jobs SET launch_pending_seq = 20 WHERE job_id = 'job-1' AND attempt = 1;
         UPDATE jobs SET state = 'launched' WHERE job_id = 'job-1' AND attempt = 1;",
    )
    .unwrap();
    let err = conn
        .execute_batch(
            "UPDATE jobs SET launch_pending_seq = NULL WHERE job_id = 'job-1' AND attempt = 1;",
        )
        .expect_err("launch-pending can only be cleared while the job is ready");
    assert_constraint(
        &err,
        "C8: launch 中登記只能在 ready 時改且只能登記 current 列",
    );
}

#[test]
fn immutable_and_insert_guard_triggers_partition_schema_triggers() {
    let mut union: BTreeSet<&str> = IMMUTABLE_TRIGGERS.iter().copied().collect();
    let before = union.len() + INSERT_GUARD_TRIGGERS.len();
    union.extend(INSERT_GUARD_TRIGGERS.iter().copied());
    assert_eq!(union.len(), before, "two groups must be disjoint");
    let schema: BTreeSet<&str> = TRIGGERS.iter().copied().collect();
    assert_eq!(
        union, schema,
        "every §5 trigger belongs to exactly one group"
    );
}

// ---- 允許的一次性寫入（0→1）：trigger 不得誤擋合法路徑 ----

#[test]
fn candidate_accepts_exactly_once() {
    let conn = seeded();
    conn.execute_batch(
        "UPDATE candidates SET accepted_seq = 7, accepted_job_id = 'job-1', accepted_attempt = 1,
                               acceptance_json = '{}' WHERE candidate_id = 'cand-1';",
    )
    .expect("first acceptance must succeed");
    let err = conn
        .execute_batch("UPDATE candidates SET accepted_seq = 8 WHERE candidate_id = 'cand-1';")
        .expect_err("second acceptance must abort");
    assert!(
        err.to_string().contains("V1: 已接受 candidate 不可變"),
        "got: {err}"
    );
}

#[test]
fn evidence_accepts_exactly_once() {
    let conn = seeded();
    conn.execute_batch(
        "INSERT INTO job_results(job_id, attempt, result_seq, binding_json, outcome, payload_json,
                                acceptance, terminal_exit)
         VALUES ('job-1', 1, 1, '{}', 'completed', '{}', 'applied', 0);",
    )
    .expect("applied origin job result is required by G1");
    conn.execute_batch(
        "UPDATE evidence SET accepted = 1, accepted_seq = 7 WHERE evidence_id = 'ev-1';",
    )
    .expect("0→1 must succeed");
    let err = conn
        .execute_batch("UPDATE evidence SET accepted_seq = 8 WHERE evidence_id = 'ev-1';")
        .expect_err("second write must abort");
    assert!(
        err.to_string().contains("V1: 已接受 evidence 不可變"),
        "got: {err}"
    );
}

#[test]
fn git_operation_result_is_written_once() {
    let conn = seeded();
    conn.execute_batch(
        "INSERT INTO git_operations(operation_id, claim_id, kind, requested_seq)
         VALUES ('op-r', 'claim-1', 'archive', 3);",
    )
    .expect("request row");
    conn.execute_batch(
        "UPDATE git_operations SET result_kind = 'succeeded', completed_seq = 9 WHERE operation_id = 'op-r';",
    )
    .expect("NULL→value result must succeed");
    let err = conn
        .execute_batch(
            "UPDATE git_operations SET receipt_commit = 'c-2' WHERE operation_id = 'op-r';",
        )
        .expect_err("result is immutable once written");
    assert!(
        err.to_string().contains("V1: git 操作結果不可改寫"),
        "got: {err}"
    );
}

#[test]
fn plan_adoption_is_written_once() {
    let conn = seeded();
    conn.execute_batch(
        "INSERT INTO plans(plan_id, revision, claim_id, spec_version, workflow_identity,
                           content_json, content_digest, adopted_decision_id, created_seq)
         VALUES ('plan-z', 1, 'claim-1', 1, 'wf-1', '{}', 'd-z', NULL, 7);",
    )
    .expect("plan row");
    conn.execute_batch("UPDATE plans SET adopted_decision_id = 'dec-z' WHERE plan_id = 'plan-z';")
        .expect("first adoption must succeed");
    let err = conn
        .execute_batch("UPDATE plans SET adopted_decision_id = 'dec-y' WHERE plan_id = 'plan-z';")
        .expect_err("adopted plan is immutable");
    assert!(
        err.to_string().contains("V1: 已採信 plan 不可變"),
        "got: {err}"
    );
}

#[test]
fn claim_closes_exactly_once() {
    let conn = seeded();
    conn.execute_batch(
        "UPDATE claims SET closure_kind = 'done', closure_json = '{}', closure_seq = 9
         WHERE claim_id = 'claim-2';",
    )
    .expect("first closure must succeed");
    let err = conn
        .execute_batch("UPDATE claims SET closure_json = '{\"x\":1}' WHERE claim_id = 'claim-2';")
        .expect_err("second closure write must abort");
    assert!(err.to_string().contains("V1: 結案不可改寫"), "got: {err}");
}
