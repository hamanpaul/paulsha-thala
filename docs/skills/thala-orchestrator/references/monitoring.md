# 監看狀態

## status 的讀法

`status` 只讀 durable snapshot，可以頻繁呼叫。每張 claim 看這幾欄：

| 欄位 | 意義 | 你要做什麼 |
|---|---|---|
| `closed` | claim 是否已結案 | 結案後確認 closure 種類（done、cancel 等）與受管分支是否前進 |
| `rendered.actions` | Core 推導的下一步，文字是給人讀的 | 開頭是「請主 agent …」或「…請主 agent 拆分…」的項目就是要你處理的問題；`decide` 的 question 索引就是它在清單中的位置（從 0 起算） |
| `rendered.waiting_conditions` | 正在等什麼（執行中的 job、merge queue 輪次等） | 只是等待，通常不用處理 |
| `running_jobs`、`pending_launch` | 執行中與等待啟動的 job | 長時間停在 pending 時看 `launch_refusals` |
| `launch_refusals` | 拒絕啟動的原因 | 見 `troubleshooting.md` |
| `pending_answers`、`recent_answer_outcomes` | 已送出、Core 尚未處理的回答；最近回答的結果 | decide 後確認 outcome 是 `applied` |
| `pauses` | 暫停或恢復請求，狀態為排隊中、等待目前步驟完成或已暫停 | 暫停期間不會有新派工或合併，確認是誰、為何暫停再恢復 |
| `view_stale` | 投影落後全域序號 | 只是提示；要精確判斷時再讀一次 |

結案的 claim 仍會出現在 status 清單中，`closed` 欄可能因舊投影而不準；以 `closure` 欄（或 store 的 closure_kind）為準。

## 常見的下一步文字

| 文字（摘要） | 意義 | 處置 |
|---|---|---|
| 等待執行中的 job | 有 job 在跑 | 等 |
| 等待 merge queue 輪次 | 審查與 gate 都過了，排隊等合併資格 | 等；前面有待你核准的 claim 時它也會一起卡住 |
| 請主 agent 核准 ship candidate `<digest>` | 候選已形成、gate 已過 | 走 `approval-checklist.md` |
| plan 的 sizing_not_green 且未授權拆分子 claim | planner 判定太大 | 見 `progression.md` 的「sizing 過大」 |
| 請主 agent 核准 spec 變更 | reviewer 或 builder 認為 spec 有問題 | 讀審查意見；一律撤回後送 rN |
| 待處理：job X 的重試已用完 | 等你決定，期間不占合併位置 | 依 `progression.md` 選擇再給幾次、換模型或撤回 |
| 目前受阻：對抗審查已達 N 輪上限 | builder 與 reviewer 來回太多輪 | 讀審查意見找出卡點；撤回後送 rN |
| 事故、隔離相關 | 隔離或安全事件 | 只能由 owner 裁決；先回報，不要自行解除 |

## 看細節

- 審查意見與 build 摘要在 job 的結果裡。可用唯讀方式查 state DB（只讀、不鎖寫入），例如以 `sqlite3` 的 `mode=ro` 讀 `jobs` 與 `job_results`：build 的 `summary`、review 的 `findings`（含 `disposition`：`repair`、`re_review`、`spec_issue`）、planning 的 `tasks` 與 `planning_risk`。
- planner 的 `tasks` 數量是判斷 sizing 的依據（見 `progression.md`）。
- ship candidate 的 commit 由 ref 取得：受管 repo 的 `refs/thala/ship/<claim>/<digest>`。以 status 顯示的 digest 解析，不要用猜的前綴對應別張 claim。

## 等待的方式

- 用背景迴圈輪詢（例如每 30 秒一次），直到出現需要你的下一步、或 claim 結案、或逾時；`scripts/wait-claim.sh` 是範例。
- 剛送件後立刻開始等待，可能因 claim 尚未出現在 status 而誤判「找不到 claim」；送件後先確認 claim 已出現再開始等待。
- 逾時只代表等太久，先看 job 是否仍在前進（job 的 attempt 與時間），不要直接判定卡住。

## 判斷卡住

符合任一項就深入看：

- 同一個 stage 反覆建立新 attempt，但都沒有結果。
- job 長時間停在 launched，且沒有新輸出。
- 下一步長時間不變，且沒有執行中的 job。
- `launch_refusals` 反覆出現同一原因。

先蒐證（job 結果、daemon 與 Core 的 log、doctor），再決定撤回、重送或回報 owner。不要在沒有證據時猜原因。
