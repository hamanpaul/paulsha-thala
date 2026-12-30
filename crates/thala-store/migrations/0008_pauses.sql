-- 不能讓舊版在看不到暫停的情形下繼續派工。
INSERT INTO schema_compat(version, min_reader, min_writer) VALUES (8, 8, 8);

CREATE TABLE pauses (
  claim_id TEXT REFERENCES claims(claim_id),
  repo TEXT CHECK (length(trim(repo)) > 0),
  opened_seq INTEGER NOT NULL UNIQUE,
  opened_unix INTEGER NOT NULL,
  opened_by TEXT NOT NULL CHECK (length(trim(opened_by)) > 0),
  reason TEXT NOT NULL CHECK (length(trim(reason)) BETWEEN 1 AND 256),
  closed_seq INTEGER CHECK (closed_seq > opened_seq),
  closed_unix INTEGER,
  closed_by TEXT CHECK (length(trim(closed_by)) > 0),
  CHECK ((claim_id IS NULL) <> (repo IS NULL)),
  CHECK ((closed_seq IS NULL) = (closed_unix IS NULL)),
  CHECK ((closed_seq IS NULL) = (closed_by IS NULL))
);
CREATE UNIQUE INDEX pauses_claim ON pauses(claim_id) WHERE closed_seq IS NULL;
CREATE UNIQUE INDEX pauses_repo ON pauses(repo) WHERE closed_seq IS NULL;
CREATE TRIGGER pauses_close_once BEFORE UPDATE ON pauses
  WHEN OLD.closed_seq IS NOT NULL OR NEW.closed_seq IS NULL
    OR NEW.claim_id IS NOT OLD.claim_id OR NEW.repo IS NOT OLD.repo
    OR NEW.opened_seq IS NOT OLD.opened_seq OR NEW.opened_unix IS NOT OLD.opened_unix
    OR NEW.opened_by IS NOT OLD.opened_by OR NEW.reason IS NOT OLD.reason
  BEGIN SELECT RAISE(ABORT, '暫停紀錄只能解除一次'); END;
CREATE TRIGGER pauses_no_delete BEFORE DELETE ON pauses
  BEGIN SELECT RAISE(ABORT, '不可刪除暫停紀錄'); END;
INSERT INTO state_witness(table_name, expected_rows, rowid_gap) VALUES ('pauses', 0, 0);
