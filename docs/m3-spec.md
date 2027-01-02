# paulsha-thala M3 實作規格（v0.3.10 計畫 · M3 Bootstrap Execution / Agent & Skill Discovery）— 定稿草案

> **版本**：M3 規格 v0.2（草案；owner 已於 2026-10-10 裁決威脅模型與四項政策，其餘 §14.1 項仍待 owner 複核）。**日期**：2026-10-10。**來源計畫版本**：`docs/refactor-plan-v0.3.10.txt`（v0.3.10）。
> **產出流程**：三份獨立草稿（A contract-first／B failure-first／C operator-first）→ 三位評審（總分 B 40.5／43／44.5、A 41／41／43.5、C 37.5／37.5／38；兩票 B 勝）→ 合成稿：**以 B（故障優先）為主幹**，移植三位評審列出的全部 grafts（§0.3），逐條處置全部 blockers（§0.4）→ 對抗審查 51 條 findings（correctness 16、implementability 23、plan-conformance 12）→ 本定稿草案：成立者已修進對應章節，逐條判定與處置見 §15「審查回應」；解不了的進 §14 並附暫定做法。§14.1 全部列為暫定裁決、待 owner 複核。→ Codex gpt-6-astra 對抗審查第 1 輪（21 條 findings＋YAGNI 刪減建議）：依編排者暫定裁決（fail-closed）修訂，逐條處置見 §15「astra r1-1～r1-21」，刪減項見 §15「astra r1-Y1～」；編排者暫定裁決在 §14.1 標「編排者暫定，待 owner 複核」。→ 第 2、3 輪同法修訂（§15「astra r2-k」「astra r3-k」）。→ owner 裁決（2026-10-10；裁決全文以 `$HOME/.claude/jobs/c6c6504f/tmp/m3-owner-rulings-1010.md` 表示）：威脅模型 A（防誤用）、job 憑證 codex＋claude、同 UID 允許 opt-in、canonical skills 登記既有安裝；依裁決精簡（§1.0、§14.1、§14.5、§15 第 98 列）。→ Codex gpt-6-astra 依威脅模型 A 審查（13 條 findings＋「需 owner 裁決」2 項）：13 條依 fix 建議修訂，2 項以編排者暫定處置（Q-41 不提供人工解除旗標、Q-54 E4 真實 harness 門檻 fail-closed），逐條見 §15 第 99～113 列；需後續包修補的已交付內容記 §14.6。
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
| L1070–1072 | 受保護 ref update | 本機 Merge 延至 M4（astra r1-Y1；§14.2）；M3 只把 Core 建立 builder 分支 ref 等 ref 寫入留在 Core（§6.9.4、§10.1） |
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
| m2 §1.4 L151 | Merge／CreatePullRequest／CloseIssue／Archive live | **全部不在 M3**（astra r1-Y1，編排者暫定）：本機 Merge、V8 live 對帳與 development 到 Done 劇本延至 M4（L2152「live merge queue CAS、V8 actual tree reconcile」）；四種維持 `m2-not-implemented`；M3 出關＝E1～E7＋E8，端到端 claim 以 `thala cancel` 結案驗 Cleanup Zero（§10.5、§14.1 Q-16／Q-37） | §7.10、§10.8 |
| m2 §1.4 L152 | 不新增 `SnapshotKind` | 沿用；discover 六欄以 `AgentCapability` additive 欄表達 | §4.5 |
| m2 §13.3 L1651 | #1302 量測契約 | 承接且**不弱化**（astra r1-5，編排者暫定）：gate 的候選程式由受信任 runner（wrapper 內的 `gate_runner`，job 之外）解析並啟動，記錄實際執行物路徑與產物 digest（`ExecutedArtifact`）；Rust 專案以 worktree-local target 建出測試產物、由 cargo 的 JSON 產物清單取得路徑，runner 直接執行；工作樹比對改為執行前受信任 checkout 的逐檔 bytes／mode 基準（`TrackedFileBaseline`，CRLF 不誤判）；凡 `expected_build` 為 Some 的 job 都量測；無法觀測 → `actual_build=None`（§7.4.2；§14.1 Q-10）。§0.5-20 的「宣告式部分承接」撤回 | `c4_1302_live_*` |
| m2 §13.3 L1652 | terminal exit → verdict | 承接；`gate_verdict_from_exit`＋wrapper 強制退出碼保真（§6.2.2） | `c4_379_harvest_*`、`s12_6_gate_exit_fidelity_*` |
| m2 §13.3 L1653 | worktree 交易邊界 | 承接 | §10.1～§10.3 |
| m2 §13.3 L1654 | gate bootstrap | 承接；`.thala/gates/<id>.json`（待 owner） | §7.9 |
| m2 §13.3 L1655 | Resync 執行 | 承接；Core loop 接線，子代 candidate ref 同操作建立（m2-adv-08） | §7.10 |
| m2 §13.5 L1690（m3-todo-01）／wp4-dev-03 L1722／m2-adv-03 L1749／m2-adv-18 L1766 | fixture 專用 store 入口 cfg gate（**五個**：含 m2-adv-18 新增的 `insert_evidence_fixture_accepted`，astra r1-14） | 承接：`thala-store` feature `fixtures`；grep lint；production API 缺席檢查 | §5.6；`fixture_only_entrypoints_not_called_outside_fixture_writer` |
| m2 §13.5 L1691（m3-todo-02）／wp5-dev-07 L1729 | production 推導必帶 git | 承接：Core 啟動 `GitCli::open` 失敗不進迴圈；推導包裝只收 `&dyn GitHistoryPort` | §7.1；`s7_2_core_loop_always_passes_git` |
| m2 §13.5 L1692（m3-todo-03）／wp5-dev-13 L1746 | 明確 pin 靜默退休（殘餘缺口） | 承接：facts 附帶 plan 採信當下清單（`adopted_skill_list`），新規則 `stage_required_skill_digests_with_adopted`；`next_step.rs` 的 `input_manifest` 與 `job.rs` 的 `input_manifest_covers_stage` 呼叫點改用新規則（§13.2 第 2 列，需編排者授權） | §4.7、§9.5；`s9_m3_*` |
| m2 §13.5 L1693（m3-todo-04）／wp6-dev-03 L1737 | review evidence surfaces 對齊 | 承接：testkit 新情境 `development_m3()` 預設 `{WorkDiff, Spec}`；M1／M2 預設不改 | §12.1 A；`wp6_dev_03_m3_review_surfaces_exclude_base` |
| m2 §13.5 L1694（m3-todo-05）／wp6-dev-04 L1738 | harvest verdict 形成測試 | 承接 | §7.4.3；`c4_379_harvest_*` |
| m2-adv-01／02 L1747–1748 | evidence admission 綁 subject↔origin input、provenance↔origin | harvest 形成的 evidence 由 origin job 的 `InputManifest`、`Job.persona`、`Job.agent_model` 機械組成，不讀 payload 自報 | §7.4.4；`v4_harvest_evidence_subject_and_provenance_from_job` |
| m2-adv-08 L1754 | Resync／Archive 產物在同一操作內保存 candidate ref（M3 待辦） | Resync 承接（`GitOperation.child_candidate` 預先指派、adapter 同操作建 ref、store 同交易寫 `candidate_refs`）；**Archive 隨 Archive live 一併再推**（Archive 在 M3 仍 not-implemented，不寫自相矛盾的 Archive 測試） | §7.10；`m2_adv_08_resync_child_ref_written_in_same_operation` |
| m2-adv-16 L1762 | `worktree_condition(facts, record)` 供刪除前查詢 | 不改 M2 函式；新增純函式 `worktree_condition_with_exit(facts, record)`：條件 (1) ＝ `liveness Impossible` **或** `facts.exited_process_trees` 含該 job；(2)(3)(4) 與 M2 逐欄相同（property） | §4.7、§10.2；`s17f_4_condition_with_exit_matches_m2_on_234` |
| m2 §13.1 第 9 項 L1631 | crash injection 真 kill | 承接（§10.5 十一切點） | F-K 系列 |
| m2 §13.1 第 13 項 | 空 instance → Unknown | 不改；M3 以 `load_claim_facts_with_runtime` 注入非空值 | §5.4 |
| m2 §13.1 第 1 項 | `LINEAGE_REUSE = true`（Resync 子代沿用父 review evidence 與 approval） | 沿用；若 owner 改判，Resync 後 review 重派，job 數期望隨之翻轉（集中於 `development_m3()` 情境） | §12.1 A |
| m2 §13.1 第 2 項 | Resync 是機械 git 操作而非 builder job | 沿用：Core 直接執行 `GitOperationPort::execute(Resync)`，不派 agent | §7.10 |
| m2 §13.1 第 4 項 | system git ≥ 2.38、`GIT_CONFIG_NOSYSTEM`＋空 global 隔離 | 沿用並加固（§6.9.4）：thala 端每個 git 呼叫另帶 `-c core.hooksPath=<thala 擁有的空目錄>`、`-c core.fsmonitor=false`、跨 UID 時 `-c safe.directory=<worktree>`／`<repo>`；diff 類加 `--no-ext-diff --no-textconv`；量測改用逐檔 bytes／mode 基準與不套用 filter 的 plumbing；UID 分離模式 `.git/config`、`refs/`、`worktrees/`、`hooks/`、`info/` 由 Core 擁有（astra r1-10／r1-11）；job 內 agent 自己執行的 git 以 job HOME 的 `.gitconfig` 隔離（不讀使用者設定） | §6.9.4、§7.4.2、§9.4 |
| m2 §13.1 第 5 項 | candidate ref 保留 90 天為呼叫端注入常數 | `DaemonConfig.retention_secs`（預設 90 天） | §4.9 |
| m2 §13.1 第 6 項 | #1302 實機量測來源為 M3 wrapper 契約；build-id 格式留 M4 | 承接量測（wrapper 父層）；格式仍留 M4 | §7.4.2 |
| m2 §13.1 第 12 項 | gate 定義來源 `gates.source_commit ∈ target 歷史`；檔名 L2763 開放 | 檔名定為 `.thala/gates/<id>.json`（待 owner） | §7.9、Q-12 |
| m2 §13.6 對齊需求 | m2 §10.1 散文 `worktree_intent_for` 四參數 vs 程式五參數 | M3 一律引用五參數；請編排者修 m2 文字 | §13.6 |

### 0.3 合成紀錄：移植的 grafts 與處置

| # | 來源（評審） | 移植內容 | 落點 | 偏離原 graft 處（若有） |
|---|---|---|---|---|
| G1 | A §4.7／§5.2／§11.1／§11.5（評審 2、3） | 持久化投影表 `derived_views`：Core 每次推導後寫 `DerivedViewRecord`（下一步、問題、進度、launch 拒絕、pending launch）；monitor 與 CLI 只讀；`view_stale`；lint `s15_1_monitor_server_does_not_reference_derivation`；測試 `v7_deleting_derived_views_rebuilt_next_tick`、`s15_1_query_reads_persisted_view_only`、`s7_status_reports_stale_view_instead_of_deriving` | §4.8、§5.2、§11.1 | 取代 B 的 F-E8「monitor 以 projection 函式現算」；B 原 lint 改為 A 的「不得引用推導與投影函式」。**astra r1-Y3**：`DerivedViewRecord` 只留下一步／問題／進度，`facts_digest`、actions、diagnostic、launch 拒絕、pending launch 欄刪除；該 lint 以行為測試 F-E8／F-E10 取代而刪除 |
| G2 | B §12.2 fixture 索引格式（評審 1） | 每條 fixture 有「輸入／期望／反例／平台／重啟者」欄；索引表含檔案與章節 | §6～§11 各表、§12.2 | 主幹本即 B，A／C 移入的測試一律補齊五欄 |
| G3 | B §10.5（評審 1、3） | K1～K11 切點表、K1 補完規則、`assert_no_loss_no_orphan` 六項共同斷言、`crash_point_compiled_out_without_feature`（定稿改為 CI 步驟 `ci_crash_point_compiled_out_without_feature`） | §10.5 | 切點名改為 `CrashPoint` enum（取 A 的型別化 `FaultPoint` 精神），字串名保留為 serde 值 |
| G4 | B §12.0 `thala-fake-harness`（評審 1） | test-support 的 Rust bin，`THALA_FAKE_AS`／`THALA_FAKE_SCENARIO`、argv.log、付費計數檔、執行計數檔；取代 A／C 的 sh／.cmd／.ps1 | §12.0 | — |
| G5 | B §4.11 text code block（評審 1） | 散文出現的非型別名（Windows API、std trait、PowerShell 旗標、既有變體）集中列於 `text` block，使 `m3_spec_prose_types_are_declared` 以 `code.contains` 通過，不改 M1 lint 的 `COMMON_TYPES` | §4.11 | 清單依本稿實際散文重建，並以腳本自檢（§13.1 WP0 驗收） |
| G6 | C §10.2＋B §10.7.3＋A §10.8（評審 1、2、3 互相衝突） | `thala decide` 對應表：答案只用既有 wire 型別、且 `DecisionKind` 其餘欄位可由 facts 機械填入者才支援核准（六種）；需要計畫未定義 payload 者只收 Reject，修訂走 `submit --revise-*`（四種） | §10.7.3、§14.1 Q-30 | 三位評審意見不一：評審 1／3 要十列全映射、評審 2 要 A 的 reject-only。合成取「機械可填」為界（理由見 Q-30） |
| G7 | B §14.1 狀態欄＋Q-33～Q-35（評審 1） | §14.1 每列「狀態＝待 owner 複核」；Q-33（attempt／generation）、Q-34（E7 歸屬）、Q-35（K1 補完） | §14.1 | — |
| G8 | B §6.6／Q-06（評審 1、3） | Windows Job Object：wrapper 自持 handle、名稱含 runtime instance／job@attempt／nonce、daemon 建立後關閉自己的 handle（定稿改為 wrapper 自我 assign、daemon 見 runtime.json 後才關，§6.3）；lint `daemon_reads_env_only_in_bin_main` | §6.6 | 加 C 的兩段備援（§6.6.3）並由 WP3 spike 先行實測（§0.4 B-W） |
| G9 | C §7.2（評審 1） | `JobId = "j-" + hex16(Digest(claim, stage, stage_contract_digest))`、`ReservationId = "r-" + job_id + "@" + attempt` | §7.2 | 單靠確定性 id 擋不住重複 Ready（評審 1 blocker），另加 §7.2.2 pending Ready 規則 |
| G10 | C §13.2 授權表第 6 列（評審 1） | Merge 實作時 `crates/thala-git/tests/operation.rs:398` `git_unimplemented_operations_are_rejected_not_unknown` 需把 Merge 移出迴圈 | §13.2 第 8 列 | **astra r1-Y1 後失效**：Merge 延至 M4，既有測試不改 |
| G11 | C §10.1 `worktree_condition_with_exit`（評審 1） | 新純函式承接 daemon 退出事實，property「(2)(3)(4) 與 `worktree_condition` 逐欄相同」；不改 M2 函式與 M1 enum | §4.7、§10.2 | 簽名取 `(facts, record)`：退出事實已在 `facts.exited_process_trees`，不另傳布林 |
| G12 | C §10.1 第 1 步＋§10.4（評審 1、2、3） | `git worktree add` 非 crash 失敗的處置（保留 intent、hint `launch_refused`、`Diagnostic::ResourcePolicy`、doctor、job 維持 Ready、可 cancel）；操作者走查 E2E（Linux 完整＋Windows PowerShell smoke） | §10.1、§10.8 | 走查改用 plan 變體 `development_m3_local`（Q-37），並加入 C8 雙殺步驟與 cancel 步驟。**astra r1-Y1**：走查（E0）與 plan 變體延至 M4，`git worktree add` 失敗處置保留 |
| G13 | C §11.5、§6.7（評審 1、2、3） | Core tick 逐 claim 取 `Result`（`c6_one_claim_facts_error_does_not_stop_tick`）、壞投影列隔離（`c6_corrupt_derived_view_row_isolated_to_that_claim`）、daemon 重啟認養存活 Core、`THALA_RUNTIME_INSTANCE_ID` supervisor 注入、`s15_2_cursor_replay_has_no_gap_under_concurrent_writes`、per-persona 預設逾時（builder 3600／reviewer 1800／planner 900） | §6.7、§6.8、§7.1、§11.2、§11.5 | 注入優先序寫成規則（§6.8），回應評審 3 blocker |
| G14 | A §6.2 第 4 步、§9.5、Q-26（評審 2） | per-job HOME：launch 時把 pinned 清單全部 Valid skill 自內容定址快取複製到 job HOME（Windows 不建 symlink），重算 digest 寫入 `LaunchRecord.materialized_skills`；HOME 指向 job HOME；只複製 harness 命令表 `credential_files` 列出的檔（0600）；標明提前 M4 L2148 最小版 | §6.2、§9.4、§14.1 Q-27 | 評審 3 反向要求沿用 B 的「不隔離 HOME」；合成採評審 2（L823 證明需要），但 credential 來源 `credential_source_home` 必可注入、測試只用 temp HOME，回應評審 3 的政策疑慮（理由見 Q-27）。**astra r1-9**：materialized skills 改放 job HOME 之外、祖先鏈 job 不可替換的受保護位置，由 adapter 以絕對路徑交付。**owner 裁決 2026-10-10（威脅模型 A，§1.0）**：祖先鏈保護刪除，只保留執行前後 digest 比對（§9.4） |
| G15 | A §8.4（評審 2） | `LoginState::Unknown` → `credential_ok=false` → `UnavailableDoctor`；未提供 LoginStatus 命令的 harness 一律 doctor；風險節明寫 fake 全綠不代表真實 harness 可用 | §4.2、§8.4、§14.4 | 取代 B 的「login Unknown 視為可用」。**定稿撤回**：與計畫 L1539／L1553／L1557 衝突且形成死鎖（審查回應第 46 條），改回計畫原文：login Unknown 視同可用並標「登入未知」，真實 job 回 AuthRequired 才轉 LoggedOut（§0.5-22、§8.4） |
| G16 | A §4.3／§4.4 純函式（評審 2） | `rediscover_decision` 判定表、`classify_failure`、`actual_build_from_location`（含 A `actual_build_from_load` 的條件）、`path_within`、`launch_recheck_for`、`quota_after_job`、`cancel_targets` 的簽名與表驅動案例；A 的 `ProcessFacts` 與 `tree_member_count == Some(0)` 條件併入 inspect | §4.3、§4.4 | B 的 12 列真值表保留為主表；A 的 `RuntimeFacts`（daemon→Core IPC 輸入）不移植：本稿 Core↔daemon 無 IPC，退出事實走 `process_tree_exits` 表。**astra r1-2**：`inspect_outcome` 把 tree 成員數併入判定（`ForeignProcess` 必為 tree 成員 0） |
| G17 | A §12 D、§13 RULES（評審 2） | lint `daemon_calls_only_runtime_writer_entry_points`、`core_and_cli_do_not_call_runtime_writer_entry_points`；WP 驗收「Windows job log 中 `windows_` 測試數 > 0」 | §5.4、§12.1 E、§13.1 | — |
| G18 | A §13 WP2／WP3 切法（評審 3） | WP2 只含 0004 SQL、migrate、schema、immutability 與 SQL 層測試（可與 WP1 平行）；WP4 才寫 store API（依賴 WP1 與 WP2）；WP0 預先宣告全部 `pub mod` 空檔 | §13.3 | 包號依本稿順序重編 |
| G19 | A §4.X 完整型別（評審 3） | `AgentStatusView`、`MonitorProtocolVersion`、`MonitorError::CursorExpired`、`DoctorKind`、`ProcessFacts`、`StoreError` 新變體、`Subscribe`／`RuntimeStatus`／`Doctor` 三查詢 | §4.3、§4.8、§4.11 | `RuntimeStatus` 不帶 `refresh`（評審 3 指出唯讀 monitor 內觸發寫入不乾淨；refresh 改由 CLI 先 discover 再查詢，沿 B §8.7；**astra r1-17** 再改為 status 只讀 durable snapshot 並標鮮度，刷新走 `thala refresh` 與 daemon 的有限併發 discovery 工作）；`DoctorKind` 由十一類擴為十四類（定稿再加 `SnapshotIsolated` 為十五類） |
| G20 | A §6.7、§6.8（評審 3） | Core 單例鎖（`core.lock`＋identity 判活）、Core 死亡 backoff（1、2、4…上限 60 s；連續 10 次在 30 s 內死亡即停止並寫 doctor）、daemon 重啟沿用存活 Core；`cancel.json` 與 `CancelReason` 四類表 | §6.7、§6.10 | — |
| G21 | B 自身修正（評審 2） | WP 相依：`AgentPort` trait 骨架與 `thala-fake-harness` 移到 daemon-platform 包，使 wrapper 可編譯；§4.X 白名單依字母排序 | §13.3、§4.X | — |
| G22 | B Q-27 反向要求（評審 3） | 「無 fixture 可倒推的機制不做」原則保留；但 HOME 隔離改採 G14（見該列理由） | §14.1 Q-27 | 部分不採：理由見 Q-27 |

### 0.4 合成紀錄：blockers 處置

| # | blocker（評審） | 處置 | 落點 |
|---|---|---|---|
| B-1 | 【評審 1】dispatch 後未 launch 的 current Ready 列不被推導視為進行中（`next_step.rs:2862–2869` attempt＝同 stage `max(attempt)+1`；`:746–776` `running_current` 只收 `Launched`），下一輪會再派 attempt+1、重複 Reserve | **不改 M1 推導**；Core 每 tick 在派工前呼叫新純函式 `reconcile_pending_ready(facts, actions, binding_actions)`（astra r3-1 增第三參數）：同 stage 有 current Ready 列且推導的 ReadyJob 綁定（除 attempt 外）相同 → 不派新列、投影改寫為「等待 launch」；綁定不同或推導不再要求 → 舊列 `is_current=0`＋依 M1 ledger 狀態鏈合法收帳（Bind→Settle(0)→Release，§7.8；同交易），再派新列。測試 `s7_2_pending_ready_job_not_redispatched`、`s12_reserve_not_duplicated_on_refused_launch`、`s7_2_superseded_ready_job_releases_reservation`、property `s7_2_reconcile_pending_ready_never_two_current_ready_per_stage` | §4.4、§7.2.2、§14.1 Q-38 |
| B-2 | 【評審 1】root daemon 與 Core UID 都寫 SQLite，root 先開會建出 root 擁有的 `-wal`／`-shm` | 規則：(1) state db 只由 Core UID 建立（`thala-core --init` 或首次啟動），daemon 在 root 模式下若 db 不存在或 owner ≠ `core_uid` 拒絕啟動；(2) daemon 開檔後與每次 checkpoint 後 `ensure_db_sidecar_ownership`（`-wal`／`-shm`／`-journal` 若存在且 owner ≠ db owner → `fchown` 為 db owner，失敗即拒絕寫入並 doctor）；(3) 依賴並以測試確認 SQLite unix VFS 在 euid 0 時把新建的 WAL／SHM／journal chown 為 db owner 的既有行為；(4) 預先授權的第二方案（Q-39）：daemon 常態 `seteuid(core_uid)`、只在 spawn wrapper 時暫回 euid 0。測試 `s11_6_root_daemon_db_sidecars_owned_by_core_uid`（`#[ignore]`＋CI sudo 步驟）、`s11_6_daemon_refuses_root_mode_when_db_owner_mismatch` | §6.9.3、§14.1 Q-39 |
| B-3 | 【評審 1】Merge 實作使 `operation.rs:398` 測試紅；A、B 宣稱不改 | 列入 §13.2 授權表第 8 列（G10）；迴圈改為 `[CreatePullRequest, CloseIssue, Archive]`，Merge 另由 `git_merge_local_cas_receipt` 覆蓋。**astra r1-Y1 後失效**：Merge 延至 M4，該測試不改、`git_merge_local_cas_receipt` 刪除 | §13.2 |
| B-4 | 【評審 1、2、3】Archive 未實作，development plan 的 `required_closing_operations` 含 archive（`crates/thala-testkit/plans/development_m2.json:18`），claim 無法自動 done；B 的 Archive 測試自相矛盾 | owner 裁決前的暫定（Q-37）：M3 出關的端到端 claim 使用新 plan 變體 `development_m3_local.json`（`required_closing_operations = ["delete_branch","create_candidate_ref"]`，其餘與 development 相同）並要求走到 `Close(Done)`；預設 development plan 只要求走到 ship candidate＋Merge，之後由推導依 M1／M2 規則呈現 Archive not-implemented 的結果（不宣稱 done）；刪除 B 的 `m2_adv_08_archive_*` 測試，Archive 子代 ref 隨 Archive live 再推。**astra r1-Y1（編排者暫定）**：M3 不走到 Done、不建 plan 變體；端到端 claim 以 `thala cancel` 結案並驗 Cleanup Zero，development 到 Done 劇本延至 M4 | §7.10、§10.8、§14.1 Q-37 |
| B-5 | 【評審 1、3】三 harness 的登入／額度／model 命令、agy CLI 名、實際 model 回報位置計畫未定義；login Unknown 語意三份不一 | 統一為 fail-closed（G15）；M3 出關以 fake harness 證明機制；**dogfood 前置**：owner 填寫 §14.5 的「harness 命令表填表責任」清單（每 harness 七欄），未填者該 harness 在真實環境恆為 `UnavailableDoctor`，且 `identity_pointer` 未填 → 每個 job `ContractViolation`（C5 fail-closed 的直接後果，風險節明示）。**astra r1**：執行檔、版本／登入狀態命令與輸出樣本等技術事實已由編排者以本機已安裝 CLI 查明填入 §8.2 預設；`identity_pointer` 由 WP8 以已安裝 CLI 查明（技術事實，非 owner 輸入）；§14.5 只留政策項 | §8.2、§14.5 |
| B-6 | 【評審 1、3】unsafe 與 Linux session 取捨 | 採 B：daemon crate 自有 `unsafe_code = "deny"`，只在 `src/platform/` 下 `unix*.rs`／`windows*.rs` 允許；Linux 在 `pre_exec` 呼叫 `setsid()`（符合 L1032「session/group」）；lint `unsafe_only_in_platform_modules`；CI Linux 加 `x86_64-pc-windows-gnu` clippy；全部寫入 WP0（Q-25 待 owner 裁決） | §2.2、§14.1 Q-25 |
| B-W | 【評審 1、2、3】Windows 只能 CI 驗；Job Object 名稱在所有 handle 關閉後能否重開未實證 | 新增 WP3 `m3-windows-spike`（WP0 後、與 WP1／WP2 平行）：Job Object 以名稱重開、Named Pipe round trip、pwsh 版本與原生命令退出碼；spike 結果依 §6.6.3 的決策規則選定主方案或預先授權的第一備援（第二備援非 Job Object，需 owner 裁決，審查回應第 44 條）；每包驗收要求 Windows job log 中 `windows_` 測試數 > 0 | §6.6.3、§13.3 WP3 |
| B-P | 【評審 1、3】M2 修正包未合併 | 列為前置（文件開頭）；WP0 驗收含「重新 grep 掛點並回報差異」；0004 編號可順延 | 文件開頭、§5.0、§13.3 WP0 |
| B-F | 【評審 2】terminal.json／runtime.json 可被 job 偽造（nonce 非祕密；runtime 目錄 job 可寫） | 信任模型（§6.9）：(1) wrapper 父層保持 daemon 身分（root 模式為 root），只對子 shell 降權；(2) runtime 目錄 owner＝daemon UID、group＝Core group、0750，job UID 不可讀寫；(3) 每 attempt 一把 32 bytes 金鑰只放在 job 不可讀的 `launch.json`，`terminal.json` 帶 `mac = HMAC-SHA256(key, canonical body)`，Core 驗 MAC 不符 → `Failed(OutputInvalid)`；(4) wrapper 在 process tree（以 session 判定，§6.2.3）只剩自己時才量測並寫 terminal；`rediscover_decision` 對存活 process 永不回 `Harvestable`；(5) MAC 驗證先於採信 terminal 的任何欄位（含 `timed_out`，§7.4.1）。測試 `s11_4_terminal_mac_mismatch_is_output_invalid`、`s11_4_runtime_dir_not_writable_by_job_uid`（root）、`c8_harvest_never_while_tree_alive`。**astra r1-Y2（編排者暫定）**：HMAC（(3)、(5) 與 MAC 測試）刪除——寫入者邊界由 (1)(2) 的 UID 分離與受保護 runtime 目錄提供；同 UID 模式不宣稱防偽，結果標 isolation level | §4.3、§6.9、§7.4.1 |
| B-U | 【評審 2】同 UID 模式沒有隔離仍照常接受 evidence | 信任等級 `JobIsolation`：非 root 或 Windows 時，daemon **預設不 launch 任何 job**（觀察模式：discover、status、monitor 照常；doctor `UidSeparationUnavailable`）；設定 `same_uid_opt_in = true` 才派工，且每筆 `job_results.isolation = 'same_uid_opt_in'`（可稽核）。測試 `s11_6_same_uid_without_opt_in_launches_nothing`、`s11_6_same_uid_opt_in_results_marked`。**astra r1（Q-36，編排者暫定）**：同 UID evidence 可用於一般驗收標準，但 `ship_required` gate 的 evidence 必須來自 UID 分離執行（M4 容器），同 UID 產出者以 `accepted=false` 寫入；M3 不 ship。**astra threat-A 9**：opt-in 落點改為「daemon 能力（`DaemonConfig.same_uid_execution_enabled`）＋逐 claim 授權（`Authorization.same_uid_opt_in`，預設 false）兩者皆真才 launch」，launch 重查與 spawn 前交易重驗；測試另加 `s11_6_same_uid_requires_authorization_opt_in_rechecked_at_launch` | §6.9.2、§14.1 Q-36 |
| B-1302 | 【評審 2】#1302 量測可繞過（job 側量測、job 控制 git 環境、`status --porcelain` 不含 ignored、target 可預置） | 量測者為 wrapper 父層 fork 出的 Core UID 子程序（job 之外、process tree 已空後；定稿改用 plumbing 與 hooksPath／safe.directory 防護，§6.9.4）；git 以隔離環境執行（`GIT_CONFIG_NOSYSTEM=1`、`GIT_CONFIG_GLOBAL` 空檔、清除 `GIT_DIR`／`GIT_WORK_TREE`／`GIT_INDEX_FILE`／`GIT_CONFIG_PARAMETERS`、`-c core.fsmonitor=false`）；launch 前 worktree 必須「含 ignored 全空」（daemon 新建的乾淨 checkout，排除預置產物）；執行後 tracked 內容不得變、`HEAD^{tree}` 等於 launch 時；`CARGO_TARGET_DIR` 由 env 強制為 worktree 內（env 優先於 `.cargo/config.toml` 的 `build.target-dir`）；gate 執行物只能來自 gate 定義宣告的產物目錄。同 UID 模式下量測與 job 同 UID，信任等級依 B-U 標記。**astra r1-5／r1-6**：gate 執行物改由受信任 runner 解析並直接啟動（記錄路徑與 digest），tracked 比對改為受信任 checkout 的逐檔 bytes／mode 基準。**owner 裁決 2026-10-10（威脅模型 A，§1.0）**：保留受信任 runner 解析與執行 artifact（worktree-local target、產物清單與 digest）與收取時 tracked 比對；gate／reviewer worktree 唯讀、build 後鎖定 target、UID 獨佔窗口與 Python 受限搜尋路徑刪除 | §7.4.2、§14.1 Q-10 |
| B-X | 【評審 2】gate 退出碼保真（多命令／管線只回最後一條；pwsh -Command 原生命令退出碼不保證） | wrapper 對 bash 前置 `set -euo pipefail`；Windows 只接受 pwsh ≥ 7.4（定稿由 7.3 上修：`$PSNativeCommandUseErrorActionPreference` 在 7.3 仍為實驗功能，審查回應第 34 條），前置 `$ErrorActionPreference='Stop'; $PSNativeCommandUseErrorActionPreference=$true` 並以 `exit $LASTEXITCODE` 收尾；pwsh 缺或版本不足 → gate job 不 launch（`ExecutorConfig`，doctor）。反例測試 `s12_6_gate_exit_fidelity_bash_sequence_and_pipeline`、`s12_6_windows_gate_exit_fidelity_pwsh_native`、`s12_6_windows_powershell_5_refused_for_gate` | §6.2.2、§14.1 Q-26 |
| B-S | 【評審 2】skill 使用與送進 harness 內容的證明不完整 | wrapper 父層在 job 結束後重算 job HOME 內 materialized skill 的 digest，不符 → `Failed(InputMutation)`；規格明寫 L823 在 M3 只能證明「送入前內容＝snapshot 且執行後未被改動」，harness 實際讀取內容的證明留後續（used_skills 仍為 adapter 解析的回報）。**astra r1-8／r1-9**：snapshot 改放 job 無法替換祖先路徑的受保護位置；required skills 非空時收取必須 `skill_usage_reported=true` 且全部 required digest 有使用紀錄。**owner 裁決 2026-10-10**：「受保護位置／祖先路徑不可替換」刪除，保留執行前後 digest 比對（§9.4） | §9.4、§9.6；`s9_4_skill_mutated_during_job_is_input_mutation` |
| B-K | 【評審 2】`Undetermined`／`KeepForDoctor` 沒有解除路徑 | `thala doctor --confirm-absent <job>@<attempt> --reason <text>`：當下 inspect 不為 `Alive` 才接受。定稿修正（審查回應第 38、45 條；astra r2-1／r2-9 再修）：Launched＋`Unreadable` 時，未帶 `--accept-overlap-risk` 一律拒絕（退出碼 3、不寫任何列）；帶旗標者為 owner 的 durable 確認（契約變更，Q-41），寫 `process_tree_exits(origin='manual_recovery')`，Core 依一般路徑合成 `Failed(ProcessCrash)`，worktree 搬隔離目錄而不刪；Ready 且只有 launch.json 時 nonce 掃描無 process 才 `AbandonUnlaunched`。`thala cancel` 對含判定不了 job 的 claim 照常結案。runtime epoch 改變時**仍須 probe 確認舊 process 已不存在**才 `ConfirmedAbsent`（§6.7、§6.8）。**astra r1-1／r2-1（編排者暫定）**：「未機械確認退出」另立為 durable 派工禁止條件（`stage_dispatch_holds` 的 `ExitUnconfirmed`），只由機械退出證據或 owner 的 durable 確認解除，任何 decision（含 `BlockedResolved`）都不解除。**astra threat-A（編排者暫定，待 owner 複核；Q-41）**：`--accept-overlap-risk` 與 `manual_recovery` 退出列刪除（與 L1032 衝突）——Launched＋`Unreadable` 的 confirm-absent 一律拒絕且無人工解除；可識別且存活者由 cancel／supersede 走 kill 後以機械證據確認退出，`Unreadable` 維持 `KeepForDoctor` 與派工禁止，owner 可取消該 claim；派工禁止另涵蓋「spawn 前已登記 launch 中」的 Ready 列（`launch_pending`，§6.3、§7.2.2） | §6.7.2、§10.7.6；`c8_unreadable_job_has_no_manual_release_and_exits_only_mechanically`（astra threat-A 改名）、`c8_confirm_absent_refused_while_alive` |
| B-SD | 【評審 3】daemon 優雅關閉與就緒性 | SIGTERM／SIGINT（Windows Ctrl+C／Ctrl+Break）：停止 launch、monitor 停止接新連線、通知 Core 結束當前交易後退出、**不殺 job**、刪 `daemon-ready.json`、exit 0；就緒＝啟動序列完成後原子寫 `<state_dir>/daemon-ready.json`；log 一律寫 stderr（可加 `--log-file`）。測試 `linux_s11_2_daemon_sigterm_leaves_jobs_running`／Windows `windows_s11_2_daemon_ctrl_break_leaves_jobs_running`（共用 `s11_2_daemon_shutdown_leaves_jobs_running`）、`s11_2_daemon_ready_file_after_startup` | §6.1.2 |
| B-RI | 【評審 3】容器內 boot_id 等於主機 | runtime instance 來源優先序：`THALA_RUNTIME_INSTANCE_ID`（supervisor 注入）＞ 開機 epoch（Linux boot_id、Windows 開機計數 `BootId`；定稿不再用四捨五入的開機時間）；新 instance 只在前一 instance 的 launched job 全部確認結束後才寫入（§6.8）；M4 換成 container start token；測試 `s17c_8_injected_runtime_instance_overrides_boot_epoch` | §6.8、§14.1 Q-18 |
| B-OB | 【評審 3】chaos 時觀察面存活 | monitor 在 daemon thread；monitor 不可達時 `thala status` 降級為唯讀 SQLite 直讀 `derived_views` 與 snapshots，輸出標 `degraded=true`、各 claim 照實 `view_stale`。測試 `s15_cli_status_degrades_to_read_only_sqlite_when_monitor_down` | §10.7.4、§11.3 |
| B-CAP | 【評審 3】八張 claim 平行的容量與公平性未量化 | 設定 `worktree_capacity`（預設 8；供 M2 `workspace_capacity` 推導上限）；Core 每 tick 寫 `<state_dir>/core-tick.json`（`TickStatsView`：tick 耗時、最慢 claim 載入耗時、open claim 數、live job 數、live worktree 數），status 顯示、超過門檻（tick > 5 s）進 doctor `TickSlow`；交易內禁 process／git I/O（lint）；雙寫者壓力測試 `s5_dual_writer_stress_no_busy_error`；容量觀測 smoke `c6_eight_claims_parallel_tick_budget`（非出關） | §7.1、§11.4、§12.1 |
| B-UNI | 【評審 3】三份互相矛盾須統一 | (a) cancel 結果：每個已 launch 的 attempt 恰一列結果——有 terminal 照收，無 terminal 合成 `Failed(ProcessCrash)`；non-current 一律 HistoryOnly；`Timeout` 取消的 job 仍 current，合成 `Failed(Timeout)` → Retry。(b) runtime 目錄：`job-<job_id>@<attempt>`。(c) CLI 寫入：直接經 store 交易入口寫 SQLite（無 Core endpoint）。(d) gate stage：`LaunchKind::Gate`，不經 harness。(e) Archive：not-implemented（B-4） | §6.2、§6.10、§7.9、§10.7 |
| B-DW | 【評審 3】兩個 SQLite 寫入者鎖競爭 | 寫入者分工表（§5.4）＋lint；全部入口 `BEGIN IMMEDIATE`、`busy_timeout=5000`（重試採無進度期限，§5.4）、交易內不得做 process／git I/O；`s5_dual_writer_stress_no_busy_error` | §5.4 |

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
14. **#1307 的定義**：全文只在 L2108 出現；沿用計畫原文「長 job 不堵 control plane」作為定義（astra r1，編排者暫定），F-R2 的兩秒／三秒只是測試參數（可注入），不是新的出關門檻。
15. **§17.2 空集合 → pi**（L1555）：M3 不接 pi，空集合直接 `Blocked{NoEligibleAgentModel}`，與 M4 不同（F-A8）。
16. **§11.6 L960「單一 container 內至少分 Core、builder、reviewer、candidate-test UID」vs M3 非容器**：M3 的多 UID 為條件式（Linux root 才啟用）；同 UID 模式以 B-U 的 opt-in 表達信任降級，不宣稱等價（Q-05、Q-36）。
17. **budget（L2146 列 M4）vs launch 重查要求 reservation 有效（L964）**：M3 提前最小版（Q-13）。
18. **attempt HOME／credential（L2148 列 M4）vs L823 materialization 證明**：M3 提前最小版（Q-27）。

以下 19～28 為對抗審查後新增（§15）：

19. **runtime instance 改變 ≠ 舊 job 已死（C8-C L308、§11.11 L1000、§17C.7 L1799、L1032、§17C.8 L1805）**：合成稿以「instance 不同」直接判 ConfirmedAbsent，違反「確認 job 已不存在後才新 attempt」。定稿：instance 不同時仍以 PID＋start time＋nonce probe，只有 Exited／ForeignProcess（tree 成員 0）才 ConfirmedAbsent；且新 instance 只在前一 instance 的全部 launched 未收取 job 都確認結束後才寫入 `runtime_instances`（§6.8 閘門），M1 `liveness` 遇 instance 不同即回 Impossible 的規則因此不必翻案。Windows epoch 改用開機計數（`BootId`）而非四捨五入的開機時間，避免同一次開機內翻轉（L1805）。
20. **〔astra r1 撤回，見第 31 條〕#1302「解析執行物位置」只部分承接（m2 §13.3 L1651、§17D.2 L1907）**：M3 以 gate 定義宣告 `exec=<相對路徑>`、job PATH 限縮為 worktree 執行物目錄＋設定列出的 toolchain＋最小系統目錄、宣告執行物 realpath 必須在 worktree 內來證明；未宣告 → `actual_build=None`。不解析 Python `__file__` 等直譯器載入位置；gate 命令若以絕對路徑呼叫 worktree 外的已安裝產物，屬 gate 定義（取自 target base、受 review）的問題而非候選竄改，M3 不防。剩餘缺口交 owner（Q-10）。
21. **confirm-absent 與 L1699 條件 (1)、L1032**：計畫要求以 PID＋start time＋nonce 確認退出、「真正死亡才新 attempt」。〔astra r2 修正，見第 38 條〕原定稿（`Unreadable` 時主 agent 的確認合成 `Failed(ExecutorConfig)`、主 agent 回答 `BlockedResolved` 後重派）已撤回；〔astra threat-A 再修，見第 52 條〕人工確認路徑整體刪除，worktree 只在機械確認退出後依一般序列刪除（§6.7.2、Q-41）。
22. **login Unknown（§17.2 L1539、L1553、L1557）**：合成稿 G15 把 Unknown 視為不可用，與「unknown 視為可用、真實 job 是最終裁判」衝突且死鎖（Unknown 不派工 → 永遠得不到真實 job 訊號）。定稿以計畫為準：`cli_present ∧ login ≠ LoggedOut` → `credential_ok`，status 標「登入未知」；真實 job 回 AuthRequired → 寫 LoggedOut（§8.4、Q-22）。
23. **ModelList 命令（L1014 封閉列舉四種免費訊號）**：合成稿另設 ModelList 命令，超出 L1014。定稿刪除 `HarnessCommandKind::ModelList`；可用 model 只來自命令表的宣告清單，status 對未經真實 job 觀測的 model 標「未驗證」（E3／L1018 的「實際可用性」以 label 誠實呈現，§8.7）。
24. **〔astra r1 修正時機，見第 34 條〕skill 掃描執行者與時機（§9.6 L835「daemon 啟動時與定期」、§18 M4 L2142）**：定稿由 Core 在啟動與每個 tick 推導前掃描（daemon 不掃），理由是掃描必須排在推導之前（E4-2）；這同時提前 M4 L2142 的 skill 部分（Q-02）。
25. **〔astra r1 撤回，見第 30 條〕E9（§18 M4 出關 L2170）提前到 M3**：L1016 屬 §11.12 正文，且 M3 status 已有即時 discover；提前理由記 Q-45。
26. **Windows 第二備援（S2 L2102、E5 L2128、L1032 皆寫 Job Object）**：非 Job Object 方案不得預先授權宣稱 E5 通過；spike 主方案與第一備援皆失敗時以計畫衝突回報 owner（§6.6.3）。
27. **最小權限（§11.6 L960、§17C.6 L1791、§22.3 L2801）**：wrapper 只保留 kill、降權與寫 terminal 所需的 root；git 量測由 fork 出的 Core UID 子程序執行，讀 job 可寫路徑一律 `O_NOFOLLOW`＋擁有者驗證（§6.9.4）。
28. **required skill 省略（L842）與「每 job 有實際 skill 使用紀錄」（§9.6.1 L858）**：計畫未定義後果。定稿暫定：不能回報 skill 使用的 harness 不得承擔有 required skill 的 stage（eligibility，比照 skill 支援）；能回報但省略 required skill → `Failed(ContractViolation)`；出關報告逐 harness 標示 E4 第四項是否在真實 harness 成立（Q-44）。〔astra threat-A，編排者暫定〕缺乏真實 harness 的 skill 交付／使用證據時 E4 一律未完成（第 53 條、Q-54）。

以下 29～37 為 astra 對抗審查第 1 輪（§15 astra r1）後新增：

29. **本機 Merge 不再提前（§18 M4 L2152）**：合成稿 Q-16 提前的本機 Merge、V8 live 對帳與 development 到 Done 劇本撤回，回到計畫 M4 列；M3 出關＝§18 M3 的 E1～E7＋§9.2 的 E8（astra r1-Y1，編排者暫定）。
30. **E9 不升為 M3 必過門檻**：§18 M3 出關欄（L2120–2132）未列 L1016，提前理由不足以改變計畫的出關分界；測試保留為範圍測試（Q-45，編排者暫定）。合成稿 §0.5-25 撤回。
31. **#1302「解析執行物位置」恢復全量承接（m2 §13.3 L1651）**：§0.5-20 的宣告式子集撤回；gate 候選程式由受信任 runner 解析並啟動（§7.4.2、Q-10）。殘餘：candidate 自己的 build script 刻意把外部程式寫入 target 屬 candidate 行為（review 範圍）。
32. **本機 gate stage 不經選模（C6 L252–256 vs M1 選模）**：M1 推導對 gate stage 仍套用可用性判定，違 minimal C6「只有真正依賴故障的 step 受影響」；以 M1 additive 修改（`AgentModel::local_gate()` 與 gate stage 跳過訂閱可用性）落地，列 §13.2 第 13 列、§1.4 第二個例外（Q-29，編排者暫定）。
33. 〔owner 裁決 2026-10-10：builder HEAD 唯讀撤回，UID 分離模式的權限保證只涵蓋共用 refs 與 worktree 登記，見第 47、48 條〕**E7 的保證方式（L1036–1038、L2132、§11.12「builder 不掌握 authoritative branch control」）**：UID 分離模式以權限保證（builder 不寫任何 ref、不能寫自己的 HEAD（astra r2-3，第 40 條）、不能新增 worktree metadata）；同 UID 模式只保證收取時一致——對 E7「不能自行換 branch」的字面是契約降級，明列並以 isolation level 標示（Q-34）。
34. **skill 刷新時機（§9.6 L835「daemon 啟動時與定期」）**：改為 Core 啟動時＋形成新 ReadyJob 前＋明確刷新入口（`thala refresh --skills`）；不再每 tick 掃描，因此不再提前 M4 L2142 的「定期」部分，只保留執行者改為 Core 的偏離（Q-02）。
35. **status 不同步 discover（§11.12 L1018、§17.2 L1543）**：`thala status` 立即回 durable snapshot 並標鮮度；刷新為獨立有限併發工作。「launch 前重讀」由 daemon 以非阻塞方式滿足（重讀完成前該 job 本輪不 launch），不讓單一 harness 卡住 control plane（L2108「長 job 不堵 control plane」）。
36. **觀測有效期（§17.2 L1541–1557「何時再看」欄）**：失敗觀測帶時間與有效期（retry-after／reset／無 reset 時一小時），到期後觸發免費重新盤點；Unknown 的 discovery 結果不得抹除尚有效的失敗觀測。
37. **未機械確認退出不得新 attempt（C8-C L308、§11.11 L1000、L1032）**：除既有 runtime instance 閘門外，Core 端以 `stage_dispatch_holds` 對每個 stage 另立 durable 派工禁止條件；〔astra r2 修正，見第 38 條；astra threat-A 再修，見第 52 條〕解除依據只剩機械退出證據，任何人工回答或確認都不解除（Q-41／Q-43，編排者暫定）。

以下 38～42 為 astra 對抗審查第 2 輪（§15 astra r2）後新增：

38. **人工回答不等於機械退出確認（L1032「只有 job/daemon/runtime 真正死亡才新 attempt」、L1699 條件 (1)）**：astra r1 版允許 confirm-absent＋`BlockedResolved` 後重派，舊 process 若仍存活即違反 L1032（astra r2-1）。定稿：`ExitUnconfirmed` 只由機械退出證據（wrapper terminal、daemon `tree_exited`／`runtime_instance_changed` 退出列、`liveness` Impossible）解除；〔astra threat-A 撤回，見第 52 條〕原「owner 以 `thala doctor --confirm-absent` 加人工承擔旗標寫入 durable 確認」的契約變更不採，`Unreadable` 的 confirm-absent 一律拒絕。合成結果改回一般的 `Failed(ProcessCrash)`（不再借用 `ExecutorConfig`），避免 M1 對 Blocked 類失敗的過濾（`latest_stage_failure` 不讀 `BlockedResolved`）使 stage 永久停住（astra r2-9；§13.6）。
39. 〔owner 裁決 2026-10-10 撤回（威脅模型 A），改為收取時比對 tracked 檔，見第 47 條〕**gate／reviewer 的候選來源在執行期間對 job 唯讀（m2 §13.3 L1651「實際被載入執行的產物」；編排者裁決 2 的 UID 分離防護）**：astra r2-2 指出 UID 分離只保護 runner 紀錄，不保護被測原始碼。定稿：UID 分離模式下 gate／reviewer worktree 由 Core UID 擁有、對 job 唯讀，cargo build 只寫 `<worktree>/target/`，build 階段結束後 runner 把 target（`target/tmp/` 除外）轉為 root 擁有且 job 不可寫，再啟動產物（§7.4.2）。同 UID 模式仍只承諾前後一致。
40. 〔owner 裁決 2026-10-10 撤回：builder 回到在自己的 worktree 內提交，見第 48 條〕**E7 的權限保證需要 HEAD 不可寫（L1036–1038、L2132；編排者裁決 9）**：refs 唯讀不能阻止 builder 切換既有 branch（只需寫自己的 HEAD，astra r2-3）。定稿：UID 分離模式下 `.git/worktrees/<id>/`（含 HEAD）亦由 Core 擁有、對 builder 唯讀，builder 不能切換 HEAD，因此也不在 worktree 內提交；builder 的輸出是工作樹內容，收取時由 Core 以受信任 git 依 launch commit 形成 commit 後建立分支 ref，再經 L1036 的驗證鏈（commit 存在、input／lineage、允許修改範圍、branch／worktree 規則、terminal 結果）接受（§7.4.4）。對計畫 L1036「agent 輸出的 commit」與編排者裁決 9「以 detached HEAD 提交」的字面皆為偏離：commit 由 Core 代為形成，驗證鏈不變（Q-34）。同 UID 模式只保證收取時一致（HEAD 必須仍為 launch 時的 detached commit）。
41. 〔owner 裁決 2026-10-10 改寫：受限搜尋路徑刪除，改為一般執行＋載入位置記錄，見第 49 條〕**直譯器型 gate 的載入位置（m2 §13.3 L1651 的 Python `__file__` 例）**：`WorktreeExec` 只驗入口腳本位置不足（astra r2-4）；r2 的獨立 process probe 讀 `__file__` 也不足，因 `__file__` 可被 module 改寫、probe 與實際執行沒有綁定（astra r3-5）。定稿：不採信自報位置，改為**限制搜尋與載入來源**——runner 以 `python3 -I -S -B` 加受信任 bootstrap 在同一 process 內把模組搜尋路徑限定為 worktree 與 stdlib 後執行入口；worktree 外套件無從被 import。m2 §13.3 L1651 的「`<pkg>.__file__` 在 worktree 內」例改以「搜尋路徑只含 worktree 與 stdlib」落地，限制為 WorktreeExec 只能使用 stdlib 與 worktree 內程式碼（Q-10、Q-12、Q-52）。
42. **容量的兩種計數（§7.2.3；編排者裁決 12）**：單一加總的 slot 佔用無法同時滿足「派工計入 pending Ready」與「launch 只計實際執行」（astra r2-7）。定稿：`SlotUsage` 分列 pending Ready、未收取 launched 與 worktree 預留；派工用預留總量、launch 用實際執行量（Q-46）。

以下 43～46 為 astra 對抗審查第 3 輪（§15 astra r3）後新增：

43. 〔owner 裁決 2026-10-10：私有 gitdir 偵測與 `--git-dir` 明確路由刪除，保證範圍縮為收取時一致，見第 47 條〕**E7 的保證範圍是 authoritative 狀態（L1036「builder 不掌握 authoritative branch control」、L1681、L2132；編排者裁決 9）**：r2 宣稱 switch-and-restore「無從發生」過寬——builder 可在 job HOME 建替代 gitdir（`commondir` 指回原 repository）並經 `.git` 入口或 `GIT_DIR` 使用它，切換既有 branch 只寫替代 HEAD（astra r3-2）。定稿：權限保證 authoritative 狀態（全部 ref、登記的 HEAD、worktree 登記、共用 config／hooks）不可被 builder 改變；thala 端不經 `.git` 入口路由；收取時驗入口未被改寫；私有 gitdir 內的模擬切換只等於工作樹內容編輯，由 Core 形成 commit（parent＝`launch_commit`）後經 `CandidateChecks` 驗證（§6.9.4 第 7 點、§10.4、Q-50）。
44. 〔owner 裁決 2026-10-10 撤回：外部 filter 不再拒絕派工，見第 50 條〕**thala 身分下不執行候選控制的程式（m2-adv-10 隔離 git 的延伸；L960「production state 由 Core UID 擁有」）**：Core 擁有 config 不保證其指向的 filter 腳本不可寫（astra r3-3）。定稿：形成 tree 與量測只用不呼叫 filter 的 plumbing；設定外部 filter 驅動的 repo 在 M3 不派需要 worktree 的 job（§6.9.4 第 6 點、Q-53）。
45. 〔owner 裁決 2026-10-10 撤回（威脅模型 A），見第 47 條〕**共用 persona UID 下的產物鎖定需要 UID 獨佔窗口（L960 多 UID 只到 persona 粒度）**：chown 不撤銷他 job 預先開啟的可寫 fd（astra r3-4）。定稿：UID 分離模式下 CargoTest gate 與同 UID 的其他 job 不並行，runner 在鎖定前與 run 前做同 UID 程序掃描；逐 job UID 屬 M4 candidate-test UID（§7.4.2、Q-51）。
46. **容量 Waiting 不撤銷有效預留（編排者裁決 12「pending Ready 計入 slot」）**：推導把其他 claim 的 pending Ready／launched 計入容量，會對已有 Ready 的 claim 給 `Waiting(AgentCapacity)`，r2 的對帳隨即 supersede 原列（astra r3-1）。定稿：既有 Ready 的綁定有效性以 `capacity_neutral_facts` 另行推導判定，容量只由派工與 launch 交界把關（§7.2.2、§7.2.3、Q-46）。

以下 47～51 為 owner 裁決（2026-10-10，§1.0）後新增：

47. **威脅模型 A（防誤用）**（owner 裁決 1；計畫 L960、L1036、m2 §13.3 L1651、§17D.2 L1907 未定義對抗強度）：M3 只防 agent 誤用與常見捷徑（cortex 歷史事故類），刻意規避交 M4 容器多 UID 驗證（§1.0）。第 39、44、45 條撤回，第 41、43 條改寫；第 33 條的同 UID 降級敘述維持，UID 分離模式的 E7 保證改為「共用 refs 與 worktree 登記由權限保護＋收取時一致」（§10.4、Q-34、Q-50）。
48. **builder 回到在自己的 worktree 內提交**（owner 裁決 1；L1036「agent 輸出的 commit」、編排者裁決 9「以 detached HEAD 提交」）：第 40 條的「Core 代為形成 commit」偏離撤回，L1036 與編排者裁決 9 的字面恢復成立。builder 在 detached HEAD 上提交；收取時驗 HEAD 仍為 detached、為 `launch_commit` 本身或其後代、無未登記 worktree，Core 再以 `update_ref_cas` 為 HEAD commit 建分支 ref 並經 `CandidateChecks` 接受（§7.4.4、§10.4）。
49. **WorktreeExec 的載入位置證明回到 m2 §13.3 L1651 的字面例**（owner 裁決 1；Q-52）：一般執行（不加 `-I -S`、不限制搜尋路徑），由同一 process 內的受信任 bootstrap 在入口結束時記錄 gate 定義宣告的 package 的 `__file__` realpath，全部在 worktree 內才算驗證；module 刻意改寫 `__file__` 屬刻意規避，不在 M3 範圍（§7.4.2）。
50. **外部 filter 不再拒絕派工**（owner 裁決 1；Q-53）：checkout 照一般 git 行為套用 repo 設定的 filter，結果照常記錄 isolation level；thala 端的量測仍只用不呼叫 filter 的 plumbing（§6.9.4）。
51. **job 憑證、同 UID opt-in 與 canonical skills**（owner 裁決 2～4）：`credential_files` 預設 codex、claude 兩項，agy 只 discover（§8.2）；同 UID 經明確 opt-in 才派工、結果只用於一般驗收標準（§6.9.2，與第 33 條、Q-36 暫定一致）；E8 改為登記既有安裝（§9.7），skills root 的 entry 層 symlink 可指向 root 外（§9.2）。**與計畫 L813「不是機械複製 plugin，而是建立可跨 harness 的 canonical skill contract/content」的張力**：以 symlink 導入 superpowers 等已安裝 plugin 的 skill 近於字面所稱的機械導入；依 owner 裁決採行並記錄於此，canonical contract 由 E8 登記清單（來源、版本、digest）與薄 skill 說明表達，authority 仍是 pinned digest 與內容定址快取（L805「harness-local copy/symlink/cache 永遠不是 authority」）。

以下 52～53 為 astra 對抗審查（威脅模型 A；§15「astra threat-A k」）後新增，皆為編排者暫定、待 owner 複核：

52. **M3 不提供人工解除「未機械確認退出」的旗標（L1032「只有 job/daemon/runtime 真正死亡才新 attempt」）**：第 38 條的 `--accept-overlap-risk`（人工承擔重疊執行風險）與 L1032 字面衝突，威脅模型 A 也不需要它，故撤回：`stage_dispatch_holds` 的 `ExitUnconfirmed` 只由機械證據解除；可識別且存活的 job 由 cancel／supersede 觸發的 kill 後以機械證據確認退出（§6.7.2、§6.10）；`Unreadable` 維持 `KeepForDoctor` 與派工禁止，owner 可取消該 claim（claim 結案，但同 stage 不再派工、worktree 不刪，直到機械確認）。`process_tree_exits.origin='manual_recovery'`、`ClaimFacts.manual_recovery_exits`、`RediscoverFacts.manual_absent_confirmed` 與表 6-2 #6 一併刪除（Q-41、§14.5 第 5 項）。
53. **E4 的真實 harness 出關門檻（§9.6.1 L852–858）**：計畫的四項出關條件寫的是「每個 job 都有 skill 清單 digest 與實際 skill 使用紀錄」，fake harness 只能證明 Thala 端的管線。暫定 fail-closed：每個 `dispatch_enabled` harness（M3：codex、claude）都須有真實環境下的 skill 交付與使用證據，缺任一項 → E4 未完成、不得宣稱 M3 出關（§9.6、§12.3、WP15、Q-54）。

---

## 1. 目標與 M3 範圍／出關條件／明確不做

### 1.0 威脅模型（owner 裁決 A：防誤用；2026-10-10）

M3 的安全目標是**防 agent 誤用與常見捷徑**（cortex 歷史事故類），不是防刻意規避；完整的對抗隔離在 M4 容器（多 UID，含 candidate-test UID）驗證（計畫 L960、L2148）。本規格中「不可偽造」「由權限保證」的敘述只在此範圍內成立。

| M3 防的誤用 | 機制（落點） |
|---|---|
| 測到已安裝版本而非候選版本（#1302） | 受信任 gate runner 解析並啟動候選產物（worktree-local target、cargo 產物清單、執行前後 digest；CargoTest 的建置與測試參數皆取自 `how_to_execute`，無法忠實執行者拒收）；WorktreeExec 記錄宣告 package 在入口 process 的實際載入位置（未載入或交給子程序 Python → 無法觀測，fail-closed）；launch 前 worktree 乾淨、受信任 checkout 基準、收取時比對 tracked 檔；job PATH 不含已安裝目錄（§7.4.2） |
| builder 換 branch／另開未登記 worktree | UID 分離模式：共用 refs、`packed-refs`、`worktrees/` 登記、config、hooks 對 builder 唯讀；兩種模式：收取時驗 HEAD 仍 detached 且為 launch commit 本身或其後代、無未登記 worktree（daemon 隔離未登記 worktree 前先把觀測寫入執行中 builder job 的 runtime 目錄，收取時併入，astra threat-A 6）；自動隔離只限 `worktree_root` 內，主 checkout 與管理範圍外的 worktree 只回報（§6.9.4、§10.3、§10.4） |
| payload 自報結果或 model | terminal 由 wrapper 寫（UID 分離模式 runtime 目錄 job 不可寫）；binding、evidence 的 subject／provenance 由 Core 機械組成；實際 model 只取 harness 原生協定輸出（C5；§6.4、§7.4.4、§7.5） |
| PID 重用 | PID＋start time＋nonce＋tree 成員數（§6.7） |
| 半檔 | tmp＋fsync＋rename、`format_version`、解析與身分比對先於採信（§6.2、§7.4.1） |
| skill 被改後未察覺 | 內容定址快取、launch 前 materialization 重算、執行後全量重算 digest；薄 skill 實際使用的 prompt／command 內容收在 entry 內、同受 pin（§9.4、§9.7） |
| 未確認退出就重派 | `stage_dispatch_holds` 的 `ExitUnconfirmed`（含 spawn 前即登記的 `launch_pending`，astra threat-A 1）、`dispatch_job` 交易內同 stage 佔用重驗、runtime instance 閘門、launch 準備恢復表；無人工解除旗標（§6.3、§6.7.2、§6.8、§7.2.2） |
| 超額或重複派工 | slot 計入 pending Ready、pending Ready 對帳（§7.2） |

**M3 不防（刻意規避）**：改檔後復原（執行中改被測來源或產物、執行後還原）；在私有替代 gitdir 內模擬切換 branch 再還原；竄改或替換 skill 掛載目錄的祖先路徑；同 UID 的其他 job 預先持有產物的可寫 fd；module 改寫自身 `__file__` 或 `sys.path` 偽裝載入位置；改寫 repo 設定的 filter 腳本讓 thala 端執行；任何專為騙過偵測而設計的程式。這些情形下 M3 的偵測可能不觸發；結果照常帶 isolation level，`ship_required` gate 的 evidence 不採同 UID 結果（§6.9.2），M3 不 ship。

**留給 M4**：容器多 UID 的寫入隔離與逐 job 身分、獨立 object store、在無 Core state 權限的隔離程序執行外部 filter，以及對上列刻意規避的完整防護與其 fixture（§14.2）。

**依本裁決刪除的機制**（只為防刻意規避而設）：CargoTest gate 的 UID 獨佔窗口、同 UID 程序掃描與 build 後鎖定 target（原 Q-51）；WorktreeExec 的 `-I -S -B` 受限搜尋路徑（原 Q-52，改為一般執行＋載入位置記錄）；Core 代為形成 commit（`form_worktree_commit`）、builder HEAD 唯讀與私有 index（原 Q-34）；外部 filter 的 repo 不派工與對應 doctor 項（原 Q-53，改為照常記錄 isolation level）；gate／reviewer worktree 唯讀（改為收取時比對 tracked 檔）；私有 gitdir 偵測與 thala 端以 `--git-dir` 明確路由（原 Q-50，保證範圍縮為收取時一致）；skill 掛載目錄的祖先鏈保護。**保留的防線**：#1302 的受信任 runner 解析與執行 artifact（worktree-local target、產物清單與 digest）；C5 只採原生協定身分；未機械確認退出的派工禁止；launch 準備恢復表；容量 slot 計入 pending Ready；skill 執行前後 digest 比對；runtime instance 閘門；HMAC 維持刪除。

### 1.1 目標
讓 M1／M2 的純規則第一次接上真實 process：daemon 以指定 UID 在 bash／PowerShell 啟動 job、寫 durable runtime envelope、在 Core 或 daemon 被殺後重接同一 attempt；Core loop 收取 terminal 結果形成 evidence；三個訂閱 agent 以零付費 discover；skill 清單掃描並 pin；worktree 真正建立／登記／清理；CLI 與 monitor 只投影 Core 寫下的同一份推導（`derived_views`）。**本規格以故障情境為一等公民**：每條出關條件都以「被殺、被重用、被寫一半、被改掉、被偽造」的 fixture 證明，而不只以 happy path 證明；crash injection 鏈（§10.5）以真 git、真 worktree 跑到 `thala cancel` 結案並驗 Cleanup Zero，證明各機制串得起來（development 到 Done 劇本屬 M4，§10.8）。

### 1.2 M3 範圍（§18 M3 原文 L2100–2116 逐條；不得刪）

| # | 計畫原文（行號） | 本規格落點 | 主要故障 fixture |
|---|---|---|---|
| S1 | Codex、Claude、agy 三個訂閱 agent 介面；discover 回安裝狀態、版本、可用 model、登入狀態、額度可否讀取、skill 支援（L2100） | §4.2、§8 | F-A1～F-A13、F-Z1～F-Z3、F-R5 |
| S2 | daemon/job contract；Linux bash、Windows PowerShell；Windows Job Object process-tree contract（L2102）；daemon 極小（L937） | §2.3、§6 | F-SH、F-C8-A1、F-C8-B1～B3、F-P1～P7、F-PT1～PT5、F-L12～L16 |
| S3 | durable runtime envelope、PID＋start-time＋nonce＋runtime instance、多 UID（L2104） | §4.3、§6.2、§6.8、§6.9 | F-H0～F-H5、F-U1～F-U4、F-U13、F-T |
| S4 | failure taxonomy、C5 selection parity、minimal C6 fault isolation、C8-A/B（L2106） | §4.4、§7.5、§7.6、§11.5、§6.7 | F-T2～T6、F-C5-1～8、F-C6-1～7、F-C8-* |
| S5 | #1306、#1307、#1338 regression：可恢復錯誤不掉 needs-human；長 job 不堵 control plane；Core restart 不殺 job（L2108） | §7.7 | F-R1～F-R4 |
| S6 | monitor 最小查詢與訂閱：Linux Unix socket、Windows Named Pipe、durable cursor/replay（L2110） | §11 | F-E1～F-E9 |
| S7 | submit/status/decide/cancel（L2112） | §10.7 | F-CLI1～F-CLI6 |
| S8 | daemon 建立/登記/清理 worktree（L2114） | §10.1～§10.6 | K1～K11、F-W1～F-W7、F-W10、F-W11 |
| S9 | 自動 skill 清單：掃描 skills 目錄、格式驗證、逐 skill digest、整份清單 digest；job 記實際 skill 使用（L2116） | §9 | F-S1～F-S16、F-S18、F-S19 |

### 1.3 出關條件（§18 M3 原文 L2120–2132 逐條＋§9.2 M3 exit gate；每條對應具名測試，全表見 §12.3）

| # | 計畫原文（行號） | 代表測試（每條至少一個；完整清單 §12.3） | 平台 |
|---|---|---|---|
| E1 | Core/daemon restart 可重接同 attempt；stdout/stderr/terminal 不依賴 parent pipe（L2120） | `c8_a_core_kill_reattaches_same_attempt_same_generation`、`c8_b_daemon_sigkill_rediscovers_by_durable_identity`、`s11_5_logs_survive_launcher_death` | Linux＋Windows |
| E2 | model mismatch hard fail；provider 故障不拖垮無依賴 claim（L2122） | `c5_observed_model_mismatch_is_contract_violation`、`c5_unobservable_identity_is_not_silent_success`、`c6_executor_config_corruption_blocks_only_dependent_claim` | Linux＋Windows |
| E3 | thala status 的 agent/model 與實際可用性一致；discovery 全程 0 付費呼叫（L2124；＝§11.12 L1018） | `s11_12_status_agents_equal_availability_table`、`s11_12_zero_paid_calls_argv_subset_of_command_table` | Linux＋Windows |
| E4 | thala status skill 清單正確；新增 skill 後下一個 job 不重啟即可見；每 job 有實際 skill 使用紀錄（L2126；＝§9.6.1 L852–858） | `s9_6_1_status_skill_list_equals_directory`、`s9_6_1_new_skill_visible_to_next_job_without_restart_core_half`、`s9_6_1_broken_required_skill_is_reported_in_core_projection`、`s9_6_1_every_job_records_list_digest_and_used_skills`（fake harness，只證明管線）＋**真實 harness 證據**：每個 `dispatch_enabled` harness 在 owner 實際環境的 skill 交付與使用紀錄（WP15 出關報告；缺任一項 → E4 未完成，§9.6、Q-54，編排者暫定） | Linux＋Windows |
| E5 | Windows Job Object／Linux process group 行為 fixture 全通（L2128） | `linux_s11_2_process_group_kill_reaches_grandchildren`、`linux_s11_2_setpgid_child_keeps_tree_alive_and_is_killed`、`s11_2_windows_job_object_survives_daemon_exit_and_reopens_by_name`（只有 Job Object 方案算數，§6.6.3） | 各自平台 |
| E6 | Unix socket／Named Pipe query＋cursor 補漏全通（L2130） | `s15_3_unix_socket_query_round_trip`、`s15_3_named_pipe_query_round_trip`、`s15_2_events_after_cursor_replay_then_live_no_gap` | 各自平台＋共同 |
| E7 | builder 不能自行換 branch 或另開未登記 worktree（L2132） | `e7_uid_builder_cannot_write_refs_or_worktree_metadata`（UID 分離：共用 refs 與 worktree 登記由權限保護）、`e7_builder_branch_switch_is_branch_mutation`、`e7_builder_unregistered_worktree_is_branch_mutation_and_isolated`、`e7_unregistered_worktree_isolated_before_harvest_still_branch_mutation`、`e7_readonly_job_detached_head_is_not_violation`（兩種模式：收取時一致——HEAD 仍 detached 且為 launch commit 本身或其後代、無未登記 worktree；owner 裁決 A，§1.0、§10.4） | Linux（sudo）＋兩平台 |
| E8 | §9.2 L809–813「M3 Exit Gate：補齊 canonical skills」（七項；§0.5-2） | 登記既有安裝（owner 裁決 2026-10-10，§9.7）：七項皆存在於 canonical store、掃描全部 Valid、digest 可固定——`s9_2_canonical_skill_pinned_copy_matches_manifest`（owner 擁有授權之內容的固定副本，含可執行腳本；清單按平台保存 digest、CI 各比對本平台值）、`s9_7_thin_skill_vendored_content_pinned_across_source_update`（薄 skill 實際使用的 prompt／command 收在 entry 內並受 pin）＋實機登記驗收紀錄；不以骨架代替；Thala usage 於 WP13 穩定後撰寫，交付前 E8 保持未完成 | 共同 |

M3 出關＝E1～E7＋E8（astra r1-Y1，編排者暫定）。§11.12 L1016「移除 credential、登入失效後 snapshot 反映」（§18 列 M4 出關 L2170）不升為 M3 必過門檻，`s11_12_credential_removed_reflected_on_rediscover` 保留為 S1 範圍測試（Q-45）；端到端 development 到 Done 劇本（原 E0）延至 M4（Q-37）。

### 1.4 明確不做（§18 M3 L2135＋M4 邊界＋本規格 YAGNI）
- **L2135 原文**：不做 pi production fallback；不做 container production deployment；不做遠端主機。
- **M4 項目不提前**（除 §14.1 列明提前理由者）：單一 image（L2140）；daemon 定期刷新 agent snapshot（L2142；M3 只做啟動時盤點＋觀測到期後的免費重新盤點＋每次 launch 前非阻塞重讀額度＋`thala refresh` 明確刷新，§8.1；skill 只在 Core 啟動時、形成新 ReadyJob 前與 `thala refresh --skills` 掃描，不做定期，§9.1、Q-02）；pi／weekly quota snapshot（L2144）；真實 usage 結算（L2146；M3 只寫 reserve／bind／settle 且金額＝估計值，§7.8，Q-13 提前理由）；attempt HOME／config／credential 完整最小化（L2148；M3 只做 per-job HOME＋清單列出的憑證檔複製，Q-27 提前理由）；Core hot release、C8-C／D（L2150）；live merge queue CAS、V8 actual tree reconcile（L2152；含本機 Merge 與 development 到 Done 劇本，astra r1-Y1，Q-16）；GitHub conditional refresh（L2154）；C9 installer（L2156）；doctor 磁碟用量（L2158）；service 註冊。
- **service 註冊**（systemd／Windows service）：不做（§22 L2758、L2771；M4／M7）。M3 daemon 為前景程式（§6.1.2 定義就緒與優雅關閉，供 M4 thala-init 接手）。
- **Tokio／async**：不引入（§22 L2757；Q-21）。
- **thala-init／tini**：不做（§17C.1 L1743–1756 屬 M4 容器拓樸）；M3 的 daemon 重啟者在測試中由 harness 扮演（Q-04）。
- **`thala estimate <draft>`**（L898）：不做（A→B production 化在 M7，L2272）。
- **候選 ref 到期掃描排程、JEV 資料集引用查詢**（L2856）：不做（§14.2）。
- **filesystem watch**：不做（§22.6 L2840 YAGNI；以形成新 ReadyJob 前掃描＋digest 比對達成 E4）。
- **Merge、Archive、CreatePullRequest、CloseIssue 的 live 實作**：不做（Q-16、Q-37；Merge 屬 M4 L2152）。
- **HMAC／terminal MAC、derived view 的 facts digest 與 actions 欄、CLI 等待回答處理、Windows 備援預載 API、已有行為測試的純字串 grep gate**：不做（astra r1-Y2～Y6 YAGNI 刪減，§15）。
- **威脅模型 A 不防的刻意規避**（§1.0；owner 裁決 2026-10-10）：UID 獨佔窗口與同 UID 程序掃描、build 後鎖定 target、Python 受限搜尋路徑、Core 代為形成 commit 與 builder HEAD 唯讀、外部 filter 不派工、gate／reviewer worktree 唯讀、私有 gitdir 偵測、skill 掛載目錄祖先路徑保護：不做（完整對抗隔離在 M4 容器多 UID 驗證）。
- **人工解除「未機械確認退出」的派工禁止**（原 `--accept-overlap-risk`）：不做（L1032；astra threat-A，編排者暫定，Q-41、§0.5-52）。
- **monitor 完整八項中的 ListAttention、InspectCandidate、InspectEvidence 的獨立查詢名**：不做（§15.1 六項為最小；inspect 以 `InspectTarget` 涵蓋 job／candidate／evidence，Q-08）。
- **不得新增** `FailureClass` 變體、`SnapshotKind` 變體、`LaunchRefusal` 變體或任何「需要人工」類的 `BlockedReason` 變體（DDL CHECK、m2 §1.4 L152、命名黑名單）。
- **不改 M1 推導**（`next_step.rs`）：pending Ready 與派工禁止條件的處置在 Core 端以新純函式完成（§7.2.2、Q-38、Q-41）。例外一：m3-todo-03 必須把 `next_step.rs` 私有 `input_manifest` 與 `job.rs` `input_manifest_covers_stage` 的 skill digest 呼叫點改為 `stage_required_skill_digests_with_adopted`（`adopted == None` 時逐值等同 M2；§4.7、§13.2 第 2 列，需編排者授權）。例外二（astra r1-19，編排者暫定）：本機 gate stage 不經選模與訂閱可用性判定，以 additive 方式改 M1 選模（§7.5、§13.2 第 13 列、Q-29）。例外三（編排者裁決 2026-10-10）：推導判定 stage s 的 claim 預算時，不重複扣 s 自己 current Ready 列的預留（計畫 L2192「budget／額度不可重複扣」；§13.2 第 14 列、§14.6 m3-wp1-budget-self）。
- **M1 推導的 builder 產出者規則（例外四；§14.6 m3-wp10-r6-rulings (a)(b)，§13.2 第 15 列）**：workflow kind 為 SatisfyUntilDone 或 CrossValidation、`current_source` 為 None、且有 Missing 驗收標準時，plan 的 builder stage 為產出者；builder job 完成卻沒有留下 candidate（`CandidateNotRetained`）計為該 stage 的一次失敗並計入 retry。
- **重建任何既有表**：不做（0004 全部 additive，§5.0）。

---

## 2. Cargo workspace 與 crate／module 變動

### 2.1 Workspace
- 根 `Cargo.toml` members 由四個增為五個：新增 `crates/thala-daemon`（Q-20）。
- 新 workspace dependency：`libc = "0.2"`（`Cargo.lock` 已以 transitive 鎖 0.2.x）、`windows-sys = "0.61"`（已以 transitive 鎖 0.61.x），兩者**只**出現在 `thala-daemon` 的 `[target.'cfg(unix)'.dependencies]`／`[target.'cfg(windows)'.dependencies]`；`getrandom = "0.3"`（`Cargo.lock` 已鎖 0.3.4；nonce 128 bit 的 CSPRNG 來源，兩平台各自走 OS 介面，不需額外 windows-sys feature），只出現在 `thala-daemon` 的 `[dependencies]`。新增 `clap = { version = "4.5", features = ["derive"] }`（只在 `thala-daemon`；依賴理由：三個 bin 的子命令／旗標／help 以 derive 宣告，help 文字與參數定義同源，滿足 policy R-16 CLI help 同步，且比手寫 parser 更少維護面；astra r1-Y6）。不新增 tokio、nix、chrono、dirs、hmac、rand（HMAC 已刪除，astra r1-Y2）。
- `thala-daemon` 完整依賴（WP0 一次寫定，之後各包不得改 `Cargo.toml`）：`[dependencies]` thala-domain、thala-store、thala-git、serde、serde_json、thiserror、sha2、unicode-normalization、rusqlite（store API 的 `Connection` 型別）、getrandom、clap（新增，見上），其餘版本一律取 workspace 既有；`[target.'cfg(unix)'.dependencies]` libc；`[target.'cfg(windows)'.dependencies]` windows-sys；`[dev-dependencies]` thala-testkit、tempfile、proptest。
- `windows-sys` features（WP0 一次寫定；名稱列於 §4.11 text block）：Foundation、System_JobObjects、System_Threading、System_Pipes、Storage_FileSystem、Security、Security_Authorization（Named Pipe 安全描述以目前使用者 SID 的 SDDL 建立，§11.3）、System_IO、System_Console（Ctrl 事件，§6.1.2）、System_Registry（開機計數 `BootId`，§6.8）。不預載未採用備援所需的 feature（astra r1-Y5；第二備援需 owner 裁決，§6.6.3，屆時另行授權修改 `Cargo.toml`）。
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
  src/envelope_io.rs    write_atomic、三份 wire 檔讀寫
  src/wrapper.rs        `thala-daemon job-wrapper` 子命令：寫 runtime.json → 降權啟動 shell（或 gate runner）→ 等 tree 空 → 量測 → 寫 terminal.json
  src/gate_runner.rs    受信任 gate runner：cargo build 結果判定、產物清單解析、產物路徑與 digest 驗證、Python 載入位置記錄 bootstrap（內嵌）、直接啟動產物（§7.4.2）
  src/agents/mod.rs     AgentPort trait、CollectedFacts、HarnessCommandTable 載入（WP6 骨架）
  src/discovery.rs      有限併發的免費 discovery 工作（啟動盤點、觀測到期重新盤點、launch 前額度重讀；不阻塞 daemon 迴圈，§8.1）
  src/agents/{codex,claude,agy}.rs   三個 adapter（WP8）
  src/launch.rs         LaunchRecheck 組裝、launch.json、spawn、等待 runtime.json
  src/rediscover.rs     daemon 啟動與每輪的 runtime 目錄掃描＋inspect → RediscoverOutcome 執行
  src/cancel.rs         job_cancel_requests 消費、cancel.json、kill process tree
  src/core_loop.rs      Core tick：gate bootstrap → load facts → derive → pending Ready 對帳與派工禁止條件 →（有新 ReadyJob 時）skill 掃描 → admit／dispatch → harvest → 投影
  src/harvest.rs        terminal.json → JobResult → evidence／candidate → store::harvest_job_result（由 Core 呼叫）
  src/skills.rs         掃描（由 Core 與 `thala refresh --skills` 呼叫）、驗證、digest、內容定址快取、materialization 到 skill 掛載目錄（由 daemon 呼叫）、執行後重算
  src/worktree.rs       intent → add → created；刪除；隔離；prune；E7 偵測
  src/monitor/{mod,server,unix,windows,client}.rs   versioned query／events；transport
  src/cli.rs            submit／status／decide／cancel／doctor／refresh（thala bin 的實作；clap derive）
  src/crash_point.rs    #[cfg(feature = "test-support")] failpoint；`arm(Option<CrashPoint>)` 由 bin main 注入（OnceLock，lib 不讀環境）；否則為空 inline fn
  src/bin/thala-daemon.rs  src/bin/thala-core.rs  src/bin/thala.rs
  src/bin/thala-fake-harness.rs  （required-features = ["test-support"]）
  harness/{codex,claude,agy}.json   命令表與 FailureMarker 對照表（資料，非程式；§8.2）
  tests/
```

- features：`test-support`（啟用 `crash_point` failpoint 與 `thala-fake-harness` bin）。預設 off；production build 不含任何 failpoint：`CrashPoint` 的 serde derive 改為 `#[cfg_attr(feature = "test-support", derive(Serialize, Deserialize))]`，production 的 `crash_point()` 只收 enum、不做字串對應；檢查改為 **CI 步驟** `ci_crash_point_compiled_out_without_feature`（`cargo build -p thala-daemon --release --target-dir target/no-test-support` 後 grep 二進位不含切點名稱字串），不在 `cargo test` 內以同一 target 目錄重建（避免覆寫平行測試正在用的 `CARGO_BIN_EXE_*`）。
- 整合測試若依賴 `thala-fake-harness`（`CARGO_BIN_EXE_thala-fake-harness`），一律在檔首寫 `#![cfg(feature = "test-support")]`（feature 關閉時整檔編譯為空、不引用該 env），使預設 feature 的 `cargo test --workspace`、`cargo clippy --workspace --all-targets`、`cargo check --all-targets --target x86_64-pc-windows-gnu` 不編譯它們；不需在 `Cargo.toml` 預先宣告 `[[test]]`，測試檔由交付它的工作包新增（astra r1-15：WP0 不預建空測試檔）。
- **Core↔daemon 通道只有 SQLite 與 runtime 目錄**（故障優先倒推：少一條 IPC 少一組故障模式；C8-A／C8-B 的重接只需重讀這兩者）。daemon 不持有任何 workflow／授權／選模／evidence 狀態（L937）；它在 launch 前呼叫的 `launch_recheck_for` 是對 SQLite facts 求值的純函式（§6.3），不保存結果。唯一的 socket／pipe 是唯讀 monitor（§11.3）。
- daemon 的工作迴圈（單 thread，週期預設 1 s，可注入）：`reap_children`（對自己 spawn 的 wrapper 與 Core 的 `Child` 做 `try_wait()` 回收，只為回收 zombie、不使用 exit code）→ `rediscover` → `consume_cancel_requests` → `launch_ready_jobs`（排除本輪 rediscover 判為 `KeepForDoctor`／尚未完成搬移的 `AbandonUnlaunched` 的 job；額度重讀未完成者本輪略過，§6.3）→ `supervise_core` → `worktree_reconcile` → `schedule_discovery`（只把到期或 launch 前所需的免費命令排入 discovery 工作佇列，不等待結果）。monitor server 與 discovery 工作（`discovery_concurrency` 個 thread，預設 3）各在獨立 thread（§8.1、§11.3）；迴圈任何一步都不等待 discovery 命令的 timeout（astra r1-17）。取消消費、rediscover 與 worktree 清理遍歷「所有 launched 且 `terminal_collected=0` 的 job」，不以 claim 是否結案過濾（§6.10）。
- daemon 單例：啟動第 0 步以 `create_new` 取得 `<state_dir>/daemon.lock`（內含 pid＋start time＋nonce）；已存在 → 以 inspect 規則判斷持有者，存活 → 拒絕啟動（非零退出碼）、已死 → 取代（與 `core.lock` 同規則，§6.7.1）。
- Core 是 daemon 的子 process（L937「啟動 Core、Core lifecycle」），亦可由測試獨立啟動；Core 無記憶體狀態，被殺後重啟只需重讀 SQLite（F-C8-A1）。

#### thala-domain（additive；新模組 `agent.rs`）
- 新模組 `crates/thala-domain/src/agent.rs`：discover 六欄與觀測合併／到期、harness 命令種類、失敗標記與分類、build 位置事實與 gate runner 證據、terminal→result 轉換、pending Ready 對帳與派工禁止條件的純型別與純函式（§4.2～§4.4）。**不含 trait**（`ports_exposes_exactly_the_three_domain_traits` 不改；Q-19）。
- additive：`job.rs`（三份 wire 型別、`LaunchKind`、`ProcessTreeRef`、`ProcessFacts`、`InspectOutcome`、`RediscoverFacts`、`RediscoverOutcome`、`RuntimeInstanceRecord`、`CancelIntent`、`CancelReason`、`JobIsolation`、`TrackedFileBaseline`）、`snapshot.rs`（`AgentCapability.discovered`）、`resource.rs`（reset 時間兩欄、觀測時間與有效期兩欄）、`authorization.rs`（`AgentModel::local_gate()`，§13.2 第 13 列；`Authorization.same_uid_opt_in`，§4.5、§6.9.2）、`skill.rs`（`SkillDirectoryFacts`、`SkillFileFacts`、`validate_skill_directory`、`skill_content_digest`）、`facts.rs`（`exited_process_trees`、`launch_pending_jobs`、`adopted_skill_list`；astra threat-A 刪除 `manual_recovery_exits`）、`worktree.rs`（新函式 `worktree_condition_with_exit`）、`projection.rs`（monitor 與 derived view 型別）、`decision.rs`（`DecisionOrigin`、`AnswerRecord`）。
- purity lint 不變（零 I/O、零 cfg）；所有 I/O 與 cfg 在 `thala-daemon`。

#### thala-store
- `migrations/0004_m3.sql`（§5）；`migrate.rs` `MIGRATIONS` 追加一列；`schema.rs`／`immutability.rs` 常數追加。astra threat-A 的 0004 修正（`process_tree_exits` 的 reason／origin／instance 規則、`jobs.launch_pending_seq`）在 M3 出貨前直接改 0004，由 WP4 承擔（§14.6 `m3-threat-a2-0004`）。
- `write.rs` 新 pub 入口（寫入者分工見 §5.4）：`record_runtime_instance`、`dispatch_job`、`supersede_ready_job`、`launch_job`、`begin_launch`、`clear_launch_pending`（spawn 前登記與解除 launch 中，§6.3）、`harvest_job_result`、`record_process_tree_exit`、`request_job_cancel`、`persist_derived_view`、`insert_snapshot_if_changed`、`isolate_snapshot`、`record_launch_refusals`、`submit_claim`、`request_answer`、`apply_answer_request`、`cancel_claim`、`record_worktree_cleanup_failed`（寫獨立的清理觀測表，不寫 `CleanupFailed` 事件，§10.2）；`insert_notification_tx`（pub(crate)）。`facts.rs`：`load_claim_facts_with_runtime`、`load_slot_usage`、`load_runtime_instance`、`load_open_claims`、`load_launchable_jobs`、`load_uncollected_launched_jobs`、`load_process_tree_exits`、`load_pending_answer_requests`、`load_launch_refusals`、`load_derived_view(s)`、`events_after`、`load_runtime_status`、`load_doctor_facts`、`open_read_only`。
- `Cargo.toml` 新增 `[features] fixtures = []`；五個 fixture 專用函式改 `#[cfg(feature = "fixtures")]`；testkit 以 `thala-store = { features = ["fixtures"] }` 依賴（§5.6）。
- 刪除 `insert_claim_facts` 空殼（m2 §2.3 L200「下個 release 刪」；M3 即該 release）。

#### thala-git（additive adapter 方法；domain port 不變，Q-24）
- `worktree_add(path, checkout, branch)`、`worktree_remove(path)`、`worktree_prune()`、`worktree_list() -> Vec<GitWorktreeRecord>`（`worktree list --porcelain -z`）、`for_each_ref(prefix)`、`local_branches(prefix)`、`head_branch(worktree)`、`head_tree(worktree)`、`worktree_untracked_or_ignored(worktree)`（`ls-files --others -z`，含 ignored）、`tracked_file_baseline(worktree) -> Vec<TrackedFileBaseline>`（以 `ls-files -s -z` 列 tracked 路徑，逐檔讀**工作樹 bytes** 算 digest 並記 mode；不呼叫 filter、external diff／textconv；執行前後各取一次比對，CRLF checkout 不誤判，§7.4.2）、`head_commit(worktree)`、`commit_is_ancestor(ancestor, descendant) -> bool`（`merge-base --is-ancestor`；收取時判定 builder 的 HEAD 是否為 launch commit 本身或其後代，§10.4）、`read_blob_at(commit, path)`、`list_tree_at(commit, dir)`、`update_ref_cas(ref, new, expected_old)`（Core 收取 builder 結果時為其 HEAD commit 建立／更新分支 ref，§7.4.4）。owner 裁決 2026-10-10（威脅模型 A）刪除 astra r2-3／r3-3 的 `form_worktree_commit`：builder 在自己的 worktree 內提交（§0.5-48）。全部沿用 `GitCli` 的隔離環境（m2-adv-10 共用 command 建構），且共用 command 建構一律追加 §6.9.4 的防護參數（`core.hooksPath` 空目錄、`core.fsmonitor=false`、跨 UID 時 `safe.directory`）。
- `Resync` 帶 `GitOperation.child_candidate` 時在同一次 `execute` 內以 `update-ref` 建立 `refs/thala/candidates/<claim>/<child>`（m2-adv-08）；`child_candidate == None` 維持 M2 行為（不建 ref；M2 既有測試不改），M3 Core（WP10）發出的 Resync 一律帶 `child_candidate`（WP10 以測試斷言）；m3-todo-07 的「receipt 帶 ref」以 intent 的子代 id 推導 ref 名稱滿足，`ResyncReceipt` 不改（§14.6 m3-wp5-r1-rulings）；`Merge`／`CreatePullRequest`／`CloseIssue`／`Archive` 仍回 `m2-not-implemented`（Merge 屬 M4，astra r1-Y1）。
- `GitCli` 長駐重用：daemon／Core 各開一次 `GitCli::open` 後重用（`open` 每次 spawn 兩個子程序）。

#### thala-testkit（只受黑名單約束）
- 新情境 `ClaimFactsBuilder::development_m3()`（review evidence 預設 surfaces `{WorkDiff, Spec}`，wp6-dev-03）；`with_exited_process_tree`、`with_adopted_skill_list`、`with_pending_ready_job`、`with_launch_pending_job` builder（astra threat-A 刪除 `with_manual_recovery_exit`；`development_m3()` 的授權預設 `same_uid_opt_in = true`，M1／M2 情境不變；plan 變體 `development_m3_local` 隨 Q-37 延至 M4）。
- 不新增 process／檔案系統 helper（m1 §2.3 testkit 為純替身）；fake harness、temp HOME、runtime 目錄 harness 全在 `crates/thala-daemon/tests/common/`。

### 2.4 lint 擴充（WP0；修改 M1 既有檔需編排者授權，§13.2）
1. `crates/thala-domain/tests/naming_lint.rs`：`MARKDOWN_FILES`（L19）加 `docs/m3-spec.md`；`spec_type_names()`（L479–482）抽取 m1∪m2∪m3；L622–623 直接讀檔處同步；新增 `m3_spec_prose_types_are_declared`（比照 m2 版，`code` 取 m1∪m2∪m3 的 code block）；`no_pub_type_alias_for_new_types` 前綴加 `thala-daemon/src/`。
2. `crates/thala-domain/src/naming.rs`：`UNIFIED_NAMES` 新列（§3）；`EXACT_WHITELIST` 改為 m1∪m2∪m3 code block 抽取結果（**字母排序**）；`JobSkillUsage` 的 SQLite 位置更正為 `job_results.used_skills_json`。
3. CI／`scripts/gates.sh`：thala-domain 禁字 regex（全依賴樹）由 `rusqlite|tokio|rand|chrono|thala-git` 擴為 `rusqlite|tokio|rand|chrono|thala-git|thala-store|thala-daemon`；`libc|windows-sys|getrandom` 只以 `cargo tree -p thala-domain -e normal --depth 1` 檢查**直接**依賴（aarch64 主機上 `sha2 → cpufeatures → libc` 屬合法 transitive，不得誤報），另由 purity lint 禁止 domain 原始碼出現 `libc::`／`windows_sys::`；新增 `cargo test -p thala-daemon --features test-support`（Linux、Windows 兩 job）；Linux 加 windows target clippy（§2.2）；Windows job 記錄 `pwsh` 版本（`$PSVersionTable`）並斷言 ≥ 7.4（Q-26）；兩 job 在測試後解析 libtest **pretty 輸出**中 `test <名稱含 windows_／linux_> ... ok` 的行數斷言 > 0（G17；`--format json` 在 stable 需 `-Z unstable-options`，不用）。CI 門檻依實際交付階段啟用（astra r1-15）：WP0 只放入當下即可綠的步驟（五 gate、禁字、windows-target clippy、pwsh 版本）；`cargo test -p thala-daemon --features test-support`、root 模式步驟（`uid` 執行檔）與 `linux_`／`windows_` 測試數斷言由 WP6 啟用，`uid_daemon` 執行檔由 WP7 追加，`ci_crash_point_compiled_out_without_feature` 由 WP6（`crash_point.rs` 交付時）啟用；不以空測試製造綠燈。
4. 新 lint `daemon_reads_env_only_in_bin_main`：`std::env::var`／`env::vars` 只准出現在 `src/bin/*.rs`（保證測試可注入、不讀真實 `$HOME`）。lib 需要的環境值一律由 bin main 讀取後注入：`THALA_TEST_CRASH_AT` → `crash_point::arm(Option<CrashPoint>)`（`thala-daemon job-wrapper` 子命令同樣由 `src/bin/thala-daemon.rs` 的 main 讀取）；`PATH`、`SystemRoot`、`TEMP` → `DaemonConfig.inherited_env`（§4.9）。lint 附反例測試（lib 內出現 `env::var` 必紅）。
5. 新 lint `daemon_calls_only_runtime_writer_entry_points`、`core_and_cli_do_not_call_runtime_writer_entry_points`（§5.4 寫入者分工）、`store_transactions_do_not_spawn_processes`（`crates/thala-store/src` 不得出現 `std::process`；daemon／Core 不得在持有 `Transaction` 的作用域內呼叫 `GitCli`／`Command`，以函式邊界 grep 近似）。
6. 刪除（astra r1-Y5）：已有行為測試覆蓋的純字串 grep gate——`discover_cannot_reach_launch_command_builder`（由 F-Z1 的 argv⊆表與付費計數 0 取代）、`s15_1_monitor_server_does_not_reference_derivation`（由 F-E8／F-E10 取代）、`s17_2_discovery_and_fallback_share_one_table` 的字串比對部分（由 `s11_12_status_agents_equal_availability_table` 取代）、`s7_2_core_loop_always_passes_git` 的 lint 部分（推導包裝只收 `&dyn GitHistoryPort` 的型別簽名即保證，行為測試保留）。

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
| build 位置 | `BuildLocationFacts`／`BuildInputKind`／`GateRunnerKind`／`ExecutedArtifact`／`TrackedFileBaseline` | job_results.actual_build_id；`baseline.json`、`gate-artifacts.json`（runtime 目錄） |
| skill 掃描 | `SkillDirectoryFacts`／`SkillFileFacts`／`SkillInvalidReason`／`MaterializationReceipt` | snapshots(kind='skill_list')；`<skill_cache_root>/<digest>/`；`<skill_mount_root>/<job_id>@<attempt>/` |
| 下一步投影 | `DerivedViewRecord`／`PendingReadyOutcome`／`DispatchHoldReason` | derived_views |
| monitor 查詢 | `MonitorRequest`／`MonitorQuery`／`MonitorReply`／`MonitorError`／`MonitorProtocolVersion`／`MonitorCursor`／`InspectTarget`／`InspectView`／`StatusView`／`ClaimStatusView`／`RuntimeStatusView`／`AgentStatusView`／`SkillStatusView`／`TickStatsView`／`DoctorView`／`DoctorEntry`／`DoctorKind`（既有 `NextStepView`／`WorkflowProgress` 保留） | notifications、derived_views |
| monitor 事件 | `NotificationRecord`／`NotificationKind` | notifications |
| 決定來源 | `DecisionOrigin` | decisions.origin |
| 主 agent 入口 | `SubmitRecord`／`AnswerRecord`／`AnswerRequest`／`AnswerError` | answer_requests |
| launch 重查拒絕 | `LaunchRefusal`（既有） | launch_refusals |
| 壞 snapshot 隔離 | — | isolated_snapshots |
| worktree 清理觀測 | — | worktree_cleanup_failures |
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
| `ProcessFacts`＋`InspectOutcome::ForeignProcess`（必為 tree 成員 0） | F-P1、F-P2、F-P7 | PID reuse 時 kill 到無關 process；PID 已重用但舊 tree 仍有子孫時誤判死亡而收取或清理 |
| `InspectOutcome::Unreadable` | F-P3、F-U2 | 跨 UID 讀不到 /proc 時誤判已退出 → 刪掉仍在用的 worktree |
| `ProcessFacts.tree_member_count`（Linux 以 session 計） | F-T3（tree 未空不收取）、F-PT5（setpgid 子孫） | leader 退出但子孫仍寫檔時就收取 → 偽造或半成品結果被接受；以 pgrp 計則 `setpgid` 即可逃出 |
| `RuntimeInstanceRecord.epoch`＋`source` | F-C8-B1、F-C8-C1、F-RI1、F-RI4 | daemon 重啟換 instance → 誤判 ConfirmedAbsent、重跑仍活著的 job；容器內 boot_id 不變 → 偵測不到 runtime 重啟 |
| `RediscoverFacts.sqlite_envelope`＋`RediscoverOutcome::NoAction` | F-P4（窮舉表） | runtime 目錄遺失的 launched job 無判定 → 永遠卡 launched；表非全函式 |
| `RediscoverFacts.runtime_dir_present` | F-L12 | launch 準備階段（runtime 目錄、job HOME、materialization）中途 crash 後永久卡 Ready |
| `TerminalRecord.build_location` 對所有 `expected_build` job 量測 | F-1302-8 | reviewer 結果永遠 HistoryOnly、review evidence 永遠不可用 |
| `BuildLocationFacts.executed_artifacts`＋`ExecutedArtifact`＋`GateRunnerKind` | F-1302-9、F-1302-11、F-1302-12 | gate 執行已安裝或 worktree 外的產物、或宣告本地目錄卻執行外部程式仍得 Pass（#1302） |
| `TrackedFileBaseline` | F-1302-5、F-1302-13 | 合法 CRLF checkout 被判為變更；或執行中改 tracked 檔未被發現 |
| `GateRunnerKind::WorktreeExec`（一般執行＋同 process 的受信任 bootstrap 記錄宣告 package 的載入位置；owner 裁決 A 刪除 r3 的受限搜尋路徑；astra threat-A：只採入口 process 實際載入、bootstrap 以 `-c` 交付、觀測經專用管道回 wrapper） | F-1302-16、F-1302-17、F-1302-20、F-1302-21 | 直譯器型 gate 的入口腳本在 worktree 內，卻載入 worktree 外已安裝的同名套件而得 Pass（#1302；astra r2-4）；入口未載入、交給子程序或另一虛擬環境測已安裝版本卻以 find_spec 的本地位置得 Pass；UID 分離模式下 job 讀不到 runtime 目錄的 bootstrap 而無法執行 |
| `GateRunnerKind::CargoTest`（建置參數與測試參數皆由 `how_to_execute` 導出；astra threat-A 3） | F-1302-22 | gate 要求 `-- --ignored` 等測試參數，runner 直接啟動產物時遺漏而只跑預設測試，回 0 得 Pass |
| `BuildLocationFacts.gate_build_succeeded` | F-1302-15 | workspace 部分產物已建出、另一目標編譯失敗，只執行已建出者而得 Pass（astra r2-5） |
| `LaunchRecord.launch_commit`＋`WorkspaceCheckFacts.head_commit`＋`head_descends_from_launch` | F-W1、F-W4 | builder 切到他 branch 或非後代 commit 後無法偵測；Core 無從判定 builder 的提交是否承接 launch commit（owner 裁決 A，§10.4） |
| `AnswerRequest`／answer_requests | F-CLI3 | CLI 無法重建 `NextStep` 呼叫 `store::admit`；讓投影表成為准入依據 |
| `JobIsolation`＋runtime 目錄權限 | F-T2 | job 自寫 exit 0 的 terminal.json → 假 Pass（UID 分離模式由權限擋；同 UID 模式標 isolation level） |
| `TerminalRecord.observed_agent_model: Option`（只取自 harness 原生協定輸出） | F-C5-2、F-C5-8 | harness 不回報實際 model 時回填選定值 → silent success；LLM 在語意 payload 自報 model 冒充 |
| `TerminalRecord.format_version`＋tmp rename | F-H1、F-H2 | 讀到半檔 panic 或誤收 |
| `FailureMarker`＋`classify_failure` | F-C6-1、F-R1、F-T4 | config 損壞被當 Unknown；rate limit 被當 blocked（#1306） |
| `CancelIntent`／`CancelReason`／job_cancel_requests | F-CLI4、wp9-gap-05 | 取消後 kill 掉的 job 被當 ProcessCrash → Retry 重派 |
| `exited_process_trees` | K6、K8 | 同 instance 下 `liveness` 恆 Unknown → worktree 永不可刪（孤兒） |
| `BuildLocationFacts` | F-1302-1～6 | 共用或預置的產物測到別的 build 卻得 Pass（#1302） |
| `SkillDirectoryFacts`＋內容定址快取＋`TerminalRecord.skills_after` | F-S3、F-S5、F-S9 | 掃描後或執行中被改的 skill 未被發現（TOCTOU） |
| `PendingReadyOutcome` | F-L6、F-L7 | dispatch 後未 launch 的 Ready 列不被視為進行中 → 每輪多一列、重複 Reserve |
| `DispatchHoldReason` | F-K-confirm4、F-K-hold、F-L16 | 舊 attempt 的 process 未機械確認退出就產生新 attempt → 同 stage 兩個 process |
| `ClaimFacts.launch_pending_jobs`＋`jobs.launch_pending_seq`＋`DispatchOutcome::StageOccupied` | F-L16、`dispatch_job_refuses_while_same_stage_process_unconfirmed` | wrapper 已 spawn、`launch_job` 尚未寫 Launched 時 daemon 停機（或 Core 讀到舊 facts），Core supersede 後重派同 stage → 同 stage 兩個 process（astra threat-A 1） |
| `Authorization.same_uid_opt_in` | F-U13 | daemon 的全域設定替所有 claim 開啟同 UID 執行，授權層級的 opt-in 形同虛設（astra threat-A 9） |
| `SlotUsage`（pending Ready 與 launched 分列）＋`capacity_neutral_facts` | F-CAP1、F-CAP2、F-CAP3、F-CAP4 | 單一加總使兩張 Ready 互相擋住都無法 launch，或派工不計 pending Ready 而超額（astra r2-7） |
| `SkillFileFacts.executable` | F-S16 | materialization 抹掉腳本執行位，合法 skill 無法執行 |
| `JobIsolation` | F-U3、F-U4 | 同 UID 模式靜默假裝已隔離，偽造的 evidence 被接受 |
| `DerivedViewRecord` | F-E8、F-E9 | monitor 自行推導（違 L1420），status 與 admission 不同源（#1170） |
| `NotificationRecord.event_id`＋同交易寫入 | F-E2、F-E4 | consumer replay 漏最後一筆或看到未提交事件 |
| `DecisionOrigin` | F-CLI3、F-K-confirm3（介入 telemetry） | M5 無法區分主 agent 介入、人工復原與 Core 決定 |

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
    /// adapter 能把 skill 掛載目錄（job HOME 之外，§9.4）的 materialized skills 以絕對路徑交給 harness
    /// （`{skills}` 佔位符或命令表指定的環境變數）。harness 只能從 HOME 慣例讀取 → 不得宣告此值（fail-closed）。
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
    /// 本筆觀測的 Core 牆鐘 unix 秒（status 鮮度；§8.7）。
    pub observed_unix: u64,
    /// 真實 job 回 AuthRequired 寫入 LoggedOut 時的有效期（observed + 3600；§17.2 L1553「憑證或安裝變更後重新盤點」，
    /// 無 LoginStatus 命令時到期後回到 Unknown）；其他情況 None。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub login_failure_valid_until_unix: Option<u64>,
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

/// 把 discover 結果轉成既有 §17.2 輸入（不另設判定表；以 s11_12_status_agents_equal_availability_table 證明同源）。
/// 計畫 §17.2（L1539、L1553、L1557；§0.5-22）：`credential_ok = cli_present && login != LoggedOut`；
/// Unknown 視同可用（status 標「登入未知」），真實 job 是最終裁判：回 AuthRequired → 寫 LoggedOut（§8.5）。
pub fn availability_inputs(
    record: &DiscoveryRecord,
    subscription: &str,
    model: &str,
    quota: Option<&QuotaReading>,
) -> SubscriptionAvailability;

/// 觀測合併（§8.4；astra r1-13）：fresh 的欄位為已知值（LoggedIn／LoggedOut）→ 取 fresh；fresh 為 Unknown → prev 中仍在
/// 有效期內（`login_failure_valid_until_unix > now`）的登入失敗觀測保留，不被抹除。額度觀測不在 `DiscoveryRecord` 內，
/// 由 `merge_quota_observation` 處理（astra r2-8）。
pub fn merge_discovery(prev: Option<&DiscoveryRecord>, fresh: DiscoveryRecord, now_unix: u64) -> DiscoveryRecord;

/// 額度觀測合併（astra r2-8）：與 `merge_discovery` 同規則，作用於 Quota snapshot（逐 (subscription, agent_model)）的
/// `SubscriptionAvailability`——fresh 含已知值（可解析的 weekly／5h／retry-after）→ 取 fresh；fresh 為 None（命令缺、逾時、
/// 不可解析）或只有 unknown 欄 → prev 若為尚在有效期內（`valid_until_unix > now`）的失敗觀測（RateLimited、weekly <10%／
/// 耗盡、5h 耗盡），**只保留 prev 的額度欄位**（`weekly_remaining_pct`、`five_hour_exhausted`、`rate_limited_retry_after_secs`、
/// reset 兩欄、`observed_unix`、`valid_until_unix`），否則取 fresh（或 None）。**`credential_ok` 與 `cli_present` 一律不取自 prev
/// 或 fresh 的額度列**，而由 `discovery`（同一交易內經 `merge_discovery` 合併後的最新 `DiscoveryRecord`）重建：
/// `cli_present = discovery.cli_present`、`credential_ok = discovery.cli_present && discovery.login != LoggedOut`（與
/// `availability_inputs` 同一規則；astra r3-6）。因此「有效 RateLimited＋新觀測 LoggedOut 或 CLI 消失＋額度不可讀」合併後
/// `decide_availability` 得 `UnavailableDoctor`（§17.2），而非 `WaitingOnly`。
/// discovery 工作、launch 前重讀與 `thala refresh --agents` 寫 Quota snapshot 前一律經此函式；真實 job 結果（§8.5）為已知值，
/// 直接覆蓋額度欄（登入／安裝兩欄同樣由當下 `DiscoveryRecord` 重建）。
pub fn merge_quota_observation(
    prev: Option<&SubscriptionAvailability>,
    fresh: Option<SubscriptionAvailability>,
    discovery: &DiscoveryRecord,
    now_unix: u64,
) -> Option<SubscriptionAvailability>;

/// 有效期到期判定（§17.2「何時再看」欄）：`valid_until_unix <= now` 的失敗觀測 → 視為未知
/// （weekly unknown → AvailableQuotaUnknown），並由呼叫端排入免費重新盤點；未到期 → 原值。登入失敗的到期不在本函式
/// （`SubscriptionAvailability` 無登入欄）：由 `merge_discovery`（`login_failure_valid_until_unix`）與 `launch_recheck_for` 處理，
/// WP4 載入 facts 時以 `merge_discovery` 正規化（§14.6 m3-wp1-r7-final）。
pub fn effective_availability(stored: &SubscriptionAvailability, now_unix: u64) -> SubscriptionAvailability;

/// 有效期：retry-after → observed + retry_after；有 reset 時間 → reset；皆無 → observed + 3600（§17.2 L1547「都沒有則 1 小時後再試」；L1551 retry-after）。
pub fn observation_valid_until(observed_unix: u64, quota: &QuotaReading) -> u64;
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

/// job 的執行方式（由 stage outputs 機械導出：outputs 全為 StageOutput::Evidence{gate} → Gate；其餘（含混合 outputs）→ Harness；§14.6 m3-wp1-scope）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LaunchKind {
    /// 呼叫 agent harness（Codex／Claude／agy）。
    Harness,
    /// gate stage：不呼叫任何 model。`runner` 為 Some → 由受信任 gate runner 解析並直接啟動候選產物（§7.4.2）；
    /// None → wrapper 在 shell 執行 `Gate.how_to_execute`（取自 gates 表，不取自 worktree），候選產物無法觀測 → actual_build=None。
    Gate { gate: GateIdentity, command: String, required_environment: String, runner: Option<GateRunnerKind> },
}

/// job 的信任等級（§6.9；B-U）。寫入 job_results.isolation 供稽核。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum JobIsolation {
    /// Linux root 模式：wrapper 父層為 daemon 身分、job 以 persona UID 執行、runtime 目錄 job 不可讀寫。
    UidSeparated,
    /// 非 root 或 Windows，且 `DaemonConfig.same_uid_execution_enabled`（daemon 能力）與該 claim 最新授權的
    /// `Authorization.same_uid_opt_in`（授權層級 opt-in）皆為 true：無 UID 隔離，結果照收但標記；不宣稱防偽；
    /// `ship_required` gate 的 evidence 不得來自此等級（Q-36；astra threat-A 9）。
    SameUidOptIn,
}

/// launch.json：daemon 在 spawn 前最後一步原子寫入（resolved launch spec，C5 L246）；它存在＝「可能已 spawn」的界線（§6.3）。
/// owner＝daemon UID、group＝Core、0640（job 不可讀）。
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
    /// materialize 進 skill 掛載目錄的 skill（名稱, digest；複製後重算相等才寫入），§9.4。
    pub materialized_skills: Vec<(String, Digest)>,
    /// materialized skills 的掛載目錄（`<skill_mount_root>/<job_id>@<attempt>/skills`；job HOME 之外，§9.4）。
    pub skill_mount: String,
    pub runtime_instance_id: String,
    /// 非祕密：出現在 wrapper argv（跨 UID 可讀的 /proc/<pid>/cmdline）與 Job Object 名稱，只作 PID reuse 防護。
    /// 結果真偽由 runtime 目錄權限（UID 分離模式）保證；同 UID 模式不宣稱防偽（§6.9，astra r1-Y2 刪除 HMAC）。
    pub nonce: String,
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
    /// worktree checkout 的 commit（builder 的 detached HEAD 起點：收取時 builder 的 HEAD 必須為它本身或其後代，§7.4.4、§10.4）；
    /// 無 worktree 的 job 為 None。
    pub launch_commit: Option<CommitId>,
    /// launch 前 `git worktree list` 的路徑集合（E7 差集基準，§10.4）。
    pub worktrees_before: BTreeSet<String>,
    /// seed／control metadata 檔的 digest（E7 input_mutation 基準）。
    pub seed_digests: BTreeMap<String, Digest>,
    /// 執行前受信任 checkout 的逐檔基準（runtime 目錄 `baseline.json`，`Vec<TrackedFileBaseline>`）的 digest；
    /// 只對 `expected_build` 為 Some 的 job 記錄（§7.4.2）。
    pub checkout_baseline_digest: Option<Digest>,
    /// build input 的種類（daemon 在 launch 時依 job.input 填入：ship_candidate_input → ShipCandidate、candidate_input →
    /// CurrentCandidate、皆無 → NoCandidate）；wrapper 據此設定 `BuildLocationFacts.input`。舊 launch.json 缺欄 → None，
    /// 視同 NoCandidate（§14.6 m3-wp6-r1-rulings）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub build_input: Option<BuildInputKind>,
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
    /// adapter collect() 只由 harness 原生協定輸出（stdout 的結構化事件，命令表 identity_pointer 指定的位置）解析出的
    /// 實際 agent＋model；**不得**取自 LLM 可控的語意 payload；不可觀測 → None（C5 fail-closed，§7.5）。
    pub observed_agent_model: Option<AgentModel>,
    /// adapter 解析出的語意結果；harness 未產出可解析 payload → None。
    pub payload: Option<serde_json::Value>,
    /// adapter 由 stderr／結構化錯誤抽出的失敗標記（§4.4）。
    pub failure_markers: BTreeSet<FailureMarker>,
    /// adapter 由 harness 結構化錯誤解析出的 retry-after 秒數（RPM／TPM 限流，L1551）；未提供 → None（`quota_after_job`
    /// 依 L1547 以 3600 計）。wrapper 只轉交 adapter 的值（§14.6 m3-wp1-r8-rulings）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rate_limit_retry_after_secs: Option<u64>,
    pub used_skills: Vec<(String, Digest)>,
    /// harness 能否回報 skill 使用；false 時 used_skills 必為空（區分「沒用」與「無法回報」）。
    pub skill_usage_reported: bool,
    /// 執行後重算的 skill_mount 內 materialized skill digest（含執行位；§9.4；B-S）。
    pub skills_after: Vec<(String, Digest)>,
    /// #1302 載入位置事實：凡 `job.input.expected_build.is_some()` 的 job（gate、reviewer、repair builder）都量測；
    /// 其他 job 為 None。由 wrapper（gate runner）與其 fork 的 Core UID 量測子程序量測（§7.4.2、§6.9.4）。
    pub build_location: Option<BuildLocationFacts>,
    /// harvest 前的 E7 觀測：`launch.worktree_path` 為 Some 的 job（builder、reviewer、gate）一律量測；無 worktree 的 job 為 None。
    /// 有 worktree 而缺此欄 → §7.4.1 第 3 列 `Failed(OutputInvalid)`；HEAD 規則只對 builder，未登記 worktree 與 seed 規則對全部
    /// （§10.4；§14.6 m3-wp1-r8-rulings）。
    pub workspace_check: Option<WorkspaceCheckFacts>,
}

/// 執行前受信任 checkout 的一個 tracked 檔（§7.4.2；astra r1-6）。bytes 取自工作樹（CRLF checkout 原樣），不重算 blob。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TrackedFileBaseline {
    /// worktree 相對路徑（`/` 分隔）。
    pub path: String,
    /// Linux：檔案執行位對應的 git mode（100644／100755／120000）；Windows：index mode（core.fileMode=false）。gitlink（160000，
    /// submodule）M3 不支援：遇到即 fail-closed 回錯、不得以 index OID 代替工作樹 bytes（§14.6 m3-wp5-r1-rulings）。
    pub mode: u32,
    /// 工作樹 bytes 的 digest（symlink 取連結字串）。
    pub digest: Digest,
}

/// E7 偵測輸入：wrapper 父層在 job 結束後對 worktree 的觀測（§10.4）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WorkspaceCheckFacts {
    pub head_branch: Option<String>,
    /// 收取時 worktree HEAD 指向的 commit（detached 或 branch 皆記）；讀不到 → None（視同違規，fail-closed；astra r2-3）。
    pub head_commit: Option<CommitId>,
    pub registered_branch: Option<String>,
    pub worktrees_after: BTreeSet<String>,
    pub seed_digests_after: BTreeMap<String, Digest>,
    /// `head_commit` 為 `LaunchRecord.launch_commit` 本身或其後代（`merge-base --is-ancestor`；builder 在 detached HEAD 上的提交）；
    /// 否則或無法判定 → false → `BranchMutation`（owner 裁決 A：取代 r3 的 `.git` 入口檢查，§10.4）。
    pub head_descends_from_launch: bool,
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
    /// leader 存在、start time 相等、nonce 相符；或 leader 已退（或 PID 已被重用）但 tree 仍有成員（tree_member_count > 0）。
    Alive,
    /// leader PID 不存在，且 tree_member_count == Some(0)。
    Exited,
    /// leader PID 存在但 start time 或 nonce 不符（原 process 已退出、PID 被重用），**且** tree_member_count == Some(0)。
    /// 對該 PID **永不送 signal**（astra r1-2：tree 成員數併入判定，ForeignProcess 必為 tree 已空）。
    ForeignProcess,
    /// 讀不到（readable == false、必要欄為 None，或 PID 已重用但 tree 成員數不可讀）：fail-closed，視為仍在、進 doctor。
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
    /// `<runtime_root>/job-<job_id>@<attempt>/` 存在（launch 準備階段已開始；§6.3 恢復表）。
    pub runtime_dir_present: bool,
    pub launch_present: bool,
    pub runtime: Option<RuntimeRecord>,
    /// jobs 表記錄的 envelope（Launched 才有）；runtime.json 遺失時以它 probe（Windows Job Object 名稱由欄位確定性重建）。
    pub sqlite_envelope: Option<RuntimeEnvelope>,
    pub terminal_present: bool,
    /// 可解析、版本相符、job／nonce／instance 與 runtime.json 一致。
    pub terminal_parseable: bool,
    pub inspect: Option<InspectOutcome>,
    /// launch.json 存在但無 runtime.json 時，以 nonce 掃描是否仍有 process（Linux /proc、Windows OpenJobObjectW）。
    pub nonce_process_found: Option<bool>,
    pub current_runtime_instance_id: String,
    pub cancel_requested: bool,
    // astra threat-A：`manual_absent_confirmed`（owner 人工確認）刪除——M3 不提供人工解除（Q-41、§0.5-52）。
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
    /// 未曾 spawn 或 spawn 的 wrapper 機械確認不在：(a) runtime 目錄存在但 launch.json 不存在（launch 準備中途 crash，
    /// 尚未 spawn）；(b) launch.json 存在、無 runtime.json、nonce 掃描確認無 process；(c) 舊 instance 的 Ready＋死。
    /// runtime 目錄與 job HOME、skill 掛載目錄搬隔離目錄（worktree 依 SQLite 登記沿用），之後 `clear_launch_pending`
    /// 解除 spawn 前登記的 launch 中（§6.3；astra threat-A 1），job 保持 Ready（current 者可重新 launch）。
    AbandonUnlaunched,
    /// 判定不了（Unreadable、nonce 掃描失敗、runtime.json 等待逾時後仍無法確認、kill 失敗、未知 job 的存活 process、
    /// instance 不同但舊 process 仍 Alive）：保留目錄、進 doctor、不 kill、不重派、本輪不 launch（astra r1-4）。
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
/// timed_out／killed_without_terminal 兩欄只在 terminal 可解析且 job／nonce／instance 相符（或無 terminal）後才由呼叫端填入（§7.4.1）。
pub fn classify_failure(facts: &HarnessFailureFacts) -> Option<FailureClass>;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BuildInputKind { CurrentCandidate, ShipCandidate, NoCandidate }

/// gate 的受信任 runner 種類（§7.4.2；astra r1-5）。由 gate 定義 `required_environment` 的 `runner=` 行指定。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GateRunnerKind {
    /// Rust：`how_to_execute` 必須為 `cargo test <建置參數> [-- <測試參數>]`（以空白切分、不經 shell；兩組參數各有白名單，
    /// 無法忠實執行者於 gate bootstrap 拒收，§7.4.2、§7.9；astra threat-A 3）。runner 以 job UID 在 worktree 內執行
    /// `cargo test --no-run --message-format=json <建置參數>`（target 強制為 `<worktree>/target`），build 失敗即不執行任何產物
    /// （astra r2-5）；成功時由 JSON 產物清單取得測試產物路徑，tree 已空後驗證並記 digest，再由 runner 以
    /// `<產物> <測試參數>` 直接執行各產物（與 cargo 把 `--` 之後的參數交給每個測試產物相同），執行後重算 digest
    /// （owner 裁決 A 刪除 build 後鎖定 target）。
    CargoTest,
    /// 直譯器型（M3 只支援 Python；astra r2-4／r2-6；owner 裁決 A）：`how_to_execute` 以空白切成 argv（不經 shell），argv[0] 必須是
    /// worktree 內的 tracked 腳本（digest 等於受信任 checkout 基準）；runner 以 toolchain 的 python3（≥ 3.8）在**同一個 process**
    /// 內經受信任 bootstrap 一般執行入口（不加 `-I -S`、不限制搜尋路徑）；bootstrap 原始碼由 wrapper 以 `-c` 參數交付、觀測經
    /// wrapper 開的專用管道交回，最終紀錄由 wrapper 寫（job 不需讀寫 runtime 目錄，UID 分離模式可用；astra threat-A 4）。入口結束時
    /// 只採**入口 process 實際載入**（`sys.modules`）的宣告 package 的 `__file__` realpath（m2 §13.3 L1651 之例）：全部已載入且在
    /// worktree 內、且入口 process 未派生 Python 子程序，才算載入位置驗證通過；未載入（`importlib.util.find_spec` 只作 diagnostic）
    /// 或派生 Python 子程序 → 無法觀測（astra threat-A 2）。module 刻意改寫 `__file__` 屬刻意規避，不在 M3 威脅模型（§1.0）。
    WorktreeExec,
}

/// runner 實際啟動的一個候選產物（gate evidence 的產物證據）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ExecutedArtifact {
    /// realpath 相對 worktree 的路徑（`/` 分隔）。
    pub path: String,
    /// 執行前（build 階段結束、tree 已空後）的檔案 digest。
    pub digest: Digest,
    /// 執行後重算的 digest 是否與執行前相等。
    pub unchanged_after_run: bool,
}

/// #1302 載入位置事實（m2 §13.3 L1651；Q-10；B-1302；astra r1-5／r1-6）。gate 產物欄由 wrapper 內的受信任 gate runner 觀測，
/// git 相關欄由 wrapper fork 的 Core UID 量測子程序在 tree 只剩 wrapper 後量測；凡 `expected_build` 為 Some 的 job 都量測
/// （gate、reviewer、repair builder）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BuildLocationFacts {
    pub input: BuildInputKind,
    /// true＝gate job（`LaunchKind::Gate`）：gate runner 各欄依 runner 為必要條件；false＝harness job：gate runner 各欄
    /// （runner、executed_artifacts、gate_build_succeeded、artifacts_verified）必須為 None（不適用）。
    pub gate_job: bool,
    /// true＝builder persona（repair builder 會依職責改 tracked 檔）：不要求 tracked_matches_baseline，
    /// build id 以 launch_tree（agent 起始所見的候選）計算；false＝gate／reviewer：要求執行後 tracked 檔與基準相同。
    pub mutating_job: bool,
    /// 量測使用的 git 是隔離環境（無 system／global config、無 GIT_DIR 類變數、hooksPath 空目錄、fsmonitor 關閉、
    /// 不呼叫 filter／external diff，§6.9.4）。
    pub measured_with_isolated_git: bool,
    /// shell（或 runner 啟動的產物）的 cwd 在 worktree 內。
    pub cwd_in_worktree: bool,
    /// launch 前 worktree 無任何 untracked 或 ignored 檔（`ls-files --others`，含 ignored；daemon 新建的乾淨 checkout）。
    pub worktree_fresh_at_launch: bool,
    /// 執行後逐檔 bytes／mode 與執行前受信任 checkout 的 `TrackedFileBaseline` 相同，且 HEAD^{tree} == launch_tree
    /// （取代以 `hash-object --no-filters` 重算 blob 的舊規則：CRLF checkout 不誤判，astra r1-6）。
    pub tracked_matches_baseline: bool,
    /// gate：runner 種類；`runner=` 未宣告 → None（候選產物無法觀測）；harness → None。
    pub runner: Option<GateRunnerKind>,
    /// gate：runner 實際啟動的產物（含 digest；WorktreeExec 為入口腳本）；CargoTest build 失敗 → Some(空)（未啟動任何產物）；
    /// 無法觀測（無 runner、產物清單不可解析、build 成功卻 0 個產物）→ None；harness → None。
    pub executed_artifacts: Option<Vec<ExecutedArtifact>>,
    /// CargoTest：build 子程序 exit 0、未被 signal、未逾時且 cargo `build-finished.success == true` → Some(true)，否則 Some(false)
    /// （astra r2-5）；WorktreeExec／harness → None。
    pub gate_build_succeeded: Option<bool>,
    /// gate：依 runner 分別定義（astra r2-6）——CargoTest：build 成功時全部產物 realpath 在 `<worktree>/target/`、於本 attempt
    /// 建出（worktree_fresh_at_launch 且產物不在基準內）、unchanged_after_run 皆為 true；build 失敗時產物清單為空即 true
    /// （未執行任何產物）。WorktreeExec：入口 realpath 在
    /// worktree 內、為 tracked 檔且 digest 等於基準（來源為受信任 checkout，**不要求**本 attempt 建出）、unchanged_after_run 為
    /// true，且每個宣告 package 都在入口 process 實際載入、載入位置在 worktree 內，入口 process 未派生 Python 子程序
    /// （owner 裁決 A；astra threat-A 2，§7.4.2）。
    /// harness → None。
    pub artifacts_verified: Option<bool>,
    pub launch_tree: Option<TreeId>,
    /// worktree HEAD^{tree}；ShipCandidate 輸入時 HEAD 為 temp_ref checkout。
    pub head_tree: Option<TreeId>,
}

/// 共同條件（measured_with_isolated_git、cwd_in_worktree、worktree_fresh_at_launch、launch_tree 為 Some）全部成立；
/// 非 mutating_job 另要求 tracked_matches_baseline 且 head_tree == launch_tree；gate_job 時 runner 為 Some ∧
/// executed_artifacts 為 Some ∧ artifacts_verified == Some(true) ∧（CargoTest：gate_build_succeeded 為 Some，且為 Some(true) 時
/// executed_artifacts 非空；WorktreeExec：executed_artifacts 恰一項）、非 gate 時 gate runner 各欄皆 None → 以 launch_tree 依 input 算
/// BuildId（CurrentCandidate：of_candidate；ShipCandidate：of_integration_tree）；其餘一律 None（fail-closed）。
/// 禁止不檢查位置直接以 head_tree 代入（m2 §13.3）。CargoTest build 失敗時允許綁 build id：未執行任何產物，Fail 只涉及
/// worktree 內原始碼的編譯，綁定後才能形成 Fail evidence 觸發修補（不綁則經 ContractViolation 重跑 gate 直到 RetryExhausted）；
/// 該情形 terminal exit 必不為 Some(0)（§7.4.1 第 3 列），因此永不形成 Pass（astra r2-5）。
pub fn actual_build_from_location(facts: &BuildLocationFacts) -> Option<BuildId>;

/// 兩者已 canonicalize、`/` 分隔、NFC；path == root 或以 root + "/" 開頭；含 `..` 區段 → false。
pub fn path_within(root: &str, path: &str) -> bool;

/// gate evidence verdict 只由 exit 形成（m2 §13.3 L1652）：Some(0) → Pass；其他 → Fail{findings}。不讀 payload。
pub fn gate_verdict_from_exit(exit: Option<i32>, findings: Vec<Finding>) -> EvidenceVerdict;

/// E7（§10.4）：builder 換 branch／另開未登記 worktree → BranchMutation；seed 改動 → InputMutation。HEAD 規則只對 builder，
/// 未登記 worktree 與 seed 規則對全部。`workspace_check == None` 的處理是防禦性 fail-closed：`job_result_from_terminal` 已先以
/// §7.4.1 第 3 列攔下「有 worktree 而缺量測」，不會走到這裡（§14.6 m3-wp1-r9-sync）。
pub fn workspace_violation(
    launch: &LaunchRecord,
    check: Option<&WorkspaceCheckFacts>,
    registered_worktrees: &BTreeSet<String>,
) -> Option<FailureClass>;

/// terminal → JobResult（純函式；result_seq 由 store 傳入）。規則見 §7.4.1（含解析、C5、skills_after、E7、required skill）。
pub fn job_result_from_terminal(
    launch: &LaunchRecord,
    runtime: &RuntimeRecord,
    terminal: Option<&TerminalRecord>,
    cancel: Option<&CancelIntent>,
    // `pinned_skills` 刪除：無任何規則使用（第 11 列只比對 materialized_skills；§14.6 m3-wp1-r7-final）。
    /// job.input 的 required skill digest（§7.4.1 第 10 列）。
    required_skills: &BTreeSet<Digest>,
    /// 命令表宣告此 harness 能回報 skill 使用（`skill_usage_reporting`）；與 runtime 回報不符 → ContractViolation。
    skill_usage_declared: bool,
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
    /// daemon 的信任模式（`SameUidOptIn` 時 `authorization_applies` 另要求最新授權 `same_uid_opt_in`；astra threat-A 9）。
    isolation: JobIsolation,
    /// harness 命令表的 `dispatch_enabled`（agy 在 M3 為 false；§8.2）；gate job 不看（§14.6 m3-wp1-r7-sync）。
    dispatch_enabled: bool,
    /// harness 能否回報 used_skills（Q-44：有 required skill 的 stage 需 true，否則 fail-closed）。
    skill_usage_reporting: bool,
    /// 判定額度與登入失敗觀測是否到期（先經 `effective_availability`，§8.4）。
    now_unix: u64,
) -> LaunchRecheck;

/// 真實 job 結果是免費訊號（L1539、L1547）：回傳需要寫入的新 Quota；無變化 → None。
pub fn quota_after_job(
    prev: &SubscriptionAvailability,
    outcome: &JobOutcome,
    markers: &BTreeSet<FailureMarker>,
    /// 觀測時間；有效期由 `observation_valid_until` 算出（§8.4；§14.6 m3-wp1-r7-sync）。
    observed_unix: u64,
    /// `TerminalRecord.rate_limit_retry_after_secs`；RateLimited 時寫 `rate_limited_retry_after_secs = Some(值或 3600)`，
    /// 有效期＝observed＋該值（L1551、L1547；F-A11；§14.6 m3-wp1-r8-rulings）。
    retry_after_secs: Option<u64>,
) -> Option<SubscriptionAvailability>;

/// 依 claim 狀態與授權列出應取消的 launched job（§6.10 表）。`AuthorizationTightened` 包含同 UID 模式下最新授權撤回
/// `same_uid_opt_in`（仍受 `cancel_running_on_tighten` 約束；astra threat-A 9）。`Timeout` 不由本函式判定（§7.2.2 第 7 步由
/// Core 以 `launched_unix` 與逾時設定逐 job 判定），`cancel_targets(_, CancelReason::Timeout, _)` 恆回空集合（§14.6 m3-wp1-r7-sync）。
pub fn cancel_targets(facts: &ClaimFacts, reason: CancelReason, isolation: JobIsolation) -> Vec<JobRef>;

/// slot 佔用（§7.2.3；astra r1-12／r2-7）：分列兩種計數——派工交界用「預留總量」（pending Ready＋未收取 launched），
/// launch 交界只用「實際執行量」（未收取 launched）。單一加總值無法區分「另一張 Ready」與「另一個正在執行的 job」。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SlotUsage {
    /// current 且 state=Ready 的列（已 dispatch、尚未 launch）。
    pub pending_ready_global: u32,
    /// harness → pending Ready 數（gate job 以 `AgentModel::local_gate()` 計，不佔任何訂閱）。
    pub pending_ready_per_subscription: BTreeMap<String, u32>,
    /// state=launched 且 `terminal_collected=0` 的列（不論 current；尚未確認退出者仍計）。
    pub launched_global: u32,
    pub launched_per_subscription: BTreeMap<String, u32>,
    /// 已 Created 且未 Deleted 的 worktree 數。
    pub live_worktrees: u32,
    /// worktree 預留：需要 worktree 而尚無 Created 事件的 current Ready 列數。
    pub reserved_worktrees: u32,
}

/// 派工交界（`dispatch_job` 交易內）：加入本列後 pending_ready＋launched ≤ 全域上限、該 harness 的 pending_ready＋launched ≤
/// 逐訂閱上限（`harness` 為 None＝gate job，不計逐訂閱）；`needs_worktree` 時 live＋reserved＋1 ≤ `worktree_capacity`。
pub fn dispatch_capacity_ok(
    usage: &SlotUsage,
    harness: Option<&str>,
    needs_worktree: bool,
    authorization: &Authorization,
    worktree_capacity: u32,
) -> bool;

/// launch 交界（daemon；astra r2-7）：只計實際執行量——launched＋1 ≤ 全域／逐訂閱上限（本 job 尚為 Ready，不在 launched 內；
/// 其他 claim 的 pending Ready 不擋 launch）；worktree：本 job 的 worktree 已 Created 則不再計，否則 live＋1 ≤ `worktree_capacity`。
pub fn launch_capacity_ok(
    usage: &SlotUsage,
    job: &Job,
    /// 本 job 是否需要 worktree（§10.1）；false 時不計 worktree 容量（§14.6 m3-wp1-r7-sync）。
    needs_worktree: bool,
    own_worktree_created: bool,
    authorization: &Authorization,
    worktree_capacity: u32,
) -> bool;

/// pending Ready 對帳（B-1；Q-38）的結果。in-process 值：`NextAction` 只有 Serialize（受檢能力物件不可反序列化），
/// 故不 derive Deserialize（§14.6 m3-wp1-r7-sync）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct PendingReadyOutcome {
    /// 可派新列的 ReadyJob（該 stage 無 current Ready 列，或舊列被取代）。
    pub dispatch: Vec<ReadyJob>,
    /// 綁定（除 attempt 外）與推導一致、繼續等 daemon launch 的既有 Ready 列。
    pub keep_pending: Vec<JobRef>,
    /// 推導不再要求或綁定已不同的既有 Ready 列：同交易 is_current=0＋ledger 合法收帳（Bind→Settle(0)→Release，§7.8）。
    pub supersede: Vec<JobRef>,
    /// 因派工禁止條件不派的 stage（`stage_dispatch_holds`；astra r1-1）；其 ReadyJob 不派、不進 dispatch。
    pub held: Vec<(StageId, DispatchHoldReason)>,
    /// 有效 actions：推導 actions 中 keep_pending 對應的 ReadyJob 以既有列的 attempt 改寫；held stage 的 ReadyJob 依原因替換
    /// （ExitUnconfirmed → `Waiting(RunningJob(舊 job))`；astra r2-1 刪除 ManualRecoveryUnresolved）；其餘原樣
    /// （Core 以 `NextStep::new` 建 effective NextStep；status、derived view 與 admission 都用它，§7.2.2）。
    pub effective_actions: Vec<NextAction>,
}

/// 派工禁止條件（astra r1-1／r2-1；Q-41／Q-43，編排者暫定）。durable：全部由 SQLite 事實機械導出，不依賴失敗分類，
/// 也不讀任何 decision（`BlockedResolved` 等人工回答不得解除）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DispatchHoldReason {
    /// 同 stage 有可能仍有 process 的 job（不論 current）尚未被機械確認結束：(a) 曾 launch 而 process tree 未確認退出——解除
    /// 依據只有 wrapper 寫的 terminal（tree 已空才寫，§6.2.3）、daemon 退出列（`tree_exited`／`runtime_instance_changed`）、
    /// `liveness` 為 Impossible；(b) state=Ready 且在 `facts.launch_pending_jobs`（daemon 已在 spawn 前登記 launch 中，§6.3）——
    /// 解除依據只有 `AbandonUnlaunched` 的 `clear_launch_pending`（確認未 spawn 或 wrapper 確認不在），或該列轉 Launched 後
    /// 依 (a)（astra threat-A 1）。M3 不提供任何人工解除（astra threat-A，Q-41：`--accept-overlap-risk` 刪除）。
    ExitUnconfirmed(JobRef),
}

/// 逐 stage 求派工禁止條件（純函式；facts 含 jobs、process_tree_exits 對應的 exited_process_trees 與 launch_pending_jobs；
/// 不讀 decisions）。
pub fn stage_dispatch_holds(facts: &ClaimFacts) -> BTreeMap<StageId, DispatchHoldReason>;

/// 規則：先求 holds＝stage_dispatch_holds(facts)；對每個 current 且 state=Ready 的 job r（**綁定有效性與暫時 ResourceRace 分開判定**，
/// astra r3-1；§14.6 m3-wp1-r7-final）：
///   (1) `actions` 有同 stage 的 ReadyJob x：ready_binding_eq(r, x) → keep_pending(r)，x 不派，effective 中只把 x 的 attempt 改為
///       r 的 attempt（其餘欄含 estimated_units 取 x）；綁定不同（授權改選、可用性使實際推導改選替代 model——F-A4 跳下一個訂閱、
///       skill 清單、stage contract）→ supersede(r)，x 依 holds 決定 dispatch 或 held。
///   (2) `actions` 沒有同 stage 的 ReadyJob（容量 Waiting、額度類 `RateLimitRetryAfter`、r 的 model 額度耗盡且無替代而
///       `Blocked(NoEligibleAgentModel)` 等）：`binding_actions`（對 `capacity_neutral_facts(facts)` 推導所得）有同 stage 的
///       ReadyJob x' 且 ready_binding_eq(r, x') → keep_pending(r)，effective 保留 `actions` 的結果（r 列於 `pending_launch`；
///       ResourceRace 不撤銷仍有效的預留，F-L6、F-L8）；否則 → supersede(r)。
///   其餘 ReadyJob（取自 `actions`）：stage ∈ holds → held（依原因替換）；否則 → dispatch。property：輸出後每個 stage
///   至多一個 current Ready 列；held stage 不出現在 dispatch；effective_actions 只在「ReadyJob 的 attempt 改為既有 current
///   Ready 列」與「held stage 的 ReadyJob 依原因替換」處與原 actions 不同；`actions` 與 `binding_actions` 只差在 ResourceRace
///   （容量或 r 自身 model 的額度）時，keep_pending 集合與兩者皆為同綁定 ReadyJob 時相同（ResourceRace 永不導致 supersede）。
pub fn reconcile_pending_ready(
    facts: &ClaimFacts,
    actions: &[NextAction],
    binding_actions: &[NextAction],
) -> PendingReadyOutcome;

/// 綁定有效性判定用的 facts（astra r3-1；§14.6 m3-wp1-r7-final）：複製 facts，只把 ResourceRace 類欄位中性化——(a) 容量：
/// `resources.running_jobs_global = 0`、`resources.running_jobs_per_subscription` 清空、`resources.workspace_capacity = max(1, 原值)`；
/// (b) 額度：本 claim 各 current Ready 列所用 agent_model 的訂閱觀測，其額度類欄（`rate_limited_retry_after_secs`、
/// `five_hour_exhausted`、`weekly_remaining_pct < 10`（改為 None＝未知）、reset 時間與 `observed_unix`／`valid_until_unix`）視為可用。
/// 其餘（授權、`credential_ok`／`cli_present`／登入、skill、stage contract、budget 與 ledger）不變。只在實際推導沒有該 stage 的
/// ReadyJob 時才被採用（實際推導有替代綁定時以實際推導為準，F-A4）；本 claim 自己 pending Ready 的預留不重複扣，由推導的預算自我排除
/// 處理（§13.2 第 14 列、§14.6 m3-wp1-budget-self）。Core 對有 current Ready 列的 claim 另以它推導一次得 `binding_actions`；容量本身由
/// 派工交界 `dispatch_capacity_ok` 與 launch 交界 `launch_capacity_ok` 把關（§7.2.3），不由推導撤銷既有預留。
pub fn capacity_neutral_facts(facts: &ClaimFacts) -> ClaimFacts;

/// (stage, persona, agent_model, stage_contract_digest, input) 全等；attempt 與 estimated_units 不比。
pub fn ready_binding_eq(job: &Job, ready: &ReadyJob) -> bool;
```

`harvest_acceptance` 對 `!job.current` 且無綁定不符時回 `HistoryOnly(vec![])`（空清單＝非綁定原因；`Diagnostic::HistoryOnlyResult` 照常產生）；有綁定不符時一律帶出原因（不得以空清單蓋掉 `BuildId`，否則 0002 trigger RAISE、harvest 交易永遠失敗），不新增 `BindingMismatch` 變體。`launch_recheck_for` 的五 bool：`job_current` ＝ `job.current` ∧ `state == Ready` ∧ facts 中同 stage 無更高 attempt 的 job ∧ 該列不在 `launch_pending_jobs`（重查在 `begin_launch` 之前，§6.3 第 2 步）∧ 同 stage 無其他 `ExitUnconfirmed` 的 job（L1032；§14.6 m3-wp1-r7-final）；`authorization_applies` ＝ claim 未結案 ∧（gate job：`job.agent_model == AgentModel::local_gate()`；其他：最新授權的 `allowed_agent_models` 含 `job.agent_model`）∧（`isolation == UidSeparated` ∨ 最新授權的 `same_uid_opt_in`；gate job 同樣適用；astra threat-A 9，不符 → 既有 `AuthorizationDoesNotApply`）；`agent_model_eligible` ＝ gate job 恆 true（不選 harness、不查 quota，Q-29）；其他 ＝ `effective_availability`（§4.2）後最新 Quota snapshot 的 `decide_availability ∈ {Available, AvailableQuotaUnknown}` ∧ 命令表 `dispatch_enabled`（agy 在 M3 為 false，§8.2）∧（stage 有 required skill ⇒ `skill_support == MaterializedDirectory` ∧ 命令表 `skill_usage_reporting == true`，§8.6、Q-44）；`reservation_valid ＝ reservation_open`；`pinned_snapshots_present` ＝ `load_skill_list_by_digest` 存在 ∧ `materialization_verified`。容量不在五 bool 內（不新增 `LaunchRefusal` 變體）：daemon 是唯一 launcher，launch 前以 `launch_capacity_ok(usage, job, needs_worktree, own_worktree_created, authorization, worktree_capacity)` 讀取即判定（只計實際執行量；§6.3 第 2 步、§7.2.3；astra r2-7）。

### 4.5 snapshot.rs／resource.rs／authorization.rs additive（Q-03；Q-36）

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
    /// 觀測時間與失敗觀測的有效期（astra r1-13；§17.2 L1541–1557「何時再看」欄）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub observed_unix: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub valid_until_unix: Option<u64>,
}

pub struct Authorization {
    // …M1 既有十三欄不變…
    /// 同 UID 執行的授權層級明確 opt-in（owner 裁決 3；Q-36；astra threat-A 9）：預設 false＝拒絕。只有 daemon 能力
    /// `DaemonConfig.same_uid_execution_enabled` 與本欄皆為 true，同 UID 模式才 launch 該 claim 的 job（§6.9.2）。
    /// false 時不序列化 → 既有授權的 canonical JSON 與 `content_digest` 逐 byte 不變。
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub same_uid_opt_in: bool,
}
```

`decide_availability` 不讀 reset 與有效期欄（判定表不變）；時間只由 `effective_availability(stored, now)` 在 store 載入時套用（到期的失敗觀測視為未知，§4.2、§8.4），reset 欄另供 status 顯示（§17.1 L1531）與 `WaitingCondition::WindowReset`／`WaitingCondition::WeeklyReset` 的喚醒時間。必測：`snapshot_m1_agent_capability_and_quota_json_round_trip_id_unchanged`。

`Authorization.same_uid_opt_in` 的相容規則（astra threat-A 9）：舊授權 JSON（無此欄）反序列化為 false；false 時不序列化，因此既有 `authorization` 表列的 `content_json`、`content_digest`、M1 版本失效矩陣與 8 個 workflow identity hex 皆不變，0001～0004 的 DDL 不需改；`deny_unknown_fields` 照舊（舊程式讀到含 true 的新授權會拒絕，M3 不要求向前相容）。修訂走既有 `thala submit --revise-authorization`（新版本）；撤回 opt-in 屬授權收緊（§6.10）。必測：`authorization_same_uid_opt_in_default_false_digest_unchanged`（M1／M2 既有授權 fixture 的 canonical JSON 與 digest 逐值相等；true 時 digest 改變且 round trip 保留）。

### 4.6 skill.rs additive

```rust
/// 掃描器對一個 skills root 子項的觀測（daemon 產生；domain 純驗證）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SkillDirectoryFacts {
    /// 目錄名（相對 skills root；不含路徑分隔）。
    pub dir_name: String,
    pub symlink_dangling: bool,
    /// skill 目錄樹**內部**的任一 symlink 解析到「該 entry 解析後的目錄」之外 → true（→ `TargetOutsideRoot`）。邊界是解析後
    /// 的 entry，不是 skills root：entry 本身（skills root 的直接子項）可以是指向 root 外的 symlink（§9.2；owner 裁決
    /// 2026-10-10；astra threat-A 13），其目錄樹內指向 entry 之內的連結合法。
    pub symlink_outside_root: bool,
    pub has_skill_md: bool,
    pub frontmatter_name: Option<String>,
    pub frontmatter_description: Option<String>,
    /// 目錄樹內所有一般檔（相對路徑排序）；跟隨 symlink 取內容；
    /// 排除清單（`.git/`、`__pycache__/`、`*.pyc`、`.DS_Store`）在掃描時套用——被排除的檔不列入、也永不被複製（§9.4）。
    pub files: Vec<SkillFileFacts>,
    pub unreadable: bool,
}

/// skill 目錄內一個一般檔（astra r1-21：執行位進 digest，materialization 保留並驗證）。
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SkillFileFacts {
    /// 相對 skill 目錄（`/` 分隔、NFC）。
    pub path: String,
    pub digest: Digest,
    /// Linux：任一執行位為 1；Windows：恆 false（Windows 上腳本一律經直譯器執行，§9.2）。
    pub executable: bool,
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

/// 固定對外文字（統一名稱、不含路徑）：缺 SKILL.md／缺名稱／缺說明／名稱與目錄不一致／symlink 目標不存在／symlink 指向 skill 目錄外／無法讀取
/// （`TargetOutsideRoot` 的「skill 目錄」＝解析後的 entry，§9.2；astra threat-A 13 同步）。
pub fn skill_invalid_text(reason: SkillInvalidReason) -> &'static str;

/// digest＝Digest::of(&files)（含 path、內容 digest 與 executable；files 已在掃描時套用排除清單；本函式另以同一清單斷言
/// 輸入不含被排除路徑，§9.2）。執行後重算（skills_after）不套用排除：對 materialized 目錄全量列舉，多出任何檔即不等（§9.4）。
pub fn skill_content_digest(files: &[SkillFileFacts]) -> Digest;

/// → SkillListEntry{name: dir_name, description, digest, validation}；Invalid 的 reason 為 skill_invalid_text。
pub fn validate_skill_directory(facts: &SkillDirectoryFacts) -> SkillListEntry;

/// materialization 證明：複製到 skill 掛載目錄（§9.4）後重算的 digest（含執行位）必須等於 pinned entry digest。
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
    /// daemon 以 PID＋start time＋nonce＋tree 已空確認退出的 job（來源 process_tree_exits 表；只有 daemon 寫，
    /// astra threat-A 刪除 owner 人工確認路徑，Q-41）。
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    pub exited_process_trees: BTreeSet<JobRef>,
    /// state=Ready（不論 current）且 daemon 已在 spawn 前登記 launch 中（`jobs.launch_pending_seq` 非 NULL）的 job：wrapper
    /// 可能已在跑而尚未寫 Launched；`stage_dispatch_holds` 據此對同 stage 立 `ExitUnconfirmed`（§6.3、§7.2.2；astra threat-A 1）。
    /// astra threat-A 刪除 `manual_recovery_exits`。
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    pub launch_pending_jobs: BTreeSet<JobRef>,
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
) -> Result<BTreeSet<Digest>, DomainError>;   // 與 M2 `stage_required_skill_digests` 同為 Result（§14.6 m3-wp1-r7-sync）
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
/// astra r1-Y3：只保留下一步／問題／進度（facts digest、actions、diagnostic、launch 拒絕、pending launch 欄刪除；
/// 後兩者由 monitor 直接讀 jobs 與 launch_refusals 表，§11.1）。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DerivedViewRecord {
    pub claim: ClaimId,
    /// 推導所用 facts 的 observed_seq（全域序號）；只作粗略鮮度提示（view_stale），不作准入依據。
    pub facts_seq: Seq,
    /// 對外文字（effective NextStep 的 next_step_view；只用統一名稱）。
    pub rendered: NextStepView,
    /// effective actions 中的 AskMainAgent(Question) 抽出（Question 可反序列化）；`thala decide` 以索引取用。
    pub questions: Vec<Question>,
    /// workflow_progress_with_trace 的結果。
    pub progress: WorkflowProgress,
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
    /// 粗略鮮度提示：derived_views.facts_seq < 目前全域 facts 序號 → true（任何寫入都會使其為 true，直到 Core 下一 tick
    /// 重寫；monitor 照實回報，不自行推導；只作提示，不作准入依據，astra r1-Y3）。
    pub view_stale: bool,
    pub derived_unix: u64,
    pub running_jobs: Vec<JobRef>,
    /// jobs 表的 current Ready 列（monitor 直接讀 jobs，不經 derived_views）。
    pub pending_launch: Vec<JobRef>,
    /// launch_refusals 表中該 claim 的 job 的最近拒絕理由（monitor 直接讀表）。
    pub launch_refusals: Vec<(JobRef, Vec<LaunchRefusal>)>,
    /// `thala decide` 寫入的回答要求：尚待 Core 處理者（outcome 為 NULL）的數量與最近已處理者的 outcome 固定文字。
    pub pending_answers: u32,
    pub recent_answer_outcomes: Vec<String>,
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
    /// 判定所用 snapshot 的觀測時間（status 鮮度；None＝尚未盤點）；status 不觸發 discover（astra r1-17）。
    pub observed_unix: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SkillStatusView {
    pub list_digest: Digest,
    pub valid: Vec<(String, Digest)>,
    pub invalid: Vec<(String, String)>,
    /// 最新 SkillList snapshot 的掃描時間（status 鮮度；`thala refresh --skills` 可立即重掃）。
    pub scanned_unix: Option<u64>,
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
    /// 連續耗時 > 5 s 的 tick 數（tick ≤ 5 s 歸零）；Doctor 在 >= 3 時回 TickSlow（§14.6 m3-wp11-r6-rulings (c)）。
    #[serde(default)]
    pub slow_tick_streak: u32,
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
    /// 憑證檔不在 `credential_source_home`（例：claude 憑證只在 OS keychain），以指向取代複製（§8.2、§9.4；owner 裁決 2026-10-10）。
    CredentialNotCopied,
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
    #[error("此問題不接受這種回答")]
    AnswerNotApplicable,
    #[error("M3 不支援此問題的核准回答；可 reject，或以 submit 提交新版本")]
    Unsupported,
}
```

純函式：`derived_view_for(effective_step, facts, workflow, derived_unix) -> DerivedViewRecord`（Core 唯一的投影入口；`next_step_view`、`workflow_progress_with_trace` 只在此呼叫，monitor 不呼叫）；`notification_event_id(kind, claim, facts_seq, ordinal, prev_cursor) -> String`（`Digest::of(&(kind, claim, facts_seq, ordinal, prev_cursor))` 前 32 hex；`ordinal`＝同交易內第幾筆 hint；`prev_cursor`＝同一 `BEGIN IMMEDIATE` 交易內插入前讀到的 `sqlite_sequence` 中 notifications 的值——跨交易必不同，因此不同交易即使 facts_seq 相同也不撞號）；`events_page_is_gapless(after, events) -> bool`（只驗嚴格遞增且 > after，不驗連號）；`decision_for_answer(question, answer, facts) -> Result<DecisionKind, AnswerError>`（§10.7.3）；`validate_submit(record) -> Result<(), DomainError>`（spec 至少一條驗收標準、claim id 字元集 `[A-Za-z0-9._-]`）。

### 4.9 thala-daemon 型別（trait 與設定；受完整白名單約束）

```rust
/// agent 介面（L925–933）：只翻譯 harness protocol 與實際執行資料；不做 workflow、重試、fallback、選模。
/// 計畫五動作的對應：discover／launch／collect 為本 trait；inspect／cancel 的 process 層屬 ProcessTreePort。
pub trait AgentPort {
    fn harness(&self) -> HarnessKind;
    /// 只能執行 HarnessCommandTable 內的命令（零付費）。
    fn discover(&self, table: &HarnessCommandTable, runner: &dyn CommandRunPort) -> DiscoveryRecord;
    /// 產生 harness argv（含 skill 掛載目錄的絕對路徑交付，`{skills}`）；不 spawn。
    fn launch_argv(&self, launch: &LaunchRecord, prompt_file: &str) -> Result<Vec<String>, AgentError>;
    /// harness 層狀態（多數 harness 無；預設 None）。
    fn inspect(&self, _runtime_dir: &str) -> Option<serde_json::Value> { None }
    /// observed_agent_model 只由 stdout 檔（harness 原生協定的結構化輸出，identity_pointer 指定位置）解析；
    /// payload、failure_markers、used_skills 由 stdout／stderr 與 payload 檔解析；payload 內任何 model 欄一律忽略（§7.5）。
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
    /// harness 原生協定輸出（stdout 的結構化事件流，例：`--json`／`--output-format json`）中實際 model 的位置
    /// （事件型別＋JSON pointer）；**不得**指向 LLM 寫的語意 payload。技術事實，由 WP8 以已安裝 CLI 查明填入（非 owner 輸入）；
    /// None → 看似成功的 job 恆 ContractViolation（失敗 job 仍保留失敗類別，§7.4.1）。
    pub identity_pointer: Option<String>,
    pub skill_support: SkillSupport,
    /// harness 能否回報實際使用的 skill；false → 不得承擔有 required skill 的 stage（§8.6、Q-44）。
    pub skill_usage_reporting: bool,
    /// 相對 credential_source_home 的憑證檔（複製到 job HOME，0600；Q-27）；只複製本欄列出者；來源檔不存在（例：claude 憑證只在 OS keychain）→ 以指向取代複製並記 doctor `CredentialNotCopied`（§9.4）。
    pub credential_files: Vec<String>,
    /// 是否允許派工（false → 只 discover，`agent_model_eligible=false`）；agy 在 M3 為 false（owner 裁決 2026-10-10：
    /// agy 只 discover、不派工；§8.2、§14.5）。
    pub dispatch_enabled: bool,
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
    /// 只在 Ready＋launch.json、無 runtime.json、`nonce_process_exists == Some(true)` 且該列已非 current（claim 結案或被
    /// supersede）時呼叫（§6.10；astra threat-A 1／12）：Linux 對 cmdline 含該 nonce 的 wrapper 所領 session 逐一
    /// TERM→寬限→KILL；Windows 以 launch.json 欄位確定性重建的名稱 `TerminateJobObject`。仍為 current 者不呼叫（等待 runtime.json）。
    fn kill_by_nonce(&self, launch: &LaunchRecord, grace_secs: u64) -> Result<(), LaunchError>;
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
    /// materialized skills 的掛載根目錄（job HOME 之外；§9.4）。
    pub skill_mount_root: String,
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
    /// 各 harness 執行檔的絕對路徑：bin main 讀命令表 `executable_env` 指定的環境變數（未設 → 命令表預設名稱）並解析成絕對路徑；
    /// daemon 組 `LaunchRecord` 時放在 `argv[0]`（§14.6 m3-wp6-r4-rulings）。
    pub harness_executables: BTreeMap<HarnessKind, String>,
    /// Linux 且 daemon 為 root：persona → (uid, gid)；planner 與 reviewer 同層（Q-05）。
    pub persona_uids: BTreeMap<Persona, (u32, u32)>,
    pub core_uid: Option<(u32, u32)>,
    /// daemon 是否具備執行同 UID job 的能力（非 root／Windows；B-U；預設 false＝觀察模式，不 launch）。這不是授權本身：
    /// 同 UID 模式下每個 claim 另須最新授權 `Authorization.same_uid_opt_in == true` 才 launch（兩者皆真；Q-36；astra threat-A 9）。
    pub same_uid_execution_enabled: bool,
    /// discovery 工作的併發上限（預設 3；每條免費命令 timeout 10 s；daemon 迴圈不等待，§8.1）。
    pub discovery_concurrency: u32,
    /// launch 前額度重讀的可接受年齡（預設 30 s）：該 harness 的 Quota snapshot 早於此值 → 排入重讀、本輪不 launch 該 job。
    pub launch_quota_max_age_secs: u64,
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
    /// gate runner／job 可用的 toolchain 執行物（名稱 → 絕對路徑，設定檔明列；gate runner 以此絕對路徑呼叫 cargo 等）；
    /// wrapper 在 job HOME 建 `.thala-bin/` 只連到這些，job PATH＝`.thala-bin/`＋最小系統目錄（§7.4.2）。
    pub toolchain_executables: BTreeMap<String, String>,
}

/// crash injection 切點（§10.5；test-support feature；命中時 std::process::abort()）。serde 值即 THALA_TEST_CRASH_AT 字串，
/// 只在 test-support 下 derive：`#[cfg_attr(feature = "test-support", derive(Serialize, Deserialize))]`。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "test-support", derive(Serialize, Deserialize))]
#[cfg_attr(feature = "test-support", serde(rename_all = "snake_case"))]
pub enum CrashPoint {
    /// launch 準備（§6.3 恢復表；astra r1-3）：runtime 目錄已以 create_new 建立、job HOME 未建。
    LaunchAfterRuntimeDirCreated,
    /// job HOME 已建、worktree 未處理。
    LaunchAfterJobHomeCreated,
    /// skills 已 materialize、`begin_launch` 未提交。
    LaunchAfterSkillsMaterialized,
    /// `begin_launch` 已提交（`jobs.launch_pending_seq` 已設）、launch.json 未寫（astra threat-A 1）。
    LaunchAfterLaunchPendingRecorded,
    WorktreeAfterIntent,
    WorktreeAfterAdd,
    LaunchAfterLaunchJson,
    LaunchAfterSpawn,
    /// wrapper 已寫 runtime.json 的暫存檔、rename 前（F-H4）。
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
/// CapacityFull：交易內以 `load_slot_usage` 同一快照判定加入本列後超過全域／逐訂閱／worktree 上限 → 不寫任何列（§7.2.3）。
/// StageOccupied：交易內重驗同 (claim, stage) 仍有可能有 process 而未機械確認的其他列（Ready 且 `launch_pending_seq` 非 NULL，
/// 或 launched 且 `terminal_collected=0` 且無 `process_tree_exits` 列）→ 不寫任何列（§7.2.2；astra threat-A 1）。
/// BudgetExhausted：Estimate／Reserve 會使 claim 預算超支（`ledger_apply` 回 Overspend）→ 不寫 job 與帳，只寫 hint `next_step_changed`
/// （§7.2.1；§14.6 m3-wp4-r2-rulings）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DispatchOutcome { Dispatched, AlreadyDispatched, CapacityFull, StageOccupied, BudgetExhausted }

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
  Estimate Reserve Bind Settle Release LedgerKind StaleAttempt ClaimRejected Question InvalidTransition
std 與平台 API：CommandExt OpenOptions OpenProcess GetProcessTimes CreateJobObjectW OpenJobObjectW AssignProcessToJobObject
  GetCurrentProcess ResumeThread IsProcessInJob TerminateJobObject TerminateProcess QueryInformationJobObject
  JobObjectBasicAccountingInformation JobObjectBasicProcessIdList ActiveProcesses DuplicateHandle
  CreateNamedPipeW ConnectNamedPipe MoveFileExW SetConsoleCtrlHandler UnixListener SystemRoot BootId RegGetValueW
  ConvertStringSecurityDescriptorToSecurityDescriptorW GetTokenInformation ConvertSidToStringSidW OnceLock ChildExt
  PrefetchParameters CurrentControlSet
windows-sys features：Win32_Foundation Win32_System_JobObjects Win32_System_Threading Win32_System_Pipes
  Win32_Storage_FileSystem Win32_Security Win32_Security_Authorization Win32_System_IO Win32_System_Console
  Win32_System_Registry
PowerShell：PSVersionTable ErrorActionPreference PSNativeCommandUseErrorActionPreference PSNativeCommandErrorActionPreference
  LASTEXITCODE NoProfile NonInteractive NoLogo
Python（WorktreeExec bootstrap，§7.4.2）：SystemExit
草稿內名稱（合成時未採用或改名；定稿刪除者）：FaultPoint RuntimeFacts AgentDiscoveryRecord TerminalEnvelope LoadLocationFacts ModelList
  RuntimeEpochInconsistent ExternalFilterConfigured（owner 裁決 2026-10-10 刪除）
既有 M1 型別與常數（本規格 additive 使用）：AgentModel Authorization Seq StageId JobRef BlockedResolved RunningJob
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
pub enum DispatchHoldReason { /* §4.4 */ }
pub enum DispatchOutcome { Dispatched, AlreadyDispatched, CapacityFull, StageOccupied, BudgetExhausted }
pub struct DispatchRecord { /* §4.11 */ }
pub struct DoctorEntry { /* §4.8 */ }
pub enum DoctorKind { /* §4.8 */ }
pub struct DoctorView { /* §4.8 */ }
pub struct ExecutedArtifact { /* §4.4 */ }
pub enum FailureMarker { /* §4.4 */ }
pub enum GateRunnerKind { CargoTest, WorktreeExec }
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
pub struct SkillFileFacts { /* §4.6 */ }
pub enum SkillInvalidReason { /* §4.6 */ }
pub struct SkillStatusView { /* §4.8 */ }
pub enum SkillSupport { MaterializedDirectory, Unsupported, Unknown }
pub struct SlotUsage { /* §4.4 */ }
pub struct StatusView { /* §4.8 */ }
pub struct SubmitRecord { /* §4.8 */ }
pub struct TerminalRecord { /* §4.3 */ }
pub struct TickStatsView { /* §4.8 */ }
pub struct TrackedFileBaseline { /* §4.3 */ }
pub struct WorkspaceCheckFacts { /* §4.3 */ }
```

純函式一覽（不進白名單，列供 WP 對照）：`harness_table_free_commands_valid`（§8.2 靜態檢查）、`c5_model_matches`（§7.5 全等或別名）、`availability_inputs`、`merge_discovery`、`merge_quota_observation`、`effective_availability`、`observation_valid_until`、`inspect_outcome`、`rediscover_decision`、`runtime_instance_for`、`classify_failure`、`actual_build_from_location`、`path_within`、`gate_verdict_from_exit`、`workspace_violation`、`job_result_from_terminal`、`harvest_acceptance`、`launch_recheck_for`、`quota_after_job`、`cancel_targets`、`dispatch_capacity_ok`、`launch_capacity_ok`、`stage_dispatch_holds`、`reconcile_pending_ready`、`capacity_neutral_facts`、`ready_binding_eq`、`skill_invalid_text`、`skill_content_digest`、`validate_skill_directory`、`worktree_condition_with_exit`、`stage_required_skill_digests_with_adopted`、`derived_view_for`、`notification_event_id`、`events_page_is_gapless`、`decision_for_answer`、`validate_submit`。

---

## 5. SQLite schema migration 0004

### 5.0 原則與 runner
- **append-only、零重建**：0004 只用 `ALTER TABLE … ADD COLUMN`（nullable、無 DEFAULT 或常數 DEFAULT，可帶 CHECK）、新表、`BEFORE INSERT`／`BEFORE UPDATE OF` trigger，以及一個 insert-guard trigger 的 DROP＋重建（只換 trigger 定義，不碰表）。不重建任何表——特別是 `notifications`（AUTOINCREMENT；重建會重置 `sqlite_sequence` 而破壞 cursor 單調）。runner（`crates/thala-store/src/migrate.rs:25–70`）照舊在交易外關 FK、`BEGIN IMMEDIATE`、逐版本執行、每版後 `foreign_key_check` 必空、整批單一交易。
- **編號**：`0004_m3.sql` 為 M2 合併後的下一號；若 M2 收尾另增 migration，順延並同步改本節與 §12 測試名。
- **登錄**：每個新表加入 `schema::TABLES`（25 → 34：九張新表，含 astra r1-16 的 `worktree_cleanup_failures` 與 m3-wp4-r1-rulings 的 `scan_freshness`）；每個新 trigger 加入 `schema::TRIGGERS`，且依性質加入 `IMMUTABLE_TRIGGERS`（UPDATE／DELETE 守護）或 `INSERT_GUARD_TRIGGERS`，並在 `crates/thala-store/tests/immutability.rs` 的 `CASES` 補 setup／action／needle（needle 逐字取自 RAISE 文字）。
- **既有測試同步**（M2 既有檔，§13.2 第 3 項授權）：`empty_database_migrates_to_user_version_3` → `_4`；`migrate_is_idempotent_on_already_migrated_database`（3→4）；`shipped_migration_list_is_exactly_0001_0002_0003` → `…_0004`；`v1_database_migrates_to_v2_preserving_rows`（user_version 與 TRIGGERS 集合）；`broken_0004_migration_fails_and_leaves_version_3` → `broken_0005_migration_fails_and_leaves_version_4`；`table_names_equal_schema_tables_constant` 的 `TABLES.len()` 25 → 33。新增 `v3_database_migrates_to_v4_preserving_rows`（以 0001～0003 建庫、含 notifications 與 decisions 舊列，migrate 後逐表 count 與逐列 digest 相等、新欄為 NULL）。

### 5.1 新欄位（ADD COLUMN）

| 表 | 欄 | 型別 | 寫入者／理由（fixture） |
|---|---|---|---|
| notifications | `event_id` | TEXT（新列必填，由 trigger 強制；`CREATE UNIQUE INDEX notifications_event_id_unique ON notifications(event_id) WHERE event_id IS NOT NULL`） | 全部 outbox 寫入；L1424；F-E4 consumer 去重；撞號即交易失敗（`s15_notification_event_id_unique_across_transactions`） |
| notifications | `created_at_core` | INTEGER（unix 秒） | 同上；L1424；diagnostic |
| decisions | `origin` | TEXT（NULL＝M2 既有列） | Core 寫 `core`、CLI 寫 `main_agent_cli`；`manual_recovery` 值保留供 M5 介入分類（M3 的 doctor 不寫 decision，人工確認退出路徑已刪，astra threat-A）；Q-23；`decisions_immutable` 整列 trigger 自動凍結新欄 |
| job_results | `isolation` | `TEXT CHECK (isolation IS NULL OR isolation IN ('uid_separated','same_uid_opt_in'))`（NULL＝M2 既有列） | `harvest_job_result`；B-U 稽核 |
| jobs | `launched_unix` | INTEGER（Ready 時 NULL） | `launch_job`；Core 逾時判定（L1336） |
| jobs | `launch_pending_seq` | INTEGER（NULL＝未登記 launch 中；由 trigger `jobs_launch_pending_only_while_ready` 約束：只在 state='ready' 時可改，設定另須 is_current=1） | daemon：spawn 前 `begin_launch` 設、`AbandonUnlaunched` 後 `clear_launch_pending` 清；Launched 後保留不改。spawn 後、Launched 前的 stage 佔用事實（astra threat-A 1；F-L16） |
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

-- process tree 已退出的確認（只有 daemon 寫：PID＋start time＋nonce＋tree 已空；astra threat-A 刪除 manual_recovery 列，Q-41）；
-- worktree 條件 (1) 的 live 來源（worktree_condition_with_exit）
CREATE TABLE process_tree_exits (
  job_id      TEXT NOT NULL,
  attempt     INTEGER NOT NULL,
  -- 必須等於該 job launch 時寫入 jobs.runtime_instance_id 的值（insert guard 比對；runtime_instance_changed 列亦記舊 instance）
  runtime_instance_id TEXT NOT NULL,
  origin      TEXT NOT NULL CHECK (origin = 'daemon'),
  -- 'tree_exited'（同 instance，PID＋start time＋nonce＋tree 已空）或 'runtime_instance_changed'
  -- （instance 不同且 probe 確認舊 process 不在＝ConfirmedAbsent；Core 據以決定下一 attempt 的 generation，§7.2.1）
  reason      TEXT NOT NULL CHECK (reason IN ('tree_exited','runtime_instance_changed')),
  observed_seq INTEGER NOT NULL,
  PRIMARY KEY (job_id, attempt),
  FOREIGN KEY (job_id, attempt) REFERENCES jobs(job_id, attempt)
);
CREATE TRIGGER process_tree_exits_immutable BEFORE UPDATE ON process_tree_exits
BEGIN SELECT RAISE(ABORT, 'C8: process tree 退出紀錄不可改寫'); END;
CREATE TRIGGER process_tree_exits_no_delete BEFORE DELETE ON process_tree_exits
BEGIN SELECT RAISE(ABORT, 'C8: process tree 退出紀錄不可刪除'); END;
CREATE TRIGGER process_tree_exits_requires_launched BEFORE INSERT ON process_tree_exits
WHEN NOT EXISTS (SELECT 1 FROM jobs WHERE job_id = NEW.job_id AND attempt = NEW.attempt
                 AND runtime_instance_id IS NOT NULL
                 AND runtime_instance_id = NEW.runtime_instance_id)
BEGIN SELECT RAISE(ABORT, 'C8: 未 launch 或 runtime instance 不符的 job 不能有退出紀錄'); END;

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

-- 投影快取（G1；Core upsert；可整表刪除、可覆寫——不是 authority，無 immutable trigger；astra r1-Y3 縮減欄位）
CREATE TABLE derived_views (
  claim_id        TEXT PRIMARY KEY REFERENCES claims(claim_id),
  facts_seq       INTEGER NOT NULL,  -- 粗略鮮度提示（view_stale），不作准入依據
  view_json       TEXT NOT NULL,     -- DerivedViewRecord canonical JSON（下一步／問題／進度）
  rendered_digest TEXT NOT NULL,     -- Digest::of(rendered)，判定 next_step_changed
  derived_unix    INTEGER NOT NULL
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

-- worktree 實體刪除失敗的清理觀測（astra r1-16）：不改 M2 WorktreeEvent 狀態機——Deleted 事件即 durable 刪除意圖，
-- `git worktree remove` 失敗只記於此表（每次嘗試一列），daemon 下一輪與重啟後依 §10.3 第 3 步重試
CREATE TABLE worktree_cleanup_failures (
  worktree_id   TEXT NOT NULL REFERENCES worktrees(worktree_id),
  attempt_no    INTEGER NOT NULL CHECK (attempt_no >= 1),
  reason        TEXT NOT NULL CHECK (length(reason) > 0),
  observed_seq  INTEGER NOT NULL,
  PRIMARY KEY (worktree_id, attempt_no)
);
CREATE TRIGGER worktree_cleanup_failures_requires_deleted BEFORE INSERT ON worktree_cleanup_failures
WHEN NOT EXISTS (SELECT 1 FROM worktrees WHERE worktree_id = NEW.worktree_id AND deleted_seq IS NOT NULL)
BEGIN SELECT RAISE(ABORT, 'S8: 只有已記 deleted 的 worktree 才有實體刪除失敗紀錄'); END;
```

`process_tree_exits` 的定稿規則（astra threat-A 10；已合併的 0004 由 WP4 在 M3 出貨前直接修正，§14.6 `m3-threat-a2-0004`）：reason 必填且只有 daemon 兩值、origin 只有 `daemon`、insert guard 比對 `jobs.runtime_instance_id = NEW.runtime_instance_id`——退出列是解除派工禁止（§6.7.2）、收取（§7.1 第 8 步）與 worktree 條件 (1)（§10.2）的依據，錯誤 instance 或缺 reason 的列必須在 DDL 層就被拒絕。store 載入端（`load_process_tree_exits`、`load_claim_facts_with_runtime`）另驗每列的 job 已 launch、instance 與 jobs 列一致、reason 在值域內，不一致 → `Err(InvalidData)`（該 claim 依 §7.1 第 3 步隔離，不中止整個 tick）。反例測試：`process_tree_exits_rejects_null_reason_foreign_instance_and_manual_origin`（直接 DDL：daemon 列 reason NULL、instance 與 jobs 列不符、origin `manual_recovery` 三案皆被拒）、`load_process_tree_exits_rejects_inconsistent_rows`（測試資料庫以 `PRAGMA ignore_check_constraints=ON` 並暫時 DROP insert guard 植入不一致列，模擬舊版或手改的資料庫；載入回 `InvalidData`）。

`job_cancel_requests`、`process_tree_exits`、`answer_requests`、`isolated_snapshots` 不是 workflow 狀態，而是 daemon／Core／CLI 之間的 durable 事實；`derived_views`、`launch_refusals`、`worktree_cleanup_failures` 是投影或觀測紀錄。皆不違反 L937「daemon 不保存 workflow」。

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

-- jobs：spawn 前登記的 launch 中（astra threat-A 1）只在 ready 時可改；設定（NULL→非 NULL）另須 is_current=1；launched 之後凍結
CREATE TRIGGER jobs_launch_pending_only_while_ready BEFORE UPDATE OF launch_pending_seq ON jobs
WHEN NEW.launch_pending_seq IS NOT OLD.launch_pending_seq AND (
     OLD.state <> 'ready'
  OR (OLD.launch_pending_seq IS NULL AND NEW.launch_pending_seq IS NOT NULL AND OLD.is_current <> 1))
BEGIN SELECT RAISE(ABORT, 'C8: launch 中登記只能在 ready 時改且只能登記 current 列'); END;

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

注意：`notifications_kind_known` 改變了既有 `insert_notification`（不帶 event_id）的行為 → 該 trigger 與既有呼叫者改寫（`classify_worktree_directory`，`write.rs:574–591`，改走 `insert_notification_tx`）、全部 producer，以及 `notifications_are_hints.rs` 等以舊 kind（如 `'changed'`）或不帶 event_id 寫入的測試輸入修補，**同屬 WP4 一個可驗收工作包**（astra r1-15；WP2 的 0004 先不含此 trigger，WP4 在同一 migration 檔追加；只補輸入，不改期望）。

### 5.4 store 行為與寫入者分工（write.rs／facts.rs；G17）

| 寫入者 | 入口（全部自開 `BEGIN IMMEDIATE`、同交易寫 outbox hint；交易內不得做 process／git I/O） |
|---|---|
| daemon（runtime 事實） | `record_runtime_instance`、`begin_launch`、`clear_launch_pending`（spawn 前登記／解除 launch 中，astra threat-A 1）、`launch_job`（含競態時同交易寫一列取消要求，見下表）、`record_process_tree_exit`（只有 daemon 寫）、`insert_snapshot_if_changed`（只限 agent_capability／quota）、`record_launch_refusals`、`insert_worktree_intent`、`append_worktree_event`、`classify_worktree_directory`、`record_worktree_cleanup_failed` |
| Core（authority） | GitTargetTip（目標分支 tip，每 tick 以 live 觀測同步；`insert_snapshot_if_changed` 的去重鍵為 (repo, branch)，見 §14.6 m3-e4-prep-rulings (c)；已接受風險：不比對 `claim.repo`，daemon 只服務 `repo_dir`，多 repo 列 M4）、`dispatch_job`、`supersede_ready_job`、`harvest_job_result`、`request_job_cancel`（origin `core`）、`persist_derived_view`、`apply_answer_request`、`isolate_snapshot`、`insert_git_operation`／`record_git_operation_result`（對成功的 `CreateCandidateRef` 同交易插入 `candidate_refs`，§7.10；§14.6 m3-wp10-r7 (a)）、`close_claim`、`insert_gate`、`adopt_plan`、`insert_snapshot_if_changed`（skill_list 掃描，§9.1；真實 job 回寫，§8.5）、`insert_decision`（planner 採納與 CandidateNotRetained 決策）、`insert_plan`、`insert_candidate_ref`（§14.6 m3-wp10-r10-rulings (a) 補登）；以上 Core 欄補列依 m3-wp10-r14-rulings |
| CLI（主 agent 入口） | `submit_claim`、`request_answer`、`cancel_claim`、`insert_spec`／`insert_authorization_version`（修訂）、`insert_snapshot_if_changed`（僅 `thala refresh`：agent_capability／quota／skill_list，§8.7、§9.1） |
| monitor（唯讀） | `open_read_only`、`load_derived_view(s)`、`events_after`、`load_runtime_status`、`load_doctor_facts`、`load_claim_facts`（Inspect 用）、`load_launchable_jobs`／`load_launch_refusals`（status 的 pending launch 與拒絕理由）、`load_pending_answer_requests` |

lint `daemon_calls_only_runtime_writer_entry_points`（`src/{launch,rediscover,cancel,worktree,skills,agents}/…` 只得呼叫 daemon 欄的寫入口）、`core_and_cli_do_not_call_runtime_writer_entry_points`（`core_loop.rs`、`harvest.rs`、`cli.rs` 不得呼叫 `launch_job`、`record_runtime_instance`、`begin_launch`、`clear_launch_pending`、`record_process_tree_exit`；astra threat-A 刪除 CLI 的人工退出列寫入）。

| 入口 | 交易內容 | 冪等／拒絕規則 | 倒推 fixture |
|---|---|---|---|
| `record_runtime_instance(conn, source, epoch, now)` | 讀最新列 → `runtime_instance_for` → 若新建則 INSERT＋hint `runtime_instance_changed` | 同 (source, epoch) 回既有 id（不寫）；**呼叫前置**：daemon 已確認前一 instance 的全部 launched 未收取 job 為 Exited／ForeignProcess（tree 0）並已寫 `process_tree_exits(reason='runtime_instance_changed')`，否則不得呼叫（§6.8 閘門；store 另以「存在其他 instance 的 launched 未收取 job 且無 exit 列 → Err」雙重防線） | F-C8-B1、F-C8-C1、F-RI1、F-RI4 |
| `dispatch_job(conn, &DispatchRecord, worktree_capacity, now)`（`worktree_capacity` 由 Core 以 `DaemonConfig.worktree_capacity` 傳入，store 不寫死預設；§14.6 m3-wp4-r1-rulings；容量上限取該 claim **最新**授權版本——未採納的收緊版亦然，與 `begin_launch` 及推導一致） | 交易內 `load_slot_usage` → `dispatch_capacity_ok`：加入本列後 pending Ready＋launched ≤ 該 claim 授權的 `max_concurrent_jobs_global`、該 harness 同計 ≤ `max_concurrent_jobs_per_subscription`（gate job 不計逐訂閱）、需要 worktree 的 job 另驗 live＋預留 worktree＋1 ≤ `worktree_capacity`（astra r2-7）；另重驗同 (claim, stage) 無其他「可能仍有 process 而未機械確認」的列（`state='ready' AND launch_pending_seq IS NOT NULL`，或 `state='launched' AND terminal_collected=0` 且無 `process_tree_exits` 列；不論 current；astra threat-A 1）；成立 → `insert_job`＋`Estimate`＋`Reserve` 帳（皆以 M1 `ledger_apply` 驗證）＋hint `job_dispatched` | 同 (job, attempt) 且綁定逐欄相等 → `AlreadyDispatched`（不報錯、不寫第二筆帳）；綁定不同 → Err；容量不足 → `CapacityFull`；同 stage 佔用 → `StageOccupied`（兩者皆不寫任何列，下一 tick 重推導；後者比 facts 的 `stage_dispatch_holds` 保守：wrapper 已寫 terminal 而尚未收取時也擋，最多延遲一個 tick） | F-L5、F-L6、F-CAP2、F-L16、`dispatch_job_refuses_while_same_stage_process_unconfirmed`、`ledger_chain_dispatch_supersede_close_pass_ledger_apply` |
| `supersede_ready_job(conn, job_ref, now)` | 驗 `state='ready' AND is_current=1`；`UPDATE jobs SET is_current=0`；reservation 仍 open（最後一筆為 Reserve）時依 M1 狀態鏈寫 `Bind(job_ref)` → `Settle(amount 0, settlement_key "{job}:{attempt}:superseded")` → `Release(餘額全數)`；hint `next_step_changed` | 已非 current → no-op | F-L7、`supersede_ready_job_ledger_sequence_passes_ledger_apply` |
| `launch_job(conn, job_ref, envelope, launched_unix)` | Ready→Launched、寫 runtime 五欄與 `launched_unix`、hint `job_launched`；交易內重驗 `is_current=1 ∧ claim 未結案 ∧ reservation open`：全部成立 → 寫 `Bind` 帳；任一不成立 → **仍照實寫 runtime 欄**（process 確實在跑）、**不寫 Bind**，並同交易 INSERT 一列 `job_cancel_requests`（claim 已結案 → `claim_rejected`，否則 `stale_attempt`；origin `core`，detail「launch 與取消競態」） | 已 Launched 且 envelope 相同 → no-op（Adopt 重放）；不同 → trigger 擋 | F-L3、F-L4、`launch_after_supersede_does_not_bind_released_reservation`、`wp9_gap_05_launch_racing_cancel_is_cancelled_and_cleaned` |
| `harvest_job_result(conn, &HarvestRecord, now)` | 驗 job `state='launched' AND terminal_collected=0`（**不論 claim 是否已結案**）；`harvest_acceptance`；INSERT job_results（含 `isolation`）；`Terminal{collected:true}`；（若有）candidate insert／accept、evidence insert＋完整 admission（m2-adv-01／02／03）；reservation 仍 open（最後一筆為 Bind／Usage）時 `Settle`（settlement_key `"{job}:{attempt}:terminal"`）＋`Release`，已收帳則不寫帳；（若有）Quota snapshot；hint `job_terminal_collected` | 已 collected → `AlreadyCollected`（不寫任何列）；`result_seq` 由 store 交易內發號，呼叫端值忽略 | F-K6、F-C8-A1、F-H3 |
| `begin_launch(conn, job_ref, isolation) -> bool`（daemon；§6.3 第 4e 步，spawn 前） | 交易內重驗 `state='ready' AND is_current=1`、claim 未結案、（`isolation == SameUidOptIn` 時）最新授權 `same_uid_opt_in`：全部成立 → `UPDATE jobs SET launch_pending_seq = <本交易 seq>` 回 true；任一不成立 → 不寫、回 false（daemon 中止本次準備，runtime 目錄依恢復表回收） | 已設（同 attempt 前次準備殘留）→ 覆寫為新 seq；Core 的 supersede／dispatch 與它同受 `BEGIN IMMEDIATE` 序列化，故「先 supersede 則不 spawn」「先登記則同 stage 不重派」二擇一（astra threat-A 1、9） | F-L16、F-L17 |
| `clear_launch_pending(conn, job_ref)`（daemon） | `state='ready'` 時 `UPDATE jobs SET launch_pending_seq = NULL`；只在 `AbandonUnlaunched` 已把 runtime 目錄搬走（確認未 spawn 或 wrapper 確認不在）後呼叫 | 已為 NULL → no-op；非 ready → trigger 擋 | F-L12、F-L16 |
| `record_process_tree_exit(conn, job_ref, instance, reason)` | INSERT process_tree_exits（origin 恆 `daemon`；reason ∈ {`tree_exited`, `runtime_instance_changed`}；instance 必須等於該 job launch 時的 `jobs.runtime_instance_id`，DDL guard 同驗；astra threat-A 刪除 `manual_recovery`）＋hint `next_step_changed` | 已存在 → no-op | K6、F-C8-B2、`process_tree_exits_rejects_null_reason_foreign_instance_and_manual_origin` |
| `request_job_cancel(conn, &CancelIntent)` | INSERT job_cancel_requests；reason ≠ `timeout` 時 `UPDATE jobs SET is_current=0`；hint `job_cancel_requested` | 已存在 → 不改寫既有取消列（保留第一個 reason）；但新 reason ≠ `timeout` 且 job 仍 current 時，同交易仍 `UPDATE jobs SET is_current=0`（先 Timeout 後授權收緊、結案或 StaleAttempt 的順序不得讓 job 保持 current；§14.6 m3-wp4-r4-rulings） | F-CLI4 |
| `close_claim`（既有，追加行為） | 任何結案（Reject 與 Done）同交易：每個 current Ready 列依 `supersede_ready_job` 規則收帳；待處理的 answer_requests 寫 outcome `claim_closed`；hint `claim_closed`。Reject 另對該 claim **每個未收取的 launched job（不論 current）**寫 `ClaimRejected` 取消要求（origin 取 decision 的 origin；已有取消要求者冪等）；Done 時若仍有未收取的 launched job，防禦性寫 `StaleAttempt` 取消要求（§14.6 m3-wp4-r2-rulings） | — | F-CLI4、`ledger_chain_dispatch_supersede_close_pass_ledger_apply` |
| `record_launch_refusals(conn, job_ref, refusals)` | upsert launch_refusals；內容與既有列相同 → 不寫、不發 hint；不同 → 寫並發 hint `launch_refused` | — | F-L0、F-L8 |
| `record_worktree_cleanup_failed(conn, worktree_id, reason)` | INSERT worktree_cleanup_failures（attempt_no＝既有最大＋1）＋hint `worktree_cleanup_failed`；不寫 `WorktreeEvent::CleanupFailed`（M2 狀態機只允許 Created 後、Deleted 前的 CleanupFailed，astra r1-16） | worktree 未記 deleted → trigger 擋 | F-W7 |
| `isolate_snapshot(conn, snapshot_id, reason)` | INSERT isolated_snapshots＋hint `snapshot_changed` | 已存在 → no-op | F-C6-3 |
| `request_answer(conn, &AnswerRequest)`（CLI） | INSERT answer_requests（outcome NULL）＋hint `answer_requested` | 同 request_id 已存在 → 回既有列 | F-CLI3 |
| `apply_answer_request(conn, request_id, step)`（Core；`step` 為 Core 本 tick 新鮮推導的 effective NextStep） | store 在同一交易內**自行判定** outcome（不由呼叫端傳入）：claim 已結案 → `claim_closed`；`projection::admit(step, Ok(AskMainAgent(question)))` 不通過（題目已不在新鮮推導中）→ `question_not_open`；否則 `decision_for_answer` → 套用得 `applied`（同交易經 `store::admit` 的同一路徑寫 decision，`decisions.origin` 取 request 的 origin，＋hint `decision_recorded`），不適用或不支援得對應 outcome；outcome 寫一次（§14.6 m3-wp4-r3-rulings） | 已處理 → no-op | F-CLI3 |
| `admit`（既有，追加行為） | 同交易寫 hint `decision_recorded`（有 decision 時） | — | F-E3 |
| `persist_derived_view(conn, &DerivedViewRecord)` | upsert derived_views；`rendered_digest` 與前一版不同才寫 hint `next_step_changed` | 回傳是否變更 | F-E8 |
| `insert_snapshot_if_changed(conn, kind, body, now)` | 同 kind（Quota 另以 (subscription, agent_model) 為鍵）最新一筆**未被隔離的** body digest 相同則不寫；寫入時 hint `snapshot_changed`；kind 為 skill_list 時不論是否寫入新 snapshot，同交易 upsert `scan_freshness(kind, observed_unix=now)`——`SkillStatusView.scanned_unix` 的來源（snapshot 列沒有牆鐘時間；§14.6 m3-wp4-r1-rulings） | — | F-S7 |
| `submit_claim`／`cancel_claim` | 見 §10.7 | — | F-CLI1、F-CLI4 |
| `load_slot_usage(conn)`（讀） | `SlotUsage` 分列（astra r2-7）：pending Ready（current Ready 列）、未收取 launched（`state='launched' AND terminal_collected=0`，不論 current；尚未確認退出者仍計），各依 `agent_harness` 分組；live worktree 數沿 M2 查詢；worktree 預留＝需要 worktree 而尚無 Created 事件的 current Ready 列 | — | F-CAP1、F-CAP2、F-CAP3 |
| `load_uncollected_launched_jobs(conn)`（讀） | `state='launched' AND terminal_collected=0`，**不以 claim 是否結案過濾**（daemon 取消消費、rediscover、Core harvest 與 worktree 清理共用） | — | `wp9_gap_05_launch_racing_cancel_is_cancelled_and_cleaned` |
| `events_after(conn, after, limit)` | 讀：`notification_seq > after ORDER BY notification_seq LIMIT ?`；after < 最舊列 − 1 → `CursorExpired` | — | F-E1 |
| `load_claim_facts_with_runtime(conn, claim, instance, now)` | 同 `load_claim_facts`，另填 `current_runtime_instance_id = instance`、`exited_process_trees`（只採 job 已 launch、instance 一致、reason 在值域內的退出列；不一致 → `Err(InvalidData)`，astra threat-A 10）、`launch_pending_jobs`（`state='ready' AND launch_pending_seq IS NOT NULL`，不論 current）、`adopted_skill_list`（以 `plan.skill_list_digest` 經 `load_skill_list_by_digest` 回查）；`resources.running_jobs_global`／`running_jobs_per_subscription` 改以 `load_slot_usage` 計（含其他 claim 的 current Ready 與未收取的 launched，**不含本 claim 自己的 current Ready 列**——它們由 `reconcile_pending_ready` 處置，計入會使推導改出 Waiting 而誤 supersede；本 claim 多 stage 同時派工的超額由 `dispatch_job` 交易內檢查擋下，astra r1-12）；Quota snapshot 經 `effective_availability(stored, now)`（到期失敗觀測視為未知）；跳過 isolated_snapshots 中的列（同 kind／鍵改用前一筆有效列，無則視同 unknown）；遇到尚未隔離的不可解析 snapshot → `Err(InvalidData)` 並帶出 snapshot_id，供 Core `isolate_snapshot` 後重試（§11.5） | instance 空字串 → Err（production 入口不得給空值） | K6、m3-todo-03、F-C6-3 |
| `load_launchable_jobs(conn)` | 讀：`state='ready' AND is_current=1` | — | daemon launch 迴圈 |

- 人工確認 process 不在的介入紀錄已隨 `--accept-overlap-risk` 刪除（astra threat-A，Q-41）：`process_tree_exits` 只記 daemon 的機械退出確認；M1 `DecisionKind` 不新增變體；M5 介入量測讀 `decisions.origin` 與 `job_cancel_requests.origin`（`thala doctor --confirm-absent` 只做機械重查、不寫任何紀錄，§6.7.2）（Q-23）。
- `load_claim_facts`（既有）不變：仍回空字串 instance，`store_does_not_infer_current_runtime_instance_from_historical_jobs` 仍成立。
- `pending_results` 維持全量（domain reconcile 冪等）；「已收取」由 `jobs.terminal_collected` 表達。
- `persist_derived_view`、`insert_notification_tx`、`record_launch_refusals` 不前進 facts 序號（它們不是 facts）；`request_answer`／`apply_answer_request` 的 answer_requests 也不屬 facts（decision 寫入才前進）。
- ledger 全部寫入（dispatch、supersede、launch、harvest、close）都以 M1 `ledger_apply` 驗證；store 測試 `ledger_chain_dispatch_supersede_close_pass_ledger_apply` 對「dispatch → supersede」「dispatch → launch → harvest」「dispatch → close（cancel）」「dispatch → supersede → 競態 launch → harvest」四條鏈逐筆以 `ledger_apply` 重放皆 Ok。
- 雙寫者：Core 與 daemon（與短命 CLI）都只經 `BEGIN IMMEDIATE` 寫；`busy_timeout=5000`（單次等待）；store 的 `BEGIN IMMEDIATE` 重試採無進度期限：以 `PRAGMA data_version` 觀察其他連線的提交，有提交即順延；連續 120 秒無任何提交才回 BUSY，另設總上限 600 秒；嚴重鎖競爭時 tick 可能延後（已知限制；§14.6 m3-wp10-int (a)、m3-wp10-r7 (g)）；monitor 只開唯讀連線（`PRAGMA query_only=1`）。壓力測試 `s5_dual_writer_stress_no_busy_error`（daemon 入口與 Core 入口各 1000 筆交易交錯，無 `SQLITE_BUSY` 外漏、無遺失）。

### 5.5 load-or-create 與 C8 的 SQL 證明
- C8-A：Core 被殺時，任何交易不是全提交就是全回滾；Core 重啟後 `launched AND terminal_collected=0` 的 job 照常被收取（reattach＝續收），runtime 五欄與 generation 由 trigger 擋改寫。
- C8-B：daemon 被殺重啟 → `record_runtime_instance` 同 (source, epoch) 回同 id → `liveness` 對仍在跑的 job 回 `Unknown`（同 instance）→ `rediscover_decision` 依 inspect 決定 Reattach，不產生 ConfirmedAbsent。
- C8-C（M4 規則保留；定稿加閘門，§0.5-19）：epoch 不同 → daemon 先 probe 前一 instance 的全部 launched 未收取 job：全部 Exited／ForeignProcess（tree 0）→ 逐一寫 `process_tree_exits(reason='runtime_instance_changed')` → 才寫新 id → `liveness` 回 `Impossible(DifferentRuntimeInstance)` → ConfirmedAbsent；任一 Alive／Unreadable → 不寫新 id（Core 繼續以舊 id 推導、舊 job 照常 Reattach／KeepForDoctor）、daemon 不 launch、doctor `JobUndetermined`（detail「runtime epoch 改變但舊 job 未確認結束」）。

### 5.6 fixture 專用入口 cfg gate（m3-todo-01、m2-adv-03、m2-adv-18）
- `thala-store/Cargo.toml`：`[features] fixtures = []`。
- **五個**入口 `insert_snapshot_without_sequence_advance`、`advance_sequence_to`、`insert_evidence_pending`、`insert_evidence_fixture_accepted`、`accept_evidence_g1_at_seq`（`write.rs:371/380/1177/1201/1287`，2026-10-10 grep；M2 合併後重新 grep）改 `#[cfg(feature = "fixtures")]`，移除 `#[doc(hidden)]`。`insert_evidence_fixture_accepted` 由 m2-adv-18 新增（m2 §13.8 L1766、§13.5 m3-todo-01 L1691），直接以 accepted evidence 寫入、繞過正式 admission，必須一起 gate（astra r1-14）。
- `crates/thala-testkit/Cargo.toml`：`thala-store = { path = …, features = ["fixtures"] }`。cargo feature unification 會讓 workspace 測試時 store 帶 fixtures；故另加 lint `fixture_only_entrypoints_not_called_outside_fixture_writer`：除 `crates/thala-testkit/src/fixture_writer.rs`、`crates/thala-store/src/write.rs` 定義處與各 crate `tests/` 外，原始碼不得出現五個函式名（`crates/thala-daemon/src/**` 必掃）。
- production API 缺席檢查：`cargo tree -p thala-daemon -e normal,features` 輸出不得含 `thala-store feature "fixtures"`（CI 步驟；只看 normal 依賴），使五個入口在 production build 的 `thala-store` API 中不存在。

---

## 6. daemon／job contract

本章每節先列 fixture（輸入／期望／反例／平台／重啟者），再列滿足它所需的契約。fixture 編號在 §12.2 有完整索引。

### 6.1 daemon 職責與雙平台 shell（L937、L915、L1150）
- daemon 只做：啟動並監督 Core；以指定 UID 啟動 job；process／session identity；inspect；cancel；logs（落檔，不經 pipe）；terminal harvest 的前置（rediscover 決定可收取，實際收取由 Core 交易完成）；job rediscovery；worktree 建立／清理（L2114）；skill materialization（掃描由 Core 在啟動時與形成新 ReadyJob 前執行，§9.1、§0.5-34）；免費 discover；唯讀 monitor。不保存 workflow、授權、選模、evidence validity、merge queue（L937）；不推導下一步；不決定派哪個 job。
- job 在 shell 內執行（L915）：Linux `bash --noprofile --norc -c <script> thala-job-<nonce>`（`$0` 帶 nonce，使 shell 本身也可被 nonce 掃描找到）；Windows `<pwsh> -NoLogo -NoProfile -NonInteractive -Command <script>`，pwsh 於 daemon 啟動時解析並驗版本 ≥ 7.4（§6.2.2；Q-26），寫入 `LaunchRecord.shell_program`。
- wrapper：`thala-daemon job-wrapper --launch <runtime_dir>/launch.json --thala-nonce=<nonce>`，以 **daemon 身分**執行（root 模式下為 root），是 shell 的 parent、session／Job Object 的 leader，Linux 另以 `prctl(PR_SET_CHILD_SUBREAPER)` 成為子孫的 subreaper（脫離的孫行程改掛到 wrapper 下、由 wrapper 回收）；負責寫 `runtime.json`、以 job UID 降權啟動 shell、把 stdout／stderr 的檔案 handle 直接交給 shell（不經 pipe，L956）、等待 tree 只剩自己、讀取 harness 輸出（`O_NOFOLLOW`＋擁有者驗證，§6.9.4）並呼叫 adapter `collect()`；gate job 改由 wrapper 內的受信任 gate runner 分兩階段以 job UID 建出並直接啟動候選產物（§7.4.2）；fork 降權為 Core UID 的子程序量測 build 位置／E7、重算 skills_after、原子寫 `terminal.json`（§6.2.1）。wrapper 保留的 root 只用於降權、kill 與寫 runtime 目錄（最小權限，§0.5-27）。

| fixture | 輸入 | 期望 | 反例（不得出現） | 平台 | 重啟者 |
|---|---|---|---|---|---|
| F-SH1 `s12_6_job_runs_in_platform_shell` | 同一 fake harness job 在兩平台 launch | Linux 子行程 argv[0] 為 bash 且 `$0` 含 nonce；Windows 為 `LaunchRecord.shell_program`（pwsh）；`jobs.shell` 欄與平台一致 | Linux 用 sh；Windows 用 cmd 或 powershell.exe 5.1 | 兩平台 | — |
| F-SH2 `s11_2_daemon_holds_no_workflow_state` | grep `crates/thala-daemon/src/{launch,rediscover,cancel,worktree}.rs` | 不 import `derive_next_step`、不寫 decisions／plans／evidence 表 | daemon 模組呼叫推導或寫 authority 表 | 共同（lint） | — |

#### 6.1.1 daemon 啟動序列（每一步都可被 kill；重啟後同序列冪等完成）
0. 單例：以 `create_new` 取得 `<state_dir>/daemon.lock`（pid＋start time＋nonce）；持有者存活 → 拒絕啟動（非零退出碼、stderr 理由）；已死 → 取代（`s11_2_second_daemon_refuses_to_start`）。取得 daemon.lock 之後、任何 runtime_root 掃描或 launch 之前，以 OS 檔案鎖取得 `<runtime_root>/runtime.lock` 並持有到程序結束（只持鎖不寫內容，Unix 開檔 `O_NOFOLLOW`，語意比照 daemon.lock）；取不到 → 拒絕啟動，stderr 寫明 runtime_root 已被另一個 daemon 使用。runtime_root 由單一 daemon 獨佔（§14.6 m3-wp7-r14）。
1. 讀 `DaemonConfig`（`--config` 或 `THALA_CONFIG`；缺 → 拒絕啟動，不猜預設路徑——只有 `skills_root`／`credential_source_home` 在設定檔省略時由 bin main 以 `$HOME` 展開，§9.1）。harness 命令表通過 §8.2 的靜態檢查才載入。
2. 信任模式判定（§6.9）：Linux 且 `geteuid()==0` 且 `persona_uids`／`core_uid` 齊全且 §6.9.4 的 `.git` 權限檢查通過 → `UidSeparated`；否則若 `same_uid_execution_enabled`（daemon 能力）→ `SameUidOptIn`（逐 claim 再看最新授權的 `same_uid_opt_in`，§6.9.2）；否則觀察模式（不 launch）。root 模式下驗 state db owner（B-2）。信任模式在 spawn Core 時以參數 `--isolation <uid_separated|same_uid_opt_in|observe>` 傳入（Core 無狀態，每次啟動重收；`cancel_targets` 與投影據此判定，astra threat-A 9）。
3. `open_path(state_db)` 並 migrate（root 模式先 `ensure_db_sidecar_ownership`）。
4. runtime instance：`RuntimeEpochPort::epoch()` → 與最新列比對；相同 → 沿用；不同 → 先完成 §6.8 閘門（probe 前一 instance 的 launched 未收取 job、寫 `runtime_instance_changed` 退出列）才 `record_runtime_instance`；閘門未通過 → 沿用舊 id、本次啟動不 launch（觀察模式＋doctor），每輪重試閘門。
5. job rediscovery：掃 `runtime_root/job-*` ∪ `load_uncollected_launched_jobs` ∪ Ready 列（§6.7）。沒有 jobs 列的 `job-*` 目錄（§14.6 m3-wp7-r12 (c)、m3-wp7-r13 (a)）：有 runtime.json 時，process 為 Alive／Unreadable → `KeepForDoctor`（不 kill），已死 → 搬隔離目錄並列入 `daemon-doctor.json`（不寫 SQLite）；沒有 runtime.json 但有 launch.json → 以其 nonce 掃描 wrapper，找到 process 或掃描失敗 → `KeepForDoctor`，確定沒有 → 搬隔離目錄；兩者皆無 → 搬隔離目錄（launch.json 先於 spawn 寫入，沒有它代表從未 spawn）。
6. worktree 對帳：§10.3。
7. 啟動盤點：把三 harness 的免費命令排入 discovery 工作（有限併發、各自 timeout；**不等待結果**即繼續下一步，§8.1）。skill 掃描不在 daemon（由 Core 與 `thala refresh --skills` 執行，§9.1）。
8. 開 monitor endpoint（§11.3）。
9. Core lifecycle：讀 `core.lock`／`core-runtime.json`，Core 存活 → 沿用（不 spawn 第二個）；否則 spawn（§6.7.1）。UID 分離模式下 `core.lock` 由 daemon 建立（或首次開啟）後，在同一個 file handle 上改為 Core UID 擁有、權限 0600，不得刪除後重建，Core 以讀寫開啟；`daemon.lock` 維持 daemon 擁有（§14.6 m3-wp7-r11 (b)）。
10. 原子寫 `<state_dir>/daemon-ready.json`（runtime instance id、daemon pid、start time、monitor endpoint、信任模式）＝就緒訊號。

#### 6.1.2 優雅關閉、就緒與 log（B-SD；供 M4 thala-init 接手）
- SIGTERM／SIGINT（Linux）、Ctrl+C／Ctrl+Break（Windows，`SetConsoleCtrlHandler`，unsafe 只在 `platform/windows.rs`）：(1) 停止 launch 迴圈與 worktree 建立；(2) monitor 停止接新連線、既有連線送完當前回覆後關閉；(3) 對 Core 送 SIGTERM（Windows：寫 `<state_dir>/core-stop` 旗標檔，Core 每 tick 檢查）——Core 完成當前交易後退出；(4) **不殺任何 job**（job 與 wrapper 不在 daemon 的 session，持續執行；重啟後重接）；(5) 刪 `daemon-ready.json`；(6) exit 0。第二次訊號 → 立即退出（同樣不殺 job）。
- 健康：`daemon-ready.json` 存在且 monitor `Status` 有回應；M4 thala-init 以此判 unhealthy（M3 只定契約）。
- log：daemon／Core 一律寫 stderr，每行 `<unix> <level> <訊息>`；`--log-file <path>` 另寫檔（M3 不輪替）；訊息只用統一名稱，路徑以相對 state dir／worktree root 表示（`s11_daemon_log_messages_use_unified_names`）。

| fixture | 輸入 | 期望 | 反例 | 平台 | 重啟者 |
|---|---|---|---|---|---|
| F-SD1 `linux_s11_2_daemon_sigterm_leaves_jobs_running`／Windows `windows_s11_2_daemon_ctrl_break_leaves_jobs_running`（共用 `s11_2_daemon_shutdown_leaves_jobs_running`） | 長 job 執行中對 daemon 送 SIGTERM（Windows：Ctrl+Break） | daemon exit 0；Core 結束；job 繼續並在 daemon 重啟後被收取一次；`daemon-ready.json` 已刪 | job 被殺；半寫交易 | 兩平台 | test harness |
| F-SD2 `s11_2_daemon_ready_file_after_startup` | 正常啟動 | 啟動序列全部完成後才出現 `daemon-ready.json`，內容與 runtime_instances 最新列一致 | 序列未完成就宣告就緒 | 兩平台 | — |
| F-SD3 `s11_2_second_daemon_refuses_to_start` | daemon 執行中再以同一設定啟動第二個 daemon；另一案：`daemon.lock` 持有者已死 | 第二個非零退出、不寫任何 SQLite 列、不 spawn；持有者已死時取代並正常啟動 | 兩個 daemon 同時 launch 同一 job | 兩平台 | — |

### 6.2 durable runtime envelope 五檔（L941–948、L1762–1771、L1078）

目錄：`<runtime_root>/job-<job_id>@<attempt>/`（§0.5-8；Q-32），owner＝daemon UID、group＝Core 的 group、mode 0750；檔案 0640。內含：
- `launch.json`（`LaunchRecord`，daemon 在 spawn 前最後一步原子寫；job UID 不可讀）
- `runtime.json`（`RuntimeRecord`，wrapper 第一個動作寫）
- `stdout.log`、`stderr.log`（wrapper 以特權開檔後把 handle 交給 shell；append 模式；job 只能透過繼承的 fd 寫，不能替換檔案）
- `terminal.json`（`TerminalRecord`，wrapper 最後一個動作寫）
- 另：`cancel.json`（daemon 送 signal 前寫，§6.10）、`prompt.md`（adapter 產生的輸入）、`baseline.json`（daemon 在 checkout 後、spawn 前寫的 `Vec<TrackedFileBaseline>`，§7.4.2）、`gate-build.jsonl`／`gate-artifacts.json`（gate runner 的 cargo 產物清單、產物 digest 與 WorktreeExec 的 package 載入位置紀錄，§7.4.2；`gate-build.jsonl` 由 cargo 經繼承的 fd 寫入，WorktreeExec 的觀測由 bootstrap 經 wrapper 開的專用管道交回，兩者最終紀錄都由 wrapper 寫——job 不開啟 runtime 目錄內任何路徑，astra threat-A 4）、`unregistered-worktrees.json`（daemon 在隔離未登記 worktree 前寫入執行中 builder job 的觀測，§10.4；astra threat-A 6）；`payload.json` 不在此（harness 寫在 job HOME，wrapper 讀取後 collect）。
- job HOME 另在 `<job_home_root>/<job_id>@<attempt>/`（owner＝job UID，0700；§9.4）——job 需要可寫的 HOME，因此與 runtime 目錄分開。materialized skills 在 `<skill_mount_root>/<job_id>@<attempt>/skills/`（job HOME 之外，§9.4）。

#### 6.2.1 wrapper 序列
1. 讀 `launch.json`、驗版本與 nonce（不符 → 寫 `terminal.json{failure_markers:{ConfigInvalid}}` 後結束）。
2. Windows：**第一個動作**以名稱 `OpenJobObjectW` 開啟 daemon 建立的 Job Object，`AssignProcessToJobObject(job, GetCurrentProcess())`（Windows 8 起支援巢狀 job）並自持 handle；失敗 → 寫 `terminal.json{ConfigInvalid}` 後結束、不 spawn shell（§6.6.2）。（§14.6 m3-wp3-spike：WP3 實測主方案的 reopen 條件未通過，實作採 §6.6.3 第一備援——handle 以可繼承旗標持有並由 shell 繼承，使 job 內 process 持有 handle、名稱隨 job 存續。）Linux：自身已於 `pre_exec` 成為 session／group leader，並呼叫 `prctl(PR_SET_CHILD_SUBREAPER, 1)`。
3. 讀自身 start time；寫 `runtime.json` 的暫存檔（`<name>.<pid>.<seq>.tmp`，§6.2 原子寫入規則）〔`CrashPoint::WrapperRuntimeTmpWritten`〕→ rename 為 `runtime.json`。〔`CrashPoint::WrapperAfterRuntimeJson`〕
4. 以 `OpenOptions::create(true).append(true)` 開 `stdout.log`／`stderr.log`。
5. spawn shell：cwd＝worktree（無則 job HOME）；env＝`launch.env`（`HOME`／`USERPROFILE` 指 job HOME、`PATH` 依 §7.4.2 組成、凡 `expected_build` 為 Some 的 job 強制 `CARGO_TARGET_DIR=<worktree>/target`、`PYTHONDONTWRITEBYTECODE=1`、`THALA_JOB`、`THALA_SKILLS_DIR`（＝`skill_mount`）；不繼承 daemon 其餘環境）；root 模式以 `CommandExt::uid/gid` 降為 job UID（子 shell 與 wrapper 同 session／同 Job Object）。harness 程序的 stdin 為 wrapper 以唯讀方式開啟的 `<runtime_dir>/prompt.md`（UID 分離模式下由 root wrapper 開檔、job 繼承該 handle，job 不需要 runtime 目錄的讀權限；prompt 不進 argv；§14.6 m3-wp8-r4-rulings (a)）。gate job 且 `runner` 為 Some 時，本步改由 gate runner 執行（§7.4.2）：build 階段（job UID）→ 等 tree 只剩 wrapper → 驗證並記產物 digest → run 階段直接啟動各產物（job UID）；兩階段的 stdout／stderr 同樣寫入 runtime 目錄的 log。
6. 等待 shell 結束；之後等待 tree（Linux：sid＝wrapper pid 的 session 成員＋經 subreaper 改掛到 wrapper 下的子孫；Windows：Job Object 成員）其餘成員退出至 `straggler_grace_secs`，逾時 TERM→KILL（除自己外）並計數 `stragglers_killed`（§6.2.3）；期間持續 `waitpid(-1, WNOHANG)` 回收 zombie。若 `cancel.json` 存在且原因為 `Timeout` → `timed_out = true`。
7. 讀 harness 輸出：`stdout.log`／`stderr.log`（runtime 目錄、root 擁有）照常讀，實際 model 只由 harness 原生協定輸出解析（identity_pointer，§7.5、§8.2；codex 的 rollout 檔經 `thread.started.thread_id` 連結，§14.6 m3-wp8-r1-rulings (a)）；`<job_home>/payload.json` 以 `openat(job_home_fd, "payload.json", O_RDONLY|O_NOFOLLOW)`＋`fstat` 驗「一般檔、owner＝job UID、大小 ≤ 4 MiB」後讀取（不符 → 視同無 payload、加 `OutputUnparseable` 標記）；再交 `AgentPort::collect`（gate job：不 collect，`observed_agent_model=None`、payload None）。Windows 以 `FILE_FLAG_OPEN_REPARSE_POINT` 開檔並拒絕 reparse point。
8. 量測（tree 已空後；fork 子程序並降權為 Core UID（UID 分離模式；同 UID 模式為同 UID），以 §6.9.4 的防護參數執行 git，結果經 pipe 交回 wrapper）：凡 `expected_build` 為 Some 的 job 的 `BuildLocationFacts`（§7.4.2；含與 `baseline.json` 的逐檔比對與 gate runner 的產物紀錄）；builder job 的 `WorkspaceCheckFacts`（§10.4）。所有 job 的 `skills_after`（§9.4；以 `O_NOFOLLOW` 全量列舉 `skill_mount`，遇 symlink、擁有者或執行位不符即記為不等）。
9. 原子寫 `terminal.json`（不含 MAC：UID 分離模式由 runtime 目錄權限保證寫入者，同 UID 模式不宣稱防偽，astra r1-Y2）。〔`CrashPoint::WrapperTerminalTmpWritten` 在 tmp 已寫、rename 前〕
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
| F-H1 `s11_5_terminal_json_half_write_is_never_read` | `CrashPoint::WrapperTerminalTmpWritten` abort | 目錄中只有 `terminal.json` 的暫存檔（`terminal.json.<pid>.<seq>.tmp`，§14.6 m3-wp7-r12 (a)）；rediscover 視為「無 terminal」→ Exited → `ExitedWithoutTerminal` → 合成 `ProcessCrash` | 讀到半檔 panic；把 tmp 當 terminal 收取 | 兩平台 | daemon |
| F-H2 `s11_5_corrupt_terminal_json_is_output_invalid` | 手寫壞 JSON／未知 `format_version` 的 `terminal.json` | `job_result_from_terminal` → `Failed(OutputInvalid)`；Core 不 panic；monitor 查詢正常 | harvest 迴圈 crash；整個 Core 退出 | 共同 | — |
| F-H3 `s11_5_harvest_twice_writes_once` | 同一 terminal 被兩個 Core 實例（先後）收取 | 第二次回 `AlreadyCollected`；`job_results` 一列；ledger 一筆 settle | 兩筆結果或兩筆 settle（L1162 冪等） | 共同 | Core |
| F-H4 `s11_5_runtime_json_half_write` | `CrashPoint::WrapperRuntimeTmpWritten`（tmp 已寫、rename 前）abort | 無 `runtime.json`；nonce 掃描 → 無 process → `AbandonUnlaunched`；目錄搬隔離目錄；job 仍 Ready、下一輪以新 nonce 重新 launch（runtime 目錄以 create_new 新建，§6.3） | 把半檔當 envelope；兩個活 process | 兩平台 | daemon |
| F-H5 `s11_5_logs_survive_launcher_death` | job 執行中 kill daemon；job 繼續輸出 | `stdout.log` 含 kill 前後全部輸出；daemon 重啟後不重開 log | SIGPIPE；log 截斷 | 兩平台 | daemon |
| F-T3 `c8_harvest_never_while_tree_alive` | fake harness 結束前 fork 一個 sleep 30 的背景子行程 | wrapper 等待寬限後 kill 子行程、`stragglers_killed=1` 再寫 terminal；在此之前 rediscover 恆為 `Reattach` | leader 退出即收取；背景行程殘留 | 兩平台 | — |
| F-PT5 `linux_s11_2_setpgid_child_keeps_tree_alive_and_is_killed` | fake harness 以 `timeout 30 sleep 30`（GNU timeout 預設 setpgid）啟動子孫後退出；另一案在 cancel 時仍存活 | 子孫結束或被殺之前不寫 terminal、不量測；cancel 後 session 內全部成員消失 | 以 pgrp 判空而提早收取；cancel 留下孤兒 | Linux | — |

原子寫入規則（wrapper 與 daemon 共用 `write_atomic(path, bytes)`）：寫同目錄的 `<name>.<pid>.<seq>.tmp`（每次寫入唯一；`<seq>` 為程序內單調計數，§14.6 m3-wp7-r12 (a)）→ `fsync(file)` → `rename` → Linux 另 `fsync(dir)`；Windows `MoveFileExW(MOVEFILE_REPLACE_EXISTING | MOVEFILE_WRITE_THROUGH)`。reader 只讀確切檔名，忽略 `*.tmp`；crash 留下的暫存檔 M3 不自動清除、也不被讀取（§14.6 m3-wp7-merge 後續 (2)）。

### 6.3 launch 序列與 launch 前重查（L964、L1066、L1138）

序列（每步之間都有 failpoint；F-L1～F-L5、F-L12）：
1. daemon 只在信任模式允許派工時（§6.9）、且 §6.8 閘門已通過時，自 `load_launchable_jobs` 取 Ready＋current 的 job；**排除**本輪 rediscover 結果為 `KeepForDoctor`、或 `AbandonUnlaunched` 尚未完成搬移的 job，以及 runtime 目錄已存在者（交給 rediscover 處置）。
2. 以 `load_claim_facts_with_runtime` 讀 facts，組 `launch_recheck_for(...)`（§4.4）；gate job 另驗 gate pin 仍在 `gates` 表；`launch_capacity_ok(load_slot_usage, …)`（§7.2.3；daemon 是唯一 launcher，launch 數只會因 daemon 自己增加，讀取即判定）不成立 → 本輪略過、不寫拒絕列。（astra r3-4 的 UID 獨佔窗口已依 owner 裁決 A 刪除，§1.0。）harness job：該 harness 的 Quota snapshot 早於 `launch_quota_max_age_secs` → 排入 discovery 工作重讀免費額度（§17.2 L1543「每次 launch 前重讀」），**本輪略過此 job**、其他 job 照常（不阻塞迴圈；重讀逾時則該欄記為不可讀 → AvailableQuotaUnknown，下一輪即可 launch，astra r1-17）。gate job 不重讀額度（Q-29）。
3. `may_launch()` Err → 不 launch；`record_launch_refusals(job_ref, refusals)`（durable upsert；內容變化才發 hint `launch_refused`；status 直接讀此表；Correctness 類失效由 §7.2.2 的 supersede 處理，ResourceRace 類下一輪重判，L1138）；不寫任何 job 狀態。
4. **launch 準備**（durable 意圖＝SQLite 的 Ready＋current 列；本步所有路徑皆由 `<job_id>@<attempt>` 確定性導出，恢復不需另寫意圖檔；astra r1-3）：
   4a. 以 `getrandom` 產 nonce（128 bit，hex）；以 **create_new／O_EXCL** 建 runtime 目錄（已存在 → 不 launch，交給 rediscover）。〔`CrashPoint::LaunchAfterRuntimeDirCreated`〕
   4b. 以 create_new 建 job HOME `<job_home_root>/<job_id>@<attempt>/`（已存在 → 視為前次準備殘留：本輪中止、交 rediscover 依恢復表回收）。〔`CrashPoint::LaunchAfterJobHomeCreated`〕
   4c. worktree 兩階段建立或沿用（§10.1；K1／K2 由 SQLite intent 補完，同 attempt 已 Created 者沿用）；`expected_build` 為 Some 的 job 於 checkout 後量測 fresh 並寫 `baseline.json`（§7.4.2）。外部 filter 不阻擋 launch（owner 裁決 A，§6.9.4 第 6 點）。
   4d. materialize skills 到 `skill_mount`（§9.4）。〔`CrashPoint::LaunchAfterSkillsMaterialized`〕
   4e. **spawn 前登記 launch 中**（astra threat-A 1）：`begin_launch(job_ref, isolation)`——`BEGIN IMMEDIATE` 交易內重驗 Ready＋current、claim 未結案、（同 UID 模式）最新授權 `same_uid_opt_in`，成立才設 `jobs.launch_pending_seq`；不成立 → 本次中止、不寫 launch.json（runtime 目錄依恢復表回收）。這是 Core 可讀的 durable stage 佔用事實：從此到「確認未 spawn（`AbandonUnlaunched` 後 `clear_launch_pending`）」或「轉 Launched 後機械確認退出」為止，同 stage 不得派新 attempt（`stage_dispatch_holds`＋`dispatch_job` 交易內重驗，§7.2.2）；Core 仍可 supersede 該列（不再 launch、合法收帳），但不能重派同 stage。〔`CrashPoint::LaunchAfterLaunchPendingRecorded`〕
   4f. **最後**原子寫 `launch.json`——它是「可能已 spawn」的檔案界線：之前任何一步 crash 都保證沒有 wrapper 在跑。〔`CrashPoint::LaunchAfterLaunchJson`〕
5. spawn wrapper（Linux：`pre_exec` 內 `setsid()`；wrapper 不降權）。Windows：daemon **先**建立具名 Job Object（名稱 `Local\thala-<runtime_instance_id>-<job_id>@<attempt>-<nonce>`，**不設** `JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE`、不允許 breakaway）並持有 handle，**再**以一般 `std::process::Command` spawn wrapper（不用 `CREATE_SUSPENDED`／`ResumeThread`：std 不公開主執行緒 handle，`ChildExt::main_thread_handle` 在 stable 仍為 unstable）；wrapper 的第一個動作是以名稱開啟並把自己 assign 進 Job Object（§6.2.1 第 2 步），因此 shell 與其子孫必在 job 內。daemon 在看到 `runtime.json`（或第 7 步逾時處置完成）後才關閉自己的 handle（避免 job 在 wrapper 開啟前因無 handle 而被銷毀）。〔`CrashPoint::LaunchAfterSpawn`〕
6. wrapper 寫 `runtime.json`。〔`CrashPoint::WrapperRuntimeTmpWritten`、`CrashPoint::WrapperAfterRuntimeJson`〕
7. daemon 等 `runtime.json`，並驗其 nonce 等於本次 `launch.json` 的 nonce（不符 → 視為舊 wrapper 殘留，不採用、進 doctor）；逾時 10 s → `LaunchError::RuntimeRecordTimeout`：**不 kill、不搬移目錄、不解除重派限制**（astra threat-A 12 統一語意：存活而延遲寫 runtime.json 的 wrapper 等待重接；逾時只觸發 `KeepForDoctor` 與派工禁止）——runtime 目錄保留即阻擋本 job 再 launch，`launch_pending` 維持同 stage 的派工禁止，之後由 rediscover 依表 6-2 處置（runtime.json 出現 → #5 Adopt；nonce 掃描找到 process 而仍無 runtime.json → #13 `KeepForDoctor`，繼續等待；nonce 掃描確認無 process → #14 `AbandonUnlaunched`；掃描失敗 → #15 `KeepForDoctor`），doctor `JobUndetermined`（astra r1-4）。只有明確的取消理由（該列已非 current：claim 結案或被 supersede）才由 daemon 以 nonce 身分終止這種卡住的 wrapper（§6.10），之後 nonce 掃描確認無 process → #14。〔`CrashPoint::LaunchAfterRuntimeObservedBeforeSqlite`〕
8. `launch_job(job_ref, envelope, launched_unix)`（交易內重驗 current／claim 未結案／reservation open，決定寫 Bind 或寫取消要求，§5.4）。〔`CrashPoint::LaunchAfterSqliteLaunch`〕

**launch 準備恢復表**（Ready 的 job；current 者恢復後可重新 launch，非 current 者只回收；daemon 啟動與每輪 rediscover 判定；「無 wrapper」由「launch.json 不存在」保證；凡判定為 `AbandonUnlaunched` 者，搬移完成後 `clear_launch_pending`）

| runtime 目錄 | job HOME | worktree（SQLite） | skill_mount | launch.json | 判定 | 動作 |
|---|---|---|---|---|---|---|
| 無 | 無 | 任意 | 無 | 無 | 一般 pending | `NoAction`，launch 迴圈從第 1 步開始 |
| 無 | 有（或 skill_mount 有） | 任意 | 任意 | 無 | 前次準備殘留（runtime 目錄已被搬走） | job HOME 與 skill_mount 搬隔離目錄後從第 1 步開始 |
| 無 | 任意 | 任意 | 任意 | 無 | `launch_pending_seq` 仍設（前次 `AbandonUnlaunched` 搬移後、清除前 crash；搬移前已確認無 process） | `clear_launch_pending`，之後依上兩列（astra threat-A 1） |
| 有 | 任意 | 任意 | 任意 | 無 | 準備中途 crash（未 spawn；含 `begin_launch` 已提交而 launch.json 未寫） | `AbandonUnlaunched`：runtime 目錄、job HOME、skill_mount 搬隔離目錄，之後 `clear_launch_pending`；worktree 依 SQLite intent 沿用（K1／K2 補完；未執行過任何 job process，下一次準備重新量測 fresh 與基準） |
| 有 | 任意 | 任意 | 任意 | 有 | 可能已 spawn | 依表 6-2（#5～#15） |

| fixture | 切點／輸入 | 期望 | 反例 | 平台 | 重啟者 |
|---|---|---|---|---|---|
| F-L0 `s11_7_launch_refused_when_any_recheck_fails` | 五個反例各一：job 非 current、授權收緊、agent 不合格、reservation 已 settle、skill 快取缺 | 無目錄、無 process、job 仍 Ready、`launch_refusals` 列恰為該項、hint `launch_refused`；同一理由連續兩輪只寫一次 | 任一失效仍 launch；每輪一筆 hint | 共同 | — |
| F-L10 `s11_7_keep_for_doctor_ready_job_not_relaunched` | Ready job 只有 launch.json、nonce 掃描找到 process（表 6-2 #13）；另一案 runtime 目錄已存在但判定不了 | 同一輪與之後各輪都不 launch、不覆寫 launch.json；doctor 列出 | 同 attempt 第二個 wrapper；launch.json 被覆寫 | 共同 | — |
| F-L1 `s11_7_crash_after_launch_json_relaunches_once` | `LaunchAfterLaunchJson` abort | 重啟後 nonce 掃描無 process → `AbandonUnlaunched` → 下一輪 launch 一次 | 永遠卡 Ready；同 job 兩個 process | 兩平台 | daemon |
| F-L2 `s11_7_crash_after_spawn_adopts_running_wrapper` | `LaunchAfterSpawn` abort（wrapper 已在跑、會自己寫 runtime.json） | 重啟後見 runtime.json＋Alive → `Adopt(envelope)` → `launch_job` 補寫；**不**重新 spawn；job 正常完成被收取一次 | 重新 spawn 第二個 wrapper | 兩平台 | daemon |
| F-L3 `s11_7_crash_after_runtime_json_before_sqlite` | `LaunchAfterRuntimeObservedBeforeSqlite`（daemon 已見 runtime.json、`launch_job` 前）abort | 同 F-L2：Adopt | job 被重派 | 兩平台 | daemon |
| F-L4 `s11_7_adopt_after_job_already_finished` | 同 F-L3，但 job 在 daemon 停機期間已結束、terminal.json 存在 | `Adopt` 後 Core 收取；`jobs` 依序 ready→launched→terminal（trigger 允許） | 直接 ready→terminal（trigger 擋）；結果遺失 | 共同 | daemon |
| F-L5 `s7_2_duplicate_dispatch_is_idempotent` | `CrashPoint::CoreDispatchAfterCommit`（dispatch 交易已提交、tick 未結束）abort；重啟後同一 ReadyJob 再推一次 | `reconcile_pending_ready` 得 keep_pending、不派新列；ledger 一筆 Reserve | 兩筆 jobs 列或兩筆 reserve | 共同 | Core |
| F-L12 `s11_7_crash_during_launch_preparation_resumes_or_reclaims` | 表驅動：`LaunchAfterRuntimeDirCreated`、`LaunchAfterJobHomeCreated`、`WorktreeAfterAdd`（K2）、`LaunchAfterSkillsMaterialized`、`LaunchAfterLaunchPendingRecorded`（astra threat-A 1）各 abort 一次；另一案以 fixture 直接建立「runtime 目錄已搬走而 `launch_pending_seq` 仍設」的狀態（模擬搬移後、清除前 crash） | 重啟後依恢復表回收（`AbandonUnlaunched`，`launch_pending_seq` 清除）並以新 nonce 完成一次 launch；每 attempt 恰一個 wrapper；無殘留 job HOME 使 create_new 失敗；job 不永久卡 Ready | 永久 Ready；job HOME 撞名；同 attempt 兩個 process | 兩平台 | daemon |
| F-L13 `s11_7_wrapper_delayed_runtime_json_is_adopted_not_relaunched` | fake wrapper 延遲 15 s 才寫 runtime.json（> 10 s 逾時），process 正常存活 | 逾時時 runtime 目錄不搬移、**不送任何 signal**（astra threat-A 12）；之後 rediscover 見 runtime.json＋Alive → `Adopt`；全程恰一個 wrapper（fake harness 執行計數＝1、daemon 的 spawn 次數＝1，**不重複 spawn**）、job 被收取一次；逾時期間同 stage 無新 jobs 列 | 逾時即 kill 或搬目錄後重新 launch → 兩個 process；第二次 spawn | 兩平台 | — |
| F-L14 `s11_7_runtime_json_timeout_with_unreadable_scan_keeps_for_doctor` | 逾時且注入 nonce 掃描回失敗（不可讀） | `KeepForDoctor`、doctor `JobUndetermined`；目錄保留；不重新 launch | 搬目錄、解除重派限制 | 共同（注入） | — |
| F-L15 `s11_7_runtime_json_timeout_never_kills_live_wrapper` | 逾時，nonce 掃描找到 wrapper 而它始終不寫 runtime.json（fake wrapper 卡住）：(a) job 仍 current；(b) 之後 `thala cancel` 結案；(c) 同 (b) 但注入 kill 失敗 | (a) 不 kill、`KeepForDoctor`、doctor `JobUndetermined`、目錄保留、不重新 launch、同 stage `ExitUnconfirmed`（`launch_pending`）；(b) 列已非 current → daemon 以 nonce 身分終止該 wrapper，下一輪 nonce 掃描確認無 process → `AbandonUnlaunched`＋`clear_launch_pending`，claim 清理照常；(c) 維持 `KeepForDoctor`、不搬目錄、派工禁止不解除 | 逾時即 kill 存活 wrapper；kill 失敗卻視為已清除而解除限制 | 共同（注入）＋Linux 真跑 | — |
| F-L16 `s11_7_spawned_before_launched_window_never_redispatches_stage`（astra threat-A 1） | `CrashPoint::LaunchAfterSpawn` abort（wrapper 已 spawn、尚未寫 Launched）；daemon 停機期間授權改選另一 agent＋model（綁定改變），Core 連跑 5 tick；fake wrapper 收到 TERM 後再延遲 5 s 才退出；之後重啟 daemon。另一案：daemon 不停機，以 failpoint 讓 `begin_launch` 提交於 Core 載入 facts 之後、Core 的 supersede＋dispatch 交易之前 | Core supersede 舊列（is_current=0、合法收帳），但同 stage `held`：無新 jobs 列、effective 下一步 `Waiting(RunningJob(舊列))`；第二案 `dispatch_job` 回 `StageOccupied`、不寫任何列；daemon 重啟後 `Adopt` → `launch_job` 寫 `stale_attempt` 取消要求（不寫 Bind）→ kill → 機械退出證據 → 收取（HistoryOnly）→ 下一 tick 才派新 attempt；全程同 stage 至多一個 process（process 重疊紀錄為空） | supersede 後立即派新 attempt；舊 process 延遲退出期間新 attempt 已 launch；`begin_launch` 在 supersede 之後仍成功 | 共同（注入）＋Linux 真跑 | daemon |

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

**實測結果**（§14.6 m3-wp3-spike）：第一條 `spike_windows_job_object_reopen_by_name_after_creator_exit` 未通過（windows-latest run 38037424668：建立者與 wrapper 退出後以名稱重開回 ERROR_FILE_NOT_FOUND），依 (b) 採第一備援；第一備援由 `m3-windows-job-fallback` 實作，經 windows-latest 驗證通過（run 38039298724：重開、wrapper 先被殺變體、全部結束後名稱消失皆綠；名稱消失檢查以輪詢判定）。WP6 依第一備援實作 wrapper（§6.2.1 第 2 步）。

| fixture | 輸入 | 期望 | 反例 | 平台 | 重啟者 |
|---|---|---|---|---|---|
| F-PT1 `linux_s11_2_process_group_kill_reaches_grandchildren` | fake harness 再 fork 兩層 sleep | `kill_tree` 後 session 內全部 process 消失（WP6 斷言）；端到端 `process_tree_exits` 寫入在 WP7 驗（§12.2 標兩半） | 孫行程殘留；kill 到 session 外 | Linux | — |
| F-PT2 `s11_2_windows_job_object_survives_daemon_exit_and_reopens_by_name` | job 執行中 TerminateProcess(daemon)；新 daemon 啟動 | job 繼續；新 daemon 以名稱重開 Job Object；cancel → job 內全部 process 結束 | daemon 死時 job 一起死；無法重開 | Windows | test harness |
| F-PT3 `windows_s11_2_terminate_job_object_clears_child_tree` | fake harness 以 `Start-Process` 產生子孫 | 子孫在同一 Job Object；TerminateJobObject 全清 | 子孫逃逸（breakaway） | Windows | — |
| F-PT4 `linux_s11_2_daemon_pty_death_does_not_hup_detached_job` | daemon 在有 controlling terminal 的 pty 下啟動，kill daemon 並關閉 pty | job 不收 SIGHUP、繼續執行 | job 隨終端關閉而死 | Linux | test harness |

### 6.7 inspect、rediscover 與 PID reuse（C8 L284–296、L334–336、§17C.7）

daemon 啟動時與每輪 tick 對 `runtime_root` 下每個目錄 ∪ `load_uncollected_launched_jobs`（不論 claim 是否結案）∪ current Ready 列組 `RediscoverFacts`，呼叫 `rediscover_decision`，再執行結果。Launched job 的 runtime.json 遺失時以 `sqlite_envelope`（jobs 表的 runtime 五欄；Windows Job Object 名稱由欄位確定性重建）probe。

**表 6-1 inspect 規則（`ProcessTreePort::probe` → `inspect_outcome`）**

| 觀測 | Linux | Windows | 結果 |
|---|---|---|---|
| 讀取被拒 | EACCES（hidepid、跨 UID） | ERROR_ACCESS_DENIED | `Unreadable` |
| leader 為 zombie | `/proc/<pid>/stat` 狀態 Z | （無對應） | 視為 leader 不存在，依下兩列 |
| leader PID 不存在、tree 成員 0 | `/proc/<pid>` 不存在（或 zombie）且無 sid＝記錄值的非 zombie 成員 | `OpenProcess` 失敗且 Job Object 不存在或 ActiveProcesses＝0 | `Exited` |
| leader PID 不存在、tree 仍有成員 | 有 sid＝記錄值的非 zombie process | ActiveProcesses > 0 | `Alive`（leader 已退但子孫仍在） |
| leader PID 存在、start time 不等（PID 已重用） | `/proc/<pid>/stat` 第 22 欄 ≠ 記錄 | `GetProcessTimes` 建立時間 ≠ 記錄 | 舊 tree 成員（不含該 PID）＝0 → `ForeignProcess`；> 0 → `Alive`（舊子孫仍在；kill 時跳過該 PID）；成員數不可讀 → `Unreadable`（astra r1-2） |
| leader PID 存在、start time 相等、nonce 不符（PID 已重用） | cmdline 不含 `--thala-nonce=<nonce>` | 不在名稱為記錄值的 Job Object 內 | 同上一列 |
| 全部相符 | — | — | `Alive` |
| 必要欄讀不到（None） | — | — | `Unreadable` |

nonce 載體選 argv 而非環境變數：`/proc/<pid>/cmdline` 可跨 UID 讀，`environ` 不可（§22.3 L2801 的 M3 選型）。nonce 不是祕密（只防 PID reuse）；結果真偽由 runtime 目錄權限保證（UID 分離模式；同 UID 模式不宣稱防偽，§6.9）。Linux 的舊 tree 成員以 sid＝舊 wrapper pid 判定；若重用該 PID 的外來 process 恰為 session leader，其子孫會被算入（偏向 `Alive`，fail-closed）。

**表 6-2 `rediscover_decision` 真值表**（列序即判定優先序；`env`＝runtime.json，Launched 且 runtime.json 缺時改用 `sqlite_envelope`；`inst`＝env 的 instance 是否等於目前 instance；`死`＝inspect 為 `Exited` 或 `ForeignProcess`（兩者依表 6-1 皆以 tree 成員數 Some(0) 為必要條件；PID 已重用但舊 tree 非空 → `Alive`、不可讀 → `Unreadable`，永不為死））

| # | sqlite_state | launch | env | terminal（可解析） | inst | inspect | nonce 掃描／確認 | 結果 |
|---|---|---|---|---|---|---|---|---|
| 1 | Terminal | 任意 | 任意 | 任意 | 任意 | 任意 | — | `NoAction`（已收取；只參與 worktree 條件 (1)） |
| 2 | 無對應 jobs 列 | 任意 | 任意 | 任意 | 任意 | `Alive`／`Unreadable` | — | `KeepForDoctor`（不是本 state 的 job：不 kill） |
| 3 | 無對應 jobs 列 | 任意 | 任意 | 任意 | 任意 | 死 | — | 目錄搬隔離目錄、doctor（以 `KeepForDoctor` 表示，不寫 SQLite） |
| 4 | Ready | 否 | None | — | — | — | — | runtime 目錄不存在 → `NoAction`（一般 pending，等 launch 迴圈；殘留 job HOME 依恢復表先搬走）；runtime 目錄存在 → `AbandonUnlaunched`（launch 準備中途 crash，launch.json 未寫＝未 spawn；§6.3 恢復表，astra r1-3） |
| 5 | Launched／Ready | 任意 | Some | 任意 | 任意 | `Alive` | — | inst 同：Launched → `Reattach`、Ready → `Adopt(envelope)`；**inst 不同：`KeepForDoctor`**（doctor `JobUndetermined`，detail「runtime epoch 改變但舊 job 仍在」；不 kill、不重派、阻擋 §6.8 閘門） |
| 6 | （astra threat-A 刪除：原「owner 人工確認後視同死」列；M3 不提供人工解除，Q-41。保留列號以免後文引用位移） | — | — | — | — | — | — | — |
| 7 | Launched／Ready | 任意 | Some | 任意 | 任意 | `Unreadable` | — | `KeepForDoctor`（無任何人工解除；inst 不同時同樣阻擋 §6.8 閘門；出口只有 probe 恢復可讀後的機械判定） |
| 8 | Ready | 任意 | Some | 任意 | 同 | 死 | — | `Adopt(envelope)`（不論 terminal；之後由 #9／#10 處理，結果 ProcessCrash 或照收 terminal → 下一 attempt 用乾淨 worktree，不以同 attempt 重跑） |
| 9 | Launched | 任意 | Some | 是 | 同 | 死 | — | `Harvestable` |
| 10 | Launched | 任意 | Some | 否（缺或壞） | 同 | 死 | — | `ExitedWithoutTerminal` |
| 11 | Launched | 任意 | Some | 任意 | 不同 | 死 | — | `ConfirmedAbsent`（舊 process 經 PID＋start time＋nonce 確認不在） |
| 12 | Ready | 任意 | None（沒有 runtime.json） | 任意 | 不同 | 死 | — | `AbandonUnlaunched`（從未記為 launched、舊 runtime 確認不在；不 bump generation；適用範圍限定為沒有 runtime.json，§14.6 m3-wp7-r11 (a)） |
| 13 | Ready | 是 | None | — | — | — | 找到 | `KeepForDoctor`（wrapper 在跑但沒寫 runtime.json：不 kill、不重派、本輪不 launch；下一輪若 runtime.json 出現則轉 #5；該列已非 current（claim 結案或被 supersede）時 daemon 以 nonce 身分終止該 wrapper，之後轉 #14，§6.10；astra threat-A 12） |
| 14 | Ready | 是 | None | — | — | — | 未找到 | `AbandonUnlaunched` |
| 15 | Ready | 是 | None | — | — | — | 掃描失敗 | `KeepForDoctor` |
| 16 | Launched | 任意 | None（runtime.json 缺且無 sqlite_envelope） | — | — | — | — | 不可能（`launch_job` 必寫 runtime 五欄，trigger 保證）；判 `KeepForDoctor` 並 doctor（防禦性） |

「nonce 掃描／確認」欄對應 `RediscoverFacts.nonce_process_found`：`Some(true)`＝找到、`Some(false)`＝未找到、`None`＝掃描失敗；只有 #13～#15（Ready、launch.json 存在、env＝None）讀此欄，其他列不適用、不構成第四個值，窮舉測試以三值笛卡兒積涵蓋。`sqlite_envelope` 只在 Launched 時代替缺少的 runtime.json；Ready 一律不用（§14.6 m3-wp1-r7-sync）。

`ConfirmedAbsent`（#11）：daemon 寫 `process_tree_exits(origin='daemon', reason='runtime_instance_changed')`；Core 收取（若 terminal 可解析且身分相符則照收 terminal，否則以合成 `Failed(ProcessCrash)` 收取，binding 取 env）；下一 attempt generation+1（§7.2.1 由該 reason 機械導出）。

`ExitedWithoutTerminal`（#10）：daemon 寫 `process_tree_exits(origin='daemon', reason='tree_exited')`；Core 收取時以 `HarnessFailureFacts{killed_without_terminal: true}` 合成 `Failed(ProcessCrash)`（被取消的 job 因 non-current 而只留歷史，§6.10）。#9 亦寫 `reason='tree_exited'`。

`AbandonUnlaunched`（#4、#12、#14）：daemon 搬移目錄後呼叫 `clear_launch_pending`；#4 的 `NoAction`（runtime 目錄不存在）若該列 `launch_pending_seq` 仍設，daemon 同樣呼叫 `clear_launch_pending`（前次搬移後、清除前 crash；搬移前已確認無 process）。兩者都是 daemon 依 `rediscover_decision` 結果與 jobs 列執行的動作，純函式與 `RediscoverFacts` 不變（astra threat-A 1）。

全函式證明：`c8_rediscover_decision_exhaustive_table` 窮舉 sqlite_state（無列／Ready／Launched／Terminal）× runtime 目錄（有／無）× launch（有／無）× env（runtime.json／sqlite／無）× terminal（缺／壞／可解析）× inst（同／不同）× inspect（四值＋None）× nonce 掃描（找到／未找到／失敗／不適用），每格恰得一個 `RediscoverOutcome`，且與上表逐格相等（astra threat-A 刪除 confirm-absent 維度）。

| fixture | 輸入 | 期望 | 反例 | 平台 | 重啟者 |
|---|---|---|---|---|---|
| F-P1 `c8_pid_reuse_start_time_mismatch_is_foreign_and_never_signalled` | runtime.json 指向測試另行啟動的無關 `sleep`（PID 相同、測試改寫 start time） | inspect＝`ForeignProcess`；cancel 不送 signal；無關 sleep 仍存活；結果 `ExitedWithoutTerminal` | kill 無關 process；`Reattach` | 兩平台 | daemon |
| F-P2 `c8_pid_reuse_nonce_mismatch_is_foreign` | PID 與 start time 相符（指向無關 process 並讀其真實 start time），但 argv 無 nonce／不在 Job Object | `ForeignProcess`；不 kill | 只比 PID＋start time 就判 Alive | 兩平台 | daemon |
| F-P3 `c8_unreadable_process_keeps_worktree_and_reports_doctor` | 注入 `ProcessTreePort::probe` 回 readable=false | `KeepForDoctor`；worktree 條件 (1) false；doctor `JobUndetermined` | 判 Exited 並刪 worktree | 共同（注入） | daemon |
| F-P4 `c8_rediscover_decision_property` | proptest 產生全部 `RediscoverFacts` | `ForeignProcess` 永不 `Reattach`；inst 不同且 inspect 死 → Launched `ConfirmedAbsent`／Ready `AbandonUnlaunched`；inspect ∈ {`Alive`, `Unreadable`} 永不 `ConfirmedAbsent`；`Alive` 永不 `Harvestable`／`ExitedWithoutTerminal`；`KeepForDoctor` 不伴隨 kill | inst 不同就 ConfirmedAbsent | 共同（domain） | — |
| F-P6 `c8_rediscover_decision_exhaustive_table` | 表 6-2 下方所列的完整笛卡兒積 | 每格恰一個結果且與表逐格相等（全函式） | 任何格 panic 或未定義 | 共同（domain） | — |
| F-P5 `c8_pure_inspect_outcome_table` | 表 6-1 每列一案＋property（必要欄 None 永不 Exited；PID 已重用時 tree 成員 0 才 `ForeignProcess`） | 與表一致 | — | 共同（domain） | — |
| F-P7 `c8_pid_reused_tree_nonempty_or_unreadable_never_confirms_exit` | (a) leader PID 已被無關 process 重用、舊 tree 仍有子孫；(b) 同上但 tree 成員數不可讀 | (a) `Alive`、(b) `Unreadable`；兩者皆非 `Harvestable`／`ConfirmedAbsent`、worktree 條件 (1) false、不清理；kill 不送 signal 給重用該 PID 的 process | 判死後收取、確認不在或刪 worktree | 共同（注入）＋Linux 真跑 | daemon |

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

#### 6.7.2 判定不了的 job 的出口（B-K；astra threat-A 修訂，編排者暫定，待 owner 複核）
- **原則**（L1032「只有 job/daemon/runtime 真正死亡才新 attempt」、L1699 條件 (1)；§0.5-21、§0.5-38、§0.5-52）：「未機械確認退出」只由機械證據解除，**M3 不提供任何人工解除旗標**（原 `--accept-overlap-risk` 與 `process_tree_exits.origin='manual_recovery'` 刪除，Q-41）。依 daemon 能否識別該 job 的 process 分兩類出口：
  - **可識別且存活**（inspect `Alive`；或 Ready＋launch.json 而 nonce 掃描找到 wrapper）：機械出口是「終止後確認退出」。Launched 者經取消要求（claim 結案的 `ClaimRejected`、Core 的 `StaleAttempt`／`Timeout`／`AuthorizationTightened`，§6.10）走 `kill_tree`，之後 rediscover 得 `Harvestable`／`ExitedWithoutTerminal`、daemon 寫退出列；Ready＋launch.json 而該列已非 current（claim 結案或被 supersede）者，daemon 以 nonce 身分終止該 wrapper（§6.10），之後 nonce 掃描確認無 process → `AbandonUnlaunched`＋`clear_launch_pending`。仍為 current 的存活 job 照常等待，不因 runtime.json 逾時而 kill（§6.3 第 7 步）。
  - **不可讀**（inspect `Unreadable`：hidepid、跨 UID、OpenProcess 拒絕；或 nonce 掃描失敗）：維持 `KeepForDoctor`——不 kill、不搬目錄、不刪 worktree，同 stage 維持 `ExitUnconfirmed`，job 持續佔 slot 與 reservation，doctor `JobUndetermined` 明示。owner 可取消該 claim（`thala cancel`）：claim 結案、current Ready 列收帳，但該 job 仍留在 doctor，直到 probe 恢復可讀後的機械判定，或 runtime epoch 改變**且** probe 確認舊 process 不在（表 6-2 #11）。
- `thala doctor --confirm-absent <job_id>@<attempt> --reason <text>`：只觸發一次**機械重查並回報**，不寫任何 SQLite 列、不搬目錄（astra threat-A：人工確認不再是解除依據）。CLI 讀 runtime.json（缺則用 jobs 表 envelope），以 `ProcessTreePort::probe`（Ready＋launch.json 時以 nonce 掃描）當下判定並以退出碼回報：死（Exited／ForeignProcess tree 0；或 nonce 掃描確認無 process）→ 退出碼 0，提示「daemon 將於下一輪依同一機械證據收取或回收」；`Alive`（或找到 wrapper）→ 退出碼 3，提示以 `thala cancel` 終止；`Unreadable`（或掃描失敗）→ 退出碼 3，提示「需機械退出證據；M3 無人工解除，可取消 claim」。`--reason` 只寫入 CLI 輸出與 log 供稽核。所有狀態轉換（退出列、`AbandonUnlaunched`、`clear_launch_pending`）都由 daemon 的 rediscover 執行。
- **「未機械確認退出」是獨立的派工禁止條件**（astra r1-1／r2-1／threat-A；Q-41／Q-43，編排者暫定）：同 stage 有可能仍有 process 的 job 未被機械確認結束——曾 launch 而無 wrapper 寫的 terminal、無 daemon 退出列、`liveness` 非 Impossible；或 Ready 且在 `launch_pending_jobs`（spawn 前已登記 launch 中、尚未 `clear_launch_pending`，§6.3 第 4e 步）——→ `ExitUnconfirmed`，該 stage 不得產生新 attempt（effective action 為 `Waiting(RunningJob(舊 job))`；`dispatch_job` 交易內另以 `StageOccupied` 重驗，§7.2.2）。**任何 decision（含 `BlockedResolved` 與 `thala decide` 的其他回答）與任何 CLI 操作都不解除此條件**——`stage_dispatch_holds` 不讀 decisions。典型情境：spec 改版後舊 attempt 以 `StaleAttempt` 取消、kill 尚未完成時，推導已要求新版 stage 的 ReadyJob；wrapper 已 spawn 而 `launch_job` 未寫 Launched 時 daemon 停機、Core 因綁定改變 supersede 舊列（F-L16）；或 probe 恆 `Unreadable`。runtime.json 等待逾時、nonce 掃描失敗、kill 失敗一律 `KeepForDoctor`，不搬目錄、不解除限制（§6.3 第 7 步）。

| fixture | 輸入 | 期望 | 反例 | 平台 | 重啟者 |
|---|---|---|---|---|---|
| F-K-confirm `c8_unreadable_job_has_no_manual_release_and_exits_only_mechanically` | 注入 probe 恆 Unreadable 的 launched job：(a) 主 agent `thala doctor --confirm-absent`；(b) 之後 `thala cancel` 該 claim；(c) 之後 probe 恢復可讀並判 Exited | (a) 退出碼 3、不寫任何列、job 仍 launched 未收取、slot 與 reservation 仍佔、stage 為 `ExitUnconfirmed`、doctor `JobUndetermined`；CLI 不接受任何人工承擔旗標（未知旗標 → 退出碼 2）；(b) claim 結案，但該 job 仍未收取、worktree 不刪、同 stage 不派工；(c) daemon 寫 `tree_exited` → 收取一次（`Failed(ProcessCrash)`，non-current 只留歷史）→ worktree 依一般序列刪除、Cleanup Zero | (a) 寫入退出列或釋放 slot；人工旗標被接受；(b) 結案即刪 worktree 或視為已退出 | 共同（注入） | — |
| F-K-confirm3 `c8_confirm_absent_ready_launch_only_abandons` | Ready job 只有 launch.json、nonce 掃描先失敗後恢復；主 agent confirm-absent | 掃描失敗期間 CLI 退出碼 3、不寫任何列；恢復後 CLI 退出碼 0、仍不寫任何列；daemon 下一輪以同一機械證據執行 `AbandonUnlaunched`（目錄搬隔離目錄）＋`clear_launch_pending`；無 `process_tree_exits` 列；下一輪以新 nonce launch | CLI 自行寫列或搬目錄；寫退出列；永久佔用 pending Ready 與 reservation | 共同（注入） | — |
| F-K-refuse `c8_confirm_absent_refused_while_alive` | 對存活 job 執行 confirm-absent | 退出碼 3；不寫任何列 | 寫入退出紀錄而 process 仍在 | 兩平台 | — |
| F-K-confirm4 `c8_confirm_absent_with_expected_build_and_live_process_never_redispatches_core_half` | reviewer job（`expected_build` 為 Some）執行中，注入 probe 恆 Unreadable、實際 process **仍存活**；主 agent confirm-absent，再以 `thala decide` 對開放的 `ResolveBlocked` 問題回答 `BlockedResolved`（無開放問題時以 fixture 直接寫一筆 `BlockedResolved` decision）；Core 跑 5 tick；之後讓舊 process 自然結束並使 probe 恢復可讀 | confirm-absent 退出碼 3、無退出列；5 tick 內無新 jobs 列、無第二個 process、`stage_dispatch_holds` 恆含 `ExitUnconfirmed`、effective 下一步為 `Waiting(RunningJob(舊 job))`，回答前後不變；舊 process 結束後 daemon 寫 `tree_exited`，下一 tick 才收取（合成 → `HistoryOnly([BuildId])` → SemanticRepair）並派新 attempt | 回答 `BlockedResolved` 後即派新 attempt；經 ContractViolation／SemanticRepair 路徑在確認前重派；同 stage 兩個 process | 共同（注入）＋Linux 真跑 | — |
| F-K-confirm5 `c8_no_expected_build_job_continues_after_confirmed_exit` | builder job（`expected_build` 為 None）probe 恆 Unreadable，之後 probe 恢復並判 Exited（機械確認；astra threat-A 刪除原 owner 確認分支） | 收取為 `Failed(ProcessCrash)`、下一步為 Retry（attempt+1）並派新 attempt；worktree 依一般序列刪除；全程不出現 `Blocked{JobRecoveryBlocked(ExecutorConfig)}` | 確認退出後 claim 永久停在 Blocked（astra r2-9） | 共同（注入） | — |
| F-K-hold `s7_2_stage_with_unconfirmed_exit_is_not_redispatched` | 舊 attempt 以 `StaleAttempt` 取消、kill 尚未完成（tree 仍在），推導已要求新版 stage 的 ReadyJob | `ExitUnconfirmed`：不派新列、下一步 `Waiting(RunningJob(舊 job))`；舊 tree 經 daemon 確認退出（`tree_exited`）後下一 tick 才派 | 舊 process 未確認退出就派新 attempt | 共同 | — |

### 6.8 runtime instance（S3；§17C.8 L1805；§22.3 L2807；Q-18；B-RI）
- 來源優先序：(1) 環境變數 `THALA_RUNTIME_INSTANCE_ID`（supervisor 注入，只在 bin main 讀取，`source = Injected`、`epoch = 注入值`）；(2) 開機 epoch（Linux `/proc/sys/kernel/random/boot_id`；Windows 登錄檔 `HKLM\SYSTEM\CurrentControlSet\Control\Session Manager\Memory Management\PrefetchParameters` 的 `BootId`（開機計數 DWORD，以 `RegGetValueW` 讀取），`source = BootEpoch`；不用 now−uptime 推算的開機時間——NTP 校時或睡眠會讓四捨五入值在同一次開機內翻轉；讀不到且無注入 → daemon 拒絕啟動）。M4 容器以 container start token 經 (1) 注入（容器內 boot_id 與主機相同，不能當判準）。
- `record_runtime_instance` → `runtime_instance_for(prev, source, epoch, now)`：同 (source, epoch) 沿用（daemon／Core 單獨重啟不改）；不同 → 新 id（`ri-` ＋ hex16 digest，確定性）＋hint `runtime_instance_changed`。
- **閘門（§0.5-19；C8-C L308、L1799、L1032）**：epoch 與最新列不同時，daemon 先對「其他 instance 的全部 launched 且 `terminal_collected=0` 的 job」以各自 envelope probe：一經確認死亡（Exited／ForeignProcess tree 0）即逐一 `record_process_tree_exit(reason='runtime_instance_changed')`，不等待其他 job；全部舊 instance 的 launched 未收取 job 都已有退出列後才 `record_runtime_instance` 寫新 id（§14.6 m3-wp7-r13 (b)）；寫新 id 之前先以舊 instance 對帳 Ready 列：nonce 相符的 runtime.json → 依表 6-2 第 8 列 adopt（以舊 instance 寫 Launched），process 已退出則持久化退出列（有 terminal.json 正常收取，沒有則 `ExitedWithoutTerminal`）；只有沒有 runtime.json 的準備殘留才依第 12 列 `AbandonUnlaunched` 回收（§14.6 m3-wp7-r11 (a)）；任一 `Alive`／`Unreadable` → 不寫新 id（Core 繼續以舊 id 推導，舊 job 依表 6-2 #5／#7 保留）、daemon 不 launch、doctor `JobUndetermined`（detail「runtime epoch 改變但舊 job 未確認結束」），每輪重試；出口為舊 job 自然結束（可識別且存活者也可經取消終止）、probe 恢復可讀後的機械確認，或還原注入值（M3 無人工解除，§6.7.2；astra threat-A）。不在閘門中 kill 任何 process（epoch 改變不是取消理由）。
- Core 每 tick 以 `load_runtime_instance` 取最新 id 注入 `load_claim_facts_with_runtime`；`ClaimFacts.current_runtime_instance_id` 不再為空字串。因閘門保證「新 id 寫入時舊 job 皆已有退出列」，M1 `liveness` 對 instance 不同回 `Impossible` 的規則不必翻案，Core 的收取條件（§7.1 第 8 步）也必然被退出列觸發。

| fixture | 輸入 | 期望 | 反例 | 平台 |
|---|---|---|---|---|
| F-RI1 `s17c_8_runtime_instance_reused_across_daemon_restart` | 同 epoch 重啟 daemon 三次 | runtime_instances 一列；id 不變 | 每次新 id | 共同 |
| F-RI2 `s17c_8_injected_runtime_instance_overrides_boot_epoch` | 設 `THALA_RUNTIME_INSTANCE_ID=x`；boot epoch 不變；改注入值為 y 後重啟——(a) 舊 launched job 仍 Alive；(b) 注入 probe 回 Exited（模擬真重開機） | 注入 x 時 source＝injected；(a) 不寫新 instance、舊 job `KeepForDoctor`、不重派、不 launch；(b) 先寫退出列再寫新 instance、舊 job ConfirmedAbsent | 以 boot_id 判同一 runtime；(a) 中舊 job 被判 ConfirmedAbsent 而重派 | 共同 |
| F-RI4 `s17c_8_windows_boot_epoch_stable_within_boot` | 同一次開機內以不同時間點、模擬時鐘調整後重算 epoch | 值不變 | 四捨五入邊界翻轉產生新 instance | Windows |
| F-RI3 `s17c_8_pure_runtime_instance_for_table` | 純函式表 | prev 同鍵沿用、異鍵新建、id 確定性 | — | 共同（domain） |

### 6.9 信任模型與多 UID（L960、L1791、L2104；Q-05、Q-36、Q-39）

#### 6.9.1 UID 分離模式（Linux root；`JobIsolation::UidSeparated`）
- 條件：Linux、`geteuid()==0`、`persona_uids` 與 `core_uid` 齊全、§6.9.4 第 3 點的 `.git` 權限布局成立（啟動檢查：job 群組只對 `objects/` 可寫；`config`、`refs/`、`packed-refs`、`worktrees/` 目錄本身、`hooks/`、`info/`、`logs/` owner＝Core UID 且對 job 唯讀；各 `worktrees/<id>/` 於 worktree 建立時 chown 給該 job UID，§10.1；astra r1-10，owner 裁決 A 撤回 r2-3 的 HEAD 唯讀）。
- 身分：Core 以 `core_uid` 執行（daemon spawn Core 時 `CommandExt::uid/gid`），state dir 0700 由 Core UID 擁有（L960「production state 由 Core UID 擁有」）；wrapper 以 root 執行（daemon 身分），但 git 量測由其 fork 出、降權為 Core UID 的子程序執行（最小權限，§0.5-27）；job shell 以 persona UID 執行（planner 與 reviewer 同層，計畫未列 planner，Q-05）；candidate-test UID 屬 M4（L960、§17D）。
- 不可偽造性（寫入者邊界；在威脅模型 A 的範圍內，§1.0）：runtime 目錄 root:core 0750、`launch.json` 0640 → job UID 不可讀不可寫；`stdout.log`／`stderr.log` 由 wrapper 開檔、job 只持 fd；`terminal.json`、`baseline.json`、`gate-artifacts.json` 只由 root wrapper 寫（HMAC 已刪除：寫入者由目錄權限保證，astra r1-Y2）。job 無法 signal root wrapper（不同 UID）。job HOME 與 worktree（工作樹檔案與該 worktree 的 `.git/worktrees/<id>/`）chown 給 job UID：builder 可在自己的 worktree 內提交，gate／reviewer 可寫工作樹，改動由收取時的 tracked 比對與 E7 檢查發現（owner 裁決 A 刪除 astra r2-2 的 gate／reviewer 唯讀與 r2-3 的 HEAD 唯讀）；materialized skills 在 job HOME 之外的 `skill_mount_root` 下（§9.4；祖先鏈保護依裁決刪除）。另依賴 §6.9.4：job 不能在共用 `.git` 植入會被 thala 端 git 執行的 hook、外部 diff 或 config，也不能寫共用 ref 與 worktree 登記。
- 已知限制：gate／reviewer 在執行中改候選來源或產物後還原、同 UID 的其他 job 預先持有產物的可寫 fd 等刻意規避不在 M3 範圍（§1.0）；#1302 由 §7.4.2 的「launch 前乾淨＋受信任 checkout 基準＋受信任 gate runner＋產物 digest＋收取時 tracked 比對」防誤用。共用 `objects/` 對所有 job 可寫（同一 persona UID 的 job 之間可替換彼此的 loose object 檔），M3 不防，M4 容器以獨立 object store／alternates 補（§14.4）。

#### 6.9.2 同 UID 模式（非 root、Windows，或 root 執行但 git 布局不合格時退回；B-U）
- root 退回（§14.6 m3-wp7-merge 後續 (3)）：root 執行但 `root_git_layout_valid` 不成立時依 §6.1.1 退回 `SameUidOptIn`／觀測模式，stderr 警告並記 doctor `UidSeparationUnavailable`；doctor 目前未指出具體原因（例如缺 `.git/worktrees`），補具體原因與全新 repo 的布局初始化列為 M4 thala-init 項目。
- `DaemonConfig.same_uid_execution_enabled == false`（預設）：**觀察模式**——daemon 照常 discover、掃 skill、rediscover、提供 monitor；`launch_ready_jobs` 不執行；doctor `UidSeparationUnavailable`；derived view diagnostic「多 UID 未啟用，未派工」。
- `same_uid_execution_enabled == true`：daemon **具備**同 UID 執行能力，但這不是授權本身——owner 裁決 3 要求「Authorization 明確 opt-in 才派工」，故逐 claim 另看最新授權（`facts.latest_authorization`，無則 `facts.authorization`）的 `Authorization.same_uid_opt_in`（§4.5；預設 false＝拒絕；astra threat-A 9）。**兩者皆真才派工**，重查落點：
  1. **派工（Core）**：信任模式（daemon spawn Core 時以 `--isolation` 傳入，§6.1.1）為 `SameUidOptIn` 而該 claim 未 opt-in → §7.1 第 4 步的同 UID 授權閘先把推導 actions 與 `binding_actions` 中的每個 `ReadyJob` 換成 `Blocked(BlockedReason::NoEligibleAgentModel)`（去重；diagnostic 固定文字「同 UID 執行未經授權 opt-in，未派工」）再交 `reconcile_pending_ready`——不建新列、不佔 slot 與 reservation，既有 current Ready 列依一般規則 supersede（釋放），status 照實顯示；授權修訂為 opt-in 後下一 tick 照常推導派工。不新增 `BlockedReason` 變體（既有 `NoEligibleAgentModel`：此 claim 沒有可執行的 agent＋model 身分）。
  2. **launch（daemon）**：`launch_recheck_for(…, isolation)` 的 `authorization_applies` 另要求 opt-in（不符 → 既有 `AuthorizationDoesNotApply`，寫 launch_refusals），spawn 前的 `begin_launch` 交易內再驗一次（撤回與 launch 競態時不 spawn，§6.3 第 4e 步）。
  3. **授權收緊**：撤回 opt-in 的新版授權使尚未 launch 的列依上兩點被 supersede／拒絕；已 launch 的 job 依 `cancel_running_on_tighten`（預設 false 不翻案 → 繼續執行並照常收取；true → `cancel_targets(…, AuthorizationTightened, isolation)` 列入取消）。

  兩者皆真時照常派工，所有結果 `job_results.isolation = 'same_uid_opt_in'`、`RuntimeRecord.isolation` 同；status 顯示信任等級。此模式**不宣稱防偽**：job 可改寫 runtime 檔、改檔後復原（含修改被測模組執行後復原）、切換 HEAD 後復原、替換 skill 祖先路徑、改 `.git/config` 讓 daemon 的 checkout 執行 smudge／process filter（checkout 路徑明列不防護，只有量測路徑以 §6.9.4 第 1、2 點防護），只承諾前後一致——M4 容器的多 UID 才提供不可偽造性。同 UID 產出的 evidence 可用於一般驗收標準，但 **`ship_required` gate（例：conventions／preflight-ci）的 evidence 必須來自 `UidSeparated`**：同 UID 產出者以 `accepted=false` 寫入並記 `Diagnostic::NonApplicableEvidence`；M3 不 ship（Merge 屬 M4）。2026-12-23 修訂（Q53）：受管的同 UID 直接部署例外，見 `docs/m6-spec.md` §11.2。
- 測試與 Windows CI 一律以 `same_uid_execution_enabled=true` 且測試 claim 的授權 `same_uid_opt_in=true` 執行（testkit `development_m3()` 預設，§2.3）；M3 dogfood（WSL2 非 root）亦需兩者皆開。

#### 6.9.3 SQLite 檔案所有權（B-2）
- state db 只由 Core UID 建立（`thala-core --init` 或 Core 首次啟動）；root 模式下 daemon 啟動時若 db 不存在或 owner ≠ `core_uid` → 拒絕啟動（`StoreError::StateOwnershipMismatch`）。
- daemon 每次開連線後與每次 `wal_checkpoint` 後執行 `ensure_db_sidecar_ownership`：`-wal`／`-shm`／`-journal` 若存在且 owner ≠ db owner → `fchown` 為 db owner；失敗 → 停止寫入並 doctor。另依賴 SQLite unix VFS 在 euid 0 時把新建 journal／WAL／SHM chown 為 db owner 的既有行為（F-U3 實測）。
- 預先授權第二方案（Q-39）：若 F-U3 在 CI 不穩定，daemon 常態 `seteuid(core_uid)`（保留 saved uid 0），只在 spawn wrapper 時暫回 euid 0。

| fixture | 輸入 | 期望 | 反例 | 平台 | 重啟者 |
|---|---|---|---|---|---|
| F-U1 `s11_6_linux_uid_mapping_is_applied_when_root`（`#[ignore]`，CI sudo） | daemon 為 root、builder UID＝65534 | job shell real uid＝65534；wrapper uid＝0；runtime 目錄 root:core 0750；state db 0600 owner＝Core UID，job UID 讀不到 | job 以 root 執行；job 能讀 state db 或 launch.json | Linux（sudo） | — |
| F-U2 `s11_6_non_root_runs_same_uid_with_diagnostic` | daemon 非 root、`same_uid_execution_enabled` 與 claim 授權 `same_uid_opt_in` 皆開 | 全部同 UID；status 顯示信任等級；inspect 對同 UID process 不回 Unreadable | 靜默假裝已隔離 | 兩平台 | — |
| F-U3 `s11_6_root_daemon_db_sidecars_owned_by_core_uid`（`#[ignore]`，CI sudo） | root daemon 先於 Core 寫入、觸發 checkpoint | `-wal`／`-shm` owner＝Core UID；Core 之後可開可寫 | root 擁有 sidecar 導致 Core `SQLITE_READONLY` | Linux（sudo） | — |
| F-U4 `s11_6_daemon_refuses_root_mode_when_db_owner_mismatch` | root 模式、db owner＝root | 拒絕啟動；doctor 理由 | 照常啟動 | Linux（sudo） | — |
| F-U5 `s11_6_same_uid_without_opt_in_launches_nothing` | 非 root、`same_uid_execution_enabled=false`（觀察模式；claim 授權有無 opt-in 皆然）、有 Ready job | 無 process、無 runtime 目錄；status 有 diagnostic；monitor 正常 | 照常派工 | 兩平台 | — |
| F-U6 `s11_6_same_uid_opt_in_results_marked` | 能力與授權 opt-in 皆真時跑一個 job | `job_results.isolation='same_uid_opt_in'` | NULL 或 uid_separated | 兩平台 | — |
| F-U10 `s11_6_same_uid_ship_required_gate_evidence_not_accepted` | 未受管 Local 的同 UID opt-in 下跑一個 `ship_required=true` 的 gate（exit 0、build id 相符）與一個一般 gate | 一般 gate evidence `accepted=true`；`ship_required` gate evidence `accepted=false`＋`NonApplicableEvidence`；兩者 `isolation='same_uid_opt_in'` | 同 UID 的 ship_required evidence 被接受 | 兩平台 | — |
| F-U13 `s11_6_same_uid_requires_authorization_opt_in_rechecked_at_launch`（astra threat-A 9） | 非 root、`same_uid_execution_enabled=true`；claim A 授權未 opt-in、claim B 已 opt-in，`max_concurrent_jobs_global=1`：(a) 兩者推導出 ReadyJob；(b) A 以 `submit --revise-authorization` 改為 opt-in；(c) B 有 current Ready 時撤回 opt-in；(d) B 的 job 執行中撤回 opt-in，`cancel_running_on_tighten` 分 false／true；(e) 以 failpoint 讓撤回提交於 daemon 的 launch 重查之後、`begin_launch` 之前 | (a) A 不建 jobs 列、不寫 reservation、status 為 `Blocked{NoEligibleAgentModel}`＋「同 UID 執行未經授權 opt-in，未派工」；B 照常 dispatch 並 launch（A 不佔 slot）；(b) 下一 tick A 派工並 launch；(c) B 的 Ready 列被 supersede（收帳）、無 process；(d) false → 繼續執行並收取（`isolation='same_uid_opt_in'`），之後不再 launch；true → `AuthorizationTightened` 取消、HistoryOnly；(e) `begin_launch` 回 false、不 spawn、`launch_refusals` 記 `AuthorizationDoesNotApply` | 未 opt-in 的 claim 被 launch；未 opt-in 的 Ready 列佔住 slot 使已 opt-in 的 claim 無法派工；撤回後仍 spawn | 兩平台 | — |
| F-T2 `s11_4_runtime_dir_not_writable_by_job_uid`（`#[ignore]`，CI sudo） | job shell 嘗試寫 `terminal.json`／讀 `launch.json` | 兩者皆 EACCES；job 結果照 wrapper 的觀測 | job 寫入成功 | Linux（sudo） | — |
| F-T6 `job_result_unparseable_terminal_checked_before_timed_out`（domain） | terminal.json 宣稱 `timed_out=true` 但版本未知或 job／nonce／instance 與 runtime.json 不符 | `Failed(OutputInvalid)`（解析與身分比對先於 timed_out 判定） | `Failed(Timeout)` → Retry | 共同 | — |

#### 6.9.4 thala 端 git 呼叫與 job 可寫路徑的防護（審查回應第 6、12、23、42 條）
共用 `.git` 由 job 與 thala 端（daemon、Core、量測子程序）一起使用；job 可寫的部分不得成為在 thala 身分下執行程式的跳板。規則：
1. **git 參數**：thala-git 共用 command 建構與 wrapper 量測的每個 git 呼叫一律追加 `-c core.hooksPath=<thala 擁有、0555 的空目錄>`、`-c core.fsmonitor=false`；diff 類加 `--no-ext-diff --no-textconv`；跨 UID 呼叫（root daemon 對 Core 擁有的 repo、Core UID 量測子程序對 job 擁有的 worktree、Core 讀 builder worktree HEAD 建 candidate）另加 `-c safe.directory=<worktree 絕對路徑>` 與 `-c safe.directory=<repo 絕對路徑>`（命令列屬 protected config，git ≥ 2.38 有效；隔離環境的空 global config 無法設定它）。`GIT_ATTR_NOSYSTEM=1` 一併設定。
2. **量測改用 plumbing＋受信任基準**：#1302 與 E7 的量測不用 `status`／`diff`（會套用 `.gitattributes` 的 clean／smudge filter 與 external diff），改為 `ls-files -s -z` 列 tracked 路徑＋逐檔讀工作樹 bytes／mode 與執行前的 `TrackedFileBaseline` 比對（不重算 blob，CRLF checkout 不誤判，astra r1-6）、`ls-files --others -z`（含 ignored，判定 fresh）、`rev-parse HEAD^{tree}`、`symbolic-ref`（head_branch）、`worktree list --porcelain -z`。
3. **`.git` 權限布局（UID 分離模式；astra r1-10／r1-11，編排者暫定；owner 裁決 A 撤回 r2-3 的 HEAD 唯讀）**：`.git/config`、`hooks/`、`info/`、`refs/`、`packed-refs`、`logs/`、`worktrees/` 目錄本身 owner＝Core UID、對 job 唯讀——**job 不得寫任何共用 ref，也不得新增 worktree 登記**；每個 worktree 的 git 私有目錄 `worktrees/<id>/`（HEAD、index、logs）與工作樹檔案於建立時 chown 給該 job UID（§10.1），`objects/` 對 job 群組可寫。因此 builder 可在自己的 detached HEAD 上 `git add`／`git commit`（只寫 `objects/` 與 `worktrees/<id>/`），但無法建立或更新 target、candidate、ship 或任何分支 ref（`git branch`、`git switch -c`、`update-ref` 皆 EACCES），也無法 `git worktree add`（需寫 `worktrees/`）。builder 若在自己的 worktree 內切到既有 branch 或非後代 commit，只改寫自己的 HEAD，收取時由 §10.4 的比對判為 `BranchMutation`。收取時 Core 以 `update_ref_cas` 為 builder 的 HEAD commit 建立／更新該 job 的分支 ref，再經 `CandidateChecks` 接受（§7.4.4）。job HOME 的 `.gitconfig` 設 `gc.auto=0`（避免自動 gc 嘗試寫共用 `packed-refs`）。`.git/config` 由 Core 擁有也使 job 無從在 config 植入 filter（astra r1-11）。config、hooks、info 三處的 digest 仍納入 `LaunchRecord.seed_digests`（同 UID 模式的事後偵測，§10.4）。**同 UID 模式**無法以權限防護：量測路徑靠第 1、2 點；checkout 路徑的 smudge／process filter **明列不防護**；E7 只保證收取時一致（§0.5-33）。
4. **job 可寫路徑的讀取**：wrapper 讀 `payload.json` 等 job 可寫路徑、以及同 UID 模式下 job 可改的 `skill_mount` 一律 `openat`＋`O_NOFOLLOW`，以 `fstat` 驗型別（一般檔／目錄）與 owner（＝job UID 或 root 擁有的 materialized 檔），單檔上限 4 MiB；Windows 以 `FILE_FLAG_OPEN_REPARSE_POINT` 開檔並拒絕 reparse point。job HOME 的 `.gitconfig`（§9.4）另寫入該 job worktree 與 main repo 的 `safe.directory`，使 job 自己的 git 在跨擁有者的 gitdir 下可用。
5. **最小權限**：wrapper 只在降權、kill、寫 runtime 目錄時使用 root；git 量測在 fork 出的子程序中先 `setgid／setuid(core_uid)` 再執行，結果經 pipe 交回（L960、L1791、L2801）。
6. **外部 filter**（owner 裁決 A 改寫 astra r3-3，Q-53）：thala 端的量測只用不呼叫 filter 的 plumbing（第 2 點），不用 `status`／`diff`；daemon 的 `worktree add`（checkout）照一般 git 行為套用 repo 有效 config 中的 filter，**不再因設定外部 filter 而拒絕派工**，結果照常記錄 isolation level。UID 分離模式下 config 由 Core 擁有，job 無法新增 filter 定義；改寫 config 已引用的工作樹內 filter 腳本、讓 thala 端執行屬刻意規避（§1.0），隔離執行外部 filter 留 M4（§14.2）。

| fixture | 輸入 | 期望 | 反例 | 平台 | 重啟者 |
|---|---|---|---|---|---|
| F-U7 `s11_6_builder_planted_hook_and_repo_config_never_executed_by_daemon_or_core`（UID 分離版 `#[ignore]`＋sudo；同 UID 版一般 CI） | builder job 寫 `.git/hooks/post-checkout`、`reference-transaction`，在 `.git/config` 加 `filter.x.clean`、`filter.x.smudge`、長駐 `filter.x.process` 與 `diff.external`，並在候選放 `.gitattributes` 指向它們；之後 daemon `worktree add`（checkout）、Core `update-ref`、wrapper 量測照常進行 | UID 分離模式：builder 寫 `.git/config`／`hooks/` 本身即 EACCES，任何 hook／filter（含 smudge 與 process）／外部 diff 都未被執行（以其寫入的標記檔不存在斷言）；同 UID 模式：hook 與量測路徑的 clean filter／外部 diff 未被執行、seed digest 變更 → `InputMutation`；checkout 路徑的 smudge／process filter 為明列的不防護項（測試只斷言結果 `isolation='same_uid_opt_in'`，不宣稱未執行） | UID 分離模式下標記檔出現（以 root／Core UID 執行了 job 植入的程式） | Linux | — |
| F-U8 `s11_6_root_measurement_succeeds_on_job_owned_worktree`（`#[ignore]`，sudo；清除 `SUDO_UID` 模擬 production root daemon） | worktree owner＝job UID、repo owner＝原使用者；gate job 正常結束 | `BuildLocationFacts` 全部 Some 且成立、`actual_build == expected_build`；Core 讀 builder worktree HEAD 建 candidate 成功（無 dubious ownership） | 量測失敗使每個 gate 都 HistoryOnly | Linux（sudo） | — |
| F-U9 `s11_6_payload_symlink_not_followed_by_wrapper`（UID 分離版 `#[ignore]`＋sudo；同 UID 版一般 CI） | job 把 `payload.json` 換成指向另一 job HOME 的 0600 憑證檔（或 hardlink）的 symlink | wrapper 拒讀（視同無 payload、`OutputUnparseable`）；`job_results.payload_json` 不含該檔內容 | 他人憑證進入 payload／evidence | Linux（＋Windows reparse point 版） | — |

### 6.10 cancel（L707、L335、wp9-gap-05；G20）

| 來源 | `CancelReason` | 觸發者 | 寫入 | 結果對帳（B-UNI (a)） |
|---|---|---|---|---|
| `thala cancel`／對任何問題回 reject | `ClaimRejected` | CLI 寫 Reject＋close；close 同交易寫取消要求 | `request_job_cancel`（is_current=0） | 有 terminal → 照收（HistoryOnly）；無 terminal → 合成 `Failed(ProcessCrash)`（HistoryOnly） |
| Core 時鐘：`now − launched_unix > timeout_secs` | `Timeout` | Core | `request_job_cancel`（job **保持 current**） | `kill_tree` 先殺 wrapper 以外成員，wrapper 讀 `cancel.json` 後寫 terminal（`timed_out=true`、含量測）→ `Failed(Timeout)`（Applied）→ Retry（#1313）；wrapper 也被殺而無 terminal 時合成 `Failed(Timeout)`（候選輸入 job 此時因無量測而 HistoryOnly(BuildId)，見 §7.4.1 末段） |
| 授權收緊（含同 UID 模式下撤回 `same_uid_opt_in`，astra threat-A 9）且 `cancel_running_on_tighten == true` | `AuthorizationTightened` | Core（`cancel_targets(…, isolation)`） | is_current=0 | 同 ClaimRejected（`cancel_running_on_tighten` 預設 false 不翻案，m1 §13.4 L1936） |
| job 已非 current 但仍 Launched（spec／plan 失效、launch 後才被 supersede） | `StaleAttempt` | Core | is_current 已為 0 | 同 ClaimRejected |

daemon 執行：每輪對 `load_uncollected_launched_jobs`（**不論 claim 是否已結案**，涵蓋 launch 與 close 競態後才寫入的取消要求，§5.4 `launch_job`）消費「有取消要求、job 仍 launched、tree 未空」者：原子寫 `cancel.json`（daemon 重啟後仍知道原因）→ adapter `cancel()`（溫和）→ `inspect_outcome == Alive` → `kill_tree`；之後 rediscover 得 `ExitedWithoutTerminal` 或 `Harvestable`。cancel 不要求原 parent 存在（L336）。taxonomy 不新增 cancelled 類（DDL CHECK）；non-current 的結果不進推導，不觸發 Retry／Reassign。

**尚未寫 runtime.json 的 wrapper**（astra threat-A 1／12）：Ready＋launch.json、表 6-2 #13（nonce 掃描找到 wrapper、無 runtime.json）而該列已非 current（claim 結案或被 supersede）者，沒有取消要求列可依（取消要求只對 launched job），daemon 以此為取消理由、以 nonce 身分終止（`ProcessTreePort::kill_by_nonce`，§4.9）：Linux 對 cmdline 含 `--thala-nonce=<nonce>` 的 wrapper 所領的 session 逐一 TERM→寬限→KILL；Windows 以 launch.json 欄位確定性重建的 Job Object 名稱 `TerminateJobObject`；終止前原子寫 `cancel.json`。之後 nonce 掃描確認無 process → `AbandonUnlaunched`＋`clear_launch_pending`；kill 失敗或掃描失敗 → 維持 `KeepForDoctor`（不搬目錄、不解除派工禁止）。仍為 current 的這類 wrapper 不 kill，等待 runtime.json（§6.3 第 7 步）。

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
1. （Core 啟動時一次）**skill 掃描**（§9.1）：掃描注入的 skills root → 若 `list_digest` 與最新 SkillList snapshot 不同，更新內容定址快取（§9.4 的 tmp→重算→rename 規則）並 `insert_snapshot_if_changed(SkillList)`；相同則不寫。之後只在第 6 步「形成新 ReadyJob 前」與 `thala refresh --skills` 掃描（astra r1-Y4）。
2. **gate bootstrap**（§7.9）：每張 open claim 的 target base commit 若尚未 bootstrap → 讀 `.thala/gates/*.json` → `insert_gate`（冪等）。
3. **逐 claim 推導**（G13：每張 claim 各自 `Result`，單一 claim 的錯誤只產生該 claim 的 diagnostic 與投影，不得 `?` 冒泡中止整個 tick；`c6_one_claim_facts_error_does_not_stop_tick`）：`load_claim_facts_with_runtime(conn, claim, instance, now)` → `derive_next_step(&facts, &git, &judgment)`（既有簽名 `git: &dyn GitHistoryPort`，回傳 `Derivation`；`Derivation::Close(closure)` → 第 6 步 `close_claim`、`Derivation::Continue(step)` → 第 4 步）。**git 永遠存在**：推導包裝函式只接受 `&dyn GitHistoryPort`，沒有 `Option` 形式（`s7_2_core_loop_always_passes_git`）。judgment 以 daemon crate 內私有實作一律回 unavailable，由 M1 `DeterministicFallback`／`promote` 規則決定（M3 不接 JEV I/O，Q-15）。facts 載入回 `InvalidData` 且帶出 snapshot_id → `isolate_snapshot` 後重試一次（§11.5）；其他載入失敗 → 不推導，寫一份以 `NextStep::new(NextAction::Blocked(BlockedReason::NoLegalPath{diagnostics}), …)` 構造的投影（固定文字「狀態資料無法載入，見 doctor」），使該 claim 的下一步仍非空（L693、L729）。
4. **pending Ready 對帳與派工禁止條件**（§7.2.2）：claim 有 current Ready 列時，另以 `derive_next_step(&capacity_neutral_facts(&facts), …)` 取 `binding_actions`（無 current Ready 列時 `binding_actions = step.actions()`；astra r3-1）；**同 UID 授權閘**（astra threat-A 9，§6.9.2）：信任模式為 `SameUidOptIn` 且該 claim 最新授權未 opt-in → 先把 `step.actions()` 與 `binding_actions` 中的每個 `ReadyJob` 換成 `Blocked(BlockedReason::NoEligibleAgentModel)`（去重；diagnostic「同 UID 執行未經授權 opt-in，未派工」）；`reconcile_pending_ready(&facts, actions, &binding_actions)`（內含 `stage_dispatch_holds`，其 `ExitUnconfirmed` 涵蓋 `facts.launch_pending_jobs`，astra threat-A 1）→ 對 `supersede` 呼叫 `supersede_ready_job`；以 `NextStep::new(effective_actions[0], effective_actions[1..], step.diagnostics, step.trace)` 建 **effective NextStep**（reconcile 只在 keep_pending 的 ReadyJob attempt 與 held stage 的替換處與其輸入不同，property `s7_2_effective_step_only_rewrites_pending_attempts`；與原 step 的差異另含授權閘的替換）。
5. **投影**：`derived_view_for(&effective_step, facts, …)` → `persist_derived_view`（下一步／問題／進度的唯一來源，G1）。
6. **處置**：`Close` → `close_claim`；effective actions 中的 `dispatch` 集合非空時，先做 **skill 掃描**（同第 1 步規則）：`list_digest` 改變 → 重新載入 facts 並重做第 3～5 步一次（使新 ReadyJob 的 `skill_list_digest` 為最新，E4-2）；之後 `ReadyJob`（`dispatch` 集合）與 `GitOperation` 逐一先 `store::admit(conn, &facts, &effective_step, &Ok(action))`（同源 admission，#1170），再執行：`ReadyJob` → §7.2（`dispatch_job` 回 `CapacityFull` 或 `StageOccupied` → 不派、下一 tick 重推導；astra threat-A 1）；`GitOperation` → §7.10。待處理的 answer_requests（`load_pending_answer_requests(claim)`）逐筆：effective actions 含 `AskMainAgent(request.question)`（以值比對）→ `decision_for_answer(question, answer, &facts)` → Ok 則經 `store::admit(conn, &facts, &effective_step, &Ok(AskMainAgent(question)))` 的同一路徑由 `apply_answer_request(applied, decision)` 寫入，Err 則寫對應 outcome；不含 → outcome `question_not_open`（§10.7.3）。`Waiting`／`Blocked` 不動作（已在投影中）。
7. **逾時與取消**：對每個 launched current job，`now − launched_unix > timeout_secs`（persona 預設 builder 3600／reviewer 1800／planner 900；gate 3600）→ `request_job_cancel(Timeout)`；`cancel_targets` 列出的 `AuthorizationTightened`／`StaleAttempt` → `request_job_cancel`。
8. **harvest**（§7.4）：對 `load_uncollected_launched_jobs` 的每一列（**不論 claim 是否已結案**）且（terminal.json 存在且 rediscover 為 `Harvestable`，或 `process_tree_exits` 有列，或 `liveness(job.envelope, current) == Impossible`）執行收取；收取前必須有此機械退出確認，terminal.json 存在本身不代替退出確認，wrapper 仍存活時不收取、不收帳，wrapper 結束後收取一次（§14.6 m3-wp10-r7 (e)）；無可用 terminal 時兩種退出列（`tree_exited`／`runtime_instance_changed`）皆合成 `ProcessCrash`（astra r2-9；astra threat-A 刪除 `manual_recovery` 列）。builder job 收取前，Core 把 daemon 在其 runtime 目錄寫下的 `unregistered-worktrees.json`（隔離前的未登記 worktree 觀測，§10.3、§10.4）併入 `workspace_check.worktrees_after` 後才交 `job_result_from_terminal`（以合併後的 `TerminalRecord` 副本，不改 terminal.json；純函式不變；astra threat-A 6）。
9. **真實 job 結果回寫可用性**（§8.5）。
10. **worktree 清理決策**（§10.2；同樣涵蓋已結案 claim 的 worktree）。
11. 原子寫 `<state_dir>/core-tick.json`（`TickStatsView`；B-CAP）；tick 耗時 > 5 s 連續 3 次 → doctor `TickSlow`。

Core 不等待任何 job（無 waitpid、無阻塞讀），任何 job 的長度都不影響 tick 時間（#1307，F-R2）。Core 收到停止訊號後完成當前交易再退出；停止延遲上限為單一 git 命令時長，SQLite busy（120／600 秒）亦為例外（依 m3-wp10-r13-rulings）。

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
| r 存在，推導沒有該 stage 的 ReadyJob——容量 Waiting（AgentCapacity／WorkspaceCapacity）或額度類（`RateLimitRetryAfter`；r 的 model 5h／weekly 耗盡且無替代而 `Blocked(NoEligibleAgentModel)`）——而中性推導（`binding_actions`）的 x' 與 r 綁定相同（astra r3-1；§14.6 m3-wp1-r7-final） | keep_pending(r) | 無寫入（原 JobRef 與 reservation 保留；daemon 依 `launch_capacity_ok` 與 launch 重查在容量空出、額度恢復時 launch r，F-L8） | 推導結果（容量／額度 Waiting 或 Blocked），`pending_launch` 含 r |
| r 存在，x（或 ResourceRace 時的 x'）綁定不同（新 skill 清單、授權改選另一 agent＋model、可用性使實際推導改選替代 model——F-A4、stage contract 改版） | supersede(r)；dispatch(x) | 同交易：r `is_current=0`＋ledger Bind→Settle(0, `…:superseded`)→Release；之後 `dispatch_job(x)`（容量 Waiting 時無 x 可派，只 supersede） | x（或容量 Waiting） |
| r 存在，實際推導沒有該 stage 的 ReadyJob，且中性推導也沒有綁定相同的 x'（授權收緊、登入／CLI 失效、skill 無效、預算被其他 stage 用盡、claim 結案） | supersede(r) | r `is_current=0`＋同上收帳 | 推導結果 |
| 無 r | dispatch(x) | `dispatch_job(x)` | x |
| 無 r，但 stage ∈ `stage_dispatch_holds`（astra r1-1） | held(stage, reason)；x 不派 | 無寫入 | `ExitUnconfirmed` → `Waiting(RunningJob(舊 job))`（任何回答都不解除，astra r2-1） |
| r 在 `launch_pending_jobs`（spawn 前已登記 launch 中、尚未寫 Launched），且 x 綁定不同（daemon 停機期間改契約或改選 model；astra threat-A 1） | supersede(r)；同 stage 經 `stage_dispatch_holds` 得 held，x 不派 | r `is_current=0`＋同上收帳；不派 x（`dispatch_job` 即使被呼叫也回 `StageOccupied`） | `Waiting(RunningJob(r))`；r 經 `AbandonUnlaunched`＋`clear_launch_pending`（確認未 spawn）或 Adopt→`launch_job`（寫 `stale_attempt` 取消要求）→ kill → 機械退出證據後才派 x（F-L16） |

- effective NextStep（§7.1 第 4 步）是 status、derived view 與 admission 的共同來源：F-R3／F-R4 對它呼叫 `projection::admit`，因此「status 顯示的 action ＝ 可 admit 的 action」在有 pending Ready 時仍成立（`NextStep` 的 actions 欄私有，只能經 `NextStep::new` 建，不改 M1 型別）。
- daemon 的 launch 迴圈只取 `is_current=1`；supersede（或 close）與 daemon launch 競態時，`launch_job` 交易內重驗後照實寫 runtime 欄、**不寫 Bind**（reservation 已收帳），並同交易寫 `StaleAttempt`（claim 已結案則 `ClaimRejected`）取消要求（§5.4、§6.10），結果 HistoryOnly、收取時不再寫帳。
- **spawn 後、Launched 前的窗口**（astra threat-A 1）：daemon 在 spawn 前以 `begin_launch` 交易登記 `jobs.launch_pending_seq`（§6.3 第 4e 步），Core 的 supersede／dispatch 與它同受 `BEGIN IMMEDIATE` 序列化：supersede 先提交 → `begin_launch` 重驗失敗、不 spawn；`begin_launch` 先提交 → 該列進 `launch_pending_jobs`，同 stage 的新 attempt 被 `stage_dispatch_holds` 擋下，Core 讀到舊 facts 而仍呼叫 `dispatch_job` 時由交易內重驗回 `StageOccupied`（不寫任何列）。解除只靠機械證據：`AbandonUnlaunched` 後 `clear_launch_pending`，或轉 Launched 後的退出列／terminal／`liveness` Impossible。
- launch 被拒（`launch_refused` hint）：ResourceRace 類（額度、capacity）綁定不變 → keep_pending，daemon 下一輪重查；Correctness 類（授權、skill、stage contract）會使推導綁定改變 → supersede。

| fixture | 輸入 | 期望 | 反例 | 平台 | 重啟者 |
|---|---|---|---|---|---|
| F-L6 `s7_2_pending_ready_job_not_redispatched` | daemon 停機（Ready 列不被 launch），Core 連跑 5 tick | jobs 表該 stage 只有一列 current Ready；ledger 一筆 Reserve；投影 `pending_launch` 含該列 | 每 tick 多一列 attempt+1 | 共同 | — |
| F-L7 `s7_2_superseded_ready_job_releases_reservation` | Ready 列存在時授權改選另一 agent＋model（綁定改變；skill 掃描只在形成新 ReadyJob 前，故不以新增 skill 觸發） | 舊列 is_current=0＋Bind→Settle(0)→Release（逐筆過 `ledger_apply`）；新列 attempt+1＋Estimate→Reserve；淨保留額＝一份 | 兩份 Reserve 並存；`InvalidTransition` | 共同 | — |
| F-L11 `s7_2_effective_step_only_rewrites_pending_attempts`（property） | proptest：任意 facts 與 actions | effective actions 只在 keep_pending 的 ReadyJob attempt 與 held stage 的替換處與原 actions 不同；held stage 不在 dispatch；對 effective NextStep，status 顯示的每個 action 皆被 `projection::admit` 接受 | status 顯示的 ReadyJob 被 admit 拒絕；held stage 被派工 | 共同（domain） | — |
| F-L8 `s12_reserve_not_duplicated_on_refused_launch` | launch 因 5h 額度耗盡被拒（ResourceRace）連續 5 輪 | 同一 Ready 列、一筆 Reserve；額度恢復後 launch 該列 | 每輪 supersede＋新 Reserve | 共同 | — |
| F-L9 `s7_2_reconcile_pending_ready_never_two_current_ready_per_stage`（property） | proptest：任意 jobs 與 actions | 套用輸出後每 stage 至多一個 current Ready；dispatch、keep_pending、held 三者互斥 | — | 共同（domain） | — |
| F-L17 `dispatch_job_refuses_while_same_stage_process_unconfirmed`（store；astra threat-A 1） | 同 (claim, stage) 另有：(a) Ready 且 `launch_pending_seq` 非 NULL（current 與非 current 各一案）；(b) launched、未收取且無退出列；(c) launched 且有 `process_tree_exits` 列；(d) launched 且已收取。另：`begin_launch` 對非 current／claim 已結案／（同 UID 模式）未 opt-in 的列回 false，且 trigger 拒絕對非 ready 列改 `launch_pending_seq` | (a)(b) `dispatch_job` 回 `StageOccupied`、無 jobs／ledger／hint 列；(c)(d) 照常 `Dispatched`；`begin_launch` 三案皆不寫；trigger 擋下 | 同 stage 第二列被寫入；對 launched 列改登記 | 共同 | — |

#### 7.2.3 容量：pending Ready 計入 slot（astra r1-12；編排者暫定）
事實（`crates/thala-store/src/facts.rs:1602–1616`）：M2 的 `running_jobs_global` 只計 `state='launched' AND is_current=1`；daemon 停機時多張 claim 可在容量尚空的 facts 下各自建立 Ready，daemon 恢復後全部 launch，超過 `max_concurrent_jobs_global`。M3 規則：
- **slot 佔用**（`load_slot_usage`；astra r2-7）分列兩種計數：pending Ready（current 且 Ready）與未收取 launched（`state='launched' AND terminal_collected=0`，不論 current；尚未確認退出的 job 仍計），另有 live worktree 與 worktree 預留（需要 worktree 而尚未 Created 的 current Ready）；逐訂閱以 `agent_harness` 分組；gate job（`AgentModel::local_gate()`）只計全域與 worktree，不計訂閱。
- **派工交界**：`dispatch_job` 在 `BEGIN IMMEDIATE` 交易內以同一快照呼叫 `dispatch_capacity_ok`，判定「加入本列後」pending Ready＋launched 是否超過該 claim 授權的全域／逐訂閱上限、live＋預留 worktree 是否超過 `worktree_capacity`，超過 → `CapacityFull`、不寫任何列（Core 為單例，交易內判定即原子）。
- **推導輸入**：`load_claim_facts_with_runtime` 的 `running_jobs_*` 以 pending Ready＋launched 計，但不含本 claim 自己的 current Ready 列。這只決定**新** ReadyJob 是否該形成；**既有** Ready 列的去留不看容量（astra r3-1）：其他 claim 的 pending Ready 或 launched 佔滿上限時，推導對本 claim 給 `Waiting(AgentCapacity)`，此時 Core 以 `capacity_neutral_facts` 再推導一次得 `binding_actions`，只要其中同 stage 的 ReadyJob 與既有列 `ready_binding_eq` 即 keep_pending（§7.2.2 第 2 列），原 JobRef 與 reservation 保留、不寫任何列；容量由 launch 交界把關。只有綁定真的改變（授權、skill、stage contract）或該 stage 不再需要時才 supersede。**預算**：dispatch 已為 pending Ready 寫 Reserve，推導判定 stage s 的 claim 預算時排除 s 自己 current Ready 列（`job.reservation`）的整條帳目，其他 stage 的 pending Ready 與所有 Launched 的預留照計（計畫 L2192 不可重複扣、L1223 避免多 job 同時以為自己能用剩餘額度；§13.2 第 14 列、§14.6 m3-wp1-budget-self）。
- **launch 交界**：daemon 是唯一 launcher，launch 前以 `launch_capacity_ok` 只計實際執行量——未收取 launched＋1 ≤ 上限；其他 Ready 不計（否則兩張 Ready 會互相擋住而都無法 launch，astra r2-7）；不成立 → 本輪略過（含授權收緊使上限下降、或上限收緊前留下的多筆 Ready）。多筆 Ready 依 dispatch 序（`jobs` 的 dispatch seq 小者先）逐一前進。astra r3-4 的 UID 獨佔窗口已依 owner 裁決 A 刪除（§1.0）。

| fixture | 輸入 | 期望 | 反例 | 平台 | 重啟者 |
|---|---|---|---|---|---|
| F-CAP1 `s7_2_capacity_global_one_two_ready_claims_launch_one_at_a_time` | `max_concurrent_jobs_global=1`；兩張 claim 在 daemon 停機時已各有一列 current Ready（fixture 直接建立，模擬上限收緊前的殘留）；**Core 與 daemon 同時運行**，表驅動兩種順序：(a) 先啟動 Core 跑 3 tick 再啟動 daemon；(b) 先啟動 daemon launch 第一列、之後 Core 才 tick（astra r3-1） | 同一時間至多一個 job 在跑；第一個收取後第二個才 launch；兩種順序下兩列的原 JobRef（job_id、attempt）與 reservation（`ReservationId`、單筆 Reserve）全程保留、無 supersede、無 attempt+1；status 對第二張顯示容量 Waiting＋pending launch | 兩個 job 同時 launch；Core 因 `Waiting(AgentCapacity)` supersede 另一張的 Ready 而改派 attempt+1 | 共同 | test harness |
| F-CAP2 `dispatch_job_refuses_when_slots_full`（store） | `max_concurrent_jobs_global=1`、另一 claim 已有 current Ready；對本 claim `dispatch_job` | 回 `CapacityFull`、無 jobs 列、無 ledger 列、無 hint；另一 claim 收取後同一呼叫回 `Dispatched` | 第二筆 Ready 與 Reserve 被寫入 | 共同 | — |
| F-CAP3 `s7_2_capacity_tightened_existing_ready_advance_one_by_one` | `max_concurrent_jobs_global=3` 時三張 claim 各已 dispatch 一列 Ready（daemon 停機）；授權收緊為 1 後 **Core 與 daemon 同時運行**，表驅動 Core 先 tick／daemon 先 launch 兩種順序；期間第四張 claim 推導出 ReadyJob | 依 dispatch 序一次 launch 一個、收取後下一個；三列的原 JobRef 與 reservation 全程保留（每 tick 斷言 jobs 表該三列 `is_current=1`、attempt 不變、ledger 各一筆 Reserve）、不永久卡住；第四張的 `dispatch_job` 回 `CapacityFull`（預留總量 ≥ 1）直到前三列都收取 | 兩個同時 launch；Ready 互相擋住而全部不 launch；第四張越過預留先 launch；任一列因容量 Waiting 被 supersede | 共同 | test harness |
| F-CAP4 `s7_2_capacity_wait_never_supersedes_valid_pending_ready`（domain 單元＋property） | (a) 上限 1、另一 claim 有一列 Ready（或已 launched）、本 claim 有 current Ready r：`actions`＝`Waiting(AgentCapacity)`、`binding_actions` 含與 r 綁定相同的 ReadyJob；(b) 同 (a) 但授權同時改選另一 model（綁定不同）；(c) proptest：任意 facts，`actions` 與 `binding_actions` 只差在容量 Waiting | (a) keep_pending(r)、supersede 空、effective 保留 Waiting；(b) supersede(r)；(c) keep_pending 集合與「兩者皆 ReadyJob」時相同 | 容量 Waiting 撤銷有效預留；綁定已變卻因容量 Waiting 被保留 | 共同（domain） | — |

### 7.3 C8-A／C8-B 下的 Core 行為
- Core 重啟 = 新 process 重讀 SQLite；「重接同 attempt」在 Core 端就是「繼續等這個 launched job 的 terminal」，不需要任何 reattach 呼叫；generation 不變（`generation_after(CoreRestart)` 恆等）。
- daemon 重啟對 Core 透明：Core 只看 SQLite 與 runtime 目錄。
- `RuntimeEvent::ConfirmedAbsent` 只在 runtime instance 改變**且** probe 確認舊 process 不在時發生（表 6-2 #11、§6.8 閘門）；daemon 先寫 `process_tree_exits(reason='runtime_instance_changed')`，Core 依 §7.1 第 8 步收取（terminal 可解析且身分相符則照收，否則合成 `Failed(ProcessCrash)`，binding 取 env）並寫 `Terminal`，下一輪推導依 `ProcessCrash → Retry` 產生 attempt+1，dispatch 時依退出列 reason 得 generation+1（F-C8-C3）。

### 7.4 harvest：terminal → JobResult → evidence

#### 7.4.1 `job_result_from_terminal` 規則（純函式；列序即優先序）

定稿重排（審查回應第 1、2、14、17、49 條；astra r1-8 與 r1-Y2 再修）：先處理「無 terminal」，再驗解析與身分（版本、job／nonce／instance），**通過後才採信 terminal 的任何欄位**（含 `timed_out`）；HMAC 列刪除（寫入者邊界由 UID 分離與受保護 runtime 目錄提供，同 UID 模式不宣稱防偽，結果帶 isolation level）；gate job 不進失敗分類；C5「不可觀測」只套用在看似成功的路徑，失敗路徑保留原失敗類別（#1306）；required skill 的使用紀錄 fail-closed。

| # | 適用 | 條件 | outcome | binding.resolved_agent_model | 備註 |
|---|---|---|---|---|---|
| 1 | 全部 | terminal 缺且 cancel 為 `Timeout` | `Failed(Timeout)` | `runtime.resolved_agent_model` | §6.10 |
| 2 | 全部 | terminal 缺 | `Failed(ProcessCrash)`（兩種 daemon 退出列皆同，astra r2-9） | 同上 | non-current 時 `harvest_acceptance` 回 HistoryOnly；收取前提是退出已確認（§7.1 第 8 步），同 stage 的新 attempt 另受 `stage_dispatch_holds` 約束（§6.7.2） |
| 3 | 全部 | terminal 不可解析、未知 `format_version`、job／nonce／instance 與 runtime.json 不符；或 gate 的 `gate_build_succeeded == Some(false)` 而 `exit_code == Some(0)`（runner 矛盾，astra r2-5）；或 `launch.worktree_path` 為 Some 而 `workspace_check` 為 None（必要量測缺漏，§14.6 m3-wp1-r8-rulings） | `Failed(OutputInvalid)` | 同上 | F-H2、F-T6；不 panic |
| 4 | 全部 | `terminal.timed_out` | `Failed(Timeout)` | 同上 | 解析通過後才讀 |
| 5 | 全部 | `skills_after` 與 `launch.materialized_skills` 不等 | `Failed(InputMutation)` | 同上 | F-S9（B-S） |
| 6 | 全部 | `workspace_violation(...)` 為 Some(c) | `Failed(c)`（BranchMutation／InputMutation） | 同上 | E7（§10.4）；gate、reviewer、builder 一律適用（未登記 worktree 與 seed 改動沒有 gate 豁免；builder 專屬的只有 HEAD 規則） |
| 6b | 全部 | terminal 的 `build_location` 為 Some 且與 launch 不一致（gate／harness、builder 是否 mutating、runner 種類） | `Failed(ContractViolation)`；actual_build＝None | 同上 | 量測與 launch 不符 fail-closed（§14.6 m3-wp1-r7-final） |
| 7 | Gate | 其餘 | `Completed{payload: Null}` | `launch.agent_model`（＝`AgentModel::local_gate()`；gate 無 model 參與，§7.5 末段） | verdict ＝ `gate_verdict_from_exit(exit)`（§7.4.3）；exit≠0 是 Fail verdict，**不是**失敗類別；markers 恆空、不呼叫 `classify_failure` |
| 8 | Harness | `classify_failure(markers, exit)` 為 Some(c) | `Failed(c)` | observed（經別名正規化，§7.5）存在則取之，否則 `runtime.resolved_agent_model` | §7.6；失敗時 harness 多半不輸出 model，不得因此改判 ContractViolation（F-R1、F-C5-4） |
| 9 | Harness | `observed_agent_model == None`（原生協定輸出中無可信 identity；payload 自報一律不採） | `Failed(ContractViolation)` | `runtime.resolved_agent_model` | C5「unknown 不得 silent success」；只對看似成功的結果；不回填為成功 |
| 10 | Harness | required skills 非空，且（`skill_usage_reported=false`，或某 required digest 不在 used_skills） | `Failed(ContractViolation)` | observed | L842「required skill 不能省略」、§9.6.1 L858；命令表宣告支援回報（`skill_usage_declared=true`）而 runtime 回 `skill_usage_reported=false`——不論 used_skills 是否為空——同屬此列（astra r1-8，Q-44；§14.6 m3-wp1-r9-sync）；因此第 11 列的「reported=false 但 used_skills 非空」只在 declared=false 時可達 |
| 11 | Harness | `used_skills` 含不在 `materialized_skills` 的 (name, digest)，或 `skill_usage_reported=false` 但 used_skills 非空，或 `skill_usage_declared=false` 但 `skill_usage_reported=true` | `Failed(OutputInvalid)` | observed | adapter 缺陷 fail-closed（§9.6） |
| 12 | Harness | 其餘 | `Completed{payload: payload.unwrap_or(Null)}` | observed（≠ 選定且未命中別名 → `accept_job_result` 得 `HistoryOnly([AgentModel])` → M1 合成 ContractViolation，`next_step.rs:3977–3996`） | — |

`terminal_exit = terminal.exit_code`；`used_skills = terminal.used_skills`；`actual_build = terminal.build_location.and_then(actual_build_from_location)`——身分驗證通過後即計算，第 3～12 列皆同（逾時、InputMutation 等帶有效量測的結果不得遺失 actual_build，否則 current reviewer 的逾時會被 `harvest_acceptance` 判 `HistoryOnly([BuildId])`）；`build_location` 與 launch 不一致時不論命中哪一列一律 None（fail-closed，含第 6b 列與優先於它的第 4～6 列）；第 1、2 列無 terminal → None（§14.6 m3-wp1-r8-rulings）；`JobResult` 的 `isolation` 由 `HarvestRecord.isolation` 帶入 store。純函式簽名對應增加兩個輸入：`required_skills: &BTreeSet<Digest>`（第 10 列，取自 `job.input`）與 `skill_usage_declared: bool`（第 10、11 列，取自命令表），見 §4.4（astra r1 的 `manual_exit` 參數隨 r2-9 刪除；manual_recovery 退出列本身亦隨 astra threat-A 刪除）。

**無量測的合成失敗與 #1302 的交集**（審查回應第 18 條，擇一定案）：凡 `expected_build` 為 Some 的 job（reviewer、repair builder、gate），第 1、2 列的合成結果沒有 `build_location` → `actual_build=None` → M2 `accept_job_result` 得 `HistoryOnly([BuildId])` → M2 推導合成 `ContractViolation` → `SemanticRepair`（`next_step.rs:4133–4139`）。**M3 不改 M2 規則**（不翻案）：退出經機械確認（daemon `tree_exited`／`runtime_instance_changed` 退出列）時，此路徑產出同 stage 的新 attempt 是安全的（process 已不存在），且 `retry_counts` 對 Retry 與 Semantic 同樣計數（`next_step.rs:727–736`），差別只在類別標示。退出**未**經確認時不會有合成結果：收取（§7.1 第 8 步）只在 terminal、daemon 退出列或 `liveness` Impossible 存在時發生，且 `stage_dispatch_holds` 的 `ExitUnconfirmed` 在此之前擋下同 stage 的任何新 attempt，任何回答與 CLI 操作都不解除（§6.7.2、§7.2.2；astra r1-1／r2-1／threat-A，編排者暫定；人工確認路徑已刪，Q-41）。為縮小合成路徑，timeout／cancel 時 `kill_tree` 先殺 wrapper 以外成員，讓 wrapper 寫出含量測的 terminal（§4.9），只有 wrapper 本身死亡才走合成。是否把 M2 的 BuildId 判定限定為 `outcome='completed'`（需改 `accept_job_result` 與 0002 trigger）仍列 Q-43（條件式，§13.2 第 12 列）。測試 `c4_1302_synthesized_failure_for_candidate_input_is_history_only_and_repaired`、`c4_1302_reviewer_timeout_with_wrapper_alive_is_applied_timeout`。

#### 7.4.2 #1302 載入位置（m2 §13.3 L1651；§17D.2 L1905–1907；Q-10；B-1302；astra r1-5／r1-6）
- **量測範圍**：凡 `job.input.expected_build.is_some()` 的 job 都量測（gate、reviewer 的 detached checkout、repair builder）；只量測 gate 會使 reviewer 等結果永遠 `HistoryOnly([BuildId])`（M2 `accept_job_result`，`crates/thala-domain/src/job.rs:278–284`；0002 trigger `job_results_build_id_mismatch_is_history_only`）。harness job 的 `gate_job=false`，gate runner 各欄為 None（不適用）；repair builder 的 `mutating_job=true`（依職責改檔，不要求執行後與基準相同，build id 取 launch 時所見的候選，`c4_1302_repair_builder_build_id_from_launch_tree`）。
- **launch（受信任 checkout 基準）**：這些 job 的 worktree 一律由 daemon 新建（detached checkout，§10.1），launch 前以 §6.9.4 的 plumbing 量測 `ls-files --others`（含 ignored）為空 → `worktree_fresh_at_launch`；記 `launch_tree = HEAD^{tree}`；並由 daemon（受信任，job 尚未執行）逐檔讀 tracked 檔的**工作樹 bytes 與 mode** 寫 `baseline.json`（`Vec<TrackedFileBaseline>`；digest 記入 `LaunchRecord.checkout_baseline_digest`）。基準是 checkout 後的實際 bytes，因此 `eol=crlf` 等屬性造成的 CRLF 工作樹不會被誤判為變更（不重算 blob、不啟用任何 clean filter）。`launch.env` 強制 `CARGO_TARGET_DIR=<worktree>/target`（env 優先於 `.cargo/config.toml` 的 `build.target-dir`）。
- **受信任 gate runner（gate；m2 §13.3 L1651「先解析執行物位置」、§17D.2 L1907）**：gate 定義的 `required_environment` 以 `runner=cargo-test` 或 `runner=worktree-exec` 指定（§7.9）；runner 是 wrapper 內的程式（job 之外），候選程式一律由它解析並啟動，記錄實際執行物路徑與產物 digest：
  - `CargoTest`：(0) **參數導出與忠實性**（astra threat-A 3）——建置參數與測試參數的單一來源是 `how_to_execute`（不再另設 `runner-args=` 行）：必須為 `cargo test <建置參數> [-- <測試參數>]`，以空白切分、不經 shell（含 shell 中繼字元、引號、環境變數前綴或 `+toolchain` → 拒收）；**建置參數**只允許白名單：`-p`／`--package <名>`、`--workspace`、`--exclude <名>`、`-F`／`--features <清單>`、`--all-features`、`--no-default-features`、`--release`、`--profile <名>`、`--locked`、`--frozen`、`--offline`、`-j`／`--jobs <n>`、`--no-fail-fast`，以及目標選擇 `--lib`、`--bins`、`--bin <名>`、`--tests`、`--test <名>`、`--examples`、`--example <名>`、`--all-targets`，且**至少一個目標選擇**（未指定目標時 cargo 會另跑 doc test，runner 無法以直接啟動產物重現）；**測試參數**只允許：不以 `-` 開頭的名稱過濾字、`--ignored`、`--include-ignored`、`--exact`、`--skip <字>`、`--test-threads <n>`、`--nocapture`、`--show-output`、`-q`／`--quiet`、`--color <auto｜always｜never>`。白名單外（例：`--no-run`、`--doc`、`--target`、`--target-dir`、`--manifest-path`、`--message-format`、`--config`、`-Z`、測試參數的 `--list`／`--format`／`--logfile`）一律視為「runner 無法忠實執行」：gate bootstrap 時拒收（不寫入 gates、diagnostic「gate 命令無法由 runner 忠實執行」，同 F-G2 路徑，§7.9）；runner 於 launch 時以同一函式 `split_cargo_test_args`（`thala-daemon/src/gate_runner.rs`，gate bootstrap 共用）再驗，不符 → 不執行任何產物、`executed_artifacts=None`（防禦性）。(1) build 階段——以 job UID、cwd＝worktree 執行 `<toolchain cargo 絕對路徑> test --no-run --message-format=json --target-dir <worktree>/target <建置參數>`，stdout 經繼承的 fd 寫 runtime 目錄的 `gate-build.jsonl`；(2) 等 tree 只剩 wrapper（build script 的背景子孫依 §6.2.3 收拾並計入 stragglers），記錄 build 結果：子程序 exit 0、未被 signal、未逾時，且 `gate-build.jsonl` 的 `build-finished` 訊息 `success == true` → `gate_build_succeeded=Some(true)`，其餘一律 `Some(false)`（astra r2-5）；**build 失敗 → 不執行任何產物**，gate exit 取 build 子程序的 exit（exit 0 但 `success != true` → 101；signal → None；逾時 → `timed_out`），`executed_artifacts=Some(vec![])`，直接到第 (5) 步；(3) build 成功時解析 `compiler-artifact` 訊息中 `profile.test == true` 的 `executable`，逐一驗證 realpath 在 `<worktree>/target/` 內、不在 `baseline.json`（＝本 attempt 建出：worktree 在 launch 時含 ignored 全空），算檔案 digest，寫 `gate-artifacts.json`（runtime 目錄，job 不可寫）；(4) run 階段——runner 以 argv＝`<該產物 realpath> <測試參數>` 直接執行每個產物（與 cargo 把 `--` 之後的參數原樣交給每個測試產物相同；job UID、cwd＝worktree、不經 shell 與 PATH），任一 exit≠0 或被 signal → gate exit 取第一個非 0 值（signal → None）；全部 0 → exit 0；(5) 再等 tree 只剩 wrapper，重算每個產物 digest → `unchanged_after_run`。build 失敗不能被任何後續測試成功覆蓋：`gate_build_succeeded == Some(false)` 時 terminal exit 必不為 Some(0)（runner 保證；§7.4.1 第 3 列把矛盾的 terminal 判 `OutputInvalid`）。astra r2-2／r3-4 的 target chown、build 後鎖定 target、同 UID 程序掃描與 UID 獨佔窗口依 owner 裁決 A 刪除（§1.0）：build 與 run 之間 tree 必為空、產物以 digest 前後比對，已足以防「測到已安裝版本或他處產物」的誤用。
  - `WorktreeExec`（直譯器型；M3 只支援 Python，astra r2-4／r2-6；owner 裁決 A 改寫 r3-5；astra threat-A 2、4 再修）：`how_to_execute` 以空白切成 argv（不經 shell）；argv[0] 必須是 worktree 相對路徑，runner 解析 realpath 必須在 worktree 內、為 tracked 檔且 digest 等於 `baseline.json` 中受信任 checkout 的同一路徑（來源驗證：入口是候選本身的 tracked 檔，**不要求**本 attempt 建出）。gate 定義以 `package=<module>` 行宣告被測的 package（至少一行；缺 → 視同無法觀測，`artifacts_verified=Some(false)`）。
    - **bootstrap 交付與觀測回傳**（astra threat-A 4；UID 分離模式下 runtime 目錄 root:core 0750、job 不可讀寫，故 job 不開啟其中任何路徑）：runner 以 job UID、cwd＝worktree 一般執行 `<toolchain python3 絕對路徑> -B -c <bootstrap 原始碼> <入口 realpath> <其餘 argv>`（不加 `-I -S`、不限制搜尋路徑，外部 pytest 等套件照常可用）；bootstrap 原始碼內嵌於 thala-daemon，由 wrapper 直接放進 argv（非祕密、兩平台一致、不佔用 stdin）。wrapper 另建一條專用管道，寫端以可繼承的 fd（Linux）／handle（Windows，以 `msvcrt.open_osfhandle` 開啟）交給 Python process，編號經環境變數 `THALA_GATE_EVIDENCE_FD` 傳遞；bootstrap 只經此管道寫一筆 JSON 觀測（上限 1 MiB），wrapper 讀取後驗證並寫入 `gate-artifacts.json`（最終紀錄只由 wrapper 寫）。bootstrap 依序：檢查 `sys.version_info >= (3, 8)`（否則回報不支援）；`sys.argv = [入口, 其餘 argv]`、`sys.path[0] = 入口所在目錄`（與一般 `python <入口>` 相同）；以 `sys.addaudithook` 記錄派生子程序的事件（`subprocess.Popen`、`os.exec`、`os.posix_spawn`、`os.spawn`、`os.fork`、`os.forkpty`、`os.system`）；以 `runpy.run_path(<入口>, run_name="__main__")` 在同一 process 內執行入口；入口結束（含 `SystemExit` 與例外）時寫觀測後以原退出碼結束。
    - **只採入口 process 的實際載入**（astra threat-A 2；m2 §13.3 L1651 #1302 量測契約的「實際被載入執行的產物」）：每個宣告 package 必須在入口結束時的 `sys.modules` 中，取其 `__file__` 的 realpath；全部在 worktree 內才驗證通過（m2 §13.3「`import <pkg>; <pkg>.__file__`」之例）。未載入者 → 無法觀測（`artifacts_verified=Some(false)`）；`importlib.util.find_spec` 的解析結果只寫入 `gate-artifacts.json` 的 diagnostic 欄，**不作為驗證依據**（可解析位置不等於受測程序實際載入的位置）。
    - **子程序測試 fail-closed**：被測程式若派生 **Python 子程序**——`os.fork`／`os.forkpty`／`os.system`／`shell=True` 一律視為可能；`os.exec`／`os.posix_spawn`／`os.spawn`／`subprocess.Popen` 的執行檔（依子程序 PATH 解析）basename 以 `python`／`pypy` 開頭、等於 `sys.executable` 的 realpath，或首行 shebang 指向這類直譯器（含 `env python…`；涵蓋 pytest-xdist、tox、nox、另一虛擬環境的直譯器）——子程序實際載入的版本無法由入口 process 證明；M3 不收集子程序的載入證據，觀測記 `python_child_spawned=true` → `artifacts_verified=Some(false)`。派生非 Python 的執行檔（git、cargo、編譯器等）不影響驗證。管道無觀測、不可解析或超量（例：被測程式以 `os._exit` 結束而略過 bootstrap 的收尾）→ `Some(false)`。
    - 執行後重算入口 digest。宣告其他直譯器 → `actual_build=None`（fail-closed）。已知限制：不觸發上列 audit 事件的派生路徑（例：`multiprocessing` 的 spawn 經底層 `_posixsubprocess` 建立的子程序）不會被判為 Python 子程序——這類子程序沿用同一直譯器與 `sys.path`，載入結果與入口 process 相同，威脅模型 A 下風險低；換直譯器或虛擬環境的常見路徑（tox、nox、`subprocess` 呼叫另一個 python）都經 `subprocess.Popen`／`os.exec` 事件。module 刻意改寫 `__file__`、被測程式自行改寫 `sys.path`／`sys.meta_path` 偽裝載入位置、或刻意繞過 audit hook 派生子程序，屬刻意規避（§1.0），M3 不防。
  - 無法觀測（`runner=` 未宣告、`how_to_execute` 無法忠實執行（CargoTest 防禦性再驗）、產物清單不可解析、build 成功卻 0 個產物、任一產物 realpath 在 worktree／target 外、`gate-artifacts.json` 缺、WorktreeExec 未宣告 `package=`、宣告的 package 未在入口 process 載入、載入位置在 worktree 外、派生 Python 子程序或觀測管道無有效紀錄）→ `executed_artifacts=None` 或 `artifacts_verified=Some(false)` → `actual_build=None`（HistoryOnly，fail-closed）。gate 未宣告 `runner=` 時 wrapper 仍可在 shell 執行 `how_to_execute`（verdict 照 exit），但其 evidence 永遠無法綁定 build id。
- job PATH ＝ job HOME 的 `.thala-bin/`（只連到 `DaemonConfig.toolchain_executables` 明列的絕對路徑，如 cargo、rustc、git、python3）＋ 最小系統目錄（Linux `/usr/bin:/bin`；Windows `%SystemRoot%\System32`），**不含**使用者的 `~/.cargo/bin`、`/usr/local/bin` 等可能裝有已安裝產物的目錄；runner 啟動候選產物時不經 PATH。
- 執行後（tree 已空；Core UID 量測子程序；隔離 git：`GIT_CONFIG_NOSYSTEM=1`、`GIT_CONFIG_GLOBAL=<空檔>`、`GIT_ATTR_NOSYSTEM=1`、清除 `GIT_DIR`／`GIT_WORK_TREE`／`GIT_INDEX_FILE`／`GIT_CONFIG_PARAMETERS`，加 §6.9.4 第 1 點的 `-c` 參數）：`cwd_in_worktree`、`tracked_matches_baseline`（逐檔 bytes／mode 等於 `baseline.json` 且 `HEAD^{tree} == launch_tree`；不用 `diff`，避免執行 repo 設定的 filter／external diff）、`head_tree`。
- ShipCandidate 輸入：worktree 以 `WorktreeIntent.temp_ref` checkout，`actual_build = BuildId::of_integration_tree(head_tree)`；CurrentCandidate：`BuildId::of_candidate`。
- 規則（`actual_build_from_location`，§4.4）：共同條件全部成立，且 gate 時依 runner 的條件齊備（CargoTest 的 build 失敗可綁 build id 以形成 Fail evidence 觸發修補，但永不為 Pass；astra r2-5／r2-6）、harness 時 gate runner 各欄皆 None，才 Some；其餘 None。結果：共用或在 worktree 外的產物、預置產物、執行中改 tracked 檔、非隔離量測、無 runner 或產物不可觀測的 gate → `actual_build=None` → `BindingMismatch::BuildId` → HistoryOnly（fail-closed）；doctor `SharedArtifactDir`（detail「gate 產物位置無法確認」）。
- **防護邊界**（owner 裁決 A，§1.0；取代 astra r2-2／r3-4 的版本）：M3 防的是誤用——gate 測到已安裝或他處的產物、共用或預置的 target、執行中改 tracked 檔而未還原、gate 未綁定實際執行的產物。runner 紀錄（`baseline.json`、`gate-artifacts.json`）在 UID 分離模式下由 root 寫在 job 不可寫的 runtime 目錄（`gate-build.jsonl` 雖經繼承的 fd 由 cargo 寫入，其內容只用來找候選路徑，每個路徑另經 realpath 與基準驗證）。gate／reviewer 的 worktree 不再唯讀：執行中改被測來源或產物**再還原**、同 UID 其他 job 以預先開啟的 fd 改寫產物、candidate 的 build script 刻意把外部程式寫進 target 並偽造產物清單，都屬刻意規避，M3 不防（§0.5-31、§0.5-47），完整防護在 M4 容器（candidate-test UID，L960）。同 UID 模式同樣只承諾前後一致並標 isolation level（§6.9.2）。

| fixture | 輸入 | 期望 | 反例 | 平台 |
|---|---|---|---|---|
| F-1302-1 `c4_1302_live_target_dir_inside_worktree_gives_build_id` | `runner=cargo-test` 的 gate job 在新建 worktree、target 在 worktree 內 | `executed_artifacts` 列出 `target/debug/deps/*` 測試產物與 digest；`actual_build == expected_build`；evidence 可接受 | — | 兩平台 |
| F-1302-2 `c4_1302_live_shared_target_dir_is_history_only` | 產物清單中的 executable 位於 worktree 外（共用 target） | `artifacts_verified=Some(false)` → `actual_build=None` → HistoryOnly；evidence 不接受 | 以 HEAD tree 算出 build id 而得 Pass | 兩平台 |
| F-1302-3 `c4_1302_live_ship_candidate_uses_temp_ref_integration_tree` | integration gate、ShipCandidate 輸入 | worktree HEAD＝temp_ref commit；`of_integration_tree` 相等 | 用 candidate tree | 兩平台 |
| F-1302-4 `c4_1302_preseeded_ignored_artifact_is_history_only` | 測試在 launch 前往 worktree 放入被 ignore 的 `target/` 產物 | `worktree_fresh_at_launch=false` → None | `status --porcelain`（不含 ignored）判乾淨而 Pass | 共同 |
| F-1302-5 `c4_1302_tracked_change_during_run_is_history_only` | gate 產物執行時改 tracked 檔（不還原） | `tracked_matches_baseline=false` → None | 測到修改後的程式卻 Pass | 共同 |
| F-1302-6 `c4_1302_cargo_config_target_dir_overridden_by_env` | candidate 內 `.cargo/config.toml` 設 `build.target-dir=../shared` | 產物仍在 `<worktree>/target`（env 優先）；build id 相等 | 產物寫到 worktree 外 | 共同 |
| F-1302-7 `c4_1302_measured_with_isolated_git_env` | job 環境設 `GIT_DIR` 指向別處、global config 設 `core.fsmonitor` | 量測結果不受影響、`measured_with_isolated_git=true` | 量測讀到 job 的 git 環境 | 共同 |
| F-1302-8 `c4_1302_reviewer_result_measured_and_applied` | reviewer job（CurrentCandidate 輸入、detached checkout）正常結束 | `build_location` 存在、`gate_job=false`、runner／產物欄為 None；`actual_build == expected_build`；結果 Applied、review evidence 可接受 | reviewer 結果恆 HistoryOnly([BuildId]) | 共同 |
| F-1302-9 `c4_1302_live_installed_binary_on_path_is_history_only` | daemon 的 PATH 上有已安裝的 fake `thala`；gate 未宣告 `runner=`，shell 命令呼叫 `thala` | `executed_artifacts=None` → HistoryOnly（且 job PATH 不含已安裝目錄 → 找不到命令、exit≠0）；不得 Pass | 以已安裝產物跑測試而得 Pass（#1302） | 共同 |
| F-1302-10 `c4_1302_non_current_harvest_does_not_raise` | gate job 被 supersede／cancel 後 non-current 收取，且 `actual_build` 不符 | `harvest_acceptance` 回 `HistoryOnly([BuildId, …])`（不是空清單）；harvest 交易成功、`terminal_collected=1` | trigger RAISE 使 job 永遠卡 launched | 共同 |
| F-1302-11 `c4_1302_declared_local_but_external_program_executed_is_history_only` | (a) `runner=worktree-exec`、argv[0]＝`target/debug/thala`，但它是指向 worktree 外已安裝程式的 symlink；(b) `runner=cargo-test`，build 階段結束後產物清單中的 executable realpath 落在 worktree 外 | 兩案 runner 皆不啟動該程式、`artifacts_verified=Some(false)`（或 None）→ HistoryOnly；evidence 不接受 | 宣告本地目錄卻執行外部程式而得 Pass | 共同 |
| F-1302-12 `c4_1302_build_straggler_reaped_and_artifact_digest_checked_after_run`（UID 分離版 `#[ignore]`＋sudo；一般版一般 CI） | (a) build 階段留一個 sleep 的背景子孫；(b) run 階段的產物改寫自身（不還原）；(c) UID 分離版另讓 job 嘗試寫 `gate-artifacts.json` | (a) 背景子孫在 run 前被收拾（計入 `stragglers_killed`）、runner 啟動的是已記 digest 的產物；(b) `unchanged_after_run=false` → `actual_build=None`（HistoryOnly）；(c) EACCES，結果以 runner 自己的紀錄為準 | 背景子孫存活到 run 階段；產物改變仍綁 build id；UID 分離模式下 runner 紀錄被 job 改寫 | 共同（＋Linux sudo 版） |
| F-1302-13 `c4_1302_crlf_checkout_unmodified_is_not_flagged` | repo blob 為 LF、`.gitattributes` 設 `* text eol=crlf`（Linux 亦強制 CRLF 工作樹），gate／reviewer 未修改任何檔 | `tracked_matches_baseline=true`；`actual_build == expected_build`；Applied | 原始 bytes 的 blob hash 不同而 HistoryOnly | 兩平台 |
| F-1302-15 `c4_1302_cargo_partial_artifacts_with_compile_failure_is_not_pass` | workspace 兩個 crate：A 的測試產物已建出、B 編譯失敗（cargo exit 101，`compiler-artifact` 清單非空） | `gate_build_succeeded=Some(false)`、A 的產物未被執行、gate exit＝101 → verdict Fail（build id 可綁定以觸發修補）；不形成 Pass evidence；另以注入的 terminal（build 失敗卻 exit 0）得 `OutputInvalid` | 只執行 A 且成功而得 Pass | 兩平台 |
| F-1302-16 `c4_1302_worktree_exec_tracked_script_with_package_in_worktree_binds_build` | `runner=worktree-exec`、`package=pkg`、入口為 tracked 的 `scripts/check.py`，import 位於 worktree 內的 `pkg`，並 import worktree 外已安裝的第三方套件 | runner argv 含 `-B -c <bootstrap 原始碼>`、不含 `-I`／`-S`、不含 runtime 目錄的任何路徑；觀測經 `THALA_GATE_EVIDENCE_FD` 管道交回、`gate-artifacts.json` 由 wrapper 寫並記 `pkg` 在入口 process 的實際載入位置在 worktree 內；入口 digest 等於基準、`artifacts_verified=Some(true)`；`actual_build == expected_build`；evidence 可接受 | 合法 tracked 腳本因「不在基準內才算本 attempt 建出」而永遠 None；第三方套件不可 import 使 gate 失敗 | 兩平台 |
| F-1302-17 `c4_1302_worktree_exec_installed_package_loaded_outside_worktree_is_history_only` | 同上，但 worktree **內沒有** `pkg`，而 worktree 外的 site-packages 裝有同名 `pkg`（檢查回 0）；另一案 gate 定義未宣告 `package=` | 前者 `gate-artifacts.json` 記 `pkg` 載入位置在 worktree 外 → `artifacts_verified=Some(false)` → `actual_build=None`（HistoryOnly）；後者同為 `artifacts_verified=Some(false)`；兩者皆不形成可接受的 Pass evidence | 外部 `pkg` 被載入而得可接受的 Pass（#1302） | 兩平台 |
| F-1302-20 `c4_1302_uid_worktree_exec_bootstrap_via_evidence_pipe`（UID 分離版 `#[ignore]`＋sudo；同 UID 版一般 CI；astra threat-A 4） | UID 分離模式（runtime 目錄 root:core 0750，job UID 不在 core 群組）：(a) `pkg` 在 worktree 內；(b) 只有 worktree 外的已安裝 `pkg`；(c) 被測程式嘗試開啟 runtime 目錄的 `gate-artifacts.json` | (a) gate 成功執行、`artifacts_verified=Some(true)`、`gate-artifacts.json` owner＝root 且由 wrapper 寫入、`actual_build == expected_build`；(b) `artifacts_verified=Some(false)` → HistoryOnly；(c) EACCES，結果以 wrapper 的紀錄為準 | 合法 Python gate 因讀不到 runtime 目錄的 bootstrap 而在 UID 分離模式永遠失敗；job 能寫 runner 紀錄 | Linux（sudo）＋兩平台（同 UID 版） |
| F-1302-21 `c4_1302_worktree_exec_unloaded_or_child_process_package_is_history_only`（astra threat-A 2） | `package=pkg`：(a) 入口不 import `pkg`，`find_spec` 指向 worktree，測試交給另一虛擬環境的 Python 子程序執行且子程序載入已安裝的 `pkg`（exit 0）；(b) 入口 import worktree 內的 `pkg` 後以 `subprocess.run([sys.executable, "-m", "pytest", …])` 在已安裝 `pkg` 優先的環境測試；(c) 入口 import worktree 內的 `pkg`，測試只派生 `git --version`；(d) 入口以 `os._exit(0)` 結束 | (a) `artifacts_verified=Some(false)`，`gate-artifacts.json` 只在 diagnostic 欄記 find_spec 位置；(b) `python_child_spawned=true` → `Some(false)`；(c) `Some(true)`、可綁 build id；(d) 管道無觀測 → `Some(false)`；(a)(b)(d) 皆 `actual_build=None`、不形成可接受的 Pass evidence | 以 find_spec 的本地位置或父程序的載入位置綁定 build id，而實際受測的是已安裝版本（#1302） | 兩平台 |
| F-1302-22 `c4_1302_cargo_test_args_forwarded_only_ignored_failure_is_fail`（astra threat-A 3） | 測試用 crate 有一個通過的一般測試與一個**只在 `#[ignore]` 測試中失敗**的案例；gate `how_to_execute = "cargo test -p fixture --tests -- --ignored"`；另以 gate bootstrap 送入無法忠實執行的定義：`cargo test -p fixture`（無目標選擇，會跑 doc test）、`cargo test --doc`、`cargo test --tests -- --list`、`cargo test --tests --target-dir x`、含 `;` 的命令、`RUST_LOG=1 cargo test --tests` | runner build 參數為 `-p fixture --tests`、每個產物以 `--ignored` 執行 → gate exit≠0 → verdict Fail（build id 可綁定）；後六個定義皆不寫入 gates、diagnostic「gate 命令無法由 runner 忠實執行」 | runner 遺漏測試參數只跑預設測試而回 0 得 Pass；無法忠實執行的命令被接受 | 兩平台 |

#### 7.4.3 gate verdict 由 exit 形成（m2 §13.3 L1652；wp6-dev-04）
- gate evidence verdict ＝ `gate_verdict_from_exit(terminal_exit, findings)`；**不讀 payload 的 verdict 欄**；gate job 的 findings 恆為空（gate 無語意 payload）。exit 的保真由 §6.2.2 保證。gate 的 exit≠0 在 §7.4.1 第 7 列得 `Completed{Null}`（不進 `classify_failure`），因此滿足 0003 trigger「accepted gate evidence 的 origin 結果必須 `outcome='completed'`」（`crates/thala-store/migrations/0003_m2_evidence_guards.sql`），Fail evidence 可形成並觸發修補。
- 承接測試（m3-todo-05／wp6-dev-04，拆 gate 版與 review 版）：`c4_379_harvest_payload_verdict_is_ignored`（gate：markers 空、exit 1、stdout 印 pass → `Completed`、verdict Fail、evidence `accepted=true`）、`c4_379_gate_nonzero_exit_is_completed_with_fail_verdict`（表驅動：gate＋markers 空＋exit 1／3／None(signal) → Completed、Fail；gate 不進 Unknown／Semantic、不計入 retry_counts）、`c4_379_harvest_exit_zero_with_fail_payload_is_pass`（gate：exit 0、stdout 印出 fail 字樣 → Pass；以 gate 輸出契約為準）、`c4_379_review_verdict_from_findings_not_payload_field`（review：exit 0、payload 自報 `verdict: pass` 但 findings 非空 → Fail；review exit≠0 且無標記 → `Failed(Unknown)`，屬 harness 失敗而非 verdict，不形成 evidence）。
- review evidence：harness 輸出檔頂層帶 `used_skills`／`skill_usage_reported`，由 collect 取出後自 payload 移除（m3-e4-prep-rulings (b)）；review payload 契約為 `{"findings": [Finding]}`；verdict 由 findings 是否為空機械決定（非空 → Fail{findings}），payload 中自報的 verdict 欄只作一致性 diagnostic。

#### 7.4.4 evidence 形成（m2-adv-01／02；V4）
- `Evidence.origin = job_ref`；`subject` 由 origin job 的 `InputManifest`（`candidate_input`／`ship_candidate_input`／`seed_inputs`）機械決定；`provenance.agent_model = job.agent_model`（Applied 時必等於 resolved）、`provenance.persona = job.persona`；payload 中任何自報的 subject／model／persona 一律忽略。
- builder：不形成 evidence；收取交易**之前**（交易外），Core 先以 `workspace_violation` 檢查 wrapper 量測的 `WorkspaceCheckFacts`（HEAD 仍為 detached、`head_descends_from_launch`、無未登記 worktree、seed 未改；§10.4）；違規 → 不建 ref、不建 candidate（L1038）。無違規且 HEAD commit ≠ `LaunchRecord.launch_commit` → Core 以 `update_ref_cas` 把該 job 的分支 ref `refs/heads/thala/<claim>/<stage>/<attempt>` 建立／更新為 builder 的 HEAD commit（跨 UID 時帶 `safe.directory` 與 hooksPath 防護，§6.9.4；builder 自己不能寫共用 ref），再建 `Candidate{origin: JobOutput}`，在 harvest 交易內以 M1／M2 `CandidateChecks`（commit 存在、lineage、允許範圍、branch 規則、terminal 已收取）接受（L1036「agent 輸出的 commit」；owner 裁決 A 撤回 astra r2-3／r3-3 的 Core 代為形成 commit，§0.5-48）；檢查失敗時該分支 ref 依既有 `DeleteBranch` 清理。HEAD 等於 launch commit → 無產出，不建 ref／candidate。只採 HEAD commit：收取時未提交的工作樹變更不進 candidate（harness 提示與 stage contract 須明示「完成時 commit」）。
- planner：payload 解析為 `Plan`；harvest 交易後同 tick 以既有 `adopt_plan` 採信（M2 驗證含 gate pin、skill、plan review）。
- 形成後與結果同交易經完整 admission（`harvest_job_result`）；admission 失敗 → evidence 以 `accepted=false` 寫入（保留歷史）並 `Diagnostic::NonApplicableEvidence`。
- 測試：`v4_harvest_evidence_subject_and_provenance_from_job`（payload 自報另一 candidate／另一 model → 被忽略，evidence 綁 origin input）、`s11_4_llm_payload_without_hashes_is_applied`（#922）、`v4_stale_terminal_from_previous_attempt_refused`。

### 7.5 C5 selection parity（L241–250、L988、E2）

| fixture | 輸入（fake harness 腳本） | 期望 | 反例 | 平台 |
|---|---|---|---|---|
| F-C5-1 `c5_observed_model_mismatch_is_contract_violation` | 選定 `codex/m-a`，harness 輸出回報 `m-b` | `HistoryOnly([AgentModel])` → ContractViolation（Semantic）；candidate／evidence 不接受 | 以 m-b 結果更新 claim；自動改派掩蓋 | 兩平台 |
| F-C5-2 `c5_unobservable_identity_is_not_silent_success` | harness exit 0、無失敗標記，但原生協定輸出不含任何 model 資訊（或命令表無 `identity_pointer`）；payload 卻自報選定 model | `Failed(ContractViolation)`；evidence 不接受 | 回填選定值或採信 payload 而 Applied | 兩平台 |
| F-C5-8 `c5_payload_self_reported_model_does_not_override_native_identity` | 選定 `m-a`；fake harness 的原生協定事件回報 `m-b`，語意 payload 自報 `m-a` | observed＝`m-b` → `HistoryOnly([AgentModel])` → ContractViolation；candidate／evidence 不接受 | 以 payload 自報的 `m-a` 判定相符而 Applied | 兩平台 |
| F-C5-3 `c5_ignored_option_is_contract_violation` | harness stderr 含命令表中的「選項被忽略」標記 | `FailureMarker::OptionIgnored` → `ContractViolation` | exit 0 即 Completed | 兩平台 |
| F-C5-4 `c5_launch_time_model_rejection_is_model_unavailable` | harness 在產出前以「model 不可用」標記退出，**且不輸出任何 model 資訊**（真實樣態） | `ModelUnavailable` → Reassign（agent／infra failure，L984） | 當 ContractViolation | 共同 |
| F-C5-6 `c5_failure_without_identity_keeps_failure_class` | 表驅動：RateLimited／AuthRequired／WeeklyQuotaExhausted／ModelUnavailable 標記＋observed None | 各自 `Failed(<對應類別>)`、recovery 為 Wait／Blocked／Reassign，**不是** ContractViolation；不計入 retry_counts 的 Semantic | 失敗被 C5 攔成 ContractViolation → RetryExhausted（#1306） | 共同（domain） |
| F-C5-7 `c5_alias_table_exact_match_only` | 選定 `m-a`；觀測 `m-a`、別名表命中的 `m-a-2026-10-01`、未命中的 `m-a-preview`、前綴相同的 `m-ab` | 前兩者相等；後兩者 mismatch → C5 contract violation | 前綴或模糊比對放行 | 共同（domain） |
| F-C5-5 `c5_unknown_launch_placeholder_refused` | 命令表 `launch_argv` 含未知佔位符或缺 `{model}` | 設定載入即拒、該 harness doctor；不 launch | 以缺 model 的命令執行 | 共同 |

model 名稱比對（`c5_model_matches`）：觀測名與選定名**全等**，或 `(選定名, 觀測名)` 命中命令表 `model_aliases` 才算相等；其餘一律 mismatch，不做前綴、大小寫或日期後綴的模糊比對。adapter 在 `collect()` 中以別名表把觀測名正規化為選定名後才填 `observed_agent_model`；別名表為資料，屬技術事實（由 WP8 以已安裝 CLI 的實際輸出查明，查不到則留空、帶日期後綴的觀測名一律 mismatch），允許使用哪些 model 才是 owner 政策（§14.5）。

**實際 model 的可信來源**（astra r1-7；編排者暫定）：`observed_agent_model` 只能來自 harness 原生協定中的可信欄位——wrapper 擷取到 runtime 目錄（job 不可替換）的 `stdout.log` 中、由 harness CLI 本身輸出的結構化事件（例：codex 的 rollout 檔（經 stdout 的 `thread.started.thread_id` 連結）、claude `stream-json` 的 `assistant` 事件、agy `-p --output-format json` 的結果物件；codex 與 claude 的具體位置見 §8.2。C5 放寬：codex 身分來源為 harness 寫入的 rollout 檔而非 stdout，待 owner 覆核，§14.6 m3-wp8-r1-rulings (a)、m3-wp8-merge 後續 (2)），位置由命令表 `identity_pointer` 指定；**不得**取自 LLM 可控的語意 payload（job HOME 的 `payload.json` 或 payload 內任何 model 欄）。不可觀測 → §7.4.1 第 9 列 ContractViolation。各 harness 的 `identity_pointer` 是技術事實，由 WP8 以已安裝 CLI 查明（不是 owner 輸入），WP8 驗收附查明證據（命令、版本、輸出樣本片段，帳號識別遮蔽）。殘餘：agent 執行的工具命令若能寫入 harness 自己的 stdout fd 而偽造頂層協定事件，屬 harness 的協定隔離問題，M3 以「只解析協定層欄位、忽略訊息內文」縮小，不宣稱完全防偽。

ModelMismatch 與 ContractViolation 的分界（Q-28）：harness 在**產出任何 candidate／evidence 前**明確拒絕或回報無法使用指定 model → `ModelUnavailable` → Reassign；**有產出**而實際 model ≠ 選定 → C5 contract violation。adapter 不直接產生 `FailureClass::ModelMismatch`（保留 M1 表，不翻案）。

gate job（`LaunchKind::Gate`）：不呼叫任何 harness、沒有 model 產出被消費，C5 的比對對象不存在；`agent_model` 與 `resolved_agent_model` 皆為 `AgentModel::local_gate()`（固定值，表示「本機 gate、無 model」，不是觀測），verdict 只看 exit code。這是唯一不以觀測填 resolved 的路徑，以 `LaunchKind` 機械區分、不是 silent success（無任何 model 輸出進入 claim）。

**本機 gate 不受訂閱可用性影響**（astra r1-19；Q-29，編排者暫定）：不使用 model 的本機 gate stage 不選 harness、不查 quota、不佔訂閱 slot——以 additive 方式修改 M1 選模（§13.2 第 13 列）：推導對「outputs 全為 `StageOutput::Evidence{gate}`」的 stage 直接以 `AgentModel::local_gate()` 產出 ReadyJob，不呼叫可用性判定、不檢查 `allowed_agent_models`；`launch_recheck_for` 的 `authorization_applies`／`agent_model_eligible` 對 gate job 依 §4.4 的例外；全域 slot 與 worktree 容量仍照計（§7.2.3）。M1／M2 其他以 `allowed_agent_models` 驗 `job.agent_model` 的點由 WP1 逐一 grep 列入 §14.6 並同樣 additive 例外。

### 7.6 failure taxonomy 分類（L966–984）
- adapter `collect()` 依 `harness/<name>.json` 的 `markers`（stderr 子字串或結構化錯誤碼 → `FailureMarker`）抽標記；`classify_failure` 純函式決定 `FailureClass`；`FailureClass::recovery()` 沿 M1（m1 §13.4、wp6-dev-01：ExecutorConfig → Blocked）。
- 對照表為資料：初版只放 §19A L2441–2451 的已知樣態（Codex sandbox panic → SandboxDenied；reset 時間藏在文字 → RateLimited＋解析 retry_after，解析失敗則 None；config 損壞後 400 → ConfigInvalid；agy 403 → AuthRequired；timeout 由 Core 時鐘判定），其餘待 owner 補（Q-22）。無標記且 exit≠0 → Unknown（Semantic，不改派；fail-closed）。5h 耗盡 → `FiveHourExhausted` 標記 → `ModelUnavailable`（taxonomy 無 5h 類，不新增；Q-28）＋Quota `five_hour_exhausted=true`。 agy 的 403 不再對應 AuthRequired，現行規則見 `docs/agy-quota-markers.md`。

| fixture | 輸入 | 期望 recovery | 反例 | 平台 |
|---|---|---|---|---|
| F-T4 `s11_8_classifier_table_covers_every_marker` | 每個 `FailureMarker` 單獨、與 timed_out／killed 組合（proptest） | 依優先序得唯一 FailureClass；`recovery()` 與 M1 表一致 | 同輸入兩種結果 | 共同（domain） |
| F-T5 `s11_8_unknown_nonzero_exit_is_semantic_not_reassign` | exit 3、無標記 | Unknown → Semantic | Reassign 掩蓋 | 共同 |

### 7.7 #1306／#1307／#1338 live regression（L2108、L224–225）

| fixture | 輸入 | 期望 | 反例 | 平台 | 重啟者 |
|---|---|---|---|---|---|
| F-R1 `c3_1306_live_recoverable_failures_never_block` | builder stage（無候選輸入，`expected_build=None`）；`authorization.retry_limit = 3`（預設 2 時 Timeout＋ProcessCrash 兩次 Retry 計數會依 M1 合法得 `Blocked{RetryExhausted}`，那不屬 #1306 範圍）；fake harness 依序回 RateLimited（retry_after 5）、Timeout、WeeklyQuotaExhausted、ProcessCrash，**失敗時一律不輸出 model 資訊**（真實樣態） | 下一步分別為 `Waiting(RateLimitRetryAfter)`、ReadyJob(attempt+1)、ReadyJob(換訂閱)、ReadyJob(attempt+1)；全程不出現 Blocked；對外字串不含「需要人工」類詞 | 任何一步為 Blocked 或 ContractViolation；出現 needs-human 字樣 | 兩平台 | — |
| F-R2 `c3_1307_long_job_does_not_block_control_plane` | claim A 的 job sleep 60 s；期間 submit claim B、`thala status`、monitor `Subscribe` | B 的 job 在 A 結束前被 launch；`thala status` 回應 < `status_budget`（測試參數，預設 2 s）；monitor 每個 tick 的事件都送達；10 個 tick 時間戳最大間隔 < `tick_gap_budget`（測試參數，預設 3 s） | B 等 A 結束才派；status 卡住 | 兩平台 | — |
| F-R3 `c3_1338_live_restart_always_has_exit` | 三張 claim 分別處於 running job、等待 harvest、AskMainAgent；同時 kill daemon 與 Core；test harness 重啟 | 每張未結案 claim 的 status 下一步非空；對 status 顯示的 action（即 Core 的 effective NextStep）呼叫 admit 全部成功（#1170 同源）；running job 未被殺 | 任一 claim 無下一步；所有 recovery action 都被拒（無出口） | 兩平台 | test harness |
| F-R4 `c3_1170_live_status_shows_exactly_admittable_actions` | 隨機推導情境（10 個具名＋proptest） | status 的 action 集合 ＝ `projection::admit` 對 effective NextStep 接受的集合（含有 pending Ready 的情境；皆來自同一份 derived view） | status 建議 admission 必拒的 action | 共同 | — |

#1307 的定義沿用計畫 L2108 原文「長 job 不堵 control plane」（§0.5-14）；F-R2 的兩秒／三秒是可注入的測試參數（`THALA_TEST_*` 由 test harness 讀取），不是新的出關門檻。另見 F-R5（單一 harness 的免費命令卡住時，status、cancel 與其他 claim 的 launch 不被拖延，§8.7）。既有純 fixture（`c3_1306_mechanical_failure_not_blocked`、`c3_1338_restart_reconcile_has_exit`、`c3_1170_projected_action_is_admitted`）保留不改。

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
- 寫入：`GateRecord{gate, source_commit: base, content_digest, created_seq}` → `insert_gate`（同 digest 冪等；同 (id, revision) 不同內容 → 拒並 diagnostic）。`runner=cargo-test` 的 gate 在寫入前以 `split_cargo_test_args(how_to_execute)` 驗證可由 runner 忠實執行（§7.4.2 CargoTest 第 (0) 步），不符 → 不寫入、diagnostic「gate 命令無法由 runner 忠實執行」（astra threat-A 3；F-1302-22）。
- gate job：stage outputs 全為 `StageOutput::Evidence{gate}`（混合 outputs 的 stage 走 Harness 並照常選模；與 §13.2 第 13 列同一判準，§14.6 m3-wp1-scope）→ `LaunchKind::Gate{gate: pinned identity, command: how_to_execute, required_environment, runner}`，`agent_model = AgentModel::local_gate()`（不選 harness、不查 quota，§7.5、Q-29）；`runner` 為 Some → 受信任 gate runner（§7.4.2）；None → wrapper 以 §6.2.2 的保真前置在 worktree cwd 以 shell 執行（evidence 無法綁 build id）；不呼叫 harness、不 materialize skill 需求檢查（job HOME 仍建立）。
- `required_environment` 為資料：M3 只解讀 `KEY=VALUE` 行（加入 job env；不得覆寫 `PATH`、`HOME`、`CARGO_TARGET_DIR`）、`runner=cargo-test`／`runner=worktree-exec` 行與 `package=<module>` 行（WorktreeExec 宣告被測 package，可多行，owner 裁決 A；astra threat-A 3 刪除 `runner-args=` 行：CargoTest 的建置與測試參數單一來源為 `how_to_execute`，出現 `runner-args=` 行 → 拒收並 diagnostic，避免兩處宣告不一致；r2 的 `load-probe=` 行已刪，astra r3-5：出現時與其他文字同樣只寫入 launch.json 供稽核；§7.4.2；m2 §13.3 L1651 要求的「安裝來源為 worktree」以受信任 runner 落地，astra r1-5 刪除合成稿的 `exec=`／`artifact-dir=` 宣告），其他文字原樣寫入 launch.json 供稽核。

| fixture | 期望 | 反例 | 平台 |
|---|---|---|---|
| F-G1 `s8_2_gate_bootstrap_reads_target_base_not_worktree` | candidate worktree 改 `.thala/gates/unit.json` 降低標準 → gates 表仍為 base 版本；`gate_self_modification` 觸發提問 | 寫入 candidate 版本 | 兩平台 |
| F-G2 `s8_2_gate_file_id_mismatch_rejected` | 檔名 `unit.json`、內容 id `lint` → 不寫入、diagnostic | 寫入 | 共同 |
| F-G3 `s8_2_gate_job_runs_command_without_harness` | gate stage launch（一案無 `runner=`、一案 `runner=worktree-exec`）：前者 argv 為 shell＋gate 命令、後者由 runner 以 toolchain python3（`-B`＋受信任 bootstrap，一般執行並記錄宣告 package 的載入位置）啟動 worktree 內 tracked 腳本；fake harness 執行計數為 0；evidence verdict 依 exit；`agent_model == AgentModel::local_gate()` | 呼叫 agent harness | 兩平台 |

### 7.10 git 操作接線（Resync、CreateCandidateRef、DeleteBranch、FormShipCandidate）
- Core 處置 `GitOperation` intent：`insert_git_operation` → `GitOperationPort::execute`（thala-git）→ `record_git_operation_result`；`OutcomeUnknown` → 下一 tick 依 M1 reconcile 規則對帳，不重送。每 tick 對帳未完成的 git 操作（有 intent 無結果，或 `OutcomeUnknown`）：依 M1 reconcile 規則核對實際 ref／commit／tree 與請求，補寫 Succeeded 或 Failed 與相關 facts，不得直接重送（§14.6 m3-wp10-r7 (c)）。`record_git_operation_result` 對成功的 `CreateCandidateRef` 同交易插入 `candidate_refs`（created_by 為該操作，比照 Resync；既有「操作成功但缺登記」由對帳補登，冪等；§14.6 m3-wp10-r7 (a)）。git 操作在交易外執行（交易內不得 spawn）。
- Resync（m2 §13.3 L1655；m2-adv-08；§14.6 m3-wp4-resync-child）：子代 id 必須是 M1 身分（`Digest(claim, tree, base)`，`Candidate::new`），而 tree 在執行前未知，故 Core 在 intent 時先以 thala-git 的唯讀 `resync_preview(source_commit, new_base)` 取得子代 tree、work_diff 與所用的 merge base（`git merge-base --all <source_commit> <new_base>` 必須恰好一個，否則不可 Resync；`git merge-tree --write-tree <new_base> <source_commit>`，git ≥ 2.38、不帶 `--merge-base`；只寫 tree 物件、不動 ref 與工作樹；衝突 → 不發 Resync，依 M2 衝突規則處理），且 **preview 回報的 merge base 必須等於 candidate 身分的 base**，不等即依保守規則不發 Resync、依 M2 規則處理（可能原因：目標分支被改寫，或目標已含 candidate 的部分提交；相等也不代表目標未改寫，只代表三方合併以 candidate base 為基準；astra WP5 第 3 輪），再以 `Candidate::new` 算出子代 id，寫入 `child_candidate` 與 `expected_result = ResultTree(tree)`；thala-git `execute(Resync)` 以同一函式（同樣的 merge-base 檢查與 merge-tree 命令，不以直接 parent 代替 merge base）產生 commit，tree 與 `expected_result` 不符 → Failed（不建 ref），相符 → 同一次 `execute` 內以 CAS 建立 `refs/thala/candidates/<claim>/<child>`（ref 建立失敗 → 整個操作 Failed，不留無 ref 的子代；重試時既有 ref 指向同一 commit 則沿用）；store `record_git_operation_result` 以 receipt 建子代 Candidate，驗證其 id 等於請求的 `child_candidate`（不符 → 交易拒絕、`InvalidData`），同交易寫子代與 `candidate_refs`（§5.3 放寬的 insert guard）。測試 `m2_adv_08_resync_child_ref_written_in_same_operation`（gc 後讀回）。
- Merge（Q-16；astra r1-Y1，編排者暫定）：**不在 M3**。本機受保護 ref update、`MergeReceipt` 保存與 live `reconcile_merge`（V8）延至 M4（L2152「live merge queue CAS、V8 actual tree reconcile」）；M3 的 `Merge` 仍回 `Failed{ProviderRejected{code:"m2-not-implemented"}}`，`git_unimplemented_operations_are_rejected_not_unknown` 不改。推導走到 Merge 的 claim 依 M1／M2 規則呈現（下一步非空），M3 的端到端 claim 以 `thala cancel` 結案。
- `CreatePullRequest`／`CloseIssue`／`Archive`：仍回 `Failed{ProviderRejected{code:"m2-not-implemented"}}`（Q-16、Q-37）。Archive 的子代 ref（m2-adv-08 後半）隨 Archive live 再推。
- Core 選用「最新形成」的 ShipCandidate 時，以 `(created_seq, id)` 最大者為準；Core 重建時以 `requested_seq` 作為形成順序（依 m3-wp10-r15-rulings）。
- crash 切點：`CrashPoint::GitAfterRefUpdateBeforeResult`（K7；CreateCandidateRef 的 ref 已寫、結果未寫回）。

---

## 8. agent discovery 與 fallback

### 8.1 範圍與時機（L1004–1018、L2100、L2124；Q-01）
- M3：每個 agent 介面的 `discover()` 回六欄（`DiscoveryRecord`）；觸發點只有四種，全部經 daemon 的 **discovery 工作**（`src/discovery.rs`；`discovery_concurrency` 個 thread、每條免費命令 timeout 10 s、同一 harness 同時至多一個盤點）執行，daemon 迴圈只排入佇列、**不等待結果**（astra r1-17）：(1) daemon 啟動盤點；(2) 失敗觀測到期（`valid_until_unix <= now`，§8.4）後的免費重新盤點；(3) launch 前額度重讀（§6.3 第 2 步；snapshot 早於 `launch_quota_max_age_secs` 才重讀，重讀完成前該 job 本輪略過）；(4) 主 agent 的 `thala refresh --agents`（CLI 程序內以同一 adapter 程式碼、同樣的有限併發與 timeout 執行並寫 snapshot）。真實 job 結果回寫見 §8.5。
- 結果一律經合併後以 `insert_snapshot_if_changed` 寫入：AgentCapability 經 `merge_discovery`、Quota（逐 (subscription, agent_model)）經 `merge_quota_observation`，兩者在同一交易寫入（Unknown 不抹除尚有效的失敗觀測，astra r2-8）；`thala status` 只讀 durable snapshot 並標鮮度（§8.7）。
- M4：容器內定期刷新、pi（L1012、L2142、L2144）。

### 8.2 三 harness 命令表（`harness/<name>.json`；計畫未定義，§22 L2766、§22.5 L2822；Q-22）
命令字串為資料，可改不改碼；adapter 只執行表內 argv（白名單）。表外一律拒絕 spawn。**技術欄位的出貨預設由編排者以本機已安裝 CLI 查明**（2026-10-10，只執行 `--version`、`--help`、登入狀態與 model 清單指令，0 付費呼叫；帳號識別已遮蔽、不入 repo）；未查明的技術事實由 WP8 以已安裝 CLI 查明（查不到記未知，fail-closed）；只有政策項留給 owner（§14.5）。

| harness | 執行檔（可注入 env） | Version（樣本） | LoginStatus（樣本） | FreeQuota | `models`（宣告清單，owner 10-08 裁決） | identity_pointer | skill 交付／usage 回報 | credential_files | dispatch_enabled |
|---|---|---|---|---|---|---|---|---|---|
| codex | `THALA_CODEX_BIN`（預設 `codex`） | `["--version"]`（`codex-cli 0.161.0`） | `["login","status"]`（純文字 `Logged in using ChatGPT` → LoggedIn；未登入樣本由 WP8 以 temp HOME 取得） | 無命令 → `quota_readable=false` → `AvailableQuotaUnknown`（§17.2） | `gpt-6-luna`（builder，effort xhigh）、`gpt-6-astra`（對抗審查） | `codex-rollout:turn_context.payload.model`：經 stdout 的 `thread.started.thread_id` 連結 job HOME 下 `CODEX_HOME`（預設 `<job HOME>/.codex`）的 `sessions/YYYY/MM/DD/rollout-*-<thread_id>.jsonl`；所有 `turn_context` 紀錄的 `payload.model` 必須一致，缺檔、多檔或不一致即不可觀測（§14.6 m3-wp8-r1-rulings (a)） | `materialized_directory`／`true`（E4 實機 2026-10-15：`launch_argv` 的 `{skills}` 掛載目錄；job 內以讀檔工具使用 skill 並於 payload 回報，§14.6 m3-e4-prep-rulings (d)） | `.codex/auth.json`（相對 `credential_source_home`；owner 裁決 2026-10-10） | true |
| claude | `THALA_CLAUDE_BIN`（預設 `claude`） | `["--version"]`（`2.1.296 (Claude Code)`） | `["auth","status"]`（JSON；adapter 只取 `loggedIn`、`authMethod`、`subscriptionType`，其餘欄忽略） | 無命令（只有互動 session 內的 `/usage`，不可用）→ 同上 | `claude-haiku-5-5`（builder）、`claude-sonnet-5-5`（reviewer） | `assistant:/message/model`：`stream-json` 主迴圈 `assistant` 事件（無 `parent_tool_use_id`）的 `message.model`，全部一致才採用；`system/init.model` 只作設定值對照（§14.6 m3-wp8-r1-rulings (b)） | `materialized_directory`／`true`（E4 實機 2026-10-15：`--add-dir {skills}` 掛載；§14.6 m3-e4-prep-rulings (d)） | `.claude/.credentials.json`（owner 裁決 2026-10-10；只在 OS keychain 時以指向取代複製並記 doctor `CredentialNotCopied`，§9.4） | true |
| agy | `THALA_AGY_BIN`（預設 `agy`） | `["--version"]`（`1.3.2`） | 無命令（`--help` 未列）→ `LoginState::Unknown`（計畫 §17.2：視同可用並標「登入未知」） | 無命令 → 同上 | 不宣告（M3 不派工） | 未定 | 未定 | 無（不派工） | **false**：M3 只 discover、不派工（owner 裁決 2026-10-10，§14.5） |

非互動執行（`launch_argv` 範本，WP8 定稿；§14.6 m3-wp8-r4-rulings (a)(b)）：codex `exec --json -m {model} --skip-git-repo-check --sandbox workspace-write -`；claude `-p --model {model} --output-format stream-json --verbose --permission-mode acceptEdits --add-dir {skills}`（權限旗標為 E4 實機必要，§14.6 m3-e4-prep-rulings (d)：無旗標時 harness 無法寫入 payload.json；`{skills}` 為允許的佔位符；兩者 prompt 一律經 stdin 交付，`-` 或未給 prompt 參數時從 stdin 讀；prompt 不進 argv）；agy `-p --model {model} --output-format json`（M3 不派工）。`{prompt}` 佔位符展開為 prompt 檔的絕對路徑（不讀內容）；`dispatch_enabled` 為 true 的出貨表不得含 `{prompt}`，載入時靜態檢查並由 F-Z3 覆蓋。付費旗標／子命令黑名單（§8.2 規則 (4)）：codex `exec`、`e`、`review`；claude `-p`、`--print`、`--prompt`；agy `-p`、`--print`、`--prompt`（agy `models` 列舉需連線且不屬 L1014 四種免費訊號，不使用，§0.5-23）。

規則（fail-closed、不猜）：
- 執行檔不存在 → `cli_present=false`，其餘欄 unknown／空 → `decide_availability` = `UnavailableDoctor`。
- 命令 exit≠0 或輸出不可解析 → 該欄 None／Unknown／false；不由其他欄推測。
- 每條命令 timeout 10 s；逾時視同失敗。
- 子程序環境：`env_clear` 後只帶 `PATH`、（Windows）`SystemRoot`／`TEMP`、設定檔明列的鍵；`HOME` 取 `RuntimePaths.credential_source_home`（production 為使用者 HOME 以讀登入狀態；測試為 temp HOME）。
- 設定驗證（載入時的靜態檢查 `harness_table_free_commands_valid`；不通過 → 拒絕載入該表並記 doctor `AgentUnavailable`）：(1) `launch_argv` 必含 `{model}`、佔位符只允許六種（F-C5-5）；(2) 免費命令（Version／LoginStatus／FreeQuota）不得含任何佔位符；(3) 免費命令的 argv 不得含 `launch_argv` 中任何非佔位符的 token（例：codex 的 `exec`、claude 的 `-p`／`--print`）；(4) 每個 harness 在程式碼內寫死一份已知付費旗標／子命令黑名單（見上），命中即拒；(5) 免費命令的每個參數必須符合 `^-{1,2}[A-Za-z0-9][A-Za-z0-9_-]*(=[A-Za-z0-9._/-]+)?$` 或屬白名單子命令詞（`login`、`status`、`auth`、`whoami`、`usage`、`limits`、`version`），不得含自由文字（例：寫死的 `"ping"`、`hi` 一律拒絕）。這些規則把「表內命令是否付費」由 owner 斷言加上機械防線，但仍不能證明真實 CLI 的免費命令不計費（§8.3 第 4 點）。

### 8.3 零付費證明（L1014、L1557 #1312、E3）
1. 型別：`DiscoverySignalKind`／`HarnessCommandKind` 沒有任何送 prompt 的變體；`discover()` 簽名只拿得到 `HarnessCommandTable`＋`CommandRunPort`。
2. 模組：`launch_argv` 與 discover 分屬不同函式；行為以第 3 點的 argv 與付費計數驗證（原字串 lint 已刪，astra r1-Y5）。
3. 執行：fake harness 記錄每次被呼叫的 argv 到 `<temp>/argv.log`；測試斷言 discover 期間的 argv 集合 ⊆ 命令表，且付費計數（收到 prompt 檔或 launch 旗標的次數）＝0。
4. 真實 harness：出貨表的免費命令只用 `--version` 與登入狀態查詢（編排者已以本機 CLI 實測，0 付費呼叫）；計畫未定義機械證明真實 CLI 不計費的方法（Q-22）；§8.2 的靜態檢查擋下「表內命令本身送 prompt」這類出貨資料錯誤，避免 F-Z1 對錯誤命令表同義反覆地通過（argv ⊆ 表、fake 不計費）。

| fixture | 輸入 | 期望 | 反例 | 平台 |
|---|---|---|---|---|
| F-Z1 `s11_12_zero_paid_calls_argv_subset_of_command_table` | 三 harness 的 fake CLI；跑啟動盤點＋10 次 launch 前重讀＋觀測到期重新盤點＋`thala refresh --agents`＋`thala status` | argv.log ⊆ 表；付費計數 0；`thala status` 不產生任何 argv | 任何 argv 不在表內；出現 prompt 檔參數 | 兩平台 |
| F-Z2 `s11_12_table_outside_command_refused` | 測試以 `CommandRunPort` 直接要求表外 argv | adapter 回錯、不 spawn | spawn | 共同 |
| F-Z3 `s11_12_shipped_harness_tables_free_commands_disjoint_from_launch` | 掃描 repo 內 `crates/thala-daemon/harness/*.json` 全部出貨表；另以反例表（LoginStatus 寫成 `["exec","ping"]`、`["-p","hi"]`、含 `{prompt}`、含自由文字參數） | 出貨表全部通過靜態檢查；四個反例全部被拒、doctor 列出 | 寫死字面 prompt 的免費命令被載入 | 共同 |

### 8.4 可用性判定（§17.2 L1541–1557；單一張表；G15）
- `availability_inputs(record, subscription, model, quota)` → `SubscriptionAvailability` → 既有 `decide_availability`。daemon／Core／CLI 不得有第二套門檻（以 `s11_12_status_agents_equal_availability_table` 的行為比對證明 status、派工與判定表同源；原字串 lint 已刪，astra r1-Y5）。
- **觀測時間、有效期與優先序**（astra r1-13；§17.2 L1541–1557 的「何時再看」欄；編排者暫定）：每筆失敗觀測帶 `observed_unix` 與 `valid_until_unix`——RPM／TPM 限流 → observed＋retry-after（L1551）；weekly <10%／耗盡、5h 耗盡 → provider 回報的 reset 時間；無 reset（含 FreeQuota 無命令、真實 job 回 quota 錯誤）→ observed＋3600（L1547「都沒有則 1 小時後再試」）；真實 job 回 AuthRequired → `login=LoggedOut`、`login_failure_valid_until_unix`＝observed＋3600（L1553「憑證或安裝變更後重新盤點」；有 LoginStatus 命令者重新盤點得 LoggedIn 即覆蓋）。優先序：已知值覆蓋舊值；**Unknown／不可讀的 discovery 結果不得抹除尚有效的失敗觀測**（登入由 `merge_discovery`、額度由 `merge_quota_observation`，astra r2-8）；但被保留的只有額度欄與其時間欄，`credential_ok`／`cli_present` 一律由同交易合併後的最新 `DiscoveryRecord` 重建，新觀測到的未登入或 CLI 消失立即生效（astra r3-6，F-A14）。到期：`effective_availability(stored, now)` 把到期的失敗觀測視為未知（weekly unknown → `AvailableQuotaUnknown`；登入 → Unknown → 視同可用），daemon 同時把該 harness 排入免費重新盤點（§8.1 觸發點 (2)），因此 Waiting／Blocked 不會因「不再 launch 就不再重讀」而永久停住。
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
| F-A11 `s17_2_unknown_quota_no_reset_recovers_after_one_hour` | 無 FreeQuota 命令；真實 job 回 WeeklyQuotaExhausted（無 reset 時間）；注入時鐘前進 3599 s 與 3601 s；另一案 RateLimited retry_after 30 → 時鐘前進 31 s | 3599 s 時 SkipToNext（或 WaitingOnly）；到期後 `effective_availability` 得 AvailableQuotaUnknown／Available、daemon 排入一次免費重新盤點、下一 ReadyJob 可回到該訂閱 | 永久 exhausted／Waiting；到期不重新盤點 | 共同 |
| F-A12 `s17_2_unknown_discovery_does_not_erase_valid_failure_observation` | 真實 job 回 AuthRequired（LoggedOut，有效期內）後，啟動盤點／refresh 的 LoginStatus 命令逾時（Unknown）；另一案 FreeQuota 不可讀而先前 RateLimited 仍有效 | 合併後仍為 LoggedOut／RateLimited（有效期內）；到期後才回 Unknown；LoginStatus 回 LoggedIn 時立即覆蓋 | Unknown 抹除有效失敗觀測而立即再派同訂閱 | 共同 |
| F-A13 `s17_2_valid_rate_limit_survives_unreadable_quota_through_persisted_snapshot` | store 已有有效期內的 RateLimited Quota snapshot（retry_after 300）；discovery 工作執行 FreeQuota 回不可讀（另一案逾時），經實際寫入路徑（`merge_quota_observation` → `insert_snapshot_if_changed`）後以 `load_claim_facts_with_runtime` 重載 | 最新 Quota snapshot 仍為 RateLimited，reset／retry-after／有效期欄保留；`decide_availability` 仍 WaitingOnly；有效期到期後重載得 AvailableQuotaUnknown 並排入免費重新盤點（astra r2-8） | 不可讀觀測寫成 unknown 而立即再派同訂閱；合併後遺失 retry-after | 共同 |
| F-A14 `s17_2_valid_rate_limit_with_new_logged_out_or_missing_cli_is_unavailable_doctor` | store 已有有效期內的 RateLimited Quota snapshot（`credential_ok=true`、`cli_present=true`）；discovery 工作得 (a) LoginStatus 回未登入、(b) 執行檔消失，兩案 FreeQuota 皆不可讀；經實際寫入路徑（`merge_discovery`＋`merge_quota_observation(prev, None, &merged_discovery, now)` 同交易 → `insert_snapshot_if_changed`）後重載 | 最新 Quota snapshot 的 retry-after 與有效期保留，但 `credential_ok=false`（(b) 另 `cli_present=false`）；`decide_availability` 得 `UnavailableDoctor`；`thala status` 的該 agent、推導（改派他訂閱或 `Blocked{NoEligibleAgentModel}`）與 `launch_recheck_for` 的 `agent_model_eligible=false` 三者一致；doctor `AgentUnavailable`（astra r3-6） | 合併保留舊的 `credential_ok`／`cli_present=true` 而得 `WaitingOnly`，有效期一到即再派已登出的訂閱 | 共同 |

### 8.5 真實 job 結果回寫（L1539、L1547）
harvest 得到下列結果時，Core 同交易寫新 snapshot（`quota_after_job`；只寫有變化者；每筆帶 `observed_unix` 與 `observation_valid_until` 算出的有效期，§8.4）：`WeeklyQuotaExhausted` → Quota（weekly 0）；`WeeklyQuotaLow` → Quota（weekly 9，表示 <10%）；`FiveHourExhausted` 標記 → Quota（`five_hour_exhausted=true`）；`RateLimited` → Quota（retry_after）；`Auth` → AgentCapability（該 harness `login = LoggedOut`）。成功的真實 job → 該 harness 的 `signals` 加 `RealJobResult`。

| fixture | 期望 | 反例 | 平台 |
|---|---|---|---|
| F-A9 `s17_2_real_job_quota_error_marks_exhausted` | quota unknown → job 回 WeeklyQuotaExhausted → 新 Quota snapshot → 下一 ReadyJob 換訂閱 | 繼續派同訂閱 | 共同 |
| F-A10 `s11_12_credential_removed_reflected_on_rediscover`（S1 範圍測試；不是 M3 出關門檻，Q-45） | fake 登入翻轉為未登入 → `thala refresh --agents` → `thala status` 該 agent 標不可用且鮮度為刷新時間 | 仍顯示可用 | 兩平台 |

### 8.6 skill 支援與 eligibility（L807）
命令表 `dispatch_enabled == false`（agy 在 M3）→ `agent_model_eligible = false`（只 discover，§8.2）。stage 有 required skills（名稱或 digest）且該 harness `skill_support != MaterializedDirectory` → `agent_model_eligible = false`（不派給它）；`Unknown` 同樣不合格（fail-closed）。同理，命令表 `skill_usage_reporting == false`（harness 無法回報實際使用的 skill）也不合格（§9.6.1 L858「每個 job 都有實際 skill 使用紀錄」；§0.5-28、Q-44 暫定）。全部 harness 都不合格 → `Blocked{NoEligibleAgentModel}`。gate job 不檢查 skill 支援。測試 `s9_1_discover_skill_support_gates_eligibility`、`s9_6_unreported_usage_harness_ineligible_for_required_skill_stage`。

### 8.7 status 一致性與鮮度（E3；astra r1-17）
- `thala status`：**不執行任何 discover**，立即以 monitor 查詢 `Status`＋`RuntimeStatus` 回 durable snapshot（L1420：查詢只讀 SQLite），每列附 `observed_unix`（`AgentStatusView`）與 `scanned_unix`（`SkillStatusView`），render 為「N 秒前觀測」；未盤點 → 「尚未盤點」。要立即刷新，主 agent 用 `thala refresh [--agents] [--skills]`（§10.7.7）：在 CLI 程序內以同一 adapter 程式碼、有限併發（`discovery_concurrency`）、每條命令 timeout 10 s 執行並經 `merge_discovery`／`merge_quota_observation` 與 `insert_snapshot_if_changed` 寫入；daemon 的 discovery 工作同理（§8.1）。單一 harness 的命令卡住只拖延該 harness 的刷新，不拖延 status、cancel 或其他 claim 的 launch。
- `RuntimeStatusView.agents` 的每一列 ＝ 以最新 snapshot 經 `effective_availability`→`availability_inputs`→`decide_availability` 對每個 (subscription, agent＋model) 的結果與固定文字 label；manager 在同一狀態下只會派 label 為「可用」「額度未知」或「登入未知」的 agent＋model。model 清單只來自命令表宣告（L1014 不含 model 清單命令，§0.5-23），因此每列另帶 `verified`：該 model 曾在此 harness 的真實 job 中被觀測（Applied 且 resolved＝選定）才為 true，否則 status 顯示「未驗證」——L1018／E3 的「與實際可用性一致」以此誠實呈現，不把設定斷言當觀測（`s11_12_declared_model_without_observation_is_labelled_unverified`）。
- fixture `s11_12_status_agents_equal_availability_table`：七種 fake 狀態（正常／未登入／缺 CLI／5h 耗盡／weekly 9%／quota 未知／限流）× 三 harness，經 `thala refresh --agents` 後 status 列出的 agent／model 與 label 逐列等於同一真值表，且同一狀態下派工結果與 label 一致；`s11_12_discover_reports_six_fields_per_harness` 逐欄比對 fake 真值。

| fixture | 輸入 | 期望 | 反例 | 平台 |
|---|---|---|---|---|
| F-R5 `s11_12_stuck_harness_does_not_delay_status_cancel_or_other_launch` | codex fake 表內定義的全部免費命令（codex 表無 FreeQuota 命令；LoginStatus 為其一，§14.6 m3-wp13-r1 (a)）sleep 60 s（timeout 10 s）；同時 claim A（codex）需要 launch 前重讀、claim B（claude）有 Ready job、claim C 執行中；期間 `thala status`、`thala cancel C` | status 在 `status_budget`（測試參數，預設 2 s）內回 durable snapshot 並標 codex 鮮度；C 的取消在下一輪 daemon 迴圈完成；B 在 codex 命令逾時前已 launch；A 待重讀逾時（記不可讀 → AvailableQuotaUnknown）後才 launch；daemon 迴圈間隔不超過 `tick_gap_budget` | status、cancel 或 B 的 launch 等待 codex 的 timeout | 兩平台 |

---

## 9. skill 掃描／驗證／digest／materialization／used_skills

### 9.1 掃描根目錄與時機（L835–838；Q-02）
- skills root 由 `RuntimePaths.skills_root` 注入（production 預設 `$HOME/.agents/skills`，只在 bin main 解析；測試一律 temp 目錄，lint `daemon_reads_env_only_in_bin_main`）。
- 時機與執行者（§0.5-24、§0.5-34；astra r1-Y4，編排者暫定）：掃描者為 **Core**（與主 agent 的 `thala refresh --skills`；daemon 不掃描），時機只有三種：(1) Core 啟動時；(2) **形成新 ReadyJob 前**——Core tick 的 effective actions 中 `dispatch` 集合非空時先掃描，清單 digest 改變則重新載入 facts、重推導一次再派工（§7.1 第 6 步）；(3) `thala refresh --skills`。理由：新 job 的 `InputManifest.skill_list_digest` 在推導時取最新 SkillList snapshot（m1 L1442），jobs 綁定欄不可變（`jobs_binding_immutable`），所以「下一個 job 看見新 skill」只要求在形成新 ReadyJob 前掃描（E4-2），不需要每 tick 全樹掃描；已 dispatch 的 pending Ready 列沿用其綁定。這偏離計畫 L835「daemon 啟動時與定期掃描」的執行者，但不再提前 M4 L2142 的「定期」刷新（Q-02）。閒置期間 status 顯示的清單可能較舊，以 `SkillStatusView.scanned_unix` 標示鮮度並提供 `thala refresh --skills`。daemon 只在 launch 時做 pinned 清單與快取存在性重查與 materialization（§6.3、§9.4）。多 UID 模式下 `skills_root` 與 `skill_cache_root` 必須對 Core UID 可讀（快取由 Core UID 寫、daemon（root）讀）；啟動檢查不符 → doctor `SkillInvalid`（detail「skills 目錄無法讀取」）。
- digest 未變不寫新 snapshot（`scanned_seq` 不進 digest，`crates/thala-domain/src/skill.rs:31–35`）。每次掃描一律全量重算 digest（合成稿的 (size, mtime, ctime) 加速快取與每 60 tick 全量重算隨掃描頻率下降而刪除，astra r1-Y4）。不做 filesystem watch（L2840）。

### 9.2 manifest 最小格式與 digest 範圍（§22.6 L2834；計畫未定義，待 owner）
- entry＝skills root 的直接子項（目錄或指向目錄的 symlink）；必有 `SKILL.md`，YAML frontmatter `name:`、`description:` 為名稱與說明來源（只解析單行字串值）。
- 驗證（每條 → `SkillInvalidReason`）：缺 SKILL.md；frontmatter 缺 name／description；frontmatter name ≠ 目錄名（**逐 byte、大小寫敏感**，兩平台一致）；懸空 symlink；讀取失敗；skill 目錄樹**內部**的 symlink 解析到該 entry 解析後的目錄之外（掃描器據此填 `symlink_outside_root` → `TargetOutsideRoot`，避免把 skill 外的檔案帶進快取）。**entry 本身**（skills root 的直接子項）可以是指向 skills root 外的 symlink：owner 裁決 2026-10-10 以 symlink 登記既有安裝（conventions repo、custom-skills repo、plugin 安裝目錄；§9.7；本機 `$HOME/.agents/skills` 的 entry 多數即為此形式），authority 是掃描當下內容的 digest 與內容定址快取，不是 symlink 本身（L805）。
- digest 範圍：整個目錄樹的一般檔（相對路徑 `/` 分隔、NFC、排序；跟隨 symlink 取內容不取連結字串），排除 `.git/`、`__pycache__/`、`*.pyc`、`.DS_Store`（排除在掃描時套用：被排除的檔不進 `SkillDirectoryFacts.files`，也永不被複製進快取或 skill 掛載目錄，§9.4）；`skill_content_digest = Digest::of(&files)`，每檔記 (路徑, 檔案 bytes 的 SHA-256（沿 `crates/thala-domain/src/digest.rs` 既有雜湊）, 執行位)（`SkillFileFacts`；astra r1-21：執行位進 digest，避免抹掉執行位而 digest 不變）。Windows 掃描的執行位恆 false（同一 skill 在兩平台的 digest 可能不同；Windows 上腳本一律經直譯器執行）——因此 E8 登記清單按平台保存 digest，CI 各比對本平台值（§9.7；astra threat-A 8）。理由：canonical store 多數 skill 含 scripts／tests，只 hash SKILL.md 會讓腳本漂移不改 digest，違 §9.1「content digest」。
- 整份清單 digest 沿 domain 既有 `list_digest()`（name 排序、canonical JSON、含 Invalid 項），規格不另定。

### 9.3 掃描結果與對外回報（L836、L856）
- 掃描器對每個子項產 `SkillDirectoryFacts` → `validate_skill_directory` → `SkillListSnapshot`。Invalid 項進清單（不靜默吞掉）、不進 `valid_digests()`（不污染有效清單）。
- status `skills` 區塊列 valid（名稱、digest）與 invalid（名稱、固定文字理由）；doctor `SkillInvalid` 同。理由文字不含路徑（R-21）。

### 9.4 內容定址快取、per-job HOME materialization 與執行後重算（§9.1 L804–805；§9.4 L822–825；G14；B-S；Q-27）
- 掃描到 digest 變化的 Valid skill 時，**只複製 `SkillDirectoryFacts.files` 列出的檔**到 `<skill_cache_root>/.tmp-<nonce>/`，以 tmp 內容**重算** digest d′，再 rename 為 `<skill_cache_root>/<d′>/`；snapshot 一律使用 d′（若 d′ ≠ 掃描時的 digest，代表 canonical 檔案在兩步之間被改，本 tick 以 d′ 為準、下一 tick 重掃）。快取是 immutable snapshot，canonical store 之後的修改不影響它。目標目錄已存在時不跳過驗證：使用前（materialization 時）抽驗其內容 digest，不符 → 搬到隔離目錄並自 canonical 重建（重建後仍不符 → `PinnedSnapshotMissing`），避免快取永久中毒。
- launch：建 job HOME `<job_home_root>/<job_id>@<attempt>/`（owner＝job UID，0700）；自快取把 pinned 清單的**全部 Valid skill** 複製到**skill 掛載目錄** `<skill_mount_root>/<job_id>@<attempt>/skills/<name>/`（job HOME 之外；astra r1-9；兩平台一律複製、不建 symlink，以免 symlink 成為 authority；只複製快取中 digest 涵蓋的檔），複製後重算 digest（含執行位），逐一比對 pinned entry digest → `MaterializationReceipt{all_match}`；`all_match=false` → 不 launch（`PinnedSnapshotMissing`）。
  - **交付位置**：adapter 以絕對路徑交付掛載目錄（`launch_argv` 的 `{skills}` 佔位符或命令表指定的環境變數；另設 `THALA_SKILLS_DIR`）；harness 只能從 HOME 慣例（`~/.agents/skills`）讀取時，命令表不得宣告 `MaterializedDirectory`（fail-closed，有 required skill 的 stage 不派給它，§8.6）。astra r1-9 的祖先鏈不可替換（root 擁有、0555 的祖先目錄）依 owner 裁決 A 刪除（§1.0）：竄改祖先路徑屬刻意規避；「skill 被改後未察覺」由執行後全量重算防誤用。
  - **唯讀與不可執行分開**（astra r1-21）：檔案 mode 依 `SkillFileFacts.executable` 設為 0555（執行位為 1）或 0444（否），目錄 0555；`./scripts/tool` 這類以執行位執行的合法腳本照常可執行；執行後重算時執行位不符即記為不等。
  - 兩種模式都以執行前後 digest 比對承諾「送入前＝pinned、執行後未變」：UID 分離模式下由 daemon（root）複製，檔案屬 root、job 不可寫（mode 如上）；同 UID 模式下 job 可 chmod 後改寫，執行後重算即發現（F-S9），結果以 isolation level 標示（§6.9.2）。
  - job env 設 `PYTHONDONTWRITEBYTECODE=1`，避免合法執行在 skill 目錄寫 `.pyc` 造成誤報。materialized 的 (name, digest) 寫入 `LaunchRecord.materialized_skills`，位置寫入 `LaunchRecord.skill_mount`。`HOME`／`USERPROFILE` 指向 job HOME（真實 HOME 的 `~/.agents/skills` 不可見）。
- 憑證：只複製 harness 命令表 `credential_files` 列出的檔（來源 `credential_source_home`，可注入；目的 job HOME 相同相對路徑；0600、owner＝job UID）；未列出者不複製。owner 裁決 2026-10-10 的出貨預設：codex `.codex/auth.json`、claude `.claude/.credentials.json`，agy 不列（不派工）。列出的檔在來源不存在（例：claude 憑證只在 OS keychain）→ **以指向取代複製**：不複製任何祕密，job 以 harness 支援的方式讀取原位置（OS keychain 由 OS 依執行身分提供：同 UID opt-in 模式即原使用者；UID 分離模式通常讀不到 → 真實 job 回 AuthRequired，經 §8.5 轉 LoggedOut），並記 doctor `CredentialNotCopied`（對外字串「憑證以指向取代複製」）；指向的技術方式由 WP8 以已安裝 CLI 查明。job HOME 另寫 `.gitconfig`（`job_git_identity`、`commit.gpgsign=false`、`gc.auto=0`），job 的 git 不使用真實使用者設定。提前 M4 L2148 的最小版（只複製清單、不做 scope 最小化），理由見 Q-27。
- adapter 以 harness 專屬方式把掛載目錄的 skills 交給 harness（`launch_argv` 的 `{skills}`）；required skills 的「強制載入」（L842）由 adapter 在 prompt 檔首段列出 required skill 名稱並要求載入（機制計畫未定義），是否真的使用以 §9.6 的使用紀錄 fail-closed 驗收。
- 執行後（wrapper 父層、tree 已空）：對 `skill_mount` 內每個 materialized skill 目錄**全量列舉、不套用排除清單**（`O_NOFOLLOW`；遇 symlink、擁有者或執行位不符、多出任何檔即記為不等）重算 digest → `TerminalRecord.skills_after`；與 `materialized_skills` 不等 → `Failed(InputMutation)`（§7.4.1 第 5 列）。
- **L823 的證明範圍**：M3 證明「送入 harness 前的內容＝pinned snapshot，且執行後重算未變」（兩種模式相同；執行期間改動後再還原屬刻意規避，不在威脅模型 A，§1.0）；「harness 實際讀到的就是這些內容、且真的使用了哪些」以 adapter 解析的回報表達並 fail-closed 驗收（§9.6），更強的機制（harness callback、skill wrapper）留後續（§14.4）。同 UID 模式下 job 可以絕對路徑讀取真實 HOME，HOME 隔離只在 UID 分離模式成立（§6.9）。

| fixture | 輸入 | 期望 | 反例 | 平台 |
|---|---|---|---|---|
| F-S1 `s9_6_1_status_skill_list_equals_directory`（E4-1） | temp root：3 Valid＋4 Invalid（缺 SKILL.md、缺 name、名稱不一致、懸空 symlink） | status 列 7 筆；validation 與理由正確；顯示 digest＝`list_digest()` | 漏列 Invalid；Invalid 進 valid_digests | 兩平台（Windows 無 symlink 權限時以目標不存在的 junction 代替並記錄） |
| F-S2 `s9_6_1_new_skill_visible_to_next_job_without_restart_core_half`（E4-2） | daemon／Core 執行中新增 skill 目錄 | 下一個新 ReadyJob 形成前的掃描寫新 snapshot；該 ReadyJob 的 `skill_list_digest` 為新值且含新 entry；已 launch 與已 dispatch 的 job input 不變 | 需重啟才見；既有 job 被改寫 | 兩平台 |
| F-S3 `s9_4_materialized_bytes_match_pinned_digest_and_survive_store_update` | 掃描後、launch 前修改 canonical skill 的 SKILL.md | launch 用快取內容；materialized digest＝pinned；canonical 新內容只在下一 tick 形成新 digest | 送進 harness 的是修改後內容（TOCTOU） | 兩平台 |
| F-S4 `s9_6_1_broken_required_skill_is_reported_in_core_projection`（E4-3） | required skill 被改壞 | 清單標 Invalid；推導 `Blocked{RequiredSkillInvalid}`；status／doctor 印理由 | 靜默丟掉；仍以舊 digest 派工而不報 | 共同 |
| F-S5 `s9_4_cache_missing_refuses_launch` | 刪除快取中某 pinned digest 目錄 | `PinnedSnapshotMissing`，不 launch | 改讀 canonical latest | 共同 |
| F-S6 `s9_6_1_every_job_records_list_digest_and_used_skills`（E4-4） | fake harness 回報使用 2 個 skill；另一 harness `skill_usage_reported=false` | `job_results.used_skills_json` 為 2 筆且 ∈ materialized；另一 job 為空且可由 terminal.json 區分「無法回報」；`jobs.skill_list_digest` 可 `load_skill_list_by_digest` 讀回 | 回報清單外的 skill 被接受 | 共同 |
| F-S7 `s9_6_rescan_without_change_writes_no_snapshot` | 連續 5 次形成新 ReadyJob 前的掃描與一次 `thala refresh --skills` 皆無變化 | snapshots 表 skill_list 列數不變 | 每 tick 一列 | 共同 |
| F-S8 `s9_6_scan_root_is_injected_never_real_home` | 設 `HOME` 指向含「毒 skill」的目錄、`skills_root` 指向 temp | 清單只含 temp 內容 | 讀到 HOME 下的 skill | 共同 |
| F-S9 `s9_4_skill_mutated_during_job_is_input_mutation` | 同 UID 模式：fake harness 執行中 chmod 後改寫 `skill_mount` 內某 skill 的檔案（保留到結束） | `skills_after` 不等 → `Failed(InputMutation)`；evidence／candidate 不接受 | Completed | 兩平台 |
| F-S10 `s9_4_job_home_contains_only_listed_credentials` | 命令表 `credential_files` 列一檔；credential_source_home 另有兩檔；第二案清單為空；第三案列出的檔在來源不存在（模擬憑證只在 OS keychain） | 前者 job HOME 只有被列出的一檔且 0600；第二案無任何憑證檔；第三案不複製任何檔、launch 照常、doctor `CredentialNotCopied` | 整個 HOME 被複製；空清單仍複製；來源缺檔時 launch 失敗或靜默無紀錄 | 共同 |
| F-S11 `s9_4_excluded_files_never_materialized` | canonical skill 含 `__pycache__/x.cpython-312.pyc`（unchecked-hash）與 `.git/` | 快取與掛載目錄都不含這些檔；pinned digest 不變；執行中若出現新 `.pyc`（全量列舉）→ `InputMutation` | 被排除的 .pyc 被帶進掛載目錄且 digest 仍相符 | 共同 |
| F-S12 `s9_4_cache_entry_content_matches_its_digest` | 掃描後、複製前修改 canonical 檔；另一案手動改壞既有快取目錄內容 | 前者快取目錄名＝tmp 內容重算的 digest；後者 materialization 抽驗不符 → 隔離並重建，不永久 `PinnedSnapshotMissing` | 快取內容與目錄名不一致且永不修復 | 共同 |
| F-S13 `s9_6_required_skill_omitted_is_contract_violation` | stage 有 required skill；harness `skill_usage_reported=true` 但回報不含該 skill | `Failed(ContractViolation)`；evidence 不接受 | 只記 diagnostic 而 Applied | 共同 |
| F-S14 `s9_6_unreported_usage_harness_ineligible_for_required_skill_stage` | 命令表 `skill_usage_reporting=false` 的 harness；stage 有 required skill | `agent_model_eligible=false`、不派給它；全部不合格 → `Blocked{NoEligibleAgentModel}` | 派給無法回報使用紀錄的 harness，E4 第四項空過 | 共同 |
| F-S15 `s9_6_required_skill_runtime_unreported_is_contract_violation` | 命令表宣告 `skill_usage_reporting=true`（通過 launch）；stage 有 required skill；terminal 回 `skill_usage_reported=false`＋空清單 | `Failed(ContractViolation)`（§7.4.1 第 10 列）；evidence／candidate 不接受 | 兩條規則都不命中而 Completed | 共同 |
| F-S16 `s9_4_materialized_script_keeps_executable_bit_and_runs` | canonical skill 含 `scripts/tool`（0755）與 `README.md`（0644）；fake harness 以 `./scripts/tool` 執行 | `skill_mount` 內 `scripts/tool` 為 0555、`README.md` 為 0444；執行成功；digest 含執行位，抹掉執行位的副本 digest 不等 | 腳本失去執行位而失敗、digest 仍相符 | Linux |
| F-S18 `s9_2_entry_symlink_outside_root_valid_nested_escape_invalid`（owner 裁決 2026-10-10；astra threat-A 13 擴充） | temp skills root：entry `a` 是指向 root 外另一 temp 目錄 `A` 的 symlink（模擬登記既有安裝）；entry `c` 同樣指向 root 外的目錄 `C`，`C` 內含指向 `C` 之內另一檔的合法內部連結；entry `d` 指向 root 外的目錄 `D`，`D` 內含指向 `D` 之外（root 外他處）的內部連結；entry `b` 是一般目錄，內含指向 `b` 之外檔案的 symlink | `a`、`c` Valid（`c` 的內部連結以解析後的 entry `C` 為邊界，合法、內容進 digest），digest 取自目標內容並可 pin 與 materialize；`d`、`b` Invalid（`TargetOutsideRoot`、理由為固定文字「symlink 指向 skill 目錄外」、不含路徑） | 登記的既有安裝或其合法內部連結被判 Invalid；以 skills root 而非解析後的 entry 為邊界；skill 外的檔案經內部 symlink 進入快取；固定文字仍寫「skills 目錄外」 | 兩平台（Windows 無 symlink 權限時以 junction 代替並記錄） |
| F-S19 `s9_7_thin_skill_vendored_content_pinned_across_source_update`（astra threat-A 7） | temp「plugin 來源」目錄含 `prompts/review.md`；測試 helper 把它同步複製進 temp skills root 的薄 skill entry `t`（SKILL.md 以 entry 內相對路徑引用）；掃描後 launch attempt 1（materialize），fake harness 於執行中讀該 prompt；之後修改來源檔、重新同步 `t`；另一案 `t` 改以內部 symlink 指向來源檔 | attempt 1 的快取與 `skill_mount` 內容為舊版、fake harness 讀到舊內容、`skills_after` 與 `materialized_skills` 相等；重新同步後掃描得新 digest，之後形成的 ReadyJob 綁新 digest，attempt 1 的綁定與結果不變；symlink 案 → `TargetOutsideRoot`（Invalid，不進快取） | 來源更新在 digest 不變下改變已建立 attempt 的執行內容；薄 skill 指向 entry 外的檔仍 Valid | 兩平台（Windows 無 symlink 權限時以 junction 代替並記錄） |

### 9.5 m3-todo-03：明確 pin 移除的精確判定
`stage_required_skill_digests_with_adopted(stage, latest, adopted)`：stage 的 digest d 若在 `adopted` 中對應某個 stage 宣告的名稱（即 d 是當時名稱解析的結果）→ 以名稱改用 latest 解析並退休 d；否則 d 是真正的明確 pin：仍在 latest → 保留；不在 → 保留於 manifest 使 `InputManifest::new` 回 `RequiredSkillMissing`（fail-closed）。測試：`s9_m3_explicit_pin_removed_fails_closed`、`s9_m3_name_resolution_retires_old_digest_with_adopted_list`、`s9_m3_without_adopted_list_matches_m2_behavior`（property）。

### 9.6 used_skills 的機械記錄（§22.6 L2838；計畫未定義）
- 來源：adapter `collect()` 從 harness 輸出解析（harness 不支援 → `skill_usage_reported=false`、空清單）。
- 驗證：每筆 (name, digest) 必須 ∈ 該 job 的 `materialized_skills`；違反 → `Failed(OutputInvalid)`（§7.4.1 第 11 列）。digest 永遠以 materialized 清單為準，不採信 LLM 自報的 hash。
- 持久化：沿 `job_results.used_skills_json`；`JobSkillUsage` 維持 domain 投影型別（不落表）；`naming.rs` 對 `JobSkillUsage` 的 SQLite 位置標註更正（§13.2）。
- required skills 非空時（astra r1-8；Q-44，編排者暫定）：收取必須 `skill_usage_reported=true` **且**全部 required digest 都在 used_skills，否則 `Failed(ContractViolation)`（§7.4.1 第 10 列；L842「required skill 不能省略」）——命令表宣告支援回報而 runtime 回 false＋空清單同樣 ContractViolation（不再有「兩列都不命中」的漏洞）；命令表不支援回報（`skill_usage_reporting=false`）→ 該 stage 不得派給該 harness（§8.6）。因此 E4 第四項（L858）不會因「無法回報」而空過。
- **E4 的真實 harness 出關門檻**（astra threat-A「需 owner 裁決」第 2 項；編排者暫定，待 owner 複核；Q-54、§0.5-53）：fake harness 的綠燈只證明 Thala 端的管線（掃描、pin、materialization、驗證、紀錄），**不代表 E4 成立**。E4 完成另須真實 harness 證據——每個 `dispatch_enabled` 的 harness（M3：codex、claude；agy 不派工不計）在 owner 實際環境至少一個真實 job：skill 經掛載目錄交付（命令表 `skill_support == MaterializedDirectory`）、`skill_usage_reported == true`、used_skills 非空且 ⊆ materialized，並寫入 `job_results.used_skills_json`；證據為 WP15 出關報告中的實機紀錄（日期、harness 版本、job id、`thala status`／`job_results` 片段，帳號識別遮蔽）。任一 `dispatch_enabled` harness 缺此證據——含 WP8 查明它不能以絕對路徑交付 skill 或不能回報使用——**E4 一律維持未完成**，出關報告明列缺項，M3 不得宣稱出關；不得以「該 harness 不承擔 required skill stage」或 fake harness 結果替代。owner 若決定某 harness 在 M3 不派工（`dispatch_enabled=false`），該 harness 即不在門檻內。

### 9.7 canonical skills 補齊（§9.2 L809–813；E8；Q-14；owner 裁決 2026-10-10：登記既有安裝）
- **原則**：E8 以**登記既有安裝**完成，不從頭撰寫（owner 裁決 4）；canonical store＝`$HOME/.agents/skills`（production 的 `skills_root` 預設，§9.1），各項以 entry 層 symlink 或薄 skill 登記，authority 是掃描當下內容的 digest 與內容定址快取（L805；§9.2）。R21「Cortex usage」以 §9.2「Thala usage」為準（§0.5-2）。與 L813「不是機械複製 plugin」的張力見 §0.5-51。
- **七項登記方式**（來源路徑以 `$HOME` 表示；版本為 2026-10-10 本機現況）：

| # | 計畫項（§9.2 L813） | 登記方式 | 來源與現況 | 撰寫者 |
|---|---|---|---|---|
| 1 | OpenSpec-oriented workflow | 官方管道安裝 CLI；canonical store 放一個薄 skill，說明 CLI 用法與各 repo 的 `openspec init`；指示內容全在 entry 內（astra threat-A 7）；`openspec` CLI 本身是工具，不屬 skill 內容（見下方 pin 規則） | `openspec` CLI（npm 套件 `@fission-ai/openspec`）；本機 1.4.1、官方最新 1.14.1；薄 skill 註明驗證所用版本 | 編排者（custom-skills repo） |
| 2 | Superpowers-equivalent 規劃／實作 | 以 symlink 導入官方 superpowers plugin 的 skill（至少 `brainstorming`、`writing-plans`、`executing-plans`、`test-driven-development`） | Claude 與 Codex 兩邊已安裝；Claude 側位於 `$HOME/.claude/plugins/cache/claude-plugins-official/superpowers/<版本>/skills/` | 不撰寫（既有安裝） |
| 3 | paulsha-conventions | 直接導入 owner 的 conventions repo：以 symlink 導入該 repo `skills/` 下的 entry；清單記 repo commit | `$HOME/prj_pri/paulsha-conventions/skills/`（現況只有 `preflight-ci`） | 不撰寫（conventions repo 交付） |
| 4 | Thala usage | 唯一需要新寫的一項 | M3 CLI（WP13）穩定後撰寫 | 編排者 |
| 5 | adversarial review | canonical store 放一個薄 skill：實際使用的 command／prompt 內容自 Codex plugin 的 `/codex:adversarial-review` **同步複製進 entry 目錄**（SKILL.md 以 entry 內相對路徑引用；清單記來源 plugin 版本與同步時的來源檔 digest），不以路徑指向 entry 外的 plugin 檔（astra threat-A 7） | 指令與 prompt 在 Codex plugin 的 `commands/adversarial-review.md`、`prompts/adversarial-review.md`（Claude 側 `$HOME/.claude/plugins/cache/openai-codex/codex/<版本>/`） | 編排者（custom-skills repo） |
| 6 | preflight-ci | 既有 symlink（來源屬第 3 項的 conventions repo） | `$HOME/.agents/skills/preflight-ci` → conventions repo `skills/preflight-ci` | 不撰寫 |
| 7 | JEV／System One access | 既有安裝 | `$HOME/.agents/skills/typesafe-ai` | 不撰寫 |

- **薄 skill 與外部內容的 pin 規則**（astra threat-A 7；計畫 L823–825「實際 execution 必須使用與 digest 對應的 snapshot」「舊 attempt 仍綁舊 snapshot」）：薄 skill 實際交給 agent 使用的 command／prompt 內容必須位於 entry 目錄樹內（自來源複製；不建指向 entry 外的內部 symlink——依 §9.2 判 `TargetOutsideRoot`），因此在 digest 範圍內、隨 materialization 一併複製；登記後 plugin 更新不改變已建立 attempt 的執行內容，要採用新版內容須重新同步薄 skill（新 digest，只影響之後形成的 ReadyJob）。SKILL.md 以絕對路徑或 `$HOME` 路徑要 agent 讀 entry 外的 prompt／command 檔屬登記錯誤（E8 驗收 (4) 逐項確認）。薄 skill 指示 agent 執行的外部工具（`openspec` CLI 等）不是 skill 內容：以 `DaemonConfig.toolchain_executables` 明列的絕對路徑提供、清單記其版本，工具版本變更屬環境變更（M4 容器 image 固定，§14.4）。以 entry 層 symlink 導入的 plugin skill（第 2 項）本身就在 digest 範圍內（掃描跟隨 entry symlink 取內容、內容定址快取保存），不受此限。
- **E8 驗收**（四項皆成立才完成；不以骨架代替）：(1) **存在**——登記清單 `crates/thala-daemon/tests/fixtures/canonical-skills.json` 對七項逐項列出對應的 entry 名稱、登記方式、來源（以 `$HOME` 表示）、來源版本（repo commit、plugin 版本或 npm 版本）與**按平台分列的 digest**（`digest_linux`、`digest_windows`：§9.2 執行位只在 Linux 進 digest，同一 skill 在兩平台的 digest 可能不同；astra threat-A 8）；七項皆至少對應一個 entry（第 3、6 項可共用 conventions repo 的 entry）。(2) **格式有效**——在 owner 的實際 canonical store 執行 `thala refresh --skills` 後，`thala status` 的 skill 清單中這些 entry 皆 Valid（無 `SkillInvalidReason`）。(3) **digest 可固定**——連續兩次掃描 digest 相同且等於清單中**本平台**的值（實機為 Linux／WSL2 → `digest_linux`）；CI 測試 `s9_2_canonical_skill_pinned_copy_matches_manifest` 以 repo 內固定副本（`crates/thala-daemon/tests/fixtures/canonical-skills/`，只收 owner 擁有授權的內容：conventions repo 的 entry、owner 撰寫的薄 skill 說明、Thala usage）在兩平台各自掃描，得 Valid 且 digest 與清單的本平台值相等（CI 不讀真實 `$HOME`）；固定副本至少含一個帶執行位的腳本（git mode 100755），使 Linux 與 Windows 的值必然不同，避免只用純文字 skill 空過；第三方安裝與第三方內容（superpowers、typesafe-ai、Codex plugin 本體與自其同步進薄 skill 的 prompt）只在清單記來源版本與 digest，由 (2) 的實機驗收證明。(4) **執行內容受 pin**——每個薄 skill 實際使用的 command／prompt 都在 entry 內（清單記同步來源與來源 digest），並由 F-S19 `s9_7_thin_skill_vendored_content_pinned_across_source_update` 證明「登記後更新來源（模擬 plugin 更新），已建立 attempt 仍用舊內容」。實機驗收紀錄（日期、`thala status` 輸出片段、各 entry digest）進 M3 出關報告。
- **交付順序**：編排者撰寫第 1、5 項薄 skill 並以 symlink 登記第 2、3 項（不屬本 repo 工作包）→ WP9 新增登記清單、固定副本與測試（只在內容存在後新增；不以空清單或骨架製造綠燈）→ WP13 穩定後編排者撰寫第 4 項並補入清單與副本 → WP15 出關報告記實機驗收。Thala usage 交付前 E8 保持未完成。plugin 更新會改變安裝目錄或內容：symlink 懸空時清單照實報 Invalid（`DanglingSymlink`，不靜默吞掉），digest 改變時重新登記；薄 skill 須重新同步才採用新版 plugin 內容（§14.4）。

---

## 10. worktree live 生命週期、CLI 與端到端劇本

### 10.1 兩階段登記（§17F.2 L1677–1683；m2 §13.3 L1653）
1. daemon launch 前：`worktree_intent_for(job, stage, claim, ship_candidate, worktree_root)`（**五參數**；§13.6）→ `insert_worktree_intent`（寫 `intended`）。〔`CrashPoint::WorktreeAfterIntent`（K1）〕
2. `git worktree add`：builder → `--detach <path> <candidate base>`（builder 在此 detached HEAD 上提交；不得寫共用 ref、不得另開 worktree。收取時經 §10.4 檢查後由 Core 以 `update_ref_cas` 為其 HEAD commit 建立／更新 `refs/heads/thala/<claim>/<stage>/<attempt>`，再經 `CandidateChecks` 接受（§7.4.4），之後 `DeleteBranch` 照舊；owner 裁決 A 撤回 astra r2-3 的 Core 代為形成 commit）；CurrentCandidate 輸入 → 以 thala-git 唯讀解析該 candidate 的 live ref（`candidate_refs`）取得 commit 後 `--detach <path> <commit>`；解析失敗或無 live ref → 不 launch、doctor `WorktreeAddFailed`（detail 寫明 candidate ref 無法解析；§14.6 m3-wp12b-r6 (a)；gate／reviewer 工作樹不唯讀，見 §14.5 第 6 項）；ShipCandidate 輸入 → `--detach <path> <temp_ref>`。〔`CrashPoint::WorktreeAfterAdd`（K2）〕
3. `append_worktree_event(Created)`。UID 分離模式的擁有權（§6.9.4 第 3 點；owner 裁決 A 撤回 astra r2-2／r2-3 的唯讀布局）：工作樹檔案與該 worktree 的 git 私有目錄 `.git/worktrees/<id>/`（HEAD、index、logs）一律 chown 給 job UID（builder 可提交、gate／reviewer 可寫工作樹；改動由收取時的 tracked 比對與 E7 檢查發現）；共用 `refs/`、`packed-refs`、`worktrees/` 目錄本身、config、hooks、info 仍屬 Core UID；之後 thala 端對它的 git 呼叫一律帶 §6.9.4 的 `safe.directory`／hooksPath 參數（git ≥ 2.35.2 對擁有者 ≠ euid 的 repo 報 dubious ownership）。daemon 以 root 執行 `git worktree add` 時同樣帶這些參數（CI 以 sudo 跑時 `SUDO_UID` 會遮蔽此問題，測試須清除 `SUDO_UID`，F-U8）。
4. **`git worktree add` 非 crash 失敗**（G12）：Created 前不可寫 `CleanupFailed`（M2 狀態機），故 intent 保留；目錄若部分存在 → 搬隔離目錄；`record_launch_refusals`（hint `launch_refused`）、`Diagnostic::ResourcePolicy`（既有變體，對外字串「worktree 建立失敗」）、doctor `WorktreeAddFailed`；job 列維持 Ready（不合成假結果、不新增 `BlockedReason` 變體）；daemon 下一輪重試補完同一 intent（K1 規則，同一 attempt 不能再登記第二個 intent，m2 `worktrees` UNIQUE(job_id, attempt)），連續 3 次失敗後停止重試並維持 doctor，主 agent 可 `thala cancel`。

| fixture | 輸入 | 期望 | 反例 | 平台 |
|---|---|---|---|---|
| F-W5 `s17f_2_worktree_add_failure_keeps_job_ready_and_reports_doctor`（兩半：WP12a 驗建立失敗半邊，WP13 驗結案半邊；astra threat-A 11） | 讓 `worktree add` 失敗（目標路徑被一般檔佔用） | WP12a：intent 保留、無 Created；job 仍 Ready；doctor `WorktreeAddFailed`（函式層，以 `TestRuntime` 執行）。WP13（後置整合包，依賴 WP12b 的清理）：`thala cancel` 可結案且 Cleanup Zero | 合成假結果；寫 CleanupFailed；intent 被回收後同 attempt 卡死 | 兩平台 |

### 10.2 刪除四條件的 live 供給（§17F.4 L1697–1699；m2-adv-07／16；G11）
刪除條件以 `worktree_condition_with_exit(facts, record)` 定義；daemon 可先據此評估清理，但真正刪除前必須由 daemon 呼叫 store 原子入口 `append_worktree_deleted_if_deletable`，在單一交易內重讀 facts、重驗以下四條件並追加 `Deleted`（詳見下方刪除序列）：
- (1) process tree 已退出：`liveness == Impossible` **或** `facts.exited_process_trees` 含該 job（daemon 以 PID＋start time＋nonce＋tree 已空確認，§6.6；或 instance 改變後經 probe 確認）。只有機械確認（L1699）；astra threat-A 刪除 confirm-absent 人工確認與其「搬隔離目錄」的刪除序列（§6.7.2、Q-41）——`Unreadable` 的 job 其 worktree 一律保留，直到機械確認退出。
- (2) `jobs.terminal_collected`。
- (3) 依 m2-adv-07：已接受 candidate → 必有未回收的 candidate ref；無 accepted candidate 的產出 → `CandidateNotRetained`；唯讀 job 恆 true。刪除不承諾救回已寫 `CandidateNotRetained` 的內容（依 m3-wp12b-r10-rulings）。
- (4) 無 current job 的 candidate／ship 輸入（含 ship source）與 child ChildOutput 指向該 job 產出。依 m3-wp12b-r9-rulings (a)：參照掃描排除 `Terminal { collected: true }` 的 job（已收取者已消費其輸入，候選由 ref 保存，不再需要 builder 的 worktree）；Ready／Launched／未收取的 Terminal job 仍算參照。實作於 thala-domain `worktree_condition` 的 `not_referenced` 區塊（測試 `wp12b_r9_collected_terminal_gate_does_not_reference_candidate`、`wp12b_r9_uncollected_gate_still_references_candidate`）。

刪除序列（由 daemon 的 `worktree_reconcile` 執行；Core 只對 builder 分支發 `DeleteBranch`，§14.6 m3-wp12b-r1 (5)）：`worktree_cleanup == Delete` → 確認 `CreateCandidateRef` 結果已寫回（trigger `worktree_events_deleted_requires_preserved` 強制）〔K9：ref 已寫回、deleted 事件前〕→ daemon 呼叫 store 原子入口 `append_worktree_deleted_if_deletable`，在單一交易內重讀 facts、重驗四條件並追加 `Deleted`，條件不再成立時不刪除 → `git worktree remove --force <path>`〔K10：deleted 事件後、remove 前〕→ builder 分支 `DeleteBranch`（CAS）。remove 失敗 → **保留 M2 狀態機**（Deleted 之後不得再寫 `CleanupFailed` 事件，`crates/thala-domain/src/worktree.rs:104` 只允許 `has_created && !has_deleted`）：`record_worktree_cleanup_failed` 只寫獨立的清理觀測表 `worktree_cleanup_failures`（每次嘗試一列，§5.2）；doctor `WorktreeCleanupFailed`（L1705）由 daemon 的 `worktree_reconcile` 寫入 `daemon-doctor.json` 快照（目錄於 remove 失敗後仍存在時列出，remove 成功即不再列出；`worktree_cleanup_failures` 只作嘗試歷史，§14.6 m3-wp12b-r1 (4)）；`Deleted` 事件本身就是 durable 刪除意圖，daemon 每輪與重啟後依 §10.3 第 3 步重試（astra r1-16，編排者暫定）。property `s17f_4_condition_with_exit_matches_m2_on_234`（(2)(3)(4) 與 `worktree_condition` 逐欄相同；`exited_process_trees` 空時整體相同）；store 測試 `s17f_4_live_condition_one_from_daemon_exit_record`。（依 m3-wp12b-r10-rulings）

### 10.3 啟動對帳與 prune（§17F.4 L1697、L1703）
daemon 啟動與每輪 `worktree_reconcile`（自動處理的管理範圍只有 `RuntimePaths.worktree_root` 之下；astra threat-A 5）：
1. 盤點：`git worktree list --porcelain -z` ∪ `worktree_root` 目錄掃描 vs SQLite 登記；每筆以 canonicalize 後的路徑經 `path_within` 分三類：(a) **主 checkout**（`DaemonConfig.repo_dir`，即 `worktree list` 的主 worktree）——永遠不動、不列為孤兒、不回報；(b) **管理範圍外**（不在 `worktree_root` 之下且不在 SQLite 登記中；含 daemon 啟動前就存在的使用者 worktree，以及之後在範圍外新開者）——不搬、不刪、不 prune、不改其 metadata，只以 doctor `WorktreeKept`（detail「管理範圍外的 worktree，未處理」）回報、不計入 `orphan_worktrees`；在 builder job 執行窗內新出現者另由 §10.4 的收取時比對判 E7；(c) **管理範圍內**（`worktree_root` 之下）——依第 2～5 步處理。
2. 每個 intent：`classify_directory` → 補 Created；**目錄不存在時先依 K1 規則補做 `git worktree add`**，失敗才採用回收（Deleted）結論（m2 domain 函式不改，daemon 層先補完，§13.6）。
3. Deleted 但目錄仍在（K10 後 crash，或先前 remove 失敗）→ 重做 `git worktree remove`；失敗再記一列 `worktree_cleanup_failures`，成功後 doctor 不再列出（doctor 項目來自 daemon 的快照，§10.2；§14.6 m3-wp12b-r1 (4)）。
4. 管理範圍內、無 intent 的目錄或 worktree（孤兒；例：builder 以 `git worktree add ../x` 在 `worktree_root` 下另開）→ **先持久化證據再搬**（astra threat-A 6）：對每個執行中的 builder job（launched、`terminal_collected=0`、runtime 目錄尚無 terminal.json，且該路徑不在其 `launch.json` 的 `worktrees_before`）以 tmp＋fsync＋rename 追加寫 `<runtime_dir>/unregistered-worktrees.json`（觀測到的路徑與 unix 時間）；全部寫入成功後才搬到 `<isolation_root>/<unix>-<basename>/`、`classify_worktree_directory` 寫 `worktree_not_registered` hint、doctor `WorktreeIsolated`；**不刪**。任一寫入失敗 → 本輪不搬、不 prune（下一輪重試），使證據永遠先於移除持久化；Core 收取時併入（§7.1 第 8 步、§10.4）。
5. `git worktree prune`（清失效 metadata）只在 `worktree list` 標為 prunable 的每一筆都位於 `worktree_root` 之下時執行（`git worktree prune` 無路徑篩選，範圍外有 prunable 紀錄時執行會改動使用者的 worktree metadata）；否則本輪不 prune、doctor 列出（「管理範圍外有可清除的 worktree 紀錄，未執行 prune」）；prune 失敗 → doctor。

測試 `s17f_2_unregistered_directory_isolated_not_deleted_live`、F-W11 `s17f_2_reconcile_moves_only_orphans_under_worktree_root`。

| fixture | 輸入 | 期望 | 反例 | 平台 | 重啟者 |
|---|---|---|---|---|---|
| F-W7 `s17f_4_remove_failure_after_deleted_is_retried_after_restart` | `Deleted` 已提交後讓 `git worktree remove` 失敗（目錄內有被占用／無權限的檔）；kill daemon、重啟並解除障礙 | 失敗時無 `CleanupFailed` 事件、`worktree_cleanup_failures` 一列、doctor `WorktreeCleanupFailed`；重啟後 `WorktreeRecord::apply` 重放成功、§10.3 第 3 步重試成功、Cleanup Zero | Deleted 後追加 `CleanupFailed` 使載入重放失敗；刪除意圖遺失、目錄成孤兒 | 兩平台 | daemon |
| F-W11 `s17f_2_reconcile_moves_only_orphans_under_worktree_root`（astra threat-A 5） | `RepoFixture`：(a) 主 checkout（`repo_dir`，無 intent）；(b) daemon 啟動前已存在於 `worktree_root` 外的使用者 worktree，另一筆範圍外 worktree 的目錄被移走（prunable）；(c) `worktree_root` 下無 intent 的孤兒 worktree；daemon 啟動並跑 3 輪 reconcile | (a)(b) 完全不動：目錄、`.git/worktrees/<name>/` metadata 與 HEAD 逐位元相同，未被搬移或 prune；(b) doctor 列「管理範圍外的 worktree，未處理」與「管理範圍外有可清除的 worktree 紀錄，未執行 prune」、不計入 `orphan_worktrees`；(c) 搬到隔離目錄、hint `worktree_not_registered`、doctor `WorktreeIsolated`、未刪；因 (b) 有範圍外 prunable 紀錄，本輪不 prune，(c) 的失效 metadata 保留到範圍外紀錄處理後的下一輪 prune；再以無 (b) 的變體確認 (c) 的 metadata 被 prune | 主 checkout 或使用者 worktree 被搬移、被 prune 或計為孤兒 | 兩平台 | daemon |

### 10.4 E7：builder 換 branch／另開未登記 worktree（L1036–1038、L1681、L2132）
**保證方式**（owner 裁決 A，§1.0；取代 astra r1-18／r2-3／r3-2 的版本，§0.5-47、§0.5-48）：E7 的保證是「**共用 refs 與 worktree 登記不可被 builder 改變（UID 分離模式，權限），且收取時一致（兩種模式，比對）**」。UID 分離模式下 builder 不能寫任何共用 ref、不能新增 `.git/worktrees/<id>`（§6.9.4 第 3 點），因此建立或移動 branch、`git worktree add` 在第一步即 EACCES；builder 可寫自己 worktree 的 HEAD（為了在 detached HEAD 上提交），切到既有 branch 或非後代 commit 並留到結束 → 收取時 `BranchMutation`。切換後還原、在私有替代 gitdir 內模擬切換、建立未登記 worktree 後移除（同 UID 模式）等刻意規避不可偵測、不在 M3 範圍；同 UID 模式只保證收取時一致，明列為 E7 的契約降級並以 isolation level 標示（§0.5-33）。

`workspace_violation(launch, check, registered_worktrees)`（純函式，agent.rs；兩種模式都在收取時執行）：
- builder job 且（`check.head_branch != check.registered_branch`，或 `check.head_commit` 為 None，或 `!check.head_descends_from_launch`）→ `BranchMutation`（builder 以 detached HEAD checkout，`registered_branch` 為 None；收取時 HEAD 指向任何 branch、或 detached 到不是 launch commit 本身或其後代的 commit 即違規；在 detached HEAD 上的提交是預期行為，owner 裁決 A）。
- `check.worktrees_after − launch.worktrees_before` 含任何不在 `registered_worktrees`（Core 收取時由 SQLite 登記集合傳入）的路徑 → `BranchMutation`；其中 `check.worktrees_after` 是 wrapper 量測值與 daemon 隔離前寫入該 job runtime 目錄的 `unregistered-worktrees.json` 的聯集（Core 合併後才交純函式，§7.1 第 8 步；astra threat-A 6：daemon 先隔離並 prune 時，wrapper 的量測已看不到該 worktree，證據由觀測檔保存）；同一 repo 有重疊執行窗的多個 builder job 時，全部標記（fail-closed；Q-34）。
- `check.seed_digests_after != launch.seed_digests` → `InputMutation`（seed 範圍含 seed／control metadata 檔，以及共用 `.git` 的 `config`、`hooks/`、`info/` 三處，§6.9.4 第 3 點）。
- 越過 allowed mutation scope 沿 M2 `CandidateChecks.within_allowed_scope`（candidate 接受時檢查），不重做。M3 的 `Spec.scope` 是給 agent 的自然語言指示、不做機械判定：Core 建 candidate 時 `within_allowed_scope` 恆為 true，範圍保證來自收取時的既有檢查（HEAD 承接、E7 收取時一致、lineage、branch 規則）與 gate／reviewer stage；細粒度機械判定列為 M4 已知限制（§14.6 m3-wp10-r1 (a)）。
- 未登記 worktree 目錄同時依 §10.3 第 4 步搬隔離目錄（只限 `worktree_root` 之下，且先把觀測寫入執行中 builder job 的 runtime 目錄再搬；範圍外者不搬、只回報，E7 仍由收取時比對判定）。
- recovery 依 M1：`BranchMutation`／`InputMutation` → Semantic（不重試同 attempt、不自動改派、不接受 candidate／evidence）。agent 輸出的 commit 不自動成為 accepted candidate（L1038）。
- 觀測由 wrapper fork 的 Core UID 量測子程序在 tree 已空後以隔離 git＋plumbing 執行（`WorkspaceCheckFacts`；`head_descends_from_launch` 以 `merge-base --is-ancestor` 判定；§6.9.4），job 無法改寫觀測結果（UID 分離模式）。

| fixture | 輸入（fake harness 動作） | 期望 | 反例 | 平台 |
|---|---|---|---|---|
| F-W1 `e7_builder_branch_switch_is_branch_mutation` | 同 UID 模式：builder 在 worktree 內 (a) `git checkout -b other` 並留到結束；(b) `git checkout --detach <target 上不是 launch commit 後代的舊 commit>` 並留到結束 | 兩案 `Failed(BranchMutation)`；不建 ref、candidate 不接受 | 以 other 上或非後代的 commit 形成 candidate | 兩平台 |
| F-W2 `e7_builder_unregistered_worktree_is_branch_mutation_and_isolated` | 同 UID 模式：builder 執行 `git worktree add ../x` 並留到結束 | `BranchMutation`；`../x` 搬隔離目錄、doctor 列出、未刪 | 靜默保留或直接刪 | 兩平台 |
| F-W3 `e7_builder_seed_metadata_edit_is_input_mutation` | builder 修改 seed 檔 | `InputMutation` | Completed | 共同 |
| F-W4 `e7_readonly_job_detached_head_is_not_violation` | reviewer job（detached HEAD）正常結束；builder job 在 detached HEAD 上提交兩個 commit 後結束；另一 builder job 未提交任何 commit | 無違規；前者 Core 為 builder 的 HEAD commit 建分支 ref 並建 candidate（parent 鏈承接 launch commit）；後者無產出、不建 ref；收取 crash 後重做時 `update_ref_cas` 冪等、不建第二個 ref | 誤判 BranchMutation；以 launch commit 建 candidate；重做產生第二個 ref | 共同 |
| F-W6 `e7_uid_builder_cannot_write_refs_or_worktree_metadata`（`#[ignore]`＋sudo） | builder 依序嘗試：`update-ref` target branch、他 claim 的分支 ref、candidate／ship ref、自己的分支 ref；`git branch x`；`git worktree add ../y`；之後在 detached HEAD 上正常提交 | 每個 ref 寫入、`git branch` 與 `worktree add` 皆 EACCES；共用 ref 與 `.git/worktrees/` 登記不變；detached HEAD 上的提交成功，Core 只為本 job 的 HEAD commit 建立分支 ref | 任何共用 ref 被 builder 更新；未登記 worktree metadata 建立成功；builder 無法提交 | Linux（sudo） |
| F-W10 `e7_unregistered_worktree_isolated_before_harvest_still_branch_mutation`（astra threat-A 6） | 同 UID 模式：builder 執行 `git worktree add ../x`（落在 `worktree_root` 下）後**不移除**、繼續工作 10 s；期間 daemon 的 reconcile 先跑（寫觀測、搬移 `../x`、prune），之後 builder 提交並結束、wrapper 量測（`worktree list` 已無 `../x`）、Core 收取；另一案在 daemon 寫觀測後、搬移前 kill daemon 並重啟 | 收取結果仍為 `Failed(BranchMutation)`（觀測檔併入 `worktrees_after`）；不建 ref、candidate 不接受；`../x` 在隔離目錄、未刪；重啟案觀測檔已持久化、重做搬移後結果相同 | 因 daemon 先隔離／prune 使差集為空而接受 builder 的 candidate | 兩平台 |

### 10.5 crash injection：十一個切點（L1701；§0.5-12；Q-17；G3）

機制：`crash_point(CrashPoint)`（`test-support` feature）在 `THALA_TEST_CRASH_AT=<serde 名>` 時呼叫 `std::process::abort()`（不跑 destructor、不 flush——效果等同 SIGKILL，兩平台一致）；外部真 kill（SIGKILL／TerminateProcess）另由 C8 fixture 覆蓋。每個 fixture：設切點 → 跑到 abort → test harness 以同一 `RuntimePaths` 重啟被殺者 → 執行到該鏈完成（builder candidate 已接受且 candidate ref 已建、reviewer／gate 已收取）後以 `thala cancel` 結案（M3 不走到 Done，Q-37）→ 斷言。L1701「每一步之間 kill daemon **或** Core」：K1～K11 依切點所在 process 決定被殺者；三條鏈各另有一條「殺另一方」的變體（`_other_process` 後綴：K2、K6、K9 以外部 SIGKILL 殺非切點 process），合計 14 條。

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

（`CrashPoint` 共 19 個變體：上表 11 個，另 launch 準備的四個（`LaunchAfterRuntimeDirCreated`、`LaunchAfterJobHomeCreated`、`LaunchAfterSkillsMaterialized`、`LaunchAfterLaunchPendingRecorded`（astra threat-A 1），F-L12）、`WrapperRuntimeTmpWritten`（F-H4）、`WrapperAfterRuntimeJson`（wrapper 已寫 runtime.json、spawn shell 前被殺 → 表 6-2 #8 Adopt 後 `ExitedWithoutTerminal`，`s11_7_wrapper_killed_after_runtime_json_is_adopted_then_crash`）、`LaunchAfterRuntimeObservedBeforeSqlite`（F-L3）、`CoreDispatchAfterCommit`（F-L5），不重列。）測試名 `s17f_k<n>_<切點 snake 名>`，例：`s17f_k1_crash_after_intent_completes_add_without_orphan`。

### 10.6 Cleanup Zero 與 doctor 的 live 輸入（§17F.6 L1713–1721；§17F.5 L1709）
- `WorktreeFacts.local_branches` ＝ thala-git `local_branches("thala/<claim>/")`；`temporary_refs` ＝ `for_each_ref("refs/thala/ship/<claim>/")`；candidate ref 不計入。
- 結案後檢查：`close_claim` 之後的下一輪 `worktree_reconcile` 清完並呼叫 `cleanup_zero`；不為 Ok → doctor `WorktreeKept`／`LocalBranchResidual`／`TemporaryRefResidual`。
- 測試 `s17f_6_cleanup_zero_after_real_claim_close`（真 git、真 worktree、builder＋reviewer＋gate 三 job，gate 收取後以 `thala cancel` 結案）。

### 10.7 CLI：submit／status／decide／cancel／doctor／refresh（L2112；Q-07）

#### 10.7.1 共通
- `thala` 為同步短命程序；開 SQLite（寫入經 store 交易入口；status 讀經 monitor，失敗降級為 `open_read_only`）與必要時 `GitCli`；輸出 JSON（`--json`，預設）或固定文字（`--text`），對外字串只用統一名稱。
- 參數解析以 clap derive 宣告（`thala <subcommand> [--flag value]…`；依賴理由見 §2.1：help 與參數定義同源、滿足 R-16，astra r1-Y6）。
- 退出碼：0 成功；2 輸入不合法；3 被 admission 或前置檢查拒絕（含 view 過期、confirm-absent 時 process 仍在或不可讀）；4 store 錯誤。
- 多 UID：CLI 須以 Core UID 或 root 執行（state db 0600 由 Core UID 擁有，L960）。

#### 10.7.2 submit（R04 L2478；Q-30）
- `thala submit --file <claim.json>`：`SubmitRecord`（JSON；`deny_unknown_fields`）→ `validate_submit` → `submit_claim`（同交易 `insert_spec`、`insert_workflow`（若新）、`insert_claim`、`insert_authorization`、`insert_budget`；hint `claim_submitted`）；回 claim id。不經 planner 改 spec（R04「Planner 不得直接修改 spec authority」）。
- `retry_limit`（`authorization` 欄）語意：允許的 attempt 總數（含首次）；0 表示該 stage 不可執行（不得派工）。
- 修訂：`thala submit --revise-spec <claim> --file <spec.json>` → 既有 `insert_spec`（新版本，m1 版本失效矩陣生效）；`--revise-authorization <claim> --file <authorization.json>` → 既有 `insert_authorization_version`。
- C9 intake fence（L2417）屬 M6，不檢查。

#### 10.7.3 decide（G6；Q-30）
`thala decide --claim <id> --question <index> --answer <answer.json>`（`AnswerRecord`）：兩段式（審查回應第 10、20 條）——
1. CLI 讀 `derived_views.questions[index]` 取得 `Question` 值（CLI 不推導），先以 `decision_for_answer` 對當下 facts 做形狀預檢（`AnswerNotApplicable`／`Unsupported` 直接退出碼 3、不寫列），通過則 `request_answer(AnswerRequest{claim, question, answer, origin: MainAgentCli})` 寫一列 answer_requests＋hint `answer_requested`。
2. CLI 寫入後**立即**以退出碼 0 回傳 request id 與「待處理」（不等待 Core；astra r1-Y3 刪除 CLI 強制等待）。Core 下一 tick（§7.1 第 6 步）以**新鮮推導**的 effective NextStep 判定：effective actions 仍含 `AskMainAgent(question)`（以值比對，不以索引）→ `decision_for_answer` → 經 `store::admit` 的同一路徑由 `apply_answer_request(applied, decision)` 寫入 decision（`decisions.origin='main_agent_cli'`）；否則寫 outcome `question_not_open` 等。主 agent 以 `thala status --claim <id>` 查看（`ClaimStatusView.pending_answers` 與 `recent_answer_outcomes`）。

理由：`projection::admit` 需要 `&NextStep`（`crates/thala-domain/src/projection.rs:107`），而 `derived_views.actions` 只以 `serde_json::Value` 存放（`NextAction` 只有 Serialize），CLI 無法重建 NextStep；若 CLI 只比對 `derived_views.questions`，等於讓非 authority 的投影表成為准入依據（違 V7、G1）。兩段式維持「Core 是唯一推導者、admission 對新鮮推導執行」。准入不依賴 view 的新鮮度（`observed_seq` 是全域 `sequence.next-1`，`crates/thala-store/src/facts.rs:1079`），只看問題是否仍在 Core 的新鮮推導中；status 的 `view_stale` 只是粗略提示（astra r1-Y3 刪除 per-claim facts digest）。

界線：**答案只用既有 wire 型別、且 `DecisionKind` 其餘欄位可由 facts 機械填入者，才支援核准**；需要計畫未定義 payload 者只收 Reject，修訂走 `submit --revise-*`。

| `Question` | 接受的回答 → `DecisionKind` | Core／CLI 自 facts 填的欄位 | M3 |
|---|---|---|---|
| 任何問題 | `Reject{reason}` → `Reject{reason}`＋結案（主 agent 永遠可 reject，m1 §6.8 L1476） | — | 支援 |
| `ConflictScopeNeedsApproval` | `Reject{reason}` → 記下被駁回的解法與理由，不結案，builder 依理由重解（依 m8-conflict-approval-rulings） | 解法取自問題 | 支援 |
| `FinalApproval(sc)` | `Approve` → `FinalApproval` | claim-diff＋spec＋source candidate 由 ship candidate 機械組出（§12.3 L1134） | 支援 |
| `ConflictScopeNeedsApproval` | `Approve` → `FinalApproval`；subject＝解決候選 R，記錄 `ship_candidate_id`＝S0，回答綁定 R（依 m3-wp10-r16-rulings） | `FinalApproval.source_candidate`＝R；`ship_candidate_id`＝S0 | 支援 |
| `SelectCandidate{considered}` | `Select{candidate}`（∈ considered）→ `CandidateSelected` | `considered`、`selection_evidence`（已接受的 comparison evidence）、`spec_version` | 支援 |
| `ApproveChildClaim(name)` | `Approve` → `ChildClaimAuthorized{child, name}` | `child` 依 m2 child id 規則導出；`name` 取自問題 | 支援 |
| `ResolveBlocked(reason)` | `Approve` → `BlockedResolved{reason_resolved}`（操作者已排除外部原因，例如補裝 CLI、重新登入；不得把 blocked 改寫成通用人工狀態） | `reason_resolved` 取問題中 reason 的固定文字 | 支援 |
| `FindingDisposition{evidence, finding}` | `Disposition{disposition}`（既有 `FindingDisposition` wire）→ `FindingDispositionOverride` | `evidence`、`finding` 取自問題 | 支援 |
| `ApproveSpecChange{evidence}` | `Approve` → `AnswerError::Unsupported`；新 spec 走 `submit --revise-spec` | — | 只 reject |
| `RejectOrAdjustAuthorization(kind)` | 調整走 `submit --revise-authorization` | — | 只 reject |
| `ApproveGateChange{gate, candidate}` | 需要新 plan revision（由 planner job 產出，計畫未定義主 agent 直接核准的 payload） | — | 只 reject |
| `JudgmentFallback(point)` | M1 沒有「主 agent 回答判斷」的 `DecisionKind` 變體，回答形狀計畫／M1 皆未定義 | — | 只 reject |

題目索引不在當下 `derived_views.questions` → 退出碼 3、不寫任何列；題目在 CLI 讀取後才被新推導移除 → Core 寫 outcome `question_not_open`（不寫 decision），status 顯示該 outcome。

#### 10.7.4 status
- **不執行 discover**（§8.7；astra r1-17）：直接 monitor `Status{claim}`＋`RuntimeStatus` → render `StatusView`：claims（每 claim 的 `rendered` 下一步、`view_stale`、running jobs、pending launch 與 launch 拒絕理由、待處理回答與最近 outcome）、agents（每 (harness, model) 的 `AgentStatusView` 與觀測鮮度）、skills（清單、validation 與理由、整份 digest、掃描鮮度）、runtime instance、信任等級、tick 統計、diagnostics（多 UID 未啟用、未派工等）。
- monitor 不可達（daemon 停機或被殺）→ 降級：`open_read_only` 直讀 `derived_views`、snapshots、runtime_instances 與 `core-tick.json`（與 monitor 同一組讀函式），`degraded=true`（B-OB）。
- 同源：status 顯示的 `rendered` 由 Core 的 effective NextStep（經 `projection::admit` 執行的同一份）以 `next_step_view` 產生（`c3_1170_status_shows_exactly_admittable_actions`）。`view_stale` ＝ `derived_views.facts_seq < 目前全域 facts 序號`（粗略提示，不作准入）；另顯示 `pending_answers`。

#### 10.7.5 cancel
`thala cancel <claim> --reason <text>` → `cancel_claim`（Reject（origin `main_agent_cli`）＋`close_claim`：同交易對每個 launched job 寫 `ClaimRejected` 取消要求、supersede 每個 current Ready 列）；running job 由 daemon 依 §6.10 終止；結果 reject(reason)（L707）；reason 必填（DDL CHECK）。

#### 10.7.6 doctor（最小）
`thala doctor`（monitor `Doctor`；不可達時唯讀直讀）：`DoctorView` 四個計數（孤兒 worktree、殘留本地分支、暫存 ref、candidate ref；L1709 前四項）＋`DoctorEntry`（十六類 `DoctorKind`：壞 skill、不可用 agent、保留 worktree 與原因（`WorktreeReason` 固定文字，`s17f_4_keep_reasons_are_doctor_output`）、隔離目錄、清理失敗、worktree 建立失敗、殘留分支、暫存 ref、candidate ref 數、多 UID 未啟用、共用產物目錄、判定不了的 job（含 runtime epoch 改變但舊 job 未確認結束）、Core 重啟耗盡、tick 過慢、snapshot 已隔離、憑證以指向取代複製）。磁碟用量不做（M4 L2158）。
`thala doctor --confirm-absent <job_id>@<attempt> --reason <text>`：只做一次機械重查並以退出碼回報，不寫任何列；M3 沒有人工解除「未機械確認退出」的旗標（§6.7.2；astra threat-A，Q-41）。

#### 10.7.7 refresh（astra r1-17／r1-Y4）
`thala refresh [--agents] [--skills]`（兩者皆省略＝兩者皆做）：`--agents` 在 CLI 程序內以同一 adapter 程式碼跑三 harness 的免費命令（有限併發、每條 timeout 10 s），經 `merge_discovery`／`merge_quota_observation` 與 `insert_snapshot_if_changed` 寫入；`--skills` 以 Core 同一掃描程式碼掃 skills root、更新內容定址快取並寫 SkillList snapshot。只寫 snapshot，不推導、不派工；之後 Core 依新 snapshot 推導。多 UID 下須以 Core UID 或 root 執行（同 §10.7.1）。

| fixture | 期望 | 反例 | 平台 |
|---|---|---|---|
| F-CLI1 `s7_2_submit_creates_claim_and_first_next_step_nonempty` | submit 後 status 下一步非空 | 空下一步 | 共同 |
| F-CLI2 `c3_1170_status_shows_exactly_admittable_actions` | 同 F-R4（CLI 路徑） | — | 共同 |
| F-CLI3 `s7_decide_only_answers_current_question_and_records_origin` | 回答非當下 question（索引不存在 → 退出碼 3、不寫列；CLI 讀後題目被新推導移除 → 退出碼 0＋request id，Core 寫 outcome `question_not_open`、無 decision）；當下 question → 退出碼 0 立即返回，Core 下一 tick 經 `store::admit` 寫 decision 且 origin＝main_agent_cli、outcome＝applied，status 顯示 | 回答過期 question 被接受；CLI 自行寫 decision；CLI 阻塞等待 Core | 共同 |
| F-CLI3b `s7_decide_mapping_table`（domain） | §10.7.3 每列一案（含四個只 reject 的列回 `Unsupported`） | 為未定義 payload 編造 DecisionKind | 共同 |
| F-CLI4 | §6.10 | — | 兩平台 |
| F-CLI5 `m3_status_and_doctor_render_without_rust_identifiers` | `--text` 輸出不含任何 `EXACT_WHITELIST` 名稱與 snake_case 列舉字串以外的 Rust 識別字 | 輸出 `RequiredSkillInvalid` 之類 | 共同 |
| F-CLI6 `r04_submit_requires_spec_with_acceptance_criteria` | 無驗收標準的 spec → 退出碼 2 | 建立 claim | 共同 |

### 10.8 操作者走查（延至 M4；astra r1-Y1，Q-37）
合成稿的 E0 走查（development claim 經 planner→build→gate→review→ship candidate→decide→本機 Merge→`Close(Done)`，及 PowerShell smoke）**整體延至 M4**：它依賴本機 Merge 與 V8 live 對帳（M4 L2152），M3 出關＝E1～E7＋E8。M3 以下列既有測試證明各機制串得起來，不另寫走查：crash injection 鏈 K1～K11（真 git、真 worktree、`thala cancel` 結案、Cleanup Zero，§10.5）、`s17f_6_cleanup_zero_after_real_claim_close`、F-C8 系列、F-R1～F-R5、F-CLI 系列。Windows 端的整合覆蓋由各 `windows_` 測試與 F-SH1、F-H 系列在 windows-latest 執行（驗收要求 `windows_` 測試數 > 0）。`thala-fake-harness`、`RepoFixture` 與 tempdir 的測試環境規則見 §12.0。

---

## 11. monitor 與 minimal C6

### 11.1 原則與最小查詢集合（L1374、L1420、V7 L655；§15.1 L1378–1383；Q-08；G1）
- monitor server 是 daemon process 內的獨立 thread（daemon 長駐，Core 重啟期間 monitor 仍可回答——C6「Monitor 與 query 必須持續運作」）；每連線一個 std thread、每 thread 一條唯讀 SQLite 連線（`open_read_only`，`query_only=1`）；只讀表、`derived_views` 與 runtime 檔；**不得**引用 `derive_next_step`、`next_step_view`、`workflow_progress*`、`projection::admit`、任何 store 寫入口（以 F-E8／F-E10 的行為測試證明 monitor 只回 persisted view；原字串 lint 已刪，astra r1-Y5）。下一步、問題與進度一律取 Core 寫入的 `derived_views`；pending launch、launch 拒絕理由與回答要求直接讀 jobs、launch_refusals、answer_requests 表（facts 讀取，不是推導）。
- daemon 被殺時 monitor 一併不可用 → CLI 降級（§10.7.4，B-OB）。

| `MonitorQuery` | §15.1（L1378–1383）／完整版（L1411–1418） | 來源 |
|---|---|---|
| `Status{claim}` | status／GetClaim | claims、closure、`derived_views`、jobs（Launched）、jobs（current Ready）、launch_refusals、answer_requests |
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
| F-E13 `s15_cli_status_degrades_to_read_only_sqlite_when_monitor_down` | kill daemon 後 `thala status`：`degraded=true`；claims 與 agents 仍列出、`view_stale` 照實 | CLI 失敗或自行推導 | 兩平台 |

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
| F-C6-7 `c6_local_gate_completes_when_all_subscriptions_unavailable`（astra r1-19） | 三個 harness 全部 `UnavailableDoctor`（缺 CLI／未登入）；claim B 的本機 gate stage Ready | B 的 gate job 照常 launch 並完成、evidence 形成；`agent_model == AgentModel::local_gate()`；未呼叫任何 harness、未讀 quota；A、C 為 `Blocked{NoEligibleAgentModel}` | gate stage 因訂閱不可用而 blocked | 兩平台 |
| F-C6-6 `c6_corrupt_derived_view_row_isolated_to_that_claim` | 把某 claim 的 `derived_views.view_json` 改壞 | 該 claim 的查詢回 `ViewUnavailable`；`DecisionQueue`／`Status` 跳過該列並列出其餘；下一 tick 覆寫修復 | monitor 整體失敗 | 共同 |
| （再推 M4） | GitHub 403／429 | M3 無 live 來源（§0.5-6） | — | — |

M3 的 minimal C6 通過不等於 M4 的「C6 execution subset」（L2162，容器內重驗；分界計畫未定義，Q-16）。

---

## 12. 測試計畫

### 12.0 總則（故障優先的測試環境）
- **禁真實 `$HOME`／使用者設定／網路**：`crates/thala-daemon/tests/common/` 提供 `TestRuntime::new()`：建立 temp 根目錄，下設 `home/`（temp HOME 與 `credential_source_home`）、`state/`（state db、`daemon-ready.json`、`core-tick.json`）、`runtime/`、`worktrees/`、`isolation/`、`job-homes/`、`skill-mounts/`、`skills/`、`skill-cache/`、monitor endpoint（Unix：temp 內 socket；Windows：`\\.\pipe\thala-test-<隨機>`）、`RepoFixture` repo；所有 daemon／Core／CLI／wrapper 子程序以 `env_clear()` 後明列的環境啟動（`HOME`／`USERPROFILE` 指向 temp `home/`、`PATH` 前置 fake harness 目錄、`GIT_CONFIG_NOSYSTEM=1`、`GIT_CONFIG_GLOBAL=<空檔>`、`THALA_*_BIN` 指向 fake harness）。建構時斷言所有路徑皆在 tempdir 內、且不等於行程原本的 `HOME`（`test_runtime_never_points_at_real_home`）。
- **fake harness**（G4）：`thala-fake-harness`（`test-support` bin）以 `THALA_FAKE_AS=<codex|claude|agy>` 扮演三 harness；行為由 `THALA_FAKE_SCENARIO=<scenario.json>` 決定（版本字串、登入狀態、額度輸出、model 清單、回報的 model、payload、使用的 skill、stderr 標記文字、sleep 秒數、要執行的 git 動作、fork 子孫層數、是否改寫 `skill_mount` 內 skill、是否背景殘留子行程）；每次被呼叫把 argv 附加到 `argv.log`、把「是否收到 prompt 檔或 launch 旗標」計入付費計數檔、把每 attempt 的執行次數計入執行計數檔。Windows 與 Linux 用同一 Rust bin（不需 .cmd／.ps1 版）。
- **重啟者**：C8／crash fixture 一律由 test harness 扮演 daemon 的 supervisor（kill → 以相同 `RuntimePaths` 重 spawn → 等 `daemon-ready.json` → 斷言）；Core 的重啟由 daemon 的監督負責（F-C8-A1 驗證）。
- **信任模式**：CI 一般步驟以 `same_uid_execution_enabled=true` 且測試 claim 的授權 `same_uid_opt_in=true` 執行（testkit `development_m3()` 預設；F-U5、F-U13 另驗未開時的行為）；root 模式測試（F-U1、F-U3、F-U4、F-U7～F-U9 與 F-1302-20 的 sudo 版、F-T2）以 `#[ignore]` 標記、由 CI sudo 步驟執行（§12.5）。
- **root 模式的 TestRuntime**（審查回應第 30 條）：`tempfile` 在 Unix 建的目錄是 0700，root 模式下 job UID 進不去；因此 root 模式下 `TestRuntime` 把 temp 根目錄 chmod 0711，並依 §6.9 逐一設定子目錄擁有者與權限（runtime 目錄 root:core 0750、job HOME 與 worktree 屬 job UID、state dir 屬 Core UID 0700、`.git` 依 §6.9.4 布局）；自檢測試 `test_runtime_root_mode_paths_traversable_by_job_uid`。persona 使用者與群組（builder、reviewer、core，固定 UID／GID）由 CI 步驟 `useradd`／`groupadd` 建立，`RepoFixture` 在 root 模式下 `chgrp` 共用 `.git` 子目錄（§12.5）。
- **時間**：所有等待以「條件輪詢＋上限」實作（上限預設 30 s，可由 `THALA_TEST_TIMEOUT_SECS` 放寬），不用固定 sleep。
- **命名**：計畫可追溯 id 前綴（m2 風格）：`s7_*`、`s8_2_*`、`s9_*`、`s11_*`、`s11_12_*`、`s12_6_*`、`s15_*`、`s17_2_*`、`s17c_8_*`、`s17f_*`、`s5_*`、`c3_*`、`c4_*`、`c5_*`、`c6_*`、`c8_*`、`e7_*`、`v4_*`、`v7_*`、`r04_*`、`wp9_gap_05_*`、`m2_adv_08_*`、`wp6_dev_03_*`、`spike_*`、`m3_*`；平台專屬名稱含 `linux_`／`windows_` 並以 cfg 守衛。
- **兩層**：domain 純函式（`inspect_outcome`、`rediscover_decision`、`classify_failure`、`actual_build_from_location`、`job_result_from_terminal`、`workspace_violation`、`validate_skill_directory`、`runtime_instance_for`、`reconcile_pending_ready`、`stage_dispatch_holds`、`launch_capacity_ok`、`merge_discovery`、`effective_availability`、`decision_for_answer`）各有表驅動＋proptest；daemon 整合測試只驗 I/O 接線與故障恢復，不重複純規則。

### 12.1 類別
- **A. domain 單元／property**（`crates/thala-domain/tests/`）：F-P4、F-P5、F-P6、F-T4、F-T5、F-T6、F-L9、F-L11、F-CAP4、F-RI3、F-C5-6、F-C5-7、`c4_379_gate_nonzero_exit_is_completed_with_fail_verdict`（表驅動部分）、（`harness_table_free_commands_valid` 表移至 WP8，§14.6 m3-wp1-scope）、`actual_build_from_location` 表（每欄一反例）＋property `c4_1302_load_rule_never_substitutes_head_without_location`、`job_result_from_terminal` 表（§7.4.1 每列一案）、`workspace_violation`、`validate_skill_directory`（每個 `SkillInvalidReason`）＋`s9_4_tree_digest_order_independent`、`stage_required_skill_digests_with_adopted`（`s9_m3_*`）、`decision_for_answer`（F-CLI3b）、`worktree_condition_with_exit`（`s17f_4_condition_with_exit_matches_m2_on_234`）、`snapshot_m1_agent_capability_and_quota_json_round_trip_id_unchanged`、`gate_verdict_from_exit`、`s11_12_availability_inputs_unknown_login_is_credential_ok_logged_out_is_not`、`s17_2_merge_discovery_and_expiry_table`（含 `merge_quota_observation`，其 `credential_ok`／`cli_present` 由 `DiscoveryRecord` 重建）、`s7_2_stage_dispatch_holds_table`（含 property：任意 decisions（含 `BlockedResolved`）不改變輸出，astra r2-1；`launch_pending_jobs` 中的 Ready 列不論 current 都使同 stage 得 `ExitUnconfirmed`，astra threat-A 1）、`authorization_same_uid_opt_in_default_false_digest_unchanged`（astra threat-A 9）、`s7_2_launch_capacity_ok_table`、`s7_2_dispatch_capacity_ok_table`、`s7_5_non_gate_stage_selection_unchanged`（§13.2 第 13 列的回歸 property）、`c4_1302_gate_runner_artifact_rules_table`（產物在 target 內／外、不在基準內、digest 前後相等；CargoTest build 失敗；WorktreeExec 的 tracked 入口與宣告 package 的載入位置，astra r2-5／r2-6；owner 裁決 A）、`s11_3_envelope_wire_round_trip_and_deny_unknown_fields`、`s15_notification_event_id_stable`、`s15_events_page_gapless_rule`、`wp9_gap_05_cancelled_job_result_never_triggers_retry`、testkit `wp6_dev_03_m3_review_surfaces_exclude_base`。M1＋M2 既有測試全綠；8 個 workflow identity hex 不變。
- **B. store**（`crates/thala-store/tests/`）：migration 0004（§5.0 既有測試修改＋`v3_database_migrates_to_v4_preserving_rows`）、0004 每個 trigger 一案（CASES）、§5.4 每個入口的冪等與拒絕（`dispatch_job_writes_job_and_reserve_atomically`、`supersede_ready_job_releases_once`、`launch_job_writes_runtime_envelope_columns_once`、`harvest_job_result_is_idempotent`、`harvest_rejects_result_for_ready_job`、`persist_derived_view_emits_hint_only_on_change`、`dispatch_job_refuses_when_slots_full`（F-CAP2）、`load_slot_usage_counts_ready_and_uncollected_launched`（pending Ready、launched、worktree 預留分列）、`record_worktree_cleanup_failed_writes_observation_not_event`、`answer_requests_outcome_written_once`、`record_launch_refusals_upserts_without_hint_when_unchanged`、`isolated_snapshot_skipped_by_loader`、`record_runtime_instance_refuses_while_previous_instance_jobs_unconfirmed`、`dispatch_job_ledger_sequence_passes_ledger_apply`、`supersede_ready_job_ledger_sequence_passes_ledger_apply`、F-B3、F-B4、`cancel_claim_marks_jobs_not_current_and_supersedes_ready`、`insert_snapshot_if_changed_dedups_by_body_digest`、`record_runtime_instance_is_idempotent`、`process_tree_exits_rejects_null_reason_foreign_instance_and_manual_origin`、`load_process_tree_exits_rejects_inconsistent_rows`、F-L17 `dispatch_job_refuses_while_same_stage_process_unconfirmed`（含 `begin_launch` 重驗與 `jobs_launch_pending_only_while_ready`）、`s15_4_every_writer_entry_emits_hint_in_same_transaction`）、`load_claim_facts_with_runtime_sets_instance_and_exits`、`adopted_skill_list_loaded_from_plan_digest`、`store_does_not_infer_current_runtime_instance_from_historical_jobs`（既有，維持）、`fixture_only_entrypoints_not_called_outside_fixture_writer`、`s5_dual_writer_stress_no_busy_error`、F-E2、F-E3、F-E6、F-E7、F-H3、F-L5、F-L6、F-L7、F-L8、F-B1、F-B2、`s17f_4_live_condition_one_from_daemon_exit_record`。
- **C. daemon 整合**（`crates/thala-daemon/tests/`，需 fake harness 者檔首 `#![cfg(feature = "test-support")]`）：F-SH、F-SD1～SD3、F-H、F-X、F-T2、F-T3、F-L0～L4、F-L10、F-L12～L16、F-PT1～PT5、F-U1～U10、F-U13、F-P1～P3、F-P7、F-C8（含 C2、C3）、F-CL、F-K-confirm／confirm3／confirm4／confirm5／refuse／hold（confirm2 隨人工確認路徑刪除，astra threat-A）、F-RI1、F-RI2、F-RI4、F-CLI4 系列（含 4g）、F-CAP1、F-CAP3、K1～K11（＋三條 `_other_process`）、`s11_7_wrapper_killed_after_runtime_json_is_adopted_then_crash`、F-W1～W7、F-W10、F-W11、F-C5（含 8）、F-C6（含 3b、7）、F-R1～R5、F-A（含 11、12、13、14）、F-Z1～Z3、F-S1～S16、F-S18、F-S19、F-G、F-1302-1～13、F-1302-15～17、F-1302-20～22、`c4_1302_repair_builder_build_id_from_launch_tree`、`c4_1302_synthesized_failure_for_candidate_input_is_history_only_and_repaired`、`c4_1302_reviewer_timeout_with_wrapper_alive_is_applied_timeout`、`c4_379_*`（四條）、F-CLI、F-E1、F-E4、F-E4b、F-E5、F-E8～E13、`s11_12_declared_model_without_observation_is_labelled_unverified`、`c6_eight_claims_parallel_tick_budget`、`test_runtime_root_mode_paths_traversable_by_job_uid`。
- **D. thala-git**（`crates/thala-git/tests/`）：`git_worktree_add_list_remove_prune_round_trip`、`git_worktree_list_porcelain_parses_detached_and_prunable`、`git_for_each_ref_prefix_lists_ship_refs`、`git_local_branches_prefix`、`git_status_including_ignored_reports_ignored_files`、`git_update_ref_cas_rejects_moved_target`、`git_read_blob_at_commit_ignores_worktree_edits`、`git_commands_carry_hooks_path_and_safe_directory`（共用 command 建構必帶 §6.9.4 參數）、`git_tracked_file_baseline_reads_worktree_bytes_without_filters`（CRLF 工作樹、clean／smudge filter 與 external diff 皆不被呼叫）、`git_commit_is_ancestor_detects_descendant_and_non_descendant`（launch commit 本身與其後代為 true、他 branch 與較舊的 commit 為 false；owner 裁決 A）、`m2_adv_08_resync_child_ref_written_in_same_operation`；既有 `git_unimplemented_operations_are_rejected_not_unknown` 不改（Merge 仍未實作，astra r1-Y1）；兩平台真跑。
- **E. lint**：`unsafe_only_in_platform_modules`、`daemon_reads_env_only_in_bin_main`、`s11_2_daemon_holds_no_workflow_state`、`daemon_calls_only_runtime_writer_entry_points`、`core_and_cli_do_not_call_runtime_writer_entry_points`、`store_transactions_do_not_spawn_processes`、`m3_spec_prose_types_are_declared`、`markdown_docs_pass_naming_lint`（含 m3-spec）、`spec_types_are_whitelisted`（m1∪m2∪m3）、`no_pub_type_alias_for_new_types`（含 thala-daemon）、`ci_crash_point_compiled_out_without_feature`（CI 步驟，獨立 target 目錄，非 `cargo test` 內測試）、`fixture_only_entrypoints_not_called_outside_fixture_writer`（五個入口）、`s11_daemon_log_messages_use_unified_names`。已有行為測試的字串 gate 已刪（§2.4 第 6 點）。
- **F. Windows spike**（WP3；`crates/thala-daemon/tests/windows_spike.rs`）：`spike_windows_job_object_reopen_by_name_after_creator_exit`、`spike_windows_named_pipe_round_trip`、`spike_pwsh_version_and_native_exit_code`、`spike_windows_wrapper_self_assign_before_spawn`、`spike_windows_boot_id_stable_within_boot`。

### 12.2 fixture 索引（輸入／期望／反例見各章表格）

| fixture | 測試名 | 檔案 | 平台 | 重啟者 | 章節 |
|---|---|---|---|---|---|
| F-SH1 | `s12_6_job_runs_in_platform_shell` | daemon/tests/launch.rs | 兩 | — | §6.1 |
| F-SH2 | `s11_2_daemon_holds_no_workflow_state` | daemon/tests/lint.rs | 共 | — | §6.1 |
| F-SD1 | `linux_s11_2_daemon_sigterm_leaves_jobs_running`／Windows `windows_s11_2_daemon_ctrl_break_leaves_jobs_running`（共用 `s11_2_daemon_shutdown_leaves_jobs_running`） | daemon/tests/lifecycle.rs | 兩 | test harness | §6.1.2 |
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
| F-PT1 | `linux_s11_2_process_group_kill_reaches_grandchildren` | daemon/tests/process_tree.rs（WP6：kill_tree 後 session 清空）＋daemon/tests/cancel.rs（WP7：process_tree_exits） | Linux | — | §6.6 |
| F-PT2 | `s11_2_windows_job_object_survives_daemon_exit_and_reopens_by_name` | daemon/tests/process_tree.rs | Windows | test harness | §6.6 |
| F-PT3 | `windows_s11_2_terminate_job_object_clears_child_tree` | daemon/tests/process_tree.rs | Windows | — | §6.6 |
| F-PT4 | `linux_s11_2_daemon_pty_death_does_not_hup_detached_job` | daemon/tests/process_tree.rs | Linux | test harness | §6.6 |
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
| F-K-confirm | `c8_unreadable_job_has_no_manual_release_and_exits_only_mechanically`（astra threat-A 改名） | daemon/tests/inspect.rs（WP7：daemon 半邊）＋daemon/tests/cli.rs（WP13：CLI 拒絕與 cancel） | 共 | — | §6.7.2 |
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
| — | `s9_2_canonical_skill_pinned_copy_matches_manifest`（真實內容交付後才新增） | daemon/tests/skills.rs | 共 | — | §9.7 |
| F-W1～W5 | `e7_*`、`s17f_2_worktree_add_failure_keeps_job_ready_and_reports_doctor` | daemon/tests/e7.rs、daemon/tests/worktree.rs（F-W5 兩半：WP12a 建立失敗半邊、WP13 結案與 Cleanup Zero 半邊，astra threat-A 11） | 兩／共 | — | §10.1、§10.4 |
| F-W10、F-W11 | `e7_unregistered_worktree_isolated_before_harvest_still_branch_mutation`、`s17f_2_reconcile_moves_only_orphans_under_worktree_root` | daemon/tests/e7.rs、daemon/tests/worktree.rs | 兩 | —／daemon | §10.3、§10.4 |
| K1～K11 | `s17f_k<n>_*`（十一條＋`_other_process` 三條） | daemon/tests/crash.rs | 兩 | daemon／Core／wrapper | §10.5 |
| — | `s17f_4_live_condition_one_from_daemon_exit_record` | store/tests/worktree_live.rs | 共 | — | §10.2 |
| — | `s17f_2_unregistered_directory_isolated_not_deleted_live`、`s17f_6_cleanup_zero_after_real_claim_close` | daemon/tests/worktree.rs | 兩 | — | §10.3、§10.6 |
| F-CLI1～6 | §10.7 表 | daemon/tests/cli.rs、domain/tests/m3_decide.rs | 共 | — | §10.7 |
| F-E1～E13 | §11.2～11.3 表 | daemon/tests/monitor.rs、store/tests/notifications_are_hints.rs | 兩／共 | — | §11 |
| F-C6-1～6 | `c6_*` | daemon/tests/c6.rs | 兩／共 | — | §11.5 |
| — | `c6_eight_claims_parallel_tick_budget`（非出關） | daemon/tests/capacity.rs | Linux | — | §11.4 |
| F-SD3 | `s11_2_second_daemon_refuses_to_start` | daemon/tests/lifecycle.rs | 兩 | — | §6.1.1 |
| F-PT5 | `linux_s11_2_setpgid_child_keeps_tree_alive_and_is_killed` | daemon/tests/process_tree.rs | Linux | — | §6.2.3 |
| F-T6 | `job_result_unparseable_terminal_checked_before_timed_out` | domain/tests/m3_pure.rs | 共 | — | §7.4.1 |
| F-L10 | `s11_7_keep_for_doctor_ready_job_not_relaunched` | daemon/tests/launch.rs | 共 | — | §6.3 |
| F-L11 | `s7_2_effective_step_only_rewrites_pending_attempts` | domain/tests/m3_pending_ready.rs | 共 | — | §7.2.2 |
| F-P6 | `c8_rediscover_decision_exhaustive_table` | domain/tests/c8_rediscover.rs | 共 | — | §6.7 |
| F-C8-C2、C3 | `c8_c_instance_change_with_live_process_is_not_confirmed_absent`、`c8_c_confirmed_absent_job_is_harvested_and_next_attempt_generation_plus_one` | daemon/tests/c8.rs | 共＋Linux | test harness | §6.7 |
| F-K-confirm3 | `c8_confirm_absent_ready_launch_only_abandons`（F-K-confirm2 隨人工確認路徑刪除，astra threat-A） | daemon/tests/inspect.rs | 共 | — | §6.7.2 |
| F-RI4 | `s17c_8_windows_boot_epoch_stable_within_boot` | daemon/tests/lifecycle.rs | Windows | — | §6.8 |
| F-U7～U9 | `s11_6_builder_planted_hook_and_repo_config_never_executed_by_daemon_or_core`、`s11_6_root_measurement_succeeds_on_job_owned_worktree`、`s11_6_payload_symlink_not_followed_by_wrapper` | daemon/tests/uid.rs（WP6：wrapper 讀檔與量測）＋daemon/tests/uid_daemon.rs（WP7／WP12a：worktree add、Core update-ref） | Linux（sudo 版）／共 | — | §6.9.4 |
| — | `test_runtime_root_mode_paths_traversable_by_job_uid` | daemon/tests/uid.rs | Linux（sudo） | — | §12.0 |
| F-CLI4g | `wp9_gap_05_launch_racing_cancel_is_cancelled_and_cleaned` | daemon/tests/cancel.rs | 共 | — | §6.10 |
| F-B3、F-B4 | `ledger_chain_dispatch_supersede_close_pass_ledger_apply`、`launch_after_supersede_does_not_bind_released_reservation` | store/tests/budget.rs | 共 | — | §7.8 |
| F-1302-8～10 | `c4_1302_reviewer_result_measured_and_applied`、`c4_1302_live_installed_binary_on_path_is_history_only`、`c4_1302_non_current_harvest_does_not_raise` | daemon/tests/harvest_1302.rs | 共 | — | §7.4.2 |
| — | `c4_1302_repair_builder_build_id_from_launch_tree`、`c4_1302_synthesized_failure_for_candidate_input_is_history_only_and_repaired`、`c4_1302_reviewer_timeout_with_wrapper_alive_is_applied_timeout` | daemon/tests/harvest_1302.rs | 共 | — | §7.4.1、§7.4.2 |
| — | `c4_379_gate_nonzero_exit_is_completed_with_fail_verdict`、`c4_379_review_verdict_from_findings_not_payload_field` | daemon/tests/harvest.rs＋domain/tests/m3_pure.rs | 共 | — | §7.4.3 |
| F-C5-6、7 | `c5_failure_without_identity_keeps_failure_class`、`c5_alias_table_exact_match_only` | domain/tests/m3_pure.rs | 共 | — | §7.5 |
| F-Z3 | `s11_12_shipped_harness_tables_free_commands_disjoint_from_launch` | daemon/tests/discovery.rs | 共 | — | §8.2 |
| F-A6b | `s17_2_unknown_login_resolved_by_real_job_result` | daemon/tests/discovery.rs | 共 | — | §8.4 |
| — | `s11_12_declared_model_without_observation_is_labelled_unverified` | daemon/tests/discovery.rs | 共 | — | §8.7 |
| F-S11～S14 | `s9_4_excluded_files_never_materialized`、`s9_4_cache_entry_content_matches_its_digest`、`s9_6_required_skill_omitted_is_contract_violation`、`s9_6_unreported_usage_harness_ineligible_for_required_skill_stage` | daemon/tests/skills.rs | 共 | — | §9.4、§9.6 |
| — | `s11_7_wrapper_killed_after_runtime_json_is_adopted_then_crash` | daemon/tests/crash.rs | 兩 | daemon | §10.5 |
| F-E4b | `s15_notification_event_id_unique_across_transactions` | store/tests/notifications_are_hints.rs | 共 | — | §11.2 |
| F-C6-3b | `c6_malformed_global_snapshot_quarantined_all_claims_keep_next_step` | daemon/tests/c6.rs | 共 | — | §11.5 |
| F-L12～L16 | `s11_7_crash_during_launch_preparation_resumes_or_reclaims`、`s11_7_wrapper_delayed_runtime_json_is_adopted_not_relaunched`、`s11_7_runtime_json_timeout_with_unreadable_scan_keeps_for_doctor`、`s11_7_runtime_json_timeout_never_kills_live_wrapper`（astra threat-A 改寫改名）、`s11_7_spawned_before_launched_window_never_redispatches_stage` | daemon/tests/crash.rs（F-L12、F-L16）、daemon/tests/launch.rs（F-L13～L15） | 兩／共 | daemon | §6.3 |
| F-L17 | `dispatch_job_refuses_while_same_stage_process_unconfirmed` | store/tests/dispatch.rs | 共 | — | §7.2.2 |
| F-P7 | `c8_pid_reused_tree_nonempty_or_unreadable_never_confirms_exit` | daemon/tests/inspect.rs＋domain/tests/c8_rediscover.rs | 共＋Linux | daemon | §6.7 |
| F-K-confirm4、F-K-hold | `c8_confirm_absent_with_expected_build_and_live_process_never_redispatches_core_half`、`s7_2_stage_with_unconfirmed_exit_is_not_redispatched` | daemon/tests/inspect.rs、daemon/tests/core_loop.rs | 共 | — | §6.7.2 |
| F-K-confirm5 | `c8_no_expected_build_job_continues_after_confirmed_exit` | daemon/tests/inspect.rs | 共 | — | §6.7.2 |
| F-CAP1、F-CAP2 | `s7_2_capacity_global_one_two_ready_claims_launch_one_at_a_time`、`dispatch_job_refuses_when_slots_full` | daemon/tests/launch.rs、store/tests/dispatch.rs | 共 | test harness／— | §7.2.3 |
| F-CAP3 | `s7_2_capacity_tightened_existing_ready_advance_one_by_one`（Core＋daemon 同時運行，兩種順序） | daemon/tests/launch.rs | 共 | test harness | §7.2.3 |
| F-CAP4 | `s7_2_capacity_wait_never_supersedes_valid_pending_ready` | domain/tests/m3_pending_ready.rs | 共 | — | §7.2.3 |
| F-1302-11～13 | `c4_1302_declared_local_but_external_program_executed_is_history_only`、`c4_1302_build_straggler_reaped_and_artifact_digest_checked_after_run`（UID 版 sudo）、`c4_1302_crlf_checkout_unmodified_is_not_flagged` | daemon/tests/harvest_1302.rs（F-1302-12 的 sudo 版在 daemon/tests/uid.rs） | 共／Linux／兩 | — | §7.4.2 |
| F-1302-15～17 | `c4_1302_cargo_partial_artifacts_with_compile_failure_is_not_pass`、`c4_1302_worktree_exec_tracked_script_with_package_in_worktree_binds_build`、`c4_1302_worktree_exec_installed_package_loaded_outside_worktree_is_history_only` | daemon/tests/harvest_1302.rs | 兩 | — | §7.4.2 |
| F-1302-20～22 | `c4_1302_uid_worktree_exec_bootstrap_via_evidence_pipe`（sudo 版在 daemon/tests/uid.rs）、`c4_1302_worktree_exec_unloaded_or_child_process_package_is_history_only`、`c4_1302_cargo_test_args_forwarded_only_ignored_failure_is_fail` | daemon/tests/harvest_1302.rs | 兩／Linux（sudo） | — | §7.4.2 |
| F-C5-8 | `c5_payload_self_reported_model_does_not_override_native_identity` | daemon/tests/c5.rs | 兩 | — | §7.5 |
| F-S15、F-S16、F-S18、F-S19 | `s9_6_required_skill_runtime_unreported_is_contract_violation`、`s9_4_materialized_script_keeps_executable_bit_and_runs`、`s9_2_entry_symlink_outside_root_valid_nested_escape_invalid`、`s9_7_thin_skill_vendored_content_pinned_across_source_update` | daemon/tests/skills.rs | 共／Linux／兩／兩 | — | §9.2、§9.4、§9.6、§9.7 |
| F-W6、F-W7 | `e7_uid_builder_cannot_write_refs_or_worktree_metadata`（sudo）、`s17f_4_remove_failure_after_deleted_is_retried_after_restart` | daemon/tests/uid_daemon.rs、daemon/tests/worktree.rs | Linux（sudo）／兩 | —／daemon | §10.4、§10.3 |
| F-A11、F-A12 | `s17_2_unknown_quota_no_reset_recovers_after_one_hour`、`s17_2_unknown_discovery_does_not_erase_valid_failure_observation` | daemon/tests/discovery.rs | 共 | — | §8.4 |
| F-A13 | `s17_2_valid_rate_limit_survives_unreadable_quota_through_persisted_snapshot` | daemon/tests/discovery.rs | 共 | — | §8.4 |
| F-A14 | `s17_2_valid_rate_limit_with_new_logged_out_or_missing_cli_is_unavailable_doctor` | daemon/tests/discovery.rs | 共 | — | §8.4 |
| F-R5 | `s11_12_stuck_harness_does_not_delay_status_cancel_or_other_launch` | daemon/tests/regression.rs | 兩 | — | §8.7 |
| F-C6-7 | `c6_local_gate_completes_when_all_subscriptions_unavailable` | daemon/tests/c6.rs | 兩 | — | §11.5 |
| F-U10 | `s11_6_same_uid_ship_required_gate_evidence_not_accepted` | daemon/tests/harvest.rs | 兩 | — | §6.9.2 |
| F-U13 | `s11_6_same_uid_requires_authorization_opt_in_rechecked_at_launch` | daemon/tests/uid_daemon.rs（WP7：launch 重查與 `begin_launch`）＋daemon/tests/core_loop.rs（WP10：派工閘與收緊） | 兩 | — | §6.9.2 |

### 12.3 出關條件 → 測試（M3 出關＝E1～E7＋E8；每條至少一個；全部需在兩平台 CI 綠，平台專屬者在其平台綠）

`_core_half` 後綴表示該 fixture 的 Core 半邊測試（另一半在 daemon 層）。

| 出關 | 測試（全部列出） |
|---|---|
| E1 | `c8_a_core_kill_reattaches_same_attempt_same_generation`、`c8_a_core_kill_mid_harvest_is_atomic`、`c8_b_daemon_sigkill_rediscovers_by_durable_identity`、`c8_b_new_daemon_can_inspect_cancel_collect_without_being_parent`、`c8_b_job_exit_while_daemon_down_is_collected`、`c8_core_singleton_after_daemon_restart`、`s11_5_logs_survive_launcher_death`、`s11_5_terminal_json_half_write_is_never_read`、`s11_3_envelope_five_files_written_durably`、`c8_pid_reuse_start_time_mismatch_is_foreign_and_never_signalled`、`c8_harvest_never_while_tree_alive`、`s17c_8_runtime_instance_reused_across_daemon_restart`、Linux `linux_s11_2_daemon_sigterm_leaves_jobs_running`；Windows `windows_s11_2_daemon_ctrl_break_leaves_jobs_running`（共用 `s11_2_daemon_shutdown_leaves_jobs_running`；核對 2026-10-13）、`s11_2_second_daemon_refuses_to_start`、`c8_c_instance_change_with_live_process_is_not_confirmed_absent`、`c8_rediscover_decision_exhaustive_table`、`s11_7_keep_for_doctor_ready_job_not_relaunched`、`s11_7_crash_during_launch_preparation_resumes_or_reclaims`、`s11_7_wrapper_delayed_runtime_json_is_adopted_not_relaunched`、`c8_pid_reused_tree_nonempty_or_unreadable_never_confirms_exit`、`c8_confirm_absent_with_expected_build_and_live_process_never_redispatches_core_half`（核對 2026-10-13）、`c8_no_expected_build_job_continues_after_confirmed_exit`、`s7_2_stage_with_unconfirmed_exit_is_not_redispatched`、`s11_7_spawned_before_launched_window_never_redispatches_stage`、`c8_unreadable_job_has_no_manual_release_and_exits_only_mechanically` |
| E2 | `c5_observed_model_mismatch_is_contract_violation`、`c5_unobservable_identity_is_not_silent_success`、`c5_payload_self_reported_model_does_not_override_native_identity`（核對 2026-10-13）、`c6_local_gate_completes_when_all_subscriptions_unavailable`、`c5_ignored_option_is_contract_violation`、`c5_failure_without_identity_keeps_failure_class`、`c5_alias_table_exact_match_only`、`c6_malformed_global_snapshot_quarantined_all_claims_keep_next_step`、`c6_executor_config_corruption_blocks_only_dependent_claim`、`c6_missing_cli_marks_doctor_other_harness_continues`、`c6_malformed_snapshot_is_not_persisted_and_projection_survives`、`c6_timeout_classified_timeout_not_unknown`、`c6_one_claim_facts_error_does_not_stop_tick` |
| E3 | `s11_12_status_agents_equal_availability_table`、`s11_12_discover_reports_six_fields_per_harness`、`s11_12_zero_paid_calls_argv_subset_of_command_table`、`s11_12_table_outside_command_refused`、`s11_12_shipped_harness_tables_free_commands_disjoint_from_launch`、`s17_2_unknown_login_resolved_by_real_job_result`、`s11_12_declared_model_without_observation_is_labelled_unverified`、`s11_12_stuck_harness_does_not_delay_status_cancel_or_other_launch`、`s17_2_unknown_quota_no_reset_recovers_after_one_hour`、`s17_2_unknown_discovery_does_not_erase_valid_failure_observation`、`s17_2_valid_rate_limit_survives_unreadable_quota_through_persisted_snapshot`、`s17_2_valid_rate_limit_with_new_logged_out_or_missing_cli_is_unavailable_doctor`、`s17_2_*`（八列） |
| E4 | `s9_6_1_status_skill_list_equals_directory`、`s9_6_1_new_skill_visible_to_next_job_without_restart_core_half`（核對 2026-10-13）、`s9_6_1_broken_required_skill_is_reported_in_core_projection`（核對 2026-10-13）、`s9_6_1_every_job_records_list_digest_and_used_skills`、`s9_4_materialized_bytes_match_pinned_digest_and_survive_store_update`、`s9_4_skill_mutated_during_job_is_input_mutation`、`s9_4_excluded_files_never_materialized`、`s9_4_cache_entry_content_matches_its_digest`、`s9_6_required_skill_omitted_is_contract_violation`、`s9_6_unreported_usage_harness_ineligible_for_required_skill_stage`、`s9_6_required_skill_runtime_unreported_is_contract_violation`（併入 `s9_6_1_every_job_records_list_digest_and_used_skills` 的 unreported 段；純函式表格第 10 列在 thala-domain `tests/m3_pure.rs`；核對 2026-10-13）、`s9_4_materialized_script_keeps_executable_bit_and_runs`、`s9_2_entry_symlink_outside_root_valid_nested_escape_invalid`、`s9_7_thin_skill_vendored_content_pinned_across_source_update`（以上皆 fake harness，只證明管線）＋**真實 harness 證據**：每個 `dispatch_enabled` harness 在 owner 實際環境至少一個真實 job 的 skill 交付與使用紀錄（WP15 出關報告）；缺任一項 → **E4 未完成**（§9.6；astra threat-A，編排者暫定，Q-54） |
| E5 | `linux_s11_2_process_group_kill_reaches_grandchildren`（核對 2026-10-13）、`linux_s11_2_setpgid_child_keeps_tree_alive_and_is_killed`（核對 2026-10-13）、`linux_s11_2_daemon_pty_death_does_not_hup_detached_job`（Linux；核對 2026-10-13）、`s11_2_windows_job_object_survives_daemon_exit_and_reopens_by_name`、`windows_s11_2_terminate_job_object_clears_child_tree`（Windows；核對 2026-10-13；只有 Job Object 方案算數，§6.6.3） |
| E6 | `s15_3_unix_socket_query_round_trip`（Linux）、`s15_3_named_pipe_query_round_trip`（Windows）、`s15_2_events_after_cursor_replay_then_live_no_gap`、`s15_2_event_written_in_same_transaction_as_state_change`、`s15_2_cursor_replay_has_no_gap_under_concurrent_writes`、`v7_delete_notifications_leaves_query_unchanged_m3`、`s15_version_mismatch_rejected`、`s15_1_query_reads_persisted_view_only`、`s15_notification_event_id_unique_across_transactions` |
| E7 | `e7_uid_builder_cannot_write_refs_or_worktree_metadata`（UID 分離：共用 refs 與 worktree 登記由權限保護）、`e7_builder_branch_switch_is_branch_mutation`、`e7_builder_unregistered_worktree_is_branch_mutation_and_isolated`、`e7_unregistered_worktree_isolated_before_harvest_still_branch_mutation`、`e7_builder_seed_metadata_edit_is_input_mutation`、`e7_readonly_job_detached_head_is_not_violation`（收取時一致；owner 裁決 A 刪除 switch-and-restore 與替代 gitdir 的測試，§1.0） |
| E8 | `s9_2_canonical_skill_pinned_copy_matches_manifest`（兩平台各比對清單的本平台 digest，固定副本含可執行腳本）、`s9_7_thin_skill_vendored_content_pinned_across_source_update`＋實機登記驗收紀錄（四項：存在、Valid、digest 可固定、執行內容受 pin；Thala usage 交付前 E8 未完成，§9.7） |
| S5（範圍，regression） | `c3_1306_live_recoverable_failures_never_block`、`c3_1307_long_job_does_not_block_control_plane`、`c3_1338_live_restart_always_has_exit`、`c3_1170_live_status_shows_exactly_admittable_actions` |
| S3（信任與多 UID） | `s11_6_*`（十一條，含 hook／repo config 不被 thala 端執行、root 量測成功、payload symlink 不跟隨、同 UID 的 ship_required evidence 不接受、同 UID 需授權 opt-in 且於派工與 launch 重查）、`authorization_same_uid_opt_in_default_false_digest_unchanged`、`s11_4_runtime_dir_not_writable_by_job_uid`、`job_result_unparseable_terminal_checked_before_timed_out`、`s17c_8_windows_boot_epoch_stable_within_boot` |
| S1（範圍；§11.12 L1016，非 M3 出關，Q-45） | `s11_12_credential_removed_reflected_on_rediscover` |
| S7（CLI） | §10.7 F-CLI1～6 |
| S8（worktree） | K1～K11（＋三條 `_other_process`）、`s17f_6_cleanup_zero_after_real_claim_close`、`s17f_2_unregistered_directory_isolated_not_deleted_live`、`s17f_2_worktree_add_failure_keeps_job_ready_and_reports_doctor`、`s17f_2_reconcile_moves_only_orphans_under_worktree_root`、`s17f_4_remove_failure_after_deleted_is_retried_after_restart` |
| #1302／gate verdict（m2 §13.3 承接） | `c4_1302_live_*`（含 installed binary）、`c4_1302_uid_worktree_exec_bootstrap_via_evidence_pipe`（核對 2026-10-13；(b) 斷言待補）、`c4_1302_worktree_exec_unloaded_or_child_process_package_is_history_only`、`c4_1302_cargo_test_args_forwarded_only_ignored_failure`、`c4_1302_cargo_runner_forwards_ignored_test_arguments`（拆分；核對 2026-10-13）、`c4_1302_uid_worktree_exec_rejects_external_symlink_entry`、`c4_1302_cargo_test_rejects_external_compiler_artifact`（拆分；核對 2026-10-13）、`c4_1302_build_straggler_reaped_and_artifact_digest_checked_after_run`、`c4_1302_crlf_checkout_unmodified_is_not_flagged`、`c4_1302_cargo_partial_artifacts_with_compile_failure_is_not_pass`、`c4_1302_worktree_exec_tracked_script_with_package_in_worktree_binds_build`、`c4_1302_worktree_exec_installed_package_loaded_outside_worktree_is_history_only`、`c4_1302_reviewer_result_measured_and_applied`、`c4_1302_non_current_harvest_does_not_raise`、`c4_379_harvest_payload_verdict_is_ignored`、`c4_379_gate_nonzero_exit_is_completed_with_fail_verdict`、`c4_379_review_verdict_from_findings_not_payload_field` |
| §11.7 launch 重查／pending Ready／容量／budget | `s11_7_launch_refused_when_any_recheck_fails`、`s11_7_runtime_json_timeout_with_unreadable_scan_keeps_for_doctor`、`s11_7_runtime_json_timeout_never_kills_live_wrapper`、`dispatch_job_refuses_while_same_stage_process_unconfirmed`、`s7_2_capacity_global_one_two_ready_claims_launch_one_at_a_time`、`s7_2_capacity_tightened_existing_ready_advance_one_by_one`、`s7_2_capacity_wait_never_supersedes_valid_pending_ready`、`dispatch_job_refuses_when_slots_full`、`s7_2_pending_ready_job_not_redispatched`、`s12_reserve_not_duplicated_on_refused_launch`、`s7_2_effective_step_only_rewrites_pending_attempts`、`ledger_chain_dispatch_supersede_close_pass_ledger_apply`、`launch_after_supersede_does_not_bind_released_reservation`、`wp9_gap_05_launch_racing_cancel_is_cancelled_and_cleaned`（取消半邊：thala-store `tests/budget.rs`（`launch_racing_claim_close_is_cancelled_without_binding_released_reservation`）；收取半邊：WP10 `tests/harvest.rs`（`wp9_gap_05_launch_racing_cancel_core_collects_closed_claim_as_history_only`）；清理半邊待 WP10／WP12b 整合輪；核對 2026-10-13） |

### 12.4 M2 承接測試（m3-todo、m2-adv、§13.8 M3 待辦）
`fixture_only_entrypoints_not_called_outside_fixture_writer`（m3-todo-01／wp4-dev-03／m2-adv-18；五個入口含 `insert_evidence_fixture_accepted`）；`s7_2_core_loop_always_passes_git`（m3-todo-02／wp5-dev-07）；`s9_m3_*`（m3-todo-03／wp5-dev-13 殘餘缺口）；`wp6_dev_03_m3_review_surfaces_exclude_base`（m3-todo-04／wp6-dev-03）；`c4_379_harvest_*`、`c4_379_gate_nonzero_exit_is_completed_with_fail_verdict`、`c4_379_review_verdict_from_findings_not_payload_field`（m3-todo-05／wp6-dev-04；gate 版與 review 版分開）；`v4_harvest_evidence_subject_and_provenance_from_job`（m2-adv-01／02）；`m2_adv_08_resync_child_ref_written_in_same_operation`（m2-adv-08 前半；Archive 後半再推）；`s17f_4_live_condition_one_from_daemon_exit_record`、`s17f_4_condition_with_exit_matches_m2_on_234`（m2-adv-16）；`wp9_gap_05_*`（wp9-gap-05）。

### 12.5 CI 步驟（WP0）
- Linux：既有五 gate＋`cargo test -p thala-daemon --features test-support`＋`cargo clippy -p thala-daemon --target x86_64-pc-windows-gnu --all-targets -- -D warnings`＋**root 模式步驟**（不以 root 跑 cargo，避免在 runner 的 `CARGO_HOME`／`target/` 留下 root 擁有的檔案）：(1) 以 runner 身分 `cargo test -p thala-daemon --features test-support --no-run --message-format=json`，從輸出取 `uid`、`uid_daemon` 兩個測試執行檔路徑；(2) `sudo groupadd`／`useradd` 建立固定 UID／GID 的 builder、reviewer、core persona；(3) `sudo env -u SUDO_UID -u SUDO_GID -u SUDO_USER <test-exe> --ignored`（兩個執行檔各一次；涵蓋 F-U1、F-U3、F-U4、F-U7～F-U9 sudo 版、F-T2、F-W6、F-1302-12 與 F-1302-20 的 sudo 版、`test_runtime_root_mode_paths_traversable_by_job_uid`；清除 `SUDO_*` 以模擬 production root daemon）；runner 無 sudo 時該步驟失敗即視為 CI 設定問題，不靜默跳過＋`ci_crash_point_compiled_out_without_feature`（`cargo build -p thala-daemon --release --target-dir target/no-test-support` 後 grep 二進位）＋`cargo tree -p thala-daemon -e normal,features` 斷言不含 `thala-store feature "fixtures"`＋`linux_` 測試實際執行數 > 0（解析 pretty 輸出）。
- Windows：既有 `cargo test --workspace`＋`cargo test -p thala-daemon --features test-support`＋記錄並斷言 `$PSVersionTable.PSVersion ≥ 7.4`＋`windows_` 測試實際執行數 > 0（解析 pretty 輸出；G17；避免 `cfg(windows)` 測試在 Linux 編譯掉而假綠）。
- 兩平台 `PROPTEST_CASES=512` 不變。
- **依交付階段啟用**（astra r1-15）：上列步驟不在 WP0 一次全開——WP0 只放入當下即可綠者（既有五 gate、禁字、windows-target clippy、pwsh 版本斷言、`cargo tree` fixtures 檢查）；`cargo test -p thala-daemon --features test-support`、root 模式步驟（`uid` 執行檔）、`linux_`／`windows_` 測試數斷言、`ci_crash_point_compiled_out_without_feature` 由 WP6 啟用；`uid_daemon` 執行檔由 WP7 追加（§13.2 第 9 列）。任何包都不得以空測試檔、空 `#[test]` 或暫時放寬斷言讓步驟變綠。

---

## 13. 工作包（WP）

分支 `feature/m3-core`（自 M2 出關的合併結果分出，由編排者決定）；每包 `THALA_FEATURE=feature/m3-core scripts/wt.sh add <pkg>`，一包一 owner、一包一 worktree（並行 subagent 必須各自 worktree）；合併後 push 讓 Linux＋Windows job 跑在每次合併結果上。Codex sandbox 不能寫 `.git`：各包留在 worktree，由回收腳本提交。

### 13.1 RULES（沿 m2 §12，追加）
- **型別層先成單包（WP1）**：只含 additive 宣告與自含純函式及其表驅動／property 測試；不含任何 I/O；擁有修補 M1／M2 struct literal 與 exhaustive match 構造點的授權（§13.2 第 2 列）。**pub 型別的擁有權**（審查回應第 33 條）：thala-domain 的全部新 pub 型別由 WP1 交付；thala-store、thala-git、thala-daemon 的 pub 型別由該 crate 的擁有包依 §4.9～§4.11 宣告交付（例：`HarvestOutcome`／`DispatchRecord` 由 WP4、`GitWorktreeRecord` 由 WP5、`DaemonConfig`／`CrashPoint` 由 WP6），名稱必須已在 §4.X 或 §4.9～§4.11 的 code block 中；規格外的新 pub 型別一律走 `spec_gaps` 回報編排者。
- **store 拆兩包**（G18）：WP2 只動 SQL 與 migrate／schema／immutability 常數（不依賴 domain 新型別，可與 WP1 平行）；WP4 才寫 store API（依賴 WP1、WP2），testkit 呼叫點同包修補。
- WP0 之後的各包不得修改 `Cargo.toml`／`Cargo.lock`／各 crate `lib.rs` 的 `mod` 宣告／`naming.rs`／`naming_lint.rs`／`scripts/gates.sh`／changelog；這些由 WP0 一次處理：預先宣告全部**原始碼**模組為空檔（thala-daemon 全部模組含 `gate_runner`、`discovery`、thala-domain `pub mod agent;`、**thala-git `pub mod worktree; pub mod refs;`**）、寫好 thala-daemon 的完整依賴（§2.1，含 getrandom、clap）、`[lints]`、`[features] test-support`、`windows-sys` features（含 Security_Authorization、System_Registry；不含未採用備援的 feature）、四個 `[[bin]]`、thala-store `[features] fixtures`、testkit 的 store feature 依賴。**WP0 不預建任何測試檔**：需要 fake harness 的整合測試以檔首 `#![cfg(feature = "test-support")]` 由交付它的包新增，不需 `[[test]]` 宣告（astra r1-15）。例外：(1) `migrate.rs`／`schema.rs`／`immutability.rs`／`tests/migration.rs`／`tests/immutability.rs`／`tests/constraints.rs` 由 WP2 定稿，`notifications_kind_known` trigger 與其 CASES 由 WP4 在 `0004_m3.sql` 追加；(2) `.github/workflows/tests.yml` 的 test-support／root 模式／平台測試數步驟依 §12.5 由 WP6 啟用、`uid_daemon` 由 WP7 追加（§13.2 第 9 列）。
- 平行包的交付檔案互斥（下表）。`crates/thala-daemon/tests/common/` 由 WP6 建立骨架，之後各包只**追加**新檔，不改既有 helper 簽名。`core_loop.rs` 由 WP10 擁有，WP12b 只在檔尾追加 `cleanup` 子模組。`src/worktree.rs` 由 WP12a 建立（建立與登記），WP12b 只追加刪除、隔離、prune、E7 偵測函式。
- **故障 fixture 先行**：每包先提交該包負責的故障 fixture（預期紅），再實作到綠；驗收紀錄附「先紅後綠」的 commit 對。驗收欄只列該包交付檔案能獨立變綠的斷言；跨包的端到端斷言標「半邊」，在後續包驗收（§12.2 檔案欄標兩半）。
- 不得修改 M1／M2 既有 fixture 的期望值；additive 欄位造成的 struct literal 修補只加欄位或 `..` 預設。
- 每包驗收 = 該包測試在 worktree 全綠＋五 gate＋（WP6 起）`cargo test -p thala-daemon --features test-support` 全綠＋merge／push 後 Linux 與 Windows job 皆綠（附 run URL）；只計當下已啟用的 CI 步驟，不以空測試或暫時放寬斷言製造單包綠燈（astra r1-15）；標〔Win〕的包另須在 Windows job log 中看到其 `windows_` 測試實際執行數 > 0（G17）。本機為 WSL2，Windows 行為以 CI windows-latest 為唯一證據。
- 複雜度標記：〔跨〕跨 crate；〔I/O〕碰檔案／子程序／socket；〔Win〕碰 Windows 專屬行為。標兩項以上者為高複雜，依 owner 10-09 規則從第 1 輪起加 astra 對抗審查（每題至多 8 輪）。
- changelog 只由最後一包更新（`changelog.d/m3-core.md`）。

### 13.2 需編排者授權的 M1／M2 既有檔變更（規格工作流不自授權）

| # | 檔 | 變更 | 承擔 WP |
|---|---|---|---|
| 1 | `crates/thala-domain/src/naming.rs`、`crates/thala-domain/tests/naming_lint.rs` | §3 新列；`EXACT_WHITELIST` 為 m1∪m2∪m3 排序集合；`MARKDOWN_FILES`、`spec_type_names`、L622–623 讀檔處、`no_pub_type_alias_for_new_types` 前綴；新 lint `m3_spec_prose_types_are_declared`；`JobSkillUsage` 的 SQLite 位置更正為 `job_results.used_skills_json` | WP0 |
| 2 | M1／M2 struct literal 與 exhaustive match 構造點；**`crates/thala-domain/src/next_step.rs` 私有 `fn input_manifest`（:4299 起，skill digest 呼叫在 :4333）與 `crates/thala-domain/src/job.rs` `input_manifest_covers_stage`（:95）** | `SnapshotBody::AgentCapability.discovered`、`SubscriptionAvailability` 四欄（reset 兩欄、觀測時間與有效期兩欄）、`ClaimFacts` 三欄（`exited_process_trees`、`launch_pending_jobs`、`adopted_skill_list`；astra threat-A 以 `launch_pending_jobs` 取代 `manual_recovery_exits`）、`Authorization.same_uid_opt_in`（astra threat-A 9；false 不序列化，既有授權 digest 不變，§4.5）、`GitOperation.child_candidate`；m3-todo-03 的呼叫點**確定**改為 `stage_required_skill_digests_with_adopted(stage, &list, facts.adopted_skill_list.as_ref())`（無法在 Core 包裝層完成，§4.7；`adopted == None` 時逐值等同 M2，回歸 property `s9_m3_without_adopted_list_matches_m2_behavior`）；這是 §1.4「不改 M1 推導」的唯一例外 | WP1 |
| 3 | `crates/thala-store/src/{migrate,schema,immutability}.rs`、`tests/{migration,immutability,constraints}.rs` | 0004 一列、八表（runtime_instances、process_tree_exits、job_cancel_requests、derived_views、answer_requests、launch_refusals、isolated_snapshots、worktree_cleanup_failures）、`notifications_kind_known` 以外的全部 trigger（該 guard 與 producer、測試修補同屬 WP4，astra r1-15）、`notifications_event_id_unique` 索引、m2-adv-06 insert guard 重建；§5.0 五條寫死版本的測試改為 4／5、表數 33 | WP2（`notifications_kind_known` 與其 CASES 為 WP4；astra threat-A 的 0004 修正見第 4 列與 §14.6 `m3-threat-a2-0004`） |
| 4 | `crates/thala-store/src/write.rs` `insert_notification`、`classify_worktree_directory`、`close_claim`、`admit`、`record_git_operation_result`、`facts.rs` 的 running jobs 計數（`load_claim_facts_with_runtime` 改用 slot 佔用）；`tests/notifications_are_hints.rs` 與其他以舊 kind 寫 notifications 的測試 seed；`0004_m3.sql` 追加 `notifications_kind_known`；**`0004_m3.sql` 的 astra threat-A 修正**（WP2 已合併；M3 未出貨，直接改 0004、不另開 0005，0001～0003 不改）與對應的 `schema.rs`／`immutability.rs` 常數、`tests/{migration,immutability,constraints}.rs` | event_id 必填、kind 白名單 guard 與全部 producer 同包（astra r1-15）、同交易 hint、close 時取消與合法收帳（Bind→Settle(0)→Release）、answer_requests 結案、Resync 子代 ref；seed 補欄與改用白名單 kind（只補輸入，不改期望）；0004 修正：`process_tree_exits` 的 reason NOT NULL＋值域、origin 只限 `daemon`、insert guard 比對 `jobs.runtime_instance_id`（RAISE 文字更新，CASES needle 同步），`jobs.launch_pending_seq` 欄與 trigger `jobs_launch_pending_only_while_ready`（加入 `schema::TRIGGERS` 與 UPDATE 守護清單）；重跑 `v3_database_migrates_to_v4_preserving_rows` 與 immutability CASES（§14.6 `m3-threat-a2-0004`） | WP4 |
| 5 | `crates/thala-store/Cargo.toml`、`crates/thala-testkit/Cargo.toml` | `fixtures` feature；testkit 啟用 | WP0（Cargo）／WP4（cfg 標註） |
| 6 | `crates/thala-store/src/write.rs`（`insert_claim_facts` 空殼） | 刪除 | WP4 |
| 7 | `crates/thala-domain/src/worktree.rs` | 新增函式 `worktree_condition_with_exit`（M2 `worktree_condition` 不改） | WP1 |
| 8 | `crates/thala-git/src/operation.rs`；`crates/thala-git/src/git_env.rs`（共用 command 建構） | Resync 子代 ref；共用 command 建構追加 §6.9.4 的 `core.hooksPath`／`core.fsmonitor`／`safe.directory` 參數與 `GIT_ATTR_NOSYSTEM`；Merge 不實作（astra r1-Y1），`git_unimplemented_operations_are_rejected_not_unknown` 不改 | WP5 |
| 9 | `.github/workflows/tests.yml`、`scripts/gates.sh`、`.project-policy.yml` | §12.5 依交付階段啟用：WP0 放禁字擴充（libc／windows-sys／getrandom 只查直接依賴）、windows-target clippy、pwsh ≥ 7.4 斷言、`cargo tree` fixtures 檢查；WP6 啟用 `cargo test -p thala-daemon --features test-support`、root 模式步驟（預建 `uid` 測試執行檔＋persona 建立）、`ci_crash_point_compiled_out_without_feature`、`windows_`／`linux_` 測試數斷言（pretty 輸出）；WP7 追加 `uid_daemon` 執行檔 | WP0／WP6／WP7 |
| 10 | `Cargo.toml`（workspace） | members 加 thala-daemon；`libc`、`windows-sys`、`getrandom` workspace 依賴 | WP0 |
| 11 | `crates/thala-testkit/src/builders.rs` | `development_m3()`（授權預設 `same_uid_opt_in = true`，astra threat-A 9）、`with_exited_process_tree`、`with_adopted_skill_list`、`with_pending_ready_job`、`with_launch_pending_job`（astra threat-A 以此取代 `with_manual_recovery_exit`）（plan 變體隨 Q-37 延至 M4） | WP1 |
| 12 | （**條件式，只在 owner 對 Q-43 裁定採行時**）`crates/thala-domain/src/job.rs` `accept_job_result`（:278–284）與 0002 trigger `job_results_build_id_mismatch_is_history_only` | BuildId 判定限定 `outcome='completed'`（trigger 以 0004 DROP＋重建，只改 WHEN）；未裁定前不動，依 §7.4.1 末段的 M2 既有路徑（合成結果只在機械確認退出後產生，派工安全由 `stage_dispatch_holds` 保證，不依賴本列；astra threat-A 刪除 manual_recovery） | WP1／WP2（若採行） |
| 13 | （astra r1-19；Q-29，編排者暫定）`crates/thala-domain/src/authorization.rs`（additive `AgentModel::local_gate()`）、`crates/thala-domain/src/next_step.rs` 選模段（agent＋model 選擇與 `resource_capacity_wait` 的呼叫點，`:4799` 附近；WP1 再 grep）、M1／M2 其他以 `allowed_agent_models` 驗 `job.agent_model` 的點 | 對「outputs 全為 `StageOutput::Evidence{gate}`」的 stage 以 `AgentModel::local_gate()` 產出 ReadyJob：不呼叫可用性判定、不查 quota、不檢查逐訂閱容量（全域容量照查）、`allowed_agent_models` 檢查對其例外；非 gate stage 逐值不變（回歸 property `s7_5_non_gate_stage_selection_unchanged`）；這是 §1.4「不改 M1 推導」的第二個例外；8 個 workflow identity hex 不變 | WP1 |
| 14 | （編排者裁決 2026-10-10；§14.6 m3-wp1-budget-self）`crates/thala-domain/src/next_step.rs` 的 claim 預算判定呼叫點（`balance(budget, &facts.ledger).remaining` 檢查，`:3156` 附近；WP1 再 grep） | 判定 stage s 的預算時，排除 s 自己 current 且 state=Ready 的列所持 `job.reservation` 的整條帳目；其他 stage 的 pending Ready 與所有 Launched 照計；無 current Ready 列時逐值不變（M2 全部既有情境）；新增 property `s7_2_budget_self_reservation_not_double_counted`（budget＝1、自身 Reserve＝1 仍推出同綁定 ReadyJob；另一 stage 被該預留擋成 BudgetExhausted）；§1.4 第三個例外 | WP1 |
| 15 | （編排者裁決，§14.6 m3-wp10-r6-rulings (a)(b)；屬 M1／M2 推導缺陷修正）`crates/thala-domain/src/next_step.rs`（builder 產出者規則的加法式判定，與 `CandidateNotRetained` 計入 retry 的計數）；對應 domain 測試 | 只在 SatisfyUntilDone／CrossValidation、無 current candidate、有 Missing 驗收標準時以 builder 為產出者（不另派 gate／review）；`CandidateNotRetained` 計為該 builder stage 的一次失敗並計入 retry（達 retry_limit 依既有規則 RetryExhausted）；M1／M2 既有 fixture 期望不改（改變即回報 spec_gap） | WP10 |

### 13.3 工作包表（16 包；astra r1-Y1 刪除 WP14 走查）

| # | 工作包 | 前置 | 交付檔案（互斥） | 驗收（具名測試） | builder | 複雜度 |
|---|---|---|---|---|---|---|
| WP0 | `m3-skeleton` | M2 出關；`docs/m3-spec.md` 審定版 commit | 根 `Cargo.toml`、`crates/thala-daemon/{Cargo.toml, src/lib.rs（全部 mod 空檔）, src/bin/*.rs（空 main）, harness/*.json（初版：§8.2 已查明的 Version／LoginStatus 命令與宣告清單，`dispatch_enabled` 依表）}`、`thala-domain/src/lib.rs`（`pub mod agent;`）、`thala-git/src/lib.rs`（`pub mod worktree; pub mod refs;` 與兩個空檔）、store／testkit `Cargo.toml`、`naming.rs`、`tests/naming_lint.rs`、`tests.yml`（只含當下可綠的步驟，§12.5）、`gates.sh`、`.project-policy.yml`、`crates/thala-daemon/tests/lint.rs`（`unsafe_only_in_platform_modules`、`daemon_reads_env_only_in_bin_main`，各附反例）；掛點重新 grep 報告（§14.6 一列）；**不預建其他測試檔** | 五 gate 全綠（空 crate）；`markdown_docs_pass_naming_lint`／`spec_types_are_whitelisted`／`m3_spec_prose_types_are_declared`（含 m3-spec）；兩 lint 綠（含反例紅）；WP0 啟用的 CI 步驟存在且綠 | haiku | 低〔跨〕 |
| WP1 | `m3-domain-types` | WP0 | `thala-domain/src/agent.rs`；`job.rs`、`snapshot.rs`、`resource.rs`、`skill.rs`、`facts.rs`、`worktree.rs`、`projection.rs`、`decision.rs`、`git_operation.rs`、`authorization.rs`（`local_gate`）additive；`next_step.rs`／`job.rs` 的 m3-todo-03 呼叫點與 gate stage 選模（§13.2 第 2、13 列）；domain tests（`c8_rediscover.rs`、`s11_8_classify.rs`、`m3_pure.rs`、`m3_pending_ready.rs`、`m3_decide.rs`、`wp9_gap_05.rs`、`s9_skill_pinning.rs` 追加）；testkit `builders.rs`；M1／M2 構造點修補；以 `allowed_agent_models` 驗 agent_model 的點 grep 清單（§14.6） | §12.1 A 全部綠（含 F-P6、F-P7 純函式半邊、F-T6、F-L9、F-L11、F-C5-6、F-C5-7、`s7_2_stage_dispatch_holds_table`、`s7_2_launch_capacity_ok_table`、`s7_2_dispatch_capacity_ok_table`、`s17_2_merge_discovery_and_expiry_table`（含 `merge_quota_observation`，其 `credential_ok`／`cli_present` 由 `DiscoveryRecord` 重建）、`c4_1302_gate_runner_artifact_rules_table`（含 build 失敗、同 UID 程序掃描與 WorktreeExec 的受限搜尋路徑規則）、`s7_5_non_gate_stage_selection_unchanged`、F-CAP4 `s7_2_capacity_wait_never_supersedes_valid_pending_ready`）；M1＋M2 既有測試全綠；purity lint 綠；workflow hex 不變；clippy 綠 | codex | 中高〔跨〕 |
| WP2 | `m3-store-schema-0004` | WP0（與 WP1、WP3 平行） | `migrations/0004_m3.sql`（`notifications_kind_known` 除外）、`migrate.rs`、`schema.rs`、`immutability.rs`、`tests/{migration,immutability,constraints}.rs` | §12.1 B 的 migration／trigger 部分（含 answer_requests、isolated_snapshots、process_tree_exits reason CHECK、event_id UNIQUE、`worktree_cleanup_failures` 與其 insert guard）；`v3_database_migrates_to_v4_preserving_rows`；M2 store 測試**不改任何既有測試輸入**即仍綠 | codex | 中 |
| WP3 | `m3-windows-spike` | WP0（與 WP1、WP2 平行） | `thala-daemon/src/platform/{windows_job.rs, windows_pipe.rs}`、`tests/windows_spike.rs`；§6.6.3 決策紀錄（§14.6 一列） | §12.1 F 五條在 windows-latest 實際執行：通過，或依 §6.6.3 採第一備援；第一備援亦失敗 → 停下回報計畫衝突（不得改用非 Job Object 方案）；Linux windows-target clippy 綠 | codex | 中〔Win〕 |
| WP4 | `m3-store-api` | WP1、WP2 | `write.rs`（§5.4 全部入口、`insert_notification_tx`、五個 fixture 入口 cfg、刪空殼、close／admit 追加、Resync 子代 ref、answer_requests、launch_refusals、isolate_snapshot、`dispatch_job` 容量檢查與同 stage 佔用重驗（`StageOccupied`）、`begin_launch`／`clear_launch_pending`、`record_worktree_cleanup_failed`）、`facts.rs`（`load_claim_facts_with_runtime`（slot 佔用與 `effective_availability`）、`load_slot_usage`、`adopted_skill_list`、`launch_pending_jobs`、退出列一致性檢查、monitor 讀取入口、`load_launchable_jobs`、`load_uncollected_launched_jobs`、`load_process_tree_exits`）、`connection.rs`（`StoreError::StateOwnershipMismatch`、`open_read_only`）、`0004_m3.sql` 追加 `notifications_kind_known`＋其 CASES，以及 astra threat-A 的 0004 修正（`process_tree_exits` 規則、`jobs.launch_pending_seq` 與其 trigger；§13.2 第 4 列、§14.6 `m3-threat-a2-0004`）＋`migrate.rs`／`schema.rs`／`immutability.rs` 常數與 `tests/{migration,immutability,constraints}.rs` 同步；（條件式，§14.6 `m3-threat-a2-wp1`）WP1 已合併時，該列 (1)～(7) 的 thala-domain／testkit 修補（`Authorization.same_uid_opt_in`、`ClaimFacts.launch_pending_jobs`、`RediscoverFacts`／`rediscover_decision`、`stage_dispatch_holds`、`launch_recheck_for`／`cancel_targets` 的 `isolation` 參數、testkit builder）、store tests（`harvest.rs`、`dispatch.rs`、`budget.rs`、`worktree_live.rs`、`fixture_gate.rs`、`dual_writer.rs`、`notifications_are_hints.rs` 與其他舊 kind seed 修補）；testkit `fixture_writer.rs` 呼叫點 | §12.1 B 其餘全部（含 F-H3、F-L5～L8 store 半邊、F-B1～B4、F-E2、F-E3、F-E4b、F-E6、F-E7、F-CAP2、`load_slot_usage_counts_ready_and_uncollected_launched`（分列 pending Ready、launched 與 worktree 預留）、F-A13 的 store 半邊、`record_worktree_cleanup_failed_writes_observation_not_event`、`record_runtime_instance_refuses_while_previous_instance_jobs_unconfirmed`、`s5_dual_writer_stress_no_busy_error`、`fixture_only_entrypoints_not_called_outside_fixture_writer`、F-L17、`process_tree_exits_rejects_null_reason_foreign_instance_and_manual_origin`、`load_process_tree_exits_rejects_inconsistent_rows`、重跑的 `v3_database_migrates_to_v4_preserving_rows`）；notification guard、producer 與舊測試修補同包交付後 M1＋M2 both-path 測試全綠 | codex | 中高〔跨〕 |
| WP5 | `m3-git-adapter-ext` | WP1（與 WP4 平行） | `thala-git/src/{worktree.rs, refs.rs}`（WP0 已宣告的空檔；含 `commit_is_ancestor`；owner 裁決 A 刪除 `form_worktree_commit`）、`operation.rs`（Resync 子代 ref）、`git_env.rs`（§6.9.4 參數）、thala-git tests（§12.1 D） | §12.1 D 全部（含 `git_commands_carry_hooks_path_and_safe_directory`、`git_tracked_file_baseline_reads_worktree_bytes_without_filters`、`git_commit_is_ancestor_detects_descendant_and_non_descendant`）；兩平台真跑 | codex | 中〔I/O〕〔Win 路徑〕 |
| WP6 | `m3-daemon-platform` | WP1、WP3、WP5 | `thala-daemon/src/{config.rs, envelope_io.rs, wrapper.rs, gate_runner.rs, crash_point.rs, platform/mod.rs, platform/unix.rs, platform/windows.rs, agents/mod.rs（AgentPort 骨架、CollectedFacts、命令表載入與 §8.2 靜態檢查、fake adapter）}`、`src/bin/thala-fake-harness.rs`、`tests/common/*`（`TestRuntime`（含 root 模式布局）、fake scenario、條件輪詢、supervisor）、`tests/{envelope,process_tree,inspect,uid,exit_fidelity,trust}.rs`；`tests.yml` 啟用 test-support／root 模式（`uid`）／平台測試數／crash point 編譯檢查步驟；`gate_runner.rs` 另含 astra threat-A 的 CargoTest 參數導出 `split_cargo_test_args`（gate bootstrap 共用）與 WorktreeExec 的 `-c` bootstrap 交付、`THALA_GATE_EVIDENCE_FD` 觀測管道、audit hook 子程序偵測；`platform/*` 另含 `ProcessTreePort::kill_by_nonce`（astra threat-A 12；呼叫端在 WP7）；（條件式，§14.6 `m3-owner-1010-wp1`）WP1 已合併時，thala-domain 的 `job.rs`／`agent.rs`／`projection.rs`／`skill.rs` 與 `tests/m3_pure.rs` 的 owner 裁決修補 | **只列 wrapper／process tree／gate runner 層斷言**：F-SH1、F-H0、F-H1（只有 `.tmp`）、F-H4（只有 `.tmp`、無 runtime.json）、F-H5、F-T2（sudo）、F-T3、F-X1～X3（terminal `exit_code`、shell 前置檢查函式）、F-PT1（kill_tree 後 session 清空）、F-PT3～PT5、F-P1、F-P2、F-P7（inspect 結果）、F-U1（job shell uid、目錄權限；sudo）、F-U2、F-U7（wrapper 量測不執行植入的 hook／filter／外部 diff）、F-U9、F-1302-11、F-1302-12（gate runner 層；含 sudo 版）、F-1302-13 的基準比對半邊、F-1302-15、F-1302-16、F-1302-17、F-1302-20（含 sudo 版）、F-1302-21、F-1302-22 的 runner 半邊（gate runner 層；WorktreeExec 的入口 process 載入位置、觀測管道與子程序偵測；CargoTest 的測試參數轉交與 `split_cargo_test_args` 拒收表）、`WorkspaceCheckFacts.head_descends_from_launch` 的量測半邊、`test_runtime_never_points_at_real_home`、`test_runtime_root_mode_paths_traversable_by_job_uid`、`unsafe_only_in_platform_modules`；owner 裁決刪除的同 UID 程序掃描、build 後鎖定 target、受限搜尋路徑 bootstrap 與 `.git` 入口量測不實作 | codex | **高**〔I/O〕〔Win〕 |
| WP12a | `m3-worktree-create` | WP4、WP5、WP6（`TestRuntime`、root 布局與相關 CI 步驟由 WP6 交付；astra threat-A 11） | `thala-daemon/src/worktree.rs`（intent → add（builder detached HEAD）→ Created、UID 分離模式的擁有權布局（工作樹與 `.git/worktrees/<id>/` chown 給 job UID，共用 refs／`worktrees/`／config／hooks／info 屬 Core；owner 裁決 A 撤回 astra r2-2／r2-3 的唯讀布局與私有 index）、K1／K2 補完、add 非 crash 失敗處置、§6.9.4 參數、`baseline.json` 寫入（`expected_build` 為 Some 的 job））、`tests/worktree.rs`（建立部分） | K1、K2 的函式層半邊（以預置 intent／目錄狀態呼叫補完與對帳；以真 daemon abort 的端到端版在 WP7）、F-W5 的建立失敗半邊（intent 保留、無 Created、job 仍 Ready、doctor `WorktreeAddFailed`；`thala cancel` 結案與 Cleanup Zero 半邊在 WP13，astra threat-A 11）、`s17f_2_unregistered_directory_isolated_not_deleted_live`（啟動對帳的建立側）、F-U8 的 `worktree add` 半邊（sudo）、`baseline.json` 寫入；`worktree add` 前的外部 filter 檢查、`ExternalFilterConfigured` 與 `worktree.useRelativePaths=false` 依 owner 裁決刪除 | codex | 中高〔I/O〕〔Win 路徑〕 |
| WP7 | `m3-launch-rediscover-cancel` | WP4、WP6、WP8、WP9、WP12a | `thala-daemon/src/{launch.rs（含 spawn 前 `begin_launch`、runtime.json 逾時不 kill）, rediscover.rs（`AbandonUnlaunched` 後 `clear_launch_pending`；表 6-2 #6 刪除）, cancel.rs（非 current 且卡在 runtime.json 前的 wrapper 以 nonce 身分終止）}`、`src/bin/thala-daemon.rs`（單例鎖、啟動序列、runtime instance 閘門、迴圈、Core 監督、zombie 回收、優雅關閉、就緒檔、sidecar 所有權）、`tests/{launch,crash,c8,cancel,lifecycle,uid_daemon}.rs`、`tests/inspect.rs` 追加；`tests.yml` 追加 `uid_daemon`；launch 前額度重讀接 WP8 的 discovery 工作；launch 測試使用 WP6 的 fake adapter | F-L0～L4、F-L10、F-L12～L16（launch 準備恢復表、runtime.json 逾時不 kill、spawn 後 Launched 前窗口；F-L16 以 stub Core 先跑，WP10 後以真 Core 重跑）、F-U13 的 launch 半邊（launch 重查與 `begin_launch`）、F-K-confirm 的 daemon 半邊（Unreadable 恆 `KeepForDoctor`、無人工解除）、K1、K2（端到端）、F-SD1～SD3、F-P1／F-PT1 的 cancel 半邊、F-P3、F-K-refuse（daemon 半邊）、F-C8-A1（以 stub Core：只做 harvest 的最小 Core，WP10 後換真 Core 重跑）、F-C8-B1～B3、F-C8-C1、F-C8-C2、F-CL1、F-CL2、F-RI1、F-RI2、F-RI4、F-U3、F-U4（sudo）、F-U5、F-U6、F-W6（sudo）、F-CAP1、F-CAP3（以 stub Core 先跑；WP10 後以真 Core 重跑兩種順序）、F-CLI4b、F-CLI4f、F-PT2 端到端、F-X3 的 doctor 半邊、`s11_7_wrapper_killed_after_runtime_json_is_adopted_then_crash`、`daemon_calls_only_runtime_writer_entry_points`；owner 裁決刪除的 UID 獨佔窗口不實作 | codex | **高**〔跨〕〔I/O〕〔Win〕 |
| WP8 | `m3-agent-discovery` | WP4、WP6（與 WP9、WP11 平行） | `thala-daemon/src/agents/{codex,claude,agy}.rs`、`src/discovery.rs`（有限併發工作、到期重新盤點、launch 前重讀佇列）、`harness/*.json`（marker 表、付費旗標黑名單、`identity_pointer` 與 `model_aliases` 以已安裝 CLI 查明後填入；`credential_files` 依 owner 裁決 2026-10-10 填 codex `.codex/auth.json`、claude `.claude/.credentials.json`，claude 憑證只在 OS keychain 時的指向方式以已安裝 CLI 查明）、`tests/discovery.rs` | F-Z1～Z3、F-A1～A8、F-A6b、F-A11、F-A12、F-A13、F-A14、F-C5-5、`harness_table_free_commands_valid` 表（自 §12.1 A 移入，§14.6 m3-wp1-scope）、`s11_12_discover_reports_six_fields_per_harness`、`s9_1_discover_skill_support_gates_eligibility`；驗收附各 harness `identity_pointer` 的查明證據（命令、版本、輸出樣本片段，帳號識別遮蔽） | codex | 中高〔I/O〕 |
| WP9 | `m3-skill-scan` | WP4、WP6（與 WP8、WP11 平行） | `thala-daemon/src/skills.rs`（掃描（entry 層 symlink 可指向 root 外、內部 symlink 逃出 entry 判 `TargetOutsideRoot`，§9.2）、執行位、快取 tmp→重算→rename、抽驗、skill 掛載目錄 materialization、憑證複製與以指向取代複製、執行後全量重算）、`tests/skills.rs`；E8 登記清單、固定副本與測試**只在登記內容存在後**新增（§9.7） | F-S1（掃描半邊）、F-S3、F-S5、F-S7、F-S8、F-S10（含來源缺檔 → `CredentialNotCopied`）、F-S11、F-S12、F-S16、F-S18（含外部 entry 內的合法與逃出連結，astra threat-A 13）、F-S19（薄 skill 內容受 pin，astra threat-A 7）；E8 內容存在後 `s9_2_canonical_skill_pinned_copy_matches_manifest`（清單按平台保存 digest、固定副本含可執行腳本，astra threat-A 8）；祖先鏈保護（原 F-S17）依 owner 裁決刪除 | codex | 中〔I/O〕〔Win symlink〕 |
| WP10 | `m3-core-loop-harvest` | WP5、WP7、WP8、WP9 | `thala-daemon/src/{core_loop.rs, harvest.rs}`、`src/bin/thala-core.rs`、`tests/{core_loop,harvest,harvest_1302,c5,gate_bootstrap,regression,c6}.rs`；testkit `wp6_dev_03_*` | F-C8-A1／A2（真 Core）、F-C8-C3、F-H1 的收取半邊、F-H2、F-L5～L8（整合）、F-L11 整合、F-K-hold、F-X1／X2 的 verdict 半邊、F-1302-1～10、F-1302-13（端到端）、`c4_1302_repair_builder_build_id_from_launch_tree`、`c4_1302_synthesized_failure_for_candidate_input_is_history_only_and_repaired`、`c4_1302_reviewer_timeout_with_wrapper_alive_is_applied_timeout`、`c4_379_*`（四條）、`v4_*`、`s11_4_llm_payload_without_hashes_is_applied`、F-C5-1～4、F-C5-6、F-C5-8、F-G1～G3、F-R1、F-R2、F-C6-1、2、3、3b、4、5、7、F-A9、F-S2、F-S4、F-S6、F-S9、F-S13、F-S14、F-S15、F-U10、F-CLI4c、F-CLI4d、F-CLI4g、F-K-confirm（Core 半邊：未機械確認前不收取、slot 與 reservation 維持、`ExitUnconfirmed`）、F-K-confirm4、F-K-confirm5、F-1302-15～17、F-1302-21、F-1302-22（端到端；含 gate bootstrap 拒收無法忠實執行的 CargoTest 命令）、F-L16（真 Core＋daemon；含 `StageOccupied`）、F-U13 的 Core 半邊（同 UID 授權閘與授權收緊）、F-W10 的收取半邊（`unregistered-worktrees.json` 併入 `worktrees_after`）、F-W4 的收取半邊（builder 提交的 HEAD commit 經 `update_ref_cas` 建分支 ref 與 candidate）、F-CAP1、F-CAP3（真 Core＋daemon，兩種順序）、`s7_2_core_loop_always_passes_git`、`m2_adv_08_*`（端到端）、`core_and_cli_do_not_call_runtime_writer_entry_points` | codex | **高**〔跨〕〔I/O〕 |
| WP11 | `m3-monitor-transport` | WP3、WP4、WP6（與 WP7～WP10 平行；測試以 store 入口直接寫 `derived_views`） | `thala-daemon/src/monitor/*`、`tests/monitor.rs`、`tests/c6.rs` 追加 F-C6-6 | F-E1、F-E4、F-E5、F-E8～E11、F-C6-6、F-R2 的 monitor 半邊；Windows Named Pipe 實跑（目前使用者 SID 的安全描述） | codex | **高**〔I/O〕〔Win〕 |
| WP12b | `m3-worktree-cleanup` | WP10、WP12a | `src/worktree.rs` 追加（刪除序列、清理觀測、只限 `worktree_root` 的孤兒隔離（先寫 `unregistered-worktrees.json` 再搬）、限範圍的 prune、E7 偵測；astra threat-A 刪除 manual_recovery 的隔離搬移）、`core_loop.rs` 檔尾 `cleanup` 子模組、`tests/e7.rs`、`tests/worktree.rs` 追加、`tests/crash.rs` 追加 K3～K11 | K3～K11（＋三條 `_other_process`）、F-W1～W4、F-W7、F-W10（端到端）、F-W11、`s17f_6_cleanup_zero_after_real_claim_close`、F-U7（Core update-ref 半邊，sudo）；E7 偵測依 owner 裁決 A 為收取時一致（HEAD detached 且為 launch commit 本身或其後代），原 F-W8／F-W9 刪除；F-K-confirm2 隨人工確認路徑刪除（astra threat-A） | codex | **高**〔跨〕〔I/O〕〔Win 路徑〕 |
| WP13 | `m3-cli-doctor` | WP10、WP11、WP12b（後置整合包：F-W5 與 F-CLI4 的 `thala cancel` 結案與 Cleanup Zero 需要 WP12b 的清理；astra threat-A 11） | `thala-daemon/src/cli.rs`（clap derive；submit／status／decide／cancel／doctor／refresh）、`src/bin/thala.rs`、`tests/cli.rs`、`tests/regression.rs` 追加 F-R3、F-R4、F-R5、`tests/cancel.rs` 追加 F-CLI4、`tests/capacity.rs` | F-CLI1～6、F-CLI4、F-W5 的結案半邊（`thala cancel` 結案且 Cleanup Zero）、F-R3、F-R4、F-R5、F-E12、F-E13、F-K-confirm 的 CLI 半邊（confirm-absent 只重查不寫列、無人工承擔旗標、`thala cancel` 後 worktree 保留至機械確認）、F-K-confirm3、F-A10、`s11_12_status_agents_equal_availability_table`（E3 本體）、`s11_12_declared_model_without_observation_is_labelled_unverified`、`s9_6_1_status_skill_list_equals_directory`（CLI 版）、`m3_status_and_doctor_render_without_rust_identifiers`、`c6_eight_claims_parallel_tick_budget`（非出關） | codex | 中高〔跨〕〔I/O〕 |
| WP15 | `docs-m3-spec-final` | WP1～WP13（含 WP12a／b） | `docs/m3-spec.md` §14.6 偏差表對齊、`changelog.d/m3-core.md`、`CHANGELOG.md [Unreleased]`、README Usage（daemon／Core／CLI 啟動、設定檔範例只用 `$HOME` 與相對路徑、git ≥ 2.38、pwsh ≥ 7.4、clap 子命令 help、測試 feature）、M3 出關報告（E1～E8 對照與兩平台 run URL、Windows spike 決策、E8 的七項登記清單與實機驗收紀錄（§9.7）、§14.5 owner 政策項狀態、E4 的真實 harness 證據（每個 `dispatch_enabled` harness 至少一個真實 job 的 skill 交付與使用紀錄，§9.6）與 isolation level） | 五 gate＋naming lint；全部 §12.3 測試在兩平台綠的 run URL 清單；E8 未交付或任一 `dispatch_enabled` harness 缺 E4 真實證據時，出關報告明列「E8 未完成」／「E4 未完成」而非宣稱出關（astra threat-A，Q-54） | haiku | 低 |

### 13.4 平行度與關鍵路徑
`WP0 → {WP1, WP2, WP3} → {WP4, WP5} → WP6 → {WP8, WP9, WP11, WP12a} → WP7 → WP10 → WP12b → WP13 → WP15`（WP6 需 WP1、WP3、WP5；WP12a 需 WP4、WP5、WP6（astra threat-A 11：`TestRuntime`、root 布局與 CI 由 WP6 交付）；WP7 需 WP4、WP6、WP8、WP9、WP12a；WP8、WP9 需 WP4、WP6；WP11 需 WP3、WP4、WP6；WP13 需 WP10、WP11、WP12b（F-W5／F-CLI4 的結案與 Cleanup Zero 半邊需要 WP12b 的清理，astra threat-A 11））。共 **16 包**（合成稿 17 包刪除 WP14 走查，astra r1-Y1；`c6_eight_claims_parallel_tick_budget` 移入 WP13）；高複雜五包（WP6、WP7、WP10、WP11、WP12b），中高五包（WP1、WP4、WP8、WP12a、WP13）。關鍵路徑：WP0→WP1→WP5→WP6→{WP8、WP9、WP12a 同層}→WP7→WP10→WP12b→WP13→WP15（WP13 由與 WP12b 平行改為其後，關鍵路徑多一包）。依賴圖仍無環。

### 13.5 前置裁決（WP 開工前至少要有答案）
WP0 前：Q-20（crate 切法）、Q-21（不引入 Tokio）、Q-25（unsafe 策略）。WP1 前：Q-03、Q-11、Q-18、Q-19、Q-28、Q-29、Q-36、Q-38、Q-41、Q-43、Q-44（Q-29／Q-36／Q-41／Q-43／Q-44 已有編排者暫定，可先依暫定開工）。WP2 前：Q-09、Q-13、Q-23、Q-39。WP3 前：Q-06、Q-26。WP6 前：Q-05、Q-17、Q-27、Q-32、Q-10（Q-10、Q-27 已由 owner 2026-10-10 裁決）。WP12a 前：Q-34（owner 已裁決 2026-10-10：builder 在自己的 worktree 內提交）。WP8 前：Q-22（技術欄位已由編排者查明；政策項依 §14.5 預設）。WP10 前：Q-10、Q-12（Q-37 已暫定延至 M4）。WP13 前：Q-07、Q-30、Q-41、Q-42。WP11 前：Q-08、Q-31。其餘可隨包裁決（Q-45、Q-54 於 WP15 出關報告前；Q-41 已依 astra threat-A 暫定為「無人工解除旗標」，WP7／WP13 可先依暫定開工）。

### 13.6 對 M1／M2 規格文字的對齊需求（不由本工作流修改；請編排者處理）
- m2 §10.1 散文 `worktree_intent_for(job, stage, claim, root)` 四參數，與 m2 §4.6 及程式（`crates/thala-domain/src/worktree.rs:23–29`）五參數不一致；M3 一律五參數。
- m2 §1.4 L151「（M3 live GitHub）」與計畫 §18 不一致（§0.5-6）；建議改為「M4（L2154）」。
- m2 `classify_directory`「intent 無 Created、目錄不存在 → 回收」在 M3 daemon 層先嘗試補完（K1、Q-35）；domain 函式不改，建議 m2 §10.1 加註「daemon 可先補完」。
- m2-adv-08 處置欄「Resync／Archive 產物由 adapter 在同一操作內保存 ref 列 M3 待辦」：M3 只承接 Resync，Archive 隨 Archive live 再推（§0.2）。
- `naming.rs` 對 `JobSkillUsage` 的 SQLite 位置標註（snapshots(kind='skill_list')）與實際（job_results.used_skills_json）不一致（§9.6）。
- M1 `next_step.rs` 的 `latest_stage_failure`（:4127 起）與 Blocked 類失敗過濾（:2999–3003）不讀 `BlockedResolved`：任何 recovery 為 Blocked 的失敗一旦是該 stage 最新結果，回答 `ResolveBlocked` 後仍無法繼續（astra r2-9）。M3 已不再合成 Blocked 類失敗（§6.7.2），但 harness 回報的真實 `ExecutorConfig`／`Auth` 等仍受此限；是否在 M1 補「綁定 stage／JobRef 的恢復決定解除失敗過濾」屬 M1 規則變更，請編排者交 owner（不由 M3 自授權）。
- 範圍筆記附錄 A 對 `crates/thala-domain/src/job.rs` 的行號已過期約 +20，本規格以 2026-10-10 grep 為準，WP0 再 grep。
- M1 §6.5 與 M2 §6.4（第 4 段 `find_producers`）的字面（builder 在 SatisfyUntilDone／CrossValidation 無 candidate 時以 Spec 輸入派出）與 §13.2 第 15 列的 builder 產出者規則不一致；M1／M2 規格文字的修改需 owner 同意，本輪未修改（§14.6 m3-wp10-r6-rulings (a)）。

---

## 14. 風險與開放問題

### 14.1 暫定裁決表（範圍筆記 §4 Q-01～Q-24 逐條＋合成稿新增 Q-25～Q-42＋對抗審查後新增 Q-43～Q-45＋astra r1 新增 Q-46～Q-49＋astra r2 修訂 Q-10／Q-12／Q-34／Q-41／Q-43／Q-46／Q-47＋astra r3 修訂 Q-10／Q-12／Q-34／Q-46／Q-47、新增 Q-50～Q-53；未經 owner 裁決者仍「待 owner 複核」，其中依編排者裁決修訂者標「編排者暫定，待 owner 複核」；owner 2026-10-10 裁決（§1.0）涉及的 Q-10、Q-14、Q-22（憑證與 agy 部分）、Q-27、Q-34、Q-36、Q-39、Q-50～Q-53 改標「owner 已裁決（2026-10-10）」並寫出採用內容；astra 威脅模型 A 審查（§15「astra threat-A k」）修訂 Q-12／Q-23／Q-36／Q-41／Q-43／Q-44、新增 Q-54，其中 Q-41 與 Q-54 為「需 owner 裁決」兩項的編排者暫定）

| Q | 問題（摘要） | 採用方案 | 理由／對計畫原文的影響 | 對 owner 的提問 | 狀態 |
|---|---|---|---|---|---|
| Q-01 | agent discovery 的 M3／M4 分界（L1010、L1012、L2142、L2124） | 調整編排者 (a)（astra r1-17）：daemon 啟動盤點＋失敗觀測到期後的免費重新盤點＋每次 launch 前非阻塞重讀額度（L1543）＋主 agent 的 `thala refresh --agents`；全部經有限併發的 discovery 工作，daemon 迴圈不等待；`thala status` 不 discover、只回 durable snapshot 並標鮮度；定期刷新留 M4 | 與 L1010／L2142 字面相容；status 保住 L1420「查詢只讀」且不被單一 harness 的 timeout 拖住（L2108）；到期重新盤點是 §17.2「何時再看」欄的直接落地 | `thala refresh` 由 CLI 寫 snapshot 是否可接受（L1012 寫 daemon 盤點）？ | 編排者暫定，待 owner 複核 |
| Q-02 | skill 掃描時機與執行者（L835、L838、L2142、L2840） | **修正編排者 (a)**（astra r1-Y4）：**Core** 在啟動時與**形成新 ReadyJob 前**掃描，另提供 `thala refresh --skills` 明確刷新入口；status 以 `scanned_unix` 標鮮度；不再每 tick 掃描、刪除 mtime 加速快取；launch 前 daemon 只重查 pinned 清單與快取並 materialize | job 的 skill_list_digest 在推導時決定且不可變（m1 L1442、`jobs_binding_immutable`），E4-2 只要求形成新 ReadyJob 前掃描。**對計畫的影響**：偏離 L835「daemon 啟動時與定期掃描」的執行者（改由 Core），但不再提前 M4 L2142 的定期刷新（§0.5-24、§0.5-34）；多 UID 下 skills root 須對 Core UID 可讀 | 接受執行者改為 Core？閒置期間清單較舊（以鮮度標示）是否可接受 | 編排者暫定，待 owner 複核 |
| Q-03 | discover 六欄的持久化（m2 §1.4 L152） | 採 (a)：`SnapshotBody::AgentCapability` additive `discovered: Vec<DiscoveryRecord>`（`skip_serializing_if` 空）；`SubscriptionAvailability` additive 兩個 reset 欄；不加 SnapshotKind | `Snapshot` 反序列化重算 id：不 skip 則既有列讀不回；以 round-trip 測試證明舊 id 不變；無計畫衝突 | 是否接受 `quota_readable` 放在 `DiscoveryRecord` 而非 `SubscriptionAvailability` | 待 owner 複核 |
| Q-04 | 無容器的 C8-B 重啟者（L288–290；L1745） | 採 (a)：測試 harness 扮演 supervisor；production M3 為前景 daemon，重啟由使用者／外部工具負責；Core 由 daemon 監督重啟（backoff、單例） | C8-B 的 PID 1／tini 條件屬 M4 容器拓樸；M3 驗的是「新 daemon 不需是 parent 也能 rediscover／inspect／cancel／collect」，與重啟者是誰無關。M3 的 C8-B 為非容器版，M4（L2162）容器內重驗 | M3 以 harness supervisor 通過 C8-B 是否算滿足 §18 L2106 | 待 owner 複核 |
| Q-05 | 多 UID（L960、L1791、L2104） | 採 (a)：Linux-only；daemon `euid==0` 且設定齊全才切 UID（std `CommandExt::uid/gid`），否則同 UID＋diagnostic；Windows 計畫未定義，同帳號；CI 以 sudo 步驟真驗（F-U1）；planner 與 reviewer 同層；candidate-test UID 留 M4 | 非容器切 UID 需 root；同 UID 時的信任降級見 Q-36。S3「多 UID」在 M3 為條件式落地（§0.5-16） | Windows 的等價物（不同帳號／restricted token）是否屬 M7；planner 的 UID 層級 | 待 owner 複核 |
| Q-06 | Windows Job Object 不隨 Core 死（L1032；§22.1 L2781） | 採 (a)＋強化（G8）：不設 KILL_ON_JOB_CLOSE、不允許 breakaway；名稱含 runtime instance、job@attempt、nonce（可由 SQLite 欄位重建）；daemon 先建具名 job 並持有 handle、一般 spawn wrapper，**wrapper 第一個動作把自己 assign 進 job** 並自持 handle（不用 CREATE_SUSPENDED／ResumeThread：std 不公開主執行緒 handle）；daemon 見 runtime.json 後才關 handle；`windows-sys` 只在 daemon crate 的 cfg(windows)；WP3 spike 先行；主方案失敗只預先授權第一備援（可繼承 handle），**非 Job Object 的第二備援需 owner 裁決** | daemon／Core 任一死亡都不關閉 job 的最後 handle；重開以名稱進行（F-PT2）；名稱在無 handle 時能否重開未實證，spike 決定（B-W）。S2 L2102、E5 L2128、L1032 皆寫 Job Object，故不得自行授權以非 Job Object 方案出關（§0.5-26） | 接受 wrapper 自我 assign 與備援順序？主方案與第一備援皆失敗時如何處置 | 待 owner 複核 |
| Q-07 | doctor 歸屬（L836、L1709、L2158） | 採 (a)：最小 doctor（L1709 前四項計數＋十六類明細＋confirm-absent）；磁碟用量留 M4 | M3 多個故障出口（§9.6、§17.2、§17F.2、§17F.4）都寫「進 doctor」，沒有 doctor 就是靜默吞掉；提前 M4 L2158 的數量回報部分 | 提前 M4 的部分 doctor 是否可接受 | 待 owner 複核 |
| Q-08 | monitor 最小查詢集合（L1378–1383 vs L1411–1418） | **調整編排者 (a)**：§15.1 六項本身已含 events(after_cursor)，故為六項（inspect 以 `InspectTarget` 涵蓋 job／candidate／evidence）＋`Subscribe`＋`RuntimeStatus`＋`Doctor`；ListAttention 等獨立查詢名留 M4／M6 | 以 §15.1「最小」為準；減少 M3 transport 面；E3／E4 的 status 資料需 `RuntimeStatus` | 確認六項即「最小」；ListAttention 是否必須在 M3 | 待 owner 複核 |
| Q-09 | outbox schema 與 producer（L1424） | 採 (a)：0004 `notifications` 加 `event_id`（UNIQUE 索引）、`created_at_core`；kind 由 trigger 限定十四種（含既有 `worktree_not_registered` 與新 `answer_requested`）；所有 producer 與狀態變更同交易（`insert_notification_tx`，cursor_seq 取本交易 seq）；cursor＝`notification_seq`；event_id 納入同交易讀到的前一 cursor，跨交易不撞號；notifications 只作喚醒，資料（launch 拒絕理由）存 durable 表 | 同交易是 F-E2 的必要條件；ADD COLUMN＋trigger 避免重建（重建會重置 AUTOINCREMENT）；撞號會讓 consumer 去重時丟事件（F-E4b）；無計畫衝突 | kind 清單是否足夠；`created_at_core` 允許非單調是否可 | 待 owner 複核 |
| Q-10 | #1302 在 Rust repo 的量測 | **owner 裁決 A（防誤用）**：gate 候選程式由受信任 runner（wrapper 內，job 之外）解析並啟動，記錄實際執行物路徑與產物 digest（`ExecutedArtifact`）；Rust：runner 以 job UID 在 worktree 內以 worktree-local target 建出測試產物，由 cargo 的 JSON 產物清單取得路徑，tree 已空後驗證「在該 worktree 的 target 內、本 attempt 建出」並記 digest，再由 runner 直接執行並於執行後重算 digest；CargoTest 的 build 失敗不執行任何產物、不得被後續測試成功覆蓋（astra r2-5）；`WorktreeExec` 限 Python，入口須為受信任基準中的 tracked 檔，一般執行，由同 process 的受信任 bootstrap 記錄 `package=` 宣告的 package 載入位置（m2 §13.3 L1651 之例），全部在 worktree 內才驗證通過；工作樹比對為執行前受信任 checkout 的逐檔 bytes／mode 基準（`TrackedFileBaseline`，CRLF 不誤判），收取時比對；凡 `expected_build` 為 Some 的 job 都量測；無法觀測 → `actual_build=None`（HistoryOnly）。刪除：gate／reviewer worktree 唯讀、build 後鎖定 target、UID 獨佔窗口與同 UID 程序掃描、`-I -S -B` 受限搜尋路徑 | m2 §13.3「先解析實際被載入執行的產物」與「禁止直接以 HEAD tree 代入」照常成立；改檔後復原、他 job 預先持有 fd、module 偽造 `__file__` 屬刻意規避（§1.0），完整防護在 M4。殘餘：candidate 自己的 build script 刻意寫入外部程式屬 candidate 行為（§0.5-31）。build-id binary 格式仍留 M4（L2789） | —（已裁決） | owner 已裁決（2026-10-10） |
| Q-11 | terminal.json／semantic result schema | 採編排者方向並具體化：`TerminalRecord`（§4.3）以既有 domain 型別組成（`JobOutcome` 由 `job_result_from_terminal` 合成、`Finding`、used_skills、`BuildLocationFacts`）；HMAC 已刪（寫入者邊界由 runtime 目錄權限提供，astra r1-Y2）；gate 只看 exit code；review payload 契約 `{findings, used_skills}`；result_seq 不在檔內 | 半檔、版本、不可解析、身分不符都有明確失敗類別（F-H1、F-H2、F-T6），竄改由 UID 分離的目錄權限擋（F-T2）；LLM 不回 Core 可算的 hash（#922） | Review payload 欄位是否足夠 | 待 owner 複核 |
| Q-12 | gate 定義檔名／schema（§22 L2763） | 採編排者：`.thala/gates/<id>.json`＝`Gate` 全欄（含 M2 兩欄），取自 target base commit（git 物件讀取，不讀 worktree）；`id` 須等於檔名；`required_environment` 只解讀 `KEY=VALUE`、`runner=cargo-test`／`runner=worktree-exec` 與 `package=` 行（`package=` 為 WorktreeExec 的被測 package 宣告，owner 裁決 A；astra threat-A 刪除 `runner-args=`：CargoTest 的建置與測試參數單一來源為 `how_to_execute`（`cargo test <建置參數> [-- <測試參數>]`，白名單外拒收）；r2 的 `load-probe=` 行隨 astra r3-5 刪除；`exec=`／`artifact-dir=` 刪除，astra r1-5） | 候選不能自改 gate（F-G1）；檔名不一致即拒（F-G2）；新增 repo 慣例（計畫未定義） | 路徑與 `runner=` 格式是否確認 | 待 owner 複核（需確認） |
| Q-13 | budget reserve／bind／settle 最小版（L1608、L2146、L964） | 採 (a)：依 M1 狀態鏈寫 Estimate→Reserve（dispatch）→Bind（launch）→Settle→Release（harvest）；金額＝estimated_units；被 supersede／close 的未 launch Ready 列走 Bind→Settle(0, `…:superseded`)→Release；**不改 M1 `ledger_apply`**（不新增 Reserve→Release 轉移）；launch 與 supersede 競態時不寫 Bind、改寫取消要求；真實 usage 留 M4 | **提前 M4 L2146 的子集**；理由：L964 要求 launch 前「budget reservation 有效」，不寫 reserve 則 `reservation_valid` 恆 true（假綠）；settlement_key 冪等直接防重複 harvest（F-H3）；合成稿的「首筆 Reserve」「Reserve 後直接 Release」違反 M1 狀態鏈（`budget.rs` ledger_apply），已改 | 接受提前？對未 launch 的列寫 Bind 是否可接受（替代案：授權 M1 新增 Reserve→Release，屬 M1 規則變更） | 待 owner 複核 |
| Q-14 | canonical skills 補齊（§9.2 vs §18） | **owner 裁決 4：登記既有安裝，不從頭撰寫**（§9.7）：paulsha-conventions 直接導入 conventions repo（`preflight-ci` 已是指向該 repo `skills/preflight-ci` 的 symlink）；OpenSpec workflow 走官方管道安裝 `openspec` CLI（npm `@fission-ai/openspec`；本機 1.4.1、官方最新 1.14.1），canonical store 放薄 skill 說明 CLI 用法與各 repo `openspec init`；adversarial review 放薄 skill 指向 Codex plugin 的 `/codex:adversarial-review`；Superpowers 等價規劃／實作以 symlink 導入官方 superpowers plugin（Claude 與 Codex 兩邊已裝）；preflight-ci 與 typesafe-ai（JEV／System One）既有；Thala usage 唯一新寫，WP13 穩定後由編排者撰寫。E8 驗收：七項皆存在、格式有效、digest 可固定（登記清單＋owner 授權內容的固定副本測試＋實機驗收）；不以骨架代替；Thala usage 交付前 E8 未完成 | 計畫內部衝突（§0.5-2）；與 L813「不是機械複製 plugin」的張力依裁決採行並記錄（§0.5-51）；entry 層 symlink 指向 skills root 外改為合法（§9.2）；測試不得讀真實 `$HOME` | —（已裁決） | owner 已裁決（2026-10-10） |
| Q-15 | §20「M3 contract」的 JEV／Hippo／first-review quality／A→B | 採 (a)：以 M1 介面（`JudgmentPort`、`DeterministicFallback`、`InputManifest.memory_bundle`、preparations）即 contract 結案；M3 不加 I/O；記錄 §18 與 §20 不一致（§0.5-4） | §18 為唯一完整表（L2023–2027）且 M3 列未提；YAGNI | 確認 | 待 owner 複核 |
| Q-16 | live GitHub、本機 Merge 與 C6 注入 | **本機 Merge、V8 live 對帳、development 到 Done 劇本延至 M4**（astra r1-Y1，YAGNI）：M3 不實作 Merge（仍 `m2-not-implemented`）；不接 forge；C6 以 config 損壞、CLI 缺失、壞 snapshot（隔離）、timeout、單 claim facts 錯誤、壞投影列、訂閱全不可用時的本機 gate 注入，GitHub 403／429 再推 M4 | 回到計畫 §18 M4 L2152「live merge queue CAS、V8 actual tree reconcile」；M3 出關＝E1～E7＋E8，E1～E7 的端到端以 crash 鏈＋`thala cancel` 結案驗 Cleanup Zero 即可；M3 minimal C6 ≠ M4 C6 execution subset（L2162） | 確認延後；m2 L151 文字改為 M4？ | 編排者暫定，待 owner 複核 |
| Q-17 | crash injection 範圍與平台（L1701） | **擴充編排者預設**：十一切點（L1701 三條鏈各細分＋launch 鏈）＋三條殺另一方的變體；以 `test-support` feature 的 `CrashPoint` failpoint `abort()` 在兩平台一致實作，另以外部 SIGKILL／TerminateProcess 覆蓋 C8；Windows 不另寫 TerminateProcess 版切點 | failpoint 給出確定的切點（外部 kill 依賴時序，易 flaky）；abort 不跑 destructor，效果等同 kill；兩平台同一機制；M5 容器內重驗 | failpoint 是否被接受為「kill」的等價 | 待 owner 複核 |
| Q-18 | runtime instance 的生成與注入 | **修正編排者預設**：load-or-create，以 (source, epoch) 為鍵；來源優先序 `THALA_RUNTIME_INSTANCE_ID`（supervisor 注入）＞ 開機 epoch（Linux boot_id；Windows 登錄檔開機計數 `BootId`）；0004 `runtime_instances` 表；`load_claim_facts_with_runtime` 注入（不改 `ClaimFacts` 既有欄 wire）；**閘門**：epoch 改變時先 probe 前一 instance 的 launched 未收取 job，全部確認不在並寫退出列後才寫新 id，否則不寫新 id、不 launch、doctor | 編排者預設「daemon 啟動即新 id」與 L290、L1797、L1805 衝突，會讓 C8-B 誤判 ConfirmedAbsent（§0.5-7）；合成稿「instance 不同即 ConfirmedAbsent」違反 C8-C L308、L1799、L1032「確認舊 job 不存在後才新 attempt」（§0.5-19）；Windows 改用開機計數以免同一次開機內翻轉（L1805）；容器內 boot_id 等於主機，M4 必須經注入換成 container start token（B-RI） | 非容器的「整個 runtime 重啟」以開機為準是否可接受（L2807 開放）；閘門未通過時的 doctor 出口是否足夠 | 待 owner 複核 |
| Q-19 | agent 介面 trait 落點 | 採 (a)：純型別在 `thala-domain/src/agent.rs`；`AgentPort`、`ProcessTreePort`、`CommandRunPort`、`RuntimeEpochPort` trait 在 daemon crate | `ports_exposes_exactly_the_three_domain_traits` 不改；domain 零 I/O；無計畫衝突 | — | 待 owner 複核 |
| Q-20 | crate 切法 | 採編排者：一個 `thala-daemon` lib＋三 bin（`thala-daemon`、`thala-core`、`thala`）＋`test-support` 才編的 `thala-fake-harness`；monitor、agent adapter、skill、worktree 為模組 | process 名取自 L1745–1748、L836；單 crate 降低跨 crate 型別漂移；模組邊界以 lint 補（§2.4） | — | 待 owner 複核 |
| Q-21 | async／service | 採 (a)：std thread＋blocking I/O、前景 daemon；不引入 Tokio；service 註冊留 M4／M7；M3 定就緒檔與優雅關閉契約供 M4 接手（Q-40） | 少一個大依賴與 Windows cross-check 風險；monitor 每連線一 thread 足以滿足 F-R2 | — | 待 owner 複核 |
| Q-22 | 三 harness 命令表與 capability schema | 逐 harness 命令表（資料檔，§8.2）；**技術欄位已由編排者以本機已安裝 CLI 查明填入預設**（執行檔、版本與登入狀態命令與樣本、無免費額度命令 → `quota_unknown`、非互動執行 argv）；`identity_pointer`、`model_aliases` 與 skill 交付／回報能力由 WP8 以已安裝 CLI 查明（技術事實，非 owner 輸入）；找不到命令／不可解析 → 該欄 unknown（不猜）；login Unknown 依計畫視同可用並標「登入未知」，真實 job 回 AuthRequired 轉 LoggedOut（有效期一小時）；無 model 清單命令（L1014），model 只來自宣告清單（owner 10-08 裁決）並標「未驗證」；agy 在 M3 只 discover、不派工（`dispatch_enabled=false`） | 命令字串計畫未定義（§22 L2766、§22.5 L2822）；技術事實不必交 owner（astra「需 owner 裁決」節）。**對計畫的影響**：G15 與 L1539／L1553／L1557 衝突且死鎖，改回計畫原文（§0.5-22）；ModelList 超出 L1014，刪除（§0.5-23） | —（憑證與 agy 兩問已裁決：`credential_files` 預設 codex `.codex/auth.json`、claude `.claude/.credentials.json`，claude 只在 OS keychain 時以指向取代複製並記 doctor；agy 只 discover、不派工） | owner 已裁決（2026-10-10，憑證與 agy 部分）；其餘編排者暫定，待 owner 複核 |
| Q-23 | 人工介入 telemetry（L1606） | 採 (a)：`decisions.origin`（0004 ADD COLUMN；`decisions_immutable` 自動凍結）＋`job_cancel_requests.origin`；CLI 寫 `main_agent_cli`；astra threat-A 刪除 `process_tree_exits.origin='manual_recovery'`（人工確認退出路徑不存在，Q-41），該表只記 daemon 的機械確認 | M5 介入分類（L2455）需要來源；只能在 insert 時寫；不新增 `DecisionKind` 變體 | 值域三種是否足夠 | 待 owner 複核 |
| Q-24 | 本地分支／暫存 ref 的事實來源 | 採編排者：thala-git adapter 自有方法（`worktree_list`、`for_each_ref`、`local_branches`、`status_including_ignored` 等）；不改 domain port | `GitHistoryPort` 被測試釘死；Cleanup Zero 的 live 輸入 | — | 待 owner 複核 |
| Q-25 | unsafe lint 與 FFI、Linux setsid（新；B-6） | daemon crate 不繼承 workspace lints，自有 `unsafe_code = "deny"`＋`undocumented_unsafe_blocks = "deny"`；只有 `src/platform/{unix,windows}*.rs` 允許 unsafe；Linux 在 `pre_exec` 呼叫 `setsid()`（符合 L1032「session/group」）；lint 釘死；CI 加 windows-gnu clippy | workspace `forbid` 無法 allow；setsid、killpg、Job Object、Named Pipe、Ctrl 事件皆需 FFI；集中於平台檔便於審查；A 的「不 setsid、只 process group」會讓終端關閉的 SIGHUP 波及 job（F-PT4） | 接受？或要求以安全封裝 crate（新依賴）取代 | 待 owner 複核（需裁決） |
| Q-26 | PowerShell 口味與退出碼保真（新；B-X） | Windows 只接受 pwsh ≥ 7.4；script 前置 `$ErrorActionPreference='Stop'; $PSNativeCommandUseErrorActionPreference=$true` 並以 `exit $LASTEXITCODE` 收尾；bash 前置 `set -euo pipefail`；pwsh 不符 → 不 launch＋doctor；CI 斷言版本 | 計畫只寫「Windows 用 PowerShell」（L774、L1150）；7.3 的原生命令錯誤偏好仍是實驗功能，7.4 才轉正；verdict 只看 exit code，保真是必要條件 | — | owner 已確認 pwsh ≥ 7.4（編排者轉達，astra r1） |
| Q-27 | job HOME 與憑證（新；L1036、L1787、L2148；G14 vs G22） | per-job HOME（HOME／USERPROFILE 指向）放 harness 暫存；materialized skills 放 job HOME 之外的 skill 掛載目錄（astra r1-9；祖先鏈保護依 owner 裁決 A 刪除）；**owner 裁決 2（codex＋claude）**：複製命令表 `credential_files` 列出的憑證檔，預設 codex `$HOME/.codex/auth.json`、claude `$HOME/.claude/.credentials.json`（來源 `credential_source_home` 可注入；0600）；claude 憑證只在 OS keychain 時以指向取代複製並在 doctor 註明（`CredentialNotCopied`）；agy 不派工；完整 credential 最小化與 candidate-test domain 留 M4 | **提前 M4 L2148 的最小版**；理由：L823 要求證明送進 harness 的內容＝snapshot，HOME 不重導則 harness 讀真實 `~/.agents/skills`，證明落空（評審 2）；評審 3 的疑慮（測試碰真實 HOME）以「來源必可注入、測試只用 temp HOME」解決；同 UID 模式下隔離可被絕對路徑繞過，明示於 §9.4 | —（已裁決） | owner 已裁決（2026-10-10） |
| Q-28 | ModelMismatch vs C5 ContractViolation；5h 耗盡分類（新） | 產出前明確拒絕指定 model → ModelUnavailable（Reassign）；有產出而實際 ≠ 選定 → C5 contract violation（HistoryOnly＋ContractViolation）；adapter 不直接產 ModelMismatch；5h 耗盡 → ModelUnavailable＋Quota `five_hour_exhausted` | L984（infra failure 可改派）與 L988／L2122（mismatch hard fail）同時成立的讀法；taxonomy 無 5h 類，不新增 `FailureClass`；不改 M1 表 | 確認讀法 | 待 owner 複核 |
| Q-29 | gate job 的執行者與選模（新；B-UNI (d)；astra r1-19） | gate stage 以 `LaunchKind::Gate` 執行，不經 harness；**不使用 model 的本機 gate stage 不受訂閱可用性影響**：M1 選模以 additive 方式對 gate stage 產出 `AgentModel::local_gate()`，不選 harness、不查 quota、不佔訂閱 slot（全域與 worktree 容量照計）；`resolved_agent_model` 同為該固定值；verdict 只看 exit | minimal C6「只有真正依賴故障的 step 受影響」（L252–256）：訂閱全不可用時本機 gate 仍須完成（F-C6-7）。**對計畫的影響**：§1.4「不改 M1 推導」的第二個例外（§13.2 第 13 列、§0.5-32） | 接受 M1 additive 修改與 `local_gate` 固定值？ | 編排者暫定，待 owner 複核 |
| Q-30 | submit 輸入與 decide 對應表（新；R27 L2501；G6） | submit：`SubmitRecord` JSON（既有 domain wire）＋`--revise-spec`／`--revise-authorization`；decide：§10.7.3 界線——答案只用既有 wire 型別且 `DecisionKind` 其餘欄位可由 facts 機械填入者支援核准（六種），其餘四種只收 Reject；**兩段式**：CLI 寫 answer_requests，Core 以新鮮推導的 effective NextStep 判定題目仍開放並經 `store::admit` 寫 decision | 三位評審衝突：評審 1／3 要十列全映射，評審 2 要 reject-only。「機械可填」界線使 decide 對既有變體有實質功能，又不為計畫未定義的 payload 自造 action（L693／L729）。兩段式的理由：CLI 無法從 `derived_views` 重建 `NextStep` 呼叫 `store::admit`，且全域 facts 序號使「view 新鮮度」判定恆失敗（審查回應第 10、20 條）；不讓投影表成為准入依據（V7、G1） | 哪些只 reject 的問題在 M3 必須可核准；decide 非同步（CLI 立即返回 request id，結果由 status 查看；astra r1-Y3 刪除 CLI 強制等待）是否可接受 | 待 owner 複核 |
| Q-31 | monitor framing／endpoint／版本（新；§22 L2759） | JSON Lines；`MonitorProtocolVersion(1)`（M6 凍結前只做 additive）；Unix socket `<state_dir>/monitor.sock`、Named Pipe `\\.\pipe\thala-monitor-<digest8>`、拒遠端 client；單行上限 4 MiB | 文字協定易於 fixture 與除錯；版本不符回錯誤而非斷線 | M3 是否就叫 v1 | 待 owner 複核 |
| Q-32 | runtime 目錄粒度（新；L941） | `<runtime_root>/job-<job_id>@<attempt>/`；job HOME 另在 `<job_home_root>/<job_id>@<attempt>/` | 防 stale terminal.json 被下一 attempt 誤收；保留計畫字面形狀（§0.5-8）；runtime 目錄 job 不可寫、HOME 必須可寫，故分開 | 確認 | 待 owner 複核 |
| Q-33 | attempt／generation 增量語意（新；L308 vs L1000、L1799） | ConfirmedAbsent（instance 改變且 probe 確認舊 process 不在）→ daemon 寫 `process_tree_exits(reason='runtime_instance_changed')` → 推導以 Retry 產 attempt+1，dispatch 時依該 reason 機械導出 generation＝前一 attempt＋1；同 instance crash 只 attempt+1；generation 建立後不可改（trigger） | 兩處計畫用詞不同；M1 `generation_after` 只動 generation（§0.5-11）；以 durable 退出列導出，避免依賴收取當下的 rediscover 狀態（Core 沒有 ProcessTreePort） | 確認 | 待 owner 複核 |
| Q-34 | E7 未登記 worktree 的歸屬與保證方式（新；astra r1-18／r2-3） | **owner 裁決 A**：builder 在自己的 worktree 內（detached HEAD）提交；收取時檢查 branch／worktree 狀態——HEAD 仍為 detached 且為 launch commit 本身或其後代（`head_descends_from_launch`）、無未登記 worktree、seed 未改，否則 `BranchMutation`／`InputMutation`；無違規時 Core 以 `update_ref_cas` 為 HEAD commit 建分支 ref 再經 `CandidateChecks`。UID 分離模式另由權限保護共用 refs 與 worktree 登記（builder 不能寫任何共用 ref、不能新增 worktree metadata）；同 repo 有重疊執行窗的多個 builder job 時，未登記 worktree 全部標 BranchMutation（fail-closed）。刪除：Core 代為形成 commit（`form_worktree_commit`）、builder HEAD 唯讀與私有 index | L1036「agent 輸出的 commit」與編排者裁決 9「以 detached HEAD 提交」的字面恢復成立（§0.5-48）；switch-and-restore、add-use-remove 等刻意規避不可偵測，屬 M4（§1.0）；同 UID 模式只保證收取時一致（§0.5-33），以 isolation level 標示 | —（已裁決） | owner 已裁決（2026-10-10） |
| Q-35 | K1：意圖已寫、add 未做的恢復（新；L1679「補完或回收」） | daemon 先補完（再做 `git worktree add`），失敗才回收；add 非 crash 失敗連續 3 次後停止重試並 doctor | UNIQUE(job, attempt) 使回收後同 attempt 無法再登記；補完是唯一不讓 job 卡死的分支 | 確認 | 待 owner 複核 |
| Q-36 | 信任等級：runtime 檔偽造與同 UID 模式（新；B-F、B-U；astra r1-Y2） | **owner 裁決 3：允許 opt-in**。UID 分離模式：wrapper 父層保持 daemon 身分、runtime 目錄 job 不可讀寫（寫入者邊界；HMAC 刪除）、tree 已空才收取；同 UID 執行**預設拒絕**，Authorization 層級明確 opt-in（`same_uid_opt_in=true`）才派工，結果帶 `isolation='same_uid_opt_in'`；astra threat-A 9 補落點：`Authorization.same_uid_opt_in`（可持久化、預設 false、false 不序列化使既有 digest 不變，§4.5）為授權本身，`DaemonConfig.same_uid_execution_enabled` 只是 daemon 能力，兩者皆真才派工；重查點為 Core 的同 UID 授權閘（不派工、不佔 slot）、launch 重查 `authorization_applies` 與 spawn 前 `begin_launch`；撤回 opt-in 屬授權收緊（§6.9.2）；同 UID 產出的 evidence 只用於一般驗收標準，**`ship_required` gate（conventions／preflight-ci）的 evidence 不採**（以 `accepted=false` 寫入）；M3 不 ship | nonce 不是祕密；同 UID 時金鑰同樣可讀，HMAC 沒有防偽價值（astra YAGNI）；標記信任等級不等於授權採信，故 ship 路徑另設門檻；L960「candidate-test 看不到 production state」的完整版在 M4 | —（已裁決） | owner 已裁決（2026-10-10） |
| Q-37 | M3 出關是否要求 development claim 走到 done（新；B-4） | **不要求**（astra r1-Y1）：development 到 Done 劇本與 plan 變體延至 M4；M3 出關＝E1～E7＋E8；Archive 維持 not-implemented | Done 依賴 Merge（M4 L2152）與 Archive（計畫未定義）；E1～E7 不需要 Done | 確認 | 編排者暫定，待 owner 複核 |
| Q-38 | pending Ready 的處置（新；B-1） | 不改 M1 推導；Core 每 tick 以 `reconcile_pending_ready` 對帳：綁定相同 → 等 launch、不派新列（綁定以容量中性推導判定，容量 Waiting 不撤銷有效預留，astra r3-1）；綁定不同或不再要求 → supersede（is_current=0＋合法收帳）後再派；以 `NextStep::new` 建 **effective NextStep**（只把 keep_pending 的 ReadyJob attempt 改為既有列），status、derived view 與 admission 都用它 | `next_step.rs:2862–2869`／`:746–776`：attempt 取 max+1 且只認 Launched，否則每輪重複 Ready 與 Reserve；在 Core 端處置避免修改 M1 檔與 §13.4 裁決範圍；effective NextStep 使 F-R3／F-R4「status 顯示＝可 admit」在有 pending Ready 時仍成立（NextStep 的 actions 欄私有） | 是否改為授權 `next_step.rs` additive（current Ready 視為進行中、回 Waiting）？ | 待 owner 複核 |
| Q-39 | 多 UID 下的 SQLite 寫入者（新；B-2） | daemon（root）與 Core 都寫；db 只由 Core UID 建立；daemon 驗 owner、`ensure_db_sidecar_ownership`、依賴並實測 SQLite root chown 行為；預先授權第二方案：daemon 常態 `seteuid(core_uid)`，只在 spawn wrapper 時暫回 euid 0 | 避開 C 的「daemon 不碰 SQLite、全經 IPC」的成本（多一條 transport、Core 重啟期間不可寫）；F-U3 以 sudo CI 實測 | —（已裁決） | owner 已裁決（2026-10-10，隨裁決 3）：M3 dogfood 以同 UID opt-in 執行；UID 分離部署的雙寫者與所有權規則維持本列（技術方案不變），未提供部署帳號配置則不進 UID 分離模式 |
| Q-40 | daemon 優雅關閉、就緒與 log（新；B-SD） | SIGTERM／SIGINT／Ctrl 事件：停 launch、monitor 停接新連線、Core 收尾、不殺 job、刪就緒檔；就緒＝`daemon-ready.json`；log 寫 stderr（可加檔） | M4 thala-init 判 unhealthy 與容器 log 需要這些契約；M3 不做 service 註冊 | 就緒檔與健康定義是否足夠 | 待 owner 複核 |
| Q-41 | 判定不了的 job 的出口與重派限制（新；B-K；astra r1-1／r2-1／r2-9；astra threat-A「需 owner 裁決」第 1 項） | **編排者暫定（astra threat-A）：M3 不提供 `--accept-overlap-risk` 這類人工解除「未機械確認退出」派工禁止的旗標**（與計畫 L1032 衝突，§0.5-52）；`process_tree_exits.origin='manual_recovery'`、`ClaimFacts.manual_recovery_exits`、`RediscoverFacts.manual_absent_confirmed`、表 6-2 #6、F-K-confirm 的帶旗標分支與 F-K-confirm2 一併刪除。未確認退出的 job：daemon 能識別且存活 → 由 cancel／supersede 觸發 `kill_tree`（Ready＋launch.json 而列已非 current 者以 nonce 身分終止），之後以機械證據（terminal、daemon 退出列、nonce 掃描確認無 process）確認退出；不可讀（`Unreadable`、掃描失敗）→ 維持 `KeepForDoctor` 與派工禁止，owner 可選擇取消該 claim（claim 結案，但 worktree 保留、同 stage 不派工，直到 probe 恢復可讀後的機械判定或 runtime epoch 改變且 probe 確認舊 process 不在）。`thala doctor --confirm-absent` 只做機械重查並回報、不寫任何列。**「未機械確認退出」是獨立的 durable 派工禁止條件**（`stage_dispatch_holds` 的 `ExitUnconfirmed`；涵蓋 spawn 前已登記 launch 中的 Ready 列，astra threat-A 1）：只由 wrapper terminal、daemon 退出列、liveness Impossible 或 `AbandonUnlaunched` 的 `clear_launch_pending` 解除；**任何 decision（含 `BlockedResolved`）與 CLI 操作都不解除**；runtime.json 等待逾時、nonce 掃描失敗、kill 失敗一律 `KeepForDoctor`，不搬目錄、不解除限制；launch 準備階段以確定性路徑與恢復表保證每步 crash 可續做或回收 | L1699 條件 (1)、L1032「只有 job/daemon/runtime 真正死亡才新 attempt」（§0.5-21、§0.5-37、§0.5-38、§0.5-52）；astra r2-1：人工回答不能取代機械退出確認；astra r2-9：M1 `latest_stage_failure` 不讀 `BlockedResolved`，借用 Blocked 類失敗會讓 stage 永久停住；威脅模型 A 不需要人工承擔重疊執行風險的例外。**代價**：hidepid／跨 UID 等環境下 `Unreadable` 的 job 只能等機械確認，期間持續佔 slot 與 reservation（doctor 明示） | 是否接受「無人工解除」（與 L1032 一致）；`Unreadable` 長期不解時是否另需「逾時後自動降級」規則（目前不設） | 編排者暫定，待 owner 複核 |
| Q-42 | monitor 不可達時的觀察面（新；B-OB） | `thala status`／`doctor` 降級為唯讀 SQLite 直讀（與 monitor 同一組讀函式），輸出 `degraded=true` | chaos 時 daemon 可能被殺；status 必須仍可用（M5 故障注入下觀察）；不自行推導，view_stale 照實 | CLI 直讀 state db 需 Core UID 或 root 權限，是否接受 | 待 owner 複核 |
| Q-43 | 無量測的合成失敗與 #1302（新；審查回應第 18 條；astra r1-1） | M3 **不改 M2 規則**：機械確認退出後的合成 ProcessCrash／Timeout 依 M2 走 `HistoryOnly([BuildId])` → ContractViolation → SemanticRepair（process 已不存在，重派安全）；未確認退出時不收取、不合成，且 Q-41 的派工禁止條件擋下新 attempt（astra threat-A 刪除人工確認路徑，不再有人工確認後的合成）；以「timeout／cancel 先殺 wrapper 以外成員」縮小合成路徑 | M2 `accept_job_result` 對任何 outcome 都檢查 BuildId（`job.rs:278–284`）且 0002 trigger 強制；派工安全改由 durable 禁止條件保證後，本題只剩類別標示問題 | 是否授權把 BuildId 判定限定為 `outcome='completed'`（§13.2 第 12 列，條件式） | 編排者暫定，待 owner 複核 |
| Q-44 | required skill 的使用證據（新；L842、§9.6.1 L858；astra r1-8） | required skills 非空時，收取必須 `skill_usage_reported=true` 且全部 required digest 都有使用紀錄，否則 `Failed(ContractViolation)`；harness 宣告支援回報但 runtime 回 false＋空清單 → ContractViolation；harness 不支援回報 → 該 stage 不得派給該 harness；skill snapshot 放在 job HOME 之外的掛載目錄、保留並驗證執行位（祖先鏈保護依 owner 裁決 A 刪除）；E4 的真實 harness 出關門檻另見 Q-54 | 計畫未定義省略的後果；L842「不能省略」取 fail-closed；否則 E4 第四項空過 | harness 自報的「使用」是否足以當證據（L2838 三選一的最弱者） | 編排者暫定，待 owner 複核 |
| Q-45 | E9 是否為 M3 出關條件（新；§18 M4 出關 L2170） | **不升為 M3 必過門檻**（astra r1，計畫 §18 M3 出關欄未列）：`s11_12_credential_removed_reflected_on_rediscover` 保留為 S1 範圍測試 | 計畫原文把 L1016 的出關放在 M4 列；撤回 §0.5-25 | 確認 | 編排者暫定，待 owner 複核 |
| Q-46 | 容量：pending Ready 是否佔 slot（新；astra r1-12／r2-7） | slot 佔用分列 pending Ready、未收取 launched（不論 current；尚未確認退出者仍計）與 live／預留 worktree；`dispatch_job` 交易內以 `dispatch_capacity_ok` 原子檢查預留總量（全域／逐訂閱／worktree，`CapacityFull`）；daemon（唯一 launcher）launch 前以 `launch_capacity_ok` 只計實際執行量（其他 Ready 不擋 launch，多筆 Ready 依 dispatch 序逐一前進）；推導輸入不含本 claim 自己的 pending Ready；**既有 Ready 的綁定有效性與暫時容量分開判定**（astra r3-1）：Core 以 `capacity_neutral_facts` 推導 `binding_actions`，綁定相同即 keep_pending，容量 Waiting 永不撤銷仍有效的預留（原 JobRef 與 reservation 保留） | M2 只計 launched＋current，daemon 停機時可超額 Ready；單一加總值使兩張 Ready 互相擋住而都無法 launch（astra r2-7）；§14.3 原稱「slot 與 cost reservation 同交易」不成立（astra r1-12） | 本 claim 多 stage 同時派工的上限以 `dispatch_job` 擋下是否足夠 | 編排者暫定，待 owner 複核 |
| Q-47 | 可用性觀測的有效期與優先序（新；astra r1-13） | 依 §17.2：retry-after／reset／無 reset 時一小時後重試；觀測帶時間與有效期，到期後觸發免費重新盤點；Unknown discovery 不得抹除尚有效的失敗觀測（登入 `merge_discovery`、額度 `merge_quota_observation`，同一交易寫入，astra r2-8；額度合併只保留額度欄與時間欄，`credential_ok`／`cli_present` 由合併後最新 `DiscoveryRecord` 重建，astra r3-6）；登入失敗觀測同樣一小時有效（有 LoginStatus 命令者重新盤點即覆蓋） | 否則 RateLimited／exhausted／LoggedOut 會永久停住，或被 Unknown 抹除後立即再派 | AuthRequired 的一小時有效期是否合適 | 編排者暫定，待 owner 複核 |
| Q-48 | worktree 實體刪除失敗的紀錄（新；astra r1-16） | 保留 M2 狀態機；失敗記在獨立的清理觀測表 `worktree_cleanup_failures`（不改 WorktreeEvent 轉移），`Deleted` 事件即 durable 刪除意圖、可重試 | M2 `WorktreeRecord::apply` 不允許 Deleted 後的 CleanupFailed（`worktree.rs:104`），追加會使載入重放失敗 | — | 編排者暫定，待 owner 複核 |
| Q-49 | C5 實際 model 身分的來源（新；astra r1-7） | 只取自 harness 原生協定中的可信欄位（wrapper 擷取的 stdout 結構化事件，`identity_pointer`），不得取自 LLM 可控的語意 payload；不可觀測 → ContractViolation；各 harness 的 `identity_pointer` 由 WP8 以已安裝 CLI 查明 | payload 由 job 寫入，MAC 或任何簽章都只能證明 wrapper 收到這些 bytes，不能證明 model 實際執行 | — | 編排者暫定，待 owner 複核 |
| Q-50 | E7 的保證範圍（新；astra r3-2；L1036「builder 不掌握 authoritative branch control」） | **owner 裁決 A：保證範圍縮為「收取時一致」**——兩種模式在收取時驗 HEAD 仍 detached 且為 launch commit 本身或其後代、無未登記 worktree；UID 分離模式另由權限保護共用 refs 與 worktree 登記。刪除 thala 端以 `--git-dir` 明確路由、`.git` 入口驗證（`gitdir_entry_intact`）與對應測試（F-U12、F-W9、`git_worktree_calls_use_explicit_git_dir_not_dot_git_entry`） | 私有替代 gitdir 內的模擬切換與還原屬刻意規避（§1.0），其效果只等於工作樹內容編輯，仍受 `CandidateChecks.within_allowed_scope` 與 review 約束 | —（已裁決） | owner 已裁決（2026-10-10） |
| Q-51 | CargoTest gate 的 UID 獨佔窗口（新；astra r3-4） | **owner 裁決 A：刪除**——UID 獨佔窗口、鎖定前與 run 前的同 UID 程序掃描、build 後鎖定 target 都不實作（原 F-1302-18 刪除）；保留 build 與 run 之間 tree 必為空、產物 digest 前後比對 | 他 job 預先持有可寫 fd 屬刻意規避（§1.0）；逐 job UID 屬 M4 candidate-test UID（L960）；同時消除同 persona job 與 CargoTest gate 不並行的吞吐成本 | —（已裁決） | owner 已裁決（2026-10-10） |
| Q-52 | WorktreeExec 的載入來源（新；astra r3-5；m2 §13.3 L1651） | **owner 裁決 A：改為一般執行＋載入位置證明的最小規則**——runner 以 `python3 -B`＋受信任 bootstrap 在同一 process 內一般執行入口（不加 `-I -S`、不限制搜尋路徑），入口結束時記錄 `package=` 宣告的每個 package 的 `__file__` realpath，全部在 worktree 內才 `artifacts_verified=Some(true)`；未宣告 `package=` 或位置在 worktree 外 → `Some(false)`（F-1302-16、F-1302-17；原 F-1302-19 刪除） | 回到 m2 §13.3 L1651「`import <pkg>; <pkg>.__file__`」的字面例；module 刻意改寫 `__file__` 或 `sys.path` 屬刻意規避（§1.0）；外部 pytest 等套件可正常使用 | —（已裁決） | owner 已裁決（2026-10-10） |
| Q-53 | 外部 filter（新；astra r3-3） | **owner 裁決 A：改為照常記錄 isolation level**——設定外部 filter 的 repo 照常派工，checkout 照一般 git 行為套用 filter；`form_worktree_commit` 隨 Q-34 刪除；thala 端量測仍只用不呼叫 filter 的 plumbing；doctor `ExternalFilterConfigured` 與 F-U11 刪除 | 改寫 config 已引用的 filter 腳本讓 thala 端執行屬刻意規避（§1.0）；UID 分離模式下 config 由 Core 擁有，job 無法新增 filter 定義；隔離執行外部 filter 留 M4 | —（已裁決） | owner 已裁決（2026-10-10） |
| Q-54 | E4 的真實 harness 出關門檻（新；§9.6.1 L852–858；astra threat-A「需 owner 裁決」第 2 項） | **編排者暫定：fail-closed**——缺乏真實 harness 的 skill 交付／使用證據時，E4 一律維持未完成；fake harness 的綠燈只證明管線，不代表 E4 成立。證據＝每個 `dispatch_enabled` harness（M3：codex、claude）在 owner 實際環境至少一個真實 job：`MaterializedDirectory` 交付、`skill_usage_reported=true`、used_skills 非空且 ⊆ materialized 並寫入 `job_results`；記入 WP15 出關報告（§9.6、§12.3）。任一 `dispatch_enabled` harness 缺證據（含查明為不能交付或不能回報）→ E4 未完成、M3 不得宣稱出關；owner 把該 harness 設為 `dispatch_enabled=false` 則不計 | L858「每個 job 都有 skill 清單 digest 與實際 skill 使用紀錄」指真實執行；§9.6 原已承認 fake 綠燈不代表 L858，只要求報告標示，未定出關後果（§0.5-53） | 門檻是否為「每個 `dispatch_enabled` harness」或「至少一個」；harness 自報的使用紀錄是否足以當證據（與 Q-44 同） | 編排者暫定，待 owner 複核 |

### 14.2 遺留給 M4／M5／M6／M7 的項目

| 項目 | 去向 | 計畫依據 |
|---|---|---|
| 容器 image、PID 1／tini、thala-init、容器內 C8-B 重驗、C8-C／C8-D、Core hot release、VACUUM INTO 備份 | M4 | L2140、L2150、§17C |
| agent／skill snapshot 定期刷新 | M4 | L2142 |
| pi Azure／LiteLLM fallback；可用訂閱集合為空時進 pi（M3 直接 blocked） | M4 | L2144、L1555 |
| 真實 token usage 讀取與 settle；每訂閱額度預留 | M4 | L2146 |
| attempt HOME／config／input isolation 完整版、credential 最小化、candidate-test domain／UID／獨立 socket | M4 | L2148、L1903 |
| live merge queue CAS、本機 Merge、V8 actual tree reconcile、development 到 Done 劇本與其 plan 變體（astra r1-Y1，Q-16、Q-37） | M4 | L2152 |
| `ship_required` gate 的 UID 分離 evidence（容器多 UID）；共用 `objects/` 的 object 替換防護（獨立 object store／alternates）；威脅模型 A 不防的刻意規避（改檔後復原、私有替代 gitdir 模擬切換、skill 祖先路徑竄改、同 UID 預先持有的可寫 fd、偽造 `__file__`、改寫 filter 腳本）的完整防護與其 fixture；在無 Core state 權限的隔離程序執行外部 filter | M4 | L960、L2148；Q-36；§1.0（owner 裁決 2026-10-10） |
| GitHub conditional refresh、external API budget／backoff、PR／issue live、C6 的 GitHub 403/429 live 注入 | M4 | L2154、L256 |
| C9 installer；doctor 磁碟用量；notification retention／compaction；runtime 目錄與 skill 快取 retention；log 輪替 | M4 | L2156、L2158、§22 L2768 |
| Linux process tree 的 cgroup／PID namespace 收容（setsid 逃逸） | M4 | L1032、§17C |
| candidate ref 到期掃描排程與 JEV 資料集引用查詢 | M4+ | L2856；m2 §13.4 |
| Archive（OpenSpec archive）live 實作與其子代 ref（m2-adv-08 後半） | 計畫未定義（Q-37） | m2 §1.4 L151 |
| 容器內故障注入、8 張 claim＋故障注入後孤兒＝0、人工介入量測（以 `decisions.origin`、`job_cancel_requests.origin` 為輸入；astra threat-A 後 `process_tree_exits` 只記 daemon 的機械確認） | M5 | L2206、L2220、L2455 |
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
| 跨 UID inspect／cancel（L2801） | nonce 放 argv（`/proc/<pid>/cmdline` 跨 UID 可讀）；讀不到 → `Unreadable` fail-closed；出口只有機械確認（M3 無人工解除旗標，astra threat-A，Q-41） |
| process_start_time 跨平台（L2803） | Linux `/proc/<pid>/stat` 第 22 欄（boot 後 clock ticks，只做相等比對）；Windows `GetProcessTimes` 建立時間（100 ns） |
| terminal 原子寫與重複 harvest（L2805） | tmp＋fsync＋rename；寫入者由 runtime 目錄權限保證（HMAC 已刪）；`terminal_collected` 單交易去重＋trigger；settlement_key |
| runtime_instance_id 生成與 full restart 判定（L2807） | (source, epoch) load-or-create，注入優先；Windows 用開機計數；epoch 改變需 probe 確認舊 job 不在才寫新 id（Q-18） |
| credential（L2809） | 只複製清單內檔案到 job HOME（Q-27）；完整版 M4 |
| 免費讀 quota（L2822） | 三 harness 皆無免費額度命令（編排者實測）→ `quota_unknown`；命令表資料＋載入時靜態檢查；觀測有效期與到期重新盤點（Q-22、Q-47） |
| slot 與 cost reservation 同交易（L2824） | `dispatch_job` 同交易內以 slot 佔用（含 pending Ready 與未確認退出者）原子檢查容量並寫 reserve；pending Ready 對帳（Q-38、Q-46） |
| cleanup TOCTOU（L2842） | m2 trigger＋M3 刪除序列（§10.2） |
| skill manifest／digest／used_skills／polling（L2834–2840） | §9.2、§9.6、§9.1 |
| thala-init 形式與 backoff（L2846） | M4；M3 只有 daemon 對 Core 的 backoff（1、2、4…上限 60 s；連續 10 次在 30 s 內死亡停止並 doctor） |
| migration 備份（L2848–2850） | M4（0004 為 additive，不重建） |
| candidate ref 掃描與引用查詢（L2856） | M4+ |

### 14.4 實作風險
- **Windows 行為只在 CI 可驗**：本機 WSL2 只能 cross-check；WP3 spike 先取得 windows-latest 實測（Job Object 名稱重開、Named Pipe、pwsh 版本），WP6／WP7／WP11／WP12a／WP12b 的 Windows fixture 回饋週期仍長。緩解：spike 結果預先綁定備援（§6.6.3）；windows-target clippy 擋型別錯；`windows_` 測試數 > 0 驗收防假綠。
- **failpoint 與真 kill 的差距**：`abort()` 在同 process 內，不能模擬「被殺時另一 thread 正在寫」的交錯；C8 以外部 kill 補，外部 kill 的時序不可控。fixture 以「長時間 job＋條件輪詢」避免時序依賴。
- **`/proc` 依賴**：hidepid 掛載或 PID namespace 會讓 inspect 回 `Unreadable` → `KeepForDoctor`，worktree 不會被刪（fail-closed 但會累積）；doctor 必須明示，出口只有機械確認（M3 無人工解除旗標，astra threat-A，Q-41；owner 可取消 claim，但 worktree 與派工禁止維持到機械確認）；未確認前該 job 持續佔 slot 與 reservation。
- **Linux process tree 可被逃逸**：tree 以 session 判定並以 subreaper 收養脫離的子孫，`setpgid` 已不能逃出；但 job 內 process 以 `setsid` 另開 session 且其父行程仍存活時，sid 判定追不到（父行程死亡後經 subreaper 改掛 wrapper 才追得到）；M3 無 cgroup，M4 容器補（§14.2）。
- **boot_id 作為 epoch**：WSL2 的 boot_id 在 `wsl --shutdown` 後改變（符合語意）；同一開機週期內清空 runtime 目錄而 SQLite 仍在 → 以 jobs 表 envelope probe，已退出則 `ExitedWithoutTerminal`（ProcessCrash → Retry），可接受。epoch 被誤改（注入值變動、Windows 讀值異常）時，§6.8 閘門使舊 job 若仍活就不會被重派，代價是 daemon 停止 launch 直到確認（doctor 明示）。
- **快照與快取成長**：skill 內容定址快取、runtime 目錄、job HOME 只增不減（M3 無 GC）；doctor 列出大小留 M4。
- **notifications trigger 改變既有 insert 行為**：漏改任一既有呼叫者會在 runtime 才 RAISE；WP4 以 grep `INSERT INTO notifications` 全數改走 `insert_notification_tx` 並加 store 測試。
- **決定性 JobId 與 stage contract 變動**：stage contract 改版產生新 JobId，舊 job 的 worktree／ref 命名仍以舊 id，Cleanup Zero 以 claim 前綴計數，不受影響。
- **雙 SQLite 寫入者**：daemon 與 Core（加短命 CLI）都寫；長交易會互相阻擋。規則：交易內不得做 process／git I/O（lint）；壓力測試 `s5_dual_writer_stress_no_busy_error`。
- **多 UID 只在 root 下可測**：CI 以 sudo 步驟執行；`.git` 群組權限設定錯誤會讓 builder commit 失敗（啟動檢查失敗即不進 UID 分離模式）。SQLite sidecar 所有權依賴 SQLite root chown 行為，F-U3 不穩定時啟用 Q-39 第二方案。
- **同 UID 模式的信任降級**：opt-in 下不宣稱防偽——job 可改寫 runtime 檔、改檔後復原、替換 skill 祖先路徑、讓 checkout 執行 smudge／process filter、換 branch 後復原；HOME 隔離可被絕對路徑繞過；#1302 量測與 job 同 UID。M3 dogfood 的結果全部帶 `isolation='same_uid_opt_in'`，不得當作 UID 分離等級的證據引用，`ship_required` gate evidence 不接受（Q-36）。
- **共用 `objects/` 可寫**：UID 分離模式下 builder 需寫 objects，同一 builder UID 的 job 之間可替換彼此的 loose object 檔；M3 不防，M4 以獨立 object store 補（§14.2）。
- **harness 命令表的未知欄**：codex／claude 的版本與登入狀態命令已查明，但三者皆無免費額度命令（一律 `quota_unknown`）；`identity_pointer`、`model_aliases`、skill 交付／回報能力待 WP8 查明——查明前每個看似成功的真實 job `ContractViolation`（C5 的直接後果），有 required skill 的 stage 無合格 harness；憑證依 owner 裁決預設複製 codex、claude 兩檔（claude 只在 OS keychain 時以指向取代複製，UID 分離模式下可能回 AuthRequired）；agy 在 M3 不派工。model 只來自宣告清單並標「未驗證」；**fake CLI 測試全綠不代表真實 harness 可用**。dogfood 前置見 §14.5。
- **used_skills 只信 adapter 解析的回報**：digest 以 materialized 清單為準，但「真正使用」仍是 harness 自報（L2838 三選一的最弱者）；執行後 digest 重算只證明未被改動。
- **每 gate worktree 獨立 target**：本 repo 自我開發時每個 gate worktree 冷編譯，磁碟與時間成本高（§17F.1 56GB 教訓）；以收取後即刪 gate／reviewer worktree 緩解，doctor `SharedArtifactDir` 協助判讀。
- **基準量測成本**：launch 前與收取時各對 tracked 檔做一次全檔雜湊（`baseline.json`），大型 worktree 每次 gate／review 多兩次全檔讀取；換來 CRLF 不誤判且不執行 repo 設定的 filter／external diff（§6.9.4、§7.4.2）。gate runner 另對每個測試產物雜湊兩次。
- **decide 非同步**：兩段式回答需等 Core 下一 tick；CLI 立即返回 request id，Core 停止時要求保留、恢復後才套用；status 顯示待處理數與最近 outcome，避免主 agent 重複送出。
- **builder 必須在 worktree 內提交**（owner 裁決 A，§0.5-48）：harness 提示與 stage contract 必須明示「在 detached HEAD 上 commit、不要建立或切換 branch」；收取只採 HEAD commit，未提交的工作樹變更不進 candidate；切到他 branch 或非後代 commit → `BranchMutation`。
- **無人工解除的代價**（Q-41，astra threat-A 編排者暫定）：不再有「人工承擔重疊執行風險」的旗標，因此同 stage 永遠不會與未確認退出的舊 process 並行；代價是 `Unreadable` 的 job（hidepid、跨 UID）可能長期佔 slot 與 reservation，只能等 probe 恢復、舊 process 結束或 runtime epoch 改變並確認；doctor 必須明示。
- **runtime epoch 閘門可能阻擋派工**：舊 instance 的 job 若 probe 為 `Unreadable`（hidepid、跨 UID），閘門不會自行通過；出口為舊 job 結束（probe 恢復可讀後機械確認）或 epoch 還原（M3 無人工解除，Q-41）。
- **無量測的合成失敗被標 ContractViolation**：候選輸入 job 的 wrapper 本身死亡時，依 M2 規則走 SemanticRepair（Q-43）；telemetry 需以 `process_tree_exits` 區分真 C5 違規與合成失敗。
- **M2 收尾未完成**：`m2-adv-admission`（未合併）、`m2-adv-candidate-ref`（未產出）可能再改 0003 或新增 migration、`worktree_condition`、admission 第 (6)(7) 條與 `GitOperation.candidate`；WP0 開工前以 M2 合併結果重新 grep 與編號（§5.0）。
- **規格自定的 fixture**（#1307 的兩秒／三秒參數、E7 歸屬、K1 恢復、decide 界線、pending Ready 規則、派工禁止條件、容量計數、觀測有效期）若被 owner 改判，對應測試期望翻轉；已集中在 §7.2.2、§7.2.3、§7.7、§8.4、§10.4、§10.5、§10.7.3 的單一表列。
- **gate runner 覆蓋面**：只有 `cargo-test` 與 `worktree-exec` 兩種 runner；其他語言的 gate 未宣告 `runner=` 時 evidence 永遠無法綁 build id（fail-closed），dogfood 前需以 `worktree-exec` 包一層 repo 內腳本。astra threat-A 另收緊兩點：CargoTest 的 `how_to_execute` 必須有明確目標選擇且只用白名單參數（doc test 不能由 runner 重現，需另以 `cargo test --doc` 的一般 gate 執行而不綁 build id）；WorktreeExec 的被測程式不得派生 Python 子程序（pytest-xdist、tox、nox、另一虛擬環境）——這類 gate 在 M3 無法綁 build id，M4 再定子程序取證。
- **spawn 前登記 launch 中的派工禁止**（astra threat-A 1）：`launch_pending` 使 daemon 停機期間被 supersede 的 Ready 列持續擋住同 stage，直到 daemon 重啟並以機械證據回收或終止；daemon 長期停機時該 stage 不會前進（status 顯示 `Waiting(RunningJob(舊列))`），這是 L1032 的直接代價。
- **威脅模型 A 的殘餘**（owner 裁決 2026-10-10，§1.0）：改檔後復原、私有替代 gitdir 內的模擬切換、skill 祖先路徑竄改、同 UID 其他 job 預先持有產物的可寫 fd、module 偽造 `__file__`、改寫 filter 腳本讓 thala 端執行等刻意規避，M3 的偵測可能不觸發；M3 dogfood 的 evidence 只用於一般驗收、M3 不 ship，完整防護在 M4 容器多 UID。canonical skills 以 symlink 登記既有安裝：plugin 更新會使 symlink 懸空（清單報 `DanglingSymlink`）或內容 digest 改變，需重新登記（§9.7）。

### 14.5 需 owner 裁決的政策項（astra r2 改寫、r3 更新；技術事實已由編排者查明並直接填入；owner 2026-10-10 已裁決第 1～4、6 項與第 7 項中的 Q-50～Q-53；astra threat-A 改寫第 5 項、新增第 12 項，兩者皆為編排者暫定）

**已查明的技術事實**（直接作為 §8.2 出貨預設，不交 owner；2026-10-10 編排者以本機已安裝 CLI 收集，只執行 `--version`、`--help`、登入狀態與 model 清單指令，0 付費呼叫，帳號識別已遮蔽、不入 repo）：

| 欄位 | codex | claude | agy |
|---|---|---|---|
| 執行檔／版本命令（樣本） | `codex`／`--version`（`codex-cli 0.161.0`） | `claude`／`--version`（`2.1.296 (Claude Code)`） | `agy`／`--version`（`1.3.2`） |
| LoginStatus 命令（樣本） | `login status`（純文字 `Logged in using ChatGPT` → LoggedIn） | `auth status`（JSON；只取 `loggedIn`、`authMethod`、`subscriptionType`） | 無 → `LoginState::Unknown`（依 §17.2 視同可用並標「登入未知」） |
| FreeQuota 命令 | 無 → `quota_readable=false` → `AvailableQuotaUnknown` | 無（只有互動 session 內的 `/usage`）→ 同左 | 無 → 同左 |
| model 清單來源 | 無列舉命令 → 宣告清單 | 無列舉命令 → 宣告清單 | `agy models` 可列舉但需連線、不屬 L1014 四種免費訊號 → 不使用 |
| 非互動執行 argv | `exec … -m {model} --json` | `-p --model {model} --output-format json` | `-p --model {model} --output-format json` |

仍屬技術事實、由 WP8 以已安裝 CLI 查明（查不到記未知、fail-closed，不交 owner）：`identity_pointer`（codex `exec --json` 事件流、claude／agy `--output-format json` 結果物件中的 model 欄位置）、`model_aliases`、未登入時的輸出樣本（以 temp HOME 取得）、skill 交付方式與使用回報能力、Windows runner 的 pwsh 版本與 toolchain 位置。**owner 已確認**：Windows 要求 pwsh ≥ 7.4（Q-26）；#1307 沿用計畫原文「長 job 不堵 control plane」，兩秒／三秒為測試參數；模型分工依 owner 10-08 裁決。

下列政策項中第 1～4、6 項已由 owner 於 2026-10-10 裁決（標「owner 已裁決」，裁決內容即實作依據）；其餘每項附編排者預設（fail-closed），owner 未裁決前依預設實作：

| # | 政策項 | 編排者預設（fail-closed） |
|---|---|---|
| 1 | 允許複製到 job HOME 的憑證檔（推定位置：codex `$HOME/.codex/auth.json`、claude `$HOME/.claude/.credentials.json`；claude 也可能只在 OS keychain） | **owner 已裁決（2026-10-10）：codex＋claude**——`credential_files` 預設 codex `$HOME/.codex/auth.json`、claude `$HOME/.claude/.credentials.json`；claude 只在 OS keychain 時以指向取代複製並在 doctor 註明（§8.2、§9.4） |
| 2 | agy 是否納入 M3 派工 | **owner 已裁決（2026-10-10）**：agy 只 discover、不派工（`dispatch_enabled=false`） |
| 3 | 同 UID opt-in、部署帳號／UID 配置與同 UID evidence 的採信範圍（Q-36、Q-39）：M3 dogfood（WSL2 非 root）是否 opt-in、UID 分離部署的 persona／Core 帳號 | **owner 已裁決（2026-10-10）：允許 opt-in**——Authorization 明確 opt-in 才派工；結果標 `same_uid_opt_in`；只用於一般驗收標準，`ship_required` gate（conventions／preflight-ci）的 evidence 不採；M3 不 ship；未提供帳號配置則不進 UID 分離模式。**2026-12-23 修訂（Q53）**：受管的同 UID 直接部署採信，見 `docs/m6-spec.md` §11.2 |
| 4 | canonical skills（E8）的交付方式（Q-14） | **owner 已裁決（2026-10-10）：登記既有安裝，不從頭撰寫**（七項登記方式與驗收見 §9.7）；Thala usage 唯一新寫、WP13 穩定後撰寫；交付前 E8 未完成、不得宣稱 M3 出關 |
| 5 | 人工解除「未機械確認退出」派工禁止的旗標（Q-41；astra threat-A「需 owner 裁決」第 1 項）：原 `thala doctor --confirm-absent … --accept-overlap-risk`（人工承擔舊 process 仍存活的重疊執行風險）與計畫 L1032 衝突 | **編排者暫定，待 owner 複核**：M3 **不提供**此類旗標（已自規格刪除）。未確認退出的 job：daemon 能識別且存活 → 由 cancel／supersede 觸發 `kill_tree`（或對尚未寫 runtime.json 的 wrapper 以 nonce 身分終止）後以機械證據確認退出；不可讀（`Unreadable`）→ 維持 `KeepForDoctor` 與派工禁止，owner 可選擇取消該 claim（worktree 與派工禁止維持到機械確認）。owner 若改判要保留人工解除，須同時接受 L1032 的偏離並另行裁決其身分區隔（M3 無法機械區分 owner 與主 agent） |
| 6 | #1302 與 E7 的保證強度（Q-10、Q-34、Q-50～Q-53） | **owner 已裁決（2026-10-10）：威脅模型 A（防誤用）**（§1.0）——保留受信任 runner 與執行 artifact 的解析與 digest、收取時 tracked 比對、builder 在自己的 worktree 內提交並於收取時檢查 branch／worktree 狀態；刪除 gate／reviewer worktree 唯讀、UID 獨佔窗口、Python 受限搜尋路徑、Core 代為形成 commit 與 HEAD 唯讀、外部 filter 不派工、私有 gitdir 偵測；完整對抗隔離在 M4 |
| 7 | 其他契約變更的暫定是否成立：Q-02（skill 掃描執行者改為 Core）、Q-29（M1 additive：本機 gate 不經選模）、Q-43（BuildId 判定範圍）、Q-44（skill 使用證據）、Q-46～Q-49（Q-50～Q-53 已由 owner 2026-10-10 裁決，見第 6 項） | 依「編排者暫定」實作；owner 改判時以 §14.4「規格自定的 fixture」所列單一表調整期望 |
| 8 | 範圍：本機 Merge、V8 live 對帳、development 到 Done 劇本延至 M4（Q-16、Q-37）；E9 不升為 M3 出關門檻（Q-45） | 延後與不升級；M3 出關＝E1～E7＋E8 |
| 9 | gate 定義檔名與 `runner=` 格式（Q-12）、unsafe／setsid 政策（Q-25） | `.thala/gates/<id>.json`＋`runner=cargo-test`／`runner=worktree-exec`（Python，一般執行＋`package=` 宣告的套件在入口 process 的實際載入位置；r2 的 `load-probe=` 已刪；CargoTest 的參數單一來源為 `how_to_execute`、`runner-args=` 刪除，astra threat-A 2、3）；daemon crate 自有 `unsafe_code="deny"`、只在平台檔允許 |
| 10 | 允許使用的 model 清單（政策；alias 的實際對應是技術事實） | 沿用 owner 10-08 裁決（codex `gpt-6-luna`／`gpt-6-astra`、claude `claude-haiku-5-5`／`claude-sonnet-5-5`）；其他 model 不宣告 |
| 11 | M1 對 Blocked 類失敗的過濾不讀 `BlockedResolved`（§13.6；astra r2-9 的 M1 半邊）：是否授權 M1 補「綁定 stage／JobRef 的恢復決定解除失敗過濾」 | 不改 M1；M3 不再合成 Blocked 類失敗，真實 harness 的 Blocked 類失敗維持 M1 行為（claim 以 cancel 結案） |
| 12 | E4 的真實 harness 出關門檻（Q-54；astra threat-A「需 owner 裁決」第 2 項）：缺乏真實 harness 的 skill 交付／使用證據時，E4 是否必須維持未完成 | **編排者暫定，待 owner 複核：fail-closed**——每個 `dispatch_enabled` harness 都須有真實環境的 skill 交付與使用證據（§9.6），缺任一項 E4 一律未完成、M3 不得宣稱出關；fake harness 的綠燈只證明管線；§12.3 E4 列與 WP15 出關報告同步 |

### 14.6 工作包回報的規格偏差
（WP15 填寫；格式沿 m2 §13.8。編排者裁決隨時追加。WP0 的掛點重新 grep 報告、WP3 的 Windows spike 決策各記一列。）

| ID | 偏差／缺口 | 處置（編排者裁決） |
|---|---|---|
| m3-wp0-grep（2026-10-10） | WP0 依 M2 合併後的程式（main af06fc2）重新 grep 掛點：`next_step.rs` 的 `input_manifest` 在 :4451（規格寫 :4299）、skill digest 計算在 :4485（規格 :4333）、stage 檢查呼叫在 :4513；`job.rs` `input_manifest_covers_stage` 自 :90 起、digest 迴圈 :95（相符）；`facts.rs` running-job 聚合在 :1653–1687（規格 :1602–1616）、`observed_seq` 查詢在 :1081（規格 :1079）；`worktree.rs` `CleanupFailed` 分支在 :107（規格 :104）、`worktree_condition` 在 :136；store fixture 寫入掛點為 `write.rs` :371、:380、:1210、:1234、:1320（規格後三個 :1177／:1201／:1287 過時）；`job.rs:278–284`、`projection.rs:107`、`skill.rs:31–44`、`migrate.rs:25–70` 仍相符；migration 最後編號 0003（M3 新增 0004） | 收錄。各包以本列行號為準，實作前再自行 grep 確認。 |
| m3-wp0-dev-01（2026-10-10） | §13.1 一處把 changelog 列給 WP0，另一處與 §13.3 WP15 列為最後一包；repo CLAUDE.md 另要求每個 PR 一個 fragment | 裁定：changelog 只由 WP15 更新 `changelog.d/m3-core.md`（R-09 以 PR 分支 slug 命名，M3 整體一個 PR）與 CHANGELOG.md [Unreleased]；其他工作包不得新增 fragment。WP0 已新增的 `changelog.d/m3-skeleton.md` 與 Unreleased 條目移除。 |
| m3-wp0-dev-02（2026-10-10） | harness 表的 `subscription: String` 在 §8.2／§14.5 沒有指定值 | 接受 WP0 採用的穩定鍵：`codex`、`claude`、`agy`（與 harness 名稱相同）。 |
| m3-wp0-dev-03（2026-10-10） | astra：散文 lint 的「已宣告」保證偏弱——M2 §3 第 3 點允許後綴白名單與 `code.contains`，M3 §2.4 沿用，因此完全未宣告但符合後綴規則的名稱仍會通過 | 沿用 M2 語意，不另加嚴格宣告檢查（M3 不改 naming lint 的判定模型）；新型別仍須依 §13.1 在 §4 code block 宣告，由審查把關。 |
| m3-wp0-dev-04（2026-10-10） | WP0 第 2 輪驗證：daemon 的 env 讀取 lint 對少數寫法仍漏報——鏈式別名（`use std::env as e; use e::var;`）、`use std::*;` 後呼叫 `env::var`、把 `std::env::var` 當函式指標、加括號呼叫、`pub use` 再匯出 | 列為已知限制（非一般寫法，非阻擋）；lint 是輔助防線，環境注入邊界仍由審查與 `daemon_reads_env_only_in_bin_main` 的既有反例把關。 |
| m3-wp3-spike（2026-10-10） | WP3 spike 在 windows-latest 實測（CI run 38037424668）：BootId 穩定、Named Pipe 往返、wrapper 自我 assign、pwsh 版本與原生退出碼保真四條通過；`job_object_reopen_by_name_after_creator_exit` 失敗——建立者與 wrapper 都退出、worker 仍在 job 內時 `OpenJobObjectW` 回 ERROR_FILE_NOT_FOUND（具名 kernel object 的名稱在 handle count 歸零時移除，job 內 process 只持指標參考） | 依 §6.6.3 決策 (b) 採預先授權的第一備援：wrapper 以可繼承旗標持有 Job Object handle，spawn 子行程時繼承，使 job 內 process 持有 handle、名稱隨 job 存續；加「wrapper 先被殺」變體。由補充工作包 m3-windows-job-fallback 實作並經 CI windows-latest 驗證通過（run 38039298724：重開、wrapper 先被殺變體、全部結束後名稱消失皆綠；名稱消失檢查以輪詢判定——process rundown 釋放繼承 handle 會晚於 job 清空，daemon 的 tree 退出判定同樣輪詢）。主方案改採第一備援，WP6 依此實作 wrapper。 |
| m3-owner-1010-wp1（2026-10-10） | owner 裁決（威脅模型 A、job 憑證、canonical skills）使 WP1 已交付的 thala-domain 程式（WP1 worktree 的 `job.rs`、`agent.rs`、`projection.rs`、`skill.rs`、`tests/m3_pure.rs`）與新規格不一致：(1) `WorkspaceCheckFacts.gitdir_entry_intact` 刪除、改為 `head_descends_from_launch: bool`（§4.3）；(2) `workspace_violation` 的 builder 規則由「`head_commit != launch_commit` 即違規」改為「HEAD 指向 branch、`head_commit` 為 None 或 `!head_descends_from_launch` 即違規」，並刪除 `.git` 入口條件（§10.4）；(3) `DoctorKind::ExternalFilterConfigured` 刪除、新增 `CredentialNotCopied`（§4.8）；(4) `skill_invalid_text(TargetOutsideRoot)` 的固定文字改為「symlink 指向 skill 目錄外」（§9.2：entry 層 symlink 可指向 root 外，`symlink_outside_root` 改指 skill 目錄樹內部的逃出）。`actual_build_from_location`、`GateRunnerKind`、`BuildLocationFacts`、`TrackedFileBaseline` 與 `c4_1302_gate_runner_artifact_rules_table` 不受影響（原同 UID 程序掃描與受限搜尋路徑的表列案例只是 `artifacts_verified=Some(false)` 的一般案例，保留無害）。pub 型別無增刪，`EXACT_WHITELIST` 不變 | 裁定：WP1 尚未合併 → 由 WP1 在本包內依新規格修正（四項皆在 WP1 交付檔案內，WP1 列不改）；WP1 已合併 → 由 WP6 以條件式修補承擔（WP6 依賴 WP1 且交付 `WorkspaceCheckFacts` 的量測半邊；§13.3 WP6 交付欄已列），同包更新 `tests/m3_pure.rs` 的對應表列；不得另增型別。 |
| m3-threat-a2-0004（2026-10-10） | astra threat-A 10、1 使已合併的 WP2 交付 `0004_m3.sql` 與新規格不一致：(1) `process_tree_exits` 的 `reason` 改 `NOT NULL` 並保留值域（只剩 daemon 兩值）、`origin` 只限 `daemon`（`manual_recovery` 隨 Q-41 刪除）、insert guard `process_tree_exits_requires_launched` 另比對 `jobs.runtime_instance_id = NEW.runtime_instance_id`（RAISE 文字改為「未 launch 或 runtime instance 不符的 job 不能有退出紀錄」）；(2) 新欄 `jobs.launch_pending_seq` 與 trigger `jobs_launch_pending_only_while_ready`（§5.1、§5.3）。已合併的 0004 實際已以 CHECK 擋下 daemon 列的 NULL reason，但未比對 instance、仍允許 `manual_recovery` | 裁定：**M3 內直接修正 0004**，不另開 0005——M3 尚未出貨、0004 沒有已部署的資料庫，且把 reason 改為欄位層 `NOT NULL` 在 0005 需重建表（違反 §5.0 零重建）；0001～0003 不改。承擔者：WP4（已獲授權在 `0004_m3.sql` 追加 `notifications_kind_known`，§13.2 第 4 列；同包修正並同步 `schema.rs`／`immutability.rs` 常數、`tests/{migration,immutability,constraints}.rs` 的 CASES needle 與表列），交付時重跑 `v3_database_migrates_to_v4_preserving_rows`、`broken_0005_migration_fails_and_leaves_version_4` 與全部 immutability CASES，並新增 `process_tree_exits_rejects_null_reason_foreign_instance_and_manual_origin`、F-L17。若 WP4 合併時仍未納入，由擁有 0004 的後續修補包 `m3-store-0004-fix`（前置 WP4）以同一內容承擔；任何以 0004 建立的開發用資料庫須刪除重建（M3 不提供 0004 版內遷移）。 |
| m3-threat-a2-wp1（2026-10-10） | astra threat-A 使 WP1 範圍的 thala-domain／testkit 交付需調整（pub 型別無增刪，`EXACT_WHITELIST` 不變）：(1) `Authorization.same_uid_opt_in`（`#[serde(default, skip_serializing_if = "std::ops::Not::not")]`，既有授權 canonical JSON 與 digest 不變，§4.5）；(2) `ClaimFacts.launch_pending_jobs` 取代 `manual_recovery_exits`（§4.7）；(3) `RediscoverFacts.manual_absent_confirmed` 刪除、`rediscover_decision` 移除表 6-2 #6 與窮舉測試的 confirm-absent 維度（§4.3、§6.7）；(4) `DispatchHoldReason::ExitUnconfirmed` 的語意擴及 `launch_pending_jobs`、`stage_dispatch_holds` 讀該欄（§4.4）；(5) `launch_recheck_for` 與 `cancel_targets` 各增 `isolation: JobIsolation` 參數（§4.4）；(6) testkit：`with_launch_pending_job` 取代 `with_manual_recovery_exit`、`development_m3()` 授權預設 `same_uid_opt_in = true`（§13.2 第 11 列）；(7) `JobIsolation` 文件註解（§4.3） | 裁定：WP1 尚未合併 → 由 WP1 在本包內依新規格修正（皆在 WP1 交付檔案內）；WP1 已合併 → (1)～(7) 全部由 WP4 以條件式修補承擔（WP4 依賴 WP1，store 載入與 `begin_launch` 需要 (1)(2) 的資料形狀，而 (3)～(5) 的消費者 WP7／WP10／WP13 皆在 WP4 之後；WP6 的交付不呼叫這些函式），同包更新 `tests/m3_pure.rs`、`tests/m3_pending_ready.rs`、`tests/c8_rediscover.rs` 的對應表列；不得另增型別。thala-store 的 `DispatchOutcome::StageOccupied`（新變體）屬 WP4 自身交付。 |
| m3-wp1-q29-tests（2026-10-10） | WP1 第 1～5 輪反覆以「改寫 M1／M2 既有測試的輸入或期望」被退回（Q-29 的連帶效應：本機 gate 不經選模後，原本靠 gate stage 觸發選模或訂閱判定的 M2 測試行為改變）；第 6 輪中途中斷且照過期規格加入已刪除欄位、無法編譯，已由編排者 revert | 編排者裁決（反覆出現，依 owner 指示由編排者直接裁定）：(1) additive Option 欄在 M1／M2 測試的 struct literal 一律只補 `None`／預設值；`None` 的語意＝逐值等同 M2（`effective_availability` 只把 `valid_until_unix <= now` 的失敗觀測視為未知，`None` 不到期；§4.5）。補 `None` 後若 M1／M2 測試失敗，是 domain 實作錯，修 domain、不改測試。(2) 唯一允許的非 additive 改動：測試情境依賴「gate stage（outputs 全為 `StageOutput::Evidence{gate}`）的選模、訂閱可用性或 RateLimit 等待」者，Q-29 依設計改變其行為；此類測試可把目標改成非 gate stage（改移除的 evidence 所屬驗收標準，或把失敗 stage 由 gate 換成 review／builder stage），斷言的語意不變，不得刪除或放寬任何斷言；逐案列在回報（測試名、改前→改後、Q-29 為何迫使）。(3) 其他既有測試的輸入或期望一律不改；M1 的可見性與簽名不做非必要變更（例：`apply_authorization` 維持 `pub(crate)`）。回歸 property `s7_5_non_gate_stage_selection_unchanged` 必須存在。(4) 表 6-2 第 15 列的「nonce 掃描失敗」以 `nonce_process_found = None`（launch.json 存在且無 runtime.json 時）表達，不新增欄位。（2b）（2026-10-10 補充，astra 第 6 輪）測試本身驗的是 gate stage 行為（#1302／V4 綁定、gate evidence 形成）而無法改到非 gate stage 者：可把 gate job 的 `agent_model` 與期望中對應的 model 改為 `AgentModel::local_gate()`（Q-29 下 gate stage 唯一有效值），其餘斷言不變；不是 gate 專屬的情境（例：`c3_1306_mechanical_failure_not_blocked` 各分支）一律依 (2) 改到非 gate stage。放寬斷言（例：「無任何 ReadyJob」改成「無特定 model 的 ReadyJob」）一律不准。 |
| m3-wp1-scope（2026-10-10） | astra 對 WP1 第 5 輪提出的兩項規格不一致：(a) `harness_table_free_commands_valid` 列在 §12.1 A（domain），但其輸入 `HarnessCommandTable` 是 §4.9 的 thala-daemon 型別；(b) §4.3 `LaunchKind` 與 §7.9 寫「含 `StageOutput::Evidence{gate}` 即 Gate」，§13.2 第 13 列的選模例外卻是「outputs 全為 `StageOutput::Evidence{gate}`」 | 編排者裁決：(a) 該函式與其表測試歸 WP8（thala-daemon，與命令表同包），WP1 驗收不含此項；(b) 統一為「outputs 全為 `StageOutput::Evidence{gate}`」→ `LaunchKind::Gate` 且以 `AgentModel::local_gate()` 不經選模；混合 outputs 的 stage 仍要產出 candidate／review／plan，必須有 model 參與 → `LaunchKind::Harness` 並照常選模。WP1 依此實作與測試（launch 分類與選模例外用同一判準函式）。 |
| m3-wp1-budget-self（2026-10-10） | WP1 builder（spec_gap 1）與 astra 第 6 輪：dispatch 已為 pending Ready 寫 Reserve（§5.4），推導以整本 ledger 算 claim 預算（M2 `next_step.rs` `balance(...).remaining < 1`），budget＝1 時既有 Ready r 自己的預留使同 stage 推不出 ReadyJob → `binding_actions` 無 x' → supersede(r) → 釋放後下一輪重派、再被自己的預留擋住，形成每 tick 撤銷重派的活鎖；builder 以 `capacity_neutral_facts` 清除 ledger 與 quota 迴避，越權 | 編排者裁決：(1) `capacity_neutral_facts` 不得清除 ledger；預算的重複扣由 (2) 處理（額度觀測的處置以 m3-wp1-r7-final 為準，取代本列原先「不中性化 quota」的寫法）。(2) 推導的預算判定自我排除：判定 stage s 時排除 s 自己 current Ready 列所持 `job.reservation` 的整條帳目（計畫 L2192 不可重複扣），其他 stage 的 pending Ready 與 Launched 照計（L1223）；`actions` 與 `binding_actions` 兩次推導都適用（同一推導函式）。列 §13.2 第 14 列、§1.4 第三個例外，由 WP1 實作。 |
| m3-wp1-r7-sync（2026-10-10） | WP1 第 7 輪 builder spec_gaps 2～4 與 astra 第 6 輪「規格矛盾」2、3：公開簽名缺輸入、Timeout 取消、`PendingReadyOutcome` 無法 Deserialize、nonce 四值與 `Option<bool>` 三值 | 編排者裁決：規格原型依實作同步——`launch_recheck_for` 增 `dispatch_enabled`、`skill_usage_reporting`、`now_unix`（參數順序同實作：`isolation` 之後）；`launch_capacity_ok` 增 `needs_worktree`（`job` 之後）；`quota_after_job` 增 `observed_unix`；`stage_required_skill_digests_with_adopted` 回傳 `Result`（同 M2）。`cancel_targets(_, Timeout, _)` 恆回空集合（逾時由 §7.2.2 第 7 步判定）。`PendingReadyOutcome` 只 derive Serialize。表 6-2 的 nonce 欄以 `nonce_process_found` 三值表達，`sqlite_envelope` 只用於 Launched。 |
| m3-wp1-r7-final（2026-10-10） | WP1 第 7 輪 Sonnet 審查（含 162 個變異測試）與 astra 第 6 輪：(a) F-L8（5h 耗盡被拒時保留同一 Ready 列）與 F-A4（額度低時跳下一個訂閱）在 §7.2.2 舊規則下互相矛盾——只中性化容量則 F-L8 必 supersede，連額度一起中性化則 F-A4 卡在舊訂閱；(b) builder 實作的規格外行為：`job_result_from_terminal` 的 build_location 一致性檢查與 pinned 清單比對、`launch_recheck_for` 的 job_current 多兩條件、`reconcile_pending_ready` 的同 stage 重複 ReadyJob 去重；(c) `effective_availability` 無法表達登入到期；(d) `validate_submit` 錯誤變體不精確 | 編排者裁決：(a) `reconcile_pending_ready` 先看實際推導：有同 stage 的 x 則綁定相同才 keep、不同即 supersede（F-A4、F-L7）；沒有 x 才用 `capacity_neutral_facts`（容量＋r 自身 model 的額度類欄中性化，登入／CLI／授權／skill／預算不動）推導的 x' 判定 keep（F-L6、F-L8）；effective 只改 attempt。(b) build_location 一致性檢查成立，列為 §7.4.1 第 6b 列；pinned 清單比對與第 11 列的 materialized 比對重複且互相遮蔽 → 刪除，並刪除簽名中無規則使用的 `pinned_skills`；job_current 的兩個附加條件成立（重查在 `begin_launch` 前；L1032），WP7 依此呼叫順序；同 stage 重複 ReadyJob 去重成立（防禦性），但對外字串須用 P1 統一名稱（例：「同一 stage 推導出兩個綁定不同的 job」）。(c) `effective_availability` 只處理額度；登入到期由 `merge_discovery` 與 `launch_recheck_for` 處理，WP4 載入 facts 時以 `merge_discovery` 正規化。(d) `validate_submit` 維持既有 `DomainError` 變體（`ids.rs` 不在 WP1 範圍）；對外訊息的精確度由 WP13 的 CLI 固定文字負責。(e) 第 6 列（workspace_violation）gate 也適用，不得對 gate 提前返回。 |
| m3-wp1-r8-rulings（2026-10-10） | astra 對 WP1 第 8 輪的「規格矛盾」與 high：(a) `TerminalRecord.workspace_check` 註明只有 builder 量測，與 §7.4.1 第 6 列、§10.4、m3-wp1-r7-final (e)（gate／reviewer 同樣檢查未登記 worktree 與 seed）衝突；(b) 真實 RateLimited 的 retry-after 秒數沒有傳遞管道（F-A11 第二案要求 30 秒），實作只能固定 3600；(c) 第 4～6 列的結果遺失 actual_build | 編排者裁決：(a) `launch.worktree_path` 為 Some 的 job 一律量測 workspace_check，缺漏 → 第 3 列 OutputInvalid；HEAD 規則只對 builder，未登記 worktree 與 seed 規則對全部；WP6 的 wrapper 量測半邊照此。(b) `TerminalRecord` 增 additive 欄 `rate_limit_retry_after_secs: Option<u64>`（serde default＋skip_serializing_if，舊 terminal 照讀），由 WP8 adapter 解析、WP6 wrapper 轉交；`quota_after_job` 增 `retry_after_secs: Option<u64>`，無值時 3600。(c) actual_build 在身分驗證通過後即計算，第 3～12 列皆同；build_location 與 launch 不一致時不論命中哪一列一律 None（Sonnet 第 8 輪建議的 fail-closed 澄清）。WP1 實作 (a) 的判定、(b) 的型別與函式、(c)。 |
| m3-wp1-r9-sync（2026-10-11） | WP1 第 9 輪 Sonnet 複審的規格同步建議：(a) §7.4.1 第 10 列備註「宣告支援回報而 runtime 回 false＋空清單」是否限定空清單，與實作的 `declared && !reported` 不一致；(b) `workspace_violation(None)` 的語意在第 3 列新增後只剩防禦用途；astra 第 8 輪（最後一輪）：`stage_required_skill_digests_with_adopted` 在舊 digest 仍以無關 entry 留在最新清單時不退休 | 編排者裁決：(a) 採實作讀法——declared=true 而 reported=false 不論清單皆為第 10 列 ContractViolation，第 11 列「reported=false 但 used 非空」只在 declared=false 時可達（兩者同屬 Semantic 恢復，只差失敗類別標示）；(b) 文件註明為防禦性 fail-closed；(c) skill digest 退休：adopted 存在時，先排除 adopted 名稱解析所得的舊 pin，再加入最新名稱解析結果，真正的明確 pin 照常保留——舊 digest 是否仍出現在最新清單（例如改名前的備份目錄成為無關的 Invalid entry）不影響退休（§4.7、§9.5）。 |
| m3-wp5-r1-rulings（2026-10-11） | astra 對 WP5 第 1 輪的規格問題與 builder spec_gap：(a) tracked gitlink（160000）的 baseline 未定義；(b) Resync `child_candidate == None` 仍成功而不建 ref，與 m3-todo-07「同一操作保存 ref」及「receipt 帶 ref」的關係；(c) M2 既有 git 路徑（`identity.rs` 的 `hash-object --path`、`history.rs` 的 `checkout-index -a --force` 與工作樹 `diff --cc`）仍可能執行 clean／smudge／process filter；(d) CAS 跟隨 symbolic ref；(e) git 環境隔離未處理 `XDG_CONFIG_HOME` | 編排者裁決：(a) M3 不支援含 gitlink 的 worktree：baseline 遇到即 fail-closed（`GitCliError`，不略過、不以 index OID 代替），呼叫端（WP6／WP7）轉成 doctor；paulsha-thala 無 submodule，M4 再定 submodule 基準。(b) `child_candidate == None` 維持 M2 行為（M2 既有測試不改）；M3 Core 發出的 Resync 一律帶 `child_candidate`，由 WP10 以測試斷言；「receipt 帶 ref」以 intent 的子代 id 推導 ref 名稱滿足，`ResyncReceipt` 不改。(c) M2 既有路徑維持現狀：filter driver 命令只能定義在 Core 擁有的 repo config（UID 分離模式下 job 不可寫），worktree 內 `.gitattributes` 只能引用既有 driver 名稱；在威脅模型 A 下不擴大禁止範圍，§6.9.4 的防護參數照舊適用於全部 thala 端呼叫。(d) `update_ref_cas` 只操作直接 ref：前置檢查拒絕 symbolic ref，實際更新帶 `--no-deref`。(e) thala 端 git 呼叫的環境另把 `XDG_CONFIG_HOME` 指向隔離目錄（與 HOME、GIT_CONFIG_GLOBAL 同層處理），避免讀到使用者的 XDG git 設定與 attributes。 |
| m3-wp4-r1-rulings（2026-10-11） | WP4 第 1 輪 builder spec_gaps：(a) `dispatch_job` 沒有可設定的 `worktree_capacity` 輸入，實作寫死 8；(b) SQLite 未保存 daemon 信任模式、tick 統計與 skill 掃描牆鐘時間，status 對應欄位只能回 None，doctor 的孤兒 worktree／殘留 branch 計數需要 live 輸入；(c) `SubmitRecord` 只有 `WorkflowKind`，沒有 workflow 定義的來源 | 編排者裁決：(a) `dispatch_job` 增 `worktree_capacity: u32` 參數，由 Core 傳入 `DaemonConfig.worktree_capacity`，store 不寫死預設。(b) 欄位來源分層：tick 統計（`TickStatsView`）與 daemon 信任模式來自 `<state_dir>/core-tick.json`／runtime 檔，由 WP11 的 monitor 組裝 `RuntimeStatus` 時填入；doctor 的孤兒 worktree、殘留 branch 計數由 WP13 的 doctor 以 live 檔案系統與 git 補上，store 只提供持久化部分；skill 掃描時間：0004 新增觀測表 `scan_freshness(kind TEXT PRIMARY KEY CHECK (kind IN ('skill_list')), observed_unix INTEGER NOT NULL)`（upsert，非 authority），`insert_snapshot_if_changed` 對 skill_list 不論是否寫新 snapshot 都同交易 upsert，status 的 `scanned_unix` 讀它（未掃描 → None＝「尚未盤點」）；agent 的 `observed_unix` 取自 snapshot body。由 WP4 實作 0004 表與寫入、讀取。(c) store 的 `submit_claim` 由呼叫端傳入 `Workflow` 定義（接受 builder 做法）；內建定義的來源由 WP13 負責：以 M1 的 8 份 workflow fixture JSON 作為內建定義嵌入 CLI，identity 必須等於既有 8 個 hex（WP13 驗收加一案）。 |
| m3-wp4-resync-child（2026-10-11） | astra 對 WP4 第 1 輪：§7.10 以 `Digest(claim, source_commit, new_base)` 預先指派 Resync 子代 id，與 M1 §8.1／M2 §8.1 的 candidate 身分 `Digest(claim, tree, base)`（`Candidate::new`、store 載入驗證）衝突；M2 `candidate_refs` 的 CHECK 又要求 ref 名稱＝`refs/thala/candidates/<claim>/<candidate_id>`，0004 的 `git_operations.child_candidate_id` 屬不可變請求欄 | 編排者裁決：子代 id 一律用 M1 身分，改以「預測 tree」取得：Core 發 Resync 前以 thala-git 唯讀 `resync_preview`（merge-tree --write-tree；衝突則不發）取得子代 tree 與 work_diff，用 `Candidate::new` 算 id，寫入 `child_candidate` 與 `expected_result = ResultTree(tree)`；adapter 以同一 merge-tree 路徑執行，tree 不符 → Failed、不建 ref，相符 → 同一 execute 內 CAS 建 ref；store 以 receipt 建子代並驗 id 等於請求值，同交易寫 `candidate_refs`。分工：WP5 增 `resync_preview` 與執行時的 tree 比對（同一路徑；2026-10-11 修正：舊 base 取 `merge-base --all` 的唯一結果、不帶 `--merge-base`，見 m3-wp5-r2-rulings）；WP4 補 `child_candidate_id` 寫入與回讀、結果交易內建子代與 `candidate_refs` 及 id 驗證；WP10 在 Core 發 Resync 時呼叫 `resync_preview` 並一律帶 `child_candidate`。`child_candidate == None` 仍維持 M2 行為（m3-wp5-r1-rulings (b)）。 |
| m3-wp5-r1-rulings-2（2026-10-11） | Sonnet 對 WP5 第 1 輪：(a) `TrackedFileBaseline.digest` 用 `Digest::of(&Vec<u8>)`（canonical JSON 數字陣列，約 35 倍記憶體），與 §9.2「檔案 bytes 的 SHA-256」語意不符，且 WP6 的 `ExecutedArtifact.digest` 若用另一種算法，§7.4.2 WorktreeExec「入口 digest 等於 baseline.json 同一路徑」永不相等；(b) after 量測遇到 tracked 檔被刪或被換成目錄時回 Err；(c) `GitWorktreeRecord.branch`／`path` 格式與正規化責任未定；(d) `commit_is_ancestor -> bool` 把 git 失敗折成 false | 編排者裁決：(a) 檔案 bytes digest 統一為 `Digest::of(&("raw", lowercase_hex(sha256(bytes))))`（沿用 `thala-git/src/identity.rs` 既有 raw digest 先例），由 thala-git 提供唯一的 pub 函式（例 `raw_bytes_digest(&[u8]) -> Digest`），baseline 與 WP6 的 gate runner 產物 digest 都呼叫它；授權 WP5 只把 `identity.rs` 的 `sha256`／`encode_hex` 可見性改為 `pub(crate)`（行為不變）；整檔讀入記憶體（1 倍）可接受。(b) 消費者（WP6 wrapper 收取量測、WP10）把此 Err 對映為 `tracked_matches_baseline = false`（與基準不符），不得當成基礎設施失敗而略過。(c) `GitWorktreeRecord.branch` 為 git 原樣完整 ref（`refs/heads/x`），`path` 為 git 原樣字串（Windows 為正斜線）；WP12a／WP12b 與 `worktree_root` 比對前自行正規化；`head_branch` 回傳完整 ref 去掉 `refs/heads/` 前綴（改用 `symbolic-ref -q HEAD`，不用 `--short`，避免同名 tag 時回 `heads/x`）。(d) 維持 `-> bool`：§4.3 已規定「無法判定 → false → BranchMutation」（fail-closed），消費者可另以 `head_commit` 是否為 Some 區分診斷。 |
| m3-wp5-r2-rulings（2026-10-11） | astra 對 WP5 第 2 輪：(a) `execute(Resync)` 以直接 parent 當 merge base，與 `resync_preview` 的 old_base 不一致，多提交 candidate（F-W4 允許 builder 提交兩次）會被誤判失敗；`GitOperation` 也沒有傳遞舊 base 的欄位；(b) `merge-tree --merge-base` 需要 git ≥ 2.40，與 §0.2 的 ≥ 2.38 衝突；另暫時分支 CI 發現：Linux 上 process filter 控制組依賴 git 退出碼（CI 的 git 不失敗），Windows 上共用單元測試以未正規化路徑比對 safe.directory | 編排者裁決：(a)(b) 不新增欄位也不提高 git 版本——舊 base 改取 `git merge-base --all <source_commit> <new_base>` 的唯一結果（多個 → 不可 Resync），preview 與 execute 共用同一函式並執行 `git merge-tree --write-tree <new_base> <source_commit>`（2.38 可用）；`resync_preview(source_commit, new_base)` 回報 tree、work_diff 與 merge base；Core（WP10）只在回報的 merge base 等於 candidate 身分的 base 時發 Resync，不等即保守拒絕（診斷文字寫「merge base 與 candidate base 不符」，不宣稱一定是目標改寫）。WP5 補多提交 candidate（B→A→S）的 preview／execute 一致、merge base 不唯一、目標被改寫三案。(c) 控制組改以標記檔是否寫出證明替身有效，不依賴 git 退出碼；共用單元測試的預期值以同一路徑正規化函式產生。 |
| m3-wp4-r2-rulings（2026-10-11） | WP4 第 1 輪 Sonnet（137 變異、21 探針）與 astra 審查的規格問題：(a) dispatch 超支只能以 `InvalidData` 字串辨識，§7.2.1 要求不建 job 並寫 hint；(b) `close_claim` 只對 Reject 收帳 current Ready，且以 is_current 篩選 launched job，漏掉已失效未收取的 launched job，Done 結案則留下 slot 與 pending 回答；(c) `decisions.origin='core'` 從未被任何入口寫入；(d) `load_process_tree_exits` 只回 JobRef 集合，Core 無法依 reason 導出 generation（§7.2.1）；(e) `store_transactions_do_not_spawn_processes` 的歸屬 | 編排者裁決：(a) `DispatchOutcome` 增變體 `BudgetExhausted`：Overspend 時不寫 job 與帳、只寫 hint `next_step_changed`。(b) 依 §5.4 `close_claim` 新列：任何結案都收帳 current Ready 並結案 pending 回答；Reject 對每個未收取 launched job（不論 current）寫 `ClaimRejected` 取消要求；Done 遇未收取 launched job 防禦性寫 `StaleAttempt`。(c) Core 寫入的 decision（admit 派生核准、adopt_plan、Core 呼叫的 insert_decision）一律 `origin='core'`，CLI 入口寫 `main_agent_cli`。(d) `load_process_tree_exits` 回傳 `BTreeMap<JobRef, String>`（reason 只有 `tree_exited`／`runtime_instance_changed`，載入時驗證），`ClaimFacts.exited_process_trees` 維持集合。(e) store 半邊（`crates/thala-store/src` 不得出現 `std::process`）由 WP4 交付；daemon／Core 半邊隨 WP7／WP10。 |
| m3-wp4-r3-rulings（2026-10-11） | astra 對 WP4 第 2 輪：(a) admission 被拒的 evidence 若違反已凍結的 0002 CHECK（例：subject=CandidatePair(a,b) 而 verdict=Preferred{winner:c}、CandidatePair 配 Pass），連 accepted=false 都無法 INSERT，整筆收取回滾且重試永遠失敗；(b) `apply_answer_request` 只比對 `decision_for_answer` 的 kind，未依 §5.4／§10.7.3 經同源 admission 確認題目仍在新鮮推導中 | 編排者裁決：(a) thala-store 提供 pub 判斷 `evidence_representable(&Evidence) -> bool`（規則與 0002 的 CHECK 一致）；Core（WP10）建 HarvestRecord 前先判斷，不可表示 → 結果改為 `Failed(OutputInvalid)`、不帶 evidence（M2 語意修復路徑，受重試與 budget 約束）；store 收到不可表示的 evidence → 不寫任何列、回 `InvalidData`（防呆，正常流程不會走到）；可表示但不適用者照 §7.4.4 寫 accepted=false。(b) `apply_answer_request(conn, request_id, step)`：Core 傳入新鮮 effective NextStep，store 在同一交易內自行判定 outcome（結案 → claim_closed；admit 不通過 → question_not_open；否則依 decision_for_answer 套用或不適用），呼叫端不再傳 outcome 與 decision。WP4 實作兩者並補「不存在的問題」「讀取後問題消失」「不可表示 evidence 不寫任何列」的測試。 |
| m3-wp4-r4-rulings（2026-10-11） | astra 對 WP4 第 3 輪：(a) `load_launch_pending_jobs` 被加上 `is_current=1`（編排者第 3 輪指示轉述審查意見時誤寫「限 ready 且 current」），違反 §4.4 ExitUnconfirmed (b) 與 §12.1 A「launch_pending_jobs 中的 Ready 列不論 current」——dispatch → begin_launch → supersede 後尚未 clear 時派工禁止會提前消失；(b) `request_job_cancel` 的「已存在 → no-op」與授權收緊須設 is_current=0 衝突（先 Timeout 保持 current，後 AuthorizationTightened 被 no-op 跳過，綁定相符的結果仍可 Applied） | 編排者裁決：(a) `launch_pending_jobs`＝`state='ready' AND launch_pending_seq IS NOT NULL`，**不論 current**（Launched 列保留 launch_pending_seq 但走 (a) 退出證據，不列入）；`load_launchable_jobs` 仍只取 current；更正編排者第 3 輪的誤寫。(b) 「已存在 → no-op」只指不改寫既有取消列；新 reason ≠ timeout 且 job 仍 current 時同交易設 is_current=0。WP4 補 dispatch → begin_launch → supersede → reload → reconcile（仍 ExitUnconfirmed、dispatch 為空，直到 clear_launch_pending）與 Timeout 後 AuthorizationTightened 兩案回歸測試。 |
| m3-wp4-followups（2026-10-11） | WP4 第 5 輪 Sonnet 判定 approve（2026-10-11 合併 feature/m3-core 860f3de）後留下的 minor：(1) 跨 subscription 同 model 的 quota 去重測試無鑑別力（應為 A(sub1)、B(sub2)、A(sub1) 第三次不寫）；(2) request_job_cancel 新建列的 reason 對映（ClaimRejected、StaleAttempt、AuthorizationTightened）無斷言；(3) harvest 的 result.binding attempt 不一致未測；(4) 已結案 claim 不可派工（規格外防線）與 load_jobs_by_state 的 attempt≠1 回填未測；(5) submit_claim 的 budget scope／owner、workflow kind、spec.validate() 守衛無負向測試；(6) `adopt_plan` 取最新 skill_list digest 時不排除已隔離列，最新清單被隔離時採納失敗而非回退 | 編排者裁決：(6) 採納比照 §5.4 的隔離規則——取「最新**未隔離**」的 skill_list（全部隔離 → 視同無清單，依既有錯誤處理），並補測。(1)～(6) 由下一個修改 thala-store 的工作包承擔（預定 WP10；若 WP7 先動 thala-store 則由 WP7），驗收以 Sonnet 列出的變異被殺為準；在此之前不影響 M3 其他工作包開工。 |
| m3-wp6-r1-rulings（2026-10-11） | WP6 第 1 輪 builder spec_gaps：(a) `LaunchRecord` 沒有欄位分辨 build input 是 current candidate 或 ship candidate，wrapper 只能一律填 `BuildLocationFacts.input = CurrentCandidate`；(b) 規格要求 workspace／baseline 的 git 量測以 Core UID 執行，但 `thala-git::GitCli` 沒有 UID 介面，WP6 又不能改 thala-git、不能繞過 GitCli；(c) crash-point 的 arming 需要 daemon 入口接線，不在 WP6 檔案範圍 | 編排者裁決：(a) `LaunchRecord` 增 additive 欄 `build_input: Option<BuildInputKind>`（serde default＋skip_serializing_if；舊檔缺欄 → None 視同 NoCandidate）；daemon 組 LaunchRecord 時依 job.input 填入（WP7 的 launch 路徑），WP6 的 wrapper 以它設定 `BuildLocationFacts.input`；授權 WP6 在 `crates/thala-domain/src/job.rs` 加此欄並對既有 struct literal 補 `build_input: None`（只加欄位，不改期望），pub 型別不增。(b) 不改 thala-git：UID 分離模式下由 WP6 的平台層 fork 量測子行程，子行程先 setgid／setuid 到 Core UID，再在行程內呼叫 `GitCli` 量測，結果以 pipe 回傳父行程；同 UID 模式直接在原行程量測；子行程失敗或回傳不可解析 → 量測失敗（fail-closed）。(c) WP6 只交付 crash-point hook 與 release 編譯檢查；arming 接線（daemon 讀環境或旗標、對應 `CrashPoint` 列舉）由 WP7 交付並測試。 |
| m3-wp6-r1-rulings-2（2026-10-11） | astra 對 WP6 第 1 輪的規格問題：(a) WP6 修改了 §13.3 列給 WP3 的 `platform/windows_job.rs`；(b) §6.7 為阻止重派而對「PID 被重用、新 session 子孫可能被算進舊 tree」保守判 Alive，但 `kill_tree` 會對同一集合送 signal，可能終止外來 process | 編排者裁決：(a) 授權：§6.6.3 第一備援（handle 可繼承、名稱消失輪詢、`create_named_job_object` 遇 ERROR_ALREADY_EXISTS 視為錯誤）與 probe／kill 需要的查詢 helper 屬 WP6 交付，WP6 可修改 `windows_job.rs`；WP3 的 spike 測試檔不改。(b) 證據分兩級：**阻止重派**只需「可能仍有 process」（現行保守 Alive 規則不變）；**送 signal（kill_tree、kill_by_nonce）**必須正面識別——wrapper 的 PID＋start time＋nonce 相符，且目標成員屬於該 wrapper 的 session／經 subreaper 接管的子孫（Unix）或其 Job Object 成員（Windows）；無法正面識別時不 kill，回報 `KeepForDoctor`（doctor 明示原因）。 |
| m3-store-busy-fix（2026-10-11） | WP4 合併後 feature/m3-core 的 windows-latest CI 變紅（55ae1a0、0f76fdd；Linux 綠）：dual_writer 兩個測試的 daemon 寫入者得到 SQLITE_BUSY。兩個寫入者在緊密迴圈連續提交，SQLite busy handler 輪詢且不公平，Windows sleep 粒度約 15 ms 使等待方飢餓至 5000 ms 逾時。編排者在 WP4 合併後未即時核對 CI 結果，延至 WP6 暫時分支 CI 才發現 | 編排者處置：另開修正包 m3-store-windows-busy（thala-store 的 `immediate()` 對 `BEGIN IMMEDIATE` 的 BUSY 做帶抖動的有界重試，總期限 30 秒；busy_timeout 可拉長），以既有 dual_writer 測試為 Windows 驗收，合併前以一次性分支跑 windows-latest。流程修正：每次合併並 push 後，編排者必須等待並核對該次 CI（Linux＋Windows）結果，再啟動依賴它的下一步。結果（2026-10-11）：修正包 3 輪（BEGIN IMMEDIATE 有界重試、dual_writer 消費端改閒置逾時、fixture lint 改逐元件比對路徑），一次性分支 windows-latest 與 Linux 皆綠，審查 approve 後合併。後續 minor（交下一個修改 thala-store 的包，預定 WP10，與 m3-wp4-followups 一併處理）：重試契約補測（只認 BUSY／LOCKED、busy_timeout 還原、抖動範圍）；`migrate.rs` 每次開檔的 `BEGIN IMMEDIATE` 與 `merge_queue::apply_event` 尚未走同一重試，短命 CLI 開檔與 Core／daemon 競爭時仍可能外漏 BUSY。 |
| m3-wp6-r1-rulings-3（2026-10-11） | Sonnet 對 WP6 第 1 輪彙整的規格不一致：(1) §4.3 `LaunchRecord.argv` 說 gate 命令「已套用退出碼保真前置」，§6.2.1／§6.2.2 與 `LaunchKind::Gate.command` 則是 wrapper 套前置；(2) §6.2.3「wrapper 無未回收的子行程」與 §6.6.1「tree 成員＝sid 成員」對 subreaper 接管、已另開 session 的子孫定義不同；(3) harness job 是否必須走平台 shell（實作直接 exec harness）；(4) gate runner 啟動的 cargo／python／測試產物用什麼環境（實作沿用 daemon 注入的 PATH） | 編排者裁決：(1) 前置只由 wrapper 依 `LaunchKind::Gate.command` 套用（單一來源）；gate job 的 `LaunchRecord.argv` 不使用、應為空，§4.3 文字以此為準。(2) tree 成員＝sid 成員 ∪ 經 subreaper 改掛到 wrapper（ppid＝wrapper）的子孫，**不論其 session**；wrapper 須持續回收全部子行程，兩者皆清空才可量測與寫 terminal；kill_tree／straggler 清理涵蓋同一集合（送 signal 前仍依 m3-wp6-r1-rulings-2 (b) 正面識別）。(3) 照 §6.2.1 第 5 步：harness job 也在平台 shell 內執行（argv 安全引用後放進 `bash --noprofile --norc -c '<前置>; exec "$@"' thala-job-<nonce> <argv…>`，pwsh 以等價方式），使 job 行程 argv 帶 nonce、退出碼保真一致。(4) gate runner 與 shell 路徑共用同一個 job 環境建構函式（job HOME、`.thala-bin` 連結 toolchain 的 cargo／rustc／python3／git、最小系統 PATH、THALA_JOB 等），不得沿用 daemon 的 PATH 或其他繼承值。 |
| m3-wp6-r2-rulings（2026-10-11） | astra 對 WP6 第 2 輪的規格問題：(a) m3-wp6-r1-rulings-2 (b) 要求送 signal 前以 wrapper 的 PID＋start time＋nonce 正面識別，但 Windows 的 `kill_by_nonce` 路徑（尚無 runtime.json）沒有 wrapper PID 可驗，§6.10 只寫「以確定性重建的 Job Object 名稱 `TerminateJobObject`」；(b) §12.0 禁止測試讀真實使用者設定，但 CargoTest 等 gate runner 測試需要真實 cargo／rustc，rustup proxy 會讀真實 `RUSTUP_HOME` | 編排者裁決：(a) Windows `kill_by_nonce` 的正面識別＝以 launch.json 的 instance、job、attempt、nonce 確定性重建的**完整名稱** `OpenJobObjectW` 成功並持有該 handle（Job Object 不允許 breakaway，成員只來自 wrapper 以該名稱自我 assign 及其繼承的子孫，名稱含每次 launch 唯一的 nonce；與 §6.6.2 runtime 路徑的「`IsProcessInJob` 驗 nonce 等價」同級）；之後只透過同一 handle 列舉成員與 `TerminateJobObject`，不得以前綴或部分名稱比對、不得改以 PID 終止；名稱不存在或 `ActiveProcesses == 0` → 視為已退出（交 nonce 掃描確認）；開啟失敗（存取拒絕等）或終止後在寬限內無法確認 `ActiveProcesses == 0` → `KeepForDoctor`。Unix 的 `kill_by_nonce` 仍須 PID＋start time＋cmdline 含 `--thala-nonce=<nonce>` 的正面識別。Windows `kill_tree`（有 runtime.json）照 §4.9／§6.6.2：先以 `JobObjectBasicProcessIdList` 列舉、逐一終止 wrapper 以外成員，給 wrapper 寬限讀 `cancel.json`、量測並寫 terminal，寬限後仍未退出才 `TerminateJobObject`。(b) §12.0 增唯一例外：測試行程可**唯讀**定位 Rust toolchain 一次——優先用 cargo 提供的 `CARGO` 路徑（建置期 `env!("CARGO")` 或執行期環境變數）取得實際 toolchain 目錄；只有該路徑是 rustup proxy 時，才允許以行程原環境執行一次 `rustc --print sysroot`（只讀、不寫任何檔）。定位結果只用來取得 `<sysroot>/bin` 下 cargo、rustc 的直接路徑；daemon、wrapper、gate runner、job 與其他測試子程序（crash helper、版本查詢等）一律 `env_clear()` 後明列環境，不得呼叫 rustup proxy，PATH 不得含真實 HOME 下的目錄（以斷言驗證），`CARGO_HOME`／`CARGO_TARGET_DIR` 一律在 TestRuntime 內。git、python3 以 PATH 搜尋定位屬讀取環境變數、不在禁止之列，但同樣只以直接路徑交給子程序。 |
| m3-wp6-r2-rulings-2（2026-10-11） | WP6 第 2 輪一次性分支 windows-latest 實跑：13 個測試失敗，成因含 job PATH 缺 `%SystemRoot%\System32`（job shell 找不到 `cmd`）、`.thala-bin` 連結名稱無 `.exe`、路徑比對混用 `\\?\` 前綴與 8.3 短名；另審查指出 Windows 執行檔依自身 image 路徑找 DLL 與資源（rustc 從自身目錄載入 rustc_driver DLL、Git for Windows 的 git.exe 由自身路徑定位安裝根目錄），`.thala-bin` 的 symlink、hardlink 或複本在 Windows 都可能失效（第 2 輪 C4(iv) 要求的「無 symlink 權限改用複製或 hardlink」因此撤回） | 編排者裁決：(c) **Windows job PATH**＝`DaemonConfig.toolchain_executables` 各項的 canonical 父目錄（去重、依設定順序）＋`%SystemRoot%\System32`；Windows 不使用 `.thala-bin`。daemon 載入設定與 wrapper launch 時驗證：這些目錄不得是或位於任何 `.cargo\bin` 之下，不得是 job HOME、worktree 或 skill 目錄之內；不符 → `ConfigInvalid`。Linux 維持 `.thala-bin` symlink＋`/usr/bin:/bin`（§7.4.2 F-1302-9 不變）。runner 啟動候選產物與 cargo、python 時仍以絕對路徑、不經 PATH。(d) **Windows job 環境鍵**：`env_clear()` 後只帶 PATH（依 (c)）、`SystemRoot`（取自 `DaemonConfig.inherited_env`）、`TEMP`／`TMP`（wrapper 建立的 job 私有目錄 `<job HOME>\tmp`）、固定 `PATHEXT=.COM;.EXE;.BAT;.CMD`，以及規格與設定明列的鍵（HOME／USERPROFILE、THALA_*、CARGO_TARGET_DIR、PYTHONDONTWRITEBYTECODE 等）；不得沿用 daemon 的其他環境變數。(e) **路徑比對**（產品與測試）：WorktreeExec 載入模組位置、CargoTest 產物位置、worktree／target／baseline 包含關係一律比對雙邊 `std::fs::canonicalize` 的結果（解析 8.3 短名、統一為 verbatim 長路徑），canonicalize 失敗 → 視為不在範圍內（fail-closed）；不得以原始字串、混用 `/` 與 `\` 的字串或前綴字串比對；Windows 上比對不分大小寫。測試的期望值以同一函式計算。 |
| m3-wp6-r3-rulings（2026-10-11） | WP6 第 3 輪一次性分支 windows-latest 實跑與 astra 第 3 輪：(1) job PATH 實際含 `C:\Program Files\PowerShell\7`（shell 所在目錄）且各項帶 `\\?\` 前綴，與期望不符；記錄的模組路徑一邊有前綴一邊沒有；(2) 清空環境後 `pwsh` 版本查詢失敗（PowerShell version query failed）；Windows 環境鍵不分大小寫，`Path`／`Home` 別名可覆蓋固定值；(3) 跨平台測試要求 PowerShell 保留 native 退出碼 17（實得 1）；(4) Windows `kill_tree` 在 wrapper 寬限期間把 wrapper 自己的 git 量測子程序當成殘留而回 KeepForDoctor；(5) no-fail-fast 下外部取消後仍啟動下一個產物；(6) root 模式 CI 步驟在 `bash -e` 下第一個失敗就中止，log 沒印出 | 編排者裁決：(a) **Windows 路徑形式**：比對一律雙邊 canonicalize（不分大小寫，m3-wp6-r2-rulings-2 (e) 不變）；寫進 PATH、terminal、evidence 與測試期望的路徑值，一律用去掉 verbatim 前綴的 canonical 形式（`\\?\C:\…` → `C:\…`、`\\?\UNC\srv\share\…` → `\\srv\share\…`），無法不帶前綴表示者保留原樣；產品與測試共用同一個轉換函式。(b) **Windows 最小環境**：wrapper、gate runner 與 shell 版本查詢啟動的子程序一律 `env_clear()` 後只帶 PATH（依 m3-wp6-r2-rulings-2 (c)）、`SystemRoot`、`windir`（＝SystemRoot）、`COMSPEC`（＝`%SystemRoot%\System32\cmd.exe`）、固定 `PATHEXT`、`TEMP`／`TMP`（job 私有目錄；版本查詢等無 job 的場合用 daemon state dir 下的暫存目錄）、`HOME`／`USERPROFILE`（job HOME）、`APPDATA`／`LOCALAPPDATA`（wrapper 在 job HOME 下建立的子目錄），以及規格與設定明列的鍵。Windows 上環境鍵不分大小寫：`launch.env` 與 `required_environment` 合併時以不分大小寫去重；保留鍵（上列各鍵、`CARGO_TARGET_DIR`、`THALA_*`、`PYTHONDONTWRITEBYTECODE`）不論大小寫都不得被覆蓋，違反 → `ConfigInvalid`。(c) shell 以絕對路徑啟動，其所在目錄不加入 job PATH；job 需要以名稱呼叫的工具必須列在 `toolchain_executables`。(d) **退出碼斷言**：bash 驗精確值；PowerShell 依 §6.2.2 F-X2 只驗非 0 且後續成功命令不得掩蓋失敗，測試不得在 Windows 斷言 native 精確退出碼。(e) **kill_tree 兩階段**（Unix 與 Windows 同一語意，補 §4.9）：第一階段只做一次——終止列舉當下 wrapper 以外的全部成員；第二階段等 **wrapper 行程本身**在 `kill_grace_secs` 內自行退出，期間 wrapper 新啟動的子程序（收尾量測的 git 等）不算殘留；wrapper 退出後，在有界時間（5 秒）內確認 tree 清空（Windows `ActiveProcesses == 0`；Unix session 無成員），否則終止剩餘成員並再確認；寬限到期 wrapper 仍在 → 終止全部（TerminateJobObject／TERM→KILL）並確認清空；任何一步無法確認 → `KeepForDoctor`。第一階段恰好終止了 wrapper 正在跑的量測子程序時，該量測記為失敗（sentinel，fail-closed 分類），威脅模型 A 下接受。(f) **取消與多產物**：gate runner 在啟動每個產物前與每個產物返回後檢查 `cancel.json`；一旦存在就不再啟動後續產物（不論 `--no-fail-fast`），tree 清空後仍做全量 digest 複驗。(g) **root 模式 CI 步驟**：各測試執行檔以 `cmd || status=$?` 記錄退出狀態（不得在 `bash -e` 下直接中止），一律印出 log，再判斷實跑數與狀態。 |
| m3-wp6-r4-rulings（2026-10-11） | astra 對 WP6 第 4 輪的規格衝突：m3-wp6-r3-rulings (b) 把 `THALA_*` 列為 `launch.env` 不得提供的保留鍵，但 harness 命令表的 `executable_env`（`THALA_CODEX_BIN` 等，§4.9）與 §12.0 測試契約（`THALA_*_BIN` 指向 fake harness）仍以環境變數注入執行檔；實作同時保留舊注入方式（wrapper 從 `launch.env[executable_env]` 選執行檔）與新拒收規則，使 fake harness job 一律 `ConfigInvalid` | 編排者裁決：harness 執行檔屬 daemon 端受信任設定，不經 job 環境傳遞。daemon 的 bin main 讀 `executable_env` 指定的環境變數（未設 → 命令表預設名稱）並解析成絕對路徑放進 `DaemonConfig`；daemon 組 `LaunchRecord` 時把該絕對路徑放在 `argv[0]`，`argv[1..]` 為 adapter 依 `launch_argv` 產生的參數。wrapper 只執行 `argv[0]`（不經 PATH 查找、不讀 `launch.env` 選執行檔）。`launch.env` 不得含任何 `THALA_*` 鍵（不分大小寫）；wrapper 自己設定的 `THALA_JOB`、`THALA_SKILLS_DIR` 等由 wrapper 寫入 job 環境。test-support 下 fake harness 讀的 `THALA_FAKE_*`（`THALA_FAKE_AS`、`THALA_FAKE_SCENARIO`）是唯一例外。測試改由 TestRuntime 的 `DaemonConfig`（或 bin main 的環境）注入 fake harness，經 `argv[0]` 生效。 |
| m3-wp6-r4-rulings-2（2026-10-11） | WP6 第 4 輪一次性分支 windows-latest：CargoTest fixture 在 job 環境內建置失敗 `error: linker link.exe not found`——m3-wp6-r3-rulings (b) 的最小環境缺少描述機器的系統變數，rustc 找不到 MSVC 工具；另 gate runner 內部鍵 `THALA_GATE_ARTIFACTS_PATH` 被保留鍵檢查誤擋 | 編排者裁決：(a) Windows 最小環境另自 `DaemonConfig.inherited_env` 原樣帶入描述機器（非使用者）的系統變數：`SYSTEMDRIVE`、`PROGRAMFILES`、`PROGRAMFILES(X86)`、`PROGRAMW6432`、`PROGRAMDATA`、`COMMONPROGRAMFILES`、`COMMONPROGRAMFILES(X86)`、`COMMONPROGRAMW6432`、`ALLUSERSPROFILE`、`PROCESSOR_ARCHITECTURE`、`NUMBER_OF_PROCESSORS`、`OS`（不分大小寫比對、以 daemon 環境的實際拼法帶入）；仍找不到 MSVC 工具時，把 linker 所在目錄列入 `toolchain_executables`（依 m3-wp6-r2-rulings-2 (c) 進 PATH），不得改回沿用 daemon 全部環境。(b) 保留鍵檢查只套用在外部提供的 `launch.env` 與 `required_environment`；gate runner 與 wrapper 自己設定的鍵（`THALA_GATE_ARTIFACTS_PATH`、`THALA_GATE_EVIDENCE_FD`、`THALA_JOB`、`THALA_SKILLS_DIR` 等）在驗證之後才寫入 job 環境。 |
| m3-wp6-r5-sync（2026-10-11） | WP6 第 5 輪 builder spec_gaps：(1) m3-wp6-r4-rulings 要 bin main 解析 `executable_env`，但 `src/bin/thala-daemon.rs` 不在 WP6 授權範圍（目前仍是空 main）；(2) `DaemonConfig` 型別區塊沒有放執行檔路徑的欄位 | 編排者裁決：(1) WP6 只交付解析函式與 wrapper 執行 `argv[0]` 的路徑；bin main 讀環境、組 `DaemonConfig.harness_executables` 與 daemon 組 `LaunchRecord.argv[0]` 的接線屬 WP7（launch 路徑），WP7 驗收補「bin main 依 `executable_env` 解析執行檔、`argv[0]` 為絕對路徑」的測試。(2) §4.9 `DaemonConfig` 增欄 `harness_executables: BTreeMap<HarnessKind, String>`（採 WP6 實作的形狀）。 |
| m3-wp6-r5-rulings（2026-10-11） | astra 對 WP6 第 5 輪：(1) m3-wp6-r4-rulings 的「wrapper 只執行 `argv[0]`」被實作成不經平台 shell 直接啟動 harness，與 m3-wp6-r1-rulings-3 (3)、§6.2.1、F-SH1 的 shell 契約衝突；(2) 已正面識別的子孫以含 pgrp／session 的完整身分比對，子孫事後 setsid 就被當成已退出 | 編排者裁決：(1) 兩者不矛盾，保留 shell 契約：harness job 仍以 `bash --noprofile --norc -c '<前置>; exec "$@"' thala-job-<nonce> <argv…>`（pwsh 等價）執行，`argv[0]` 是 DaemonConfig 解析出的絕對路徑，經 `exec "$@"` 啟動、不經 PATH 查找；「只執行 `argv[0]`」指被執行的程式就是 `argv[0]`，不是撤銷 shell。wrapper 驗證 `argv[0]` 與 `DaemonConfig.harness_executables` 一致時依 m3-wp6-r2-rulings-2 (e) 雙邊 canonicalize 比對（Windows 不分大小寫），不得逐字比對。F-SH1 驗 `$0`＝`thala-job-<nonce>` 與退出碼保真。(2) 已正面識別的成員之後一律以 PID＋start time 作為持續身分；pgrp、session、ppid 只用於初次判定是否屬於該 tree，之後變動不影響「仍存活」與送 signal 的判斷。 |
| m3-wp6-merge（2026-10-12） | WP6（m3-daemon-platform）合併記錄與後續項目 | 合併：builder 10 輪（Codex）＋3 次小修（Claude Haiku），astra 7 輪、Sonnet 4 次（第 1 輪 66 變異殺 19 → 第 2 輪 57 殺 23 → 第 3 輪 25 殺 22 → 合併前 15 殺 12，最後 4 個缺口補成測試）；一次性分支 CI 最終 run 38171637701：Linux 與 Windows 皆綠、root 模式 10 項全部實跑通過、平台專屬測試各 24 項。期間裁決見 m3-wp6-r1-rulings～m3-wp6-r5-rulings、m3-wp6-r5-sync。後續（不阻擋合併）：(1) bin main 讀 `executable_env` 組 `DaemonConfig.harness_executables` 與 `LaunchRecord.argv[0]` 的接線屬 WP7（m3-wp6-r5-sync）；(2) WorktreeExec 的子程序偵測：以中性名稱的 symlink 指向另一份（非執行中的）Python 直譯器時會被判為 native——屬刻意規避，依威脅模型 A 不在 M3 範圍，M4 容器內以固定 image 處理；(3) CI 的 root 步驟以 `chmod o+x "$HOME"` 讓 persona UID 執行 runner 的 rustup toolchain，production 的 toolchain 應為全域可讀安裝（WP15 出關報告記錄）。 |
| m3-wp11-r1-rulings（2026-10-12） | WP11 第 1 輪 builder spec_gap：m3-wp4-r1-rulings (b) 指定 `RuntimeStatus` 的信任模式由 monitor 自 runtime 檔組裝，但沒說有多筆 isolation 不同的 job runtime 紀錄時取哪一筆、沒有紀錄時回什麼 | 編排者裁決：`RuntimeStatusView.isolation` 是 **daemon 層級**的信任模式，取自目前 daemon 寫的 `<state_dir>/daemon-ready.json`（§6.x 啟動第 10 步：runtime instance id、daemon pid、start time、monitor endpoint、信任模式）；`daemon-ready.json` 不存在（daemon 未就緒或已優雅關閉）或無法解析 → `None`。不得從 job 的 runtime 紀錄推導或挑選（job 紀錄可能來自舊 instance 或不同授權）。tick 統計仍取自 `core-tick.json`（m3-wp4-r1-rulings (b) 不變）。 |
| m3-wp11-r1-rulings-2（2026-10-12） | astra 對 WP11 第 1 輪的規格問題：(a) `RuntimeStatusView.isolation: Option<JobIsolation>` 只有 UidSeparated／SameUidOptIn，觀察模式（§6.1.1）與 daemon-ready 缺失如何表示；(b) §11.1 每連線一個 thread，但沒有連線配額、I/O 期限、Events 頁面上限與超限回覆契約 | 編排者裁決（不改型別）：(a) 觀察模式與 daemon-ready 缺失／無效時 `isolation` 皆為 `None`，以 `runtime_instance_id` 區分——daemon-ready 缺失 → 兩者皆 `None`；觀察模式 → `runtime_instance_id` 為 `Some`、`isolation` 為 `None`；觀察模式另由 doctor 的 `UidSeparationUnavailable` 呈現。(b) monitor 容量與期限（M3 固定常數）：同時連線上限 32，超過者 accept 後立即關閉（不回覆、不新增錯誤型別；client 視為暫時不可用並在自身期限內重試）；每條連線讀取請求行的閒置期限 30 秒、寫入回覆或訂閱事件的期限 10 秒，逾時只關閉該連線並回收其 thread、fd 與 SQLite 連線；daemon 收到 shutdown 時所有連線在期限內結束。`Events` 每頁最多 1000 筆（client 給更大的 `limit` 一律截為 1000），且回覆不超過 4 MiB——組裝時累計位元組，超過就截短頁面，`next` 指向實際送出的最後一筆，不得跳號。每次查詢的資料庫部分在單一短暫的唯讀交易內組裝（watermark 與各欄位同一快照），組裝完成即結束交易，再做 transport 寫入。Unix endpoint：所在目錄由 daemon 建立為擁有者＝daemon 使用者、0700，既有目錄擁有者不符或權限寬於 0700 → 拒絕啟動並回報；socket 檔 0600。Windows Named Pipe：client 提早斷線（`ERROR_NO_DATA` 等）只丟棄該 instance、繼續接受連線；client 端遇 `ERROR_PIPE_BUSY` 以 Win32 的等待具名管道 API 在總期限（5 秒）內重試；listener 只在真正致命錯誤時結束。derived view 單列的欄位型別或轉換錯誤一律歸為該 claim 的 `ViewUnavailable`，全域查詢跳過該列。 |
| m3-wp11-r2-rulings（2026-10-12） | astra 對 WP11 第 2 輪：(a) WP11 修改了 WP3 的共用檔 `platform/windows_pipe.rs`，並把既有 client helper 改為非阻塞，改變了 WP3 round-trip 的契約；(b) 觀察模式的 doctor `UidSeparationUnavailable` 沒有來源；(c) shutdown 的驗收期限與產品 10 秒寫入期限不一致 | 編排者裁決：(a) WP11 可修改 `windows_pipe.rs`（run4 授權範圍已列），但 WP3 既有函式的行為與簽名不得改變；monitor 需要的非阻塞或帶期限版本另加新函式，WP3 spike 測試照舊通過。(b) monitor 組裝 Doctor 回覆時依 `daemon-ready.json` 判斷觀察模式（instance 為 Some、isolation 為 None），補上 `UidSeparationUnavailable`；WP13 的 doctor CLI 沿用 monitor 的結果，不另算。(c) 收到 shutdown 後 monitor 立即停止新工作：進行中的寫入（含訂閱的分頁 replay）直接取消（關閉該連線的 socket／pipe），不等待 10 秒寫入期限；所有連線在停止訊號後 2 秒內關閉並回收；測試以 5 秒為上限驗證。 |
| m3-wp11-r5-rulings（2026-10-12） | WP11 第 2～5 輪以 PIPE_NOWAIT（非阻塞具名管道）實作 Windows monitor 的讀寫期限；monitor 模組內的單元測試通過，但經完整 server 路徑的整合測試在 windows-latest 全部失敗（第 4 輪 server 啟動探測失敗、第 5 輪 client 等不到回覆而逾時），而第 1 輪的阻塞版本 Named Pipe 往返是通過的。微軟文件說明 PIPE_NOWAIT 只為相容 LAN Manager 2.0，不應用來做具名管道的非同步 I/O | 編排者裁決：Windows monitor 的 server 與 client 一律不使用 PIPE_NOWAIT（含以 Win32 API 事後切換成非阻塞模式），改用阻塞 handle（或 FILE_FLAG_OVERLAPPED 的 overlapped I/O）。m3-wp11-r1-rulings-2 與 m3-wp11-r2-rulings 的讀寫期限與 shutdown 取消，以看門狗在期限到時取消進行中的 I/O 實作（以 Win32 的 I/O 取消 API 取消該 handle 上的 I/O，或取消執行 I/O 之執行緒的同步 I/O），被取消的 I/O（ERROR_OPERATION_ABORTED）視為逾時並關閉該連線；overlapped 版本則以等待事件加期限再以 Win32 的 I/O 取消 API 取消。client 的 PIPE_BUSY 重試仍用 Win32 等待具名管道 API。WP3 既有函式不變。整合測試的 server 需記錄每條連線的步驟（accept、讀到的位元組、寫出的位元組、取消原因），測試失敗時印出，讓 CI 可直接判讀。 |
| m3-wp9-r1-rulings（2026-10-12） | WP9 第 1 輪 builder 與 astra 的規格問題：(a) wrapper 仍用 WP6 的私有執行後重算（套用排除清單、Windows 以 `.exe` 推定執行位），與 §9.4 不符，但 §13.3 的 WP9 檔案範圍不含 wrapper，F-S11 卻要求 InputMutation；(b) §9.4 要求執行後擁有者不符也記為不等，但量測入口沒有預期擁有者，兩種 isolation 與 Windows 的驗收未定 | 編排者裁決：(a) 授權 WP9 修改 `crates/thala-daemon/src/wrapper.rs` 中執行後重算（skills_after）的那一段，改呼叫 `skills.rs` 的單一實作（不套用排除清單、執行位只在 Linux 進 digest、內部 symlink 一律判不等），刪除 wrapper 的私有實作；補 wrapper 層實跑測試（掛載的 skill 被改 → InputMutation；新增 `.pyc` → 不等；Windows 上未修改的 `.exe` → 相等）。掃描時機、materialization 與憑證複製的 launch 接線仍屬 WP7。(b) 擁有者檢查：UID 分離模式下，掛載檔的預期擁有者＝執行 materialization 的 daemon 身分（root），由 materialization 記錄後傳給執行後重算，任何檔案擁有者不符 → 不等（InputMutation）；同 UID 模式與 Windows 不做擁有者檢查（同 UID 無法區分、Windows 擁有權語意不同；威脅模型 A 下接受），只比內容、路徑與（Linux）執行位，測試註明此限制。 |
| m3-wp9-r2-rulings（2026-10-12） | WP9 第 2 輪 builder：§9.2 規定 frontmatter 的值為 YAML 單行字串，但 E8 要登記的既有安裝中，preflight-ci 與 typesafe-ai 的 `description` 使用 YAML 折疊區塊字串（`>-`），照規則會判 Invalid，與 E8「七項皆 Valid」直接衝突 | 編排者裁決：§9.2 放寬為——`name` 與 `description` 接受 YAML 單行純量（含引號字串）以及區塊純量（折疊 `>`、`>-`、`>+`，字面 `|`、`|-`、`|+`），依 YAML 語意解析（折疊把換行轉為空白、chomping 依指示處理、引號外的 `#` 註解去除），結果必須是非空字串；flow 集合、anchor／alias、tag、多文件與其他非字串值仍判 Invalid。理由：owner 裁決 E8 為「登記既有安裝」，第三方安裝（typesafe-ai 等）的寫法無法要求修改，且區塊字串是 skill 生態的常見寫法。digest 範圍不受影響（仍以檔案 bytes 計算）。 |
| m3-wp9-r3-rulings（2026-10-12） | astra 對 WP9 第 2 輪：(1) m3-wp9-r1-rulings (b) 要 materialization 記錄預期擁有者再傳給重算，實作改為重算時重讀 mount 的擁有者當基準；(2) frontmatter 邊界用 trim 判定，區塊字串內縮排的 `---` 被當成結尾，正文中的 YAML 範例被誤判為第二份 manifest；§9.2 文字仍寫「只解析單行」；(3) WP9 新增的 root 模式擁有者測試沒有接入 CI 的 root 步驟 | 編排者裁決：(a) UID 分離模式下 skill 掛載一律由 root daemon materialize，執行後重算的預期擁有者固定為 uid 0，逐檔比對擁有者 uid；不另外傳遞或重讀基準（同 UID 模式與 Windows 照 m3-wp9-r1-rulings (b) 不檢查）。(b) frontmatter＝檔案第一行恰為 `---`（無前置空白）起，到下一個「位於行首、整行恰為 `---`」的行為止；區塊字串內容因有縮排不會被誤判。只解析這一段，Markdown 正文永遠不當 YAML 解析，「拒絕多文件」只適用於 frontmatter 段內。plain scalar 依 YAML 1.2 嚴格判定：鍵與值以 `: ` 分隔（`name:alpha` 不是映射，判 Invalid），plain 值不得含 `: `、不得以 `:` 結尾、不得以 YAML 指示字元開頭（`- ? : , [ ] { } # & * ! | > ' " % @ \``），違反者判 Invalid。§9.2 的單行規則以 m3-wp9-r2-rulings 與本列為準。(c) 授權 WP9 修改 `.github/workflows/tests.yml` 的 root 模式步驟，加入 skills 測試執行檔的列舉、執行與實跑數比對。 |
| m3-wp12a-r1-rulings（2026-10-12） | WP12a 第 1 輪 builder spec_gaps：(a) 連續三次 `worktree add` 失敗後停止，未定義計數是否跨 daemon 重啟延續；(b) gitlink 造成 baseline fail-closed 時要轉的 doctor 種類未指定 | 編排者裁決：(a) M3 的連續失敗計數放在 daemon 程序內，重啟歸零（重啟由 supervisor 控制、次數有限；每次失敗仍寫 doctor `WorktreeAddFailed`），不新增持久化欄位。(b) 沿用 `WorktreeAddFailed`，detail 註明「tracked tree 含 gitlink，M3 不支援（m3-wp5-r1-rulings (a)）」；由寫 `baseline.json` 的 WP12a 建立流程轉 doctor，不新增 doctor 種類。 |
| m3-wp12a-r1-rulings-2（2026-10-12） | astra 對 WP12a 第 1 輪的規格問題：(a) §13.3 把未登記目錄 fixture 列在 WP12a、完整孤兒盤點與隔離列在 WP12b，建立入口遇到碰撞時的責任未劃清；(b) §6.2／§7.4.2 說 daemon 寫 baseline，§6.9 卻說只由 root wrapper 寫；(c) `worktree add` 經 GitCli 無期限等待，合法外部 filter 卡住會阻塞建立流程 | 編排者裁決：(a) WP12a 處理自己建立入口遇到的碰撞：寫新 intent 之前，目標位置若已存在（一般目錄或已登記於 git 的 worktree）且無法證明屬於同一 job attempt 的既有 intent（K2 補完只認自己的 intent），一律依 §10.3 隔離、不接管、不 chown、不寫 Created；daemon 啟動時的完整孤兒盤點、證據持久化與清理屬 WP12b。(b) `baseline.json` 由 daemon（root）在 WP12a 建立 worktree 時以 root:core 0640 原子寫入（暫存檔先設好擁有者與權限再 rename）；wrapper 只讀（以 Core UID 量測）；§6.9 的「只由 root wrapper 寫」指 runtime 信封檔（launch／runtime／terminal 等），不含 baseline。(c) 授權 WP12a 在 `crates/thala-git/src/cli.rs` 以 additive 方式新增帶期限的 git 執行入口（既有 API 與 M2 測試不變），`worktree add` 改用它，預設期限 600 秒（M3 常數）：Unix 讓 git 在自己的行程群組啟動，逾時對整個群組 SIGKILL 並回收；Windows 逾時終止 git 本身（filter 子程序可能殘留，列為已知限制，M4 容器處理）；逾時算一次 add 失敗（計入連續三次、寫 doctor `WorktreeAddFailed`）。 |
| m3-wp12a-merge（2026-10-12） | WP12a（m3-worktree-create）合併記錄與後續項目 | 合併：builder 3 輪（Codex）＋1 次小修（Claude Haiku），astra 3 輪（第 3 輪無意見），Sonnet 合併前驗證 15 個變異殺 9，找到 1 項 major——回傳的 checkout baseline digest 用 raw_bytes_digest(JSON bytes)，與 WP6 消費端的 `Digest::of(&Vec<TrackedFileBaseline>)` 不一致（WP7 接線後所有 build id 綁定會失敗），已改為 `Digest::of(&baseline)` 並加 WP6 公式重算的回歸測試。一次性分支 CI 最終 run 38186192774：Linux 與 Windows 皆綠、root 模式 12 項實跑通過。後續（不阻擋合併）：(1) worktree add 的 600 秒期限是不可注入的常數，逾時計入失敗只有結構保證、沒有測試；(2) K2 完整性中 index.lock、index tree ≠ HEAD tree、stage ≠ 0 三項沒有 fixture；(3) thala-git 期限入口的群組終止依賴外部 kill 執行檔，找不到時退化為只終止 git（M4 容器確認存在）。WP12b（清理）與 WP7（launch 接線）使用本包時一併補測。 |
| m3-wp8-r1-rulings（2026-10-12） | WP8 第 1 輪 builder spec_gaps：(1) 編排者查明證據顯示 `codex exec --json` 的 stdout 沒有任何 model 欄位，依 §7.5 C5 與 §7.4.1 第 9 列，codex 的每個看似成功的結果都會判 `Failed(ContractViolation)`，codex 等於不可用；(2) `AgentPort::collect` 拿不到 `HarnessCommandTable`，adapter 無法依表的 `identity_pointer`、`model_aliases`、marker 解析，`discover` 也只能回 `DiscoveryRecord`；(3) 多數 fixture 的整合半邊（daemon 啟動、到期重新盤點、launch 前重讀、doctor、status／refresh）不在 WP8 | 編排者裁決（codex 一項為對 C5 的放寬，於出關報告標示供 owner 覆核）：(a) **codex 身分來源**：以 stdout 原生協定事件 `thread.started.thread_id` 連結 harness 自行寫入的 rollout 檔——job HOME 下 `CODEX_HOME`（預設 `<job HOME>/.codex`）的 `sessions/YYYY/MM/DD/rollout-*-<thread_id>.jsonl`，observed model＝該檔所有 `turn_context` 紀錄的 `payload.model`（必須全部一致）；缺 thread id、找不到或找到多個對應檔、model 不一致、讀取失敗 → `None`（照 §7.4.1 第 9 列 ContractViolation）。命令表 `identity_pointer` 以字串記錄此規則（例 `codex-rollout:turn_context.model`）。理由：rollout 檔由 harness 寫入、不是 LLM 的語意輸出，且以 stdout 原生 id 綁定；LLM 刻意改寫自身 session 檔屬刻意規避，依威脅模型 A 不在 M3 範圍；payload 自報 model 仍一律忽略。(b) **claude 身分來源**：launch 改用 `--output-format stream-json --verbose`，observed model＝主迴圈 `assistant` 事件（無 `parent_tool_use_id`）的 `message.model`，全部一致才採用，否則 `None`；`system/init.model` 只作設定值對照。(c) adapter 以自身的 `HarnessCommandTable` 建構（`agents::adapter_for` 改為收命令表），`AgentPort` trait 簽名不變；F-Z2 的「拒絕」以 `CommandRunPort` 拒跑表外命令、`DiscoveryRecord` 對應欄記為未知表達，不新增錯誤型別。(d) WP8 驗收＝adapter、命令表、discovery 決策與 merge 的函式層測試；daemon 啟動／到期排程／launch 前重讀／doctor／status／refresh 的整合半邊屬 WP7、WP10、WP13，各自驗收時補上。 |
| m3-wp8-r1-rulings-2（2026-10-12） | astra 對 WP8 第 1 輪：§8.2 的 discovery 子程序環境只寫「PATH、（Windows）SystemRoot／TEMP、設定檔明列的鍵；HOME 取 credential_source_home」，WP6 期間的 Windows 最小環境裁決沒有明確涵蓋 discovery；另編排者核對發現 npm 安裝的 codex／claude 是 `#!/usr/bin/env node` 腳本（Windows 為 `.cmd` shim），清空環境後 PATH 找不到 node 就無法啟動 | 編排者裁決：(a) **discovery 子程序環境**（兩平台）：`env_clear()` 後 PATH＝`DaemonConfig.toolchain_executables` 各項的 canonical 父目錄（去重、依設定順序，驗證規則同 m3-wp6-r2-rulings-2 (c)）＋系統目錄（Linux `/usr/bin:/bin`；Windows `%SystemRoot%\System32`）；`HOME`／`USERPROFILE`＝`credential_source_home`（讀登入狀態用）；Windows 另帶 m3-wp6-r3-rulings (b) 與 m3-wp6-r4-rulings-2 (a) 的最小環境鍵，其中 `TEMP`／`TMP` 用 daemon state dir 下的暫存目錄、`APPDATA`／`LOCALAPPDATA` 取 `credential_source_home` 下的漫遊與本機應用程式資料目錄（Windows 慣例的 Roaming／Local 子目錄）；再加設定檔明列的鍵。(b) **直譯器 shim**：harness 執行檔若是直譯器 shim（npm 安裝的 node 腳本、Windows `.cmd`），其直譯器（例 `node`）必須列在 `toolchain_executables`——job 的 `.thala-bin`（Linux）與 PATH 父目錄（Windows）因此含有它；未列而啟動失敗時，discovery 記 `cli_present=false` 並寫 doctor（detail 指出缺少的直譯器），不得改回沿用 daemon 的 PATH。WP7 的 launch 路徑同樣適用。 |
| m3-wp8-r2-rulings（2026-10-12） | astra 對 WP8 第 2 輪的規格問題：(1) codex-cli 0.161.0 的 `login status` 已登入時訊息在 stderr、exit 0，未登入為 stderr `Not logged in`、exit 1；§8.2 規定非零退出一律 Unknown，F-A6 卻要識別 LoggedOut（編排者的查明證據當初合併兩個通道擷取，未區分 stdout／stderr，予以更正）；(2) 免費命令白名單收窄為封閉集合；(3) claude 主迴圈的 `parent_tool_use_id` 原生為 `null`；(4) collector 只收到三個檔案路徑，無法取得 job 的 `CODEX_HOME`；(5) rollout 沿用 4 MiB 整檔上限，長 session 會讀不進來 | 編排者裁決：(a) **login status 例外**：adapter 同時讀 stdout 與 stderr；codex——exit 0 且輸出含 `Logged in` → LoggedIn，exit 1 且輸出含 `Not logged in` → LoggedOut，其他（含其他非零退出）→ Unknown；claude——`auth status` 的 JSON `loggedIn` 布林決定，解析失敗 → Unknown。這是 §8.2「非零一律 Unknown」對已查明退出碼與精確訊息的例外，只適用於列出的組合。(b) M3 的免費命令是封閉集合（各 harness 已查明的 version／login status 與 agy 的 models），新增免費命令必須同步修改程式、查明證據與測試，不能只改資料。(c) claude「主迴圈」＝`parent_tool_use_id` 欄位不存在**或為 null**。(d) codex 的 `CODEX_HOME` 取自同一 runtime 目錄中 daemon 寫入的 `launch.json`（受信任資料）的 `LaunchRecord.env`；未設 → `<job HOME>/.codex`；不得讀 daemon 自身環境。(e) rollout 以逐行串流解析，只解析 `turn_context` 紀錄，不設整檔大小上限；單行上限 16 MiB，超過即視為無法判定（None）。 |
| m3-wp8-r3-rulings（2026-10-12） | astra 對 WP8 第 3 輪：(1) m3-wp8-r2-rulings (b) 把「agy 的 models」列入免費封閉集合，與 §8.2「不使用 agy models」、§8.7「model 清單來自命令表宣告」矛盾；(2) Windows 的 discovery 子程序先 spawn 再加入 Job Object，子孫可能在加入前逸出；(3) stdout 仍受 4 MiB 整檔上限 | 編排者裁決：(a) **更正 m3-wp8-r2-rulings (b)**：agy 的免費命令只有 version，不含 models；§8.2、§8.7 不變（目前實作拒絕 agy models 是正確的）。(b) Windows discovery 子程序須在開始執行前就屬於 Job Object：以 CREATE_SUSPENDED 建立、加入 Job Object 後才 ResumeThread（或以 PROC_THREAD_ATTRIBUTE_JOB_LIST 直接在 Job 內建立）；unsafe 只放在 `platform/windows*.rs`。(c) harness stdout（codex 的 thread.started、claude 的 stream-json）與 rollout 一樣逐行串流解析，不設整檔大小上限，單行上限 16 MiB；超過單行上限才視為無法判定。 |
| m3-wp11-r6-rulings（2026-10-12） | Sonnet 對 WP11 合併前驗證：(1) root 模式下 endpoint 目錄擁有者檢查（m3-wp11-r1-rulings-2 要求擁有者＝daemon 使用者）與 §6.9.1「state dir 0700 由 Core UID 擁有」衝突，WP12 以 root 啟動時 monitor 會拒絕啟動，root 建立的 0600 socket 也讓 Core UID 的 CLI 連不上（§10.7.1）；(2) `daemon-ready.json` 的欄位名稱與觀察模式表示只有讀端定義；(3) TickSlow 判定：B-CAP 寫「tick > 5 s」、§7.1 第 11 步寫「連續 3 次」，`TickStatsView` 沒有連續計數；(4) §11.3 超長行與壞 JSON 的連線處置未定 | 編排者裁決：(a) Unix endpoint 目錄的預期擁有者：daemon `geteuid()==0` 且 `core_uid` 為 Some → `core_uid` 的 uid；否則＝`geteuid()`。目錄權限檢查不變（不得有 group／other 位元）。bind 後 root 模式先把 socket chown 成 `core_uid` 的 (uid, gid) 再設 0600，其他模式設 0600。monitor 的 serve 入口增加預期擁有者參數，production 由 bin main 傳 `DaemonConfig.core_uid`（WP7 的 `src/bin/thala-daemon.rs` 接線）。Windows 不變。授權 WP11 在 `.github/workflows/tests.yml` 的 root 模式步驟加入 monitor 測試執行檔的列舉、執行與實跑數比對（同 m3-wp9-r3-rulings (c)）。(b) `daemon-ready.json` 寫端（WP7 的 bin main，§6.1.1 第 10 步）欄位固定：`runtime_instance_id`（字串）、`daemon_pid`（整數）、`daemon_start_unix`（整數）、`monitor_endpoint`（字串）、`isolation`（`"uid_separated"`／`"same_uid_opt_in"`；觀察模式寫 `null`，不得寫 `"observe"`）。讀端維持嚴格解析並忽略未知欄位；WP7 的 F-SD2 須用 monitor 讀端解析自己寫出的檔案做 round trip。(c) TickSlow 以 §7.1 第 11 步為準：`TickStatsView` 增加 `slow_tick_streak: u32`（`#[serde(default)]`，additive）＝連續耗時 > 5 s 的 tick 數，tick ≤ 5 s 歸零，由 Core tick 寫入（寫端屬 WP10 的 `core_loop.rs`）；monitor 的 Doctor 只在 `slow_tick_streak >= 3` 時回 TickSlow。授權 WP11 修改 thala-domain `projection.rs` 的 `TickStatsView` 加此欄位並同步既有建構處。(d) §11.3 framing 錯誤：單行超過 4 MiB → 回 `Malformed` 後關閉該連線（framing 無法可靠重新同步）；讀到完整一行但 JSON 不合法或不是 `MonitorRequest` → 回 `Malformed`，連線保持可用。 |
| m3-wp9-r4-rulings（2026-10-12） | astra 對 WP9 收尾審查：plain scalar 的冒號後接 Tab（例如 `useful:` 加 Tab 再加 `text`）仍判 Valid | 編排者補充 m3-wp9-r3-rulings (b)：「冒號後接空白」的空白包含空格與 Tab。鍵與值的分隔接受冒號加空格或冒號加 Tab；plain 值內出現冒號加空格或冒號加 Tab 一律判 Invalid。 |
| m3-wp8-r4-rulings（2026-10-12） | Sonnet 對 WP8 合併前驗證的附帶觀察：真實 adapter 把 `{prompt}` 展開成 prompt 檔的內容放進 argv，fake adapter 則展開成路徑。Windows 上 npm 安裝的 codex／claude 是 `.cmd` shim，須經 cmd.exe（命令列上限 8191 字元，WP8 對 shim 也拒絕 cmd.exe 特殊字元），一般 prompt 必含括號、引號、百分號等字元或超過長度；Linux 單一參數上限 128 KiB；§8.2 沒有定 `{prompt}` 的展開內容 | 編排者裁決：(a) prompt 一律經 harness 的 stdin 交付，不放進 argv：wrapper 以唯讀方式開啟 `<runtime_dir>/prompt.md` 作為 harness 程序的 stdin（取代目前的空 stdin）；UID 分離模式由 root wrapper 開檔、job 繼承該 handle，job UID 不需要 runtime 目錄的讀權限。依已安裝 CLI 的 help：codex `exec` 的 PROMPT 給 `-` 時從 stdin 讀；claude `-p` 未給 prompt 參數時讀 stdin。出貨表改為 codex `["exec", "--json", "-m", "{model}", "--skip-git-repo-check", "-"]`、claude `["-p", "--model", "{model}", "--output-format", "stream-json", "--verbose"]`；agy 不派工，表不變。(b) `{prompt}` 佔位符展開為 prompt 檔的絕對路徑（不讀內容）；`dispatch_enabled` 為 true 的出貨表不得含 `{prompt}`，§8.2 載入時的靜態檢查與 F-Z3 加入此條。(c) 分工：WP8 改兩張出貨表、`{prompt}` 的展開語意、靜態檢查與對應測試；WP7 把 wrapper 的 harness stdin 改為 prompt 檔（授權修改 `wrapper.rs` 的 stdin 設定）、fake harness 追加記錄 stdin 位元組的 scenario 鍵，並以端到端測試斷言 harness 從 stdin 收到 prompt 全文、argv 不含 prompt 內容。 |
| m3-wp9-r5-rulings（2026-10-12） | Sonnet 對 WP9 合併前驗證（approve，15 個變異全殺）的 minor：(1) 未知鍵底下的巢狀區塊（例如 metadata 子映射）讓整個 skill 判為無法讀取，實機 canonical store 115 個 entry 有 6 個因此 Invalid（E8 登記的 9 個皆 Valid）；(2) 非字串純量規則沒有測試，`infinity`／`nan` 這類不帶點的字被當成數值；(3) 清理半成品掛載目錄時先刪子項才改回可寫，非 root 時清不掉；(4) skills 測試每次執行在系統暫存區留下唯讀暫存樹 | 編排者裁決：(a) frontmatter 只嚴格解析 name 與 description（含 m3-wp9-r2-rulings 的區塊字串）；其他頂層鍵的值——同一行的值與其後縮排的續行（巢狀映射、序列、區塊字串、flow 集合）——一律略過、不解析也不驗證。已知限制：未知鍵的 YAML 若本身不合法，harness 可能無法載入而 thala 判 Valid，由 §9.6 的使用回報發現（威脅模型 A，skill 由 operator 控制）。(b) 非字串純量依 YAML 1.2 core schema：`true`／`false`／`null`／`~`／整數／浮點數／`.inf`／`.nan`（含正負號與大小寫變體）判 Invalid；不帶點的 `infinity`、`nan` 與 `yes`、`no` 是字串。補表驅動測試。(c) 清理時先把目錄改回可寫再刪子項，補多個 skill 部分失敗的測試（非 root 也不得留下掛載目錄）。(d) skills 測試在結束時把唯讀樹改回可寫，暫存目錄能被正常刪除；只改 WP9 的測試檔與 `tests/common/skills.rs`，不改 WP6 的 TestRuntime。 |
| m3-wp8-merge（2026-10-12） | WP8（m3-agent-discovery）合併記錄與後續項目 | 合併：builder 6 輪（Codex）＋1 次小修（Claude Haiku：Windows cmd.exe 路徑只用反斜線、argv[0] 一律加引號——cmd.exe 把未加引號的 `System32/cmd.exe` 中的 `/cmd.exe` 當成 `/c` 開關，實際執行 md.exe），astra 5 輪（第 5 輪無意見），Sonnet 合併前驗證 15 個變異殺 9（3 項 major 皆為測試鑑別力）→ 第 6 輪後聚焦複驗 8 個變異全殺。一次性分支 CI 最終 run 38195771069：Linux 與 Windows 皆綠。期間裁決見 m3-wp8-r1-rulings～m3-wp8-r4-rulings。後續（不阻擋合併）：(1) 出貨表已改為 prompt 經 stdin（m3-wp8-r4-rulings），WP7 把 wrapper 的 harness stdin 接到 prompt 檔之前不可真實派工；(2) codex 的 identity 來源採 rollout（m3-wp8-r1-rulings (a)）是 C5 的放寬，待 owner 確認；(3) 三個 harness 額度用盡時的實際 stderr marker 仍待 dogfood 前補齊（§14.5）；(4) 測試缺口（minor）：`{prompt}` 展開的相對路徑拒絕沒有負向測試、檔案存在時仍展開為路徑沒有測試；免費命令候選清單缺 `--version` 套到其他命令種類；(5) WP7 接線 discovery 時一律傳 `DaemonConfig` 的同一個 concurrency 值。 |
| m3-pt-flake-fix（2026-10-12） | feature 與各包一次性分支的 Windows CI 偶發 `windows_s11_2_terminate_job_object_clears_child_tree` 失敗：孫程序未出現在 Job 成員清單 | 查明：測試的孫程序 `cmd /c ping -t 127.0.0.1` 在 windows-latest 上 300 ms 內就以 exit 1 結束（三次嘗試皆同；改用 -NoNewWindow 也一樣），舊測試只在輪詢剛好早於它結束時通過——偶發的真正原因，不是 Job Object 漏收。修正（測試檔限定）：孫程序改為 sleep 中的 PowerShell；紀錄 alive／exited，提早結束換新 job 重試（最多 3 次），存活卻不在 job 仍立即失敗。一次性分支 CI run 38196120282：Linux 與 Windows 皆綠。 |
| m3-wp9-merge（2026-10-12） | WP9（m3-skill-scan）合併記錄與後續項目 | 合併：builder 4 輪（Codex）＋2 次小修（Claude Haiku：冒號加 Tab、m3-wp9-r5-rulings 四項），astra 3 輪（第 3 輪只剩冒號加 Tab），Sonnet 合併前驗證 15 個變異全殺（approve，minor 依 m3-wp9-r5-rulings 修正）。與 WP8 合併後的一次性分支 CI run 38197388981：Linux 與 Windows 皆綠；CI root 步驟實跑 13 項（含 UID 分離模式擁有者檢查）。期間裁決見 m3-wp9-r1-rulings～m3-wp9-r5-rulings。後續（不阻擋合併）：(1) E8 第 4 項 Thala usage 依交付順序在 WP13 之後（§9.7）；(2) 已知限制：plain 值以 `-`、`?`、`:` 開頭一律判 Invalid（比 YAML 1.2 嚴格，屬保守誤拒）；未知鍵的值不驗證（m3-wp9-r5-rulings (a)）；區塊字串標頭後接 Tab 再接註解判 Invalid；(3) WP7 的 launch 接線使用本包的掃描、materialization 與憑證複製（m3-wp9-r1-rulings (a)）。 |
| m3-wp11-merge（2026-10-12） | WP11（m3-monitor-transport）合併記錄與後續項目 | 合併：builder 7 輪（Codex；Codex 沙箱不能建 Unix socket，transport 測試由編排者本機與 CI 實跑）＋多次 Claude Haiku 小修（寫入期限前勿讀取的測試競態、節流測試改注入 2 秒間隔、oversized 行改用長閒置期限的獨立 server 鑑別關線、lchown），astra 4 輪（第 4 輪無意見），Sonnet 合併前驗證 15 個變異殺 10（1 項 major：shutdown 取消寫入的測試沒有鑑別力）→ 聚焦複驗 10 個殺 9（4 MiB 上限被閒置期限掩蓋）→ 已補成鑑別測試。與 WP8、WP9 合併後的一次性分支 CI run 38199019794：Linux 與 Windows 皆綠，root 模式 17 項實跑通過（含 core_uid 擁有的 endpoint 目錄與 socket）。期間裁決見 m3-wp11-r1-rulings～m3-wp11-r6-rulings。後續（不阻擋合併）：(1) WP7 的 bin main 呼叫 monitor serve 時傳 `DaemonConfig.core_uid`，並依 m3-wp11-r6-rulings (b) 寫 `daemon-ready.json`；(2) WP10 的 core_loop 寫 `TickStatsView.slow_tick_streak`；(3) Unix endpoint 的權限設定仍會跟隨 symlink（目前由 0700 父目錄保護，M4 強化）；(4) subscribe 的輪詢睡眠不能被 stop 中斷，關閉時最多多等一個輪詢間隔（production 200 ms）；(5) WP10 交付清單也列 `tests/c6.rs`，本包已建立該檔，WP10 只能追加。 |
| m3-wp7-r1-rulings（2026-10-12） | WP7 第 1 輪：(1) wrapper 依 m3-wp8-r4-rulings 一律開啟 `<runtime_dir>/prompt.md` 作 harness 的 stdin，沒有此檔的既有 test-support fixture（envelope、exit fidelity、process tree 等）全部失敗；gate job 沒有 prompt；(2) daemon 啟動時 monitor 因 state dir 權限為 0755（TestRuntime 以預設 umask 建立）依 m3-wp11-r1-rulings-2 拒絕 endpoint 目錄，daemon 只回報「endpoint 沒有就緒」而未帶出原因 | 編排者裁決：(a) 只有 harness job（LaunchRecord 有 harness 與 model）才以 prompt 檔作 stdin；harness job 的 prompt 檔不存在 → wrapper 不啟動 harness，寫失敗的 terminal（不得以空 stdin 啟動，避免空 prompt 的付費呼叫）；gate 等其他 job 的 stdin 為空。launch 準備必寫 prompt 檔（WP7 以測試斷言）；既有 fixture 的 LaunchRecord helper 為 harness job 同時寫 prompt 檔（只加檔案，不改期望）。(b) daemon 啟動時確保 state dir 為 0700：不存在 → 以 0700 建立；已存在但有 group／other 位元 → 拒絕啟動，stderr 寫明路徑與權限（不自動放寬或收緊；root 模式的擁有者另依 B-2 與 m3-wp11-r6-rulings (a)）。monitor serve 啟動失敗時 daemon 必須把 serve 回傳的錯誤原樣帶進 stderr 與退出碼。授權 WP7 修改 TestRuntime 建立 state dir 時的權限為 0700（Unix；只改建立權限，不改期望）。 |
| m3-wp7-r2-rulings（2026-10-12） | WP7 第 2 輪 builder 的 spec_gaps：(1) `prompt.md` 的組成與段落順序沒有規格；(2) daemon 偵測到的狀況（F-L14 等的 `JobUndetermined`、WP12a 回傳的 `WorktreeAddFailed`）目前只在記憶體或 stderr，monitor 的 Doctor 只從 store 已持久化的表格推導，沒有讀取來源 | 編排者裁決：(a) `prompt.md` 為 UTF-8 Markdown，段落依序固定為 `# Required skills`（列出該 stage 的 required skill 名稱並要求載入，§9.6、L842；沒有則寫「無」）、`# Goal`、`# Scope`、`# Constraints`、`# Acceptance criteria`、`# Stage`（persona 與 stage 指示）、`# Output`（把結果寫到 payload 檔，路徑同 `{payload}` 佔位符）；WP7 以 fixture 斷言段落齊全、順序正確、required skills 恰為該 stage 的清單。措辭屬 dogfood 前補強項（§14.5）。(b) daemon 每輪原子改寫 `<state_dir>/daemon-doctor.json`：目前仍成立的 daemon 偵測狀況快照（`DoctorEntry` 的 JSON 陣列；狀況解除即不再列出；非 authority，比照 `core-tick.json`）。monitor 的 Doctor 讀取並附加其項目（檔案缺漏或無法解析 → 不附加、不影響其他項目）。授權 WP7 在 `monitor/server.rs` 的 Doctor 附加檔案資訊處加入此讀取並補測。(c) 範圍更正：F-L12 需要 Ready job 的恢復搬移，與 Ready job rediscovery 同輪實作（第 2 輪 findings 的範圍描述互相矛盾，以本列為準）。 |
| m3-wp7-r3-rulings（2026-10-12） | WP7 第 3 輪：F-L13～F-L15 規定的實際期限（runtime.json 逾時 10 秒、wrapper 延遲 15 秒）讓測試只能以注入的恢復狀態代替真實逾時路徑，或每項等待十幾秒 | 編排者裁決：launch 的 runtime.json 逾時、Core 重啟 backoff 與 daemon 迴圈間隔等期限集中成一組限制值，只在 test-support 下可注入短值；production 值以常數測試釘住。F-L13 的「wrapper 延遲寫 runtime.json 跨越逾時」、F-L14、F-L15 以等比例縮短的注入值，從真實逾時路徑驗證（例如逾時 1 秒、延遲 1.5 秒）；測試不得依賴絕對時間門檻造成偶發（m3-wp11 的教訓：以注入值拉大鑑別差距）。 |
| m3-wp7-r4-rulings（2026-10-12） | WP7 第 4 輪 builder 的缺口：(1) F-SD1 需要註冊 SIGTERM／SIGINT 與 Windows Ctrl 事件，但 unsafe 只允許在 `src/platform/{unix,windows}*.rs`（B-6），本包未獲授權修改平台檔；(2) WP12a 的 worktree add 600 秒期限不可注入，launch 層無法實測逾時恢復；(3) F-RI4 未模擬時鐘調整 | 編排者裁決：(a) 授權 WP7 在 `src/platform/unix.rs` 與 `src/platform/windows.rs` additive 加入訊號處理：Linux 以 sigaction 設旗標（或 self-pipe）讓 daemon 迴圈輪詢，Windows 以 `SetConsoleCtrlHandler` 設同一旗標；既有平台函式不變，`unsafe` 與 SAFETY 註解依 §2.2；F-SD1 依 §6.1.2 驗證（第二次訊號立即退出、不殺 job、刪 ready 檔）。(b) launch 層以注入 worktree add 失敗驗證處理（任何原因都進 doctor `WorktreeAddFailed`、job 維持 Ready、不 spawn）；逾時本身由 WP12a 的期限測試涵蓋，不要求把 600 秒改為可注入。(c) Windows 的 runtime epoch 讀 registry 的 BootId（每次開機遞增的 DWORD，與牆鐘無關），F-RI4 以同次開機多次讀值相等並斷言來源為 BootId 驗證；CI 不模擬時鐘調整。 |
| m3-flake-fix-2（2026-10-12） | 本機整套 test-support 偶發失敗：process_tree 的 `linux_s11_2_tracked_descendant_session_change_does_not_escape_reaping`（「survived after changing session」或 ParseIntError）、skills 的 `linux_s9_4_materialized_script_keeps_executable_bit_and_runs`（ETXTBSY） | 查明（測試檔限定修正）：(1) 測試以 process start time 判定存活，把 kill 後尚未被收養者回收的 zombie 誤判為存活（production 的 identity 讀取本已把 zombie 視為不存在）——改為 zombie 視為已退出，同型的 `linux_s11_2_kill_tree_reaps_setsid_descendant_after_wrapper_exits` 一併修正；(2) ready 檔非原子寫入會讀到空檔——改為原子發佈並等內容可解析；(3) 並行 fork 繼承尚未關閉的可寫 fd 使 exec 回 ETXTBSY（獨立重現約 2%）——只對 ETXTBSY 有限次退避重試（暫存檔加 rename 無效，fd 指向同一 inode）。一次性分支 CI run 38225528465：Linux 與 Windows 皆綠。 |
| m3-wp7-r5-rulings（2026-10-12） | astra 對 WP7 第 1 輪：(1) daemon.lock 以內容判活，create_new 後尚未寫入時可被第二個 daemon 誤判已死而刪除；Core spawn 後、identity 落盤前 crash，重啟會再 spawn 第二個 Core；(2) §6.7.1「連續 10 次在 30 s 內死亡」若為滑動窗口，與 1、2、4… 秒 backoff 並存時永遠達不到第十次；(3) §6.8 與 store 閘門只涵蓋 Launched，但表 6-2 第 5、7 列要求 Ready 的 Alive／Unreadable 也阻擋 epoch 閘門；閘門關閉後主迴圈不再重試；(4) prompt 要 agent 寫相對路徑 payload.json，有 worktree 的 job 在 worktree 執行，wrapper 卻收 job HOME 下的檔；(5) 取消只讀 cancel.json、不讀 store 的取消要求，local_gate job 也取消不了；(6) 第二次訊號直接退出而留下 ready 檔 | 編排者裁決：(a) 單例鎖改用作業系統的檔案鎖：daemon.lock 與 core.lock 以 Rust std 的 `File::try_lock`（Unix flock、Windows LockFileEx）取得並持有到程序結束，內容（pid、start time、nonce）於取得鎖後寫入、只供診斷；判活一律以鎖是否被持有為準，不解析內容（取代 §6.1.1 第 0 步的 create_new 判活）。daemon 每次要 spawn Core 前先非阻塞嘗試鎖 core.lock：鎖不到 → Core 存活，沿用並以內容辨識，不 spawn；鎖得到 → 立即釋放再 spawn。Core 端（WP10）以同一鎖持有 core.lock。(b) 「快速死亡」＝存活不到 30 秒的 Core；計算連續的快速死亡，任一 Core 存活滿 30 秒即歸零；第 10 次連續快速死亡後停止重啟並寫 doctor `CoreRestartsExhausted`；重啟間隔 1、2、4… 秒、上限 60 秒。F-CL2 以等比例縮小的注入值驗證（窗口與 backoff 同比例）。(c) 寫入新 runtime instance 之前，daemon 先對帳有 runtime 目錄的 Ready job（launch_pending 或目錄存在）：wrapper Alive 或 Unreadable → 閘門不通過（與 Launched 相同）；閘門每個 tick 重試，關閉期間 daemon-doctor.json 持續列出閘門的 doctor 項目，launch 維持停用直到閘門通過。(d) `{payload}` 展開為絕對路徑 `<job_home>/payload.json`（wrapper 收取的檔案），prompt 的 `# Output` 寫同一個絕對路徑；授權 WP7 修改 `discovery.rs` 的 `{payload}` 展開。(e) daemon 每個 tick 從 store 讀取待處理的取消要求，先寫 cancel.json 再執行取消（§6.10）；取消適用所有 job 種類，含 local_gate（不依賴 harness 命令表，直接終止 process tree）。(f) 第二次訊號：handler 先刪除 daemon-ready.json（路徑預先算好；unlink 是 async-signal-safe，Windows handler 在獨立執行緒刪檔）再立即以 0 退出，不殺任何 job。(g) runtime.json 逾時後的 nonce 掃描若找不到存活的 wrapper，回收前必須重讀 runtime.json 與 terminal.json（nonce 相符）：存在 → adopt 或收取，不得回收重派；Ready rediscovery 同理。(h) 回收的隔離目錄名稱每次唯一（加 nonce）；回收失敗不得讓 daemon 結束（寫 log 與 doctor，下個 tick 重試）。 |
| m3-wp7-r6-rulings（2026-10-12） | windows-latest 實證：m3-wp7-r5-rulings (a) 的「鎖檔內容供診斷」在 Windows 不可行——LockFileEx 鎖住後，其他 handle 讀寫該檔都回 ERROR_LOCK_VIOLATION（錯誤碼 33），daemon 無法讀 core.lock 內容辨識存活的 Core | 編排者裁決（修正 m3-wp7-r5-rulings (a)）：daemon.lock 與 core.lock 只用來持鎖，兩平台都不寫內容；身分資訊放在獨立檔案：daemon 的身分在 daemon-ready.json；Core 取得 core.lock 後自己原子寫 core-runtime.json（WP10 交付前由 daemon 在 spawn 後寫，測試的 stub Core 自行寫）。daemon 要 spawn Core 前非阻塞嘗試鎖 core.lock：鎖不到 → Core 存活，讀 core-runtime.json 辨識 pid；讀不到或無法解析 → 視為 Core 存活但身分未知，不 spawn、寫 log，每個 tick 重試辨識（關閉時對身分未知的 Core 改走 Windows core-stop 旗標檔／Linux 等待鎖釋放的路徑）。鎖檔的測試在取得鎖之前寫入任意內容，驗證判活不受內容影響。 |
| m3-wp7-r7-rulings（2026-10-12） | windows-latest 實證：寫入 jobs 列時 `sqlite CHECK constraint failed: shell IN ('bash','powershell')`。thala-domain 的 Shell 以 snake_case 序列化，PowerShell 變成 `"power_shell"`，與 M1 的 0001 schema 不一致（M1 實作缺陷；Linux 一律是 bash 所以沒有發現）；另外 Windows 上 wrapper 未寫 runtime.json 的原因看不到，平台 helper 丟棄了 wrapper 的 stderr | 編排者裁決：(a) Shell 的 PowerShell 變體序列化為 `"powershell"`（與 0001 schema 的 CHECK 一致；只改序列化，repo 內沒有任何 fixture 使用舊值），授權 WP7 修改 thala-domain `job.rs` 的這一個 serde 屬性並補測試：序列化值、store 寫入與讀回 PowerShell job 的 round trip。(b) daemon spawn wrapper 時把 wrapper 的 stderr 導向 `<runtime_dir>/wrapper.stderr.log`（兩平台；附加寫入、只供診斷、非 authority）；授權 WP7 修改 spawn wrapper 的平台 helper 以支援 stderr 導向檔案。 |
| m3-wp10-r1-rulings（2026-10-12） | WP10 第 1 輪 builder 的 spec_gaps：(1) F-W4 的 candidate 接受需要 `CandidateChecks.within_allowed_scope`，但 M1 的 `Spec.scope` 是自由文字，規格沒有從 scope 算出這個布林值的確定規則（M2 也從未實際計算，測試一律給 true）；(2) 第 22 條把 F-T1 的半邊移給 WP7／WP10，第 74 條又刪除 F-T1 | 編排者裁決：(a) M3 的 `Spec.scope` 是給 agent 的自然語言指示，不做機械判定；Core 建 candidate 時 `within_allowed_scope` 一律為 true，範圍保證來自收取時的既有檢查（HEAD 承接 launch commit、E7 收取時一致、lineage、branch 規則）、gate 與 reviewer stage。細粒度的 scope 機械判定列為已知限制，M4 再定（domain 對 false 的拒收路徑保留）。(b) F-T1 依第 74 條（編排者裁決 8，晚於第 22 條）刪除，WP10 不實作。 |
| m3-wp10-r2-rulings（2026-10-12） | WP10 第 2 輪 builder 的 spec_gap：沒有 plan（或 plan 無效）時，domain 推導出 stage 為 `planning` 的 ReadyJob（M1 的 bootstrap planner，`StageId::PLANNING`），其 stage 由 next_step 內私有的 `bootstrap_stage` 定義；但 Core 派工與 daemon launch 都到 `facts.plan` 找同名 stage，找不到就無法派工與 launch | 編排者裁決：新增 domain 純函式 `stage_for_ready_job(facts, stage_id) -> Option<Stage>` 作為唯一的 stage 解析：plan 內有同名 stage → 該 stage；`stage_id` 為 `planning` 且 plan 缺失、無效或沒有 planner stage → `bootstrap_stage`（Planner、inputs 為 Spec、outputs 為 Plan、沒有 required skills）；其他 → None。Core 派工與 daemon launch 一律用它解析 stage，不得各自查 plan。由 WP7 交付此函式（授權 WP7 修改 thala-domain `next_step.rs`：additive pub fn，`bootstrap_stage` 行為不變）與 launch 接線，並以「沒有 plan 時 planning job 能 launch，prompt 段落取自 Spec、persona 為 planner、Required skills 為「無」」的測試驗證；WP10 合併 WP7 後在 Core 派工改用此函式。 |
| m3-wp7-r8-rulings（2026-10-12） | WP7 Windows 修正查明：(1) thala-domain 的 `worktree_intent_for` 以字串加 `/` 組 worktree 路徑，Windows 上 cwd 混用分隔符；(2) e7 root 測試在 builder 被允許的 detached commit 之後才比對 `git worktree list --porcelain`，porcelain 含各 worktree 的 HEAD，比對必然不同（不是權限被突破） | 編排者裁決：(a) 授權 WP7 修改 thala-domain `worktree.rs` 的 `worktree_intent_for` 改為以 `Path::join` 逐段組路徑（Linux 結果不變；worktree_root 由設定必填，不會是空字串）。(b) e7 測試把 porcelain 不變的斷言移到被拒的嘗試之後、允許的 detached commit 之前；commit 之後改為斷言 builder worktree 的 HEAD 等於新 commit，且 porcelain 只有該行不同（語意不變）。 |
| m3-wp7-r9-rulings（2026-10-12） | worktree 路徑改以 `Path::join` 組成後，以 `/` 開頭（或帶磁碟前綴）的 claim／job id 會整段取代 worktree_root；舊的字串串接遇到 `..` 也會逃出。claim id 來自 `thala submit` 的 JSON，目前沒有格式驗證 | 編排者裁決：claim id 與 job id 必須是安全的單一路徑元件：只含 ASCII 英數字與 `.`、`_`、`-`，不以 `.` 開頭，長度 1～128。`validate_submit` 拒絕不合格的 claim id（WP13 驗收補測）；Core 產生的 job id 依同一規則（WP10 補測）。縱深防禦（WP7）：launch 時檢查組出的 worktree 路徑位於 worktree_root 之下且其後恰為三個一般路徑元件，否則不 launch、寫 doctor `WorktreeAddFailed`（detail 寫明 id 不安全）。 |
| m3-wp7-r10-rulings（2026-10-13） | windows-latest：Windows 上 `LaunchRecord.env` 依 wrapper 的保留鍵檢查剔除 PATH、SystemRoot、TEMP 等機器環境後，daemon 以 `env_clear` 加 `launch.env` 啟動 wrapper，wrapper 程序本身沒有機器環境，其內以名稱呼叫的 git 找不到程式，daemon 啟動的 job 一律無法執行（in-process 的 launch 測試因測試環境另補 git 目錄而通過） | 編排者裁決：wrapper 程序的環境＝`DaemonConfig.inherited_env` 疊上 `launch.env`（兩平台；`launch.env` 的鍵優先）。`launch.env` 維持只放 job 專屬的值，wrapper 的保留鍵檢查與 job 子程序環境的重建方式都不變。ProcessTreePort 的實作在建構時取得 inherited_env（bin main 傳入），不改 trait 簽名。WP7 補測試：以真 daemon 啟動的 job 在 Windows 能執行 fake harness（Linux 驗 wrapper 程序環境含 inherited_env 的鍵）。 |
| m3-wp10-r6-rulings（2026-10-13） | Sonnet 唯讀調查（WP10 F-K-confirm5）：(1) M1／M2 推導在沒有 current candidate 時從不選 builder stage 為產出者（Retry 只是附在已被其他規則選中的 stage 上的 reason）；全新的 SatisfyUntilDone／CrossValidation claim 第一批 job 是對目標 tip 跑 gate 與 review，永遠不派 builder，F-K-confirm5 與 F-R1 期望的 builder Retry 因此不會出現。M1 §6.5 第 4 點的字面與 launcher 的 `BuildInputKind::NoCandidate` 都預期 builder 以 Spec 輸入派出；(2) F-K-confirm4 fixture 三處設置錯誤 | 編排者裁決（屬 M1／M2 推導的缺陷修正，出關報告列為 owner 知悉項）：(a) 推導新增加法式規則：workflow kind 為 SatisfyUntilDone 或 CrossValidation、`current_source` 為 None、且有 Missing 的驗收標準時，plan 的 builder stage 為產出者（input 依 `preferred_stage_input`，reason 依 `stage_reason_for_facts`，崩潰後即為 Retry），此時不再為這些 Missing 標準另派 gate 或 review；其他 workflow kind 不變。(b) builder job 完成但沒有留下 candidate（`CandidateNotRetained`）計為該 builder stage 的一次失敗並計入 retry 次數，達 retry_limit 後依既有規則 RetryExhausted，不得無限重派。(c) M1／M2 既有 fixture 期望不得因此改變（調查實測 domain、testkit、store 972 項不變；若 (b) 改變既有期望，改為回報 spec_gap，不改期望）；WP10 的 F-K-confirm5 測試改為斷言同 stage builder Retry（attempt+1）並由 Core 派出，F-R1 依新規則驗證。授權 WP10 修改 thala-domain `next_step.rs`（只限 (a)(b)）並補 domain 測試。(d) F-K-confirm4 只修 fixture：Git facts 對齊 fixture 真實 HEAD、清空 required skill 或改用預設 plan、移除 AC-2 的 Pass evidence，並在收取後多等一個 tick 再斷言 review#2。 |
| m3-wp7-r11-rulings（2026-10-13） | astra 對 WP7 第 2 輪：(1) epoch 閘門只確認 Ready job 的 process 已退出就寫入新 instance，之後的 Ready rediscovery 因 instance 不同走 AbandonUnlaunched，搬走已完成 attempt 的 runtime 與 terminal 並清除 launch_pending，同一 attempt 會再被 launch（表 6-2 第 12 列與第 8 列、F-L4、m3-wp7-r5-rulings (g) 互相矛盾）；(2) UID 分離模式下 core.lock 由 root 的 daemon 建立（root 擁有、0644），以 Core UID 執行的 Core 無法以讀寫開啟而取不到鎖；(3) Linux 關閉時遇到持有 core.lock 但身分未知的 Core，daemon 直接成功退出，未依 m3-wp7-r6-rulings 等待 | 編排者裁決：(a) 寫入新 runtime instance 之前，daemon 以舊 instance 完成 Ready job 的對帳：runtime 目錄有 nonce 相符的 runtime.json → 先依表 6-2 第 8 列 adopt（以舊 instance 寫 Launched），process 已退出則持久化退出列（有 terminal.json → 正常收取；沒有 → ExitedWithoutTerminal），之後才寫新 instance；只有沒有 runtime.json 的準備殘留才依第 12 列 AbandonUnlaunched 回收。表 6-2 第 12 列的適用範圍限定為「沒有 runtime.json」；已執行過的 attempt 不得在新 instance 下重跑（§10.5 共同斷言 (v)）。補測：spawn 後、SQLite launch 前 daemon 死亡，job 完成後 epoch 改變並重啟 → harness 只執行一次、terminal 被收取。(b) UID 分離模式下 core.lock 的擁有者為 Core UID：daemon 建立（或第一次開啟）core.lock 時，在同一個 file handle 上改擁有者為 core_uid:core_gid、權限 0600，不得刪除後重建；Core 以讀寫開啟。daemon.lock 維持 daemon 擁有。補 root 模式測試（`#[ignore]`，接入 CI root 步驟）：以 Core UID 執行的持鎖 stub 能取得 core.lock，daemon 重啟後沿用該 Core、不重複 spawn。(c) 依 m3-wp7-r6-rulings 實作 Linux 關閉時的等待：core.lock 被持有而身分未知 → 每次輪詢重試辨識，取得身分後送 SIGTERM 並等待鎖釋放，鎖釋放後才完成優雅關閉；第二次訊號仍立即退出。補測：持鎖但延遲發佈身分的 stub Core，第一次 SIGTERM 後 daemon 在鎖釋放前不退出。 |
| m3-wp12b-r1-rulings（2026-10-13） | WP12b 第 1 輪 builder 的 spec_gaps：(1) F-W4 的「builder 未提交任何 commit 不違規」與 `workspace_violation` 對 `head_commit == None` 判 BranchMutation 似乎衝突；(2) K7、K8 的切點要放在 WP10 的 Core 操作與收取路徑，本包未獲授權；(3) K9 的 fixture 被 Core 的「ReadyJob stage 不存在」擋住；(4) F-W7 要求重試成功後 doctor 不再列出，但 `worktree_cleanup_failures` 只增不減、沒有解除標記；(5) §5.4 把 `append_worktree_event` 列為 daemon 寫入口，§10.2 與 §13.3 的 `core_loop.rs` cleanup 子模組卻寫成 Core 決定並追加 `Deleted` | 編排者裁決：(1) 不衝突：builder 未提交時 HEAD 仍是 launch commit 本身（`head_commit` 為 Some、`head_descends_from_launch` 為 true）→ 無違規；`head_commit == None`（HEAD 無法讀取或未出生）維持 BranchMutation，不改 domain。(2) 授權 WP12b 在 WP10 的檔案（`core_loop.rs`、`harvest.rs` 或 Core 執行 git 操作的位置）於 §10.5 K7、K8 指定的位置各加一行 `crash_point(...)` 呼叫（未設 `THALA_TEST_CRASH_AT` 時行為不變），不得做其他修改。(3) K9 的 fixture 使用 plan 內含該 ReadyJob stage 的有效 plan；若仍被 stage 解析擋住，屬 WP10 合併 WP7 後改用 `stage_for_ready_job`（m3-wp10-r2-rulings）的整合項，在 WP12b 與 WP10 的整合輪完成。(4) doctor `WorktreeCleanupFailed` 表示「目前仍成立」的狀況：由 daemon 的 `worktree_reconcile` 寫進 daemon-doctor.json 快照（m3-wp7-r2-rulings (b)；`Deleted` 的 worktree 目錄在 remove 失敗後仍存在時列出，remove 成功即不再列出）；`worktree_cleanup_failures` 的列只作嘗試歷史，不再用來推導目前的 doctor 項目。授權 WP12b 修改推導處（store 的 doctor facts 載入或 monitor 的 Doctor，擇實際推導處）只限停止由歷史列產生 `WorktreeCleanupFailed`，並補測。(5) 依 §5.4 寫入者分工與 UID 分離模式的擁有權（只有 root 的 daemon 能刪除 job UID 擁有的 worktree 檔案）：刪除序列（以 `load_claim_facts_with_runtime` 讀 facts、`worktree_condition_with_exit` 判定、確認 `CreateCandidateRef` 已寫回、`append_worktree_event(Deleted)`、`git worktree remove`、失敗時 `record_worktree_cleanup_failed`）由 daemon 在 `worktree_reconcile` 執行（K9、K10 被殺者為 daemon，與 §10.5 一致）；builder 分支的 `DeleteBranch` 仍走 Core 的 git 操作（`insert_git_operation`／`record_git_operation_result`）。§13.3 的 `core_loop.rs` cleanup 子模組只放 Core 寫入者範圍內的部分（例如 worktree 已刪除後發出 `DeleteBranch`），不得呼叫 daemon 寫入口。 |
| m3-wp7-r12-rulings（2026-10-13） | Sonnet 對 WP7 合併前驗證（14 個變異殺 12）：(1) 原子寫入改用唯一暫存檔名，與 §6.2、F-H1 的 `<name>.tmp` 文字不符；(2) monitor 節流測試的注入輪詢間隔改為 5 秒後，伺服端不可中斷的輪詢睡眠使關閉剛好卡在 5 秒期限，測試偶發；(3) 啟動序列未掃描 `runtime_root/job-*` 中沒有 jobs 列的目錄（§6.1.1 第 5 步、表 6-2 第 2、3 列）；(4) epoch 閘門邊 probe 邊寫已死 job 的退出列，與 §6.8「全部確認後才寫」不同；(5) 兩個 lifecycle 測試依賴牆鐘門檻或固定睡眠；(6) Core 存活滿 30 秒歸零與逾時路徑只有 terminal.json 的重讀沒有測試 | 編排者裁決：(a) 原子寫入的暫存檔為同目錄的 `<name>.<pid>.<seq>.tmp`（每次寫入唯一），取代 §6.2 與 F-H1 的固定 `<name>.tmp`；讀取端永不把 `*.tmp` 當 authority；crash 留下的暫存檔 M3 不自動清除（不以 `.json` 結尾、不被讀取）。規格文字由 WP15 對齊。(b) monitor 的 subscribe 輪詢睡眠必須可被 stop 中斷（分段睡眠或 condvar），使關閉在 5 秒期限內完成而與注入的間隔無關；授權 WP7 修改 `monitor/server.rs` 只限此處並補測，節流測試維持注入 5 秒。(c) WP7 實作 §6.1.1 第 5 步的 `runtime_root/job-*` 掃描：沒有對應 jobs 列的目錄，process 為 Alive／Unreadable → KeepForDoctor（不 kill）；已死 → 搬隔離目錄並列入 daemon-doctor.json（不寫 SQLite）；補測兩案。(d) epoch 閘門先 probe 全部候選，全部確認死亡後才逐一寫 `runtime_instance_changed` 退出列（與 m3-wp7-r11-rulings (a) 的切換前 Ready 對帳一起實作）。(e) 測試穩定性（m3-wp7-r3-rulings）：`s11_2_core_restart_backoff_does_not_block_exit_recording` 的注入 backoff 與判定門檻至少相差 3 倍（例如 backoff 10 秒、門檻 3 秒）或改用同步點；`m3_wp7_runtime_epoch_gate_retries_after_live_job_exits_without_daemon_restart` 改用 fake harness 的 `wait_for_release_file` 同步點；fixture 的 `observed_unix` 往前倒推（例如減 60 秒）以容許牆鐘倒退；`s11_2_second_daemon_refuses_to_start` 的第二個 daemon 加守衛。(f) 補測：9 次快速死亡、1 次存活超過注入視窗、再 9 次快速死亡 → 不出現 `CoreRestartsExhausted`；逾時路徑只有 nonce 相符的 terminal.json（沒有 runtime.json）→ doctor `JobUndetermined`、目錄不搬、launch_pending 保留；`{payload}` 展開的單元測試。 |
| m3-wp13-r1-rulings（2026-10-13） | WP13 第 1 輪 builder 的 spec_gaps：(1) F-R5 要求 codex fake 的 LoginStatus 與 FreeQuota 命令卡住，但 codex 命令表沒有 FreeQuota 命令；(2) F-R3 需要同時 kill 真 daemon 與真 Core，且 Core 派工對沒有 plan 的新 claim 回報「ReadyJob stage 不存在」，C6 容量測試同樣受阻 | 編排者裁決：(a) F-R5 的「LoginStatus 與 FreeQuota」指 codex 命令表（`harness/codex.json`）實際定義的免費盤點命令：codex 沒有免費的額度命令（額度只出現在 rollout 檔，見 WP8 查明證據），卡住的命令為 codex 表內定義的全部免費命令；F-R5 其餘期望不變（B（claude）在 codex 命令逾時前 launch；A 待重讀逾時、記不可讀 → AvailableQuotaUnknown 後才 launch；status 在 `status_budget` 內回 durable snapshot；C 的取消在下一輪 daemon 迴圈完成；daemon 迴圈間隔不超過 `tick_gap_budget`）。(b) 「ReadyJob stage 不存在」是 Core 派工尚未改用 `stage_for_ready_job`（m3-wp10-r2-rulings）所致，由 WP10 整合輪修正；WP13 的 F-R3 與 C6 容量測試照規格寫完整（F-R3 由 test harness 同時 kill daemon 與 Core 再重啟），受此阻擋的斷言在回報列出阻擋點，於 WP10 合併後的整合輪完成，不得以跳過或放寬處理。 |
| m3-wp10-int-rulings（2026-10-13） | WP10 併入 WP7 近定版後的整合輪：(1) 高負載（load 50～70）下持鎖方單筆交易可停滯 20 秒以上，store `BEGIN IMMEDIATE` 重試的 30 秒牆鐘期限不足，daemon 的 `record_runtime_instance` 回 DatabaseBusy；(2) WP7 的 `spawn_core` 在非 stub 模式仍於 spawn 後寫 core-runtime.json（m3-wp7-r6-rulings 的「WP10 交付前」過渡），會覆蓋真 Core 自己寫的身分（nonce 不同）；(3) 只 kill daemon 的既有測試會遺留真 Core（真 Core 依設計在 daemon 死後存活），本機每次完整測試殘留數十個 thala-core；(4) F-CAP3 的 worktree 容量 fixture 因 WP12b 的刪除序列尚未併入而暫改為 job 數加 1 | 編排者裁決：(a) store 的 busy 重試改為「無進度期限」：以 `PRAGMA data_version` 觀察其他連線的提交，有提交就順延；連續 120 秒沒有任何提交才回 BUSY，另設總上限 600 秒；取代 m3-store-busy-fix 的 30 秒期限。(b) 授權 WP10 修改 WP7 的 `src/bin/thala-daemon.rs` 只限移除 `spawn_core` 非 stub 分支在 spawn 後寫 core-runtime.json 的過渡程式；真 Core 自己寫身分，daemon 只讀。(c) 測試衛生：所有會啟動 daemon（因而啟動真 Core）的測試 helper，在結束或 Drop 時必須停止真 Core（Linux 依 core-runtime.json 的 pid 與 start time 確認身分後送 SIGTERM，Windows 寫 core-stop），並等待 core.lock 釋放；只 kill daemon 的測試同樣補上。測試結束後不得遺留 thala-core。(d) WP12b 併入後，F-CAP3 的 worktree 容量改回 job 數（收取後由刪除序列釋放 worktree），由 WP10／WP12b 的整合輪處理。(e) `s11_2_core_restart_backoff_does_not_block_exit_recording` 改用「發布身分後即退出」的 stub Core 以保留死亡與重啟行為，接受。 |
| m3-wp7-r13-rulings（2026-10-13） | astra 對 WP7 第 3 輪：(1) m3-wp7-r12-rulings (c) 的掃描把「沒有 runtime.json」直接視為已死，若 runtime_root 被另一份設定共用、wrapper 已 spawn 但尚未寫 runtime.json，會搬走存活 wrapper 的目錄；(2) r12 (d) 的「全部確認死亡後才寫退出列」使已死的 job 在另一個舊 job 永久 Unreadable 時永遠沒有退出列，其收取、收帳與清理被無關的 job 無限期卡住 | 編排者裁決：(a) 修正 r12 (c)：沒有 jobs 列且沒有 runtime.json 的目錄，若有 launch.json → 以其 nonce 掃描 wrapper：找到 process 或掃描失敗 → KeepForDoctor；確定沒有 → 搬隔離目錄；runtime.json 與 launch.json 都沒有 → 搬隔離目錄（launch.json 先於 spawn 寫入，沒有它代表從未 spawn）。補測：只有 launch.json 且 nonce 對應存活 wrapper → 保留；只有 launch.json 且無 process → 搬走。(b) 修正 r12 (d)：閘門關閉期間，舊 instance 的 launched 未收取 job 一經 probe 確認死亡就寫退出列（reason `runtime_instance_changed`；epoch 不同時一般 rediscovery 對舊 instance 的 job 仍交由閘門寫，使 reason 一致），新 instance 只在每個舊 instance 的 launched 未收取 job 都有退出列後才寫；任一 Alive／Unreadable → 不寫新 id、不 launch。§6.8「新 id 寫入時舊 job 皆已有退出列」的保證不變，已死 job 不再被其他 job 連帶阻塞。r12 的對應測試改為：一死一活 → 死者立即有退出列、新 instance 未寫；活者結束後其退出列與新 instance 依序寫入。 |
| m3-wp7-r14-rulings（2026-10-13） | astra 對 WP7 第 4 輪：兩個 daemon 使用不同 state_dir 卻設定成同一個 runtime_root 時，A 寫完 launch.json、尚未 spawn wrapper，B 的孤兒掃描以 nonce 確認沒有 process 後搬走 A 的準備目錄；nonce 不存在只能證明掃描當下沒有 wrapper，不能證明另一個 daemon 已放棄 launch，daemon.lock 只保護各自的 state_dir | 編排者裁決：runtime_root 由單一 daemon 獨佔。daemon 啟動時（取得 daemon.lock 之後、任何 runtime_root 掃描或 launch 之前）以 OS 檔案鎖取得 `<runtime_root>/runtime.lock` 並持有到程序結束，語意比照 daemon.lock（只持鎖不寫內容、Unix 開檔 `O_NOFOLLOW`）；取不到 → 拒絕啟動，stderr 寫明 runtime_root 已被另一個 daemon 使用。同一個 daemon 內 launch 準備與孤兒掃描在同一迴圈依序執行，獨佔後即無此交錯。補測：兩個 daemon 使用不同 state_dir 與同一 runtime_root → 第二個拒絕啟動且不掃描、不搬動任何目錄；第一個結束後第二個可正常啟動。 |
| m3-wp10-r7-rulings（2026-10-13） | astra 對 WP10 第 1 輪：(1) CreateCandidateRef 成功後未登記 `candidate_refs`（store 的 `record_git_operation_result` 只替 Resync 登記），後續 CurrentCandidate 輸入的 job 因「沒有可用 ref」launch 不了、worktree 刪除條件 (3) 不成立；(2) Core 發 FormShipCandidate 時 `ship_candidate` 恆為 None，thala-git 必拒；(3) git 操作寫入 intent 後若在寫回結果前中斷（或 OutcomeUnknown、結果寫入失敗），沒有對帳路徑，操作永久 pending，違反 §7.10；(4) repair builder 收取時以 launch commit（輸入 candidate）當新 candidate 的 base，work_diff／touched_paths 漏掉 base 到輸入 candidate 的部分，Resync 每輪被拒而卡死；(5) 收取只要 terminal 可解析就進行，沒有確認 rediscover 為 Harvestable，wrapper 仍存活時就可能收取並收帳，違反 §7.1 第 8 步；(6) planner 收取提交後才採納 plan、失敗只寫 log，且採納分三筆交易，中斷後無法續做；另問 store busy 重試的每次寫入上限是否豁免迴圈回應期限 | 編排者裁決：(a) CreateCandidateRef 成功時 `record_git_operation_result` 在同一交易插入 `candidate_refs`（比照 Resync；created_by 為該操作），授權 WP10 修改 thala-store `write.rs` 只限此處；既有「操作成功但缺登記」由 (c) 的對帳補登（冪等）。補測：builder 的 candidate ref 建立後 `candidate_refs` 有列，後續以 CurrentCandidate 為輸入的 reviewer job 能 launch。(b) Core 發 FormShipCandidate 前依 M2 形成 ShipCandidate 身分（source candidate、target commit、strategy 與結果 tree；結果 tree 若需執行前取得，比照 Resync 以 thala-git 唯讀 preview 取得，不動 ref 與工作樹），持久化 M2 需要的 ship candidate facts，以 `ship_candidate: Some(..)` 送出；thala-git 若缺必要的唯讀 preview 入口，回報 spec_gap，不自行繞過。補測：真 Core 從 source 驗收完成走到 ship candidate 形成與後續 integration job 的 ReadyJob。(c) Core 每 tick 對帳未完成的 git 操作（有 intent 無結果，或 OutcomeUnknown）：依 M1 reconcile 規則核對實際 ref／commit／tree 與請求，補寫 Succeeded 或 Failed 與相關 facts，不得直接重送；補測三個 crash 點：intent 後執行前、ref 更新後結果前（K7）、結果交易失敗。WP12b 若在其 cleanup 子模組另有同類對帳，於 WP12b 整合時改用本處的共用實作。(d) repair builder 收取時，新 candidate 的 base 承接輸入 candidate 的 base（lineage），work_diff 與 touched_paths 以該 base 計算；launch ancestry 檢查（HEAD 為 launch commit 或其後代）另行保留。補測 B→C→D 的真收取與後續推導（不得卡在 Resync 拒絕）。(e) 收取前必須有機械退出確認：terminal.json 存在且 rediscover 為 Harvestable（wrapper 的 process tree 已結束），或有 daemon 退出列，或 liveness 為 Impossible；terminal 存在本身不代替退出確認。補測：terminal 已發布但 wrapper 仍存活時不收取、不收帳；wrapper 結束後收取一次。(f) planner 收取與 plan 採納必須可續做：收取提交後，後續 tick 對「已收取、payload 有效、plan 尚未採納」的 planner job 冪等補做採納；plan、decision 與 adopted 狀態的寫入可安全重放。補測：收取提交後、採納各交易之間的中斷。(g) store busy 重試的每次寫入上限（停滯 120 秒、總上限 600 秒）在 M3 接受，列為已知限制：嚴重鎖競爭時 Core／daemon 的 tick 可能延後，monitor 以獨立唯讀連線不受影響；M4 再評估改為可延後重試的寫入工作。(h) WP10 第 3～5 輪沒有新的裁決列，其處置併在既有裁決中。 |
| m3-wp7-merge（2026-10-13） | WP7（m3-launch-rediscover-cancel）合併記錄與後續項目 | 合併：builder 10 輪（Codex）＋多次 Claude Haiku 修正（m3-wp7-r11～r14 與 Windows／CI 修正）；astra 5 輪（第 1 輪 10 項 → m3-wp7-r5／r6；第 2 輪 3 項 → r11；第 3 輪 1 項＋規格問題 → r13；第 4 輪 1 項 → r14；第 5 輪無意見）；Sonnet 合併前驗證 14 個變異殺 12 → m3-wp7-r12，聚焦複驗 10 個變異全殺、approve。一次性分支 CI 最終 run 38340594964：Linux（含 root 模式）與 Windows 皆綠。WP7 未承擔 m3-wp4-followups（由 WP10 承擔）。`crates/thala-domain/tests/s17f_worktree.rs` 既有斷言的期望值改以 `Path::join` 組成（Unix 值不變，依 m3-wp7-r8-rulings (a)）。CI root 步驟改為每個執行檔 `timeout 900`、單執行緒、步驟上限 60 分鐘（先前 r11 新測試與其他 root 測試平行時曾使步驟掛住數小時）。後續（不阻擋合併）：(1) PowerShell 版本檢查結果快取到 daemon 結束，升級 pwsh 後需重啟 daemon；(2) 寫入中途 crash 留下的 `<name>.<pid>.<seq>.tmp` 不自動清除（不被讀取）；(3) root 執行但 `root_git_layout_valid` 不成立時依 §6.1.1 退回 SameUidOptIn／Observe（有 stderr 警告與 `UidSeparationUnavailable` doctor），doctor 未指出具體原因（例如缺 `.git/worktrees`）——補具體原因與全新 repo 的布局初始化列為 M4 thala-init 項目；(4) 高負載本機下 `s11_7_crash_after_spawn_adopts_running_wrapper`、`s11_7_crash_after_runtime_json_before_sqlite` 偶發（CI 綠）；(5) daemon 啟動遇 SQLite busy 直接退出，store 寫入重試已依 m3-wp10-int-rulings (a) 改為無進度期限，啟動路徑隨 WP10 合併後確認。 |
| m3-wp12b-r6-rulings（2026-10-13） | WP12b 第 5 輪本機整合查明：(1) WP7 `launch.rs` 的 `checkout_for_job` 對 CurrentCandidate 輸入回傳 candidate ref 名稱而非 commit，worktree 驗證（`checkout_for_intent`、`worktree_record_matches` 比對 HEAD）永遠不成立，reviewer／gate 等以 candidate 為輸入的 job 無法 launch（doctor `WorktreeAddFailed`「does not match its detached checkout」）；WP7 沒有測試覆蓋候選輸入的 launch 路徑；(2) builder 以 Failed 結束但留下新 commit 時，WP10 的收取不寫 `CandidateNotRetained`，worktree 刪除條件 (3) 恆為 false、worktree 永久保留；(3) daemon 只對未收取的 launched job 寫退出列，Core 若先收取則該 job 永遠沒有 `tree_exited` 列，刪除條件 (1) 只剩 instance 改變才成立；(4) 多個 fixture 以牆鐘當盤點時戳，WSL2 時鐘回跳即被 launch 視為過期而靜默略過 | 編排者裁決：(a) WP7 後續修正（獨立小包 `m3-wp7-followup`，從 feature 開 worktree）：CurrentCandidate 輸入的 checkout 為 candidate 的 commit——launch 以 thala-git 唯讀解析該 candidate 的 live ref（`candidate_refs`）取得 commit，`git worktree add --detach <path> <commit>`，worktree 驗證比對該 commit（§10.1 第 2 步）；解析失敗或無 live ref → 不 launch、doctor `WorktreeAddFailed`（detail 寫明 candidate ref 無法解析）。ShipCandidate 輸入維持 temp_ref。補測：reviewer job 以 CurrentCandidate 為輸入經真 daemon launch，worktree HEAD 等於 candidate commit。(b) 同一小包：daemon 的 rediscovery 對**所有** launched job（含已收取）確認 process tree 退出且尚無退出列者寫 `tree_exited` 退出列（冪等；仍以 PID＋start time＋nonce＋tree 已空確認），使刪除條件 (1) 不依賴 daemon 與 Core 的先後；補測：Core 先收取後 daemon 仍補寫退出列。(c) WP10：收取時凡 builder job 進入 Terminal 且沒有被接受的 candidate（含 Failed 結果、含有新 commit 但未形成 candidate 的情形）一律寫 `CandidateNotRetained`（§10.2 條件 (3)，m2-adv-07）；retry 計數每個 job 至多計一次——該 job 已有 Retry 類 Failed 結果時，`CandidateNotRetained` 不再加計（修正 m3-wp10-r6-rulings (b) 的計數）。(d) 測試 fixture 的盤點時戳一律取「現在減 60 秒」（`launch_quota_max_age_secs` 預設遠大於此），各包在自己的 fixture 落實（`tests/common/launch_recovery.rs` 屬 WP7 後續小包；`core_loop_open_claim_fixture_with` 屬 WP10）。 |
| m3-wp13-r2-rulings（2026-10-13） | astra 對 WP13 第 1 輪（8 項 medium）：(1) status 在 monitor 不可達時的唯讀 SQLite 降級逐次查詢，watermark、投影、jobs 不在同一交易，可能顯示舊下一步配新 job 狀態卻標「投影已更新」；(2) 降級路徑對 daemon-ready.json 的解析與 monitor 不同（無檔或損壞時沿用資料庫的舊 instance；缺 runtime_instance_id 仍接受）；(3) doctor 降級只讀 store，遺失 monitor 由 daemon-doctor.json、core-tick.json、daemon-ready.json 補入的診斷（例如 CoreRestartsExhausted）；(4) doctor 的檔案系統掃描未排除主 checkout，`repo_dir` 位於 worktree_root 內時被算成孤兒；(5) `--text` 模式丟棄 skill 名稱與無效理由、launch_refusals、信任等級，doctor 文字丟棄 detail，F-CLI5 只驗識別字不存在因此放行；(6) F-R4 的 helper 自行推導並 `persist_derived_view` 再驗自己寫的投影，無法攔截 Core 投影退化，ReadyJob 文字不含 attempt；(7) F-R3 只在 Unix 以 SIGSTOP 凍結 Core，Windows 沒有等待收取的前置條件；(8) F-CLI4 沒有啟動 daemon／Core，自行寫退出列並以 stub harvest 代替，即使 WP12b 清理正確也沒有執行者呼叫它；另問 R-16（README 與 clap help 對齊）歸屬 | 編排者裁決：(a) CLI 的降級路徑（status、doctor、daemon-ready 解析）一律共用 monitor 的唯讀組裝函式與語意：同一唯讀交易讀 watermark、derived views、jobs、answer requests、snapshots；daemon-ready.json 無檔、損壞、缺或空白 instance 一律回 None；doctor 先取 monitor 的 Doctor 結果（含三個檔案的補入）再加 WP13 的 live 計數。授權 WP13 把 `monitor/server.rs` 需要共用的組裝函式改為 `pub(crate)`（只改可見性與必要的函式抽取，不改行為），補「monitor 可達與不可達結果一致」的測試。(b) doctor 的 live 計數：主 checkout（canonical `repo_dir`）與管理範圍外的路徑在所有掃描來源一律排除；補主 checkout 位於 worktree_root 內的案例。(c) `--text` 模式以固定 zh-tw 文字呈現 skill 名稱與無效理由、清單 digest、launch_refusals、信任等級、doctor detail；F-CLI5 改為同時斷言「無 Rust 識別字」與「具體資訊存在」（指定的無效 skill 名稱、拒絕理由、worktree 保留原因），單字識別字的小寫形式即統一用語，不視為外洩。(d) F-R4／F-CLI2 的投影必須由真 Core tick 產生，測試不得自行 `persist_derived_view`；比對含 attempt 的結構化 action 與 admit 結果；proptest 的 pending Ready 分支必須實際產生推導 attempt 與 durable attempt 不同的案例；確認把 Core 投影修正改回時測試會失敗。(e) F-CLI4 以真 daemon＋真 Core 跑取消 → 收取 → 清理（需 WP12b 的 `worktree_reconcile`；WP13 先併入 WP12b 分支）；測試不得代寫退出列或以 stub harvest 代替；Cleanup Zero 以有界等待驗證。(f) F-R3 的 Windows 前置：由 WP10 在 `core_loop.rs` 提供 test-support 專用的暫停點——環境變數 `THALA_TEST_CORE_PAUSE_BEFORE_HARVEST` 指向一個檔案，檔案存在時 Core 在 §7.1 第 8 步收取前停住（每 tick 重查）；WP13 於 WP10 合併後把 F-R3 改為兩平台共用此屏障（屏障內斷言退出已持久化且結果未收取，再 kill daemon 與 Core）；在此之前 Unix 的 SIGSTOP 寫法暫存。(g) R-16：README 與 clap help 的對齊由 WP15 承擔，WP13 不記為已完成。 |
| m3-wp12b-r7-rulings（2026-10-13） | astra 對 WP12b 第 1 輪（2 high、5 medium）：(1) 刪除條件以舊 facts 判定、另開交易追加 Deleted，Core 在兩者之間派出以該 candidate 為輸入的 current job 時 worktree 仍被刪；(2) 孤兒掃描只排除主 checkout 本身，`repo_dir` 位於 worktree_root 內時其子目錄或含它的祖先會被當成孤兒搬走；(3) DeleteBranch 一次暫時失敗（ref lock）後 cleanup 永久略過，branch 殘留；(4) `unregistered-worktrees.json` 追加寫入沒有大小上限，超過讀取端 1 MiB 後 Core 整份忽略觀測，可能接受違規 builder 的 candidate；(5) 共同斷言在清理前就做 gc 與 tree 可讀檢查，清理誤刪產出抓不到；(6) K10 fixture 以未 Created 的 intent 預寫 Deleted，沒走真實刪除鏈；(7) 三條 `_other_process` 變體實際是雙方都死亡；另問 Deleted 後出現新引用的語意，以及 cleanup 子模組自行對帳 candidate ref 並直接呼叫 `insert_candidate_ref` 與 m3-wp10-r7 (a)(c) 的關係 | 編排者裁決：(a) 新增 daemon 寫入口 `append_worktree_deleted_if_deletable(conn, worktree_id, now)`（thala-store `write.rs`，授權 WP12b additive）：同一 `BEGIN IMMEDIATE` 內以 `load_claim_facts_with_runtime` 重讀 facts、以 `worktree_condition_with_exit` 重驗四條件，成立才追加 Deleted，否則不寫並回報不成立的條件；daemon 的刪除序列只能經此入口；補雙連線交錯測試（派工發生在初次判定與 Deleted 提交之間 → worktree 保留）。Deleted 一經提交即為 durable 刪除意圖（§10.3 第 3 步重試 remove），之後派出的 job 以自己的新 worktree 工作，不重驗。(b) 掃描、刪除、隔離一律排除主 checkout 的整個子樹與任何包含主 checkout 的目錄；`repo_dir` 位於 worktree_root 內時 `worktree_reconcile` 不搬、不刪、不 prune，只寫 doctor（detail 寫明設定不合理）；補 repo 位於 root 本身、第一層、第四層的回歸測試。(c) DeleteBranch 區分 Succeeded、暫時失敗（ref lock、I/O）與永久衝突（ref 已不指向 expected commit）：暫時失敗下一 tick 以新 GitOperation（同 expected commit）重試；永久衝突停止重試並由 `cleanup_zero` 的 `LocalBranchResidual` 回報；補 ref lock 解除後與重啟後恢復的測試。(d) 觀測檔 `unregistered-worktrees.json` 寫入端在追加前檢查追加後大小不得超過讀取上限（1 MiB），超過 → 本輪不搬、不 prune、寫 doctor；Core 收取端（WP10）對存在但無法讀取或解析的觀測檔視為觀測不可知 → `Failed(BranchMutation)` 並附 detail（fail-closed，Q-34），不得視為沒有觀測。(e) 共同斷言 (i) 改為先記下預期的產出 tree id，待結案與清理完成後再 `gc --prune=now` 並驗證 tree 可讀；補會移除最後保留 ref 的負向測試證明斷言有鑑別力。(f) K10 現有 fixture 改名保留為 intent 回收案例；正式 K10 須從真實 builder 產出 → Core 收取 → ref 寫回 → daemon 追加 Deleted 走到切點，重啟後驗證完整共同斷言。(g) `_other_process` 變體改為切點暫停握手：test-support 新增 `THALA_TEST_PAUSE_AT=<CrashPoint 的 serde 名>` 與 `THALA_TEST_PAUSE_DIR`，到達切點時寫 `<point>.paused` 並等待 `<point>.release`（有上限，逾時即 abort）；測試在暫停期間只 kill 另一方、確認其死亡後釋放原 process，再重啟被殺者並執行共同斷言（授權 WP12b additive 修改 `src/crash_point.rs`，未設環境變數時行為不變）。(h) WP10 第 8 輪併入後，cleanup 子模組移除自行對帳 candidate ref 與直接呼叫 `insert_candidate_ref` 的替代路徑（m3-wp10-r7 (a) 由 store 在 `record_git_operation_result` 登記、(c) 由 Core 共用對帳）；在此之前暫存。 |
| m3-wp10-r10-rulings（2026-10-13） | astra 對 WP10 第 2 輪（3 high、2 medium）：(1) 對帳只處理無結果的操作，第 7 輪留下的「Succeeded 但 `candidate_refs` 無列」永遠補不回來，後續 CurrentCandidate job 被 launch 拒絕；(2) ShipCandidate facts 在 intent 之前就獨立提交，兩者之間中斷會留下沒有形成操作的 active ship，推導派出 integration job 卻無 temporary ref，永久卡住；(3) 對帳在 ref 尚未出現時就寫不可改寫的 Failed，可能與舊 Core 仍存活的 git 子程序競態；(4) FormShipCandidate preview 衝突只寫 log，每 tick 重跑、持久狀態不變，到不了 M2 的衝突處理；(5) 新 C6 測試以 fixture 預先 launch 並寫好 terminal，派工失效也會過；另問「ref 未觀測到」何時算確定失敗、preview 介面是否足以提供 M2 衝突事實 | 編排者裁決：(a) 對帳涵蓋「已 Succeeded 但 `candidate_refs` 無列」的 CreateCandidateRef：核對實際 ref 指向的 commit 與 tree 等於操作的 expected 值後，以既有 `insert_candidate_ref`（created_by 為該操作）冪等補登；不改寫既有結果、不重送操作。補「舊狀態升級恢復」測試。(b) FormShipCandidate 的 ship candidate facts 不得先於操作結果生效：intent 列自身攜帶完整身分（`ship_candidate` id、source candidate、target tip、strategy、`expected_result` 的 result tree），執行成功時由 store 在 `record_git_operation_result` 的同一交易寫入 ShipCandidate facts（比照 Resync 的 child candidate 登記；授權 WP10 修改 thala-store `write.rs` 只限此處與必要的 additive 寫入口）；成功前沒有 ship facts，推導自然不會把未形成的 ship 當成 active ship；intent 寫入後、執行前中斷由 (c) 的對帳處理。補測 facts／intent 邊界中斷與 ref 建立失敗後的重啟。(c) 補充 m3-wp10-r7-rulings (c)：「ref 未觀測到」本身不構成確定失敗。pending 操作的對帳：觀測到 ref 且 commit／tree 等於 expected → Succeeded；觀測到 ref 但指向不同內容 → Failed（ProviderRejected，detail 寫明實際值）；未觀測到 ref → 維持 pending，直到自該操作 `requested_seq` 對應時間起超過寬限（`git_operation_grace_secs`，預設 120 秒；test-support 可注入）且至少經過 3 次對帳仍未出現才寫 Failed。CreateCandidateRef 的重新執行是冪等的（同 commit），其餘操作以 pending 抑制重送。(d) FormShipCandidate preview 回報衝突時不得只寫 log：以 M2 的衝突事實持久化（ship 的 conflict facts，使 M2 既有的衝突處理入口（推導以 ship 的 conflict 為條件）可推導下一步）；若 `resync_preview`／形成 preview 的回傳不足以提供 M2 需要的衝突檔案與 hunks，授權 WP10 在 thala-git additive 擴充唯讀 preview（解析 `git merge-tree --write-tree` 的衝突輸出），不動 ref 與工作樹。補測真實 source／target 衝突後能推導出下一個處置而非每 tick 重跑 preview。(e) C6 測試改為有鑑別力：F-C6-7 從 Ready 經真 daemon launch 隔離的本機 gate、Core 收取，斷言新增的結果與 evidence，且 harness／quota 呼叫數為 0；F-C6-1 保留一張可執行的獨立 claim，等待它完成，並斷言故障 claim 的確切 Blocked 原因與 monitor 回應。 |
| m3-wp13-r3-rulings（2026-10-13） | WP13 第 3 輪：(1) F-R4 要比對含 attempt 的 action，但持久化的 `NextStepView` 只有字串 `actions`，attempt 不可觀測，測試無法攔截 Core 投影的 attempt 退化（m3-wp13-r2-rulings (d) 的「確認改回會失敗」做不到）；(2) 本機 gate 的 workspace test 因 thala-store `s15_2_cursor_replay_has_no_gap_under_concurrent_writes` 的消費端 30 秒閒置期限在高負載下偶發 | 編排者裁決：(a) `NextStepView` 新增 `#[serde(default)] pub action_attempts: Vec<Option<u32>>`（與 `actions` 同序；ReadyJob 填其 attempt，其餘為 None），由 domain `derived_view_for` 填值；M1 既有 JSON fixture 以 serde default 相容，struct literal 只加欄位；M1 規格文字對齊列入 §13.6。授權 WP13 修改 thala-domain `projection.rs`（只限此 additive 欄位與填值）與對應 domain 測試；F-R4／F-CLI2 以持久化投影的 `action_attempts` 與 admit 結果比對，並確認把 Core 投影的 attempt 改錯時測試會失敗。(b) thala-store `tests/dual_writer.rs` 的消費端閒置期限改為無進度期限（寫入端仍存活且持續提交即順延，總上限 600 秒），斷言不放寬——由 WP10 第 10 輪承擔。 |
| m3-wp7-followup-r1-rulings（2026-10-13） | WP7 後續包第 1 輪（m3-wp12b-r6-rulings (a)(b)(d)）實作者的判斷：對已收取 job 補寫退出列時 (1) 只採信 runtime.json、不用 launch.json 後備；(2) 未確認退出時靜默重試、不寫 doctor；(3) 不處理取消；另 CurrentCandidate 的 ref 解析在建立任何 per-job 目錄之前進行，解析失敗寫 doctor 並 `record_launch_refusals` 後維持 Ready | 編排者裁決：三項判斷接受——已收取 job 的退出列只為 worktree 刪除條件 (1) 服務，沒有 runtime.json 代表已被隔離或從未 spawn，無需補列；未確認退出屬正常等待（Core 已收取、無人需要 doctor）；取消對已收取 job 無意義。解析先於建目錄的順序接受（避免留下準備殘留）。另：後續包在 `tests/common/daemon.rs` 新增的 DaemonProcess 守衛與 WP10 分支的同名守衛並存，WP10 併 feature 時以 WP10 版本（含停止真 Core）為準，後續包的測試改用之。 |
| m3-wp13-r4-rulings（2026-10-13） | astra 對 WP13 第 2 輪（2 medium；R1-1～R1-3、R1-5、R1-8 確認落實）：(1) doctor 的檔案系統掃描把「整個 worktree_root 位於主 checkout 之下」當成主 checkout 子樹整個略過，repo 內的 worktree_root（例如 `repo/worktrees`）內的孤兒永遠回報 0；(2) F-CLI3 的測試只斷言回答進入待處理就結束，沒有啟動 Core，移除 Core 的回答消費迴圈測試仍過 | 編排者裁決：(a) 「主 checkout 永不列為候選」與「管理目錄要不要遍歷」分開判定：worktree_root 位於 repo_dir 之內是合法配置（例如 repo 內的 `.thala/worktrees`），掃描一律遍歷 worktree_root；排除的只有 canonical 主 checkout 本身（含其 `.git`）與任何包含主 checkout 的祖先目錄，symlink 別名以 canonical 比對。此規則同時適用 WP13 的 doctor live 計數與 WP12b 的 `worktree_reconcile`（m3-wp12b-r7-rulings (b) 的「repo_dir 位於 worktree_root 內 → 不搬不刪不 prune」維持；反向配置不得整個略過）。補測：repo_dir=repo、worktree_root=repo/worktrees、其中有未登記孤兒 → 計入並（WP12b）隔離；repo_dir 經 symlink 指向同一目錄的案例。(b) F-CLI3 `thala decide` 的測試必須驗到 Core 消費：保留「立即返回、outcome=None、decisions=0」的斷言後啟動真 Core，以有界等待分別驗證：有效問題 → outcome `applied` 且產生 origin 為 main_agent_cli 的 decision；問題已失效 → outcome `question_not_open` 且無 decision；兩案皆經 `thala status` 核對 outcome。 |
| m3-wp12b-r8-rulings（2026-10-13） | WP12b 第 6 輪整合：(1) `s17f_k6_core_crash_mid_harvest_retries_atomically_other_process` 在 HEAD 即失敗——測試清理 helper 對 core-runtime.json 記錄的 pid 送 SIGKILL，而該 pid 正是暫停在切點的 Core，退出碼成 9 而非預期的 SIGABRT 6；(2) 切點暫停握手的環境變數原在 `crash_point.rs` 直接讀取，違反 `daemon_reads_env_only_in_bin_main` lint，已改為 bin main 讀取後以 `arm_pause` 注入 | 編排者裁決：(a) `_other_process` 變體的流程固定為：切點 process 暫停 → 測試 kill 另一方 → 確認其死亡 → 寫 `<point>.release` 釋放暫停 → 等待原 process 以 abort（Linux SIGABRT）結束 → 重啟被殺者 → 共同斷言；測試清理 helper（`terminate_recorded_core` 等）不得對暫停中的切點 process 送 SIGKILL——以 `<point>.paused` 記錄暫停 process 的 pid，清理時排除它，或把清理排在釋放與結束之後。(b) m3-wp13-r4-rulings (a) 同樣適用 `worktree_reconcile`：worktree_root 位於 repo_dir 之內時仍遍歷 worktree_root，只排除 canonical 主 checkout 本身與包含它的祖先；補測 repo_dir=repo、worktree_root=repo/worktrees 內的孤兒被隔離。 |
| m3-wp7-followup-r2-rulings（2026-10-13） | astra 對 WP7 後續包第 1 輪（2 medium）：(1) candidate ref 解析失敗的分支每輪重試、不計入 `ensure_worktree_created` 的三次上限，第四輪以後仍持續呼叫 git；(2) root 測試 `c4_1302_uid_worktree_exec_installed_package_outside_worktree_is_history_only` 在 PATH 無 Python 時直接 return 計為通過（既有同型測試亦然），CI 以測試名計數會接受；另問已收取 job 跨 epoch 時退出列的 reason | 編排者裁決：(a) candidate ref 解析失敗計入同一 job attempt 的 launch 失敗次數（與 `ensure_worktree_created` 的三次上限同一計數）：第三次後停止解析與任何準備動作、維持 doctor `WorktreeAddFailed`、job 維持 Ready；補測第四輪不再呼叫 git。(b) 必跑的 root fixture 缺 Python 時必須失敗（`expect`／panic），不得以成功返回表示未執行；既有 `c4_1302_uid_worktree_exec_bootstrap_via_evidence_pipe` 的同型提前返回一併改為失敗；CI 的 ubuntu runner 本身提供 python3。(c) 已收取 job 補寫退出列的 reason：同 instance → `tree_exited`；instance 已改變（跨 epoch）→ `runtime_instance_changed`（與 §6.7、m3-wp7-r13-rulings (b) 一致），兩者皆以 launch envelope 的 instance 寫入。 |
| m3-wp7-followup-merge（2026-10-14） | WP7 後續修正包（m3-wp7-followup）合併記錄 | 內容：m3-wp12b-r6-rulings (a)(b)(d)（CurrentCandidate 以 live ref 解析為 commit 做 checkout；daemon 對已收取但無退出列的 launched job 補寫 `tree_exited`／跨 epoch `runtime_instance_changed`；WP7 fixture 盤點時戳改現在減 60 秒）、m3-wp7-followup-r2-rulings (a)(b)(c)（解析失敗計入 worktree add 的三次上限、root fixture 缺 Python 必須失敗）、F-1302-20 (b) root 測試。Claude Haiku 3 輪；astra 1 輪（2 medium 已修）；Sonnet 聚焦驗證 6 變異殺 5，存活者（recycled_by 檢查無測試）已補測 `m3_wp12b_r6_a_recycled_candidate_ref_is_doctor_and_not_launched`。一次性分支 CI 最終 run 38501427069：Linux（含 root 模式，新 root 測試實跑）與 Windows 皆綠。已知限制：三次上限的計數為 process 全域，daemon 重啟才重置（與既有 worktree add 上限一致）。 |
| m3-wp13-r5-rulings（2026-10-14） | Sonnet 對 WP13 合併前驗證（10 個變異殺 6）：存活 4 個皆為測試缺口——(1) 降級一致性測試的 fixture 沒有 core-tick.json／daemon-doctor.json，繞過 monitor 的檔案補入仍全綠；(2) 「無檔／損壞 daemon-ready」測試的資料庫沒有 runtime instance，無法區分「回 None」與「沿用舊 instance」；(3) `thala decide` 的形狀預檢（退出碼 3、不寫列）沒有測試；(4) refresh 測試的 scenario 設 `paid_call:false`，fake harness 不計數，零付費斷言恆真；另 2 項 minor（cancel 後無退出列計數斷言；`c3_1307` 15 秒絕對期限） | 編排者裁決：(a) monitor／降級一致性測試與「空白／損壞／無檔 daemon-ready」測試的 fixture 必須含 core-tick.json、daemon-doctor.json、有效的 daemon-ready.json，且資料庫先寫入一筆 runtime instance；斷言 status／doctor 兩邊逐欄相等，並在三種壞檔案下降級輸出的 runtime_instance_id 為 null（不得沿用資料庫舊 instance）。(b) `thala decide` 補形狀預檢測試：對題型不相容的回答（例如對 FinalApproval 題送 Select）→ 退出碼 3、`answer_requests` 無新列、無 decision。(c) refresh 的零付費斷言必須有鑑別力：至少一個 refresh 測試用未關閉 `paid_call` 的 scenario，並以 fake harness 的 argv 日誌斷言 refresh 只執行命令表內定義的免費命令（argv ⊆ 命令表）。(d) `thala cancel` 後斷言 `process_tree_exits` 的列數不變（CLI 不寫退出列）。(e) `c3_1307_long_job_does_not_block_control_plane` 的 15 秒絕對期限改為無進度期限（屬 WP10 的 regression 測試，由 WP10 整合輪承擔）。 |
| m3-wp10-r11-rulings（2026-10-14） | astra 第 3 輪（e9b8044）：(1) high：衝突 preview 寫完衝突 facts 後直接返回，沒有建立 temporary ref，M2 推導的衝突處理 builder job 以 `refs/thala/ship/...` 為 worktree 輸入，daemon checkout 必失敗；(2) high：新增的真 daemon C6 測試依賴 m3-wp12b-r6 (a) 的 CurrentCandidate checkout 修正，但該 HEAD 尚未併入 WP7 後續包（本機四項真失敗的根因）；(3) medium：`operation.rs` 把 base 到兩側的全部 diff 範圍包成單一 conflict hunk，衝突外的修改會被判在 hunk 內；(4) medium：跨平台 local gate fixture 的 `how_to_execute` 用裸 `true`，PowerShell 不支援；(5) medium：C6-7 的零呼叫斷言只看 launch 計數且 scenario `paid_call:false`，quota／discovery 呼叫測不到；另 (d) 的 crash 反例：衝突 intent 的 expected_result 為 None，中斷後對帳誤記 invalid-intent。Windows 第 2 輪（CI run 38500250638，67→7）：core.lock 強制鎖下讀取改在 Core 釋放後（已修）；其餘 6 項補診斷待 CI 定根因。 | 編排者裁決：(a) 衝突後 Core 以 git 操作（有 intent／result、可對帳）建立 `refs/thala/ship/<ship_candidate_id>` 指向 source candidate commit，衝突處理 builder 以此 ref checkout，衝突 hunks 由 ship facts 提供；preview 本身仍不改 ref。衝突 preview 的結果 tree 為 `git merge-tree --write-tree` 在衝突時輸出的帶衝突標記 tree，不得以 source tree 冒充。補真 daemon 測試：衝突後 builder 實際 launch。(b) WP10 併入 feature（97764da，含 WP7 後續包）後重跑 C6 真 daemon 測試；後續不得在未併入依賴修正的分支上宣稱測試已驗。(c) conflict hunks 取真正的衝突區段（merge-tree 衝突輸出逐段），保留分離 hunks，與 `resolution_diff` 同座標；補「兩側只在第 10 行衝突、修正者另改第 50 行 → 不在 hunk 內」反例測試。(d) fixture 的成功命令依 Shell 區分：Bash `true`、PowerShell `exit 0`，兩平台斷言相同。(e) fake harness 對所有 invocation（launch、quota、discovery）記 argv 日誌；C6-7 以 argv 日誌斷言 local gate 路徑沒有任何 harness invocation，與 m3-wp13-r5-rulings (c) 同法。(f) 衝突 preview 的 intent 必須帶可重做的 expected_result（preview 請求身分：source、target、strategy），對帳時重做唯讀 preview 並補寫結果，不得記 invalid-intent。(g) 接受第 10 輪自報的 (2)(3)：`git_operations.ship_candidate_id` pending 期間為 NULL、ID 由 immutable request 欄位（source、target、strategy，與 M2 `ShipCandidate::new` 同序列化）決定性重建、結果側 FK 成立——列為 M3 已知限制，M4 評估 DDL；無 sidecar 的 legacy pending 操作寬限從首次觀察起算，升級規則寫入 §7.10。(h) `git_operation_grace_secs` 目前為 Core 固定 120 秒、無設定欄位——接受，名稱改為「120 秒固定寬限」寫入 §7.10。 |
| m3-wp12b-r9-rulings（2026-10-14） | `s17f_6_cleanup_zero_after_real_claim_close`（真 daemon／Core 全流程）兩個阻擋：(1) fake harness 對 Claude 只印通用 `agent_model` 行，Claude adapter 只從 stream-json `assistant` 事件讀 observed model → reviewer 身分缺 → `Failed(ContractViolation)`、無 reviewer evidence（fixture 問題，已以 additive scenario key `claude_assistant_identity` 修）；(2) 結案後 builder worktree 的 `not_referenced` 永遠為 false：已收取的 unit-gate job 仍 `current=true` 且 `candidate_input` 指向 builder 的 candidate，而 M2 §10.2 條件 (4) 掃「全部 current job 的 candidate_input」不分狀態 → Cleanup Zero 無法達成；另約半數執行 review job 停在 ready 30 秒、derived view 顯示「等待 workspace 容量」（未確認是否同源） | 編排者裁決：(a) 條件 (4) 的參照掃描排除 `Terminal { collected: true }` 的 job——已收取的 job 已消費其輸入，候選的 commit 由 ref 保存，不再需要 builder 的 worktree；未收取（Ready／Launched／Terminal 未收取）的 job 仍算參照。改在 thala-domain `worktree_condition`，M2 §10.2 條件 (4) 的文字以本裁決為準（M3 §10.2 同步改寫）；補 domain 單元測試：已收取 gate 參照 → not_referenced=true；未收取 gate 參照 → false。(b) 「等待 workspace 容量」停滯：先確認容量計數是否把未刪除的 builder worktree 算入（m3-wp10-int-rulings F-CAP3：容量以 job 數計）；若 (a) 修後仍有停滯，記錄當時 SlotUsage 與 Ready 列，交 WP10 整合輪。(c) `s17f_6` 須連跑 3 次通過；worktree、e7 目標全綠。 |
| m3-wp12b-r10-rulings（2026-10-14） | astra 第 2 輪（2f1e583）：(1) high：收取端對存在但不可讀／損壞的觀測檔直接 return 當成無觀測（r7 (d) 只做了寫入端上限）——WP10 第 9 輪已在 `harvest.rs` 落實 Failed(BranchMutation)（astra WP10 第 3 輪確認），WP12b 併入 WP10 後即解；(2) medium：store `cleanup_candidate_references` 的兩段 SQL（candidate_input、ship source）只看 is_current，跨 claim 的已收取 consumer 仍回傳 producer candidate → domain 的 r9 (a) 排除失效；(3) medium：K3、K4、K11 仍用 `assert_no_loss_no_orphan_without_cleanup_zero`（K3 未走 Core 收取、K4／K11 用 stub_core_harvest），殘留 Created worktree 也能通過；另：§10.2 條文 3058／3064 行仍寫 Core 載 facts 與舊 `append_worktree_event(Deleted)`，未同步 r7 (a) | 編排者裁決：(a) 兩段 SQL 同步排除 `state='terminal' AND terminal_collected=1`，保留未收取 job 與 ChildOutput 的保護；補跨 claim「收取前保留、收取後可刪」測試。(b) K3、K4、K11 改為真 Core 收取、daemon 退出確認與結案清理，使用完整共同斷言（Cleanup Zero＋實體 worktree 清空）；`assert_no_loss_no_orphan_without_cleanup_zero` 在 K 系列中不得再使用，移除該 helper 或限制為非 K 系列。(c) §10.2 條文同步 r7 (a)：四條件複查與 Deleted 事實由 daemon 以 store 原子入口 `append_worktree_deleted_if_deletable` 在一個交易內完成，移除舊的 `append_worktree_event(Deleted)` 描述。(d) (1) 在 WP12b 併入 WP10 後以 `tests/e7.rs` 的「隔離後觀測檔不可讀 → 收取 Failed(BranchMutation)」測試確認，不在 WP12b 另做。(e) 「r9 不等於允許丟棄待處置產出」：接受——條件 (3) 不承諾救回已寫 CandidateNotRetained 的內容，M3 不另訂保留契約，寫入 §10.2 條件 (3) 一句。 |
| m3-wp12b-r11-rulings（2026-10-14） | Sonnet 對 WP12b 第 9 輪（c365a21）合併前驗證：10 個變異殺 7；存活 (1) `append_worktree_deleted_if_deletable` 拆成「先複查、再無條件寫 Deleted」兩個交易仍全綠——同一 `BEGIN IMMEDIATE` 的性質沒有測試（現有 s17f_4 是循序，不是入口內雙連線交錯）；(2) `WorktreeCleanupFailed` 在目錄已消失時仍列為當前 doctor 項目也全綠——現有斷言只查 store 的 `load_doctor_facts`，它不產生這類項目（空斷言）；卡住 (3) K10 的 `daemon.wait()` 無逾時，切點未觸發時測試永遠等。另：K9 仍用 `stub_core_harvest`（三處）；K3／K4／K11 傳入的 produced_commits 為空，gc 後 tree 可讀是空檢查；cleanup 子模組 `register_succeeded_candidate_refs` 仍在（r7 (h) 待 WP10 併入後移除）。 | 編排者裁決：(a) store 入口加 test-support 暫停點（複查之後、寫入之前，與 `pause_after_worktree_observation_for_test` 同法），補雙連線交錯測試：第二連線在暫停期間派新 job 參照該 candidate → 入口必須回 StillReferenced 不寫 Deleted。(b) K10 等待 daemon 退出改為有上限（沿用 crash 系列的 30 秒有界等待），逾時乾淨失敗並印 daemon stderr。(c) `WorktreeCleanupFailed` 補測：注入 remove 失敗後由測試刪掉目錄，斷言當前 doctor（monitor／daemon 快照路徑，不是 store）不列該項、歷史仍在。(d) K9 三處改真 Core 收取（與 r10 (b) 同法）；K3／K4／K11 的 produced_commits 傳入 builder 真實 commit，使 gc 後 tree 可讀為實檢。(e) r7 (h) 的移除與 (1) 的 harvest fail-closed 確認留在 WP10 併入後的整合輪。 |
| m3-wp10-r12-rulings（2026-10-14） | astra 第 4 輪（bd79427，第 11 輪的衝突處理路徑）：(1) high：ship ref 指向 source commit，但 M2 推導仍以 ship 的 result_tree（帶衝突標記）形成衝突 builder 的 expected_build，收取時 actual_build（launch tree）不等 → HistoryOnly，衝突 builder 的成功產出永遠不被接受；(2) high：衝突 hunks 記錄衝突 tree 的行號，`resolution_within_hunks` 卻取修正後 diff 的 `+` 行號，座標不同會誤放行區段外修改、也會誤拒零長度插入；(3) medium：非 UTF-8 二進位衝突在 sentinel 之前就 Err，Core 每 tick 重試、沒有 conflict facts、不派衝突 builder；(4) medium：pending preview 對帳無條件重做 preview，source／target 物件已回收時 Err 早返回，操作永久 pending；(5) medium：衝突 result_tree 沒有 Git 保留根，gc 後無法算修正範圍；(6) medium：C3 F-R2 等待上限 120 秒但 fake harness 只保留 30 秒，長 job 退出後仍可假綠。規格項：衝突 builder 身分契約、ship ref 保留與回收責任、ref 格式 `<claim>/<ship>`、preview 輸入遺失的終止政策。 | 編排者裁決：(a) 衝突處理 builder 的 expected_build 以其 checkout（source candidate commit 的 tree）形成，不以衝突 result_tree；收取時 lineage 為 `ConflictResolution`（parent 為 source candidate、關聯 ship_candidate_id），不是 `JobOutput`——改 thala-domain 推導與 harvest，補 M2 fixture（衝突 builder 成功提交後被接受）。(b) hunks 與 `resolution_within_hunks` 統一用衝突 tree 座標（修正 diff 以衝突 tree 為基準計算），正確處理刪除與零長度插入；補經 `resolution_diff_checked` 的反例測試（第 10 行衝突、另改原第 14 行 → 區段外；只保留 source 文字 → 區段內）。(c) 非文字衝突：UTF-8 解碼前先判定二進位／不可解碼，持久化為非文字衝突 fact（既有 `[0,0]` sentinel 語意），衝突 builder 照常派出，由其 skill 處理。(d) pending preview 對帳：只有重做結果為 Succeeded／Conflict 才重建 ship facts；重做時 source／target 物件確認不存在（`git cat-file -e` 失敗且 ref 已不指向它）→ 持久化 `Failed` 結果（diagnostic 記缺失物件），不再 pending；暫時性 Git 錯誤才重試。(e) 衝突 result_tree 不另建保留 ref：使用前以固定輸入（source、target、strategy）重做唯讀 merge-tree 重建並核對 tree id 與 facts 相等，不等 → 保守轉 FinalApproval 並記 diagnostic；補 gc 後仍能計算 resolution_diff 的測試。(f) F-R2 的 fake harness 保留期限須長於測試總上限（≥150 秒），且在 B launch 與 monitor 回覆時斷言 A 的 harness 仍存活、terminal 未發布。(g) ship ref canonical 格式定為 `refs/thala/ship/<claim>/<ship_candidate_id>`；回收：claim 結案時 Core 的 ref 回收路徑一併涵蓋該 claim 的 ship namespace，寫入與 candidate ref 回收相同形式的事實——若需要新的 M1 DDL 或 M2 操作型別，改為記錄 M3 已知缺口交 M4，不在 M3 加 DDL。 |
| m3-wp12b-r12-rulings（2026-10-14） | astra 第 3 輪（8bcf329）：(1) medium：K9 的真 Core 收取完成後呼叫 `request_stop`，Windows 會寫 `core-stop` 旗標檔，後續 `spawn_core` 不清除 → 下一代 Core 發布身分後即因旗標退出、沒有 tick，切點握手與恢復斷言可假綠；(2) 規格矛盾：m3-wp12b-r11 (a) 要求「第二連線在暫停期間派新 job」，但清理交易持 `BEGIN IMMEDIATE` 寫鎖時第二連線無法提交——測試現在證明的是互斥（dispatch 等待、Deleted 先提交），不是交錯；(3) K10 的 30 秒為固定期限、無進度延長。 | 編排者裁決：(a) r11 (a) 改為以兩種序列分別驗證：dispatch 先提交 → 清理複查回 StillReferenced（既有 s17f_4）；清理先持鎖 → dispatch 在寫鎖上等待、Deleted 提交後才派工——測試須斷言第二連線確實在等待（busy／超時可觀察）且 job 列的 seq 大於 Deleted 的 seq；不得為了交錯敘述拆開原子交易。(b) 測試 helper 在啟動下一代 Core 前，先確認上一代已退出並清除該 state_dir 的 `core-stop` 旗標（Unix 亦同步處理，行為一致）；切點握手核對本次 Core 的 PID 與存活，恢復斷言要求本次 Core 至少完成一次 tick（core-tick.json 由本次 PID 寫出）。(c) K10 等待改為無進度期限（daemon stderr／store 新列有進度即延長，停滯上限 30 秒、總上限 120 秒）。 |
| m3-wp10-r13-rulings（2026-10-14） | astra 第 5 輪（2b09607）：(1) high：active ship 選擇先取 lineage 指到的舊衝突 ship S0，修正 R 之後形成的新 ship S1 永遠不被選到；(2) high（bd79427 既有）：ShipCandidate gate job 同時有 candidate_input 與 ship_candidate_input，`evidence_source` 優先回 Candidate，integration gate 要 IntegrationTree 而 Candidate 沒有 → collected 卻無 evidence → 驗收 Missing → 同 stage 反覆重派（成功不計 retry）；(3) high（既有）：reviewer findings=[] 的 Pass evidence `criteria` 固定為空，domain 要求含驗收標準 id → AC 永遠 Missing → review 反覆重派；(4) medium：二進位判定只靠 UTF-8 解碼失敗，含 NUL 的合法 UTF-8 進 marker parser 後以不完整 marker 回錯；(5) medium：binary conflict builder 測試只斷言 ship id，integration gate 也帶 ship id 可假綠，且推導先要 integration evidence 才到衝突 builder；(6) medium：`cat-file` 退出碼 128 一律當物件不存在，I/O／權限暫時錯誤會被持久化為不可改寫的 Failed；(7) medium：Core 停止無法中斷單筆 harvest 的同步 Git 等待。 | 編排者裁決：(a) active ship 選擇：先取「current source 在目前 target 上最新形成的 ship」，沒有才沿 parent 鏈找尚待處理的衝突 ship；補 S0→R→S1 後推導 integration／merge 與多代衝突的 M2 fixture。(b) 有 ship_candidate_input 的 job，subject 與 surfaces 一律以該 ship 形成；補真 Core 收取 integration gate → Satisfied、下一 tick 不再派同一 gate 的測試。(c) reviewer Pass evidence 的 criteria 依 reviewer stage 的 acceptance_mapping 填入涵蓋的驗收標準 id（只填該 stage 負責且輸出有效的）；補真 reviewer 收取 → AC Satisfied、不再重派的測試。(d) 二進位判定在 UTF-8 解碼前做（含 NUL 或 git 的 binary 判定），非文字一律 [0,0] sentinel。(e) 未解決衝突的 ship 先派衝突 builder，integration gate 在衝突解決後才推導（衝突 tree 上的 gate 無意義）；binary builder 測試斷言 stage、Persona::Builder、expected_build，且不預灌 ship gate Pass。(f) 物件存在查詢改用 `cat-file --batch-check`，只有明確 missing 才為 false，其他錯誤保留 Err 重試。(g) Core 停止在 Git 子行程期間不可中斷——M3 接受為已知限制（停止延遲上限 = 單一 git 命令時長），寫入 §7.1 與 exit report；測試 helper 的停止等待用無進度期限。(h) 整體停止期限：接受 SQLite busy（120／600 秒）與 Git 子行程為例外，不另訂 10 秒整體上限。 |
| m3-wp10-r14-rulings（2026-10-14） | Sonnet 對 WP10（b2e95e4）合併前驗證：12 個變異殺 10；存活 (1) `missing_ref_grace_elapsed` 只拿掉「逾 120 秒」條件（只剩 ≥3 次）仍全綠——現有測試第 3 次呼叫剛好也逾 120 秒；(2) Core 各階段停止檢查與可中斷睡眠在 Linux 無測試能殺（Linux 停止走 SIGTERM）；另：`m3_wp7_runtime_epoch_gate_retries_after_live_job_exits_without_daemon_restart` 在未變異基準 6 次失敗 2 次；寫入者 lint `core_and_cli_do_not_call_runtime_writer_entry_points` 只列 5 個入口；§5.4 Core 欄未列 Core 實際使用的 `insert_decision`、`insert_plan`、`insert_candidate_ref`。 | 編排者裁決：(a) 補「已累積 ≥3 次但 now − requested_at ≤ 120 秒 → 不判 Failed」的單元測試。(b) 停止檢查的 Linux 驗證：加一個 Linux 可跑的測試——以 test-support 暫停點把 Core 停在 harvest 內的 job 邊界、送 SIGTERM／寫 core-stop、斷言 Core 在 ≤1 秒內退出（不等 tick 結束）；Windows 路徑由 CI 驗，exit report 註明。(c) epoch gate 測試偶發：允許只改測試（WP7 的測試檔）——等待改為無進度期限並在逾時印 daemon stderr；若加固後 10 次內仍失敗，視為 daemon 缺陷回報，不得放寬斷言。(d) lint 清單補齊所有 daemon 專屬寫入口（`record_launch_refusals`、`insert_worktree_intent`、`append_worktree_event`、`append_worktree_deleted_if_deletable`、`classify_worktree_directory`、`record_worktree_cleanup_failed`）；§5.4 Core 欄補列 `insert_decision`（planner 採納／CandidateNotRetained 決策）、`insert_plan`、`insert_candidate_ref`（r10 (a) 補登），附「依 m3-wp10-r14-rulings」。 |
| m3-wp12b-r13-rulings（2026-10-14） | astra 第 4 輪（d58d6a7）：(1) medium：測試 helper `spawn_core` 無條件清除 `core-runtime.json`，雙 Core 測試 `c8_second_real_core_exits_without_overwriting_runtime_identity` 在 owner 存活時啟動第二個 Core 會先刪掉 owner 身分檔而必敗（WP10 r14 已加 `spawn_core_beside_live_owner`，WP12b 併入即解）；(2) medium：兩序列測試的「第二連線在等待」只靠 300 ms 後執行緒未完成與一次同步 BEGIN 探測，保留暫停點、release 後提交再開第二筆交易寫 Deleted 的拆交易變體仍能全綠；(3) medium：`s17f_6` 新斷言只查 Gate evidence accepted，fixture 測試改成 panic 時 Fail evidence 也 accepted、斷言仍過。 | 編排者裁決：(a) 併入 WP10 c4a659e 後以 `spawn_core_beside_live_owner` 解 (1)，不另修。(b) store 入口加 test-support 交易計數器（`BEGIN IMMEDIATE`／`COMMIT` 次數，debug／test-support 才編入）：兩序列測試在暫停點斷言連線處於交易中（非 autocommit），放開後斷言從複查到 Deleted 之間 COMMIT／BEGIN 計數為 0；dispatch 端以 busy handler 回呼或 `SQLITE_BUSY` 計數證明確實遇到鎖等待。反向確認：保留暫停點的拆交易變體必須失敗。(c) `s17f_6` 斷言改為：unit-gate attempt 1 的 Gate evidence accepted 且 verdict 為 Pass、origin 為該 attempt、gate identity 正確；Reviewer evidence accepted、Pass、criteria 等於 review stage 的預期 AC；補負向確認（fixture 測試改 panic 時斷言必須失敗，再還原）。 |
| m3-wp10-r15-rulings（2026-10-14） | astra 第 6 輪（6050876，第 13 輪）：(1) high：衝突 ship S0 的解決候選 R 收取、AC 與 reviewer 通過後，Core 固定 DeterministicFallback，推導持續產生 `ConflictScopeNeedsApproval(S0)`；人工 Approve 寫出的 FinalApproval 綁定 S0.source 而非 R，該分支也不消費人工核准，形成新 ship 只在 `JudgmentOutcome::Adopted` 分支 → 衝突解決後永遠到不了新 ship 的 integration gate；(2) medium：二進位判定只看結果 blob 的 NUL／UTF-8，`.gitattributes merge=binary` 的衝突若內容為合法 UTF-8 且含單獨一行 marker 會被文字 parser 判 incomplete markers；(3) medium：`cat-file --batch-check` 對 `<id>^{commit}` 的 ambiguous／型別錯誤回 exit 0 的 `missing`，被當物件不存在而寫不可改寫的 Failed。規格項：§「衝突範圍 Approve」宣告支援但未閉合；「最新形成」實際為 `(created_seq, id)`（Core 重建時為 requested_seq）排序。 | 編排者裁決：(a) `ConflictScopeNeedsApproval` 的回答綁定解決候選 R（decision 寫出的 FinalApproval 以 R 為 subject，記 ship_candidate_id＝S0）；推導消費對 R 有效的 FinalApproval（或 Adopted）後走同一條「形成新 ship S1（source＝R，target 不變）」路徑；R 被 supersede 或出現更新的解決候選時該核准失效並重新提問。補真 Core 測試：衝突 → 解決候選收取 → review 通過 → Approve applied → S1 形成 → integration gate 派出且問題不再出現。(b) 非文字衝突的判定以 Git 的衝突型別為準：`merge-tree --write-tree` 的衝突資訊檔（`.gitattributes` `merge=binary`／`-text`、模式為二進位、或 `git check-attr merge <path>` 回 binary）先判為非文字 → sentinel；其後才做 NUL／UTF-8 判定與 marker 解析；補 merge=binary＋合法 UTF-8＋不完整 marker 的 fixture。(c) 物件存在查詢：以原始物件 id 查 `--batch-check`，再驗證型別為 commit；ambiguous、型別不符、exit 0 但 stderr 有錯誤一律保留 Err 重試，不得判 missing；補 ambiguous／型別錯誤／stderr 錯誤三個真 Git 案例。(d) 「最新形成」定義為 `(created_seq, id)` 最大（Core 重建時為 requested_seq），寫入 §7.10；接受。 |
| m3-wp12b-r14-rulings（2026-10-14） | WP12b Windows CI r4（run 38535564299）：路徑／e7／f_w1 類已清；剩 crash.rs K 系列、f_w4 replay、WP7 s11_7 共 18 項的共同診斷：launch 的 `shell_program=C:\Windows\System32\bash.exe`——wrapper 在 Windows 把 Shell::Bash 解析成 WSL 啟動器（runner 無 WSL 發行版），harness 子行程靜默失敗、沒有 exec.count、terminal 無 marker → `Failed(Unknown)`／crash point 未達。 | 編排者裁決：(a) 產品端（wrapper 的 shell 解析，WP6 檔案允許最小修正）：Windows 上 `Shell::Bash` 只接受設定的工具目錄（Git for Windows 的 `usr/bin/bash.exe`／`bin/bash.exe`）解析到的 bash，絕不使用 `System32\bash.exe`；找不到 → launch 以 `config_invalid`（既有退出碼）拒絕並寫 doctor「Windows 無可用 bash」，不得靜默。(b) 測試 fixture：真流程／crash 系列的 gate 與 harness 命令依平台選 Shell（Windows 用 PowerShell，命令 `exit 0`／對應 pwsh 語法），與 m3-wp10-r11 (d) 一致；fake harness 在 Windows 以 `.exe` 直接執行不經 shell 時維持現狀。(c) 補測試：Windows 交叉編譯可通過、Linux 以 cfg 驗證解析規則（給定工具目錄無 bash → 拒絕）。 |
| m3-wp10-r16-rulings（2026-10-14） | astra 第 7 輪（1d57551，第 14 輪）：(1) high：`ConflictScopeNeedsApproval` 問題只帶 S0、回答請求沒有 R；使用者看到 R1 的問題後 R2 收取並通過 review，延遲送出的舊 Approve 仍被視為有效並重綁到最新 R2，寫成對 R2 的 FinalApproval（未經使用者確認）；(2) medium：二進位衝突判定只看檔案 mode、`merge=binary`、`text=unset` 與結果 blob，Git 以 binary driver 處理的 `-merge`（check-attr 回 merge=unset）與「任一輸入為二進位、結果保留 target 合法 UTF-8」兩案仍進 marker parser 回 Err；屬性來源 check-attr 未固定到 source／target，bare 與 worktree 佈局未保證一致；(3) medium：新增的真 Core 端到端測試預寫 `Terminal{collected:true}`、AcceptanceRecord 與 review evidence 後才啟動 Core，解決候選與 review 的真實收取路徑未被驗證。規格：§「衝突範圖 Approve 來源」仍寫「同上」。 | 編排者裁決：(a) 問題與回答契約綁定解決候選：`ConflictScopeNeedsApproval` 攜帶 `(ship_candidate_id=S0, resolution_candidate=R 的 candidate identity)`；`answer_requests` 記錄同一組；消費時核對「目前解決候選 == 回答所綁的 R」，不符 → `AnswerNotApplicable` 並以新 R 重新提問；舊回答不得重綁。影響 domain（question／decision）、store（回答驗證）、CLI（decide 原樣傳遞問題所帶的 R，不自行挑選）。補 Core 回歸測試：R1 問題 → R2 收取並通過 review → 送 R1 的舊 Approve → 被拒、出現 R2 的新問題。(b) 非文字衝突判定順序：先解析 `merge-tree --write-tree` 的衝突訊息（`CONFLICT (binary)`／對應資訊）；再查三方輸入（base／source／target blob）任一為二進位（`git diff --numstat` 的 `-` 或 NUL 掃描）；再查屬性（`merge=binary`、`-merge`＝merge unset、`-text`），屬性以 `git check-attr --cached`（index／tree 固定於 target）取得，bare 與 worktree 一致；最後才 marker 解析。補 `-merge` 與輸入側 NUL 兩案，bare 與 worktree 各一。(c) 端到端測試不得預寫收取結果：fake builder（衝突解決候選）與 fake reviewer 的結果經真 Core 收取形成 candidate、ConflictResolution lineage、review evidence 與 acceptance，再送 Approve → S1 → integration gate 派出；保留既有後半段斷言。(d) 規格 §「衝突範圍 Approve」文字改為「subject＝解決候選 R，記錄 ship_candidate_id＝S0，回答綁定 R」。 |
| m3-wp10-merge（2026-10-14） | WP10（Core tick 迴圈與收取：core_loop、harvest、thala-core bin、1302 量測整合、C5 身分、gate bootstrap、§7.10 git 操作與衝突處理）合併記錄 | 歷程：Codex builder 15 輪（r1～r7 功能、r8～r10 整合、r11～r15 對抗修正）＋Claude Haiku 本機診斷 10 餘輪（真 daemon 測試 fixture、Windows r2～r4、閘門競態、wrapper 子行程）；astra 對抗審查 7 輪（r1 6 項→r7 3 項；裁決 m3-wp10-r6／int／r7／r10／r11／r12／r13／r14／r15／r16）；Sonnet 合併前驗證 2 次（12 變異殺 10→缺口補齊；12 變異全殺）；astra 第 8 輪（7d2611e）無新發現。衝突路徑端到端證明口徑：預置來源候選與 S0 evidence → 解決候選 R 經真 Core 收取與 review → Approve → S1 形成 → integration gate 派工（非執行完成）；CLI decide 傳遞問題所帶 R 由 WP13 承擔。本機 test-support 全套綠（623～675 過、0 敗、無殘留 Core）；一次性分支 CI：Linux 自 r4 起連續全綠（含 root），Windows 自 67 敗→r7 起只剩非 WP10 間歇項→r11（6f6a4b7，run 38553247209）兩平台首次全綠；r12（7d2611e，含第 15 輪，run 38559174870）兩平台全綠；精確 head 的 r13（acc1669，run 38561253868）Windows 全綠、Linux 敗於 test-support clippy（helper 加固引入，590d14c 修）；r14（590d14c，run 38565162777）Linux 全綠、Windows 只敗已知間歇 s11_12_daemon_startup_inventory（WP7／WP8 啟動盤點，WP12b 已改 60 秒等待）；合併以 r12 兩平台全綠的產品碼為準，feature CI 為最終驗證。真缺陷修正：保留的 Ready stage 重複派工（同 stage 雙 Ready → 原列被 supersede）；epoch 閘門對已收取 job 無退出列即放行；Core 停止不可中斷；Windows 替換 Core 讀到殘留 core-stop／身分檔；Windows 上 Core 身分／tick 檔讀者 share mode；harvest 的 worktree 路徑比對未正規化；衝突處理路徑（ship ref、hunk 座標、二進位判定、preview 對帳終止、result_tree 重建、active ship 選擇、ship gate subject、reviewer criteria、核准綁定解決候選）。已知限制／交 M4：Core 停止在 Git 子行程期間不可中斷（§7.1）；`git_operations.ship_candidate_id` pending 期間 NULL、ID 決定性重建；legacy pending 寬限自首次觀察起算；ship ref 回收需新 DDL／操作型別（M4）；F-T1 已刪；Windows 間歇：s11_2（WP7 憑證複製路徑）、s11_12_daemon_startup_inventory、c6_1（疑 8.3 短名，WP12b 併入後觀察）；ci_wrapper 子行程提早 drop TempDir 的測試未定位（diag.log 記父測試名）。測試裁決：s11_2 Windows 接受 Collected 或 AlreadyCollected（DB 已收取旗標為準）；c5 retry_after 窗 110..=120；c6_1 actions 期望兩行（projection 固定文字）。 |
| m3-wp12b-merge（2026-10-14） | WP12b（worktree 清理：§10.2 四條件刪除序列、`WorktreeCleanupFailed`、reconcile／隔離／prune、K 系列 crash 點、doctor 孤兒／殘留計數半邊）合併記錄 | 歷程：Codex builder 13 輪＋Claude Haiku 本機診斷 10 餘輪（s17f_6 真流程、Windows 第 1～6 輪）；astra 對抗審查 4 輪（裁決 m3-wp12b-r1～r14）；Sonnet 合併前驗證 1 次（10 變異殺 8、缺口已補）。本機 test-support 全套綠（692 過、0 敗、無殘留 Core）；一次性分支 CI：Linux 自 r2 起連續全綠（含 root）；Windows 31 敗→r13 首次全綠→最終 r14（46d5273，run 38573889778）兩平台全綠；HEAD 另含 CI workflow 的 debuginfo 設定合併（722f27c，無程式變更）。真缺陷修正：已收取 job 仍算 candidate 參照（domain 條件 (4)＋store 跨 claim SQL）；fake harness 對 Claude 不發 `assistant` 事件；真流程 fixture 的 gate 無 `runner=cargo-test` 永不綁 BuildId（s17f_6 停滯根因）；Windows：`Shell::Bash` 解析到 System32 的 WSL 啟動器（產品：只用工具目錄的 Git bash、否則 config_invalid＋doctor）、8.3 短名 vs git 長名、daemon spawn Core 前不清殘留 `core-stop`（產品：spawn 前刪旗標）、reap Core 的存活判定、路徑比對正規化。已知限制／交 M4：`register_succeeded_candidate_refs` 替代路徑已移除（r7 (h)）；ship ref 回收交 M4（見 WP10）；s11_12_daemon_startup_inventory（WP7／WP8）Windows 間歇。測試裁決：K 系列不得用免 Cleanup Zero 的 helper；交錯測試以兩序列＋交易計數器驗證；K10／啟動盤點等待改無進度期限；monitor Windows 取消測試窗 250 ms。 |
| m3-wp13-merge（2026-10-14） | WP13（CLI 與 doctor：`src/cli.rs`、`src/bin/thala.rs`、F-R3～F-R5、F-CLI4、`validate_submit`）合併記錄 | 歷程：Codex builder 6 輪＋Claude Haiku 整合輪（F-R3 暫停 hook、Windows 第 1～2 輪、daemon 盤點不吞錯、decide R 傳遞測試）；astra 對抗審查 3 輪（8→2→0；裁決 m3-wp13-r1～r5）；Sonnet 合併前驗證 2 次（10 變異殺 6→缺口補齊；8 變異全殺、approve）。本機：cli／capacity／regression／cancel／lifecycle 目標全綠；一次性分支 CI：r7（9aa34c5＋Windows r3，run 38571431947）與 r8（run 38573899593）Windows 皆全綠、Linux 因 runner 磁碟（ld SIGBUS）失敗；最終 r10（f5e63fc，run 38588044899）兩平台全綠；本機全套 740 過（唯一偶發 c6_eight_claims_parallel_tick_budget 單獨 3/3 過）。真缺陷修正：Windows 盤點環境建構失敗被吞成空快照（refresh 退出碼 4「盤點環境不可用」＋doctor；daemon 定期盤點保留上次快照）；doctor 在 Windows 測試 PATH 無 git；status helper 殘留 core-stop；F-R3 改用收取前暫停 hook（跨平台）。裁決落地：claim id 安全邊界在 domain 與 CLI 兩層；status 不自行推導、降級與 monitor 共用組裝；decide 形狀預檢退出碼 3 不寫列、原樣帶問題所綁解決候選 R；cancel 不寫退出列；refresh 只跑命令表內免費命令（argv 日誌驗證）；doctor live 計數排除 canonical 主 checkout；8 份內建 workflow identity 等於既有 hex。已知限制：F-R3「exit 一定有」以 store `process_tree_exits` 為準、status 在收取前顯示 durable Launched（§8.7）；`wait_with_progress` 無總上限（進度值有限）；壞 daemon-ready 只驗降級路徑。 |
| m3-e8-thala-usage | 2026-10-15 | E8 第 4 項 Thala usage 交付（§9.7）：薄 skill `thala-usage` 登記進 canonical store 與固定副本，清單 7／7 registered，`digest_linux`＝`digest_windows`（純文字、無執行位）。Sonnet 審查 5 項文字與實作不符（status 待答問題無獨立清單、`decide` INDEX 為「請主 agent …」下一步項目的序位；`--text` 標籤與預設 JSON 欄位對照；agent 列「尚未觀測」vs skill「尚未盤點」；doctor 標籤「job 狀態無法判定」「Core 重啟次數耗盡」；revise 退出碼 2 與 SubmitRecord 欄位）全部修正後重算 digest。E8 (2)(3) Linux 實機驗收（owner canonical store、tmp 設定檔、不起 daemon）：九個 entry Valid、兩次掃描相同且等於清單值 → E8 完成（Windows 以 CI 固定副本為證）。E4 維持未完成：L2061「不跑真 agent」屬計畫 M1 列，M3 依 §14.1 第 53 項 fail-closed 需每個 `dispatch_enabled` harness 的真實證據。 |
| m3-e4-prep-rulings | 2026-10-15 | 修訂 m3-wp7-r2-rulings (a) 的段落順序：於 Required skills 之後插入 Skills，其餘不變。E4 前置（真實 harness 首跑前的兩個缺口，編排者裁決）：(a) **prompt 必須交付 skill 位置與回報契約**——`build_prompt` 於「# Required skills」後新增「# Skills」段：skill 掛載目錄絕對路徑（與 `THALA_SKILLS_DIR` 同值；每個 skill 在 `<目錄>/<name>/SKILL.md`）、本 job materialized 的每個 skill 之 name 與 digest、依 harness 表 `skill_usage_reporting` 二擇一的回報指示（須回報：輸出檔頂層 `skill_usage_reported: true` 與 `used_skills: [{name, digest}]`，只列實際讀取並依循者，可為空；不須回報：禁止加入這兩鍵）。原 prompt 只列 required skill 名稱，真實 harness 無從得知掛載位置與回報格式（§9.6 的交付前提）。(b) **collect 自 payload 移除回報鍵**——`collect_for_harness` 與 fake adapter 取出 `used_skills`／`skill_usage_reported` 後，從回傳 payload 頂層刪除這兩鍵；否則 `Plan`（`deny_unknown_fields`）在 `skill_usage_reporting=true` 的 harness 下永遠採納失敗（planner 鏈斷裂）。測試 `s9_6_collect_strips_skill_reporting_keys_so_plan_payload_still_adopts`、`s9_6_prompt_lists_skill_mount_materialized_digests_and_reporting_branches`。回報仍為 harness 自報（§9.6 現況），機械觀測（解析 tool 事件）列 M4 待辦。(c) Core 每 tick 對每個開放 claim 以 live 分支 tip 同步 `GitTargetTip` snapshot（`sync_target_tip`，先於 `bootstrap_gates` 與 facts 載入；m1 §6.2-3：live 值為 authority，snapshot 為 facts、`checkout_for_job` 與 ConflictScopeNeedsApproval 讀取的提示）。同一 (repo, branch) 的最新列 digest 與 live tip 相同則不寫；不同則以 `insert_snapshot_if_changed` 寫新列，去重鍵為 (repo, branch)，多 claim 位於不同分支時不互相翻轉。分支讀不到（不存在或 git 失敗）時略過、不寫，claim 維持受阻；診斷每個 claim 只在狀態變化時印一次。已接受風險（2026-10-15 Sonnet 複審，編排者裁決）：`tip()` 忽略 repo，submit 與同步皆不比對 `claim.repo`；M3 的 daemon 設定無 repo id（`DaemonConfig` 無 repo id），daemon 只服務 `repo_dir` 指向的單一 repo，`claim.repo` 即視為該 repo。多 repo 支援（含 repo id 與比對）列 M4。隔離（isolated）過的 GitTargetTip 之後以 live tip 重建，屬有意行為。 (d)（2026-10-15 E4 實機 job 實證，編排者裁決）：出貨表 codex、claude 的 `skill_support` 更新為 `materialized_directory`、`skill_usage_reporting` 更新為 `true`；`launch_argv` 加入權限旗標——codex `--sandbox workspace-write`、claude `--permission-mode acceptEdits --add-dir {skills}`，無旗標時 harness 無法寫入 payload.json（實機 attempt 失敗或 contract_violation）。實跑另證實三項 M4 部署約束：(1) job HOME 不得位於 `.claude/` 目錄下，Claude Code 視為敏感路徑拒寫；(2) daemon 執行中若二進位被重建，`/proc/self/exe` 變為 (deleted)，wrapper spawn 得 ENOENT（M4 以固定 image 即免；本機需使用固定副本）；(3) `retry_limit` 語意為允許的 attempt 總數，0 表示不可執行，README 與 §10.7.2 submit 說明已註明。 (e) 測試裁決：`s11_cancel_after_daemon_restart_uses_durable_identity` 重啟後的 daemon 執行真 Core，Core 可能先於 stub 收取（與 s11_2 同一競態，沿用 m3-wp10 測試裁決）：第一次 stub 收取接受 `Collected`｜`AlreadyCollected`，第二次必須為 `AlreadyCollected`（CI r3 Linux 偶發，本機 5／5 過）。 |
| m8-conflict-approval-rulings（2027-01-02） | issue #231：解法超出衝突範圍、檔案只設 `-text`，或衝突內容無法重建時，問的是 `FinalApproval(S0)`。核准綁在衝突前的 source candidate，不對應解法 R，同一題無止境重問。另外，第二次解衝突的 builder 從 R 開始，和 `expected_build`（source candidate）不符，產出一律只留作歷史。 | owner 授權：(a) 上述情形改問 `ConflictScopeNeedsApproval{S0, R}`，核准後以 R 重新形成 ship candidate 並重跑 gate，仍不問判斷服務。取代 m1 §9.6 第 3 點與 m3-wp10-r12-rulings (e) 的 `FinalApproval`。五個凍結測試的預期隨之調整，登記於 `m5_chd12_allowed.json`。(b) 駁回時記下 R 與理由，builder 依理由重解，不結案。資料庫 kind 沿用 `reject`，不改 schema。(c) 非文字判定不再包含 `-text`，取代 m3-wp10-r16-rulings (b) 的這一項。Git 對 `-text` 仍做文字合併。(d) 衝突 builder 一律從 source candidate 開始，和 m3-wp10-r12-rulings (a) 一致。 |

---

## 15. 審查回應（對抗審查 findings 逐條處置）

成立者已修進對應章節；本表列判定、處置落點與（若有）偏離 finding 建議之處。編號依 findings 清單順序（1～16 correctness、17～39 implementability、40～51 plan-conformance）；第 52 列起為 Codex gpt-6-astra 對抗審查第 1 輪（「astra r1-1～r1-21」為 findings 依原清單順序，「astra r1-Y1～Y7」為 YAGNI 刪減建議，最後一列為「需 owner 裁決」節），處置依編排者暫定裁決（fail-closed）；第 81 列起為第 2 輪（「astra r2-1～r2-9」依原清單順序，第 90 列為「需 owner 裁決」節）；第 99～113 列為 astra 依威脅模型 A 的審查（「astra threat-A 1～13」依原清單順序，第 112、113 列為「需 owner 裁決」兩項的編排者暫定）。判定前以 repo 現況複核關鍵事實（2026-10-10，`m2-adv-admission` worktree）：`crates/thala-domain/src/budget.rs` `ledger_apply` 的轉移表（None→Estimate、Reserve→Bind、Release 只接 Settle 且金額＝餘額）、`crates/thala-store/src/facts.rs:1079` 的全域 `observed_seq`、`crates/thala-domain/src/job.rs:278–284` 對任何 outcome 檢查 BuildId、0002 trigger `job_results_build_id_mismatch_is_history_only` 與 0003 trigger 的 `outcome='completed'` 條件、`crates/thala-domain/src/projection.rs:107` `admit(&NextStep, …)` 與 `NextStep::new` 公開構造子、`next_step.rs:4125–4139` 對 HistoryOnly(BuildId) 合成 ContractViolation、`git_operation.rs:32／:147` 的 `MergeReceipt`／`reconcile_merge`、0001 `budget_ledger.amount >= 0`。重複的 finding（1／17、3／40、4／19、6／12／23／42、8／27／28、10／20）合併處置、各自列出。

| # | finding | 判定 | 處置／理由 |
|---|---|---|---|
| 1 | gate exit≠0 被 classify_failure 判成 Unknown，gate Fail 的 evidence 永遠形成不了 | 成立 | §7.4.1 重排：gate 只適用第 1～7 列（無 terminal、解析、MAC、timed_out、skills_after、E7），其餘一律第 8 列 `Completed{Null}`，verdict 交 `gate_verdict_from_exit`；`classify_failure` 註解改為「只用於 Harness」（§4.4）。新增 `c4_379_gate_nonzero_exit_is_completed_with_fail_verdict`（§7.4.3、§12.2）。與第 17 條合併。 |
| 2 | C5「不可觀測 → ContractViolation」排在失敗分類之前，#1306 的可恢復錯誤被轉成 Semantic | 成立 | §7.4.1：Harness 的 `classify_failure` 為 Some（第 9 列）先於「observed None → ContractViolation」（第 10 列）；失敗時 resolved 取 observed 或 runtime 選定值。F-R1、F-C5-4 的 fake scenario 明訂失敗時不輸出 model（§7.5、§7.7）；新增 `c5_failure_without_identity_keeps_failure_class`（F-C5-6）。 |
| 3 | runtime instance 一變就直接 ConfirmedAbsent，不先確認舊 process 已不存在 | 成立 | 表 6-2 重寫（§6.7）：instance 不同仍以 env probe，只有死（Exited／ForeignProcess tree 0）才 Launched→ConfirmedAbsent、Ready→AbandonUnlaunched；Alive／Unreadable → KeepForDoctor（doctor 沿用 `JobUndetermined`，detail 說明 epoch）。另採第 40 條的 daemon 閘門（§6.8）：新 instance 只在舊 job 全部確認不在、退出列寫入後才寫入，避免 M1 `liveness` 對新 id 立即回 Impossible。F-P4 property、F-RI2 期望改寫；新增 F-C8-C2、F-RI2(b)。Windows epoch 改用登錄檔開機計數 `BootId`（偏離 finding 建議的 NtQuerySystemInformation：可用 `RegGetValueW` 取得、無需 ntdll 綁定），spike `spike_windows_boot_id_stable_within_boot`、F-RI4；§0.5-19、Q-18。 |
| 4 | ledger 流程違反 M1 ledger_apply 狀態鏈 | 成立 | 採 finding (a)＋(c)，(b) 擇「不改 M1」的合法路徑（同第 19 條建議）：dispatch 寫 Estimate→Reserve；supersede／close 對未 launch 列走 Bind→Settle(0, `…:superseded`)→Release；launch 與 supersede 競態時照實寫 runtime 欄、不寫 Bind、同交易寫取消要求；harvest 只在 reservation 仍 open 時寫帳（§5.4、§7.8、§4.11 `DispatchRecord`／`HarvestRecord`）。不採「新增 Reserve→Release 轉移」（M1 規則變更），列 Q-13 替代案。新增 `ledger_chain_dispatch_supersede_close_pass_ledger_apply`（F-B3）、`launch_after_supersede_does_not_bind_released_reservation`（F-B4）。 |
| 5 | 沒有 daemon 單例鎖，launch 迴圈也不排除 runtime 目錄已存在或 KeepForDoctor 的 Ready job | 成立 | (1) 啟動第 0 步 `daemon.lock`（create_new、inspect 判活，§6.1.1、§2.3）＋F-SD3 `s11_2_second_daemon_refuses_to_start`；(2) runtime 目錄以 create_new 建立、已存在則不 launch，本輪 KeepForDoctor／未完成搬移的 AbandonUnlaunched 排除（§6.3 第 1、4 步）＋F-L10 `s11_7_keep_for_doctor_ready_job_not_relaunched`；(3) daemon 驗 runtime.json 的 nonce 等於本次 launch.json（§6.3 第 7 步）。 |
| 6 | UID 分離模式下 builder 可在共用 .git 植入 hook／repo config，讓 root daemon 或 Core 執行 | 成立 | 新增 §6.9.4：所有 thala 端 git 呼叫帶 `core.hooksPath` 空目錄、`core.fsmonitor=false`、diff 類 `--no-ext-diff --no-textconv`、`GIT_ATTR_NOSYSTEM=1`；量測改用不套用 filter 的 plumbing（`ls-files -s`＋`hash-object --no-filters`）；`.git/config`、`hooks/`、`info/` owner＝Core UID、builder 唯讀，並納入 seed digest（E7 InputMutation）。thala-git 共用 command 建構列入 §13.2 第 8 列。新增 F-U7 `s11_6_builder_planted_hook_and_repo_config_never_executed_by_daemon_or_core`。與第 12、23、42 條合併。 |
| 7 | Linux 以 pgrp 判定 tree 已空：setpgid 就能逃出 | 成立 | tree 成員改以 session（stat 第 6 欄 sid）判定，wrapper 設 `PR_SET_CHILD_SUBREAPER` 收養脫離的子孫，kill 逐一處理 session 內每個 pgid／pid（§6.2.1、§6.2.3、§6.6.1、§4.3 `ProcessFacts`、表 6-1）；已知限制縮小為「setsid 且父行程仍存活」。新增 F-PT5 `linux_s11_2_setpgid_child_keeps_tree_alive_and_is_killed`（列入 E5）。 |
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
| 22 | WP6 的驗收 fixture 需要後續包才有的行為；wrapper 量測需要 WP5 | 成立 | WP6 驗收只留 wrapper／process tree 層斷言，F-H1、F-T1、F-X、F-PT1、F-P1、F-U1 的端到端半邊移到 WP7／WP10（F-T1 其後由第 74 條刪除，不再是任何工作包的半邊），§12.2 檔案欄標兩半；WP6 前置加 WP5（§13.1、§13.3、§6.2.2 驗收分層說明）。 |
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
| 52 | astra r1-1：人工確認不可觀測 job 後仍可能重派尚存活的工作 | 成立 | 編排者裁決 1：「未機械確認退出」另立為獨立的 durable 派工禁止條件 `stage_dispatch_holds`（`DispatchHoldReason::ExitUnconfirmed`／`ManualRecoveryUnresolved`），不靠失敗分類；manual_recovery 合成的 `ExecutorConfig`／`HistoryOnly(BuildId)` 不得經 SemanticRepair／ContractViolation 重派，須主 agent 回答 `BlockedResolved`（§4.4、§4.7 `manual_recovery_exits`、§6.7.2、§7.2.2、§7.4.1）。新增 F-K-confirm4（帶 expected_build、舊 process 存活的端到端）、F-K-hold；Q-41／Q-43 改寫為編排者暫定；§0.5-37。 |
| 53 | astra r1-2：rediscover 輸入遺失判定死亡所需的 tree 成員數 | 成立 | 擇「把 tree 狀態納入型別」：`inspect_outcome` 對 PID 已重用者依舊 tree 成員數分流——0 → `ForeignProcess`、>0 → `Alive`（kill 跳過該 PID）、不可讀 → `Unreadable`，因此 `ForeignProcess` 必為 tree 已空，`rediscover_decision` 只看 `InspectOutcome` 即可區分（§4.3、表 6-1、表 6-2 圖例）。新增 F-P7 `c8_pid_reused_tree_nonempty_or_unreadable_never_confirms_exit`（兩反例皆不得 Harvestable、ConfirmedAbsent 或清理）。 |
| 54 | astra r1-3：launch.json 寫入前的 crash 留下永久不可派工的 Ready | 成立 | 編排者裁決 1：launch 準備以 SQLite 的 Ready＋current 列為 durable 意圖、全部路徑由 `<job_id>@<attempt>` 確定性導出，launch.json 改為準備的最後一步（＝可能已 spawn 的界線）；新增「launch 準備恢復表」：runtime 目錄存在但無 launch.json → `AbandonUnlaunched`（runtime 目錄、job HOME、skill_mount 一併搬隔離目錄，worktree 依 SQLite intent 沿用）；`RediscoverFacts.runtime_dir_present`；表 6-2 第 4 列分流（§4.3、§6.3、表 6-2）。新增三個 `CrashPoint` 與 F-L12 `s11_7_crash_during_launch_preparation_resumes_or_reclaims`。 |
| 55 | astra r1-4：等待 runtime.json 逾時後未確認退出便允許重新 launch | 成立 | 編排者裁決 1：逾時後即使對 nonce 找到的 process 送 TERM→KILL，也**不搬目錄、不解除重派限制**；之後由 rediscover 依表 6-2（#5 Adopt／#14 AbandonUnlaunched／#15 KeepForDoctor）處置；nonce 掃描失敗、kill 失敗一律 KeepForDoctor（§6.3 第 7 步、§4.3）。新增 F-L13（wrapper 延遲寫 runtime.json）、F-L14（probe 不可讀）、F-L15（kill 失敗）。 |
| 56 | astra r1-5：exec 宣告與目錄位置不能證明實際執行的是 candidate | 成立 | 編排者裁決 2：不弱化 M2 §13.3——撤回 `exec=`／`artifact-dir=` 宣告式與 §0.5-20；gate 候選程式由受信任 gate runner（wrapper 內）解析並啟動：`CargoTest` 以 worktree-local target 建出測試產物、由 cargo JSON 產物清單取路徑，tree 已空後驗證在該 worktree target 內且本 attempt 建出並記 digest，再直接執行；`WorktreeExec` 直接執行 worktree 內 tracked 腳本；無法觀測 → `actual_build=None`（新型別 `GateRunnerKind`、`ExecutedArtifact`；`BuildLocationFacts` 改欄；§4.4、§6.2.1、§7.4.2、§7.9、Q-10、§0.5-31）。改檔後復原的防護由 UID 分離提供，同 UID 只承諾前後一致。新增 F-1302-11（宣告本地目錄但執行外部程式）、F-1302-12（改檔後復原）。 |
| 57 | astra r1-6：無 filter 的工作樹雜湊會把合法 CRLF checkout 判為變更 | 成立 | 編排者裁決 2：工作樹比對改為執行前受信任 checkout 的逐檔 bytes／mode 基準（`TrackedFileBaseline`、`baseline.json`、`LaunchRecord.checkout_baseline_digest`），與 tree identity 分開；不重算 blob、不啟用 clean filter（§2.3 thala-git `tracked_file_baseline`、§6.9.4 第 2 點、§7.4.2）。新增 F-1302-13 `c4_1302_crlf_checkout_unmodified_is_not_flagged`。 |
| 58 | astra r1-7：C5 的 model 身分仍可由語意 payload 自報 | 成立 | 編排者裁決 10：實際 model 只取自 harness 原生協定中的可信欄位（wrapper 擷取的 stdout 結構化事件，`identity_pointer` 重新定義），不得取自 payload；不可觀測 → ContractViolation；各 harness 的 `identity_pointer` 為技術事實，由 WP8 以已安裝 CLI 查明並附證據（§4.3、§4.9、§6.2.1 第 7 步、§7.5、Q-49）。新增 F-C5-8 `c5_payload_self_reported_model_does_not_override_native_identity`（原生 B、payload 自報 A → 拒絕）。 |
| 59 | astra r1-8：required skill 可藉回報不支援使用紀錄而漏驗 | 成立 | 編排者裁決 5：§7.4.1 第 10 列改為「required skills 非空且（`skill_usage_reported=false` 或缺任一 required digest）→ ContractViolation」，命令表宣告支援而 runtime 回 false＋空清單同屬此列；第 11 列加「宣告不支援卻回報 true → OutputInvalid」；`job_result_from_terminal` 加 `skill_usage_declared`（§4.4、§7.4.1、§9.6、Q-44）。新增 F-S15 `s9_6_required_skill_runtime_unreported_is_contract_violation`。 |
| 60 | astra r1-9：前後 digest 相等不足以證明執行期間 skill 不變 | 成立 | 編排者裁決 5：materialized skills 改放 job HOME 之外、祖先鏈 job 不可替換的受保護位置 `<skill_mount_root>/<job_id>@<attempt>/skills/`（`RuntimePaths.skill_mount_root`、`LaunchRecord.skill_mount`），adapter 以絕對路徑交付；HOME 慣例式 harness 不得宣告 `MaterializedDirectory`；同 UID 模式明列只提供前後一致（§4.2 `SkillSupport`、§9.4）。新增 F-S17 `s9_4_skill_snapshot_ancestor_replace_and_restore_refused`；F-S9 改為同 UID 版。 |
| 61 | astra r1-10：共享 refs 可寫權限使 builder 仍掌握 authoritative branch | 成立 | 編排者裁決 9：builder 不得寫任何 ref——以 detached HEAD checkout 與提交，收取前由 Core 讀 worktree HEAD 並以 `update_ref_cas` 建立／更新其分支 ref；`.git/refs`、`packed-refs`、`worktrees/`（目錄本身）、`config`、`hooks`、`info` 由 Core 擁有，builder 只寫 `objects/` 與自己的 `worktrees/<id>/`（§6.9.1、§6.9.4 第 3 點、§7.4.4、§10.1）。新增 F-W6 `e7_uid_builder_cannot_write_refs_or_worktree_metadata`（涵蓋 target、他 claim ref、switch-and-restore、add-use-remove）。 |
| 62 | astra r1-11：git 防護未涵蓋 checkout 的 smudge filter | 成立（同 UID 明列不防護） | 編排者裁決 9：UID 分離模式 `.git/config` 由 Core 擁有，job 無從植入 smudge／process filter（根治）；同 UID 模式明列 checkout 路徑不防護，只有量測路徑以 §6.9.4 第 1、2 點防護（§6.9.2、§6.9.4）。F-U7 加 `filter.x.smudge` 與長駐 `filter.x.process`，同 UID 版不再宣稱 checkout 路徑「從未被執行」。 |
| 63 | astra r1-12：pending Ready 沒有保留 slot，launch 也未重查容量 | 成立 | 編排者裁決 12：slot 佔用＝current Ready＋launched 且未收取（含未確認退出者，`SlotUsage`、`load_slot_usage`）；`dispatch_job` 交易內原子檢查全域／逐訂閱／worktree 容量（`DispatchOutcome::CapacityFull`）；daemon 為唯一 launcher，launch 前以 `launch_capacity_ok` 讀取判定；推導輸入不含本 claim 自己的 pending Ready（§4.4、§4.11、§5.4、§6.3 第 2 步、§7.2.3、§14.3、Q-46）。新增 F-CAP1（`max_concurrent_jobs_global=1`、兩張 claim 先 Ready 再啟動 daemon）、F-CAP2。 |
| 64 | astra r1-13：等待與不可用觀測缺少可實作的到期恢復規則 | 成立 | 編排者裁決 11：觀測帶 `observed_unix`／`valid_until_unix`（retry-after、reset、無 reset 時一小時），`effective_availability` 在載入時把到期失敗觀測視為未知並觸發免費重新盤點；`merge_discovery` 保證 Unknown 不抹除尚有效的失敗觀測；登入失敗同樣一小時有效（§4.2、§4.5、§8.1、§8.4、§8.5、Q-47）。新增 F-A11（無 quota 命令、無 reset 的一小時恢復）、F-A12（Unknown 不抹除）。 |
| 65 | astra r1-14：漏承接 M2 的第五個 fixture 寫入後門 | 成立 | 編排者裁決 14：`insert_evidence_fixture_accepted`（`write.rs:1201`，m2-adv-18）納入 `cfg(feature="fixtures")`、呼叫點 lint 與 production API 缺席檢查；行號依 2026-10-10 grep 更新（371／380／1177／1201／1287）；§0.2、§2.3、§5.6、§12.4 同步。 |
| 66 | astra r1-15：WP0 與 WP2 無法按契約獨立全綠 | 成立 | 編排者裁決 15：CI 門檻依實際交付階段啟用（WP0 只放當下可綠的步驟，WP6 啟用 test-support／root 模式／平台測試數，WP7 追加 `uid_daemon`）；WP0 不預建測試檔，fake harness 測試以檔首 `#![cfg(feature="test-support")]` 由交付包新增；`notifications_kind_known` guard、全部 producer 與舊測試（含 `kind='changed'`）修補同屬 WP4（§2.3、§2.4、§5.3、§12.5、§13.1、§13.2 第 3、4、9 列、§13.3）。 |
| 67 | astra r1-16：Deleted 後追加 CleanupFailed 違反既有 worktree 狀態機 | 成立 | 編排者裁決 13：保留 M2 狀態機；實體刪除失敗改記獨立的清理觀測表 `worktree_cleanup_failures`（insert guard：worktree 已 deleted），`Deleted` 事件即 durable 刪除意圖，§10.3 第 3 步重試（§5.2、§5.4、§10.2、§10.3、Q-48）。新增 F-W7 `s17f_4_remove_failure_after_deleted_is_retried_after_restart`。 |
| 68 | astra r1-17：status 同步 discovery 破壞故障隔離與兩秒回應 | 成立 | 編排者裁決 11：`thala status` 不 discover，立即回 durable snapshot 並標鮮度（`AgentStatusView.observed_unix`、`SkillStatusView.scanned_unix`）；刷新為獨立有限併發工作（daemon `src/discovery.rs`、`thala refresh`）；daemon 迴圈不等待 discovery timeout，launch 前額度重讀改為非阻塞（重讀完成前該 job 本輪略過）（§2.3、§4.8、§4.9、§6.1.1 第 7 步、§6.3 第 2 步、§8.1、§8.7、§10.7.4、§10.7.7）。新增 F-R5 `s11_12_stuck_harness_does_not_delay_status_cancel_or_other_launch`。 |
| 69 | astra r1-18：E7 只比較結束狀態，無法偵測換 branch 後復原 | 成立（同 UID 為契約降級） | 編排者裁決 9：UID 分離模式由權限保證（同 r1-10）；同 UID 模式明列只保證收取時一致，記為 E7 的契約降級並以 isolation level 標示（§0.5-33、§10.4、Q-34）。F-W6 補 switch-and-restore 與 add-use-remove 反例（UID 模式）；F-W1／F-W2 標明為同 UID 版。 |
| 70 | astra r1-19：本機 gate 仍依賴訂閱可用性，違反 minimal C6 | 成立 | 編排者裁決 3：以 additive 方式改 M1 選模——gate stage 以 `AgentModel::local_gate()` 產出 ReadyJob，不選 harness、不查 quota、不佔訂閱 slot；列 §13.2 第 13 列與 §1.4 第二個例外（§4.4 launch 重查例外、§7.5、§7.9、Q-29、§0.5-32）。新增 F-C6-7 `c6_local_gate_completes_when_all_subscriptions_unavailable`、回歸 property `s7_5_non_gate_stage_selection_unchanged`。 |
| 71 | astra r1-20：七個合法骨架與 status 確認不足以驗收 canonical skill 補齊 | 成立 | 編排者裁決 6：E8 由 owner 的 custom-skills repo 交付真實內容；本機現況只有 preflight-ci 與 typesafe-ai，五項待產出；規格只定義驗收（清單＋digest 固定副本＋逐項能力簽核），真實內容交付前 E8 保持未完成，骨架測試撤回（§1.3、§9.7、§12.3、Q-14）。測試改名 `s9_2_canonical_skill_pinned_copy_matches_manifest`，只在內容交付後新增。 |
| 72 | astra r1-21：所有 skill 檔案改成 0444 會破壞腳本執行 | 成立 | 編排者裁決 5：唯讀與不可執行分開——`SkillFileFacts.executable` 進 digest，materialization 依執行位設 0555／0444，執行後重算比對執行位（§4.6、§9.2、§9.4）。新增 F-S16 `s9_4_materialized_script_keeps_executable_bit_and_runs`。 |
| 73 | astra r1-Y1（YAGNI）：本機 Merge、V8 live 對帳、development 到 Done 劇本 | 刪除（延至 M4） | 編排者裁決 7：§7.10 Merge、`MergeReceipt` 保存、`v8_*` 三測試、`git_merge_local_cas_receipt`、plan 變體 `development_m3_local`、E0 走查兩測試、WP14 刪除；M3 出關＝E1～E7＋E8；E9 不升為出關門檻（Q-45）；crash 鏈改以 `thala cancel` 結案（§0.1、§0.2、§1.3、§1.4、§7.10、§10.5、§10.8、§12、§13、§14.1 Q-16／Q-37／Q-45、§14.2、§0.5-29、§0.5-30）。 |
| 74 | astra r1-Y2（YAGNI）：HMAC／terminal MAC | 刪除 | 編排者裁決 8：刪 `LaunchRecord.attempt_key`、`TerminalRecord.mac`、`hmac_sha256`、`terminal_mac`、§7.4.1 MAC 列、F-T1 與兩個 MAC 單元測試；寫入者邊界由 UID 分離與受保護 runtime 目錄提供；同 UID 不宣稱防偽並標 isolation level；F-T6 改為解析與身分先於 `timed_out`（§0.4 B-F、§4.3、§6.2.1、§6.9、§7.4.1、Q-36）。 |
| 75 | astra r1-Y3（YAGNI）：derived_views 欄位與 decide 的 CLI 等待 | 縮減 | 編排者裁決 8：`DerivedViewRecord` 只留下一步／問題／進度（刪 `facts_digest`、actions、diagnostic、launch 拒絕、pending launch；`claim_facts_digest` 與 `answer_question_not_stale_after_unrelated_claim_write`、F-CLI3c 刪除；`view_stale` 改為粗略提示）；answer_requests 兩段式保留，刪除 CLI 強制等待與 `AnswerError::ViewStale`（§4.8、§5.2、§5.4、§10.7.3、§10.7.4）。 |
| 76 | astra r1-Y4（YAGNI）：每 tick skill 全樹掃描 | 改為啟動時＋形成新 ReadyJob 前＋明確刷新 | 編排者裁決 8：Core 啟動時、形成新 ReadyJob 前掃描，提供 `thala refresh --skills` 與 status 鮮度；刪除 mtime 加速快取與每 60 tick 全量重算；F-L7 改以授權變更觸發（§7.1、§9.1、§10.7.7、Q-02、§0.5-34）。 |
| 77 | astra r1-Y5（YAGNI）：未採用備援的 Windows API 預載、已有行為測試的純字串 grep gate | 刪除 | 編排者裁決 8：刪 windows-sys 的 System_Diagnostics_ToolHelp feature 與對應 API 名稱；刪 `discover_cannot_reach_launch_command_builder`、`s15_1_monitor_server_does_not_reference_derivation`、`s17_2_discovery_and_fallback_share_one_table` 字串部分、`s7_2_core_loop_always_passes_git` lint 部分（各由行為測試或型別簽名取代）（§2.1、§2.4 第 6 點、§4.11、§8.3、§8.4、§11.1、§12.1 E）。 |
| 78 | astra r1-Y6（YAGNI）：手寫 CLI parser | 改用 clap derive | 編排者裁決 8：新增 `clap`（derive）依賴，理由：help 與參數定義同源、滿足 R-16，維護面最小（§2.1、§10.7.1）。 |
| 79 | astra r1-Y7（YAGNI 建議中「不宜刪」者） | 保留 | 依編排者裁決 8：answer_requests 兩段式保留（CLI 不得以投影作 authority）；isolated_snapshots 保留為最小隔離紀錄；subreaper 保留（承擔脫離原父行程子孫的回收）。 |
| 80 | astra r1「需 owner 裁決」節 | 處置 | 技術事實（執行檔、命令語法、輸出欄位、identity_pointer、skill 交付能力、Windows runner 版本與 toolchain）不交 owner：已查明者填入 §8.2，其餘由 WP8 以已安裝 CLI 查明；§14.5 改寫為只留政策項並附編排者預設（fail-closed）；後三項安全／活性矛盾（Q-10、Q-29、Q-41／Q-43）已以編排者暫定修進規格，不只是標「待複核」；pwsh ≥ 7.4 已由 owner 確認。 |
| 81 | astra r2-1：`BlockedResolved` 仍可放行尚存活的舊 process | 成立（部分偏離） | 編排者裁決 1：`ExitUnconfirmed` 只由機械退出證據（wrapper terminal、daemon 退出列、`liveness` Impossible）或 owner 的 durable 確認解除；`stage_dispatch_holds` 不讀 decisions，`BlockedResolved` 不解除；刪除 `DispatchHoldReason::ManualRecoveryUnresolved`。`Unreadable` 的 confirm-absent 不帶 `--accept-overlap-risk` 一律拒絕；帶旗標＝裁決 1 所列「owner 以 doctor 寫入 durable 確認」，明列為人工承擔重疊執行風險的契約變更（§0.5-38、Q-41、§14.5 第 5 項）（§4.3、§4.4、§4.7、§6.7.2、§6.8、§7.1、§7.2.2、§7.4.1）。F-K-confirm4 改為「回答後舊 process 仍活時不得派工、機械確認後才派」；F-K-confirm 拆 (a) 拒絕／(b) owner 旗標。偏離 finding 建議之處：保留 owner 旗標（裁決 1 明列此出口），但主 agent 的回答不再有解除效力。 |
| 82 | astra r2-2：UID 分離未阻止候選程式改檔後復原 | 成立 | 編排者裁決 2 的 UID 分離防護擴及被測來源：gate／reviewer worktree 由 Core UID 擁有、對 job 唯讀（含祖先目錄），cargo build 只寫 `<worktree>/target/`，build 後 runner 鎖定 target（`target/tmp/` 除外）再執行（§6.9.1、§7.4.2、§10.1）；builder 的合法修改另走 Core 形成 commit（第 83 列）。新增 F-1302-14 `c4_1302_uid_gate_cannot_modify_tested_module_execute_and_restore`；§0.5-39、Q-10、§14.4。 |
| 83 | astra r2-3：refs 唯讀不能禁止切換既有 branch | 成立（部分偏離） | 編排者裁決 9（E7 由權限保證）：`.git/worktrees/<id>/`（含 HEAD）亦歸 Core、對 builder 唯讀，切換在寫 `HEAD.lock` 的第一步即 EACCES；builder 不在 worktree 內提交，收取時由 Core 以 `form_worktree_commit`（parent＝`LaunchRecord.launch_commit`，決定性）形成 commit 後建 ref，再經 `CandidateChecks`（§2.3、§4.3、§6.9.1、§6.9.4、§7.4.4、§10.1、§10.4）。新增 F-W8 `e7_uid_builder_switch_and_restore_refused_at_switch`；F-W6 加 HEAD 寫入；F-W1 加自行提交；`workspace_violation` 加 `head_commit` 比對。偏離：裁決 9 的「以 detached HEAD 提交」與計畫 L1036「agent 輸出的 commit」改為 Core 代為形成（驗證鏈不變），記 §0.5-40、Q-34、§14.5 第 6 項；未採 finding 的 E7 降級選項。 |
| 84 | astra r2-4：`WorktreeExec` 只證明啟動腳本的位置 | 成立 | `WorktreeExec` 限 Python，必須宣告 `load-probe=python:<module>`；runner 以同一直譯器、環境、cwd 解析 `<module>.__file__`（m2 §13.3 L1651 之例），全部在 worktree 內才綁 build id；未宣告或不可觀測 → None（新型別 LoadProbeResult（r3 已刪）、load_probes 欄（r3 已刪）；§4.4、§7.4.2、§7.9、§0.5-41、Q-12）。新增 F-1302-16（正常綁定）、F-1302-17（worktree 外已安裝套件、未宣告 probe）。 |
| 85 | astra r2-5：CargoTest 沒有把 build 失敗納入 gate 結果 | 成立 | `BuildLocationFacts.gate_build_succeeded`：build 非零、signal、逾時或 `build-finished.success != true` → 不執行任何產物、gate exit 取 build 的 exit；矛盾 terminal（build 失敗卻 exit 0）→ `OutputInvalid`（§4.4、§7.4.1 第 3 列、§7.4.2）。build 失敗允許綁 build id 以形成 Fail evidence 觸發修補（永不 Pass）。新增 F-1302-15 `c4_1302_cargo_partial_artifacts_with_compile_failure_is_not_pass`。 |
| 86 | astra r2-6：WorktreeExec 的產物驗證條件互相排斥 | 成立 | `artifacts_verified` 依 runner 分別定義：CargoTest 要求本 attempt 建出且不在基準內；WorktreeExec 要求入口為受信任基準中的 tracked 檔（digest 相等、不要求本 attempt 建出）＋load-probe（§4.4、§7.4.2）。F-1302-16 驗正常 WorktreeExec 成功取得 build 綁定。 |
| 87 | astra r2-7：launch 容量契約無法由 `SlotUsage` 實作 | 成立 | 編排者裁決 12：`SlotUsage` 分列 pending Ready、未收取 launched、live／預留 worktree；新函式 `dispatch_capacity_ok`（預留總量）與改寫的 `launch_capacity_ok`（只計實際執行量）；§4.4、§5.4、§7.2.3、§0.5-42、Q-46 統一。F-CAP1 期望可達；新增 F-CAP3 `s7_2_capacity_tightened_existing_ready_advance_one_by_one`、`s7_2_dispatch_capacity_ok_table`。 |
| 88 | astra r2-8：觀測合併介面遺失額度資料 | 成立 | 新增 `merge_quota_observation`（作用於 Quota snapshot 的 `SubscriptionAvailability`，保留尚有效失敗觀測的全部時間欄）；`merge_discovery` 範圍收窄為登入；discovery 工作、launch 前重讀與 `thala refresh --agents` 以同一交易寫兩種 snapshot（§4.2、§8.1、§8.4、§8.7、§10.7.7、Q-47）。新增 F-A13 `s17_2_valid_rate_limit_survives_unreadable_quota_through_persisted_snapshot`（完整持久化流程）。 |
| 89 | astra r2-9：沒有 expected_build 的人工恢復仍無法解除既有 Blocked | 成立（部分偏離） | 撤回 manual_recovery 合成 `ExecutorConfig`（M1 `latest_stage_failure` 不讀 `BlockedResolved`，會永久停住）：退出確認（機械或 owner）後一律合成 `Failed(ProcessCrash)`，依 M1 走 Retry（expected_build 為 None）或 `HistoryOnly([BuildId])` → SemanticRepair（為 Some）；刪除 `job_result_from_terminal` 的 `manual_exit` 參數（§4.4、§6.7.2、§7.1、§7.4.1）。新增 F-K-confirm5 `c8_no_expected_build_job_continues_after_confirmed_exit`。偏離 finding 建議：不改 M1 失敗過濾（屬 M1 規則變更），改以「不合成 Blocked 類失敗」避開；M1 對真實 Blocked 類失敗的同一限制列 §13.6 與 §14.5 第 11 項交 owner。 |
| 90 | astra r2「需 owner 裁決」節 | 處置 | Q-41／Q-43：依編排者裁決 1，人工回答不取代機械確認；owner 旗標明列為契約變更（§14.5 第 5 項）。Q-10、Q-34：維持完整 #1302 與 E7、不降級，代價（gate／reviewer worktree 唯讀、Python load-probe、Core 形成 commit）列 §14.5 第 6 項；第 56、61、69 列（astra r1）標成立者本輪依第 82～84 列重新處置，不再宣稱已解決。既有出關政策：agy 只 discover（§14.5 第 2 項）、同 UID evidence 採信範圍（第 3 項）、canonical skills 真實內容與能力簽核（第 4 項）；E8 未完成前不得宣稱 M3 出關（§1.3、§12.3、WP15）。 |
| 91 | astra r3-1：Core 仍會撤銷等待容量的 Ready | 成立 | 編排者裁決 12：既有 Ready 的綁定有效性與暫時容量分開判定——新純函式 `capacity_neutral_facts`（容量欄中性化），Core 對有 current Ready 的 claim 另推導 `binding_actions`；`reconcile_pending_ready` 增加第三參數，綁定相同即 keep_pending，容量 Waiting 永不 supersede（原 JobRef 與 reservation 保留），容量只由 `dispatch_capacity_ok`／`launch_capacity_ok` 把關（§4.4、§7.1 第 4 步、§7.2.2 新增第 2 列、§7.2.3、§0.5-46、Q-46）。F-CAP1／F-CAP3 改為 Core 與 daemon 同時運行、表驅動 Core 先 tick／daemon 先 launch 兩種順序並逐 tick 斷言原 JobRef 與 reservation；新增 F-CAP4 `s7_2_capacity_wait_never_supersedes_valid_pending_ready`（domain 單元＋property）。 |
| 92 | astra r3-2：保護原 gitdir 沒有封住替代 gitdir | 成立（採 finding 的收窄選項） | 任意 builder shell 無法被機械禁止建立私有 gitdir 或設定 `GIT_DIR`，故不再宣稱完整阻止切換：§6.9.4 新增第 7 點——thala 端一律以 `--git-dir=<repo>/.git/worktrees/<id>`＋`--work-tree` 明確路由、不經 `.git` 入口；收取時驗入口（新欄位 `WorkspaceCheckFacts.gitdir_entry_intact`，不符 → `BranchMutation`）；E7 定義收窄為「authoritative branch／worktree 狀態不可改（權限）＋收取時入口與內容一致（比對）」，符合 L1036「builder 不掌握 authoritative branch control」字面；私有 gitdir 內的模擬切換＝工作樹內容編輯，經 Core 形成 commit（parent＝`launch_commit`）與 `CandidateChecks`（§4.3、§4.4 `workspace_violation`、§10.4、§0.5-43、Q-34、新 Q-50、§14.4）。新增 F-U12 `s11_6_thala_git_ignores_rewritten_gitdir_entry`、F-W9 `e7_uid_builder_alternate_gitdir_switch_and_restore_has_no_authoritative_effect`。交 owner 複核（§14.5 第 6 項）。 |
| 93 | astra r3-3：Core 代建 commit 可執行 builder 修改的 filter | 成立 | `form_worktree_commit` 改為不執行任何外部程式：不用 `add -A`，以 `ls-files`＋`hash-object -w --no-filters`＋`update-index --index-info`＋`write-tree` 形成 tree，未變更檔（bytes／mode 等於 `baseline.json`）沿用 parent blob、變更檔以原始 bytes 入庫；簽名增加 `baseline`；builder job 一律寫 `baseline.json`。checkout 無法避開 smudge／process，故 repo 有效 config 含外部 filter 驅動時不派需要 worktree 的 job（新 `DoctorKind::ExternalFilterConfigured`）（§2.3、§6.3 第 4c 步、§6.9.4 新增第 6 點、§7.4.4、§0.5-44、新 Q-53、§14.4）。新增 F-U11 `s11_6_core_commit_formation_never_runs_filter_script_modified_by_builder`（Core 預先設定 filter、builder 只改被引用腳本）與 thala-git 測試 `git_form_worktree_commit_never_invokes_filters_and_reuses_parent_blobs`。 |
| 94 | astra r3-4：chown 不能撤銷其他 job 已開啟的寫入能力 | 成立（部分偏離） | 未採逐 job UID（需 M4 candidate-test UID／部署帳號）或複製到受保護目錄（無法涵蓋測試以路徑 dlopen 的依賴）：改以 **UID 獨佔窗口**——UID 分離模式下 CargoTest gate 只在無其他同 job UID 的未收取 launched job 時 launch，其未收取期間同 UID 的其他 job 不 launch；runner 在鎖定 target 前與 run 前各做一次同 UID 程序掃描（四個 UID 欄），命中 → `artifacts_verified=Some(false)`、不執行。窗口內能對 target 取得可寫 fd 的只有本 gate tree，鎖定時該 tree 已空（§6.3 第 2 步、§7.2.3、§7.4.2、§4.4 `artifacts_verified`、§0.5-45、新 Q-51、§14.4）。新增 F-1302-18 `c4_1302_uid_same_persona_job_holding_target_fd_cannot_tamper`（兩個同 persona job 並行、預先持有依賴檔寫入 fd）。 |
| 95 | astra r3-5：前置 import 的自報位置不等於實際執行載入位置 | 成立 | 刪除 r2 的 `load-probe=` 行、其結果型別與 load_probes 欄（不採信 `__file__`、不用獨立預跑）；改為**限制搜尋與載入來源，並與實際執行綁在同一 process**：runner 以 `python3 -I -S -B`＋受信任 bootstrap（thala-daemon 內嵌、root 寫入 runtime 目錄）把 `sys.path` 限定為入口目錄、worktree 根與 stdlib 後以 `runpy` 執行入口，外部套件無從被 import（§4.4 `GateRunnerKind::WorktreeExec`、`BuildLocationFacts`、§7.4.2、§7.9、§0.5-41、Q-10、Q-12、新 Q-52）。F-1302-16／17 改寫；新增 F-1302-19 `c4_1302_worktree_exec_external_package_forging_file_attr_never_loaded`（外部套件改寫 `__file__`、`.pth`／`sitecustomize` 掛勾）。契約面：L1651 的位置要求以搜尋路徑限制落地，限制為 WorktreeExec 只能用 stdlib 與 worktree 內程式碼，交 owner 複核（§14.5 第 6 項）。 |
| 96 | astra r3-6：額度合併保留過時的登入與安裝狀態 | 成立 | `merge_quota_observation` 增加 `discovery: &DiscoveryRecord` 參數：只保留額度欄與其時間欄，`credential_ok`／`cli_present` 一律由同交易合併後的最新 `DiscoveryRecord` 重建（與 `availability_inputs` 同規則），新觀測的 LoggedOut 或 CLI 消失立即得 `UnavailableDoctor`（§4.2、§8.4、Q-47）。新增 F-A14 `s17_2_valid_rate_limit_with_new_logged_out_or_missing_cli_is_unavailable_doctor`（持久化流程；斷言 status、推導、launch 重查一致）。 |
| 97 | astra r3「需 owner 裁決」節 | 處置 | Q-41：維持編排者裁決 1 與 §14.5 第 5 項（旗標保留、明列為人工承擔重疊風險的契約變更、無 owner 身分隔離一併交 owner）。Q-10／Q-34：本輪第 92～95 列處置後，#1302 與 E7 的保證範圍與其代價（authoritative 狀態定義、UID 獨佔窗口、Python 受限搜尋路徑、外部 filter 不派工）改寫於 §14.5 第 6 項並新增 Q-50～Q-53；在 owner 複核前不宣稱「完整滿足」，只宣稱符合各 Q 所列範圍。§14.5 第 11 項：維持預設（不改 M1；真實 Blocked 類失敗只能 cancel claim），交 owner。YAGNI：本輪無新增刪減項（r2 的 load-probe 隨第 95 列刪除）。 |
| 98 | owner 裁決（2026-10-10；四項政策，裁決全文以 `$HOME/.claude/jobs/c6c6504f/tmp/m3-owner-rulings-1010.md` 表示） | 處置 | **(1) 威脅模型 A（防誤用）**：新增 §1.0；刪除只為防刻意規避而設的機制——CargoTest gate 的 UID 獨佔窗口、同 UID 程序掃描與 build 後鎖定 target（Q-51；F-1302-18 刪除）；WorktreeExec 的 `-I -S -B` 受限搜尋路徑（Q-52 改為一般執行＋`package=` 載入位置記錄；F-1302-16／17 改寫改名、F-1302-19 刪除）；Core 代為形成 commit、builder HEAD 唯讀與私有 index（Q-34 改回 builder 在 detached HEAD 上提交、收取時檢查 branch／worktree 狀態；thala-git `form_worktree_commit` 與其兩條測試刪除，新增 `commit_is_ancestor` 與 `WorkspaceCheckFacts.head_descends_from_launch`；F-W8 刪除，F-W1、F-W4、F-W6 改寫）；外部 filter 不派工（Q-53 改為照常記錄 isolation level；`DoctorKind::ExternalFilterConfigured` 與 F-U11 刪除）；gate／reviewer worktree 唯讀（改為收取時比對 tracked 檔；F-1302-14 刪除、F-1302-12 改寫改名）；私有 gitdir 偵測（Q-50 縮為收取時一致；`gitdir_entry_intact`、§6.9.4 第 7 點、F-U12、F-W9、`git_worktree_calls_use_explicit_git_dir_not_dot_git_entry` 刪除）；skill 掛載目錄祖先鏈保護（F-S17 刪除）。保留裁決列出的全部防線。第 82～86、92～95 列的處置與本列衝突者以本列為準。**(2) job 憑證**：`credential_files` 預設 codex `.codex/auth.json`、claude `.claude/.credentials.json`，claude 只在 OS keychain 時以指向取代複製並記 doctor（新變體 `CredentialNotCopied`）；agy 只 discover（§8.2、§9.4；F-S10 加案）。**(3) 同 UID**：允許 opt-in，與 Q-36 暫定一致，只補 `ship_required` 例示（§6.9.2）。**(4) canonical skills**：§9.7 改寫為登記既有安裝與三項驗收；§9.2 允許 entry 層 symlink 指向 skills root 外（新增 F-S18），與 L813 的張力記 §0.5-51。工作包：WP5、WP6、WP7、WP8、WP9、WP10、WP12a、WP12b、WP15 的交付與驗收依精簡範圍調整（WP0～WP3 的列不改）；WP1 已交付型別的後續處理記 §14.6 `m3-owner-1010-wp1`。 |
| 99 | astra threat-A 1：已 spawn、尚未寫入 Launched 的窗口仍可派出新 attempt | 成立 | spawn 前以 `begin_launch` 交易登記 `jobs.launch_pending_seq`（交易內重驗 Ready＋current、claim 未結案、同 UID opt-in）；`ClaimFacts.launch_pending_jobs` 使 `stage_dispatch_holds` 對同 stage 立 `ExitUnconfirmed`（不論 current）；`dispatch_job` 交易內重驗，衝突回新變體 `DispatchOutcome::StageOccupied`；解除只靠 `AbandonUnlaunched` 後的 `clear_launch_pending`，或轉 Launched 後的機械退出證據；Core 仍可 supersede（合法收帳）但不重派同 stage（§4.4、§4.7、§5.1、§5.3、§5.4、§6.3 第 4e 步與恢復表、§7.1、§7.2.2）。新增 `CrashPoint::LaunchAfterLaunchPendingRecorded`（共 19 個）、F-L16 交錯測試（spawn 後停 daemon、改契約、Core 重派、舊 process 延遲退出）、F-L17 store 測試；F-L12 加案。 |
| 100 | astra threat-A 2：find_spec 備援把可解析位置誤當實際載入位置 | 成立 | 只採入口 process 實際載入（`sys.modules`）的宣告 package；未載入 → `artifacts_verified=Some(false)`，find_spec 只寫 diagnostic；bootstrap 以 `sys.addaudithook` 偵測派生 Python 子程序（fork／system／shell=True 一律視為可能；exec／spawn／Popen 依執行檔 basename、`sys.executable` 或 shebang 判定），出現即無法觀測、fail-closed（M3 不收集子程序的載入證據）；觀測管道無紀錄（例：`os._exit`）→ `Some(false)`（§1.0、§4.4、§7.4.2）。新增 F-1302-21（父程序解析本地、子程序測已安裝版本等四案）。 |
| 101 | astra threat-A 3：CargoTest 未保留測試執行參數，可能跳過指定驗收 | 成立（簡化） | 刪除 `runner-args=` 行，建置與測試參數單一來源為 `how_to_execute`（`cargo test <建置參數> [-- <測試參數>]`），以單一來源取代兩處宣告的一致性檢查；兩組參數各有白名單，必須有明確目標選擇（排除 runner 無法以直接啟動產物重現的 doc test），白名單外（`--list`、`--doc`、`--target-dir` 等）於 gate bootstrap 拒收（`split_cargo_test_args`，runner 再驗）；run 階段以 `<產物> <測試參數>` 執行（§4.4、§7.4.2、§7.9、Q-12）。新增 F-1302-22（只有 ignored test 失敗＋六個拒收案）。 |
| 102 | astra threat-A 4：WorktreeExec bootstrap 與 UID 分離權限契約互斥 | 成立（擇其他明定方式） | bootstrap 原始碼由 wrapper 以 `python3 -B -c` 直接放進 argv（取代寫入 runtime 目錄；比繼承 fd 跨平台、比 stdin 不干擾被測程式），觀測經 wrapper 開的專用管道（`THALA_GATE_EVIDENCE_FD`）交回，`gate-artifacts.json` 只由 wrapper 寫；job 不開啟 runtime 目錄內任何路徑（§6.2、§7.4.2）。新增 F-1302-20（UID 分離模式成功、外部 package 拒絕、job 讀 runtime 目錄 EACCES）。 |
| 103 | astra threat-A 5：未登記目錄隔離規則會涵蓋主 checkout 與使用者 worktree | 成立 | 自動搬移只限 `worktree_root` 之下；主 checkout 永不動、不計孤兒；管理範圍外（含啟動前既存與之後新開的使用者 worktree）不搬、不刪、不改 metadata，只以 doctor 回報；`git worktree prune` 只在全部 prunable 紀錄都在範圍內時執行（§10.3、§10.4）。新增 F-W11（主 checkout、外部使用者 worktree、管理目錄內孤兒三案）。 |
| 104 | astra threat-A 6：daemon 先隔離與 prune，可能消除 E7 收取時的違規證據 | 成立 | 隔離前先對執行中的 builder job（尚無 terminal.json、路徑不在 `worktrees_before`）原子寫 `<runtime_dir>/unregistered-worktrees.json`，全部寫成才搬；Core 收取時併入 `workspace_check.worktrees_after`（以合併後的副本呼叫純函式，`workspace_violation` 不變）（§6.2、§7.1 第 8 步、§10.3、§10.4）。新增 F-W10（builder 未移除 worktree、daemon 先對帳、最後收取；含寫觀測後 crash）。 |
| 105 | astra threat-A 7：薄 skill 指向的 plugin 內容不受 pinned snapshot 約束 | 成立 | 薄 skill 實際使用的 command／prompt 必須複製進 entry 目錄樹（在 digest 與 materialization 範圍內；指向 entry 外的內部 symlink 依 §9.2 判 Invalid），清單記同步來源與來源 digest；plugin 更新須重新同步薄 skill；薄 skill 指示執行的外部工具（`openspec` CLI）屬 toolchain，記版本（§1.0、§9.7）。E8 驗收增第 (4) 項；新增 F-S19（登記後更新來源，舊 attempt 仍用舊內容）。 |
| 106 | astra threat-A 8：E8 單一 digest 與兩平台掃描規則不相容 | 成立 | 登記清單按平台保存 digest（`digest_linux`、`digest_windows`），CI 各比對本平台值、實機（WSL2）比對 Linux 值；固定副本至少含一個帶執行位的腳本（§9.2、§9.7、§12.3）。 |
| 107 | astra threat-A 9：owner 要求的 Authorization opt-in 沒有型別與重查落點 | 成立 | 新增 additive 欄 `Authorization.same_uid_opt_in`（預設 false＝拒絕；`skip_serializing_if` 使既有授權 canonical JSON 與 digest 不變，§4.5）；`DaemonConfig.same_uid_opt_in` 改名 `same_uid_execution_enabled`，只表 daemon 能力，兩者皆真才派工；重查點：Core 的同 UID 授權閘（未 opt-in → 不派工、不佔 slot，effective 為既有 `Blocked{NoEligibleAgentModel}`，不新增 `BlockedReason` 變體）、launch 重查 `authorization_applies`（`launch_recheck_for` 增 `isolation` 參數）、spawn 前 `begin_launch`；撤回 opt-in 屬授權收緊（`cancel_targets` 增 `isolation` 參數）（§4.3、§4.4、§4.9、§6.1.1、§6.9.2、§6.10、§7.1）。新增 F-U13、`authorization_same_uid_opt_in_default_false_digest_unchanged`；WP1 範圍的條件式修補記 §14.6 `m3-threat-a2-wp1`。 |
| 108 | astra threat-A 10：退出紀錄 DDL 接受缺 reason 與錯誤 runtime instance | 成立 | `reason TEXT NOT NULL` 且只剩 daemon 兩值、`origin` 只限 `daemon`、insert guard 比對 `jobs.runtime_instance_id`；store 載入端驗證，不一致 → `InvalidData`（§5.2、§5.4）。已合併的 0004（WP2）在 M3 出貨前由 WP4 直接修正並重跑 v3→v4 遷移與 immutability CASES，0001～0003 不改（§13.2 第 4 列、§14.6 `m3-threat-a2-0004`）。新增兩條 store 反例測試。 |
| 109 | astra threat-A 11：WP12a 漏列 WP6 前置，且 F-W5 未拆開後置驗收 | 成立 | WP12a 前置加 WP6；F-W5 拆兩半：WP12a 只驗建立失敗、intent 與 Ready，`thala cancel` 結案與 Cleanup Zero 指派給後置整合包 WP13；WP13 因而改依賴 WP12b（F-CLI4 的 Cleanup Zero 同樣需要 WP12b 的清理，一併修正原本「與 WP12b 平行」的隱性缺口）；§13.4 依賴圖與關鍵路徑同步（仍無環，關鍵路徑多 WP13 一包）（§10.1、§12.2、§13.3、§13.4）。 |
| 110 | astra threat-A 12：runtime.json 逾時規則與 F-L13 的存活採納期望矛盾 | 成立 | 統一為「存活而延遲寫 runtime.json 的 wrapper 不 kill、等待重接；逾時只觸發 `KeepForDoctor` 與派工禁止、不搬目錄」；只有列已非 current（claim 結案或被 supersede）時才以 nonce 身分終止卡住的 wrapper（新 trait 方法 `ProcessTreePort::kill_by_nonce`；§4.9、§6.3 第 7 步、表 6-2 #13、§6.10）。F-L13 加「不送 signal、不重複 spawn」斷言；F-L15 改寫並改名為 `s11_7_runtime_json_timeout_never_kills_live_wrapper`。 |
| 111 | astra threat-A 13：TargetOutsideRoot 的固定文字仍保留舊邊界 | 成立 | 固定文字改為「symlink 指向 skill 目錄外」並註明以解析後的 entry 為邊界；`SkillDirectoryFacts.symlink_outside_root` 加欄位註解（§4.6）；F-S18 加外部 entry 內的合法內部連結（Valid）與逃出 entry 的連結（Invalid）兩案。 |
| 112 | astra threat-A「需 owner 裁決」第 1 項：Q-41 人工解除退出禁止 | 編排者暫定，待 owner 複核 | M3 **不提供** `--accept-overlap-risk`（與 L1032 衝突）：刪除該旗標、`process_tree_exits.origin='manual_recovery'`、`ClaimFacts.manual_recovery_exits`、`RediscoverFacts.manual_absent_confirmed`、表 6-2 #6、F-K-confirm 的帶旗標分支、F-K-confirm2 與 F-K-confirm5 的 owner 確認分支；可識別且存活者經 cancel／supersede 的 kill 後以機械證據確認退出，`Unreadable` 維持 `KeepForDoctor` 與派工禁止、owner 可取消 claim；`thala doctor --confirm-absent` 改為只做機械重查並回報、不寫任何列；F-K-confirm 改名 `c8_unreadable_job_has_no_manual_release_and_exits_only_mechanically`（§0.4 B-K、§0.5-21／37／38／52、§1.4、§5.2、§5.4、§6.7、§6.7.2、§6.8、§7.1、§7.4.1、§10.2、§10.7、§14.1 Q-41／Q-23／Q-43、§14.4、§14.5 第 5 項）。第 81、90、97 列與其他歷史列中涉及該旗標之處以本列為準。 |
| 113 | astra threat-A「需 owner 裁決」第 2 項：E4 真實 harness 出關門檻 | 編排者暫定，待 owner 複核 | fail-closed：缺乏真實 harness 的 skill 交付／使用證據時 E4 一律未完成；證據＝每個 `dispatch_enabled` harness 至少一個真實 job 的交付與使用紀錄，記入 WP15 出關報告；fake harness 的綠燈只證明管線（§0.5-53、§1.3、§9.6、§12.3、§13.3 WP15、§14.1 Q-54、§14.5 第 12 項）。 |

統計（第一次對抗審查，第 1～51 列）：成立 51、不成立 0；其中第 3、10、12、18、27、38、41、42、45 條的處置偏離 finding 建議細節（Windows epoch 改用登錄檔 `BootId`；新鮮度採 digest 而非水位；payload 以 `O_NOFOLLOW` 而非降權子程序讀取；合成失敗不改 M2 規則而列 Q-43；缺列擇 Adopt；Ready confirm-absent 不寫退出列且不依 epoch 改判；#1302 執行物只做宣告式子集；量測 UID 用 Core UID；Unreadable confirm-absent 以 ExecutorConfig Blocked 表達），理由見各列。重複 finding 合併處置後，工作包由 16 包增為 17 包（WP12 拆 a／b），§14.1 暫定裁決由 42 列增為 45 列（新增 Q-43～Q-45）。

統計（astra r1）：21 條 findings 全部成立（成立 21、不成立 0、延後 0；其中 r1-11、r1-18 對同 UID 模式明列不防護／契約降級）；YAGNI 刪減 6 項（Y1～Y6）、保留 1 項（Y7）。工作包由 17 包減為 16 包（刪 WP14），§14.1 由 45 列增為 49 列（Q-46～Q-49），`CrashPoint` 由 15 增為 18 個變體，新表 1 張（`worktree_cleanup_failures`，共 8 張）。

統計（astra r2）：9 條 findings 全部成立（成立 9、不成立 0、延後 0；其中 r2-1、r2-3、r2-9 的處置偏離 finding 建議細節，理由見第 81、83、89 列）；新型別 1 個（LoadProbeResult（r3 已刪）），新欄位 4 個（`BuildLocationFacts.gate_build_succeeded`／`load_probes`、`LaunchRecord.launch_commit`、`WorkspaceCheckFacts.head_commit`），`SlotUsage` 改為分列；刪除 `DispatchHoldReason::ManualRecoveryUnresolved` 與 `job_result_from_terminal` 的 `manual_exit` 參數；新函式 `merge_quota_observation`、`dispatch_capacity_ok` 與 thala-git `form_worktree_commit`；新具名測試 10 條（F-K-confirm5、F-1302-14～17、F-W8、F-CAP3、F-A13、`s7_2_dispatch_capacity_ok_table`、`git_form_worktree_commit_is_deterministic_and_none_when_unchanged`），改寫 F-K-confirm、F-K-confirm2、F-K-confirm4、F-W1、F-W4、F-W6；§0.5 由 37 條增為 42 條，§14.5 政策項由 8 項改為 11 項；工作包仍 16 包。

統計（astra r3）：6 條 findings 全部成立（成立 6、不成立 0、延後 0；其中 r3-2 採 finding 的收窄選項、r3-4 以 UID 獨佔窗口取代逐 job UID，理由見第 92、94 列）；新純函式 `capacity_neutral_facts`，`reconcile_pending_ready` 與 `merge_quota_observation` 各增一參數、`form_worktree_commit` 增 `baseline` 參數；新欄位 `WorkspaceCheckFacts.gitdir_entry_intact`、新變體 `DoctorKind::ExternalFilterConfigured`；刪除 r2 的 load-probe 結果型別與 load_probes 欄；新具名測試 9 條（F-CAP4、F-W9、F-U11、F-U12、F-1302-18、F-1302-19、F-A14、`git_form_worktree_commit_never_invokes_filters_and_reuses_parent_blobs`、`git_worktree_calls_use_explicit_git_dir_not_dot_git_entry`），改寫並改名 F-1302-16、F-1302-17，改寫 F-CAP1、F-CAP3；§0.5 由 42 條增為 46 條，§14.1 由 49 列增為 53 列（Q-50～Q-53）；工作包仍 16 包。

統計（owner 裁決 2026-10-10）：§14.1 中 Q-10、Q-14、Q-22（憑證與 agy 部分）、Q-27、Q-34、Q-36、Q-39、Q-50～Q-53 改為 owner 已裁決，§14.5 第 1～4、6 項改為已裁決；新欄位 1 個（`WorkspaceCheckFacts.head_descends_from_launch`）、刪欄位 1 個（`gitdir_entry_intact`）；`DoctorKind` 刪 1 增 1（`ExternalFilterConfigured` → `CredentialNotCopied`，共十六類）；pub 型別無增刪（`EXACT_WHITELIST` 不變）；thala-git 新增 `commit_is_ancestor`、刪除 `form_worktree_commit`；刪除具名測試 11 條（F-U11、F-U12、F-W8、F-W9、F-1302-14、F-1302-18、F-1302-19、F-S17、`git_form_worktree_commit_is_deterministic_and_none_when_unchanged`、`git_form_worktree_commit_never_invokes_filters_and_reuses_parent_blobs`、`git_worktree_calls_use_explicit_git_dir_not_dot_git_entry`），新增 2 條（F-S18、`git_commit_is_ancestor_detects_descendant_and_non_descendant`），改寫 F-1302-12、F-1302-16、F-1302-17（三者改名）與 F-W1、F-W4、F-W6、F-S10；§0.5 由 46 條增為 51 條；工作包仍 16 包。

統計（astra 威脅模型 A 審查，第 99～113 列）：13 條 findings 全部成立（成立 13、不成立 0、延後 0；第 101 列以刪除 `runner-args=` 的單一來源取代建議的兩處一致性檢查，第 102 列以 `-c` 參數取代建議的繼承 fd／stdin）；「需 owner 裁決」兩項依編排者暫定處置。pub 型別無增刪（`EXACT_WHITELIST` 不變）；新欄位 3 個（`Authorization.same_uid_opt_in`、`ClaimFacts.launch_pending_jobs`、`jobs.launch_pending_seq`）、刪欄位 2 個（`ClaimFacts.manual_recovery_exits`、`RediscoverFacts.manual_absent_confirmed`）、改名 1 個（`DaemonConfig.same_uid_opt_in` → `same_uid_execution_enabled`）；新 enum 變體 2 個（`DispatchOutcome::StageOccupied`、`CrashPoint::LaunchAfterLaunchPendingRecorded`）；`launch_recheck_for`／`cancel_targets` 各增 `isolation` 參數；`ProcessTreePort` 新方法 `kill_by_nonce`；新 store 入口 `begin_launch`、`clear_launch_pending`；新 trigger 1 個；`process_tree_exits` DDL 收緊；刪除具名測試 1 條（F-K-confirm2）、改名 2 條（F-K-confirm、F-L15），新增具名測試 12 條（F-L16、F-L17、F-U13、F-W10、F-W11、F-S19、F-1302-20～22、`authorization_same_uid_opt_in_default_false_digest_unchanged`、`process_tree_exits_rejects_null_reason_foreign_instance_and_manual_origin`、`load_process_tree_exits_rejects_inconsistent_rows`），擴充 F-L12、F-L13、F-S18、F-K-confirm3、F-K-confirm5；§0.5 由 51 條增為 53 條；§14.1 新增 Q-54；§14.5 改寫第 5 項、新增第 12 項；工作包仍 16 包（WP12a 增前置 WP6、WP13 改依賴 WP12b）；需後續包修補的既有交付記 §14.6 `m3-threat-a2-0004`（WP2 → WP4）、`m3-threat-a2-wp1`（WP1 → WP1 或 WP4）。
