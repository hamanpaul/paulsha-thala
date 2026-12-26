### Changed

- 共用同一份 snapshot 內的外連證據與 job 索引，批次核對歷史 snapshot、doctor 告警和稽核紀錄。逐段讀取 Git 追蹤檔案、gate 產物與技能檔案，保留原有摘要格式、大小限制及隔離檢查。
- 調整 release 和測試建置設定。Linux 的測試 gate 依本次 Cargo 建置結果並行執行獨立目標，保留文件測試、實際等待與失敗回報。量測方式見 `docs/performance.md`。
- 補齊預設忽略案例的暫存 profile、Git 路徑信任和租約交付步驟，保留原有斷言。
