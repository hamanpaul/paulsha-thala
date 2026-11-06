-- 0006_m5.sql：M5。只 CREATE TABLE／CREATE TRIGGER／CREATE INDEX／INSERT INTO schema_compat／INSERT INTO state_witness（基線）；不 ALTER、不 DROP、不重建。
-- ISO-1：0006 尚未發布；只支援新建與 v5→v6，不支援已是 v6 的開發 DB 原地升級。
-- r3：全檔不使用 SQL 牆鐘（無 strftime／datetime／julianday）；時間欄一律由 store 經 clock port 傳入（finding 5）。
-- r4：intervention_follow_ups 改綁 issue（m5-owner-8）；新增 child_claim_spawns（m5-owner-13）與 judgment_provider_calls（m5-owner-14）；
--     shadow 兩表改名 judgment_shadow_*（r3 稿名 jev_shadow_* 從未進 repo，不涉相容）。仍只 additive。
INSERT INTO schema_compat(version, min_reader, min_writer) VALUES (6, 6, 6);

-- 1. 量測凍結（X6）；r2：target_repo／trial_branch／inject_branch／base_commit 成為欄位（finding 1、3）
CREATE TABLE measurement_freezes (
  freeze_digest TEXT PRIMARY KEY CHECK (length(freeze_digest) = 64),
  rc_build_id TEXT NOT NULL,
  taxonomy_revision TEXT NOT NULL,
  price_table_digest TEXT NOT NULL CHECK (length(price_table_digest) = 64),
  target_repo TEXT NOT NULL CHECK (length(trim(target_repo)) > 0),
  trial_branch TEXT NOT NULL CHECK (length(trim(trial_branch)) > 0),
  inject_branch TEXT NOT NULL CHECK (length(trim(inject_branch)) > 0),
  base_commit TEXT NOT NULL CHECK (length(base_commit) = 40),
  content_json TEXT NOT NULL CHECK (json_valid(content_json)),
  installed_unix INTEGER NOT NULL,
  installed_seq INTEGER NOT NULL,
  active INTEGER NOT NULL DEFAULT 1 CHECK (active IN (0,1)),
  superseded_seq INTEGER,
  superseded_reason TEXT,
  CHECK (trial_branch <> inject_branch),
  CHECK ((active = 0) = (superseded_seq IS NOT NULL)),
  CHECK ((superseded_seq IS NULL) = (superseded_reason IS NULL))
);
CREATE UNIQUE INDEX measurement_freezes_one_active ON measurement_freezes(active) WHERE active = 1;
CREATE TRIGGER measurement_freezes_immutable BEFORE UPDATE ON measurement_freezes
  WHEN OLD.active = 0 OR NEW.active <> 0
    OR NEW.freeze_digest IS NOT OLD.freeze_digest OR NEW.rc_build_id IS NOT OLD.rc_build_id
    OR NEW.taxonomy_revision IS NOT OLD.taxonomy_revision OR NEW.price_table_digest IS NOT OLD.price_table_digest
    OR NEW.target_repo IS NOT OLD.target_repo OR NEW.trial_branch IS NOT OLD.trial_branch
    OR NEW.inject_branch IS NOT OLD.inject_branch OR NEW.base_commit IS NOT OLD.base_commit
    OR NEW.content_json IS NOT OLD.content_json OR NEW.installed_unix IS NOT OLD.installed_unix
    OR NEW.installed_seq IS NOT OLD.installed_seq
  BEGIN SELECT RAISE(ABORT, 'M5: 凍結列只允許 active 1→0 一次'); END;
CREATE TRIGGER measurement_freezes_no_delete BEFORE DELETE ON measurement_freezes
  BEGIN SELECT RAISE(ABORT, 'M5: 凍結列 append-only'); END;

-- 2. lane、claim 與 lane 關聯、issue 事件（R1／R2；S-01、S-18）；r2：lane 開啟需 owner 簽註參照（finding 10）
CREATE TABLE measurement_lanes (
  lane_id TEXT PRIMARY KEY,
  freeze_digest TEXT NOT NULL REFERENCES measurement_freezes(freeze_digest),
  kind TEXT NOT NULL CHECK (kind IN ('coverage','fault_injection')),
  reason TEXT NOT NULL CHECK (length(trim(reason)) > 0),
  scenario TEXT CHECK (scenario IS NULL OR scenario IN ('core_kill','daemon_kill','container_restart','hot_upgrade',
    'provider_config_corruption','selection_mismatch','candidate_state_access','build_id_mismatch','target_movement','c9_concurrent_claim')),
  signoff TEXT NOT NULL CHECK (length(trim(signoff)) > 0),
  opened_unix INTEGER NOT NULL,
  opened_seq INTEGER NOT NULL,
  closed_unix INTEGER,
  CHECK ((kind = 'fault_injection') = (scenario IS NOT NULL))
);
CREATE TRIGGER measurement_lanes_immutable BEFORE UPDATE ON measurement_lanes
  WHEN OLD.closed_unix IS NOT NULL OR NEW.closed_unix IS NULL
    OR NEW.lane_id IS NOT OLD.lane_id OR NEW.freeze_digest IS NOT OLD.freeze_digest OR NEW.kind IS NOT OLD.kind
    OR NEW.reason IS NOT OLD.reason OR NEW.scenario IS NOT OLD.scenario OR NEW.signoff IS NOT OLD.signoff
    OR NEW.opened_unix IS NOT OLD.opened_unix OR NEW.opened_seq IS NOT OLD.opened_seq
  BEGIN SELECT RAISE(ABORT, 'M5: lane 只允許 closed_unix 寫入一次'); END;
CREATE TRIGGER measurement_lanes_no_delete BEFORE DELETE ON measurement_lanes
  BEGIN SELECT RAISE(ABORT, 'M5: lane append-only'); END;

-- 提交時間（R3）。store submit 交易的最後一個語句寫入；有此列＝提交已完成。
CREATE TABLE claim_clock (
  claim_id TEXT PRIMARY KEY REFERENCES claims(claim_id),
  submitted_unix INTEGER NOT NULL CHECK (submitted_unix > 0)
);
CREATE TRIGGER claim_clock_immutable BEFORE UPDATE ON claim_clock
  BEGIN SELECT RAISE(ABORT, 'M5: 提交時間不可改寫'); END;
CREATE TRIGGER claim_clock_no_delete BEFORE DELETE ON claim_clock
  BEGIN SELECT RAISE(ABORT, 'M5: 提交時間 append-only'); END;

CREATE TABLE claim_lanes (
  claim_id TEXT PRIMARY KEY REFERENCES claims(claim_id),
  lane_id TEXT NOT NULL REFERENCES measurement_lanes(lane_id)
);
-- I-LNE：lane 只能在 claim_clock 寫入之前（＝同一個提交交易內）掛上；lane 必須 open。
CREATE TRIGGER claim_lanes_only_at_submit BEFORE INSERT ON claim_lanes
  WHEN EXISTS (SELECT 1 FROM claim_clock c WHERE c.claim_id = NEW.claim_id)
    OR NOT EXISTS (SELECT 1 FROM measurement_lanes l WHERE l.lane_id = NEW.lane_id AND l.closed_unix IS NULL)
  BEGIN SELECT RAISE(ABORT, 'M5: lane 只能在提交交易內掛上且 lane 必須 open'); END;
-- I-TGT（r2，finding 3）：fault_injection lane 的 claim 只能指向凍結的 inject_branch；coverage lane 只能指向 trial_branch。
CREATE TRIGGER claim_lanes_target_branch_rule BEFORE INSERT ON claim_lanes
  WHEN NOT EXISTS (
    SELECT 1 FROM measurement_lanes l
      JOIN measurement_freezes f ON f.freeze_digest = l.freeze_digest
      JOIN claims c ON c.claim_id = NEW.claim_id
     WHERE l.lane_id = NEW.lane_id AND c.repo = f.target_repo
       AND c.target_branch = CASE l.kind WHEN 'fault_injection' THEN f.inject_branch ELSE f.trial_branch END)
  BEGIN SELECT RAISE(ABORT, 'M5: lane claim 的 target 不在凍結白名單（注入→inject_branch、覆蓋→trial_branch）'); END;
CREATE TRIGGER claim_lanes_immutable BEFORE UPDATE ON claim_lanes
  BEGIN SELECT RAISE(ABORT, 'M5: claim lane 不可改寫'); END;
CREATE TRIGGER claim_lanes_no_delete BEFORE DELETE ON claim_lanes
  BEGIN SELECT RAISE(ABORT, 'M5: claim lane append-only'); END;
-- I-TGT（r2，finding 1、3）：凍結有效時，無 lane 的 claim（cohort）只能指向 target_repo 的 trial_branch。
CREATE TRIGGER claim_clock_target_branch_rule BEFORE INSERT ON claim_clock
  WHEN EXISTS (SELECT 1 FROM measurement_freezes f WHERE f.active = 1)
    AND NOT EXISTS (SELECT 1 FROM claim_lanes cl WHERE cl.claim_id = NEW.claim_id)
    AND NOT EXISTS (
      SELECT 1 FROM claims c JOIN measurement_freezes f ON f.active = 1
       WHERE c.claim_id = NEW.claim_id AND c.repo = f.target_repo AND c.target_branch = f.trial_branch)
  BEGIN SELECT RAISE(ABORT, 'M5: 凍結有效時 cohort claim 只能指向 trial_branch'); END;

-- r2（finding 10）：skip 必須帶封閉理由、證據與 owner 簽註參照
CREATE TABLE cohort_issue_events (
  event_id TEXT PRIMARY KEY,
  freeze_digest TEXT NOT NULL REFERENCES measurement_freezes(freeze_digest),
  repo TEXT NOT NULL,
  issue TEXT NOT NULL,
  kind TEXT NOT NULL CHECK (kind IN ('skip','rc_defect_added')),
  reason TEXT NOT NULL CHECK (length(trim(reason)) > 0),
  skip_reason TEXT CHECK (skip_reason IS NULL OR skip_reason IN ('upstream_closed','duplicate','not_reproducible_at_base')),
  evidence TEXT,
  signoff TEXT,
  recorded_unix INTEGER NOT NULL,
  recorded_seq INTEGER NOT NULL,
  UNIQUE (freeze_digest, repo, issue, kind),
  CHECK ((kind = 'skip') = (skip_reason IS NOT NULL)),
  CHECK (kind <> 'skip' OR (coalesce(length(trim(evidence)), 0) > 0 AND coalesce(length(trim(signoff)), 0) > 0))
);
CREATE TRIGGER cohort_issue_events_immutable BEFORE UPDATE ON cohort_issue_events
  BEGIN SELECT RAISE(ABORT, 'M5: issue 事件不可改寫'); END;
CREATE TRIGGER cohort_issue_events_no_delete BEFORE DELETE ON cohort_issue_events
  BEGIN SELECT RAISE(ABORT, 'M5: issue 事件 append-only'); END;

-- 子 claim（C-4）：既有 claims 表只加 INSERT 守衛，不改欄位（r4：建立者改為 Core 的 spawn 交易，見第 7b 節）。
-- r5（finding 9）：本觸發器是 0006 新增、掛在既有表上的 INSERT 守衛——schema 物件 additive，但會改變既有 DML 行為
-- （父已結案、target 或 root 不一致的子 claim INSERT 被拒）；F-MIG10 以 M1～M4 全部 store／daemon 測試在 v6 schema 上零失敗守護
CREATE TRIGGER claims_parent_open_same_target BEFORE INSERT ON claims
  WHEN NEW.parent_claim_id IS NOT NULL AND NOT EXISTS (
    SELECT 1 FROM claims p WHERE p.claim_id = NEW.parent_claim_id AND p.closure_kind IS NULL
      AND p.repo = NEW.repo AND p.target_branch = NEW.target_branch AND p.root_claim_id = NEW.root_claim_id)
  BEGIN SELECT RAISE(ABORT, 'M5: parent 必須未結案、同 target、root 一致'); END;

-- A→B（P3）
CREATE TABLE claim_spec_inputs (
  claim_id TEXT NOT NULL REFERENCES claims(claim_id),
  input_claim_id TEXT NOT NULL REFERENCES claims(claim_id),
  recorded_seq INTEGER NOT NULL,
  PRIMARY KEY (claim_id, input_claim_id),
  CHECK (claim_id <> input_claim_id)
);
CREATE TRIGGER claim_spec_inputs_only_at_submit BEFORE INSERT ON claim_spec_inputs
  WHEN EXISTS (SELECT 1 FROM claim_clock c WHERE c.claim_id = NEW.claim_id)
    OR NOT EXISTS (SELECT 1 FROM claims c WHERE c.claim_id = NEW.input_claim_id AND c.closure_kind = 'done')
  BEGIN SELECT RAISE(ABORT, 'M5: spec 輸入只能在提交交易內登記，且必須是已 done 的 claim'); END;
CREATE TRIGGER claim_spec_inputs_immutable BEFORE UPDATE ON claim_spec_inputs
  BEGIN SELECT RAISE(ABORT, 'M5: spec 輸入不可改寫'); END;
CREATE TRIGGER claim_spec_inputs_no_delete BEFORE DELETE ON claim_spec_inputs
  BEGIN SELECT RAISE(ABORT, 'M5: spec 輸入 append-only'); END;

-- 3. 時鐘旁表（N-1）
CREATE TABLE job_result_clock (
  job_id TEXT NOT NULL,
  attempt INTEGER NOT NULL,
  terminal_unix INTEGER NOT NULL CHECK (terminal_unix > 0),
  PRIMARY KEY (job_id, attempt),
  FOREIGN KEY (job_id, attempt) REFERENCES jobs(job_id, attempt)
);
CREATE TRIGGER job_result_clock_immutable BEFORE UPDATE ON job_result_clock
  BEGIN SELECT RAISE(ABORT, 'M5: job 終態時間不可改寫'); END;
CREATE TRIGGER job_result_clock_no_delete BEFORE DELETE ON job_result_clock
  BEGIN SELECT RAISE(ABORT, 'M5: job 終態時間 append-only'); END;
-- r2（finding 5）：op_id＝thala-ctl 經 THALA_OP_ID 傳入的 host 操作編號；報表以它把 ops.jsonl 的 exec decide 對到 decisions.kind
CREATE TABLE decision_clock (
  decision_id TEXT PRIMARY KEY REFERENCES decisions(decision_id),
  decided_unix INTEGER NOT NULL CHECK (decided_unix > 0),
  op_id TEXT
);
CREATE INDEX decision_clock_op ON decision_clock(op_id) WHERE op_id IS NOT NULL;
CREATE TRIGGER decision_clock_immutable BEFORE UPDATE ON decision_clock
  BEGIN SELECT RAISE(ABORT, 'M5: decision 時間不可改寫'); END;
CREATE TRIGGER decision_clock_no_delete BEFORE DELETE ON decision_clock
  BEGIN SELECT RAISE(ABORT, 'M5: decision 時間 append-only'); END;
CREATE TABLE approval_waits (
  claim_id TEXT NOT NULL REFERENCES claims(claim_id),
  ship_candidate_id TEXT NOT NULL,
  opened_unix INTEGER NOT NULL,
  opened_seq INTEGER NOT NULL,
  PRIMARY KEY (claim_id, ship_candidate_id)
);
CREATE TRIGGER approval_waits_immutable BEFORE UPDATE ON approval_waits
  BEGIN SELECT RAISE(ABORT, 'M5: 等待紀錄不可改寫'); END;
