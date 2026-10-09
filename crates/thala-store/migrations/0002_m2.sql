-- WP2 SQLite schema: additive columns, ordered table rebuilds, then cross-table guards.
-- Keep the five stages in §5.3 order. Do not enable legacy_alter_table to bypass rename checks.

-- Stage 1: additive columns and triggers that only inspect their own inserted row / stable tables.
ALTER TABLE jobs ADD COLUMN expected_build_id TEXT;
CREATE TRIGGER jobs_expected_build_immutable BEFORE UPDATE OF expected_build_id ON jobs
  BEGIN SELECT RAISE(ABORT, 'V4: job 綁定欄位不可改寫'); END;
CREATE TRIGGER jobs_expected_build_matches_manifest BEFORE INSERT ON jobs
  WHEN NEW.expected_build_id IS NOT json_extract(NEW.input_manifest_json, '$.expected_build')
  BEGIN SELECT RAISE(ABORT, 'V4: expected_build_id 必須等於 input manifest 內容'); END;

ALTER TABLE job_results ADD COLUMN actual_build_id TEXT;
ALTER TABLE job_results ADD COLUMN terminal_exit INTEGER;
CREATE TRIGGER job_results_actual_build_matches_binding BEFORE INSERT ON job_results
  WHEN NEW.actual_build_id IS NOT json_extract(NEW.binding_json, '$.actual_build')
  BEGIN SELECT RAISE(ABORT, 'V4: actual_build_id 必須等於 binding 內容'); END;
CREATE TRIGGER job_results_build_id_mismatch_is_history_only BEFORE INSERT ON job_results
  WHEN EXISTS (
    SELECT 1 FROM jobs j
    WHERE j.job_id = NEW.job_id AND j.attempt = NEW.attempt
      AND j.expected_build_id IS NOT NULL
      AND (NEW.actual_build_id IS NULL OR NEW.actual_build_id <> j.expected_build_id)
  ) AND (NEW.acceptance <> 'history_only' OR instr(coalesce(NEW.mismatch_json, ''), '"build_id"') = 0)
  BEGIN SELECT RAISE(ABORT, 'C4: test-target-mismatch 的結果只能留歷史'); END;

ALTER TABLE claims ADD COLUMN child_name TEXT;
CREATE UNIQUE INDEX claims_child_name ON claims(parent_claim_id, child_name) WHERE child_name IS NOT NULL;
CREATE TRIGGER claims_child_name_immutable BEFORE UPDATE OF child_name ON claims
  WHEN OLD.child_name IS NOT NULL
  BEGIN SELECT RAISE(ABORT, 'V1: child 名稱不可改寫'); END;
ALTER TABLE claims ADD COLUMN closure_unix INTEGER;

-- Stage 2: remove cross-table P4 triggers before rebuilding any referenced table.
DROP TRIGGER decisions_derived_requires_adopted_conflict_judgment;
DROP TRIGGER decisions_derived_requires_conflict_resolution_candidate;

-- Stage 3a: candidates.
CREATE TABLE candidates_m2 (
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
  accepted_operation_id TEXT REFERENCES git_operations(operation_id),
  acceptance_json TEXT,
  touched_paths_json TEXT,
  CHECK ((kind='git'  AND tree_id IS NOT NULL AND base_commit IS NOT NULL AND work_diff_id IS NOT NULL AND content_hash IS NULL)
      OR (kind='blob' AND content_hash IS NOT NULL AND artifact_type IS NOT NULL AND tree_id IS NULL)),
  CHECK ((accepted_seq IS NULL) = (accepted_job_id IS NULL AND accepted_operation_id IS NULL)),
  CHECK (accepted_job_id IS NULL OR accepted_operation_id IS NULL),
  CHECK ((accepted_job_id IS NULL) = (accepted_attempt IS NULL)),
  CHECK ((accepted_seq IS NULL) = (acceptance_json IS NULL)),
  CHECK (kind <> 'git' OR work_diff_id = 'e6845188b1d2aebdf19d13c1613d7a49b5806a7fe336ec775fa182b36719bbc1'
         OR touched_paths_json IS NULL OR json_array_length(touched_paths_json) >= 1)
);
INSERT INTO candidates_m2 (candidate_id, claim_id, kind, tree_id, base_commit, work_diff_id,
                           content_hash, artifact_type, spec_version, lineage_json, created_seq,
                           accepted_seq, accepted_job_id, accepted_attempt, acceptance_json)
  SELECT candidate_id, claim_id, kind, tree_id, base_commit, work_diff_id,
         content_hash, artifact_type, spec_version, lineage_json, created_seq,
         accepted_seq, accepted_job_id, accepted_attempt, acceptance_json
  FROM candidates;
