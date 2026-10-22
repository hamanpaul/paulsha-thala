ALTER TABLE budgets ADD COLUMN unit_kind TEXT NOT NULL DEFAULT 'job_units'
  CHECK (unit_kind IN ('job_units','kilo_tokens'));

CREATE TABLE schema_compat (
  version INTEGER PRIMARY KEY,
  min_reader INTEGER NOT NULL,
  min_writer INTEGER NOT NULL
);
INSERT INTO schema_compat(version, min_reader, min_writer) VALUES (5, 5, 5);

CREATE TABLE subscription_reservations (
  job_id TEXT NOT NULL,
  attempt INTEGER NOT NULL,
  subscription TEXT NOT NULL,
  slot INTEGER NOT NULL CHECK (slot IN (0,1)),
  quota_pct INTEGER NOT NULL CHECK (quota_pct BETWEEN 0 AND 100),
  ledger_reservation_id TEXT NOT NULL,
  reserved_seq INTEGER NOT NULL,
  released_seq INTEGER,
  PRIMARY KEY (job_id, attempt),
  FOREIGN KEY (job_id, attempt) REFERENCES jobs(job_id, attempt)
);
CREATE INDEX subscription_reservations_active
  ON subscription_reservations(subscription) WHERE released_seq IS NULL;

CREATE TABLE job_api_reservations (
  job_id TEXT NOT NULL,
  attempt INTEGER NOT NULL,
  budget_id TEXT NOT NULL REFERENCES budgets(budget_id),
  reservation_id TEXT NOT NULL UNIQUE,
  profile TEXT NOT NULL,
  PRIMARY KEY (job_id, attempt),
  FOREIGN KEY (job_id, attempt) REFERENCES jobs(job_id, attempt)
);

CREATE TABLE job_usage (
  job_id TEXT NOT NULL,
  attempt INTEGER NOT NULL,
  agent_harness TEXT NOT NULL,
  agent_model TEXT NOT NULL,
  source TEXT NOT NULL CHECK (source IN ('harness_events','api_response','unobservable')),
  input_tokens INTEGER NOT NULL CHECK (input_tokens >= 0),
  output_tokens INTEGER NOT NULL CHECK (output_tokens >= 0),
  cache_read_tokens INTEGER NOT NULL CHECK (cache_read_tokens >= 0),
  cache_write_tokens INTEGER NOT NULL CHECK (cache_write_tokens >= 0),
  settled_units INTEGER NOT NULL CHECK (settled_units >= 0),
  overrun_units INTEGER NOT NULL DEFAULT 0 CHECK (overrun_units >= 0),
  cost_micros INTEGER CHECK (cost_micros IS NULL OR cost_micros >= 0),
  recorded_seq INTEGER NOT NULL,
  PRIMARY KEY (job_id, attempt),
  FOREIGN KEY (job_id, attempt) REFERENCES jobs(job_id, attempt)
);

CREATE TABLE job_selection_traces (
  job_id TEXT NOT NULL,
  attempt INTEGER NOT NULL,
  trace_json TEXT NOT NULL,
  PRIMARY KEY (job_id, attempt),
  FOREIGN KEY (job_id, attempt) REFERENCES jobs(job_id, attempt)
);

CREATE TABLE uid_leases (
  lease_id TEXT PRIMARY KEY,
  pool TEXT NOT NULL CHECK (pool IN ('planner','builder','reviewer','candidate_test')),
  uid INTEGER NOT NULL,
  gid INTEGER NOT NULL,
  job_id TEXT NOT NULL,
  attempt INTEGER NOT NULL,
  leased_seq INTEGER NOT NULL,
  processes_cleared_seq INTEGER,
  released_seq INTEGER,
  release_reason TEXT,
  FOREIGN KEY (job_id, attempt) REFERENCES jobs(job_id, attempt)
);
CREATE UNIQUE INDEX uid_leases_one_active_per_uid
  ON uid_leases(uid) WHERE released_seq IS NULL;

CREATE TABLE credential_grants (
  grant_id TEXT PRIMARY KEY,
  job_id TEXT NOT NULL,
  attempt INTEGER NOT NULL,
  harness TEXT NOT NULL,
  files_json TEXT NOT NULL,
  state TEXT NOT NULL CHECK (state IN ('intended','materialized','revoked')),
  refreshed_in_attempt INTEGER CHECK (refreshed_in_attempt IS NULL OR refreshed_in_attempt IN (0,1)),
  seq INTEGER NOT NULL,
  FOREIGN KEY (job_id, attempt) REFERENCES jobs(job_id, attempt)
);

