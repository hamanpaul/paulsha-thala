### Fixed
- 現象：GitHub 的 linux 檢查固定失敗 3 項（m6_a4_direct_observe 的 doctor_and_signals、m6_a4_direct_sync 的 skills_generations_and_invalid_root 與 credentials_and_jev），輸出「REFUSED host 磁碟低於門檻」。
- 原因：direct 夾具的假 findmnt 一律回 `/`，thala-ctl 再用真的 df 量主機根目錄，預設門檻 100 GiB；剩餘空間少的執行機器會被拒絕，空間多的主機測不出來。
- 修正：夾具 `Fixture::command` 設定 `THALA_TEST_FREE_BYTES`，與其他腳本測試一致；低於門檻的拒絕行為仍由 disk_guard_and_receipts 以 1 覆寫後驗證。
