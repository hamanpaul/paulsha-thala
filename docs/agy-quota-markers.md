# agy 額度錯誤分類與實作計畫

## 根因與證據

2026-12-04 dogfood 紀錄中，agy 的 stderr 包含 `Individual quota reached`，以及 `AGY_ERROR` 的 `RESOURCE_EXHAUSTED (code 429)`；stream-json result 的狀態為 `ERROR`。原有 `crates/thala-daemon/harness/agy.json` 只列 `weekly quota exhausted` 等字串，未列上述訊息。`crates/thala-daemon/src/discovery.rs` 的 `parse_failure_markers` 比對 stderr 與結構化錯誤，而 `structured_error_texts` 原本對 agy 回傳空集合。未命中時 `classify_failure` 分類為 Unknown，其復原為 Semantic，因此沿用相同模型。

前次驗證另顯示 `docker/tests/m5_rc_regressions.py` 的 `test_m5_wp18_generate_config_without_flags_unchanged` 仍固定舊的預設設定摘要；新增 agy markers 後，產生的設定摘要已改變，因此該回歸測試失敗。更新摘要基準後仍保留整份設定的回歸檢查。

## 分類依據

agy stderr（含 `AGY_ERROR`）及狀態為 `ERROR` 的 stream-json result 的 `error` 欄位按不分大小寫的子字串比對。`individual quota reached` 表示個人額度用盡，歸為 `weekly_quota_exhausted`，復原時改派；`resource_exhausted` 表示限流，歸為 `rate_limited`，復原時等待。同時出現時，既有分類優先序讓額度用盡優先。一般回答與成功 result 不作結構化錯誤比對。其他既有 agy markers 維持原義，其他 harness 的 markers 不變。

## 真實事件與重置時間

#91 記錄的正式環境 stream-json 事件為 `{"event":"result","result":{"status":"ERROR","error":"Individual quota reached…"}}`。省略號為原文內容，完整輸出與完整錯誤文字沒有保存；頂層 type、status、error 的形狀沒有紀錄，因此移除原有的頂層判斷。

#88 記錄的 stderr 以 `error:` 開頭的個人額度用盡行含 `Resets in 95h35m49s.`；收取時將時、分、秒換算為秒數，加到收取時刻形成週視窗重置時間。只採用同一行含個人額度用盡與重置時間的格式；無法解析、零、溢位或超過七天時不產生觀測，沿用既有新鮮度上限（預設六小時）。`AGY_ERROR` 行和 stream-json 不作重置時間來源。

## Tasks

- [x] 根據合成的 stderr 與 stream-json fixture 驗證分類及復原，涵蓋同時命中與單獨限流。
- [x] 補上 agy markers 與錯誤欄位擷取。
- [x] 為每條 machine gate 驗收新增持久的自動化測試：fixture 測試涵蓋額度用盡改派及短期限流等待；既有 gate 腳本持續執行自動化檢查。

## 403 與登入失敗

403 也可能代表權限、帳單或帳號狀態問題，不能證明憑證失效，因此不再判為登入失敗。沒有其他 marker 的非零結束分類為 Unknown；明確的 authentication required 訊息仍判為登入失敗。
