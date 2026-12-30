# M7／M8 開發順序

## 摘要

本表以 2026-12-26 事實表為基準；open 86、partial 29、unclear 8、fixed 12、decided 1。
狀態是盤點項目數，不是獨立 issue 數；重複項目仍各計一次。
先處理結案卡住、白做與偶發檢查失敗，再處理多 repo；可減少工作浪費並建立後續基礎。
盤點時有 8 題需要 owner 裁決。2026-12-30 已確定先做多 repo，以下保留盤點時的數量。
單主機、同帳號直接部署，最多四張並行；merge queue 依序合併，每張 integration 約 15～45 分鐘。
本文只整理，不變更規格。第一批每張 workflow 為 `satisfy_until_done`，budget 沿用預設。
每張的 plan 都須為每條 machine gate 驗收新增持久自動化測試；使用暫存目錄、暫存資料庫及合成資料。

## 需要 owner 裁決

| 題目 | 選項、影響與建議 |
|---|---|
| A 重試用盡（#36、#60） | 維持撤回或修訂授權：保留既有界線但需人工介入；允許重置：可繼續但須定義上限及重複回答；預授權備用模型：減少等待，但增加授權與預算分段。建議先維持現有出口，再明確設計預授權備援；現有重試計數不會依 decision 重置。R101-C 已刻意移除無效問題，並非已提供重置。 |
| B #38 無變更 | 接受每次仍計一次 build 重試並關閉：保留上限但消耗重試；改計 gate 重跑：更貼近暫時性失敗，但須重新定義計數。建議接受現有取捨，負載資訊併 #24。 |
| C M7 主線 | 先多 repo：解除多專案限制；先 Windows 端到端：較早確認跨平台；先 JEV 資格：較早取得合格自動判斷。已決定先做多 repo，以同帳號直接部署為先。 |
| D 受控主機多 UID 與直接部署隔離重驗 | 不做：節省維護但不提供新增隔離證據；重驗既有部署：確認現有隔離；另擴充多 UID：支援更多使用方式但範圍更大。建議先確認使用需求，有需求再排重驗及擴充。 |
| E 受管 repo 自動推送 GitHub | 維持人工推送：控制授權但需操作；自動推送：減少操作但需憑證、授權與失敗復原。建議維持人工，直到有明確需求。 |
| F 範圍外失敗 | 阻擋並交主 agent：避免掩蓋失敗但可能停滯；記錄證據並分流：可釐清責任，但須定義處置與 gate 的關係。建議記錄並交主 agent 判斷，不放寬既有 gate。 |
| G 量測與測試工具精簡評估 | 暫緩：保留現狀但維護成本不明；先做評估報告再裁剪：可辨識過度設計，但需要投入。建議先做有界評估，不預設刪除。 |
| H #48～#59 的跨 repo 交付、媒體、實體裝置及敏感資料 | 維持 M7 之後：保護主線但功能延後；提前：回應需求但排擠 M7。建議維持規格 §9.3 的排序，直到有具體需求。 |

## 第一批

並行欄只列主要檔案不重疊的其他張；實際派工仍須檢查測試及共同檔案。沒有列出的組合應先協調。所有依賴完成後才可派工。

### 1. #93

目標：最終核准回答 reject 後結案並釋放 merge queue。來源 issue：#93。主要檔案（相對 `crates/`，scripts、docker 除外）：thala-domain/src/decision.rs、thala-domain/src/next_step.rs、thala-daemon/src/core_loop.rs。不做：不改 approve 語意。依賴：無。規模：M。workflow：`satisfy_until_done`；budget：預設。可並行：第 4、8、9、10、11、12 張。

驗收：
- reject 寫入結案紀錄。
- 下一張可進 merge queue。

### 2. #134

目標：所有 finding dismissed 時詢問主 agent。來源 issue：#134。主要檔案（相對 `crates/`，scripts、docker 除外）：thala-domain/src/next_step.rs。不做：不自行重開已 dismissed finding。依賴：無。規模：M。workflow：`satisfy_until_done`；budget：預設。可並行：第 4、6、8、9、10、11、12 張。

驗收：
- 全部 dismissed 時提出可回答問題。
- 仍有有效 finding 時維持既有處理。