DROP TRIGGER candidates_immutable_when_accepted;
DROP TRIGGER candidates_identity_immutable;
DROP TRIGGER candidates_no_delete;
DROP TABLE candidates;
ALTER TABLE candidates_m2 RENAME TO candidates;
CREATE UNIQUE INDEX candidates_git_identity ON candidates(claim_id, tree_id, base_commit) WHERE kind='git';
CREATE UNIQUE INDEX candidates_blob_identity ON candidates(claim_id, content_hash, artifact_type) WHERE kind='blob';
CREATE TRIGGER candidates_immutable_when_accepted BEFORE UPDATE ON candidates
  WHEN OLD.accepted_seq IS NOT NULL BEGIN SELECT RAISE(ABORT, 'V1: 已接受 candidate 不可變'); END;
CREATE TRIGGER candidates_identity_immutable BEFORE UPDATE OF candidate_id, claim_id, kind, tree_id, base_commit, work_diff_id, content_hash, artifact_type, spec_version, lineage_json, created_seq, touched_paths_json ON candidates
  BEGIN SELECT RAISE(ABORT, 'V1: candidate 身分不可改寫'); END;
CREATE TRIGGER candidates_no_delete BEFORE DELETE ON candidates
  BEGIN SELECT RAISE(ABORT, 'V1: candidates append-only'); END;

-- Stage 3b: candidate_edges.
CREATE TABLE candidate_edges_m2 (
  parent_candidate_id TEXT NOT NULL REFERENCES candidates(candidate_id),
  child_candidate_id  TEXT NOT NULL REFERENCES candidates(candidate_id),
  kind TEXT NOT NULL CHECK (kind IN ('resync','conflict_resolution','chain_input','selection','child_output','archive')),
  PRIMARY KEY (parent_candidate_id, child_candidate_id, kind)
);
INSERT INTO candidate_edges_m2 (parent_candidate_id, child_candidate_id, kind)
  SELECT parent_candidate_id, child_candidate_id, kind FROM candidate_edges;
DROP TRIGGER candidate_edges_no_delete;
DROP TABLE candidate_edges;
ALTER TABLE candidate_edges_m2 RENAME TO candidate_edges;
CREATE TRIGGER candidate_edges_no_delete BEFORE DELETE ON candidate_edges
  BEGIN SELECT RAISE(ABORT, 'V1: candidate edges append-only'); END;

-- Stage 3c: evidence.
CREATE TABLE evidence_m2 (
  evidence_id  TEXT PRIMARY KEY,
  claim_id     TEXT NOT NULL REFERENCES claims(claim_id),
  subject_kind TEXT NOT NULL CHECK (subject_kind IN ('candidate','ship_candidate','spec','candidate_pair','plan')),
  subject_id   TEXT NOT NULL,
  subject_right_id TEXT,
  producer_kind TEXT NOT NULL CHECK (producer_kind IN ('gate','reviewer')),
  gate_identity TEXT,
  review_round  INTEGER,
  origin_job_id TEXT NOT NULL, origin_attempt INTEGER NOT NULL,
  criteria_json TEXT NOT NULL,
  required_surfaces_json TEXT NOT NULL,
  verdict TEXT NOT NULL CHECK (verdict IN ('pass','fail','preferred')),
  winner_candidate_id TEXT,
  findings_json TEXT NOT NULL DEFAULT '[]',
  provenance_json TEXT NOT NULL,
  freshness_json TEXT,
  accepted INTEGER NOT NULL DEFAULT 0 CHECK (accepted IN (0,1)),
  created_seq INTEGER NOT NULL,
  accepted_seq INTEGER,
  CHECK ((producer_kind='gate' AND gate_identity IS NOT NULL) OR (producer_kind='reviewer' AND review_round IS NOT NULL)),
  CHECK ((accepted = 1) = (accepted_seq IS NOT NULL)),
  CHECK ((subject_kind = 'candidate_pair') = (subject_right_id IS NOT NULL)),
  CHECK (subject_kind <> 'candidate_pair' OR subject_id < subject_right_id),
  CHECK ((verdict = 'preferred') = (winner_candidate_id IS NOT NULL)),
  CHECK ((subject_kind = 'candidate_pair') = (verdict = 'preferred')),
  CHECK (verdict <> 'preferred' OR winner_candidate_id IN (subject_id, subject_right_id)),
  FOREIGN KEY (origin_job_id, origin_attempt) REFERENCES jobs(job_id, attempt)
);
INSERT INTO evidence_m2 (evidence_id, claim_id, subject_kind, subject_id, producer_kind,
                         gate_identity, review_round, origin_job_id, origin_attempt,
                         criteria_json, required_surfaces_json, verdict, findings_json,
                         provenance_json, freshness_json, accepted, created_seq, accepted_seq)
  SELECT evidence_id, claim_id, subject_kind, subject_id, producer_kind,
         gate_identity, review_round, origin_job_id, origin_attempt,
         criteria_json, required_surfaces_json, verdict, findings_json,
         provenance_json, freshness_json, accepted, created_seq, accepted_seq
  FROM evidence;
