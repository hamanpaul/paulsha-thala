CREATE TABLE sequence (name TEXT PRIMARY KEY, next INTEGER NOT NULL CHECK (next >= 1));
INSERT INTO sequence(name, next) VALUES ('facts', 1);

CREATE TABLE specs (
  spec_id        TEXT    NOT NULL,
  version        INTEGER NOT NULL CHECK (version >= 1),
  content_json   TEXT    NOT NULL,
  content_digest TEXT    NOT NULL,
  derived_from_candidate_id TEXT,      -- P3 lineage；不加 FK（研究報告可來自另一 claim），store insert_spec 檢查存在
  created_seq    INTEGER NOT NULL,
  PRIMARY KEY (spec_id, version)
);
CREATE TRIGGER specs_immutable BEFORE UPDATE ON specs BEGIN SELECT RAISE(ABORT, 'V1: spec 版本不可就地修改'); END;
CREATE TRIGGER specs_no_delete BEFORE DELETE ON specs BEGIN SELECT RAISE(ABORT, 'V1: spec versions append-only'); END;

CREATE TABLE workflows (
  workflow_identity TEXT PRIMARY KEY,
  kind TEXT NOT NULL CHECK (kind IN ('classify_children','multi_producer_integrate','cross_validation','generate_select','compare_tournament','satisfy_until_done')),
  version INTEGER NOT NULL CHECK (version >= 1),
  definition_json TEXT NOT NULL
  -- 恰四欄；migration 測試斷言欄位集合（V5：無 runtime／retry／agent／model 欄）
);
CREATE TRIGGER workflows_immutable BEFORE UPDATE ON workflows BEGIN SELECT RAISE(ABORT, 'V5: workflow 定義不可變'); END;
CREATE TRIGGER workflows_no_delete BEFORE DELETE ON workflows BEGIN SELECT RAISE(ABORT, 'V1: workflows append-only'); END;

CREATE TABLE claims (
  claim_id         TEXT PRIMARY KEY,
  root_claim_id    TEXT NOT NULL REFERENCES claims(claim_id),
  parent_claim_id  TEXT REFERENCES claims(claim_id),
  issue_ref        TEXT,
  repo             TEXT NOT NULL,
  target_branch    TEXT NOT NULL,
  spec_id          TEXT NOT NULL,
  spec_version     INTEGER NOT NULL,
  workflow_identity TEXT NOT NULL REFERENCES workflows(workflow_identity),
  authorization_version INTEGER NOT NULL,
  created_seq      INTEGER NOT NULL,
  closure_kind     TEXT CHECK (closure_kind IN ('done','reject')),
  closure_json     TEXT,                -- DoneRecord 或 { reason, decided_by }
  closure_seq      INTEGER,
  CHECK ((closure_kind IS NULL) = (closure_seq IS NULL)),
  CHECK ((closure_kind IS NULL) = (closure_json IS NULL)),
  CHECK (closure_kind IS NOT 'reject' OR coalesce(length(trim(json_extract(closure_json, '$.reason'))), 0) > 0),
  FOREIGN KEY (spec_id, spec_version) REFERENCES specs(spec_id, version)
);
CREATE INDEX claims_root ON claims(root_claim_id);
CREATE INDEX claims_parent ON claims(parent_claim_id);
CREATE INDEX claims_open_by_target ON claims(repo, target_branch) WHERE closure_kind IS NULL;
CREATE TRIGGER claims_closure_immutable BEFORE UPDATE OF closure_kind, closure_json, closure_seq ON claims
  WHEN OLD.closure_kind IS NOT NULL BEGIN SELECT RAISE(ABORT, 'V1: 結案不可改寫'); END;
CREATE TRIGGER claims_identity_immutable BEFORE UPDATE OF claim_id, root_claim_id, parent_claim_id, repo, target_branch, workflow_identity ON claims
  BEGIN SELECT RAISE(ABORT, 'V1: claim 身分不可改寫'); END;
CREATE TRIGGER claims_no_delete BEFORE DELETE ON claims BEGIN SELECT RAISE(ABORT, 'V1: claims append-only'); END;

