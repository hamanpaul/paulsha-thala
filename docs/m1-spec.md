# paulsha-thala M1 最終實作規格（v0.3.10 計畫 · M1 Bootstrap Core）

> 檔案落點：`docs/m1-spec.md`。本文是 M1 最終實作規格；WP14 以已審查的實作為行為基準，實作與本文不一致時修正文句並記錄於 §13.4／§13.5；V1～V8 等明列不變項維持為契約。
> 主幹：領域純粹優先（domain-first, hexagonal）。已併入三位評審的全部 grafts，並修正主幹被指出的全部 plan_violations；其他兩案的違規項在本規格中一律不採用。
> 修訂 2：併入對抗審查 22 條 findings——成立者已修進對應章節（§0 末列），不成立或部分採納者逐條說明於 §14「審查回應」。
> 計畫引用以 `§` 標示，皆對應 `docs/refactor-plan-v0.3.10.txt`。本文只做實作選型；凡屬 Paul 層級的裁決一律列在 §13「開放問題」，不自行裁決。

---

## 0. 併入與修正總表（可稽核）

| 來源 | 內容 | 落點 |
|---|---|---|
| 主幹 A 違規修正 | `SkillListSnapshot::list_digest()` 改為涵蓋全部 entries（含 Invalid）（§4A.1） | §4 skill.rs |
| 主幹 A 違規修正 | 移除 `promote` 的 `confidence < 0.5` 常數、`Shadow`／`LowConfidence` outcome、`Qualification` 的 stage／downgrade；只留 qualification key 比對（§13.3；§18 M1 不做 qualification 機制） | §4 judgment.rs、§10 |
| 主幹 A 違規修正 | `Authorization.allowed_agent_models` 改 `Vec<AgentModel>`（有序＝manager 選模順序，§21A P2） | §4 authorization.rs |
| 主幹 A 違規修正 | done 判定納入「必要 issue 操作成功」（§7.4）：`Plan.required_closing_operations` | §4 plan.rs、§6 第 4／7 段 |
| 主幹 A 違規修正 | 刪 `skill_lists` 表；skill 清單只以 `snapshots(kind='skill_list')` 持久化（§4A.1） | §5 |
| 主幹 A 違規修正 | `Workflow` 只保留一個 `bindings` 欄位 | §7 |
| 主幹 A 違規修正 | 刪除不存在於計畫的 fixture id（FX-M1-*、F-13-*、F-W*、F-8-*、F-9-*、F-P*、F-§*）；測試名只用計畫可追溯 id（C1 #296/#1025/#1259/#1339、C3 六 issue、C7-A/B/C、C9-R1/R2、V1～V8、§12.2 十三列、§11 兩情境、§7.2、§17.2 八列、§13.3） | §11 |
| 主幹 A 違規修正 | clippy `pedantic = "warn"` 在 `-D warnings` 下會升為 error：改為不開 pedantic | §2 |
| 主幹 A 違規修正 | rusqlite 鎖 0.31（本機 registry 只有 0.31／libsqlite3-sys 0.28）；proptest 不在 cache，WP0 先 `cargo fetch` | §2 |
| 主幹 A 違規修正 | 移除 `serde_json` 的 `preserve_order` feature | §2 |
| 主幹 A 違規修正 | `ClaimFacts.plan_task_progress` 刪除；C1-#296 改以 §12.2 R4「plan 修訂但 gate identity 不變」建模（評審三 graft；評審二的同名 graft 是對設計 B 的修正，其目的——checkbox 不進任何 digest——在本建模中同樣成立） | §4 plan.rs、§11 |
| graft（評審一／二／三） | 每個 C1／C3／C7／矩陣 fixture 同時走 testkit 直建與 `open_in_memory()`→`load_claim_facts()` 回讀兩路，`assert_both_paths()` 斷言兩次推導相等 | §11 |
| graft（評審一） | merge intent 唯一建構路徑、欄位不 pub（修訂 2 改以 `ShipBinding` 本身承擔，`MergeIntent` 名稱刪除） | §9 |
| graft（評審一） | §7.2 property 加反向斷言：`Blocked{NoLegalPath}` 在具名情境集合中出現 0 次 | §11 |
| graft（評審一／三） | CI 加 `cargo tree -p thala-domain -e normal` 禁字檢查 | §2、§11 D |
| graft（評審一） | 六種 workflow 的 `identity()` hex 字面值寫死在測試，Linux／Windows 同一字面值 | §7、§11 |
| graft（評審一） | `FindingDisposition` 增 `SpecIssue` → `AskMainAgent(Question::ApproveSpecChange)` | §4 evidence.rs、§6 第 4 段 |
| graft（評審一／二／三） | `.cargo/config.toml` 設 mingw linker；CI／README 設 `CC_x86_64_pc_windows_gnu`；apt-get 步驟放在 `rustup target add` 之後 | §2 |
| graft（評審一／二） | C9 fence property 改 bounded model-check（proptest 窮舉 ≤8 步事件序列）；`proptest-regressions/` 進版控 | §11 |
| graft（評審二） | fixture JSON `include_str!` 後先 `serde_json::from_str` 再算 digest（排除 autocrlf） | §11 |
| graft（評審三） | critical section 由 `merge_queue.is_head` 推導；刪 `critical_section` 狀態、`HeadEnteredCriticalSection` 事件、`in_critical_section` 欄與 partial unique index | §9、§5 |
| graft（評審三） | `RuntimeHandle` 改名 `RuntimeEnvelope`（§11.4 用語） | §4 job.rs |
| graft（評審三） | YAGNI 再砍：`SnapshotBody::Quarantined` 刪（C6 在 M3/M4）、`CapabilityTier`／`ModelCapabilityEvidence` fallback／`reviewer_tier_above_builder` 延後（§13.R2 在 M5） | §4、§10 |
| graft（評審二，主幹已有） | `ship_candidates_immutable`、`plans_immutable_once_adopted` trigger；`Evidence::new` 拒 Builder origin；`purity_lint.rs`、`platform_contract.rs`、`facts_assembly.rs`、`notifications_are_hints.rs` | §5、§11 |
| 主幹 A 自我修正（評審一指出） | `ports.rs` 砍掉 `SequencePort`／`ClaimFactsSource`／`RecordSink`（repository 抽象）；store 為具體 struct | §2 |
| 主幹 A 自我修正（評審一指出） | workflow kind 6 fixture 的 producer 集合定稿（移除原文的自我辯論） | §7 |
| 主幹 A 自我修正（評審對 B 的同型違規） | blocked 不再「永遠附提問」：`Blocked{reason}` 恆輸出；`AskMainAgent(ResolveBlocked)` 只在外部事實 `blocked_deadline_passed` 為真時加入（§17.2「超過授權的時限才問」；M1 無時鐘，該事實為輸入） | §6 第 7 段 |
| 對抗審查（修訂 2） | C7-A：integration gate 在現行 ship candidate 上 Fail → 映射回該驗收標準 → builder repair ReadyJob；ready-to-ship 轉 false，head 讓位（§9.1） | §6 第 4 段、§9.1、§11 |
| 對抗審查（修訂 2） | `DerivedApproval` 只在 conflict flow 的 `WithinHunks` 路徑建立；非 conflict 路徑 ship 綁定直接引用原 `FinalApproval`；DDL 以 trigger 強制 judgment 為已採用的 `conflict_resolution_scope` 判斷且 resolution diff 非空 | §4、§5、§9.3 |
| 對抗審查（修訂 2） | `approval_applicability` 增第四態 `SourceCandidateChanged{lineage}`；`Resync` 子代以 lineage 沿用（待確認） | §4、§9.3、§13.1 |
| 對抗審查（修訂 2） | `Authorization.auto_adopt_judgment: BTreeMap<JudgmentPoint, QualificationKey>`；key 不符 → `AskMainAgent`，trace 記 `KeyMismatch`；`JudgmentPort::qualification` 刪除 | §4、§10、§11 |
| 對抗審查（修訂 2） | `MergeIntent` 刪除：merge intent 就是 `ShipBinding`（§7「ship 綁定」既有名詞），`GitOperationIntent::Merge(ShipBinding)` | §4、§9.3 |
| 對抗審查（修訂 2） | git 操作結果只接受 receipt 或 provider 明確回報的 definitive failure；模糊結果（timeout／連線中斷／回應遺失）在型別上不可表達，列保持 pending，每輪推導以 `find_by_expected_result` 重查 | §4、§9.4、§9.5、§11 |
| 對抗審查（修訂 2） | C9 fence 增 `StopLegacy` 事件；delete 允許 ⇔ 最後一次 `StopLegacy` 之後有一次全零的 `AuthorityScan` | §4、§11 |
| 對抗審查（修訂 2） | `resolution_within_hunks` 判準：每個差異區段都被同檔某個 hunk 完整包含；overlapping／跨檔 → `OutsideHunks` | §4、§9.6、§11 |
| 對抗審查（修訂 2） | `s12_4` ResourceRace 分支改為重新推導（§17.2 四種觀測各一案例） | §6 第 6 段、§11 |
| 對抗審查（修訂 2） | 工作包重排：`facts.rs`＋`next_step.rs` 型別層獨立成 WP7，testkit 後置；WP1～WP7 驗收改 crate 內單元測試；fixture 名只在 WP12／WP13；changelog／`Cargo.toml`／`lib.rs`／`naming.rs` 白名單凍結於 WP0；mingw 為 workflow 前置人工步驟；`tests.yml` push trigger 加 `feature/**`、每包 merge 後 push | §2、§12 |
| 對抗審查（修訂 2） | `.gitattributes`（`* text=auto eol=lf`）；workflow identity 只對解析後 struct 的 canonical bytes 計算；lint 讀檔先正規化行尾並限定掃描範圍 | §2、§3、§11 D |
| 對抗審查（修訂 2） | SQLite 連線契約（`foreign_keys`／`journal_mode`／`busy_timeout` 在交易外、每條連線）；store 寫入一律 `BEGIN IMMEDIATE`；migration 測試改以名稱集合斷言並實測 FK 生效 | §5、§11 C |
| 對抗審查（修訂 2） | P3 準備邏輯（`Estimate`／`preparation_next_step`／`p3_preparation.rs`）移出 M1；`preparations` 表保留最小欄位 | §1.3、§4、§5、§10 |
| 對抗審查（修訂 2） | `InputManifest::new` 對 required skill 區分 `RequiredSkillMissing`／`RequiredSkillInvalid`；下一步 `Blocked{RequiredSkillInvalid}` | §4、§6、§11 |

---

## 1. 目標與 M1 範圍／出關條件／明確不做

### 1.1 目標
在 Rust＋SQLite 上落地 §18 M1「Bootstrap Core」：claim／spec／授權／budget／plan／candidate／evidence／snapshot／git 操作的 domain model；V1～V8（含 V7「query 是 authority、event 只是提醒」）；manager 程式的七段下一步推導與 done／reject；六種 workflow typed schema 與 composition identity；Git／blob candidate identity 與 stable 驗收標準 ID；optional Gherkin 與 JEV-compatible typed fields；budget scope model；merge queue 純語意；C9 replacement fence 純模型；Linux／Windows domain、SQLite、schema migration、property tests。

### 1.2 出關條件（§18 M1 原文，逐條對應測試）
| 出關條件 | 本規格的機械對應 |
|---|---|
| C1、C3、C7 pure model fixtures | §11 B 的 `c1_*`、`c3_*`、`c7_*`、`v8_r1`／`v8_r2` 具名測試，每條走兩路（純 facts＋SQLite 回讀） |
| 任何未結案 claim 都有合法下一步 | `NextStep` 型別層非空（§4 next_step.rs）＋ `s7_2_next_step_nonempty` property＋反向斷言 `NoLegalPath` 於具名情境出現 0 次 |
| workflow 不能保存 runtime state、retry、agent/model 或改 evidence applicability | `Workflow` 無此類欄位＋`deny_unknown_fields`（`v5_workflow_rejects_runtime_fields`）＋`evidence_applicability` 簽名不含 Workflow（`v2_v3_applicability_ignores_provenance_and_workflow`） |
| Linux/Windows domain/property/SQLite tests 全通 | `tests.yml` Linux（fmt/clippy/test/cross-check）＋ windows-latest 真跑 `cargo test --workspace`；trigger 含 `push: feature/**`，每包 merge 後 push，故每包都有可查的 Windows run；`platform_contract.rs` |

C9 replacement fence 純模型：§18 M1「範圍」有、「出關條件」無。本規格納入範圍與測試（§11 B `c9_*`），不列為出關 gate；是否列入由 Paul 裁決（§13）。

### 1.3 明確不做（§18 M1「明確不做」＋本規格 YAGNI）
- 不跑真 agent、不做 Docker self-host、不接 live GitHub、不做遠端主機（§18 原文）。
- 不做 CLI／daemon／socket／monitor transport：投影只以 `projection.rs` 純函式與 admission 同源性測試代表。
- 不做真 git（CLI 或 gix）adapter：`GitHistoryPort`／`GitOperationPort` 只有 testkit `SimGit`；選型 ADR 留 M2（§22「Git：system git CLI、gix 或局部混用」）。
- 不做真 JEV／HTTP client／qualification 狀態機（離線→shadow→啟用→audit）／rolling metric：只有 `JudgmentPort`、`DeterministicFallback`、`promote` 真值表、`QualificationKey` 比對。
- 不做 worktree 登記表、人工介入表、candidate ref 保留表：§18 歸 M2／M5，以 `0002+` migration 追加。
- 不做 §17.2 的實際觀測與喚醒：只有 `decide_availability` 純函式。
- 不做 C6 snapshot quarantine／故障注入（M3/M4）：壞 observation 在 store `insert_snapshot` 時拒收，不持久化。
- 不做 C8 執行層：只存 `RuntimeEnvelope` 五欄與 `generation_after`／`liveness` 純規則（§12.2 第 13 列「Core restart」需要）。
- 不做 release manifest／schema 相容比對（M4）：只用 `user_version` 單調遞增。
- 不做 fan-in AnyOf／Quorum、tournament round、selection 執行語意：`FanIn` 只有 `AllOf`，kind 4／5 只保留 typed 參數與純投影。
- 不做 Hippo、PatchMUD、skill 掃描、materialization：`InputManifest.memory_bundle` 與 skill digest 只是欄位。
- 不做 P3 準備階段的邏輯（估算、`preparation_next_step`、研究 claim 派生）：§18 把 A→B production 化放在 M7；M1 只保留 `preparations` 表與 `Preparation` 純資料（`BudgetScope::Preparation` 的 owner 需要它）。
- 不做 async／tokio、ORM、DI、actor、event sourcing（§12 Paul 已確認）。
- 不做 capability tier／reviewer tier 比較（§13.R2 在 M5）。
- 不做多 repo merge queue 測試（M7）；key 已含 repo。
- 不做 Blob candidate 多檔 manifest canonical 規則：`content_hash` 為輸入值。
- 不做 Gherkin 解析器：`GherkinScenario` 是已結構化資料。

---

## 2. Cargo workspace 與 crate／module 配置

### 2.1 Workspace
```toml
# Cargo.toml（repo 根）
[workspace]
members = ["crates/thala-domain", "crates/thala-store", "crates/thala-testkit"]
resolver = "2"

[workspace.package]
edition = "2021"
rust-version = "1.80"
license = "MIT"

[workspace.dependencies]
serde = { version = "1.0", features = ["derive"] }
serde_json = "1.0"
sha2 = "0.10"
hex = "0.4"
thiserror = "1.0"
rusqlite = { version = "0.31", features = ["bundled"] }   # 本機 registry 已有 0.31／libsqlite3-sys 0.28
proptest = "1"
tempfile = "3"
regex = "1"
walkdir = "2"

[workspace.lints.rust]
unsafe_code = "forbid"
[workspace.lints.clippy]
all = "deny"
# 不開 pedantic：policy preflight 用 -D warnings，pedantic=warn 會被升成 error
```
`rust-toolchain.toml`：`channel = "stable"`。`Cargo.lock` commit（`code_paths` 含它）。

### 2.2 `.cargo/config.toml`（Windows cross-check 前提）
```toml
[target.x86_64-pc-windows-gnu]
linker = "x86_64-w64-mingw32-gcc"
[env]
CC_x86_64_pc_windows_gnu = "x86_64-w64-mingw32-gcc"
```
`rusqlite bundled` 的 build script 在 `cargo check --target x86_64-pc-windows-gnu` 時仍要編 `sqlite3.c`，需要 mingw。已實測：本機 `which x86_64-w64-mingw32-gcc` 為空、ubuntu-latest 不預裝。**mingw 是系統套件，不由任何工作包的 builder 安裝**：(1) 本機由 Paul 或主 agent 在啟動實作 workflow 前執行 `sudo apt-get update && sudo apt-get install -y gcc-mingw-w64-x86-64`；(2) workflow 開頭加一個 ops 檢查 `x86_64-w64-mingw32-gcc --version`，失敗即中止、不開任何 worktree；(3) CI Linux job 在 `rustup target add` 之後 `sudo apt-get install -y gcc-mingw-w64-x86-64`。WP0 只負責本檔的 linker 設定與 `tests.yml` 改動；README Usage 註明前置。windows-latest runner 用 MSVC host 編 bundled，無此問題。

### 2.3 crates
```
crates/
  thala-domain/     lib；純領域。零 I/O、零 rusqlite、零 std::fs／std::process／std::time／std::env／rand、零 cfg(target_os|windows|unix)
  thala-store/      lib；SQLite adapter（rusqlite 直寫，無 repository trait）
  thala-testkit/    lib；只作 dev-dependency：SimGit、builders、proptest strategies、JudgmentStub
```
整合測試一律放在各 crate 的 `tests/`，**不放 repo 根目錄 `tests/`**（虛擬 workspace 根無 `[package]`，根目錄 tests 不會被編譯——評審指出的 CI 假綠源頭）。

#### thala-domain 模組（一個統一名稱一個模組；每個模組責任一句話）
| 模組 | 責任 |
|---|---|
| `ids.rs` | 所有 newtype id（`ClaimId`…`OperationId`）、`Seq`、`CommitId`、`TreeId`、`BranchName`、`RepoId`、`NonEmptyString` |
| `digest.rs` | `canonical_json`（BTreeMap 排序 key、無空白、`\n` 不轉換）與 `Digest::of` |
| `naming.rs` | `UNIFIED_NAMES` 對照表常數＋後綴白名單＋禁字黑名單（Display 與 lint 共用） |
| `claim.rs` | `Claim`、`authority_digest`（spec digest＋授權 digest） |
| `closure.rs` | `Closure::{Done, Reject}`、`DoneRecord` |
| `spec.rs` | `Spec`、`AcceptanceCriterion`、`VerificationKind`、`GherkinScenario`、`JevTypedFields`、`Spec::validate` |
| `authorization.rs` | `Authorization`、`AgentModel`、`IndependenceRequirement`、`ApiFallback` |
| `budget.rs` | `Budget`、`BudgetScope`、`LedgerEntry`、`ledger_apply`、`balance` |
| `plan.rs` | `Plan`、`Stage`、`GatePin`、`PlanTask`、`PlanningRisk`、`validate_plan` |
| `gate.rs` | `Gate`、`GateIdentity` |
| `workflow.rs` | 六種 typed schema、`FanIn`、`WorkflowIdentity`、`validate`、`TaskClass` 路由、`workflow_progress` |
| `persona.rs` | `Persona` 恰三值 |
| `skill.rs` | `SkillListSnapshot`、`SkillListEntry`、`JobSkillUsage` |
| `candidate.rs` | `Candidate`、`CandidateIdentity`、`Lineage`、`Surface`、`SubjectSurfaces`、`AcceptanceRecord` |
| `ship_candidate.rs` | `ShipCandidate`、`ShipBinding`（即 merge intent，§7「ship 綁定」）、`ship_eligibility`、`approval_applicability`、`resolution_within_hunks` |
| `evidence.rs` | `Evidence`、`Finding`、`FindingDisposition`、`Provenance`、`evidence_applicability` |
| `snapshot.rs` | `Snapshot`、`SnapshotKind`、`SnapshotBody`、`FreshnessClass` |
| `job.rs` | `Job`、`JobRef`、`InputManifest`、`RuntimeEnvelope`、`JobResult`、`JobResultBinding`、`accept_job_result`、`FailureClass`、`generation_after`、`liveness`、`LaunchRecheck` |
| `git_operation.rs` | `GitOperation`、`GitOperationKind`、`GitOperationResult`、`MergeReceipt`、`reconcile_merge` |
| `merge_queue.rs` | `MergeQueue`、`MergeQueueEvent`、`merge_queue_apply`、`MergeQueueView` |
| `decision.rs` | `Decision`、`DecisionKind`、`FinalApproval` |
| `judgment.rs` | `JudgmentPoint`、`JudgmentRequest`、`JudgmentReply`、`QualificationKey`、`promote`、`Judgment` |
| `preparation.rs` | `Preparation`（純資料；P3 邏輯不在 M1） |
| `resource.rs` | `SubscriptionAvailability`、`decide_availability`（§17.2 八列）、`ResourceFacts` |
| `facts.rs` | `ClaimFacts`：推導的唯一輸入（純資料；不含推導，WP7） |
| `next_step.rs` | 型別層（`NextStep`（非空）、`NextAction`、`Derivation`、`DerivationTrace`、`Question`、`BlockedReason`、`WaitingCondition`、`Diagnostic`；WP7）＋`derive_next_step` 與七段（WP9） |
| `projection.rs` | `next_step_view`、`admit`、`WorkflowProgress`（純投影，不持久化） |
| `replacement_fence.rs` | C9 純狀態機 `fence_apply` |
| `ports.rs` | 恰三個 trait：`GitHistoryPort`、`GitOperationPort`、`JudgmentPort`；`DeterministicFallback` |

deps：`serde`、`serde_json`、`sha2`、`hex`、`thiserror`。dev-deps：`proptest`、`thala-testkit`、`regex`、`walkdir`。`#![forbid(unsafe_code)]`。`tests/purity_lint.rs` grep 原始碼禁用 `std::fs`、`std::process`、`std::time`、`std::env`、`rusqlite`、`tokio`、`rand`、`cfg(target_os`、`cfg(windows`、`cfg(unix`。

#### thala-store 模組
| 模組 | 責任 |
|---|---|
| `migrations/0001_init.sql` | §5 全文，`include_str!` 嵌入 |
| `schema.rs` | `TABLES`／`TRIGGERS` 名稱常數（WP0 骨架、WP10 定稿），供 migration 測試以集合斷言 |
| `migrate.rs` | runner：只做 `BEGIN IMMEDIATE` → 逐檔執行 → `PRAGMA user_version` → `COMMIT`；失敗 rollback、`user_version` 不變；不設定任何 per-connection PRAGMA（歸 `connection.rs`） |
| `connection.rs` | `connection::open_in_memory() -> Result<Connection, StoreError>`／`connection::open_path(&Path) -> Result<Connection, StoreError>`；開連線契約：在任何交易之前、交易之外依序執行 `PRAGMA foreign_keys = ON`（per-connection，不持久化、交易內無效）、檔案時 `PRAGMA journal_mode = WAL`（rusqlite 用 `query_row`，它會回傳一列）、`PRAGMA busy_timeout = 5000`；開啟後立即斷言 `PRAGMA foreign_keys` 回 1，否則 `Err`。所有寫入 API 一律 `BEGIN IMMEDIATE`（WAL 下避免 `BUSY_SNAPSHOT`） |
| `seq.rs` | `next_seq(&Transaction<'_>) -> Result<i64, StoreError>`（`UPDATE sequence SET next=next+1 … RETURNING`）；facts 組裝處轉成 domain `Seq` |
| `write.rs` | `insert_*`／`accept_*`／`close_claim`／`record_git_operation_result`：每個 domain 型別一個 insert；無 update API（V1） |
| `facts.rs` | `load_claim_facts(&Connection, &ClaimId) -> Result<ClaimFacts, StoreError>`（含 merge queue view、resources、children）；其他 public loaders 也以 `&Connection` 接收唯讀連線 |
| `merge_queue.rs` | 在交易內套用 `merge_queue_apply` 後持久化 |
| `immutability.rs` | V1 trigger 名稱常數（測試輔助） |

deps：`thala-domain`、`rusqlite`、`serde_json`、`thiserror`。dev-deps：`thala-testkit`、`tempfile`。路徑只出現在 `open_path`；測試一律 in-memory 或 `tempfile`，不碰 `$HOME`。

#### thala-testkit 模組
| 模組 | 責任 |
|---|---|
| `git_sim.rs` | `SimGit`：記憶體 repo／branch／commit DAG／tree／patch-id；實作 `GitHistoryPort`＋`GitOperationPort`；可注入 `move_tip`、`force_strategy(Squash)`、`drop_receipt`；計數 `execute_calls` |
| `judgment_stub.rs` | `JudgmentStub::unavailable()`／`::not_qualified()`／`::answer(point, value, key)`，實作 `JudgmentPort` |
| `builders.rs` | `ClaimFactsBuilder`（T0／A／B／C 情境一行建立）、`assert_both_paths(&ClaimFacts, &dyn JudgmentPort)`（純推導 vs 寫入 in-memory store 回讀推導，相等） |
| `strategies.rs` | proptest：`arb_workflow()`、`arb_open_claim_facts()`（六種具名子策略）、`arb_legal_evolution()`、`arb_provenance()`、`arb_fence_events(≤10)` |
| `seq.rs` | `CounterSeq` |

`thala-testkit` 的輔助 API 除表列建構器外，包含 `SimGit` 的 branch／commit、tip 移動、merge／conflict／result 注入方法，builders 的 facts 建立、store roundtrip、facts 驗證與雙路比較函式，strategies 的具名 facts 產生器及 legal-evolution 函式；`CounterSeq::last()` 讀取目前序號。它們只服務測試，不是 domain 或 production API。

deps：`thala-domain`、`thala-store`、`proptest`、`serde_json`。

### 2.4 指令（與 `.project-policy.yml` preflight 四步一致）
```
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace                 # PROPTEST_CASES 預設 256；CI 設 512
cargo check --workspace --all-targets --target x86_64-pc-windows-gnu
```
`tests.yml`（WP0 改動）：
- trigger 改為 `pull_request` ＋ `push: branches: [main, 'feature/**']`：工作包以本機 `wt.sh merge` 合入 `feature/m1-core`，不經 PR；沒有 `feature/**` trigger，windows-latest job 在整個 M1 期間一次都不會跑。每包 merge 後由編排者 `git push origin feature/m1-core`（builder 仍不 push），每包驗收附該次 push 的 Linux＋Windows 兩個 job 的 run URL。
- Linux job 的 Setup 在 `rustup target add x86_64-pc-windows-gnu` 之後加 `sudo apt-get update && sudo apt-get install -y gcc-mingw-w64-x86-64`。
- 加一步 `cargo tree -p thala-domain -e normal | grep -E "rusqlite|tokio|rand|chrono" && exit 1 || true`。

`.gitattributes`（WP0 建立，repo 目前沒有）：
```
* text=auto eol=lf
*.json text eol=lf
*.sql  text eol=lf
*.md   text eol=lf
*.rs   text eol=lf
```
沒有它，windows-latest 的 `actions/checkout` 以 Git for Windows 預設 `core.autocrlf=true` 取出，fixture／SQL／md 全變 CRLF，Windows job 紅時無法分辨是 identity 漂移還是行尾。

WP0 首個 commit 前先 `cargo fetch`（proptest、tempfile、regex、walkdir 不在本機 cache）；WP0 一次宣告三個 crate 的全部 deps／dev-deps 與全部 `pub mod` stub（空檔），之後 WP1～WP13 不得修改 `Cargo.toml`／`Cargo.lock`／`lib.rs`（§12）。

---

## 3. 名詞對照表（P1：統一名稱 → Rust 識別字 → SQLite 表名）

單一來源：`crates/thala-domain/src/naming.rs` 的 `pub const UNIFIED_NAMES: &[(&str, &str, &str)]`，同時供 `Display` 與 `naming_lint.rs` 使用。

| 統一名稱 | Rust 識別字 | SQLite |
|---|---|---|
| issue | `Claim.issue: Option<String>` | claims.issue_ref |
| claim | `Claim`／`ClaimId` | claims |
| spec | `Spec`／`SpecId`／`SpecVersionRef` | specs |
| 驗收標準 | `AcceptanceCriterion`／`AcceptanceCriterionId` | （specs.content_json 內） |
| 授權 | `Authorization` | authorization |
| budget | `Budget`／`BudgetScope`／`LedgerEntry` | budgets／budget_ledger |
| 準備 | `Preparation`（M1 純資料） | preparations |
| plan | `Plan`／`PlanId` | plans |
| stage | `Stage`／`StageId` | （plans.content_json 內；jobs.stage_id） |
| gate | `Gate`／`GatePin`／`GateIdentity` | （plans 內；evidence.gate_identity） |
| workflow | `Workflow`／`WorkflowKind`／`WorkflowIdentity` | workflows |
| persona | `Persona` | jobs.persona |
| skill／skill 清單 | `SkillListEntry`／`SkillListSnapshot`／`JobSkillUsage` | snapshots(kind='skill_list') |
| candidate | `Candidate`／`CandidateIdentity`／`Lineage`／`Surface` | candidates／candidate_edges |
| ship candidate／ship 綁定 | `ShipCandidate`／`ShipBinding` | ship_candidates |
| evidence | `Evidence`／`Applicability` | evidence |
| snapshot | `Snapshot`／`SnapshotKind`／`FreshnessClass` | snapshots |
| job／attempt | `Job`／`JobRef{job, attempt}`／`JobResult` | jobs／job_results |
| agent＋model | `AgentModel{harness, model}` | jobs.agent_harness／agent_model |
| runtime envelope | `RuntimeEnvelope` | jobs.runtime_* 欄 |
| 判斷 | `Judgment`／`JudgmentPoint`／`JudgmentPort` | judgements（§12.1 拼法照抄） |
| 主 agent 決定／final approval | `Decision`／`DecisionKind::FinalApproval` | decisions |
| 下一步 | `NextStep`／`NextAction`／`derive_next_step` | （不持久化） |
| waiting／blocked | `NextAction::Waiting(WaitingCondition)`／`NextAction::Blocked{reason}` | — |
| git 操作 | `GitOperation`／`GitOperationKind`／`GitOperationIntent` | git_operations |
| merge queue | `MergeQueue`／`MergeQueueView` | merge_queue |
| done／reject | `Closure::Done`／`Closure::Reject` | claims.closure_kind |
| manager | 無型別；`next_step::derive_next_step` 函式 | — |
| monitor 查詢 | `projection::NextStepView`／`WorkflowProgress` | notifications（hint） |
| daemon | M1 無型別（只有 `Shell`、`RuntimeEnvelope` 預留） | — |
| replacement fence | `ReplacementFence`／`FenceEvent`／`FenceOutcome` | （不持久化） |

防外洩三道措施：
1. `naming_lint.rs`：掃 `crates/*/src/**/*.rs` 的 `pub struct|pub enum|pub trait`，名稱必在 `UNIFIED_NAMES`、§4 宣告的型別清單（`EXACT_WHITELIST`：WP0 自本檔 §4 code block 的 `pub struct|pub enum|pub trait` 機械抽取，之後凍結；這些是 §4 已定義的內部型別，依第 2 點永不出現在對外字串）或後綴白名單（`*Id`、`*Ref`、`*Kind`、`*Error`、`*Port`、`*View`、`*Facts`、`*Trace`、`*Event`、`*Outcome`、`*Condition`、`*Reason`、`*Record`、`*Key`、`*Intent`、`*Receipt`、`*Verdict`、`*Evaluation`、`*Producer`、`Seq`、`Digest`、`Surface`）；黑名單：`WorkSpec`、`PolicyGrant`、`ArtifactRevision`、`Proposal`、`Policy`、`Executor`、`Backend`、`RuntimeBackend`、`ManagerPersona`、`NeedsHuman`、`needs_human`、`next_actions`、`Phase`、`Batch`、`RoundGrant`、`Observation`、`Quarantine`、`autosync`、`main_moving_too_fast`、`\bWork\b`。
2. 對外字串（`Display`、`thiserror` 訊息、`NextStepView`）只用統一名稱；lint 對 `NextStepView` 全變體 render 後斷言不含任何 Rust 型別名字串。
3. 名詞裁決（見 §13）集中記在本檔 §13，不另建 ADR 檔（避免第二份規範檔）。
4. **白名單凍結**：`naming.rs` 的對照表、後綴白名單與黑名單由 WP0 依本規格一次寫定；WP1～WP13 不得修改 `naming.rs`（§12 RULES）。實作中發現需要新名稱 → 在回覆的 `spec_gaps` 回報，由編排者更新本規格 §13.1 後再放行，lint 不由發明者自審。
5. **lint 掃描範圍與豁免**（避免黑名單列舉文字自打紅）：Rust 來源（`crates/*/src/**/*.rs`）全掃 `pub struct|pub enum|pub trait` 名稱，`naming.rs` 自身排除。Markdown（`docs/m1-spec.md`、`README.md`；`CLAUDE.md` 由 paulsha-conventions 管理、不掃）只掃非 code-fence 行，且跳過：Markdown 表格列（以 `|` 開頭）、含「黑名單」「禁止」「禁用」「不得」字樣的行、前一行為 `<!-- naming-lint: allow -->` 的行。讀檔先把 `\r\n` 正規化為 `\n` 再比對；regex 不用 `$` 錨點依賴行尾。 本檔列舉黑名單字詞作為例子的行，由編排者加 `<!-- naming-lint: allow -->` 前置行豁免（v0.3.10-m1 修訂：編排者裁決）。 **v0.3.10-m1 修訂（10-09）：`thala-testkit` 是測試基礎設施，其 `pub` 型別（SimGit、JudgmentStub、CounterSeq、ClaimFactsBuilder…）只受黑名單約束，不受統一名稱白名單約束；thala-domain 與 thala-store 照舊。**

