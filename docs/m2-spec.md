# paulsha-thala M2 實作規格（v0.3.10 計畫 · M2 Artifact / Evidence / Acceptance / Planning）— 定稿

> **版本**：M2 規格 v1.0（定稿）。**日期**：2026-10-09。**來源計畫版本**：`docs/refactor-plan-v0.3.10.txt`（v0.3.10）。
> **產出流程**：三份獨立草稿（A additive／B gates-first／C planner-ownership）→ 三位評審 → 合成稿（以 A 為主幹移植 grafts、處置 blockers，§0.3／§0.4）→ 對抗審查 20 條 findings → 本定稿：成立者已修進對應章節，逐條判定與處置見 §14「審查回應」。
> 檔案落點：`docs/m2-spec.md`。
> 來源：以勝出草稿 A（additive）為主幹，移植三位評審列出的 grafts（B：gates-first；C：planner-ownership），並逐條處置全部 blockers；處置紀錄見 §0.3／§0.4，未能定案者進 §13 並附暫定做法。
> 設計原則：以 M1 既有型別為底逐項擴充，新行為一律以 additive enum 變體、`#[serde(default)]` 新欄位、新純函式、新 migration `0002` 表達；M1 §13.4 已裁決項不翻案。凡屬 Paul 層級裁決列在 §13.1，不自行定案；凡需編排者授權修改 M1 既有檔者列在 §13.2，本規格只列需求不自授權。
> 引用慣例：`§／L` 對應 `docs/refactor-plan-v0.3.10.txt`；`m1-spec §／L` 對應 `docs/m1-spec.md`；程式引用附檔案路徑。
> 鐵律對照：範圍以計畫 §18 M2 列（L2063–2095）為準、不刪減（§1）；P1 命名全部在 §3／§4 code block 宣告（§3 第 3 點把鐵律 2 機械化）；V／C 編號出關條件每條至少一個具名測試（§11）；一般 WP 不改 `Cargo.toml`／`Cargo.lock`／`lib.rs`／`naming.rs`／`naming_lint.rs`／`.github/**`／changelog（§12）；thala-domain 零 I/O（purity lint 不變）。
> repo 現況：分支 `feature/m2-core`（自 `main` a036889「M1 Bootstrap Core」分出）；M1 369 測試全綠；`scripts/wt.sh` 已以 `THALA_FEATURE` 參數化（645957b）；本機 git 2.43.0、rusqlite 0.31（bundled SQLite 3.45.x）。

---

## 0. 併入與修正總表（可稽核）

### 0.1 計畫章節 → 本規格落點

| 計畫來源 | 內容 | 落點 |
|---|---|---|
| §18 M2 範圍第 1 條（L2066） | Git candidate surfaces work-diff/base/spec；blob candidate content/spec | §8.1（`WorkDiffId` 由 Git object 導出、零 context diff、空 diff 規則；`ContentManifest` canonical 規則）、§2.3 `thala-git` |
| §18 M2 範圍第 2 條（L2068） | gate identity 與 evidence applicability；C2 整條 chain＋#501 | §8.2、§9.1（`c2_*`／`c2_501_*`）、§6.5 Resync |
| §18 M2 範圍第 3 條（L2070） | selection/comparison evidence、cross-review independence | §4.3（`DecisionKind::CandidateSelected`、`EvidenceSubject::CandidatePair`、`EvidenceVerdict::Preferred`）、§6.4／§6.9、§11 B `s5_*` |
| §18 M2 範圍第 4 條（L2072） | conventions／preflight-ci 作正式 ship gate | §4.2 `Gate.ship_required`、§5 `gates` 表、§7.2、§9.5、`ShipBlocker::ShipGateNotPassed` |
| §18 M2 範圍第 5 條（L2074） | archive 等 candidate 變更後依 surface 機械判定失效；無 phase 特例 | §8.3 列 14／15＋反例 property、§9.4 |
| §18 M2 範圍第 6 條（L2076） | planner、development workflow、gate bootstrap/pinning、skill pinning | §7 全節（`bootstrap_gate_pins`、`GatePinDowngradeUnflagged`、`development.json` 定稿、`EvidenceSubject::Plan`）、§5 `gates`／skill 清單歷史查詢 |
| §18 M2 範圍第 7 條（L2078） | #1302 candidate-target fixture | §4.4 `BuildId`、`BindingMismatch::BuildId`、`JobResult.terminal_exit`、§9.3、§13.3 M3 量測契約 |
| §18 M2 範圍第 8 條（L2080） | worktree ownership schema 與 cleanup 規則 | §4.6、§5 `worktrees`／`worktree_events`／`candidate_refs`、§10 |
| §18 M2 出關五條（L2084–2092） | 見 §1.2 逐條對應測試 | §11 |
| §18 M2 明確不做（L2095） | JEV production auto-adopt、多 repo 並行、generic semantic graph/reuse matrix | §1.3 |
| §2 C2（L209–215）、§2 C4（L227–235）、§2A C7（L342–370） | 根因鏈定義 | §9.1、§9.2、§9.4 |
| §4.1／§4.2（L443–451）、§12.5（L1146） | candidate identity 以 Git object/tree 語意、不 hash checkout bytes | §8.1、§2.3 |
| §5.3 kind 3／4／5（L556–560）、§15 | cross-validation、generate→select、compare/tournament | §4.3、§6.4、§6.9 |
| §8.1／§8.2（L749–753）、§8 v0.3.9（L776–780） | gate 三問、plan 採信固定 gate 版本、candidate 不得自我降低 gate 標準、plan bootstrap 機械驗證、高風險 plan review | §4.2、§7.1、§7.3、§7.4 |
| §8（L788–790）、§9.5（L827–830） | skill 存在不取代正式驗收；archive 後只按 V1～V4 判定 | §7.2、§8.3、§9.5 |
| §9.1／§9.4（L797–807、L822–825） | skill pin 為 immutable snapshot；launch-time 清單可回查 | §7.5、§5.4 |
| §17B.4 之二／之五（L1642、L1648）、§17D.2（L1905–1907、L1950–1961） | test target identity：expected build-id/digest vs 實際執行 identity | §4.4、§9.3、§13.3 |
| §17F.2～§17F.7（L1677–1733） | worktree 兩階段登記、刪除四條件、Cleanup Zero、candidate ref 保留與 GC 讀回 | §4.6、§5、§10、§11 |
| §21A P4（L2693、L2713–2721） | conflict flow 唯一例外（M1 已落地）；final approval 綁定 | §6.5、§9.1、§13.1 第 1 項 |
| §22 開放實作問題（L2755、L2763、L2789、L2826、L2842、L2854、L2856） | Git 選型、gate 檔名、build-id 格式、worktree 命名、cleanup TOCTOU、hunk 取得、candidate ref 命名／保留掃描 | §13.4 |

### 0.2 M1 §13.5 遺留缺口的 M2 決定（摘要；細節見 §13.5）

| ID | M2 決定 | 落點 |
|---|---|---|
| wp9-gap-01 | `DecisionKind::CandidateSelected` additive 變體（主 agent 決定，經 `Question::SelectCandidate` 取得）；store 寫入時機械產生 `candidate_edges(kind='selection')` | §4.3、§5.4、§6.4 |
| wp9-gap-02 | `EvidenceSubject::CandidatePair{left,right}`（建構子 canonical 排序）＋`EvidenceVerdict::Preferred{winner}`；`Comparisons.done` 只計 accepted 且 pair 屬排程 | §4.3、§6.9 |
| wp9-gap-03／wp11-gap-09 | 不改 `Evidence` wire；`ClaimFacts.evidence_seq: BTreeMap<EvidenceId, Seq>`（`#[serde(default)]`）由 store 自 `evidence.created_seq` 填入，`evidence_order` 優先取它 | §4.5、§6.3 |
| wp9-gap-04／wp11-gap-07／wp11-gap-03 | `claims.child_name` 欄（0002 `ADD COLUMN`）＋`DecisionKind::ChildClaimAuthorized` 增 `name: ChildName`（`#[serde(default)]`）；store 以 stored name 對 declaration | §4.3、§5.1 |
| wp9-gap-05 | 不處理：取消 running job 屬 M3 daemon／job contract（L2102） | §1.3 |
| wp9-gap-06 | `workflow_progress` 簽名不變；新增 `workflow_progress_with_trace(&Workflow, &ClaimFacts, &DerivationTrace)` | §6.9 |
| wp9-gap-07 | 明定 canonical：`Stage.id` 字串 == `ProducerRole.name`；`validate_plan_against_gates` 增 `ProducerWithoutStage` | §4.2、§7.1 |
| wp11-gap-01 | 0002 新增 `gates` 表（append-only，含 `source_commit`）；`Gate` 增 `ship_required`／`implementation_paths`（`#[serde(default)]`）；identity 仍 =(id, revision)；`ClaimFacts.gate_sources` 記錄每個 gate 的來源 commit | §4.2、§5.2、§7.3 |
| wp11-gap-02 | 不支援：watermark 必須等於某 materialized row；否則 `InvalidData` | §5.4 |
| wp11-gap-05 | `workspace_capacity` 改由 `worktrees` 表推導（上限 − 現存 Created 未 Deleted 列） | §5.4、§10 |
| wp11-gap-06 | edge 全由 store 於 insert 時機械推導：resync／conflict_resolution／child_output／selection／chain_input | §5.4 |
| wp11-gap-08 | `ready_seq` 由 store 在套用 `ClaimReady` 的同一交易 `next_seq` 發號 | §5.4 |
| wp11-gap-10 | bulk writer 移到 testkit `fixture_writer.rs`（只呼叫 production `insert_*`；store `#[doc(hidden)]` 入口保留一個 release 後刪） | §2.3、§11.5 |
| wp11-gap-11 | `current_runtime_instance_id` 型別不變；空字串＝不可得，`liveness` 遇空字串回 `Unknown`（fail-closed） | §6.1 |
| wp12-gap-01 | 不改 `ClaimFacts`；store 新增 `load_skill_list_by_digest` 唯讀查詢＋測試 | §5.4、§7.5 |
| wp12-gap-02 | 維持：SQL CHECK／trigger 以 `constraints.rs` 為證據；0002 新 CHECK／trigger 全在該檔補案 | §11 C |
| wp15-gap-01 | `thala-git` 必回完整 direct parents；shallow／截斷 → `parents()` 回 `None`（fail-closed）；多 commit Rebase 缺 receipt 維持 Pending（不支援） | §2.3、§13.5 |
| wp15-gap-02 | 不做 queue event log | §1.3 |

### 0.3 合成紀錄：移植的 grafts 與處置

| # | 來源 | 移植內容 | 落點 | 偏離原草稿處（若有） |
|---|---|---|---|---|
| G1 | B §5.2／§11.5 | `evidence_requires_applied_gate_result`（UPDATE accepted）與 `evidence_insert_requires_applied_gate_result`（INSERT accepted=1）兩個 trigger；`fixture_writer_cannot_write_accepted_gate_evidence_without_applied_result` | §5.5（migration `0003`）、§11 C、§11.5 | trigger 條件加上 `terminal_exit = 0`（Pass 時），見 B9；依 §14 第 11 條自 0002 移到 0003，與 fixture writer 同包落地 |
| G2 | B §4.4／§10.3 | `DecisionKind::CandidateNotRetained{commit, job, reason}`；§17F.4 條件 (3) 定義為「`candidate_refs` 有列 或 有 `CandidateNotRetained` 決定」 | §4.3、§10.2 | — |
| G3 | B §6.4 | kind 4：accepted candidate 數 ≥ generators 且無 `CandidateSelected` → `AskMainAgent(Question::SelectCandidate{considered})`；`ShipBlocker::SelectionMissing`；取代 A 的「selector evidence 被接受後由 store 自動寫 `CandidateSelected`」 | §4.5、§6.4、§9.6 | `CandidateSelected.selection_evidence` 改為 `BTreeSet<EvidenceId>`（可為空：主 agent 可不附 selector evidence） |
| G4 | B §9.1.4／§9.4 | `LINEAGE_REUSE` 常數切換 `c2_1356` 期望；`c4_1302_ship_candidate_target_is_integration_tree`、`c4_1302_payload_claimed_target_ignored`、`c4_1302_planner_job_without_target_not_checked` | §9.1、§9.3 | — |
| G5 | B §4.9／§8.2 | `ContentManifest`（path NFC、禁 `..`／絕對路徑、`DomainError::ManifestPathInvalid`、`content_hash = Digest::of(manifest)` 且 `artifact_type` 進 manifest） | §4.7、§8.1 | 計算函式仍放 thala-git（bytes I/O）；domain 只持有 manifest 結構與 hash 純函式 |
| G6 | B §4.11／§12 | `GitHistoryPort` 新方法以**有預設實作**加入；SimGit 與 thala-git 各自覆寫 | §4.8 | 依評審 2 修正：`changed_paths` 預設回 `None`（fail-closed），不是空集合 |
| G7 | B §5 開頭／§13.5 | `v1_database_migrates_to_v2_preserving_rows`、側表備案、`gc.reflogExpire` 設定提醒 | §5.0、§11 C、§10.4、§13.2 | 重建方案改為 FK-OFF runner（B6 實測），側表只留備案 |
| G8 | C §7.4(ii)／§9.5 | `PlanValidationError::GatePinDowngradeUnflagged(GatePin)`；launch 時 `InputManifest` 須涵蓋 stage 的 `required_skill_digests`（`s9_m2_input_manifest_must_cover_stage_required_skills`） | §4.2、§7.4、§6.6 | 覆蓋檢查以新純函式 `input_manifest_covers_stage` 表達，不改 `InputManifest::new` 簽名 |
| G9 | C §11 D／§2.4 | `no_pub_type_alias_for_new_types` lint；`tests.yml` 補 `PROPTEST_CASES=512` | §3、§2.1、§11 D | — |
| G10 | C §13.2／§7.3 | 空 diff 規則：patch-id 無輸出時 `WorkDiffId = Digest::of("empty")` 的 hex（`git_identity_empty_diff_has_stable_id`）；`development.json` workflow fixture 定稿並釘 hex 進 `workflow_schema.rs`，既有 8 個 hex 不變 | §8.1、§7.2 | — |
| G11 | C §10 | property `s17f_no_single_condition_suffices`、`s17f_remove_requires_candidate_ref_result_persisted` | §10.2、§11 A | — |
| G12 | B §8.4 | 列 14 反例 property `s12_2_row_14_counter_no_phase_or_stage_special_case`（同一 archive 事件以不同 persona／stage id／`CandidateOrigin` 產出新 candidate，三欄結果逐 byte 相同） | §8.3 | — |
| G13 | C §4.5 | `EvidenceSubject::Plan{plan, revision}` 作為高風險 plan 獨立 review 的 subject（evidence 重建時一併加 `'plan'`） | §4.3、§7.1 | — |
| G14 | C §7.2（部分） | `bootstrap_gate_pins` 純函式（由 gate 定義列與 spec 形成 `GatePin` 集合、解析 required skill）；不生成完整 `Plan` | §7.3 | 不移植 `bootstrap_plan_skeleton`、`ReadyJob` 新欄、`job_skill_usage` 表、`Persona::required_skill_names()`（硬編 skill 名）；`SnapshotKind::GateList` 以 `gates.source_commit` 取代（避免第五張表重建，§0.4 B7） |
| G15 | C §4.9（改寫） | daemon 建 worktree 的契約以純函式 `worktree_intent_for(job, stage, claim, ship_candidate, root)` 表達（branch 命名 `thala/<claim>/<stage>/<attempt>`），不改 `ReadyJob` 欄位 | §4.6、§10.1 | c3 fixture 以 `serde_json::to_value(step)` 比對（`crates/thala-domain/tests/c3_next_step_truth.rs` L212），改 `ReadyJob` 會動到 M1 fixture |
| G16 | B §12 | WP 結構：型別層先成一包；store schema 包只依賴 SQL 可與型別包平行；thala-git 只依賴 port trait；fixtures 三包平行 | §12 | 不採 B 的 `#[allow(dead_code)]` 空殼——`spec_types_are_whitelisted` 只比對 markdown 抽取集與常數，不需要 Rust 型別存在（`crates/thala-domain/tests/naming_lint.rs` L479–L515） |

### 0.4 合成紀錄：blockers 處置

| # | blocker（三位評審合併） | 處置 | 落點 |
|---|---|---|---|
| B1 | Resync 子代由誰、以什麼身分產生；`git_operations.kind` CHECK 未重建；`AcceptanceRecord.by_job` 需偽造 Core job | 採 A 的 `GitOperationKind::Resync`（機械 git 操作），0002 重建 `git_operations`（kind 加 `'resync'`、結果欄加 `result_candidate_id`／`result_tree`／`result_work_diff_id`）；`AcceptanceRecord` 改為 `by_job: Option<JobRef>`＋`by_operation: Option<OperationId>`（恰一個 Some，建構子強制），`candidates` 表重建放寬 CHECK 並加 `accepted_operation_id`；不再需要虛構 job | §4.5、§5.3、§5.4、§6.5 |
| B2 | §13.1 第 9 項（Resync 沿用 review／approval）待 Paul 裁決 | 維持 (a) 為暫定，`LINEAGE_REUSE` 常數集中切換；列 §13.1 第 1 項 | §9.1、§13.1 |
| B3 | 是否引入真 git adapter；版本／平台前提 | 採 system git CLI（`thala-git`），最低 2.38（`merge-tree --write-tree`）；WP0 在 `tests.yml` 兩 job 加 `git --version` 檢查步驟並失敗於 < 2.38；pinned hex 以固定 author／committer／date 與 `GIT_CONFIG_NOSYSTEM`／空 `GIT_CONFIG_GLOBAL` 保證；thala-git pub 型別全在 §4.9 code block；dev-dependency 方向：`thala-domain/tests` 不依賴 thala-git，真 git 的 C7 fixture 放在 `crates/thala-git/tests/`（避免 thala-domain 的 dev-dep 迴圈）；列 §13.1 第 4 項供 Paul 覆核 | §2、§4.9、§11 D、§13.1 |
| B4 | naming lint／`naming.rs` 擴充需授權；WP0→WP1 之間等式維持；`Worktree` 不在 `UNIFIED_NAMES`；隔離狀態命名 | 列 §13.2 第 1 項請編排者授權 WP0 一次修改 `naming.rs`／`naming_lint.rs`；等式測試只讀 markdown，不需空殼（G16）；`UNIFIED_NAMES` 加 worktree／candidate ref／build-id／Resync 四列；隔離狀態不新增型別名，以 `WorktreeReason::NotRegistered` 表達（enum 變體不受白名單約束） | §3、§4.6、§12 WP0、§13.2 |
| B5 | 0002 擴充 CHECK 只能重建表；FK ON 單一交易內 DROP 必敗（評審 3 實測；本稿以 sqlite 3.45.1 複測：FK ON 交易內 `DROP TABLE evidence` 回 `FOREIGN KEY constraint failed`，`PRAGMA defer_foreign_keys=ON` 亦同；交易外 `PRAGMA foreign_keys=OFF` 後重建、`PRAGMA foreign_key_check` 空、再開 FK 可行） | migration runner 改為 SQLite 官方十二步：交易外關 FK → `BEGIN IMMEDIATE` → 逐檔 → `PRAGMA foreign_key_check` 必為空 → `user_version` → `COMMIT` → 交易外開 FK 並斷言 =1；`migrate.rs` 為 M1 既有檔，修改由 WP2 承擔並列 §13.2；測試 `v1_database_migrates_to_v2_preserving_rows`（以有被參照列的 M1 seed）、`migration_runner_rejects_fk_violation_introduced_by_migration`、`migration_runner_restores_foreign_keys_on`；側表方案留備案 | §5.0、§11 C、§13.2 |
| B6 | M1 既有型別變更對 fixture／struct literal 的衝擊未量化 | 已 grep：`InputManifest {` 16 處、`JobResultBinding {` 16 處、`Gate {` 44 處、`ClaimFacts {` 20 處、`JobResult {` 18 處、`Stage {` 55 處、`AcceptanceRecord::new` 7 處（domain src＋tests、store、testkit 合計）；`v4_binding.rs` 無 64 hex 字面值；`Candidate` 不加欄（touched paths 改放 `ClaimFacts.candidate_touched_paths`）；`InputManifest.expected_build` 加 `skip_serializing_if` 使 `None` 時 digest 不變；型別包 WP1 取得修補這些構造點的授權並列入驗收 | §4、§12 WP1、§13.2 |
| B7 | gate 定義權威未機械化（應取自 target base 而非 candidate tree） | `gates` 表加 `source_commit NOT NULL`；`ClaimFacts.gate_sources: BTreeMap<GateIdentity, CommitId>`（store 自表填入，testkit builder 以 base tip 填入）；`check_definitions` 對每個 pin：無來源 → `PlanInvalid(GateSourceUnknown)`；來源不在 target branch 歷史（`git.contains`）→ `PlanInvalid(GateSourceNotOnTarget)`；反例 fixture `c4_gate_definition_from_candidate_tree_rejected`；配合 `gate_self_modification`（A fail-closed＋B 前綴比對） | §4.2、§4.5、§5.2、§6.2、§9.2 |
| B8 | C4 (2)「gate job exit 非 0 不得產 Pass」無 exit 欄位可依據 | `JobResult` 增 `terminal_exit: Option<i32>`（`#[serde(default)]`；由 daemon wrapper 填，非 LLM）；`evidence_admissible` 對 Gate producer 的 Pass 要求 `outcome == Completed` 且 `terminal_exit == Some(0)`（`None` fail-closed）；`job_results.terminal_exit` 欄＋G1 trigger 加條件；gate evidence 的 `verdict` 不得取自 payload（規格層規則＋測試 `c4_379_payload_verdict_is_not_evidence_verdict`） | §4.4、§4.3、§5.1、§5.3、§9.2 |
| B9 | #1302 expected／actual 只達 digest 比對；量測來源未定 | M2 出關只保證「digest 相等比對可機械驗證」（L2092 字面）；M3 wrapper 量測契約寫入 §13.3：`actual_build` 必須由**實際載入的執行物位置**反推（位置不在 worktree 內 → 回 `None`，fail-closed），不得以 worktree HEAD 直接代入；build-id 格式（L2789）留 M4；列 §13.1 第 6 項請編排者確認 | §4.4、§9.3、§13.1、§13.3 |
| B10 | #501 在計畫無定義；fixture 前綴與歸類待確認 | 採 B 的 issue 原文轉述（§9.1.5）；歸「gate identity 與 evidence applicability」條目（契約 identity 與 evidence identity 分離）；測試前綴 `c2_501_*`；列 §13.1 第 10 項 | §9.1、§13.1 |
| B11 | selection authority／kind 3 Satisfied 條件 | selection 走 `AskMainAgent`（G3）；kind 3 的 Review criterion Satisfied 改為「independent Pass 數 ≥ `required_independent_reviews`」只對 kind 3 workflow 生效、其他 kind 維持 1 筆（M1 fixture 不受影響）；列 §13.1 第 3 項供 Paul 覆核 | §6.3、§6.9、§13.1 |
| B12 | `Workflow` 欄位不動 → `SelectionContract.criteria` 映射、selection 的 spec surface | selector stage 以 `StageInput::Spec` 為輸入，evidence subject 為被選 candidate，`criteria` 為 `SelectionContract.criteria` 中能對到 spec 驗收標準 id 的集合（對不到者忽略並記 `Diagnostic::SelectionCriterionUnmapped`，§14 第 18 條）；spec surface 取 `facts.spec.version`；人工介入表不建（§13.1 第 8 項） | §6.4、§13.1 |
| B13 | crash injection（L1701）歸屬 | 以狀態機 fixture 代表，不宣稱滿足 L1701；列 §13.1 第 9 項請 Paul 確認 M2 出關不含 | §10.2、§13.1 |
| B14 | `assemble_gates` 改讀 `gates` 表後 M1 fixture／store 測試中間態全紅 | loader 變更、testkit `write_claim_facts_fixture` 自 `facts.gates` 寫 `gates` 列（`source_commit` 取 facts 的 target tip）、M1 store 測試補 gate 列與 result 列、`adopt_plan` 新簽名與 testkit 呼叫點、G1 trigger（0003）五者同在 WP4（store write／facts 與 testkit 合為一包，§14 第 11／12 條）；domain 路 M1 fixture 由 builder 填 `gate_sources`，無相容後門 | §5.4、§5.5、§12 WP4、§13.2 |
| B15 | `WorkDiffId` 在 Resync 後不穩（評審 3 實測：預設 3 行 context 下上游改 context 會改 patch-id；`-U0` 穩定） | canonical diff 命令明定 `git diff-tree -p -U0 --no-color --no-renames --full-index <base> <commit> \| git patch-id --stable`；反例 fixture `git_work_diff_context_change_upstream_keeps_patch_id`（兩平台） | §8.1、§11 D |
| B16 | M1 §11 B L1741 對 C7-A 文字仍寫 `SurfaceChanged(IntegrationTree)`，與 §13.4 不符 | 不由本工作流修改 M1 文字；列 §13.6 請編排者同步 | §13.6 |
| B17 | A 的 `WorktreeEvent::Isolated` 與「不寫 worktrees 列」矛盾；`worktrees_path_live` 全表 UNIQUE 致路徑不能重用 | 刪除 `Isolated` 事件；未登記目錄由純函式 `classify_directory` 回 `WorktreeOutcome::Keep{reasons:[NotRegistered]}`，store 只寫 `notifications` hint；`worktrees` 加 `deleted_seq`（寫一次，與 `deleted` 事件同交易）並以 partial unique index `WHERE deleted_seq IS NULL` 表達「同時只能有一個 live 登記」 | §4.6、§5.2、§10.1 |
| B18 | A §4.2 `validate_plan_against_gates` 的 `ShipGateNotPinned` 永遠觸發不到（`assemble_gates` 只載入被 pin 的列）；eligibility 不加 blocker | `ClaimFacts.gates` 改為 `gates` 表**全部**列（append-only、repo 層級）；`validate_plan_against_gates` 對每個 `ship_required` gate id 要求 plan 有 pin 且 spec 有 `MachineGate` 驗收標準；`ship_eligibility` 直接檢查 `ShipBlocker::ShipGateNotPassed(GateId)`（第二層防線）；省略 pin 即 `PlanInvalid`、缺 Pass 即 `Ineligible` 各一反例。隨之而來的兩個規則（§14 第 2／5 條）：M1 以 gate id 查 `facts.gates` 的三處一律改以 plan pin 的 `(id, revision)` 解析（§6.3-6）；gate id 的 `ship_required` 狀態取該 id 最大 revision 列（§4.2） | §4.2、§5.4、§6.2、§6.3、§9.5 |

---

## 1. 目標與 M2 範圍／出關條件／明確不做

### 1.1 目標
在 M1 Bootstrap Core 之上落地 §18 M2「Artifact / Evidence / Acceptance / Planning」（L2063）：candidate surface 由真實 Git object 導出並兩平台一致；gate 定義有權威持久化（含來源 commit）、plan 採信時 pin 到它；evidence 沿用判定（V2）的 C2 整條鏈與 #501 契約／evidence 身分分離成具名測試；C4 fake-green 六型不能被 plan 接受；#1302 candidate-target identity 可機械驗證；selection／comparison evidence 與 cross-review independence 有型別與投影；conventions／preflight-ci 成為正式 ship gate；archive 等變更後依 surface 機械判定；worktree ownership schema 與 cleanup 純規則。全部以純模型＋SQLite schema＋本機 git fixture 表達，不跑真 agent、不做 daemon。

### 1.2 M2 範圍（§18 M2 原文 L2066–L2080 逐條；不得刪）

| # | 計畫原文（摘） | 本規格落點 |
|---|---|---|
| 1 | Git candidate surfaces：work-diff/base/spec；blob candidate：content/spec（L2066） | §8.1 |
| 2 | gate identity 與 evidence applicability；C2 整條 chain＋#501（L2068） | §8.2、§9.1 |
| 3 | selection/comparison evidence、cross-review independence（L2070） | §4.3、§6.4、§6.9、§9.6 |
| 4 | conventions／preflight-ci 不只作 skill，也作正式 ship gate（L2072） | §7.2、§9.5 |
| 5 | archive 或其他 candidate 變更後依 surface 機械判定哪些 evidence 失效；不得用 phase 特例（L2074） | §8.3、§9.4 |
| 6 | planner、development workflow、gate bootstrap/pinning、skill pinning（L2076） | §7 |
| 7 | #1302 candidate-target fixture：verify 執行的就是 candidate（L2078） | §4.4、§9.3 |
| 8 | worktree ownership schema 與 cleanup 規則（L2080） | §4.6、§5.2、§10 |

### 1.3 出關條件（§18 M2 原文 L2084–2092，逐條對應測試）

| 出關條件 | 本規格的機械對應（具名測試見 §11） |
|---|---|
| C2＋#501 fixture 全通；無 job/persona/phase 特例 | §11 B `c2_1311_*`（兩條，含 `c2_1311_spec_only_gate_not_rerun_after_resync`）、`c2_1336_*`、`c2_1345_*`、`c2_1356_*`、`c2_501_*`（domain 版兩條＋store 版 `c2_501_*` 兩條）；每條 facts fixture `assert_both_paths`；property `c2_chain_ignores_persona_job_kind_and_stage`（變異集合含 persona）；grep lint `c2_no_phase_special_case`（`evaluate_criteria` 內無 `provenance.persona` 比對） |
| C4 fake-green 不能被 plan 接受 | §11 B `c4_380_*`、`c4_379_*`（三條）、`c4_715_*`、`c4_1289_*`、`c4_skill_is_not_gate_*`、`c4_ship_gate_not_pinned_*`、`c4_ship_gate_pin_to_older_revision_rejected`、`c4_gate_self_modification_*`（含空 touched 反例）、`c4_gate_definition_from_candidate_tree_rejected`、`c4_gate_evidence_without_surfaces_not_admissible`、`c4_gate_evidence_unknown_identity_not_admissible`；`validate_plan_against_gates`／`evidence_admissible` 純函式＋store trigger |
| C7 applicability：target 前進時 integration evidence 重跑，review 依 surface 沿用 | M1 `c7_a_*`／`s12_2_row_09_*` 保留；M2 新增 `c7_git_identity_target_advance_reruns_integration_only`（`crates/thala-git/tests/`，真 git surfaces） |
| 兩平台 Git identity 一致，CRLF 不造成漂移 | §11 D `git_identity_tree_pinned_hex_two_platforms`、`git_identity_autocrlf_true_false_same_digest`、`git_work_diff_crlf_checkout_same_digest`、`git_work_diff_context_change_upstream_keeps_patch_id`、`git_identity_empty_diff_has_stable_id`、`blob_manifest_crlf_checkout_same_content_hash`（blob candidate 同受此條約束）、`git_touched_paths_non_ascii_unquoted`；`tests.yml` windows-latest 真跑 |
| candidate target identity 可機械驗證 | §11 B `c4_1302_*` 七條＋store `constraints.rs` 的 `job_results_build_id_mismatch_must_be_history_only`、`jobs_expected_build_must_match_manifest_json`；M2 只保證 digest 相等比對（§13.1 第 6 項） |

### 1.4 明確不做（§18 M2「明確不做」L2095＋M1／M3 邊界＋本規格 YAGNI）
- 不做 JEV production auto-adopt；不做多 repo 並行；不做 generic semantic graph／reuse matrix（§18 原文）。
- 不跑真 agent、不做 daemon／job 執行（含 submit/status/decide/cancel、runtime envelope 的實際產生、取消 running job——wp9-gap-05）、不做 Docker、不接 live GitHub、不做 pi（L2097–2132 屬 M3+）。
- 不實際建立／刪除 worktree、不做 `git worktree prune` 排程、不做 crash injection 的真 kill（L1701 屬 M3／M5，§13.1 第 9 項）：M2 只做登記 schema、兩階段狀態機與四條件純規則的 fixture（§10）。真 git 只用於 identity 計算、歷史讀取、candidate ref 建立／回收、Resync、ship candidate 形成與 GC 讀回 fixture（L1733「M2 fixture」）。
- 不做 skill 掃描／格式驗證／`discover()`／materialization 證明（L2116、L850–858 屬 M3）：M2 只補 launch-time 清單回查、required skill 名稱→digest 解析與 launch 時覆蓋檢查。
- 不做 `thala doctor`／`status` CLI：只定義 `WorktreeOutcome::Keep{reasons}` 作為 doctor 的資料來源。
- 不做候選 ref 到期的掃描排程與 JEV 資料集引用查詢的實作（L2856）：只做 `candidate_ref_recyclable` 純規則與 `candidate_refs` 表。
- 不做 fan-in AnyOf／Quorum、tournament round 的執行語意：kind 4／5 只補 evidence／decision 身分與純投影（§17B.1 L1586）。
- 不做 merge queue event log（wp15-gap-02）、不做多 commit Rebase 的 parent-chain 恢復（wp15-gap-01）。
- 不改 `Workflow` 的任何欄位（8 個 fixture identity hex 不變）：selection／comparison 全部落在 evidence／decision 層；`SelectionContract.criteria` 的映射規則見 §6.4。
- 不改 `evidence_applicability` 四參數簽名（m1-spec §13.4 L1910 已裁決）；不在其內加 surface 優先序（L1942 已裁決 SubjectMismatch 優先）。
- 不建人工介入表（m1-spec L78 歸 M2／M5，§18 M2 列未提及；§13.1 第 8 項）。
- 不改 `ReadyJob` 欄位（c3 fixture 以 JSON 值比對）；daemon 的 worktree 需求以純函式表達（§10.1）。
- 不以 `Merge`／`CreatePullRequest`／`CloseIssue`／`Archive` 的 live 實作為 M2 範圍：thala-git 對它們回 `Failed{ProviderRejected{code:"m2-not-implemented"}}`（live forge 操作屬 M4，計畫 §18 L2154；M3 不接 forge）。
- 不新增 `SnapshotKind` 變體（避免 `snapshots` 表第五次重建）；gate 定義來源以 `gates.source_commit` 表達。

---

## 2. Cargo workspace 與 crate／module 變動

### 2.1 Workspace
- 根 `Cargo.toml` 的 `members` 新增 `crates/thala-git`（WP0 一次處理）。
- `thala-domain` 正式依賴不變（serde、serde_json、sha2、hex、thiserror）；purity lint 清單不變；`cargo tree -p thala-domain` 禁字檢查沿用並加 `thala-git`（domain 不得依賴 adapter）。
- `thala-store` 依賴不變。
- `thala-git` 依賴：`thala-domain`、`serde_json`、`thiserror`、**`tempfile`（normal dependency，非 dev-dep）**；dev-deps：`thala-testkit`（fixture builders）。`tempfile` 必須是 normal dependency 的理由（§14 第 13 條）：`RepoFixture { dir: tempfile::TempDir }` 由 `crates/thala-git/tests/*.rs` 使用，integration test 以非 `cfg(test)` 編譯 lib 後連結，`#[cfg(test)]` 項目不可見、dev-dependency 不在 lib 依賴圖內；因此 `fixture.rs` **不加任何 cfg**，`RepoFixture` 永遠編譯（§4.9 註明「測試用型別，production 不呼叫」）。**不**依賴 gix／git2（§13.1 第 4 項 ADR）。全部由 WP0 在 `crates/thala-git/Cargo.toml` 一次寫定。
- `thala-testkit` 不依賴 `thala-git`（避免 testkit↔git 雙向）；真 git 的 fixture 測試放 `crates/thala-git/tests/`。
- CI `tests.yml`（WP0）：Linux 與 windows-latest 兩 job 各加步驟 `git --version` 並以腳本斷言 ≥ 2.38，否則失敗；加 `PROPTEST_CASES=512` 環境變數（m1-spec §2.4 L213 寫明 CI 512 但 repo 未落地，G9）；`cargo tree` 禁字加 `thala-git`。測試自行設定 `GIT_CONFIG_GLOBAL`／`GIT_CONFIG_NOSYSTEM`／`HOME`，不依賴 runner 的 git 設定。

### 2.2 `.cargo/config.toml`
不變（mingw cross-check 前提沿用 m1-spec §2.2）。

### 2.3 crates

#### thala-domain（M1 掛點：既有模組 additive 擴充；新模組一個）
| 模組 | M2 變動（全部 additive） |
|---|---|
| `ids.rs` | 新增 `WorktreeId`、`BuildId` newtype；`DomainError` 新變體（§4.1）；`impl Default for ChildName`（`ChildClaimAuthorized.name` 的 `#[serde(default)]` 需要；§14 第 20 條） |
| `gate.rs` | `Gate` 增 `ship_required: bool`、`implementation_paths: BTreeSet<String>`（皆 `#[serde(default)]`）；`GateRecord`（只供 store 寫入／載入）；`gate_self_modification`、`bootstrap_gate_pins(gates: &[Gate], spec)`、`ship_required_gate_ids(gates)` 純函式 |
| `plan.rs` | `Stage` 增 `required_skill_names`（`#[serde(default, skip_serializing_if = "BTreeSet::is_empty")]`，不改既有 `contract_digest`）；`PlanValidationError` 七個新變體；`validate_plan_against_gates`（收 `&[Gate]`＋`&BTreeMap<GateIdentity, CommitId>`，不收 `GateRecord`）、`resolve_required_skills`、`validate_plan_review` 新純函式 |
| `candidate.rs` | `AcceptanceRecord` 改 `by_job: Option<JobRef>`＋`by_operation: Option<OperationId>`（恰一個）；`CandidateOrigin::Archive { from }` additive 變體（Archive 改 tree 的子代；§14 第 1 條）；`ContentManifest`；`CandidateRefRecord`／`CandidateRefRetainReason`／`candidate_ref_recyclable`／`candidate_ref_required`（§4.6） |
| `evidence.rs` | `EvidenceSubject::CandidatePair`／`Plan`、`EvidenceVerdict::Preferred`；`EvidenceSubject::candidate_pair` 建構子；wire 驗證規則擴充；`evidence_admissible`（results 參數為 `&[(JobResult, ResultAcceptance)]`）、`evidence_surfaces_complete` 新純函式 |
| `decision.rs` | `DecisionKind::CandidateSelected{…}`、`CandidateNotRetained{…}`；`ChildClaimAuthorized` 增 `name: ChildName`（`#[serde(default)]`） |
| `job.rs` | `InputManifest` 增 `expected_build: Option<BuildId>`（`#[serde(default, skip_serializing_if = "Option::is_none")]`）；`JobResultBinding` 增 `actual_build: Option<BuildId>`；`JobResult` 增 `terminal_exit: Option<i32>`；`BindingMismatch::BuildId`；`accept_job_result` 增比對規則；`liveness` 空 instance 回 `Unknown`；`input_manifest_covers_stage` 新純函式 |
| `git_operation.rs` | `GitOperationKind::Resync`；`GitOperationResult::Succeeded` 增 `resync: Option<ResyncReceipt>`、`archive: Option<ArchiveReceipt>`（皆 `#[serde(default)]`；`ArchiveReceipt` 見 §4.5、§13.8 wp4-dev-01） |
| `ship_candidate.rs` | `ShipBlocker::ShipGateNotPassed(GateId)`、`ShipBlocker::SelectionMissing`；L427 的 integration gate 判定改以 plan pin 的 `(id, revision)` 查 `facts.gates`（§6.3-6） |
| `next_step.rs` | `GitOperationIntent::Resync{…}`、`ProduceReason::Resync{…}`、`Question::ApproveGateChange{…}`／`SelectCandidate{…}`、`Diagnostic::GateImplementationTouched{…}`／`SelectionCriterionUnmapped{…}`（私有 `DiagnosticWire` 同步兩個新變體）；§6 推導變動，含四處 M1 呼叫點修補（§13.2 第 2 項）：L957 history-only 過濾加 `BuildId`、L965–976 祖先代換條件去除 persona／Review 條件、L2581／L2584 以 pinned identity 查 gate、`candidate_builder_job` 沿任何帶 parent 的 origin 走到 `JobOutput` |
| `facts.rs` | `ClaimFacts` 增 `evidence_seq`、`candidate_touched_paths`、`gate_sources`、`worktrees`、`candidate_refs`（皆 `#[serde(default)]`） |
| `projection.rs` | `Candidates.selected`／`Comparisons.done` 由 facts 推導；`independent_review_count`；`workflow_progress_with_trace` 新函式 |
| `ports.rs` | `GitHistoryPort` 增兩個**有預設實作**的方法 `changed_paths`、`reachable`（§4.8） |
| `worktree.rs`（新） | `WorktreeIntent`、`WorktreeRecord`、`WorktreeEvent`、`WorktreeCondition`、`WorktreeReason`、`WorktreeOutcome`、`WorktreeFacts`、`worktree_cleanup`、`worktree_apply`、`cleanup_zero`、`classify_directory`、`worktree_intent_for` |
| `naming.rs` | WP0：`UNIFIED_NAMES` 新增列（§3）、`EXACT_WHITELIST` 改為 m1-spec ∪ m2-spec 的 code block 抽取結果 |

