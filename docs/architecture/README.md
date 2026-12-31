# 架構圖

依 v0.0.5 原始碼核對（`3cecd616`）。圖是獨立的 HTML，請在本機以瀏覽器開啟 [architecture.html](architecture.html)，用上方導覽列切換頁面，點節點可看說明與程式位置。

## 一張 claim 怎麼走

總覽圖上的編號對應以下七步。

1. **送件。** 你或主 agent 用 `thala submit` 送出需求、授權、budget 與選定的 workflow。
2. **決定下一步。** Core 每輪從 SQLite 讀取事實，推導能做什麼、在等什麼、要問你什麼。暫停與恢復也在這裡套用。
3. **指派角色與 skills。** 每個 stage 由 planner、builder 或 reviewer 負責，並核對需要的 skills。
4. **選模型與扣額度。** 優先使用訂閱額度，都不能用且授權允許時才改用 pi 的 API。
5. **啟動 job。** 準備獨立 worktree 與短效憑證，檢查通過才執行 agent 或測試。
6. **收取成果。** 匯入 commit，記錄測試與審查結果。沒通過就回到第 2 步修復。
7. **合併。** 依目標分支排隊，取得你的最終核准後更新受管 repo。

工作太大時，父 claim 可拆成子 claim，最多一層，完成後再整合。判斷類問題只有在授權允許時才自動採納，其餘交給你回答。外部判斷服務 JEV 目前只做旁路比對，不影響結果。

## 兩種部署的差別

| | 容器部署 | 直接部署 |
|---|---|---|
| 執行帳號 | 容器內的 daemon 為 root，Core 另用專屬帳號 | systemd user unit，全部使用部署帳號 |
| job 隔離 | 每個 job 租用獨立 UID | 不分 UID，靠獨立 worktree 與 HOME |
| repo | 一個 | 多個，共用 Core、SQLite 與額度 |
| GitHub 查詢 | 專屬 forge UID 唯讀抓取 | 不適用 |

0.0.5 之後新增的[單一帳號容器](../runbook/container-shared.md)與直接部署相同，只是服務跑在容器裡。圖中的「容器」都指多 UID 容器。

重試用完的 claim 現在會讓出合併位置，等你[決定下一步](../m7-blocked-resume.md#重試用完後的選擇)，圖中尚未畫出。

## 頁面

| 頁面 | 需要你介入的時機 |
|---|---|
| [01 工作受理](features/01-work-intake.html) | 送出需求與授權 |
| [02 規劃與下一步決策](features/02-planning-next-step.html) | — |
| [03 Agent 選擇與派工](features/03-agent-dispatch.html) | 沒有可用模型時 |
| [04 Job 執行與隔離](features/04-job-isolation.html) | — |
| [05 審查與測試 gate](features/05-review-gates.html) | 重試用盡時 |
| [06 合併與出貨](features/06-merge-ship.html) | 最終核准 |
| [07 Owner 介入與簽核](features/07-owner-intervention.html) | 回答問題、選方案、解除受阻 |
| [08 量測與試跑（評測選用）](features/08-m5-trial.html) | 試跑前後 |
| [09 容器營運與升級](features/09-container-ops.html) | 升級與退版 |
| [10 狀態與稽核](features/10-state-audit.html) | — |
| [11 外部整合](features/11-external-integration.html) | — |
| [12 直接部署與多 repo](features/12-direct-multi-repo.html) | 加入 repo、同步、暫停、升級 |

維護與重建方式見[功能頁說明](features/README.md)。
