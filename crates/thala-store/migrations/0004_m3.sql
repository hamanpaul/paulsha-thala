-- M3 WP2: additive schema only; 0001-0003 remain frozen.

ALTER TABLE notifications ADD COLUMN event_id TEXT;
ALTER TABLE notifications ADD COLUMN created_at_core INTEGER;
CREATE UNIQUE INDEX notifications_event_id_unique
  ON notifications(event_id) WHERE event_id IS NOT NULL;

ALTER TABLE decisions ADD COLUMN origin TEXT;
ALTER TABLE job_results ADD COLUMN isolation TEXT
  CHECK (isolation IS NULL OR isolation IN ('uid_separated','same_uid_opt_in'));
ALTER TABLE jobs ADD COLUMN launched_unix INTEGER;
ALTER TABLE jobs ADD COLUMN launch_pending_seq INTEGER;
ALTER TABLE git_operations ADD COLUMN child_candidate_id TEXT;

-- child_candidate_id is part of the immutable operation request.
DROP TRIGGER git_operations_request_immutable;
CREATE TRIGGER git_operations_request_immutable
BEFORE UPDATE OF operation_id, claim_id, kind, repo, target_branch,
  expected_source_commit, expected_target_commit, strategy, expected_result_kind,
  expected_result_id, ship_candidate_id, candidate_id, child_candidate_id, requested_seq
ON git_operations
BEGIN SELECT RAISE(ABORT, 'V1: git 操作請求不可改寫'); END;

CREATE TABLE runtime_instances (
  runtime_instance_id TEXT PRIMARY KEY,
  source TEXT NOT NULL CHECK (source IN ('injected','boot_epoch')),
  epoch TEXT NOT NULL,
  created_unix INTEGER NOT NULL,
  created_seq INTEGER NOT NULL
);
CREATE TABLE process_tree_exits (
  job_id TEXT NOT NULL,
  attempt INTEGER NOT NULL,
  runtime_instance_id TEXT NOT NULL,
  origin TEXT NOT NULL CHECK (origin = 'daemon'),
  reason TEXT NOT NULL CHECK (reason IN ('tree_exited','runtime_instance_changed')),
  observed_seq INTEGER NOT NULL,
  PRIMARY KEY (job_id, attempt),
  FOREIGN KEY (job_id, attempt) REFERENCES jobs(job_id, attempt)
);
CREATE TABLE job_cancel_requests (
  job_id TEXT NOT NULL,
  attempt INTEGER NOT NULL,
  reason_kind TEXT NOT NULL CHECK (reason_kind IN ('claim_rejected','timeout','authorization_tightened','stale_attempt')),
  detail TEXT NOT NULL CHECK (length(detail) > 0),
  origin TEXT NOT NULL CHECK (origin IN ('core','main_agent_cli','manual_recovery')),
  requested_seq INTEGER NOT NULL,
  PRIMARY KEY (job_id, attempt),
  FOREIGN KEY (job_id, attempt) REFERENCES jobs(job_id, attempt)
);
CREATE TABLE derived_views (
  claim_id TEXT PRIMARY KEY REFERENCES claims(claim_id),
  facts_seq INTEGER NOT NULL,
  view_json TEXT NOT NULL,
  rendered_digest TEXT NOT NULL,
  derived_unix INTEGER NOT NULL
);
CREATE TABLE answer_requests (
  request_id TEXT PRIMARY KEY,
  claim_id TEXT NOT NULL REFERENCES claims(claim_id),
  question_json TEXT NOT NULL,
  answer_json TEXT NOT NULL,
  origin TEXT NOT NULL CHECK (origin IN ('main_agent_cli','manual_recovery')),
  requested_seq INTEGER NOT NULL,
  outcome TEXT CHECK (outcome IS NULL OR outcome IN ('applied','question_not_open','answer_not_applicable','unsupported','claim_closed')),
  processed_seq INTEGER
);
CREATE TABLE launch_refusals (
  job_id TEXT NOT NULL,
  attempt INTEGER NOT NULL,
  refusals_json TEXT NOT NULL,
  observed_seq INTEGER NOT NULL,
  PRIMARY KEY (job_id, attempt),
  FOREIGN KEY (job_id, attempt) REFERENCES jobs(job_id, attempt)
);
CREATE TABLE isolated_snapshots (
  snapshot_id TEXT PRIMARY KEY REFERENCES snapshots(snapshot_id),
  reason TEXT NOT NULL CHECK (length(reason) > 0),
  isolated_seq INTEGER NOT NULL
);
CREATE TABLE worktree_cleanup_failures (
  worktree_id TEXT NOT NULL REFERENCES worktrees(worktree_id),
  attempt_no INTEGER NOT NULL CHECK (attempt_no >= 1),
  reason TEXT NOT NULL CHECK (length(reason) > 0),
  observed_seq INTEGER NOT NULL,
  PRIMARY KEY (worktree_id, attempt_no)
);

