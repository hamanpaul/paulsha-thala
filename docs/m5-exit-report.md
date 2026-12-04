# M5 出關報告

## 0. 判定與摘要

**狀態：M5 出關 PASS（owner 2026-12-02 簽核）；2026-12-03 以 merge commit `da1e1316` 併入 `main`。** 原訂的生效前提是 `feature/m5-exit` 回 `main` 的 PR 之 GitHub CI 全綠；owner 於 2026-12-03 裁決不再追到全綠，未綠的項目列入 M6 後合併，見第 6 節。

- **最終 RC**：commit `5481002c2770248dd7ac4e76caca37b4d5222903`（tree `10eb7c34`），build `078aa66d2471c55e0ab8294ffe86e91d7b20f2881c0428956ac8c3ee0421b323`，image `thala-rc:5481002`（`sha256:5b4c3e30…`）。涵蓋 R105-F8（V8-OBJMODE）、R105-F10（量測名單由凍結提供）、R105-F11（舊格式生效凍結只關 launch）。
- **RC 標記（2026-12-04 補充）**：12-03 曾打 tag `m5-rc-5481002` 標記這個 RC；因 policy R-07 以最新 tag 比對 VERSION，所有 PR 都會失敗，owner 12-04 裁決刪除該 tag，改以 dogfood 第一批合併後的 `main` 打 `v0.0.1` 作為第一次發版。RC 的 commit 仍是上一行的 `5481002c`。
- **量測凍結**：`69f849ed7054a5d2c3c5dfaf4b8ea78b70743d79ea17e9ae632a263c952ea710`（J14：2026-12-01 10:20 +08:00；J13 18 checks ready）。
- **T1 v8**：2026-12-01 10:20～12-02 14:51。cohort 依登記序連續送出 8 張（#7、#8、#9、#13、#14、#18、#19、#20）：merged 7、withdrawn 1（#13）。coverage lane 3 張（s9、argon done；copilot withdrawn）。pair-run 5 組有效配對。
- **T4**：drain、exit-gate、GC 讀回、預留對帳、restart_check、trial tip 推回 GitHub `m5-trial`（`c61b2b04`）、bypass audit、shadow audit、外連擷取收據、`m5 finalize`：`OK finalize manifest verified`（65 檔；manifest sha256 `310eb7de…af32d3`，report.json sha256 `d1f9c283…63262b`）；定稿 blockers 無、簽註缺口無、witness 全部 Consistent。
- **對抗審查（PLAN T4 第 11 步，不同 harness：agy gemini-4-neon）**：r1 changes_requested（2 high、2 medium、1 low，全部採納）→ r2 approve。
- **owner 簽核**：E1（X7 不通過）例外接受、列已知限制；E2～E5 全部例外接受；M5 出關 PASS。

## 1. 出關條件 X1～X8 對照表

