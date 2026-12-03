# health 的 forge 刷新新鮮度

## 根因與修正決策

`crates/thala-daemon/src/cli_m4/health.rs` 的 `refresh_overdue` 以最近成功時間判斷刷新是否逾期；沒有成功時間時會退回 daemon 啟動時間。forge 刷新結果由 `crates/thala-daemon/src/github.rs` 的服務流程寫入 `ForgeRefresh` 新鮮度紀錄（成功與失敗皆有紀錄）。若 health 在沒有該紀錄時仍將 forge 列入判定，啟動滿三個 forge 週期後便會誤報「刷新逾期」。

採方案 (a)：forge 每次刷新成功或失敗都應留下 `ForgeRefresh` 紀錄；health 只在已有此類紀錄時檢查 forge 逾期。完全沒有紀錄表示尚無可判定的刷新結果，不以 daemon 啟動時間冒充 forge 刷新時間。有紀錄但沒有成功時間時，仍以啟動時間作為首次刷新失敗的基準；有成功時間時則以該時間為基準，因此停擺超過三個週期仍會逾期。

## 驗收 plan

1. 固定根因證據：檢查 `health.rs` 的 `refresh_overdue`／`period_secs`，以及 `github.rs` 寫入 forge 刷新結果的位置。
2. 新增持久自動化測試，覆蓋「forge 已設定、其他刷新新鮮、啟動時間早於三個 forge 週期且 forge 無紀錄」不逾期，以及「存在舊成功紀錄」仍逾期。
3. 修正 health 判定，並維持 forge 成功／失敗結果寫入 freshness 的行為。
4. 同步本 runbook 的判定描述。
5. 為每條 machine gate 驗收新增持久的自動化測試；提交前執行 hygiene、unit 與 ship-required integration gate。