-- Latest successful scan time is observational metadata, independent of snapshot identity.
CREATE TABLE scan_freshness (
  kind TEXT PRIMARY KEY CHECK (kind IN ('skill_list')),
  observed_unix INTEGER NOT NULL
);

CREATE TRIGGER runtime_instances_immutable BEFORE UPDATE ON runtime_instances
BEGIN SELECT RAISE(ABORT, 'C8: runtime instance 不可改寫'); END;
CREATE TRIGGER runtime_instances_no_delete BEFORE DELETE ON runtime_instances
BEGIN SELECT RAISE(ABORT, 'C8: runtime instance 不可刪除'); END;
CREATE TRIGGER process_tree_exits_immutable BEFORE UPDATE ON process_tree_exits
BEGIN SELECT RAISE(ABORT, 'C8: process tree 退出紀錄不可改寫'); END;
CREATE TRIGGER process_tree_exits_no_delete BEFORE DELETE ON process_tree_exits
BEGIN SELECT RAISE(ABORT, 'C8: process tree 退出紀錄不可刪除'); END;
CREATE TRIGGER process_tree_exits_requires_launched BEFORE INSERT ON process_tree_exits
WHEN NOT EXISTS (
  SELECT 1 FROM jobs
  WHERE job_id = NEW.job_id AND attempt = NEW.attempt
    AND runtime_instance_id IS NOT NULL
    AND runtime_instance_id = NEW.runtime_instance_id
)
BEGIN SELECT RAISE(ABORT, 'C8: 未 launch 或 runtime instance 不符的 job 不能有退出紀錄'); END;
CREATE TRIGGER job_cancel_requests_immutable BEFORE UPDATE ON job_cancel_requests
BEGIN SELECT RAISE(ABORT, 'wp9-gap-05: 取消要求不可改寫'); END;
CREATE TRIGGER job_cancel_requests_no_delete BEFORE DELETE ON job_cancel_requests
BEGIN SELECT RAISE(ABORT, 'wp9-gap-05: 取消要求不可刪除'); END;
CREATE TRIGGER answer_requests_outcome_once BEFORE UPDATE ON answer_requests
WHEN OLD.outcome IS NOT NULL OR NEW.request_id IS NOT OLD.request_id OR NEW.claim_id IS NOT OLD.claim_id
  OR NEW.question_json IS NOT OLD.question_json OR NEW.answer_json IS NOT OLD.answer_json
  OR NEW.origin IS NOT OLD.origin OR NEW.requested_seq IS NOT OLD.requested_seq
  OR NEW.outcome IS NULL OR NEW.processed_seq IS NULL
BEGIN SELECT RAISE(ABORT, 'S7: 回答要求只能由未處理寫為已處理一次'); END;
CREATE TRIGGER answer_requests_no_delete BEFORE DELETE ON answer_requests
BEGIN SELECT RAISE(ABORT, 'S7: 回答要求不可刪除'); END;
CREATE TRIGGER isolated_snapshots_immutable BEFORE UPDATE ON isolated_snapshots
BEGIN SELECT RAISE(ABORT, 'C6: snapshot 隔離紀錄不可改寫'); END;
CREATE TRIGGER isolated_snapshots_no_delete BEFORE DELETE ON isolated_snapshots
BEGIN SELECT RAISE(ABORT, 'C6: snapshot 隔離紀錄不可刪除'); END;
CREATE TRIGGER worktree_cleanup_failures_requires_deleted BEFORE INSERT ON worktree_cleanup_failures
WHEN NOT EXISTS (
  SELECT 1 FROM worktrees WHERE worktree_id = NEW.worktree_id AND deleted_seq IS NOT NULL
)
BEGIN SELECT RAISE(ABORT, 'S8: 只有已記 deleted 的 worktree 才有實體刪除失敗紀錄'); END;