### 3. #46、118

目標：builder 結構化回報規格衝突或無法以檔案變更滿足的 finding。來源 issue：#46、118。主要檔案（相對 `crates/`，scripts、docker 除外）：thala-daemon/src/prompt_contract.rs、thala-daemon/src/harvest.rs、thala-domain/src/next_step.rs、thala-domain/src/decision.rs。不做：不修改規格或將 commit 訊息視為檔案變更。依賴：無。規模：M。workflow：`satisfy_until_done`；budget：預設。可並行：第 6、8、9、10、12 張。

第 3 張只處理 blocker 回報。#46 尚無前置可行性調查 stage；#118 的審查範圍尚未排除 commit 訊息，candidate 身分也不含 commit metadata（`crates/thala-domain/src/candidate.rs`）。這些事項留待後續處理或裁決，第 3 張完成不代表兩張 issue 全部完成。

驗收：
- 兩種阻塞均可結構化回報並交主 agent。
- 不耗盡重試。
- 一般修復仍可進行。

### 4. #133

目標：計畫採納與收取使用同一版授權。來源 issue：#133。主要檔案（相對 `crates/`，scripts、docker 除外）：thala-daemon/src/harvest.rs、thala-store 的 validate_plan_for_adoption_tx。不做：不放寬授權檢查。依賴：無。規模：M。workflow：`satisfy_until_done`；budget：預設。可並行：第 1、2、5、6、7、8、9、10、12 張。

驗收：
- 授權變更競態不會採納不一致計畫。
- 一致版本正常採納。

### 5. #97

目標：git 暫時失敗時不建立多餘 attempt。來源 issue：#97。主要檔案（相對 `crates/`，scripts、docker 除外）：thala-daemon/src/core_loop.rs、thala-domain/src/next_step.rs。不做：不改一般 git 失敗語意。依賴：無。規模：M。workflow：`satisfy_until_done`；budget：預設。可並行：第 4、8、9、10、11、12 張。

驗收：
- 先重現並定位根因。
- 暫時失敗不建立多餘 attempt。
- 測明未啟動 attempt 是否計入重試並驗證恢復。

### 6. #130

目標：冷卻不再記成額度用盡。來源 issue：#130。主要檔案（相對 `crates/`，scripts、docker 除外）：thala-daemon/src/core_loop.rs。不做：不更改實際額度。依賴：無。規模：M。workflow：`satisfy_until_done`；budget：預設。可並行：第 2、3、4、7、8、9、10、11、12 張。

驗收：
- 冷卻與額度耗盡狀態可區分。
- 冷卻結束可恢復判斷。

### 7. #131

目標：額度恢復後模型可再次選用。來源 issue：#131。主要檔案（相對 `crates/`，scripts、docker 除外）：thala-domain/src/next_step.rs。不做：不提前啟用排程策略。依賴：無。規模：M。workflow：`satisfy_until_done`；budget：預設。可並行：第 4、6、8、9、10、11、12 張。

驗收：
- 額度恢復後可重新選中。
- 仍耗盡時不選用。

### 8. #135

目標：agent job 執行期間回收孤兒程序。來源 issue：#135。主要檔案（相對 `crates/`，scripts、docker 除外）：thala-daemon/src/wrapper.rs。不做：不終止仍屬於有效 job 的程序。依賴：無。規模：M。workflow：`satisfy_until_done`；budget：預設。可並行：第 1、2、3、4、5、6、7、9、10、12 張。

驗收：
- 孤兒在 job 執行期間被回收。
- 有效程序不被誤殺。

### 9. #8

目標：磁碟量測失敗視為低水位。來源 issue：#8。主要檔案（相對 `crates/`，scripts、docker 除外）：scripts/container/thala-ctl.d/disk-guard.sh、scripts/container/thala-ctl.d/doctor.sh、thala-daemon/tests/wp4b_scripts.rs。不做：不把量測失敗當成正常空間。依賴：無。規模：M。workflow：`satisfy_until_done`；budget：預設。可並行：第 1、2、3、4、5、6、7、8、10、11、12 張。

驗收：
- 量不到時 FAILED／4 並開啟 drain。
- doctor 顯示 avail=unknown。
- 以新 helper 覆蓋回歸。

