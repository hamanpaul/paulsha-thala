# M7 多 repo 設計

依據為[重構計畫 §12A](../refactor-plan-v0.3.10.html#s12a)、[issue 66](https://github.com/hamanpaul/paulsha-thala/issues/66) 與 [M7 roadmap](../m7-roadmap.md)。先讓一個部署的兩個 repo 同時派工，各自依序合併。全程只有一個 Core、一個 SQLite 與一套 claim 狀態機。

每一步先在同帳號直接部署驗收。沿用既有的同 UID 信任界線與授權。容器保留單 repo 行為。共用種入工具能指定 repo，容器執行時仍拒絕多 repo 清單，後續工作列於文末。

## 設定與升級

實際升級請依[同 UID 直接部署操作手冊](../m7-multi-repo-upgrade.md)線上加入第二個 repo 並檢查。手冊另附 Rust 與 Python 的 gate 範例、離線備份及退回步驟。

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
- 舊檔原樣啟動，保留舊路徑與舊版空識別行為。直接部署以 `repo add` 轉換原登記並種入第二筆。若要保留退回舊版的能力，轉換前先按手冊離線備份。既有 claim、queue、git 操作、合併紀錄都不改寫。若舊識別為空，須先核對歷史 claim 的 repo，禁止猜測或自動改名。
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

- 沿用全域派工順序與現有上限，不另設權重或保留額度。僅在沒有未結案 claim、未完成 git 操作及存留 worktree 時允許移除 repo，保留歷史資料。最終核准拒絕時結案，其他問題的拒絕語意另案處理。
- 直接部署線上增減 repo 的步驟見下節。權重配置、每 repo 授權範本管理可後續處理。跨 repo 的單一 claim、跨主機執行與分散式狀態不在本次範圍。

## T8 線上新增與移除 repo

**daemon 與 Core 各自在下一輪重讀 repo 清單，服務持續執行。** 限 Linux 同 UID 受管直接部署。`daemon.json` 仍是唯一登記來源，無須新增資料表、常駐程序或控制通道。第一個 PR 交付重讀、`add` 與 `list`，第二個 PR 交付 `remove` 及移除後的驗證。

| 作法 | 對執行中 job 的影響 |
| --- | --- |
| 快速重啟 | 彩排的 0.618 秒是排空後服務停止至再啟動的時間。[restart](../../scripts/container/thala-ctl.d/up.sh) 先走 [down](../../scripts/container/thala-ctl.d/down.sh)，有 job 或待完成的 git 操作就拒絕。[wrapper](../../crates/thala-daemon/src/platform/unix.rs) 用 `setsid()` 建立新 session，仍在原 cgroup。[unit](../../scripts/direct/user-unit.py) 的 `KillMode=control-group` 會連它一起停止。若要保住 job，還得改程序管理與停止後的清理。 |
| 只重讀登記 | [daemon](../../crates/thala-daemon/src/bin/thala-daemon.rs) 每輪、[Core](../../crates/thala-daemon/src/core_loop.rs) 每個 tick 開頭檢查設定檔，換檔才重讀。首次轉清單時，Core 從啟動時快取的單一 `GitCli` 切換到現有每輪依清單開啟 checkout 的流程。原 wrapper、SQLite 連線、派工順序與全域額度都保留。 |

### 指令與生效時點

- `thala-ctl repo add --repo ID [--target-branch BRANCH] <來源>` 先用現有[設定檢查](../../crates/thala-daemon/src/config.rs)核對識別、路徑、分支及物件庫隔離。沿用 [seed-repo](../../scripts/container/thala-ctl.d/seed-repo.py) 在同檔案系統的私有暫存目錄種入，只處理新 repo。可用 `--forge-config FILE` 帶入單一 `forge` 物件。比對來源 HEAD、分支 refs、指定目標並通過 `git fsck` 後，才將 checkout 放到 `git/<repo_id>` 並公布設定。省略目標時沿用 claim 的分支。
- 首次新增依[手冊第 3、4 節](../m7-multi-repo-upgrade.md)核對全部歷史，再把頂層 `repo_id`、`repo_dir`、可選的 `forge` 原值移到第一筆，保留其餘欄位。舊識別為空時，只採用能與原 checkout 核對的唯一非空歷史識別。無歷史須先由管理者明定原識別，歸屬有疑義就保留原設定。原 repo 不搬、不重種、不釘新分支。舊 job 按原登記路徑收取與清理，新 worktree 才走 `.repos/<repo_id>`。
- `thala-ctl repo remove --repo ID` 只取消登記。鎖內核對該 repo 的未結案 claim、未完成 git 操作及存留 worktree（SQLite 登記、Git 清單與實體目錄，含舊路徑，排除主 checkout）。任一存在就列出識別或路徑並拒絕，無法查明也拒絕。保留 checkout 及全部歷史。清單剩一筆仍用清單，拒絕移除最後一筆，以符合非空約束。
- `thala-ctl repo list` 列出每個已登記 repo 的目標分支或「依 claim」、狀態、可否派工與阻擋原因。daemon 與 Core 啟動及登記變動後，分別原子寫入 `daemon-repos.json` 和 `core-repos.json`，只回報已套用的摘要與程序身分。CLI 核對 PID、啟動時間與單例鎖，避免採信前一次執行的回報。既有 `daemon-ready.json` 和 `core-tick.json` 的嚴格格式維持不變。任一方尚未套用的新 repo 顯示「待載入」，兩方均套用後再依服務、派工閘門、checkout 及同步狀態判斷可否派工。實際名額和 budget 仍由派工時檢查。

### 一致性與重試

1. 鎖的順序固定為 **repo 鎖 → 設定目錄鎖 → SQLite**，不需要的步驟可略過。共用 [sync-target 的單一 repo 鎖](https://github.com/hamanpaul/paulsha-thala/pull/170)。移除取該 checkout 的 `.git` 排他鎖，遇到同步未完成就拒絕。派工、啟動與合併沿用非阻塞共享鎖，其他 repo 繼續工作，無須全域 Drain。CLI 限時等鎖，逾時指出正在等的對象。`submit` 只取設定目錄共享鎖再寫 SQLite，不反向取 repo 鎖。
2. 公布設定時才短暫取得設定目錄的排他鎖，避免兩個寫入者互相覆蓋。鎖內重讀原檔、比對起始版本並重查條件，版本已變就重試。`submit` 自核對最新登記到提交完成持有該目錄的共享鎖。送件先完成時移除會看見 claim，移除先完成時送件會被拒絕。種入與查詢來源 refs 都在鎖外。取到 repo 排他鎖後才讀 checkout 的 HEAD 和分支，與本次取得的來源 snapshot 比對，避免等鎖時 Core 剛好完成合併。
3. 沿用 [JSON 原子換檔](../../crates/thala-daemon/src/envelope_io.rs)流程，在設定檔同目錄以原擁有者、`0600` 寫入暫存檔，驗證、同步檔案、`rename`、同步父目錄。換檔前失敗保留原檔。若已放妥 checkout，重跑須核對來源、refs 與完整性才可沿用，衝突不覆寫。以 `rename` 為提交點。換檔後若中斷，重跑先讀現況，已達相同結果即成功，避免回蓋後續變更。
4. 每個程序每輪固定使用一份已驗證設定，只允許登記增減及首次格式轉換。讀取失敗或夾帶全域變更就保留上次有效設定、回報原因並重試。取得 repo 鎖後再核對目前登記，過期的操作留待下一輪，特別防止舊單 repo 模式把新 repo 的 job 送到原 checkout。既有 job 照常收取。
5. `add` 與 `remove` 在建立目錄、種入或備份前，先比對設定檔與兩個程序回報的全域設定摘要，公布前再確認一次。若已有尚未生效的全域變更，拒絕並提示先重啟。新 repo 的 checkout 無法使用時，逐一列出原因，其他 repo 照常派工、收取與合併。
6. 移除後保留歷史查詢，候選 refs 及磁碟回收只走已登記 checkout。重開同一工作項目是再提交 claim，未登記時明確拒絕。若重新加入同一 ID，沿用原 checkout 與歷史，核對來源 HEAD 與分支 refs，列出不符的 ref 及兩端版本，禁止覆寫或重種。

若 checkout 已移入、設定尚未換檔時中斷，上游可能已前進。指令列出 refs 差異與保留路徑。操作者核對後可以保留的 checkout 本身作為來源完成登記，再執行 `sync-target`。兩步分開驗證，不覆寫分岔的提交。

原單 repo 或手動登記的目錄可能無法從 ID 推得。取消登記前，CLI 在設定目錄以 `0600` 原子保存該 ID 的 checkout 路徑，不保存憑證、forge 或目標分支。這份檔案只供重加核對及判斷移除重試，服務僅依 `daemon.json` 運作。若保存後中斷，現有登記優先。若原 checkout 遺失，即使沒有 claim 也不重種。兩個程序尚未都載入刪減後的清單時，`repo list` 另列取消登記待載入的 ID。

### 重讀範圍

| 啟動時持有設定的位置 | 處理方式 |
| --- | --- |
| daemon 主迴圈、Core `run_loop`、單一 `GitCli` | 每輪更新。依 claim 路由派工、啟動、收取、gate、合併、worktree 及 candidate 清理。wrapper 依啟動時的 job 紀錄完成工作。 |
| `schedule::tick_runtime`、磁碟守衛、UID 租約、GitHub | 每輪更新。Core 依該 repo 的 forge 提出觀測請求。已在途的觀測跑完，下一個 forge worker 使用新登記。`github::doctor_entries` 同步更新監控的共用 GitHub 額度。 |
| 判斷服務 | 每輪更新登記所影響的 forge 憑證掃描範圍。provider、代理、定價與凍結價格表依全域設定或 SQLite 運作，與 repo 清單無關。 |
| 排程與盤點、技能、監控、資源及版本 | 訂閱、slot、API budget、模型層級、背景盤點、技能掃描、外連取樣、monitor 端點與 consumer、release、runtime 及停止訊號與 repo 清單無關。監控從 SQLite 與執行中程序的回報讀狀態。 |

### 首次轉換與退版

首次換檔前在同目錄保存原始 `daemon.json`，權限 `0600`，不覆寫既有備份。**只換設定檔尚未改動 SQLite。從第一筆舊版無法解讀的寫入起，退版就需要轉換前同一時間點的完整備份。** [Core 登記 gate](../../crates/thala-daemon/src/core_loop.rs) 時，[store](../../crates/thala-store/src/write.rs) 會沿用舊版同內容的 revision，但 alpha 的新 gate 或新 revision 已會用 [repo 限定鍵](../../crates/thala-store/src/facts/gate_scope.rs)。因此即使 beta 尚無 claim，首次轉換的下一輪也可能越過界線。第二個 repo 的 claim 或清單專用的 worktree、forge 狀態同樣不能交給舊版。命令在換檔前警告，無法證明尚無此類寫入就按手冊完整還原。

### 驗收

第一個 PR 用自動化測試讓 alpha 的 job 跨過首次新增 beta，確認原 job 只收取一次並合併、beta 能派工，GitHub 觀測能讀到新增的 forge。涵蓋退版界線、備份、等鎖逾時、並行送件、未生效的全域變更、損壞 checkout 隔離與中斷重跑。

第二個 PR 逐一測試移除阻擋原因與並行送件。只剩已結案 claim 時移除並重啟，檢查 `doctor --strict`、`status`、`admin check-config`、候選 refs、磁碟回收和多輪日誌，驗證拒絕重開與同 ID 重新加入。兩個 PR 各以隔離 instance 的真實服務核對操作期間 daemon 與 Core 未重啟，原 checkout 和歷史仍在。手冊以新指令為主，離線操作移至備援章節。