DROP TRIGGER evidence_immutable_when_accepted;
DROP TRIGGER evidence_content_immutable;
DROP TRIGGER evidence_no_delete;
DROP TABLE evidence;
ALTER TABLE evidence_m2 RENAME TO evidence;
CREATE INDEX evidence_subject ON evidence(subject_kind, subject_id);
CREATE INDEX evidence_claim_round ON evidence(claim_id, producer_kind, review_round);
CREATE TRIGGER evidence_immutable_when_accepted BEFORE UPDATE ON evidence
  WHEN OLD.accepted = 1 BEGIN SELECT RAISE(ABORT, 'V1: 已接受 evidence 不可變'); END;
CREATE TRIGGER evidence_content_immutable BEFORE UPDATE OF evidence_id, claim_id, subject_kind, subject_id, subject_right_id, producer_kind, gate_identity, review_round, origin_job_id, origin_attempt, criteria_json, required_surfaces_json, verdict, winner_candidate_id, findings_json, provenance_json, freshness_json, created_seq ON evidence
  BEGIN SELECT RAISE(ABORT, 'V1: evidence 內容不可改寫'); END;
CREATE TRIGGER evidence_no_delete BEFORE DELETE ON evidence
  BEGIN SELECT RAISE(ABORT, 'V1: evidence append-only'); END;

-- Stage 3d: decisions. Cross-table insert triggers are recreated only in stage 5.
CREATE TABLE decisions_m2 (
  decision_id TEXT PRIMARY KEY,
  claim_id    TEXT REFERENCES claims(claim_id),
  kind TEXT NOT NULL CHECK (kind IN ('final_approval','derived_approval','reject','spec_adopted','plan_adopted','authorization_changed','child_claim_authorized','blocked_resolved','finding_disposition_override','candidate_selected','candidate_not_retained')),
  content_json TEXT NOT NULL,
  original_decision_id TEXT REFERENCES decisions(decision_id),
  source_candidate_id  TEXT REFERENCES candidates(candidate_id),
  resolution_diff_digest TEXT,
  reviewer_evidence_id TEXT REFERENCES evidence(evidence_id),
  judgment_id          TEXT REFERENCES judgements(judgment_id),
  authorization_version INTEGER,
  not_retained_commit TEXT,
  not_retained_job_id TEXT,
  not_retained_attempt INTEGER,
  created_seq INTEGER NOT NULL,
  CHECK (kind <> 'derived_approval' OR (original_decision_id IS NOT NULL AND source_candidate_id IS NOT NULL AND resolution_diff_digest IS NOT NULL AND length(resolution_diff_digest) = 64 AND reviewer_evidence_id IS NOT NULL AND judgment_id IS NOT NULL AND authorization_version IS NOT NULL)),
  CHECK (kind <> 'final_approval' OR source_candidate_id IS NOT NULL),
  CHECK (kind <> 'reject' OR coalesce(length(trim(json_extract(content_json, '$.reason'))), 0) > 0),
  CHECK (kind <> 'candidate_selected' OR source_candidate_id IS NOT NULL),
  CHECK ((kind = 'candidate_not_retained') = (not_retained_commit IS NOT NULL AND not_retained_job_id IS NOT NULL AND not_retained_attempt IS NOT NULL))
);
INSERT INTO decisions_m2 (decision_id, claim_id, kind, content_json, original_decision_id,
                          source_candidate_id, resolution_diff_digest, reviewer_evidence_id,
                          judgment_id, authorization_version, created_seq)
  SELECT decision_id, claim_id, kind, content_json, original_decision_id,
         source_candidate_id, resolution_diff_digest, reviewer_evidence_id,
         judgment_id, authorization_version, created_seq
  FROM decisions;