### 10. #141、142、143

目標：修正三項測試與 gate 涵蓋。來源 issue：#141、142、143。主要檔案（相對 `crates/`，scripts、docker 除外）：thala-store/tests/m5_chd12.rs、thala-daemon/src/installer/cortex_writers_tests.rs、docker/tests/wp4a2-regressions.py、scripts/gates.sh。不做：不弱化既有檢查。依賴：無。規模：S。workflow：`satisfy_until_done`；budget：預設。可並行：第 1、2、3、4、5、6、7、8、9、11、12 張。

驗收：
- 三項各有可執行回歸。
- gate 確實涵蓋 wp4a2 regression。

### 11. #68

目標：大型 repo baseline 上限與失敗原因。來源 issue：#68。主要檔案（相對 `crates/`，scripts、docker 除外）：thala-daemon/src/envelope_io.rs、thala-daemon/src/wrapper.rs、thala-daemon/src/gate_runner.rs、thala-daemon/src/harvest.rs。不做：不無限制放大所有輸入。依賴：無。規模：M。workflow：`satisfy_until_done`；budget：預設。可並行：第 1、2、5、6、7、9、10、12 張。

驗收：
- baseline 專用上限或格式由三處共用。
- measurement 失敗造成 BuildId mismatch 不重試。
- status／doctor 顯示原因。

### 12. #139

目標：取消結案後正確顯示 status。來源 issue：#139。主要檔案（相對 `crates/`，scripts、docker 除外）：thala-daemon/src/monitor/server.rs、thala-store/src/facts.rs。不做：不改結案決策。依賴：無。規模：S。workflow：`satisfy_until_done`；budget：預設。可並行：第 1、2、3、4、5、6、7、8、9、10、11 張。

驗收：
- 取消結案的狀態正確顯示。
- 其他結案狀態不受影響。

#130 與 #131 都完成後，才可啟用排程策略。

## 第二批：多 repo（#66）

依[多 repo 設計](plans/m7-multi-repo-plan.md)分五步驗收。直接部署升級和退回請見[加入第二個 repo](m7-multi-repo-upgrade.md)。各步均須提供持久自動化驗收。

1. 目標：建立 repo 清單設定與單 repo 升級路徑。主要檔案：`crates/thala-daemon/src/config.rs`、`crates/thala-daemon/src/cli.rs`。依賴：無。驗收：舊設定可升級且保留目標；多 repo 設定可辨識且拒絕重複識別。
2. 目標：建立 `/git/<repo_id>` 布局與 repo 專屬 worktree。主要檔案：`crates/thala-daemon/src/worktree.rs`、`scripts/container/thala-ctl.d/common.sh`。依賴：1。驗收：兩 repo 路徑隔離；升級後既有 repo 可使用。
3. 目標：每 repo 設置 merge queue、gate 與 forge。主要檔案：`crates/thala-store/src/merge_queue.rs`、`crates/thala-daemon/src/core_loop.rs`。依賴：1、2。驗收：兩個 queue 互不干擾且各自依序合併；各 repo 使用自己的 gate／forge 設定。
4. 目標：跨 repo 共用全域 agent、quota 與 budget。主要檔案：`crates/thala-daemon/src/core_loop.rs`、`crates/thala-domain/src/resource.rs`、`crates/thala-domain/src/budget.rs`。依賴：3。驗收：兩 repo 可並行；共享額度及 budget 不超支；單一 Core／SQLite 保持權威。
5. 目標：驗證升級與跨 repo 完整流程。主要檔案：`crates/thala-daemon/tests`。依賴：4。驗收：由單 repo 升級後兩 repo 的 claim 和 queue 互不干擾；共享額度與 budget 在並行及重啟後正確。

## M7、M8 現況

狀態沿用事實表：open 未完成、partial 部分完成、unclear 待釐清、fixed 已完成、decided 已裁決。