---

## 4. 核心型別

一般資料型別依實作需要 derive `Debug`、`Clone`、`PartialEq`／`Eq` 與 serde traits；可持久化 struct 使用 `#[serde(deny_unknown_fields)]`，手寫 wire 型別的驗證語意見各項宣告。僅輸出推導資料的型別可只實作 `Serialize`，不要求 `Eq`。集合一律 `BTreeMap`／`BTreeSet`／`Vec`（canonical digest 需確定性）。所有 id 為 `#[serde(transparent)]` newtype(String)。domain 無任何 `&mut` 修改既有紀錄的 API，只建立新值（V1 型別面）。

```rust
// ids.rs
pub struct Seq(pub u64);               // store 發出的全域單調序號；domain 唯一「先後」概念，取代時鐘
pub struct Digest(pub [u8; 32]);       // sha256(canonical_json)；Display 與 serde 表示皆為 64 字元小寫 hex
pub struct CommitId(String); pub struct TreeId(String); pub struct WorkDiffId(String); // 由 git port 提供（git patch-id 語意），domain 不 hash checkout bytes（§12.5）
pub struct NonEmptyString(String);
impl NonEmptyString { pub fn new(s: &str) -> Result<Self, DomainError> } // trim 後空 → Err；reject 無 reason 在型別層不可表達
impl StageId { pub const PLANNING: &'static str = "planning"; } // 建構 bootstrap planner StageId 時轉為 owned String

// claim.rs
pub struct Claim {
    pub id: ClaimId,
    pub issue: Option<String>,
    pub root: ClaimId,                       // root==id 表示 root claim（§12.6 root 成本彙總）
    pub parent: Option<ClaimId>,             // 子 claim／research claim 也是 Claim（P3／§5.4）
    pub repo: RepoId,
    pub target_branch: BranchName,
    pub spec: SpecVersionRef,                // { spec_id, version }
    pub authorization_version: u32,
    pub workflow: WorkflowIdentity,
    pub closure: Option<Closure>,
}
impl Claim {
    /// C1 的 authority：只由 spec 內容 digest 與授權內容 digest 組成。
    /// plan revision、PR snapshot、git 操作結果、tasks checkbox 都不在裡面 → 合法演進對它恆等。
    pub fn authority_digest(spec: &Spec, auth: &Authorization) -> Digest;
}

// closure.rs
pub enum Closure { Done(DoneRecord), Reject { reason: NonEmptyString, decided_by: DecisionId } }
pub struct DoneRecord {
    pub ship_candidate: ShipCandidateId,
    pub merge_operation: OperationId,
    pub merge_commit: CommitId,
    pub closing_operations: Vec<OperationId>,   // §7.4「必要 issue 操作」：plan.required_closing_operations 對應的成功 git 操作
}

// spec.rs
pub struct Spec {
    pub id: SpecId, pub version: u32,
    pub goal: String, pub scope: String, pub non_goals: Vec<String>, pub constraints: Vec<String>,
    pub acceptance_criteria: Vec<AcceptanceCriterion>,
    pub derived_from: Option<CandidateId>,       // P3：研究報告 blob candidate
    pub jev_fields: JevTypedFields,
}
impl Spec { pub fn validate(&self) -> Result<(), Vec<SpecError>>; pub fn content_digest(&self) -> Digest }
pub enum SpecError { CriterionIdEmpty, CriterionIdDuplicate(AcceptanceCriterionId), GherkinThenUnmapped { criterion: AcceptanceCriterionId, then: String } }
pub struct AcceptanceCriterion {
    pub id: AcceptanceCriterionId,               // stable；不用位置（§8.1）
    pub statement: String,
    pub verification: VerificationKind,
    pub gherkin: Vec<GherkinScenario>,           // optional；Then 必 map 回 criterion id
}
pub enum VerificationKind { MachineGate { gate: GateId }, Review { independence: IndependenceRequirement }, GitSnapshot { kind: SnapshotKind } }
pub struct GherkinScenario { pub title: String, pub given: Vec<String>, pub when: Vec<String>, pub then: Vec<(String, AcceptanceCriterionId)> }
pub struct JevTypedFields { pub task_class: Option<TaskClass>, pub sizing_inputs: Option<SizingInputs>, pub uncertainty: Option<String>, pub candidate_context: Option<String>, pub agent_model_context: Vec<AgentModel> }
impl JevTypedFields { pub fn completeness(&self) -> Completeness }   // Completeness 的唯一正式型別宣告見 §4.X（§8 v0.3.9）
pub struct SizingInputs { pub criteria_count: u32, pub touched_areas: Vec<String> }

// authorization.rs
pub struct AgentModel { pub harness: String, pub model: String }   // 訂閱不是身分（§17.1 lane）
pub struct Authorization {
    pub version: u32,
    pub allowed_agent_models: Vec<AgentModel>,        // 有序＝manager 選模順序（P2）；去重由建構子保證
    pub retry_limit: u32,
    pub adversarial_review_limit: u32,                 // 預設 8（§7.4／R22）
    pub allowed_git_operations: BTreeSet<GitOperationKind>,
    pub api_fallback: ApiFallback,                     // Forbidden | AllowedAfterSubscriptions（P2）
    pub auto_adopt_judgment: BTreeMap<JudgmentPoint, QualificationKey>,  // 逐判斷點＋該點被授權的 qualified key（§13.2 每點獨立、§13.3 先查 scope/version 再看授權、§13.4 hard downgrade）；這是 M1 唯一的「qualified key」事實，JEV 回覆的 key 必須等於它才可採用；裁決點見 §13
    pub independence: IndependenceRequirement,
    pub max_concurrent_jobs_global: u32,
    pub max_concurrent_jobs_per_subscription: u32,
    pub cancel_running_on_tighten: bool,               // §12.2 R2「由明確授權規則決定」；預設 false（裁決點）
    pub require_plan_review_on_risk: bool,             // §8 高 planning-risk 可要求獨立 plan review
    pub blocked_ask_after_secs: Option<u64>,           // §17.2「blocked 超過授權的時限才問主 agent」；None＝立即問。M1 domain 不算時間，只讀 facts.blocked_deadline_passed
}
impl Authorization { pub fn content_digest(&self) -> Digest }
impl Authorization { pub fn validate(&self) -> Result<(), DomainError> } // 重複 AgentModel 回 Err；反序列化不去重
pub enum IndependenceRequirement { None, DifferentAgentModel, DifferentHarness }
pub enum ApiFallback { Forbidden, AllowedAfterSubscriptions }

// budget.rs（§12.6 六段 ledger）
pub enum BudgetScope { Preparation, Round, Claim, Api }
pub enum BudgetOwner { Preparation(PreparationId), Claim(ClaimId), Round { claim: ClaimId, round: u32 }, Api { provider: String } }
pub struct Budget { pub id: BudgetId, pub scope: BudgetScope, pub owner: BudgetOwner, pub limit: Units }
impl Budget { pub fn new(..) -> Result<Self, DomainError> }  // scope 與 owner 變體必須一致
pub struct Units(pub u64);
pub enum LedgerKind { Estimate, Reserve, Bind, Usage, Settle, Release }
pub struct SettlementKey(String);   // "{job_id}:{attempt}:terminal"；DB UNIQUE → 重複 harvest 不重複扣款
pub struct LedgerEntry { pub id: LedgerEntryId, pub budget: BudgetId, pub reservation: ReservationId, pub kind: LedgerKind, pub amount: Units, pub job: Option<JobRef>, pub settlement_key: Option<SettlementKey>, pub seq: Seq }
pub fn ledger_apply(budget: &Budget, history: &[LedgerEntry], next: &LedgerEntry) -> Result<(), LedgerError>;
// 狀態鏈 Estimate→Reserve→Bind→Usage*→Settle→Release；跨 scope 不可轉記；Settle 同 key 第二次 → Err(DuplicateSettlement)；reserved+settled > limit → Err(Overspend)
pub struct Balance { pub limit: Units, pub reserved: Units, pub settled: Units, pub remaining: Units }
pub fn balance(budget: &Budget, history: &[LedgerEntry]) -> Balance;
pub fn root_cost(root: &ClaimId, claims: &[Claim], budgets: &[Budget], ledger: &[LedgerEntry]) -> Units;  // Σ root 及後代 claim 的 settled

// plan.rs
pub struct Plan {
    pub id: PlanId, pub claim: ClaimId, pub revision: u32,
    pub spec_version: u32,
    pub workflow: WorkflowIdentity,
    pub stages: Vec<Stage>,
    pub gate_pins: Vec<GatePin>,
    pub acceptance_mapping: BTreeMap<AcceptanceCriterionId, AcceptanceProducer>,
    pub merge_strategy: MergeStrategy,
    pub required_closing_operations: BTreeSet<GitOperationKind>,  // §7.4「必要 issue 操作」：如 CloseIssue／Archive；M1 fixture 多為空集合
    pub tasks: Vec<PlanTask>,                                      // tasks checkbox；不進 Stage::contract_digest、不進 gate identity、不進 authority（C1-#296 的建模：勾選＝新 revision、gate pin 不變＝§12.2 R4）
    pub planning_risk: PlanningRisk,
    pub skill_list_digest: Digest,                                 // 綁定 skill 清單 snapshot（§12.2 R12／V6）
    // 沒有 retry／next_action／position 欄位（§4-plan；deny_unknown_fields 擋輸入）
}
pub struct PlanTask { pub text: String, pub done: bool }
pub struct Stage { pub id: StageId, pub persona: Persona, pub inputs: Vec<StageInput>, pub outputs: Vec<StageOutput>, pub required_skill_digests: BTreeSet<Digest> }
impl Stage { pub fn contract_digest(&self) -> Digest }   // V4 的 stage contract digest；不含 tasks
pub enum StageInput { Spec, CurrentCandidate, ShipCandidate, ChildOutput(ChildName) }
pub enum StageOutput { Candidate, Evidence { gate: GateId }, Review, Plan }
pub enum AcceptanceProducer { Stage(StageId), ChildClaim(ChildName), GitSnapshot(SnapshotKind) }
pub struct GatePin { pub gate: GateId, pub revision: GateRevision }
impl GatePin { pub fn identity(&self) -> GateIdentity }   // digest(gate, revision)；不含 skill digest
pub struct PlanningRisk { pub sizing_not_green: bool, pub planner_uncertainty: bool, pub privileged_git_operation: bool, pub modifies_gate_infrastructure: bool, pub crosses_repo_or_domain: bool }
impl PlanningRisk { pub fn is_high(&self) -> bool }
pub enum PlanValidation { Valid, ValidLowConfidence { missing_jev_fields: Vec<&'static str> }, Invalid(Vec<PlanValidationError>) }
// PlanValidationError: 唯一正式型別宣告見 §4.X。
pub fn validate_plan(plan: &Plan, spec: &Spec, workflow: &Workflow) -> PlanValidation;   // §8 v0.3.9 四條機械驗證

// gate.rs
pub struct Gate { pub id: GateId, pub revision: GateRevision, pub how_to_execute: String, pub required_environment: String, pub evidence_surfaces: BTreeSet<Surface> }
impl Gate { pub fn identity(&self) -> GateIdentity }

// persona.rs
pub enum Persona { Planner, Builder, Reviewer }   // 恰三值（§8.4）

// skill.rs（§4A.1）
pub struct SkillListEntry { pub name: String, pub description: String, pub digest: Digest, pub validation: SkillValidation }  // Valid | Invalid { reason }
pub struct SkillListSnapshot { pub entries: Vec<SkillListEntry> /* 以 name 排序 */, pub scanned_seq: Seq }
impl SkillListSnapshot {
    /// 整份清單 digest：對「全部 entries（含 Invalid 及其驗證結果）」排序後 canonical_json 計算（§4A.1）。
    pub fn list_digest(&self) -> Digest;
    /// 可被 job 要求的 skill：只取 Valid（§9.6.1「不污染有效清單」是選取範圍，不是 digest 範圍）。
    pub fn valid_digests(&self) -> BTreeSet<Digest>;
}
pub struct JobSkillUsage { pub job: JobRef, pub skill_list_digest: Digest, pub used: Vec<(String, Digest)> }

// candidate.rs
pub enum CandidateIdentity {
    Git  { tree: TreeId, base: CommitId, work_diff: WorkDiffId },   // identity = (tree, base)；work_diff 是 surface
    Blob { content_hash: Digest, artifact_type: ArtifactType },     // 多檔：content_hash = manifest digest（輸入值）
}
pub struct Candidate {
    pub id: CandidateId,          // = Digest::of((claim, identity))：同 tree+base → 同 id；base 改 → 新 id
    pub claim: ClaimId,
    pub identity: CandidateIdentity,
    pub spec_version: u32,
    pub lineage: Lineage,
    pub accepted: Option<AcceptanceRecord>,   // Some 後整列不可變（V1，trigger）
}
pub struct Lineage { pub parent: Option<CandidateId>, pub origin: CandidateOrigin }
pub enum CandidateOrigin { JobOutput(JobRef), Resync { from: CandidateId, new_base: CommitId }, ConflictResolution { from: CandidateId, ship_candidate: ShipCandidateId }, ChildOutput(ClaimId), Imported }
pub struct AcceptanceRecord { pub by_job: JobRef, pub seq: Seq, pub checks: CandidateChecks }
pub struct CandidateChecks { pub commit_exists: bool, pub lineage_ok: bool, pub within_allowed_scope: bool, pub branch_rules_ok: bool, pub terminal_collected: bool }
impl AcceptanceRecord { pub fn new(..) -> Result<Self, DomainError> }  // 五項全 true 才可建構
pub enum Surface { WorkDiff, Base, Spec, Content, IntegrationTree }
// SubjectSurfaces: 唯一正式型別宣告見 §4.X。
impl Candidate { pub fn surfaces(&self, spec_digest: Digest) -> SubjectSurfaces }  // Git: WorkDiff/Base/Spec；Blob: Content/Spec

// ship_candidate.rs
pub enum MergeStrategy { MergeCommit, Squash, Rebase }
pub struct TargetTip { pub repo: RepoId, pub branch: BranchName, pub commit: CommitId }
pub struct ShipCandidate {
    pub id: ShipCandidateId,      // = Digest::of((source, expected_target, strategy))
    pub claim: ClaimId,
    pub source: CandidateId,
    pub expected_target: TargetTip,
    pub strategy: MergeStrategy,
    pub result_tree: TreeId,      // 由 GitHistoryPort::merge_preview 得到（merge driver 自動 three-way 結果）
    pub conflict: Option<ConflictInfo>,   // { hunks: Vec<ConflictHunk { file, start, end }> }
    pub created_seq: Seq,
}
impl ShipCandidate { pub fn surfaces(&self, src: &Candidate, spec_digest: Digest) -> SubjectSurfaces }  // 含 IntegrationTree=result_tree、Base=expected_target.commit、WorkDiff、Spec
/// V8 ship 綁定（§7「ship 綁定 = source candidate + expected target tip + merge strategy + resulting tree identity + required gate evidence + applicable final approval」）。
/// 它同時就是 merge 的 intent（§11「merge 必帶 expected source、expected target、merge strategy、tested result」）：不另設 MergeIntent 名稱（P1）。
/// 只由 ship_eligibility 建構（欄位私有，getter 唯讀）。
pub struct ShipBinding {
    ship_candidate: ShipCandidateId,
    source: CandidateId,
    source_commit: CommitId,                     // expected source（由 git.commit_of_candidate 取得）
    expected_target: TargetTip,
    strategy: MergeStrategy,
    expected_result: ExpectedResult,             // ResultTree(result_tree)：squash/rebase 只能預期 tree；MergeCommit 亦以 tree 為受測結果
    integration_evidence: Vec<EvidenceId>,       // 每個 required integration gate 一筆 Pass 且 Applicable
    approval: DecisionId,                        // FinalApproval（非 conflict 路徑直接引用原紀錄）或 DerivedApproval（只有 conflict flow 會有）
    approval_applicability: ApprovalApplicability,   // Reusable 或 ReusableByLineage（待確認，§13.1）
}
impl ShipBinding { pub fn ship_candidate(&self) -> &ShipCandidateId; pub fn expected_target(&self) -> &TargetTip; pub fn expected_result(&self) -> &ExpectedResult; /* 其餘 getter */ }
pub enum ShipEligibility { Eligible(ShipBinding), NotEligible(Vec<ShipBlocker>) }
// ShipBlocker: 唯一正式型別宣告見 §4.X。
pub fn ship_eligibility(facts: &ClaimFacts, sc: &ShipCandidate, source_commit: CommitId, evals: &[AcceptanceCriterionEvaluation]) -> ShipEligibility;
pub enum ApprovalApplicability {
    Reusable,                                            // work_diff、spec_version、source candidate 三者皆等於核准時綁定值 ∧ integration 全 Pass
    ReusableByLineage { via: Vec<CandidateId> },         // 三者中只有 source candidate 不同，且 src 是核准綁定 candidate 經 Resync 鏈的後代、work_diff 相同（§12.2 R8「base 改、work-diff 不改 → 新 candidate；review 可沿用」）；待確認（§13.1）
    NeedsRenewal(ApprovalRenewalReason),
}
pub enum ApprovalRenewalReason { WorkDiffChanged, SpecChanged, SourceCandidateChanged { lineage: LineageRelation }, GateNotPassed(GateIdentity) }
pub enum LineageRelation { ResyncDescendant, ConflictResolutionDescendant, Unrelated }
/// P4／§12.3：approval 綁 (work_diff, spec_version, source candidate)；target 前進不在輸入。
/// 四種結果（§11 `s12_3_approval_applicability_four_cases`）：
///   work_diff 不同 → NeedsRenewal(WorkDiffChanged)（conflict resolution 子代也走這條：其沿用只能經 DerivedApproval，見 §9.6）
///   spec_version 不同 → NeedsRenewal(SpecChanged)
///   source candidate 不同、work_diff／spec 相同：ResyncDescendant → ReusableByLineage；其他 → NeedsRenewal(SourceCandidateChanged{lineage})
///   三者相同：integration 全 Pass → Reusable；否則 NeedsRenewal(GateNotPassed)
pub fn approval_applicability(approval: &FinalApproval, src: &Candidate, lineage: &[Candidate], spec_version: u32, integration_all_pass: Result<(), GateIdentity>) -> ApprovalApplicability;
pub struct DiffRegion { pub file: String, pub start: u32, pub end: u32 }   // 行號閉區間
pub struct ResolutionDiff { pub regions: Vec<DiffRegion> }
pub enum ResolutionSurface { WithinHunks, OutsideHunks { first_violation: DiffRegion } }
/// P4 v0.3.10 機械定義：WithinHunks ⇔ ∀ region ∈ resolution.regions, ∃ hunk ∈ hunks: hunk.file == region.file ∧ hunk.start <= region.start ∧ region.end <= hunk.end。
/// 「完全落在」是逐區段的包含關係：部分重疊（region [10,30] vs hunk [20,40]）、跨檔（同區段不同檔）、resolution 為空集合以外的任何不包含情形都是 OutsideHunks；OutsideHunks 一律走重新核准、不問 JEV。
pub fn resolution_within_hunks(resolution: &ResolutionDiff, hunks: &[ConflictHunk]) -> ResolutionSurface;

// evidence.rs
pub struct Evidence {
    pub id: EvidenceId, pub claim: ClaimId,
    pub subject: EvidenceSubject,              // Candidate(CandidateId) | ShipCandidate(ShipCandidateId) | Spec(SpecVersionRef)
    pub producer: EvidenceProducer,            // Gate { identity: GateIdentity } | Reviewer { round: u32 }（§4A：只有 gate／reviewer）
    pub criteria: BTreeSet<AcceptanceCriterionId>,   // 只以 stable ID 引用（§8.1）
    pub required_surfaces: BTreeMap<Surface, Digest>, // 產出當下的 surface 值；applicability 以值比對（V2）
    pub verdict: EvidenceVerdict,              // Pass | Fail { findings: Vec<Finding> }
    pub origin: JobRef,                        // 必填
    pub provenance: Provenance,                // agent_model、persona、workflow_kind、candidate_origin —— 不進 applicability（V3）
    pub freshness: Option<FreshnessRule>,      // 明確 freshness 規則（V2）；M1 只有 ValidUntilSeq(Seq)
    pub accepted: bool,
}
impl Evidence { pub fn new(.., origin_persona: Persona, ..) -> Result<Self, DomainError> }  // origin persona == Builder → Err（C4 #379：builder 自述不是 evidence）
pub struct Finding { pub id: String, pub disposition: FindingDisposition }
pub enum FindingDisposition { Repair, ReReview, SpecIssue, Dismissed { reason: NonEmptyString } }   // SpecIssue 為 graft：§4.3「屬程式缺陷或 spec 問題」第三出口
pub struct Provenance { pub agent_model: AgentModel, pub persona: Persona, pub workflow_kind: WorkflowKind, pub candidate_origin: Option<CandidateOrigin> }
pub enum Applicability { Applicable, NotApplicable(NotApplicableReason) }
pub enum NotApplicableReason { NotAccepted, SubjectMismatch, SurfaceChanged(Surface), GateNotPinned(GateIdentity), FreshnessExpired }
/// V2：輸入恰四項；不吃 Provenance、Workflow、Persona、StageId
pub fn evidence_applicability(ev: &Evidence, subject: &EvidenceSubject, current: &SubjectSurfaces, pins: &[GateIdentity]) -> Applicability;

// snapshot.rs
pub enum SnapshotKind { GitTargetTip, PullRequest, Quota, AgentCapability, ProviderStatus, SkillList }
pub enum FreshnessClass { ResourceRace, Correctness }   // §12.4
impl SnapshotKind { pub fn freshness_class(&self) -> FreshnessClass }  // Quota/AgentCapability/ProviderStatus → ResourceRace；GitTargetTip/PullRequest/SkillList → Correctness
pub enum SnapshotBody {
    GitTargetTip(TargetTip),
    PullRequest { number: u64, head: CommitId, reviews: Vec<String>, comments: Vec<String>, state: String },
    Quota(SubscriptionAvailability),
    AgentCapability { available: Vec<AgentModel> },
    ProviderStatus { provider: String, healthy: bool },
    SkillList(SkillListSnapshot),
}
pub struct Snapshot { pub id: SnapshotId, pub kind: SnapshotKind, pub observed_seq: Seq, pub body: SnapshotBody }
impl Snapshot { pub fn new(kind, seq, body) -> Result<Self, DomainError> }  // kind 與 body 變體必須一致；壞 observation 在此被拒，不持久化

// job.rs
pub enum Shell { Bash, PowerShell }   // §12.6
pub struct JobRef { pub job: JobId, pub attempt: u32 }
pub struct InputManifest { pub skill_list_digest: Digest, pub required_skill_digests: BTreeSet<Digest>, pub seed_inputs: BTreeMap<String, Digest>, pub candidate_input: Option<CandidateId>, pub ship_candidate_input: Option<ShipCandidateId>, pub memory_bundle: Option<Digest> }
impl InputManifest { pub fn new(.., list: &SkillListSnapshot) -> Result<Self, DomainError>; pub fn digest(&self) -> Digest }
// V6：每個 required skill 必須在 list.entries 中存在且 validation == Valid：
//   不存在 → Err(RequiredSkillMissing{name})；存在但 Invalid → Err(RequiredSkillInvalid{name, reason})（§9.6「格式壞掉的 skill 不得靜默吞掉」、「必備 skill 不能省略」）
//   第 4 段遇到 Err → Blocked{RequiredSkillInvalid{name}}／Blocked{RequiredSkillMissing{name}}（doctor 類；不派 job）
pub struct RuntimeEnvelope { pub runtime_instance_id: String, pub pid: u64, pub process_start_time: u64, pub process_group_id: u64, pub nonce: String }  // §11.4；M1 只存
pub enum JobState { Ready, Launched(RuntimeEnvelope), Terminal { collected: bool } }
// Job: 唯一正式型別宣告見 §4.X（包含 last_runtime_envelope）。
pub struct JobResultBinding { pub job: JobRef, pub stage_contract_digest: Digest, pub input_manifest_digest: Digest, pub runtime_instance_id: String, pub resolved_agent_model: AgentModel }  // V4 六欄（JobRef 佔兩欄）
pub enum JobOutcome { Completed { payload: serde_json::Value }, Failed(FailureClass) }
pub struct JobResult { pub binding: JobResultBinding, pub outcome: JobOutcome, pub used_skills: Vec<(String, Digest)>, pub result_seq: Seq }
pub enum ResultAcceptance { Applied, HistoryOnly(Vec<BindingMismatch>) }
pub enum BindingMismatch { JobId, Attempt, StageContract, InputManifest, RuntimeInstance, AgentModel }
pub fn accept_job_result(job: &Job, result: &JobResult) -> ResultAcceptance;   // 六欄全吻合才 Applied；payload 不含 hash 不算錯；AgentModel mismatch → 該 attempt 視為 ContractViolation
pub enum FailureClass { RateLimited, WeeklyQuotaLow, WeeklyQuotaExhausted, Capacity, Auth, Sandbox, ExecutorConfig, ModelUnavailable, ModelMismatch, ContractViolation, OutputInvalid, Timeout, ProcessCrash, InputMutation, BranchMutation, Unknown }
pub enum Recovery { Retry, Reassign, Wait(WaitingCondition), Semantic, Blocked }
impl FailureClass { pub fn recovery(&self) -> Recovery }
// RateLimited→Wait(RateLimitRetryAfter)；WeeklyQuotaLow/Exhausted/Capacity→Reassign；Auth/Sandbox/ExecutorConfig→Blocked（doctor）；ModelUnavailable/ModelMismatch→Reassign；Timeout/ProcessCrash→Retry；ContractViolation/OutputInvalid/InputMutation/BranchMutation/Unknown→Semantic（不換模型掩蓋）
pub enum RuntimeEvent { CoreRestart, DaemonRestart, ConfirmedAbsent }
pub fn generation_after(current: u32, ev: &RuntimeEvent) -> u32;   // Core/DaemonRestart 恆等（§12.2 第 13 列）；ConfirmedAbsent +1
pub enum Liveness { Impossible(LivenessReason), Unknown }
pub fn liveness(env: &RuntimeEnvelope, current_instance: &str) -> Liveness;  // 不同 instance → Impossible；同 instance → Unknown（不得只靠 PID）
pub struct LaunchRecheck { pub job_current: bool, pub authorization_applies: bool, pub agent_model_eligible: bool, pub reservation_valid: bool, pub pinned_snapshots_present: bool }
impl LaunchRecheck { pub fn may_launch(&self) -> Result<(), Vec<LaunchRefusal>> }   // §11 Launch TOCTOU 五條件

// git_operation.rs
pub enum GitOperationKind { FormShipCandidate, CreatePullRequest, Merge, CloseIssue, Archive, CreateCandidateRef, RecycleCandidateRef, DeleteBranch }
pub enum ExpectedResult { MergeCommit(CommitId), ResultTree(TreeId) }
pub struct MergeReceipt { pub commit: CommitId, pub tree: TreeId, pub strategy_used: MergeStrategy }
pub struct GitOperation {
    pub id: OperationId, pub claim: ClaimId, pub kind: GitOperationKind,
    pub expected_source: Option<CommitId>, pub expected_target: Option<TargetTip>,
    pub strategy: Option<MergeStrategy>, pub expected_result: Option<ExpectedResult>,
    pub ship_candidate: Option<ShipCandidateId>,     // Merge 必填
    pub requested_seq: Seq, pub result: Option<GitOperationResult>,   // Some 後不可變；None = pending（含「已送出但結果未知」）
}
impl GitOperation { pub fn merge(id, claim, binding: &ShipBinding, seq) -> GitOperation }   // Merge 只能由 ShipBinding 建（expected_source/target/strategy/expected_result 全部來自綁定）
/// 「結果」只有兩種：provider 回報的 receipt，或 provider 明確回報的 definitive failure。
/// timeout、連線中斷、回應遺失、程序崩潰都不是結果：此型別無法表達它們（編譯期），store 的 record_git_operation_result 只收本型別；
/// 遇到模糊結果，列保持 result=None（pending），由每輪推導以 find_by_expected_result 重查（§9.5；§11「對帳可重入：紀錄遺失以 operation id／expected result 重查，不重做 merge」）。
pub enum GitOperationResult {
    Succeeded { receipt: Option<MergeReceipt>, ship_candidate: Option<ShipCandidateId>, pr_number: Option<u64>, completed_seq: Seq },
    Failed { failure: GitOperationFailure, completed_seq: Seq },
}
pub enum GitOperationFailure { ExpectedTargetMismatch { actual: CommitId }, ExpectedSourceMissing, Conflict, ProviderRejected { code: String, message: String }, NotAuthorized }   // 全部是 provider 明確回報的 definitive failure；沒有 Timeout／Unknown 變體
pub struct OutcomeUnknown;   // GitOperationPort::execute 的 Err：操作已送出但無法得知結果 → 不寫 result，保持 pending
pub enum MergeReconciliation { Done { merge_commit: CommitId }, TreeMismatch { expected: TreeId, actual: TreeId }, StrategyMismatch { expected: MergeStrategy, actual: MergeStrategy }, NotInHistory, ReceiptMissingRecovered { merge_commit: CommitId }, Pending }
pub fn reconcile_merge(op: &GitOperation, sc: &ShipCandidate, history: &dyn GitHistoryPort) -> MergeReconciliation;   // §11 兩步；可重入；五種結果列舉見 §9.5

// merge_queue.rs（critical section 由 is_head 推導，無狀態）
pub struct MergeQueueKey { pub repo: RepoId, pub branch: BranchName }
pub struct MergeQueueEntry { pub claim: ClaimId, pub ready_seq: Seq }
pub struct MergeQueue { pub key: MergeQueueKey, pub entries: Vec<MergeQueueEntry> }   // 依 ready_seq 升冪
pub enum MergeQueueEvent { ClaimReady { claim: ClaimId, seq: Seq }, HeadMerged { claim: ClaimId, ready_seq: Seq }, ClaimClosed(ClaimId), ClaimNotReady(ClaimId) }
pub fn merge_queue_apply(q: &MergeQueue, ev: &MergeQueueEvent) -> Result<(MergeQueue, bool), MergeQueueEvent>;
pub struct MergeQueueView { pub position: Option<usize>, pub is_head: bool, pub ahead: Vec<ClaimId>, pub current_tip: CommitId }
impl MergeQueue { pub fn view_for(&self, claim: &ClaimId, tip: CommitId) -> MergeQueueView }

// decision.rs（§12.1 decisions；§4.2 主 agent 決定不可改寫）
pub struct FinalApproval { pub work_diff: WorkDiffId, pub spec_version: u32, pub source_candidate: CandidateId }
pub struct Decision { pub id: DecisionId, pub claim: Option<ClaimId>, pub kind: DecisionKind, pub seq: Seq }
pub enum DecisionKind {
    FinalApproval(FinalApproval),
    DerivedApproval { original: DecisionId, new_source: CandidateId, resolution_diff: Digest, reviewer_evidence: EvidenceId, judgment: JudgmentId, authorization_version: u32 },  // P4 六綁定；只在 conflict flow 的 WithinHunks 路徑建立（§9.6）：new_source 是 ConflictResolution 子代、resolution_diff 非空、judgment 是已 Adopted 的 ConflictResolutionScope 判斷。非 conflict 路徑不建此紀錄
    Reject { reason: NonEmptyString },
    SpecAdopted { spec: SpecVersionRef, derived_from: Option<CandidateId> },
    PlanAdopted { plan: PlanId, revision: u32, plan_review: Option<EvidenceId> },
    AuthorizationChanged { version: u32 },
    ChildClaimAuthorized { child: ClaimId },
    BlockedResolved { reason_resolved: String },
    FindingDispositionOverride { evidence: EvidenceId, finding: String, disposition: FindingDisposition },
}

// judgment.rs（M1 最小集；§13.3 真值表）
pub enum JudgmentPoint { ClaimOrSkip, TaskTypeAndDefaultWorkflow, SizingAndUsageForecast, AgentModelSelection, ReviewFindingClassification, FailureClassification, PrCommentBlocking, CostControlOptionEvaluation, ModelCapabilityEvidence, ConflictResolutionScope }
pub struct QualificationKey { pub model_rev: String, pub criteria_rev: String, pub schema_rev: String, pub domain: String, pub dataset_rev: String }   // §13.2 五成分
pub enum JudgmentInput { TaskClass(JevTypedFields), Sizing(JevTypedFields), AgentSelection { persona: Persona, eligible: Vec<AgentModel> }, Finding(Finding), Failure(FailureClass), ConflictScope { ship_candidate: ShipCandidateId, resolution: ResolutionDiff, hunks: Vec<ConflictHunk> }, Opaque(serde_json::Value) }
pub struct JudgmentRequest { pub point: JudgmentPoint, pub claim: Option<ClaimId>, pub input: JudgmentInput }
pub enum JudgmentReply { Answer { value: serde_json::Value, qualification: QualificationKey }, Unavailable, NotQualified }
pub enum AskReason { Unavailable, NotQualified, KeyMismatch { authorized: QualificationKey, replied: QualificationKey }, NotAuthorized, NoDeterministicRule }
pub enum JudgmentOutcome { Adopted, Fallback, AskMainAgent(AskReason) }
/// qualified key 的唯一事實來源是 auth.auto_adopt_judgment[point]（§13.3「先檢查該判斷點 qualification scope/version，qualified 且授權允許才採用」）
pub fn promote(reply: &JudgmentReply, auth: &Authorization, point: JudgmentPoint) -> JudgmentOutcome;
pub struct Judgment { pub id: JudgmentId, pub request: JudgmentRequest, pub reply: JudgmentReply, pub outcome: JudgmentOutcome, pub seq: Seq }

// preparation.rs（P3：不是 claim、無 job 入口；M1 只有純資料，邏輯在 M7）
pub struct Preparation { pub id: PreparationId, pub spec_draft: Spec, pub budget: BudgetId }   // 只為 BudgetOwner::Preparation 與 preparations 表的 roundtrip 存在

// resource.rs（§17.2 八列純函式）
pub struct SubscriptionAvailability { pub subscription: String, pub agent_model: AgentModel, pub weekly_remaining_pct: Option<u8>, pub five_hour_exhausted: bool, pub rate_limited_retry_after_secs: Option<u64>, pub credential_ok: bool, pub cli_present: bool }
pub enum AvailabilityDecision { Available, AvailableQuotaUnknown, SkipToNext, TemporarilyUnavailable, WaitingOnly { retry_after_secs: Option<u64> }, UnavailableDoctor }
pub fn decide_availability(obs: &SubscriptionAvailability) -> AvailabilityDecision;
pub struct ResourceFacts { pub subscriptions: Vec<SubscriptionAvailability>, pub api_budget_remaining: Units, pub running_jobs_global: u32, pub running_jobs_per_subscription: BTreeMap<String, u32>, pub workspace_capacity: u32 }

// `running_jobs_per_subscription` 以 agent harness 為 key；M1 一個 harness 對應一個 subscription。

// facts.rs 的 ClaimFacts 是推導唯一輸入，由 store 組裝且為純資料；唯一正式型別宣告見 §4.X。
// facts.rs 是純資料：沒有任何推導、沒有 derive_next_step；它與 next_step.rs 的型別層同屬 WP7，testkit（WP8）之後才有七段實作（WP9）。

// next_step.rs
pub enum Derivation { Close(Closure), Continue(NextStep) }
pub struct NextStep { actions: Vec<NextAction> /* 建構子保證非空；first() 必 Some */, pub diagnostics: Vec<Diagnostic>, pub trace: DerivationTrace }
impl NextStep { pub fn new(first: NextAction, rest: Vec<NextAction>, ..) -> NextStep; pub fn actions(&self) -> &[NextAction] }   // Vec1 風格：無法建構空 actions
pub enum NextAction { ReadyJob(ReadyJob), Waiting(WaitingCondition), Blocked { reason: BlockedReason }, AskMainAgent(Question), GitOperation(GitOperationIntent) }
pub struct ReadyJob { pub stage: StageId, pub persona: Persona, pub attempt: u32, pub agent_model: AgentModel, pub input: InputManifest, pub stage_contract_digest: Digest, pub estimated_units: Units }
pub enum WaitingCondition { RateLimitRetryAfter { subscription: String, retry_after_secs: Option<u64> }, WindowReset { subscription: String }, WeeklyReset { subscription: String }, MergeQueueTurn { ahead: Vec<ClaimId> }, ChildClaims(Vec<ClaimId>), GitOperationPending(OperationId), RunningJob(JobRef), ExternalSnapshot(SnapshotKind), AgentCapacity, WorkspaceCapacity }
// BlockedReason: 唯一正式型別宣告見 §4.X。
pub enum Question { ApproveSpecChange { evidence: EvidenceId }, ResolveBlocked(BlockedReason), FinalApproval(ShipCandidateId), ConflictScopeNeedsApproval(ShipCandidateId), RejectOrAdjustAuthorization(GitOperationKind), JudgmentFallback(JudgmentPoint), ApproveChildClaim(ChildName), FindingDisposition { evidence: EvidenceId, finding: String } }
pub enum Diagnostic { NonApplicableEvidence { evidence: EvidenceId, reason: NotApplicableReason }, ResourcePolicy(String), DefinitionLowConfidence(Vec<&'static str>), HistoryOnlyResult(JobRef, Vec<BindingMismatch>) }
// DerivationTrace: 唯一正式型別宣告見 §4.X；queue_event／derived_approval 由 store 在 admit 時套用。
pub struct AcceptanceCriterionEvaluation { pub id: AcceptanceCriterionId, pub verdict: CriterionVerdict }
pub enum CriterionVerdict { Satisfied { evidence: EvidenceId }, Failed { evidence: EvidenceId, dispositions: Vec<FindingDisposition> }, Missing, Unknown(UnknownReason) }

// replacement_fence.rs（C9；§19 流程 2→4→6→7：fence → stop legacy → post-shutdown 第二次 authority scan → 皆為 0 → 才允許 delete）
pub enum FenceState { NotEstablished, Established }
pub struct ReplacementFence {
    pub state: FenceState,
    pub legacy_stopped: bool,                       // StopLegacy 之後為 true；之後任何 WriterRestart 使其回 false
    pub clean_scan_after_stop: bool,                // 最後一次 StopLegacy 之後是否已有一次「全零」的 AuthorityScan；StopLegacy／WriterRestart／LegacyCreateClaim 都把它清為 false
    pub legacy_claims: BTreeMap<String, bool /* terminal */>,
    pub pending_attempts: u32, pub unreconciled_git_ops: u32,   // 第 7 步四項之二；M1 以事件注入
    pub live_writers: BTreeSet<String>,
}
pub enum FenceEvent { AuthorityScan, LegacyCreateClaim { id: String, by: String }, Establish, StopLegacy, WriterWrite { writer: String }, WriterRestart { writer: String }, WriterStopped { writer: String }, AttemptSettled, GitOpReconciled, RequestDestructiveDelete }
pub enum FenceOutcome { Scanned { clean: bool }, Stop { non_terminal: Vec<String>, attempts: u32, git_ops: u32, writers: Vec<String> }, CreateAccepted, CreateRejected, WriteRejected, Stopped, DeleteAllowed, DeleteRefused(DeleteRefusal) }
pub enum DeleteRefusal { FenceNotEstablished, LegacyNotStopped, NoScanAfterStop, NonTerminalClaims, AttemptsPending, GitOpsUnreconciled, WritersAlive }
/// Destructive cutover invariant（§19）：DeleteAllowed ⇔ Established ∧ legacy_stopped ∧ clean_scan_after_stop ∧ live_writers 空。
/// 「最近一次 scan 乾淨」不夠：scan 必須在最後一次 StopLegacy 之後。型別上不存在「刪 claim」outcome；legacy_claims 鍵集合單調不減。
pub fn fence_apply(f: &ReplacementFence, ev: &FenceEvent) -> (ReplacementFence, FenceOutcome);

// ports.rs（恰三個 trait）；GitHistoryPort 唯一正式型別宣告見 §4.X。
pub trait GitOperationPort { fn execute(&mut self, op: &GitOperation) -> Result<GitOperationResult, OutcomeUnknown>; }  // Merge：執行前比對 tip == expected_target.commit，不等 → Ok(Failed{ExpectedTargetMismatch}) 且 target 不變；Err(OutcomeUnknown) = 已送出但結果不明，呼叫端不得寫 result
pub trait JudgmentPort { fn ask(&self, request: &JudgmentRequest) -> JudgmentReply; }  // 純查詢：同 request 必同 reply；無副作用。沒有 qualification()：qualified key 不由 JEV 自報，只來自 Authorization
pub struct DeterministicFallback;   // ask → Unavailable
```

