# 外連擷取 stop 排空修正計畫

## 根因與證據

`egress-capture.sh` 的主流程等待 pipeline，TERM／INT trap 又等待相同 PID；程序群組停止時，子行程可能先退出；推測 Bash 的第一個 wait 已取走其狀態，使 trap 的 wait 無法取得成功狀態。原始位置為第 410、411、426 行；既有 dogfood 紀錄見 `m5-exit-report.md`。修正前執行 `cargo test -p thala-daemon --test m5_egress_capture_scripts m5_egr_capture_stop_drains_under_single_cpu_scheduling -- --nocapture`，單 CPU 重複停止時失敗，conntrack stderr 為 `capture drain unproven`。這證實競爭現象，但未記錄各次 wait 的退出碼，無法確認是哪個子行程的狀態被取走。首次只保存 pipeline 結果的修正仍重現，加入 stderr 過濾程序結果保存後測試通過。

## 工作項目

- [x] 為每條 machine gate 驗收新增持久的自動化測試：正常排空與子行程失敗均須涵蓋。
- [x] 先執行新測試，記錄修正前結果。
- [x] 修正等待與訊號時序，並驗證受影響的 crate。

修正後相同單 CPU 測試的 30 次停止皆通過；既有 `m5_egr8_capture_pipeline_failure_survives_stop_stub` 亦通過。pipeline 與 stderr 過濾程序分別保存退出狀態；任何結果缺失或非零仍不可標記排空。
