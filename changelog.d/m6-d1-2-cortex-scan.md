### 變更
- 新增 cortex 未決工作只讀掃描器（`installer::cortex_scan`，M6 D1-2）：讀 coordinator 的 jobs.json 與 evidence，依工作身分投影 done／reject／未決（附原因碼與依據），並計算 active attempt；不把 pending effects 與 live writer 當成零。