CREATE TABLE authorization (
  claim_id       TEXT NOT NULL REFERENCES claims(claim_id),
  version        INTEGER NOT NULL CHECK (version >= 1),
  content_json   TEXT NOT NULL,
  content_digest TEXT NOT NULL,
  decision_id    TEXT,
  created_seq    INTEGER NOT NULL,
  PRIMARY KEY (claim_id, version)
);
CREATE TRIGGER authorization_immutable BEFORE UPDATE ON authorization BEGIN SELECT RAISE(ABORT, 'V1: 授權版本不可就地修改'); END;
CREATE TRIGGER authorization_no_delete BEFORE DELETE ON authorization BEGIN SELECT RAISE(ABORT, 'V1: authorization append-only'); END;

CREATE TABLE preparations (                  -- §12.1 表名保留；M1 只有最小欄位（P3 邏輯在 M7，以 0002+ 追加欄位）
  preparation_id   TEXT PRIMARY KEY,
  spec_draft_json  TEXT NOT NULL,
  created_seq      INTEGER NOT NULL
);
CREATE TRIGGER preparations_no_delete BEFORE DELETE ON preparations BEGIN SELECT RAISE(ABORT, 'V1: preparations append-only'); END;

CREATE TABLE budgets (
  budget_id      TEXT PRIMARY KEY,
  scope          TEXT NOT NULL CHECK (scope IN ('preparation','round','claim','api')),
  claim_id       TEXT REFERENCES claims(claim_id),
  preparation_id TEXT REFERENCES preparations(preparation_id),
  round_no       INTEGER,
  provider       TEXT,
  limit_units    INTEGER NOT NULL CHECK (limit_units >= 0),
  CHECK (
    (scope = 'preparation' AND preparation_id IS NOT NULL AND claim_id IS NULL AND provider IS NULL) OR
    (scope = 'claim'       AND claim_id IS NOT NULL AND preparation_id IS NULL AND provider IS NULL) OR
    (scope = 'round'       AND claim_id IS NOT NULL AND round_no IS NOT NULL AND preparation_id IS NULL) OR
    (scope = 'api'         AND provider IS NOT NULL AND claim_id IS NULL AND preparation_id IS NULL)
  )
);
CREATE TRIGGER budgets_no_delete BEFORE DELETE ON budgets BEGIN SELECT RAISE(ABORT, 'V1: budgets append-only'); END;

CREATE TABLE plans (
  plan_id        TEXT NOT NULL,
  revision       INTEGER NOT NULL CHECK (revision >= 1),
  claim_id       TEXT NOT NULL REFERENCES claims(claim_id),
  spec_version   INTEGER NOT NULL,
  workflow_identity TEXT NOT NULL REFERENCES workflows(workflow_identity),
  content_json   TEXT NOT NULL,         -- stages、gate_pins、acceptance_mapping、merge_strategy、required_closing_operations、tasks、planning_risk、skill_list_digest
  content_digest TEXT NOT NULL,
  adopted_decision_id TEXT,             -- NULL = 尚未採信；寫入一次
  created_seq    INTEGER NOT NULL,
  PRIMARY KEY (plan_id, revision)
);
CREATE INDEX plans_claim ON plans(claim_id, revision);
CREATE TRIGGER plans_immutable_once_adopted BEFORE UPDATE ON plans
  WHEN OLD.adopted_decision_id IS NOT NULL BEGIN SELECT RAISE(ABORT, 'V1: 已採信 plan 不可變'); END;
CREATE TRIGGER plans_content_immutable BEFORE UPDATE OF content_json, content_digest, spec_version, workflow_identity ON plans
  BEGIN SELECT RAISE(ABORT, 'V1: plan 內容不可改寫；請建新 revision'); END;
CREATE TRIGGER plans_no_delete BEFORE DELETE ON plans BEGIN SELECT RAISE(ABORT, 'V1: plans append-only'); END;

