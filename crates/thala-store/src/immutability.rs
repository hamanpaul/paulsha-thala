//! 不可變性 trigger 名稱常數（規格 §2.3「V1 trigger 名稱常數（測試輔助）」）。
//!
//! `IMMUTABLE_TRIGGERS`：所有在 UPDATE／DELETE 時 RAISE(ABORT) 的守護 trigger（含 V1／V4／V5／V8 標記者）。
//! `INSERT_GUARD_TRIGGERS`：P4 的 BEFORE INSERT trigger（限定 derived approval 只能出現在 conflict flow）。
//! 兩者合起來必須等於 `schema::TRIGGERS`；`tests/immutability.rs` 斷言此事。

/// UPDATE／DELETE 守護 trigger（29 個）。
pub const IMMUTABLE_TRIGGERS: &[&str] = &[
    "specs_immutable",
    "workflows_immutable",
    "claims_closure_immutable",
    "claims_identity_immutable",
    "authorization_immutable",
    "plans_immutable_once_adopted",
    "plans_content_immutable",
    "candidates_immutable_when_accepted",
    "candidates_identity_immutable",
    "candidates_no_delete",
    "ship_candidates_immutable",
    "ship_candidates_no_delete",
    "jobs_binding_immutable",
    "job_results_immutable",
    "job_results_no_delete",
    "evidence_immutable_when_accepted",
    "evidence_content_immutable",
    "evidence_no_delete",
    "snapshots_immutable",
    "snapshots_no_delete",
    "judgements_immutable",
    "judgements_no_delete",
    "decisions_immutable",
    "decisions_no_delete",
    "git_operations_result_immutable",
    "git_operations_request_immutable",
    "git_operations_no_delete",
    "budget_ledger_immutable",
    "budget_ledger_no_delete",
];

/// P4 BEFORE INSERT 守護 trigger（2 個）。
pub const INSERT_GUARD_TRIGGERS: &[&str] = &[
    "decisions_derived_requires_adopted_conflict_judgment",
    "decisions_derived_requires_conflict_resolution_candidate",
];
