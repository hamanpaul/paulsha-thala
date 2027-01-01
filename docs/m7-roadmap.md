# M7 與 M8 的開發順序

這裡只列還沒做完的事，已完成的項目見 [CHANGELOG](../CHANGELOG.md)。狀態核對到 2027-01-01，之後以 GitHub issues 為準。

## M7 收尾

M7 的多 repo 已隨 0.0.4 發版。下列五項完成後 M7 結束：

| 工作 | issue |
|---|---|
| Claude 用 Bash 讀 skill 時不再誤判違規 | #123 |
| 記錄 Codex 的快取 token | #207 |
| `reload` 等服務載入完成才回報 | #208 |
| 新增 harness 或模型的標準流程 | #30 |
| 清理啟動失敗的資料夾，封存時不留憑證 | #218 |

出關條件是多 repo 互不干擾並共用額度（`m7_repo_*` 測試），以及 C1～C9 回歸測試全綠。

## M8

owner 於 2027-01-01 決定內容與順序。規格原本的 M8 是「一個 Core 把 job 派到遠端執行」，改由第 5 項的跨主機管理滿足。

| 順序 | 目標 | issue |
|---|---|---|
| 1 | **合併流程自動化：** 固定步驟由程式執行，判斷模型只核對 PR 是否符合 issue 原意。升級與發版後自動收尾清理 | #209、#210、#219 |
| 2 | **彈性的工作流程：** 依任務類型選用，並統計觸發率與對應的 issue | #212、#211、#46、#213 |
| 3 | **經驗延續：** 同案 issue 的經驗由 Thala 主動附上，結案後存回 Hippo | #214、#215 |
| 4 | **不中斷升級：** 升級時執行中的 job 照常完成 | #216 |
| 5 | **跨主機：** 查看、管理並送件到其他主機 | 見下節 |
| 任意 | **費用換算：** 把訂閱用量換算成 API 費用，#207 完成後隨時可做 | #217 |

先做第 1 項，是因為多方案流程與跨主機都會增加要核准的數量。

### 跨主機

**每台主機各自跑 Thala，由 paulshaclaw 經 SSH 查看、管理與派送整張 claim。** Thala 的核心與協定不變，也不開網路埠。

順序依 issue 的相依關係：

