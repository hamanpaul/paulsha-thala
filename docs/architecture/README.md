# thala 功能架構文件

這套文件以**功能為主（Feature-oriented）**呈現 `thala` 在 commit `4316f601c3c3fb32796a71db4db081db32f2eb39` 的架構事實，讓第一次閱讀的人直接回答三個問題：

1. **thala 是什麼、替誰做什麼事？**
   > **一句話定義**：`thala` 是替工程團隊與儲存庫 owner 自動編排多家 AI agents 完成「規劃→實作→獨立審查→測試 gate→合併出貨」的單一容器工作編排核心，以 SQLite `/state` 為核心工作狀態的單一權威，把能自動推進的步驟交給純函數決策引擎與 UID 隔離沙箱，把需要人類裁決的關鍵點（選方案、解卡、最終簽核）收斂為明確的 owner 介入介面。
2. **它有哪些功能，每個功能從誰觸發、經過哪些步驟、產出什麼、存在哪裡？**
   > 由「架構總覽」與 **11 張功能頁**（`01-work-intake` ～ `11-external-integration`）逐一呈現，每頁皆標註觸發者、執行步驟、產出物與儲存位置（`/state` SQLite、`/git` 受管裸倉庫、`/claim` 隔離 worktree、`/releases` 或宿主 `ops.jsonl`）。
3. **哪些地方需要 owner 介入（簽核、裁決、回答提問），哪些是自動的？**
   > 下方「自動執行 vs Owner 介入對照表」與各功能頁的步驟備註（`Owner 介入點`）明確區分自動迴圈與人工決策。

---

> 本文件描述 main 分支 commit `4316f601`（v0.0.1 之後）的原始碼，不代表之後的 main 或已部署版本的現況。閱讀時，以瀏覽器直接開啟 `docs/architecture/architecture.html`，再由頂部導覽列切換功能頁。重建驗證需準備指定 commit 的 Archify checkout，從儲存庫根目錄執行下列指令。

## 一張單（Claim）派進去後怎麼走？（總覽主線 `1 → 7` 與核心定位）

總覽圖（[architecture.html](architecture.html)）沿著編號 **`1 → 7`** 呈現一張工作單（`Claim`）從派單到出貨的完整閉環，並明確標出六大核心機制在 `thala` 中的位置與作用：

1. **派單受理（`1 派單受理`）**：User 或 Main Agent 透過 `thala submit` 送入 `Spec`（含驗收標準與 `jev_fields`）、`Authorization` 與選定的 **六大 Workflow 之一**，檢驗收件開關（`submit_allowed`）與評測選用的量測凍結名冊後寫入 SQLite `/state`。
2. **Core 決策與六大 Workflow（`2 Core 決策與六大 Workflow`）**：`thala-core` 每輪從 `/state` 載入完整 `ClaimFacts`，由純函數 `derive_next_step` 依綁定的六大 `WorkflowKind`（`SatisfyUntilDone`、`ClassifyChildren`、`MultiProducerIntegrate`、`CrossValidation`、`GenerateSelect`、`CompareTournament`）展開階段，推導可執行動作與等待／阻擋狀態：`ReadyJob`、`Waiting`、`Blocked`、`CreateChildClaim`、`GitOperation` 或 `AskMainAgent`。
   - **單拆分（`單拆分（Child Claim）`）**：當 Workflow 宣告 `children` 且 `Plan` 對應到宣告的子名稱時，若父授權 `child_claim_allowance` 已涵蓋且未超額，推導 `CreateChildClaim` 產生確定性 ID `<parent>+<name>`（深度上限 `CHILD_CLAIM_MAX_DEPTH = 1`），自父 `Budget` 扣除 `hold` 預留；若未涵蓋則發出 `AskMainAgent(Question::ApproveChildClaim)` 請 Owner／Main Agent 核准。非 `SatisfyUntilDone` 子單寫回 `/state` 獨立跑完後進入 `Waiting(ParentIntegration)`，由父單 `integrator` 透過 `FanIn`／`ChildOutput` 匯聚整合，並隨父單 merge 同一交易標記 `Done`。
   - **Decision 判斷層（`Decision 判斷層（Judgment）`＋`外部 JEV（Shadow 旁路）`）**：覆蓋全系統 **10 個 `JudgmentPoint`**（不是特定參數量的 2B 模型）。Core 主線透過領域層 `JudgmentPort` 呼叫，在 `4316f601` 固定傳入 `DeterministicFallback`（固定回覆 `Unavailable`，見 `core_loop.rs:1350–1361`），經 `judgment::promote` 嚴格分三路：① 回覆的 `QualificationKey` 與 `Authorization.auto_adopt_judgment` 吻合 → **`Adopted`（自動採納）**；② 4 個具確定性規則的決策點 → **`Fallback`（確定性規則退路）**；③ 其餘無確定性規則或未授權且無規則退路 → **`AskMainAgent`（停下問 Owner／Main Agent，由 `thala decide` 裁決）**。外部 **JEV（TypeSafe System One，`jev-latest`）** 則透過**僅限 shadow worker** 的 `JudgmentProviderPort`（`judgment_provider/mod.rs:43–55`）與獨立 CONNECT 代理 `thala-judgment-proxy`（限連 `api.typesafe.ai:443`）走 **Shadow 旁路** 稽核與校正，**永不直接接入 Core 或成為 authority**。
