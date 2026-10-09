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
