# forge 刷新健康判定

`crates/thala-daemon/src/cli_m4/health.rs` 的 `refresh_overdue` 以最近成功時間判斷刷新是否逾期；沒有成功時間時會退回 daemon 啟動時間。forge 刷新結果由 `crates/thala-daemon/src/github.rs` 的服務流程寫入 `ForgeRefresh` 新鮮度紀錄（成功與失敗皆有紀錄）。

health 僅在 forge 已設定、定期刷新週期大於零，而且已存在 `ForgeRefresh` 紀錄時檢查逾期。完全沒有紀錄表示尚無可判定的刷新結果，不以 daemon 啟動時間冒充 forge 刷新時間。有紀錄但沒有成功時間時，仍以啟動時間作為首次刷新失敗的基準；有成功時間時則以該時間為基準，因此停擺超過三個週期仍會逾期。`periodic_secs=0` 代表停用定期刷新，不論按需刷新結果是否留下紀錄，都不以零秒門檻判定逾期。

方案採 forge 每次刷新成功或失敗都留下 `ForgeRefresh` 紀錄，並只對啟用的週期做逾期檢查。

## 驗收 plan

1. 根因證據：`health.rs` 的 `refresh_overdue` 在發現 ForgeRefresh 紀錄後納入判斷，而 `period_secs` 將 `periodic_secs=0` 當成有效週期；因此紀錄存在即以三個零秒作為門檻。`github.rs` 的服務流程已在成功與失敗時寫入紀錄。
2. 先新增持久自動化測試，覆蓋無 forge 紀錄不逾期、有舊成功紀錄仍逾期，以及停用週期但已有錯誤紀錄不逾期；確認新案例在修正前失敗。
3. 修正 health 判定並同步規格和本 runbook。
4. 為每條 machine gate 驗收新增持久的自動化測試；提交前執行 hygiene、unit 與 ship-required integration gate。
