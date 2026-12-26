### Changed

- 共用同一份 snapshot 內的外連證據與 job 索引，分批平行核對歷史 snapshot，依原順序合併並回報錯誤。批次處理 doctor 告警和稽核紀錄。逐段讀取 Git 追蹤檔案、gate 產物與技能檔案，保留原有摘要格式、大小限制及隔離檢查。
- 調整 release 和測試建置設定。Linux 可同時執行獨立 gate。本機與 CI 的 Rust 測試依本次 Cargo 建置結果分批並行，Python 測試各組使用獨立 HOME，保留文件測試、實際等待與失敗回報。量測方式見 `docs/performance.md`。
- 補齊預設忽略案例的暫存 profile、Git 路徑信任和租約交付步驟，保留原有斷言。Linux 測試先停止監聽再關閉描述符，避免平行啟動的子行程意外延長監聽時間。