| 項 | 門檻（最終 RC 規格／v8 PLAN） | 實際 | 判定 |
|---|---|---|---|
| X1 | 最終 RC 全部正式批次與 fixture | 完整 gates ALL_GATES_OK、gateenv 3267/0、prodchk 12/12；正式鏈 wp14 29/29、wp14b、GHR1、INT14、B-3 27/27；B-5 只 F-EGR8 非 PASS（環境，G03 排除）；wp14c 列已知限制；rc-subset 在 upgrade 與 J14 後兩次 PASS（F-SEC2、probe sampler smoke） | PASS（附 wp14c、F-EGR8 已知限制） |
| X2 | 非 Open item ≥8、平均介入 ≤1、零介入 ≥75%（另報中位數、p90、最差 10%） | 分母 8（merged 7、withdrawn 1）；介入平均 0.250、中位數 0、p90 2、最差 10% [2]；零介入率 0.875（7/8） | 數值 PASS；分母依 D7 變更，見 E2 |
| X3 | 直接 DB／state／workspace 救援 0、繞過 Thala merge 0、#1302 0、restart 丟 job 0 | 救援 0；bypass audit Clean（9 commit＝7 cohort＋2 coverage）；#1302 0；restart 丟 job 0；witness 全 Consistent；break-glass 0；follow-up 無；未分類 op 0 | PASS |
| X4 | 認證並行窗／實際預留對帳 | parallel-window certify：4096 秒（≥1800）、4 claims、min 3、隔離違規 0、certified；uid-recheck：5 條 required route 與 local gate 窗內跨 UID 重疊、探針 0 洩漏／0 殘留；reservation audit 無缺口 | PASS（揭露 L1） |
| X5 | exit-gate 四數 0、GC 非空；restart_check | exit-gate pass；GC 讀回非空、missing 0（15 筆 reject 類；child_closed、squash_merge 為空）；restart_check：down／up、layout 0、物件 0、重啟後 exit-gate pass；health rc=3（Drain gate 未關閉） | 核心 PASS；health 見 E5 |
| X6 | 量測規則事前凍結、授權綁 digest 與 target/base、lane 事先登記簽註、全部 cohort 進分母 | J14 早於第一張送件；授權含 measurement_freeze；lane 以 so-17 開啟；8 張為登記序連續前綴、全部進分母（含撤回）；外連與隔離無 blocker | 凍結／綁定／分母 PASS；停止點見 E2 |
| X7 | quality／merge success ≥ direct-subagent baseline；介入負擔更低；normalized cost ≤ 1.5×；撤回一律當失敗 | 5 組配對（#7↔#12、#8↔#10、#9↔#15、#14↔#17、#18↔#16）；完成度較佳、首審持平、回歸持平、重工較差、介入 0 對 0、速度較差、成本比 2.907× | **不通過**（成本、重工、介入）；E1 例外接受 |
| X8 | shadow pending 0、JEV 當期 answer、輸入缺漏揭露 | 本凍結四點 pending 0、unavailable 0；J14 後 watch 取樣 3434／3434 current_jev_answer=true；missing_inputs：sizing 11/11、agent_model_selection 109/111、cost_control 0/12、capability 4/19 | PASS（揭露 L4） |

## 2. owner 例外接受

- **E1 — X7 不通過**：成本比 2.907×（>1.5×）、重工較差、介入未達「更低」。D6 只涵蓋成本面（不重跑、不改門檻）；重工與介入由 owner 一併例外接受，列已知限制，M6 目標成本 <1.0×。
- **E2 — D7 停止點變更（11→8 張）**：依原始計畫 v0.3.10 §18.1「連續至少 8 張到 done／reject 即可出關」收 T1，偏離 v8 凍結的 D7（維持 11 張）。裁決時 #18～#20 尚未結案；8 張為連續前綴、未挑題；#33、#34、#44 未送出（未用 skip）。
- **E3 — #13 破例 D3 與撤回**：偏離「範圍外測試失敗視為 RC 基線缺陷、不走 D3」。根因：`docker/tests/fixtures/m5-fault-gate/recovery.py` 的 `git()` 繼承 job 的 `GIT_OBJECT_DIRECTORY`／`GIT_ALTERNATE_OBJECT_DIRECTORIES`（規格已列 M6 已知限制，未修復），造成 builder 越界修 fixture → review 退回 → revert 回到已失敗 candidate 的死結；D3（授權 v2、retry 4→8）後仍耗盡，撤回（Withdrawal so-19）。兩筆介入計入 X2。
  - **更正（2026-12-03）**：上面的根因取自 builder 在自己的 shell 重現的結果（規格已列的已知限制）；T1 當時 gate 的原始輸出沒有保留，無法確認 gate 的間歇失敗是不是同一個成因。PR #71 的 CI 另外取得證據：同一個測試目標 `m5_fault_gate_regressions_pass` 在沒有 job 環境變數的 runner 上也會間歇失敗，成因是回歸夾具以符號連結啟動替身行程後，在 argv 尚未就緒時就檢查行程身分（`/proc/<pid>/cmdline` 短暫為空；本機重現 131／3000），已在本 PR 修正夾具。所以 #13 的 gate 失敗可能有兩個各自獨立的成因；E3 的處置與介入計數不變。
- **E4 — copilot coverage 破例加倍與撤回**：偏離「D3 僅限同一 Haiku builder」與「範圍外測試不走 D3」；copilot mai-code-1.1-flash 的 gen 反覆 output_invalid，加倍後仍耗盡，撤回。X4 認證窗早於破例；coverage 不計入 X2。
- **E5 — restart_check health rc=3**：T4 保持 operator Drain，health 必然回「Drain gate 未關閉」；其餘核心證據皆通過。up 補 `--resume-fresh --installer-run`（PLAN 漏參數）。

