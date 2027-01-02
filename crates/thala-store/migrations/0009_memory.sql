-- 舊版看不到 job 收到的經驗，不得以舊程式開啟新資料庫。
INSERT INTO schema_compat(version, min_reader, min_writer) VALUES (9, 9, 9);

-- job 輸入的 memory_bundle 指向這裡。內容相同的只存一份。
CREATE TABLE memory_bundles (
  digest TEXT PRIMARY KEY CHECK (length(digest) = 64),
  body_json TEXT NOT NULL CHECK (json_valid(body_json)),
  created_seq INTEGER NOT NULL
);
CREATE TRIGGER memory_bundles_immutable BEFORE UPDATE ON memory_bundles
  BEGIN SELECT RAISE(ABORT, '不可改寫附給 job 的經驗'); END;
CREATE TRIGGER memory_bundles_no_delete BEFORE DELETE ON memory_bundles
  BEGIN SELECT RAISE(ABORT, '不可刪除附給 job 的經驗'); END;

-- agent 回報每筆經驗的使用情形，只供統計。item 是該份經驗的第幾筆，從 1 起。
CREATE TABLE memory_usage (
  job_id TEXT NOT NULL,
  attempt INTEGER NOT NULL,
  item INTEGER NOT NULL CHECK (item >= 1),
  usage TEXT NOT NULL CHECK (usage IN ('applied','consulted_no_change','not_relevant','stale_or_wrong','already_known','not_read')),
  recorded_seq INTEGER NOT NULL,
  PRIMARY KEY (job_id, attempt, item),
  FOREIGN KEY (job_id, attempt) REFERENCES jobs(job_id, attempt)
);
CREATE TRIGGER memory_usage_immutable BEFORE UPDATE ON memory_usage
  BEGIN SELECT RAISE(ABORT, '不可改寫經驗的使用回報'); END;
CREATE TRIGGER memory_usage_no_delete BEFORE DELETE ON memory_usage
  BEGIN SELECT RAISE(ABORT, '不可刪除經驗的使用回報'); END;
INSERT INTO state_witness(table_name, expected_rows, rowid_gap) VALUES
  ('memory_bundles', 0, 0), ('memory_usage', 0, 0);
