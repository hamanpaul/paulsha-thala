# M7 多 repo 設計

依據為[重構計畫 §12A](../refactor-plan-v0.3.10.html#s12a)、[issue 66](https://github.com/hamanpaul/paulsha-thala/issues/66) 與 [M7 roadmap](../m7-roadmap.md)。先讓一個部署的兩個 repo 同時派工，各自依序合併。全程只有一個 Core、一個 SQLite 與一套 claim 狀態機。

每一步先在同帳號直接部署驗收。沿用既有的同 UID 信任界線與授權。容器保留單 repo 行為。共用種入工具能指定 repo，容器執行時仍拒絕多 repo 清單，後續工作列於文末。

## 設定與升級

實際升級請依[同 UID 直接部署操作手冊](../m7-multi-repo-upgrade.md)排空、備份、加入第二個 repo 並檢查。手冊附有 Rust 與 Python 的 gate 範例及退回步驟。

`daemon.json` 的全域設定不變。新格式以非空的 `repos` 清單取代頂層 `repo_id`、`repo_dir`、`forge`。以下只列變動欄位。

```json
{
  "repos": [
    {"repo_id": "alpha", "repo_dir": "/srv/thala/git/repo"},
    {"repo_id": "beta", "repo_dir": "/srv/thala/git/beta", "target_branch": "main"}
  ]
}
```

- `claim.repo` 精確對應穩定的 `repo_id`，沿用既有名稱或 `owner/name`。不以陣列位置、目錄或 forge 推斷身分。拒絕重複識別、路徑重疊、混用新舊設定和未登記的 repo。指定 `target_branch` 時只接受該分支，省略時沿用 claim 的分支。每筆可單獨設定既有格式的 `forge`。
- 舊檔原樣啟動，保留舊路徑與舊版空識別行為。要加入第二個 repo 時先停止派工、收完執行中的 job、備份，再將原 repo 的欄位原值移入清單，加入第二筆並以 `seed-repo --repo beta` 種入。既有 claim、queue、git 操作、合併紀錄都不改寫。若舊識別為空，須先核對歷史 claim 的 repo，禁止猜測或自動改名。
- 直接部署將新 checkout 放在部署根目錄下的 `git/<repo_id>`，容器對應 `/git/<repo_id>`。清單模式在 `worktree_root/.repos/<repo_id>/` 與 `isolation_root/.repos/<repo_id>/` 下分開管理各 repo。舊 claim 識別不可用點開頭，升級後依資料庫登記的 repo 在原路徑清理舊 worktree，原根目錄的未登記目錄仍按原規則隔離。worktree 等待 job 結束、收取和產物保存、解除引用，不套用 candidate ref 的保留秒數。設定與種入都拒絕 checkout 和全域受管資料路徑重疊，包含符號連結別名。另拒絕路徑跳脫與共用 Git 物件庫造成的交叉寫入。舊單 repo 不搬目錄。未指定 repo 的操作若無法唯一定位則拒絕。

## 權責與資料庫

| 範圍 | 狀態與約束 |
| --- | --- |
| 各 repo | checkout、worktree、目標分支、gate 定義與來源 commit、forge 設定與請求。每個 claim 固定一個 repo，依該 repo 的目標歷史檢查 gate。每個 `(repo, target_branch)` 按 `ready_seq` 進入合併區段。 |
| 全域 | claim 與 job 識別、agent、訂閱 slot、quota 預留、API budget、磁碟守衛、worktree 容量、技能來源。每個 claim 保有自己的授權與 budget。沿用單一交易內的預留、結算及重啟對帳。 |

`claims.repo`、`merge_queue(repo, target_branch, claim_id)` 及資源帳本已足夠，前兩步無須 migration。現有 `gates` 只以 `(gate_id, revision)` 唯一，無法容納同名同版但內容不同的 gate。加 repo 欄位需 migration 重建主鍵及不可變資料的觸發器。改用 repo 限定的內部儲存鍵只須在寫入和讀取時轉換，選此方案，schema 不變。外部 gate 識別與 digest 保持原值，舊資料只交給原 repo，測試核對升級前後 digest。寫入新鍵後，退回 0.0.3 需還原升級前的設定、資料庫與 git 備份，不能讓舊程式直接解讀新鍵。forge 快取、待辦和最近成功刷新的時間依 repo 區分。健康檢查採用各自的刷新週期，共用憑證不得倍增額度。

## 五個相依 PR 與示範

每一步在暫存目錄用兩個合成 repo 和一份暫存資料庫驗收。第 3 步整合最終核准拒絕、git 暫時失敗與冷卻修正。前四步保留 issue 66，最後一步關閉。

1. 設定與 CLI。從舊設定加入 beta，驗證兩邊提交、舊目標不變、重複及未知 repo 被拒絕。在路由完成前禁止多 repo 誤用單一 checkout。
2. 目錄與種入。直接部署由 Rust 的設定、worktree、啟動檢查與清理共用目錄規則，配合 `thala-ctl` 的直接部署種入入口。保留 alpha 原有 HEAD，種入 beta，建立及清理各自的 worktree，驗證不影響另一邊。
3. Core、queue、gate 與 forge。兩邊同名分支及 gate 各有不同內容。阻塞其中一隊，另一隊仍能出貨，各隊保持順序且 forge 請求不串用。`status`、`doctor` 與決策佇列顯示 repo。單一 checkout 或其 gate、forge 設定異常只阻擋該 repo，另一邊仍能推進。識別重複等無法分辨歸屬的全域設定錯誤須拒絕。
4. 共享資源。兩邊同時派工，再競爭最後一個 slot、quota 和 budget，驗證只成功預留一次，釋放後可恢復。alpha 有大量待派 claim 時，先排入的 beta 必須在名額釋出後依全域順序輪到，不得被後到的 alpha 插隊。
5. 整合流程。從單 repo 有歷史紀錄的資料庫升級，兩邊提交、派工、重啟、收取與依序合併，核對歷史、在途預留及結算。附直接部署新增第二個 repo 的操作文件，涵蓋備份、分別準備 Rust 與 Python 的 gate 定義、種入、啟動檢查與退回。

## 已採用的預設與後續

- 開放容器多 repo 前，需補齊多 UID 下各 repo 的掛載、擁有者與 worktree 權限檢查，讓備份及還原涵蓋所有 checkout 與同一時間點的 SQLite，再以兩個 repo 跑完容器種入、啟動、派工、收取、重啟、合併與清理。

- 沿用全域派工順序與現有上限，不另設權重或保留額度。僅在沒有未結案 claim、未完成 git 操作及存留 worktree 時允許離線移除 repo，保留歷史資料。最終核准拒絕時結案，其他問題的拒絕語意另案處理。
- 首輪以停止派工後離線修改設定為限。熱插拔、移除指令、權重配置、每 repo 授權範本管理可後續處理。跨 repo 的單一 claim、跨主機執行與分散式狀態不在本次範圍。