#### thala-store
| 模組 | M2 變動 |
|---|---|
| `migrations/0002_m2.sql`（新） | §5.1～§5.4：ADD COLUMN、五表重建、新表、trigger（語句順序見 §5.3 開頭；WP2） |
| `migrations/0003_m2_evidence_guards.sql`（新） | §5.5：G1 兩個 gate evidence trigger；與 fixture writer／M1 store 測試 seed 修補同包（WP4） |
| `migrate.rs` | runner 改為 FK-OFF 十二步（§5.0）；`MIGRATIONS` 追加 `(2, include_str!("../migrations/0002_m2.sql"))`（WP2）與 `(3, include_str!("../migrations/0003_m2_evidence_guards.sql"))`（WP4） |
| `schema.rs`／`immutability.rs` | `TABLES` 21→25、`TRIGGERS` 新增；兩組 trigger 常數同步（0002 部分 WP2；0003 兩個 trigger 名由 WP4 追加） |
| `connection.rs` | 開連線契約加斷言 `PRAGMA legacy_alter_table = 0`；migrate 後再斷言 `foreign_keys = 1` |
| `write.rs` | `insert_gate`、`insert_worktree_intent`／`append_worktree_event`、`insert_candidate_ref`／`recycle_candidate_ref`、`insert_candidate` 機械寫 `candidate_edges`＋`touched_paths_json`、`insert_decision` 對 `CandidateSelected` 寫 selection edge、對 `PlanAdopted{plan_review: Some(e)}` 寫 `reviewer_evidence_id = e`、`accept_evidence` 先呼叫 `evidence_admissible`、`insert_job` 寫 `expected_build_id`、`accept_job_result` 寫 `actual_build_id`／`terminal_exit`、`adopt_plan` 新簽名（加 `on_target` 閉包）先呼叫 `validate_plan_against_gates`＋`validate_plan_review`、`record_git_operation_result(Resync)` 建立 Resync candidate、`record_git_operation_result(Archive)` 於 tree 改變時建立 `Archive{from}` candidate、merge queue `apply_event` 自行 `next_seq`、`close_claim` 寫 `closure_unix`／`retain_until_unix` |
| `facts.rs` | `assemble_gates` 改讀 `gates` 表全部列（`ORDER BY gate_id, revision`；刪除空字串合成與 IntegrationTree 推斷，`crates/thala-store/src/facts.rs` L1208–L1241）；填 `gate_sources`／`evidence_seq`／`candidate_touched_paths`／`worktrees`／`candidate_refs`；`load_skill_list_by_digest`；`workspace_capacity` 改由 worktrees 推導；children 以 `child_name` 欄對 declaration |
| `#[doc(hidden)] insert_claim_facts` | store 不能依賴 testkit，故改為 fail-closed 空殼：永遠回 `InvalidData` 並指向 testkit `write_claim_facts_fixture`（下個 release 刪）；bulk writer 本體在 testkit `fixture_writer.rs`（WP4；§13.8 wp4-dev-02） |

#### thala-testkit（只受黑名單約束）
| 模組 | M2 變動 |
|---|---|
| `git_sim.rs` | `commit_with_work_diff(parents, tree, work_diff)`、`set_merge_tree_for_strategy`、`Resync` 操作執行（建新 commit、回 `ResyncReceipt`）、`Archive` 操作執行（依 fixture 設定改 tree 並回 `ArchiveReceipt`，或 tree 不變回 `None`；§13.8 wp4-dev-01）、refs 集合與 `gc()` 模擬、`CreateCandidateRef`／`RecycleCandidateRef`／`DeleteBranch` 有狀態、覆寫 `changed_paths`／`reachable` |
| `builders.rs` | `ClaimFactsBuilder::development_m2()`／`with_gate_record`／`with_worktree`／`with_candidate_ref`／`with_evidence_seq`／`with_touched_paths`；`build()` 自動填 `gate_sources`（每個 gate → base tip）；`assert_both_paths` 增比對 `gates`（不再疊回）、`gate_sources`、`worktrees`、`candidate_refs`、`evidence_seq`、`candidate_touched_paths` |
| `fixture_writer.rs`（新） | 自 store 搬來的 bulk writer，只呼叫 production `insert_*`；gate evidence 的 origin job 自動補 `applied`＋`Completed`＋`terminal_exit=Some(0)` 的結果列，C4／#1302 反例必須顯式指定 |
| `strategies.rs` | `arb_worktree_events`、`arb_candidate_pair_evidence`、`arb_provenance` 擴到 `CandidateOrigin` |

#### thala-git（新；system git CLI adapter）
| 模組 | 內容 |
|---|---|
| `cli.rs` | `GitCli { repo_dir, git_bin }`；所有呼叫以 `std::process::Command` 走 plumbing（`rev-parse`、`cat-file`、`rev-list --parents`、`merge-base --is-ancestor`、`diff-tree`、`patch-id --stable`、`merge-tree --write-tree`、`commit-tree`、`update-ref`、`worktree list --porcelain`）；環境固定 `GIT_CONFIG_NOSYSTEM=1`、`GIT_CONFIG_GLOBAL=<空檔>`、`LC_ALL=C`、`GIT_TERMINAL_PROMPT=0`；錯誤型別 `GitCliError` |
| `identity.rs` | `candidate_identity_of(commit, base)`（§8.1 三值）、`touched_paths(commit, base)`（`git -c core.quotePath=false diff-tree -r -z --name-only`，NUL 切分、UTF-8 解碼、NFC 正規化；§8.1）、`blob_manifest_hash(files) -> ContentManifest`（repo 內檔案以 `git hash-object --path=<repo 相對路徑> --stdin` 取 clean 後 blob OID，§8.1）、`build_id_of(identity)` |
| `history.rs` | `impl GitHistoryPort for GitCli`：九方法＋覆寫 `changed_paths`／`reachable`；`parents()` 以 `rev-list --parents -n1`，shallow（`rev-parse --is-shallow-repository` 為 true 且 commit 在 `.git/shallow`）回 `None`；`merge_preview` 以 `merge-tree --write-tree --name-only --messages` 取 result tree 與衝突檔案（hunk 區段由 `diff --cc` 解析，L2854） |
| `operation.rs` | `impl GitOperationPort for GitCli`：實作 `CreateCandidateRef`（`update-ref refs/thala/candidates/<claim>/<candidate> <commit>`）、`RecycleCandidateRef`（`update-ref -d`）、`DeleteBranch`、`Resync`（`merge-tree --write-tree <new_base> <source_commit>` 無衝突 → `commit-tree` 以 new_base 為唯一 parent → 驗 patch-id 等於 source work_diff；衝突 → `Failed{Conflict}`；patch-id 漂移 → `Failed{ProviderRejected{code:"resync-diff-drift"}}`）、`FormShipCandidate`（`merge-tree --write-tree <new_base> <source_commit>` 得 result tree 後**必**以 `commit-tree <result_tree> -p <new_base> -p <source_commit>`（strategy 為 `Squash`／`Rebase` 時單 parent `-p <new_base>`）建立 commit，並 `update-ref refs/thala/ship/<claim>/<ship_candidate>` 指向它；`ShipCandidate.result_tree` 必等於該 commit 的 `^{tree}`；此 ref 即 `WorktreeIntent.temp_ref`，供 ShipCandidate 輸入的 job checkout 與 #1302 量測，§13.3；§14 第 9 條）；`Merge`／`CreatePullRequest`／`CloseIssue`／`Archive` 回 `Failed{ProviderRejected{code:"m2-not-implemented"}}` |
| `fixture.rs`（**無 cfg**；§2.1） | `RepoFixture::init(autocrlf)`：固定 `GIT_AUTHOR_*`／`GIT_COMMITTER_*`（`2026-01-01T00:00:00Z`、`thala <thala@example.invalid>`）、`commit.gpgsign=false`、`init.defaultBranch=main`、`core.autocrlf` 依參數、`.gitattributes` `* text=auto` 與 `*.bin -text`；`commit_file`、`branch`、`gc_prune_now`（`-c gc.reflogExpire=now -c gc.reflogExpireUnreachable=now gc --prune=now`）、`tree_readable` |

thala-git 的 pub 型別受完整白名單約束（naming lint 掃 `crates/*/src`）：`GitCli`、`RepoFixture` 在 §4.9／§4.X 宣告；`GitCliError` 走 `*Error` 後綴；`ResyncReceipt` 走 `*Receipt` 後綴。

### 2.4 指令
與 M1 相同（`scripts/gates.sh` 四 gate：fmt／clippy -D warnings／test --workspace／windows cross-check）。M2 追加：`gates.sh` 第五步 `cargo tree -p thala-domain -e normal` 禁字檢查（與 CI 同構，WP0）；本機跑 thala-git 測試需 `git ≥ 2.38`，舊版以 `THALA_GIT_BIN` 指向新版。

---

## 3. 名詞對照表新增列（P1：統一名稱 → Rust 識別字 → SQLite 表名）

單一來源仍為 `crates/thala-domain/src/naming.rs` 的 `UNIFIED_NAMES`；以下列由 WP0 追加（需 §13.2 第 1 項授權），一般 WP 不改。

| 統一名稱 | Rust 識別字 | SQLite |
|---|---|---|
| worktree | `WorktreeRecord`／`WorktreeId`／`WorktreeIntent`／`WorktreeEvent`／`WorktreeOutcome`／`WorktreeCondition`／`WorktreeReason`／`WorktreeFacts` | worktrees／worktree_events |
| candidate ref | `CandidateRefRecord`／`CandidateRefRetainReason`（git ref 名 `refs/thala/candidates/<claim>/<candidate>`） | candidate_refs |
| build-id（candidate target identity） | `BuildId` | jobs.expected_build_id／job_results.actual_build_id |
| gate（定義權威） | `Gate`（既有）＋`ship_required`／`implementation_paths` 欄；`GateRecord` | gates |
| selection（主 agent 決定） | `DecisionKind::CandidateSelected`／`Question::SelectCandidate` | decisions(kind='candidate_selected')；candidate_edges(kind='selection') |
| comparison evidence | `EvidenceSubject::CandidatePair`／`EvidenceVerdict::Preferred` | evidence(subject_kind='candidate_pair', verdict='preferred') |
| Resync（sync 操作） | `GitOperationKind::Resync`／`GitOperationIntent::Resync`／`ProduceReason::Resync`／`ResyncReceipt` | git_operations(kind='resync') |
| blob manifest | `ContentManifest` | candidates.content_hash |
| git adapter | `GitCli`／`GitCliError`／`RepoFixture`（thala-git） | — |

既有對照（m1-spec §3）不變。`Worktree`／`CandidateRef`／`BuildId` 進 `UNIFIED_NAMES` 後同時可由後綴白名單通過；`GitCli`、`RepoFixture`、`ContentManifest`、`GateRecord` 中無後綴者（`GitCli`、`RepoFixture`、`ContentManifest`）必須由 §4.X code block 進 `EXACT_WHITELIST`。

naming lint 擴充（WP0，修改 `crates/thala-domain/tests/naming_lint.rs`——M1 既有檔，**由 WP0 經編排者授權一次修改**，§13.2 第 1 項）：
1. `MARKDOWN_FILES`（L19）加入 `docs/m2-spec.md`。
2. `spec_type_names()`（L479）抽取 `docs/m1-spec.md` ∪ `docs/m2-spec.md` 全部 fenced code block 的 `pub struct|enum|trait`；`spec_types_are_whitelisted` 斷言聯集等於 `EXACT_WHITELIST`。此測試只讀 markdown 與常數，不需要 Rust 型別存在，故 WP0 更新常數後即可全程綠燈（不採空殼宣告）。
3. 新增 `m2_spec_prose_types_are_declared`（鐵律 2 的機械化）：掃 `docs/m2-spec.md` 非 code-fence 行（含表格列），抽取反引號包住、形如 `[A-Z][a-z0-9]+(?:[A-Z][a-z0-9]+)+` 且**前面不是 `::`** 的 token；排除 std／serde 常見名（`BTreeMap`、`BTreeSet`、`Option`、`Vec`、`String`、`PathBuf`、`TempDir`、`Result`、`Box`、`Some`、`None`、`Ok`、`Err`、`Command`、`Connection`）；每個 token 必須滿足其一：出現在 m1-spec 或 m2-spec 的某個 code block 內（任意位置）；是 `UNIFIED_NAMES` 的 Rust 識別字、在 `EXACT_WHITELIST`、或以 `SUFFIX_WHITELIST` 結尾；或已宣告於 `crates/*/src/**/*.rs`（含私有型別與 testkit 型別，以 `struct|enum|trait|type <Name>` 比對）。這比 pub 型別等式寬（容許 enum 變體、函式名、既有私有名），但保證「散文提到的名字一定在某處宣告過」，杜絕規格自創未落地的型別名。
4. 新增 `no_pub_type_alias_for_new_types`（G9）：掃 `crates/thala-domain/src`、`crates/thala-store/src`、`crates/thala-git/src` 的 `pub type`，只允許 M1 既有四個（`ArtifactType`、`ProducerName`、`UnknownReason`、`RequestedAction`）；testkit 不在範圍（`LegalEvolution` 既有）。

黑名單不變。本規格散文避免黑名單字（ASCII 詞邊界比對，大小寫敏感）：隔離狀態一律寫「隔離」、Rust 用 `WorktreeReason::NotRegistered`；C2 的自動同步一律寫「Resync」；計畫中的「phase 特例」一律小寫 `phase`。

---
## 4. 核心型別

通則沿 m1-spec §4：集合用 `BTreeMap`／`BTreeSet`／`Vec`；id 為 `serde(transparent)` newtype；可持久化 struct `deny_unknown_fields`；新欄位一律 `#[serde(default)]`（進 digest 的欄位另加 `skip_serializing_if` 使缺省值不改既有 digest）；不新增任何 `&mut` 修改既有紀錄的 API（V1）。每個小節先列 **M1 掛點**，再列 additive 宣告；M1 既有欄位以註解標示不重複列出。新欄位對 M1 struct literal 的影響與修補授權見 §13.2 第 2 項。

### 4.1 ids.rs（掛點：`crates/thala-domain/src/ids.rs` newtype 慣例，手寫 impl、不用巨集）

```rust
/// worktree 登記列的 id（canonical 字串 `<job_id>@<attempt>`；不進任何 identity）。
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct WorktreeId(pub String);

/// candidate target identity（§17B.4 之二、§17D.2 的 build-id/digest；L2092）。
/// Git candidate：`Digest::of(&("git-tree", tree))`；Blob candidate：`Digest::of(&("blob", content_hash, artifact_type))`。
/// daemon／wrapper 以同一公式對「實際載入執行物所在的 tree」計算後帶回（V4；量測契約見 §13.3）；domain 只比對相等。
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct BuildId(pub Digest);

impl BuildId {
    pub fn of_candidate(identity: &CandidateIdentity) -> BuildId;
    pub fn of_integration_tree(result_tree: &TreeId) -> BuildId;   // ship candidate 輸入的 stage 用
}

/// M1 既有 `pub struct ChildName(pub String)`（`crates/thala-domain/src/ids.rs` L573）無 Default；
/// `DecisionKind::ChildClaimAuthorized.name` 的 `#[serde(default)]` 需要它（§4.3；WP1 修補點，§13.2 第 2 項）。手寫 impl、不用巨集。
impl Default for ChildName {
    fn default() -> Self { ChildName(String::new()) }
}
```

`DomainError` 新變體（additive）：

```rust
pub enum DomainError {
    // …M1 既有變體不變…
    #[error("evidence 的來源 job 沒有已套用且成功（terminal exit 0）的結果")]
    EvidenceOriginNotCompleted,
    #[error("gate evidence 缺少 gate 宣告的 surface：{0:?}")]
    EvidenceSurfacesIncomplete(Surface),
    #[error("gate evidence 的 gate identity 不在權威 gate 清單")]
    EvidenceGateUnknown(GateIdentity),
    #[error("evidence verdict 與 subject 形狀不一致")]
    EvidenceVerdictSubjectMismatch,
    #[error("comparison pair 的兩端不可相同")]
    CandidatePairDegenerate,
    #[error("required skill 名稱無法解析到清單：{name}")]
    RequiredSkillUnresolved { name: String },
    #[error("worktree 事件在目前狀態不合法")]
    WorktreeEventIllegal,
    #[error("blob manifest 路徑不合法：{path}")]
    ManifestPathInvalid { path: String },
    #[error("acceptance 必須恰由一個 job 或一個 git 操作建立")]
    AcceptanceSourceInvalid,
    /// §13.8 m2-adv-01：evidence 的 subject 不是 origin job 的輸入（job 測的是 A，evidence 卻說 B）
    #[error("evidence 的 subject 不是來源 job 的輸入")]
    EvidenceSubjectNotJobInput,
    /// §13.8 m2-adv-02：evidence 自報的 agent／persona 與來源 job 不符
    #[error("evidence 的 provenance 與來源 job 不符")]
    EvidenceProvenanceMismatch,
}
```

### 4.2 gate.rs／plan.rs（掛點：`Gate` 五欄、`GatePin`、`Stage`、`PlanValidationError` 十變體、`validate_plan`）

```rust
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Gate {
    pub id: GateId,
    pub revision: GateRevision,
    pub how_to_execute: String,          // §8.2 三問之一（L753）；bootstrap 寫入的列必非空（`Gate::validate`）
    pub required_environment: String,    // 三問之二；可為空字串表示無特殊環境
    pub evidence_surfaces: BTreeSet<Surface>,  // 三問之三；gate evidence 的 required_surfaces 鍵集合必 ⊇ 此集合（§8.2）；bootstrap 寫入的列必非空
    /// L2072：conventions／preflight-ci 等 ship 前必要 gate。權威只來自 repo gate 定義（經 bootstrap 進 gates 表），
    /// 不來自 Authorization 或 plan；plan 採信時每個 ship_required gate 都必須有 pin 且 spec 有對應驗收標準（§7.1）。
    /// 同 id 多個 revision 並存時（gates 表 append-only），**gate id 的 ship_required 狀態取該 id 最大 revision 列的旗標**
    /// （`ship_required_gate_ids`）；舊 revision 的旗標不算數。ship_required 的 gate 其 pin 必須等於最大 revision（§7.4）。
    #[serde(default)]
    pub ship_required: bool,
    /// L753「candidate 修改 gate 不能在同一 claim 中自我降低標準」：gate 實作在 repo 內的路徑前綴集合（`/` 分隔、相對 repo 根、無前導 `/`）。
    /// 以 `/` 結尾者為目錄前綴；其餘為精確檔案路徑。空集合＝此 gate 的實作不在本 repo（外部 CI 服務），不做自我修改判定；
    /// ship_required 的 gate 不得為空集合（`Gate::validate`，fail-closed）。
    #[serde(default)]
    pub implementation_paths: BTreeSet<String>,
}
// Gate::identity() 不變：Digest::of((id, revision))。ship_required／implementation_paths／how_to_execute 都不進 identity；內容變更只能靠 revision bump。

impl Gate {
    /// bootstrap／insert_gate 前的內容檢查：how_to_execute 非空、evidence_surfaces 非空、ship_required ⇒ implementation_paths 非空、每個路徑合法（無 `..`、無前導 `/`、無 `\`）。
    pub fn validate(&self) -> Result<(), DomainError>;
}

/// 權威清單中 ship_required 的 gate id 集合：對每個 id 取最大 revision 列，其 `ship_required` 為 true 者（§14 第 5 條）。
/// `validate_plan_against_gates`／`bootstrap_gate_pins`／`ship_eligibility` 三處同源。
pub fn ship_required_gate_ids(gates: &[Gate]) -> BTreeSet<GateId>;

/// gates 表一列：gate 定義＋來源 commit（定義取自 target branch 上的哪個 commit；B7）。
/// **只供 store 寫入（`insert_gate`）與載入；domain 純函式不收 `GateRecord`**——`ClaimFacts` 以 `gates: Vec<Gate>`＋`gate_sources` 承載（§14 第 14 條）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GateRecord {
    pub gate: Gate,
    /// repo gate 定義被讀取時的 target branch commit（M3 daemon bootstrap 填；M2 fixture 填 base tip）。
    pub source_commit: CommitId,
    /// Digest::of(&gate)：同 (id, revision) 不同內容即 InvalidData（store 以 PRIMARY KEY＋比對擋）。
    pub content_digest: Digest,
    pub created_seq: Seq,
}

/// L753 自我降低標準判定（純函式）。`touched` 為 candidate 相對 base 觸及的路徑集合（`ClaimFacts.candidate_touched_paths[candidate]`，由 thala-git 填）。
/// 比對語意：touched 路徑 `t` 命中 gate 路徑 `p` ⇔ `t == p`，或 `p` 以 `/` 結尾且 `t` 以 `p` 開頭（目錄前綴）。
/// 回 `Ok(())` 表示不觸及；`Err(path)` 表示觸及該 gate 實作路徑；`touched == None` 且 gate 有 implementation_paths → fail-closed 視為觸及（回 `Err("<unknown>")`）。
pub fn gate_self_modification(gate: &Gate, touched: Option<&BTreeSet<String>>) -> Result<(), String>;

/// §7.3 gate bootstrap 的純函式：由權威 gate 定義列與 spec 形成 plan 應有的 pin 集合。
/// 規則：每條 `MachineGate{gate}` 驗收標準 → 取該 gate id **最新 revision**（gates 中最大者）的 `GatePin`；gate id 不在 gates → `GatePinUnresolved`；
/// 每個 `ship_required` gate id（`ship_required_gate_ids`）若 spec 無對應 `MachineGate` 驗收標準 → `ShipGateWithoutCriterion(GateId)`。
/// planner 只能在此集合上調整 revision（降版受 §7.4 約束；ship_required 的 gate 不得降版），不得自創 gate。
pub fn bootstrap_gate_pins(gates: &[Gate], spec: &Spec) -> Result<Vec<GatePin>, Vec<PlanValidationError>>;
```

```rust
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Stage {
    pub id: StageId,
    pub persona: Persona,
    pub inputs: Vec<StageInput>,
    pub outputs: Vec<StageOutput>,
    pub required_skill_digests: BTreeSet<Digest>,
    /// §9.1 L797 `Persona.required_skills[]` 的落點：以名稱宣告、plan 採信時解析為 required_skill_digests（§7.5）。
    /// 空集合不序列化 → M1 既有 Stage 的 `contract_digest()` 不變（`s8_stage_contract_digest_unchanged_for_m1_stages`）。
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    pub required_skill_names: BTreeSet<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PlanValidationError {
    // …M1 十變體不變…
    /// gate pin 在權威 gate 清單找不到同 (id, revision)（C4 #380：plan 不得 pin 不存在的 gate）
    GatePinUnresolved(GatePin),
    /// gate pin 對應的定義列沒有來源 commit 紀錄（B7；fail-closed）
    GateSourceUnknown(GatePin),
    /// gate pin 對應定義列的 source_commit 不在 target branch 歷史（定義來自 candidate tree 或外部）
    GateSourceNotOnTarget(GatePin),
    /// 權威清單中 ship_required 的 gate 未被 pin（L2072）
    ShipGateNotPinned(GateId),
    /// ship_required 的 gate 在 spec 無對應 MachineGate 驗收標準（ship_eligibility 才有 criterion 可擋）
    ShipGateWithoutCriterion(GateId),
    /// 新 plan revision 的某 gate pin revision 低於前一版同 gate pin，且 planning_risk.modifies_gate_infrastructure 為 false（G8；降版不得靜默）。
    /// 對 ship_required 的 gate 另加：pin.revision 低於該 id 的最大 revision 亦屬此錯誤（首版 plan 亦適用——無前一版時以「最大 revision」為基準；§7.4、§14 第 5 條）
    GatePinDowngradeUnflagged(GatePin),
    /// stage.required_skill_names 中有名稱在 skill 清單 snapshot 不存在或 Invalid
    RequiredSkillUnresolved { stage: StageId, name: String },
    /// wp9-gap-07：workflow producer 名稱沒有同字串的 plan stage
    ProducerWithoutStage(ProducerName),
    /// 高風險 plan 需要獨立 plan review，但 PlanAdopted.plan_review 缺或 subject 不是 Plan{plan, revision}（G13）
    PlanReviewMissing,
}

/// 掛點：`validate_plan(plan, spec, workflow)` 簽名不變、仍只做 M1 十項。
/// M2 第二層驗證（store `adopt_plan` 與 domain `check_definitions` 皆呼叫；同源）：
pub fn validate_plan_against_gates(
    plan: &Plan,
    previous: Option<&Plan>,          // 前一個已採信 revision（降版判定）；首版 None
    gates: &[Gate],                   // 權威 gate 清單（全部列；M2 起自 gates 表載入 = facts.gates）
    sources: &BTreeMap<GateIdentity, CommitId>,   // 每個定義列的來源 commit（= facts.gate_sources；缺鍵 → GateSourceUnknown）
    on_target: &dyn Fn(&CommitId) -> bool,   // source_commit 是否在 target branch 歷史（呼叫端以 GitHistoryPort::contains 綁定；domain 零 I/O）
    skills: &SkillListSnapshot,       // plan.skill_list_digest 對應的清單
    spec: &Spec,
    workflow: &Workflow,
) -> Result<(), Vec<PlanValidationError>>;
// 不收 GateRecord（§14 第 14 條）：store `adopt_plan` 自 gates 表組出 (gates, sources)，domain `check_definitions` 直接傳 facts.gates／facts.gate_sources。
// pin 解析一律以 (id, revision)：`gates.iter().find(|g| g.identity() == pin.identity())`。

/// §7.1-3：高風險 plan 的獨立 review 檢查。`decision` 為 PlanAdopted；`evidence` 為其 plan_review 指向的 evidence（若有）。
/// 規則：`plan.planning_risk.is_high()` 且 `auth.require_plan_review_on_risk` → 必須 Some，且 `evidence.subject == EvidenceSubject::Plan{plan: plan.id, revision: plan.revision}`、producer 為 Reviewer、verdict Pass、accepted；否則 `PlanReviewMissing`。
pub fn validate_plan_review(plan: &Plan, auth: &Authorization, plan_review: Option<&Evidence>) -> Result<(), PlanValidationError>;

/// §7.5：名稱→digest 解析；名稱不存在或 Invalid → Err(RequiredSkillUnresolved)。
pub fn resolve_required_skills(names: &BTreeSet<String>, list: &SkillListSnapshot) -> Result<BTreeSet<Digest>, DomainError>;
```

### 4.3 evidence.rs／decision.rs（掛點：`EvidenceSubject` 三變體、`EvidenceVerdict` 兩變體、`EvidenceWire` 驗證、`DecisionKind` 九變體）

```rust
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "snake_case")]
pub enum EvidenceSubject {
    Candidate(CandidateId),
    ShipCandidate(ShipCandidateId),
    Spec(SpecVersionRef),
    /// kind 5 compare/tournament 的 pairwise comparison evidence 主體（L560；wp9-gap-02）。
    /// 不變量：`left < right`（CandidateId 字串序）；wire 反序列化與 `candidate_pair` 建構子強制，違反 → 反序列化失敗／`CandidatePairDegenerate`。
    CandidatePair { left: CandidateId, right: CandidateId },
    /// 高 planning-risk plan 的獨立 review 主體（L780；G13）：綁定被審 plan 的 revision，Spec 層 reviewer Pass 不能冒充 plan review。
    Plan { plan: PlanId, revision: u32 },
}