不變式在型別上的表達摘要：
- **V1**：domain 無修改既有紀錄的 API；store 只有 insert／一次性 accept／一次性 close；SQLite trigger 擋 UPDATE／DELETE（§5）。
- **V2**：`evidence_applicability` 簽名恰四項；`required_surfaces` 存 digest 值，以值比對，不以事件推斷。
- **V3**：`Provenance` 不是任何 applicability 函式的參數。
- **V4**：`JobResultBinding` 六欄＋`accept_job_result`。
- **V5**：`Workflow` 無 runtime 欄位＋`deny_unknown_fields`；`independence` 只有 enum。
- **V6**：`InputManifest::new` 要求 required skill 存在且 Valid；`Job` 無 skill path 欄位。
- **V7**：`projection.rs` 只讀 `NextStep`；`notifications` 只有 `cursor_seq`，無可 reduce 的 state。
- **V8**：`ShipBinding` 只由 `ship_eligibility` 建（欄位私有）；`GitOperation::merge` 只吃 `ShipBinding`；`GitOperationResult` 無法表達模糊結果；done 只看 `MergeReconciliation::{Done, ReceiptMissingRecovered}`。
- **P4**：`DerivedApproval` 只能由 conflict flow 的 `WithinHunks` 路徑產生；store trigger 要求其 judgment 列為已 Adopted 的 `conflict_resolution_scope` 且 resolution diff 非空。
- **done／reject**：`Closure` 恰兩變體；`Reject.reason: NonEmptyString`。
- **非空下一步**：`NextStep::new(first, rest, ..)` 無法建構空 actions。

---

### 4.X M1 additive 型別定稿

以下宣告補齊 M1 實作新增的型別或欄位；同名型別僅在本節保留一份正式宣告。代數記法區塊同樣是正式型別宣告，列出實作公開型別的 variants、fields 與序列化形狀。`DefinitionStatus` 的 Deserialize 以 wire struct 驗證 `low_confidence` 欄名，`Completeness` 的 Deserialize 只接受規格定義的 JEV 欄位名。

```rust
impl JevTypedFields {
    pub fn completeness(&self) -> Completeness;
}

impl Authorization {
    pub fn validate(&self) -> Result<(), DomainError>;
}

pub fn ledger_apply(
    budget: &Budget,
    history: &[LedgerEntry],
    next: &LedgerEntry,
) -> Result<(), LedgerError>;

impl StageId {
    pub const PLANNING: &'static str = "planning";
}

pub fn merge_queue_apply(q: &MergeQueue, ev: &MergeQueueEvent) -> Result<(MergeQueue, bool), MergeQueueEvent>; // Ok((queue, true)) applied; Ok((queue, false)) already processed; Err(HeadMerged) means head mismatch

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "snake_case")]
pub enum FanIn {
    AllOf { of: BTreeSet<FanInSet> },
}

pub trait GitHistoryPort {
    fn tip(&self, repo: &RepoId, branch: &BranchName) -> CommitId;
    fn contains(&self, repo: &RepoId, branch: &BranchName, commit: &CommitId) -> bool;
    fn tree_of(&self, commit: &CommitId) -> Option<TreeId>;
    fn parents(&self, commit: &CommitId) -> Option<Vec<CommitId>>; // direct parents; unknown commit returns None
    fn relation_to_tip(&self, repo: &RepoId, branch: &BranchName, commit: &CommitId) -> Relation;
    fn merge_preview(&self, target: &TargetTip, source: &CommitId, strategy: MergeStrategy) -> MergePreview;
    fn find_by_expected_result(&self, repo: &RepoId, branch: &BranchName, expected_target: &CommitId, expected_source: Option<&CommitId>, strategy: MergeStrategy, expected: &ExpectedResult) -> Option<CommitId>;
    fn commit_of_candidate(&self, candidate: &CandidateIdentity) -> Option<CommitId>;
    fn resolution_diff(&self, auto_merge: &TreeId, resolved: &TreeId) -> ResolutionDiff;
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ChildClaimFact {
    pub id: ClaimId,
    pub name: ChildName,
    pub closure: Option<Closure>,
    pub terminal_candidate: Option<CandidateId>,
}

/// §6.3 定義檢查的失敗原因；`CriterionVerdict::Unknown` 使用此型別。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DefinitionProblem {
    SpecInvalid, SpecStale, AuthorizationVersionMismatch, PlanMissing, PlanStale, PlanInvalid,
    GatePinUnresolved, SkillSnapshotMissing, WorkflowMismatch,
}
pub type UnknownReason = DefinitionProblem;

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]   // Deserialize 以 wire struct 手寫（low_confidence 為 &'static str，欄位名白名單）
pub struct DefinitionStatus {
    pub ok: bool,
    pub problems: Vec<DefinitionProblem>,
    pub low_confidence: Vec<&'static str>,
}

/// §6.5 第 4 段找出的可產出者（授權與排程前）
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Producer {
    Stage { stage: StageId, input: StageInput, reason: ProduceReason },
    WaitChildren(Vec<ClaimId>),
    WaitGit(OperationId),
    WaitQueueTurn,
    Ask(Question),
    Git(GitOperationIntent),
    EnqueueMergeQueue,
    Close(DoneRecord),
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum GitOperationIntent {
    FormShipCandidate {
        source: CandidateId,
        source_commit: CommitId,
        target: TargetTip,
        strategy: MergeStrategy,
    },
    Merge(ShipBinding),
    CreatePullRequest { source: CandidateId },
    CreateCandidateRef,
    RecycleCandidateRef,
    DeleteBranch,
    CloseIssue,
    Archive,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ShipBlocker {
    CriterionNotSatisfied(AcceptanceCriterionId),
    IntegrationEvidenceMissing(GateIdentity),
    IntegrationEvidenceFailed(EvidenceId),
    IntegrationEvidenceNotApplicable(EvidenceId),
    SourceCandidateMissing,
    ApprovalMissing,
    ApprovalNeedsRenewal(ApprovalRenewalReason),
    NotQueueHead,
    TargetMoved { expected: CommitId, actual: CommitId },
    Conflict,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PlanValidationError {
    CriterionWithoutId,
    CriterionUnmapped(AcceptanceCriterionId),
    AutomatedCriterionNotPinned(AcceptanceCriterionId),
    ReviewCriterionWithoutIndependence(AcceptanceCriterionId),
    GherkinThenUnmapped { criterion: AcceptanceCriterionId, then: String },
    SpecVersionMismatch,
    WorkflowMismatch,
    StageIdDuplicate(StageId),
    UnknownStageInMapping(StageId),
    BindingCriterionUnknown(AcceptanceCriterionId),
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BlockedReason {
    SpecContradiction(String),
    DefinitionUnresolved(Vec<DefinitionProblem>),
    JobRecoveryBlocked(FailureClass),
    InputManifestUnavailable,
    AdversarialReviewExhausted { rounds: u32 },
    RetryExhausted(StageId),
    AuthorizationInsufficient(GitOperationKind),
    NoEligibleAgentModel,
    BudgetExhausted(BudgetScope),
    MergeResultMismatch(MergeReconciliation),
    RequiredSkillInvalid { name: String },
    RequiredSkillMissing { name: String },
    NoLegalPath { diagnostics: Vec<Diagnostic> },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SubjectSurfaces {
    pub surfaces: BTreeMap<Surface, Digest>,
    pub observed_seq: Seq,
}

impl SubjectSurfaces {
    pub fn new(surfaces: BTreeMap<Surface, Digest>, observed_seq: Seq) -> Self;
}

// Full ClaimFacts shape; added Option fields accept serialized facts without those keys.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ClaimFacts {
    pub claim: Claim,
    pub spec: Spec,
    pub spec_latest_version: u32,
    #[serde(default)]
    pub latest_spec: Option<Spec>,
    pub authorization: Authorization,
    pub authorization_latest_version: u32,
    #[serde(default)]
    pub latest_authorization: Option<Authorization>,
    pub plan: Option<Plan>,
    pub workflow: Workflow,
    pub gates: Vec<Gate>,
    pub candidates: Vec<Candidate>,
    pub ship_candidates: Vec<ShipCandidate>,
    pub evidence: Vec<Evidence>,
    pub jobs: Vec<Job>,
    pub pending_results: Vec<JobResult>,
    pub git_operations: Vec<GitOperation>,
    pub snapshots: BTreeMap<SnapshotKind, Snapshot>,
    pub observed_seq: Seq,
    pub decisions: Vec<Decision>,
    pub judgments: Vec<Judgment>,
    pub ledger: Vec<LedgerEntry>,
    pub budgets: Vec<Budget>,
    pub children: Vec<ChildClaimFact>,
    pub merge_queue: MergeQueueView,
    pub resources: ResourceFacts,
    pub blocked_deadline_passed: bool,
    pub current_runtime_instance_id: String,
}

// Job retains the most recent runtime binding after state transitions to Terminal.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Job {
    pub r#ref: JobRef,
    pub claim: ClaimId,
    pub stage: StageId,
    pub persona: Persona,
    pub agent_model: AgentModel,
    pub shell: Shell,
    pub stage_contract_digest: Digest,
    pub input: InputManifest,
    pub reservation: ReservationId,
    pub generation: u32,
    pub state: JobState,
    pub last_runtime_envelope: Option<RuntimeEnvelope>,
    pub current: bool,
}

```

```rust
/// §4 JevTypedFields::completeness() 的結果；Deserialize 以 wire struct 手寫（deny_unknown_fields）
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Completeness {
    Complete,
    Incomplete { missing: Vec<&'static str> },
}

/// §6.5 第 4 段產出者的理由
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProduceReason {
    Initial,
    AlreadyRunning,
    SemanticRepair { failed_attempt: JobRef },
    ConflictResolutionReview { resolution: CandidateId },
    IntegrationRepair { evidence: EvidenceId },
    Retry,
    Reassign,
}

/// §6.6 第 5 段套用授權後的產出者
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum AuthorizedProducer {
    Stage { stage: StageId, input: StageInput, reason: ProduceReason, attempt: u32, agent_model: AgentModel,
            input_manifest: InputManifest, stage_contract_digest: Digest, estimated_units: Units },
    WaitChildren(Vec<ClaimId>),
    WaitGit(OperationId),
    WaitQueueTurn,
    Ask(Question),
    Git(GitOperationIntent),
    EnqueueMergeQueue,
    Close(DoneRecord),
}

/// §6.7 第 6 段排資源後的產出者
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ScheduledProducer {
    ReadyJob(ReadyJob),
    Waiting(WaitingCondition),
    Ask(Question),
    Git(GitOperationIntent),
    EnqueueMergeQueue,
    Close(DoneRecord),
}
```

```rust
/// Logical private alias used by the seven-step derivation pipeline.
type Reconciled = ReconcileSummary;
type ProducerTrace = (
    Vec<Producer>,
    Option<MergeQueueEvent>,
    Option<DecisionKind>,
    Vec<Judgment>,
    Vec<Diagnostic>,
);

/// §6.2 第 1 段對帳摘要
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ReconcileSummary {
    pub applied_results: Vec<JobResult>,
    pub history_only: Vec<(JobRef, Vec<BindingMismatch>)>,
    pub pending_git_ops: Vec<OperationId>,
    pub target_moved_to: Option<CommitId>,
    pub merge_reconciliation: Option<MergeReconciliation>,
    pub current_tip: CommitId,
    pub current_source: Option<CandidateId>,
    pub active_ship: Option<ShipCandidate>,
    pub children_terminal: BTreeMap<ChildName, Option<CandidateId>>,
    pub running_current: Vec<JobRef>,
    pub retry_counts: BTreeMap<StageId, u32>,
    pub adversarial_rounds: u32,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct DerivationTrace {
    pub reconciled: ReconcileSummary,
    pub definitions: DefinitionStatus,
    pub criteria: Vec<AcceptanceCriterionEvaluation>,
    pub producers: Vec<Producer>,
    pub authorized: Vec<AuthorizedProducer>,
    pub removed: Vec<(Producer, BlockedReason)>,
    pub scheduled: Vec<ScheduledProducer>,
    pub judgments: Vec<Judgment>,
    pub queue_event: Option<MergeQueueEvent>,
    pub derived_approval: Option<DecisionKind>,
}

/// These private aliases keep the implementation helper signatures in §6.1 explicit without
/// creating public names.
```


## 5. SQLite schema

`crates/thala-store/migrations/0001_init.sql`。runner 在 `BEGIN IMMEDIATE … COMMIT` 內執行並以 `PRAGMA user_version = 1` 收尾。**per-connection 設定不在 migration 檔內**：`PRAGMA foreign_keys = ON` 寫在交易內會被 SQLite 忽略且不報錯、也不持久化到檔案，所以它與 `journal_mode = WAL`、`busy_timeout` 一律由 `connection.rs` 在每條連線開啟時、任何交易之前設定（§2.3）。16 張 §12.1 表名逐字照抄（claims、specs、authorization、budgets、plans、workflows、candidates、candidate_edges、jobs、evidence、snapshots、judgements、decisions、git_operations、notifications、preparations）＋§12.6 允許的小表（sequence、ship_candidates、job_results、budget_ledger、merge_queue）。JSON 欄存 canonical JSON；digest 欄存 hex。

