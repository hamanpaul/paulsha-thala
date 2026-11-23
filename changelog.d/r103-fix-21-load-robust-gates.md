### Fixed

- #21：cohort gate 的測試不再因主機 CPU 負載而失敗（owner 2026-11-23 裁決修入 M5 RC）。
  - JPV8（`m5_jpv8_provider_unavailable_records_missing_never_blocks_dispatch`）：cohort gate（不帶 test-support）保留決定論部分——JEV shadow worker 持續失敗並高頻寫入時，Core 的派工序列與推導逐 tick 不變、Core store 不多出判斷；牆鐘 A/B 比較（tick 視窗與 dispatch p99、每秒 50 筆壓測）移到 test-support，只在主機 gates 執行，tick 視窗判定改為純函式 `tick_window_ok`（樣本門檻 300，不足不判失敗；容差 max(N/10, ⌈3·√N⌉)）。worker 跑滿輪數改為事件等待（60 秒上限只防卡死）。
  - `m5_fault_gate_regressions.py`：逐測試分類，成功路徑的等待放寬為 12 秒，逾時路徑保留短期限並讓替身永不完成；整套 284 tests 由 228 秒變 233 秒。
  - `m5_egr_capture_*`：以條件等待取代固定 sleep。
  - 驗證：2 顆 CPU＋2 個空轉程序下 JPV8 5/5、fault-gate 整套 2/2 通過；變異（worker 永久佔住寫鎖）使 JPV8 卡住逾時。
- JPV8 在首次取樣前及每個 script tick 後，以完成輪數與已提交失敗呼叫的遞增同步 worker；60 秒只防卡死，不以牆鐘判定取樣有效。