CREATE TABLE candidates (
  candidate_id   TEXT PRIMARY KEY,
  claim_id       TEXT NOT NULL REFERENCES claims(claim_id),
  kind           TEXT NOT NULL CHECK (kind IN ('git','blob')),
  tree_id        TEXT, base_commit TEXT, work_diff_id TEXT,
  content_hash   TEXT, artifact_type TEXT,
  spec_version   INTEGER NOT NULL,
  lineage_json   TEXT NOT NULL,
  created_seq    INTEGER NOT NULL,
  accepted_seq   INTEGER,
  accepted_job_id TEXT, accepted_attempt INTEGER,
  acceptance_json TEXT,
  CHECK ((kind='git'  AND tree_id IS NOT NULL AND base_commit IS NOT NULL AND work_diff_id IS NOT NULL AND content_hash IS NULL)
      OR (kind='blob' AND content_hash IS NOT NULL AND artifact_type IS NOT NULL AND tree_id IS NULL)),
  CHECK ((accepted_seq IS NULL) = (accepted_job_id IS NULL)),
  CHECK ((accepted_seq IS NULL) = (acceptance_json IS NULL))
);
CREATE UNIQUE INDEX candidates_git_identity  ON candidates(claim_id, tree_id, base_commit) WHERE kind='git';
CREATE UNIQUE INDEX candidates_blob_identity ON candidates(claim_id, content_hash, artifact_type) WHERE kind='blob';
-- V1：accepted 後整列不可變；未 accepted 只允許寫入 accepted_* 一次（其餘欄位凍結）
CREATE TRIGGER candidates_immutable_when_accepted BEFORE UPDATE ON candidates
  WHEN OLD.accepted_seq IS NOT NULL BEGIN SELECT RAISE(ABORT, 'V1: 已接受 candidate 不可變'); END;
CREATE TRIGGER candidates_identity_immutable BEFORE UPDATE OF candidate_id, claim_id, kind, tree_id, base_commit, work_diff_id, content_hash, artifact_type, spec_version, lineage_json, created_seq ON candidates
  BEGIN SELECT RAISE(ABORT, 'V1: candidate 身分不可改寫'); END;
CREATE TRIGGER candidates_no_delete BEFORE DELETE ON candidates BEGIN SELECT RAISE(ABORT, 'V1: candidates append-only'); END;

CREATE TABLE candidate_edges (
  parent_candidate_id TEXT NOT NULL REFERENCES candidates(candidate_id),
  child_candidate_id  TEXT NOT NULL REFERENCES candidates(candidate_id),
  kind TEXT NOT NULL CHECK (kind IN ('resync','conflict_resolution','chain_input','selection','child_output')),
  PRIMARY KEY (parent_candidate_id, child_candidate_id, kind)
);
CREATE TRIGGER candidate_edges_no_delete BEFORE DELETE ON candidate_edges BEGIN SELECT RAISE(ABORT, 'V1: candidate edges append-only'); END;

CREATE TABLE ship_candidates (
  ship_candidate_id   TEXT PRIMARY KEY,
  claim_id            TEXT NOT NULL REFERENCES claims(claim_id),
  source_candidate_id TEXT NOT NULL REFERENCES candidates(candidate_id),
  repo TEXT NOT NULL, target_branch TEXT NOT NULL,
  expected_target_commit TEXT NOT NULL,
  strategy TEXT NOT NULL CHECK (strategy IN ('merge_commit','squash','rebase')),
  result_tree TEXT NOT NULL,
  conflict_json TEXT,
  created_seq INTEGER NOT NULL,
  UNIQUE (source_candidate_id, expected_target_commit, strategy)
);
CREATE TRIGGER ship_candidates_immutable BEFORE UPDATE ON ship_candidates BEGIN SELECT RAISE(ABORT, 'V8: ship candidate 不可變'); END;
CREATE TRIGGER ship_candidates_no_delete BEFORE DELETE ON ship_candidates BEGIN SELECT RAISE(ABORT, 'V8: ship candidates append-only'); END;

