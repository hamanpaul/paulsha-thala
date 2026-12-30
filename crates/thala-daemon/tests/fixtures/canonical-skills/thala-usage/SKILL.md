---
name: thala-usage
description: 用 thala CLI 提交 claim、查 status、回答開放問題、取消 claim、做 doctor 診斷與刷新 agent／skill 清單。當主 agent 需要操作 Thala 工作管理或判讀其輸出時使用。
---

# thala-usage

本 skill 是給主 agent 的操作說明，只描述 `thala` CLI 的用法與判讀。`thala` 是外部工具，由執行環境提供，不屬於本 skill 內容；工具版本變更屬環境變更。本文依 Thala M3 的 CLI 定義撰寫（2026-10-15，repo 基準 commit 80aae22）。

## 何時使用

- 要提交新 claim 或修訂既有 claim 的 spec／授權：用 `submit`。
- 要看 claim 目前狀態、下一步、執行中 job、待回答問題、agent 與 skill 清單：用 `status`。
- status 列出待回答問題，且你有明確的裁決：用 `decide`。
- 要結束 claim 並停止其執行中 job：用 `cancel`。
- 要檢查孤兒 worktree、殘留分支或 ref：用 `doctor`。
- status 顯示資料過舊，或剛改動 agent／skill 環境：用 `refresh`。

## 共通

- 設定檔以 `--config <PATH>` 或環境變數 `THALA_CONFIG` 指定（`--config` 優先）；缺設定檔退出碼 2，設定無效退出碼 4。
- `--config` 是全域選項，放在子命令之前。`--json`（預設）與 `--text`（固定文字）是各子命令的選項。本文引用的中文標籤（「下一步」「投影可能較舊」「尚未盤點」等）是 `--text` 輸出；預設 JSON 的對應欄位：`view_stale`＝投影可能較舊、`degraded`＝monitor 不可用已降級、`running_jobs`／`pending_launch`＝執行中／等待啟動的 job、`rendered.actions`＝下一步、agent 列 `verified=false`＝未驗證、`observed_unix`／`scanned_unix` 為 null＝尚未觀測／尚未盤點。
- 退出碼：0 成功；2 輸入不合法；3 被 admission 或前置檢查拒絕；4 store 或本機讀寫錯誤。stderr 會印出錯誤說明，若有 `診斷：` 行，以它定位失敗階段。
- claim id 只允許英數、`.`、`_`、`-`，長度不超過 128，且不得以 `.` 開頭。

## 子命令

### submit

- `thala submit --file <SubmitRecord.json>`：新建 claim，回傳 claim id。
- `thala submit --revise-spec <CLAIM> --file <spec.json>`：修訂 spec；必須沿用 spec id 並提高版本，否則退出碼 2（`修訂 spec 必須沿用 spec id 並提高版本`）。
- `thala submit --revise-authorization <CLAIM> --file <authorization.json>`：修訂授權；版本未提高退出碼 2（`修訂授權必須提高版本`）。
- SubmitRecord 的欄位：`claim`、`issue`（可為 null）、`repo`、`target_branch`、`spec`、`authorization`、`budget`、`workflow`；各欄位的形狀以 `thala submit --help` 與 repo 內 fixture 為準。
- 常見退出碼 2：`SubmitRecord 格式錯誤`、`spec 格式錯誤`、`spec 必須至少包含一項有效的驗收標準`（無驗收標準的 spec 一律拒絕）。退出碼 3：`找不到可修訂的 claim`。
- 所有 spec 變更走 `submit --revise-*`，不要試圖用 `decide` 核准 spec 變更。

### status

- `thala status [--claim <CLAIM>]`：只讀 durable snapshot，**不執行 discover**，因此可以頻繁呼叫。
- 讀取重點：`下一步`（Core 認可的可執行動作）、`執行中的 job`、`等待啟動的 job`（含未啟動理由）、`待處理回答`（已送出、Core 尚未處理的回答筆數，不是待回答問題數）、最近的回答 outcome。
- 待回答的問題沒有獨立清單：它們以「請主 agent …」開頭的下一步項目呈現；`decide` 的 INDEX 是這些問題在下一步項目中依出現順序從 0 起算的位置。
- `monitor 暫不可用，已降級讀取唯讀快照`：資料來自降級讀取，不一定是最新，判斷前先 `refresh` 或等 daemon 恢復。
- Linux 同 UID 受管直接部署若顯示「目前為離線讀取」，`status` 和 `doctor` 仍可查閱快照，`doctor --strict` 會以 3 退出。請檢查 daemon 和 monitor。

#### 鮮度判讀

- `N 秒前觀測`：agent 或 skill 清單的觀測時間。agent 列的 `尚未觀測` 與 skill 清單的 `尚未盤點` 都表示從未 refresh 過，該列不可作為派工依據。
- `投影可能較舊`：claim 的投影落後於全域 facts 序號。這只是提示，不代表准入錯誤；需要精確判斷時再讀一次 status。
- agent 列的 `未驗證`：該 model 尚未在此 harness 的真實 job 中被觀測，只是設定宣告，不代表已確認可用。
- 不要用 status 的舊列推測能否派工；agent 或 skill 清單過舊時先 `refresh`。

### decide

