---
name: thala-orchestrator
description: 給主 agent（orchestrator）操作 Thala 的工作手冊：送卡、監看狀態、推進進度、核准前檢查、整合驗證、owner 簽核清單、故障排除與問題回報。當你要用 Thala 開發或維護 repo（包含用 Thala 開發 Thala 自己）、判讀 claim 狀態、決定核准或撤回、或處理 Thala 的異常時使用。
---

# thala-orchestrator

本 skill 給「主 agent」：負責把工作拆成 claim 送進 Thala、監看、做最終核准、整合驗證，並在需要時向 owner 請示。Thala 派出的 planner、builder、reviewer agent 不使用本 skill（它們用 `thala-usage` 與各 stage 的 prompt）。

CLI 子命令的完整語意見 `thala-usage`；本 skill 只寫操作流程與判斷。

## 角色

| 角色 | 做什麼 | 不做什麼 |
|---|---|---|
| owner | 定方向與範圍；簽核高風險動作（見 `references/owner-signoff.md`） | — |
| 主 agent（你） | 起草 claim、送件、監看、核准前檢查、decide、整合驗證、推備份、回報 | 不直接改受管 repo 的程式（成果一律經 Thala claim）；不替 owner 做簽核 |
| Thala | 依 claim 規劃、實作、審查、跑 gate、合併到受管分支 | 不做最終核准；不碰 owner 簽核範圍 |

同一件工作只有一個主 agent。換手時把現況、規則與待辦寫成交接檔，新主 agent 先讀完再動手。

## 命令對照

直接部署與容器部署都用同一組命令。直接部署先將 `THALA_HOST_ENV` 指向該部署的 `ctl.env`。

| 動作 | 命令 |
|---|---|
| 查狀態 | `thala-ctl exec status [--claim C]` |
| 列出所有待答問題 | `thala-ctl exec decision-queue` |
| 查單張的下一步與進度 | `thala-ctl exec next-step --claim C` |
| 送件 | `thala-ctl exec submit --file F`（容器部署的 F 須為容器內可讀路徑） |
| 回答／核准 | `thala-ctl exec decide --claim C --question N --answer A` |
| 撤回 | `thala-ctl exec cancel C --reason R` |
| 暫停、恢復 | `thala-ctl pause --claim C --reason R`、`thala-ctl resume --claim C`；整個 repo 改用 `--repo ID` |
| 健康 | `thala-ctl health`、`thala-ctl doctor` |

- `thala-ctl exec` 的輸出前面有一行結論（`OK thala 命令完成` 或 `REFUSED ...`），JSON 從第一個 `{` 開始。
- 只執行你確定存在的子命令；不確定就查 [CLI 參考](../../cli.md)，不要猜。
- 核准用的 AnswerRecord 是一個只含 `"approve"` 的 JSON 檔。

## 主循環

1. **起草**：每張 claim 只處理一個契約，約 2～5 個主要檔案、測試情境約 5 組以內。planner 沒有 checkout，背景要寫清楚現況（檔案:行號、目前行為、你跑過的搜尋與結果）。細則見 `references/progression.md` 的「起草」。
2. **送件**：同時進行中的 claim 有上限（依部署設定與機器負載，常用 4）。會改同一批檔案或同一個版本號的卡依序送。
3. **監看**：輪詢 status，直到下一步出現「請主 agent …」、問題、事故，或 claim 結案。見 `references/monitoring.md`。`scripts/wait-claim.sh` 是可攜的等待迴圈。
4. **判斷下一步**：依 `references/progression.md` 的決策表處理（核准候選、sizing 過大、spec 問題、重試耗盡、審查達上限等）。
5. **核准前檢查**：全部通過才 decide。見 `references/approval-checklist.md`。
6. **核准並確認合併**：decide 只代表回答已寫入；之後確認 claim 結案、受管分支前進。
7. **整合驗證**：累積一批合併後跑完整驗證，全綠才推備份。見 `references/approval-checklist.md` 的「整合」。
8. **記錄**：每個核准、撤回、送件都寫一行決策紀錄（時間、claim、ship commit、檢查結果、理由）。交接檔隨時更新。
9. **回報**：向 owner 回報時以出關條件或里程碑進度為主，不只是合併張數。

## 硬規則

- **安全**：不輸出 token、密碼或任何憑證；憑證檔與 env 檔只看是否存在、大小、時間與 hash 前綴。看 diff 時濾掉含 TOKEN、API KEY、SECRET、PASSWORD 的行。
- **簽核**：`references/owner-signoff.md` 列出的動作一律先問 owner，答案要逐字記錄。對外動作（開 issue、PR、留言、推 main）同樣要先問。
- **不改寫歷史**：不 force push 已推送的分支。需求換了就撤回，以新的 claim 版本（rN）重送。只是釐清作法時先用裁定說明，要改驗收條文才[修訂 spec](../../m7-blocked-resume.md#修訂-spec)，它會重新規劃並重做。
- **收斂**：用 Thala 開發會不斷發現新問題。只有擋住目前關鍵路徑的問題才立刻開卡，其餘記入待辦並依 `references/issue-reporting.md` 分類。
- **重工作排隊**：建置、整合驗證、root 測試等重負載工作一次一個，並避開和其他使用同一台機器的工作者衝突。

## 參考文件

| 檔案 | 何時讀 |
|---|---|
| `references/monitoring.md` | 判讀 status、job、等待原因；判斷 claim 是否卡住 |
| `references/progression.md` | 看到某個下一步不知道怎麼處理；起草與拆卡 |
| `references/approval-checklist.md` | 核准 ship candidate 之前；整合驗證與推備份 |
| `references/owner-signoff.md` | 要做可能需要 owner 同意的動作之前；向 owner 提問的格式 |
| `references/troubleshooting.md` | 測試偶發失敗、整合失敗、等待異常、部署健康問題 |
| `references/issue-reporting.md` | 發現 Thala 缺陷、要開 issue 或分類 issue 時 |