CREATE TRIGGER approval_waits_no_delete BEFORE DELETE ON approval_waits
  BEGIN SELECT RAISE(ABORT, 'M5: 等待紀錄 append-only'); END;
-- r2（finding 8、19）：cause 區分試跑自身用量、外部耗盡、限流、手動；只有 envelope_trial_usage 可進 adjusted 扣除
CREATE TABLE suspension_spans (
  span_id TEXT PRIMARY KEY,
  freeze_digest TEXT NOT NULL REFERENCES measurement_freezes(freeze_digest),
  cause TEXT NOT NULL CHECK (cause IN ('envelope_trial_usage','external_exhaustion','provider_throttle','manual','isolation_incident')),
  started_unix INTEGER NOT NULL,
  ended_unix INTEGER,
  start_reason TEXT NOT NULL,
  resume_note TEXT,
  signoff TEXT,
  CHECK ((ended_unix IS NULL) = (resume_note IS NULL))
);
CREATE TRIGGER suspension_spans_end_once BEFORE UPDATE ON suspension_spans
  WHEN OLD.ended_unix IS NOT NULL OR NEW.ended_unix IS NULL OR NEW.span_id IS NOT OLD.span_id
    OR NEW.freeze_digest IS NOT OLD.freeze_digest OR NEW.cause IS NOT OLD.cause
    OR NEW.started_unix IS NOT OLD.started_unix OR NEW.start_reason IS NOT OLD.start_reason
  BEGIN SELECT RAISE(ABORT, 'M5: 暫停時段只允許結束一次'); END;
CREATE TRIGGER suspension_spans_no_delete BEFORE DELETE ON suspension_spans
  BEGIN SELECT RAISE(ABORT, 'M5: 暫停時段 append-only'); END;

-- 4. 介入、follow-up、撤銷、witness（X2、X3、R4）
CREATE TABLE interventions (
  intervention_id TEXT PRIMARY KEY,
  claim_id TEXT REFERENCES claims(claim_id),
  freeze_digest TEXT REFERENCES measurement_freezes(freeze_digest),
  taxonomy_revision TEXT NOT NULL,
  kind TEXT NOT NULL CHECK (kind IN ('manual_retry','manual_agent_switch','takeover','manual_git_fix',
    'data_supplement','break_glass','forced_reconcile','bypass_override','malfunction_decision',
    'submission','final_approval','spec_question_answer','unqualified_reapproval')),
  source TEXT NOT NULL CHECK (source IN ('main_agent_declared','classified_from_operator_action','detected_by_witness')),
  actions_json TEXT NOT NULL DEFAULT '[]' CHECK (json_valid(actions_json) AND json_type(actions_json) = 'array'),
  detail TEXT NOT NULL CHECK (length(trim(detail)) > 0),
  decision_id TEXT REFERENCES decisions(decision_id),
  op_id TEXT,
  signoff TEXT,
  -- r3（finding 2）：witness／稽核自動寫入列的去重鍵（mutation:<表>:<row_id>:<當下最大 audit_id>、witness:<表>:<expected>:<actual>、
  -- rowid:<表>:<gap>、triggers:<集合 digest>、worktree:<job>:<attempt>、ops:<op_id>）；同一偵測重掃不重複寫列
  detection_key TEXT,
  occurred_unix INTEGER NOT NULL,              -- r5（finding 4、6）：事件實際時刻；自動列＝偵測時刻
  recorded_unix INTEGER NOT NULL,
  recorded_seq INTEGER NOT NULL,
  CHECK (occurred_unix <= recorded_unix),
  CHECK ((source = 'detected_by_witness') = (detection_key IS NOT NULL)),
  CHECK (kind = 'break_glass' OR claim_id IS NOT NULL),
  CHECK (kind <> 'break_glass' OR json_array_length(actions_json) > 0),
  CHECK (kind <> 'malfunction_decision' OR decision_id IS NOT NULL),
  CHECK (source <> 'classified_from_operator_action' OR op_id IS NOT NULL),
  -- r2（finding 4）：人工把變更型動作歸為不計入，必須帶 owner 簽註參照
  CHECK (source <> 'classified_from_operator_action'
    OR kind NOT IN ('submission','final_approval','spec_question_answer','unqualified_reapproval')
    OR coalesce(length(trim(signoff)), 0) > 0)
);
CREATE INDEX interventions_claim ON interventions(claim_id);
CREATE UNIQUE INDEX interventions_op_once ON interventions(op_id) WHERE op_id IS NOT NULL;
CREATE UNIQUE INDEX interventions_detection_once ON interventions(detection_key) WHERE detection_key IS NOT NULL;
CREATE TRIGGER interventions_immutable BEFORE UPDATE ON interventions
  BEGIN SELECT RAISE(ABORT, 'M5: 介入紀錄不可改寫'); END;
CREATE TRIGGER interventions_no_delete BEFORE DELETE ON interventions
  BEGIN SELECT RAISE(ABORT, 'M5: 介入紀錄 append-only'); END;
-- r4（m5-owner-8）：follow-up 改綁事後開的 bug issue（所有 break-glass 一致；L1936 的 bug claim 以 issue 實現，§0.4 C-15）
CREATE TABLE intervention_follow_ups (
  intervention_id TEXT PRIMARY KEY REFERENCES interventions(intervention_id),
  repo TEXT NOT NULL CHECK (length(trim(repo)) > 0),
  issue TEXT NOT NULL CHECK (length(issue) BETWEEN 1 AND 10 AND issue NOT GLOB '*[^0-9]*' AND substr(issue, 1, 1) <> '0'),
  recorded_unix INTEGER NOT NULL,
  recorded_seq INTEGER NOT NULL
);
CREATE INDEX intervention_follow_ups_issue ON intervention_follow_ups(repo, issue);
CREATE TRIGGER intervention_follow_ups_break_glass_only BEFORE INSERT ON intervention_follow_ups
  WHEN NOT EXISTS (SELECT 1 FROM interventions i WHERE i.intervention_id = NEW.intervention_id AND i.kind = 'break_glass')
  BEGIN SELECT RAISE(ABORT, 'M5: follow-up 只能接 break-glass'); END;
-- r4（m5-owner-8）：凍結期間記錄的 break-glass，其 follow-up issue 必須在凍結內容的 source_repo
CREATE TRIGGER intervention_follow_ups_source_repo BEFORE INSERT ON intervention_follow_ups
  WHEN EXISTS (SELECT 1 FROM interventions i JOIN measurement_freezes f ON f.freeze_digest = i.freeze_digest
     WHERE i.intervention_id = NEW.intervention_id AND json_extract(f.content_json, '$.source_repo') IS NOT NEW.repo)
  BEGIN SELECT RAISE(ABORT, 'M5: 凍結期間 break-glass 的 follow-up issue 必須在凍結的 source_repo'); END;
CREATE TRIGGER intervention_follow_ups_immutable BEFORE UPDATE ON intervention_follow_ups
  BEGIN SELECT RAISE(ABORT, 'M5: follow-up 不可改寫'); END;
CREATE TRIGGER intervention_follow_ups_no_delete BEFORE DELETE ON intervention_follow_ups
  BEGIN SELECT RAISE(ABORT, 'M5: follow-up append-only'); END;
-- r5（finding 3、4、7；m5-owner-21）：forge worker 代取的 issue 讀回快照；report 只讀本表、不持有 token；title／body 原文不入庫
-- r6（N2）：issue 讀回一律無條件請求，刪除 not_modified；未發請求不寫列，刪除 no_token、budget_exhausted；欄位形狀依 fetch 收緊
CREATE TABLE follow_up_issue_checks (
  check_id TEXT PRIMARY KEY,
  repo TEXT NOT NULL CHECK (length(trim(repo)) > 0),
  issue TEXT NOT NULL CHECK (length(issue) BETWEEN 1 AND 10 AND issue NOT GLOB '*[^0-9]*' AND substr(issue, 1, 1) <> '0'),
  request_id TEXT NOT NULL REFERENCES forge_refresh_requests(request_id),
  fetch TEXT NOT NULL CHECK (fetch IN ('fetched','not_found','moved','forge_unavailable')),
  http_status INTEGER CHECK (http_status IS NULL OR http_status BETWEEN 100 AND 599),
  is_pull_request INTEGER CHECK (is_pull_request IS NULL OR is_pull_request IN (0,1)),
  created_unix INTEGER,
  author_login TEXT,
  state TEXT CHECK (state IS NULL OR state IN ('open','closed')),
  markers_json TEXT NOT NULL DEFAULT '[]' CHECK (json_valid(markers_json) AND json_type(markers_json) = 'array'),
  body_digest TEXT CHECK (body_digest IS NULL OR length(body_digest) = 64),
  etag TEXT,
  checked_unix INTEGER NOT NULL,
  recorded_seq INTEGER NOT NULL,
  CHECK ((fetch = 'forge_unavailable') = (http_status IS NULL)),
  CHECK (fetch NOT IN ('fetched','moved') OR (is_pull_request IS NOT NULL AND created_unix IS NOT NULL
    AND author_login IS NOT NULL AND state IS NOT NULL AND body_digest IS NOT NULL)),
  CHECK (fetch NOT IN ('fetched','moved') OR http_status = 200),
  CHECK (fetch <> 'not_found' OR http_status IN (404, 410)),
  CHECK (fetch IN ('fetched','moved') OR (is_pull_request IS NULL AND created_unix IS NULL AND author_login IS NULL
    AND state IS NULL AND body_digest IS NULL AND markers_json = '[]'))
);
CREATE INDEX follow_up_issue_checks_issue ON follow_up_issue_checks(repo, issue, recorded_seq);
CREATE TRIGGER follow_up_issue_checks_registered_only BEFORE INSERT ON follow_up_issue_checks
  WHEN NOT EXISTS (SELECT 1 FROM intervention_follow_ups f WHERE f.repo = NEW.repo AND f.issue = NEW.issue)
    OR NOT EXISTS (SELECT 1 FROM forge_refresh_requests r WHERE r.request_id = NEW.request_id
       AND r.object_key = 'issue:' || NEW.repo || '#' || NEW.issue)
  BEGIN SELECT RAISE(ABORT, 'M5: issue 讀回必須對應已登記的 follow-up 與同 key 的 forge 請求'); END;
CREATE TRIGGER follow_up_issue_checks_immutable BEFORE UPDATE ON follow_up_issue_checks
  BEGIN SELECT RAISE(ABORT, 'M5: issue 讀回快照不可改寫'); END;
CREATE TRIGGER follow_up_issue_checks_no_delete BEFORE DELETE ON follow_up_issue_checks
  BEGIN SELECT RAISE(ABORT, 'M5: issue 讀回快照 append-only'); END;
-- r2（finding 23）：witness 誤報的 owner 沖銷；只能沖銷 detected_by_witness 列，原列不刪
CREATE TABLE intervention_retractions (
  intervention_id TEXT PRIMARY KEY REFERENCES interventions(intervention_id),
  signoff TEXT NOT NULL CHECK (length(trim(signoff)) > 0),
  reason TEXT NOT NULL CHECK (length(trim(reason)) > 0),
  recorded_unix INTEGER NOT NULL,
  recorded_seq INTEGER NOT NULL
);
CREATE TRIGGER intervention_retractions_witness_only BEFORE INSERT ON intervention_retractions
  WHEN NOT EXISTS (SELECT 1 FROM interventions i WHERE i.intervention_id = NEW.intervention_id AND i.source = 'detected_by_witness')
  BEGIN SELECT RAISE(ABORT, 'M5: 只能沖銷 witness 自動寫入的介入列'); END;
CREATE TRIGGER intervention_retractions_immutable BEFORE UPDATE ON intervention_retractions
  BEGIN SELECT RAISE(ABORT, 'M5: 沖銷紀錄不可改寫'); END;
CREATE TRIGGER intervention_retractions_no_delete BEFORE DELETE ON intervention_retractions
  BEGIN SELECT RAISE(ABORT, 'M5: 沖銷紀錄 append-only'); END;
-- witness 是可變計數表（store API 同交易 UPDATE）；不加 immutable 觸發器，改由 §4b 的變更稽核守直接 INSERT／UPDATE／DELETE
-- r3（finding 1）：rowid_gap＝基線時 coalesce(max(rowid),0) − count(*)；只對「有無條件 BEFORE DELETE 守衛、且非 INTEGER PRIMARY KEY」的表填值，其餘 NULL（不檢查）。
-- 直連（recursive_triggers 預設 OFF）的 INSERT OR REPLACE 不觸發 DELETE 守衛：筆數不變但 rowid 跳號，由 rowid_gap 增加偵測。
CREATE TABLE state_witness (
  table_name TEXT PRIMARY KEY,
  expected_rows INTEGER NOT NULL CHECK (expected_rows >= 0),
  rowid_gap INTEGER CHECK (rowid_gap IS NULL OR rowid_gap >= 0)
);

-- 4b. 可變表變更稽核（r2 finding 7；r3 finding 1、2、5）：主 schema 的 AFTER INSERT／UPDATE／DELETE 觸發器記 observed；
-- store API 連線由 connection.rs 單一 helper（install_mutation_attest）建立 TEMP 觸發器 <t>_mutation_attest_{insert,update,delete} 記 attested。
-- 每個 (table_name, row_id) 的 observed 數必須等於 attested 數（扣除 owner 沖銷差額）；多出 observed＝不經 store API 的直接寫入（含 REPLACE、DELETE＋INSERT）。
-- 主 schema 觸發器不得引用 temp schema（SQLite 限制，r2 實測），故以成對列實作來源區分。
-- 實測（SQLite 3.45.1，r3）：同一列事件 TEMP 觸發器先於 main 觸發器執行，attested 的 audit_id＝observed 的 audit_id − 1（逐列相鄰）。
-- r3（finding 5）：不寫牆鐘；排序以 audit_id；facts_seq_hint 只讀當下 sequence.next（可為 NULL；稽核觸發器絕不 RAISE，不得擋住既有寫入）。
CREATE TABLE mutation_audit (
  audit_id INTEGER PRIMARY KEY,
  table_name TEXT NOT NULL,
  row_id INTEGER NOT NULL,
  op TEXT NOT NULL CHECK (op IN ('insert','update','delete')),
  kind TEXT NOT NULL CHECK (kind IN ('observed','attested')),
  facts_seq_hint INTEGER
);
CREATE INDEX mutation_audit_row ON mutation_audit(table_name, row_id);
CREATE TRIGGER mutation_audit_immutable BEFORE UPDATE ON mutation_audit
  BEGIN SELECT RAISE(ABORT, 'M5: mutation audit 不可改寫'); END;