3. **Persona × Skill 組合（`3 Persona × Skill 組合`）**：Workflow 與 Plan 為每個 stage 指派三大 `Persona`（`Planner`、`Builder`、`Reviewer`）與 `required_skills`；`skills.rs` 掃描技能目錄產生 `SkillListSnapshot`（內容雜湊 `list_digest`），由 `resolve_required_skills` 驗雜湊並於啟動時物化至隔離工作區，決定角色契約、prompt 與 UID 池分類。
4. **資源調派與額度控管（`4 資源調派與額度控管`）**：依 `Persona`、授權模型清單與審查獨立性（`IndependenceRequirement`），檢查持久派工 gate（`dispatch_gates`）、各訂閱的週／5 小時視窗與並行 slot 上限（`SubscriptionAvailability`／`SubscriptionReservation`，週額度保留 10% 安全緩衝）以及 `Budget` 預留帳本（含父對子 `hold`）。**訂閱優先**，全部訂閱候選耗盡且授權與預算允許時才切入 `pi` API fallback，扣減預留後寫入 `ReadyJob`。
5. **隔離啟動與沙箱執行（`5 隔離啟動` → `沙箱 Wrapper 執行`）**：root `thala-daemon` 核對 `launch_gate_open_tx` 放行後領取 `ReadyJob`，依 `Persona` 從專屬 UID 池（`planner`／`builder`／`reviewer`，容器部署的本地測試使用無憑證 `candidate_test` 池）租用獨立 UID，建立 `/claim` 隔離 worktree、物化短效憑證與 skills，通過啟動前隔離 probe 後啟動 `job-wrapper` 降權跑容器內 `/opt/harness/bin/` 已安裝的 Agent CLI（支援 5 家：`claude`／`codex`／`copilot`／`pi`／`agy`；正式映像在建置時安裝各家當下最新版，`agy` 由 `THALA_AGY_FILE` 提供 host 目前的執行檔並記錄 SHA-256）或 `.thala/gates` 測試，結束寫出 `terminal.json`、清殘留程序、撤銷憑證並釋放 UID 租約。
6. **成果收割、獨立審查與額度結算（`6 成果收割`）**：`harvest` 讀取 `terminal.json`、經 `objects_import` 隔離驗包匯入 `/git` 建 `Candidate`、收割測試與依授權獨立性要求核驗的審查 `Evidence` 並於 `Budget` 帳本結算實際用量；未通過則回到步驟 2 自動派修。
7. **合併佇列、最終簽核與出貨（`7 合併與出貨`）**：集齊必備 Gate 後進入目標分支 FIFO `MergeQueue`。先形成 `ShipCandidate` 與 `refs/thala/ship/*`，再檢查出貨簽核，缺少或過期時由 Owner 回答 `FinalApproval`。衝突修復若已採納範圍未變的判斷，且既有簽核的候選、spec 與 work_diff 綁定符合條件，可形成 `DerivedApproval`（`next_step.rs:4822–4856`）。通過後以帶 `reconcile_merge` 冪等對帳的 `GitOperation` 在受管 `/git` 以 CAS 更新目標分支結案。

