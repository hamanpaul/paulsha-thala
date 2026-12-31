# 功能頁說明

每張圖有三個檔案：`.facts.json` 記錄內容與程式依據，`.json` 是由它產生的圖形資料，`.html` 是成品。總覽圖在上一層，名稱為 `facts.json`、`architecture.json` 與 `architecture.html`。

| 序號 | 頁面 | 標題 | 摘要 |
|---|---|---|---|
| 01 | `01-work-intake` | 工作受理 | Owner 送入 claim／issue、檢查收件開關（submit_allowed）與量測凍結名冊，將工作分流至對應 lane 並落盤於 SQLite /state。 |
| 02 | `02-planning-next-step` | 規劃與下一步決策 | Core loop 每輪讀 ClaimFacts，依送件已綁定的六大 Workflow 驗證 Persona×Skill、傳入 DeterministicFallback 經 derive_next_step 推導本輪行動，並把關子單拆分授權與 FanIn 匯聚。 |
| 03 | `03-agent-dispatch` | Agent 選擇與派工 | 依 stage 角色與模型獨立性規則選用 harness／model，檢查持久派工 gate、訂閱額度預留與並行上限，必要時切換 API fallback。 |
| 04 | `04-job-isolation` | Job 執行與隔離 | 為每個 job attempt 準備獨立 worktree 與短效憑證，檢查通過才啟動 job-wrapper，結束後清場並撤銷憑證。容器部署另租用獨立 UID，同 UID 直接部署則共用部署帳號。 |
| 05 | `05-review-gates` | 審查與測試 gate | 收割 builder commit 建立 Candidate，執行該 repo 的 gate，並依授權的 IndependenceRequirement 排程與核驗 review／adversary 審查。 |
| 06 | `06-merge-ship` | 合併與出貨 | 集齊必備驗證的 Candidate 進入該目標分支的 FIFO MergeQueue，先形成 ShipCandidate，再檢查 FinalApproval，通過後以 CAS 更新受管 repo 的目標分支。 |
| 07 | `07-owner-intervention` | Owner 介入與簽核 | 涵蓋 Select、FinalApproval、ResolveBlocked、簽核（signoffs）與提問回答，明確區分自動流程與人工裁決並驗證無直接寫碼救援。 |
| 08 | `08-m5-trial` | 量測與試跑（評測選用） | 評測選用模式：透過唯一 active 量測凍結、試跑包絡守衛、外連擷取鏈與 pair-run 對照組量測；定稿附 SHA-256 manifest、讀回比對檢查完整性，並拒絕重複定稿。 |
| 09 | `09-container-ops` | 容器營運與升級 | 映像升級會停止、移除並重建容器，驗證失敗提示人工 rollback-image；容器內 release 晉升另有 Core 健康檢查與受條件限制的回退流程。 |
| 10 | `10-state-audit` | 狀態與稽核 | 以 SQLite /state 作為全系統單一狀態權威，透過 WAL、FOREIGN KEY、只增不改觸發器、StateWitness 見證掃描與唯讀 Monitor 檢查資料一致性。 |
| 11 | `11-external-integration` | 外部整合 | 以專屬 forge UID 唯讀同步 GitHub Forge 快照，並透過統一 JSON 命令表與轉接器收納 claude、codex、copilot、pi、agy 五家 Agent CLI。 |
| 12 | `12-direct-multi-repo` | 直接部署與多 repo | 服務以部署帳號執行，共用一套 Core 與 SQLite 管理多個 repo。加入 repo、同步上游、暫停與恢復都不必停機，升級 runtime 才會短暫停止服務。 |

## 更新

1. 修改 `.facts.json` 與 `.json`。每項敘述都要附程式位置，並以 `excerpt_sha256` 固定在同一個 commit。
2. 用釘選版本的 Archify 重新產生。版本記在 [toolchain.json](../toolchain.json)。
3. 執行檢查。

```bash
export ARCHIFY_UPDATE_CHECK_DISABLED=1
archify=/path/to/archify/archify
python3 tools/architecture_feature_check.py --all
node "$archify/bin/archify.mjs" deliver sequence docs/architecture/features/<頁面>.json \
  docs/architecture/features/<頁面>.html --repo-root . --quality showcase --json
python3 tools/architecture_integrate.py <頁面> --archify-root "$archify"
python3 tools/architecture_integrate.py --refresh-nav
python3 tools/architecture_review.py --archify-root "$archify"
python3 -m pytest -q tests/test_architecture_docs.py
```

總覽圖的類型是 `architecture`，頁面名稱用 `overview`。新增頁面要一併更新 `pages.json`、上表與測試。

- 每頁最多 8 個參與者、30 個步驟，每個階段至少兩步。
- 不畫自己指向自己的箭頭，`variant` 一律為 `default`，不設定 `viewBox`。
