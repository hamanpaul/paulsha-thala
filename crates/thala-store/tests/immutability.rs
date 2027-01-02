//! 不可變性 trigger 測試（規格 §5 設計要點 1、§11 C `immutability.rs`）。
//!
//! 每個守護 trigger 一個案例：先 insert（setup），再 UPDATE 或 DELETE（action），
//! 期望 `ConstraintViolation` 且訊息為該 trigger 的 RAISE 文字（確認確實是該 trigger 擋下）。
//! 另有「允許的一次性寫入」正向案例，證明 trigger 不會誤擋合法的 0→1 寫入。

mod common;

use std::collections::BTreeSet;

use common::{assert_constraint, seeded};
use rusqlite::ffi::ErrorCode;
use thala_store::immutability::{
    IMMUTABLE_TRIGGERS, INSERT_GUARD_TRIGGERS, MUTATION_AUDIT_TRIGGERS,
};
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
        trigger: "pauses_apply_once",
        setup: "INSERT INTO pauses(repo,opened_seq,opened_unix,opened_by,reason) VALUES ('a',1,1,'cli','檢查')",
        action: "UPDATE pauses SET reason='改寫', applied_seq=2, applied_unix=2",
        needle: "暫停請求只能套用及結束一次",
    },
    Case {
        trigger: "pauses_no_delete",
        setup: "INSERT INTO pauses(repo,opened_seq,opened_unix,opened_by,reason) VALUES ('a',1,1,'cli','檢查')",
        action: "DELETE FROM pauses",
        needle: "不可刪除暫停紀錄",
    },
    Case {
        trigger: "memory_bundles_immutable",
        setup: "INSERT INTO memory_bundles VALUES (printf('%064d', 1),'[]',1)",
        action: "UPDATE memory_bundles SET body_json='[1]'",
        needle: "不可改寫附給 job 的經驗",
    },
    Case {
        trigger: "memory_bundles_no_delete",
        setup: "INSERT INTO memory_bundles VALUES (printf('%064d', 1),'[]',1)",
        action: "DELETE FROM memory_bundles",
        needle: "不可刪除附給 job 的經驗",
    },
    Case {
        trigger: "memory_usage_immutable",
        setup: "INSERT INTO memory_usage SELECT job_id,attempt,1,'applied',1 FROM jobs LIMIT 1",
        action: "UPDATE memory_usage SET usage='not_read'",
        needle: "不可改寫經驗的使用回報",
    },
    Case {
        trigger: "memory_usage_no_delete",
        setup: "INSERT INTO memory_usage SELECT job_id,attempt,1,'applied',1 FROM jobs LIMIT 1",
        action: "DELETE FROM memory_usage",
        needle: "不可刪除經驗的使用回報",
    },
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

