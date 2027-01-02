# claim 受阻後怎麼繼續

先用 `thala status --claim ID --text` 查受阻原因，再用 `thala next-step --claim ID` 核對 `rendered.blocked_reasons`、`rendered.actions` 與 `questions`。以下假設已指定 `THALA_CONFIG`，請把 `ID` 換成實際 claim ID。多 repo 共用同一份資料庫，先對照 repo 和 claim，再操作。

**先排除原因，再看下一次 Core 推導。** `thala decision-queue` 只列可回答的問題。重試用完時可在這裡[決定下一步](#重試用完後的選擇)。其他受阻問題即使核准也只留下紀錄，無法修好環境或代替隔離事故裁決。若確定要撤回整張 claim，用 `thala cancel ID --reason "撤回原因"`。

## 受阻原因與處理方式

| 受阻原因 | 怎麼繼續 |
|---|---|
| `RetryExhausted` | 顯示為「待處理」。[再給幾次、換模型或撤回](#重試用完後的選擇)，也可把 `retry_limit` 提高到大於該 stage 已用次數，提交新版授權。設為 0 會連首次派工都擋下。 |
| `AdversarialReviewExhausted` | 把 `adversarial_review_limit` 提高到大於已計入的失敗審查輪數，提交新版授權。 |
| `JobRecoveryBlocked` | `Auth` 要重新登入並執行 `thala refresh --agents`，`ExecutorConfig` 要修正執行設定，`Sandbox` 要修復沙箱環境。確認沒有未裁決的隔離事故後，明確修訂該 claim 的授權。 |
| `IsolationIncident` | 先保留現場、查明原因，再由 owner 逐件[裁決隔離事故](#裁決隔離事故)。改授權無法放行。 |
| `NoLegalPath` | 查診斷，補足依賴或修訂 spec。若提示與 target 衝突且 builder 未產生變更，先處理衝突原因。若連續兩次無法量測 BuildId，依 `thala doctor` 查該 job 的 `stderr.log` 與 baseline。後兩種情形排除原因後再提交新版授權。 |
| `NoEligibleAgentModel` | 查登入、可用模型、角色、等級、獨立性與剩餘額度。修好後刷新觀測，或調整授權與調度策略。要求沿用原模型時須恢復該模型。 |
| `BudgetExhausted` | 查 budget 的範圍與預留，等待未用預留釋出。claim 的 budget 已花完時無法原地追加，增訂 API budget 也無法補足。 |
| `AuthorizationInsufficient` | 核對所需的 git 操作。確定要允許時，將該操作加入新版授權，例如 `Resync`。 |
| `RequiredSkillInvalid` | 修好無效的必要 skill，執行 `thala refresh --skills`。 |
| `RequiredSkillMissing` | 補齊缺少的必要 skill，執行 `thala refresh --skills`。 |
| `DefinitionUnresolved` | 依診斷補齊 spec、授權、gate 或 skill snapshot。需要更換 workflow 時須重新提交 claim。 |
| `InputManifestUnavailable` | 補齊 stage 的輸入，必要時修訂 spec 讓 Core 重排 plan。核准問題無法補建缺少的 candidate。 |
| `ChildClaim` | 查父授權、子 claim 數量與 budget，等待預留釋出或處理子 claim。已拒絕或缺少建立紀錄的同名子 claim 無法原地重建。 |
| `MergeResultMismatch` | 核對實際 Git 樹、合併策略與紀錄。結果仍不符時無法強制接受。 |
| `SpecContradiction` | 目前不產生此受阻原因。遇到 `ApproveSpecChange`，修訂 spec 或用 `disposition` 改判對應的 finding。 |

## 重試用完後的選擇

claim 會立刻列入 `thala decision-queue`，等你決定。等待期間讓出合併位置，讓後面的 claim 先合併，已完成的 candidate 與 evidence 都保留。

| 選擇 | `decide` 的答案檔，或指令 |
|---|---|
| 同一個模型再給 2 次 | `{"retry":{"additional":2}}` |
| 換另一個模型，給 2 次 | `{"retry":{"additional":2,"agent_model":{"harness":"claude","model":"claude-opus-5-5"}}}` |
| 撤回 | `thala cancel ID --reason "撤回原因"` |

- 次數可填 1 到 20，只加給用完的那個 stage。重複送出相同答案不會疊加。
- 可換的模型列在 `thala status --claim ID --text` 的問題後面，限授權名單內且符合角色、等級、審查獨立性與調度策略的模型。要用名單外的模型，請先修訂授權。
- 換過的模型會一直用到這個 stage 完成，或下次再換。之後只填次數也會沿用。再次用完就再次等待決定。
- 指定的模型後來被停用而顯示 `NoEligibleAgentModel` 時，修訂授權把它移出名單，就會改用其他模型。

## 審查怎麼收斂

reviewer 為每項意見標示嚴重度，Core 決定要不要擋下 candidate。

| 嚴重度 | 是否阻擋 |
|---|---|
| `high`：違反驗收標準、破壞既有行為、遺失資料或有安全問題 | 一律阻擋。沒有標示嚴重度時也視為 `high` |
| `medium`：特定情境下的錯誤，或缺少必要的測試 | 前兩次審查失敗時阻擋，之後只記錄 |
| `low`：可以更好，但不影響正確性 | 不阻擋 |

規格問題（`spec_issue`）與要求再審（`re_review`）不看嚴重度，一律處理。

修復後的審查會先確認前次意見，再看這次改動。沒有阻擋的意見在核准 ship candidate 時一併列出，請決定要開 issue 還是略過。清單包含整段修復過程，較早的意見可能已被後來的修改處理。

`adversarial_review_limit` 累計整段修復過程的失敗次數，多位 reviewer 各算一次。達到上限後，修復好的 candidate 會先停下來等你決定，不再繼續審查。修訂 spec 後重新計算。

## 修訂授權

以現行完整授權為底稿，保留仍需要的欄位與限制，把 `version` 提高到大於已提交的最高版本。將完整授權物件存為 `auth.json`，檔案最外層直接放 `version`、`allowed_agent_models` 等授權欄位。不要包成 `SubmitRecord`，也不要只送有修改的欄位。

```sh
thala submit --revise-authorization ID --file auth.json
thala status --claim ID --text
```

- **重試與審查上限**沿用既有計數。若已用 3 次，即使目前上限已下調為 1，也至少要調到 4。已用 8 輪審查則至少要調到 9。只改版本、同額重送或回答 `approve` 都無法解除。未啟動就被取代的預留會占用 attempt 編號，請以畫面上的已用次數為準。
- **環境失敗**在修好後可以只提高授權版本。Core 比較失敗結果和授權的寫入順序。授權必須晚於該次失敗。到期自動還原、父授權收窄及核准子 claim 所補的額度不會觸發重派。再失敗就再停，仍須重新處理。
- **衝突後未產生變更與量測失敗**只計本版授權生效後的相關結果。一般重試與審查上限仍然有效。任何修訂都保留其他派工檢查，包括模型資格、budget 與隔離事故。

## 修訂 spec

```sh
thala submit --revise-spec ID --file spec.json
```

沿用 spec ID，版本要高於已提交的最高版本，並送出完整 spec。Core 會依新版重新規劃一次，採納新 plan 後新版才生效，接著重新建置與審查。舊 candidate、審查與裁定說明只留作紀錄，仍需要的裁定請寫進新版 spec。重試與審查上限沿用既有計數。

## 回覆 builder 回報的阻礙

修復時若審查意見與 spec 衝突（`spec_conflict`），或無法靠改檔解決（`not_fixable_by_file_changes`），builder 可以附理由回報，不扣重試次數。Core 確認檔案沒有變更後，會把問題交給你。builder 沒有回報、只新增了內容相同的 commit 時，Core 也會直接問你，不再一路重試。用 `decide` 回答時，答案檔可以是以下任一種。

| 答案 | 結果 |
|---|---|
| `{"disposition":{"disposition":"repair"}}` | 要求繼續修復 |
| `{"disposition":{"disposition":{"dismissed":{"reason":"已確認不需修改"}}}}` | 略過這項意見。全部略過後仍要重新審查或重跑原 gate |
| `{"ruling":{"disposition":"repair","note":"保留 AC-2 的行為，只補錯誤訊息"}}` | 處置相同，另把 `note` 交給之後的 builder 與 reviewer |

意見與 spec 衝突時請用 `ruling` 寫明作法，否則 builder 收到同一則意見，會再次回報同樣的衝突。`FindingDisposition` 與 `ApproveSpecChange` 的問題也接受這三種答案。同一項意見以最後一次回答為準。裁定不改變 spec、授權、模型與上限，reviewer 仍依驗收標準獨立審查。答案檔有不認得的欄位時會拒絕，並指出是哪一個。

## 核准或駁回衝突解法

claim 輪到合併時若與 target 衝突，builder 會先解決。遇到下列情形會問你是否接受這份解法，問題附上解法的 candidate。核准不取代審查與 gate，合併前仍要滿足全部驗收標準：

- 判斷服務未啟用，或無法確認只解決了衝突。
- 解法改到衝突範圍以外。
- 該檔無法比對範圍，例如二進位檔，或設定了 `-merge`、`binary` 屬性。只設 `-text` 的檔案照一般文字檔處理。

| 答案 | 結果 |
|---|---|
| `approve` | 用這份解法重新形成 ship candidate，再跑 gate |
| `{"reject":{"reason":"漏掉 target 新增的欄位"}}` | claim 不會結案。builder 依理由從原 candidate 重新解決衝突 |

核准只對這一份解法有效，之後有新的解法會再問一次。

## 裁決隔離事故

1. 用 `thala trial isolation list` 找出 `resolution` 為 `null` 的事故。核對 claim、job、attempt 及事故原因，記下 `incident`。保留現場直到完成檢查。
2. 確認可安全再試後，執行下列命令。將 `INCIDENT` 和說明替換成實際值。若決定撤回整張 claim，改用 `--resolution withdraw`。
3. 再查 `trial isolation list`。裁決和現場清理分開記錄，`cleanup` 仍為 `null` 時查 `thala doctor`。相同裁決可重送，已記錄的相反裁決會被拒絕。

```sh
thala trial isolation resolve --incident INCIDENT --resolution retry --note "已核對事故原因並完成修復"
```

同 UID 多 repo 直接部署只暫停有未裁決事故的 claim，其他 repo 可繼續。所有相關事故裁決完成後，`retry` 讓 Core 重新判斷是否派出新 attempt。啟動及清理依該 claim 登記的 repo 取用 checkout 和 worktree。若目錄無法使用，先修復該 repo 的登記或目錄，不能借用另一個 repo。容器與 UID 租約模式仍依原有規則全域停派。

## 多 repo 直接部署的指令範圍

[同 UID 直接部署](m7-multi-repo-upgrade.md)共用一套 Core 和資料庫。以下指令沿用原有檢查與權限，涵蓋事故處理和部署維護。

| 可用指令 | 用途與範圍 |
|---|---|
| `trial isolation list`、`trial isolation resolve` | 查全部署事故，依事故 ID 裁決。 |
| `doctor --confirm-absent JOB@ATTEMPT --reason TEXT`、`doctor compact-audit` | 前者只重查指定程序樹，後者壓縮共用的稽核明細。 |
| `trial judgment-status`、`trial reservation audit`、`trial freeze status` | 查當期判斷證據、預留對帳和既有凍結狀態。 |
| `intervene record`、`unclassified`、`follow-up`、`confirm-witness`、`retract` | 登記或核對人工介入，依 claim 或操作紀錄處理。 |
| `shadow audit`、`shadow export` | 稽核及匯出共用的判斷紀錄。 |
| `volume restore-backup BACKUP` | 停機後還原整個部署，會影響所有 repo。先確認備份時間及可能損失，再決定是否接受 `--accept-loss`。 |

以下命令在多 repo 模式下仍會被拒絕。

| 命令 | 原因與可用做法 |
|---|---|
| `setup`、`restore` | 前者尚未實作，後者只提供導引。安裝按直接部署手冊，還原用 `volume restore-backup`。 |
| `volume adopt` | 只適用於容器的 volume 身分。 |
| `doctor --exit-gate` | M5 出關檢查需要單一 checkout。日常健康檢查用 `doctor --strict`。 |
| `trial preflight`、`trial freeze install`、`trial freeze supersede` | M5 試跑的就緒檢查與凍結變更綁定單一試跑環境。既有狀態可用 `trial freeze status` 查看。 |
| `trial lane open`、`trial lane close`、`trial issue skip`、`trial issue add-rc-defect` | 只管理 M5 試跑的 lane 與 issue 清單。 |
| `trial envelope status`、`suspend`、`resume`、`trial throttle status` | 額度包絡和限流讀取試跑凍結資料。一般派工請查 `status` 和 `doctor`。 |
| `trial parallel-window certify`、`trial egress-verdict` | 只供 M5 並行時段認證與 host 外連證據判定。 |
| `report --cohort`、`--finalize`、`--evidence-draft` | 報表與定稿使用一組 M5 試跑及其證據。 |
| `m5 uid-probe`、`m5 gc-readback` | M5 專用的 root 檢查，不適用於同 UID 直接部署。 |

另有一項參數限制。多 repo 的內建 `submit --smoke` 不能只用 `--claim-id` 選定 repo，須用 `--file` 提供指明 repo 的內容。
