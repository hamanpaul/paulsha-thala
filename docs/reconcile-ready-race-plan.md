# Ready job reconcile 競態修正計畫

## 根因與證據

`crates/thala-daemon/src/core_loop.rs` 的 `process_claim` 先載入 facts，再以 `reconcile_pending_ready` 選出要 supersede 的 Ready job；其後才呼叫 store 寫入。`crates/thala-store/src/write.rs` 的 `supersede_ready_job_tx` 在獨立交易重新讀取 job，若 launcher 已將其轉為 launched，就回傳「supersede_ready_job 只接受 Ready job」。PR #86 第二輪 CI 的 Core stderr 出現此錯誤，與上述讀寫間競態一致；原紀錄不足以單獨證明是哪個程序改變狀態。

## 修法與 tasks

- [x] 以交易內條件檢查辨識過期的 Ready facts；停止本次 claim 的後續派工，由下一輪重新讀取 facts。
- [ ] 為每條 machine gate 驗收新增持久的自動化測試：固定在 Core 讀取 facts 後讓 job 離開 Ready，確認 reconcile 安全停止、保留 job 且不重複派工。現有測試僅直接涵蓋 domain 與 store，尚未固定真實 Core 的時序。
- [ ] 執行格式、靜態檢查與測試，並記錄結果。

交易內重新確認 job 仍為 current Ready；若已改變，Core 停止使用該次推導並等待下一輪。這保留已啟動的 job，也避免根據過期 facts 建立新 job。