DROP TRIGGER decisions_immutable;
DROP TRIGGER decisions_no_delete;
DROP TABLE decisions;
ALTER TABLE decisions_m2 RENAME TO decisions;
CREATE TRIGGER decisions_immutable BEFORE UPDATE ON decisions
  BEGIN SELECT RAISE(ABORT, 'V1: 主 agent 決定不可改寫'); END;
CREATE TRIGGER decisions_no_delete BEFORE DELETE ON decisions
  BEGIN SELECT RAISE(ABORT, 'V1: 主 agent 決定 append-only'); END;

-- Stage 3e: git_operations.
CREATE TABLE git_operations_m2 (
  operation_id TEXT PRIMARY KEY,
  claim_id TEXT NOT NULL REFERENCES claims(claim_id),
  kind TEXT NOT NULL CHECK (kind IN ('form_ship_candidate','create_pull_request','merge','close_issue','archive','create_candidate_ref','recycle_candidate_ref','delete_branch','resync')),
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
  result_ship_candidate_id TEXT REFERENCES ship_candidates(ship_candidate_id),
  result_pr_number INTEGER,
  failure_json TEXT,
  completed_seq INTEGER,
  result_candidate_id TEXT REFERENCES candidates(candidate_id),
  result_tree TEXT,
  result_work_diff_id TEXT,
  CHECK (kind <> 'merge' OR (expected_source_commit IS NOT NULL AND expected_target_commit IS NOT NULL AND strategy IS NOT NULL AND expected_result_kind IS NOT NULL AND ship_candidate_id IS NOT NULL)),
  CHECK (kind <> 'form_ship_candidate' OR (expected_source_commit IS NOT NULL AND expected_target_commit IS NOT NULL AND strategy IS NOT NULL)),
  CHECK ((result_kind IS NULL) = (completed_seq IS NULL)),
  CHECK (kind <> 'resync' OR (expected_source_commit IS NOT NULL AND expected_target_commit IS NOT NULL)),
  CHECK (kind <> 'resync' OR result_kind IS NULL OR result_kind = 'failed' OR (result_candidate_id IS NOT NULL AND result_tree IS NOT NULL AND result_work_diff_id IS NOT NULL))
);
INSERT INTO git_operations_m2 (operation_id, claim_id, kind, repo, target_branch,
                               expected_source_commit, expected_target_commit, strategy,
                               expected_result_kind, expected_result_id, ship_candidate_id,
                               requested_seq, result_kind, receipt_commit, receipt_tree,
                               receipt_strategy, result_ship_candidate_id, result_pr_number,
                               failure_json, completed_seq)
  SELECT operation_id, claim_id, kind, repo, target_branch,
         expected_source_commit, expected_target_commit, strategy,
         expected_result_kind, expected_result_id, ship_candidate_id,
         requested_seq, result_kind, receipt_commit, receipt_tree,
         receipt_strategy, result_ship_candidate_id, result_pr_number,
         failure_json, completed_seq
  FROM git_operations;
DROP TRIGGER git_operations_result_immutable;
DROP TRIGGER git_operations_request_immutable;
DROP TRIGGER git_operations_no_delete;
DROP TABLE git_operations;
ALTER TABLE git_operations_m2 RENAME TO git_operations;
CREATE INDEX git_operations_claim ON git_operations(claim_id, requested_seq);
CREATE TRIGGER git_operations_result_immutable BEFORE UPDATE ON git_operations
  WHEN OLD.result_kind IS NOT NULL BEGIN SELECT RAISE(ABORT, 'V1: git 操作結果不可改寫'); END;
CREATE TRIGGER git_operations_request_immutable BEFORE UPDATE OF operation_id, claim_id, kind, repo, target_branch, expected_source_commit, expected_target_commit, strategy, expected_result_kind, expected_result_id, ship_candidate_id, requested_seq ON git_operations
  BEGIN SELECT RAISE(ABORT, 'V1: git 操作請求不可改寫'); END;