impl EvidenceSubject {
    /// 兩端排序後建構；a == b → Err(CandidatePairDegenerate)。
    pub fn candidate_pair(a: CandidateId, b: CandidateId) -> Result<EvidenceSubject, DomainError>;
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EvidenceVerdict {
    Pass,
    Fail { findings: Vec<Finding> },
    /// 只允許搭配 `EvidenceSubject::CandidatePair`，且 winner ∈ {left, right}；其他 subject 用它 → `EvidenceVerdictSubjectMismatch`（wire 驗證）。
    /// 不參與驗收標準判定（§6.3 視為「非 criterion evidence」）；只供 selection 問題的 considered 集合與 `Comparisons.done` 投影。
    Preferred { winner: CandidateId },
}

/// C4 #379 第二型（§9.2）：evidence 接受前的來源可採性。純函式；store `accept_evidence` 與 domain 第 1 段對帳（pending result 隨附的 evidence）都呼叫。
/// `results` 為 origin job 的結果與其 acceptance 配對（§14 第 15 條）：M1 `JobResult` 無 acceptance 欄（`crates/thala-domain/src/job.rs` L169–174；acceptance 是
/// `accept_job_result(job, result) -> ResultAcceptance` 的回傳值），`ClaimFacts` 只載 `pending_results`。domain 唯一呼叫點為 §6.1 對帳段：results 由本輪 `pending_results`
/// 中屬於該 origin job 者配 `accept_job_result` 現算；store `accept_evidence` 自 `job_results` 列的 `acceptance`／`outcome`／`terminal_exit` 欄組出切片。`JobResult` wire 不加欄。
/// 判定序：(1) origin job 存在且 persona ≠ Builder（M1 既有 `Evidence::new` 已擋，wire 載入再擋）；
/// (2) results 中有一筆 `(r, ResultAcceptance::Applied)` 且 `r.outcome` 為 `Completed`；
/// (3) producer 為 Gate 且 verdict 為 Pass → 該結果 `terminal_exit == Some(0)`（`None` 或非 0 → `EvidenceOriginNotCompleted`，fail-closed；B8）；
/// (4) producer 為 Gate{identity} → identity 必在 `gates`（`g.identity() == identity`；**不在 → `EvidenceGateUnknown(identity)`，fail-closed，不得接受**，§14 第 9 條），
///     且其 `evidence_surfaces` ⊆ `ev.required_surfaces.keys()`（`evidence_surfaces_complete`）；
/// (5) subject 為 CandidatePair ⇔ verdict 為 Preferred（`EvidenceVerdictSubjectMismatch`）；
/// (6) subject 必須是 origin job 的輸入（§13.8 m2-adv-01，`EvidenceSubjectNotJobInput`）：`Candidate(c)` ⇒ `origin.input.candidate_input == Some(c)`；
///     （或 selector stage——§6.4(2)，`StageInput::Spec`——的 `origin.input.seed_inputs[c.id] == BuildId::of_candidate(identity)`；§13.8 m2-adv-18）；
///     `ShipCandidate(s)` ⇒ `origin.input.ship_candidate_input == Some(s)`；`CandidatePair{left, right}` ⇒ `origin.input.seed_inputs["left"/"right"]`
///     等於兩端 candidate 的 `BuildId::of_candidate(identity)`（candidate 由 `candidates` 查；查不到 → Err）；`Spec`／`Plan` ⇒ origin 的 candidate_input 與 ship_candidate_input 皆為 None；
/// (7) provenance 必須等於 origin job（§13.8 m2-adv-02，`EvidenceProvenanceMismatch`）：`ev.provenance.agent_model == origin.agent_model` 且 `ev.provenance.persona == origin.persona`。
/// 任一不成立 → Err；evidence 仍可 `accepted=0` 留歷史，但不得 0→1。gate evidence 的 verdict 由 harvest 自 wrapper 回報形成，不得取自 payload（§9.2 (2′)）。
pub fn evidence_admissible(ev: &Evidence, origin: &Job, results: &[(JobResult, ResultAcceptance)], gates: &[Gate], candidates: &[Candidate]) -> Result<(), DomainError>;

pub fn evidence_surfaces_complete(ev: &Evidence, gate: &Gate) -> Result<(), DomainError>;
```

```rust
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DecisionKind {
    // …M1 九變體不變，除 ChildClaimAuthorized 增一欄…
    ChildClaimAuthorized {
        child: ClaimId,
        /// wp9-gap-04：綁定 workflow 宣告的 child 名稱；M1 既有列缺此欄時以 `ChildName("")` 載入並由 store 以 claims.child_name 補齊。
        #[serde(default)]
        name: ChildName,
    },
    /// kind 4 generate→select 的主 agent 決定（L558；wp9-gap-01；G3）。由 `Question::SelectCandidate{considered}` 取得；
    /// `considered` 為當時全部已接受的 candidate 集合（含 selected）；`selection_evidence` 為 selector reviewer 的 evidence（可空）。
    /// selector 結果不改任何 evidence validity（L558）：此 decision 不是 `evidence_applicability` 的輸入。
    CandidateSelected {
        selected: CandidateId,
        considered: BTreeSet<CandidateId>,
        selection_evidence: BTreeSet<EvidenceId>,
        spec_version: u32,
    },
    /// §17F.4 條件 (3)「Core 已明確記錄不接受、無需保留」的紀錄形狀（G2）：
    /// 該 commit 不成為 candidate、不建 candidate ref，worktree 可依四條件回收。
    CandidateNotRetained {
        commit: CommitId,
        job: JobRef,
        reason: NonEmptyString,
    },
}
```

### 4.4 job.rs（掛點：`InputManifest` 六欄、`JobResultBinding` 五欄、`JobResult` 四欄、`BindingMismatch` 六變體、`accept_job_result`、`liveness`）

```rust
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct InputManifest {
    pub skill_list_digest: Digest,
    pub required_skill_digests: BTreeSet<Digest>,
    pub seed_inputs: BTreeMap<String, Digest>,
    pub candidate_input: Option<CandidateId>,
    pub ship_candidate_input: Option<ShipCandidateId>,
    pub memory_bundle: Option<Digest>,
    /// #1302：本 job 必須在哪個 candidate target 上執行。由 §6.6 依 stage input 機械填入：
    /// CurrentCandidate → `BuildId::of_candidate(current source)`；ShipCandidate → `BuildId::of_integration_tree(result_tree)`；Spec／ChildOutput → None。
    /// 進 `InputManifest::digest()`；`None` 不序列化，M1 manifest digest 不變（B6）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expected_build: Option<BuildId>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct JobResultBinding {
    pub job: JobRef,
    pub stage_contract_digest: Digest,
    pub input_manifest_digest: Digest,
    pub runtime_instance_id: String,
    pub resolved_agent_model: AgentModel,
    /// #1302：daemon／shell wrapper 對「實際載入執行物所在 tree」算出的 build-id（V4：由 envelope 帶回，不由 LLM 自報；量測契約 §13.3）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub actual_build: Option<BuildId>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct JobResult {
    pub binding: JobResultBinding,
    pub outcome: JobOutcome,
    pub used_skills: Vec<(String, Digest)>,
    pub result_seq: Seq,
    /// B8：wrapper 觀測到的 terminal process exit code（Core 可觀測事實，不是 LLM 自報）。None＝wrapper 未回報（M1 列、或 M3 前的 fixture）。
    /// gate evidence 的 Pass 只在 Some(0) 時可被接受（`evidence_admissible` 第 3 條）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub terminal_exit: Option<i32>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BindingMismatch {
    JobId, Attempt, StageContract, InputManifest, RuntimeInstance, AgentModel,
    /// #1302 test-target-mismatch：`job.input.expected_build == Some(e)` 且 `binding.actual_build != Some(e)`（含 None：fail closed）。
    /// 呼叫端對它與 AgentModel 同處置：該 attempt 標 ContractViolation、evidence 不接受（§6.1）。
    BuildId,
}
// accept_job_result(job, result) 簽名不變；expected_build 為 None 時不比對（Spec／ChildOutput 輸入的 stage）。
// liveness(env, current_instance)：current_instance 為空字串 → Liveness::Unknown（wp11-gap-11 fail-closed）；其餘 M1 規則不變。

/// G8：launch 前檢查 manifest 涵蓋 stage 必備 skill：`manifest.required_skill_digests ⊇ stage.required_skill_digests ∪ resolve_required_skills(stage.required_skill_names, list)`；
/// 缺 → Err(RequiredSkillMissing{name})（M1 既有變體）。不改 `InputManifest::new` 簽名。
pub fn input_manifest_covers_stage(manifest: &InputManifest, stage: &Stage, list: &SkillListSnapshot) -> Result<(), DomainError>;
```

### 4.5 candidate.rs／facts.rs／git_operation.rs／ship_candidate.rs／next_step.rs（掛點：`AcceptanceRecord`、`ClaimFacts`、`GitOperationKind`、`GitOperationResult`、`ShipBlocker`、`GitOperationIntent`、`ProduceReason`、`Question`、`Diagnostic`）

```rust
/// 掛點：M1 `AcceptanceRecord { by_job: JobRef, seq, checks }`。B1：Resync 子代由 git 操作接受，沒有 job。
/// 不變量：`by_job`／`by_operation` 恰一個 Some（`AcceptanceRecord::new` 與 wire 反序列化強制 → `AcceptanceSourceInvalid`）。
/// M1 JSON（只有 by_job）照常反序列化；序列化時 `by_operation: None` 不輸出，bytes 與 M1 相同。
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct AcceptanceRecord {
    pub by_job: Option<JobRef>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub by_operation: Option<OperationId>,
    pub seq: Seq,
    pub checks: CandidateChecks,
}

/// 掛點：M1 `CandidateOrigin { JobOutput, Resync{from,new_base}, ConflictResolution{from,ship_candidate}, ChildOutput, Imported }`（`crates/thala-domain/src/candidate.rs` L133）。
/// §14 第 1 條：Archive 成功且改變 tree 時的新 candidate 不用 `Imported`（M1 對 Imported 不走 lineage、`candidate_builder_job` 回 None），改用 additive 變體。
/// `Imported` 維持 M1 語意：無 parent、無 edge。lineage.parent 必為 Some(from)。store 寫 `candidate_edges(kind='archive')`（§5.3 `candidate_edges` 重建放寬 CHECK）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CandidateOrigin {
    // …M1 五變體不變…
    Archive { from: CandidateId },
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ClaimFacts {
    // …M1 欄位不變（gates: Vec<Gate> 改為 gates 表全部列，見 §5.4；store 以 ORDER BY gate_id, revision 載入；
    //   domain 任何以 gate 查表的地方一律以 plan pin 的 (id, revision) 解析，未被 pin 的列對 criterion 分類與 integration 判定不可見，§6.3-6）…
    /// wp9-gap-03／wp11-gap-09：store 自 `evidence.created_seq` 填入；`evidence_order` 優先取此表，缺項才退回 M1 推定鏈。
    #[serde(default)]
    pub evidence_seq: BTreeMap<EvidenceId, Seq>,
    /// §8.1：Git candidate 相對 base 觸及的路徑集合（thala-git `diff-tree --name-only`）；缺鍵＝不可得 → `gate_self_modification` fail-closed。不進 `Candidate.id`。
    #[serde(default)]
    pub candidate_touched_paths: BTreeMap<CandidateId, BTreeSet<String>>,
    /// B7：每個 gate 定義的來源 commit（store 自 gates.source_commit 填；testkit builder 以 base tip 填）。缺鍵 → `GateSourceUnknown`。
    #[serde(default)]
    pub gate_sources: BTreeMap<GateIdentity, CommitId>,
    /// §10：本 claim 名下全部 worktree 登記列（含已刪除；Cleanup Zero 只計未刪除）。
    #[serde(default)]
    pub worktrees: Vec<WorktreeRecord>,
    /// §10：本 claim 的 candidate ref 保留列。
    #[serde(default)]
    pub candidate_refs: Vec<CandidateRefRecord>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GitOperationKind {
    FormShipCandidate, CreatePullRequest, Merge, CloseIssue, Archive, CreateCandidateRef, RecycleCandidateRef, DeleteBranch,
    /// C7「必要時 sync」／C2：把 source candidate 的 work-diff 重放到新 base，產生 `CandidateOrigin::Resync` 子代（§6.5）。
    /// 衝突時 Failed{Conflict} → 走 P4 conflict flow（builder ConflictResolution），不重試 Resync。
    Resync,
}

/// Resync 成功的回報（adapter 計算、Core 只接受值）：新 commit、其 tree、重放後的 work_diff（必須等於 source 的 work_diff，否則 adapter 回 Failed）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ResyncReceipt {
    pub commit: CommitId,
    pub tree: TreeId,
    pub work_diff: WorkDiffId,
    pub touched_paths: BTreeSet<String>,
}

/// Archive 成功且改變 tree 的回報（§13.8 wp4-dev-01，編排者 2026-10-09 裁決）：store 沒有 git，
/// 新 candidate 的 tree／work_diff／touched_paths 一律由 adapter（M2 為 SimGit fixture）算好帶回，
/// 與 `ResyncReceipt` 同形；tree 不變時 adapter 回 `None`，store 不建 candidate（§8.3 列 15）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ArchiveReceipt {
    pub commit: CommitId,
    pub tree: TreeId,
    pub work_diff: WorkDiffId,
    pub touched_paths: BTreeSet<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GitOperationResult {
    Succeeded {
        receipt: Option<MergeReceipt>,
        ship_candidate: Option<ShipCandidateId>,
        pr_number: Option<u64>,
        /// Resync 成功時必為 Some；store `record_git_operation_result` 以它建立 Resync candidate（§5.4）。
        #[serde(default, skip_serializing_if = "Option::is_none")]
        resync: Option<ResyncReceipt>,
        /// Archive 成功且 tree 改變時為 Some；store 以它建立 Archive 子代（§5.4）。其他操作與 tree 不變時為 None。
        #[serde(default, skip_serializing_if = "Option::is_none")]
        archive: Option<ArchiveReceipt>,
        completed_seq: Seq,
    },
    Failed { failure: GitOperationFailure, completed_seq: Seq },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ShipBlocker {
    // …M1 十變體不變…
    /// B18／L2072：ship_required gate 在現行 ship candidate 上無 Applicable 且 Pass 的 accepted evidence（第二層防線，不依賴 plan 驗證鏈）
    ShipGateNotPassed(GateId),
    /// kind 4／5：accepted candidate 數達 generators（或 tournament 完成）但無 CandidateSelected 決定
    SelectionMissing,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum GitOperationIntent {
    // …M1 其餘七變體不變…
    /// §13.8 m2-adv-06／08：M1 的 unit 變體改為帶 candidate 與其 commit（Core 據此建 GitOperation：expected_source = source_commit、
    /// expected_result = ResultTree(candidate tree)、candidate = Some(candidate)）；接受時觸發與結案路徑共用。
    CreateCandidateRef { candidate: CandidateId, source_commit: CommitId },
    Resync { source: CandidateId, source_commit: CommitId, new_base: TargetTip },
}

// git_operation.rs：`GitOperation` additive 一欄（§13.8 m2-adv-06／09；`git_operations.candidate_id` 欄於 0003 補）。
// pub struct GitOperation { …M1 九欄不變…, #[serde(default, skip_serializing_if = "Option::is_none")] pub candidate: Option<CandidateId> }
// kind = CreateCandidateRef 時 candidate、expected_source、expected_result(ResultTree) 皆必填；adapter 以 candidate 命名 ref、驗 tree，不再由 direct parent 推 identity。

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ProduceReason {
    Initial, AlreadyRunning, SemanticRepair { failed_attempt: JobRef }, ConflictResolutionReview { resolution: CandidateId }, IntegrationRepair { evidence: EvidenceId }, Retry, Reassign,
    /// 該 stage 以 CurrentCandidate 為輸入，而 current source 已被 Resync 子代取代：在子代上重跑（只對 required_surfaces 含 Base 的 gate 發生，§6.4）。
    Resync { from: CandidateId, to: CandidateId },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Question {
    // …M1 八變體不變…
    /// L753：candidate 觸及 pinned gate 的實作路徑；該 gate 在此 candidate 上的 evidence 不得滿足驗收標準，需主 agent 核准 gate 變更（核准＝採用新 plan revision 切到新 gate revision，並把 planning_risk.modifies_gate_infrastructure 設 true）。
    ApproveGateChange { gate: GateId, candidate: CandidateId },
    /// kind 4／5（G3）：accepted candidate 數達 generators（或 tournament 勝出集合已定）但無 CandidateSelected 決定；主 agent 以 `CandidateSelected` 回應。
    SelectCandidate { considered: BTreeSet<CandidateId> },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Diagnostic {
    // …M1 四變體不變（含 DefinitionLowConfidence(Vec<&'static str>)，payload 只能放編譯期字面值，不改）…
    GateImplementationTouched { gate: GateId, candidate: CandidateId, path: String },
    /// §6.4-2／B12：`SelectionContract.criteria` 中對不到 spec 驗收標準 id 者（runtime 值，故不用 DefinitionLowConfidence；§14 第 18 條）
    SelectionCriterionUnmapped { criterion: AcceptanceCriterionId },
}
// 私有 `DiagnosticWire`（`crates/thala-domain/src/next_step.rs` L197）同步加兩個新變體（WP1，§13.2 第 2 項）。
```

對外字串（projection `question_label`／`diagnostic_label`，c3 測試釘死格式）：`ApproveGateChange` → 「請主 agent 核准 gate 變更」；`SelectCandidate` → 「請主 agent 選擇 candidate」；`GitOperationIntent::Resync` → 「git 操作：sync candidate 到新 target」；`ProduceReason::Resync` 不對外；`ShipGateNotPassed` → 「ship gate 尚未通過」；`SelectionMissing` → 「尚無 candidate 選擇」；`SelectionCriterionUnmapped` → 「selection 準則對不到 spec 驗收標準」。

### 4.6 worktree.rs（新模組）與 candidate ref（掛點：`GitOperationKind::CreateCandidateRef`／`RecycleCandidateRef`／`DeleteBranch` 既有變體、`RuntimeEnvelope` 五欄、`jobs.terminal_collected`、`Plan.required_closing_operations`）

```rust
/// §17F.2 兩階段登記的第一階段紀錄（store 先寫此列，daemon 才 `git worktree add`）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WorktreeIntent {
    pub id: WorktreeId,               // canonical `<job_id>@<attempt>`
    pub job: JobRef,
    pub claim: ClaimId,
    pub path: String,                 // 只是字串；不進任何 identity；平台差異留 daemon
    pub branch: Option<BranchName>,   // builder 工作分支 `thala/<claim>/<stage>/<attempt>`（唯讀 job 為 None）
    /// 暫存 ref：stage 以 `StageInput::ShipCandidate` 為輸入時必為 Some(`refs/thala/ship/<claim>/<ship_candidate>`)——`FormShipCandidate` 成功時由 adapter 以
    /// `commit-tree` 建立的 commit（§2.3 operation.rs）；daemon 以此 ref checkout，wrapper 對 `HEAD^{tree}` 算 `BuildId::of_integration_tree`（§13.3；§14 第 9 條）。其餘 stage 為 None。
    pub temp_ref: Option<String>,
}

/// G15：daemon 建 worktree 的契約（純函式；取代改 ReadyJob 欄位）。Builder stage → 有 branch；Reviewer／Planner → ReadOnly（branch None）。
/// path = `<root>/<claim>/<job_id>/<attempt>`（`/` 分隔；daemon 自行轉平台分隔符）。`ship_candidate` 為該 stage 輸入的 active ship candidate（無則 None）。
pub fn worktree_intent_for(job: &JobRef, stage: &Stage, claim: &ClaimId, ship_candidate: Option<&ShipCandidateId>, root: &str) -> WorktreeIntent;

/// §17F.2～§17F.4 的狀態事件（append-only；store 以事件列持久化，見 §5）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WorktreeEvent {
    Intended,                         // 寫入建立意圖
    Created,                          // git worktree add 成功
    Deleted,                          // 四條件成立後刪除成功
    /// 清理失敗（§17F.4「清理失敗要進 doctor，不能靜默忽略」）
    CleanupFailed { reason: String },
}

/// 由事件序列推導的目前狀態（純投影；store 不存狀態欄，只鏡像 deleted_seq 供 partial unique index）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WorktreeRecord {
    pub intent: WorktreeIntent,
    pub events: Vec<(Seq, WorktreeEvent)>,   // 依 seq 遞增
}

impl WorktreeRecord {
    pub fn is_created(&self) -> bool;     // 有 Created 且無 Deleted
    pub fn is_deleted(&self) -> bool;
    /// 事件合法性：Intended→Created→Deleted；CleanupFailed 只能在 Created 之後且可重複；其餘 → Err(WorktreeEventIllegal)
    pub fn apply(&self, seq: Seq, event: WorktreeEvent) -> Result<WorktreeRecord, DomainError>;
}

/// §17F.4 四條件（純資料，呼叫端自 facts 組）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WorktreeCondition {
    /// (1) process tree 已退出：依 RuntimeEnvelope (pid, process_start_time, nonce) 比對 daemon 回報；liveness Unknown → false（fail-closed）
    pub process_exited: bool,
    /// (2) terminal 結果已被 Core 收取：`jobs.terminal_collected`
    pub terminal_collected: bool,
    /// (3) 該 job 產出的 candidate 已被接受 → 必須有該 candidate 的 `candidate_refs` 列（未回收）；產出未被接受 → 必須有 `DecisionKind::CandidateNotRetained{job}`；
    ///     無產出 commit（唯讀 job）→ true（§13.8 m2-adv-07：CandidateNotRetained 只適用未接受的產出，不能代替已接受 candidate 的 ref）
    pub output_preserved: bool,
    /// (4) 沒有其他 job／claim 把它列為輸入：無任何 current job 的 `InputManifest.candidate_input`／`ship_candidate_input` 指向此 worktree 產出的 candidate（或以它為 source 的 ship candidate），且無 child claim 以它為 ChildOutput
    pub not_referenced: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WorktreeReason {
    ProcessStillRunning,
    TerminalNotCollected,
    OutputNotPreserved,
    StillReferenced,
    NotCreated,          // 只有 Intended 無 Created：補完或回收由 daemon 依意圖決定，不走刪除路徑
    AlreadyDeleted,
    /// 目錄存在但無意圖紀錄（§17F.2「不是 thala 建的」）：隔離、不刪、進 doctor（B17）
    NotRegistered,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WorktreeOutcome {
    Delete,
    /// 任一條件不成立：保留並進 doctor（reasons 即 doctor 的「無法刪除原因」）
    Keep { reasons: Vec<WorktreeReason> },
}

/// §17F.4：四條件全成立且 record 處於 Created 才 Delete；否則 Keep。純函式。
pub fn worktree_cleanup(record: &WorktreeRecord, cond: &WorktreeCondition) -> WorktreeOutcome;

/// §10.2 條件事實組裝（§13.8 m2-adv-16）：由 `ClaimFacts`（store 載入的 jobs／candidates／candidate_refs／decisions／children 與
/// `current_runtime_instance_id`）組出 record 所屬 job 的四條件。純函式；store 端測試以真實 SQLite 列驅動。
pub fn worktree_condition(facts: &ClaimFacts, record: &WorktreeRecord) -> WorktreeCondition;

/// §17F.2 中斷恢復決策（daemon 重啟時呼叫；M2 只測決策）：`path` 下的目錄是否對應某 intent。
/// 無 intent → Keep{[NotRegistered]}；有 intent 無 Created 且目錄存在 → 回 `Ok(Created)` 補事件；有 intent 無 Created 且目錄不存在 → 回 `Ok(Deleted)` 直接回收意圖。
pub fn classify_directory(path: &str, exists: bool, records: &[WorktreeRecord]) -> Result<WorktreeEvent, WorktreeOutcome>;

/// §17F.6 Cleanup Zero 的輸入（claim 結案後由 facts 組）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WorktreeFacts {
    pub worktrees: Vec<WorktreeRecord>,
    pub local_branches: BTreeSet<BranchName>,   // 該 claim 名下仍存在的本地分支（daemon 回報）
    pub temporary_refs: BTreeSet<String>,       // 仍存在的暫存 ref；candidate ref 不在此集合
}

/// claim 結案後：worktree(Created 未 Deleted)=0 ∧ local_branches=0 ∧ temporary_refs=0 → Ok；否則 Err 列出殘留。candidate ref 不計入（§17F.6）。
pub fn cleanup_zero(facts: &WorktreeFacts) -> Result<(), Vec<String>>;
```

```rust
/// §17F.3／§17F.7 candidate ref 保留列（放 candidate.rs）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CandidateRefRecord {
    pub claim: ClaimId,
    pub candidate: CandidateId,
    pub ref_name: String,                     // refs/thala/candidates/<claim>/<candidate>
    pub created_by: OperationId,              // CreateCandidateRef 成功的 git 操作
    pub recycled_by: Option<OperationId>,     // RecycleCandidateRef 成功的 git 操作（寫一次）
    /// 保留到期（unix 秒；store 在 claim 結案時以 `closure_unix + retention_secs` 寫入；retention 預設 90 天，Paul 可調，§13.1 第 5 項）
    pub retain_until_unix: Option<i64>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CandidateRefRetainReason {
    ClaimOpen,
    RetentionNotExpired,
    ReferencedByEvidence(EvidenceId),
    ReferencedByChildClaim(ClaimId),
    ParentClaimOpen(ClaimId),                 // §17F.7：父 claim 結案前子 claim 的 ref 不回收
    ReferencedByJevDataset,                   // M2 只保留變體；引用查詢屬 §22（L2856）
}

/// §17F.7 保留資格：被接受／附 evidence 的 reject／被 evidence 或子 claim 引用的未選中 candidate → 必須有 candidate ref。
pub fn candidate_ref_required(candidate: &Candidate, evidence: &[Evidence], children: &[ChildClaimFact]) -> bool;

/// §17F.7 回收判定：claim 已結案 ∧ 父 claim 已結案 ∧ now ≥ retain_until ∧ 無 evidence／子 claim 引用 → Ok；否則 Err(reason)。純函式；`now_unix` 由呼叫端注入。
pub fn candidate_ref_recyclable(rec: &CandidateRefRecord, facts: &ClaimFacts, parent_closed: Option<bool>, now_unix: i64) -> Result<(), CandidateRefRetainReason>;
```

### 4.7 ContentManifest（candidate.rs；L447；m1-spec §1.3 L89 留 M2；G5）

```rust
/// Blob candidate 多檔內容的 canonical manifest。entries 以 path 排序（BTreeMap）；每筆為 (path, entry digest)；
/// `content_hash = Digest::of(&manifest)`（canonical_json；artifact_type 進 manifest）。entry digest 由 thala-git `blob_manifest_hash` 計算，domain 只收結構。
/// entry digest 規則（§8.1；§14 第 7 條，兩平台一致）：檔案位於 repo 工作樹內 → `Digest::of(&("git-blob", oid))`，oid 為 `git hash-object --path=<repo 相對路徑> --stdin`
/// 對 bytes 套用 `.gitattributes` clean 正規化後的 blob OID（`text=auto` 下 CRLF／LF checkout 得同一 OID；`-text` 者不正規化）；
/// 檔案在 repo 外 → `Digest::of(&("raw", sha256(bytes)))`。兩者皆為 Digest，manifest 結構不變。
/// 路徑規則（`ContentManifest::new` 驗證，違反 → `ManifestPathInvalid`）：UTF-8、NFC、`/` 分隔、無前導 `/`、無 `.`／`..` 區段、無 `\`、非空。單檔 blob＝單一 entry。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ContentManifest {
    pub artifact_type: ArtifactType,
    pub entries: BTreeMap<String, Digest>,
}

impl ContentManifest {
    pub fn new(artifact_type: ArtifactType, entries: BTreeMap<String, Digest>) -> Result<ContentManifest, DomainError>;
    pub fn content_hash(&self) -> Digest;
}
```

### 4.8 ports.rs additive 方法（掛點：`GitHistoryPort` 九方法；`ports_exposes_exactly_the_three_domain_traits` 不變；G6）

```rust
pub trait GitHistoryPort {
    // …M1 九方法不變…
    /// base..commit 之間變更的路徑集合（`/` 分隔、已排序）。預設 `None`＝不可得 → `gate_self_modification` fail-closed；
    /// SimGit（有設定時）與 thala-git 覆寫。Blob candidate 回 Some(空集合)。
    fn changed_paths(&self, _base: &CommitId, _commit: &CommitId) -> Option<BTreeSet<String>> { None }
    /// commit 是否仍可自任一 ref 到達（GC 讀回 fixture 用）；預設 None＝無法判定。
    fn reachable(&self, _commit: &CommitId) -> Option<bool> { None }
}
// 預設實作的參數必加底線（`cargo clippy --all-targets -- -D warnings` 下 `unused_variables` 會轉紅；§14 第 19 條）；SimGit／thala-git 覆寫時使用原名 `base`／`commit`。
```

`parents()` 契約補強（wp15-gap-01）：adapter 只能回「完整 direct parents」或 `None`（commit 未知／shallow 截斷）；不得回部分 parents。`reconcile_merge` 對 `None` 維持 Pending（fail-closed，不新增變體）。

### 4.9 thala-git 型別（掛點：`GitHistoryPort`、`GitOperationPort::execute`——皆不改簽名）

```rust
/// system git CLI adapter（§13.1 第 4 項 ADR）。所有子程序以固定環境執行：GIT_CONFIG_NOSYSTEM=1、GIT_CONFIG_GLOBAL=<空檔>、LC_ALL=C、GIT_TERMINAL_PROMPT=0。
#[derive(Debug, Clone)]
pub struct GitCli {
    pub repo_dir: std::path::PathBuf,
    pub git_bin: std::path::PathBuf,
}

#[derive(Debug, thiserror::Error)]
pub enum GitCliError {
    #[error("git 子程序失敗：{command}: {stderr}")]
    Command { command: String, stderr: String },
    #[error("git 輸出無法解析：{0}")]
    Parse(String),
    #[error("commit 不存在或 history 被截斷：{0}")]
    Unavailable(String),
    #[error("git 版本不足：需要 ≥ 2.38，實際 {0}")]
    VersionTooOld(String),
}

impl GitCli {
    pub fn open(repo_dir: impl Into<std::path::PathBuf>) -> Result<GitCli, GitCliError>;   // 檢查版本 ≥ 2.38
    /// §8.1：由 Git object 導出 candidate identity 的三值；不讀 checkout bytes。
    pub fn candidate_identity_of(&self, claim: &ClaimId, commit: &CommitId, base: &CommitId) -> Result<CandidateIdentity, GitCliError>;
    pub fn touched_paths(&self, commit: &CommitId, base: &CommitId) -> Result<BTreeSet<String>, GitCliError>;
    pub fn blob_manifest_hash(&self, artifact_type: ArtifactType, files: &[(String, std::path::PathBuf)]) -> Result<ContentManifest, GitCliError>;
    pub fn is_shallow(&self) -> bool;
}
impl GitHistoryPort for GitCli { /* 九方法＋changed_paths／reachable 覆寫；parents() 對 shallow 邊界 commit 回 None */ }
impl GitOperationPort for GitCli { /* CreateCandidateRef／RecycleCandidateRef／DeleteBranch／Resync／FormShipCandidate；其餘 Failed{ProviderRejected{code:"m2-not-implemented"}} */ }

/// 測試用確定性 repo（測試用型別，production 不呼叫；無 cfg、無 feature——理由見 §2.1）：固定 author／committer 名稱與時間、`commit.gpgsign=false`、`core.autocrlf` 依參數、`.gitattributes` 固定。
#[derive(Debug)]
pub struct RepoFixture {
    pub dir: tempfile::TempDir,
    pub cli: GitCli,
}
impl RepoFixture {
    pub fn init(autocrlf: bool) -> RepoFixture;
    pub fn commit_file(&self, path: &str, bytes: &[u8], message: &str) -> CommitId;
    pub fn branch(&self, name: &str, at: &CommitId);
    pub fn gc_prune_now(&self);                            // -c gc.reflogExpire=now -c gc.reflogExpireUnreachable=now gc --prune=now
    pub fn tree_readable(&self, tree: &TreeId) -> bool;   // `cat-file -e` ＋ `ls-tree -r` 全部 blob 可讀
    pub fn clone_shallow(&self) -> RepoFixture;            // `clone --depth 1`
}
```

### 4.X M2 additive 型別定稿（白名單抽取用）

本節把上述新增 pub 型別名稱集中再宣告一次，供 `spec_type_names()` 抽取；同名型別正式宣告以 §4.1～§4.9 為準。M1 既有型別（`Gate`、`Stage`、`InputManifest`…）已在 m1-spec 抽取集，不重列。

```rust
pub struct WorktreeId(pub String);
pub struct BuildId(pub Digest);
pub struct GateRecord { /* §4.2 */ }
pub struct ResyncReceipt { /* §4.5 */ }
pub struct ArchiveReceipt { /* §4.5；§13.8 wp4-dev-01 */ }
pub struct WorktreeIntent { /* §4.6 */ }
pub enum WorktreeEvent { Intended, Created, Deleted, CleanupFailed { reason: String } }
pub struct WorktreeRecord { /* §4.6 */ }
pub struct WorktreeCondition { /* §4.6 */ }
pub enum WorktreeReason { ProcessStillRunning, TerminalNotCollected, OutputNotPreserved, StillReferenced, NotCreated, AlreadyDeleted, NotRegistered }
pub enum WorktreeOutcome { Delete, Keep { reasons: Vec<WorktreeReason> } }
pub struct WorktreeFacts { /* §4.6 */ }
pub struct CandidateRefRecord { /* §4.6 */ }
pub enum CandidateRefRetainReason { ClaimOpen, RetentionNotExpired, ReferencedByEvidence(EvidenceId), ReferencedByChildClaim(ClaimId), ParentClaimOpen(ClaimId), ReferencedByJevDataset }
pub struct ContentManifest { /* §4.7 */ }
pub struct GitCli { /* §4.9 */ }
pub enum GitCliError { /* §4.9 */ }
pub struct RepoFixture { /* §4.9 */ }
```

純函式一覽（不進白名單，列供 WP 對照）：`stage_required_skill_digests`（wp5-dev-13）、`BuildId::of_candidate`、`BuildId::of_integration_tree`、`Gate::validate`、`gate_self_modification`、`bootstrap_gate_pins`、`ship_required_gate_ids`、`validate_plan_against_gates`、`validate_plan_review`、`resolve_required_skills`、`input_manifest_covers_stage`、`EvidenceSubject::candidate_pair`、`evidence_admissible`、`evidence_surfaces_complete`、`AcceptanceRecord::new`、`ContentManifest::new`／`content_hash`、`worktree_intent_for`、`worktree_cleanup`、`WorktreeRecord::apply`、`classify_directory`、`cleanup_zero`、`candidate_ref_required`、`candidate_ref_recyclable`、`independent_review_count`、`workflow_progress_with_trace`、`resync_required`（§6.5）。

---
## 5. SQLite schema migration 0002

`crates/thala-store/migrations/0002_m2.sql`；**不改 0001 檔**（m1-spec §5 設計要點 8；重建表以逐列複製保留全部內容，解讀為「不算改 0001」，§13.1 第 7 項請 Paul 覆核）。0002 只做三類事：(a) `ALTER TABLE … ADD COLUMN`＋新 trigger；(b) 新表；(c) 五張表重建以放寬 CHECK（SQLite 不能 ALTER CHECK）：`candidates`、`candidate_edges`、`evidence`、`decisions`、`git_operations`。語句**順序**有硬性要求（§5.3 開頭；§14 第 6／10 條）。另有 `0003_m2_evidence_guards.sql`（§5.5）承載 G1 兩個 gate evidence trigger，與 fixture writer 同包落地（§14 第 11 條）；M2 出關時 `MIGRATIONS` 為 0001～0003、`user_version = 3`。

### 5.0 migration runner（B5；修改 M1 `migrate.rs`，由 WP2 承擔，§13.2 第 3 項）

實測（sqlite 3.45.1，本稿複測評審 3 的結果）：`PRAGMA foreign_keys=ON` 且交易內 `DROP TABLE evidence` 在 `decisions.reviewer_evidence_id` 有參照列時回 `FOREIGN KEY constraint failed`；`PRAGMA defer_foreign_keys=ON` 無效；只有交易外 `PRAGMA foreign_keys=OFF` 可行，且 `legacy_alter_table=0` 下 `ALTER TABLE … RENAME` 後 `decisions` 的 FK 文字仍指向 `evidence`。因此 `migrate_with` 改為 SQLite 官方十二步：

1. 交易外 `PRAGMA foreign_keys = OFF`（記住原值）。
2. `BEGIN IMMEDIATE`；讀 `user_version`；逐檔執行；每檔後 `PRAGMA foreign_key_check` 必回空集合，否則 rollback 並回 `StoreError::ForeignKeyCheck{version, violations}`；`PRAGMA user_version = n`。
3. `COMMIT`。
4. 交易外 `PRAGMA foreign_keys = ON` 並斷言回 1（否則 `ForeignKeysDisabled`）；`connection.rs` 在 migrate 之後再斷言一次。

```rust
// crates/thala-store/src/connection.rs（M1 既有 enum；M2 additive 變體）
pub enum StoreError {
    // …M1 既有變體不變（Sqlite、ForeignKeysDisabled、RecursiveTriggersDisabled、Migration、Json、InvalidData、MergeQueueHeadMismatch）…
    /// migration 執行後 `PRAGMA foreign_key_check` 非空（整批已 rollback）
    #[error("migration {version} 留下外鍵違反：{violations} 列")]
    ForeignKeyCheck { version: u32, violations: usize },
}
```

`connection.rs` 開連線契約另加 `PRAGMA legacy_alter_table` 必為 0 的斷言；**不得**以 `PRAGMA legacy_alter_table=ON` 繞過 §5.3 的 RENAME 問題（與此斷言衝突）。測試：`v1_database_migrates_to_v2_preserving_rows`（以 `migrate_with(&[(1,…)])` 建 M1 庫、寫入**含被參照列**的 seed——decisions→evidence、candidates→jobs、ship_candidates→candidates、git_operations→ship_candidates，且 **`decisions` 至少一列（任何 kind）**，使 RENAME 時的 schema 重解析在測試中必然觸發 0001 的跨表 trigger（§14 第 10 條）——再 `migrate()` 到 2，逐表 `count(*)` 與逐列 canonical digest 相等、`PRAGMA foreign_key_check` 空、`PRAGMA integrity_check` 為 ok、trigger 集合等於 `TRIGGERS`）、`migration_rebuild_with_cross_table_trigger_reference_succeeds`（M1 庫含 decisions／candidates 列，0002 全程不報 `no such table`／`no such column`）、`migration_0002_statement_order_passes_rename_test`（以 `sqlite_master` 斷言 0002 執行後每個 `ALTER TABLE … RENAME` 之前 schema 內不存在參照待重建表新欄的 trigger：實作為逐語句執行 0002 並在每個 RENAME 前檢查 `sqlite_master.sql` 中所有 trigger 參照的 `table.column` 都存在）、`migration_runner_rejects_fk_violation_introduced_by_migration`（注入一支刪除被參照列的假 migration → Err 且 `user_version` 不變）、`migration_runner_restores_foreign_keys_on`。備案（若 WP2 實測仍不可行）：pair／selection／resync 以側表承載而不動 CHECK；但這會讓 applicability 的 subject 比對跨表，只在主案失敗時啟用並回報 `spec_gaps`。

### 5.1 新欄位（ADD COLUMN）

```sql
-- #1302：job 的 expected candidate target identity（InputManifest.expected_build 的鏡像欄；NULL = 該 stage 無 target）
ALTER TABLE jobs ADD COLUMN expected_build_id TEXT;
-- V4 guard 之一：鏡像欄不可改寫（與 M1 jobs_binding_immutable 並列為 V4 guard；M1 trigger 不重建、不改欄位清單）
CREATE TRIGGER jobs_expected_build_immutable BEFORE UPDATE OF expected_build_id ON jobs
  BEGIN SELECT RAISE(ABORT, 'V4: job 綁定欄位不可改寫'); END;
-- V4 guard 之二（§14 第 4 條）：鏡像欄必與 input_manifest_json.$.expected_build 一致，封住「NULL 欄位繞過 job_results_build_id_mismatch_is_history_only」
CREATE TRIGGER jobs_expected_build_matches_manifest BEFORE INSERT ON jobs
  WHEN NEW.expected_build_id IS NOT json_extract(NEW.input_manifest_json, '$.expected_build')
  BEGIN SELECT RAISE(ABORT, 'V4: expected_build_id 必須等於 input manifest 內容'); END;

-- #1302／B8：結果帶回的實際執行 target identity 與 wrapper 觀測的 terminal exit
ALTER TABLE job_results ADD COLUMN actual_build_id TEXT;
ALTER TABLE job_results ADD COLUMN terminal_exit INTEGER;
-- actual_build_id 必與 binding_json.$.actual_build 一致（cross-column 以 trigger 表達）
CREATE TRIGGER job_results_actual_build_matches_binding BEFORE INSERT ON job_results
  WHEN NEW.actual_build_id IS NOT json_extract(NEW.binding_json, '$.actual_build')
  BEGIN SELECT RAISE(ABORT, 'V4: actual_build_id 必須等於 binding 內容'); END;
-- #1302 機械驗證：expected 非 NULL 而 actual 不等（含 NULL）時 acceptance 必為 history_only、mismatch_json 必含 "build_id"
CREATE TRIGGER job_results_build_id_mismatch_is_history_only BEFORE INSERT ON job_results
  WHEN EXISTS (SELECT 1 FROM jobs j WHERE j.job_id = NEW.job_id AND j.attempt = NEW.attempt AND j.expected_build_id IS NOT NULL
               AND (NEW.actual_build_id IS NULL OR NEW.actual_build_id <> j.expected_build_id))
       AND (NEW.acceptance <> 'history_only' OR instr(coalesce(NEW.mismatch_json,''), '"build_id"') = 0)
  BEGIN SELECT RAISE(ABORT, 'C4: test-target-mismatch 的結果只能留歷史'); END;

-- wp9-gap-04／wp11-gap-07：child claim 的宣告名稱
ALTER TABLE claims ADD COLUMN child_name TEXT;
CREATE UNIQUE INDEX claims_child_name ON claims(parent_claim_id, child_name) WHERE child_name IS NOT NULL;
CREATE TRIGGER claims_child_name_immutable BEFORE UPDATE OF child_name ON claims
  WHEN OLD.child_name IS NOT NULL BEGIN SELECT RAISE(ABORT, 'V1: child 名稱不可改寫'); END;

-- §17F.7：candidate ref 回收需要結案時刻（unix 秒；store close_claim 寫入；M1 列為 NULL）
ALTER TABLE claims ADD COLUMN closure_unix INTEGER;
```

（`candidates.touched_paths_json`／`accepted_operation_id` 隨 §5.3 重建一併加入。）

### 5.2 新表

```sql
-- wp11-gap-01／B7：gate 定義權威（append-only；identity = (gate_id, revision)；repo 層級，無 claim_id）
CREATE TABLE gates (
  gate_id              TEXT    NOT NULL,
  revision             INTEGER NOT NULL CHECK (revision >= 1),
  how_to_execute       TEXT    NOT NULL CHECK (length(trim(how_to_execute)) > 0),
  required_environment TEXT    NOT NULL,
  evidence_surfaces_json TEXT  NOT NULL CHECK (json_array_length(evidence_surfaces_json) >= 1),
  ship_required        INTEGER NOT NULL DEFAULT 0 CHECK (ship_required IN (0,1)),
  implementation_paths_json TEXT NOT NULL DEFAULT '[]',
  source_commit        TEXT    NOT NULL,       -- 定義取自 target branch 的哪個 commit（bootstrap 填）
  content_digest       TEXT    NOT NULL CHECK (length(content_digest) = 64),
  created_seq          INTEGER NOT NULL,
  PRIMARY KEY (gate_id, revision),
  CHECK (ship_required = 0 OR json_array_length(implementation_paths_json) >= 1)
);
CREATE TRIGGER gates_immutable BEFORE UPDATE ON gates BEGIN SELECT RAISE(ABORT, 'V1: gate 定義不可改寫'); END;
CREATE TRIGGER gates_no_delete BEFORE DELETE ON gates BEGIN SELECT RAISE(ABORT, 'V1: gates append-only'); END;

-- §17F.2：worktree 建立意圖（第一階段）；deleted_seq 為 deleted 事件的鏡像（同交易寫一次），供 live 唯一性索引
CREATE TABLE worktrees (
  worktree_id TEXT PRIMARY KEY,
  job_id      TEXT NOT NULL, attempt INTEGER NOT NULL,
  claim_id    TEXT NOT NULL REFERENCES claims(claim_id),
  path        TEXT NOT NULL,
  branch      TEXT,
  temp_ref    TEXT,
  created_seq INTEGER NOT NULL,
  deleted_seq INTEGER,
  FOREIGN KEY (job_id, attempt) REFERENCES jobs(job_id, attempt)
);
CREATE UNIQUE INDEX worktrees_path_live   ON worktrees(path)   WHERE deleted_seq IS NULL;   -- 同路徑同時只能有一個 live 登記（L2826）
CREATE UNIQUE INDEX worktrees_branch_live ON worktrees(branch) WHERE deleted_seq IS NULL AND branch IS NOT NULL;
CREATE UNIQUE INDEX worktrees_job ON worktrees(job_id, attempt);                             -- 一個 attempt 一個 worktree
CREATE TRIGGER worktrees_immutable BEFORE UPDATE OF worktree_id, job_id, attempt, claim_id, path, branch, temp_ref, created_seq ON worktrees
  BEGIN SELECT RAISE(ABORT, 'V1: worktree 登記不可改寫'); END;
CREATE TRIGGER worktrees_deleted_once BEFORE UPDATE OF deleted_seq ON worktrees
  WHEN OLD.deleted_seq IS NOT NULL BEGIN SELECT RAISE(ABORT, 'V1: worktree 刪除紀錄不可改寫'); END;
CREATE TRIGGER worktrees_no_delete BEFORE DELETE ON worktrees BEGIN SELECT RAISE(ABORT, 'V1: worktrees append-only'); END;

-- §17F.2～§17F.4：worktree 狀態事件（append-only；狀態由事件推導）
CREATE TABLE worktree_events (
  worktree_id TEXT NOT NULL REFERENCES worktrees(worktree_id),
  seq         INTEGER NOT NULL,
  kind        TEXT NOT NULL CHECK (kind IN ('intended','created','deleted','cleanup_failed')),
  detail_json TEXT NOT NULL DEFAULT '{}',   -- cleanup_failed.reason
  PRIMARY KEY (worktree_id, seq)
);
-- 合法轉移由 domain WorktreeRecord::apply 判定後再 insert；DDL 擋最明顯的兩種
CREATE TRIGGER worktree_events_no_after_deleted BEFORE INSERT ON worktree_events
  WHEN EXISTS (SELECT 1 FROM worktree_events e WHERE e.worktree_id = NEW.worktree_id AND e.kind = 'deleted')
  BEGIN SELECT RAISE(ABORT, 'V1: 已刪除 worktree 不再接受事件'); END;
CREATE TRIGGER worktree_events_created_requires_intended BEFORE INSERT ON worktree_events
  WHEN NEW.kind = 'created' AND NOT EXISTS (SELECT 1 FROM worktree_events e WHERE e.worktree_id = NEW.worktree_id AND e.kind = 'intended')
  BEGIN SELECT RAISE(ABORT, 'V1: worktree 須先登記建立意圖'); END;
CREATE TRIGGER worktree_events_immutable BEFORE UPDATE ON worktree_events BEGIN SELECT RAISE(ABORT, 'V1: worktree 事件不可改寫'); END;
CREATE TRIGGER worktree_events_no_delete BEFORE DELETE ON worktree_events BEGIN SELECT RAISE(ABORT, 'V1: worktree 事件 append-only'); END;

-- §17F.3／§17F.7：candidate ref 保留
CREATE TABLE candidate_refs (
  ref_name      TEXT PRIMARY KEY,                       -- refs/thala/candidates/<claim>/<candidate>
  claim_id      TEXT NOT NULL REFERENCES claims(claim_id),
  candidate_id  TEXT NOT NULL REFERENCES candidates(candidate_id),
  created_by    TEXT NOT NULL REFERENCES git_operations(operation_id),
  recycled_by   TEXT REFERENCES git_operations(operation_id),
  retain_until_unix INTEGER,
  CHECK (ref_name = 'refs/thala/candidates/' || claim_id || '/' || candidate_id)
);
CREATE UNIQUE INDEX candidate_refs_candidate ON candidate_refs(candidate_id);
CREATE TRIGGER candidate_refs_recycle_once BEFORE UPDATE ON candidate_refs
  WHEN OLD.recycled_by IS NOT NULL BEGIN SELECT RAISE(ABORT, 'V1: candidate ref 回收紀錄不可改寫'); END;
CREATE TRIGGER candidate_refs_identity_immutable BEFORE UPDATE OF ref_name, claim_id, candidate_id, created_by ON candidate_refs
  BEGIN SELECT RAISE(ABORT, 'V1: candidate ref 身分不可改寫'); END;
CREATE TRIGGER candidate_refs_no_delete BEFORE DELETE ON candidate_refs BEGIN SELECT RAISE(ABORT, 'V1: candidate_refs append-only'); END;
-- §17F.3 TOCTOU（L2842）：builder worktree 的 deleted 事件必須在其產出 candidate 的 candidate ref 已建立之後，或 Core 已記錄不接受
CREATE TRIGGER worktree_events_deleted_requires_preserved BEFORE INSERT ON worktree_events
  WHEN NEW.kind = 'deleted' AND EXISTS (
    SELECT 1 FROM worktrees w JOIN candidates c ON c.accepted_job_id = w.job_id AND c.accepted_attempt = w.attempt
    WHERE w.worktree_id = NEW.worktree_id
      AND NOT EXISTS (SELECT 1 FROM candidate_refs r WHERE r.candidate_id = c.candidate_id)
      AND NOT EXISTS (SELECT 1 FROM decisions d WHERE d.kind = 'candidate_not_retained' AND d.not_retained_job_id = w.job_id AND d.not_retained_attempt = w.attempt))
  BEGIN SELECT RAISE(ABORT, 'V1: 已接受 candidate 須先以 candidate ref 保留再刪 worktree'); END;
```

### 5.3 表重建（放寬 CHECK；在 §5.0 的 FK-OFF 交易內執行）

**0002 檔內語句順序（硬性；§14 第 6／10 條）**。sqlite 3.45.1 實測（本稿複測）：(i) `CREATE TRIGGER` 參照不存在的表／欄可以成功，但其後任一 `ALTER TABLE … RENAME`（`legacy_alter_table=0`）會重新解析全部 trigger 並回 `error in trigger …: no such table／no such column`，整批 rollback；(ii) 0001 的 `decisions_derived_requires_conflict_resolution_candidate`（BEFORE INSERT ON decisions，body `SELECT 1 FROM candidates`）不在 candidates 表上，不會被 candidates 的「舊表全部 trigger」DROP 涵蓋，`DROP TABLE candidates` 後的 `ALTER TABLE candidates_m2 RENAME TO candidates` 必回 `no such table: main.candidates`。因此 0002 的段落順序固定為：

1. §5.1 全部 `ALTER TABLE … ADD COLUMN` 與其 trigger／index（這些 trigger 只參照未重建表的既有欄）。
2. `DROP TRIGGER` 0001 全部**跨表** BEFORE INSERT trigger：`decisions_derived_requires_adopted_conflict_judgment`、`decisions_derived_requires_conflict_resolution_candidate`（兩者皆在第 5 步原樣重建）。
3. 五表重建，順序 `candidates` → `candidate_edges` → `evidence` → `decisions` → `git_operations`。每張表：`CREATE TABLE <t>_m2 (...)` → `INSERT INTO <t>_m2 (<舊欄位…>) SELECT <舊欄位…> FROM <t>` → `DROP TRIGGER` 該表全部 trigger → `DROP TABLE <t>` → `ALTER TABLE <t>_m2 RENAME TO <t>` → 重建索引與該表**自身**的 M1 UPDATE／DELETE trigger（**名稱不變**）。此步**不**建立任何參照他表的 trigger。
4. §5.2 新表：`gates`、`worktrees`、`worktree_events`、`candidate_refs`（含各自的 immutability trigger 與 index）。
5. 全部跨表 trigger：重建第 2 步 DROP 的兩個 P4 trigger（原文）；新增 `decisions_plan_adopted_review_subject`（下）、`worktree_events_deleted_requires_preserved`（§5.2 末；參照 `decisions.not_retained_*`、`candidates.accepted_*`、`candidate_refs`，全在此時已存在）。

G1 的兩個 gate evidence trigger **不在 0002**（§5.5）。差異欄如下，其餘與 0001 逐字相同（WP2 自 `0001_init.sql` 對應段落複製）：

```sql
-- candidates（B1）：acceptance 可由 job 或 git 操作建立；加 touched_paths_json
--   accepted_job_id TEXT, accepted_attempt INTEGER,
--   accepted_operation_id TEXT REFERENCES git_operations(operation_id),
--   touched_paths_json TEXT,                       -- JSON 陣列；NULL = 不可得；不進 identity
--   CHECK ((accepted_seq IS NULL) = (accepted_job_id IS NULL AND accepted_operation_id IS NULL)),
--   CHECK (accepted_job_id IS NULL OR accepted_operation_id IS NULL),
--   CHECK ((accepted_job_id IS NULL) = (accepted_attempt IS NULL)),
--   CHECK ((accepted_seq IS NULL) = (acceptance_json IS NULL)),
--   -- §14 第 3 條：有改動（work_diff 非空）的 Git candidate 不得宣稱「未觸及任何路徑」；空集合＝fake-green 最便宜的寫法，與 NULL 同視為不可得
--   CHECK (kind <> 'git' OR work_diff_id = '<Digest::of("empty") 的 hex，WP2 以 thala-domain 常數字面值寫入>' OR touched_paths_json IS NULL OR json_array_length(touched_paths_json) >= 1)
--   candidates_identity_immutable 的欄位清單加 touched_paths_json

-- candidate_edges（§14 第 1 條）：kind 加 'archive'（Archive 改 tree 的子代；lineage.parent = 原 candidate）
--   kind TEXT NOT NULL CHECK (kind IN ('resync','conflict_resolution','chain_input','selection','child_output','archive')),
--   candidate_edges_no_delete 原樣重建

-- evidence：subject_kind 加 'candidate_pair'／'plan'；verdict 加 'preferred'；pair 右端與 winner 欄
--   subject_kind TEXT NOT NULL CHECK (subject_kind IN ('candidate','ship_candidate','spec','candidate_pair','plan')),
--   subject_id   TEXT NOT NULL,                    -- candidate_pair 時為 left；plan 時為 '<plan_id>@<revision>'
--   subject_right_id TEXT,
--   verdict TEXT NOT NULL CHECK (verdict IN ('pass','fail','preferred')),
--   winner_candidate_id TEXT,
--   CHECK ((subject_kind = 'candidate_pair') = (subject_right_id IS NOT NULL)),
--   CHECK (subject_kind <> 'candidate_pair' OR subject_id < subject_right_id),
--   CHECK ((verdict = 'preferred') = (winner_candidate_id IS NOT NULL)),
--   CHECK ((subject_kind = 'candidate_pair') = (verdict = 'preferred')),
--   CHECK (verdict <> 'preferred' OR winner_candidate_id IN (subject_id, subject_right_id))
--   evidence_content_immutable 的欄位清單加 subject_right_id、winner_candidate_id
--   （G1／B8 的 evidence_requires_applied_gate_result／evidence_insert_requires_applied_gate_result 移至 0003，§5.5）

-- decisions：kind 加 'candidate_selected'／'candidate_not_retained'
--   kind TEXT NOT NULL CHECK (kind IN (…M1 九值…, 'candidate_selected', 'candidate_not_retained')),
--   not_retained_commit TEXT, not_retained_job_id TEXT, not_retained_attempt INTEGER,
--   CHECK (kind <> 'candidate_selected' OR source_candidate_id IS NOT NULL),
--   CHECK ((kind = 'candidate_not_retained') = (not_retained_commit IS NOT NULL AND not_retained_job_id IS NOT NULL AND not_retained_attempt IS NOT NULL))
--   P4 兩個 BEFORE INSERT trigger 在第 5 步原樣重建（不在本步）
-- 第 5 步新增（§14 第 16 條）：M1 insert_decision_tx 以 json(&decision.kind) 寫 content_json，DecisionKind 為 serde 外部標記 enum，
-- PlanAdopted 的 JSON 形狀是 {"plan_adopted":{"plan":…,"revision":…,"plan_review":…}}，故路徑必帶 $.plan_adopted 前綴；
-- 且 §5.4 要求 insert_decision(PlanAdopted{plan_review: Some(e)}) 寫 reviewer_evidence_id = e，否則本 trigger 恆為空操作。
CREATE TRIGGER decisions_plan_adopted_review_subject BEFORE INSERT ON decisions
  WHEN NEW.kind = 'plan_adopted' AND NEW.reviewer_evidence_id IS NOT NULL AND NOT EXISTS (
    SELECT 1 FROM evidence e WHERE e.evidence_id = NEW.reviewer_evidence_id AND e.subject_kind = 'plan'
      AND e.subject_id = json_extract(NEW.content_json, '$.plan_adopted.plan') || '@' || json_extract(NEW.content_json, '$.plan_adopted.revision'))
  BEGIN SELECT RAISE(ABORT, 'G13: plan review evidence 必須以被審 plan revision 為 subject'); END;

-- git_operations（B1）：kind 加 'resync'；Resync 結果欄
--   kind TEXT NOT NULL CHECK (kind IN (…M1 八值…, 'resync')),
--   result_candidate_id TEXT REFERENCES candidates(candidate_id),   -- resync 成功時建立的子代
--   result_tree TEXT, result_work_diff_id TEXT,
--   CHECK (kind <> 'resync' OR (expected_source_commit IS NOT NULL AND expected_target_commit IS NOT NULL)),
--   CHECK (kind <> 'resync' OR result_kind IS NULL OR result_kind = 'failed' OR (result_candidate_id IS NOT NULL AND result_tree IS NOT NULL AND result_work_diff_id IS NOT NULL))
--   git_operations_request_immutable／result_immutable 原樣重建
```

`constraints.rs` 新案見 §11 C。`schema::TRIGGERS` 不因重建而增名（名稱相同）；新增的 trigger 另列。

### 5.4 store 行為變動（write.rs／facts.rs）

| 項目 | 規則 |
|---|---|
| `insert_gate(conn, &GateRecord)` | 先 `Gate::validate`；同 (id, revision) 重複 insert：`content_digest` 相同冪等、不同 → `StoreError::InvalidData`（與 `insert_workflow` 同模式）；`source_commit` 必填 |
| `adopt_plan` | **新簽名** `adopt_plan(conn, plan_id, revision, decision, on_target: &dyn Fn(&CommitId) -> bool)`（M1 為四參數，`crates/thala-store/src/write.rs` L433；§14 第 12 條）；採信前呼叫 `validate_plan`（M1）、`validate_plan_against_gates`（gates／sources 自 `gates` 表組出；`on_target` 由呼叫端傳入，testkit `adopt_plan_revision_and_reload` 以 `SimGit::contains` 綁定）與 `validate_plan_review`；任一 Err → 不寫 decision、回 `InvalidData`（C4：fake-green 不能被 plan 接受）。呼叫端 `adopt_plan_revision_and_reload`（`crates/thala-testkit/src/builders.rs` L948）與本函式同在 WP4 修改 |
| `assemble_gates` | 讀 `gates` 表**全部**列（B18），`ORDER BY gate_id, revision`（§14 第 2 條：facts.gates 順序兩路確定）；`facts.gate_sources` 自 `source_commit` 填；不再合成空字串 Gate、不再由 stage inputs 推斷 IntegrationTree |
| `insert_job` | 寫 `expected_build_id = input_manifest.expected_build`（與 `input_manifest_json.$.expected_build` 由 trigger `jobs_expected_build_matches_manifest` 交叉約束） |
| `accept_job_result` | 寫 `actual_build_id = binding.actual_build`、`terminal_exit`；acceptance 由 domain `accept_job_result` 決定（含 `BuildId` mismatch） |
| `accept_evidence` | 先 `evidence_admissible(ev, origin job, results, gates)`，`results` 自 `job_results` 列的 `acceptance`／`outcome`／`terminal_exit` 欄組出 `Vec<(JobResult, ResultAcceptance)>`、`gates` 為 gates 表全部列；Err → 不 0→1、回 `InvalidData`（evidence 列保留 accepted=0 作歷史）；0003 trigger 為第二層 |
| `insert_evidence` | pair subject 寫 `subject_id=left`、`subject_right_id=right`；`Preferred` 寫 `verdict='preferred'`、`winner_candidate_id`；`Plan` subject 寫 `subject_kind='plan'`、`subject_id='<plan>@<revision>'` |
| `insert_candidate` | 依 `lineage.origin` 機械寫 `candidate_edges`：Resync→`resync`（parent=from）、ConflictResolution→`conflict_resolution`（parent=from）、Archive→`archive`（parent=from；§14 第 1 條）、ChildOutput(claim)→`child_output`（parent=該 child 的 terminal candidate，查 `claims.child_name`＋candidates）、JobOutput 且 origin job 的 `input_manifest_json.$.candidate_input` 非 NULL→`chain_input`（parent=該 candidate）；Imported 不寫 edge（維持 M1 語意：無 parent）；寫 `touched_paths_json`（呼叫端自 `ClaimFacts.candidate_touched_paths` 或 adapter 提供；Git candidate 且 work_diff 非空時不得為 `[]`，§5.3 CHECK） |
| `insert_decision(CandidateSelected)` | 寫 `source_candidate_id=selected`；對每個 `considered − {selected}` 寫 `candidate_edges(parent=considered_i, child=selected, kind='selection')` |
| `insert_decision(PlanAdopted{plan_review: Some(e)})` | 寫 `reviewer_evidence_id = e`（M1 `insert_decision_tx` 只對 `DerivedApproval` 填此欄，`crates/thala-store/src/write.rs` L829–866；§14 第 16 條）；`None` 時維持 NULL。trigger `decisions_plan_adopted_review_subject` 據此生效 |
| `record_git_operation_result(Archive, Succeeded)` | `archive: Some(receipt)` 時同交易建立 candidate（identity `Git{tree: receipt.tree, base: 原 candidate 的 base, work_diff: receipt.work_diff}`、`touched_paths` 取 `receipt.touched_paths`、`CandidateOrigin::Archive{from: 原 candidate}`、`lineage.parent = Some(from)`、`spec_version` 同 source、acceptance `by_operation`）；`archive: None`（tree 不變）→ 不建新 candidate（§8.3 列 15）；`receipt.tree == 原 candidate tree` 視為 InvalidData（adapter 契約：tree 不變必回 None）。store 不重新計算 work_diff（它沒有 git；§13.8 wp4-dev-01）。M2 adapter 對 Archive 回 `m2-not-implemented`，此規則以 SimGit fixture 驗證（SimGit 的 Archive 執行依 fixture 設定回 `ArchiveReceipt` 或 `None`） |
| `insert_decision(CandidateNotRetained)` | 寫 `not_retained_commit`／`not_retained_job_id`／`not_retained_attempt` |
| `record_git_operation_result(Resync, Succeeded{resync})` | 同交易：建立 candidate（identity `Git{tree: resync.tree, base: expected_target_commit, work_diff: resync.work_diff}`、`CandidateOrigin::Resync{from: source, new_base}`、`spec_version` 同 source、`accepted = Some(AcceptanceRecord{by_job: None, by_operation: Some(op), seq, checks: source.checks})`、`touched_paths_json` 自 `resync.touched_paths`）；寫 `result_candidate_id`／`result_tree`／`result_work_diff_id`；`resync.work_diff ≠ source.work_diff` → `InvalidData`（adapter 應已回 Failed） |
| `insert_worktree_intent`／`append_worktree_event` | 先 domain `WorktreeRecord::apply` 驗合法再寫；`deleted` 事件同交易 `UPDATE worktrees SET deleted_seq`；未登記目錄（`classify_directory` 回 `Keep{[NotRegistered]}`）**不寫 worktrees 列**，只寫 `notifications`（hint）供 doctor |
| `insert_candidate_ref`／`recycle_candidate_ref` | 綁定成功的 git 操作；`candidate_ref_recyclable` Ok 才允許 recycle |
| `close_claim` | 寫 `closure_unix`（呼叫端注入）；對該 claim 全部 `candidate_refs` 寫 `retain_until_unix = closure_unix + retention_secs`（retention 由呼叫端注入，預設 90×86400） |
| `load_claim_facts` | `gates` 以 `ORDER BY gate_id, revision` 載入；填 `evidence_seq`（全部 evidence 的 created_seq）、`candidate_touched_paths`（非 NULL 者）、`gate_sources`、`worktrees`（intent＋events）、`candidate_refs`；`workspace_capacity = authorization.max_concurrent_jobs_global − count(worktrees WHERE deleted_seq IS NULL AND 有 created 事件)`；children 以 `child_name` 對 declaration（無 child_name 的 M1 列退回 workflow identity 比對） |
| `load_skill_list_by_digest(conn, &Digest) -> Option<SkillListSnapshot>` | 以 `snapshots_body_digest` 索引查 kind='skill_list'；wp12-gap-01 |
| merge queue `apply_event(ClaimReady)` | 忽略呼叫端 seq，同交易 `next_seq` 發號（wp11-gap-08） |
| watermark | `spec_latest_version`／`authorization_latest_version` 高於最大內容 row → `InvalidData`（wp11-gap-02） |

`schema::TABLES` 25 張（＋gates、worktrees、worktree_events、candidate_refs）；`TRIGGERS` 新增上列全部名稱（0003 的兩個由 WP4 追加，§5.5）；`immutability.rs` 的 `IMMUTABLE_TRIGGERS`／`INSERT_GUARD_TRIGGERS` 分別收 UPDATE／DELETE guard 與 BEFORE INSERT guard；`tests/immutability.rs::CASES` 每個新 UPDATE／DELETE guard 一案。

### 5.5 migration 0003：gate evidence 結果 guard（G1／B8；§14 第 11 條）

`crates/thala-store/migrations/0003_m2_evidence_guards.sql`，只含下列兩個 trigger；由 WP4（store write／facts＋testkit 合包）交付，與 `fixture_writer.rs` 自動補結果列、M1 store 測試 seed 修補**同包同時**落地。理由：若放在 0002（WP2），`migrate()` 套用的瞬間，M1 既有路徑——testkit `write_claim_facts_fixture`（`crates/thala-testkit/src/builders.rs` L847–877）→ store `insert_claim_facts`（`crates/thala-store/src/write.rs` L1125）以 `INSERT INTO evidence(... accepted ...)`（L726）直接寫 accepted=1 的 gate evidence，而 `ClaimFacts` 只有 `pending_results`、bulk writer不造 `job_results` 列——會讓 thala-domain 全部走 `assert_both_paths` 且含 gate Pass evidence 的 M1 fixture（c7、invalidation_matrix、s8、s9 等）與 store `roundtrip.rs`／`write_transitions.rs` 在 store 路 RAISE，WP2「M1 store 測試仍綠」不可達，違反鐵律 4。

```sql
-- G1／B8：gate evidence 要成為 accepted，其 origin job 必須有 acceptance='applied' 且 outcome='completed' 的結果；verdict='pass' 時 terminal_exit 必為 0
CREATE TRIGGER evidence_requires_applied_gate_result BEFORE UPDATE OF accepted ON evidence
  WHEN NEW.accepted = 1 AND NEW.producer_kind = 'gate' AND NOT EXISTS (
    SELECT 1 FROM job_results r WHERE r.job_id = NEW.origin_job_id AND r.attempt = NEW.origin_attempt
      AND r.acceptance = 'applied' AND r.outcome = 'completed'
      AND (NEW.verdict <> 'pass' OR r.terminal_exit = 0))
  BEGIN SELECT RAISE(ABORT, 'C4: gate evidence 的 origin job 結果必須已套用、成功且 terminal exit 0'); END;
CREATE TRIGGER evidence_insert_requires_applied_gate_result BEFORE INSERT ON evidence
  WHEN NEW.accepted = 1 AND NEW.producer_kind = 'gate' AND NOT EXISTS (
    SELECT 1 FROM job_results r WHERE r.job_id = NEW.origin_job_id AND r.attempt = NEW.origin_attempt
      AND r.acceptance = 'applied' AND r.outcome = 'completed'
      AND (NEW.verdict <> 'pass' OR r.terminal_exit = 0))
  BEGIN SELECT RAISE(ABORT, 'C4: gate evidence 的 origin job 結果必須已套用、成功且 terminal exit 0'); END;
```

0003 不重建表、不參照 0002 以外的新欄（`terminal_exit` 由 §5.1 加入），FK-OFF runner 照常。`schema::TRIGGERS`／`immutability.rs::INSERT_GUARD_TRIGGERS` 的這兩個名稱由 WP4 追加（WP2 交付的常數不含它們，`table_names_equal_schema_tables_constant`／trigger 等式在 WP2 時以 0001＋0002 為準，WP4 時以 0001～0003 為準）。

---

## 6. manager 下一步推導的變動

簽名不變：`derive_next_step(facts, git, judgment) -> Derivation`。七段各列 M1 掛點與 M2 增量。

### 6.1 第 1 段 對帳 `reconcile`
- 掛點：`accept_job_result` 套用 pending results。M2：`BindingMismatch::BuildId` 與 `AgentModel` 同處置——結果 HistoryOnly、該 attempt 的 `FailureClass::ContractViolation`、其 evidence 不接受（`Diagnostic::HistoryOnlyResult` 已含 mismatch 清單）。**M1 呼叫點修補（§14 第 8 條；WP5，§13.2 第 2 項）**：`evaluate_criteria` 排除 history-only evidence 的過濾器（`crates/thala-domain/src/next_step.rs` L957–960）目前硬編 `mismatches.contains(&BindingMismatch::AgentModel)`，改為 `mismatches.contains(&AgentModel) || mismatches.contains(&BuildId)`——否則已在 facts 內 `accepted=true` 的 evidence（builder fixture 路、或 0003 之前寫入的列）在 domain 路仍會 Satisfied，與 store 路不一致。pending result 隨附的 evidence 在此段呼叫 `evidence_admissible(ev, origin, &[(result, acceptance)], &facts.gates)`（results 為本輪該 job 的 pending result 配 `accept_job_result` 現算），Err 者不進 accepted 集合（記 `Diagnostic::NonApplicableEvidence{reason: NotAccepted}`）。
- 掛點：git 操作結果套用。M2：`Resync` Succeeded → store 已建立 Resync candidate，對帳只需讓 `current_source_for` 取到它（M1 既有排除被 Resync 子代取代的父代）；`Resync` Failed{Conflict}／Failed{ProviderRejected{resync-diff-drift}} → **不**重試 Resync，改走 P4 conflict flow（形成 ship candidate、builder ConflictResolution）。
- 掛點：`liveness(env, current_instance)`。M2：`current_runtime_instance_id == ""` → `Unknown`。

### 6.2 第 2 段 檢查定義 `check_definitions`
- 掛點：`GatePinUnresolved`、`PlanInvalid`。M2：`PlanInvalid` 的來源增加 `validate_plan_against_gates(plan, previous, &facts.gates, &facts.gate_sources, on_target, skills, spec, workflow)` 與 `validate_plan_review`。（a）`previous`：domain 推導路傳 `None`——`ClaimFacts` 只帶現行 plan、沒有前版 pins，domain 只驗 ship_required gate 的最大 revision；相對前一版的 `GatePinDowngradeUnflagged` 由 store `adopt_plan` 於採信時以前一個 `PlanAdopted` 的 plan 與新 plan 的兩個 revision 驗證（WP4 已落地；§13.8 wp5-dev-06）。（b）`on_target`：有 git 時綁 `git.contains(repo, target_branch, commit)`（只信 live history）；無 git 的 facts-only 推導不驗來源（§7.3；§13.8 wp5-dev-07）。（c）drift 檢查（名稱解析結果 ∖ `stage.required_skill_digests`）只在 `plan.skill_list_digest == 清單.list_digest()`（採信當下的清單）時執行；名稱解析失敗（缺名／Invalid）仍為 `RequiredSkillUnresolved`；清單更新後的 digest 漂移不是 plan 錯誤（§7.5(a)；§13.8 wp5-dev-12）。七個新錯誤都歸 `PlanInvalid` → 派 planner：`find_producers` 對 `PlanInvalid` 派 planner，不停在 `Blocked{DefinitionUnresolved}`（m1-spec §13.4 L1937 既有規則；§13.8 wp5-dev-11）。無新增 `DefinitionProblem` 變體。

### 6.3 第 3 段 檢查驗收標準 `evaluate_criteria`
- 掛點：`evaluate_criteria_with_diagnostics` 的 (producer identity, subject) 最新一筆規則與 `evidence_order`。M2：
  1. `evidence_order` 優先取 `facts.evidence_seq[ev.id]`；本輪比較的 evidence 只要有任一筆缺項，整組一律退回 M1 推定鏈——不混用兩種尺度（store 一定填滿，混用只出現在手工 fixture；§13.8 wp5-dev-02）。
  2. `EvidenceVerdict::Preferred`／`EvidenceSubject::CandidatePair`／`EvidenceSubject::Plan` 的 evidence **不參與** criterion 判定（略過，不記 Diagnostic）。
  3. **gate 自我修改**（L753）：對每筆 Gate evidence，取其 subject candidate 的 `facts.candidate_touched_paths.get(candidate)` 與 gate 的 `implementation_paths` 呼叫 `gate_self_modification`；Err → 該 evidence 視同不存在（criterion 不得 Satisfied；記 `Diagnostic::GateImplementationTouched`），第 4 段對該 criterion 產出 `Ask(ApproveGateChange)` 而非 repair job。ShipCandidate subject 取其 source candidate 的 touched paths。**空集合規則（§14 第 3 條）**：subject candidate 為 Git 且 `work_diff != WorkDiffId(Digest::of("empty"))`（確有改動）而 touched 為 `Some(空集合)` → 視同 `None`（fail-closed，記 `GateImplementationTouched{path: "<unknown>"}`）；`[]` 是 harvest 端最容易寫出的 fake-green 值，domain 與 §5.3 CHECK 雙層封住。Blob candidate 與空 diff 的 Git candidate 允許 `Some(空)`。
  4. **lineage 祖先沿用（§14 第 1 條；取代 M1 L965–976 的條件，WP5 修補，§13.2 第 2 項）**。M1 的祖先代換條件是 `evidence.provenance.persona == Persona::Reviewer && !integration && matches!(criterion.verification, VerificationKind::Review{..}) && evidence_subject_is_resync_ancestor(..)`，而 `evidence_subject_is_resync_ancestor`（L2591–2630）每一跳要求 `CandidateOrigin::Resync` 且 `candidates_share_work_diff`——這是 persona／criterion 種類特例，與 L2074「依 surface 機械判定、無 phase 特例」及出關條件一互斥，且讓只含 Spec 表面的 lint gate 在 Resync 子代上一律 SubjectMismatch 重跑。M2 條件改為：**`!integration && evidence.subject != subject && evidence_subject_is_lineage_ancestor(facts, &subject, &evidence.subject)`**，其中 `evidence_subject_is_lineage_ancestor` 沿 `lineage.parent` 走到祖先即真（任何帶 parent 的 origin：Resync／ConflictResolution／Archive，不限 Resync；不比對 work_diff）。刪除 `provenance.persona`、`VerificationKind::Review`、`candidates_share_work_diff` 三個前置。work_diff 是否相同交給 `evidence_applicability` 的 `required_surfaces` 比對：WorkDiff 相同（Resync）→ review（WorkDiff＋Spec）Applicable、gate 含 Base → SurfaceChanged(Base)、只含 Spec 的 gate → Applicable 沿用；WorkDiff 不同（Archive 改 tree）→ 含 WorkDiff 者 SurfaceChanged(WorkDiff)、只含 Spec 者 Applicable（§8.3 列 14／16）。同步修補 `candidate_builder_job`（L2688–2706）：對任何帶 parent 的 origin（含 `Archive`）沿 parent 走到 `JobOutput`；`Imported`／`ChildOutput` 維持 None——否則 `review_is_independent` 對 Archive 子代恆回 false，新 review 永遠無法 Satisfied，claim 卡死。沿用與否的總開關仍為 `LINEAGE_REUSE`（§13.1 第 1 項；為 false 時 `evaluate_criteria` 不做祖先代換）；具名測試 `c2_1356_review_reused_by_lineage_integration_not`、`c2_1311_spec_only_gate_not_rerun_after_resync`、`s12_2_row_14_archive_candidate_review_still_independent`。此修正偏離 m1-spec §8.3 L1589「對 `Review` 類 criterion」的文字——該文字屬 m1-spec §13.1 第 9 項待裁決選型，非 §13.4 已裁決，故在同一裁決項下提出。
  5. cross-validation（kind 3，§13.1 第 3 項）：`Review` criterion 的 Satisfied 改為「independent reviewer Pass 數 ≥ `KindParams::CrossValidation.required_independent_reviews`」（非 kind 3 workflow 維持 1 筆）；independent 計數依 `IndependenceRequirement`：`DifferentAgentModel` 以不同 `AgentModel` 去重、`DifferentHarness` 以不同 harness 去重、`None` 以不同 origin job 去重（`independent_review_count`，§6.9 同源）。
  6. **gate 查表一律以 pinned identity（§14 第 2 條；WP5 修補，§13.2 第 2 項）**：B18 讓 `facts.gates` 含同 id 多個 revision 與未 pin 的列後，M1 三處只以 id 比對的查詢——`crates/thala-domain/src/next_step.rs` L2581 `facts.gates.iter().find(|gate| &gate.id == gate_id)`（判 criterion 是否 integration）、L2584 同形的 `any`、`crates/thala-domain/src/ship_candidate.rs` L427 同形的 `any`——會在 `unit`@1（{WorkDiff,Base,Spec}，pinned）與 `unit`@2（{IntegrationTree,…}，未 pin）並存時依 Vec 順序把 criterion 誤歸 integration，subject 從 current source 切成 ship candidate、既有 Pass 全部 SubjectMismatch。規則：所有以 gate id 進 `facts.gates` 的查詢必須改以 plan 的 pinned identity 解析——`plan.gate_pins.find(|p| &p.gate == gate_id)` → `GatePin::identity()` → `facts.gates.find(|g| g.identity() == pin_identity)`；未 pin 的列對 criterion 分類與 integration 判定一律不可見；plan 無該 gate 的 pin → 視為非 integration 且由既有 `AutomatedCriterionNotPinned`／`GateNotPinned` 路徑處理。測試 `s8_m2_gate_classification_uses_pinned_revision_only`（同 id 兩 revision 表面不同＋一個未 pin 的其他 gate；斷言 integration 分類與 §6.3 評估只看 pinned revision，且打亂 `facts.gates` 順序結果逐 byte 不變；`s4_3_deterministic` 隨之成立）。

### 6.4 第 4 段 找可產出者 `find_producers`
- 掛點：`producers_for_criterion`、`integrator_stage`。M2：
  1. kind 3：Review criterion 未達 N 份 → 再派 review stage（`ProduceReason::Initial`，attempt 遞增）；授權段以 `model_independent_for_facts` 排除已出過 Pass review 的 agent＋model 或 harness。
  2. kind 4（G3）：每個 generator 都有 accepted candidate 且無現行 spec_version 的 `CandidateSelected` → 若 `SelectionContract.selector` 有對應 stage 且尚無其 accepted evidence，先派 selector stage（reviewer persona；輸入 `StageInput::Spec`，`InputManifest.seed_inputs` 列出全部 accepted candidate 的 `id → BuildId digest`；evidence subject 為被推薦 candidate、`criteria` 為 `SelectionContract.criteria` 中能對到 spec 驗收標準 id 者，對不到者忽略並記 `Diagnostic::SelectionCriterionUnmapped{criterion}`——不用 `DefinitionLowConfidence`，其 payload 為 `Vec<&'static str>`（`crates/thala-domain/src/next_step.rs` L193）放不下 runtime 的 id，§14 第 18 條）；selector evidence 接受後（或 selector 不存在）→ `AskMainAgent(Question::SelectCandidate{considered})`。manager **不**自動寫 `CandidateSelected`；`ship_eligibility` 在無決定時回 `SelectionMissing`。
  3. kind 5：`ComparisonSchedule` 要求的 pair 中尚無 accepted `Preferred` evidence 者 → 派 comparison review stage，`InputManifest.seed_inputs` 含 `{"left": digest(left), "right": digest(right)}`；全部 pair 完成 → 勝出集合由 `Preferred` 計數推導（RoundRobin 取勝場最多；SingleElimination 取最後一輪 winner），`considered` 為勝出集合 → 同第 2 點 `AskMainAgent(SelectCandidate)`。
  4. Resync（§6.5）。
  5. gate 自我修改（§6.3-3）命中的 criterion → `Ask(ApproveGateChange{gate, candidate})`，不派 repair job。

### 6.5 Resync 產生規則（C7「必要時 sync」／C2 #1311／#1345；B1）
純函式 `resync_required(facts, current_source, tip, preview) -> Option<GitOperationIntent>`，在第 4 段呼叫：
- 條件全部成立才產生 `GitOperationIntent::Resync{source, source_commit, new_base: tip}`：(a) current source 為 Git candidate 且 `base ≠ tip`；(b) 存在某個 criterion「需在新 base 重跑」：其 producer stage 以 `StageInput::CurrentCandidate` 為輸入且輸出 `Evidence{gate}` 的 gate `evidence_surfaces` 含 `Base`——**不論該 criterion 目前是否 Satisfied**（S0 全綠、tip 前進也要 Resync，否則 base 敏感的 gate 永遠停在舊 base 上「綠」；#1311「只重跑失效者」指 Resync 之後只有這類 gate 重派、Spec-only gate 不重派，見 `c2_1311_spec_only_gate_not_rerun_after_resync`）；或該 criterion 尚未 Satisfied 且其修復 builder stage 以 CurrentCandidate 為輸入（#1345 repair base 必須是新 base）；（編排者裁決 §13.8 wp5-dev-01）(c) `git.merge_preview(tip, source_commit, strategy).conflicts` 為空；(d) 授權 `allowed_git_operations` 含 `Resync`（前置條件：不含就不產生 Resync，走 M1 既有路徑；testkit 預設授權不含 Resync，需要 Resync 的 fixture 各自加入——§13.8 wp5-dev-08）。
- (c) 不成立（有衝突）→ 不產生 Resync；依 M1 既有 conflict flow。
- 已存在 Resync 子代（base == tip）→ 條件 (a) 不成立，不重複。
- **沒有任何「同步次數上限」參數**；每輪只看事實（grep lint `c2_no_phase_special_case` 斷言無 `resync_count`／`max_sync` 識別字）。對 integration-only 情境（全部需重跑的 gate 都以 ShipCandidate 為輸入）**不**產生 Resync——ship candidate 本身已承載 IntegrationTree（C7-A 既有路徑）。
- Resync 子代形成後：`current_source_for` 取子代；review evidence 依 lineage 沿用（§6.3-4）；輸入 CurrentCandidate 的 gate stage 以 `ProduceReason::Resync{from, to}` 重派；approval 依 M1 `approval_applicability` 回 `ReusableByLineage`（§13.1 第 1 項）。
- Resync 子代的 acceptance 由 git 操作建立（`by_operation`），無 builder job；`CandidateChecks` 複製 source（commit_exists 由 adapter 保證、lineage_ok 為真、其餘沿用）。

### 6.6 第 5 段 套用授權 `apply_authorization`
- 掛點：`input_manifest(...)`。M2：填 `expected_build`（§4.4 規則）；`required_skill_digests` 改為 `stage_required_skill_digests(stage, snapshot)`＝`resolve_required_skills(stage.required_skill_names, snapshot)` ∪（`stage.required_skill_digests` 中仍在清單者；stage 有名稱宣告時，不在清單的舊 digest 視為被名稱解析取代而退休——新 job 用新 digest；stage 無名稱宣告時一律保留，消失的明確 pin 由 `InputManifest::new` fail-closed；§13.8 wp5-dev-13），解析失敗 → `Blocked{RequiredSkillMissing}`（M1 既有變體）；最後呼叫 `input_manifest_covers_stage`（G8），Err → 同樣 `Blocked{RequiredSkillMissing}`。
- `GitOperationIntent::Resync` 需 `allowed_git_operations ∋ Resync`，否則 `Blocked{AuthorizationInsufficient(Resync)}`（M1 既有變體）。

### 6.7 第 6 段 排資源
不變；`workspace_capacity` 來源改變（§5.4）但規則不變。

### 6.8 第 7 段 產生下一步 `produce`
- 新增對外字串：`ApproveGateChange`、`SelectCandidate`、`GitOperationIntent::Resync`、`ShipGateNotPassed`、`SelectionMissing`（§4.5）。
- §7.2 非空性質不變：新增路徑皆有輸出（Ask／GitOperation／ReadyJob）；`s7_2_no_legal_path_unreachable_in_named_scenarios` 加入 Resync、selection、comparison、gate 自我修改四情境。
- `ship_eligibility`（簽名不變）：對 `ship_required_gate_ids(&facts.gates)` 中每個 gate id（以**最大 revision** 列的旗標判定，§4.2），取 plan pin 的 `(id, revision)` 為 evidence identity（與 `GateNotPinned` 一致，不以 id 掃描；無 pin → 直接 `ShipGateNotPassed(gate)`），取 active ship candidate 上最新 Applicable 的 accepted Gate evidence，非 Pass 或不存在 → `ShipBlocker::ShipGateNotPassed(gate)`（B18 第二層；§14 第 5 條）；kind 4／5 無 `CandidateSelected` → `SelectionMissing`。順序：排在 `CriterionNotSatisfied` 之後、`IntegrationEvidenceMissing` 之前。

### 6.9 投影 `projection.rs`
- `WorkflowProgress::Candidates.selected` = 最新一筆 `CandidateSelected` 的 `selected`（依 decision seq）。
- `WorkflowProgress::Comparisons.done` = accepted 且 Applicable（subject 兩端皆為現行 accepted candidate、Spec surface 相符）且 pair ∈ 排程要求集合 的 `Preferred` evidence 筆數（同 pair 多筆只計一）。
- `WorkflowProgress::Reviews.satisfied` 改用 `independent_review_count`（與 §6.3-5 同源）。
- 新函式 `workflow_progress_with_trace(&Workflow, &ClaimFacts, &DerivationTrace) -> WorkflowProgress`：對 kind 6 以 `trace.reconciled.merge_reconciliation == Some(Done)` 把 `Criteria.satisfied` 補上 GitSnapshot 類 criterion；`workflow_progress` 兩參數版保留（facts-only）。

---
## 7. planner 與 development workflow、gate bootstrap／pinning、skill pinning

### 7.1 planner 在 M2 的職責（不跑真 agent）
planner persona 的產出仍是 `Plan`（m1-spec §4 plan.rs）。M2 定義其**可機械驗證的輸入／輸出契約**，由 fixture 代表 planner 產出：
1. 輸入：`Spec`（含 JEV typed fields）、`Workflow`、權威 gate 清單（`facts.gates: Vec<Gate>`＋`facts.gate_sources`，來自 `gates` 表；domain 不收 `GateRecord`）、`SkillListSnapshot`、前一個已採信 plan（若有）。
2. 輸出 `Plan` 必須通過 `validate_plan`（M1 十項）＋`validate_plan_against_gates`（M2 七項）：
   - 每個 `GatePin` 解析到 `gates` 表一列（`GatePinUnresolved`）、該列有來源（`GateSourceUnknown`）且來源在 target branch 歷史（`GateSourceNotOnTarget`）；
   - 每個 `ship_required` gate 都有 pin（`ShipGateNotPinned`）且 spec 有對應 `MachineGate` 驗收標準（`ShipGateWithoutCriterion`）；
   - 相對前一版沒有未標記的 gate pin 降版；ship_required 的 gate 其 pin 等於該 id 最大 revision（`GatePinDowngradeUnflagged`，§7.4）；
   - 每個 stage 的 `required_skill_names` 都解析到 Valid skill（`RequiredSkillUnresolved`）；
   - 每個 workflow producer 名稱有同字串的 stage（`ProducerWithoutStage`）。
3. 高 planning-risk（`PlanningRisk::is_high()`，L780 五條件）且 `Authorization.require_plan_review_on_risk` 為真 → `PlanAdopted.plan_review` 必為 Some，且該 evidence 的 subject 為 `EvidenceSubject::Plan{plan, revision}`（G13）、producer Reviewer、Pass、accepted；缺或 subject 不符 → `PlanReviewMissing` → store `adopt_plan` 回 `InvalidData`、domain `check_definitions` 回 `PlanInvalid`。測試 `s8_plan_review_required_on_high_risk`、`s8_plan_review_with_spec_subject_is_rejected`（反例：Spec 層 reviewer Pass 不能冒充）。
4. planner 不得自創 gate：plan 內出現的 `GateId` 必須在權威清單（第 2 點已涵蓋）；`bootstrap_gate_pins` 給出 canonical 起點，planner 只能在其上調整 revision。

### 7.2 development workflow（kind 6＋必要時 3，L583；G10）
- workflow fixture `development.json` 定稿（`crates/thala-domain/tests/fixtures/workflow/development.json`）：kind `satisfy_until_done`、producers `build`（Builder，[Spec]→Candidate）與 `review`（Reviewer，[candidate_of build]→Review）、`children: []`、`fan_in: all_of`、`bindings: review → ["AC-review"]`。gate stage 不是 workflow producer（gate 是 plan 層由驗收標準推出的 stage；V5）。cross-review 的 N 份獨立 review 以 spec 驗收標準 `Review{independence}` 表達；development 預設 required＝1。identity hex 於實作時釘入 `tests/workflow_schema.rs`，既有 8 個 hex **不變**（測試 `workflow_schema_nine_fixtures_pinned`）。
- M1 T0 fixture 的四 stage（build／review／unit-gate／integration-gate）為基底；M2 的 development plan 增加：
  - `conventions-gate` stage：persona Reviewer、輸入 `ShipCandidate`、輸出 `Evidence{gate: "conventions"}`；gate 定義 `ship_required=true`、`evidence_surfaces={IntegrationTree, Base, Spec}`、`implementation_paths={".project-policy.yml", "scripts/gates.sh"}`、`how_to_execute="paulsha-conventions policy_check"`（字串為資料）。
  - `preflight-ci-gate` stage：同上，gate id `"preflight-ci"`，`implementation_paths={".github/workflows/"}`。
  - review stage 的 `required_skill_names={"paulsha-conventions"}`（skill 同時存在，但 authority 只來自 gate evidence，L788）。
  - `required_closing_operations={Archive, DeleteBranch, CreateCandidateRef}`。
- 此 plan 以 fixture `plans/development_m2.json` 落在 testkit `ClaimFactsBuilder::development_m2()`；所有 §9 fixture 以它為底。

### 7.3 gate bootstrap／pinning（G14、B7）
- bootstrap＝「repo 內 gate 定義（在 target base commit 讀取）→ `GateRecord{source_commit}` → `insert_gate` → 載回 `facts.gates` → `bootstrap_gate_pins(&facts.gates, spec)` → plan pin」。M2 不掃 repo 檔案（M3 daemon；檔名／schema 為 L2763 開放問題）；以 `insert_gate` 寫入 fixture 定義代表，`source_commit` 填 fixture 的 target tip。
- 定義權威只在 `gates` 表；寫入者必須以 target branch 上的 commit 為來源：`check_definitions` 對每個 pin 以 `git.contains(repo, target_branch, source_commit)` 驗證（`GateSourceNotOnTarget`）。此檢查為 git-backed（§13.8 wp5-dev-07）：有 git 時以 `history.contains` 判定，不含即 `GateSourceNotOnTarget`；`git == None` 的 facts-only 推導不驗來源（不以 facts 自證歷史），因此此防線的 production 前提是推導路必帶 git（§13.5 m3-todo-02）。candidate tree 內改過的 gate 定義在合併前不會成為 target branch 歷史，因此不能被 pin。反例 fixture `c4_gate_definition_from_candidate_tree_rejected`。
- pin 固定：plan 採信時 pin 的 (id, revision) 永不隨 `gates` 新列改變（M1 row 5）；明確切換需新 plan revision（row 6）。
- 自我修改防線（L753）兩道：(i) §6.3-3 `gate_self_modification`（A fail-closed＋B 前綴比對）；(ii) §7.4 `GatePinDowngradeUnflagged`。`PlanningRisk.modifies_gate_infrastructure` 仍為 planner 自報旗標，機械判定以 (i)(ii) 為準，兩者不互斥。
- gate evidence 完整性（§8.2 三問之三）：`evidence_surfaces_complete` 在 accept 時強制；空 `required_surfaces` 的 gate evidence 永遠不能被接受——封住「evidence 不綁任何 surface 故永不失效」的 fake-green 漏洞。
- `bootstrap_gate_pins` 兩平台確定性：同輸入同輸出（canonical JSON 相等），測試 `s8_m2_bootstrap_gate_pins_is_deterministic`。

### 7.4 gate pin 降版（G8）
新 plan revision 相對前一已採信 revision，若同 gate 的 pin revision 變小且 `planning_risk.modifies_gate_infrastructure == false` → `GatePinDowngradeUnflagged(pin)`（PlanInvalid）；旗標為 true 則走高風險路徑（需 plan review，§7.1-3）。降版本身合法（明確切換），但不得靜默。測試 `s8_gate_pin_downgrade_unflagged_rejected`、`s8_gate_pin_downgrade_flagged_requires_plan_review`。

**ship_required gate 的加強規則（§14 第 5 條）**：同 id 多 revision 時，gate id 是否 ship_required 取**最大 revision** 列的旗標（append-only 下即權威的最新定義；`ship_required_gate_ids`）。對每個 ship_required gate id，`validate_plan_against_gates` 額外要求 `pin.revision == 最大 revision`，否則 `GatePinDowngradeUnflagged(pin)`——首版 plan 也適用（無前一版時以「最大 revision」為基準），除非 `planning_risk.modifies_gate_infrastructure` 為 true 走高風險路徑。這封住兩個洞：(1) `conventions`@1 ship_required=1、@2 ship_required=0 時三種解讀（任一 revision／最新／pin 的 revision）互相矛盾；(2) @1 ship_required=0、@2 ship_required=1 時首版 plan pin @1 永遠能選到較弱的 revision。`ship_eligibility` 的 `ShipGateNotPassed` 以 plan pin 的 `(id, revision)` 取 evidence（§6.8）。測試 `c4_ship_gate_pin_to_older_revision_rejected`（gates 表 conventions@1、@2 皆 ship_required=1，plan pin @1 → Err(GatePinDowngradeUnflagged)；反例：旗標 true → 通過但需 plan review）、`s9_5_ship_required_decided_by_latest_revision`（@1=1、@2=0 → 不再 ship_required，`ShipGateNotPinned` 不觸發；@1=0、@2=1 → ship_required，plan 必須 pin @2）。

### 7.5 skill pinning
- V6 既有：`InputManifest.skill_list_digest`／`required_skill_digests`、`SkillListSnapshot.list_digest()`。
- M2：(a) `Stage.required_skill_names` → `resolve_required_skills` 於 plan 採信與每次 launch 前解析，解析結果在 plan 採信時（`plan.skill_list_digest == 清單.list_digest()`，store `adopt_plan` 走這條）必須 ⊆ `stage.required_skill_digests`（planner 已填 digest）；清單更新後重解析 digest 不同 → **不是** PlanInvalid（舊 plan／舊 job 綁定不變），新 job 的 manifest 依 §6.6 取聯集、含新 digest（M1 row 12 既有行為；§13.8 wp5-dev-12；具名測試 `s9_skill_update_keeps_old_plan_valid_and_new_job_uses_new_digest`）；(b) launch 時 `input_manifest_covers_stage` 必過（G8；`s9_m2_input_manifest_must_cover_stage_required_skills`，反例：manifest 漏一個 stage 必備 digest → `Blocked{RequiredSkillMissing}`）；(c) launch-time 清單回查：`load_skill_list_by_digest(job.input.skill_list_digest)` 必能讀回該 job 啟動時的整份清單（store 測試 `skill_list_history_readable_after_new_scan`）；(d) 不做掃描、不做 materialization 證明；(e) skill 名稱不硬編在 domain enum（不採 C 的 `Persona::required_skill_names()`）。

---
## 8. candidate surface、evidence applicability、版本失效矩陣

### 8.1 candidate surface 的來源（L443–447、L1146、L2066、L2090）
- **Git candidate**：identity 仍 = `Digest::of((claim, tree, base))`（m1-spec §8.1 不變）。M2 定義三個 surface 值的**導出規則**（由 `thala-git` 計算、domain 只接受值）：
  - `tree`：`git rev-parse <commit>^{tree}`（Git object id；checkout 的 CRLF 不影響——blob 內容依 `.gitattributes`／`core.autocrlf` 在 `add` 時正規化進 object store，tree id 兩平台相同）。
  - `base`：commit id（TargetTip.commit）。
  - `work_diff`（`WorkDiffId`）：canonical 命令 `git diff-tree -p -U0 --no-color --no-renames --full-index <base> <commit> | git patch-id --stable`，取第一欄。**`-U0`（零 context）是必要條件**（B15）：預設 3 行 context 下上游改動 hunk 附近的行會改變 patch-id，使 Resync 子代「work_diff 不變」失效；零 context 下 patch-id 只取決於被改的行。
  - 空 diff（candidate tree == base tree；Archive 不改 tree、Resync 無變更）：patch-id 無輸出 → `WorkDiffId = Digest::of("empty")` 的 hex（G10）。
  - `touched_paths`：`git -c core.quotePath=false diff-tree -r -z --name-only <base> <commit>`，以 NUL 切分、UTF-8 解碼、NFC 正規化、`/` 分隔、排序 → `ClaimFacts.candidate_touched_paths`；`ResyncReceipt.touched_paths` 同規則。**`-c core.quotePath=false` 與 `-z` 是必要條件（§14 第 3 條）**：預設 `core.quotePath=true` 下非 ASCII 路徑會輸出成 `"scripts/\351\226\230\351\226\200.sh"`（本機 git 2.43 實測），與 `Gate.implementation_paths` 的 UTF-8 字串永不相等、前綴比對亦失效，含中文檔名的 gate 實作路徑永遠比對不到。測試 `git_touched_paths_non_ascii_unquoted`。
- **Blob candidate**：identity = `Digest::of((claim, content_hash, artifact_type))`（不變）。`content_hash = ContentManifest::content_hash()`（§4.7）。entry digest 由 thala-git `blob_manifest_hash` 計算，規則（§14 第 7 條；L2090「CRLF 不造成漂移」同樣適用於 blob）：檔案位於 repo 工作樹內（`git ls-files --error-unmatch` 或路徑在 `rev-parse --show-toplevel` 之下）→ 以 `git hash-object --path=<repo 相對路徑> --stdin < bytes` 取 clean 後的 blob OID（套用 `.gitattributes`：`text=auto` 正規化 CRLF→LF；`-text` 者原樣），entry = `Digest::of(&("git-blob", oid))`；repo 外的檔案 → entry = `Digest::of(&("raw", sha256(bytes)))`。原先「直接 sha256 工作樹 bytes」會讓 Windows `core.autocrlf=true` 工作樹（CRLF）與 Linux（LF）對同一 commit 得到不同 `content_hash` → 不同 `CandidateId`、evidence 全部 SubjectMismatch。單檔即單項 manifest。測試 `blob_manifest_crlf_checkout_same_content_hash`（同內容在 autocrlf true／false 兩個 `RepoFixture` 下 `content_hash` 相同；反例：含 `-text` 屬性的 `.bin` 不正規化，CRLF／LF 版 OID 不同）。
- `Candidate::surfaces`／`ShipCandidate::surfaces` 不變。

### 8.2 `evidence_applicability`（V2）
四參數簽名與判定順序不變（m1-spec §8.2；§13.4 L1910、L1942 已裁決）。M2 在它**外圍**補三件事：
1. **接受前**：`evidence_admissible`（§4.3）——來源 job 成功且 terminal exit 0、非 Builder、gate surface 完整、pair／verdict 形狀一致。
2. **判定時**：`gate_self_modification`（§6.3-3）——不改 applicability，改 criterion 評估。
3. **lineage 沿用**：呼叫端以 lineage 祖先為 subject（§6.3-4；任何帶 parent 的 origin，不限 Resync、不限 persona／criterion 種類），由 SurfaceChanged(Base)／SurfaceChanged(WorkDiff) 自然排除 base／diff 相關 evidence。

新 subject `CandidatePair`／`Plan` 走同一函式：`subject` 不等即 SubjectMismatch；pair 的 `required_surfaces` 由兩端 surfaces 合成（`WorkDiff: Digest::of((left_wd, right_wd))`、`Spec: spec digest`）。gate identity 仍 = (id, revision)；`how_to_execute`／`ship_required`／`implementation_paths` 改變必 bump revision，否則 `insert_gate` 拒收。

### 8.3 版本失效矩陣（§12.2）M2 增補列
M1 十三列（`s12_2_row_01…row_13`）保留不改。M2 增補列與具名測試：

| 列 | 事件 | plan／candidate | evidence applicability | running job | 測試 |
|---|---|---|---|---|---|
| 14 | Archive 成功且改變 tree（檔案搬移） | 新 candidate：store 於操作成功時以 `CandidateOrigin::Archive{from: 原 candidate}`＋`lineage.parent = Some(原 candidate)` 建新 candidate（無 builder job；acceptance `by_operation`；edge kind `archive`）。不用 `Imported`（§14 第 1 條：M1 對 Imported 不走 lineage、`candidate_builder_job` 回 None，會讓 Archive 子代上新 review 永遠無法 Satisfied） | 以新 candidate 為 subject，evidence 經 §6.3-4 祖先代換：required_surfaces 含 WorkDiff 者 SurfaceChanged(WorkDiff)；只含 Spec 者 Applicable；authority digest 不變（c1_1259）；新 review（subject = 新 candidate）可 Satisfied | 以舊 candidate 為輸入者 current=false | `s12_2_row_14_archive_changes_tree_reruns_by_surface`、`s12_2_row_14_archive_candidate_review_still_independent`（Archive 子代上新 review 的 `review_is_independent` 以原 builder job 判定、可 Satisfied） |
| 14′ | 同列 14，但以不同 persona／任意 stage id／不同 `CandidateOrigin` 標籤產出新 candidate（property，G12） | 同 | 三欄結果逐 byte 相同（投影含 current source、全部 criterion verdict、diagnostics、running_current；persona／stage 軸在 ArchiveReceipt fixture 上走兩路，origin 標籤軸只在純推導比對，Imported／ChildOutput 依 M1 非 lineage 不入軸——§13.8 wp7-dev-04） | 同 | `s12_2_row_14_counter_no_phase_or_stage_special_case` |
| 15 | Archive 成功但 tree 不變（只動 issue／PR 狀態） | 同 candidate | 全部 Applicable | 不變 | `s12_2_row_15_archive_without_tree_change_keeps_all` |
| 16 | Resync（base 前進、work_diff 不變；clean） | Resync 子代；current source 切換 | review（WorkDiff＋Spec）沿用；gate 含 Base → SurfaceChanged(Base) 重跑；integration → SubjectMismatch（新 ship candidate） | CurrentCandidate 輸入 job current=false；Spec 輸入 job 不變 | `s12_2_row_16_resync_reruns_base_gates_only`（＝c2_1311） |
| 17 | gate 定義新列（同 id，revision+1）且 `ship_required` 1→0 | plan 不變（pin 不變）；該 id 不再 ship_required（最大 revision 為準，§4.2） | 不變 | 不變 | `s12_2_row_17_gate_record_added_does_not_move_pin` |
| 17′ | gate 定義新列（同 id，revision+1）且 `ship_required` 0→1 | 現行 plan 記錄不變（plan 不可變、pin 不動），但推導**立即** PlanInvalid（`GatePinDowngradeUnflagged`，§7.4 首版亦適用）→ 派 planner，**下一個** plan revision 必須 pin 到新 revision；`ship_eligibility` 不自行改用新 revision，仍以現行 pin `(id, revision)` 取 evidence（測試須斷言這半句：舊 pin 的 Pass evidence 仍被取到、不因此出現該 gate 的 ShipGateNotPassed；§13.8 wp7-dev-03） | 不變 | 不變 | `s12_2_row_17b_ship_required_turned_on_binds_next_plan_revision` |
| 18 | candidate 觸及 pinned gate 的 implementation_paths | candidate 不變 | applicability 不變；criterion 不得 Satisfied（Diagnostic GateImplementationTouched）；其他 gate 不受影響 | 不變 | `s12_2_row_18_gate_self_modification_blocks_only_that_gate` |
| 19 | selection decision 寫入 | current source 切到 selected | **不變**（L558 selector 結果不改 evidence validity） | 不變 | `s12_2_row_19_selection_does_not_change_applicability` |
| 20 | job 結果 actual_build ≠ expected_build | 不變 | 該結果 HistoryOnly、其 evidence 不接受 | attempt ContractViolation → 重派 | `s12_2_row_20_build_id_mismatch_history_only`（＝c4_1302） |
| 21 | 新 plan revision 把某 gate pin 降版且未標旗 | PlanInvalid → 派 planner | 不變 | 不變 | `s12_2_row_21_gate_pin_downgrade_unflagged_is_plan_invalid` |

每列斷言三欄＋`assert_both_paths`。沒有任何一列以 stage／persona／job 類型為條件（出關條件一「無 job/persona/phase 特例」）。規格與測試檔不得含「archive 後全部重跑」的分支。

---

## 9. gates：C2＋#501、C4、#1302、C7 applicability、conventions／preflight-ci

全部 fixture 以 `ClaimFactsBuilder::development_m2()`（§7.2）為底、`SimGit` 為 history port、`assert_both_paths` 斷言；真 git 版放 `crates/thala-git/tests/`（`RepoFixture`＋`GitCli`）。測試名以計畫可追溯 id 開頭。每條 fixture 以「輸入／期望／反例／不得出現」四欄表或等價形式寫出。

### 9.1 C2 整條 chain＋#501（L209–215、L2068、L2084）

| 測試 | 輸入 | 期望 | 反例／不得出現 |
|---|---|---|---|
| `c2_1311_target_advance_reruns_only_base_gates` | S0(base T0, work_diff W) 全綠；tip→T1 clean | 下一步含 `GitOperation(Resync)`；Resync 成功後 S1(Resync{from:S0,new_base:T1}, work_diff W, `by_operation`)；unit gate（surfaces WorkDiff/Base/Spec）以 `ProduceReason::Resync` 重派、review 不重派、build 不重派；無任何次數參數 | 有衝突 → 無 Resync、走 P4；不得出現 `resync_count`／`max_sync` |
| `c2_1311_spec_only_gate_not_rerun_after_resync` | 承上，另有 lint gate `lint`@1（`evidence_surfaces={Spec}`）在 S0 上 Pass 已接受 | S1 成為 current source 後 lint criterion 仍 Satisfied（evidence 經 §6.3-4 祖先代換 → Applicable）；不派 lint stage；只 unit gate 重派 | 反例：lint gate 改為 `{Spec, Base}` → SurfaceChanged(Base)，重派；evidence 的 persona 任意變異結果不變（無 persona 特例） |
| `c2_1336_verify_on_resync_candidate_is_dispatchable` | 承上 S1 存在 | verify stage ReadyJob 的 `input.candidate_input == S1`、`expected_build == BuildId::of_candidate(S1)`；授權段不因 S1 由 git 操作接受而拒派 | S1 標成不同 persona／workflow_kind 的 provenance → 結果相同（property） |
| `c2_1345_repair_base_is_resync_candidate` | S1 unit gate Fail | builder repair ReadyJob 的 `candidate_input == S1`（非 S0）；`ProduceReason::SemanticRepair` | 不得以 S0 為 base |
| `c2_1356_review_reused_by_lineage_integration_not` | S1 存在；S0 的 review Pass evidence；`LINEAGE_REUSE = true` | review criterion Satisfied（subject S0 經 lineage）；integration criterion Missing（SubjectMismatch 對新 ship candidate）；approval `ReusableByLineage{via:[S1]}`（`via` 為 Resync 子代路徑 `[S1]`，與 M1 `resync_lineage`、`p4_approval` 一致；§13.8 wp6-dev-02）；decisions 無新增列；不要求 review subject 字面等於 S1（#1356 原案） | `LINEAGE_REUSE = false` 分支：`ApprovalNeedsRenewal(SourceCandidateChanged)`＋`AskMainAgent(FinalApproval)`；裁決後刪另一分支。S1.work_diff ≠ W（Imported 偽稱）→ review SubjectMismatch、approval NeedsRenewal(WorkDiffChanged) |
| `c2_501_contract_identity_never_overwritten_by_evidence`（domain，`crates/thala-domain/tests/c2_lineage_chain.rs`） | unit-gate job J1 Terminal，JobResult Completed＋applied＋terminal_exit 0；由 J1 產出 Pass evidence E1 並 accepted | 接受 E1 前後 `facts.jobs[J1].stage_contract_digest`、`input.digest()`、`skill_list_digest` 逐 byte 相同；`E1.id ∉ {任一 job 的 stage_contract_digest, input_manifest_digest}`；兩路 facts 相等（`assert_both_paths`） | plan revision 真改 pin → E1 `GateNotPinned`、`check_definitions` 不 ok（偵測仍有效且只由 pin 變更觸發） |
| `c2_501_contract_columns_immutable_store`（store，`crates/thala-store/tests/constraints.rs`；§14 第 17 條） | 同上 seed 經 fixture writer 寫入 | `jobs` 契約欄 SELECT 與 facts 相同；`UPDATE jobs SET stage_contract_digest = <E1.id>` → `jobs_binding_immutable` RAISE；`UPDATE jobs SET input_manifest_digest = <E1.id>` 同 | 以既有 `jobs_binding_columns_reject_update_after_evidence_accept` 擴成 |
| `c2_501_reviewer_launch_failure_causes_zero_churn`（domain） | 上述狀態＋review job J2 launched 後回 `Failed(ExecutorConfig)`（#501「tier config error」） | 連續推導 N=5 次（每次把上一輪 facts 原樣再推，observed_seq 不變）：`check_definitions.ok==true`；無 GatePinUnresolved／PlanStale／SpecStale；E1 仍 Applicable、criterion Satisfied；下一步 `Blocked{JobRecoveryBlocked(ExecutorConfig)}`（M1 `FailureClass::recovery()`：ExecutorConfig → Blocked，doctor 處理；§13.8 wp6-dev-01 取代原文「ReadyJob{stage: review}（Retry／Reassign）而非 Blocked」）且五輪推導逐 byte 相同、不重派；`facts.jobs.len()`、`facts.evidence.len()` 與 `diagnostics.len()` 五輪相同 | 變體：J1 產 Fail evidence 而非 Pass：契約欄同樣不變（#501 評論：失敗 evidence 也曾覆寫）；不得以「evidence 存在」推斷契約變更 |
| `c2_501_zero_churn_store_rows_stable`（store，`write_transitions.rs`） | 同上，store 路：五輪 `load_claim_facts` → `derive_next_step` 之間不寫入任何新列 | 五輪後 `SELECT count(*) FROM evidence`、`jobs` 契約欄逐欄不變 | — |
| `c2_chain_ignores_persona_job_kind_and_stage`（property） | 對上述 facts 以 `arb_provenance` 隨機變異 provenance（agent_model、**persona（Reviewer／Planner；Builder 由 `Evidence::new` 拒絕，不在集合）**、workflow_kind、candidate_origin 中不影響 lineage 的欄）與 stage id 字串 | `derive_next_step` 的 criterion 評估與 applicability 輸出逐 byte 不變（M1 L965 的 `persona == Reviewer` 條件存在時此 property 必紅，故與 §6.3-4 的修補互為充要） | — |
| `c2_no_phase_special_case`（grep lint） | 掃 `next_step.rs` 的 `evaluate_criteria`／`evaluate_criteria_with_diagnostics` 函式體（以 `fn evaluate_criteria` 到下一個頂層 `fn` 之間為範圍） | 函式體內無 `provenance.persona`、`Persona::`、`StageId::`、`VerificationKind::Review` 作為祖先代換或 applicability subject 選擇的條件（允許在 `contract_matches` 的 producer／criterion 配對 match 中出現 `VerificationKind::Review`，以 `// c2-lint: contract-match` 行尾註解標記例外）；整檔無 `resync_count`／`max_sync` 識別字 | 反例自證：對 M1 L965 原文跑此 lint 必紅 |

#501 原案（paulsha-cortex #501，2026-09-16 關閉）：成功 verification 的 evidence payload hash 被寫進原本存 pinned contract hash 的欄位，下一 tick 必報 mismatch 並以 mismatch evidence 取代原成功 evidence，約 4 秒一次累積 18+ 檔。M2 對應：`Job.stage_contract_digest`／`input_manifest_digest`（V4 契約）與 `Evidence.id`／`created_seq`（evidence identity）是不同型別不同欄位，domain 無任何 API 能以 evidence 值改寫 job 契約欄（V1 無 `&mut`；store `jobs_binding_immutable` trigger）。歸類：屬「gate identity 與 evidence applicability」條目（契約 identity 與 evidence identity 永不互寫）；測試前綴 `c2_501_*`（§13.1 第 10 項請編排者確認）。

### 9.2 C4 fake-green（L227–235、L2086）

| 型 | 測試 | 情境 | 期望 | 反例（證明偵測不是恆真） |
|---|---|---|---|---|
| (1) #380 寫死命令 | `c4_380_unpinned_gate_plan_rejected` | plan 的 automated criterion 對到的 gate 不在 `gates` 表／無 pin | `validate_plan_against_gates` Err(GatePinUnresolved)；`adopt_plan` InvalidData；既有 `AutomatedCriterionNotPinned` 路徑保留；即使 facts 有該 gate identity 的 Pass evidence 亦因 `GateNotPinned` 不計 | gates 表加入該 gate 並 pin → Valid、evidence 計入 |
| (2) #379 builder 自述 | `c4_379_builder_payload_green_is_not_evidence` | builder job payload 宣稱 `{"probe":"green"}` | 無法建 Evidence（M1 `Evidence::new` 拒 Builder） | — |
| (2′) #379 失敗結果附 Pass | `c4_379_failed_result_cannot_yield_pass_evidence` | gate job JobResult `outcome=Failed(OutputInvalid)`、`terminal_exit=Some(1)`，附 Pass evidence accepted=0 | `evidence_admissible` Err(EvidenceOriginNotCompleted)；`accept_evidence` 拒（InvalidData）；criterion Missing；下一步重派 gate stage；0003 trigger RAISE 的斷言落在 store 測試 `evidence_requires_applied_gate_result_on_insert`／`_on_update`（§11 C；domain 測試不執行 SQL，§14 第 17 條） | 同 job 改 Completed＋applied＋terminal_exit 0 → 接受、Satisfied |
| (2″) #379 exit 非 0 但 Completed | `c4_379_completed_with_nonzero_exit_cannot_yield_pass_evidence` | JobResult `Completed{payload}` 但 `terminal_exit=Some(2)`（wrapper 觀測） | Pass evidence 不可接受；Fail evidence 可接受 | `terminal_exit=None` → Pass 亦不可接受（fail-closed） |
| (2‴) payload 不是 verdict | `c4_379_payload_verdict_is_not_evidence_verdict` | payload 含 `{"verdict":"pass"}`，wrapper exit 1 | harvest 形成的 gate evidence verdict 不得為 Pass；規格層：gate evidence 的 verdict 只由 wrapper exit 與 gate 輸出契約形成 | — |
| (3) #715／#716 probe≠pinned gate | `c4_715_probe_gate_pass_does_not_satisfy_pinned_gate` | 另一 gate identity（"unit-probe"@1，**存在於 gates 表但未 pin**）Pass evidence 已接受；pinned "unit"@1 無 evidence | probe evidence GateNotPinned；criterion Missing；ship 前不 Satisfied | unit@1 Pass evidence 加入 → Satisfied |
| (3′) gate identity 不在權威清單 | `c4_gate_evidence_unknown_identity_not_admissible` | gate evidence 的 `Gate{identity}` 不在 `gates`（"unit-probe"@1 從未 bootstrap） | `evidence_admissible` Err(EvidenceGateUnknown)；不得接受、不進 facts（§4.3 第 (4) 條；§14 第 9 條） | identity 加入 gates 表（仍未 pin）→ 可接受但 GateNotPinned |
| (4) #1289 fixture 補 controls | `c4_1289_gate_evidence_surfaces_must_be_covered` | integration gate 宣告 {IntegrationTree, Base}，evidence `required_surfaces` 只有 {Spec} | `evidence_admissible` Err(EvidenceSurfacesIncomplete(IntegrationTree))；不接受 | 補齊 → 接受；production parity 實跑屬 M4 |
| (4′) 空 surface | `c4_gate_evidence_without_surfaces_not_admissible` | gate evidence `required_surfaces` 空 | `evidence_surfaces_complete` Err；不得接受 | — |
| (5) skill≠gate | `c4_skill_is_not_gate_conventions_requires_evidence` | JobSkillUsage 記 reviewer 讀過 paulsha-conventions；無 conventions gate evidence | conventions criterion Missing；`ship_eligibility` 回 `Ineligible{ShipGateNotPassed(conventions)}` | gate evidence 存在但 skill 未載入 → Satisfied、無該 blocker |
| (5′) ship gate 未 pin | `c4_ship_gate_not_pinned_plan_rejected` | gates 表 conventions `ship_required=1`，plan 無其 pin | Err(ShipGateNotPinned("conventions")) | spec 無對應驗收標準 → Err(ShipGateWithoutCriterion) |
| (5″) ship gate pin 到舊 revision | `c4_ship_gate_pin_to_older_revision_rejected` | gates 表 conventions@1、@2 皆 `ship_required=1`，首版 plan pin @1、`modifies_gate_infrastructure=false` | Err(GatePinDowngradeUnflagged(conventions@1))（§7.4） | pin @2 → 通過；pin @1 且旗標 true → 通過但需 plan review |
| (6) gate 自我修改 | `c4_gate_self_modification_not_accepted` | `candidate_touched_paths[S] ∩ unit gate implementation_paths ≠ ∅`（含目錄前綴命中）；S 的 unit Pass evidence 已接受 | criterion 不 Satisfied；Diagnostic GateImplementationTouched；下一步 Ask(ApproveGateChange)；integration gate（不同路徑）不受影響 | touched 不交 → Satisfied；touched 缺鍵且 gate 有路徑 → 視為觸及；**touched 為 `Some(空集合)` 而 S 的 work_diff 非空 → 視為觸及**（§6.3-3；store 層同 seed 直接 INSERT `touched_paths_json='[]'` → CHECK RAISE，`candidates_nonempty_work_diff_rejects_empty_touched_paths`） |
| (6′) gate 定義來源 | `c4_gate_definition_from_candidate_tree_rejected` | gates 表某列 `source_commit` = candidate commit（不在 target branch 歷史） | `GateSourceNotOnTarget` → PlanInvalid → 派 planner | `source_commit` 為 target tip 祖先 → 通過 |

全部共同斷言：`validate_plan`／`check_definitions`／`evaluate_criteria` 的判定輸入不含 persona／stage id／job 類型／固定命令字串／bool 旗標。

### 9.3 #1302 candidate-target（L1642、L1905–1907、L1950–1961、L2078、L2092）

| 測試 | 輸入 | 期望 |
|---|---|---|
| `c4_1302_actual_equals_expected_applied` | unit-gate job 輸入 S0；`actual_build == BuildId::of_candidate(S0)` | Applied；evidence 可接受；criterion Satisfied |
| `c4_1302_actual_is_runtime_pin_rejected` | `actual_build` 為另一 tree 的 BuildId（模擬 PYTHONPATH 指向 pin）；**兩個變體**：(a) evidence 隨 pending result 到來；(b) 該 evidence 已以 `accepted=true` 存在於 facts（builder fixture 路） | HistoryOnly([BuildId])；attempt ContractViolation；evidence 不接受；(b) 下 criterion 仍 Missing（§6.1 L957 過濾器含 BuildId；§14 第 8 條）；下一步重派同 stage（非空）；store 層 trigger RAISE 落在 `constraints.rs::job_results_build_id_mismatch_must_be_history_only` |
| `c4_1302_actual_missing_rejected` | `actual_build = None` | 同上（fail closed） |
| `c4_1302_same_work_diff_different_tree_rejected` | S0 與 S0′ work_diff 相同、tree 不同（SimGit `commit_with_work_diff`）；job 輸入 S0，執行回 S0′ 的 BuildId | 拒收（以 tree 比對，不以 diff） |
| `c4_1302_ship_candidate_target_is_integration_tree`（G4） | integration-gate job 輸入 SC1；`actual_build == BuildId::of_integration_tree(SC1.result_tree)`；`worktree_intent_for` 對該 stage 填 `temp_ref = refs/thala/ship/<claim>/<SC1>`（§4.6） | Applied；若回 S1 的 tree（source 而非 merged tree）→ 拒收；thala-git 版 `git_form_ship_candidate_writes_commit_and_ref`（§11 D）斷言該 ref 的 `^{tree}` 等於 `result_tree` |
| `c4_1302_payload_claimed_target_ignored`（G4） | payload 含 `{"target": <expected>}`，binding `actual_build = None` | 拒收：payload 內任何 `target` 鍵一律忽略 |
| `c4_1302_planner_job_without_target_not_checked`（G4） | planner stage（Spec 輸入）`actual_build = None` | expected None → 不比對 → Applied |
| `v4_binding.rs::v4_seventh_field_build_id_mismatch_history_only`（擴充 M1 檔） | 六欄全吻合、第七欄不符 | `HistoryOnly([BuildId])` |
| store `constraints.rs::job_results_build_id_mismatch_must_be_history_only` | 直接 INSERT acceptance='applied' 而 build 不符 | trigger RAISE |

不得出現：以「worktree 路徑正確」或「命令含 worktree 路徑」推定目標正確。M2 只保證 digest 相等比對；實機量測契約見 §13.3。

### 9.4 C7 applicability 與 archive（L342–370、L790、L2074、L2088）
- M1 `c7_a_*`、`c7_b_*`、`c7_c_*`、`s12_2_row_09_*` 保留。
- 新增 `c7_git_identity_target_advance_reruns_integration_only`（`crates/thala-git/tests/c7_git_surfaces.rs`）：以 `RepoFixture` 建 T0、S0（commit on T0）、T1（main 前進，不衝突）；用 `GitCli` 算 S0 surfaces、形成 ship candidate D1（`merge-tree --write-tree`）、執行 Resync 得 S1；斷言 `WorkDiffId(S1)==WorkDiffId(S0)`、`TreeId(S1)≠TreeId(S0)`、`Base(S1)=T1`；integration evidence（T0 ship candidate）對 D1 `SubjectMismatch`、review evidence Applicable、下一步只重派 integration-gate 與含 Base 的 gate；Linux／Windows 同結果且 hex 等於寫死字面值（`core.autocrlf` true／false 各跑一次）。反例：S1 多改一行 → `WorkDiffId` 改變 → review SubjectMismatch／NeedsRenewal(WorkDiffChanged)。
- archive：§8.3 列 14／14′／15；另 `c1_1259_archive_surface_rerun_is_mechanical`：對同一 facts 把 Archive 產生的新 candidate 改標為任何 stage／persona 來源，結果不變。Archive 子代以 `CandidateOrigin::Archive{from}` 建立（§4.5），走與 Resync 相同的 §6.3-4 祖先代換——規格與測試檔不得含「archive 後全部重跑」的分支，也不得以 `Imported` 建 Archive 子代（M1 對 Imported 不走 lineage，等同硬編全部重跑）。

### 9.5 conventions／preflight-ci 正式 ship gate（L788–790、L827–830、L2072；B18）
- gates 表 fixture：`conventions`@1、`preflight-ci`@1 皆 `ship_required=1`、`evidence_surfaces={IntegrationTree, Base, Spec}`、非空 `implementation_paths`、`source_commit=T0`。
- 權威單一且預設 fail-closed：`ship_required` 只能由 gate 定義列宣告（不在 Authorization、不在 plan）；gate id 的 ship_required 狀態取該 id **最大 revision** 列（§4.2、§7.4）；要移除只能以新 revision（`ship_required=0`）經 bootstrap 寫入（來源必在 target branch）；要加入亦以新 revision（`ship_required=1`），下一個 plan revision 必須 pin 到它。
- 兩層防線：plan 層 `ShipGateNotPinned`／`ShipGateWithoutCriterion`／`GatePinDowngradeUnflagged`（ship gate 不得 pin 舊 revision）；eligibility 層 `ShipBlocker::ShipGateNotPassed`（以 plan pin 的 `(id, revision)` 取 evidence）。
- 測試：`c4_skill_is_not_gate_*`、`c4_ship_gate_pin_to_older_revision_rejected`（§9.2）、`s9_5_ship_gate_evidence_is_authority_not_skill`（有 JobSkillUsage、無 gate evidence → Ineligible；反向：有 evidence、無 skill usage → 不因此 blocked）、`s9_5_ship_gate_omitted_from_plan_is_plan_invalid`、`s9_5_ship_gate_without_pass_is_ineligible_even_if_criteria_satisfied`（plan 驗證被 fixture 繞過時 eligibility 仍擋）、`s9_5_ship_required_decided_by_latest_revision`（§7.4）、archive 互動（列 14 後 conventions evidence 含 WorkDiff 失效重跑、preflight-ci 對新 ship candidate SubjectMismatch、只 Spec 的 lint gate 經 §6.3-4 祖先代換沿用——皆由 `evidence_applicability` 推出，無 archive 專屬分支）。

### 9.6 selection／comparison evidence 與 cross-review independence（L556–560、L2070）

| 測試 | 期望 |
|---|---|
| `s5_4_kind4_without_selection_asks_main_agent` | 三個 generator 各有 accepted candidate、無決定 → `AskMainAgent(SelectCandidate{considered:{C1,C2,C3}})`；`ship_eligibility` → `SelectionMissing`；selector stage 存在且無 evidence 時先派 selector |
| `s5_4_selection_decision_sets_progress_selected` | `CandidateSelected{selected: C2, considered: {C1,C2,C3}}` → `current_source_for`=C2；`Candidates{count:3, selected: Some(C2)}`；store 寫 edges (C1→C2, selection)、(C3→C2, selection) |
| `s5_4_selection_does_not_change_evidence_validity` | 選擇前後，C1／C2／C3 各自 evidence 的 `evidence_applicability` 結果逐筆相同 |
| `s5_5_round_robin_done_counts_only_scheduled_pairs` | 排程外 pair 的 Preferred 不計；同 pair 兩筆只計一 |
| `s5_5_single_elimination_winner_derived_then_asked` | 最後一輪 winner 進 `SelectCandidate{considered}` |
| `s5_5_preferred_on_non_pair_subject_rejected` | wire／建構子拒絕 |
| `s5_3_cross_validation_requires_n_independent_reviews` | kind 3 N=2：一筆 Pass → Missing；兩筆不同 model → Satisfied |
| `s5_3_same_agent_model_counts_once`、`s5_3_different_harness_same_harness_counts_once` | 去重規則 |
| `s5_1_classifier_output_is_not_child_claim_until_authorized` | kind 1 提案不等於 child claim（L552；M1 `ChildClaimAuthorized` 已是門檻） |

---

## 10. worktree ownership schema 與 cleanup 規則（§17F）

M2 只做 schema、純狀態機、四條件判定、Cleanup Zero、candidate ref 保留規則與 GC 讀回 fixture；實際 `git worktree add/remove`、`prune`、crash injection 真 kill、doctor CLI 屬 M3／M5。

### 10.1 兩階段登記（§17F.2）
- 狀態機（`WorktreeRecord::apply`）：`Intended → Created → Deleted`；`CleanupFailed` 可在 Created 後重複出現。
- daemon 契約（G15）：`worktree_intent_for(job, stage, claim, ship_candidate, root)` 給出 path／branch／temp_ref；Builder stage 有 branch `thala/<claim>/<stage>/<attempt>`，其餘 ReadOnly。store 寫 intent 列與 `intended` 事件後 daemon 才建目錄；`created` 事件由 daemon 回報。
- 中斷恢復決策（`classify_directory`，M2 只測決策）：`Intended` 無 `Created` → 目錄存在→補 `Created`、不存在→直接回收意圖（寫 `Deleted`）；目錄存在而無任何 intent 列 → `Keep{[NotRegistered]}`（不刪、`notifications` hint；B17）。測試 `s17f_2_intent_without_created_is_completed_or_recycled`、`s17f_2_directory_without_intent_is_kept_not_deleted`。
- builder contract violation（L1681）：daemon 偵測屬 M3；domain 表達為 `FailureClass::BranchMutation`（M1 既有）→ `Recovery` 不重試同 attempt；測試 `s17f_2_unregistered_worktree_is_contract_violation`。
- 同路徑／同 branch 同時只能有一個 live 登記（`worktrees_path_live`／`worktrees_branch_live` partial unique index；L2826）；刪除後可重用。測試 `constraints.rs::worktree_path_reusable_after_deleted`。

### 10.2 刪除四條件（§17F.4）
`worktree_cleanup(record, cond)`：
- `record.is_created()` 為 false → `Keep{[NotCreated]}` 或 `Keep{[AlreadyDeleted]}`。
- 四條件逐一：`!process_exited → ProcessStillRunning`、`!terminal_collected → TerminalNotCollected`、`!output_preserved → OutputNotPreserved`、`!not_referenced → StillReferenced`；全真 → `Delete`。
- 條件事實來源（store `facts.rs`）：(1) `liveness()`：`Impossible`→true、`Unknown`→false；(2) `jobs.terminal_collected`；(3) 產出已被接受 → 該 candidate 有未回收的 `candidate_refs` 列；產出未被接受 → `decisions` 有 `CandidateNotRetained{job}`（G2；§13.8 m2-adv-07：兩者不可互代）；唯讀 job 恆 true；組裝函式 `worktree_condition`（§13.8 m2-adv-16）；(4) 掃全部 current job 的 `candidate_input`／`ship_candidate_input`（含其 source）與 child claim 的 `ChildOutput`。
- 測試：`s17f_4_all_four_conditions_delete`、`s17f_4_each_condition_alone_keeps`（四反例）、`s17f_4_four_conditions_table`（2^4 表驅動：只有全真為 Delete，每個單一條件不成立對應唯一 reason）、property `s17f_no_single_condition_suffices`（任選三真一假永不 Delete；G11）、`s17f_4_commit_preserved_by_candidate_ref_or_not_retained_decision`、`s17f_4_keep_reasons_are_doctor_output`（reasons 非空且對外字串只用統一名稱）。
- crash-injection 的 M2 替代（L1701 不宣稱滿足；§13.1 第 9 項）：`s17f_4_crash_between_terminal_and_collect_keeps`（Created、process_exited=true、terminal_collected=false → Keep）、`s17f_3_crash_between_candidate_ref_and_delete_keeps`（accepted candidate 無 candidate ref → Keep；store trigger `worktree_events_deleted_requires_preserved` 亦 RAISE）、`s17f_remove_requires_candidate_ref_result_persisted`（CreateCandidateRef 操作 intent 已存在但 result 未寫回 SQLite → `output_preserved=false` → Keep；G11、L2842）。

### 10.3 刪除時機（§17F.3）
- builder 產出 candidate 被接受 → 下一步含 `Git(CreateCandidateRef{candidate, source_commit})`（`Plan.required_closing_operations ∋ CreateCandidateRef`；M2 把觸發點提前到 candidate 接受時，不等結案）；`CreateCandidateRef` 成功寫 `candidate_refs` 後，`output_preserved` 才為 true。觸發條件（§13.8 m2-adv-08）：accepted 的 Git candidate、`candidate_ref_required` 為真、尚無該 candidate 的 candidate_refs 列、尚無以它為 `candidate` 的 pending 或成功 CreateCandidateRef 操作、授權含 CreateCandidateRef、`git.commit_of_candidate` 找得到 commit；以附加 action 產出，不取代既有 first action。依賴工作在 ref 寫回前不阻擋（M2 無 live GC）；Resync／Archive 產物由 M3 adapter 在同一操作內保存 ref（m3 待辦）。
- builder 產出 commit 但 Core 不接受（HistoryOnly／Failed 且無 accepted candidate）→ 主 agent 或 Core 寫 `CandidateNotRetained{commit, job, reason}`，條件 (3) 成立。
- 唯讀 job（verify／review）：無產出 commit → `output_preserved=true`，終止即可刪。
- claim 結案：`cleanup_zero(facts)` 為 `DoneRecord`／reject 流程的**事後**檢查（M5 merge gate）；M2 測試 `s17f_6_cleanup_zero_ignores_candidate_refs`、`s17f_6_leftover_branch_fails_cleanup_zero`。
- merge 成功後 `DeleteBranch` 為既有 required_closing_operations 路徑。

### 10.4 candidate ref 保留與回收（§17F.7）
- `candidate_ref_required`：accepted、或有 evidence 指向、或任一 child claim 的 ChildOutput 指向 → true。測試 `s17f_7_accepted_rejected_with_evidence_and_referenced_require_ref`、`s17f_7_unreferenced_unselected_candidate_does_not_require_ref`。
- `candidate_ref_recyclable`：§4.6 規則；測試 `s17f_7_recycle_blocked_by_each_reason`（六反例）、`s17f_7_recycle_allowed_after_retention_and_no_refs`。retention 預設 90 天為呼叫端注入常數（§13.1 第 5 項）。
- GC 讀回 fixture（L1733「M2 fixture」）以 `RepoFixture` 真跑（`gc_prune_now` 必帶 `gc.reflogExpire=now`／`gc.reflogExpireUnreachable=now`，否則 reflog 保住物件造成假通過；G7）：`gc_readback_reject_candidate_tree_survives`（reject 後刪 branch＋worktree ref、gc、tree 可讀）、`gc_readback_squash_merge_source_survives`、`gc_readback_child_claim_closed_parent_open_survives`；反例 `gc_readback_without_candidate_ref_tree_lost`（無 ref → `tree_readable==false` 且 `reachable()==Some(false)`）。SimGit 同步補 `gc()` 模擬（`s17f_7_simgit_gc_matches_rules`）。

---
## 11. 測試計畫

總則沿 m1-spec §11：所有測試不碰真實 `$HOME`／使用者 git 設定／網路；fixture JSON `include_str!` 後先 `serde_json::from_str` 再算 digest；B 類 facts fixture 兩路（`assert_both_paths`）；測試名以計畫可追溯 id 開頭；每條出關條件至少一個具名測試（§1.3 對照）；每個 fixture 有反例。thala-git 測試一律經 `RepoFixture`（自建 temp 目錄、`GIT_CONFIG_GLOBAL` 指向空檔、`HOME` 指向 temp、`GIT_CONFIG_NOSYSTEM=1`），Linux 與 windows-latest 皆真跑。`PROPTEST_CASES` 本機預設 256、CI 512（G9）。

### A. domain 單元／property（`crates/thala-domain/src/**`、`tests/*.rs`、testkit `builders.rs`）
- `BuildId::of_candidate`／`of_integration_tree` 對 Git／Blob／tree 各一；`accept_job_result` 的 `BuildId` 四案（相符／不符／缺失／expected None）。
- `AcceptanceRecord::new` 三案（by_job／by_operation／兩者皆有或皆無 → `AcceptanceSourceInvalid`）；M1 JSON（只有 by_job）往返 bytes 相同。
- `EvidenceSubject::candidate_pair` 排序與 degenerate；`Preferred` 搭配非 pair subject 反序列化失敗；`Plan` subject 往返；`evidence_admissible` 五規則各一反例（含 `terminal_exit` None／非 0、gate identity 不在 `gates` → `EvidenceGateUnknown`；輸入以 `(JobResult, ResultAcceptance)` 配對給出）；`evidence_surfaces_complete` 空集合與缺一 surface。
- `Gate::validate` 四案（空 how_to_execute／空 surfaces／ship_required 無路徑／路徑含 `..`）；`gate_self_modification` 六案（不交／精確命中／目錄前綴命中／前綴但非目錄不命中／None＋有路徑→Err／None＋無路徑→Ok）；`ship_required_gate_ids` 三案（單 revision／@1=1 @2=0 → 不含／@1=0 @2=1 → 含）。
- `bootstrap_gate_pins` 三案（取最新 revision／gate 不存在／ship gate 無 criterion）＋`s8_m2_bootstrap_gate_pins_is_deterministic`。
- `validate_plan_against_gates` 七種錯誤各一＋全通（含 ship gate pin 舊 revision → `GatePinDowngradeUnflagged`）；`validate_plan_review` 三案（低風險不需／高風險缺／高風險 subject 為 Spec → Missing）。
- `ChildName::default()` 為空字串且 M1 `ChildClaimAuthorized` JSON（缺 `name`）可反序列化。
- `resolve_required_skills` Missing／Invalid／Valid；`input_manifest_covers_stage` 涵蓋／缺一。
- `ContentManifest::new` 五種非法路徑＋合法；`content_hash` 對 entries 順序不敏感（BTreeMap）。
- `WorktreeRecord::apply` 合法鏈與五種非法轉移；`worktree_cleanup` 五案＋2^4 表；`classify_directory` 三案；`cleanup_zero` 三案；`candidate_ref_required` 四案；`candidate_ref_recyclable` 七案；`worktree_intent_for` 三案（Builder 有 branch／ReadOnly／ShipCandidate 輸入 → `temp_ref = refs/thala/ship/<claim>/<sc>`）。
- `evidence_subject_is_lineage_ancestor`：Resync 鏈／Archive 鏈／ConflictResolution 鏈皆真；Imported（無 parent）假；環保護；`candidate_builder_job` 對 Archive 子代回原 builder job。
- `resync_required` 四條件各一反例＋成立。
- `independent_review_count` 三種 requirement 各兩案。
- property（testkit）：`v2_v3_applicability_ignores_provenance_and_workflow` 保留並擴到 pair／plan subject；`c2_chain_ignores_persona_job_kind_and_stage`；`s12_2_row_14_counter_no_phase_or_stage_special_case`；`s17f_no_single_condition_suffices`；`s7_2_next_step_nonempty` 擴策略含 Resync／selection／comparison／gate 自我修改情境；`s4_3_deterministic` 不變；`arb_worktree_events` 任意序列經 `apply` 後 `is_created`／`is_deleted` 互斥。
- `s8_stage_contract_digest_unchanged_for_m1_stages`：M1 stage 加 `required_skill_names` 空集合後 `contract_digest()` 不變；`v4_input_manifest_digest_unchanged_when_expected_build_none`。

### B. merge-gate fixtures（`crates/thala-domain/tests/`）
| 檔 | 具名測試（每條 `assert_both_paths`，除註明） |
|---|---|
| `c2_lineage_chain.rs`（新） | §9.1 domain 側九條（`c2_1311_*` 兩條、`c2_1336_*`、`c2_1345_*`、`c2_1356_*`、`c2_501_contract_identity_never_overwritten_by_evidence`、`c2_501_reviewer_launch_failure_causes_zero_churn`、property、grep lint）；**不執行原生 SQL**（thala-domain dev-deps 無 rusqlite，`assert_both_paths` 不回傳連線；SQL 層斷言在 §11 C 的 store 版，§14 第 17 條） |
| `c4_fake_green.rs`（新） | §9.2 十四條＋§9.3 七條（domain 側；trigger RAISE 的斷言在 §11 C） |
| `v4_binding.rs`（既有檔追加） | `v4_seventh_field_build_id_mismatch_history_only` |
| `invalidation_matrix.rs`（既有檔追加） | `s12_2_row_14…row_21` 十一條（含 14′、14 的 `_review_still_independent`、17′） |
| `s8_plan_bootstrap.rs`（既有檔追加） | `s8_plan_review_required_on_high_risk`、`s8_plan_review_with_spec_subject_is_rejected`、`s8_producer_without_stage_rejected`、`s8_required_skill_name_unresolved_rejected`、`s8_gate_pin_downgrade_unflagged_rejected`、`s8_gate_pin_downgrade_flagged_requires_plan_review`、`s8_m2_bootstrap_gate_pins_is_deterministic`、`s8_m2_gate_classification_uses_pinned_revision_only`（§6.3-6） |
| `s9_skill_pinning.rs`（既有檔追加） | `s9_5_ship_gate_evidence_is_authority_not_skill`、`s9_5_ship_gate_omitted_from_plan_is_plan_invalid`、`s9_5_ship_gate_without_pass_is_ineligible_even_if_criteria_satisfied`、`s9_5_ship_required_decided_by_latest_revision`、`s9_launch_time_skill_list_readable_by_digest`、`s9_m2_input_manifest_must_cover_stage_required_skills` |
| `s5_selection_comparison.rs`（新） | §9.6 九條 |
| `s17f_worktree.rs`（新） | §10 全部 `s17f_*`（純狀態機與四條件：不適用 `assert_both_paths`；Cleanup Zero 與 candidate ref 規則走兩路） |
| `c1_authority_evolution.rs`（既有檔追加） | `c1_1259_archive_surface_rerun_is_mechanical` |
| `workflow_schema.rs`（既有檔追加） | `workflow_schema_nine_fixtures_pinned`（development.json＋既有 8 hex 不變） |
| `c3_next_step_truth.rs`（既有檔追加） | 新 Question／Blocker 的 render 文字；既有期望不改 |

### C. store 測試（`crates/thala-store/tests/`）
- `migration.rs`：`shipped_migration_list_is_exactly_0001_0002_0003`（WP2 時為 `_0001_0002`，WP4 落地 0003 後改名；下同）、`empty_database_migrates_to_user_version_3`、`table_names_equal_schema_tables_constant`（25）、`v1_database_migrates_to_v2_preserving_rows`（含被參照列 seed 且 `decisions` 至少一列；逐列 digest、FK check 空、integrity ok、trigger 集合相等）、`migration_rebuild_with_cross_table_trigger_reference_succeeds`、`migration_0002_statement_order_passes_rename_test`（§5.0）、`migration_runner_rejects_fk_violation_introduced_by_migration`、`migration_runner_restores_foreign_keys_on`、`broken_0004_migration_fails_and_leaves_version_3`。
- `connection.rs`：`reopening_an_existing_file_keeps_schema_version`（3）、`legacy_alter_table_is_off`、`foreign_keys_on_after_migrate`。
- `immutability.rs`：`CASES` 每個新 UPDATE／DELETE guard 一案；新 BEFORE INSERT guard 進 `INSERT_GUARD_TRIGGERS`（含 0003 兩個，WP4 追加）。
- `constraints.rs`：`job_results_build_id_mismatch_must_be_history_only`、`job_results_actual_build_must_match_binding_json`、`jobs_expected_build_must_match_manifest_json`（manifest 有 `expected_build` 而欄位 NULL → RAISE；manifest 無而欄位非 NULL → RAISE；一致 → 通過；§14 第 4 條）、`evidence_candidate_pair_requires_sorted_right`、`evidence_preferred_requires_pair_and_member_winner`、`evidence_requires_applied_gate_result_on_update`、`evidence_requires_applied_gate_result_on_insert`、`evidence_pass_requires_terminal_exit_zero`（三者屬 0003，WP4）、`decisions_candidate_not_retained_requires_commit_and_job`、`decisions_plan_adopted_review_subject_must_be_plan`（**必含正例與反例**：`reviewer_evidence_id` 指向 `subject_kind='plan'` 且 `subject_id='<plan>@<rev>'` 的 evidence → INSERT 成功；指向 Spec subject 的 evidence → RAISE；避免 trigger 恆為空操作時假綠，§14 第 16 條）、`candidates_acceptance_by_job_xor_operation`、`candidates_nonempty_work_diff_rejects_empty_touched_paths`（Git、work_diff 非空、`touched_paths_json='[]'` → RAISE；NULL 或非空陣列 → 通過；空 diff hex → `[]` 通過；§14 第 3 條）、`candidate_edges_accept_archive_kind`、`git_operations_resync_success_requires_result_columns`、`candidate_refs_name_is_canonical`、`worktree_events_deleted_requires_preserved`、`worktree_events_deleted_allowed_with_not_retained_decision`、`worktree_events_created_requires_intended`、`worktree_path_reusable_after_deleted`、`gates_how_to_execute_nonempty`、`gates_ship_required_requires_implementation_paths`、`jobs_binding_columns_reject_update_after_evidence_accept`、`c2_501_contract_columns_immutable_store`（§9.1）。
- `facts_assembly.rs`：`assemble_gates_reads_all_gate_rows_not_synthesized`、`assemble_gates_ordered_by_id_then_revision`、`gate_sources_filled_from_source_commit`、`evidence_seq_filled_from_created_seq`、`candidate_touched_paths_filled`、`workspace_capacity_from_worktrees`、`children_resolved_by_child_name`。
- `write_transitions.rs`：`adopt_plan_rejects_unpinned_ship_gate`、`adopt_plan_rejects_gate_source_not_on_target`、`adopt_plan_rejects_ship_gate_pinned_to_older_revision`、`adopt_plan_rejects_missing_plan_review_on_high_risk`、`plan_adopted_with_review_writes_reviewer_evidence_id`、`accept_evidence_rejects_failed_origin`、`accept_evidence_rejects_pass_without_terminal_exit_zero`、`accept_evidence_rejects_unknown_gate_identity`、`insert_candidate_writes_edges_mechanically`（含 Archive → `archive` edge；Imported 無 edge）、`candidate_selected_writes_selection_edges`、`resync_result_creates_resync_candidate_accepted_by_operation`、`resync_result_with_drifted_work_diff_is_invalid_data`、`archive_result_with_tree_change_creates_archive_candidate`、`claim_ready_seq_allocated_by_store`、`watermark_above_content_is_invalid_data`、`worktree_deleted_event_mirrors_deleted_seq`、`c2_501_zero_churn_store_rows_stable`（§9.1）。
- `skill_list_lookup.rs`：`skill_list_history_readable_after_new_scan`。

### D. 雙平台與 lint（`crates/thala-git/tests/`、`crates/thala-domain/tests/`）
- `git_identity_tree_pinned_hex_two_platforms`：`RepoFixture`（固定時間／身分）commit 兩個檔（一個含 CRLF bytes 的 `.txt`、一個 `.bin`），斷言 tree id、commit id、work_diff patch-id 等於寫死 hex 字面值；Linux 與 Windows 同字面值。
- `git_identity_autocrlf_true_false_same_digest`：同內容在 `core.autocrlf=true` 與 `false` 兩個 fixture repo，tree id 相同（`text=auto`）。
- `git_work_diff_crlf_checkout_same_digest`：以 CRLF 寫入工作樹再 add，patch-id 與 LF 版相同。
- `git_work_diff_context_change_upstream_keeps_patch_id`（B15）：上游在候選改動上方 3 行內動到 context；`-U0` 下 Resync 前後 patch-id 相同；反例：以預設 context 重算得不同值（證明 `-U0` 是必要條件）。
- `git_identity_empty_diff_has_stable_id`（G10）。
- `git_touched_paths_sorted_forward_slash`；`git_touched_paths_non_ascii_unquoted`（§14 第 3 條：含中文檔名 `scripts/閘門.sh` 的 commit，`touched_paths` 回 UTF-8 原字串、與同字串的 `Gate.implementation_paths` 精確命中；反例：以預設 `core.quotePath=true` 直接解析 `--name-only` 輸出會得到 `"scripts/\351\226\230\351\226\200.sh"`，證明 `-c core.quotePath=false -z` 是必要條件）。
- `blob_manifest_crlf_checkout_same_content_hash`（§14 第 7 條：同一 `.md` 內容在 `autocrlf=true` 與 `false` 的兩個 `RepoFixture` 工作樹下 `blob_manifest_hash` 得同一 `content_hash`；反例：`.bin`（`-text`）CRLF／LF 兩版 OID 不同；repo 外檔案走 `raw` 分支，兩平台同 bytes 同 hash）。
- `git_form_ship_candidate_writes_commit_and_ref`（§14 第 9 條：`FormShipCandidate` 成功後 `refs/thala/ship/<claim>/<sc>` 存在、其 `^{tree}` 等於 `ShipCandidate.result_tree`、parents 依 strategy；`gc_prune_now` 後該 tree 仍可讀）。
- `git_parents_shallow_returns_none`：`clone_shallow` 後邊界 commit `parents()==None`（wp15-gap-01 fail-closed）。
- `git_resync_clean_conflict_and_drift`：clean → `ResyncReceipt.work_diff == 原 work_diff`；衝突 → `Failed{Conflict}`；上游已包含部分改動 → `Failed{ProviderRejected{resync-diff-drift}}`。
- `git_unimplemented_operations_are_rejected_not_unknown`：Merge／CreatePullRequest／CloseIssue／Archive 回 `Failed{ProviderRejected{m2-not-implemented}}` 而非 `OutcomeUnknown`。
- `c7_git_identity_target_advance_reruns_integration_only`（§9.4）。
- `gc_readback_*` 四條（§10.4）。
- `purity_lint`：清單不變；thala-git 不在掃描範圍（自行用 std::process）。
- `naming_lint`：§3 四項擴充；`spec_types_are_whitelisted`（m1 ∪ m2）、`m2_spec_prose_types_are_declared`、`no_pub_type_alias_for_new_types`、`markdown_docs_pass_naming_lint`（含 m2-spec）。
- 時間預算：thala-git 測試每條 < 5s（git 子程序約 10～30 次）、整檔 < 60s；其餘沿 M1。

### 11.5 testkit bulk writer 邊界（wp11-gap-10；G1）
`write_claim_facts_fixture`（testkit `fixture_writer.rs`，WP4）只呼叫 production `insert_*`；自 `facts.gates`＋`facts.gate_sources` 寫 `gates` 列；gate evidence 的 origin job 自動補 `applied`＋`Completed`＋`terminal_exit=Some(0)` 的結果列（fixture 要表達 C4／#1302 反例必須顯式指定結果）；Git candidate 的 `touched_paths_json` 以 `facts.candidate_touched_paths` 寫入，缺鍵寫 NULL（不寫 `[]`）。與 0003（§5.5）同包落地，故 0003 trigger 生效的同一次合併即有自動補結果列的 writer，無中間態。測試 `fixture_writer_cannot_write_accepted_gate_evidence_without_applied_result`、`fixture_writer_writes_gate_rows_from_facts`。

---

## 12. 開發順序：工作包

分支 `feature/m2-core`；每包 `THALA_FEATURE=feature/m2-core scripts/wt.sh add <pkg>` 建 `../paulsha-thala-worktrees/<pkg>`，一包一 owner，合併後 `wt.sh merge` 即刪，編排者 push 讓 Linux＋Windows job 跑在每次合併結果上。

**前置（workflow 啟動前，非工作包）**：`docs/m2-spec.md` 審定版已 commit；Paul／編排者對 §13.1／§13.2 給出裁決或接受本規格選型；本機 git ≥ 2.38；mingw 仍可用。

**RULES**（沿 m1-spec §12，追加）：
- WP1～WP8 不得修改 `Cargo.toml`／`Cargo.lock`／各 crate `lib.rs`／`naming.rs`／`naming_lint.rs`／`.github/**`／changelog；全部由 WP0 一次處理（含 `crates/thala-git/Cargo.toml` 的 `tempfile` normal dependency，§2.1），缺漏走 `spec_gaps`。例外：`migrate.rs`／`schema.rs`／`immutability.rs` 由 WP2 定稿 0001＋0002 部分；WP4（序列在 WP2 之後，非平行）只做**追加**——`MIGRATIONS` 加 0003 一列、`TRIGGERS`／`INSERT_GUARD_TRIGGERS` 加 0003 的兩個名稱——其他包不得觸碰。
- **store write／facts 與 testkit 合為一包（WP4）**（§14 第 11／12 條）：`assemble_gates` 改讀表、`adopt_plan` 新簽名、testkit `write_claim_facts_fixture`／`adopt_plan_revision_and_reload` 呼叫點、`fixture_writer.rs`、0003 trigger、M1 store 測試 seed 五者互相依賴，拆包必有「連編譯都過不了」或「M1 both-path 測試全紅」的中間態。
- **型別層先成一包（WP1）且只含 additive 宣告與自含純函式**，不含 `derive_next_step` 行為改動；WP1 擁有修補 M1 struct literal／exhaustive match 構造點的授權（§13.2 第 2 項），驗收含「M1 369 測試仍綠」。
- 平行包各寫不同 crate 或不同模組檔，無共用檔（下表「交付檔案」互斥）。
- changelog 只由 WP9 更新（`changelog.d/m2-core.md`）。
- Codex sandbox 不能寫 `.git`：各包留在 worktree，由 `scripts/codex-harvest.sh` 回收 commit。
- 每包驗收 = 該包測試在 worktree 全綠＋五 gate 全綠＋merge／push 後 Linux 與 Windows job 皆綠（驗收紀錄附 run URL）。
- 不得修改 M1 既有 fixture 的期望值；因 additive 欄位造成的 struct literal 修補只加欄位（`..` 展開或補 `None`／空集合），不改既有值。

| # | 工作包 | 前置 | 交付檔案 | 驗收 | builder |
|---|---|---|---|---|---|
| WP0 | `m2-skeleton` | — | 根 `Cargo.toml`（members＋`thala-git` 全部 deps／dev-deps；`tempfile` 為 thala-git normal dependency）、`crates/thala-git/{Cargo.toml,src/lib.rs（pub mod stub）}`、`thala-domain/src/lib.rs`（`pub mod worktree;` 空檔）、`naming.rs`（§3 新列＋`EXACT_WHITELIST` 聯集）、`tests/naming_lint.rs`（§3 四項）、`tests.yml`（`git --version ≥ 2.38` 步驟、`PROPTEST_CASES=512`、`cargo tree` 禁字加 thala-git）、`gates.sh`（第五步）、`.project-policy.yml` 同步、`tests/fixtures/workflow/development.json` | 五 gate 全綠（空 thala-git）；naming lint 對 m1-spec＋m2-spec 通過（等式只讀 markdown）；push 後兩 job 綠 | haiku |
| WP1 | `m2-domain-types` | WP0 | `ids.rs`（含 `ChildName` Default）、`gate.rs`、`plan.rs`、`evidence.rs`、`decision.rs`、`job.rs`、`candidate.rs`（`AcceptanceRecord`、`CandidateOrigin::Archive`、`ContentManifest`、candidate ref）、`git_operation.rs`、`ship_candidate.rs`（兩個 ShipBlocker）、`facts.rs`、`ports.rs`（兩個預設方法，參數加底線）、`next_step.rs` **型別層**（新變體、`DiagnosticWire` 同步、label 字串）、`worktree.rs`（全部型別與純函式）、`projection.rs` 的 `independent_review_count`；M1 tests／testkit／store 內受影響的 struct literal 與 match 修補（§13.2 第 2 項清單） | §11 A 全部單元測試（`#[cfg(test)]`）；M1 369 測試仍全綠；8 個 workflow identity hex 不變；`s8_stage_contract_digest_unchanged_for_m1_stages`、`v4_input_manifest_digest_unchanged_when_expected_build_none`；`cargo clippy --all-targets -- -D warnings` 綠 | codex |
| WP2 | `m2-store-schema-0002` | WP0（與 WP1 平行） | `migrations/0002_m2.sql`（§5.3 語句順序；**不含** G1 trigger）、`migrate.rs`（FK-OFF runner；`MIGRATIONS` 到 0002）、`connection.rs`（legacy_alter_table／FK 斷言）、`schema.rs`／`immutability.rs` 常數（0001＋0002）、`tests/migration.rs`／`connection.rs`／`immutability.rs`／`constraints.rs` 新案（不含 0003 的三條） | §11 C 的 migration／connection／immutability／constraints 中屬 0002 者（純 SQL 層，不需 domain 新型別）；`v1_database_migrates_to_v2_preserving_rows`（seed 含 decisions 列）、`migration_rebuild_with_cross_table_trigger_reference_succeeds`、`migration_0002_statement_order_passes_rename_test`；M1 store 測試仍綠（`assemble_gates` 尚未改、無 G1 trigger，M1 行為不變） | codex |
| WP3 | `m2-git-adapter` | WP1 | `thala-git/src/{cli,identity,history,operation,fixture}.rs`、`thala-git/tests/{identity,history,operation,gc_readback}.rs` | §11 D 中 thala-git 自有測試（兩平台 pinned hex、autocrlf、`-U0` context 反例、空 diff、non-ASCII touched paths、blob CRLF、shallow、resync 三態、FormShipCandidate commit＋ref、未實作操作、gc 四條） | codex |
| WP4 | `m2-store-write-facts-testkit` | WP1、WP2（與 WP3 平行） | store：`write.rs`（含 `adopt_plan` 新簽名、`insert_decision(PlanAdopted)` 寫 `reviewer_evidence_id`）、`facts.rs`（`assemble_gates` 改讀表、`ORDER BY`）、`merge_queue.rs`、`migrations/0003_m2_evidence_guards.sql`（新）、`migrate.rs`／`schema.rs`／`immutability.rs` 追加 0003 一列與兩個 trigger 名、M1 store 測試補 gate 列與 result 列（`roundtrip.rs`、`write_transitions.rs`）、`tests/migration.rs` 改 0001～0003／`user_version 3`、`constraints.rs` 0003 三條；testkit：`git_sim.rs` 擴充、`builders.rs`（`development_m2()`、`with_*`、`build()` 填 `gate_sources`、`assert_both_paths` 新欄比對、`adopt_plan_revision_and_reload` 以 `SimGit::contains` 綁 `on_target`）、`fixture_writer.rs`（新）、`strategies.rs`、`plans/development_m2.json` | §11 C 的 `facts_assembly.rs`／`write_transitions.rs`／`skill_list_lookup.rs`／0003 constraints；SimGit 自測（resync／gc／refs 有狀態、`changed_paths` 覆寫）；`arb_*` 新策略產生的 facts 皆通過 `assert_facts_well_formed`；§11.5 兩條；**M1 369 測試仍全綠**（含全部 both-path fixture） | codex |
| WP5 | `m2-domain-rules` | WP4 | `next_step.rs` §6 七段變動（含 §13.2 第 2 項四處 M1 呼叫點修補：L957、L965–976、L2581／L2584、`candidate_builder_job`）、`resync_required`、`projection.rs` 投影變動、`workflow_progress_with_trace`、`ship_candidate.rs` 的 `ship_eligibility` 新 blocker 判定與 L427 pinned identity | 純推導路單元測試：Resync 四條件、selection Ask、comparison producer、cross-validation N 份、gate 自我修改 Ask（含空 touched）、BuildId mismatch 處置（含已 accepted 變體）、ShipGateNotPassed、pinned identity 分類；`s7_2_*`／`s4_3_*`／`c3_*` 仍綠（c3 追加新 render 文字）；grep lint `c2_no_phase_special_case` 綠 | codex |
| WP6 | `fixtures-c2-501-c4-1302` | WP5 | `c2_lineage_chain.rs`、`c4_fake_green.rs`、`v4_binding.rs` 追加；store 側 `c2_501_*` 兩條（`constraints.rs`／`write_transitions.rs` 追加） | §9.1、§9.2、§9.3 全部具名測試兩路；`c2_1356_*` 以 `LINEAGE_REUSE` 標註待裁決 | codex |
| WP7 | `fixtures-matrix-plan-shipgate` | WP5 | `invalidation_matrix.rs` 列 14～21（含 14′、17′）、`s8_plan_bootstrap.rs`／`s9_skill_pinning.rs`／`c1_authority_evolution.rs`／`workflow_schema.rs`／`c3_next_step_truth.rs` 追加 | §8.3、§7、§9.5 全部具名測試 | codex |
| WP8 | `fixtures-c7git-selection-worktree` | WP5、WP3 | `thala-git/tests/c7_git_surfaces.rs`、`s5_selection_comparison.rs`、`s17f_worktree.rs` | §9.4、§9.6、§10 全部具名測試；Windows job 真跑 `c7_git_*` 與 gc 四條 | codex |
| WP9 | `docs-m2-spec-final` | WP6、WP7、WP8 | `docs/m2-spec.md` 與實作對齊（§13.8 偏差表、§13.5 續列）、`changelog.d/m2-core.md`、README Usage（thala-git 前置：git ≥ 2.38）、`CHANGELOG.md [Unreleased]` | 五 gate＋naming lint；留在 worktree 不 commit（沙箱 `.git` 唯讀，由編排者回收） | haiku |

平行度：WP0 → {WP1、WP2} 平行 → {WP3、WP4} 平行（WP3 需 WP1；WP4 需 WP1＋WP2）→ WP5 → {WP6、WP7、WP8} 平行 → WP9。共 **10 包**。檔案互斥檢查：WP1 只動 thala-domain src 與 M1 構造點修補；WP2 只動 store migrations／migrate／connection／schema／immutability 與其 SQL 層測試；WP3 只動 thala-git；WP4 只動 store write／facts／merge_queue／0003 與 store 行為測試、testkit 全部與 store 常數的追加列（WP2 已合併，非平行）；WP6／WP7／WP8 各自新檔或互斥的既有檔追加（WP6 的 store 側 `c2_501_*` 追加在 `constraints.rs`／`write_transitions.rs` 檔尾，WP7／WP8 不碰 store 測試）。

M1 教訓對應：型別層單包（避免 M1 WP1～5 循環引用）；WP2 不依賴 domain 新型別故可與 WP1 平行；naming 等式測試只讀 markdown，WP0 更新常數後全程綠燈，不需空殼；`migrate.rs`／`schema.rs` 的 M1 檔變更集中在 WP2 定稿、WP4 只追加 0003（序列依賴，無平行衝突）；G1 trigger 與 fixture writer 同包（避免 0002 一落地 M1 both-path 測試全紅）；store write／facts 與 testkit 同包（避免 `adopt_plan` 簽名改了而呼叫端在另一包、`assemble_gates` 改了而 testkit 不寫 gates 列）；changelog 只在 WP9。

---

## 13. 風險與開放問題

### 13.1 待 Paul 裁決（本規格先行選型，標「待確認」，不自行定案）

> **編排者 2026-10-09**：比照 M1 §13.1 的做法，接受本節全部先行選型，實作不等裁決；Paul 審閱後若改判，開修正工作包，對應測試期望隨之翻轉。§13.2 九項 M1 既有檔變更一併授權給表列的工作包。

1. **m1-spec §13.1 第 9 項：Resync 子代沿用父 review evidence 與 final approval**。本規格以 (a) 沿用寫出（`c2_1356_*` 期望 review Satisfied、approval ReusableByLineage），以 `LINEAGE_REUSE: bool` 常數集中切換；P4 原文 L2693 字面綁 source candidate，與計畫 L262／L1121 的 lineage 沿用有張力，依鐵律 1 回報。若裁決 (b)：`evaluate_criteria` 不傳祖先、`approval_applicability` 對 Resync 回 `NeedsRenewal(SourceCandidateChanged)`，`c2_1356_*`／`s12_2_row_16` 期望翻轉、§6.3-4 刪除。**同一裁決項下的修正（§14 第 1 條）**：m1-spec §8.3 L1589 寫「`evaluate_criteria` 對 `Review` 類 criterion，接受 `ev.subject == Candidate(p)` 其中 p 是 current_source 經 `Resync` 鏈的祖先且 work_diff 相同」，M1 程式（`crates/thala-domain/src/next_step.rs` L965–976）據此加了 `persona == Reviewer`／`VerificationKind::Review`／只走 Resync 鏈／work_diff 相同四個前置。本規格 §6.3-4 把沿用改為**對任何 evidence、任何帶 parent 的 lineage 鏈**生效、不比對 work_diff，由 `evidence_applicability` 的 surface 比對決定沿用與否——理由：(i) L2074「依 surface 機械判定、無 phase 特例」與出關條件一「無 job/persona/phase 特例」；(ii) 只含 Spec 的 lint gate 否則在每個 Resync 子代上重跑；(iii) Archive 子代否則永遠無法取得新 review。L1589 的文字屬待裁決選型而非 §13.4 已裁決，請 Paul 在裁決 (a)／(b) 時一併確認此泛化；若裁決維持「只對 Review 類」，§6.3-4 退回 M1 條件並刪除 `c2_1311_spec_only_gate_not_rerun_after_resync`、`c2_no_phase_special_case` 放寬為允許 `VerificationKind::Review` 條件（但 `c2_chain_ignores_persona_job_kind_and_stage` 仍要求對 persona 不敏感，M1 的 `persona == Reviewer` 前置無論如何要刪）。
2. **Resync 作為 git 操作而非 builder job**（B1）：本規格把 sync 定為機械 git 操作（`GitOperationKind::Resync`，`-U0` patch-id 不變為子代身分判準），acceptance 由操作建立（`by_operation`），只在衝突／漂移時才回 builder（P4）。替代案：sync 一律由 builder job 執行——會把 work_diff 相等性交給 LLM 保證，與 V4 精神相違。
3. **kind 3 cross-validation 的 Satisfied 條件**（B11）：本規格改為「independent Pass 數 ≥ N」，只對 kind 3 workflow 生效（M1 只投影）。替代案：維持只投影，§6.3-5 刪除。
4. **git adapter 選型 ADR（§22 L2755；m1-spec §1.3 L76）**：採 system git CLI（plumbing），不用 gix／git2；最低版本 2.38；CI 兩平台以 runner 內建 git 真跑。理由：patch-id／merge-tree --write-tree／worktree 語意直接對應計畫用語，與 agent 實際使用的 git 同一實作。代價：子程序成本、版本前提、Windows runner 設定（以 `GIT_CONFIG_NOSYSTEM`＋空 global 隔離）。替代案 gix：純 Rust、無子程序，但 merge-tree／patch-id 需自行實作，漂移風險由 M2 承擔。
5. **candidate ref 保留期 90 天**（L1729 Paul 可調）：採呼叫端注入常數 `retention_secs`（daemon 設定），不進 `Authorization`（避免改 authority digest）、不進 DDL。
6. **#1302「可機械驗證」的定義**（B9）：M2 達到「expected／actual build-id 的 digest 相等比對在 domain 與 store 兩層可機械驗證」（L2092 字面）；實機量測來源為 M3 wrapper 契約（§13.3），build-id 格式留 M4（L2789）。請確認此定義足以出關。
7. **evidence／decisions／git_operations／candidates 表重建**（B5）：V1「不改寫歷史」下，重建以逐列複製保留全部內容，並要求 migration runner 交易外關 FK；請確認「重建表＝不算改 0001」與「runner 關 FK 再 `foreign_key_check`」的解讀。替代案：側表（§5.0 備案）。
8. **人工介入表**（m1-spec L78「M2／M5」）：§18 M2 列未提及；本規格不建。若 M5 量測需要，以 0003 追加。
9. **crash injection 歸屬**（L1701；B13）：本規格以狀態機 fixture 代表（§10.2），不宣稱滿足 L1701；真 kill 歸 M3／M5。請確認 M2 出關不含 L1701。
10. **#501 fixture 的定義與歸類**（B10）：計畫全文無 #501 定義（只在 L2068／L2084 出現）；本規格以 issue 原文轉述定義（§9.1），歸「契約 identity 與 evidence identity 分離」，前綴 `c2_501_*`。請編排者確認。
11. **selection 的 authority**：採 B 的 `AskMainAgent(SelectCandidate)`，selector evidence 只是輸入（L558「selection evidence／主 agent 決定」）；`SelectionContract.criteria` 對不到 spec 驗收標準 id 者忽略（B12）。替代案：selector evidence 直接驅動決定（A 原案）。
12. **gate 定義來源驗證**（B7）：以 `gates.source_commit ∈ target branch 歷史` 為機械規則；gate 定義檔名／schema（L2763）仍開放。請確認「來源在 target branch 歷史」足以代表「取自 target base」。
13. **`current_runtime_instance_id` 空字串語意改為 Unknown**（wp11-gap-11）：行為變更但不改型別。
14. **kind 1 classifier 提案不等於 child claim**（L552）：M1 `ChildClaimAuthorized` 已是門檻；M2 補測試 `s5_1_*`，不新增型別。

### 13.2 需編排者授權的 M1 既有檔變更（規格工作流不自授權）

| # | 檔 | 變更 | 承擔 WP | 衝擊量化 |
|---|---|---|---|---|
| 1 | `crates/thala-domain/src/naming.rs`、`crates/thala-domain/tests/naming_lint.rs` | `UNIFIED_NAMES` 新列、`EXACT_WHITELIST` 聯集、`MARKDOWN_FILES`、`spec_type_names` 聯集、兩個新 lint | WP0 | 常數與測試檔；不影響 production 行為 |
| 2 | M1 struct literal／exhaustive match 構造點（WP1）；M1 語意呼叫點（WP5） | **WP1**——新欄位：`Gate`（44 處）、`Stage`（55 處，`required_skill_names`）、`InputManifest`（16）、`JobResultBinding`（16）、`JobResult`（18）、`ClaimFacts`（20）、`AcceptanceRecord::new`（7，`by_job` 改 Option）；新變體：`ShipBlocker`（`ship_eligibility_inputs_cover_every_ship_blocker` 等 match）、`Question`、`Diagnostic`（含私有 `DiagnosticWire` L197 加 `GateImplementationTouched`／`SelectionCriterionUnmapped`）、`DecisionKind`、`EvidenceSubject`／`EvidenceVerdict`、`PlanValidationError`、`GitOperationKind`、`GitOperationIntent`、`ProduceReason`、`BindingMismatch`、`CandidateOrigin`（`Archive`）的 match；`ids.rs` L573 `impl Default for ChildName`；`ports.rs` 預設方法參數加底線。**WP5**——`next_step.rs` L957–960 history-only 過濾加 `BuildId`；L965–976 祖先代換條件改 §6.3-4（刪 persona／Review／Resync-only／share_work_diff 前置，`evidence_subject_is_resync_ancestor` 改名 `evidence_subject_is_lineage_ancestor`）；L2581／L2584 以 pinned identity 查 gate；L2688–2706 `candidate_builder_job` 對 `Archive` 沿 parent；`ship_candidate.rs` L427 同 L2584 | WP1／WP5 | WP1 只加欄位／分支，不改既有值或期望；WP5 四處為語意修補，M1 既有 fixture 期望不變（M1 fixture 無同 id 多 revision、無 Archive 子代、無 BuildId mismatch）；驗收「M1 369 測試仍綠」 |
| 3 | `crates/thala-store/src/migrate.rs`、`connection.rs`、`schema.rs`、`immutability.rs` | FK-OFF runner、`legacy_alter_table` 斷言、常數（0001＋0002）；WP4 再追加 0003 一列與兩個 trigger 名 | WP2（定稿）／WP4（追加） | runner 行為變更對 0001 無影響（0001 不重建）；`v1_database_migrates_to_v2_preserving_rows` 證明；兩包序列依賴，無平行衝突 |
| 4 | `crates/thala-store/src/facts.rs` L1208–L1241（`assemble_gates`）、`write.rs` L433 `adopt_plan` 簽名、L829–866 `insert_decision_tx`（PlanAdopted 寫 `reviewer_evidence_id`）、M1 store 測試 `roundtrip.rs`／`write_transitions.rs`（11 處 evidence 寫入）、`crates/thala-testkit/src/builders.rs` L847–877 `write_claim_facts_fixture`、L948 `adopt_plan_revision_and_reload` | 改讀 `gates` 表；`adopt_plan` 加 `on_target`；測試補 gate 列與 applied 結果列（`terminal_exit=Some(0)`）；testkit 呼叫點同步 | WP4 | 全部列在同一包避免中間態（編譯錯或 both-path 全紅；B14、§14 第 11／12 條） |
| 5 | `crates/thala-domain/src/ports.rs` | 兩個預設方法（參數 `_base`／`_commit`） | WP1 | `ports_exposes_exactly_the_three_domain_traits` 不變 |
| 6 | `crates/thala-testkit/src/{git_sim,builders,strategies}.rs` | additive API；`assert_both_paths` 不再疊回 gates；`adopt_plan_revision_and_reload` 配合新簽名 | WP4 | 既有 pub 方法簽名不動（`adopt_plan_revision_and_reload` 內部改呼叫 store 新簽名，自身簽名不變） |
| 7 | `tests.yml`、`scripts/gates.sh`、`.project-policy.yml` | git 版本步驟、`PROPTEST_CASES=512`、第五步 | WP0 | — |
| 8 | 既有測試檔 `v4_binding.rs`／`invalidation_matrix.rs`／`s8_plan_bootstrap.rs`／`s9_skill_pinning.rs`／`c1_authority_evolution.rs`／`workflow_schema.rs`／`c3_next_step_truth.rs` | 只追加測試，不改既有期望 | WP6／WP7 | — |
| 9 | `workflow.rs`／workflow fixture | **不改**（identity hex 不變） | — | — |

### 13.3 M3 消費者契約（M2 只定型別與規則；實作在 M3）
- **#1302 量測契約**（B9）：wrapper 計算 `JobResultBinding.actual_build` 的來源必須是「實際被載入執行的產物所在 tree」：先解析執行物位置（例如 Python 以 `import <pkg>; <pkg>.__file__`、二進位以 `realpath` 的可執行檔），位置不在 job 的 worktree 內 → `actual_build = None`（fail-closed，Core 判 `BindingMismatch::BuildId`）；在 worktree 內 → 對該 worktree `HEAD^{tree}` 計算：CurrentCandidate 輸入的 job 以 `BuildId::of_candidate`（tree 為 candidate tree）；**ShipCandidate 輸入的 job，worktree 以 `WorktreeIntent.temp_ref`（`refs/thala/ship/<claim>/<ship_candidate>`，`FormShipCandidate` 以 `commit-tree` 建立的 commit，§2.3）checkout，wrapper 對 `HEAD^{tree}` 計算 `BuildId::of_integration_tree`**——`merge-tree --write-tree` 只產生 tree，沒有 commit 就無法 checkout 成 HEAD，`actual_build` 永遠對不上、integration gate 恆 HistoryOnly（§14 第 9 條）。**禁止**直接以 worktree HEAD tree 代入而不檢查載入位置。對執行「已安裝產物」的 gate，`Gate.required_environment` 必須寫明安裝來源為 worktree（文字為資料，M3 daemon 據此設定環境）。
- **terminal exit**（B8）：wrapper 填 `JobResult.terminal_exit`；gate evidence 的 verdict 由 harvest 依「exit 0 → Pass、否則 Fail」與 gate 輸出契約形成，不讀 payload 的 verdict 欄。
- **worktree**：daemon 以 `worktree_intent_for` 取得 intent，寫 `intended` → `git worktree add` → `created`；刪除前以 store 查 `worktree_cleanup` 條件事實；`deleted` 事件與 `deleted_seq` 同交易；交易邊界：「CreateCandidateRef 結果寫回 SQLite」先於「deleted 事件」（trigger 強制，L2842）。
- **gate bootstrap**：daemon 在 target base commit 讀 repo gate 定義（檔名／schema L2763 待定）→ `GateRecord{source_commit: 該 commit}` → `insert_gate`；不得以 candidate worktree 的定義寫入。
- **Resync 執行**：daemon 呼叫 `GitOperationPort::execute(Resync)`，adapter 回 `ResyncReceipt`；Core 建子代。

### 13.4 引用 §22 的實作選型（本規格不裁決，只標 M2 處置）
| §22 項 | M2 處置 |
|---|---|
| Git 用 CLI／gix／混用（L2755） | CLI（§13.1 第 4 項） |
| gate 實際檔名／schema（L2763） | M2 不定 repo 內檔名；`gates` 表＋`source_commit` 為權威，檔名→表的 bootstrap 屬 M3 |
| build-id 格式（L2789） | `BuildId = Digest::of(("git-tree", tree))`；只定相等比對，不定 binary 格式；量測契約 §13.3；M4 candidate-test image 沿用 |
| worktree branch／暫存 ref 命名與 uniqueness（L2826） | branch `thala/<claim>/<stage>/<attempt>`（`worktree_intent_for`）；`worktrees` partial unique index on path／branch（live）、UNIQUE(job, attempt) |
| cleanup TOCTOU（L2842） | DDL trigger `worktree_events_deleted_requires_preserved`＋domain 條件 (3)＋`s17f_remove_requires_candidate_ref_result_persisted`；實際交易邊界屬 M3（§13.3） |
| 衝突 hunk 清單取得（L2854） | `merge-tree --write-tree --name-only --messages` 的衝突檔名＋`diff --cc` 區段解析（thala-git） |
| candidate ref 命名／到期掃描／引用查詢（L2856） | 命名 `refs/thala/candidates/<claim>/<candidate>`（DDL CHECK）；掃描週期與 JEV 資料集查詢屬 M3+ |

### 13.5 §13.5 每個 M1 遺留缺口的 M2 決定（完整表）
| ID | 決定 | 落點／測試 |
|---|---|---|
| wp9-gap-01 | `DecisionKind::CandidateSelected`（經 `Question::SelectCandidate`）；store 寫 selection edge；`Candidates.selected` 取最新 decision | §4.3、§5.4、§6.4；`s5_4_*` |
| wp9-gap-02 | `EvidenceSubject::CandidatePair`（left<right）＋`EvidenceVerdict::Preferred`；`Comparisons.done` 規則 | §4.3、§6.9；`s5_5_*` |
| wp9-gap-03／wp11-gap-09 | `ClaimFacts.evidence_seq` 由 store 填；Evidence wire 不變 | §4.5、§6.3；`evidence_seq_filled_from_created_seq` |
| wp9-gap-04／wp11-gap-07／wp11-gap-03 | `claims.child_name`＋`ChildClaimAuthorized.name`；child summary 為 store 推導，testkit 寫完整 child rows | §4.3、§5.1；`children_resolved_by_child_name` |
| wp9-gap-05 | 不處理（M3） | §1.4 |
| wp9-gap-06 | `workflow_progress_with_trace` 新函式；兩參數版保留 facts-only | §6.9 |
| wp9-gap-07 | canonical：Stage.id == ProducerRole.name；`ProducerWithoutStage` | §4.2、§7.1；`s8_producer_without_stage_rejected` |
| wp11-gap-01 | `gates` 表（含 `source_commit`）；`Gate` 增兩欄；`GateRecord`；identity 不變 | §4.2、§5.2；`assemble_gates_reads_all_gate_rows_not_synthesized` |
| wp11-gap-02 | 不支援無內容 watermark → InvalidData | §5.4；`watermark_above_content_is_invalid_data` |
| wp11-gap-04 | 已關閉（M1） | — |
| wp11-gap-05 | `workspace_capacity` 由 worktrees 推導；其餘欄位來源如 M1 | §5.4；`workspace_capacity_from_worktrees` |
| wp11-gap-06 | edge 由 store 於 insert 機械推導五種 kind | §5.4；`insert_candidate_writes_edges_mechanically` |
| wp11-gap-08 | `ready_seq` 由 store `next_seq` 發號 | §5.4；`claim_ready_seq_allocated_by_store` |
| wp11-gap-10 | bulk writer 移 testkit `fixture_writer.rs` | §2.3、§11.5 |
| wp11-gap-11 | 空字串＝不可得 → `Unknown` | §6.1 |
| wp12-gap-01 | `load_skill_list_by_digest` | §5.4、§7.5；`skill_list_history_readable_after_new_scan` |
| wp12-gap-02 | 維持 constraints.rs 為證據 | §11 C |
| wp15-gap-01 | thala-git `parents()` 完整；shallow → None；多 commit Rebase 不支援 | §2.3、§11 D；`git_parents_shallow_returns_none` |
| wp15-gap-02 | 不做 | §1.4 |
| m3-todo-01（wp4-dev-03） | `#[doc(hidden)]` fixture 入口 `insert_evidence_pending`／`accept_evidence_g1_at_seq`／`insert_evidence_fixture_accepted`（m2-adv-03 新增）／`advance_sequence_to`／`insert_snapshot_without_sequence_advance` 改為 `cfg(feature = "fixtures")` gate 並列入 M3 規格；加 grep lint：production 程式（非 fixture_writer 與測試）不得呼叫這些入口（`accept_evidence_g1_at_seq` 繞過 domain `evidence_admissible`，只靠 0003 trigger）。 | M3；§13.8 wp4-dev-03 |
| m3-todo-02（wp5-dev-07） | facts-only 推導（`git == None`）不驗 gate 來源；production 推導路必帶 git，M3 須確認所有 daemon 推導入口皆帶 git（§7.3 的 gate 來源防線才成立）。 | M3；§7.3、§13.8 wp5-dev-07 |
| m3-todo-03（wp5-dev-13 殘餘） | 同一 stage 同時有名稱宣告與無關的明確 digest pin，且該 pin 被移除時會被靜默退休；精確判定需採信當下清單（`plan.skill_list_digest` 回查），於 store 載入 facts 時附帶。 | M3；§6.6、§13.8 wp5-dev-13 |
| m3-todo-04（wp6-dev-03） | 對齊 `development.json` review stage 的 evidence `required_surfaces` 與 testkit `development_m2` 預設（M2 以 fixture 層覆寫 `make_review_evidence_base_independent`；M1 承襲的含 Base 預設不改）。 | M3；§13.8 wp6-dev-03 |
| m3-todo-05（wp6-dev-04） | harvest verdict 形成（exit 0 → Pass、否則 Fail，不讀 payload verdict）的測試，即 §9.2 (2‴) `c4_379_payload_verdict_is_not_evidence_verdict` 的 harvest 半邊；M2 只驗 admission。 | M3；§13.3、§13.8 wp6-dev-04 |
| m3-todo-06（m2-adv-21） | `GitOperationIntent::RecycleCandidateRef` 帶 candidate；store 對 recycle_candidate_ref 操作要求 candidate_id 且對得上未回收的 candidate_refs 列；adapter 已以 candidate 命名。 | M3；§13.8 m2-adv-21 |
| m3-todo-07（m2-adv-08／24） | Resync／Archive 產物由 adapter 在同一操作內保存 candidate ref（receipt 帶 ref）；`resolution_diff_checked` 在推導層的 Err 分支補單元測試。 | M3；§13.8 m2-adv-08、m2-adv-24 |

### 13.6 對 M1 規格文字的對齊需求（不由本工作流修改；請編排者處理）
- m1-spec §11 B L1741 對 C7-A 的文字仍寫 `SurfaceChanged(IntegrationTree)`，與 §13.4 裁決（SubjectMismatch 優先）不符（B16）。
- m1-spec §2.4 L213／§11 L1795 寫 CI `PROPTEST_CASES=512`，repo `tests.yml` 未落地；本規格由 WP0 補（G9），M1 文字不需改。
- m1-spec §1.3 L76「Git ADR 留 M2」：由本規格 §13.1 第 4 項承接。

### 13.7 實作風險
- `thala-git` 子程序在 windows-latest 的路徑／行尾：`RepoFixture` 以 bytes 寫檔、`LC_ALL=C`、`core.autocrlf` 顯式設定；pinned hex 若兩平台不同即為真實漂移（這正是出關條件要抓的）。Git for Windows 版本未實測；WP0 的版本檢查步驟會先暴露。
- 四張表重建的 trigger／index 名稱漂移：WP2 必須以 `schema::TRIGGERS` 等式與 `v1_database_migrates_to_v2_preserving_rows` 擋；重建 SQL 自 `0001_init.sql` 對應段落複製並只改 CHECK／新欄。
- `evidence_requires_applied_gate_result` 迫使所有 accepted gate evidence 有結果列：故放在 0003 並與 fixture writer、M1 store 測試 seed 修補同包（WP4，§5.5、§13.2 第 4 項）；WP2 落地 0002 時無此 trigger，M1 both-path 測試不受影響。
- 0002 語句順序（§5.3）若被 WP2 重排——例如把 §5.2 新表與跨表 trigger 放在重建之前——`ALTER TABLE … RENAME` 必在 `legacy_alter_table=0` 下失敗；`migration_0002_statement_order_passes_rename_test` 與 seed 含 decisions 列的 `v1_database_migrates_to_v2_preserving_rows` 是擋此事的兩道測試，WP2 不得以 `legacy_alter_table=ON` 繞過。
- `facts.gates` 含未 pin 的列後，任何新寫的「以 gate id 查 facts.gates」程式碼都會重現 §6.3-6 的分類漂移；`s8_m2_gate_classification_uses_pinned_revision_only` 以打亂順序的斷言擋住，WP5 以後新增查表一律經 `plan.gate_pins`。
- Blob candidate 的 entry digest 依賴 `git hash-object --path` 的 clean filter：`.gitattributes` 改變會改變 `content_hash`，屬預期（內容規範化規則變了）；M2 fixture 的 `.gitattributes` 固定（§2.3 fixture.rs）。
- `Stage.required_skill_names` 的 `skip_serializing_if` 讓 contract_digest 在空集合時不變；非空時 digest 改變屬預期（新 stage）。
- `InputManifest.expected_build` 以 `skip_serializing_if` 保 `None` 時 digest 不變；M2 對 CurrentCandidate／ShipCandidate 輸入 stage 的 manifest 必為 Some，digest 改變屬預期；WP1 以 grep 確認 M1 測試無寫死 manifest digest 字面值（已初查 `v4_binding.rs` 無 64 hex）。
- `Gate.implementation_paths` 的前綴比對是路徑字串語意；Windows 路徑分隔一律由 adapter 正規化為 `/`，domain 不做正規化（`Gate::validate` 拒 `\`）。
- `AcceptanceRecord.by_job: Option<JobRef>`：M1 程式讀 `.by_job` 為 `JobRef` 的呼叫點（7 處）需改 `Option`；條件 (3)、`candidate_edges(chain_input)`、worktree trigger 皆以 `accepted_job_id` 為鍵，Resync 子代（`by_operation`）不參與這些 join，屬預期。
- `Question::SelectCandidate`／`ApproveGateChange` 是新的 Ask 路徑；§7.2 完整性 property 的具名情境集合需加入對應情境，否則 `NoLegalPath` 反向斷言覆蓋不到（WP5 驗收）。
- naming lint 雙規格抽取：m1-spec 與 m2-spec 若對同一型別都有 code block（如 `Gate`），聯集去重即可；宣告不一致（欄位不同）lint 不會發現——以 §4 註明「M1 既有 struct；M2 新增欄」為人工對齊點。

### 13.8 工作包回報的規格偏差
（WP9 填寫；格式沿 m1-spec §13.4。編排者裁決隨時追加。）

| ID | 偏差／缺口 | 處置（編排者裁決） |
|---|---|---|
| wp4-dev-01（2026-10-09） | §5.4 原寫 Archive 子代的 `work_diff` 由 store「重新計算」，但 store 沒有 git、`GitOperationResult::Succeeded` 也沒有欄位帶回新 tree／work_diff；WP4 四輪只能寫 explicit error | 比照 Resync：新增 `ArchiveReceipt`（與 `ResyncReceipt` 同形）與 `Succeeded.archive: Option<ArchiveReceipt>`（`#[serde(default, skip_serializing_if)]`），由 adapter／SimGit 算好帶回；§4.5、§4.X、§5.4、§2.3 已改。所有 `Succeeded` 構造點只加 `archive: None`；thala-git 對 Archive 仍回 `m2-not-implemented`。由 WP4 第 5 輪一併落地（domain／thala-git 的構造點修補授權給該輪）。 |
| wp4-dev-02（2026-10-09） | §2.3 要 `insert_claim_facts` 薄轉呼叫到 testkit，但 store 不能依賴 testkit | 改為 fail-closed 空殼（永遠 `InvalidData`、訊息指向 testkit writer）；§2.3 已改。 |
| wp4-dev-03（2026-10-09） | fixture_writer 為保留歷史 `created_seq` 需要 store 的 `#[doc(hidden)]` 入口 `insert_evidence_pending`／`accept_evidence_g1_at_seq`／`advance_sequence_to`／`insert_snapshot_without_sequence_advance`，規格未列；其中 `accept_evidence_g1_at_seq` 繞過 domain `evidence_admissible`、只靠 0003 trigger | 接受為 M2 fixture 入口（只有 fixture_writer 呼叫）；M3 改為 `cfg(feature = "fixtures")` gate 並列入 M3 規格；production 程式不得呼叫（grep lint 由 WP9 記為 M3 待辦）。 |
| wp5-dev-01（2026-10-09） | §6.5 條件 (b) 原文「尚未 Satisfied 的 criterion」與 §9.1 `c2_1311_target_advance_reruns_only_base_gates`（S0 全綠、tip 前進 → Resync）矛盾；WP5 r3／r4 以刪測試、抽走 evidence 迴避 | §9.1 fixture 為準：(b) 改為「存在 Base 敏感的 gate criterion 即算需重跑，不論目前是否 Satisfied」；§6.5 已改。WP5 第 5 輪補 S0 全綠正向測試並移除迴避。 |
| wp5-dev-02（2026-10-09） | `evidence_order` 在 `evidence_seq` 有值與缺項混用時比較尺度不一致 | 全有或全無：任一缺項 → 整組退回 M1 推定鏈；§6.3 已改。**補述**：testkit both-paths 入口的 pure 路必須帶 store 發號的 `evidence_seq`（store 是 seq 權威），否則 pure 走推定鏈、stored 走 seq，「最新 verdict」分歧（`workflow_progress_uses_the_latest_criterion_verdict` 曾因此紅）；`assert_both_paths_inner` 已把 DB 的 created_seq 回填到 expected facts。 |
| wp5-dev-03（2026-10-09） | WP5 把 `model_independent_for_facts` 在 builder job 缺失時改成 fail-open（Imported／ChildOutput 在要求獨立時放行任意 reviewer，且與 `review_is_independent` 不一致 → 派工放行、評估永不 Satisfied 的 livelock） | 不是偏差而是回歸：維持 M1 fail-closed（builder 缺失且要求獨立 → 不獨立）；§6.3-4／§6.4 的修補範圔只有 `candidate_builder_job` **加上** Archive 子代沿 parent（Resync／ConflictResolution 的既有追溯保留）。WP5 第 5 輪曾過度收緊——沒有 candidate／source 不在 facts 時也回 false，讓新 claim 的 reviewer 階段全部 NoEligibleAgentModel（store facts_assembly 三條紅）；編排者還原為 M1 語意（這兩種情況回 true，獨立性在有 candidate 時才比對）。 |
| wp5-dev-04（2026-10-09） | §7.2 完整性 property 的具名情境集合實際位於 `crates/thala-testkit/src/builders.rs`，§12 WP5 的 allowFrozen 寫成 domain tests | WP5 可對 builders.rs 的具名情境集合**只追加**（SelectCandidate／ApproveGateChange／Resync／comparison／已選擇後）；不得改既有 fixture 輸入。 |
| wp5-dev-05（2026-10-09） | M1 的 git-aware 測試（c7_merge_queue 10 條、v8、s7_4、invalidation_matrix row 09）在 WP5 落地 GateSourceNotOnTarget 後全紅：testkit `build()` 預設 `gate_sources = builder 佔位 tip "T0"`，而這些 M1 fixture 事後把 `merge_queue.current_tip`／候選換成 SimGit 建立的 commit，"T0" 不在 SimGit 歷史 → PlanInvalid。WP5 已用滿 8 輪 | 規則不變（gate 來源必須在 target 歷史）。修 fixture 接線而非 M1 測試：兩個機制：(1) 有外部 SimGit 時，testkit 的 both-paths 入口（`assert_both_paths_with_git` 等）在推導前把「SimGit 不認識（`tree_of` 回 None）的佔位 gate source」正規化為 SimGit 當前 tip（SimGit 認識的 commit 一律不動，C4 的 candidate-tree 來源反例不受影響）；`tests/common/mod.rs` 的 `fixture()`／`assert_paths` 同步對齊。(2) 沒有外部 git 時，testkit 的 FactsGit（tip＝`merge_queue.current_tip`）把 facts 記錄的 gate 來源與 Git candidate 的 base 視為 target 歷史（production 不變式：兩者都在 target 上），`contains` 據此回答，facts 不改。store 路與 facts 路一致；M1 測試檔的期望與輸入不動。另：`check_definitions` 的 on_target 在 git 可用時只信 live history（WP15 live tip 權威）；facts-only 見 wp5-dev-07。 |
| wp5-dev-06（2026-10-09） | §6.2「previous 取前一個 PlanAdopted 的 plan」：ClaimFacts 只有現行 plan，沒有前版 pins，domain 推導無法取得 previous | domain 的 `check_definitions` 傳 `previous = None`（相對前一版的 GatePinDowngradeUnflagged 由 store `adopt_plan` 在採信時以兩個 revision 驗，WP4 已落地）；domain 只驗 ship_required gate 的最大 revision。§6.2 文字由 WP9 對齊。 |
| wp5-dev-07（2026-10-09） | gate 來源檢查在 facts-only 推導（`git == None`，只有測試與投影會走）下沒有歷史權威：若 fail-closed，任何 tip 前進後的 M1 no-git fixture（c7 的 b_after_a 等）都會 PlanInvalid；若以 facts 自證（current_tip／候選 base／成功操作 target），又是弱證據 | gate 來源檢查定為 **git-backed**：有 git 時以 `history.contains` 判定（不含 → GateSourceNotOnTarget）；`git == None` 時不驗來源（production daemon 必帶 git，M3 契約）。`facts_prove_target_history` 刪除；單元測試 `gate_source_check_is_git_backed_facts_only_skips_and_history_rejects_foreign_source`。編排者直接落地（WP5 第 12 輪起由編排者接手核心修正）。 |
| wp5-dev-08（2026-10-09） | 編排者先前依 reviewer finding 要求「未授權 Resync → Blocked{AuthorizationInsufficient(Resync)} 必須可達」，與 §6.5 條件 (d)（授權含 Resync 是**產生** Resync 的前置）矛盾：M1 c7／v8 fixture 的授權本來就沒有 Resync，tip 前進後被 Blocked 擋住 FormShipCandidate／integration 重派（c7×4、derive_uses_live_tip 紅） | 以 §6.5(d) 為準：授權不含 Resync → `resync_required` 回 None、不產生 Resync，走 M1 既有路徑（ship candidate 在新 tip 重建、integration 重跑、review 依 surface 沿用）；§6.6 的 `AuthorizationInsufficient(Resync)` 只在 Resync intent 已產生後授權同輪收緊時才可達。testkit 預設授權**不**加 Resync（M1 fixture 依賴），§6.5(d) 的「testkit T0 授權加入」改為由需要 Resync 的 fixture（WP6 c2_1311 等）各自加入。編排者直接落地。 |
| wp5-dev-09（2026-10-09） | M1 c7 `add_repaired_candidate` 把修補後的 unit gate／review evidence 的 origin 寫成 **builder** job（M1 fixture 便宜行事）；M2 §4.3／§9.2 的 `evidence_admissible` 對有結果列的 accepted evidence要求 origin 非 Builder（C4：builder 不能產出驗證 evidence），fixture writer 又會為 evidence origin 補結果列 → 兩路都判 NotAccepted，修補後的 claim 無法重新排隊 | 這是 fixture 違反新不變式，不是期望錯：helper 補一個 reviewer job（persona Reviewer、review stage、Terminal collected）作為兩筆 evidence 的 origin；測試期望（repair → ClaimReady 重新排隊）不變。其他 M1 fixture 全綠，無同類問題。「不改 M1 fixture 輸入」的例外條件：僅限 fixture 違反 M2 新增不變式且期望不變時，由編排者裁決、逐案記錄。 |
| wp5-dev-10（2026-10-10） | M1 testkit 測試 `workflow_progress_uses_the_latest_criterion_verdict` 把同一 origin／subject 的 AC-1 evidence 複製一筆 `ac1-fail`（Fail）推入 facts，期望 AC-1 仍 `Satisfied{ev-unit-1}`——這是 M1 推定鏈以 EvidenceId 字典序做 tie-break 的產物；M2 §6.3-1（wp9-gap-03／wp11-gap-09）改以 store 發號的 `created_seq` 為序，後推入的 `ac1-fail` 才是最新 → AC-1 Failed | M2 規格明文取代 M1 的推定鏈，屬規格裁決而非回歸：該測試期望改為 `Failed{ac1-fail}`、投影 satisfied 數隨之減一（輸入不動，名稱語意「最新 verdict」反而更準）。「不改 M1 期望」的第二個例外（第一個是 wp5-dev-09），逐案記錄。 |
| wp5-dev-11（2026-10-10） | §6.2 明文「七個新錯誤都歸 PlanInvalid → 派 planner」（m1-spec §13.4 既有規則），但 M1 `find_producers` 只在 PlanMissing／PlanStale／SpecStale 派 planner，PlanInvalid 停在 `Blocked{DefinitionUnresolved}`；WP5 未補，WP6（`c4_gate_definition_from_candidate_tree_rejected`）與 WP7（row 21）同時撞到，WP7 builder 已在 worktree 加一行修補 | 成立，編排者追認並改在 feature 分支落地：`find_producers_inner` 的 planner 派工條件加入 `DefinitionProblem::PlanInvalid`（plan 沒有 planner stage 時由 `planner_stage` 以 bootstrap stage 補，與 M1 PlanMissing 同路）；單元測試 `plan_invalid_dispatches_planner_instead_of_blocking`。WP6／WP7 的具名測試須斷言 `ReadyJob{stage: planner}` 且無 `Blocked{DefinitionUnresolved}`。 |
| wp5-dev-12（2026-10-10） | §7.5(a) 說清單更新後 digest 漂移「不是錯誤，新 job 用新 digest」，但 `validate_plan_against_gates` 對 `resolve_required_skills(..) ∖ stage.required_skill_digests` 一律回 `RequiredSkillUnresolved`，而 §6.2 每 tick 用最新清單重驗舊 plan → skill 一更新舊 plan 就 PlanInvalid（astra WP7 r7 發現；與 §6.6「聯集」讀法衝突） | 成立：drift 檢查只在 `plan.skill_list_digest == skills.list_digest()`（採信當下那份清單；store `adopt_plan` 走這條）才執行；名稱解析失敗（缺名／Invalid）仍一律 `RequiredSkillUnresolved`。launch manifest 依 §6.6 取聯集（舊 digest ∪ 新解析），`input_manifest_covers_stage` 同源（聯集中的舊 digest 退休規則見 wp5-dev-13）。§7.5(a) 文字已對齊；單元測試 `required_skill_digest_drift_is_not_a_plan_error_after_list_update`；WP7 補具名情境 `s9_skill_update_keeps_old_plan_valid_and_new_job_uses_new_digest`。 |
| wp6-dev-01（2026-10-10） | §9.1 `c2_501_reviewer_launch_failure_causes_zero_churn` 要求 review job `Failed(ExecutorConfig)` 後下一步 `ReadyJob{stage: review}`（Retry／Reassign）而非 Blocked；M1 `FailureClass::recovery()`（m1-spec L561）把 Auth／Sandbox／ExecutorConfig 對到 Blocked（doctor），M1 測試 `failure_class_recovery_table_has_sixteen_cases`、`c3_1306_mechanical_failure_not_blocked` 釘死 | 規格列有誤：#501 的要旨是零 churn（契約欄不被 evidence 改寫、不重派、不累積 job／evidence），把設定錯誤反覆重派本身就是 churn。維持 M1 路由；該列期望改為 `Blocked{JobRecoveryBlocked(ExecutorConfig)}` 且五輪推導逐 byte 相同、`facts.jobs.len()`／`evidence.len()`／`diagnostics.len()` 不變；store 版同。§9.1 列文字已改。 |
| wp6-dev-02（2026-10-10） | §9.1 `c2_1356_*` 要求 `ReusableByLineage{via:[S0]}`；M1 `resync_lineage`（ship_candidate.rs）回的是自 source 往上的 Resync 子代路徑 `[S1]`，M1 `p4_approval` 亦釘 `[resync.id]` | 規格筆誤：via 釘為 `[S1]`（Resync 子代）。`LINEAGE_REUSE=false` 分支在 §13.1 第 1 項裁決前不測（常數為 `true`；測試以註解標註翻轉後的期望：`ApprovalNeedsRenewal(SourceCandidateChanged)`＋`AskMainAgent(FinalApproval)`），不以 `include_str!` 解析原始碼讀常數。 |
| wp6-dev-03（2026-10-10） | testkit `development_m2` 預設 review evidence 的 `required_surfaces` 含 Base（M1 承襲），與 §8.3 row 16「review（WorkDiff＋Spec）沿用」不一致：不拿掉 Base，Resync 後 review 依 surface 規則重派，c2_1311「review 不重派」無法成立 | 以 fixture 層覆寫為準（WP6 `make_review_evidence_base_independent`，並保留含 Base 的反例證明不是恆真）；不改 M1 預設 fixture 與 workflow schema。M3 待辦：對齊 development.json review stage 的 evidence surfaces 與 testkit 預設。 |
| wp6-dev-04（2026-10-10） | §9.2 (2‴) `c4_379_payload_verdict_is_not_evidence_verdict` 要驗 harvest 形成的 verdict 不得為 Pass，但 §13.3 把 verdict 形成留給 M3 | M2 只驗 admission（terminal_exit≠0 的 Pass 不可接受、exit 0 可接受）；verdict 形成的測試列 M3 待辦。 |
| wp6-dev-05（2026-10-10） | WP6 動到共用 testkit：`fixture_writer` 寫入順序（accept／CreateCandidateRef／candidate_refs／Resync 結果提前到 ship candidate 與 evidence 之前）、`builders.rs` 新增 `assert_both_paths_with_plan_validation_error`（允許指定預期 PlanValidationError 的負例兩路入口，astra r7 要求）；另追加 §11 未列的 store 測試三條與 `v4_unpinned_build_does_not_claim_runtime_identity` | 追認：寫入順序以 wp7-dev-02 的依賴序版本為準（功能涵蓋 WP6 所需）；`assert_both_paths_with_plan_validation_error` 併入 feature 分支；追加測試保留（只追加於檔尾、不改既有期望）。 |
| wp7-dev-01（2026-10-10） | WP7 在 worktree 改了 domain src（PlanInvalid → 派 planner） | 同 wp5-dev-11，由編排者在 feature 分支落地；WP7 worktree 合併 feature 後不再帶此 diff。 |
| wp7-dev-02（2026-10-10） | §8.3 row 14／15、§9.4 archive 子代與多層 Resync 需要 store 依 receipt 依賴序寫入 candidate（WP4 的 `fixture_writer` 只特判單層 Resync）；WP7 重寫寫入順序（root candidate → candidate ref → Archive／Resync receipt → 子代 → 下一層；寫不出的 lineage 回 `InvalidData`），並在 `builders.rs` 加 `persist_claim_facts_for_test`、`load_skill_list_by_digest_for_test` | 追認為跨包 testkit 基礎設施（由編排者併入 feature 分支，取代 WP6 的版本）；M1 期望不動、全部既有測試綠。 |
| wp7-dev-03（2026-10-10） | §8.3 row 17′「現行 plan 不變」與 §7.4「ship_required gate 的 pin 必須等於最大 revision，首版亦適用」互斥：新 revision ship_required=1 一出現，現行 plan 的舊 pin 立即 `GatePinDowngradeUnflagged` | 採 §7.4（fail-closed）：plan 記錄不可變，但推導立即 PlanInvalid → 派 planner（wp5-dev-11），下一版必須 pin 新 revision；`ship_eligibility` 不自行改用新 revision，仍以現行 pin 取 evidence（測試須同時斷言這半句）。row 17′ 文字已改。 |
| wp7-dev-04（2026-10-10） | §8.3 row 14′「任意 `CandidateOrigin` …兩路」在 store 不可滿足：store 只能由 ArchiveReceipt 重建 Archive 子代，同一 receipt 不能持久化別種 origin | persona／stage 軸在 ArchiveReceipt fixture 上走兩路；origin 標籤軸只在純推導比對（投影含 current source、全部 criterion verdict、diagnostics、running_current）；Resync origin 兩路由 row 16／c2_1311 覆蓋、Git（builder job）origin 由 M1 基線覆蓋；Imported／ChildOutput 依 M1 非 lineage 不入軸。row 14′ 文字已改。 |
| wp7-dev-05（2026-10-10） | Archive 之後 ship gate evidence 的失效判定：§7.2 以 ShipCandidate 為 subject、§9.5 只講 surfaces，builder 問是否因 WorkDiff 失效 | 機械規則（G12）：只看該 evidence 宣告的 `required_surfaces`——ship gate evidence 的 surfaces 是 {IntegrationTree, Base, Spec}，不含 WorkDiff；Archive 改變 tree → 新 ship candidate → `SubjectMismatch`（與 row 16 integration 同路）；Archive 不改 tree（row 15）→ 全部 Applicable。沒有「因 WorkDiff 失效」的分支。 |
| wp3-dev-01（2026-10-10） | §8.1 `touched_paths` 要求 NFC 正規化，WP3 因無 normalization 依賴改成「含 combining mark 即回錯」（fail-closed）；domain `ContentManifest::new` 以 combining-mark 粗判代替 NFC（會誤拒無預組字形的合法 NFC 序列，如 `q̇`） | 編排者補 workspace 依賴 `unicode-normalization`（純函式；domain-deps gate 綠）：adapter 端 `touched_paths`／`blob_manifest_hash` 路徑一律 `.nfc()` 正規化，domain 端以 `unicode_normalization::is_nfc` 驗證；測試 `crates/thala-git/tests/nfc_paths.rs`、`m2_content_manifest_nfc_rule_is_exact`。（WP9 核對狀態：依賴已補入根 `Cargo.toml` 與 thala-domain／thala-git 的 Cargo.toml，NFC 正規化已實作於 b234e19。） |
| wp5-dev-13（2026-10-10） | wp5-dev-12 後，§6.6 的聯集 `stage.required_skill_digests ∪ resolve(names, 最新清單)` 在自然情境（清單更新後舊 digest 不再存在）仍把舊 digest 放進 manifest，`InputManifest::new` 要求每個 digest 都在清單 → `Blocked{RequiredSkillMissing}`，新 job 派不出去；WP7 builder 以「清單保留舊 digest」的 fixture 遮住（Sonnet r1 抓到） | 成立：新增純函式 `stage_required_skill_digests(stage, list)`（job.rs）供 `input_manifest` 與 `input_manifest_covers_stage` 同源使用——名稱以最新清單解析；stage 的 digest 仍在清單者保留；不在清單者在 stage 有名稱宣告時視為被取代而退休，無名稱宣告時保留（明確 pin 消失仍 fail-closed）。殘餘缺口：同一 stage 同時有名稱與「與名稱無關的明確 pin」且該 pin 被移除時會被靜默退休——精確判定需要採信當下的清單（`plan.skill_list_digest` 回查），列 M3 待辦（store 載入 facts 時附帶）。單元測試 `m2_stage_required_skill_digests_retire_superseded_name_resolutions`；WP7 的 `s9_skill_update_keeps_old_plan_valid_and_new_job_uses_new_digest` 必須用自然情境（L2 只有 x→d2）。 |
| m2-adv-01（2026-10-10） | astra 整支分支審查：`evidence_admissible` 只驗 origin 有 Applied／Completed 結果，不驗 evidence 的 subject 是不是 origin job 的輸入——測 A 成功的 job 可替 B 背書（fake-green） | 成立。admission 加第 (6) 條（§4.3）：`Candidate(c)` ⇒ origin `candidate_input == Some(c)`；`ShipCandidate(s)` ⇒ `ship_candidate_input == Some(s)`；`CandidatePair` ⇒ origin `seed_inputs` 的 left／right 等於兩端 `BuildId::of_candidate`；`Spec`／`Plan` ⇒ origin 無 candidate／ship 輸入。新變體 `EvidenceSubjectNotJobInput`；簽名加 `candidates: &[Candidate]`。修正包 m2-adv-admission。 |
| m2-adv-02（2026-10-10） | 獨立 reviewer 計數取 `evidence.provenance` 的自報 model／harness，admission 不驗它等於 origin job；同一 reviewer job 可自報兩個 model 湊滿 N | 成立。admission 加第 (7) 條：provenance 的 `agent_model`、`persona` 必須等於 origin job（`EvidenceProvenanceMismatch`）。store 已接受的 evidence 皆過 admission（m2-adv-03），計數沿用 provenance。修正包 m2-adv-admission。 |
| m2-adv-03（2026-10-10） | store `insert_evidence` 帶 `accepted=true` 時直接寫入，不跑 admission；0003 trigger 只擋 Gate evidence——無結果的 job 可掛一筆已接受的 Reviewer plan review，`validate_plan_review` 因而通過 | 成立。`insert_evidence(accepted=true)` 在同一交易跑與 `accept_evidence` 相同的完整 admission（抽共用 helper）；fixture 專用入口（`insert_evidence_pending`／`accept_evidence_g1_at_seq`）維持 wp4-dev-03 的 M3 cfg gate 待辦。既有 store 測試若插入沒有來源的已接受 evidence，改為補齊 origin job 與 applied 結果（輸入補資料、不改期望；逐檔列於修正包回報）。修正包 m2-adv-admission。 |
| m2-adv-04（2026-10-10） | thala-git `parse_resolution_regions` 只收 `@@` 文字 hunk：衝突修正若另外改 binary、檔案權限、空檔或 rename，額外變更不在 regions，`resolution_within_hunks` 仍通過、沿用 approval；git 失敗被當成空 diff | 成立。resolution diff 中每個檔案區塊都必須有文字 hunk 且不得帶 binary／mode／new／deleted／rename／copy 標記，否則視為超出衝突範圍（不自動沿用）；git 執行失敗回 Err。測試：binary、chmod、空檔、rename 各一反例。修正包 m2-adv-git-hygiene。 |
| m2-adv-05（2026-10-10） | `Gate::validate` 接受 `./scripts/gates.sh`、`a//b`、`a/./b`、NFD 路徑；`gate_self_modification` 直接比字串，而 touched paths 是 canonical（無 `./`、NFC）→ 改 gate 檔可繞過自我修改防線 | 成立。`Gate::validate` 拒絕非 canonical implementation path：`.`／`..`／空區段（目錄前綴的結尾 `/` 除外）、前導 `/`、`\`、非 NFC（`unicode_normalization::is_nfc`）。store `insert_gate` 既有呼叫 validate。修正包 m2-adv-git-hygiene。 |
| m2-adv-06（2026-10-10） | store `insert_candidate_ref` 只驗 created_by 是同 claim 的成功 create_candidate_ref 操作，未綁定該操作保存的是哪個 candidate——保存 A 的操作可替 B 登記 ref，刪除 guard 隨之誤判 B 已保存 | 成立。`GitOperation` additive `candidate: Option<CandidateId>`（`git_operations.candidate_id`，0003 以 ALTER 補欄並把它納入 request 不可變 trigger）；kind=create_candidate_ref 的操作 `candidate`、`expected_source`、`expected_result=ResultTree` 必填（insert trigger）；`insert_candidate_ref` 要求操作的 candidate == record.candidate；若該 candidate 已在 candidates 表，`expected_result` 的 tree 必須等於其 identity tree。`GitOperationIntent::CreateCandidateRef` 改為 `{candidate, source_commit}`（M1 unit 變體改形，M1 相關斷言隨之更新，逐處列報）。修正包 m2-adv-candidate-ref。 |
| m2-adv-07（2026-10-10） | 0002 `worktree_events_deleted_requires_preserved` 對已接受 candidate 仍允許以 `CandidateNotRetained` 代替 ref，且只比 job／attempt；§10.2「ref 或決定」寫法與 §10.3「未接受的產出才寫 CandidateNotRetained」衝突 | 成立，以 §10.3 為準：已接受 candidate 刪 worktree 前必須有其未回收的 candidate ref；`CandidateNotRetained` 只適用沒有 accepted candidate 的 job 產出（插入該決定時，若該 job／attempt 已有 accepted candidate → RAISE）。trigger 於 0003 重建；domain `worktree_condition` 同規則；§4.6、§10.2 文字已改。測試：直接經 store 寫 Deleted 被拒（無 ref、只有 not_retained 決定）。修正包 m2-adv-candidate-ref。 |
| m2-adv-08（2026-10-10） | §10.3 明定「candidate 接受時即產生 CreateCandidateRef」，實作只在 merge 後結案路徑產生；Resync 子代沒有 ref，`commit_of_candidate` 可能找不到 | 成立。第 4 段新增接受時觸發（條件見 §10.3），以附加 action 產出、不取代既有 first action；結案路徑共用新 intent 形狀；依賴工作在 ref 寫回前不阻擋（M2 無 live GC，worktree 刪除另由 m2-adv-07 fail-closed）。Resync／Archive 產物由 adapter 在同一操作內保存 ref 列 M3 待辦。M2 測試若因多一個附加 action 改期望，逐條列報（M1 fixture 的 plan 不含 CreateCandidateRef 則不受影響）。修正包 m2-adv-candidate-ref。 |
| m2-adv-09（2026-10-10） | thala-git `CreateCandidateRef` 以 source commit 的唯一 direct parent 當 base 重算 identity：base B、提交 B→A→C 的多提交 candidate 會得到另一個 candidate 的 ref 名 | 成立，隨 m2-adv-06 解決：adapter 以 `operation.candidate` 命名 ref、以 `expected_result` 的 tree 驗 commit，不再由 parent 推 identity；補多提交 candidate 的保存與 GC 讀回測試。修正包 m2-adv-candidate-ref。 |
| m2-adv-10（2026-10-10） | `RepoFixture` 的 init／config／add／commit 沒清 `GIT_DIR`、`GIT_WORK_TREE`、`GIT_INDEX_FILE`、`GIT_CONFIG_PARAMETERS` 等環境變數；在帶這些變數的環境跑測試會碰到真實 repo | 成立。fixture 與 `GitCli` 共用同一個清除 git 環境的 command 建構函式（清除清單一處定義）；單元測試以 `Command::get_envs` 斷言清單被移除（不改測試行程的全域環境）。修正包 m2-adv-git-hygiene。 |
| m2-adv-11（2026-10-10） | ship eligibility 的 integration evidence「最新一筆」用 `iter().rev().find`（Vec 順序），criterion 評估用 created_seq；同一 facts 換排列，兩邊可能選到不同 verdict，純 facts 與 SQLite 載回結果不同 | 成立。integration eligibility、approval 檢查與 criterion 評估共用同一個 seq 排序 helper（順帶合併 `ship_evidence_order` 與 `evidence_order` 的重複實作）；測試：evidence 向量置換、seq 不變 → 結果相同。修正包 m2-adv-admission。 |
| m2-adv-12（2026-10-10） | 獨立 reviewer：`model_independent_for_stage` 只要該 model 有任何歷史 Pass 就排除，不看後來的 Fail；`reviewer_pass_count` 先濾掉 Fail 再數——A 先 Pass 後 Fail 時投影仍算兩份、重審又無 model 可用 | 成立。依 reviewer identity（`reviewer_evidence_identity` 同鍵）取最新且可採的一筆（seq 序），計數、投影、可派 reviewer 都由這份「最新 verdict」導出：最新為 Pass 才算一份、才排除該 model 重審。測試：A Pass→A Fail、B Pass → 計 1、A 可重審。修正包 m2-adv-admission。 |
| m2-adv-13（2026-10-10） | `running_current` 要求 `job.input.skill_list_digest == plan.skill_list_digest`；wp5-dev-12／13 後清單更新、新 job 用 L2，合法 job 一啟動就被排除 → 不回 AlreadyRunning、同 stage 被重派 | 成立（wp5-dev-12／13 引入）。移除清單 digest 相等條件，running 判定只看 stage contract digest 與 candidate／ship 輸入適用性（M1 row 12：已建立 job 保留 launch 時 digest）。測試：清單更新後啟動的 job 連續兩輪推導皆為 AlreadyRunning、不重派。修正包 m2-adv-admission。 |
| m2-adv-14（2026-10-10） | `work_diff_id_of` 的 diff-tree 未固定輸出設定，repo local config（`core.quotePath`、`diff.algorithm`、`diff.indentHeuristic`、`diff.interhunkcontext` 等）會改 patch 文字 → 同一 tree／base 的 WorkDiffId 不同 | 成立。identity 相關 diff 一律以 `-c` 固定為 git 預設值（`core.quotePath=true`、`diff.algorithm=myers`、`diff.indentHeuristic=true`、`diff.interhunkcontext=0`、`diff.noprefix=false`、`diff.mnemonicPrefix=false`、`diff.relative=false`）並帶 `--no-ext-diff --no-textconv`；預設設定下既有 id 不變。測試：上述 config 改成非預設值時 identity 相同。修正包 m2-adv-git-hygiene。 |
| m2-adv-15（2026-10-10） | testkit fixture writer 把 store 載回的 candidates／git_operations／pending_results 整份覆蓋到 expected，再跑純推導——loader 漏載或錯載時兩路一起用錯值而通過 | 成立。覆蓋前先做語意 round-trip 比對：正規化 store 權威的序號欄（accepted.seq、result_seq、requested_seq、completed_seq）後，載回值必須等於輸入；唯一允許的差異是 store 依成功 receipt 物化的 Resync／Archive 子代。比對函式有單元測試（刻意刪一筆 result → 回報不符）。修正包 m2-adv-admission。 |
| m2-adv-16（2026-10-10） | §10.2 指定刪除四條件的事實由 store facts 組出，實作只有吃四個布林的 `worktree_cleanup`，沒有組裝；測試多為手填布林 | 成立。新增純函式 `worktree_condition(facts, record)`（§4.6）：(1) liveness Impossible；(2) job terminal 已收取；(3) 依 m2-adv-07；(4) 無 current job 的 candidate／ship 輸入（含 ship 的 source）與 child ChildOutput 指向該 job 產出。store 測試以真實 jobs／candidate_refs／decisions／children 列驅動 `load_claim_facts → worktree_condition → worktree_cleanup` 端到端。實際 `git worktree remove` 仍屬 M3。修正包 m2-adv-candidate-ref。 |
| m2-adv-review（2026-10-10） | astra 另列四項規格層議題：明確 skill pin 靜默退休（wp5-dev-13）、CandidateNotRetained 範圍、lineage 泛化（§13.1 第 1 項）、facts-only 不驗 gate 來源（wp5-dev-07） | 第二項由 m2-adv-07 解決；其餘三項維持既有裁決並列 owner 複核：skill pin 退休與 facts-only 來源驗證已列 M3 待辦（m3-todo）；lineage 泛化屬 §13.1 暫定裁決。 |
| m2-adv-17（2026-10-10） | m2-adv-12 實作暴露三個語意缺口：(a) 他組 reviewer 最新為 Fail 時 criterion 是否仍可 Satisfied（builder 選「只數 Pass」，把 WP5 測試 `later_independent_review_failure_overrides_earlier_cross_validation_passes` 由 Failed 翻成 Satisfied，fail-open）；(b) 跨 identity 選代表 evidence 退化為 identity 字典序；(c) 投影與可派 reviewer 未共用 criterion 判定的可採範圍與 criterion 範圍（其他 criterion 的 Pass 會封鎖重審；admission 已否決的 pending evidence 仍被計入） | 裁決（fail-closed，三處共用同一個 helper）：每個 Review criterion 先取可採 reviewer evidence（與 criterion 評估同一過濾：accepted、未被本輪 pending result 的 admission 否決、非 HistoryOnly、applicability Applicable，含 lineage），範圍限 `evidence.criteria ∋ 該 criterion`；整組依 wp5-dev-02 一次決定是否用 seq；每個 identity 取最新一筆。criterion：任一 identity 最新為 Fail → Failed（代表 evidence 取「最新為 Fail」者中排序最新的一筆，跨組一律用共同排序的 max）；否則最新為 Pass 的 identity 數 ≥ N → Satisfied（代表取其中最新的 Pass）；否則 Missing。WP5 測試期望維持 Failed，不翻轉。可派 reviewer：model M 對該 stage 負責的某個未滿足 criterion，其最新 verdict 不是 Pass → 可派。投影 `Reviews.satisfied` = 各 Review criterion「最新為 Pass 的 identity 數」的最小值（無 Review criterion → 0）。測試：A Pass→A Fail、B Pass（N=1）→ Failed、投影 1、A 可重派；astra r2 三反例（兩 reviewer Fail 帶 Repair／SpecIssue 且 seq 與 identity 排序相反、admission 否決的 Pass 不計、他 criterion 的 Pass 不封鎖重審），並置換 evidence 向量驗證不變。 |
| m2-adv-18（2026-10-10） | §4.3(6) 字面 `Candidate(c) ⇒ candidate_input == Some(c)` 會讓 §6.4(2) 的 selector evidence（`StageInput::Spec`＋`seed_inputs` 以 candidate id → BuildId）永遠被拒 | 補上第二條路徑：selector stage 的 `seed_inputs[c.id] == BuildId::of_candidate(c.identity)` 亦成立（精確 id→BuildId 比對；不在 seed 或 digest 不符 → Err）；§4.3 文字已補。新 fixture 入口 `insert_evidence_fixture_accepted` 列入 m3-todo-01。 |
| m2-adv-19（2026-10-10） | 修正包 m2-adv-candidate-ref 為 `worktree_condition` 條件 (4) 新增 `ClaimFacts.cleanup_candidate_references: BTreeSet<CandidateId>`（`#[serde(default)]`，store 載入其他 claim 引用本 claim candidate 的 id，只供 worktree 清理用） | 追認：additive、預設空集合，不改既有 wire；跨 claim 引用只能由 store 載入，純 facts fixture 自行填。 |
| m2-adv-20（2026-10-10） | 接受時觸發的 CreateCandidateRef：當它是唯一可排程的 action 時，推導不再合成 `Blocked{NoLegalPath}`，CreateCandidateRef 成為 first action（被移除 producer 的 Blocked 仍排在它之前） | 追認：有合法 action 時合成 NoLegalPath 本身不正確；「不取代既有 first action」指既有、真實的 action。ref 寫回後下一輪若無其他 action，NoLegalPath 照常出現。 |
| m2-adv-21（2026-10-10） | thala-git `RecycleCandidateRef` 改以 `operation.candidate` 命名 ref，但 `GitOperationIntent::RecycleCandidateRef` 仍是 unit 變體、store 未要求 recycle 操作帶 candidate_id | M2 不執行 live recycle；列 m3-todo-06：intent 帶 candidate、store insert trigger 要求 recycle_candidate_ref 的 candidate_id 與既有 candidate_refs 列相符。 |
| m2-adv-22（2026-10-10） | 0003 `git_operations_create_candidate_ref_requires_identity` 比 §13.8 m2-adv-06 更嚴：candidate 必須已在 candidates 表（同 claim、Git 種類）且 tree 相符，否則拒絕 | 追認（fail-closed）：替不存在的 candidate 建 ref 沒有意義。 |
| m2-adv-23（2026-10-10） | 修正包 m2-adv-admission 把本輪 pending result 的 admission 排除範圍放寬為「origin 有任何 HistoryOnly 結果」（原只看 AgentModel／BuildId），並取消「JobId 孤兒結果保留既有已接受 evidence」的豁免（origin job 不在 facts → 不可採） | 追認（fail-closed，與 m2-adv-17「非 HistoryOnly」一致）；§6.1 對帳段以本列為準。`c3_rereview_then_new_pass_satisfies_the_same_subject` 補 origin job 屬輸入補齊，期望不變。 |
| m2-adv-24（2026-10-10） | m2-adv-18 的 selector 路徑只比對 `seed_inputs[c.id] == BuildId`，未檢查 origin 是否為 selector stage；git-hygiene 包為 m2-adv-04 新增 `GitHistoryPort::resolution_diff_checked`（有預設實作）並讓衝突修正審批在 Err 時改走 Ask(FinalApproval)，該 Err 分支只有 adapter 層測試 | 追認：seed 為精確 id→BuildId 比對，繞過風險低；harvest 形成 evidence 時以 stage 契約把關（M3）。resolution_diff_checked 的推導層 Err 分支測試列 m3-todo-07。 |
| m2-adv-25（2026-10-10） | astra 增量審查（第 2 輪）：0003 被改寫，user_version=3 的既有資料庫不會取得 candidate_id 與新 guard | 不採納：0002／0003 只在未合併的 feature/m2-core，沒有任何已部署或本機使用中的資料庫（CLI／daemon 自 M3 起）；M2 合併進 main 後 0001～0003 即凍結，之後的 schema 變更一律新增 migration（M3 為 0004）。 |
| m2-adv-26（2026-10-10） | m2-adv-18 的 selector seed 替代路徑沒有限制 producer，selector job 可替 seed 中的 candidate 提交 Gate Pass | 成立：seed 替代路徑只適用 Reviewer producer、且 origin 的 candidate_input 與 ship_candidate_input 皆為 None；Gate evidence 一律走直接 candidate／ship 輸入綁定。補「selector job 偽造 Gate Pass」的 store production 負例。 |
| m2-adv-27（2026-10-10） | ship eligibility、`latest_integration_evidence_passes`、`latest_ship_gate_evidence` 未排除本輪 admission 已否決或 HistoryOnly 的 evidence；同一 facts 下 criterion 拒絕、ShipBinding 卻成立 | 成立：ship eligibility 與 approval 檢查共用 criterion 評估的可採過濾（本輪 pending result admission 否決集合＋HistoryOnly），再做 seq 排序；含未映射 criterion 的 ship_required gate。補 criterion 與 ShipBinding 判定一致的負例。 |
| m2-adv-28（2026-10-10） | resolution diff 只帶 `--no-ext-diff`，repo 的 textconv driver 可把差異轉成相同輸出，空 patch 被判 WithinHunks | 成立：resolution diff 帶 `--no-textconv`，並以 `-c` 固定解析依賴的 diff 設定——與 m2-adv-14 相同，唯一例外是 `core.quotePath=false`（resolution diff 要解析路徑並與衝突 hunk 的路徑比對，與 touched_paths 一致；work_diff 只取 patch-id 故固定為預設 true）；補 textconv 隱藏額外修改的真 git 負例。 |
| m2-adv-29（2026-10-10） | `worktree_condition` 只以 `CandidateOrigin::JobOutput` 認產物，ConflictResolution candidate（產出 job 記在 accepted.by_job）被當成無產出，domain 放行而 store trigger 拒絕 | 成立：已接受產物以 `accepted.by_job == record 的 job／attempt` 識別（不論 origin）；未接受產物仍以 JobOutput 來源檢查。補 ConflictResolution 的 SQLite 載回→worktree_condition→cleanup 測試（無 ref、仍被引用各一）。 |
| m2-adv-30（2026-10-10） | Builder job 沒有任何 candidate 列時，`worktree_condition` 視為「無產出」令 output_preserved=true；§10.3 未接受的 commit 可能尚未形成 candidate | 成立（fail-closed）：Builder persona 的 worktree，output_preserved 只在「有已接受 candidate 且其 ref 未回收」或「有該 job／attempt 的 CandidateNotRetained 決定」時為真，不再有「無 candidate 列＝無產出」的捷徑；非 Builder（唯讀）維持 true。M3 Core 對無產出的 builder 以 worktree HEAD（等於 base 即表示無新 commit）寫 CandidateNotRetained。補無 candidate、無決定時必須保留的端到端反例。 |
| m2-adv-31（2026-10-10） | 推導遇 Close producer 立即回 Close，會吞掉同輪附加的其他 accepted candidate 的 CreateCandidateRef；結案後不再推導 | 成立：仍有必要的 candidate ref 保存工作時先回 Continue（含這些保存 action），保存完成後才允許 Close。補「ship source 已保存、另一個 accepted candidate 未保存」的結案測試。 |
| m2-adv-32（2026-10-10） | 接受時觸發的 ref action 依 `facts.candidates` 向量順序輸出，多個 candidate 時反轉向量會反轉 actions，破壞排列不變性；fixture writer 的語意 round-trip 只從載回側移除合法子代，沒反向要求成功 receipt 的子代存在 | 成立：附加的 ref producers 以 candidate id 排序；round-trip 比對由輸入 operations／receipt 獨立建出預期子代集合並要求載回側存在。補多 candidate 置換後 derive_next_step 序列化相同、刪掉隱含 Archive／Resync 子代必須失敗的 mutation 測試。 |
| m2-adv-33（2026-10-10） | astra 增量審查（第 3 輪）：m2-adv-27 的共用可採過濾漏了 DerivedApproval——`derived_approval_is_valid` 直接取 reviewer evidence，只看 subject、Pass、applicability；`conflict_resolution_candidate_is_approved` 與推導挑選衝突修正 reviewer evidence 也一樣（後者只排除 AgentModel／BuildId 兩種 HistoryOnly、不看 accepted） | 成立，編排者直接修：`derived_approval_is_valid` 加 `inadmissible_evidence` 參數，要求 reviewer evidence 不在本輪否決集合（未接受者由 evidence_applicability 的 NotAccepted 排除；HistoryOnly／孤兒結果的 origin 必在否決集合內，故不另設條件）；`latest_approval` 傳既有集合、`conflict_resolution_candidate_is_approved` 以 `pending_evidence_admission_denials` 計算；推導的衝突修正 reviewer 選取改為不在否決集合（取代原本只排除 AgentModel／BuildId 兩種 HistoryOnly 的條件，與 m2-adv-23 一致）。測試 `m2_adv_33_derived_approval_rejects_reviewer_evidence_denied_this_round`（正例、未接受、runtime instance 不符的 HistoryOnly、subject 不是 job 輸入，同時檢查 DerivedApproval、衝突修正核准與 ShipBinding）、`p4_approval.rs::m2_adv_33_derivation_requires_admissible_reviewer_evidence_for_derived_approval`（推導層；否決集合條件經變異測試確認）。 |
| m2-adv-34（2026-10-10） | astra 增量審查（第 3 輪）：m2-adv-30 只落在 domain；store 的 Deleted 防線以 JOIN candidates 為前提，Builder 零 candidate、零決定時仍可寫入 intended→created→deleted | 成立，編排者直接修（0003 尚未出貨，見 m2-adv-25）：新增 trigger `worktree_events_deleted_requires_builder_disposition`——已有 created 事件的 Builder worktree，若同 job／attempt 沒有 accepted candidate，寫 deleted 前必須有 CandidateNotRetained；只有 intended 的意圖回收與非 Builder 不受影響。測試：`m2_adv_30_sqlite_builder_without_candidate_or_decision_keeps_worktree` 追加「無決定直接寫 Deleted 被拒（斷言訊息）、補決定後可寫」，新增 `m2_adv_34_sqlite_intent_only_builder_worktree_recycles_without_disposition`，`constraints.rs` 新增 SQL 層三條（created builder 無處置被拒、他 attempt 的決定不算、非 Builder 不受影響）。M2 既有測試 `worktree_path_reusable_after_deleted`、`worktree_deleted_event_mirrors_deleted_seq` 刪除的是 builder worktree，補一筆 CandidateNotRetained 作為輸入（期望不變）。 |
| m2-adv-35（2026-10-10） | run 10 審查 minor：(a) 推導的 `candidate_ref_missing` 不看授權與 `commit_of_candidate`，授權收窄或 commit 解不出時 Close 被擋、落入 `Blocked{NoLegalPath}`；(b) fixture writer 由 receipt 推導預期子代失敗（parents 非單一、receipt 欄位不全）時靜默略過 | 追認：(a) 是 fail-closed（不會在 ref 未保存時結案），授權收窄後由主 agent 處理 Blocked；(b) 只影響異常 fixture，載回側多出無法推導的 candidate 時比對仍會失敗；兩者列 M3 觀察項，不阻擋 M2 出關。 |

---

## 14. 審查回應（對抗審查 findings 逐條處置）

成立者已修進對應章節；本表列判定、處置落點與（若有）偏離 finding 建議之處。編號依 findings 清單順序（1～9 correctness、10～20 implementability）。全部 20 條皆經本機複核（sqlite 3.45.1、git 2.43.0、`crates/*/src` 行號）後判定。

| # | finding | 判定 | 處置／理由 |
|---|---|---|---|
| 1 | lineage 沿用機制與 M1 程式不符：persona／criterion 種類特例、只走 Resync 鏈、Imported 無 builder | 成立 | 複核 `next_step.rs` L965–976（`persona == Reviewer && … Review{..} && evidence_subject_is_resync_ancestor`）、L2591–2630（每跳要求 Resync＋share_work_diff）、L2688–2706（Imported → None）屬實；m1-spec L1589 文字在 §13.1 第 9 項而非 §13.4。處置依建議 (a)～(e)：§6.3-4 改為「任何帶 parent 的 lineage 祖先且 !integration」、刪三個前置、work_diff 交給 surface 比對；`candidate_builder_job` 沿任何帶 parent 的 origin；Archive 子代改用 additive `CandidateOrigin::Archive{from}`（§4.5），`candidate_edges` 重建放寬 CHECK 加 `'archive'`（§5.3 第五張表）、`Imported` 維持無 parent／無 edge（§5.4 矛盾消除）；`c2_no_phase_special_case` 改為斷言 `evaluate_criteria` 函式體內無 `provenance.persona` 等條件（§9.1），property 變異集合明寫含 persona；§13.1 第 1 項註明偏離 L1589 並請 Paul 一併裁決。新增 `c2_1311_spec_only_gate_not_rerun_after_resync`、`s12_2_row_14_archive_candidate_review_still_independent`（finding 建議名為 `…imported_candidate…`，因不再用 Imported 而改名）。 |
| 2 | `facts.gates` 改載全部 revision 後，M1 以 gate id 查表的三處取到錯誤 revision | 成立 | 複核 L2581／L2584、`ship_candidate.rs` L427 屬實。§6.3-6 增規則：所有以 gate id 進 `facts.gates` 的查詢改以 `plan.gate_pins` → `GatePin::identity()` 解析，未 pin 的列不可見；§13.2 第 2 項補列三處（WP5）；`load_claim_facts`／`assemble_gates` 明定 `ORDER BY gate_id, revision`（§5.4）；新增 `s8_m2_gate_classification_uses_pinned_revision_only`（含打亂順序斷言）、`assemble_gates_ordered_by_id_then_revision`。 |
| 3 | gate 自我修改防線可被空 touched_paths 繞過；非 ASCII 路徑永遠比對不到 | 成立 | 本機 git 2.43 複測 `core.quotePath` 預設輸出 `"scripts/\351\226\230\351\226\200.sh"` 屬實。(1) §6.3-3 加空集合規則（Git、work_diff 非空、`Some(空)` → 視同 None）；§5.3 candidates 重建加 CHECK；`constraints.rs` 加 `candidates_nonempty_work_diff_rejects_empty_touched_paths`；§9.2 (6) 反例欄補列；fixture writer 缺鍵寫 NULL 不寫 `[]`（§11.5）。(2) §8.1 touched_paths 命令改 `git -c core.quotePath=false diff-tree -r -z --name-only`，NUL 切分、UTF-8、NFC；`ResyncReceipt.touched_paths` 同規則；§11 D 加 `git_touched_paths_non_ascii_unquoted`。 |
| 4 | `jobs.expected_build_id` 與 manifest 無交叉約束，#1302 store 第二層可被 NULL 繞過 | 成立 | §5.1 補 `jobs_expected_build_matches_manifest` BEFORE INSERT trigger；保留獨立 `jobs_expected_build_immutable` 並註明兩者皆屬 V4 guard（不改 M1 `jobs_binding_immutable` 欄位清單，避免 DROP／重建 0001 trigger）；`constraints.rs` 加 `jobs_expected_build_must_match_manifest_json`（雙向反例）。 |
| 5 | `ship_required` 以 gate id 判定，多 revision 時哪個 revision 算數未定義 | 成立 | §4.2 明定取該 id **最大 revision** 列的旗標（`ship_required_gate_ids` 純函式，三處同源）；`validate_plan_against_gates` 對 ship_required gate 要求 `pin.revision == 最大 revision`，否則 `GatePinDowngradeUnflagged`（首版亦適用，旗標 true 走高風險路徑；§7.4）；`ship_eligibility` 以 plan pin 的 `(id, revision)` 取 evidence（§6.8）；§8.3 列 17 拆為 17（1→0）與 17′（0→1）；新增 `c4_ship_gate_pin_to_older_revision_rejected`、`s9_5_ship_required_decided_by_latest_revision`、`adopt_plan_rejects_ship_gate_pinned_to_older_revision`。 |
| 6 | 0002 若依章節順序執行，RENAME 會被先建立的 trigger 擋下 | 成立 | sqlite 3.45.1 複測：參照不存在欄位的 `CREATE TRIGGER` 成功、其後任一 RENAME 回 `no such column` 屬實。§5.3 開頭明定五段順序（ADD COLUMN → DROP 跨表 trigger → 五表重建 → 新表 → 全部跨表 trigger）；§5.0 加 `migration_0002_statement_order_passes_rename_test`；§13.7 加風險項，禁止 `legacy_alter_table=ON` 繞過。與第 10 條合併處置。 |
| 7 | Blob candidate 的 `content_hash` 直接 sha256 工作樹 bytes，CRLF checkout 造成兩平台漂移 | 成立（處置偏離建議：以 Digest 標記取代 manifest 欄位） | 採建議 (a) 的 `git hash-object --path=<repo 相對路徑> --stdin` 取 clean 後 blob OID；但不在 manifest 加 `raw` 標記欄（會改 `ContentManifest` 結構），改以 entry digest 的 domain 標記區分：repo 內 `Digest::of(&("git-blob", oid))`、repo 外 `Digest::of(&("raw", sha256))`（§4.7、§8.1）；§11 D 加 `blob_manifest_crlf_checkout_same_content_hash`（含 `-text` 反例）；§1.3 出關條件四對照補列。 |
| 8 | `evaluate_criteria` 排除 history-only evidence 的過濾器只認 `AgentModel` | 成立 | 複核 L957–960 屬實。§6.1 明寫改為 `contains(&AgentModel) \|\| contains(&BuildId)`，列入 §13.2 第 2 項 WP5；`c4_1302_actual_is_runtime_pin_rejected` 加「evidence 已 accepted=true 在 facts」變體（§9.3）。 |
| 9 | 兩個未定義邊界：gate identity 不在權威清單；ship candidate 無 commit 可量測 | 成立 | (1) §4.3 第 (4) 條：identity 不在 `gates` → `DomainError::EvidenceGateUnknown(identity)`（新 additive 變體，§4.1；finding 建議沿用 `EvidenceSurfacesIncomplete` 但其 payload 為 `Surface`，無法表達），§9.2 加 (3′) `c4_gate_evidence_unknown_identity_not_admissible`、store `accept_evidence_rejects_unknown_gate_identity`。(2) §2.3 operation.rs `FormShipCandidate` 明定 `commit-tree`（parents 依 strategy）寫 `refs/thala/ship/<claim>/<ship_candidate>`；`WorktreeIntent.temp_ref` 由 `worktree_intent_for`（簽名加 `ship_candidate: Option<&ShipCandidateId>`）對 ShipCandidate 輸入 stage 填入（§4.6）；§13.3 量測契約改為對該 ref checkout 的 `HEAD^{tree}` 計算；§11 D 加 `git_form_ship_candidate_writes_commit_and_ref`。 |
| 10 | 四表重建的 RENAME 在 `legacy_alter_table=0` 下必敗：跨表 trigger 仍參照被 DROP 的表 | 成立 | sqlite 3.45.1 複測 `DROP TABLE candidates` 成功、`ALTER TABLE candidates_m2 RENAME TO candidates` 回 `error in trigger …: no such table: main.candidates` 屬實。§5.3 第 2 步先 DROP `decisions_derived_requires_adopted_conflict_judgment`／`decisions_derived_requires_conflict_resolution_candidate`，第 5 步原樣重建；`v1_database_migrates_to_v2_preserving_rows` seed 必含 decisions 列；新增 `migration_rebuild_with_cross_table_trigger_reference_succeeds`。與第 6 條合併為同一順序規範。 |
| 11 | WP2 單包落地 0002 後，M1 含 accepted gate evidence 的 both-path 測試即紅 | 成立 | 複核 `write.rs` 無 `job_results` 的 bulk 寫入（只有 L1016 `accept_job_result`）、L726 直接寫 accepted 屬實。G1 兩個 trigger 自 0002 移出到 `0003_m2_evidence_guards.sql`（§5.5），由承擔 fixture writer 與 M1 store 測試 seed 修補的 WP4 交付；`shipped_migration_list_is_exactly_0001_0002_0003`、`empty_database_migrates_to_user_version_3`、`broken_0004_migration_fails_and_leaves_version_3`；§12 表、§0.3 G1、§13.2 第 3／4 項同步。不採「留在 0002 並由 WP2 改 `insert_claim_facts_tx`」。 |
| 12 | WP4 改 `assemble_gates`／`adopt_plan` 後，依賴 testkit（WP5 檔）的 M1 both-path 測試在中間態全紅 | 成立 | 採建議 (a)：合併原 WP4＋WP5 為 `m2-store-write-facts-testkit`（§12），交付檔含 `write.rs`、`facts.rs`、`merge_queue.rs`、`builders.rs`、`fixture_writer.rs`、`git_sim.rs`、`strategies.rs`＋0003；§5.4 明寫 `adopt_plan(conn, plan_id, revision, decision, on_target: &dyn Fn(&CommitId) -> bool)`，testkit 以 `SimGit::contains` 綁定；§0.4 B14 文字與 §12 表一致；後續包 WP6～WP10 重編號為 WP5～WP9，共 10 包。 |
| 13 | `RepoFixture` 置於 cfg(test)／feature 且 `tempfile` 只列 dev-dep，`thala-git/tests/*.rs` 無法編譯 | 成立 | 採建議的簡單案：`fixture.rs` 不加 cfg、`tempfile` 為 thala-git normal dependency（§2.1、§2.3、§4.9），由 WP0 一次寫定（§12 WP0 交付欄）。不採 optional dep＋self dev-dependency（多一層 feature 配置，無額外收益）。 |
| 14 | `validate_plan_against_gates(records: &[GateRecord])` 在 domain 無法由 `ClaimFacts` 組出 `GateRecord` | 成立 | 採建議第一案：簽名改收 `gates: &[Gate]`＋`sources: &BTreeMap<GateIdentity, CommitId>`；`bootstrap_gate_pins(gates: &[Gate], spec)`；`GateRecord` 只留給 store 寫入／載入（§4.2、§6.2、§7.1、§11 A）。`ClaimFacts` 不加 `gate_records`、`gate_sources` 不刪（避免 `ClaimFacts` wire 再變）。 |
| 15 | `evidence_admissible` 第 (2)(3) 條依賴 `JobResult.acceptance`，但 `JobResult` 無此欄 | 成立 | 複核 `job.rs` L169–174、`facts.rs` L42 屬實。簽名改 `results: &[(JobResult, ResultAcceptance)]`；§4.3 註明 domain 唯一呼叫點（§6.1）以 `pending_results` 配 `accept_job_result` 現算、store 自 `job_results` 欄組出；`JobResult` wire 不加欄；§11 A 反例輸入據此調整。 |
| 16 | plan review trigger 的 JSON 路徑與 `reviewer_evidence_id` 寫入規則都不成立，trigger 恆為空操作 | 成立 | 複核 `insert_decision_tx` L829–866（`json(&decision.kind)` 外部標記；只 `DerivedApproval` 填 `reviewer_evidence_id`）屬實。trigger 改 `$.plan_adopted.plan`／`$.plan_adopted.revision`（§5.3）；§5.4 新增 `insert_decision(PlanAdopted{plan_review: Some(e)})` 寫 `reviewer_evidence_id = e`（WP4）；`decisions_plan_adopted_review_subject_must_be_plan` 要求正例＋反例（§11 C）；新增 `plan_adopted_with_review_writes_reviewer_evidence_id`。 |
| 17 | thala-domain/tests 的 fixture 要求執行原生 SQL，但 domain crate 無 SQLite 連線 | 成立 | 複核 thala-domain dev-deps 無 rusqlite、`assert_both_paths` 不回傳連線屬實。採建議第一案：SQL 層斷言搬到 store 測試——`c2_501_contract_columns_immutable_store`（`constraints.rs`，由 `jobs_binding_columns_reject_update_after_evidence_accept` 擴成）、`c2_501_zero_churn_store_rows_stable`（`write_transitions.rs`）；§9.2 (2′) 的 trigger RAISE 斷言指向 `evidence_requires_applied_gate_result_on_insert/_on_update`；domain 版只留 facts／derivation 層斷言（§9.1、§11 B）。不新增 `assert_both_paths_with_connection`（避免 domain 測試取得連線後再度把 SQL 斷言寫回 domain）。 |
| 18 | `Diagnostic::DefinitionLowConfidence` 的 payload 是 `Vec<&'static str>`，無法記錄 runtime 的驗收標準 id | 成立 | 複核 L193 屬實。採建議第一案：§4.5 新增 additive 變體 `Diagnostic::SelectionCriterionUnmapped { criterion: AcceptanceCriterionId }`（含 `DiagnosticWire` 同步、對外字串），§6.4-2／B12 改記此變體；不改 `DefinitionLowConfidence` payload（避免動 M1 既有值）。 |
| 19 | `GitHistoryPort` 預設方法的參數未加底線，clippy `-D warnings` 轉紅 | 成立 | §4.8 code block 改 `_base`／`_commit`，註明覆寫時用原名；§12 WP1 驗收加 clippy 綠；§13.2 第 5 項同步。 |
| 20 | `#[serde(default)] name: ChildName` 需要 `ChildName: Default`，M1 無此 impl 且未列為 WP1 修補點；`DiagnosticWire` 同類遺漏 | 成立 | 複核 `ids.rs` L573 無 `impl Default` 屬實。§4.1 code block 加 `impl Default for ChildName`（手寫）；§13.2 第 2 項補「`ids.rs` ChildName Default」與「`next_step.rs` DiagnosticWire 新變體」歸 WP1；§11 A 加 `ChildName::default()` 與 M1 JSON 反序列化測試。 |

統計：成立 20、不成立 0；其中第 7、9 條處置偏離 finding 建議細節（Digest 標記取代 manifest 欄位；新 `DomainError` 變體取代 `EvidenceSurfacesIncomplete`），第 1 條的新測試改名，第 12 條導致工作包重編號（11 包 → 10 包）。

