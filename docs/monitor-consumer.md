# Monitor consumer 狀態恢復

Monitor 協定維持版本 3。`runtime_status` 與 `status.runtime` 的 `db_identity` 是可選的新增欄位；舊資料庫若沒有 volume identity 則省略。它是固定前綴、volume set key 與建立時間的摘要前 32 個十六進位字元，不公開 key。相同 DB 的值跨 daemon 重啟維持不變；不同的 volume identity 會改變此值。`runtime_instance_id` 沿用既有 runtime 身分，來自 runtime instance，monitor 可用 daemon-ready 資料覆寫；boot epoch 或注入的 runtime instance ID 改變時會改變，並非 DB 身分。

依 M6 §5.3，consumer 應保存處理完成的 cursor 與兩個身分。每次重新連線後，先查 `runtime_status` 比對 `db_identity` 和 `runtime_instance_id`，再使用保存的 cursor。身分缺失時無法確認相同，應保守地重新取得狀態。

1. cursor 有效且身分相同：呼叫 `events(after)` 重播，處理事件必須冪等。
2. 收到 `CursorExpired`：丟棄 cursor，重新查詢 `status` 與 decision queue，再從回覆的 oldest 減 1 接續。cursor 超過目前 DB 的通知序號高水位時也會收到此錯誤；例如還原換版前備份後，通知序號可能倒退，即使 DB 身分不變也必須重新查詢。

decision queue 只含未結案 claim（claims.closure_seq 為 NULL）的詢問；已結案 claim 即使 derived view 仍帶 questions 也不列出。
3. DB 或 runtime 身分與保存值不同：視同 cursor 失效，重新取得狀態與接續位置；不得用舊 DB 的 cursor 查新 DB。
4. 處理事件後、保存 cursor 前當掉：重新連線後重播，依冪等處理避免重複效果。

新增欄位為可選且可省略，consumer 必須容忍新增的回覆欄位；請求與既有欄位的語意不變，因此不提高協定版本。

## 結案資訊

`status` 的 `closure` 與 `closure_unix` 直接取自 claims 表，與其他狀態位於同一讀取快照。未結案時兩欄均省略；舊資料的結案時間為 NULL 時只省略 `closure_unix`。`closure` 為 done 時含 DoneRecord；reject 時含 reason 與 decided_by。CLI cancel 表示為 reject，且 decided_by 以 `cancel-` 開頭。

consumer 應以 `closure` 有無判斷是否結案。`closed` 與 `view_stale` 仍是 view 的提示，可能落後權威資料。這些欄位均為可選的新增欄位，既有欄位與請求語意不變，因此不提高協定版本。

## 最近結案

`recent_closures` 以 `limit` 與可選的 `before` 查詢 claims 表的結案摘要，與其他查詢相同使用單一讀取快照；未結案的 claim 不列入。依 `closure_unix` 遞減排列，NULL 當作 0，同時間依 `closure_seq` 遞減。`limit` 上限為 100，0 回空頁。回覆大小受 4 MiB JSON 行限制；若需要續頁，`next` 是最後一筆的 `(closure_unix, closure_seq)`，原樣傳入下一次的 `before`；沒有下一頁時省略。單筆無法容納時回傳 `Malformed`。

consumer 可在啟動時以 `recent_closures` 補齊結案資料，之後以 `events` 的 `claim_closed` 通知觸發重新查詢。不同頁各自使用快照；翻頁期間新結案若排序在已讀 cursor 之前，需重新查詢首頁才能看到。

### Job 結果入庫時間

Job inspect 的選用欄位 `terminal_unix` 是 Core 收取結果並入庫時，以 daemon 時鐘記錄的 Unix 秒數；它不是 agent 實際退出時間。只有資料庫有 state witness 時才寫入，沒有對應紀錄時省略。`runtime.launched_unix` 則記錄執行啟動時間，兩者用途不同。

### 終態通知的 job

`job_terminal_collected` 通知可能包含 `job`（job ID 與 attempt）；舊通知或找不到結果時會省略。查詢以同一 claim 的 `job_results` 中不超過通知 `facts_seq` 的最大 `result_seq` 反查。這依賴每次收取交易只寫入一筆 `job_results`，且結果與通知在同一交易寫入。通知仍只是提示，不是 authority；消費者應查詢持久事實確認狀態。