| 順序 | 工作 | issue |
|---|---|---|
| 1 | 登記多台主機，維持唯讀連線 | [paulshaclaw 425](https://github.com/hamanpaul/paulshaclaw/issues/425) |
| 2 | 畫面與狀態查詢顯示多台主機 | [paulshaclaw 426](https://github.com/hamanpaul/paulshaclaw/issues/426) |
| 3 | `decide` 核對問題，檔案可從 stdin 送入 | #206，與 #20 一起做 |
| 4 | 暫停、恢復、回答與取消 | [paulshaclaw 427](https://github.com/hamanpaul/paulshaclaw/issues/427) |
| 5 | 選主機送件 | [paulshaclaw 428](https://github.com/hamanpaul/paulshaclaw/issues/428) |
| 6 | 取回合併好的分支 | [paulshaclaw 429](https://github.com/hamanpaul/paulshaclaw/issues/429) |

規格中 M8 的要求改由下列方式滿足：

| M8 的要求 | 處理方式 |
|---|---|
| 單一 Core 與 SQLite 決定 claim 狀態 | 每台的 Core 只管自己的 claim。同一個 repo 只由一台負責，送件時檢查。 |
| 斷線、重啟、重複、遲到的結果 | claim 在對方本機執行，不受連線影響。重連後依 cursor 補漏。 |
| 取消或送件後失聯 | 先查對方狀態再決定，不自動重送。 |
| 遠端不得更換模型、授權或 claim 狀態 | 全部由送件檔決定，對方的 Thala 照現有規則執行。 |
| 各主機的模型可用性與額度 | 從各台的唯讀查詢取得。訂閱額度由供應商統一計算，取最新的觀測。 |
| 遠端成本對帳 | API 花費各台分開記帳，列出每台並加總。 |
| candidate 傳遞 | 整張 claim 在同一台完成，只取回合併好的分支並核對 commit。 |
| C5、C6、C8 | 沿用每台既有的驗證，不需要跨主機版本。 |

做不到的是把一張 claim 拆給多台主機。確實需要時，再重新評估規格的 M8。

## 候補與觀察

沒有排時程。符合啟動條件時才開工，並先開 issue。

| 項目 | 啟動條件或目前狀態 |
|---|---|
| Windows 完整端到端 | 觀察。需要在 Windows 主機執行 Thala 時。缺 daemon 啟動、派工與收取的完整測試 |
| 受控主機多 UID 與隔離重驗 | 觀察。要給不信任的人或 repo 使用時 |
| 依實戰表現選模型 | 資料已在累積，用 `thala scheduling performance` 查看。能依任務難度比較，且各模型樣本足夠時 |
| PatchMUD 評測結果接入 | 與實戰表現一起評估 |
| JEV 的其他判斷點 | 以 #210 的驗證結果決定是否擴大 |
| 研究結果接續開發（A→B） | 隨 #211 的調查流程一起評估 |
| 跨 claim 的預算查詢 | #217 的報告不足時 |
| 新 provider 的資格驗證 | 依 #30 的流程，新增時才做 |
| 容器加固 | 對外提供容器部署時 |
| #48～#55、#57～#59 | 跨 repo 交付、影像證據、實體裝置與敏感資料。有具體需求時，實體裝置（#51、#54）最可能先用到 |

## 需要 owner 裁決

| 題目 | 選項、影響與建議 |
|---|---|
| F 範圍外失敗 | 阻擋並交主 agent：避免掩蓋失敗但可能停滯；記錄證據並分流：可釐清責任，但須定義處置與 gate 的關係。建議記錄並交主 agent 判斷，不放寬既有 gate。 |
| G 量測與測試工具精簡評估 | 暫緩：保留現狀但維護成本不明；先做評估報告再裁剪：可辨識過度設計，但需要投入。建議先做有界評估，不預設刪除。 |

## 其餘待辦

- open 未完成，partial 部分完成，unclear 待釐清。S、M、L 是估計規模。
- 每個 plan 都要為 machine gate 驗收新增持久的自動化測試。
- 「一起」指出重複或相關工作，上面已列者不重複。

| 主題／編號 | 狀態、規模、剩餘工作；重複或一起做 |
|---|---|
| 控制流程 偵測原地打轉 | partial M；缺依輸出或 diff 重複判定，只有限於衝突修補及次數上限。 |
| 控制流程 修 bug 類 plan 根因欄位 | open M；Plan schema、planner 契約及審查須增加根因欄位。 |
| 控制流程 無變更卻回報完成 | partial S；首次空 commit 不攔，理由不具體且不帶進下次 prompt。 |
| 控制流程 reviewer 要求審查後才產生的 gate 證據 | unclear M；實測死結，決定不要求或 Core 補跑 gate。 |
| 控制流程 candidate 修改規格原則或放寬 lint、gate | partial M；缺原則條文與 lint 變更偵測及升級主 agent。 |
| CLI #7 | open S；restore-backup 結論移 stdout 第一行，用法錯誤 FAILED／2，更新測試並確認 F-CTL2。 |
| CLI #10 | open M；失敗刪除本次 generation，只保留有 .complete 者並保護 current。 |
| CLI #12 | open S；CLI 加 previous_registered／previous_hint，wire 不變並測兩情況；一起 #13。 |
| CLI #13 | open M；consider_image 依 symlink、DB current、None 決定來源，禁止 from==to 並測三情況；一起 #12。 |
| CLI #14 | open M；增加 WriteLockTimeout、映射訊息並排除 storage_fault。 |
| CLI #20 | 與 #206 一起做。open S；metadata 限一般檔與 4 MiB，以限額加一讀取，錯誤退出 2，測四呼叫點。 |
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
| 營運 #39 | open L；新增沖銷類別、owner 簽註與證據、0008 migration，報表列原始與扣除數及逐筆證據。 |
| 營運 #45 | open S；排除啟動前既有 flow 的 DESTROY 或判定端排除並揭露筆數。 |
| 營運 #47 | open M；以 CLI request_id 建獨立 op→request 收據，不改 schema，讓重送共同辨識。 |
| 營運 #67 | open M；決定慢 DNS 策略、統一 preflight 與 daemon 判定，逾時指出步驟。 |
| 營運 #98 | open M；決定租用 UID 是否設 per-UID RLIMIT_NPROC，目前只是設計風險；與多 repo 一起評估。 |
| 營運 #185 | open M；觀測內容沒變也會新增紀錄，資料庫與重讀成本隨天數增加。需要改資料庫格式。 |
| 營運 #119 | open S；容器前置 .thala-bin，或依裁決更新規格／README 並由 check-config 提示。 |
| 營運 Core tick 耗時 | partial L。每個未結案 claim 每輪仍完整載入推導，尚未略過未變的 claim。 |
| 營運 idle 與同 stage 過久 | open M；新增停留門檻、告警及 doctor／view 呈現。 |
| 營運 子 claim 等待父整合告警 | open S；新增等待起點、門檻及告警。 |
| 營運 CHANGELOG 並行衝突 | partial S；CLAUDE.md 仍要求同步修改 Unreleased，與片段機制衝突；刪除兩條要求需另行處理。 |
| 量測 pair-run 自動化 | partial M；缺批次及自動配對排程。 |
| 量測 修訂 spec 命令分類 | open S；加入 revise-spec／revise-authorization，銜接核准 spec 變更與附說明的裁定。 |
| 量測 取樣工具自我測試 | unclear S；確認是執行期自檢或更多測試。 |
| 量測 判斷服務四個相鄰缺陷 | unclear M；回查 m6-backlog 原文。 |
| 量測 成本、重工及介入後續 | unclear M；需要明確後續清單。 |
| 量測與測試工具精簡評估 | open L；評估報告及裁剪過度設計；待 G 裁決。 |
| 量測 範圍外失敗處置 | open M；定義規則並接入 gate 與 plan；待 F 裁決。 |
| 部署 判斷服務直接部署接線 A2-4 | partial M；直接部署接線、非預設來源與快取、掃描範圍未驗證。 |
| 部署 Container Docker 探測失敗停派 a3dockerct | open S；探測失敗關閉 DockerApiReachable gate。 |
| 部署 同 UID Docker API 加固 | open L；專屬帳號或代理，以及 consumer 對端身分授權。 |
| 部署 serialwrap 試點 | open M；整個試點未開始。 |
| 驗證 本機驗證正式入口與 preflight 輸出 | partial S；gates 未指定正式入口，另一 repo 的 preflight 不保存輸出。 |
| 驗證 image 建置外部來源重試 | partial S；補 build 層級暫時性錯誤重試；一起 CI 外部套件來源。 |
| M6 移至 M7 暫時授權到期 | 待盤點，暫估 M（須釐清事件與授權語意）；補額度恢復與指定事件到期。 |

#69 是事故紀錄，不是工作項目；#145 是 M6 移至 M7 的總表，具體項目已列於本節及現況表。