```sql
CREATE TABLE sequence (name TEXT PRIMARY KEY, next INTEGER NOT NULL CHECK (next >= 1));
INSERT INTO sequence(name, next) VALUES ('facts', 1);

CREATE TABLE specs (
  spec_id        TEXT    NOT NULL,
  version        INTEGER NOT NULL CHECK (version >= 1),
  content_json   TEXT    NOT NULL,
  content_digest TEXT    NOT NULL,
  derived_from_candidate_id TEXT,      -- P3 lineage；不加 FK（研究報告可來自另一 claim），store insert_spec 檢查存在
  created_seq    INTEGER NOT NULL,
  PRIMARY KEY (spec_id, version)
);
CREATE TRIGGER specs_immutable BEFORE UPDATE ON specs BEGIN SELECT RAISE(ABORT, 'V1: spec 版本不可就地修改'); END;

CREATE TABLE workflows (
  workflow_identity TEXT PRIMARY KEY,
  kind TEXT NOT NULL CHECK (kind IN ('classify_children','multi_producer_integrate','cross_validation','generate_select','compare_tournament','satisfy_until_done')),
  version INTEGER NOT NULL CHECK (version >= 1),
  definition_json TEXT NOT NULL
  -- 恰四欄；migration 測試斷言欄位集合（V5：無 runtime／retry／agent／model 欄）
);
CREATE TRIGGER workflows_immutable BEFORE UPDATE ON workflows BEGIN SELECT RAISE(ABORT, 'V5: workflow 定義不可變'); END;

CREATE TABLE claims (
  claim_id         TEXT PRIMARY KEY,
  root_claim_id    TEXT NOT NULL REFERENCES claims(claim_id),
  parent_claim_id  TEXT REFERENCES claims(claim_id),
  issue_ref        TEXT,
  repo             TEXT NOT NULL,
  target_branch    TEXT NOT NULL,
  spec_id          TEXT NOT NULL,
  spec_version     INTEGER NOT NULL,
  workflow_identity TEXT NOT NULL REFERENCES workflows(workflow_identity),
  authorization_version INTEGER NOT NULL,
  created_seq      INTEGER NOT NULL,
  closure_kind     TEXT CHECK (closure_kind IN ('done','reject')),
  closure_json     TEXT,                -- DoneRecord 或 { reason, decided_by }
  closure_seq      INTEGER,
  CHECK ((closure_kind IS NULL) = (closure_seq IS NULL)),
  CHECK ((closure_kind IS NULL) = (closure_json IS NULL)),
  CHECK (closure_kind IS NOT 'reject' OR coalesce(length(trim(json_extract(closure_json, '$.reason'))), 0) > 0),
  FOREIGN KEY (spec_id, spec_version) REFERENCES specs(spec_id, version)
);
CREATE INDEX claims_root ON claims(root_claim_id);
CREATE INDEX claims_parent ON claims(parent_claim_id);
CREATE INDEX claims_open_by_target ON claims(repo, target_branch) WHERE closure_kind IS NULL;
CREATE TRIGGER claims_closure_immutable BEFORE UPDATE OF closure_kind, closure_json, closure_seq ON claims
  WHEN OLD.closure_kind IS NOT NULL BEGIN SELECT RAISE(ABORT, 'V1: 結案不可改寫'); END;
CREATE TRIGGER claims_identity_immutable BEFORE UPDATE OF claim_id, root_claim_id, parent_claim_id, repo, target_branch, workflow_identity ON claims
  BEGIN SELECT RAISE(ABORT, 'V1: claim 身分不可改寫'); END;

CREATE TABLE authorization (
  claim_id       TEXT NOT NULL REFERENCES claims(claim_id),
  version        INTEGER NOT NULL CHECK (version >= 1),
  content_json   TEXT NOT NULL,
  content_digest TEXT NOT NULL,
  decision_id    TEXT,
  created_seq    INTEGER NOT NULL,
  PRIMARY KEY (claim_id, version)
);
CREATE TRIGGER authorization_immutable BEFORE UPDATE ON authorization BEGIN SELECT RAISE(ABORT, 'V1: 授權版本不可就地修改'); END;

CREATE TABLE preparations (                  -- §12.1 表名保留；M1 只有最小欄位（P3 邏輯在 M7，以 0002+ 追加欄位）
  preparation_id   TEXT PRIMARY KEY,
  spec_draft_json  TEXT NOT NULL,
  created_seq      INTEGER NOT NULL
);

CREATE TABLE budgets (
  budget_id      TEXT PRIMARY KEY,
  scope          TEXT NOT NULL CHECK (scope IN ('preparation','round','claim','api')),
  claim_id       TEXT REFERENCES claims(claim_id),
  preparation_id TEXT REFERENCES preparations(preparation_id),
  round_no       INTEGER,
  provider       TEXT,
  limit_units    INTEGER NOT NULL CHECK (limit_units >= 0),
  CHECK (
    (scope = 'preparation' AND preparation_id IS NOT NULL AND claim_id IS NULL AND provider IS NULL) OR
    (scope = 'claim'       AND claim_id IS NOT NULL AND preparation_id IS NULL AND provider IS NULL) OR
    (scope = 'round'       AND claim_id IS NOT NULL AND round_no IS NOT NULL AND preparation_id IS NULL) OR
    (scope = 'api'         AND provider IS NOT NULL AND claim_id IS NULL AND preparation_id IS NULL)
  )
);

CREATE TABLE plans (
  plan_id        TEXT NOT NULL,
  revision       INTEGER NOT NULL CHECK (revision >= 1),
  claim_id       TEXT NOT NULL REFERENCES claims(claim_id),
  spec_version   INTEGER NOT NULL,
  workflow_identity TEXT NOT NULL REFERENCES workflows(workflow_identity),
  content_json   TEXT NOT NULL,         -- stages、gate_pins、acceptance_mapping、merge_strategy、required_closing_operations、tasks、planning_risk、skill_list_digest
  content_digest TEXT NOT NULL,
  adopted_decision_id TEXT,             -- NULL = 尚未採信；寫入一次
  created_seq    INTEGER NOT NULL,
  PRIMARY KEY (plan_id, revision)
);
CREATE INDEX plans_claim ON plans(claim_id, revision);
CREATE TRIGGER plans_immutable_once_adopted BEFORE UPDATE ON plans
  WHEN OLD.adopted_decision_id IS NOT NULL BEGIN SELECT RAISE(ABORT, 'V1: 已採信 plan 不可變'); END;
CREATE TRIGGER plans_content_immutable BEFORE UPDATE OF content_json, content_digest, spec_version, workflow_identity ON plans
  BEGIN SELECT RAISE(ABORT, 'V1: plan 內容不可改寫；請建新 revision'); END;

CREATE TABLE candidates (
  candidate_id   TEXT PRIMARY KEY,
  claim_id       TEXT NOT NULL REFERENCES claims(claim_id),
  kind           TEXT NOT NULL CHECK (kind IN ('git','blob')),
  tree_id        TEXT, base_commit TEXT, work_diff_id TEXT,
  content_hash   TEXT, artifact_type TEXT,
  spec_version   INTEGER NOT NULL,
  lineage_json   TEXT NOT NULL,
  created_seq    INTEGER NOT NULL,
  accepted_seq   INTEGER,
  accepted_job_id TEXT, accepted_attempt INTEGER,
  acceptance_json TEXT,
  CHECK ((kind='git'  AND tree_id IS NOT NULL AND base_commit IS NOT NULL AND work_diff_id IS NOT NULL AND content_hash IS NULL)
      OR (kind='blob' AND content_hash IS NOT NULL AND artifact_type IS NOT NULL AND tree_id IS NULL)),
  CHECK ((accepted_seq IS NULL) = (accepted_job_id IS NULL)),
  CHECK ((accepted_seq IS NULL) = (acceptance_json IS NULL))
);
CREATE UNIQUE INDEX candidates_git_identity  ON candidates(claim_id, tree_id, base_commit) WHERE kind='git';
CREATE UNIQUE INDEX candidates_blob_identity ON candidates(claim_id, content_hash, artifact_type) WHERE kind='blob';
-- V1：accepted 後整列不可變；未 accepted 只允許寫入 accepted_* 一次（其餘欄位凍結）
CREATE TRIGGER candidates_immutable_when_accepted BEFORE UPDATE ON candidates
  WHEN OLD.accepted_seq IS NOT NULL BEGIN SELECT RAISE(ABORT, 'V1: 已接受 candidate 不可變'); END;
CREATE TRIGGER candidates_identity_immutable BEFORE UPDATE OF candidate_id, claim_id, kind, tree_id, base_commit, work_diff_id, content_hash, artifact_type, spec_version, lineage_json, created_seq ON candidates
  BEGIN SELECT RAISE(ABORT, 'V1: candidate 身分不可改寫'); END;
CREATE TRIGGER candidates_no_delete BEFORE DELETE ON candidates BEGIN SELECT RAISE(ABORT, 'V1: candidates append-only'); END;

CREATE TABLE candidate_edges (
  parent_candidate_id TEXT NOT NULL REFERENCES candidates(candidate_id),
  child_candidate_id  TEXT NOT NULL REFERENCES candidates(candidate_id),
  kind TEXT NOT NULL CHECK (kind IN ('resync','conflict_resolution','chain_input','selection','child_output')),
  PRIMARY KEY (parent_candidate_id, child_candidate_id, kind)
);

CREATE TABLE ship_candidates (
  ship_candidate_id   TEXT PRIMARY KEY,
  claim_id            TEXT NOT NULL REFERENCES claims(claim_id),
  source_candidate_id TEXT NOT NULL REFERENCES candidates(candidate_id),
  repo TEXT NOT NULL, target_branch TEXT NOT NULL,
  expected_target_commit TEXT NOT NULL,
  strategy TEXT NOT NULL CHECK (strategy IN ('merge_commit','squash','rebase')),
  result_tree TEXT NOT NULL,
  conflict_json TEXT,
  created_seq INTEGER NOT NULL,
  UNIQUE (source_candidate_id, expected_target_commit, strategy)
);
CREATE TRIGGER ship_candidates_immutable BEFORE UPDATE ON ship_candidates BEGIN SELECT RAISE(ABORT, 'V8: ship candidate 不可變'); END;
CREATE TRIGGER ship_candidates_no_delete BEFORE DELETE ON ship_candidates BEGIN SELECT RAISE(ABORT, 'V8: ship candidates append-only'); END;

CREATE TABLE jobs (
  job_id   TEXT NOT NULL,
  attempt  INTEGER NOT NULL CHECK (attempt >= 1),
  claim_id TEXT NOT NULL REFERENCES claims(claim_id),
  stage_id TEXT NOT NULL,
  persona  TEXT NOT NULL CHECK (persona IN ('planner','builder','reviewer')),
  agent_harness TEXT NOT NULL, agent_model TEXT NOT NULL,
  shell TEXT NOT NULL CHECK (shell IN ('bash','powershell')),
  stage_contract_digest TEXT NOT NULL,
  input_manifest_digest TEXT NOT NULL,
  input_manifest_json   TEXT NOT NULL,
  skill_list_digest TEXT NOT NULL,     -- 指向 snapshots(kind='skill_list') 的 body digest；store insert_job 檢查存在
  reservation_id TEXT NOT NULL,
  generation INTEGER NOT NULL DEFAULT 0 CHECK (generation >= 0),
  state TEXT NOT NULL CHECK (state IN ('ready','launched','terminal')),
  is_current INTEGER NOT NULL DEFAULT 1 CHECK (is_current IN (0,1)),
  terminal_collected INTEGER NOT NULL DEFAULT 0 CHECK (terminal_collected IN (0,1)),
  runtime_instance_id TEXT, pid INTEGER, process_start_time INTEGER, process_group_id INTEGER, nonce TEXT,  -- RuntimeEnvelope（M1 只存）
  created_seq INTEGER NOT NULL,
  PRIMARY KEY (job_id, attempt)
);
CREATE INDEX jobs_claim_stage ON jobs(claim_id, stage_id, attempt);
CREATE UNIQUE INDEX jobs_runtime_identity ON jobs(runtime_instance_id, pid, process_start_time, nonce) WHERE runtime_instance_id IS NOT NULL;
CREATE TRIGGER jobs_binding_immutable BEFORE UPDATE OF job_id, attempt, claim_id, stage_id, persona, agent_harness, agent_model, stage_contract_digest, input_manifest_digest, input_manifest_json, skill_list_digest, reservation_id ON jobs
  BEGIN SELECT RAISE(ABORT, 'V4: job 綁定欄位不可改寫'); END;

CREATE TABLE job_results (
  job_id TEXT NOT NULL, attempt INTEGER NOT NULL,
  result_seq INTEGER NOT NULL,
  binding_json TEXT NOT NULL,
  outcome TEXT NOT NULL CHECK (outcome IN ('completed','failed')),
  payload_json TEXT,
  failure_class TEXT CHECK (failure_class IS NULL OR failure_class IN ('rate_limited','weekly_quota_low','weekly_quota_exhausted','capacity','auth','sandbox','executor_config','model_unavailable','model_mismatch','contract_violation','output_invalid','timeout','process_crash','input_mutation','branch_mutation','unknown')),
  used_skills_json TEXT NOT NULL DEFAULT '[]',
  acceptance TEXT NOT NULL CHECK (acceptance IN ('applied','history_only')),   -- 在 insert 時由 accept_job_result 決定（同一交易）
  mismatch_json TEXT,
  PRIMARY KEY (job_id, attempt, result_seq),
  FOREIGN KEY (job_id, attempt) REFERENCES jobs(job_id, attempt),
  CHECK ((outcome = 'failed') = (failure_class IS NOT NULL))
);
CREATE TRIGGER job_results_immutable BEFORE UPDATE ON job_results BEGIN SELECT RAISE(ABORT, 'V1: job 結果不可改寫'); END;
CREATE TRIGGER job_results_no_delete BEFORE DELETE ON job_results BEGIN SELECT RAISE(ABORT, 'V1: job 結果 append-only'); END;

CREATE TABLE evidence (
  evidence_id  TEXT PRIMARY KEY,
  claim_id     TEXT NOT NULL REFERENCES claims(claim_id),
  subject_kind TEXT NOT NULL CHECK (subject_kind IN ('candidate','ship_candidate','spec')),
  subject_id   TEXT NOT NULL,
  producer_kind TEXT NOT NULL CHECK (producer_kind IN ('gate','reviewer')),
  gate_identity TEXT,
  review_round  INTEGER,
  origin_job_id TEXT NOT NULL, origin_attempt INTEGER NOT NULL,
  criteria_json TEXT NOT NULL,
  required_surfaces_json TEXT NOT NULL,       -- { surface: digest }
  verdict TEXT NOT NULL CHECK (verdict IN ('pass','fail')),
  findings_json TEXT NOT NULL DEFAULT '[]',
  provenance_json TEXT NOT NULL,
  freshness_json TEXT,
  accepted INTEGER NOT NULL DEFAULT 0 CHECK (accepted IN (0,1)),
  created_seq INTEGER NOT NULL,
  accepted_seq INTEGER,
  CHECK ((producer_kind='gate' AND gate_identity IS NOT NULL) OR (producer_kind='reviewer' AND review_round IS NOT NULL)),
  CHECK ((accepted = 1) = (accepted_seq IS NOT NULL)),
  FOREIGN KEY (origin_job_id, origin_attempt) REFERENCES jobs(job_id, attempt)
);
CREATE INDEX evidence_subject ON evidence(subject_kind, subject_id);
CREATE INDEX evidence_claim_round ON evidence(claim_id, producer_kind, review_round);
-- V1：accepted=1 後不可變；0→1 只允許一次且只能改 accepted/accepted_seq
CREATE TRIGGER evidence_immutable_when_accepted BEFORE UPDATE ON evidence
  WHEN OLD.accepted = 1 BEGIN SELECT RAISE(ABORT, 'V1: 已接受 evidence 不可變'); END;
CREATE TRIGGER evidence_content_immutable BEFORE UPDATE OF evidence_id, claim_id, subject_kind, subject_id, producer_kind, gate_identity, review_round, origin_job_id, origin_attempt, criteria_json, required_surfaces_json, verdict, findings_json, provenance_json, freshness_json, created_seq ON evidence
  BEGIN SELECT RAISE(ABORT, 'V1: evidence 內容不可改寫'); END;
CREATE TRIGGER evidence_no_delete BEFORE DELETE ON evidence BEGIN SELECT RAISE(ABORT, 'V1: evidence append-only'); END;

CREATE TABLE snapshots (
  snapshot_id  TEXT PRIMARY KEY,
  kind TEXT NOT NULL CHECK (kind IN ('git_target_tip','pull_request','quota','agent_capability','provider_status','skill_list')),
  observed_seq INTEGER NOT NULL,
  freshness_class TEXT NOT NULL CHECK (freshness_class IN ('resource_race','correctness')),
  body_json TEXT NOT NULL,
  body_digest TEXT NOT NULL          -- skill_list 時 = SkillListSnapshot::list_digest()
);
CREATE INDEX snapshots_kind_seq ON snapshots(kind, observed_seq DESC);
CREATE INDEX snapshots_body_digest ON snapshots(body_digest);
CREATE TRIGGER snapshots_immutable BEFORE UPDATE ON snapshots BEGIN SELECT RAISE(ABORT, 'V1: snapshot 不可改寫'); END;
CREATE TRIGGER snapshots_no_delete BEFORE DELETE ON snapshots BEGIN SELECT RAISE(ABORT, 'V1: snapshots append-only'); END;

CREATE TABLE judgements (                    -- §12.1 表名；Rust 型別 Judgment（CLAUDE.md 對照）
  judgment_id TEXT PRIMARY KEY,
  claim_id    TEXT REFERENCES claims(claim_id),
  point TEXT NOT NULL CHECK (point IN ('claim_or_skip','task_type_and_default_workflow','sizing_and_usage_forecast','agent_model_selection','review_finding_classification','failure_classification','pr_comment_blocking','cost_control_option_evaluation','model_capability_evidence','conflict_resolution_scope')),
  request_json TEXT NOT NULL,
  reply_kind TEXT NOT NULL CHECK (reply_kind IN ('answer','unavailable','not_qualified')),
  answer_json TEXT,
  qualification_json TEXT,
  outcome TEXT NOT NULL CHECK (outcome IN ('adopted','fallback','ask_main_agent')),
  ask_reason TEXT CHECK (ask_reason IS NULL OR ask_reason IN ('unavailable','not_qualified','key_mismatch','not_authorized','no_deterministic_rule')),
  created_seq INTEGER NOT NULL,
  CHECK ((outcome = 'ask_main_agent') = (ask_reason IS NOT NULL)),
  CHECK (outcome <> 'adopted' OR (reply_kind = 'answer' AND qualification_json IS NOT NULL))   -- 只有有 key 的 Answer 能被採用
);
CREATE TRIGGER judgements_immutable BEFORE UPDATE ON judgements BEGIN SELECT RAISE(ABORT, 'V1: 判斷不可改寫'); END;
CREATE TRIGGER judgements_no_delete BEFORE DELETE ON judgements BEGIN SELECT RAISE(ABORT, 'V1: 判斷 append-only'); END;

CREATE TABLE decisions (
  decision_id TEXT PRIMARY KEY,
  claim_id    TEXT REFERENCES claims(claim_id),
  kind TEXT NOT NULL CHECK (kind IN ('final_approval','derived_approval','reject','spec_adopted','plan_adopted','authorization_changed','child_claim_authorized','blocked_resolved','finding_disposition_override')),
  content_json TEXT NOT NULL,
  original_decision_id TEXT REFERENCES decisions(decision_id),
  source_candidate_id  TEXT REFERENCES candidates(candidate_id),
  resolution_diff_digest TEXT,                 -- derived_approval 必填且非空（conflict-resolution diff 的 digest）
  reviewer_evidence_id TEXT REFERENCES evidence(evidence_id),
  judgment_id          TEXT REFERENCES judgements(judgment_id),
  authorization_version INTEGER,
  created_seq INTEGER NOT NULL,
  CHECK (kind <> 'derived_approval' OR (original_decision_id IS NOT NULL AND source_candidate_id IS NOT NULL AND resolution_diff_digest IS NOT NULL AND length(resolution_diff_digest) = 64 AND reviewer_evidence_id IS NOT NULL AND judgment_id IS NOT NULL AND authorization_version IS NOT NULL)),  -- P4 六綁定
  CHECK (kind <> 'final_approval' OR source_candidate_id IS NOT NULL),
  CHECK (kind <> 'reject' OR coalesce(length(trim(json_extract(content_json, '$.reason'))), 0) > 0)
);
-- P4：派生核准只能綁「已採用的 conflict_resolution_scope 判斷」；DeterministicFallback／unavailable／key 不符的判斷列都不能當綁定對象
CREATE TRIGGER decisions_derived_requires_adopted_conflict_judgment BEFORE INSERT ON decisions
  WHEN NEW.kind = 'derived_approval' AND NOT EXISTS (
    SELECT 1 FROM judgements j WHERE j.judgment_id = NEW.judgment_id
      AND j.point = 'conflict_resolution_scope' AND j.reply_kind = 'answer' AND j.outcome = 'adopted')
  BEGIN SELECT RAISE(ABORT, 'P4: derived approval 必須綁已採用的 conflict_resolution_scope 判斷'); END;
-- P4：new source candidate 必須是 conflict_resolution 子代
CREATE TRIGGER decisions_derived_requires_conflict_resolution_candidate BEFORE INSERT ON decisions
  WHEN NEW.kind = 'derived_approval' AND NOT EXISTS (
    SELECT 1 FROM candidates c WHERE c.candidate_id = NEW.source_candidate_id
      AND json_extract(c.lineage_json, '$.origin.kind') = 'conflict_resolution')
  BEGIN SELECT RAISE(ABORT, 'P4: derived approval 的 source candidate 必須是 conflict resolution 子代'); END;
CREATE TRIGGER decisions_immutable BEFORE UPDATE ON decisions BEGIN SELECT RAISE(ABORT, 'V1: 主 agent 決定不可改寫'); END;
CREATE TRIGGER decisions_no_delete BEFORE DELETE ON decisions BEGIN SELECT RAISE(ABORT, 'V1: 主 agent 決定 append-only'); END;

CREATE TABLE git_operations (
  operation_id TEXT PRIMARY KEY,
  claim_id TEXT NOT NULL REFERENCES claims(claim_id),
  kind TEXT NOT NULL CHECK (kind IN ('form_ship_candidate','create_pull_request','merge','close_issue','archive','create_candidate_ref','recycle_candidate_ref','delete_branch')),
  repo TEXT, target_branch TEXT,
  expected_source_commit TEXT,
  expected_target_commit TEXT,
  strategy TEXT CHECK (strategy IS NULL OR strategy IN ('merge_commit','squash','rebase')),
  expected_result_kind TEXT CHECK (expected_result_kind IS NULL OR expected_result_kind IN ('merge_commit','result_tree')),
  expected_result_id   TEXT,
  ship_candidate_id TEXT REFERENCES ship_candidates(ship_candidate_id),
  requested_seq INTEGER NOT NULL,
  result_kind TEXT CHECK (result_kind IS NULL OR result_kind IN ('succeeded','failed')),
  receipt_commit TEXT, receipt_tree TEXT, receipt_strategy TEXT,
  result_ship_candidate_id TEXT REFERENCES ship_candidates(ship_candidate_id),  -- form_ship_candidate 成功時
  result_pr_number INTEGER,
  failure_json TEXT,                          -- 只有 definitive failure（§4 GitOperationFailure）；模糊結果不寫入，列保持 result_kind IS NULL
  completed_seq INTEGER,
  CHECK (kind <> 'merge' OR (expected_source_commit IS NOT NULL AND expected_target_commit IS NOT NULL AND strategy IS NOT NULL AND expected_result_kind IS NOT NULL AND ship_candidate_id IS NOT NULL)),
  CHECK (kind <> 'form_ship_candidate' OR (expected_source_commit IS NOT NULL AND expected_target_commit IS NOT NULL AND strategy IS NOT NULL)),
  CHECK ((result_kind IS NULL) = (completed_seq IS NULL))
);
CREATE INDEX git_operations_claim ON git_operations(claim_id, requested_seq);
-- 結果只能寫一次：NULL→值 允許，之後任何 UPDATE 拒絕；請求欄位永遠凍結
CREATE TRIGGER git_operations_result_immutable BEFORE UPDATE ON git_operations
  WHEN OLD.result_kind IS NOT NULL BEGIN SELECT RAISE(ABORT, 'V1: git 操作結果不可改寫'); END;
CREATE TRIGGER git_operations_request_immutable BEFORE UPDATE OF operation_id, claim_id, kind, repo, target_branch, expected_source_commit, expected_target_commit, strategy, expected_result_kind, expected_result_id, ship_candidate_id, requested_seq ON git_operations
  BEGIN SELECT RAISE(ABORT, 'V1: git 操作請求不可改寫'); END;
CREATE TRIGGER git_operations_no_delete BEFORE DELETE ON git_operations BEGIN SELECT RAISE(ABORT, 'V1: git 操作 append-only'); END;

CREATE TABLE budget_ledger (
  entry_id TEXT PRIMARY KEY,
  budget_id TEXT NOT NULL REFERENCES budgets(budget_id),
  reservation_id TEXT NOT NULL,
  kind TEXT NOT NULL CHECK (kind IN ('estimate','reserve','bind','usage','settle','release')),
  amount INTEGER NOT NULL CHECK (amount >= 0),
  job_id TEXT, attempt INTEGER,
  settlement_key TEXT UNIQUE,                   -- settle 必填："{job}:{attempt}:terminal" → 冪等（§12.6）
  seq INTEGER NOT NULL,
  CHECK ((kind = 'settle') = (settlement_key IS NOT NULL)),
  CHECK (kind NOT IN ('bind','usage','settle') OR (job_id IS NOT NULL AND attempt IS NOT NULL)),
  FOREIGN KEY (job_id, attempt) REFERENCES jobs(job_id, attempt)
);
CREATE INDEX budget_ledger_reservation ON budget_ledger(reservation_id, seq);
CREATE TRIGGER budget_ledger_immutable BEFORE UPDATE ON budget_ledger BEGIN SELECT RAISE(ABORT, 'V1: ledger append-only'); END;
CREATE TRIGGER budget_ledger_no_delete BEFORE DELETE ON budget_ledger BEGIN SELECT RAISE(ABORT, 'V1: ledger append-only'); END;

CREATE TABLE merge_queue (                    -- 不是歷史表；critical section 由順序推導，無狀態欄
  repo TEXT NOT NULL, target_branch TEXT NOT NULL,
  claim_id TEXT NOT NULL REFERENCES claims(claim_id),
  ready_seq INTEGER NOT NULL,
  PRIMARY KEY (repo, target_branch, claim_id),
  UNIQUE (repo, target_branch, ready_seq)
);
CREATE INDEX merge_queue_order ON merge_queue(repo, target_branch, ready_seq);

CREATE TABLE notifications (                  -- V7：提示而非 authority；可整表刪除而不影響查詢
  notification_seq INTEGER PRIMARY KEY AUTOINCREMENT,
  claim_id TEXT,
  kind TEXT NOT NULL,
  cursor_seq INTEGER NOT NULL                 -- 指向 facts seq，consumer 以查詢重讀
);

PRAGMA user_version = 1;
```

設計要點：
1. **V1 逐表 trigger**：candidates（accepted 後整列凍結、身分欄永遠凍結）、evidence（accepted=1 後凍結、內容欄永遠凍結、0→1 一次）、job_results、decisions、git_operations（請求欄永遠凍結、結果寫一次）、snapshots、judgements、specs、authorization、workflows、plans（採信後凍結、內容永遠凍結）、ship_candidates、budget_ledger、claims（結案一次）。store 測試逐表驗證。
2. **acceptance 流程與 trigger 一致**：`job_results.acceptance` 在 insert 時由 `accept_job_result` 決定（同一交易）；evidence 由 harvest 以 `accepted=0` 插入，`accept_evidence(id)` 只能把 0→1 一次；candidates 同理 `accept_candidate(id, record)` 一次。
3. **FK 單向**：claims→specs／workflows；authorization、plans、budgets、candidates…→claims；無循環、無 DEFERRABLE。
4. **derived_approval 六綁定以 CHECK 強制、且兩個 BEFORE INSERT trigger 把它限定在 conflict flow**（P4：judgment 必為已採用的 `conflict_resolution_scope`、source candidate 必為 `conflict_resolution` 子代）；非 conflict 路徑不產生任何 decision 列。`settlement_key UNIQUE` 是冪等 settle 的落實點（§12.6）。
5. **沒有任何 `phase`／`next_action`／`status`／`in_critical_section`／`invalidated` 欄位**：ship candidate 失效、queue head、critical section 全部重推（§7「不保存 phase 與 mutable next-action state」、§12.2 R9）。
6. **skill 清單只以 `snapshots(kind='skill_list')` 持久化**；`jobs.skill_list_digest`／`plans.content_json.skill_list_digest` 以 `snapshots.body_digest` 查存在。
7. 壞 observation 在 `Snapshot::new` 拒收，不持久化；snapshots 無 quarantine 欄位。
8. worktree 登記、人工介入表依 §18 歸 M2／M5，以 `0002+` migration 追加，不改 `0001`。

migration runner：讀 `user_version` → 逐檔 `BEGIN IMMEDIATE…COMMIT` 並寫新版號 → 任一失敗 rollback、`user_version` 不變（測試注入 `0002_broken.sql`）。`notifications` 用 `AUTOINCREMENT` → `sqlite_master` 會多一筆 `sqlite_sequence`；表集合斷言一律排除 `sqlite_%`（§11 C）。

§5 常數（`thala-store::schema`，測試與 lint 共用）：`TABLES: [&str; 21]`（16 核心表＋5 小表名）、`TRIGGERS: &[&str]`（本檔所有 `CREATE TRIGGER` 名稱）。

---

## 6. manager 程式的下一步推導

### 6.1 簽名
```rust
pub fn derive_next_step(facts: &ClaimFacts, git: &dyn GitHistoryPort, judgment: &dyn JudgmentPort) -> Derivation;

// 七段由 derive_next_step 的純函式流程與下列私有 helper 落實；這些 helper 不對 crate 外公開。
fn reconcile_from_facts(facts: &ClaimFacts) -> Reconciled;
fn reconcile_with_history(facts: &ClaimFacts, git: Option<&dyn GitHistoryPort>) -> Reconciled;
fn evaluate_criteria_with_diagnostics(facts: &ClaimFacts, reconciled: &Reconciled, definitions: &DefinitionStatus) -> (Vec<AcceptanceCriterionEvaluation>, Vec<Diagnostic>);
fn find_producers_with_trace(facts: &ClaimFacts, reconciled: &Reconciled, definitions: &DefinitionStatus, evaluations: &[AcceptanceCriterionEvaluation], git: &dyn GitHistoryPort, judgment: &dyn JudgmentPort) -> ProducerTrace;
fn find_producers_inner(facts: &ClaimFacts, reconciled: &Reconciled, definitions: &DefinitionStatus, evaluations: &[AcceptanceCriterionEvaluation], git: &dyn GitHistoryPort, judgment: &dyn JudgmentPort) -> ProducerTrace;
```
確定性：只讀 `facts`（純資料）、`git`（M1 為 `SimGit`，純查詢）、`judgment`（確定性 stub）；無 Seq 產生、無時鐘、無亂數；facts 內 Vec 先依 `(seq, id)` 排序再運算 → 相同 facts 位元相同輸出。`claim.closure.is_some()` → 直接 `Derivation::Close(closure.clone())`。

### 6.2 第 1 段 對帳 `reconcile`（§7.1-1）
輸入 facts；輸出 `Reconciled { applied_results, history_only, pending_git_ops, target_moved_to, merge_reconciliation, current_tip, current_source, active_ship, children_terminal, running_current, retry_counts, adversarial_rounds }`。
1. **job 結果**：每筆 `pending_results` 找 `jobs[(job_id, attempt)]`；`accept_job_result` → `Applied` 併入本輪有效結果；`HistoryOnly(mismatch)` 進 `history_only` 並加 `Diagnostic::HistoryOnlyResult`（late result／舊 attempt／跨 runtime instance 皆在此隔離，C3-#1338）；mismatch 含 `AgentModel` → 該 attempt 標 ContractViolation，其產出 candidate／evidence 不得接受（C5）。
2. **git 操作**：kind=Merge 且 `result ∈ {None, Succeeded}` → `merge_reconciliation = reconcile_merge(op, sc, git)`（`None` 時 reconcile 以 `find_by_expected_result` 重查：找到 → `ReceiptMissingRecovered`，找不到 → `Pending`）；其他 kind 的 `result == None` → `pending_git_ops`；`Failed{ExpectedTargetMismatch{actual}}` 且 kind=Merge → `target_moved_to = Some(actual)`；kind=FormShipCandidate 成功 → 其 `result_ship_candidate` 已在 `facts.ship_candidates`。
3. **current_tip**：`derive_next_step` 入口對 `(repo, branch)` 呼叫一次 `git.tip()`；這個 live 值是本輪 reconcile、active ship、eligibility 與 git intent 的 authority。`facts.merge_queue.current_tip` 和 `GitTargetTip` snapshot 只作提示；任一與 live 值不一致都加入 `Diagnostic::ResourcePolicy`，不改寫傳入 facts。
4. **current_source**：`candidates` 中 `accepted.is_some()` 且 `spec_version == spec.version` 且無 `Resync`／`ConflictResolution` 子代取代者，取 `accepted.seq` 最大。
5. **active_ship**：`ship_candidates.iter().filter(|s| s.expected_target.commit == current_tip && s.source == current_source).max_by(created_seq)`；其餘視為失效（§12.2 R9；推導，不是狀態）。
6. **children_terminal**：`facts.children` 整理成 `BTreeMap<ChildName, Option<CandidateId>>`。
7. **running_current**：`jobs.filter(Launched && current && stage_contract_digest == plan.stage(..).contract_digest() && input digest 相符)`。Core restart 不是事件，無 interrupted 轉移（§12.2 第 13 列）。
8. **retry_counts[stage]**：同 stage `Terminal` 且 `Failed(class)` 且 `class.recovery() ∈ {Retry, Semantic, Reassign}` 的 attempt 數；等待類與受阻類不計（已裁決重試的 Sandbox 例外）；**adversarial_rounds**：current lineage／conflict-resolution subjects 上 accepted reviewer Fail evidence 的筆數（由 evidence 推導，不存計數器，R22）。此計數保留所有 Fail 歷史；criterion verdict 則依第 3 段每個 `(gate identity, subject)` 的最新 evidence 判定。

### 6.3 第 2 段 檢查定義 `check_definitions`（§7.1-2）
輸出 `DefinitionStatus { ok, problems: Vec<DefinitionProblem>, low_confidence: Vec<&'static str> }`。
1. `Spec::validate()` 失敗 → `SpecInvalid`。
2. `spec_latest_version > claim.spec.version` → `SpecStale`（§12.2 R3：plan 重驗、受影響 job 不再 current）。
3. 授權：`authorization.version == claim.authorization_version` 否則 `AuthorizationVersionMismatch`；`authorization_latest_version > version` → 第 5 段用最新版（收緊只禁新 launch，§12.2 R2）。
4. plan：`None` → `PlanMissing`；`plan.spec_version != spec.version` → `PlanStale`；`validate_plan` → `Invalid(errors)` → `PlanInvalid`；`ValidLowConfidence{missing}` → 記 `low_confidence`，繼續。
5. `gates_pinned`：每個 `GatePin` 在 `facts.gates` 有對應 `(gate, revision)`；缺 → `GatePinUnresolved`。
6. `skill_snapshot_present`：存在 `SnapshotKind::SkillList` 且 body 為 `SnapshotBody::SkillList`；缺少或 body kind 不符 → `SkillSnapshotMissing`。此檢查只確認 snapshot 存在，不比較 `plan.skill_list_digest`。
7. `Workflow::validate()` 且 `identity() == claim.workflow`；否則 `WorkflowMismatch`。
注意：**authority digest 不在此比對**。定義檢查比對版本號與結構；PR snapshot、git 操作結果、tasks checkbox、plan revision 都不是輸入（C1）。

### 6.4 第 3 段 檢查驗收標準 `evaluate_criteria`（§7.1-3）
對 `spec.acceptance_criteria` 每條 c：
1. `PlanMissing`／`PlanStale`／`PlanInvalid` → 全部 `Unknown(DefinitionProblem)`。
2. 取 `plan.acceptance_mapping[c.id]` 決定 subject：ship 前 criterion → `current_source`；integration gate criterion（gate 的 `evidence_surfaces ∋ IntegrationTree`）→ `active_ship`（無 → `Missing`）。**integration 類驗收標準永遠以現行 ship candidate 的 evidence 評估**：D1 上的 Fail evidence 就是該驗收標準的 `Failed{evidence, dispositions}`，T0 ship candidate 的舊 evidence 因 subject 不同而 `SubjectMismatch`（C7-A「舊 T0 integration evidence 不可沿用」是 V2 的直接後果）。
3. 收集 `facts.evidence` 中 `accepted && criteria.contains(c.id)`，對每筆呼叫 `evidence_applicability(ev, &subject, &current_surfaces, &plan.pinned_identities())`。
4. 契約過濾：`MachineGate{gate}` 只接受 `producer == Gate{identity ∈ pins 且 gate == gate}`；`Review{independence}` 只接受 `producer == Reviewer` 且 `provenance.agent_model` 相對於產出 subject 的 builder job 滿足 independence（不滿足視同 NotApplicable(SubjectMismatch)）；`GitSnapshot{kind}` 以 `snapshots[kind]` 存在且與 criterion 要求一致判 Satisfied／Missing。
5. 可沿用集合非空：先按 `(gate identity, subject)` 分組，每組只取 accepted applicable evidence 中依 evidence seq 最新的一筆（同 seq 以 EvidenceId 穩定排序）；任何一組最新 verdict 為 `Fail` → `Failed{evidence, dispositions}`；所有組的最新 verdict 都是 `Pass` → `Satisfied{evidence: 最新}`。舊 Fail 仍是不可變歷史並計入 `adversarial_rounds`，但不覆蓋同組較新的 Pass。
6. 可沿用集合為空：存在 evidence 但全 NotApplicable → `Missing`，每筆加 `Diagnostic::NonApplicableEvidence`；完全沒有 → `Missing`。

### 6.5 第 4 段 找可產出者 `find_producers`（§7.1-4）
`enum Producer { Stage { stage: StageId, input: StageInput, reason: ProduceReason }, WaitChildren(Vec<ClaimId>), WaitGit(OperationId), WaitQueueTurn, Ask(Question), Git(GitOperationIntent), EnqueueMergeQueue, Close(DoneRecord) }`
1. 若 `pending_git_ops` 非空 → 對每筆 `WaitGit(op)`（§11 對帳可重入：不重發同一 git 操作），並跳過會重發同 kind 的規則。
2. `PlanMissing`／`PlanStale`／`SpecStale` → `Stage{ stage: planner stage, input: Spec }`（plan 缺時 stage id 為 workflow 的 bootstrap planner stage `StageId::PLANNING`，見 §13 裁決點）；本段結束。
3. 對每條 `Failed`／`Missing`／`Unknown` 的 criterion，依 mapping。`Failed` 只代表該 `(gate identity, subject)` 的最新可沿用 evidence 為 Fail；較新的 Pass 可結束 ReReview 並使 criterion `Satisfied`，舊 Fail 仍保留並計入 adversarial 輪數：
   - `Stage(s)`：`Failed{dispositions}`：含 `SpecIssue` → `Ask(Question::ApproveSpecChange{evidence})`；依 M7 第一批第 2 張，非空且全為 `Dismissed` 時 → `Ask(Question::FindingDisposition{evidence, finding})`，主 agent 每次回答該 evidence 中第一筆尚未確認的 finding。全部明確維持 `Dismissed` 後，帶主 agent 的處置在原 candidate 上重新審查一次，沿用執行中的審查 job，舊 Fail 仍須由新 evidence 取代。衝突修正適用同一規則，重審對象為解決衝突的 candidate。含 `Repair` 且其餘僅有 `Dismissed` → `Stage{builder stage that outputs Candidate, input: CurrentCandidate}`（C3-#1139／#1206 repair）；含 `ReReview` → `Stage{reviewer stage}`；disposition 來源唯一：reviewer evidence 的 typed `Finding.disposition`，或較新的 `Decision::FindingDispositionOverride`。gate evidence 的 `Fail` 無 typed finding 時視同 `Repair`。`Missing` → `Stage(s)`；若該 stage 有 `running_current` job → 記為 `Producer::Stage` 帶 `reason: AlreadyRunning`，第 5 段轉 `WaitingCondition::RunningJob`。
   - **integration 驗收標準 `Failed`（subject = active_ship，C7-A）**：→ `Stage{builder stage, input: ShipCandidate, reason: IntegrationRepair{evidence}}`（輸入含 D1 的 Fail evidence）；同時 `trace.queue_event = Some(ClaimNotReady(claim))`：此 claim 的 ready-to-ship 已為 false（§9.1），head 讓位，修復後以新 `ready_seq` 重新入列。integration 驗收標準只是 `Missing`（evidence 需在新 ship candidate 重跑）不讓位——這是計畫 C7「B 自動 re-evaluate、只重跑失效的 evidence；C 不搶 merge」的情形。
   - `InputManifest::new` 對該 stage 的 required skills 回 `Err(RequiredSkillInvalid|Missing)` → 第 5 段記 `BlockedReason::RequiredSkillInvalid|Missing`（不派 job；§9.6 不得靜默吞掉）。
   - `ChildClaim(name)`：child 未建立且無 `ChildClaimAuthorized` decision → `Ask(Question::ApproveChildClaim(name))`（§5.3 kind 1 護欄）；已建立未 terminal → `WaitChildren([child])`；terminal → 其 terminal candidate 為 integrator stage 輸入 → `Stage{integrator, input: ChildOutput(name)}`。
   - `GitSnapshot(kind)`：snapshot 缺 → 第 7 段 `Waiting(ExternalSnapshot(kind))`。