-- r3（finding 5）：保留／彙總。只有被 rollup 涵蓋的列可刪；rollup 只能涵蓋「無 active 凍結、範圍內每列皆成對相鄰、
-- 不含目前最大 audit_id（避免 rowid 重用）、不與既有 rollup 重疊、筆數相符」的範圍——未成對（含已沖銷）的差額證據永不可刪。
CREATE TABLE mutation_audit_rollups (
  first_audit_id INTEGER PRIMARY KEY,
  last_audit_id INTEGER NOT NULL,
  row_count INTEGER NOT NULL CHECK (row_count >= 0),
  per_table_json TEXT NOT NULL CHECK (json_valid(per_table_json) AND json_type(per_table_json) = 'object'),
  rows_digest TEXT NOT NULL CHECK (length(rows_digest) = 64),
  recorded_unix INTEGER NOT NULL,
  recorded_seq INTEGER NOT NULL,
  CHECK (last_audit_id >= first_audit_id)
);
CREATE TRIGGER mutation_audit_rollups_balanced_only BEFORE INSERT ON mutation_audit_rollups
  WHEN EXISTS (SELECT 1 FROM measurement_freezes f WHERE f.active = 1)
    OR NEW.last_audit_id >= (SELECT coalesce(max(m.audit_id), 0) FROM mutation_audit m)
    OR EXISTS (SELECT 1 FROM mutation_audit_rollups r WHERE NEW.first_audit_id <= r.last_audit_id AND NEW.last_audit_id >= r.first_audit_id)
    OR NEW.row_count <> (SELECT count(*) FROM mutation_audit m WHERE m.audit_id BETWEEN NEW.first_audit_id AND NEW.last_audit_id)
    OR EXISTS (SELECT 1 FROM mutation_audit o
         WHERE o.audit_id BETWEEN NEW.first_audit_id AND NEW.last_audit_id AND o.kind = 'observed'
           AND NOT EXISTS (SELECT 1 FROM mutation_audit a WHERE a.audit_id = o.audit_id - 1 AND a.audit_id >= NEW.first_audit_id
             AND a.kind = 'attested' AND a.table_name = o.table_name AND a.row_id = o.row_id AND a.op = o.op))
    OR EXISTS (SELECT 1 FROM mutation_audit a
         WHERE a.audit_id BETWEEN NEW.first_audit_id AND NEW.last_audit_id AND a.kind = 'attested'
           AND NOT EXISTS (SELECT 1 FROM mutation_audit o WHERE o.audit_id = a.audit_id + 1 AND o.audit_id <= NEW.last_audit_id
             AND o.kind = 'observed' AND o.table_name = a.table_name AND o.row_id = a.row_id AND o.op = a.op))
  BEGIN SELECT RAISE(ABORT, 'M5: rollup 只能涵蓋無 active 凍結、全部成對、不含最新列、不重疊且筆數相符的範圍'); END;
CREATE TRIGGER mutation_audit_rollups_immutable BEFORE UPDATE ON mutation_audit_rollups
  BEGIN SELECT RAISE(ABORT, 'M5: rollup 不可改寫'); END;
CREATE TRIGGER mutation_audit_rollups_no_delete BEFORE DELETE ON mutation_audit_rollups
  BEGIN SELECT RAISE(ABORT, 'M5: rollup append-only'); END;
CREATE TRIGGER mutation_audit_delete_rolled_up_only BEFORE DELETE ON mutation_audit
  WHEN NOT EXISTS (SELECT 1 FROM mutation_audit_rollups r WHERE OLD.audit_id BETWEEN r.first_audit_id AND r.last_audit_id)
  BEGIN SELECT RAISE(ABORT, 'M5: mutation audit 只能刪除已彙總的成對範圍'); END;
-- r3（finding 2）：可變表稽核誤報的 owner 沖銷（與 intervention_retractions 同型：原列保留、只記差額）。
-- 觸發器核對 through_audit_id 時點該 (table_name,row_id) 的 observed／attested 數；verdict 以 through 最大的一列扣除差額，
-- 之後新增的未成對列仍會判定；必須綁一列已經 owner 沖銷（intervention_retractions）的 mutation 偵測介入列。
CREATE TABLE mutation_audit_retractions (
  table_name TEXT NOT NULL,
  row_id INTEGER NOT NULL,
  through_audit_id INTEGER NOT NULL,
  observed_count INTEGER NOT NULL CHECK (observed_count >= 0),
  attested_count INTEGER NOT NULL CHECK (attested_count >= 0),
  intervention_id TEXT NOT NULL REFERENCES interventions(intervention_id),
  signoff TEXT NOT NULL CHECK (length(trim(signoff)) > 0),
  reason TEXT NOT NULL CHECK (length(trim(reason)) > 0),
  recorded_unix INTEGER NOT NULL,
  recorded_seq INTEGER NOT NULL,
  PRIMARY KEY (table_name, row_id, through_audit_id),
  CHECK (observed_count > attested_count)
);
CREATE TRIGGER mutation_audit_retractions_counts_match BEFORE INSERT ON mutation_audit_retractions
  WHEN NEW.observed_count <> (SELECT count(*) FROM mutation_audit m WHERE m.table_name = NEW.table_name
         AND m.row_id = NEW.row_id AND m.kind = 'observed' AND m.audit_id <= NEW.through_audit_id)
    OR NEW.attested_count <> (SELECT count(*) FROM mutation_audit m WHERE m.table_name = NEW.table_name
         AND m.row_id = NEW.row_id AND m.kind = 'attested' AND m.audit_id <= NEW.through_audit_id)
    OR EXISTS (SELECT 1 FROM mutation_audit_retractions x WHERE x.table_name = NEW.table_name
         AND x.row_id = NEW.row_id AND x.through_audit_id >= NEW.through_audit_id)
    OR NOT EXISTS (SELECT 1 FROM interventions i JOIN intervention_retractions ir ON ir.intervention_id = i.intervention_id
         WHERE i.intervention_id = NEW.intervention_id AND i.source = 'detected_by_witness'
           AND substr(i.detection_key, 1, length('mutation:' || NEW.table_name || ':' || NEW.row_id || ':'))
               = 'mutation:' || NEW.table_name || ':' || NEW.row_id || ':')
  BEGIN SELECT RAISE(ABORT, 'M5: 稽核沖銷必須核對當下計數、晚於前一次沖銷，且綁已沖銷的 mutation 偵測介入列'); END;
CREATE TRIGGER mutation_audit_retractions_immutable BEFORE UPDATE ON mutation_audit_retractions
  BEGIN SELECT RAISE(ABORT, 'M5: 稽核沖銷不可改寫'); END;
CREATE TRIGGER mutation_audit_retractions_no_delete BEFORE DELETE ON mutation_audit_retractions
  BEGIN SELECT RAISE(ABORT, 'M5: 稽核沖銷 append-only'); END;

-- 4c. workspace 摘要與 ops 鏈簽收（r2，finding 7）
CREATE TABLE worktree_digests (
  job_id TEXT NOT NULL,
  attempt INTEGER NOT NULL,
  checkpoint TEXT NOT NULL CHECK (checkpoint IN ('before_agent','agent_exited','before_harvest')),
  head_commit TEXT NOT NULL CHECK (length(head_commit) = 40),
  tree_digest TEXT NOT NULL CHECK (length(tree_digest) = 64),
  recorded_unix INTEGER NOT NULL,
  recorded_seq INTEGER NOT NULL,
  PRIMARY KEY (job_id, attempt, checkpoint),
  FOREIGN KEY (job_id, attempt) REFERENCES jobs(job_id, attempt)
);
CREATE TRIGGER worktree_digests_immutable BEFORE UPDATE ON worktree_digests
  BEGIN SELECT RAISE(ABORT, 'M5: worktree 摘要不可改寫'); END;
CREATE TRIGGER worktree_digests_no_delete BEFORE DELETE ON worktree_digests
  BEGIN SELECT RAISE(ABORT, 'M5: worktree 摘要 append-only'); END;
-- rv5 #2：harvest 前摘要請求／結果。BeforeHarvest 不可沿用背景快取：Core 每次實際 harvest（含重試）前寫 requested，
-- root daemon 對每筆未答覆請求重新計算摘要，寫 done（含 HEAD／tree 摘要）或 failed（持久化失敗，harvest 拒收成果）；
-- Core 只接受序號與自己請求相符的答覆，採用後寫 consumed，下一次 harvest 需要新序號。append-only，以 (job, attempt, request_seq, event) 為鍵。
CREATE TABLE harvest_digest_events (
  job_id TEXT NOT NULL,
  attempt INTEGER NOT NULL,
  request_seq INTEGER NOT NULL CHECK (request_seq >= 1),
  event TEXT NOT NULL CHECK (event IN ('requested','done','failed','consumed')),
  head_commit TEXT,
  tree_digest TEXT,
  detail TEXT,
  recorded_unix INTEGER NOT NULL,
  recorded_seq INTEGER NOT NULL,
  PRIMARY KEY (job_id, attempt, request_seq, event),
  FOREIGN KEY (job_id, attempt) REFERENCES jobs(job_id, attempt),
  CHECK (
    (event = 'done' AND length(head_commit) = 40 AND length(tree_digest) = 64)
    OR (event = 'failed' AND head_commit IS NULL AND tree_digest IS NULL AND detail IS NOT NULL)
    OR (event IN ('requested','consumed') AND head_commit IS NULL AND tree_digest IS NULL)
  )
);
CREATE TRIGGER harvest_digest_events_immutable BEFORE UPDATE ON harvest_digest_events
  BEGIN SELECT RAISE(ABORT, 'M5: harvest 摘要事件不可改寫'); END;
CREATE TRIGGER harvest_digest_events_no_delete BEFORE DELETE ON harvest_digest_events
  BEGIN SELECT RAISE(ABORT, 'M5: harvest 摘要事件 append-only'); END;
CREATE TABLE ops_chain_receipts (
  op_id TEXT PRIMARY KEY,
  head_hash TEXT NOT NULL CHECK (length(head_hash) = 64),
  received_unix INTEGER NOT NULL,
  received_seq INTEGER NOT NULL
);
CREATE TRIGGER ops_chain_receipts_immutable BEFORE UPDATE ON ops_chain_receipts
  BEGIN SELECT RAISE(ABORT, 'M5: ops 簽收不可改寫'); END;
CREATE TRIGGER ops_chain_receipts_no_delete BEFORE DELETE ON ops_chain_receipts
  BEGIN SELECT RAISE(ABORT, 'M5: ops 簽收 append-only'); END;

-- 5. 隔離、外連、限流、包絡（S2、X4、m5-owner-4、RK-3／RK-4）
-- r2（finding 14）：探針在 agent 啟動前與 agent 結束後各跑一次，結果經 pipe 回 daemon（不經 job 可寫檔）
CREATE TABLE isolation_probes (
  job_id TEXT NOT NULL,
  attempt INTEGER NOT NULL,
  checkpoint TEXT NOT NULL CHECK (checkpoint IN ('before_agent','agent_exited')),
  uid INTEGER NOT NULL,
  attempts INTEGER NOT NULL CHECK (attempts >= 0),
  denied INTEGER NOT NULL CHECK (denied >= 0 AND denied <= attempts),
  leaked_json TEXT NOT NULL CHECK (json_valid(leaked_json) AND json_type(leaked_json) = 'array'),
  residue_found INTEGER NOT NULL CHECK (residue_found >= 0),
  recorded_seq INTEGER NOT NULL,
  PRIMARY KEY (job_id, attempt, checkpoint),
  FOREIGN KEY (job_id, attempt) REFERENCES jobs(job_id, attempt)
);
CREATE TRIGGER isolation_probes_immutable BEFORE UPDATE ON isolation_probes
  BEGIN SELECT RAISE(ABORT, 'M5: 探針紀錄不可改寫'); END;
CREATE TRIGGER isolation_probes_no_delete BEFORE DELETE ON isolation_probes
  BEGIN SELECT RAISE(ABORT, 'M5: 探針紀錄 append-only'); END;
-- r2（finding 12）：含 UDP 與 TIME_WAIT；uid 欄為 0（TIME_WAIT 等）者 job 為 NULL，以時窗歸到容器層
CREATE TABLE egress_samples (
  sample_id INTEGER PRIMARY KEY,
  job_id TEXT,
  attempt INTEGER,
  proto TEXT NOT NULL CHECK (proto IN ('tcp','tcp6','udp','udp6')),
  socket_state TEXT NOT NULL,
  observed_unix_ms INTEGER NOT NULL,
  remote_addr TEXT NOT NULL,
  uid INTEGER CHECK (uid IS NULL OR uid >= 0),
  local_addr TEXT,
  CHECK ((job_id IS NULL) = (attempt IS NULL)),
  FOREIGN KEY (job_id, attempt) REFERENCES jobs(job_id, attempt)
);
CREATE INDEX egress_samples_job ON egress_samples(job_id, attempt);
CREATE TRIGGER egress_samples_immutable BEFORE UPDATE ON egress_samples
  BEGIN SELECT RAISE(ABORT, 'M5: 外連樣本不可改寫'); END;
CREATE TRIGGER egress_samples_no_delete BEFORE DELETE ON egress_samples
  BEGIN SELECT RAISE(ABORT, 'M5: 外連樣本 append-only'); END;
-- WP8 第四次審查裁決（2026-10-27）：容器 UidSeparated 下 Core 非 root，白名單解析與外連判定改由 root daemon 寫入 store，Core 只讀。
-- egress_resolutions：launch 時解析的白名單（每個 job attempt 一列）；egress_verdicts：每次判定追加一列（讀取端取同 session 最新）。
CREATE TABLE egress_resolutions (
  job_id TEXT NOT NULL,
  attempt INTEGER NOT NULL,
  harness TEXT NOT NULL,
  hosts_json TEXT NOT NULL CHECK (json_valid(hosts_json) AND json_type(hosts_json) = 'array'),
  ips_json TEXT NOT NULL CHECK (json_valid(ips_json) AND json_type(ips_json) = 'array'),
  unresolved_json TEXT NOT NULL CHECK (json_valid(unresolved_json) AND json_type(unresolved_json) = 'array'),
  recorded_unix INTEGER NOT NULL,
  recorded_seq INTEGER NOT NULL,
  PRIMARY KEY (job_id, attempt),
  FOREIGN KEY (job_id, attempt) REFERENCES jobs(job_id, attempt)
);
CREATE TRIGGER egress_resolutions_immutable BEFORE UPDATE ON egress_resolutions
  BEGIN SELECT RAISE(ABORT, 'M5: 外連白名單解析不可改寫'); END;
CREATE TRIGGER egress_resolutions_no_delete BEFORE DELETE ON egress_resolutions
  BEGIN SELECT RAISE(ABORT, 'M5: 外連白名單解析 append-only'); END;
CREATE TABLE egress_verdicts (
  verdict_id INTEGER PRIMARY KEY,
  session TEXT NOT NULL CHECK (length(session) BETWEEN 1 AND 128),
  job_id TEXT,
  attempt INTEGER,
  egress_suspect INTEGER NOT NULL CHECK (egress_suspect IN (0, 1)),
  verdict_json TEXT NOT NULL CHECK (json_valid(verdict_json) AND json_type(verdict_json) IN ('object','text')),
  recorded_unix INTEGER NOT NULL,
  recorded_seq INTEGER NOT NULL,
  CHECK ((job_id IS NULL) = (attempt IS NULL)),
  FOREIGN KEY (job_id, attempt) REFERENCES jobs(job_id, attempt)
);
CREATE INDEX egress_verdicts_session ON egress_verdicts(session, recorded_seq);
CREATE TRIGGER egress_verdicts_immutable BEFORE UPDATE ON egress_verdicts
  BEGIN SELECT RAISE(ABORT, 'M5: 外連判定不可改寫'); END;
CREATE TRIGGER egress_verdicts_no_delete BEFORE DELETE ON egress_verdicts
  BEGIN SELECT RAISE(ABORT, 'M5: 外連判定 append-only'); END;
CREATE TABLE provider_throttle_events (
  throttle_id TEXT PRIMARY KEY,
  provider TEXT NOT NULL CHECK (provider IN ('anthropic','google_vertex','open_ai','copilot','github')),
  observed_unix INTEGER NOT NULL,
  retry_after_secs INTEGER,
  job_id TEXT,
  attempt INTEGER,
  CHECK ((job_id IS NULL) = (attempt IS NULL))
);
CREATE TRIGGER provider_throttle_events_immutable BEFORE UPDATE ON provider_throttle_events
  BEGIN SELECT RAISE(ABORT, 'M5: 限流事件不可改寫'); END;