const M4_CASES: &[Case] = &[
    Case {
        trigger: "subscription_reservations_released_once",
        setup: "INSERT INTO subscription_reservations(job_id, attempt, subscription, slot, quota_pct, ledger_reservation_id, reserved_seq)
                VALUES ('job-1', 1, 'sub-1', 0, 50, 'ledger-res-1', 20);
                UPDATE subscription_reservations SET released_seq = 21 WHERE job_id = 'job-1' AND attempt = 1;",
        action: "UPDATE subscription_reservations SET released_seq = 22 WHERE job_id = 'job-1' AND attempt = 1;",
        needle: "M4: subscription reservation release 只能寫入一次",
    },
    Case {
        trigger: "job_api_reservations_immutable",
        setup: "INSERT INTO job_api_reservations(job_id, attempt, budget_id, reservation_id, profile)
                VALUES ('job-1', 1, 'b-1', 'api-res-1', 'default');",
        action: "UPDATE job_api_reservations SET profile = 'changed' WHERE job_id = 'job-1' AND attempt = 1;",
        needle: "M4: job API reservation 不可變",
    },
    Case {
        trigger: "job_api_reservations_no_delete",
        setup: "INSERT INTO job_api_reservations(job_id, attempt, budget_id, reservation_id, profile)
                VALUES ('job-1', 1, 'b-1', 'api-res-1', 'default');",
        action: "DELETE FROM job_api_reservations WHERE job_id = 'job-1' AND attempt = 1;",
        needle: "M4: job API reservation append-only",
    },
    Case {
        trigger: "job_usage_immutable",
        setup: "INSERT INTO job_usage(job_id, attempt, agent_harness, agent_model, source, input_tokens, output_tokens,
                                      cache_read_tokens, cache_write_tokens, settled_units, recorded_seq)
                VALUES ('job-1', 1, 'codex', 'model-x', 'api_response', 1, 2, 0, 0, 3, 20);",
        action: "UPDATE job_usage SET input_tokens = 4 WHERE job_id = 'job-1' AND attempt = 1;",
        needle: "M4: job usage 不可變",
    },
    Case {
        trigger: "job_usage_no_delete",
        setup: "INSERT INTO job_usage(job_id, attempt, agent_harness, agent_model, source, input_tokens, output_tokens,
                                      cache_read_tokens, cache_write_tokens, settled_units, recorded_seq)
                VALUES ('job-1', 1, 'codex', 'model-x', 'api_response', 1, 2, 0, 0, 3, 20);",
        action: "DELETE FROM job_usage WHERE job_id = 'job-1' AND attempt = 1;",
        needle: "M4: job usage append-only",
    },
    Case {
        trigger: "job_selection_traces_immutable",
        setup: "INSERT INTO job_selection_traces(job_id, attempt, trace_json) VALUES ('job-1', 1, '{}');",
        action: "UPDATE job_selection_traces SET trace_json = '{\"changed\":true}' WHERE job_id = 'job-1' AND attempt = 1;",
        needle: "M4: job selection trace 不可變",
    },
    Case {
        trigger: "job_selection_traces_no_delete",
        setup: "INSERT INTO job_selection_traces(job_id, attempt, trace_json) VALUES ('job-1', 1, '{}');",
        action: "DELETE FROM job_selection_traces WHERE job_id = 'job-1' AND attempt = 1;",
        needle: "M4: job selection trace append-only",
    },
    Case {
        trigger: "uid_leases_processes_cleared_once",
        setup: "INSERT INTO uid_leases(lease_id, pool, uid, gid, job_id, attempt, leased_seq)
                VALUES ('lease-1', 'builder', 51001, 51001, 'job-1', 1, 20);
                UPDATE uid_leases SET processes_cleared_seq = 21 WHERE lease_id = 'lease-1';",
        action: "UPDATE uid_leases SET processes_cleared_seq = 22 WHERE lease_id = 'lease-1';",
        needle: "M4: processes_cleared_seq 只能寫入一次",
    },
    Case {
        trigger: "uid_leases_released_once",
        setup: "INSERT INTO uid_leases(lease_id, pool, uid, gid, job_id, attempt, leased_seq)
                VALUES ('lease-1', 'builder', 51001, 51001, 'job-1', 1, 20);
                UPDATE uid_leases SET released_seq = 21 WHERE lease_id = 'lease-1';",
        action: "UPDATE uid_leases SET released_seq = 22 WHERE lease_id = 'lease-1';",
        needle: "M4: uid lease release 只能寫入一次",
    },
    Case {
        trigger: "credential_grants_state_forward_only",
        setup: "INSERT INTO credential_grants(grant_id, job_id, attempt, harness, files_json, state, seq)
                VALUES ('grant-1', 'job-1', 1, 'codex', '[]', 'revoked', 20);",
        action: "UPDATE credential_grants SET state = 'materialized' WHERE grant_id = 'grant-1';",
        needle: "M4: credential grant state 只能前進",
    },
    Case {
        trigger: "release_records_immutable",
        setup: "INSERT INTO release_records(release_id, manifest_json, binary_sha256, installed_seq)
                VALUES ('release-1', '{}', 'sha-1', 20);",
        action: "UPDATE release_records SET binary_sha256 = 'sha-2' WHERE release_id = 'release-1';",
        needle: "M4: release record 不可變",
    },
    Case {
        trigger: "release_records_no_delete",
        setup: "INSERT INTO release_records(release_id, manifest_json, binary_sha256, installed_seq)
                VALUES ('release-1', '{}', 'sha-1', 20);",
        action: "DELETE FROM release_records WHERE release_id = 'release-1';",
        needle: "M4: release records append-only",
    },
    Case {
        trigger: "release_requests_processed_once",
        setup: "INSERT INTO release_requests(request_seq, kind, payload_json, origin, requested_unix)
                VALUES (20, 'manual_restore', '{}', 'test', 20);
                UPDATE release_requests SET processed_unix = 21, outcome = 'done' WHERE request_seq = 20;",
        action: "UPDATE release_requests SET processed_unix = 22 WHERE request_seq = 20;",
        needle: "M4: release request processed_unix 只能寫入一次",
    },
    Case {
        trigger: "release_promotions_backup_sha256_once",
        setup: "INSERT INTO release_records(release_id, manifest_json, binary_sha256, installed_seq)
                VALUES ('release-1', '{}', 'sha-1', 20);
                INSERT INTO release_promotions(promotion_id, to_release, approved_sha256, origin, state, requested_seq, updated_seq)
                VALUES ('promotion-1', 'release-1', 'sha-1', 'test', 'requested', 20, 20);
                UPDATE release_promotions SET backup_sha256 = 'backup-1' WHERE promotion_id = 'promotion-1';",
        action: "UPDATE release_promotions SET backup_sha256 = 'backup-2' WHERE promotion_id = 'promotion-1';",
        needle: "M4: release promotion backup_sha256 只能寫入一次",
    },
    Case {
        trigger: "release_promotions_state_forward_only",
        setup: "INSERT INTO release_records(release_id, manifest_json, binary_sha256, installed_seq)
                VALUES ('release-1', '{}', 'sha-1', 20);
                INSERT INTO release_promotions(promotion_id, to_release, approved_sha256, origin, state, requested_seq, updated_seq)
                VALUES ('promotion-1', 'release-1', 'sha-1', 'test', 'requested', 20, 20);",
        action: "UPDATE release_promotions SET state = 'healthy' WHERE promotion_id = 'promotion-1';",
        needle: "M4: release promotion state 只能依序前進",
    },
    Case {
        trigger: "image_builtin_releases_immutable",
        setup: "INSERT INTO release_records(release_id, manifest_json, binary_sha256, installed_seq)
                VALUES ('release-1', '{}', 'sha-1', 20);
                INSERT INTO image_builtin_releases(image_build_id, release_id, first_seen_seq)
                VALUES ('image-1', 'release-1', 21);",
        action: "UPDATE image_builtin_releases SET first_seen_seq = 22 WHERE image_build_id = 'image-1';",
        needle: "M4: image builtin release 不可變",
    },
    Case {
        trigger: "image_builtin_releases_no_delete",
        setup: "INSERT INTO release_records(release_id, manifest_json, binary_sha256, installed_seq)
                VALUES ('release-1', '{}', 'sha-1', 20);
                INSERT INTO image_builtin_releases(image_build_id, release_id, first_seen_seq)
                VALUES ('image-1', 'release-1', 21);",
        action: "DELETE FROM image_builtin_releases WHERE image_build_id = 'image-1';",
        needle: "M4: image builtin releases append-only",
    },
    Case {
        trigger: "image_adoptions_immutable",
        setup: "INSERT INTO release_records(release_id, manifest_json, binary_sha256, installed_seq)
                VALUES ('release-1', '{}', 'sha-1', 20);
                INSERT INTO image_adoptions(adopted_seq, image_build_id, release_id)
                VALUES (21, 'image-1', 'release-1');",
        action: "UPDATE image_adoptions SET image_build_id = 'image-2' WHERE adopted_seq = 21;",
        needle: "M4: image adoption 不可變",
    },
    Case {
        trigger: "image_adoptions_no_delete",
        setup: "INSERT INTO release_records(release_id, manifest_json, binary_sha256, installed_seq)
                VALUES ('release-1', '{}', 'sha-1', 20);
                INSERT INTO image_adoptions(adopted_seq, image_build_id, release_id)
                VALUES (21, 'image-1', 'release-1');",
        action: "DELETE FROM image_adoptions WHERE adopted_seq = 21;",
        needle: "M4: image adoptions append-only",
    },
    Case {
        trigger: "dispatch_gates_closed_once",
        setup: "INSERT INTO dispatch_gates(gate_id, reason, origin, detail, opened_seq)
                VALUES ('gate-1', 'drain', 'test', '', 20);
                UPDATE dispatch_gates SET closed_seq = 21 WHERE gate_id = 'gate-1';",
        action: "UPDATE dispatch_gates SET closed_seq = 22 WHERE gate_id = 'gate-1';",
        needle: "M4: dispatch gate close 只能寫入一次",
    },
    Case {
        trigger: "merge_intents_immutable",
        setup: "INSERT INTO git_operations(operation_id, claim_id, kind, requested_seq)
                VALUES ('op-merge', 'claim-1', 'archive', 20);
                INSERT INTO merge_intents(operation_id, planned_commit, planned_tree, expected_old, strategy, created_seq)
                VALUES ('op-merge', 'commit-1', 'tree-1', 'old-1', 'merge_commit', 21);",
        action: "UPDATE merge_intents SET planned_commit = 'commit-2' WHERE operation_id = 'op-merge';",
        needle: "M4: merge intent 不可變",
    },
    Case {
        trigger: "merge_intents_no_delete",
        setup: "INSERT INTO git_operations(operation_id, claim_id, kind, requested_seq)
                VALUES ('op-merge', 'claim-1', 'archive', 20);
                INSERT INTO merge_intents(operation_id, planned_commit, planned_tree, expected_old, strategy, created_seq)
                VALUES ('op-merge', 'commit-1', 'tree-1', 'old-1', 'merge_commit', 21);",
        action: "DELETE FROM merge_intents WHERE operation_id = 'op-merge';",
        needle: "M4: merge intents append-only",
    },
    Case {
        trigger: "ship_refs_recycled_once",
        setup: "INSERT INTO ship_candidates(ship_candidate_id, claim_id, source_candidate_id, repo, target_branch,
                                           expected_target_commit, strategy, result_tree, created_seq)
                VALUES ('ship-1', 'claim-1', 'cand-1', 'org/repo', 'main', 'target-1', 'merge_commit', 'tree-1', 20);
                INSERT INTO ship_refs(ship_candidate_id, claim_id, ref_name, created_seq)
                VALUES ('ship-1', 'claim-1', 'refs/heads/ship-1', 21);
                UPDATE ship_refs SET recycled_seq = 22 WHERE ship_candidate_id = 'ship-1';",
        action: "UPDATE ship_refs SET recycled_seq = 23 WHERE ship_candidate_id = 'ship-1';",
        needle: "M4: ship ref recycle 只能寫入一次",
    },
    Case {
        trigger: "forge_refresh_requests_served_once",
        setup: "INSERT INTO forge_refresh_requests(request_id, object_key, reason, requested_seq)
                VALUES ('refresh-1', 'pr:1', 'manual', 20);
                UPDATE forge_refresh_requests SET served_seq = 21 WHERE request_id = 'refresh-1';",
        action: "UPDATE forge_refresh_requests SET served_seq = 22 WHERE request_id = 'refresh-1';",
        needle: "M4: forge refresh served_seq 只能寫入一次",
    },
    Case {
        trigger: "volume_identity_immutable",
        setup: "INSERT INTO volume_identity(singleton, volume_set_key, created_unix) VALUES (1, 'volume-1', 20);",
        action: "UPDATE volume_identity SET volume_set_key = 'volume-2' WHERE singleton = 1;",
        needle: "M4: volume identity 不可變",
    },
    Case {
        trigger: "volume_identity_no_delete",
        setup: "INSERT INTO volume_identity(singleton, volume_set_key, created_unix) VALUES (1, 'volume-1', 20);",
        action: "DELETE FROM volume_identity WHERE singleton = 1;",
        needle: "M4: volume identity append-only",
    },
    Case {
        trigger: "forge_api_windows_requests_forward_only",
        setup: "INSERT INTO forge_api_windows(window_start_unix, requests) VALUES (20, 3);",
        action: "UPDATE forge_api_windows SET requests = 2 WHERE window_start_unix = 20;",
        needle: "M4: forge API requests 只能增加",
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
    for case in CASES.iter().chain(M4_CASES) {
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
fn m4_release_promotion_restored_from_backup_is_the_only_terminal_rewrite() {
    let conn = seeded();
    conn.execute_batch(
        "INSERT INTO release_records(release_id, manifest_json, binary_sha256, installed_seq)
         VALUES ('release-restore', '{}', 'sha-1', 20);
         INSERT INTO release_promotions(promotion_id, to_release, approved_sha256, origin, state,
                                        requested_seq, updated_seq)
         VALUES ('promotion-restore', 'release-restore', 'sha-1', 'test', 'healthy', 20, 20);
         UPDATE release_promotions SET state = 'rolled_back', reason = 'restored_from_backup'
         WHERE promotion_id = 'promotion-restore';",
    )
    .expect("restored_from_backup may terminate a nonterminal promotion");
    let state: String = conn
        .query_row(
            "SELECT state FROM release_promotions WHERE promotion_id = 'promotion-restore'",
            [],
            |row| row.get(0),
        )
        .expect("read restored promotion");
    assert_eq!(state, "rolled_back");

    let conn = seeded();
    conn.execute_batch(
        "INSERT INTO release_records(release_id, manifest_json, binary_sha256, installed_seq)
         VALUES ('release-no-restore', '{}', 'sha-1', 20);
         INSERT INTO release_promotions(promotion_id, to_release, approved_sha256, origin, state,
                                        requested_seq, updated_seq)
         VALUES ('promotion-no-restore', 'release-no-restore', 'sha-1', 'test', 'healthy', 20, 20);",
    )
    .expect("promotion setup");
    let error = conn
        .execute_batch(
            "UPDATE release_promotions SET state = 'rolled_back', reason = 'other'
             WHERE promotion_id = 'promotion-no-restore';",
        )
        .expect_err("terminal rewrite needs the restore reason");
    assert_constraint(&error, "M4: release promotion state 只能依序前進");
}

#[test]
fn m4_release_promotion_transition_matrix_matches_contract() {
    let allowed_edges = [
        ("requested", "waiting_drain"),
        ("requested", "backed_up"),
        ("requested", "switched"),
        ("requested", "refused"),
        ("waiting_drain", "backed_up"),
        ("waiting_drain", "switched"),
        ("waiting_drain", "refused"),
        ("backed_up", "switched"),
        ("backed_up", "rolling_back"),
        ("backed_up", "refused"),
        ("switched", "healthy"),
        ("switched", "rolling_back"),
        ("healthy", "rolling_back"),
        ("rolling_back", "rolled_back"),
    ];
    for (from, to) in allowed_edges {
        let conn = seeded();
        conn.execute_batch(
            "INSERT INTO release_records(release_id, manifest_json, binary_sha256, installed_seq)
             VALUES ('release-matrix', '{}', 'sha-matrix', 20);",
        )
        .expect("release setup");
        conn.execute(
            "INSERT INTO release_promotions(promotion_id, to_release, approved_sha256, origin,
                                            state, requested_seq, updated_seq)
             VALUES ('promotion-matrix', 'release-matrix', 'sha-matrix', 'test', ?1, 20, 20)",
            [from],
        )
        .expect("promotion setup");
        conn.execute(
            "UPDATE release_promotions SET state = ?1, updated_seq = 21
             WHERE promotion_id = 'promotion-matrix'",
            [to],
        )
        .unwrap_or_else(|error| panic!("allowed release promotion edge {from} -> {to}: {error}"));
    }

    for from in [
        "requested",
        "waiting_drain",
        "backed_up",
        "switched",
        "healthy",
        "rolling_back",
    ] {
        let conn = seeded();
        conn.execute_batch(
            "INSERT INTO release_records(release_id, manifest_json, binary_sha256, installed_seq)
             VALUES ('release-restore-matrix', '{}', 'sha-restore', 20);",
        )
        .expect("release setup");
        conn.execute(
            "INSERT INTO release_promotions(promotion_id, to_release, approved_sha256, origin,
                                            state, requested_seq, updated_seq)
             VALUES ('promotion-restore-matrix', 'release-restore-matrix', 'sha-restore',
                     'test', ?1, 20, 20)",
            [from],
        )
        .expect("promotion setup");
        conn.execute(
            "UPDATE release_promotions SET state = 'rolled_back', reason = 'restored_from_backup',
                                           updated_seq = 21
             WHERE promotion_id = 'promotion-restore-matrix'",
            [],
        )
        .unwrap_or_else(|error| panic!("restore rewrite from {from}: {error}"));
    }

    let states = [
        "requested",
        "waiting_drain",
        "backed_up",
        "switched",
        "healthy",
        "rolling_back",
        "rolled_back",
        "refused",
    ];
    for terminal in ["rolled_back", "refused"] {
        for next in states.into_iter().filter(|next| *next != terminal) {
            let conn = seeded();
            conn.execute_batch(
                "INSERT INTO release_records(release_id, manifest_json, binary_sha256, installed_seq)
                 VALUES ('release-terminal-matrix', '{}', 'sha-terminal', 20);",
            )
            .expect("release setup");
            conn.execute(
                "INSERT INTO release_promotions(promotion_id, to_release, approved_sha256, origin,
                                                state, requested_seq, updated_seq)
                 VALUES ('promotion-terminal-matrix', 'release-terminal-matrix', 'sha-terminal',
                         'test', ?1, 20, 20)",
                [terminal],
            )
            .expect("terminal promotion setup");
            let reason = (next == "rolled_back").then_some("restored_from_backup");
            let error = conn
                .execute(
                    "UPDATE release_promotions SET state = ?1, reason = ?2, updated_seq = 21
                     WHERE promotion_id = 'promotion-terminal-matrix'",
                    rusqlite::params![next, reason],
                )
                .unwrap_err();
            assert_constraint(&error, "M4: release promotion state 只能依序前進");
        }
    }
}