---

## 六大 Workflow 判斷、拆單與 Decision 決策點對照

### 1. 六大 Workflow 的領域映射契約與目前接線狀態（`workflow.rs:300–329`）
> **接線狀態說明（`4316f601`）**：`workflow.rs:300–329` 已定義 `TaskClass → default_workflow` 與 `RoutingOverride` 映射、`judgment.rs` 已列舉 `JudgmentPoint::TaskTypeAndDefaultWorkflow`，但兩者**尚未接入 Core 正式執行路徑**；目前執行期是由 `thala submit` 直接選定綁定 `WorkflowKind`，Core 每輪依既有綁定 Workflow 搭配 `DeterministicFallback` 呼叫 `derive_next_step`。下表整理領域層已定義的六大 Workflow 定位：

| `TaskClass`（任務分類） | 預設 `WorkflowKind` | 運作方式與拆單特性 |
| --- | --- | --- |
| `ComplexIssueDecomposition`（複雜大單拆解） | **`ClassifyChildren`** | 先由 `classifier` 分類再依 `children` 拆出子單，各自獨立執行後 `FanIn` 匯聚 |
| `Research`（研究型任務） | **`MultiProducerIntegrate`** | 多個產出者／子單各自探索產出，最後由 `integrator` 透過 `FanIn`／`ChildOutput` 整合 |
| `RefactorAlternatives`（多方案重構比選） | **`GenerateSelect`** | 由多個 `generators` 產出候選方案，再交 `selector` 依驗收標準挑選 |
| `EvaluationComparison`（評測／方案對比） | **`CompareTournament`** | 以 `RoundRobin` 或 `SingleElimination` 兩兩比較決出勝者 |
| `NormalDevelopment`（一般開發交付） | **`SatisfyUntilDone`** | Builder 實作 → 本地測試 gate＋獨立審查 → 未過自動派修直到驗收標準全部滿足 |
| *顯式指定／`RoutingOverride`* | **`CrossValidation`** | 透過 `required_independent_reviews` 與 `IndependenceRequirement` 強制多份獨立審查交叉驗證 |

### 2. 拆單（`CreateChildClaim`）把關規則（`next_step.rs:6504–6539`）
- **何時觸發**：父單 Workflow 宣告 `children`，且 `Plan` 將驗收標準映射到對應子名稱。
- **自動 vs 人工**：父授權 `child_claim_allowance` 已涵蓋該子名稱（或已有 `DecisionKind::ChildClaimAuthorized`）→ Core 直接建立確定性子單 `<parent>+<name>`（深度上限 `1`、從父 `Budget` 扣 `hold` 預留）；**未涵蓋則不擅自拆單**，改提 `AskMainAgent(Question::ApproveChildClaim)` 請 Owner 核准。
- **收攏與結案**：非 `SatisfyUntilDone` 子單不自行 merge，產出已採信的 terminal candidate 後進入 `Waiting(ParentIntegration)`，由父單 `integrator` 整合，於父單 merge 結案同一交易一併寫入 `Done`。

