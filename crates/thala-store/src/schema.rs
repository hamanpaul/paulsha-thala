//! §5 SQLite schema 常數（規格 §5「§5 常數」）。
//!
//! `TABLES`／`TRIGGERS` 與 `migrations/0001_init.sql` 逐字對應；migration 測試以名稱集合斷言兩者一致。
//! 名稱依 SQL 檔案的出現順序排列。

/// §12.1 表名（16 張）與 §12.6 允許的小表（5 張），共 21 張。`sqlite_sequence` 不在此列。
pub const TABLES: &[&str] = &[
    "sequence",
    "specs",
    "workflows",
    "claims",
    "authorization",
    "preparations",
    "budgets",
    "plans",
    "candidates",
    "candidate_edges",
    "ship_candidates",
    "jobs",
    "job_results",
    "evidence",
    "snapshots",
    "judgements",
    "decisions",
    "git_operations",
    "budget_ledger",
    "merge_queue",
    "notifications",
];

/// 本檔所有 `CREATE TRIGGER` 名稱（V1／V4／V5／V8／P4 守護 trigger）。
pub const TRIGGERS: &[&str] = &[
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
    "decisions_derived_requires_adopted_conflict_judgment",
    "decisions_derived_requires_conflict_resolution_candidate",
    "decisions_immutable",
    "decisions_no_delete",
    "git_operations_result_immutable",
    "git_operations_request_immutable",
    "git_operations_no_delete",
    "budget_ledger_immutable",
    "budget_ledger_no_delete",
];