4. 上一 attempt `Failed(class)`：只使用該 stage 最新 attempt 的結果；`class.recovery()`：`Retry` 且 attempt < retry_limit → `Stage{同 stage, reason: Retry}`；`Reassign` → `Stage{同 stage, reason: Reassign}`（第 5 段換 agent）；`Wait(cond)` 只有目前 resource facts 仍不可用時才轉 waiting，否則重新走 availability／capacity 選擇；`Semantic` → `Stage{reason: SemanticRepair{failed_attempt}}` 並沿用該 attempt 的 agent＋model；`Blocked` → 第 5 段記 `BlockedReason`（C3-#1306：可機械恢復不 blocked）。原因固定的 stage 也適用：producer 的 reason 與輸入不變，選模改依最新 attempt 的 Reassign 或 Semantic 失敗。退回（單元 gate、審查、整合 gate 失敗，或衝突解法的審查失敗；被退回的是 candidate，產生它的 job 已完成）：producer 把 builder 的 reason 標為指向原 job 的 `SemanticRepair{failed_attempt}`（Initial、Retry、Resync 才改；AlreadyRunning、Reassign 與 job 自己失敗的 SemanticRepair 不變；整合 gate 仍是 `IntegrationRepair`）；原 job 由失敗 evidence 的 candidate（ship candidate 取 source）沿 parent 找到第一個 `accepted.by_job` 為 builder 者，衝突解法因此是解衝突的 job，子 claim 或匯入的 candidate 找不到則維持原行為。選模時原模型能用就沿用，不能用（未授權、owner 停用、tier 或策略不允許、adapter 不支援、停派、pi 沒有 API 授權或預算、週額度過低或用盡、低於預留下限、到守門線、5 小時用盡、登入失效或 CLI 不存在）改記 `Reassign` 並排除原模型；滿格與限流不算，沿用既有的等待。改派後已預留（含 launch pending）的 job 在原模型恢復後仍沿用，除非它自己變成不能用或策略、授權在預留後改變。Core 在原模型的 provider 冷卻時等待，不改派。
5. **ship 路徑**：所有 ship 前 criteria `Satisfied`（subject 為 current_source）：
   - `merge_queue.position == None` → `EnqueueMergeQueue`（domain 動作，store 套用 `ClaimReady`）。
   - `!is_head` → `WaitQueueTurn`。
   - `is_head && active_ship.is_none()` → `Git(FormShipCandidate{source, source_commit: git.commit_of_candidate(..), target: current_tip, strategy: plan.merge_strategy})`（§7 v0.3.9「queue head 在 ship 前形成 ship candidate」；P4「manager 程式在形成 ship candidate 時偵測 conflict」）。
   - 新 job 的 `InputManifest.skill_list_digest` 取目前 `SkillList` snapshot 的 `list_digest()`，必要 skill digests 仍由 stage 指定；已建立的 `Job.input` 不變，保留 launch 時 digest（§12.2 R12）。
   - `is_head && active_ship = Some(sc)`：
     - `sc.conflict.is_some()`：走 §9.6 conflict flow：無 `ConflictResolution` 子 candidate → `Stage{builder, input: ShipCandidate}`；有 → `resolution_within_hunks` 為 `OutsideHunks`（含部分重疊、跨檔）→ `Ask(ConflictScopeNeedsApproval)`（綁定這份解法，見 §9.6；不問 JEV、`trace.judgments` 為空，P4 v0.3.10）；`WithinHunks` 且無 reviewer Pass evidence（subject = resolution candidate）→ `Stage{reviewer}`；reviewer Fail → `Stage{builder}` 重解（計入 adversarial_rounds）；reviewer Pass → 向 `judgment` 問 `ConflictResolutionScope`，第 5 段處理 outcome：`Adopted` 且 value.scope_unchanged → `trace.derived_approval = Some(DerivedApproval{..})`（store 於 admit 時寫入；這是**唯一**產生 DerivedApproval 的地方）；`Adopted` 且 scope 改變、或 `AskMainAgent(Unavailable|NotQualified|KeyMismatch|NotAuthorized)` → `Ask(ConflictScopeNeedsApproval(sc))`。
     - integration criteria（subject = sc）`Missing` → `Stage{integration gate stage, input: ShipCandidate}`；`Failed` → 見第 3 點（builder repair＋讓位）；
     - 全過 → `ship_eligibility(facts, sc, source_commit, evals)`：`Eligible(binding)` → `Git(Merge(binding))`；`NotEligible` 含 `ApprovalMissing`／`ApprovalNeedsRenewal` → `Ask(Question::FinalApproval(sc))`；含 `TargetMoved` → `Git(FormShipCandidate{target: actual})`；含 `NotQueueHead` → `WaitQueueTurn`。
   - `target_moved_to = Some(actual)` 且無 active ship → `Git(FormShipCandidate{target: actual})`（C7-B 回到 manager 建 D2）。
6. **merge 對帳**：`merge_reconciliation`：`Done{commit}`／`ReceiptMissingRecovered{commit}` → 檢查 `plan.required_closing_operations`：每個 kind 已有 `Succeeded` 的 git 操作 → `Close(DoneRecord{..})`；缺 → `Git(CloseIssue|Archive)`（§7.4「必要 issue 操作成功」）；`NotInHistory`（op 為 definitive `Failed`，或 receipt commit 不在 history）→ `trace.queue_event = Some(ClaimNotReady)`→下輪重入 queue，本段 `Git(FormShipCandidate{current_tip})`；`TreeMismatch`／`StrategyMismatch` → 不得 done，`Ask(Question::ResolveBlocked(MergeResultMismatch(r)))`（C7-C）；`Pending`（結果不明且 `find_by_expected_result` 尚找不到）→ `WaitGit(op)`：**絕不重發 merge**，下一輪推導再查（§11「不重做 merge」）。
7. 以上皆無產出者 → 空 `Vec`（第 7 段轉 `Blocked{NoLegalPath}`；property 斷言在具名情境中不可達）。

### 6.6 第 5 段 套用授權 `apply_authorization`（§7.1-5）
對每個 `Producer`：
1. `Stage`：attempt = `jobs.filter(stage).map(attempt).max()+1`；`retry_counts[stage] >= retry_limit` → removed `RetryExhausted(stage)`。
2. reviewer stage 且 `adversarial_rounds >= adversarial_review_limit`（8）且最後一輪 Fail → removed `AdversarialReviewExhausted{rounds}`（R22；不派第 9 輪）。
3. 選 agent＋model：依 `allowed_agent_models` 順序取第一個滿足：persona 資格（M1 全部合格）；reviewer 另套 `independence`（相對於 current_source 的 builder job agent_model）；`Reassign` 時排除造成本次改派的失敗 attempt（第 4 段採用的那一筆結果）的 agent_model，已預留但還沒有結果的 attempt 不算；沒有其他授權模型能接該 stage（看獨立性、tier、策略角色、停用與 pi 的 API 授權和預算，不看訂閱額度與格數）時不排除。候選 >1 → `judgment.ask(AgentModelSelection{eligible})`，`promote` 非 Adopted → 確定性 fallback 取第一個（P2 順序）。空 → removed `NoEligibleAgentModel`。
4. budget：`balance(claim budget).remaining < stage 估算`（M1 估算 = `Units(1)`）→ removed `BudgetExhausted(Claim)`。
5. `Git(intent)`：intent 對應 kind ∉ `allowed_git_operations` → 改為 `Ask(Question::RejectOrAdjustAuthorization(kind))`（不是 blocked：主 agent 可改授權）。
6. 授權收緊（`authorization_latest_version > claim.authorization_version`）：用最新版重算 3～5；`cancel_running_on_tighten == false` 時 running job 不變，只記 diagnostic。
7. JEV outcome（`promote(reply, auth, point)`）：`Adopted`（reply 有 key ∧ key == `auth.auto_adopt_judgment[point]`）採用；`Fallback` 用確定性規則（§10 表）；`AskMainAgent(reason)` → producer 改 `Ask(Question::JudgmentFallback(point))`（ConflictResolutionScope 則為 `Ask(ConflictScopeNeedsApproval)`），`reason` 寫入 `Judgment.outcome`（`KeyMismatch` 即 §13.4 hard downgrade 的 M1 最小形）。所有 `Judgment` 紀錄放 `trace.judgments`（由 store 持久化；純函式不寫）。
8. `reason: AlreadyRunning` 的 Stage → 轉 `WaitingCondition::RunningJob`。

### 6.7 第 6 段 排資源 `schedule_resources`（§7.1-6；§7 v0.3.9 Resource scheduling）
對每個 `AuthorizedProducer::Stage`：
1. 找該 agent_model 的 `SubscriptionAvailability`（依 `resources.subscriptions` 順序）→ `decide_availability`：`Available`／`AvailableQuotaUnknown`（記 diagnostic `quota_unknown`）→ 保留；`WaitingOnly{retry_after}` → `Waiting(RateLimitRetryAfter)`（RPM/TPM 只 waiting，不換訂閱、不切 API）；`SkipToNext`（weekly <10%）／`TemporarilyUnavailable`（5h 耗盡）→ 換下一個合格 agent＋model（同第 5 段過濾；**不原地等待**，P2）；`UnavailableDoctor` → 跳過該訂閱；無 snapshot → 視為 Available 並記 diagnostic。Quota rows 依 `(subscription, agent_model)` 各自保留最新觀測；同 harness 的不同 model 不合併，以免一個 model 的 snapshot 掩蓋另一個 model。§12.4 resource race：ResourceRace 類 snapshot 在判定與 launch 之間變舊，不是 `LaunchRecheck` 的失敗條件（`may_launch` 不 Err），而是「失敗後重新判下一步」——下一輪 `derive_next_step` 以新 snapshot 重跑本段，結果依 §17.2 表：RPM/TPM → Waiting；weekly <10%／5h 耗盡 → 下一訂閱的 ReadyJob、pi 或 Blocked。 自 M6 起，claude、codex 的週與 5 小時額度在讀取時由同一訂閱的模型共用最新觀測，保存的列仍不合併，規則見 `docs/m6-design/wp-b0-dynamic-scheduling.md` §7.2。
2. 全部訂閱不可用：`api_fallback == AllowedAfterSubscriptions && api_budget_remaining > 0` → 改用 API agent（`allowed_agent_models` 中 harness == "pi" 者）；否則 `BlockedReason::NoEligibleAgentModel`。
3. 並行上限：`running_jobs_global >= max_concurrent_jobs_global` → `Waiting(AgentCapacity)`；`running_jobs_per_subscription[agent_model.harness] >= max_concurrent_jobs_per_subscription` 同理。兩個計數都涵蓋所有 claim；此處的 per-subscription 並行計數與查詢都以 `agent_model.harness` 為鍵，不改變 quota snapshot 依 `(subscription, agent_model)` 保留及依完整 `AgentModel` 配對的規則。
4. `workspace_capacity == 0` → `Waiting(WorkspaceCapacity)`。
5. `Git`／`Ask`／`Wait*`／`EnqueueMergeQueue`／`Close` 不佔資源直接通過。

### 6.8 第 7 段 產生下一步 `produce`（§7.1-7；§7.2）
1. `Close(DoneRecord)` 存活到此 → `Derivation::Close(Closure::Done(..))`（store 在 admit 後寫 closure）。
2. actions（可並存，§7 v0.3.9 輸出樹）：`Stage` → `ReadyJob`；`Git(intent)` → `GitOperation(intent)`；`Ask(q)` → `AskMainAgent(q)`；`WaitChildren`／`WaitQueueTurn`／`WaitGit`／`RunningJob` → `Waiting`；`EnqueueMergeQueue` → `Waiting(MergeQueueTurn{ahead})`＋`trace.queue_event = Some(ClaimReady)`（store 套用後下輪重推）；第 6 段 waits → `Waiting`。`trace.queue_event`／`trace.derived_approval` 不是 action，由 store 在 `admit` 成功後同一交易套用。
3. `removed` 非空 → 每筆加 `Blocked{reason}`；若 `facts.blocked_deadline_passed` → 另加 `AskMainAgent(ResolveBlocked(reason))`（§17.2「blocked 超過授權的時限才問主 agent」；M1 無時鐘，deadline 是外部事實）。
4. actions 仍為空 → `Blocked{NoLegalPath{diagnostics}}`（＋同上條件的 Ask）。此分支是兜底；property 斷言它在具名情境中出現 0 次。
5. `NextStep::new(first, rest, diagnostics, trace)`：型別層非空。
6. 投影與 admission 同源（C3-#1170／#1184）：`projection::next_step_view(&NextStep) -> NextStepView` 只是 `actions` 的 Display 映射；`projection::admit(&NextStep, &RequestedAction) -> Result<(), AdmissionError>` 定義為「requested ∈ actions ∪ {Reject}」（主 agent 永遠可 reject）。

done 判定（§7.4）＝第 4 段第 6 點：所有 ship 前 criteria Satisfied on current_source ∧ integration criteria Satisfied on active_ship ∧ `ShipEligibility::Eligible` ∧ `merge_reconciliation ∈ {Done, ReceiptMissingRecovered}` ∧ `receipt.strategy_used == sc.strategy` ∧ `receipt.tree == sc.result_tree` ∧ `required_closing_operations` 全 Succeeded。

---

## 7. 六種 workflow 的宣告式定義與組合身分

```rust
pub enum WorkflowKind { ClassifyChildren, MultiProducerIntegrate, CrossValidation, GenerateSelect, CompareTournament, SatisfyUntilDone }

#[serde(deny_unknown_fields)]
pub struct Workflow {
    pub kind: WorkflowKind,
    pub version: u32,
    pub producers: Vec<ProducerRole>,                  // ≥1
    pub children: Vec<ChildClaimDeclaration>,
    pub fan_in: FanIn,
    pub params: KindParams,                            // 必須與 kind 一致
    pub bindings: Vec<ArtifactEvidenceBinding>,        // 唯一綁定欄：誰的產物／evidence 滿足哪些驗收標準（§5.1 第 4 項；驗收標準本身由 spec 定義——裁決點見 §13）
}
#[serde(deny_unknown_fields)]
pub struct ProducerRole { pub name: ProducerName, pub persona: Persona, pub input: ProducerInput, pub output: ProducerOutput }
pub enum ProducerInput { Spec, CandidateOf(ProducerName) /* 串接（§5.4） */, TerminalOutputOf(ChildName) /* 巢狀 */, AllChildren, AllProducers, ShipCandidate }
pub enum ProducerOutput { Candidate, Review, Plan }
#[serde(deny_unknown_fields)]
pub struct ChildClaimDeclaration { pub name: ChildName, pub workflow: WorkflowIdentity /* 以 identity 引用 → Merkle 組合 */, pub spec_template: String }
// FanIn 唯一正式型別宣告見 §4.X；AllOf.of 是非空集合（§5.4）。
pub enum KindParams {
    ClassifyChildren { classifier: ProducerName },                                  // child 建立需 ChildClaimAuthorized decision（§5.3 護欄，由第 4 段強制）
    MultiProducerIntegrate { integrator: ProducerName },
    CrossValidation { required_independent_reviews: u8 /* ≥2 */, independence: IndependenceRequirement },   // 無 harness/model 欄
    GenerateSelect { generators: u8, selection: SelectionContract { selector: ProducerName, criteria: Vec<AcceptanceCriterionId> } },
    CompareTournament { comparisons: ComparisonSchedule /* RoundRobin | SingleElimination */ },
    SatisfyUntilDone {},                                                            // 無 loop edge
}
#[serde(deny_unknown_fields)]
pub struct ArtifactEvidenceBinding { pub from: BindingSource /* Producer(name) | Child(name) */, pub satisfies: Vec<AcceptanceCriterionId> }

pub struct WorkflowIdentity(Digest);
impl Workflow {
    /// composition identity = sha256(canonical_json(self))；children 的 WorkflowIdentity 已是 digest → 巢狀為 Merkle
    pub fn identity(&self) -> WorkflowIdentity;
    pub fn validate(&self) -> Result<(), Vec<WorkflowError>>;
}
pub enum WorkflowError { KindParamsMismatch, UnknownProducerRef(ProducerName), UnknownChildRef(ChildName), CycleInChaining(Vec<ProducerName>), ProducerNameDuplicate(ProducerName), ChildNameDuplicate(ChildName), NoProducers, CrossValidationRequiresAtLeastTwo, FanInSetEmpty, IntegratorNotProducer, SelectorNotProducer }
```
驗證規則：producer／child 名稱唯一且被引用者存在；`params` 變體與 `kind` 一致；`CandidateOf` 串接無環；`CrossValidation.required_independent_reviews >= 2`；`FanIn` 集合非空；`bindings.satisfies` 的 criterion id 存在與否在 `validate_plan` 對 spec 檢查（workflow 不知道 spec）。

不可表達即不可違反：`Workflow` 沒有 `current_node`／`round`／`retry`／`next_action`／`recovery`／`agent`／`model`／`harness` 欄位；`deny_unknown_fields` 讓含這些 key 的 JSON 反序列化失敗（V5）；`independence` 只有 enum；`evidence_applicability` 簽名不含 Workflow。

六種固定 fixture（`crates/thala-domain/tests/fixtures/workflow/*.json`；`identity()` hex 字面值寫死在 `tests/workflow_schema.rs`，Linux／Windows 比對同一字面值；載入方式：`include_str!` → `serde_json::from_str` → 算 digest）：
1. `classify_children`：producers=[classifier(Planner, Spec→Plan)]；children=[child_a, child_b]（workflow = `satisfy_until_done` 的 identity）；fan_in=AllOf{Children}；params=ClassifyChildren{classifier}；bindings=[Child(child_a)→[AC-1], Child(child_b)→[AC-2]]。
2. `multi_producer_integrate`：producers=[p1(Builder, Spec→Candidate), p2(Builder, Spec→Candidate), integrator(Builder, AllProducers→Candidate)]；fan_in=AllOf{Producers}；params=MultiProducerIntegrate{integrator}；bindings=[Producer(integrator)→[AC-1]]。
3. `cross_validation`：producers=[build(Builder, Spec→Candidate), review(Reviewer, CandidateOf(build)→Review)]；params=CrossValidation{2, DifferentAgentModel}；fan_in=AllOf{Reviews}；bindings=[Producer(review)→[AC-1]]。
4. `generate_select`：producers=[gen(Builder, Spec→Candidate), select(Reviewer, AllProducers→Review)]；params=GenerateSelect{generators:3, selection:{selector:select, criteria:[AC-1]}}；fan_in=AllOf{Producers}。
5. `compare_tournament`：producers=[gen(Builder, Spec→Candidate), compare(Reviewer, AllProducers→Review)]；params=CompareTournament{RoundRobin}；fan_in=AllOf{Reviews}；淘汰／勝出由 `tournament_standing(&[Evidence]) -> Standing` 純投影推導。
6. `satisfy_until_done`（定稿）：producers=[build(Builder, Spec→Candidate), review(Reviewer, CandidateOf(build)→Review)]；fan_in=AllOf{Producers}；params=SatisfyUntilDone{}；bindings=[Producer(build)→[AC-1 gate 類], Producer(review)→[AC-2 review 類]]。gate stage 由 plan 定義，不在 workflow 內；失敗由第 4 段再推 build，無 loop edge。

組合 fixture：`nested.json`（kind 1 的 child 引用 kind 6 identity）與 `chained.json`（kind 2 的 integrator 以 `CandidateOf` 串接）；斷言 identity 在序列化往返後相同且等於字面值。

路由（§5.5）：
```rust
pub enum TaskClass { ComplexIssueDecomposition, Research, RefactorAlternatives, EvaluationComparison, NormalDevelopment }
pub fn default_workflow(tc: TaskClass) -> WorkflowKind;   // 1 / 2 / 4 / 5 / 6
pub struct RoutingOverride { pub proposed: WorkflowKind, pub reason: NonEmptyString }   // 無 reason 不可建構
pub fn route(tc: TaskClass, over: Option<&RoutingOverride>) -> WorkflowKind;
```
「normal development → 6＋必要時 3」：M1 以 claim 綁單一 kind 6，cross-validation 需求由 plan 的 review stage 數與 independence 表達（裁決點見 §13）。高風險偏離判準未定，M1 不實作該分支。

進度投影 `projection::workflow_progress(&Workflow, &ClaimFacts) -> WorkflowProgress`（enum 依 kind：`Children{done,total}`、`Producers{done,total}`、`Reviews{satisfied,required}`、`Candidates{count, selected}`、`Comparisons{done,required}`、`Criteria{satisfied,total}`），無百分比欄位，不持久化。

---

## 8. candidate 身分、evidence 沿用判定（V2）、版本失效矩陣

### 8.1 candidate 身分
- Git：`id = Digest::of((claim, tree, base))`；`work_diff` 是 surface 不是 identity。同 (tree, base) → 同 id（DB `candidates_git_identity` UNIQUE）；base 改 → 新 id（§12.2 R8）；work-diff 改 → tree 必改 → 新 id（R7）。`tree`／`base`／`work_diff` 由 git port 提供，domain 不 hash checkout bytes（§12.5，CRLF）。
- Blob：`id = Digest::of((claim, content_hash, artifact_type))`。
- `Candidate::surfaces(spec_digest)`：Git → `{WorkDiff: digest(work_diff), Base: digest(base), Spec: spec_digest}`；Blob → `{Content: content_hash, Spec: spec_digest}`。
- `ShipCandidate::surfaces(src, spec_digest)` = src.surfaces ∪ `{IntegrationTree: digest(result_tree), Base: digest(expected_target.commit)}`（Base 覆寫）。

### 8.2 `evidence_applicability`（V2；輸入恰四項）
```
fn evidence_applicability(ev, subject, current: &SubjectSurfaces, pins: &[GateIdentity]) -> Applicability:
  !ev.accepted                                   → NotApplicable(NotAccepted)
  ev.subject != *subject                         → NotApplicable(SubjectMismatch)
  ev.producer == Gate{identity} ∧ identity ∉ pins → NotApplicable(GateNotPinned(identity))
  ∃ (s, d) ∈ ev.required_surfaces: current[s] != d → NotApplicable(SurfaceChanged(s))   // 以 digest 值比對，不以事件推斷
  ev.freshness == Some(ValidUntilSeq(n)) ∧ current.observed_seq > n → NotApplicable(FreshnessExpired)
  否則                                            → Applicable
```
`Provenance`、`Workflow`、`Persona`、`StageId` 都不是參數（V3）。

### 8.3 §12.2 十三列失效矩陣的實作
矩陣不是獨立函式，而是上述純規則的組合；`tests/invalidation_matrix.rs` 每列一個 `ClaimFacts` 變化事件，斷言三欄（plan/candidate、evidence applicability、job currentness）：

| 列 | 事件（builder 方法） | plan/candidate | evidence | running job |
|---|---|---|---|---|
| 1 budget 增加／允許更多 agent＋model | `with_authorization_v2(limit↑, agents+)` | 不變 | 不變 | 不變（第 5 段用新版，無 removed） |
| 2 授權收緊、移除 agent＋model | `with_authorization_v2(agents−)` | 不變 | accepted evidence 全 Applicable | 新 launch 被第 5 段剔除；`cancel_running_on_tighten=false` → running 不變 |
| 3 spec 驗收標準／scope 改變 | `with_spec_v2()` | `check_definitions → SpecStale`，producer 為 planner；candidate 留歷史 | 依 `Spec` surface 重判（spec_digest 變 → review/gate 含 Spec surface 者 NotApplicable） | 受影響 job `current=false` |
| 4 plan 修訂但 gate identity 不變 | `with_plan_revision(same pins, tasks changed)` | 新 revision | 全 Applicable（gate identity 未變） | stage/input digest 未變者 `running_current` |
| 5 repo gate 有新版本但未切換 | `with_gate_revision_available(new)` | 本 claim 繼續用 pin | 不變 | 不變 |
| 6 明確切到新 gate 版本 | `with_plan_revision(pins: new revision)` | plan 更新 | 舊 gate evidence `GateNotPinned` | 舊 stage/input job `current=false` |
| 7 candidate work-diff 改 | `with_candidate(new tree, same base)` | 新 candidate | 對新 candidate `SubjectMismatch`（id 不同） | 舊 job 結果只留歷史 |
| 8 base 改、work-diff 不改 | `with_candidate(new base, same work_diff)` → `Resync` lineage | 新 candidate | review（required_surfaces {WorkDiff, Spec}）Applicable？——subject id 不同 → 第 3 段以 lineage 允許 review evidence 沿用：`subject` 比對採 lineage-aware：`Resync` 子代的 review evidence subject 允許為其父（本規格選型，見 §13）；integration gate（含 Base）NotApplicable | 按 input/currentness |
| 9 target/main 前進 | `SimGit.move_tip(T1)` | source 不變；`active_ship` 變 None（推導） | review/local 依 surface（Applicable）；integration evidence 對新 ship candidate `SubjectMismatch`（§8.2 先比 subject） | 測舊 ship candidate 的 job 不能證明新 ship candidate（input ship_candidate_input 不同） |
| 10 Hippo memory bundle 不同 | `with_input_manifest(memory_bundle: new)` | 不變 | 不追溯失效 | 新 job input digest 不同 |
| 11 reviewer/model 換版 | `with_authorization_v2(agents 換版)` | 不變 | accepted review 不因 provenance 失效（V3） | 新 job 記新 provenance |
| 12 skill 內容更新 | `with_skill_list_snapshot(new)` | 已存在 plan 仍綁原 snapshot digest | 既有 evidence 按 gate identity 重判（gate identity 不含 skill digest → Applicable） | 已建立 job 仍用原 snapshot；新 job input digest 不同 |
| 13 Core restart | `with_runtime_event(CoreRestart)` | 不變 | 不變 | `generation_after` 恆等；job 仍 `Launched`、`current`；先 reattach，不視為 interrupted |

列 8 的 lineage-aware subject 比對：`evaluate_criteria` 對 `Review` 類 criterion，接受 `ev.subject == Candidate(p)` 其中 p 是 current_source 經 `Resync` 鏈的祖先且 work_diff 相同；`evidence_applicability` 本身不變（呼叫端把 subject 以祖先傳入）。同一條規則套用到 final approval：`approval_applicability` 對 `Resync` 後代回 `ReusableByLineage`（§4）。這是 §12.2 R8「review 可按 work-diff/spec 沿用」的實作；兩者一併列入 §13 裁決確認。

---

## 9. merge queue 純規則與 V8 ship candidate 綁定／對帳

### 9.1 merge queue（`merge_queue.rs`）
- key = `(repo, target_branch)`；條目依 `ready_seq` FIFO（排序鍵＝首次 ready-to-ship 的序號；計畫未定，M1 選型，§13）。
- ready-to-ship 的機械定義（M1；待確認 §13.1）：(a) 第 3 段對 current_source 的所有 ship 前 criteria 皆 `Satisfied`；且 (b) 現行 ship candidate（若有）上沒有任何 integration 驗收標準為 `Failed`。(b) 為 false 表示這張 claim 需要 builder 修復（新 candidate）才可能 ship，不再是「ready」：`trace.queue_event = ClaimNotReady` → 離開 queue、head 讓位；修復後 (a) 重新成立時以新 `ready_seq` 重新入列（排到當時隊尾）。integration evidence 只是 `Missing`（target 前進後需在新 ship candidate 重跑）不影響 ready：head 不讓位、C 不搶 merge（計畫 C7 基本情境）。
- `merge_queue_apply(q, ev) -> Result<(MergeQueue, bool), MergeQueueEvent>`：
  1. `ClaimReady{claim, seq}`：不在 queue → push（依 seq 排序）；已在 → 不動（冪等）。
  2. `HeadMerged{claim, ready_seq}`：只有 head 的 claim 與 ready_seq 都相符時才回 `Ok((queue, true))` 並移除；claim 已不在 queue 回 `Ok((queue, false))`（已處理，不變更 queue）；claim 仍在 queue 但不是該 head，或 ready_seq 不符，回 `Err(event)` 且拒絕修改 queue。store 將此 mismatch 轉為 `StoreError::MergeQueueHeadMismatch`，並在 transaction 內保持 queue rows 不變。
  3. `ClaimClosed(c)`／`ClaimNotReady(c)`：移除（`ClaimNotReady` 後再次 `ClaimReady` 取得新 seq）；有列移除時回 `Ok((queue, true))`，否則回 `Ok((queue, false))`。
  <!-- naming-lint: allow -->
  4. 沒有「operator 重排」事件、沒有 autosync 次數參數、沒有 re-evaluate 上限（C7：無上限，持續重建）。
- **critical section 是推導不是狀態**：`view_for(claim, tip).is_head`；只有 head 的推導會產出 `FormShipCandidate`／`Merge` intent（§7 v0.3.9「只有 queue head 可以進 ship critical section」）。target 前進對 queue 無事件：head 的 `active_ship` 由第 1 段因 `expected_target != tip` 推導為 None → 重建（§12.2 R9）。
- store：`merge_queue` 表只有順序；`UNIQUE(repo, target_branch, ready_seq)`。

### 9.2 ship candidate 形成
- head 且無 active ship → `GitOperationIntent::FormShipCandidate{source, source_commit, target: current_tip, strategy}`；adapter（M1：測試呼叫 `SimGit.merge_preview`）得 `MergePreview{result_tree, conflicts}` → store `insert_ship_candidate`（id = digest(source, target, strategy)；UNIQUE 使重複形成得同一筆）並記錄 `git_operations(kind='form_ship_candidate', result_ship_candidate_id)`。
- conflicts 非空 → `ShipCandidate.conflict = Some`，走 P4 conflict flow（§6.5 第 5 點）。

### 9.3 V8 綁定與 eligibility
```
ship_eligibility(facts, sc, source_commit, evals) -> ShipEligibility:
  blockers = []
  git tip != sc.expected_target.commit            → TargetMoved
  !facts.merge_queue.is_head                       → NotQueueHead
  sc.conflict.is_some() 且無已核准的 ConflictResolution 子 candidate → Conflict
  post_ship = VerificationKind::GitSnapshot 或 plan.acceptance_mapping[c] = GitSnapshot 的 criterion
  integration_criteria = 映射至輸出 IntegrationTree gate evidence 的 stage 之 criterion
  ∀ c ∈ ship 前 criteria \ (post_ship ∪ integration_criteria), eval[c] != Satisfied
                                                   → CriterionNotSatisfied(c)
  ∀ pinned integration gate g（evidence_surfaces ∋ IntegrationTree）：
     無 evidence{subject=ShipCandidate(sc.id), producer=Gate(g), accepted} → IntegrationEvidenceMissing(g)
     evidence_applicability(..) != Applicable     → IntegrationEvidenceNotApplicable(id)
     verdict == Fail                              → IntegrationEvidenceFailed(id)
  approval = 最新 FinalApproval，或 DerivedApproval（其 new_source == sc.source 時以該派生紀錄的綁定值比對）：
     無                                           → ApprovalMissing
     approval_applicability(..) == NeedsRenewal(r) 且 r 不是已由同 gate 的 IntegrationEvidenceFailed 表達 → ApprovalNeedsRenewal(r)
  找不到 sc.source 對應的 source candidate              → SourceCandidateMissing
  blockers 空 → Eligible(ShipBinding{ sc.id, sc.source, source_commit, sc.expected_target, sc.strategy, ResultTree(sc.result_tree), integration_evidence, approval, applicability })
```
- `ShipBinding` 就是 merge intent：`GitOperationIntent::Merge(binding)`、`GitOperation::merge(id, claim, &binding, seq)` 把 `expected_source`／`expected_target`／`strategy`／`expected_result` 原樣寫入 git 操作紀錄。欄位私有、唯一建構路徑是 `ship_eligibility` → §11「merge 必帶 expected source、expected target、merge strategy、tested result」由型別保證。
- integration evidence 的 `required_surfaces` 必含 `IntegrationTree`＋`Base`：target 前進會產生不同 ship candidate subject，舊 integration evidence 先得到 `SubjectMismatch`（C7-A；§8.2 的 subject 優先規則）；review evidence 的 `required_surfaces` 只有 `WorkDiff`＋`Spec` → 可沿用。
- approval（P4／§12.3）：`approval_applicability(approval, src, lineage, spec.version, integration_all_pass)` 四態見 §4。**非 conflict 路徑（target 單獨前進）沿用 = ship 綁定直接引用原 `FinalApproval` 的 decision id＋`Reusable`／`ReusableByLineage` 判定，不新增任何 decision 列**（§7 v0.3.9「通過即可沿用 approval」、V8「applicable final approval」只要求引用；派生核准紀錄是 conflict flow 的機械定義，§21A P4 v0.3.10）。`DerivedApproval` 只在 §9.6 的 `WithinHunks` 路徑建立。