| 範圍或出關條件 | 狀態與剩餘工作 |
|---|---|
| M7 多 repo 與 merge queue | 同 UID 直接部署支援各 repo 的路徑、gate、forge 與 merge queue。容器維持單 repo。 |
| Windows 完整端到端 qualification | partial；缺 daemon 啟動、派工、收取的完整 e2e。 |
| JEV 各判斷點 qualification、auto-adopt、持續 audit 與硬／軟降級 | partial；資格仍靠手動授權，缺持續稽核及降級。 |
| Hippo 深化、research／A→B production | open；整項未開始。 |
| workflow decomposition、nested、generate/select、tournament、quorum、any-of | partial；FanIn 只有 AllOf，缺 quorum、any-of，decomposition 未見。 |
| 完整 budget／root-cost analytics | partial；缺完整分析及跨 root 查詢。 |
| PatchMUD model evidence production use | open；只有列舉值，缺匯入、儲存與選模。 |
| Copilot 與其他 provider | partial；新增 provider 並完成各自 C5／C6 資格。 |
| container hardening、自我升級 | partial；Thala 自行升級及加固未完成。 |
| 受控主機多 UID | unclear；是否有需求待 owner 裁決。 |
| paulshaclaw／monitor 深化 | partial；深化項目未定義，寫入類整合不做。 |
| M7 出關：多 repo 互不干擾，共享 global agent／quota／budget | 直接部署見 `m7_repo_queue`、`m7_repo_resources`、`m7_repo_fairness` 和 `m7_repo_upgrade` 測試。 |
| M7 出關：每個 JEV 判斷點獨立 qualification 與持續 audit | open；逐點建立資格與稽核。 |
| M7 出關：所有新 provider 通過 C5／C6 | unclear；新增 provider 時才能判定。 |
| M7 出關：C1～C9 持續 regression green | partial；穩定全綠，root 測試被 skip 部分需單測。 |
| M7 限制 | fixed；不做 distributed Core、leader election、shared DB 或第二套 runtime state machine。 |
| M8 遠端 job 與 candidate 傳遞 | open；整項未開始。 |
| M8 host×agent/model 可用性、額度 snapshot、remote cost | open；加入 host 維度與遠端成本對帳。 |
| M8 C5 selection parity、C6 fault isolation、C8 reattach | open；延伸至跨主機。 |
| M8 單一 Core／SQLite claim authority | open；遠端尚未實作，尚不能驗證。 |
| M8 出關：斷線、restart、duplicate、late result、cancel 失聯不破壞 claim | open；補遠端情境與測試。 |
| M8 出關：遠端不得換 model、改授權或 claim state | open；設計遠端協定約束並測試。 |
| M8 出關：remote quota／cost 與本地 budget 對帳 | open；完成遠端結算與對帳。 |
| M8 限制 | fixed；不做 distributed DB、multi-master、peer scheduling、leader election。 |

## 其餘待辦

每列狀態、規模與剩餘工作依事實表；「一起」指出重複或相關工作。第一批及 M7／M8 已列者不重複排程。