- `thala decide --claim <CLAIM> --question <INDEX> --answer <AnswerRecord.json>`。
- INDEX 必須取自目前的 status；過期或不存在 → 退出碼 3，不寫入任何東西。
- AnswerRecord 只用已支援的形狀：
  - `"approve"`
  - `{"reject": {"reason": "<非空文字>"}}`（任何問題都可以 reject，並結案）
  - `{"select": {"candidate": "<id>"}}`（僅 SelectCandidate 類問題）
  - 其他 disposition 形狀依 domain wire 型別；不確定時只用 approve 或 reject。
- 退出碼 0 只代表「回答要求已寫入、待 Core 處理」，不代表已生效。之後以 `status` 檢查 `pending_answers` 是否消失，以及 `recent_answer_outcomes` 是否為 applied。`question_not_open` 表示問題在送出前已被新推導移除，未寫入裁決，應重新讀 status。
- `ConflictScopeNeedsApproval` 的 approve 會綁定問題中顯示的解決候選 R，不要自行改寫候選。
- 只支援 reject 的問題（ApproveSpecChange、RejectOrAdjustAuthorization、ApproveGateChange、JudgmentFallback）：要調整就走 `submit --revise-*` 或重新規劃，不要用 approve 硬答。
- 退出碼 3 的常見原因：`目前沒有可回答的問題`、`問題索引不存在或已失效`、`目前狀態不接受此回答`。

### cancel

- `thala cancel <CLAIM> --reason <TEXT>`：reason 必填且不可為空白。
- 行為：寫入 reject（來源 `main_agent_cli`）並結案 claim，同時為每個執行中 job 寫取消要求，並移除尚未啟動的排程。
- cancel **不直接終止行程**：執行中 job 由 daemon 在後續 tick 依終止流程處理。結案後用 `status --claim <CLAIM>` 確認 `執行中的 job` 歸零。
- 退出碼 3：`找不到尚未結案的 claim`（已結案或不存在）。

### doctor

- `thala doctor`：回報四個計數與明細項目。
  - `孤兒 worktree`：worktree_root 下或 git 列出、但未登記到任何 claim 的 worktree。
  - `殘留本地分支`：`thala/` 前綴的本地分支，但未登記。
  - `暫存 ref`、`candidate ref`：對應的 ref 數量。
- 計數是即時掃描結果，非零表示有需要人工判斷的項目，不一定代表故障；doctor 本身只報告，不清除資源。
- `thala doctor --confirm-absent <JOB@ATTEMPT> --reason <TEXT>`：只做一次機械重查（程序樹是否仍存在），以退出碼回報，不寫入任何列。程序仍存活或無法判定 → 退出碼 3。M3 沒有人工解除「未機械確認退出」的旗標，不要嘗試以人工判斷替代。
- 常見明細（`doctor --text` 的標籤）：`worktree_root 下有未登記目錄`、`存在未登記的 thala 本地分支`、`job 狀態無法判定`、`Core 重啟次數耗盡` 等。

### refresh

- `thala refresh [--agents] [--skills]`：兩者皆省略時兩者都做。
- `--agents` 只執行各 harness 的免費命令（每條 timeout 10 秒，有限併發）；`--skills` 只掃描 skills root 並更新快取。
- refresh 只寫入 snapshot，不派工、不推導 claim 狀態。單一 harness 卡住只拖延該 harness 的刷新，不影響 status、cancel 或其他 claim。
- refresh 之後再看 status，才是新的 agent／skill 觀測。

## 常見錯誤與處置

| 現象 | 退出碼 | 處置 |
|---|---|---|
| `缺少 --config 或 THALA_CONFIG` | 2 | 補上設定檔路徑 |
| `設定檔無法讀取或內容無效` | 4 | 依診斷行檢查開檔錯誤、JSON 行列位置或無效的設定欄位 |
| `claim id 格式不安全` | 2 | 修正 claim id 字元或長度 |
| `spec 必須至少包含一項驗收標準` | 2 | 補上驗收標準後重新 submit |
| `找不到可修訂的 claim` | 3 | 先用 status 確認 claim id |
| `目前沒有可回答的問題`／`問題索引不存在或已失效` | 3 | 重新讀 status 取得最新索引 |
| `資料庫維護中，請稍後重試` | 4 | 等維護結束後重試 |
| `資料庫 schema 較新（db=…, binary_max=…），請改用相符版本的 binary` | 4 | 換用支援該 schema 的版本 |
| `資料庫需要 migration，請由 Core 升級` | 4 | 等 Core 完成升級後重試 |
| `資料庫操作失敗` | 4 | 檢查 state db 路徑與權限，必要時再試一次 |
| `本機資料讀寫失敗`（附診斷行） | 4 | 依 `診斷：` 的階段與細節處理 |
| `盤點環境不可用` | 4 | 檢查 harness 執行檔與 discovery 設定，doctor 會有對應紀錄 |

## M3 已知限制

- 目前只以 fake harness 驗證，真實 harness 的 job 證據尚未收集（交 M4）。因此不要以 status 的觀測宣稱某 agent 已可實際派工。
- `agy` 在 M3 不派工（dispatch_enabled=false）。
- codex、claude 的 skill 交付與使用回報能力尚未查明，required skill 的 stage 會被 fail-closed 拒絕。
- 同 UID 模式需要 daemon 能力與 claim 授權同時開啟。受管的同 UID 直接部署採信其 `ship_required` gate 證據；未受管的 Local 與開發、測試用的同 UID 執行不採信。
- store 寫入遇 busy 時，連續 120 秒無進度才回 BUSY，總上限 600 秒。
- worktree add 與 candidate ref 解析的三次上限為 daemon process 全域計數，重啟後才重置。