## 3. 揭露（不擋出關）

- **L1**：reservation audit 的 limit 取全庫各 claim 最新授權 `max_concurrent_jobs_global` 最小值、未限量測窗（slots_peak 4、limit 1）；CLI／finalize 不檢查「peak ≤ limit」。
- **L2 — X7 配對偏誤**：(#13,#11) 因 Thala 臂撤回被跳過，排除了 Thala 唯一撤回、成本最高、有介入的題目，與「撤回在 X7 一律當失敗」口徑有張力，對 Thala 有利。
- **L3 — 對照臂 gate 失敗**：#9↔#15、#18↔#16 兩組對照臂 integration gate 失敗、未合併（照實保留）；#18↔#16 的 wrapper 在 7200 秒逾時，pair-run 本體 7441 秒寫完樣本並通過 finalize raw 核對。
- **L4 — X8 輸入缺漏**：sizing 100%、agent_model_selection 98.2% 缺輸入（worker 未提供變更量與用量）。
- **L5 — finalize 前封存 pre-v8 舊產物**：secret_scan R08（個人家目錄絕對路徑）命中 2026-11-13～11-20 舊 build 的 rc-subset 明細與 rc-subset-test（未追蹤、非 v8 證據）；原封搬至 host 私有封存（21 檔，sha256 前後一致）；v8 build 明細完整保留。
- **L6 — so-18 文字**：note 仍為凍結包草稿字樣；實際已由 owner commit 親簽並通過 finalize 作者核對。
- **L7 — 正式切換偏差（切換時 owner 已裁決）**：GitHub `m5-trial` 先快轉到 v7 tip 再以其為 lease 強推成 RC；受管 repo 主工作樹 index 自 2026-11-14 初次 clone 即停在 `2fd9b465`（既有狀態）；PLAN 變數漏 `THALA_IMAGE`（第 8a 步 restart）；envelope resume 移到 J14 之後。
- **L8 — 正式 T1 期間現象**：範圍外 RC 測試間歇失敗（m5_fault_gate_regressions_pass、m5_egr_capture、copilot ETXTBSY、isolation iso4、copilot 429 marker）；換串接時兩個 driver 重疊約 16 秒（無影響）；他專案 S24 A/B 未依約通知（期間 Thala 無 job，無影響）。
- **L9 — r105 彩排觀察**：Core `supersede_ready_job` TOCTOU 一次自恢復；pi 用量超出預留；`status` view 在 merge 後 stale。
- **L10**：owner 2026-11-30 確認的限制沿用（s9 兩位 reviewer 同為 Sonnet 底層、不得降回 F10 前 binary、首次寫新鍵前停舊行程、舊格式凍結只關 launch、Haiku 成本高估、wp14c、F-EGR8、gemini-4-argon 下架）。

## 4. 證據位置

- 量測證據分支：`m5-evidence`（`docs/m5-exit/`：freeze、issues、price-table、signoffs so-1～so-19、measurement-input、preflight、control-group）。
- 定稿交付包（host 私有，含 manifest 65 檔與私有 raw digest）：manifest sha256 `310eb7ded7c964362d5a6aad5922e2f49f5c6c74e3f73acf9e00e90c29af32d3`。
- `m5-trial`（GitHub）：T1 v8 合併後 tip `c61b2b04`；v7 舊 tip 備份 `backup/m5-trial-v7`、`backup/m5-inject-v7`。

## 5. 交給 M6 的事項

- RC 基線缺陷：m5-fault-gate fixture 的 git 環境變數繼承（E3）；其餘範圍外間歇失敗的測試（L8）。
- X7 成本、重工與介入（E1）；量測名單資料化的後續（codex、agy 等路由經凍結資料加入）。
- 量測與測試工具相對原始需求的逐項精簡評估（owner 2026-12-02 提出：測試工具互卡、可能過度設計）。
- D3 規則：範圍外失敗與非 Haiku builder 的處置；restart_check 在 Drain 下的 health 判定。
- **實作後才發現 plan 或根因不完善時的退回機制**（owner 2026-12-02 追加，T1 v8 第 13 張死結的教訓）：builder 可回報 plan 或 spec 有問題；偵測原地打轉（同一 finding 反覆 repair、tree 回到已失敗的 candidate）並升級成問題；修 bug 類的 plan 加上根因與證據欄位；`--revise-spec` 補進量測命令映射表並銜接 ApproveSpecChange。
- **CI 與測試環境**（2026-12-03 追加，合併前五輪 CI 的發現，見第 6 節）：
  - GitHub runner 已是 Ubuntu 26.04（curl 8.18.0），產品映像檔是 Ubuntu 24.04（curl 8.5.0）。JEV proxy 拒絕的歸屬依賴 curl 在 CONNECT 被中止時仍回報本機位址；curl 8.18.0 不再回報（write-out 為 `:-1`），拒絕會被記成 TransportError，PeerUnresolved 診斷不會出現。升級產品映像檔的 curl 之前要先改對應方式。CI 的 linux 工作已釘在 ubuntu-24.04。
  - Windows runner 上 M4 的 `s11_12` discovery／periodic 時序測試，每輪有不同成員逾時。先量 discovery 一輪的耗時（M5 增加了 harness 數量），再決定放寬等待或改善 discovery；修改這些測試需要 F-CHD12 登記。
  - **共用 object store 在 git 自動 gc 或 repack 之後的權限**（2026-12-03 對抗審查發現，未修）：git 經鎖檔寫出的 `objects/info/packs`（repack 與 gc 都會寫）與 `pack/multi-pack-index` 帶擁有者寫入位元（0644）。`m5 gc-readback` 會在自己執行的 gc 之後把權限還原成 0444，但 git 自己觸發的自動 gc（pack 超過 50 個或 loose object 超過 6700 個）不會；Thala 目前沒有關閉自動 gc。自動 gc 發生後，下一次 daemon 啟動的共用 object 檢查會拒絕這個檔案，要先還原權限才能啟動。需要決定做法：關閉受管 repo 的自動 gc 與自動維護、或在啟動時還原這類 Core 擁有檔案的權限。
  - egress 擷取的 stop 路徑：CPU 吃緊時，擷取包裝程序在 TERM trap 裡收回子行程偶爾得到 -1，把已排空的擷取記成「capture drain unproven」。方向是 fail-closed；T1 v8 的正式擷取沒有遇到。
  - 測試建立可執行檔後立刻執行造成的 ETXTBSY；效能門檻測試（每秒 50 筆寫入）在少核且磁碟忙碌時達不到；root-mode 步驟以 `--ignored` 全跑，會把只能在容器 fixture 執行的測試帶進主機步驟。

## 6. 合併時的 CI 狀態與 owner 2026-12-03 裁決

PR 的 head 是 `38e22293`。RC `5481002c` 之後只有測試夾具、CI workflow 與文件的變更，沒有產品程式變更。這條分支在 M5 期間沒有跑過 GitHub CI，開 PR 後共跑五輪。

| 工作 | 第五輪結果 | 說明 |
|---|---|---|
| policy | 通過 | — |
| container | 通過 | image 建置與容器驗收。 |
| linux | fmt、clippy、`test` 通過；test-support 步驟有 1 個測試失敗 | `m5_jpx2_peer_unresolved_curl_failure_is_recorded_by_worker`：runner 的 curl 8.18.0 不回報本機位址（見第 5 節）；以 curl 8.5.0 與 8.18.0 各實測 30 次確認。這一步失敗後，root-mode 與其後的步驟沒有在 runner 上執行；root-mode 步驟另以拋棄式容器預跑，52 項通過。 |
| windows | test-support 步驟有 `s11_12` 時序測試逾時 | 第四輪全數通過；第三、五輪各有不同成員逾時。 |

owner 2026-12-03 裁決：不再追到全綠，上表未綠的項目列入 M6，以 merge commit 合併。

五輪中修掉的問題都在測試夾具與 workflow：policy 引擎版本、checkout 深度、runner 磁碟空間、Windows 與 Linux 的平台假設、fault-gate 回歸夾具的行程身分競態、JEV 契約測試的假 curl 不讀 stdin、root-mode 步驟的兩個測試（夾具以 root 開不存在的 state database、容器專用測試被主機步驟帶入）。

### 6.1 合併後第一個 PR 的 CI 與處置（2026-12-03）

合併後的第一個 PR 把 linux 工作釘在 ubuntu-24.04。在那個 runner 上 `m5_jpx2_peer_unresolved_curl_failure_is_recorded_by_worker` 通過，curl 版本的根因得到驗證。同一個 PR 的 CI 另外出現三個失敗；owner 的處置原則是：CI 或測試問題加註後合併，產品問題修正後再合併。

| 失敗的測試 | 判定 | 依據與處置 |
|---|---|---|
| windows：`s11_12_pi_discover_six_fields_no_network` | 測試問題 | 等 pi 的第一次 discovery 只給 10 秒；同一個測試檔有 53 個測試同時各啟動一個 daemon，在 Windows runner 上不夠。daemon 的 stderr 正常。列入 M6。 |
| linux：`lifecycle::c8_d3_automatic_restore_with_periodic_workers_resumes_refresh` | 測試問題 | 60 秒到期時 promotion 仍是 Switched，候選 Core 才 crash 三次，還沒進到還原；那份 runner 特別慢（`release` 測試檔 1907 秒，其他 runner 是 1145、1249 秒）。本機同一測試 28 秒，綁單核 53 秒。列入 M6。 |
| linux：`layout::tests::r105_f8_commit_under_shared_repository_0640_passes_startup_layout` | 產品問題，已修正 | 啟動時的共用 object 檢查把 git 自動維護的鎖檔 `objects/maintenance.lock`（0640）當成違規。runner 的 git 2.56.1 把自動維護放到背景，鎖檔留得較久；產品映像檔的 git 2.43.0 在 commit 進行中也看得到這個鎖檔（RC image 內連續 300 次 commit 的掃描中出現一次），所以 daemon 在 Core 執行 git 時重啟，有很低的機率啟動失敗一次，由 thala-init 重啟後恢復。修正：檢查略過 Core 擁有、檔名以 `.lock` 結尾、權限不超出 0644 的一般檔案，其餘照舊拒絕；規則寫回 `docs/m4-spec.md` 的共用 store 條文。 |

加上鎖檔修正後的第二次 CI：linux 的 `test` 步驟通過（上一輪失敗的 `r105_f8…startup_layout` 與新增的兩個鎖檔測試都在這一步），container、policy 通過；另有兩個失敗：

| 失敗的測試 | 判定 | 依據與處置 |
|---|---|---|
| windows：`m5_jpv8_provider_unavailable_records_missing_never_blocks_dispatch` | 測試問題 | 測試把 worker 的時鐘固定在每輪開始的時間，假 provider 的呼叫紀錄用即時時鐘；時間戳檢查只容許前後 1 秒，呼叫執行緒在負載下被延遲超過 1 秒時，紀錄被判無效、結果變成 MalformedReply。正式環境兩邊都用即時時鐘。這是從程式推得的機制，斷言沒有印出實際的結果值。列入 M6。 |
| linux：`s16_tier_trace_recorded_in_selection_trace` | **根因未確認** | 預先放入的 build job 結束時沒有 candidate，之後的選模被拒絕；job 結束的原因沒有印出。runner 上四次執行失敗一次；在容器內以相同的 git 2.56.1 連跑 38 次、本機 24 次都通過，沒有找到產品缺陷的證據。owner 2026-12-03 裁決：加註後合併，列入 M6——先讓這個測試在失敗時印出 job 結束的原因。 |

另外，以 git 2.56.1 在容器內連跑時，`r105_f8…startup_layout` 仍有 30 次中 2 次失敗：測試自己走訪 objects 的輔助函式撞到背景自動維護的鎖檔。這個測試的 git 呼叫已關閉自動維護，同條件 60 次全過。

linux 的 root-mode 與其後的步驟，到這個 PR 為止仍沒有在 runner 上執行過（前面的 test-support 步驟每次都有一個測試失敗）。這一步在 runner 上要 50～80 分鐘，任何一個測試失敗就跳過其後九個步驟；把它拆開列入 M6。

## 附錄 A：T1 試跑問題回顧（截至 2026-11-17，歷史草稿原文）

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

## 附錄 B：v5 凍結前的裁決與已知限制（2026-11-18，歷史草稿原文）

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
