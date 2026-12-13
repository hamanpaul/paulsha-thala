# thala 功能頁索引（Features）

本目錄收納 `thala` 的 **11 張功能頁**，與上一層的 [架構總覽](../architecture.html) 透過頂部導覽列互相切換。每張功能頁均包含三份成對檔案：

- `<NN>-<slug>.facts.json`：釘在原始碼 revision `4316f601c3c3fb32796a71db4db081db32f2eb39` 的事實來源（參與者、逐步呼叫序列、原始碼行號與 `excerpt_sha256`、已知不確定）。
- `<NN>-<slug>.json`：由事實層投影出的 Archify `sequence` IR。
- `<NN>-<slug>.html`：Archify `showcase` 交付並注入功能導覽列與事實檢視抽屜的獨立 HTML。

---

## 功能清單

| 序號 | 頁面 ID | 標題 | 導覽短名 | HTML | 摘要 |
| --- | --- | --- | --- | --- | --- |
| 01 | `01-work-intake` | 工作受理 | 受理 | `docs/architecture/features/01-work-intake.html` | Owner 送入 claim／issue、檢查收件開關（submit_allowed）與量測凍結名冊，將工作分流至對應 lane 並落盤於 SQLite /state。 |
| 02 | `02-planning-next-step` | 規劃與下一步決策 | 決策 | `docs/architecture/features/02-planning-next-step.html` | Core loop 每輪讀 ClaimFacts，依送件已綁定的六大 Workflow 驗證 Persona×Skill、傳入 DeterministicFallback 經 derive_next_step 推導本輪行動，並把關子單拆分授權與 FanIn 匯聚。 |
| 03 | `03-agent-dispatch` | Agent 選擇與派工 | 派工 | `docs/architecture/features/03-agent-dispatch.html` | 依 stage 角色與模型獨立性規則選用 harness／model，檢查持久派工 gate、訂閱額度預留與並行上限，必要時切換 API fallback。 |
| 04 | `04-job-isolation` | Job 執行與隔離 | 隔離 | `docs/architecture/features/04-job-isolation.html` | 為每個 job attempt 配置獨立 persona UID、隔離 worktree 與短效憑證，通過啟動前隔離 probe後以 job-wrapper 降權執行，結束後清場並撤銷憑證。 |
| 05 | `05-review-gates` | 審查與測試 gate | 審查 | `docs/architecture/features/05-review-gates.html` | 收割 builder commit 建立 Candidate，以無憑證測試 UID 執行本地 gate，並依授權的 IndependenceRequirement 排程與核驗 review／adversary 審查。 |
| 06 | `06-merge-ship` | 合併與出貨 | 合併 | `docs/architecture/features/06-merge-ship.html` | 集齊必備驗證的 Candidate 進入 FIFO MergeQueue，先形成 ShipCandidate，再檢查 FinalApproval；通過後於受管 /git 以 CAS 更新目標分支。 |
| 07 | `07-owner-intervention` | Owner 介入與簽核 | 介入 | `docs/architecture/features/07-owner-intervention.html` | 涵蓋 Select、FinalApproval、ResolveBlocked、簽核（signoffs）與提問回答，明確區分自動流程與人工裁決並驗證無直接寫碼救援。 |
| 08 | `08-m5-trial` | 量測與試跑（評測選用） | 試跑 | `docs/architecture/features/08-m5-trial.html` | 評測選用模式：透過唯一 active 量測凍結、試跑包絡守衛、外連擷取鏈與 pair-run 對照組量測；定稿附 SHA-256 manifest、讀回比對檢查完整性，並拒絕重複定稿。 |
| 09 | `09-container-ops` | 容器營運與升級 | 營運 | `docs/architecture/features/09-container-ops.html` | 映像升級會停止、移除並重建容器，驗證失敗提示人工 rollback-image；容器內 release 晉升另有 Core 健康檢查與受條件限制的回退流程。 |
| 10 | `10-state-audit` | 狀態與稽核 | 狀態 | `docs/architecture/features/10-state-audit.html` | 以 SQLite /state 作為全系統單一狀態權威，透過 WAL、FOREIGN KEY、只增不改觸發器、StateWitness 見證掃描與唯讀 Monitor 檢查資料一致性。 |
| 11 | `11-external-integration` | 外部整合 | 外部 | `docs/architecture/features/11-external-integration.html` | 以專屬 forge UID 唯讀同步 GitHub Forge 快照，並透過統一 JSON 命令表與轉接器收納 claude、codex、copilot、pi、agy 五家 Agent CLI。 |

---

## 功能頁建模規範

1. **參與者與步驟上限**：每頁參與者最多 8 個（`MAX_PARTICIPANTS = 8`）、步驟最多 30 個（`MAX_STEPS = 30`）；每個 `phase` 區段至少包含 2 則訊息，避免區段標籤重疊。
2. **總覽對齊**：每個參與者的 `overview_component` 必須對應 `docs/architecture/facts.json` 中的元件 `id`（或 `null`），讓讀者可在總覽與功能頁之間對照。
3. **版面與標點**：`sequence` 訊息的 `variant` 一律使用 `"default"`；不畫自畫箭頭（`from == to`）；不手動設定 `meta.viewBox`；非 `Linux｜Windows` 對照時使用「`／`」或「`、`」而非「`｜`」。
4. **事實核驗**：所有 `evidence` 錨點均由 `python3 tools/architecture_feature_check.py --all` 與 `python3 tools/architecture_review.py` 在 git revision 上逐位元組核對 `excerpt_sha256`。
