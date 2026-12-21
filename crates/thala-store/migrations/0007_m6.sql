-- 僅新增結構與基線；對應動態調度設計 §10.2 與 b0store-e2。
INSERT INTO schema_compat(version, min_reader, min_writer) VALUES (7, 7, 7);

CREATE TABLE scheduling_policy_versions (
  revision TEXT PRIMARY KEY CHECK (length(trim(revision)) > 0),
  policy_digest TEXT NOT NULL UNIQUE CHECK (length(policy_digest) = 64),
  schema_version INTEGER NOT NULL CHECK (schema_version >= 1),
  content_json TEXT NOT NULL CHECK (json_valid(content_json)),
  recorded_unix INTEGER NOT NULL CHECK (recorded_unix >= 0),
  recorded_seq INTEGER NOT NULL UNIQUE
);
CREATE TABLE scheduling_events (
  kind TEXT NOT NULL CHECK (length(kind) > 0 AND kind NOT GLOB '*[^a-z_]*'),
  input_digest TEXT NOT NULL CHECK (length(input_digest) = 64),
  reason TEXT NOT NULL CHECK (length(trim(reason)) > 0),
  claim_id TEXT REFERENCES claims(claim_id),
  job_id TEXT,
  attempt INTEGER,
  successor_job_id TEXT,
  successor_attempt INTEGER,
  policy_digest TEXT REFERENCES scheduling_policy_versions(policy_digest),
  profile TEXT CHECK (profile IS NULL OR profile IN ('fast','balanced','stable')),
  authorization_version INTEGER,
  detail_json TEXT NOT NULL CHECK (json_valid(detail_json) AND json_type(detail_json) = 'object'),
  recorded_unix INTEGER NOT NULL CHECK (recorded_unix >= 0),
  recorded_seq INTEGER NOT NULL UNIQUE,
  PRIMARY KEY (kind, input_digest, reason),
  CHECK ((job_id IS NULL) = (attempt IS NULL)),
  CHECK ((successor_job_id IS NULL) = (successor_attempt IS NULL)),
  CHECK (kind != 'policy_activated' OR (policy_digest IS NOT NULL AND profile IS NOT NULL)),
  FOREIGN KEY (job_id, attempt) REFERENCES jobs(job_id, attempt),
  FOREIGN KEY (successor_job_id, successor_attempt) REFERENCES jobs(job_id, attempt),
  FOREIGN KEY (claim_id, authorization_version) REFERENCES authorization(claim_id, version)
);
CREATE INDEX scheduling_events_claim_seq ON scheduling_events(claim_id, recorded_seq);
CREATE INDEX scheduling_events_kind_seq ON scheduling_events(kind, recorded_seq);
CREATE TRIGGER scheduling_policy_versions_immutable BEFORE UPDATE ON scheduling_policy_versions
  BEGIN SELECT RAISE(ABORT, 'M6: 策略版本不可更新'); END;
CREATE TRIGGER scheduling_policy_versions_no_delete BEFORE DELETE ON scheduling_policy_versions
  BEGIN SELECT RAISE(ABORT, 'M6: 策略版本不可刪除'); END;
CREATE TRIGGER scheduling_events_immutable BEFORE UPDATE ON scheduling_events
  BEGIN SELECT RAISE(ABORT, 'M6: 調度事件不可更新'); END;
CREATE TRIGGER scheduling_events_no_delete BEFORE DELETE ON scheduling_events
  BEGIN SELECT RAISE(ABORT, 'M6: 調度事件不可刪除'); END;
INSERT INTO state_witness(table_name, expected_rows, rowid_gap) SELECT 'scheduling_policy_versions', count(*), coalesce(max(rowid), 0) - count(*) FROM scheduling_policy_versions;
INSERT INTO state_witness(table_name, expected_rows, rowid_gap) SELECT 'scheduling_events', count(*), coalesce(max(rowid), 0) - count(*) FROM scheduling_events;

CREATE TABLE planner_output_diagnostics (
  job_id TEXT NOT NULL,
  attempt INTEGER NOT NULL,
  path TEXT NOT NULL CHECK (
    length(path) <= 256 AND instr(path, char(0)) = 0 AND
    (path = '' OR (substr(path, 1, 1) = '/' AND
      path NOT GLOB '*[^A-Za-z0-9_~/-]*' AND
      replace(replace(path, '~0', ''), '~1', '') NOT GLOB '*~*'))
  ),
  recorded_seq INTEGER NOT NULL,
  PRIMARY KEY (job_id, attempt),
  FOREIGN KEY (job_id, attempt) REFERENCES jobs(job_id, attempt)
);

DROP TRIGGER IF EXISTS worktree_events_deleted_requires_builder_disposition;
CREATE TRIGGER worktree_events_deleted_requires_builder_disposition BEFORE INSERT ON worktree_events
  WHEN NEW.kind = 'deleted' AND EXISTS (
    SELECT 1 FROM worktrees w
    JOIN jobs j ON j.job_id = w.job_id AND j.attempt = w.attempt
    WHERE w.worktree_id = NEW.worktree_id
      AND j.persona = 'builder'
      AND NOT (j.is_current = 0 AND j.state = 'ready' AND j.launch_pending_seq IS NULL AND j.pid IS NULL)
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