CREATE TRIGGER git_operations_no_delete BEFORE DELETE ON git_operations
  BEGIN SELECT RAISE(ABORT, 'V1: git 操作 append-only'); END;

-- Stage 4: new tables and their local immutability guards.
CREATE TABLE gates (
  gate_id              TEXT    NOT NULL,
  revision             INTEGER NOT NULL CHECK (revision >= 1),
  how_to_execute       TEXT    NOT NULL CHECK (length(trim(how_to_execute)) > 0),
  required_environment TEXT    NOT NULL,
  evidence_surfaces_json TEXT  NOT NULL CHECK (json_array_length(evidence_surfaces_json) >= 1),
  ship_required        INTEGER NOT NULL DEFAULT 0 CHECK (ship_required IN (0,1)),
  implementation_paths_json TEXT NOT NULL DEFAULT '[]',
  source_commit        TEXT    NOT NULL,
  content_digest       TEXT    NOT NULL CHECK (length(content_digest) = 64),
  created_seq          INTEGER NOT NULL,
  PRIMARY KEY (gate_id, revision),
  CHECK (ship_required = 0 OR json_array_length(implementation_paths_json) >= 1)
);
CREATE TRIGGER gates_immutable BEFORE UPDATE ON gates BEGIN SELECT RAISE(ABORT, 'V1: gate 定義不可改寫'); END;
CREATE TRIGGER gates_no_delete BEFORE DELETE ON gates BEGIN SELECT RAISE(ABORT, 'V1: gates append-only'); END;

CREATE TABLE worktrees (
  worktree_id TEXT PRIMARY KEY,
  job_id      TEXT NOT NULL, attempt INTEGER NOT NULL,
  claim_id    TEXT NOT NULL REFERENCES claims(claim_id),
  path        TEXT NOT NULL,
  branch      TEXT,
  temp_ref    TEXT,
  created_seq INTEGER NOT NULL,
  deleted_seq INTEGER,
  FOREIGN KEY (job_id, attempt) REFERENCES jobs(job_id, attempt)
);
CREATE UNIQUE INDEX worktrees_path_live ON worktrees(path) WHERE deleted_seq IS NULL;
CREATE UNIQUE INDEX worktrees_branch_live ON worktrees(branch) WHERE deleted_seq IS NULL AND branch IS NOT NULL;
CREATE UNIQUE INDEX worktrees_job ON worktrees(job_id, attempt);
CREATE TRIGGER worktrees_immutable BEFORE UPDATE OF worktree_id, job_id, attempt, claim_id, path, branch, temp_ref, created_seq ON worktrees
  BEGIN SELECT RAISE(ABORT, 'V1: worktree 登記不可改寫'); END;
CREATE TRIGGER worktrees_deleted_once BEFORE UPDATE OF deleted_seq ON worktrees
  WHEN OLD.deleted_seq IS NOT NULL BEGIN SELECT RAISE(ABORT, 'V1: worktree 刪除紀錄不可改寫'); END;
CREATE TRIGGER worktrees_no_delete BEFORE DELETE ON worktrees
  BEGIN SELECT RAISE(ABORT, 'V1: worktrees append-only'); END;

CREATE TABLE worktree_events (
  worktree_id TEXT NOT NULL REFERENCES worktrees(worktree_id),
  seq         INTEGER NOT NULL,
  kind        TEXT NOT NULL CHECK (kind IN ('intended','created','deleted','cleanup_failed')),
  detail_json TEXT NOT NULL DEFAULT '{}',
  PRIMARY KEY (worktree_id, seq)
);
CREATE TRIGGER worktree_events_no_after_deleted BEFORE INSERT ON worktree_events
  WHEN EXISTS (SELECT 1 FROM worktree_events e WHERE e.worktree_id = NEW.worktree_id AND e.kind = 'deleted')
  BEGIN SELECT RAISE(ABORT, 'V1: 已刪除 worktree 不再接受事件'); END;
CREATE TRIGGER worktree_events_created_requires_intended BEFORE INSERT ON worktree_events
  WHEN NEW.kind = 'created' AND NOT EXISTS (SELECT 1 FROM worktree_events e WHERE e.worktree_id = NEW.worktree_id AND e.kind = 'intended')
  BEGIN SELECT RAISE(ABORT, 'V1: worktree 須先登記建立意圖'); END;
CREATE TRIGGER worktree_events_immutable BEFORE UPDATE ON worktree_events
  BEGIN SELECT RAISE(ABORT, 'V1: worktree 事件不可改寫'); END;