CREATE TABLE release_records (
  release_id TEXT PRIMARY KEY,
  manifest_json TEXT NOT NULL,
  binary_sha256 TEXT NOT NULL,
  installed_seq INTEGER NOT NULL
);

CREATE TABLE release_requests (
  request_seq INTEGER PRIMARY KEY,
  kind TEXT NOT NULL CHECK (kind IN ('install','promote','rollback','adopt_image','manual_restore')),
  payload_json TEXT NOT NULL,
  origin TEXT NOT NULL,
  requested_unix INTEGER NOT NULL,
  processed_unix INTEGER,
  outcome TEXT CHECK (outcome IS NULL OR outcome IN ('done','refused','failed')),
  detail TEXT
);

CREATE TABLE release_promotions (
  promotion_id TEXT PRIMARY KEY,
  from_release TEXT,
  to_release TEXT NOT NULL REFERENCES release_records(release_id),
  approved_sha256 TEXT NOT NULL,
  origin TEXT NOT NULL,
  state TEXT NOT NULL CHECK (state IN ('requested','waiting_drain','backed_up','switched','healthy','rolling_back','rolled_back','refused')),
  backup_path TEXT,
  backup_sha256 TEXT,
  reason TEXT,
  requested_seq INTEGER NOT NULL,
  updated_seq INTEGER NOT NULL
);

CREATE TABLE image_builtin_releases (
  image_build_id TEXT PRIMARY KEY,
  release_id TEXT NOT NULL REFERENCES release_records(release_id),
  first_seen_seq INTEGER NOT NULL
);

CREATE TABLE image_adoptions (
  adopted_seq INTEGER PRIMARY KEY,
  image_build_id TEXT NOT NULL,
  release_id TEXT NOT NULL REFERENCES release_records(release_id),
  promotion_id TEXT
);

CREATE TABLE dispatch_gates (
  gate_id TEXT PRIMARY KEY,
  reason TEXT NOT NULL CHECK (reason IN ('drain','disk_critical','release_switch','intake_closed','host_disk_low','docker_api_reachable')),
  origin TEXT NOT NULL,
  detail TEXT NOT NULL,
  opened_seq INTEGER NOT NULL,
  closed_seq INTEGER
);
CREATE UNIQUE INDEX dispatch_gates_one_open_per_reason
  ON dispatch_gates(reason) WHERE closed_seq IS NULL;

CREATE TABLE merge_intents (
  operation_id TEXT PRIMARY KEY REFERENCES git_operations(operation_id),
  planned_commit TEXT NOT NULL,
  planned_tree TEXT NOT NULL,
  expected_old TEXT NOT NULL,
  strategy TEXT NOT NULL CHECK (strategy IN ('merge_commit','squash','rebase')),
  created_seq INTEGER NOT NULL
);

CREATE TABLE ship_refs (
  ship_candidate_id TEXT PRIMARY KEY REFERENCES ship_candidates(ship_candidate_id),
  claim_id TEXT NOT NULL REFERENCES claims(claim_id),
  ref_name TEXT NOT NULL,
  created_seq INTEGER NOT NULL,
  recycled_seq INTEGER
);

CREATE TABLE forge_etags (
  object_key TEXT PRIMARY KEY,
  etag TEXT,
  last_response TEXT NOT NULL,
  fetched_unix INTEGER NOT NULL,
  snapshot_id TEXT
);

CREATE TABLE forge_api_windows (
  window_start_unix INTEGER PRIMARY KEY,
  requests INTEGER NOT NULL CHECK (requests >= 0),
  not_modified INTEGER NOT NULL DEFAULT 0,
  rate_limited INTEGER NOT NULL DEFAULT 0,
  backoff_until_unix INTEGER,
  consecutive_failures INTEGER NOT NULL DEFAULT 0
);

CREATE TABLE forge_refresh_requests (
  request_id TEXT PRIMARY KEY,
  object_key TEXT NOT NULL,
  reason TEXT NOT NULL CHECK (reason IN ('dependency','periodic','manual')),
  claim_id TEXT,
  requested_seq INTEGER NOT NULL,
  served_seq INTEGER,
  outcome TEXT
);
CREATE UNIQUE INDEX forge_refresh_requests_one_pending_per_key
  ON forge_refresh_requests(object_key) WHERE served_seq IS NULL;