CREATE TABLE jobs (
  job_id   TEXT NOT NULL,
  attempt  INTEGER NOT NULL CHECK (attempt >= 1),
  claim_id TEXT NOT NULL REFERENCES claims(claim_id),
  stage_id TEXT NOT NULL,
  persona  TEXT NOT NULL CHECK (persona IN ('planner','builder','reviewer')),
  agent_harness TEXT NOT NULL, agent_model TEXT NOT NULL,
  shell TEXT NOT NULL CHECK (shell IN ('bash','powershell')),
  stage_contract_digest TEXT NOT NULL,
  input_manifest_digest TEXT NOT NULL,
  input_manifest_json   TEXT NOT NULL,
  skill_list_digest TEXT NOT NULL,     -- 指向 snapshots(kind='skill_list') 的 body digest；store insert_job 檢查存在
  reservation_id TEXT NOT NULL,
  generation INTEGER NOT NULL DEFAULT 0 CHECK (generation >= 0),
  state TEXT NOT NULL CHECK (state IN ('ready','launched','terminal')),
  is_current INTEGER NOT NULL DEFAULT 1 CHECK (is_current IN (0,1)),
  terminal_collected INTEGER NOT NULL DEFAULT 0 CHECK (terminal_collected IN (0,1)),
  runtime_instance_id TEXT, pid INTEGER, process_start_time INTEGER, process_group_id INTEGER, nonce TEXT,  -- RuntimeEnvelope（M1 只存）
  created_seq INTEGER NOT NULL,
  PRIMARY KEY (job_id, attempt)
);
CREATE INDEX jobs_claim_stage ON jobs(claim_id, stage_id, attempt);
CREATE UNIQUE INDEX jobs_runtime_identity ON jobs(runtime_instance_id, pid, process_start_time, nonce) WHERE runtime_instance_id IS NOT NULL;
CREATE TRIGGER jobs_binding_immutable BEFORE UPDATE OF job_id, attempt, claim_id, stage_id, persona, agent_harness, agent_model, stage_contract_digest, input_manifest_digest, input_manifest_json, skill_list_digest, reservation_id ON jobs
  BEGIN SELECT RAISE(ABORT, 'V4: job 綁定欄位不可改寫'); END;
CREATE TRIGGER jobs_no_delete BEFORE DELETE ON jobs BEGIN SELECT RAISE(ABORT, 'V1: jobs append-only'); END;

CREATE TABLE job_results (
  job_id TEXT NOT NULL, attempt INTEGER NOT NULL,
  result_seq INTEGER NOT NULL,
  binding_json TEXT NOT NULL,
  outcome TEXT NOT NULL CHECK (outcome IN ('completed','failed')),
  payload_json TEXT,
  failure_class TEXT CHECK (failure_class IS NULL OR failure_class IN ('rate_limited','weekly_quota_low','weekly_quota_exhausted','capacity','auth','sandbox','executor_config','model_unavailable','model_mismatch','contract_violation','output_invalid','timeout','process_crash','input_mutation','branch_mutation','unknown')),
  used_skills_json TEXT NOT NULL DEFAULT '[]',
  acceptance TEXT NOT NULL CHECK (acceptance IN ('applied','history_only')),   -- 在 insert 時由 accept_job_result 決定（同一交易）
  mismatch_json TEXT,
  PRIMARY KEY (job_id, attempt, result_seq),
  FOREIGN KEY (job_id, attempt) REFERENCES jobs(job_id, attempt),
  CHECK ((outcome = 'failed') = (failure_class IS NOT NULL))
);
CREATE TRIGGER job_results_immutable BEFORE UPDATE ON job_results BEGIN SELECT RAISE(ABORT, 'V1: job 結果不可改寫'); END;
CREATE TRIGGER job_results_no_delete BEFORE DELETE ON job_results BEGIN SELECT RAISE(ABORT, 'V1: job 結果 append-only'); END;

CREATE TABLE evidence (
  evidence_id  TEXT PRIMARY KEY,
  claim_id     TEXT NOT NULL REFERENCES claims(claim_id),
  subject_kind TEXT NOT NULL CHECK (subject_kind IN ('candidate','ship_candidate','spec')),
  subject_id   TEXT NOT NULL,
  producer_kind TEXT NOT NULL CHECK (producer_kind IN ('gate','reviewer')),
  gate_identity TEXT,
  review_round  INTEGER,
  origin_job_id TEXT NOT NULL, origin_attempt INTEGER NOT NULL,
  criteria_json TEXT NOT NULL,
  required_surfaces_json TEXT NOT NULL,       -- { surface: digest }
  verdict TEXT NOT NULL CHECK (verdict IN ('pass','fail')),
  findings_json TEXT NOT NULL DEFAULT '[]',
  provenance_json TEXT NOT NULL,
  freshness_json TEXT,
  accepted INTEGER NOT NULL DEFAULT 0 CHECK (accepted IN (0,1)),
  created_seq INTEGER NOT NULL,
  accepted_seq INTEGER,
  CHECK ((producer_kind='gate' AND gate_identity IS NOT NULL) OR (producer_kind='reviewer' AND review_round IS NOT NULL)),
  CHECK ((accepted = 1) = (accepted_seq IS NOT NULL)),
  FOREIGN KEY (origin_job_id, origin_attempt) REFERENCES jobs(job_id, attempt)
);
CREATE INDEX evidence_subject ON evidence(subject_kind, subject_id);
CREATE INDEX evidence_claim_round ON evidence(claim_id, producer_kind, review_round);
-- V1：accepted=1 後不可變；0→1 只允許一次且只能改 accepted/accepted_seq
CREATE TRIGGER evidence_immutable_when_accepted BEFORE UPDATE ON evidence
  WHEN OLD.accepted = 1 BEGIN SELECT RAISE(ABORT, 'V1: 已接受 evidence 不可變'); END;