| 主題／編號 | 狀態、規模、剩餘工作；重複或一起做 |
|---|---|
| 控制流程 #36 | open M；重試計數不依 decision 重置，出口待 A；一起 #60。 |
| 控制流程 #38 | partial S；無變更仍計 build 重試，待 B 接受後關閉；負載併 #24。 |
| 控制流程 #60 | open L；缺預授權 fallback、預算分段與報表區分，RetryExhausted 無可行選項；一起 #36。 |
| 控制流程 #26 | open L；收斂規則、超限 medium 帳本、檢查放寬斷言、planner 規則衝突均未做。 |
| 控制流程 #132 | open M；pi 預算預留取代自身 job 仍成立；一起 #130、#131。 |
| 控制流程 builder 回報 plan 或 spec 有問題 | open M；缺結構化回報及退回規劃；重複 #46，併第一批第 3 張。 |
| 控制流程 偵測原地打轉 | partial M；缺依輸出或 diff 重複判定，只有限於衝突修補及次數上限。 |
| 控制流程 修 bug 類 plan 根因欄位 | open M；Plan schema、planner 契約及審查須增加根因欄位。 |
| 控制流程 修訂 spec 後無限重新規劃 | unclear S；實測 plan 失效至重新規劃是否有界。 |
| 控制流程 無變更卻回報完成 | partial S；首次空 commit 不攔，理由不具體且不帶進下次 prompt。 |
| 控制流程 reviewer 要求審查後才產生的 gate 證據 | unclear M；實測死結，決定不要求或 Core 補跑 gate。 |
| 控制流程 最終核准 reject 不結案 | open M；寫入 Closure::Reject 並釋放 queue；重複 #93。 |
| 控制流程 candidate 修改規格原則或放寬 lint、gate | partial M；缺原則條文與 lint 變更偵測及升級主 agent。 |
| CLI #7 | open S；restore-backup 結論移 stdout 第一行，用法錯誤 FAILED／2，更新測試並確認 F-CTL2。 |
| CLI #9 | open S；第二行診斷區分開啟、JSON 與內容錯誤並補測試。 |
| CLI #10 | open M；失敗刪除本次 generation，只保留有 .complete 者並保護 current。 |
| CLI #12 | open S；CLI 加 previous_registered／previous_hint，wire 不變並測兩情況；一起 #13。 |
| CLI #13 | open M；consider_image 依 symlink、DB current、None 決定來源，禁止 from==to 並測三情況；一起 #12。 |
| CLI #14 | open M；增加 WriteLockTimeout、映射訊息並排除 storage_fault；一起 #15、#16。 |
| CLI #15 | open S；三種維護／schema 錯誤映射具體訊息與退出碼 4，補測試及 skill 表；一起 #14。 |
| CLI #16 | open L；tick 外步驟同一觀察點，儲存故障上閂退避，其他重試，補 ENOSPC 整合測試。 |
| CLI #19 | open S；每 claim 每訊息去重，結案或恢復時清除。 |
| CLI #20 | open S；metadata 限一般檔與 4 MiB，以限額加一讀取，錯誤退出 2，測四呼叫點。 |
| 部署 #121 | 同 UID 直接部署已支援 [sync-target](m7-multi-repo-upgrade.md#sync-target)，含未結案 claim 與 gate revision 測試。容器維持手動同步。 |
| 驗證 #17 | partial M；補 test-support clippy、windows-test-support、crash-points gate，對齊註解並測 CI／gates 命令一致；一起 #42。 |
| 驗證 #18 | open M；scan-final 接收 host 輸出位元組，在容器比對 seen-values，限制大小並 fail-closed。 |
| 驗證 #22 | open L；實作資源 slot 申請、每使用者上限、容器計入及分段持有；一起 #23、#24。 |
| 驗證 #23 | open L；實作安靜時段握手、暫停派新 job 及非人為介入原因分類；一起 #22。 |
| 驗證 #24 | open M；gate 證據附負載、低負載重跑規則及高負載失敗清單；一起 #38。 |
| 驗證 #27 | partial L；容器等效環境全量掃描、自我熱升級 e2e fixture、裁決 ship gate 是否啟用 test-support；一起 #28。 |
| 驗證 #28 | open M；RC 清單納入容器 gate 全量零失敗並綁 source commit、新平台預演及真 harness claim Done 證據；一起 #27。 |
| 驗證 #42 | partial S；CI 加 Python gate 或 Rust 包裝，檢查所有 docker regression 被涵蓋；一起 #17。 |
| 驗證 #61 | partial M；F-CT6 仍跑整套 host，doctor strict 對存活 job 不可讀目錄仍拒絕，F-C6S5／F-C8B1 原因未明；UID 掃描已修。 |
| 驗證 job git 變數繼承 | partial S；gate 子程序與夾具統一清除 GIT_DIR、GIT_INDEX_FILE 等。 |
| 驗證 CI 時序測試 | partial M；其餘牆鐘測試改注入時鐘。 |
| 驗證 CI 建立可執行檔後立刻執行 | partial S；其餘自行寫腳本的夾具統一重試。 |
| 驗證 CI 命令列判斷替身行程競態 | partial S；逐一檢查其餘 /proc cmdline 身分測試。 |
| 驗證 CI Windows 時序上限 | unclear S；先查 Windows 失敗紀錄。 |
| 驗證 CI runner 映像漂移 | partial S；其餘 job 未釘版本。 |
| 驗證 CI 外部套件來源失敗 | partial S；CI 暫時性錯誤未重試；一起 image 建置重試。 |
| 驗證 CI 測試全域鎖 | open M；每測試使用獨立目錄與埠以移除全域鎖。 |
| 營運 #30 | open S；撰寫新增 harness／model 的評估、image、憑證、discovery、授權、移除及已知問題七節 runbook。 |
| 營運 #39 | open L；新增沖銷類別、owner 簽註與證據、0008 migration，報表列原始與扣除數及逐筆證據。 |
| 營運 #45 | open S；排除啟動前既有 flow 的 DESTROY 或判定端排除並揭露筆數。 |
| 營運 #47 | open M；以 CLI request_id 建獨立 op→request 收據，不改 schema，讓重送共同辨識。 |
| 營運 #67 | open M；決定慢 DNS 策略、統一 preflight 與 daemon 判定，逾時指出步驟。 |
| 營運 #98 | open M；決定租用 UID 是否設 per-UID RLIMIT_NPROC，目前只是設計風險；與多 repo 一起評估。 |
| 營運 #106 | 已處理[結案後的收尾](performance.md#結案後的收尾)。Core 篩選待處理的 ref 與分支，daemon 按 repo 盤點。 |
| 營運 #185 | 寫入後首次重讀 runtime 觀測的成本隨 snapshot 筆數增加，另案追蹤。 |
| 營運 #119 | open S；容器前置 .thala-bin，或依裁決更新規格／README 並由 check-config 提示。 |
| 營運 #122 | open M；依 O-10 有條件回寫或提示 sync-creds，補部署指引。 |
| 營運 #123 | open S；Claude 解析 Bash 讀取與 tool_result，無法解析設 incomplete，補 prompt 與測試。 |
| 營運 #136 | open S；安裝時等待 daemon 就緒，現況仍成立。 |
| 營運 #137 | open M；提示已安裝 daemon 設定與新版差異，現況仍成立。 |
| 營運 #138 | open S；daemon 停止時回傳非零狀態，現況仍成立。 |
| 營運 #140 | open M；處理同 UID 部署的 GitHub 查詢，現況仍成立。 |
| 營運 Core tick 耗時 | partial L。每個未結案 claim 每輪仍完整載入推導，尚未略過未變的 claim。 |
| 營運 idle 與同 stage 過久 | open M；新增停留門檻、告警及 doctor／view 呈現。 |
| 營運 子 claim 等待父整合告警 | open S；新增等待起點、門檻及告警。 |
| 營運 CHANGELOG 並行衝突 | partial S；CLAUDE.md 仍要求同步修改 Unreleased，與片段機制衝突；刪除兩條要求需另行處理。 |
| 量測 pair-run 自動化 | partial M；缺批次及自動配對排程。 |
| 量測 修訂 spec 命令分類 | open S；加入 revise-spec／revise-authorization，銜接核准 spec 變更回答。 |
| 量測 取樣工具自我測試 | unclear S；確認是執行期自檢或更多測試。 |
| 量測 判斷服務四個相鄰缺陷 | unclear M；回查 m6-backlog 原文。 |
| 量測 成本、重工及介入後續 | unclear M；需要明確後續清單。 |
| 量測與測試工具精簡評估 | open L；評估報告及裁剪過度設計；待 G 裁決。 |
| 量測 範圍外失敗處置 | open M；定義規則並接入 gate 與 plan；待 F 裁決。 |
| 部署 UID 隔離直接部署完整重驗 | open L；system unit、a3uidexcl-b3x、A6 UID 矩陣、UID 彩排與 root 啟動器；待 D 裁決。 |
| 部署 判斷服務直接部署接線 A2-4 | partial M；直接部署接線、非預設來源與快取、掃描範圍未驗證。 |
| 部署 Container Docker 探測失敗停派 a3dockerct | open S；探測失敗關閉 DockerApiReachable gate。 |
| 部署 同 UID Docker API 加固 | open L；專屬帳號或代理，以及 consumer 對端身分授權。 |
| 部署 遠端主機對接 API | open L；契約與實作未開始；一起 M8。 |
| 部署 serialwrap 試點 | open M；整個試點未開始。 |
| 部署 受管 repo 自動推送 GitHub | open L；設計並實作 forge 推送與授權；待 E 裁決。 |
| 驗證 本機驗證正式入口與 preflight 輸出 | partial S；gates 未指定正式入口，另一 repo 的 preflight 不保存輸出。 |
| 驗證 image 建置外部來源重試 | partial S；補 build 層級暫時性錯誤重試；一起 CI 外部套件來源。 |
| M6 移至 M7 實戰表現選模 | 待盤點，暫估 M（須釐清證據與選模範圍）；依實戰證據選模，與 M7 JEV 資格一起做。 |
| M6 移至 M7 暫時授權到期 | 待盤點，暫估 M（須釐清事件與授權語意）；補額度恢復與指定事件到期。 |
| M6 移至 M7 claude 週額度守門線 | [策略檔](scheduling-policy.md)已調整為 95%。既有安裝需另行切換策略。 |
| M6 移至 M7 啟用排程策略 | 待盤點，暫估 M（須釐清策略與驗證範圍）；先完成 #130、#131 再啟用。 |
| 後續 #48 | open L；規格 §9.3 列為 M7 之後，未開始；一起待 H 裁決。 |
| 後續 #49 | open L；規格 §9.3 列為 M7 之後，未開始；一起待 H 裁決。 |
| 後續 #50 | open L；規格 §9.3 列為 M7 之後，未開始；一起待 H 裁決。 |
| 後續 #51 | open L；規格 §9.3 列為 M7 之後，未開始；一起待 H 裁決。 |
| 後續 #52 | open L；規格 §9.3 列為 M7 之後，未開始；一起待 H 裁決。 |
| 後續 #53 | open L；規格 §9.3 列為 M7 之後，未開始；一起待 H 裁決。 |
| 後續 #54 | open L；規格 §9.3 列為 M7 之後，未開始；一起待 H 裁決。 |
| 後續 #55 | open L；規格 §9.3 列為 M7 之後，未開始；一起待 H 裁決。 |
| 後續 #57 | open L；規格 §9.3 列為 M7 之後，未開始；一起待 H 裁決。 |
| 後續 #58 | open L；規格 §9.3 列為 M7 之後，未開始；一起待 H 裁決。 |
| 後續 #59 | open L；規格 §9.3 列為 M7 之後，未開始；一起待 H 裁決。 |

