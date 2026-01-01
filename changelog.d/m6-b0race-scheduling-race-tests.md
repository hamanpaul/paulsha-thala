測試：新增 `m6_scheduling_race`，在啟用策略的檔案資料庫上以兩條連線驗證派工、準備過期、啟動、重選的排程競爭（左先、右先、同時出發）；並修正三處偶發失敗的既有測試（ETXTBSY 計數、wrapper Alive 等待、fake harness 的 stdin 擷取檔改以 rename 寫出）。