CREATE TABLE volume_identity (
  singleton INTEGER PRIMARY KEY CHECK (singleton = 1),
  volume_set_key TEXT NOT NULL,
  created_unix INTEGER NOT NULL
);

CREATE TABLE refresh_freshness (
  kind TEXT PRIMARY KEY CHECK (kind IN ('agent_discovery','credential_poll','forge_refresh','disk_sample','docker_api_probe')),
  last_started_unix INTEGER,
  last_ok_unix INTEGER,
  last_error TEXT
);

DROP TRIGGER notifications_kind_known;
CREATE TRIGGER notifications_kind_known BEFORE INSERT ON notifications
WHEN NEW.kind NOT IN ('worktree_not_registered','worktree_cleanup_failed','claim_submitted','next_step_changed',
                      'job_dispatched','launch_refused','job_launched','job_terminal_collected',
                      'job_cancel_requested','decision_recorded','claim_closed','snapshot_changed',
                      'runtime_instance_changed','answer_requested','dispatch_gate_changed',
                      'release_changed','disk_alert')
  OR NEW.event_id IS NULL OR NEW.created_at_core IS NULL
BEGIN SELECT RAISE(ABORT, 'V7: notification kind 不在清單或缺 event_id／created_at_core'); END;

CREATE TRIGGER subscription_reservations_released_once
BEFORE UPDATE OF released_seq ON subscription_reservations
WHEN OLD.released_seq IS NOT NULL AND NEW.released_seq IS NOT OLD.released_seq
BEGIN SELECT RAISE(ABORT, 'M4: subscription reservation release 只能寫入一次'); END;

CREATE TRIGGER job_api_reservations_immutable BEFORE UPDATE ON job_api_reservations
BEGIN SELECT RAISE(ABORT, 'M4: job API reservation 不可變'); END;
CREATE TRIGGER job_api_reservations_no_delete BEFORE DELETE ON job_api_reservations
BEGIN SELECT RAISE(ABORT, 'M4: job API reservation append-only'); END;
CREATE TRIGGER job_usage_immutable BEFORE UPDATE ON job_usage
BEGIN SELECT RAISE(ABORT, 'M4: job usage 不可變'); END;
CREATE TRIGGER job_usage_no_delete BEFORE DELETE ON job_usage
BEGIN SELECT RAISE(ABORT, 'M4: job usage append-only'); END;
CREATE TRIGGER job_selection_traces_immutable BEFORE UPDATE ON job_selection_traces
BEGIN SELECT RAISE(ABORT, 'M4: job selection trace 不可變'); END;
CREATE TRIGGER job_selection_traces_no_delete BEFORE DELETE ON job_selection_traces
BEGIN SELECT RAISE(ABORT, 'M4: job selection trace append-only'); END;

CREATE TRIGGER uid_leases_processes_cleared_once
BEFORE UPDATE OF processes_cleared_seq ON uid_leases
WHEN OLD.processes_cleared_seq IS NOT NULL AND NEW.processes_cleared_seq IS NOT OLD.processes_cleared_seq
BEGIN SELECT RAISE(ABORT, 'M4: processes_cleared_seq 只能寫入一次'); END;
CREATE TRIGGER uid_leases_released_once
BEFORE UPDATE OF released_seq ON uid_leases
WHEN OLD.released_seq IS NOT NULL AND NEW.released_seq IS NOT OLD.released_seq
BEGIN SELECT RAISE(ABORT, 'M4: uid lease release 只能寫入一次'); END;
CREATE TRIGGER credential_grants_state_forward_only
BEFORE UPDATE OF state ON credential_grants
WHEN NEW.state IS NOT OLD.state AND NOT (
    (OLD.state = 'intended' AND NEW.state IN ('materialized','revoked'))
 OR (OLD.state = 'materialized' AND NEW.state = 'revoked')
)
BEGIN SELECT RAISE(ABORT, 'M4: credential grant state 只能前進'); END;

