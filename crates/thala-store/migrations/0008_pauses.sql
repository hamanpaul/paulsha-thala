-- 舊版無法處理暫停請求，不得以舊程式開啟新資料庫。
INSERT INTO schema_compat(version, min_reader, min_writer) VALUES (8, 8, 8);

-- 每個請求一列。無理由的是恢復，套用時同時結束原暫停及恢復請求。
CREATE TABLE pauses (
  claim_id TEXT REFERENCES claims(claim_id),
  repo TEXT CHECK (length(trim(repo)) > 0),
  opened_seq INTEGER NOT NULL UNIQUE,
  opened_unix INTEGER NOT NULL,
  opened_by TEXT NOT NULL CHECK (length(trim(opened_by)) > 0),
  reason TEXT CHECK (length(trim(reason)) BETWEEN 1 AND 256),
  applied_seq INTEGER CHECK (applied_seq > opened_seq),
  applied_unix INTEGER,
  closed_seq INTEGER CHECK (closed_seq > opened_seq AND closed_seq >= applied_seq),
  CHECK ((claim_id IS NULL) <> (repo IS NULL)),
  CHECK ((applied_seq IS NULL) = (applied_unix IS NULL)),
  CHECK (reason IS NOT NULL OR applied_seq IS NULL OR closed_seq = applied_seq AND closed_seq IS NOT NULL)
);
CREATE INDEX pauses_pending ON pauses(opened_seq) WHERE applied_seq IS NULL AND closed_seq IS NULL;
CREATE UNIQUE INDEX pauses_claim ON pauses(claim_id) WHERE applied_seq IS NOT NULL AND closed_seq IS NULL;
CREATE UNIQUE INDEX pauses_repo ON pauses(repo) WHERE applied_seq IS NOT NULL AND closed_seq IS NULL;
CREATE TRIGGER pauses_apply_once BEFORE UPDATE ON pauses
  WHEN OLD.closed_seq IS NOT NULL
    OR OLD.applied_seq IS NOT NULL AND (NEW.applied_seq IS NOT OLD.applied_seq OR NEW.applied_unix IS NOT OLD.applied_unix)
    OR NEW.applied_seq IS OLD.applied_seq AND NEW.closed_seq IS NULL
    OR NEW.claim_id IS NOT OLD.claim_id OR NEW.repo IS NOT OLD.repo
    OR NEW.opened_seq IS NOT OLD.opened_seq OR NEW.opened_unix IS NOT OLD.opened_unix
    OR NEW.opened_by IS NOT OLD.opened_by OR NEW.reason IS NOT OLD.reason
  BEGIN SELECT RAISE(ABORT, '暫停請求只能套用及結束一次'); END;
CREATE TRIGGER pauses_no_delete BEFORE DELETE ON pauses
  BEGIN SELECT RAISE(ABORT, '不可刪除暫停紀錄'); END;
INSERT INTO state_witness(table_name, expected_rows, rowid_gap) VALUES ('pauses', 0, 0);