CREATE TRIGGER evidence_content_immutable BEFORE UPDATE OF evidence_id, claim_id, subject_kind, subject_id, producer_kind, gate_identity, review_round, origin_job_id, origin_attempt, criteria_json, required_surfaces_json, verdict, findings_json, provenance_json, freshness_json, created_seq ON evidence
  BEGIN SELECT RAISE(ABORT, 'V1: evidence 內容不可改寫'); END;
CREATE TRIGGER evidence_no_delete BEFORE DELETE ON evidence BEGIN SELECT RAISE(ABORT, 'V1: evidence append-only'); END;

CREATE TABLE snapshots (
  snapshot_id  TEXT PRIMARY KEY,
  kind TEXT NOT NULL CHECK (kind IN ('git_target_tip','pull_request','quota','agent_capability','provider_status','skill_list')),
  observed_seq INTEGER NOT NULL,
  freshness_class TEXT NOT NULL CHECK (freshness_class IN ('resource_race','correctness')),
  body_json TEXT NOT NULL,
  body_digest TEXT NOT NULL          -- skill_list 時 = SkillListSnapshot::list_digest()
);
CREATE INDEX snapshots_kind_seq ON snapshots(kind, observed_seq DESC);
CREATE INDEX snapshots_body_digest ON snapshots(body_digest);
CREATE TRIGGER snapshots_immutable BEFORE UPDATE ON snapshots BEGIN SELECT RAISE(ABORT, 'V1: snapshot 不可改寫'); END;
CREATE TRIGGER snapshots_no_delete BEFORE DELETE ON snapshots BEGIN SELECT RAISE(ABORT, 'V1: snapshots append-only'); END;

CREATE TABLE judgements (                    -- §12.1 表名；Rust 型別 Judgment（CLAUDE.md 對照）
  judgment_id TEXT PRIMARY KEY,
  claim_id    TEXT REFERENCES claims(claim_id),
  point TEXT NOT NULL CHECK (point IN ('claim_or_skip','task_type_and_default_workflow','sizing_and_usage_forecast','agent_model_selection','review_finding_classification','failure_classification','pr_comment_blocking','cost_control_option_evaluation','model_capability_evidence','conflict_resolution_scope')),
  request_json TEXT NOT NULL,
  reply_kind TEXT NOT NULL CHECK (reply_kind IN ('answer','unavailable','not_qualified')),
  answer_json TEXT,
  qualification_json TEXT,
  outcome TEXT NOT NULL CHECK (outcome IN ('adopted','fallback','ask_main_agent')),
  ask_reason TEXT CHECK (ask_reason IS NULL OR ask_reason IN ('unavailable','not_qualified','key_mismatch','not_authorized','no_deterministic_rule')),
  created_seq INTEGER NOT NULL,
  CHECK ((outcome = 'ask_main_agent') = (ask_reason IS NOT NULL)),
  CHECK (outcome <> 'adopted' OR (reply_kind = 'answer' AND qualification_json IS NOT NULL))   -- 只有有 key 的 Answer 能被採用
);
CREATE TRIGGER judgements_immutable BEFORE UPDATE ON judgements BEGIN SELECT RAISE(ABORT, 'V1: 判斷不可改寫'); END;
CREATE TRIGGER judgements_no_delete BEFORE DELETE ON judgements BEGIN SELECT RAISE(ABORT, 'V1: 判斷 append-only'); END;