/// M5（0006）的 62 個 UPDATE／DELETE 守護觸發器：(trigger, 表, 是否 UPDATE, RAISE 訊息)。
/// 每個案例都會實際插入一列、再實際 UPDATE／DELETE，並斷言錯誤訊息逐字等於該觸發器的 RAISE 文字。
const M5_CASES: &[(&str, &str, bool, &str)] = &[
    (
        "measurement_freezes_immutable",
        "measurement_freezes",
        true,
        "M5: 凍結列只允許 active 1→0 一次",
    ),
    (
        "measurement_freezes_no_delete",
        "measurement_freezes",
        false,
        "M5: 凍結列 append-only",
    ),
    (
        "measurement_lanes_immutable",
        "measurement_lanes",
        true,
        "M5: lane 只允許 closed_unix 寫入一次",
    ),
    (
        "measurement_lanes_no_delete",
        "measurement_lanes",
        false,
        "M5: lane append-only",
    ),
    (
        "claim_clock_immutable",
        "claim_clock",
        true,
        "M5: 提交時間不可改寫",
    ),
    (
        "claim_clock_no_delete",
        "claim_clock",
        false,
        "M5: 提交時間 append-only",
    ),
    (
        "claim_lanes_immutable",
        "claim_lanes",
        true,
        "M5: claim lane 不可改寫",
    ),
    (
        "claim_lanes_no_delete",
        "claim_lanes",
        false,
        "M5: claim lane append-only",
    ),
    (
        "cohort_issue_events_immutable",
        "cohort_issue_events",
        true,
        "M5: issue 事件不可改寫",
    ),
    (
        "cohort_issue_events_no_delete",
        "cohort_issue_events",
        false,
        "M5: issue 事件 append-only",
    ),
    (
        "claim_spec_inputs_immutable",
        "claim_spec_inputs",
        true,
        "M5: spec 輸入不可改寫",
    ),
    (
        "claim_spec_inputs_no_delete",
        "claim_spec_inputs",
        false,
        "M5: spec 輸入 append-only",
    ),
    (
        "job_result_clock_immutable",
        "job_result_clock",
        true,
        "M5: job 終態時間不可改寫",
    ),
    (
        "job_result_clock_no_delete",
        "job_result_clock",
        false,
        "M5: job 終態時間 append-only",
    ),
    (
        "decision_clock_immutable",
        "decision_clock",
        true,
        "M5: decision 時間不可改寫",
    ),
    (
        "decision_clock_no_delete",
        "decision_clock",
        false,
        "M5: decision 時間 append-only",
    ),
    (
        "approval_waits_immutable",
        "approval_waits",
        true,
        "M5: 等待紀錄不可改寫",
    ),
    (
        "approval_waits_no_delete",
        "approval_waits",
        false,
        "M5: 等待紀錄 append-only",
    ),
    (
        "suspension_spans_end_once",
        "suspension_spans",
        true,
        "M5: 暫停時段只允許結束一次",
    ),
    (
        "suspension_spans_no_delete",
        "suspension_spans",
        false,
        "M5: 暫停時段 append-only",
    ),
    (
        "interventions_immutable",
        "interventions",
        true,
        "M5: 介入紀錄不可改寫",
    ),
    (
        "interventions_no_delete",
        "interventions",
        false,
        "M5: 介入紀錄 append-only",
    ),
    (
        "intervention_follow_ups_immutable",
        "intervention_follow_ups",
        true,
        "M5: follow-up 不可改寫",
    ),
    (
        "intervention_follow_ups_no_delete",
        "intervention_follow_ups",
        false,
        "M5: follow-up append-only",
    ),
    (
        "follow_up_issue_checks_immutable",
        "follow_up_issue_checks",
        true,
        "M5: issue 讀回快照不可改寫",
    ),
    (
        "follow_up_issue_checks_no_delete",
        "follow_up_issue_checks",
        false,
        "M5: issue 讀回快照 append-only",
    ),
    (
        "intervention_retractions_immutable",
        "intervention_retractions",
        true,
        "M5: 沖銷紀錄不可改寫",
    ),
    (
        "intervention_retractions_no_delete",
        "intervention_retractions",
        false,
        "M5: 沖銷紀錄 append-only",
    ),
    (
        "mutation_audit_immutable",
        "mutation_audit",
        true,
        "M5: mutation audit 不可改寫",
    ),
    (
        "mutation_audit_rollups_immutable",
        "mutation_audit_rollups",
        true,
        "M5: rollup 不可改寫",
    ),
    (
        "mutation_audit_rollups_no_delete",
        "mutation_audit_rollups",
        false,
        "M5: rollup append-only",
    ),
    (
        "mutation_audit_delete_rolled_up_only",
        "mutation_audit",
        false,
        "M5: mutation audit 只能刪除已彙總的成對範圍",
    ),
    (
        "mutation_audit_retractions_immutable",
        "mutation_audit_retractions",
        true,
        "M5: 稽核沖銷不可改寫",
    ),
    (
        "mutation_audit_retractions_no_delete",
        "mutation_audit_retractions",
        false,
        "M5: 稽核沖銷 append-only",
    ),
    (
        "worktree_digests_immutable",
        "worktree_digests",
        true,
        "M5: worktree 摘要不可改寫",
    ),
    (
        "worktree_digests_no_delete",
        "worktree_digests",
        false,
        "M5: worktree 摘要 append-only",
    ),
    (
        "harvest_digest_events_immutable",
        "harvest_digest_events",
        true,
        "M5: harvest 摘要事件不可改寫",
    ),
    (
        "harvest_digest_events_no_delete",
        "harvest_digest_events",
        false,
        "M5: harvest 摘要事件 append-only",
    ),
    (
        "ops_chain_receipts_immutable",
        "ops_chain_receipts",
        true,
        "M5: ops 簽收不可改寫",
    ),
    (
        "ops_chain_receipts_no_delete",
        "ops_chain_receipts",
        false,
        "M5: ops 簽收 append-only",
    ),
    (
        "isolation_probes_immutable",
        "isolation_probes",
        true,
        "M5: 探針紀錄不可改寫",
    ),
    (
        "isolation_probes_no_delete",
        "isolation_probes",
        false,
        "M5: 探針紀錄 append-only",
    ),
    (
        "egress_samples_immutable",
        "egress_samples",
        true,
        "M5: 外連樣本不可改寫",
    ),
    (
        "egress_samples_no_delete",
        "egress_samples",
        false,
        "M5: 外連樣本 append-only",
    ),
    (
        "egress_resolutions_immutable",
        "egress_resolutions",
        true,
        "M5: 外連白名單解析不可改寫",
    ),
    (
        "egress_resolutions_no_delete",
        "egress_resolutions",
        false,
        "M5: 外連白名單解析 append-only",
    ),
    (
        "egress_verdicts_immutable",
        "egress_verdicts",
        true,
        "M5: 外連判定不可改寫",
    ),
    (
        "egress_verdicts_no_delete",
        "egress_verdicts",
        false,
        "M5: 外連判定 append-only",
    ),
    (
        "provider_throttle_events_immutable",
        "provider_throttle_events",
        true,
        "M5: 限流事件不可改寫",
    ),
    (
        "provider_throttle_events_no_delete",
        "provider_throttle_events",
        false,
        "M5: 限流事件 append-only",
    ),
    (
        "envelope_observations_immutable",
        "envelope_observations",
        true,
        "M5: 包絡觀測不可改寫",
    ),
    (
        "envelope_observations_no_delete",
        "envelope_observations",
        false,
        "M5: 包絡觀測 append-only",
    ),
    (
        "capability_tier_sets_immutable",
        "capability_tier_sets",
        true,
        "M5: tier 表紀錄不可改寫",
    ),
    (
        "capability_tier_sets_no_delete",
        "capability_tier_sets",
        false,
        "M5: tier 表紀錄 append-only",
    ),
    (
        "judgment_shadow_inputs_immutable",
        "judgment_shadow_inputs",
        true,
        "M5: shadow 輸入不可改寫",
    ),
    (
        "judgment_shadow_inputs_no_delete",
        "judgment_shadow_inputs",
        false,
        "M5: shadow 輸入 append-only",
    ),
    (
        "judgment_proxy_events_immutable",
        "judgment_proxy_events",
        true,
        "M5: 代理事件不可改寫",
    ),
    (
        "judgment_proxy_events_no_delete",
        "judgment_proxy_events",
        false,
        "M5: 代理事件 append-only",
    ),
    (
        "judgment_provider_calls_immutable",
        "judgment_provider_calls",
        true,
        "M5: provider 呼叫紀錄不可改寫",
    ),
    (
        "judgment_provider_calls_no_delete",
        "judgment_provider_calls",
        false,
        "M5: provider 呼叫紀錄 append-only",
    ),
    (
        "judgment_shadow_results_immutable",
        "judgment_shadow_results",
        true,
        "M5: shadow 結果不可改寫",
    ),
    (
        "judgment_shadow_results_no_delete",
        "judgment_shadow_results",
        false,
        "M5: shadow 結果 append-only",
    ),
    (
        "budget_holds_immutable",
        "budget_holds",
        true,
        "M5: hold 紀錄不可改寫",
    ),
    (
        "budget_holds_no_delete",
        "budget_holds",
        false,
        "M5: hold 紀錄 append-only",
    ),
    (
        "child_claim_spawns_immutable",
        "child_claim_spawns",
        true,
        "M5: 子 claim spawn 紀錄不可改寫",
    ),
    (
        "child_claim_spawns_no_delete",
        "child_claim_spawns",
        false,
        "M5: 子 claim spawn 紀錄 append-only",
    ),
    (
        "review_quality_immutable",
        "review_quality",
        true,
        "M5: quality 紀錄不可改寫",
    ),
    (
        "review_quality_no_delete",
        "review_quality",
        false,
        "M5: quality 紀錄 append-only",
    ),
    (
        "isolation_incidents_immutable",
        "isolation_incidents",
        true,
        "M5: 隔離事故紀錄 append-only",
    ),
    (
        "isolation_incidents_no_delete",
        "isolation_incidents",
        false,
        "M5: 隔離事故紀錄 append-only",
    ),
    (
        "isolation_incident_resolutions_immutable",
        "isolation_incident_resolutions",
        true,
        "M5: 隔離事故紀錄 append-only",
    ),
    (
        "isolation_incident_resolutions_no_delete",
        "isolation_incident_resolutions",
        false,
        "M5: 隔離事故紀錄 append-only",
    ),
    (
        "isolation_incident_cleanups_immutable",
        "isolation_incident_cleanups",
        true,
        "M5: 隔離事故紀錄 append-only",
    ),
    (
        "isolation_incident_cleanups_no_delete",
        "isolation_incident_cleanups",
        false,
        "M5: 隔離事故紀錄 append-only",
    ),
];