CREATE TRIGGER jobs_state_forward_only BEFORE UPDATE OF state ON jobs
WHEN NOT ((OLD.state = 'ready' AND NEW.state = 'launched')
       OR (OLD.state = 'launched' AND NEW.state = 'terminal')
       OR (OLD.state = NEW.state))
BEGIN SELECT RAISE(ABORT, 'C8: job state 只能 ready→launched→terminal'); END;
CREATE TRIGGER jobs_runtime_written_once
BEFORE UPDATE OF runtime_instance_id, pid, process_start_time, process_group_id, nonce, launched_unix ON jobs
WHEN OLD.runtime_instance_id IS NOT NULL AND (
     NEW.runtime_instance_id IS NOT OLD.runtime_instance_id OR NEW.pid IS NOT OLD.pid
  OR NEW.process_start_time IS NOT OLD.process_start_time
  OR NEW.process_group_id IS NOT OLD.process_group_id OR NEW.nonce IS NOT OLD.nonce
  OR NEW.launched_unix IS NOT OLD.launched_unix)
BEGIN SELECT RAISE(ABORT, 'C8: runtime envelope 只能寫一次'); END;
CREATE TRIGGER jobs_launch_pending_only_while_ready BEFORE UPDATE OF launch_pending_seq ON jobs
WHEN NEW.launch_pending_seq IS NOT OLD.launch_pending_seq AND (
     OLD.state <> 'ready'
  OR (OLD.launch_pending_seq IS NULL AND NEW.launch_pending_seq IS NOT NULL AND OLD.is_current <> 1))
BEGIN SELECT RAISE(ABORT, 'C8: launch 中登記只能在 ready 時改且只能登記 current 列'); END;
CREATE TRIGGER jobs_generation_immutable BEFORE UPDATE OF generation ON jobs
WHEN NEW.generation IS NOT OLD.generation
BEGIN SELECT RAISE(ABORT, 'C8: generation 於建立時決定、不可修改'); END;
CREATE TRIGGER jobs_terminal_collected_requires_result BEFORE UPDATE OF terminal_collected ON jobs
WHEN NEW.terminal_collected <> OLD.terminal_collected AND (
     OLD.terminal_collected = 1
  OR NOT EXISTS (SELECT 1 FROM job_results WHERE job_id = NEW.job_id AND attempt = NEW.attempt))
BEGIN SELECT RAISE(ABORT, 'C8: terminal 收取需先有結果且不可撤回'); END;
CREATE TRIGGER decisions_origin_known BEFORE INSERT ON decisions
WHEN NEW.origin IS NOT NULL AND NEW.origin NOT IN ('core','main_agent_cli','manual_recovery')
BEGIN SELECT RAISE(ABORT, 'Q-23: decision origin 不在清單'); END;
CREATE TRIGGER git_operations_child_candidate_only_for_resync BEFORE INSERT ON git_operations
WHEN NEW.child_candidate_id IS NOT NULL AND NEW.kind <> 'resync'
BEGIN SELECT RAISE(ABORT, 'm2-adv-08: 只有 resync 可預先指派子代 candidate'); END;
CREATE TRIGGER notifications_kind_known BEFORE INSERT ON notifications
WHEN NEW.kind NOT IN ('worktree_not_registered','worktree_cleanup_failed','claim_submitted','next_step_changed',
                      'job_dispatched','launch_refused','job_launched','job_terminal_collected',
                      'job_cancel_requested','decision_recorded','claim_closed','snapshot_changed',
                      'runtime_instance_changed','answer_requested')
  OR NEW.event_id IS NULL OR NEW.created_at_core IS NULL
BEGIN SELECT RAISE(ABORT, 'V7: notification kind 不在清單或缺 event_id／created_at_core'); END;
