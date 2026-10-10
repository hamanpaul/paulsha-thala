# paulsha-thala M3 實作規格（v0.3.10 計畫 · M3 Bootstrap Execution / Agent & Skill Discovery）— 定稿草案

> **版本**：M3 規格 v0.1（草案，待 owner 複核 §14.1）。**日期**：2026-10-10。**來源計畫版本**：`docs/refactor-plan-v0.3.10.txt`（v0.3.10）。
> **產出流程**：三份獨立草稿（A contract-first／B failure-first／C operator-first）→ 三位評審（總分 B 40.5／43／44.5、A 41／41／43.5、C 37.5／37.5／38；兩票 B 勝）→ 合成稿：**以 B（故障優先）為主幹**，移植三位評審列出的全部 grafts（§0.3），逐條處置全部 blockers（§0.4）→ 對抗審查 51 條 findings（correctness 16、implementability 23、plan-conformance 12）→ 本定稿草案：成立者已修進對應章節，逐條判定與處置見 §15「審查回應」；解不了的進 §14 並附暫定做法。§14.1 全部列為暫定裁決、待 owner 複核。
> **檔案落點**：審定後為 `docs/m3-spec.md`（本稿只寫在工作流輸出路徑，未改 repo）。
> **引用慣例**：`§／L` 對應 `docs/refactor-plan-v0.3.10.txt`；`m1 §／L` 對應 `docs/m1-spec.md`；`m2 §／L` 對應 `docs/m2-spec.md`（以 `feature/m2-core` `b919b15` 版行號為準）；程式引用附相對 repo 路徑與行號（2026-10-10 grep）。範圍筆記以 `$HOME/.claude/jobs/c6c6504f/tmp/m3-scope.md` 表示（R-21：本文件不出現任何個人絕對路徑）。
> **鐵律對照**：唯一規範來源為計畫；與計畫衝突者記錄於 §0.5，不翻案。M1／M2 §13.4 已裁決項不翻案；§13.1 暫定裁決沿用。範圍以 §18 M3 列（L2097–2135）為準、不刪減，§9.2 M3 exit gate（L809–813）同列（§1）。P1 命名：所有新 pub 型別在 §4 code block 宣告、§4.X 依字母排序集中再宣告；散文中以反引號出現的非型別名稱集中列在 §4.11 的 `text` code block。每條出關條件至少一個具名測試（§12.3）。thala-domain 零 I/O（purity lint 不變）。測試不得讀寫真實 `$HOME`／使用者 git 設定／網路，fake harness、temp HOME、skills root、runtime root、state db 全部可注入（§12.0）。
> **repo 前提（前置，非工作包）**：`feature/m2-core` 已合併 M2 WP6／WP7／WP9 與 `m2-adv-git-hygiene`（`b919b15`）；`m2-adv-admission`（`13df055`，未合併）與 `m2-adv-candidate-ref`（未產出）仍在進行。**M3 WP0 開工前 M2 必須出關**（三個 m2-adv 修正包合併、§13.8 對齊），並以合併後程式重新 grep 本規格引用的掛點行號（範圍筆記的 `job.rs` 行號已過期約 +20）；若 M2 收尾另增 migration，本規格 `0004` 順延為「M2 合併後最後一號＋1」（§5.0）。

---

## 0. 併入與修正總表（可稽核）

### 0.1 計畫章節 → 本規格落點

| 計畫章節（行號） | 內容 | 本規格落點 |
|---|---|---|
| §18 M3 列 L2097–2135 | 範圍 S1～S9、出關 E1～E7、明確不做 | §1.2～§1.4（逐條） |
| §9.2 L809–813；R21 L2495 | canonical skills 補齊（M3 exit gate） | §1.3 E8、§9.7、§14.1 Q-14 |
| §11.1 L925–933；L1020–1028 | agent 介面五動作 | §4.2、§4.9、§8 |
| §11.2 L935–937；L1076 | daemon 職責清單（極小） | §2.3、§6.1 |
| §11.3 L939–948；§17C.3 L1762–1771；L1078 | durable runtime envelope 五檔 | §4.3、§6.2 |
| §11.4 L950–952；V4 L604–613、L649 | V4 綁定由 wrapper 帶回 | §6.4、§7.4 |
| §11.5 L954–956；C8 約束 L334–336 | 不依賴 parent pipe、原子寫入 | §6.2、§6.5、F-H 系列 |
| §11.6 L958–960；§17C.6 L1789–1791 | 多 UID、production state 由 Core UID 擁有 | §6.6、§6.9（信任模型）、§14.1 Q-05／Q-36／Q-39 |
| §11.7 L962–964；L1064–1066；§12.4 L1136–1138 | launch 前重查 | §6.3、F-L 系列、§7.2（pending Ready） |
| §11.8 L966–984；L1040–1058 | failure taxonomy | §4.4、§7.6 |
| §11.9 L986–988；C5 L241–250 | selection parity | §7.5、F-C5 系列 |
| C6 L252–256；YAGNI L411 | minimal C6 | §11.5、F-C6 系列 |
| C8 L264–336；§11.11 L994–1002；§17C.7 L1793–1801；§17C.8 L1803–1805 | Core／daemon restart 重接 | §6.7、§6.8、§7.3、F-C8 系列 |
| C3 L221–225；L2108 | #1170／#1306／#1338 regression；#1307 | §7.7、F-R 系列 |
| §11.12 L1004–1018；§17.1 L1526–1535；§17.2 L1537–1557 | discovery、零付費、可用性判定表 | §8 |
| §4A.1 L523–529；§9.1 L796–807；§9.4 L819–825；§9.6 L832–858 | skill 清單、pinning、materialization、used_skills | §9 |
| §17F L1664–1734 | worktree 兩階段、刪除四條件、crash injection、prune、doctor、Cleanup Zero | §10.1～§10.6、F-K 系列 |
| §7.4 L701–707；§7.2 L691–693、L729；L2112 | CLI submit／status／decide／cancel | §10.7 |
| §15 L1371–1450；V7 L623、L655 | monitor 查詢與訂閱、outbox、cursor、derived view | §4.8、§11 |
| §12.6 L1148–1163 | 雙平台 shell contract；budget 流程 | §6.1、§7.8 |
| §17D.2 L1905–1907；L1642 | candidate verification build identity | §7.4.2 |
| §8.2 L751–753；§22 L2763 | gate 定義與 bootstrap | §7.9、§14.1 Q-12 |
| L1070–1072 | 受保護 ref update | §7.10（本機 Merge） |
| §22 L2751–2857 | 開放實作問題 | §14.3（逐項處置） |

### 0.2 M1／M2 推給 M3 的每一項的決定

| 來源 | 項目 | M3 決定 | 落點／測試 |
|---|---|---|---|
| m1 §1.3 L75 | CLI／daemon／socket／monitor transport | 承接：`thala-daemon` crate＋三 bin（§2） | §2、§10.7、§11 |
| m1 §1.3 L79 | §17.2 實際觀測與喚醒 | 承接 discover → snapshot → `decide_availability`；定期刷新留 M4 | §8；`s17_2_*` |
| m1 §1.3 L80 | C6 snapshot 隔離／故障注入 | 承接 minimal C6（無 GitHub 注入，§0.5-6） | §11.5；`c6_*` |
| m1 §1.3 L81 | C8 執行層 | 承接 C8-A／C8-B（非容器版）；C8-C／D 只保留純規則（M4） | §6.7；`c8_a_*`／`c8_b_*` |
| m1 §1.3 L84 | skill 掃描、materialization | 承接 | §9；`s9_*` |
| m1 L1981／m2 L49、L1675 | wp9-gap-05：取消 running job | 承接：`job_cancel_requests` 表＋`CancelReason` 四類＋daemon kill＋結果對帳（§6.10） | `wp9_gap_05_*` |
| m2 §1.4 L140 | daemon／job 執行、submit/status/decide/cancel | 承接；live GitHub **不**承接（§0.5-6） | §6、§7、§10.7 |
| m2 §1.4 L141 | 真 worktree add/remove/prune、crash 真 kill | 承接（failpoint 真 abort＋外部 SIGKILL／TerminateProcess） | §10；F-K 系列 |
| m2 §1.4 L142 | skill 掃描／格式驗證／discover／materialization 證明 | 承接；L823 的證明範圍在 M3 為「送入前＋執行後未變」（§9.4） | §8、§9 |
| m2 §1.4 L143 | doctor／status CLI | status 承接；doctor 承接最小版（§14.1 Q-07） | §10.7 |
| m2 §1.4 L144；§13.4 | candidate ref 到期掃描、JEV 引用查詢 | 再推 M4+（§18 M3 未列）；doctor 只報 candidate ref 數 | §14.2 |
| m2 §1.4 L151 | Merge／CreatePullRequest／CloseIssue／Archive live | Merge 以本機受保護 ref update 實作：直接把 target ref CAS 更新為受測 ship candidate 的 temp_ref commit，回傳並保存 `MergeReceipt`，Core 以 live `GitHistoryPort` 跑 M1 `reconcile_merge`（L1072 單 claim 對帳在 M3 承擔；§7.10、§14.1 Q-16）；其餘三種維持 `m2-not-implemented`；M3 出關的端到端 claim 使用不含 archive 的 plan 變體（§14.1 Q-37） | §7.10、§10.8 |
| m2 §1.4 L152 | 不新增 `SnapshotKind` | 沿用；discover 六欄以 `AgentCapability` additive 欄表達 | §4.5 |
| m2 §13.3 L1651 | #1302 量測契約 | 承接並加固：量測者為 job 之外的 wrapper 父層所 fork、降權為 Core UID 的量測子程序；以不執行 repo 設定外部程式的 plumbing 量測、含 ignored 檔案；凡 `expected_build` 為 Some 的 job 都量測；gate 另須宣告 `exec=` 執行物並解析 realpath（§7.4.2；§14.1 Q-10）。「解析執行物位置」只部分承接（宣告式，不解析 Python `__file__`），記於 §0.5-20 | `c4_1302_live_*` |
| m2 §13.3 L1652 | terminal exit → verdict | 承接；`gate_verdict_from_exit`＋wrapper 強制退出碼保真（§6.2.2） | `c4_379_harvest_*`、`s12_6_gate_exit_fidelity_*` |
| m2 §13.3 L1653 | worktree 交易邊界 | 承接 | §10.1～§10.3 |
| m2 §13.3 L1654 | gate bootstrap | 承接；`.thala/gates/<id>.json`（待 owner） | §7.9 |
| m2 §13.3 L1655 | Resync 執行 | 承接；Core loop 接線，子代 candidate ref 同操作建立（m2-adv-08） | §7.10 |
| m2 §13.5 L1690（m3-todo-01）／wp4-dev-03 L1722／m2-adv-03 L1749 | fixture 專用 store 入口 cfg gate | 承接：`thala-store` feature `fixtures`；grep lint | §5.6；`fixture_only_entrypoints_not_called_outside_fixture_writer` |
| m2 §13.5 L1691（m3-todo-02）／wp5-dev-07 L1729 | production 推導必帶 git | 承接：Core 啟動 `GitCli::open` 失敗不進迴圈；推導包裝只收 `&dyn GitHistoryPort` | §7.1；`s7_2_core_loop_always_passes_git` |
| m2 §13.5 L1692（m3-todo-03）／wp5-dev-13 L1746 | 明確 pin 靜默退休（殘餘缺口） | 承接：facts 附帶 plan 採信當下清單（`adopted_skill_list`），新規則 `stage_required_skill_digests_with_adopted`；`next_step.rs` 的 `input_manifest` 與 `job.rs` 的 `input_manifest_covers_stage` 呼叫點改用新規則（§13.2 第 2 列，需編排者授權） | §4.7、§9.5；`s9_m3_*` |
| m2 §13.5 L1693（m3-todo-04）／wp6-dev-03 L1737 | review evidence surfaces 對齊 | 承接：testkit 新情境 `development_m3()` 預設 `{WorkDiff, Spec}`；M1／M2 預設不改 | §12.1 A；`wp6_dev_03_m3_review_surfaces_exclude_base` |
| m2 §13.5 L1694（m3-todo-05）／wp6-dev-04 L1738 | harvest verdict 形成測試 | 承接 | §7.4.3；`c4_379_harvest_*` |
| m2-adv-01／02 L1747–1748 | evidence admission 綁 subject↔origin input、provenance↔origin | harvest 形成的 evidence 由 origin job 的 `InputManifest`、`Job.persona`、`Job.agent_model` 機械組成，不讀 payload 自報 | §7.4.4；`v4_harvest_evidence_subject_and_provenance_from_job` |
| m2-adv-08 L1754 | Resync／Archive 產物在同一操作內保存 candidate ref（M3 待辦） | Resync 承接（`GitOperation.child_candidate` 預先指派、adapter 同操作建 ref、store 同交易寫 `candidate_refs`）；**Archive 隨 Archive live 一併再推**（Archive 在 M3 仍 not-implemented，不寫自相矛盾的 Archive 測試） | §7.10；`m2_adv_08_resync_child_ref_written_in_same_operation` |
| m2-adv-16 L1762 | `worktree_condition(facts, record)` 供刪除前查詢 | 不改 M2 函式；新增純函式 `worktree_condition_with_exit(facts, record)`：條件 (1) ＝ `liveness Impossible` **或** `facts.exited_process_trees` 含該 job；(2)(3)(4) 與 M2 逐欄相同（property） | §4.7、§10.2；`s17f_4_condition_with_exit_matches_m2_on_234` |
| m2 §13.1 第 9 項 L1631 | crash injection 真 kill | 承接（§10.5 十一切點） | F-K 系列 |
| m2 §13.1 第 13 項 | 空 instance → Unknown | 不改；M3 以 `load_claim_facts_with_runtime` 注入非空值 | §5.4 |
| m2 §13.1 第 1 項 | `LINEAGE_REUSE = true`（Resync 子代沿用父 review evidence 與 approval） | 沿用；若 owner 改判，Resync 後 review 重派，E0 劇本與 job 數期望隨之翻轉（集中於 `development_m3()` 情境） | §10.8 |
| m2 §13.1 第 2 項 | Resync 是機械 git 操作而非 builder job | 沿用：Core 直接執行 `GitOperationPort::execute(Resync)`，不派 agent | §7.10 |
| m2 §13.1 第 4 項 | system git ≥ 2.38、`GIT_CONFIG_NOSYSTEM`＋空 global 隔離 | 沿用並加固（§6.9.4）：thala 端每個 git 呼叫另帶 `-c core.hooksPath=<thala 擁有的空目錄>`、`-c core.fsmonitor=false`、跨 UID 時 `-c safe.directory=<worktree>`／`<repo>`；diff 類加 `--no-ext-diff --no-textconv`；量測改用不套用 filter 的 plumbing；job 內 agent 自己執行的 git 以 job HOME 的 `.gitconfig` 隔離（不讀使用者設定） | §6.9.4、§7.4.2、§9.4 |
| m2 §13.1 第 5 項 | candidate ref 保留 90 天為呼叫端注入常數 | `DaemonConfig.retention_secs`（預設 90 天） | §4.9 |
| m2 §13.1 第 6 項 | #1302 實機量測來源為 M3 wrapper 契約；build-id 格式留 M4 | 承接量測（wrapper 父層）；格式仍留 M4 | §7.4.2 |
| m2 §13.1 第 12 項 | gate 定義來源 `gates.source_commit ∈ target 歷史`；檔名 L2763 開放 | 檔名定為 `.thala/gates/<id>.json`（待 owner） | §7.9、Q-12 |
| m2 §13.6 對齊需求 | m2 §10.1 散文 `worktree_intent_for` 四參數 vs 程式五參數 | M3 一律引用五參數；請編排者修 m2 文字 | §13.6 |

### 0.3 合成紀錄：移植的 grafts 與處置

| # | 來源（評審） | 移植內容 | 落點 | 偏離原 graft 處（若有） |
|---|---|---|---|---|
| G1 | A §4.7／§5.2／§11.1／§11.5（評審 2、3） | 持久化投影表 `derived_views`：Core 每次推導後寫 `DerivedViewRecord`（下一步、問題、進度、launch 拒絕、pending launch）；monitor 與 CLI 只讀；`view_stale`；lint `s15_1_monitor_server_does_not_reference_derivation`；測試 `v7_deleting_derived_views_rebuilt_next_tick`、`s15_1_query_reads_persisted_view_only`、`s7_status_reports_stale_view_instead_of_deriving` | §4.8、§5.2、§11.1 | 取代 B 的 F-E8「monitor 以 projection 函式現算」；B 原 lint 改為 A 的「不得引用推導與投影函式」 |
| G2 | B §12.2 fixture 索引格式（評審 1） | 每條 fixture 有「輸入／期望／反例／平台／重啟者」欄；索引表含檔案與章節 | §6～§11 各表、§12.2 | 主幹本即 B，A／C 移入的測試一律補齊五欄 |
| G3 | B §10.5（評審 1、3） | K1～K11 切點表、K1 補完規則、`assert_no_loss_no_orphan` 六項共同斷言、`crash_point_compiled_out_without_feature`（定稿改為 CI 步驟 `ci_crash_point_compiled_out_without_feature`） | §10.5 | 切點名改為 `CrashPoint` enum（取 A 的型別化 `FaultPoint` 精神），字串名保留為 serde 值 |
| G4 | B §12.0 `thala-fake-harness`（評審 1） | test-support 的 Rust bin，`THALA_FAKE_AS`／`THALA_FAKE_SCENARIO`、argv.log、付費計數檔、執行計數檔；取代 A／C 的 sh／.cmd／.ps1 | §12.0 | — |
| G5 | B §4.11 text code block（評審 1） | 散文出現的非型別名（Windows API、std trait、PowerShell 旗標、既有變體）集中列於 `text` block，使 `m3_spec_prose_types_are_declared` 以 `code.contains` 通過，不改 M1 lint 的 `COMMON_TYPES` | §4.11 | 清單依本稿實際散文重建，並以腳本自檢（§13.1 WP0 驗收） |
| G6 | C §10.2＋B §10.7.3＋A §10.8（評審 1、2、3 互相衝突） | `thala decide` 對應表：答案只用既有 wire 型別、且 `DecisionKind` 其餘欄位可由 facts 機械填入者才支援核准（六種）；需要計畫未定義 payload 者只收 Reject，修訂走 `submit --revise-*`（四種） | §10.7.3、§14.1 Q-30 | 三位評審意見不一：評審 1／3 要十列全映射、評審 2 要 A 的 reject-only。合成取「機械可填」為界（理由見 Q-30） |
| G7 | B §14.1 狀態欄＋Q-33～Q-35（評審 1） | §14.1 每列「狀態＝待 owner 複核」；Q-33（attempt／generation）、Q-34（E7 歸屬）、Q-35（K1 補完） | §14.1 | — |
| G8 | B §6.6／Q-06（評審 1、3） | Windows Job Object：wrapper 自持 handle、名稱含 runtime instance／job@attempt／nonce、daemon 建立後關閉自己的 handle（定稿改為 wrapper 自我 assign、daemon 見 runtime.json 後才關，§6.3）；lint `daemon_reads_env_only_in_bin_main` | §6.6 | 加 C 的兩段備援（§6.6.3）並由 WP3 spike 先行實測（§0.4 B-W） |
| G9 | C §7.2（評審 1） | `JobId = "j-" + hex16(Digest(claim, stage, stage_contract_digest))`、`ReservationId = "r-" + job_id + "@" + attempt` | §7.2 | 單靠確定性 id 擋不住重複 Ready（評審 1 blocker），另加 §7.2.2 pending Ready 規則 |
| G10 | C §13.2 授權表第 6 列（評審 1） | Merge 實作時 `crates/thala-git/tests/operation.rs:398` `git_unimplemented_operations_are_rejected_not_unknown` 需把 Merge 移出迴圈 | §13.2 第 8 列 | — |
| G11 | C §10.1 `worktree_condition_with_exit`（評審 1） | 新純函式承接 daemon 退出事實，property「(2)(3)(4) 與 `worktree_condition` 逐欄相同」；不改 M2 函式與 M1 enum | §4.7、§10.2 | 簽名取 `(facts, record)`：退出事實已在 `facts.exited_process_trees`，不另傳布林 |
| G12 | C §10.1 第 1 步＋§10.4（評審 1、2、3） | `git worktree add` 非 crash 失敗的處置（保留 intent、hint `launch_refused`、`Diagnostic::ResourcePolicy`、doctor、job 維持 Ready、可 cancel）；操作者走查 E2E（Linux 完整＋Windows PowerShell smoke） | §10.1、§10.8 | 走查改用 plan 變體 `development_m3_local`（Q-37），並加入 C8 雙殺步驟與 cancel 步驟 |
| G13 | C §11.5、§6.7（評審 1、2、3） | Core tick 逐 claim 取 `Result`（`c6_one_claim_facts_error_does_not_stop_tick`）、壞投影列隔離（`c6_corrupt_derived_view_row_isolated_to_that_claim`）、daemon 重啟認養存活 Core、`THALA_RUNTIME_INSTANCE_ID` supervisor 注入、`s15_2_cursor_replay_has_no_gap_under_concurrent_writes`、per-persona 預設逾時（builder 3600／reviewer 1800／planner 900） | §6.7、§6.8、§7.1、§11.2、§11.5 | 注入優先序寫成規則（§6.8），回應評審 3 blocker |
| G14 | A §6.2 第 4 步、§9.5、Q-26（評審 2） | per-job HOME：launch 時把 pinned 清單全部 Valid skill 自內容定址快取複製到 job HOME（Windows 不建 symlink），重算 digest 寫入 `LaunchRecord.materialized_skills`；HOME 指向 job HOME；只複製 harness 命令表 `credential_files` 列出的檔（0600）；標明提前 M4 L2148 最小版 | §6.2、§9.4、§14.1 Q-27 | 評審 3 反向要求沿用 B 的「不隔離 HOME」；合成採評審 2（L823 證明需要），但 credential 來源 `credential_source_home` 必可注入、測試只用 temp HOME，回應評審 3 的政策疑慮（理由見 Q-27） |
| G15 | A §8.4（評審 2） | `LoginState::Unknown` → `credential_ok=false` → `UnavailableDoctor`；未提供 LoginStatus 命令的 harness 一律 doctor；風險節明寫 fake 全綠不代表真實 harness 可用 | §4.2、§8.4、§14.4 | 取代 B 的「login Unknown 視為可用」。**定稿撤回**：與計畫 L1539／L1553／L1557 衝突且形成死鎖（審查回應第 46 條），改回計畫原文：login Unknown 視同可用並標「登入未知」，真實 job 回 AuthRequired 才轉 LoggedOut（§0.5-22、§8.4） |
| G16 | A §4.3／§4.4 純函式（評審 2） | `rediscover_decision` 判定表、`classify_failure`、`actual_build_from_location`（含 A `actual_build_from_load` 的條件）、`path_within`、`launch_recheck_for`、`quota_after_job`、`cancel_targets` 的簽名與表驅動案例；A 的 `ProcessFacts` 與 `tree_member_count == Some(0)` 條件併入 inspect | §4.3、§4.4 | B 的 12 列真值表保留為主表；A 的 `RuntimeFacts`（daemon→Core IPC 輸入）不移植：本稿 Core↔daemon 無 IPC，退出事實走 `process_tree_exits` 表 |
| G17 | A §12 D、§13 RULES（評審 2） | lint `daemon_calls_only_runtime_writer_entry_points`、`core_and_cli_do_not_call_runtime_writer_entry_points`；WP 驗收「Windows job log 中 `windows_` 測試數 > 0」 | §5.4、§12.1 E、§13.1 | — |
| G18 | A §13 WP2／WP3 切法（評審 3） | WP2 只含 0004 SQL、migrate、schema、immutability 與 SQL 層測試（可與 WP1 平行）；WP4 才寫 store API（依賴 WP1 與 WP2）；WP0 預先宣告全部 `pub mod` 空檔 | §13.3 | 包號依本稿順序重編 |
| G19 | A §4.X 完整型別（評審 3） | `AgentStatusView`、`MonitorProtocolVersion`、`MonitorError::CursorExpired`、`DoctorKind`、`ProcessFacts`、`StoreError` 新變體、`Subscribe`／`RuntimeStatus`／`Doctor` 三查詢 | §4.3、§4.8、§4.11 | `RuntimeStatus` 不帶 `refresh`（評審 3 指出唯讀 monitor 內觸發寫入不乾淨；refresh 改由 CLI 先 discover 再查詢，沿 B §8.7）；`DoctorKind` 由十一類擴為十四類（定稿再加 `SnapshotIsolated` 為十五類） |
| G20 | A §6.7、§6.8（評審 3） | Core 單例鎖（`core.lock`＋identity 判活）、Core 死亡 backoff（1、2、4…上限 60 s；連續 10 次在 30 s 內死亡即停止並寫 doctor）、daemon 重啟沿用存活 Core；`cancel.json` 與 `CancelReason` 四類表 | §6.7、§6.10 | — |
| G21 | B 自身修正（評審 2） | WP 相依：`AgentPort` trait 骨架與 `thala-fake-harness` 移到 daemon-platform 包，使 wrapper 可編譯；§4.X 白名單依字母排序 | §13.3、§4.X | — |
| G22 | B Q-27 反向要求（評審 3） | 「無 fixture 可倒推的機制不做」原則保留；但 HOME 隔離改採 G14（見該列理由） | §14.1 Q-27 | 部分不採：理由見 Q-27 |

### 0.4 合成紀錄：blockers 處置

| # | blocker（評審） | 處置 | 落點 |
|---|---|---|---|
| B-1 | 【評審 1】dispatch 後未 launch 的 current Ready 列不被推導視為進行中（`next_step.rs:2862–2869` attempt＝同 stage `max(attempt)+1`；`:746–776` `running_current` 只收 `Launched`），下一輪會再派 attempt+1、重複 Reserve | **不改 M1 推導**；Core 每 tick 在派工前呼叫新純函式 `reconcile_pending_ready(facts, actions)`：同 stage 有 current Ready 列且推導的 ReadyJob 綁定（除 attempt 外）相同 → 不派新列、投影改寫為「等待 launch」；綁定不同或推導不再要求 → 舊列 `is_current=0`＋依 M1 ledger 狀態鏈合法收帳（Bind→Settle(0)→Release，§7.8；同交易），再派新列。測試 `s7_2_pending_ready_job_not_redispatched`、`s12_reserve_not_duplicated_on_refused_launch`、`s7_2_superseded_ready_job_releases_reservation`、property `s7_2_reconcile_pending_ready_never_two_current_ready_per_stage` | §4.4、§7.2.2、§14.1 Q-38 |
| B-2 | 【評審 1】root daemon 與 Core UID 都寫 SQLite，root 先開會建出 root 擁有的 `-wal`／`-shm` | 規則：(1) state db 只由 Core UID 建立（`thala-core --init` 或首次啟動），daemon 在 root 模式下若 db 不存在或 owner ≠ `core_uid` 拒絕啟動；(2) daemon 開檔後與每次 checkpoint 後 `ensure_db_sidecar_ownership`（`-wal`／`-shm`／`-journal` 若存在且 owner ≠ db owner → `fchown` 為 db owner，失敗即拒絕寫入並 doctor）；(3) 依賴並以測試確認 SQLite unix VFS 在 euid 0 時把新建的 WAL／SHM／journal chown 為 db owner 的既有行為；(4) 預先授權的第二方案（Q-39）：daemon 常態 `seteuid(core_uid)`、只在 spawn wrapper 時暫回 euid 0。測試 `s11_6_root_daemon_db_sidecars_owned_by_core_uid`（`#[ignore]`＋CI sudo 步驟）、`s11_6_daemon_refuses_root_mode_when_db_owner_mismatch` | §6.9.3、§14.1 Q-39 |
| B-3 | 【評審 1】Merge 實作使 `operation.rs:398` 測試紅；A、B 宣稱不改 | 列入 §13.2 授權表第 8 列（G10）；迴圈改為 `[CreatePullRequest, CloseIssue, Archive]`，Merge 另由 `git_merge_local_cas_receipt` 覆蓋 | §13.2 |
| B-4 | 【評審 1、2、3】Archive 未實作，development plan 的 `required_closing_operations` 含 archive（`crates/thala-testkit/plans/development_m2.json:18`），claim 無法自動 done；B 的 Archive 測試自相矛盾 | owner 裁決前的暫定（Q-37）：M3 出關的端到端 claim 使用新 plan 變體 `development_m3_local.json`（`required_closing_operations = ["delete_branch","create_candidate_ref"]`，其餘與 development 相同）並要求走到 `Close(Done)`；預設 development plan 只要求走到 ship candidate＋Merge，之後由推導依 M1／M2 規則呈現 Archive not-implemented 的結果（不宣稱 done）；刪除 B 的 `m2_adv_08_archive_*` 測試，Archive 子代 ref 隨 Archive live 再推 | §7.10、§10.8、§14.1 Q-37 |
| B-5 | 【評審 1、3】三 harness 的登入／額度／model 命令、agy CLI 名、實際 model 回報位置計畫未定義；login Unknown 語意三份不一 | 統一為 fail-closed（G15）；M3 出關以 fake harness 證明機制；**dogfood 前置**：owner 填寫 §14.5 的「harness 命令表填表責任」清單（每 harness 七欄），未填者該 harness 在真實環境恆為 `UnavailableDoctor`，且 `identity_pointer` 未填 → 每個 job `ContractViolation`（C5 fail-closed 的直接後果，風險節明示） | §8.2、§14.5 |
| B-6 | 【評審 1、3】unsafe 與 Linux session 取捨 | 採 B：daemon crate 自有 `unsafe_code = "deny"`，只在 `src/platform/` 下 `unix*.rs`／`windows*.rs` 允許；Linux 在 `pre_exec` 呼叫 `setsid()`（符合 L1032「session/group」）；lint `unsafe_only_in_platform_modules`；CI Linux 加 `x86_64-pc-windows-gnu` clippy；全部寫入 WP0（Q-25 待 owner 裁決） | §2.2、§14.1 Q-25 |
| B-W | 【評審 1、2、3】Windows 只能 CI 驗；Job Object 名稱在所有 handle 關閉後能否重開未實證 | 新增 WP3 `m3-windows-spike`（WP0 後、與 WP1／WP2 平行）：Job Object 以名稱重開、Named Pipe round trip、pwsh 版本與原生命令退出碼；spike 結果依 §6.6.3 的決策規則選定主方案或預先授權的第一備援（第二備援非 Job Object，需 owner 裁決，審查回應第 44 條）；每包驗收要求 Windows job log 中 `windows_` 測試數 > 0 | §6.6.3、§13.3 WP3 |
| B-P | 【評審 1、3】M2 修正包未合併 | 列為前置（文件開頭）；WP0 驗收含「重新 grep 掛點並回報差異」；0004 編號可順延 | 文件開頭、§5.0、§13.3 WP0 |
| B-F | 【評審 2】terminal.json／runtime.json 可被 job 偽造（nonce 非祕密；runtime 目錄 job 可寫） | 信任模型（§6.9）：(1) wrapper 父層保持 daemon 身分（root 模式為 root），只對子 shell 降權；(2) runtime 目錄 owner＝daemon UID、group＝Core group、0750，job UID 不可讀寫；(3) 每 attempt 一把 32 bytes 金鑰只放在 job 不可讀的 `launch.json`，`terminal.json` 帶 `mac = HMAC-SHA256(key, canonical body)`，Core 驗 MAC 不符 → `Failed(OutputInvalid)`；(4) wrapper 在 process tree（以 session 判定，§6.2.3）只剩自己時才量測並寫 terminal；`rediscover_decision` 對存活 process 永不回 `Harvestable`；(5) MAC 驗證先於採信 terminal 的任何欄位（含 `timed_out`，§7.4.1）。測試 `s11_4_terminal_mac_mismatch_is_output_invalid`、`s11_4_runtime_dir_not_writable_by_job_uid`（root）、`c8_harvest_never_while_tree_alive` | §4.3、§6.9、§7.4.1 |
| B-U | 【評審 2】同 UID 模式沒有隔離仍照常接受 evidence | 信任等級 `JobIsolation`：非 root 或 Windows 時，daemon **預設不 launch 任何 job**（觀察模式：discover、status、monitor 照常；doctor `UidSeparationUnavailable`）；設定 `same_uid_opt_in = true` 才派工，且每筆 `job_results.isolation = 'same_uid_opt_in'`（可稽核）。測試 `s11_6_same_uid_without_opt_in_launches_nothing`、`s11_6_same_uid_opt_in_results_marked` | §6.9.2、§14.1 Q-36 |
| B-1302 | 【評審 2】#1302 量測可繞過（job 側量測、job 控制 git 環境、`status --porcelain` 不含 ignored、target 可預置） | 量測者為 wrapper 父層 fork 出的 Core UID 子程序（job 之外、process tree 已空後；定稿改用 plumbing 與 hooksPath／safe.directory 防護，§6.9.4）；git 以隔離環境執行（`GIT_CONFIG_NOSYSTEM=1`、`GIT_CONFIG_GLOBAL` 空檔、清除 `GIT_DIR`／`GIT_WORK_TREE`／`GIT_INDEX_FILE`／`GIT_CONFIG_PARAMETERS`、`-c core.fsmonitor=false`）；launch 前 worktree 必須「含 ignored 全空」（daemon 新建的乾淨 checkout，排除預置產物）；執行後 tracked 內容不得變、`HEAD^{tree}` 等於 launch 時；`CARGO_TARGET_DIR` 由 env 強制為 worktree 內（env 優先於 `.cargo/config.toml` 的 `build.target-dir`）；gate 執行物只能來自 gate 定義宣告的產物目錄。同 UID 模式下量測與 job 同 UID，信任等級依 B-U 標記 | §7.4.2、§14.1 Q-10 |
| B-X | 【評審 2】gate 退出碼保真（多命令／管線只回最後一條；pwsh -Command 原生命令退出碼不保證） | wrapper 對 bash 前置 `set -euo pipefail`；Windows 只接受 pwsh ≥ 7.4（定稿由 7.3 上修：`$PSNativeCommandUseErrorActionPreference` 在 7.3 仍為實驗功能，審查回應第 34 條），前置 `$ErrorActionPreference='Stop'; $PSNativeCommandUseErrorActionPreference=$true` 並以 `exit $LASTEXITCODE` 收尾；pwsh 缺或版本不足 → gate job 不 launch（`ExecutorConfig`，doctor）。反例測試 `s12_6_gate_exit_fidelity_bash_sequence_and_pipeline`、`s12_6_windows_gate_exit_fidelity_pwsh_native`、`s12_6_windows_powershell_5_refused_for_gate` | §6.2.2、§14.1 Q-26 |
| B-S | 【評審 2】skill 使用與送進 harness 內容的證明不完整 | wrapper 父層在 job 結束後重算 job HOME 內 materialized skill 的 digest，不符 → `Failed(InputMutation)`；規格明寫 L823 在 M3 只能證明「送入前內容＝snapshot 且執行後未被改動」，harness 實際讀取內容的證明留後續（used_skills 仍為 adapter 解析的回報） | §9.4、§9.6；`s9_4_skill_mutated_during_job_is_input_mutation` |
| B-K | 【評審 2】`Undetermined`／`KeepForDoctor` 沒有解除路徑 | `thala doctor --confirm-absent <job>@<attempt> --reason <text>`：當下 inspect 不為 `Alive` 才接受。定稿修正（審查回應第 38、45 條）：Launched＋`Unreadable` 時寫 `process_tree_exits(origin='manual_recovery')`，Core 合成 `Failed(ExecutorConfig)`（→ Blocked，不產生新 attempt），worktree 搬隔離目錄而不刪；Ready 且只有 launch.json 時 nonce 掃描無 process 才 `AbandonUnlaunched`。`thala cancel` 對含判定不了 job 的 claim 照常結案。runtime epoch 改變時**仍須 probe 確認舊 process 已不存在**才 `ConfirmedAbsent`（§6.7、§6.8） | §6.7.2、§10.7.6；`c8_undetermined_job_exits_via_doctor_confirm_absent`、`c8_confirm_absent_refused_while_alive` |
| B-SD | 【評審 3】daemon 優雅關閉與就緒性 | SIGTERM／SIGINT（Windows Ctrl+C／Ctrl+Break）：停止 launch、monitor 停止接新連線、通知 Core 結束當前交易後退出、**不殺 job**、刪 `daemon-ready.json`、exit 0；就緒＝啟動序列完成後原子寫 `<state_dir>/daemon-ready.json`；log 一律寫 stderr（可加 `--log-file`）。測試 `s11_2_daemon_sigterm_leaves_jobs_running`、`s11_2_daemon_ready_file_after_startup` | §6.1.2 |
| B-RI | 【評審 3】容器內 boot_id 等於主機 | runtime instance 來源優先序：`THALA_RUNTIME_INSTANCE_ID`（supervisor 注入）＞ 開機 epoch（Linux boot_id、Windows 開機計數 `BootId`；定稿不再用四捨五入的開機時間）；新 instance 只在前一 instance 的 launched job 全部確認結束後才寫入（§6.8）；M4 換成 container start token；測試 `s17c_8_injected_runtime_instance_overrides_boot_epoch` | §6.8、§14.1 Q-18 |
| B-OB | 【評審 3】chaos 時觀察面存活 | monitor 在 daemon thread；monitor 不可達時 `thala status` 降級為唯讀 SQLite 直讀 `derived_views` 與 snapshots，輸出標 `degraded=true`、各 claim 照實 `view_stale`。測試 `s15_cli_status_degrades_to_read_only_sqlite_when_monitor_down` | §10.7.4、§11.3 |
| B-CAP | 【評審 3】八張 claim 平行的容量與公平性未量化 | 設定 `worktree_capacity`（預設 8；供 M2 `workspace_capacity` 推導上限）；Core 每 tick 寫 `<state_dir>/core-tick.json`（`TickStatsView`：tick 耗時、最慢 claim 載入耗時、open claim 數、live job 數、live worktree 數），status 顯示、超過門檻（tick > 5 s）進 doctor `TickSlow`；交易內禁 process／git I/O（lint）；雙寫者壓力測試 `s5_dual_writer_stress_no_busy_error`；容量觀測 smoke `c6_eight_claims_parallel_tick_budget`（非出關） | §7.1、§11.4、§12.1 |
| B-UNI | 【評審 3】三份互相矛盾須統一 | (a) cancel 結果：每個已 launch 的 attempt 恰一列結果——有 terminal 照收，無 terminal 合成 `Failed(ProcessCrash)`；non-current 一律 HistoryOnly；`Timeout` 取消的 job 仍 current，合成 `Failed(Timeout)` → Retry。(b) runtime 目錄：`job-<job_id>@<attempt>`。(c) CLI 寫入：直接經 store 交易入口寫 SQLite（無 Core endpoint）。(d) gate stage：`LaunchKind::Gate`，不經 harness。(e) Archive：not-implemented（B-4） | §6.2、§6.10、§7.9、§10.7 |
| B-DW | 【評審 3】兩個 SQLite 寫入者鎖競爭 | 寫入者分工表（§5.4）＋lint；全部入口 `BEGIN IMMEDIATE`、`busy_timeout=5000`、交易內不得做 process／git I/O；`s5_dual_writer_stress_no_busy_error` | §5.4 |

### 0.5 計畫內部衝突與對編排者預設的偏離（記錄，不翻案）

1. **§11.1 L933 vs §18 L2100**：L933「v1/MVP 至少 Codex、Claude、pi；agy 在後續由 Thala 自己補」為 v0.3.6 殘文，與 L138、L1028、L1592、L2654、§18 M3 L2100 相反。以 §18 為準：M3 做 Codex／Claude／agy；pi 屬 M4（L2144），M3 明確不做（L2135）。
2. **§9.2 L809 與 R21 L2495 vs §18 M3 出關欄 L2120–2132**：canonical skills 補齊寫明「M3 Exit Gate」，§18 出關欄未列；§18 自述「不得以整併為理由刪掉既有要求」（L2027）。本規格列為 E8（§1.3），交付形式待 owner（Q-14）。R21 寫「Cortex usage」、§9.2 寫「Thala usage」，以 §9.2 為準。
3. **monitor 歸屬**：§18 M3 L2110／§17B.1 L1604「必須」vs §20 R09 L2483、§21 L2590「M4 foundation」。以 §18 為準。
4. **§20 R05／R06／R14／R20／R23／R24「M3 contract」（L2479–2498）vs §18 M3 範圍未提**：以 M1 既有介面視為 contract 已存在，M3 不加 I/O（Q-15）。
5. **§21.1 L2624「§18.5 M3～M6」**：引用已不存在的小節；本規格一律引用 L2097–2135。
6. **m2 §1.4 L151「（M3 live GitHub）」vs §18**：§18 M3 無 forge 項；M4 列 GitHub conditional refresh（L2154）。M3 不接 forge；C6 原文的 GitHub 403/429（L256）在 M3 無 live 來源，minimal C6 以其餘注入代替（§11.5），GitHub 版再推 M4。
7. **runtime instance（Q-18）**：編排者預設「daemon 啟動時產生 runtime instance id」與 C8-B L290、§17C.7 L1797、§17C.8 L1805「Core/daemon 單獨重啟不改」衝突；改採 **load-or-create，以 runtime epoch 為鍵**，並加 supervisor 注入優先（§6.8）。
8. **runtime 目錄粒度**：計畫 `/claim/runtime/job-<id>/`（L941）未說 `<id>` 是否含 attempt；本規格令 `<id>` ＝ `<job_id>@<attempt>`（與 M2 `WorktreeIntent.id` 同形），保留計畫字面形狀。
9. **volume 名稱**：/claim（L941、L1781）vs /work（L1858）；M3 非容器，runtime root 一律可注入。
10. **launch 重查六項 vs `LaunchRecheck` 五 bool**：L964 列六項（job、attempt 分列），M1 合併為 `job_current`（m1 §13.4 不翻案）；M3 以 `JobRef` 比對同時涵蓋兩者（§6.3）。
11. **attempt 與 generation**：C8-C L308 說「新的 generation」、§11.11 L1000／§17C.7 L1799 說「新 attempt」。M3：ConfirmedAbsent 後推導以 Retry 產生 attempt+1，新 Job 的 `generation = generation_after(前一 attempt.generation, ConfirmedAbsent)`；同 instance 的 crash 只產生 attempt+1、generation 不變（Q-33）。
12. **crash injection 歸屬**：L1701 未標里程碑、§18 M3 出關未列、M5 L2206 列容器內故障注入；m2 §13.1 第 9 項「真 kill 歸 M3／M5」。M3 承接非容器版（§10.5），M5 容器版重驗。
13. **minimal C6（M3 L2106）vs C6 execution subset（M4 L2162）**：分界計畫未定義；本規格：minimal＝§11.5 單機可注入的故障，M4 在容器內重驗並加 GitHub。C5／C8-A／C8-B 同理：M3 首次通過不等於 M4 通過。
14. **#1307 無定義**：全文只在 L2108 出現；本規格以「長 job 不堵 control plane」自定 fixture（F-R2），待 owner 確認。
15. **§17.2 空集合 → pi**（L1555）：M3 不接 pi，空集合直接 `Blocked{NoEligibleAgentModel}`，與 M4 不同（F-A8）。
16. **§11.6 L960「單一 container 內至少分 Core、builder、reviewer、candidate-test UID」vs M3 非容器**：M3 的多 UID 為條件式（Linux root 才啟用）；同 UID 模式以 B-U 的 opt-in 表達信任降級，不宣稱等價（Q-05、Q-36）。
17. **budget（L2146 列 M4）vs launch 重查要求 reservation 有效（L964）**：M3 提前最小版（Q-13）。
18. **attempt HOME／credential（L2148 列 M4）vs L823 materialization 證明**：M3 提前最小版（Q-27）。

以下 19～28 為對抗審查後新增（§15）：

19. **runtime instance 改變 ≠ 舊 job 已死（C8-C L308、§11.11 L1000、§17C.7 L1799、L1032、§17C.8 L1805）**：合成稿以「instance 不同」直接判 ConfirmedAbsent，違反「確認 job 已不存在後才新 attempt」。定稿：instance 不同時仍以 PID＋start time＋nonce probe，只有 Exited／ForeignProcess（tree 成員 0）才 ConfirmedAbsent；且新 instance 只在前一 instance 的全部 launched 未收取 job 都確認結束後才寫入 `runtime_instances`（§6.8 閘門），M1 `liveness` 遇 instance 不同即回 Impossible 的規則因此不必翻案。Windows epoch 改用開機計數（`BootId`）而非四捨五入的開機時間，避免同一次開機內翻轉（L1805）。
20. **#1302「解析執行物位置」只部分承接（m2 §13.3 L1651、§17D.2 L1907）**：M3 以 gate 定義宣告 `exec=<相對路徑>`、job PATH 限縮為 worktree 執行物目錄＋設定列出的 toolchain＋最小系統目錄、宣告執行物 realpath 必須在 worktree 內來證明；未宣告 → `actual_build=None`。不解析 Python `__file__` 等直譯器載入位置；gate 命令若以絕對路徑呼叫 worktree 外的已安裝產物，屬 gate 定義（取自 target base、受 review）的問題而非候選竄改，M3 不防。剩餘缺口交 owner（Q-10）。
21. **confirm-absent 與 L1699 條件 (1)、L1032**：計畫要求以 PID＋start time＋nonce 確認退出、「真正死亡才新 attempt」。定稿：`Unreadable` 時主 agent 的確認只用來釋放 slot／reservation 與讓 claim 可結案，Core 合成 `Failed(ExecutorConfig)`（→ `Blocked{JobRecoveryBlocked(ExecutorConfig)}`，不產生新 attempt），worktree 搬隔離目錄、不刪（§6.7.2、Q-41）。
22. **login Unknown（§17.2 L1539、L1553、L1557）**：合成稿 G15 把 Unknown 視為不可用，與「unknown 視為可用、真實 job 是最終裁判」衝突且死鎖（Unknown 不派工 → 永遠得不到真實 job 訊號）。定稿以計畫為準：`cli_present ∧ login ≠ LoggedOut` → `credential_ok`，status 標「登入未知」；真實 job 回 AuthRequired → 寫 LoggedOut（§8.4、Q-22）。
23. **ModelList 命令（L1014 封閉列舉四種免費訊號）**：合成稿另設 ModelList 命令，超出 L1014。定稿刪除 `HarnessCommandKind::ModelList`；可用 model 只來自命令表的宣告清單，status 對未經真實 job 觀測的 model 標「未驗證」（E3／L1018 的「實際可用性」以 label 誠實呈現，§8.7）。
24. **skill 掃描執行者與時機（§9.6 L835「daemon 啟動時與定期」、§18 M4 L2142）**：定稿由 Core 在啟動與每個 tick 推導前掃描（daemon 不掃），理由是掃描必須排在推導之前（E4-2）；這同時提前 M4 L2142 的 skill 部分（Q-02）。
25. **E9（§18 M4 出關 L2170）提前到 M3**：L1016 屬 §11.12 正文，且 M3 status 已有即時 discover；提前理由記 Q-45。
26. **Windows 第二備援（S2 L2102、E5 L2128、L1032 皆寫 Job Object）**：非 Job Object 方案不得預先授權宣稱 E5 通過；spike 主方案與第一備援皆失敗時以計畫衝突回報 owner（§6.6.3）。
27. **最小權限（§11.6 L960、§17C.6 L1791、§22.3 L2801）**：wrapper 只保留 kill、降權與寫 terminal 所需的 root；git 量測由 fork 出的 Core UID 子程序執行，讀 job 可寫路徑一律 `O_NOFOLLOW`＋擁有者驗證（§6.9.4）。
28. **required skill 省略（L842）與「每 job 有實際 skill 使用紀錄」（§9.6.1 L858）**：計畫未定義後果。定稿暫定：不能回報 skill 使用的 harness 不得承擔有 required skill 的 stage（eligibility，比照 skill 支援）；能回報但省略 required skill → `Failed(ContractViolation)`；出關報告逐 harness 標示 E4 第四項是否在真實 harness 成立（Q-44）。

---

## 1. 目標與 M3 範圍／出關條件／明確不做

### 1.1 目標
讓 M1／M2 的純規則第一次接上真實 process：daemon 以指定 UID 在 bash／PowerShell 啟動 job、寫 durable runtime envelope、在 Core 或 daemon 被殺後重接同一 attempt；Core loop 收取 terminal 結果形成 evidence；三個訂閱 agent 以零付費 discover；skill 清單掃描並 pin；worktree 真正建立／登記／清理；CLI 與 monitor 只投影 Core 寫下的同一份推導（`derived_views`）。**本規格以故障情境為一等公民**：每條出關條件都以「被殺、被重用、被寫一半、被改掉、被偽造」的 fixture 證明，而不只以 happy path 證明；端到端劇本（§10.8）證明各機制串得起來。

### 1.2 M3 範圍（§18 M3 原文 L2100–2116 逐條；不得刪）

| # | 計畫原文（行號） | 本規格落點 | 主要故障 fixture |
|---|---|---|---|
| S1 | Codex、Claude、agy 三個訂閱 agent 介面；discover 回安裝狀態、版本、可用 model、登入狀態、額度可否讀取、skill 支援（L2100） | §4.2、§8 | F-A1～F-A10、F-Z1～F-Z2 |
| S2 | daemon/job contract；Linux bash、Windows PowerShell；Windows Job Object process-tree contract（L2102）；daemon 極小（L937） | §2.3、§6 | F-SH、F-C8-A1、F-C8-B1～B3、F-P1～P4、F-PT1～PT3 |
| S3 | durable runtime envelope、PID＋start-time＋nonce＋runtime instance、多 UID（L2104） | §4.3、§6.2、§6.8、§6.9 | F-H0～F-H5、F-U1～F-U4、F-T |
| S4 | failure taxonomy、C5 selection parity、minimal C6 fault isolation、C8-A/B（L2106） | §4.4、§7.5、§7.6、§11.5、§6.7 | F-T1～T2、F-C5-1～4、F-C6-1～6、F-C8-* |
| S5 | #1306、#1307、#1338 regression：可恢復錯誤不掉 needs-human；長 job 不堵 control plane；Core restart 不殺 job（L2108） | §7.7 | F-R1～F-R4 |
| S6 | monitor 最小查詢與訂閱：Linux Unix socket、Windows Named Pipe、durable cursor/replay（L2110） | §11 | F-E1～F-E9 |
| S7 | submit/status/decide/cancel（L2112） | §10.7 | F-CLI1～F-CLI6 |
| S8 | daemon 建立/登記/清理 worktree（L2114） | §10.1～§10.6 | K1～K11、F-W1～F-W5 |
| S9 | 自動 skill 清單：掃描 skills 目錄、格式驗證、逐 skill digest、整份清單 digest；job 記實際 skill 使用（L2116） | §9 | F-S1～F-S9 |

### 1.3 出關條件（§18 M3 原文 L2120–2132 逐條＋§9.2 M3 exit gate；每條對應具名測試，全表見 §12.3）

| # | 計畫原文（行號） | 代表測試（每條至少一個；完整清單 §12.3） | 平台 |
|---|---|---|---|
| E1 | Core/daemon restart 可重接同 attempt；stdout/stderr/terminal 不依賴 parent pipe（L2120） | `c8_a_core_kill_reattaches_same_attempt_same_generation`、`c8_b_daemon_sigkill_rediscovers_by_durable_identity`、`s11_5_logs_survive_launcher_death` | Linux＋Windows |
| E2 | model mismatch hard fail；provider 故障不拖垮無依賴 claim（L2122） | `c5_observed_model_mismatch_is_contract_violation`、`c5_unobservable_identity_is_not_silent_success`、`c6_executor_config_corruption_blocks_only_dependent_claim` | Linux＋Windows |
| E3 | thala status 的 agent/model 與實際可用性一致；discovery 全程 0 付費呼叫（L2124；＝§11.12 L1018） | `s11_12_status_agents_equal_availability_table`、`s11_12_zero_paid_calls_argv_subset_of_command_table` | Linux＋Windows |
| E4 | thala status skill 清單正確；新增 skill 後下一個 job 不重啟即可見；每 job 有實際 skill 使用紀錄（L2126；＝§9.6.1 L852–858） | `s9_6_1_status_skill_list_equals_directory`、`s9_6_1_new_skill_visible_to_next_job_without_restart`、`s9_6_1_broken_skill_reported_not_swallowed`、`s9_6_1_every_job_records_list_digest_and_used_skills` | Linux＋Windows |
| E5 | Windows Job Object／Linux process group 行為 fixture 全通（L2128） | `s11_2_linux_process_group_kill_reaches_grandchildren`、`s11_2_linux_setpgid_child_keeps_tree_alive_and_is_killed`、`s11_2_windows_job_object_survives_daemon_exit_and_reopens_by_name`（只有 Job Object 方案算數，§6.6.3） | 各自平台 |
| E6 | Unix socket／Named Pipe query＋cursor 補漏全通（L2130） | `s15_3_unix_socket_query_round_trip`、`s15_3_named_pipe_query_round_trip`、`s15_2_events_after_cursor_replay_then_live_no_gap` | 各自平台＋共同 |
| E7 | builder 不能自行換 branch 或另開未登記 worktree（L2132） | `e7_builder_branch_switch_is_branch_mutation`、`e7_builder_unregistered_worktree_is_branch_mutation_and_isolated` | Linux＋Windows |
| E8 | §9.2 L809–813「M3 Exit Gate：補齊 canonical skills」（七項；§0.5-2） | `s9_2_canonical_skill_fixture_list_valid_and_digest_pinned`（交付形式待 owner，Q-14） | 共同 |
| E9 | §11.12 L1016「移除 credential、登入失效後 snapshot 反映」（§18 列 M4 出關 L2170；M3 先過，提前理由見 §14.1 Q-45） | `s11_12_credential_removed_reflected_on_rediscover` | 共同 |
| E0 | 端到端整合（非計畫出關列；串接 E1～E7 的驗收劇本，Q-37） | `m3_operator_walkthrough_development_claim_end_to_end`（Linux）、`m3_operator_walkthrough_powershell_smoke`（Windows） | 各自平台 |

### 1.4 明確不做（§18 M3 L2135＋M4 邊界＋本規格 YAGNI）
- **L2135 原文**：不做 pi production fallback；不做 container production deployment；不做遠端主機。
- **M4 項目不提前**（除 §14.1 列明提前理由者）：單一 image（L2140）；daemon 定期刷新 agent snapshot（L2142；M3 只做啟動時盤點＋每次 launch 前重讀額度＋status 觸發 discover，§8.1；skill 部分因 E4-2 由 Core 每 tick 掃描而提前，§9.1、Q-02）；pi／weekly quota snapshot（L2144）；真實 usage 結算（L2146；M3 只寫 reserve／bind／settle 且金額＝估計值，§7.8，Q-13 提前理由）；attempt HOME／config／credential 完整最小化（L2148；M3 只做 per-job HOME＋清單列出的憑證檔複製，Q-27 提前理由）；Core hot release、C8-C／D（L2150）；live merge queue 多 claim CAS（L2152；M3 只做單 claim 的本機受保護 ref update Merge 與該 claim 的 V8 receipt 對帳，Q-16）；GitHub conditional refresh（L2154）；C9 installer（L2156）；doctor 磁碟用量（L2158）；service 註冊。
- **service 註冊**（systemd／Windows service）：不做（§22 L2758、L2771；M4／M7）。M3 daemon 為前景程式（§6.1.2 定義就緒與優雅關閉，供 M4 thala-init 接手）。
- **Tokio／async**：不引入（§22 L2757；Q-21）。
- **thala-init／tini**：不做（§17C.1 L1743–1756 屬 M4 容器拓樸）；M3 的 daemon 重啟者在測試中由 harness 扮演（Q-04）。
- **`thala estimate <draft>`**（L898）：不做（A→B production 化在 M7，L2272）。
- **候選 ref 到期掃描排程、JEV 資料集引用查詢**（L2856）：不做（§14.2）。
- **filesystem watch**：不做（§22.6 L2840 YAGNI；以每 tick 掃描＋digest 比對達成 E4）。
- **Archive、CreatePullRequest、CloseIssue 的 live 實作**：不做（Q-16、Q-37）。
- **monitor 完整八項中的 ListAttention、InspectCandidate、InspectEvidence 的獨立查詢名**：不做（§15.1 六項為最小；inspect 以 `InspectTarget` 涵蓋 job／candidate／evidence，Q-08）。
- **不得新增** `FailureClass` 變體、`SnapshotKind` 變體、`LaunchRefusal` 變體或任何「需要人工」類的 `BlockedReason` 變體（DDL CHECK、m2 §1.4 L152、命名黑名單）。
- **不改 M1 推導**（`next_step.rs`）：pending Ready 的處置在 Core 端以新純函式完成（§7.2.2、Q-38）。唯一例外：m3-todo-03 必須把 `next_step.rs` 私有 `input_manifest` 與 `job.rs` `input_manifest_covers_stage` 的 skill digest 呼叫點改為 `stage_required_skill_digests_with_adopted`（`adopted == None` 時逐值等同 M2；§4.7、§13.2 第 2 列，需編排者授權）。
- **重建任何既有表**：不做（0004 全部 additive，§5.0）。

---

## 2. Cargo workspace 與 crate／module 變動

### 2.1 Workspace
- 根 `Cargo.toml` members 由四個增為五個：新增 `crates/thala-daemon`（Q-20）。
- 新 workspace dependency：`libc = "0.2"`（`Cargo.lock` 已以 transitive 鎖 0.2.x）、`windows-sys = "0.61"`（已以 transitive 鎖 0.61.x），兩者**只**出現在 `thala-daemon` 的 `[target.'cfg(unix)'.dependencies]`／`[target.'cfg(windows)'.dependencies]`；`getrandom = "0.3"`（`Cargo.lock` 已鎖 0.3.4；nonce 128 bit、attempt_key 256 bit 的 CSPRNG 來源，兩平台各自走 OS 介面，不需額外 windows-sys feature），只出現在 `thala-daemon` 的 `[dependencies]`。不新增 tokio、nix、chrono、dirs、clap、hmac、rand（HMAC-SHA256 以 workspace 既有 `sha2` 在 domain 手寫並以 RFC 4231 向量測試，§4.3）。
- `thala-daemon` 完整依賴（WP0 一次寫定，之後各包不得改 `Cargo.toml`）：`[dependencies]` thala-domain、thala-store、thala-git、serde、serde_json、thiserror、sha2、unicode-normalization、rusqlite（store API 的 `Connection` 型別）、getrandom，版本一律取 workspace 既有；`[target.'cfg(unix)'.dependencies]` libc；`[target.'cfg(windows)'.dependencies]` windows-sys；`[dev-dependencies]` thala-testkit、tempfile、proptest。
- `windows-sys` features（WP0 一次寫定；名稱列於 §4.11 text block）：Foundation、System_JobObjects、System_Threading、System_Pipes、Storage_FileSystem、Security、Security_Authorization（Named Pipe 安全描述以目前使用者 SID 的 SDDL 建立，§11.3）、System_IO、System_Console（Ctrl 事件，§6.1.2）、System_Registry（開機計數 `BootId`，§6.8）、System_Diagnostics_ToolHelp（只供 owner 裁決後的第二備援，§6.6.3；WP0 預先列入以免之後改 `Cargo.toml`）。
- 依賴方向：`thala-daemon → {thala-domain, thala-store, thala-git}`；`thala-testkit` 仍不依賴 `thala-git`／`thala-daemon`（m2 §2.1 L163）；`thala-daemon` 的 dev-dependency 可含 `thala-testkit`、`tempfile`。

### 2.2 unsafe 與 lint 策略（Q-25，待 owner 裁決）
- workspace `[workspace.lints.rust] unsafe_code = "forbid"`（`Cargo.toml` L26–27）無法被 `#[allow]` 覆蓋；setsid（`pre_exec`）、`killpg`、`/proc` 以外的 process API、Job Object、Named Pipe server、`GetProcessTimes`、`TerminateJobObject`、Ctrl 事件 handler 皆需 FFI。
- 決定：`thala-daemon/Cargo.toml` **不**寫 `lints.workspace = true`，改寫自有表：`[lints.rust] unsafe_code = "deny"`、`[lints.clippy] all = "deny"`、`undocumented_unsafe_blocks = "deny"`；只有 `src/platform/` 下檔名以 `unix` 或 `windows` 開頭的檔案以 `#![allow(unsafe_code)]` 開頭，每個 `unsafe` 區塊前有 `// SAFETY:` 註解。
- lint 測試 `unsafe_only_in_platform_modules`（`crates/thala-daemon/tests/lint.rs`）：掃 `crates/thala-daemon/src/**/*.rs`，`unsafe` 與 `allow(unsafe_code)` 只能出現在 `src/platform/{unix,windows}*.rs`。其他四個 crate 維持 `forbid`。
- CI 補洞：Linux job 新增 `cargo clippy -p thala-daemon --target x86_64-pc-windows-gnu --all-targets -- -D warnings`（cfg(windows) 分支否則從未被 clippy）。

### 2.3 crates

#### thala-daemon（新；lib＋三個 bin＋一個 test-support bin）
process 名稱取自計畫 §17C.1 L1745–1748（`thala-daemon`、`thala-core`）與 L836／L1709（`thala` CLI）。`thala-init` 屬 M4，不建。

```
crates/thala-daemon/
  Cargo.toml
  src/lib.rs
  src/config.rs         DaemonConfig、RuntimePaths 載入與驗證（路徑全部由呼叫端注入）
  src/platform/mod.rs   ProcessTreePort、RuntimeEpochPort 的平台實作選擇
  src/platform/unix.rs  setsid、killpg、/proc/<pid>/stat starttime、/proc/*/cmdline nonce 掃描、boot_id、seteuid／fchown
  src/platform/windows.rs        GetProcessTimes、Ctrl 事件、開機時間
  src/platform/windows_job.rs    Job Object 建立／以名稱重開／終止／成員數（WP3 spike 交付）
  src/platform/windows_pipe.rs   Named Pipe server／client 原語（WP3 spike 交付）
  src/envelope_io.rs    write_atomic、三份 wire 檔讀寫、MAC 驗證
  src/wrapper.rs        `thala-daemon job-wrapper` 子命令：寫 runtime.json → 降權啟動 shell → 等 tree 空 → 量測 → 寫 terminal.json
  src/agents/mod.rs     AgentPort trait、CollectedFacts、HarnessCommandTable 載入（WP6 骨架）
  src/agents/{codex,claude,agy}.rs   三個 adapter（WP8）
  src/launch.rs         LaunchRecheck 組裝、launch.json、spawn、等待 runtime.json
  src/rediscover.rs     daemon 啟動與每輪的 runtime 目錄掃描＋inspect → RediscoverOutcome 執行
  src/cancel.rs         job_cancel_requests 消費、cancel.json、kill process tree
  src/core_loop.rs      Core tick：skill 掃描 → gate bootstrap → load facts → derive → pending Ready 對帳 → admit／dispatch → harvest → 投影
  src/harvest.rs        terminal.json → JobResult → evidence／candidate → store::harvest_job_result（由 Core 呼叫）
  src/skills.rs         掃描（由 Core 呼叫）、驗證、digest、內容定址快取、materialization（由 daemon 呼叫）、執行後重算
  src/worktree.rs       intent → add → created；刪除；隔離；prune；E7 偵測
  src/monitor/{mod,server,unix,windows,client}.rs   versioned query／events；transport
  src/cli.rs            submit／status／decide／cancel／doctor（thala bin 的實作）
  src/crash_point.rs    #[cfg(feature = "test-support")] failpoint；`arm(Option<CrashPoint>)` 由 bin main 注入（OnceLock，lib 不讀環境）；否則為空 inline fn
  src/bin/thala-daemon.rs  src/bin/thala-core.rs  src/bin/thala.rs
  src/bin/thala-fake-harness.rs  （required-features = ["test-support"]）
  harness/{codex,claude,agy}.json   命令表與 FailureMarker 對照表（資料，非程式；§8.2）
  tests/
```

- features：`test-support`（啟用 `crash_point` failpoint 與 `thala-fake-harness` bin）。預設 off；production build 不含任何 failpoint：`CrashPoint` 的 serde derive 改為 `#[cfg_attr(feature = "test-support", derive(Serialize, Deserialize))]`，production 的 `crash_point()` 只收 enum、不做字串對應；檢查改為 **CI 步驟** `ci_crash_point_compiled_out_without_feature`（`cargo build -p thala-daemon --release --target-dir target/no-test-support` 後 grep 二進位不含切點名稱字串），不在 `cargo test` 內以同一 target 目錄重建（避免覆寫平行測試正在用的 `CARGO_BIN_EXE_*`）。
- 整合測試若依賴 `thala-fake-harness`（`CARGO_BIN_EXE_thala-fake-harness`），一律在 `crates/thala-daemon/Cargo.toml` 以 `[[test]] name = … required-features = ["test-support"]` 宣告（由 WP0 一次寫定），使預設 feature 的 `cargo test --workspace`、`cargo clippy --workspace --all-targets`、`cargo check --all-targets --target x86_64-pc-windows-gnu` 不編譯它們。
- **Core↔daemon 通道只有 SQLite 與 runtime 目錄**（故障優先倒推：少一條 IPC 少一組故障模式；C8-A／C8-B 的重接只需重讀這兩者）。daemon 不持有任何 workflow／授權／選模／evidence 狀態（L937）；它在 launch 前呼叫的 `launch_recheck_for` 是對 SQLite facts 求值的純函式（§6.3），不保存結果。唯一的 socket／pipe 是唯讀 monitor（§11.3）。
- daemon 的工作迴圈（單 thread，週期預設 1 s，可注入）：`reap_children`（對自己 spawn 的 wrapper 與 Core 的 `Child` 做 `try_wait()` 回收，只為回收 zombie、不使用 exit code）→ `rediscover` → `consume_cancel_requests` → `launch_ready_jobs`（排除本輪 rediscover 判為 `KeepForDoctor`／尚未完成搬移的 `AbandonUnlaunched` 的 job，§6.3）→ `supervise_core` → `worktree_reconcile`。monitor server 在獨立 thread（§11.3）。取消消費、rediscover 與 worktree 清理遍歷「所有 launched 且 `terminal_collected=0` 的 job」，不以 claim 是否結案過濾（§6.10）。
- daemon 單例：啟動第 0 步以 `create_new` 取得 `<state_dir>/daemon.lock`（內含 pid＋start time＋nonce）；已存在 → 以 inspect 規則判斷持有者，存活 → 拒絕啟動（非零退出碼）、已死 → 取代（與 `core.lock` 同規則，§6.7.1）。
- Core 是 daemon 的子 process（L937「啟動 Core、Core lifecycle」），亦可由測試獨立啟動；Core 無記憶體狀態，被殺後重啟只需重讀 SQLite（F-C8-A1）。

#### thala-domain（additive；新模組 `agent.rs`）
- 新模組 `crates/thala-domain/src/agent.rs`：discover 六欄、harness 命令種類、失敗標記與分類、build 位置事實、terminal→result 轉換、pending Ready 對帳、HMAC 的純型別與純函式（§4.2～§4.4）。**不含 trait**（`ports_exposes_exactly_the_three_domain_traits` 不改；Q-19）。
- additive：`job.rs`（三份 wire 型別、`LaunchKind`、`ProcessTreeRef`、`ProcessFacts`、`InspectOutcome`、`RediscoverFacts`、`RediscoverOutcome`、`RuntimeInstanceRecord`、`CancelIntent`、`CancelReason`、`JobIsolation`）、`snapshot.rs`（`AgentCapability.discovered`）、`resource.rs`（reset 時間兩欄）、`skill.rs`（`SkillDirectoryFacts`、`validate_skill_directory`、`skill_content_digest`）、`facts.rs`（`exited_process_trees`、`adopted_skill_list`）、`worktree.rs`（新函式 `worktree_condition_with_exit`）、`projection.rs`（monitor 與 derived view 型別）、`decision.rs`（`DecisionOrigin`、`AnswerRecord`）。
- purity lint 不變（零 I/O、零 cfg）；所有 I/O 與 cfg 在 `thala-daemon`。

#### thala-store
- `migrations/0004_m3.sql`（§5）；`migrate.rs` `MIGRATIONS` 追加一列；`schema.rs`／`immutability.rs` 常數追加。
- `write.rs` 新 pub 入口（寫入者分工見 §5.4）：`record_runtime_instance`、`dispatch_job`、`supersede_ready_job`、`launch_job`、`harvest_job_result`、`record_process_tree_exit`、`request_job_cancel`、`persist_derived_view`、`insert_snapshot_if_changed`、`isolate_snapshot`、`record_launch_refusals`、`submit_claim`、`request_answer`、`apply_answer_request`、`cancel_claim`、`record_worktree_cleanup_failed`；`insert_notification_tx`（pub(crate)）。`facts.rs`：`load_claim_facts_with_runtime`、`claim_facts_digest`、`load_runtime_instance`、`load_open_claims`、`load_launchable_jobs`、`load_uncollected_launched_jobs`、`load_process_tree_exits`、`load_pending_answer_requests`、`load_launch_refusals`、`load_derived_view(s)`、`events_after`、`load_runtime_status`、`load_doctor_facts`、`open_read_only`。
- `Cargo.toml` 新增 `[features] fixtures = []`；四個 fixture 專用函式改 `#[cfg(feature = "fixtures")]`；testkit 以 `thala-store = { features = ["fixtures"] }` 依賴（§5.6）。
- 刪除 `insert_claim_facts` 空殼（m2 §2.3 L200「下個 release 刪」；M3 即該 release）。

#### thala-git（additive adapter 方法；domain port 不變，Q-24）
- `worktree_add(path, checkout, branch)`、`worktree_remove(path)`、`worktree_prune()`、`worktree_list() -> Vec<GitWorktreeRecord>`（`worktree list --porcelain -z`）、`for_each_ref(prefix)`、`local_branches(prefix)`、`head_branch(worktree)`、`head_tree(worktree)`、`worktree_untracked_or_ignored(worktree)`（`ls-files --others -z`，含 ignored）、`tracked_unchanged(worktree, tree)`（以 `ls-files -s -z` 的 index 項逐檔 `hash-object --no-filters` 比對 tree，不套用 clean／smudge filter、不呼叫 external diff／textconv）、`read_blob_at(commit, path)`、`list_tree_at(commit, dir)`、`update_ref_cas(ref, new, expected_old)`。全部沿用 `GitCli` 的隔離環境（m2-adv-10 共用 command 建構），且共用 command 建構一律追加 §6.9.4 的防護參數（`core.hooksPath` 空目錄、`core.fsmonitor=false`、跨 UID 時 `safe.directory`）。
- `Resync` 帶 `GitOperation.child_candidate` 時在同一次 `execute` 內以 `update-ref` 建立 `refs/thala/candidates/<claim>/<child>`（m2-adv-08）；`Merge` 以 `update_ref_cas(refs/heads/<target>, <ship temp_ref commit>, expected_target)` 實作並回傳 `MergeReceipt`（§7.10）；`CreatePullRequest`／`CloseIssue`／`Archive` 仍回 `m2-not-implemented`。
- `GitCli` 長駐重用：daemon／Core 各開一次 `GitCli::open` 後重用（`open` 每次 spawn 兩個子程序）。

#### thala-testkit（只受黑名單約束）
- 新情境 `ClaimFactsBuilder::development_m3()`（review evidence 預設 surfaces `{WorkDiff, Spec}`，wp6-dev-03）、plan fixture `plans/development_m3_local.json`（Q-37）；`with_exited_process_tree`、`with_adopted_skill_list`、`with_pending_ready_job` builder。
- 不新增 process／檔案系統 helper（m1 §2.3 testkit 為純替身）；fake harness、temp HOME、runtime 目錄 harness 全在 `crates/thala-daemon/tests/common/`。

### 2.4 lint 擴充（WP0；修改 M1 既有檔需編排者授權，§13.2）
1. `crates/thala-domain/tests/naming_lint.rs`：`MARKDOWN_FILES`（L19）加 `docs/m3-spec.md`；`spec_type_names()`（L479–482）抽取 m1∪m2∪m3；L622–623 直接讀檔處同步；新增 `m3_spec_prose_types_are_declared`（比照 m2 版，`code` 取 m1∪m2∪m3 的 code block）；`no_pub_type_alias_for_new_types` 前綴加 `thala-daemon/src/`。
2. `crates/thala-domain/src/naming.rs`：`UNIFIED_NAMES` 新列（§3）；`EXACT_WHITELIST` 改為 m1∪m2∪m3 code block 抽取結果（**字母排序**）；`JobSkillUsage` 的 SQLite 位置更正為 `job_results.used_skills_json`。
3. CI／`scripts/gates.sh`：thala-domain 禁字 regex（全依賴樹）由 `rusqlite|tokio|rand|chrono|thala-git` 擴為 `rusqlite|tokio|rand|chrono|thala-git|thala-store|thala-daemon`；`libc|windows-sys|getrandom` 只以 `cargo tree -p thala-domain -e normal --depth 1` 檢查**直接**依賴（aarch64 主機上 `sha2 → cpufeatures → libc` 屬合法 transitive，不得誤報），另由 purity lint 禁止 domain 原始碼出現 `libc::`／`windows_sys::`；新增 `cargo test -p thala-daemon --features test-support`（Linux、Windows 兩 job）；Linux 加 windows target clippy（§2.2）；Windows job 記錄 `pwsh` 版本（`$PSVersionTable`）並斷言 ≥ 7.4（Q-26）；兩 job 在測試後解析 libtest **pretty 輸出**中 `test <名稱含 windows_／linux_> ... ok` 的行數斷言 > 0（G17；`--format json` 在 stable 需 `-Z unstable-options`，不用）。
4. 新 lint `daemon_reads_env_only_in_bin_main`：`std::env::var`／`env::vars` 只准出現在 `src/bin/*.rs`（保證測試可注入、不讀真實 `$HOME`）。lib 需要的環境值一律由 bin main 讀取後注入：`THALA_TEST_CRASH_AT` → `crash_point::arm(Option<CrashPoint>)`（`thala-daemon job-wrapper` 子命令同樣由 `src/bin/thala-daemon.rs` 的 main 讀取）；`PATH`、`SystemRoot`、`TEMP` → `DaemonConfig.inherited_env`（§4.9）。lint 附反例測試（lib 內出現 `env::var` 必紅）。
5. 新 lint `discover_cannot_reach_launch_command_builder`：`src/agents/*.rs` 的 discover 實作不得引用 `launch_argv`（F-Z1 機械保證之一）。
6. 新 lint `daemon_calls_only_runtime_writer_entry_points`、`core_and_cli_do_not_call_runtime_writer_entry_points`（§5.4 寫入者分工）、`s15_1_monitor_server_does_not_reference_derivation`（§11.1）、`store_transactions_do_not_spawn_processes`（`crates/thala-store/src` 不得出現 `std::process`；daemon／Core 不得在持有 `Transaction` 的作用域內呼叫 `GitCli`／`Command`，以函式邊界 grep 近似）。

### 2.5 指令
- `cargo test --workspace`（預設 feature）；`cargo test -p thala-daemon --features test-support`（crash／fake harness 測試）；`cargo test -p thala-store --features fixtures`（由 testkit 間接啟用）。
- Windows 專屬測試以 `#[cfg(windows)]` 守衛並命名含 `windows_`；Linux 專屬 `#[cfg(unix)]` 命名含 `linux_`；驗收紀錄須附 Windows job run URL（本機五 gate 綠不等於 Windows 行為已驗）。
- root 模式測試（多 UID）以 `#[ignore]` 標記，由 CI 的 sudo 步驟執行**預先建好的測試執行檔**（不以 root 跑 cargo，§12.5）；runner 無 sudo 時該步驟失敗即視為 CI 設定問題，不靜默跳過。

---

## 3. 名詞對照表新增列（P1：統一名稱 → Rust 識別字 → SQLite 表名／檔名）

單一來源 `crates/thala-domain/src/naming.rs` `UNIFIED_NAMES`；以下由 WP0 追加（§13.2 第 1 項授權）。

| 統一名稱 | Rust 識別字 | SQLite 表／檔名 |
|---|---|---|
| daemon | `DaemonConfig`／`RuntimePaths`／`ProcessTreePort`／`RuntimeEpochPort`（thala-daemon）；m1 既有列「daemon → Shell」保留 | `daemon-ready.json` |
| agent（agent 介面） | `AgentPort`（thala-daemon trait）／`HarnessKind`／`DiscoveryRecord`／`LoginState`／`SkillSupport` | snapshots(kind='agent_capability') |
| discovery 訊號 | `DiscoverySignalKind`／`HarnessCommandKind`／`HarnessCommandTable` | `harness/<name>.json` |
| runtime envelope | `RuntimeEnvelope`（既有）／`LaunchRecord`／`RuntimeRecord`／`TerminalRecord`／`ProcessTreeRef`／`LaunchKind` | jobs.runtime_*；`launch.json`／`runtime.json`／`terminal.json` |
| runtime instance | `RuntimeInstanceRecord`／`RuntimeInstanceSource` | runtime_instances；`daemon.lock` |
| inspect／重接 | `ProcessFacts`／`InspectOutcome`／`RediscoverOutcome`／`RediscoverFacts` | process_tree_exits |
| job 隔離等級 | `JobIsolation` | job_results.isolation |
| failure taxonomy | `FailureClass`（既有）／`FailureMarker`／`HarnessFailureFacts` | job_results.failure_class |
| 取消（job） | `CancelIntent`／`CancelReason` | job_cancel_requests；`cancel.json` |
| build 位置 | `BuildLocationFacts`／`BuildInputKind` | job_results.actual_build_id |
| skill 掃描 | `SkillDirectoryFacts`／`SkillInvalidReason`／`MaterializationReceipt` | snapshots(kind='skill_list')；`<skill_cache_root>/<digest>/` |
| 下一步投影 | `DerivedViewRecord`／`PendingReadyOutcome` | derived_views |
| monitor 查詢 | `MonitorRequest`／`MonitorQuery`／`MonitorReply`／`MonitorError`／`MonitorProtocolVersion`／`MonitorCursor`／`InspectTarget`／`InspectView`／`StatusView`／`ClaimStatusView`／`RuntimeStatusView`／`AgentStatusView`／`SkillStatusView`／`TickStatsView`／`DoctorView`／`DoctorEntry`／`DoctorKind`（既有 `NextStepView`／`WorkflowProgress` 保留） | notifications、derived_views |
| monitor 事件 | `NotificationRecord`／`NotificationKind` | notifications |
| 決定來源 | `DecisionOrigin` | decisions.origin |
| 主 agent 入口 | `SubmitRecord`／`AnswerRecord`／`AnswerRequest`／`AnswerError` | answer_requests |
| launch 重查拒絕 | `LaunchRefusal`（既有） | launch_refusals |
| 壞 snapshot 隔離 | — | isolated_snapshots |
| crash injection 切點 | `CrashPoint` | — |
| git worktree 清單 | `GitWorktreeRecord`（thala-git） | — |

說明：
- 「重接」在 Rust 分工為 `rediscover`（daemon 從 durable metadata 找回 job）與 reattach（Core 對同 attempt 續收；無獨立型別，因 Core 無狀態）；散文統一寫「重接」。
- 計畫的「quarantine 目錄」（L1679）本規格一律寫「隔離目錄」；計畫的「observation」（L256）寫「snapshot」或「觀測」；計畫的 executor 只以既有 `FailureClass::ExecutorConfig` 出現。
- 對外字串（CLI、monitor、log、doctor）只用統一名稱固定文字，不含 Rust 識別字（m1 §13.4 L1930）；render 測試 `m3_status_and_doctor_render_without_rust_identifiers`。

---

## 4. 核心型別

通則沿 m1 §4／m2 §4：集合用 `BTreeMap`／`BTreeSet`／`Vec`；可持久化 struct `deny_unknown_fields`；新欄位一律 `#[serde(default)]`，進 digest 或 snapshot id 的欄位另加 `skip_serializing_if` 使缺省值不改既有 canonical JSON（m2 B6 先例；`Snapshot` 反序列化會重算 id 比對，`crates/thala-domain/src/snapshot.rs:78–92`）。三份 runtime wire 檔各帶 `format_version: u32`（目前 1），reader 遇未知版本 → 視同壞檔（§7.4.1），為 M4 hot release 的「能否解碼執行中 job 的 envelope」判定預留（§17C.9 L1816–1820）。

### 4.1 倒推索引（型別 ← fixture）

| 型別／欄位 | 由哪些 fixture 倒推 | 沒有它會怎樣失敗 |
|---|---|---|
| `RuntimeRecord` 由 wrapper 寫 | F-L2 | spawn 後、記錄前被殺 → untracked process，重啟後重派 → 雙重執行 |
| `ProcessTreeRef::JobObject{name}` | F-C8-B3、F-PT2（Windows） | daemon 死後無法重開 Job Object → 無法 cancel |
| `ProcessFacts`＋`InspectOutcome::ForeignProcess` | F-P1、F-P2 | PID reuse 時 kill 到無關 process |
| `InspectOutcome::Unreadable` | F-P3、F-U2 | 跨 UID 讀不到 /proc 時誤判已退出 → 刪掉仍在用的 worktree |
| `ProcessFacts.tree_member_count`（Linux 以 session 計） | F-T3（tree 未空不收取）、F-PT5（setpgid 子孫） | leader 退出但子孫仍寫檔時就收取 → 偽造或半成品結果被接受；以 pgrp 計則 `setpgid` 即可逃出 |
| `RuntimeInstanceRecord.epoch`＋`source` | F-C8-B1、F-C8-C1、F-RI1、F-RI4 | daemon 重啟換 instance → 誤判 ConfirmedAbsent、重跑仍活著的 job；容器內 boot_id 不變 → 偵測不到 runtime 重啟 |
| `RediscoverFacts.sqlite_envelope`＋`RediscoverOutcome::NoAction` | F-P4（窮舉表） | runtime 目錄遺失的 launched job 無判定 → 永遠卡 launched；表非全函式 |
| `TerminalRecord.build_location` 對所有 `expected_build` job 量測 | F-1302-8、F-REV1 | reviewer 結果永遠 HistoryOnly、E0 走不完 |
| `BuildLocationFacts.executed_artifacts_in_worktree` | F-1302-9 | gate 執行 PATH 上已安裝的產物仍得 Pass（#1302） |
| `AnswerRequest`／answer_requests | F-CLI3、F-CLI3c | CLI 無法重建 `NextStep` 呼叫 `store::admit`；全域序號使 decide 恆 ViewStale |
| `DerivedViewRecord.facts_digest` | F-E10、F-CLI3c | 以全域 facts 序號判新鮮度 → 任何無關寫入都使 view 過期 |
| `TerminalRecord.mac`＋`LaunchRecord.attempt_key` | F-T1、F-T2 | job 自寫 exit 0 的 terminal.json → 假 Pass |
| `TerminalRecord.observed_agent_model: Option` | F-C5-2 | harness 不回報實際 model 時回填選定值 → silent success |
| `TerminalRecord.format_version`＋tmp rename | F-H1、F-H2 | 讀到半檔 panic 或誤收 |
| `FailureMarker`＋`classify_failure` | F-C6-1、F-R1、F-T1 | config 損壞被當 Unknown；rate limit 被當 blocked（#1306） |
| `CancelIntent`／`CancelReason`／job_cancel_requests | F-CLI4、wp9-gap-05 | 取消後 kill 掉的 job 被當 ProcessCrash → Retry 重派 |
| `exited_process_trees` | K6、K8 | 同 instance 下 `liveness` 恆 Unknown → worktree 永不可刪（孤兒） |
| `BuildLocationFacts` | F-1302-1～6 | 共用或預置的產物測到別的 build 卻得 Pass（#1302） |
| `SkillDirectoryFacts`＋內容定址快取＋`TerminalRecord.skills_after` | F-S3、F-S5、F-S9 | 掃描後或執行中被改的 skill 未被發現（TOCTOU） |
| `PendingReadyOutcome` | F-L6、F-L7 | dispatch 後未 launch 的 Ready 列不被視為進行中 → 每輪多一列、重複 Reserve |
| `JobIsolation` | F-U3、F-U4 | 同 UID 模式靜默假裝已隔離，偽造的 evidence 被接受 |
| `DerivedViewRecord` | F-E8、F-E9 | monitor 自行推導（違 L1420），status 與 admission 不同源（#1170） |
| `NotificationRecord.event_id`＋同交易寫入 | F-E2、F-E4 | consumer replay 漏最後一筆或看到未提交事件 |
| `DecisionOrigin` | F-CLI3、F-K-confirm（介入 telemetry） | M5 無法區分主 agent 介入、人工復原與 Core 決定 |

### 4.2 agent.rs（新模組）：discover 六欄與零付費訊號

```rust
/// 三個訂閱 agent（L2100）。gate stage 不經 harness（LaunchKind::Gate，§7.9），因此沒有 shell 變體。
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum HarnessKind { Codex, Claude, Agy }

/// 計畫 L1014 允許的四種免費訊號來源；**沒有**任何付費或送 prompt 的變體（F-Z1 型別層保證）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DiscoverySignalKind { CliVersion, LoginStatus, FreeQuota, RealJobResult }

/// discover 可執行的命令種類；與 DiscoverySignalKind 一一對應（RealJobResult 不是命令）。
/// 沒有 model 清單命令：L1014 封閉列舉四種免費訊號（§0.5-23）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum HarnessCommandKind { Version, LoginStatus, FreeQuota }

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LoginState { LoggedIn, LoggedOut, Unknown }

/// 計畫 L807：discover 必須能判斷 agent＋model 是否可使用 required skills。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SkillSupport {
    /// adapter 能把 job HOME 內的 materialized skills 交給 harness（路徑或環境變數，由命令表定）。
    MaterializedDirectory,
    Unsupported,
    Unknown,
}

/// discover 六欄（L1010、L2100）＋訊號來源紀錄（零付費稽核）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DiscoveryRecord {
    pub harness: HarnessKind,
    /// 安裝狀態。
    pub cli_present: bool,
    /// 版本；命令失敗或輸出不可解析 → None（不猜）。
    pub version: Option<String>,
    /// 候選 model：只來自命令表宣告（§8.2），是設定斷言而非觀測；status 對未經真實 job 觀測者標「未驗證」（§8.7）。
    pub available_models: Vec<String>,
    /// 登入狀態；沒有 LoginStatus 命令或輸出不可解析 → Unknown。
    pub login: LoginState,
    /// 額度是否可讀（區分「不支援查詢」與「讀取失敗」）。
    pub quota_readable: bool,
    /// skill 支援。
    pub skill_support: SkillSupport,
    /// 實際使用到的訊號來源（稽核用；必為 DiscoverySignalKind 子集）。
    pub signals: BTreeSet<DiscoverySignalKind>,
}

/// 免費額度命令的解析結果（adapter 產生；欄位缺 → None）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct QuotaReading {
    pub weekly_remaining_pct: Option<u8>,
    pub five_hour_exhausted: bool,
    pub rate_limited_retry_after_secs: Option<u64>,
    pub weekly_reset_unix: Option<u64>,
    pub five_hour_reset_unix: Option<u64>,
}

/// 把 discover 結果轉成既有 §17.2 輸入（不另設判定表；s17_2_discovery_and_fallback_share_one_table）。
/// 計畫 §17.2（L1539、L1553、L1557；§0.5-22）：`credential_ok = cli_present && login != LoggedOut`；
/// Unknown 視同可用（status 標「登入未知」），真實 job 是最終裁判：回 AuthRequired → 寫 LoggedOut（§8.5）。
pub fn availability_inputs(
    record: &DiscoveryRecord,
    subscription: &str,
    model: &str,
    quota: Option<&QuotaReading>,
) -> SubscriptionAvailability;
```

`QuotaReading`、`DiscoveryRecord` 等名稱由 §4.X 宣告進 `EXACT_WHITELIST`。

### 4.3 job.rs additive：三份 runtime wire、process tree、inspect／rediscover、runtime instance、信任

```rust
/// Linux：wrapper 於 pre_exec setsid 後 pgid＝sid＝wrapper pid（tree 成員以 session 判定，§6.6.1）；
/// Windows：Job Object 名稱（含 runtime instance、job@attempt、nonce，可由 SQLite 欄位確定性重建、可重開）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProcessTreeRef {
    ProcessGroup { pgid: u64 },
    JobObject { name: String },
}

/// job 的執行方式（由 stage outputs 機械導出：含 StageOutput::Evidence{gate} → Gate；其餘 → Harness）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LaunchKind {
    /// 呼叫 agent harness（Codex／Claude／agy）。
    Harness,
    /// gate stage：wrapper 直接在 shell 執行 `Gate.how_to_execute`（取自 gates 表，不取自 worktree），不呼叫任何 model。
    Gate { gate: GateIdentity, command: String, required_environment: String },
}

/// job 的信任等級（§6.9；B-U）。寫入 job_results.isolation 供稽核。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum JobIsolation {
    /// Linux root 模式：wrapper 父層為 daemon 身分、job 以 persona UID 執行、runtime 目錄 job 不可讀寫。
    UidSeparated,
    /// 非 root 或 Windows，且 DaemonConfig.same_uid_opt_in = true：無 UID 隔離，結果照收但標記。
    SameUidOptIn,
}

/// launch.json：daemon 在 spawn 前寫入（resolved launch spec，C5 L246）。owner＝daemon UID、group＝Core、0640（job 不可讀）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LaunchRecord {
    pub format_version: u32,
    pub job: JobRef,
    pub claim: ClaimId,
    pub stage: StageId,
    pub persona: Persona,
    pub kind: LaunchKind,
    /// manager 選定的 agent＋model（binding；gate job 亦照記，C5 對 gate 的處置見 §7.5）。
    pub agent_model: AgentModel,
    pub shell: Shell,
    /// 實際 shell 程式與版本字串（bash／pwsh），§14.1 Q-26。
    pub shell_program: String,
    pub stage_contract_digest: Digest,
    pub input_manifest_digest: Digest,
    pub skill_list_digest: Digest,
    /// materialize 進 job HOME 的 skill（名稱, digest；複製後重算相等才寫入），§9.4。
    pub materialized_skills: Vec<(String, Digest)>,
    pub runtime_instance_id: String,
    /// 非祕密：出現在 wrapper argv（跨 UID 可讀的 /proc/<pid>/cmdline）與 Job Object 名稱，只作 PID reuse 防護。
    pub nonce: String,
    /// 祕密：每 attempt 32 bytes 隨機（hex）；只在本檔，job UID 不可讀；terminal.json 以它算 MAC（§6.9）。
    pub attempt_key: String,
    pub isolation: JobIsolation,
    /// worktree 路徑（本機資料，不進 repo）；planner 等無 worktree 的 job 為 None。
    pub worktree_path: Option<String>,
    /// job HOME（HOME／USERPROFILE 指向此處，§9.4）。
    pub job_home: String,
    /// harness argv（adapter 的 launch_argv 產生）或 gate 命令（已套用退出碼保真前置，§6.2.2）。
    pub argv: Vec<String>,
    /// 交給 job 的完整環境（env_clear 後只帶這些）。
    pub env: BTreeMap<String, String>,
    /// Linux 多 UID 啟用時 job 的 uid／gid；否則 None（§6.9）。
    pub uid_gid: Option<(u32, u32)>,
    pub timeout_secs: u64,
    /// launch 前 `git worktree list` 的路徑集合（E7 差集基準，§10.4）。
    pub worktrees_before: BTreeSet<String>,
    /// seed／control metadata 檔的 digest（E7 input_mutation 基準）。
    pub seed_digests: BTreeMap<String, Digest>,
    /// gate job 宣告的產物目錄（相對 worktree；§7.4.2）；非 gate 為空。
    pub artifact_dirs: Vec<String>,
}

/// runtime.json：wrapper 啟動後、spawn shell 前的第一個動作寫入（F-L2）。計畫八欄（L948）＝job＋envelope＋resolved_agent_model。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RuntimeRecord {
    pub format_version: u32,
    pub job: JobRef,
    pub envelope: RuntimeEnvelope,
    /// launch 時放進命令列的 agent＋model（等於 LaunchRecord.agent_model）；C5 的實際觀測在 TerminalRecord。
    pub resolved_agent_model: AgentModel,
    pub process_tree: ProcessTreeRef,
    pub isolation: JobIsolation,
    /// Core 牆鐘 unix 秒；Core 的逾時判定以 jobs.launched_unix 為準（L1336）。
    pub launched_unix: u64,
}

/// terminal.json：wrapper 父層在 process tree 只剩自己後，以 tmp＋fsync＋rename 原子寫入。
/// 不含 result_seq（由 store 發號）；不含 verdict（gate verdict 只由 exit_code 形成，§7.4.3）。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TerminalRecord {
    pub format_version: u32,
    pub job: JobRef,
    pub runtime_instance_id: String,
    pub nonce: String,
    /// shell 的 exit code；被 signal 終止 → None。
    pub exit_code: Option<i32>,
    pub timed_out: bool,
    /// shell 結束後仍在 process tree 內、被 wrapper 以 TERM→KILL 清掉的成員數（§6.2.3）。
    pub stragglers_killed: u32,
    /// adapter collect() 由 harness 輸出解析出的實際 agent＋model；不可觀測 → None（C5 fail-closed）。
    pub observed_agent_model: Option<AgentModel>,
    /// adapter 解析出的語意結果；harness 未產出可解析 payload → None。
    pub payload: Option<serde_json::Value>,
    /// adapter 由 stderr／結構化錯誤抽出的失敗標記（§4.4）。
    pub failure_markers: BTreeSet<FailureMarker>,
    pub used_skills: Vec<(String, Digest)>,
    /// harness 能否回報 skill 使用；false 時 used_skills 必為空（區分「沒用」與「無法回報」）。
    pub skill_usage_reported: bool,
    /// 執行後重算的 job HOME 內 materialized skill digest（§9.4；B-S）。
    pub skills_after: Vec<(String, Digest)>,
    /// #1302 載入位置事實：凡 `job.input.expected_build.is_some()` 的 job（gate、reviewer、repair builder）都量測；
    /// 其他 job 為 None。由 wrapper fork 的 Core UID 量測子程序以隔離 git＋plumbing 量測（§7.4.2、§6.9.4）。
    pub build_location: Option<BuildLocationFacts>,
    /// harvest 前的 E7 觀測（builder job；其他為 None）。
    pub workspace_check: Option<WorkspaceCheckFacts>,
    /// HMAC-SHA256(attempt_key, 本結構除 mac 外的 canonical JSON) 的 hex；Core 驗證不符 → Failed(OutputInvalid)。
    pub mac: String,
}

/// E7 偵測輸入：wrapper 父層在 job 結束後對 worktree 的觀測（§10.4）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WorkspaceCheckFacts {
    pub head_branch: Option<String>,
    pub registered_branch: Option<String>,
    pub worktrees_after: BTreeSet<String>,
    pub seed_digests_after: BTreeMap<String, Digest>,
}

/// daemon 對一個 job 的 process 觀測（I/O 在 daemon；判定在純函式 inspect_outcome）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProcessFacts {
    /// 權限或平台限制讀不到任何資訊（hidepid、跨 UID、OpenProcess 拒絕）。
    pub readable: bool,
    /// wrapper（leader）PID 是否存在（zombie，即 /proc/<pid>/stat 狀態 Z，視為不存在）。
    pub leader_present: bool,
    /// 讀到的 start time 與 RuntimeEnvelope.process_start_time 是否相等；讀不到 → None。
    pub leader_start_time_matches: Option<bool>,
    /// Linux：leader cmdline 含 `--thala-nonce=<nonce>`；Windows：leader 在該名稱的 Job Object 內。讀不到 → None。
    pub nonce_matches: Option<bool>,
    /// tree 內除 wrapper 外仍存活（非 zombie）的成員數：Linux 為 session（/proc/*/stat 第 6 欄 sid＝wrapper pid）
    /// 成員，涵蓋以 setpgid 另開 process group 的子孫；Windows 為 Job Object 成員。無法列舉 → None。
    pub tree_member_count: Option<u32>,
}

/// inspect 判定（不需為 parent，L956）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum InspectOutcome {
    /// leader 存在、start time 相等、nonce 相符；或 leader 已退但 tree 仍有成員。
    Alive,
    /// leader 不存在（或 ForeignProcess 但 tree 已空），且 tree_member_count == Some(0)。
    Exited,
    /// leader PID 存在但 start time 或 nonce 不符：原 process 已退出、PID 被重用。**永不送 signal**。
    ForeignProcess,
    /// 讀不到（readable == false 或必要欄為 None）：fail-closed，視為仍在、進 doctor。
    Unreadable,
}

/// 表 6-1 的純函式版（§6.7）。
pub fn inspect_outcome(facts: &ProcessFacts) -> InspectOutcome;

/// rediscover 的判定輸入（daemon 由 runtime 目錄、SQLite、inspect 組出）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RediscoverFacts {
    pub job: JobRef,
    pub sqlite_state: Option<JobStateKind>,
    pub launch_present: bool,
    pub runtime: Option<RuntimeRecord>,
    /// jobs 表記錄的 envelope（Launched 才有）；runtime.json 遺失時以它 probe（Windows Job Object 名稱由欄位確定性重建）。
    pub sqlite_envelope: Option<RuntimeEnvelope>,
    pub terminal_present: bool,
    /// 可解析、版本相符、job／nonce／instance 與 runtime.json 一致（MAC 由 Core 收取時驗）。
    pub terminal_parseable: bool,
    pub inspect: Option<InspectOutcome>,
    /// launch.json 存在但無 runtime.json 時，以 nonce 掃描是否仍有 process（Linux /proc、Windows OpenJobObjectW）。
    pub nonce_process_found: Option<bool>,
    pub current_runtime_instance_id: String,
    pub cancel_requested: bool,
    /// 主 agent 以 `thala doctor --confirm-absent` 確認 process 已不在（§6.7.2）。
    pub manual_absent_confirmed: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum JobStateKind { Ready, Launched, Terminal }

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RediscoverOutcome {
    /// 同 instance、Alive：不動作（Core 照常等 terminal）。
    Reattach,
    /// SQLite 仍 Ready 但 runtime.json 存在且 Alive／已有 terminal：補寫 launch_job（不重新 spawn）。
    Adopt(RuntimeEnvelope),
    /// 已退出、tree 已空且 terminal.json 可解析：交 Core harvest。
    Harvestable,
    /// 同 instance、Exited、無可用 terminal：寫 process_tree_exits，Core 合成 ProcessCrash（cancel 時只留歷史）。
    ExitedWithoutTerminal,
    /// instance 不同（runtime epoch 改變）**且** probe 為 Exited／ForeignProcess（tree 成員 0）：舊 process 確認不在；
    /// daemon 寫 process_tree_exits(reason='runtime_instance_changed')，Core 收取；下一 attempt generation+1（§7.2.1）。
    ConfirmedAbsent,
    /// launch.json 存在、無 runtime.json、nonce 掃描確認無 process：目錄搬隔離目錄，job 保持 Ready 可重新 launch。
    AbandonUnlaunched,
    /// 判定不了（Unreadable、nonce 掃描失敗、未知 job 的存活 process、instance 不同但舊 process 仍 Alive）：
    /// 保留、進 doctor、不 kill、不重派、本輪不 launch。
    KeepForDoctor,
    /// 無需動作（Ready 且尚無 launch.json 的一般 pending job；Terminal 已收取的 job）。
    NoAction,
}

/// 表 6-2（§6.7）的單一判定點，全函式（以窮舉表測試證明）；property：ForeignProcess 永不 Reattach、
/// inst 不同且 inspect ∈ {Exited, ForeignProcess∧tree 0} → ConfirmedAbsent（Launched）／AbandonUnlaunched（Ready）、
/// inspect == Alive／Unreadable 永不 ConfirmedAbsent、Alive（含 tree 未空）永不 Harvestable／ExitedWithoutTerminal、
/// KeepForDoctor 不伴隨 kill。
pub fn rediscover_decision(facts: &RediscoverFacts) -> RediscoverOutcome;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RuntimeInstanceSource {
    /// supervisor 以 THALA_RUNTIME_INSTANCE_ID 注入（M4 容器 start token 的接點）。
    Injected,
    /// Linux /proc/sys/kernel/random/boot_id；Windows 開機計數（登錄檔 PrefetchParameters 的 `BootId` DWORD；
    /// 不用 now−uptime 推算的開機時間，避免同一次開機內翻轉；讀不到且無注入 → daemon 拒絕啟動）。
    BootEpoch,
}

/// runtime instance：以 (source, epoch) 為鍵 load-or-create（§6.8）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RuntimeInstanceRecord {
    pub runtime_instance_id: String,
    pub source: RuntimeInstanceSource,
    pub epoch: String,
    pub created_unix: u64,
}

/// prev 存在且 (source, epoch) 相同 → 沿用 prev（daemon／Core 單獨重啟不改，L1805）；否則建新（C8-C 語意）。
/// 呼叫端（daemon）只在前一 instance 的全部 launched 未收取 job 都確認結束後才寫入新建結果（§6.8 閘門）。
/// 新 id ＝ "ri-" + hex16(Digest::of(&(source, epoch)))（確定性；domain 不讀時鐘、不產隨機數）。回傳 (record, 是否新建)。
pub fn runtime_instance_for(
    prev: Option<&RuntimeInstanceRecord>,
    source: RuntimeInstanceSource,
    epoch: &str,
    now_unix: u64,
) -> (RuntimeInstanceRecord, bool);

/// 取消原因（taxonomy 無 cancelled 類，不新增 FailureClass；§6.10）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CancelReason { ClaimRejected, Timeout, AuthorizationTightened, StaleAttempt }

/// 取消要求（job_cancel_requests 列；daemon 執行前另原子寫 cancel.json）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CancelIntent {
    pub job: JobRef,
    pub reason: CancelReason,
    pub detail: NonEmptyString,
    pub origin: DecisionOrigin,
}

/// HMAC-SHA256（RFC 2104；以 workspace sha2 手寫，RFC 4231 測試向量驗證）。
pub fn hmac_sha256(key: &[u8], message: &[u8]) -> [u8; 32];

/// terminal.json 的 MAC：hmac_sha256(attempt_key, canonical JSON（mac 欄置空字串）) 的小寫 hex。
pub fn terminal_mac(attempt_key_hex: &str, terminal: &TerminalRecord) -> String;
```

### 4.4 agent.rs：失敗分類、build 位置、terminal → result、pending Ready、launch 重查

```rust
/// adapter 依 harness/<name>.json 的對照表，從 stderr／結構化錯誤抽出的標記（資料驅動；§8.2）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FailureMarker {
    RateLimited,
    WeeklyQuotaLow,
    WeeklyQuotaExhausted,
    FiveHourExhausted,
    CapacityUnavailable,
    AuthRequired,
    SandboxDenied,
    ConfigInvalid,
    ModelUnavailable,
    OptionIgnored,
    OutputUnparseable,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct HarnessFailureFacts {
    pub exit_code: Option<i32>,
    pub timed_out: bool,
    pub killed_without_terminal: bool,
    pub markers: BTreeSet<FailureMarker>,
}

/// 優先序（fail-closed）：timed_out → Timeout；killed_without_terminal → ProcessCrash；
/// markers 依固定順序 AuthRequired(Auth) → ConfigInvalid(ExecutorConfig) → SandboxDenied(Sandbox) → ModelUnavailable
/// → OptionIgnored(ContractViolation) → WeeklyQuotaExhausted → WeeklyQuotaLow → FiveHourExhausted(ModelUnavailable)
/// → RateLimited → CapacityUnavailable(Capacity) → OutputUnparseable(OutputInvalid)；
/// 無標記且 exit≠0 → Unknown（Semantic，不改派）。exit==0 且無標記 → None（不是失敗）。
/// **只用於 `LaunchKind::Harness`**：gate job 的 exit≠0 是 verdict（Fail），不是失敗類別（§7.4.1、§7.4.3）。
/// timed_out／killed_without_terminal 兩欄只在 MAC 驗證通過（或無 terminal）後才由呼叫端填入（§7.4.1）。
pub fn classify_failure(facts: &HarnessFailureFacts) -> Option<FailureClass>;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BuildInputKind { CurrentCandidate, ShipCandidate, NoCandidate }

/// #1302 載入位置事實（m2 §13.3 L1651；Q-10；B-1302）。全部由 wrapper fork 的 Core UID 量測子程序在 tree 只剩
/// wrapper 後量測；凡 `expected_build` 為 Some 的 job 都量測（gate、reviewer、repair builder）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BuildLocationFacts {
    pub input: BuildInputKind,
    /// true＝gate job（`LaunchKind::Gate`）：產物目錄與執行物兩欄為必要條件；false＝harness job：兩欄必須為 None（不適用）。
    pub gate_job: bool,
    /// true＝builder persona（repair builder 會依職責改 tracked 檔）：不要求 tracked_unchanged_after_run，
    /// build id 以 launch_tree（agent 起始所見的候選）計算；false＝gate／reviewer：要求執行後 tracked 未變。
    pub mutating_job: bool,
    /// 量測使用的 git 是隔離環境（無 system／global config、無 GIT_DIR 類變數、hooksPath 空目錄、fsmonitor 關閉、
    /// 以不套用 filter 的 plumbing 比對，§6.9.4）。
    pub measured_with_isolated_git: bool,
    /// shell 的 cwd 在 worktree 內。
    pub cwd_in_worktree: bool,
    /// launch 前 worktree 無任何 untracked 或 ignored 檔（`ls-files --others`，含 ignored；daemon 新建的乾淨 checkout）。
    pub worktree_fresh_at_launch: bool,
    /// 執行後 tracked 內容未變（index 逐檔 `hash-object --no-filters` 等於 launch_tree 且 HEAD^{tree} == launch_tree）。
    pub tracked_unchanged_after_run: bool,
    /// gate：產物目錄（env 強制的 CARGO_TARGET_DIR 或 gate 宣告的 artifact-dir）是否全部在 worktree 內；harness → None。
    pub artifact_dirs_in_worktree: Option<bool>,
    /// gate：gate 定義以 `exec=` 宣告的每個執行物，其 realpath 是否在 worktree 內，且 job PATH 不含 worktree 外的
    /// 同名可執行檔（§7.4.2）；未宣告任何 `exec=` → None；harness → None。
    pub executed_artifacts_in_worktree: Option<bool>,
    pub launch_tree: Option<TreeId>,
    /// worktree HEAD^{tree}；ShipCandidate 輸入時 HEAD 為 temp_ref checkout。
    pub head_tree: Option<TreeId>,
}

/// 共同條件（measured_with_isolated_git、cwd_in_worktree、worktree_fresh_at_launch、launch_tree 為 Some）全部成立；
/// 非 mutating_job 另要求 tracked_unchanged_after_run 且 head_tree == launch_tree；gate_job 時 artifact_dirs_in_worktree
/// == Some(true) ∧ executed_artifacts_in_worktree == Some(true)、非 gate 時兩欄皆 None → 以 launch_tree 依 input 算
/// BuildId（CurrentCandidate：of_candidate；ShipCandidate：of_integration_tree）；其餘一律 None（fail-closed）。
/// 禁止不檢查位置直接以 head_tree 代入（m2 §13.3）。
pub fn actual_build_from_location(facts: &BuildLocationFacts) -> Option<BuildId>;

/// 兩者已 canonicalize、`/` 分隔、NFC；path == root 或以 root + "/" 開頭；含 `..` 區段 → false。
pub fn path_within(root: &str, path: &str) -> bool;

/// gate evidence verdict 只由 exit 形成（m2 §13.3 L1652）：Some(0) → Pass；其他 → Fail{findings}。不讀 payload。
pub fn gate_verdict_from_exit(exit: Option<i32>, findings: Vec<Finding>) -> EvidenceVerdict;

/// E7（§10.4）：builder 換 branch／另開未登記 worktree → BranchMutation；seed 改動 → InputMutation。
pub fn workspace_violation(
    launch: &LaunchRecord,
    check: Option<&WorkspaceCheckFacts>,
    registered_worktrees: &BTreeSet<String>,
) -> Option<FailureClass>;

/// terminal → JobResult（純函式；result_seq 由 store 傳入）。規則見 §7.4.1（含 MAC、C5、skills_after、E7）。
pub fn job_result_from_terminal(
    launch: &LaunchRecord,
    runtime: &RuntimeRecord,
    terminal: Option<&TerminalRecord>,
    cancel: Option<&CancelIntent>,
    /// 退出依據為 process_tree_exits.origin='manual_recovery'（§6.7.2）：無 terminal 時合成 ExecutorConfig。
    manual_exit: bool,
    pinned_skills: &SkillListSnapshot,
    /// job.input 的 required skill digest（§7.4.1 第 12 列）。
    required_skills: &BTreeSet<Digest>,
    /// harness 命令表的 model 別名（§7.5）。
    model_aliases: &[(String, String)],
    registered_worktrees: &BTreeSet<String>,
    result_seq: Seq,
) -> JobResult;

/// m = accept_job_result(job, result) 的 mismatches：m 非空 → HistoryOnly(m)（含 BuildId 時必含，滿足 0002 trigger
/// `job_results_build_id_mismatch_is_history_only`）；m 空且 !job.current → HistoryOnly(vec![])；否則 Applied。
pub fn harvest_acceptance(job: &Job, result: &JobResult) -> ResultAcceptance;

/// launch 重查（§11.7 L964 六項 → M1 五 bool，§0.5-10）。
pub fn launch_recheck_for(
    job: &Job,
    facts: &ClaimFacts,
    reservation_open: bool,
    materialization_verified: bool,
    skill_support: SkillSupport,
) -> LaunchRecheck;

/// 真實 job 結果是免費訊號（L1539、L1547）：回傳需要寫入的新 Quota；無變化 → None。
pub fn quota_after_job(
    prev: &SubscriptionAvailability,
    outcome: &JobOutcome,
    markers: &BTreeSet<FailureMarker>,
) -> Option<SubscriptionAvailability>;

/// 依 claim 狀態與授權列出應取消的 launched job（§6.10 表）。
pub fn cancel_targets(facts: &ClaimFacts, reason: CancelReason) -> Vec<JobRef>;

/// pending Ready 對帳（B-1；Q-38）的結果。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PendingReadyOutcome {
    /// 可派新列的 ReadyJob（該 stage 無 current Ready 列，或舊列被取代）。
    pub dispatch: Vec<ReadyJob>,
    /// 綁定（除 attempt 外）與推導一致、繼續等 daemon launch 的既有 Ready 列。
    pub keep_pending: Vec<JobRef>,
    /// 推導不再要求或綁定已不同的既有 Ready 列：同交易 is_current=0＋ledger 合法收帳（Bind→Settle(0)→Release，§7.8）。
    pub supersede: Vec<JobRef>,
    /// 有效 actions：推導 actions 中 keep_pending 對應的 ReadyJob 以既有列的 attempt 改寫、其餘原樣
    /// （Core 以 `NextStep::new` 建 effective NextStep；status、derived view 與 admission 都用它，§7.2.2）。
    pub effective_actions: Vec<NextAction>,
}

/// 規則：對每個 current 且 state=Ready 的 job r：
///   推導 actions 中有同 stage 的 ReadyJob x 且 ready_binding_eq(r, x) → keep_pending(r)，x 不派、effective 中 x 改寫為 r 的 attempt；
///   否則 → supersede(r)。其餘 ReadyJob → dispatch。property：輸出後每個 stage 至多一個 current Ready 列；
///   effective_actions 與原 actions 等長且只在「ReadyJob 的 attempt 改為既有 current Ready 列」處不同。
pub fn reconcile_pending_ready(facts: &ClaimFacts, actions: &[NextAction]) -> PendingReadyOutcome;

/// (stage, persona, agent_model, stage_contract_digest, input) 全等；attempt 與 estimated_units 不比。
pub fn ready_binding_eq(job: &Job, ready: &ReadyJob) -> bool;
```

`harvest_acceptance` 對 `!job.current` 且無綁定不符時回 `HistoryOnly(vec![])`（空清單＝非綁定原因；`Diagnostic::HistoryOnlyResult` 照常產生）；有綁定不符時一律帶出原因（不得以空清單蓋掉 `BuildId`，否則 0002 trigger RAISE、harvest 交易永遠失敗），不新增 `BindingMismatch` 變體。`launch_recheck_for` 的五 bool：`job_current` ＝ `job.current` ∧ `state == Ready` ∧ facts 中同 stage 無更高 attempt 的 job；`authorization_applies` ＝ claim 未結案 ∧ 最新授權的 `allowed_agent_models` 含 `job.agent_model`；`agent_model_eligible` ＝ 最新 Quota snapshot 的 `decide_availability ∈ {Available, AvailableQuotaUnknown}` ∧（stage 有 required skill ⇒ `skill_support == MaterializedDirectory` ∧ 命令表 `skill_usage_reporting == true`，§8.6、Q-44）；gate job 不檢查 skill 支援；`reservation_valid ＝ reservation_open`；`pinned_snapshots_present` ＝ `load_skill_list_by_digest` 存在 ∧ `materialization_verified`。

### 4.5 snapshot.rs／resource.rs additive（Q-03）

```rust
pub enum SnapshotBody {
    // …既有變體不變…
    AgentCapability {
        available: Vec<AgentModel>,
        /// M3：discover 六欄；空時不序列化 → 既有 agent_capability 列 id 不變。
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        discovered: Vec<DiscoveryRecord>,
    },
    // …
}

pub struct SubscriptionAvailability {
    // …既有七欄不變…
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub weekly_reset_unix: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub five_hour_reset_unix: Option<u64>,
}
```

`decide_availability` 不讀兩個 reset 欄（判定表不變）；它們只供 status 顯示（§17.1 L1531）與 `WaitingCondition::WindowReset`／`WaitingCondition::WeeklyReset` 的喚醒時間。必測：`snapshot_m1_agent_capability_and_quota_json_round_trip_id_unchanged`。

### 4.6 skill.rs additive

```rust
/// 掃描器對一個 skills root 子項的觀測（daemon 產生；domain 純驗證）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SkillDirectoryFacts {
    /// 目錄名（相對 skills root；不含路徑分隔）。
    pub dir_name: String,
    pub symlink_dangling: bool,
    pub symlink_outside_root: bool,
    pub has_skill_md: bool,
    pub frontmatter_name: Option<String>,
    pub frontmatter_description: Option<String>,
    /// 目錄樹內所有一般檔（相對路徑 `/` 分隔、NFC、排序, 內容 digest）；跟隨 symlink 取內容；
    /// 排除清單（`.git/`、`__pycache__/`、`*.pyc`、`.DS_Store`）在掃描時套用——被排除的檔不列入、也永不被複製（§9.4）。
    pub files: Vec<(String, Digest)>,
    pub unreadable: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SkillInvalidReason {
    MissingSkillMd,
    MissingName,
    MissingDescription,
    NameMismatch,
    DanglingSymlink,
    TargetOutsideRoot,
    Unreadable,
}

/// 固定對外文字（統一名稱、不含路徑）：缺 SKILL.md／缺名稱／缺說明／名稱與目錄不一致／symlink 目標不存在／symlink 指向 skills 目錄外／無法讀取。
pub fn skill_invalid_text(reason: SkillInvalidReason) -> &'static str;

/// digest＝Digest::of(&files)（files 已在掃描時套用排除清單；本函式另以同一清單斷言輸入不含被排除路徑，§9.2）。
/// 執行後重算（skills_after）不套用排除：對 materialized 目錄全量列舉，多出任何檔即不等（§9.4）。
pub fn skill_content_digest(files: &[(String, Digest)]) -> Digest;

/// → SkillListEntry{name: dir_name, description, digest, validation}；Invalid 的 reason 為 skill_invalid_text。
pub fn validate_skill_directory(facts: &SkillDirectoryFacts) -> SkillListEntry;

/// materialization 證明：複製到 job HOME 後重算的 digest 必須等於 pinned entry digest。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MaterializationReceipt {
    pub job: JobRef,
    pub skills: Vec<(String, Digest)>,
    pub all_match: bool,
}
```

`list_digest()`／`valid_digests()` 不變（name 排序、含 Invalid 項，`crates/thala-domain/src/skill.rs:31–44`）。

### 4.7 facts.rs／worktree.rs additive（m2-adv-16、m3-todo-03）

```rust
pub struct ClaimFacts {
    // …既有欄不變…
    /// daemon 以 PID＋start time＋nonce＋tree 已空確認退出、或主 agent confirm-absent 的 job（來源 process_tree_exits 表）。
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    pub exited_process_trees: BTreeSet<JobRef>,
    /// plan 採信當下的 skill 清單（plan.skill_list_digest 回查；m3-todo-03）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub adopted_skill_list: Option<SkillListSnapshot>,
}

/// G11：不改 M2 的 worktree_condition；新函式只把條件 (1) 擴為
/// process_exited = liveness(envelope, current) == Impossible || facts.exited_process_trees.contains(job)。
/// property：(2)(3)(4) 與 worktree_condition 逐欄相同；exited_process_trees 為空時整體逐值相同。
pub fn worktree_condition_with_exit(facts: &ClaimFacts, record: &WorktreeRecord) -> WorktreeCondition;

/// m3-todo-03：以採信當下清單判斷 stage 的明確 pin 是否本來就是名稱解析結果；
/// 是 → 名稱改解析後退休；否（真正的明確 pin）且不在最新清單 → 保留並使 InputManifest::new fail-closed。
pub fn stage_required_skill_digests_with_adopted(
    stage: &Stage,
    latest: &SkillListSnapshot,
    adopted: Option<&SkillListSnapshot>,
) -> BTreeSet<Digest>;
```

`adopted == None`（M2 facts、或 plan 無清單）時行為與 `stage_required_skill_digests` 相同（回歸 property `s9_m3_without_adopted_list_matches_m2_behavior`）。**呼叫點切換無法在 Core 包裝層完成**：`InputManifest` 由 `derive_next_step` 內的私有 `fn input_manifest`（`crates/thala-domain/src/next_step.rs:4299` 起；skill digest 呼叫在 `:4333`，2026-10-10 grep，WP0 再 grep）建立，`RequiredSkillMissing` 也在推導內轉成 `BlockedReason`；`input_manifest_covers_stage`（`crates/thala-domain/src/job.rs:95`）同樣寫死舊函式。因此 WP1 確定修改這兩個呼叫點改用 `stage_required_skill_digests_with_adopted(stage, &list, facts.adopted_skill_list.as_ref())`（§13.2 第 2 列，需編排者授權；§1.4 的唯一例外）。

### 4.8 projection.rs／decision.rs additive：derived view、monitor、決定來源、主 agent 入口

```rust
/// monitor 協定版本（L1426 versioned；M6 consumer 以 v1 pin，L1430、L2244）。M3 = 1。
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(transparent)]
pub struct MonitorProtocolVersion(pub u32);

/// cursor = notifications.notification_seq（AUTOINCREMENT，單調；可能跳號）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(transparent)]
pub struct MonitorCursor(pub i64);

/// Core 每次推導後寫入的投影快取（G1）；monitor／CLI 只讀它（L1420）。不是 authority：整表刪除後下一 tick 重建。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DerivedViewRecord {
    pub claim: ClaimId,
    /// 推導所用 facts 的 observed_seq（全域序號；只作稽核，不用於新鮮度判定）。
    pub facts_seq: Seq,
    /// 新鮮度指紋：`claim_facts_digest`＝Digest(該 claim 的 load_claim_facts_with_runtime 結果，observed_seq 置 0)。
    /// view_stale 以它比較；其他 claim 的寫入不改變它（§10.7.3）。
    pub facts_digest: Digest,
    /// pending Ready 對帳後的 effective NextStep 的 actions（`PendingReadyOutcome.effective_actions`），逐項
    /// serde_json::to_value（NextAction 只有 Serialize，不改 M1 型別；只供顯示，admission 由 Core 以記憶體中的 effective NextStep 執行）。
    pub actions: Vec<serde_json::Value>,
    /// 對外文字（next_step_view；只用統一名稱）。
    pub rendered: NextStepView,
    /// actions 中的 AskMainAgent(Question) 抽出（Question 可反序列化）。
    pub questions: Vec<Question>,
    pub diagnostics: Vec<String>,
    /// workflow_progress_with_trace 的結果。
    pub progress: WorkflowProgress,
    /// 最近一次 launch 重查失敗的理由（daemon upsert 到 durable 表 launch_refusals，Core 推導時讀入；notifications 只作喚醒）。
    pub launch_refusals: Vec<LaunchRefusal>,
    /// 等待 daemon launch 的既有 Ready 列（PendingReadyOutcome.keep_pending）。
    pub pending_launch: Vec<JobRef>,
    pub closed: bool,
    pub derived_unix: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum InspectTarget { Job(JobRef), Candidate(CandidateId), Evidence(EvidenceId) }

/// §15.1 六項（L1378–1383）＋訂閱、runtime 狀態、最小 doctor。全部只讀 SQLite 表、derived_views 與 runtime 檔。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "query", rename_all = "snake_case", deny_unknown_fields)]
pub enum MonitorQuery {
    Status { claim: Option<ClaimId> },
    Inspect { claim: ClaimId, target: InspectTarget },
    NextStep { claim: ClaimId },
    DecisionQueue,
    WorkflowProgress { claim: ClaimId },
    Events { after: MonitorCursor, limit: u32 },
    /// 先 replay after 之後的事件，再持續推送新事件（L1387）。
    Subscribe { after: MonitorCursor },
    /// agent／skill／runtime instance／tick 統計；不觸發 discover（refresh 由 CLI 先做，§8.7）。
    RuntimeStatus,
    Doctor,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MonitorRequest {
    pub protocol: MonitorProtocolVersion,
    pub query: MonitorQuery,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum InspectView {
    Job { job: Job, runtime: Option<RuntimeRecord>, results: Vec<JobResult> },
    /// Candidate／Evidence 在 M1／M2 只有 Serialize（反序列化走各自的 wire 驗證），故以 serde_json::to_value 傳遞，
    /// client 端以既有 wire 驗證型別解讀；不為 monitor 放寬 M1 型別。
    Candidate(serde_json::Value),
    Evidence(serde_json::Value),
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ClaimStatusView {
    pub claim: ClaimId,
    pub closed: bool,
    pub rendered: NextStepView,
    pub facts_seq: Seq,
    /// derived_views.facts_digest ≠ 目前該 claim 的 `claim_facts_digest` → true（monitor 照實回報，不自行推導；
    /// 算 digest 只讀 facts、不呼叫推導或投影函式）。
    pub view_stale: bool,
    pub running_jobs: Vec<JobRef>,
    pub pending_launch: Vec<JobRef>,
    /// 尚待 Core 處理的 `thala decide` 回答（answer_requests 中 outcome 為 NULL 者）。
    pub pending_answers: u32,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AgentStatusView {
    pub agent_model: AgentModel,
    pub subscription: String,
    pub decision: AvailabilityDecision,
    /// 統一名稱固定文字：可用／額度未知／登入未知／跳下一個訂閱／暫時不可用／只等待／不可用（見 doctor）。
    pub label: String,
    /// 此 model 曾在該 harness 的真實 job 中被觀測到（resolved 等於選定且 Applied）；否則 status 標「未驗證」（§0.5-23）。
    pub verified: bool,
    pub discovery: Option<DiscoveryRecord>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SkillStatusView {
    pub list_digest: Digest,
    pub valid: Vec<(String, Digest)>,
    pub invalid: Vec<(String, String)>,
}

/// Core 每 tick 原子寫 <state_dir>/core-tick.json（B-CAP；非 authority）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TickStatsView {
    pub last_tick_ms: u64,
    pub slowest_claim_ms: u64,
    pub open_claims: u32,
    pub live_jobs: u32,
    pub live_worktrees: u32,
    pub tick_unix: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RuntimeStatusView {
    pub runtime_instance_id: Option<String>,
    pub isolation: Option<JobIsolation>,
    pub agents: Vec<AgentStatusView>,
    pub skills: Option<SkillStatusView>,
    pub tick: Option<TickStatsView>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct StatusView {
    pub claims: Vec<ClaimStatusView>,
    pub runtime: RuntimeStatusView,
    /// monitor 不可達、CLI 改為唯讀 SQLite 直讀（B-OB）。
    pub degraded: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DoctorKind {
    SkillInvalid,
    AgentUnavailable,
    WorktreeKept,
    WorktreeIsolated,
    WorktreeCleanupFailed,
    WorktreeAddFailed,
    LocalBranchResidual,
    TemporaryRefResidual,
    CandidateRefCount,
    UidSeparationUnavailable,
    SharedArtifactDir,
    JobUndetermined,
    CoreRestartsExhausted,
    TickSlow,
    /// 不可解析的 snapshot 列已記入 isolated_snapshots，推導改用前一筆有效 snapshot（C6 L256，§11.5）。
    SnapshotIsolated,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DoctorEntry {
    pub kind: DoctorKind,
    pub claim: Option<ClaimId>,
    pub job: Option<JobRef>,
    /// 對外字串（統一名稱；路徑一律相對 worktree root／skills root／state dir）。
    pub detail: String,
}

/// 最小 doctor（Q-07）：L1709 六項中除磁碟用量外的四個計數＋明細。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DoctorView {
    pub orphan_worktrees: u32,
    pub residual_local_branches: u32,
    pub temporary_refs: u32,
    pub candidate_refs: u32,
    pub entries: Vec<DoctorEntry>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum NotificationKind {
    WorktreeNotRegistered,
    WorktreeCleanupFailed,
    ClaimSubmitted,
    NextStepChanged,
    JobDispatched,
    LaunchRefused,
    JobLaunched,
    JobTerminalCollected,
    JobCancelRequested,
    DecisionRecorded,
    ClaimClosed,
    SnapshotChanged,
    RuntimeInstanceChanged,
    AnswerRequested,
}

/// outbox 一列（L1424：event_id／sequence／claim_id／kind／created_at_core）；V7：只是 durable wake-up hint。
/// event_id 寫入時產生並存於列內（replay 回傳同一值，consumer 據以去重）；notifications.event_id 有 UNIQUE 索引。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct NotificationRecord {
    pub cursor: MonitorCursor,
    pub event_id: String,
    pub claim: Option<ClaimId>,
    pub kind: NotificationKind,
    /// 事件發生交易的 facts 序號（＝notifications.cursor_seq；consumer 以查詢重讀 authority）。
    pub facts_seq: Seq,
    /// Core 牆鐘 unix 秒；只作 diagnostic（L1336），不保證單調。
    pub created_at_core: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MonitorError {
    ProtocolMismatch { supported: MonitorProtocolVersion },
    /// cursor 早於保留的最舊事件 → consumer 必須重新查詢狀態（V7：query 是 authority）。
    CursorExpired { oldest: MonitorCursor },
    NotFound,
    Malformed,
    /// 單一 claim 的投影列壞掉或缺：只影響該 claim（C6）。
    ViewUnavailable { claim: ClaimId, reason: String },
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MonitorReply {
    Status(StatusView),
    Inspect(InspectView),
    NextStep(DerivedViewRecord),
    DecisionQueue(Vec<(ClaimId, Question)>),
    WorkflowProgress(WorkflowProgress),
    Events { events: Vec<NotificationRecord>, next: MonitorCursor },
    Event(NotificationRecord),
    RuntimeStatus(RuntimeStatusView),
    Doctor(DoctorView),
    Error(MonitorError),
}

/// decisions.origin 與 process_tree_exits.origin 的值域（Q-23；M5 介入量測 L2455 的分類輸入）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DecisionOrigin { Core, MainAgentCli, ManualRecovery }

/// `thala submit --file <claim.json>`（R04 L2478；R27 L2501 格式不綁 YAML）：全部欄位為既有 domain wire 型別。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SubmitRecord {
    pub claim: ClaimId,
    pub issue: Option<String>,
    pub repo: String,
    pub target_branch: String,
    pub spec: Spec,
    pub authorization: Authorization,
    pub budget: Budget,
    pub workflow: WorkflowKind,
}

/// `thala decide` 的回答（只用既有 wire 型別，G6）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AnswerRecord {
    Approve,
    Reject { reason: NonEmptyString },
    Select { candidate: CandidateId },
    Disposition { disposition: FindingDisposition },
}

/// `thala decide` 寫入的回答要求（answer_requests 一列；Core 下一 tick 以新鮮推導判定並以 `store::admit` 寫入，§10.7.3）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AnswerRequest {
    pub claim: ClaimId,
    /// 回答的問題本身（以值比對，不以索引；Core 只在新鮮推導的 effective actions 仍含 AskMainAgent(question) 時套用）。
    pub question: Question,
    pub answer: AnswerRecord,
    pub origin: DecisionOrigin,
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum AnswerError {
    #[error("問題不在目前的下一步中")]
    QuestionNotOpen,
    /// CLI 等待 Core 處理回答要求逾時；要求保留，Core 之後仍依同一規則處理（status 顯示待處理數）。
    #[error("下一步尚未更新，請稍後重試")]
    ViewStale,
    #[error("此問題不接受這種回答")]
    AnswerNotApplicable,
    #[error("M3 不支援此問題的核准回答；可 reject，或以 submit 提交新版本")]
    Unsupported,
}
```

純函式：`derived_view_for(effective_step, facts, facts_digest, workflow, pending, refusals, derived_unix) -> DerivedViewRecord`（Core 唯一的投影入口；`next_step_view`、`workflow_progress_with_trace` 只在此呼叫，monitor 不呼叫）；`notification_event_id(kind, claim, facts_seq, ordinal, prev_cursor) -> String`（`Digest::of(&(kind, claim, facts_seq, ordinal, prev_cursor))` 前 32 hex；`ordinal`＝同交易內第幾筆 hint；`prev_cursor`＝同一 `BEGIN IMMEDIATE` 交易內插入前讀到的 `sqlite_sequence` 中 notifications 的值——跨交易必不同，因此不同交易即使 facts_seq 相同也不撞號）；`events_page_is_gapless(after, events) -> bool`（只驗嚴格遞增且 > after，不驗連號）；`decision_for_answer(question, answer, facts) -> Result<DecisionKind, AnswerError>`（§10.7.3）；`validate_submit(record) -> Result<(), DomainError>`（spec 至少一條驗收標準、claim id 字元集 `[A-Za-z0-9._-]`）。

### 4.9 thala-daemon 型別（trait 與設定；受完整白名單約束）

```rust
/// agent 介面（L925–933）：只翻譯 harness protocol 與實際執行資料；不做 workflow、重試、fallback、選模。
/// 計畫五動作的對應：discover／launch／collect 為本 trait；inspect／cancel 的 process 層屬 ProcessTreePort。
pub trait AgentPort {
    fn harness(&self) -> HarnessKind;
    /// 只能執行 HarnessCommandTable 內的命令（零付費）。
    fn discover(&self, table: &HarnessCommandTable, runner: &dyn CommandRunPort) -> DiscoveryRecord;
    /// 產生 harness argv（含 job HOME 內 skills 的交付方式）；不 spawn。
    fn launch_argv(&self, launch: &LaunchRecord, prompt_file: &str) -> Result<Vec<String>, AgentError>;
    /// harness 層狀態（多數 harness 無；預設 None）。
    fn inspect(&self, _runtime_dir: &str) -> Option<serde_json::Value> { None }
    /// 由 stdout／stderr 檔與 payload 檔解析 observed_agent_model、payload、failure_markers、used_skills。
    fn collect(&self, stdout_path: &str, stderr_path: &str, payload_path: &str) -> CollectedFacts;
    /// harness 專屬的溫和停止（預設無）；process tree kill 屬 ProcessTreePort。
    fn cancel(&self, _runtime_dir: &str) {}
}

pub struct CollectedFacts {
    pub observed_agent_model: Option<AgentModel>,
    pub payload: Option<serde_json::Value>,
    pub failure_markers: BTreeSet<FailureMarker>,
    pub used_skills: Vec<(String, Digest)>,
    pub skill_usage_reported: bool,
}

pub enum AgentError { UnsupportedOption(String), SkillDeliveryUnsupported, UnknownPlaceholder(String) }

/// harness/<name>.json 的載入結果：每種 HarnessCommandKind 至多一條 argv；不存在 → 該欄 unknown（fail-closed）。
pub struct HarnessCommandTable {
    pub harness: HarnessKind,
    pub subscription: String,
    /// 執行檔名的 env 鍵（THALA_CODEX_BIN 等；值只在 bin main 讀取後注入）。
    pub executable_env: String,
    pub commands: BTreeMap<HarnessCommandKind, Vec<String>>,
    /// (stderr 子字串或結構化錯誤碼, 標記)。
    pub markers: Vec<(String, FailureMarker)>,
    /// 宣告的候選 model 清單（設定斷言；未經真實 job 觀測者 status 標「未驗證」，§8.7）。
    pub models: Vec<String>,
    /// (選定名, harness 回報的觀測名)：C5 比對只接受全等或命中本表（不做前綴或模糊比對，§7.5）。
    pub model_aliases: Vec<(String, String)>,
    /// job 命令範本；只允許 {model}、{prompt}、{home}、{worktree}、{skills}、{payload} 佔位符，必含 {model}（C5）。
    pub launch_argv: Vec<String>,
    /// payload 檔中實際 model 的 JSON pointer；None → 看似成功的 job 恆 ContractViolation（失敗 job 仍保留失敗類別，§7.4.1）。
    pub identity_pointer: Option<String>,
    pub skill_support: SkillSupport,
    /// harness 能否回報實際使用的 skill；false → 不得承擔有 required skill 的 stage（§8.6、Q-44）。
    pub skill_usage_reporting: bool,
    /// 相對 credential_source_home 的憑證檔（複製到 job HOME，0600；Q-27）。
    pub credential_files: Vec<String>,
}

/// 子程序執行的注入點（測試以 fake harness 實作並記錄 argv）。
pub trait CommandRunPort {
    fn run(&self, program: &str, argv: &[String], env: &BTreeMap<String, String>, timeout_secs: u64) -> CommandOutcome;
}

pub struct CommandOutcome { pub exit_code: Option<i32>, pub stdout: Vec<u8>, pub stderr: Vec<u8>, pub not_found: bool }

/// process tree 的平台實作（platform/unix.rs、platform/windows*.rs）。
pub trait ProcessTreePort {
    fn spawn_wrapper(&self, launch_path: &str, launch: &LaunchRecord) -> Result<u64, LaunchError>;
    fn probe(&self, runtime: &RuntimeRecord) -> ProcessFacts;
    fn nonce_process_exists(&self, nonce: &str, launch: &LaunchRecord) -> Option<bool>;
    /// 只在 inspect_outcome(probe) == Alive 時呼叫。先終止 wrapper 以外的全部成員（Linux：逐一處理 session 內每個
    /// pgid／pid 的 SIGTERM→寬限→SIGKILL；Windows：以 JobObjectBasicProcessIdList 列舉後逐一 TerminateProcess），讓 wrapper
    /// 能讀 cancel.json、量測並寫 terminal（timed_out 等由 wrapper 記錄）；wrapper 在寬限後仍未退出才終止 wrapper
    /// （Windows 最後 TerminateJobObject）。
    fn kill_tree(&self, runtime: &RuntimeRecord, grace_secs: u64) -> Result<(), LaunchError>;
}

pub enum LaunchError { Spawn(String), RuntimeRecordTimeout, ShellUnsupported(String), Platform(String) }

/// runtime epoch 的注入點（§6.8）。
pub trait RuntimeEpochPort { fn epoch(&self) -> (RuntimeInstanceSource, String); }

/// 全部路徑由呼叫端注入；production 預設由 bin main 從 THALA_HOME 推得（未設則 $HOME/.thala）。
pub struct RuntimePaths {
    pub state_dir: String,
    pub state_db: String,
    pub runtime_root: String,
    pub worktree_root: String,
    pub isolation_root: String,
    pub job_home_root: String,
    pub skills_root: String,
    pub skill_cache_root: String,
    pub credential_source_home: String,
    pub monitor_endpoint: String,
}

/// daemon 設定（JSON 檔；THALA_CONFIG 或 --config）。測試一律指向 tempdir。
pub struct DaemonConfig {
    pub paths: RuntimePaths,
    pub repo_dir: String,
    pub harness_tables: Vec<HarnessCommandTable>,
    /// Linux 且 daemon 為 root：persona → (uid, gid)；planner 與 reviewer 同層（Q-05）。
    pub persona_uids: BTreeMap<Persona, (u32, u32)>,
    pub core_uid: Option<(u32, u32)>,
    /// 同 UID 模式（非 root／Windows）是否允許派工（B-U；預設 false）。
    pub same_uid_opt_in: bool,
    /// 預設 builder 3600／reviewer 1800／planner 900（G13；Core 時鐘判定，L1336）。
    pub job_timeout_secs: BTreeMap<Persona, u64>,
    /// gate job 未指定時的逾時（預設 3600）。
    pub gate_timeout_secs: u64,
    /// shell 結束後等待 tree 內殘留成員的寬限（預設 10 s），逾時 TERM→KILL。
    pub straggler_grace_secs: u64,
    /// kill_tree 的 TERM→KILL 寬限（預設 10 s）。
    pub kill_grace_secs: u64,
    /// candidate ref 保留期（m2 §13.1 第 5 項；預設 90 天）。
    pub retention_secs: u64,
    pub tick_interval_ms: u64,
    /// worktree 上限（M2 workspace_capacity 推導的上限；預設 8，B-CAP）。
    pub worktree_capacity: u32,
    /// job HOME 內 .gitconfig 的 commit identity（job 的 git 不使用真實使用者設定）。
    pub job_git_identity: (String, String),
    /// Windows：pwsh 路徑或名稱（要求 ≥ 7.4；Q-26）。
    pub powershell_bin: String,
    /// bin main 讀取後注入的環境（PATH、SystemRoot、TEMP）；lib 不讀環境（§2.4 第 4 點）。
    pub inherited_env: BTreeMap<String, String>,
    /// gate／job 可用的 toolchain 執行物（名稱 → 絕對路徑，設定檔明列）；wrapper 在 job HOME 建 `.thala-bin/` 只連到這些，
    /// job PATH＝gate 宣告的 worktree 執行物目錄＋`.thala-bin/`＋最小系統目錄（§7.4.2）。
    pub toolchain_executables: BTreeMap<String, String>,
}

/// crash injection 切點（§10.5；test-support feature；命中時 std::process::abort()）。serde 值即 THALA_TEST_CRASH_AT 字串，
/// 只在 test-support 下 derive：`#[cfg_attr(feature = "test-support", derive(Serialize, Deserialize))]`。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "test-support", derive(Serialize, Deserialize))]
#[cfg_attr(feature = "test-support", serde(rename_all = "snake_case"))]
pub enum CrashPoint {
    WorktreeAfterIntent,
    WorktreeAfterAdd,
    LaunchAfterLaunchJson,
    LaunchAfterSpawn,
    /// wrapper 已寫 runtime.json.tmp、rename 前（F-H4）。
    WrapperRuntimeTmpWritten,
    WrapperAfterRuntimeJson,
    /// daemon 已見 runtime.json、`launch_job` 交易前（F-L3）。
    LaunchAfterRuntimeObservedBeforeSqlite,
    WrapperTerminalTmpWritten,
    LaunchAfterSqliteLaunch,
    CoreHarvestBeforeCommit,
    GitAfterRefUpdateBeforeResult,
    CoreCandidateAcceptedBeforeRefIntent,
    WorktreeAfterRefPersistedBeforeDeleted,
    WorktreeAfterDeletedBeforeRemove,
    CoreDispatchAfterCommit,
}
```

### 4.10 thala-git 型別

```rust
/// `git worktree list --porcelain -z` 的一筆。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GitWorktreeRecord {
    pub path: String,
    pub head: Option<CommitId>,
    pub branch: Option<String>,
    pub detached: bool,
    pub locked: bool,
    pub prunable: bool,
}
```

`GitOperation` additive 一欄（m2-adv-08；Resync 時 Core 預先指派子代 candidate id，adapter 在同一操作建 ref）：

```rust
pub struct GitOperation {
    // …M1／M2 既有欄位不變（含 m2-adv-06 的 candidate）…
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub child_candidate: Option<CandidateId>,
}
```

### 4.11 store 回傳型別、`StoreError` 新變體與散文引用索引

```rust
/// harvest_job_result 的結果（§5.4）：重複收取不寫任何列。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HarvestOutcome { Collected(ResultAcceptance), AlreadyCollected }

/// dispatch_job 的結果：同 (job, attempt) 且綁定逐欄相等的重放為冪等成功；pending Ready 對帳（§7.2.2）是主防線。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DispatchOutcome { Dispatched, AlreadyDispatched }

/// Core 派工：insert_job（state=Ready）＋ledger Estimate→Reserve 兩筆（amount 皆＝estimated_units；M1 狀態鏈
/// None→Estimate→Reserve，budget.rs ledger_apply）＋hint JobDispatched，同交易。
pub struct DispatchRecord { pub job: Job, pub estimate: LedgerEntry, pub reserve: LedgerEntry }

/// Core 收取：結果列＋jobs terminal／collected＋（可選）candidate、evidence（完整 admission）＋（reservation 仍 open 時）
/// Settle／Release＋（可選）Quota＋hint。reservation 已收帳（被 supersede 後才 launch 的競態，§7.2.2）→ 兩欄為 None、不寫帳。
pub struct HarvestRecord {
    pub job: JobRef,
    pub result: JobResult,
    pub isolation: JobIsolation,
    pub candidate: Option<Candidate>,
    pub evidence: Option<Evidence>,
    pub settle: Option<LedgerEntry>,
    pub release: Option<LedgerEntry>,
    pub quota: Option<SubscriptionAvailability>,
}

pub enum StoreError {
    // …M1／M2 既有變體不變…
    /// root 模式下 state db 或其 -wal／-shm 的 owner 不是 Core UID（B-2）。
    StateOwnershipMismatch,
}
```

散文中以反引號出現、但**不是**本規格新 pub 型別的名稱（平台 API、std、PowerShell 變數、既有變體、`windows-sys` feature、測試 helper），集中列於此供 `m3_spec_prose_types_are_declared` 以 `code.contains` 比對；它們沒有 `pub` 宣告，不進 `EXACT_WHITELIST`：

```text
既有變體與型別：AuthorizationDoesNotApply PinnedSnapshotMissing ReservationInvalid JobNotCurrent AgentModelIneligible
  DifferentRuntimeInstance ExpectedTargetMismatch RequiredSkillInvalid RequiredSkillMissing NoEligibleAgentModel
  JobRecoveryBlocked RateLimitRetryAfter WindowReset WeeklyReset BudgetExhausted ExecutorConfig ContractViolation
  OutputInvalid ProcessCrash InputMutation BranchMutation ModelUnavailable ModelMismatch WeeklyQuotaExhausted
  WeeklyQuotaLow RateLimited HistoryOnly HistoryOnlyResult NonApplicableEvidence ResourcePolicy RunningJob
  WorkspaceCapacity AskMainAgent ReadyJob GitOperation NextAction CurrentCandidate ShipCandidate FinalApproval
  ConflictScopeNeedsApproval SelectCandidate ApproveChildClaim ResolveBlocked FindingDisposition ApproveSpecChange
  RejectOrAdjustAuthorization ApproveGateChange JudgmentFallback CandidateSelected ChildClaimAuthorized BlockedResolved
  FindingDispositionOverride SpecAdopted PlanAdopted AuthorizationChanged CandidateNotRetained CreateCandidateRef
  RecycleCandidateRef DeleteBranch FormShipCandidate CreatePullRequest CloseIssue OutcomeUnknown ProviderRejected
  ResyncReceipt WorktreeIntent WorktreeRecord WorktreeCondition WorktreeOutcome WorktreeFacts CleanupFailed
  NotRegistered StageOutput GateIdentity LedgerEntry SkillListSnapshot SkillListEntry JobSkillUsage InputManifest
  JobResultBinding LaunchRecheck LaunchRefusal RuntimeEnvelope ClaimFacts NextStepView WorkflowProgress JobOutcome
  EvidenceVerdict BindingMismatch AvailabilityDecision SubscriptionAvailability UnavailableDoctor AvailableQuotaUnknown
  SkipToNext TemporarilyUnavailable WaitingOnly DeterministicFallback JudgmentPort GitHistoryPort GitOperationPort
  GitCli RepoFixture TestRuntime ClaimFactsBuilder DomainError
  NextStep Derivation Close Continue NoLegalPath RetryExhausted JobRecoveryBlocked SemanticRepair MergeReceipt
  Estimate Reserve Bind Settle Release LedgerKind StaleAttempt ClaimRejected Question
std 與平台 API：CommandExt OpenOptions OpenProcess GetProcessTimes CreateJobObjectW OpenJobObjectW AssignProcessToJobObject
  GetCurrentProcess ResumeThread IsProcessInJob TerminateJobObject TerminateProcess QueryInformationJobObject
  JobObjectBasicAccountingInformation JobObjectBasicProcessIdList ActiveProcesses DuplicateHandle CreateToolhelp32Snapshot
  CreateNamedPipeW ConnectNamedPipe MoveFileExW SetConsoleCtrlHandler UnixListener SystemRoot BootId RegGetValueW
  ConvertStringSecurityDescriptorToSecurityDescriptorW GetTokenInformation ConvertSidToStringSidW OnceLock ChildExt
  PrefetchParameters CurrentControlSet
windows-sys features：Win32_Foundation Win32_System_JobObjects Win32_System_Threading Win32_System_Pipes
  Win32_Storage_FileSystem Win32_Security Win32_Security_Authorization Win32_System_IO Win32_System_Console
  Win32_System_Registry Win32_System_Diagnostics_ToolHelp
PowerShell：PSVersionTable ErrorActionPreference PSNativeCommandUseErrorActionPreference PSNativeCommandErrorActionPreference
  LASTEXITCODE NoProfile NonInteractive NoLogo
草稿內名稱（合成時未採用或改名；定稿刪除者）：FaultPoint RuntimeFacts AgentDiscoveryRecord TerminalEnvelope LoadLocationFacts ModelList
  RuntimeEpochInconsistent
計畫原文查詢名（不實作為獨立查詢）：GetClaim ListAttention GetNextWork ListQuestionsForMainAgent ListEvents InspectCandidate Inspectevidence InspectJob
```

### 4.X M3 additive 型別定稿（白名單抽取用；字母排序）

同名型別正式宣告以 §4.2～§4.11 為準；本節集中再宣告供 `spec_type_names()` 抽取，依字母排序（WP0 寫入 `EXACT_WHITELIST` 時與 m1∪m2 合併後整體重排）。M1／M2 既有型別（`SnapshotBody`、`SubscriptionAvailability`、`ClaimFacts`、`GitOperation`、`StoreError`）在上文以 additive 形式重列，不在此重複。

```rust
pub enum AgentError { UnsupportedOption(String), SkillDeliveryUnsupported, UnknownPlaceholder(String) }
pub trait AgentPort { /* §4.9 */ }
pub struct AgentStatusView { /* §4.8 */ }
pub enum AnswerError { /* §4.8 */ }
pub enum AnswerRecord { /* §4.8 */ }
pub struct AnswerRequest { /* §4.8 */ }
pub enum BuildInputKind { CurrentCandidate, ShipCandidate, NoCandidate }
pub struct BuildLocationFacts { /* §4.4 */ }
pub struct CancelIntent { /* §4.3 */ }
pub enum CancelReason { ClaimRejected, Timeout, AuthorizationTightened, StaleAttempt }
pub struct ClaimStatusView { /* §4.8 */ }
pub struct CollectedFacts { /* §4.9 */ }
pub struct CommandOutcome { /* §4.9 */ }
pub trait CommandRunPort { /* §4.9 */ }
pub enum CrashPoint { /* §4.9 */ }
pub struct DaemonConfig { /* §4.9 */ }
pub enum DecisionOrigin { Core, MainAgentCli, ManualRecovery }
pub struct DerivedViewRecord { /* §4.8 */ }
pub struct DiscoveryRecord { /* §4.2 */ }
pub enum DiscoverySignalKind { CliVersion, LoginStatus, FreeQuota, RealJobResult }
pub enum DispatchOutcome { Dispatched, AlreadyDispatched }
pub struct DispatchRecord { /* §4.11 */ }
pub struct DoctorEntry { /* §4.8 */ }
pub enum DoctorKind { /* §4.8 */ }
pub struct DoctorView { /* §4.8 */ }
pub enum FailureMarker { /* §4.4 */ }
pub struct GitWorktreeRecord { /* §4.10 */ }
pub enum HarnessCommandKind { Version, LoginStatus, FreeQuota }
pub struct HarnessCommandTable { /* §4.9 */ }
pub struct HarnessFailureFacts { /* §4.4 */ }
pub enum HarnessKind { Codex, Claude, Agy }
pub enum HarvestOutcome { Collected(ResultAcceptance), AlreadyCollected }
pub struct HarvestRecord { /* §4.11 */ }
pub enum InspectOutcome { Alive, Exited, ForeignProcess, Unreadable }
pub enum InspectTarget { /* §4.8 */ }
pub enum InspectView { /* §4.8 */ }
pub enum JobIsolation { UidSeparated, SameUidOptIn }
pub enum JobStateKind { Ready, Launched, Terminal }
pub enum LaunchError { /* §4.9 */ }
pub enum LaunchKind { /* §4.3 */ }
pub struct LaunchRecord { /* §4.3 */ }
pub enum LoginState { LoggedIn, LoggedOut, Unknown }
pub struct MaterializationReceipt { /* §4.6 */ }
pub struct MonitorCursor(pub i64);
pub enum MonitorError { /* §4.8 */ }
pub struct MonitorProtocolVersion(pub u32);
pub enum MonitorQuery { /* §4.8 */ }
pub enum MonitorReply { /* §4.8 */ }
pub struct MonitorRequest { /* §4.8 */ }
pub enum NotificationKind { /* §4.8 */ }
pub struct NotificationRecord { /* §4.8 */ }
pub struct PendingReadyOutcome { /* §4.4 */ }
pub struct ProcessFacts { /* §4.3 */ }
pub trait ProcessTreePort { /* §4.9 */ }
pub enum ProcessTreeRef { ProcessGroup { pgid: u64 }, JobObject { name: String } }
pub struct QuotaReading { /* §4.2 */ }
pub struct RediscoverFacts { /* §4.3 */ }
pub enum RediscoverOutcome { /* §4.3 */ }
pub trait RuntimeEpochPort { /* §4.9 */ }
pub struct RuntimeInstanceRecord { /* §4.3 */ }
pub enum RuntimeInstanceSource { Injected, BootEpoch }
pub struct RuntimePaths { /* §4.9 */ }
pub struct RuntimeRecord { /* §4.3 */ }
pub struct RuntimeStatusView { /* §4.8 */ }
pub struct SkillDirectoryFacts { /* §4.6 */ }
pub enum SkillInvalidReason { /* §4.6 */ }
pub struct SkillStatusView { /* §4.8 */ }
pub enum SkillSupport { MaterializedDirectory, Unsupported, Unknown }
pub struct StatusView { /* §4.8 */ }
pub struct SubmitRecord { /* §4.8 */ }
pub struct TerminalRecord { /* §4.3 */ }
pub struct TickStatsView { /* §4.8 */ }
pub struct WorkspaceCheckFacts { /* §4.3 */ }
```

純函式一覽（不進白名單，列供 WP 對照）：`claim_facts_digest`（store 讀取端的 digest 計算，無推導）、`harness_table_free_commands_valid`（§8.2 靜態檢查）、`c5_model_matches`（§7.5 全等或別名）、`availability_inputs`、`inspect_outcome`、`rediscover_decision`、`runtime_instance_for`、`hmac_sha256`、`terminal_mac`、`classify_failure`、`actual_build_from_location`、`path_within`、`gate_verdict_from_exit`、`workspace_violation`、`job_result_from_terminal`、`harvest_acceptance`、`launch_recheck_for`、`quota_after_job`、`cancel_targets`、`reconcile_pending_ready`、`ready_binding_eq`、`skill_invalid_text`、`skill_content_digest`、`validate_skill_directory`、`worktree_condition_with_exit`、`stage_required_skill_digests_with_adopted`、`derived_view_for`、`notification_event_id`、`events_page_is_gapless`、`decision_for_answer`、`validate_submit`。

---

## 5. SQLite schema migration 0004

### 5.0 原則與 runner
- **append-only、零重建**：0004 只用 `ALTER TABLE … ADD COLUMN`（nullable、無 DEFAULT 或常數 DEFAULT，可帶 CHECK）、新表、`BEFORE INSERT`／`BEFORE UPDATE OF` trigger，以及一個 insert-guard trigger 的 DROP＋重建（只換 trigger 定義，不碰表）。不重建任何表——特別是 `notifications`（AUTOINCREMENT；重建會重置 `sqlite_sequence` 而破壞 cursor 單調）。runner（`crates/thala-store/src/migrate.rs:25–70`）照舊在交易外關 FK、`BEGIN IMMEDIATE`、逐版本執行、每版後 `foreign_key_check` 必空、整批單一交易。
- **編號**：`0004_m3.sql` 為 M2 合併後的下一號；若 M2 收尾另增 migration，順延並同步改本節與 §12 測試名。
- **登錄**：每個新表加入 `schema::TABLES`（25 → 32：七張新表）；每個新 trigger 加入 `schema::TRIGGERS`，且依性質加入 `IMMUTABLE_TRIGGERS`（UPDATE／DELETE 守護）或 `INSERT_GUARD_TRIGGERS`，並在 `crates/thala-store/tests/immutability.rs` 的 `CASES` 補 setup／action／needle（needle 逐字取自 RAISE 文字）。
- **既有測試同步**（M2 既有檔，§13.2 第 3 項授權）：`empty_database_migrates_to_user_version_3` → `_4`；`migrate_is_idempotent_on_already_migrated_database`（3→4）；`shipped_migration_list_is_exactly_0001_0002_0003` → `…_0004`；`v1_database_migrates_to_v2_preserving_rows`（user_version 與 TRIGGERS 集合）；`broken_0004_migration_fails_and_leaves_version_3` → `broken_0005_migration_fails_and_leaves_version_4`；`table_names_equal_schema_tables_constant` 的 `TABLES.len()` 25 → 32。新增 `v3_database_migrates_to_v4_preserving_rows`（以 0001～0003 建庫、含 notifications 與 decisions 舊列，migrate 後逐表 count 與逐列 digest 相等、新欄為 NULL）。

### 5.1 新欄位（ADD COLUMN）

| 表 | 欄 | 型別 | 寫入者／理由（fixture） |
|---|---|---|---|
| notifications | `event_id` | TEXT（新列必填，由 trigger 強制；`CREATE UNIQUE INDEX notifications_event_id_unique ON notifications(event_id) WHERE event_id IS NOT NULL`） | 全部 outbox 寫入；L1424；F-E4 consumer 去重；撞號即交易失敗（`s15_notification_event_id_unique_across_transactions`） |
| notifications | `created_at_core` | INTEGER（unix 秒） | 同上；L1424；diagnostic |
| decisions | `origin` | TEXT（NULL＝M2 既有列） | Core 寫 `core`、CLI 寫 `main_agent_cli`、doctor 復原寫 `manual_recovery`；Q-23；`decisions_immutable` 整列 trigger 自動凍結新欄 |
| job_results | `isolation` | `TEXT CHECK (isolation IS NULL OR isolation IN ('uid_separated','same_uid_opt_in'))`（NULL＝M2 既有列） | `harvest_job_result`；B-U 稽核 |
| jobs | `launched_unix` | INTEGER（Ready 時 NULL） | `launch_job`；Core 逾時判定（L1336） |
| git_operations | `child_candidate_id` | TEXT（不設 FK：子代 candidate 在結果寫回時才建立） | `insert_git_operation`（Resync；m2-adv-08） |

### 5.2 新表

```sql
-- runtime instance（Q-18 load-or-create；L1805）
CREATE TABLE runtime_instances (
  runtime_instance_id TEXT PRIMARY KEY,
  source              TEXT NOT NULL CHECK (source IN ('injected','boot_epoch')),
  epoch               TEXT NOT NULL,
  created_unix        INTEGER NOT NULL,
  created_seq         INTEGER NOT NULL
);
CREATE TRIGGER runtime_instances_immutable BEFORE UPDATE ON runtime_instances
BEGIN SELECT RAISE(ABORT, 'C8: runtime instance 不可改寫'); END;
CREATE TRIGGER runtime_instances_no_delete BEFORE DELETE ON runtime_instances
BEGIN SELECT RAISE(ABORT, 'C8: runtime instance 不可刪除'); END;

-- process tree 已退出的確認（daemon：PID＋start time＋nonce＋tree 已空；或主 agent confirm-absent）；
-- worktree 條件 (1) 的 live 來源（worktree_condition_with_exit）
CREATE TABLE process_tree_exits (
  job_id      TEXT NOT NULL,
  attempt     INTEGER NOT NULL,
  runtime_instance_id TEXT NOT NULL,
  origin      TEXT NOT NULL CHECK (origin IN ('daemon','manual_recovery')),
  -- daemon 列：'tree_exited'（同 instance，PID＋start time＋nonce＋tree 已空）或 'runtime_instance_changed'
  -- （instance 不同且 probe 確認舊 process 不在＝ConfirmedAbsent；Core 據以決定下一 attempt 的 generation，§7.2.1）；
  -- manual_recovery 列：主 agent 的理由文字（必填）。
  reason      TEXT,
  observed_seq INTEGER NOT NULL,
  PRIMARY KEY (job_id, attempt),
  FOREIGN KEY (job_id, attempt) REFERENCES jobs(job_id, attempt),
  CHECK (origin <> 'manual_recovery' OR (reason IS NOT NULL AND length(reason) > 0)),
  CHECK (origin <> 'daemon' OR reason IN ('tree_exited','runtime_instance_changed'))
);
CREATE TRIGGER process_tree_exits_immutable BEFORE UPDATE ON process_tree_exits
BEGIN SELECT RAISE(ABORT, 'C8: process tree 退出紀錄不可改寫'); END;
CREATE TRIGGER process_tree_exits_no_delete BEFORE DELETE ON process_tree_exits
BEGIN SELECT RAISE(ABORT, 'C8: process tree 退出紀錄不可刪除'); END;
CREATE TRIGGER process_tree_exits_requires_launched BEFORE INSERT ON process_tree_exits
WHEN NOT EXISTS (SELECT 1 FROM jobs WHERE job_id = NEW.job_id AND attempt = NEW.attempt
                 AND runtime_instance_id IS NOT NULL)
BEGIN SELECT RAISE(ABORT, 'C8: 未 launch 的 job 不能有退出紀錄'); END;

-- 取消 running job 的要求（wp9-gap-05；§6.10）
CREATE TABLE job_cancel_requests (
  job_id        TEXT NOT NULL,
  attempt       INTEGER NOT NULL,
  reason_kind   TEXT NOT NULL CHECK (reason_kind IN ('claim_rejected','timeout','authorization_tightened','stale_attempt')),
  detail        TEXT NOT NULL CHECK (length(detail) > 0),
  origin        TEXT NOT NULL CHECK (origin IN ('core','main_agent_cli','manual_recovery')),
  requested_seq INTEGER NOT NULL,
  PRIMARY KEY (job_id, attempt),
  FOREIGN KEY (job_id, attempt) REFERENCES jobs(job_id, attempt)
);
CREATE TRIGGER job_cancel_requests_immutable BEFORE UPDATE ON job_cancel_requests
BEGIN SELECT RAISE(ABORT, 'wp9-gap-05: 取消要求不可改寫'); END;
CREATE TRIGGER job_cancel_requests_no_delete BEFORE DELETE ON job_cancel_requests
BEGIN SELECT RAISE(ABORT, 'wp9-gap-05: 取消要求不可刪除'); END;

-- 投影快取（G1；Core upsert；可整表刪除、可覆寫——不是 authority，無 immutable trigger）
CREATE TABLE derived_views (
  claim_id       TEXT PRIMARY KEY REFERENCES claims(claim_id),
  facts_seq      INTEGER NOT NULL,
  facts_digest   TEXT NOT NULL,      -- claim_facts_digest：新鮮度判定（不用全域 facts 序號）
  view_json      TEXT NOT NULL,      -- DerivedViewRecord canonical JSON
  actions_digest TEXT NOT NULL,      -- Digest::of(actions)，判定 next_step_changed
  derived_unix   INTEGER NOT NULL
);

-- 主 agent 的回答要求（§10.7.3；CLI 寫、Core 處理；outcome 只能由 NULL 寫一次）
CREATE TABLE answer_requests (
  request_id     TEXT PRIMARY KEY,   -- "ar-" + hex16(Digest(claim, question_json, answer_json, requested_seq))
  claim_id       TEXT NOT NULL REFERENCES claims(claim_id),
  question_json  TEXT NOT NULL,
  answer_json    TEXT NOT NULL,
  origin         TEXT NOT NULL CHECK (origin IN ('main_agent_cli','manual_recovery')),
  requested_seq  INTEGER NOT NULL,
  outcome        TEXT CHECK (outcome IS NULL OR outcome IN ('applied','question_not_open','answer_not_applicable','unsupported','claim_closed')),
  processed_seq  INTEGER
);
CREATE TRIGGER answer_requests_outcome_once BEFORE UPDATE ON answer_requests
WHEN OLD.outcome IS NOT NULL OR NEW.request_id IS NOT OLD.request_id OR NEW.claim_id IS NOT OLD.claim_id
  OR NEW.question_json IS NOT OLD.question_json OR NEW.answer_json IS NOT OLD.answer_json
  OR NEW.origin IS NOT OLD.origin OR NEW.requested_seq IS NOT OLD.requested_seq
  OR NEW.outcome IS NULL OR NEW.processed_seq IS NULL
BEGIN SELECT RAISE(ABORT, 'S7: 回答要求只能由未處理寫為已處理一次'); END;
CREATE TRIGGER answer_requests_no_delete BEFORE DELETE ON answer_requests
BEGIN SELECT RAISE(ABORT, 'S7: 回答要求不可刪除'); END;

-- launch 重查拒絕理由（§6.3；daemon upsert；內容不變不寫、不發 hint；不是 authority，可覆寫）
CREATE TABLE launch_refusals (
  job_id        TEXT NOT NULL,
  attempt       INTEGER NOT NULL,
  refusals_json TEXT NOT NULL,       -- Vec<LaunchRefusal> canonical JSON
  observed_seq  INTEGER NOT NULL,
  PRIMARY KEY (job_id, attempt),
  FOREIGN KEY (job_id, attempt) REFERENCES jobs(job_id, attempt)
);

-- 不可解析的 snapshot 列的隔離紀錄（C6 L256；snapshots 本身不可改寫，故以旁表標記；推導載入時跳過）
CREATE TABLE isolated_snapshots (
  snapshot_id   TEXT PRIMARY KEY REFERENCES snapshots(snapshot_id),
  reason        TEXT NOT NULL CHECK (length(reason) > 0),
  isolated_seq  INTEGER NOT NULL
);
CREATE TRIGGER isolated_snapshots_immutable BEFORE UPDATE ON isolated_snapshots
BEGIN SELECT RAISE(ABORT, 'C6: snapshot 隔離紀錄不可改寫'); END;
CREATE TRIGGER isolated_snapshots_no_delete BEFORE DELETE ON isolated_snapshots
BEGIN SELECT RAISE(ABORT, 'C6: snapshot 隔離紀錄不可刪除'); END;
```

`job_cancel_requests`、`process_tree_exits`、`answer_requests`、`isolated_snapshots` 不是 workflow 狀態，而是 daemon／Core／CLI 之間的 durable 事實；`derived_views`、`launch_refusals` 是投影或觀測快取。皆不違反 L937「daemon 不保存 workflow」。

### 5.3 新 trigger（既有表）

```sql
-- jobs：state 只能前進（重接不得把 launched 寫回 ready；重複 harvest 不得把 terminal 寫回 launched）。
-- 被取代的 pending Ready 列（§7.2.2）只改 is_current=0、state 保持 ready，不需要 ready→terminal。
CREATE TRIGGER jobs_state_forward_only BEFORE UPDATE OF state ON jobs
WHEN NOT ((OLD.state = 'ready' AND NEW.state = 'launched')
       OR (OLD.state = 'launched' AND NEW.state = 'terminal')
       OR (OLD.state = NEW.state))
BEGIN SELECT RAISE(ABORT, 'C8: job state 只能 ready→launched→terminal'); END;

-- jobs：runtime 五欄與 launched_unix 只能寫一次（重接不得以新 PID 覆寫；PID reuse 不得改寫 identity）
CREATE TRIGGER jobs_runtime_written_once
BEFORE UPDATE OF runtime_instance_id, pid, process_start_time, process_group_id, nonce, launched_unix ON jobs
WHEN OLD.runtime_instance_id IS NOT NULL AND (
     NEW.runtime_instance_id IS NOT OLD.runtime_instance_id OR NEW.pid IS NOT OLD.pid
  OR NEW.process_start_time IS NOT OLD.process_start_time
  OR NEW.process_group_id IS NOT OLD.process_group_id OR NEW.nonce IS NOT OLD.nonce
  OR NEW.launched_unix IS NOT OLD.launched_unix)
BEGIN SELECT RAISE(ABORT, 'C8: runtime envelope 只能寫一次'); END;

-- jobs：generation 於建立時決定（Core／daemon restart 不建新列故不變；ConfirmedAbsent 後的新 attempt 以 generation_after 決定初值）
CREATE TRIGGER jobs_generation_immutable BEFORE UPDATE OF generation ON jobs
WHEN NEW.generation IS NOT OLD.generation
BEGIN SELECT RAISE(ABORT, 'C8: generation 於建立時決定、不可修改'); END;

-- jobs：terminal_collected 只能 0→1，且必須已有結果列（harvest 單交易冪等的 DDL 防線）
CREATE TRIGGER jobs_terminal_collected_requires_result BEFORE UPDATE OF terminal_collected ON jobs
WHEN NEW.terminal_collected <> OLD.terminal_collected AND (
     OLD.terminal_collected = 1
  OR NOT EXISTS (SELECT 1 FROM job_results WHERE job_id = NEW.job_id AND attempt = NEW.attempt))
BEGIN SELECT RAISE(ABORT, 'C8: terminal 收取需先有結果且不可撤回'); END;

-- notifications：kind 限定清單、新列 event_id 與 created_at_core 必填（V7 hint 表；不加 no_delete／immutable，整表可刪）
CREATE TRIGGER notifications_kind_known BEFORE INSERT ON notifications
WHEN NEW.kind NOT IN ('worktree_not_registered','worktree_cleanup_failed','claim_submitted','next_step_changed',
                      'job_dispatched','launch_refused','job_launched','job_terminal_collected',
                      'job_cancel_requested','decision_recorded','claim_closed','snapshot_changed',
                      'runtime_instance_changed','answer_requested')
  OR NEW.event_id IS NULL OR NEW.created_at_core IS NULL
BEGIN SELECT RAISE(ABORT, 'V7: notification kind 不在清單或缺 event_id／created_at_core'); END;

-- decisions：origin 值域（NULL 允許，供 M2 既有寫入路徑）
CREATE TRIGGER decisions_origin_known BEFORE INSERT ON decisions
WHEN NEW.origin IS NOT NULL AND NEW.origin NOT IN ('core','main_agent_cli','manual_recovery')
BEGIN SELECT RAISE(ABORT, 'Q-23: decision origin 不在清單'); END;

-- git_operations：child_candidate_id 只能出現在 resync
CREATE TRIGGER git_operations_child_candidate_only_for_resync BEFORE INSERT ON git_operations
WHEN NEW.child_candidate_id IS NOT NULL AND NEW.kind <> 'resync'
BEGIN SELECT RAISE(ABORT, 'm2-adv-08: 只有 resync 可預先指派子代 candidate'); END;
```

另：m2-adv-06 的 `candidate_refs` insert guard（created_by 必須是保存同一 candidate 的成功 `create_candidate_ref` 操作）以 DROP＋重建放寬為「或為成功的 `resync` 操作且 `git_operations.child_candidate_id` 等於該列 candidate」，其餘規則逐字保留。實作時以 M2 定稿的 trigger 名與 RAISE 文字為準（WP2 先 `SELECT sql FROM sqlite_master` 取原文，交付 diff 只動 WHEN 子句）。

注意：`notifications_kind_known` 改變了既有 `insert_notification`（不帶 event_id）的行為 → 既有呼叫者（`classify_worktree_directory`，`write.rs:574–591`）同包改走 `insert_notification_tx`；`notifications_are_hints.rs` 的 seed 寫入同步補欄（只補輸入，不改期望）。

### 5.4 store 行為與寫入者分工（write.rs／facts.rs；G17）

| 寫入者 | 入口（全部自開 `BEGIN IMMEDIATE`、同交易寫 outbox hint；交易內不得做 process／git I/O） |
|---|---|
| daemon（runtime 事實） | `record_runtime_instance`、`launch_job`（含競態時同交易寫一列取消要求，見下表）、`record_process_tree_exit`（origin `daemon`）、`insert_snapshot_if_changed`（只限 agent_capability／quota）、`record_launch_refusals`、`insert_worktree_intent`、`append_worktree_event`、`classify_worktree_directory`、`record_worktree_cleanup_failed` |
| Core（authority） | `dispatch_job`、`supersede_ready_job`、`harvest_job_result`、`request_job_cancel`（origin `core`）、`persist_derived_view`、`apply_answer_request`、`isolate_snapshot`、`insert_git_operation`／`record_git_operation_result`、`close_claim`、`insert_gate`、`adopt_plan`、`insert_snapshot_if_changed`（skill_list 掃描，§9.1；真實 job 回寫，§8.5） |
| CLI（主 agent 入口） | `submit_claim`、`request_answer`、`cancel_claim`、`insert_spec`／`insert_authorization_version`（修訂）、`record_process_tree_exit`（origin `manual_recovery`，僅 `doctor --confirm-absent` 且 job 為 Launched） |
| monitor（唯讀） | `open_read_only`、`load_derived_view(s)`、`events_after`、`load_runtime_status`、`load_doctor_facts`、`load_claim_facts`／`claim_facts_digest`（Inspect 與 view_stale 用）、`load_pending_answer_requests` |

lint `daemon_calls_only_runtime_writer_entry_points`（`src/{launch,rediscover,cancel,worktree,skills,agents}/…` 只得呼叫 daemon 欄的寫入口）、`core_and_cli_do_not_call_runtime_writer_entry_points`（`core_loop.rs`、`harvest.rs`、`cli.rs` 不得呼叫 `launch_job`、`record_runtime_instance`）。

| 入口 | 交易內容 | 冪等／拒絕規則 | 倒推 fixture |
|---|---|---|---|
| `record_runtime_instance(conn, source, epoch, now)` | 讀最新列 → `runtime_instance_for` → 若新建則 INSERT＋hint `runtime_instance_changed` | 同 (source, epoch) 回既有 id（不寫）；**呼叫前置**：daemon 已確認前一 instance 的全部 launched 未收取 job 為 Exited／ForeignProcess（tree 0）並已寫 `process_tree_exits(reason='runtime_instance_changed')`，否則不得呼叫（§6.8 閘門；store 另以「存在其他 instance 的 launched 未收取 job 且無 exit 列 → Err」雙重防線） | F-C8-B1、F-C8-C1、F-RI1、F-RI4 |
| `dispatch_job(conn, &DispatchRecord, now)` | `insert_job`＋`Estimate`＋`Reserve` 帳（皆以 M1 `ledger_apply` 驗證）＋hint `job_dispatched` | 同 (job, attempt) 且綁定逐欄相等 → `AlreadyDispatched`（不報錯、不寫第二筆帳）；綁定不同 → Err | F-L5、F-L6、`ledger_chain_dispatch_supersede_close_pass_ledger_apply` |
| `supersede_ready_job(conn, job_ref, now)` | 驗 `state='ready' AND is_current=1`；`UPDATE jobs SET is_current=0`；reservation 仍 open（最後一筆為 Reserve）時依 M1 狀態鏈寫 `Bind(job_ref)` → `Settle(amount 0, settlement_key "{job}:{attempt}:superseded")` → `Release(餘額全數)`；hint `next_step_changed` | 已非 current → no-op | F-L7、`supersede_ready_job_ledger_sequence_passes_ledger_apply` |
| `launch_job(conn, job_ref, envelope, launched_unix)` | Ready→Launched、寫 runtime 五欄與 `launched_unix`、hint `job_launched`；交易內重驗 `is_current=1 ∧ claim 未結案 ∧ reservation open`：全部成立 → 寫 `Bind` 帳；任一不成立 → **仍照實寫 runtime 欄**（process 確實在跑）、**不寫 Bind**，並同交易 INSERT 一列 `job_cancel_requests`（claim 已結案 → `claim_rejected`，否則 `stale_attempt`；origin `core`，detail「launch 與取消競態」） | 已 Launched 且 envelope 相同 → no-op（Adopt 重放）；不同 → trigger 擋 | F-L3、F-L4、`launch_after_supersede_does_not_bind_released_reservation`、`wp9_gap_05_launch_racing_cancel_is_cancelled_and_cleaned` |
| `harvest_job_result(conn, &HarvestRecord, now)` | 驗 job `state='launched' AND terminal_collected=0`（**不論 claim 是否已結案**）；`harvest_acceptance`；INSERT job_results（含 `isolation`）；`Terminal{collected:true}`；（若有）candidate insert／accept、evidence insert＋完整 admission（m2-adv-01／02／03）；reservation 仍 open（最後一筆為 Bind／Usage）時 `Settle`（settlement_key `"{job}:{attempt}:terminal"`）＋`Release`，已收帳則不寫帳；（若有）Quota snapshot；hint `job_terminal_collected` | 已 collected → `AlreadyCollected`（不寫任何列）；`result_seq` 由 store 交易內發號，呼叫端值忽略 | F-K6、F-C8-A1、F-H3 |
| `record_process_tree_exit(conn, job_ref, instance, origin, reason)` | INSERT process_tree_exits（origin `daemon` 時 reason ∈ {`tree_exited`, `runtime_instance_changed`}；`manual_recovery` 時 reason 為主 agent 文字）＋hint `next_step_changed` | 已存在 → no-op | K6、F-C8-B2、F-K-confirm |
| `request_job_cancel(conn, &CancelIntent)` | INSERT job_cancel_requests；reason ≠ `timeout` 時 `UPDATE jobs SET is_current=0`；hint `job_cancel_requested` | 已存在 → no-op | F-CLI4 |
| `close_claim`（既有，追加行為） | Reject 結案時同交易對該 claim 每個 launched job 寫 `ClaimRejected` 取消要求（origin 取 decision 的 origin）、每個 current Ready 列依 `supersede_ready_job` 規則收帳；待處理的 answer_requests 寫 outcome `claim_closed`；hint `claim_closed` | — | F-CLI4、`ledger_chain_dispatch_supersede_close_pass_ledger_apply` |
| `record_launch_refusals(conn, job_ref, refusals)` | upsert launch_refusals；內容與既有列相同 → 不寫、不發 hint；不同 → 寫並發 hint `launch_refused` | — | F-L0、F-L8 |
| `isolate_snapshot(conn, snapshot_id, reason)` | INSERT isolated_snapshots＋hint `snapshot_changed` | 已存在 → no-op | F-C6-3 |
| `request_answer(conn, &AnswerRequest)`（CLI） | INSERT answer_requests（outcome NULL）＋hint `answer_requested` | 同 request_id 已存在 → 回既有列 | F-CLI3 |
| `apply_answer_request(conn, request_id, outcome, decision)`（Core） | outcome 寫一次；`applied` 時同交易經 `store::admit` 的同一路徑寫 decision（`decisions.origin` 取 request 的 origin）＋hint `decision_recorded` | 已處理 → no-op | F-CLI3、F-CLI3c |
| `admit`（既有，追加行為） | 同交易寫 hint `decision_recorded`（有 decision 時） | — | F-E3 |
| `persist_derived_view(conn, &DerivedViewRecord)` | upsert derived_views；`actions_digest` 與前一版不同才寫 hint `next_step_changed` | 回傳是否變更 | F-E8 |
| `insert_snapshot_if_changed(conn, kind, body, now)` | 同 kind（Quota 另以 (subscription, agent_model) 為鍵）最新一筆**未被隔離的** body digest 相同則不寫；寫入時 hint `snapshot_changed` | — | F-S7 |
| `submit_claim`／`cancel_claim` | 見 §10.7 | — | F-CLI1、F-CLI4 |
| `claim_facts_digest(conn, claim, instance)`（讀） | `Digest(load_claim_facts_with_runtime 結果，observed_seq 置 0)`；只讀 facts，不呼叫推導 | — | F-E10、`answer_question_not_stale_after_unrelated_claim_write` |
| `load_uncollected_launched_jobs(conn)`（讀） | `state='launched' AND terminal_collected=0`，**不以 claim 是否結案過濾**（daemon 取消消費、rediscover、Core harvest 與 worktree 清理共用） | — | `wp9_gap_05_launch_racing_cancel_is_cancelled_and_cleaned` |
| `events_after(conn, after, limit)` | 讀：`notification_seq > after ORDER BY notification_seq LIMIT ?`；after < 最舊列 − 1 → `CursorExpired` | — | F-E1 |
| `load_claim_facts_with_runtime(conn, claim, instance)` | 同 `load_claim_facts`，另填 `current_runtime_instance_id = instance`、`exited_process_trees`、`adopted_skill_list`（以 `plan.skill_list_digest` 經 `load_skill_list_by_digest` 回查）；跳過 isolated_snapshots 中的列（同 kind／鍵改用前一筆有效列，無則視同 unknown）；遇到尚未隔離的不可解析 snapshot → `Err(InvalidData)` 並帶出 snapshot_id，供 Core `isolate_snapshot` 後重試（§11.5） | instance 空字串 → Err（production 入口不得給空值） | K6、m3-todo-03、F-C6-3 |
| `load_launchable_jobs(conn)` | 讀：`state='ready' AND is_current=1` | — | daemon launch 迴圈 |

- `record_process_tree_exit` 的 manual_recovery 介入紀錄：M1 `DecisionKind` 沒有「確認 process 不在」的變體，本規格不新增變體；介入以 `process_tree_exits.origin='manual_recovery'`＋`reason` 記錄，M5 介入量測讀此表與 `decisions.origin`（Q-23）。
- `load_claim_facts`（既有）不變：仍回空字串 instance，`store_does_not_infer_current_runtime_instance_from_historical_jobs` 仍成立。
- `pending_results` 維持全量（domain reconcile 冪等）；「已收取」由 `jobs.terminal_collected` 表達。
- `persist_derived_view`、`insert_notification_tx`、`record_launch_refusals` 不前進 facts 序號（它們不是 facts）；`request_answer`／`apply_answer_request` 的 answer_requests 也不屬 facts（decision 寫入才前進）。
- ledger 全部寫入（dispatch、supersede、launch、harvest、close）都以 M1 `ledger_apply` 驗證；store 測試 `ledger_chain_dispatch_supersede_close_pass_ledger_apply` 對「dispatch → supersede」「dispatch → launch → harvest」「dispatch → close（cancel）」「dispatch → supersede → 競態 launch → harvest」四條鏈逐筆以 `ledger_apply` 重放皆 Ok。
- 雙寫者：Core 與 daemon（與短命 CLI）都只經 `BEGIN IMMEDIATE` 寫；`busy_timeout=5000`；monitor 只開唯讀連線（`PRAGMA query_only=1`）。壓力測試 `s5_dual_writer_stress_no_busy_error`（daemon 入口與 Core 入口各 1000 筆交易交錯，無 `SQLITE_BUSY` 外漏、無遺失）。

### 5.5 load-or-create 與 C8 的 SQL 證明
- C8-A：Core 被殺時，任何交易不是全提交就是全回滾；Core 重啟後 `launched AND terminal_collected=0` 的 job 照常被收取（reattach＝續收），runtime 五欄與 generation 由 trigger 擋改寫。
- C8-B：daemon 被殺重啟 → `record_runtime_instance` 同 (source, epoch) 回同 id → `liveness` 對仍在跑的 job 回 `Unknown`（同 instance）→ `rediscover_decision` 依 inspect 決定 Reattach，不產生 ConfirmedAbsent。
- C8-C（M4 規則保留；定稿加閘門，§0.5-19）：epoch 不同 → daemon 先 probe 前一 instance 的全部 launched 未收取 job：全部 Exited／ForeignProcess（tree 0）→ 逐一寫 `process_tree_exits(reason='runtime_instance_changed')` → 才寫新 id → `liveness` 回 `Impossible(DifferentRuntimeInstance)` → ConfirmedAbsent；任一 Alive／Unreadable → 不寫新 id（Core 繼續以舊 id 推導、舊 job 照常 Reattach／KeepForDoctor）、daemon 不 launch、doctor `JobUndetermined`（detail「runtime epoch 改變但舊 job 未確認結束」）。

### 5.6 fixture 專用入口 cfg gate（m3-todo-01、m2-adv-03）
- `thala-store/Cargo.toml`：`[features] fixtures = []`。
- `insert_snapshot_without_sequence_advance`、`advance_sequence_to`、`insert_evidence_pending`、`accept_evidence_g1_at_seq`（`write.rs:371/380/1172/1266`，M2 合併後重新 grep）改 `#[cfg(feature = "fixtures")]`，移除 `#[doc(hidden)]`。
- `crates/thala-testkit/Cargo.toml`：`thala-store = { path = …, features = ["fixtures"] }`。cargo feature unification 會讓 workspace 測試時 store 帶 fixtures；故另加 lint `fixture_only_entrypoints_not_called_outside_fixture_writer`：除 `crates/thala-testkit/src/fixture_writer.rs`、`crates/thala-store/src/write.rs` 定義處與各 crate `tests/` 外，原始碼不得出現四個函式名（`crates/thala-daemon/src/**` 必掃）。
- `cargo tree -p thala-daemon -e normal,features` 輸出不得含 `thala-store feature "fixtures"`（CI 步驟；只看 normal 依賴）。

---

## 6. daemon／job contract

本章每節先列 fixture（輸入／期望／反例／平台／重啟者），再列滿足它所需的契約。fixture 編號在 §12.2 有完整索引。

### 6.1 daemon 職責與雙平台 shell（L937、L915、L1150）
- daemon 只做：啟動並監督 Core；以指定 UID 啟動 job；process／session identity；inspect；cancel；logs（落檔，不經 pipe）；terminal harvest 的前置（rediscover 決定可收取，實際收取由 Core 交易完成）；job rediscovery；worktree 建立／清理（L2114）；skill materialization（掃描由 Core 在推導前執行，§9.1、§0.5-24）；免費 discover；唯讀 monitor。不保存 workflow、授權、選模、evidence validity、merge queue（L937）；不推導下一步；不決定派哪個 job。
- job 在 shell 內執行（L915）：Linux `bash --noprofile --norc -c <script> thala-job-<nonce>`（`$0` 帶 nonce，使 shell 本身也可被 nonce 掃描找到）；Windows `<pwsh> -NoLogo -NoProfile -NonInteractive -Command <script>`，pwsh 於 daemon 啟動時解析並驗版本 ≥ 7.4（§6.2.2；Q-26），寫入 `LaunchRecord.shell_program`。
- wrapper：`thala-daemon job-wrapper --launch <runtime_dir>/launch.json --thala-nonce=<nonce>`，以 **daemon 身分**執行（root 模式下為 root），是 shell 的 parent、session／Job Object 的 leader，Linux 另以 `prctl(PR_SET_CHILD_SUBREAPER)` 成為子孫的 subreaper（脫離的孫行程改掛到 wrapper 下、由 wrapper 回收）；負責寫 `runtime.json`、以 job UID 降權啟動 shell、把 stdout／stderr 的檔案 handle 直接交給 shell（不經 pipe，L956）、等待 tree 只剩自己、讀取 harness 輸出（`O_NOFOLLOW`＋擁有者驗證，§6.9.4）並呼叫 adapter `collect()`、fork 降權為 Core UID 的子程序量測 build 位置／E7、重算 skills_after、算 MAC、原子寫 `terminal.json`（§6.2.1）。wrapper 保留的 root 只用於降權、kill 與寫 runtime 目錄（最小權限，§0.5-27）。

| fixture | 輸入 | 期望 | 反例（不得出現） | 平台 | 重啟者 |
|---|---|---|---|---|---|
| F-SH1 `s12_6_job_runs_in_platform_shell` | 同一 fake harness job 在兩平台 launch | Linux 子行程 argv[0] 為 bash 且 `$0` 含 nonce；Windows 為 `LaunchRecord.shell_program`（pwsh）；`jobs.shell` 欄與平台一致 | Linux 用 sh；Windows 用 cmd 或 powershell.exe 5.1 | 兩平台 | — |
| F-SH2 `s11_2_daemon_holds_no_workflow_state` | grep `crates/thala-daemon/src/{launch,rediscover,cancel,worktree}.rs` | 不 import `derive_next_step`、不寫 decisions／plans／evidence 表 | daemon 模組呼叫推導或寫 authority 表 | 共同（lint） | — |

#### 6.1.1 daemon 啟動序列（每一步都可被 kill；重啟後同序列冪等完成）
0. 單例：以 `create_new` 取得 `<state_dir>/daemon.lock`（pid＋start time＋nonce）；持有者存活 → 拒絕啟動（非零退出碼、stderr 理由）；已死 → 取代（`s11_2_second_daemon_refuses_to_start`）。
1. 讀 `DaemonConfig`（`--config` 或 `THALA_CONFIG`；缺 → 拒絕啟動，不猜預設路徑——只有 `skills_root`／`credential_source_home` 在設定檔省略時由 bin main 以 `$HOME` 展開，§9.1）。harness 命令表通過 §8.2 的靜態檢查才載入。
2. 信任模式判定（§6.9）：Linux 且 `geteuid()==0` 且 `persona_uids`／`core_uid` 齊全且 §6.9.4 的 `.git` 權限檢查通過 → `UidSeparated`；否則若 `same_uid_opt_in` → `SameUidOptIn`；否則觀察模式（不 launch）。root 模式下驗 state db owner（B-2）。
3. `open_path(state_db)` 並 migrate（root 模式先 `ensure_db_sidecar_ownership`）。
4. runtime instance：`RuntimeEpochPort::epoch()` → 與最新列比對；相同 → 沿用；不同 → 先完成 §6.8 閘門（probe 前一 instance 的 launched 未收取 job、寫 `runtime_instance_changed` 退出列）才 `record_runtime_instance`；閘門未通過 → 沿用舊 id、本次啟動不 launch（觀察模式＋doctor），每輪重試閘門。
5. job rediscovery：掃 `runtime_root/job-*` ∪ `load_uncollected_launched_jobs` ∪ Ready 列（§6.7）。
6. worktree 對帳：§10.3。
7. 免費 discover（§8.1）。skill 掃描不在 daemon（由 Core 執行，§9.1）。
8. 開 monitor endpoint（§11.3）。
9. Core lifecycle：讀 `core.lock`／`core-runtime.json`，Core 存活 → 沿用（不 spawn 第二個）；否則 spawn（§6.7.1）。
10. 原子寫 `<state_dir>/daemon-ready.json`（runtime instance id、daemon pid、start time、monitor endpoint、信任模式）＝就緒訊號。

#### 6.1.2 優雅關閉、就緒與 log（B-SD；供 M4 thala-init 接手）
- SIGTERM／SIGINT（Linux）、Ctrl+C／Ctrl+Break（Windows，`SetConsoleCtrlHandler`，unsafe 只在 `platform/windows.rs`）：(1) 停止 launch 迴圈與 worktree 建立；(2) monitor 停止接新連線、既有連線送完當前回覆後關閉；(3) 對 Core 送 SIGTERM（Windows：寫 `<state_dir>/core-stop` 旗標檔，Core 每 tick 檢查）——Core 完成當前交易後退出；(4) **不殺任何 job**（job 與 wrapper 不在 daemon 的 session，持續執行；重啟後重接）；(5) 刪 `daemon-ready.json`；(6) exit 0。第二次訊號 → 立即退出（同樣不殺 job）。
- 健康：`daemon-ready.json` 存在且 monitor `Status` 有回應；M4 thala-init 以此判 unhealthy（M3 只定契約）。
- log：daemon／Core 一律寫 stderr，每行 `<unix> <level> <訊息>`；`--log-file <path>` 另寫檔（M3 不輪替）；訊息只用統一名稱，路徑以相對 state dir／worktree root 表示（`s11_daemon_log_messages_use_unified_names`）。

| fixture | 輸入 | 期望 | 反例 | 平台 | 重啟者 |
|---|---|---|---|---|---|
| F-SD1 `s11_2_daemon_sigterm_leaves_jobs_running` | 長 job 執行中對 daemon 送 SIGTERM（Windows：Ctrl+Break） | daemon exit 0；Core 結束；job 繼續並在 daemon 重啟後被收取一次；`daemon-ready.json` 已刪 | job 被殺；半寫交易 | 兩平台 | test harness |
| F-SD2 `s11_2_daemon_ready_file_after_startup` | 正常啟動 | 啟動序列全部完成後才出現 `daemon-ready.json`，內容與 runtime_instances 最新列一致 | 序列未完成就宣告就緒 | 兩平台 | — |
| F-SD3 `s11_2_second_daemon_refuses_to_start` | daemon 執行中再以同一設定啟動第二個 daemon；另一案：`daemon.lock` 持有者已死 | 第二個非零退出、不寫任何 SQLite 列、不 spawn；持有者已死時取代並正常啟動 | 兩個 daemon 同時 launch 同一 job | 兩平台 | — |

### 6.2 durable runtime envelope 五檔（L941–948、L1762–1771、L1078）

目錄：`<runtime_root>/job-<job_id>@<attempt>/`（§0.5-8；Q-32），owner＝daemon UID、group＝Core 的 group、mode 0750；檔案 0640。內含：
- `launch.json`（`LaunchRecord`，daemon 在 spawn 前寫；含 `attempt_key`，job UID 不可讀）
- `runtime.json`（`RuntimeRecord`，wrapper 第一個動作寫）
- `stdout.log`、`stderr.log`（wrapper 以特權開檔後把 handle 交給 shell；append 模式；job 只能透過繼承的 fd 寫，不能替換檔案）
- `terminal.json`（`TerminalRecord`，wrapper 最後一個動作寫）
- 另：`cancel.json`（daemon 送 signal 前寫，§6.10）、`prompt.md`（adapter 產生的輸入）、`payload.json` 不在此（harness 寫在 job HOME，wrapper 讀取後 collect）。
- job HOME 另在 `<job_home_root>/<job_id>@<attempt>/`（owner＝job UID，0700；§9.4）——job 需要可寫的 HOME，因此與 runtime 目錄分開。

#### 6.2.1 wrapper 序列
1. 讀 `launch.json`、驗版本與 nonce（不符 → 寫 `terminal.json{failure_markers:{ConfigInvalid}}` 後結束）。
2. Windows：**第一個動作**以名稱 `OpenJobObjectW` 開啟 daemon 建立的 Job Object，`AssignProcessToJobObject(job, GetCurrentProcess())`（Windows 8 起支援巢狀 job）並自持 handle；失敗 → 寫 `terminal.json{ConfigInvalid}` 後結束、不 spawn shell（§6.6.2）。Linux：自身已於 `pre_exec` 成為 session／group leader，並呼叫 `prctl(PR_SET_CHILD_SUBREAPER, 1)`。
3. 讀自身 start time；寫 `runtime.json.tmp`〔`CrashPoint::WrapperRuntimeTmpWritten`〕→ rename 為 `runtime.json`。〔`CrashPoint::WrapperAfterRuntimeJson`〕
4. 以 `OpenOptions::create(true).append(true)` 開 `stdout.log`／`stderr.log`。
5. spawn shell：cwd＝worktree（無則 job HOME）；env＝`launch.env`（`HOME`／`USERPROFILE` 指 job HOME、`PATH` 依 §7.4.2 組成、凡 `expected_build` 為 Some 的 job 強制 `CARGO_TARGET_DIR=<worktree>/target`、`PYTHONDONTWRITEBYTECODE=1`、`THALA_JOB`；不繼承 daemon 其餘環境、不含 `attempt_key`）；root 模式以 `CommandExt::uid/gid` 降為 job UID（子 shell 與 wrapper 同 session／同 Job Object）。
6. 等待 shell 結束；之後等待 tree（Linux：sid＝wrapper pid 的 session 成員＋經 subreaper 改掛到 wrapper 下的子孫；Windows：Job Object 成員）其餘成員退出至 `straggler_grace_secs`，逾時 TERM→KILL（除自己外）並計數 `stragglers_killed`（§6.2.3）；期間持續 `waitpid(-1, WNOHANG)` 回收 zombie。若 `cancel.json` 存在且原因為 `Timeout` → `timed_out = true`。
7. 讀 harness 輸出：`stdout.log`／`stderr.log`（runtime 目錄、root 擁有）照常讀；`<job_home>/payload.json` 以 `openat(job_home_fd, "payload.json", O_RDONLY|O_NOFOLLOW)`＋`fstat` 驗「一般檔、owner＝job UID、大小 ≤ 4 MiB」後讀取（不符 → 視同無 payload、加 `OutputUnparseable` 標記）；再交 `AgentPort::collect`（gate job：不 collect，`observed_agent_model=None`、payload None）。Windows 以 `FILE_FLAG_OPEN_REPARSE_POINT` 開檔並拒絕 reparse point。
8. 量測（tree 已空後；fork 子程序並降權為 Core UID（UID 分離模式；同 UID 模式為同 UID），以 §6.9.4 的防護參數執行 git，結果經 pipe 交回 wrapper）：凡 `expected_build` 為 Some 的 job 的 `BuildLocationFacts`（§7.4.2）；builder job 的 `WorkspaceCheckFacts`（§10.4）。所有 job 的 `skills_after`（§9.4；以 `O_NOFOLLOW` 全量列舉 materialized 目錄，遇 symlink 或擁有者不符即記為不等）。
9. 算 `mac = terminal_mac(attempt_key, terminal)`；原子寫 `terminal.json`。〔`CrashPoint::WrapperTerminalTmpWritten` 在 tmp 已寫、rename 前〕
10. 結束（wrapper 自己的 exit code 不承載語意，L1756：退出碼由 terminal.json 記錄；daemon 以 `try_wait()` 回收 wrapper 只為清 zombie，不讀其 exit code）。

#### 6.2.2 退出碼保真（B-X）
- bash：script ＝ `set -euo pipefail\n` ＋ 原命令（gate 的 `how_to_execute` 或 adapter 命令）。
- pwsh（≥ 7.4；`$PSNativeCommandUseErrorActionPreference` 在 7.3 為實驗功能 `PSNativeCommandErrorActionPreference`，未啟用時設定無效，7.4 才轉正）：script ＝ `$ErrorActionPreference='Stop'; $PSNativeCommandUseErrorActionPreference=$true; ` ＋ 原命令 ＋ `; exit $LASTEXITCODE`。
- pwsh 不存在或版本 < 7.4：daemon 啟動時記 doctor（`AgentUnavailable` 之外另列「shell 不支援」detail），所有 Windows launch 回 `LaunchError::ShellUnsupported` → 不 launch（`ExecutorConfig` 類 diagnostic，job 保持 Ready；不合成假結果）。

驗收分層（審查回應第 22 條）：WP6 只斷言 wrapper 層的 terminal.json `exit_code` 與 doctor 前置檢查函式；「verdict Fail」「doctor 列出」的端到端斷言在 WP10／WP7。

| fixture | 輸入 | 期望 | 反例 | 平台 |
|---|---|---|---|---|
| F-X1 `s12_6_gate_exit_fidelity_bash_sequence_and_pipeline` | gate 命令三種：`false; echo done`、`false \| cat`、`exit 3` | terminal `exit_code` 分別為非 0、非 0、3（WP6）；收取後 `Completed`、verdict Fail（WP10） | `echo done` 的 0 使 gate Pass | Linux |
| F-X2 `s12_6_windows_gate_exit_fidelity_pwsh_native` | gate 命令兩種：原生命令回 1 後接 `Write-Output done`；原生命令回 1 後接**另一個成功的原生命令** | 兩者 exit 皆非 0；verdict Fail | 0（後者即 7.3 未啟用實驗功能時的假綠） | Windows |
| F-X3 `s12_6_windows_powershell_5_refused_for_gate` | `powershell_bin` 指向 5.1；另一案指向回報 7.3 的 pwsh | 皆不 launch；doctor 列 shell 不支援 | 以 5.1／7.3 執行並回 0 | Windows |

#### 6.2.3 tree 已空才收取（B-F）
- wrapper 只在 tree 只剩自己時量測與寫 terminal：Linux 以 **session** 判定（`/proc/*/stat` 第 6 欄 sid＝wrapper pid 的非 zombie 成員只剩自己，且 wrapper 無未回收的子行程——subreaper 使脫離原父行程的子孫改掛到 wrapper 下）；以 pgrp（第 5 欄）判定會被 `setpgid(0,0)` 逃出（GNU `timeout`、`set -m`、`process_group(0)` 皆常見），不採用。Windows：Job Object `ActiveProcesses == 1`（只剩 wrapper）。
- 已知限制（Linux）：job 內 process 以 `setsid` 另開 session **且**其父行程仍存活時，M3 無法以 sid 追蹤（父行程死亡後經 subreaper 改掛到 wrapper，仍可回收與 kill）；無 cgroup。Windows Job Object 不允許 breakaway（F-PT3）。M4 容器以 PID namespace／cgroup 補（§14.4）。

| fixture | 輸入 | 期望 | 反例 | 平台 | 重啟者 |
|---|---|---|---|---|---|
| F-H0 `s11_3_envelope_five_files_written_durably` | fake harness 正常完成 | 五檔存在且可解析；`runtime.json` 八欄齊全（L948）；目錄與檔案權限如上 | 任何檔缺；runtime.json 缺 nonce 或 start time | 兩平台 | — |
| F-H1 `s11_5_terminal_json_half_write_is_never_read` | `CrashPoint::WrapperTerminalTmpWritten` abort | 目錄中只有 `terminal.json.tmp`；rediscover 視為「無 terminal」→ Exited → `ExitedWithoutTerminal` → 合成 `ProcessCrash` | 讀到半檔 panic；把 tmp 當 terminal 收取 | 兩平台 | daemon |
| F-H2 `s11_5_corrupt_terminal_json_is_output_invalid` | 手寫壞 JSON／未知 `format_version` 的 `terminal.json` | `job_result_from_terminal` → `Failed(OutputInvalid)`；Core 不 panic；monitor 查詢正常 | harvest 迴圈 crash；整個 Core 退出 | 共同 | — |
| F-H3 `s11_5_harvest_twice_writes_once` | 同一 terminal 被兩個 Core 實例（先後）收取 | 第二次回 `AlreadyCollected`；`job_results` 一列；ledger 一筆 settle | 兩筆結果或兩筆 settle（L1162 冪等） | 共同 | Core |
| F-H4 `s11_5_runtime_json_half_write` | `CrashPoint::WrapperRuntimeTmpWritten`（tmp 已寫、rename 前）abort | 無 `runtime.json`；nonce 掃描 → 無 process → `AbandonUnlaunched`；目錄搬隔離目錄；job 仍 Ready、下一輪以新 nonce 重新 launch（runtime 目錄以 create_new 新建，§6.3） | 把半檔當 envelope；兩個活 process | 兩平台 | daemon |
| F-H5 `s11_5_logs_survive_launcher_death` | job 執行中 kill daemon；job 繼續輸出 | `stdout.log` 含 kill 前後全部輸出；daemon 重啟後不重開 log | SIGPIPE；log 截斷 | 兩平台 | daemon |
| F-T3 `c8_harvest_never_while_tree_alive` | fake harness 結束前 fork 一個 sleep 30 的背景子行程 | wrapper 等待寬限後 kill 子行程、`stragglers_killed=1` 再寫 terminal；在此之前 rediscover 恆為 `Reattach` | leader 退出即收取；背景行程殘留 | 兩平台 | — |
| F-PT5 `s11_2_linux_setpgid_child_keeps_tree_alive_and_is_killed` | fake harness 以 `timeout 30 sleep 30`（GNU timeout 預設 setpgid）啟動子孫後退出；另一案在 cancel 時仍存活 | 子孫結束或被殺之前不寫 terminal、不量測；cancel 後 session 內全部成員消失 | 以 pgrp 判空而提早收取；cancel 留下孤兒 | Linux | — |

原子寫入規則（wrapper 與 daemon 共用 `write_atomic(path, bytes)`）：寫 `<name>.tmp` → `fsync(file)` → `rename` → Linux 另 `fsync(dir)`；Windows `MoveFileExW(MOVEFILE_REPLACE_EXISTING | MOVEFILE_WRITE_THROUGH)`。reader 只讀確切檔名，忽略 `*.tmp`。

### 6.3 launch 序列與 launch 前重查（L964、L1066、L1138）

序列（每步之間都有 failpoint；F-L1～F-L5）：
1. daemon 只在信任模式允許派工時（§6.9）、且 §6.8 閘門已通過時，自 `load_launchable_jobs` 取 Ready＋current 的 job；**排除**本輪 rediscover 結果為 `KeepForDoctor`、或 `AbandonUnlaunched` 尚未完成搬移的 job，以及 runtime 目錄已存在者（交給 rediscover 處置）。
2. 以 `load_claim_facts_with_runtime` 讀 facts，重讀該 harness 的免費 quota 訊號（§17.2 L1543「每次 launch 前重讀」；`discover` 只跑 FreeQuota 命令並經 `insert_snapshot_if_changed`），組 `launch_recheck_for(...)`（§4.4）；gate job 另驗 gate pin 仍在 `gates` 表。
3. `may_launch()` Err → 不 launch；`record_launch_refusals(job_ref, refusals)`（durable upsert；內容變化才發 hint `launch_refused`；Core 推導時讀入 derived view；Correctness 類失效由 §7.2.2 的 supersede 處理，ResourceRace 類下一輪重判，L1138）；不寫任何 job 狀態。
4. 以 `getrandom` 產 nonce（128 bit，hex）與 attempt_key（256 bit，hex）；以 **create_new／O_EXCL** 建 runtime 目錄（已存在 → 不 launch，交給 rediscover）與 job HOME；worktree 兩階段建立（§10.1）；materialize skills（§9.4）；寫 `launch.json`。〔`CrashPoint::LaunchAfterLaunchJson`〕
5. spawn wrapper（Linux：`pre_exec` 內 `setsid()`；wrapper 不降權）。Windows：daemon **先**建立具名 Job Object（名稱 `Local\thala-<runtime_instance_id>-<job_id>@<attempt>-<nonce>`，**不設** `JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE`、不允許 breakaway）並持有 handle，**再**以一般 `std::process::Command` spawn wrapper（不用 `CREATE_SUSPENDED`／`ResumeThread`：std 不公開主執行緒 handle，`ChildExt::main_thread_handle` 在 stable 仍為 unstable）；wrapper 的第一個動作是以名稱開啟並把自己 assign 進 Job Object（§6.2.1 第 2 步），因此 shell 與其子孫必在 job 內。daemon 在看到 `runtime.json`（或第 7 步逾時處置完成）後才關閉自己的 handle（避免 job 在 wrapper 開啟前因無 handle 而被銷毀）。〔`CrashPoint::LaunchAfterSpawn`〕
6. wrapper 寫 `runtime.json`。〔`CrashPoint::WrapperRuntimeTmpWritten`、`CrashPoint::WrapperAfterRuntimeJson`〕
7. daemon 等 `runtime.json`，並驗其 nonce 等於本次 `launch.json` 的 nonce（不符 → 視為舊 wrapper 殘留，不採用、進 doctor）；逾時 10 s → `LaunchError::RuntimeRecordTimeout` → 對該 nonce `kill_tree`（若找得到）→ 目錄搬隔離目錄 → job 保持 Ready。〔`CrashPoint::LaunchAfterRuntimeObservedBeforeSqlite`〕
8. `launch_job(job_ref, envelope, launched_unix)`（交易內重驗 current／claim 未結案／reservation open，決定寫 Bind 或寫取消要求，§5.4）。〔`CrashPoint::LaunchAfterSqliteLaunch`〕

| fixture | 切點／輸入 | 期望 | 反例 | 平台 | 重啟者 |
|---|---|---|---|---|---|
| F-L0 `s11_7_launch_refused_when_any_recheck_fails` | 五個反例各一：job 非 current、授權收緊、agent 不合格、reservation 已 settle、skill 快取缺 | 無目錄、無 process、job 仍 Ready、`launch_refusals` 列恰為該項、hint `launch_refused`；同一理由連續兩輪只寫一次 | 任一失效仍 launch；每輪一筆 hint | 共同 | — |
| F-L10 `s11_7_keep_for_doctor_ready_job_not_relaunched` | Ready job 只有 launch.json、nonce 掃描找到 process（表 6-2 #13）；另一案 runtime 目錄已存在但判定不了 | 同一輪與之後各輪都不 launch、不覆寫 launch.json；doctor 列出 | 同 attempt 第二個 wrapper；launch.json 被覆寫 | 共同 | — |
| F-L1 `s11_7_crash_after_launch_json_relaunches_once` | `LaunchAfterLaunchJson` abort | 重啟後 nonce 掃描無 process → `AbandonUnlaunched` → 下一輪 launch 一次 | 永遠卡 Ready；同 job 兩個 process | 兩平台 | daemon |
| F-L2 `s11_7_crash_after_spawn_adopts_running_wrapper` | `LaunchAfterSpawn` abort（wrapper 已在跑、會自己寫 runtime.json） | 重啟後見 runtime.json＋Alive → `Adopt(envelope)` → `launch_job` 補寫；**不**重新 spawn；job 正常完成被收取一次 | 重新 spawn 第二個 wrapper | 兩平台 | daemon |
| F-L3 `s11_7_crash_after_runtime_json_before_sqlite` | `LaunchAfterRuntimeObservedBeforeSqlite`（daemon 已見 runtime.json、`launch_job` 前）abort | 同 F-L2：Adopt | job 被重派 | 兩平台 | daemon |
| F-L4 `s11_7_adopt_after_job_already_finished` | 同 F-L3，但 job 在 daemon 停機期間已結束、terminal.json 存在 | `Adopt` 後 Core 收取；`jobs` 依序 ready→launched→terminal（trigger 允許） | 直接 ready→terminal（trigger 擋）；結果遺失 | 共同 | daemon |
| F-L5 `s7_2_duplicate_dispatch_is_idempotent` | `CrashPoint::CoreDispatchAfterCommit`（dispatch 交易已提交、tick 未結束）abort；重啟後同一 ReadyJob 再推一次 | `reconcile_pending_ready` 得 keep_pending、不派新列；ledger 一筆 Reserve | 兩筆 jobs 列或兩筆 reserve | 共同 | Core |

### 6.4 V4 綁定由 wrapper 帶回（L952、L613）
- LLM（harness）只回語意 payload；`JobResultBinding` 的 job、attempt、stage_contract_digest、input_manifest_digest、runtime_instance_id 一律由 `LaunchRecord`／`RuntimeRecord` 機械填入（`job_result_from_terminal`），**不**從 payload 讀（#922 假 contract failure；`s11_4_llm_payload_without_hashes_is_applied`）。
- `resolved_agent_model` 取 `TerminalRecord.observed_agent_model`；None 的處置見 §7.5（C5）。
- `actual_build` 取 `actual_build_from_location(terminal.build_location)`（§7.4.2）。

### 6.5 stdout／stderr 與 terminal 不依賴 parent（L956、L334–336）
- wrapper 以 `Stdio::from(File)` 交檔案 handle 給 shell；daemon 不持有任何 job 的 pipe。
- daemon 死亡不影響 wrapper（wrapper 已 setsid，不在 daemon 的 session／group；Windows Job Object 不隨 daemon handle 關閉而殺）。Core 死亡不影響任何 job（Core 從不是 job 的祖先：job 由 daemon spawn，Core 是 daemon 的另一個子行程）。
- `F-H5`、`F-C8-A1`、`F-C8-B1` 驗證。

### 6.6 process tree（L1032、L2102、L2128）

#### 6.6.1 Linux
wrapper 在 `pre_exec` 呼叫 `setsid()`，成為新 session 與 process group 的 leader；`process_group_id = pgid = sid = wrapper pid`；wrapper 另設 `PR_SET_CHILD_SUBREAPER`。tree 成員＝掃 `/proc/*/stat` 第 6 欄 sid＝wrapper pid 的非 zombie process（涵蓋以 `setpgid` 另開 group 的子孫）。kill：對 session 內每個 pgid（或逐 pid）`SIGTERM` → 寬限（`kill_grace_secs`）→ `SIGKILL`，先處理 wrapper 以外的成員（§4.9 `kill_tree`）；kill 前**必須** `inspect_outcome == Alive`（防 PID reuse）。tree 已空＝session 成員掃描為 0（wrapper 已退）或只剩 wrapper（wrapper 在世）；不再以 `kill(-pgid, 0)` 判斷（zombie 會使其回 0 而非 ESRCH）。

#### 6.6.2 Windows（G8）
Job Object 不設 KILL_ON_JOB_CLOSE、不允許 breakaway；daemon 先建立具名 Job Object 並持有 handle，再一般 spawn wrapper；wrapper 第一個動作以名稱 `OpenJobObjectW` 開啟並 `AssignProcessToJobObject(job, GetCurrentProcess())`，之後自持該 handle 直到結束（保證名稱在 job 存續期間可被重開）；daemon 在看到 `runtime.json` 後關閉自己的 handle（daemon 死亡因此不影響 job）。新 daemon 以 `RuntimeRecord.process_tree` 的名稱（runtime.json 遺失時由 SQLite 的 instance、job、attempt、nonce 確定性重建）`OpenJobObjectW` 重開 → `IsProcessInJob` 驗 nonce 等價 → kill 依 §4.9（`JobObjectBasicProcessIdList` 列舉後先終止 wrapper 以外成員，最後 `TerminateJobObject`）。tree 已退出＝`OpenJobObjectW` 失敗（ERROR_FILE_NOT_FOUND）且 wrapper PID 不存在，或 `QueryInformationJobObject(JobObjectBasicAccountingInformation).ActiveProcesses == 0`。

#### 6.6.3 Windows 備援與 spike 決策規則（B-W）
WP3 spike 以三條測試在 windows-latest 實測：
- `spike_windows_job_object_reopen_by_name_after_creator_exit`：建立者與 wrapper 都退出、Job Object 內仍有 process 時，能否以名稱重開。
- `spike_windows_named_pipe_round_trip`：`CreateNamedPipeW`／`ConnectNamedPipe` 一來一回、拒遠端 client。
- `spike_pwsh_version_and_native_exit_code`：runner 的 pwsh 版本 ≥ 7.4，且 §6.2.2 前置使「原生命令失敗後接成功原生命令」仍傳遞為非 0。
- `spike_windows_wrapper_self_assign_before_spawn`：daemon 建立具名 Job Object 後一般 spawn 的子行程，能以名稱開啟並把自己 assign 進去，之後 spawn 的孫行程在同一 job 內。
- `spike_windows_boot_id_stable_within_boot`：登錄檔 `BootId` 可讀、同一次開機內多次讀取相同。

決策：(a) 第一條（與 self-assign）通過 → 採 §6.6.2 主方案；(b) 第一條不通過 → **第一備援**（預先授權）：wrapper 以可繼承旗標持有 Job Object handle，spawn shell 時讓 shell 繼承（job 內 process 持有 handle，名稱隨 job 存續），並在 `s11_2_windows_job_object_survives_daemon_exit_and_reopens_by_name` 加「wrapper 先被殺」變體；(c) 仍不通過 → **不預先授權任何非 Job Object 方案**：S2（L2102）、E5（L2128）與 L1032 皆寫 Job Object，以 PID＋creation time＋Toolhelp 走訪的方案無法滿足 F-PT3（parent 先退出的孫行程會脫離走訪），故 WP6 停下、在 §14.6 記一列計畫衝突交 owner 裁決，不得以該方案宣稱 E5 通過（§0.5-26）。

| fixture | 輸入 | 期望 | 反例 | 平台 | 重啟者 |
|---|---|---|---|---|---|
| F-PT1 `s11_2_linux_process_group_kill_reaches_grandchildren` | fake harness 再 fork 兩層 sleep | `kill_tree` 後 session 內全部 process 消失（WP6 斷言）；端到端 `process_tree_exits` 寫入在 WP7 驗（§12.2 標兩半） | 孫行程殘留；kill 到 session 外 | Linux | — |
| F-PT2 `s11_2_windows_job_object_survives_daemon_exit_and_reopens_by_name` | job 執行中 TerminateProcess(daemon)；新 daemon 啟動 | job 繼續；新 daemon 以名稱重開 Job Object；cancel → job 內全部 process 結束 | daemon 死時 job 一起死；無法重開 | Windows | test harness |
| F-PT3 `s11_2_windows_job_object_contains_grandchildren` | fake harness 以 `Start-Process` 產生子孫 | 子孫在同一 Job Object；TerminateJobObject 全清 | 子孫逃逸（breakaway） | Windows | — |
| F-PT4 `s11_2_linux_daemon_kill_does_not_hup_job` | daemon 在有 controlling terminal 的 pty 下啟動，kill daemon 並關閉 pty | job 不收 SIGHUP、繼續執行 | job 隨終端關閉而死 | Linux | test harness |

### 6.7 inspect、rediscover 與 PID reuse（C8 L284–296、L334–336、§17C.7）

daemon 啟動時與每輪 tick 對 `runtime_root` 下每個目錄 ∪ `load_uncollected_launched_jobs`（不論 claim 是否結案）∪ current Ready 列組 `RediscoverFacts`，呼叫 `rediscover_decision`，再執行結果。Launched job 的 runtime.json 遺失時以 `sqlite_envelope`（jobs 表的 runtime 五欄；Windows Job Object 名稱由欄位確定性重建）probe。

**表 6-1 inspect 規則（`ProcessTreePort::probe` → `inspect_outcome`）**

| 觀測 | Linux | Windows | 結果 |
|---|---|---|---|
| 讀取被拒 | EACCES（hidepid、跨 UID） | ERROR_ACCESS_DENIED | `Unreadable` |
| leader 為 zombie | `/proc/<pid>/stat` 狀態 Z | （無對應） | 視為 leader 不存在，依下兩列 |
| leader PID 不存在、tree 成員 0 | `/proc/<pid>` 不存在（或 zombie）且無 sid＝記錄值的非 zombie 成員 | `OpenProcess` 失敗且 Job Object 不存在或 ActiveProcesses＝0 | `Exited` |
| leader PID 不存在、tree 仍有成員 | 有 sid＝記錄值的非 zombie process | ActiveProcesses > 0 | `Alive`（leader 已退但子孫仍在） |
| leader PID 存在、start time 不等 | `/proc/<pid>/stat` 第 22 欄 ≠ 記錄 | `GetProcessTimes` 建立時間 ≠ 記錄 | `ForeignProcess`（tree 成員 0 時另得 Exited 語意，見表 6-2） |
| leader PID 存在、start time 相等、nonce 不符 | cmdline 不含 `--thala-nonce=<nonce>` | 不在名稱為記錄值的 Job Object 內 | `ForeignProcess` |
| 全部相符 | — | — | `Alive` |
| 必要欄讀不到（None） | — | — | `Unreadable` |

nonce 載體選 argv 而非環境變數：`/proc/<pid>/cmdline` 可跨 UID 讀，`environ` 不可（§22.3 L2801 的 M3 選型）。nonce 不是祕密（只防 PID reuse）；結果真偽由 MAC 與 runtime 目錄權限保證（§6.9）。

**表 6-2 `rediscover_decision` 真值表**（列序即判定優先序；`env`＝runtime.json，Launched 且 runtime.json 缺時改用 `sqlite_envelope`；`inst`＝env 的 instance 是否等於目前 instance；`死`＝inspect 為 `Exited` 或 `ForeignProcess`（tree 成員 0））

| # | sqlite_state | launch | env | terminal（可解析） | inst | inspect | nonce 掃描／確認 | 結果 |
|---|---|---|---|---|---|---|---|---|
| 1 | Terminal | 任意 | 任意 | 任意 | 任意 | 任意 | — | `NoAction`（已收取；只參與 worktree 條件 (1)） |
| 2 | 無對應 jobs 列 | 任意 | 任意 | 任意 | 任意 | `Alive`／`Unreadable` | — | `KeepForDoctor`（不是本 state 的 job：不 kill） |
| 3 | 無對應 jobs 列 | 任意 | 任意 | 任意 | 任意 | 死 | — | 目錄搬隔離目錄、doctor（以 `KeepForDoctor` 表示，不寫 SQLite） |
| 4 | Ready | 否 | None | — | — | — | — | `NoAction`（一般 pending，等 launch 迴圈） |
| 5 | Launched／Ready | 任意 | Some | 任意 | 任意 | `Alive` | — | inst 同：Launched → `Reattach`、Ready → `Adopt(envelope)`；**inst 不同：`KeepForDoctor`**（doctor `JobUndetermined`，detail「runtime epoch 改變但舊 job 仍在」；不 kill、不重派、阻擋 §6.8 閘門） |
| 6 | Launched／Ready | 任意 | Some | 任意 | 任意 | `Unreadable` | confirm-absent 已記（僅 Launched） | 視同死，依 #8～#10 處理（Core 合成 `ExecutorConfig`，§6.7.2） |
| 7 | Launched／Ready | 任意 | Some | 任意 | 任意 | `Unreadable` | 未確認 | `KeepForDoctor`（inst 不同時同樣阻擋 §6.8 閘門） |
| 8 | Ready | 任意 | Some | 任意 | 同 | 死 | — | `Adopt(envelope)`（不論 terminal；之後由 #9／#10 處理，結果 ProcessCrash 或照收 terminal → 下一 attempt 用乾淨 worktree，不以同 attempt 重跑） |
| 9 | Launched | 任意 | Some | 是 | 同 | 死 | — | `Harvestable` |
| 10 | Launched | 任意 | Some | 否（缺或壞） | 同 | 死 | — | `ExitedWithoutTerminal` |
| 11 | Launched | 任意 | Some | 任意 | 不同 | 死 | — | `ConfirmedAbsent`（舊 process 經 PID＋start time＋nonce 確認不在） |
| 12 | Ready | 任意 | Some | 任意 | 不同 | 死 | — | `AbandonUnlaunched`（從未記為 launched、舊 runtime 確認不在；不 bump generation） |
| 13 | Ready | 是 | None | — | — | — | 找到 | `KeepForDoctor`（wrapper 在跑但沒寫 runtime.json：不 kill、不重派、本輪不 launch；下一輪若 runtime.json 出現則轉 #5） |
| 14 | Ready | 是 | None | — | — | — | 未找到 | `AbandonUnlaunched` |
| 15 | Ready | 是 | None | — | — | — | 掃描失敗 | `KeepForDoctor` |
| 16 | Launched | 任意 | None（runtime.json 缺且無 sqlite_envelope） | — | — | — | — | 不可能（`launch_job` 必寫 runtime 五欄，trigger 保證）；判 `KeepForDoctor` 並 doctor（防禦性） |

`ConfirmedAbsent`（#11）：daemon 寫 `process_tree_exits(origin='daemon', reason='runtime_instance_changed')`；Core 收取（若 terminal 可解析且 MAC 通過則照收 terminal，否則以合成 `Failed(ProcessCrash)` 收取，binding 取 env）；下一 attempt generation+1（§7.2.1 由該 reason 機械導出）。

`ExitedWithoutTerminal`（#10）：daemon 寫 `process_tree_exits(origin='daemon', reason='tree_exited')`；Core 收取時以 `HarnessFailureFacts{killed_without_terminal: true}` 合成 `Failed(ProcessCrash)`（被取消的 job 因 non-current 而只留歷史，§6.10；確認依據為 manual_recovery 時改合成 `ExecutorConfig`，§6.7.2）。#9 亦寫 `reason='tree_exited'`。

全函式證明：`c8_rediscover_decision_exhaustive_table` 窮舉 sqlite_state（無列／Ready／Launched／Terminal）× launch（有／無）× env（runtime.json／sqlite／無）× terminal（缺／壞／可解析）× inst（同／不同）× inspect（四值＋None）× nonce 掃描（找到／未找到／失敗／不適用）× confirm-absent（有／無），每格恰得一個 `RediscoverOutcome`，且與上表逐格相等。

| fixture | 輸入 | 期望 | 反例 | 平台 | 重啟者 |
|---|---|---|---|---|---|
| F-P1 `c8_pid_reuse_start_time_mismatch_is_foreign_and_never_signalled` | runtime.json 指向測試另行啟動的無關 `sleep`（PID 相同、測試改寫 start time） | inspect＝`ForeignProcess`；cancel 不送 signal；無關 sleep 仍存活；結果 `ExitedWithoutTerminal` | kill 無關 process；`Reattach` | 兩平台 | daemon |
| F-P2 `c8_pid_reuse_nonce_mismatch_is_foreign` | PID 與 start time 相符（指向無關 process 並讀其真實 start time），但 argv 無 nonce／不在 Job Object | `ForeignProcess`；不 kill | 只比 PID＋start time 就判 Alive | 兩平台 | daemon |
| F-P3 `c8_unreadable_process_keeps_worktree_and_reports_doctor` | 注入 `ProcessTreePort::probe` 回 readable=false | `KeepForDoctor`；worktree 條件 (1) false；doctor `JobUndetermined` | 判 Exited 並刪 worktree | 共同（注入） | daemon |
| F-P4 `c8_rediscover_decision_property` | proptest 產生全部 `RediscoverFacts` | `ForeignProcess` 永不 `Reattach`；inst 不同且 inspect 死 → Launched `ConfirmedAbsent`／Ready `AbandonUnlaunched`；inspect ∈ {`Alive`, `Unreadable`} 永不 `ConfirmedAbsent`；`Alive` 永不 `Harvestable`／`ExitedWithoutTerminal`；`KeepForDoctor` 不伴隨 kill | inst 不同就 ConfirmedAbsent | 共同（domain） | — |
| F-P6 `c8_rediscover_decision_exhaustive_table` | 表 6-2 下方所列的完整笛卡兒積 | 每格恰一個結果且與表逐格相等（全函式） | 任何格 panic 或未定義 | 共同（domain） | — |
| F-P5 `c8_pure_inspect_outcome_table` | 表 6-1 每列一案＋property（必要欄 None 永不 Exited） | 與表一致 | — | 共同（domain） | — |

**C8-A／C8-B fixture**（計畫原文 L270–296；非容器版，Q-04）

| fixture | 步驟 | 期望（Pass） | 反例 | 平台 | 重啟者 |
|---|---|---|---|---|---|
| F-C8-A1 `c8_a_core_kill_reattaches_same_attempt_same_generation` | 長 fake job（sleep 20 s、每秒寫 stdout）執行中 → 外部 SIGKILL／TerminateProcess(thala-core) → daemon 以 backoff 重啟 Core | job 不中斷；Core 收取同一 `(job, attempt)`；`generation` 不變；`stdout.log` 完整；`job_results` 一列 Applied | generation+1；job 被殺；新 attempt；log 截斷 | 兩平台 | daemon（Core 監督者） |
| F-C8-A2 `c8_a_core_kill_mid_harvest_is_atomic` | `CrashPoint::CoreHarvestBeforeCommit` abort | 重啟後收取一次；無半寫結果列 | 結果列存在但 `terminal_collected=0`（或反之） | 兩平台 | daemon |
| F-C8-B1 `c8_b_daemon_sigkill_rediscovers_by_durable_identity` | 長 job 執行中 → SIGKILL／TerminateProcess(thala-daemon)（Core 一併由測試殺掉，模擬最壞）→ test harness 重新啟動 daemon | 同 epoch → 同 runtime instance；`rediscover` 得 `Reattach`；job 正常完成並被收取；instance id、PID、start time、generation 四者不變（L290） | 新 instance；`ConfirmedAbsent`；重派 | 兩平台 | test harness |
| F-C8-B2 `c8_b_new_daemon_can_inspect_cancel_collect_without_being_parent` | 同 F-C8-B1，重啟後主 agent `thala cancel` | 新 daemon（非 parent）inspect＝Alive → `kill_tree` → tree 清空 → `process_tree_exits` → Core 收取（non-current，只留歷史） | 因非 parent 無法 cancel | 兩平台 | test harness |
| F-C8-B3 `c8_b_job_exit_while_daemon_down_is_collected` | daemon 停機期間 job 結束 | wrapper 已寫 terminal.json；daemon 重啟後 `Harvestable`；Core 收取；退出碼正確（不靠 waitpid，L1756） | 退出碼遺失；判 ProcessCrash | 兩平台 | test harness |
| F-C8-C1 `c8_c_epoch_change_is_confirmed_absent_rule_only` | 注入 `RuntimeEpochPort` 回新 epoch，且注入 probe 對舊 job 回 Exited（模擬真重開機；M4 情境的規則保留） | 先寫 `process_tree_exits(reason='runtime_instance_changed')` 再寫新 instance；舊 launched job → `ConfirmedAbsent` 並被收取；新 attempt 的 `generation = 舊+1`；不得只靠 PID 判活 | 舊 PID 剛好存在就判 Alive；新 instance 先於退出列寫入 | 共同（注入） | test harness |
| F-C8-C2 `c8_c_instance_change_with_live_process_is_not_confirmed_absent` | 長 job 執行中改變 epoch（或注入值），舊 process 仍活（probe Alive）；另一案 probe Unreadable | 不寫新 instance；Core 繼續以舊 id、舊 job Reattach／KeepForDoctor；daemon 不 launch 新 job、doctor `JobUndetermined`；無 attempt+1、worktree 不刪；舊 job 結束（probe Exited）後下一輪才寫退出列與新 instance | 同 stage 兩個 process 並行；worktree 被刪 | 共同（注入）＋Linux 真跑 | test harness |
| F-C8-C3 `c8_c_confirmed_absent_job_is_harvested_and_next_attempt_generation_plus_one` | F-C8-C1 之後 Core 跑 tick | 舊 job 以 `runtime_instance_changed` 退出列為依據被收取（不卡 launched）；推導 Retry 得 attempt+1，dispatch 的 generation 由退出列 reason 機械導出為舊+1 | job 永遠 launched；generation 不變 | 共同 | test harness |

`thala-init`／tini 的 PID 1 條件（L290「daemon 為 PID 1 直接 child → FAIL」）在 M3 不適用，M4 容器內重驗（§14.2）。

#### 6.7.1 Core lifecycle（G20）
- daemon spawn `thala-core`（同目錄 binary；設定經參數傳入），寫 `<state_dir>/core-runtime.json`（與 `RuntimeEnvelope` 同形的 pid、start time、nonce）。Core 不在任何 job 的 process group 內，job 也不是 Core 的 child（L1760）。
- Core 單例：Core 啟動先以 `create_new` 取得 `<state_dir>/core.lock`（內含自身 identity）；lock 已存在 → 以 inspect 規則判斷持有者是否存活，存活 → 結束自己；已死 → 取代。
- Core 死亡（C8-A）：daemon 偵測（`Child::try_wait` 或 identity 消失）→ backoff（1、2、4…上限 60 s）重啟；連續 10 次在 30 s 內死亡 → 停止重啟並寫 doctor `CoreRestartsExhausted`（M4 thala-init 的 unhealthy 語意的最小版）。
- daemon 重啟：啟動序列第 9 步讀 `core-runtime.json`，Core 存活 → 沿用；否則 spawn。

| fixture | 輸入 | 期望 | 反例 | 平台 | 重啟者 |
|---|---|---|---|---|---|
| F-CL1 `c8_core_singleton_after_daemon_restart` | daemon 被殺、Core 仍在；daemon 重啟 | 不 spawn 第二個 Core；`core.lock` 持有者不變 | 兩個 Core 同時寫 | 兩平台 | test harness |
| F-CL2 `c8_a_core_restart_backoff_stops_after_ten_fast_deaths` | Core 啟動即 exit 1（壞 `THALA_GIT_BIN`） | 第 10 次後停止重啟；doctor `CoreRestartsExhausted`；daemon 仍回應 monitor | 熱迴圈重啟 | 共同 | daemon |

#### 6.7.2 判定不了的 job 的出口（B-K）
- `thala doctor --confirm-absent <job_id>@<attempt> --reason <text>`（主 agent）：CLI 讀 runtime.json（缺則用 jobs 表 envelope），以 `ProcessTreePort::probe` 當下判定；`inspect_outcome == Alive` → 拒絕（退出碼 3）。計畫 L1699 要求以 PID＋start time＋nonce 確認、L1032 要求「真正死亡才新 attempt」，主 agent 的一句確認不等於機械確認（§0.5-21），因此依 job 狀態分流：
  - **Launched＋`Unreadable`**：`record_process_tree_exit(origin='manual_recovery', reason)`。Core 收取時合成 `Failed(ExecutorConfig)`（讀不到 process 屬執行環境設定問題；recovery 為 Blocked，wp6-dev-01），推導得 `Blocked{JobRecoveryBlocked(ExecutorConfig)}`——**不產生新 attempt**；slot 與 reservation 隨收取釋放；claim 可 `thala cancel`／reject，或在環境修好後經 `ResolveBlocked` 繼續。worktree 條件 (1) 對 manual_recovery 退出列成立，但清理時**搬隔離目錄（rename，不刪）**並 `git worktree prune`，記 `Deleted` 事件與 doctor `WorktreeIsolated`（process 若仍在，rename 不影響其已開啟的 cwd）。
  - **Launched＋死（Exited／ForeignProcess tree 0）**：不需要 confirm-absent（rediscover 會機械判定）；CLI 回退出碼 3 並提示。
  - **Ready 且只有 launch.json**（表 6-2 #13／#15）：重做 nonce 掃描；未發現 process → 執行 `AbandonUnlaunched`（runtime 目錄搬隔離目錄，於其中寫 `manual-recovery.json`{reason、origin＝manual_recovery、unix} 作 durable 稽核）；不寫 `process_tree_exits`（該 attempt 之後會以新 nonce 重新 launch，若寫退出列會讓 worktree 條件 (1) 對新 process 誤成立）；掃描仍失敗 → 退出碼 3。
- `thala cancel` 對含判定不了 job 的 claim 照常結案；該 job 的 kill 因 inspect 非 Alive 而略過，留在 doctor 直到 confirm-absent，或 runtime epoch 改變**且** probe 確認舊 process 不在（表 6-2 #11）。

| fixture | 輸入 | 期望 | 反例 | 平台 | 重啟者 |
|---|---|---|---|---|---|
| F-K-confirm `c8_undetermined_job_exits_via_doctor_confirm_absent` | 注入 probe 恆 Unreadable 的 launched job；主 agent confirm-absent | `process_tree_exits.origin='manual_recovery'`；收取一次、結果 `Failed(ExecutorConfig)`；下一步 `Blocked{JobRecoveryBlocked(ExecutorConfig)}`、無 attempt+1；reservation 釋放 | 永久佔用 slot；合成 ProcessCrash → Retry | 共同（注入） | — |
| F-K-confirm2 `c8_confirm_absent_on_unreadable_does_not_delete_worktree` | 同上，Core 進入 worktree 清理 | worktree 目錄被搬到隔離目錄（未 `git worktree remove`）、doctor `WorktreeIsolated`；`git worktree list` 無 prunable 殘留 | worktree 被刪 | 共同（注入） | — |
| F-K-confirm3 `c8_confirm_absent_ready_launch_only_abandons` | Ready job 只有 launch.json、nonce 掃描先失敗後恢復；主 agent confirm-absent | 掃描未發現 process → 目錄搬隔離目錄且含 `manual-recovery.json`；無 `process_tree_exits` 列；下一輪以新 nonce launch | 寫退出列；永久佔用 pending Ready 與 reservation | 共同（注入） | — |
| F-K-refuse `c8_confirm_absent_refused_while_alive` | 對存活 job 執行 confirm-absent | 退出碼 3；不寫任何列 | 寫入退出紀錄而 process 仍在 | 兩平台 | — |

### 6.8 runtime instance（S3；§17C.8 L1805；§22.3 L2807；Q-18；B-RI）
- 來源優先序：(1) 環境變數 `THALA_RUNTIME_INSTANCE_ID`（supervisor 注入，只在 bin main 讀取，`source = Injected`、`epoch = 注入值`）；(2) 開機 epoch（Linux `/proc/sys/kernel/random/boot_id`；Windows 登錄檔 `HKLM\SYSTEM\CurrentControlSet\Control\Session Manager\Memory Management\PrefetchParameters` 的 `BootId`（開機計數 DWORD，以 `RegGetValueW` 讀取），`source = BootEpoch`；不用 now−uptime 推算的開機時間——NTP 校時或睡眠會讓四捨五入值在同一次開機內翻轉；讀不到且無注入 → daemon 拒絕啟動）。M4 容器以 container start token 經 (1) 注入（容器內 boot_id 與主機相同，不能當判準）。
- `record_runtime_instance` → `runtime_instance_for(prev, source, epoch, now)`：同 (source, epoch) 沿用（daemon／Core 單獨重啟不改）；不同 → 新 id（`ri-` ＋ hex16 digest，確定性）＋hint `runtime_instance_changed`。
- **閘門（§0.5-19；C8-C L308、L1799、L1032）**：epoch 與最新列不同時，daemon 先對「其他 instance 的全部 launched 且 `terminal_collected=0` 的 job」以各自 envelope probe：全部為死（Exited／ForeignProcess tree 0）→ 逐一 `record_process_tree_exit(reason='runtime_instance_changed')` → 才 `record_runtime_instance` 寫新 id；任一 `Alive`／`Unreadable` → 不寫新 id（Core 繼續以舊 id 推導，舊 job 依表 6-2 #5／#7 保留）、daemon 不 launch、doctor `JobUndetermined`（detail「runtime epoch 改變但舊 job 未確認結束」），每輪重試；出口為舊 job 自然結束、主 agent confirm-absent（§6.7.2）或還原注入值。不在閘門中 kill 任何 process（epoch 改變不是取消理由）。
- Core 每 tick 以 `load_runtime_instance` 取最新 id 注入 `load_claim_facts_with_runtime`；`ClaimFacts.current_runtime_instance_id` 不再為空字串。因閘門保證「新 id 寫入時舊 job 皆已有退出列」，M1 `liveness` 對 instance 不同回 `Impossible` 的規則不必翻案，Core 的收取條件（§7.1 第 8 步）也必然被退出列觸發。

| fixture | 輸入 | 期望 | 反例 | 平台 |
|---|---|---|---|---|
| F-RI1 `s17c_8_runtime_instance_reused_across_daemon_restart` | 同 epoch 重啟 daemon 三次 | runtime_instances 一列；id 不變 | 每次新 id | 共同 |
| F-RI2 `s17c_8_injected_runtime_instance_overrides_boot_epoch` | 設 `THALA_RUNTIME_INSTANCE_ID=x`；boot epoch 不變；改注入值為 y 後重啟——(a) 舊 launched job 仍 Alive；(b) 注入 probe 回 Exited（模擬真重開機） | 注入 x 時 source＝injected；(a) 不寫新 instance、舊 job `KeepForDoctor`、不重派、不 launch；(b) 先寫退出列再寫新 instance、舊 job ConfirmedAbsent | 以 boot_id 判同一 runtime；(a) 中舊 job 被判 ConfirmedAbsent 而重派 | 共同 |
| F-RI4 `s17c_8_windows_boot_epoch_stable_within_boot` | 同一次開機內以不同時間點、模擬時鐘調整後重算 epoch | 值不變 | 四捨五入邊界翻轉產生新 instance | Windows |
| F-RI3 `s17c_8_pure_runtime_instance_for_table` | 純函式表 | prev 同鍵沿用、異鍵新建、id 確定性 | — | 共同（domain） |

### 6.9 信任模型與多 UID（L960、L1791、L2104；Q-05、Q-36、Q-39）

#### 6.9.1 UID 分離模式（Linux root；`JobIsolation::UidSeparated`）
- 條件：Linux、`geteuid()==0`、`persona_uids` 與 `core_uid` 齊全、§6.9.4 的 `.git` 權限布局成立（啟動檢查：builder 群組只對 `objects/`、`refs/`、`worktrees/`、`logs/` 可寫；`config`、`hooks/`、`info/` owner＝Core UID 且對 builder 群組唯讀）。
- 身分：Core 以 `core_uid` 執行（daemon spawn Core 時 `CommandExt::uid/gid`），state dir 0700 由 Core UID 擁有（L960「production state 由 Core UID 擁有」）；wrapper 以 root 執行（daemon 身分），但 git 量測由其 fork 出、降權為 Core UID 的子程序執行（最小權限，§0.5-27）；job shell 以 persona UID 執行（planner 與 reviewer 同層，計畫未列 planner，Q-05）；candidate-test UID 屬 M4（L960、§17D）。
- 不可偽造性：runtime 目錄 root:core 0750、`launch.json`（含 `attempt_key`）0640 → job UID 不可讀不可寫；`stdout.log`／`stderr.log` 由 wrapper 開檔、job 只持 fd；`terminal.json` 由 root wrapper 寫並帶 MAC；Core 驗 MAC。job 無法 signal root wrapper（不同 UID）。job HOME 與 worktree chown 給 job UID；materialized skills 目錄 owner＝root、0555（job 不可改，§9.4）。不可偽造性另依賴 §6.9.4：job 不能在共用 `.git` 植入會被 thala 端 git 執行的 hook／filter／外部 diff。
- 已知限制：job UID 仍可在自己的 worktree 內改檔（這是 builder 的工作）；#1302 由 §7.4.2 的「launch 前乾淨＋執行後 tracked 不變＋隔離 git 量測」規則補。

#### 6.9.2 同 UID 模式（非 root 或 Windows；B-U）
- `same_uid_opt_in == false`（預設）：**觀察模式**——daemon 照常 discover、掃 skill、rediscover、提供 monitor；`launch_ready_jobs` 不執行；doctor `UidSeparationUnavailable`；derived view diagnostic「多 UID 未啟用，未派工」。
- `same_uid_opt_in == true`：照常派工，所有結果 `job_results.isolation = 'same_uid_opt_in'`、`RuntimeRecord.isolation` 同；status 顯示信任等級。此模式下 MAC 金鑰對 job 可讀，MAC 只防意外損壞、不防惡意偽造——規格明示，M4 容器的多 UID 才提供不可偽造性。
- 測試與 Windows CI 一律以 opt-in 執行；M3 dogfood（WSL2 非 root）亦需 opt-in。

#### 6.9.3 SQLite 檔案所有權（B-2）
- state db 只由 Core UID 建立（`thala-core --init` 或 Core 首次啟動）；root 模式下 daemon 啟動時若 db 不存在或 owner ≠ `core_uid` → 拒絕啟動（`StoreError::StateOwnershipMismatch`）。
- daemon 每次開連線後與每次 `wal_checkpoint` 後執行 `ensure_db_sidecar_ownership`：`-wal`／`-shm`／`-journal` 若存在且 owner ≠ db owner → `fchown` 為 db owner；失敗 → 停止寫入並 doctor。另依賴 SQLite unix VFS 在 euid 0 時把新建 journal／WAL／SHM chown 為 db owner 的既有行為（F-U3 實測）。
- 預先授權第二方案（Q-39）：若 F-U3 在 CI 不穩定，daemon 常態 `seteuid(core_uid)`（保留 saved uid 0），只在 spawn wrapper 時暫回 euid 0。

| fixture | 輸入 | 期望 | 反例 | 平台 | 重啟者 |
|---|---|---|---|---|---|
| F-U1 `s11_6_linux_uid_mapping_is_applied_when_root`（`#[ignore]`，CI sudo） | daemon 為 root、builder UID＝65534 | job shell real uid＝65534；wrapper uid＝0；runtime 目錄 root:core 0750；state db 0600 owner＝Core UID，job UID 讀不到 | job 以 root 執行；job 能讀 state db 或 launch.json | Linux（sudo） | — |
| F-U2 `s11_6_non_root_runs_same_uid_with_diagnostic` | daemon 非 root、opt-in | 全部同 UID；status 顯示信任等級；inspect 對同 UID process 不回 Unreadable | 靜默假裝已隔離 | 兩平台 | — |
| F-U3 `s11_6_root_daemon_db_sidecars_owned_by_core_uid`（`#[ignore]`，CI sudo） | root daemon 先於 Core 寫入、觸發 checkpoint | `-wal`／`-shm` owner＝Core UID；Core 之後可開可寫 | root 擁有 sidecar 導致 Core `SQLITE_READONLY` | Linux（sudo） | — |
| F-U4 `s11_6_daemon_refuses_root_mode_when_db_owner_mismatch` | root 模式、db owner＝root | 拒絕啟動；doctor 理由 | 照常啟動 | Linux（sudo） | — |
| F-U5 `s11_6_same_uid_without_opt_in_launches_nothing` | 非 root、opt-in false、有 Ready job | 無 process、無 runtime 目錄；status 有 diagnostic；monitor 正常 | 照常派工 | 兩平台 | — |
| F-U6 `s11_6_same_uid_opt_in_results_marked` | opt-in true 跑一個 job | `job_results.isolation='same_uid_opt_in'` | NULL 或 uid_separated | 兩平台 | — |
| F-T1 `s11_4_terminal_mac_mismatch_is_output_invalid` | 改寫 terminal.json 的 exit_code 而不重算 MAC | `Failed(OutputInvalid)`；evidence 不接受 | 以竄改後的 exit 0 形成 Pass | 共同 | — |
| F-T2 `s11_4_runtime_dir_not_writable_by_job_uid`（`#[ignore]`，CI sudo） | job shell 嘗試寫 `terminal.json`／讀 `launch.json` | 兩者皆 EACCES；job 結果照 wrapper 的觀測 | job 寫入成功 | Linux（sudo） | — |
| F-T6 `job_result_forged_timed_out_with_bad_mac_is_output_invalid`（domain） | terminal.json 宣稱 `timed_out=true`、MAC 不符（或版本未知） | `Failed(OutputInvalid)`（MAC／解析先於 timed_out 判定） | `Failed(Timeout)` → Retry | 共同 | — |

#### 6.9.4 thala 端 git 呼叫與 job 可寫路徑的防護（審查回應第 6、12、23、42 條）
共用 `.git` 由 job 與 thala 端（daemon、Core、量測子程序）一起使用；job 可寫的部分不得成為在 thala 身分下執行程式的跳板。規則：
1. **git 參數**：thala-git 共用 command 建構與 wrapper 量測的每個 git 呼叫一律追加 `-c core.hooksPath=<thala 擁有、0555 的空目錄>`、`-c core.fsmonitor=false`；diff 類加 `--no-ext-diff --no-textconv`；跨 UID 呼叫（root daemon 對 Core 擁有的 repo、Core UID 量測子程序對 job 擁有的 worktree、Core 讀 builder worktree HEAD 建 candidate）另加 `-c safe.directory=<worktree 絕對路徑>` 與 `-c safe.directory=<repo 絕對路徑>`（命令列屬 protected config，git ≥ 2.38 有效；隔離環境的空 global config 無法設定它）。`GIT_ATTR_NOSYSTEM=1` 一併設定。
2. **量測改用 plumbing**：#1302 與 E7 的量測不用 `status`／`diff`（會套用 `.gitattributes` 的 clean／smudge filter 與 external diff），改為 `ls-files -s -z`＋逐檔 `hash-object --no-filters`（比對 index 與 launch_tree）、`ls-files --others -z`（含 ignored，判定 fresh）、`rev-parse HEAD^{tree}`、`symbolic-ref`（head_branch）、`worktree list --porcelain -z`。
3. **`.git` 權限布局（UID 分離模式）**：`.git/config`、`.git/hooks/`、`.git/info/` owner＝Core UID、對 builder 群組唯讀；builder 群組只對 `objects/`、`refs/`、`worktrees/`、`logs/` 可寫；這三處的 digest 納入 `LaunchRecord.seed_digests`，job 執行後變更即 `InputMutation`（§10.4）。同 UID 模式無法以權限防護，僅靠第 1、2 點。
4. **job 可寫路徑的讀取**：wrapper 讀 `payload.json`、job HOME 內 skills 等 job 可寫路徑一律 `openat`＋`O_NOFOLLOW`，以 `fstat` 驗型別（一般檔／目錄）與 owner（＝job UID 或 root 擁有的 materialized 檔），單檔上限 4 MiB；Windows 以 `FILE_FLAG_OPEN_REPARSE_POINT` 開檔並拒絕 reparse point。job HOME 的 `.gitconfig`（§9.4）另寫入該 job worktree 與 main repo 的 `safe.directory`，使 job 自己的 git 在跨擁有者的 gitdir 下可用。
5. **最小權限**：wrapper 只在降權、kill、寫 runtime 目錄時使用 root；git 量測在 fork 出的子程序中先 `setgid／setuid(core_uid)` 再執行，結果經 pipe 交回（L960、L1791、L2801）。

| fixture | 輸入 | 期望 | 反例 | 平台 | 重啟者 |
|---|---|---|---|---|---|
| F-U7 `s11_6_builder_planted_hook_and_repo_config_never_executed_by_daemon_or_core`（UID 分離版 `#[ignore]`＋sudo；同 UID 版一般 CI） | builder job 寫 `.git/hooks/post-checkout`、`reference-transaction`，在 `.git/config` 加 `filter.x.clean`／`diff.external`，並在候選放 `.gitattributes` 指向它們；之後 daemon `worktree add`、Core `update-ref`、wrapper 量測照常進行 | 任何 hook／filter／外部 diff 都未被執行（以其寫入的標記檔不存在斷言）；UID 分離模式下 builder 寫 `.git/config`／`hooks/` 本身即 EACCES；同 UID 模式下 seed digest 變更 → `InputMutation` | 標記檔出現（以 root／Core UID 執行了 job 植入的程式） | Linux | — |
| F-U8 `s11_6_root_measurement_succeeds_on_job_owned_worktree`（`#[ignore]`，sudo；清除 `SUDO_UID` 模擬 production root daemon） | worktree owner＝job UID、repo owner＝原使用者；gate job 正常結束 | `BuildLocationFacts` 全部 Some 且成立、`actual_build == expected_build`；Core 讀 builder worktree HEAD 建 candidate 成功（無 dubious ownership） | 量測失敗使每個 gate 都 HistoryOnly | Linux（sudo） | — |
| F-U9 `s11_6_payload_symlink_not_followed_by_wrapper`（UID 分離版 `#[ignore]`＋sudo；同 UID 版一般 CI） | job 把 `payload.json` 換成指向另一 job HOME 的 0600 憑證檔（或 hardlink）的 symlink | wrapper 拒讀（視同無 payload、`OutputUnparseable`）；`job_results.payload_json` 不含該檔內容 | 他人憑證進入 payload／evidence | Linux（＋Windows reparse point 版） | — |

### 6.10 cancel（L707、L335、wp9-gap-05；G20）

| 來源 | `CancelReason` | 觸發者 | 寫入 | 結果對帳（B-UNI (a)） |
|---|---|---|---|---|
| `thala cancel`／對任何問題回 reject | `ClaimRejected` | CLI 寫 Reject＋close；close 同交易寫取消要求 | `request_job_cancel`（is_current=0） | 有 terminal → 照收（HistoryOnly）；無 terminal → 合成 `Failed(ProcessCrash)`（HistoryOnly） |
| Core 時鐘：`now − launched_unix > timeout_secs` | `Timeout` | Core | `request_job_cancel`（job **保持 current**） | `kill_tree` 先殺 wrapper 以外成員，wrapper 讀 `cancel.json` 後寫 terminal（`timed_out=true`、含量測）→ `Failed(Timeout)`（Applied）→ Retry（#1313）；wrapper 也被殺而無 terminal 時合成 `Failed(Timeout)`（候選輸入 job 此時因無量測而 HistoryOnly(BuildId)，見 §7.4.1 末段） |
| 授權收緊且 `cancel_running_on_tighten == true` | `AuthorizationTightened` | Core（`cancel_targets`） | is_current=0 | 同 ClaimRejected（`cancel_running_on_tighten` 預設 false 不翻案，m1 §13.4 L1936） |
| job 已非 current 但仍 Launched（spec／plan 失效、launch 後才被 supersede） | `StaleAttempt` | Core | is_current 已為 0 | 同 ClaimRejected |

daemon 執行：每輪對 `load_uncollected_launched_jobs`（**不論 claim 是否已結案**，涵蓋 launch 與 close 競態後才寫入的取消要求，§5.4 `launch_job`）消費「有取消要求、job 仍 launched、tree 未空」者：原子寫 `cancel.json`（daemon 重啟後仍知道原因）→ adapter `cancel()`（溫和）→ `inspect_outcome == Alive` → `kill_tree`；之後 rediscover 得 `ExitedWithoutTerminal` 或 `Harvestable`。cancel 不要求原 parent 存在（L336）。taxonomy 不新增 cancelled 類（DDL CHECK）；non-current 的結果不進推導，不觸發 Retry／Reassign。

| fixture | 輸入 | 期望 | 反例 | 平台 | 重啟者 |
|---|---|---|---|---|---|
| F-CLI4 `wp9_gap_05_cancel_running_job_terminates_tree_and_result_is_history_only` | claim 有 running builder job；`thala cancel` | claim 結案 reject(reason)；tree 清空；結果一列 HistoryOnly；worktree 依四條件清除；Cleanup Zero | 合成 ProcessCrash → Retry 重派；殘留 process | 兩平台 | — |
| F-CLI4b `wp9_gap_05_tighten_without_flag_keeps_running_job` | 授權收緊、`cancel_running_on_tighten=false` | running job 繼續；新 launch 被 `AuthorizationDoesNotApply` 擋 | 被殺 | 共同 | — |
| F-CLI4c `wp9_gap_05_timeout_cancel_is_failed_timeout_retry` | fake harness sleep 超過 timeout | `Failed(Timeout)` Applied；下一步 ReadyJob(attempt+1) | 判 ProcessCrash／Blocked | 兩平台 | — |
| F-CLI4d `wp9_gap_05_stale_attempt_cancelled` | launch 後 spec 改版 | job 非 current → `StaleAttempt` 取消；結果 HistoryOnly | 舊 job 跑完被 Applied | 共同 | — |
| F-CLI4e `wp9_gap_05_cancelled_job_result_never_triggers_retry`（domain） | non-current job 的 ProcessCrash 結果 | 推導不產生 Retry | 重派 | 共同 | — |
| F-CLI4f `s11_cancel_after_daemon_restart_uses_durable_identity` | 寫 cancel.json 後 daemon 被殺；重啟 | 依 cancel.json 與 runtime.json 完成取消 | 取消遺失 | 兩平台 | test harness |
| F-CLI4g `wp9_gap_05_launch_racing_cancel_is_cancelled_and_cleaned` | 以 failpoint 讓 daemon 的 launch 前重查通過後、`launch_job` 提交前，CLI 完成 `thala cancel`（close 交易已提交） | `launch_job` 交易照實寫 runtime 欄、不寫 Bind、同交易寫 `claim_rejected` 取消要求；daemon 終止該 tree；Core 收取（claim 已結案仍收）、結果 HistoryOnly；worktree 清除、Cleanup Zero；ledger 鏈以 `ledger_apply` 重放皆 Ok | 孤兒 process／worktree；reservation 卡住；Bind 寫在已 Release 的 reservation 上 | 共同 | — |

---

## 7. Core loop 與 harvest

### 7.1 tick（L917–923；§7 L669–745）
Core 是無狀態迴圈（每 tick 預設 1 s，或 SQLite `data_version` 變動即提早；不引入 watch；本 tick 有寫入則立即再跑，上限連續 8 輪）。啟動：取得 `core.lock`（§6.7.1）→ 開 store → `GitCli::open(repo_dir)`，失敗即以非零碼退出（m3-todo-02；daemon 監督記錄並 backoff）。一個 tick：
1. **skill 掃描**（§9.1；Core 是唯一掃描者）：掃描注入的 skills root → 若 `list_digest` 與最新 SkillList snapshot 不同，更新內容定址快取（§9.4 的 tmp→重算→rename 規則）並 `insert_snapshot_if_changed(SkillList)`；相同則不寫。
2. **gate bootstrap**（§7.9）：每張 open claim 的 target base commit 若尚未 bootstrap → 讀 `.thala/gates/*.json` → `insert_gate`（冪等）。
3. **逐 claim 推導**（G13：每張 claim 各自 `Result`，單一 claim 的錯誤只產生該 claim 的 diagnostic 與投影，不得 `?` 冒泡中止整個 tick；`c6_one_claim_facts_error_does_not_stop_tick`）：`load_claim_facts_with_runtime(conn, claim, instance)` → `derive_next_step(&facts, &git, &judgment)`（既有簽名 `git: &dyn GitHistoryPort`，回傳 `Derivation`；`Derivation::Close(closure)` → 第 6 步 `close_claim`、`Derivation::Continue(step)` → 第 4 步）。**git 永遠存在**：推導包裝函式只接受 `&dyn GitHistoryPort`，沒有 `Option` 形式（`s7_2_core_loop_always_passes_git`）。judgment 以 daemon crate 內私有實作一律回 unavailable，由 M1 `DeterministicFallback`／`promote` 規則決定（M3 不接 JEV I/O，Q-15）。facts 載入回 `InvalidData` 且帶出 snapshot_id → `isolate_snapshot` 後重試一次（§11.5）；其他載入失敗 → 不推導，寫一份以 `NextStep::new(NextAction::Blocked(BlockedReason::NoLegalPath{diagnostics}), …)` 構造的投影（固定文字「狀態資料無法載入，見 doctor」），使該 claim 的下一步仍非空（L693、L729）。
4. **pending Ready 對帳**（§7.2.2）：`reconcile_pending_ready(&facts, step.actions())` → 對 `supersede` 呼叫 `supersede_ready_job`；以 `NextStep::new(effective_actions[0], effective_actions[1..], step.diagnostics, step.trace)` 建 **effective NextStep**（只在 keep_pending 的 ReadyJob attempt 上與原 step 不同；property `s7_2_effective_step_only_rewrites_pending_attempts`）。
5. **投影**：`derived_view_for(&effective_step, facts, claim_facts_digest, …)` → `persist_derived_view`（monitor／CLI 唯一來源，G1；`launch_refusals` 取自 durable 表）。
6. **處置**：`Close` → `close_claim`；effective actions 中的 `ReadyJob`（`dispatch` 集合）與 `GitOperation` 逐一先 `store::admit(conn, &facts, &effective_step, &Ok(action))`（同源 admission，#1170），再執行：`ReadyJob` → §7.2；`GitOperation` → §7.10。待處理的 answer_requests（`load_pending_answer_requests(claim)`）逐筆：effective actions 含 `AskMainAgent(request.question)`（以值比對）→ `decision_for_answer(question, answer, &facts)` → Ok 則經 `store::admit(conn, &facts, &effective_step, &Ok(AskMainAgent(question)))` 的同一路徑由 `apply_answer_request(applied, decision)` 寫入，Err 則寫對應 outcome；不含 → outcome `question_not_open`（§10.7.3）。`Waiting`／`Blocked` 不動作（已在投影中）。
7. **逾時與取消**：對每個 launched current job，`now − launched_unix > timeout_secs`（persona 預設 builder 3600／reviewer 1800／planner 900；gate 3600）→ `request_job_cancel(Timeout)`；`cancel_targets` 列出的 `AuthorizationTightened`／`StaleAttempt` → `request_job_cancel`。
8. **harvest**（§7.4）：對 `load_uncollected_launched_jobs` 的每一列（**不論 claim 是否已結案**）且（terminal.json 存在且 rediscover 為 `Harvestable`，或 `process_tree_exits` 有列，或 `liveness(job.envelope, current) == Impossible`）執行收取；退出列的 reason／origin 決定合成結果（`tree_exited`／`runtime_instance_changed` → `ProcessCrash`；`manual_recovery` → `ExecutorConfig`，§6.7.2）。
9. **真實 job 結果回寫可用性**（§8.5）。
10. **worktree 清理決策**（§10.2；同樣涵蓋已結案 claim 的 worktree）。
11. 原子寫 `<state_dir>/core-tick.json`（`TickStatsView`；B-CAP）；tick 耗時 > 5 s 連續 3 次 → doctor `TickSlow`。

Core 不等待任何 job（無 waitpid、無阻塞讀），任何 job 的長度都不影響 tick 時間（#1307，F-R2）。

### 7.2 dispatch：ReadyJob → Job（決定性發號＋pending Ready 對帳）

#### 7.2.1 發號（G9）
- `JobId = "j-" + hex16(Digest::of((claim, stage, stage_contract_digest)))`：同一 stage contract 的各 attempt 共用 JobId，`JobRef.attempt = ReadyJob.attempt`（與 M2 `WorktreeIntent.id = <job_id>@<attempt>` 同形）；字元集 `[0-9a-z-]`，兩平台路徑安全。
- `ReservationId = "r-" + <job_id> + "@" + <attempt>`。
- `Shell`：Linux 建置 → `Bash`；Windows 建置 → `PowerShell`（`#[cfg]` 在 daemon crate）。
- `generation`：該 stage 前一 attempt 的 `process_tree_exits.reason == 'runtime_instance_changed'`（durable 的 ConfirmedAbsent 紀錄，`load_process_tree_exits`）→ `generation_after(prev.generation, ConfirmedAbsent)`；否則沿用前一 attempt 的 generation（無前一 attempt → 0）（Q-33）。機械導出、不依賴收取當下的 rediscover 狀態。
- 寫入：`dispatch_job(DispatchRecord{job, estimate: Estimate{amount: estimated_units}, reserve: Reserve{amount: estimated_units}})`（M1 狀態鏈 None→Estimate→Reserve）；`Overspend` → 不建 job、hint `next_step_changed`（推導以既有 `BudgetExhausted` 處置）。之後由 daemon 的 launch 迴圈接手（§6.3）；Core 不 spawn 任何 job。

#### 7.2.2 pending Ready 對帳（B-1；Q-38）
事實（`crates/thala-domain/src/next_step.rs:2862–2869`、`:746–776`）：推導的 attempt＝同 stage 全部 job 的 `max(attempt)+1`，`running_current` 只收 `Launched`；因此 dispatch 後、launch 前的 current Ready 列不被推導視為進行中，下一輪會再產出 attempt+1。M3 不改推導，改以 Core 端純函式處置：

| 情境 | `reconcile_pending_ready` 結果 | Core 動作 | 投影 |
|---|---|---|---|
| 同 stage 有 current Ready 列 r，推導 ReadyJob x 與 r 綁定相同（`ready_binding_eq`） | keep_pending(r)；x 不派 | 無寫入（daemon 會 launch r） | effective NextStep 中 x 改寫為 r 的 attempt，`pending_launch` 含 r |
| r 存在，x 綁定不同（新 skill 清單、授權改選另一 agent＋model、stage contract 改版） | supersede(r)；dispatch(x) | 同交易：r `is_current=0`＋ledger Bind→Settle(0, `…:superseded`)→Release；之後 `dispatch_job(x)` | x |
| r 存在，推導不再要求該 stage 的 ReadyJob（Blocked、Waiting、claim 結案） | supersede(r) | r `is_current=0`＋同上收帳 | 推導結果 |
| 無 r | dispatch(x) | `dispatch_job(x)` | x |

- effective NextStep（§7.1 第 4 步）是 status、derived view 與 admission 的共同來源：F-R3／F-R4 對它呼叫 `projection::admit`，因此「status 顯示的 action ＝ 可 admit 的 action」在有 pending Ready 時仍成立（`NextStep` 的 actions 欄私有，只能經 `NextStep::new` 建，不改 M1 型別）。
- daemon 的 launch 迴圈只取 `is_current=1`；supersede（或 close）與 daemon launch 競態時，`launch_job` 交易內重驗後照實寫 runtime 欄、**不寫 Bind**（reservation 已收帳），並同交易寫 `StaleAttempt`（claim 已結案則 `ClaimRejected`）取消要求（§5.4、§6.10），結果 HistoryOnly、收取時不再寫帳。
- launch 被拒（`launch_refused` hint）：ResourceRace 類（額度、capacity）綁定不變 → keep_pending，daemon 下一輪重查；Correctness 類（授權、skill、stage contract）會使推導綁定改變 → supersede。

| fixture | 輸入 | 期望 | 反例 | 平台 | 重啟者 |
|---|---|---|---|---|---|
| F-L6 `s7_2_pending_ready_job_not_redispatched` | daemon 停機（Ready 列不被 launch），Core 連跑 5 tick | jobs 表該 stage 只有一列 current Ready；ledger 一筆 Reserve；投影 `pending_launch` 含該列 | 每 tick 多一列 attempt+1 | 共同 | — |
| F-L7 `s7_2_superseded_ready_job_releases_reservation` | Ready 列存在時新增 skill 使 input manifest 改變 | 舊列 is_current=0＋Bind→Settle(0)→Release（逐筆過 `ledger_apply`）；新列 attempt+1＋Estimate→Reserve；淨保留額＝一份 | 兩份 Reserve 並存；`InvalidTransition` | 共同 | — |
| F-L11 `s7_2_effective_step_only_rewrites_pending_attempts`（property） | proptest：任意 facts 與 actions | effective actions 與原 actions 等長，只在 keep_pending 的 ReadyJob attempt 處不同；對 effective NextStep，status 顯示的每個 action 皆被 `projection::admit` 接受 | status 顯示的 ReadyJob 被 admit 拒絕 | 共同（domain） | — |
| F-L8 `s12_reserve_not_duplicated_on_refused_launch` | launch 因 5h 額度耗盡被拒（ResourceRace）連續 5 輪 | 同一 Ready 列、一筆 Reserve；額度恢復後 launch 該列 | 每輪 supersede＋新 Reserve | 共同 | — |
| F-L9 `s7_2_reconcile_pending_ready_never_two_current_ready_per_stage`（property） | proptest：任意 jobs 與 actions | 套用輸出後每 stage 至多一個 current Ready；dispatch 與 keep_pending 互斥 | — | 共同（domain） | — |

### 7.3 C8-A／C8-B 下的 Core 行為
- Core 重啟 = 新 process 重讀 SQLite；「重接同 attempt」在 Core 端就是「繼續等這個 launched job 的 terminal」，不需要任何 reattach 呼叫；generation 不變（`generation_after(CoreRestart)` 恆等）。
- daemon 重啟對 Core 透明：Core 只看 SQLite 與 runtime 目錄。
- `RuntimeEvent::ConfirmedAbsent` 只在 runtime instance 改變**且** probe 確認舊 process 不在時發生（表 6-2 #11、§6.8 閘門）；daemon 先寫 `process_tree_exits(reason='runtime_instance_changed')`，Core 依 §7.1 第 8 步收取（terminal 可解析且 MAC 通過則照收，否則合成 `Failed(ProcessCrash)`，binding 取 env）並寫 `Terminal`，下一輪推導依 `ProcessCrash → Retry` 產生 attempt+1，dispatch 時依退出列 reason 得 generation+1（F-C8-C3）。

### 7.4 harvest：terminal → JobResult → evidence

#### 7.4.1 `job_result_from_terminal` 規則（純函式；列序即優先序）

定稿重排（審查回應第 1、2、14、17、49 條）：先處理「無 terminal」，再驗解析與 MAC，**MAC 通過後才採信 terminal 的任何欄位**（含 `timed_out`）；gate job 不進失敗分類；C5「不可觀測」只套用在看似成功的路徑，失敗路徑保留原失敗類別（#1306）。

| # | 適用 | 條件 | outcome | binding.resolved_agent_model | 備註 |
|---|---|---|---|---|---|
| 1 | 全部 | terminal 缺且 cancel 為 `Timeout` | `Failed(Timeout)` | `runtime.resolved_agent_model` | §6.10 |
| 2 | 全部 | terminal 缺 | `Failed(ProcessCrash)`；退出依據為 manual_recovery 時 `Failed(ExecutorConfig)` | 同上 | non-current 時 `harvest_acceptance` 回 HistoryOnly；§6.7.2 |
| 3 | 全部 | terminal 不可解析、未知 `format_version`、job／nonce／instance 與 runtime.json 不符 | `Failed(OutputInvalid)` | 同上 | F-H2；不 panic |
| 4 | 全部 | `terminal.mac != terminal_mac(launch.attempt_key, terminal)` | `Failed(OutputInvalid)` | 同上 | F-T1、F-T6（B-F） |
| 5 | 全部 | `terminal.timed_out` | `Failed(Timeout)` | 同上 | MAC 通過後才讀 |
| 6 | 全部 | `skills_after` 與 `launch.materialized_skills` 不等 | `Failed(InputMutation)` | 同上 | F-S9（B-S） |
| 7 | 全部 | `workspace_violation(...)` 為 Some(c) | `Failed(c)`（BranchMutation／InputMutation） | 同上 | E7（§10.4） |
| 8 | Gate | 其餘 | `Completed{payload: Null}` | `launch.agent_model`（gate 無 model 參與；見 §7.5 末段） | verdict ＝ `gate_verdict_from_exit(exit)`（§7.4.3）；exit≠0 是 Fail verdict，**不是**失敗類別；markers 恆空、不呼叫 `classify_failure` |
| 9 | Harness | `classify_failure(markers, exit)` 為 Some(c) | `Failed(c)` | observed（經別名正規化，§7.5）存在則取之，否則 `runtime.resolved_agent_model` | §7.6；失敗時 harness 多半不輸出 model，不得因此改判 ContractViolation（F-R1、F-C5-4） |
| 10 | Harness | `observed_agent_model == None` | `Failed(ContractViolation)` | `runtime.resolved_agent_model` | C5「unknown 不得 silent success」；只對看似成功的結果；不回填為成功 |
| 11 | Harness | `used_skills` 含不在 `materialized_skills` 的 (name, digest)，或 `skill_usage_reported=false` 但 used_skills 非空 | `Failed(OutputInvalid)` | observed | adapter 缺陷 fail-closed（§9.6） |
| 12 | Harness | stage 有 required skill、`skill_usage_reported=true`，且某 required digest 不在 used_skills | `Failed(ContractViolation)` | observed | L842「required skill 不能省略」；暫定（§0.5-28、Q-44） |
| 13 | Harness | 其餘 | `Completed{payload: payload.unwrap_or(Null)}` | observed（≠ 選定且未命中別名 → `accept_job_result` 得 `HistoryOnly([AgentModel])` → M1 合成 ContractViolation，`next_step.rs:3977–3996`） | — |

`terminal_exit = terminal.exit_code`；`used_skills = terminal.used_skills`；`actual_build = terminal.build_location.and_then(actual_build_from_location)`；`JobResult` 的 `isolation` 由 `HarvestRecord.isolation` 帶入 store。純函式簽名對應增加兩個輸入：`manual_exit: bool`（第 2 列）與 `required_skills: &BTreeSet<Digest>`（第 12 列，取自 `job.input`），見 §4.4。

**無量測的合成失敗與 #1302 的交集**（審查回應第 18 條，擇一定案）：凡 `expected_build` 為 Some 的 job（reviewer、repair builder、gate），第 1、2 列的合成結果沒有 `build_location` → `actual_build=None` → M2 `accept_job_result` 得 `HistoryOnly([BuildId])` → M2 推導合成 `ContractViolation` → `SemanticRepair`（`next_step.rs:4133–4139`）。**M3 不改 M2 規則**（不翻案）：此路徑仍產出同 stage 的新 attempt，且 `retry_counts` 對 Retry 與 Semantic 同樣計數（`next_step.rs:727–736`），差別只在類別標示。為縮小此路徑，timeout／cancel 時 `kill_tree` 先殺 wrapper 以外成員，讓 wrapper 寫出含量測的 terminal（§4.9），只有 wrapper 本身死亡才走合成。是否把 M2 的 BuildId 判定限定為 `outcome='completed'`（需改 `accept_job_result` 與 0002 trigger）列 Q-43 待 owner 裁決。測試 `c4_1302_synthesized_failure_for_candidate_input_is_history_only_and_repaired`、`c4_1302_reviewer_timeout_with_wrapper_alive_is_applied_timeout`。

#### 7.4.2 #1302 載入位置（m2 §13.3 L1651；§17D.2 L1905–1907；Q-10；B-1302）
- **量測範圍**：凡 `job.input.expected_build.is_some()` 的 job 都量測（gate、reviewer 的 detached checkout、repair builder）；只量測 gate 會使 reviewer 等結果永遠 `HistoryOnly([BuildId])`（M2 `accept_job_result`，`crates/thala-domain/src/job.rs:278–284`；0002 trigger `job_results_build_id_mismatch_is_history_only`）。harness job 的 `gate_job=false`，產物目錄與執行物兩欄為 None（不適用）；repair builder 的 `mutating_job=true`（依職責改檔，不要求執行後 tracked 未變，build id 取 launch 時所見的候選，`c4_1302_repair_builder_build_id_from_launch_tree`）。
- launch：這些 job 的 worktree 一律由 daemon 新建（唯讀 detached checkout 或 builder 分支，§10.1），launch 前以 §6.9.4 的 plumbing 量測 `ls-files --others`（含 ignored）為空 → `worktree_fresh_at_launch`；記 `launch_tree = HEAD^{tree}`。`launch.env` 強制 `CARGO_TARGET_DIR=<worktree>/target`（env 優先於 `.cargo/config.toml` 的 `build.target-dir`），除非 gate 的 `required_environment` 以 `artifact-dir=<相對路徑>` 另宣告；宣告的產物目錄必須是 worktree 內相對路徑（`path_within`），否則 `artifact_dirs_in_worktree = Some(false)`。
- **執行物位置（gate；m2 §13.3 L1651「先解析執行物位置」、§17D.2 L1907；§0.5-20）**：gate 定義的 `required_environment` 以 `exec=<worktree 相對路徑>` 行宣告 gate 會執行的候選產物（檔案或目錄，例：`exec=target/debug`）；job PATH ＝ 宣告的 exec 目錄（worktree 內）＋ job HOME 的 `.thala-bin/`（只連到 `DaemonConfig.toolchain_executables` 明列的絕對路徑，如 cargo、rustc、git）＋ 最小系統目錄（Linux `/usr/bin:/bin`；Windows `%SystemRoot%\System32`），**不含**使用者的 `~/.cargo/bin`、`/usr/local/bin` 等可能裝有已安裝產物的目錄。執行後量測：每個 `exec=` 路徑的 realpath 必須 `path_within(worktree)`，且 `.thala-bin/` 與系統目錄中不得有與宣告執行物同名的可執行檔 → `executed_artifacts_in_worktree = Some(true)`；未宣告任何 `exec=` → None（gate 無法得到 build id，fail-closed）。殘餘限制：gate 命令若以絕對路徑呼叫 worktree 外的產物、或以直譯器載入 worktree 外的套件（Python `__file__` 不解析），M3 不防（屬 gate 定義的 review 範圍），記 Q-10。
- 執行後（tree 已空；Core UID 量測子程序；隔離 git：`GIT_CONFIG_NOSYSTEM=1`、`GIT_CONFIG_GLOBAL=<空檔>`、`GIT_ATTR_NOSYSTEM=1`、清除 `GIT_DIR`／`GIT_WORK_TREE`／`GIT_INDEX_FILE`／`GIT_CONFIG_PARAMETERS`，加 §6.9.4 第 1 點的 `-c` 參數）：`cwd_in_worktree`、`tracked_unchanged_after_run`（index 逐檔 `hash-object --no-filters` 等於 launch_tree 且 `HEAD^{tree} == launch_tree`；不用 `diff`，避免執行 repo 設定的 filter／external diff）、`head_tree`。
- ShipCandidate 輸入：worktree 以 `WorktreeIntent.temp_ref` checkout，`actual_build = BuildId::of_integration_tree(head_tree)`；CurrentCandidate：`BuildId::of_candidate`。
- 規則（`actual_build_from_location`，§4.4）：共同條件全部成立，且 gate 時產物目錄與執行物兩欄皆 `Some(true)`、harness 時兩欄皆 None，才 Some；其餘 None。結果：共用或在 worktree 外的 `CARGO_TARGET_DIR`、預置產物、執行中改 tracked 檔、非隔離量測、gate 未宣告或宣告 worktree 外的執行物 → `actual_build=None` → `BindingMismatch::BuildId` → HistoryOnly（fail-closed）；doctor `SharedArtifactDir`。
- 同 UID 模式：量測者與 job 同 UID，信任等級依 §6.9.2 標記；不可偽造性只在 UID 分離模式成立。

| fixture | 輸入 | 期望 | 反例 | 平台 |
|---|---|---|---|---|
| F-1302-1 `c4_1302_live_target_dir_inside_worktree_gives_build_id` | gate job 在新建 worktree、target 在 worktree 內 | `actual_build == expected_build`；evidence 可接受 | — | 兩平台 |
| F-1302-2 `c4_1302_live_shared_target_dir_is_history_only` | gate 的 required_environment 宣告 worktree 外產物目錄 | `actual_build=None` → HistoryOnly；evidence 不接受 | 以 HEAD tree 算出 build id 而得 Pass | 兩平台 |
| F-1302-3 `c4_1302_live_ship_candidate_uses_temp_ref_integration_tree` | integration gate、ShipCandidate 輸入 | worktree HEAD＝temp_ref commit；`of_integration_tree` 相等 | 用 candidate tree | 兩平台 |
| F-1302-4 `c4_1302_preseeded_ignored_artifact_is_history_only` | 測試在 launch 前往 worktree 放入被 ignore 的 `target/` 產物 | `worktree_fresh_at_launch=false` → None | `status --porcelain`（不含 ignored）判乾淨而 Pass | 共同 |
| F-1302-5 `c4_1302_tracked_change_during_run_is_history_only` | gate 命令先改 tracked 檔再測試 | `tracked_unchanged_after_run=false` → None | 測到修改後的程式卻 Pass | 共同 |
| F-1302-6 `c4_1302_cargo_config_target_dir_overridden_by_env` | candidate 內 `.cargo/config.toml` 設 `build.target-dir=../shared` | 產物仍在 `<worktree>/target`（env 優先）；build id 相等 | 產物寫到 worktree 外 | 共同 |
| F-1302-7 `c4_1302_measured_with_isolated_git_env` | job 環境設 `GIT_DIR` 指向別處、global config 設 `core.fsmonitor` | 量測結果不受影響、`measured_with_isolated_git=true` | 量測讀到 job 的 git 環境 | 共同 |
| F-1302-8 `c4_1302_reviewer_result_measured_and_applied` | reviewer job（CurrentCandidate 輸入、detached checkout）正常結束 | `build_location` 存在、`gate_job=false`、兩個 gate 欄為 None；`actual_build == expected_build`；結果 Applied、review evidence 可接受 | reviewer 結果恆 HistoryOnly([BuildId]) | 共同 |
| F-1302-9 `c4_1302_live_installed_binary_on_path_is_history_only` | daemon 的 PATH 上有已安裝的 fake `thala`；gate 命令呼叫 `thala` 但未宣告 `exec=`；另一案宣告 `exec=target/debug` 而命令仍呼叫 PATH 上的 `thala` | 前者 `executed_artifacts_in_worktree=None` → HistoryOnly；後者 job PATH 不含已安裝目錄 → 找不到命令、exit≠0 → `Completed` 且 verdict Fail；兩案都不得 Pass | 以已安裝產物跑測試而得 Pass（#1302） | 共同 |
| F-1302-10 `c4_1302_non_current_harvest_does_not_raise` | gate job 被 supersede／cancel 後 non-current 收取，且 `actual_build` 不符 | `harvest_acceptance` 回 `HistoryOnly([BuildId, …])`（不是空清單）；harvest 交易成功、`terminal_collected=1` | trigger RAISE 使 job 永遠卡 launched | 共同 |

#### 7.4.3 gate verdict 由 exit 形成（m2 §13.3 L1652；wp6-dev-04）
- gate evidence verdict ＝ `gate_verdict_from_exit(terminal_exit, findings)`；**不讀 payload 的 verdict 欄**；gate job 的 findings 恆為空（gate 無語意 payload）。exit 的保真由 §6.2.2 保證。gate 的 exit≠0 在 §7.4.1 第 8 列得 `Completed{Null}`（不進 `classify_failure`），因此滿足 0003 trigger「accepted gate evidence 的 origin 結果必須 `outcome='completed'`」（`crates/thala-store/migrations/0003_m2_evidence_guards.sql`），Fail evidence 可形成並觸發修補。
- 承接測試（m3-todo-05／wp6-dev-04，拆 gate 版與 review 版）：`c4_379_harvest_payload_verdict_is_ignored`（gate：markers 空、exit 1、stdout 印 pass → `Completed`、verdict Fail、evidence `accepted=true`）、`c4_379_gate_nonzero_exit_is_completed_with_fail_verdict`（表驅動：gate＋markers 空＋exit 1／3／None(signal) → Completed、Fail；gate 不進 Unknown／Semantic、不計入 retry_counts）、`c4_379_harvest_exit_zero_with_fail_payload_is_pass`（gate：exit 0、stdout 印出 fail 字樣 → Pass；以 gate 輸出契約為準）、`c4_379_review_verdict_from_findings_not_payload_field`（review：exit 0、payload 自報 `verdict: pass` 但 findings 非空 → Fail；review exit≠0 且無標記 → `Failed(Unknown)`，屬 harness 失敗而非 verdict，不形成 evidence）。
- review evidence：payload 契約 `{"findings": [Finding], "used_skills": [...]}`；verdict 由 findings 是否為空機械決定（非空 → Fail{findings}），payload 中自報的 verdict 欄只作一致性 diagnostic。

#### 7.4.4 evidence 形成（m2-adv-01／02；V4）
- `Evidence.origin = job_ref`；`subject` 由 origin job 的 `InputManifest`（`candidate_input`／`ship_candidate_input`／`seed_inputs`）機械決定；`provenance.agent_model = job.agent_model`（Applied 時必等於 resolved）、`provenance.persona = job.persona`；payload 中任何自報的 subject／model／persona 一律忽略。
- builder：不形成 evidence；Core 以 `GitCli`（跨 UID 時帶 `safe.directory` 與 hooksPath 防護，§6.9.4）讀 worktree HEAD 建 `Candidate{origin: JobOutput}`，在 harvest 交易內以 M1／M2 `CandidateChecks`（commit 存在、lineage、允許範圍、branch 規則、terminal 已收取）接受；E7 違規時不建 candidate（L1038）。
- planner：payload 解析為 `Plan`；harvest 交易後同 tick 以既有 `adopt_plan` 採信（M2 驗證含 gate pin、skill、plan review）。
- 形成後與結果同交易經完整 admission（`harvest_job_result`）；admission 失敗 → evidence 以 `accepted=false` 寫入（保留歷史）並 `Diagnostic::NonApplicableEvidence`。
- 測試：`v4_harvest_evidence_subject_and_provenance_from_job`（payload 自報另一 candidate／另一 model → 被忽略，evidence 綁 origin input）、`s11_4_llm_payload_without_hashes_is_applied`（#922）、`v4_stale_terminal_from_previous_attempt_refused`。

### 7.5 C5 selection parity（L241–250、L988、E2）

| fixture | 輸入（fake harness 腳本） | 期望 | 反例 | 平台 |
|---|---|---|---|---|
| F-C5-1 `c5_observed_model_mismatch_is_contract_violation` | 選定 `codex/m-a`，harness 輸出回報 `m-b` | `HistoryOnly([AgentModel])` → ContractViolation（Semantic）；candidate／evidence 不接受 | 以 m-b 結果更新 claim；自動改派掩蓋 | 兩平台 |
| F-C5-2 `c5_unobservable_identity_is_not_silent_success` | harness exit 0、無失敗標記，但輸出不含任何 model 資訊（或命令表無 `identity_pointer`） | `Failed(ContractViolation)`；evidence 不接受 | 回填選定值而 Applied | 兩平台 |
| F-C5-3 `c5_ignored_option_is_contract_violation` | harness stderr 含命令表中的「選項被忽略」標記 | `FailureMarker::OptionIgnored` → `ContractViolation` | exit 0 即 Completed | 兩平台 |
| F-C5-4 `c5_launch_time_model_rejection_is_model_unavailable` | harness 在產出前以「model 不可用」標記退出，**且不輸出任何 model 資訊**（真實樣態） | `ModelUnavailable` → Reassign（agent／infra failure，L984） | 當 ContractViolation | 共同 |
| F-C5-6 `c5_failure_without_identity_keeps_failure_class` | 表驅動：RateLimited／AuthRequired／WeeklyQuotaExhausted／ModelUnavailable 標記＋observed None | 各自 `Failed(<對應類別>)`、recovery 為 Wait／Blocked／Reassign，**不是** ContractViolation；不計入 retry_counts 的 Semantic | 失敗被 C5 攔成 ContractViolation → RetryExhausted（#1306） | 共同（domain） |
| F-C5-7 `c5_alias_table_exact_match_only` | 選定 `m-a`；觀測 `m-a`、別名表命中的 `m-a-2026-10-01`、未命中的 `m-a-preview`、前綴相同的 `m-ab` | 前兩者相等；後兩者 mismatch → C5 contract violation | 前綴或模糊比對放行 | 共同（domain） |
| F-C5-5 `c5_unknown_launch_placeholder_refused` | 命令表 `launch_argv` 含未知佔位符或缺 `{model}` | 設定載入即拒、該 harness doctor；不 launch | 以缺 model 的命令執行 | 共同 |

model 名稱比對（`c5_model_matches`）：觀測名與選定名**全等**，或 `(選定名, 觀測名)` 命中命令表 `model_aliases` 才算相等；其餘一律 mismatch，不做前綴、大小寫或日期後綴的模糊比對。adapter 在 `collect()` 中以別名表把觀測名正規化為選定名後才填 `observed_agent_model`；別名表為資料，由 owner 填（§14.5）。

ModelMismatch 與 ContractViolation 的分界（Q-28）：harness 在**產出任何 candidate／evidence 前**明確拒絕或回報無法使用指定 model → `ModelUnavailable` → Reassign；**有產出**而實際 model ≠ 選定 → C5 contract violation。adapter 不直接產生 `FailureClass::ModelMismatch`（保留 M1 表，不翻案）。

gate job（`LaunchKind::Gate`）：不呼叫任何 harness、沒有 model 產出被消費，C5 的比對對象不存在；`resolved_agent_model` 記 `launch.agent_model`（manager 的選定值，表示「此 attempt 歸屬的選定」，不是觀測），verdict 只看 exit code。這是唯一不以觀測填 resolved 的路徑，以 `LaunchKind` 機械區分、不是 silent success（無任何 model 輸出進入 claim）。已知限制：M1 選模仍會對 gate stage 選出 agent＋model 並套用可用性判定（訂閱全不可用時 gate stage 也會 blocked）；M3 不翻案，記於 Q-29。

### 7.6 failure taxonomy 分類（L966–984）
- adapter `collect()` 依 `harness/<name>.json` 的 `markers`（stderr 子字串或結構化錯誤碼 → `FailureMarker`）抽標記；`classify_failure` 純函式決定 `FailureClass`；`FailureClass::recovery()` 沿 M1（m1 §13.4、wp6-dev-01：ExecutorConfig → Blocked）。
- 對照表為資料：初版只放 §19A L2441–2451 的已知樣態（Codex sandbox panic → SandboxDenied；reset 時間藏在文字 → RateLimited＋解析 retry_after，解析失敗則 None；config 損壞後 400 → ConfigInvalid；agy 403 → AuthRequired；timeout 由 Core 時鐘判定），其餘待 owner 補（Q-22）。無標記且 exit≠0 → Unknown（Semantic，不改派；fail-closed）。5h 耗盡 → `FiveHourExhausted` 標記 → `ModelUnavailable`（taxonomy 無 5h 類，不新增；Q-28）＋Quota `five_hour_exhausted=true`。

| fixture | 輸入 | 期望 recovery | 反例 | 平台 |
|---|---|---|---|---|
| F-T4 `s11_8_classifier_table_covers_every_marker` | 每個 `FailureMarker` 單獨、與 timed_out／killed 組合（proptest） | 依優先序得唯一 FailureClass；`recovery()` 與 M1 表一致 | 同輸入兩種結果 | 共同（domain） |
| F-T5 `s11_8_unknown_nonzero_exit_is_semantic_not_reassign` | exit 3、無標記 | Unknown → Semantic | Reassign 掩蓋 | 共同 |

### 7.7 #1306／#1307／#1338 live regression（L2108、L224–225）

| fixture | 輸入 | 期望 | 反例 | 平台 | 重啟者 |
|---|---|---|---|---|---|
| F-R1 `c3_1306_live_recoverable_failures_never_block` | builder stage（無候選輸入，`expected_build=None`）；`authorization.retry_limit = 3`（預設 2 時 Timeout＋ProcessCrash 兩次 Retry 計數會依 M1 合法得 `Blocked{RetryExhausted}`，那不屬 #1306 範圍）；fake harness 依序回 RateLimited（retry_after 5）、Timeout、WeeklyQuotaExhausted、ProcessCrash，**失敗時一律不輸出 model 資訊**（真實樣態） | 下一步分別為 `Waiting(RateLimitRetryAfter)`、ReadyJob(attempt+1)、ReadyJob(換訂閱)、ReadyJob(attempt+1)；全程不出現 Blocked；對外字串不含「需要人工」類詞 | 任何一步為 Blocked 或 ContractViolation；出現 needs-human 字樣 | 兩平台 | — |
| F-R2 `c3_1307_long_job_does_not_block_control_plane` | claim A 的 job sleep 60 s；期間 submit claim B、`thala status`、monitor `Subscribe` | B 的 job 在 A 結束前被 launch；`thala status` 回應 < 2 s；monitor 每個 tick 的事件都送達；10 個 tick 時間戳最大間隔 < 3 s | B 等 A 結束才派；status 卡住 | 兩平台 | — |
| F-R3 `c3_1338_live_restart_always_has_exit` | 三張 claim 分別處於 running job、等待 harvest、AskMainAgent；同時 kill daemon 與 Core；test harness 重啟 | 每張未結案 claim 的 status 下一步非空；對 status 顯示的 action（即 Core 的 effective NextStep）呼叫 admit 全部成功（#1170 同源）；running job 未被殺 | 任一 claim 無下一步；所有 recovery action 都被拒（無出口） | 兩平台 | test harness |
| F-R4 `c3_1170_live_status_shows_exactly_admittable_actions` | 隨機推導情境（10 個具名＋proptest） | status 的 action 集合 ＝ `projection::admit` 對 effective NextStep 接受的集合（含有 pending Ready 的情境；皆來自同一份 derived view） | status 建議 admission 必拒的 action | 共同 | — |

#1307 的定義為本規格自定（§0.5-14，待 owner 確認）。既有純 fixture（`c3_1306_mechanical_failure_not_blocked`、`c3_1338_restart_reconcile_has_exit`、`c3_1170_projected_action_is_admitted`）保留不改。

### 7.8 budget reserve／bind／settle 最小版（L1156–1163；Q-13）
全部寫入依 M1 狀態鏈 None→Estimate→Reserve→Bind→Usage*→Settle→Release（`crates/thala-domain/src/budget.rs` `ledger_apply`：None 只接 Estimate、Reserve 只接 Bind、Release 只接 Settle 且金額＝餘額；計畫 L1156–1161 亦以 estimate 開頭），每筆以 `ledger_apply` 驗證；**不改 M1 狀態機**（不新增 Reserve→Release 轉移）。
- Estimate＋Reserve：dispatch 同交易兩筆（`amount = estimated_units`）；`ledger_apply` 檢 Overspend。
- Bind：`launch_job` 同交易（交易內重驗 reservation 仍 open；已收帳則不寫，§5.4）。
- Settle＋Release：`harvest_job_result` 同交易，`settlement_key = "{job}:{attempt}:terminal"`、Settle `amount = estimated_units`、Release 0（真實 usage 留 M4，L2146）；reservation 已收帳則不寫。
- 被 supersede／close 的未 launch Ready 列：Bind(該 job) → Settle(amount 0, `settlement_key = "{job}:{attempt}:superseded"`) → Release(全額)（三筆皆合法轉移；`amount >= 0` 符合 0001 DDL）。
- `reservation_valid` ＝ ledger 有該 reservation 的 Reserve 且最後一筆為 Reserve（尚未 Bind、Settle、Release）。
- 提前 M4（L2146）的最小子集，理由：L964／L1066 要求 launch 前「budget reservation 有效」，不寫 reserve 則 `reservation_valid` 只能恆 true（假綠）。

| fixture | 期望 | 反例 | 平台 |
|---|---|---|---|
| F-B1 `s12_6_reserve_bind_settle_once_per_attempt` | 每個 launch 過的 attempt 恰一筆 Estimate、Reserve、Bind、Settle、Release；重複 harvest 不重複 settle；逐筆 `ledger_apply` Ok | 兩筆 settle；`InvalidTransition` | 共同 |
| F-B2 `s11_7_settled_reservation_refuses_relaunch` | 已 bind／settle／release 的 reservation 不得再 launch（`ReservationInvalid`） | 重 launch 已結算 job | 共同 |
| F-B3 `ledger_chain_dispatch_supersede_close_pass_ledger_apply` | 四條鏈（dispatch→supersede；dispatch→launch→harvest；dispatch→close；dispatch→supersede→競態 launch→harvest）逐筆以 `ledger_apply` 重放皆 Ok；`thala cancel` 對有 pending Ready 列的 claim 可結案 | close 交易因 `InvalidTransition` 中止 | 共同 |
| F-B4 `launch_after_supersede_does_not_bind_released_reservation` | supersede 已收帳後 daemon 的 `launch_job` 寫 runtime 欄、不寫 Bind、寫 `stale_attempt` 取消要求；之後 harvest 不寫帳 | Bind 寫在已 Release 的 reservation 上；launch 交易失敗使 process 停在 Ready | 共同 |

### 7.9 gate bootstrap 與 gate job（m2 §13.3 L1654；§8.2 L751–753；Q-12；Q-29）
- 定義檔：target base commit 下的 `.thala/gates/<id>.json`，內容為 `Gate` 的 serde（`deny_unknown_fields`；`id` 必須等於檔名主幹；含 M2 兩欄 `ship_required`、`implementation_paths`）。讀取一律經 git 物件（`list_tree_at`／`read_blob_at`），**不讀 worktree 檔**（候選不能自我降低標準，§8.2）；`Gate::validate`（含 m2-adv-05 canonical 路徑）。
- 寫入：`GateRecord{gate, source_commit: base, content_digest, created_seq}` → `insert_gate`（同 digest 冪等；同 (id, revision) 不同內容 → 拒並 diagnostic）。
- gate job：stage outputs 含 `StageOutput::Evidence{gate}` → `LaunchKind::Gate{gate: pinned identity, command: how_to_execute, required_environment}`；wrapper 以 §6.2.2 的保真前置在 worktree cwd 執行；不呼叫 harness、不 materialize skill 需求檢查（job HOME 仍建立）。
- `required_environment` 為資料：M3 只解讀 `KEY=VALUE` 行（加入 job env；不得覆寫 `PATH`、`HOME`、`CARGO_TARGET_DIR`）、`artifact-dir=<相對路徑>` 行與 `exec=<相對路徑>` 行（§7.4.2；m2 §13.3 L1651 要求的「安裝來源為 worktree」以 `exec=` 落地），其他文字原樣寫入 launch.json 供稽核。

| fixture | 期望 | 反例 | 平台 |
|---|---|---|---|
| F-G1 `s8_2_gate_bootstrap_reads_target_base_not_worktree` | candidate worktree 改 `.thala/gates/unit.json` 降低標準 → gates 表仍為 base 版本；`gate_self_modification` 觸發提問 | 寫入 candidate 版本 | 兩平台 |
| F-G2 `s8_2_gate_file_id_mismatch_rejected` | 檔名 `unit.json`、內容 id `lint` → 不寫入、diagnostic | 寫入 | 共同 |
| F-G3 `s8_2_gate_job_runs_command_without_harness` | gate stage launch | argv 為 shell＋gate 命令；fake harness 執行計數為 0；evidence verdict 依 exit | 呼叫 agent harness | 兩平台 |

### 7.10 git 操作接線（Resync、CreateCandidateRef、DeleteBranch、FormShipCandidate、Merge）
- Core 處置 `GitOperation` intent：`insert_git_operation` → `GitOperationPort::execute`（thala-git）→ `record_git_operation_result`；`OutcomeUnknown` → 下一 tick 依 M1 reconcile 規則對帳，不重送。git 操作在交易外執行（交易內不得 spawn）。
- Resync（m2 §13.3 L1655；m2-adv-08）：Core 在 intent 時預先指派 `child_candidate = "c-" + hex16(Digest::of(&(claim, source_commit, new_base)))`；thala-git 在同一次 `execute` 內建立 `refs/thala/candidates/<claim>/<child>`（ref 建立失敗 → 整個操作 Failed，不留無 ref 的子代）；store `record_git_operation_result` 同交易建子代並寫 `candidate_refs`（§5.3 放寬的 insert guard）。測試 `m2_adv_08_resync_child_ref_written_in_same_operation`（gc 後讀回）。
- Merge（Q-16）：**提交受測的 ship candidate 本身**（L741「merge git 操作綁 tested result」），不重新 merge：取 FormShipCandidate 已寫的 `refs/thala/ship/<claim>/<ship_candidate>` commit，驗其 tree ＝ `ShipCandidate.result_tree` 且第一個 parent ＝ `expected_target`（不符 → `Failed`，不更新 ref），再 `update_ref_cas(refs/heads/<target>, <該 commit>, expected_target)`（`git update-ref <ref> <new> <old>`，L1070「受保護 ref update 或等價做法」）。成功回傳並經 `record_git_operation_result` 保存 M1 `MergeReceipt{commit, tree, strategy_used}`（`crates/thala-domain/src/git_operation.rs:32`），連同 operation id 與 expected old tip（L1072）。CAS 失敗 → 既有 `GitOperationFailure::ExpectedTargetMismatch{actual}` → 推導依 M1／M2 規則重新 Resync。P4 conflict resolution 路徑因此合入的就是受測的解衝突 tree，不會重做 merge 而衝突或得到不同 tree。
- Merge 對帳（V8；L703「實際結果與受測結果一致」、L1072 兩步對帳）：Core 以 live `GitHistoryPort` 跑 M1 `reconcile_merge`（`git_operation.rs:147`）——涵蓋「合入後、讀回前 target 再前進」與「合入成功但回應或 SQLite 紀錄遺失（`OutcomeUnknown`）」兩情境；只服務單一 claim，多 claim 併發 merge queue 屬 M4（L2152）。測試 `v8_r1_live_target_advances_after_local_merge_still_done`、`v8_r2_live_receipt_lost_recovered_without_remerge`（以 `CrashPoint::GitAfterRefUpdateBeforeResult` 讓 SQLite 無結果，下一 tick 以 receipt 規則讀回、不重做 merge）、`v8_live_conflict_resolved_ship_tree_is_what_gets_merged`。
- `CreatePullRequest`／`CloseIssue`／`Archive`：仍回 `Failed{ProviderRejected{code:"m2-not-implemented"}}`（Q-16、Q-37）。Archive 的子代 ref（m2-adv-08 後半）隨 Archive live 再推。
- crash 切點：`CrashPoint::GitAfterRefUpdateBeforeResult`（K7）。

---

## 8. agent discovery 與 fallback

### 8.1 範圍與時機（L1004–1018、L2100、L2124；Q-01）
- M3：每個 agent 介面的 `discover()` 回六欄（`DiscoveryRecord`）；daemon 啟動時盤點一次；每次 launch 前重讀該 harness 的免費額度（L1543）；`thala status` 觸發一次即時 discover（§8.7）；真實 job 結果回寫（§8.5）。
- M4：容器內定期刷新、pi（L1012、L2142、L2144）。

### 8.2 三 harness 命令表（`harness/<name>.json`；計畫未定義，§22 L2766、§22.5 L2822；Q-22）
命令字串為資料，可改不改碼；adapter 只執行表內 argv（白名單）。表外一律拒絕 spawn。初版只確定 `--version`，其餘欄位為「待 owner 提供」（dogfood 前置，§14.5）。

| harness | 執行檔（可注入 env） | Version | LoginStatus | FreeQuota | `models`／`model_aliases` | identity_pointer | skill 交付／usage 回報 | credential_files |
|---|---|---|---|---|---|---|---|---|
| codex | `THALA_CODEX_BIN`（預設 `codex`） | `["--version"]` | 待 owner（空 → `LoginState::Unknown` → 視同可用、標「登入未知」，§8.4） | 待 owner（空 → `quota_readable=false`） | 待 owner（宣告清單；未經真實 job 觀測 → status「未驗證」） | 待 owner（空 → 看似成功的 job ContractViolation） | 待 owner（初版 `Unknown`／`false` → 有 required skill 的 stage 不合格） | 待 owner（空 → harness 在 job HOME 無登入資料） |
| claude | `THALA_CLAUDE_BIN`（預設 `claude`） | `["--version"]` | 待 owner | 待 owner | 待 owner | 待 owner | 待 owner | 待 owner |
| agy | `THALA_AGY_BIN`（無預設：計畫未定義 → `cli_present=false`） | 待 owner | 待 owner | 待 owner | 待 owner | 待 owner | 待 owner | 待 owner |

規則（fail-closed、不猜）：
- 執行檔不存在 → `cli_present=false`，其餘欄 unknown／空 → `decide_availability` = `UnavailableDoctor`。
- 命令 exit≠0 或輸出不可解析 → 該欄 None／Unknown／false；不由其他欄推測。
- 每條命令 timeout 10 s；逾時視同失敗。
- 子程序環境：`env_clear` 後只帶 `PATH`、（Windows）`SystemRoot`／`TEMP`、設定檔明列的鍵；`HOME` 取 `RuntimePaths.credential_source_home`（production 為使用者 HOME 以讀登入狀態；測試為 temp HOME）。
- 設定驗證（載入時的靜態檢查 `harness_table_free_commands_valid`；不通過 → 拒絕載入該表並記 doctor `AgentUnavailable`）：(1) `launch_argv` 必含 `{model}`、佔位符只允許六種（F-C5-5）；(2) 免費命令（Version／LoginStatus／FreeQuota）不得含任何佔位符；(3) 免費命令的 argv 不得含 `launch_argv` 中任何非佔位符的 token（例：codex 的 `exec`、claude 的 `-p`／`--print`）；(4) 每個 harness 在程式碼內寫死一份已知付費旗標／子命令黑名單（初版：codex `exec`、`e`；claude `-p`、`--print`、`--prompt`；agy 待 owner），命中即拒；(5) 免費命令的每個參數必須符合 `^-{1,2}[A-Za-z0-9][A-Za-z0-9_-]*(=[A-Za-z0-9._/-]+)?$` 或屬白名單子命令詞（`login`、`status`、`auth`、`whoami`、`usage`、`limits`、`version`），不得含自由文字（例：寫死的 `"ping"`、`hi` 一律拒絕）。這些規則把「表內命令是否付費」由 owner 斷言加上機械防線，但仍不能證明真實 CLI 的免費命令不計費（§8.3 第 4 點）。

### 8.3 零付費證明（L1014、L1557 #1312、E3）
1. 型別：`DiscoverySignalKind`／`HarnessCommandKind` 沒有任何送 prompt 的變體；`discover()` 簽名只拿得到 `HarnessCommandTable`＋`CommandRunPort`。
2. 模組：`launch_argv` 與 discover 分屬不同函式，lint `discover_cannot_reach_launch_command_builder`（§2.4）。
3. 執行：fake harness 記錄每次被呼叫的 argv 到 `<temp>/argv.log`；測試斷言 discover 期間的 argv 集合 ⊆ 命令表，且付費計數（收到 prompt 檔或 launch 旗標的次數）＝0。
4. 真實 harness：owner 對每條命令的「免費」宣告負責（設定檔是 owner 的斷言；計畫未定義機械證明真實 CLI 不計費的方法，Q-22）；§8.2 的靜態檢查擋下「表內命令本身送 prompt」這類出貨資料錯誤，避免 F-Z1 對錯誤命令表同義反覆地通過（argv ⊆ 表、fake 不計費）。

| fixture | 輸入 | 期望 | 反例 | 平台 |
|---|---|---|---|---|
| F-Z1 `s11_12_zero_paid_calls_argv_subset_of_command_table` | 三 harness 的 fake CLI；跑啟動盤點＋10 次 launch 前重讀＋`thala status` | argv.log ⊆ 表；付費計數 0 | 任何 argv 不在表內；出現 prompt 檔參數 | 兩平台 |
| F-Z2 `s11_12_table_outside_command_refused` | 測試以 `CommandRunPort` 直接要求表外 argv | adapter 回錯、不 spawn | spawn | 共同 |
| F-Z3 `s11_12_shipped_harness_tables_free_commands_disjoint_from_launch` | 掃描 repo 內 `crates/thala-daemon/harness/*.json` 全部出貨表；另以反例表（LoginStatus 寫成 `["exec","ping"]`、`["-p","hi"]`、含 `{prompt}`、含自由文字參數） | 出貨表全部通過靜態檢查；四個反例全部被拒、doctor 列出 | 寫死字面 prompt 的免費命令被載入 | 共同 |

### 8.4 可用性判定（§17.2 L1541–1557；單一張表；G15）
- `availability_inputs(record, subscription, model, quota)` → `SubscriptionAvailability` → 既有 `decide_availability`。daemon／Core／CLI 不得有第二套門檻（lint：`crates/thala-daemon/src` 不得出現 `< 10`／`<10` 與自訂可用性 enum；`s17_2_discovery_and_fallback_share_one_table`）。
- `credential_ok = cli_present && login != LoggedOut`（計畫 §17.2：L1553 只把「未登入、憑證失效、CLI 不存在」列為不可用；L1557「unknown 視為可用」；L1539「真實 job 的結果是免費訊號，也是最終裁判」；§0.5-22）：`Unknown`（無 LoginStatus 命令或輸出不可解析）視同可用，經 `decide_availability` 得 Available／AvailableQuotaUnknown，status label 為「登入未知」；真實 job 回 `AuthRequired` → `quota_after_job` 寫該 harness `login = LoggedOut` → 下一輪 `UnavailableDoctor`＋doctor `AgentUnavailable`；真實 job 成功 → signals 加 `RealJobResult`（login 仍為 Unknown 時 status 標「登入未知，最近一次真實 job 成功」）。合成稿 G15 的 fail-closed 版本會形成死鎖（Unknown 不派工 → 永遠得不到真實 job 訊號），已撤回；若 owner 仍裁定 fail-closed，須同時刪除「真實 job 可修正 Unknown」的說法（Q-22）。fake CLI 全綠仍不代表真實 harness 可用（§14.4）。
- 空集合（無任何 Available／AvailableQuotaUnknown 的合格 agent＋model）→ `Blocked{NoEligibleAgentModel}`（M3 不接 pi，§0.5-15）。

| fixture（§17.2 八列） | fake 狀態 | 期望 `AvailabilityDecision`／下一步 | 反例 | 平台 |
|---|---|---|---|---|
| F-A1 `s17_2_weekly_known_ge_10_available` | weekly 42% | Available；依 P2 順序選 | 跳過 | 共同 |
| F-A2 `s17_2_weekly_lt_10_skips_to_next_subscription` | weekly 9% | SkipToNext；ReadyJob 用下一訂閱 | 仍派此訂閱 | 共同 |
| F-A3 `s17_2_unknown_quota_is_available_quota_unknown` | 已登入、FreeQuota 命令缺 | AvailableQuotaUnknown；status 標「額度未知」；真實 job 回 quota 錯 → 下輪 SkipToNext | 判不可用；或猜 100% | 共同 |
| F-A4 `s17_2_five_hour_exhausted_temporarily_unavailable` | 5h 耗盡 | TemporarilyUnavailable；不原地等，跳下一訂閱 | 原地等 | 共同 |
| F-A5 `s17_2_rpm_limit_only_waits` | retry_after 30 | WaitingOnly；下一步 `Waiting(RateLimitRetryAfter)`；不換訂閱 | 換訂閱 | 共同 |
| F-A6 `s17_2_logged_out_unavailable_doctor` | LoginStatus 回未登入 | UnavailableDoctor；doctor `AgentUnavailable` | 可用 | 共同 |
| F-A6b `s17_2_unknown_login_resolved_by_real_job_result` | 無 LoginStatus 命令（login Unknown）；第一個真實 job 回 AuthRequired；另一案第一個 job 成功 | 初始 AvailableQuotaUnknown／Available、label「登入未知」、可派工；前案 job 後寫 LoggedOut → UnavailableDoctor、doctor `AgentUnavailable`、改派他訂閱；後案 signals 含 `RealJobResult`、持續可派 | Unknown 恆不派工（死鎖）；AuthRequired 後仍派同訂閱 | 共同 |
| F-A7 `s17_2_missing_cli_unavailable_doctor_other_harness_continues` | codex 執行檔不存在 | codex UnavailableDoctor；claude 的 claim 照常派（C6 最小） | Core crash；全部停派 | 兩平台 |
| F-A8 `s17_2_empty_set_blocks_without_pi_in_m3` | 全部不可用 | `Blocked{NoEligibleAgentModel}`；不出現任何 pi 路徑 | 走 pi | 共同 |

### 8.5 真實 job 結果回寫（L1539、L1547）
harvest 得到下列結果時，Core 同交易寫新 snapshot（`quota_after_job`；只寫有變化者）：`WeeklyQuotaExhausted` → Quota（weekly 0）；`WeeklyQuotaLow` → Quota（weekly 9，表示 <10%）；`FiveHourExhausted` 標記 → Quota（`five_hour_exhausted=true`）；`RateLimited` → Quota（retry_after）；`Auth` → AgentCapability（該 harness `login = LoggedOut`）。成功的真實 job → 該 harness 的 `signals` 加 `RealJobResult`。

| fixture | 期望 | 反例 | 平台 |
|---|---|---|---|
| F-A9 `s17_2_real_job_quota_error_marks_exhausted` | quota unknown → job 回 WeeklyQuotaExhausted → 新 Quota snapshot → 下一 ReadyJob 換訂閱 | 繼續派同訂閱 | 共同 |
| F-A10 `s11_12_credential_removed_reflected_on_rediscover`（E9） | fake 登入翻轉為未登入 → `thala status` 再 discover → 該 agent 標不可用 | 仍顯示可用 | 兩平台 |

### 8.6 skill 支援與 eligibility（L807）
stage 有 required skills（名稱或 digest）且該 harness `skill_support != MaterializedDirectory` → `agent_model_eligible = false`（不派給它）；`Unknown` 同樣不合格（fail-closed）。同理，命令表 `skill_usage_reporting == false`（harness 無法回報實際使用的 skill）也不合格（§9.6.1 L858「每個 job 都有實際 skill 使用紀錄」；§0.5-28、Q-44 暫定）。全部 harness 都不合格 → `Blocked{NoEligibleAgentModel}`。gate job 不檢查 skill 支援。測試 `s9_1_discover_skill_support_gates_eligibility`、`s9_6_unreported_usage_harness_ineligible_for_required_skill_stage`。

### 8.7 status 一致性（E3）
- `thala status`：(1) CLI 程序以同一份 adapter 程式碼跑一次 discover（零付費命令）並經 `insert_snapshot_if_changed` 寫 snapshot（有變化才寫）；(2) 再以 monitor 查詢 `Status`＋`RuntimeStatus` 讀投影（L1420：查詢本身只讀 SQLite）。兩步分開，查詢內不 discover（G19）。
- `RuntimeStatusView.agents` 的每一列 ＝ 以最新 snapshot 對每個 (subscription, agent＋model) 經 `availability_inputs`→`decide_availability` 的結果與固定文字 label；manager 在同一狀態下只會派 label 為「可用」「額度未知」或「登入未知」的 agent＋model。model 清單只來自命令表宣告（L1014 不含 model 清單命令，§0.5-23），因此每列另帶 `verified`：該 model 曾在此 harness 的真實 job 中被觀測（Applied 且 resolved＝選定）才為 true，否則 status 顯示「未驗證」——L1018／E3 的「與實際可用性一致」以此誠實呈現，不把設定斷言當觀測（`s11_12_declared_model_without_observation_is_labelled_unverified`）。
- fixture `s11_12_status_agents_equal_availability_table`：七種 fake 狀態（正常／未登入／缺 CLI／5h 耗盡／weekly 9%／quota 未知／限流）× 三 harness，status 列出的 agent／model 與 label 逐列等於同一真值表，且同一狀態下派工結果與 label 一致；`s11_12_discover_reports_six_fields_per_harness` 逐欄比對 fake 真值。

---

## 9. skill 掃描／驗證／digest／materialization／used_skills

### 9.1 掃描根目錄與時機（L835–838；Q-02）
- skills root 由 `RuntimePaths.skills_root` 注入（production 預設 `$HOME/.agents/skills`，只在 bin main 解析；測試一律 temp 目錄，lint `daemon_reads_env_only_in_bin_main`）。
- 時機與執行者（§0.5-24）：**Core 是唯一掃描者**，於 Core 啟動時與**每個 tick 推導前**各一次（新 job 的 `InputManifest.skill_list_digest` 在推導時取最新 SkillList snapshot（m1 L1442），jobs 綁定欄不可變（`jobs_binding_immutable`），所以掃描必須在推導之前才能讓「下一個 job」看見新 skill）。這偏離計畫 L835「daemon 啟動時與定期掃描」的執行者，並提前 M4 L2142 的 skill 定期刷新（Q-02）。daemon 不掃描，只在 launch 時做 pinned 清單與快取存在性重查與 materialization（§6.3、§9.4）。多 UID 模式下 `skills_root` 與 `skill_cache_root` 必須對 Core UID 可讀（快取由 Core UID 寫、daemon（root）讀）；啟動檢查不符 → doctor `SkillInvalid`（detail「skills 目錄無法讀取」）。
- digest 未變不寫新 snapshot（`scanned_seq` 不進 digest，`crates/thala-domain/src/skill.rs:31–35`）。以 (相對路徑, 大小, mtime, ctime) 樹快取只在任一檔改變時重算該 skill digest，**只作加速**：每 60 個 tick（可注入）不論快取一律全量重算一次，以涵蓋保留 mtime 的修改（`cp -p`、`touch -r`）；不改 digest 規則。不做 filesystem watch（L2840）。

### 9.2 manifest 最小格式與 digest 範圍（§22.6 L2834；計畫未定義，待 owner）
- entry＝skills root 的直接子項（目錄或指向目錄的 symlink）；必有 `SKILL.md`，YAML frontmatter `name:`、`description:` 為名稱與說明來源（只解析單行字串值）。
- 驗證（每條 → `SkillInvalidReason`）：缺 SKILL.md；frontmatter 缺 name／description；frontmatter name ≠ 目錄名（**逐 byte、大小寫敏感**，兩平台一致）；懸空 symlink；symlink 目標在 skills root 外（初版判 Invalid，待 owner）；讀取失敗。
- digest 範圍：整個目錄樹的一般檔（相對路徑 `/` 分隔、NFC、排序；跟隨 symlink 取內容不取連結字串），排除 `.git/`、`__pycache__/`、`*.pyc`、`.DS_Store`（排除在掃描時套用：被排除的檔不進 `SkillDirectoryFacts.files`，也永不被複製進快取或 job HOME，§9.4）；`skill_content_digest = Digest::of(&files)`，每檔 digest 為檔案 bytes 的 SHA-256（沿 `crates/thala-domain/src/digest.rs` 既有雜湊）。理由：canonical store 多數 skill 含 scripts／tests，只 hash SKILL.md 會讓腳本漂移不改 digest，違 §9.1「content digest」。
- 整份清單 digest 沿 domain 既有 `list_digest()`（name 排序、canonical JSON、含 Invalid 項），規格不另定。

### 9.3 掃描結果與對外回報（L836、L856）
- 掃描器對每個子項產 `SkillDirectoryFacts` → `validate_skill_directory` → `SkillListSnapshot`。Invalid 項進清單（不靜默吞掉）、不進 `valid_digests()`（不污染有效清單）。
- status `skills` 區塊列 valid（名稱、digest）與 invalid（名稱、固定文字理由）；doctor `SkillInvalid` 同。理由文字不含路徑（R-21）。

### 9.4 內容定址快取、per-job HOME materialization 與執行後重算（§9.1 L804–805；§9.4 L822–825；G14；B-S；Q-27）
- 掃描到 digest 變化的 Valid skill 時，**只複製 `SkillDirectoryFacts.files` 列出的檔**到 `<skill_cache_root>/.tmp-<nonce>/`，以 tmp 內容**重算** digest d′，再 rename 為 `<skill_cache_root>/<d′>/`；snapshot 一律使用 d′（若 d′ ≠ 掃描時的 digest，代表 canonical 檔案在兩步之間被改，本 tick 以 d′ 為準、下一 tick 重掃）。快取是 immutable snapshot，canonical store 之後的修改不影響它。目標目錄已存在時不跳過驗證：使用前（materialization 時）抽驗其內容 digest，不符 → 搬到隔離目錄並自 canonical 重建（重建後仍不符 → `PinnedSnapshotMissing`），避免快取永久中毒。
- launch：建 job HOME `<job_home_root>/<job_id>@<attempt>/`（owner＝job UID，0700）；自快取把 pinned 清單的**全部 Valid skill** 複製到 `<job_home>/.agents/skills/<name>/`（兩平台一律複製、不建 symlink，以免 symlink 成為 authority；只複製快取中 digest 涵蓋的檔），複製後重算 digest，逐一比對 pinned entry digest → `MaterializationReceipt{all_match}`；`all_match=false` → 不 launch（`PinnedSnapshotMissing`）。materialized 目錄對 job 唯讀：UID 分離模式 owner＝root、目錄 0555／檔案 0444；同 UID 模式 chmod 同值（job 可改回，但會被執行後重算發現）。job env 設 `PYTHONDONTWRITEBYTECODE=1`，避免合法執行在 skill 目錄寫 `.pyc` 造成誤報。materialized 的 (name, digest) 寫入 `LaunchRecord.materialized_skills`。`HOME`／`USERPROFILE` 指向 job HOME，使 harness 依 `~/.agents/skills` 慣例（§21 L2588）只看得到 snapshot。
- 憑證：只複製 harness 命令表 `credential_files` 列出的檔（來源 `credential_source_home`，可注入；目的 job HOME 相同相對路徑；0600、owner＝job UID）；未列出者不複製。job HOME 另寫 `.gitconfig`（`job_git_identity`、`commit.gpgsign=false`），job 的 git 不使用真實使用者設定。提前 M4 L2148 的最小版（只複製清單、不做 scope 最小化），理由見 Q-27。
- adapter 以 harness 專屬方式把 job HOME 內的 skills 交給 harness（`launch_argv` 的 `{skills}`／`{home}`）；required skills 的「強制載入」（L842）由 adapter 在 prompt 檔首段列出 required skill 名稱並要求載入（機制計畫未定義，待 owner）。
- 執行後（wrapper 父層、tree 已空）：對 job HOME 內每個 materialized skill 目錄**全量列舉、不套用排除清單**（`O_NOFOLLOW`；遇 symlink、擁有者不符或多出任何檔即記為不等）重算 digest → `TerminalRecord.skills_after`；與 `materialized_skills` 不等 → `Failed(InputMutation)`（§7.4.1 第 6 列）。
- **L823 的證明範圍**：M3 證明「送入 harness 前的內容＝pinned snapshot，且 job 期間未被改動」；「harness 實際讀到的就是這些內容、且真的使用了哪些」只能以 adapter 解析的回報表達（§9.6），更強的機制（harness callback、skill wrapper）留後續（§14.4）。同 UID 模式下 job 可以絕對路徑讀取真實 HOME，HOME 隔離只在 UID 分離模式成立（§6.9）。

| fixture | 輸入 | 期望 | 反例 | 平台 |
|---|---|---|---|---|
| F-S1 `s9_6_1_status_skill_list_equals_directory`（E4-1） | temp root：3 Valid＋4 Invalid（缺 SKILL.md、缺 name、名稱不一致、懸空 symlink） | status 列 7 筆；validation 與理由正確；顯示 digest＝`list_digest()` | 漏列 Invalid；Invalid 進 valid_digests | 兩平台（Windows 無 symlink 權限時以目標不存在的 junction 代替並記錄） |
| F-S2 `s9_6_1_new_skill_visible_to_next_job_without_restart`（E4-2） | daemon／Core 執行中新增 skill 目錄 | 下一 tick 新 snapshot；下一個 ReadyJob 的 `skill_list_digest` 為新值且含新 entry；已 launch 的 job input 不變；pending Ready 列被 supersede（§7.2.2） | 需重啟才見；既有 job 被改寫 | 兩平台 |
| F-S3 `s9_4_materialized_bytes_match_pinned_digest_and_survive_store_update` | 掃描後、launch 前修改 canonical skill 的 SKILL.md | launch 用快取內容；materialized digest＝pinned；canonical 新內容只在下一 tick 形成新 digest | 送進 harness 的是修改後內容（TOCTOU） | 兩平台 |
| F-S4 `s9_6_1_broken_skill_reported_not_swallowed`（E4-3） | required skill 被改壞 | 清單標 Invalid；推導 `Blocked{RequiredSkillInvalid}`；status／doctor 印理由 | 靜默丟掉；仍以舊 digest 派工而不報 | 共同 |
| F-S5 `s9_4_cache_missing_refuses_launch` | 刪除快取中某 pinned digest 目錄 | `PinnedSnapshotMissing`，不 launch | 改讀 canonical latest | 共同 |
| F-S6 `s9_6_1_every_job_records_list_digest_and_used_skills`（E4-4） | fake harness 回報使用 2 個 skill；另一 harness `skill_usage_reported=false` | `job_results.used_skills_json` 為 2 筆且 ∈ materialized；另一 job 為空且可由 terminal.json 區分「無法回報」；`jobs.skill_list_digest` 可 `load_skill_list_by_digest` 讀回 | 回報清單外的 skill 被接受 | 共同 |
| F-S7 `s9_6_rescan_without_change_writes_no_snapshot` | 連續 5 tick 無變化 | snapshots 表 skill_list 列數不變 | 每 tick 一列 | 共同 |
| F-S8 `s9_6_scan_root_is_injected_never_real_home` | 設 `HOME` 指向含「毒 skill」的目錄、`skills_root` 指向 temp | 清單只含 temp 內容 | 讀到 HOME 下的 skill | 共同 |
| F-S9 `s9_4_skill_mutated_during_job_is_input_mutation` | fake harness 執行中改寫 job HOME 內某 skill 的檔案 | `skills_after` 不等 → `Failed(InputMutation)`；evidence／candidate 不接受 | Completed | 兩平台 |
| F-S10 `s9_4_job_home_contains_only_listed_credentials` | 命令表 `credential_files` 列一檔；credential_source_home 另有兩檔 | job HOME 只有被列出的一檔且 0600；不含另兩檔 | 整個 HOME 被複製 | 共同 |
| F-S11 `s9_4_excluded_files_never_materialized` | canonical skill 含 `__pycache__/x.cpython-312.pyc`（unchecked-hash）與 `.git/` | 快取與 job HOME 都不含這些檔；pinned digest 不變；執行中若出現新 `.pyc`（全量列舉）→ `InputMutation` | 被排除的 .pyc 被帶進 job HOME 且 digest 仍相符 | 共同 |
| F-S12 `s9_4_cache_entry_content_matches_its_digest` | 掃描後、複製前修改 canonical 檔；另一案手動改壞既有快取目錄內容 | 前者快取目錄名＝tmp 內容重算的 digest；後者 materialization 抽驗不符 → 隔離並重建，不永久 `PinnedSnapshotMissing` | 快取內容與目錄名不一致且永不修復 | 共同 |
| F-S13 `s9_6_required_skill_omitted_is_contract_violation` | stage 有 required skill；harness `skill_usage_reported=true` 但回報不含該 skill | `Failed(ContractViolation)`；evidence 不接受 | 只記 diagnostic 而 Applied | 共同 |
| F-S14 `s9_6_unreported_usage_harness_ineligible_for_required_skill_stage` | 命令表 `skill_usage_reporting=false` 的 harness；stage 有 required skill | `agent_model_eligible=false`、不派給它；全部不合格 → `Blocked{NoEligibleAgentModel}` | 派給無法回報使用紀錄的 harness，E4 第四項空過 | 共同 |

### 9.5 m3-todo-03：明確 pin 移除的精確判定
`stage_required_skill_digests_with_adopted(stage, latest, adopted)`：stage 的 digest d 若在 `adopted` 中對應某個 stage 宣告的名稱（即 d 是當時名稱解析的結果）→ 以名稱改用 latest 解析並退休 d；否則 d 是真正的明確 pin：仍在 latest → 保留；不在 → 保留於 manifest 使 `InputManifest::new` 回 `RequiredSkillMissing`（fail-closed）。測試：`s9_m3_explicit_pin_removed_fails_closed`、`s9_m3_name_resolution_retires_old_digest_with_adopted_list`、`s9_m3_without_adopted_list_matches_m2_behavior`（property）。

### 9.6 used_skills 的機械記錄（§22.6 L2838；計畫未定義）
- 來源：adapter `collect()` 從 harness 輸出解析（harness 不支援 → `skill_usage_reported=false`、空清單）。
- 驗證：每筆 (name, digest) 必須 ∈ 該 job 的 `materialized_skills`；違反 → `Failed(OutputInvalid)`（§7.4.1 第 11 列）。digest 永遠以 materialized 清單為準，不採信 LLM 自報的 hash。
- 持久化：沿 `job_results.used_skills_json`；`JobSkillUsage` 維持 domain 投影型別（不落表）；`naming.rs` 對 `JobSkillUsage` 的 SQLite 位置標註更正（§13.2）。
- required skill 未出現在 used_skills（harness 能回報時）：`Failed(ContractViolation)`（§7.4.1 第 12 列；L842「required skill 不能省略」；計畫未定義後果，暫定 fail-closed，Q-44）。harness 不能回報 → 依 §8.6 不得承擔有 required skill 的 stage，因此 E4 第四項（L858）不會因「無法回報」而空過。M3 出關報告逐 harness 標示 E4 第四項是否在真實 harness 成立；fake harness 綠燈不代表真實 harness 滿足 L858。

### 9.7 canonical skills 補齊（§9.2 L809–813；E8；Q-14）
- 七項：OpenSpec-oriented workflow、Superpowers-equivalent 規劃／實作能力、paulsha-conventions、Thala usage、adversarial review、preflight-ci、JEV／System One access。內容在 repo 外（canonical skills store），不是本 repo 的程式交付。
- repo 內交付：`crates/thala-daemon/tests/fixtures/canonical-skills/`（七個最小合法 skill 目錄，內容為 contract 骨架）＋`canonical-skills.json`（名稱、預期 validation＝Valid、清單 digest pin）。測試 `s9_2_canonical_skill_fixture_list_valid_and_digest_pinned`：掃描該 fixture 得 7 筆 Valid、清單 digest 與檔中 pin 值相等。
- 真實 canonical store 的對照由 owner 以 `thala status` 人工確認並記錄於 M3 出關報告；測試不讀真實 `$HOME`。交付形式待 owner 裁決（§0.5-2）。

---

## 10. worktree live 生命週期、CLI 與端到端劇本

### 10.1 兩階段登記（§17F.2 L1677–1683；m2 §13.3 L1653）
1. daemon launch 前：`worktree_intent_for(job, stage, claim, ship_candidate, worktree_root)`（**五參數**；§13.6）→ `insert_worktree_intent`（寫 `intended`）。〔`CrashPoint::WorktreeAfterIntent`（K1）〕
2. `git worktree add`：builder → `-b thala/<claim>/<stage>/<attempt> <path> <candidate base>`；唯讀（CurrentCandidate 輸入）→ `--detach <path> <candidate commit>`；ShipCandidate 輸入 → `--detach <path> <temp_ref>`。〔`CrashPoint::WorktreeAfterAdd`（K2）〕
3. `append_worktree_event(Created)`。worktree 目錄 chown 給 job UID（UID 分離模式）；之後 thala 端對它的 git 呼叫一律帶 §6.9.4 的 `safe.directory`／hooksPath 參數（git ≥ 2.35.2 對擁有者 ≠ euid 的 repo 報 dubious ownership）。daemon 以 root 執行 `git worktree add` 時同樣帶這些參數（CI 以 sudo 跑時 `SUDO_UID` 會遮蔽此問題，測試須清除 `SUDO_UID`，F-U8）。
4. **`git worktree add` 非 crash 失敗**（G12）：Created 前不可寫 `CleanupFailed`（M2 狀態機），故 intent 保留；目錄若部分存在 → 搬隔離目錄；`record_launch_refusals`（hint `launch_refused`）、`Diagnostic::ResourcePolicy`（既有變體，對外字串「worktree 建立失敗」）、doctor `WorktreeAddFailed`；job 列維持 Ready（不合成假結果、不新增 `BlockedReason` 變體）；daemon 下一輪重試補完同一 intent（K1 規則，同一 attempt 不能再登記第二個 intent，m2 `worktrees` UNIQUE(job_id, attempt)），連續 3 次失敗後停止重試並維持 doctor，主 agent 可 `thala cancel`。

| fixture | 輸入 | 期望 | 反例 | 平台 |
|---|---|---|---|---|
| F-W5 `s17f_2_worktree_add_failure_keeps_job_ready_and_reports_doctor` | 讓 `worktree add` 失敗（目標路徑被一般檔佔用） | intent 保留、無 Created；job 仍 Ready；doctor `WorktreeAddFailed`；`thala cancel` 可結案且 Cleanup Zero | 合成假結果；寫 CleanupFailed；intent 被回收後同 attempt 卡死 | 兩平台 |

### 10.2 刪除四條件的 live 供給（§17F.4 L1697–1699；m2-adv-07／16；G11）
Core 以 `load_claim_facts_with_runtime` 載 facts → `worktree_condition_with_exit(facts, record)`：
- (1) process tree 已退出：`liveness == Impossible` **或** `facts.exited_process_trees` 含該 job（daemon 以 PID＋start time＋nonce＋tree 已空確認，§6.6；或 instance 改變後經 probe 確認；或 confirm-absent）。退出依據為 `manual_recovery` 時，刪除序列改為「搬隔離目錄＋`git worktree prune`」而非 `git worktree remove`（L1699 要求的機械確認不存在，§6.7.2）。
- (2) `jobs.terminal_collected`。
- (3) 依 m2-adv-07：已接受 candidate → 必有未回收的 candidate ref；無 accepted candidate 的產出 → `CandidateNotRetained`；唯讀 job 恆 true。
- (4) 無 current job 的 candidate／ship 輸入（含 ship source）與 child ChildOutput 指向該 job 產出。

刪除序列：`worktree_cleanup == Delete` → 確認 `CreateCandidateRef` 結果已寫回（trigger `worktree_events_deleted_requires_preserved` 強制）〔K9：ref 已寫回、deleted 事件前〕→ `append_worktree_event(Deleted)`（同交易 `deleted_seq`）〔K10：deleted 事件後、remove 前〕→ `git worktree remove --force <path>` → builder 分支 `DeleteBranch`（CAS）。remove 失敗 → `record_worktree_cleanup_failed`（`CleanupFailed{reason}`）、doctor（L1705），目錄留待下一輪。property `s17f_4_condition_with_exit_matches_m2_on_234`（(2)(3)(4) 與 `worktree_condition` 逐欄相同；`exited_process_trees` 空時整體相同）；store 測試 `s17f_4_live_condition_one_from_daemon_exit_record`。

### 10.3 啟動對帳與 prune（§17F.4 L1697、L1703）
daemon 啟動與每輪 `worktree_reconcile`：
1. `git worktree list --porcelain -z` ∪ `worktree_root` 目錄掃描 vs SQLite 登記。
2. 每個 intent：`classify_directory` → 補 Created；**目錄不存在時先依 K1 規則補做 `git worktree add`**，失敗才採用回收（Deleted）結論（m2 domain 函式不改，daemon 層先補完，§13.6）。
3. Deleted 但目錄仍在（K10 後 crash）→ 重做 `git worktree remove`。
4. 無 intent 的目錄（不是 thala 建的）→ 搬到 `<isolation_root>/<unix>-<basename>/`、`classify_worktree_directory` 寫 `worktree_not_registered` hint、doctor `WorktreeIsolated`；**不刪**。
5. `git worktree prune`（清失效 metadata）；失敗 → doctor。

測試 `s17f_2_unregistered_directory_isolated_not_deleted_live`。

### 10.4 E7：builder 換 branch／另開未登記 worktree（L1036–1038、L1681、L2132）
`workspace_violation(launch, check, registered_worktrees)`（純函式，agent.rs）：
- builder job 且 `check.head_branch != check.registered_branch` → `BranchMutation`。
- `check.worktrees_after − launch.worktrees_before` 含任何不在 `registered_worktrees`（Core 收取時由 SQLite 登記集合傳入）的路徑 → `BranchMutation`；同一 repo 有重疊執行窗的多個 builder job 時，全部標記（fail-closed；Q-34）。
- `check.seed_digests_after != launch.seed_digests` → `InputMutation`（seed 範圍含 seed／control metadata 檔，以及共用 `.git` 的 `config`、`hooks/`、`info/` 三處，§6.9.4 第 3 點）。
- 越過 allowed mutation scope 沿 M2 `CandidateChecks.within_allowed_scope`（candidate 接受時檢查），不重做。
- 未登記 worktree 目錄同時依 §10.3 第 4 步搬隔離目錄。
- recovery 依 M1：`BranchMutation`／`InputMutation` → Semantic（不重試同 attempt、不自動改派、不接受 candidate／evidence）。agent 輸出的 commit 不自動成為 accepted candidate（L1038）。
- 觀測由 wrapper fork 的 Core UID 量測子程序在 tree 已空後以隔離 git＋plumbing 執行（`WorkspaceCheckFacts`；§6.9.4），job 無法改寫觀測結果（UID 分離模式）。

| fixture | 輸入（fake harness 動作） | 期望 | 反例 | 平台 |
|---|---|---|---|---|
| F-W1 `e7_builder_branch_switch_is_branch_mutation` | builder 在 worktree 內 `git checkout -b other` | `Failed(BranchMutation)`；candidate 不接受 | 以 other 上的 commit 形成 candidate | 兩平台 |
| F-W2 `e7_builder_unregistered_worktree_is_branch_mutation_and_isolated` | builder 執行 `git worktree add ../x` | `BranchMutation`；`../x` 搬隔離目錄、doctor 列出、未刪 | 靜默保留或直接刪 | 兩平台 |
| F-W3 `e7_builder_seed_metadata_edit_is_input_mutation` | builder 修改 seed 檔 | `InputMutation` | Completed | 共同 |
| F-W4 `e7_readonly_job_detached_head_is_not_violation` | reviewer job（detached HEAD）正常結束 | 無違規 | 誤判 BranchMutation | 共同 |

### 10.5 crash injection：十一個切點（L1701；§0.5-12；Q-17；G3）

機制：`crash_point(CrashPoint)`（`test-support` feature）在 `THALA_TEST_CRASH_AT=<serde 名>` 時呼叫 `std::process::abort()`（不跑 destructor、不 flush——效果等同 SIGKILL，兩平台一致）；外部真 kill（SIGKILL／TerminateProcess）另由 C8 fixture 覆蓋。每個 fixture：設切點 → 跑到 abort → test harness 以同一 `RuntimePaths` 重啟被殺者 → 執行到 claim 結案（plan `development_m3_local`，Q-37）→ 斷言。L1701「每一步之間 kill daemon **或** Core」：K1～K11 依切點所在 process 決定被殺者；三條鏈各另有一條「殺另一方」的變體（`_other_process` 後綴：K2、K6、K9 以外部 SIGKILL 殺非切點 process），合計 14 條。

**共同斷言 `assert_no_loss_no_orphan`**：(i) 產出 commit 的 tree 在 `git gc --prune=now` 後仍可讀（`RepoFixture::tree_readable`）；(ii) 未完成的 workspace 未被刪；(iii) claim 結案後 `cleanup_zero` 為 Ok（worktree=0、local branch=0、temporary ref=0）；(iv) `git worktree list` 無 prunable／未登記項；(v) 每個 attempt 至多一個 process 曾執行（fake harness 的執行計數檔）；(vi) `job_results` 每 attempt 至多一列 Applied。

| # | 切點（`CrashPoint`） | 所在鏈（L1701） | 被殺者 | 重啟後期望 | 平台 |
|---|---|---|---|---|---|
| K1 | `WorktreeAfterIntent` | 寫意圖 → add | daemon | intent 存在、無 Created、目錄不存在 → 補做 `git worktree add` 再寫 Created（Q-35）；不產生孤兒、不重複登記 | 兩平台 |
| K2 | `WorktreeAfterAdd` | add → 登記已建立 | daemon | intent 存在、目錄存在 → 補 Created；繼續 launch | 兩平台 |
| K3 | `LaunchAfterLaunchJson` | （launch 鏈） | daemon | F-L1 | 兩平台 |
| K4 | `LaunchAfterSpawn` | （launch 鏈） | daemon | F-L2 | 兩平台 |
| K5 | `WrapperTerminalTmpWritten` | job 退出 → terminal 收取 | wrapper | F-H1 | 兩平台 |
| K6 | `CoreHarvestBeforeCommit` | job 退出 → terminal 收取 | Core | F-C8-A2；worktree 保留至收取完成 | 兩平台 |
| K7 | `GitAfterRefUpdateBeforeResult` | commit → candidate ref | Core | ref 已在 git、SQLite 無結果 → 下一 tick 以 `OutcomeUnknown` 對帳（重讀 ref 指向 expected commit → 記 Succeeded）；不建第二個 ref | 兩平台 |
| K8 | `CoreCandidateAcceptedBeforeRefIntent` | commit → candidate ref | Core | 接受已提交、ref 未建 → 推導產生附加 `CreateCandidateRef`（m2-adv-08）；worktree 條件 (3) false → 保留 | 兩平台 |
| K9 | `WorktreeAfterRefPersistedBeforeDeleted` | candidate ref → 刪 worktree | daemon | 條件仍成立 → 重做刪除序列 | 兩平台 |
| K10 | `WorktreeAfterDeletedBeforeRemove` | candidate ref → 刪 worktree | daemon | §10.3 第 3 步重做 `git worktree remove` | 兩平台 |
| K11 | `LaunchAfterSqliteLaunch` | （launch 鏈） | daemon | Reattach；正常完成 | 兩平台 |

（`CrashPoint` 共 15 個變體：上表 11 個，另 `WrapperRuntimeTmpWritten`（F-H4）、`WrapperAfterRuntimeJson`（wrapper 已寫 runtime.json、spawn shell 前被殺 → 表 6-2 #8 Adopt 後 `ExitedWithoutTerminal`，`s11_7_wrapper_killed_after_runtime_json_is_adopted_then_crash`）、`LaunchAfterRuntimeObservedBeforeSqlite`（F-L3）、`CoreDispatchAfterCommit`（F-L5），不重列。）測試名 `s17f_k<n>_<切點 snake 名>`，例：`s17f_k1_crash_after_intent_completes_add_without_orphan`。

### 10.6 Cleanup Zero 與 doctor 的 live 輸入（§17F.6 L1713–1721；§17F.5 L1709）
- `WorktreeFacts.local_branches` ＝ thala-git `local_branches("thala/<claim>/")`；`temporary_refs` ＝ `for_each_ref("refs/thala/ship/<claim>/")`；candidate ref 不計入。
- 結案後檢查：`close_claim` 之後的下一輪 `worktree_reconcile` 清完並呼叫 `cleanup_zero`；不為 Ok → doctor `WorktreeKept`／`LocalBranchResidual`／`TemporaryRefResidual`。
- 測試 `s17f_6_cleanup_zero_after_real_claim_close`（真 git、真 worktree、builder＋reviewer＋gate 三 job）。

### 10.7 CLI：submit／status／decide／cancel／doctor（L2112；Q-07）

#### 10.7.1 共通
- `thala` 為同步短命程序；開 SQLite（寫入經 store 交易入口；status 讀經 monitor，失敗降級為 `open_read_only`）與必要時 `GitCli`；輸出 JSON（`--json`，預設）或固定文字（`--text`），對外字串只用統一名稱。
- 參數解析手寫（`thala <subcommand> [--flag value]…`），不新增 clap 依賴。
- 退出碼：0 成功；2 輸入不合法；3 被 admission 或前置檢查拒絕（含 view 過期、confirm-absent 時 process 仍在）；4 store 錯誤。
- 多 UID：CLI 須以 Core UID 或 root 執行（state db 0600 由 Core UID 擁有，L960）。

#### 10.7.2 submit（R04 L2478；Q-30）
- `thala submit --file <claim.json>`：`SubmitRecord`（JSON；`deny_unknown_fields`）→ `validate_submit` → `submit_claim`（同交易 `insert_spec`、`insert_workflow`（若新）、`insert_claim`、`insert_authorization`、`insert_budget`；hint `claim_submitted`）；回 claim id。不經 planner 改 spec（R04「Planner 不得直接修改 spec authority」）。
- 修訂：`thala submit --revise-spec <claim> --file <spec.json>` → 既有 `insert_spec`（新版本，m1 版本失效矩陣生效）；`--revise-authorization <claim> --file <authorization.json>` → 既有 `insert_authorization_version`。
- C9 intake fence（L2417）屬 M6，不檢查。

#### 10.7.3 decide（G6；Q-30）
`thala decide --claim <id> --question <index> --answer <answer.json>`（`AnswerRecord`）：兩段式（審查回應第 10、20 條）——
1. CLI 讀 `derived_views.questions[index]` 取得 `Question` 值（CLI 不推導），先以 `decision_for_answer` 對當下 facts 做形狀預檢（`AnswerNotApplicable`／`Unsupported` 直接退出碼 3、不寫列），通過則 `request_answer(AnswerRequest{claim, question, answer, origin: MainAgentCli})` 寫一列 answer_requests＋hint `answer_requested`。
2. Core 下一 tick（§7.1 第 6 步）以**新鮮推導**的 effective NextStep 判定：effective actions 仍含 `AskMainAgent(question)`（以值比對，不以索引）→ `decision_for_answer` → 經 `store::admit` 的同一路徑由 `apply_answer_request(applied, decision)` 寫入 decision（`decisions.origin='main_agent_cli'`）；否則寫 outcome `question_not_open` 等。CLI 輪詢該列 outcome（上限 10 s，可注入）：`applied` → 退出碼 0；其他 outcome → 退出碼 3 並印固定文字；逾時 → 退出碼 3、`AnswerError::ViewStale` 文字，要求保留、Core 之後仍依同一規則處理（status 顯示待處理數）。

理由：`projection::admit` 需要 `&NextStep`（`crates/thala-domain/src/projection.rs:107`），而 `derived_views.actions` 只以 `serde_json::Value` 存放（`NextAction` 只有 Serialize），CLI 無法重建 NextStep；若 CLI 只比對 `derived_views.questions`，等於讓非 authority 的投影表成為准入依據（違 V7、G1）。兩段式維持「Core 是唯一推導者、admission 對新鮮推導執行」。新鮮度不再以全域 facts 序號判定（`observed_seq` 是全域 `sequence.next-1`，`crates/thala-store/src/facts.rs:1079`，任何寫入都使所有 view 過期），改以問題是否仍在新鮮推導中、以及 status 的 per-claim `facts_digest` 呈現。

界線：**答案只用既有 wire 型別、且 `DecisionKind` 其餘欄位可由 facts 機械填入者，才支援核准**；需要計畫未定義 payload 者只收 Reject，修訂走 `submit --revise-*`。

| `Question` | 接受的回答 → `DecisionKind` | Core／CLI 自 facts 填的欄位 | M3 |
|---|---|---|---|
| 任何問題 | `Reject{reason}` → `Reject{reason}`＋結案（主 agent 永遠可 reject，m1 §6.8 L1476） | — | 支援 |
| `FinalApproval(sc)` | `Approve` → `FinalApproval` | claim-diff＋spec＋source candidate 由 ship candidate 機械組出（§12.3 L1134） | 支援 |
| `ConflictScopeNeedsApproval(sc)` | `Approve` → `FinalApproval`（P4 L2693 唯一例外路徑沿 M1） | 同上 | 支援 |
| `SelectCandidate{considered}` | `Select{candidate}`（∈ considered）→ `CandidateSelected` | `considered`、`selection_evidence`（已接受的 comparison evidence）、`spec_version` | 支援 |
| `ApproveChildClaim(name)` | `Approve` → `ChildClaimAuthorized{child, name}` | `child` 依 m2 child id 規則導出；`name` 取自問題 | 支援 |
| `ResolveBlocked(reason)` | `Approve` → `BlockedResolved{reason_resolved}`（操作者已排除外部原因，例如補裝 CLI、重新登入；不得把 blocked 改寫成通用人工狀態） | `reason_resolved` 取問題中 reason 的固定文字 | 支援 |
| `FindingDisposition{evidence, finding}` | `Disposition{disposition}`（既有 `FindingDisposition` wire）→ `FindingDispositionOverride` | `evidence`、`finding` 取自問題 | 支援 |
| `ApproveSpecChange{evidence}` | `Approve` → `AnswerError::Unsupported`；新 spec 走 `submit --revise-spec` | — | 只 reject |
| `RejectOrAdjustAuthorization(kind)` | 調整走 `submit --revise-authorization` | — | 只 reject |
| `ApproveGateChange{gate, candidate}` | 需要新 plan revision（由 planner job 產出，計畫未定義主 agent 直接核准的 payload） | — | 只 reject |
| `JudgmentFallback(point)` | M1 沒有「主 agent 回答判斷」的 `DecisionKind` 變體，回答形狀計畫／M1 皆未定義 | — | 只 reject |

題目索引不在當下 `derived_views.questions` → 退出碼 3、不寫任何列；題目在 CLI 讀取後才被新推導移除 → Core 寫 outcome `question_not_open`、CLI 退出碼 3（不寫 decision）。

#### 10.7.4 status
- 先跑一次免費 discover 並寫 snapshot（§8.7）→ monitor `Status{claim}`＋`RuntimeStatus` → render `StatusView`：claims（每 claim 的 `rendered` 下一步、`view_stale`、running jobs、pending launch）、agents（每 (harness, model) 的 `AgentStatusView`）、skills（清單、validation 與理由、整份 digest）、runtime instance、信任等級、tick 統計、diagnostics（多 UID 未啟用、未派工等）。
- monitor 不可達（daemon 停機或被殺）→ 降級：`open_read_only` 直讀 `derived_views`、snapshots、runtime_instances 與 `core-tick.json`（與 monitor 同一組讀函式），`degraded=true`（B-OB）。
- 同源：status 顯示的下一步就是 Core 的 effective NextStep（經 `projection::admit` 執行的同一份），序列化於 `derived_views.actions`（`c3_1170_status_shows_exactly_admittable_actions`）。`view_stale` ＝ `derived_views.facts_digest ≠ claim_facts_digest(當下)`（per-claim；其他 claim 的寫入不影響）；另顯示 `pending_answers`。

#### 10.7.5 cancel
`thala cancel <claim> --reason <text>` → `cancel_claim`（Reject（origin `main_agent_cli`）＋`close_claim`：同交易對每個 launched job 寫 `ClaimRejected` 取消要求、supersede 每個 current Ready 列）；running job 由 daemon 依 §6.10 終止；結果 reject(reason)（L707）；reason 必填（DDL CHECK）。

#### 10.7.6 doctor（最小）
`thala doctor`（monitor `Doctor`；不可達時唯讀直讀）：`DoctorView` 四個計數（孤兒 worktree、殘留本地分支、暫存 ref、candidate ref；L1709 前四項）＋`DoctorEntry`（十五類 `DoctorKind`：壞 skill、不可用 agent、保留 worktree 與原因（`WorktreeReason` 固定文字，`s17f_4_keep_reasons_are_doctor_output`）、隔離目錄、清理失敗、worktree 建立失敗、殘留分支、暫存 ref、candidate ref 數、多 UID 未啟用、共用產物目錄、判定不了的 job（含 runtime epoch 改變但舊 job 未確認結束）、Core 重啟耗盡、tick 過慢、snapshot 已隔離）。磁碟用量不做（M4 L2158）。
`thala doctor --confirm-absent <job_id>@<attempt> --reason <text>`：§6.7.2。

| fixture | 期望 | 反例 | 平台 |
|---|---|---|---|
| F-CLI1 `s7_2_submit_creates_claim_and_first_next_step_nonempty` | submit 後 status 下一步非空 | 空下一步 | 共同 |
| F-CLI2 `c3_1170_status_shows_exactly_admittable_actions` | 同 F-R4（CLI 路徑） | — | 共同 |
| F-CLI3 `s7_decide_only_answers_current_question_and_records_origin` | 回答非當下 question（索引不存在，或 CLI 讀後題目被新推導移除）→ 退出碼 3、無 decision；當下 question → Core 經 `store::admit` 寫 decision 且 origin＝main_agent_cli、answer_requests outcome＝applied | 回答過期 question 被接受；CLI 自行寫 decision | 共同 |
| F-CLI3c `s7_decide_succeeds_under_concurrent_unrelated_writes` | 八張 claim、daemon 每次 launch 前寫 quota snapshot、其他 claim 持續 dispatch／harvest，期間對 claim A 的 `FinalApproval` 執行 decide | 退出碼 0；A 的 view 不因他 claim 寫入而 stale（store 測試 `answer_question_not_stale_after_unrelated_claim_write` 斷言 facts_digest 不變） | 恆回 ViewStale（退出碼 3） | 共同 |
| F-CLI3b `s7_decide_mapping_table`（domain） | §10.7.3 每列一案（含四個只 reject 的列回 `Unsupported`） | 為未定義 payload 編造 DecisionKind | 共同 |
| F-CLI4 | §6.10 | — | 兩平台 |
| F-CLI5 `m3_status_and_doctor_render_without_rust_identifiers` | `--text` 輸出不含任何 `EXACT_WHITELIST` 名稱與 snake_case 列舉字串以外的 Rust 識別字 | 輸出 `RequiredSkillInvalid` 之類 | 共同 |
| F-CLI6 `r04_submit_requires_spec_with_acceptance_criteria` | 無驗收標準的 spec → 退出碼 2 | 建立 claim | 共同 |

### 10.8 操作者走查：一張 development claim 在容器外跑完（E0；G12；Q-37）
本節為端到端整合驗收，對應 `m3_operator_walkthrough_development_claim_end_to_end`（Linux）與 `m3_operator_walkthrough_powershell_smoke`（Windows 縮小版：只跑一個 gate stage＋一次 daemon 殺重啟＋一次 status）。所有 harness 皆為 `thala-fake-harness`，repo 為 `RepoFixture`，HOME／skills root／runtime root／state db 皆為 tempdir；`same_uid_opt_in=true`（CI 非 root）。

| 步 | 操作者動作 | 系統必須呈現 | 驗收斷言 |
|---|---|---|---|
| 0 | 寫 `daemon.json`（tempdir 路徑、fake bin、`toolchain_executables`、命令表含 LoginStatus／FreeQuota／identity_pointer／`skill_usage_reporting=true`）；`.thala/gates/{unit,integration,conventions,preflight-ci}.json` 已 commit 在 target base（每個 gate 的 `required_environment` 宣告 `exec=`） | — | 設定驗證（含 §8.2 靜態檢查）通過；表外命令被拒 |
| 1 | `thala-daemon --config daemon.json`（前景） | runtime instance 建立、skill snapshot、三 harness discovery snapshot、`thala-core` 起來、monitor 可連、`daemon-ready.json` | `runtime_instances` 一列；`snapshots` 有 `skill_list`／`agent_capability`／`quota`；argv.log ⊆ 命令表 |
| 2 | `thala submit --file claim.json`（workflow development）；fake planner 的 payload 為 plan fixture `development_m3_local`（`required_closing_operations = ["delete_branch","create_candidate_ref"]`） | claim id；第一個下一步（planner 的 ReadyJob） | `claim_submitted` hint；gate 四列 `source_commit`＝target base |
| 3 | `thala status` | claims：唯一下一步；agents：三列六欄＋判定；skills：清單＋Invalid 理由；信任等級＝same_uid_opt_in | E3／E4 的 render 斷言 |
| 4 | （自動）planner → build → unit gate → review → ship candidate → integration／conventions／preflight-ci gate | 每個 job 五檔 runtime envelope；gate evidence 由 exit code 形成；review evidence 由 findings 形成；每個 terminal MAC 通過 | `job_results` 全部 `applied` 且 `isolation='same_uid_opt_in'`（reviewer 與 gate 的 `actual_build == expected_build`）；`evidence` 全部 accepted；`used_skills_json` 存在；ledger 鏈逐筆過 `ledger_apply` |
| 4′ | build 執行中 kill `thala-core`；gate 執行中 kill `thala-daemon`；由測試 supervisor respawn | job 不死；同 attempt 重接；generation 不變；無重複 Ready 列 | C8-A／C8-B 斷言；jobs 每 stage 至多一列 current Ready |
| 5 | `thala decide --claim <id> --question 0 --answer approve.json`（`FinalApproval`） | answer_requests 一列；Core 下一 tick 以新鮮推導自 facts 填 `FinalApproval` 三欄並寫 decision；CLI 退出碼 0；下一步 `Merge` | `decisions.origin='main_agent_cli'`；outcome＝applied |
| 6 | （自動）`Merge`（target ref CAS 更新為受測 ship candidate 的 temp_ref commit）→ `reconcile_merge`（receipt）→ `CreateCandidateRef`／`DeleteBranch` → `Close(Done)` | claim closed；worktree／本地分支／暫存 ref 歸零 | target tip 的 tree ＝ ship candidate `result_tree`；`MergeReceipt` 已保存；`cleanup_zero` Ok；candidate ref 保留 |
| 7 | `thala doctor` | 無保留 worktree、無隔離目錄、candidate ref 數＝1 | 對應欄 0／1 |
| 8 | 另開一張 claim，build 執行中 `thala cancel <claim> --reason "改由人工處理"` | claim 以 reject 結案；running job 被終止 | `wp9_gap_05_*` 斷言；結果一列 HistoryOnly |
| 9 | 以預設 development plan（含 archive）再跑一張 claim 到 Merge | Merge 後推導依 M1／M2 規則呈現 Archive not-implemented 的結果；不宣稱 done | 投影的下一步非空、無 Blocked 以外的錯誤狀態（記錄 M3 已知限制） |

---

## 11. monitor 與 minimal C6

### 11.1 原則與最小查詢集合（L1374、L1420、V7 L655；§15.1 L1378–1383；Q-08；G1）
- monitor server 是 daemon process 內的獨立 thread（daemon 長駐，Core 重啟期間 monitor 仍可回答——C6「Monitor 與 query 必須持續運作」）；每連線一個 std thread、每 thread 一條唯讀 SQLite 連線（`open_read_only`，`query_only=1`）；只讀表、`derived_views` 與 runtime 檔；**不得**引用 `derive_next_step`、`next_step_view`、`workflow_progress*`、`projection::admit`、任何 store 寫入口（lint `s15_1_monitor_server_does_not_reference_derivation`）。下一步與進度一律取 Core 寫入的 `derived_views`。
- daemon 被殺時 monitor 一併不可用 → CLI 降級（§10.7.4，B-OB）。

| `MonitorQuery` | §15.1（L1378–1383）／完整版（L1411–1418） | 來源 |
|---|---|---|
| `Status{claim}` | status／GetClaim | claims、closure、`derived_views`、jobs（Launched）、jobs（current Ready） |
| `Inspect{Job}` | inspect／InspectJob | jobs、job_results、runtime 目錄的 `runtime.json`（唯讀） |
| `Inspect{Candidate}`／`Inspect{Evidence}` | inspect／InspectCandidate、Inspectevidence（原文大小寫；Rust 以 `InspectTarget::Evidence` 直譯） | candidates／evidence |
| `NextStep{claim}` | 下一步／GetNextWork | `derived_views` |
| `DecisionQueue` | decision queue／ListQuestionsForMainAgent | 全部 `derived_views.questions` |
| `WorkflowProgress{claim}` | workflow progress | `derived_views.progress` |
| `Events{after, limit}`、`Subscribe{after}` | events(after_cursor)／ListEvents | notifications |
| `RuntimeStatus` | （E3／E4 的 status 資料；R13 L2576） | snapshots（agent_capability、quota、skill_list）、runtime_instances、`core-tick.json` |
| `Doctor` | （§17F.5） | §10.7.6 |

`ListAttention`（L1412）不在 M3（`DecisionQueue`＋`Status` 已涵蓋 blocked／提問；M6 consumer migration 時評估）。

### 11.2 outbox、cursor、replay（L1385–1387、L1422–1426；V7 L655）
- 事件＝`notifications` 列；寫入一律 `insert_notification_tx` 與觸發它的狀態變更**同交易**（§5.4 全部寫入口）；`event_id` ＝ `notification_event_id(kind, claim, facts_seq, ordinal, prev_cursor)`，寫入時算出並存於列內（replay 回傳同一值，consumer 據以去重）；`prev_cursor` 使不同交易即使 facts_seq 相同（例：時鐘改變導致的 next_step_changed、不前進 facts 序號的寫入）也不撞號，`notifications_event_id_unique` 索引兜底；`cursor_seq`（＝`facts_seq`）取**本交易**的 facts 序號。notifications 只作喚醒，不承載資料：launch 拒絕理由等資料存 durable 表（launch_refusals），整表刪除 notifications 不影響任何查詢（F-E3）。
- `Events{after, limit}`：`events_after`；`next` = 最後一筆 cursor（無事件 → `after`）。`Subscribe{after}`：先 replay（逐筆 `Event`），再每 200 ms 輪詢新列並推送；同一連線上 replay 與 live 不重疊、不漏（live 從最後送出的 cursor 繼續）。consumer 斷線後以最後收到的 cursor 重連（先補漏再接 live）。
- 寫入者全經 `BEGIN IMMEDIATE`：提交順序＝seq 順序 → 讀者不會先看到大 seq 後才看到小 seq（無可見性缺口）；併發壓力下以 `s15_2_cursor_replay_has_no_gap_under_concurrent_writes` 驗證。
- retention／compaction：M3 不刪 notifications（§22 L2768；M4）；若被外部整表刪除，`after` 早於最舊列 − 1 → `CursorExpired{oldest}`，consumer 必須重新查詢狀態（V7）。

| fixture | 輸入 | 期望 | 反例 | 平台 |
|---|---|---|---|---|
| F-E1 `s15_2_events_after_cursor_replay_then_live_no_gap` | consumer 讀到 cursor c 後斷線；期間產生 5 事件；重連 `Subscribe{after: c}`；再產生 3 事件 | 收到恰 8 筆、cursor 嚴格遞增、無重複 | 漏或重複 | 兩平台 |
| F-E2 `s15_2_event_written_in_same_transaction_as_state_change` | `CrashPoint::CoreHarvestBeforeCommit` abort | 結果列與 `job_terminal_collected` 事件同時不存在；重啟後同時存在 | 有事件無結果（或反之） | 共同 |
| F-E3 `v7_delete_notifications_leaves_query_unchanged_m3` | 刪整張 notifications 後跑全部查詢 | 結果與刪除前逐位相同（擴充 M1 `notifications_are_hints.rs`） | 查詢依賴事件表 | 共同 |
| F-E4 `s15_2_consumer_dedupes_by_event_id_after_reconnect` | consumer 以舊 cursor 重放 | 重放列的 event_id 與首次相同 | event_id 非決定性 | 共同 |
| F-E4b `s15_notification_event_id_unique_across_transactions` | daemon 連續 5 輪寫不同內容的 launch_refused、Core 在同一 facts_seq 下寫兩次 next_step_changed | 全部 event_id 互異、皆成功寫入；相同內容的 refusal 第二輪不寫 | 撞號使 consumer 去重時丟掉真實事件 | 共同 |
| F-E5 `s15_version_mismatch_rejected` | client 送 `protocol: 99` | `Error(ProtocolMismatch{supported: 1})`；連線不崩 | server panic | 兩平台 |
| F-E6 `s15_2_cursor_expired_requires_requery` | 刪除 notifications 後以舊 cursor `Events` | `Error(CursorExpired{oldest})` | 回空清單假裝無事件 | 共同 |
| F-E7 `s15_2_cursor_replay_has_no_gap_under_concurrent_writes` | daemon 與 Core 兩寫者各寫 500 事件，同時一個 consumer `Subscribe` | consumer 收到 1000 筆、cursor 嚴格遞增 | 漏號後補不回 | 共同 |

### 11.3 transport（L1389–1395；§22 L2759；Q-31）
- framing：JSON Lines（UTF-8；一行一個 `MonitorRequest`／`MonitorReply`；單行上限 4 MiB，超過 → `Malformed`）；transport-neutral：同一型別可在 M8 加 HTTP 而不改 schema（L1426）。`MonitorProtocolVersion(1)`（M6「v1」凍結前允許 additive 變更，breaking 變更必須升版）。
- Linux：Unix domain socket，路徑 `RuntimePaths.monitor_endpoint`（production 預設 `<state_dir>/monitor.sock`；目錄 0700）。
- Windows：Named Pipe（`platform/windows_pipe.rs`），名稱 `RuntimePaths.monitor_endpoint`（production 預設 `\\.\pipe\thala-monitor-<state_dir 的 Digest 前 8 hex>`）；`CreateNamedPipeW`（`PIPE_ACCESS_DUPLEX`、`PIPE_TYPE_BYTE`、`PIPE_REJECT_REMOTE_CLIENTS`），安全描述只允許目前使用者：以 `GetTokenInformation`＋`ConvertSidToStringSidW` 取目前使用者 SID，`ConvertStringSecurityDescriptorToSecurityDescriptorW("D:P(A;;GA;;;<SID>)")` 建立（windows-sys feature `Win32_Security_Authorization`，§2.1）。
- 單一連線錯誤只關該連線（C6）。candidate-test 用獨立 endpoint（L1903）屬 M4。

| fixture | 期望 | 反例 | 平台 |
|---|---|---|---|
| F-E8 `s15_3_unix_socket_query_round_trip` | 全部查詢 round trip；`NextStep` 回覆等於 store 中的 `derived_views` 列 | 回覆由 monitor 現算 | Linux |
| F-E9 `s15_3_named_pipe_query_round_trip` | 同上 | — | Windows |
| F-E10 `s15_1_query_reads_persisted_view_only` | Core 停止時以 CLI reject 改 facts → monitor 照實回 `view_stale = true`，不自行推導 | monitor 回新推導結果 | 共同 |
| F-E11 `v7_deleting_derived_views_rebuilt_next_tick` | 刪 `derived_views` → monitor 回 `NotFound`；下一 tick 重建且內容與刪除前相同 | 投影成為 authority | 共同 |
| F-E12 `s7_status_reports_stale_view_instead_of_deriving` | 同 F-E10（CLI 路徑） | — | 共同 |
| F-E13 `s15_cli_status_degrades_to_read_only_sqlite_when_monitor_down` | kill daemon 後 `thala status` | `degraded=true`；claims 與 agents 仍列出、`view_stale` 照實 | CLI 失敗或自行推導 | 兩平台 |

### 11.4 V7、#1307 與容量的交集
monitor thread 不持有寫鎖、不等 job；Core 寫交易短（單 claim 單交易），讀者在 WAL 下不被寫者阻擋（F-R2 涵蓋）。容量觀測：`TickStatsView`（§7.1 第 11 步）；`c6_eight_claims_parallel_tick_budget`（八張 fake claim 並行：tick 最大耗時、無 orphan、無重複 Ready；非出關，供 M5 基準）。

### 11.5 minimal C6 fault isolation（L252–256、L411、E2；§0.5-6／13）
三張 claim 同時存在：A（builder 使用 codex）、B（本機 verify-only：gate job）、C（reviewer 使用 claude）。注入：

| fixture | 注入 | 期望（只有依賴者受影響） | 反例 | 平台 |
|---|---|---|---|---|
| F-C6-1 `c6_executor_config_corruption_blocks_only_dependent_claim` | codex fake 回 ConfigInvalid 標記 | A：`Blocked{JobRecoveryBlocked(ExecutorConfig)}`（wp6-dev-01 零 churn）；B、C 照常完成；monitor 查詢全程有回應 | 全域 freeze；B／C 停派；needs-human 類狀態 | 兩平台 |
| F-C6-2 `c6_missing_cli_marks_doctor_other_harness_continues` | 刪除 codex fake 執行檔 | codex `UnavailableDoctor`；A 若授權含其他 agent → 改派，否則 `Blocked{NoEligibleAgentModel}`；B、C 不受影響 | Core crash | 兩平台 |
| F-C6-3 `c6_malformed_snapshot_is_not_persisted_and_projection_survives` | discover 回不可解析輸出；另以 store 直接插入壞 snapshot JSON（模擬磁碟損壞） | 前者：該欄 unknown、不寫壞 snapshot；後者：Core 收到帶 snapshot_id 的 `InvalidData` → `isolate_snapshot`（doctor `SnapshotIsolated`）→ 重試以前一筆有效 snapshot（或 unknown）推導；每張 claim 的下一步**非空**；之後各 tick 不再失敗（C6 L256「壞 observation 要 quarantine」） | 整個 status／monitor crash；受影響 claim 每 tick 重新失敗、下一步為空 | 共同 |
| F-C6-3b `c6_malformed_global_snapshot_quarantined_all_claims_keep_next_step` | 壞列是所有 claim 都會讀的 agent_capability／quota／skill_list snapshot | 隔離一次後全部 claim 照常推導；只有真正依賴該 harness 的 stage 因 unknown 而改派或 Waiting；無 claim 的下一步為空 | 一筆壞列使所有 claim `ViewUnavailable` | 共同 |
| F-C6-4 `c6_timeout_classified_timeout_not_unknown`（#1313） | fake harness sleep 超過 timeout | `Timeout` → Retry；不被分類為 Unknown／Blocked | 誤判 | 兩平台 |
| F-C6-5 `c6_one_claim_facts_error_does_not_stop_tick` | 以 fixture 使某 claim 的 facts 違反不變式（`load_claim_facts_with_runtime` 回不帶 snapshot_id 的 `InvalidData`） | Core 對該 claim 記 diagnostic，並寫 `Blocked{NoLegalPath}` 構造的投影（固定文字「狀態資料無法載入，見 doctor」），該 claim 下一步非空（L693、L729）；其他 claim 本 tick 照常推導 | 整個 tick 中止；該 claim 下一步為空 | 共同 |
| F-C6-6 `c6_corrupt_derived_view_row_isolated_to_that_claim` | 把某 claim 的 `derived_views.view_json` 改壞 | 該 claim 的查詢回 `ViewUnavailable`；`DecisionQueue`／`Status` 跳過該列並列出其餘；下一 tick 覆寫修復 | monitor 整體失敗 | 共同 |
| （再推 M4） | GitHub 403／429 | M3 無 live 來源（§0.5-6） | — | — |

M3 的 minimal C6 通過不等於 M4 的「C6 execution subset」（L2162，容器內重驗；分界計畫未定義，Q-16）。

---

## 12. 測試計畫

### 12.0 總則（故障優先的測試環境）
- **禁真實 `$HOME`／使用者設定／網路**：`crates/thala-daemon/tests/common/` 提供 `TestRuntime::new()`：建立 temp 根目錄，下設 `home/`（temp HOME 與 `credential_source_home`）、`state/`（state db、`daemon-ready.json`、`core-tick.json`）、`runtime/`、`worktrees/`、`isolation/`、`job-homes/`、`skills/`、`skill-cache/`、monitor endpoint（Unix：temp 內 socket；Windows：`\\.\pipe\thala-test-<隨機>`）、`RepoFixture` repo；所有 daemon／Core／CLI／wrapper 子程序以 `env_clear()` 後明列的環境啟動（`HOME`／`USERPROFILE` 指向 temp `home/`、`PATH` 前置 fake harness 目錄、`GIT_CONFIG_NOSYSTEM=1`、`GIT_CONFIG_GLOBAL=<空檔>`、`THALA_*_BIN` 指向 fake harness）。建構時斷言所有路徑皆在 tempdir 內、且不等於行程原本的 `HOME`（`test_runtime_never_points_at_real_home`）。
- **fake harness**（G4）：`thala-fake-harness`（`test-support` bin）以 `THALA_FAKE_AS=<codex|claude|agy>` 扮演三 harness；行為由 `THALA_FAKE_SCENARIO=<scenario.json>` 決定（版本字串、登入狀態、額度輸出、model 清單、回報的 model、payload、使用的 skill、stderr 標記文字、sleep 秒數、要執行的 git 動作、fork 子孫層數、是否改寫 job HOME 內 skill、是否背景殘留子行程）；每次被呼叫把 argv 附加到 `argv.log`、把「是否收到 prompt 檔或 launch 旗標」計入付費計數檔、把每 attempt 的執行次數計入執行計數檔。Windows 與 Linux 用同一 Rust bin（不需 .cmd／.ps1 版）。
- **重啟者**：C8／crash fixture 一律由 test harness 扮演 daemon 的 supervisor（kill → 以相同 `RuntimePaths` 重 spawn → 等 `daemon-ready.json` → 斷言）；Core 的重啟由 daemon 的監督負責（F-C8-A1 驗證）。
- **信任模式**：CI 一般步驟以 `same_uid_opt_in=true` 執行；root 模式測試（F-U1、F-U3、F-U4、F-U7～F-U9 的 sudo 版、F-T2）以 `#[ignore]` 標記、由 CI sudo 步驟執行（§12.5）。
- **root 模式的 TestRuntime**（審查回應第 30 條）：`tempfile` 在 Unix 建的目錄是 0700，root 模式下 job UID 進不去；因此 root 模式下 `TestRuntime` 把 temp 根目錄 chmod 0711，並依 §6.9 逐一設定子目錄擁有者與權限（runtime 目錄 root:core 0750、job HOME 與 worktree 屬 job UID、state dir 屬 Core UID 0700、`.git` 依 §6.9.4 布局）；自檢測試 `test_runtime_root_mode_paths_traversable_by_job_uid`。persona 使用者與群組（builder、reviewer、core，固定 UID／GID）由 CI 步驟 `useradd`／`groupadd` 建立，`RepoFixture` 在 root 模式下 `chgrp` 共用 `.git` 子目錄（§12.5）。
- **時間**：所有等待以「條件輪詢＋上限」實作（上限預設 30 s，可由 `THALA_TEST_TIMEOUT_SECS` 放寬），不用固定 sleep。
- **命名**：計畫可追溯 id 前綴（m2 風格）：`s7_*`、`s8_2_*`、`s9_*`、`s11_*`、`s11_12_*`、`s12_6_*`、`s15_*`、`s17_2_*`、`s17c_8_*`、`s17f_*`、`s5_*`、`c3_*`、`c4_*`、`c5_*`、`c6_*`、`c8_*`、`e7_*`、`v4_*`、`v7_*`、`r04_*`、`wp9_gap_05_*`、`m2_adv_08_*`、`wp6_dev_03_*`、`spike_*`、`m3_*`；平台專屬名稱含 `linux_`／`windows_` 並以 cfg 守衛。
- **兩層**：domain 純函式（`inspect_outcome`、`rediscover_decision`、`classify_failure`、`actual_build_from_location`、`job_result_from_terminal`、`workspace_violation`、`validate_skill_directory`、`runtime_instance_for`、`reconcile_pending_ready`、`hmac_sha256`、`decision_for_answer`）各有表驅動＋proptest；daemon 整合測試只驗 I/O 接線與故障恢復，不重複純規則。

### 12.1 類別
- **A. domain 單元／property**（`crates/thala-domain/tests/`）：F-P4、F-P5、F-P6、F-T4、F-T5、F-T6、F-L9、F-L11、F-RI3、F-C5-6、F-C5-7、`c4_379_gate_nonzero_exit_is_completed_with_fail_verdict`（表驅動部分）、`harness_table_free_commands_valid` 表、`actual_build_from_location` 表（每欄一反例）＋property `c4_1302_load_rule_never_substitutes_head_without_location`、`job_result_from_terminal` 表（§7.4.1 每列一案）、`workspace_violation`、`validate_skill_directory`（每個 `SkillInvalidReason`）＋`s9_4_tree_digest_order_independent`、`stage_required_skill_digests_with_adopted`（`s9_m3_*`）、`decision_for_answer`（F-CLI3b）、`worktree_condition_with_exit`（`s17f_4_condition_with_exit_matches_m2_on_234`）、`snapshot_m1_agent_capability_and_quota_json_round_trip_id_unchanged`、`gate_verdict_from_exit`、`hmac_sha256_rfc4231_vectors`、`terminal_mac_changes_with_any_field`、`s11_12_availability_inputs_unknown_login_is_credential_ok_logged_out_is_not`、`s11_3_envelope_wire_round_trip_and_deny_unknown_fields`、`s15_notification_event_id_stable`、`s15_events_page_gapless_rule`、`wp9_gap_05_cancelled_job_result_never_triggers_retry`、testkit `wp6_dev_03_m3_review_surfaces_exclude_base`。M1＋M2 既有測試全綠；8 個 workflow identity hex 不變。
- **B. store**（`crates/thala-store/tests/`）：migration 0004（§5.0 既有測試修改＋`v3_database_migrates_to_v4_preserving_rows`）、0004 每個 trigger 一案（CASES）、§5.4 每個入口的冪等與拒絕（`dispatch_job_writes_job_and_reserve_atomically`、`supersede_ready_job_releases_once`、`launch_job_writes_runtime_envelope_columns_once`、`harvest_job_result_is_idempotent`、`harvest_rejects_result_for_ready_job`、`persist_derived_view_emits_hint_only_on_change`、`answer_question_not_stale_after_unrelated_claim_write`、`answer_requests_outcome_written_once`、`record_launch_refusals_upserts_without_hint_when_unchanged`、`isolated_snapshot_skipped_by_loader`、`record_runtime_instance_refuses_while_previous_instance_jobs_unconfirmed`、`dispatch_job_ledger_sequence_passes_ledger_apply`、`supersede_ready_job_ledger_sequence_passes_ledger_apply`、F-B3、F-B4、`cancel_claim_marks_jobs_not_current_and_supersedes_ready`、`insert_snapshot_if_changed_dedups_by_body_digest`、`record_runtime_instance_is_idempotent`、`record_process_tree_exit_manual_requires_reason`、`s15_4_every_writer_entry_emits_hint_in_same_transaction`）、`load_claim_facts_with_runtime_sets_instance_and_exits`、`adopted_skill_list_loaded_from_plan_digest`、`store_does_not_infer_current_runtime_instance_from_historical_jobs`（既有，維持）、`fixture_only_entrypoints_not_called_outside_fixture_writer`、`s5_dual_writer_stress_no_busy_error`、F-E2、F-E3、F-E6、F-E7、F-H3、F-L5、F-L6、F-L7、F-L8、F-B1、F-B2、`s17f_4_live_condition_one_from_daemon_exit_record`。
- **C. daemon 整合**（`crates/thala-daemon/tests/`，需 fake harness 者以 `[[test]] required-features = ["test-support"]` 宣告）：F-SH、F-SD1～SD3、F-H、F-X、F-T1～T3、F-L0～L4、F-L10、F-PT1～PT5、F-U1～U9、F-P1～P3、F-C8（含 C2、C3）、F-CL、F-K-confirm／confirm2／confirm3／refuse、F-RI1、F-RI2、F-RI4、F-CLI4 系列（含 4g）、K1～K11（＋三條 `_other_process`）、`s11_7_wrapper_killed_after_runtime_json_is_adopted_then_crash`、F-W、F-C5、F-C6（含 3b）、F-R、F-A、F-Z1～Z3、F-S1～S14、F-G、F-1302-1～10、`c4_1302_repair_builder_build_id_from_launch_tree`、`c4_1302_synthesized_failure_for_candidate_input_is_history_only_and_repaired`、`c4_1302_reviewer_timeout_with_wrapper_alive_is_applied_timeout`、`c4_379_*`（四條）、`v8_r1_*`／`v8_r2_*`／`v8_live_conflict_*`、F-CLI（含 3c）、F-E1、F-E4、F-E4b、F-E5、F-E8～E13、E2E 兩條、`s11_12_declared_model_without_observation_is_labelled_unverified`、`c6_eight_claims_parallel_tick_budget`、`test_runtime_root_mode_paths_traversable_by_job_uid`。
- **D. thala-git**（`crates/thala-git/tests/`）：`git_worktree_add_list_remove_prune_round_trip`、`git_worktree_list_porcelain_parses_detached_and_prunable`、`git_for_each_ref_prefix_lists_ship_refs`、`git_local_branches_prefix`、`git_status_including_ignored_reports_ignored_files`、`git_update_ref_cas_rejects_moved_target`、`git_read_blob_at_commit_ignores_worktree_edits`、`git_merge_local_cas_receipt`（受測 ship commit 的 tree／parent 驗證、回傳 `MergeReceipt`）、`git_commands_carry_hooks_path_and_safe_directory`（共用 command 建構必帶 §6.9.4 參數）、`git_tracked_unchanged_ignores_filters_and_external_diff`、`m2_adv_08_resync_child_ref_written_in_same_operation`；既有 `git_unimplemented_operations_are_rejected_not_unknown` 改為不含 Merge（§13.2 第 8 列）；兩平台真跑。
- **E. lint**：`unsafe_only_in_platform_modules`、`daemon_reads_env_only_in_bin_main`、`discover_cannot_reach_launch_command_builder`、`s17_2_discovery_and_fallback_share_one_table`、`s15_1_monitor_server_does_not_reference_derivation`、`s11_2_daemon_holds_no_workflow_state`、`daemon_calls_only_runtime_writer_entry_points`、`core_and_cli_do_not_call_runtime_writer_entry_points`、`store_transactions_do_not_spawn_processes`、`m3_spec_prose_types_are_declared`、`markdown_docs_pass_naming_lint`（含 m3-spec）、`spec_types_are_whitelisted`（m1∪m2∪m3）、`no_pub_type_alias_for_new_types`（含 thala-daemon）、`ci_crash_point_compiled_out_without_feature`（CI 步驟，獨立 target 目錄，非 `cargo test` 內測試）、`fixture_only_entrypoints_not_called_outside_fixture_writer`、`s11_daemon_log_messages_use_unified_names`、`s7_2_core_loop_always_passes_git`（lint 部分）。
- **F. Windows spike**（WP3；`crates/thala-daemon/tests/windows_spike.rs`）：`spike_windows_job_object_reopen_by_name_after_creator_exit`、`spike_windows_named_pipe_round_trip`、`spike_pwsh_version_and_native_exit_code`、`spike_windows_wrapper_self_assign_before_spawn`、`spike_windows_boot_id_stable_within_boot`。

### 12.2 fixture 索引（輸入／期望／反例見各章表格）

| fixture | 測試名 | 檔案 | 平台 | 重啟者 | 章節 |
|---|---|---|---|---|---|
| F-SH1 | `s12_6_job_runs_in_platform_shell` | daemon/tests/launch.rs | 兩 | — | §6.1 |
| F-SH2 | `s11_2_daemon_holds_no_workflow_state` | daemon/tests/lint.rs | 共 | — | §6.1 |
| F-SD1 | `s11_2_daemon_sigterm_leaves_jobs_running` | daemon/tests/lifecycle.rs | 兩 | test harness | §6.1.2 |
| F-SD2 | `s11_2_daemon_ready_file_after_startup` | daemon/tests/lifecycle.rs | 兩 | — | §6.1.2 |
| F-H0 | `s11_3_envelope_five_files_written_durably` | daemon/tests/envelope.rs | 兩 | — | §6.2 |
| F-H1 | `s11_5_terminal_json_half_write_is_never_read` | daemon/tests/envelope.rs（WP6：只有 `.tmp`）＋daemon/tests/crash.rs（WP10：合成 ProcessCrash） | 兩 | daemon | §6.2 |
| F-H2 | `s11_5_corrupt_terminal_json_is_output_invalid` | daemon/tests/harvest.rs | 共 | — | §6.2 |
| F-H3 | `s11_5_harvest_twice_writes_once` | store/tests/harvest.rs | 共 | Core | §6.2 |
| F-H4 | `s11_5_runtime_json_half_write` | daemon/tests/envelope.rs | 兩 | daemon | §6.2 |
| F-H5 | `s11_5_logs_survive_launcher_death` | daemon/tests/envelope.rs | 兩 | daemon | §6.2 |
| F-X1 | `s12_6_gate_exit_fidelity_bash_sequence_and_pipeline` | daemon/tests/exit_fidelity.rs | Linux | — | §6.2.2 |
| F-X2 | `s12_6_windows_gate_exit_fidelity_pwsh_native` | daemon/tests/exit_fidelity.rs | Windows | — | §6.2.2 |
| F-X3 | `s12_6_windows_powershell_5_refused_for_gate` | daemon/tests/exit_fidelity.rs | Windows | — | §6.2.2 |
| F-T1 | `s11_4_terminal_mac_mismatch_is_output_invalid` | daemon/tests/trust.rs（WP6：MAC 計算）＋daemon/tests/harvest.rs（WP10：OutputInvalid、evidence 不接受） | 共 | — | §6.9 |
| F-T2 | `s11_4_runtime_dir_not_writable_by_job_uid`（`#[ignore]`，sudo） | daemon/tests/uid.rs | Linux | — | §6.9 |
| F-T3 | `c8_harvest_never_while_tree_alive` | daemon/tests/envelope.rs | 兩 | — | §6.2.3 |
| F-L0 | `s11_7_launch_refused_when_any_recheck_fails` | daemon/tests/launch.rs | 共 | — | §6.3 |
| F-L1 | `s11_7_crash_after_launch_json_relaunches_once` | daemon/tests/crash.rs | 兩 | daemon | §6.3 |
| F-L2 | `s11_7_crash_after_spawn_adopts_running_wrapper` | daemon/tests/crash.rs | 兩 | daemon | §6.3 |
| F-L3 | `s11_7_crash_after_runtime_json_before_sqlite` | daemon/tests/crash.rs | 兩 | daemon | §6.3 |
| F-L4 | `s11_7_adopt_after_job_already_finished` | daemon/tests/crash.rs | 共 | daemon | §6.3 |
| F-L5 | `s7_2_duplicate_dispatch_is_idempotent` | daemon/tests/core_loop.rs | 共 | Core | §6.3 |
| F-L6 | `s7_2_pending_ready_job_not_redispatched` | store/tests/dispatch.rs＋daemon/tests/core_loop.rs | 共 | — | §7.2.2 |
| F-L7 | `s7_2_superseded_ready_job_releases_reservation` | store/tests/dispatch.rs | 共 | — | §7.2.2 |
| F-L8 | `s12_reserve_not_duplicated_on_refused_launch` | daemon/tests/core_loop.rs | 共 | — | §7.2.2 |
| F-L9 | `s7_2_reconcile_pending_ready_never_two_current_ready_per_stage` | domain/tests/m3_pending_ready.rs | 共 | — | §7.2.2 |
| F-PT1 | `s11_2_linux_process_group_kill_reaches_grandchildren` | daemon/tests/process_tree.rs（WP6：kill_tree 後 session 清空）＋daemon/tests/cancel.rs（WP7：process_tree_exits） | Linux | — | §6.6 |
| F-PT2 | `s11_2_windows_job_object_survives_daemon_exit_and_reopens_by_name` | daemon/tests/process_tree.rs | Windows | test harness | §6.6 |
| F-PT3 | `s11_2_windows_job_object_contains_grandchildren` | daemon/tests/process_tree.rs | Windows | — | §6.6 |
| F-PT4 | `s11_2_linux_daemon_kill_does_not_hup_job` | daemon/tests/process_tree.rs | Linux | test harness | §6.6 |
| F-U1 | `s11_6_linux_uid_mapping_is_applied_when_root`（`#[ignore]`，sudo） | daemon/tests/uid.rs | Linux | — | §6.9 |
| F-U2 | `s11_6_non_root_runs_same_uid_with_diagnostic` | daemon/tests/uid.rs | 兩 | — | §6.9 |
| F-U3 | `s11_6_root_daemon_db_sidecars_owned_by_core_uid`（`#[ignore]`，sudo） | daemon/tests/uid_daemon.rs（WP7） | Linux | — | §6.9.3 |
| F-U4 | `s11_6_daemon_refuses_root_mode_when_db_owner_mismatch`（`#[ignore]`，sudo） | daemon/tests/uid_daemon.rs（WP7） | Linux | — | §6.9.3 |
| F-U5 | `s11_6_same_uid_without_opt_in_launches_nothing` | daemon/tests/uid_daemon.rs（WP7） | 兩 | — | §6.9.2 |
| F-U6 | `s11_6_same_uid_opt_in_results_marked` | daemon/tests/uid_daemon.rs（WP7） | 兩 | — | §6.9.2 |
| F-P1 | `c8_pid_reuse_start_time_mismatch_is_foreign_and_never_signalled` | daemon/tests/inspect.rs（WP6：inspect 結果）＋daemon/tests/cancel.rs（WP7：cancel 不送 signal、ExitedWithoutTerminal） | 兩 | daemon | §6.7 |
| F-P2 | `c8_pid_reuse_nonce_mismatch_is_foreign` | daemon/tests/inspect.rs | 兩 | daemon | §6.7 |
| F-P3 | `c8_unreadable_process_keeps_worktree_and_reports_doctor` | daemon/tests/inspect.rs | 共 | daemon | §6.7 |
| F-P4 | `c8_rediscover_decision_property` | domain/tests/c8_rediscover.rs | 共 | — | §6.7 |
| F-P5 | `c8_pure_inspect_outcome_table` | domain/tests/c8_rediscover.rs | 共 | — | §6.7 |
| F-C8-A1 | `c8_a_core_kill_reattaches_same_attempt_same_generation` | daemon/tests/c8.rs | 兩 | daemon | §6.7 |
| F-C8-A2 | `c8_a_core_kill_mid_harvest_is_atomic` | daemon/tests/c8.rs | 兩 | daemon | §6.7 |
| F-C8-B1 | `c8_b_daemon_sigkill_rediscovers_by_durable_identity` | daemon/tests/c8.rs | 兩 | test harness | §6.7 |
| F-C8-B2 | `c8_b_new_daemon_can_inspect_cancel_collect_without_being_parent` | daemon/tests/c8.rs | 兩 | test harness | §6.7 |
| F-C8-B3 | `c8_b_job_exit_while_daemon_down_is_collected` | daemon/tests/c8.rs | 兩 | test harness | §6.7 |
| F-C8-C1 | `c8_c_epoch_change_is_confirmed_absent_rule_only` | daemon/tests/c8.rs | 共 | test harness | §6.7 |
| F-CL1 | `c8_core_singleton_after_daemon_restart` | daemon/tests/lifecycle.rs | 兩 | test harness | §6.7.1 |
| F-CL2 | `c8_a_core_restart_backoff_stops_after_ten_fast_deaths` | daemon/tests/lifecycle.rs | 共 | daemon | §6.7.1 |
| F-K-confirm | `c8_undetermined_job_exits_via_doctor_confirm_absent` | daemon/tests/inspect.rs | 共 | — | §6.7.2 |
| F-K-refuse | `c8_confirm_absent_refused_while_alive` | daemon/tests/inspect.rs | 兩 | — | §6.7.2 |
| F-RI1 | `s17c_8_runtime_instance_reused_across_daemon_restart` | daemon/tests/lifecycle.rs | 共 | test harness | §6.8 |
| F-RI2 | `s17c_8_injected_runtime_instance_overrides_boot_epoch` | daemon/tests/lifecycle.rs | 共 | test harness | §6.8 |
| F-RI3 | `s17c_8_pure_runtime_instance_for_table` | domain/tests/c8_rediscover.rs | 共 | — | §6.8 |
| F-CLI4～4f | `wp9_gap_05_*`（五條）、`s11_cancel_after_daemon_restart_uses_durable_identity` | daemon/tests/cancel.rs、domain/tests/wp9_gap_05.rs | 兩／共 | — ／test harness | §6.10 |
| F-1302-1～7 | `c4_1302_live_*`、`c4_1302_preseeded_*`、`c4_1302_tracked_*`、`c4_1302_cargo_config_*`、`c4_1302_measured_*` | daemon/tests/harvest_1302.rs | 兩／共 | — | §7.4.2 |
| — | `c4_379_harvest_payload_verdict_is_ignored`、`c4_379_harvest_exit_zero_with_fail_payload_is_pass` | daemon/tests/harvest.rs | 共 | — | §7.4.3 |
| — | `v4_harvest_evidence_subject_and_provenance_from_job`、`s11_4_llm_payload_without_hashes_is_applied`、`v4_stale_terminal_from_previous_attempt_refused` | daemon/tests/harvest.rs | 共 | — | §7.4.4 |
| F-C5-1～5 | `c5_*`（五條） | daemon/tests/c5.rs | 兩／共 | — | §7.5 |
| F-T4、F-T5 | `s11_8_*` | domain/tests/s11_8_classify.rs | 共 | — | §7.6 |
| F-R1 | `c3_1306_live_recoverable_failures_never_block` | daemon/tests/regression.rs | 兩 | — | §7.7 |
| F-R2 | `c3_1307_long_job_does_not_block_control_plane` | daemon/tests/regression.rs | 兩 | — | §7.7 |
| F-R3 | `c3_1338_live_restart_always_has_exit` | daemon/tests/regression.rs | 兩 | test harness | §7.7 |
| F-R4 | `c3_1170_live_status_shows_exactly_admittable_actions` | daemon/tests/regression.rs | 共 | — | §7.7 |
| F-B1、F-B2 | `s12_6_reserve_bind_settle_once_per_attempt`、`s11_7_settled_reservation_refuses_relaunch` | store/tests/budget.rs | 共 | — | §7.8 |
| F-G1～G3 | `s8_2_*` | daemon/tests/gate_bootstrap.rs | 兩／共 | — | §7.9 |
| — | `m2_adv_08_resync_child_ref_written_in_same_operation` | git/tests/operation.rs＋daemon/tests/core_loop.rs | 兩 | — | §7.10 |
| F-Z1、F-Z2 | `s11_12_zero_paid_calls_argv_subset_of_command_table`、`s11_12_table_outside_command_refused` | daemon/tests/discovery.rs | 兩／共 | — | §8.3 |
| F-A1～A10 | `s17_2_*`、`s11_12_credential_removed_reflected_on_rediscover` | daemon/tests/discovery.rs | 共／兩 | — | §8.4～8.5 |
| — | `s11_12_discover_reports_six_fields_per_harness`、`s11_12_status_agents_equal_availability_table`、`s9_1_discover_skill_support_gates_eligibility` | daemon/tests/discovery.rs | 兩 | — | §8.6～8.7 |
| F-S1～S10 | `s9_6_1_*`、`s9_4_*`、`s9_6_*` | daemon/tests/skills.rs | 兩／共 | — | §9 |
| — | `s9_m3_*`（三條，m3-todo-03） | domain/tests/s9_skill_pinning.rs（追加） | 共 | — | §9.5 |
| — | `s9_2_canonical_skill_fixture_list_valid_and_digest_pinned` | daemon/tests/skills.rs | 共 | — | §9.7 |
| F-W1～W5 | `e7_*`、`s17f_2_worktree_add_failure_keeps_job_ready_and_reports_doctor` | daemon/tests/e7.rs、daemon/tests/worktree.rs | 兩／共 | — | §10.1、§10.4 |
| K1～K11 | `s17f_k<n>_*`（十一條＋`_other_process` 三條） | daemon/tests/crash.rs | 兩 | daemon／Core／wrapper | §10.5 |
| — | `s17f_4_live_condition_one_from_daemon_exit_record` | store/tests/worktree_live.rs | 共 | — | §10.2 |
| — | `s17f_2_unregistered_directory_isolated_not_deleted_live`、`s17f_6_cleanup_zero_after_real_claim_close` | daemon/tests/worktree.rs | 兩 | — | §10.3、§10.6 |
| F-CLI1～6 | §10.7 表 | daemon/tests/cli.rs、domain/tests/m3_decide.rs | 共 | — | §10.7 |
| E0 | `m3_operator_walkthrough_development_claim_end_to_end`、`m3_operator_walkthrough_powershell_smoke` | daemon/tests/walkthrough.rs | Linux／Windows | test harness | §10.8 |
| F-E1～E13 | §11.2～11.3 表 | daemon/tests/monitor.rs、store/tests/notifications_are_hints.rs | 兩／共 | — | §11 |
| F-C6-1～6 | `c6_*` | daemon/tests/c6.rs | 兩／共 | — | §11.5 |
| — | `c6_eight_claims_parallel_tick_budget`（非出關） | daemon/tests/capacity.rs | Linux | — | §11.4 |
| F-SD3 | `s11_2_second_daemon_refuses_to_start` | daemon/tests/lifecycle.rs | 兩 | — | §6.1.1 |
| F-PT5 | `s11_2_linux_setpgid_child_keeps_tree_alive_and_is_killed` | daemon/tests/process_tree.rs | Linux | — | §6.2.3 |
| F-T6 | `job_result_forged_timed_out_with_bad_mac_is_output_invalid` | domain/tests/m3_pure.rs | 共 | — | §7.4.1 |
| F-L10 | `s11_7_keep_for_doctor_ready_job_not_relaunched` | daemon/tests/launch.rs | 共 | — | §6.3 |
| F-L11 | `s7_2_effective_step_only_rewrites_pending_attempts` | domain/tests/m3_pending_ready.rs | 共 | — | §7.2.2 |
| F-P6 | `c8_rediscover_decision_exhaustive_table` | domain/tests/c8_rediscover.rs | 共 | — | §6.7 |
| F-C8-C2、C3 | `c8_c_instance_change_with_live_process_is_not_confirmed_absent`、`c8_c_confirmed_absent_job_is_harvested_and_next_attempt_generation_plus_one` | daemon/tests/c8.rs | 共＋Linux | test harness | §6.7 |
| F-K-confirm2、3 | `c8_confirm_absent_on_unreadable_does_not_delete_worktree`、`c8_confirm_absent_ready_launch_only_abandons` | daemon/tests/inspect.rs | 共 | — | §6.7.2 |
| F-RI4 | `s17c_8_windows_boot_epoch_stable_within_boot` | daemon/tests/lifecycle.rs | Windows | — | §6.8 |
| F-U7～U9 | `s11_6_builder_planted_hook_and_repo_config_never_executed_by_daemon_or_core`、`s11_6_root_measurement_succeeds_on_job_owned_worktree`、`s11_6_payload_symlink_not_followed_by_wrapper` | daemon/tests/uid.rs（WP6：wrapper 讀檔與量測）＋daemon/tests/uid_daemon.rs（WP7／WP12a：worktree add、Core update-ref） | Linux（sudo 版）／共 | — | §6.9.4 |
| — | `test_runtime_root_mode_paths_traversable_by_job_uid` | daemon/tests/uid.rs | Linux（sudo） | — | §12.0 |
| F-CLI4g | `wp9_gap_05_launch_racing_cancel_is_cancelled_and_cleaned` | daemon/tests/cancel.rs | 共 | — | §6.10 |
| F-B3、F-B4 | `ledger_chain_dispatch_supersede_close_pass_ledger_apply`、`launch_after_supersede_does_not_bind_released_reservation` | store/tests/budget.rs | 共 | — | §7.8 |
| F-1302-8～10 | `c4_1302_reviewer_result_measured_and_applied`、`c4_1302_live_installed_binary_on_path_is_history_only`、`c4_1302_non_current_harvest_does_not_raise` | daemon/tests/harvest_1302.rs | 共 | — | §7.4.2 |
| — | `c4_1302_repair_builder_build_id_from_launch_tree`、`c4_1302_synthesized_failure_for_candidate_input_is_history_only_and_repaired`、`c4_1302_reviewer_timeout_with_wrapper_alive_is_applied_timeout` | daemon/tests/harvest_1302.rs | 共 | — | §7.4.1、§7.4.2 |
| — | `c4_379_gate_nonzero_exit_is_completed_with_fail_verdict`、`c4_379_review_verdict_from_findings_not_payload_field` | daemon/tests/harvest.rs＋domain/tests/m3_pure.rs | 共 | — | §7.4.3 |
| F-C5-6、7 | `c5_failure_without_identity_keeps_failure_class`、`c5_alias_table_exact_match_only` | domain/tests/m3_pure.rs | 共 | — | §7.5 |
| — | `v8_r1_live_target_advances_after_local_merge_still_done`、`v8_r2_live_receipt_lost_recovered_without_remerge`、`v8_live_conflict_resolved_ship_tree_is_what_gets_merged` | daemon/tests/core_loop.rs | 共 | Core | §7.10 |
| F-Z3 | `s11_12_shipped_harness_tables_free_commands_disjoint_from_launch` | daemon/tests/discovery.rs | 共 | — | §8.2 |
| F-A6b | `s17_2_unknown_login_resolved_by_real_job_result` | daemon/tests/discovery.rs | 共 | — | §8.4 |
| — | `s11_12_declared_model_without_observation_is_labelled_unverified` | daemon/tests/discovery.rs | 共 | — | §8.7 |
| F-S11～S14 | `s9_4_excluded_files_never_materialized`、`s9_4_cache_entry_content_matches_its_digest`、`s9_6_required_skill_omitted_is_contract_violation`、`s9_6_unreported_usage_harness_ineligible_for_required_skill_stage` | daemon/tests/skills.rs | 共 | — | §9.4、§9.6 |
| — | `s11_7_wrapper_killed_after_runtime_json_is_adopted_then_crash` | daemon/tests/crash.rs | 兩 | daemon | §10.5 |
| F-CLI3c | `s7_decide_succeeds_under_concurrent_unrelated_writes` | daemon/tests/cli.rs | 共 | — | §10.7.3 |
| F-E4b | `s15_notification_event_id_unique_across_transactions` | store/tests/notifications_are_hints.rs | 共 | — | §11.2 |
| F-C6-3b | `c6_malformed_global_snapshot_quarantined_all_claims_keep_next_step` | daemon/tests/c6.rs | 共 | — | §11.5 |

### 12.3 出關條件 → 測試（每條至少一個；全部需在兩平台 CI 綠，平台專屬者在其平台綠）

| 出關 | 測試（全部列出） |
|---|---|
| E1 | `c8_a_core_kill_reattaches_same_attempt_same_generation`、`c8_a_core_kill_mid_harvest_is_atomic`、`c8_b_daemon_sigkill_rediscovers_by_durable_identity`、`c8_b_new_daemon_can_inspect_cancel_collect_without_being_parent`、`c8_b_job_exit_while_daemon_down_is_collected`、`c8_core_singleton_after_daemon_restart`、`s11_5_logs_survive_launcher_death`、`s11_5_terminal_json_half_write_is_never_read`、`s11_3_envelope_five_files_written_durably`、`c8_pid_reuse_start_time_mismatch_is_foreign_and_never_signalled`、`c8_harvest_never_while_tree_alive`、`s17c_8_runtime_instance_reused_across_daemon_restart`、`s11_2_daemon_sigterm_leaves_jobs_running`、`s11_2_second_daemon_refuses_to_start`、`c8_c_instance_change_with_live_process_is_not_confirmed_absent`、`c8_rediscover_decision_exhaustive_table`、`s11_7_keep_for_doctor_ready_job_not_relaunched` |
| E2 | `c5_observed_model_mismatch_is_contract_violation`、`c5_unobservable_identity_is_not_silent_success`、`c5_ignored_option_is_contract_violation`、`c5_failure_without_identity_keeps_failure_class`、`c5_alias_table_exact_match_only`、`c6_malformed_global_snapshot_quarantined_all_claims_keep_next_step`、`c6_executor_config_corruption_blocks_only_dependent_claim`、`c6_missing_cli_marks_doctor_other_harness_continues`、`c6_malformed_snapshot_is_not_persisted_and_projection_survives`、`c6_timeout_classified_timeout_not_unknown`、`c6_one_claim_facts_error_does_not_stop_tick` |
| E3 | `s11_12_status_agents_equal_availability_table`、`s11_12_discover_reports_six_fields_per_harness`、`s11_12_zero_paid_calls_argv_subset_of_command_table`、`s11_12_table_outside_command_refused`、`s11_12_shipped_harness_tables_free_commands_disjoint_from_launch`、`s17_2_unknown_login_resolved_by_real_job_result`、`s11_12_declared_model_without_observation_is_labelled_unverified`、`s17_2_discovery_and_fallback_share_one_table`、`s17_2_*`（八列） |
| E4 | `s9_6_1_status_skill_list_equals_directory`、`s9_6_1_new_skill_visible_to_next_job_without_restart`、`s9_6_1_broken_skill_reported_not_swallowed`、`s9_6_1_every_job_records_list_digest_and_used_skills`、`s9_4_materialized_bytes_match_pinned_digest_and_survive_store_update`、`s9_4_skill_mutated_during_job_is_input_mutation`、`s9_4_excluded_files_never_materialized`、`s9_4_cache_entry_content_matches_its_digest`、`s9_6_required_skill_omitted_is_contract_violation`、`s9_6_unreported_usage_harness_ineligible_for_required_skill_stage`（fake harness 綠不代表真實 harness 滿足 L858，出關報告逐 harness 標示） |
| E5 | `s11_2_linux_process_group_kill_reaches_grandchildren`、`s11_2_linux_setpgid_child_keeps_tree_alive_and_is_killed`、`s11_2_linux_daemon_kill_does_not_hup_job`（Linux）、`s11_2_windows_job_object_survives_daemon_exit_and_reopens_by_name`、`s11_2_windows_job_object_contains_grandchildren`（Windows；只有 Job Object 方案算數，§6.6.3） |
| E6 | `s15_3_unix_socket_query_round_trip`（Linux）、`s15_3_named_pipe_query_round_trip`（Windows）、`s15_2_events_after_cursor_replay_then_live_no_gap`、`s15_2_event_written_in_same_transaction_as_state_change`、`s15_2_cursor_replay_has_no_gap_under_concurrent_writes`、`v7_delete_notifications_leaves_query_unchanged_m3`、`s15_version_mismatch_rejected`、`s15_1_query_reads_persisted_view_only`、`s15_notification_event_id_unique_across_transactions` |
| E7 | `e7_builder_branch_switch_is_branch_mutation`、`e7_builder_unregistered_worktree_is_branch_mutation_and_isolated`、`e7_builder_seed_metadata_edit_is_input_mutation`、`e7_readonly_job_detached_head_is_not_violation` |
| E8 | `s9_2_canonical_skill_fixture_list_valid_and_digest_pinned`（＋owner 人工確認紀錄） |
| E9 | `s11_12_credential_removed_reflected_on_rediscover` |
| E0 | `m3_operator_walkthrough_development_claim_end_to_end`、`m3_operator_walkthrough_powershell_smoke` |
| S5（範圍，regression） | `c3_1306_live_recoverable_failures_never_block`、`c3_1307_long_job_does_not_block_control_plane`、`c3_1338_live_restart_always_has_exit`、`c3_1170_live_status_shows_exactly_admittable_actions` |
| S3（信任與多 UID） | `s11_6_*`（九條，含 hook／repo config 不被執行、root 量測成功、payload symlink 不跟隨）、`s11_4_terminal_mac_mismatch_is_output_invalid`、`s11_4_runtime_dir_not_writable_by_job_uid`、`job_result_forged_timed_out_with_bad_mac_is_output_invalid`、`s17c_8_windows_boot_epoch_stable_within_boot` |
| S7（CLI） | §10.7 F-CLI1～6、F-CLI3c |
| S8（worktree） | K1～K11（＋三條 `_other_process`）、`s17f_6_cleanup_zero_after_real_claim_close`、`s17f_2_unregistered_directory_isolated_not_deleted_live`、`s17f_2_worktree_add_failure_keeps_job_ready_and_reports_doctor` |
| #1302／gate verdict（m2 §13.3 承接） | `c4_1302_live_*`（含 installed binary）、`c4_1302_reviewer_result_measured_and_applied`、`c4_1302_non_current_harvest_does_not_raise`、`c4_379_harvest_payload_verdict_is_ignored`、`c4_379_gate_nonzero_exit_is_completed_with_fail_verdict`、`c4_379_review_verdict_from_findings_not_payload_field` |
| 本機 Merge（Q-16；L1072） | `git_merge_local_cas_receipt`、`v8_r1_live_target_advances_after_local_merge_still_done`、`v8_r2_live_receipt_lost_recovered_without_remerge`、`v8_live_conflict_resolved_ship_tree_is_what_gets_merged` |
| §11.7 launch 重查／pending Ready／budget | `s11_7_launch_refused_when_any_recheck_fails`、`s7_2_pending_ready_job_not_redispatched`、`s12_reserve_not_duplicated_on_refused_launch`、`s7_2_effective_step_only_rewrites_pending_attempts`、`ledger_chain_dispatch_supersede_close_pass_ledger_apply`、`launch_after_supersede_does_not_bind_released_reservation`、`wp9_gap_05_launch_racing_cancel_is_cancelled_and_cleaned` |

### 12.4 M2 承接測試（m3-todo、m2-adv、§13.8 M3 待辦）
`fixture_only_entrypoints_not_called_outside_fixture_writer`（m3-todo-01／wp4-dev-03）；`s7_2_core_loop_always_passes_git`（m3-todo-02／wp5-dev-07）；`s9_m3_*`（m3-todo-03／wp5-dev-13 殘餘缺口）；`wp6_dev_03_m3_review_surfaces_exclude_base`（m3-todo-04／wp6-dev-03）；`c4_379_harvest_*`、`c4_379_gate_nonzero_exit_is_completed_with_fail_verdict`、`c4_379_review_verdict_from_findings_not_payload_field`（m3-todo-05／wp6-dev-04；gate 版與 review 版分開）；`v4_harvest_evidence_subject_and_provenance_from_job`（m2-adv-01／02）；`m2_adv_08_resync_child_ref_written_in_same_operation`（m2-adv-08 前半；Archive 後半再推）；`s17f_4_live_condition_one_from_daemon_exit_record`、`s17f_4_condition_with_exit_matches_m2_on_234`（m2-adv-16）；`wp9_gap_05_*`（wp9-gap-05）。

### 12.5 CI 步驟（WP0）
- Linux：既有五 gate＋`cargo test -p thala-daemon --features test-support`＋`cargo clippy -p thala-daemon --target x86_64-pc-windows-gnu --all-targets -- -D warnings`＋**root 模式步驟**（不以 root 跑 cargo，避免在 runner 的 `CARGO_HOME`／`target/` 留下 root 擁有的檔案）：(1) 以 runner 身分 `cargo test -p thala-daemon --features test-support --no-run --message-format=json`，從輸出取 `uid`、`uid_daemon` 兩個測試執行檔路徑；(2) `sudo groupadd`／`useradd` 建立固定 UID／GID 的 builder、reviewer、core persona；(3) `sudo env -u SUDO_UID -u SUDO_GID -u SUDO_USER <test-exe> --ignored`（兩個執行檔各一次；涵蓋 F-U1、F-U3、F-U4、F-U7～F-U9 sudo 版、F-T2、`test_runtime_root_mode_paths_traversable_by_job_uid`；清除 `SUDO_*` 以模擬 production root daemon）；runner 無 sudo 時該步驟失敗即視為 CI 設定問題，不靜默跳過＋`ci_crash_point_compiled_out_without_feature`（`cargo build -p thala-daemon --release --target-dir target/no-test-support` 後 grep 二進位）＋`cargo tree -p thala-daemon -e normal,features` 斷言不含 `thala-store feature "fixtures"`＋`linux_` 測試實際執行數 > 0（解析 pretty 輸出）。
- Windows：既有 `cargo test --workspace`＋`cargo test -p thala-daemon --features test-support`＋記錄並斷言 `$PSVersionTable.PSVersion ≥ 7.4`＋`windows_` 測試實際執行數 > 0（解析 pretty 輸出；G17；避免 `cfg(windows)` 測試在 Linux 編譯掉而假綠）。
- 兩平台 `PROPTEST_CASES=512` 不變。

---

## 13. 工作包（WP）

分支 `feature/m3-core`（自 M2 出關的合併結果分出，由編排者決定）；每包 `THALA_FEATURE=feature/m3-core scripts/wt.sh add <pkg>`，一包一 owner、一包一 worktree（並行 subagent 必須各自 worktree）；合併後 push 讓 Linux＋Windows job 跑在每次合併結果上。Codex sandbox 不能寫 `.git`：各包留在 worktree，由回收腳本提交。

### 13.1 RULES（沿 m2 §12，追加）
- **型別層先成單包（WP1）**：只含 additive 宣告與自含純函式及其表驅動／property 測試；不含任何 I/O；擁有修補 M1／M2 struct literal 與 exhaustive match 構造點的授權（§13.2 第 2 列）。**pub 型別的擁有權**（審查回應第 33 條）：thala-domain 的全部新 pub 型別由 WP1 交付；thala-store、thala-git、thala-daemon 的 pub 型別由該 crate 的擁有包依 §4.9～§4.11 宣告交付（例：`HarvestOutcome`／`DispatchRecord` 由 WP4、`GitWorktreeRecord` 由 WP5、`DaemonConfig`／`CrashPoint` 由 WP6），名稱必須已在 §4.X 或 §4.9～§4.11 的 code block 中；規格外的新 pub 型別一律走 `spec_gaps` 回報編排者。
- **store 拆兩包**（G18）：WP2 只動 SQL 與 migrate／schema／immutability 常數（不依賴 domain 新型別，可與 WP1 平行）；WP4 才寫 store API（依賴 WP1、WP2），testkit 呼叫點同包修補。
- WP1～WP15 不得修改 `Cargo.toml`／`Cargo.lock`／各 crate `lib.rs` 的 `mod` 宣告／`naming.rs`／`naming_lint.rs`／`.github/**`／`scripts/gates.sh`／changelog；全部由 WP0 一次處理：預先宣告全部模組為空檔（thala-daemon 全部模組、thala-domain `pub mod agent;`、**thala-git `pub mod worktree; pub mod refs;`**）、寫好 thala-daemon 的完整依賴（§2.1，含 getrandom）、`[lints]`、`[features] test-support`、`windows-sys` features（含 Security_Authorization、System_Registry）、四個 `[[bin]]`、需要 fake harness 的整合測試的 `[[test]] required-features = ["test-support"]`、thala-store `[features] fixtures`、testkit 的 store feature 依賴。例外：`migrate.rs`／`schema.rs`／`immutability.rs`／`tests/migration.rs`／`tests/immutability.rs`／`tests/constraints.rs` 由 WP2 定稿。
- 平行包的交付檔案互斥（下表）。`crates/thala-daemon/tests/common/` 由 WP6 建立骨架，之後各包只**追加**新檔，不改既有 helper 簽名。`core_loop.rs` 由 WP10 擁有，WP12b 只在檔尾追加 `cleanup` 子模組。`src/worktree.rs` 由 WP12a 建立（建立與登記），WP12b 只追加刪除、隔離、prune、E7 偵測函式。
- **故障 fixture 先行**：每包先提交該包負責的故障 fixture（預期紅），再實作到綠；驗收紀錄附「先紅後綠」的 commit 對。驗收欄只列該包交付檔案能獨立變綠的斷言；跨包的端到端斷言標「半邊」，在後續包驗收（§12.2 檔案欄標兩半）。
- 不得修改 M1／M2 既有 fixture 的期望值；additive 欄位造成的 struct literal 修補只加欄位或 `..` 預設。
- 每包驗收 = 該包測試在 worktree 全綠＋五 gate＋`cargo test -p thala-daemon --features test-support` 全綠＋merge／push 後 Linux 與 Windows job 皆綠（附 run URL）；標〔Win〕的包另須在 Windows job log 中看到其 `windows_` 測試實際執行數 > 0（G17）。本機為 WSL2，Windows 行為以 CI windows-latest 為唯一證據。
- 複雜度標記：〔跨〕跨 crate；〔I/O〕碰檔案／子程序／socket；〔Win〕碰 Windows 專屬行為。標兩項以上者為高複雜，依 owner 10-09 規則從第 1 輪起加 astra 對抗審查（每題至多 8 輪）。
- changelog 只由最後一包更新（`changelog.d/m3-core.md`）。

### 13.2 需編排者授權的 M1／M2 既有檔變更（規格工作流不自授權）

| # | 檔 | 變更 | 承擔 WP |
|---|---|---|---|
| 1 | `crates/thala-domain/src/naming.rs`、`crates/thala-domain/tests/naming_lint.rs` | §3 新列；`EXACT_WHITELIST` 為 m1∪m2∪m3 排序集合；`MARKDOWN_FILES`、`spec_type_names`、L622–623 讀檔處、`no_pub_type_alias_for_new_types` 前綴；新 lint `m3_spec_prose_types_are_declared`；`JobSkillUsage` 的 SQLite 位置更正為 `job_results.used_skills_json` | WP0 |
| 2 | M1／M2 struct literal 與 exhaustive match 構造點；**`crates/thala-domain/src/next_step.rs` 私有 `fn input_manifest`（:4299 起，skill digest 呼叫在 :4333）與 `crates/thala-domain/src/job.rs` `input_manifest_covers_stage`（:95）** | `SnapshotBody::AgentCapability.discovered`、`SubscriptionAvailability` 兩欄、`ClaimFacts` 兩欄、`GitOperation.child_candidate`；m3-todo-03 的呼叫點**確定**改為 `stage_required_skill_digests_with_adopted(stage, &list, facts.adopted_skill_list.as_ref())`（無法在 Core 包裝層完成，§4.7；`adopted == None` 時逐值等同 M2，回歸 property `s9_m3_without_adopted_list_matches_m2_behavior`）；這是 §1.4「不改 M1 推導」的唯一例外 | WP1 |
| 3 | `crates/thala-store/src/{migrate,schema,immutability}.rs`、`tests/{migration,immutability,constraints}.rs` | 0004 一列、七表（runtime_instances、process_tree_exits、job_cancel_requests、derived_views、answer_requests、launch_refusals、isolated_snapshots）、全部 trigger、`notifications_event_id_unique` 索引、m2-adv-06 insert guard 重建；§5.0 五條寫死版本的測試改為 4／5、表數 32 | WP2 |
| 4 | `crates/thala-store/src/write.rs` `insert_notification`、`classify_worktree_directory`、`close_claim`、`admit`、`record_git_operation_result`（含 `MergeReceipt`）；`tests/notifications_are_hints.rs` seed | event_id 必填、同交易 hint、close 時取消與合法收帳（Bind→Settle(0)→Release）、answer_requests 結案、Resync 子代 ref；seed 補欄（只補輸入） | WP4 |
| 5 | `crates/thala-store/Cargo.toml`、`crates/thala-testkit/Cargo.toml` | `fixtures` feature；testkit 啟用 | WP0（Cargo）／WP4（cfg 標註） |
| 6 | `crates/thala-store/src/write.rs`（`insert_claim_facts` 空殼） | 刪除 | WP4 |
| 7 | `crates/thala-domain/src/worktree.rs` | 新增函式 `worktree_condition_with_exit`（M2 `worktree_condition` 不改） | WP1 |
| 8 | `crates/thala-git/src/operation.rs`；`crates/thala-git/src/git_env.rs`（共用 command 建構）；`crates/thala-git/tests/operation.rs:398` `git_unimplemented_operations_are_rejected_not_unknown` | Merge 實作（受測 ship commit 的 CAS 更新＋`MergeReceipt`）、Resync 子代 ref；共用 command 建構追加 §6.9.4 的 `core.hooksPath`／`core.fsmonitor`／`safe.directory` 參數與 `GIT_ATTR_NOSYSTEM`；既有測試迴圈改為 `[CreatePullRequest, CloseIssue, Archive]`（B-3、G10），Merge 由 `git_merge_local_cas_receipt` 覆蓋 | WP5 |
| 9 | `.github/workflows/tests.yml`、`scripts/gates.sh`、`.project-policy.yml` | §12.5 新步驟、禁字擴充（libc／windows-sys／getrandom 只查直接依賴）、root 模式步驟（預建測試執行檔＋persona 建立）、`ci_crash_point_compiled_out_without_feature`、`windows_`／`linux_` 測試數斷言（pretty 輸出）、pwsh ≥ 7.4 斷言 | WP0 |
| 10 | `Cargo.toml`（workspace） | members 加 thala-daemon；`libc`、`windows-sys`、`getrandom` workspace 依賴 | WP0 |
| 11 | `crates/thala-testkit/src/builders.rs`、新檔 `crates/thala-testkit/plans/development_m3_local.json` | `development_m3()`、`with_exited_process_tree`、`with_adopted_skill_list`、`with_pending_ready_job`；plan 變體（Q-37） | WP1 |
| 12 | （**條件式，只在 owner 對 Q-43 裁定採行時**）`crates/thala-domain/src/job.rs` `accept_job_result`（:278–284）與 0002 trigger `job_results_build_id_mismatch_is_history_only` | BuildId 判定限定 `outcome='completed'`（trigger 以 0004 DROP＋重建，只改 WHEN）；未裁定前不動，依 §7.4.1 末段的 M2 既有路徑 | WP1／WP2（若採行） |

### 13.3 工作包表（17 包）

| # | 工作包 | 前置 | 交付檔案（互斥） | 驗收（具名測試） | builder | 複雜度 |
|---|---|---|---|---|---|---|
| WP0 | `m3-skeleton` | M2 出關；`docs/m3-spec.md` 審定版 commit | 根 `Cargo.toml`、`crates/thala-daemon/{Cargo.toml, src/lib.rs（全部 mod 空檔）, src/bin/*.rs（空 main）, harness/*.json（初版：只有 Version）}`、`thala-domain/src/lib.rs`（`pub mod agent;`）、`thala-git/src/lib.rs`（`pub mod worktree; pub mod refs;` 與兩個空檔）、store／testkit `Cargo.toml`、`naming.rs`、`tests/naming_lint.rs`、`tests.yml`、`gates.sh`、`.project-policy.yml`、`crates/thala-daemon/tests/lint.rs`（`unsafe_only_in_platform_modules`、`daemon_reads_env_only_in_bin_main`）；掛點重新 grep 報告（§14.6 一列） | 五 gate 全綠（空 crate）；`markdown_docs_pass_naming_lint`／`spec_types_are_whitelisted`／`m3_spec_prose_types_are_declared`（含 m3-spec）；兩 lint 綠；CI 新步驟存在且綠 | haiku | 低〔跨〕 |
| WP1 | `m3-domain-types` | WP0 | `thala-domain/src/agent.rs`；`job.rs`、`snapshot.rs`、`resource.rs`、`skill.rs`、`facts.rs`、`worktree.rs`、`projection.rs`、`decision.rs`、`git_operation.rs` additive；`next_step.rs`／`job.rs` 的 m3-todo-03 呼叫點（§13.2 第 2 列）；domain tests（`c8_rediscover.rs`、`s11_8_classify.rs`、`m3_pure.rs`、`m3_pending_ready.rs`、`m3_decide.rs`、`wp9_gap_05.rs`、`s9_skill_pinning.rs` 追加）；testkit `builders.rs`、`plans/development_m3_local.json`；M1／M2 構造點修補 | §12.1 A 全部綠（含 F-P6、F-T6、F-L11、F-C5-6、F-C5-7）；M1＋M2 既有測試全綠；purity lint 綠；workflow hex 不變；clippy 綠 | codex | 中〔跨〕 |
| WP2 | `m3-store-schema-0004` | WP0（與 WP1、WP3 平行） | `migrations/0004_m3.sql`、`migrate.rs`、`schema.rs`、`immutability.rs`、`tests/{migration,immutability,constraints}.rs` | §12.1 B 的 migration／trigger 部分（含 answer_requests、isolated_snapshots、process_tree_exits reason CHECK、event_id UNIQUE）；`v3_database_migrates_to_v4_preserving_rows`；M2 store 測試仍綠 | codex | 中 |
| WP3 | `m3-windows-spike` | WP0（與 WP1、WP2 平行） | `thala-daemon/src/platform/{windows_job.rs, windows_pipe.rs}`、`tests/windows_spike.rs`；§6.6.3 決策紀錄（§14.6 一列） | §12.1 F 五條在 windows-latest 實際執行（數 > 0）：通過，或依 §6.6.3 採第一備援；第一備援亦失敗 → 停下回報計畫衝突（不得改用非 Job Object 方案）；Linux windows-target clippy 綠 | codex | 中〔Win〕 |
| WP4 | `m3-store-api` | WP1、WP2 | `write.rs`（§5.4 全部入口、`insert_notification_tx`、fixture cfg、刪空殼、close／admit 追加、Resync 子代 ref、answer_requests、launch_refusals、isolate_snapshot）、`facts.rs`（`load_claim_facts_with_runtime`、`claim_facts_digest`、`adopted_skill_list`、monitor 讀取入口、`load_launchable_jobs`、`load_uncollected_launched_jobs`、`load_process_tree_exits`）、`connection.rs`（`StoreError::StateOwnershipMismatch`、`open_read_only`）、store tests（`harvest.rs`、`dispatch.rs`、`budget.rs`、`worktree_live.rs`、`fixture_gate.rs`、`dual_writer.rs`、`notifications_are_hints.rs`）；testkit `fixture_writer.rs` 呼叫點 | §12.1 B 其餘全部（含 F-H3、F-L5～L8 store 半邊、F-B1～B4、F-E2、F-E3、F-E4b、F-E6、F-E7、`answer_question_not_stale_after_unrelated_claim_write`、`record_runtime_instance_refuses_while_previous_instance_jobs_unconfirmed`、`s5_dual_writer_stress_no_busy_error`、`fixture_only_entrypoints_not_called_outside_fixture_writer`）；M1＋M2 both-path 測試全綠 | codex | 中高〔跨〕 |
| WP5 | `m3-git-adapter-ext` | WP1（與 WP4 平行） | `thala-git/src/{worktree.rs, refs.rs}`（WP0 已宣告的空檔）、`operation.rs`（Merge、Resync 子代 ref）、`git_env.rs`（§6.9.4 參數）、thala-git tests（§12.1 D；`operation.rs` 既有測試修改） | §12.1 D 全部（含 `git_commands_carry_hooks_path_and_safe_directory`、`git_tracked_unchanged_ignores_filters_and_external_diff`）；兩平台真跑 | codex | 中〔I/O〕〔Win 路徑〕 |
| WP6 | `m3-daemon-platform` | WP1、WP3、WP5 | `thala-daemon/src/{config.rs, envelope_io.rs, wrapper.rs, crash_point.rs, platform/mod.rs, platform/unix.rs, platform/windows.rs, agents/mod.rs（AgentPort 骨架、CollectedFacts、命令表載入與 §8.2 靜態檢查、fake adapter）}`、`src/bin/thala-fake-harness.rs`、`tests/common/*`（`TestRuntime`（含 root 模式布局）、fake scenario、條件輪詢、supervisor）、`tests/{envelope,process_tree,inspect,uid,exit_fidelity,trust}.rs` | **只列 wrapper／process tree 層斷言**：F-SH1、F-H0、F-H1（只有 `.tmp`）、F-H4（只有 `.tmp`、無 runtime.json）、F-H5、F-T1（MAC 計算與比對函式）、F-T2（sudo）、F-T3、F-X1～X3（terminal `exit_code`、shell 前置檢查函式）、F-PT1（kill_tree 後 session 清空）、F-PT3～PT5、F-P1、F-P2（inspect 結果）、F-U1（job shell uid、目錄權限；sudo）、F-U2、F-U7（wrapper 量測不執行植入的 filter）、F-U9、`test_runtime_never_points_at_real_home`、`test_runtime_root_mode_paths_traversable_by_job_uid`、`unsafe_only_in_platform_modules` | codex | **高**〔I/O〕〔Win〕 |
| WP12a | `m3-worktree-create` | WP4、WP5 | `thala-daemon/src/worktree.rs`（intent → add → Created、K1／K2 補完、add 非 crash 失敗處置、§6.9.4 參數）、`tests/worktree.rs`（建立部分） | K1、K2 的函式層半邊（以預置 intent／目錄狀態呼叫補完與對帳；以真 daemon abort 的端到端版在 WP7）、F-W5、`s17f_2_unregistered_directory_isolated_not_deleted_live`（啟動對帳的建立側）、F-U8 的 `worktree add` 半邊（sudo） | codex | 中高〔I/O〕〔Win 路徑〕 |
| WP7 | `m3-launch-rediscover-cancel` | WP4、WP6、WP9、WP12a | `thala-daemon/src/{launch.rs, rediscover.rs, cancel.rs}`、`src/bin/thala-daemon.rs`（單例鎖、啟動序列、runtime instance 閘門、迴圈、Core 監督、zombie 回收、優雅關閉、就緒檔、sidecar 所有權）、`tests/{launch,crash,c8,cancel,lifecycle,uid_daemon}.rs`、`tests/inspect.rs` 追加；launch 使用 WP6 的 fake adapter（真 adapter 由 WP8 交付） | F-L0～L4、F-L10、K1、K2（端到端）、F-SD1～SD3、F-P1／F-PT1 的 cancel 半邊、F-P3、F-K-refuse（daemon 半邊）、F-C8-A1（以 stub Core：只做 harvest 的最小 Core，WP10 後換真 Core 重跑）、F-C8-B1～B3、F-C8-C1、F-C8-C2、F-CL1、F-CL2、F-RI1、F-RI2、F-RI4、F-U3、F-U4（sudo）、F-U5、F-U6、F-CLI4b、F-CLI4f、F-PT2 端到端、F-X3 的 doctor 半邊、`s11_7_wrapper_killed_after_runtime_json_is_adopted_then_crash`、`daemon_calls_only_runtime_writer_entry_points` | codex | **高**〔跨〕〔I/O〕〔Win〕 |
| WP8 | `m3-agent-discovery` | WP4、WP6（與 WP7、WP9、WP11 平行） | `thala-daemon/src/agents/{codex,claude,agy}.rs`、`harness/*.json`（marker 表與付費旗標黑名單初版）、`tests/discovery.rs` | F-Z1～Z3、F-A1～A8、F-A6b、F-C5-5、`s11_12_discover_reports_six_fields_per_harness`、`s17_2_discovery_and_fallback_share_one_table`、`s9_1_discover_skill_support_gates_eligibility`、`discover_cannot_reach_launch_command_builder` | codex | 中高〔I/O〕 |
| WP9 | `m3-skill-scan` | WP4、WP6（與 WP8、WP11 平行） | `thala-daemon/src/skills.rs`（掃描、快取 tmp→重算→rename、抽驗、materialization、執行後全量重算）、`tests/skills.rs`、`tests/fixtures/canonical-skills/**`、`canonical-skills.json` | F-S1（掃描半邊）、F-S3、F-S5、F-S7、F-S8、F-S10、F-S11、F-S12、`s9_2_canonical_skill_fixture_list_valid_and_digest_pinned` | codex | 中〔I/O〕〔Win symlink〕 |
| WP10 | `m3-core-loop-harvest` | WP5、WP7、WP8、WP9 | `thala-daemon/src/{core_loop.rs, harvest.rs}`、`src/bin/thala-core.rs`、`tests/{core_loop,harvest,harvest_1302,c5,gate_bootstrap,regression,c6}.rs`；testkit `wp6_dev_03_*` | F-C8-A1／A2（真 Core）、F-C8-C3、F-H1／F-T1 的收取半邊、F-H2、F-L5～L8（整合）、F-L11 整合、F-X1／X2 的 verdict 半邊、F-1302-1～10、`c4_1302_repair_builder_build_id_from_launch_tree`、`c4_1302_synthesized_failure_for_candidate_input_is_history_only_and_repaired`、`c4_1302_reviewer_timeout_with_wrapper_alive_is_applied_timeout`、`c4_379_*`（四條）、`v4_*`、`s11_4_llm_payload_without_hashes_is_applied`、F-C5-1～4、F-C5-6、F-G1～G3、F-R1、F-R2、F-C6-1、2、3、3b、4、5、F-A9、F-S2、F-S4、F-S6、F-S9、F-S13、F-S14、F-CLI4c、F-CLI4d、F-CLI4g、F-K-confirm（收取半邊）、`v8_r1_*`、`v8_r2_*`、`v8_live_conflict_*`、`s7_2_core_loop_always_passes_git`、`m2_adv_08_*`（端到端）、`core_and_cli_do_not_call_runtime_writer_entry_points` | codex | **高**〔跨〕〔I/O〕 |
| WP11 | `m3-monitor-transport` | WP3、WP4、WP6（與 WP7～WP10 平行；測試以 store 入口直接寫 `derived_views`） | `thala-daemon/src/monitor/*`、`tests/monitor.rs`、`tests/c6.rs` 追加 F-C6-6、`tests/lint.rs` 追加 `s15_1_monitor_server_does_not_reference_derivation` | F-E1、F-E4、F-E5、F-E8～E11、F-C6-6、F-R2 的 monitor 半邊；Windows Named Pipe 實跑（目前使用者 SID 的安全描述） | codex | **高**〔I/O〕〔Win〕 |
| WP12b | `m3-worktree-cleanup` | WP10、WP12a | `src/worktree.rs` 追加（刪除序列、manual_recovery 的隔離搬移、prune、E7 偵測）、`core_loop.rs` 檔尾 `cleanup` 子模組、`tests/e7.rs`、`tests/worktree.rs` 追加、`tests/crash.rs` 追加 K3～K11 | K3～K11（＋三條 `_other_process`）、F-W1～W4、F-K-confirm2、`s17f_6_cleanup_zero_after_real_claim_close`、F-U7（Core update-ref 半邊，sudo） | codex | **高**〔跨〕〔I/O〕〔Win 路徑〕 |
| WP13 | `m3-cli-doctor` | WP10、WP11（與 WP12b 平行） | `thala-daemon/src/cli.rs`、`src/bin/thala.rs`、`tests/cli.rs`、`tests/regression.rs` 追加 F-R3、F-R4、`tests/cancel.rs` 追加 F-CLI4 | F-CLI1～6、F-CLI3c、F-CLI4、F-R3、F-R4、F-E12、F-E13、F-K-confirm、F-K-confirm3、F-A10、`s11_12_status_agents_equal_availability_table`（E3 本體）、`s11_12_declared_model_without_observation_is_labelled_unverified`、`s9_6_1_status_skill_list_equals_directory`（CLI 版）、`m3_status_and_doctor_render_without_rust_identifiers` | codex | 中高〔跨〕〔I/O〕 |
| WP14 | `m3-c6-e2e-walkthrough` | WP12b、WP13 | `tests/walkthrough.rs`、`tests/capacity.rs` | `m3_operator_walkthrough_development_claim_end_to_end`、`m3_operator_walkthrough_powershell_smoke`、`c6_eight_claims_parallel_tick_budget` | codex | 中〔Win smoke〕 |
| WP15 | `docs-m3-spec-final` | WP1～WP14 | `docs/m3-spec.md` §14.6 偏差表對齊、`changelog.d/m3-core.md`、`CHANGELOG.md [Unreleased]`、README Usage（daemon／Core／CLI 啟動、設定檔範例只用 `$HOME` 與相對路徑、git ≥ 2.38、pwsh ≥ 7.4、測試 feature）、M3 出關報告（E0～E9 對照與兩平台 run URL、Windows spike 決策、canonical skills owner 確認紀錄、§14.5 owner 輸入狀態、逐 harness 的 E4 第四項實況） | 五 gate＋naming lint；全部 §12.3 測試在兩平台綠的 run URL 清單 | haiku | 低 |

### 13.4 平行度與關鍵路徑
`WP0 → {WP1, WP2, WP3} → {WP4, WP5} → {WP6, WP12a} → {WP8, WP9, WP11} → WP7 → WP10 → {WP12b, WP13} → WP14 → WP15`（WP6 需 WP1、WP3、WP5；WP12a 需 WP4、WP5；WP7 需 WP4、WP6、WP9、WP12a；WP8、WP9 需 WP4、WP6；WP11 需 WP3、WP4、WP6）。共 **17 包**（WP12 拆為 WP12a 建立、WP12b 清理，消除合成稿 WP7 → WP12 → WP10 → WP7 的依賴循環；審查回應第 21 條）；高複雜五包（WP6、WP7、WP10、WP11、WP12b），中高四包（WP4、WP8、WP12a、WP13）。關鍵路徑：WP0→WP1→WP5→WP6→WP9→WP7→WP10→WP12b→WP14→WP15。

### 13.5 前置裁決（WP 開工前至少要有答案）
WP0 前：Q-20（crate 切法）、Q-21（不引入 Tokio）、Q-25（unsafe 策略）。WP1 前：Q-03、Q-11、Q-18、Q-19、Q-28、Q-29、Q-36、Q-38、Q-43、Q-44。WP2 前：Q-09、Q-13、Q-23、Q-39。WP3 前：Q-06、Q-26。WP6 前：Q-05、Q-17、Q-27、Q-32。WP8 前：Q-22（至少 Version 命令與 model 宣告清單）。WP10 前：Q-10、Q-12、Q-37。WP13 前：Q-07、Q-30、Q-41、Q-42。WP11 前：Q-08、Q-31。其餘可隨包裁決（Q-45 於 WP15 出關報告前）。

### 13.6 對 M1／M2 規格文字的對齊需求（不由本工作流修改；請編排者處理）
- m2 §10.1 散文 `worktree_intent_for(job, stage, claim, root)` 四參數，與 m2 §4.6 及程式（`crates/thala-domain/src/worktree.rs:23–29`）五參數不一致；M3 一律五參數。
- m2 §1.4 L151「（M3 live GitHub）」與計畫 §18 不一致（§0.5-6）；建議改為「M4（L2154）」。
- m2 `classify_directory`「intent 無 Created、目錄不存在 → 回收」在 M3 daemon 層先嘗試補完（K1、Q-35）；domain 函式不改，建議 m2 §10.1 加註「daemon 可先補完」。
- m2-adv-08 處置欄「Resync／Archive 產物由 adapter 在同一操作內保存 ref 列 M3 待辦」：M3 只承接 Resync，Archive 隨 Archive live 再推（§0.2）。
- `naming.rs` 對 `JobSkillUsage` 的 SQLite 位置標註（snapshots(kind='skill_list')）與實際（job_results.used_skills_json）不一致（§9.6）。
- 範圍筆記附錄 A 對 `crates/thala-domain/src/job.rs` 的行號已過期約 +20，本規格以 2026-10-10 grep 為準，WP0 再 grep。

---

## 14. 風險與開放問題

### 14.1 暫定裁決表（範圍筆記 §4 Q-01～Q-24 逐條＋合成稿新增 Q-25～Q-42＋對抗審查後新增 Q-43～Q-45；全部「待 owner 複核」）

| Q | 問題（摘要） | 採用方案 | 理由／對計畫原文的影響 | 對 owner 的提問 | 狀態 |
|---|---|---|---|---|---|
| Q-01 | agent discovery 的 M3／M4 分界（L1010、L1012、L2142、L2124） | 採編排者 (a)：daemon 啟動時盤點一次＋每次 launch 前重讀免費額度（L1543）＋`thala status` 觸發即時 discover（CLI 先 discover 寫 snapshot，再以查詢讀投影）；定期刷新留 M4 | 與 L1010／L2142 字面相容；status 的兩步分離保住 L1420「查詢只讀」；無計畫衝突 | CLI 寫 snapshot 是否可接受（L1012 寫 daemon 盤點）？「launch 前重讀」屬 M3 是否確認？ | 待 owner 複核 |
| Q-02 | skill 掃描時機與執行者（L835、L838、L2142、L2840） | **修正編排者 (a)**：**Core** 在啟動時與**每個 tick 推導前**掃描（daemon 不掃）；digest 不變不寫 snapshot；(size, mtime, ctime) 快取只作加速、每 60 tick 全量重算；launch 前 daemon 只重查 pinned 清單與快取並 materialize | 「launch 前掃描」無法讓新 skill 進入下一個 job：job 的 skill_list_digest 在推導時決定且不可變（m1 L1442、`jobs_binding_immutable`）；E4-2 需要掃描在推導之前。**對計畫的影響**：偏離 L835「daemon 啟動時與定期掃描」的執行者（改由 Core），並提前 M4 L2142 的 skill 定期刷新部分（§0.5-24）；多 UID 下 skills root 須對 Core UID 可讀 | 接受執行者改為 Core 與提前？Core 不活動時不掃描是否可接受 | 待 owner 複核 |
| Q-03 | discover 六欄的持久化（m2 §1.4 L152） | 採 (a)：`SnapshotBody::AgentCapability` additive `discovered: Vec<DiscoveryRecord>`（`skip_serializing_if` 空）；`SubscriptionAvailability` additive 兩個 reset 欄；不加 SnapshotKind | `Snapshot` 反序列化重算 id：不 skip 則既有列讀不回；以 round-trip 測試證明舊 id 不變；無計畫衝突 | 是否接受 `quota_readable` 放在 `DiscoveryRecord` 而非 `SubscriptionAvailability` | 待 owner 複核 |
| Q-04 | 無容器的 C8-B 重啟者（L288–290；L1745） | 採 (a)：測試 harness 扮演 supervisor；production M3 為前景 daemon，重啟由使用者／外部工具負責；Core 由 daemon 監督重啟（backoff、單例） | C8-B 的 PID 1／tini 條件屬 M4 容器拓樸；M3 驗的是「新 daemon 不需是 parent 也能 rediscover／inspect／cancel／collect」，與重啟者是誰無關。M3 的 C8-B 為非容器版，M4（L2162）容器內重驗 | M3 以 harness supervisor 通過 C8-B 是否算滿足 §18 L2106 | 待 owner 複核 |
| Q-05 | 多 UID（L960、L1791、L2104） | 採 (a)：Linux-only；daemon `euid==0` 且設定齊全才切 UID（std `CommandExt::uid/gid`），否則同 UID＋diagnostic；Windows 計畫未定義，同帳號；CI 以 sudo 步驟真驗（F-U1）；planner 與 reviewer 同層；candidate-test UID 留 M4 | 非容器切 UID 需 root；同 UID 時的信任降級見 Q-36。S3「多 UID」在 M3 為條件式落地（§0.5-16） | Windows 的等價物（不同帳號／restricted token）是否屬 M7；planner 的 UID 層級 | 待 owner 複核 |
| Q-06 | Windows Job Object 不隨 Core 死（L1032；§22.1 L2781） | 採 (a)＋強化（G8）：不設 KILL_ON_JOB_CLOSE、不允許 breakaway；名稱含 runtime instance、job@attempt、nonce（可由 SQLite 欄位重建）；daemon 先建具名 job 並持有 handle、一般 spawn wrapper，**wrapper 第一個動作把自己 assign 進 job** 並自持 handle（不用 CREATE_SUSPENDED／ResumeThread：std 不公開主執行緒 handle）；daemon 見 runtime.json 後才關 handle；`windows-sys` 只在 daemon crate 的 cfg(windows)；WP3 spike 先行；主方案失敗只預先授權第一備援（可繼承 handle），**非 Job Object 的第二備援需 owner 裁決** | daemon／Core 任一死亡都不關閉 job 的最後 handle；重開以名稱進行（F-PT2）；名稱在無 handle 時能否重開未實證，spike 決定（B-W）。S2 L2102、E5 L2128、L1032 皆寫 Job Object，故不得自行授權以非 Job Object 方案出關（§0.5-26） | 接受 wrapper 自我 assign 與備援順序？主方案與第一備援皆失敗時如何處置 | 待 owner 複核 |
| Q-07 | doctor 歸屬（L836、L1709、L2158） | 採 (a)：最小 doctor（L1709 前四項計數＋十五類明細＋confirm-absent）；磁碟用量留 M4 | M3 多個故障出口（§9.6、§17.2、§17F.2、§17F.4）都寫「進 doctor」，沒有 doctor 就是靜默吞掉；提前 M4 L2158 的數量回報部分 | 提前 M4 的部分 doctor 是否可接受 | 待 owner 複核 |
| Q-08 | monitor 最小查詢集合（L1378–1383 vs L1411–1418） | **調整編排者 (a)**：§15.1 六項本身已含 events(after_cursor)，故為六項（inspect 以 `InspectTarget` 涵蓋 job／candidate／evidence）＋`Subscribe`＋`RuntimeStatus`＋`Doctor`；ListAttention 等獨立查詢名留 M4／M6 | 以 §15.1「最小」為準；減少 M3 transport 面；E3／E4 的 status 資料需 `RuntimeStatus` | 確認六項即「最小」；ListAttention 是否必須在 M3 | 待 owner 複核 |
| Q-09 | outbox schema 與 producer（L1424） | 採 (a)：0004 `notifications` 加 `event_id`（UNIQUE 索引）、`created_at_core`；kind 由 trigger 限定十四種（含既有 `worktree_not_registered` 與新 `answer_requested`）；所有 producer 與狀態變更同交易（`insert_notification_tx`，cursor_seq 取本交易 seq）；cursor＝`notification_seq`；event_id 納入同交易讀到的前一 cursor，跨交易不撞號；notifications 只作喚醒，資料（launch 拒絕理由）存 durable 表 | 同交易是 F-E2 的必要條件；ADD COLUMN＋trigger 避免重建（重建會重置 AUTOINCREMENT）；撞號會讓 consumer 去重時丟事件（F-E4b）；無計畫衝突 | kind 清單是否足夠；`created_at_core` 允許非單調是否可 | 待 owner 複核 |
| Q-10 | #1302 在 Rust repo 的量測 | 採 (b)＋加固（B-1302）：cwd、產物目錄皆在登記 worktree 內、launch 前含 ignored 全空、執行後 tracked 不變（builder 除外）、以隔離 git＋不套用 filter 的 plumbing 由 Core UID 量測子程序量測，才以 launch_tree 算 build id；`CARGO_TARGET_DIR` 由 env 強制為 worktree 內；**凡 `expected_build` 為 Some 的 job 都量測**（含 reviewer、repair builder）；gate 另須以 `exec=` 宣告執行物、job PATH 限縮為 worktree 執行物目錄＋toolchain 白名單＋最小系統目錄，宣告執行物 realpath 須在 worktree 內；共用或外部產物目錄、未宣告執行物一律 None（HistoryOnly）；規則為純函式 `actual_build_from_location` | m2 §13.3「禁止直接以 HEAD tree 代入而不檢查載入位置」與「先解析執行物位置」；量測者在 job 之外；fail-closed 會讓共用 target 或未宣告 `exec=` 的 gate 永遠不 Pass——期望行為（F-1302-2、F-1302-9）。**對計畫的影響**：m2 L1651 的「解析執行物位置」只以宣告式部分承接，Python `__file__` 等直譯器載入位置與 gate 命令以絕對路徑呼叫 worktree 外產物不防（§0.5-20）。build-id binary 格式仍留 M4（L2789） | 每 gate worktree 獨立 target 的編譯與磁碟成本是否可接受；`exec=` 宣告式是否足夠、是否要求解析直譯器載入位置 | 待 owner 複核 |
| Q-11 | terminal.json／semantic result schema | 採編排者方向並具體化：`TerminalRecord`（§4.3）以既有 domain 型別組成（`JobOutcome` 由 `job_result_from_terminal` 合成、`Finding`、used_skills、`BuildLocationFacts`）＋MAC；gate 只看 exit code；review payload 契約 `{findings, used_skills}`；result_seq 不在檔內 | 半檔、版本、不可解析、竄改都有明確失敗類別（F-H1、F-H2、F-T1）；LLM 不回 Core 可算的 hash（#922） | Review payload 欄位是否足夠 | 待 owner 複核 |
| Q-12 | gate 定義檔名／schema（§22 L2763） | 採編排者：`.thala/gates/<id>.json`＝`Gate` 全欄（含 M2 兩欄），取自 target base commit（git 物件讀取，不讀 worktree）；`id` 須等於檔名；`required_environment` 只解讀 `KEY=VALUE` 與 `artifact-dir=` 行 | 候選不能自改 gate（F-G1）；檔名不一致即拒（F-G2）；新增 repo 慣例（計畫未定義） | 路徑、`artifact-dir=` 格式與「`how_to_execute` 直接作 shell 命令」是否確認 | 待 owner 複核（需確認） |
| Q-13 | budget reserve／bind／settle 最小版（L1608、L2146、L964） | 採 (a)：依 M1 狀態鏈寫 Estimate→Reserve（dispatch）→Bind（launch）→Settle→Release（harvest）；金額＝estimated_units；被 supersede／close 的未 launch Ready 列走 Bind→Settle(0, `…:superseded`)→Release；**不改 M1 `ledger_apply`**（不新增 Reserve→Release 轉移）；launch 與 supersede 競態時不寫 Bind、改寫取消要求；真實 usage 留 M4 | **提前 M4 L2146 的子集**；理由：L964 要求 launch 前「budget reservation 有效」，不寫 reserve 則 `reservation_valid` 恆 true（假綠）；settlement_key 冪等直接防重複 harvest（F-H3）；合成稿的「首筆 Reserve」「Reserve 後直接 Release」違反 M1 狀態鏈（`budget.rs` ledger_apply），已改 | 接受提前？對未 launch 的列寫 Bind 是否可接受（替代案：授權 M1 新增 Reserve→Release，屬 M1 規則變更） | 待 owner 複核 |
| Q-14 | canonical skills 補齊（§9.2 vs §18） | 採 (a)：列為 E8（M3 外部交付）；repo 內以 fixture 七目錄＋清單 digest 證明格式有效；真實 store 由 owner 以 `thala status` 人工確認並記錄於出關報告 | 計畫內部衝突（§0.5-2）；測試不得讀真實 `$HOME` | 七項 skill 的產出 owner 與所在 repo；R21「Cortex usage」＝§9.2「Thala usage」？ | 待 owner 複核（需裁決） |
| Q-15 | §20「M3 contract」的 JEV／Hippo／first-review quality／A→B | 採 (a)：以 M1 介面（`JudgmentPort`、`DeterministicFallback`、`InputManifest.memory_bundle`、preparations）即 contract 結案；M3 不加 I/O；記錄 §18 與 §20 不一致（§0.5-4） | §18 為唯一完整表（L2023–2027）且 M3 列未提；YAGNI | 確認 | 待 owner 複核 |
| Q-16 | live GitHub 與 C6 注入 | 採 (a)：不接 forge；Merge 以本機 `update-ref <ref> <new> <old>`（CAS）把 target 更新為**受測 ship candidate 的 temp_ref commit**（驗 tree 與第一 parent），回傳並保存 `MergeReceipt`，Core 以 live `GitHistoryPort` 跑 M1 `reconcile_merge`（單 claim 的 V8 對帳與 L1072 兩情境在 M3 承擔）；PR／issue／Archive 維持 `m2-not-implemented`；C6 以 config 損壞、CLI 缺失、壞 snapshot（隔離）、timeout、單 claim facts 錯誤、壞投影列注入，GitHub 403／429 再推 M4 | 本機 Merge 屬**提前 M4 L2152 的單 claim 最小版**；理由：E2／E7／Cleanup Zero 的端到端 fixture 需要 claim 能走到結案；L1070 明列「受保護 ref update」為允許做法；L741 要求合入受測結果、L703 要求實際結果與受測結果一致，故不重做 merge；M3 minimal C6 ≠ M4 C6 execution subset（L2162） | 接受本機 Merge 提前？m2 L151 文字改為 M4？ | 待 owner 複核 |
| Q-17 | crash injection 範圍與平台（L1701） | **擴充編排者預設**：十一切點（L1701 三條鏈各細分＋launch 鏈）＋三條殺另一方的變體；以 `test-support` feature 的 `CrashPoint` failpoint `abort()` 在兩平台一致實作，另以外部 SIGKILL／TerminateProcess 覆蓋 C8；Windows 不另寫 TerminateProcess 版切點 | failpoint 給出確定的切點（外部 kill 依賴時序，易 flaky）；abort 不跑 destructor，效果等同 kill；兩平台同一機制；M5 容器內重驗 | failpoint 是否被接受為「kill」的等價 | 待 owner 複核 |
| Q-18 | runtime instance 的生成與注入 | **修正編排者預設**：load-or-create，以 (source, epoch) 為鍵；來源優先序 `THALA_RUNTIME_INSTANCE_ID`（supervisor 注入）＞ 開機 epoch（Linux boot_id；Windows 登錄檔開機計數 `BootId`）；0004 `runtime_instances` 表；`load_claim_facts_with_runtime` 注入（不改 `ClaimFacts` 既有欄 wire）；**閘門**：epoch 改變時先 probe 前一 instance 的 launched 未收取 job，全部確認不在並寫退出列後才寫新 id，否則不寫新 id、不 launch、doctor | 編排者預設「daemon 啟動即新 id」與 L290、L1797、L1805 衝突，會讓 C8-B 誤判 ConfirmedAbsent（§0.5-7）；合成稿「instance 不同即 ConfirmedAbsent」違反 C8-C L308、L1799、L1032「確認舊 job 不存在後才新 attempt」（§0.5-19）；Windows 改用開機計數以免同一次開機內翻轉（L1805）；容器內 boot_id 等於主機，M4 必須經注入換成 container start token（B-RI） | 非容器的「整個 runtime 重啟」以開機為準是否可接受（L2807 開放）；閘門未通過時的 doctor 出口是否足夠 | 待 owner 複核 |
| Q-19 | agent 介面 trait 落點 | 採 (a)：純型別在 `thala-domain/src/agent.rs`；`AgentPort`、`ProcessTreePort`、`CommandRunPort`、`RuntimeEpochPort` trait 在 daemon crate | `ports_exposes_exactly_the_three_domain_traits` 不改；domain 零 I/O；無計畫衝突 | — | 待 owner 複核 |
| Q-20 | crate 切法 | 採編排者：一個 `thala-daemon` lib＋三 bin（`thala-daemon`、`thala-core`、`thala`）＋`test-support` 才編的 `thala-fake-harness`；monitor、agent adapter、skill、worktree 為模組 | process 名取自 L1745–1748、L836；單 crate 降低跨 crate 型別漂移；模組邊界以 lint 補（§2.4） | — | 待 owner 複核 |
| Q-21 | async／service | 採 (a)：std thread＋blocking I/O、前景 daemon；不引入 Tokio；service 註冊留 M4／M7；M3 定就緒檔與優雅關閉契約供 M4 接手（Q-40） | 少一個大依賴與 Windows cross-check 風險；monitor 每連線一 thread 足以滿足 F-R2 | — | 待 owner 複核 |
| Q-22 | 三 harness 命令表與 capability schema | 採編排者原則：逐 harness 命令表（資料檔，§8.2）；找不到命令／不可解析 → `cli_present=false`／該欄 unknown／`quota_readable=false`（不猜）；**login Unknown 依計畫視同可用並標「登入未知」，真實 job 回 AuthRequired 轉 LoggedOut**（撤回合成稿 G15 的 fail-closed）；**無 model 清單命令**（L1014 封閉列舉），model 只來自宣告清單並標「未驗證」直到真實 job 觀測；免費命令載入時做靜態檢查（不含 launch token、付費旗標黑名單、無自由文字）；`model_aliases`、`skill_usage_reporting` 為表欄；初版只確定 `--version`，其餘待 owner 提供（§14.5 填表責任） | 命令字串計畫未定義（§22 L2766、§22.5 L2822），不得猜。**對計畫的影響**：G15 與 L1539／L1553／L1557 衝突且死鎖，改回計畫原文（§0.5-22）；ModelList 超出 L1014，刪除（§0.5-23）；若 owner 仍要求 login Unknown fail-closed，必須同時刪除「真實 job 可修正 Unknown」的規則 | 提供三 harness 的登入／免費額度命令與輸出樣本、model 宣告清單與別名、agy 執行檔名、實際 model 回報位置（identity_pointer）、skill 使用回報能力、credential_files；login Unknown 的處置是否依計畫 | 待 owner 複核（需提供／裁決） |
| Q-23 | 人工介入 telemetry（L1606） | 採 (a)：`decisions.origin`（0004 ADD COLUMN；`decisions_immutable` 自動凍結）＋`job_cancel_requests.origin`＋`process_tree_exits.origin='manual_recovery'`；CLI 寫 `main_agent_cli` | M5 介入分類（L2455）需要來源；只能在 insert 時寫；不新增 `DecisionKind` 變體 | 值域三種是否足夠 | 待 owner 複核 |
| Q-24 | 本地分支／暫存 ref 的事實來源 | 採編排者：thala-git adapter 自有方法（`worktree_list`、`for_each_ref`、`local_branches`、`status_including_ignored` 等）；不改 domain port | `GitHistoryPort` 被測試釘死；Cleanup Zero 的 live 輸入 | — | 待 owner 複核 |
| Q-25 | unsafe lint 與 FFI、Linux setsid（新；B-6） | daemon crate 不繼承 workspace lints，自有 `unsafe_code = "deny"`＋`undocumented_unsafe_blocks = "deny"`；只有 `src/platform/{unix,windows}*.rs` 允許 unsafe；Linux 在 `pre_exec` 呼叫 `setsid()`（符合 L1032「session/group」）；lint 釘死；CI 加 windows-gnu clippy | workspace `forbid` 無法 allow；setsid、killpg、Job Object、Named Pipe、Ctrl 事件皆需 FFI；集中於平台檔便於審查；A 的「不 setsid、只 process group」會讓終端關閉的 SIGHUP 波及 job（F-PT4） | 接受？或要求以安全封裝 crate（新依賴）取代 | 待 owner 複核（需裁決） |
| Q-26 | PowerShell 口味與退出碼保真（新；B-X） | Windows 只接受 pwsh ≥ 7.4；script 前置 `$ErrorActionPreference='Stop'; $PSNativeCommandUseErrorActionPreference=$true` 並以 `exit $LASTEXITCODE` 收尾；bash 前置 `set -euo pipefail`；pwsh 不符 → 不 launch＋doctor；CI 斷言版本 | 計畫只寫「Windows 用 PowerShell」（L774、L1150）；5.1 無原生命令錯誤偏好；7.3 的該偏好仍是實驗功能（未啟用時設定無效），7.4 才轉正，故門檻定 7.4（F-X2 加「原生命令失敗後接成功原生命令」反例）；verdict 只看 exit code，保真是必要條件 | 是否固定 pwsh 7.4+ | 待 owner 複核（需裁決） |
| Q-27 | job HOME 與憑證（新；L1036、L1787、L2148；G14 vs G22） | per-job HOME（HOME／USERPROFILE 指向）放 materialized skills 與 harness 暫存；只複製命令表 `credential_files` 列出的憑證檔（來源 `credential_source_home` 可注入；0600）；完整 credential 最小化與 candidate-test domain 留 M4 | **提前 M4 L2148 的最小版**；理由：L823 要求證明送進 harness 的內容＝snapshot，HOME 不重導則 harness 讀真實 `~/.agents/skills`，證明落空（評審 2）；評審 3 的疑慮（測試碰真實 HOME）以「來源必可注入、測試只用 temp HOME」解決；同 UID 模式下隔離可被絕對路徑繞過，明示於 §9.4 | 接受 M3 複製清單內憑證？或改 M3 不改 HOME、以 harness 專屬旗標指向 materialized 目錄 | 待 owner 複核 |
| Q-28 | ModelMismatch vs C5 ContractViolation；5h 耗盡分類（新） | 產出前明確拒絕指定 model → ModelUnavailable（Reassign）；有產出而實際 ≠ 選定 → C5 contract violation（HistoryOnly＋ContractViolation）；adapter 不直接產 ModelMismatch；5h 耗盡 → ModelUnavailable＋Quota `five_hour_exhausted` | L984（infra failure 可改派）與 L988／L2122（mismatch hard fail）同時成立的讀法；taxonomy 無 5h 類，不新增 `FailureClass`；不改 M1 表 | 確認讀法 | 待 owner 複核 |
| Q-29 | gate job 的執行者（新；B-UNI (d)） | gate stage 以 `LaunchKind::Gate` 執行 `how_to_execute`，不經 harness；`resolved_agent_model` 記選定值（以 `LaunchKind` 機械區分，無 model 輸出進入 claim）；verdict 只看 exit；M1 選模仍對 gate stage 套用（不翻案） | 取代 B 的「shell 作為第四個 harness」：該做法要求 plan 的 allowed_agent_models 含 shell/gate，M1 選模可能把 builder 派給 shell（評審 1）；代價：訂閱全不可用時 gate stage 也 blocked | gate stage 是否應免除選模與可用性判定（需改 M1，留後續） | 待 owner 複核 |
| Q-30 | submit 輸入與 decide 對應表（新；R27 L2501；G6） | submit：`SubmitRecord` JSON（既有 domain wire）＋`--revise-spec`／`--revise-authorization`；decide：§10.7.3 界線——答案只用既有 wire 型別且 `DecisionKind` 其餘欄位可由 facts 機械填入者支援核准（六種），其餘四種只收 Reject；**兩段式**：CLI 寫 answer_requests，Core 以新鮮推導的 effective NextStep 判定題目仍開放並經 `store::admit` 寫 decision | 三位評審衝突：評審 1／3 要十列全映射，評審 2 要 reject-only。「機械可填」界線使 decide 對既有變體有實質功能，又不為計畫未定義的 payload 自造 action（L693／L729）。兩段式的理由：CLI 無法從 `derived_views` 重建 `NextStep` 呼叫 `store::admit`，且全域 facts 序號使「view 新鮮度」判定恆失敗（審查回應第 10、20 條）；不讓投影表成為准入依據（V7、G1） | 哪些只 reject 的問題在 M3 必須可核准；decide 非同步（CLI 輪詢上限 10 s）是否可接受 | 待 owner 複核 |
| Q-31 | monitor framing／endpoint／版本（新；§22 L2759） | JSON Lines；`MonitorProtocolVersion(1)`（M6 凍結前只做 additive）；Unix socket `<state_dir>/monitor.sock`、Named Pipe `\\.\pipe\thala-monitor-<digest8>`、拒遠端 client；單行上限 4 MiB | 文字協定易於 fixture 與除錯；版本不符回錯誤而非斷線 | M3 是否就叫 v1 | 待 owner 複核 |
| Q-32 | runtime 目錄粒度（新；L941） | `<runtime_root>/job-<job_id>@<attempt>/`；job HOME 另在 `<job_home_root>/<job_id>@<attempt>/` | 防 stale terminal.json 被下一 attempt 誤收；保留計畫字面形狀（§0.5-8）；runtime 目錄 job 不可寫、HOME 必須可寫，故分開 | 確認 | 待 owner 複核 |
| Q-33 | attempt／generation 增量語意（新；L308 vs L1000、L1799） | ConfirmedAbsent（instance 改變且 probe 確認舊 process 不在）→ daemon 寫 `process_tree_exits(reason='runtime_instance_changed')` → 推導以 Retry 產 attempt+1，dispatch 時依該 reason 機械導出 generation＝前一 attempt＋1；同 instance crash 只 attempt+1；generation 建立後不可改（trigger） | 兩處計畫用詞不同；M1 `generation_after` 只動 generation（§0.5-11）；以 durable 退出列導出，避免依賴收取當下的 rediscover 狀態（Core 沒有 ProcessTreePort） | 確認 | 待 owner 複核 |
| Q-34 | E7 未登記 worktree 的歸屬（新） | 同 repo 有重疊執行窗的多個 builder job 時全部標 BranchMutation（fail-closed） | 無法機械判定是誰建的；寧可誤標也不放過 | 是否改為「只標記並進 doctor、不判失敗」 | 待 owner 複核 |
| Q-35 | K1：意圖已寫、add 未做的恢復（新；L1679「補完或回收」） | daemon 先補完（再做 `git worktree add`），失敗才回收；add 非 crash 失敗連續 3 次後停止重試並 doctor | UNIQUE(job, attempt) 使回收後同 attempt 無法再登記；補完是唯一不讓 job 卡死的分支 | 確認 | 待 owner 複核 |
| Q-36 | 信任等級：runtime 檔偽造與同 UID 模式（新；B-F、B-U） | UID 分離模式：wrapper 父層保持 daemon 身分、runtime 目錄 job 不可讀寫、每 attempt HMAC 金鑰、tree 已空才收取；同 UID 模式預設觀察模式（不派工），`same_uid_opt_in=true` 才派工且結果標 `isolation='same_uid_opt_in'` | nonce 不是祕密（cmdline 跨 UID 可讀），不能驗真偽；同 UID 時 job 可改一切，只能明示信任降級並留稽核標記；L960「candidate-test 看不到 production state」的完整版在 M4 | 預設觀察模式是否過嚴（M3 dogfood 需 opt-in）？未隔離結果是否應更進一步降為 HistoryOnly | 待 owner 複核 |
| Q-37 | M3 出關是否要求 development claim 走到 done（新；B-4） | 端到端 claim 使用 plan 變體 `development_m3_local`（`required_closing_operations = ["delete_branch","create_candidate_ref"]`）並要求 `Close(Done)`；預設 development plan 只要求到 ship candidate＋Merge；Archive 維持 not-implemented、其子代 ref 再推 | `development_m2.json:18` 含 archive，而 Archive（OpenSpec archive）工具介面計畫未定義、§18 M3 未列；不提前做 Archive live | 是否接受以 plan 變體出關？或要求 M3 提前做本機 Archive | 待 owner 複核（需裁決） |
| Q-38 | pending Ready 的處置（新；B-1） | 不改 M1 推導；Core 每 tick 以 `reconcile_pending_ready` 對帳：綁定相同 → 等 launch、不派新列；綁定不同或不再要求 → supersede（is_current=0＋合法收帳）後再派；以 `NextStep::new` 建 **effective NextStep**（只把 keep_pending 的 ReadyJob attempt 改為既有列），status、derived view 與 admission 都用它 | `next_step.rs:2862–2869`／`:746–776`：attempt 取 max+1 且只認 Launched，否則每輪重複 Ready 與 Reserve；在 Core 端處置避免修改 M1 檔與 §13.4 裁決範圍；effective NextStep 使 F-R3／F-R4「status 顯示＝可 admit」在有 pending Ready 時仍成立（NextStep 的 actions 欄私有） | 是否改為授權 `next_step.rs` additive（current Ready 視為進行中、回 Waiting）？ | 待 owner 複核 |
| Q-39 | 多 UID 下的 SQLite 寫入者（新；B-2） | daemon（root）與 Core 都寫；db 只由 Core UID 建立；daemon 驗 owner、`ensure_db_sidecar_ownership`、依賴並實測 SQLite root chown 行為；預先授權第二方案：daemon 常態 `seteuid(core_uid)`，只在 spawn wrapper 時暫回 euid 0 | 避開 C 的「daemon 不碰 SQLite、全經 IPC」的成本（多一條 transport、Core 重啟期間不可寫）；F-U3 以 sudo CI 實測 | 接受雙寫者＋所有權規則？ | 待 owner 複核 |
| Q-40 | daemon 優雅關閉、就緒與 log（新；B-SD） | SIGTERM／SIGINT／Ctrl 事件：停 launch、monitor 停接新連線、Core 收尾、不殺 job、刪就緒檔；就緒＝`daemon-ready.json`；log 寫 stderr（可加檔） | M4 thala-init 判 unhealthy 與容器 log 需要這些契約；M3 不做 service 註冊 | 就緒檔與健康定義是否足夠 | 待 owner 複核 |
| Q-41 | 判定不了的 job 的出口（新；B-K） | `thala doctor --confirm-absent`（process 仍在則拒絕）。Launched＋`Unreadable`：寫 `process_tree_exits(origin='manual_recovery')`，Core 合成 `Failed(ExecutorConfig)` → `Blocked{JobRecoveryBlocked(ExecutorConfig)}`（**不產生新 attempt**），slot 與 reservation 釋放、claim 可結案，worktree 搬隔離目錄而不刪；Ready 且只有 launch.json：nonce 掃描無 process 才 `AbandonUnlaunched`（隔離目錄內留 `manual-recovery.json` 稽核，不寫退出列）；不做逾時自動降級 | 無法機械確認 process 不在時不得自動判死（會重跑或刪 worktree）。**對計畫的影響**：L1699 條件 (1) 要求 PID＋start time＋nonce 確認、L1032 要求「真正死亡才新 attempt」，主 agent 的確認不等於機械確認，故只用來釋放資源與讓 claim 可結案，不觸發 Retry、不刪 worktree（§0.5-21）；以 ExecutorConfig 表示「執行環境無法觀測 process」不新增 BlockedReason | 是否另需「逾時後自動降級」規則；ExecutorConfig 的語意借用是否可接受 | 待 owner 複核（需裁決） |
| Q-42 | monitor 不可達時的觀察面（新；B-OB） | `thala status`／`doctor` 降級為唯讀 SQLite 直讀（與 monitor 同一組讀函式），輸出 `degraded=true` | chaos 時 daemon 可能被殺；status 必須仍可用（M5 故障注入下觀察）；不自行推導，view_stale 照實 | CLI 直讀 state db 需 Core UID 或 root 權限，是否接受 | 待 owner 複核 |
| Q-43 | 無量測的合成失敗與 #1302（新；審查回應第 18 條） | M3 **不改 M2 規則**：候選輸入 job（reviewer、repair builder、gate）在 wrapper 死亡而無 terminal 時合成的 ProcessCrash／Timeout 必然 `HistoryOnly([BuildId])` → M2 合成 ContractViolation → SemanticRepair，仍產出新 attempt；以「timeout／cancel 先殺 wrapper 以外成員、wrapper 寫含量測的 terminal」縮小此路徑 | M2 `accept_job_result` 對任何 outcome 都檢查 BuildId（`job.rs:278–284`）且 0002 trigger 強制；改它屬 M2 規則變更，規格工作流不自授權；`retry_counts` 對 Retry 與 Semantic 同樣計數（`next_step.rs:727–736`），差異只在類別標示 | 是否授權把 BuildId 判定限定為 `outcome='completed'`（§13.2 第 12 列，條件式） | 待 owner 複核（需裁決） |
| Q-44 | required skill 省略與無法回報 skill 使用的 harness（新；L842、§9.6.1 L858） | 不能回報 skill 使用（`skill_usage_reporting=false`）的 harness 不得承擔有 required skill 的 stage（eligibility，比照 skill 支援）；能回報但省略 required skill → `Failed(ContractViolation)`；出關報告逐 harness 標示 E4 第四項在真實 harness 是否成立 | 計畫未定義省略的後果；L842「不能省略」取 fail-closed；否則 E4 第四項在不支援回報的真實 harness 上空過（fake 綠） | 省略的後果是否改為只記 diagnostic；harness 自報的「使用」是否足以當證據（L2838 三選一的最弱者） | 待 owner 複核（需裁決） |
| Q-45 | E9 提前到 M3 出關（新；§18 M4 出關 L2170） | 保留 E9 為 M3 出關條件，測試 `s11_12_credential_removed_reflected_on_rediscover` | L1016 屬 §11.12 正文；M3 status 已有即時 discover，零額外機制；提前可在 M3 dogfood 就發現登入失效未反映的問題（§0.5-25） | 接受提前，或降為非出關的範圍測試 | 待 owner 複核 |

### 14.2 遺留給 M4／M5／M6／M7 的項目

| 項目 | 去向 | 計畫依據 |
|---|---|---|
| 容器 image、PID 1／tini、thala-init、容器內 C8-B 重驗、C8-C／C8-D、Core hot release、VACUUM INTO 備份 | M4 | L2140、L2150、§17C |
| agent／skill snapshot 定期刷新 | M4 | L2142 |
| pi Azure／LiteLLM fallback；可用訂閱集合為空時進 pi（M3 直接 blocked） | M4 | L2144、L1555 |
| 真實 token usage 讀取與 settle；每訂閱額度預留 | M4 | L2146 |
| attempt HOME／config／input isolation 完整版、credential 最小化、candidate-test domain／UID／獨立 socket | M4 | L2148、L1903 |
| live merge queue 多 claim CAS（單 claim 的本機 Merge 與 V8 receipt 對帳已在 M3，Q-16） | M4 | L2152 |
| GitHub conditional refresh、external API budget／backoff、PR／issue live、C6 的 GitHub 403/429 live 注入 | M4 | L2154、L256 |
| C9 installer；doctor 磁碟用量；notification retention／compaction；runtime 目錄與 skill 快取 retention；log 輪替 | M4 | L2156、L2158、§22 L2768 |
| Linux process tree 的 cgroup／PID namespace 收容（setsid 逃逸） | M4 | L1032、§17C |
| candidate ref 到期掃描排程與 JEV 資料集引用查詢 | M4+ | L2856；m2 §13.4 |
| Archive（OpenSpec archive）live 實作與其子代 ref（m2-adv-08 後半） | 計畫未定義（Q-37） | m2 §1.4 L151 |
| gate stage 免除選模與可用性判定（需改 M1） | 計畫未定義（Q-29） | — |
| 容器內故障注入、8 張 claim＋故障注入後孤兒＝0、人工介入量測（以 `decisions.origin`、`job_cancel_requests.origin`、`process_tree_exits.origin` 為輸入） | M5 | L2206、L2220、L2455 |
| C9 intake fence 開放 submit 的時機；monitor consumer migration、v1 凍結、`ListAttention` | M6 | L2417、L2244、L2254、L1412 |
| A→B production、`thala estimate`、scheduling 提案（R07）；service 註冊（若 M4 未做）；Windows 多帳號隔離 | M7 | L2272、L898、L2481 |
| HTTP／remote monitor transport | M8 | L1426 |

### 14.3 §22 開放實作問題的 M3 處置

| §22 項（行號） | M3 處置 |
|---|---|
| Tokio（L2757） | 不引入（Q-21） |
| service 機制（L2758、L2771） | 不做（M4／M7）；就緒與優雅關閉契約（Q-40） |
| wire framing（L2759） | JSON Lines（Q-31） |
| gate 檔名／schema（L2763） | `.thala/gates/<id>.json`（Q-12） |
| capability schema（L2766） | `DiscoveryRecord`＋命令表資料檔（Q-22） |
| notification retention（L2768） | 不 compaction；`CursorExpired` 規則先定（§11.2） |
| handle persistence 與 Core restart reattach（L2781） | Job Object 名稱重開＋wrapper 自我 assign 並自持 handle＋預先授權的第一備援；非 Job Object 方案需 owner 裁決（Q-06）；Core 無狀態 |
| PID 1／subreaper（L2799） | M4 |
| 跨 UID inspect／cancel（L2801） | nonce 放 argv（`/proc/<pid>/cmdline` 跨 UID 可讀）；讀不到 → `Unreadable` fail-closed；出口 confirm-absent（Q-41） |
| process_start_time 跨平台（L2803） | Linux `/proc/<pid>/stat` 第 22 欄（boot 後 clock ticks，只做相等比對）；Windows `GetProcessTimes` 建立時間（100 ns） |
| terminal 原子寫與重複 harvest（L2805） | tmp＋fsync＋rename；MAC；`terminal_collected` 單交易去重＋trigger；settlement_key |
| runtime_instance_id 生成與 full restart 判定（L2807） | (source, epoch) load-or-create，注入優先；Windows 用開機計數；epoch 改變需 probe 確認舊 job 不在才寫新 id（Q-18） |
| credential（L2809） | 只複製清單內檔案到 job HOME（Q-27）；完整版 M4 |
| 免費讀 quota（L2822） | 命令表資料＋載入時靜態檢查；待 owner（Q-22） |
| slot 與 cost reservation 同交易（L2824） | `dispatch_job` 同交易；pending Ready 對帳（Q-38） |
| cleanup TOCTOU（L2842） | m2 trigger＋M3 刪除序列（§10.2） |
| skill manifest／digest／used_skills／polling（L2834–2840） | §9.2、§9.6、§9.1 |
| thala-init 形式與 backoff（L2846） | M4；M3 只有 daemon 對 Core 的 backoff（1、2、4…上限 60 s；連續 10 次在 30 s 內死亡停止並 doctor） |
| migration 備份（L2848–2850） | M4（0004 為 additive，不重建） |
| candidate ref 掃描與引用查詢（L2856） | M4+ |

### 14.4 實作風險
- **Windows 行為只在 CI 可驗**：本機 WSL2 只能 cross-check；WP3 spike 先取得 windows-latest 實測（Job Object 名稱重開、Named Pipe、pwsh 版本），WP6／WP7／WP11／WP12a／WP12b 的 Windows fixture 回饋週期仍長。緩解：spike 結果預先綁定備援（§6.6.3）；windows-target clippy 擋型別錯；`windows_` 測試數 > 0 驗收防假綠。
- **failpoint 與真 kill 的差距**：`abort()` 在同 process 內，不能模擬「被殺時另一 thread 正在寫」的交錯；C8 以外部 kill 補，外部 kill 的時序不可控。fixture 以「長時間 job＋條件輪詢」避免時序依賴。
- **`/proc` 依賴**：hidepid 掛載或 PID namespace 會讓 inspect 回 `Unreadable` → `KeepForDoctor`，worktree 不會被刪（fail-closed 但會累積）；doctor 必須明示，出口為 confirm-absent。
- **Linux process tree 可被逃逸**：tree 以 session 判定並以 subreaper 收養脫離的子孫，`setpgid` 已不能逃出；但 job 內 process 以 `setsid` 另開 session 且其父行程仍存活時，sid 判定追不到（父行程死亡後經 subreaper 改掛 wrapper 才追得到）；M3 無 cgroup，M4 容器補（§14.2）。
- **boot_id 作為 epoch**：WSL2 的 boot_id 在 `wsl --shutdown` 後改變（符合語意）；同一開機週期內清空 runtime 目錄而 SQLite 仍在 → 以 jobs 表 envelope probe，已退出則 `ExitedWithoutTerminal`（ProcessCrash → Retry），可接受。epoch 被誤改（注入值變動、Windows 讀值異常）時，§6.8 閘門使舊 job 若仍活就不會被重派，代價是 daemon 停止 launch 直到確認（doctor 明示）。
- **快照與快取成長**：skill 內容定址快取、runtime 目錄、job HOME 只增不減（M3 無 GC）；doctor 列出大小留 M4。
- **notifications trigger 改變既有 insert 行為**：漏改任一既有呼叫者會在 runtime 才 RAISE；WP4 以 grep `INSERT INTO notifications` 全數改走 `insert_notification_tx` 並加 store 測試。
- **決定性 JobId 與 stage contract 變動**：stage contract 改版產生新 JobId，舊 job 的 worktree／ref 命名仍以舊 id，Cleanup Zero 以 claim 前綴計數，不受影響。
- **雙 SQLite 寫入者**：daemon 與 Core（加短命 CLI）都寫；長交易會互相阻擋。規則：交易內不得做 process／git I/O（lint）；壓力測試 `s5_dual_writer_stress_no_busy_error`。
- **多 UID 只在 root 下可測**：CI 以 sudo 步驟執行；`.git` 群組權限設定錯誤會讓 builder commit 失敗（啟動檢查失敗即不進 UID 分離模式）。SQLite sidecar 所有權依賴 SQLite root chown 行為，F-U3 不穩定時啟用 Q-39 第二方案。
- **同 UID 模式的信任降級**：opt-in 下 MAC 金鑰對 job 可讀、HOME 隔離可被絕對路徑繞過、#1302 量測與 job 同 UID；M3 dogfood 的結果全部帶 `isolation='same_uid_opt_in'`，不得當作 UID 分離等級的證據引用。
- **harness 命令表空白**：Q-22 未答前，codex／claude 只有 Version 訊號 → `login=Unknown` → 依計畫視同可用（標「登入未知」），第一個真實 job 才揭露登入失效（AuthRequired → LoggedOut）；model 只來自宣告清單並標「未驗證」；**fake CLI 測試全綠不代表真實 harness 可用**；`identity_pointer` 未填 → 每個看似成功的真實 job `ContractViolation`（C5 的直接後果）；`skill_usage_reporting` 未填 → 有 required skill 的 stage 無合格 harness。dogfood 前置見 §14.5。
- **used_skills 只信 adapter 解析的回報**：digest 以 materialized 清單為準，但「真正使用」仍是 harness 自報（L2838 三選一的最弱者）；執行後 digest 重算只證明未被改動。
- **每 gate worktree 獨立 target**：本 repo 自我開發時每個 gate worktree 冷編譯，磁碟與時間成本高（§17F.1 56GB 教訓）；以收取後即刪唯讀 worktree 緩解，doctor `SharedArtifactDir` 協助判讀。
- **gate stage 受選模約束**：訂閱全不可用時 gate stage 也 blocked（Q-29）。
- **plumbing 量測成本**：`tracked_unchanged` 改為 index 逐檔 `hash-object --no-filters`，大型 worktree 每次 gate／review 收取多一次全檔雜湊；換來不執行 repo 設定的 filter／external diff（§6.9.4）。實作可批次（`hash-object --stdin-paths --no-filters`）。
- **decide 非同步**：兩段式回答需等 Core 下一 tick；Core 停止時 CLI 逾時（退出碼 3、要求保留），恢復後才套用。status 顯示待處理數，避免主 agent 重複送出。
- **runtime epoch 閘門可能阻擋派工**：舊 instance 的 job 若 probe 為 `Unreadable`（hidepid、跨 UID），閘門不會自行通過；出口為 confirm-absent（結果為 ExecutorConfig Blocked，不重派）。
- **無量測的合成失敗被標 ContractViolation**：候選輸入 job 的 wrapper 本身死亡時，依 M2 規則走 SemanticRepair（Q-43）；telemetry 需以 `process_tree_exits` 區分真 C5 違規與合成失敗。
- **M2 收尾未完成**：`m2-adv-admission`（未合併）、`m2-adv-candidate-ref`（未產出）可能再改 0003 或新增 migration、`worktree_condition`、admission 第 (6)(7) 條與 `GitOperation.candidate`；WP0 開工前以 M2 合併結果重新 grep 與編號（§5.0）。
- **規格自定的 fixture**（#1307、E7 歸屬、K1 恢復、decide 界線、pending Ready 規則）若被 owner 改判，對應測試期望翻轉；已集中在 §7.2.2、§7.7、§10.4、§10.5、§10.7.3 的單一表列。

### 14.5 需 owner 提供的輸入（三份草稿皆無法自行解決；dogfood 前置）
1. **harness 命令表填表責任**（Q-22；每個 harness 一份 `harness/<name>.json` 的覆寫設定）：(a) 執行檔名（agy 計畫未定義）；(b) LoginStatus 命令與輸出樣本；(c) FreeQuota 命令與輸出樣本（含 weekly／5h／retry_after 欄位位置）；(d) model 宣告清單與 `model_aliases`（觀測名與選定名的對照；不提供 → 帶日期後綴的觀測名一律 mismatch）；(e) `identity_pointer`（實際 model 在 harness 結構化輸出中的位置；C5 resolved identity 的來源）；(f) skill 交付方式（`skill_support` 與 `launch_argv` 的 `{skills}`／`{home}` 用法）與 `skill_usage_reporting`（能否回報實際使用的 skill）；(g) `credential_files`。每條命令由 owner 宣告「免費」（L1014），並須通過 §8.2 的靜態檢查。未填者：登入狀態為 Unknown（視同可用、由真實 job 裁判），或每個看似成功的 job `ContractViolation`，或有 required skill 的 stage 無合格 harness；(h) Windows runner 的 pwsh ≥ 7.4 與 `toolchain_executables` 清單。
2. **canonical skills 七項**的產出者、所在 repo 與版本管理（Q-14）。
3. **#1307 的機械定義**是否接受本規格自定的 F-R2（§0.5-14）；**minimal C6 的範圍**是否接受 §11.5（Q-16）。
4. **gate 定義檔名與 `artifact-dir=` 格式**（Q-12）。
5. **M3 出關的 plan 變體**（Q-37）與 **unsafe／setsid 政策**（Q-25）、**pwsh 版本**（Q-26）。
6. **同 UID opt-in 的信任政策**（Q-36）：M3 dogfood 是否接受 opt-in 結果作為工作成果（不作 UID 分離等級證據）。

### 14.6 工作包回報的規格偏差
（WP15 填寫；格式沿 m2 §13.8。編排者裁決隨時追加。WP0 的掛點重新 grep 報告、WP3 的 Windows spike 決策各記一列。）

| ID | 偏差／缺口 | 處置（編排者裁決） |
|---|---|---|
| — | — | — |

---

## 15. 審查回應（對抗審查 findings 逐條處置）

成立者已修進對應章節；本表列判定、處置落點與（若有）偏離 finding 建議之處。編號依 findings 清單順序（1～16 correctness、17～39 implementability、40～51 plan-conformance）。判定前以 repo 現況複核關鍵事實（2026-10-10，`m2-adv-admission` worktree）：`crates/thala-domain/src/budget.rs` `ledger_apply` 的轉移表（None→Estimate、Reserve→Bind、Release 只接 Settle 且金額＝餘額）、`crates/thala-store/src/facts.rs:1079` 的全域 `observed_seq`、`crates/thala-domain/src/job.rs:278–284` 對任何 outcome 檢查 BuildId、0002 trigger `job_results_build_id_mismatch_is_history_only` 與 0003 trigger 的 `outcome='completed'` 條件、`crates/thala-domain/src/projection.rs:107` `admit(&NextStep, …)` 與 `NextStep::new` 公開構造子、`next_step.rs:4125–4139` 對 HistoryOnly(BuildId) 合成 ContractViolation、`git_operation.rs:32／:147` 的 `MergeReceipt`／`reconcile_merge`、0001 `budget_ledger.amount >= 0`。重複的 finding（1／17、3／40、4／19、6／12／23／42、8／27／28、10／20）合併處置、各自列出。

| # | finding | 判定 | 處置／理由 |
|---|---|---|---|
| 1 | gate exit≠0 被 classify_failure 判成 Unknown，gate Fail 的 evidence 永遠形成不了 | 成立 | §7.4.1 重排：gate 只適用第 1～7 列（無 terminal、解析、MAC、timed_out、skills_after、E7），其餘一律第 8 列 `Completed{Null}`，verdict 交 `gate_verdict_from_exit`；`classify_failure` 註解改為「只用於 Harness」（§4.4）。新增 `c4_379_gate_nonzero_exit_is_completed_with_fail_verdict`（§7.4.3、§12.2）。與第 17 條合併。 |
| 2 | C5「不可觀測 → ContractViolation」排在失敗分類之前，#1306 的可恢復錯誤被轉成 Semantic | 成立 | §7.4.1：Harness 的 `classify_failure` 為 Some（第 9 列）先於「observed None → ContractViolation」（第 10 列）；失敗時 resolved 取 observed 或 runtime 選定值。F-R1、F-C5-4 的 fake scenario 明訂失敗時不輸出 model（§7.5、§7.7）；新增 `c5_failure_without_identity_keeps_failure_class`（F-C5-6）。 |
| 3 | runtime instance 一變就直接 ConfirmedAbsent，不先確認舊 process 已不存在 | 成立 | 表 6-2 重寫（§6.7）：instance 不同仍以 env probe，只有死（Exited／ForeignProcess tree 0）才 Launched→ConfirmedAbsent、Ready→AbandonUnlaunched；Alive／Unreadable → KeepForDoctor（doctor 沿用 `JobUndetermined`，detail 說明 epoch）。另採第 40 條的 daemon 閘門（§6.8）：新 instance 只在舊 job 全部確認不在、退出列寫入後才寫入，避免 M1 `liveness` 對新 id 立即回 Impossible。F-P4 property、F-RI2 期望改寫；新增 F-C8-C2、F-RI2(b)。Windows epoch 改用登錄檔開機計數 `BootId`（偏離 finding 建議的 NtQuerySystemInformation：可用 `RegGetValueW` 取得、無需 ntdll 綁定），spike `spike_windows_boot_id_stable_within_boot`、F-RI4；§0.5-19、Q-18。 |
| 4 | ledger 流程違反 M1 ledger_apply 狀態鏈 | 成立 | 採 finding (a)＋(c)，(b) 擇「不改 M1」的合法路徑（同第 19 條建議）：dispatch 寫 Estimate→Reserve；supersede／close 對未 launch 列走 Bind→Settle(0, `…:superseded`)→Release；launch 與 supersede 競態時照實寫 runtime 欄、不寫 Bind、同交易寫取消要求；harvest 只在 reservation 仍 open 時寫帳（§5.4、§7.8、§4.11 `DispatchRecord`／`HarvestRecord`）。不採「新增 Reserve→Release 轉移」（M1 規則變更），列 Q-13 替代案。新增 `ledger_chain_dispatch_supersede_close_pass_ledger_apply`（F-B3）、`launch_after_supersede_does_not_bind_released_reservation`（F-B4）。 |
| 5 | 沒有 daemon 單例鎖，launch 迴圈也不排除 runtime 目錄已存在或 KeepForDoctor 的 Ready job | 成立 | (1) 啟動第 0 步 `daemon.lock`（create_new、inspect 判活，§6.1.1、§2.3）＋F-SD3 `s11_2_second_daemon_refuses_to_start`；(2) runtime 目錄以 create_new 建立、已存在則不 launch，本輪 KeepForDoctor／未完成搬移的 AbandonUnlaunched 排除（§6.3 第 1、4 步）＋F-L10 `s11_7_keep_for_doctor_ready_job_not_relaunched`；(3) daemon 驗 runtime.json 的 nonce 等於本次 launch.json（§6.3 第 7 步）。 |
| 6 | UID 分離模式下 builder 可在共用 .git 植入 hook／repo config，讓 root daemon 或 Core 執行 | 成立 | 新增 §6.9.4：所有 thala 端 git 呼叫帶 `core.hooksPath` 空目錄、`core.fsmonitor=false`、diff 類 `--no-ext-diff --no-textconv`、`GIT_ATTR_NOSYSTEM=1`；量測改用不套用 filter 的 plumbing（`ls-files -s`＋`hash-object --no-filters`）；`.git/config`、`hooks/`、`info/` owner＝Core UID、builder 唯讀，並納入 seed digest（E7 InputMutation）。thala-git 共用 command 建構列入 §13.2 第 8 列。新增 F-U7 `s11_6_builder_planted_hook_and_repo_config_never_executed_by_daemon_or_core`。與第 12、23、42 條合併。 |
| 7 | Linux 以 pgrp 判定 tree 已空：setpgid 就能逃出 | 成立 | tree 成員改以 session（stat 第 6 欄 sid）判定，wrapper 設 `PR_SET_CHILD_SUBREAPER` 收養脫離的子孫，kill 逐一處理 session 內每個 pgid／pid（§6.2.1、§6.2.3、§6.6.1、§4.3 `ProcessFacts`、表 6-1）；已知限制縮小為「setsid 且父行程仍存活」。新增 F-PT5 `s11_2_linux_setpgid_child_keeps_tree_alive_and_is_killed`（列入 E5）。 |
| 8 | ConfirmedAbsent 的 Launched job 沒有收取觸發，表 6-2 也不是全函式 | 成立 | (1) daemon 對 ConfirmedAbsent 寫 `process_tree_exits(reason='runtime_instance_changed')`（§6.7、§5.2 reason CHECK），Core 收取條件另加 `liveness == Impossible`（§7.1 第 8 步）；(2) 表 6-2 補「Launched＋runtime.json 缺 → 以 `sqlite_envelope` probe」「Ready＋runtime＋無 terminal＋死 → Adopt」「Ready 無 launch.json → NoAction」等列，新增 `RediscoverOutcome::NoAction` 與 `RediscoverFacts.sqlite_envelope`（§4.3）；全函式以 F-P6 `c8_rediscover_decision_exhaustive_table` 窮舉證明。與第 27、28 條合併。 |
| 9 | launch 與 supersede／close 競態後，claim 已結案的 job 不會被取消或收取 | 成立 | `launch_job` 交易內重驗 current／claim 未結案／reservation open，不成立時照實寫 runtime 欄並同交易寫取消要求（claim_rejected 或 stale_attempt），寫入者分工表允許此列（§5.4）；daemon 取消消費、rediscover、Core harvest 與 worktree 清理改為遍歷 `load_uncollected_launched_jobs`，不以 claim 是否結案過濾（§2.3、§6.10、§7.1）。新增 F-CLI4g `wp9_gap_05_launch_racing_cancel_is_cancelled_and_cleaned`。 |
| 10 | view 新鮮度用全域 facts 序號判定；CLI 端的 store::admit 也無法實作 | 成立 | (1) 新鮮度改為 per-claim `facts_digest`（`claim_facts_digest`＝該 claim facts 去掉 observed_seq 的 digest；偏離 finding 建議的 per-claim 水位，改採第 20 條的 digest 方案：不必追蹤「推導讀了哪些 snapshot」）；`persist_derived_view` 等不前進 facts 序號（§4.8、§5.2、§5.4）。(2) decide 改兩段式：CLI 寫 `answer_requests`，Core 以新鮮推導的 effective NextStep 判定題目仍開放並經 `store::admit` 寫 decision（§10.7.3、§7.1 第 6 步；新型別 `AnswerRequest`、新表 answer_requests）。新增 F-CLI3c `s7_decide_succeeds_under_concurrent_unrelated_writes`。 |
| 11 | skill digest 排除檔未在複製時排除、快取寫入未驗證、mtime 快取漏變更 | 成立 | (1) 排除在掃描時套用，快取與 materialization 只複製 `files` 列出的檔；執行後重算全量列舉、不套用排除；job env `PYTHONDONTWRITEBYTECODE=1`；materialized skills 對 job 唯讀（§4.6、§9.2、§9.4）。(2) 快取 tmp→重算→rename 為重算 digest，既有目錄使用前抽驗、不符隔離重建。(3) mtime 快取只作加速，每 60 tick 全量重算並比 ctime（§9.1）。新增 F-S11 `s9_4_excluded_files_never_materialized`、F-S12 `s9_4_cache_entry_content_matches_its_digest`。 |
| 12 | root wrapper 讀取 job 擁有的路徑會跟隨 symlink；dubious ownership 未處理 | 成立 | (1) job 可寫路徑一律 `openat`＋`O_NOFOLLOW`＋`fstat` 驗型別與 owner、單檔 4 MiB 上限（Windows 拒 reparse point）（§6.2.1 第 7 步、§6.9.4 第 4 點）；採 O_NOFOLLOW 而非「fork 降權讀 payload」（較簡單，hardlink 由 owner 檢查擋下）。(2) thala 端與 wrapper 的 git 帶 `-c safe.directory`，job HOME `.gitconfig` 同寫（§6.9.4 第 1、4 點、§10.1）。新增 F-U8 `s11_6_root_measurement_succeeds_on_job_owned_worktree`、F-U9 `s11_6_payload_symlink_not_followed_by_wrapper`。 |
| 13 | E3 的零付費證明對實際出貨的命令表是同義反覆 | 成立 | §8.2 加載入時靜態檢查 `harness_table_free_commands_valid`：免費命令不含佔位符、不含 launch_argv 的非佔位符 token、命中程式內寫死的付費旗標黑名單即拒、參數限旗標形狀或白名單子命令詞（無自由文字）；§8.3 第 4 點註明。新增 F-Z3 `s11_12_shipped_harness_tables_free_commands_disjoint_from_launch`（列入 E3）。 |
| 14 | 規則 #1 在解析與 MAC 驗證之前就採信 terminal.timed_out | 成立 | §7.4.1 重排：無 terminal（第 1、2 列）→ 解析（3）→ MAC（4）→ 才讀 `timed_out`（5）。`classify_failure` 註解同步。新增 F-T6 `job_result_forged_timed_out_with_bad_mac_is_output_invalid`。 |
| 15 | F-R1 的期望與預設 retry_limit=2 衝突 | 成立 | F-R1 輸入明訂 `authorization.retry_limit = 3`、使用無候選輸入的 builder stage，並註明 RetryExhausted 為合法 Blocked、不屬 #1306（§7.7）。 |
| 16 | C5 比對沒有定義 model 名稱正規化 | 成立 | 命令表新增 `model_aliases`（§4.9），§7.5 寫明只接受全等或命中別名表、不做前綴／模糊比對，adapter 於 collect 時正規化；`job_result_from_terminal` 簽名加 `model_aliases`（§4.4）；owner 輸入清單補列（§14.5）。新增 F-C5-7 `c5_alias_table_exact_match_only`。 |
| 17 | gate 非 0 退出被分類成 Failed(Unknown)，也會被 0003 trigger 擋下 | 成立 | 與第 1 條同處置；§7.4.3 補記 gate Completed 滿足 0003 trigger 的 `outcome='completed'`。review 明訂：exit≠0 且無標記 → `Failed(Unknown)`（harness 失敗，不形成 evidence），verdict 由 findings 決定；c4_379 拆 gate 版（沿用 `c4_379_harvest_payload_verdict_is_ignored`，因 m3-todo-05 指定此名）與 review 版 `c4_379_review_verdict_from_findings_not_payload_field`。 |
| 18 | 只有 gate／verify 量測 actual_build；其餘帶 expected_build 的 job 一律 HistoryOnly，非 current 收取會 RAISE | 成立（(c) 擇「不改 M2」） | (a) 量測範圍改為凡 `expected_build` 為 Some 的 job（§4.3、§6.2.1、§7.4.2），並加 `gate_job`／`mutating_job` 兩欄區分 gate、reviewer 與 repair builder 的條件（repair builder 依職責改檔，build id 取 launch_tree；finding 未涵蓋此點，定稿補）。(b) `harvest_acceptance` 改為「有綁定不符一律帶出原因，只有無不符的 non-current 才回空清單」（§4.4），新增 F-1302-10。(c) 合成失敗不改 M2 規則：依 M2 既有路徑 HistoryOnly(BuildId) → ContractViolation → SemanticRepair（仍產生新 attempt、計數相同），並以「kill 先殺 wrapper 以外成員」縮小此路徑（§4.9、§6.10、§7.4.1 末段）；放寬 M2 列 Q-43 與 §13.2 第 12 列（條件式）。新增 F-1302-8、`c4_1302_synthesized_failure_for_candidate_input_is_history_only_and_repaired`、`c4_1302_reviewer_timeout_with_wrapper_alive_is_applied_timeout`、`c4_1302_repair_builder_build_id_from_launch_tree`。 |
| 19 | ledger 寫入序列違反 M1 ledger_apply 狀態機 | 成立 | 與第 4 條合併；採本條建議的合法路徑 Reserve→Bind→Settle(0)→Release，store 測試名依本條（`dispatch_job_ledger_sequence_passes_ledger_apply`、`supersede_ready_job_ledger_sequence_passes_ledger_apply`）並列入 §12.1 B。 |
| 20 | view 新鮮度以全域 facts 序號判定，decide 幾乎永遠回 ViewStale | 成立 | 與第 10 條合併；採本條的 `facts_digest` 方案（§4.8 `DerivedViewRecord.facts_digest`、§5.2 derived_views 欄、§10.7.4），並明訂 `persist_derived_view`／`insert_notification_tx` 不前進 facts 序號。`StoreError::ViewStale` 刪除（兩段式後 store 不再以它拒絕），`AnswerError::ViewStale` 改為 CLI 等待逾時的語意。新增 `answer_question_not_stale_after_unrelated_claim_write`。 |
| 21 | WP 依賴循環：launch 需要 worktree 建立、materialization 與 adapter | 成立 | WP12 拆為 WP12a `m3-worktree-create`（前置 WP4、WP5，排在 WP7 前）與 WP12b `m3-worktree-cleanup`（前置 WP10、WP12a）；WP7 前置加 WP9、WP12a，launch 使用 WP6 的 fake adapter、真 adapter 由 WP8 交付；K1／K2 拆函式層（WP12a）與端到端（WP7）。§13.3、§13.4 重寫，共 17 包；關鍵路徑 WP0→WP1→WP5→WP6→WP9→WP7→WP10→WP12b→WP14→WP15（與 finding 建議的路徑僅在 WP5、WP9 的位置不同：WP6 需 WP5 的 git 方法，見第 22 條）。 |
| 22 | WP6 的驗收 fixture 需要後續包才有的行為；wrapper 量測需要 WP5 | 成立 | WP6 驗收只留 wrapper／process tree 層斷言，F-H1、F-T1、F-X、F-PT1、F-P1、F-U1 的端到端半邊移到 WP7／WP10，§12.2 檔案欄標兩半；WP6 前置加 WP5（§13.1、§13.3、§6.2.2 驗收分層說明）。 |
| 23 | 多 UID 模式下 git 的 safe.directory 擋下跨擁有者存取 | 成立 | 與第 6、12 條合併：§6.9.4 第 1 點、§10.1 第 3 步、§7.4.4；F-U8 以 sudo 執行並清除 `SUDO_UID`（§12.5）。 |
| 24 | Windows「CREATE_SUSPENDED → Assign → ResumeThread」無法用 std::process 實作 | 成立 | 改為 daemon 先建具名 Job Object 並持有 handle、一般 spawn wrapper，wrapper 第一個動作以名稱開啟並 `AssignProcessToJobObject(job, GetCurrentProcess())`、自持 handle，daemon 見 runtime.json 後才關 handle（避免 job 在 wrapper 開啟前被銷毀）（§6.2.1 第 2 步、§6.3 第 5 步、§6.6.2）。spike 加 `spike_windows_wrapper_self_assign_before_spawn`。 |
| 25 | pending Ready 改寫 attempt 後，status 的 action 不再是 NextStep 的元素；derive 簽名誤寫 | 成立 | Core 以 `NextStep::new` 建 effective NextStep，status、derived view、admission（F-R3、F-R4、CLI 兩段式）都用它；`PendingReadyOutcome.effective_actions` 與 property F-L11 `s7_2_effective_step_only_rewrites_pending_attempts`（§4.4、§7.1 第 4 步、§7.2.2、§7.7）。§7.1 第 3 步改為 `derive_next_step(&facts, &git, &judgment)` 並處理 `Derivation::Close`／`Continue`。 |
| 26 | m3-todo-03 無法在 Core 包裝層完成 | 成立 | §4.7、§13.2 第 2 列改為確定修改 `next_step.rs` 私有 `input_manifest`（:4299／:4333）與 `job.rs` `input_manifest_covers_stage`（:95）的呼叫點，由 WP1 承擔、需編排者授權；§1.4 加唯一例外；回歸 property `s9_m3_without_adopted_list_matches_m2_behavior`。行號以本次 grep 為準（finding 引用的 4172–4235 為另一版本）。 |
| 27 | rediscover 真值表缺列；F-H4 與 F-L3 需要的切點不在 CrashPoint | 成立 | 表 6-2 第 8 列：Ready＋runtime＋同 instance＋死 → `Adopt`（不論 terminal），之後依 #9／#10；擇 Adopt 而非 AbandonUnlaunched，理由是 wrapper 可能已執行過 shell，Adopt 後以 ProcessCrash→新 attempt 用乾淨 worktree，維持「每 attempt 至多一個 process」。`CrashPoint` 新增 `WrapperRuntimeTmpWritten`、`LaunchAfterRuntimeObservedBeforeSqlite`，F-H4、F-L3 改用；§10.5 註明 15 個變體，`WrapperAfterRuntimeJson` 另有 `s11_7_wrapper_killed_after_runtime_json_is_adopted_then_crash`。 |
| 28 | ConfirmedAbsent 沒有 durable 紀錄 | 成立 | 與第 8 條合併：`process_tree_exits.reason` 值域 `tree_exited`／`runtime_instance_changed`（§5.2 CHECK），Core 收取條件加 liveness Impossible，generation 由前一 attempt 的退出列 reason 機械導出（§7.2.1、Q-33）。新增 F-C8-C3 `c8_c_confirmed_absent_job_is_harvested_and_next_attempt_generation_plus_one`。 |
| 29 | WP0 一次寫定的依賴與 windows-sys features 不完整 | 成立 | §2.1 列出 thala-daemon 完整依賴；CSPRNG 採 `getrandom 0.3`（`Cargo.lock` 已有，兩平台自帶 OS 介面）；features 補 `Win32_Security_Authorization`（Named Pipe 以目前使用者 SID 的 SDDL 建安全描述，§11.3）與 `Win32_System_Registry`（BootId）；§4.11 text block 同步；§13.1 WP0 交付列入。 |
| 30 | root 模式測試的基礎設施不可行 | 成立 | §12.0 root 模式 TestRuntime（根目錄 0711、逐目錄擁有者，自檢 `test_runtime_root_mode_paths_traversable_by_job_uid`）；§12.5 改為以 runner 身分 `--no-run` 建測試執行檔、再以 sudo 執行（清除 `SUDO_*`），並列 useradd／groupadd 與 chgrp 步驟；F-U3～F-U6 移到 WP7 擁有的 `tests/uid_daemon.rs`，sudo 步驟同時跑 `uid`、`uid_daemon` 兩個執行檔（§12.2、§13.3）。 |
| 31 | 測試內 cargo build 檢查切點會覆寫平行測試的二進位 | 成立 | 改為 CI 步驟 `ci_crash_point_compiled_out_without_feature`（獨立 `--target-dir`）；`CrashPoint` 的 serde derive 改 `cfg_attr(feature = "test-support")`，production `crash_point()` 不做字串對應（§2.3、§4.9、§12.1 E、§12.5）。 |
| 32 | crash_point.rs 讀 THALA_TEST_CRASH_AT 違反「env 只在 bin main」lint | 成立 | bin main 讀取後以 `crash_point::arm(Option<CrashPoint>)`（OnceLock）注入，wrapper 子命令同樣由 `thala-daemon` main 讀取；PATH／SystemRoot／TEMP 由 main 讀入 `DaemonConfig.inherited_env`（§2.3、§2.4 第 4 點、§4.9）。lint 不變並加反例。 |
| 33 | WP5 不能改 thala-git lib.rs；「後續包不得新增 pub 型別」與交付矛盾 | 成立 | WP0 預先宣告 thala-git `pub mod worktree; pub mod refs;` 與空檔；§13.1 規則改為「domain 新 pub 型別歸 WP1，store／git／daemon 的 pub 型別歸該 crate 的擁有包，名稱必須在 §4.X 或 §4.9～§4.11 中」。 |
| 34 | pwsh 7.3 不足：PSNativeCommandUseErrorActionPreference 在 7.3 仍是實驗功能 | 成立 | 門檻全文改為 ≥ 7.4（§6.1、§6.2.2、§4.9、§12.5、Q-26、WP15 README）；F-X2 加「原生命令失敗後接成功原生命令」反例；F-X3 加 7.3 案。 |
| 35 | daemon 不 wait wrapper 會累積 zombie | 成立 | daemon 迴圈加 `reap_children`（保留 `Child`、每輪 `try_wait()`，只為回收）；wrapper 作為 subreaper 也以 `waitpid(-1, WNOHANG)` 回收；表 6-1 加「leader 為 zombie → 視為不存在」，tree 已空判定不再用 `kill(-pgid, 0)`（§2.3、§6.2.1、§6.6.1、§4.3）。 |
| 36 | 依賴 fake harness 的整合測試在預設 features 下無法編譯；--format 計數需要 nightly | 成立 | WP0 以 `[[test]] required-features = ["test-support"]` 宣告（§2.3、§13.1）；測試數計數改為解析 pretty 輸出（§2.4 第 3 點、§12.5）。 |
| 37 | 禁字加入 libc 會在 aarch64 主機誤報 | 成立 | libc／windows-sys／getrandom 只以 `cargo tree --depth 1` 檢查直接依賴，其餘禁字維持全樹；purity lint 另禁 domain 原始碼出現 `libc::`／`windows_sys::`（§2.4 第 3 點、§13.2 第 9 列）。 |
| 38 | confirm-absent 無法處理 Ready 狀態的 KeepForDoctor（#8、#10） | 成立（部分偏離） | §6.7.2：Ready 且只有 launch.json 時，confirm-absent 重做 nonce 掃描，無 process 才 AbandonUnlaunched，隔離目錄內寫 `manual-recovery.json` 作 durable 稽核；**不寫 process_tree_exits**（偏離 finding 的「以 DecisionOrigin::ManualRecovery 記錄到 doctor」：doctor 非 durable，而退出列會讓同 attempt 重新 launch 後的 worktree 條件 (1) 誤成立）。不採「#10 在 epoch 改變時改判 AbandonUnlaunched」：掃描失敗表示仍無法觀測，與 epoch 無關，維持 KeepForDoctor。新增 F-K-confirm3 `c8_confirm_absent_ready_launch_only_abandons`。 |
| 39 | event_id 會撞號；launch 拒絕理由以 notifications 傳給 Core | 成立 | 新表 `launch_refusals`（daemon upsert，內容不變不寫、不發 hint），Core 推導時讀入（§5.2、§5.4、§6.3 第 3 步、§4.8）；event_id 改納入同交易讀到的前一 cursor，並加 `notifications_event_id_unique` 索引（§4.8、§5.1、§11.2）。新增 F-E4b `s15_notification_event_id_unique_across_transactions`。 |
| 40 | runtime instance 一改變就無條件 ConfirmedAbsent（plan-conformance） | 成立 | 與第 3 條合併；採本條 (2) 的 daemon 閘門（§6.8、§5.4 `record_runtime_instance` 前置與 store 雙重防線）與 (3) 的測試名 `c8_c_instance_change_with_live_process_is_not_confirmed_absent`（F-C8-C2）；閘門中不 kill（epoch 改變不是取消理由）。§0.5-19、Q-18 記錄對 L308／L1799／L1805 的處置。 |
| 41 | #1302 量測沒有解析實際被執行的產物位置 | 成立（擇 (a) 的宣告式子集） | `BuildLocationFacts.executed_artifacts_in_worktree`、gate `required_environment` 新增可解讀的 `exec=` 行、job PATH 限縮為 worktree 執行物目錄＋`toolchain_executables` 白名單（job HOME `.thala-bin/`）＋最小系統目錄，宣告執行物 realpath 須在 worktree 內；未宣告 → None（§4.4、§4.9、§7.4.2、§7.9）。不解析直譯器載入位置與 gate 命令的絕對路徑呼叫，記為 §0.5-20 與 Q-10 待 owner。新增 F-1302-9 `c4_1302_live_installed_binary_on_path_is_history_only`。 |
| 42 | root wrapper 對 job 可寫 repo 執行 git 量測，違反最小權限 | 成立（部分偏離） | 量測改由 wrapper fork、降權為 **Core UID** 的子程序執行（偏離 finding 建議的「專用量測 UID」：不新增 persona；Core UID 非 root、非 job UID，且在新布局下擁有 `.git/config`），並改用 plumbing＋hooksPath＋safe.directory（§6.9.1、§6.9.4 第 5 點、§6.2.1 第 8 步）；§0.5-27 記錄對 L960／L1791 的處置。F-U7（含 filter 情境）與 F-U8 涵蓋。 |
| 43 | live 本機 Merge 的 receipt 保存與對帳沒有規格；重新 merge 而非提交受測 tree | 成立 | §7.10：Merge 直接把 target CAS 更新為受測 ship candidate 的 temp_ref commit（驗 tree 與第一 parent），回傳並保存 M1 `MergeReceipt`，Core 以 live `GitHistoryPort` 跑 `reconcile_merge`；§14.2 改為只把多 claim merge queue 留 M4；Q-16、§1.4、§0.2 同步。新增 `v8_r1_live_target_advances_after_local_merge_still_done`、`v8_r2_live_receipt_lost_recovered_without_remerge`、`v8_live_conflict_resolved_ship_tree_is_what_gets_merged`（§12.3 新列）。 |
| 44 | Windows 第二備援放棄 Job Object 卻寫成預先授權 | 成立 | §6.6.3：只預先授權主方案與第一備援；兩者皆失敗時 WP6 停下、§14.6 記計畫衝突交 owner，不得以非 Job Object 方案宣稱 E5 通過；§0.4 B-W、§12.3 E5、Q-06、§13.3 WP3 驗收同步；§0.5-26。 |
| 45 | confirm-absent 在 process 讀不到時就被接受，取代 L1699 的確認 | 成立（擇 (a) 的變體） | Launched＋Unreadable 的 confirm-absent 只釋放 slot／reservation、讓 claim 可結案：Core 合成 `Failed(ExecutorConfig)` → `Blocked{JobRecoveryBlocked(ExecutorConfig)}`（不產生新 attempt；以既有變體表達「執行環境無法觀測 process」，不新增 BlockedReason），worktree 搬隔離目錄而不刪（§6.7.2、§7.1 第 8 步、§7.4.1 第 2 列、§10.2）；§0.5-21、Q-41 改標需裁決。新增 F-K-confirm2 `c8_confirm_absent_on_unreadable_does_not_delete_worktree`。 |
| 46 | login Unknown 一律 UnavailableDoctor，形成死鎖且未記衝突 | 成立 | 以計畫為準撤回 G15：`credential_ok = cli_present && login != LoggedOut`，Unknown 標「登入未知」，真實 job 回 AuthRequired 才轉 LoggedOut（§4.2、§8.4、§0.3 G15 註記、§14.4）；§0.5-22、Q-22 改標需裁決，並註明若 owner 仍要 fail-closed 須刪除不可達規則。F-A6b 改為 `s17_2_unknown_login_resolved_by_real_job_result`。 |
| 47 | ModelList 命令與靜態宣告清單超出 L1014 的四種免費訊號 | 成立 | 刪除 `HarnessCommandKind::ModelList`；model 只來自命令表宣告，`AgentStatusView.verified` 標示是否經真實 job 觀測，status 顯示「未驗證」（§4.2、§4.8、§8.2、§8.7）；§0.5-23。新增 `s11_12_declared_model_without_observation_is_labelled_unverified`（列入 E3）。 |
| 48 | 壞 observation 沒有被 quarantine，受影響 claim 的下一步變成空的 | 成立 | 新表 `isolated_snapshots`（snapshots 不可改寫，以旁表標記）與 `isolate_snapshot`；loader 跳過隔離列、改用前一筆有效或 unknown；facts 載入因壞 snapshot 失敗 → Core 隔離後重試；其他載入失敗 → 以 `Blocked{NoLegalPath}` 構造投影，下一步不為空（§5.2、§5.4、§7.1 第 3 步、§11.5）。新增 `DoctorKind::SnapshotIsolated`（十五類）與 F-C6-3b `c6_malformed_global_snapshot_quarantined_all_claims_keep_next_step`；F-C6-3、F-C6-5 期望改寫。 |
| 49 | harness 無法回報 skill 使用時 E4 等於空過；省略 required skill 只記 diagnostic | 成立 | 新 Q-44：`skill_usage_reporting=false` 的 harness 不得承擔有 required skill 的 stage（eligibility，§4.4、§8.6）；能回報但省略 → `Failed(ContractViolation)`（§7.4.1 第 12 列、§9.6）；出關報告逐 harness 標示 E4 第四項（§12.3、WP15）；§0.5-28。新增 F-S13、F-S14。 |
| 50 | skill 掃描改由 Core 每 tick 執行等於提前 M4 且執行者改變，Q-02 未記錄 | 成立 | 統一執行者為 Core（daemon 不掃描）：§6.1、§6.1.1 第 7 步、§2.3、§5.4 寫入者表、§9.1 同步；Q-02 記錄偏離 L835 執行者與提前 M4 L2142 skill 部分，並說明多 UID 下 Core UID 對 skills root 的讀取權限；§0.5-24、§1.4。 |
| 51 | E9 把 M4 的出關條件提前到 M3，未在 §14.1 留紀錄 | 成立 | 新增 Q-45（理由：L1016 屬 §11.12 正文、M3 status 已有即時 discover、零額外機制）；§1.3 E9 列加註；§0.5-25。保留 E9 為出關條件（待 owner 複核）。 |

統計：成立 51、不成立 0；其中第 3、10、12、18、27、38、41、42、45 條的處置偏離 finding 建議細節（Windows epoch 改用登錄檔 `BootId`；新鮮度採 digest 而非水位；payload 以 `O_NOFOLLOW` 而非降權子程序讀取；合成失敗不改 M2 規則而列 Q-43；缺列擇 Adopt；Ready confirm-absent 不寫退出列且不依 epoch 改判；#1302 執行物只做宣告式子集；量測 UID 用 Core UID；Unreadable confirm-absent 以 ExecutorConfig Blocked 表達），理由見各列。重複 finding 合併處置後，工作包由 16 包增為 17 包（WP12 拆 a／b），§14.1 暫定裁決由 42 列增為 45 列（新增 Q-43～Q-45）。
