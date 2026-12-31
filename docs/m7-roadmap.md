# M7／M8 開發順序

M7 的第一項是多 repo，已隨 0.0.4 發版。這裡只列還沒做完的事，已完成的項目見 [CHANGELOG](../CHANGELOG.md)。狀態核對到 2026-12-31，之後以 GitHub issues 為準。

- open 未完成，partial 部分完成，unclear 待釐清，fixed 已完成。
- S、M、L 是估計規模。
- 每個 plan 都要為 machine gate 驗收新增持久的自動化測試。

## 需要 owner 裁決

| 題目 | 選項、影響與建議 |
|---|---|
| A 重試用盡（#36、#60） | 維持撤回或修訂授權：保留既有界線但需人工介入；允許重置：可繼續但須定義上限及重複回答；預授權備用模型：減少等待，但增加授權與預算分段。建議先維持現有出口，再明確設計預授權備援；現有重試計數不會依 decision 重置。R101-C 已刻意移除無效問題，並非已提供重置。 |
| D 受控主機多 UID 與直接部署隔離重驗 | 不做：節省維護但不提供新增隔離證據；重驗既有部署：確認現有隔離；另擴充多 UID：支援更多使用方式但範圍更大。建議先確認使用需求，有需求再排重驗及擴充。 |
| E 受管 repo 自動推送 GitHub | 維持人工推送：控制授權但需操作；自動推送：減少操作但需憑證、授權與失敗復原。建議維持人工，直到有明確需求。 |
| F 範圍外失敗 | 阻擋並交主 agent：避免掩蓋失敗但可能停滯；記錄證據並分流：可釐清責任，但須定義處置與 gate 的關係。建議記錄並交主 agent 判斷，不放寬既有 gate。 |
| G 量測與測試工具精簡評估 | 暫緩：保留現狀但維護成本不明；先做評估報告再裁剪：可辨識過度設計，但需要投入。建議先做有界評估，不預設刪除。 |
| H #48～#59 的跨 repo 交付、媒體、實體裝置及敏感資料 | 維持 M7 之後：保護主線但功能延後；提前：回應需求但排擠 M7。建議維持規格 §9.3 的排序，直到有具體需求。 |

## M7、M8 現況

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

「一起」指出重複或相關工作，上表已列者不重複。

| 主題／編號 | 狀態、規模、剩餘工作；重複或一起做 |
|---|---|
| 控制流程 #36 | open M；重試計數不依 decision 重置，出口待 A；一起 #60。 |
| 控制流程 #60 | open L；缺預授權 fallback、預算分段與報表區分，RetryExhausted 無可行選項；一起 #36。 |
| 控制流程 #26 | open L；收斂規則、超限 medium 帳本、檢查放寬斷言、planner 規則衝突均未做。 |
| 控制流程 #46 | partial；builder 已能回報 spec 衝突，缺前置可行性調查與退回規劃。 |
| 控制流程 #118 | open；審查只要求改 commit 訊息時仍形成不了新 candidate。 |
| 控制流程 #189 | open；主 agent 的裁定傳不到 builder，修訂 spec 後會反覆規劃。 |
| 控制流程 偵測原地打轉 | partial M；缺依輸出或 diff 重複判定，只有限於衝突修補及次數上限。 |
| 控制流程 修 bug 類 plan 根因欄位 | open M；Plan schema、planner 契約及審查須增加根因欄位。 |
| 控制流程 修訂 spec 後無限重新規劃 | unclear S；實測 plan 失效至重新規劃是否有界。 |
| 控制流程 無變更卻回報完成 | partial S；首次空 commit 不攔，理由不具體且不帶進下次 prompt。 |
| 控制流程 reviewer 要求審查後才產生的 gate 證據 | unclear M；實測死結，決定不要求或 Core 補跑 gate。 |
| 控制流程 candidate 修改規格原則或放寬 lint、gate | partial M；缺原則條文與 lint 變更偵測及升級主 agent。 |
| CLI #7 | open S；restore-backup 結論移 stdout 第一行，用法錯誤 FAILED／2，更新測試並確認 F-CTL2。 |
| CLI #10 | open M；失敗刪除本次 generation，只保留有 .complete 者並保護 current。 |
| CLI #12 | open S；CLI 加 previous_registered／previous_hint，wire 不變並測兩情況；一起 #13。 |
| CLI #13 | open M；consider_image 依 symlink、DB current、None 決定來源，禁止 from==to 並測三情況；一起 #12。 |
| CLI #14 | open M；增加 WriteLockTimeout、映射訊息並排除 storage_fault；一起 #16。 |
| CLI #16 | open L；tick 外步驟同一觀察點，儲存故障上閂退避，其他重試，補 ENOSPC 整合測試。 |
| CLI #20 | open S；metadata 限一般檔與 4 MiB，以限額加一讀取，錯誤退出 2，測四呼叫點。 |
| 驗證 #17 | partial M；補 test-support clippy、windows-test-support、crash-points gate，對齊註解並測 CI／gates 命令一致；一起 #42。 |
| 驗證 #18 | open M；scan-final 接收 host 輸出位元組，在容器比對 seen-values，限制大小並 fail-closed。 |
| 驗證 #22 | open L；實作資源 slot 申請、每使用者上限、容器計入及分段持有；一起 #23、#24。 |
| 驗證 #23 | open L；實作安靜時段握手、暫停派新 job 及非人為介入原因分類；一起 #22。 |
| 驗證 #24 | open M；gate 證據附負載、低負載重跑規則及高負載失敗清單。 |
| 驗證 #27 | partial L；容器等效環境全量掃描、自我熱升級 e2e fixture、裁決 ship gate 是否啟用 test-support；一起 #28。 |
| 驗證 #28 | open M；RC 清單納入容器 gate 全量零失敗並綁 source commit、新平台預演及真 harness claim Done 證據；一起 #27。 |
| 驗證 #42 | partial S；CI 加 Python gate 或 Rust 包裝，檢查所有 docker regression 被涵蓋；一起 #17。 |
| 驗證 #61 | partial M；F-CT6 仍跑整套 host，doctor strict 對存活 job 不可讀目錄仍拒絕，F-C6S5／F-C8B1 原因未明；UID 掃描已修。 |
| 驗證 #156、#158 | open；磁碟變慢時的偶發失敗，以及三個測試小項目。 |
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
| 營運 #185 | 寫入後首次重讀 runtime 觀測的成本隨 snapshot 筆數增加，另案追蹤。 |
| 營運 #119 | open S；容器前置 .thala-bin，或依裁決更新規格／README 並由 check-config 提示。 |
| 營運 #122 | open M；依 O-10 有條件回寫或提示 sync-creds，補部署指引。 |
| 營運 #123 | open S；Claude 解析 Bash 讀取與 tool_result，無法解析設 incomplete，補 prompt 與測試。 |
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
| 部署 #193 | open；容器改用單一帳號執行並支援多 repo。 |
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
| M6 移至 M7 啟用排程策略 | 前置的 #130、#131 已完成，正式環境何時啟用由 owner 決定。 |
| 後續 #48～#55、#57～#59 | open L；規格 §9.3 列為 M7 之後，未開始；待 H 裁決。 |

#69 是事故紀錄，不是工作項目；#145 是 M6 移至 M7 的總表，具體項目已列於本節及現況表。