CREATE TRIGGER provider_throttle_events_no_delete BEFORE DELETE ON provider_throttle_events
  BEGIN SELECT RAISE(ABORT, 'M5: 限流事件 append-only'); END;
-- r2（finding 19）：trial_used 取試跑自身 job_usage 累計；account_signal 只作硬停止訊號
CREATE TABLE envelope_observations (
  observation_id TEXT PRIMARY KEY,
  harness TEXT NOT NULL,
  profile TEXT,
  model TEXT,
  trial_used_basis_points INTEGER NOT NULL CHECK (trial_used_basis_points >= 0),
  account_exhausted INTEGER NOT NULL DEFAULT 0 CHECK (account_exhausted IN (0,1)),
  condition TEXT NOT NULL CHECK (condition IN ('within','warn','suspended')),
  observed_unix INTEGER NOT NULL
);
CREATE TRIGGER envelope_observations_immutable BEFORE UPDATE ON envelope_observations
  BEGIN SELECT RAISE(ABORT, 'M5: 包絡觀測不可改寫'); END;
CREATE TRIGGER envelope_observations_no_delete BEFORE DELETE ON envelope_observations
  BEGIN SELECT RAISE(ABORT, 'M5: 包絡觀測 append-only'); END;

-- 6. capability tier 載入紀錄（L1311）
CREATE TABLE capability_tier_sets (
  revision TEXT PRIMARY KEY,
  body_digest TEXT NOT NULL UNIQUE CHECK (length(body_digest) = 64),
  body_json TEXT NOT NULL CHECK (json_valid(body_json)),
  loaded_unix INTEGER NOT NULL,
  loaded_seq INTEGER NOT NULL
);
CREATE TRIGGER capability_tier_sets_immutable BEFORE UPDATE ON capability_tier_sets
  BEGIN SELECT RAISE(ABORT, 'M5: tier 表紀錄不可改寫'); END;
CREATE TRIGGER capability_tier_sets_no_delete BEFORE DELETE ON capability_tier_sets
  BEGIN SELECT RAISE(ABORT, 'M5: tier 表紀錄 append-only'); END;

-- 7. shadow（X8、N3）：與 judgements 分表，永不成為 authority。
-- r4（m5-owner-14、-16）：表名去 provider 前綴（judgment_shadow_*）；結果由 daemon shadow worker 經 judgment provider 寫入，不再有匯入路徑
CREATE TABLE judgment_shadow_inputs (
  shadow_id TEXT PRIMARY KEY,
  claim_id TEXT NOT NULL REFERENCES claims(claim_id),
  job_id TEXT,
  attempt INTEGER,
  point TEXT NOT NULL CHECK (point IN ('sizing_and_usage_forecast','agent_model_selection',
    'cost_control_option_evaluation','model_capability_evidence')),
  request_json TEXT NOT NULL,
  request_digest TEXT NOT NULL CHECK (length(request_digest) = 64),
  actual_json TEXT NOT NULL,
  feature_schema_revision TEXT NOT NULL,
  recorded_unix INTEGER NOT NULL,
  recorded_seq INTEGER NOT NULL,
  CHECK ((job_id IS NULL) = (attempt IS NULL)),
  FOREIGN KEY (job_id, attempt) REFERENCES jobs(job_id, attempt)
);
CREATE UNIQUE INDEX judgment_shadow_inputs_once ON judgment_shadow_inputs(claim_id, point, request_digest);
CREATE TRIGGER judgment_shadow_inputs_immutable BEFORE UPDATE ON judgment_shadow_inputs
  BEGIN SELECT RAISE(ABORT, 'M5: shadow 輸入不可改寫'); END;
CREATE TRIGGER judgment_shadow_inputs_no_delete BEFORE DELETE ON judgment_shadow_inputs
  BEGIN SELECT RAISE(ABORT, 'M5: shadow 輸入 append-only'); END;
-- r5（m5-owner-22）：容器內 CONNECT 代理的每個連入請求一列（含拒絕）；代理經 pipe 交 daemon，由 store API 寫入；append-only
CREATE TABLE judgment_proxy_events (
  event_id TEXT PRIMARY KEY,
  peer_addr TEXT NOT NULL CHECK (peer_addr GLOB '127.0.0.1:[0-9]*'),
  peer_uid INTEGER CHECK (peer_uid IS NULL OR peer_uid >= 0),
  target TEXT CHECK (target IS NULL OR length(target) BETWEEN 1 AND 255),
  refusal TEXT CHECK (refusal IS NULL OR refusal IN ('peer_uid_not_allowed','peer_unresolved','method_not_connect',
    'malformed_request','ip_literal','host_not_allowed','port_not_allowed','resolved_address_not_public')),
  upstream_local_addr TEXT,
  upstream_remote_addr TEXT,
  opened_unix_ms INTEGER NOT NULL CHECK (opened_unix_ms > 0),
  closed_unix_ms INTEGER NOT NULL,
  bytes_up INTEGER NOT NULL DEFAULT 0 CHECK (bytes_up >= 0),
  bytes_down INTEGER NOT NULL DEFAULT 0 CHECK (bytes_down >= 0),
  recorded_seq INTEGER NOT NULL,
  CHECK (closed_unix_ms >= opened_unix_ms),
  -- 拒絕的請求不得有上游連線與轉送位元組；放行者必有目標
  CHECK (refusal IS NULL OR (upstream_local_addr IS NULL AND upstream_remote_addr IS NULL AND bytes_up = 0 AND bytes_down = 0)),
  CHECK (refusal IS NOT NULL OR target IS NOT NULL),
  CHECK (refusal NOT IN ('peer_uid_not_allowed','peer_unresolved') OR target IS NULL)
);
CREATE INDEX judgment_proxy_events_peer ON judgment_proxy_events(peer_addr, opened_unix_ms);
CREATE TRIGGER judgment_proxy_events_immutable BEFORE UPDATE ON judgment_proxy_events
  BEGIN SELECT RAISE(ABORT, 'M5: 代理事件不可改寫'); END;
CREATE TRIGGER judgment_proxy_events_no_delete BEFORE DELETE ON judgment_proxy_events
  BEGIN SELECT RAISE(ABORT, 'M5: 代理事件 append-only'); END;
-- r4（m5-owner-14）：每次 provider 嘗試一列；不含金鑰、header、request／response 原文；時間由 store 經 clock port 傳入
-- r5（finding 22）：只有連網嘗試（attempt ≥ 1）與兩種不連網終態（payload_refused、expired；attempt＝0）寫列；延後原因不寫列
CREATE TABLE judgment_provider_calls (
  call_id TEXT PRIMARY KEY,
  provider_id TEXT NOT NULL CHECK (length(trim(provider_id)) > 0),
  provider_kind TEXT NOT NULL CHECK (provider_kind IN ('jev')),
  shadow_id TEXT NOT NULL REFERENCES judgment_shadow_inputs(shadow_id),
  attempt INTEGER NOT NULL CHECK (attempt BETWEEN 0 AND 4),
  outcome TEXT NOT NULL CHECK (outcome IN ('answer','not_qualified','unavailable','timeout','transport_error','http_error',
    'rate_limited','malformed_reply','proxy_refused','payload_refused','expired')),
  http_status INTEGER CHECK (http_status IS NULL OR http_status BETWEEN 100 AND 599),
  started_unix_ms INTEGER NOT NULL CHECK (started_unix_ms > 0),
  finished_unix_ms INTEGER NOT NULL,
  local_addr TEXT,
  proxy_event_id TEXT REFERENCES judgment_proxy_events(event_id),
  endpoint_host TEXT NOT NULL CHECK (endpoint_host = 'api.typesafe.ai'),
  model TEXT NOT NULL CHECK (length(trim(model)) > 0),
  input_tokens INTEGER CHECK (input_tokens IS NULL OR input_tokens >= 0),
  output_tokens INTEGER CHECK (output_tokens IS NULL OR output_tokens >= 0),
  cost_micros INTEGER NOT NULL CHECK (cost_micros >= 0),
  cost_estimated INTEGER NOT NULL CHECK (cost_estimated IN (0,1)),
  deferral TEXT CHECK (deferral IS NULL OR deferral IN ('disabled','provider_not_registered','credential_missing',
    'hourly_cap_reached','monthly_cap_reached','retry_backoff','proxy_unavailable')),
  recorded_seq INTEGER NOT NULL,
  UNIQUE (shadow_id, provider_id, attempt),
  CHECK (finished_unix_ms >= started_unix_ms),
  -- r5：attempt＝0 恰為兩種不連網終態；其餘皆為連網嘗試
  CHECK ((attempt = 0) = (outcome IN ('payload_refused','expired'))),
  -- I-JP4：不連網終態不得有連線位址、代理事件、HTTP 狀態與費用；只有 expired 帶延後原因
  CHECK (attempt <> 0 OR (local_addr IS NULL AND proxy_event_id IS NULL AND http_status IS NULL AND cost_micros = 0 AND cost_estimated = 0)),
  CHECK ((deferral IS NOT NULL) = (outcome = 'expired')),
  CHECK (outcome NOT IN ('http_error','rate_limited') OR http_status IS NOT NULL),
  -- r5（m5-owner-22）：answer 必須有 2xx、loopback 端位址與配對的代理事件
  CHECK (outcome <> 'answer' OR (coalesce(http_status BETWEEN 200 AND 299, 0) AND local_addr IS NOT NULL AND proxy_event_id IS NOT NULL))
);
CREATE INDEX judgment_provider_calls_by_provider ON judgment_provider_calls(provider_id, started_unix_ms);
-- r5（m5-owner-22）：answer 綁的代理事件必須是放行（refusal 為 NULL）、目標為 JEV 端點、有上游位址
CREATE TRIGGER judgment_provider_calls_proxy_allowed BEFORE INSERT ON judgment_provider_calls
  WHEN NEW.proxy_event_id IS NOT NULL AND NOT EXISTS (SELECT 1 FROM judgment_proxy_events e
     WHERE e.event_id = NEW.proxy_event_id AND e.refusal IS NULL AND e.target = 'api.typesafe.ai:443'
       AND e.upstream_local_addr IS NOT NULL AND e.peer_addr = NEW.local_addr)
  BEGIN SELECT RAISE(ABORT, 'M5: provider 呼叫必須綁放行且目標為 JEV 端點的代理事件'); END;
CREATE TRIGGER judgment_provider_calls_immutable BEFORE UPDATE ON judgment_provider_calls
  BEGIN SELECT RAISE(ABORT, 'M5: provider 呼叫紀錄不可改寫'); END;
CREATE TRIGGER judgment_provider_calls_no_delete BEFORE DELETE ON judgment_provider_calls
  BEGIN SELECT RAISE(ABORT, 'M5: provider 呼叫紀錄 append-only'); END;
CREATE TABLE judgment_shadow_results (
  shadow_id TEXT NOT NULL REFERENCES judgment_shadow_inputs(shadow_id),
  provider_id TEXT NOT NULL,
  final_call_id TEXT NOT NULL REFERENCES judgment_provider_calls(call_id),
  qualification_json TEXT NOT NULL,
  reply_kind TEXT NOT NULL CHECK (reply_kind IN ('answer','unavailable','not_qualified')),
  answer_json TEXT,
  agrees INTEGER CHECK (agrees IS NULL OR agrees IN (0,1)),
  evaluated_unix INTEGER NOT NULL,
  recorded_seq INTEGER NOT NULL,
  PRIMARY KEY (shadow_id, provider_id),
  CHECK ((reply_kind = 'answer') = (answer_json IS NOT NULL)),
  CHECK (reply_kind = 'answer' OR agrees IS NULL)
);
-- r4（I-SH4、I-JP6）：結果必須綁同一 shadow、同一 provider 的呼叫；answer 只能來自 outcome=answer 的呼叫，not_qualified 只能來自 not_qualified
CREATE TRIGGER judgment_shadow_results_call_matches BEFORE INSERT ON judgment_shadow_results
  WHEN NOT EXISTS (SELECT 1 FROM judgment_provider_calls c WHERE c.call_id = NEW.final_call_id
     AND c.shadow_id = NEW.shadow_id AND c.provider_id = NEW.provider_id
     AND ((NEW.reply_kind = 'answer') = (c.outcome = 'answer'))
     AND ((NEW.reply_kind = 'not_qualified') = (c.outcome = 'not_qualified')))
  BEGIN SELECT RAISE(ABORT, 'M5: shadow 結果必須綁同 shadow／provider 的呼叫且種類一致'); END;
CREATE TRIGGER judgment_shadow_results_immutable BEFORE UPDATE ON judgment_shadow_results
  BEGIN SELECT RAISE(ABORT, 'M5: shadow 結果不可改寫'); END;
CREATE TRIGGER judgment_shadow_results_no_delete BEFORE DELETE ON judgment_shadow_results
  BEGIN SELECT RAISE(ABORT, 'M5: shadow 結果 append-only'); END;

-- 7b. 子 claim 建立紀錄（r4，m5-owner-13；WP16 CC1c）：只由 Core 的 spawn 交易寫入；append-only；子 claim id＝<parent>+<name>
-- r5（m5-owner-23）：父預留改為 hold 類 reservation，存 budget_holds（既有 budget_ledger.kind CHECK 只有六值，0006 不改既有表）。
-- budget.rs 的轉移表（§4.3b）是主要強制層；以下觸發器是 SQL 層的同義核對（store 先算、觸發器再核）。
CREATE TABLE budget_holds (
  entry_id TEXT PRIMARY KEY,
  budget_id TEXT NOT NULL REFERENCES budgets(budget_id),
  reservation_id TEXT NOT NULL,
  child_claim_id TEXT NOT NULL REFERENCES claims(claim_id),
  kind TEXT NOT NULL CHECK (kind IN ('hold','hold_settle','hold_release')),
  amount INTEGER NOT NULL CHECK (amount >= 0),
  settlement_key TEXT UNIQUE,
  seq INTEGER NOT NULL,
  UNIQUE (reservation_id, kind),
  CHECK (reservation_id = 'hold:' || child_claim_id),
  CHECK ((kind = 'hold_settle') = (settlement_key IS NOT NULL)),
  CHECK (kind <> 'hold_settle' OR settlement_key = 'hold-settle:' || child_claim_id),
  CHECK (kind <> 'hold' OR amount > 0)
);
CREATE INDEX budget_holds_budget ON budget_holds(budget_id, seq);
-- hold 只能記在子 claim 之父的 claim-scope budget；hold_settle／hold_release 依序接在前一筆之後
CREATE TRIGGER budget_holds_transition BEFORE INSERT ON budget_holds
  WHEN (NEW.kind = 'hold' AND (
          EXISTS (SELECT 1 FROM budget_holds h WHERE h.reservation_id = NEW.reservation_id)
          OR NOT EXISTS (SELECT 1 FROM budgets b JOIN claims c ON c.parent_claim_id = b.claim_id
             WHERE b.budget_id = NEW.budget_id AND b.scope = 'claim' AND c.claim_id = NEW.child_claim_id)))
    OR (NEW.kind = 'hold_settle' AND NOT EXISTS (SELECT 1 FROM budget_holds h WHERE h.reservation_id = NEW.reservation_id
          AND h.kind = 'hold' AND h.budget_id = NEW.budget_id AND NEW.amount <= h.amount))
    OR (NEW.kind = 'hold_release' AND NOT EXISTS (SELECT 1 FROM budget_holds h JOIN budget_holds s
          ON s.reservation_id = h.reservation_id AND s.kind = 'hold_settle'
          WHERE h.reservation_id = NEW.reservation_id AND h.kind = 'hold' AND h.budget_id = NEW.budget_id
            AND NEW.amount = h.amount - s.amount))
  BEGIN SELECT RAISE(ABORT, 'M5: hold 類 reservation 轉移不合法（hold→hold_settle→hold_release，金額與 budget 必須相符）'); END;