CREATE TABLE decisions (
  decision_id TEXT PRIMARY KEY,
  claim_id    TEXT REFERENCES claims(claim_id),
  kind TEXT NOT NULL CHECK (kind IN ('final_approval','derived_approval','reject','spec_adopted','plan_adopted','authorization_changed','child_claim_authorized','blocked_resolved','finding_disposition_override')),
  content_json TEXT NOT NULL,
  original_decision_id TEXT REFERENCES decisions(decision_id),
  source_candidate_id  TEXT REFERENCES candidates(candidate_id),
  resolution_diff_digest TEXT,                 -- derived_approval 必填且非空（conflict-resolution diff 的 digest）
  reviewer_evidence_id TEXT REFERENCES evidence(evidence_id),
  judgment_id          TEXT REFERENCES judgements(judgment_id),
  authorization_version INTEGER,
  created_seq INTEGER NOT NULL,
  CHECK (kind <> 'derived_approval' OR (original_decision_id IS NOT NULL AND source_candidate_id IS NOT NULL AND resolution_diff_digest IS NOT NULL AND length(resolution_diff_digest) = 64 AND reviewer_evidence_id IS NOT NULL AND judgment_id IS NOT NULL AND authorization_version IS NOT NULL)),  -- P4 六綁定
  CHECK (kind <> 'final_approval' OR source_candidate_id IS NOT NULL),
  CHECK (kind <> 'reject' OR coalesce(length(trim(json_extract(content_json, '$.reason'))), 0) > 0)
);
-- P4：派生核准只能綁「已採用的 conflict_resolution_scope 判斷」；DeterministicFallback／unavailable／key 不符的判斷列都不能當綁定對象
CREATE TRIGGER decisions_derived_requires_adopted_conflict_judgment BEFORE INSERT ON decisions
  WHEN NEW.kind = 'derived_approval' AND NOT EXISTS (
    SELECT 1 FROM judgements j WHERE j.judgment_id = NEW.judgment_id
      AND j.point = 'conflict_resolution_scope' AND j.reply_kind = 'answer' AND j.outcome = 'adopted')
  BEGIN SELECT RAISE(ABORT, 'P4: derived approval 必須綁已採用的 conflict_resolution_scope 判斷'); END;
-- P4：new source candidate 必須是 conflict_resolution 子代
CREATE TRIGGER decisions_derived_requires_conflict_resolution_candidate BEFORE INSERT ON decisions
  WHEN NEW.kind = 'derived_approval' AND NOT EXISTS (
    SELECT 1 FROM candidates c WHERE c.candidate_id = NEW.source_candidate_id
      AND json_extract(c.lineage_json, '$.origin.kind') = 'conflict_resolution')
  BEGIN SELECT RAISE(ABORT, 'P4: derived approval 的 source candidate 必須是 conflict resolution 子代'); END;
CREATE TRIGGER decisions_immutable BEFORE UPDATE ON decisions BEGIN SELECT RAISE(ABORT, 'V1: 主 agent 決定不可改寫'); END;
CREATE TRIGGER decisions_no_delete BEFORE DELETE ON decisions BEGIN SELECT RAISE(ABORT, 'V1: 主 agent 決定 append-only'); END;