### 3. Decision 判斷層 10 個決策點分工（`judgment.rs:12–128`）
- **4 個具確定性規則退路（未授權採納時自動 `Fallback`）**：`TaskTypeAndDefaultWorkflow`（任務分類與 Workflow）、`AgentModelSelection`（選模）、`ReviewFindingClassification`（審查意見分類）、`FailureClassification`（失敗分類）。
- **6 個無確定性規則（未授權採納時停下走 `AskMainAgent`）**：`ClaimOrSkip`（受理／跳過）、`SizingAndUsageForecast`（規模與額度預估）、`PrCommentBlocking`（PR 留言阻擋）、`CostControlOptionEvaluation`（成本控制選項）、`ModelCapabilityEvidence`（模型能力證據）、`ConflictResolutionScope`（合併衝突修復範圍）。

---

## 自動執行 vs Owner 介入對照表

| 功能頁 | 誰觸發 | 自動執行的步驟 | 需要 Owner 介入的時機 | 產出與儲存位置 |
| --- | --- | --- | --- | --- |
| [01 工作受理](features/01-work-intake.html) | Owner（`thala submit`／`revise-*`） | 收件開關檢查（`submit_allowed`）、量測凍結名冊核對、lane 分流、背景抓取 GitHub issue 快照 | **必介入**：首次送出 `spec`／`authorization` 或修訂工作範圍；`LaneKind` 只限 `Coverage`／`FaultInjection`，`Cohort` 只是成員分類 | `claims`、`specs`、`authorizations`、`snapshots`（存於 `/state` SQLite） |
| [02 規劃與下一步決策](features/02-planning-next-step.html) | `thala-core` 每輪 tick 自動觸發 | 讀取 `ClaimFacts`、驗證 `Plan` 與 `PlanningRisk`、呼叫純函數 `derive_next_step` 推導並落盤 | **免介入**（全自動；推導結果可為 `ReadyJob`、`Waiting`、`Blocked`、`GitOperation` 或 `AskMainAgent`，僅需裁決時才發出 `JudgmentRequest`） | `ReadyJob`、`JudgmentRequest`、衍生狀態檢視（存於 `/state` SQLite） |
| [03 Agent 選擇與派工](features/03-agent-dispatch.html) | `thala-core` 派工階段自動觸發 | 定期探測容器內已安裝的 CLI（支援 5 家）、檢查持久派工 gate、依角色與獨立性選型、扣減預留額度、自動切換 `pi` API fallback | **原則自動**：僅當所有可用模型與 fallback 皆耗盡或需人工選用 `ChoosePi` 時才請 owner 裁決 | `discovery` 快照、`budget` 預留帳本、`Ready` 狀態 `Job`（存於 `/state` SQLite） |
| [04 Job 執行與隔離](features/04-job-isolation.html) | `thala-daemon` 每輪啟動迴圈自動觸發 | 租用獨立 persona／gate UID、建立 `/claim` worktree、注入短效憑證、跑隔離 probe、降權執行 `job-wrapper`、清場與撤銷憑證 | **免介入**（全自動；若隔離 probe失敗則自動關閘停派並告警） | `/claim` 隔離 worktree、`runtime.json`、`terminal.json`、`uid_leases`、`cred_grants` |
| [05 審查與測試 gate](features/05-review-gates.html) | `thala-core` 與 `harvest` 自動觸發 | 隔離匯入 builder commit、以無憑證測試 UID 跑 `.thala/gates/*.json`（unit／integration／hygiene）、依 `IndependenceRequirement` 排程 review／adversary（`None` 不檢查獨立性）、未通過時自動重修 | **原則自動**：測試或審查失敗會自動派發修復 attempt；超過重試上限才升級請 owner 裁決 | `/git` 的 `candidate` ref、`Candidate`、`GateFindings`、`Evidence`（存於 `/state` SQLite） |
| [06 合併與出貨](features/06-merge-ship.html) | `thala-core` 集齊必備 Gate 後自動入列 | 排入 FIFO `MergeQueue`、首位衝突檢測與自動 `Resync`、執行 `GitOperation` 寫入 `refs/thala/ship/*` 並以 CAS 更新目標分支 | **依簽核狀態介入**：佇列首位就緒後，先建立 `ShipCandidate`，缺少或過期簽核時由 owner 執行 `thala decide` 回答 `FinalApproval`；沿用簽核須符合 `DerivedApproval` 條件 | `ShipCandidate`、`MergeReceipt`（存於 `/state`）與 `/git` 的 `refs/thala/ship/*` 及目標分支 |
| [07 Owner 介入與簽核](features/07-owner-intervention.html) | 自動判斷點開立後由 Owner（`thala decide`）觸發 | 開立 `JudgmentRequest`、分離等待計時（`ApprovalWait`）、依當前問題與事實驗證回答、分類介入計次、判定直接救援違規、對帳 `ops.jsonl` | **必介入**：回答 `Select` 方案選擇、`ResolveBlocked` 解卡、`FinalApproval` 出貨簽核與 `OwnerSignoffRecord` | `AnswerRequest`、`JudgmentReply`、`InterventionRecord`、`OpsChainReceipt`（`/state` 與 `ops.jsonl`）；`OwnerSignoffRecord` 另存 `signoffs.json`、不入 DB |
| [08 量測與試跑（評測選用）](features/08-m5-trial.html) | 評測選用：宿主 `thala-ctl m5` 與 `thala-core` 取樣呼叫鏈觸發 | `egress_sampling=true` 時由 Core 的取樣執行緒每 2 秒取樣 `/proc/net`、宿主 `conntrack`＋`tshark` 外連擷取鏈、Core 每輪呼叫 `trial_envelope` 計算包絡與 `pair-run` 保留額度、超限自動關閘、定稿對帳 | **僅評測首尾介入（日常可不啟用）**：試跑前簽核並安裝量測凍結（`trial freeze install`），試跑結束執行 `m5 finalize` 定稿 | `MeasurementFreezeRecord`、外連擷取雜湊鏈、附 SHA-256 manifest 並經讀回比對的試跑定稿報告與證據包（拒絕重複定稿） |
| [09 容器營運與升級](features/09-container-ops.html) | 營運者（`thala-ctl`）與容器內 `thala-init` 觸發 | 變更前寫 `ops.jsonl`、開啟 `Drain` 排空並備份 DB、`thala-init` 退避重啟監督、重啟後清掃舊租約、週期磁碟守衛回收快取；容器內 release 晉升另檢查 Core 健康，失敗時切回前版，有備份且通過雜湊與排空等守衛才嘗試 DB 還原 | **營運變更介入**：發起 `build`、`upgrade-image`、`rollback-image`；`upgrade-image` 會停掉／移除／重建容器，驗證失敗時須人工 `rollback-image`，與容器內版本晉升分開；映像退版保留最新 state volume，災難 DB 還原另行操作 | `ops.jsonl` 雜湊鏈、`/releases/current`、SQLite 備份檔、容器健康狀態檔 |
| [10 狀態與稽核](features/10-state-audit.html) | 所有讀寫交易與 `witness_scan_tick` 自動觸發 | `open_checked` 驗證維護鎖與 schema、WAL＋FK＋只增不改觸發器、`IMMEDIATE` 交易、週期 `StateWitness` 掃描、唯讀 `monitor` 與 `doctor` 查詢 | **免介入**（Owner 可隨時透過 `thala status`／`inspect`／`doctor` 唯讀檢視，`open_checked` 需要時回 `SchemaNeedsMigration` 而不自動遷移） | `/state` SQLite 資料庫、單調遞增 `seq` 事件流、`StateWitnessRecord` |
| [11 外部整合](features/11-external-integration.html) | `thala-daemon` 排程與 `job-wrapper` 自動觸發 | 以專屬 `forge` UID 呼叫 `gh api` 抓取 issue 快照並處理節流；依 `harness/*.json` 契約展開參數、由 `stdin` 餵 prompt 呼叫容器內已安裝的 Agent CLI（支援 5 家） | **免介入**（憑證與 CLI 契約由容器配置與 `harness/*.json` 統一管理） | `/state` 中的 `Snapshot`、`ForgeFetchRecord` 與各 attempt 的 `terminal.json` |