-- I-CH4（m5-owner-23）：hold_settle 只能在子 claim 已結案、子 claim 各 budget 上每個 reservation 都已 release 之後，金額＝子 budget 的 settle 合計
CREATE TRIGGER budget_holds_settle_subtree_final BEFORE INSERT ON budget_holds
  WHEN NEW.kind = 'hold_settle' AND (
       NOT EXISTS (SELECT 1 FROM claims c WHERE c.claim_id = NEW.child_claim_id AND c.closure_kind IS NOT NULL)
    OR EXISTS (SELECT 1 FROM budget_ledger l JOIN budgets b ON b.budget_id = l.budget_id
         WHERE b.claim_id = NEW.child_claim_id
           AND NOT EXISTS (SELECT 1 FROM budget_ledger r WHERE r.reservation_id = l.reservation_id AND r.kind = 'release'))
    OR NEW.amount <> (SELECT coalesce(sum(l.amount), 0) FROM budget_ledger l JOIN budgets b ON b.budget_id = l.budget_id
         WHERE b.claim_id = NEW.child_claim_id AND l.kind = 'settle'))
  BEGIN SELECT RAISE(ABORT, 'M5: 子樹未全部結算或金額不符，不得結算 hold'); END;
CREATE TRIGGER budget_holds_immutable BEFORE UPDATE ON budget_holds
  BEGIN SELECT RAISE(ABORT, 'M5: hold 紀錄不可改寫'); END;
CREATE TRIGGER budget_holds_no_delete BEFORE DELETE ON budget_holds
  BEGIN SELECT RAISE(ABORT, 'M5: hold 紀錄 append-only'); END;
-- r5（m5-owner-23）：hold 結算後，子 claim 的 budget 封存（不得再有任何 ledger 列）；掛在既有 budget_ledger 上的 INSERT 守衛，
-- 只對有 hold_settle 的子 claim budget 生效——M1～M4 沒有 budget_holds 列，既有寫入行為不變（F-MIG10 全套既有測試守護）
CREATE TRIGGER budget_ledger_child_hold_sealed BEFORE INSERT ON budget_ledger
  WHEN EXISTS (SELECT 1 FROM budgets b JOIN budget_holds h ON h.child_claim_id = b.claim_id AND h.kind = 'hold_settle'
     WHERE b.budget_id = NEW.budget_id)
  BEGIN SELECT RAISE(ABORT, 'M5: 子 claim 的 hold 已結算，其 budget 已封存'); END;
CREATE TABLE child_claim_spawns (
  child_claim_id TEXT PRIMARY KEY REFERENCES claims(claim_id),
  parent_claim_id TEXT NOT NULL REFERENCES claims(claim_id),
  child_name TEXT NOT NULL CHECK (length(child_name) BETWEEN 1 AND 64 AND child_name NOT GLOB '*[^A-Za-z0-9._-]*'),
  source TEXT NOT NULL CHECK (source IN ('parent_allowance','main_agent_decision')),
  decision_id TEXT NOT NULL REFERENCES decisions(decision_id),
  child_authorization_digest TEXT NOT NULL CHECK (length(child_authorization_digest) = 64),
  parent_authorization_version INTEGER NOT NULL CHECK (parent_authorization_version >= 1),
  budget_units INTEGER NOT NULL CHECK (budget_units > 0),
  parent_reservation_id TEXT NOT NULL UNIQUE,
  intent_digest TEXT NOT NULL CHECK (length(intent_digest) = 64),
  recorded_unix INTEGER NOT NULL,
  recorded_seq INTEGER NOT NULL,
  UNIQUE (parent_claim_id, child_name),
  CHECK (child_claim_id = parent_claim_id || '+' || child_name),
  CHECK (parent_reservation_id = 'hold:' || child_claim_id)
);
-- I-CH1／I-CH3／I-CH4：同一交易內必須已寫好子 claim 列（parent、name 相符）、父未結案且本身不是子 claim（深度 1）、
-- 父 claim 的 child_claim_authorized decision、父 claim-scope budget 上金額相符的 hold（r5：budget_holds，取代 r4 的 budget_ledger reserve）
CREATE TRIGGER child_claim_spawns_consistent BEFORE INSERT ON child_claim_spawns
  WHEN NOT EXISTS (SELECT 1 FROM claims c JOIN claims p ON p.claim_id = c.parent_claim_id
       WHERE c.claim_id = NEW.child_claim_id AND c.parent_claim_id = NEW.parent_claim_id AND c.child_name = NEW.child_name
         AND c.root_claim_id = p.root_claim_id AND p.closure_kind IS NULL AND p.parent_claim_id IS NULL)
    OR NOT EXISTS (SELECT 1 FROM decisions d WHERE d.decision_id = NEW.decision_id
         AND d.claim_id = NEW.parent_claim_id AND d.kind = 'child_claim_authorized')
    OR NOT EXISTS (SELECT 1 FROM budget_holds h JOIN budgets b ON b.budget_id = h.budget_id
         WHERE h.reservation_id = NEW.parent_reservation_id AND h.kind = 'hold' AND h.amount = NEW.budget_units
           AND b.scope = 'claim' AND b.claim_id = NEW.parent_claim_id)
  BEGIN SELECT RAISE(ABORT, 'M5: 子 claim spawn 列與子 claim、父 claim、授權 decision 或父 hold 不一致'); END;
CREATE TRIGGER child_claim_spawns_immutable BEFORE UPDATE ON child_claim_spawns
  BEGIN SELECT RAISE(ABORT, 'M5: 子 claim spawn 紀錄不可改寫'); END;
CREATE TRIGGER child_claim_spawns_no_delete BEFORE DELETE ON child_claim_spawns
  BEGIN SELECT RAISE(ABORT, 'M5: 子 claim spawn 紀錄 append-only'); END;
-- I-CH1：有 parent 的 claim 只能在 spawn 列存在後寫 claim_clock（＝經 store 提交路徑的子 claim 只能由 Core 的 spawn 交易完成）。
-- r5（finding 8）：直接 INSERT claims 而不寫 claim_clock 不受本觸發器約束；由 claims 的變更稽核（UnattestedMutation）與 next_step 的 SpawnRecordMissing 補位
CREATE TRIGGER claim_clock_child_requires_spawn BEFORE INSERT ON claim_clock
  WHEN EXISTS (SELECT 1 FROM claims c WHERE c.claim_id = NEW.claim_id AND c.parent_claim_id IS NOT NULL)
    AND NOT EXISTS (SELECT 1 FROM child_claim_spawns s WHERE s.child_claim_id = NEW.claim_id)
  BEGIN SELECT RAISE(ABORT, 'M5: 子 claim 只能經 Core 的 spawn 交易建立'); END;

-- 8. first-review quality（S7、L1501）；evidence.producer_kind 已核對（0002_m2.sql:104）
CREATE TABLE review_quality (
  evidence_id TEXT PRIMARY KEY REFERENCES evidence(evidence_id),
  claim_id TEXT NOT NULL REFERENCES claims(claim_id),
  stage_id TEXT NOT NULL,
  reviewer_harness TEXT NOT NULL,
  reviewer_model TEXT NOT NULL,
  builder_harness TEXT,
  builder_model TEXT,
  capture TEXT NOT NULL CHECK (capture IN ('reported','missing')),
  scores_json TEXT,
  missing_reason TEXT CHECK (missing_reason IS NULL OR missing_reason IN ('absent','malformed','out_of_range','incomplete')),
  prompt_revision TEXT NOT NULL,
  recorded_seq INTEGER NOT NULL,
  CHECK ((capture = 'reported') = (scores_json IS NOT NULL)),
  CHECK ((capture = 'missing') = (missing_reason IS NOT NULL)),
  CHECK ((builder_harness IS NULL) = (builder_model IS NULL))
);
CREATE INDEX review_quality_claim_stage ON review_quality(claim_id, stage_id);
CREATE TRIGGER review_quality_reviewer_evidence_only BEFORE INSERT ON review_quality
  WHEN NOT EXISTS (SELECT 1 FROM evidence e WHERE e.evidence_id = NEW.evidence_id
    AND e.producer_kind = 'reviewer' AND e.claim_id = NEW.claim_id)
  BEGIN SELECT RAISE(ABORT, 'M5: quality 只能綁同 claim 的 reviewer evidence'); END;
CREATE TRIGGER review_quality_immutable BEFORE UPDATE ON review_quality
  BEGIN SELECT RAISE(ABORT, 'M5: quality 紀錄不可改寫'); END;
CREATE TRIGGER review_quality_no_delete BEFORE DELETE ON review_quality
  BEGIN SELECT RAISE(ABORT, 'M5: quality 紀錄 append-only'); END;

-- ISO-1：隔離事故、owner 裁決與清理證據分離；裁決本身不代表已完成清理。
CREATE TABLE isolation_incidents (
  incident_id TEXT PRIMARY KEY NOT NULL,
  job_id TEXT NOT NULL,
  attempt INTEGER NOT NULL,
  claim_id TEXT NOT NULL REFERENCES claims(claim_id),
  phase TEXT NOT NULL CHECK (phase IN ('before_agent','agent_exited','before_harvest','launch_prepare')),
  kind TEXT NOT NULL CHECK (kind IN ('leak','residue','missing','diverged','probe_error','probe_rejected','lease_unsafe','credential_failed')),
  reason TEXT NOT NULL CHECK (length(reason) > 0),
  detected_unix INTEGER NOT NULL,
  detected_seq INTEGER NOT NULL,
  UNIQUE (job_id, attempt, phase),
  FOREIGN KEY (job_id, attempt) REFERENCES jobs(job_id, attempt)
);
CREATE TABLE isolation_incident_resolutions (
  incident_id TEXT PRIMARY KEY NOT NULL REFERENCES isolation_incidents(incident_id),
  resolution TEXT NOT NULL CHECK (resolution IN ('retry','withdraw')),
  note TEXT NOT NULL CHECK (length(note) > 0),
  resolved_unix INTEGER NOT NULL,
  resolved_seq INTEGER NOT NULL
);
CREATE TABLE isolation_incident_cleanups (
  incident_id TEXT PRIMARY KEY NOT NULL REFERENCES isolation_incidents(incident_id),
  cleaned_unix INTEGER NOT NULL,
  cleaned_seq INTEGER NOT NULL,
  detail TEXT NOT NULL
);
CREATE TRIGGER isolation_incidents_immutable BEFORE UPDATE ON isolation_incidents
  BEGIN SELECT RAISE(ABORT, 'M5: 隔離事故紀錄 append-only'); END;
CREATE TRIGGER isolation_incidents_no_delete BEFORE DELETE ON isolation_incidents
  BEGIN SELECT RAISE(ABORT, 'M5: 隔離事故紀錄 append-only'); END;
CREATE TRIGGER isolation_incident_resolutions_immutable BEFORE UPDATE ON isolation_incident_resolutions
  BEGIN SELECT RAISE(ABORT, 'M5: 隔離事故紀錄 append-only'); END;
CREATE TRIGGER isolation_incident_resolutions_no_delete BEFORE DELETE ON isolation_incident_resolutions
  BEGIN SELECT RAISE(ABORT, 'M5: 隔離事故紀錄 append-only'); END;
CREATE TRIGGER isolation_incident_cleanups_immutable BEFORE UPDATE ON isolation_incident_cleanups
  BEGIN SELECT RAISE(ABORT, 'M5: 隔離事故紀錄 append-only'); END;
CREATE TRIGGER isolation_incident_cleanups_no_delete BEFORE DELETE ON isolation_incident_cleanups
  BEGIN SELECT RAISE(ABORT, 'M5: 隔離事故紀錄 append-only'); END;