CREATE TRIGGER release_records_immutable BEFORE UPDATE ON release_records
BEGIN SELECT RAISE(ABORT, 'M4: release record 不可變'); END;
CREATE TRIGGER release_records_no_delete BEFORE DELETE ON release_records
BEGIN SELECT RAISE(ABORT, 'M4: release records append-only'); END;
CREATE TRIGGER release_requests_processed_once
BEFORE UPDATE OF processed_unix ON release_requests
WHEN OLD.processed_unix IS NOT NULL AND NEW.processed_unix IS NOT OLD.processed_unix
BEGIN SELECT RAISE(ABORT, 'M4: release request processed_unix 只能寫入一次'); END;
CREATE TRIGGER release_promotions_backup_sha256_once
BEFORE UPDATE OF backup_sha256 ON release_promotions
WHEN OLD.backup_sha256 IS NOT NULL AND NEW.backup_sha256 IS NOT OLD.backup_sha256
BEGIN SELECT RAISE(ABORT, 'M4: release promotion backup_sha256 只能寫入一次'); END;
CREATE TRIGGER release_promotions_state_forward_only
BEFORE UPDATE OF state ON release_promotions
WHEN NEW.state IS NOT OLD.state AND NOT (
    (OLD.state = 'requested' AND NEW.state IN ('waiting_drain','backed_up','switched','refused'))
 OR (OLD.state = 'waiting_drain' AND NEW.state IN ('backed_up','switched','refused'))
 OR (OLD.state = 'backed_up' AND NEW.state IN ('switched','rolling_back','refused'))
 OR (OLD.state = 'switched' AND NEW.state IN ('healthy','rolling_back'))
 OR (OLD.state = 'healthy' AND NEW.state = 'rolling_back')
 OR (OLD.state = 'rolling_back' AND NEW.state = 'rolled_back')
 OR (OLD.state NOT IN ('rolled_back','refused') AND NEW.state = 'rolled_back' AND NEW.reason = 'restored_from_backup')
)
BEGIN SELECT RAISE(ABORT, 'M4: release promotion state 只能依序前進'); END;

CREATE TRIGGER image_builtin_releases_immutable BEFORE UPDATE ON image_builtin_releases
BEGIN SELECT RAISE(ABORT, 'M4: image builtin release 不可變'); END;
CREATE TRIGGER image_builtin_releases_no_delete BEFORE DELETE ON image_builtin_releases
BEGIN SELECT RAISE(ABORT, 'M4: image builtin releases append-only'); END;
CREATE TRIGGER image_adoptions_immutable BEFORE UPDATE ON image_adoptions
BEGIN SELECT RAISE(ABORT, 'M4: image adoption 不可變'); END;
CREATE TRIGGER image_adoptions_no_delete BEFORE DELETE ON image_adoptions
BEGIN SELECT RAISE(ABORT, 'M4: image adoptions append-only'); END;
CREATE TRIGGER dispatch_gates_closed_once
BEFORE UPDATE OF closed_seq ON dispatch_gates
WHEN OLD.closed_seq IS NOT NULL AND NEW.closed_seq IS NOT OLD.closed_seq
BEGIN SELECT RAISE(ABORT, 'M4: dispatch gate close 只能寫入一次'); END;
CREATE TRIGGER merge_intents_immutable BEFORE UPDATE ON merge_intents
BEGIN SELECT RAISE(ABORT, 'M4: merge intent 不可變'); END;
CREATE TRIGGER merge_intents_no_delete BEFORE DELETE ON merge_intents
BEGIN SELECT RAISE(ABORT, 'M4: merge intents append-only'); END;
CREATE TRIGGER ship_refs_recycled_once
BEFORE UPDATE OF recycled_seq ON ship_refs
WHEN OLD.recycled_seq IS NOT NULL AND NEW.recycled_seq IS NOT OLD.recycled_seq
BEGIN SELECT RAISE(ABORT, 'M4: ship ref recycle 只能寫入一次'); END;
CREATE TRIGGER forge_refresh_requests_served_once
BEFORE UPDATE OF served_seq ON forge_refresh_requests
WHEN OLD.served_seq IS NOT NULL AND NEW.served_seq IS NOT OLD.served_seq
BEGIN SELECT RAISE(ABORT, 'M4: forge refresh served_seq 只能寫入一次'); END;
CREATE TRIGGER volume_identity_immutable BEFORE UPDATE ON volume_identity
BEGIN SELECT RAISE(ABORT, 'M4: volume identity 不可變'); END;
CREATE TRIGGER volume_identity_no_delete BEFORE DELETE ON volume_identity
BEGIN SELECT RAISE(ABORT, 'M4: volume identity append-only'); END;
CREATE TRIGGER forge_api_windows_requests_forward_only
BEFORE UPDATE OF requests ON forge_api_windows
WHEN NEW.requests < OLD.requests
BEGIN SELECT RAISE(ABORT, 'M4: forge API requests 只能增加'); END;