/// 對 M5 表插入一列「通用填值」列：關閉 CHECK／FK 只為了能建出一列來測 UPDATE／DELETE 守護；
/// 該表的 BEFORE INSERT 守護觸發器（INSERT_GUARD）在測試連線上先移除——它們各自有拒絕反例。
/// 回傳一個可用於 `SET col = col` 的欄位名。
fn insert_generic_row(conn: &rusqlite::Connection, table: &str) -> String {
    conn.execute_batch("PRAGMA foreign_keys = OFF; PRAGMA ignore_check_constraints = ON;")
        .unwrap();
    let guards: Vec<String> = {
        let mut stmt = conn
            .prepare(
                "SELECT name FROM sqlite_master WHERE type = 'trigger' AND tbl_name = ?1
                   AND upper(sql) LIKE '%BEFORE INSERT%'",
            )
            .unwrap();
        let rows: Vec<String> = stmt
            .query_map([table], |r| r.get(0))
            .unwrap()
            .map(Result::unwrap)
            .collect();
        rows
    };
    for guard in guards {
        conn.execute_batch(&format!("DROP TRIGGER {guard};"))
            .unwrap();
    }
    let mut columns: Vec<(String, String, bool, bool, bool)> = Vec::new();
    {
        let mut stmt = conn
            .prepare(&format!("PRAGMA table_info({table})"))
            .unwrap();
        let rows = stmt
            .query_map([], |r| {
                Ok((
                    r.get::<_, String>(1)?,
                    r.get::<_, String>(2)?,
                    r.get::<_, i64>(3)? != 0,
                    r.get::<_, Option<String>>(4)?.is_some(),
                    r.get::<_, i64>(5)? != 0,
                ))
            })
            .unwrap();
        for row in rows {
            columns.push(row.unwrap());
        }
    }
    let first = columns[0].0.clone();
    let pk_count = columns.iter().filter(|c| c.4).count();
    let mut names = Vec::new();
    let mut values = Vec::new();
    for (name, ty, not_null, has_default, pk) in &columns {
        let integer_pk = *pk && pk_count == 1 && ty.eq_ignore_ascii_case("INTEGER");
        if integer_pk || (!*not_null && !*pk) || (*has_default && !*pk) {
            continue;
        }
        names.push(name.clone());
        values.push(match ty.to_ascii_uppercase().as_str() {
            "INTEGER" => "1",
            "REAL" => "1.0",
            "BLOB" => "x'00'",
            _ => "'x'",
        });
    }
    conn.execute_batch(&format!(
        "INSERT INTO {table}({}) VALUES ({});",
        names.join(", "),
        values.join(", ")
    ))
    .unwrap_or_else(|error| panic!("generic insert into {table}: {error}"));
    first
}