-- 9. witness 基線（r3：必須在第 10 節稽核觸發器之前執行，否則基線 INSERT 本身會在 state_witness 留下未成對的 observed 列）。
-- WP2 依 immutability.rs:8 IMMUTABLE_TRIGGERS 涵蓋的表＋本 migration 的 append-only 新表（不含 mutation_audit：其列由觸發器寫入，改以成對規則與觸發器集合比對守護）機械產生；
-- rowid_gap 只對有無條件 BEFORE DELETE 守衛且非 INTEGER PRIMARY KEY 的表計算，其餘寫 NULL。
-- INSERT INTO state_witness(table_name, expected_rows, rowid_gap) SELECT '<表名>', count(*), coalesce(max(rowid), 0) - count(*) FROM <表名>;（逐表一行；不檢查者 rowid_gap 寫 NULL）
INSERT INTO state_witness(table_name, expected_rows, rowid_gap) SELECT 'answer_requests', count(*), coalesce(max(rowid), 0) - count(*) FROM answer_requests;
INSERT INTO state_witness(table_name, expected_rows, rowid_gap) SELECT 'approval_waits', count(*), coalesce(max(rowid), 0) - count(*) FROM approval_waits;
INSERT INTO state_witness(table_name, expected_rows, rowid_gap) SELECT 'authorization', count(*), coalesce(max(rowid), 0) - count(*) FROM authorization;
INSERT INTO state_witness(table_name, expected_rows, rowid_gap) SELECT 'budget_holds', count(*), coalesce(max(rowid), 0) - count(*) FROM budget_holds;
INSERT INTO state_witness(table_name, expected_rows, rowid_gap) SELECT 'budget_ledger', count(*), coalesce(max(rowid), 0) - count(*) FROM budget_ledger;
INSERT INTO state_witness(table_name, expected_rows, rowid_gap) SELECT 'budgets', count(*), coalesce(max(rowid), 0) - count(*) FROM budgets;
INSERT INTO state_witness(table_name, expected_rows, rowid_gap) SELECT 'candidate_edges', count(*), coalesce(max(rowid), 0) - count(*) FROM candidate_edges;
INSERT INTO state_witness(table_name, expected_rows, rowid_gap) SELECT 'candidate_refs', count(*), coalesce(max(rowid), 0) - count(*) FROM candidate_refs;
INSERT INTO state_witness(table_name, expected_rows, rowid_gap) SELECT 'candidates', count(*), coalesce(max(rowid), 0) - count(*) FROM candidates;
INSERT INTO state_witness(table_name, expected_rows, rowid_gap) SELECT 'capability_tier_sets', count(*), coalesce(max(rowid), 0) - count(*) FROM capability_tier_sets;
INSERT INTO state_witness(table_name, expected_rows, rowid_gap) SELECT 'child_claim_spawns', count(*), coalesce(max(rowid), 0) - count(*) FROM child_claim_spawns;
INSERT INTO state_witness(table_name, expected_rows, rowid_gap) SELECT 'claim_clock', count(*), coalesce(max(rowid), 0) - count(*) FROM claim_clock;
INSERT INTO state_witness(table_name, expected_rows, rowid_gap) SELECT 'claim_lanes', count(*), coalesce(max(rowid), 0) - count(*) FROM claim_lanes;
INSERT INTO state_witness(table_name, expected_rows, rowid_gap) SELECT 'claim_spec_inputs', count(*), coalesce(max(rowid), 0) - count(*) FROM claim_spec_inputs;
INSERT INTO state_witness(table_name, expected_rows, rowid_gap) SELECT 'claims', count(*), coalesce(max(rowid), 0) - count(*) FROM claims;
INSERT INTO state_witness(table_name, expected_rows, rowid_gap) SELECT 'cohort_issue_events', count(*), coalesce(max(rowid), 0) - count(*) FROM cohort_issue_events;
INSERT INTO state_witness(table_name, expected_rows, rowid_gap) SELECT 'credential_grants', count(*), NULL FROM credential_grants;
INSERT INTO state_witness(table_name, expected_rows, rowid_gap) SELECT 'decision_clock', count(*), coalesce(max(rowid), 0) - count(*) FROM decision_clock;
INSERT INTO state_witness(table_name, expected_rows, rowid_gap) SELECT 'decisions', count(*), coalesce(max(rowid), 0) - count(*) FROM decisions;
INSERT INTO state_witness(table_name, expected_rows, rowid_gap) SELECT 'dispatch_gates', count(*), NULL FROM dispatch_gates;
INSERT INTO state_witness(table_name, expected_rows, rowid_gap) SELECT 'egress_resolutions', count(*), coalesce(max(rowid), 0) - count(*) FROM egress_resolutions;
INSERT INTO state_witness(table_name, expected_rows, rowid_gap) SELECT 'egress_samples', count(*), NULL FROM egress_samples;
INSERT INTO state_witness(table_name, expected_rows, rowid_gap) SELECT 'egress_verdicts', count(*), NULL FROM egress_verdicts;
INSERT INTO state_witness(table_name, expected_rows, rowid_gap) SELECT 'envelope_observations', count(*), coalesce(max(rowid), 0) - count(*) FROM envelope_observations;
INSERT INTO state_witness(table_name, expected_rows, rowid_gap) SELECT 'evidence', count(*), coalesce(max(rowid), 0) - count(*) FROM evidence;
INSERT INTO state_witness(table_name, expected_rows, rowid_gap) SELECT 'follow_up_issue_checks', count(*), coalesce(max(rowid), 0) - count(*) FROM follow_up_issue_checks;
INSERT INTO state_witness(table_name, expected_rows, rowid_gap) SELECT 'forge_api_windows', count(*), NULL FROM forge_api_windows;
INSERT INTO state_witness(table_name, expected_rows, rowid_gap) SELECT 'forge_refresh_requests', count(*), NULL FROM forge_refresh_requests;
INSERT INTO state_witness(table_name, expected_rows, rowid_gap) SELECT 'gates', count(*), coalesce(max(rowid), 0) - count(*) FROM gates;
INSERT INTO state_witness(table_name, expected_rows, rowid_gap) SELECT 'git_operations', count(*), coalesce(max(rowid), 0) - count(*) FROM git_operations;
INSERT INTO state_witness(table_name, expected_rows, rowid_gap) SELECT 'image_adoptions', count(*), NULL FROM image_adoptions;
INSERT INTO state_witness(table_name, expected_rows, rowid_gap) SELECT 'image_builtin_releases', count(*), coalesce(max(rowid), 0) - count(*) FROM image_builtin_releases;
INSERT INTO state_witness(table_name, expected_rows, rowid_gap) SELECT 'intervention_follow_ups', count(*), coalesce(max(rowid), 0) - count(*) FROM intervention_follow_ups;
INSERT INTO state_witness(table_name, expected_rows, rowid_gap) SELECT 'intervention_retractions', count(*), coalesce(max(rowid), 0) - count(*) FROM intervention_retractions;
INSERT INTO state_witness(table_name, expected_rows, rowid_gap) SELECT 'interventions', count(*), coalesce(max(rowid), 0) - count(*) FROM interventions;
INSERT INTO state_witness(table_name, expected_rows, rowid_gap) SELECT 'isolated_snapshots', count(*), coalesce(max(rowid), 0) - count(*) FROM isolated_snapshots;
INSERT INTO state_witness(table_name, expected_rows, rowid_gap) SELECT 'isolation_probes', count(*), coalesce(max(rowid), 0) - count(*) FROM isolation_probes;
INSERT INTO state_witness(table_name, expected_rows, rowid_gap) SELECT 'job_api_reservations', count(*), coalesce(max(rowid), 0) - count(*) FROM job_api_reservations;
INSERT INTO state_witness(table_name, expected_rows, rowid_gap) SELECT 'job_cancel_requests', count(*), coalesce(max(rowid), 0) - count(*) FROM job_cancel_requests;
INSERT INTO state_witness(table_name, expected_rows, rowid_gap) SELECT 'job_result_clock', count(*), coalesce(max(rowid), 0) - count(*) FROM job_result_clock;
INSERT INTO state_witness(table_name, expected_rows, rowid_gap) SELECT 'job_results', count(*), coalesce(max(rowid), 0) - count(*) FROM job_results;
INSERT INTO state_witness(table_name, expected_rows, rowid_gap) SELECT 'job_selection_traces', count(*), coalesce(max(rowid), 0) - count(*) FROM job_selection_traces;
INSERT INTO state_witness(table_name, expected_rows, rowid_gap) SELECT 'job_usage', count(*), coalesce(max(rowid), 0) - count(*) FROM job_usage;
INSERT INTO state_witness(table_name, expected_rows, rowid_gap) SELECT 'jobs', count(*), coalesce(max(rowid), 0) - count(*) FROM jobs;
INSERT INTO state_witness(table_name, expected_rows, rowid_gap) SELECT 'harvest_digest_events', count(*), coalesce(max(rowid), 0) - count(*) FROM harvest_digest_events;
INSERT INTO state_witness(table_name, expected_rows, rowid_gap) SELECT 'judgements', count(*), coalesce(max(rowid), 0) - count(*) FROM judgements;
INSERT INTO state_witness(table_name, expected_rows, rowid_gap) SELECT 'judgment_provider_calls', count(*), coalesce(max(rowid), 0) - count(*) FROM judgment_provider_calls;
INSERT INTO state_witness(table_name, expected_rows, rowid_gap) SELECT 'judgment_proxy_events', count(*), coalesce(max(rowid), 0) - count(*) FROM judgment_proxy_events;
INSERT INTO state_witness(table_name, expected_rows, rowid_gap) SELECT 'judgment_shadow_inputs', count(*), coalesce(max(rowid), 0) - count(*) FROM judgment_shadow_inputs;
INSERT INTO state_witness(table_name, expected_rows, rowid_gap) SELECT 'judgment_shadow_results', count(*), coalesce(max(rowid), 0) - count(*) FROM judgment_shadow_results;
INSERT INTO state_witness(table_name, expected_rows, rowid_gap) SELECT 'measurement_freezes', count(*), coalesce(max(rowid), 0) - count(*) FROM measurement_freezes;
INSERT INTO state_witness(table_name, expected_rows, rowid_gap) SELECT 'measurement_lanes', count(*), coalesce(max(rowid), 0) - count(*) FROM measurement_lanes;
INSERT INTO state_witness(table_name, expected_rows, rowid_gap) SELECT 'merge_intents', count(*), coalesce(max(rowid), 0) - count(*) FROM merge_intents;
INSERT INTO state_witness(table_name, expected_rows, rowid_gap) SELECT 'mutation_audit_retractions', count(*), coalesce(max(rowid), 0) - count(*) FROM mutation_audit_retractions;
INSERT INTO state_witness(table_name, expected_rows, rowid_gap) SELECT 'mutation_audit_rollups', count(*), NULL FROM mutation_audit_rollups;
INSERT INTO state_witness(table_name, expected_rows, rowid_gap) SELECT 'ops_chain_receipts', count(*), coalesce(max(rowid), 0) - count(*) FROM ops_chain_receipts;
INSERT INTO state_witness(table_name, expected_rows, rowid_gap) SELECT 'plans', count(*), coalesce(max(rowid), 0) - count(*) FROM plans;
INSERT INTO state_witness(table_name, expected_rows, rowid_gap) SELECT 'preparations', count(*), coalesce(max(rowid), 0) - count(*) FROM preparations;
INSERT INTO state_witness(table_name, expected_rows, rowid_gap) SELECT 'process_tree_exits', count(*), coalesce(max(rowid), 0) - count(*) FROM process_tree_exits;
INSERT INTO state_witness(table_name, expected_rows, rowid_gap) SELECT 'provider_throttle_events', count(*), coalesce(max(rowid), 0) - count(*) FROM provider_throttle_events;
INSERT INTO state_witness(table_name, expected_rows, rowid_gap) SELECT 'release_promotions', count(*), NULL FROM release_promotions;
INSERT INTO state_witness(table_name, expected_rows, rowid_gap) SELECT 'release_records', count(*), coalesce(max(rowid), 0) - count(*) FROM release_records;
INSERT INTO state_witness(table_name, expected_rows, rowid_gap) SELECT 'release_requests', count(*), NULL FROM release_requests;
INSERT INTO state_witness(table_name, expected_rows, rowid_gap) SELECT 'review_quality', count(*), coalesce(max(rowid), 0) - count(*) FROM review_quality;
INSERT INTO state_witness(table_name, expected_rows, rowid_gap) SELECT 'runtime_instances', count(*), coalesce(max(rowid), 0) - count(*) FROM runtime_instances;
INSERT INTO state_witness(table_name, expected_rows, rowid_gap) SELECT 'ship_candidates', count(*), coalesce(max(rowid), 0) - count(*) FROM ship_candidates;
INSERT INTO state_witness(table_name, expected_rows, rowid_gap) SELECT 'ship_refs', count(*), NULL FROM ship_refs;
INSERT INTO state_witness(table_name, expected_rows, rowid_gap) SELECT 'snapshots', count(*), coalesce(max(rowid), 0) - count(*) FROM snapshots;
INSERT INTO state_witness(table_name, expected_rows, rowid_gap) SELECT 'specs', count(*), coalesce(max(rowid), 0) - count(*) FROM specs;
INSERT INTO state_witness(table_name, expected_rows, rowid_gap) SELECT 'subscription_reservations', count(*), NULL FROM subscription_reservations;
INSERT INTO state_witness(table_name, expected_rows, rowid_gap) SELECT 'suspension_spans', count(*), coalesce(max(rowid), 0) - count(*) FROM suspension_spans;
INSERT INTO state_witness(table_name, expected_rows, rowid_gap) SELECT 'uid_leases', count(*), NULL FROM uid_leases;
INSERT INTO state_witness(table_name, expected_rows, rowid_gap) SELECT 'volume_identity', count(*), NULL FROM volume_identity;
INSERT INTO state_witness(table_name, expected_rows, rowid_gap) SELECT 'workflows', count(*), coalesce(max(rowid), 0) - count(*) FROM workflows;
INSERT INTO state_witness(table_name, expected_rows, rowid_gap) SELECT 'worktree_digests', count(*), coalesce(max(rowid), 0) - count(*) FROM worktree_digests;
INSERT INTO state_witness(table_name, expected_rows, rowid_gap) SELECT 'worktree_events', count(*), coalesce(max(rowid), 0) - count(*) FROM worktree_events;
INSERT INTO state_witness(table_name, expected_rows, rowid_gap) SELECT 'worktrees', count(*), coalesce(max(rowid), 0) - count(*) FROM worktrees;

INSERT INTO state_witness(table_name, expected_rows, rowid_gap) SELECT 'isolation_incidents', count(*), coalesce(max(rowid), 0) - count(*) FROM isolation_incidents;
INSERT INTO state_witness(table_name, expected_rows, rowid_gap) SELECT 'isolation_incident_resolutions', count(*), coalesce(max(rowid), 0) - count(*) FROM isolation_incident_resolutions;
INSERT INTO state_witness(table_name, expected_rows, rowid_gap) SELECT 'isolation_incident_cleanups', count(*), coalesce(max(rowid), 0) - count(*) FROM isolation_incident_cleanups;

-- 10. 可變表變更稽核觸發器（§4b；93 個＝31 張表 × INSERT／UPDATE／DELETE：既有可變表 24＋本 migration 的可變表 4＋隔離事故表 3）。
-- 不涵蓋：sequence、derived_views、forge_etags、notifications、refresh_freshness、scan_freshness、schema_compat（序號、快取與投遞簿記，可重算；理由見 §6.6）。
-- 既有全表 BEFORE UPDATE 觸發器的表（23 張）本來就拒絕 UPDATE；其 INSERT 路徑由 witness 筆數與 rowid_gap 守。
-- 觸發器只 INSERT mutation_audit、不讀寫被稽核表、不 RAISE；被既有 BEFORE 觸發器 ABORT 的語句整句回滾，不留稽核列（r3 實測）。
-- r3（finding 1）：INSERT／DELETE 觸發器讓直連的 INSERT OR REPLACE（recursive_triggers=OFF 時隱含刪除不觸發 DELETE 觸發器，只剩 INSERT）
-- 與 DELETE＋INSERT 都留下未成對的 observed；store 合法的 DELETE＋INSERT（merge_queue.rs:82～:87）在 store 連線上成對，不誤報。
CREATE TRIGGER answer_requests_mutation_audit_insert AFTER INSERT ON answer_requests
  BEGIN INSERT INTO mutation_audit(table_name, row_id, op, kind, facts_seq_hint) VALUES ('answer_requests', NEW.rowid, 'insert', 'observed', (SELECT s.next FROM sequence s WHERE s.name = 'facts')); END;
CREATE TRIGGER answer_requests_mutation_audit_update AFTER UPDATE ON answer_requests
  BEGIN INSERT INTO mutation_audit(table_name, row_id, op, kind, facts_seq_hint) VALUES ('answer_requests', NEW.rowid, 'update', 'observed', (SELECT s.next FROM sequence s WHERE s.name = 'facts')); END;
CREATE TRIGGER answer_requests_mutation_audit_delete AFTER DELETE ON answer_requests
  BEGIN INSERT INTO mutation_audit(table_name, row_id, op, kind, facts_seq_hint) VALUES ('answer_requests', OLD.rowid, 'delete', 'observed', (SELECT s.next FROM sequence s WHERE s.name = 'facts')); END;
CREATE TRIGGER budgets_mutation_audit_insert AFTER INSERT ON budgets
  BEGIN INSERT INTO mutation_audit(table_name, row_id, op, kind, facts_seq_hint) VALUES ('budgets', NEW.rowid, 'insert', 'observed', (SELECT s.next FROM sequence s WHERE s.name = 'facts')); END;
CREATE TRIGGER budgets_mutation_audit_update AFTER UPDATE ON budgets
  BEGIN INSERT INTO mutation_audit(table_name, row_id, op, kind, facts_seq_hint) VALUES ('budgets', NEW.rowid, 'update', 'observed', (SELECT s.next FROM sequence s WHERE s.name = 'facts')); END;
CREATE TRIGGER budgets_mutation_audit_delete AFTER DELETE ON budgets
  BEGIN INSERT INTO mutation_audit(table_name, row_id, op, kind, facts_seq_hint) VALUES ('budgets', OLD.rowid, 'delete', 'observed', (SELECT s.next FROM sequence s WHERE s.name = 'facts')); END;
CREATE TRIGGER candidate_edges_mutation_audit_insert AFTER INSERT ON candidate_edges
  BEGIN INSERT INTO mutation_audit(table_name, row_id, op, kind, facts_seq_hint) VALUES ('candidate_edges', NEW.rowid, 'insert', 'observed', (SELECT s.next FROM sequence s WHERE s.name = 'facts')); END;
