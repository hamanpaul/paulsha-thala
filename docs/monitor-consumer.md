# Monitor consumer 狀態恢復

Monitor 協定維持版本 3。`runtime_status` 與 `status.runtime` 的 `db_identity` 是可選的新增欄位；舊資料庫若沒有 volume identity 則省略。它是固定前綴、volume set key 與建立時間的摘要前 32 個十六進位字元，不公開 key。相同 DB 的值跨 daemon 重啟維持不變；不同的 volume identity 會改變此值。`runtime_instance_id` 沿用既有 runtime 身分，來自 runtime instance，monitor 可用 daemon-ready 資料覆寫；boot epoch 或注入的 runtime instance ID 改變時會改變，並非 DB 身分。

依 M6 §5.3，consumer 應保存處理完成的 cursor 與兩個身分。每次重新連線後，先查 `runtime_status` 比對 `db_identity` 和 `runtime_instance_id`，再使用保存的 cursor。身分缺失時無法確認相同，應保守地重新取得狀態。

1. cursor 有效且身分相同：呼叫 `events(after)` 重播，處理事件必須冪等。
2. 收到 `CursorExpired`：丟棄 cursor，重新查詢 `status` 與 decision queue，再從回覆的 oldest 減 1 接續。cursor 超過目前 DB 的通知序號高水位時也會收到此錯誤；例如還原換版前備份後，通知序號可能倒退，即使 DB 身分不變也必須重新查詢。
3. DB 或 runtime 身分與保存值不同：視同 cursor 失效，重新取得狀態與接續位置；不得用舊 DB 的 cursor 查新 DB。
4. 處理事件後、保存 cursor 前當掉：重新連線後重播，依冪等處理避免重複效果。

新增欄位為可選且可省略，consumer 必須容忍新增的回覆欄位；請求與既有欄位的語意不變，因此不提高協定版本。
