# M5 出關報告（草稿）

> 狀態：草稿。三態判定、安全備註、X1～X8 判定與附錄由 WP19 在定稿（`thala report --finalize`）後補齊。
> 本檔目前只收錄「T1 試跑問題回顧」一章（2026-11-17，owner 要求先行整理）。

## T1 試跑問題回顧（截至 2026-11-17）

### 範圍與數字

- **範圍**：T0 出關（11-14）之後的 T1 試跑，凍結先後為 v3.1 → v4。v4 已經 owner 裁決（R60）作廢，修正後改凍結 v5。
- **正式 cohort 的結果**：
  - Done 只有 1 個 item，是 RC 缺陷 bug claim #37。
  - #7 前後送了 5 張 claim，全部撤回：3 張是範本疏漏，1 張是產品缺陷（plan review 漏 subject），1 張是負載偶發（git checkout 逾時，依 R56 列為系統限制）。
  - 產品報表把 #7 計入 6 筆介入。
- **容器內 integration gate**：主機有並行重負載時，5 次只過 1 次。
- **修正範本與產品之後**：同一個 image 彩排（R59）4 張全數 Done，3 張零重試，1 張遇到 Vertex 限流後自動重派。
- **出關審查**：三份 Fable 審查加上產品實際輸出，確認照 v4 的 code 與歷史，定稿一定會被拒（finalize 回 REFUSED）。

### 問題分類

| # | 類型 | 代表事件 | 代價 | 處置 |
|---|---|---|---|---|
| 1 | 範本／spec 疏漏 | 缺 AC-3，plan 驗證判 ShipGateWithoutCriterion；沒說明 F-CHD12 要登記，unit gate 失敗；locator 格式錯，review 判 spec_issue 後卡死；builder 整份重寫 allowlist；plan review 首輪常因缺「AC-1 持久測試任務」被打回 | #7 五張 claim 中有 3 張死在這類 | R59 規則稽核，加上「送件前四道檢查」 |
| 2 | 產品死路（問題沒有回答入口，或回答無效） | ApproveSpecChange（#41）、ApproveGateChange（#31）、RejectOrAdjustAuthorization、ResolveBlocked 的 approve 無效（#36）、planner 輸出無法採納後停住 | 只能 takeover | #41 接上 Disposition；closing op 在收取時就驗；#31、#36 列為已知限制 |
| 3 | 重試與修復迴圈 | gate 偶發失敗後 builder 回報無變更，仍耗盡重試（#38）；重做出相同 tree，job 永遠 launched（#40）；修復時拿不到失敗內容（#35）；修復結果的 build_id 量不到 | 一次偶發就等於一張 claim 死亡 | #35、#40、#38（gate 重跑）已修 |
| 4 | 主機負載與時序測試 | JPV8、JPV9、s12a、s17c_10、s17c_1、s11_7 在負載下偶發；D 槽 I/O 壓力；與其他 session 共用 CPU 與磁碟；磁碟門檻觸發停機 | 燒介入、拖延時程 | gate 重跑＋送件前防護；s12a 逾時放寬；其餘列系統限制（R56） |
| 5 | harness 整合 | copilot 子工作改用 haiku，被 C5 拒收；flash 在 commit 前 repack 導致 branch_mutation（#43）；claude OAuth 過期被誤判；Vertex 限流；claude 與 copilot 遙測外連到白名單外 | 都是第一次碰到真 harness 才發現 | wrapper 子工作沿用授權模型；prompt 規定 repack 時機；image 內建關閉 claude 遙測；copilot 遙測依 R66 加入白名單 |
| 6 | 量測與稽核系統 | 測試把簽收誤寫進正式 DB（289 筆）；Unobservable job 無法計價；最終核准與選擇被當成未分類；(q) 判定結構上不可能成立；candidate ref 沒有回收路徑；外連流量歸屬錯誤（71 個 job 全判 violation）；JEV 缺 Content-Type，40 次全部 422；R56 系統限制沒有產品入口（#39） | 照原本的 code，定稿必被拒 | 出關整合修正包 P1～P6、R67 |
| 7 | 營運與編排流程 | `exec admin`／`--help` 留下未分類營運動作；ManualGit 歸屬錯誤；修正分支切錯 base，審查範圍跟著錯；驅動誤判 attention；凍結他人容器前未先通知；未先讓產品自己實跑就定下修正包範圍 | 多數是時間成本，少數燒介入 | 寫入編排規則與記憶 |

### 根因

1. **端到端路徑第一次實跑就是 T1。** 規格約 6000 行，工作包都靠單元測試或 fixture 驗證；真 harness、真主機、真量測管線第一次接在一起就是 T1。第 2、3、5、6 類幾乎都是第一次實跑才浮現。
2. **驗證複本與正式環境不一致，造成假綠燈。**
   - 彩排用編排者自己寫的 spec，不是正式範本，所以第 1 類沒被抓到。
   - 彩排把 judgment 上限設成 0，所以 JEV 的 422 沒看到。
   - 靜態審查不能執行 docker／thala-ctl，所以外連問題直到實跑才確認嚴重度。