---

## 檔案清單

| 檔案 | 角色 |
| --- | --- |
| `docs/architecture/pages.json` | 總覽與 11 張功能頁的導覽清單（標題、短標籤、路徑、一句話摘要） |
| `docs/architecture/facts.json` | 架構總覽的事實層（22 個功能與決策節點、4 個權限邊界、32 條關係與原始碼 SHA-256 錨點） |
| `docs/architecture/architecture.json` | 架構總覽的 Archify `architecture` IR |
| `docs/architecture/architecture.html` | 架構總覽交付 HTML（Archify 原版輸出＋功能導覽列與事實檢視抽屜 overlay） |
| `docs/architecture/features/README.md` | 功能頁索引、閱讀指南與建模規範 |
| `docs/architecture/features/<01..11>-<slug>.facts.json` | 各功能頁的事實層（參與者、逐步序列、原始碼證據、已知不確定） |
| `docs/architecture/features/<01..11>-<slug>.json` | 各功能頁的 Archify `sequence` IR |
| `docs/architecture/features/<01..11>-<slug>.html` | 各功能頁交付 HTML（含跨頁功能導覽列與事實檢視抽屜） |
| `docs/architecture/toolchain.json` | 釘選的 `architecture-fact-layer` skill 與 Archify 版本／commit／overlay 雜湊 |
| `tools/architecture_overlay.py` | 注入功能導覽列與事實檢視抽屜的 viewer overlay 工具 |
| `tools/architecture_feature_check.py` | 功能頁 `.facts.json` 與 `.json` IR 的靜態契約與原始碼 SHA-256 檢查器 |
| `tools/architecture_review.py` | 全套頁面（總覽＋11 張功能頁）的逐位元組重建與完整性檢查器 |
| `tools/architecture_integrate.py` | 單頁／全站交付、overlay 注入與導覽列同步工具 |
| `tools/architecture_browser.py` | 以無頭瀏覽器（`file://`）開啟每一頁，驗證導覽列切換、抽屜互動與版面不重疊 |
| `tests/test_architecture_docs.py` | 架構文件自動化回歸測試（含負向破壞偵測與 R-21 路徑衛生檢查） |