#[test]
fn m5_immutable_triggers_each_fire_on_real_update_or_delete() {
    for (trigger, table, is_update, needle) in M5_CASES {
        let conn = seeded();
        let column = insert_generic_row(&conn, table);
        let action = if *is_update {
            format!("UPDATE {table} SET {column} = {column};")
        } else {
            format!("DELETE FROM {table};")
        };
        let error = conn
            .execute_batch(&action)
            .expect_err(&format!("{trigger}: {action} must be rejected"));
        assert_constraint(&error, needle);
        // 觸發器確實存在於資料庫中（不是別的觸發器擋下同一句話）。
        let exists: bool = conn
            .query_row(
                "SELECT count(*) = 1 FROM sqlite_master WHERE type = 'trigger' AND name = ?1 AND tbl_name = ?2",
                [trigger, table],
                |r| r.get(0),
            )
            .unwrap();
        assert!(exists, "{trigger} missing on {table}");
    }
}

#[test]
fn m5_conditional_triggers_allow_only_their_single_legal_write() {
    // measurement_freezes：只允許 active 1→0 一次，其餘欄位不可動。
    let conn = seeded();
    insert_generic_row(&conn, "measurement_freezes");
    let error = conn
        .execute_batch("UPDATE measurement_freezes SET target_repo = 'org/other';")
        .unwrap_err();
    assert_constraint(&error, "M5: 凍結列只允許 active 1→0 一次");
    let error = conn
        .execute_batch("UPDATE measurement_freezes SET active = 0, rc_build_id = 'changed';")
        .unwrap_err();
    assert_constraint(&error, "M5: 凍結列只允許 active 1→0 一次");
    conn.execute_batch("UPDATE measurement_freezes SET active = 0;")
        .unwrap();
    let error = conn
        .execute_batch("UPDATE measurement_freezes SET active = 0;")
        .unwrap_err();
    assert_constraint(&error, "M5: 凍結列只允許 active 1→0 一次");

    // measurement_lanes：只允許 closed_unix 寫入一次，其餘欄位（reason、signoff…）不可動。
    let conn = seeded();
    insert_generic_row(&conn, "measurement_lanes");
    for sql in [
        "UPDATE measurement_lanes SET reason = 'changed';",
        "UPDATE measurement_lanes SET closed_unix = 9, reason = 'changed';",
        "UPDATE measurement_lanes SET closed_unix = 9, signoff = 'changed';",
        "UPDATE measurement_lanes SET closed_unix = 9, kind = 'changed';",
        "UPDATE measurement_lanes SET closed_unix = 9, opened_unix = 99;",
    ] {
        let error = conn.execute_batch(sql).unwrap_err();
        assert_constraint(&error, "M5: lane 只允許 closed_unix 寫入一次");
    }
    conn.execute_batch("UPDATE measurement_lanes SET closed_unix = 9;")
        .unwrap();
    let error = conn
        .execute_batch("UPDATE measurement_lanes SET closed_unix = 10;")
        .unwrap_err();
    assert_constraint(&error, "M5: lane 只允許 closed_unix 寫入一次");

    // suspension_spans：只允許 ended_unix 寫入一次。
    let conn = seeded();
    insert_generic_row(&conn, "suspension_spans");
    for sql in [
        "UPDATE suspension_spans SET cause = 'changed';",
        "UPDATE suspension_spans SET ended_unix = 9, cause = 'changed';",
        "UPDATE suspension_spans SET ended_unix = 9, start_reason = 'changed';",
        "UPDATE suspension_spans SET ended_unix = 9, started_unix = 99;",
        "UPDATE suspension_spans SET ended_unix = NULL;",
    ] {
        let error = conn.execute_batch(sql).unwrap_err();
        assert_constraint(&error, "M5: 暫停時段只允許結束一次");
    }
    conn.execute_batch("UPDATE suspension_spans SET ended_unix = 9;")
        .unwrap();
    let error = conn
        .execute_batch("UPDATE suspension_spans SET ended_unix = 10;")
        .unwrap_err();
    assert_constraint(&error, "M5: 暫停時段只允許結束一次");
}