#69 是事故紀錄，不是工作項目；#145 是 M6 移至 M7 的總表，具體項目已列於本節及現況表。

## 建議關閉的 issue

| issue | 狀態、程式位置與理由 |
|---|---|
| #35 | fixed S；`crates/thala-daemon/src/harvest.rs:2126` 的 `fill_gate_findings` 寫入失敗測試名及 panic 首行，`crates/thala-daemon/src/prompt_contract.rs:329` 使用語意審查契約；F-CHD12 登記方式文件未逐項確認。 |
| #37 | fixed L；`crates/thala-daemon/src/worktree.rs`、`layout.rs`、`harvest.rs` 已涵蓋修正；彩排與 upgrade-image 等營運步驟不能從程式確認，B、D 未逐行核對。 |
| #40 | fixed S；`crates/thala-daemon/src/harvest.rs:1034` 沿用相同 tree 與 base 的 candidate 並收結 job，`crates/thala-domain/src/next_step.rs` 計重試。 |
| #41 | fixed S；`crates/thala-domain/src/decision.rs:301` 的 ApproveSpecChange 可用 Disposition 回答；雖無新 spec 修訂流程，已有可行出口。 |
| #109 | decided S；owner 已決定不在 image 安裝 mingw，Windows 交叉檢查由本機與 CI 執行；位置 `docker/Dockerfile`、`.github/workflows/tests.yml`。 |
| #129、#144、#148 | fixed S；2026-12-26 合併的 claim 已處理，相關位置分別為 `crates/thala-daemon/tests/m5_fault_gate_scripts.rs`、`crates/thala-domain/src/intervention.rs`、`crates/thala-daemon/src/discovery.rs`。 |

其他已完成事項不排入待辦：外連擷取停止路徑（fixed S，`scripts/container/thala-ctl.d/egress-capture.sh:413` 讀取子行程結果檔）；ship 衝突修補迴圈（fixed S，`crates/thala-domain/src/next_step.rs:5394` 限制無變更次數）；release fixture schema 版本（fixed S，`crates/thala-store/src/migrate.rs:22` 由最後正式 migration 推導，仍有 fixture 名稱尾數判斷，需留意）。
