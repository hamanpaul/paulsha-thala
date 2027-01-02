# CLI 參考

有兩個入口。主機端用 `thala-ctl`（`scripts/container/thala-ctl`）管理部署，`thala` 操作 claim 與狀態。平常以 `thala-ctl exec <thala 指令>` 執行 `thala`，會自動帶入該部署的設定。完整參數請看各指令的 `--help`。

## thala-ctl

先設定 `THALA_HOST_ENV` 指向部署的 `ctl.env`。多 UID 容器也可直接設定 `THALA_HOST_ROOT` 與 `THALA_IMAGE`。輸出的第一行固定是結論，以 `OK`、`REFUSED` 或 `FAILED` 開頭，後面縮排的是內層輸出。

| 退出碼 | 開頭 | 意思 |
|---|---|---|
| 0 | `OK` | 完成 |
| 2 | `FAILED` | 參數錯誤或缺少環境變數 |
| 3 | `REFUSED` | 前置條件或安全檢查不通過，沒有執行 |
| 4 | `FAILED` | 執行失敗 |
| 5 | `FAILED` | 等待逾時。`pause --wait` 逾時仍保留請求 |

### 各種部署都能用

| 指令 | 用途 |
|---|---|
| `build [--tag T]` | 建置 image，工作樹須乾淨 |
| `preflight` | 檢查主機是否符合條件 |
| `up --fresh`、`up --resume-fresh` | 首次啟動、再次啟動 |
| `down [--crash]`、`restart [--crash]` | 等執行中的 job 完成後停止或重啟，`--crash` 不等 |
| `reload` | 檢查設定後重新載入，不中斷 job |
| `init-reset` | 重置重啟次數用盡的狀態 |
| `exec <thala 指令>` | 執行下方的 `thala` 指令 |
| `pause`、`resume` | 暫停或恢復一張 claim（`--claim ID`）或整個 repo（`--repo ID`） |
| `health`、`doctor`、`logs [--since 10m]` | 健康狀態、診斷、紀錄 |
| `disk-guard` | 可用空間低於門檻時暫停派工，回升後解除 |
| `sync-creds [--harness H] [--remove H]` | 同步或移除 agent 憑證 |
| `sync-skills [--src DIR]` | 同步 skills，保留最近 3 代 |
| `seed-repo <URL 或 bundle> [--repo ID] [--if-same]` | 首次種入受管 repo |
| `volume-key` | 顯示這份資料的識別 |
| `restore-backup <檔名> [--accept-loss]` | 停機後還原資料庫備份 |

### 直接部署與單一帳號容器

| 指令 | 用途 |
|---|---|
| `repo add`、`repo list`、`repo remove` | 在服務執行中管理 repo 登記 |
| `sync-target --repo ID [來源]` | 將受管分支快轉到上游 |
| `deliver --repo ID …` | 把受管分支[經 PR 送進上游](deliver.md)，預設停在可以合併 |
| `cleanup [--apply]` | [清理升級後的舊執行檔與映像](cleanup.md)，預設只列出 |
| `upgrade-runtime <image> [--force]` | 備份後升級，並提示設定差異 |
| `rollback-runtime [--force]` | 用升級前的備份退回舊版 |

### 只用於多 UID 容器

| 指令 | 用途 |
|---|---|
| `upgrade-image <tag> [--force]` | 備份後換 image |
| `rollback-image <舊 tag> [--accept-loss] [--force]` | 還原備份並換回舊 image |
| `exec-root <thala 指令>` | 以 root 執行白名單內的修復指令 |
| `replace` | 以 installer 取代舊系統，見 [J11](runbook/j11.md) |
| `m5`、`advance-target` | 評測試跑專用，見 [m5-t0](runbook/m5-t0.md) |

## thala

設定檔用 `--config PATH` 或環境變數 `THALA_CONFIG` 指定。多數查詢預設輸出 JSON，加 `--text` 改為易讀文字。

### 送件與進度

| 指令 | 用途 |
|---|---|
| `submit --file F` | 送出 claim，可選不同的[工作流程](workflows.md)。`--from-template` 用 [repo 範本](m7-repo-template.md)補齊，`--dry-run` 只預覽 |
| `submit --revise-spec ID`、`--revise-authorization ID` | 搭配 `--file` [修訂需求](m7-blocked-resume.md#修訂-spec)或[授權](m7-blocked-resume.md#修訂授權) |
| `status [--claim ID]` | 列出未結案與最近 50 張已結案的 claim。`--runtime` 改看服務狀態與派工閘門 |
| `next-step --claim ID` | 下一步、待答問題與驗收進度 |
| `decision-queue` | 所有等你回答的問題 |
| `decide --claim ID --question N --answer F` | 回答問題，`N` 從 0 起。核准時檔案內容為 `"approve"`，重試用完時可[再給幾次或換模型](m7-blocked-resume.md#重試用完後的選擇)，審查意見可[附說明裁定](m7-blocked-resume.md#回覆-builder-回報的阻礙) |
| `cancel ID --reason TEXT` | 撤回 claim，停止執行中的 job |
| `pause`、`resume` | 同 `thala-ctl`，請求會排隊，目前步驟照常做完 |
| `inspect --claim ID JOB@ATTEMPT` | 單一 job 的用量、選模紀錄與收到的[同案經驗](same-issue-experience.md) |
| `workflow stats` | [各工作流程的觸發率、成效與對應的 issue](workflow-stats.md) |

### 維運

| 指令 | 用途 |
|---|---|
| `doctor [--strict]` | 診斷。`--strict` 有錯誤時以 3 退出 |
| `doctor compact-audit` | 壓縮已彙總的稽核明細 |
| `health [--quiet]` | 0 正常、1 異常、2 降級 |
| `intake open`、`intake close` | 開放或停止收件 |
| `drain [--wait]`、`drain status`、`drain --reopen` | 停止新派工並等待排空、查詢、解除 |
| `refresh --agents`、`--skills`、`--forge` | 立即更新 agent、skill 或 GitHub 資料 |
| `scheduling …` | [調度策略](scheduling-policy.md)的驗證、啟用、停用與統計 |
| `budget api create --profile P --limit N` | 設定 pi API 預算，單位為千 token |
| `retention`、`forge` | 查看可清理項目、GitHub 查詢狀態 |
| `release install`、`promote`、`rollback`、`status` | 單獨更換 Core，見 [J9](runbook/j9.md) |
| `admin check-config`、`admin claims` | 檢查設定、列出所有 claim |
| `volume restore-backup`、`volume adopt` | 還原備份、認領容器 volume |
| `trial`、`intervene`、`report`、`shadow`、`m5` | 評測、人工介入與判斷紀錄。多 repo 可用範圍見[受阻處理](m7-blocked-resume.md#多-repo-直接部署的指令範圍) |

`thala` 以 2 表示輸入錯誤、3 表示拒絕、4 表示資料庫或讀寫失敗、5 表示等待逾時。事件串流不是 CLI 指令，請用 [monitor](monitor-consumer.md)。