---

## 來源及重建

所有事實均釘在 `https://github.com/hamanpaul/paulsha-thala` 的 commit `4316f601c3c3fb32796a71db4db081db32f2eb39`。
重建與驗證時請將 `/path/to/archify` 替換為本機的 Archify checkout（commit `9045d28304f325409b5170198633bb653fc203b9`，v3.3.5），並設定 `ARCHIFY_UPDATE_CHECK_DISABLED=1`：

```bash
# 1. 檢查全部 11 張功能頁的事實層與 IR 契約
python3 tools/architecture_feature_check.py --all

# 2. 重新交付單一頁面並同步全站導覽列
ARCHIFY_UPDATE_CHECK_DISABLED=1 python3 tools/architecture_integrate.py overview \
  --archify-root /path/to/archify
ARCHIFY_UPDATE_CHECK_DISABLED=1 python3 tools/architecture_integrate.py --refresh-nav

# 3. 執行全套逐位元組重建與契約審查（總覽＋11 張功能頁）
ARCHIFY_UPDATE_CHECK_DISABLED=1 python3 tools/architecture_review.py \
  --archify-root /path/to/archify

# 4. 執行 pytest 自動化測試
python3 -m pytest -q tests/test_architecture_docs.py

# 5. 以真實瀏覽器（file://）開啟每一頁，檢查導覽列可點與四種桌面視窗尺寸
python3 tools/architecture_browser.py --all --output /tmp/thala-architecture-review

# 6. 執行 Archify visual-check
ARCHIFY_UPDATE_CHECK_DISABLED=1 node /path/to/archify/bin/archify.mjs visual-check \
  docs/architecture/architecture.html --json --out-dir /tmp/thala-architecture-review/visual-check
```
