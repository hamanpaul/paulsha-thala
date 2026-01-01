### Changed

- M5 tier selection 測試：等不到 tier trace 時，失敗訊息改列 claim 各 job 的結果種類、失敗原因、launch 拒絕與原因，以及 daemon／Core stderr 末段；診斷文字會遮蔽祕密與家目錄／暫存絕對路徑。另以不啟動真實 harness 的暫存資料庫測試固定「job 已 terminal、沒有 candidate」情境。