### 9.4 git 操作紀錄的資料形狀（§11 v0.3.10）
每筆 merge 的 git 操作保存：`operation_id`、`expected_source_commit`（expected old source）、`expected_target_commit`（expected old tip）、`strategy`、`expected_result{kind, id}`、`ship_candidate_id`；結果保存 `receipt{commit, tree, strategy_used}` 或 definitive `failure`。`GitOperationPort::execute` 契約：執行前比對 `tip(branch) == expected_target.commit`，不等 → `Ok(Failed{ExpectedTargetMismatch{actual}})` 且 target 不變（C7-B；CAS）；操作已送出但回應逾時／連線中斷／程序崩潰 → `Err(OutcomeUnknown)`，呼叫端**不得**寫任何 result（列保持 pending），下一輪推導以 `find_by_expected_result` 重查。`git_operations.result_*` 一旦寫入即不可變（V1 trigger）正因為只有 definitive 結果才會寫入。

### 9.5 對帳 `reconcile_merge(op, sc, history)`（§11 兩步；可重入）
```
1. 取 merge commit：
   op.result == Succeeded{receipt: Some(r)} → commit = r.commit, strategy_used = Some(r.strategy_used)
   op.result == None（已送出、結果不明）或 Succeeded{receipt: None}（紀錄遺失／Core 崩潰）
       → history.find_by_expected_result(op.expected_result)：只可回傳符合下述 parent topology 的 commit；找到 → commit，標 ReceiptMissingRecovered，不重做 merge；找不到 → Pending
   op.result == Failed{..}（definitive） → NotInHistory（由第 4 段重建）
2. 策略檢查：operation.strategy 必須等於 sc.strategy；receipt 的 strategy_used 若存在且不等於 sc.strategy → StrategyMismatch。
3. Parent topology：commit 必須在 branch history 且 `history.parents(commit)` 可得；expected target commit 必須是 direct parent。`MergeCommit` 另要求 expected source commit 是 direct parent；`Squash` 要求唯一 parent 恰為 expected target，且 commit tree 等於 sc.result_tree；`Rebase` 至少要求 expected target 是 direct parent。receipt 已存在但 topology 不符 → NotInHistory；receipt 遺失且 topology 無法證明 → Pending。`find_by_expected_result` 只在符合這些條件的結果中搜尋，不能以較早的同 tree 提交恢復。
4. `history.tree_of(commit) != sc.result_tree` → TreeMismatch{expected, actual}。
5. `history.relation_to_tip(commit)`：IsTip | Ancestor → Done{commit}（或 ReceiptMissingRecovered）；NotInHistory → NotInHistory。
```
五種結果與第 4 段的處置（單元測試五案例）：`Done` → closing operations／Close；`ReceiptMissingRecovered` → 同 Done，`execute_calls` 不增；`Pending` → `WaitGit(op)`，不重發；`NotInHistory` → `ClaimNotReady` 重入 queue、重建 ship candidate；`TreeMismatch`／`StrategyMismatch` → `Ask(ResolveBlocked(MergeResultMismatch))`。done 判定只看 `MergeReconciliation::{Done, ReceiptMissingRecovered}`，從不比較當下 HEAD tree（V8-R1：merge 後外部又合入別的 claim 仍 done；V8-R2：紀錄遺失重查、`SimGit.execute_calls == 1`；V8-R2′：結果不明保持 pending，之後 receipt 可查即 Done，全程 `execute_calls == 1`）。

### 9.6 conflict flow（§21A P4 v0.3.10 機械定義）
1. 形成 ship candidate 時 `merge_preview` 回 `conflicts` 非空 → `ShipCandidate.conflict = Some(ConflictInfo{hunks})`。
2. builder job（input `ShipCandidate`）產出 `ConflictResolution` 子 candidate；`ResolutionDiff` = 解法相對於自動 three-way merge 結果的差異（由 git port 計算，M1 為 SimGit 輸入值）。
3. `resolution_within_hunks(resolution, hunks)`：
   - `OutsideHunks`（任一區段未被同檔某 hunk 完整包含：hunk 之外、部分重疊、跨檔）→ 視為「自己的修改改變」→ `Ask(Question::ConflictScopeNeedsApproval)`，綁定 sc 與這份解法；不問 JEV，`trace.judgments` 為空。核准後以這份解法重新形成 ship candidate（owner 2027-01-02，原為 `FinalApproval(sc)`；見 m3-spec 的 m8-conflict-approval-rulings）。
   - `WithinHunks` → reviewer 只審 conflict-resolution diff（evidence subject = resolution candidate）；Fail → builder 重解（計入 8 輪）；Pass → `judgment.ask(ConflictResolutionScope{sc, resolution, hunks})` → `promote`：
     - `Adopted`（有 key ∧ key == `auto_adopt_judgment[ConflictResolutionScope]`）且 scope 未變 → `trace.derived_approval = Some(DerivedApproval{ original, new_source: resolution candidate, resolution_diff: digest(resolution), reviewer_evidence, judgment, authorization_version })`；store 於 admit 時寫入；原 FinalApproval 不動（V1）。
     - 其他（scope 改變、`Unavailable`、`NotQualified`、`KeyMismatch`、`NotAuthorized`）→ `Ask(Question::ConflictScopeNeedsApproval(sc))`（P4：JEV 判 scope 改變或不可用 → 問主 agent重新核准；M5 才算「自動」）。
4. 新 ship candidate 全部必要 gate 重跑（integration evidence subject = 新 sc），之後走 §9.3。

---

## 10. JEV 判斷點介面與確定性 fallback

```rust
pub trait JudgmentPort {
    fn ask(&self, request: &JudgmentRequest) -> JudgmentReply;             // 純查詢，無副作用；沒有 qualification()——JEV 不自報 qualified
}
pub struct DeterministicFallback;   // M1 唯一正式實作：ask → Unavailable

pub fn promote(reply, auth: &Authorization, point) -> JudgmentOutcome
// §13.3 真值表（authorized = auth.auto_adopt_judgment.get(point)）：
//   Unavailable                                           → Fallback（有確定性規則）／AskMainAgent(Unavailable|NoDeterministicRule)
//   NotQualified                                          → Fallback／AskMainAgent(NotQualified)
//   Answer{qualification: k}，authorized == None          → Fallback／AskMainAgent(NotAuthorized)（該點未授權自動採用）
//   Answer{qualification: k}，authorized == Some(a)，a != k → Fallback／AskMainAgent(KeyMismatch{a, k})（JEV/model/prompt/schema 換版超出 qualified scope；§13.4 hard downgrade 的 M1 最小形）
//   Answer{qualification: k}，authorized == Some(k)       → Adopted
pub fn has_deterministic_rule(point: JudgmentPoint) -> bool;   // 下表
```
輸入由 `JevTypedFields`／plan 欄位組成；`completeness()` 為 `Incomplete` → 不送 JEV，直接視同 `Unavailable`（§8 v0.3.9 fail-closed；記 `Diagnostic::DefinitionLowConfidence`）。

| JudgmentPoint | M1 呼叫位置 | 確定性 fallback（`has_deterministic_rule`） |
|---|---|---|
| ClaimOrSkip | M1 不呼叫（準備階段在 M7） | — |
| TaskTypeAndDefaultWorkflow | 建 claim 前 `route` | `default_workflow(jev_fields.task_class)`；缺 → AskMainAgent |
| SizingAndUsageForecast | M1 不呼叫（準備階段在 M7） | — |
| AgentModelSelection | 第 5 段 | `allowed_agent_models` 經 independence 過濾後第一個（P2 順序） |
| ReviewFindingClassification | 第 4 段 Failed review | `Finding.disposition`（reviewer 已 typed 標示）或 `FindingDispositionOverride`；缺 → AskMainAgent(FindingDisposition) |
| FailureClassification | 第 1／4 段 | `FailureClass::recovery()` 表 |
| PrCommentBlocking | M1 不消費 PR 留言 | 無；snapshot 只影響 C1-#1339 authority 不變斷言 |
| CostControlOptionEvaluation | 不呼叫（M4+） | — |
| ModelCapabilityEvidence | 不呼叫（M5+） | — |
| ConflictResolutionScope | ship 路徑 conflict flow（§9.6） | `OutsideHunks` 時不問（直接重核准）；`WithinHunks` 無確定性規則 → 非 `Adopted` 一律 `AskMainAgent(ConflictScopeNeedsApproval)`（P4：未 qualified／不可用／key 不符問主 agent） |

所有詢問的 `Judgment` 隨 `DerivationTrace.judgments` 回傳，由 store 寫入 `judgements`（immutable）；只有 `outcome = adopted` 的 `conflict_resolution_scope` 判斷可被 `DerivedApproval.judgment` 綁定（§5 trigger）。testkit `JudgmentStub::answer(point, value, key)` 用於 Adopted／KeyMismatch 路徑測試；它不是 production 實作。

---

## 11. 測試計畫

所有測試不碰 `$HOME`／真 git／網路；Linux 與 Windows 跑同一套。fixture JSON 一律 `include_str!` → `serde_json::from_str` → 再算 digest。B 類 facts fixture 以 testkit `assert_both_paths(facts, &judgment)` 驗證：直建 facts 推導與 `connection::open_in_memory()` 建立連線、`load_claim_facts(&Connection, &ClaimId)` 載入後的推導一致。helper 先比較可由 store 重建的事實，再只疊回已登記的 schema-gap 欄位；persisted running jobs 必須有 job rows，不以 resource count 代替。測試名以計畫可追溯 id 開頭。

`assert_both_paths` 不適用於沒有 `ClaimFacts` 推導路徑的純契約：C9 replacement-fence state machine、`platform_contract` 的 workflow identity／行尾／序列化契約，以及 `s12a_queue_order_fifo` merge-queue property；這些 fixture 直接檢查各自的純狀態轉移或性質。

### A. domain 單元／property（實際測試位置：`crates/thala-domain/src/**`、`crates/thala-domain/tests/*.rs`；跨 crate fixture/property 測試在 `crates/thala-testkit/src/builders.rs`）
`crates/thala-domain/tests/properties.rs` 不存在；以下名稱逐一對應實際 Rust `fn`：
- `crates/thala-testkit/src/builders.rs`：`s7_2_next_step_nonempty` 使用 `arb_open_claim_facts()`（定義失效、evidence 全 NotApplicable、budget 0、授權空集合、8 輪用完、running job＋late result）和 `JudgmentStub::unavailable()`，斷言下一步非空；`s7_2_no_legal_path_unreachable_in_named_scenarios` 再覆蓋 C7-A、C7-B、V8-R2′ 並斷言具名情境不產生 `Blocked{NoLegalPath}`；`s4_3_deterministic` 檢查重複推導及打亂 facts Vec 後結果相同；`c3_1170_projection_admitted` 檢查每個投影 action 都可 admit；`c1_authority_invariant_under_legal_evolution` 檢查 PlanRevisionSamePins、PrCreated、Archived、PrSnapshotUpdated 不改變 authority digest 與 accepted evidence applicability；`v2_v3_applicability_ignores_provenance_and_workflow` 檢查 provenance／persona／workflow kind／stage 變化不影響 applicability；`workflow_progress_covers_all_six_kinds_and_does_not_infer_selection_or_comparisons` 覆蓋六種 workflow kind 的 progress projection。
- `crates/thala-domain/src/job.rs`：`generation_and_liveness_follow_runtime_identity_rules`；`failure_class_recovery_table_has_sixteen_cases`。
- `crates/thala-domain/tests/invalidation_matrix.rs`：`s12_2_row13_generation_identity_on_restart`；proptest `s12_6_ledger_no_overspend_no_double_settle` 檢查 reserve／settle 不超支且 SettlementKey 不重複。
- `crates/thala-domain/src/workflow.rs`：`workflow_fixture_identities_are_stable_and_round_trip`；`workflow_default_and_override_routes_are_deterministic`。
- `crates/thala-domain/src/plan.rs`：`s8_validate_plan_reports_nine_errors_individually`、`s8_validate_plan_returns_valid_low_confidence_when_jev_fields_are_missing`、`s8_validate_plan_returns_valid_when_criteria_and_jev_fields_are_complete`、`s8_validate_plan_rejects_unknown_binding_criterion`、`s8_validate_plan_rejects_empty_ids_in_gherkin_mapping_consistently`。
- 其他表驅動單元測試：`crates/thala-domain/src/resource.rs::decide_availability_table_covers_eight_cases`、`judgment.rs::promote_truth_table_has_five_adjudicated_cases`、`persona.rs::s8_4_persona_three_values`、`budget.rs::s12_6_budget_scope_four_values`、`closure.rs::s7_4_closure_two_variants`、`ids.rs::s7_4_reject_requires_reason`、`ship_candidate.rs::resolution_within_hunks_table_has_five_cases`、`job.rs::input_manifest_missing_invalid_and_valid_required_skills`。
- `crates/thala-domain/tests/p4_approval.rs::s12_3_approval_applicability_four_cases` 與 `crates/thala-domain/tests/s9_skill_pinning.rs::s9_required_skill_invalid_rejected` 覆蓋 fixture 路徑。
- `crates/thala-domain/src/git_operation.rs` 的 `reconcile_merge_done_from_receipt_when_commit_is_ancestor`、`reconcile_merge_recovers_missing_receipt_without_repeating_merge`、`reconcile_merge_pending_when_expected_result_is_not_found`、`reconcile_merge_definitive_failure_is_not_in_history`、`reconcile_merge_reports_tree_and_strategy_mismatches` 覆蓋五種 reconciliation 結果。
- `crates/thala-domain/tests/c9_replacement_fence.rs::c9_bounded_model_check`：proptest 窮舉 ≤10 步 `FenceEvent` 序列，斷言 legacy_claims 單調、live writers／未解 authority 阻止刪除、`DeleteAllowed` 必須有停止後 clean scan，且 fence 前建立的 claim 會被後續 scan 看見。`proptest-regressions/` 進版控。

### B. merge-gate fixtures（`crates/thala-domain/tests/`，用 `SimGit`＋`ClaimFactsBuilder`）
`c1_authority_evolution.rs`：
- `c1_296_task_checkbox_is_plan_revision_not_drift`：`with_plan_revision(tasks: 勾選, 同 stages/pins/mapping)` → `check_definitions.ok`、`authority_digest` 不變、所有 accepted evidence Applicable（§12.2 R4）、下一步不含 `Blocked`。
- `c1_1025_pr_created_keeps_identity_and_evidence`：記錄 `GitOperation{CreatePullRequest, Succeeded{pr_number}}` → claim id／authority 不變、evidence 全 Applicable、第 3 段無 `Missing`。
- `c1_1259_archive_keeps_authority_and_repair_path`：`Archive` 成功＋Failed criterion（Repair）→ actions 含 `ReadyJob(builder)`，無 Blocked。
- `c1_1339_pr_snapshot_changes_no_mismatch`：三筆 `PullRequest` snapshot（reviews／comments／head）→ authority 不變；`diagnostics` 無 `NonApplicableEvidence`。

`crates/thala-domain/tests/c3_next_step_truth.rs`：
- `c3_1139_disposition_repair_vs_rereview_vs_spec_issue`：Repair → 唯一 `ReadyJob(builder)`；ReReview → `ReadyJob(reviewer)`；SpecIssue → `AskMainAgent(ApproveSpecChange)`；投影文字與 action 一致。
<!-- naming-lint: allow -->
- `c3_1170_projected_action_is_admitted`、`c3_1184_single_action_list`：`NextStep` 無第二份清單欄位（編譯期：`naming_lint` 禁 `next_actions`）。
- `c3_1206_legal_repair_present`：Failed gate criterion＋可用 builder＋attempt < retry_limit → actions 含該 stage。
<!-- naming-lint: allow -->
- `c3_1306_mechanical_failure_not_blocked`：對 `recovery() ∈ {Retry, Reassign, Wait}` 的每個 class 注入 `Failed` → actions ∈ {ReadyJob(attempt+1 或換 agent), Waiting}，無 Blocked；`Semantic` 類 → 不換 agent（trace.authorized 的 agent 不變）；`BlockedReason` 無 NeedsHuman 變體（編譯期）。
- `c3_1338_restart_reconcile_has_exit`：launched job（`generation` 不變）＋late result（舊 attempt）＋pending git op → `HistoryOnly` 隔離、actions 含 `Waiting(RunningJob|GitOperationPending)`、非空。
- `c3_rereview_then_new_pass_satisfies_the_same_subject`：同 subject 的 Fail(ReReview) 後新增 Pass → criterion `Satisfied`，不再派 reviewer 重審；舊 Fail 仍計入 adversarial 輪數。
- `s7_4_r22_eight_rounds_blocked`：8 筆 accepted reviewer evidence 全 Fail → `Blocked{AdversarialReviewExhausted}`；`blocked_deadline_passed=true` 時另有 `AskMainAgent(ResolveBlocked)`，`false` 時沒有；無第 9 輪 ReadyJob。
- `s7_4_cancel_is_reject_with_reason`：`Decision::Reject` 後 `Derivation::Close`。
- `s17_2_blocked_ask_only_after_deadline`：同一 Blocked facts 切換 `blocked_deadline_passed` → AskMainAgent 出現與否。

`crates/thala-domain/tests/c7_merge_queue.rs`：
- `c7_base_abc_only_head_ships`：A/B/C `ClaimReady`；A 的 view `is_head`；B／C 推導含 `Waiting(MergeQueueTurn{ahead})`、無 FormShipCandidate／Merge；A merge → `HeadMerged` → B 成 head，B 的舊 ship(T0) 推導失效 → `GitOperation(FormShipCandidate{target: T1})`；C 仍 Waiting；全程無排序事件、無次數參數（型別上不存在）。
- `c7_a_integration_fail_blocks_merge_review_reused`：T0、A、B、C 皆 ready；A merge → T1；B 為 head 形成 D1；灌 integration Fail（subject=D1）→ `NotEligible([IntegrationEvidenceFailed])`、actions 不含 Merge；B 的 review evidence Applicable；T0 的 integration evidence 對 D1 `SubjectMismatch`（§13.4 裁決：SubjectMismatch 優先，不再回 `SurfaceChanged(IntegrationTree)`；M2 規格 §13.6 對齊）。**B 的下一步非空且可行**：actions 含 `ReadyJob{stage: builder, input.ship_candidate_input: Some(D1)}`，`trace.producers` 含 `Stage{reason: IntegrationRepair{evidence}}`，`trace.queue_event == Some(ClaimNotReady(B))`；store 套用後 C 的 view `is_head == true`，C 的推導得 `GitOperation(FormShipCandidate{target: T1})`（C 進 critical section，無 operator 介入）；B 修復出新 candidate、ship 前 criteria 重新 Satisfied → `ClaimReady` 新 seq，排在 C 之後。
- `c7_a_missing_integration_keeps_head`：對照：D1 integration evidence 只是 `Missing`（未跑）→ B 仍 head、actions 為 `ReadyJob{integration gate stage}`，`queue_event == None`，C 仍 `Waiting(MergeQueueTurn)`（計畫 C7「C 不搶 merge」）。
- `c7_b_cas_mismatch_rebuilds_d2_and_rebinds`：D1 Pass＋FinalApproval → `GitOperation(Merge(binding))` 且 `binding.expected_target() == T1`；`SimGit.move_tip(T2)` 後 `execute` → `Ok(Failed{ExpectedTargetMismatch{T2}})`、tip 仍 T2 無 merge；再推導 → `FormShipCandidate{target: T2}`；形成 D2 → D1 integration evidence 對 D2 NotApplicable；D2 全 Pass → `approval_applicability == Reusable` → 新 binding 的 `approval` 仍是原 FinalApproval 的 id，**`decisions` 表無新增列**（非 conflict 路徑不建 DerivedApproval）；新 binding `expected_target() == T2`。
- `c7_c_strategy_or_tree_mismatch_not_done`：`SimGit.force_strategy(Squash)` → `StrategyMismatch`；tree 篡改 → `TreeMismatch`；無 `Close(Done)`；actions 含 `AskMainAgent(ResolveBlocked(MergeResultMismatch))`。
- `v8_r1_external_advance_after_merge_still_done`：merge 後 `SimGit` 再合入 X → `reconcile_merge == Done`，`Derivation::Close(Done)`。
- `v8_r2_receipt_lost_recovered_without_remerge`：`drop_receipt()` → `ReceiptMissingRecovered` → Done；`execute_calls == 1`；trace.producers 不含 Merge。
- `v8_receipt_missing_same_tree_before_expected_target_stays_pending`：歷史提交 A 的 tree 與預期結果相同，但 A 不以 expected target 為 parent；後續撤銷後本次 merge 未發生，結果必須維持 `Pending`。
- `derive_uses_live_tip_when_snapshot_and_simulated_git_diverge`：stored snapshot tip=T0、SimGit 前進到 T1 → 重建目標為 T1 的 ship candidate，T0 integration evidence 不沿用。
- `v8_r2_unknown_outcome_stays_pending_then_done_without_remerge`（§11「合入成功但回應遺失」）：`SimGit.execute` 回 `Err(OutcomeUnknown)` 但實際已合入 M → store 不寫 result（型別上無法寫 Timeout）；推導 → `Pending` → `Waiting(GitOperationPending(op))`、不含第二個 Merge intent；`find_by_expected_result` 可查後再推導 → `ReceiptMissingRecovered` → Done；全程 `execute_calls == 1`。對照：若 provider 回 definitive `Failed{ProviderRejected}` → `NotInHistory` → `ClaimNotReady`＋`FormShipCandidate`。
- `s7_4_done_requires_closing_operations`：`required_closing_operations = {CloseIssue}` 且未執行 → actions = `GitOperation(CloseIssue)`，非 Close；執行成功後 → Close(Done)。
- `s12a_queue_order_fifo`：property：任意 ready_seq 排列，head 永遠最小 seq。

`p4_approval.rs`（§9.6）：
- `p4_resolution_surface_within_hunks`：resolution 區段全部被同檔 hunk 完整包含 → 進 reviewer／JEV 路徑。
- `p4_resolution_surface_outside_hunks_reapproval_no_jev`：區段在 hunk 外 → `AskMainAgent(ConflictScopeNeedsApproval)` 且 `trace.judgments` 為空。
- `p4_resolution_surface_overlapping_region`：區段 [10,30]、hunk [20,40] → `OutsideHunks{first_violation: [10,30]}` → `AskMainAgent(ConflictScopeNeedsApproval)`、`trace.judgments` 為空（「交集非空」不是判準）。
- `p4_resolution_surface_cross_file`：區段與 hunk 同行號、不同檔 → `OutsideHunks`。
- `p4_conflict_scope_judgment_branches`：WithinHunks＋reviewer Pass：`JudgmentStub::answer(ConflictResolutionScope, scope_unchanged=true, key K)`＋`auto_adopt_judgment[ConflictResolutionScope] == K` → `trace.derived_approval` Some、admit 後 `decisions` 多一列 `derived_approval`；`unavailable()` → `AskMainAgent(ConflictScopeNeedsApproval)`；reviewer Fail → builder 重解且 `adversarial_rounds` +1；scope_unchanged=false → `AskMainAgent(ConflictScopeNeedsApproval)`。
- `p4_conflict_scope_judgment_key_mismatch_asks_main_agent`：同上但 stub 回 key K′ ≠ K → `AskMainAgent(ConflictScopeNeedsApproval)`，`trace.judgments[0].outcome == AskMainAgent(KeyMismatch{K, K′})`，`decisions` 無新增列；`auto_adopt_judgment` 不含該點（authorized None）→ `AskMainAgent(NotAuthorized)`。
- `p4_derived_approval_six_bindings`：`DerivedApproval` 六欄缺一 → store CHECK 失敗；`resolution_diff_digest` 空字串 → CHECK 失敗；judgment 列為 `outcome='fallback'` 或 `point != conflict_resolution_scope` → trigger ABORT；source candidate 非 `conflict_resolution` 子代 → trigger ABORT；原 FinalApproval 列經 trigger 不可變。
- `s12_3_approval_applicability_four_cases`（fixture 版，兩路）：work_diff 變 → `NeedsRenewal(WorkDiffChanged)`；spec 變 → `NeedsRenewal(SpecChanged)`；`Resync` 子代（base 改、work_diff／spec 同）→ `ReusableByLineage{via}`、ship 綁定引用原 approval、無新 decision；只 target 變＋gate 重跑 Pass → `Reusable`；另：`Unrelated` candidate → `NeedsRenewal(SourceCandidateChanged{Unrelated})`。

`c9_replacement_fence.rs`：
- `c9_r1_create_before_fence_seen_by_second_scan`：⟨AuthorityScan, LegacyCreateClaim(x), Establish, AuthorityScan⟩ → 第二次 `Stop{non_terminal:[x]}`；`RequestDestructiveDelete` → `DeleteRefused(NonTerminalClaims)`。
- `c9_r1_create_after_fence_fails_closed`：⟨AuthorityScan, Establish, LegacyCreateClaim(x)⟩ → `CreateRejected`；`legacy_claims` 未新增、未刪除。
- `c9_r2_writer_blocked_and_no_delete_while_alive`：Established 後 `WriterWrite`／`WriterRestart` → `WriteRejected`；`live_writers` 非空時 `RequestDestructiveDelete` → `DeleteRefused(WritersAlive)`。
- `c9_delete_requires_post_shutdown_scan`：⟨AuthorityScan(全零), Establish, StopLegacy, RequestDestructiveDelete⟩ → `DeleteRefused(NoScanAfterStop)`（停服後沒掃描）；⟨…, StopLegacy, AuthorityScan(全零), RequestDestructiveDelete⟩ → `DeleteAllowed`；⟨…, StopLegacy, AuthorityScan(全零), WriterRestart(w), WriterStopped(w), RequestDestructiveDelete⟩ → `DeleteRefused(NoScanAfterStop)`（restart 清掉 clean_scan_after_stop）；⟨AuthorityScan, Establish, RequestDestructiveDelete⟩ → `DeleteRefused(LegacyNotStopped)`。

`invalidation_matrix.rs`：`s12_2_row_01_budget_increase` … `s12_2_row13_generation_identity_on_restart`，每列依 §8.3 表斷言三欄。另 `s12_4_freshness_class_correctness_requires_recheck`：Correctness 類 snapshot（GitTargetTip／PullRequest／SkillList）變化 → `LaunchRecheck.may_launch` Err（不得 launch）；ResourceRace 類（Quota）變化 → `may_launch` 不 Err，改為以新 snapshot 重新 `derive_next_step`。Quota case 的 `LaunchRecheck.pinned_snapshots_present` 是 bool，不能單獨識別 ResourceRace 與 Correctness snapshot；該 fixture 以新舊 facts 推導結果驗證 Quota 影響，不對這個 bool 做空轉斷言。四種觀測直接引用 §17.2 表：S1 由 12% 變 8%（weekly <10%）→ `ReadyJob` 換 S2（不是 `Waiting(WeeklyReset)`）；S1 5h 耗盡 → `ReadyJob` 換 S2；S1 RPM/TPM 限流 → `Waiting(RateLimitRetryAfter{retry_after})`、不換訂閱；全部訂閱 <10% 且 `api_fallback == AllowedAfterSubscriptions` → `ReadyJob(pi)`，`Forbidden` → `Blocked{NoEligibleAgentModel}`。

`s11_launch_recheck.rs`：五條件逐一失效 → `may_launch` Err（Launch TOCTOU）。
`v4_binding.rs`：六欄逐一 mismatch → `HistoryOnly([field])`；全吻合 → `Applied`；payload 無 hash 仍 Applied；AgentModel mismatch → attempt 標 ContractViolation、其 evidence 不接受。
`s8_plan_bootstrap.rs`：`validate_plan` 四條機械驗證＋`Evidence::new` 拒 Builder origin（C4 #379）＋gate pin 不隨外部新版改變。
`s9_skill_pinning.rs`：`InputManifest::new` required skill 不在清單 → `Err(RequiredSkillMissing)`；`s9_required_skill_invalid_rejected`：清單有該 skill 但 `validation == Invalid` → `Err(RequiredSkillInvalid{name})`，推導 → `Blocked{RequiredSkillInvalid}`、無 ReadyJob、`may_launch` 不會被呼叫；skill digest 改 → manifest digest 改、舊 job 不變；`list_digest()` 對含 Invalid entry 的清單可重現且含 Invalid 項（§4A.1）。
（`p3_preparation.rs` 移出 M1：P3 邏輯在 M7；M1 只以 `roundtrip.rs` 驗 `Preparation` 純資料與 `BudgetScope::Preparation` ledger 不影響 claim balance。）
`workflow_schema.rs`：六種 fixture＋nested＋chained：`validate()` Ok、`identity()` 等於寫死 hex、序列化往返相等；含 runtime key 的 JSON 反序列化失敗。

### C. store 測試（`crates/thala-store/tests/`）
- `migration.rs`：空 DB → `user_version 1`；`SELECT name FROM sqlite_master WHERE type='table' AND name NOT LIKE 'sqlite_%'` 的集合 == `schema::TABLES`（21 名；不以數字硬編）；`type='trigger'` 的名稱集合 == `schema::TRIGGERS`；`workflows` 欄位集合恰四欄；注入 `0002_broken.sql` → Err、`user_version` 仍 1、表集合不變。
- `crates/thala-store/tests/connection.rs::every_open_connection_enables_recursive_triggers`：in-memory 與 file connection 都驗 `PRAGMA recursive_triggers == 1`；同檔其他案例驗 foreign keys、WAL 與 timeout。
- `crates/thala-store/tests/immutability.rs::every_update_or_delete_guard_aborts_with_its_own_message`：每個 UPDATE／DELETE guard 都由自身錯誤訊息驗證；`replace_cannot_rewrite_historical_rows_by_primary_or_unique_conflict` 覆蓋 snapshot body_digest old→new、evidence／job 主鍵衝突與 candidate UNIQUE 衝突，且確認原列不變；同檔正向案例驗 evidence、candidate、git operation、plan、claim 的一次性轉移。
- `crates/thala-store/tests/write_transitions.rs::replayed_and_stale_head_merged_events_preserve_the_new_head`：回放結果為 `Ok((queue, false))`（已處理）；錯 seq 的 head caller 與 queue 內非 head caller 各得 `StoreError::MergeQueueHeadMismatch`，均不改 persisted queue。
- `constraints.rs`：`settlement_key` UNIQUE 擋重複 settle；`merge_queue` UNIQUE ready_seq；`derived_approval` 缺綁定 CHECK 失敗、非 adopted conflict judgment trigger ABORT、非 conflict_resolution candidate trigger ABORT；`judgements` `outcome='adopted'` 但 `reply_kind != 'answer'` CHECK 失敗；`claims` reject 無 reason CHECK 失敗；`candidates` git identity UNIQUE。
- `roundtrip.rs`：六種 workflow、兩種 candidate、Decision 全 kind、Job 含 RuntimeEnvelope、Snapshot 六 kind 寫入再讀回等值。
- `notifications_are_hints.rs`：寫 facts＋notifications → 推導；`DELETE FROM notifications` 後重組推導相等（V7）。
- `crates/thala-store/tests/facts_assembly.rs::store_assembles_claim_facts_for_scenarios_a_b_and_c` 驗證 store 組裝的 facts；`::running_jobs_from_other_claims_consume_global_capacity_independently` 以 global=1／per-harness=8 證明跨 claim job 觸發全域上限；`::running_jobs_from_other_claims_consume_harness_subscription_capacity` 以 global=8／per-harness=1 證明同 harness 訂閱上限；`::quota_snapshots_keep_each_agent_model_for_a_shared_harness` 驗同 harness 的多 model quota 各自保留並套用 availability。
- `crates/thala-store/src/facts.rs::load_claim_facts_rejects_latest_spec_content_version_mismatch` 端對端載入 latest spec row，並斷言內容 version 不符時的 `InvalidData` 訊息。
- `skill_list_lookup.rs`：`insert_job` 的 `skill_list_digest` 無對應 `snapshots(kind='skill_list')` → Err。

