### Fixed

- M5 出關整合修正包 P2a（報表與量測；owner R60／R63）：
  - A-01：Unobservable 用量的 job 改經 `jobs.reservation_id` 取預留上限計價（正式資料的 `reserve` 列 `job_id` 為 NULL，原查詢落空使 `unpriced_jobs` 誤計）。
  - A-02：簽收一致性稽核只涵蓋 `received_unix` 不早於生效凍結安裝時刻的簽收；窗外簽收不判 `OpsReceiptMismatch`，報表文字附錄另列「稽核窗外的簽收筆數」；`doctor` 的簽收比對比照同一稽核窗。
  - A-03：`exec decide` 的最終核准因 Core 寫 decision 時無 op_id 而留下未分類動作；加依 claim、`origin = main_agent_cli` 與 op 後 60 秒內唯一 decision 的後備對應，不唯一維持未分類。
  - C-02：定稿鎖 (q) 放寬為每條必要路由在認證並行視窗內至少一次與不同 UID 的 job 時間重疊；重疊在視窗外或沒有認證視窗仍擋下。`--evidence-draft` 同步改為挑最小重疊配對。
  - 規格 §6.4 第 6 點、§7.2 (q)、F-ISO8、§4.15a 與 §13.5 第 71 列同步回寫。無 schema／migration、新 enum、`.thala/gates` 或 wire 變更。