CREATE TRIGGER candidate_edges_mutation_audit_update AFTER UPDATE ON candidate_edges
  BEGIN INSERT INTO mutation_audit(table_name, row_id, op, kind, facts_seq_hint) VALUES ('candidate_edges', NEW.rowid, 'update', 'observed', (SELECT s.next FROM sequence s WHERE s.name = 'facts')); END;
CREATE TRIGGER candidate_edges_mutation_audit_delete AFTER DELETE ON candidate_edges
  BEGIN INSERT INTO mutation_audit(table_name, row_id, op, kind, facts_seq_hint) VALUES ('candidate_edges', OLD.rowid, 'delete', 'observed', (SELECT s.next FROM sequence s WHERE s.name = 'facts')); END;
CREATE TRIGGER candidate_refs_mutation_audit_insert AFTER INSERT ON candidate_refs
  BEGIN INSERT INTO mutation_audit(table_name, row_id, op, kind, facts_seq_hint) VALUES ('candidate_refs', NEW.rowid, 'insert', 'observed', (SELECT s.next FROM sequence s WHERE s.name = 'facts')); END;
CREATE TRIGGER candidate_refs_mutation_audit_update AFTER UPDATE ON candidate_refs
  BEGIN INSERT INTO mutation_audit(table_name, row_id, op, kind, facts_seq_hint) VALUES ('candidate_refs', NEW.rowid, 'update', 'observed', (SELECT s.next FROM sequence s WHERE s.name = 'facts')); END;
CREATE TRIGGER candidate_refs_mutation_audit_delete AFTER DELETE ON candidate_refs
  BEGIN INSERT INTO mutation_audit(table_name, row_id, op, kind, facts_seq_hint) VALUES ('candidate_refs', OLD.rowid, 'delete', 'observed', (SELECT s.next FROM sequence s WHERE s.name = 'facts')); END;
CREATE TRIGGER candidates_mutation_audit_insert AFTER INSERT ON candidates
  BEGIN INSERT INTO mutation_audit(table_name, row_id, op, kind, facts_seq_hint) VALUES ('candidates', NEW.rowid, 'insert', 'observed', (SELECT s.next FROM sequence s WHERE s.name = 'facts')); END;
CREATE TRIGGER candidates_mutation_audit_update AFTER UPDATE ON candidates
  BEGIN INSERT INTO mutation_audit(table_name, row_id, op, kind, facts_seq_hint) VALUES ('candidates', NEW.rowid, 'update', 'observed', (SELECT s.next FROM sequence s WHERE s.name = 'facts')); END;
CREATE TRIGGER candidates_mutation_audit_delete AFTER DELETE ON candidates
  BEGIN INSERT INTO mutation_audit(table_name, row_id, op, kind, facts_seq_hint) VALUES ('candidates', OLD.rowid, 'delete', 'observed', (SELECT s.next FROM sequence s WHERE s.name = 'facts')); END;
CREATE TRIGGER claims_mutation_audit_insert AFTER INSERT ON claims
  BEGIN INSERT INTO mutation_audit(table_name, row_id, op, kind, facts_seq_hint) VALUES ('claims', NEW.rowid, 'insert', 'observed', (SELECT s.next FROM sequence s WHERE s.name = 'facts')); END;
CREATE TRIGGER claims_mutation_audit_update AFTER UPDATE ON claims
  BEGIN INSERT INTO mutation_audit(table_name, row_id, op, kind, facts_seq_hint) VALUES ('claims', NEW.rowid, 'update', 'observed', (SELECT s.next FROM sequence s WHERE s.name = 'facts')); END;
CREATE TRIGGER claims_mutation_audit_delete AFTER DELETE ON claims
  BEGIN INSERT INTO mutation_audit(table_name, row_id, op, kind, facts_seq_hint) VALUES ('claims', OLD.rowid, 'delete', 'observed', (SELECT s.next FROM sequence s WHERE s.name = 'facts')); END;
CREATE TRIGGER credential_grants_mutation_audit_insert AFTER INSERT ON credential_grants
  BEGIN INSERT INTO mutation_audit(table_name, row_id, op, kind, facts_seq_hint) VALUES ('credential_grants', NEW.rowid, 'insert', 'observed', (SELECT s.next FROM sequence s WHERE s.name = 'facts')); END;
CREATE TRIGGER credential_grants_mutation_audit_update AFTER UPDATE ON credential_grants
  BEGIN INSERT INTO mutation_audit(table_name, row_id, op, kind, facts_seq_hint) VALUES ('credential_grants', NEW.rowid, 'update', 'observed', (SELECT s.next FROM sequence s WHERE s.name = 'facts')); END;
CREATE TRIGGER credential_grants_mutation_audit_delete AFTER DELETE ON credential_grants
  BEGIN INSERT INTO mutation_audit(table_name, row_id, op, kind, facts_seq_hint) VALUES ('credential_grants', OLD.rowid, 'delete', 'observed', (SELECT s.next FROM sequence s WHERE s.name = 'facts')); END;
CREATE TRIGGER dispatch_gates_mutation_audit_insert AFTER INSERT ON dispatch_gates
  BEGIN INSERT INTO mutation_audit(table_name, row_id, op, kind, facts_seq_hint) VALUES ('dispatch_gates', NEW.rowid, 'insert', 'observed', (SELECT s.next FROM sequence s WHERE s.name = 'facts')); END;
CREATE TRIGGER dispatch_gates_mutation_audit_update AFTER UPDATE ON dispatch_gates
  BEGIN INSERT INTO mutation_audit(table_name, row_id, op, kind, facts_seq_hint) VALUES ('dispatch_gates', NEW.rowid, 'update', 'observed', (SELECT s.next FROM sequence s WHERE s.name = 'facts')); END;
CREATE TRIGGER dispatch_gates_mutation_audit_delete AFTER DELETE ON dispatch_gates
  BEGIN INSERT INTO mutation_audit(table_name, row_id, op, kind, facts_seq_hint) VALUES ('dispatch_gates', OLD.rowid, 'delete', 'observed', (SELECT s.next FROM sequence s WHERE s.name = 'facts')); END;
CREATE TRIGGER evidence_mutation_audit_insert AFTER INSERT ON evidence
  BEGIN INSERT INTO mutation_audit(table_name, row_id, op, kind, facts_seq_hint) VALUES ('evidence', NEW.rowid, 'insert', 'observed', (SELECT s.next FROM sequence s WHERE s.name = 'facts')); END;
CREATE TRIGGER evidence_mutation_audit_update AFTER UPDATE ON evidence
  BEGIN INSERT INTO mutation_audit(table_name, row_id, op, kind, facts_seq_hint) VALUES ('evidence', NEW.rowid, 'update', 'observed', (SELECT s.next FROM sequence s WHERE s.name = 'facts')); END;
CREATE TRIGGER evidence_mutation_audit_delete AFTER DELETE ON evidence
  BEGIN INSERT INTO mutation_audit(table_name, row_id, op, kind, facts_seq_hint) VALUES ('evidence', OLD.rowid, 'delete', 'observed', (SELECT s.next FROM sequence s WHERE s.name = 'facts')); END;
CREATE TRIGGER forge_api_windows_mutation_audit_insert AFTER INSERT ON forge_api_windows
  BEGIN INSERT INTO mutation_audit(table_name, row_id, op, kind, facts_seq_hint) VALUES ('forge_api_windows', NEW.rowid, 'insert', 'observed', (SELECT s.next FROM sequence s WHERE s.name = 'facts')); END;
CREATE TRIGGER forge_api_windows_mutation_audit_update AFTER UPDATE ON forge_api_windows
  BEGIN INSERT INTO mutation_audit(table_name, row_id, op, kind, facts_seq_hint) VALUES ('forge_api_windows', NEW.rowid, 'update', 'observed', (SELECT s.next FROM sequence s WHERE s.name = 'facts')); END;
CREATE TRIGGER forge_api_windows_mutation_audit_delete AFTER DELETE ON forge_api_windows
  BEGIN INSERT INTO mutation_audit(table_name, row_id, op, kind, facts_seq_hint) VALUES ('forge_api_windows', OLD.rowid, 'delete', 'observed', (SELECT s.next FROM sequence s WHERE s.name = 'facts')); END;
CREATE TRIGGER forge_refresh_requests_mutation_audit_insert AFTER INSERT ON forge_refresh_requests
  BEGIN INSERT INTO mutation_audit(table_name, row_id, op, kind, facts_seq_hint) VALUES ('forge_refresh_requests', NEW.rowid, 'insert', 'observed', (SELECT s.next FROM sequence s WHERE s.name = 'facts')); END;
CREATE TRIGGER forge_refresh_requests_mutation_audit_update AFTER UPDATE ON forge_refresh_requests
  BEGIN INSERT INTO mutation_audit(table_name, row_id, op, kind, facts_seq_hint) VALUES ('forge_refresh_requests', NEW.rowid, 'update', 'observed', (SELECT s.next FROM sequence s WHERE s.name = 'facts')); END;
CREATE TRIGGER forge_refresh_requests_mutation_audit_delete AFTER DELETE ON forge_refresh_requests
  BEGIN INSERT INTO mutation_audit(table_name, row_id, op, kind, facts_seq_hint) VALUES ('forge_refresh_requests', OLD.rowid, 'delete', 'observed', (SELECT s.next FROM sequence s WHERE s.name = 'facts')); END;
CREATE TRIGGER git_operations_mutation_audit_insert AFTER INSERT ON git_operations
  BEGIN INSERT INTO mutation_audit(table_name, row_id, op, kind, facts_seq_hint) VALUES ('git_operations', NEW.rowid, 'insert', 'observed', (SELECT s.next FROM sequence s WHERE s.name = 'facts')); END;
CREATE TRIGGER git_operations_mutation_audit_update AFTER UPDATE ON git_operations
  BEGIN INSERT INTO mutation_audit(table_name, row_id, op, kind, facts_seq_hint) VALUES ('git_operations', NEW.rowid, 'update', 'observed', (SELECT s.next FROM sequence s WHERE s.name = 'facts')); END;
CREATE TRIGGER git_operations_mutation_audit_delete AFTER DELETE ON git_operations
  BEGIN INSERT INTO mutation_audit(table_name, row_id, op, kind, facts_seq_hint) VALUES ('git_operations', OLD.rowid, 'delete', 'observed', (SELECT s.next FROM sequence s WHERE s.name = 'facts')); END;
CREATE TRIGGER jobs_mutation_audit_insert AFTER INSERT ON jobs
  BEGIN INSERT INTO mutation_audit(table_name, row_id, op, kind, facts_seq_hint) VALUES ('jobs', NEW.rowid, 'insert', 'observed', (SELECT s.next FROM sequence s WHERE s.name = 'facts')); END;
CREATE TRIGGER jobs_mutation_audit_update AFTER UPDATE ON jobs
  BEGIN INSERT INTO mutation_audit(table_name, row_id, op, kind, facts_seq_hint) VALUES ('jobs', NEW.rowid, 'update', 'observed', (SELECT s.next FROM sequence s WHERE s.name = 'facts')); END;
CREATE TRIGGER jobs_mutation_audit_delete AFTER DELETE ON jobs
  BEGIN INSERT INTO mutation_audit(table_name, row_id, op, kind, facts_seq_hint) VALUES ('jobs', OLD.rowid, 'delete', 'observed', (SELECT s.next FROM sequence s WHERE s.name = 'facts')); END;
CREATE TRIGGER launch_refusals_mutation_audit_insert AFTER INSERT ON launch_refusals
  BEGIN INSERT INTO mutation_audit(table_name, row_id, op, kind, facts_seq_hint) VALUES ('launch_refusals', NEW.rowid, 'insert', 'observed', (SELECT s.next FROM sequence s WHERE s.name = 'facts')); END;
CREATE TRIGGER launch_refusals_mutation_audit_update AFTER UPDATE ON launch_refusals
  BEGIN INSERT INTO mutation_audit(table_name, row_id, op, kind, facts_seq_hint) VALUES ('launch_refusals', NEW.rowid, 'update', 'observed', (SELECT s.next FROM sequence s WHERE s.name = 'facts')); END;
CREATE TRIGGER launch_refusals_mutation_audit_delete AFTER DELETE ON launch_refusals
  BEGIN INSERT INTO mutation_audit(table_name, row_id, op, kind, facts_seq_hint) VALUES ('launch_refusals', OLD.rowid, 'delete', 'observed', (SELECT s.next FROM sequence s WHERE s.name = 'facts')); END;
CREATE TRIGGER merge_queue_mutation_audit_insert AFTER INSERT ON merge_queue
  BEGIN INSERT INTO mutation_audit(table_name, row_id, op, kind, facts_seq_hint) VALUES ('merge_queue', NEW.rowid, 'insert', 'observed', (SELECT s.next FROM sequence s WHERE s.name = 'facts')); END;
CREATE TRIGGER merge_queue_mutation_audit_update AFTER UPDATE ON merge_queue
  BEGIN INSERT INTO mutation_audit(table_name, row_id, op, kind, facts_seq_hint) VALUES ('merge_queue', NEW.rowid, 'update', 'observed', (SELECT s.next FROM sequence s WHERE s.name = 'facts')); END;
CREATE TRIGGER merge_queue_mutation_audit_delete AFTER DELETE ON merge_queue
  BEGIN INSERT INTO mutation_audit(table_name, row_id, op, kind, facts_seq_hint) VALUES ('merge_queue', OLD.rowid, 'delete', 'observed', (SELECT s.next FROM sequence s WHERE s.name = 'facts')); END;
CREATE TRIGGER plans_mutation_audit_insert AFTER INSERT ON plans
  BEGIN INSERT INTO mutation_audit(table_name, row_id, op, kind, facts_seq_hint) VALUES ('plans', NEW.rowid, 'insert', 'observed', (SELECT s.next FROM sequence s WHERE s.name = 'facts')); END;
CREATE TRIGGER plans_mutation_audit_update AFTER UPDATE ON plans
  BEGIN INSERT INTO mutation_audit(table_name, row_id, op, kind, facts_seq_hint) VALUES ('plans', NEW.rowid, 'update', 'observed', (SELECT s.next FROM sequence s WHERE s.name = 'facts')); END;
CREATE TRIGGER plans_mutation_audit_delete AFTER DELETE ON plans
  BEGIN INSERT INTO mutation_audit(table_name, row_id, op, kind, facts_seq_hint) VALUES ('plans', OLD.rowid, 'delete', 'observed', (SELECT s.next FROM sequence s WHERE s.name = 'facts')); END;
CREATE TRIGGER preparations_mutation_audit_insert AFTER INSERT ON preparations
  BEGIN INSERT INTO mutation_audit(table_name, row_id, op, kind, facts_seq_hint) VALUES ('preparations', NEW.rowid, 'insert', 'observed', (SELECT s.next FROM sequence s WHERE s.name = 'facts')); END;
CREATE TRIGGER preparations_mutation_audit_update AFTER UPDATE ON preparations
  BEGIN INSERT INTO mutation_audit(table_name, row_id, op, kind, facts_seq_hint) VALUES ('preparations', NEW.rowid, 'update', 'observed', (SELECT s.next FROM sequence s WHERE s.name = 'facts')); END;
CREATE TRIGGER preparations_mutation_audit_delete AFTER DELETE ON preparations
  BEGIN INSERT INTO mutation_audit(table_name, row_id, op, kind, facts_seq_hint) VALUES ('preparations', OLD.rowid, 'delete', 'observed', (SELECT s.next FROM sequence s WHERE s.name = 'facts')); END;