### D. 雙平台與 lint
- `tests.yml`：trigger `pull_request`＋`push: [main, feature/**]`；Linux fmt/clippy/test/cross-check＋mingw 安裝＋`cargo tree` 禁字步驟；windows-latest 真跑 `cargo test --workspace`。
- `.gitattributes`：`* text=auto eol=lf`＋fixtures／migrations／md 明示 `eol=lf`。
- `crates/thala-domain/tests/platform_contract.rs`：(a) workflow identity 只對「解析後 struct 的 canonical_json bytes」計算，從不對檔案 bytes 計算：把六種 fixture JSON 以 CRLF 行尾寫入測試自建的暫存目錄（thala-domain 無 tempfile 依賴，見 §13.4），再讀回 `serde_json::from_str` → `identity()` 仍等於寫死 hex；(b) `canonical_json` 對含 `\r\n` 的字串值，digest 以 bytes 計算且 Linux／Windows 相同；(c) 序列化往返以值相等斷言，不與 fixture 檔 bytes 比對；(d) migration SQL 的 digest 不參與任何 identity。Windows job 失敗即代表 identity 漂移，而非行尾。
- `purity_lint.rs`、`naming_lint.rs`（§2、§3；lint 讀檔先正規化 `\r\n`，掃描範圍與豁免見 §3 第 5 點）。
- 執行時間預算：單元＋表驅動 <5s、property <60s（`PROPTEST_CASES=256`；CI 512）、fixtures <5s、store <10s；全部在 `cargo test --workspace` 一次跑完。

---

## 12. 開發順序：工作包

分支 `feature/m1-core`；每包 `scripts/wt.sh add <pkg>` 建 `../paulsha-thala-worktrees/<pkg>`（分支 `wt/m1-core/<pkg>`），一包一個 owner，合併後 `wt.sh merge` 即刪，**編排者隨即 `git push origin feature/m1-core`**（builder 不 push），讓 `tests.yml` 的 Linux＋Windows 兩個 job 跑在每次合併結果上。

**前置（workflow 啟動前，由 Paul 或主 agent 完成，不是任何工作包）**：
1. `docs/m1-spec.md` 審定全文已 commit 到 `feature/m1-core`（含 R-22 doc-reference）。
2. 本機已安裝 mingw（`x86_64-w64-mingw32-gcc --version` 可執行）；workflow 第一步是這個 ops 檢查，失敗即中止。
3. `cargo fetch` 可連網。

**RULES 追加（寫進 workflow 的共同規則）**：
- WP1～WP13 不得修改 `Cargo.toml`／`Cargo.lock`／各 crate `lib.rs`／`naming.rs`／`.github/**`／`CHANGELOG.md`／`changelog.d/**`；需要新依賴、新模組、新名詞一律在 `spec_gaps` 回報，由編排者處理。
- changelog：既有 `changelog.d/m1-core.md` fragment 與 `CHANGELOG.md [Unreleased]` 只由 WP14 一次更新（整個 M1 經一個 `feature/m1-core → main` PR 進 main，R-09 只在該 PR 判定）。
- 每包驗收 = (a) 該包列出的測試在 worktree 內全綠且四個 gate 全綠；(b) merge＋push 後，該 commit 的 Linux 與 Windows 兩個 job 皆綠（驗收紀錄附 run URL）。Windows job 紅 → 該包 owner 在 `feature/m1-core` 上開修復包，不得進下一個依賴它的包。
- WP1～WP7 的驗收測試是各 crate 內 `#[cfg(test)]` 的純函式單元測試（只用該包與其前置包已存在的型別）；§11 B／C 的具名 fixture（`c1_*`、`c3_*`、`c7_*`、`p4_*`、`s12_*`、`v8_*`、`c9_*`…）只在 WP12／WP13 驗收欄出現，且都要 `assert_both_paths`。

**v0.3.10-m1 修訂（編排者裁決，10-08 晚）：WP1～WP5 合併為單一工作包 `wp1-5-domain-types`。** 原因：§4 的型別在同一個 crate 內互相引用（claim／authorization／plan／gate／spec／budget 引用 GitOperationKind、JudgmentPoint、QualificationKey、JobRef、WorkflowIdentity、Workflow、TaskClass、SnapshotKind、MergeStrategy、Surface），WP1 單獨無法通過「四個 gate 全綠」。合併後的交付物＝WP1＋WP2＋WP3＋WP4＋WP5 全部模組與單元測試；WP6 起的前置改為 `wp1-5-domain-types`。下表 WP1～WP5 的欄位仍是該合併包的內容分解，平行度一節中的「WP2／WP3／WP4／WP5 平行」不再適用。

| # | 工作包 | 前置 | 交付物 | 驗收測試 | 實際結果（merge commit／產出提交數） |
|---|---|---|---|---|
| WP0 | `workspace-skeleton` | — | 根 `Cargo.toml`（三 crate 全部 deps／dev-deps 一次宣告）、`.cargo/config.toml`、`rust-toolchain.toml`、`.gitattributes`、三 crate 空殼（`lib.rs` 含全部 `pub mod` stub、每個模組空檔）、`schema.rs` 常數骨架、`tests.yml`（trigger `feature/**`、mingw、`cargo tree` 步驟）、README 前置註記、`naming.rs`（對照表＋白／黑名單，之後凍結）、`purity_lint.rs`、`naming_lint.rs`（含 §3 第 5 點的掃描範圍）、`cargo fetch`。**不產出 `docs/m1-spec.md`、不安裝 mingw** | preflight 四步在空 workspace 全綠；兩個 lint 通過（含對已存在的 `docs/m1-spec.md`／`CLAUDE.md` 掃描通過）；push 後 Linux＋Windows job 綠 | `7ffce2b`；12 個包提交 |
| WP1 | `domain-core-types` | WP0 | `ids.rs`、`digest.rs`、`claim.rs`、`closure.rs`、`spec.rs`、`authorization.rs`、`plan.rs`、`gate.rs`、`persona.rs`、`budget.rs` | 單元：`canonical_json`（key 排序、`\n` 不轉換、`\r\n` 字串 bytes）、`Spec::validate` 三種錯誤、`validate_plan` 九種錯誤＋ValidLowConfidence、`NonEmptyString::new("")` Err、`Persona::all().len()==3`、`BudgetScope::all().len()==4`、`ledger_apply` 狀態鏈／`DuplicateSettlement`／`Overspend`、`Closure` 兩變體、`Budget::new` scope/owner 不一致 Err | 同一合併包 `a539653`；11 個提交（WP1～5 合併） |
| WP2 | `domain-workflow` | WP1 | `workflow.rs`、六＋二 fixture JSON | 單元：`validate()` 每種 `WorkflowError` 各一、六＋二 fixture `identity()` 等於寫死 hex、往返值相等、含 runtime key 的 JSON 反序列化失敗、`default_workflow` 五列、`route` 無 reason 不可 override | 同一合併包 `a539653`；11 個提交（WP1～5 合併） |
| WP3 | `domain-candidate-evidence-ship` | WP1 | `candidate.rs`、`evidence.rs`、`ship_candidate.rs`（`ShipBinding`、`ship_eligibility`、`approval_applicability`、`resolution_within_hunks`）、`skill.rs` | 單元：`evidence_applicability` 五種 NotApplicable 各一＋Applicable、provenance 變異不影響輸出、`Evidence::new` 拒 Builder、`Candidate` id 同 (tree,base) 同 id、`approval_applicability` 四態（`s12_3_approval_applicability_four_cases` 純函式版）、`resolution_within_hunks_table_has_five_cases` 五列、`list_digest()` 含 Invalid 項可重現、`valid_digests()` 只含 Valid；`ship_eligibility` 以手建 facts 覆蓋每種 `ShipBlocker`（需 `ClaimFacts` 的部分改用 `ship_eligibility_inputs` 結構，WP7 再接 facts） | 同一合併包 `a539653`；11 個提交（WP1～5 合併） |
| WP4 | `domain-job-snapshot-resource` | WP1 | `job.rs`、`snapshot.rs`、`resource.rs` | 單元：`accept_job_result` 六欄逐一 mismatch／全吻合／payload 無 hash、`InputManifest::new` Missing／Invalid／Valid、`LaunchRecheck.may_launch` 五條件逐一失效、`generation_after`、`liveness`、`FailureClass::recovery` 16 列、`decide_availability` 八列、`Snapshot::new` kind/body 不一致 Err、`freshness_class` 六 kind | 同一合併包 `a539653`；11 個提交（WP1～5 合併） |
| WP5 | `domain-judgment-decision` | WP1 | `judgment.rs`、`decision.rs`、`preparation.rs`（純資料）、`ports.rs`（三 trait＋`DeterministicFallback`） | 單元：`promote` 真值表五列（含 `KeyMismatch`、`NotAuthorized`）、`has_deterministic_rule` 表、`DecisionKind` 全 kind 序列化往返 | 同一合併包 `a539653`；11 個提交（WP1～5 合併） |
| WP6 | `domain-git-merge-queue-fence` | WP3、WP5 | `git_operation.rs`（`reconcile_merge`）、`merge_queue.rs`、`replacement_fence.rs` | 單元：`reconcile_merge` 五種結果各一（以 `GitHistoryPort` 的最小 fake）、`GitOperationResult` 無 Timeout 變體（編譯期）、`merge_queue_apply` 四種事件＋冪等、`view_for`、`fence_apply` 的 `c9_r1_*`／`c9_r2_*`／`c9_delete_requires_post_shutdown_scan` 四條（純狀態機，不需 facts） | `a94636f`；2 個包提交 |
| WP7 | `domain-facts-next-step-types` | WP2～WP6 | `facts.rs`（`ClaimFacts` 與子事實型別，純資料）、`next_step.rs` 型別層（`NextStep`／`NextAction`／`Derivation`／`DerivationTrace`／`Question`／`BlockedReason`／`WaitingCondition`／`Diagnostic`／`Producer`…，**無 `derive_next_step`**）、`ship_eligibility` 接上 `ClaimFacts` | 單元：`NextStep::new` 型別層非空（無法建構空 actions）、`BlockedReason` 無 `NeedsHuman`（naming lint）、`ClaimFacts` 序列化往返 | `8df6657`；4 個包提交 |
| WP8 | `testkit` | WP7 | `git_sim.rs`、`judgment_stub.rs`、`builders.rs`（`ClaimFactsBuilder`；`assert_both_paths` 先只做純推導路，store 路留 stub 回 `Ok`）、`strategies.rs`、`seq.rs` | `SimGit` 自測（CAS 失敗、strategy 篡改、receipt 遺失、`Err(OutcomeUnknown)` 注入、relation_to_tip、merge_preview conflicts）；`arb_open_claim_facts` 六種具名子策略產生的 facts 皆通過 `Spec::validate`／`validate_plan`／`Workflow::validate` 且 evidence 指向存在的 candidate | `53fe40a`；12 個包提交 |
| WP9 | `domain-next-step` | WP8 | `next_step.rs` 七段實作、`projection.rs` | `s7_2_next_step_nonempty`、`s7_2_no_legal_path_unreachable_in_named_scenarios`（九情境）、`s4_3_deterministic`、`c3_1170_projection_admitted`、`c1_authority_invariant_under_legal_evolution`、`v2_v3_applicability_ignores_provenance_and_workflow`（皆純推導路） | `ea72001`；5 個包提交 |
| WP10 | `store-migration-connection` | WP0 | `migrations/0001_init.sql`、`schema.rs`（`TABLES`／`TRIGGERS` 常數）、`migrate.rs`、`connection.rs`、`seq.rs`、`immutability.rs` | `migration.rs`、`connection.rs`、`immutability.rs`、`constraints.rs` | `034b509`；3 個包提交 |
| WP11 | `store-write-facts` | WP9、WP10 | `write.rs`（全部 `BEGIN IMMEDIATE`；`admit` 後套用 `queue_event`／`derived_approval`）、`facts.rs`、`merge_queue.rs`；testkit `assert_both_paths` 接上 store 路 | `roundtrip.rs`、`facts_assembly.rs`、`notifications_are_hints.rs`、`skill_list_lookup.rs` | `6c5f546`；3 個包提交 |
| WP12 | `fixtures-c1-c3-p4-s8-s9` | WP11 | `c1_authority_evolution.rs`、`c3_next_step_truth.rs`、`p4_approval.rs`、`s8_plan_bootstrap.rs`、`s9_skill_pinning.rs`、`s11_launch_recheck.rs`、`v4_binding.rs`、`workflow_schema.rs` | 該檔全部具名測試，每條 `assert_both_paths` | `950ef74`；3 個包提交 |
| WP13 | `fixtures-c7-v8-c9-matrix-platform` | WP11 | `c7_merge_queue.rs`、`c9_replacement_fence.rs`（fixture 版）、`invalidation_matrix.rs`、`platform_contract.rs` | C9、`platform_contract`、`s12a_queue_order_fifo` 為純契約，不適用 `assert_both_paths`| `306a0df`；5 個包提交 |
| WP14 | `docs-m1-spec-final` | WP12、WP13 | `docs/m1-spec.md` 與實作對齊；M1 changelog；README Usage；收攏缺口；兩處資料／fixture 小修 | 四個本機 gate 與 naming lint；完成後留在 worktree，不 commit | 無 merge commit；首輪回收提交 `31e20e1`；reviewer 第 2 輪修正已完成並通過四 gate，但本輪 diff 未提交（sandbox 的 `.git` 唯讀） |

表中「包提交」是 merge commit 第二父系相對第一父系的提交數，用於追溯工作包產出輪次，不代表人工 review 輪數。WP14 無 merge commit，因本 sandbox 對 `.git` 唯讀。

平行度：WP0 → WP1、WP10 平行 → WP2／WP3／WP4／WP5 平行 → WP6 → WP7 → WP8 → WP9 → WP11 → WP12／WP13 平行 → WP14。WP10 可與 WP1～WP9 全程平行（只依賴 SQL 與 WP0 的 `schema.rs` 骨架）。平行包只各自寫自己的模組檔，不共用任何可衝突檔案（`Cargo.toml`／`lib.rs`／changelog 已在 WP0 凍結），故預期零 merge 衝突。

---

## 13. 風險與開放問題

### 13.1 待 Paul 裁決（本規格先行選型，標「待確認」，不自行定案）
1. **名詞**（P1「既有名詞不足先提討論」）：(a) `work_diff` vs 計畫 §12.2 的 `claim-diff`：採 `work_diff`（§21A P4／§18 M2 用語）；(b) `Decision` 不在 §4A 名詞表，源自 §12.1 `decisions` 與 §4.2「主 agent 決定」；(c) Rust `Judgment`（CLAUDE.md）vs 表名 `judgements`（§12.1）並存；(d) 隱含 `StageId::PLANNING`（claim 無 plan 時 ReadyJob 的載體）；(e) `FormShipCandidate` 列入 `GitOperationKind`（§4A git 操作「PR、merge、issue、archive 等」的「等」）；(f) `RuntimeEnvelope`（§11.4 用語）取代主幹的 `RuntimeHandle`；(g) 規格使用而 §4A 未列的 Rust 識別字，請一次裁決：`ClaimFacts`（§5「只能由 facts 推導」的 facts）、`Closure`（§4A「結案」）、`LaunchRecheck`（§11「daemon launch 前必須重新確認」）、`InputManifest`（§9「stage 契約/input manifest」原文）、`QualificationKey`（§13.2「qualification key」原文）、`Resync`（C7「必要時 sync」的 lineage 名）、`ShipBinding`（§7「ship 綁定」原文；本修訂以它取代自創的 `MergeIntent`）、`ResolutionDiff`／`ResolutionSurface`（P4 v0.3.10「resolution surface」原文）。`naming.rs` 白名單只收本清單裁決後的名稱。
2. **C9 fence 是否列為 M1 出關 gate**（§18 範圍有、出關無）。本修訂已把「第二次 scan 必須在 StopLegacy 之後」寫成模型性質（§4、§11），不以是否出關為由省略。
3. **merge queue 排序鍵**：採 `ready_seq` FIFO；計畫只定義「preserves order」（§12A.2）。
4. **ready-to-ship 機械定義與 head 讓位**：ship 前 criteria 全 Satisfied 於 source candidate **且**現行 ship candidate 上無 integration `Failed`；integration Fail → `ClaimNotReady` 讓位、修復後以新 seq 重新入列（§9.1）。計畫只說 ready-to-ship ≠ 可 merge、C7 要求「不得需要 operator 協調順序」；讓位規則是本規格推導，待確認（替代案：head 不讓位、C 等 B 修完——會讓單一 claim 的修復阻塞整條 queue）。
5. **對抗 review 8 輪用完**：採 `Blocked{AdversarialReviewExhausted}`，由主 agent 決定 reject（§7.3「需要主 agent 決定 reject」）而非自動 reject（§7.4 將「8 輪用完仍不通過」列為 reject 例）。
6. **`Authorization.auto_adopt_judgment` 形狀**：`BTreeMap<JudgmentPoint, QualificationKey>`——逐判斷點且每點帶「被授權的 qualified key」；JEV 回覆 key 不等於它即不採用（§13.3／§13.4）。若裁決為整張 claim 單一開關，M1 仍需在他處保存每點的 qualified key（否則無法落實 hard downgrade）。
7. **`cancel_running_on_tighten` 預設 false**；計畫只說「由明確授權規則決定」。
8. **`blocked_ask_after_secs`／`blocked_deadline_passed`**：§17.2「超過授權的時限」在 M1 無時鐘，以外部事實注入；`None` 解讀為立即問。
9. **§12.2 R8 lineage-aware 沿用**（§8.3 列 8）：`Resync` 子代允許沿用父 candidate 的 review evidence（work_diff 相同）；**同一規則套用到 final approval：`approval_applicability` 對 `Resync` 後代回 `ReusableByLineage`，ship 綁定直接引用原 approval、不建派生紀錄**。P4 原文綁「source candidate」字面上不含 Resync 後代，但 §12.2 R8 與 C7「必要時 sync」要求 sync 不重新核准；請裁決：(a) 本規格的 lineage 沿用；(b) 嚴格三元綁定，每次 sync 都要重新 final approval。
10. **normal development「6＋必要時 3」**：以單一 kind 6＋plan 內 review stage 的 independence 表達，未讓 claim 綁兩個 workflow；若 Paul 要求 3 為獨立組合，需 child claim 巢狀。
11. **workflow「定義」vs「綁定」驗收標準**（§5.1 第 1 項）：採綁定（spec 定義）。
12. **`required_closing_operations` 的來源**：放在 plan（planner 決定）而非授權；§7.4「必要 issue 操作」未指定由誰宣告。
13. **Timeout／ProcessCrash 歸為 `Retry`**（可機械恢復）；計畫未明列。（git 操作的 timeout 另論：不是結果、保持 pending，§9.4。）
14. （已刪除：非 conflict 路徑不再建 `DerivedApproval`，§9.3。）
15. **M1 範圍邊界**：本規格把 P4 hunk 層（`resolution_within_hunks`、`merge_preview` 回 hunks、conflict flow 七段分支）留在 M1，理由見 §14 回應 20；P3 準備邏輯移出。若 Paul 裁決 P4 conflict flow 整體延到 M5，`ShipCandidate.conflict` 改為 `Option<ConflictInfo>` 只存不處理、第 4 段對 conflict 直接 `Ask(Question::FinalApproval)`。

16. **（編排者裁決，Paul 可覆核）§4 宣告的 pub 型別全部列入 `EXACT_WHITELIST`**：對抗審查後 WP0 實作發現 §4 的 139 個 pub 型別中有約 60 個不在 §3 的對照表或後綴白名單（NonEmptyString、Finding、Provenance、FailureClass、InputManifest、Question、Diagnostic…）。裁決：§4 是型別的單一來源，白名單由 §4 機械抽取；P1 的約束落在第 2 點（對外字串只用統一名稱），不是禁止內部型別存在。同時 Markdown lint 不再掃 `CLAUDE.md`（conventions 管理檔）。

17. **（編排者裁決，Paul 可覆核）不設 `Store` 型別**：`Store` 不在 §3／§4，WP10 改以自由函式 `connection::open_in_memory()`／`open_path()` 回傳 `rusqlite::Connection`，開連線即套 PRAGMA 並執行 migration；`StoreError` 走 `*Error` 後綴白名單。後續 §2.3／§5／§11 C 文字中的 `Store::open_*`、`load_claim_facts(&Store, …)` 一律讀作 `&rusqlite::Connection`；WP14 對齊文字。

### 13.2 實作風險
- **Windows cross-check**：依賴 mingw 編 bundled SQLite；本機（已實測）與 CI 皆未裝。mingw 是 workflow 前置的人工步驟（§2.2），不是工作包；workflow 第一步 ops 檢查失敗即中止。退路（`cargo check -p thala-domain -p thala-testkit`）不符 policy 的 `--workspace`，不採。
- **Windows 真跑**：沒有 `feature/**` push trigger 與每包 push，windows-latest job 到出關 PR 才第一次跑（§2.4 已改）；殘餘風險是 bundled SQLite 在 MSVC host 的編譯時間（約 2～3 分鐘），可接受。
- **離線依賴**：`proptest`、`tempfile`、`regex`、`walkdir` 不在本機 registry；WP0 需網路 `cargo fetch`。
- **proptest 生成空間**：`arb_open_claim_facts` 必須只生成可達狀態（以 builder 約束：plan 的 spec_version 與 workflow identity 一致、evidence 指向存在的 candidate），否則 `s7_2` 可能因不可達狀態誤報；九種具名情境各配單元 fixture 作為下界。這是 M1 最大的工時風險。
- **SimGit 與真 git 的差異**（§22.1「merge-commit／squash／rebase 各 strategy 如何生成可預測 result tree」）：C7 只證明純模型；M4/M5 live 對帳可能揭露 `ExpectedResult` 型別不足；hunk 清單（`git merge-tree --write-tree` 的 conflict 輸出）與 `ResolutionDiff` 的真實計算也在 M4/M5 才驗。
- **`AcceptanceCriterionId` 唯一性**：spec 內唯一、跨版本同 id 表同一條；刪除後不重用由 `Spec::validate` 不檢查（無歷史輸入），留 M2。
- **21 張表**：ship_candidates／job_results／budget_ledger／merge_queue／sequence 是為 V1 trigger 與 UNIQUE 約束拆出；若 reviewer 要求嚴格 16 張需併回 JSON 欄並失去 DB 層約束。表集合斷言以 `schema::TABLES` 常數維護，不硬編數字。
- **`docs/m1-spec.md` 不存在但已被引用**：由編排者在 workflow 前 commit（§12 前置 1），否則 R-22 doc-reference FAIL 且 builder 無規格可讀。
- **CRLF**：repo 目前無 `.gitattributes`；WP0 建立（§2.4）。identity 一律對解析後的 struct 計算，不對檔案 bytes。
- **SQLite per-connection PRAGMA**：`foreign_keys` 交易內無效、不持久化；歸 `connection.rs`，`migration.rs` 不再以空 DB 的 `foreign_key_check` 當證據。
- **C6 per-claim 獨立推導**只以「`derive_next_step` 只吃單一 `ClaimFacts`」保證；跨 claim 資源隔離在 M3/M4 以故障注入驗。
- **rusqlite 0.31**：日後升級需同步 `libsqlite3-sys`；`WITHOUT ROWID` 未使用，`last_insert_rowid` 不依賴。

### 13.3 引用 §22 的實作選型（本規格不裁決，只標 M1 處置）
- Git：system git CLI／gix／混用 → M1 只有 `SimGit`，ADR 留 M2。
- SQLite migration runner 細節 → §5 runner（單一交易、`user_version`）；備份（`VACUUM INTO` vs backup API）留 M4。
- Rust async／Tokio → M1 全同步；M3 daemon 再定。
- GitHub target-tip CAS 是否足夠（§22.1）→ M1 由 `GitOperationPort::execute` 契約表達（含 `Err(OutcomeUnknown)`），provider 實作留 M4。
- merge receipt 來源與遺失重查（§22.7）→ §9.5 `find_by_expected_result`，每輪推導重查、不重發；provider 實作留 M4。
- 衝突 hunk 清單取得（`git merge-tree`）與 resolution surface 檢查（§22.7）→ M1 `merge_preview` port 回傳 hunks；`resolution_within_hunks` 純函式（逐區段完整包含）。
- skill manifest 格式、清單穩定排序與 digest 算法（§22.6）→ §4 `list_digest()`（name 排序、含驗證結果）；掃描留 M3。
- JEV qualification 統計門檻與 rolling window → M1 只比對 `Authorization.auto_adopt_judgment[point]` 的 `QualificationKey`。
- notification retention／cursor compaction → M1 只有 `cursor_seq`。
- candidate ref 命名與保留期（§22.7）→ M2。
- thala-init、release manifest、schema 版本範圍（§22.7）→ M4；M1 只保證 `user_version` 單調且 migration 原子。

---

### 13.4 工作包回報的規格偏差（WP14 對齊文字；編排者已裁決者標「採用」）

