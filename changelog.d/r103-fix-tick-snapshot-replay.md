### Changed

- Core tick 的 worktree 回收先以輕量查詢篩出仍需處理的已刪除 worktree，再載入完整 runtime facts（原本每輪對所有曾有已刪 worktree 的 claim 都載入）；`core-tick.json` 的 `slowest_claim_ms` 改為實際的逐 claim 耗時（原本固定為 0）（R103-TICK）。
- 新增正式資料量的 tick 載入量測工具 `crates/thala-store/tests/prod_snapshot_tick_bench.rs`（`#[ignore]`，以 `THALA_PROD_SNAPSHOT_DB` 指定 DB 副本）。已知限制：每輪重新載入整張 claim 的 facts 與歷史 discovery 的成本隨歷史資料線性成長，正式環境約 20 秒／輪，留待 M6 重新設計同一輪 tick 共用載入。
- 每輪 tick 入口將 `slowest_claim_ms` 歸零，只回報本輪最大值，並新增前輪慢值不殘留於快輪與空輪的 M5 回歸測試。