const M6_CASES: &[(&str, &str, bool, &str)] = &[
    (
        "scheduling_policy_versions_immutable",
        "scheduling_policy_versions",
        true,
        "不可更新",
    ),
    (
        "scheduling_policy_versions_no_delete",
        "scheduling_policy_versions",
        false,
        "不可刪除",
    ),
    (
        "scheduling_events_immutable",
        "scheduling_events",
        true,
        "不可更新",
    ),
    (
        "scheduling_events_no_delete",
        "scheduling_events",
        false,
        "不可刪除",
    ),
];

#[test]
fn m6_immutable_triggers_each_fire_on_real_update_or_delete() {
    for (trigger, table, is_update, needle) in M6_CASES {
        let conn = seeded();
        let column = insert_generic_row(&conn, table);
        let action = if *is_update {
            format!("UPDATE {table} SET {column} = {column};")
        } else {
            format!("DELETE FROM {table};")
        };
        let error = conn.execute_batch(&action).expect_err(trigger);
        assert_constraint(&error, needle);
    }
}

#[test]
fn cases_cover_every_update_or_delete_trigger_exactly_once() {
    let mut seen: Vec<&str> = CASES
        .iter()
        .chain(M4_CASES)
        .map(|case| case.trigger)
        .chain(M5_CASES.iter().map(|case| case.0))
        .chain(M6_CASES.iter().map(|case| case.0))
        .collect();
    seen.sort_unstable();
    let before = seen.len();
    seen.dedup();
    assert_eq!(seen.len(), before, "duplicate trigger case");

    let covered: BTreeSet<&str> = CASES
        .iter()
        .chain(M4_CASES)
        .map(|case| case.trigger)
        .chain(M5_CASES.iter().map(|case| case.0))
        .chain(M6_CASES.iter().map(|case| case.0))
        .collect();
    let expected: BTreeSet<&str> = IMMUTABLE_TRIGGERS.iter().copied().collect();
    assert_eq!(covered, expected);
    assert_eq!(M5_CASES.len(), 74);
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
    let before = union.len() + INSERT_GUARD_TRIGGERS.len() + MUTATION_AUDIT_TRIGGERS.len();
    union.extend(INSERT_GUARD_TRIGGERS.iter().copied());
    union.extend(MUTATION_AUDIT_TRIGGERS.iter().copied());
    assert_eq!(union.len(), before, "three groups must be disjoint");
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