CREATE TABLE git_operations (
  operation_id TEXT PRIMARY KEY,
  claim_id TEXT NOT NULL REFERENCES claims(claim_id),
  kind TEXT NOT NULL CHECK (kind IN ('form_ship_candidate','create_pull_request','merge','close_issue','archive','create_candidate_ref','recycle_candidate_ref','delete_branch')),
  repo TEXT, target_branch TEXT,
  expected_source_commit TEXT,
  expected_target_commit TEXT,
  strategy TEXT CHECK (strategy IS NULL OR strategy IN ('merge_commit','squash','rebase')),
  expected_result_kind TEXT CHECK (expected_result_kind IS NULL OR expected_result_kind IN ('merge_commit','result_tree')),
  expected_result_id   TEXT,
  ship_candidate_id TEXT REFERENCES ship_candidates(ship_candidate_id),
  requested_seq INTEGER NOT NULL,
  result_kind TEXT CHECK (result_kind IS NULL OR result_kind IN ('succeeded','failed')),
  receipt_commit TEXT, receipt_tree TEXT, receipt_strategy TEXT,
  result_ship_candidate_id TEXT REFERENCES ship_candidates(ship_candidate_id),  -- form_ship_candidate 成功時
  result_pr_number INTEGER,
  failure_json TEXT,                          -- 只有 definitive failure（§4 GitOperationFailure）；模糊結果不寫入，列保持 result_kind IS NULL
  completed_seq INTEGER,
  CHECK (kind <> 'merge' OR (expected_source_commit IS NOT NULL AND expected_target_commit IS NOT NULL AND strategy IS NOT NULL AND expected_result_kind IS NOT NULL AND ship_candidate_id IS NOT NULL)),
  CHECK (kind <> 'form_ship_candidate' OR (expected_source_commit IS NOT NULL AND expected_target_commit IS NOT NULL AND strategy IS NOT NULL)),
  CHECK ((result_kind IS NULL) = (completed_seq IS NULL))
);
CREATE INDEX git_operations_claim ON git_operations(claim_id, requested_seq);
-- 結果只能寫一次：NULL→值 允許，之後任何 UPDATE 拒絕；請求欄位永遠凍結
CREATE TRIGGER git_operations_result_immutable BEFORE UPDATE ON git_operations
  WHEN OLD.result_kind IS NOT NULL BEGIN SELECT RAISE(ABORT, 'V1: git 操作結果不可改寫'); END;
CREATE TRIGGER git_operations_request_immutable BEFORE UPDATE OF operation_id, claim_id, kind, repo, target_branch, expected_source_commit, expected_target_commit, strategy, expected_result_kind, expected_result_id, ship_candidate_id, requested_seq ON git_operations
  BEGIN SELECT RAISE(ABORT, 'V1: git 操作請求不可改寫'); END;
CREATE TRIGGER git_operations_no_delete BEFORE DELETE ON git_operations BEGIN SELECT RAISE(ABORT, 'V1: git 操作 append-only'); END;

CREATE TABLE budget_ledger (
  entry_id TEXT PRIMARY KEY,
  budget_id TEXT NOT NULL REFERENCES budgets(budget_id),
  reservation_id TEXT NOT NULL,
  kind TEXT NOT NULL CHECK (kind IN ('estimate','reserve','bind','usage','settle','release')),
  amount INTEGER NOT NULL CHECK (amount >= 0),
  job_id TEXT, attempt INTEGER,
  settlement_key TEXT UNIQUE,                   -- settle 必填："{job}:{attempt}:terminal" → 冪等（§12.6）
  seq INTEGER NOT NULL,
  CHECK ((kind = 'settle') = (settlement_key IS NOT NULL)),
  CHECK (kind NOT IN ('bind','usage','settle') OR (job_id IS NOT NULL AND attempt IS NOT NULL)),
  FOREIGN KEY (job_id, attempt) REFERENCES jobs(job_id, attempt)
);
CREATE INDEX budget_ledger_reservation ON budget_ledger(reservation_id, seq);
CREATE TRIGGER budget_ledger_immutable BEFORE UPDATE ON budget_ledger BEGIN SELECT RAISE(ABORT, 'V1: ledger append-only'); END;
CREATE TRIGGER budget_ledger_no_delete BEFORE DELETE ON budget_ledger BEGIN SELECT RAISE(ABORT, 'V1: ledger append-only'); END;

CREATE TABLE merge_queue (                    -- 不是歷史表；critical section 由順序推導，無狀態欄
  repo TEXT NOT NULL, target_branch TEXT NOT NULL,
  claim_id TEXT NOT NULL REFERENCES claims(claim_id),
  ready_seq INTEGER NOT NULL,
  PRIMARY KEY (repo, target_branch, claim_id),
  UNIQUE (repo, target_branch, ready_seq)
);
CREATE INDEX merge_queue_order ON merge_queue(repo, target_branch, ready_seq);

CREATE TABLE notifications (                  -- V7：提示而非 authority；可整表刪除而不影響查詢
  notification_seq INTEGER PRIMARY KEY AUTOINCREMENT,
  claim_id TEXT,
  kind TEXT NOT NULL,
  cursor_seq INTEGER NOT NULL                 -- 指向 facts seq，consumer 以查詢重讀
);

PRAGMA user_version = 1;