CREATE TRIGGER worktree_events_no_delete BEFORE DELETE ON worktree_events
  BEGIN SELECT RAISE(ABORT, 'V1: worktree 事件 append-only'); END;

CREATE TABLE candidate_refs (
  ref_name      TEXT PRIMARY KEY,
  claim_id      TEXT NOT NULL REFERENCES claims(claim_id),
  candidate_id  TEXT NOT NULL REFERENCES candidates(candidate_id),
  created_by    TEXT NOT NULL REFERENCES git_operations(operation_id),
  recycled_by   TEXT REFERENCES git_operations(operation_id),
  retain_until_unix INTEGER,
  CHECK (ref_name = 'refs/thala/candidates/' || claim_id || '/' || candidate_id)
);
CREATE UNIQUE INDEX candidate_refs_candidate ON candidate_refs(candidate_id);
CREATE TRIGGER candidate_refs_recycle_once BEFORE UPDATE ON candidate_refs
  WHEN OLD.recycled_by IS NOT NULL BEGIN SELECT RAISE(ABORT, 'V1: candidate ref 回收紀錄不可改寫'); END;
CREATE TRIGGER candidate_refs_identity_immutable BEFORE UPDATE OF ref_name, claim_id, candidate_id, created_by ON candidate_refs
  BEGIN SELECT RAISE(ABORT, 'V1: candidate ref 身分不可改寫'); END;
CREATE TRIGGER candidate_refs_no_delete BEFORE DELETE ON candidate_refs
  BEGIN SELECT RAISE(ABORT, 'V1: candidate_refs append-only'); END;

-- Stage 5: cross-table insert guards. These are deliberately after all rebuilds and new tables.
CREATE TRIGGER decisions_derived_requires_adopted_conflict_judgment BEFORE INSERT ON decisions
  WHEN NEW.kind = 'derived_approval' AND NOT EXISTS (
    SELECT 1 FROM judgements j WHERE j.judgment_id = NEW.judgment_id
      AND j.point = 'conflict_resolution_scope' AND j.reply_kind = 'answer' AND j.outcome = 'adopted')
  BEGIN SELECT RAISE(ABORT, 'P4: derived approval 必須綁已採用的 conflict_resolution_scope 判斷'); END;
CREATE TRIGGER decisions_derived_requires_conflict_resolution_candidate BEFORE INSERT ON decisions
  WHEN NEW.kind = 'derived_approval' AND NOT EXISTS (
    SELECT 1 FROM candidates c WHERE c.candidate_id = NEW.source_candidate_id
      AND json_extract(c.lineage_json, '$.origin.kind') = 'conflict_resolution')
  BEGIN SELECT RAISE(ABORT, 'P4: derived approval 的 source candidate 必須是 conflict resolution 子代'); END;
CREATE TRIGGER decisions_plan_adopted_review_subject BEFORE INSERT ON decisions
  WHEN NEW.kind = 'plan_adopted' AND NEW.reviewer_evidence_id IS NOT NULL AND NOT EXISTS (
    SELECT 1 FROM evidence e WHERE e.evidence_id = NEW.reviewer_evidence_id AND e.subject_kind = 'plan'
      AND e.subject_id = json_extract(NEW.content_json, '$.plan_adopted.plan') || '@' || json_extract(NEW.content_json, '$.plan_adopted.revision'))
  BEGIN SELECT RAISE(ABORT, 'G13: plan review evidence 必須以被審 plan revision 為 subject'); END;
CREATE TRIGGER worktree_events_deleted_requires_preserved BEFORE INSERT ON worktree_events
  WHEN NEW.kind = 'deleted' AND EXISTS (
    SELECT 1 FROM worktrees w JOIN candidates c ON c.accepted_job_id = w.job_id AND c.accepted_attempt = w.attempt
    WHERE w.worktree_id = NEW.worktree_id
      AND NOT EXISTS (SELECT 1 FROM candidate_refs r WHERE r.candidate_id = c.candidate_id)
      AND NOT EXISTS (SELECT 1 FROM decisions d WHERE d.kind = 'candidate_not_retained'
                      AND d.not_retained_job_id = w.job_id AND d.not_retained_attempt = w.attempt))
  BEGIN SELECT RAISE(ABORT, 'V1: 已接受 candidate 須先以 candidate ref 保留再刪 worktree'); END;
