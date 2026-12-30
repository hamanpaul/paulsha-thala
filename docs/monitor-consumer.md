# Monitor consumer 狀態恢復

Monitor 協定維持版本 3。`runtime_status` 與 `status.runtime` 的 `db_identity` 是可選的新增欄位；舊資料庫若沒有 volume identity 則省略。它是固定前綴、volume set key 與建立時間的摘要前 32 個十六進位字元，不公開 key。相同 DB 的值跨 daemon 重啟維持不變；不同的 volume identity 會改變此值。`runtime_instance_id` 沿用既有 runtime 身分，來自 runtime instance，monitor 可用 daemon-ready 資料覆寫；boot epoch 或注入的 runtime instance ID 改變時會改變，並非 DB 身分。

依 M6 §5.3，consumer 應保存處理完成的 cursor 與兩個身分。每次重新連線後，先查 `runtime_status` 比對 `db_identity` 和 `runtime_instance_id`，再使用保存的 cursor。身分缺失時無法確認相同，應保守地重新取得狀態。

1. cursor 有效且身分相同：呼叫 `events(after)` 重播，處理事件必須冪等。
2. 收到 `CursorExpired`：丟棄 cursor，重新查詢 `status` 與 decision queue，再從回覆的 oldest 減 1 接續。cursor 超過目前 DB 的通知序號高水位時也會收到此錯誤；例如還原換版前備份後，通知序號可能倒退，即使 DB 身分不變也必須重新查詢。

decision queue 只含未結案 claim（claims.closure_seq 為 NULL）的詢問；已結案 claim 即使 derived view 仍帶 questions 也不列出。
3. DB 或 runtime 身分與保存值不同：視同 cursor 失效，重新取得狀態與接續位置；不得用舊 DB 的 cursor 查新 DB。
4. 處理事件後、保存 cursor 前當掉：重新連線後重播，依冪等處理避免重複效果。

新增欄位為可選且可省略，consumer 必須容忍新增的回覆欄位；請求與既有欄位的語意不變，因此不提高協定版本。

## 暫停與恢復請求

需要顯示暫停狀態時，在協定 3 使用以下唯讀請求。既有 `status` 與 `next_step` 請求維持原回覆格式。舊服務若不認得新請求，請標示暫停資訊不可用。只有主機端 CLI 能提出暫停與恢復請求。

```json
{"protocol":3,"query":{"query":"status_with_pauses","claim":null}}
```

```json
{"protocol":3,"query":{"query":"next_step_with_pauses","claim":"claim-a"}}
```

- `status_with_pauses` 回覆 `status`。各未結案 claim 的 `pauses` 依 `opened_seq` 列出請求，包含所屬 repo。未指定 claim 時，另有 `repo_pauses`，即使 repo 還沒收到 claim 也能查到。空清單可省略。
- `next_step_with_pauses` 沒有相關請求時沿用 `next_step`。有請求時回覆 `paused_next_step`，內含 `claim`、`repo`、`pauses`、`view_stale` 及 `view`。首次推導前 `view` 為 null。CLI 的 `next-step` 把這些欄位和 view 合在同一層。
- 查詢與進度使用同一個 SQLite 快照。`view_stale` 只描述推導結果的新舊，暫停紀錄直接取自該快照。只要有已套用的暫停，回覆會清空 `rendered`，仍保留已有的問題與進度。只有排隊請求時沿用原先動作。

每筆請求的 `scope` 為 `{"claim":"claim-a"}` 或 `{"repo":"team/beta"}`，`action` 為 `pause` 或 `resume`。`opened_by` 為執行 CLI 的身分，`opened_unix` 與 `applied_unix` 使用 Unix 秒。`reason` 只在暫停時有值。請依兩層範圍和整份清單判讀，恢復排隊中時原暫停仍有效。

| `state` | 顯示與判讀 |
| --- | --- |
| `queued` | 排隊中，`applied_seq` 和 `applied_unix` 為 null。 |
| `waiting` | 等待目前步驟完成。列出 `pending.jobs` 的 job 和 attempt，以及 `pending.git_operations` 的操作識別。待保存 candidate ref 的 job 也會列出。 |
| `paused` | 已暫停，目前步驟已完成。套用恢復後，對應的暫停與恢復紀錄一併從清單消失。 |

## 訂閱週額度

`runtime.subscription_quotas` 各列包含 `subscription`（訂閱名稱）、`agent_model`（harness 與模型）、`weekly_remaining_pct`（剩餘百分比）、`weekly_reset_unix`（未來重置時間）、`weekly_observed_unix`（週額度觀測時間）及 `source`（來源）。來源並非逐筆保存：copilot 為 `free_command`；agy 依週與 5 小時視窗的觀測時間判定（兩者相同為 `free_command`，週視窗較舊分不出來時為 `null`，其他為 `real_job_event`）；其餘為 `real_job_event`。所有欄位皆會輸出；`null` 表示未知，不是 0。比例和觀測時間皆為 null 表示尚未觀測；比例為 null 但觀測時間有值表示觀測已過期。此觀測時間與 `agents` 的 `observed_unix` 不同，後者也可能是盤點或限流時間。

欄位不存在表示舊版 monitor；有欄位時 agy、claude、codex、copilot 四個訂閱一定有列，pi 使用 API 預算而不列入。claude、codex 同訂閱的模型顯示同一份觀測，其他 harness 的模型各自記錄，數值可能不同。數值未扣除進行中 job 的預留。job 因週額度用盡或過低失敗時，依失敗類別記為 0 或最多 9，並非供應商回報的精確值。monitor 固定採用六小時新鮮度上限，不讀取設定的 `weekly_quota_ttl_secs`。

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

## 資料表查詢

使用協定 3，可先送 `{"protocol":3,"query":{"query":"tables"}}`，回覆例如 `{"tables":[{"name":"jobs","rows":2,"columns":["job_id","attempt"]}]}`。舊版 daemon 對這兩個查詢回 `malformed` 並保留連線，可以先用 `tables` 探測。

例如請求 `{"protocol":3,"query":{"query":"table_rows","table":"example","filter":{"id":"a","count":1},"limit":100}}`，回覆 `{"table_rows":{"table":"example","columns":["id","count","body"],"rows":[{"rowid":2,"values":["a",1,null],"omitted":["body"]}],"next":2}}`。範例為合成資料；多欄 filter 必須全部符合，null 匹配 SQL NULL。filter 僅接受字串、i64 整數及 null；型別不符回 `malformed`。不存在或大小寫不符的表名、欄名回 `not_found`。`volume_identity.volume_set_key` 不可作為 filter。

每頁最多 100 列；limit 為 0 回空頁。若有 next，將其放入下一次請求的 `before`，以 rowid 遞減續查。rowid 只供翻頁，不是持久識別：多數表代表建立順序而非更新順序，INTEGER PRIMARY KEY 表則是該鍵；還原以 VACUUM INTO 產生的備份後可能改變。各頁使用各自的快照，翻頁期間的新列要重查首頁才看得到。

`omitted` 指有值但未提供，對應 values 為 null，與資料本身為 NULL 不同；BLOB、無效 UTF-8、無法表示的值與過大的文字可能被省略。`volume_identity.volume_set_key` 永遠省略。表名與欄名屬內部 schema，會隨版本改變，不屬協定相容承諾；consumer 應依回覆的 columns 以欄名取值，容忍沒看過或消失的表與欄。

能連上 monitor 或 consumer 入口的身分等於可以讀 Thala DB 的全部狀態，只有 volume_set_key 例外；授權群組成員時要以此評估。