3. **量測規則把小缺陷放大。** 凍結、零介入、任何手動操作都計入：一個小缺陷等於一筆 takeover 加一次重送；一次熱升級多一筆 ManualGit；最後連凍結都得作廢（v3.1 → v4 → v5）。
4. **主機是共用資源，瓶頸在 I/O。** 時序測試在其他 session 的建置負載下大量偶發；加上 #38 這條死路，一次偶發就等於一張 claim 死亡。

### 流程改變

- **送件前四道檢查**：
  1. 型別驗證；
  2. 用程式規則稽核範本；
  3. 新路徑用正式範本，在同一個 image 彩排到 Done；
  4. 送件前防護：沒有 launched job、負載與磁碟門檻、沒有獨佔時段。
- **整合修正，只升級一次**（owner R60）：作廢 v4，所有修正與量測口徑在 v5 凍結前一次定案（R61～R71）。
- **凍結前的硬性條件**：產品必須自己實跑出完整的 blocker 清單，包括：
  - 定稿乾跑（drain → exit-gate → gc-readback → evidence-draft → finalize）；
  - 用最終 image 跑真 claim 彩排，涵蓋外連判定 Clean、gate 重跑救回、JEV 回 2xx。
- **測試隔離**：host 上的 gates 在沒有 docker 權限的身分下執行；元凶測試改用假 docker；ops hook 簽收前先核對容器掛載的 host root。
- **v5 安裝時輪替外連擷取 session**：避免舊 session 的容器違規被蓋上 v5 的時間戳。

## v5 凍結前的裁決與已知限制（2026-11-18，草稿）

### 這一輪找到的問題與處置
| 來源 | 問題 | 處置 |
|---|---|---|
| R73 彩排 | builder 回報無變更後，下一次 prompt 的修復意見消失 | P7 修正；R74 實跑時，builder@3 的 prompt 仍帶 @1 的意見 |
| R73 彩排 | #33 的 AC 要求以 run_tick 驅動 Reject 結案，但 Reject 結案都在 store 交易內完成 | 範本改寫；R74 一輪 Done |
| AC 可行性稽核兩輪 | #8、#20、#21 有做不到或空洞的 AC，另有措辭問題 | owner R79～R82 裁決後改寫範本，R74／R75 實跑驗證 |
| R74 彩排 | gate 重跑被 builder 修復取代後，留下 state=ready、is_current=0 的 job | 產品正常狀態；只修了彩排 driver |
| JEV 實測 | Content-Type 修正後從未實跑 | 以產品程式打真 JEV：四種 point 都回 200 並解析成功 |
| sol 對抗審查 | docker 探針豁免沒有正面證據（F1） | owner R83 修正（P8a） |
| sol 對抗審查 | JEV DNS 豁免只看查詢名與時窗（F2）；擷取邊界的無名 DNS（#45） | owner R84：模型外連不擋出關，只記錄、揭露，這兩項不必修 |
| sol 對抗審查 | skip_cap 混入作廢凍結的 skip；(q)(j) 借用其他 repo 的認證視窗；ref 早於 worktree 清理被回收 | P8b 修正 |

### 口徑變更
- **R84（owner）**：thala 用 docker 只是為了易於部署，沒有要隔離模型外連。
  - job 或模型的外連一律只記錄、揭露，不是定稿鎖 (t) 的拒絕條件。
  - 以下仍然擋：docker API 目標（2375／2376）、JudgmentProxyBypass（JEV 金鑰保護），以及證據缺漏或不一致。

### 已知限制（不修，定稿時揭露）
- **R85**：無法觀測 usage、按 token 計價的 job，以 claim 預留的 JobUnits×1000 估算成本，會低估。正式環境 59 個 job 中有 1 個 claude job 屬於此類；copilot 按次計價，不受影響。
- **R86（#47）**：同一回答重送會產生兩筆 op、一筆 decision，兩筆都無法自動分類。以編排者程序規避：不得直接重送 decide。
- **#46**：builder 判斷 findings 與 spec 衝突時，沒有結構化的回報管道，只能回報無變更並耗用重試次數。靠凍結前的 AC 可行性稽核預防。
- **exit-gate 看不到卡在 OutputNotPreserved 的 worktree**：P8b 之後，到期未回收的 ref 會計入 `candidate_refs_unaccounted`，算間接揭露。
- **#21（R78）**：JPV8 時序測試的偶發失敗，owner 懷疑來自同一容器多 job 多工。R74 中 reviewer 與 unit gate 並行時量到 34/7 的極端值，支持這個假設；列為觀察項。
- **既有**：#31（ApproveGateChange 需要 migration）、#36（ResolveBlocked）、#39（R56 系統限制沒有產品入口）、B-04、B-05。
- `--finalize` 不檢查 X2 的平均介入與零介入率門檻，X2 要以報表另行判定。

### 對出關判定的影響（待定稿時填入）

- 作廢的 v3.1、v4 cohort 依 §5.8 保留並揭露，不得挑選。
- 列為系統限制（R56）的事件、捕獲遺失（conntrack ENOBUFS）、各項已知限制（#31、#36、#39、B-04／B-05），在三態判定與安全備註中逐項列出。
