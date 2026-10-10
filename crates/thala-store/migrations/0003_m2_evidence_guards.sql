-- m2-adv-06/09: bind candidate-ref requests to the exact candidate identity.
ALTER TABLE git_operations ADD COLUMN candidate_id TEXT REFERENCES candidates(candidate_id);
DROP TRIGGER git_operations_request_immutable;
CREATE TRIGGER git_operations_request_immutable BEFORE UPDATE OF operation_id, claim_id, kind, repo, target_branch, expected_source_commit, expected_target_commit, strategy, expected_result_kind, expected_result_id, ship_candidate_id, candidate_id, requested_seq ON git_operations
  BEGIN SELECT RAISE(ABORT, 'V1: git 操作請求不可改寫'); END;
CREATE TRIGGER git_operations_create_candidate_ref_requires_identity BEFORE INSERT ON git_operations
  WHEN NEW.kind = 'create_candidate_ref'
   AND (NEW.candidate_id IS NULL OR NEW.expected_source_commit IS NULL
        OR length(trim(NEW.expected_source_commit)) = 0
        OR NEW.expected_result_kind IS NOT 'result_tree'
        OR NEW.expected_result_id IS NULL OR length(trim(NEW.expected_result_id)) = 0
        OR NOT EXISTS (
          SELECT 1 FROM candidates c
          WHERE c.candidate_id = NEW.candidate_id AND c.claim_id = NEW.claim_id
            AND c.kind = 'git' AND c.tree_id = NEW.expected_result_id))
  BEGIN SELECT RAISE(ABORT, 'M2: create_candidate_ref 須綁 candidate、source commit 與 result tree'); END;

-- m2-adv-07: accepted outputs require a live candidate ref; CandidateNotRetained is only for
-- jobs and attempts without an accepted candidate.
DROP TRIGGER worktree_events_deleted_requires_preserved;
CREATE TRIGGER worktree_events_deleted_requires_preserved BEFORE INSERT ON worktree_events
  WHEN NEW.kind = 'deleted' AND EXISTS (
    SELECT 1 FROM worktrees w JOIN candidates c
      ON c.accepted_job_id = w.job_id AND c.accepted_attempt = w.attempt
    WHERE w.worktree_id = NEW.worktree_id
      AND NOT EXISTS (
        SELECT 1 FROM candidate_refs r
        WHERE r.candidate_id = c.candidate_id AND r.recycled_by IS NULL))
  BEGIN SELECT RAISE(ABORT, 'V1: 已接受 candidate 須先以 candidate ref 保留再刪 worktree'); END;
-- m2-adv-34: a created Builder worktree without an accepted output needs a CandidateNotRetained
-- decision for the same job/attempt before deletion; intent-only recycling and non-Builder jobs are unaffected.
CREATE TRIGGER worktree_events_deleted_requires_builder_disposition BEFORE INSERT ON worktree_events
  WHEN NEW.kind = 'deleted' AND EXISTS (
    SELECT 1 FROM worktrees w
    JOIN jobs j ON j.job_id = w.job_id AND j.attempt = w.attempt
    WHERE w.worktree_id = NEW.worktree_id
      AND j.persona = 'builder'
      AND EXISTS (
        SELECT 1 FROM worktree_events e
        WHERE e.worktree_id = w.worktree_id AND e.kind = 'created')
      AND NOT EXISTS (
        SELECT 1 FROM candidates c
        WHERE c.accepted_job_id = w.job_id AND c.accepted_attempt = w.attempt)
      AND NOT EXISTS (
        SELECT 1 FROM decisions d
        WHERE d.kind = 'candidate_not_retained'
          AND d.not_retained_job_id = w.job_id AND d.not_retained_attempt = w.attempt))
  BEGIN SELECT RAISE(ABORT, 'V1: builder worktree 無已接受產出時須先記錄 CandidateNotRetained 才能刪除'); END;
CREATE TRIGGER decisions_candidate_not_retained_requires_unaccepted BEFORE INSERT ON decisions
  WHEN NEW.kind = 'candidate_not_retained' AND EXISTS (
    SELECT 1 FROM candidates c
    WHERE c.accepted_job_id = NEW.not_retained_job_id
      AND c.accepted_attempt = NEW.not_retained_attempt)
  BEGIN SELECT RAISE(ABORT, 'V1: 已接受 candidate 不可記錄 CandidateNotRetained'); END;

-- G1 / B8: accepted gate evidence requires an applied, completed origin result;
-- Pass additionally requires the wrapper-observed process exit code to be zero.
CREATE TRIGGER evidence_requires_applied_gate_result BEFORE UPDATE OF accepted ON evidence
  WHEN NEW.accepted = 1 AND NEW.producer_kind = 'gate' AND NOT EXISTS (
    SELECT 1 FROM job_results r WHERE r.job_id = NEW.origin_job_id AND r.attempt = NEW.origin_attempt
      AND r.acceptance = 'applied' AND r.outcome = 'completed'
      AND (NEW.verdict <> 'pass' OR r.terminal_exit = 0))
  BEGIN SELECT RAISE(ABORT, 'C4: gate evidence 的 origin job 結果必須已套用、成功且 terminal exit 0'); END;

CREATE TRIGGER evidence_insert_requires_applied_gate_result BEFORE INSERT ON evidence
  WHEN NEW.accepted = 1 AND NEW.producer_kind = 'gate' AND NOT EXISTS (
    SELECT 1 FROM job_results r WHERE r.job_id = NEW.origin_job_id AND r.attempt = NEW.origin_attempt
      AND r.acceptance = 'applied' AND r.outcome = 'completed'
      AND (NEW.verdict <> 'pass' OR r.terminal_exit = 0))
  BEGIN SELECT RAISE(ABORT, 'C4: gate evidence 的 origin job 結果必須已套用、成功且 terminal exit 0'); END;