CREATE TRIGGER release_promotions_mutation_audit_insert AFTER INSERT ON release_promotions
  BEGIN INSERT INTO mutation_audit(table_name, row_id, op, kind, facts_seq_hint) VALUES ('release_promotions', NEW.rowid, 'insert', 'observed', (SELECT s.next FROM sequence s WHERE s.name = 'facts')); END;
CREATE TRIGGER release_promotions_mutation_audit_update AFTER UPDATE ON release_promotions
  BEGIN INSERT INTO mutation_audit(table_name, row_id, op, kind, facts_seq_hint) VALUES ('release_promotions', NEW.rowid, 'update', 'observed', (SELECT s.next FROM sequence s WHERE s.name = 'facts')); END;
CREATE TRIGGER release_promotions_mutation_audit_delete AFTER DELETE ON release_promotions
  BEGIN INSERT INTO mutation_audit(table_name, row_id, op, kind, facts_seq_hint) VALUES ('release_promotions', OLD.rowid, 'delete', 'observed', (SELECT s.next FROM sequence s WHERE s.name = 'facts')); END;
CREATE TRIGGER release_requests_mutation_audit_insert AFTER INSERT ON release_requests
  BEGIN INSERT INTO mutation_audit(table_name, row_id, op, kind, facts_seq_hint) VALUES ('release_requests', NEW.rowid, 'insert', 'observed', (SELECT s.next FROM sequence s WHERE s.name = 'facts')); END;
CREATE TRIGGER release_requests_mutation_audit_update AFTER UPDATE ON release_requests
  BEGIN INSERT INTO mutation_audit(table_name, row_id, op, kind, facts_seq_hint) VALUES ('release_requests', NEW.rowid, 'update', 'observed', (SELECT s.next FROM sequence s WHERE s.name = 'facts')); END;
CREATE TRIGGER release_requests_mutation_audit_delete AFTER DELETE ON release_requests
  BEGIN INSERT INTO mutation_audit(table_name, row_id, op, kind, facts_seq_hint) VALUES ('release_requests', OLD.rowid, 'delete', 'observed', (SELECT s.next FROM sequence s WHERE s.name = 'facts')); END;
CREATE TRIGGER ship_refs_mutation_audit_insert AFTER INSERT ON ship_refs
  BEGIN INSERT INTO mutation_audit(table_name, row_id, op, kind, facts_seq_hint) VALUES ('ship_refs', NEW.rowid, 'insert', 'observed', (SELECT s.next FROM sequence s WHERE s.name = 'facts')); END;
CREATE TRIGGER ship_refs_mutation_audit_update AFTER UPDATE ON ship_refs
  BEGIN INSERT INTO mutation_audit(table_name, row_id, op, kind, facts_seq_hint) VALUES ('ship_refs', NEW.rowid, 'update', 'observed', (SELECT s.next FROM sequence s WHERE s.name = 'facts')); END;
CREATE TRIGGER ship_refs_mutation_audit_delete AFTER DELETE ON ship_refs
  BEGIN INSERT INTO mutation_audit(table_name, row_id, op, kind, facts_seq_hint) VALUES ('ship_refs', OLD.rowid, 'delete', 'observed', (SELECT s.next FROM sequence s WHERE s.name = 'facts')); END;
CREATE TRIGGER subscription_reservations_mutation_audit_insert AFTER INSERT ON subscription_reservations
  BEGIN INSERT INTO mutation_audit(table_name, row_id, op, kind, facts_seq_hint) VALUES ('subscription_reservations', NEW.rowid, 'insert', 'observed', (SELECT s.next FROM sequence s WHERE s.name = 'facts')); END;
CREATE TRIGGER subscription_reservations_mutation_audit_update AFTER UPDATE ON subscription_reservations
  BEGIN INSERT INTO mutation_audit(table_name, row_id, op, kind, facts_seq_hint) VALUES ('subscription_reservations', NEW.rowid, 'update', 'observed', (SELECT s.next FROM sequence s WHERE s.name = 'facts')); END;
CREATE TRIGGER subscription_reservations_mutation_audit_delete AFTER DELETE ON subscription_reservations
  BEGIN INSERT INTO mutation_audit(table_name, row_id, op, kind, facts_seq_hint) VALUES ('subscription_reservations', OLD.rowid, 'delete', 'observed', (SELECT s.next FROM sequence s WHERE s.name = 'facts')); END;
CREATE TRIGGER uid_leases_mutation_audit_insert AFTER INSERT ON uid_leases
  BEGIN INSERT INTO mutation_audit(table_name, row_id, op, kind, facts_seq_hint) VALUES ('uid_leases', NEW.rowid, 'insert', 'observed', (SELECT s.next FROM sequence s WHERE s.name = 'facts')); END;
CREATE TRIGGER uid_leases_mutation_audit_update AFTER UPDATE ON uid_leases
  BEGIN INSERT INTO mutation_audit(table_name, row_id, op, kind, facts_seq_hint) VALUES ('uid_leases', NEW.rowid, 'update', 'observed', (SELECT s.next FROM sequence s WHERE s.name = 'facts')); END;
CREATE TRIGGER uid_leases_mutation_audit_delete AFTER DELETE ON uid_leases
  BEGIN INSERT INTO mutation_audit(table_name, row_id, op, kind, facts_seq_hint) VALUES ('uid_leases', OLD.rowid, 'delete', 'observed', (SELECT s.next FROM sequence s WHERE s.name = 'facts')); END;
CREATE TRIGGER worktree_cleanup_failures_mutation_audit_insert AFTER INSERT ON worktree_cleanup_failures
  BEGIN INSERT INTO mutation_audit(table_name, row_id, op, kind, facts_seq_hint) VALUES ('worktree_cleanup_failures', NEW.rowid, 'insert', 'observed', (SELECT s.next FROM sequence s WHERE s.name = 'facts')); END;
CREATE TRIGGER worktree_cleanup_failures_mutation_audit_update AFTER UPDATE ON worktree_cleanup_failures
  BEGIN INSERT INTO mutation_audit(table_name, row_id, op, kind, facts_seq_hint) VALUES ('worktree_cleanup_failures', NEW.rowid, 'update', 'observed', (SELECT s.next FROM sequence s WHERE s.name = 'facts')); END;
CREATE TRIGGER worktree_cleanup_failures_mutation_audit_delete AFTER DELETE ON worktree_cleanup_failures
  BEGIN INSERT INTO mutation_audit(table_name, row_id, op, kind, facts_seq_hint) VALUES ('worktree_cleanup_failures', OLD.rowid, 'delete', 'observed', (SELECT s.next FROM sequence s WHERE s.name = 'facts')); END;
CREATE TRIGGER worktrees_mutation_audit_insert AFTER INSERT ON worktrees
  BEGIN INSERT INTO mutation_audit(table_name, row_id, op, kind, facts_seq_hint) VALUES ('worktrees', NEW.rowid, 'insert', 'observed', (SELECT s.next FROM sequence s WHERE s.name = 'facts')); END;
CREATE TRIGGER worktrees_mutation_audit_update AFTER UPDATE ON worktrees
  BEGIN INSERT INTO mutation_audit(table_name, row_id, op, kind, facts_seq_hint) VALUES ('worktrees', NEW.rowid, 'update', 'observed', (SELECT s.next FROM sequence s WHERE s.name = 'facts')); END;
CREATE TRIGGER worktrees_mutation_audit_delete AFTER DELETE ON worktrees
  BEGIN INSERT INTO mutation_audit(table_name, row_id, op, kind, facts_seq_hint) VALUES ('worktrees', OLD.rowid, 'delete', 'observed', (SELECT s.next FROM sequence s WHERE s.name = 'facts')); END;
CREATE TRIGGER measurement_freezes_mutation_audit_insert AFTER INSERT ON measurement_freezes
  BEGIN INSERT INTO mutation_audit(table_name, row_id, op, kind, facts_seq_hint) VALUES ('measurement_freezes', NEW.rowid, 'insert', 'observed', (SELECT s.next FROM sequence s WHERE s.name = 'facts')); END;
CREATE TRIGGER measurement_freezes_mutation_audit_update AFTER UPDATE ON measurement_freezes
  BEGIN INSERT INTO mutation_audit(table_name, row_id, op, kind, facts_seq_hint) VALUES ('measurement_freezes', NEW.rowid, 'update', 'observed', (SELECT s.next FROM sequence s WHERE s.name = 'facts')); END;
CREATE TRIGGER measurement_freezes_mutation_audit_delete AFTER DELETE ON measurement_freezes
  BEGIN INSERT INTO mutation_audit(table_name, row_id, op, kind, facts_seq_hint) VALUES ('measurement_freezes', OLD.rowid, 'delete', 'observed', (SELECT s.next FROM sequence s WHERE s.name = 'facts')); END;
CREATE TRIGGER measurement_lanes_mutation_audit_insert AFTER INSERT ON measurement_lanes
  BEGIN INSERT INTO mutation_audit(table_name, row_id, op, kind, facts_seq_hint) VALUES ('measurement_lanes', NEW.rowid, 'insert', 'observed', (SELECT s.next FROM sequence s WHERE s.name = 'facts')); END;
CREATE TRIGGER measurement_lanes_mutation_audit_update AFTER UPDATE ON measurement_lanes
  BEGIN INSERT INTO mutation_audit(table_name, row_id, op, kind, facts_seq_hint) VALUES ('measurement_lanes', NEW.rowid, 'update', 'observed', (SELECT s.next FROM sequence s WHERE s.name = 'facts')); END;
CREATE TRIGGER measurement_lanes_mutation_audit_delete AFTER DELETE ON measurement_lanes
  BEGIN INSERT INTO mutation_audit(table_name, row_id, op, kind, facts_seq_hint) VALUES ('measurement_lanes', OLD.rowid, 'delete', 'observed', (SELECT s.next FROM sequence s WHERE s.name = 'facts')); END;
CREATE TRIGGER suspension_spans_mutation_audit_insert AFTER INSERT ON suspension_spans
  BEGIN INSERT INTO mutation_audit(table_name, row_id, op, kind, facts_seq_hint) VALUES ('suspension_spans', NEW.rowid, 'insert', 'observed', (SELECT s.next FROM sequence s WHERE s.name = 'facts')); END;
CREATE TRIGGER suspension_spans_mutation_audit_update AFTER UPDATE ON suspension_spans
  BEGIN INSERT INTO mutation_audit(table_name, row_id, op, kind, facts_seq_hint) VALUES ('suspension_spans', NEW.rowid, 'update', 'observed', (SELECT s.next FROM sequence s WHERE s.name = 'facts')); END;
CREATE TRIGGER suspension_spans_mutation_audit_delete AFTER DELETE ON suspension_spans
  BEGIN INSERT INTO mutation_audit(table_name, row_id, op, kind, facts_seq_hint) VALUES ('suspension_spans', OLD.rowid, 'delete', 'observed', (SELECT s.next FROM sequence s WHERE s.name = 'facts')); END;
CREATE TRIGGER state_witness_mutation_audit_insert AFTER INSERT ON state_witness
  BEGIN INSERT INTO mutation_audit(table_name, row_id, op, kind, facts_seq_hint) VALUES ('state_witness', NEW.rowid, 'insert', 'observed', (SELECT s.next FROM sequence s WHERE s.name = 'facts')); END;
CREATE TRIGGER state_witness_mutation_audit_update AFTER UPDATE ON state_witness
  BEGIN INSERT INTO mutation_audit(table_name, row_id, op, kind, facts_seq_hint) VALUES ('state_witness', NEW.rowid, 'update', 'observed', (SELECT s.next FROM sequence s WHERE s.name = 'facts')); END;
CREATE TRIGGER state_witness_mutation_audit_delete AFTER DELETE ON state_witness
  BEGIN INSERT INTO mutation_audit(table_name, row_id, op, kind, facts_seq_hint) VALUES ('state_witness', OLD.rowid, 'delete', 'observed', (SELECT s.next FROM sequence s WHERE s.name = 'facts')); END;
CREATE TRIGGER isolation_incidents_mutation_audit_insert AFTER INSERT ON isolation_incidents
  BEGIN INSERT INTO mutation_audit(table_name, row_id, op, kind, facts_seq_hint) VALUES ('isolation_incidents', NEW.rowid, 'insert', 'observed', (SELECT s.next FROM sequence s WHERE s.name = 'facts')); END;
CREATE TRIGGER isolation_incidents_mutation_audit_update AFTER UPDATE ON isolation_incidents
  BEGIN INSERT INTO mutation_audit(table_name, row_id, op, kind, facts_seq_hint) VALUES ('isolation_incidents', NEW.rowid, 'update', 'observed', (SELECT s.next FROM sequence s WHERE s.name = 'facts')); END;
CREATE TRIGGER isolation_incidents_mutation_audit_delete AFTER DELETE ON isolation_incidents
  BEGIN INSERT INTO mutation_audit(table_name, row_id, op, kind, facts_seq_hint) VALUES ('isolation_incidents', OLD.rowid, 'delete', 'observed', (SELECT s.next FROM sequence s WHERE s.name = 'facts')); END;
CREATE TRIGGER isolation_incident_resolutions_mutation_audit_insert AFTER INSERT ON isolation_incident_resolutions
  BEGIN INSERT INTO mutation_audit(table_name, row_id, op, kind, facts_seq_hint) VALUES ('isolation_incident_resolutions', NEW.rowid, 'insert', 'observed', (SELECT s.next FROM sequence s WHERE s.name = 'facts')); END;
CREATE TRIGGER isolation_incident_resolutions_mutation_audit_update AFTER UPDATE ON isolation_incident_resolutions
  BEGIN INSERT INTO mutation_audit(table_name, row_id, op, kind, facts_seq_hint) VALUES ('isolation_incident_resolutions', NEW.rowid, 'update', 'observed', (SELECT s.next FROM sequence s WHERE s.name = 'facts')); END;
CREATE TRIGGER isolation_incident_resolutions_mutation_audit_delete AFTER DELETE ON isolation_incident_resolutions
  BEGIN INSERT INTO mutation_audit(table_name, row_id, op, kind, facts_seq_hint) VALUES ('isolation_incident_resolutions', OLD.rowid, 'delete', 'observed', (SELECT s.next FROM sequence s WHERE s.name = 'facts')); END;
CREATE TRIGGER isolation_incident_cleanups_mutation_audit_insert AFTER INSERT ON isolation_incident_cleanups
  BEGIN INSERT INTO mutation_audit(table_name, row_id, op, kind, facts_seq_hint) VALUES ('isolation_incident_cleanups', NEW.rowid, 'insert', 'observed', (SELECT s.next FROM sequence s WHERE s.name = 'facts')); END;
CREATE TRIGGER isolation_incident_cleanups_mutation_audit_update AFTER UPDATE ON isolation_incident_cleanups
  BEGIN INSERT INTO mutation_audit(table_name, row_id, op, kind, facts_seq_hint) VALUES ('isolation_incident_cleanups', NEW.rowid, 'update', 'observed', (SELECT s.next FROM sequence s WHERE s.name = 'facts')); END;
CREATE TRIGGER isolation_incident_cleanups_mutation_audit_delete AFTER DELETE ON isolation_incident_cleanups
  BEGIN INSERT INTO mutation_audit(table_name, row_id, op, kind, facts_seq_hint) VALUES ('isolation_incident_cleanups', OLD.rowid, 'delete', 'observed', (SELECT s.next FROM sequence s WHERE s.name = 'facts')); END;