| 來源 | 偏差 | 裁決 |
|---|---|---|
| WP10 | §5 三處 CHECK 改為 NULL 安全（claims.closure_json 的 reject 理由、decisions reject 的 `$.reason`、derived 的 `resolution_diff_digest IS NOT NULL`） | 採用；§5 文字以 `migrations/0001_init.sql` 為準 |
| WP10 | 7 個 trigger 的 RAISE 訊息沒有 `V1:` 前綴（claims_identity_immutable、candidates_identity_immutable、plans_content_immutable、evidence_content_immutable、git_operations_request_immutable、budget_ledger_immutable、budget_ledger_no_delete） | 採用：WP11 已補齊七個 `V1:` 前綴並更新 immutability 測試；§5 以 migration 為準 |
| WP10 | `migrate_with(conn, &[(u32,&str)])`＋`MIGRATIONS` 常數（測試縫）；整批 migration 單一交易（採 §2.3，非 §5 逐檔） | 採用 |
| WP10 | `next_seq(&Transaction) -> i64`（store 不依賴 domain 的 `Seq`） | 採用；WP11 在 facts 組裝處包成 `Seq` |
| WP10 | `crates/thala-store/tests/common/mod.rs` 測試種子模組；`TABLES: &[&str]` 沿用骨架簽名 | 採用 |
| WP0 | `naming_lint` 的 Markdown 掃描只單向檢查 §4→白名單；白名單凍結後規格改名需編排者重抽 | 採用；WP14 加反向集合比對 |
| WP1 | `ledger_apply(history, next)` 無 limit 可比，Overspend 不可達 | 採用新簽名：`ledger_apply(budget: &Budget, history: &[LedgerEntry], next: &LedgerEntry) -> Result<(), LedgerError>`，reserved＋settled 超過 `budget.limit` 回 `Overspend`；WP14 對齊 §4 文字 |
| WP1 | `Authorization.allowed_agent_models` 被改為私有欄位＋13 參數建構子，反序列化靜默去重 | 不採用：欄位依 §4 維持 `pub`；`Authorization::validate()` 對重複 agent＋model 回 Err，反序列化後必須呼叫 validate，不靜默改寫 |
| WP1 | `JevTypedFields::completeness()` 改回傳 `Result<(), Vec<&str>>` 別名 | 不採用：依 §4 的 `Completeness::{Complete, Incomplete{missing}}` |
| WP1 | Release 金額必須等於 reserved−settled（計畫 §12.6「release remainder」） | 採用，錯誤沿用 `InvalidTransition` |
| WP1 | ids.rs 多出 JudgmentId／SnapshotId／LedgerEntryId／ReservationId／ChildName／GateRevision 等 | 採用（合併包內後續模組會用到）；WP14 補進 §4 |
| WP1 | Codex sandbox 不可寫 `.git`，無法自行 commit | 由 `scripts/codex-harvest.sh` 在每輪回收時提交一次；merge 走 `--no-ff`，merge commit 訊息描述整包 |
| WP1～5 | WP0 的 `EXACT_WHITELIST` 只抽 §4，§7 等其他章節定義的 23 個型別（WorkflowKind、TaskClass、FanIn、KindParams、ProducerRole…）不在白名單；builder 用宣告巨集包住 `pub` 型別繞過 lint | 不採用巨集：白名單改為抽取**整份規格所有 code block** 的 `pub struct|enum|trait`（同步測試亦改為全規格）；新增 lint：`crates/*/src` 內禁止含 `pub`＋`struct|enum|trait` 或 `$vis` 的 `macro_rules!`。本輪授權 builder 修改 `naming.rs` 與 `naming_lint.rs` |
| WP1～5 | `FanInMember` 為規格外自創名、`FanInSet` 被改成 alias | 不採用：依 §7，`FanInSet` 是 `Children｜Producers｜Reviews` 列舉，刪除 `FanInMember` |
| WP1～5 | `evidence_applicability` 加第五參數 `current_seq`（§8.2 的 freshness 需要觀測 seq，但 V2 寫「恰四項」） | 維持四項：觀測 seq 併入第三項 `current`（`SubjectSurfaces` 增 `observed_seq: Seq`）；WP14 對齊 §4／§8.2 文字 |
| WP1～5 | `validate_plan` 未檢查 `workflow.bindings.satisfies` 的 criterion id 存在於 spec（§7 有要求，§4 的 `PlanValidationError` 無對應變體） | 採用：新增變體 `PlanValidationError::BindingCriterionUnknown`（WP14 補進 §4） |
| WP1～5 | `WaitingCondition` 暫放 job.rs；`FailureClass::recovery` 對 RateLimited 回空字串 subscription 佔位值 | `WaitingCondition` 依 §4 放 next_step.rs（本輪允許在該檔先定義此型別，WP7 續寫）；`recovery()` 對 RateLimited 回不帶 payload 的 `Recovery::Wait(WaitKind::RateLimit)`（或等價、不含假值的形狀），真正的 `WaitingCondition` 由 WP9 以實際資料組出 |
| WP1～5 | `Evidence`／`Snapshot`／`Candidate` 反序列化可繞過建構檢查（provenance persona、kind/body 一致、id＝Digest::of） | 採用 wire struct 模式：反序列化即驗證（與 `AcceptanceRecord`／`Budget` 一致），壞 observation 不得進入型別 |
| WP1～5 | `Digest` 序列化為 32 個數字陣列 | 改為 hex 字串（§5 digest 欄存 hex），重算 8 個 workflow fixture 的 identity hex |
| WP1～5 | `accept_job_result` 只在 `JobState::Launched` 取得 runtime envelope，Terminal／Ready 一律 RuntimeInstance mismatch | `Job` 保留最近一次 launch 的 `RuntimeEnvelope`（與 jobs.runtime_* 欄一致），`accept_job_result` 不因狀態丟失 envelope |
| WP1～5 | 錯誤訊息用「候選」等非統一名稱 | 對外字串一律用統一名稱（candidate） |
| WP1～5 | 提前寫了部分 `git_operation.rs`（WP6 範圍）且無測試 | 保留編譯所需的最小型別；WP6 負責完整實作與測試 |
| WP7 | `ChildClaimFact`／`DefinitionProblem`／`DefinitionStatus`／`Producer`／`ReconcileSummary` 只出現在註解或散文，白名單抽不到 | 採用：§4.X 補正式宣告（形狀依 WP7 實作），編排者同步把五個名稱加進 `EXACT_WHITELIST` |
| WP7 | freshness 的「目前觀測 seq」沒有權威來源（實作取 snapshots 最大 observed_seq） | 採用：`ClaimFacts` 增欄位 `observed_seq: Seq`（store 載入 facts 時的序號；純推導路由 builder 提供），freshness 一律用它；移除取最大值的推定 |
| WP7 | source candidate 不在 facts 時以空 surfaces 降級，誤報為 IntegrationEvidenceNotApplicable／ApprovalMissing | 採用：新增 `ShipBlocker::SourceCandidateMissing`，明確表達，不靜默降級 |
| WP7 | 「ship 前 criterion」邊界未定義；實作排除 `VerificationKind::GitSnapshot` 與映射為 `AcceptanceProducer::GitSnapshot` 的 criterion | 採用（WP14 寫進 §9.3） |
| WP7 | `ship_eligibility(facts, sc, source_commit, evals)` 四參數 vs §9.3 偽碼三參數 | 採用四參數（§4／§6.5 已如此）；WP14 對齊 §9.3 |
| WP7 | `NextStep`／`Derivation`／`DerivationTrace`／`Producer` 系列只 derive Serialize（含 `ShipBinding`），含 `JobResult`／`Judgment` 的聚合型別無 `Eq` | 採用：§4「全部 Serialize＋Deserialize＋Eq」的前提對這些型別放寬；`Diagnostic`／`DefinitionStatus` 的手寫 Deserialize 必須有測試（未知欄位 Err、往返） |
| WP7 | `TargetMoved` 取 `facts.merge_queue.current_tip` 而非 git port | WP15 已修：`derive_next_step` 入口讀一次 live `git.tip()`；facts/snapshot 只作提示且不一致時記 diagnostic，testkit 不覆寫 stored tip（§6.2 第 3 點） |
| WP7 | `DefinitionProblem` 九變體、`ProduceReason`、`AuthorizedProducer::Stage` 欄位、`ReconcileSummary` 十二欄為推定 | 採用（見 §4.X）；WP9 不得再改型別，有需要走 spec_gaps |
| WP7 | git_operation.rs 測試改呼叫 `ship_eligibility_from_inputs`（WP3 的 inputs 版保留為 `#[cfg(test)]`） | 採用 |
| WP8 | testkit 的 SimGit／JudgmentStub／CounterSeq／ClaimFactsBuilder 只在 §2.3 表格出現，白名單抽不到 | 採用：naming lint 對 `thala-testkit` 只查黑名單（§3 第 5 點修訂）；testkit 內規格未列的 pub 輔助 API（SimGit::advance／commit／set_conflicts／inject_outcome_unknown…、builders 的輔助函式、strategies 的 evolution）視為測試工具，WP14 在 §2.3 補一行說明 |
| WP9 | Wait 類失敗（RateLimited／AgentCapacity）一律 Waiting，永遠離不開；latest_stage_failure 不看較新 attempt | 採用修正：只計該 stage **最新 attempt** 的結果；Wait 類只在目前 resource facts 仍不可用時 Waiting，否則走 decide_availability／capacity 重新派工（§6.5 第 4 點、§6.7） |
| WP9 | Semantic 類失敗沒有釘住上一個 agent＋model | 採用修正：Semantic 類 repair 必須沿用上一個 attempt 的 agent＋model（§6.5 第 4 點「不換模型」）；若需區分，允許在 `ProduceReason` 加 additive 變體（WP14 補 §4.X） |
| WP9 | BlockedReason 文字以 Debug 格式塞 Rust 識別字，`SpecContradiction` 當萬用桶 | 不採用：對外字串只用統一名稱的固定文字；允許 `BlockedReason` 加 additive 變體（例如 DefinitionUnresolved、JobRecoveryBlocked、InputManifestUnavailable），`NeedsHuman` 仍禁止；projection 的 render 不得含 Rust 識別字 |
| WP9 | workflow_progress 的 Candidates／Comparisons 完成語意欠缺具名決策與 evidence 身分 | 採用已實作部分：六種 kind 各有測試；Candidates.selected 在 M1 沒有選擇 decision 時為 None；Comparisons.required 取 schedule 與候選數，done 不計無法歸屬比較 pair 的一般 reviewer evidence。選擇決策與比較 evidence 身分列 §13.5（wp9-gap-01／02） |
| WP9 | conflict flow 的 WithinHunks／reviewer／JEV 分支不可達：沒有 ResolutionDiff 來源 | 採用：`GitHistoryPort` 增方法 `resolution_diff(auto_merge: &TreeId, resolved: &TreeId) -> ResolutionDiff`（SimGit 實作）；推導：有 ConflictResolution 子 candidate → 以 port 取 diff → `resolution_within_hunks` → WithinHunks 且無 reviewer Pass → `Stage{reviewer}`；reviewer Pass → 問 JEV ConflictResolutionScope → Adopted → DerivedApproval；OutsideHunks → Ask(FinalApproval) |
| WP9 | TreeMismatch／StrategyMismatch 只 Blocked，Ask 要等 deadline；§6.5-6／C7-C 要求 actions 含 Ask | 採用例外：`MergeResultMismatch` 立即 `AskMainAgent(ResolveBlocked)`，不等 deadline（它不是等得到的狀態）；其餘 Blocked 照 §6.8 |
| WP9 | 九情境活性斷言放寬為接受「只有 Blocked（deadline 未到）」 | 採用，但每個只會 Blocked 的情境必須再以 blocked_deadline_passed=true 跑一次並斷言 Ask 出現 |
| WP9 | `find_producers` 為私有且簽名含 git／judgment；`StageId::PLANNING` 不存在 | 採用：保留私有簽名（WP14 對齊 §6.1）；ids.rs 加 `StageId::PLANNING` 常數（"planning"） |
| WP9 | 授權收緊無法重算：ClaimFacts 只有最新版號 | 採用：`ClaimFacts` 增 `latest_authorization: Option<Authorization>`（store 載入時帶最新版）；版號較新時以它重跑第 5 段，`cancel_running_on_tighten` 預設 false |
| WP9 | 定義失敗只在「全部問題屬 PlanMissing／PlanStale／SpecStale」才派 planner | 不採用：依 §6.5-2，命中任一即派 planner |
| WP9 | ApproveChildClaim 未檢查 `ChildClaimAuthorized` decision | 採用修正 |
| WP9 | JEV 採用值解析失敗時靜默取第一個候選 | 不採用：記 Diagnostic 並把該 Judgment outcome 記為 fallback |
| WP9 | `required_closing_operations` 含 CreateCandidateRef／RecycleCandidateRef／DeleteBranch 時無 intent | 採用：`GitOperationIntent` 加這三個 additive 變體 |
| WP9 | current_source／merge 對帳／validate_plan 重複實作；s4_3 打亂範圍不全、evidence 排序鍵不是 (seq, id) | 採用修正 |
| WP13 | 舊 integration evidence 對「target 前進後的新 ship candidate」該報 SubjectMismatch（§8.2 先比 subject）還是 SurfaceChanged(IntegrationTree)（§8.3 row 9）；builder 在 evidence_applicability 加了 surface 優先序特判 | 採用 SubjectMismatch：ship candidate 身分含 expected target，target 前進即新 subject；§8.3 row 9 文字改為 SubjectMismatch；移除 evidence_applicability 的特判（維持 §8.2 純規則）；C7-A 兩者擇一的文字對齊為 SubjectMismatch |
| WP13 | `ship_eligibility` 排除由 integration gate stage 產出的 criterion，並在 integration evidence 已 Failed 時抑制重複的 ApprovalNeedsRenewal(GateNotPassed)（§9.3 偽碼為無條件追加） | 採用；WP14 對齊 §9.3 |
| WP13 | thala-domain 無 tempfile dev-dependency，platform_contract 自製暫存目錄 helper | 採用（不加依賴）；清理失敗要回報不得靜默 |
| WP13 | row 13 fixture 名 §11 A 與 §11 B 不一致 | 採用 `s12_2_row13_generation_identity_on_restart`；WP14 對齊 §11 B |
| WP13 | spec 過期轉換期：ClaimFacts 只有 claim 綁定版本的 Spec 內容，row 3 無法用真實 store 路徑驗 SurfaceChanged(Spec) | 採用：`ClaimFacts` 增 `latest_spec: Option<Spec>`（store 載入最新版 spec 內容，與 latest_authorization 同模式）；evidence 的 Spec surface 以最新內容比對；row 3 改走真實 store 路徑，不得手改 facts.spec |
| WP13 | assert_both_paths 不適用於 C9 純狀態機、platform_contract 靜態契約、s12a merge queue property | 採用：這三類登記為「不適用」，直接測純函式 |
| WP13 | WP12／WP13 的 testkit 輔助 API 說明與缺口清單分支合併時有差異 | 採用：WP14 已將 testkit 輔助 API 說明收進 §2.3、已裁決項收進本表及 §4.X，未裁決項收進 §13.5；工作包追蹤檔已移除 |
| astra 程式碼審查 1 | V1 trigger 擋 UPDATE／DELETE，但 `INSERT OR REPLACE` 的隱含刪除不觸發 trigger，可改寫歷史 | 已修（WP15）：每條連線啟用並驗證 `PRAGMA recursive_triggers = ON`；所有歷史表補 DELETE guard；REPLACE／UNIQUE 衝突測試確認原列完全不變 |
| astra 程式碼審查 2 | receipt 遺失時以 ResultTree 搜 history，會把更早的同 tree 提交當成本次 merge（revert 循環） | 已修（WP15）：`find_by_expected_result` 綁 expected target direct parent；MergeCommit 另要求 source direct parent，Squash 要求唯一 parent 為 expected target 且 tree 相同；無法證明時維持 Pending（§9.5） |
| astra 程式碼審查 3 | derive_next_step 用 facts.merge_queue.current_tip（snapshot），未呼叫 `git.tip()`；testkit 預先覆寫 tip 掩蓋真實路徑 | 已修（WP15）：derive 入口讀一次 live `git.tip(target)` 供 reconcile／active_ship／eligibility／操作 target；facts tip 只作提示，不一致時用 live 並記 Diagnostic；assert_both_paths 不覆寫 stored tip；T0 snapshot／T1 SimGit regression test。撤回 WP7「由呼叫端填 current_tip」 |
| astra 程式碼審查 4 | §6.4-5「任一 applicable Fail 即 Failed」使 ReReview 後的新 Pass 永遠救不回（活鎖） | 已修（WP15）：判定使用每個 `(gate identity, subject)` 最新一筆 accepted applicable evidence；舊 Fail 保留為歷史，adversarial 輪數仍按 Fail 筆數計；Fail(ReReview)→同 subject Pass 序列測試 |
| astra 程式碼審查 5 | `MergeQueueEvent::HeadMerged` 無身分，重放會移除下一張 claim | 已修（WP15）：事件帶 claim id 與 ready_seq；domain reducer 回 `Ok((queue, changed))` 表示已套用或已處理，claim 仍排隊但 head／seq 不符回 `Err(event)`；store 對 mismatch 回 `StoreError::MergeQueueHeadMismatch` 並保持 rows 不變；補連續重放、錯 seq 與 queue 內非 head claim 的 stale caller 測試 |
| astra 程式碼審查 6 | `running_jobs_global` 只計當前 claim；訂閱計數鍵（harness）與查詢鍵（subscription）不一致 | 已修（WP15）：load_resources 在同一讀取 snapshot 統計全部 claim 的 running job；並行計數與查詢同用 harness 字串；quota snapshot 仍依 `(subscription, AgentModel)` 保留最新資料，同 harness 的多 model 各自套用 availability；補 quota 多 model store→derive 及分開限制 global／subscription 的跨 claim 測試 |
| WP14 | §11 A 把測試位置寫成不存在的 `tests/properties.rs`，且多個測試名與實際 `fn` 漂移；`validate_latest_spec_version` 與 `load_spec` 重複驗證 | 已修（WP15）：§11 A 改列實際檔名與 function 名，標明 testkit `builders.rs` 中的跨 crate fixture；移除重複 helper，端對端測試斷言 `load_spec` 的錯誤訊息 |
| WP11 | `load_ship_candidates` 可能持久化／回讀 `ShipBinding` | 採用：只持久化與重建 `ShipCandidate`；`ShipBinding` 欄位私有且不 Deserialize，載入後由 `ship_eligibility` 重新推導，維持 V8 唯一建構路徑（§4、§9.3） |
| WP11 | Reject JSON 的 domain serde 標籤與 SQLite `$.reason` CHECK 形狀不同 | 採用：store 寫入符合 DDL 的 flat Reject payload，載入時還原 tagged domain enum；SQL CHECK 不變（§5） |
| WP11 | `assert_both_paths` 的 materialized facts、schema gaps 與 fixture 補列語意未寫清 | 採用：§11 明定比較可重建欄位、只疊回登記的 schema-gap 欄位；要表達 launched job 必須寫 job row，不得只改 resource count |
| WP11 | PullRequest snapshot body 沒有 claim／repo 綁定欄 | 採用：snapshot 只在其 number 等於該 claim 成功 `CreatePullRequest` 結果時載入；GitTargetTip 則以 repo＋branch 比對（§6.2） |
| WP13 | WP13 fixture 名稱及純契約測試套用 `assert_both_paths` 的範圍不一致 | 採用：row 13 名稱統一為 `s12_2_row13_generation_identity_on_restart`；C9、`platform_contract`、`s12a_queue_order_fifo` 明列為不適用，見 §11 B／C |
| WP13 | 舊 integration evidence 對新 ship candidate 的優先失效原因 | 採用 `SubjectMismatch`：ship candidate identity 含 expected target，target 前進即變更 subject；§8.3 row 9 與 C7-A 對齊 §8.2 的 subject-first 規則 |
| WP13 | Target 前進後的 ship eligibility 過濾與重複 blocker | 採用：§9.3 用四參數簽名；排除 GitSnapshot 與由 IntegrationTree gate stage 產出的 criterion；同 gate integration evidence 已 Failed 時不重複加入 `ApprovalNeedsRenewal(GateNotPassed)` |
| WP14 | `replacement_fence` 在 fence 已 Established、legacy 已停止但仍有未解 authority 時的 scan 結果未登記 | 採用：`AuthorityScan` 在 `Established && (!legacy_stopped || unresolved_authority)` 時回 `Stop`；「停止 legacy」不會略過未完成 attempts、未對帳 git operations 或 live writers（§4 C9） |
| WP14 | `check_definitions` 的 `SkillSnapshotMissing` 是否比較 plan digest 未登記 | 採用：只檢查 `SkillList` snapshot 存在且 body kind 正確；不比較 `plan.skill_list_digest`（§6.3）；新 job manifest 仍使用最新 snapshot digest（§6.5） |
| WP14 | 新 job 使用新 skill list 對 immutable job 的影響未登記 | 採用：`input_manifest` 建立新 job 時使用最新 `SkillList.list_digest()`；既有 `Job.input` 與 launch digest 不變（§6.5，符合 §12.2 R12） |
| WP14 | `insert_spec`／`adopt_plan` 的 launched job invalidation 未登記 | 採用：插入較新 spec 會把受影響 claim 上 Spec-input stage 的 launched/current jobs 設為 `current=false`；採用改變 gate pin 的 plan 會失效輸出該 gate 的 launched/current jobs（§5、§8.3） |
| WP14 | store 載入 latest spec 時內容 version 與資料列 version 不一致 | 已修（WP15）：由 `load_spec` 的 identity/version 驗證回傳 `StoreError::InvalidData`，端對端測試斷言具體錯誤訊息；不保留重複 validator |
| WP14 | `s12_4` Quota 段無法從 `LaunchRecheck` 的 bool 識別 freshness 類別 | 採用型別限制說明：`pinned_snapshots_present` 僅是 aggregate bool；刪除空轉斷言，改由新舊 facts 的重新推導結果驗證 Quota 行為（§11） |
| WP14 | 四個 additive 型別不在凍結的 `EXACT_WHITELIST` | 採用：不改 `naming.rs`；`Completeness`、`ProduceReason`、`AuthorizedProducer`、`ScheduledProducer` 在 §4.X 以代數記法正式宣告完整 variants／fields，並明記其實作為公開型別；其餘 Rust 型別集合維持與白名單完全相等，naming lint 通過 |

### 13.5 M1 遺留缺口（M2 處理）

下列項目是 M1 已知的資料模型或持久化邊界；目前行為固定如表，M2 再決定擴充。已關閉列保留供追溯，不再是待辦缺口；已在 §13.4 裁決並對齊的 WP13 fixture／eligibility／testkit 項目不列為開放缺口。

| ID | 遺留缺口 | M1 目前行為 | M2 需決定 |
|---|---|---|---|
| wp9-gap-01 | Candidate selection decision | 沒有綁定 `CandidateId` 的 selection decision；`WorkflowProgress::Candidates.selected` 為 `None`。FinalApproval 不是 selection authority。 | 定義選擇 decision 變體、claim/candidate 綁定及持久化生命週期。 |
| wp9-gap-02 | Comparison evidence identity | 沒有 comparison-pair subject／evidence kind；`Comparisons.required` 依排程與候選數，`done` 不計無法歸屬 pair 的一般 reviewer evidence，現為 0。 | 定義 pair identity、producer／subject 綁定及 accepted-result 計數規則。 |
| wp9-gap-03 | Imported evidence sequence | 依 JobResult seq、再依 candidate AcceptanceRecord seq 排序；兩者皆無時使用 0，並以 EvidenceId 作次序。 | 確認無 JobResult／AcceptanceRecord 的 imported evidence 之權威 seq。 |
| wp9-gap-04 | ChildName 與 ClaimId 綁定 | 新 child 授權比對同 claim 的 `ChildClaimAuthorized` ClaimId 字串與 ChildName；已建立 child 由 `ClaimFacts.children` 依名稱查找。 | 定義 child ClaimId 的 canonical 推導，或將 ChildName 放入授權決策綁定。 |
| wp9-gap-05 | 收緊授權時取消 running job | `cancel_running_on_tighten` 預設 false；新 launch 與排程用最新 authorization，既有 running job 保留為 `Waiting(RunningJob)`。 | 若支援 true，定義取消 intent、executor 互動與結果對帳。 |
| wp9-gap-06 | Git-aware workflow progress | `workflow_progress` 只收 Workflow 與 ClaimFacts；純投影不呼叫 GitHistoryPort，沒有 Git merge 對帳完成結果。 | 決定傳入已推導的 ReconcileSummary/evaluations，或明定 facts-only projection 不含 Git completion。 |
| wp9-gap-07 | ProducerName 與 StageId 綁定 | projection 把 producer name 字串轉成 StageId，以相等值比對 plan stage，再依輸出與 job/evidence 判斷完成。 | 確認相同 identifier 字串為 canonical binding，或新增 typed mapping。 |
| wp11-gap-01 | 完整 Gate definition 持久化 | schema 無權威 gate definition 表；store 由 plan pins 與 evidence surfaces 合成 Gate，`how_to_execute`／`required_environment` 為空字串，fixture roundtrip 保留 caller 提供值。 | 定義 gate 完整內容的權威來源與持久化契約，或規定為 runtime configuration。 |
| wp11-gap-02 | 沒有內容的 latest version watermark | store 回報最大 materialized spec／authorization row version；roundtrip 只在內容 row 不存在時保留 caller watermark，不寫 placeholder row。 | 決定無內容版本是否為支援狀態；若支援，增加 watermark／pending-version 表示。 |
| wp11-gap-03 | child facts fixture seeding | store 從 claim rows 與 workflow declarations 重建 children；多個 declaration name 對應同 child workflow 時回 InvalidData。缺 child rows 時 roundtrip 保留 fixture summaries。 | 決定 child summary 是外部輸入，或擴充 fixture/write contract 加入完整 child claim/workflow。 |
| wp11-gap-04（已關閉：WP15） | merge queue current-tip authority | 已由 WP15 關閉：`derive_next_step` 每次讀取 live `GitHistoryPort::tip` 作為本輪權威；`GitTargetTip` snapshot／`MergeQueueView.current_tip` 僅作提示，不一致記 diagnostic；testkit 不改寫載入後的 persisted tip。 | 不再有 M2 決策；live Git tip 是推導權威，snapshot 是觀測提示。 |
| wp11-gap-05 | ResourceFacts authority | store 推導 running-job count、有 API budget rows 時的 API budget、quota snapshot subscriptions；無 schema authority 的 workspace capacity 仍可由 caller 提供。 | 定義每個 ResourceFacts 欄位的來源與需外部注入的 runtime resource authority。 |
| wp11-gap-06 | candidate_edges 對應 | `Candidate.lineage` 存在 lineage_json 並供 domain 使用；WP11 不從不完整 lineage 推測關係列。 | 定義 `resync`、`conflict_resolution`、`chain_input`、`selection`、`child_output` 各 edge 的來源映射。 |
| wp11-gap-07 | ChildName 持久化 | child claim row 只有 workflow identity／parent claim；重建遇多個符合 declaration 時回 InvalidData，不取第一筆。 | 定義每個 child ClaimId 到宣告 ChildName 的權威持久化 mapping。 |
| wp11-gap-08 | merge queue ready sequence | production `apply_event` 持久化呼叫端傳入的 ClaimReady seq；testkit 於 materialized rows 後配置 event seq。 | 確認 queue order 以 event seq、caller-observed seq 或獨立 queue position 為權威。 |
| wp11-gap-09 | evidence creation sequence | store insert 配置 created_seq，acceptance 配置 accepted_seq；Evidence domain value 不能指定 imported created_seq。 | 決定 imported evidence 的 canonical seq authority，以及 Evidence 是否帶 persisted creation seq。 |
| wp11-gap-10 | bulk ClaimFacts fixture writer 邊界 | doc-hidden store bulk writer 不偽造歷史 rows；testkit 顯式建立 evidence-origin job 與 queue claim/event rows。 | 定義跨 crate fixture API 的支援邊界，是否保留 doc-hidden API 或改為專用 test support。 |
| wp11-gap-11 | current runtime instance authority | schema 無 daemon runtime identity row；store 以空字串表達不可得，fixture 兩路都使用 caller 提供的 runtime identity。 | 定義 caller-injected runtime input，或將 domain 欄位改為明確表示 absent。 |
| wp12-gap-01 | immutable job 的歷史 skill-list snapshot | 新 job 用最新 list digest，既有 Job.input digest 與 plan pin 不變；ClaimFacts 仍只有每種 SnapshotKind 一筆，不能在新掃描後重建 launch-time list 內容。 | 定義 append-only SkillList history 與按每個 immutable Job.input digest 查回 launch-time snapshot 的 store contract。 |
| wp12-gap-02 | domain fixture 無法測 SQLite CHECK | domain-level fixtures 不開 SQLite，不能直接執行 SQLite CHECK；資料庫約束由 store `constraints.rs` 覆蓋。 | M2 若需要跨層約束測試，決定 fixture/測試 API；M1 不把 domain fixture 當成 SQL CHECK 證據。 |
| wp15-gap-01 | Git history parent topology authority | `GitHistoryPort::find_by_expected_result` 收到 expected target、source 與 strategy，且以 `parents(commit)` 過濾結果；缺 receipt 的 merge 只有 topology 相符時才恢復，否則 Pending。M1 對 Rebase 按 §9.5 的 direct-parent 規則，要求 expected target 為結果 commit 的 direct parent；多 commit rebase 的最終 commit 通常不符合，receipt 會成為 `NotInHistory`、缺 receipt 則維持 `Pending`。 | 每個 M2 Git adapter 必須提供完整 direct-parent 資料；若 provider 只回傳截斷 history，定義明確的 unavailable semantics，維持 fail-closed，不以 tree 相同替代 topology 證據；並定義多 commit Rebase 的 parent-chain 證據與恢復規則，再決定是否支援。 |
| wp15-gap-02 | MergeQueue apply outcome history | M1 reducer 以 `Ok((queue, true))` 表示已套用、`Ok((queue, false))` 表示已處理；head identity／seq mismatch 回 `Err(HeadMerged)`，store 轉為 `StoreError::MergeQueueHeadMismatch` 並不改 queue rows。Outcome 只回傳呼叫端，不持久化。 | 若 M2 需要事後稽核 stale caller 或 queue event，定義 append-only event history 的 schema 與 authority；M1 不保存 event log。 |

## 14. 審查回應（對抗審查 findings 逐條處置）

成立者已修進對應章節；此處只列「不採納」或「部分採納」的理由，以及已採納項的落點索引。編號依 findings 清單順序。

| # | finding | 判定 | 處置／理由 |
|---|---|---|---|
| 1 | C7-A：ready-to-ship 定義讓 claim 找不到可產出者、head 不讓位 | 成立（前半部分不成立） | 「找不到可產出者」不成立：§6.4 第 2 點原本就以 active_ship 為 integration 驗收標準的 subject，D1 的 Fail evidence 會成為 `Failed{..}` 並在 §6.5 第 3 點產生 builder repair——但原文只寫在 candidate 路徑，未明寫 ship candidate 路徑，已補明（§6.4、§6.5）。「head 不讓位」成立：§9.1 ready-to-ship 增 (b) 條件、`ClaimNotReady` 讓位、新 seq 重入；§11 新增 `c7_a_*` 兩條（讓位與對照）、九情境加入 `s7_2` 反向斷言。讓位規則列 §13.1 第 4 項待確認。 |
| 2 | `approval_applicability` 缺 Resync 分支 | 成立 | §4 四態（`ReusableByLineage`／`SourceCandidateChanged{lineage}`）、`s12_3_approval_applicability_four_cases`；處置選「lineage 沿用、不建派生紀錄」而非 finding 建議的「派生核准紀錄綁新 candidate」——因 finding 3／18 已確立派生紀錄只屬 conflict flow，且六綁定中 reviewer evidence／JEV 判斷在 Resync 情境不存在；列 §13.1 第 9 項待 Paul 裁決。 |
| 3、18 | 非 conflict 路徑硬造 `DerivedApproval` | 成立 | §9.3 非 conflict 路徑直接引用原 `FinalApproval`；`DerivedApproval` 只在 §9.6 `WithinHunks`；§5 增 `resolution_diff_digest` 欄、兩個 BEFORE INSERT trigger（judgment 必為已採用的 `conflict_resolution_scope`、candidate 必為 `conflict_resolution` 子代）；§13.1 第 14 項刪除；`c7_b` 斷言 `decisions` 無新增列。 |
| 4 | auto_adopt 缺 QualificationKey 比對 | 成立 | `Authorization.auto_adopt_judgment: BTreeMap<JudgmentPoint, QualificationKey>`；`promote(reply, auth, point)` 以它為唯一 qualified key 事實；`JudgmentPort::qualification()` 刪除（JEV 不自報 qualified）；`AskReason::KeyMismatch` 入 trace 與 `judgements.ask_reason`；新增 `p4_conflict_scope_judgment_key_mismatch_asks_main_agent`、`s13_3_promote` 補列。 |
| 5 | `s12_4` ResourceRace 一律 Waiting | 成立 | §6.7 第 1 點補 §12.4 語意；`s12_4` 改為四案例直接引用 §17.2 表（weekly <10% 換訂閱、5h 耗盡換訂閱、RPM/TPM 只 waiting、全空 → pi 或 Blocked）。 |
| 6 | git 操作模糊結果寫入後不可變 → 永遠到不了 done | 成立（Requery intent 部分不採） | `GitOperationFailure` 只剩 definitive 變體、`ProviderError(String)` 改 `ProviderRejected{code,message}`；`GitOperationPort::execute -> Result<_, OutcomeUnknown>`，Unknown 不寫 result（§4、§9.4）；`reconcile_merge` 五種結果與處置明列（§9.5）；新增 `v8_r2_unknown_outcome_stays_pending_then_done_without_remerge`。不另設 `GitOperation(Requery{..})` intent：重查是 `GitHistoryPort::find_by_expected_result` 的純查詢，每輪推導自動執行（可重入），不是一種 git 操作（§4A「git 操作」指變更），下一步以 `Waiting(GitOperationPending(op))` 表達。L1072 兩個驗收情境分別對應既有 `v8_r1`、`v8_r2` 與新增的 `v8_r2′`。 |
| 7 | C9 第二次 scan 未釘在 StopLegacy 之後 | 成立 | `FenceEvent::StopLegacy`、`legacy_stopped`／`clean_scan_after_stop` 狀態、`DeleteRefusal::{LegacyNotStopped, NoScanAfterStop}`；`c9_delete_requires_post_shutdown_scan` 四序列；`c9_bounded_model_check` 性質 (iii) 明寫；不以「是否出關 gate」為由省略（§13.1 第 2 項）。 |
| 8、11 | 工作包驗收引用後包型別；WP7 testkit 需 WP8 的 `ClaimFacts`（循環） | 成立 | §12 重排：`facts.rs`＋`next_step.rs` 型別層獨立為 WP7（前置 WP2～WP6），testkit WP8，七段實作 WP9；WP1～WP7 驗收改 crate 內純函式單元測試，fixture 名只在 WP12／WP13。 |
| 9 | `InputManifest::new` 只檢查缺 digest，Invalid 仍 pin | 部分成立 | 原文已寫「required_skill_digests ⊆ 清單 valid digests」（`valid_digests()` 只含 Valid），Invalid 本就會 Err；但錯誤未區分、下一步未定義、測試只寫「缺 digest」。已補：`RequiredSkillMissing`／`RequiredSkillInvalid` 兩種 Err、`Blocked{RequiredSkillInvalid|Missing}`、`s9_required_skill_invalid_rejected`。 |
| 10 | overlapping region 未寫期望 | 成立 | §4 `resolution_within_hunks` 判準寫成逐區段完整包含（含部分重疊、跨檔）；§11 `p4_resolution_surface_overlapping_region` 與 `p4_resolution_surface_cross_file` 期望明寫；WP3 表驅動 `p4_resolution_within_hunks_table`。 |
| 12 | `docs/m1-spec.md` 列為 WP0 builder 交付物 | 成立 | 規格由編排者在 workflow 前 commit（檔頭、§12 前置 1）；WP0 交付物刪除本文；§13.2 更新。 |
| 13 | Windows 真跑永不執行 | 成立 | `tests.yml` push trigger 加 `feature/**`；每包 merge 後編排者 push；每包驗收 = 兩個 job 綠＋run URL；Windows 紅由該包 owner 開修復包（§2.4、§12 RULES）。 |
| 14 | mingw 排進 LLM 執行的 WP0 | 成立 | mingw 改為 workflow 前置人工步驟＋workflow 第一步 ops 檢查＋CI apt-get；WP0 只做 `.cargo/config.toml` 與 `tests.yml`（§2.2、§12 前置 2）。 |
| 15 | 平行包共改 changelog／Cargo.lock 必衝突 | 成立 | changelog 只由 WP14 更新；WP0 一次宣告全部 deps／`pub mod` stub；RULES 禁 WP1～WP13 改 `Cargo.toml`／`Cargo.lock`／`lib.rs`／`naming.rs`／`.github`／changelog；「每包 PR」改為「本機 merge＋push、一個出關 PR」（§12）。 |
| 16 | 無 `.gitattributes`；CRLF 假紅 | 成立 | WP0 建 `.gitattributes`（§2.4）；identity 只對解析後 struct 計算；`platform_contract.rs` 改為 CRLF 寫入 tempdir 後解析 identity 仍等於 hex（原「std::fmt 平台換行」描述不成立，已刪）；lint 先正規化行尾（§3 第 5 點、§11 D）。 |
| 17 | `foreign_keys` per-connection；migration 測試空證 | 成立 | `connection.rs` 開連線契約（交易外設 `foreign_keys`／`journal_mode`（`query_row`）／`busy_timeout`，開啟後斷言回 1）；`migrate.rs` 只做 `BEGIN IMMEDIATE`→逐檔→`user_version`→`COMMIT`；store 寫入全 `BEGIN IMMEDIATE`；新增 `connection.rs` 測試（FK 違反插入必失敗）（§2.3、§5、§11 C）。 |
| 19 | P1：自創名稱未列待裁決、白名單自審 | 成立 | `MergeIntent` 刪除，併入既有名詞 `ShipBinding`（§7「ship 綁定」）；finding 建議的「併入 `GitOperationKind::Merge{..}`」不採——Rust enum 變體欄位無法私有，無法保證唯一建構路徑；`GitOperationIntent::Merge(ShipBinding)` 達到同一目的。其餘名稱列 §13.1 第 1 項 (g) 供裁決（其中 `InputManifest`、`QualificationKey`、`ShipBinding`、`ResolutionSurface` 是計畫原文用語）；`naming.rs` 凍結於 WP0，新名詞只經 WP14 與規格一起提交（§3 第 4 點）。 |
| 20 | M1 拉進 M2／M5／M7 項目 | 部分成立 | 採納：P3 準備邏輯（`Estimate`、`preparation_next_step`、`PreparationAnswer`、`p3_preparation.rs`）移出 M1，`preparations` 表與 `Preparation` 留最小純資料（§12.1 表名與 `BudgetScope::Preparation` 需要）；`ClaimOrSkip`／`SizingAndUsageForecast` 改「M1 不呼叫」。不採納：(a) `validate_plan` 四條——§6.3 `check_definitions` 需要它判 `PlanInvalid`，C1-#296 fixture 以 plan revision 建模，拿掉即無法推導下一步；(b) skill digest 與 `list_digest()` 含 Invalid——V6 是 M1 出關的 V1～V8 之一，§4A.1 Paul 已確認清單含驗證結果，實作只是 canonical_json 一個欄位；(c) P4 hunk 層——§7.2「下一步不得為空」要求 conflicting ship candidate 也有定義好的合法下一步，而 P4 v0.3.10 已給機械定義（Paul 已裁決），`resolution_within_hunks` 是純函式、SimGit 只需回傳 hunk 清單輸入值；拿掉會讓 M1 在 conflict 時只能 `Blocked`，反而違反 7.2。替代方案列 §13.1 第 15 項供 Paul 裁決。 |
| 21 | naming_lint 命中黑名單列舉文字 | 成立 | §3 第 5 點：Rust 全掃、`naming.rs` 自身排除；Markdown 只掃非 code-fence、跳過表格列與含「黑名單／禁止／禁用／不得」的行、支援 `<!-- naming-lint: allow -->`。 |
| 22 | `migration.rs` 16＋5 未限定 type | 成立 | 斷言改為 `type='table' AND name NOT LIKE 'sqlite_%'` 集合 == `schema::TABLES`，trigger 集合 == `schema::TRIGGERS`（§5、§11 C）；`notifications` 的 AUTOINCREMENT 產生 `sqlite_sequence` 已註明。 |
