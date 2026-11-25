# paulsha-thala M5 實作規格（v0.3.10 計畫 · M5 Bootstrap MVP Qualification / Same-repo Parallelism）— r6 修訂稿

> **r7（2026-10-26）**：owner 裁決 m5-owner-33～63 寫入（§14.3e）；受影響各列以「r7」標註。**r7b（同日）**：補錄 m5-owner-27～32；依 m5-owner-32／34 改寫 S-34、I-CP2、§9.5 第 2／7 點、F-COP3、F-COP9 與 WP11 列。**r7c（2026-10-29）**：owner 裁決 m5-owner-64（WP16 子 claim 結案 (c′)、integrator 多子輸入 (i)、子授權寫入守衛 (d7)）寫入 §0.4 C-17、§1.3、§4.3a、§4.15a WP16、§4.16、§4.17、§11.2、§12.2、§12.3、§13.1～§13.5、§14.3e、§14.6、§16；受影響各處以「r7c」或「m5-owner-64」標註。
> **2026-11-05 裁決追補**（實作期修訂，m5-owner-69）：m5-owner-69 取代 m5-owner-5／62 的「codex 驗收移 M6、容器 codex 不進試跑」部分，host 開發可多派 codex；容器 codex 納入 M5 試跑，仍須先通過 RC 實機驗收並經編排者登記才啟用。m5-owner-4 的真並行租約 UID 互不可讀、job HOME 停用遠端 plugin／第三方 MCP、job 期間無第三方外連條件完全保留。m5-owner-70 將動態調度列為 M6 第一項，M5 不實作（§14.3e、§15）。
> **版本**：M5 規格 v0.6（r6：r5 確認審查 N1～N9 修訂——兩支新 binary（`thala-judgment-proxy`、`thala-isolation-probe`）的 Dockerfile 授權、follow-up issue 讀回在 forge 路徑上的載體（`ForgeFetchRecord.issue: Option<ForgeIssueRecord>`）與 store 入口、issue 讀回改為無條件請求（刪除 304 路徑）、代理只連已驗證的 sockaddr、listener 自檢與 `PeerUnresolved` 規則、fixture 歸屬去除前向依賴、Q-F4 進 T1 前置與 J13，處置見 §0.12；r5：r4 對抗審查 27 項 finding 與 owner 裁決 m5-owner-20～26 修訂——子 claim 預算改為 `budget.rs` 新增的 hold 類 reservation（子樹全部結算後才退回）、JEV 外連改為容器內 CONNECT 代理強制、外送資料改為型別化白名單＋送前掃描、follow-up issue 讀回改由 forge worker 代取並加標記／作者／新鮮度檢查，處置見 §0.11；r4：owner 裁決 m5-owner-6～m5-owner-19 全部寫入，r3 §14 的 18 題「阻擋開工」全數裁決；其中與 r3 建議不同的 m5-owner-8、m5-owner-13、m5-owner-14（含 m5-owner-16 的抽換要求）重新設計，見 §0.10；r3：r2 經確認審查 5 項 finding 與 owner 新裁決 m5-owner-5 修訂；r2＝綜合稿 v0.1 經 r1 對抗審查 25 項 finding 修訂；未經 owner 凍結）。**日期**：2026-10-22（r6、r5、r4、r3 同日；r2：2026-10-21）。**來源計畫**：`docs/refactor-plan-v0.3.10.txt`（M5 列 L2183～L2230；§18.1 L2321～L2337；§12A.1 L1209～L1223；§17F L1675～L1733；§19A L2423～L2467；另引 L1297～L1313、L1499～L1501、L1932～L1938、L2683～L2729、L2854～L2858）。
> **產出流程**：範圍筆記 `$HOME/.claude/jobs/c6c6504f/tmp/m5/m5-scope.md`（由 sweep-plan／sweep-deferrals／sweep-code／sweep-env 合成）→ 兩份獨立草稿：**A＝契約優先**（`draft-A.md`，2042 行；先定型別、schema、不變式，再推行為）、**B＝營運與風險優先**（`draft-B.md`，1862 行；先定試跑流程、稽核、額度與止血，再推機制；B §0.6 列 15 條與 A 的差異）→ 綜合稿 v0.1（`m5-spec-synth.md`）→ r1 對抗審查（Claude Sonnet；`review-r1-findings.md` 25 項，編排者處置 `review-r1-note.md`：技術 finding 全部採納，owner 層級 10 題寫成暫定預設 Q-E1～Q-E10）→ r2 修訂稿（`m5-spec-r2.md`，處置見 §0.8）→ r2 確認審查（Claude Sonnet；`review-r2-findings.md` 5 項 finding）與 owner 新裁決 m5-owner-5 → r3 修訂稿（`m5-spec-r3.md`，處置見 §0.9）→ owner 裁決 m5-owner-6～m5-owner-19（2026-10-22）→ r4 修訂稿（`m5-spec-r4.md`，處置見 §0.10）→ r4 對抗審查（Claude Sonnet；`review-r4-findings.md` 27 項 finding、6 個 owner 判斷項 O-1～O-6）→ owner 裁決 m5-owner-20～26（2026-10-22）→ r5 修訂稿（`m5-spec-r5.md`，處置見 §0.11）→ r5 確認審查（Claude Sonnet；`review-r5-findings.md` N1～N9）→ 本 r6 修訂稿（處置見 §0.12）。取捨依序：(1) 計畫原文與 owner 裁決（`owner-rulings.md`：m5-owner-1～26、3a）；(2) fail-closed 與可稽核（獨立於主 agent 自述的證據優先）；(3) 改動最小（能用旁表就不 ALTER 既有表、能 additive 就不動既有契約）；(4) 不確定的 CLI 旗標、設定鍵、環境變數一律走 B 的 spike，不憑記憶寫死。逐項裁決見 §0.6。
> **檔案落點**：審定後為 `docs/m5-spec.md`；本稿只寫在工作流輸出路徑，未改 repo。
> **引用慣例**：計畫寫 `L####`；規格寫 `m4 §x`（`docs/m4-spec.md`）；草稿寫「A §x」「B §x」；程式寫 `crates/<crate>/src/<file>.rs:行號`（常省略 `crates/` 前綴），docker 與腳本寫 repo 相對路徑；凡影響設計的行號都已在 `feature/m4-core` `61945a7` 以 grep／sed 重新核對（2026-10-21，紀錄 §0.5、§0.7），計畫要新增的檔案標「新檔」。家目錄一律寫 `$HOME`（R-21）。全文不含任何憑證內容。
> **鐵律**：唯一規範來源為計畫；與程式衝突以計畫為準並列 §0.4，不翻案。owner 已裁決者照裁決寫（§14.1）；其餘 owner 問題依 scope §5 建議預設寫入並標「**暫定（待 owner 凍結）**」。migration 0006 只能 additive：本稿的 0006 **不 ALTER 任何既有表**，只 `CREATE TABLE`／`CREATE TRIGGER`／`CREATE INDEX`／`INSERT INTO schema_compat`／witness 基線 `INSERT INTO state_witness`（§4.13；r2、r3、r4 皆已在暫存 SQLite 上把 0001～0006 依序套用驗證，§0.8、§0.9、§0.10 末段；r3 起 0006 也不使用 SQL 牆鐘）。**不放寬 M4 容器安全政策**：`--cap-drop=ALL`、`no-new-privileges`、不掛 docker socket、唯讀 `/skills`、租約 UID 分離；egress 量測不給容器 `NET_ADMIN`；r4 的 daemon 內 JEV client 不新增 capability（以 daemon 既有的切 UID 能力降權到新增的固定服務 UID `judgment` 執行 curl），金鑰唯讀掛入、不進 image／log／argv（§10.5）；r5（m5-owner-22）的容器內 CONNECT 代理同樣不新增 capability（以固定服務 UID `judgment-proxy` 執行、只聽 loopback），是防程式錯誤的強制，不是對惡意 root 的封鎖（§10.6、§16）。M5 新 pub 型別全部先在 §4 code block 宣告，名稱已逐一比對 `crates/thala-domain/tests/naming_lint.rs` 的白名單與黑名單（§4.0、§4.15）。thala-domain 零 I/O。
> **repo 前提**：主 checkout `feature/m4-core` @ `61945a7`（M4 全部實作已合併、M4 PR 未開）；`origin/main` 為 `ea9680b`（M3 經 PR #5 合併），**M4 仍未進 main**，所以 cohort 候選 issue（M4 程式缺陷）在 main 上無從修——r2 以 RC commit 切出的專用 trial 分支 `m5-trial` 為 cohort target（§5.9；Q-E1），Q-B1 改為阻擋開跑；schema 最新 0005（`thala-store/src/migrate.rs:16`）；test-support 另以版本 6 註冊 release fixture migration（`migrate.rs:22`～`:29`），與真 0006 衝突，處置見 §4.13。M5 WP0 開工時依 Q-B1 的分支基準再 grep 一次本稿行號，結果記入 §14.6。**r3 重核（2026-10-22）**：主 checkout 已前進到 `9fab022`（`feature/m4-core`，合併 m4-x3-probe-evidence）；`git diff --stat 61945a7 9fab022 -- crates/thala-store` 為空，r3 新引用的 `connection.rs`、`migrate.rs`、`merge_queue.rs`、`write.rs`、`open_path_lint.rs`、`release.rs`、`db.rs`、`worktree.rs` 行號皆以 `9fab022` grep 核對。**r4 重核（2026-10-22）**：主 checkout 前進到 `e5a90d9`（`feature/m4-core`，合併 m4-docs-final）；`git diff --stat 9fab022 e5a90d9 -- crates` 為空，r3 引用的 crates 行號不變；r4 新引用的 `next_step.rs`、`facts.rs`（domain 與 store）、`decision.rs`、`workflow.rs`、`plan.rs`、`budget.rs`、`ports.rs`、`judgment.rs`、`authorization.rs`、`github.rs`、`0001_init.sql`～`0005_m4.sql`、`docker/uids.env`、`docker/Dockerfile` 與 `scripts/jev-complexity.py` 皆以 `e5a90d9` grep 核對；r4 完稿時主 checkout 又前進到 `d8c84df`（合併 m4-ci-fix），差異只動 `discovery.rs:1176` 以後、`objects_import.rs`、`wrapper.rs`、`thala-init` 與測試夾具，本稿引用的行號（含 `discovery.rs:515`）不受影響。**r5 重核（2026-10-22）**：主 checkout 仍在 `d8c84df`（`feature/m4-core`）；r5 新引用的 `budget.rs`（`:148 LedgerKind`、`:200 ledger_apply`、`:230`～`:239` 轉移表、`:299 balance`、`:330 root_cost`）、`facts.rs:1084 load_ledger`（`:1089` 的 SELECT）、`write.rs:7422 insert_ledger_entry`／`:7429 insert_ledger_entry_tx`、`next_step.rs:5009`（以 `balance()` 判 remaining）、`github.rs:801 endpoint_for`／`:893 parse_snapshot_body`、`decision.rs:224`、`0001_init.sql:74 budgets`／`:234 snapshots`／`:325 budget_ledger`、`0005_m4.sql:163 forge_etags`／`:180 forge_refresh_requests`、`docker/uids.env`、`crates/thala-daemon/Cargo.toml`（`test-support` feature、無 `zeroize` 依賴）皆以 `d8c84df` grep 核對。**r6 重核（2026-10-22）**：主 checkout 在 `feature/m5-core` @ `76e7843`（合併 m4-ci-fix2 與 r5 規格文件）；`git diff --stat d8c84df 76e7843 -- crates docker` 只動 `crates/thala-daemon/src/storage_fault.rs`，本稿既有引用的行號不受影響；r6 新引用的 `github.rs`（`:22 ForgePort`、`:31 ForgeFetchRecord`、`:113 command_for`（`:116` `--include`、`:118` `If-None-Match`）、`:304` 無 token 時整輪不服務、`:651 service_request_inner`（`:664`～`:667` 條件請求判定、`:696`～`:699` 回應解構）、`:825 parse_gh_response`（`:852`～`:865` 狀態碼對照，410 落入 `_ => Transport`；`:874` 字面量）、`:931` `mod tests`（15 處 `ForgeFetchRecord` 字面量））、`tests/github_refresh.rs:414`（1 處字面量）、`write.rs:1438 allocate_seq`／`:4793 reserve_forge_api_request`／`:4906 record_forge_response`（`:4974`～`:4994` served 規則）／`:5011 record_forge_api_response_tx`、`facts.rs:3536 forge_etag_has_valid_snapshot`／`:3553 load_forge_refresh_requests`、`forge.rs:33 ForgeResponseKind`、`snapshot.rs:40 SnapshotBody`、`docker/Dockerfile`（`:31`～`:33` builder 與 `:42`～`:44` test-builder 的明列 `--bin`；`:77` runtime-base 的 apt 清單已含 curl；`:131` builtin-release 摘要涵蓋 `/opt/thala/bin` 全部檔案；prod `:209`～`:213` COPY／`:221` chmod；ci-release `:233`～`:237`／`:242`；ci-test `:256`～`:260`／`:265`）、`docker/build.sh:14`（三種 target）、`crates/thala-daemon/Cargo.toml`（只宣告 5 個 `[[bin]]`，`thala-installer` 靠 `src/bin/` 自動探索）皆以 `76e7843` grep 核對。

---

## 0. 併入與修正總表（可稽核）

### 0.1 計畫章節 → 本規格落點

| 計畫章節（行號） | 內容 | 本規格落點 |
|---|---|---|
| §18 M5 列 L2186～L2208 | 範圍 S1～S12 | §1.1（逐條） |
| §18 M5 列 L2210～L2226 | 出關 X1～X8 | §1.2（逐條；每條具名 fixture）、§12.3 |
| §18 M5 列 L2229 | 明確不做 N1～N3 | §1.3 |
| §18.1 L2321～L2337 | 量測規則凍結：cohort、分母、48 小時、介入分類、對照組、成本門檻、報表 | §4.2～§4.5、§5、§6、§7 |
| §22.7 L2854～L2858 | 衝突 hunk 取得；candidate ref 掃描；「cohort 與介入分類表寫進授權的格式」；對照組配對規則 | §8.6（hunk）、§11.5（ref）、§5.1（授權綁定）、§7.4（配對） |
| §12A.1／§12A.2 L1209～L1233 | 同 repo 3+ 並行；L1221 授權限全域與每訂閱 job 數；L1223 MVP 即做每訂閱預留 | §4.6、§8 |
| §17F.2～§17F.7 L1675～L1733 | worktree 生命週期、Cleanup Zero、candidate ref 保留（L1719 不計入 Cleanup Zero）、GC 讀回三情境（L1733） | §4.5、§11.4、§11.5 |
| §17D.2 L1905；C4 L1961；L2078 | #1302 target identity | §7.5（X3 稽核） |
| §17D.5～§17D.6 L1932～L1938 | Thala 自己的交付由外部主 agent final approval；break-glass 必記介入、恢復後補 bug claim、反覆發生＝readiness 失敗 | §6.5（r4：bug claim 以事後開 bug issue 實現，C-15）、§8.5 |
| §19A L2423～L2467 | direct-subagent 基準、介入定義補充（L2455）、M6 門檻嚴格低於 baseline、external API budget（L2465～L2467） | §6.1、§7.3、§7.4、§11.1 |
| L1297～L1313 | JEV 逐用途 qualification、capability tier 帶 evidence、reviewer > builder、selection exploration | §4.9、§4.10、§10.1～§10.3；r4：§4.11a、§10.5（daemon 內 judgment provider） |
| §5.3～§5.4 L550～L565 | classify→children 需 Decision／政策授權才建立 child claim；巢狀時建立 child claim，parent 只依賴 child terminal artifact | r4：§4.3a、§11.2（Core 自動建立子 claim，m5-owner-13） |
| L1499～L1501；R23 L2497 | first-review quality → model evidence；quality 與 verdict 分開 | §4.11、§10.4 |
| P3 L2683～L2686 | 先 A 後 B：A 不派 agent job，B 是 research claim | §11.2 |
| P4 L2688～L2723 | conflict flow；L2723 未 qualified 時重新核准不算介入 | §6.1、§8.6 |
| R10／R11／R22 L2484～L2496 | 主 agent 離線正常等待；最終確認；review 最多 8 輪 | §5.6、§8.5 |
| P5 L2729 | 至少 8 張真實 development claim 在 Docker container 內走完 | §1.2 X2、§5 |
| L2399 | Docker Thala 在 M5 是 isolated RC／candidate | §2、§3 |

### 0.2 owner 裁決 → 本規格落點

| 裁決 | 內容（摘要） | 本稿解讀與契約影響 | 落點 |
|---|---|---|---|
| m5-owner-1 | claim 來源＝paulsha-thala 自己；owner 開 ≥12 個與 M5 工作包不重疊的 hardening issue；起算點＝凍結檔簽署後提交的第一張 claim，記 RC build-id | 凍結列記 `rc_build_id` 與 `issue_registry_digest`；cohort＝凍結安裝後提交、無 lane 的全部 claim；登記 issue 依序提交、跳號須登記 | §4.2、§5.1～§5.4 |
| m5-owner-2 | Thala 只在容器受管 repo 本機 merge；merge commit 由主 agent 原樣推上 GitHub；GitHub token 唯讀；不做 `CreatePullRequest`／遠端 push | `GitOperationKind` 不新增變體；`MergeBypassVerdict` 稽核推送的 first-parent 鏈；forge token 唯讀；r2：推送目標是專用 trial 分支 `m5-trial`（不是 main），證據走獨立分支 `m5-evidence`，注入走 `m5-inject`（只在受管 repo、永不推送）（Q-E1、Q-E8） | §5.9、§7.5、§8.5、§11.1 |
| m5-owner-3 | 試跑用 pi＋gemini-4-argon、claude haiku、copilot ~~gpt-5.4~~ `mai-code-1.1-flash`（r7，m5-owner-35） | `ApiEndpointKind::GoogleVertex`、`ApiProfileRecord.provider_env`、`HarnessKind::Copilot`、copilot 出貨表、discovery、quota、憑證交付 | §4.12、§9.4、§9.5 |
| m5-owner-3a | copilot CLI 1.0.59 回「disabled by the owner for this month (blocked: non-interactive)」；**列為 M5 試跑前置條件** | 本稿照字面：copilot 非互動啟用且 F-COP8 實機通過是 **T1 前置**（阻擋起算）；copilot 出貨表在通過前 `dispatch_enabled=false`；B 的「NoCopilot 路由」保留為**只有 owner 明示豁免時**才能用的唯一替代（新題 Q-D13） | §1.4、§5.1、§9.5 |
| m5-owner-4 | 接受容器內 codex `--sandbox danger-full-access`；必須在真並行下重驗租約 UID 互不可讀；必修 job HOME 停用 codex 遠端 plugin 與第三方 MCP 外連，並驗收 job 期間無第三方連線 | 設定層停用（`HarnessConfigFileRecord`）＋觀察層取樣（`EgressSampleRecord`）＋**host 端連線紀錄（`EgressHostEventRecord`，r2 提升為必要證據，Q-E6）**；真並行 UID 重驗以每 job 探針取證（結果經 pipe 回 daemon，agent 前後各一次）；**容器部署 codex `dispatch_enabled=false`，直到 codex 實機驗收通過**（fail-closed，Q-D14）；r2 曾把 F-CDX4、F-ISO8 列為 M5 出關硬條件——**歷史：r3 依 m5-owner-5 將 codex 驗收移 M6；現由 m5-owner-69 取代，見追加列與 §9.2** | §1.4、§9.1～§9.3 |
| m5-owner-5（2026-10-22） | Q-E5：縮小範圍——M5 只對試跑實際使用的 harness（pi＋gemini-4-argon、Claude Haiku、Copilot mai-code-1.1-flash）做租約 UID 互不可讀與 job 期間無第三方外連的驗收；容器 codex 的驗收（F-CDX4、F-ISO8 的 codex 部分）整個移到 M6；驗收前容器 codex 停止派工 | Q-E5 改已裁決。F-ISO8 改寫為「凍結路由實際使用的每個 harness＋model 在真並行下 UID 互不可讀」；新增 F-EGR9（每個組合的 host 端外連 `Clean`）與 F-RPT15（定稿 blocker (q) 改為「凍結路由任一組合缺 F-ISO8／F-EGR9」）；F-CDX4 移出 M5 fixture 總表、列 M6（§15）；刪除 `SignoffSubjectKind::CodexExitWaiver`、F-WVR1、I-CX3；codex 設定層停用與停派閘（F-CDX1～F-CDX3、F-CDX5～F-CDX7）仍在 M5 交付；依 Q-D13 豁免而未用 copilot 時，copilot 不在驗收範圍且維持停派（I-CP1） | §1.2、§1.4、§7.2 (q)、§9.1～§9.3、§12、§13.2、§14.1、§15、§16  **歷史裁決：codex 移 M6／不進 M5 的部分已由 m5-owner-69 取代；現行派工閘見 §9.2。** |
| m5-owner-6（2026-10-22） | Q-A3／Q-E2 時鐘：逾時一律以 `raw_wall_secs` 判定；最終核准等待與試跑自身用量造成的自動暫停只從 adjusted 欄扣（單次 ≤12h、總扣除 ≤24h），報表兩欄並列 | 照 r3 建議定案：凍結欄位 `wall_clock_policy`＝`ExcludeFinalApprovalWait`、`suspension_clock`＝`ExcludeSuspended`、`approval_wait_cap_secs`＝43 200、`deduction_total_cap_secs`＝86 400；Q-D7 (a) 一併由本裁決涵蓋 | §4.2、§5.6 |
| m5-owner-7 | Q-A4／Q-E3 介入分類：§18.1 主表＋§19A 補充（故障新增 decision、強制 reconcile、override 計入）；凍結命令對照表定類、不唯一預設計入；不計入只限四個具名類、逐筆 owner 簽註 | 照 r3 建議定案；命令映射表內容仍隨凍結檔於 T1 由 owner 簽署（不另列題） | §4.4、§6.1～§6.4 |
| m5-owner-8 | Q-E4 claim=None 的 break-glass：只列報表、不計入平均介入與零介入率；必須事後開 bug issue（follow-up 綁 issue），未開 issue 阻擋定稿；該 issue 進入 cohort 時窗則依一般規則 | **重新設計**（r3 建議 (a)「綁定當下所有未結案 item 各＋1」不採用）：刪除 `attribute_unbound_intervention` 與 `CohortItemView.attributed_interventions`；報表新增未歸屬區 `unattributed_break_glass`；`InterventionFollowUpRecord` 改綁 issue（所有 break-glass 一致），報表以 forge 唯讀讀回驗證；未 `Verified`（已沖銷的 witness 列除外）阻擋定稿 | §4.4、§4.5、§4.13、§6.5、§7.1～§7.3 |
| m5-owner-9 | Q-B8 介入載體：`interventions` 表（經 CLI）＋獨立稽核來源交叉比對（ops hash 鏈、witness、變更稽核觸發器） | 照 r3 建議定案 | §6 |
| m5-owner-10 | Q-D9 信任邊界：接受偵測級證據，出關報告寫「在偵測能力內為 0」並列已知偵測缺口 | 照 r3 建議定案 | §7.5、§16 |
| m5-owner-11 | Q-B7／Q-E9：每訂閱並行上限＝min（daemon 設定，所有執行中 claim 授權值的最小值） | 照 r3 建議 (b) 定案；r4 補：Core 建立的子 claim 授權不寬於父授權，加入 active 集合不會放寬最小值 | §8.2、§4.3a |
| m5-owner-12 | Q-E8：注入類 claim 一律對 `m5-inject`，store 層 target 白名單；`m5-trial` 禁止被 advance-target 移動 | 照 r3 建議定案；r4 補：子 claim 繼承父的 target 與 lane，既有觸發器照常檢查 | §5.9、§8.7、§11.2 |
| m5-owner-13 | Q-B3 子 claim：**Core 自動建立**（非主 agent 手動）；parent 關係、預算與授權繼承需明定；影響 Core 推導與 next_step，屬 Q-D2 授權範圍 | **重新設計**（r3 建議 (a) 主 agent 以 `--parent` 手動提交不採用）：plan 把驗收標準對到 `ChildClaim(name)` 且名稱在父 workflow 宣告內時，Core 推導 `NextAction::CreateChildClaim`；授權來源為父授權的 `child_claim_allowance` 或既有主 agent 核准；子授權逐欄收窄、預算以父 claim budget 預留扣除；確定性 id＋單一交易＋唯一索引保證冪等；`thala submit --parent` 移除 | §4.3a、§4.13、§11.2、§13.5 |
| m5-owner-14 | Q-B4 JEV shadow：**daemon 內建 JEV（System One）client**；金鑰留 host、外部唯讀掛入（不進 image、log、argv）；容器對 JEV 端點的外連白名單 | **重新設計**（r3 建議 (a) host 離線評估＋匯入不採用）：daemon 的 shadow worker 經 judgment provider 抽象呼叫 JEV；金鑰經 `sync-creds --harness jev` 交付、daemon 物化為 root 0400、每次只經 stdin 交給以固定服務 UID `judgment` 執行的 curl；每次嘗試與成本寫 `judgment_provider_calls`；外連以 host 紀錄對呼叫紀錄歸因並驗收 | §2、§3、§4.11a、§4.13、§9.3、§10.3、§10.5 |
| m5-owner-15 | Q-B5／Q-B6：tier 表放 daemon 設定（容器啟用、Local 停用、試跑前凍結）；first-review quality 由 reviewer 選填，未填記缺失、不默認通過 | 照 r3 建議定案；r4 補 F-RQ8（Missing 永不當通過或補分） | §10.1、§10.4 |
| m5-owner-16 | Q-B10：research multi-producer→integrate、generate/select、pairwise 各一例；Blob 補到能完成，缺口太大退回 Git 並記偏差；**決策模型可抽換**（judgment provider 抽象，JEV 只是目前唯一實作；shadow、sizing、selection 都經此抽象） | generate/select 與 pairwise 由 r3 的「擇一」改為「各一例」；新增 `JudgmentProviderPort`（thala-daemon）與資料型別（thala-domain），單一註冊點、契約測試；JEV 為唯一實作 | §4.11a、§10.5、§11.2、§12（F-WF6、F-WF9、F-JPV5～F-JPV7） |
| m5-owner-17 | Q-D1：Authorization 加 measurement_freeze digest（additive，舊授權 digest 不變），凍結內容存 `measurement_freezes`；無凍結 digest 的授權不得用於 cohort | 照 r3 建議定案；r4 補：子 claim 授權繼承父的 digest | §4.2、§5.1、§11.2 |
| m5-owner-18 | Q-D2：授權規格 §13.5 逐檔列出的既有檔變更（含 `next_step.rs` 的上限 min 語意、tier 規則、Core 自動建立子 claim 推導）；每處須列在規格並有對應測試，不得改變 M1～M4 既有測試期望；未列者凍結 | §13.5 改為逐處清單（檔案、函式／行號、變更、守護 fixture）；`next_step.rs` 六處；F-CHD12 跑 M1～M4 既有測試並掃描期望值未改 | §13.5 |
| m5-owner-19 | Q-D4：schema_compat (6,6,6)，M4 binary 遇 v6 判 TooNew 拒絕；rollback 到 M4 image 須還原備份 | 照 r3 建議定案；rollback runbook 明寫「先還原 0006 前的備份」 | §4.13 同步清單 3、4 |
| m5-owner-20 | r4 解讀 C-14 確認：P3 只管提交前的準備階段（仍不自動開研究）；Core 只在已提交、已授權且父授權含 `child_claim_allowance` 的父 claim 內自動建立子 claim | r4 解讀定案，不改設計；C-14 標「已確認」 | §0.4 C-14、§11.2 第 1 點 |
| m5-owner-21 | r4 解讀 C-15 確認：L1936「補 bug claim」以「開 bug issue 並讀回驗證存在」實現；是否納入 cohort 依一般規則 | r4 解讀定案；r5 依 finding 3、4、7 把讀回改為 forge worker 代取、加標記／作者／事件時刻／新鮮度檢查 | §0.4 C-15、§6.5、§11.1 第 5 點 |
| m5-owner-22 | r4 審查 O-2：JEV 外連以**容器內 CONNECT 代理強制**——judgment UID 只能走容器內本機代理，代理只放行 `api.typesafe.ai:443`；JEV host 寫死在程式（設定只能更嚴）、嚴格 URL 解析；加 host 端事後偵測；報告寫明此強制防程式錯誤、不防惡意 root | 新 §10.6：代理 `thala-judgment-proxy`（固定服務 UID `judgment-proxy` 23014）只聽 `127.0.0.1`、以 `/proc/net/tcp` 驗對端 socket 擁有者＝judgment UID；curl argv 寫死 `-q --proxy`、不含 `--noproxy`；`JEV_ENDPOINT_HOST` 常數＋`strict_endpoint_check`；代理事件經 pipe 寫 `judgment_proxy_events`；繞過代理由容器內取樣器與 host 紀錄雙重偵測 | §2、§3、§4.11a、§4.13、§9.3、§10.5、§10.6、§16 |
| m5-owner-23 | r4 審查 O-4：授權修改 `crates/thala-domain/src/budget.rs`（additive）——新增 hold 類 reservation，含完整轉移表、Overspend 檢查與單元測試；子 claim 須待子樹所有 reservation 皆 settle／release 後才退回父 claim 餘額；不得改變 M1～M4 既有 budget 測試期望 | 新 §4.3b：`LedgerKind` +`Hold`／`HoldSettle`／`HoldRelease`、`hold_settlement_for`；hold 列存 0006 新表 `budget_holds`（既有 `budget_ledger.kind` CHECK 不擴，維持 additive）、`load_ledger` 合併兩表；Core 檢查點在子樹全部終態後才寫 HoldSettle／HoldRelease；§13.5 列入 `budget.rs` | §4.3b、§4.13、§8.3、§11.2、§13.5 |
| m5-owner-24 | r4 審查 O-3：每個決策點只送型別化欄位白名單（不含 repo 程式碼、finding 全文、路徑或自由文字）；送出前跑與 shadow export 相同的機密／路徑掃描，命中即不送並記缺失 | `JudgmentOutboundRecord`（四個決策點的型別化 body，無自由字串欄）；`outbound_secret_scan` 與 `shadow export` 共用；命中 → `payload_refused`（不連網、記缺失） | §4.11a、§10.5 第 5 點 |
| m5-owner-25 | r4 審查 O-1：claim=None 的 break-glass 不加門檻，維持 m5-owner-8（只列報表、不計入、必開 issue），靠報表分布揭露 | 不加簽註或證據門檻；報表另列「claim=None 且無 Direct* 動作」計數（finding 5 的揭露部分） | §4.5、§6.5 第 5 點 |
| m5-owner-26 | r4 審查 O-5：無 allowance 時主 agent approve 子 claim → 以授權變更為父授權補一份只涵蓋該子名稱的 allowance（數值不超過凍結上限），Core 接著自動建立 | 答覆交易同時寫父授權新版本（`approve_allowance_for`）與 `AuthorizationChanged` decision；上限取凍結的 `child_allowance_cap`（無凍結時取 `DaemonConfig.child_allowance_cap`；兩者皆無 → 維持 `Blocked(AuthorizationNotDerivable)` 並 doctor） | §4.3a、§11.2 第 2 點、§13.5 |
| m5-owner-69（2026-11-05） | host 開發可多派 codex；M5 容器試跑納入 codex，取代 m5-owner-5／62 的移 M6／不進試跑部分 | （實作期修訂，m5-owner-69）：出貨預設 `dispatch_enabled=false`；WP18 以 RC 實跑 F-CDX4、codex 並行 UID 重驗及含 codex 的 F-EGR9，全通過並經編排者登記後才翻 true、納入凍結 `Full` 路由；未過維持停派、退回原路由並回報 owner。m5-owner-4 安全條件全保留；`codex:gpt-6-luna` 暫定 Tier2、T1 owner 簽署，不加 sol／astra；ReviewerAboveBuilder 不變 | §1、§4.10、§4.15a、§4.17、§7.2 (q)、§9、§12、§13.2、§14、§15、§16 |

### 0.3 M1～M4 延後項（scope §2）的去向

| 去向 | scope D 項 | 落點 |
|---|---|---|
| 納入 M5 且阻擋出關 | D-01（同 repo 3+ 並行）、D-05（queue 依序 ship、自動重建、P4）、D-06（C7-A／B／C 實跑）、D-11（每訂閱上限與預留、全域上限語意）、D-17（JEV shadow）、D-18（direct-subagent benchmark、價格表）、D-19（介入載體、break-glass）、D-20（capability tier、reviewer 高一級）、D-22（GitHub 真 token）、D-24（GC 讀回實跑）、D-25（十類故障注入）、D-28（cleanup 計數與單一出關命令）、D-34（codex danger-full-access，owner 已裁決接受＋重驗）、D-35（codex 遠端 plugin／MCP，必修） | §5～§11 |
| 納入 M5 前置補證 | D-04（長跑期間 `thala-ctl disk-guard` 排程）、D-15（codex 額度恢復後補跑 `docker/tests/wp14c.sh`）、D-31（J11 第 15～17 步以 `sync-creds` 補跑）、D-44／D-46（flaky，WP-F） | WP-F、WP18 |
| 納入 M5 量測或運行規則（只量測、不判定） | D-12（weekly／5h TTL 共用欄位造成的錯誤換訂閱次數）、D-37（憑證輪換失效次數）、D-39（0005→0006 升級與「不得以舊 binary 開新 DB」）、D-42（pi 在並行池的角色與上限）、D-27（Core 不在時 status／doctor 降級輸出） | §7.3、§4.13、§9.4、§11.3 |
| **部分改判** | D-14：owner 要求 pi 跑 gemini-4-argon（m5-owner-3），M5 新增 Google Vertex 端點；Azure／LiteLLM 仍不做（Q-B12 剩餘部分） | §9.4 |
| 條件式（dogfood 重現一次即開包，Q-C10） | D-02（首 tick supersede 預備的 Ready job）、D-29（`branch_mutation` 殘餘誤報；若需 schema 另開 0007，不併入 0006） | §11.3 |
| 另列、M5 不做 | D-03、D-08（owner 已裁決不做）、D-13（Q-C2）、D-16、D-21（Q-C4，可作 cohort issue 候選）、D-32／D-33（Windows：M5 只保 CI 綠，W-1 列 M6 前置，Q-C1）、D-36、D-38、D-40（Q-C8 評估）、D-41、D-43 | §1.3、§16 |
| 已查證關閉 | D-30、D-45、D-47、D-48 | scope §2.11 |

### 0.4 計畫與程式的衝突、留白（以計畫為準；記錄不翻案）

| # | 衝突或留白 | 計畫（行號） | 程式現況（行號，已重核） | 本規格處置 |
|---|---|---|---|---|
| C-1 | 「每訂閱並行上限」以誰為準 | L1221「授權明確限制全域與每訂閱同時 job 數」 | `write.rs:3421`～`:3425` 把**正在派工那張** claim 的 `authorization.max_concurrent_jobs_per_subscription` 傳入 `subscription_reservation_ok`，active 預留卻是跨 claim；`job.rs:918 dispatch_capacity_ok`（`:929` 全域、`:946` 每訂閱）、`:958 launch_capacity_ok`、`next_step.rs:7026 resource_capacity_wait`（`:7027`、`:7036`）同樣以單張 claim 授權判全域 | daemon 設定硬上限；r2 改為實際上限＝min（設定，**所有 active claim 授權的最小值**）——只取派工那張 claim 會讓較寬鬆的 claim 突破較嚴 claim 的上限（finding 17）；三處判定改用同一純函式（m5-owner-11 已裁決 (b)；§4.6、§8.2） |
| C-2 | 量測規則「寫進授權」 | L2323「寫進授權並凍結」、L2858「寫進授權的格式」 | `Authorization`（`authorization.rs:26`）無對應欄位 | `Authorization` additive `measurement_freeze: Option<Digest>`（`skip_serializing_if` 為 None，舊授權 digest 不變；比照 M4 `same_uid_opt_in`，`authorization.rs:41`）；凍結內容存 `measurement_freezes` 表（§4.2；m5-owner-17） |
| C-3 | reviewer 至少比 builder 高一級 | L1311、L2196 | crates 內 grep `tier`／`capability_tier` 無任何 tier 概念；選模只有 `IndependenceRequirement`（`authorization.rs:62`）與 `model_independent_for_stage`（`next_step.rs:6578`） | tier 表放 daemon 設定、規則確定性推導（m5-owner-15）；改 M1 選模推導屬需授權的既有檔變更（§13.5；m5-owner-18） |
| C-4 | 子 claim 產生 | L552（classify→children 需授權才建立）、P3 L2683（A 不派 agent job） | `claims.parent_claim_id` 欄已存在（`0001_init.sql:29`），Core 以 `load_children`（`facts.rs:2349`，讀 `parent_claim_id`＋`child_name`）等待；production 只寫根 claim（`write.rs:1584`、`:1713` 的 `parent_claim_id IS NULL`）；`DecisionKind::ChildClaimAuthorized` 已存在（`decision.rs:57`）但無 production 寫入者 | r4（m5-owner-13）：**Core 自動建立**。L552 要求「需 Decision／政策授權才建立 child claim」，故 Core 只在父授權的 `child_claim_allowance` 涵蓋該子名稱（建立交易內寫 `ChildClaimAuthorized`，origin＝core）或主 agent 已核准（既有 `ApproveChildClaim`）時建立；建立動作一律由 Core 經 `NextAction::CreateChildClaim` 與單一 store 交易完成，`next_step.rs:6052`～`:6065` 核准後回空集合的缺口由此補上（§4.3a、§11.2）；主 agent 不再以 `--parent` 提交子 claim（`SubmitPlacementRecord` 去掉 parent／child_name）；**不改 `SubmitRecord`**。P3 的範圍見 C-14 |
| C-5 | first-review quality 落點 | L1501、R23 L2497 | 無 quality 欄位；reviewer payload 只解析 `findings`（`harvest.rs:1308`） | 選填 `quality` 區塊、另表保存、缺值不影響 verdict（m5-owner-15；§4.11、§10.4） |
| C-6 | P4「自動」的判定 | L2190、L2723 | P4 規則在 `next_step.rs:4485`（conflict resolution review）、`:4541`（`JudgmentPoint::ConflictResolutionScope` 請求）；未查到 daemon 級串接測試 | 「自動」只在 scope 判斷點已 qualified 時成立；M5 未 qualified，主 agent 重新核准記 `UnqualifiedReapproval`（不計入） |
| C-7 | 衝突 hunk 取得方式 | L2854 計畫留白 | `thala-git/src/operation.rs:282 form_ship_candidate_preview_with_conflicts` 已產生衝突 preview | 沿用 M4 preview 輸出，不另定義（§8.6） |
| C-8 | M5／M6 成本門檻口徑 | §18.1 L2335（≤1.5×）；§19A L2457～L2463（嚴格低於 baseline） | — | M5 出關用 ≤1.5×；報表同列是否已達 M6 的 <1.0×（Q-A7 暫定 (a)） |
| C-9 | 介入定義兩處不一 | R4 L2331 vs §19A L2455 | `DecisionOrigin`（`decision.rs:87`）三值；`ManualRecovery` 無 production 寫入者（只在 `harvest.rs:1199` 解析） | 以 L2331 為母表，補 L2455 的 forced reconcile、bypass／override、malfunction Decision；不計入項也記錄（m5-owner-7；§6.1） |
| C-10 | X5「殘留暫存 ref＝0」與 L1719「candidate ref 不計入 Cleanup Zero」 | L2220、L1719 | `DoctorKind::TemporaryRefResidual`／`ThalaRefResidual`（`projection.rs:462` 起）與計畫用詞未逐項對應 | 分類表機械對應、逐項單元測試（§11.4） |
| C-11 | S2「worktree/HOME/input 互不干擾」未規定取證方法 | L2188、L1211 | M4 以 UID 租約、0700 job HOME、逐 attempt 隔離結構保證 | 每 job 探針取證＋CI cross-talk 測試雙層（§9.1） |
| C-12 | 計畫檔尾 L2860 自標 v0.3.8 | — | 檔名 v0.3.10 | 文書殘留，以條文為準 |
| C-13 | W-1 去向兩處寫法 | m4 §1.7、m4 O-08 | — | 統一為 M6 前置（Q-C1） |
| C-14 | r4：P3「準備 budget 快用完時問主 agent，不自動開研究」與 m5-owner-13「Core 在推導判定需要研究或子任務時自動建立子 claim」 | P3 L2683～L2686；L552、L565 | `producers_for_criterion`（`next_step.rs:6018`）在主 agent 核准後回空集合（`:6052`～`:6065`），沒有任何建立路徑；準備階段（`preparations`）不產生 claim | （r5：m5-owner-20 已確認）兩者範圍不同、並存：P3 管 **claim 前的準備階段**（A 不派 job、預算快用完問主 agent），r4 在準備階段不建立任何 claim，P3 照舊；m5-owner-13 管**已提交、已授權的父 claim 內**「plan 把驗收標準對到宣告的子 claim」的情形，由 Core 建立。研究子 claim 的結果只經父 claim 的 integrator（`StageInput::ChildOutput`）或既有 `ApproveSpecChange` 進入 development，spec 是否變更仍由主 agent 決定（L2686）；P3 形式的 A→B（主 agent 提交 research 根 claim、`--spec-input`）保留（§11.2 第 10 點） |
| C-15 | r4：L1936「恢復後補 bug claim」與 m5-owner-8「事後開 bug issue」 | L1936～L1938 | r3 稿的 `intervention_follow_ups.follow_up_claim_id`（未進 repo） | （r5：m5-owner-21 已確認）M5 的 claim 來源就是 issue（m5-owner-1），「補 bug claim」以「事後開 bug issue、需要時再提交」實現：follow-up 一律綁 issue（所有 break-glass，含 claim 已綁者與 witness 自動列），報表以 forge 唯讀讀回驗證；issue 在凍結期間被提交時依一般 cohort 規則（`rc_defect_added`，Q-D8）處理，未提交不阻擋定稿（§6.5） |
| C-16 | r4：N3「不把 JEV shadow 當已 qualified」與 m5-owner-14「daemon 內建 JEV client」 | L2229、L1297～L1307 | `derive_next_step` 以 `&dyn JudgmentPort` 取判斷（`next_step.rs:2049`），daemon 一律傳 `DeterministicFallback`（`core_loop.rs:904`、`:983`）；`ports.rs:114` 的測試鎖定 domain 恰有三個 trait | client 只服務 shadow：結果只寫 `judgment_shadow_results`，`derive_next_step` 照舊收 `DeterministicFallback`（I-JP1；F-SHD3、F-JPV6）；可抽換介面 `JudgmentProviderPort` 放 thala-daemon，不加進 `ports.rs`，以免改變 M1 測試期望（§10.5 第 1 點） |
| C-17 | r7c：WP16 子 claim 結案 (c′)——Core 建立的非 `SatisfyUntilDone` 子 claim 不自行 ship／merge，由父 claim merge 後在同一 store 交易以父的 ship／merge 紀錄寫 `Closure::Done`；父 integrator 在子 claim **未結案**時就取用其產出 | §7.4 L701～L705（結案只有 done／reject；done＝ship 前驗收標準已在正確 ship candidate 完成、git merge 成功且實際結果與受測結果一致）；§5.4 L565（parent 只依賴 child terminal artifact／evidence）；L729（完整性 property） | done 的唯一來源是 merge 對帳（WP16 工作分支 `74664095` 的 `next_step.rs:3931`～`:3995`；m1 V8，`docs/m1-spec.md:688`）；`DoneRecord` 三欄必填且 `deny_unknown_fields`（`closure.rs:14`～`:21`）；`derive_child_authorization` 去掉 `FormShipCandidate`／`Merge`（`child_claim.rs:126`）；hook 要求子 claim 已結案才派 integrator（`74664095` `next_step.rs:6107` 起） | **owner 確認（m5-owner-64，2026-10-29）**：接受 (c′)。子 claim 的 done 是父 merge 對帳（V8 仍成立：done 的唯一來源仍是 merge 對帳）在同一結案交易的確定性後果，與既有父 reject 級聯同一模式；子 claim 的驗收標準在子 claim 自己的 candidate 上驗，integration 由父的驗收標準與 gate 在父 ship candidate 上驗。§5.4 的「child terminal artifact」解讀為**子 claim 已採信的 terminal candidate**（`child_output_ready` 判定就緒者），不要求子 claim 先結案。不新增 `Closure` 變體、不動 DDL、不放寬子授權；「等待父整合」以 `Waiting(ParentIntegration)` 表達，滿足 L729（§4.3a、§11.2 第 6、8 點；§14.6 WP16-01、WP16-08） |

### 0.5 對 scope 與兩稿的更正（repo 原文為準；本稿 2026-10-21 重核）

| # | 原寫法（出處） | 實際（已核對） | 影響與處置 |
|---|---|---|---|
| N-1 | A 以 `ALTER TABLE claims ADD COLUMN submitted_unix`、`decisions ADD COLUMN decided_unix`、`job_results ADD COLUMN terminal_unix`；B 以旁表但 claim 終態時間引用「`decisions.decided_unix`」（B §7.1 第 2 點），而 B 的 0006 並未建立該欄 | `claims.closure_unix` **已存在**（`0002_m2.sql:31`，`close_claim_tx` `write.rs:7477` 寫入）；`decisions` 無任何時間欄；`jobs.launched_unix` 已存在（`0004_m3.sql:11`）；`decisions` 只有一個 INSERT 點（`write.rs:6347`），`claims`、`job_results` 也各一個 | claim 終態時間直接用 `claims.closure_unix`；只為提交時間、job 終態時間、decision 時間各建一張旁表（`claim_clock`、`job_result_clock`、`decision_clock`），各掛一個寫入點；不 ALTER（§4.13） |
| N-2 | A §4.3 `MeasurementFreezeRecord` 含 `installed_unix` 又說 `freeze_digest = Digest::of(本結構去掉 freeze_digest)` | 安裝時刻在 owner 簽署之後才產生，放進內容會讓 owner 簽署的 digest 不可預先計算 | `installed_unix` 只存 DB 列，不進凍結內容（§4.2） |
| N-3 | A、B 皆以 `thala-ctl exec-root` 執行 UID 探針、`setpriv`、GC 讀回 | `scripts/container/thala-ctl.d/exec.sh:12` `thala_ctl_exec_root` 是**白名單**（只允許 `admin init-layout --repair` 與 `volume adopt`），其他一律 `REFUSED` | M5 以 additive 白名單項目 `m5 uid-probe`、`m5 gc-readback` 擴充；r2：argv 寫死為恰好兩個參數、無自由參數（UID 由 daemon 從租約表取、路徑由 daemon 產生），`$#` 檢查；`declared_purpose` 由 `thala-ctl` 依命令固定對應產生、不收操作者輸入；gc-readback 的 drain／exit-gate 前置檢查在 thala 子命令內、不符退出 3（finding 15；§6.4、§9.1、§11.5；§13.5 第 7 列） |
| N-4 | B §6.4 把 ops 稽核 hook 掛在 `common.sh` 的 `thala_ctl_exec_*` 前 | 子命令分派在 `scripts/container/thala-ctl:38 main()`（`:41` 起 `case`）；`common.sh:111 thala_ctl_exec_user` 只是 exec 的共用函式，`sync-creds`、`up`、`upgrade-image` 等不經過它 | hook 掛在 `thala-ctl:38 main()` 分派前，才能涵蓋所有變更型子命令 |
| N-5 | A §4.15 只提 `migrate.rs:22`～`:29` 與 `release.rs:2767`～`:2825` 兩處以「6」為 fixture 目標；B 未提 | test-support fixture 版本 6 的依賴點：`migrate.rs:22`～`:29`；`thala-daemon/src/release.rs:625`（manifest `schema_version` 取 `registered_migrations().last()`）、`:643`（fixture 名以 `6` 結尾即 schema 6）、`:2172`～`:2177`（`fail6`）、`:2767`～`:2825`；`thala-daemon/tests/release.rs:520`（`loop6`）、`:695`／`:818`（`healthy6`）、`:744`（`crash6`）、`:877`（`fail6`）；`thala-store/src/write.rs:8320`～`:8321`；`thala-store/tests/m4_connection.rs:85`；`thala-store/src/connection.rs:237`、`:255`；`thala-daemon/src/cli.rs:1953`、`:2152` | 真 0006 落地時 fixture 改為版本 **7**，以上全部同步（fixture 名改以 `7` 結尾）；列 WP2 同步清單與 F-MIG7 |
| N-6 | B §9.5 引 `launch.rs:284` 的 `isolate_unlaunched`；A、B 皆以 `launch.rs:2077` 為「逐 attempt input 複製」 | `isolate_unlaunched` 在 `launch.rs:2012`（另有 `:520 isolate_unlaunched_preparation`）；`:2077` 位於 `:2072 isolate_paths` 內（建立 isolation root），不是 input 複製點 | 引用改為 `:2012`、`:2072`；input 逐 attempt 複製點 WP0 再核並記 §14.6 |
| N-7 | A、B 皆引 `facts.rs:2259 snapshot_belongs_to_claim` | 實際在 `facts.rs:2269` | 引用更正 |
| N-8 | B §8.3 引 `FailureClass::RateLimited`（`agent.rs:288`）；B §4.9／§8.4 稱 `ApiProfile`（`agent.rs:77`） | `FailureClass` 在 `job.rs:463`；型別名是 `ApiProfileRecord`（`agent.rs:80`） | 引用更正 |
| N-9 | A §4.13 稱 `HarnessKind::Pi` 非測試 match 散在 15 檔 | grep 非測試檔為 13 檔：`wrapper.rs`、`bin/thala-daemon.rs`、`cred_grant.rs`、`discovery.rs`、`agents/pi.rs`、`cancel.rs`、`config.rs`、`agents/mod.rs`、`harvest.rs`、`core_loop.rs`、`cli.rs`、`launch.rs`、`thala-store/src/facts.rs`；另 `bin/thala-fake-harness.rs` 以字串比對 | WP1 加變體、WP11 補齊行為 |
| N-10 | A、B 皆未指出 claim 撤回的既有載體 | `thala cancel <claim> --reason`（`cli.rs:135`）經 `cancel_claim` 寫 id 以 `cancel-` 起頭的 reject decision 並以它結案（`write.rs:7589`～`:7605`） | `Withdrawn`＝reject 結案且 `decided_by` 以 `cancel-` 起頭；原因沿用必填 `--reason`，不新增表（§5.5） |
| N-11 | A §6.4、B §8.4 皆說 M5 要把 pi API budget 改成 per-profile | `api_budget_provider(profile)` 已存在（`thala-domain/src/budget.rs:408`），core_loop 以 `profile.profile` 命名空間預留（`core_loop.rs:8498`） | M5 只補「預留落在**選定** profile」的 fixture（F-VTX4），不改 budget 命名空間 |
| N-12 | A E-1～E-6、B §0.5 的查證 | 已逐項重核屬實：D-35 出處為 `docker/tests/wp14c_probe.py:97`；`naming.rs:499 SUFFIX_WHITELIST`；`plan.rs:59 contract_digest`（寫入點 `gates.rs:144`）；`launch.rs:1450 build_prompt`；`discovery.rs:515 api_profiles.first()`；`agents/mod.rs:194` 六個 placeholder、`:206`～`:212` dispatch_enabled 表禁 `{prompt}`；`cred_grant.rs:196`～`:202` 對 pi 授予**所有** profile 的 key；`docker/harness/package-lock.json:437` 含 `@google/genai`；`docker/generate-default-config.py:18 CODEX_CONTAINER_SANDBOX`；`wp14c_r12.rs:71` | 沿用 |
| N-13 | B 的 0006 缺 issue 跳號紀錄表；B §5.2 第 5 點「RC 缺陷 bug claim 預設進 cohort」與 §5.3 第 2 點「cohort claim 的 issue 必須在登記清單」互相矛盾 | — | 新增 `cohort_issue_events`（`skip`／`rc_defect_added`）；RC 缺陷 issue 以 `rc_defect_added` 事件追加後照常進 cohort（§5.3；Q-D8） |
| N-14 | B 的 `job_clock` 以 `job_id` 為主鍵 | `jobs` 主鍵是 `(job_id, attempt)`（`process_tree_exits` 等表皆以兩欄為鍵，`0004_m3.sql:28` 起） | `job_result_clock` 以 `(job_id, attempt)` 為鍵 |

### 0.6 綜合裁決表（A 與 B 的每一處設計分歧）

「採用」欄：**A**＝採 A 稿作法；**B**＝採 B 稿作法；**合併**＝兩稿取長並補上兩稿都缺的部分。B §0.6 的 15 條依序為 S-01～S-15；其後為綜合時另找到的分歧。

| # | 議題 | A 的作法 | B 的作法 | 採用 | 理由 |
|---|---|---|---|---|---|
| S-01 | cohort 判定與排除機制 | `SubmitRecord.purpose`（提交者自填 development／coverage／fault_injection／smoke），以 workflow 綁定限制 | 預設納入；排除只能經**先登記**的 append-only lane（`measurement_lanes`），提交同交易掛 lane，事後不可掛；lane 全列報表 | 合併 | 以 B 的 lane 為主幹（fail-closed：被量測者無法事後把失敗 claim 改標；lane 先於 claim 存在且可見）；疊加 A 的 workflow 綁定：coverage lane 只收非 `SatisfyUntilDone`，fault_injection lane 只收 `inject/<INJ-nn>` issue，凍結有效時無 lane 的非 `SatisfyUntilDone` claim 一律拒收；不設 rehearsal lane（T0 用拋棄式 volume），不改 `SubmitRecord` |
| S-02 | 介入的證據來源 | 只有主 agent 自述的 `interventions` | 自述＋host 端 `ops.jsonl`（`thala-ctl` 變更型命令自動記錄、hash 鏈），未分類動作阻擋定稿 | B | 原則 2：X3「直接救援＝0」不能只靠被量測者自述；hook 改掛 `thala-ctl:38 main()`（N-4） |
| S-03 | 直接改 DB 的偵測 | 無；只靠 break-glass 自報與 immutable 觸發器 | `state_witness`：store API 同交易維護 append-only 表筆數，doctor／report 比對 | B | 原則 2；觸發器只防改寫既有列、不防直接新增或刪除，witness 補「誤漏」級獨立證據；限制明寫 §16 |
| S-04 | 試跑額度 | 只在資源矩陣提及；額度上限依 Q-A12 預設 | `TrialEnvelopeRecord` 寫進凍結檔；80% 預警、100% 自動暫停（關 intake、不派新 job）、恢復需註記；可行性閘 | B | R1／R3 禁止事後排除，額度中途耗盡＝不可重來的樣本損失；止血規則必須在凍結前定 |
| S-05 | 彩排 | 無獨立彩排 | T0：fake harness 走完整條營運流程，報表位元一致、阻擋條件逐一觸發，T0 不過不得進 T1 | B | 試跑不可重來；彩排只耗 fake 資源 |
| S-06 | 並行隔離取證 | CI 容器 cross-talk 測試（`setpriv --reuid` 讀其他 attempt 目錄）＋實機時段內 host 端 probe | 每個 job 在 agent 啟動前以租約 UID 跑 `thala-isolation-probe`，harvest 收進 `isolation_probes`；視窗認證要求 0 違規 | 合併 | 兩層互補：A 的 CI 測試是反例可控的規則驗證；B 的逐 job 探針讓每個真 job 都有獨立證據（m5-owner-4「真並行下重驗」）；探針結果視為不可信輸出、固定 schema |
| S-07 | 外連驗收 | host 端 tcpdump／conntrack 量測 veth（SNI／IP），codex 額度恢復後做 | daemon 內取樣器每 2 秒讀 `/proc/net/tcp*` 依 uid 歸因，`NoSamples` 不得當 `Clean` | 合併（r2 改判） | 取樣器不需新權限、可進 CI 與 T0；**r2：取樣抓不到短連線、UDP／QUIC／DNS，也無法以 IP 區分同 IP 的不同服務，host 端 conntrack 事件＋SNI 摘要提升為必要證據**，取樣器降為歸因與輔助（finding 12；Q-E6）；兩者皆不給容器 `NET_ADMIN` |
| S-08 | Vertex 429 限流 | 只在 harness 章提及 | `provider_throttle_events`、per-provider inflight 上限、連續 429 冷卻、累計冷卻觸發暫停；429 不算失敗不算介入 | 合併 | 採 B 的事件、冷卻與暫停；inflight 上限併入 A 形狀的 `ConcurrencyLimitRecord.per_provider`，與全域／每訂閱上限走同一個純函式（不另開判定路徑）；冷卻門檻寫進凍結的包絡 |
| S-09 | copilot 停用處置 | 出貨表 `dispatch_enabled=false`，缺實證不擋出關 | preflight 列 `owner_disabled`（Note），凍結兩套路由 `Full`／`NoCopilot` 擇一 | 合併 | m5-owner-3a 字面「列為 M5 試跑前置條件」→ copilot 啟用＋F-COP8 通過是 T1 前置（兩稿都寫成不擋）；保留 A 的靜態 fail-closed（I-CP1）與 B 的 `route_version`，`NoCopilot` 只在 owner 明示豁免時可用（Q-D13） |
| S-10 | 工作包排序 | 量測、tier、quality、shadow 都必須在 T1 前進 RC | 試跑資格鏈（凍結／lane／包絡／介入／報表）先行，tier／quality／shadow 延遲只影響證據 | 合併 | 開發優先序採 B；但 T1 前全部進 RC 採 A——quality 與 shadow 若晚於 T1 上線，早期 cohort claim 缺 S7／X8 證據，而 S7 斷言要求每張 cohort claim 都有 quality 列 |
| S-11 | 對照組執行 | 同 issue 配對、資料 JSON schema、同價格表計價 | `thala-ctl m5 pair-run` 起一次性容器（同 RC 映像、同 base commit），與 Thala 臂交錯、記 load、共用包絡 | 合併 | 採 B 的一次性容器（消除版本漂移 R-16）；資料欄位合併兩稿（A 的 reviewer、usage、regression；B 的 arm、load） |
| S-12 | 報表定稿 | `Open`／`Unmeasurable` 以欄位呈現 | `thala report --finalize` 定稿鎖，11 種阻擋條件一律 `REFUSED` | B | fail-closed：出關報告不能在有未分類動作、witness 不符、Open item、未定價 job 時產生 |
| S-13 | 驅動程式 | `m5_fault_driver.py`（注入）另一支 | `m5_trial_driver.py --mode rehearsal\|trial\|fault` 同一支 | B | 彩排與實跑同路徑，避免彩排通過但實跑路徑不同；trial 模式不提交 claim，避免 driver 自行挑選 |
| S-14 | migration 0006 形式 | `ALTER TABLE claims/job_results/decisions ADD COLUMN`＋新表 | 不 ALTER，全部旁表 | B | 原則 3；並修正 B 的缺口：補 `decision_clock`，claim 終態改用既有 `claims.closure_unix`（N-1） |
| S-15 | 子 claim 與 A→B 載體 | `SubmitRecord` 加 `parent`、`spec_inputs`、`purpose` | `claim_links` 關聯表，`load_children` 改讀新表 | 合併 | B 的「不改 `SubmitRecord`」保留；但 `load_children` 已讀既有 `parent_claim_id`＋`child_name`（`facts.rs:2349`），另開關聯表會改 Core facts 語意且與既有欄位重複；採新型別 `SubmitPlacementRecord`（parent、child_name、lane、spec_inputs）由 CLI 旗標帶入，寫既有欄位＋`claim_spec_inputs` 旁表，並同交易寫既有 `child_claim_authorized` decision（L554） |
| S-16 | 量測凍結是否寫進授權 | `Authorization.measurement_freeze`（additive digest） | 不改 `Authorization` | A | 原則 1：L2323、L2858 明文「寫進授權」；additive 且 `skip_serializing_if` 使舊授權 digest 不變（同 M4 `same_uid_opt_in` 先例） |
| S-17 | 凍結內容欄位 | 門檻、taxonomy、價格表 digest、對照組 schema、並行視窗、回歸觀察期 | 再加路由版本、包絡、issue 登記 digest、暫停時鐘、wall 時鐘策略 | 合併 | 取聯集；`installed_unix` 移出內容（N-2）；lane 上限、skip 上限、break-glass 門檻也進凍結 |
| S-18 | issue 供應與提交順序 | 「依提交順序計入、不得跳過」但無機制 | `docs/m5-exit/issues.json` 登記、digest 入凍結、依序提交、跳號需 `issue skip` 紀錄、跳號上限 | B | 不得挑選必須有機制；補上 B 缺的紀錄表 `cohort_issue_events`（N-13）；登記清單以 A 的 `CohortItemKey` 正規化 |
| S-19 | 介入分類的種類數 | 只有九種計入；不計入者不建列 | 九種計入＋四種不計入（提交、最終核准、spec 本來要問、P4 未 qualified 重新核准）也記錄 | B | 灰區如何歸類必須可稽核；保留 A 的 `InterventionError`、`MalfunctionDecision` 必綁 decision、`--answer` 同交易寫 `ManualRecovery` |
| S-20 | RC 缺陷 bug claim 的歸屬 | 修正記介入，未說 bug claim 是否進 cohort | 預設進 cohort（不給排除通道） | B | 原則 2（最大挑選漏洞要封住）；修正 B 的矛盾（N-13），owner 確認 Q-D8 |
| S-21 | claim 終態與等待結束時間 | `decisions.decided_unix`（ALTER） | `decisions.decided_unix`（但未建）、`job_clock` | 合併 | 用既有 `claims.closure_unix`；等待結束與 decision 時間以 `decision_clock` 旁表取得（N-1） |
| S-22 | 結果種類 | Merged、Rejected、Timeout、Withdrawn、Open、Unmeasurable | 另有 Done、Blocked | A | 長期 blocked 在 48 小時後即 `Timeout`，出報表時未終態者是 `Open`；多一個 `Blocked` 會讓「blocked 但未逾時」可被誤當終態 |
| S-23 | 「最差 10%」定義 | 最大的 ⌈0.1n⌉ 個值列出 | 最大的 ⌈0.1n⌉ 個之平均 | 合併 | 兩者都輸出（列值＋平均）；n=8 時相同 |
| S-24 | quality 量尺與保存粒度 | 四維 1..=5；每份 reviewer evidence 一列，「第一份被接受」由查詢決定 | 四維 0..=4；只存第一份被接受者 | A | evidence 被接受可能晚於 harvest，只存第一份會在 harvest 當下無法判定；每份都存＋查詢決定，資料不遺失 |
| S-25 | quality 指示是否改變 `stage_contract_digest` | 不變：指示在 daemon `build_prompt`（`launch.rs:1450`），digest 是 `Digest::of(Stage)`（`plan.rs:59`） | 會變，要加舊契約相容測試 | A | 程式已核對；B 的相容測試仍保留為 F-RQ3（斷言 digest 不變） |
| S-26 | tier 表示與 trace 落點 | `CapabilityTierKind` 列舉、`ReviewerTierRuleKind`（Local 預設停用、容器預設啟用）；trace 寫進既有 `FallbackTrace.tier`（`job_selection_traces`） | `rank: u8`、evidence 字串；新表 `tier_selection_traces` | A | 列舉是封閉值域（fail-closed）；trace 進既有 JSON 欄不需新表（原則 3）；L1311「授權可要求」照 Q-B5 (a) 解讀為部署預設啟用 |
| S-27 | JEV shadow 型別 | 沿用既有 `JudgmentRequest`／`JudgmentReply`／`QualificationKey`（`judgment.rs:27`～`:64`），四個 `JudgmentPoint` | 自訂 `features_json`、五個 `ShadowPointKind`、`f64` 分數 | A | 既有契約已涵蓋 sizing＋usage（`SizingAndUsageForecast`）、selection、cost、capability；重用避免平行值域；`agrees` 由 Thala 重算 |
| S-28 | shadow 不回流 authority 的檢查 | lint：shadow 表名與型別只能出現在允許檔案 | 執行期 `authority_reads` 計數＋lint | A | 執行期計數無可靠量測點；lint 是靜態、可反例驗證 |
| S-29 | 並行上限數值（Q-A10） | (b) 全域 3、每訂閱 3（scope 預設） | 全域 4、claude 3 | A | 共同規則：未裁決題依 scope 預設寫入；B 的數值列為 Q-A10 的選項 (a′) 供 owner 選 |
| S-30 | 上限型別形狀 | `ConcurrencyLimitRecord { global, per_subscription map, default_per_subscription }` | 兩個純量 | 合併 | A 的形狀＋S-08 的 `per_provider` |
| S-31 | codex 設定檔擁有權 | 出貨表 `config_files`，0600、租約 UID 擁有、`create_new` | daemon（root）寫入、root 擁有 0444，必要時放 root 擁有的父目錄並以環境變數指向；鍵名走 spike | 合併 | A 的出貨表契約＋B 的擁有權（danger-full-access 下 agent 可改自己 UID 的檔，root 擁有才 fail-closed）＋SP1 確認鍵名與指向變數 |
| S-32 | codex 實機驗收不到時的處置 | 不擋出關，安全備註寫明 | 不擋出關，列 M6 前置 | 合併（r2 改判） | 兩稿皆讓未驗收的 codex 仍可派工；本稿 fail-closed：容器部署 codex `dispatch_enabled=false` 直到 F-CDX4 通過（Q-D14）；**r2：m5-owner-4 原文「M5 必須……驗收」，F-CDX4、F-ISO8 改為出關硬條件，未取得只能由 owner 書面豁免（Q-E5）**，不再列 M6 前置（finding 13）；**r3：m5-owner-5 改判——codex 實機驗收整個移 M6，M5 只驗試跑 harness（F-ISO8、F-EGR9），容器 codex 驗收前停派保留** **codex 移 M6 的安排已被 m5-owner-69 取代，現行依 §9.2。** |
| S-33 | pi Vertex 旗標與環境變數 | 契約 `pi_provider_flag`、`{provider}` placeholder、`provider_env`、只授予選定 profile 的 key；值暫定 `google-vertex`／`GOOGLE_CLOUD_API_KEY` | `ApiProfile` 加 provider／project／location；鍵名由 SP2 從離線套件確認 | 合併 | A 的契約（修 E-5 的三個既有缺陷）＋B 的 spike（不寫死值）；project／location 走 `provider_env` 白名單，不另加欄 |
| S-34 | copilot prompt 是否可經 argv | r7b（m5-owner-32）：接受真 CLI 的 `-p` argv 傳本文；launch 紀錄只存檔案路徑，root 讀 prompt 經 stdin 交 wrapper，再於 exec 時傳本文，其他 harness 的限制不變（實作期修訂，見 §4.15a WP11） | 已裁決 | A | I-CP2、§9.5 第 2／5 點；不得把 prompt 本文寫入 log／ops |
| S-35 | copilot 實作位置 | 出貨表 `harness/copilot.json` | `agents/copilot.rs` adapter | 合併 | 兩者都要：出貨表（比照 `crates/thala-daemon/harness/*.json`）＋adapter（比照 `agents/pi.rs`）；owner_disabled 是 discovery 的一等不可用原因（B） |
| S-36 | 價格表是否入 DB | 不入，只存 digest | 入 `price_tables` 表 | A | 原則 3；凍結列已綁 digest，報表驗 digest 即可 |
| S-37 | 價格表型別 | 每單位一列（`PriceUnitKind`、`PriceEntryRecord`） | 每模型一列四種 token 單價＋按次 | 合併 | 採 B 的每模型一列（型別少、查價直接），包在 A 的 `PriceTableRecord`（revision、日期、幣別） |
| S-38 | 注入紀錄載體 | JSONL 證據檔 | DB 表 `fault_injection_runs`＋型別 | 合併 | 注入結果由 host driver 產生，不是 Thala authority → 不入 DB（A）；以 B 的 `FaultInjectionRecord` 作為 JSONL 固定 schema |
| S-39 | 3+ 並行時段的資料來源 | 由 `jobs.launched_unix` 與 job 終態時間推得 | 每 15 秒取樣表 `parallel_samples` | A | 既有時間欄已足夠、可重算；加 B 的認證條件（時段內探針 0 違規才 `certified`） |
| S-40 | 注入與 cohort 的排程 | 不疊加在 cohort claim | 另加：INJ-02／03／04 影響全容器，只在無 cohort active claim 時執行 | B | 保護 cohort 不被注入污染；Q-D12 |
| S-41 | migration 的升級路徑 | 0005→0006 走 m4 §9.4 的 drain＋`--allow-migration`＋備份，附升級、失敗回退、還原三個 fixture | 試跑中需 migration 的修正一律不接受（視同新 RC 作廢重來）；升級走 drain 後 `upgrade-image` | 合併 | M4→M5 升級本身採 A（既有機制、有 fixture）；試跑中禁止需 migration 的 hotfix 採 B |
| S-42 | exit-gate 遇 active job | `Fail` | `RefusedActiveJobs` 獨立變體 | B | 區分「狀態不合格」與「時機不對」，driver 可正確重試 |
| S-43 | 繞過稽核讀不到 target | 無 | `TargetUnreadable` | B | fail-closed：讀不到不得當 `Clean` |
| S-44 | GC 讀回前備份 | 無 | 先以既有備份流程取快照 | B | 讀回失敗可分析，不是掩蓋 |
| S-45 | test-support fixture migration 6 衝突 | fixture 改 7（E-4） | 未提 | A | 不處理則真 0006 與 fixture 版本號相撞；本稿擴充同步點（N-5） |
| S-46 | `exec-root` 的使用 | 直接用於 probe | 直接用於 GC 讀回 | 合併 | 兩稿都會被白名單拒絕（N-3）；以 additive 白名單項目解決 |
| S-47 | CLI 命名 | `thala freeze …`、`thala intervene …`、`thala report …` | `thala trial …`（freeze、lane、issue、envelope、suspend／resume、parallel-window、throttle、preflight）＋`intervene`、`report`、`shadow` | B | 試跑操作集中一個命名空間，降低誤用；實作放 `cli_m5/`（比照既有 `cli_m4/`） |
| S-48 | 撤回原因 | 「必須有原因」 | 固定列舉＋文字 | A | 既有 `thala cancel --reason` 已必填（N-10），不新增表或列舉 |
| S-49 | 預留對帳形狀 | 每 budget：超限、重複 settle、孤兒預留、峰值 | 每訂閱：reserved／settled／released／open、double_charge、overspend | 合併 | 取聯集；兩種切面都要 0 |
| S-50 | 不確定旗標的決定方式 | 「由 WP 實測決定」（實測可能送付費 prompt） | 四個 spike（SP1 codex 設定、SP2 pi Vertex、SP3 copilot、SP4 GitHub 304），只用離線套件內容或免費命令 | B | 原則 4 |
| S-51 | 威脅模型中主 agent 直接改 DB | 不防，只靠聲明 | witness 偵測（偵測不是預防） | B | 同 S-03；出關報告寫「在偵測能力內為 0」（Q-D9） |
| S-52 | quality 寫入時機與 builder 綁定 | harvest 同交易，每份 reviewer evidence 一列；builder 由 candidate origin job 推得 | 只存第一份 | A | 同 S-24 |
| S-53 | 卡住 claim 的營運規則 | 無 | 同 stage 停留 >6 小時記註記、>24 小時主 agent 決定繼續或撤回 | B | 營運可預期；只是註記與決定時點，不影響判定 |

**統計**：共 53 列；採 A 14 列、採 B 18 列、合併 21 列（B §0.6 的 15 條為 S-01～S-15，其中 A 0、B 7、合併 8）。

### 0.7 行號重核紀錄（影響設計者）

| 引用 | 結果 |
|---|---|
| `thala-store/src/migrate.rs:16`、`:22`～`:29` | `MIGRATIONS` 到 5；`registered_migrations()` 在 `:22`，test-support fixture `(6, "INSERT INTO schema_compat … (6,6,6)")` 在 `:24`～`:27` ✔ |
| `thala-store/src/schema.rs:7`、`:65`；`immutability.rs:8`、`:105` | `TABLES`、`TRIGGERS`、`IMMUTABLE_TRIGGERS`、`INSERT_GUARD_TRIGGERS` ✔ |
| `thala-domain/src/naming.rs:9`、`:499`、`:525`、`:877` | `UNIFIED_NAMES`、`SUFFIX_WHITELIST`、`EXACT_WHITELIST`、`BLACKLIST` ✔ |
| `thala-domain/tests/naming_lint.rs:17`～`:25`、`:36`～`:53`、`:62`～`:63`、`:94`～`:103`、`:488` | `SKIP_KEYWORDS`、`MARKDOWN_FILES`、`check_rust_name`、`pub_type_regex`、黑名單詞邊界、規格清單 ✔ |
| `authorization.rs:26`、`:36`、`:41`、`:62`、`:91` | `Authorization`、`max_concurrent_jobs_per_subscription`、`same_uid_opt_in`、`IndependenceRequirement`、預設 1 ✔（B 寫 `:90`） |
| `projection.rs:462`、`:659` | `DoctorKind`、`SubmitRecord` ✔ |
| `agent.rs:25`、`:70`、`:80`、`:131` | `HarnessKind`、`ApiEndpointKind`、`ApiProfileRecord`、`DiscoveryRecord` ✔ |
| `resource.rs:101`、`:136`；`judgment.rs:12`、`:27`、`:37`、`:56`、`:64` | `FallbackTrace`、`ResourceFacts`；`JudgmentPoint`、`QualificationKey`、`JudgmentInput`、`JudgmentRequest`、`JudgmentReply` ✔ |
| `job.rs:909`、`:918`、`:929`、`:946`、`:958`、`:463` | `SlotUsage`、`dispatch_capacity_ok` 及其全域／每訂閱比較、`launch_capacity_ok`、`FailureClass` ✔ |
| `next_step.rs:1756`、`:1771`、`:3262`、`:3427`、`:4485`、`:4541`、`:5069`、`:6578`、`:7026`～`:7036` | `NoEligibleAgentModel`、`FinalApproval(ShipCandidateId)`、GenerateSelect、CompareTournament、P4、`WaitChildren`、`model_independent_for_stage`、`resource_capacity_wait` ✔ |
| `write.rs:1584`、`:2629`、`:3034`、`:3421`、`:3714`、`:5287`、`:6347`、`:7477`、`:7589` | claims INSERT、ChildOutput 驗證、同交易預留、`subscription_reservation_ok` 呼叫、UID 租約 launch、settle、decisions 唯一 INSERT、`close_claim_tx`、cancel 決定 ✔ |
| `facts.rs:2269`、`:2349`、`:3092` | `snapshot_belongs_to_claim`（兩稿誤 `:2259`）、`load_children`、`load_cost_view` ✔ |
| `core_loop.rs:833`、`:1569`、`:1620`、`:2589`、`:2739`、`:3685`、`:8498` | `admit_merged_queue`、`CoreDispatchAfterCommit`、resync 呼叫、`prepare_resync_operation`、GitTargetTip、既有 head merged 測試、per-profile 預留 ✔ |
| `harvest.rs:1199`、`:1308`、`:2048` | manual_recovery 解析、findings 解析、claude rate_limit_event ✔ |
| `launch.rs:520`、`:1450`、`:2012`、`:2072` | 見 N-6 ✔ |
| `cred_grant.rs:18`、`:190`、`:196`～`:202`；`discovery.rs:515`；`agents/mod.rs:83`、`:194`、`:206`～`:212` | 見 N-12 ✔ |
| `config.rs:75`、`:84`、`:86`、`:113`、`:165`；`cli.rs:135`、`:823`、`:1098`、`:1109`、`:1110`；`disk.rs:352`；`github.rs:314`、`:772` | `DeploymentKind`、`ForgeAccessRecord`、`token_file`、`DaemonConfig`、`quota_reservation_pct`；Cancel、MainAgentCli、doctor 計數；`thala_ref_inventory`；forge `tick`、`read_token` ✔ |
| `thala-git/src/operation.rs:32`、`:43`、`:282`、`:888`、`:1269`、`:1295`；`refs.rs:82`；`thala-git/tests/gc_readback.rs:195` | `m2-not-implemented`、`execute_merge_with_intent`、衝突 preview、`form_ship_candidate`、C7-C／C7-B 測試、`update_ref_cas`、父開子關 GC 測試 ✔ |
| migrations：`0001_init.sql:26`～`:45`、`:67`、`:200`、`:276`；`0002_m2.sql:31`、`:183`；`0004_m3.sql:8`、`:11`、`:46`；`0005_m4.sql:9`、`:54`、`:224` | claims 結構、preparations、`job_results_immutable`、derived_approval 六綁定、`closure_unix`、`decisions_immutable`、`decisions.origin`、`jobs.launched_unix`、cancel origin、`schema_compat (5,5,5)`、`job_selection_traces`、`job_usage_immutable` ✔ |
| docker／腳本：`docker/tests/wp14.py:45`～`:54`；`wp14b_cases.py:407`；`scripts/container/thala-ctl:38`～`:51`；`thala-ctl.d/exec.sh:12`～`:25`；`common.sh:2`～`:6`、`:111`、`:131`；`docker/uids.env` | F-C8B1／A1／C1、F-REL1、F-C6S3、F-X1a；`pause_core`；分派；exec-root 白名單；退出碼 0／3／4／5／2；UID 池 builder 8、reviewer 4、planner 4、candidate_test 4 ✔ |
| `thala-daemon/tests/regression.rs:1053`、`:1081` | D-46 兩處牆鐘門檻 ✔ |
| r2 追加：`thala-daemon/src/cli.rs:124`～`:132`；`thala-ctl.d/exec.sh:12`～`:25`；`0001_init.sql:26`～`:45`、`:267`；`0002_m2.sql:104`；`m4-spec.md:2481`～`:2483` | `Decide` 三參數；exec-root 白名單（`volume adopt` 無 `$#` 檢查，`:21`）；claims 有 `repo`／`target_branch`／`issue_ref`；`decisions.kind`；`evidence.producer_kind`；憑證不回寫與輪換 ✔ |

### 0.8 r2 修訂紀錄（r1 對抗審查 25 項 finding 的處置）

處置原則依 `review-r1-note.md`：技術 finding 依 fix 欄修正；修訂者以計畫原文或程式證據判定不成立者保留原設計並寫理由；owner 層級問題寫成暫定預設 Q-E1～Q-E10（§14.3b）。**統計：採納 22、部分採納 3（#7、#12、#25）、不採納 0。**

| # | 處置 | 改動位置 | 理由 |
|---|---|---|---|
| 1 | 採納 | 檔頭、§0.2、§1.5、§1.7 第 13 項、§4.2（`target_repo`／`trial_branch`／`inject_branch`／`evidence_branch`／`base_commit`）、§4.3（`RegisteredIssueRecord`）、§4.13（凍結列四欄＋`claim_clock_target_branch_rule`）、§5.1、§5.3、§5.9（新）、§7.5、§14.2 Q-B1、§14.3b Q-E1 | M4 未進 main（`origin/main`＝`ea9680b`），候選 issue 是 M4 程式缺陷，在 main 上無從修；cohort target 改為從 RC commit 切出的 `m5-trial`；凍結綁 repo／分支／base commit；issues.json 逐筆註明在 base 可重現；Q-B1 改阻擋開跑 |
| 2 | 採納 | §1.6 J21／J25、§3、§5.9、§7.2（n）、§7.5、§8.5、F-BYP6、F-BYP7 | 證據寫在獨立分支 `m5-evidence`，永不進 trial target；`--finalize --out` 拒絕寫進 HEAD 在 trial 分支的 checkout；`m5-trial` 由 owner 設 GitHub 分支保護（只許 owner 帳號推送、禁 force push 與刪除），推送非 fast-forward 即停線記 bypass 事件 |
| 3 | 採納 | §1.2 S3／S5 列、§4.13（`claim_lanes_target_branch_rule`、`claim_clock_target_branch_rule`）、§4.14 `advance-target`、§5.9、§8.7、§11.3 INJ-09、F-TGT1、F-TGT2、F-C7R7、§14.3b Q-E8 | 注入類 claim（fault_injection lane）只能指向 `m5-inject`，store 層觸發器強制白名單；`advance-target` 對 trial 分支一律 REFUSED；S3 的 target 前進計數以 Thala 在 `m5-trial` 的 merge 為主，INJ-09 在 `m5-inject` 另計；`m5-inject` 永不推送 |
| 4 | 採納 | §4.2（`command_map`）、§4.4（`CommandClassRecord`、`InterventionRecord.signoff`、`classify_operator_action`）、§4.13（interventions CHECK）、§6.4、§7.1、F-AUD8、F-AUD9、§14.3b Q-E3 | 候選 K 由凍結的命令映射表決定；映射不唯一或未列者預設計入；人工歸為不計入只接受四個具名不計入類且必須帶 owner 簽註參照（SQL CHECK 強制）；報表列出所有不計入的 op-id |
| 5 | 採納 | §4.13（`decision_clock.op_id`）、§4.4、§6.4 第 3 點、F-AUD4（改寫）、F-AUD10 | `cli.rs:124`～`:132` 的 `Decide` 只有 claim／question／answer 三個參數，ops 無法得知是否最終核准——finding 成立；`decisions.kind`（`0001_init.sql:267`）本來就記 decision 種類，故不另存 kind，改由 `thala-ctl` 以環境變數 `THALA_OP_ID` 把 op_id 傳進容器，store 寫 `decision_clock.op_id`，報表以 op_id 對到 `decisions.kind`；非最終核准的 decide 不得自動 NotCounted（反例 F-AUD10） |
| 6 | 採納 | §4.5（`CohortItemView.attributed_interventions`、`CohortReportView.unattributed_interventions`）、§6.5 第 5 點、§7.3、F-INT11、§14.3b Q-E4 | claim=None 的 break-glass 綁定記錄當下所有有未結案 cohort claim 的 work item（各＋1，寧高估）；當下無 active item → 列 `unattributed_interventions`，計入平均分子並自零介入率分子扣除 |
| 7 | 部分採納 | §2.3、§4.4（`MutationAuditRecord`、`MutationAuditKind`、`WorktreeDigestRecord`、`JobCheckpointKind`、`OpsChainReceipt`、`WitnessVerdict` 新變體）、§4.9、§4.13 §4b／§4c／§9、§6.4 第 6 點、§6.6、§16、F-MUT1～F-MUT3、F-WSD1、F-OPS1 | 三項全採：(a) 可變表 AFTER UPDATE 觸發器寫 append-only `mutation_audit`；(b) workspace 以 worktree HEAD＋tree digest 在 agent 前、agent 結束、harvest 前比對；(c) ops 鏈頭由容器內 store 簽收（`ops_chain_receipts`）。**部分**：fix 要求「以 store API 連線才有的 TEMP 標記區分來源」——SQLite 非 TEMP 觸發器不得引用 temp schema（暫存 DB 實測：`trigger … cannot reference objects in database temp`；不加 `temp.` 前綴則解析為 `main.` 而報 no such table），無法照字面實作；改為主 schema 觸發器記 `observed`、store API 連線開啟時建立的 TEMP 觸發器記 `attested`，兩者成對比對，多出的 `observed`＝直連 UPDATE（效果等同 fix，已實測） |
| 8 | 採納 | §4.2（`approval_wait_cap_secs`、`deduction_total_cap_secs`）、§4.5（`ClaimClockView.adjusted_wall_secs`、`CohortOutcomeKind::Timeout`、`wall_time_secs`）、§4.8（`SuspensionCauseKind`）、§4.13（`suspension_spans.cause`／`signoff`）、§5.5、§5.6、§9.6、F-CLK2、F-CLK7、F-CLK8、§14.3b Q-E2 | Timeout 一律以 `raw_wall_secs` 判定；扣除只進 `adjusted_wall_secs`；扣除只認 envelope 因試跑自身用量的自動暫停與上限內的最終核准等待，單次與總量上限寫進凍結；手動 suspend 不扣且需 owner 簽註（缺則阻擋定稿） |
| 9 | 採納 | §4.5（`first_claim_outcome`、`reopen_count`、`merged_first_claim`）、§5.4 第 5 點、§5.5、§7.2（p）、§7.3、F-RPT11～F-RPT13 | 零介入分子限定 `Merged` 且計入介入 0；merge success 同報首次與最終；撤回需 owner 簽註（缺則阻擋定稿），`Withdrawn` 在 X7 一律當失敗 |
| 10 | 採納 | §4.2（`skip_cap`＝1）、§4.3（`IssueSkipReason`、事件加 `evidence`／`signoff`、lane 加 `signoff`）、§4.13（CHECK）、§5.3、§5.4、F-ISS3、F-ISS6、F-LNE8、§14.3 Q-D10 | skip 只許 issue 上游已關閉、重複或在 base 不可重現，附證據＋owner 簽註，被 skip 者仍列報表；skip_cap 降為 1；lane 開啟也需 owner 簽註參照（SQL NOT NULL） |
| 11 | 採納 | §4.2（`size_rule_revision`）、§4.5（`ControlSampleRecord` 加 `usage_source`、`raw_usage_digest`、`integration_gate_passed`、`scratch_merged`、`size_bucket`）、§7.4、F-BM8、F-BM9 | pair-run 從 harness 事件檔收 token 並存原始檔 digest；對照臂 `Unobservable` 同樣以預留上限計價；對照臂在一次性容器內走同一整合 gate 並在 scratch clone 做本機 merge，以 `scratch_merged` 對應 Thala 臂的 `Merged`；大小級距由凍結的行數／檔數規則產生（只作分層，不改同 issue 配對） |
| 12 | 部分採納 | §0.6 S-07、§2.1、§4.8（`EgressHostEventRecord`、`EgressSampleRecord` 加 `proto`／`socket_state`、`egress_verdict`）、§4.13（egress_samples 重定義）、§9.3、§13.2 SP5、§15、§16、F-EGR6～F-EGR8、§14.3b Q-E6 | 採：host 端、與 job 無關的 conntrack 事件＋SNI／DNS 摘要提升為必要證據；判定以 SNI／主機名比對；取樣器納入 TIME_WAIT 與 UDP；host 層 egress allowlist 列 M6。**部分**：fix 的「取樣器改用 conntrack 事件」在容器內需要 `NET_ADMIN`，違反「不放寬 M4 容器安全政策」，故 conntrack 事件只在 host 端收；容器內取樣器維持 `/proc/net/*` 輪詢、降為歸因輔助 |
| 13 | 採納 | §0.2、§0.6 S-32、§1.2 owner 追加列、§1.4、§7.2（q）、§12.3、§13.2 WP18、§15、§16 第 5 點、F-WVR1、§14.3b Q-E5 | F-CDX4、F-ISO8 列為 M5 出關硬條件；codex 額度無法取得時只能 owner 書面豁免（格式同 Q-D13）；Q-E5 標「owner 必答」 |
| 14 | 採納 | §2.1、§4.8（`IsolationProbeRecord.checkpoint`）、§4.13（isolation_probes 主鍵加 checkpoint）、§9.1 第 2 點、F-ISO4（改寫）、F-ISO9、F-ISO10 | 探針由 daemon 啟動、結果經 pipe 回 daemon，不經 job 可寫檔案；agent 結束後、harvest 前以同租約 UID 再跑一次並與 agent 前結果比對 |
| 15 | 採納 | §0.5 N-3、§4.4（`declared_purpose` 由 thala-ctl 產生）、§4.14、§6.4、§9.1 第 1 點、§11.5、§13.5 第 7 列、F-AUD11、F-GC4 | 新白名單項 argv 寫死（`$# -eq 2`、無自由參數；UID 由 daemon 從租約表取、路徑由 daemon 產生）；gc-readback 的 drain 與 exit-gate 前置檢查在 `thala` 子命令內、不符退出 3；`exec.sh:21` 既有 `volume adopt` 無 `$#` 檢查（已核對），補檢查屬 M4 既有檔變更，列 §13.5 待授權 |
| 16 | 採納 | §1.7 第 16 項、§4.8 `ReadinessCheckKind::CredentialScope`、§9.4 第 4 點、§9.5 第 7 點、F-COP9、F-VTX10、F-CRD1、§14.3b Q-E7 | copilot 用 fine-grained PAT、只開 Copilot Requests 權限、不得與 owner 日常身分共用；Vertex 用專屬服務帳號、只授 `roles/aiplatform.user`；`sync-creds` 做不連網的形狀檢查；範圍以 owner 簽註取證（`m4-spec.md:2481`～`:2483` 的不回寫與輪換風險同樣適用） |
| 17 | 採納 | §0.4 C-1、§4.6（`effective_concurrency_limit` 改收全部 active 授權）、§8.2、§12.2 F-LIM7、§14.2 Q-B7、§14.3b Q-E9 | 已核對 `job.rs:918`～`:948` 與 `next_step.rs:7026`～`:7037` 皆以單張 claim 授權判定；Q-B7 改採 (b) 所有 active claim 授權最小值；F-LIM7 補「較嚴 claim 運行期間較寬鬆 claim 不得使總數超過較嚴者 limit」反例；`ReservationAuditView.limit` 改記期間內實際生效上限的最小值 |
| 18 | 採納 | §4.2（`parallel_gap_tolerance_secs`＝300）、§4.6（`ParallelWindowView.gap_tolerance_secs`）、§8.4、F-PAR5（改寫）、F-PAR10 | 採 fix 的第一個選項：同一 claim 相鄰 job 之間 ≤N 秒的空檔（gate 交接、harvest→下一次 launch）仍算 active，N 寫進凍結；全域上限預設仍 3（Q-A10 (b)），「預設 4、認證 3」列為 Q-A10 選項 |
| 19 | 採納 | §4.8（`EnvelopeUsageView` 改欄、`SuspensionCauseKind`）、§4.13（envelope_observations 改欄）、§9.6、F-ENV7、F-ENV8 | 包絡以試跑自身 `job_usage` 累計為準；帳號層級 `rate_limit_event` 只作硬停止訊號並標原因；外部耗盡造成的暫停 cause＝`external_exhaustion`，不得扣時間 |
| 20 | 採納 | §1.7 第 15 項、§4.2（`tier_set_revision`／`tier_set_digest`）、§4.8 `ReadinessCheckKind::TierCoverage`、§4.10（`tier_coverage_gaps`、路由角色表）、§10.1、§10.2 第 5～6 點、F-PRE6、F-TIER10 | T1 前凍結可用模型清單與 tier 表；preflight 機械檢查「每種 builder 都有合格 reviewer」；`NoCopilot` 路由另列 argon 只當 reviewer；copilot 單點故障時 builder 降級規則照常、時鐘照走、不算介入，持續超過門檻以 `external_exhaustion` 暫停（不扣時間） |
| 21 | 採納 | §4.5（`BuildCohortView`、`CohortReportView.build_cohorts`）、§5.7、§7.2（r）、§12.3、F-RC4、F-RPT14、§14.3b Q-E10 | 每次 hot upgrade 後在新 build 重跑 F-RC1 必要子集（C4 parity、F-SEC2、探針與取樣器 smoke）；報表按 build-id 分組 cohort；出關要求最後一個 build 通過子集 |
| 22 | 採納 | §13.1 第 3 點、§13.2 WP8／WP17、§13.4 | `exec-root m5 uid-probe` 白名單項擁有權移給 WP8；WP17 只擁有 `m5 gc-readback`；兩包不再互等 |
| 23 | 採納 | §4.4（`InterventionRetractionRecord`）、§4.13（`intervention_retractions`）、§6.6 第 3～4 點、F-WIT6、F-WIT7 | `count(*)` 與 `expected_rows` 在同一 read transaction 讀；誤報經 owner 簽註沖銷（只能沖銷 `detected_by_witness` 列，原列保留），沖銷者不計入 X3 |
| 24 | 採納 | §9.2 第 2 點、§13.1 第 4 點 SP1、F-CDX2（改寫） | SP1 結論增「覆寫是否可被 agent 繞過」欄；無強制手段時 codex 外連驗收以 host 端連線紀錄為主證據 |
| 25 | 部分採納 | §4.3 `cohort_membership` 註解、§5.6 第 5 點、F-LNE1、F-MIG6（文字改寫） | 統一為「凍結安裝前提交的 claim（含 v5 遺留列）一律 `BeforeFreeze` 並排除」。**部分**：F-MIG6 括號是本表「期望（反例）」寫法中的反例，原意即排除，並不矛盾；真正的矛盾在 §5.6 第 5 點把 v5 遺留列舉為 `Unmeasurable`——已改；F-MIG6 括號改寫成「反例：被算入 cohort」避免誤讀 |

**新增 owner 問題**：Q-E1～Q-E10（§14.3b，依處置說明的暫定預設）；Q-B1 改阻擋開跑；Q-E5 標「owner 必答」。

**0006 套用驗證（r2）**：以 python3 `sqlite3`（SQLite 3.45.1）在暫存 DB 上依序套用 repo `crates/thala-store/migrations/0001_init.sql`～`0005_m4.sql`，再套用 §4.13 的 r2 版 0006 全文：(1) 單一交易內成功套用，`schema_compat` 為 (5,5,5)、(6,6,6)；(2) 0001～0005 建立的 191 個既有物件（表、觸發器、索引）的 `sqlite_master.sql` 在 0006 後逐位元不變；(3) 新表 25 張（新欄 162）、新觸發器 84 個（掛在既有表上 25 個：`*_mutation_audit` 24 個＋`claims_parent_open_same_target`）、新索引 8 個，新觸發器名與既有 111 個觸發器無重名（既有 migration 無任何 AFTER 觸發器）；(4) witness 基線 58 列；(5) 行為抽測 40 項全過：凍結 trial＝inject 被拒、cohort claim 指向 `main` 被拒、注入 lane claim 指向 trial 被拒、指向 inject 無 lane 被拒、lane 無簽註被拒、skip 無證據／簽註被拒、不計入人工分類無簽註被拒、只能沖銷 witness 列、store 連線 UPDATE 成對（observed＝attested）、直連 UPDATE `measurement_lanes` 與 `state_witness` 被抓成 observed 多於 attested、既有 BEFORE 觸發器 ABORT 的 UPDATE 不留稽核列、`mutation_audit` 不可刪改、`suspension_spans.cause` 不可改、`isolation_probes` 兩個 checkpoint 各一列、egress 樣本 job／attempt 半空被拒、`review_quality` 對不存在的 reviewer evidence 被拒（`evidence.producer_kind` 欄名已核對，`0002_m2.sql:104`）、凍結分支欄不可改、supersede 1→0 可行。暫存 DB 已刪除。

### 0.9 r3 修訂紀錄（r2 確認審查 5 項 finding 與 owner 新裁決 m5-owner-5 的處置）

處置原則：5 項 finding 以程式（`9fab022` grep）與暫存 SQLite 實測逐項核對，皆成立，**全部採納**；finding 1 在「AFTER INSERT／DELETE 成對稽核」與「補 BEFORE DELETE 守衛」中擇前者（理由見列），並把 REPLACE 覆蓋延伸到 append-only 表；owner 新裁決 m5-owner-5 照字面寫入。**統計：採納 5、部分採納 0、不採納 0；owner 裁決寫入 1。**

| # | 處置 | 改動位置 | 理由 |
|---|---|---|---|
| 1（high） | 採納：擇 AFTER INSERT／DELETE observed 觸發器＋TEMP attested，涵蓋全部 28 張可變表；並延伸到 append-only 表 | §1.3、§2.2、§2.3、§3、§4.4（`MutationOpKind`、`MutationAuditRecord.op`、`StateWitnessRecord.rowid_gap`、`WitnessMismatchKind::RowidGapGrew`、`WitnessVerdict::UnattestedMutation`）、§4.13 原則第 8、10 點、第 4b／9／10 節與同步清單 2、4、6、7、§4.17 I-WIT／I-MUT、§6.6 第 1、2、5 點、§7.5、§16 第 1 點、F-MUT4、F-MUT5、F-MUT10、F-WIT8 | 審查者的實測成立（REPLACE、DELETE＋INSERT 都不觸發 AFTER UPDATE）。擇一理由：(1) 補 BEFORE DELETE 守衛會擋住既有合法寫入——`merge_queue.rs:82` 的 reducer 每次先 `DELETE FROM merge_queue` 再逐列 INSERT（`:87`）；grep 對 28 張受稽核表的 DELETE 只有這一處、`INSERT OR REPLACE` 0 處、UPSERT 只有 `write.rs:7935`（`launch_refusals`）；(2) 守衛擋不住直連 REPLACE：store 連線開 `recursive_triggers=ON`（`connection.rs:655`；`:5` 註解即「讓 REPLACE 的隱含 DELETE 觸發歷史保護」），但 sqlite3 直連預設 OFF，REPLACE 的隱含刪除**不觸發任何 DELETE 觸發器**（r3 實測：既有 `budgets_no_delete` 守衛下直連 REPLACE 照樣成功），只剩 INSERT 觸發器會動——只有 AFTER INSERT 觀察抓得到。因此對全部 28 張表（不只 12 張）加 AFTER INSERT／DELETE，TEMP 端同步；AFTER 觸發器只 INSERT `mutation_audit`、絕不 RAISE，不可能擋住既有寫入（r3 實測 store 路徑、`merge_queue` 形狀、UPSERT 形狀皆成對）。延伸：witness 涵蓋的 append-only 表同樣受直連 REPLACE 影響（筆數不變），以零寫入成本的 `rowid_gap`（`max(rowid)−count(*)` 對基線）偵測；INTEGER PRIMARY KEY 表同鍵 REPLACE 偵測不到，§16 第 1 點列明覆蓋範圍；反例 fixture F-MUT4 即審查要求的「INSERT OR REPLACE 一列 `dispatch_gates` 必須被報直連」 |
| 2（high） | 採納 | §4.4（`MutationAuditRetractionRecord`、`InterventionRecord.detection_key`、`mutation_audit_verdict`／`detection_key_for`）、§4.13 第 4 節（`interventions.detection_key`＋`interventions_detection_once`）與第 4b 節（`mutation_audit_retractions`＋`mutation_audit_retractions_counts_match`）、同步清單 7、§4.14 `intervene retract`、§4.17 I-MUT、§6.6 第 4～5 點、§7.2 (d)(s)、§7.5、F-MUT6、F-MUT7 | 新增與 `intervention_retractions` 同型的 `(table_name,row_id,through_audit_id)` 沖銷旁表：記 through 時點的 observed／attested 數（觸發器核對）、必須綁一列已經 owner 沖銷的 mutation 偵測介入列、原列保留；verdict 只扣 through 最大一列的差額，之後新的未成對列照常判定（實測：沖銷後同列再被直連 → 差額 1 重新被報）。自動介入列加 `detection_key` 並以唯一索引去重：60 秒重掃不重複寫列，同列有新事件時鍵不同、另寫一列；鍵格式依後續裁決取代（實作期修訂，見 §4.15a WP5） |
| 3（medium） | 採納 | §4.13「TEMP 稽核觸發器 helper」與開檔點表、同步清單 2a、2c、§4.17 I-ATT、§13.2 WP3、§13.4、§13.5 第 5、10 列、F-MUT8 | `connection.rs`（`9fab022`）可寫開檔點：`open_in_memory`（`:138`）、`open_checked` 寫入模式（`:147`，`:158` 開檔）、`open_migration`（`:260`，`:294` 開檔）、`open_for_restore`（`:362`，`:386` 開檔）、`open_path`（`:397`，test-support）；唯讀：`open_read_only`（`:411`）與 `open_checked` 唯讀模式（皆 `query_only`）。全部收進單一 helper `install_mutation_attest`。`open_in_memory` 納入；`open_for_restore` **明確排除並禁止資料 DML**（可能開到損毀或舊 schema 的 live DB，helper 會失敗而擋住 `--accept-loss` 還原；production 呼叫點只取鎖、改 journal_mode 或 `query_only` 讀，live 檔隨即被 `release.rs:550` rename 覆蓋，還原副本上的寫入走 `open_checked`（`release.rs:474`）已涵蓋；`query_only` 無法代用，實測會擋住 `release.rs:318` 需要的 `BEGIN EXCLUSIVE`）。r3 另發現：`open_migration` 的 seed（`db.rs:484` 初始化寫 `dispatch_gates`）與 migration 同一交易（`migrate.rs:122`），helper 必須在 migration SQL 之後、seed 之前安裝，否則每次初始化都誤報（暫存 DB 反例）。lint：既有 `open_path_lint.rs:177 has_forbidden_open` 已禁止 production 在 `connection.rs` 以外呼叫 `Connection::open(`／`open_with_flags(`（比「thala-store 以外」更嚴），r3 補 `Connection::open_in_memory(` 等三個樣式 |
| 4（low） | 採納 | §4.4 `TriggerSetDrift` 註解、§4.13 同步清單 2b、F-MUT3 | 統一為「缺少或多出任一個都是 `TriggerSetDrift`」（皆非 Consistent）；F-MUT3 期望欄寫清楚兩個方向 |
| 5（low） | 採納（兩項皆做） | 檔頭鐵律、§4.13 檔頭、原則第 9 點、第 4b 節（`mutation_audit` 去 `observed_unix`、`mutation_audit_rollups`、`mutation_audit_delete_rolled_up_only`）、同步清單 6、8、§4.4 `MutationAuditRecord`／`MutationAuditRollupRecord`、§4.14 `doctor compact-audit`、§4.17 I-RTN、§6.6 第 7 點、§14.7 R5-14、§16 第 18 點、F-MIG1、F-MUT9 | (a) 牆鐘：移除 `observed_unix`，改記 `facts_seq_hint`（讀當下 `sequence.next`，可為 NULL、不 RAISE），排序用 `audit_id`；0006 非註解內容不含任何 SQL 牆鐘函式（F-MIG1 lint 檢查；實測通過）。(b) 保留：凍結 active 期間不壓縮；彙總只能涵蓋「全部成對相鄰、不含目前最大 audit_id、不重疊、筆數相符」的範圍，由觸發器強制後才可刪該範圍；未成對（含已沖銷）差額永不可刪；刪除條件直接寫進 0006，M6 啟用壓縮不需 DROP TRIGGER（維持 additive）；`witness_bump` 改為每交易每表合併一次以壓低 `state_witness` 稽核列量（§6.6 第 7 點估算） |
| m5-owner-5 | 照字面寫入 | 檔頭、§0.2、§1.0 RK-7、§1.1、§1.2 owner 追加列、§1.4 codex 與 host 外連列、§1.7 第 5 項、§2.3、§4.1、§4.2 `SignoffSubjectKind`、§4.17 I-CX2／I-CX3／I-UID1／I-EGR、§7.2 (q)、§9.1 第 5 點、§9.2 第 4～5 點、§9.3 第 4 點、§12.2（F-ISO8 改寫；F-EGR9、F-RPT15 新增；F-CDX4、F-WVR1 移出）、§12.3、§13.2 WP6／WP18／T2／WP19、§13.3、§14.1、§14.3 Q-D14、§14.3b Q-E5、§14.4、§14.7、§15、§16 第 5 點 | Q-E5 改已裁決；codex 實機驗收（F-CDX4、原 F-ISO8 的 codex 部分）移 M6；M5 只對凍結路由實際使用的 harness＋model 驗 UID 互不可讀與無第三方外連；驗收前容器 codex 停派的規則（I-CX2、F-CDX5、Q-D14）保留 **codex 移 M6 的安排已被 m5-owner-69 取代，現行依 §9.2。** |

**r3 未改動**：上列位置以外，r2 內容逐字保留（§0.1、§0.3～§0.8、§5、§8、§10、§11 全部未動；§0.8 的 r2 處置紀錄與 r2 驗證段保留為歷史，其中的數字是 r2 版 0006 的實測值）。

**0006 套用驗證（r3）**：python3 `sqlite3`（SQLite 3.45.1），暫存 DB 放在 `$HOME/.claude/jobs/c6c6504f/tmp/m5/r3work/`，驗證完成後已刪除。依序套用 repo（`9fab022`）的 `0001_init.sql`～`0005_m4.sql`，再以單一交易套用 §4.13 的 r3 版 0006（witness 基線依第 9 節口徑機械產生）：(1) 套用成功，`schema_compat`＝(5,5,5)、(6,6,6)，`foreign_key_check` 0 筆；(2) 0001～0005 的 191 個既有物件（表、觸發器、索引）`sqlite_master.sql` 逐位元不變；(3) 新表 27 張（新欄 182）、新觸發器 146 個（append-only／更新守護 52＋INSERT 守衛 10＋變更稽核 84），掛在既有表上 73 個（INSERT 守衛 1＋稽核 72），新索引 9 個，新觸發器名與既有 111 個無重名；(4) witness 基線 69 列（既有表 44＋新 append-only 表 25；`rowid_gap` 檢查 56 張、不檢查 13 張），migration 後 `mutation_audit` 0 列；(5) 非註解內容不含 `strftime`／`datetime(`／`julianday`／`'now'`／`current_timestamp`；(6) **行為抽測 45 項全過**：helper 建 84 個 TEMP 觸發器且重呼叫冪等；store 連線的 INSERT、UPDATE 與 `merge_queue.rs:82`～`:87` 形狀的 DELETE＋INSERT 全成對、witness 一致；`write.rs:7935` 形狀的 UPSERT 成對且衝突分支只記 update；同一列事件 TEMP 的 attested 恆在 main 的 observed 前一號；**直連 `INSERT OR REPLACE dispatch_gates` 被報**；直連 DELETE＋INSERT `merge_queue` 差額 2 被報（rowid 會被重用，故以差額總和判）；直連 REPLACE 有 `budgets_no_delete` 守衛的 `budgets` 照樣成功且被報；store 連線 REPLACE `budgets`／`specs` 被既有守衛 ABORT 且不留稽核列；**既有 BEFORE UPDATE／DELETE／INSERT 觸發器 ABORT 時不留稽核列**；直連 UPDATE `state_witness` 被報；直連 REPLACE append-only `specs` 筆數不變但 `rowid_gap` 0→1 被抓；`mutation_audit` 不可改、未彙總列不可刪；`detection_key` 同鍵第二列被拒、`detected_by_witness` 缺鍵與非 witness 來源帶鍵被拒；沖銷在「介入列尚未經 owner 沖銷」「計數與當下不符」「綁錯列」「through 不大於前一次」時被拒，**正確沖銷後該列 verdict 歸零、其他未沖銷列仍阻擋、同列再被直連重新被報**；沖銷列不可改刪；rollup 在 active 凍結、含未成對列、含目前最大 audit_id、筆數不符、範圍重疊時被拒，合格範圍被接受、刪除後 verdict 不變、範圍外仍不可刪，rollup 本身不可改刪；**helper 在 migration SQL 後、seed 前安裝則初始化 seed（`db.rs:484` 形狀）成對，反例：未安裝即誤報 1 列**；**反例：基線放在稽核觸發器之後會留 69 列未成對**（證明第 9／10 節順序必要）；r2 抽測（凍結 trial＝inject 被拒、凍結有效時 cohort 指向 main 被拒、lane 無簽註被拒、只能沖銷 witness 列）照舊通過。另以同版 SQLite 確認 `VACUUM`／`VACUUM INTO` 保留無 INTEGER PRIMARY KEY 表的 rowid（含跳號），備份還原不會改動 `rowid_gap`（WP2 以 rusqlite bundled 版本再確認一次）。

### 0.10 r4 修訂紀錄（owner 裁決 m5-owner-6～m5-owner-19 的處置）

處置原則：14 個裁決編號照字面寫入；r3 §14 列為「阻擋開工」的 18 題（Q-A3、Q-A4、Q-B3、Q-B4、Q-B5、Q-B6、Q-B7、Q-B8、Q-B10、Q-D1、Q-D2、Q-D4、Q-D9、Q-E2、Q-E3、Q-E4、Q-E8、Q-E9）全部改為已裁決並引用裁決編號，Q-D7（阻擋開跑）由 m5-owner-6 的「試跑自身用量造成的自動暫停只從 adjusted 欄扣除」一併涵蓋。與 r3 建議相同者只改狀態、引用並補小幅契約；與 r3 建議不同的 m5-owner-8、m5-owner-13、m5-owner-14（含 m5-owner-16 的「決策模型可抽換」）重新設計型別、0006、行為章、fixture 與工作包，不只改標籤。**統計：照建議確認 10 個編號（m5-owner-6、7、9、10、11、12、15、17、18、19；其中 m5-owner-18 另把 §13.5 改寫成逐處清單）、重新設計 4 個編號（m5-owner-8、13、14、16）；新增型別 12 個、新增表 2 張（另 shadow 兩表改名、其一改欄；`intervention_follow_ups` 改欄）、新增 fixture 31 個（290 → 321）、改寫 fixture 10 個；新增 owner 問題 3 題（Q-F1～Q-F3，皆阻擋開跑）。**

| 裁決 | 處置 | 改動位置 | 摘要 |
|---|---|---|---|
| m5-owner-6 | 確認 | §0.2、§4.2（`wall_clock_policy`、`suspension_clock`、`approval_wait_cap_secs`、`deduction_total_cap_secs` 註解）、§5.6、§14.1、§14.2 Q-A3、§14.3 Q-D7、§14.3b Q-E2 | raw 判逾時、adjusted 只扣最終核准等待與試跑自身用量的自動暫停（單次 12h、總 24h 上限），數值由暫定改為裁決值；Q-D7 (a) 由本裁決涵蓋 |
| m5-owner-7 | 確認 | §0.4 C-9、§6.1、§6.3（新增子 claim 兩列灰區）、§6.4、§14 | 主表＋補充、命令映射表、不唯一預設計入、不計入四類＋逐筆簽註定案；映射表內容仍隨凍結檔於 T1 簽署 |
| m5-owner-8 | **重新設計** | §0.4 C-15、§4.1、§4.4（`InterventionFollowUpRecord` 改綁 issue、新 `FollowUpIssueVerdict`、`InterventionError::FollowUpRepoMismatch`、`follow_up_issue_verdict`）、§4.5（刪 `CohortItemView.attributed_interventions` 與 `attribute_unbound_intervention`；`CohortReportView.unattributed_interventions` 改為 `unattributed_break_glass: Vec<UnattributedBreakGlassView>`，新增 `follow_up_issues`；平均介入與零介入率公式不再均攤或扣減）、§4.9（`FollowUpIssueUnverified`）、§4.13（`intervention_follow_ups` 改欄、新觸發器 `intervention_follow_ups_source_repo`）、§4.14（`intervene follow-up --issue`）、§4.17 I-IN3、I-IN4、§6.5（重寫）、§7.1～§7.3、F-INT7、F-INT11（改寫）、F-INT12、F-INT13（新）、§13.2 WP1／WP2／WP5／WP6 | 見下方要點 1 |
| m5-owner-9、-10 | 確認 | §0.2、§6、§7.5、§14 | 介入載體與偵測級證據定案 |
| m5-owner-11 | 確認 | §0.4 C-1、§8.2 第 5 點、§14 | min 語意定案；子 claim 授權不寬於父授權，不改變最小值 |
| m5-owner-12 | 確認 | §5.9、§11.2、§14 | inject 白名單與 advance-target 拒絕 trial 定案；子 claim 繼承父 target／lane |
| m5-owner-13 | **重新設計** | §0.4 C-4、C-14、§1.1 S9、§1.2 S9 斷言、§1.3、§2.1、§2.2、§3、§4.0、§4.1、§4.3（`SubmitPlacementRecord` 刪 `parent`／`child_name`、`validate_submit_m5` 刪 parent 參數）、新 §4.3a（`ChildClaimAllowanceRecord`、`ChildAuthorizationSourceKind`、`ChildClaimIntent`、`ChildClaimRefusalReason`、`ChildClaimSpawnRecord`；既有型別 additive：`Authorization.child_claim_allowance`、`ClaimFacts.child_spawns`、`NextAction::CreateChildClaim`、`BlockedReason::ChildClaim`、`Producer::CreateChild`）、§4.5（`CohortItemView.child_claims`）、§4.9（`ChildClaimRefused`）、§4.13（新表 `child_claim_spawns`、觸發器 `child_claim_spawns_consistent`、`claim_clock_child_requires_spawn`）、§4.14、§4.17 I-CH1～I-CH6、§5.4 第 7 點、§8.2 第 5 點、§8.3 第 4 點、§8.4、§11.2（重寫）、F-WF1、F-WF2、F-WF5（改寫）、F-CHD1～F-CHD12（新）、§13.2 WP1／WP2／WP3／WP7／WP16、§13.4、§13.5 | 見下方要點 2 |
| m5-owner-14、-16 | **重新設計** | §0.4 C-16、§1.2 X8、§1.3、§1.4、§1.7 第 3、17 項、§2.1～§2.4、§3、§4.8（`ReadinessCheckKind::JudgmentProvider`、`egress_verdict` 加參數、新 `container_egress_verdict`）、§4.9（`JudgmentProviderDegraded`）、§4.11（`ShadowResultRecord`、`ShadowAuditView` 改欄）、新 §4.11a（`JudgmentProviderKind`、`JudgmentProviderRecord`、`JudgmentCallOutcomeKind`、`JudgmentProviderCallRecord`、`JudgmentProviderPort`）、§4.12（`DaemonConfig` +4 欄）、§4.13（`jev_shadow_*` 改名 `judgment_shadow_*`、新表 `judgment_provider_calls`、觸發器 `judgment_shadow_results_call_matches`）、§4.14（刪 `shadow import`、加 `sync-creds --harness jev`）、§4.17 I-SH3、I-SH4 改寫、I-JP1～I-JP7、§7.3 第 6 點、§9.3 第 6～7 點、§10.3（重寫）、新 §10.5、§11.2 第 9 點、F-SHD4、F-SHD5、F-SHD8（改寫）、F-EGR10～F-EGR13、F-JPV1～F-JPV11（新）、F-WF6（改寫）、F-WF9（新）、§13.1 SP6、§13.2 WP8／WP14／WP16／WP18、§13.5、§15 | 見下方要點 3 |
| m5-owner-15 | 確認 | §0.4 C-3、C-5、§10.1、§10.4 第 5 點、F-RQ8（新） | tier 與 quality 定案；Missing 永不當通過或補分 |
| m5-owner-17 | 確認 | §0.4 C-2、§4.2、§11.2 第 3 點、§14 | 授權 digest 定案；子 claim 授權繼承父的 digest |
| m5-owner-18 | 確認並逐處列出 | §13.5（重寫為逐處清單） | `next_step.rs` 六處（資源段、選模段、子 claim 分支、`NextAction`、`Producer`／轉換、`BlockedReason`）及 `facts.rs`、`authorization.rs`、store、`core_loop.rs` 等，每處列守護 fixture；F-CHD12 跑 M1～M4 既有測試並掃描期望值未改 |
| m5-owner-19 | 確認 | §4.13 同步清單 3、4、§14 | (6,6,6) 與「rollback 到 M4 image 須還原備份」定案 |

**三項重新設計的要點**：

1. **m5-owner-8（claim=None 的 break-glass 只列報表、不計入，事後必開 bug issue）**：(a) 移除 r2／r3 的「依記錄時刻綁到當下所有有未結案 cohort claim 的 item 各＋1、無 active item 則均攤並自零介入率扣減」——`attribute_unbound_intervention`、`CohortItemView.attributed_interventions` 刪除；claim=None 的 break-glass（含 witness／變更稽核／worktree 摘要自動寫入者）列報表未歸屬區 `unattributed_break_glass`，不進任何 item 的 `counted_interventions`，平均介入與零介入率的分子分母都不受影響；(b) **所有** break-glass（claim 已綁者也一樣，計畫 L1936「補 bug claim」以開 issue 實現，C-15）都要在事後由主 agent 於凍結的 `source_repo` 開 bug issue，並以 `thala intervene follow-up --intervention I --issue N` 登記（`InterventionFollowUpRecord` 綁 `CohortItemKey`；觸發器限定只能接 break-glass、凍結期間只能用 `source_repo`）；(c) 報表以 forge 唯讀 token 讀回每個 issue：存在、不是 PR、建立時間不早於 break-glass 記錄時間 300 秒以上 → `Verified`，否則 `Missing`／`NotFound`／`NotAnIssue`／`CreatedBeforeIntervention`／`Unverifiable`（forge 不可用時 fail-closed）；任一 break-glass（已經 owner 沖銷的 witness 列除外）非 `Verified` → 定稿 blocker (i)；(d) 「只列不計」只影響介入平均與零介入率：含 Direct* 動作者照樣使 X3 失敗，readiness「反覆發生」門檻照樣計入；follow-up issue 若在凍結期間被提交為 claim，依一般規則以 `rc_defect_added` 追加並進 cohort；(e) fixture：F-INT11 改寫為「claim=None 不計入任何 item、只列未歸屬、X3 與 readiness 照算」，F-INT7 改為 issue 版，新增 F-INT12（forge 讀回五種判定）、F-INT13（source_repo 與 issue 號格式觸發器）。
2. **m5-owner-13（子 claim 由 Core 自動建立）**：(a) **何時、依何條件**：Core 推導父 claim 時，plan 把某驗收標準對到 `AcceptanceProducer::ChildClaim(name)`（研究需求與 multi-producer 都以此表達），而 `facts.children` 與 `facts.child_spawns` 都沒有同名者；名稱必須在父 workflow 的 `children` 宣告內；授權來源是父授權的 `child_claim_allowance.allowed_children`（Core 在建立交易內寫 `ChildClaimAuthorized`，origin＝core，符合 L552「需 Decision／政策授權」）或既有主 agent 核准，兩者皆無 → 既有 `Ask(ApproveChildClaim)`；準備階段（claim 之前）不建立任何 claim，P3 照舊（C-14）；(b) **parent 關係**：子 claim id＝`<parent>+<name>`（確定性；實作期修訂：`~` 不合 git ref 規則，WP16 CC1c；見 §4.15a WP16 第 8～10 點）、`root_claim_id`＝父的 root、`parent_claim_id`、`child_name`、issue／repo／target／lane 全部繼承；(c) **授權**：`derive_child_authorization` 逐欄收窄（`authorization_within` 驗證），git 操作去掉 `FormShipCandidate`／`Merge`／`CreatePullRequest`／`CloseIssue`，`measurement_freeze` 相同，`child_claim_allowance`＝None（深度上限 1）；(d) **預算**：子 claim budget＝`budget_units_per_child`，建立交易在父 claim budget 寫 `reserve child:<child>`（`ledger_apply` 的 Overspend 檢查保證不超支），子結案時換成實際花費 `child-spent:<child>`，未用完的回到父；`total_budget_units` 與 `max_children` 封頂；(e) **冪等**：intent 只依 facts 推得、單一 IMMEDIATE 交易、既有 `claims_child_name` 唯一索引＋`child_claim_spawns` 的 UNIQUE 與觸發器核對、`claim_clock_child_requires_spawn` 擋住任何非 Core 路徑；Core 在交易內任一點 kill 都整體回滾、重推得同一 intent；(f) **cohort**：子 claim 不另計 work item、不進分母，介入與成本累加到根 item，`lane_caps` 與 3+ 並行認證只計根 claim；(g) **`next_step.rs` 具體變更**（§13.5 第 3～6 列）：`producers_for_criterion` 子 claim 分支三處、`NextAction`／`Producer`／`BlockedReason` 各加一個變體、producer→action 轉換呼叫 `child_spawn_evaluation`；(h) **fail-closed**：未宣告名稱、子 workflow 為 `SatisfyUntilDone`、深度超限、數量超限、預算不足、授權無法派生（含 allowance 缺而只有主 agent 核准）、spec 範本不合、lane 已關、同名內容衝突 → `Blocked(ChildClaim{…})`；Core 建立的子 claim 以 reject 結案 → 父 `Blocked(ChildClaim{ChildNotDone})`、不自動重建；父 reject → 同交易級聯 reject 未結案子 claim 並取消其 job；(i) fixture：F-CHD1～F-CHD12（含 Core kill 不重複建立 F-CHD8、預算不超支 F-CHD6／F-CHD7、子失敗對父的影響 F-CHD9、父級聯 F-CHD10、cohort 併合 F-CHD11、M1～M4 測試不變 F-CHD12），F-WF1／F-WF2／F-WF5 改為 Core 建立版。
3. **m5-owner-14／16（daemon 內建 JEV client；決策模型可抽換）**：(a) **抽象**：thala-daemon 的 `JudgmentProviderPort`（同步、有 deadline、不 panic、錯誤以 `JudgmentCallOutcomeKind` 表示）＋thala-domain 的資料型別；kind→實作只在 `build_provider_table` 一處註冊；JEV 是唯一實作，test-support 有 `FakeJudgmentPort`；shadow 的四個決策點（含 sizing、selection）只能經 `shadow_routes`→provider 呼叫；不放進 `ports.rs`（M1 測試鎖定三個 trait），`derive_next_step` 照舊收 `DeterministicFallback`（N3）；(b) **呼叫時機與逾時**：daemon 內 shadow worker 執行緒每 30 秒取最舊未收斂輸入，一次一個呼叫，`timeout_ms` 預設 20 秒、上限 60 秒，逾時終止 curl 程序組；每輸入最多 2 次嘗試，6 小時未收斂轉 `Expired`；重啟續做不重複；(c) **fail-closed**：provider 任何失敗只讓 shadow 結果記 `unavailable`＋原因（`missing_results` 依 outcome 計數，不推定一致），永不影響派工、harvest、選模或 authority 寫入；(d) **金鑰**：比照 M4 憑證規則，`sync-creds --harness jev` 交付到穩定父目錄、容器目錄唯讀 bind、daemon（root）物化為 root 0400、每次呼叫讀取後只經 stdin 的 curl 設定交給以固定服務 UID `judgment`（23013）執行的 curl；不授予任何 job，不進 image、log、argv、env、DB、evidence、匯出檔；(e) **外連白名單與驗收**：daemon 主體只連 `endpoint_host`（容器預設 `api.typesafe.ai`），`--proto =https`、`--max-redirs 0`；與 r3 的 host 端紀錄一致的驗收：host 事件以 `judgment_provider_calls.local_addr`（curl `-w` 取得）或時間＋remote 位址歸因到 daemon，對不到呼叫紀錄的 provider 外連與 job 時窗外的白名單外外連都是 `Violation{job: None}`（`container_egress_verdict`）；(f) **成本**：每次嘗試一列 `judgment_provider_calls`（usage×凍結價格表，不可觀測時以上限估），不進 `job_usage`（該表綁 job），報表另列 `judgment_provider_cost_micros`，X7 判定比值不含此項並同列含此項的比值（Q-F3 暫定）；呼叫率與月成本上限內才連網（Q-F2）；(g) fixture：F-JPV1～F-JPV11（金鑰不外洩 F-JPV1～F-JPV4、provider 契約與可替換 F-JPV5～F-JPV7、不可用記缺失且不擋派工 F-JPV8～F-JPV10、成本與上限 F-JPV11）、F-EGR10～F-EGR13（端點以外外連被偵測、daemon 外連不誤記到 job、實機只到端點），F-SHD4／F-SHD5／F-SHD8 改寫；新 spike SP6（curl 旗標、JEV schema 與 usage、一次核可的最小真呼叫）。

**r4 未改動**：上列位置以外，r3 內容逐字保留（§0.5～§0.9 的歷史紀錄、§5.1～§5.3、§5.5、§5.7～§5.10、§6.6、§7.4、§8.1、§8.5～§8.7、§9.1、§9.2、§9.4～§9.8、§11.1、§11.3～§11.5 未動）；歷史紀錄中的 `jev_shadow_*` 表名保留原樣（r4 改名為 `judgment_shadow_*`，該兩表從未進 repo）。

**0006 套用驗證（r4）**：python3 `sqlite3`（SQLite 3.45.1），暫存 DB 放在 `$HOME/.claude/jobs/c6c6504f/tmp/m5/r4work/`，驗證完成後已刪除；repo 唯讀（只讀 `e5a90d9` 的 migration 檔，未切分支、未執行 cargo 或 docker）。依序套用 repo 的 `0001_init.sql`～`0005_m4.sql`，再以單一交易套用 §4.13 的 r4 版 0006（witness 基線依第 9 節口徑機械產生）：(1) 套用成功，`schema_compat`＝(5,5,5)、(6,6,6)，`foreign_key_check` 0 筆；(2) 0001～0005 的 191 個既有物件（表、觸發器、索引）`sqlite_master.sql` 逐位元不變；(3) 新表 29 張（新欄 216）、新觸發器 154 個（append-only／更新守護 56＋INSERT 守衛 14＋變更稽核 84），掛在既有表上 73 個，新索引 11 個，新觸發器名與既有無重名；(4) witness 基線 71 列（`rowid_gap` 檢查 58、不檢查 13），migration 後 `mutation_audit` 0 列；(5) 非註解內容不含 `strftime`／`datetime(`／`julianday`／`'now'`／`current_timestamp`；(6) r3 的行為抽測在 r4 schema 上重跑 **42＋3 項全過**（helper、成對稽核、REPLACE 與 DELETE＋INSERT 偵測、沖銷、rollup、seed 前安裝；基線順序反例的未成對列由 69 變 71）；(7) **r4 新增行為抽測 46 項全過**：follow-up 在凍結期間只能用 `source_repo` 的 issue、issue 號格式（`#12`、`012`、空字串被拒）、只接 break-glass、不可改刪、多筆可指同一 issue；完整 spawn 交易（decision→claims→父預留→spawn→`claim_clock`）接受且 store 路徑全成對；有 parent 的 claim 無 spawn 列寫 `claim_clock` 被拒；spawn 的金額不符、decision 種類錯、decision 屬他 claim、父本身是子 claim、r4 版子 claim id 格式負例通過（舊分隔符已由 WP16 CC1c 修訂為 `+`）、同 (parent, name) 第二張子 claim（`claims_child_name`）、同 child 第二列、父已結案、名稱含 `/` 皆被拒；spawn 交易中途回滾不留任何列；`judgment_provider_calls` 的 answer 必須 2xx 且有位址、不連網結果不得有位址／狀態碼／費用、`http_error`／`rate_limited` 必有狀態碼、同 attempt 唯一、shadow FK；`judgment_shadow_results` 綁他 shadow、他 provider、種類不一致皆被拒，非 answer 不得帶 `agrees`，同 (shadow, provider) 唯一；呼叫紀錄與結果不可改刪；全部操作後可變表仍全成對。**命名與散文**：r4 全文 fenced code block 抽出 118 處 `pub struct|enum|trait`（117 個不重複名稱），扣除 13 個已在白名單的重述型別後新型別 104 個；r4 新增的 12 個逐一通過黑名單整名、後綴白名單（且長於後綴）、crates 內同名 grep 三項比對；散文以 `BLACKLIST` 的 ASCII 詞邊界模擬 `scan_markdown`（跳過表格列、code fence 與含「黑名單／禁止／禁用／不得」的行）0 命中（r3 亦為 0）。

### 0.11 r5 修訂紀錄（r4 對抗審查 27 項 finding 與 owner 裁決 m5-owner-20～26 的處置）

處置原則：owner 已裁決者照裁決（#1、#2→m5-owner-23；#15、#16→m5-owner-22；#25→m5-owner-24；#5→m5-owner-25；#12→m5-owner-26；C-14、C-15 的 r4 解讀由 m5-owner-20、-21 確認）；其餘依 finding 的修法或更好的等效修法；不採納的部分逐項寫理由。r5 不放寬任何 M4 容器政策（`cap-drop=ALL`、`no-new-privileges`、不掛 docker socket、不給 `NET_ADMIN`），0006 仍只 additive（不 ALTER 既有表；hold 類列因此另開新表 `budget_holds`，而不是擴 `budget_ledger.kind` 的 CHECK）。

| # | 嚴重度 | 處置 | 改動位置 | 摘要 |
|---|---|---|---|---|
| 1 | high | 採納（m5-owner-23） | 新 §4.3b、§4.13 第 7b 節、§8.3、§11.2 第 3～4 點、§13.5 第 10、11、19 列 | `budget.rs` 新增 hold 類 reservation（`Hold`／`HoldSettle`／`HoldRelease`）與完整轉移表、Overspend 論證；hold 列存 `budget_holds`，`load_ledger` 合併兩表，write.rs 全部 `ledger_apply` 呼叫點自動計入；`ReservationAuditView` 的「無 job 預留不算孤兒」補丁改為 `open_holds`／`stale_holds` |
| 2 | high | 採納（m5-owner-23） | §4.3b、§11.2 第 3、6 點、§4.13（`budget_holds_settle_subtree_final`、`budget_ledger_child_hold_sealed`） | 子 claim 結案交易不再轉換預留；Core 檢查點等子樹全部結案且所有 reservation 最後一筆為 Release 才寫 HoldSettle（＝子樹 settle 合計）＋HoldRelease；結算後子 budget 封存；反例 F-BUD6（結案後 late settle 大於結案時刻 settled） |
| 3 | high | 採納 | §6.5 第 4 點、§11.1 第 5 點、§4.13（`follow_up_issue_checks`）、§13.2 WP15、§13.5 第 20 列 | `github.rs` 列入授權（`issue:<repo>#<n>` key、`parse_issue_body`）；讀回由 forge worker 經 `forge_refresh_requests` 代取，寫 `follow_up_issue_checks`（不寫 `snapshots`，其 kind CHECK 不能擴），report 只讀快照、不持有 token；F-INT14、F-GHR7（真 issue） |
| 4 | high | 採納 | §4.4（`FollowUpIssueVerdict` +4、`FollowUpIssueCheckRecord`、`follow_up_issue_marker`、`InterventionRecord.occurred_unix`）、§4.2（`follow_up_issue_authors`）、§6.5 第 3～5 點 | 讀回增驗：title／body 含 `thala-int:<id>` 標記（每筆各自）、作者在凍結白名單、`created_at` 對事件時刻 `occurred_unix − 300`；state 與 body digest 入快照、定稿後不重判；F-INT15 |
| 5 | medium | 部分採納（m5-owner-25） | §4.5（`unattributed_non_direct`、`UnattributedBreakGlassView.direct`）、§6.5 第 1、6 點 | **不採納**「cohort active 時 claim=None 需簽註或 doctor 證據」：owner 以 m5-owner-25 裁定不加門檻；**採納**揭露部分：報表另列 claim=None 且無 Direct* 的計數 |
| 6 | medium | 等效採納 | §4.2（`break_glass_event_gap_secs`）、§4.4 `break_glass_events`、§6.5 第 8 點、F-INT8、F-INT17 | 以「occurred_unix 相鄰差 ≤ gap 的時間聚類」定義一次事件，取代 finding 建議的「同 op 視窗或同 detection_key 合併」——前者與列粒度完全無關，且自動列各帶偵測時刻，主 agent 合寫兩次恢復仍會被自動列分開；剩餘缺口列 §16 第 19 點 |
| 7 | medium | 採納 | §4.4 `FollowUpFetchKind`、§4.13 `follow_up_issue_checks`、§6.5 第 4～5 點、F-INT16 | 讀回逐次寫旁表；判定取最近一筆**有 HTTP 回應**者且 ≤ 24 小時（`Stale` 否則）；轉移／改名以 `repository_url` 判 `Moved`（gh 會跟隨 301，故以回應內容判而非狀態碼）；410 → `NotFound` |
| 8 | medium | 採納（改述＋加強） | §11.2 第 1、4 點、§4.3a `SpawnRecordMissing`、§4.13 註解、§4.17 I-CH1、§13.5 第 3 列 (e)、F-CHD13 | 刪除「任何非 Core 路徑都過不了」的說法；強制層改寫為「CLI 無入口＋提交路徑的 `claim_clock` 守衛」，直連 `INSERT claims` 由變更稽核（`UnattestedMutation`）與 M5 父 claim 的 `Blocked(SpawnRecordMissing)` 偵測與阻擋（M1～M4 父授權不受影響） |
| 9 | medium | 採納 | §4.13 原則段與註解、§11.2 第 4 點、F-MIG10 | 更正「既有觸發器」為「0006 新增、掛在既有表」；明寫既有表上的 2 個 INSERT 守衛會改變既有 DML 行為；F-MIG10 以 M1～M4 全部 store／daemon 測試在 v6 schema 上零失敗守護 |
| 10 | medium | 採納 | §4.3a（`ChildClaimIntent.parent_authorization_version`、`ParentAuthorizationChanged`、`rederive_child_authorization`）、§11.2 第 4、5a 點、§4.17 I-CH7 | spawn 交易以父授權版本 CAS；父授權新版本在同一交易對未結案子 claim 寫收窄版本（逐欄取較嚴者，`cancel_running_on_tighten` 同樣生效）；F-CHD14 |
| 11 | medium | 採納 | §12.2（F-CHD8、F-CHD10、F-CHD12 改歸 WP16；新增 store 單元 F-CHD15、F-CHD16 歸 WP3）、§13.2 WP3／WP7／WP16 | 消除 WP7 驗收的前向依賴 |
| 12 | medium | 採納（m5-owner-26） | §4.3a `approve_allowance_for`、§11.2 第 2 點、§4.2／§4.12 `child_allowance_cap`、F-CHD4、F-CHD17 | approve 答覆交易同時寫父授權新版本（只涵蓋該名稱、數值 ≤ 凍結上限）與 `AuthorizationChanged`；保持「授權後不再被擋」；cap 為 None 才維持 Blocked |
| 13 | low | 採納 | §4.3a、§11.2 第 3 點、F-CHD5 | `max_concurrent_jobs_*` 一律等於父；F-CHD5 斷言加入子 claim 前後 `effective_concurrency_limit` 相等 |
| 14 | low | 採納 | §11.2 第 6 點、F-CHD10、F-CHD16 | 級聯時同交易先寫 Core 的 `reject` decision，`decided_by` 指向它 |
| 15 | high | 採納（m5-owner-22）；部分不採納 | 新 §10.6、§10.5 第 5、8 點、§9.3 第 6～7 點、§4.11a、§4.13 `judgment_proxy_events`、§3、§2.1 | 容器內 CONNECT 代理（UID 23014、只聽 loopback、`/proc/net/tcp` 驗對端 UID、只放行 `api.typesafe.ai:443`）＋取樣器與 host 雙層繞過偵測；**不採納**「`iptables -m owner`」：需要 `CAP_NET_ADMIN`，違反 M4 容器政策（owner 也未選此項）；限制寫入 §10.6 第 7 點與 §16 第 21 點 |
| 16 | medium | 採納（m5-owner-22） | §4.11a（`JEV_ENDPOINT_HOST`／`_PORT`／`_PATHS`、`strict_endpoint_check`、`JudgmentEndpointRefusalReason`、`JudgmentProviderRecord` 刪 `endpoint_host`）、F-JPV13 | host 寫死在程式、設定只能更嚴；嚴格解析拒 userinfo、他埠、大寫、結尾點、IP、`%`、query；代理再以同一常數擋一次 |
| 17 | medium | 採納 | §10.5 第 5、7 點、F-JPV3 | 金鑰形狀改 `[A-Za-z0-9._~+/=-]{16,512}`（host 與 daemon 兩端檢查），stdin 設定無法被注入其他指令 |
| 18 | medium | 採納（等效實作） | §4.11a `JudgmentApiKey`、§10.5 第 7 點、F-JPV1 | `pub(crate)` 秘密型別（Debug 遮蔽、不 Serialize／Clone）；歸零以 `write_volatile`＋`compiler_fence` 手寫（等效於 `zeroize`，不新增依賴、不動 `Cargo.toml`）；daemon 啟動設 `RLIMIT_CORE=0`、`PR_SET_DUMPABLE=0`；F-JPV1 加 panic 路徑與 `/proc` 檢查 |
| 19 | low | 部分採納 | §10.5 第 5 點、§10.6 第 5 點、F-JPX4 | `-q` 置首採納；**不採納 `--noproxy '*'`**：它讓所有主機繞過代理，與 m5-owner-22 的強制代理相反；改為 argv 不含任何 `--noproxy`、環境清空、lint 逐項禁止會改變連線目標的旗標 |
| 20 | medium | 採納 | §10.5 第 4、5 點、§4.11a `recomputed_cost_micros`、F-JPV5、F-JPX4 | fake https 端點的 CA／resolve 注入只在 `cfg(feature = "test-support")` 的 `for_test`，lint 掃生產 argv；成本一律由 worker 以 tokens × 凍結價格表重算，忽略 provider 自報 |
| 21 | medium | 採納 | §10.5 第 4 點、§4.17 I-JP10、F-JPV5 | 每次 `ask` 在專用執行緒＋`catch_unwind`＋看門狗；逾時放棄執行緒、≥3 個放棄即停用 provider；回傳紀錄逐欄覆核；契約測試加 hostile fake 變異 |
| 22 | medium | 採納 | §4.11a（`JudgmentCallDeferralReason`、outcome −3）、§4.13（attempt 0..4、`deferral`）、§10.5 第 3、6 點、F-JPV12 | 延後原因不寫列、不占 attempt；只有連網嘗試計入時上限與 `max_attempts`；不連網終態只剩 `payload_refused`、`expired`（attempt 0）；上限用盡期間列數不增長 |
| 23 | medium | 採納 | §4.11a（`monthly_cost_cap_micros: Option`）、§4.12（`judgment_providers: Vec<serde_json::Value>`）、§10.5 第 6 點、F-JPV11、F-JPV13 | 設定逐列解析，壞列只停用該 provider＋doctor，daemon 不因此起不來；預設設定 cap＝0（未註冊）；月份＝UTC 日曆月 |
| 24 | medium | 採納 | §10.3 第 2 點、§4.12 `shadow_queue_capacity`、F-JPV6、F-JPV8、F-JPV15 | 原 r5 裁決曾採 Core 記憶體入隊、worker 寫庫；已由 2026-10-27 裁決 2 取消佇列，現行由 worker 從 store facts 推導並冪等寫入（見 §4.15a WP14 第 11、14 條）。F-JPV6 比較前正規化序號欄；F-JPV8 加 worker 高頻寫入下的 dispatch p99 |
| 25 | medium | 採納（m5-owner-24） | §4.11a（`JudgmentOutboundRecord`、`JudgmentModelRef`、`JudgmentPayloadRefusalReason`、`outbound_payload_for`、`outbound_secret_scan`）、§2.4 第 4 點、§10.3 第 3 點、F-JPV14 | 每個決策點只送型別化欄位白名單（無路徑、自由文字、finding、repo 內容）；送前跑與 shadow export 同一掃描器，命中 → `payload_refused`（不連網、記缺失） |
| 26 | low | 採納 | 新 §3.1、§13.5 第 17 列 | 名詞對照表補列子 claim 建立、子 claim 許可、判斷提供者、shadow，以及 r5 的 hold、外送 body、judgment 代理、follow-up 讀回；WP0 追加到 `UNIFIED_NAMES` |
| 27 | low | 採納 | §12.2（30 個新 fixture）、§12.3「r5 審查 finding 27 的反例對照」列 | owner-8：300 秒邊界、事後編輯、一對多、301／410；owner-13：結案時 job 仍在跑、父授權收緊、父無 claim budget、跨父同名、並行 tick；owner-14：hostile provider、缺欄設定、URL 解析、含 `"`／`\` 的金鑰、panic 路徑——逐項對到 fixture |

**owner 判斷項 O-1～O-6**：O-1→m5-owner-25、O-2→m5-owner-22、O-3→m5-owner-24、O-4→m5-owner-23、O-5→m5-owner-26，皆已裁決（§14.3d）；O-6（Q-F1／Q-F2 數值）不是新題，仍阻擋開跑。r5 新增一題 Q-F4（follow-up 作者白名單、讀回新鮮度、事件間隔；阻擋開跑）。

**變化量**：新 pub 型別 +11（104 → 115；`HoldSettlementOutcome`、`HoldSettlementRefusalReason`、`FollowUpFetchKind`、`FollowUpIssueCheckRecord`、`JudgmentEndpointRefusalReason`、`JudgmentCallDeferralReason`、`JudgmentOutboundRecord`、`JudgmentModelRef`、`JudgmentPayloadRefusalReason`、`JudgmentProxyRefusalReason`、`JudgmentProxyEventRecord`），另有 `pub(crate)` 的 `JudgmentApiKey`；既有型別 additive：`LedgerKind` +3 變體（`budget.rs`，m5-owner-23）、`DoctorKind` +3、`DaemonConfig` 改 1 欄＋3 欄；新表 +3（29 → 32）、新觸發器 +11（154 → 165，其中掛既有表 +1）、新索引 +3；fixture 新增 30 個（321 → 351）、改寫 25 個；不變式新增 I-IN5、I-CH7、I-JP8～I-JP10，改寫 I-IN3、I-IN4、I-CH1、I-CH3～I-CH6、I-JP3～I-JP5、I-EGR；工作包數不變（21 包、6 個 spike、5 步試跑），WP1／WP2／WP3／WP6／WP7／WP8／WP14／WP15／WP16 範圍調整，WP15 新增依賴 WP3；§13.5 授權清單 +2 列（第 19 列 `budget.rs`、第 20 列 `github.rs`），第 3、10、11、13～17 列擴充。

**r5 未改動**：上列位置以外，r4 內容逐字保留（§0.1～§0.10 的歷史紀錄——其中 r4 的 `child:<c>`／`child-spent:<c>`、`endpoint_host`、三個不連網 outcome 等描述保留原樣作歷史——§5、§7.3～§7.5、§8.1、§8.2、§8.4～§8.7、§9.1、§9.2、§9.4～§9.8、§10.1、§10.2、§10.4、§11.3～§11.5）。

**0006 套用驗證（r5）**：python3 `sqlite3`（SQLite 3.45.1），暫存 DB 放在 `$HOME/.claude/jobs/c6c6504f/tmp/m5/r5work/`，驗證完成後已刪除；repo 唯讀（只讀 `d8c84df` 的 migration 檔，未切分支、未執行 cargo、docker 或任何網路工具）。依序套用 repo 的 `0001_init.sql`～`0005_m4.sql`，再以單一交易套用 §4.13 的 r5 版 0006（witness 基線依第 9 節口徑機械產生）：(1) 套用成功，`schema_compat`＝(5,5,5)、(6,6,6)，`foreign_key_check` 0 筆；(2) 0001～0005 的 191 個既有物件 `sqlite_master.sql` 逐位元不變；(3) 新表 32 張（新欄 253）、新觸發器 165 個（append-only／更新守護 62＋INSERT 守衛 19＋變更稽核 84），掛在既有表上 74 個，新索引 14 個，觸發器名與既有無重名；(4) witness 基線 74 列（`rowid_gap` 檢查 61、不檢查 13），migration 後 `mutation_audit` 0 列；(5) 非註解內容不含 SQL 牆鐘函式；(6) r3 的行為抽測在 r5 schema 上重跑 **42＋3 項全過**（`interventions` 的 INSERT 依 r5 補 `occurred_unix`，確保反例仍因原條件被拒；基線順序反例的未成對列由 71 變 74）；(7) r4 行為抽測依 r5 schema 改寫後重跑，加上 r5 新增抽測，**共 90 項全過**——A 組 follow-up（r4，9 項）、B 組 spawn（r4 改綁 hold，含「r4 的 `child:<c>` 形式被拒」，16 項）、D 組 hold 類 reservation（r5，20 項：hold 只能記在子 claim 之父的 claim budget、金額與 id 約束、hold→hold_settle→hold_release 順序與金額、**反例「子 claim reject 後 job 仍在跑 → 以結案時刻 settled 結算被拒；job 於結案後 settle 20 → 以舊值 10 結算仍被拒、以子樹合計 30 結算才接受」**、結算後子 budget 封存而一般 claim 不受影響、不可改刪）、E 組 follow-up 讀回快照（r5，13 項：未登記 issue、object_key 不符、欄位齊全、各 fetch 種類的狀態碼約束、`occurred_unix` 約束）、F 組代理事件與 provider 呼叫（r4 改寫＋r5，30 項：代理事件的拒絕／放行形狀、answer 必綁放行且 peer 相符的代理事件、`endpoint_host` 寫死、r4 的不連網 outcome 已不可寫、attempt 0 只給 `payload_refused`／`expired`、`expired` 必帶延後原因、attempt 上限、結果綁定規則），以及 witness 涵蓋新表與全部操作後可變表仍全成對各 1 項；子 claim 的 settle 列以暫時關閉外鍵寫入（只為模擬 job 而不建 jobs 列，觸發器邏輯不受影響）。**命名與散文**：r5 全文 fenced code block 抽出 130 處 `pub struct|enum|trait`（129 個不重複名稱），扣除 14 個重述型別（r4 的 13＋`LedgerKind`）後新型別 115 個；r5 新增 11 個逐一通過黑名單整名、後綴白名單（且長於後綴）、crates 內同名 grep 三項比對；散文以 `BLACKLIST` 的 ASCII 詞邊界模擬 `scan_markdown`（跳過表格列、code fence 與含「黑名單／禁止／禁用／不得」的行）0 命中。

---

### 0.12 r6 修訂紀錄（r5 確認審查 N1～N9 的處置）

處置原則：兩個 high（N1、N2）照審查修法，並補齊審查點名的授權；medium 與 low 依審查修法或更好的等效修法；不採納的部分寫理由。r6 不放寬任何 M4 容器政策（`cap-drop=ALL`、`no-new-privileges`、不掛 docker socket、不給 `NET_ADMIN`）；0006 仍只 additive——r6 只改 0006 自己新建的兩張表（`follow_up_issue_checks` 的 CHECK、`judgment_provider_calls.deferral` 的值域），不碰 0001～0005 的任何物件。

| # | 嚴重度 | 處置 | 改動位置 | 摘要 |
|---|---|---|---|---|
| N1 | high | 採納（擴及 ci-test） | §10.6 第 1 點、§13.5 第 16 列、§13.4、§13.1 規則 3、§13.2 WP0／WP8／WP14、F-ISO11、F-JPX6 | `docker/Dockerfile` builder（`:31`～`:33`）與 test-builder（`:42`～`:44`）的 `--bin`、prod／ci-release／ci-test 的 `COPY` 明列 `thala-judgment-proxy` 與 `thala-isolation-probe`；審查只點名 prod 與 ci-release，但 ci-test 自 test-builder 取 binary、容器 fixture 也跑在這個 flavor，一併授權；權限沿用既有 `chmod 0555 /opt/thala/bin/*`；WP0 補 `thala-judgment-proxy` 骨架（`thala-isolation-probe` 骨架自 r2 起已在 WP0 清單）；Dockerfile 依序 WP8 → WP14；`Cargo.toml` 不改（`src/bin/` 自動探索）；r6 另核對 `:77` runtime-base 已裝 curl |
| N2 | high | 採納（型別改名、刪除 304 路徑） | §4.4（`ForgeIssueRecord`、`follow_up_fetch_kind`、`FollowUpFetchKind` 收斂為 4 變體）、§4.13 `follow_up_issue_checks`、§6.5 第 4 點、§11.1 第 1、3、5 點、§13.5 第 11、20 列與「明確不改」、§13.4、WP3、WP15、F-GHR8、F-INT14、F-GHR7 | (a) 載體：`ForgeFetchRecord` additive `issue: Option<ForgeIssueRecord>`——審查的範例名稱後綴不在 `SUFFIX_WHITELIST`（且該後綴列在黑名單），改用 `Record` 後綴；放 thala-domain `intervention.rs`，因 store 入口要用；(b) `parse_gh_response` 只對 issue key 加 410 → `NotFound`，PR 與 provider 的對照不變；(c) issue 讀回一律無條件請求，刪除 r5 的「304 抄舊欄位」與「寫 `forge_etags`」——`forge_etag_has_valid_snapshot` 對 issue key 恆為 false，原設計是死碼；(d) write.rs 新入口 `record_forge_issue_response`：同一交易查 request、確認登記、寫 check 列、經 `record_forge_api_response_tx` 記視窗、依與既有 `can_serve` 同義的規則標 served；(e) 17 處既有 `ForgeFetchRecord` 字面量機械補 `issue: None` 列入授權；另補兩處閉環缺口：fine-grained PAT 需 `issues:read`（§11.1 第 1 點、J13 第 18 項），`NoToken`／`BudgetExhausted` 從無寫入者（未發請求時 worker 不服務），一併刪除 |
| N3 | medium | 採納 | §1.7 第 18 項、§4.8 `ReadinessCheckKind::FollowUpPolicy`、§5.1 (m)、§5.2、§13.2 WP4／T1、§14.3c Q-F4、F-PRE7、F-PRE1 | T1 前置加 Q-F4；J13 第 18 項與 `freeze install` (m) 檢查白名單非空、login 形狀、兩個數值的範圍，並確認 token 有 `issues:read` |
| N4 | medium | 採納 | §10.6 第 3 點、§4.11a `ResolvedAddressNotPublic` 註解、F-JPX1 | 只解析一次；逐類列舉 14 類 IPv4 與 12 類 IPv6 拒絕範圍（IPv4 映射位址一律拒）；只對已驗證的 `SocketAddr` 清單連線；F-JPX1 加「解析結果混入內部位址」與 rebinding 反例 |
| N5 | medium | 採納 | §12.2（F-JPX3、F-INT14、F-INT16、F-CHD13 改歸屬；新增 F-EGR14、F-CHD19）、§13.2 WP5／WP6／WP8／WP14／WP15／WP16、§13.3 | (a) F-JPX3 改歸 WP14，取樣器單元部分拆為 F-EGR14（WP8）；(b) F-INT14、F-INT16 歸 WP15 單一 owner，WP15 新增依賴 WP6；(c) §13.3 更正：WP15 不能「從 G1 起」，改列第三波，次關鍵路徑加 WP15；(d) F-CHD13 的變更稽核部分拆為 F-CHD19（WP5） |
| N6 | low | 採納 | §10.6 第 2 點 (a)～(c)、第 7 點、§4.11a `JudgmentCallDeferralReason::ProxyUnavailable`、§4.13 `deferral` 值域、§16 第 24 點、F-JPX2、F-JPX7 | 代理 bind 後以 `/proc/net/tcp` 自檢 LISTEN 列恰一列且 uid＝23014；daemon 每次 curl 前再檢，不符即 `ProxyUnavailable`（不寫列、不占 attempt）；`PeerUnresolved` 先重讀 3 次，仍無則記 `proxy_refused`（計入 attempt）並退避；SP6 加「容器內 `/proc/net/tcp` 可讀、查得到對端」 |
| N7 | low | 採納（可選項不另加規則） | §4.4 `follow_up_issue_markers`、`FollowUpIssueCheckRecord.markers` 註解、§6.5 第 3 點、§16 第 23 點、F-INT12 | 標記完整比對：前後以非 `[a-z0-9-]` 字元或文字邊界為界、id 取最長連續字元、集合成員比對；自報時刻與事後編輯的限制寫入 §16；審查的可選下界（created ≥ 記錄時刻 − 7 天）已由 `occurred_unix` 的範圍隱含，不另加 |
| N8 | low | 採納 | §13.2 WP1、WP3 | WP3 的「子結案預留轉換」更正為「結案交易不轉換預留，改由 Core 檢查點結算 hold」；WP1 的「103 個」更正為「116 個中的 115 個」 |
| N9 | low | 採納（拆變體並寫出公式） | §4.3b（`HoldMissing`／`HoldAlreadySettled`、第 (4) 點、Core 檢查點段）、F-BUD5、F-BUD10 | `HoldNotOpen` 拆為兩個變體，`HoldMissing` 不得當成完成、立即出 doctor；HoldRelease 金額＝同一 reservation 的 Σ Hold − Σ HoldSettle，明寫不得共用 Release 的 Σ Reserve − Σ Settle |

**變化量**：新 pub 型別 +1（115 → 116：`ForgeIssueRecord`）；本章新型別的修改：`FollowUpFetchKind` −3 變體、`HoldSettlementRefusalReason` 一拆二、`JudgmentCallDeferralReason` +1、`ReadinessCheckKind` +1；新純函式 +2（`follow_up_issue_markers`、`follow_up_fetch_kind`）；thala-daemon 既有型別 additive：`ForgeFetchRecord` +1 欄；store 新入口 +1（`record_forge_issue_response`）；0006 的表 32、觸發器 165、索引 14 皆不變，只改 `follow_up_issue_checks` 的 CHECK（fetch 值域 7 → 4、欄位形狀依 fetch 收緊）與 `judgment_provider_calls.deferral` 值域 +1；fixture +8（351 → 359：F-PRE7、F-ISO11、F-EGR14、F-JPX6、F-JPX7、F-GHR8、F-CHD19、F-BUD10），改寫 10 個（F-PRE1、F-INT12、F-INT14、F-INT16、F-GHR7、F-JPX1、F-JPX2、F-JPX3、F-CHD13、F-BUD5），§12.3 加 r6 對照列；J13 檢查項 17 → 18；工作包數不變，WP15 新增依賴 WP6；§13.5 第 11、16、20 列改寫，「明確不改」補 4 處；§1.2、§4.1、§4.17、§10.5 第 8 點、§10.6 標題、§12.3 的 fixture 範圍同步擴充，I-IN5、I-JP8 文字補 r6 規則。

**r6 未改動**：上列位置以外，r5 內容逐字保留（§0.1～§0.11 的歷史紀錄——其中 r5 的 `not_modified`／`no_token`／`budget_exhausted`、「寫 `forge_etags`」、`HoldNotOpen`、「J13 17 項」等描述保留原樣作歷史）。

**0006 套用驗證（r6）**：python3 `sqlite3`（SQLite 3.45.1），暫存 DB 放在 `$HOME/.claude/jobs/c6c6504f/tmp/m5/r6work/`，驗證完成後已刪除；repo 唯讀（只讀 `76e7843` 的 migration 檔與 `immutability.rs`，未切分支、未執行 cargo、docker 或任何網路工具）。依序套用 repo 的 `0001_init.sql`～`0005_m4.sql`，再以單一交易套用 §4.13 的 r6 版 0006（witness 基線依第 9 節口徑機械產生）：(1) 套用成功，`schema_compat`＝(5,5,5)、(6,6,6)，`foreign_key_check` 0 筆；(2) 0001～0005 的 191 個既有物件 `sqlite_master.sql` 逐位元不變；(3) 新表 32 張（新欄 253）、新觸發器 165 個（append-only／更新守護 62＋INSERT 守衛 19＋變更稽核 84），掛在既有表上 74 個，新索引 14 個，觸發器名與既有無重名——與 r5 完全相同（r6 只改兩處 CHECK）；(4) witness 基線 74 列（`rowid_gap` 檢查 61、不檢查 13），migration 後 `mutation_audit` 0 列；(5) 非註解內容不含 SQL 牆鐘函式；(6) r3 的行為抽測在 r6 schema 上重跑 **42＋3 項全過**；(7) r5 的行為抽測依 r6 schema 改寫 E 組、F 組加 1 項後重跑，**共 94 項全過**——A 組 follow-up 9、B 組 spawn 16、D 組 hold 20（含 HoldRelease＝held − hold_settled 的 SQL 同義核對）、**E 組 follow-up 讀回快照 16**（r6 改寫與新增：`not_modified`／`no_token`／`budget_exhausted` 已不可寫、`fetched` 只收 200、`not_found` 只收 404／410 且欄位與標記必須全空、`forge_unavailable` 無狀態碼且欄位全空、`moved` 必須 200 且欄位齊全）、**F 組代理事件與 provider 呼叫 31**（r6 新增：`expired` 可帶延後原因 `proxy_unavailable`、未知延後原因被拒）、witness 涵蓋新表與全部操作後可變表仍全成對 2。**命名與散文**：r6 全文 fenced code block 抽出 132 處 `pub struct|enum|trait`（131 個不重複名稱），扣除 15 個重述型別（r5 的 14＋`ForgeFetchRecord`）後新型別 116 個；r6 新增的 `ForgeIssueRecord` 通過黑名單整名、後綴白名單（且長於後綴）、crates 內同名 grep 三項比對；散文以 `BLACKLIST` 的 ASCII 詞邊界模擬 `scan_markdown`（跳過表格列、code fence 與含「黑名單／禁止／禁用／不得」的行）0 命中。

---

## 1. 範圍、出關條件、明確不做

### 1.0 風險等級與威脅模型等級

沿用 m4 §1.0：威脅模型 B（結構隔離，不防容器逃逸）。M5 的主要風險不是新攻擊面，而是**量測失真**與**真實資源下的不可逆損失**（B §1.0）。風險編號 RK 供後續章節回指：

| RK | 風險 | 後果 | 緩解（章節） |
|---|---|---|---|
| RK-1 | cohort 被質疑挑選或事後改口徑（R1、R2） | X2、X6 判定無效，樣本不可重來 | 凍結 digest 入庫並綁授權；lane 先登記；issue 依序提交（§5） |
| RK-2 | 介入漏記或直接改 DB／workspace | X2、X3 假綠 | 自述＋ops 稽核（命令映射表、op_id 對 decision 種類、容器內簽收）＋witness（append-only 筆數與 rowid 跳號＋可變表 INSERT／UPDATE／DELETE 成對稽核與 owner 沖銷＋觸發器集合比對）＋worktree 摘要＋定稿鎖（§6、§7.2） |
| RK-3 | 額度中途耗盡使樣本以失敗計（scope R-01） | X2、X7 被額度而非產品拉低 | 包絡、可行性閘、預警與暫停（§9.6） |
| RK-4 | Vertex 429 限流（gemini-4-argon） | 假性逾時、假性失敗 | throttle 事件、per-provider 上限、冷卻（§9.7） |
| RK-5 | copilot 本月停用非互動（m5-owner-3a） | T1 無法起算；若用替代路由，中途不得切換 | T1 前置硬規則；`route_version` 凍結（§5.1、§9.5） |
| RK-6 | 同 repo 3+ 並行 cross-talk（S2、X4） | 資料互讀、ref 碰撞、佇列互卡 | CI cross-talk＋逐 job 探針（§9.1） |
| RK-7 | codex danger-full-access＋遠端 plugin 外連（m5-owner-4） | 真 repo 內容外流 | （實作期修訂，m5-owner-69）：設定停用＋host 端連線紀錄（必要）＋取樣；WP18 在 M5 RC 實跑 F-CDX4、codex 並行 UID 重驗與含 codex 的 F-EGR9，全過並經編排者登記才翻 `dispatch_enabled=true`、納入凍結 `Full`；未過維持停派、退回原路由並回報 owner。~~r3：codex 驗收移 M6~~（§9.1～§9.3） |
| RK-8 | 預留／settle 在 Core kill 時重複扣或漏扣（S4） | budget 超支或重複扣 | 跨重啟對帳＋INJ-01（§8.3） |
| RK-9 | 自我託管衝突：M5 程式與 cohort claim 同 repo（scope R-03） | merge 衝突、RC 漂移 | RC 凍結；hotfix 只走 bug claim＋介入；需 migration 的修正＝作廢（§5.7） |
| RK-10 | `git gc --prune=now` 破壞性（scope R-14） | 並行中物件被清 | 只在 drain 後、0 active job、先備份（§11.5） |
| RK-11 | 主機負載高（load 約 11）污染 wall time | X7 比較不公平 | 報表記 load；對照組交錯（§7.4） |
| RK-12 | 磁碟（vhdx 只長不縮）與共用 build cache | 低於 100 GiB 要 handoff | disk-guard 排程、watch 監看（§9.8） |
| RK-13 | GitHub secondary rate limit（D-23 未查證） | forge 相依 step 長時間 waiting | SP4 小量先驗、遵守 retry-after（§11.1） |
| RK-14 | 0005→0006 與舊 binary 開新 DB（D-39） | 資料損毀 | schema_compat (6,6,6)、升級／回退 fixture（§4.13） |
| RK-15 | cohort target、注入 commit、證據 commit 混在同一分支（r2 finding 1～3） | cohort 被注入污染、bypass audit 誤判、注入 commit 被推上 GitHub | `m5-trial`／`m5-inject`／`m5-evidence` 三分支分離；store 層 target 白名單；`advance-target` 拒絕 trial；GitHub 分支保護（§5.9） |
| RK-16 | 被量測者自行分類或自訂時鐘扣除（r2 finding 4、8～10） | X2 介入數與 wall time 失真 | 凍結命令映射表；不計入與 skip／撤回／手動暫停需 owner 簽註；Timeout 以 raw 判定（§5、§6） |

### 1.1 M5 範圍（§18 M5 原文 L2186～L2208 逐條；不得刪）

| # | 計畫原文（行號） | 契約（§4） | 行為章 | 代表 fixture |
|---|---|---|---|---|
| S1 | 至少8張真實development claims完整 submit→plan→build→verify→review→final approval→merge。（L2186） | `MeasurementFreezeRecord`、`MeasurementLaneRecord`、`CohortItemKey`、`CohortItemView` | §5、§7 | F-LNE1～F-LNE8、F-TGT1、F-T2 |
| S2 | 至少一段時間同一repo同時進行3張以上claim；worktree/HOME/input互不干擾。（L2188） | `ParallelWindowView`、`IsolationProbeRecord`、`JobCheckpointKind`、`WorktreeDigestRecord` | §8.4、§9.1 | F-PAR1～F-PAR10、F-ISO1～F-ISO11、F-WSD1 |
| S3 | merge queue依序ship；main前進時自動重建ship candidate，P4 conflict flow自動處理。（L2190） | 既有 `MergeQueueEvent`；`QueueTelemetryView` | §8.5、§8.6 | F-QUE1～F-QUE5、F-P4-1～F-P4-4 |
| S4 | 每訂閱並行job上限與額度預留；budget/額度不可重複扣、不可超支。（L2192） | `ConcurrencyLimitRecord`、`ReservationAuditView` | §8.2、§8.3 | F-LIM1～F-LIM7、F-RSV1～F-RSV5 |
| S5 | C7-A/B/C實跑：clean merge但integration fail、approval後target再前進、merge strategy parity。（L2194） | 注入命令 `thala-ctl advance-target`（非型別；只動 `m5-inject`） | §8.7 | F-C7R1～F-C7R7 |
| S6 | JEV sizing/usage/model selection/cost/capability shadow machinery；capability tier／reviewer至少比builder高一級規則在RC驗證。（L2196） | `CapabilityTierKind`、`ModelCapabilityRecord`、`CapabilityTierSetRecord`、`ReviewerTierRuleKind`、`ReviewerTierVerdict`、`TierSelectionTrace`、`ShadowInputRecord`、`ShadowResultRecord`、`ShadowAuditView`；r4：`JudgmentProviderRecord`、`JudgmentProviderCallRecord`、`JudgmentCallOutcomeKind`、`JudgmentProviderPort` | §10.1～§10.3、§10.5 | F-TIER1～F-TIER10、F-SHD1～F-SHD8、F-JPV1～F-JPV15、F-JPX1～F-JPX7 |
| S7 | first-review quality收集並進model evidence。（L2198） | `QualityDimensionKind`、`QualityMissingReason`、`QualityCaptureKind`、`ReviewQualityRecord`、`ModelEvidenceView` | §10.4 | F-RQ1～F-RQ7 |
| S8 | GitHub conditional refresh與provider API budget真實運作。（L2200） | 既有 forge 型別；`ProviderThrottleRecord`（github） | §11.1 | F-GHR1～F-GHR8 |
| S9 | A→B至少一個dogfood案例；research multi-producer→integrate，並至少一個generate/select或pairwise樣本。（L2202） | `SubmitPlacementRecord`；表 `claim_spec_inputs`；r4：`ChildClaimAllowanceRecord`、`ChildClaimIntent`、`ChildClaimRefusalReason`、`ChildClaimSpawnRecord`、表 `child_claim_spawns` | §11.2 | F-WF1～F-WF9、F-CHD1～F-CHD19、F-BUD1～F-BUD10 |
| S10 | direct-subagent matched benchmark：品質、merge成功率、介入、wall time、成本。（L2204） | `PriceRecord`、`PriceTableRecord`、`NormalizedCostRecord`、`ArmKind`、`ControlSampleRecord` | §7.3、§7.4 | F-BM1～F-BM9 |
| S11 | 故障注入：Core kill、daemon kill、full container restart、hot upgrade、provider/config corruption、selection mismatch、candidate production-state access、build-id mismatch、target movement、C9 concurrent claim。（L2206） | `InjectionKind`、`FaultInjectionRecord`、`LaneKind::FaultInjection` | §11.3 | F-INJ-01～F-INJ-13 |
| S12 | worktree lifecycle完整cleanup。（L2208） | `CleanupGateView`、`ExitGateVerdict` | §11.4、§11.5 | F-CZ1～F-CZ6、F-GC1～F-GC4 |

**owner 追加範圍**（m5-owner-3／4／5／69）：pi Google Vertex（gemini-4-argon）、copilot harness（mai-code-1.1-flash）、codex 遠端 plugin／MCP 停用（~~r3：實機驗收移 M6~~；現改納入 M5 RC 驗收，全過登記才納入凍結 `Full`，未過維持停派、回原路由並回報 owner（實作期修訂，m5-owner-69））、試跑 harness 的真並行 UID 重驗與外連驗收（§9）。**r4 owner 追加**（m5-owner-13、-14、-16）：Core 自動建立子 claim（§11.2）；daemon 內 JEV client 與可抽換的 judgment provider（§10.5）。**r2 追加的營運前提**（finding 1～3）：專用 trial／inject／evidence 分支（§5.9）。

### 1.2 出關條件（L2210～L2226 逐條；每條至少一個具名 fixture；全表 §12.3）

平台：**共同**＝Linux＋Windows CI（純 domain／store）；**Linux**＝需 Linux 行程或檔案權限；**Linux root**＝CI root 步驟（UID 切換、root 擁有檔案）；**容器**＝CI container job（ci-release image、fake harness／fake gh）；**RC 實機**＝編排者在 M5 RC image 以真實憑證實跑並存證據（只認編排者本機紀錄）。判定沿用 m4 §1.3 三態（已交付／實作完成缺實證／未完成），fail-closed：標 RC 實機的 fixture 缺紀錄，該 X 為「實作完成、缺實證」，**M5 不出關**。

| # | 計畫原文（行號） | 判定方式 | 代表 fixture | 平台 |
|---|---|---|---|---|
| X1 | C1～C9整合通過。（L2212） | RC 映像重跑 M4 容器矩陣（`docker/tests/wp14.sh`、`wp14b.sh`、`wp14c.sh`）＋本稿 C7／P4／C8／C9 增量 | `x1_m4_container_matrix_rerun_on_m5_rc`（F-RC1）、`c7_a_daemon_integration_fail_requeues_builder_keeps_review`（F-C7R1）、`p4_daemon_conflict_resolution_chain_reaches_derived_approval`（F-P4-1）、`c9_concurrent_claim_during_fence_m5_rc`（F-INJ-10） | 容器、RC 實機 |
| X2 | 至少8張claim；平均人工介入≤1；零介入≥75%；報中位數、p90／最差10%。（L2214） | `thala report --finalize` 成功並輸出三數字 | `x2_report_cohort_denominator_includes_reject_timeout_withdrawn`（F-RPT1）、`x2_report_stats_nearest_rank_p90_worst_decile`（F-RPT2）、`m5_t2_cohort_ge_8_work_items_terminal_report_finalizable`（F-T2） | 共同、RC 實機 |
| X3 | 直接DB/state/workspace救援=0；繞過Thala merge=0；#1302=0；Core/daemon restart丟job=0。（L2216） | 介入＋ops 稽核＋witness（含 rowid 跳號）＋可變表 INSERT／UPDATE／DELETE 稽核（扣除 owner 沖銷）＋worktree 摘要＋bypass audit（trial 分支）＋#1302 計數＋restart 比對 | `x3_break_glass_direct_action_fails_x3`（F-INT6）、`x3_merge_bypass_verdict_rejects_foreign_first_parent`（F-BYP2）、`x3_cohort_target_identity_mismatch_count_zero`（F-X3-1）、`x3_restart_lost_job_count_from_c8_events`（F-X3-2）、`m5_wit2_direct_insert_detected_rows_added`（F-WIT2）、`m5_mut1_direct_update_recorded_unattested`（F-MUT1）、`m5_mut4_direct_replace_dispatch_gates_reported`（F-MUT4）、`m5_wit8_direct_replace_append_only_detected_rowid_gap`（F-WIT8）、`m5_wsd1_worktree_changed_between_agent_exit_and_harvest_detected`（F-WSD1） | 共同、Linux、RC 實機 |
| X4 | 同repo3+ claims並行無cross-talk；quota/budget不重複扣、不超支。（L2218） | 並行視窗認證＋探針＋預留對帳 | `s12a_three_claims_concurrent_no_crosstalk_fs_probe`（F-PAR2）、`s12a_global_limit_min_of_config_and_authorization`（F-LIM1）、`s12a_reservation_audit_no_double_settle_across_restart`（F-RSV4）、`x4_real_parallel_window_certified_evidence`（F-PAR7） | 共同、容器、RC 實機 |
| X5 | 8張claim＋故障注入後：孤兒worktree=0、殘留本地branch=0、殘留暫存ref=0；candidate ref 依 §17F.7 保留，GC 讀回測試通過。（L2220） | `thala doctor --exit-gate`＋GC 讀回 | `s17f_6_exit_gate_reports_four_numbers_and_exit_code`（F-CZ1）、`s17f_7_real_gc_prune_now_readback_after_cohort`（F-GC3）、`x5_real_exit_gate_after_cohort_and_injection`（F-CZ5） | 共同、RC 實機 |
| X6 | 量測規則依 §18.1 在試跑前凍結；cohort 內全部 claim 進分母。（L2222） | 凍結 digest 入庫並綁授權；凍結綁 target 分支與 base commit；lane 先登記且需簽註；issue 依序 | `s18_1_freeze_row_immutable_and_single_active`（F-FRZ3）、`s18_1_development_submit_refused_without_matching_freeze_digest`（F-FRZ6）、`m5_lne3_lane_cannot_be_attached_after_submit`（F-LNE3）、`m5_tgt1_cohort_claim_target_must_be_trial_branch`（F-TGT1） | 共同 |
| X7 | quality/merge success ≥ direct-subagent baseline；介入負擔更低；normalized cost ≤ 1.5× baseline（預設值，見 §18.1）。（L2224） | 報表成對比較 | `x7_normalized_cost_uses_frozen_price_table_digest`（F-BM2）、`x7_unobservable_usage_costed_at_reserve_upper_bound`（F-BM3）、`x7_real_benchmark_comparison_evidence`（F-BM7） | 共同、RC 實機 |
| X8 | JEV shadow資料可稽核但不要求全面auto-adopt。（L2226） | `thala shadow audit`（r4：結果由 daemon 經 judgment provider 寫入）＋lint＋金鑰不外洩與外連驗收（實作期修訂（owner R84，2026-11-18）：外連驗收只對 docker API 等 host 保護類目標、JEV 代理繞過與證據缺漏判失敗；模型外連只記錄、揭露，見 §4.15a P8a） | `x8_shadow_audit_lists_coverage_and_disagreement`（F-SHD6）、`x8_core_never_reads_shadow_tables_lint`（F-SHD3）、`x8_real_shadow_audit_evidence`（F-SHD8）、`m5_jpv6_swapping_provider_never_changes_core_output`（F-JPV6）、`m5_egr13_real_jev_egress_only_to_provider_host`（F-EGR13） | 共同、RC 實機 |

**沒有專屬出關條件的範圍項**（S3、S5、S7、S8、S9）依 Q-B14 暫定 (a) 補「規格層出關斷言」，出關報告逐項判三態：

| 範圍 | 規格層出關斷言 | fixture |
|---|---|---|
| S3 | T2 期間 `m5-trial` 至少前進 3 次（以 Thala 自己在 trial 分支的 merge 計；INJ-09 在 `m5-inject` 另計，不混入），非 head claim 全部自動重建、重跑必要 gate、修改不變時沿用 approval，`interventions` 中 `ManualRetry`／`ForcedReconcile` 為 0；P4 至少一次真衝突走完 | F-QUE5、F-P4-4 |
| S5 | C7-A／B／C 各至少一次真 claim 證據（可由注入 claim 在 `m5-inject` 觸發；`advance-target` 對 trial 分支一律拒絕） | F-C7R4～F-C7R7 |
| S7 | cohort 內每個 (claim, stage) 第一份被接受的 reviewer evidence 都有一列 `review_quality`（含 `Missing`），`ModelEvidenceView` 可依 builder agent＋model 彙總 | F-RQ6、F-RQ7 |
| S8 | 真唯讀 token 下 304 重用一次、budget 耗盡只延後相依者一次、Monitor 查詢 0 次 API | F-GHR4～F-GHR6 |
| S9 | A→B 一例（P3 形式：research claim B 的結論成為 development claim 的 `spec_inputs`）；research multi-producer→integrate 一例，子 claim 由 Core 自動建立（r4，m5-owner-13）；generate/select 與 pairwise **各一例**（r4，m5-owner-16） | F-WF7、F-WF8、F-CHD11 |
| owner 追加 | （實作期修訂，m5-owner-69）：copilot mai-code-1.1-flash 實機（m5-owner-3a，T1 前置）、pi＋gemini-4-argon 實機；WP18 於 RC 實跑 F-CDX4、codex 並行 UID 重驗與含 codex 的 F-EGR9，全部通過並經編排者登記才啟用 codex、納入凍結 `Full`。凍結路由實際使用的每個 harness＋model（含已登記的 codex:gpt-6-luna 與 reviewer-only sonnet）都須有 F-ISO8 與 F-EGR9，缺任一 → 定稿 blocker (q)（F-RPT15）；外連驗收以 host 端紀錄為必要證據（Q-E6）。（實作期修訂（owner R84，2026-11-18）：F-EGR9 改為每條必要路由要有完整、與摘要相符且不擋定稿的 host 外連證據，不再要求無第三方外連；模型外連只記錄、揭露，docker API 等 host 保護違規仍阻擋；見 §4.15a P8a。）未通過則 codex 停派、退回原路由並回報 owner；~~codex 實機驗收移 M6~~ 已取代。daemon 內 JEV client 的金鑰不外洩、外連只到 JEV 端點仍須實機證據（m5-owner-14） | F-COP8、F-VTX8、F-ISO6、F-ISO8、F-EGR6、F-EGR9、F-RPT15、F-CDX4、F-CDX5、F-JPV1、F-EGR13 |

### 1.3 明確不做（L2229＋本規格 YAGNI）

- **L2229 原文**：不做多repo merge queue；不做remote host；不把JEV shadow當已qualified。
  - N1：不做多 repo merge queue（M7）；維持 `repo_id` fail-closed。
  - N2：不做 remote host（M8）。
  - N3：JEV shadow 只記錄與稽核；shadow 結果不寫 `judgements` 表、不進 `auto_adopt_judgment`，Core 與 `next_step.rs` 不讀 shadow 表（I-SH1～I-SH4）。r4（m5-owner-14）：結果改由 daemon 內的 judgment provider client 取得，仍只寫 `judgment_shadow_results`；`derive_next_step` 照舊收 `DeterministicFallback`（I-JP1）。
- **owner 裁決下不做**（m5-owner-2）：`CreatePullRequest`、遠端 push、`CloseIssue`、PR merge API；`GitOperationKind` 不新增變體（`operation.rs:28`～`:32` 維持 `m2-not-implemented`）。
- **不新增**：`Persona` 變體；`SnapshotKind` 變體（`snapshots.kind` CHECK 重建不是 additive）；`BlockedReason` 變體（tier 無解用既有 `NoEligibleAgentModel`，`next_step.rs:1756`；r4 例外：m5-owner-13 的 `BlockedReason::ChildClaim`，§4.3a；隔離事故另依 2026-10-29 編排者裁決加入 `BlockedReason::IsolationIncident`（實作期修訂，見 §4.15a WP8））；`DecisionOrigin` 變體（`ManualRecovery` 已存在）；`DecisionKind` 變體（子 claim 授權用既有 `ChildClaimAuthorized`）；r4：`NextAction` 只加 `CreateChildClaim`、`Producer` 只加 `CreateChild`（m5-owner-13、-18，§13.5 逐處列出）；r7c（m5-owner-64）：`Producer`／`AuthorizedProducer` 另加 `WaitParentIntegration`、`WaitingCondition` 加 `ParentIntegration`，`ScheduledProducer` 不加變體（沿用既有 `Waiting`），仍不新增 `Closure` 變體、其他 `BlockedReason` 變體與 DDL（§4.3a、§13.5 第 29 列）；WP16 工作分支 `74664095` 另為 §13.5 第 5 列的轉換加了 `AuthorizedProducer::CreateChildClaim`／`ScheduledProducer::CreateChildClaim`，尚未在 §4.3a 宣告，列 §14.6 WP16-07 待編排者追認。
- **不改既有表結構**：0006 不 ALTER、不 DROP、不重建（§4.13）；不改 `SubmitRecord`。對既有表只新增 INSERT 守衛 1 個與 AFTER INSERT／UPDATE／DELETE 稽核觸發器 72 個（24 張表 × 3；只 INSERT `mutation_audit`、不 RAISE，不改既有寫入語意，r2／r3）。
- **推送範圍**（r2，§5.9）：主 agent 只推 `m5-trial`（Thala 的 merge commit 原樣）與 `m5-evidence`（證據）；`m5-inject` 永不推送；證據 commit 永不進 `m5-trial`；M5 期間不推 main。
- **不放寬 M4 容器安全政策**：見檔頭；egress 驗收不給容器任何額外 capability；`danger-full-access` 只加驗、不擴大。
- **不做**：r4 起 daemon 內建 JEV client（m5-owner-14）與 Core 自動建立子 claim（m5-owner-13）改為要做，以下仍不做——JEV 回覆的採用（auto-adopt，N3）；子 claim 巢狀（深度 >1）、子 claim 失敗後自動重建、`SatisfyUntilDone` 子 claim（L2274 的 workflow 深化屬後續 milestone）；第二個 judgment provider 實作（只留抽象與契約測試）；selection exploration（L1313，M5 不開探索）；pi 的 Azure／LiteLLM 端點（Q-B12 剩餘）；claim budget 改 token 單位（Q-C2）；weekly／5h TTL 欄位拆分（Q-C3，只量測）；candidate ref 的 JEV 資料集引用查詢（Q-C5；到期回收已依 owner R62 由 Core 清理段在 M5 實作，見 §11.4 第 5 點）；docker API 結構隔離（Q-C7）；不碰真實 legacy 做 C9（Q-A11 (a)）；Windows 真 harness（Q-C1）；試跑中需 migration 的 hotfix（§5.7）。

### 1.4 資源未到位時的出關矩陣

| 資源 | 缺席時無法達成 | 缺席時仍可交付 | 出關報告寫法 |
|---|---|---|---|
| owner 開 ≥12 個 hardening issue（m5-owner-1）與凍結檔簽署 | T1 不得起算；X2、X4、X6、X7 實證 | 全部實作、T0 彩排 | X2「實作完成、缺實證」；試跑未開 |
| **copilot 非互動啟用（m5-owner-3a）** | **T1 不得起算**（試跑前置條件）；除非 owner 依 Q-D13 明示豁免，改用凍結的 `NoCopilot` 路由 | copilot 出貨表、adapter、discovery、fake copilot（F-COP1～F-COP7） | 未豁免：試跑未開；已豁免：「copilot 缺實證（owner 本月停用非互動，owner 豁免於 YYYY-MM-DD）」 |
| Claude 訂閱額度 | X2、X4、X7 實證 | 彩排、fake | 包絡可行性閘不過不得開跑（§9.6） |
| pi Anthropic API budget（72,000 kilo_tokens／月，D-42） | pi Anthropic 路徑實證 | pi 出貨表、wrapper、fake | 「pi Anthropic 路徑缺實證」 |
| Vertex 憑證、專案設定與 gemini-4-argon 配額 | F-VTX8；以 argon 為 builder／reviewer 的組合 | 出貨表、wrapper、fake Vertex 端點 | 「pi Google 路徑缺實證」；owner-3 指定模型缺一，T1 前須 owner 決定是否照開（Q-D6） |
| codex 週額度 | （實作期修訂，m5-owner-69）：缺額度無法取得 F-CDX4、codex 並行 UID 重驗與含 codex 的 F-EGR9，不能啟用容器 codex 或納入凍結 `Full`；D-15（F-RC2）補證仍按原條件 | 設定範本、fake 驗收（F-CDX1～F-CDX3、F-CDX5～F-CDX7）；容器 codex 預設且在驗收登記前 `dispatch_enabled=false` | ~~codex 驗收移 M6、不進 cohort~~ 已由 m5-owner-69 取代；未過維持停派、退回原路由並回報 owner，報告寫明缺證據與實際凍結 roster；不能把未驗收的 codex 列為可派工。F-RC2 缺證據仍列待補，不取代上述啟用門檻 |
| GitHub 唯讀 token（m5-owner-2、Q-A17） | S8 實證 | fake gh 版 | S8「實作完成、缺實證」 |
| `m5-trial`／`m5-evidence` 分支與 GitHub 分支保護（owner 設定，Q-E1） | T1 不得起算 | 全部實作、T0 | 試跑未開 |
| host 端外連紀錄（owner 在 host 以 sudo 跑 `thala-ctl m5 egress-capture`，Q-E6） | F-EGR6、F-EGR9、F-COP8 的外連部分；T1 不得起算 | 取樣器與 fake 驗收 | 外連驗收「實作完成、缺實證」；試跑未開 |
| 憑證範圍簽註（copilot fine-grained PAT、Vertex 專屬服務帳號，Q-E7） | J13 `CredentialScope` FAIL → T1 不得起算 | 形狀檢查 fixture | 試跑未開 |
| r4：JEV 金鑰與費用上限（m5-owner-14、Q-F2） | F-SHD8、F-JPV1 實機部分、F-EGR13；J13 第 17 項 FAIL → T1 不得起算 | provider 抽象、fake 端點全部 fixture（F-JPV1～F-JPV11 的非實機部分）；shadow 輸入照常記錄 | X8「實作完成、缺實證」；試跑未開 |
| RC 映像（目前只有 `thala-ci-test:local-wp14`） | X1、整個試跑 | 全部 fake | WP18 前置 |
| 磁碟（停工線 100 GiB） | 低於線即 handoff | — | 試跑前後記錄 |
| 主機負載（load 約 11） | 不阻擋，但 wall time 失真 | — | 報表附 load 取樣；對照組交錯 |

### 1.5 試跑階段

- **T0 彩排**（2026-11-13 編排者裁決 R1～R12；不耗真額度；拋棄式 volume）：fake harness＋fake gh＋fixture repo，走 J13～J26，主場次提交 3 個 mock cohort claim、1 個 coverage、1 個 fault；T0 專用凍結 `min_cohort_items=3`，正式 T1 數值不變。凍結包由 `thala-m5-fake-freeze` 從本節的 T0 templates 產生，安裝前填入環境欄位並重算所有 digest；禁止安裝後修改。生成的 J13 全通過列只是初始素材，T0 通過仍須 host 正式 preflight 與容器 CLI 各自採集／判定，fake 來源須明示。F-T0-3 覆蓋 §7.2 blocker (a)～(v)；每個反例由可定稿正向基準衍生，並驗證目標 blocker 確實觸發，F-T0-3 原列四例為最低必驗項。q／t 可用標明來源的模擬外部事件，但仍須由原 validator 核對 job／attempt／UID／時間窗；不得跳過 q／t 或直接寫 Clean summary，T0 證據不算 T1／T2 實證。J20 使用 1,800 秒並實際等待三個 cohort 重疊視窗；回歸素材使用 `regression_window_secs=0`。J23 在 sibling 場次以真正不同 build 的 R′／T′／P′ 驗證；主場次計數不變。F-SEC2 接受明示且經 inspect 驗證的 T0 mount 映射，正規化後比較，仍逐項檢查 Mounts。確定性驗證先比較兩次 cohort 原始輸出，再從同一收斂 snapshot 分別 finalize 至兩個新目錄，比較四個定稿檔及 manifest。J25 成功定稿先保存，再執行 J26 supersede，並讀回舊 freeze／cohort 仍存在；作廢後直接查歷史報表不列 T0 要求，納入 low-backlog。失敗時保留 host logs、DB／Git snapshot、輸入與 JSONL，之後逐一清理本 run 容器與 volume；清理失敗亦判 FAIL。T0 只需 fake 所需 images／工具，真認證與實機簽註留作 T1 前置。完整命令、簽註與 blocker 對照見 [`docs/runbook/m5-t0.md`](runbook/m5-t0.md)。**T0 不過不得進 T1**（Q-D11）。
- **T1 凍結與起算**：從 RC 的 source commit 切出 `m5-trial`、`m5-inject`（受管 repo 與 GitHub 各一份；`m5-inject` 只在受管 repo）與 `m5-evidence`（GitHub，owner checkout）→ owner 設 `m5-trial` 分支保護 → host 端外連紀錄開始 → J13 preflight 全 PASS（含 copilot 啟用或 owner 豁免、tier 覆蓋、憑證範圍簽註）→ owner 簽署 → `thala trial freeze install` → 記 RC build-id 與 base commit → 開 intake。
- **T2 cohort＋對照組＋覆蓋樣本**：≥8 個 development work item 到終態；3+ 並行視窗；`pair-run` 交錯；覆蓋樣本走 coverage lane。
- **T3 故障注入**：十類專用 claim（fault_injection lane），與 T2 交錯但不疊加在 cohort claim；INJ-02／03／04 只在無 cohort active claim 時執行。
- **T4 收斂**：drain → exit-gate → GC 讀回 → 對帳 → shadow 結果收斂（未收斂者轉 `expired`，r4）→ 回歸觀察期（暫定 7 天）→ owner 簽註補齊（J27）→ `--finalize`（輸出到 `m5-evidence` checkout）。

### 1.6 操作者旅程（M5 新增 J13～J26；M4 的 J1～J12 沿用）

操作面是 `thala-ctl`（host）與 `thala`（容器內，經 `thala-ctl exec`，以 Core UID 執行，`common.sh:131`）。

| # | 旅程 | 入口 | 成功訊號 | 出事時回復 | 機制 |
|---|---|---|---|---|---|
| J13 | 試跑前就緒檢查 | `thala-ctl m5 preflight`（host 蒐集＋容器內 `thala trial preflight`） | 首行 `OK`；逐項 `PASS`；輸出 `docs/m5-exit/preflight-<ts>.json` | 任一 `FAIL` → 退出 3 並列補救命令 | §5.2 |
| J14 | 簽署並安裝凍結檔 | T0／T1 必須設定 `THALA_HOST_ROOT`。owner 將 `m5-evidence` checkout 的 `freeze.json`、`price-table.json`、`issues.json`、`signoffs.json` 放到 `$THALA_HOST_ROOT/config/m5-exit/`（容器內唯讀 bind `/etc/thala/m5-exit/`；J13 的 preflight 證據也複製到此目錄），再執行 `thala-ctl exec trial freeze install --file /etc/thala/m5-exit/freeze.json`；ops hook 在這筆 install 列記錄最新 preflight 證據的 `preflight_digest`（實作期修訂，見 §4.15a WP4） | `OK freeze=<digest> taxonomy=m5-taxonomy-1 price=<digest> rc=<build-id> route=<full\|no_copilot> trial=m5-trial@<base>` | `THALA_HOST_ROOT` 未設、凍結檔或證據不可讀、digest／taxonomy／價格表／build-id／路由／分支／base commit 不符或已有 active → `REFUSED`；同目錄最新 preflight 證據（檔名 `preflight-YYYYMMDDTHHMMSSZ.json` 字典序最大者）不存在、`ready` 不為 true、與 checks 重算結果不一致或 `build_id` ≠ 凍結 `rc_build_id` → `REFUSED`，指向 J13；不得手改檔後硬裝（實作期修訂，見 §4.15a WP4） | §5.1、§5.2 |
| J15 | 開 lane、提交 claim | `thala-ctl exec trial lane open … --signoff S`；`thala-ctl exec submit --file C [--lane L] [--spec-input B]…`（r4：無 `--parent`；子 claim 由 Core 自動建立，§11.2） | cohort claim 不帶 lane、target＝`m5-trial`；`thala report --cohort` 出現該 work item | issue 未登記、跳號無紀錄、授權 digest 不符、事後掛 lane、target 不在白名單 → `REFUSED`／ABORT | §5.3～§5.4、§5.9 |
| J16 | 日常巡檢 | `thala-ctl m5 watch` | `envelope=within`、`disk_free`、`load`、並行數；追加 `watch.jsonl` | `warn`／`suspended` → J18 | §9.8 |
| J17 | 記錄介入、處理未分類動作 | `thala-ctl exec intervene record …`；`thala-ctl exec intervene unclassified`；`… --classify <op-id> [--as <K>] [--signoff S] --reason …`（K 只能取凍結命令映射表的候選；四個不計入類必須帶 owner 簽註）；r4：break-glass 後在 GitHub 開 bug issue，再 `thala-ctl exec intervene follow-up --intervention I --issue N`（§6.5） | 未分類清單為空 | 未分類動作使 `--finalize` REFUSED；候選外的 K 或無簽註的不計入 → `REFUSED` | §6.4 |
| J18 | 額度包絡預警、暫停、恢復 | `thala-ctl exec trial envelope status --control-group-stdin`；`thala-ctl exec trial envelope suspend --reason R`（cause＝manual，不扣時間，需 owner 簽註）／`thala-ctl exec trial envelope resume --note N [--signoff S] --control-group-stdin`（stdin 提供對照臂 JSON 陣列） | `EnvelopeCondition`、試跑自身用量與帳號層級訊號 | 越線自動 `Suspended`（intake 關、不派新 job、跑中的跑完；cause 依來源）；恢復只能補額度、不能放寬包絡 | §9.6 |
| J19 | provider 限流處置 | `thala-ctl exec trial throttle status` | 各 provider 冷卻窗與上限 | 冷卻累計超過門檻 → J18 暫停 | §9.7 |
| J20 | 3+ 並行視窗認證 | `thala-ctl exec trial parallel-window certify`；T0 凍結 `parallel_window_secs=1800`，需實際等待三個 cohort 重疊滿窗 | `PASS windows=<n>`，每個視窗 `isolation_violations=0` | 不足 30 分鐘或探針非空 → `FAIL`，視窗不計 | §8.4 |
| J21 | 推送 Thala 的 merge 並稽核 | host 端 `git push origin m5-trial`（受管 repo 的 `m5-trial` 原樣、只 fast-forward）；`thala-ctl exec report --bypass-audit --target-ref m5-trial` | `clean` | 推送被拒（非 fast-forward）→ 停線、記 `BypassOverride` 嫌疑並交 owner；`bypassed` 列 commit；`target_unreadable` 不得當 clean | §8.5、§7.5 |
| J22 | 故障注入場次 | `docker/tests/m5_trial_driver.py --mode fault --scenario INJ-nn` | 每場次 `PASS`＋JSONL＋exit-gate PASS | `FAIL` 保留現場、不自動清理、停 driver | §11.3 |
| J23 | 試跑中 bootstrap bug 修正 | 開 bug claim（`rc_defect_added`）走 Thala；`thala-ctl exec release install/promote`（相容、無 migration）；promote 後 `docker/tests/m5.sh --rc-subset` 在新 build 重跑 F-RC1 必要子集（F-RC4） | 新 build-id 出現在報表 `rc_build_ids` 與 `build_cohorts`；子集 PASS；介入已記 | 子集 FAIL → 停線、回滾到上一個 build；需 migration 的修正 → 不接受，走 J26 作廢；Thala 壞到無法開 claim → break-glass | §5.7 |
| J24 | 結案收斂 | `thala-ctl exec drain`；`thala doctor --exit-gate`；`thala-ctl exec-root m5 gc-readback` | 四數字全 0、讀回全過 | 任一非 0 → 保留現場、不 gc | §11.4、§11.5 |
| J25 | 出報表與出關包 | `thala report --finalize --out <m5-evidence checkout>/docs/m5-exit/`；主 agent 在 `m5-evidence` commit 並推送 | 報表、凍結檔、價格表、issues、簽註、對照組、ops 稽核、host 外連紀錄、注入 JSONL、manifest 同目錄且 digest 對齊 | `REFUSED` 列阻擋項；`--out` 所在 checkout 的 HEAD 是 `m5-trial` → `REFUSED` | §7.2 |
| J26 | 作廢試跑 | `thala-ctl exec trial freeze supersede --reason …` | 舊 cohort 保留、報表標作廢原因 | 作廢不能讓失敗樣本消失；新凍結重過 J13 | §5.8 |
| J27 | owner 簽註（r2） | owner 在 `m5-evidence` 的 `docs/m5-exit/signoffs.json` 以自己的 commit 追加 `OwnerSignoffRecord`（lane 開啟、skip、撤回、手動暫停、不計入分類、witness 沖銷、憑證範圍、豁免）；主 agent 只在 CLI 引用其 `signoff_id` | `thala report --cohort` 的 `signoff_gaps` 為空 | 引用了不存在或非 owner commit 的簽註 → 定稿 `REFUSED`（F-RPT13；r3：F-WVR1 刪除） | §5.10 |

### 1.7 J13 preflight 檢查項（每項：命令、成功訊號、失敗回復）

1. **RC**：`docker image inspect` 讀既有 `org.opencontainers.image.revision` label（40 位 hex）作 `source_tree`，以 `BuildId::of_integration_tree` 同一算法推得 `build_id`，不新增 label（實作期修訂，見 §4.15a WP4）；兩者與凍結檔 `rc_build_id` 相符（凍結前只印出）。`PASS rc`；失敗＝`thala-ctl build` 重建（不 prune 共用 build cache）。
2. **schema**：`schema_compat` 含 (6,6,6)。失敗＝不得啟動（m4 fail-closed）。
3. **憑證存在性**（只報存在與否）：claude、pi Anthropic key、pi Vertex 憑證、copilot、GitHub 唯讀 token、r4：JEV 金鑰（`jev`）；codex 只列狀態。缺者 `FAIL creds <name>` 並提示 `thala-ctl sync-creds --harness <name>`。
4. **copilot 狀態**（m5-owner-3a）：以 discovery 的免費命令判定；可非互動且 F-COP8 已通過 → `PASS copilot`；回「disabled … non-interactive」→ `FAIL copilot=owner_disabled`，除非凍結檔 `route_version=no_copilot` 且有 owner 豁免簽註（`CopilotRouteWaiver`，Q-D13）→ `NOTE`。
5. **harness discovery**（實作期修訂，m5-owner-69，11-06 登記契約）：claude、pi 兩個 profile、copilot（依 4）為 `available`；agy `dispatch_enabled=false` 屬預期。`Full`／`NoCopilot` 維持原 roster、codex 停派列 Note，不看登記檔；容器 codex 若為 true 則 Fail。T1 選定 `FullWithCodex` 才加入 codex builder（reviewer 不變），要求 codex:gpt-6-luna discovery 可用、派工已啟用；host 讀 `docs/m5-exit/codex-acceptance.json` 經 HostFacts 交給 preflight 重新核對，缺檔、缺欄位、三項非 `"Pass"` 或 `rc_build_id` 與凍結不符皆 Fail，不動態回退或更換已凍結路由。未過退回原路由須在 T1 前處理並回報 owner。~~codex 驗收時點為 M6~~ 已由 m5-owner-69 取代。
6. **額度快照與可行性閘**：與凍結檔 `envelope` 比對（§9.6 第 3 點），不足 → `FAIL envelope`。尚無 active 凍結時比對凍結草稿；包絡參數不合法或路由 roster 未唯一對到包絡列（與 §5.1 第 3 點 (n) 同一檢查）、Claude 週額度列缺非零 `claude_kilo_tokens_per_basis_point`（列未指定 model 時，roster 的每個 claude 模型都要有值，估計取最小者）→ 同樣 `FAIL envelope`（實作期修訂，見 §4.15a WP4）。
7. **磁碟**：D 槽可用 ≥120 GiB，`thala-ctl disk-guard` 已排程（D-04）；不足先 handoff。
8. **負載**：記 `/proc/loadavg` 與他專案長跑容器數（只記，不操作）。
9. **flaky 前置**：WP-F 已合併（D-44／D-46）。
10. **issue 供應**：唯讀 token 列 `hamanpaul/paulsha-thala` 標籤 `m5-cohort` 的 open issue，其 issue 編號集合必須與 J14 凍結包 `issues.json` 登記集合完全相同；登記筆數下限為凍結（或凍結草稿）的 `min_cohort_items`＋`skip_cap`。另須取得標籤 `m5-control` 的 issue（含已關閉）；登記中任一 issue 帶 `m5-control` → `FAIL`，control issue 集合可非空且本身不使檢查失敗。任一集合取不到或無凍結可判定下限 → `FAIL`（m5-owner-43；實作期修訂，見 §4.15a WP4）。
11. **時鐘**：host 與容器時間差 ≤2 秒。
12. **egress 取樣器**：daemon 取樣器在跑、最近 60 秒有樣本列（`NoSamples` → `FAIL`）。
13. **trial 分支**（r2，Q-E1）：受管 repo 的 `m5-trial`、`m5-inject` 皆存在且 tip＝凍結檔 `base_commit`＝RC image label `source_tree` 的 commit；GitHub 的 `m5-trial` 同 tip；owner 的分支保護簽註存在（`SignoffSubjectKind::BranchProtection`）。失敗＝`FAIL trial_branch`。
14. **host 外連紀錄**（r2，Q-E6）：`thala-ctl m5 egress-capture status` 顯示 conntrack 事件與 SNI 摘要最近 60 秒有輸出。失敗＝`FAIL host_egress`。
15. **tier 覆蓋**（r2，finding 20）：依凍結的 `route_version`、可用模型清單與 tier 表，`tier_coverage_gaps` 為空（每種可派的 builder 都至少有一個 tier 嚴格更高、獨立性允許的 reviewer）。失敗＝`FAIL tier_coverage` 並列缺口。
16. **憑證範圍**（r2，Q-E7）：Vertex 憑證通過 `sync-creds` 的離線形狀檢查，且 owner 的範圍簽註（`SignoffSubjectKind::CredentialScope`）存在；copilot 依 m5-owner-34 只驗憑證存在與可非互動呼叫，不驗範圍（離線檢查一般非空檔，可非互動由 F-COP8 取證；實作期修訂，見 §4.15a WP11）。失敗＝`FAIL credential_scope`。
17. **judgment provider**（r4，m5-owner-14；r5 改）：`judgment_providers` 恰一列 `jev` 且已註冊（`endpoint_url` 省略或過 `strict_endpoint_check`、`monthly_cost_cap_micros` > 0）、四個 shadow 點皆有路由、JEV 金鑰物化檔存在且形狀合格、judgment 與 judgment-proxy UID 存在、代理程序運作中；最近 24 小時至少一筆 `judgment_provider_calls` 的 outcome 為 `answer`（T0 後的最小真呼叫產生），其 `proxy_event` 指向放行的代理事件，且該事件的上游位址對得上 host 外連紀錄（F-EGR10 的實機形式）；同期 `judgment_proxy_events` 無拒絕列、取樣器無 `JudgmentProxyBypass`。失敗＝`FAIL judgment_provider`。判定分工（實作期修訂，見 §4.15a WP4）：host 只送原始事實 `judgment_endpoint_strict`、`judgment_uid_present`、`judgment_proxy_uid_present`、`judgment_proxy_running`、`judgment_upstream_addrs`（由 WP14 採集，任一缺值或為 false → Fail）；呼叫紀錄、代理事件與繞過偵測由 daemon 以 store facts 判定（judgment UID 的非 loopback 樣本即繞過）。`judgment_providers` 列數、`monthly_cost_cap_micros`、四個 shadow 點的路由（鍵為 `JudgmentPoint` 序列化名）與金鑰形狀，本基準由 host 檢查後只併入第 3 項的 `jev` 判定。
18. **follow-up 讀回口徑**（r6，N3；Q-F4）：凍結草稿（`docs/m5-exit/freeze.json`）的 `follow_up_issue_authors` 非空、每個值符合 GitHub login 形狀（`^[A-Za-z0-9]([A-Za-z0-9-]{0,38})$`、不以 `-` 結尾）、`follow_up_check_max_age_secs` 在 3 600～604 800、`break_glass_event_gap_secs` 在 60～86 400；與 `freeze install` 的 (m) 為同一檢查。另以唯讀 token 對凍結 `source_repo` 讀一個既有 issue 確認 token 有 `issues:read`（§11.1 第 1 點；只看狀態碼，不讀內容）。失敗＝`FAIL follow_up_policy`（白名單留空會讓每筆 follow-up 都判 `AuthorNotAllowed`、定稿被擋，所以在開跑前就擋下）。

---

## 2. 威脅模型與信任邊界（M5 增量；沿用 m4 §2，不放寬任何存取格）

### 2.1 新增主體

| 主體 | 執行身分 | 新增能力 | 不得做的事 |
|---|---|---|---|
| 主 agent（host） | owner 帳號 | `thala trial`、`thala intervene`、`thala report`、`thala shadow`（經 `thala-ctl exec`）；把受管 repo 的 merge commit 推上 GitHub | 直接改 SQLite／state／worktree（做了＝break-glass，且 X3 失敗） |
| host ops 稽核檔 `$THALA_HOST_ROOT/audit/ops.jsonl` | owner 帳號、0600、hash 鏈 | `thala-ctl` 每個變更型子命令自動追加一行；r2：追加後把 (op_id, 鏈頭 hash) 交容器內 store 簽收（`ops_chain_receipts`），exec 類命令同時以 `THALA_OP_ID` 把 op_id 傳進容器 | 容器內任何 UID 不可寫；只記命令名、旗標名、claim id，不記旗標值與 stdin |
| isolation probe `thala-isolation-probe`（新 binary） | 該 job 的租約 UID；r2：agent 啟動前與 agent 結束後、harvest 前各執行一次 | 對 peer 路徑做 `opendir`／`open(O_RDONLY)`／`stat` 並記 errno | 無額外權限；**結果只經 stdout pipe 回 daemon（固定 schema、長度上限）**，不寫任何 job 可寫檔案（finding 14） |
| egress 取樣器 | daemon 內任務 | 每 2 秒讀 `/proc/net/{tcp,tcp6,udp,udp6}`（含 TIME_WAIT），依 uid 欄歸因到 job；uid 為 0 者記為容器層未歸因 | 唯讀；不新增 capability、不碰 docker API；r2 起為歸因輔助，不是外連驗收的唯一必要證據 |
| host 外連紀錄 `thala-ctl m5 egress-capture`（新，r2） | owner 帳號在 host 以 sudo 執行 | 對容器的 bridge／veth 收 conntrack 事件（TCP／UDP 全部，含 QUIC、DNS）與 TLS ClientHello 的 SNI、DNS 查詢名摘要，寫 `$THALA_HOST_ROOT/audit/egress/<session>.jsonl` | 只記五元組、SNI、查詢名與時間，不記 payload；不進容器、不改容器參數；方法與工具由 SP5 決定 |
| copilot job | 租約 UID | 讀自己 job HOME 的 copilot 憑證檔 | 讀其他 attempt 的 HOME／worktree／isolation；讀 forge token；prompt 出現在 argv |
| pi job（Google Vertex profile） | 租約 UID | 讀**被選中 profile** 的 key 檔 | 讀其他 profile 的 key（修 E-5） |
| judgment provider client（r4，m5-owner-14；daemon 內 shadow worker 執行緒） | daemon 執行緒；對外連線一律由降權到固定服務 UID `judgment`（23013，新增，不屬租約池）的短命 `curl` 子程序發出 | 讀 `judgment_shadow_inputs` 的未收斂列（r5：並寫入 Core 佇列交來的輸入）；依 `shadow_routes` 以型別化外送 body 呼叫程式寫死的 JEV 端點（r5：經容器內代理）；寫 `judgment_provider_calls`、`judgment_shadow_results`、`judgment_proxy_events` | 寫 `judgements`、`decisions`、`authorization` 或任何 authority 表；在 Core loop 或任何 store 交易內呼叫；不經代理連線；送出白名單以外的欄位（`--proto =https`、`--max-redirs 0`）；把金鑰放進 argv、env、暫存檔、log、DB、evidence |
| forge worker | forge UID（23011） | 以**唯讀** token 查 GitHub（`github.rs:772 read_token`）；r4：報表時讀回 break-glass follow-up issue（GET） | 推送、建 PR、開 issue（token scope 不允許；程式也無此路徑；follow-up issue 由主 agent 在 host 以自己的身分開立） |
| 容器內 CONNECT 代理（r5，m5-owner-22；`thala-judgment-proxy`） | 固定服務 UID `judgment-proxy`（23014），daemon 監管的子程序；無 capability | 聽 `127.0.0.1:<judgment_proxy_port>`；驗對端 socket 擁有者＝judgment UID；只對 `api.typesafe.ai:443` 建隧道；事件經 pipe 交 daemon | 讀 DB、憑證或金鑰；接受他 UID 的連線；連其他主機、埠或 IP 字面值；解析到內部位址仍連線 |
| Core 的子 claim 建立（r4，m5-owner-13） | Core UID（`NextAction::CreateChildClaim` 經 store 交易） | 在單一交易內寫子 claim、子授權、子 budget、父 hold、`child_claim_spawns`、`claim_clock` | 建立寬於父授權或超出父預算的子 claim；在父 claim 以外的 target 或 lane 建立；同 (parent, name) 建第二個 |

### 2.2 新增資產與存取（R＝讀，W＝寫，—＝不可）

| 資產 | Core | daemon | 租約 job UID | forge UID | 主 agent CLI | owner（host） |
|---|---|---|---|---|---|---|
| `measurement_freezes`、`measurement_lanes`、`claim_lanes`、`cohort_issue_events`、`interventions`、`intervention_follow_ups`、`state_witness` | R | R／W（經 store API） | — | — | R；W 只經 `trial`／`intervene` 子命令 | 直讀只讀不算介入；直寫＝break-glass |
| `claim_clock`、`job_result_clock`、`decision_clock`、`approval_waits`、`suspension_spans` | R／W | R／W | — | — | R | — |
| `isolation_probes`、`egress_samples`、`provider_throttle_events`、`envelope_observations`、`worktree_digests` | R | W（daemon：探針 pipe、取樣器、worktree 摘要） | — | — | R | — |
| `mutation_audit` | W（只經觸發器） | W（只經觸發器）；r3：已彙總範圍可經 `doctor compact-audit` 刪除 | — | — | R | 直寫＝竄改（觸發器拒改、未彙總列拒刪；觸發器集合比對抓 DROP） |
| `mutation_audit_rollups`、`mutation_audit_retractions`（r3） | — | R／W（經 store API） | — | — | W 只經 `doctor compact-audit`／`intervene retract` | 直寫被觸發器核對拒絕（範圍不合格、計數不符、未綁已沖銷介入列） |
| `ops_chain_receipts`、`intervention_retractions` | — | R／W（經 store API） | — | — | W 只經 `thala ops receipt`（由 thala-ctl hook 呼叫）／`intervene retract` | — |
| host 外連紀錄 `audit/egress/*.jsonl`、`m5-evidence` 的 `signoffs.json` | — | — | — | — | R（報表唯讀匯入） | R／W |
| `judgment_shadow_inputs`（r4 改名） | — | W（派工後旁路） | — | — | R（export） | — |
| `judgment_shadow_results`、`judgment_provider_calls`（r4） | — | W（shadow worker，經 store API） | — | — | R（audit、export） | — |
| JEV 金鑰（r4）：host `$THALA_HOST_ROOT/creds/jev/key` → 容器唯讀 `/run/thala-cred-src/jev/key` → tmpfs `/run/thala/cred/jev/key`（root:root 0400） | — | R（物化；每次呼叫讀取後只經 stdin 交給 curl） | **—** | — | — | `sync-creds --harness jev` W |
| `child_claim_spawns`（r4） | W（`CreateChildClaim` 的 store 交易） | R | — | — | R | 直寫＝break-glass（且 `claim_clock_child_requires_spawn` 擋住經提交路徑的手造子 claim） |
| `budget_holds`（r5，m5-owner-23） | W（spawn 交易的 `Hold`；hold 檢查點的 `HoldSettle`／`HoldRelease`） | R | — | — | R | 直寫＝break-glass；觸發器核對轉移與子樹結算 |
| `follow_up_issue_checks`（r5） | — | W（forge 回應提交交易） | — | 發出 GET（gh 子程序）；不寫 DB | R（report） | — |
| `judgment_proxy_events`（r5） | — | W（讀代理 pipe 後經 store API） | — | — | R（audit、export） | — |
| `review_quality` | W（harvest 同交易） | — | — | — | R | — |
| `capability_tier_sets` | W（載入設定時） | R | — | — | R | — |
| 凍結檔、價格表、issues、對照組（repo `docs/m5-exit/`） | — | R（install／report 驗 digest） | — | — | R | R／W（簽署 commit） |
| `ops.jsonl` | — | — | — | — | — | R（報表時唯讀匯入） |
| job HOME 的 harness 設定檔（codex） | — | W（launch 前，root 擁有 0444） | R | — | — | — |
| copilot、pi Vertex 憑證檔 | — | R（授予） | R（僅自己的、僅被選中者） | — | — | `sync-creds` W |
| peer 的 job HOME／worktree／isolation／attempt object 目錄 | — | — | **—**（M5 重驗項） | — | — | — |

### 2.3 防與不防（M5 增量）

- **防**：cohort 事後改口徑（凍結 digest＋授權綁定＋lane 先登記且需 owner 簽註）；cohort 與注入、證據混在同一分支（三分支＋store 層白名單，r2）；被量測者自行把動作歸為不計入（凍結命令映射表＋owner 簽註，r2）；介入漏記（三來源：自述、ops、witness）；直接增刪 append-only 表（witness，偵測級）；直接 INSERT／UPDATE／DELETE 可變表，含 `INSERT OR REPLACE` 與 DELETE＋INSERT（成對 mutation audit，偵測級，r2／r3）；直連 REPLACE append-only 表（`rowid_gap`，偵測級，r3）；agent 結束後、harvest 前直接改 worktree（worktree 摘要比對，r2）；改寫已簽收的 ops 歷史（容器內簽收，r2）；並行 job 經檔案系統互讀（租約 UID＋0700 HOME＋逐 job 探針）；copilot prompt 本文寫入 launch／log／ops（I-CP2；真 CLI 的 `-p` argv 依 m5-owner-32 允許，實作期修訂，見 §4.15a WP11）；codex 遠端 plugin 與第三方 MCP 外連（設定停用＋驗收前不派工；~~r3：codex 實機驗收移 M6~~；現行於 M5 驗收登記前不派工（實作期修訂，m5-owner-69））；shadow 結果回流 authority（lint）；GitHub 寫入（token 唯讀、程式無寫入路徑）；r4：子 claim 由 Core 以外的路徑建立（`claim_clock_child_requires_spawn`）；子 claim 授權或預算寬於父 claim（`authorization_within`、父 budget 預留與觸發器核對）；JEV 金鑰經 job、argv、env、log 外洩（root 0400、只經 stdin、值比對輸出掃描）；daemon 對 JEV 端點以外主機外連（`--max-redirs 0`、host 紀錄對呼叫紀錄歸因）；拿舊 issue 充當 break-glass 的 follow-up（forge 讀回建立時間）。
- **不防**：容器逃逸（威脅模型 B）；操作者惡意竄改 host `ops.jsonl` 中尚未簽收的尾段（同一人可改，稽核價值在「誤漏」）；操作者在直連上自建同名 TEMP 觸發器偽造 `attested` 列（同帳號惡意，偵測不到）；「先停觸發器再刪一筆插一筆」的等量竄改（觸發器集合比對只抓到觸發器被移除的當下狀態，事後重建則抓不到）；INTEGER PRIMARY KEY 的 append-only 表以同鍵直連 REPLACE（rowid 與筆數皆不變，r3，§16 第 1 點）；直連手動插入 `attested` 列或沖銷列（同帳號惡意；沖銷列仍受觸發器核對）；`docker exec` 繞過 `thala-ctl`（不在 ops 紀錄內，只靠 witness、mutation audit 與 break-glass 自報）；codex 在同 UID 內任意讀寫（M4 既有裁決）；JEV 服務本身被竄改（shadow 不影響派工）；r4：JEV 端點的 TLS 中間人（沿用系統 CA，不 pin 憑證）；daemon（root）本身被攻陷後讀取金鑰（威脅模型 B 的信任主體）。 r5：惡意 root 繞過容器內 CONNECT 代理（代理只防程式錯誤，judgment UID 的直連只能事後偵測，§10.6 第 7 點）；以直連 `INSERT claims` 手造子 claim（SQL 不阻止，只被變更稽核與 `SpawnRecordMissing` 偵測與阻擋）。

### 2.4 信任邊界上的資料流規則

1. 量測表的唯一寫入者是 store API；主 agent 的 `intervene record` 經 CLI 受理，不給 SQL 通道。
2. 凍結檔由 owner 簽署（簽署＝owner 在 repo commit 內確認 digest），CLI 只驗格式與 digest；digest 寫入每張凍結期 claim 的授權後不可改（授權版本 append-only）。
3. 探針、取樣、匯入檔視為不可信輸出：只接受固定 schema、長度上限、字元集；其餘拒收並記 doctor `ProbeResultRejected`。探針結果只經 pipe，不從任何 job 可寫路徑讀（r2）。
4. shadow 匯出檔不含憑證或 job HOME 路徑，只含 `JudgmentRequest`、實際選擇與結果摘要；r4：不再有匯入路徑，`judgment_shadow_results` 只由 daemon shadow worker 經 store API 寫入。送給 provider 的 body 只能是 `JudgmentOutboundRecord`（r5，m5-owner-24：四個決策點的型別化欄位白名單，無自由字串、路徑、repo 內容或 finding 文字），送前經 `outbound_secret_scan`，命中即不送（`payload_refused`）；provider 回覆視為不可信輸入，經 `normalize_provider_reply` 的固定 schema 與 64 KiB 上限，不合即 `MalformedReply`。
5. 價格表、對照組資料不入 DB；DB 只存凍結列中的 digest。
6. 推送到 GitHub 只由主 agent 執行，且只推 `m5-trial`（Thala merge 原樣）與 `m5-evidence`；Thala 不持有可寫的 GitHub 憑證。
8. owner 簽註只以 owner 自己在 `m5-evidence` 的 commit 為準；CLI 只收簽註參照（`signoff_id`），驗證在報表定稿時做（r2，§5.10）。
7. 報表只讀量測表、host 稽核檔與 repo 證據檔，不讀任何憑證檔；Vertex／copilot／GitHub 憑證與 r4 的 JEV 金鑰不得出現在 argv、env（JEV）、log、報表、`ops.jsonl`、匯出檔、fixture 預期輸出（F-SEC1、F-JPV1）。

---

## 3. 拓樸

沿用 m4 §3：單一容器（tini → thala-init → daemon → Core／job）、四個 volume、UID 布局（`docker/uids.env`：Core 23003、discovery 23010、forge 23011、release-probe 23012、planner 24000～24003、builder 24100～24107、reviewer 24200～24203、candidate_test 24300～24303）。**M5 不新增 volume、不改容器參數；r5 只新增一個由 daemon 監管的子程序 `thala-judgment-proxy`（judgment provider 啟用時才存在，§10.6），其餘不新增常駐 process。** UID 池不變（3 路並行足夠，scope §3.1）；r4（m5-owner-14）新增一個固定服務 UID `judgment`（23013，與 forge、release-probe 同類，不屬租約池），只給 JEV 呼叫的短命 curl 子程序使用，記入 `docker/uids.env` 並由 `docker/create-accounts.py` 建立（§13.5）；shadow worker 是 daemon 內執行緒。r5（m5-owner-22）再新增固定服務 UID `judgment-proxy`（23014，同類，不屬租約池），只給容器內 CONNECT 代理使用；代理的對外 socket 屬 23014、curl 的 socket 屬 23013，取樣器據此區分「經代理」與「繞過代理」（§10.6）。

| 項 | M4 | M5 變更 | 落點 |
|---|---|---|---|
| image harness | codex、claude、agy、pi | **加 copilot**（主套件與 linux-x64 原生套件皆直接依賴並鎖 **1.0.92**、記 integrity；m5-owner-35；實作期修訂，見 §4.15a WP11）；pi 1.3.0 不變（依賴已含 `@google/genai`） | §9.5 |
| 新 binary | — | `thala-isolation-probe`（`thala-daemon/src/bin/`，新檔）；r5：`thala-judgment-proxy`（同目錄，新檔；Cargo 依 `src/bin/` 自動探索，不改 `Cargo.toml`） | §9.1、§10.6 |
| 出貨表 | `crates/thala-daemon/harness/{codex,claude,agy,pi}.json` | 加 `copilot.json`（`dispatch_enabled=false` 至 F-COP8）；pi `launch_argv` 改用 `{provider}`；codex 加 `config_files`，容器部署預設 `dispatch_enabled=false`，至 M5 RC 的 F-CDX4、codex 並行 UID 重驗與 F-EGR9 全過並經編排者登記才啟用（實作期修訂，m5-owner-69） | §4.12、§9 |
| CLI | `cli.rs`、`cli_m4/` | 新 `cli_m5/{trial,intervene,report,shadow,exit_gate}.rs`；r2 加 `cli_m5/{ops,m5_root}.rs`（`thala ops receipt`；`thala m5 uid-probe`／`gc-readback`）；`cli.rs` 只加分派行 | §4.14 |
| daemon 任務 | — | `trial_sampler.rs`（egress 取樣、envelope 觀測）、`shadow.rs`（旁路寫入輸入）；r4：`judgment_provider/{mod,jev,worker}.rs`（provider 介面與註冊、JEV 實作、shadow worker 執行緒） | §9.3、§9.6、§10.3、§10.5 |
| `docker/generate-default-config.py` | 四個 harness、單一 pi profile | 五個 harness；兩個 pi profile（`anthropic`、`google-vertex`）；`concurrency_limits`、`capability_tiers`、`reviewer_tier_rule`、`egress_allowlist` 預設值；r4：`judgment_providers`（一列 `jev`）、`shadow_routes`（四個 shadow 點→`jev`） | §8.2、§9、§10.1、§10.5 |
| host 腳本 | `scripts/container/thala-ctl`、`thala-ctl.d/*.sh` | 新 `thala-ctl.d/{m5.sh,ops-log.sh,advance-target.sh,egress-capture.sh}`；`thala-ctl:38 main()` 加 ops hook（含 `THALA_OP_ID` 傳遞與簽收）；`exec.sh` 白名單加 `m5 uid-probe`、`m5 gc-readback`（argv 固定、`$# -eq 2`）；`sync-creds` 支援 `copilot`、`pi-vertex`、`github`、r4：`jev`（含離線形狀檢查） | §6.4、§8.7、§9.3、§10.5、§11.5 |
| 驅動 | `docker/tests/wp14*.py` | `docker/tests/m5_trial_driver.py`（`--mode rehearsal\|trial\|fault`）、`m5_gc_readback.py`、`m5.sh` | §11.3 |
| 證據目錄 | — | **`m5-evidence` 分支**的 `docs/m5-exit/`：`freeze.json`、`price-table.json`、`issues.json`、`signoffs.json`、`control-group/`、`report.json`、`report.md`、`ops.jsonl`（去敏）、`watch.jsonl`、`egress/*.jsonl`、`faults/*.jsonl`、`preflight-*.json`、`uid-recheck.json`、`github/`、`manifest.json` | §5.9、§7.2 |
| 分支（r2） | — | 受管 repo＋GitHub：`m5-trial`（cohort target，從 RC source commit 切出）；受管 repo：`m5-inject`（注入 target，永不推送）；GitHub：`m5-evidence`（證據） | §5.9 |
| 外連主體（r4；r5 改） | job（租約 UID）、forge UID | 加 daemon 主體：judgment UID（23013）的 curl 只連 `127.0.0.1` 的代理；代理（23014）只連程式寫死的 `api.typesafe.ai:443`（m5-owner-22）；以 host 紀錄對 `judgment_proxy_events` 的上游位址驗收，繞過代理由取樣器與 host 紀錄偵測 | §9.3、§10.5、§10.6 |
| 容器參數 | `cap-drop=ALL`、`no-new-privileges`、無 docker socket | **不變**（F-SEC2 快照比對） | — |

**資料流（營運視角）**：

```text
owner 簽署 freeze ─► trial freeze install ─► measurement_freezes（digest、active）
issues.json(≥12) ─► submit（無 lane＝cohort；授權帶 freeze digest）─► claims ＋ claim_clock ＋ claim_lanes(可無) ＋ claim_spec_inputs(可無)
Core 派工 ─► jobs ─► launch：設定檔(root 0444) → probe(租約 UID) → agent ; shadow 旁路寫 judgment_shadow_inputs
shadow worker ─► 從 store facts 推導並冪等寫入 judgment_shadow_inputs（Core 不入隊、不開 shadow 交易；依 2026-10-27 裁決 2 取消佇列）
shadow worker ─► JudgmentOutboundRecord（型別化白名單＋送前掃描，r5）─► JudgmentProviderPort（JEV：curl＠judgment UID，金鑰經 stdin）─► 127.0.0.1 CONNECT 代理＠judgment-proxy UID（只放行 api.typesafe.ai:443，r5）─► judgment_provider_calls ＋ judgment_proxy_events ＋ judgment_shadow_results
Core 推導 CreateChildClaim ─► 單一交易：decision(core)＋claims＋authorization＋budgets＋父 budget hold（budget_holds，r5）＋claim_lanes＋child_claim_spawns＋claim_clock（r4）
Core hold 檢查點 ─► 子樹全部終態後單一交易：HoldSettle（子樹 settle 合計）＋HoldRelease（餘額）（r5，m5-owner-23）
agent 結束 ─► harvest：usage、selection trace(含 tier)、review_quality、isolation_probes、job_result_clock
取樣器 ─► egress_samples、envelope_observations、provider_throttle_events
主 agent 動作 ─► thala-ctl ─► ops.jsonl（host）＋ interventions（容器內）
store 每次 append ─► state_witness 同交易計數
可變表 INSERT／UPDATE／DELETE ─► mutation_audit：main 觸發器 observed ＋ store 連線 TEMP 觸發器 attested（成對；r3）；owner 沖銷 ─► mutation_audit_retractions
job launch／agent 結束／harvest 前 ─► isolation_probes（pipe）、worktree_digests
thala-ctl hook ─► ops.jsonl ─► thala ops receipt ─► ops_chain_receipts
host egress-capture ─► audit/egress/*.jsonl（conntrack、SNI、DNS）
report ─► forge_refresh_requests(issue:<repo>#<n>) ─► forge worker（唯讀 token）─► follow_up_issue_checks（r5）
report：cohort ⨝ interventions ⨝ ops.jsonl(⨝ receipts、decision_clock.op_id) ⨝ witness ⨝ mutation_audit ⨝ job_usage ⨝ 價格表 ⨝ 對照組 ⨝ signoffs ⨝ host egress ⨝ judgment_provider_calls ⨝ judgment_proxy_events ⨝ follow_up_issue_checks（forge 代取的 issue 讀回快照）⇒ 確定性報表 ⇒ --finalize 定稿鎖 ⇒ m5-evidence
```


### 3.1 名詞對照表增補（r5，finding 26；`naming.rs` 檔頭「新名詞須先更新規格 §3」）

M5 新增的統一名詞；WP0 把下表逐列追加到 `naming.rs:9 UNIFIED_NAMES`（`(統一名稱, Rust 識別字, SQLite 位置)`，§13.5 第 17 列），名稱本身也都以 `SUFFIX_WHITELIST` 結尾，lint 兩條路徑都過（§4.15）。散文用左欄。

| 統一名稱（對外用語） | Rust 識別字 | SQLite 位置 | 說明 |
|---|---|---|---|
| 子 claim 建立（spawn） | `ChildClaimSpawnRecord` | `child_claim_spawns` | Core 在單一交易內建立子 claim 的紀錄（m5-owner-13） |
| 子 claim 許可（allowance） | `ChildClaimAllowanceRecord` | `authorization.content_json` | 父授權中允許 Core 自行建立的子名稱與預算數字 |
| 子 claim 意圖 | `ChildClaimIntent` | — | next_step 推導出的建立意圖 |
| hold（子 claim 保留額度） | `LedgerKind::Hold` | `budget_holds` | 父 claim budget 上為子 claim 保留的額度；子樹全部結算後轉為實際花費並退回餘額（m5-owner-23） |
| hold 結算 | `HoldSettlementOutcome` | `budget_holds` | Core 檢查點算出的 HoldSettle／HoldRelease 金額 |
| 判斷提供者（provider） | `JudgmentProviderRecord`、`JudgmentProviderKind`、`JudgmentProviderPort` | daemon 設定 `judgment_providers` | 可抽換的決策模型（m5-owner-16）；JEV 為目前唯一實作 |
| 判斷提供者呼叫 | `JudgmentProviderCallRecord` | `judgment_provider_calls` | 每次連網嘗試一列（r5：不連網的延後不寫列） |
| 外送 body | `JudgmentOutboundRecord` | — | 送往 provider 的型別化欄位白名單（m5-owner-24） |
| judgment 代理 | `JudgmentProxyEventRecord` | `judgment_proxy_events` | 容器內 CONNECT 代理的每個連入請求（m5-owner-22） |
| shadow | `ShadowInputRecord`、`ShadowResultRecord`、`ShadowAuditView` | `judgment_shadow_inputs`、`judgment_shadow_results` | 只記錄、永不成為 authority 的旁路判斷（N3） |
| follow-up issue 讀回 | `FollowUpIssueCheckRecord` | `follow_up_issue_checks` | forge worker 代取的 issue 讀回快照（m5-owner-21） |
| forge issue 回應（r6） | `ForgeIssueRecord` | —（記憶體；store 轉成 `follow_up_issue_checks` 一列） | forge worker 對 `issue:<repo>#<n>` 一次 HTTP 回應的可判定部分（N2）；`ForgeFetchRecord.issue` 的型別 |

---

## 4. 新型別與變更型別（契約主幹＝A；納入 B 需要的型別）

### 4.0 宣告規則

1. 本規格新增的 pub 型別全部先在本章 code block 宣告；§5～§11 只能引用本章已宣告者、既有程式型別，或 §4.16 列出的非型別名稱（CLI 子命令、檔名、表名、常數）。
2. **命名**：`naming_lint.rs:36 check_rust_name` 的判定順序＝黑名單（拒）→ `UNIFIED_NAMES`（`naming.rs:9`）→ `EXACT_WHITELIST`（`naming.rs:525`）→ 後綴白名單（`naming.rs:499`：Id、Ref、Kind、Error、Port、View、Facts、Trace、Event、Outcome、Condition、Reason、Record、Key、Intent、Receipt、Verdict、Evaluation、Producer；名稱必須**長於**後綴）。本章新型別一律以後綴白名單結尾；§4.15 列出逐一比對結果。重述的既有型別（`Authorization`、`ResourceFacts`、`FallbackTrace`、`DoctorKind`、`HarnessKind`、`ApiEndpointKind`、`ApiProfileRecord`、`HarnessCommandTable`、`DaemonConfig`）皆已在 `EXACT_WHITELIST`；r4 另重述 `ClaimFacts`、`NextAction`、`BlockedReason`、`Producer`（§4.3a），亦皆在 `EXACT_WHITELIST`。
3. 規格型別抽取（`naming_lint.rs:488` 起 `spec_type_names`）會掃整份規格所有 fenced code block 的 `pub struct|enum|trait`，結果必須**等於** `EXACT_WHITELIST`。WP0 把 `docs/m5-spec.md` 加進 `MARKDOWN_FILES`（`naming_lint.rs:19`～`:25`）與 `:488` 的規格清單、更新 `naming.rs:523` 的來源註記並重生 `EXACT_WHITELIST`（F-NAM1）。naming lint 的 Rust 掃描正規式只認 `pub struct|enum|trait`（`:62`～`:63`），`pub(crate)` 不受白名單約束；M5 的 daemon CLI 參數型別沿用 M4 慣例用 `pub(crate)`，但**本章宣告者不得改用 `pub(crate)` 規避 lint**。
4. 散文不得出現 `BLACKLIST`（`naming.rs:877`）的詞；lint 以 ASCII 詞邊界、大小寫敏感比對，只跳過表格列、code fence、含「黑名單／禁止／禁用／不得」的行（`naming_lint.rs:17`、`:94`～`:122`）。本規格散文以小寫「work item」「觀察註記」表述計畫用語。
5. **既有型別只 additive**：新欄位一律 `#[serde(default, skip_serializing_if = …)]`，使既有 JSON 與 digest（`Authorization::content_digest`、`Digest::of(Stage)`）重算不變（比照 `authorization.rs:41 same_uid_opt_in`）。**`SubmitRecord` 不改**。
6. thala-domain 零 I/O：新模組 `thala-domain/src/{measurement,intervention,trial,capability,child_claim,judgment_provider}.rs`（r4 加後兩者）；r4 的 provider 介面 `JudgmentProviderPort` 有 I/O，放 `thala-daemon/src/judgment_provider/mod.rs`；quality 型別放 `evidence.rs` 檔尾；`SubmitPlacementRecord` 放 `projection.rs` 檔尾；`ConcurrencyLimitRecord` 放 `resource.rs` 檔尾。
7. **契約不足即停工**：行為包需要新欄位、新表、新檔案格式或新 CLI 旗標時，停工回報編排者，由編排者開 WP1／WP2／WP3 追補輪並更新本章（§13.1）。
8. **2026-11-06，編排者：test-support 專屬型別的命名例外（第 2、3 點）**。僅在 `--features test-support` 下編譯的型別（`FakeJudgmentPort`、`FakeJudgmentBehaviorKind` 等）不適用第 3 點的「規格 code block 白名單」；它們走第 2 點的命名後綴白名單，不新增 `EXACT_WHITELIST` 項目、不為此在 code block 宣告。

### 4.1 倒推索引（型別 ← 出關／營運需求 ← fixture）

| 型別 | 存在理由 | 主要 fixture |
|---|---|---|
| `MeasurementFreezeRecord`、`WallClockPolicyKind`、`StatDefinitionKind`、`RouteVersionKind`、`SuspensionClockKind`；`Authorization.measurement_freeze` | X6、R1～R7、L2323／L2858、RK-1、RK-5、RK-15 | F-FRZ1～F-FRZ7、F-TGT1、F-TGT2 |
| `OwnerSignoffRecord`、`SignoffSubjectKind`（r2） | RK-16；finding 4、9、10、13、16、23 | F-ISS6、F-LNE8、F-RPT13、F-WIT7 |
| `CohortItemKey`、`LaneKind`、`MeasurementLaneRecord`、`CohortMembershipView`、`CohortIssueEventKind`、`CohortIssueEventRecord`、`SubmitPlacementRecord`；r2：`RegisteredIssueRecord`、`IssueSkipReason` | R1／R2、S9、m5-owner-1 | F-LNE1～F-LNE8、F-ISS1～F-ISS6、F-WF3、F-WF4、F-CHD1 |
| r4：`ChildClaimAllowanceRecord`、`ChildAuthorizationSourceKind`、`ChildClaimIntent`、`ChildClaimRefusalReason`、`ChildClaimSpawnRecord`；`Authorization.child_claim_allowance`、`ClaimFacts.child_spawns`、`NextAction::CreateChildClaim`、`BlockedReason::ChildClaim`、`Producer::CreateChild` | S9、L552、m5-owner-13 | F-CHD1～F-CHD19、F-BUD1～F-BUD10、F-WF1、F-WF2、F-WF5 |
| `ApprovalWaitRecord`、`ClaimClockView`；r2：`SuspensionCauseKind` | R3（Q-A3 (b)；Q-E2） | F-CLK1～F-CLK8、F-ENV8 |
| `InterventionKind`、`InterventionSourceKind`、`InterventionActionKind`、`InterventionRecord`、`InterventionFollowUpRecord`、`InterventionError`；r2：`InterventionRetractionRecord`；r4：`FollowUpIssueVerdict`、`UnattributedBreakGlassView` | X2、X3、R4、L1936、m5-owner-8 | F-INT1～F-INT17、F-WIT7、F-MUT7 |
| `OperatorActionRecord`、`OperatorActionClassKind`、`OperatorAuditVerdict`；r2：`CommandClassRecord`、`OpsChainReceipt` | X3、RK-2、RK-16 | F-AUD1～F-AUD11、F-OPS1 |
| `StateWitnessRecord`、`WitnessMismatchKind`、`WitnessVerdict`；r2：`MutationAuditRecord`、`MutationAuditKind`、`WorktreeDigestRecord`、`JobCheckpointKind`；r3：`MutationOpKind`、`MutationAuditRetractionRecord`、`MutationAuditRollupRecord` | X3、RK-2；r3 finding 1～5 | F-WIT1～F-WIT8、F-MUT1～F-MUT10、F-WSD1 |
| `CohortOutcomeKind`、`CohortItemView`、`StatSummaryView`、`CohortReportView`；r2：`BuildCohortView` | X2、R7 | F-RPT1～F-RPT14 |
| `PriceRecord`、`PriceTableRecord`、`NormalizedCostRecord`、`ArmKind`、`ControlSampleRecord` | X7、S10、R5／R6 | F-BM1～F-BM9 |
| `MergeBypassVerdict` | X3、m5-owner-2 | F-BYP1～F-BYP7 |
| `CleanupGateView`、`ExitGateVerdict` | X5、S12 | F-CZ1～F-CZ6 |
| `ConcurrencyLimitRecord`、`ParallelWindowView`、`ReservationAuditView`、`QueueTelemetryView` | X4、S2～S4 | F-LIM1～F-LIM7、F-PAR1～F-PAR10、F-RSV*、F-QUE* |
| `TrialEnvelopeRecord`、`HarnessEnvelopeRecord`、`EnvelopeLimitKind`、`EnvelopeCondition`、`EnvelopeUsageView` | RK-3 | F-ENV1～F-ENV8 |
| `ProviderKind`、`ProviderThrottleRecord`、`ThrottleCondition` | RK-4、S8 | F-THR1～F-THR5、F-LIM6 |
| `ReadinessCheckKind`、`ReadinessOutcomeKind`、`ReadinessView` | J13、RK-5 | F-PRE1～F-PRE7 |
| `InjectionKind`、`FaultInjectionRecord` | S11 | F-INJ-01～F-INJ-13 |
| `IsolationProbeRecord`、`IsolationVerdict`、`EgressSampleRecord`、`EgressVerdict`；r2：`EgressHostEventRecord` | S2、X4、m5-owner-4、m5-owner-5、m5-owner-14 | F-ISO1～F-ISO11、F-EGR1～F-EGR14、F-RPT15 |
| `CapabilityTierKind`、`CapabilityEvidenceKind`、`ModelCapabilityRecord`、`CapabilityTierSetRecord`、`ReviewerTierRuleKind`、`ReviewerTierVerdict`、`TierSelectionTrace` | S6、L1311 | F-TIER1～F-TIER10、F-PRE6 |
| `ShadowInputRecord`、`ShadowResultRecord`、`ShadowAuditView` | S6、X8、N3 | F-SHD1～F-SHD8 |
| r5：`LedgerKind::{Hold,HoldSettle,HoldRelease}`、`HoldSettlementOutcome`、`HoldSettlementRefusalReason` | S9、X4、m5-owner-23 | F-BUD1～F-BUD10、F-CHD6、F-CHD7 |
| r5：`FollowUpFetchKind`、`FollowUpIssueCheckRecord` | X2、X3、m5-owner-21 | F-INT12、F-INT14～F-INT16、F-GHR7 |
| r6：`ForgeIssueRecord`（`ForgeFetchRecord.issue`）、`follow_up_fetch_kind`、`follow_up_issue_markers` | X2、X3、m5-owner-21、N2、N7 | F-GHR8、F-INT12、F-INT14、F-INT16 |
| r5：`JudgmentEndpointRefusalReason`、`JudgmentCallDeferralReason`、`JudgmentOutboundRecord`、`JudgmentModelRef`、`JudgmentPayloadRefusalReason`、`JudgmentProxyRefusalReason`、`JudgmentProxyEventRecord` | X8、m5-owner-22、-24 | F-JPV12～F-JPV15、F-JPX1～F-JPX7 |
| r4：`JudgmentProviderKind`、`JudgmentProviderRecord`、`JudgmentCallOutcomeKind`、`JudgmentProviderCallRecord`、`JudgmentProviderPort` | S6、X8、m5-owner-14、m5-owner-16 | F-JPV1～F-JPV15、F-JPX1～F-JPX7、F-EGR10～F-EGR14、F-SHD4、F-SHD5、F-SHD8 |
| `QualityDimensionKind`、`QualityMissingReason`、`QualityCaptureKind`、`ReviewQualityRecord`、`ModelEvidenceView` | S7、L1501、m5-owner-15 | F-RQ1～F-RQ8 |
| `HarnessKind::Copilot`、`ApiEndpointKind::GoogleVertex`、`ApiProfileRecord.provider_env`、`HarnessConfigFileRecord` | m5-owner-3／-4 | F-COP1～F-COP9、F-VTX1～F-VTX10、F-CDX1～F-CDX7、F-CRD1（~~r3：F-CDX4 移 M6~~；現移回 M5（實作期修訂，m5-owner-69）） |

### 4.2 量測凍結（`measurement.rs`，新模組；`authorization.rs` additive）

```rust
/// 凍結檔（docs/m5-exit/freeze.json）的內容。freeze_digest = Digest::of(本結構去掉 freeze_digest 欄)。
/// 安裝時刻、安裝 seq 只存在 measurement_freezes 列，不屬內容（owner 先簽 digest 再安裝；N-2）。
/// 一次只有一列 active；試跑中不得更動（L2323）。作廢＝owner 決定 supersede 並開新 cohort。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MeasurementFreezeRecord {
    pub freeze_digest: Digest,
    pub schema_version: u32,                     // 1
    pub source_repo: String,                     // m5-owner-1："hamanpaul/paulsha-thala"
    pub rc_build_id: BuildId,                    // m5-owner-1：起算時的 RC build-id
    // r2（finding 1～3；Q-E1、Q-E8）：cohort 的 target 與 base 寫死在凍結內容與 measurement_freezes 欄位
    pub target_repo: String,                     // 受管 repo 的 claims.repo 值（與 source_repo 同一個 GitHub repo）
    pub trial_branch: String,                    // 暫定 "m5-trial"：cohort 與 coverage claim 的唯一 target
    pub inject_branch: String,                   // 暫定 "m5-inject"：fault_injection lane 的唯一 target；永不推送
    pub evidence_branch: String,                 // 暫定 "m5-evidence"：證據與簽註；永不成為任何 claim 的 target
    pub base_commit: String,                     // 40 hex；= RC image label source_tree 的 commit；三分支自此切出
    pub issue_registry_digest: Digest,           // docs/m5-exit/issues.json（≥12 筆 RegisteredIssueRecord，含 50% 備援）
    pub taxonomy_revision: String,               // TAXONOMY_REVISION（§4.4）
    pub counted_kinds: Vec<InterventionKind>,    // 必須等於 counted_intervention_kinds()
    pub min_cohort_items: u32,                   // 8（L2186、L2325）；r7（m5-owner-43）：試跑值 5
    pub wall_limit_secs: u64,                    // 172_800（48 小時，L2329）；r2：一律以 raw_wall_secs 判定 Timeout（Q-E2）
    pub wall_clock_policy: WallClockPolicyKind,  // ExcludeFinalApprovalWait（m5-owner-6；Q-A3 (b)）；只影響 adjusted_wall_secs
    pub suspension_clock: SuspensionClockKind,   // ExcludeSuspended（m5-owner-6 涵蓋 Q-D7）；只扣 cause=EnvelopeTrialUsage，只影響 adjusted
    pub approval_wait_cap_secs: u64,             // 43_200（m5-owner-6：單次最終核准等待最多扣 12 小時）
    pub deduction_total_cap_secs: u64,           // 86_400（m5-owner-6：每張 claim 扣除合計最多 24 小時）
    pub mean_intervention_max_milli: u32,        // 1000（X2：平均 ≤ 1）
    pub zero_intervention_min_milli: u32,        // 750（X2：≥ 75%）
    pub cost_ratio_max_milli: u32,               // 1500（X7／R6：≤ 1.5×；Paul 可調）
    pub statistic: StatDefinitionKind,           // NearestRank（Q-A8 (a)）
    pub regression_window_secs: u64,             // 604_800（Q-A6 (a)：觀察 7 天）
    pub parallel_window_secs: u64,               // 1800（Q-A9 (a)）
    pub parallel_min_active_claims: u32,         // 3
    pub parallel_gap_tolerance_secs: u64,        // r2 暫定 300：同 claim 相鄰 job 間 ≤ 此空檔仍算 active（finding 18）
    pub price_table_digest: Digest,              // docs/m5-exit/price-table.json
    pub control_group_schema_revision: String,   // "m5-control-1"
    pub size_rule_revision: String,              // r2："m5-size-1"：對照組分層級距（變更行數／檔數），只作分層（finding 11）
    pub route_version: RouteVersionKind,         // Full；NoCopilot 只在 owner 豁免時（Q-D13）
    pub tier_set_revision: String,               // r2：T1 前凍結的 tier 表（finding 20；Q-D3）
    pub tier_set_digest: Digest,                 // = Digest::of(CapabilityTierSetRecord.entries)；必須等於已載入者
    pub command_map: Vec<CommandClassRecord>,    // r2：ops 命令 → 候選介入種類（finding 4；Q-E3；§6.4）
    pub envelope: TrialEnvelopeRecord,           // §4.8
    pub lane_caps: BTreeMap<LaneKind, u32>,      // 暫定 coverage 6、fault_injection 14（Q-D10）
    pub skip_cap: u32,                           // r2 暫定 1（Q-D10；finding 10：每筆另需 owner 簽註）
    pub break_glass_readiness_threshold: u32,    // 暫定 2（Q-D5；L1938「反覆發生」）
    pub rc_subset_fixtures: Vec<String>,         // r2：hot upgrade 後必重跑的 F-RC1 子集 fixture ID（finding 21；Q-E10）
    // r5（finding 4、6、7；m5-owner-21、-26；Q-F1、Q-F4）：
    pub follow_up_issue_authors: BTreeSet<String>, // follow-up issue 的 user.login 白名單（owner 與主 agent 使用的 GitHub 帳號；Q-F4）
    pub follow_up_check_max_age_secs: u64,       // 暫定 86_400：定稿採用的 Verified 讀回最多幾秒前（Q-F4）
    pub break_glass_event_gap_secs: u64,         // 暫定 1_800：readiness 的「一次 break-glass 事件」＝occurred_unix 相鄰差 ≤ 此值的列群（§6.5 第 7 點）
    pub child_allowance_cap: Option<ChildClaimAllowanceRecord>, // Q-F1：approve 補 allowance 與 coverage 範本的數值上限；None＝不允許補
    pub judgment_outbound_revision: String,      // "m5-outbound-1"：JudgmentOutboundRecord 欄位白名單版本（m5-owner-24）
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WallClockPolicyKind {
    ExcludeFinalApprovalWait, // 扣 final approval 等待；額度 waiting 不扣
    Raw,                      // 不扣任何等待
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StatDefinitionKind {
    NearestRank,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RouteVersionKind {
    Full,      // 原路由：不含 codex，語意不變
    FullWithCodex, // （實作期修訂，m5-owner-69，11-06 登記契約）：Full 的 builder 加 codex:gpt-6-luna，reviewer 不變
    NoCopilot, // 只含 claude 與 pi；僅在 owner 依 Q-D13 豁免 m5-owner-3a 時可安裝
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SuspensionClockKind {
    ExcludeSuspended, // adjusted 不計 cause=EnvelopeTrialUsage 的暫停（報表另列暫停總時數與次數）
    CountSuspended,   // 照計（owner 須同時給更大的包絡）
}

/// r2（finding 4、9、10、13、16、23；§5.10）：owner 簽註。存於 m5-evidence 的 docs/m5-exit/signoffs.json，
/// 只認 owner 自己的 commit；不入 DB。CLI 只收 signoff_id 參照，報表定稿時逐一驗證存在、主題相符、commit 作者為 owner。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct OwnerSignoffRecord {
    pub signoff_id: String,            // "so-<n>"
    pub subject: SignoffSubjectKind,
    pub subject_ref: String,           // lane_id、issue、claim、op_id、span_id、intervention id、"copilot"／"vertex" 等
    pub note: NonEmptyString,
    pub signed_date: String,           // YYYY-MM-DD
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SignoffSubjectKind {
    LaneOpen,                  // finding 10
    IssueSkip,                 // finding 10
    Withdrawal,                // finding 9
    ManualSuspension,          // finding 8
    NotCountedClassification,  // finding 4
    WitnessRetraction,         // finding 23
    CredentialScope,           // finding 16
    BranchProtection,          // finding 2
    // r3：CodexExitWaiver 刪除（歷史：m5-owner-5 將 codex 驗收移 M6）；m5-owner-69 恢復 M5 驗收，不恢復豁免。
    CopilotRouteWaiver,        // Q-D13
}

pub const TAXONOMY_REVISION: &str = "m5-taxonomy-1";
pub fn freeze_digest(record: &MeasurementFreezeRecord) -> Digest;
/// r2：凍結的 target 規則（與 SQL 觸發器 claim_lanes_target_branch_rule／claim_clock_target_branch_rule 同義）。
pub fn target_branch_allowed(freeze: &MeasurementFreezeRecord, repo: &str, branch: &str, lane: Option<LaneKind>) -> bool;

// Authorization（authorization.rs:26）additive（C-2；L2323、L2858「寫進授權」）：
pub struct Authorization {
    // …既有欄位不變…
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub measurement_freeze: Option<Digest>, // = active MeasurementFreezeRecord.freeze_digest（m5-owner-17：無此 digest 的授權不得用於 cohort）
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub child_claim_allowance: Option<ChildClaimAllowanceRecord>, // r4（m5-owner-13；§4.3a）
}
```

### 4.3 cohort、lane、issue 登記、提交位置（`measurement.rs`；`projection.rs` 檔尾）

```rust
/// work item 併合鍵（R2：重開同一 issue 併成同一 work item，介入累加）。
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CohortItemKey {
    pub repo: String,
    pub issue: String, // 正規化：去前後空白；"#123"、"123"、issue URL 皆取 issue 號
}

/// lane 是唯一的排除途徑；cohort 沒有 lane。不設 rehearsal lane（T0 用拋棄式 volume）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LaneKind {
    Coverage,       // A→B、research、generate/select、pairwise；workflow 必須不是 SatisfyUntilDone
    FaultInjection, // §11.3 十類專用 claim；issue 必須是 "inject/<INJ-nn>" 且等於 scenario
}

/// append-only；先登記才可在提交時引用；lane 全列報表。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MeasurementLaneRecord {
    pub lane_id: String,                 // "lane-<seq>"
    pub freeze: Digest,
    pub kind: LaneKind,
    pub reason: NonEmptyString,
    pub scenario: Option<InjectionKind>, // kind == FaultInjection 時必填，其餘必須 None
    pub signoff: String,                 // r2：OwnerSignoffRecord.signoff_id（subject=LaneOpen）；SQL NOT NULL
    pub opened_unix: u64,
    pub opened_seq: Seq,
    pub closed_unix: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CohortMembershipView {
    Cohort,
    Excluded { lane_id: String, kind: LaneKind },
    BeforeFreeze,       // 授權未綁凍結，或提交早於 active 凍結的安裝時刻；含所有 v5 遺留列（無 claim_clock）——一律排除（r2 finding 25）
    OtherFreeze,        // 授權綁的是已作廢凍結（報表列在作廢 cohort）
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CohortIssueEventKind {
    Skip,          // 跳過登記清單中的 issue（列入報表；超過 skip_cap 阻擋定稿）
    RcDefectAdded, // 試跑中為 RC 缺陷追加的 issue；其 claim 照常進 cohort（S-20、Q-D8）
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CohortIssueEventRecord {
    pub freeze: Digest,
    pub issue: CohortItemKey,
    pub kind: CohortIssueEventKind,
    pub reason: NonEmptyString,
    pub skip_reason: Option<IssueSkipReason>, // r2：kind == Skip 時必填，其餘 None
    pub evidence: Option<String>,             // r2：Skip 必填（上游關閉／重複的 issue 號，或在 base 重現失敗的紀錄路徑）
    pub signoff: Option<String>,              // r2：Skip 必填（subject=IssueSkip）
    pub recorded_unix: u64,
    pub recorded_seq: Seq,
}

/// r2（finding 10）：skip 只允許三種封閉理由；「挑選」不是理由。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum IssueSkipReason {
    UpstreamClosed,
    Duplicate,
    NotReproducibleAtBase,
}

/// r2（finding 1）：docs/m5-exit/issues.json 的一筆；digest 入凍結。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RegisteredIssueRecord {
    pub issue: CohortItemKey,
    pub title: String,
    pub created_date: String,          // YYYY-MM-DD
    pub base_commit: String,           // 必須等於凍結的 base_commit
    pub reproduction: NonEmptyString,  // 在 base_commit 上的重現方式與結果（命令、預期與實際；不含憑證）
}

pub fn cohort_item_key(repo: &str, issue: &str) -> Option<CohortItemKey>;
/// 純函式：claim 是否屬 cohort。claim_freeze 為 None → BeforeFreeze；無 lane、授權綁 active digest、提交時刻 ≥ 安裝時刻 → Cohort；
/// 授權綁 active digest 但 submitted_unix 為 None（提交交易不完整，理論上不可能）→ Cohort（其 item 判 Unmeasurable，不得排除）。
pub fn cohort_membership(
    active_freeze: &Digest,
    installed_unix: u64,
    claim_freeze: Option<&Digest>,
    submitted_unix: Option<u64>,
    lane: Option<&MeasurementLaneRecord>,
) -> CohortMembershipView;

// projection.rs 檔尾（S-15；不改 SubmitRecord）：
/// 提交位置：由 `thala submit` 的 --lane／--spec-input 帶入；store 在同一交易寫 claim_lanes、claim_spec_inputs。
/// r4（m5-owner-13）：去掉 r3 的 parent／child_name——子 claim 只由 Core 經 NextAction::CreateChildClaim 建立（§4.3a、§11.2），
/// `thala submit --parent` 不再存在（F-CHD1）；`deny_unknown_fields` 使帶 parent 的舊檔案被拒。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SubmitPlacementRecord {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lane: Option<String>,           // lane_id
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub spec_inputs: Vec<ClaimId>,      // A→B：已 done 的 coverage（research）claim
}

/// 提交前純驗證（facts 由 store 預先讀出，不 I/O）：
/// - active_freeze 為 Some：authorization.measurement_freeze 必須等於其 digest；
///   lane 為 None 時 workflow 必須是 SatisfyUntilDone 且 issue 必填、在登記清單或已有 RcDefectAdded 事件、
///   且不得有編號更小、既未提交也未 Skip 的登記 issue；lane 為 Some 時必須 open、kind 與 workflow／issue 相符、未超 lane_caps；
///   r2：repo／target_branch 必須通過 target_branch_allowed（cohort 與 coverage→trial_branch，fault_injection→inject_branch）。
/// - spec_inputs 每個 claim 必須已 done 且 workflow 不是 SatisfyUntilDone。
/// - r4：authorization.child_claim_allowance 為 Some 時，allowed_children 必須是 workflow.children 名稱的子集、
///   total_budget_units ≤ claim budget limit、budget_units_per_child ≤ total_budget_units、max_children ≥ 1。
/// - 凍結有效時 smoke 提交（submit --smoke）一律拒絕。
pub fn validate_submit_m5(
    record: &SubmitRecord,
    placement: &SubmitPlacementRecord,
    active_freeze: Option<&MeasurementFreezeRecord>,
    lane: Option<&MeasurementLaneRecord>,
    lane_usage: u32,
    registry_position: Option<u32>,
    unresolved_earlier_issues: u32,
    spec_inputs: &[Claim],
) -> Result<CohortMembershipView, DomainError>;
```

### 4.3a 子 claim 自動建立（r4，m5-owner-13；`child_claim.rs`，新模組；`authorization.rs`、`facts.rs`、`next_step.rs` additive；r7c：m5-owner-64 子 claim 結案與多子輸入，另加 `job.rs` additive）

```rust
// thala-domain/src/child_claim.rs（新模組）

/// 父 claim 授權中的「子 claim 自動建立許可」（Authorization additive 欄位 child_claim_allowance 的型別）。
/// allowed_children 內的名稱由 Core 自行授權並建立（L552 的「政策授權」）；名稱不在其內者走既有 Question::ApproveChildClaim，
/// 主 agent 核准後仍由 Core 建立並沿用本結構的預算數字。本欄為 None → 沒有預算數字，任何子 claim 都不得建立。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ChildClaimAllowanceRecord {
    pub allowed_children: BTreeSet<ChildName>, // 必須是父 workflow.children 名稱的子集（提交時驗證）；空集合＝全部需主 agent 核准
    pub budget_units_per_child: Units,         // 每個子 claim 的 claim budget；從父 claim budget 預留扣除
    pub total_budget_units: Units,             // 全部子 claim 配額合計上限；≤ 父 claim budget 的 limit
    pub max_children: u32,                     // 每個父 claim 最多建立的子 claim 數（含已結案者）
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ChildAuthorizationSourceKind {
    ParentAllowance,   // 父授權的 child_claim_allowance 涵蓋：Core 在建立交易內寫 ChildClaimAuthorized（origin=core）
    MainAgentDecision, // 既有 ApproveChildClaim 的核准 decision（origin=main_agent_cli）
}

/// next_step 推導出的「建立子 claim」意圖（NextAction::CreateChildClaim 的內容）；只依 facts 推得，Core 重啟後重推得同值。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ChildClaimIntent {
    pub parent: ClaimId,
    pub root: ClaimId,                            // = 父 claim 的 root
    pub child: ClaimId,                           // = child_claim_id(parent, name)，即 "<parent>+<name>"（實作期修訂，見 §4.15a WP16）
    pub name: ChildName,
    pub workflow: WorkflowIdentity,               // 取自父 workflow.children 的宣告（workflow.rs:63）
    pub spec_template_digest: Digest,             // = Digest::of(宣告的 spec_template)
    pub authorization: Authorization,             // derive_child_authorization 的結果（authorization_within 必為 true）
    pub budget_units: Units,                      // = allowance.budget_units_per_child
    pub source: ChildAuthorizationSourceKind,
    pub authorizing_decision: Option<DecisionId>, // MainAgentDecision 時必填；ParentAllowance 時 None（decision 在建立交易內產生）
    pub parent_authorization_version: u32,        // r5（finding 10）：推導所據的父授權版本；spawn 交易以此做 CAS
    pub intent_digest: Digest,                    // = Digest::of(本結構去掉 intent_digest)；store 冪等比對用
}

/// 子 claim 無法建立或失敗時的阻擋原因（BlockedReason::ChildClaim 的內容）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ChildClaimRefusalReason {
    UndeclaredChild,                                          // plan 對到的名稱不在父 workflow.children
    ChildNameInvalid,                                         // 名稱不符 [A-Za-z0-9._-]{1,64}，或組出的 id 超過 claims 長度限制
    WorkflowNotAllowed,                                       // 子 workflow 是 SatisfyUntilDone（M5 不做巢狀 development）
    DepthExceeded,                                            // 父 claim 本身是子 claim（CHILD_CLAIM_MAX_DEPTH = 1）
    CountExceeded,                                            // 已達 max_children
    BudgetInsufficient { requested: Units, remaining: Units }, // 父 budget 餘額或 total_budget_units 不足
    AuthorizationNotDerivable,                                // allowance 為 None，或子授權會寬於父授權
    SpecTemplateInvalid,                                      // spec_template 套用佔位符後不是合法 Spec
    LaneClosed,                                               // 父 claim 的 lane 已關閉（子 claim 必須繼承同一 lane）
    SpawnConflict,                                            // 同 (parent, name) 已有內容不同的子 claim 或 spawn 列
    ChildNotDone { child: ClaimId },                          // Core 建立的子 claim 以 reject 結案；不自動重建
    SpawnRecordMissing { child: ClaimId },                    // r5（finding 8）：M5 父 claim（授權帶 measurement_freeze 或 allowance）下有子 claim 卻無 spawn 列
    ParentAuthorizationChanged { expected: u32, actual: u32 }, // r5（finding 10）：spawn 交易時父授權版本已非 intent 所據版本（回滾，下一 tick 重推）
}

/// 0006 child_claim_spawns 的一列（建立交易內寫入；append-only）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ChildClaimSpawnRecord {
    pub child: ClaimId,
    pub parent: ClaimId,
    pub name: ChildName,
    pub source: ChildAuthorizationSourceKind,
    pub decision: DecisionId,                 // ChildClaimAuthorized decision（兩種來源都有一列）
    pub child_authorization_digest: Digest,
    pub parent_authorization_version: u32,
    pub budget_units: Units,
    pub parent_reservation: ReservationId,    // r5："hold:<child>"：父 claim budget 上的 hold 類 reservation（§4.3b；r4 的 "child:<child>" reserve 廢除）
    pub intent_digest: Digest,
    pub recorded_unix: u64,
    pub recorded_seq: Seq,
}

pub const CHILD_CLAIM_MAX_DEPTH: u32 = 1;
/// 確定性子 claim id："<parent>+<name>"（實作期修訂，見 §4.15a WP16；父 id 須非空、不以 . 起頭且不含 +）；名稱不合字元集或結果過長 → None（ChildNameInvalid）。
pub fn child_claim_id(parent: &ClaimId, name: &ChildName) -> Option<ClaimId>;
/// 子授權＝父授權逐欄收窄：allowed_agent_models 相同；retry_limit、adversarial_review_limit ≤ 父；
/// r5（finding 13）：max_concurrent_jobs_global／_per_subscription 一律**等於**父（不縮小，避免子 claim 出現即拉低 effective_concurrency_limit）；
/// allowed_git_operations＝父 ∩ {CreateCandidateRef, RecycleCandidateRef, DeleteBranch, Archive, Resync}；auto_adopt_judgment ⊆ 父；
/// 其餘欄位照抄；measurement_freeze＝父的值；child_claim_allowance＝None。父授權缺 allowance → Err(AuthorizationNotDerivable)。
pub fn derive_child_authorization(parent: &Authorization) -> Result<Authorization, ChildClaimRefusalReason>;
/// child 是否不寬於 parent（逐欄）；derive 的結果與 store 寫入前都要過這一關。
pub fn authorization_within(child: &Authorization, parent: &Authorization) -> bool;
/// 實作期修訂，WP16 CC1b：掃描所有 plan.stages 的 inputs，任一含 ChildOutput(child_name) 即回傳 true；未另查 stage 是否為 integrator
/// （與裁決措詞「integrator stage」的差異以程式為準，見 §4.15a WP16 第 11 點；實作期修訂，見 §4.15a WP16）。
pub fn plan_declares_child_output(plan: &Plan, child_name: &ChildName) -> bool;
/// 純推導（零 I/O）：父 facts 下某子名稱可否建立。可 → Ok(intent)；否則 Err(原因)。
/// 呼叫前提：facts.children 與 facts.child_spawns 都沒有同名者（有則由 next_step 走 WaitChildren 或 ChildNotDone）。
pub fn child_spawn_evaluation(facts: &ClaimFacts, name: &ChildName) -> Result<ChildClaimIntent, ChildClaimRefusalReason>;
/// r5（finding 10）：父授權新版本寫入時，對每個未結案的已 spawn 子 claim 重算：逐欄取 min(子現值, 由新父授權推得的值)——永不放寬；
/// allowed_git_operations 取交集；measurement_freeze 取新父值。結果必 authorization_within(·, 新父)。
pub fn rederive_child_authorization(parent_new: &Authorization, child_current: &Authorization) -> Authorization;
/// r5（m5-owner-26）：主 agent approve 子名稱時要補的 allowance。current 已涵蓋 → None（不補）；current 為 Some 但不含 name →
/// 回傳 current 加入 name（數值不變）；current 為 None → {allowed_children={name}, budget_units_per_child=cap 的值, total=同值, max_children=1}；
/// cap 為 None → None（呼叫端維持 Blocked(AuthorizationNotDerivable)）。數值永不超過 cap。
pub fn approve_allowance_for(name: &ChildName, current: Option<&ChildClaimAllowanceRecord>,
    cap: Option<&ChildClaimAllowanceRecord>) -> Option<ChildClaimAllowanceRecord>;

// authorization.rs:26 additive（舊授權 digest 不變；與 measurement_freeze 同一手法）：
pub struct Authorization {
    // …既有欄位與 measurement_freeze（§4.2）…
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub child_claim_allowance: Option<ChildClaimAllowanceRecord>,
}

// facts.rs:26 ClaimFacts additive（store 由 child_claim_spawns 讀出；既有 struct literal 只機械補欄位，比照 r3 對 ResourceFacts 的處理）：
pub struct ClaimFacts {
    // …既有欄位（children 在 facts.rs:53）…
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub child_spawns: Vec<ChildClaimSpawnRecord>,
}
// projection.rs ClaimStatusView additive（實作期修訂，WP4-L1；由 claim_lanes 讀出、None 不序列化；lane_id 同 SubmitPlacementRecord.lane 用 String）：#[serde(default, skip_serializing_if = "Option::is_none")] pub lane: Option<String>,

// next_step.rs:1698 NextAction additive 變體：
pub enum NextAction {
    // …既有 ReadyJob、Waiting、Blocked、AskMainAgent、GitOperation…
    CreateChildClaim(ChildClaimIntent),
}
// 實作期修訂，見 §4.15a WP16：producer 層另有 AuthorizedProducer::CreateChildClaim(ChildClaimIntent) 與
// ScheduledProducer::CreateChildClaim(ChildClaimIntent) 兩個變體（G1），轉換時原樣帶到 NextAction::CreateChildClaim。

// next_step.rs:1748 BlockedReason additive 變體（§1.3「不新增 BlockedReason 變體」的唯一例外）：
pub enum BlockedReason {
    // …既有變體…
    ChildClaim { name: ChildName, reason: ChildClaimRefusalReason },
}

// next_step.rs:1968 Producer additive 變體（producers_for_criterion 產生；producer→action 轉換時呼叫 child_spawn_evaluation）：
pub enum Producer {
    // …既有變體…
    CreateChild(ChildName),
}

// ── r7c（2026-10-29，m5-owner-64；實作期修訂，見 §4.15a WP16）：子 claim 結案 (c′) 與 integrator 多子輸入 (i) ──
// 下列皆為 EXACT_WHITELIST 既有型別的 additive 欄位／變體與純函式：不新增 pub 型別，不新增 Closure／BlockedReason／DoctorKind
// 變體，不動 DDL。原契約行號以工作分支 74664095 核對，歷史狀態見 §4.15a；已合併實作以 247f3c4 核實。

// facts.rs:26 ClaimFacts additive（serde default＋skip；既有 struct literal 只機械補欄位，§13.5 第 30、33、37 列）：
pub struct ClaimFacts {
    // …既有欄位與 child_spawns…
    /// 本 claim 是 Core 建立的子 claim 時，其 child_claim_spawns 列（store 以 child_claim_id＝本 claim 讀出）；
    /// 根 claim 與沒有 spawn 列的 M1～M4 舊子 claim 為 None。子 claim 端的新推導一律以此為閘門。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub spawn_record: Option<ChildClaimSpawnRecord>,
    /// 父端：每個未結案、有 spawn 列、且 child_output_ready 為 Some 的子 claim → 該就緒 candidate。
    /// store 對每個這樣的子 claim 載入其 facts 後呼叫 child_output_ready（深度 1，不遞迴）；每 tick 重新推導，不持久化。
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub child_outputs: BTreeMap<ClaimId, CandidateId>,
    /// 實作期修訂，WP16 CC1b：子 claim 的父 plan 是否宣告該子名稱的 ChildOutput。Option<bool>：有 spawn 列時 store loader 每次載入都讀父最新 plan，
    /// 缺少或無法解析填 Some(false)；無 spawn 列（legacy／非 spawned）為 None。Some(false) 子端維持 Blocked(NoLegalPath{ResourcePolicy})，
    /// Some(true) 且就緒者 Waiting(ParentIntegration)（見 §4.15a WP16 第 11 點）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent_declares_child_output: Option<bool>,
}

// job.rs:143 InputManifest additive（空時不序列化 → 既有 manifest JSON 與 digest 不變，F-CHD24；§13.5 第 32 列）：
pub struct InputManifest {
    // …既有欄位與 expected_build…
    /// (i)：父 plan 的 integrator stage 宣告的每個 ChildOutput(name) → 該 spawned 子 claim 的就緒 candidate；
    /// 非空時 candidate_input＝None（不對同一子 candidate 同時寫 chain_input 與 child_output 兩條邊）。
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub child_inputs: BTreeMap<ChildName, CandidateId>,
}

// next_step.rs:54 WaitingCondition additive 變體（deny_unknown_fields、snake_case → "parent_integration"；
// 會進 persisted view，降版相容見 §14.6 WP16-10）：
pub enum WaitingCondition {
    // …既有變體…
    ParentIntegration(ClaimId), // 引數＝父 claim；projection 文字「等待父 claim 整合」（§13.5 第 31 列）
}

// next_step.rs:2000 Producer、:2018 AuthorizedProducer additive 變體（引數＝父 claim）：
pub enum Producer {
    // …既有變體與 CreateChild…
    WaitParentIntegration(ClaimId), // 子 claim 端等待分支產生（§11.2 第 8 點）
}
pub enum AuthorizedProducer {
    // …既有變體…
    WaitParentIntegration(ClaimId), // apply_authorization 原樣轉換，不經授權過濾
}
// ScheduledProducer（:2041）不加變體：schedule_resources 把 AuthorizedProducer::WaitParentIntegration(p)
// 轉成既有的 ScheduledProducer::Waiting(WaitingCondition::ParentIntegration(p))。

// child_claim.rs 純函式（零 I/O；store 交易內的分區級聯呼叫同一組函式，lineage 判定只有這一個權威）：
/// 子 claim 端：可交父整合的 candidate。Some(c) 當且僅當下列全部成立：spawn_record 為 Some；definitions ok；
/// 驗收標準全滿足（evaluate_criteria_for_progress）；current source＝最新已採信 candidate＝c；沒有 current 的 Ready／Launched job；
/// 沒有未對帳的 git 操作；不在 merge queue；plan 的 required_closing_operations ⊆ {CreateCandidateRef}，且其中要求者已在 c 上成功；
/// c 為 Git candidate 時有 live candidate ref。子 claim 端的等待分支以同一判定實作，差別只在「不在 merge queue」
/// 由分支以 ClaimNotReady 自行達成（§11.2 第 8 點）。
pub fn child_output_ready(facts: &ClaimFacts) -> Option<CandidateId>;
/// 父端：自 from 沿 lineage 回溯是否到達 output。走訪：JobOutput(job) → 該 job 的 input.candidate_input 與 input.child_inputs
/// （facts.jobs 含全部 job）；Resync／ConflictResolution／Archive → from；legacy ChildOutput(child) → 該子 claim 的
/// terminal candidate；Imported → 停止；不走 selection 邊（未選中→選中不是內容祖先）。
/// 父 merge 前守衛以父 current source 為 from；merge 後的分區級聯以父 ship 的 source 為 from（不用 current source）。
pub fn child_output_integrated(parent: &ClaimFacts, from: &CandidateId, output: &CandidateId) -> bool;

// thala-store write/m5.rs 的掛點（pub(super)，比照 cascade_parent_reject_tx；不是對外 store API）：
// close_claim_tx（write.rs:7972）的 Done 分支在同一交易呼叫；分區規則見 §11.2 第 6 點；不因分區結果回滾父 Done。
pub(super) fn cascade_parent_done_tx(tx: &Transaction<'_>, parent: &ClaimId, done: &DoneRecord,
    closure_unix: i64, retain_until: i64) -> Result<(), StoreError>;
```

說明：`DecisionKind::ChildClaimAuthorized`（`decision.rs:57`）與 `Question::ApproveChildClaim`（`next_step.rs:1778`）沿用，不新增 decision 種類（r5：approve 時補 allowance 用既有 `DecisionKind::AuthorizationChanged`，`decision.rs:54`）；`decision.rs:224` 對核准回答仍產生 `child: ClaimId::from(name)`（M1 形式，不改），`producers_for_criterion` 的授權判定同時承認 M1 形式與確定性 id（§13.5 第 3 列）。推導條件、交易順序與 fail-closed 規則見 §11.2。r7c（m5-owner-64）：子 claim 結案 (c′)、等待分支與父 merge 前守衛的位置、分區級聯、多子輸入 (i)、子授權寫入守衛 (d7) 與 `--spec-input` 根 claim 規則見 §11.2 第 3、5a、6、8～10 點；naming lint 只檢 `pub struct|enum|trait` 的型別名，上段重述的 `ClaimFacts`、`InputManifest`、`WaitingCondition`、`Producer`、`AuthorizedProducer` 都已在 `EXACT_WHITELIST`，變體、欄位與 fn 不受檢，所以本追補不改 `EXACT_WHITELIST`；實作若需要任何新 pub 型別，仍須停工回報（§4.0 第 7 點）。

**實作期修訂（編排者裁決 2026-11-02，見 §4.15a WP8）**：保留完整 job 結果，另由 `ClaimFacts` 傳遞本 claim 中被 owner 以 retry 裁決的 attempt；不得把該 attempt 的結果藏在 store 的 `pending_results`。新增欄位為 `BTreeSet<JobRef>`，store 依 `isolation_incidents` 與 `isolation_incident_resolutions.resolution = 'retry'` 載入；同 attempt 多筆事故只列一次，withdraw 與未裁決事故不列。欄位採 serde default，空集合不序列化，維持既有 M1～M4 JSON 相容。

```rust
// facts.rs: ClaimFacts additive 欄位（實作期修訂，見 §4.15a WP8）
#[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
pub isolation_retried_attempts: BTreeSet<JobRef>,
```

**隔離事故契約**（實作期修訂，見 §4.15a WP8）：`ClaimFacts` 另加下列未裁決事故事實；只載入本 claim 尚無 resolution 的事故，依 detected_seq 排序，清理是否完成不影響「未裁決」判定。開放 claim 有此事實即推導 `BlockedReason::IsolationIncident`；`isolation_suspect` 是歷史事故的推導值，不新增 jobs 欄位。`JobResultBinding` 與 `accept_job_result` 維持 M1／M2 綁定契約，未啟動事故不得偽造 runtime envelope 或以空 runtime id 接受結果。

`IsolationIncidentRecord`（`thala-domain/src/facts.rs`）為已合併的公開型別，derive 為 Debug／Clone／PartialEq／Eq／Serialize／Deserialize，serde deny_unknown_fields；契約欄位如下（均為 pub）：

| 欄位 | 型別 |
|---|---|
| incident_id | String |
| job | JobId |
| attempt | u32 |
| kind | String |

```rust
// ClaimFacts additive：
#[serde(default, skip_serializing_if = "Vec::is_empty")]
pub unresolved_isolation_incidents: Vec<IsolationIncidentRecord>,
// thala-domain next_step.rs，BlockedReason additive：
IsolationIncident { job: JobRef, kind: String },
```


### 4.3b budget.rs 的 hold 類 reservation（r5，m5-owner-23；`crates/thala-domain/src/budget.rs` additive；§13.5 第 19 列）

**為何要動 `budget.rs`**（finding 1、2）：r4 稱子 claim 預留「沿用 `ledger_apply`」，但既有轉移表（`budget.rs:230`～`:239`）規定新 reservation 必須 `Estimate`→`Reserve`→`Bind`（需 job）→`Usage`／`Settle`（需 job 與 settlement_key）→`Release`，無 job 的 `reserve child:<c>`、`release` 緊接 `reserve`、無 job 的 `reserve child-spent:<c>` 全是 `InvalidTransition`；且 r4 在子 claim 結案當下以「當下已 settle」換算，結案後才 terminal 的 job 再 settle 會讓父的總支出超過 limit。r5 依 m5-owner-23 新增獨立的 hold 類 reservation，並把退回時點延到子樹全部終態之後。

```rust
// budget.rs:148 LedgerKind additive（既有六個變體與其序列化值不變）：
pub enum LedgerKind {
    Estimate, Reserve, Bind, Usage, Settle, Release, // 既有（job 類 reservation）
    Hold,        // r5：hold 類 reservation 的起點；只能記在 claim-scope budget；無 job、無 settlement_key；amount > 0
    HoldSettle,  // r5：子樹全部終態後，把子樹 settle 合計轉成本 budget 的已結算；無 job；settlement_key 必為 "hold-settle:<child>"
    HoldRelease, // r5：退回 held − hold_settled（可為 0）；無 job、無 key；hold 類終態
}

/// r5：Core 檢查點的結算金額（hold_settlement_for 的 Ok）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct HoldSettlementOutcome {
    pub held: Units,    // Hold 金額
    pub settle: Units,  // = 子樹所有 claim／round budget 的 Settle 合計（≤ held）
    pub release: Units, // = held − settle
}

/// r5：檢查點拒絕結算的原因（純函式結果；Core 下一 tick 重判，不是錯誤）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum HoldSettlementRefusalReason {
    // r6（N9）：r5 的 HoldNotOpen 拆成兩個變體——「沒有 Hold」不得被呼叫端當成已完成。
    HoldMissing,                                     // 父 history 沒有該 reservation 的 Hold（資料不一致；fail-closed：不寫任何列、doctor ChildHoldPending）
    HoldAlreadySettled,                              // 已有 HoldSettle（冪等：呼叫端視為已完成，不再寫）
    SubtreeOpen { claim: ClaimId },                  // 子樹內仍有未結案 claim
    SubtreeReservationOpen { reservation: ReservationId }, // 子樹 budget 上仍有最後一筆不是 Release 的 reservation（含結案後才 terminal 的 job、只有 Estimate 者）
    SettledExceedsHold { settled: Units, held: Units },    // 不應發生（子 budget limit＝held）；fail-closed：不結算、doctor ChildHoldPending
}

pub const HOLD_RESERVATION_PREFIX: &str = "hold:";
/// "hold:<child>"；job 類 reservation 的 id 不得以此前綴開頭（ledger_apply 檢查）。
pub fn hold_reservation_id(child: &ClaimId) -> ReservationId;
/// "hold-settle:<child>"；與 job 類的 "{job}:{attempt}:terminal" 不撞（budget_ledger.settlement_key 與 budget_holds.settlement_key 各自 UNIQUE，store 另檢跨表）。
pub fn hold_settlement_key(child: &ClaimId) -> SettlementKey;
/// r5 Core 檢查點（純函式）：parent_history＝父 budget 的 ledger（含 hold 類列）；subtree_claims＝(子樹每個 claim, 是否已結案)；
/// subtree_budgets／subtree_history＝子樹每個 claim 的 claim／round budget 與其 ledger。全部終態才回 Ok。
pub fn hold_settlement_for(hold: &ReservationId, parent_history: &[LedgerEntry], subtree_claims: &[(ClaimId, bool)],
    subtree_budgets: &[Budget], subtree_history: &[LedgerEntry]) -> Result<HoldSettlementOutcome, HoldSettlementRefusalReason>;
```

**完整轉移表**（`ledger_apply` 以「同一 reservation 的最後一筆」判定；未列者一律 `InvalidTransition`；兩類 reservation 永不混用）：

| 最後一筆（同 reservation） | 允許的下一筆 | 附加條件（任一不符 → `InvalidTransition`，金額超 limit → `Overspend`） | 對 `balance()` 的影響 |
|---|---|---|---|
| （無） | `Estimate` | **既有**；r5 加：reservation id 不得以 `hold:` 開頭 | 無 |
| （無） | `Hold` | r5：`budget.scope == Claim`；id ＝`hold:<child>`；`job == None`；`settlement_key == None`；`amount > 0`；Overspend 檢查（reserved＋settled＋amount ≤ limit） | reserved += amount |
| `Estimate` | `Reserve` | 既有 | reserved += amount |
| `Reserve` | `Bind` | 既有（需 job） | 無 |
| `Bind`／`Usage` | `Usage`、`Settle` | 既有（需同一 job；Settle 需 settlement_key） | Settle：reserved −= a、settled += a |
| `Settle` | `Release` | 既有（amount＝reserved − settled） | reserved −= a |
| `Release` | — | 既有（終態） | — |
| `Hold` | `HoldSettle` | r5：`job == None`；`settlement_key == Some("hold-settle:<child>")` 且未用過；`amount ≤ held`（0 合法） | reserved −= a、settled += a |
| `HoldSettle` | `HoldRelease` | r5：`job == None`；`settlement_key == None`；`amount == held − hold_settled` | reserved −= a |
| `HoldRelease` | — | r5：終態 | — |
| `Estimate`～`Release` 任一 | `Hold`／`HoldSettle`／`HoldRelease` | r5：拒（類別不可混） | — |
| `Hold`／`HoldSettle`／`HoldRelease` | `Estimate`～`Release` 任一 | r5：拒 | — |

既有程式的對應改動（皆 additive、不改既有六個變體的任何判定）：(1) `ledger_apply` 的 settlement_key 檢查由 `(kind == Settle) != key.is_some()` 改為 `matches!(kind, Settle | HoldSettle) != key.is_some()`（對既有六個 kind 等價）；(2) 轉移 `match` 加上表的 r5 列；(3) 加 `matches!(kind, Hold | HoldSettle | HoldRelease) && job.is_some()` → `InvalidTransition`；(4) `HoldRelease` 金額檢查（r6，N9 明寫公式；與既有 `Release` 的 `Σ Reserve − Σ Settle`（`budget.rs:261`～`:273`）**不同**，不得共用）：令 `held`＝同一 reservation 的 `Σ amount where kind == Hold`、`hold_settled`＝同一 reservation 的 `Σ amount where kind == HoldSettle`（兩者各恰一筆，由轉移表保證），要求 `next.amount == held − hold_settled`（`hold_settled ≤ held` 已由 `HoldSettle` 的轉移條件保證，故不需 saturating）；`HoldSettle` 的上限同樣以此 `held` 判（`next.amount ≤ held`）；(5) `balance()` 的 `match` 加三列（如上表）；(6) `root_cost`（`:330`）**不改**——它只加 `kind == Settle`，`HoldSettle` 自然不計，子樹的實際花費已由子 claim 自己 budget 的 `Settle` 計入，不重複；(7) 既有 Overspend 檢查（`:275`～`:285`，以 `balance()` 的 reserved＋settled 對 limit）不改，因 (5) 而自動涵蓋 hold。`LedgerError` 不新增變體。

**Overspend 論證**：父 budget 在任何時刻的 committed＝父自己 job 的 (reserved＋settled)＋未結算 hold 的 held＋已結算 hold 的 settle。Hold 寫入時受 Overspend 檢查；子 claim 的 budget limit＝held，子 job 的花費受子 budget 的既有 Overspend 約束（≤ held）；`HoldSettle` 只把 held 的一部分從 reserved 移到 settled（committed 不變），`HoldRelease` 只減少 committed；而 `HoldSettle` 只在子樹沒有任何未終態 reservation 時才寫，且其後子 budget 被封存（0006 觸發器 `budget_ledger_child_hold_sealed`），所以結算後不可能再有子樹花費。⇒ 父的總支出（含子樹）永不超過父 limit，與結案時刻、job terminal 時刻的先後無關（F-BUD6）。

**持久化**：既有 `budget_ledger.kind` 的 CHECK（`0001_init.sql:329`）只允許六個值，0006 不改既有表，所以 hold 類列寫在 0006 新表 `budget_holds`（§4.13 第 7b 節）。store 的 `load_ledger`（`facts.rs:1084`）改為 `budget_ledger` 與 `budget_holds` 的 UNION（依 `seq, entry_id` 排序）；`insert_ledger_entry_tx`（`write.rs:7429`）依 kind 分流到兩表；**write.rs 所有 `ledger_apply` 呼叫點都經 `load_ledger` 取 history**（`write.rs:3161`、`:3182`、`:3231`、`:5466`、`:5514`、`:5577`、`:5725`、`:5773`、`:5821`、`:5857`），因此全部自動計入 hold；`next_step.rs:5009` 以 `balance()` 判 remaining、讀 `ClaimFacts` 的 ledger（同一 `load_ledger`），同樣自動計入（§13.5 第 10、11、19 列）。只讀 `budget_ledger` 的其他查詢（`facts.rs:2817`、`write.rs:3467` 只算 api scope；`facts.rs:3125`、`:3133` 以 JOIN jobs 算 job 的 settle）不需要也不得計入 hold。

**Core 檢查點**（子樹全部結算後才退回）：Core 每 tick 的 reconcile 段（`core_loop.rs`，WP7 預留掛點、WP16 實作）以 store 查詢列出「hold 未 HoldSettle 且子 claim 已結案」者，對每筆開 IMMEDIATE 交易：重讀 → `hold_settlement_for` → Ok 則同一交易寫 `HoldSettle`（金額＝子樹 settle 合計）與 `HoldRelease`（餘額），兩筆都先過 `ledger_apply`；`SubtreeReservationOpen` 等 → 不寫、下一 tick 重判；r6（N9）：`HoldAlreadySettled` → 視為完成、不寫；`HoldMissing` → 不寫、**不視為完成**、立即出 doctor `ChildHoldPending`（原因 `hold_missing`）——檢查點的 store 查詢只列「有 `hold` 列而無 `hold_settle` 列」者，所以正常路徑不會遇到 `HoldMissing`，遇到即代表資料不一致；子 claim 結案超過 1 小時仍未結算 → doctor `ChildHoldPending`（含原因）。子 claim 結案交易本身**不再**做任何預留轉換（r4 的「結案交易 release＋reserve child-spent」刪除）。父 claim 結案不阻擋於子 hold；父 reject 級聯（§11.2 第 6 點）之後 hold 照樣等子樹終態才結算。

**單元測試**（WP1，皆在 `budget.rs` 的 `mod tests` 追加；**既有 11 個測試的函式本體與斷言一字不改**，F-BUD4 以 diff 守護）：F-BUD1（10×9 轉移矩陣逐格）、F-BUD2（Overspend 含 hold）、F-BUD3（`root_cost` 不計 HoldSettle）、F-BUD5（`hold_settlement_for` 各拒絕原因與金額）；store／Core 層 F-BUD6～F-BUD8（§12.2）。

### 4.4 介入、ops 稽核、witness（`intervention.rs`，新模組）

```rust
/// 介入分類表 m5-taxonomy-1（Q-A4 (a)：L2331 母表＋L2455 補充）。前九種計入；後四種不計入但必須記錄。
/// 凍結後 enum、SQL CHECK 與 counted_intervention_kinds() 不得改（改＝新 revision＋新 cohort）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum InterventionKind {
    ManualRetry,           // L2331 手動重試（含額度耗盡或限流後的手動續跑）
    ManualAgentSwitch,     // L2331 手動換 agent／模型
    Takeover,              // L2331 接手
    ManualGitFix,          // L2331 手動修 git
    DataSupplement,        // L2331 補資料（含憑證修復、sync-creds）
    BreakGlass,            // L2331、L1936～L1938
    ForcedReconcile,       // L2455
    BypassOverride,        // L2455
    MalfunctionDecision,   // L2455：因 Thala malfunction 新增的 Decision；必須綁 decision
    Submission,            // 不計入：提交 claim
    FinalApproval,         // 不計入：最終核准
    SpecQuestionAnswer,    // 不計入：spec 本來就要問的判斷
    UnqualifiedReapproval, // 不計入：P4 未 qualified 時的重新核准（L2723）
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum InterventionSourceKind {
    MainAgentDeclared,           // thala intervene record
    ClassifiedFromOperatorAction,// thala intervene unclassified --classify（對應 ops.jsonl 的 op_id）
    DetectedByWitness,           // witness 不符時自動寫入（kind=BreakGlass、actions={DirectDb}）
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum InterventionActionKind {
    DirectDb,        // 直接改 SQLite（X3 違反）
    DirectState,     // 直接改 /state 其他檔（X3 違反）
    DirectWorkspace, // 直接改 worktree／job HOME／isolation（X3 違反）
    ManualGit,       // 在受管 repo 手動 git 操作
    ManualRestart,   // 手動重啟 daemon／容器
    CliOnly,         // 只用 Thala CLI
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct InterventionRecord {
    pub id: String,                                // "int-<seq>"
    pub claim: Option<ClaimId>,                    // 只有 BreakGlass 可為 None
    pub freeze: Option<Digest>,                    // 記錄當下 active 凍結；None 不進 cohort 計數
    pub taxonomy_revision: String,
    pub kind: InterventionKind,
    pub source: InterventionSourceKind,
    pub actions: BTreeSet<InterventionActionKind>, // BreakGlass 必須非空
    pub detail: NonEmptyString,
    pub decision: Option<DecisionId>,              // MalfunctionDecision 必填；--answer 時同交易寫 origin=manual_recovery 的 decision
    pub op_id: Option<String>,                     // 對應 ops.jsonl
    pub signoff: Option<String>,                   // r2：source=ClassifiedFromOperatorAction 且 kind 為四個不計入類時必填（SQL CHECK）
    pub detection_key: Option<String>,             // r3（finding 2）：source=DetectedByWitness 時必填、其他來源必為 None（SQL CHECK）；唯一索引去重（格式見 §4.13 第 4 節）
    pub occurred_unix: u64,                        // r5（finding 4、6）：事件實際時刻；自動列＝偵測時刻；主 agent 宣告列由 CLI --occurred 必填；≤ recorded_unix（SQL CHECK）
    pub recorded_unix: u64,
    pub recorded_seq: Seq,
}

/// r2（finding 23）：witness 誤報的 owner 沖銷；只能指向 source=DetectedByWitness 的列；原列保留，報表另列。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct InterventionRetractionRecord {
    pub intervention: String,
    pub signoff: String,       // subject=WitnessRetraction
    pub reason: NonEmptyString,
    pub recorded_unix: u64,
    pub recorded_seq: Seq,
}

/// r4（m5-owner-8）：break-glass 恢復後必開的 bug issue（L1936「補 bug claim」以開 issue 實現，§0.4 C-15）。
/// 所有 break-glass 都需要（claim 已綁或為 None；含 witness 自動列，已經 owner 沖銷者除外）；多筆可指向同一 issue。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct InterventionFollowUpRecord {
    pub intervention: String,
    pub issue: CohortItemKey,   // repo 必須是凍結的 source_repo（凍結期間由觸發器強制）；issue＝十進位正整數
    pub recorded_unix: u64,
    pub recorded_seq: Seq,
}

/// r4（m5-owner-8）：follow-up issue 的 forge 唯讀讀回判定；只有 Verified 不阻擋定稿。
/// r5（finding 4、7；m5-owner-21）：判定改以 follow_up_issue_checks 的快照為準，並加標記、作者、事件時刻與新鮮度檢查。
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FollowUpIssueVerdict {
    Verified,                  // 存在、不是 PR、作者在白名單、title／body 含本筆標記、created ≥ occurred_unix − 300、讀回不超過 max_age
    Missing,                   // 沒有 follow-up 列
    NotFound,                  // forge 回 404／410
    NotAnIssue,                // 是 pull request
    CreatedBeforeIntervention, // created < occurred_unix − 300（拿舊 issue 充數）
    Unverifiable,              // 從未取得任何 HTTP 回應（無 token、budget 耗盡、forge 不可用；fail-closed：不得當 Verified）
    MarkerMissing,             // r5：title／body 不含 follow_up_issue_marker(本筆 id)（空殼 issue、他筆的 issue、事後被編輯移除標記）
    AuthorNotAllowed,          // r5：user.login 不在凍結的 follow_up_issue_authors
    Moved,                     // r5：回應的 repository_url 不是登記的 repo（轉移、改名；301 或被 gh 跟隨的轉址）
    Stale,                     // r5：可用的最近一次 HTTP 回應早於 now − follow_up_check_max_age_secs
}

/// r5（finding 3、7）：follow_up_issue_checks 的 fetch 欄。
/// r6（N2）：issue 讀回一律無條件請求（不送 If-None-Match），刪除 NotModified；NoToken／BudgetExhausted 從不寫列
/// （未發請求時 forge worker 不服務該請求、請求維持 pending，§6.5 第 4 點），一併刪除。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FollowUpFetchKind {
    Fetched,          // 200，repository_url 與 number 皆與登記相符；欄位由本次回應解析
    NotFound,         // 404／410
    Moved,            // 200，但 repository_url 或 number 與登記不符（轉移、改名；含被 gh 跟隨的 301）
    ForgeUnavailable, // 已發請求但無可判定的回應：gh 失敗／逾時、403、429、5xx、200 但 body 不合 schema、非預期的 304
}

/// r5（finding 3、4、7；m5-owner-21）：forge worker 代取的 follow-up issue 讀回快照（0006 follow_up_issue_checks 一列；append-only）。
/// report 不持有 token、只讀本表；issue 的 title／body 原文不入庫，只存標記集合與 digest。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FollowUpIssueCheckRecord {
    pub check_id: String,              // "fic-<seq>"
    pub issue: CohortItemKey,          // (repo, issue)
    pub request: String,               // forge_refresh_requests.request_id（object_key＝"issue:<repo>#<n>"）
    pub fetch: FollowUpFetchKind,
    pub http_status: Option<u16>,      // r6：ForgeUnavailable 時 None；Fetched／Moved 為 200；NotFound 為 404／410
    pub is_pull_request: Option<bool>, // 回應含 pull_request 欄 → true（本欄至 body_digest：Fetched／Moved 時 Some，其餘 None）
    pub created_unix: Option<u64>,     // created_at（RFC 3339 → unix）
    pub author_login: Option<String>,  // user.login
    pub state: Option<String>,         // "open"／"closed"
    pub markers: BTreeSet<String>,     // r6（N7）：follow_up_issue_markers(title ＋ "\n" ＋ body)（完整比對規則見該函式）；非 Fetched／Moved 為空
    pub body_digest: Option<Digest>,   // Digest::of(title ＋ "\n" ＋ body)
    pub etag: Option<String>,
    pub checked_unix: u64,
    pub recorded_seq: Seq,
}

/// r6（N2）：forge worker 對 issue key 一次 HTTP 回應的可判定部分——`ForgeFetchRecord.issue`（thala-daemon `github.rs:31`，additive 欄）的載體；
/// 只在記憶體內，由 store 入口 record_forge_issue_response 轉成 follow_up_issue_checks 一列。title／body 原文不在本結構。
/// 只在 HTTP 200（且 body 合 schema）、404、410 時產生；其他狀態 ForgeFetchRecord.issue 為 None。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ForgeIssueRecord {
    pub http_status: u16,               // 200／404／410
    pub repository_url: Option<String>, // 本欄至 body_digest：200 時皆 Some，404／410 時皆 None
    pub number: Option<u64>,
    pub is_pull_request: Option<bool>,  // 回應含 pull_request 欄 → true
    pub created_unix: Option<u64>,      // created_at（RFC 3339 → unix）
    pub author_login: Option<String>,   // user.login
    pub state: Option<String>,          // "open"／"closed"
    pub markers: BTreeSet<String>,      // follow_up_issue_markers(title ＋ "\n" ＋ body)；404／410 時為空
    pub body_digest: Option<Digest>,    // Digest::of(title ＋ "\n" ＋ body)
}

// thala-daemon `github.rs:31` ForgeFetchRecord additive（r6，N2；§13.5 第 20 列；既有三欄與其 derive 不變）：
pub struct ForgeFetchRecord {
    pub response: ForgeResponseKind,
    pub etag: Option<String>,
    pub body: Option<SnapshotBody>,     // 既有：pr:／provider:github 的 snapshot；issue key 恆 None
    pub issue: Option<ForgeIssueRecord>, // r6：只有 issue key 的 200／404／410 為 Some；pr:／provider:github 恆 None
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, thiserror::Error)]
#[serde(rename_all = "snake_case")]
pub enum InterventionError {
    #[error("介入種類不在凍結的分類表")]
    KindNotInTaxonomy,
    #[error("分類表版本與凍結不符")]
    TaxonomyMismatch,
    #[error("break-glass 必須列出實際動作")]
    BreakGlassWithoutActions,
    #[error("非 break-glass 介入必須指定 claim")]
    ClaimRequired,
    #[error("malfunction decision 必須綁定 decision")]
    DecisionRequired,
    #[error("follow-up 只能接在 break-glass 之後")]
    FollowUpNotBreakGlass,
    #[error("follow-up issue 必須在凍結的 source_repo")]
    FollowUpRepoMismatch, // r4（m5-owner-8）
}

/// host ops.jsonl 的一行（thala-ctl main() 分派前追加；報表時唯讀匯入）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct OperatorActionRecord {
    pub op_id: String,                    // "<unix_ms>-<seq>"
    pub at_unix_ms: u64,
    pub command: String,                  // 子命令名，例 "exec submit"、"sync-creds"、"exec-root m5 gc-readback"
    pub flag_names: Vec<String>,          // 只記旗標名，不記值、不記 stdin
    pub mutating: bool,
    pub claim: Option<String>,
    pub declared_purpose: Option<String>, // 例 "gc_readback"、"uid_probe"、"c7_injection"；r2：由 thala-ctl 依命令固定對應產生，不收操作者輸入
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub preflight_digest: Option<String>, // （實作期修訂，見 §4.15a WP4）只在 `exec trial freeze install --file /etc/thala/…` 列：凍結目錄最新 preflight 證據的 sha256；None 不序列化，hash payload 只在有值時含此鍵，舊列與鏈不變
    pub prev_hash: String,                // hash 鏈（前一行 sha256）
    pub hash: String,
}

/// r2（finding 4；凍結內容 command_map 的一列）：ops 命令 → 候選介入種類。
/// 判定：同一命令（＋旗標名集合）只對應一個不計入種類 → 自動 NotCounted；候選含計入種類或命令未列 → 預設計入，
/// 主 agent 只能在 kinds 內選；選不計入種類必須附 owner 簽註（subject=NotCountedClassification）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CommandClassRecord {
    pub command: String,               // 例 "exec submit"、"exec decide"、"exec cancel"、"sync-creds"
    pub flag_names: Vec<String>,       // 所需旗標子集；空＝不看旗標，匹配時取旗標數最多者（實作期修訂，見 §4.15a WP5）
    pub kinds: BTreeSet<InterventionKind>,
}

/// r2（finding 7）：host ops 鏈頭的容器內簽收；hook 先做唯讀能力握手，未取得確切 token 時留 pending、下次 exec／exec-root 前依序補簽（實作期修訂，見 §4.15a WP5）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct OpsChainReceipt {
    pub op_id: String,
    pub head_hash: String,   // 該行的 hash（sha256 hex）
    pub received_unix: u64,  // daemon 時鐘
    pub received_seq: Seq,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OperatorActionClassKind {
    Counted,      // 已對應到計入的介入列，或映射表只給計入種類且已分類
    NotCounted,   // 映射表唯一不計入（submit；decide 且 op_id 對到 final_approval／derived_approval）、thala-ctl 固定宣告用途，或帶 owner 簽註的人工不計入
    Unclassified, // 必須由主 agent 依映射表分類，否則阻擋定稿；報表在定稿前以「計入」暫計
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OperatorAuditVerdict {
    Clean,
    Unclassified { op_ids: Vec<String> },
    ChainBroken { at_op_id: String },
    Missing, // ops.jsonl 不存在、不可讀或為空（fail-closed：不得當 Clean；實作期修訂，見 §4.15a WP5）
}

/// append-only 表的筆數證人（store API 同交易維護；直接 SQL 不會更新它）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct StateWitnessRecord {
    pub table: String,
    pub expected_rows: u64,
    pub rowid_gap: Option<u64>, // r3（finding 1）：基線 max(rowid)−count(*)；None＝不檢查（INTEGER PRIMARY KEY 或無 DELETE 守衛的表）
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WitnessMismatchKind {
    RowsAdded,      // 疑似直接 INSERT
    RowsRemoved,    // 觸發器之外的刪除路徑
    CounterMissing, // 表在清單內但無計數列
    RowidGapGrew,   // r3（finding 1）：max(rowid)−count(*) 大於基線＝直連 INSERT OR REPLACE（筆數不變）
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WitnessVerdict {
    Consistent,
    Mismatch { table: String, kind: WitnessMismatchKind, expected: u64, actual: u64 },
    // r2（finding 7）：
    // r3（finding 1、2）：原 UnattestedUpdate；直接 INSERT／UPDATE／DELETE（含 REPLACE）可變表；殘差＝observed−attested−retracted ≠ 0
    UnattestedMutation { table: String, row_id: i64, observed: u64, attested: u64, retracted: u64 },
    TriggerSetDrift { missing: Vec<String>, unexpected: Vec<String> },           // sqlite_master 觸發器集合 ≠ schema.rs TRIGGERS；r3：缺少或多出任一個皆是（finding 4）
    WorktreeChanged { job: JobRef, from: JobCheckpointKind, to: JobCheckpointKind },// agent 結束後、harvest 前 worktree 被改
    OpsReceiptMismatch { op_id: String },                                          // 已簽收的 ops 行被改寫或刪除
}

/// r2（finding 7）：mutation_audit 的一列（只由觸發器寫入）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MutationAuditRecord {
    pub audit_id: i64,                // r3：排序鍵（取代牆鐘）
    pub table: String,
    pub row_id: i64,
    pub op: MutationOpKind,           // r3（finding 1）
    pub kind: MutationAuditKind,
    pub facts_seq_hint: Option<Seq>,  // r3（finding 5）：觸發當下讀到的 sequence.next；只作對照，不作時間
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MutationAuditKind {
    Observed, // 主 schema 的 <t>_mutation_audit_{insert,update,delete}（任何連線的寫入都會觸發）
    Attested, // store API 連線的 TEMP 觸發器 <t>_mutation_attest_{insert,update,delete}（只有經 install_mutation_attest 的連線才有）
}

/// r3（finding 1）：被稽核的寫入種類。
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MutationOpKind {
    Insert, // 含 INSERT OR REPLACE 的插入半部（recursive_triggers=OFF 時隱含刪除不留列）
    Update, // 含 UPSERT 的衝突分支
    Delete,
}

/// r3（finding 2）：可變表稽核誤報的 owner 沖銷（與 InterventionRetractionRecord 同型）；原列保留，只扣差額。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MutationAuditRetractionRecord {
    pub table: String,
    pub row_id: i64,
    pub through_audit_id: i64,  // 沖銷上限為偵測鍵內最新未成對 observed 的 audit_id；同一列的下一次沖銷必須更大（實作期修訂，見 §4.15a WP5）
    pub observed_count: u64,    // through 時點該列 observed 數（SQL 觸發器核對）
    pub attested_count: u64,    // 同上 attested 數；observed_count > attested_count
    pub intervention: String,   // 綁定的 DetectedByWitness 介入列（detection_key 以 mutation:<表>:<row_id>: 開頭，且已有 InterventionRetractionRecord）
    pub signoff: String,        // subject=WitnessRetraction（與介入列沖銷同一份簽註）
    pub reason: NonEmptyString,
    pub recorded_unix: u64,
    pub recorded_seq: Seq,
}

/// r3（finding 5）：mutation_audit 的保留彙總；只涵蓋全部成對、不含最新列、不重疊的範圍；無 active 凍結時才可建立。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MutationAuditRollupRecord {
    pub first_audit_id: i64,
    pub last_audit_id: i64,
    pub row_count: u64,
    pub per_table: BTreeMap<String, u64>, // 各表列數
    pub rows_digest: Digest,               // 範圍內各列 (audit_id, table, row_id, op, kind) 正規化序列的 sha256
    pub recorded_unix: u64,
    pub recorded_seq: Seq,
}

/// r2（finding 7、14）：job 生命週期上的檢查點（探針與 worktree 摘要共用）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum JobCheckpointKind {
    BeforeAgent,   // agent 程序啟動前
    AgentExited,   // agent 程序樹結束、harvest 交易開始前
    BeforeHarvest, // harvest 讀取 worktree 之前一刻（只用於 worktree 摘要）
}

/// r2（finding 7）：worktree HEAD 與內容摘要（tree_digest＝以暫存 index 對整個工作樹（含未追蹤、不含 .git）write-tree 後的 sha256）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WorktreeDigestRecord {
    pub job: JobRef,
    pub checkpoint: JobCheckpointKind,
    pub head_commit: String,
    pub tree_digest: String,
    pub recorded_unix: u64,
    pub recorded_seq: Seq,
}

pub fn counted_intervention_kinds() -> Vec<InterventionKind>; // 前九種，依宣告順序
pub fn not_counted_intervention_kinds() -> Vec<InterventionKind>; // 後四種（r2：人工歸類到這四種需 owner 簽註）
pub fn validate_intervention(record: &InterventionRecord, freeze: Option<&MeasurementFreezeRecord>) -> Result<(), InterventionError>;
/// X3「直接 DB/state/workspace 救援＝0」：任一列含 DirectDb／DirectState／DirectWorkspace 即違反（已經 owner 沖銷的 witness 列除外）。
pub fn violates_direct_rescue(record: &InterventionRecord, retracted: &BTreeSet<String>) -> bool;
/// r5（取代 r4 簽章；finding 4、7）：checks＝該 (repo, issue) 的全部讀回，依 recorded_seq 排序。取「最近一筆有 HTTP 回應者」
/// （ForgeUnavailable 不覆蓋較早的回應，避免定稿被 GitHub 一時不可用綁住；r6：未發請求時不寫列）；沒有任何回應 → Unverifiable。
/// 對該回應依序判：NotFound → Moved → NotAnIssue → AuthorNotAllowed → CreatedBeforeIntervention（以 intervention.occurred_unix − 300）
/// → MarkerMissing → Stale（checked_unix < now − max_age_secs）→ Verified。
pub fn follow_up_issue_verdict(record: Option<&InterventionFollowUpRecord>, intervention: &InterventionRecord,
    checks: &[FollowUpIssueCheckRecord], authors: &BTreeSet<String>, max_age_secs: u64, now: u64) -> FollowUpIssueVerdict;
/// r5：本筆 break-glass 的 issue 標記 "thala-int:<intervention id>"（例 "thala-int:int-42"）；`intervene follow-up` 印出建議的 issue 文字。
pub fn follow_up_issue_marker(intervention: &str) -> String;
/// r6（N7）：從 issue 文字抽出全部標記。規則：對每個 "thala-int:" 出現處，其前一字元必須不在 [a-z0-9-]（或為文字開頭）；
/// 其後取**最長**的 [a-z0-9-] 連續字元為 id，id 必須完整符合 "int-" ＋ 無前導 0 的十進位正整數；結果為 "thala-int:" ＋ id。
/// 判定以集合成員比對 follow_up_issue_marker(id)：文字 "thala-int:int-42" 只產生 "thala-int:int-42"，不會同時成立 "thala-int:int-4"；
/// "xthala-int:int-4"、"THALA-INT:int-4"、"thala-int:int-04"、"thala-int:int-4x" 皆不產生標記；"(thala-int:int-4)"、"thala-int:int-4." 產生 "thala-int:int-4"。
pub fn follow_up_issue_markers(text: &str) -> BTreeSet<String>;
/// r6（N2）：一次 forge 回應 → follow_up_issue_checks 的 (fetch, http_status)；repo、issue 取自 object_key（＝登記值）。
/// Fresh＋record Some(200)：repository_url 去掉 "https://api.github.com/repos/" 前綴後與 repo 以 ASCII 不分大小寫相等、且 number == issue
/// → (Fetched, Some(200))，否則 (Moved, Some(200))；NotFound＋record Some(404|410) → (NotFound, Some(該狀態))；
/// 其餘（record 為 None 的 Fresh、Malformed、Transport、Forbidden、TooManyRequests、NotModified）→ (ForgeUnavailable, None)。
pub fn follow_up_fetch_kind(repo: &str, issue: u64, response: &ForgeResponseKind, record: Option<&ForgeIssueRecord>)
    -> (FollowUpFetchKind, Option<u16>);
/// r5（finding 6）：readiness 的「一次 break-glass 事件」＝未沖銷 break-glass 列依 occurred_unix 排序後，相鄰差 ≤ gap_secs 的最大列群
/// （單鏈結）；與列的粒度（拆成多列或 actions 多值合成一列）無關。回傳每個事件的 intervention id 集合。
pub fn break_glass_events(rows: &[InterventionRecord], retracted: &BTreeSet<String>, gap_secs: u64) -> Vec<BTreeSet<String>>;
/// r2：decision_kind＝以 op_id 對到 decision_clock→decisions.kind 的結果（無則 None）。
pub fn classify_operator_action(action: &OperatorActionRecord, command_map: &[CommandClassRecord],
    decision_kind: Option<DecisionKind>) -> OperatorActionClassKind;
/// r2：候選種類（映射不唯一或未列 → 全部計入種類＋（需簽註的）四個不計入種類）。
pub fn candidate_intervention_kinds(action: &OperatorActionRecord, command_map: &[CommandClassRecord]) -> BTreeSet<InterventionKind>;
pub fn operator_audit_verdict(actions: &[OperatorActionRecord], classified_op_ids: &BTreeSet<String>) -> OperatorAuditVerdict;
/// r3：actual 的值＝(count(*), max(rowid))；rowid_gap 為 Some 者另比 max(rowid)−count(*)。
pub fn witness_verdict(expected: &[StateWitnessRecord], actual: &BTreeMap<String, (u64, u64)>) -> Vec<WitnessVerdict>;
/// r2：每個 (table, row_id) 的 observed 數必須等於 attested 數；r3：再扣除 through_audit_id 最大一列沖銷的
/// (observed_count − attested_count)，殘差 ≠ 0 → UnattestedMutation（同一 rowid 可能重用，以差額總和判定）。
pub fn mutation_audit_verdict(rows: &[MutationAuditRecord], retractions: &[MutationAuditRetractionRecord]) -> Vec<WitnessVerdict>;
/// r3（finding 2）：自動介入列的去重鍵（§4.13 第 4 節格式）；Consistent → None。
/// epoch 為該表已沖銷或已 confirm 的 witness／rowid 自動列數；mutation 傳最後未成對 observed 的 audit_id，缺此值不產生鍵（實作期修訂，見 §4.15a WP5）。
pub fn detection_key_for(verdict: &WitnessVerdict, epoch: i64, unpaired_audit_id: Option<i64>) -> Option<String>;
/// r3（finding 5）：與 SQL 觸發器 mutation_audit_rollups_balanced_only 同義（store 先算，觸發器再核）。
pub fn rollup_range_eligible(rows: &[MutationAuditRecord], first: i64, last: i64, max_audit_id: i64, freeze_active: bool) -> bool;
/// r2：同一 job 的 AgentExited 與 BeforeHarvest 摘要必須相同；缺任一 → WorktreeChanged（fail-closed）。
pub fn worktree_digest_verdict(rows: &[WorktreeDigestRecord]) -> Vec<WitnessVerdict>;
/// r2：重算 ops.jsonl 每個已簽收 op_id 的行 hash，必須等於 receipt.head_hash。
pub fn ops_receipt_verdict(actions: &[OperatorActionRecord], receipts: &[OpsChainReceipt]) -> Vec<WitnessVerdict>;
```

### 4.5 時鐘、報表、價格、對照組、稽核、cleanup（`measurement.rs`）

```rust
/// Core 第一次在某 claim 的下一步看到 Question::FinalApproval(ship)（next_step.rs:1771）時寫入；之後不改。
/// 等待結束＝之後第一筆 final_approval／derived_approval／reject decision 的 decision_clock.decided_unix。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ApprovalWaitRecord {
    pub claim: ClaimId,
    pub ship_candidate: ShipCandidateId,
    pub opened_unix: u64,
    pub opened_seq: Seq,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ClaimClockView {
    pub claim: ClaimId,
    pub submitted_unix: Option<u64>,   // claim_clock
    pub closure_unix: Option<u64>,     // 既有 claims.closure_unix（0002_m2.sql:31）
    pub approval_wait_secs: u64,       // r2：已套 approval_wait_cap_secs 的可扣等待
    pub suspended_secs: u64,           // r2：只計 cause=EnvelopeTrialUsage 的暫停
    pub raw_wall_secs: Option<u64>,    // 不扣任何等待；r2：Timeout 一律以此判定（Q-E2）
    pub adjusted_wall_secs: Option<u64>, // r2：依凍結的 wall_clock_policy／suspension_clock 扣除、總扣除 ≤ deduction_total_cap_secs；只報不判；任一時間戳缺 → None
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CohortOutcomeKind {
    Merged,       // done 且有 MergeReceipt
    Rejected,     // reject（merge success 分子不含）
    Withdrawn,    // reject 且 decided_by 以 "cancel-" 起頭（write.rs:7589；原因沿用必填 --reason）；r2：需 owner 簽註，X7 一律當失敗
    Timeout,      // raw_wall_secs > wall_limit_secs（失敗，進分母；r2：不看 adjusted）
    Open,         // 出報表時未終態；--finalize 時必須為 0
    Unmeasurable, // 時間戳缺失（失敗，進分母）
}

/// 每個 work item 一列（同 CohortItemKey 的多張 claim 併入；介入累加；outcome 取最後一張；r2：首張結果另列）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CohortItemView {
    pub item: CohortItemKey,
    pub claims: Vec<ClaimId>,                   // 根 claim（parent 為 None），依 submitted_unix 排序；決定 outcome／first／reopen
    pub child_claims: Vec<ClaimId>,             // r4（m5-owner-13）：Core 建立的子 claim；只累加介入與成本，不另成 work item
    pub outcome: CohortOutcomeKind,             // 最後一張
    pub first_claim_outcome: CohortOutcomeKind, // r2（finding 9）：第一張 claim 的結果；重開不得覆蓋
    pub reopen_count: u32,                      // r2：claims.len() − 1
    pub clocks: Vec<ClaimClockView>,
    pub raw_wall_secs: Option<u64>,             // r2：各 claim raw 之和；任一 None → None
    pub adjusted_wall_secs: Option<u64>,        // r2：各 claim adjusted 之和；只報
    pub interventions: Vec<InterventionRecord>, // 明細（R7）
    pub counted_interventions: u32,             // r4（m5-owner-8）：只含本 item 根與子 claim 綁定的計入介入；claim=None 的 break-glass 不計
    pub distinct_counted_kinds: u32,
    pub first_review_pass: Option<bool>,
    pub review_rounds: u32,
    pub rework_attempts: u32,                   // builder attempt 數 − 1 的總和
    pub cost: NormalizedCostRecord,
    pub regression_found: Option<bool>,         // 實作期修訂，見 §4.15a WP6：資料未判定時為 None；window=0 時按既有結果與 outcome 限定補 Some(false)
}

/// 統計 JSON 保留 p90；report.md 不輸出 p90／median（實作期修訂，見 §4.15a WP6）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct StatSummaryView {
    pub n: u32,
    pub mean_milli: u64,
    pub median_milli: u64,
    pub p90: u64,                    // nearest-rank：第 ceil(0.9·n) 小
    pub worst_decile: Vec<u64>,      // 最大的 ceil(0.1·n) 個值（n=8 時 1 個）
    pub worst_decile_mean_milli: u64,
    pub max: u64,
}

/// 每模型一列（S-37）；按次計價者（copilot premium request）填 per_request_micros。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PriceRecord {
    pub agent_model: AgentModel,
    pub input_micros_per_mtok: u64,
    pub output_micros_per_mtok: u64,
    pub cache_read_micros_per_mtok: u64,
    pub cache_write_micros_per_mtok: u64,
    pub per_request_micros: Option<u64>,
}

/// docs/m5-exit/price-table.json；不入 DB，digest 寫入凍結（Q-A7 (a)：API 公開牌價、標日期）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PriceTableRecord {
    pub revision: String,
    pub effective_date: String, // YYYY-MM-DD
    pub currency: String,       // "USD"
    pub entries: Vec<PriceRecord>, // agent_model 不得重複
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct NormalizedCostRecord {
    pub micros: u64,
    pub estimated_jobs: u32, // usage 不可觀測、以預留上限計價的 job 數（寧高估）
    pub unpriced_jobs: u32,  // 價格表無此 AgentModel 的 job 數；> 0 → 成本面不可判且阻擋定稿
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ArmKind {
    Thala,
    DirectSubagent,
}

/// docs/m5-exit/control-group/<pair>.json 的一筆（schema revision m5-control-1；不入 DB，Q-B9 (a)）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ControlSampleRecord {
    pub pair: CohortItemKey,
    pub arm: ArmKind,
    pub agent_model: AgentModel,     // 與 Thala builder 同 tier（Q-A5 (a)）
    pub reviewer: AgentModel,        // 同一獨立 reviewer 模型複驗（比照 L2437）
    #[serde(default)]
    pub control_issue: Option<u64>,  // 實作期修訂，見 §4.15a WP6：相鄰 issue 配對時的對照臂 issue；缺欄相容舊樣本
    pub usage_source: UsageSourceKind, // r2（finding 11）：budget.rs:103 既有型別；Unobservable 時與 Thala 臂同樣以預留上限計價
    pub raw_usage_digest: String,    // r2：harness 事件原始檔（存 control-group/raw/）的 sha256；token 數由 pair-run 從它解析，不收自述
    pub size_bucket: String,         // r2：依凍結 size_rule_revision 由變更行數／檔數產生；只作分層
    pub harness_version: String,
    pub image_id: String,            // pair-run 一次性容器的映像（同 RC）
    pub base_commit: String,         // 與 Thala 臂起點相同
    pub started_unix: u64,
    pub finished_unix: u64,
    pub input_tokens: u64,
    pub output_tokens: u64,
    pub cache_read_tokens: u64,
    pub cache_write_tokens: u64,
    pub requests: u64,
    pub first_review_passed: bool,
    pub mergeable: bool,
    pub integration_gate_passed: bool, // r2：與 Thala 臂相同的整合 gate
    pub scratch_merged: bool,        // r2：在一次性容器的 scratch clone 以相同 strategy 本機 merge 成功（對應 Thala 臂 Merged）
    pub regression_found: Option<bool>,
    pub rework_rounds: u32,
    pub interventions: u32,
    pub load_avg_start_milli: u32,
    pub notes: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MergeBypassVerdict {
    Clean { checked_commits: u32 },
    Bypassed { foreign_commits: Vec<String> }, // first-parent 鏈上不等於任何 merge_intents 結果 commit 者
    TargetUnreadable,                          // fetch 失敗或 ref 不存在（不得當 Clean）
}

/// thala doctor --exit-gate 的輸出（X5 四個數字＋輔助計數）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CleanupGateView {
    pub orphan_worktrees: u32,           // 既有計算（cli.rs:1098、:1109）
    pub residual_local_branches: u32,    // 既有計算（cli.rs:1110）
    pub residual_temporary_refs: u32,    // §11.4 分類表中「計入」者
    pub candidate_refs_retained: u32,    // 依 §17F.7 保留（不計入 Cleanup Zero，L1719）
    pub candidate_refs_unaccounted: u32, // 結案 claim 名下、無保留理由也無回收紀錄者；必須為 0
    pub active_jobs: u32,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ExitGateVerdict {
    Pass,
    Fail { reasons: Vec<String> },
    RefusedActiveJobs, // active_jobs > 0 時不判定（退出 3）
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CohortReportView {
    pub freeze: Digest,
    pub superseded_freezes: Vec<Digest>,          // 作廢凍結 digest（不得挑選）
    #[serde(default)]
    pub superseded_cohorts: Vec<SupersededCohortView>, // 實作期修訂，見 §4.15a WP6：保留作廢 cohort 明細，與現行 items／統計分離；舊 JSON 缺欄時預設空集合
    pub rc_build_ids: Vec<BuildId>,               // 試跑中所有實際跑過的 build（R-04）
    pub build_cohorts: Vec<BuildCohortView>,      // r2（finding 21）：依 build-id 分組
    pub items: Vec<CohortItemView>,               // 依 CohortItemKey 排序
    pub lanes: Vec<(MeasurementLaneRecord, u32)>, // 每個 lane 與其 claim 數
    pub issue_events: Vec<CohortIssueEventRecord>,
    pub denominator: u32,                         // = items.len()；含所有 outcome
    pub merged: u32,                              // 最終 outcome＝Merged
    pub merged_first_claim: u32,                  // r2（finding 9）：first_claim_outcome＝Merged
    pub interventions: StatSummaryView,           // r4（m5-owner-8）：只含各 item 的 counted_interventions（不均攤 claim=None 的 break-glass）
    pub zero_intervention_milli: u32,             // r4：分子＝#(Merged 且 counted=0)，分母＝denominator（不再扣減）
    pub unattributed_break_glass: Vec<UnattributedBreakGlassView>, // r4（m5-owner-8）：claim=None 的 break-glass，只列不計
    pub follow_up_issues: Vec<(String, Option<CohortItemKey>, FollowUpIssueVerdict, Option<String>)>, // r4：每筆 break-glass 的 follow-up 與判定；r5：+判定所用的 check_id
    pub unattributed_non_direct: u32,             // r5（m5-owner-25、finding 5）：claim=None 且 actions 不含任何 Direct* 的 break-glass 數（未沖銷）；只揭露分布、不設門檻
    pub break_glass_events: u32,                  // r5（finding 6）：break_glass_events(...) 的事件數；readiness 門檻以此判定
    pub not_counted_ops: Vec<(String, InterventionKind)>, // r2（finding 4）：人工分類的不計入 op-id 與種類，型別不變
    pub not_counted_auto_ops: Vec<String>,            // WP6：自動判定不計入的 op_id（Submission／FinalApproval／declared_purpose；實作期修訂，見 §4.15a WP6）
    pub signoff_gaps: Vec<String>,                // r2：引用了但不存在、主題不符或非 owner commit 的簽註
    pub raw_wall_secs: StatSummaryView,           // r2：判定口徑
    pub adjusted_wall_secs: StatSummaryView,      // r2：只報
    pub cost_micros: StatSummaryView,
    pub control: Vec<ControlSampleRecord>,
    pub cost_ratio_milli: Option<u32>,            // None＝成本面不可判；X7 判定口徑，不含 judgment provider 成本（Q-F3 暫定）
    pub judgment_provider_cost_micros: u64,       // r4（m5-owner-14）：judgment_provider_calls.cost_micros 合計（試跑期間）
    pub cost_ratio_with_judgment_milli: Option<u32>, // r4：含 judgment provider 成本的比值，只報不判
    pub parallel_windows: Vec<ParallelWindowView>,
    pub reservation_audit: Vec<ReservationAuditView>,
    pub queue: Vec<QueueTelemetryView>,
    pub shadow: Vec<ShadowAuditView>,
    pub model_evidence: Vec<ModelEvidenceView>,
    pub operator_audit: OperatorAuditVerdict,
    pub witness: Vec<WitnessVerdict>,
    pub direct_rescue_violations: Vec<String>,
    pub break_glass_without_follow_up: Vec<String>,
    pub bypass: Option<MergeBypassVerdict>,
    pub target_identity_mismatches: u32,          // #1302（§7.5）
    pub restart_lost_jobs: u32,                   // §7.5
    pub throttle_events: u32,
    pub suspended_secs_total: u64,
    pub finalizable: bool,
    pub blockers: Vec<String>,                    // §7.2 定稿鎖逐項
}

/// r4（m5-owner-8）：claim=None 的 break-glass（含 witness／變更稽核／worktree 摘要自動寫入者）；只列報表、不計入平均介入與零介入率。
/// X3（Direct* 動作）與 readiness「反覆發生」門檻照樣計入（§6.5 第 2、7 點）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct UnattributedBreakGlassView {
    pub intervention: String,
    pub source: InterventionSourceKind,
    pub actions: BTreeSet<InterventionActionKind>,
    pub occurred_unix: u64,                    // r5
    pub recorded_unix: u64,
    pub direct: bool,                          // r5（m5-owner-25）：actions 含 DirectDb／DirectState／DirectWorkspace
    pub retracted: bool,                       // 已經 owner 沖銷（只有 DetectedByWitness 列可沖銷）
    pub follow_up: Option<CohortItemKey>,
    pub follow_up_verdict: FollowUpIssueVerdict, // retracted=true 時不要求 Verified
}

/// r2（finding 21）：同一 build-id 期間提交的 cohort item 與該 build 的 F-RC1 子集結果。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BuildCohortView {
    pub build: BuildId,
    pub promoted_unix: u64, // 顯示時間：RC 為 freeze.installed_unix；promotion 為 release_requests.processed_unix；0＝未記錄（顯示「未知」，不阻擋）
    pub items: Vec<CohortItemKey>, // 實作期修訂，見 §4.15a WP6：以根 claim created_seq 落在全域序號區間分組，不依時間戳猜測
    pub rc_subset_passed: Option<bool>, // None＝未跑；最後一個 build 必須為 Some(true) 才可定稿
}

/// 作廢凍結的 cohort；保留明細，且不計入現行 cohort 的統計（實作期修訂，見 §4.15a WP6）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SupersededCohortView {
    pub freeze: Digest,
    pub superseded_seq: u64,
    pub reason: String,
    pub items: Vec<CohortItemView>,
}

/// r2：回傳 (raw, adjusted)。raw＝closure（或 now）− submitted；adjusted 只扣上限內的最終核准等待
/// 與 cause=EnvelopeTrialUsage 的暫停，且總扣除 ≤ deduction_total_cap_secs。任一必要時間戳缺 → (None, None)。
pub fn wall_time_secs(submitted: Option<u64>, closure: Option<u64>, now: u64,
    waits: &[(u64, Option<u64>)], suspensions: &[(SuspensionCauseKind, u64, Option<u64>)],
    freeze: &MeasurementFreezeRecord) -> (Option<u64>, Option<u64>);
/// r4（m5-owner-8）：r2 的 attribute_unbound_intervention 刪除；claim=None 的 break-glass 一律進未歸屬區（只列不計）。
pub fn unattributed_break_glass(records: &[InterventionRecord], retracted: &BTreeSet<String>,
    follow_ups: &[InterventionFollowUpRecord], verdicts: &BTreeMap<String, FollowUpIssueVerdict>) -> Vec<UnattributedBreakGlassView>;
pub fn stat_summary(values: &[u64]) -> Option<StatSummaryView>; // 空集合回 None
pub fn normalized_cost(usage: &[UsageRecord], reserve_upper: &[(JobRef, Units)], table: &PriceTableRecord) -> NormalizedCostRecord;
pub fn merge_bypass_verdict(first_parent_chain: Option<&[String]>, thala_merge_results: &BTreeSet<String>) -> MergeBypassVerdict;
pub fn cleanup_gate_verdict(view: &CleanupGateView) -> ExitGateVerdict;
pub fn finalize_blockers(report: &CohortReportView, freeze: &MeasurementFreezeRecord, now: u64) -> Vec<String>;
```

### 4.6 並行上限、並行時段、預留對帳、queue 觀測（`resource.rs` 檔尾、`measurement.rs`）

```rust
/// daemon 設定的硬上限（C-1；r2：Q-B7 (b)、Q-E9）。實際上限＝min(本設定, 所有 active claim 授權的最小值)。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ConcurrencyLimitRecord {
    pub global: u32,                                // 暫定 3（Q-A10 (b)）
    pub default_per_subscription: u32,              // 暫定 3
    #[serde(default)]
    pub per_subscription: BTreeMap<String, u32>,    // 鍵＝HarnessCommandTable.subscription
    #[serde(default)]
    pub per_provider: BTreeMap<ProviderKind, u32>,  // 暫定 google_vertex 2、anthropic 3（S-08）
}

/// 回傳 (global, per_subscription, per_provider) 的實際上限。r2（finding 17）：auths＝目前所有 active claim（含正在派工者）的授權，
/// 每一維取 min(設定, 各授權值的最小值)；limits=None 時只取各授權最小值（Local 部署：單一 claim 時與 M4 行為相同）。
pub fn effective_concurrency_limit(auths: &[&Authorization], limits: Option<&ConcurrencyLimitRecord>,
    subscription: Option<&str>, provider: Option<ProviderKind>) -> (u32, Option<u32>, Option<u32>);
/// 由 agent＋model 與 pi profiles 推 provider（pi 依選定 profile 的 endpoint；claude→anthropic；codex→open_ai；copilot→copilot）。
pub fn provider_of(model: &AgentModel, profiles: &[ApiProfileRecord]) -> Option<ProviderKind>;
/// job.rs:918／:958 的 M5 版；既有兩函式改為委派（limits=None），既有測試期望不變（F-LIM5）。
pub fn dispatch_capacity_within(usage: &SlotUsage, harness: Option<&str>, provider: Option<ProviderKind>,
    needs_worktree: bool, global: u32, per_subscription: Option<u32>, per_provider: Option<u32>, worktree_capacity: u32) -> bool;
pub fn launch_capacity_within(usage: &SlotUsage, job: &Job, provider: Option<ProviderKind>, needs_worktree: bool,
    own_worktree_created: bool, global: u32, per_subscription: Option<u32>, per_provider: Option<u32>, worktree_capacity: u32) -> bool;

// ResourceFacts（resource.rs:136）additive：
pub struct ResourceFacts {
    // …既有欄位不變…
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub concurrency_limits: Option<ConcurrencyLimitRecord>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub running_jobs_per_provider: BTreeMap<ProviderKind, u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub capability_tiers: Option<CapabilityTierSetRecord>, // §4.10
    #[serde(default)]
    pub reviewer_tier_rule: ReviewerTierRuleKind,          // §4.10；預設 Disabled（M4 相容）
}

/// 3+ 並行時段（Q-A9 (a)）：由 jobs.launched_unix 與 job_result_clock.terminal_unix 推得；
/// 時段內 isolation_probes（兩個 checkpoint）違規 0 且無 WorktreeChanged 才 certified（S-39；r2）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ParallelWindowView {
    pub repo: String,
    pub start_unix: u64,
    pub end_unix: u64,
    pub claims: BTreeSet<ClaimId>,  // 期間內同時有 active job（build／verify／review）的 claim
    pub min_concurrent_claims: u32, // 期間內最小同時數；awaiting 不算 active
    pub gap_tolerance_secs: u64,    // r2（finding 18）：同 claim 相鄰 job 間 ≤ 此值的空檔視為 active（取自凍結）
    pub isolation_violations: u32,
    pub certified: bool,
}

/// X4「不重複扣、不超支」的對帳（跨 claim、跨重啟；S-49 取聯集）。每個訂閱或 API budget provider 一列。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ReservationAuditView {
    pub scope: String,                    // 訂閱名或 api_budget_provider(profile)
    pub reserved_total: u64,
    pub settled_total: u64,
    pub released_total: u64,
    pub open_total: u64,                  // reserved − settled − released；drain 後必須為 0
    pub double_settled: Vec<String>,      // 同一 reservation 兩筆以上 Settle；必須為空
    pub orphan_reservations: Vec<String>, // job 已 terminal 但未 Settle／Release；drain 後必須為空
    pub budgets_over_limit: Vec<BudgetId>,// Σ Settle＋Σ 未釋放 Reserve（r5：含 hold 類的 held／HoldSettle）> limit；必須為空
    pub open_holds: Vec<String>,          // r5（m5-owner-23）：未 HoldRelease 的 hold:<child>；drain 且子樹全部終態後必須為空
    pub stale_holds: Vec<(String, HoldSettlementRefusalReason)>, // r5：子 claim 結案逾 1 小時仍未結算者與原因
    pub slots_peak: u32,                  // 期間內同時 slot 峰值；必須 ≤ limit
    pub limit: u32,                       // r2：期間內實際生效上限（effective_concurrency_limit）的最小值
}

/// S3 規格層斷言的觀測量（唯讀查詢）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct QueueTelemetryView {
    pub repo: String,
    pub target_branch: String,
    pub head_merged_events: u32,
    pub resync_operations: u32,  // GitOperationKind::Resync 次數
    pub reused_approvals: u32,   // target 前進、修改不變而沿用 approval 的次數
    pub re_approvals: u32,       // 修改改變而重新 final approval 的次數
    pub conflict_flows: u32,     // CandidateOrigin::ConflictResolution 次數
    pub max_queue_wait_secs: Option<u64>,
}
```

### 4.7 狀態章節的守則（並行時段、預留對帳屬唯讀推導）

`ParallelWindowView`、`ReservationAuditView`、`QueueTelemetryView`、`ModelEvidenceView`、`ShadowAuditView` 皆為 store 唯讀查詢結果，不寫回任何表；報表與 `thala trial parallel-window certify`、`thala doctor --exit-gate` 前置檢查共用同一查詢（WP3）。

### 4.8 包絡、限流、就緒、注入、隔離、外連（`trial.rs`，新模組）

```rust
/// 試跑額度包絡：寫進凍結檔（S-04）。對照臂、cohort、覆蓋樣本、注入 claim 共用。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TrialEnvelopeRecord {
    pub per_harness: Vec<HarnessEnvelopeRecord>,
    // 實作期修訂，見 §4.15a WP4：Claude 週額度列的換算基準（每模型「千 token／週額度 basis point」），T0 保守校準、
    // 隨凍結簽核；JSON 為依鍵排序的 [AgentModel, u64] 配對陣列，同模型重複即解析失敗；缺值或 0 → fail-closed
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub claude_kilo_tokens_per_basis_point: BTreeMap<AgentModel, u64>,
    pub per_claim_job_max: u32,       // 暫定 24（planner＋builder＋reviewer；review 最多 8 輪，L2496）
    pub warn_basis_points: u16,       // 8000
    pub suspend_basis_points: u16,    // 10000
    pub max_consecutive_429: u32,     // 暫定 6
    pub cooldown_secs: u64,           // 暫定 300
    pub throttle_suspend_secs: u64,   // 暫定 7200
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct HarnessEnvelopeRecord {
    pub harness: HarnessKind,
    pub model: Option<String>,
    pub profile: Option<String>,      // pi 的 api profile
    pub limit: EnvelopeLimitKind,
    /// 2026-11-08 Paul 裁決：本列承擔的試跑總需求份量；舊凍結缺欄等同 10000 bp。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub share_basis_points: Option<u16>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", tag = "unit", content = "value")]
pub enum EnvelopeLimitKind {
    WeeklyQuotaBasisPoints(u16), // 訂閱型：已用週額度占比上限
    KiloTokens(u64),             // API 型（pi 各 profile）
    Requests(u64),               // 按次（copilot premium request）
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EnvelopeCondition {
    Within,
    Warn,
    Suspended,
}

/// r2（finding 19）：用量以試跑自身 job_usage（凍結後、cohort＋lane＋對照臂）累計為準；帳號層級訊號只作硬停止。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct EnvelopeUsageView {
    pub harness: HarnessKind,
    pub profile: Option<String>,
    #[serde(default)]
    pub model: Option<String>,        // 包絡列的 model；同 harness／profile 的多列依此分開累計與取高水位（實作期修訂，見 §4.15a WP4）
    pub trial_used_basis_points: u32, // 試跑自身累計 ÷ 包絡上限
    pub account_exhausted: bool,      // 帳號層級 rate_limit_event／額度來源回報耗盡（含主 agent 與其他專案用量）；只在凍結路由全部 builder 候選同時耗盡時為 true（m5-owner-39；實作期修訂，見 §4.15a WP4）
    pub condition: EnvelopeCondition,
    pub observed_unix: u64,
}

/// r2（finding 8、19）：暫停原因。只有 EnvelopeTrialUsage 可進 adjusted 扣除；其餘照計 wall time。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SuspensionCauseKind {
    EnvelopeTrialUsage, // 試跑自身用量達包絡上限（自動）
    ExternalExhaustion, // 帳號層級耗盡但試跑自身未達上限（自動）；m5-owner-39：copilot 單點不可用不觸發（實作期修訂，見 §4.15a WP4）
    ProviderThrottle,   // 限流冷卻累計觸發（自動，§9.7）
    Manual,             // 主 agent 手動；需 owner 簽註，缺則阻擋定稿
    IsolationIncident,  // 隔離事故暫停區間（stop-the-line，不扣時）；（實作期修訂，見 §4.15a WP8）
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProviderKind {
    Anthropic,
    GoogleVertex,
    OpenAi,
    Copilot,
    Github,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProviderThrottleRecord {
    pub id: String,                 // "thr-<seq>"
    pub provider: ProviderKind,
    pub observed_unix: u64,
    pub retry_after_secs: Option<u32>,
    pub job: Option<JobRef>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ThrottleCondition {
    Open,
    Cooling,
    SuspendThresholdReached,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ReadinessCheckKind {
    RcBuildId, SchemaVersion, Credentials, CopilotState, HarnessDiscovery, QuotaSnapshot,
    Disk, Load, FlakyPrerequisite, IssueSupply, ClockSkew, EgressSampler,
    TrialBranch, HostEgressCapture, TierCoverage, CredentialScope, // r2（§1.7 第 13～16 項）
    JudgmentProvider, // r4（§1.7 第 17 項；m5-owner-14）
    FollowUpPolicy,   // r6（§1.7 第 18 項；N3、Q-F4）
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ReadinessOutcomeKind {
    Pass,
    Fail,
    Note, // 不擋：例 codex 額度、負載
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ReadinessView {
    pub checks: Vec<(ReadinessCheckKind, ReadinessOutcomeKind, String)>, // 說明不含憑證
    pub ready: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub build_id: Option<BuildId>, // （實作期修訂，見 §4.15a WP4）preflight 由 HostFacts 的 build_id 填入；J14 install 要求最新證據 ready 且等於凍結 rc_build_id
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum InjectionKind {
    CoreKill, DaemonKill, ContainerRestart, HotUpgrade, ProviderConfigCorruption,
    SelectionMismatch, CandidateStateAccess, BuildIdMismatch, TargetMovement, C9ConcurrentClaim,
}

/// docs/m5-exit/faults/<run>.jsonl 的一行（不入 DB，S-38）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FaultInjectionRecord {
    pub run_id: String,
    pub scenario: InjectionKind,
    pub lane_id: String,
    pub claim: ClaimId,
    pub injected_unix: u64,
    pub precondition_met: bool,      // false → 不注入、不記通過（F-INJ-12）
    pub converged_unix: Option<u64>,
    pub exit_gate: ExitGateVerdict,
    pub lost_jobs: u32,
    pub witness_consistent: bool,
    pub operator_audit_clean: bool,
}

/// 每個 job 以租約 UID 執行的探針結果（S-06）。r2（finding 14）：agent 啟動前（BeforeAgent）與 agent 結束後、harvest 前
/// （AgentExited）各一次；daemon 啟動探針並經 stdout pipe 讀固定 schema 結果，不經任何 job 可寫檔案。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct IsolationProbeRecord {
    pub job: JobRef,
    pub checkpoint: JobCheckpointKind, // BeforeAgent 或 AgentExited
    pub uid: u32,
    pub attempts: u32,        // 嘗試的 peer 路徑數（清單由 daemon 於 launch 前以 root 視角寫入）
    pub denied: u32,          // EACCES，或 ENOENT 且該路徑在 root 視角清單中存在
    pub leaked: Vec<String>,  // 實際讀到的 peer 路徑（正常為空）
    pub residue_found: u32,   // 同 UID 前一個 attempt 的殘留檔數
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum IsolationVerdict {
    Clean,
    Leak { job: JobRef, paths: Vec<String> },
    Residue { job: JobRef, count: u32 },
    Missing { job: JobRef }, // 應有探針而無（任一 checkpoint 缺；fail-closed：不得當 Clean）
    Diverged { job: JobRef }, // r2：AgentExited 與 BeforeAgent 的 denied／attempts 不一致（agent 期間權限被改）
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct EgressSampleRecord {
    pub job: Option<JobRef>,  // r2：uid 欄為 0（TIME_WAIT 等）→ None，以時窗歸到容器層
    pub proto: String,        // r2："tcp"／"tcp6"／"udp"／"udp6"
    pub socket_state: String, // r2：/proc/net 的 st 欄（含 TIME_WAIT）
    pub observed_unix_ms: u64,
    pub remote_addr: String,  // "ip:port"；不含 payload
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub uid: Option<u32>, // /proc/net 的 uid；無值不序列化（實作期修訂，見 §4.15a WP8）
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub local_addr: Option<String>, // 容器端 IP:port；舊樣本缺欄時保守歸因（實作期修訂，見 §4.15a WP8）
}

```

`EgressResolutionRecord`、`EgressVerdictRecord` 是 `thala-domain/src/trial.rs` 已合併的公開型別（實作期修訂，見 §4.15a WP8），皆 derive Debug／Clone／PartialEq／Eq／Serialize／Deserialize、serde deny_unknown_fields。以欄位表回寫契約；三個新增記錄型別尚未收進凍結的 EXACT_WHITELIST，差異列 §14.6 WP8-07，本包不改 naming.rs 或其測試。

| 型別 | 欄位（均為 pub） |
|---|---|
| EgressResolutionRecord | job: JobRef；harness: HarnessKind；hosts: BTreeSet<String>；ips: BTreeSet<String>；unresolved: Vec<String>；recorded_unix: u64；recorded_seq: Seq |
| EgressVerdictRecord | session: String；job: Option<JobRef>（None 為容器層）；egress_suspect: bool；verdict: EgressVerdict；recorded_unix: u64；recorded_seq: Seq |

兩者的 recorded_seq 由 store 指派、忽略傳入值。

```rust
/// r2（finding 12）：host 端、與 job 無關的連線紀錄一行（audit/egress/<session>.jsonl；不入 DB）。
/// 由 owner 在 host 以 `thala-ctl m5 egress-capture` 收集（conntrack 事件＋TLS ClientHello SNI＋DNS 查詢名摘要）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct EgressHostEventRecord {
    pub observed_unix_ms: u64,
    pub container_addr: String,     // 容器端 ip:port（只歸到容器，再以時窗對 job）
    pub remote_addr: String,
    pub proto: String,              // "tcp"／"udp"（含 QUIC 的 UDP 443 與 DNS 的 UDP／TCP 53）
    pub sni: Option<String>,        // TLS ClientHello 的 server_name；QUIC 取得不到時為 None
    pub dns_qname: Option<String>,  // DNS 查詢名（dockerd 上游查詢）
    pub session: String,            // capture session id（含 SP5 決定的工具與版本）
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EgressVerdict {
    Clean,
    Violation { job: Option<JobRef>, remote_addrs: Vec<String>, hosts: Vec<String> }, // r2：hosts＝SNI／DNS 名
    NoSamples,       // 取樣器未運作或無樣本（不得當 Clean）
    NoHostEvidence,  // r2：該 job 時窗內沒有 host 端紀錄（不得當 Clean）
    JudgmentProxyBypass { local_addrs: Vec<String>, hosts: Vec<String> }, // r5（m5-owner-22）：provider 端點的外連對不到代理上游 socket，或取樣到 judgment UID 的非 loopback socket（不得當 Clean）
}

pub fn envelope_condition(used_bp: u32, envelope: &TrialEnvelopeRecord) -> EnvelopeCondition;
pub fn throttle_condition(consecutive_429: u32, cooling_secs_total: u64, envelope: &TrialEnvelopeRecord) -> ThrottleCondition;
pub fn evaluate_readiness(checks: Vec<(ReadinessCheckKind, ReadinessOutcomeKind, String)>) -> ReadinessView;
pub fn isolation_verdict(before: Option<&IsolationProbeRecord>, after: Option<&IsolationProbeRecord>, job: &JobRef) -> IsolationVerdict;
/// r2：判定以 host 端紀錄為主（SNI／DNS 名比對主機名白名單；無 SNI 的連線以 launch 時解析的 IP 集合比對並標註），
/// 取樣器只作 job 歸因與輔助；任一來源缺 → NoHostEvidence／NoSamples。
/// r4（m5-owner-14）：先排除「SNI／DNS 名在 provider_hosts 且對得到 provider_calls 一筆」的事件（歸 daemon，不記到 job）；
/// SNI 是 provider 端點但對不到呼叫紀錄的事件照常歸到 job（job 的白名單不含 provider 端點 → Violation）。
pub fn egress_verdict(job: &JobRef, window: (u64, u64), samples: &[EgressSampleRecord],
    host_events: &[EgressHostEventRecord], allowlist_hosts: &BTreeSet<String>, allowlist_ips: &BTreeSet<String>,
    proxy_events: &[JudgmentProxyEventRecord], provider_hosts: &BTreeSet<String>) -> EgressVerdict; // r5：provider_calls → proxy_events
/// r4（m5-owner-14）：容器層（daemon 主體）外連判定，涵蓋試跑全期（不只 job 時窗）。r5（m5-owner-22）：對得上放行代理事件的
/// provider 事件（container_addr＝upstream_local_addr，時間落在 [opened−500ms, closed+500ms]）與 daemon_hosts
/// （JEV_ENDPOINT_HOST ∪ forge 的 api.github.com）內的 forge 事件合法；SNI 是 provider 端點卻對不到放行代理事件 → JudgmentProxyBypass；
/// 不在任何 job 時窗且不在 daemon_hosts → Violation{job: None}；整段無 host 紀錄 → NoHostEvidence。
pub fn container_egress_verdict(window: (u64, u64), host_events: &[EgressHostEventRecord],
    samples: &[EgressSampleRecord], proxy_events: &[JudgmentProxyEventRecord], provider_hosts: &BTreeSet<String>,
    daemon_hosts: &BTreeSet<String>, judgment_uid: u32, job_windows: &[(JobRef, u64, u64)]) -> Vec<EgressVerdict>;
// r5（m5-owner-22）：provider 端點事件只以 container_addr＝某筆放行的 judgment_proxy_events.upstream_local_addr 歸 daemon；
// 對不到者 → JudgmentProxyBypass（host 端偵測）；samples 中 uid＝judgment_uid 且遠端非 loopback 者 → JudgmentProxyBypass（容器內偵測）。
```

### 4.9 DoctorKind additive（`projection.rs:462`；doctor 為執行期資料，無 SQL CHECK）

```rust
pub enum DoctorKind {
    // …既有變體不變…
    ShadowWriteFailed,        // I-SH1：shadow 輸入寫入失敗（派工不受影響）
    TierSetRejected,          // I-TR3：同 revision 不同內容，或新 revision 與既有列 entries digest 相同（實作期修訂，見 §4.15a WP12）
    TierUnresolved,           // 授權缺 tier／規則啟用但無已載入表的提示專用（實作期修訂，見 §4.15a WP12）
    HarnessConfigWriteFailed, // I-CX1：job 設定檔寫入失敗（launch 已拒絕）
    BreakGlassRecorded,       // §6.5：有 break-glass 列尚未登記 follow-up issue（r4：issue，m5-owner-8）
    StateWitnessMismatch,     // I-WIT：witness 不符
    TrialSuspended,           // I-ENV：包絡暫停中
    IsolationLeak,            // I-ISO：探針讀到 peer 路徑或有殘留
    UnexpectedEgress,         // I-EGR：白名單外連線
    ProbeResultRejected,      // §2.4 第 3 點：探針／取樣輸出不合 schema
    MutationUnattested,       // r2 I-MUT：可變表有未經 store API 的寫入（r3：INSERT／UPDATE／DELETE，扣除 owner 沖銷後殘差 ≠ 0）
    TriggerSetDrift,          // r2 I-MUT：sqlite_master 觸發器集合與 schema.rs 不符
    WorktreeChangedBeforeHarvest, // r2 I-WSD：agent 結束後、harvest 前 worktree 被改
    OpsReceiptMismatch,       // r2 I-OPS：已簽收的 ops 行被改寫或刪除
    FollowUpIssueUnverified,  // r4 I-IN3：break-glass 的 follow-up issue 判定不是 Verified（Missing 另以 BreakGlassRecorded 提示）
    ChildClaimRefused,        // r4 I-CH2～I-CH6：子 claim 無法建立或 Core 建立的子 claim 未 done（含原因）
    JudgmentProviderDegraded, // r4 I-JP2：provider 設定不合、worker 重啟、或連續 5 次非 Answer（派工不受影響）；r5：含延後原因、放棄的呼叫執行緒數
    ChildHoldPending,         // r5（m5-owner-23）：子 claim 結案逾 1 小時，hold 仍未結算（附 HoldSettlementRefusalReason）
    JudgmentProxyRefused,     // r5（m5-owner-22）：代理拒絕連入請求（他 UID、他站、IP 字面值、他埠）或代理程序未運作
    ShadowPayloadRefused,     // r5（m5-owner-24）：外送 body 不在白名單或送前掃描命中（不外送、記缺失）
}
```

### 4.10 capability tier 與 reviewer > builder（`capability.rs`，新模組）

```rust
/// 等級越大越強；比較用 derive(Ord)。封閉值域（S-26）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CapabilityTierKind {
    Tier1,
    Tier2,
    Tier3,
    Tier4,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CapabilityEvidenceKind {
    OwnerAssignment,    // owner 直接指定（M5 起始值）
    PatchMud,           // L1307、L1499
    ModelTierMetrics,   // owner 的模型等級統計
    FirstReviewQuality, // §4.11 彙總（M5 只記錄，不自動改 tier；N3）
}

/// L1311：agent＋model 的 tier 必須帶 evidence source／revision。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ModelCapabilityRecord {
    pub agent_model: AgentModel,
    pub tier: CapabilityTierKind,
    pub evidence_source: CapabilityEvidenceKind,
    pub evidence_revision: String, // 非空
}

/// daemon 設定中的 tier 表；Core 載入時以 revision＋body digest 寫入 capability_tier_sets。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CapabilityTierSetRecord {
    pub revision: String,
    pub entries: Vec<ModelCapabilityRecord>, // agent_model 不得重複
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ReviewerTierRuleKind {
    #[default]
    Disabled,             // M4 相容；Local 部署預設
    ReviewerAboveBuilder, // 容器部署預設（Q-B5 (a)）
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ReviewerTierVerdict {
    NotRequired,                                                     // rule=Disabled；規則啟用的非 review stage 亦可記此值（builder stage 用空 verdict，實作期修訂，見 §4.15a WP12）
    Satisfied { builder: CapabilityTierKind, reviewer: CapabilityTierKind },
    ReviewerNotHigher { builder: CapabilityTierKind, reviewer: CapabilityTierKind },
    TierUnknown { agent_model: AgentModel },                         // 任一方不在表內（fail-closed）
}

/// 寫進 FallbackTrace.tier（job_selection_traces.trace_json，0005_m4.sql:54；不需新表）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TierSelectionTrace {
    pub tier_set_revision: String,
    pub rule: ReviewerTierRuleKind,
    pub builder: Option<AgentModel>,
    pub verdict_per_candidate: Vec<(AgentModel, ReviewerTierVerdict)>,
    pub downgraded_from: Option<AgentModel>, // builder stage 被 headroom 排除且此刻可用者的最高 tier；已知選中者時須嚴格更高，同 tier 取授權順序第一（實作期修訂，見 §4.15a WP12；角色排除缺口見 §14.6）
}

// FallbackTrace（resource.rs:101）additive：
pub struct FallbackTrace {
    // …既有欄位不變…
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tier: Option<TierSelectionTrace>,
}

pub fn tier_of(set: &CapabilityTierSetRecord, model: &AgentModel) -> Option<CapabilityTierKind>;
/// reviewer 候選是否合格：rule=ReviewerAboveBuilder 時必須 reviewer tier 嚴格大於 builder tier。
pub fn reviewer_tier_verdict(rule: ReviewerTierRuleKind, set: Option<&CapabilityTierSetRecord>,
    builder: &AgentModel, reviewer: &AgentModel) -> ReviewerTierVerdict;
/// builder 候選是否保留 reviewer 空間：授權內存在 tier 嚴格更高、獨立性允許、目前可用的 reviewer。
/// L1311：builder 已最高 tier 而無更高 reviewer 時不得默默同級——改選較低 builder；全無則 NoEligibleAgentModel。
pub fn builder_keeps_reviewer_headroom(rule: ReviewerTierRuleKind, set: Option<&CapabilityTierSetRecord>,
    builder: &AgentModel, reviewer_candidates: &[AgentModel]) -> bool;
/// r2（finding 20）：preflight 用。對 roster 中每個可當 builder 的 agent＋model，回傳找不到任何 tier 嚴格更高、
/// 獨立性允許的 reviewer 者（空＝覆蓋完整）。roster 由凍結的 route_version 決定（§10.2 路由角色表）。
pub fn tier_coverage_gaps(rule: ReviewerTierRuleKind, set: &CapabilityTierSetRecord,
    builders: &[AgentModel], reviewers: &[AgentModel], independence: &IndependenceRequirement) -> Vec<AgentModel>;
```

**r7 定案 tier 表（m5-owner-63；evidence_source＝`OwnerAssignment`，revision＝`m5-owner-63`，patchmud pilot 為輔證）**：`claude:claude-haiku-5-5`＝Tier1；`copilot:mai-code-1.1-flash`＝Tier1；`pi:gemini-4-argon`＝Tier2；`claude:claude-sonnet-5-5`＝Tier3（只當 reviewer）。~~codex 不在 M5 試跑（m5-owner-62）~~ 已由 m5-owner-69 取代。（實作期修訂，m5-owner-69）：追加 `codex:gpt-6-luna`＝Tier1（m5-owner-71，取代暫定的 Tier2）；不追加 sol／astra；ReviewerAboveBuilder 不變。表的追加與試跑啟用分開：容器 codex 驗收登記前仍不派工、不入凍結 roster；WP10 更新預設表時須使用與 `m5-owner-63` 不同的新 revision（既有列不可改寫，§10.1），由 T1 將實際載入 revision／digest 入凍結（§10.1）。下列暫定表作廢、只留歷史。

**試跑起始 tier 表（暫定，待 owner 凍結；evidence_source＝`OwnerAssignment`，revision＝`m5-owner-tier-draft`；Q-D3）**：`claude:claude-haiku-5-5`＝Tier1；`pi:claude-haiku-5-5`＝Tier1；`pi:gemini-4-argon`＝Tier2；`claude:claude-sonnet-5-5`＝Tier2；`copilot:mai-code-1.1-flash`＝Tier3；`codex:gpt-6-luna`＝Tier3；`codex:gpt-6-astra`＝Tier4。數值只是讓 fixture 與 T0 能起跑的佔位，owner 必須在 T1 前以實際 evidence 取代。依此表，builder＝haiku 時 reviewer 可為 argon、sonnet 或 mai-code-1.1-flash；builder＝argon 時 reviewer 只能是 Tier3 以上（copilot 未啟用時即 blocked，依規則正確）。r2（finding 20）：owner-3 的試跑模型只有 haiku、argon、mai-code-1.1-flash 三個，sonnet 不在其中；在這三者下 copilot 是 argon 當 builder 時唯一合格的 reviewer——所以 T1 前凍結可用模型清單與 tier 表（`tier_set_revision`／`tier_set_digest` 入凍結），preflight 以 `tier_coverage_gaps` 機械檢查，並在 §10.2 寫明各路由的角色表與 copilot 單點故障的處置。

### 4.11 JEV shadow 與 first-review quality（`capability.rs`；`evidence.rs` 檔尾；r4：結果改由 judgment provider 寫入，§4.11a）

```rust
/// 決策點輸入快照（r3 起；r4 m5-owner-14 沿用為 judgment provider 的輸入）：daemon 在派工／harvest 交易 commit 之後另開交易寫入。
/// request 沿用既有 JudgmentRequest（judgment.rs:56）；point 只允許 SizingAndUsageForecast、
/// AgentModelSelection、CostControlOptionEvaluation、ModelCapabilityEvidence（L1299～L1307；S-27）。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ShadowInputRecord {
    pub id: String,                      // "shadow-<seq>"
    pub claim: ClaimId,
    pub job: Option<JobRef>,
    pub request: JudgmentRequest,
    pub request_digest: Digest,          // Digest::of(request)
    pub actual: serde_json::Value,       // 確定性規則的實際選擇
    pub feature_schema_revision: String, // L1297 qualification key 的 schema 部分
    pub recorded_unix: u64,
    pub recorded_seq: Seq,
}

/// r4（m5-owner-14；取代 r3 的 host 離線評估與 thala shadow import）：daemon shadow worker 經 JudgmentProviderPort 取得的結果；
/// 每個 (shadow, provider) 恰一列、綁最後一次嘗試；只新增。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ShadowResultRecord {
    pub shadow: String,
    pub provider_id: String,         // r4
    pub final_call: String,          // r4：judgment_provider_calls.call_id（觸發器核對同 shadow、同 provider、種類一致）
    pub requested: QualificationKey, // judgment.rs:27
    pub reply: JudgmentReply,        // judgment.rs:64：Answer{value, qualification}／Unavailable／NotQualified
    pub agrees: Option<bool>,        // 由 shadow_agreement 計算；provider 回覆夾帶的任何「一致」宣告被忽略（I-SH4）；非 Answer 必為 None
    pub evaluated_unix: u64,
    pub recorded_seq: Seq,           // r4：原 imported_seq
}

/// X8 稽核輸出：覆蓋率、一致率、無法比較數；不含任何「採用」欄位。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ShadowAuditView {
    pub point: JudgmentPoint,
    pub decisions_total: u32,
    pub inputs_recorded: u32,
    pub missing_inputs: u32,
    pub results_recorded: u32,       // r4：原 results_imported
    pub agreements: u32,
    pub disagreements: u32,
    pub unavailable: u32,
    pub missing_results: BTreeMap<JudgmentCallOutcomeKind, u32>, // r4：無 Answer 結果的輸入依最終 outcome 計數
    pub pending_results: u32,        // r4：尚未收斂的輸入數（T4 收斂後必為 0）
    pub pending_by_deferral: BTreeMap<JudgmentCallDeferralReason, u32>, // store 不存列；分組只在 daemon worker 記憶體，CLI audit 以 pending_by_deferral_source: worker_memory 標示來源；T4 只要求 pending_results=0
    pub inputs_dropped: u32,         // 推導模式恆為 0（WP14 worker 從 store facts 推導，沒有 Core→worker 佇列）
    pub expired_by_deferral: BTreeMap<JudgmentCallDeferralReason, u32>, // r5：Expired 結果依最後延後原因計數
    pub provider_calls: u32,         // r4；r5：只計連網嘗試（attempt ≥ 1）
    pub provider_cost_micros: u64,   // r4
    pub qualification_keys: Vec<QualificationKey>,
}

pub fn shadow_agreement(point: JudgmentPoint, actual: &serde_json::Value, answer: &serde_json::Value) -> Option<bool>;

// evidence.rs 檔尾：
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum QualityDimensionKind {
    Correctness,
    Maintainability,
    ScopeDiscipline,
    TestChangeQuality,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum QualityMissingReason {
    Absent,     // payload 沒有 quality 鍵
    Malformed,  // 不是物件、鍵不認得、值不是整數
    OutOfRange, // 分數不在 1..=5
    Incomplete, // 四維缺任一
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum QualityCaptureKind {
    Reported { scores: BTreeMap<QualityDimensionKind, u8> }, // 四維齊全且 1..=5
    Missing { reason: QualityMissingReason },
}

/// 每份 reviewer evidence 一列（harvest 同交易）；「第一份被接受」由查詢決定（S-24）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ReviewQualityRecord {
    pub evidence: EvidenceId,
    pub claim: ClaimId,
    pub stage: StageId,
    pub reviewer: AgentModel,
    pub builder: Option<AgentModel>, // 受審 candidate 的 origin job 的 agent＋model；查不到為 None
    pub capture: QualityCaptureKind,
    pub prompt_revision: String,     // build_prompt 的 quality 指示版本（S-25）
    pub recorded_seq: Seq,
}

/// model evidence（L1499）：依 builder agent＋model 彙總每個 (claim, stage) 第一份被接受的 review。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ModelEvidenceView {
    pub builder: AgentModel,
    pub first_reviews: u32,
    pub reported: u32,
    pub missing: u32,
    pub first_review_pass: u32,
    pub score_sums: BTreeMap<QualityDimensionKind, u32>, // 只計 Reported
}

/// 純解析：從 reviewer payload 的 "quality" 鍵取值；任何錯誤都回 Missing，永遠不回 Err。
pub fn parse_quality_block(payload: &serde_json::Value) -> QualityCaptureKind;
```

### 4.11a judgment provider 抽象（r4，m5-owner-14、m5-owner-16；資料型別在 `judgment_provider.rs`（thala-domain，新模組，零 I/O）；介面在 `thala-daemon/src/judgment_provider/mod.rs`（新檔））

```rust
// thala-domain/src/judgment_provider.rs（新模組）

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum JudgmentProviderKind {
    Jev, // TypeSafe System One（Jev）；M5 唯一實作（m5-owner-14）。新增 provider＝新增變體＋實作＋通過契約測試（F-JPV5）
}

/// r5（m5-owner-22、finding 16）：JEV 端點寫死在程式；設定只能更嚴（停用、縮小決策點、降上限、在下列路徑中擇一），不能換 host 或 port。
pub const JEV_ENDPOINT_HOST: &str = "api.typesafe.ai";
pub const JEV_ENDPOINT_PORT: u16 = 443;
pub const JEV_ENDPOINT_PATHS: &[&str] = &["/v1/systemone"]; // scripts/jev-complexity.py:23；SP6 定稿，只能縮不能擴（擴＝改程式）

/// daemon 設定 judgment_providers 的一列（不含任何 secret；金鑰只以 credential_file 參照）。
/// r5（finding 23）：DaemonConfig 以原始 JSON 保存每一列，由 build_provider_table 逐列反序列化——任一列缺欄、多欄或不合，只停用該列並 doctor，不影響 daemon 啟動。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct JudgmentProviderRecord {
    pub provider_id: String,               // 例 "jev"；shadow_routes 以此引用
    pub kind: JudgmentProviderKind,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub endpoint_url: Option<String>,      // r5：None＝"https://api.typesafe.ai/v1/systemone"；Some 必過 strict_endpoint_check（r4 的 endpoint_host 欄刪除）
    pub model: String,                     // 容器預設 "jev-latest"（scripts/jev-complexity.py:24）
    pub qualification: QualificationKey,   // 每次請求宣告的 key（judgment.rs:27）；回覆的 key 不同 → MalformedReply
    pub question_revision: String,         // 決策點 → provider 題型的對照版本（SP6 定稿）
    pub credential_file: String,           // 相對憑證來源目錄，容器預設 "jev/key"；禁止絕對路徑、".."
    pub points: BTreeSet<JudgmentPoint>,   // 此 provider 支援的決策點
    pub timeout_ms: u32,                   // 單次呼叫上限；預設 20_000、上限 60_000
    pub connect_timeout_ms: u32,           // 預設 5_000
    pub max_attempts: u32,                 // 每個 shadow 輸入最多「連網」嘗試次數；預設 2、上限 4
    pub max_calls_per_hour: u32,           // 暫定 120（Q-F2）；r5（finding 22）：只計連網嘗試（attempt ≥ 1 的列）
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub monthly_cost_cap_micros: Option<u64>, // owner 填（Q-F2）；r5（finding 23）：None 或 0 → 不註冊＋doctor；月份＝UTC 日曆月
    pub per_call_upper_bound_micros: u64,  // usage 不可觀測時的單次估價（寧高估）
}

/// r5（finding 16）：嚴格 URL 檢查的拒絕原因。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum JudgmentEndpointRefusalReason {
    NotHttps,        // scheme 不是小寫 "https://"
    CharacterNotAllowed, // 非 ASCII、空白、控制字元、`%`、`\`
    UserInfo,        // authority 內含 `@`（例 https://api.typesafe.ai@evil/）
    HostNotAllowed,  // host 不逐字等於該 kind 的常數（含大寫、結尾點、IP 字面值、punycode、api.typesafe.ai.evil）
    PortNotAllowed,  // 有埠且不是 443
    PathNotAllowed,  // 路徑不在 JEV_ENDPOINT_PATHS
    QueryOrFragment, // 含 `?` 或 `#`
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum JudgmentCallOutcomeKind {
    Answer,            // 回覆合法且 qualification 與宣告相同
    NotQualified,      // provider 明示未達 qualified
    Unavailable,       // provider 明示不可用
    Timeout,           // 超過 timeout_ms（子程序組被終止）
    TransportError,    // 連線、TLS、DNS 失敗，或被 --max-redirs 0 拒絕的轉址
    HttpError,         // 非 2xx（429／529 另列）
    RateLimited,       // 429／529
    MalformedReply,    // 不合 schema、超過 64 KiB、缺欄、qualification 不符；r5：provider 回傳的呼叫紀錄未過 worker 驗證亦歸此類
    ProxyRefused,      // r5（m5-owner-22）：容器內代理拒絕 CONNECT（curl 的 %{http_connect}＝403）；代表程式錯誤，doctor
    PayloadRefused,    // r5（m5-owner-24）：外送 body 不在白名單或送前掃描命中；不連網、attempt＝0、立即收斂
    Expired,           // 輸入超過 shadow_result_deadline_secs 仍未收斂（不連網、attempt＝0，收尾用）
}
// r5（finding 22）：r4 的 CredentialMissing、BudgetExhausted、Disabled 三個「不連網結果」移出本列舉、不寫列（改為下方延後原因）。

/// r5（finding 22）：不連網的延後原因；**不寫 judgment_provider_calls**（避免「越被擋列越多」的自我強化與 attempt 消耗），
/// 只在 worker 記憶體、doctor 與 ShadowAuditView 呈現；輸入維持未收斂，條件解除後續做，逾 deadline 才寫一列 Expired（帶最後一次原因）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum JudgmentCallDeferralReason {
    Disabled,              // 該決策點無路由或 provider 停用
    ProviderNotRegistered, // 設定列不合（含缺 monthly_cost_cap_micros、URL 不合）
    CredentialMissing,     // 金鑰物化檔不存在或形狀不合
    HourlyCapReached,      // 最近一小時連網嘗試數 ≥ max_calls_per_hour
    MonthlyCapReached,     // 本 UTC 月 cost_micros 合計 ≥ 上限
    RetryBackoff,          // 退避中（RateLimited／TransportError／5xx／ProxyRefused 後 60 秒）
    ProxyUnavailable,      // r6（N6）：curl 啟動前的 listener 自檢不符（127.0.0.1:<port> 的 LISTEN socket 不是恰一個且 uid 23014）或受監管的代理程序未存活
}

/// 0006 judgment_provider_calls 的一列（r5：只有連網嘗試與兩種不連網的終態列 PayloadRefused／Expired；append-only；不含金鑰、header、request／response 原文）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct JudgmentProviderCallRecord {
    pub call_id: String,                // "jpc-<seq>"
    pub provider_id: String,
    pub kind: JudgmentProviderKind,
    pub shadow: String,                 // judgment_shadow_inputs.shadow_id
    pub attempt: u32,                   // r5：連網嘗試 1..=max_attempts；PayloadRefused／Expired 為 0（每個 (shadow, provider) 至多一列）
    pub outcome: JudgmentCallOutcomeKind,
    pub http_status: Option<u16>,
    pub started_unix_ms: u64,
    pub finished_unix_ms: u64,
    pub local_addr: Option<String>,     // r5：curl 到代理的 loopback 端位址（curl -w）；與 judgment_proxy_events.peer_addr 配對
    pub proxy_event: Option<String>,    // r5（m5-owner-22）：配對到的 judgment_proxy_events.event_id；Answer 必填
    pub endpoint_host: String,          // 必等於 JEV_ENDPOINT_HOST
    pub model: String,
    pub input_tokens: Option<u64>,      // 回覆 usage（形狀依 SP6）；不可觀測為 None
    pub output_tokens: Option<u64>,
    pub cost_micros: u64,               // r5（finding 20）：worker 以 tokens × 凍結價格表自行重算（recomputed_cost_micros），provider 自報值一律忽略；不可觀測 → per_call_upper_bound_micros；attempt＝0 → 0
    pub cost_estimated: bool,           // true＝以上限估
    pub deferral: Option<JudgmentCallDeferralReason>, // r5：只有 Expired 列帶「最後一次延後原因」
    pub recorded_seq: Seq,              // store 填
}

/// r5（m5-owner-24）：送往外部 provider 的**唯一** body 型別；四個決策點各一變體，欄位只有列舉、整數、布林與「凍結價格表內的模型 id」。
/// 不含任何自由字串、路徑、claim／issue／repo 識別、repo 程式碼、spec 文字、finding 全文、actual（實際選擇只留本機比對）。
/// 欄位增減＝改 judgment_outbound_revision（凍結內容），試跑中不得改。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "point", rename_all = "snake_case", deny_unknown_fields)]
pub enum JudgmentOutboundRecord {
    AgentModelSelection { persona: Persona, eligible: Vec<JudgmentModelRef> },
    SizingAndUsageForecast { task_class: Option<TaskClass>, criteria_count: u32, touched_area_count: u32,
        missing_field_count: u8, agent_models: Vec<JudgmentModelRef> },             // touched_areas、uncertainty、candidate_context 不送（路徑與自由文字）
    CostControlOptionEvaluation { options: Vec<(JudgmentModelRef, u64)> },          // (模型, 以凍結價格表估的成本 micros)
    ModelCapabilityEvidence { builder: JudgmentModelRef, reviewer: JudgmentModelRef,
        quality: Option<[u8; 4]>, first_review_pass: bool },                         // quality 四項 1..=5；Missing → None；不送 finding
}

/// r5：外送 body 中的模型識別；model 必須在凍結價格表的模型集合內，且符合 [A-Za-z0-9._:-]{1,64}。
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct JudgmentModelRef {
    pub harness: HarnessKind,
    pub model: String,
}

/// r5（m5-owner-24）：外送拒絕原因（只記在本機呼叫列的 outcome＝PayloadRefused 與 doctor，不外送）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum JudgmentPayloadRefusalReason {
    PointNotSupported, // 輸入的決策點無對應變體
    ModelNotPriced,    // 模型 id 不在凍結價格表或字元集不合
    SecretScanHit,     // 序列化後的 body 命中 outbound_secret_scan（與 shadow export 同一掃描器）
    TooLarge,          // 序列化後 > 8 KiB
}

/// r5（m5-owner-22）：容器內 CONNECT 代理的拒絕原因。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum JudgmentProxyRefusalReason {
    PeerUidNotAllowed { uid: u32 },   // 對端 socket 擁有者不是 judgment UID（例：job 的租約 UID 連 127.0.0.1:port）
    PeerUnresolved,                   // /proc/net/tcp 找不到對端 ESTABLISHED socket（fail-closed）
    MethodNotConnect,                 // 不是 CONNECT（含 GET 等明文代理請求）
    MalformedRequest,                 // 請求頭 > 4 KiB、2 秒內未完成、非 ASCII、request-target 非 authority-form
    IpLiteral,                        // 目標是 IPv4／IPv6 字面值
    HostNotAllowed,                   // 目標 host 不逐字等於 JEV_ENDPOINT_HOST（大小寫、結尾點皆拒）
    PortNotAllowed { port: u16 },     // 目標埠不是 443
    ResolvedAddressNotPublic,         // 唯一一次解析的結果含任一非公網位址（r6，N4：逐類列舉見 §10.6 第 3 點；IPv4 映射一律拒）
}

/// r5（m5-owner-22）：0006 judgment_proxy_events 的一列（代理每個連入請求一列，含拒絕；經 pipe 交 daemon 寫入；append-only）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct JudgmentProxyEventRecord {
    pub event_id: String,                       // "jpx-<seq>"（daemon 寫庫時給）
    pub peer_addr: String,                      // 連入端 127.0.0.1:port（＝curl 的 local_addr）
    pub peer_uid: Option<u32>,                  // /proc/net/tcp 查得的對端 socket 擁有者；查不到 None
    pub target: Option<String>,                 // CONNECT 的 authority（只留可列印 ASCII、截斷 255）；請求不合法時 None
    pub refusal: Option<JudgmentProxyRefusalReason>, // None＝放行
    pub upstream_local_addr: Option<String>,    // 放行時代理對外 socket 的容器端位址（host 紀錄以此歸因）
    pub upstream_remote_addr: Option<String>,
    pub opened_unix_ms: u64,
    pub closed_unix_ms: u64,
    pub bytes_up: u64,
    pub bytes_down: u64,
    pub recorded_seq: Seq,
}

/// r5（finding 16）：嚴格 URL 檢查（不經任何寬鬆正規化）：小寫 "https://" ＋ 逐字等於該 kind 常數的 host ＋ 可省略的 ":443" ＋ JEV_ENDPOINT_PATHS 之一；
/// 其餘一律拒絕。build_provider_table 載入時、jev.rs 每次組 URL 後各檢一次。
pub fn strict_endpoint_check(kind: JudgmentProviderKind, url: &str) -> Result<(), JudgmentEndpointRefusalReason>;
/// r5（m5-owner-22）：代理對一個連入請求的判定（純函式；I/O 在代理程序）。Ok＝(host, 443)。
pub fn judgment_proxy_verdict(peer_uid: Option<u32>, allowed_uid: u32, request_head: &[u8]) -> Result<(String, u16), JudgmentProxyRefusalReason>;
/// r5（m5-owner-24）：由 shadow 輸入推出外送 body（白名單）；送前掃描在 daemon（outbound_secret_scan），本函式不做 I/O。
pub fn outbound_payload_for(input: &ShadowInputRecord, priced_models: &BTreeSet<String>) -> Result<JudgmentOutboundRecord, JudgmentPayloadRefusalReason>;
/// 呼叫前的上限判定（純函式）：r5：Err＝延後原因；用量只計連網嘗試（attempt ≥ 1）——最近一小時列數、本 UTC 月 cost_micros 合計。
pub fn provider_call_allowed(record: &JudgmentProviderRecord, calls_last_hour: u32, cost_month_micros: u64)
    -> Result<(), JudgmentCallDeferralReason>;
/// r5（finding 20）：成本由 worker 以 tokens × 凍結價格表重算；任一 token 數缺 → (per_call_upper_bound_micros, true)。
pub fn recomputed_cost_micros(input_tokens: Option<u64>, output_tokens: Option<u64>, price: &PriceRecord,
    upper_bound_micros: u64) -> (u64, bool);
/// provider 回覆正規化：只接受固定 schema 與長度上限；任何不符 → (MalformedReply, JudgmentReply::Unavailable)。永不回 Err、永不 panic。
pub fn normalize_provider_reply(point: JudgmentPoint, declared: &QualificationKey, body: &[u8]) -> (JudgmentCallOutcomeKind, JudgmentReply);
/// 某 shadow 輸入在某 provider 是否已收斂（r5 改，finding 22）：最後一列 outcome ∈ {Answer, NotQualified, Unavailable, PayloadRefused, Expired}，
/// 或連網嘗試列數已達 max_attempts。延後原因不寫列、不影響本判定（輸入保持未收斂，直到條件解除或 deadline 寫 Expired）。
pub fn shadow_result_final(calls: &[JudgmentProviderCallRecord], record: &JudgmentProviderRecord) -> bool;
```

```rust
// thala-daemon/src/judgment_provider/mod.rs（新檔）：可抽換的判斷提供者介面；唯一實作 JevJudgmentPort 在 jev.rs，fake 在 test-support
/// 同步、阻塞、有界：只在 shadow worker 的**每次呼叫專用執行緒**內呼叫（r5，finding 21），永不在 Core loop 或任何 store 交易內呼叫。
/// 實作應在 deadline_ms（＋2 秒終止餘裕）內回傳、不 panic、錯誤以 JudgmentCallOutcomeKind 表示、回傳值與錯誤字串不含金鑰、不寫 DB；
/// r5：以上不再只靠實作自律——worker 以 catch_unwind、看門狗與回傳紀錄驗證兜底（§10.5 第 4 點），違反者記 MalformedReply／Timeout。
pub trait JudgmentProviderPort: Send + Sync {
    fn provider_id(&self) -> &str;
    fn kind(&self) -> JudgmentProviderKind;
    fn supports(&self, point: JudgmentPoint) -> bool;
    fn declared_qualification(&self, point: JudgmentPoint) -> Option<QualificationKey>;
    /// r5（m5-owner-24）：只收型別化外送 body（不再收 JudgmentRequest）。回傳 (正規化後的回覆, 本次嘗試的呼叫紀錄草稿)；
    /// 紀錄中的 shadow／provider／attempt／時間／cost 由 worker 覆核或重算，recorded_seq 由 store 填。
    fn ask(&self, shadow: &str, body: &JudgmentOutboundRecord, attempt: u32, deadline_ms: u32) -> (JudgmentReply, JudgmentProviderCallRecord);
}

// pub(crate)，不是新 pub 型別：provider_id → Box<dyn JudgmentProviderPort>，以及 JudgmentPoint → provider_id（shadow_routes）。
pub(crate) struct ProviderTable { /* … */ }
/// kind → 實作的唯一註冊點（JudgmentProviderKind::Jev → JevJudgmentPort）；r5：逐列反序列化 DaemonConfig.judgment_providers 的原始 JSON，
/// 任一列不合（缺欄、多欄、URL 未過 strict_endpoint_check、monthly_cost_cap_micros 為 None 或 0、credential_file 越界、路由指向未知 provider）
/// → 該列不註冊、doctor JudgmentProviderDegraded、相關決策點延後原因 ProviderNotRegistered；daemon 照常啟動。
pub(crate) fn build_provider_table(config: &DaemonConfig) -> ProviderTable;
/// r5（finding 18）：金鑰在 daemon 記憶體中的唯一容器。不 derive Clone／Serialize／Deserialize／Display；Debug 印 "JudgmentApiKey(<redacted>)"；
/// Drop 以 std::ptr::write_volatile 逐位元組歸零後 compiler_fence(SeqCst)（不新增 zeroize 依賴）；只提供 write_curl_header(&mut impl Write)。
pub(crate) struct JudgmentApiKey(Vec<u8>);
/// r5（m5-owner-24）：與 `thala shadow export` 共用的機密／路徑掃描（F-SHD7 的同一實作）：所有物化憑證檔的值（含 JEV 金鑰）、
/// job HOME 與容器路徑前綴（/claim、/home 下的路徑、/run/thala、/state、$THALA_HOST_ROOT 的值）、任何以 "/" 起首且含第二個 "/" 的片段、
/// 已知 token 前綴（ghp_、github_pat_、sk-、AIza、ya29.）。命中 → Err（不外送）。
pub(crate) fn outbound_secret_scan(body: &[u8]) -> Result<(), JudgmentPayloadRefusalReason>;
```

說明：`JudgmentPort`（`ports.rs:69`）是 `derive_next_step` 的同步純推導介面，`ports.rs:114` 的測試鎖定 domain 恰有三個 trait，所以 provider 介面不放進 domain；M5 的 Core 推導一律收 `DeterministicFallback`（`core_loop.rs:904`、`:983`）。`DaemonConfig` 的 r4／r5 欄位見 §4.12；行為見 §10.3、§10.5、§10.6（代理）。

### 4.12 agent.rs 與 daemon 契約：copilot、pi Vertex、設定檔、設定

```rust
// agent.rs:25、:70 additive 變體：
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum HarnessKind {
    Codex,
    Claude,
    Agy,
    Pi,
    Copilot, // M5 additive（m5-owner-3）
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ApiEndpointKind {
    AzureOpenAi,
    LiteLlm,
    Anthropic,
    GoogleVertex, // M5 additive（m5-owner-3：pi 跑 gemini-4-argon）
}

// ApiProfileRecord（agent.rs:80）additive：
pub struct ApiProfileRecord {
    // …既有欄位不變…
    /// 非 secret 的 provider 環境變數（project、location 等）；鍵必須在 provider_env_allowed(endpoint) 內，
    /// 白名單內容以 SP2 結論為準；值不得含換行。key 一律走 key_file。
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub provider_env: BTreeMap<String, String>,
}

/// pi 的 --provider 值；None＝此端點 pi 不支援（AzureOpenAi／LiteLlm 回 None → 設定載入拒絕）。
/// GoogleVertex 的實際字串以 SP2 對 pi 1.3.0 離線套件的結論為準（不寫死）。
pub fn pi_provider_flag(endpoint: ApiEndpointKind) -> Option<&'static str>;
pub fn provider_env_allowed(endpoint: ApiEndpointKind) -> &'static [&'static str];
/// 依選定 model 找唯一 profile；同一 model 出現在兩個以上 profile → None（設定載入時即拒絕）。
pub fn api_profile_for_model<'a>(profiles: &'a [ApiProfileRecord], model: &str) -> Option<&'a ApiProfileRecord>;

// thala-daemon：
/// 出貨表 additive：job 設定檔（m4 §8.3「harness 設定檔只由出貨表的範本生成」；S-31）。
/// daemon 以 root 寫入 root 擁有、0444 的檔案，置於租約 UID 無法替換的 root 擁有目錄，並以 env_pointer
/// 指定的環境變數讓 harness 讀取；env_pointer 與檔內鍵名以 SP1 結論為準。內容不得含 secret、不得引用 host 設定。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct HarnessConfigFileRecord {
    pub path: String,                     // 設定根目錄下相對路徑；禁止絕對路徑、".."
    pub contents: String,
    #[serde(default)]
    pub env_pointer: Option<String>,      // 指向設定根目錄的環境變數名（SP1）
    #[serde(default)]
    pub deployments: Vec<DeploymentKind>, // 空＝所有部署；codex 只列 Container（config.rs:75）
}

// HarnessCommandTable（agents/mod.rs:83）additive：
pub struct HarnessCommandTable {
    // …既有欄位不變…
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub config_files: Vec<HarnessConfigFileRecord>,
}

// DaemonConfig（config.rs:113）additive（全部有 serde 預設，既有設定檔不需修改）：
pub struct DaemonConfig {
    // …既有欄位不變…
    #[serde(default)]
    pub concurrency_limits: Option<ConcurrencyLimitRecord>,
    #[serde(default)]
    pub capability_tiers: Option<CapabilityTierSetRecord>,
    #[serde(default)]
    pub reviewer_tier_rule: ReviewerTierRuleKind,
    #[serde(default)]
    pub shadow_recording: bool,                               // 容器預設 true
    #[serde(default = "default_quality_prompt_revision")]
    pub quality_prompt_revision: String,                      // "m5-quality-1"
    #[serde(default)]
    pub egress_allowlist: BTreeMap<HarnessKind, Vec<String>>, // 主機名；launch 時解析成 IP 並記錄
    #[serde(default)]
    pub egress_sampling: bool,                                // 容器預設 true
    // r4（m5-owner-14、-16；§4.11a、§10.5）；r5（finding 23）：每列保留原始 JSON，由 build_provider_table 逐列解析，壞列只停用該列
    #[serde(default)]
    pub judgment_providers: Vec<serde_json::Value>,           // 容器預設一列 jev（monthly_cost_cap_micros 預設 0＝不註冊，直到 owner 填 Q-F2）；Local 預設空
    #[serde(default)]
    pub shadow_routes: BTreeMap<JudgmentPoint, String>,       // 決策點 → provider_id；容器預設四個 shadow 點 → "jev"
    #[serde(default = "default_shadow_poll_secs")]
    pub shadow_poll_secs: u64,                                // 30
    #[serde(default = "default_shadow_result_deadline_secs")]
    pub shadow_result_deadline_secs: u64,                     // 21_600（6 小時未收斂 → Expired）
    // r5：
    #[serde(default = "default_judgment_proxy_port")]
    pub judgment_proxy_port: u16,                             // 39443；代理只綁 127.0.0.1（m5-owner-22，§10.6）
    #[serde(default = "default_shadow_queue_capacity")]
    pub shadow_queue_capacity: u32,                           // 1024；歷史佇列容量設定，WP14 推導模式不使用（佇列依 2026-10-27 裁決 2 取消）
    #[serde(default)]
    pub child_allowance_cap: Option<ChildClaimAllowanceRecord>, // m5-owner-26：無凍結時 approve 補 allowance 的上限；Local 預設 None
}
```

`placeholder` 白名單（`agents/mod.rs:194`，現為六個）加 `{provider}`：只在 `harness=pi` 時合法，值＝`pi_provider_flag(api_profile_for_model(...).endpoint)`；解析不到即 launch 拒絕（`config_invalid`，不 fallback 到 anthropic；I-AG2）。

### 4.13 migration 0006（`crates/thala-store/migrations/0006_m5.sql`；只 additive）

**原則**：不 ALTER、不 DROP、不重建任何既有表；新資料全部掛旁表（S-14）。claim 終態時間沿用既有 `claims.closure_unix`（N-1）。對既有表只新增 `CREATE TRIGGER`（r5：2 個 INSERT 守衛——`claims_parent_open_same_target`、`budget_ledger_child_hold_sealed`——＋72 個 AFTER INSERT／UPDATE／DELETE 稽核觸發器；r4 為 1＋72），不改既有觸發器；這些觸發器不改 schema 物件，但會改變既有 DML 行為，F-MIG10 以 M1～M4 全部既有測試在 v6 上零失敗守護（r5，finding 9）。**稽核觸發器的相容性**（r2 finding 7；r3 finding 1、5 擴充與重核）：(1) 0001～0005 沒有任何 AFTER 觸發器（`grep -n 'AFTER ' crates/thala-store/migrations/*.sql` 無結果），新名 `<t>_mutation_audit_{insert,update,delete}` 與既有 111 個觸發器無重名；(2) 觸發器本體只 `INSERT INTO mutation_audit`，不讀寫被稽核表、不 RAISE；`op`／`kind` 是常數、`facts_seq_hint` 可為 NULL，CHECK 不可能失敗——**稽核觸發器不可能擋住既有合法寫入**；被既有 BEFORE 觸發器 ABORT 的語句整句回滾，不留稽核列（r3 實測 INSERT／UPDATE／DELETE 三種）；(3) 觸發器內的 INSERT 不計入外層語句的 `changes()`（`release.rs:486` 等以 `changed != 1` 判定者不受影響），`last_insert_rowid()` 在觸發器結束後恢復外層值（SQLite 語意；crates 內 grep `last_insert_rowid` 0 筆）；(4) `mutation_audit` 用 `INTEGER PRIMARY KEY`（rowid 別名），不引入 `AUTOINCREMENT`；rowid 重用由 rollup 守衛「不得涵蓋目前最大 audit_id」防止；(5) 被稽核表全部是 rowid 表（migration 無 `WITHOUT ROWID`），`NEW.rowid`／`OLD.rowid` 恆可用；(6) store API 連線的 TEMP 觸發器存在 temp schema（`sqlite_temp_master`），不影響 `sqlite_master` 的觸發器清單比對與既有 schema 測試；(7) 未經 store API 的既有測試直連寫入只會多出 `observed` 列，不改其語意（F-MUT2 守 M1～M4 測試全綠）；(8) **r3 既有寫入路徑核對**（`9fab022`，grep `crates/thala-store/src` 與 daemon production 碼）：對受稽核表的 DELETE 只有 `merge_queue.rs:82`（reducer 先刪同 target 全部列、`:87` 再逐列 INSERT；另一處 `write.rs:7646` 刪 `notifications`，不在稽核內）；`INSERT OR REPLACE`／`REPLACE INTO` 0 處；受稽核表的 UPSERT 只有 `write.rs:7935`（`launch_refusals`，衝突分支只觸發 UPDATE 觸發器、不觸發 INSERT 觸發器，main 與 TEMP 對稱，r3 實測）；daemon production 以直接 SQL 寫受稽核表者（`worktree.rs:2160`、`:2165` 的 `ship_refs`；`release.rs:485`～`:492` 的 `release_promotions`／`release_requests`；`db.rs:484` 初始化 seed 的 `dispatch_gates`）都經 store 開檔函式取得連線（`open_path_lint.rs:213` 禁止 production 自行 `Connection::open`），因此有 TEMP 觸發器——seed 的安裝時點見同步清單 2a；(9) **r3：0006 不使用 SQL 牆鐘**（finding 5）；`mutation_audit` 以 `audit_id` 排序，`facts_seq_hint` 只記觸發當下的 `sequence.next`；其他時間欄一律由 store 經 clock port 傳入；(10) **為何不補 BEFORE DELETE 守衛**（finding 1 的另一修法）：它會擋住 `merge_queue.rs:82` 的合法刪除，而且擋不住直連 REPLACE——store 連線開 `recursive_triggers=ON`（`connection.rs:655`，`:5` 註解即為此），sqlite3 直連預設 OFF，REPLACE 的隱含刪除在 OFF 時**不觸發任何 DELETE 觸發器**（r3 實測：既有 `budgets_no_delete` 守衛下直連 REPLACE 照樣成功），只剩 INSERT 觸發器會動，所以只有 AFTER INSERT 觀察抓得到。

```sql
-- 0006_m5.sql：M5。只 CREATE TABLE／CREATE TRIGGER／CREATE INDEX／INSERT INTO schema_compat／INSERT INTO state_witness（基線）；不 ALTER、不 DROP、不重建。
-- r3：全檔不使用 SQL 牆鐘（無 strftime／datetime／julianday）；時間欄一律由 store 經 clock port 傳入（finding 5）。
-- r4：intervention_follow_ups 改綁 issue（m5-owner-8）；新增 child_claim_spawns（m5-owner-13）與 judgment_provider_calls（m5-owner-14）；
--     shadow 兩表改名 judgment_shadow_*（r3 稿名 jev_shadow_* 從未進 repo，不涉相容）。仍只 additive。
INSERT INTO schema_compat(version, min_reader, min_writer) VALUES (6, 6, 6);

-- 1. 量測凍結（X6）；r2：target_repo／trial_branch／inject_branch／base_commit 成為欄位（finding 1、3）
CREATE TABLE measurement_freezes (
  freeze_digest TEXT PRIMARY KEY CHECK (length(freeze_digest) = 64),
  rc_build_id TEXT NOT NULL,
  taxonomy_revision TEXT NOT NULL,
  price_table_digest TEXT NOT NULL CHECK (length(price_table_digest) = 64),
  target_repo TEXT NOT NULL CHECK (length(trim(target_repo)) > 0),
  trial_branch TEXT NOT NULL CHECK (length(trim(trial_branch)) > 0),
  inject_branch TEXT NOT NULL CHECK (length(trim(inject_branch)) > 0),
  base_commit TEXT NOT NULL CHECK (length(base_commit) = 40),
  content_json TEXT NOT NULL CHECK (json_valid(content_json)),
  installed_unix INTEGER NOT NULL,
  installed_seq INTEGER NOT NULL,
  active INTEGER NOT NULL DEFAULT 1 CHECK (active IN (0,1)),
  superseded_seq INTEGER,
  superseded_reason TEXT,
  CHECK (trial_branch <> inject_branch),
  CHECK ((active = 0) = (superseded_seq IS NOT NULL)),
  CHECK ((superseded_seq IS NULL) = (superseded_reason IS NULL))
);
CREATE UNIQUE INDEX measurement_freezes_one_active ON measurement_freezes(active) WHERE active = 1;
CREATE TRIGGER measurement_freezes_immutable BEFORE UPDATE ON measurement_freezes
  WHEN OLD.active = 0 OR NEW.active <> 0
    OR NEW.freeze_digest IS NOT OLD.freeze_digest OR NEW.rc_build_id IS NOT OLD.rc_build_id
    OR NEW.taxonomy_revision IS NOT OLD.taxonomy_revision OR NEW.price_table_digest IS NOT OLD.price_table_digest
    OR NEW.target_repo IS NOT OLD.target_repo OR NEW.trial_branch IS NOT OLD.trial_branch
    OR NEW.inject_branch IS NOT OLD.inject_branch OR NEW.base_commit IS NOT OLD.base_commit
    OR NEW.content_json IS NOT OLD.content_json OR NEW.installed_unix IS NOT OLD.installed_unix
    OR NEW.installed_seq IS NOT OLD.installed_seq
  BEGIN SELECT RAISE(ABORT, 'M5: 凍結列只允許 active 1→0 一次'); END;
CREATE TRIGGER measurement_freezes_no_delete BEFORE DELETE ON measurement_freezes
  BEGIN SELECT RAISE(ABORT, 'M5: 凍結列 append-only'); END;

-- 2. lane、claim 與 lane 關聯、issue 事件（R1／R2；S-01、S-18）；r2：lane 開啟需 owner 簽註參照（finding 10）
CREATE TABLE measurement_lanes (
  lane_id TEXT PRIMARY KEY,
  freeze_digest TEXT NOT NULL REFERENCES measurement_freezes(freeze_digest),
  kind TEXT NOT NULL CHECK (kind IN ('coverage','fault_injection')),
  reason TEXT NOT NULL CHECK (length(trim(reason)) > 0),
  scenario TEXT CHECK (scenario IS NULL OR scenario IN ('core_kill','daemon_kill','container_restart','hot_upgrade',
    'provider_config_corruption','selection_mismatch','candidate_state_access','build_id_mismatch','target_movement','c9_concurrent_claim')),
  signoff TEXT NOT NULL CHECK (length(trim(signoff)) > 0),
  opened_unix INTEGER NOT NULL,
  opened_seq INTEGER NOT NULL,
  closed_unix INTEGER,
  CHECK ((kind = 'fault_injection') = (scenario IS NOT NULL))
);
CREATE TRIGGER measurement_lanes_immutable BEFORE UPDATE ON measurement_lanes
  WHEN OLD.closed_unix IS NOT NULL OR NEW.closed_unix IS NULL
    OR NEW.lane_id IS NOT OLD.lane_id OR NEW.freeze_digest IS NOT OLD.freeze_digest OR NEW.kind IS NOT OLD.kind
    OR NEW.reason IS NOT OLD.reason OR NEW.scenario IS NOT OLD.scenario OR NEW.signoff IS NOT OLD.signoff
    OR NEW.opened_unix IS NOT OLD.opened_unix OR NEW.opened_seq IS NOT OLD.opened_seq
  BEGIN SELECT RAISE(ABORT, 'M5: lane 只允許 closed_unix 寫入一次'); END;
CREATE TRIGGER measurement_lanes_no_delete BEFORE DELETE ON measurement_lanes
  BEGIN SELECT RAISE(ABORT, 'M5: lane append-only'); END;

-- 提交時間（R3）。store submit 交易的最後一個語句寫入；有此列＝提交已完成。
CREATE TABLE claim_clock (
  claim_id TEXT PRIMARY KEY REFERENCES claims(claim_id),
  submitted_unix INTEGER NOT NULL CHECK (submitted_unix > 0)
);
CREATE TRIGGER claim_clock_immutable BEFORE UPDATE ON claim_clock
  BEGIN SELECT RAISE(ABORT, 'M5: 提交時間不可改寫'); END;
CREATE TRIGGER claim_clock_no_delete BEFORE DELETE ON claim_clock
  BEGIN SELECT RAISE(ABORT, 'M5: 提交時間 append-only'); END;

CREATE TABLE claim_lanes (
  claim_id TEXT PRIMARY KEY REFERENCES claims(claim_id),
  lane_id TEXT NOT NULL REFERENCES measurement_lanes(lane_id)
);
-- I-LNE：lane 只能在 claim_clock 寫入之前（＝同一個提交交易內）掛上；lane 必須 open。
CREATE TRIGGER claim_lanes_only_at_submit BEFORE INSERT ON claim_lanes
  WHEN EXISTS (SELECT 1 FROM claim_clock c WHERE c.claim_id = NEW.claim_id)
    OR NOT EXISTS (SELECT 1 FROM measurement_lanes l WHERE l.lane_id = NEW.lane_id AND l.closed_unix IS NULL)
  BEGIN SELECT RAISE(ABORT, 'M5: lane 只能在提交交易內掛上且 lane 必須 open'); END;
-- I-TGT（r2，finding 3）：fault_injection lane 的 claim 只能指向凍結的 inject_branch；coverage lane 只能指向 trial_branch。
CREATE TRIGGER claim_lanes_target_branch_rule BEFORE INSERT ON claim_lanes
  WHEN NOT EXISTS (
    SELECT 1 FROM measurement_lanes l
      JOIN measurement_freezes f ON f.freeze_digest = l.freeze_digest
      JOIN claims c ON c.claim_id = NEW.claim_id
     WHERE l.lane_id = NEW.lane_id AND c.repo = f.target_repo
       AND c.target_branch = CASE l.kind WHEN 'fault_injection' THEN f.inject_branch ELSE f.trial_branch END)
  BEGIN SELECT RAISE(ABORT, 'M5: lane claim 的 target 不在凍結白名單（注入→inject_branch、覆蓋→trial_branch）'); END;
CREATE TRIGGER claim_lanes_immutable BEFORE UPDATE ON claim_lanes
  BEGIN SELECT RAISE(ABORT, 'M5: claim lane 不可改寫'); END;
CREATE TRIGGER claim_lanes_no_delete BEFORE DELETE ON claim_lanes
  BEGIN SELECT RAISE(ABORT, 'M5: claim lane append-only'); END;
-- I-TGT（r2，finding 1、3）：凍結有效時，無 lane 的 claim（cohort）只能指向 target_repo 的 trial_branch。
CREATE TRIGGER claim_clock_target_branch_rule BEFORE INSERT ON claim_clock
  WHEN EXISTS (SELECT 1 FROM measurement_freezes f WHERE f.active = 1)
    AND NOT EXISTS (SELECT 1 FROM claim_lanes cl WHERE cl.claim_id = NEW.claim_id)
    AND NOT EXISTS (
      SELECT 1 FROM claims c JOIN measurement_freezes f ON f.active = 1
       WHERE c.claim_id = NEW.claim_id AND c.repo = f.target_repo AND c.target_branch = f.trial_branch)
  BEGIN SELECT RAISE(ABORT, 'M5: 凍結有效時 cohort claim 只能指向 trial_branch'); END;

-- r2（finding 10）：skip 必須帶封閉理由、證據與 owner 簽註參照
CREATE TABLE cohort_issue_events (
  event_id TEXT PRIMARY KEY,
  freeze_digest TEXT NOT NULL REFERENCES measurement_freezes(freeze_digest),
  repo TEXT NOT NULL,
  issue TEXT NOT NULL,
  kind TEXT NOT NULL CHECK (kind IN ('skip','rc_defect_added')),
  reason TEXT NOT NULL CHECK (length(trim(reason)) > 0),
  skip_reason TEXT CHECK (skip_reason IS NULL OR skip_reason IN ('upstream_closed','duplicate','not_reproducible_at_base')),
  evidence TEXT,
  signoff TEXT,
  recorded_unix INTEGER NOT NULL,
  recorded_seq INTEGER NOT NULL,
  UNIQUE (freeze_digest, repo, issue, kind),
  CHECK ((kind = 'skip') = (skip_reason IS NOT NULL)),
  CHECK (kind <> 'skip' OR (coalesce(length(trim(evidence)), 0) > 0 AND coalesce(length(trim(signoff)), 0) > 0))
);
CREATE TRIGGER cohort_issue_events_immutable BEFORE UPDATE ON cohort_issue_events
  BEGIN SELECT RAISE(ABORT, 'M5: issue 事件不可改寫'); END;
CREATE TRIGGER cohort_issue_events_no_delete BEFORE DELETE ON cohort_issue_events
  BEGIN SELECT RAISE(ABORT, 'M5: issue 事件 append-only'); END;

-- 子 claim（C-4）：既有 claims 表只加 INSERT 守衛，不改欄位（r4：建立者改為 Core 的 spawn 交易，見第 7b 節）。
-- r5（finding 9）：本觸發器是 0006 新增、掛在既有表上的 INSERT 守衛——schema 物件 additive，但會改變既有 DML 行為
-- （父已結案、target 或 root 不一致的子 claim INSERT 被拒）；F-MIG10 以 M1～M4 全部 store／daemon 測試在 v6 schema 上零失敗守護
CREATE TRIGGER claims_parent_open_same_target BEFORE INSERT ON claims
  WHEN NEW.parent_claim_id IS NOT NULL AND NOT EXISTS (
    SELECT 1 FROM claims p WHERE p.claim_id = NEW.parent_claim_id AND p.closure_kind IS NULL
      AND p.repo = NEW.repo AND p.target_branch = NEW.target_branch AND p.root_claim_id = NEW.root_claim_id)
  BEGIN SELECT RAISE(ABORT, 'M5: parent 必須未結案、同 target、root 一致'); END;

-- A→B（P3）
CREATE TABLE claim_spec_inputs (
  claim_id TEXT NOT NULL REFERENCES claims(claim_id),
  input_claim_id TEXT NOT NULL REFERENCES claims(claim_id),
  recorded_seq INTEGER NOT NULL,
  PRIMARY KEY (claim_id, input_claim_id),
  CHECK (claim_id <> input_claim_id)
);
CREATE TRIGGER claim_spec_inputs_only_at_submit BEFORE INSERT ON claim_spec_inputs
  WHEN EXISTS (SELECT 1 FROM claim_clock c WHERE c.claim_id = NEW.claim_id)
    OR NOT EXISTS (SELECT 1 FROM claims c WHERE c.claim_id = NEW.input_claim_id AND c.closure_kind = 'done')
  BEGIN SELECT RAISE(ABORT, 'M5: spec 輸入只能在提交交易內登記，且必須是已 done 的 claim'); END;
CREATE TRIGGER claim_spec_inputs_immutable BEFORE UPDATE ON claim_spec_inputs
  BEGIN SELECT RAISE(ABORT, 'M5: spec 輸入不可改寫'); END;
CREATE TRIGGER claim_spec_inputs_no_delete BEFORE DELETE ON claim_spec_inputs
  BEGIN SELECT RAISE(ABORT, 'M5: spec 輸入 append-only'); END;

-- 3. 時鐘旁表（N-1）
CREATE TABLE job_result_clock (
  job_id TEXT NOT NULL,
  attempt INTEGER NOT NULL,
  terminal_unix INTEGER NOT NULL CHECK (terminal_unix > 0),
  PRIMARY KEY (job_id, attempt),
  FOREIGN KEY (job_id, attempt) REFERENCES jobs(job_id, attempt)
);
CREATE TRIGGER job_result_clock_immutable BEFORE UPDATE ON job_result_clock
  BEGIN SELECT RAISE(ABORT, 'M5: job 終態時間不可改寫'); END;
CREATE TRIGGER job_result_clock_no_delete BEFORE DELETE ON job_result_clock
  BEGIN SELECT RAISE(ABORT, 'M5: job 終態時間 append-only'); END;
-- r2（finding 5）：op_id＝thala-ctl 經 THALA_OP_ID 傳入的 host 操作編號；報表以它把 ops.jsonl 的 exec decide 對到 decisions.kind
CREATE TABLE decision_clock (
  decision_id TEXT PRIMARY KEY REFERENCES decisions(decision_id),
  decided_unix INTEGER NOT NULL CHECK (decided_unix > 0),
  op_id TEXT
);
CREATE INDEX decision_clock_op ON decision_clock(op_id) WHERE op_id IS NOT NULL;
CREATE TRIGGER decision_clock_immutable BEFORE UPDATE ON decision_clock
  BEGIN SELECT RAISE(ABORT, 'M5: decision 時間不可改寫'); END;
CREATE TRIGGER decision_clock_no_delete BEFORE DELETE ON decision_clock
  BEGIN SELECT RAISE(ABORT, 'M5: decision 時間 append-only'); END;
CREATE TABLE approval_waits (
  claim_id TEXT NOT NULL REFERENCES claims(claim_id),
  ship_candidate_id TEXT NOT NULL,
  opened_unix INTEGER NOT NULL,
  opened_seq INTEGER NOT NULL,
  PRIMARY KEY (claim_id, ship_candidate_id)
);
CREATE TRIGGER approval_waits_immutable BEFORE UPDATE ON approval_waits
  BEGIN SELECT RAISE(ABORT, 'M5: 等待紀錄不可改寫'); END;
CREATE TRIGGER approval_waits_no_delete BEFORE DELETE ON approval_waits
  BEGIN SELECT RAISE(ABORT, 'M5: 等待紀錄 append-only'); END;
-- r2（finding 8、19）：cause 區分試跑自身用量、外部耗盡、限流、手動、隔離事故（實作期修訂，見 §4.15a WP8）；只有 envelope_trial_usage 可進 adjusted 扣除
CREATE TABLE suspension_spans (
  span_id TEXT PRIMARY KEY,
  freeze_digest TEXT NOT NULL REFERENCES measurement_freezes(freeze_digest),
  cause TEXT NOT NULL CHECK (cause IN ('envelope_trial_usage','external_exhaustion','provider_throttle','manual','isolation_incident')),
  started_unix INTEGER NOT NULL,
  ended_unix INTEGER,
  start_reason TEXT NOT NULL,
  resume_note TEXT,
  signoff TEXT,
  CHECK ((ended_unix IS NULL) = (resume_note IS NULL))
);
CREATE TRIGGER suspension_spans_end_once BEFORE UPDATE ON suspension_spans
  WHEN OLD.ended_unix IS NOT NULL OR NEW.ended_unix IS NULL OR NEW.span_id IS NOT OLD.span_id
    OR NEW.freeze_digest IS NOT OLD.freeze_digest OR NEW.cause IS NOT OLD.cause
    OR NEW.started_unix IS NOT OLD.started_unix OR NEW.start_reason IS NOT OLD.start_reason
  BEGIN SELECT RAISE(ABORT, 'M5: 暫停時段只允許結束一次'); END;
CREATE TRIGGER suspension_spans_no_delete BEFORE DELETE ON suspension_spans
  BEGIN SELECT RAISE(ABORT, 'M5: 暫停時段 append-only'); END;

-- 4. 介入、follow-up、撤銷、witness（X2、X3、R4）
CREATE TABLE interventions (
  intervention_id TEXT PRIMARY KEY,
  claim_id TEXT REFERENCES claims(claim_id),
  freeze_digest TEXT REFERENCES measurement_freezes(freeze_digest),
  taxonomy_revision TEXT NOT NULL,
  kind TEXT NOT NULL CHECK (kind IN ('manual_retry','manual_agent_switch','takeover','manual_git_fix',
    'data_supplement','break_glass','forced_reconcile','bypass_override','malfunction_decision',
    'submission','final_approval','spec_question_answer','unqualified_reapproval')),
  source TEXT NOT NULL CHECK (source IN ('main_agent_declared','classified_from_operator_action','detected_by_witness')),
  actions_json TEXT NOT NULL DEFAULT '[]' CHECK (json_valid(actions_json) AND json_type(actions_json) = 'array'),
  detail TEXT NOT NULL CHECK (length(trim(detail)) > 0),
  decision_id TEXT REFERENCES decisions(decision_id),
  op_id TEXT,
  signoff TEXT,
  -- r3（finding 2；實作期修訂，見 §4.15a WP5）：去重鍵＝mutation:<表>:<row_id>:<最後未成對 observed audit_id>、
  -- witness:<表>:e<epoch>:d<actual-expected>、rowid:<表>:e<epoch>:<gap>、triggers:<集合 digest>、worktree:<job>:<attempt>、ops:<op_id>。
  -- epoch＝該表已沖銷或已 confirm 的 witness／rowid 自動列數；自動寫列不改變同一偵測的鍵；舊 witness／rowid 格式視為過時。
  detection_key TEXT,
  occurred_unix INTEGER NOT NULL,              -- r5（finding 4、6）：事件實際時刻；自動列＝偵測時刻
  recorded_unix INTEGER NOT NULL,
  recorded_seq INTEGER NOT NULL,
  CHECK (occurred_unix <= recorded_unix),
  CHECK ((source = 'detected_by_witness') = (detection_key IS NOT NULL)),
  CHECK (kind = 'break_glass' OR claim_id IS NOT NULL),
  CHECK (kind <> 'break_glass' OR json_array_length(actions_json) > 0),
  CHECK (kind <> 'malfunction_decision' OR decision_id IS NOT NULL),
  CHECK (source <> 'classified_from_operator_action' OR op_id IS NOT NULL),
  -- r2（finding 4）：人工把變更型動作歸為不計入，必須帶 owner 簽註參照
  CHECK (source <> 'classified_from_operator_action'
    OR kind NOT IN ('submission','final_approval','spec_question_answer','unqualified_reapproval')
    OR coalesce(length(trim(signoff)), 0) > 0)
);
CREATE INDEX interventions_claim ON interventions(claim_id);
CREATE UNIQUE INDEX interventions_op_once ON interventions(op_id) WHERE op_id IS NOT NULL;
CREATE UNIQUE INDEX interventions_detection_once ON interventions(detection_key) WHERE detection_key IS NOT NULL;
CREATE TRIGGER interventions_immutable BEFORE UPDATE ON interventions
  BEGIN SELECT RAISE(ABORT, 'M5: 介入紀錄不可改寫'); END;
CREATE TRIGGER interventions_no_delete BEFORE DELETE ON interventions
  BEGIN SELECT RAISE(ABORT, 'M5: 介入紀錄 append-only'); END;
-- r4（m5-owner-8）：follow-up 改綁事後開的 bug issue（所有 break-glass 一致；L1936 的 bug claim 以 issue 實現，§0.4 C-15）
CREATE TABLE intervention_follow_ups (
  intervention_id TEXT PRIMARY KEY REFERENCES interventions(intervention_id),
  repo TEXT NOT NULL CHECK (length(trim(repo)) > 0),
  issue TEXT NOT NULL CHECK (length(issue) BETWEEN 1 AND 10 AND issue NOT GLOB '*[^0-9]*' AND substr(issue, 1, 1) <> '0'),
  recorded_unix INTEGER NOT NULL,
  recorded_seq INTEGER NOT NULL
);
CREATE INDEX intervention_follow_ups_issue ON intervention_follow_ups(repo, issue);
CREATE TRIGGER intervention_follow_ups_break_glass_only BEFORE INSERT ON intervention_follow_ups
  WHEN NOT EXISTS (SELECT 1 FROM interventions i WHERE i.intervention_id = NEW.intervention_id AND i.kind = 'break_glass')
  BEGIN SELECT RAISE(ABORT, 'M5: follow-up 只能接 break-glass'); END;
-- r4（m5-owner-8）：凍結期間記錄的 break-glass，其 follow-up issue 必須在凍結內容的 source_repo
CREATE TRIGGER intervention_follow_ups_source_repo BEFORE INSERT ON intervention_follow_ups
  WHEN EXISTS (SELECT 1 FROM interventions i JOIN measurement_freezes f ON f.freeze_digest = i.freeze_digest
     WHERE i.intervention_id = NEW.intervention_id AND json_extract(f.content_json, '$.source_repo') IS NOT NEW.repo)
  BEGIN SELECT RAISE(ABORT, 'M5: 凍結期間 break-glass 的 follow-up issue 必須在凍結的 source_repo'); END;
CREATE TRIGGER intervention_follow_ups_immutable BEFORE UPDATE ON intervention_follow_ups
  BEGIN SELECT RAISE(ABORT, 'M5: follow-up 不可改寫'); END;
CREATE TRIGGER intervention_follow_ups_no_delete BEFORE DELETE ON intervention_follow_ups
  BEGIN SELECT RAISE(ABORT, 'M5: follow-up append-only'); END;
-- r5（finding 3、4、7；m5-owner-21）：forge worker 代取的 issue 讀回快照；report 只讀本表、不持有 token；title／body 原文不入庫
-- r6（N2）：issue 讀回一律無條件請求，刪除 not_modified；未發請求不寫列，刪除 no_token、budget_exhausted；欄位形狀依 fetch 收緊
CREATE TABLE follow_up_issue_checks (
  check_id TEXT PRIMARY KEY,
  repo TEXT NOT NULL CHECK (length(trim(repo)) > 0),
  issue TEXT NOT NULL CHECK (length(issue) BETWEEN 1 AND 10 AND issue NOT GLOB '*[^0-9]*' AND substr(issue, 1, 1) <> '0'),
  request_id TEXT NOT NULL REFERENCES forge_refresh_requests(request_id),
  fetch TEXT NOT NULL CHECK (fetch IN ('fetched','not_found','moved','forge_unavailable')),
  http_status INTEGER CHECK (http_status IS NULL OR http_status BETWEEN 100 AND 599),
  is_pull_request INTEGER CHECK (is_pull_request IS NULL OR is_pull_request IN (0,1)),
  created_unix INTEGER,
  author_login TEXT,
  state TEXT CHECK (state IS NULL OR state IN ('open','closed')),
  markers_json TEXT NOT NULL DEFAULT '[]' CHECK (json_valid(markers_json) AND json_type(markers_json) = 'array'),
  body_digest TEXT CHECK (body_digest IS NULL OR length(body_digest) = 64),
  etag TEXT,
  checked_unix INTEGER NOT NULL,
  recorded_seq INTEGER NOT NULL,
  CHECK ((fetch = 'forge_unavailable') = (http_status IS NULL)),
  CHECK (fetch NOT IN ('fetched','moved') OR (is_pull_request IS NOT NULL AND created_unix IS NOT NULL
    AND author_login IS NOT NULL AND state IS NOT NULL AND body_digest IS NOT NULL)),
  CHECK (fetch NOT IN ('fetched','moved') OR http_status = 200),
  CHECK (fetch <> 'not_found' OR http_status IN (404, 410)),
  CHECK (fetch IN ('fetched','moved') OR (is_pull_request IS NULL AND created_unix IS NULL AND author_login IS NULL
    AND state IS NULL AND body_digest IS NULL AND markers_json = '[]'))
);
CREATE INDEX follow_up_issue_checks_issue ON follow_up_issue_checks(repo, issue, recorded_seq);
CREATE TRIGGER follow_up_issue_checks_registered_only BEFORE INSERT ON follow_up_issue_checks
  WHEN NOT EXISTS (SELECT 1 FROM intervention_follow_ups f WHERE f.repo = NEW.repo AND f.issue = NEW.issue)
    OR NOT EXISTS (SELECT 1 FROM forge_refresh_requests r WHERE r.request_id = NEW.request_id
       AND r.object_key = 'issue:' || NEW.repo || '#' || NEW.issue)
  BEGIN SELECT RAISE(ABORT, 'M5: issue 讀回必須對應已登記的 follow-up 與同 key 的 forge 請求'); END;
CREATE TRIGGER follow_up_issue_checks_immutable BEFORE UPDATE ON follow_up_issue_checks
  BEGIN SELECT RAISE(ABORT, 'M5: issue 讀回快照不可改寫'); END;
CREATE TRIGGER follow_up_issue_checks_no_delete BEFORE DELETE ON follow_up_issue_checks
  BEGIN SELECT RAISE(ABORT, 'M5: issue 讀回快照 append-only'); END;
-- r2（finding 23）：witness 誤報的 owner 沖銷；只能沖銷 detected_by_witness 列，原列不刪
CREATE TABLE intervention_retractions (
  intervention_id TEXT PRIMARY KEY REFERENCES interventions(intervention_id),
  signoff TEXT NOT NULL CHECK (length(trim(signoff)) > 0),
  reason TEXT NOT NULL CHECK (length(trim(reason)) > 0),
  recorded_unix INTEGER NOT NULL,
  recorded_seq INTEGER NOT NULL
);
CREATE TRIGGER intervention_retractions_witness_only BEFORE INSERT ON intervention_retractions
  WHEN NOT EXISTS (SELECT 1 FROM interventions i WHERE i.intervention_id = NEW.intervention_id AND i.source = 'detected_by_witness')
  BEGIN SELECT RAISE(ABORT, 'M5: 只能沖銷 witness 自動寫入的介入列'); END;
CREATE TRIGGER intervention_retractions_immutable BEFORE UPDATE ON intervention_retractions
  BEGIN SELECT RAISE(ABORT, 'M5: 沖銷紀錄不可改寫'); END;
CREATE TRIGGER intervention_retractions_no_delete BEFORE DELETE ON intervention_retractions
  BEGIN SELECT RAISE(ABORT, 'M5: 沖銷紀錄 append-only'); END;
-- witness 是可變計數表（store API 同交易 UPDATE）；不加 immutable 觸發器，改由 §4b 的變更稽核守直接 INSERT／UPDATE／DELETE
-- r3（finding 1）：rowid_gap＝基線時 coalesce(max(rowid),0) − count(*)；只對「有無條件 BEFORE DELETE 守衛、且非 INTEGER PRIMARY KEY」的表填值，其餘 NULL（不檢查）。
-- 直連（recursive_triggers 預設 OFF）的 INSERT OR REPLACE 不觸發 DELETE 守衛：筆數不變但 rowid 跳號，由 rowid_gap 增加偵測。
CREATE TABLE state_witness (
  table_name TEXT PRIMARY KEY,
  expected_rows INTEGER NOT NULL CHECK (expected_rows >= 0),
  rowid_gap INTEGER CHECK (rowid_gap IS NULL OR rowid_gap >= 0)
);

-- 4b. 可變表變更稽核（r2 finding 7；r3 finding 1、2、5）：主 schema 的 AFTER INSERT／UPDATE／DELETE 觸發器記 observed；
-- store API 連線由 connection.rs 單一 helper（install_mutation_attest）建立 TEMP 觸發器 <t>_mutation_attest_{insert,update,delete} 記 attested。
-- 每個 (table_name, row_id) 的 observed 數必須等於 attested 數（扣除 owner 沖銷差額）；多出 observed＝不經 store API 的直接寫入（含 REPLACE、DELETE＋INSERT）。
-- 主 schema 觸發器不得引用 temp schema（SQLite 限制，r2 實測），故以成對列實作來源區分。
-- 實測（SQLite 3.45.1，r3）：同一列事件 TEMP 觸發器先於 main 觸發器執行，attested 的 audit_id＝observed 的 audit_id − 1（逐列相鄰）。
-- r3（finding 5）：不寫牆鐘；排序以 audit_id；facts_seq_hint 只讀當下 sequence.next（可為 NULL；稽核觸發器絕不 RAISE，不得擋住既有寫入）。
CREATE TABLE mutation_audit (
  audit_id INTEGER PRIMARY KEY,
  table_name TEXT NOT NULL,
  row_id INTEGER NOT NULL,
  op TEXT NOT NULL CHECK (op IN ('insert','update','delete')),
  kind TEXT NOT NULL CHECK (kind IN ('observed','attested')),
  facts_seq_hint INTEGER
);
CREATE INDEX mutation_audit_row ON mutation_audit(table_name, row_id);
CREATE TRIGGER mutation_audit_immutable BEFORE UPDATE ON mutation_audit
  BEGIN SELECT RAISE(ABORT, 'M5: mutation audit 不可改寫'); END;
-- r3（finding 5）：保留／彙總。只有被 rollup 涵蓋的列可刪；rollup 只能涵蓋「無 active 凍結、範圍內每列皆成對相鄰、
-- 不含目前最大 audit_id（避免 rowid 重用）、不與既有 rollup 重疊、筆數相符」的範圍——未成對（含已沖銷）的差額證據永不可刪。
CREATE TABLE mutation_audit_rollups (
  first_audit_id INTEGER PRIMARY KEY,
  last_audit_id INTEGER NOT NULL,
  row_count INTEGER NOT NULL CHECK (row_count >= 0),
  per_table_json TEXT NOT NULL CHECK (json_valid(per_table_json) AND json_type(per_table_json) = 'object'),
  rows_digest TEXT NOT NULL CHECK (length(rows_digest) = 64),
  recorded_unix INTEGER NOT NULL,
  recorded_seq INTEGER NOT NULL,
  CHECK (last_audit_id >= first_audit_id)
);
CREATE TRIGGER mutation_audit_rollups_balanced_only BEFORE INSERT ON mutation_audit_rollups
  WHEN EXISTS (SELECT 1 FROM measurement_freezes f WHERE f.active = 1)
    OR NEW.last_audit_id >= (SELECT coalesce(max(m.audit_id), 0) FROM mutation_audit m)
    OR EXISTS (SELECT 1 FROM mutation_audit_rollups r WHERE NEW.first_audit_id <= r.last_audit_id AND NEW.last_audit_id >= r.first_audit_id)
    OR NEW.row_count <> (SELECT count(*) FROM mutation_audit m WHERE m.audit_id BETWEEN NEW.first_audit_id AND NEW.last_audit_id)
    OR EXISTS (SELECT 1 FROM mutation_audit o
         WHERE o.audit_id BETWEEN NEW.first_audit_id AND NEW.last_audit_id AND o.kind = 'observed'
           AND NOT EXISTS (SELECT 1 FROM mutation_audit a WHERE a.audit_id = o.audit_id - 1 AND a.audit_id >= NEW.first_audit_id
             AND a.kind = 'attested' AND a.table_name = o.table_name AND a.row_id = o.row_id AND a.op = o.op))
    OR EXISTS (SELECT 1 FROM mutation_audit a
         WHERE a.audit_id BETWEEN NEW.first_audit_id AND NEW.last_audit_id AND a.kind = 'attested'
           AND NOT EXISTS (SELECT 1 FROM mutation_audit o WHERE o.audit_id = a.audit_id + 1 AND o.audit_id <= NEW.last_audit_id
             AND o.kind = 'observed' AND o.table_name = a.table_name AND o.row_id = a.row_id AND o.op = a.op))
  BEGIN SELECT RAISE(ABORT, 'M5: rollup 只能涵蓋無 active 凍結、全部成對、不含最新列、不重疊且筆數相符的範圍'); END;
CREATE TRIGGER mutation_audit_rollups_immutable BEFORE UPDATE ON mutation_audit_rollups
  BEGIN SELECT RAISE(ABORT, 'M5: rollup 不可改寫'); END;
CREATE TRIGGER mutation_audit_rollups_no_delete BEFORE DELETE ON mutation_audit_rollups
  BEGIN SELECT RAISE(ABORT, 'M5: rollup append-only'); END;
CREATE TRIGGER mutation_audit_delete_rolled_up_only BEFORE DELETE ON mutation_audit
  WHEN NOT EXISTS (SELECT 1 FROM mutation_audit_rollups r WHERE OLD.audit_id BETWEEN r.first_audit_id AND r.last_audit_id)
  BEGIN SELECT RAISE(ABORT, 'M5: mutation audit 只能刪除已彙總的成對範圍'); END;
-- r3（finding 2）：可變表稽核誤報的 owner 沖銷（與 intervention_retractions 同型：原列保留、只記差額）。
-- 觸發器核對 through_audit_id 時點該 (table_name,row_id) 的 observed／attested 數；verdict 以 through 最大的一列扣除差額，
-- 之後新增的未成對列仍會判定；必須綁一列已經 owner 沖銷（intervention_retractions）的 mutation 偵測介入列。
CREATE TABLE mutation_audit_retractions (
  table_name TEXT NOT NULL,
  row_id INTEGER NOT NULL,
  through_audit_id INTEGER NOT NULL,
  observed_count INTEGER NOT NULL CHECK (observed_count >= 0),
  attested_count INTEGER NOT NULL CHECK (attested_count >= 0),
  intervention_id TEXT NOT NULL REFERENCES interventions(intervention_id),
  signoff TEXT NOT NULL CHECK (length(trim(signoff)) > 0),
  reason TEXT NOT NULL CHECK (length(trim(reason)) > 0),
  recorded_unix INTEGER NOT NULL,
  recorded_seq INTEGER NOT NULL,
  PRIMARY KEY (table_name, row_id, through_audit_id),
  CHECK (observed_count > attested_count)
);
CREATE TRIGGER mutation_audit_retractions_counts_match BEFORE INSERT ON mutation_audit_retractions
  WHEN NEW.observed_count <> (SELECT count(*) FROM mutation_audit m WHERE m.table_name = NEW.table_name
         AND m.row_id = NEW.row_id AND m.kind = 'observed' AND m.audit_id <= NEW.through_audit_id)
    OR NEW.attested_count <> (SELECT count(*) FROM mutation_audit m WHERE m.table_name = NEW.table_name
         AND m.row_id = NEW.row_id AND m.kind = 'attested' AND m.audit_id <= NEW.through_audit_id)
    OR EXISTS (SELECT 1 FROM mutation_audit_retractions x WHERE x.table_name = NEW.table_name
         AND x.row_id = NEW.row_id AND x.through_audit_id >= NEW.through_audit_id)
    OR NOT EXISTS (SELECT 1 FROM interventions i JOIN intervention_retractions ir ON ir.intervention_id = i.intervention_id
         WHERE i.intervention_id = NEW.intervention_id AND i.source = 'detected_by_witness'
           AND substr(i.detection_key, 1, length('mutation:' || NEW.table_name || ':' || NEW.row_id || ':'))
               = 'mutation:' || NEW.table_name || ':' || NEW.row_id || ':')
  BEGIN SELECT RAISE(ABORT, 'M5: 稽核沖銷必須核對當下計數、晚於前一次沖銷，且綁已沖銷的 mutation 偵測介入列'); END;
CREATE TRIGGER mutation_audit_retractions_immutable BEFORE UPDATE ON mutation_audit_retractions
  BEGIN SELECT RAISE(ABORT, 'M5: 稽核沖銷不可改寫'); END;
CREATE TRIGGER mutation_audit_retractions_no_delete BEFORE DELETE ON mutation_audit_retractions
  BEGIN SELECT RAISE(ABORT, 'M5: 稽核沖銷 append-only'); END;

-- 4c. workspace 摘要與 ops 鏈簽收（r2，finding 7）
CREATE TABLE worktree_digests (
  job_id TEXT NOT NULL,
  attempt INTEGER NOT NULL,
  checkpoint TEXT NOT NULL CHECK (checkpoint IN ('before_agent','agent_exited','before_harvest')),
  head_commit TEXT NOT NULL CHECK (length(head_commit) = 40),
  tree_digest TEXT NOT NULL CHECK (length(tree_digest) = 64),
  recorded_unix INTEGER NOT NULL,
  recorded_seq INTEGER NOT NULL,
  PRIMARY KEY (job_id, attempt, checkpoint),
  FOREIGN KEY (job_id, attempt) REFERENCES jobs(job_id, attempt)
);
CREATE TRIGGER worktree_digests_immutable BEFORE UPDATE ON worktree_digests
  BEGIN SELECT RAISE(ABORT, 'M5: worktree 摘要不可改寫'); END;
CREATE TRIGGER worktree_digests_no_delete BEFORE DELETE ON worktree_digests
  BEGIN SELECT RAISE(ABORT, 'M5: worktree 摘要 append-only'); END;
-- 每次 harvest 的 root 摘要請求／答覆（實作期修訂，見 §4.15a WP8）
CREATE TABLE harvest_digest_events (
  job_id TEXT NOT NULL,
  attempt INTEGER NOT NULL,
  request_seq INTEGER NOT NULL CHECK (request_seq >= 1),
  event TEXT NOT NULL CHECK (event IN ('requested','done','failed','consumed')),
  head_commit TEXT,
  tree_digest TEXT,
  detail TEXT,
  recorded_unix INTEGER NOT NULL,
  recorded_seq INTEGER NOT NULL,
  PRIMARY KEY (job_id, attempt, request_seq, event),
  FOREIGN KEY (job_id, attempt) REFERENCES jobs(job_id, attempt),
  CHECK (
    (event = 'done' AND length(head_commit) = 40 AND length(tree_digest) = 64)
    OR (event = 'failed' AND head_commit IS NULL AND tree_digest IS NULL AND detail IS NOT NULL)
    OR (event IN ('requested','consumed') AND head_commit IS NULL AND tree_digest IS NULL)
  )
);
CREATE TRIGGER harvest_digest_events_immutable BEFORE UPDATE ON harvest_digest_events
  BEGIN SELECT RAISE(ABORT, 'M5: harvest 摘要事件不可改寫'); END;
CREATE TRIGGER harvest_digest_events_no_delete BEFORE DELETE ON harvest_digest_events
  BEGIN SELECT RAISE(ABORT, 'M5: harvest 摘要事件 append-only'); END;
CREATE TABLE ops_chain_receipts (
  op_id TEXT PRIMARY KEY,
  head_hash TEXT NOT NULL CHECK (length(head_hash) = 64),
  received_unix INTEGER NOT NULL,
  received_seq INTEGER NOT NULL
);
CREATE TRIGGER ops_chain_receipts_immutable BEFORE UPDATE ON ops_chain_receipts
  BEGIN SELECT RAISE(ABORT, 'M5: ops 簽收不可改寫'); END;
CREATE TRIGGER ops_chain_receipts_no_delete BEFORE DELETE ON ops_chain_receipts
  BEGIN SELECT RAISE(ABORT, 'M5: ops 簽收 append-only'); END;

-- 5. 隔離、外連、限流、包絡（S2、X4、m5-owner-4、RK-3／RK-4）
-- r2（finding 14）：探針在 agent 啟動前與 agent 結束後各跑一次，結果經 pipe 回 daemon（不經 job 可寫檔）
CREATE TABLE isolation_probes (
  job_id TEXT NOT NULL,
  attempt INTEGER NOT NULL,
  checkpoint TEXT NOT NULL CHECK (checkpoint IN ('before_agent','agent_exited')),
  uid INTEGER NOT NULL,
  attempts INTEGER NOT NULL CHECK (attempts >= 0),
  denied INTEGER NOT NULL CHECK (denied >= 0 AND denied <= attempts),
  leaked_json TEXT NOT NULL CHECK (json_valid(leaked_json) AND json_type(leaked_json) = 'array'),
  residue_found INTEGER NOT NULL CHECK (residue_found >= 0),
  recorded_seq INTEGER NOT NULL,
  PRIMARY KEY (job_id, attempt, checkpoint),
  FOREIGN KEY (job_id, attempt) REFERENCES jobs(job_id, attempt)
);
CREATE TRIGGER isolation_probes_immutable BEFORE UPDATE ON isolation_probes
  BEGIN SELECT RAISE(ABORT, 'M5: 探針紀錄不可改寫'); END;
CREATE TRIGGER isolation_probes_no_delete BEFORE DELETE ON isolation_probes
  BEGIN SELECT RAISE(ABORT, 'M5: 探針紀錄 append-only'); END;
-- r2（finding 12）：含 UDP 與 TIME_WAIT；uid 欄為 0（TIME_WAIT 等）者 job 為 NULL，以時窗歸到容器層
-- 外連樣本、解析與判定（實作期修訂，見 §4.15a WP8）
CREATE TABLE egress_samples (
  sample_id INTEGER PRIMARY KEY,
  job_id TEXT,
  attempt INTEGER,
  proto TEXT NOT NULL CHECK (proto IN ('tcp','tcp6','udp','udp6')),
  socket_state TEXT NOT NULL,
  observed_unix_ms INTEGER NOT NULL,
  remote_addr TEXT NOT NULL,
  uid INTEGER CHECK (uid IS NULL OR uid >= 0),
  local_addr TEXT,
  CHECK ((job_id IS NULL) = (attempt IS NULL)),
  FOREIGN KEY (job_id, attempt) REFERENCES jobs(job_id, attempt)
);
CREATE INDEX egress_samples_job ON egress_samples(job_id, attempt);
CREATE TRIGGER egress_samples_immutable BEFORE UPDATE ON egress_samples
  BEGIN SELECT RAISE(ABORT, 'M5: 外連樣本不可改寫'); END;
CREATE TRIGGER egress_samples_no_delete BEFORE DELETE ON egress_samples
  BEGIN SELECT RAISE(ABORT, 'M5: 外連樣本 append-only'); END;
-- WP8 裁決（2026-10-27）：白名單解析由 root daemon 寫 store；外連判定由 stdin CLI 寫 store，Core 只讀（實作期修訂，見 §4.15a WP8）。
-- egress_resolutions：launch 時解析的白名單（每個 job attempt 一列）；egress_verdicts：每次判定追加一列（讀取端取同 session 最新）。
CREATE TABLE egress_resolutions (
  job_id TEXT NOT NULL,
  attempt INTEGER NOT NULL,
  harness TEXT NOT NULL,
  hosts_json TEXT NOT NULL CHECK (json_valid(hosts_json) AND json_type(hosts_json) = 'array'),
  ips_json TEXT NOT NULL CHECK (json_valid(ips_json) AND json_type(ips_json) = 'array'),
  unresolved_json TEXT NOT NULL CHECK (json_valid(unresolved_json) AND json_type(unresolved_json) = 'array'),
  recorded_unix INTEGER NOT NULL,
  recorded_seq INTEGER NOT NULL,
  PRIMARY KEY (job_id, attempt),
  FOREIGN KEY (job_id, attempt) REFERENCES jobs(job_id, attempt)
);
CREATE TRIGGER egress_resolutions_immutable BEFORE UPDATE ON egress_resolutions
  BEGIN SELECT RAISE(ABORT, 'M5: 外連白名單解析不可改寫'); END;
CREATE TRIGGER egress_resolutions_no_delete BEFORE DELETE ON egress_resolutions
  BEGIN SELECT RAISE(ABORT, 'M5: 外連白名單解析 append-only'); END;
CREATE TABLE egress_verdicts (
  verdict_id INTEGER PRIMARY KEY,
  session TEXT NOT NULL CHECK (length(session) BETWEEN 1 AND 128),
  job_id TEXT,
  attempt INTEGER,
  egress_suspect INTEGER NOT NULL CHECK (egress_suspect IN (0, 1)),
  verdict_json TEXT NOT NULL CHECK (json_valid(verdict_json) AND json_type(verdict_json) IN ('object','text')),
  recorded_unix INTEGER NOT NULL,
  recorded_seq INTEGER NOT NULL,
  CHECK ((job_id IS NULL) = (attempt IS NULL)),
  FOREIGN KEY (job_id, attempt) REFERENCES jobs(job_id, attempt)
);
CREATE INDEX egress_verdicts_session ON egress_verdicts(session, recorded_seq);
CREATE TRIGGER egress_verdicts_immutable BEFORE UPDATE ON egress_verdicts
  BEGIN SELECT RAISE(ABORT, 'M5: 外連判定不可改寫'); END;
CREATE TRIGGER egress_verdicts_no_delete BEFORE DELETE ON egress_verdicts
  BEGIN SELECT RAISE(ABORT, 'M5: 外連判定 append-only'); END;
CREATE TABLE provider_throttle_events (
  throttle_id TEXT PRIMARY KEY,
  provider TEXT NOT NULL CHECK (provider IN ('anthropic','google_vertex','open_ai','copilot','github')),
  observed_unix INTEGER NOT NULL,
  retry_after_secs INTEGER,
  job_id TEXT,
  attempt INTEGER,
  CHECK ((job_id IS NULL) = (attempt IS NULL))
);
CREATE TRIGGER provider_throttle_events_immutable BEFORE UPDATE ON provider_throttle_events
  BEGIN SELECT RAISE(ABORT, 'M5: 限流事件不可改寫'); END;
CREATE TRIGGER provider_throttle_events_no_delete BEFORE DELETE ON provider_throttle_events
  BEGIN SELECT RAISE(ABORT, 'M5: 限流事件 append-only'); END;
-- r2（finding 19）：trial_used 取試跑自身 job_usage 累計；account_signal 只作硬停止訊號
-- 實作期修訂，見 §4.15a WP4：+model（可空，依包絡列分列）；harness='control_group' 為對照臂 stdin 回報的保留列
-- （profile／model 為 NULL），只供回報時限判定，依 harness 彙總與 MAX(observed_unix) 的讀取端須排除
CREATE TABLE envelope_observations (
  observation_id TEXT PRIMARY KEY,
  harness TEXT NOT NULL,
  profile TEXT,
  model TEXT,
  trial_used_basis_points INTEGER NOT NULL CHECK (trial_used_basis_points >= 0),
  account_exhausted INTEGER NOT NULL DEFAULT 0 CHECK (account_exhausted IN (0,1)),
  condition TEXT NOT NULL CHECK (condition IN ('within','warn','suspended')),
  observed_unix INTEGER NOT NULL
);
CREATE TRIGGER envelope_observations_immutable BEFORE UPDATE ON envelope_observations
  BEGIN SELECT RAISE(ABORT, 'M5: 包絡觀測不可改寫'); END;
CREATE TRIGGER envelope_observations_no_delete BEFORE DELETE ON envelope_observations
  BEGIN SELECT RAISE(ABORT, 'M5: 包絡觀測 append-only'); END;

-- 6. capability tier 載入紀錄（L1311）
CREATE TABLE capability_tier_sets (
  revision TEXT PRIMARY KEY,
  body_digest TEXT NOT NULL UNIQUE CHECK (length(body_digest) = 64),
  body_json TEXT NOT NULL CHECK (json_valid(body_json)),
  loaded_unix INTEGER NOT NULL,
  loaded_seq INTEGER NOT NULL
);
CREATE TRIGGER capability_tier_sets_immutable BEFORE UPDATE ON capability_tier_sets
  BEGIN SELECT RAISE(ABORT, 'M5: tier 表紀錄不可改寫'); END;
CREATE TRIGGER capability_tier_sets_no_delete BEFORE DELETE ON capability_tier_sets
  BEGIN SELECT RAISE(ABORT, 'M5: tier 表紀錄 append-only'); END;

-- 7. shadow（X8、N3）：與 judgements 分表，永不成為 authority。
-- r4（m5-owner-14、-16）：表名去 provider 前綴（judgment_shadow_*）；結果由 daemon shadow worker 經 judgment provider 寫入，不再有匯入路徑
CREATE TABLE judgment_shadow_inputs (
  shadow_id TEXT PRIMARY KEY,
  claim_id TEXT NOT NULL REFERENCES claims(claim_id),
  job_id TEXT,
  attempt INTEGER,
  point TEXT NOT NULL CHECK (point IN ('sizing_and_usage_forecast','agent_model_selection',
    'cost_control_option_evaluation','model_capability_evidence')),
  request_json TEXT NOT NULL,
  request_digest TEXT NOT NULL CHECK (length(request_digest) = 64),
  actual_json TEXT NOT NULL,
  feature_schema_revision TEXT NOT NULL,
  recorded_unix INTEGER NOT NULL,
  recorded_seq INTEGER NOT NULL,
  CHECK ((job_id IS NULL) = (attempt IS NULL)),
  FOREIGN KEY (job_id, attempt) REFERENCES jobs(job_id, attempt)
);
CREATE UNIQUE INDEX judgment_shadow_inputs_once ON judgment_shadow_inputs(claim_id, point, request_digest);
CREATE TRIGGER judgment_shadow_inputs_immutable BEFORE UPDATE ON judgment_shadow_inputs
  BEGIN SELECT RAISE(ABORT, 'M5: shadow 輸入不可改寫'); END;
CREATE TRIGGER judgment_shadow_inputs_no_delete BEFORE DELETE ON judgment_shadow_inputs
  BEGIN SELECT RAISE(ABORT, 'M5: shadow 輸入 append-only'); END;
-- r5（m5-owner-22）：容器內 CONNECT 代理的每個連入請求一列（含拒絕）；代理經 pipe 交 daemon，由 store API 寫入；append-only
CREATE TABLE judgment_proxy_events (
  event_id TEXT PRIMARY KEY,
  peer_addr TEXT NOT NULL CHECK (peer_addr GLOB '127.0.0.1:[0-9]*'),
  peer_uid INTEGER CHECK (peer_uid IS NULL OR peer_uid >= 0),
  target TEXT CHECK (target IS NULL OR length(target) BETWEEN 1 AND 255),
  refusal TEXT CHECK (refusal IS NULL OR refusal IN ('peer_uid_not_allowed','peer_unresolved','method_not_connect',
    'malformed_request','ip_literal','host_not_allowed','port_not_allowed','resolved_address_not_public')),
  upstream_local_addr TEXT,
  upstream_remote_addr TEXT,
  opened_unix_ms INTEGER NOT NULL CHECK (opened_unix_ms > 0),
  closed_unix_ms INTEGER NOT NULL,
  bytes_up INTEGER NOT NULL DEFAULT 0 CHECK (bytes_up >= 0),
  bytes_down INTEGER NOT NULL DEFAULT 0 CHECK (bytes_down >= 0),
  recorded_seq INTEGER NOT NULL,
  CHECK (closed_unix_ms >= opened_unix_ms),
  -- 拒絕的請求不得有上游連線與轉送位元組；放行者必有目標
  CHECK (refusal IS NULL OR (upstream_local_addr IS NULL AND upstream_remote_addr IS NULL AND bytes_up = 0 AND bytes_down = 0)),
  CHECK (refusal IS NOT NULL OR target IS NOT NULL),
  CHECK (refusal NOT IN ('peer_uid_not_allowed','peer_unresolved') OR target IS NULL)
);
CREATE INDEX judgment_proxy_events_peer ON judgment_proxy_events(peer_addr, opened_unix_ms);
CREATE TRIGGER judgment_proxy_events_immutable BEFORE UPDATE ON judgment_proxy_events
  BEGIN SELECT RAISE(ABORT, 'M5: 代理事件不可改寫'); END;
CREATE TRIGGER judgment_proxy_events_no_delete BEFORE DELETE ON judgment_proxy_events
  BEGIN SELECT RAISE(ABORT, 'M5: 代理事件 append-only'); END;
-- r4（m5-owner-14）：每次 provider 嘗試一列；不含金鑰、header、request／response 原文；時間由 store 經 clock port 傳入
-- r5（finding 22）：只有連網嘗試（attempt ≥ 1）與兩種不連網終態（payload_refused、expired；attempt＝0）寫列；延後原因不寫列
CREATE TABLE judgment_provider_calls (
  call_id TEXT PRIMARY KEY,
  provider_id TEXT NOT NULL CHECK (length(trim(provider_id)) > 0),
  provider_kind TEXT NOT NULL CHECK (provider_kind IN ('jev')),
  shadow_id TEXT NOT NULL REFERENCES judgment_shadow_inputs(shadow_id),
  attempt INTEGER NOT NULL CHECK (attempt BETWEEN 0 AND 4),
  outcome TEXT NOT NULL CHECK (outcome IN ('answer','not_qualified','unavailable','timeout','transport_error','http_error',
    'rate_limited','malformed_reply','proxy_refused','payload_refused','expired')),
  http_status INTEGER CHECK (http_status IS NULL OR http_status BETWEEN 100 AND 599),
  started_unix_ms INTEGER NOT NULL CHECK (started_unix_ms > 0),
  finished_unix_ms INTEGER NOT NULL,
  local_addr TEXT,
  proxy_event_id TEXT REFERENCES judgment_proxy_events(event_id),
  endpoint_host TEXT NOT NULL CHECK (endpoint_host = 'api.typesafe.ai'),
  model TEXT NOT NULL CHECK (length(trim(model)) > 0),
  input_tokens INTEGER CHECK (input_tokens IS NULL OR input_tokens >= 0),
  output_tokens INTEGER CHECK (output_tokens IS NULL OR output_tokens >= 0),
  cost_micros INTEGER NOT NULL CHECK (cost_micros >= 0),
  cost_estimated INTEGER NOT NULL CHECK (cost_estimated IN (0,1)),
  deferral TEXT CHECK (deferral IS NULL OR deferral IN ('disabled','provider_not_registered','credential_missing',
    'hourly_cap_reached','monthly_cap_reached','retry_backoff','proxy_unavailable')),
  recorded_seq INTEGER NOT NULL,
  UNIQUE (shadow_id, provider_id, attempt),
  CHECK (finished_unix_ms >= started_unix_ms),
  -- r5：attempt＝0 恰為兩種不連網終態；其餘皆為連網嘗試
  CHECK ((attempt = 0) = (outcome IN ('payload_refused','expired'))),
  -- I-JP4：不連網終態不得有連線位址、代理事件、HTTP 狀態與費用；只有 expired 帶延後原因
  CHECK (attempt <> 0 OR (local_addr IS NULL AND proxy_event_id IS NULL AND http_status IS NULL AND cost_micros = 0 AND cost_estimated = 0)),
  CHECK ((deferral IS NOT NULL) = (outcome = 'expired')),
  CHECK (outcome NOT IN ('http_error','rate_limited') OR http_status IS NOT NULL),
  -- r5（m5-owner-22）：answer 必須有 2xx、loopback 端位址與配對的代理事件
  CHECK (outcome <> 'answer' OR (coalesce(http_status BETWEEN 200 AND 299, 0) AND local_addr IS NOT NULL AND proxy_event_id IS NOT NULL))
);
CREATE INDEX judgment_provider_calls_by_provider ON judgment_provider_calls(provider_id, started_unix_ms);
-- r5（m5-owner-22）：answer 綁的代理事件必須是放行（refusal 為 NULL）、目標為 JEV 端點、有上游位址
CREATE TRIGGER judgment_provider_calls_proxy_allowed BEFORE INSERT ON judgment_provider_calls
  WHEN NEW.proxy_event_id IS NOT NULL AND NOT EXISTS (SELECT 1 FROM judgment_proxy_events e
     WHERE e.event_id = NEW.proxy_event_id AND e.refusal IS NULL AND e.target = 'api.typesafe.ai:443'
       AND e.upstream_local_addr IS NOT NULL AND e.peer_addr = NEW.local_addr)
  BEGIN SELECT RAISE(ABORT, 'M5: provider 呼叫必須綁放行且目標為 JEV 端點的代理事件'); END;
CREATE TRIGGER judgment_provider_calls_immutable BEFORE UPDATE ON judgment_provider_calls
  BEGIN SELECT RAISE(ABORT, 'M5: provider 呼叫紀錄不可改寫'); END;
CREATE TRIGGER judgment_provider_calls_no_delete BEFORE DELETE ON judgment_provider_calls
  BEGIN SELECT RAISE(ABORT, 'M5: provider 呼叫紀錄 append-only'); END;
CREATE TABLE judgment_shadow_results (
  shadow_id TEXT NOT NULL REFERENCES judgment_shadow_inputs(shadow_id),
  provider_id TEXT NOT NULL,
  final_call_id TEXT NOT NULL REFERENCES judgment_provider_calls(call_id),
  qualification_json TEXT NOT NULL,
  reply_kind TEXT NOT NULL CHECK (reply_kind IN ('answer','unavailable','not_qualified')),
  answer_json TEXT,
  agrees INTEGER CHECK (agrees IS NULL OR agrees IN (0,1)),
  evaluated_unix INTEGER NOT NULL,
  recorded_seq INTEGER NOT NULL,
  PRIMARY KEY (shadow_id, provider_id),
  CHECK ((reply_kind = 'answer') = (answer_json IS NOT NULL)),
  CHECK (reply_kind = 'answer' OR agrees IS NULL)
);
-- r4（I-SH4、I-JP6）：結果必須綁同一 shadow、同一 provider 的呼叫；answer 只能來自 outcome=answer 的呼叫，not_qualified 只能來自 not_qualified
CREATE TRIGGER judgment_shadow_results_call_matches BEFORE INSERT ON judgment_shadow_results
  WHEN NOT EXISTS (SELECT 1 FROM judgment_provider_calls c WHERE c.call_id = NEW.final_call_id
     AND c.shadow_id = NEW.shadow_id AND c.provider_id = NEW.provider_id
     AND ((NEW.reply_kind = 'answer') = (c.outcome = 'answer'))
     AND ((NEW.reply_kind = 'not_qualified') = (c.outcome = 'not_qualified')))
  BEGIN SELECT RAISE(ABORT, 'M5: shadow 結果必須綁同 shadow／provider 的呼叫且種類一致'); END;
CREATE TRIGGER judgment_shadow_results_immutable BEFORE UPDATE ON judgment_shadow_results
  BEGIN SELECT RAISE(ABORT, 'M5: shadow 結果不可改寫'); END;
CREATE TRIGGER judgment_shadow_results_no_delete BEFORE DELETE ON judgment_shadow_results
  BEGIN SELECT RAISE(ABORT, 'M5: shadow 結果 append-only'); END;

-- 7b. 子 claim 建立紀錄（r4，m5-owner-13）：只由 Core 的 spawn 交易寫入；append-only；子 claim id＝<parent>+<name>（實作期修訂，見 §4.15a WP16）
-- r5（m5-owner-23）：父預留改為 hold 類 reservation，存 budget_holds（既有 budget_ledger.kind CHECK 只有六值，0006 不改既有表）。
-- budget.rs 的轉移表（§4.3b）是主要強制層；以下觸發器是 SQL 層的同義核對（store 先算、觸發器再核）。
CREATE TABLE budget_holds (
  entry_id TEXT PRIMARY KEY,
  budget_id TEXT NOT NULL REFERENCES budgets(budget_id),
  reservation_id TEXT NOT NULL,
  child_claim_id TEXT NOT NULL REFERENCES claims(claim_id),
  kind TEXT NOT NULL CHECK (kind IN ('hold','hold_settle','hold_release')),
  amount INTEGER NOT NULL CHECK (amount >= 0),
  settlement_key TEXT UNIQUE,
  seq INTEGER NOT NULL,
  UNIQUE (reservation_id, kind),
  CHECK (reservation_id = 'hold:' || child_claim_id),
  CHECK ((kind = 'hold_settle') = (settlement_key IS NOT NULL)),
  CHECK (kind <> 'hold_settle' OR settlement_key = 'hold-settle:' || child_claim_id),
  CHECK (kind <> 'hold' OR amount > 0)
);
CREATE INDEX budget_holds_budget ON budget_holds(budget_id, seq);
-- hold 只能記在子 claim 之父的 claim-scope budget；hold_settle／hold_release 依序接在前一筆之後
CREATE TRIGGER budget_holds_transition BEFORE INSERT ON budget_holds
  WHEN (NEW.kind = 'hold' AND (
          EXISTS (SELECT 1 FROM budget_holds h WHERE h.reservation_id = NEW.reservation_id)
          OR NOT EXISTS (SELECT 1 FROM budgets b JOIN claims c ON c.parent_claim_id = b.claim_id
             WHERE b.budget_id = NEW.budget_id AND b.scope = 'claim' AND c.claim_id = NEW.child_claim_id)))
    OR (NEW.kind = 'hold_settle' AND NOT EXISTS (SELECT 1 FROM budget_holds h WHERE h.reservation_id = NEW.reservation_id
          AND h.kind = 'hold' AND h.budget_id = NEW.budget_id AND NEW.amount <= h.amount))
    OR (NEW.kind = 'hold_release' AND NOT EXISTS (SELECT 1 FROM budget_holds h JOIN budget_holds s
          ON s.reservation_id = h.reservation_id AND s.kind = 'hold_settle'
          WHERE h.reservation_id = NEW.reservation_id AND h.kind = 'hold' AND h.budget_id = NEW.budget_id
            AND NEW.amount = h.amount - s.amount))
  BEGIN SELECT RAISE(ABORT, 'M5: hold 類 reservation 轉移不合法（hold→hold_settle→hold_release，金額與 budget 必須相符）'); END;
-- I-CH4（m5-owner-23）：hold_settle 只能在子 claim 已結案、子 claim 各 budget 上每個 reservation 都已 release 之後，金額＝子 budget 的 settle 合計
CREATE TRIGGER budget_holds_settle_subtree_final BEFORE INSERT ON budget_holds
  WHEN NEW.kind = 'hold_settle' AND (
       NOT EXISTS (SELECT 1 FROM claims c WHERE c.claim_id = NEW.child_claim_id AND c.closure_kind IS NOT NULL)
    OR EXISTS (SELECT 1 FROM budget_ledger l JOIN budgets b ON b.budget_id = l.budget_id
         WHERE b.claim_id = NEW.child_claim_id
           AND NOT EXISTS (SELECT 1 FROM budget_ledger r WHERE r.reservation_id = l.reservation_id AND r.kind = 'release'))
    OR NEW.amount <> (SELECT coalesce(sum(l.amount), 0) FROM budget_ledger l JOIN budgets b ON b.budget_id = l.budget_id
         WHERE b.claim_id = NEW.child_claim_id AND l.kind = 'settle'))
  BEGIN SELECT RAISE(ABORT, 'M5: 子樹未全部結算或金額不符，不得結算 hold'); END;
CREATE TRIGGER budget_holds_immutable BEFORE UPDATE ON budget_holds
  BEGIN SELECT RAISE(ABORT, 'M5: hold 紀錄不可改寫'); END;
CREATE TRIGGER budget_holds_no_delete BEFORE DELETE ON budget_holds
  BEGIN SELECT RAISE(ABORT, 'M5: hold 紀錄 append-only'); END;
-- r5（m5-owner-23）：hold 結算後，子 claim 的 budget 封存（不得再有任何 ledger 列）；掛在既有 budget_ledger 上的 INSERT 守衛，
-- 只對有 hold_settle 的子 claim budget 生效——M1～M4 沒有 budget_holds 列，既有寫入行為不變（F-MIG10 全套既有測試守護）
CREATE TRIGGER budget_ledger_child_hold_sealed BEFORE INSERT ON budget_ledger
  WHEN EXISTS (SELECT 1 FROM budgets b JOIN budget_holds h ON h.child_claim_id = b.claim_id AND h.kind = 'hold_settle'
     WHERE b.budget_id = NEW.budget_id)
  BEGIN SELECT RAISE(ABORT, 'M5: 子 claim 的 hold 已結算，其 budget 已封存'); END;
CREATE TABLE child_claim_spawns (
  child_claim_id TEXT PRIMARY KEY REFERENCES claims(claim_id),
  parent_claim_id TEXT NOT NULL REFERENCES claims(claim_id),
  child_name TEXT NOT NULL CHECK (length(child_name) BETWEEN 1 AND 64 AND child_name NOT GLOB '*[^A-Za-z0-9._-]*'),
  source TEXT NOT NULL CHECK (source IN ('parent_allowance','main_agent_decision')),
  decision_id TEXT NOT NULL REFERENCES decisions(decision_id),
  child_authorization_digest TEXT NOT NULL CHECK (length(child_authorization_digest) = 64),
  parent_authorization_version INTEGER NOT NULL CHECK (parent_authorization_version >= 1),
  budget_units INTEGER NOT NULL CHECK (budget_units > 0),
  parent_reservation_id TEXT NOT NULL UNIQUE,
  intent_digest TEXT NOT NULL CHECK (length(intent_digest) = 64),
  recorded_unix INTEGER NOT NULL,
  recorded_seq INTEGER NOT NULL,
  UNIQUE (parent_claim_id, child_name),
  CHECK (child_claim_id = parent_claim_id || '+' || child_name),
  CHECK (parent_reservation_id = 'hold:' || child_claim_id)
);
-- I-CH1／I-CH3／I-CH4：同一交易內必須已寫好子 claim 列（parent、name 相符）、父未結案且本身不是子 claim（深度 1）、
-- 父 claim 的 child_claim_authorized decision、父 claim-scope budget 上金額相符的 hold（r5：budget_holds，取代 r4 的 budget_ledger reserve）
CREATE TRIGGER child_claim_spawns_consistent BEFORE INSERT ON child_claim_spawns
  WHEN NOT EXISTS (SELECT 1 FROM claims c JOIN claims p ON p.claim_id = c.parent_claim_id
       WHERE c.claim_id = NEW.child_claim_id AND c.parent_claim_id = NEW.parent_claim_id AND c.child_name = NEW.child_name
         AND c.root_claim_id = p.root_claim_id AND p.closure_kind IS NULL AND p.parent_claim_id IS NULL)
    OR NOT EXISTS (SELECT 1 FROM decisions d WHERE d.decision_id = NEW.decision_id
         AND d.claim_id = NEW.parent_claim_id AND d.kind = 'child_claim_authorized')
    OR NOT EXISTS (SELECT 1 FROM budget_holds h JOIN budgets b ON b.budget_id = h.budget_id
         WHERE h.reservation_id = NEW.parent_reservation_id AND h.kind = 'hold' AND h.amount = NEW.budget_units
           AND b.scope = 'claim' AND b.claim_id = NEW.parent_claim_id)
  BEGIN SELECT RAISE(ABORT, 'M5: 子 claim spawn 列與子 claim、父 claim、授權 decision 或父 hold 不一致'); END;
CREATE TRIGGER child_claim_spawns_immutable BEFORE UPDATE ON child_claim_spawns
  BEGIN SELECT RAISE(ABORT, 'M5: 子 claim spawn 紀錄不可改寫'); END;
CREATE TRIGGER child_claim_spawns_no_delete BEFORE DELETE ON child_claim_spawns
  BEGIN SELECT RAISE(ABORT, 'M5: 子 claim spawn 紀錄 append-only'); END;
-- I-CH1：有 parent 的 claim 只能在 spawn 列存在後寫 claim_clock（＝經 store 提交路徑的子 claim 只能由 Core 的 spawn 交易完成）。
-- r5（finding 8）：直接 INSERT claims 而不寫 claim_clock 不受本觸發器約束；由 claims 的變更稽核（UnattestedMutation）與 next_step 的 SpawnRecordMissing 補位
CREATE TRIGGER claim_clock_child_requires_spawn BEFORE INSERT ON claim_clock
  WHEN EXISTS (SELECT 1 FROM claims c WHERE c.claim_id = NEW.claim_id AND c.parent_claim_id IS NOT NULL)
    AND NOT EXISTS (SELECT 1 FROM child_claim_spawns s WHERE s.child_claim_id = NEW.claim_id)
  BEGIN SELECT RAISE(ABORT, 'M5: 子 claim 只能經 Core 的 spawn 交易建立'); END;

-- 8. first-review quality（S7、L1501）；evidence.producer_kind 已核對（0002_m2.sql:104）
CREATE TABLE review_quality (
  evidence_id TEXT PRIMARY KEY REFERENCES evidence(evidence_id),
  claim_id TEXT NOT NULL REFERENCES claims(claim_id),
  stage_id TEXT NOT NULL,
  reviewer_harness TEXT NOT NULL,
  reviewer_model TEXT NOT NULL,
  builder_harness TEXT,
  builder_model TEXT,
  capture TEXT NOT NULL CHECK (capture IN ('reported','missing')),
  scores_json TEXT,
  missing_reason TEXT CHECK (missing_reason IS NULL OR missing_reason IN ('absent','malformed','out_of_range','incomplete')),
  prompt_revision TEXT NOT NULL,
  recorded_seq INTEGER NOT NULL,
  CHECK ((capture = 'reported') = (scores_json IS NOT NULL)),
  CHECK ((capture = 'missing') = (missing_reason IS NOT NULL)),
  CHECK ((builder_harness IS NULL) = (builder_model IS NULL))
);
CREATE INDEX review_quality_claim_stage ON review_quality(claim_id, stage_id);
CREATE TRIGGER review_quality_reviewer_evidence_only BEFORE INSERT ON review_quality
  WHEN NOT EXISTS (SELECT 1 FROM evidence e WHERE e.evidence_id = NEW.evidence_id
    AND e.producer_kind = 'reviewer' AND e.claim_id = NEW.claim_id)
  BEGIN SELECT RAISE(ABORT, 'M5: quality 只能綁同 claim 的 reviewer evidence'); END;
CREATE TRIGGER review_quality_immutable BEFORE UPDATE ON review_quality
  BEGIN SELECT RAISE(ABORT, 'M5: quality 紀錄不可改寫'); END;
CREATE TRIGGER review_quality_no_delete BEFORE DELETE ON review_quality
  BEGIN SELECT RAISE(ABORT, 'M5: quality 紀錄 append-only'); END;

-- 隔離事故、owner 裁決與 root 清理證據（實作期修訂，見 §4.15a WP8）
CREATE TABLE isolation_incidents (
  incident_id TEXT PRIMARY KEY NOT NULL,
  job_id TEXT NOT NULL,
  attempt INTEGER NOT NULL,
  claim_id TEXT NOT NULL REFERENCES claims(claim_id),
  phase TEXT NOT NULL CHECK (phase IN ('before_agent','agent_exited','before_harvest','launch_prepare')),
  kind TEXT NOT NULL CHECK (kind IN ('leak','residue','missing','diverged','probe_error','probe_rejected','lease_unsafe','credential_failed')),
  reason TEXT NOT NULL CHECK (length(reason) > 0),
  detected_unix INTEGER NOT NULL,
  detected_seq INTEGER NOT NULL,
  UNIQUE (job_id, attempt, phase),
  FOREIGN KEY (job_id, attempt) REFERENCES jobs(job_id, attempt)
);
CREATE TABLE isolation_incident_resolutions (
  incident_id TEXT PRIMARY KEY NOT NULL REFERENCES isolation_incidents(incident_id),
  resolution TEXT NOT NULL CHECK (resolution IN ('retry','withdraw')),
  note TEXT NOT NULL CHECK (length(note) > 0),
  resolved_unix INTEGER NOT NULL,
  resolved_seq INTEGER NOT NULL
);
CREATE TABLE isolation_incident_cleanups (
  incident_id TEXT PRIMARY KEY NOT NULL REFERENCES isolation_incidents(incident_id),
  cleaned_unix INTEGER NOT NULL,
  cleaned_seq INTEGER NOT NULL,
  detail TEXT NOT NULL
);
CREATE TRIGGER isolation_incidents_immutable BEFORE UPDATE ON isolation_incidents
  BEGIN SELECT RAISE(ABORT, 'M5: 隔離事故紀錄 append-only'); END;
CREATE TRIGGER isolation_incidents_no_delete BEFORE DELETE ON isolation_incidents
  BEGIN SELECT RAISE(ABORT, 'M5: 隔離事故紀錄 append-only'); END;
CREATE TRIGGER isolation_incident_resolutions_immutable BEFORE UPDATE ON isolation_incident_resolutions
  BEGIN SELECT RAISE(ABORT, 'M5: 隔離事故紀錄 append-only'); END;
CREATE TRIGGER isolation_incident_resolutions_no_delete BEFORE DELETE ON isolation_incident_resolutions
  BEGIN SELECT RAISE(ABORT, 'M5: 隔離事故紀錄 append-only'); END;
CREATE TRIGGER isolation_incident_cleanups_immutable BEFORE UPDATE ON isolation_incident_cleanups
  BEGIN SELECT RAISE(ABORT, 'M5: 隔離事故紀錄 append-only'); END;
CREATE TRIGGER isolation_incident_cleanups_no_delete BEFORE DELETE ON isolation_incident_cleanups
  BEGIN SELECT RAISE(ABORT, 'M5: 隔離事故紀錄 append-only'); END;

-- 9. witness 基線（r3：必須在第 10 節稽核觸發器之前執行，否則基線 INSERT 本身會在 state_witness 留下未成對的 observed 列）。
-- WP2 依 immutability.rs:8 IMMUTABLE_TRIGGERS 涵蓋的表＋本 migration 的 append-only 新表（不含 mutation_audit：其列由觸發器寫入，改以成對規則與觸發器集合比對守護）機械產生；
-- rowid_gap 只對有無條件 BEFORE DELETE 守衛且非 INTEGER PRIMARY KEY 的表計算，其餘寫 NULL。
-- INSERT INTO state_witness(table_name, expected_rows, rowid_gap) SELECT '<表名>', count(*), coalesce(max(rowid), 0) - count(*) FROM <表名>;（逐表一行；不檢查者 rowid_gap 寫 NULL）

-- WP8 追補表 witness 基線（實作期修訂，見 §4.15a WP8）
INSERT INTO state_witness(table_name, expected_rows, rowid_gap) SELECT 'egress_resolutions', count(*), coalesce(max(rowid), 0) - count(*) FROM egress_resolutions;
INSERT INTO state_witness(table_name, expected_rows, rowid_gap) SELECT 'egress_verdicts', count(*), NULL FROM egress_verdicts;
INSERT INTO state_witness(table_name, expected_rows, rowid_gap) SELECT 'harvest_digest_events', count(*), coalesce(max(rowid), 0) - count(*) FROM harvest_digest_events;
INSERT INTO state_witness(table_name, expected_rows, rowid_gap) SELECT 'isolation_incidents', count(*), coalesce(max(rowid), 0) - count(*) FROM isolation_incidents;
INSERT INTO state_witness(table_name, expected_rows, rowid_gap) SELECT 'isolation_incident_resolutions', count(*), coalesce(max(rowid), 0) - count(*) FROM isolation_incident_resolutions;
INSERT INTO state_witness(table_name, expected_rows, rowid_gap) SELECT 'isolation_incident_cleanups', count(*), coalesce(max(rowid), 0) - count(*) FROM isolation_incident_cleanups;

-- 10. 可變表變更稽核觸發器（§4b；84 個＝28 張表 × INSERT／UPDATE／DELETE：既有可變表 24＋本 migration 的可變表 4）。
-- 不涵蓋：sequence、derived_views、forge_etags、notifications、refresh_freshness、scan_freshness、schema_compat（序號、快取與投遞簿記，可重算；理由見 §6.6）。
-- 既有全表 BEFORE UPDATE 觸發器的表（23 張）本來就拒絕 UPDATE；其 INSERT 路徑由 witness 筆數與 rowid_gap 守。
-- 觸發器只 INSERT mutation_audit、不讀寫被稽核表、不 RAISE；被既有 BEFORE 觸發器 ABORT 的語句整句回滾，不留稽核列（r3 實測）。
-- r3（finding 1）：INSERT／DELETE 觸發器讓直連的 INSERT OR REPLACE（recursive_triggers=OFF 時隱含刪除不觸發 DELETE 觸發器，只剩 INSERT）
-- 與 DELETE＋INSERT 都留下未成對的 observed；store 合法的 DELETE＋INSERT（merge_queue.rs:82～:87）在 store 連線上成對，不誤報。
CREATE TRIGGER answer_requests_mutation_audit_insert AFTER INSERT ON answer_requests
  BEGIN INSERT INTO mutation_audit(table_name, row_id, op, kind, facts_seq_hint) VALUES ('answer_requests', NEW.rowid, 'insert', 'observed', (SELECT s.next FROM sequence s WHERE s.name = 'facts')); END;
CREATE TRIGGER answer_requests_mutation_audit_update AFTER UPDATE ON answer_requests
  BEGIN INSERT INTO mutation_audit(table_name, row_id, op, kind, facts_seq_hint) VALUES ('answer_requests', NEW.rowid, 'update', 'observed', (SELECT s.next FROM sequence s WHERE s.name = 'facts')); END;
CREATE TRIGGER answer_requests_mutation_audit_delete AFTER DELETE ON answer_requests
  BEGIN INSERT INTO mutation_audit(table_name, row_id, op, kind, facts_seq_hint) VALUES ('answer_requests', OLD.rowid, 'delete', 'observed', (SELECT s.next FROM sequence s WHERE s.name = 'facts')); END;
CREATE TRIGGER budgets_mutation_audit_insert AFTER INSERT ON budgets
  BEGIN INSERT INTO mutation_audit(table_name, row_id, op, kind, facts_seq_hint) VALUES ('budgets', NEW.rowid, 'insert', 'observed', (SELECT s.next FROM sequence s WHERE s.name = 'facts')); END;
CREATE TRIGGER budgets_mutation_audit_update AFTER UPDATE ON budgets
  BEGIN INSERT INTO mutation_audit(table_name, row_id, op, kind, facts_seq_hint) VALUES ('budgets', NEW.rowid, 'update', 'observed', (SELECT s.next FROM sequence s WHERE s.name = 'facts')); END;
CREATE TRIGGER budgets_mutation_audit_delete AFTER DELETE ON budgets
  BEGIN INSERT INTO mutation_audit(table_name, row_id, op, kind, facts_seq_hint) VALUES ('budgets', OLD.rowid, 'delete', 'observed', (SELECT s.next FROM sequence s WHERE s.name = 'facts')); END;
CREATE TRIGGER candidate_edges_mutation_audit_insert AFTER INSERT ON candidate_edges
  BEGIN INSERT INTO mutation_audit(table_name, row_id, op, kind, facts_seq_hint) VALUES ('candidate_edges', NEW.rowid, 'insert', 'observed', (SELECT s.next FROM sequence s WHERE s.name = 'facts')); END;
CREATE TRIGGER candidate_edges_mutation_audit_update AFTER UPDATE ON candidate_edges
  BEGIN INSERT INTO mutation_audit(table_name, row_id, op, kind, facts_seq_hint) VALUES ('candidate_edges', NEW.rowid, 'update', 'observed', (SELECT s.next FROM sequence s WHERE s.name = 'facts')); END;
CREATE TRIGGER candidate_edges_mutation_audit_delete AFTER DELETE ON candidate_edges
  BEGIN INSERT INTO mutation_audit(table_name, row_id, op, kind, facts_seq_hint) VALUES ('candidate_edges', OLD.rowid, 'delete', 'observed', (SELECT s.next FROM sequence s WHERE s.name = 'facts')); END;
CREATE TRIGGER candidate_refs_mutation_audit_insert AFTER INSERT ON candidate_refs
  BEGIN INSERT INTO mutation_audit(table_name, row_id, op, kind, facts_seq_hint) VALUES ('candidate_refs', NEW.rowid, 'insert', 'observed', (SELECT s.next FROM sequence s WHERE s.name = 'facts')); END;
CREATE TRIGGER candidate_refs_mutation_audit_update AFTER UPDATE ON candidate_refs
  BEGIN INSERT INTO mutation_audit(table_name, row_id, op, kind, facts_seq_hint) VALUES ('candidate_refs', NEW.rowid, 'update', 'observed', (SELECT s.next FROM sequence s WHERE s.name = 'facts')); END;
CREATE TRIGGER candidate_refs_mutation_audit_delete AFTER DELETE ON candidate_refs
  BEGIN INSERT INTO mutation_audit(table_name, row_id, op, kind, facts_seq_hint) VALUES ('candidate_refs', OLD.rowid, 'delete', 'observed', (SELECT s.next FROM sequence s WHERE s.name = 'facts')); END;
CREATE TRIGGER candidates_mutation_audit_insert AFTER INSERT ON candidates
  BEGIN INSERT INTO mutation_audit(table_name, row_id, op, kind, facts_seq_hint) VALUES ('candidates', NEW.rowid, 'insert', 'observed', (SELECT s.next FROM sequence s WHERE s.name = 'facts')); END;
CREATE TRIGGER candidates_mutation_audit_update AFTER UPDATE ON candidates
  BEGIN INSERT INTO mutation_audit(table_name, row_id, op, kind, facts_seq_hint) VALUES ('candidates', NEW.rowid, 'update', 'observed', (SELECT s.next FROM sequence s WHERE s.name = 'facts')); END;
CREATE TRIGGER candidates_mutation_audit_delete AFTER DELETE ON candidates
  BEGIN INSERT INTO mutation_audit(table_name, row_id, op, kind, facts_seq_hint) VALUES ('candidates', OLD.rowid, 'delete', 'observed', (SELECT s.next FROM sequence s WHERE s.name = 'facts')); END;
CREATE TRIGGER claims_mutation_audit_insert AFTER INSERT ON claims
  BEGIN INSERT INTO mutation_audit(table_name, row_id, op, kind, facts_seq_hint) VALUES ('claims', NEW.rowid, 'insert', 'observed', (SELECT s.next FROM sequence s WHERE s.name = 'facts')); END;
CREATE TRIGGER claims_mutation_audit_update AFTER UPDATE ON claims
  BEGIN INSERT INTO mutation_audit(table_name, row_id, op, kind, facts_seq_hint) VALUES ('claims', NEW.rowid, 'update', 'observed', (SELECT s.next FROM sequence s WHERE s.name = 'facts')); END;
CREATE TRIGGER claims_mutation_audit_delete AFTER DELETE ON claims
  BEGIN INSERT INTO mutation_audit(table_name, row_id, op, kind, facts_seq_hint) VALUES ('claims', OLD.rowid, 'delete', 'observed', (SELECT s.next FROM sequence s WHERE s.name = 'facts')); END;
CREATE TRIGGER credential_grants_mutation_audit_insert AFTER INSERT ON credential_grants
  BEGIN INSERT INTO mutation_audit(table_name, row_id, op, kind, facts_seq_hint) VALUES ('credential_grants', NEW.rowid, 'insert', 'observed', (SELECT s.next FROM sequence s WHERE s.name = 'facts')); END;
CREATE TRIGGER credential_grants_mutation_audit_update AFTER UPDATE ON credential_grants
  BEGIN INSERT INTO mutation_audit(table_name, row_id, op, kind, facts_seq_hint) VALUES ('credential_grants', NEW.rowid, 'update', 'observed', (SELECT s.next FROM sequence s WHERE s.name = 'facts')); END;
CREATE TRIGGER credential_grants_mutation_audit_delete AFTER DELETE ON credential_grants
  BEGIN INSERT INTO mutation_audit(table_name, row_id, op, kind, facts_seq_hint) VALUES ('credential_grants', OLD.rowid, 'delete', 'observed', (SELECT s.next FROM sequence s WHERE s.name = 'facts')); END;
CREATE TRIGGER dispatch_gates_mutation_audit_insert AFTER INSERT ON dispatch_gates
  BEGIN INSERT INTO mutation_audit(table_name, row_id, op, kind, facts_seq_hint) VALUES ('dispatch_gates', NEW.rowid, 'insert', 'observed', (SELECT s.next FROM sequence s WHERE s.name = 'facts')); END;
CREATE TRIGGER dispatch_gates_mutation_audit_update AFTER UPDATE ON dispatch_gates
  BEGIN INSERT INTO mutation_audit(table_name, row_id, op, kind, facts_seq_hint) VALUES ('dispatch_gates', NEW.rowid, 'update', 'observed', (SELECT s.next FROM sequence s WHERE s.name = 'facts')); END;
CREATE TRIGGER dispatch_gates_mutation_audit_delete AFTER DELETE ON dispatch_gates
  BEGIN INSERT INTO mutation_audit(table_name, row_id, op, kind, facts_seq_hint) VALUES ('dispatch_gates', OLD.rowid, 'delete', 'observed', (SELECT s.next FROM sequence s WHERE s.name = 'facts')); END;
CREATE TRIGGER evidence_mutation_audit_insert AFTER INSERT ON evidence
  BEGIN INSERT INTO mutation_audit(table_name, row_id, op, kind, facts_seq_hint) VALUES ('evidence', NEW.rowid, 'insert', 'observed', (SELECT s.next FROM sequence s WHERE s.name = 'facts')); END;
CREATE TRIGGER evidence_mutation_audit_update AFTER UPDATE ON evidence
  BEGIN INSERT INTO mutation_audit(table_name, row_id, op, kind, facts_seq_hint) VALUES ('evidence', NEW.rowid, 'update', 'observed', (SELECT s.next FROM sequence s WHERE s.name = 'facts')); END;
CREATE TRIGGER evidence_mutation_audit_delete AFTER DELETE ON evidence
  BEGIN INSERT INTO mutation_audit(table_name, row_id, op, kind, facts_seq_hint) VALUES ('evidence', OLD.rowid, 'delete', 'observed', (SELECT s.next FROM sequence s WHERE s.name = 'facts')); END;
CREATE TRIGGER forge_api_windows_mutation_audit_insert AFTER INSERT ON forge_api_windows
  BEGIN INSERT INTO mutation_audit(table_name, row_id, op, kind, facts_seq_hint) VALUES ('forge_api_windows', NEW.rowid, 'insert', 'observed', (SELECT s.next FROM sequence s WHERE s.name = 'facts')); END;
CREATE TRIGGER forge_api_windows_mutation_audit_update AFTER UPDATE ON forge_api_windows
  BEGIN INSERT INTO mutation_audit(table_name, row_id, op, kind, facts_seq_hint) VALUES ('forge_api_windows', NEW.rowid, 'update', 'observed', (SELECT s.next FROM sequence s WHERE s.name = 'facts')); END;
CREATE TRIGGER forge_api_windows_mutation_audit_delete AFTER DELETE ON forge_api_windows
  BEGIN INSERT INTO mutation_audit(table_name, row_id, op, kind, facts_seq_hint) VALUES ('forge_api_windows', OLD.rowid, 'delete', 'observed', (SELECT s.next FROM sequence s WHERE s.name = 'facts')); END;
CREATE TRIGGER forge_refresh_requests_mutation_audit_insert AFTER INSERT ON forge_refresh_requests
  BEGIN INSERT INTO mutation_audit(table_name, row_id, op, kind, facts_seq_hint) VALUES ('forge_refresh_requests', NEW.rowid, 'insert', 'observed', (SELECT s.next FROM sequence s WHERE s.name = 'facts')); END;
CREATE TRIGGER forge_refresh_requests_mutation_audit_update AFTER UPDATE ON forge_refresh_requests
  BEGIN INSERT INTO mutation_audit(table_name, row_id, op, kind, facts_seq_hint) VALUES ('forge_refresh_requests', NEW.rowid, 'update', 'observed', (SELECT s.next FROM sequence s WHERE s.name = 'facts')); END;
CREATE TRIGGER forge_refresh_requests_mutation_audit_delete AFTER DELETE ON forge_refresh_requests
  BEGIN INSERT INTO mutation_audit(table_name, row_id, op, kind, facts_seq_hint) VALUES ('forge_refresh_requests', OLD.rowid, 'delete', 'observed', (SELECT s.next FROM sequence s WHERE s.name = 'facts')); END;
CREATE TRIGGER git_operations_mutation_audit_insert AFTER INSERT ON git_operations
  BEGIN INSERT INTO mutation_audit(table_name, row_id, op, kind, facts_seq_hint) VALUES ('git_operations', NEW.rowid, 'insert', 'observed', (SELECT s.next FROM sequence s WHERE s.name = 'facts')); END;
CREATE TRIGGER git_operations_mutation_audit_update AFTER UPDATE ON git_operations
  BEGIN INSERT INTO mutation_audit(table_name, row_id, op, kind, facts_seq_hint) VALUES ('git_operations', NEW.rowid, 'update', 'observed', (SELECT s.next FROM sequence s WHERE s.name = 'facts')); END;
CREATE TRIGGER git_operations_mutation_audit_delete AFTER DELETE ON git_operations
  BEGIN INSERT INTO mutation_audit(table_name, row_id, op, kind, facts_seq_hint) VALUES ('git_operations', OLD.rowid, 'delete', 'observed', (SELECT s.next FROM sequence s WHERE s.name = 'facts')); END;
CREATE TRIGGER jobs_mutation_audit_insert AFTER INSERT ON jobs
  BEGIN INSERT INTO mutation_audit(table_name, row_id, op, kind, facts_seq_hint) VALUES ('jobs', NEW.rowid, 'insert', 'observed', (SELECT s.next FROM sequence s WHERE s.name = 'facts')); END;
CREATE TRIGGER jobs_mutation_audit_update AFTER UPDATE ON jobs
  BEGIN INSERT INTO mutation_audit(table_name, row_id, op, kind, facts_seq_hint) VALUES ('jobs', NEW.rowid, 'update', 'observed', (SELECT s.next FROM sequence s WHERE s.name = 'facts')); END;
CREATE TRIGGER jobs_mutation_audit_delete AFTER DELETE ON jobs
  BEGIN INSERT INTO mutation_audit(table_name, row_id, op, kind, facts_seq_hint) VALUES ('jobs', OLD.rowid, 'delete', 'observed', (SELECT s.next FROM sequence s WHERE s.name = 'facts')); END;
CREATE TRIGGER launch_refusals_mutation_audit_insert AFTER INSERT ON launch_refusals
  BEGIN INSERT INTO mutation_audit(table_name, row_id, op, kind, facts_seq_hint) VALUES ('launch_refusals', NEW.rowid, 'insert', 'observed', (SELECT s.next FROM sequence s WHERE s.name = 'facts')); END;
CREATE TRIGGER launch_refusals_mutation_audit_update AFTER UPDATE ON launch_refusals
  BEGIN INSERT INTO mutation_audit(table_name, row_id, op, kind, facts_seq_hint) VALUES ('launch_refusals', NEW.rowid, 'update', 'observed', (SELECT s.next FROM sequence s WHERE s.name = 'facts')); END;
CREATE TRIGGER launch_refusals_mutation_audit_delete AFTER DELETE ON launch_refusals
  BEGIN INSERT INTO mutation_audit(table_name, row_id, op, kind, facts_seq_hint) VALUES ('launch_refusals', OLD.rowid, 'delete', 'observed', (SELECT s.next FROM sequence s WHERE s.name = 'facts')); END;
CREATE TRIGGER merge_queue_mutation_audit_insert AFTER INSERT ON merge_queue
  BEGIN INSERT INTO mutation_audit(table_name, row_id, op, kind, facts_seq_hint) VALUES ('merge_queue', NEW.rowid, 'insert', 'observed', (SELECT s.next FROM sequence s WHERE s.name = 'facts')); END;
CREATE TRIGGER merge_queue_mutation_audit_update AFTER UPDATE ON merge_queue
  BEGIN INSERT INTO mutation_audit(table_name, row_id, op, kind, facts_seq_hint) VALUES ('merge_queue', NEW.rowid, 'update', 'observed', (SELECT s.next FROM sequence s WHERE s.name = 'facts')); END;
CREATE TRIGGER merge_queue_mutation_audit_delete AFTER DELETE ON merge_queue
  BEGIN INSERT INTO mutation_audit(table_name, row_id, op, kind, facts_seq_hint) VALUES ('merge_queue', OLD.rowid, 'delete', 'observed', (SELECT s.next FROM sequence s WHERE s.name = 'facts')); END;
CREATE TRIGGER plans_mutation_audit_insert AFTER INSERT ON plans
  BEGIN INSERT INTO mutation_audit(table_name, row_id, op, kind, facts_seq_hint) VALUES ('plans', NEW.rowid, 'insert', 'observed', (SELECT s.next FROM sequence s WHERE s.name = 'facts')); END;
CREATE TRIGGER plans_mutation_audit_update AFTER UPDATE ON plans
  BEGIN INSERT INTO mutation_audit(table_name, row_id, op, kind, facts_seq_hint) VALUES ('plans', NEW.rowid, 'update', 'observed', (SELECT s.next FROM sequence s WHERE s.name = 'facts')); END;
CREATE TRIGGER plans_mutation_audit_delete AFTER DELETE ON plans
  BEGIN INSERT INTO mutation_audit(table_name, row_id, op, kind, facts_seq_hint) VALUES ('plans', OLD.rowid, 'delete', 'observed', (SELECT s.next FROM sequence s WHERE s.name = 'facts')); END;
CREATE TRIGGER preparations_mutation_audit_insert AFTER INSERT ON preparations
  BEGIN INSERT INTO mutation_audit(table_name, row_id, op, kind, facts_seq_hint) VALUES ('preparations', NEW.rowid, 'insert', 'observed', (SELECT s.next FROM sequence s WHERE s.name = 'facts')); END;
CREATE TRIGGER preparations_mutation_audit_update AFTER UPDATE ON preparations
  BEGIN INSERT INTO mutation_audit(table_name, row_id, op, kind, facts_seq_hint) VALUES ('preparations', NEW.rowid, 'update', 'observed', (SELECT s.next FROM sequence s WHERE s.name = 'facts')); END;
CREATE TRIGGER preparations_mutation_audit_delete AFTER DELETE ON preparations
  BEGIN INSERT INTO mutation_audit(table_name, row_id, op, kind, facts_seq_hint) VALUES ('preparations', OLD.rowid, 'delete', 'observed', (SELECT s.next FROM sequence s WHERE s.name = 'facts')); END;
CREATE TRIGGER release_promotions_mutation_audit_insert AFTER INSERT ON release_promotions
  BEGIN INSERT INTO mutation_audit(table_name, row_id, op, kind, facts_seq_hint) VALUES ('release_promotions', NEW.rowid, 'insert', 'observed', (SELECT s.next FROM sequence s WHERE s.name = 'facts')); END;
CREATE TRIGGER release_promotions_mutation_audit_update AFTER UPDATE ON release_promotions
  BEGIN INSERT INTO mutation_audit(table_name, row_id, op, kind, facts_seq_hint) VALUES ('release_promotions', NEW.rowid, 'update', 'observed', (SELECT s.next FROM sequence s WHERE s.name = 'facts')); END;
CREATE TRIGGER release_promotions_mutation_audit_delete AFTER DELETE ON release_promotions
  BEGIN INSERT INTO mutation_audit(table_name, row_id, op, kind, facts_seq_hint) VALUES ('release_promotions', OLD.rowid, 'delete', 'observed', (SELECT s.next FROM sequence s WHERE s.name = 'facts')); END;
CREATE TRIGGER release_requests_mutation_audit_insert AFTER INSERT ON release_requests
  BEGIN INSERT INTO mutation_audit(table_name, row_id, op, kind, facts_seq_hint) VALUES ('release_requests', NEW.rowid, 'insert', 'observed', (SELECT s.next FROM sequence s WHERE s.name = 'facts')); END;
CREATE TRIGGER release_requests_mutation_audit_update AFTER UPDATE ON release_requests
  BEGIN INSERT INTO mutation_audit(table_name, row_id, op, kind, facts_seq_hint) VALUES ('release_requests', NEW.rowid, 'update', 'observed', (SELECT s.next FROM sequence s WHERE s.name = 'facts')); END;
CREATE TRIGGER release_requests_mutation_audit_delete AFTER DELETE ON release_requests
  BEGIN INSERT INTO mutation_audit(table_name, row_id, op, kind, facts_seq_hint) VALUES ('release_requests', OLD.rowid, 'delete', 'observed', (SELECT s.next FROM sequence s WHERE s.name = 'facts')); END;
CREATE TRIGGER ship_refs_mutation_audit_insert AFTER INSERT ON ship_refs
  BEGIN INSERT INTO mutation_audit(table_name, row_id, op, kind, facts_seq_hint) VALUES ('ship_refs', NEW.rowid, 'insert', 'observed', (SELECT s.next FROM sequence s WHERE s.name = 'facts')); END;
CREATE TRIGGER ship_refs_mutation_audit_update AFTER UPDATE ON ship_refs
  BEGIN INSERT INTO mutation_audit(table_name, row_id, op, kind, facts_seq_hint) VALUES ('ship_refs', NEW.rowid, 'update', 'observed', (SELECT s.next FROM sequence s WHERE s.name = 'facts')); END;
CREATE TRIGGER ship_refs_mutation_audit_delete AFTER DELETE ON ship_refs
  BEGIN INSERT INTO mutation_audit(table_name, row_id, op, kind, facts_seq_hint) VALUES ('ship_refs', OLD.rowid, 'delete', 'observed', (SELECT s.next FROM sequence s WHERE s.name = 'facts')); END;
CREATE TRIGGER subscription_reservations_mutation_audit_insert AFTER INSERT ON subscription_reservations
  BEGIN INSERT INTO mutation_audit(table_name, row_id, op, kind, facts_seq_hint) VALUES ('subscription_reservations', NEW.rowid, 'insert', 'observed', (SELECT s.next FROM sequence s WHERE s.name = 'facts')); END;
CREATE TRIGGER subscription_reservations_mutation_audit_update AFTER UPDATE ON subscription_reservations
  BEGIN INSERT INTO mutation_audit(table_name, row_id, op, kind, facts_seq_hint) VALUES ('subscription_reservations', NEW.rowid, 'update', 'observed', (SELECT s.next FROM sequence s WHERE s.name = 'facts')); END;
CREATE TRIGGER subscription_reservations_mutation_audit_delete AFTER DELETE ON subscription_reservations
  BEGIN INSERT INTO mutation_audit(table_name, row_id, op, kind, facts_seq_hint) VALUES ('subscription_reservations', OLD.rowid, 'delete', 'observed', (SELECT s.next FROM sequence s WHERE s.name = 'facts')); END;
CREATE TRIGGER uid_leases_mutation_audit_insert AFTER INSERT ON uid_leases
  BEGIN INSERT INTO mutation_audit(table_name, row_id, op, kind, facts_seq_hint) VALUES ('uid_leases', NEW.rowid, 'insert', 'observed', (SELECT s.next FROM sequence s WHERE s.name = 'facts')); END;
CREATE TRIGGER uid_leases_mutation_audit_update AFTER UPDATE ON uid_leases
  BEGIN INSERT INTO mutation_audit(table_name, row_id, op, kind, facts_seq_hint) VALUES ('uid_leases', NEW.rowid, 'update', 'observed', (SELECT s.next FROM sequence s WHERE s.name = 'facts')); END;
CREATE TRIGGER uid_leases_mutation_audit_delete AFTER DELETE ON uid_leases
  BEGIN INSERT INTO mutation_audit(table_name, row_id, op, kind, facts_seq_hint) VALUES ('uid_leases', OLD.rowid, 'delete', 'observed', (SELECT s.next FROM sequence s WHERE s.name = 'facts')); END;
CREATE TRIGGER worktree_cleanup_failures_mutation_audit_insert AFTER INSERT ON worktree_cleanup_failures
  BEGIN INSERT INTO mutation_audit(table_name, row_id, op, kind, facts_seq_hint) VALUES ('worktree_cleanup_failures', NEW.rowid, 'insert', 'observed', (SELECT s.next FROM sequence s WHERE s.name = 'facts')); END;
CREATE TRIGGER worktree_cleanup_failures_mutation_audit_update AFTER UPDATE ON worktree_cleanup_failures
  BEGIN INSERT INTO mutation_audit(table_name, row_id, op, kind, facts_seq_hint) VALUES ('worktree_cleanup_failures', NEW.rowid, 'update', 'observed', (SELECT s.next FROM sequence s WHERE s.name = 'facts')); END;
CREATE TRIGGER worktree_cleanup_failures_mutation_audit_delete AFTER DELETE ON worktree_cleanup_failures
  BEGIN INSERT INTO mutation_audit(table_name, row_id, op, kind, facts_seq_hint) VALUES ('worktree_cleanup_failures', OLD.rowid, 'delete', 'observed', (SELECT s.next FROM sequence s WHERE s.name = 'facts')); END;
CREATE TRIGGER worktrees_mutation_audit_insert AFTER INSERT ON worktrees
  BEGIN INSERT INTO mutation_audit(table_name, row_id, op, kind, facts_seq_hint) VALUES ('worktrees', NEW.rowid, 'insert', 'observed', (SELECT s.next FROM sequence s WHERE s.name = 'facts')); END;
CREATE TRIGGER worktrees_mutation_audit_update AFTER UPDATE ON worktrees
  BEGIN INSERT INTO mutation_audit(table_name, row_id, op, kind, facts_seq_hint) VALUES ('worktrees', NEW.rowid, 'update', 'observed', (SELECT s.next FROM sequence s WHERE s.name = 'facts')); END;
CREATE TRIGGER worktrees_mutation_audit_delete AFTER DELETE ON worktrees
  BEGIN INSERT INTO mutation_audit(table_name, row_id, op, kind, facts_seq_hint) VALUES ('worktrees', OLD.rowid, 'delete', 'observed', (SELECT s.next FROM sequence s WHERE s.name = 'facts')); END;
CREATE TRIGGER measurement_freezes_mutation_audit_insert AFTER INSERT ON measurement_freezes
  BEGIN INSERT INTO mutation_audit(table_name, row_id, op, kind, facts_seq_hint) VALUES ('measurement_freezes', NEW.rowid, 'insert', 'observed', (SELECT s.next FROM sequence s WHERE s.name = 'facts')); END;
CREATE TRIGGER measurement_freezes_mutation_audit_update AFTER UPDATE ON measurement_freezes
  BEGIN INSERT INTO mutation_audit(table_name, row_id, op, kind, facts_seq_hint) VALUES ('measurement_freezes', NEW.rowid, 'update', 'observed', (SELECT s.next FROM sequence s WHERE s.name = 'facts')); END;
CREATE TRIGGER measurement_freezes_mutation_audit_delete AFTER DELETE ON measurement_freezes
  BEGIN INSERT INTO mutation_audit(table_name, row_id, op, kind, facts_seq_hint) VALUES ('measurement_freezes', OLD.rowid, 'delete', 'observed', (SELECT s.next FROM sequence s WHERE s.name = 'facts')); END;
CREATE TRIGGER measurement_lanes_mutation_audit_insert AFTER INSERT ON measurement_lanes
  BEGIN INSERT INTO mutation_audit(table_name, row_id, op, kind, facts_seq_hint) VALUES ('measurement_lanes', NEW.rowid, 'insert', 'observed', (SELECT s.next FROM sequence s WHERE s.name = 'facts')); END;
CREATE TRIGGER measurement_lanes_mutation_audit_update AFTER UPDATE ON measurement_lanes
  BEGIN INSERT INTO mutation_audit(table_name, row_id, op, kind, facts_seq_hint) VALUES ('measurement_lanes', NEW.rowid, 'update', 'observed', (SELECT s.next FROM sequence s WHERE s.name = 'facts')); END;
CREATE TRIGGER measurement_lanes_mutation_audit_delete AFTER DELETE ON measurement_lanes
  BEGIN INSERT INTO mutation_audit(table_name, row_id, op, kind, facts_seq_hint) VALUES ('measurement_lanes', OLD.rowid, 'delete', 'observed', (SELECT s.next FROM sequence s WHERE s.name = 'facts')); END;
CREATE TRIGGER suspension_spans_mutation_audit_insert AFTER INSERT ON suspension_spans
  BEGIN INSERT INTO mutation_audit(table_name, row_id, op, kind, facts_seq_hint) VALUES ('suspension_spans', NEW.rowid, 'insert', 'observed', (SELECT s.next FROM sequence s WHERE s.name = 'facts')); END;
CREATE TRIGGER suspension_spans_mutation_audit_update AFTER UPDATE ON suspension_spans
  BEGIN INSERT INTO mutation_audit(table_name, row_id, op, kind, facts_seq_hint) VALUES ('suspension_spans', NEW.rowid, 'update', 'observed', (SELECT s.next FROM sequence s WHERE s.name = 'facts')); END;
CREATE TRIGGER suspension_spans_mutation_audit_delete AFTER DELETE ON suspension_spans
  BEGIN INSERT INTO mutation_audit(table_name, row_id, op, kind, facts_seq_hint) VALUES ('suspension_spans', OLD.rowid, 'delete', 'observed', (SELECT s.next FROM sequence s WHERE s.name = 'facts')); END;
CREATE TRIGGER state_witness_mutation_audit_insert AFTER INSERT ON state_witness
  BEGIN INSERT INTO mutation_audit(table_name, row_id, op, kind, facts_seq_hint) VALUES ('state_witness', NEW.rowid, 'insert', 'observed', (SELECT s.next FROM sequence s WHERE s.name = 'facts')); END;
CREATE TRIGGER state_witness_mutation_audit_update AFTER UPDATE ON state_witness
  BEGIN INSERT INTO mutation_audit(table_name, row_id, op, kind, facts_seq_hint) VALUES ('state_witness', NEW.rowid, 'update', 'observed', (SELECT s.next FROM sequence s WHERE s.name = 'facts')); END;
CREATE TRIGGER state_witness_mutation_audit_delete AFTER DELETE ON state_witness
  BEGIN INSERT INTO mutation_audit(table_name, row_id, op, kind, facts_seq_hint) VALUES ('state_witness', OLD.rowid, 'delete', 'observed', (SELECT s.next FROM sequence s WHERE s.name = 'facts')); END;
-- WP8 事故變更稽核（實作期修訂，見 §4.15a WP8）
CREATE TRIGGER isolation_incidents_mutation_audit_insert AFTER INSERT ON isolation_incidents
  BEGIN INSERT INTO mutation_audit(table_name, row_id, op, kind, facts_seq_hint) VALUES ('isolation_incidents', NEW.rowid, 'insert', 'observed', (SELECT s.next FROM sequence s WHERE s.name = 'facts')); END;
CREATE TRIGGER isolation_incidents_mutation_audit_update AFTER UPDATE ON isolation_incidents
  BEGIN INSERT INTO mutation_audit(table_name, row_id, op, kind, facts_seq_hint) VALUES ('isolation_incidents', NEW.rowid, 'update', 'observed', (SELECT s.next FROM sequence s WHERE s.name = 'facts')); END;
CREATE TRIGGER isolation_incidents_mutation_audit_delete AFTER DELETE ON isolation_incidents
  BEGIN INSERT INTO mutation_audit(table_name, row_id, op, kind, facts_seq_hint) VALUES ('isolation_incidents', OLD.rowid, 'delete', 'observed', (SELECT s.next FROM sequence s WHERE s.name = 'facts')); END;
CREATE TRIGGER isolation_incident_resolutions_mutation_audit_insert AFTER INSERT ON isolation_incident_resolutions
  BEGIN INSERT INTO mutation_audit(table_name, row_id, op, kind, facts_seq_hint) VALUES ('isolation_incident_resolutions', NEW.rowid, 'insert', 'observed', (SELECT s.next FROM sequence s WHERE s.name = 'facts')); END;
CREATE TRIGGER isolation_incident_resolutions_mutation_audit_update AFTER UPDATE ON isolation_incident_resolutions
  BEGIN INSERT INTO mutation_audit(table_name, row_id, op, kind, facts_seq_hint) VALUES ('isolation_incident_resolutions', NEW.rowid, 'update', 'observed', (SELECT s.next FROM sequence s WHERE s.name = 'facts')); END;
CREATE TRIGGER isolation_incident_resolutions_mutation_audit_delete AFTER DELETE ON isolation_incident_resolutions
  BEGIN INSERT INTO mutation_audit(table_name, row_id, op, kind, facts_seq_hint) VALUES ('isolation_incident_resolutions', OLD.rowid, 'delete', 'observed', (SELECT s.next FROM sequence s WHERE s.name = 'facts')); END;
CREATE TRIGGER isolation_incident_cleanups_mutation_audit_insert AFTER INSERT ON isolation_incident_cleanups
  BEGIN INSERT INTO mutation_audit(table_name, row_id, op, kind, facts_seq_hint) VALUES ('isolation_incident_cleanups', NEW.rowid, 'insert', 'observed', (SELECT s.next FROM sequence s WHERE s.name = 'facts')); END;
CREATE TRIGGER isolation_incident_cleanups_mutation_audit_update AFTER UPDATE ON isolation_incident_cleanups
  BEGIN INSERT INTO mutation_audit(table_name, row_id, op, kind, facts_seq_hint) VALUES ('isolation_incident_cleanups', NEW.rowid, 'update', 'observed', (SELECT s.next FROM sequence s WHERE s.name = 'facts')); END;
CREATE TRIGGER isolation_incident_cleanups_mutation_audit_delete AFTER DELETE ON isolation_incident_cleanups
  BEGIN INSERT INTO mutation_audit(table_name, row_id, op, kind, facts_seq_hint) VALUES ('isolation_incident_cleanups', OLD.rowid, 'delete', 'observed', (SELECT s.next FROM sequence s WHERE s.name = 'facts')); END;

```

**WP8 DDL 核對**（實作期修訂，見 §4.15a WP8）：以上追補段與已合併 `0006_m5.sql` 同形：外連樣本加 `uid`／`local_addr`，新增 `egress_resolutions`、`egress_verdicts`、`harvest_digest_events` 與三張 `isolation_incident*` 表，均有 append-only 守衛、witness 基線；事故三表另有 mutation_audit 觸發器。外連兩表目前沒有各自的 mutation_audit 觸發器，與 2026-10-27 裁決的要求有差異（§14.6 WP8-02）；不得宣稱已涵蓋。下列 r3 規模保留為歷史快照，不代表 WP8 合併後現值。

**0006 規模**（r3；已在暫存 SQLite 實測，§0.9 末段）：新表 27 張（r2 的 25 張：`measurement_freezes`、`measurement_lanes`、`claim_clock`、`claim_lanes`、`cohort_issue_events`、`claim_spec_inputs`、`job_result_clock`、`decision_clock`、`approval_waits`、`suspension_spans`、`interventions`、`intervention_follow_ups`、`intervention_retractions`、`state_witness`、`mutation_audit`、`worktree_digests`、`ops_chain_receipts`、`isolation_probes`、`egress_samples`、`provider_throttle_events`、`envelope_observations`、`capability_tier_sets`、`judgment_shadow_inputs`、`judgment_shadow_results`、`review_quality`；r3 新增 `mutation_audit_rollups`、`mutation_audit_retractions`；新表合計 182 欄，r3 欄位變更：`interventions`＋`detection_key`、`state_witness`＋`rowid_gap`、`mutation_audit` 去 `observed_unix`＋`op`＋`facts_seq_hint`）；**既有表新增欄位 0**；新觸發器 146 個＝append-only／更新守護 52（26 張新表各 2：`*_immutable`／`*_end_once`＋`*_no_delete`，`mutation_audit` 的刪除守護為條件式 `mutation_audit_delete_rolled_up_only`）＋INSERT 守衛 10（r2 的 8 個：`claims_parent_open_same_target`、`claim_lanes_only_at_submit`、`claim_lanes_target_branch_rule`、`claim_clock_target_branch_rule`、`claim_spec_inputs_only_at_submit`、`intervention_follow_ups_break_glass_only`、`intervention_retractions_witness_only`、`review_quality_reviewer_evidence_only`；r3：`mutation_audit_rollups_balanced_only`、`mutation_audit_retractions_counts_match`）＋變更稽核 84（28 張表 × INSERT／UPDATE／DELETE）；其中掛在既有表上的 73 個（INSERT 守衛 1＋稽核 72）；新索引 9 個（r3＋`interventions_detection_once`）；`schema_compat` 一列；witness 基線 69 列（第 9 節口徑；`rowid_gap` 檢查 56 張、不檢查 13 張：無 DELETE 守衛的 `credential_grants`、`dispatch_gates`、`forge_api_windows`、`forge_refresh_requests`、`release_promotions`、`release_requests`、`ship_refs`、`subscription_reservations`、`uid_leases` 與 INTEGER PRIMARY KEY 的 `image_adoptions`、`volume_identity`、`egress_samples`、`mutation_audit_rollups`）。r2 稿記的 58 列是未寫明的導出口徑；r3 把口徑寫死為「`immutability.rs:8 IMMUTABLE_TRIGGERS` 任一觸發器所掛的既有表（44）＋0006 有 `*_no_delete` 的新表（25）」。`review_quality_reviewer_evidence_only` 引用的 `evidence.producer_kind` 已核對（`0002_m2.sql:104`）。

**0006 規模（r4；已在暫存 SQLite 實測，§0.10 末段）**：新表 29 張（r3 的 27 張中 `jev_shadow_inputs`／`jev_shadow_results` 改名為 `judgment_shadow_inputs`／`judgment_shadow_results`，後者加 `provider_id`、`final_call_id`、`recorded_seq` 並改主鍵為 `(shadow_id, provider_id)`；`intervention_follow_ups` 由 `follow_up_claim_id` 改為 `repo`／`issue`／`recorded_unix`；新增 `child_claim_spawns`、`judgment_provider_calls`）；新表合計 216 欄（r3 182＋34）；**既有表新增欄位 0**；新觸發器 154 個＝append-only／更新守護 56（r3 的 52＋`child_claim_spawns`、`judgment_provider_calls` 各 2）＋INSERT 守衛 14（r3 的 10＋`intervention_follow_ups_source_repo`、`judgment_shadow_results_call_matches`、`child_claim_spawns_consistent`、`claim_clock_child_requires_spawn`）＋變更稽核 84（不變）；掛在既有表上的仍是 73 個（r4 的新守衛都掛在 0006 新表上）；新索引 11 個（r3 的 9＋`intervention_follow_ups_issue`、`judgment_provider_calls_by_provider`；`jev_shadow_inputs_once` 改名 `judgment_shadow_inputs_once`）；`schema_compat` 一列；witness 基線 71 列（既有表 44＋新 append-only 表 27；`rowid_gap` 檢查 58 張、不檢查 13 張，不檢查的 13 張與 r3 相同）。

**0006 規模（r5；已在暫存 SQLite 實測，§0.11 末段）**：新表 32 張（r4 的 29＋`budget_holds`（m5-owner-23）、`follow_up_issue_checks`（finding 3、4、7）、`judgment_proxy_events`（m5-owner-22））；新表合計 253 欄（r4 216＋37：三張新表 35 欄、`interventions` +`occurred_unix`、`judgment_provider_calls` −`remote_addr` +`proxy_event_id` +`deferral`）；**既有表新增欄位 0**；新觸發器 165 個＝append-only／更新守護 62（r4 的 56＋三張新表各 2）＋INSERT 守衛 19（r4 的 14＋`budget_holds_transition`、`budget_holds_settle_subtree_final`、`budget_ledger_child_hold_sealed`、`follow_up_issue_checks_registered_only`、`judgment_provider_calls_proxy_allowed`）＋變更稽核 84（不變；三張新表皆 append-only，不入 `MUTATION_ATTEST_TABLES`）；掛在既有表上 74 個（r4 的 73＋`budget_ledger_child_hold_sealed`）；新索引 14 個（r4 的 11＋`budget_holds_budget`、`follow_up_issue_checks_issue`、`judgment_proxy_events_peer`）；`schema_compat` 一列；witness 基線 74 列（既有表 44＋新 append-only 表 30；`rowid_gap` 檢查 61 張、不檢查 13 張，不檢查的 13 張與 r3／r4 相同）。

**TEMP 稽核觸發器 helper**（r3，finding 3；WP3；`pub(crate)`，不是新 pub 型別）：

```rust
// thala-store/src/connection.rs
/// 對 MUTATION_ATTEST_TABLES（28 張）逐表建立三個 TEMP 觸發器 <t>_mutation_attest_{insert,update,delete}；冪等（IF NOT EXISTS）。
/// require_all=true：任一表不在 main 或建立失敗 → Err（開檔失敗，fail-closed），並以 sqlite_temp_master 斷言恰 84 個。
/// require_all=false：只為已存在於 main 的表建立（供 migration 前段使用）。
pub(crate) fn install_mutation_attest(conn: &rusqlite::Connection, require_all: bool) -> Result<(), StoreError>;
```

```sql
-- helper 對每張 <t> 執行的三句（本體 INSERT 目標不得加 schema 前綴，SQLite 限制，r2 實測；被稽核表以 main. 限定）
CREATE TEMP TRIGGER IF NOT EXISTS <t>_mutation_attest_insert AFTER INSERT ON main.<t>
  BEGIN INSERT INTO mutation_audit(table_name, row_id, op, kind, facts_seq_hint) VALUES ('<t>', NEW.rowid, 'insert', 'attested', (SELECT s.next FROM sequence s WHERE s.name = 'facts')); END;
CREATE TEMP TRIGGER IF NOT EXISTS <t>_mutation_attest_update AFTER UPDATE ON main.<t>
  BEGIN INSERT INTO mutation_audit(table_name, row_id, op, kind, facts_seq_hint) VALUES ('<t>', NEW.rowid, 'update', 'attested', (SELECT s.next FROM sequence s WHERE s.name = 'facts')); END;
CREATE TEMP TRIGGER IF NOT EXISTS <t>_mutation_attest_delete AFTER DELETE ON main.<t>
  BEGIN INSERT INTO mutation_audit(table_name, row_id, op, kind, facts_seq_hint) VALUES ('<t>', OLD.rowid, 'delete', 'attested', (SELECT s.next FROM sequence s WHERE s.name = 'facts')); END;
```

| 開檔函式（`connection.rs`，`9fab022` grep） | 模式 | r3 處置 |
|---|---|---|
| `open_in_memory`（`:138`；`:139` 開檔、`:141` migrate） | 可寫 | migrate 後 `install_mutation_attest(true)` |
| `open_checked`（`:147`；`:158` 開檔） | `want_write=true` | 版本判定為 ReadWrite、`:187` 設 WAL 後 `install(true)`；唯讀模式（`:191` `query_only`）不裝 |
| `open_migration`（`:260`；`:294` 開檔、`:334` 呼叫 `migrate_with_hooks`） | 可寫 | 掛點在 `migrate.rs:85 apply_migrations` 的同一交易內：migration 迴圈（`:107`）之後、seed（`:122`）之前 `install(true)`——否則初始化 seed（`db.rs:484` 寫 `dispatch_gates`）每次都誤報（r3 暫存 DB 反例）；`before ≥ 6` 時另在 prelude（`:104`）之前 `install(false)`，讓 0007 起 migration 對受稽核表的 DML 也成對；`:334` 返回後再 `install(true)` 確認（交易回滾會一併撤銷 TEMP 觸發器） |
| `open_for_restore`（`:362`；`:386` 開檔） | 可寫（排他鎖） | **明確排除並禁止資料 DML**：它可能開到損毀或舊 schema 的 live DB（`--accept-loss`），helper 會失敗而擋住還原；production 呼叫點只取排他鎖、改 journal_mode 或在 `query_only` 下讀（`release.rs:312`、`:369`～`:371`、`:418`～`:419`），live 檔隨即被 `release.rs:550` 的 rename 覆蓋；還原副本上的寫入走 `open_checked` 寫入模式（`release.rs:474`），已涵蓋。F-MUT8 以靜態掃描斷言 `open_for_restore` 回傳的連線在 production 碼中不執行 INSERT／UPDATE／DELETE |
| `open_path`（`:397`；`:399` 開檔；test-support） | 可寫 | migrate（`:402`）後 `install(true)` |
| `open_read_only`（`:411`） | 唯讀（`:429` `query_only`） | 不裝 |

**同步清單（WP2 擁有，r3 標註 WP3 者除外）**：
1. `migrate.rs:16` 的 `MIGRATIONS` 加 `(6, include_str!("../migrations/0006_m5.sql"))`；test-support fixture（`migrate.rs:22`～`:29`）改為版本 **7**，並同步 N-5 列出的全部依賴點（fixture 名改以 `7` 結尾、`release.rs:643` 的 `ends_with('6')` 改 `'7'`、`release.rs:2767`～`:2825` 與 `write.rs:8320`～`:8321` 的目標版本、`tests/release.rs` 五處、`tests/m4_connection.rs:85` 視需要另立 v7 列）；新增「真 0006 經 guarded release migration 套用」與「fixture 版本 7 仍可測 migration 失敗分支（`release.rs:2172`～`:2177`）」的 fixture（F-MIG7）。
2. `schema.rs:7 TABLES` 加 27 張表；`schema.rs:65 TRIGGERS` 加 146 個觸發器；`immutability.rs:8 IMMUTABLE_TRIGGERS` 加 52 個（`*_immutable`／`*_no_delete`／`*_end_once`／`mutation_audit_delete_rolled_up_only`）；`immutability.rs:105 INSERT_GUARD_TRIGGERS` 加上列 10 個 INSERT 守衛；**r4**：表數、觸發器數、IMMUTABLE 與 INSERT 守衛數依上方 r4 規模段（+2 表、+8 觸發器：IMMUTABLE +4、INSERT 守衛 +4）；**r5**：再 +3 表、+11 觸發器（IMMUTABLE +6、INSERT 守衛 +5），合計見 r5 規模段；常數 `MUTATION_AUDIT_TRIGGERS`（r3：84 個 `<t>_mutation_audit_{insert,update,delete}`）與 `MUTATION_ATTEST_TABLES`（28 張表，供 helper 建 TEMP 觸發器）；`tests/immutability.rs` 斷言三者之和等於 `TRIGGERS`（原斷言「兩者之和」改為三者，列 §13.5 第 5 列）。
2a. **TEMP 稽核觸發器**（r3，WP3）：只經上方 helper 建立，開檔點依上表；任何新增的可寫開檔函式必須呼叫 helper（F-MUT8 以靜態掃描列舉 `connection.rs` 中所有 `Connection::open*` 呼叫，逐一對照上表）。
2b. **觸發器集合比對**（r2；r3 統一口徑，finding 4）：witness 檢查同時讀 `sqlite_master` 的觸發器名與 SQL，必須等於 `TRIGGERS`（含 M1～M4）；**缺少或多出任一個都是 `WitnessVerdict::TriggerSetDrift`**（分列 `missing`／`unexpected`，皆非 Consistent，F-MUT3）。
2c. **開檔 lint**（r3，finding 3；WP3）：`thala-store/tests/open_path_lint.rs:177 has_forbidden_open` 的禁止樣式加 `Connection::open_in_memory(`、`Connection::open_in_memory_with_flags(`、`Connection::open_with_flags_and_vfs(`；豁免仍只限 `crates/thala-store/src/connection.rs`（比「thala-store 以外」更嚴），`tests/` 目錄與 `#[cfg(test)]` 項目沿用既有排除（F-MUT8；M4 既有測試檔變更，§13.5 第 10 列）。
2d. **後續 migration 規則**（r3）：0007 起若對受稽核表做資料 DML，由 2a 的「prelude 前 `install(false)`」使其成對；若新增受稽核表，必須在同一 migration 建立該表的三個 main 稽核觸發器並同步 `MUTATION_ATTEST_TABLES`／`MUTATION_AUDIT_TRIGGERS`（F-MIG8 同測）。
3. `schema_compat` 取 (6,6,6)：M4 binary 對 v6 DB 一律 `TooNew`（`thala-domain/src/release.rs:327 schema_open_verdict`），與 D-39 一致（m5-owner-19 已裁決）。
4. **M4→M5 升級**：0005→0006 走 m4 §9.4 的 drain＋`--allow-migration`＋備份（`release.rs:2068 migration_guard`、`:2158 allow_migration`）；附升級、失敗回退、還原三個 fixture（F-MIG2～F-MIG4）。**試跑中**需 migration 的 release 一律拒絕（F-MIG9；§5.7）。r3：0006 內 witness 基線（第 9 節）必須排在稽核觸發器（第 10 節）之前，否則基線 INSERT 在 `state_witness` 留下 69 列未成對 observed（暫存 DB 反例；r4 的 71 列同理）。**rollback**（m5-owner-19）：M5 image 回退到 M4 image 時，M4 binary 對 v6 DB 判 `TooNew` 拒絕開檔，必須先以 `thala-ctl restore-backup` 還原 0006 前的備份（F-MIG4）；runbook J26 明寫此順序，回退後 M5 期間的 DB 變更不保留。
5. `thala-store/tests/migration.rs`：v5 DB 升 v6 後舊 claim 無 `claim_clock` 列、授權無 `measurement_freeze` → `BeforeFreeze`，報表排除於 cohort（F-MIG6；r2 統一口徑，finding 25）；witness 基線＝升級當下筆數與 `rowid_gap`（F-WIT5）；升級後 `mutation_audit` 為 0 列。
6. store 寫入點：`submit_claim`（`write.rs:1584` 所在交易）最後寫 `claim_clock`；`job_results` 唯一 INSERT 點同交易寫 `job_result_clock`；`insert_decision_with_origin_tx`（`write.rs:6347` 所在）同交易寫 `decision_clock`（r2：含環境變數 `THALA_OP_ID` 的值，無則 NULL）；所有 witness 表的 INSERT 路徑同交易呼叫 `witness_bump`（WP3；r3：同一交易同一張表合併為一次 `+n`，`INSERT OR IGNORE`（如 `write.rs:4930` 的 `snapshots`）只在實際插入時計數）；`mutation_audit` 不進 witness（其列由觸發器寫入，改以成對規則、rollup 守衛與觸發器集合比對守護）。r4：`submit_claim` 不再接受 parent（F-CHD1）。
7. **verdict 讀取**（r3，WP3／WP5）：與 witness 同一個 read transaction，以 `SELECT table_name, row_id, sum(kind='observed'), sum(kind='attested') FROM mutation_audit GROUP BY table_name, row_id` 彙總，再對每個 (table,row_id) 扣除 `mutation_audit_retractions` 中 `through_audit_id` 最大一列的 `observed_count − attested_count`；殘差 ≠ 0 → `UnattestedMutation`。同一 rowid 可能被重用（DELETE 後 INSERT 取回同一 rowid，r3 實測），所以以差額總和判定，不假設一個 rowid 對應一個邏輯列。
8. **保留與彙總**（r3，finding 5；WP3 store API、WP5 CLI）：`thala doctor compact-audit [--keep-rows N]`（§4.14）在一個 IMMEDIATE 交易內：確認無 active 凍結 → 從最小未彙總 audit_id 起找最長的「全部成對相鄰」前綴，終點距目前最大 audit_id 至少 N 列（預設 100000）→ 計算 `rows_digest` 與 `per_table_json` → INSERT `mutation_audit_rollups`（觸發器 `mutation_audit_rollups_balanced_only` 再核一次）→ DELETE 該範圍。未成對列（含已沖銷差額的證據）不在任何合格範圍內，永不可刪。凍結 active 期間（整個 T1～T4）不壓縮。
9. **子 claim**（r4，m5-owner-13；WP3）：store `spawn_child_claim(tx, intent, now)` 依 §11.2 第 4 點的順序在單一 IMMEDIATE 交易內寫入（同 (parent, name) 已有 spawn 列：`intent_digest` 相同 → 回報已建立、不同 → `SpawnConflict`）；r5：spawn 交易開頭以父最新授權版本做 CAS（`ParentAuthorizationChanged`）；父預留改寫 `budget_holds` 的 `hold` 列（經 `ledger_apply`）；claims 結案寫入點**不再**做預留轉換（r4 的 `child:`／`child-spent:` 刪除），只保留「父 reject 級聯」（每個未結案子 claim 先寫 Core 的 `Reject` decision，再結案並以該 decision id 為 `decided_by`，加 `job_cancel_requests`）；新增 `settle_child_hold(tx, child, now)`（Core 檢查點，§4.3b）；`load_ledger`（`facts.rs:1084`）UNION `budget_holds`、`insert_ledger_entry_tx`（`write.rs:7429`）依 kind 分流；授權變更交易同步寫未結案子 claim 的收窄版本（§11.2 第 5a 點）與 approve 補 allowance（第 2 點）；`facts.rs` 讀 `child_claim_spawns` 填 `ClaimFacts.child_spawns`；`child_claim_spawns`、`budget_holds` 是 append-only 表，列入 witness 與 `IMMUTABLE_TRIGGERS`。
10. **judgment provider**（r4，m5-owner-14；WP3／WP14）：shadow worker 的 store 連線只取得六個 API（r5 +2）——寫佇列交來的 `judgment_shadow_inputs`（r5，finding 24）、寫 `judgment_proxy_events`（r5，讀代理 pipe 後）、讀未收斂輸入（`judgment_shadow_inputs` 左接 `judgment_shadow_results` 為空者）、寫 `judgment_provider_calls`、在同一交易寫最後一列與 `judgment_shadow_results`、查詢上限用量（最近一小時 attempt ≥ 1 的列數、本 UTC 月 `cost_micros` 合計）；`judgment_provider_calls`、`judgment_proxy_events`、`judgment_shadow_*` 皆 append-only，列入 witness。

### 4.14 CLI 與非型別介面（參數型別 `pub(crate)`；實作放 `cli_m5/`）

| 命令 | 寫入 | 說明 |
|---|---|---|
| `thala trial preflight [--format json]` | 無 | 輸出 `ReadinessView`；任一 `Fail` 退出 3 |
| `thala trial freeze install --file F`／`status`／`supersede --reason R` | `measurement_freezes` | install 驗 digest、`counted_kinds`、`TAXONOMY_REVISION`、價格表與 issues digest、RC build-id、`route_version` 與 copilot 狀態、無其他 active；r2：`base_commit`＝RC source commit、兩分支存在且 tip＝base、`tier_set_digest`＝已載入、`command_map` 涵蓋 §6.4 的全部變更型命令；supersede 只改 active 1→0 一次 |
| `thala trial lane open --kind K --reason R --signoff S [--scenario INJ-nn]`／`lane close --lane L` | `measurement_lanes` | 超 `lane_caps` → `REFUSED`；r2：`--signoff` 必填 |
| `thala trial issue skip --issue N --reason-kind upstream_closed\|duplicate\|not_reproducible_at_base --evidence E --signoff S --reason R`／`issue add-rc-defect --issue N --reason R` | `cohort_issue_events` | r2：skip 三參數必填（SQL CHECK）；超 `skip_cap`（1）仍寫入但阻擋定稿 |
| `thala trial envelope status [--control-group DIR\|--control-group-stdin]`／`suspend --reason R`／`resume --note N [--signoff S] --control-group-stdin` | `suspension_spans`（r2：`cause`）、`envelope_observations`（含 `control_group` 保留列）、`trial_envelope` 來源的 `IntakeClosed`／`Drain` 閘門 | resume 不得放寬包絡；r2：手動 suspend 記 `cause=manual`、不扣時間，resume 時未附簽註者阻擋定稿。實作期修訂，見 §4.15a WP4：`--control-group-stdin` 從 stdin 讀對照臂樣本 JSON 陣列，驗證後先寫回報列；resume 未帶此旗標 → 關閘並 `REFUSED`；suspend 先關閘再以 `start_suspension_if_none` 開 span；resume 以 store `resume_suspension` 單一交易覆核與重算；凍結有效時用量讀取／驗證失敗或對照臂回報逾 1200 秒 → 先關閘再回錯誤（`REFUSED` 類退出 3；Claude 換算基準缺漏等其他 store 錯誤退出 4）。單獨的 `isolation_incident` open span 不維持 `trial_envelope` 關閘；resume 遇到該 cause 直接 `REFUSED`（退出 3，stderr 為「isolation_incident 暫停只能透過 trial isolation resolve 結束」），不讀對照臂、不跑用量覆核、不結束 span（實作期修訂，見 §4.15a WP8） |
| `thala exec trial egress-verdict`；host `thala-ctl m5 egress-verdict --session ID` | `egress_verdicts`（append-only） | host 讀 JSONL 經 stdin `{session, events}`；DB 同 snapshot 讀取、判定未變冪等；無效輸入不寫 Clean，非 Clean 退出 3（實作期修訂，見 §4.15a WP8） |
| `thala exec trial isolation list`／`resolve --incident I --resolution retry\|withdraw --note N` | resolution 與 retry／withdraw 收尾同交易；list 唯讀 | 相同裁決冪等、相反裁決拒絕；不執行 root 清理、不直接釋放 UID。resolve 傳 `config.retention_secs`，僅開放 claim 的 withdraw 用於 `retain_until`；理由字面為 `隔離事故 {incident} 撤回：{note}`；retry 不插入新 attempt 列（實作期修訂，見 §4.15a WP8） |
| `thala trial throttle status` | 無 | 各 provider `ThrottleCondition` |
| `thala trial parallel-window certify` | 無 | 輸出 `ParallelWindowView` 清單 |
| `thala trial reservation audit` | 無 | 輸出 `ReservationAuditView` 清單 |
| `thala submit --file C [--lane L] [--spec-input B]…` | `claims`、`claim_lanes`、`claim_spec_inputs`、`claim_clock` | 套用 `validate_submit_m5`；凍結有效時 `--smoke` 拒絕；r4（m5-owner-13）：`--parent`／`--child-name` 移除（clap 未知參數；子 claim 只由 Core 建立，F-CHD1）。實作期修訂，見 §4.15a WP4：`--lane`、`--spec-input` 與 `--smoke`、`--revise-spec`、`--revise-authorization` 互斥（clap 用法錯，退出 2）；spec input 非合法 claim id 或重複 → 用法錯（退出 2）；非 smoke 的新提交一律經 store `submit_claim_m5`（無凍結、無 lane、無 spec input 時同 M4）；M5 提交規則拒絕（含凍結期 `--smoke`）→ stderr 細節＋`REFUSED`（退出 3），不寫 claim；登記清單讀 J14 唯讀 bind `/etc/thala/m5-exit/issues.json`，內容須符凍結 digest，否則印警告並按空清單提交（§14.6 WP4-02） |
| `thala intervene record --claim C --kind K --detail D [--action A]… [--answer FILE --question N] [--occurred UNIX]` | `interventions`（＋`decisions` origin=manual_recovery，同交易） | `ManualRecovery` 唯一 production 寫入點（D-19）；一般 decide 入口收到 manual_recovery → 拒絕；r5：`--kind break_glass` 時 `--occurred` 必填（≤ now、≥ now − 7 天），並印出含 `thala-int:<id>` 標記的建議 issue 文字 |
| `thala intervene unclassified [OP\|--classify OP] [--claim C] [--as K] [--signoff S] [--reason R] [--occurred UNIX] [--action A]…` | `interventions`（source=classified_from_operator_action） | host 經 stdin 交付 `ops.jsonl`；OP 與 `--classify` 互斥，分類必帶 `--reason`；單一 `--claim` 綁定與事件當下 active 檢查見 §6.4。r2：K 只能取 `candidate_intervention_kinds`；省略 `--as` 時取唯一候選，不唯一 → `REFUSED`；四個不計入種類必帶 `--signoff`（SQL CHECK）。`break_glass` 必帶 `--occurred` 與至少一個 `--action`，仍綁原 op_id；其他種類不得帶這兩項（實作期修訂，見 §4.15a WP5） |
| `thala intervene follow-up --intervention I --issue N`（r4，m5-owner-8：原 `--claim C`）；`intervene confirm-witness --intervention I --note N`；`intervene retract --intervention I --signoff S --reason R`（r2） | `intervention_follow_ups`；`state_witness`（confirm 另寫一列介入；retract 不另寫介入）；`intervention_retractions` | follow-up 只接 break-glass，repo 取凍結的 `source_repo`（無凍結時須 `--repo`）；r5：登記時寫一筆 `forge_refresh_requests`（issue key）交 forge worker 讀回，CLI 不持有 token、不等待結果，印出建議 issue 文字（含所接各筆的標記）；判定只在 report 依 `follow_up_issue_checks` 做。confirm 只接受未沖銷、仍符合當下不符數值的 `witness:`／`rowid:` 鍵，僅重設該表基線。retract 只接 `detected_by_witness` 列（觸發器），witness／rowid 同交易核對鍵並只重設該表；mutation 核對鍵內 u 仍是最新未成對 observed，以 u 為上限同交易寫 `mutation_audit_retractions`（同一份簽註；觸發器核對計數與綁定）；過時鍵拒絕（實作期修訂，見 §4.15a WP5） |
| `thala ops receipt --op OP --head H`；`thala ops receipt --capabilities`（r2；由 `thala-ctl` hook 呼叫，不給人工使用） | `ops_chain_receipts`；能力握手無寫入 | op_id 與 head 均相同 → 冪等；head 不同 → `REFUSED`（exit 3）；稽核讀回不符時推導 doctor `OpsReceiptMismatch`。`--capabilities` 不讀設定、不開 store，exit 0、stdout 為 `ops-receipt/v1`；延期與失敗處置見 §6.4 第 6 點（實作期修訂，見 §4.15a WP5） |
| `thala report --cohort [--format json\|text] [--control-group DIR] [--price-table FILE] [--signoffs FILE] [--host-egress DIR] [--bypass-audit --target-ref REF] [--forge-wait-secs N]` | bypass audit 建立並刪除本機暫存 ref `refs/thala/audit/<seq>`；r5：每個 follow-up issue 可寫一筆 `forge_refresh_requests`（store API，重複者被既有唯一索引去重） | 確定性排序；無任何排除參數；指定 `--price-table FILE` 時必須有效且 digest 等於凍結，否則嚴格 `REFUSED`；未指定時仍載入對照樣本，但成本標為 unpriced、成本面不可判（不得當 0）。定稿時固定讀 `<out>/price-table.json` 核 digest，不接受旗標覆寫；對照資料載入失敗由定稿鎖 (u) 阻擋，不以空資料通過。r2：`--target-ref` 只接受凍結的 `trial_branch`；report 使用既有唯讀 facts API，不自行新增 SQL。`Report` 與 `Trial` 是 `M5Command` 下分立的子命令；owner 手動提供 control-group 樣本可經 `--control-group` 載入報表，定稿時其輸入與產出檔摘要納入 manifest，這不等於正式 pair-run 已接線（§4.15a WP6 第 21 條）。follow-up refresh 例外與 bypass host 接線缺口見 §4.15a WP6 第 19 點／§14.6 WP6-19（實作期修訂，見 §4.15a WP6） |
| `thala report --finalize --out DIR` | 無（寫證據目錄） | §7.2 定稿鎖；r2：DIR 所在 git checkout 的 HEAD 必須是 `evidence_branch`，是 `trial_branch` 或 `inject_branch` → `REFUSED` |
| `thala doctor --exit-gate` | 無 | `Pass` 退出 0、`Fail`／`RefusedActiveJobs` 退出 3 |
| `thala doctor compact-audit [--keep-rows N]`（r3，finding 5） | `mutation_audit_rollups`；刪除已彙總的 `mutation_audit` 列 | 有 active 凍結 → `REFUSED`；只取「全部成對相鄰、終點距最大 audit_id ≥N（預設 100000）」的範圍；觸發器再核；未成對列永不刪（§4.13 同步清單 8） |
| `thala m5 uid-probe`、`thala m5 gc-readback`（r2；只經 `thala-ctl exec-root` 以 root 執行，無任何參數） | 無（uid-probe 只讀；gc-readback 改受管 repo 物件庫） | UID 與路徑由 daemon 租約表與 store 產生；gc-readback 自己檢查 drain、exit-gate `Pass`、`active_jobs==0`，不符退出 3 |
| `thala shadow export --since SEQ`／`audit`（r4：`import` 移除） | 無 | 結果只由 daemon shadow worker 寫入（§10.5）；export 含輸入、結果與呼叫摘要（不含金鑰、header、job HOME 路徑、env 值）；audit 每個 point 一列（含 provider 呼叫數、成本、`missing_results`、`pending_results`） |
| host：`thala-ctl m5 preflight\|watch\|pair-run --issue N\|egress-capture start\|stop\|status`；`thala-ctl advance-target --repo R --branch B --commit C [--introduce-break]`；`thala-ctl exec-root m5 uid-probe`、`thala-ctl exec-root m5 gc-readback`（恰兩個參數）；`thala-ctl sync-creds --harness copilot\|pi-vertex\|github\|jev`（r4：`jev` 為 JEV 金鑰，離線形狀檢查） | host 檔、受管 repo target ref（CAS）、ops.jsonl、`audit/egress/` | `advance-target` 舊值不符 → `REFUSED`；r2：`--branch` 不等於凍結的 `inject_branch`（含等於 `trial_branch`）→ `REFUSED`；只動受管 repo，不動 owner 工作 checkout；exec-root 多一個參數 → `REFUSED`；`egress-capture` 需 owner 在 host 以 sudo 執行。實作期修訂，見 §4.15a WP4：`m5 preflight` 的 HostFacts 經 stdin 交容器（含凍結草稿內容）；`m5 watch` 每 30 秒 heartbeat，取樣工作完成後於下一個 30 秒 tick 重啟（P13），每輪把 host 的對照臂樣本經 stdin 交 `trial envelope status --control-group-stdin`；`m5 pair-run` 已於 2026-11-17 由出關整合修正包 C-04 接上分派（語意見 §4.15a WP6 第 22 條）；F-BM6 純函式仍未接進主體；手動樣本→report→manifest 路徑與界線見 §4.15a WP6 第 21 條 |

### 4.15 命名比對結果（每個新 pub 型別；比對 `naming_lint.rs:36 check_rust_name`）

全部 116 個新型別（綜合稿 75＋r2 新增 14＋r3 新增 3＋r4 新增 12＋r5 新增 11＋r6 新增 1）：不在 `BLACKLIST`；不與 crates 內既有 `pub struct|enum` 同名（2026-10-21 grep；r2 新增 14 個另行 grep，皆 0 筆；r3 新增 `MutationOpKind`、`MutationAuditRetractionRecord`、`MutationAuditRollupRecord` 於 `9fab022` grep，皆 0 筆，也不在 `naming.rs` 任何清單）；r5 新增 11 個於 `d8c84df` 以 `grep -rE 'pub (struct|enum|trait) <名>\b' crates` 核對，皆 0 筆；r6 新增 `ForgeIssueRecord` 於 `76e7843` 以同一 grep 核對 0 筆、不在 `naming.rs` 任何清單（審查建議的範例名稱，其後綴不在 `SUFFIX_WHITELIST`、且該後綴本身列在黑名單，故改名，§0.12 N2 列）；不在 `naming.rs` 既有清單；皆以後綴白名單結尾且長於後綴：

| 後綴 | 型別 |
|---|---|
| Record（43） | `MeasurementFreezeRecord`、`MeasurementLaneRecord`、`CohortIssueEventRecord`、`SubmitPlacementRecord`、`InterventionRecord`、`InterventionFollowUpRecord`、`OperatorActionRecord`、`StateWitnessRecord`、`ApprovalWaitRecord`、`PriceRecord`、`PriceTableRecord`、`NormalizedCostRecord`、`ControlSampleRecord`、`ConcurrencyLimitRecord`、`TrialEnvelopeRecord`、`HarnessEnvelopeRecord`、`ProviderThrottleRecord`、`FaultInjectionRecord`、`IsolationProbeRecord`、`EgressSampleRecord`、`ModelCapabilityRecord`、`CapabilityTierSetRecord`、`ShadowInputRecord`、`ShadowResultRecord`、`ReviewQualityRecord`、`HarnessConfigFileRecord`；r2：`OwnerSignoffRecord`、`RegisteredIssueRecord`、`CommandClassRecord`、`MutationAuditRecord`、`WorktreeDigestRecord`、`InterventionRetractionRecord`、`EgressHostEventRecord`；r3：`MutationAuditRetractionRecord`、`MutationAuditRollupRecord`；r4：`ChildClaimAllowanceRecord`、`ChildClaimSpawnRecord`、`JudgmentProviderRecord`、`JudgmentProviderCallRecord`；r5：`FollowUpIssueCheckRecord`、`JudgmentOutboundRecord`、`JudgmentProxyEventRecord`；r6：`ForgeIssueRecord` |
| Kind（32） | `WallClockPolicyKind`、`StatDefinitionKind`、`RouteVersionKind`、`SuspensionClockKind`、`LaneKind`、`CohortIssueEventKind`、`InterventionKind`、`InterventionSourceKind`、`InterventionActionKind`、`OperatorActionClassKind`、`WitnessMismatchKind`、`CohortOutcomeKind`、`ArmKind`、`EnvelopeLimitKind`、`ProviderKind`、`ReadinessCheckKind`、`ReadinessOutcomeKind`、`InjectionKind`、`CapabilityTierKind`、`CapabilityEvidenceKind`、`ReviewerTierRuleKind`、`QualityDimensionKind`、`QualityCaptureKind`；r2：`SignoffSubjectKind`、`MutationAuditKind`、`JobCheckpointKind`、`SuspensionCauseKind`；r3：`MutationOpKind`；r4：`ChildAuthorizationSourceKind`、`JudgmentProviderKind`、`JudgmentCallOutcomeKind`；r5：`FollowUpFetchKind` |
| View（16） | `CohortMembershipView`、`ClaimClockView`、`CohortItemView`、`StatSummaryView`、`CohortReportView`、`CleanupGateView`、`ParallelWindowView`、`ReservationAuditView`、`QueueTelemetryView`、`EnvelopeUsageView`、`ReadinessView`、`ShadowAuditView`、`ModelEvidenceView`；r2：`BuildCohortView`；r4：`UnattributedBreakGlassView`；實作期修訂，見 §4.15a WP6：`SupersededCohortView` |
| Verdict（8） | `OperatorAuditVerdict`、`WitnessVerdict`、`MergeBypassVerdict`、`ExitGateVerdict`、`IsolationVerdict`、`EgressVerdict`、`ReviewerTierVerdict`；r4：`FollowUpIssueVerdict` |
| Key（1） | `CohortItemKey` |
| Error（1） | `InterventionError` |
| Condition（2） | `EnvelopeCondition`、`ThrottleCondition` |
| Reason（8） | `QualityMissingReason`；r2：`IssueSkipReason`；r4：`ChildClaimRefusalReason`；r5：`HoldSettlementRefusalReason`、`JudgmentEndpointRefusalReason`、`JudgmentCallDeferralReason`、`JudgmentPayloadRefusalReason`、`JudgmentProxyRefusalReason` |
| Trace（1） | `TierSelectionTrace` |
| Receipt（1） | r2：`OpsChainReceipt` |
| Intent（1） | r4：`ChildClaimIntent` |
| Port（1） | r4：`JudgmentProviderPort`（thala-daemon 的 trait） |
| Outcome（1） | r5：`HoldSettlementOutcome` |
| Ref（1） | r5：`JudgmentModelRef` |

合計 43＋32＋16＋8＋2＋1＋1＋8＋1＋1＋1＋1＋1＋1＝117（r5：42＋…＝115；r4：39＋31＋15＋8＋2＋1＋1＋3＋1＋1＋1＋1＝104）。機械核對方式：抽取本稿所有 fenced code block 的 `pub struct|enum|trait`；r6 回寫前為 132 處、131 個不重複名稱，WP6 回寫後為 133 處、132 個不重複名稱；扣除 `EXACT_WHITELIST` 的 15 個重述型別後餘 117 個。逐一套 `check_rust_name` 規則（黑名單整名比對 → 後綴白名單且長於後綴），另以 `grep -rE 'pub (struct|enum|trait) <名>' crates` 確認無同名型別。r2 新增名稱的散文不含 `BLACKLIST` 詞（ASCII 詞邊界比對；`Worktree…` 等複合詞不構成詞邊界）。r3 新增 3 名以同一規則比對：皆以白名單後綴（`Kind`／`Record`）結尾且長於後綴、非黑名單整名；r3 全文以 `BLACKLIST` 的 ASCII 詞邊界比對，命中數與 r2 相同（新增文字 0 命中）。**r4**：新增 12 名以同一規則機械比對（`naming.rs:499 SUFFIX_WHITELIST`、`:877 BLACKLIST` 於 `e5a90d9` 讀出）：皆以白名單後綴（`Record`／`Kind`／`View`／`Verdict`／`Reason`／`Intent`／`Port`）結尾且長於後綴、非黑名單整名、不在 `naming.rs` 任何清單；`grep -rE 'pub (struct|enum|trait) <名>' crates` 皆 0 筆。r4 刻意避開黑名單詞：授權許可的型別名用 `Allowance`、來源變體用 `ParentAllowance`（不用含黑名單整詞的名稱），散文以「政策」「提案」表述計畫用語；r4 散文的黑名單詞比對結果見 §0.10 末段。

### 4.15a 實作期契約追補（2026-10-23，編排者裁決；細節見各包 spec gap 紀錄）

**2026-11-14，編排者（R34 G20／G18）**：T1 的 builder 與 cargo-test gate 在正式容器內必須能離線編譯 thala。image 新增 `cargo-vendor` stage，以 build source 的 `Cargo.lock` 執行 `cargo vendor --locked --versioned-dirs`，不篩 target；prod、ci-release、ci-test 都內建 `/opt/thala/cargo-vendor`，root 擁有，0755／0644 正規化後移除所有寫入權限（最終 0555／0444），並保留 lock SHA256、逐檔 SHA256 清單與清單 digest。`wrapper.rs::configure_job_environment` 對 container 的每個 job 寫入 `.cargo/config.toml`，crates-io source replacement 指向固定常數路徑、`net.offline=true`；固定路徑是 image／wrapper 契約，不新增可偏離 RC 依賴集的設定。vendor 不存在時明確拒絕啟動；candidate 新增或升級依賴而 vendor 不含時 Cargo 離線拒絕，不得開 egress，必須隨 T1 RC 重建更新 vendor。host／Windows 的既有行為保持原狀。G18 真 repo 定義 `unit`（`cargo test --workspace --locked --lib --bins --tests`，非 ship-required、WorkDiff／Spec）與 `integration`（`cargo test --workspace --locked --all-targets`，ship-required、Base／Spec／IntegrationTree），runner 均為 cargo-test；`implementation_paths` 各指向自己的 JSON，滿足 ship-required 非空契約並保護 gate 定義。內容仍列 owner 批次確認。守護：`m5_t1_g20_*`、`m5_t1_g18_real_repo_gates_bootstrap_through_core`、`docker/tests/m5_t1_g20.py`；F-CHD12 不新增例外、不修改任何 M1～M4 既有測試期望。容器實測與 Rust gates 分開存證，前者用新 image、gate／builder UID、空 job home、network none，反例另核 syscall trace（詳 `docs/runbook/j12.md`）。

**2026-11-14，編排者（R30 並行 worktree 登記判定）**：R30／R31 授權 T0-pfix 修正 `harvest.rs::registered_worktrees_for_job`，Core 收取時跨 claim 讀取同 repo 的登記，以 `process_tree_exits.observed_seq` 作為退出觀測上界（無持久退出列時沿用既有 facts sequence 邊界）。觀測前登記且觀測後才標刪除的路徑，即使收取時實體仍在，也視為已登記：daemon 的 Deleted 是先持久化、後執行實體移除的請求，不是路徑已被重建的證據。未登記、他 repo、觀測後才登記、launch 前已刪除的歷史路徑仍判 `BranchMutation`；launch 邊界沿用 `launch_pending_seq`／direct launch 的 ledger Bind。觀測前已標刪除的 transient 路徑仍沿用既有存在性檢查：收取時尚在則拒絕、已移除則採認，該 M4 期望不變。R31 精確追補 M4 fixture `c6_subset_historical_worktree_recreated_after_launch_is_not_registered` 的 repo 身分 setup 與「觀測後標刪除、仍存在」期望為接受，保留 launch 前已刪除的重建拒絕；差異逐筆登記 F-CHD12（基準 `e5a90d9` 不動），待 owner 批次追認。新增具名 `m5_t0_pfix_*` regression 守護並行登記、清理交錯、未登記、他 repo 及觀測後登記；不修改 domain guard、store API／DDL，不以容器彩排結果代替 Rust regression。

**2026-11-14，編排者（R26 Unobservable 計價）**：`item_cost` 對已有 `Unobservable` usage 的 job 仍須載入同 job／attempt 的預留上限，交由 `normalized_cost` 保守估算並計入 `estimated_jobs`。價格表明列且 token／cache／per-request 各項單價全為 0 的 AgentModel（例如 `local:gate`）即使無預留上限也計為 0，仍計入 `estimated_jobs`；未知模型與非零價但缺預留上限者仍為 `unpriced`。T0 fixture 加入本機 gate 零價列，安裝前由 fake-freeze generator 重算 digest；T1 價格草稿由 G04 另行處理。R28 追加授權 daemon `validate_price_table` 只接受 `harness == "local"` 的全零列；provider 列仍須至少一項非零單價，重複列與其餘形狀檢查不變。

**2026-11-14，編排者（R22 J20 worktree 摘要只對持有 worktree 的 job）**：並行視窗的 worktree 摘要要求依 store 中 job／attempt 與 worktree 的實際關聯判定，不得依 stage 名稱推斷。持有 worktree 卻缺摘要、或摘要 verdict 不乾淨，仍算隔離違規；已清理的 worktree 仍保留歷史摘要要求。不持有 worktree 的 job（例如 planner）只檢查 isolation probe verdict，探針缺失或不乾淨仍不得 certified。

**2026-11-13，編排者（T0-03 m5 preflight EXIT trap 缺陷修正）**：R15 授權修正 `scripts/container/thala-ctl.d/m5.sh` 的 `thala_ctl_m5_preflight`，設定 EXIT trap 時以 `printf %q` 固化清理路徑，避免 ready 返回後讀取失效的區域變數 `work`。守護為 `m5_thala_ctl_scripts.rs::m5_preflight_exit_trap_cleans_work_for_ready_refused_and_malformed`：ready → OK／0、REFUSED → 3、無法解析 → 4，三路均刪除暫存目錄、不出現 unbound 錯誤，且涵蓋路徑中的空白、引號與 shell 特殊字元。不變更 preflight 判定與證據選取契約。

**2026-11-13，編排者（T0-03 ci-test fixture 工具）**：授權 `docker/Dockerfile` 在 `test-builder` 編譯 thala-testkit 的 `thala-m5-t0-fixture`，僅在 `ci-test` COPY 至 `/usr/local/libexec/thala-m5-t0-fixture` 並設 0555；`prod`、`ci-release` 不得包含它。工具只提供標明 fake 來源的 J13 原始觀測與 store API 讀寫，正式 host `thala-ctl m5 preflight` 與容器 `thala trial preflight` 自行重算判定（R3）。守護為 `m5_dockerfile_lint.rs::m5_t0_fixture_is_built_in_test_builder_and_copied_only_to_ci_test`。R13：T0 freeze 的 `source_repo`／`target_repo` 與 fake gh 統一為邏輯身分 `hamanpaul/paulsha-thala`；generator 登記的 issues 與 fake gh open m5-cohort 集合一致，至少 `min_cohort_items + skip_cap`，全程離線且不更動正式來源契約。

**2026-11-13，編排者（T0-05 host exec stdin 轉送）**：`thala-ctl exec trial envelope status|resume --control-group-stdin` 必須以 `docker exec -i` 將 caller stdin 原樣轉送給容器 CLI；`status` 已接受此旗標並從 stdin 讀取對照臂樣本，`resume` 亦必須提供。範圍限於這兩個明確要求 stdin 的命令。`report` 與 `intervene` 的 ops stdin 仍由 host 私有 `ops.jsonl` 提供，caller stdin 不得替換該稽核鏈。

既有型別 additive 欄位（不新增型別）：`EgressSampleRecord.uid: Option<u32>`（0006 `egress_samples.uid` 可空欄）、`SlotUsage.pending_ready_per_provider`／`launched_per_provider: BTreeMap<ProviderKind, u32>`、`DaemonConfig.concurrency_limits: Option<ConcurrencyLimitRecord>`、`RuntimeStatusView` 並行度欄、`HarvestRecord` quality 欄；store 派工入口加 `configured_limits: Option<&ConcurrencyLimitRecord>` 參數（§8.2 第 3 點三處同一輸入）。

新型別（copilot「owner 本月停用」等不可用原因；WP11 用，m5-contract-plus2 交付）：

```rust
// thala-domain agent.rs
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum UnavailableReasonKind { OwnerDisabled, NotInstalled, LoginRequired, Other }
// DiscoveryRecord 加：#[serde(default, skip_serializing_if = "Option::is_none")] pub unavailable_reason: Option<UnavailableReasonKind>
```

#### WP10／WP18 契約追補（2026-11-05）

1. **容器 codex 納入 M5 試跑**（實作期修訂，m5-owner-69）：取代 m5-owner-5／62 的「驗收移 M6、容器 codex 不進試跑」部分，host 開發可多派 codex。m5-owner-4 的安全條件完全保留：真並行下租約 UID 互不可讀、job HOME 停用遠端 plugin 與第三方 MCP、驗收 job 期間無第三方外連；不放寬 M4 容器政策。
2. **派工閘與驗收登記**（實作期修訂，m5-owner-69）：容器 codex 出貨表預設 `dispatch_enabled=false`。WP18 以 RC 實跑 F-CDX4、真 codex 2 路＋其他 harness 1 路的並行 UID 重驗（F-ISO8 的 codex 部分）、含 codex 組合的 F-EGR9；全部通過並經編排者登記後，WP10 交付的容器設定啟用路徑才可把該部署的 `dispatch_enabled` 翻為 true，於 T1 凍結 `Full` roster 納入 codex。驗收場次由 WP18 受控執行，不等於預先開放 cohort 派工；未過不入凍結路由、維持停派、退回原路由並回報 owner，不算偷開。凍結後不得中途換路由。
3. **tier 與交付分工**（實作期修訂，m5-owner-69）：在 m5-owner-63 表追加 `codex:gpt-6-luna`＝Tier1（m5-owner-71，取代暫定的 Tier2），不加 sol／astra，ReviewerAboveBuilder 不變。編排者 2026-11-05 15:15 裁決：本項規格先行；(a) 容器 codex 預設 false 由 WP10-5 交付；(b) `cli_m5/trial_preflight.rs::route_roster` 納入驗收登記後的 codex 與相應 discovery／tier／包絡檢查；(c) `docker/generate-default-config.py` tier 表追加 luna Tier2，後兩項由 WP10 追加項交付。WP10 同時交付「WP18 全過並經編排者登記後，才翻容器 dispatch_enabled」的設定路徑（沿既有容器設定及編排者證據登記，不新增 pub 型別、DDL 或 CLI 旗標）。
4. **目前程式核對**（實作期修訂，m5-owner-69）：本回寫基準 `b2fad51` 的 codex 出貨表仍為 true，`container_harness_table` 只改 sandbox argv，未覆寫派工閘；`route_roster` 只有 haiku／argon／copilot builder 與 argon／sonnet reviewer；預設 tier 表仍只有 m5-owner-63 四筆。這三項是上述 WP10 待交付差異，不是已完成，也不是本文件包停工理由；RC 全過、登記與啟用實證由 WP18／編排者提供，本包不代跑。

5. **登記契約與凍結路由**（實作期修訂，m5-owner-69，11-06 登記契約）：本點取代前述「登記後凍結 Full」與「不新增 CLI 旗標」部分。`RouteVersionKind::FullWithCodex`（JSON `full_with_codex`）是既有 enum 的 additive 變體；`Full`／`NoCopilot` 語意不變。`route_roster(FullWithCodex)`＝Full 的 builder 加 `codex:gpt-6-luna`，reviewer 仍為 pi argon／claude sonnet；Tier3 sonnet 仍只當 reviewer，不加 sol／astra。T1 選定路由後不得中途更換。
   - 登記載體為 host `docs/m5-exit/codex-acceptance.json`（與 freeze.json 同目錄），七欄：`rc_build_id`（64 位小寫 hex）、`f_cdx4`、`uid_recheck`、`f_egr9`（三欄須皆為字串 `"Pass"`）、`evidence_digest`（64 位小寫 hex）、`registered_by`、`registered_at`（後兩欄為非空字串）。由 WP18 取得 RC 實機證據、編排者登記；不新增 pub 型別、不進 store。
   - host `thala-ctl m5 preflight` 只在凍結草稿 `FullWithCodex` 時讀登記，經 HostFacts 的 `codex_acceptance` 傳七欄原始值；壞檔傳 invalid 標記、缺檔不送。preflight 以 active 凍結優先、否則凍結草稿核對七欄及 RC build 綁定；缺檔、缺欄位、非 Pass 或 `rc_build_id` 不符一律 Fail。Full／NoCopilot 的 codex 列維持 Note、不讀此檔（若容器設定偷開 true 則 Fail）。
   - 唯一設定翻轉入口為 host 執行 `python3 docker/generate-default-config.py <harness-dir> <output> --codex-acceptance FILE`。未給或檔案不合格 → codex `dispatch_enabled=false`，且不追加 codex tier；七欄合格才 true 並追加 luna Tier1（m5-owner-71）；啟用後 tier 表 revision 為 `m5-owner-69`，codex 列的 evidence revision 亦為 `m5-owner-69`，避免與已載入的原 `m5-owner-63` 表發生同 revision 異內容拒絕。產生時驗登記形狀，與凍結 RC 的綁定由 preflight 核對；owner 將產出設定交付既有容器設定 bind（`/etc/thala/daemon.json`），依既有設定更新流程重啟 daemon 載入後須重跑 J13。不得手改容器設定翻開；容器內沒有其他啟用旗標或自動翻轉。普通測試不代表 RC 實機驗收已通過。

#### WP11 實作期裁決（2026-10-23～10-28）

本節記錄編排者裁決與 owner 裁決的實作期落點；已合併行為以 `63a6c30` 的程式核對。涉及 WP9、WP7、WP4 或 WP19 的事項只記錄責任與待交付契約，不把未合併接線視為 WP11 成果；§14.6 偏差列仍由 WP19 定稿。以下各條不新增型別或 DDL。

1. **2026-10-23，編排者／m5-owner-31：Vertex 憑證**。WP9 須支援 express API key 與專屬服務帳號 JSON；試跑先用 express API key。本合併基準的 pi wrapper 尚為既有 Anthropic 路徑，不能據本裁決宣稱 Vertex 已可派工。
2. **2026-10-23，編排者：pi wrapper 分支**。WP9 的 provider 分支須從 argv 的 `--provider` 判斷，不新增 `THALA_PI_ENDPOINT`（wrapper 環境白名單拒絕 `THALA_*`）；本基準尚未交付此分支，§9.4 第 5 點與 §4.16 的舊環境變數記載留待 WP9 回寫，不由 WP11 修改。
3. **2026-10-23，編排者：Vertex 預設值**。WP9 的 Vertex profile 數值暫用佔位、預算預設為 0，不可派工；owner 須在 T1 前填妥。本基準的預設設定仍只有 Anthropic profile，不把佔位列視為已存在。
4. **2026-10-23，編排者：pi 拒絕與 discovery**。WP9 的 launch 拒絕須投影為 `config_invalid`，逐 profile discovery 採最小必要處理；缺少既有契約而無法實作時列 `spec_gaps`，不得自行擴張契約。本條不表示本基準已完成 WP9 接線。
5. **2026-10-23，編排者：provider 冷卻累計**。WP9 的暫定目標為「自最後一次成功 job 起，連續 429 每 6 次累計 300 秒」，集中由單一純函式處理；試跑前 owner 可修訂。本基準的 `throttle_condition` 只依傳入的連續次數與冷卻總秒數判狀態，尚無此累計接線；不得與 copilot 訂閱的 retry-after 投影混為一談。
6. **2026-10-23，編排者：停止派工責任**。`Cooling`／`Suspended` 的停止派工由 WP7（`core_loop.rs` 擁有者）接線；WP9 只負責推導與寫入 `start_suspension`，不接管主迴圈。
7. **2026-10-23，編排者：容器測試入口**。`docker/tests/m5.sh` 歸 WP17，WP11 不修改其調度。
8. **2026-10-23，編排者：copilot 憑證落點**。出貨表只列 `copilot/token`；只授予 copilot job，物化為 job HOME 下的 0600 檔，其他 harness 不得取得。
9. **2026-10-23，編排者／m5-owner-32；2026-10-28 補充：prompt 例外**。接受真 copilot CLI 的 `-p` argv 含 prompt 本文；launch 紀錄只存 prompt 檔案路徑，本文不得寫入 log／ops。root 開啟 `prompt.md` 後經 stdin 交付 wrapper，wrapper 不讀取 `-p` 後的佔位路徑；只有最後 exec 真 CLI 時才以 `-p` 傳本文。其他 harness 的既有 argv 限制不變。
10. **2026-10-23，編排者：不可用原因契約**。`UnavailableReasonKind` 與 `DiscoveryRecord.unavailable_reason` 由 WP1 追補交付，WP11 消費此 additive 契約；`OwnerDisabled` 為不可用狀態，不當作 job 失敗。
11. **2026-10-23，編排者：pi 既有 fixture 機械補正**。授權因 `{provider}` 而同步 pi 出貨表 argv 斷言與 M5 fail-closed 測試名稱，既有 pi launch fixture 缺 API profile 者只機械補 profile；此為 WP9 共用規劃，不宣稱 WP11 已交付 provider 行為。
12. **2026-10-26，編排者／m5-owner-27～32：既有 owner 裁決效力**。保留 §14.3e 的原裁決編號；WP11 的 prompt 依 m5-owner-32 修訂 S-34、I-CP2、§9.5 第 2 點與 F-COP3，m5-owner-31／32 的偏差列由 WP19 在 §14.6 定稿。
13. **2026-10-26，編排者／m5-owner-34：憑證驗收**。F-COP9 只驗來源為可讀的一般非 symlink 檔且非空，不驗 token 前綴或權限範圍；沿用 owner 既有 copilot 登入。可非互動呼叫由 F-COP8 實機驗收，F-COP6 的隔離要求不變。
14. **2026-10-26，編排者／m5-owner-35：模型資料同步**。授權將 `thala-domain/src/{capability,judgment_provider,measurement}.rs` 與 `thala-store/tests/m5_store_api.rs` 的舊 copilot 模型測試資料、註解機械替換為 `mai-code-1.1-flash`，不改語意；`docs/m5-spikes.md` 的同步由編排者負責。
15. **2026-10-26，編排者／m5-owner-35：CLI 鎖版**。copilot 從 SP3 原參考版 1.0.59 改鎖 **1.0.92**（owner 驗過 `mai-code-1.1-flash` 的版本）；package 與 lockfile 同步，以 `npm install --package-lock-only --ignore-scripts` 產生 lockfile，不變更其他套件 integrity。F-COP8 由 WP18 以 1.0.92 實跑；鎖版偏差由 WP19 記 §14.6。
16. **2026-10-27，編排者：原生套件直接依賴**。映像 `npm ci --omit=optional` 會略過 optional 套件，Node 22 下的 copilot 1.0.92 沒有可用的 `index.js` 後備；`@github/copilot-linux-x64@1.0.92` 必須與主套件一起列為直接依賴並鎖 integrity。
17. **2026-10-27，編排者：禁止自動更新**。wrapper 必須同時設定 `COPILOT_AUTO_UPDATE=false` 與傳入 `--no-auto-update`，包含免費 `--version` 路徑，避免改跑 job HOME 中自動下載的其他版本。
18. **2026-10-27，編排者：維持 M4 失敗分類**。`classify_failure` 的 `timed_out → Timeout` 優先序不變，不為 429 marker 改寫 job 分類。
19. **2026-10-27～10-28，編排者：copilot 逾時冷卻投影**。只對 copilot 的 `JobOutcome::Failed(FailureClass::Timeout)` 且含 `FailureMarker::RateLimited` 者，在 `harvest.rs` 走與 RateLimited 同義的訂閱冷卻投影；其他 harness 的 Timeout 保持 M4 行為。F-COP4 的 `rate_limited` 指 discovery／availability 投影，job 仍是 Timeout；fake 429 後卡住須經 wrapper timeout、harvest 到有效冷卻，下一輪不得派該 copilot job，並以非 copilot Timeout 反例守護。
20. **2026-10-27，編排者：SP3 文件範圍**。追認 WP11 僅修改 `docs/m5-spikes.md` 的 SP3 段，記錄 1.0.92、出貨旗標、`COPILOT_GITHUB_TOKEN`／`copilot/token`／`--secret-env-vars`、回答 identity 位置與不加 `--deny-tool` 的決定，不改其他 spike。
21. **2026-10-27，編排者：映像與 eligibility 接線**。追認 `docker/Dockerfile` 的版本／wrapper 列、`docker/build.sh`、`docker/versions.env`、`docker/generate-ci-harness-wrappers.py`、`docker/generate-harness-versions.py`、`.github/workflows/tests.yml` 與 `discovery.rs::agent_model_eligible` 為 §9.5 第 5 點必要接線，範圍與守護 fixture 列 §13.5。
22. **2026-10-27，編排者：changelog 歸屬**。維持 §13.1 第 5 點，只有 WP19 更新 `changelog.d/m5-core.md` 與 `CHANGELOG.md`；WP11 不新增 fragment。
23. **2026-10-28，編排者：UID 分離的 stdin 驗收**。`s17c_copilot_wrapper_delivers_prompt_under_uid_separation` 須以 fake 記錄器證明 root-only prompt 在 `UidSeparated` 下可經 stdin 成為 CLI 的 `-p` 本文；隨 CI root-mode 步驟執行，本機無 root 授權不跑。
24. **2026-10-28，編排者：prompt 佔位符位置**。copilot `launch_argv` 必須以 `-p {prompt}` 開頭，且 `{prompt}` 恰出現一次；不得接受其他位置或改用 `--prompt` 繞過表驗證。wrapper 拒絕空 stdin 與達 131072 bytes 的本文，保留本文尾端換行。
25. **2026-10-28，編排者：回答 identity**。`session.start` 宣告不能充當實際回答；收取須有回答事件的非空模型，多筆回答的模型衝突或缺模型即不可觀測。有設定 `identity_pointer` 時只採該指標，指標不適用或取不到值不得 fallback；launch 所選模型讀不到或不符時加 `OptionIgnored`，不得判為 C5 通過。
25a. **2026-11-17，owner R54：Copilot 子工作沿用授權模型**。1.0.92 的 `task` 預設可選 Haiku，頂層 `--model` 不會覆寫該預設。拋棄式 image 的 `help config` 支援 `subagents.agents.<agent-name>.model = "inherit"`（直接寫 `settings.json`）；真 task probe 的 `subagent.started`／子回答均為主工作的 Flash，`modelSelectionSource=session_inheritance`。wrapper 在每次非互動 job 啟動前，以 0600 原子替換 job HOME 下 `.copilot/settings.json`，為內建 `task`、`explore`、`general-purpose`、`code-review` 設定 model inheritance。免費 version 路徑不建立設定；不加入 deny-tool。此設定不改 C5：所有主／子回答仍須有相同且符合 launch 授權的模型，子工作若覆寫、缺模型或異模仍拒收。不新增 schema／migration，不改 `.thala/gates`；M1～M4 期望不變，另跑 F-CHD12。實測證據與第二次 J23 素材由本工作包另交付，不以設定或普通 gates 宣稱正式環境已驗收。
26. **2026-10-28，編排者：鎖版與 root CI 授權**。追認 Dockerfile runtime-base 的版本 ARG／copilot 表 COPY、real-harness 的 wrapper COPY、build.sh、兩支 harness 產生腳本與 versions.env；`.github/workflows/tests.yml` 的 root-mode 步驟須涵蓋 F-COP6 的 `cred_grant` 單元測試 binary 與 UID prompt fixture。守護為 `vendor_dockerfile_and_versions_env_lock_copilot`、`s11_12_copilot_image_dependency_is_pinned_to_sp3_version` 與 CI root step（§13.5）。
27. **2026-10-28，編排者：出貨表數機械補正**。`thala-daemon/tests/wp14b_missing_harness.rs` 的 discovery 收取數由固定 4 改依 `config.harness_tables.len()`，與 copilot 加入後 4→5 的同類 fixture 修補一併追認，不改缺少可選 harness 的行為。
28. **2026-10-28，編排者：OwnerDisabled 選模與 launch**。授權 `thala-domain/src/agent.rs` 的可用性判定加 additive 條件；最新 AgentCapability snapshot 標 `OwnerDisabled` 的 harness，其所有 model 均須由選模與 launch recheck 排除，即使 `dispatch_enabled=true` 亦不可派。
29. **2026-10-28，編排者：維持 M4 訂閱限流等待**。copilot 的 retry-after 冷卻使下一步為 `Waiting(RateLimitRetryAfter)`，不自動改選 codex；撤回「冷卻後改選其他 harness」的接線要求。本條只記錄既有行為，不修改其他章節的 provider 冷卻契約。
30. **2026-10-28，編排者：用量解析邊界**。copilot `Requests` 按 WP4 的 job 計數契約處理，pair-run 的使用量解析依 WP4／SP3 契約交付；不要求 WP11 在 harvest 新增 copilot 用量解析，不修改 §9.6。
31. **2026-10-28，編排者：Core 接線守護**。接受 `wp11_copilot_discovery_and_cooldown_drive_next_step_selection`，守護 store facts 中 discovery／冷卻投影會影響下一步；測試不代表限流等待期間會自動換 harness。
32. **2026-10-28，編排者：共用判定與三處過濾**。追認既有 `agent.rs` 新增 pub fn `harness_owner_disabled(facts: &ClaimFacts, harness: &str) -> bool`；`next_step.rs` 的選模 candidates、eligible 與 `next_available_model` fallback 三處共用此判定，略過 OwnerDisabled harness，且不寫入 `excluded`／`skipped`。此為 WP11 接線例外，與 WP12 同檔時須保留兩包條件（§13.5）。
33. **2026-10-28，編排者：損壞協定 fail-closed**。copilot stdout 某行 JSON 解析失敗且第一個非 ASCII 空白字元為 `{` 或 `[` 時，整次收取清除 observed identity 並加 `OutputUnparseable`，即使前面已有有效回答也不得放行；其他純文字診斷仍按既有 marker 規則解析。守護 fixture 為 `c5_copilot_malformed_json_fails_closed_but_plain_rate_limit_stays_classified`。

#### WP5 實作期裁決（2026-10-22～10-28）

以下只追補 WP5 及其交付邊界，保留 m5-owner-7、8、9、10、18 等既有裁決效力；以 WP5 合併提交 `e2f9e41` 的程式核對。已撤回的方案不構成 CLI 或 store 契約；跨包尚待接線者不視為 WP5 已完成的端到端驗收。

1. **2026-10-22，編排者：WP4／WP5／WP8 邊界與追補契約**。`submit --lane` 與登記清單接線歸 WP4；preflight 的 host 輸入採 stdin JSON。envelope 與 witness 原規劃由 WP8 的 `m5_trial_sampler_tick` 接各包判定函式；witness 的最終正式掛點改依下列 2026-10-27 裁決，由 WP5 的 `witness_scan_tick` 交付。`EgressSampleRecord.uid` 與缺少的 store facts 查詢列入 WP1／WP3 追補；WP3 已提供 `facts::decision_kind_for_op_id`，本基準 WP5 仍由 `cli_m5/ops.rs::load_decision_kinds_by_op_id` 唯讀 SELECT 加 `load_decisions` 還原，尚未消費該 facts API；多筆 decision 的處置差異見 §14.6。job suspect／claim blocked 的落地由後續負責包在 WP17 前收斂，WP5 的判定函式不擅改此契約。採用 launch 解析 IP 集合的 daemon 專屬檔、`--control-group DIR`、follow-up `--repo` 與明示 `THALA_OPS_LOG`；授權 `lib.rs` 加 `mod probe_wire;`（§13.5）。
2. **2026-10-26，編排者：host ops 來源與內容驗證**。依 §2.2，撤除把 ops 原檔掛入容器的方案；host `thala-ctl` 讀 `$THALA_HOST_ROOT/audit/ops.jsonl`（0600 不變），經 stdin 交 `intervene unclassified` 的匯入路徑，容器不掛 `/audit`。缺少、空或損壞輸入一律拒絕；匯入與 receipt 比對都重算內容 hash，不只信任行內宣告的 hash。
3. **2026-10-26，編排者：無 claim 操作的事後歸屬**。`up`／`down`／`restart`／`sync-creds` 等 hook 紀錄沒有 claim 的操作，分類時由 owner 指定事件當下 active 的 cohort／lane claim，介入 detail 記錄 owner 指定來源；非 BreakGlass 動作不得以 BreakGlass 代替歸屬。原先多 claim 綁定方案已由下一條撤回。
4. **2026-10-27，編排者：單一 op、單一 claim**。`intervene unclassified OP --claim C`（或 `--classify OP`）只接受一個 `--claim`，重複即拒絕；`interventions_op_once` 與 `InterventionRecord.claim` 單值不變。全域營運動作由 owner 指定受影響最大的 claim，其餘 claim 不重複計入；不可覆寫 hook 已記錄的不同 claim。active 判定依事件當下的提交、結案與 cohort／lane 證據，事後結案或關 lane 不使原先有效的歸屬失效。
5. **2026-10-27，編排者：簽收延後的相容範圍**。容器未運行或 release 不支援簽收時，寫 pending 並讓原命令繼續；其餘簽收失敗中止原命令、保留 pending。不得修改 M1～M4 既有測試或凍結 docker stub 的期望來繞過；是否支援簽收由下一條的正向能力握手決定，不使用退出碼或 help 啟發式。
6. **2026-10-27，編排者：正向能力握手**。新增 `thala ops receipt --capabilities`，在讀設定與 store 前返回；唯有 exit 0 且輸出恰為 `ops-receipt/v1` 才認定支援。host 探測未取得確切 token（含 docker 失敗、任意非 0 或輸出不符）一律延期；取得 token 後，任何簽收失敗（I/O、schema、驗證錯誤）都須中止並保留 pending，帶簽收拒絕文案的 exit 3 為 head 不符。pending 補簽依序進行，第一筆未完成後停止、保留該筆及後續列；授權 `cli_m5/ops.rs` 的能力旗標與 `cli.rs` 提前返回。
7. **2026-10-27，編排者：稽核時間窗**。凍結前的 T0 `up`／`sync-creds`／`build` 不需分類；鏈與 receipt 驗證仍涵蓋整份 ops。active 凍結存在時分類起點為 `installed_unix`，無 active 凍結時維持全檔。原裁決的「至現在」在程式中沒有另設時刻上界，詳 §14.6 的基準差異；不得把起點過濾描述成全檔鏈驗證的排除。
8. **2026-10-27，編排者：撤回未歸屬分類、改推導 idle**。不提供 `--unattributed`，不改 `0006` 的 CHECK：只有 BreakGlass 可為 claim=None（m5-owner-8）。窗內未分類行在事件當下沒有任何未結案 cohort／開放 lane claim、映射候選不含 BreakGlass 且動作不含 Direct* 時，從未分類集合排除，逐筆輸出 op_id 與 `idle_no_active_cohort_claim`；窗前行不需分類。檔案缺少或為空仍為 `Missing`；存在、鏈完整且已無須分類的行才是 `Clean`。目前 `OperatorActionRecord` 無 actions 欄，ops 路徑以空集合呼叫此判定；不新增 domain 欄位，差異見 §14.6。
9. **2026-10-27，編排者：位置參數與結案秒數邊界**。hook 按真實 CLI 形狀抽 `exec cancel C --reason R`／`exec inspect C` 的位置參數 claim；active 判定使用 `closure_unix >= occurred`，同秒結案仍視為當下 active。fixture 必須用真實 CLI 參數形狀。
10. **2026-10-27，編排者：由 ops 分類 BreakGlass**。`intervene unclassified --classify OP --as break_glass` 仍受映射候選限制，必帶 `--occurred` 與至少一個 `--action`、綁該 op_id；事件時刻不晚於記錄時刻、不早於七天前。可無 claim，但照 §6.5 必須登記 follow-up issue。
11. **2026-10-27，編排者：witness 誤報沖銷**。owner 簽註 `intervene retract` 沖銷 `witness:`／`rowid:` 自動列時，在同交易只重設該偵測鍵所指表的基線，不另寫介入列或新增 DirectDb 動作；其他表的不符保留。誤報不用 confirm-witness；原列保留、已沖銷列不進 X3 違規與 follow-up 缺漏。
12. **2026-10-27，編排者：confirm-witness 限定範圍**。只接受來源為 detected_by_witness、未沖銷、鍵為 `witness:`／`rowid:` 且當下不符數值仍相符的偵測列；只重設該表並另記 BreakGlass(DirectDb)。mutation、trigger、worktree、ops 鍵與過時鍵均不得用來 confirm。
13. **2026-10-27，編排者：正式掃描與 doctor 推導**。daemon 每 60 秒掃描屬 WP5，授權 `core_loop.rs::run_loop` additive 呼叫 `witness_scan_tick`，依 tick 節流；`cli.rs::store_doctor_entries` 從 facts 推導 `StateWitnessMismatch`、`MutationUnattested`、`TriggerSetDrift`、`OpsReceiptMismatch`、`BreakGlassRecorded`，F-INT7 加 doctor 斷言。receipt doctor 須有 ops 內容：本基準只有明示 `THALA_OPS_LOG` 才讀檔，未提供時不比對，不代表 receipt 已通過。
14. **2026-10-27，編排者：既有路徑追認與 M4 閘門**。追認 `write.rs::discard_pending_witness_deltas`、Doctor 子命令與能力握手提前返回。新增 witness／break-glass doctor 項目不改 M4 `doctor --strict`、upgrade／rollback 的拒絕條件；定稿阻擋由 report／exit-gate 負責。本條只記錄維持 M4 行為，不要求 WP11 接管。
15. **2026-10-27，編排者：WP6 的 ops 輸入邊界**。report 的 host ops 來源同第 2 條，授權 WP6 `--ops-stdin`；未提供或 stdin 損壞，OperatorAuditVerdict 不得是 Clean。這是 WP6 的交付要求，本基準 WP5 的 stdin selector 只接 `intervene unclassified`，不宣稱 report 已接上。
16. **2026-10-28，編排者：沖銷不得吸收偵測後的直連變更**。witness／rowid 沖銷先核對鍵是否仍對應當下不符，過時 → `REFUSED`；mutation 的沖銷上限為偵測鍵內 audit_id，不得吸收較晚的事件。F-WIT7、F-MUT6 包含「偵測後、沖銷前又被直連」反例；mutation 的最終嚴格檢查依第 20 條。
17. **2026-10-28，編排者（WP3／WP7 追補授權）：store 與正式掛點**。追認 WP5 對 `discard_pending_witness_deltas`、`confirm_witness_baseline` 簽章、`retract_intervention` 的單表重設與上述過時檢查；confirm 的目標為 interventions 時丟棄本交易已含入基線的暫存差額，避免 commit 重複計數。並追認 `run_loop` 的 `witness_scan_tick`、`common.sh::thala_ctl_exec_user` 的 exec 參數與 stdin 轉接，列 §13.4／§13.5 第 11、13、15 列。
18. **2026-10-28，編排者：稽核窗與掃描失敗的確認**。追認窗前行與 idle 的排除規則，F-AUD2 期望同步。週期掃描連續失敗只寫 stderr，不新增持久 doctor 狀態；report／exit-gate 的重掃要求不變，列 §16 已知限制。
19. **2026-10-28，編排者：穩定偵測鍵與命令映射**。witness 使用 `witness:<表>:e<epoch>:d<actual-expected>`、rowid 使用 `rowid:<表>:e<epoch>:<gap>`、mutation 使用最後未成對 observed audit_id；epoch 為該表已沖銷或已 confirm 的 witness／rowid 自動列數，自動列本身不改變同一偵測的鍵。授權 store pub fn `witness_epoch`、`last_unpaired_observed_audit_id` 與 `detection_key_for` 新簽章；舊 witness／rowid 格式視為過時。命令名按真實 CLI 路徑為 `exec trial envelope suspend`／`resume`；`command_class` 以所需旗標為子集取最具體者，同等具體但候選不同視為未匹配；授權 WP5 填 `docs/m5-measurement-freeze.md` 的 command_map，偏差列 §14.6。
20. **2026-10-28，編排者：confirm 識別與 mutation 沖銷收緊**。confirm 列以 `main_agent_declared`＋`break_glass`＋detail 前綴「確認 witness 介入 {id}，」識別，因 CHECK 不允許該來源另帶 detection_key；偽造前綴可能增加 epoch、多產生自動列，列 §16 偵測限制。mutation 鍵內 u 必須仍是該 (table,row_id) 最新未成對 observed，否則 `REFUSED`，即使可按舊上限沖銷也不接受。
21. **2026-10-28，編排者：既有 sync-creds 測試的環境補正**。mutating 命令缺 `THALA_HOST_ROOT` 時 ops hook exit 4 為正確行為；`m5_sync_creds` 及後續同類測試只補 host root 環境並斷言 ops.jsonl，不改 M4 行為或期望、不把此補正派回 WP11。
22. **2026-10-28，編排者：報表接線與交付邊界**。host ops stdin→report→`--finalize` 的 I-AUD／witness／receipt 比對與 no-op 驗證歸 WP6；report 的 `ops-log.sh` selector 隨 WP6 一併交付。`audit_ops_receipts`／`audit_ops_file`／`audit_ops_log` 保留為其消費 API，`execute_compact_audit` 為測試包裝，WP19 在 WP6 合併後再收窄或移除無正式呼叫端者。WP5 已接上的正式路徑為 hook→ops→receipt、unclassified、doctor 推導與 Core witness tick；F-INT14／F-INT16 等 report／forge 跨包驗收仍歸 WP15、待 WP5／WP6 合併後執行。
23. **2026-10-28，編排者：歷史 cohort 歸屬**。`active_claim_exists_at` 的凍結歸屬取 claim 提交時第一版授權（`min(version)`），後續授權版本不得改寫事件當下的歷史稽核判定；lane 歸屬規則不變。

WP3 追補授權的已合併 store 簽章（`thala-store/src/write/m5.rs`；透過 `write` 匯出，不新增 pub 型別）：

```rust
pub fn witness_epoch(connection: &rusqlite::Connection, table: &str) -> Result<i64, StoreError>;
pub fn last_unpaired_observed_audit_id(connection: &rusqlite::Connection,
    table: &str, row_id: i64) -> Result<Option<i64>, StoreError>;
pub fn confirm_witness_baseline(connection: &rusqlite::Connection,
    detected: &str, record: &InterventionRecord) -> Result<InterventionRecord, StoreError>;
pub fn retract_intervention(connection: &rusqlite::Connection, intervention: &str,
    signoff: &str, reason: &str, now_unix: u64) -> Result<InterventionRetractionRecord, StoreError>;
```

#### WP12 實作期裁決（2026-10-27～10-29）

以下以 WP12 合併提交 `90dade5` 及本回寫基準 `23325af` 的相關程式核對，保留 m5-owner-15、18、39、63 等既有裁決編號與效力。只追補 WP12 的已合併行為與交付邊界，不新增型別、DDL 或程式修改授權；裁決與程式不一致者依實際行為記錄並列 §14.6，待編排者處理。

1. **2026-10-27，編排者：builder trace 形狀**。builder stage 的 `TierSelectionTrace.builder=None`、`verdict_per_candidate` 為空；只有 `downgraded_from` 記錄 headroom 降級，不把 builder 候選包成 reviewer verdict（§4.10、§10.2）。
2. **2026-10-27，編排者；2026-10-28 補正：降級來源**。只從被 `TIER_NO_HEADROOM` 排除且此刻可用的授權候選中，取 tier 最高者，同 tier 取 `allowed_agent_models` 順序第一。已知實際選中 builder 的 tier 時，來源必須嚴格高於它；撤回「來源必須排在選中者之前」條件。未選中或選中 tier 未知時，程式不加這個嚴格高於條件。不可用者與 tier 未知者不記為降級來源。2026-10-27 裁決另要求排除只當 reviewer 的角色；已合併 `m5_tier_selection_trace` 沒有獨立的角色過濾，owner 表的 sonnet 仍可能被記入（§14.6 WP12-02），不得把此要求寫成已完成。F-TIER2 期望不變，F-TIER10 的雙重不可用情境仍應記 argon。
3. **2026-10-27～10-28，編排者：Core 必要接線**。追認 `core_loop.rs` 啟動時呼叫 `record_configured_tier_set`，每 tick 載入 claim facts 時呼叫 `apply_tier_facts` 填 `ResourceFacts` 的 tier 表與規則；只做 additive 接線，不改 WP7 的上限、佇列或其他分派邏輯（§13.5 第 13 列）。
4. **2026-10-27～10-28，編排者：CLI 接線例外**。授權 `cli.rs::status_budget_lines` 加一處 extend 呼叫 `cli_m5/tier.rs::tier_trace_lines`；tier 顯示本體留在該子模組。`bin/thala-daemon.rs` 的啟動與每輪 doctor 產生路徑均接拒載與缺 tier 提示；停機後 CLI 讀回最後寫出的 doctor 資料（§13.5 第 14、28 列）。
5. **2026-10-27，編排者／m5-owner-63：容器預設設定**。授權 WP12 修改 `docker/generate-default-config.py`，消費 WP9／WP11 已合併設定，產生 `ReviewerAboveBuilder` 與 revision `m5-owner-63` 的定案表；保留兩包的 profile／harness 設定，不回用 §4.10 的作廢暫定表（§10.1、§13.5 第 16 列）。
6. **2026-10-27～10-28，編排者／m5-owner-63：WP12-11 延後**。`route_roster`／`trial_preflight.rs` 與 F-PRE6 規則接線不含在此次 WP12 合併；WP4 合併後另包完成，不以預設設定測試代替具名 F-PRE6。§10.2 第 5 點角色表改依 m5-owner-63；原暫定表與 owner 裁決衝突時以後者為準。
7. **2026-10-28，編排者：doctor kind 追補**。撤回先前「優先既有 DoctorKind」的限制，授權 WP12 在 `projection.rs::DoctorKind` additive 新增 `TierUnresolved`，專供缺 tier／無已載入表的提示；`TierSetRejected` 保留給拒載，兩者不混用（§4.9）。
8. **2026-10-28，編排者：builder 未知 tier**。無已載入表或 builder 不在表內，`m5_tier_exclusion` 回 `TIER_UNKNOWN`，不得誤記為無 reviewer headroom；reviewer 缺 builder lineage／origin job 或任一方 tier 未知亦 fail-closed（§10.2）。
9. **2026-10-28，編排者：非 review stage 的 verdict**。規則啟用時，除第 1 條的 builder 特例外，凡不符合「persona=Reviewer 且 outputs 含 Review」的 stage 不做 reviewer tier 比較，可把每個授權候選記成 `NotRequired`；此值不只限 rule=Disabled。Disabled 時不產生 tier trace，維持 M4 選模與顯示行為。
10. **2026-10-28，編排者：顯示的 identity**。inspect 的 builder、逐候選 verdict 與降級來源都帶 harness/model；未載入表時顯示「tier 表未載入」。
11. **2026-10-28，編排者／m5-owner-39：F-TIER10**。copilot 不可用時，以 m5-owner-63 表驗證其他合格 reviewer 接手；sonnet 也不可用時才驗證 argon builder 降級、既有 argon candidate blocked、haiku candidate 仍可由 argon 審查。raw 照走、不算介入，不因持續超過 7200 秒就自動暫停整個試跑；fixture 須確定化（§10.2 第 6 點、§12 F-TIER10）。
12. **2026-10-28～10-29，編排者：daemon 不寫介入的驗收**。`s16_copilot_outage_does_not_record_intervention` 以 fake harness 真派工後讀回 trace、skipped 與 interventions；fixture 使用自訂 tier 表中的 codex 作替代，只證明派工與不寫介入，不表示 codex 進 M5 試跑。耗盡狀態須持久化為同訂閱鍵 `copilot` 的 Quota snapshot，並等待可觀測的派工／trace 條件，不得 ignore 或以拉長 sleep 掩蓋並行不穩定。 m5-owner-69 已將 codex 的真試跑驗收移回 M5；本 fake 測試本身仍不證明通過實機驗收。
13. **2026-10-28，編排者：過濾掛點順序**。沿 WP0 掛點，先做 tier 再做獨立性過濾；兩者都須成立。此順序不改合格集合，只決定同時違反時 `excluded` 的原因歸因（§10.2 第 1 點、§13.5 第 2 列）。
14. **2026-10-28，編排者：維持既有測試的責任邊界**。`c3_1338_live_restart_always_has_exit` 的 persisted action_attempts 與 effective step 偶發不一致，交由 WP18 RC 前另包查明時間相依或持久化競態；不在 WP12 修、不改 M1～M4 期望。本條只記錄驗收限制，不把已觀察到的失敗宣稱為通過。
15. **2026-10-28，編排者：授權缺 tier 的提示範圍**。掃描所有 `closure_kind IS NULL` claim 的最新授權版本，將其中不在生效表的 agent＋model 去重後逐一出 `TierUnresolved`，排除 `AgentModel::local_gate()`；不要求已有 ready／launched job，已結案 claim 不列入，不自動補 tier（§10.1 第 3 點）。
16. **2026-10-28，編排者：規則啟用卻無表的提示**。原裁決要求有未結案 claim 時另出一條通用 `TierUnresolved`。實際 `has_open_claim` 把 `SELECT EXISTS` 的 `Some(0)` 也當 true，故規則啟用且無表時，即使空庫亦會提示；依程式記錄此差異（§10.1、§14.6 WP12-03）。Disabled 時上述提示皆為空。
17. **2026-10-28，編排者：不改 schema 的跨 revision 去重**。`capability_tier_sets.body_digest` 保持 UNIQUE；新 revision 的 entries digest 與既有列相同時，由 daemon 不寫入、出 `TierSetRejected` 並沿用該既有列的 revision，不修改 store API 或 DDL（§10.1 第 2 點）。
18. **2026-10-28，編排者：生效表的拒載回退**。設定 revision 曾被接受、但新內容遭拒時，沿用 store 中同 revision 原列，即使另有更晚載入列亦然；沒有同 revision 才考慮跨 revision 相同 entries，再無者取 `loaded_seq` 排序最後一列，無列才是 None（§10.1 第 2 點）。
19. **2026-10-28，編排者：daemon 測試的環境邊界**。實作者環境禁止 bind Unix socket 時，daemon／monitor 級驗收須由可綁定的環境實跑；未實跑不能當已通過。不為此放寬 sandbox、修改 plugin 或網路權限；工具派送設定屬編排者工作，不構成產品契約。
20. **2026-10-29，編排者：revision 衝突優先**。`record_configured_tier_set`、`active_tier_set`、`tier_set_doctor_entry` 三入口都先查 revision；存在且內容不同時拒絕並沿用同 revision 原列，不得被另一 revision 的相同 entries digest 蓋過。revision 不存在才走第 17 條去重（§10.1 第 2 點）。
21. **2026-10-29，編排者：reviewer headroom 排除停用 harness**。`m5_reviewer_model_available` 先用 `harness_owner_disabled` 排除 OwnerDisabled，再查訂閱／API；其餘非 pi 模型有訂閱時只接受 `Available`／`AvailableQuotaUnknown`，無訂閱快照視為可用。pi 須授權 API fallback 且 API budget remaining > 0。此為 headroom 接線，不重複 WP11 已記錄的選模三處與 launch recheck 裁決。
22. **2026-10-29，編排者：inspect 拒絕文案待修**。`cli_m5/tier.rs::verdict_line` 的 `ReviewerNotHigher` 目前以 builder≤reviewer 顯示，而正確拒絕關係應為 reviewer≤builder；依裁決列 low-backlog，本文件只揭露、不改程式、不把顯示當 tier 判定證據（§14.6 WP12-04）。

#### WP16 契約追補（2026-10-29，owner／m5-owner-64）

本節最初以 WP16 工作分支 `74664095`（基底 `0698ef4`，含當時未合併的 `next_step.rs`、`core_loop.rs` 與 WP16 測試）作契約追補及行號核對來源；該分支狀態保留為歷史紀錄，實作已合併，現以 `247f3c4` 核實交付。仍保留 m5-owner-13、16、18、23、26、57 等既有裁決的編號與效力。依據為雲端分析 `m5-cloud-analysis/wp16-child-close` 與對抗審查 `m5-cloud-analysis/wp16-child-close-adv`（§6 CC0 列）。

1. **2026-10-29，owner／m5-owner-64：子 claim 結案 (c′)**。Core 建立（有 spawn 列）的非 `SatisfyUntilDone` 子 claim，驗收標準滿足後 `Waiting(ParentIntegration)`；父 claim merge 後的同一 store 交易內，已整合的子 claim 以父的 ship／merge 紀錄寫 `Closure::Done(DoneRecord)`（closing 操作取子 claim 在就緒 candidate 上成功者），其他未結案子 claim 以 reject 級聯（`parent_closed`），不回滾父 Done。計畫的解讀（§7.4 done 定義、§5.4 terminal artifact）見 §0.4 C-17；行為見 §11.2 第 6、8 點。
2. **同日，owner／m5-owner-64：多子輸入 (i)**。`InputManifest.child_inputs`；integrator 只派一次、產出 origin 為 `JobOutput`，store 對每個子輸入寫一條 `child_output` 邊；以 spawn 列為閘門（N＝1 走同一路徑），`CandidateOrigin::ChildOutput` 只留給 legacy（§11.2 第 9 點 (a)）。
3. **同日，owner／m5-owner-64：(d7) 子授權寫入守衛**。有 spawn 列之 claim 的授權新版本不得寬於 `rederive_child_authorization(父最新, 子現行)`（§11.2 第 3、5a 點；I-CH7）。
4. **同日，編排者：契約與最終名稱**。不新增 pub 型別、`Closure`／`BlockedReason`／`DoctorKind` 變體或 DDL。最終名稱：`ClaimFacts.spawn_record`、`ClaimFacts.child_outputs`、`InputManifest.child_inputs`、`Producer::WaitParentIntegration`、`AuthorizedProducer::WaitParentIntegration`、`WaitingCondition::ParentIntegration`（`ScheduledProducer` 不加變體）、`child_claim::child_output_ready`、`child_claim::child_output_integrated`、store 掛點 `write/m5.rs::cascade_parent_done_tx`（`pub(super)`）。宣告見 §4.3a；上列型別都已在 `EXACT_WHITELIST`，naming lint 不受影響。
5. **同日，編排者：推導位置**。子 claim 的等待分支在 Resync 段之前，spawned 子 claim 永不進 merge queue；父 merge 前守衛在 `let Some(source_id)` 之後、`EnqueueMergeQueue` 之前；merge 後不設阻擋守衛（§11.2 第 8 點、§13.4）。
6. **同日，編排者：`--spec-input` 只收根 claim**。這是新增規則，不是維持既有（§11.2 第 10 點）。
7. **同日，編排者：檔案授權與測試歸屬**。§13.5 第 29～38 列及第 3、13 列的追加；`child_claim.rs` 的兩個純函式、store 的 loader、`child_output` 邊、Done 級聯掛點、(d7) 守衛與 cleanup refs，由 WP16 以編排者的 WP1／WP3 追補身分實作（§13.1 第 3 點 WP16 例外）；F-CHD12 白名單加 `child_inputs`、`spawn_record`、`child_outputs`；新增 F-CHD20～F-CHD44，F-WF5 改寫（§12.2）。
8. **同日，編排者：偏差與待確認**。WP16 r12 回報的 spec_gap、降版相容、子產出 materialize 的延後條件與暫定的 Blocked 表達記入 §14.6 WP16-01～WP16-13。

#### WP4 實作期裁決（2026-10-22～10-30）

以下以 WP4 合併提交 `f1681bf` 及本回寫基準 `3349ca7` 的程式核對，保留 m5-owner-1、3a、39、43、61、63 等既有裁決的編號與效力。本節是 WP4 回寫的第一部分，收錄編排者紀錄中涉及 WP4 的裁決（含他包裁決裡指派給 WP4 的子項）；同一小節其餘的 WP4 裁決由後續回寫接續編號，不重複。只追補已合併行為與交付邊界，不新增 pub 型別；不屬 WP4、列 WP19 或列 T0 的子項只在此記錄責任，不改其他章節。裁決與程式不一致者依程式記錄並列 §14.6 WP4-01～WP4-08。

1. **2026-10-22，編排者（WP1 r1）：WP4 承接的判定**。(5)～(7) 接受 WP1 解讀，其中 `validate_submit_m5` 不足的 smoke／lane 欄位在 store 提交交易補上（smoke：`refuse_smoke_under_freeze_tx`，F-LNE6；lane 存在、開啟、未超 cap 與登記順序：`submit_claim_m5`），WP4 的 CLI 接上這兩條路徑並把拒絕對應為 `REFUSED`（第 7 條）。(11)～(16) 接受 WP1 解讀，其中與 WP4 相關的是「readiness 18 項缺項＝不就緒」：`evaluate_readiness` 要求每一項都出現且無 Fail，`trial_preflight.rs` 每次輸出 18 項。其餘子項不屬 WP4，只在此記錄：F-RPT5／F-RPT11 歸 WP6、F-PAR5／F-PAR10 歸 WP3；Timeout／Unmeasurable 推導歸 WP6；`SlotUsage` 的 per-provider additive 欄與 `job.rs` 委派歸 WP7；`child_spawn_evaluation`、`container_egress_verdict` 不足的欄位由 WP16、WP8 補；`pi_provider_flag`／`provider_env_allowed` 由 WP9 依 SP2 改；outbound payload 與 provider reply 的暫行 schema 由 WP14／SP6 照用或回報；當時 `DoctorKind` 實為 19 變體（工作包表「13」為舊數字）。
2. **2026-10-22，編排者（WP4／WP5／WP8 拆分規劃）：WP4 的交付邊界**。(1) `thala submit --lane` 與登記清單接線歸 WP4，已交付（第 7 條）。(2) preflight 的 host→容器採 stdin JSON：`thala trial preflight` 從 stdin 讀 `HostFacts`（拒絕未知鍵；空輸入視同全部缺值、各項 fail-closed；JSON 不合法為用法錯、不回顯內容），CLI 不執行 docker／gh、不讀 host 檔（§5.2）。(3) envelope 觀測的判定函式由 WP4 模組提供：`cli_m5/trial_envelope.rs::daemon_envelope_tick`，由 `trial_sampler.rs::observe_envelope_tick`／`tick` 包成跨包入口；主迴圈的單行呼叫屬 WP8，本基準尚未接上（§14.6 WP4-01）。witness 的正式掛點改由 WP5 交付（§4.15a WP5 第 1 條）。(4)(5)(7) 缺少的 store facts 由 m5-contract-plus 交付，WP4 以 `facts::trial_job_usage_since_freeze` 讀凍結後試跑 job 用量。(6)(9) job suspect／claim blocked 的落地與新 `DoctorKind` 衍生、(8) launch 解析 IP（其後依第 8 條改存 0006 表）、(10) `--control-group DIR`／follow-up `--repo`／`THALA_OPS_LOG`、(11) `mod probe_wire;` 不屬 WP4 交付。`thala trial envelope status` 仍接受 `--control-group DIR`（與 report 同一目錄語意），正式監看改走第 10 條 #7 的 stdin 回報。
3. **2026-10-26，編排者（WP4 再審 #7）：Claude 週額度換算基準**。`TrialEnvelopeRecord` additive 凍結欄 `claude_kilo_tokens_per_basis_point: BTreeMap<AgentModel, u64>`（serde default、空時不序列化，既有凍結的 bytes 與 digest 不變；JSON 為依鍵排序的 `[AgentModel, u64]` 配對陣列，同一模型重複即解析失敗）。`WeeklyQuotaBasisPoints` 列：試跑自身 `job_usage` 以 pi `KiloTokens` 包絡同一計法逐 job 算千 token，與對照臂樣本按模型合計後，除以該模型凍結值向上取整，得週額度 basis point 用量；`trial_used_basis_points` 依 §4.8 欄位語意為此用量占包絡列上限的萬分比（§14.6 WP4-08）。列未指定 model 時逐模型以各自的值換算再加總，不借用其他模型的值。值由 T0 彩排推得：以 T0 期間 `rate_limit_event` 的 utilization 增量對照 T0 試跑 job 的 token 合計，取保守值（每 bp 的千 token 取觀測最小者），寫進凍結並隨 T1 前批次簽核（比照 m5-owner-61）。缺值或 0：J13 第 6 項 `FAIL envelope`（列未指定 model 時，路由 roster 的每個 claude 模型都須有非零值，估計取最小者）；執行期觀測 fail-closed（關 intake 與派工，即使尚無 job 亦然），不得當 0 或略過。`freeze install` 不檢查此值。帳號層級 `rate_limit_event` 仍只當硬停止訊號（第 4 條 #4）。
4. **2026-10-27，編排者（WP4 再審第 2 輪）**。#5 不成立：`claude_kilo_tokens_per_basis_point` 為第 3 條的編排者契約授權，不改。#1 授權 thala-store `write/m5.rs` additive 單一交易 `resume_suspension`（WP3 已結案，不另開包）：同一 IMMEDIATE 交易內拒絕 release 切換中，覆核呼叫端讀到的 facts 序號、active 凍結 digest 與唯一未結束 span（id 相符、恢復時刻不早於開始），再呼叫唯讀 `measure` 重算完整包絡——結果須逐列對應凍結的適用包絡列、時刻與條件一致，試跑累計不得低於該列凍結後的高水位，否則 `REFUSED`；通過後同交易在距上次觀測達 300 秒或任一列占比上升時寫觀測列、結束 span、更新閘門：重算後試跑自身仍達上限，或原暫停為 `envelope_trial_usage` 且無外部耗盡 → 續開 `envelope_trial_usage`；僅外部耗盡 → 續開 `external_exhaustion`，兩者皆維持 `IntakeClosed`／`Drain` 關閉；否則只解除 `trial_envelope` 來源的兩個閘門，其他來源閘門不動。任一步失敗（含程序中斷）保留原暫停，版本不符即拒絕。CLI `resume` 另要求 note 非空、恰一筆未結束暫停，空白 `--signoff` 存 NULL。#4 依 m5-owner-39：copilot 的 `weekly_quota_exhausted` 不觸發整體 `account_exhausted`，交由選模降級；只有凍結路由 roster 的全部 builder 候選同時耗盡才算整體耗盡，此時對應的包絡列標 `account_exhausted`、條件 `Suspended` 並開 `external_exhaustion`。builder 以 `route_roster` 判定（reviewer-only 的 sonnet 不算；`NoCopilot` 不含 copilot）；同一 builder 對到多列包絡時每列都須有耗盡訊號，沒有包絡列者須有自身帳號訊號，pi 依 profile 計量、缺列時不借用其他 profile 的訊號。耗盡訊號來源：pi 各 profile 的 API budget（可派剩餘為 0）、claude 最近一筆 Quota snapshot（週剩餘 0 或 5 小時耗盡）或其後終止 job 的 `weekly_quota_exhausted`、copilot 與 pi 最近一筆 job 的 `weekly_quota_exhausted`。#3 依 m5-owner-63 正式 tier 表（Tier1 claude haiku、copilot mai-code-1.1-flash；Tier2 pi gemini-4-argon；Tier3 claude sonnet 5.5 只當 reviewer）：`trial_preflight.rs::route_roster` 的 builder 為 haiku、argon（Full 另加 copilot），reviewer 為 argon、sonnet，供 J13 第 6、15 項、包絡歸屬與耗盡判定共用。
5. **2026-10-27，編排者（WP12 開工前）**。(5) WP12-11 待 WP4 合併後再派，見第 11 條。(1)～(4) 與第一波 WP12-1～9 不屬 WP4，見 §4.15a WP12。
6. **2026-10-27，編排者（WP4 第四次審查）**。#4 授權 additive `EnvelopeUsageView.model: Option<String>`（serde default）與 0006 `envelope_observations.model TEXT`（可空）：觀測依包絡列的 (harness, profile, model) 分列寫入，凍結後的歷史最大比例（高水位）也依此三鍵查詢，本 tick 占比不得低於同列高水位，不借用同 harness／profile 的其他 model 列；比照 `egress_samples.local_addr` 先例。#5 J13 在 J14 之前：preflight 不需 active 凍結即可讀驗凍結草稿 `docs/m5-exit/freeze.json`（載體依第 10 條 #2）。#2 所有用量讀取／驗證失敗一律 fail-closed：有 active 凍結（或凍結狀態本身讀不到）時，先以來源 `trial_envelope` 設 `IntakeClosed` 與 `Drain` 閘門，再回原錯誤，不寫低估的觀測列；涵蓋 job 用量不可觀測或無法歸屬包絡列、對照臂樣本不可觀測／無法唯一歸屬／目錄或 stdin 讀不到、換算基準缺漏、帳號訊號讀取失敗、對照臂回報逾期（第 17 條）與狀態讀寫失敗。`REFUSED` 類錯誤退出 3，其他 store 錯誤退出 4。
7. **2026-10-27，編排者（WP16 開工前 G7）：`thala submit` 的 M5 路徑**。G7 原把 `thala submit` 接到 `submit_claim_m5` 指派給 WP16（WP16-10 待 WP4 合併後派）；實際已由 WP4 依第 2 條 (1) 交付，WP16-10 是否仍有剩餘範圍由編排者另定。`Commands::Submit` 加 `--lane L` 與可重複的 `--spec-input B`，兩者與 `--smoke`、`--revise-spec`、`--revise-authorization` 互斥（clap 用法錯，退出 2）；spec input 須為合法 claim id 且不重複（否則用法錯，退出 2）；非 smoke 的新提交一律經 store `submit_claim_m5`，無凍結、無 lane、無 spec input 時行為同 M4；M5 規則拒絕（凍結 digest、lane、登記順序、spec input、凍結中 smoke）→ stderr 細節＋`REFUSED`（退出 3），不寫 claim。登記清單與裁決原文不同：不從 store facts 讀，而是在凍結有效、提交不帶 lane 且授權綁該凍結時讀 J14 凍結包 `/etc/thala/m5-exit/issues.json`，內容須等於凍結 `issue_registry_digest`，讀不到或不符時印警告並以空清單提交（store 只接受已有 `rc_defect_added` 事件的 issue；§14.6 WP4-02）。檔案授權見 §13.5 第 39 列。G1、G2、G4 不屬 WP4。
8. **2026-10-27，編排者（WP8 第四次審查）：與 WP4 的交界**。#7 `thala exec trial egress-verdict` 是 WP8 的入口（2026-10-26 WP8 再審 #2），與 WP4 的 `trial` 分派衝突在合併時機械解決（處置見第 19 條）。#8 撤掉 launch 解析 IP 的 daemon 專屬檔，改 0006 append-only 表 `egress_verdicts`、`egress_resolutions`（取代第 2 條 (8) 的檔案）。其餘子項（#1～#6、#9～#15：root daemon 端探針與摘要、doctor 推導、§14.6／§9.3 補正等）不屬 WP4，由 WP8／WP19 處理。此為 WP4 合併時的紀錄；現已合併 WP8，`TrialCommand::EgressVerdict` 轉交 `egress::run`（實作期修訂，見 §4.15a WP8）。
9. **2026-10-27，編排者（WP9 第七次審查）**。#5 中「凍結驗證拒絕 `max_consecutive_429`＝0」屬 WP4：`freeze install`（§5.1 第 3 點 (n)）與 J13 第 6 項以同一函式 `route_envelope_violation` 拒絕；daemon 端對齊 domain `throttle_condition` 的 `>=` 與 0＝永遠冷卻屬 WP9。#1～#4、#6、#7 不屬 WP4。
10. **2026-10-27，編排者（WP4 第五次審查）**。
    - #2：host 把凍結草稿內容放進 `HostFacts.freeze_draft`（host 讀 `docs/m5-exit/freeze.json`，symlink 不讀；讀得到但無法解析、不是物件或含憑證形狀時改送非物件標記，daemon 判 Invalid）。沒有 active 凍結時第 4、5、6、13、15、16 項（及第 10 項）以草稿判定，草稿缺漏或無效即 Fail；容器內不讀工作目錄相對路徑或 state_dir 的檔案。第 1、3 項只對 active 凍結比對（§5.2）。
    - #4：不改 0006。授權 store additive `start_suspension_if_none`：同一 IMMEDIATE 交易內確認有 active 凍結、沒有任何 cause 的未結束 span 後才插入 span，否則 `REFUSED` 不寫入；手動 suspend、包絡自動暫停與 provider 限流暫停（`harvest/throttle.rs::suspend_after_throttle`）都改用它，已有未結束 span 即視為已暫停、不另開。閘門不在此交易內處理（§14.6 WP4-06）。
    - #5：(a) shadow 路由鍵用 `JudgmentPoint` 序列化名（`agent_model_selection`、`sizing_and_usage_forecast`、`cost_control_option_evaluation`、`model_capability_evidence`），本基準由 host `thala_ctl_m5_check_judgment` 檢查。(c) 第 17 項的 DB 部分由 daemon 以 store facts 判定：最近 24 小時有 outcome＝answer 的呼叫、其 `proxy_event` 指向放行事件且上游位址在 host 回報清單內；同期無代理拒絕列；egress 樣本中 judgment UID（23013）沒有非 loopback 連線；host 只送原始事實。(b) endpoint strict check、兩個服務 UID、代理程序、上游位址與 `JudgmentProxyBypass` 的採集屬 WP14：WP4 只在 `HostFacts` 加 `judgment_endpoint_strict`、`judgment_uid_present`、`judgment_proxy_uid_present`、`judgment_proxy_running`、`judgment_upstream_addrs`，任一缺值或為 false → 第 17 項 Fail，不得 pass（§14.6 WP4-07）。(d) 照修。
    - #7：daemon tick 不計對照臂（`daemon_envelope_tick` 傳空樣本；容器看不到 host 的 m5-evidence，不新增掛載）。對照臂用量由 host `thala-ctl m5 watch` 每輪重讀 `docs/m5-exit/control-group/*.json`，以 JSON 陣列經 stdin 交 `thala trial envelope status --control-group-stdin`（讀不到或樣本壞時送 `null`，走驗證失敗路徑關閘）；`resume` 必須帶 `--control-group-stdin`，未帶即關閘並 `REFUSED`。凍結有效且最近一次成功回報超過 1200 秒（或從未回報）→ envelope 判讀取失敗、關閘。回報保存與時限計算見第 17、18 條；host 尚無把樣本經 stdin 交 resume 的入口（§14.6 WP4-03）。
    - #8：包絡參數合法性（含拒絕 `max_consecutive_429`＝0，呼應第 9 條）：`max_consecutive_429`、`suspend_basis_points`、`cooldown_secs` 須大於 0，`warn_basis_points` 須小於 `suspend_basis_points`，適用列（`NoCopilot` 略過 copilot 列）的 limit 須大於 0；`freeze install` 拒絕且不寫列，J13 第 6 項對 active 凍結與草稿皆 Fail（§5.1 第 3 點 (n)）。
    - #9：host 讀 RC image 既有 `org.opencontainers.image.revision` label（40 位 hex）作 source_tree，以 `BuildId::of_integration_tree` 同一算法推 build_id，不新增 label（§1.7 第 1 項）。
    - #11：copilot `Requests` 以凍結安裝後建立的 copilot job 數計（含已派出未收取、沒有 `job_usage` 者），每 job 以預留上限 1 request 計，與可行性閘同口徑（§9.6 第 2 點）。
    - #14：`thala-ctl m5 watch` 預設間隔改 600 秒，對齊 §9.8 每 10 分鐘。
    - #1、#3、#6、#10、#12、#13、#15 照修，本節不另立條文。另：core_loop `m5_trial_sampler_tick` 接線屬 WP8，不在 WP4（第 2 條 (3)）。
11. **2026-10-28，編排者：WP12-11 延後**。F-PRE6 規則部分要改的 `route_roster`／`trial_preflight.rs` 只在 WP4 分支，WP12 不含 WP12-11 的收尾、審查與合併；WP4 合併後在 feature 上另開小包做 WP12-11。WP4 builder 已確認其 roster 與 m5-owner-63 一致（第 4 條 #3），可能只剩 fixture 期望改寫。本基準 `route_roster` 與三個 `m5_pre6_*` fixture 已隨 WP4 合併，尚無 DifferentHarness 子例；WP12-11 完成前 F-PRE6 不視為已驗收（§12 F-PRE6 補充）。
12. **2026-10-28，編排者（WP12 第一次審查）**。#1 路由角色表與 F-PRE6 具名 fixture 即第 11 條延後的 WP12-11，WP12 合併時於合併訊息註明未含。#2～#9 不屬 WP4，見 §4.15a WP12。
13. **2026-10-28，編排者：偶發測試待修**。`tests/regression.rs::c3_1338_live_restart_always_has_exit`（斷言在 `tests/common/wp13.rs:354`）在 WP4、WP9、WP12 的驗收中都出現過偶發失敗；WP4 不在包內修、不改 M1～M4 期望，由 WP18 RC 前另包查明是測試時間相依還是持久化競態（同 §4.15a WP12 第 14 條）。
14. **2026-10-28，編排者（WP12 第二次審查）**。#1 即 WP12-11；§10.2 第 5 點暫定表與 m5-owner-63 衝突時以 m5-owner-63 為準，WP4 的 `route_roster` 已依 m5-owner-63（第 4 條 #3）。#2～#8 不屬 WP4。
15. **2026-10-28，編排者（WP11 接線子任務）**。缺口 3：harvest 不新增 copilot 用量解析；§9.6 copilot `Requests` 依第 10 條 #11 以 job 數計，pair-run 的 copilot 用量解析屬 WP4／SP3。本基準 `thala-ctl m5 pair-run` 仍回「尚未實作」（退出 2），pair-run 的用量解析尚未交付（§14.6 WP4-04）。缺口 1、2 不屬 WP4。
16. **2026-10-28，編排者（WP4 r54）**。#6a 嚴格歸屬不撤回：凍結後任一筆試跑 job 用量對不到任何包絡列（harness、api profile，列有 model 時含 model）→ `REFUSED` 並關閘，不靜默丟棄。#6b 包絡必須涵蓋路由 roster：roster（builder 與 reviewer）的每個模型須恰對到一列包絡，`model` 為空的列是該 harness 的共用列，同時有共用列與模型列即不唯一；缺列或不唯一 → `freeze install` `REFUSED`、J13 第 6 項 Fail（roster 比 `per_harness` 寬屬無效設定）。四個 `m5_trial_gate` fixture 改對齊包絡列（env2 改派 Pi；env6／env7 補 Claude 列），只調整由列數直接推得的斷言。`NoCopilot` 路由下若出現 copilot 試跑 job 用量，原以 `continue` 丟棄，改為 `REFUSED`＋關閘；`NoCopilot` 的 copilot 包絡列本身略過，limit 0 合法。lib `s17f_6_cleanup_existing_m3_ship_ref_after_upgrade_and_reject` 單獨重跑 2/2 通過，屬負載偶發，不修。
17. **2026-10-28，編排者（WP4 r57）：對照組回報時刻**。不改 DDL：對照組最近回報存於 `envelope_observations` 的保留列 `harness='control_group'`（profile／model 為 NULL、`account_exhausted`＝0；`trial_used_basis_points` 取各包絡列對照臂占比的最大值、condition 依同一門檻）。授權 store additive 唯讀 `facts::latest_control_group_report_unix`，只取 active 凍結 `installed_seq` 之後的保留列；凍結有效且回傳 None 或距今超過 1200 秒 → 關閘，daemon 自寫的觀測列不刷新此時刻。既有 `MAX(observed_unix)` 節流與依 harness 的高水位讀取排除保留列（store `load_envelope_observations` 尚未排除，§14.6 WP4-05）。`resume` 須在同次呼叫經 stdin 回報。
18. **2026-10-28，編排者（WP4 r58）**。授權 thala-store additive `write::record_control_group_report`（獨立 IMMEDIATE 交易，沿用既有序號配置與 `witness_bump`）。stdin 樣本先驗證（可觀測、唯一歸屬）再寫保留列，無效輸入不刷新回報時刻；`resume` 的 measure callback 維持唯讀，stdin 回報在 resume 交易之前另行提交，resume 失敗時回報列仍保留。
19. **2026-10-29，編排者（WP8×WP5 合併紀錄）**。(3) WP8 把 egress 掛在 `M5Command::Trial(StubArgs)` 的 rest（`egress::run`），WP4 已把 `Trial` 實作為 `trial::TrialArgs`；WP4／WP8 合併時須由 WP4 的 `trial` 分派把 egress 子命令轉交 `egress::run`，不得任一邊覆蓋。現已合併 WP8，typed trial 分派同時保留 WP4 與 WP8 命令（實作期修訂，見 §4.15a WP8）。(1)(2) 不屬 WP4。

20. **2026-10-29，編排者（WP8 隔離事故裁決）：隔離事故契約**。採隔離事故方案 ISO-1～7：以 additive `isolation_incidents`、`isolation_incident_resolutions`、`isolation_incident_cleanups` 記錄事故、處置與清理（實作期修訂，見 §4.15a WP8）；未啟動 job 的 UID 不得提前釋放；owner retry（新 attempt）與 withdraw 原子處理；加入 `BlockedReason::IsolationIncident` 與 `ClaimFacts` 事故事實，`job.isolation_suspect` 由歷史事故推導；root daemon 完成清理後才釋放 UID；doctor 與並行視窗依事故資料判定；容器 CLI 提供 `thala exec trial isolation resolve|list`；launch 型別化拒絕並在隔離模式中全域停派（含 gate job；一般資源池已滿不算事故）。這是 WP8／WP1／WP2／WP3 的追補契約，WP4 合併當時未含這些表、欄位或命令；現已由 WP8 合併落地，並以 `cause=isolation_incident` 接上 `suspension_spans`（不扣 adjusted 時間）（實作期修訂，見 §4.15a WP8）。WP19 前補 §4、§9.1、§9.3、§13.5、§14.6、§16（不宣稱 WP4 已交付）。
21. **2026-10-29，編排者（WP4 裁決）**。同一時間最多一筆未結束 suspension span；`harvest/throttle.rs::suspend_after_throttle` 呼叫 `start_suspension_if_none`，已有任何 cause 的未結束 span 即視為已暫停、不另開；原 span resume 後若仍冷卻，後續 tick 才可開新 span。授權的 throttle 呼叫點與測試依此更新，並補 external exhaustion／throttle／resume 端到端覆蓋，fixture `m5_env3_open_suspension_absorbs_provider_throttle_until_resume`。測試隔離修正只屬測試環境，不新增產品契約。
22. **2026-10-29 23:15，編排者（WP17 依賴裁決）**。`submit --lane`／`--spec-input` CLI 接線歸 WP4；`ClaimStatusView.lane` 採 `Option<String>`（lane id 全面為 String，沒有 `LaneId` 型別）。ci-test image 的 test-support 凍結產生器與 `host()` 未執行卻回 PASS 的修正歸 WP17；此處僅記責任，不表示後兩項屬 WP4。
23. **2026-10-30 01:35，編排者（WP4-L1）**。`ClaimStatusView.lane` 採 `Option<String>`。曾選用受管 repo `refs/heads/m5-evidence` 凍結 evidence 作登記清單並驗 `issue_registry_digest`，且要求 T0 前同步 repo；05:50 改裁使用唯讀 bind `/etc/thala/m5-exit/issues.json`，撤銷 repo 同步要求。`--smoke` 與 `--lane`／`--spec-input` 互斥，用法錯退出 2；submit 的 M5 `REFUSED` 和凍結期 `--smoke` 均退出 3。monitor wire 版本由 WP19 統一決定，不逐工作包升版。
24. **2026-10-30 02:30，編排者（WP4 裁決）**。HostFacts 只攜帶 `vertex_key_shape_ok` 布林事實，不傳 Vertex key 原值；throttle status 與 harvest 共用 `derive_throttle_state`；依 m5-owner-43 只登記 6 個 cohort issue，下限採凍結 `min_cohort_items + skip_cap`，preflight 核對 open `m5-cohort` 集合與登記集合完全相同，且登記不得含 `m5-control` issue；freeze install 要求最新 preflight 證據 ready、`evaluate_readiness(checks)` 一致並符合凍結 `rc_build_id`，install ops 列記錄該證據 digest。較早的 12 筆登記與傳送 Vertex key 原值文字不適用。
25. **2026-10-30 05:50，編排者（WP4-L1）**。J13/J14 證據載體採唯讀 bind `$THALA_HOST_ROOT/config/m5-exit/`→`/etc/thala/m5-exit/`；`ReadinessView.build_id: Option<BuildId>` 由 HostFacts 填入；最新 preflight 證據按檔名字典序選取。`OperatorActionRecord.preflight_digest` 只在值為 `Some` 時進入 hash payload。submit 登記清單最終改讀 `/etc/thala/m5-exit/issues.json`，撤銷「T0 前受管 repo 同步 m5-evidence」要求；T0 runbook 須要求 owner 將 freeze、price table、issues、signoffs 四檔與 preflight 副本放入 `$THALA_HOST_ROOT/config/m5-exit/`。容器無此載體時 install fail-closed；T0 必須設定 `THALA_HOST_ROOT`。授權 WP4 回寫 §5.2/J14、§5.1(e)、submit 路徑與相關型別欄位。
26. **2026-10-30 07:00，編排者（WP4-L1）**。(1) `THALA_TEST_M5_EXIT_DIR` 是僅 test-support 使用的凍結目錄替身，列入 §4.16 非型別名稱與 §13.5。(2) `preflight_digest` 由 freeze install 那筆 ops 記錄承載；report／exit-gate 不驗此 digest，且 `--file` 不在 `/etc/thala/` 下時 ops 列不帶 digest，接受為 low-backlog。(3) preflight 證據只綁 build id、未綁凍結 digest，是已知限制，列 low-backlog。(4) install 另核對 `ready` 與 `evaluate_readiness(checks)` 一致。(5) §12 fixture 清單涵蓋六 issue 登記、HostFacts Vertex bool、latest-ready-build preflight 及 install ops digest。`docs/m5-measurement-freeze.md` 與 J14 runbook 亦需同步；本回寫包僅更新 `docs/m5-spec.md`。

WP4 追補授權的已合併 store 簽章（透過 `write`／`facts` 匯出，不新增 pub 型別；`expected`＝呼叫端讀到的 active 凍結 digest、唯一未結束 span id 與 `sequence.facts` 目前值）：

```rust
// thala-store write/m5.rs
pub fn start_suspension_if_none(connection: &rusqlite::Connection, cause: SuspensionCauseKind,
    reason: &str, now_unix: u64) -> Result<String, StoreError>;
pub fn resume_suspension(connection: &rusqlite::Connection, expected: (&Digest, &str, Seq),
    note: &str, signoff: Option<&str>, now_unix: u64,
    measure: impl FnOnce(&rusqlite::Connection, &MeasurementFreezeRecord)
        -> Result<Vec<EnvelopeUsageView>, StoreError>) -> Result<(), StoreError>;
pub fn record_control_group_report(connection: &mut rusqlite::Connection, used_basis_points: u32,
    condition: EnvelopeCondition, observed_unix: u64) -> rusqlite::Result<()>;
// thala-store facts/m5.rs
pub fn latest_control_group_report_unix(connection: &Connection) -> rusqlite::Result<Option<u64>>;
```

#### WP8 實作期裁決（2026-10-22～11-03）

本節第 1～15 條為第 1 部分；第 16～29 條為第 2 部分（2026-10-29～11-03），接在第 15 條之後，不改寫前條。WP8 行為依已合併 `c9c226c`（本工作樹基準 `24856d4`）核對。日期與編排者／owner 標記保留，其他工作包的責任與待交付事項只在此記錄。後續裁決接續本節，不重複本批條目；歷史方案被取代時明示失效，不刪既有 owner 裁決編號。核對入口為 `uid_lease.rs`、`isolation_run.rs`、`trial_sampler.rs`、`harvest.rs`、`cli_m5/{egress,isolation,trial,trial_envelope}.rs`、store `write/m5.rs`／`facts/m5.rs`、0006 與 host `egress-capture.sh`。

1. **2026-10-22，編排者（WP1 契約與責任）**。F-RPT5、F-RPT11 歸 WP6；F-PAR5、F-PAR10 歸 WP3（ParallelWindowView 為 store 唯讀查詢）；F-CLK3／F-CLK4／F-CLK7 的 Timeout／Unmeasurable 推導半邊歸 WP6。SlotUsage 的 per-provider 欄位由 WP7 接線時 additive 補上；job.rs 容量委派由 WP7 擁有。`validate_submit_m5`／`child_spawn_evaluation`／`container_egress_verdict` 未承載的 smoke、lane、uid 判定，由 WP4／WP16／WP8 在 store／daemon 層補足。`pi_provider_flag`／`provider_env_allowed` 由 WP9 依 SP2 修改 agent.rs。接受 `outbound_payload_for` 的既定輸入形狀與 `normalize_provider_reply` 的暫行 schema，WP14／SP6 如需改變須回報。只列不符項的結果為空即一致；子授權 version 採現值＋1；WP16 取代 Producer::CreateChild 骨架；readiness 的 18 項缺任一即不就緒；F-JPV5 只含純函式半邊。當時 DoctorKind 增補實為 19 變體，工作包表的「13」是舊數字（後續 additive 仍依各包裁決）。本條為跨包分工紀錄，不擴張 WP8。
2. **2026-10-22，編排者（WP4／WP5／WP8 拆分契約）**。submit 的 `--lane` 與登記清單接線歸 WP4；preflight 的 host→容器介面採 stdin JSON。包絡觀測與 witness 掃描原規劃由 WP8 的 `m5_trial_sampler_tick` 接線，判定分別由 WP4／WP5 提供；合併實作中包絡經 sampler 接線，witness 仍由 WP5 的 Core tick 每 60 秒掃描，不在 sampler 重複執行。decision_clock.op_id→decisions.kind、凍結後 job 用量 facts 與 `EgressSampleRecord.uid` 由 WP1／WP3 追補契約包交付。suspect／blocked 落地與 DoctorKind 衍生原列 WP17 前收斂，隔離部分以第 15 條為準。launch 解析 IP 集合原准存 daemon 專屬檔，已由第 6 條改為 store。`--control-group DIR`、follow-up `--repo`、`THALA_OPS_LOG` 採用；additive `lib.rs` 的 `mod probe_wire;` 保留授權，但本基準未採用（既有 §14.6 WP5-04），不得宣稱已交付。
3. **2026-10-26，編排者（WP8 正式外連判定入口）**。§2.2 的 daemon 不可讀 host `audit/egress/*.jsonl` 與不新增掛載維持。host `thala-ctl m5 egress-verdict --session ID` 讀 JSONL，以 stdin 交容器 `thala exec trial egress-verdict`；CLI 讀 store launch 解析、egress_samples 與 judgment_proxy_events，呼叫 job／container verdict 並持久化判定，job `egress_suspect` 與 doctor UnexpectedEgress 從歷史事實推導。重跑未變的判定冪等；stdin 缺／空／壞或 DB 讀取失敗非 0、不得寫 Clean；合法空事件陣列照實記 NoHostEvidence。T2 由編排者定期及報表前執行，WP6 只讀持久結果，daemon tick 只取樣。
4. **2026-10-26，編排者（WP5 host ops 邊界；非 WP8）**。ops.jsonl 維持 host owner 可讀、0600，不掛 `/audit`；host thala-ctl 讀檔後經 stdin 交 unclassified／匯入命令，缺／空／壞輸入拒絕。原授權對 claim=None 的營運動作以可重複 `--claim` 綁定各個 occurred_unix 當下 active claim（含 cohort／lane）、註明 owner 指定來源，不得以 BreakGlass 替代；本基準 WP5 實作只接單一 `--claim`，既有 §4.15a WP5／§14.6 WP5-01 已記此差異，本條不覆寫為已支援多 claim。ops hash 依實際內容重算。
5. **2026-10-26，編排者（WP8 socket 歸因追補）**。0006 未發布，授權 additive `EgressSampleRecord.local_addr: Option<String>`（serde default、None 省略）與可空 `egress_samples.local_addr TEXT`，store 寫讀均保留、sampler 從 `/proc/net/*` local_address 填入；uid additive 先例維持。事件 container_addr 與樣本 local_addr 相符才可能唯一歸因，實作另核對協定、remote_addr、同 job 時窗與 ±2000 ms；缺欄、無 owner、歧義或無匹配樣本保守記給所有 active job（§4.8／§4.13／§9.3）。
6. **2026-10-27，編排者（WP8 root 探針、摘要、doctor 與 store 權威）**。UidSeparated 下 Core 非 root，AgentExited 探針與 worktree 摘要移由 root daemon 在程序樹結束、記 processes_cleared 前執行；授權 rediscover 與 monitor 結束記錄點 additive 接線並追認既有 rediscover 改動。實際合併把共用處理集中在 `uid_lease::recover_one`，由 daemon UID tick 執行。BeforeHarvest 摘要同樣由 root helper 寫 store，Core harvest 只讀、不遍歷 job HOME。補非 root Core＋root daemon fixture：需 root 的測試明示 ignore、顯式執行缺條件即 fail，另有經 harvest_job 的端到端反例。BeforeAgent 同 attempt 已有 clean 列即沿用；當時提出的既有 recovery 寫 Failed(Sandbox) 路徑，以第 15 條事故方案取代。doctor、store 權威與 DNS 同屬本則裁決：授權 bin/thala-daemon.rs additive 從 store 事實每輪推導 IsolationLeak、WorktreeChangedBeforeHarvest、UnexpectedEgress、ProbeResultRejected，移除 Core／CLI 對共用 daemon-doctor.json 的讀改寫；拒收／缺證據不得只留記憶體告警。追認 10-26 local_addr 與 egress-verdict 入口，trial 分派衝突採 typed tree 保留兩邊命令。撤銷 state/egress-verdicts 與 state/m5/egress-resolved 檔案，授權 append-only `egress_verdicts`／`egress_resolutions` 加 witness 與 mutation_audit；實作實名與欄位以 §4.8／§4.13 為準，判定由 CLI 寫、解析由 root daemon 寫，兩表已有 witness／append-only 守衛，但尚無各自 mutation_audit 觸發器（§14.6 WP8-02）。capture 只支援 IPv4 的偏差列 §14.6，目標可見 IPv6 時該 session fail-closed NoHostEvidence。DNS 特例：無 SNI、qname 命中任一 launch resolution 的 hosts 且距 recorded_unix ≤5 秒，歸 daemon、不歸 job、不算 Violation；其餘寧誤報，TLS 不因同名而豁免。
7. **2026-10-27，編排者（WP14 開工契約；非 WP8，列 WP19 對齊）**。需 root 的 shadow worker、judgment 代理與 JEV 金鑰物化全置 root daemon 主迴圈，授權 additive 執行緒／子程序啟停；Core lifecycle 與 m5_shadow_after_dispatch 維持空函式。取消 Core→worker 記憶體佇列：worker 由 store facts 推導 selection／cost control 的 selection trace、sizing 的提交與 job terminal、capability 的 review_quality，以 `(point, claim, job/attempt, revision)` 冪等寫輸入；Core shadow 交易為 0，inputs_dropped 恆 0、audit 標 derive，pending_by_deferral 從有輸入無收斂結果的 store 列分組，缺 facts 記 unavailable／missing_results。provider cap 字串 `unlimited` 在反序列化前映成 Some(u64::MAX)，預設 cap 0 不啟用。原生回覆先轉 JudgmentReply（qualification 用 provider 宣告值）再 normalize，後者只驗形狀，列已知偏差；Choice→id 字串、Score→最高機率等級整數、Noul→p≥0.5 布林，actual 同形狀、JSON 全等算一致，原始機率保留。授權 DaemonConfig.price_table_path: Option<PathBuf>（None 預設），與 active 凍結 digest 不符或無表則 ModelNotPriced、不連網；jev／jev-latest 價格 input 42000 micros/Mtok、output 0。judgment／proxy UID 23013／23014 用 pub(crate) 常數並核對 uids.env；新增 hardening.rs，unsafe 限檔內且逐處 SAFETY（setrlimit／prctl／金鑰 write_volatile 歸零）。outbound_secret_scan 可加 pub(crate) SecretScanContext，偏差列 WP19。WP18 RC 實測 `/proc/net/tcp` 對 23014 可讀、prod curl --version、CONNECT http_connect=200，失敗不得放寬。WP14 依賴 WP8，config／cred_grant／sync-creds／default config 子任務另依賴 WP9／WP11。owner T1 前簽核金鑰單檔 `$THALA_CREDENTIAL_SOURCE/jev/key`（替代 `.jev/key`），builder 只用 fake key；本基準不據此宣稱 WP14 已交付。
8. **2026-10-27，編排者（WP6 開工契約；非 WP8，列 WP19 對齊）**。report `--price-table FILE` 在 cohort 選用、未給所有 job unpriced／成本不可判，不當 0；finalize 固定讀 `<out>/price-table.json` 並核 digest。host ops 經 stdin，授權 `--ops-stdin`，未給或壞輸入 OperatorAuditVerdict 非 Clean。StatSummaryView JSON 保留 p90，Markdown 不輸出 p90／median；授權 ControlSampleRecord.control_issue: Option<u64>（serde default），不解析 notes 首行，pair 仍為 Thala 臂 CohortItemKey。M5 regression_window_secs=0 時非 Open item regression_found=Some(false)，無資料源的已揭露回歸由 WP19 文字揭露。X7 配對數用 freeze.min_cohort_items，不加欄。授權 store 唯讀 build/promote/runtime/generation 時刻查詢並附測試，report 不自寫 SQL。bypass fetch 只由 host 用 owner 既有 git／gh 認證抓 refs/thala/audit/<seq>，容器 report 不連網／不讀 token。授權 owner_git_identities: Vec<String>（預設空），空清單時作者驗證失敗、finalize (o) 阻擋／cohort 列 pending_batch，由 owner T1 填寫；WP17 rc-subset 格式為 `<out>/rc-subset/<build>.json` 的 `{build, passed}`。`claude:claude-sonnet-5-5` 只當 reviewer，只要派工也須 F-ISO8／F-EGR9；RouteVersionKind 過期註解可修正。授權隱藏 `thala exec m5 parse-usage --harness H`（raw stdin→token JSON stdout），pair-run 共用解析，§4.14 偏差待 WP19。本條為責任紀錄。
9. **2026-10-27，編排者（WP4 preflight／包絡交界；非 WP8 的原文不再改寫）**。拒絕 max_consecutive_429=0；HostFacts 傳凍結草稿內容，無 active 凍結時第 4／5／6／13／15／16 項用草稿、不讀 cwd 相對路徑。授權 store `start_suspension_if_none` 同一 IMMEDIATE 交易檢查無 open span、關閘並插 span，不改 0006。路由鍵用 JudgmentPoint 序列化名，第 17 項 DB 事實由 daemon 推導；endpoint strict check／UID／代理／上游／JudgmentProxyBypass 由 WP14 交付，WP4 先加 HostFacts 欄，缺值 Fail。daemon 不讀 host m5-evidence、不計對照臂；host watch 每 600 秒以 stdin 交 envelope（`--control-group-stdin`），resume 同樣必帶，active 凍結且最後回報逾 1200 秒即關閘。build_id 讀既有 revision label，不加 label。Core sampler 接線歸 WP8，合併實況見第 2 條；其餘已記 §4.15a WP4。
10. **2026-10-28，編排者（WP8 並行憑證 fixture）**。WP11 合併後 Copilot 出貨表 credential_files 為 `copilot/token`；WP8 m5_isolation_parallel 不得另造 `.copilot/credentials.json` 的憑證表，fixture 以出貨表與 CREDS[2]=`copilot/token` 驗證 F-PAR9。
11. **2026-10-29，編排者（WP8×WP5 合併）**。WorktreeChanged 的 `detection_key_for` 採三參數，epoch 傳 0（此鍵不含 epoch）；uid_leases witness mismatch 必須依來源修正產品漏 bump 或測試直改，不放寬 witness。WP4 typed TrialArgs 必須同時轉交 egress::run，不得覆蓋任何一邊命令；合併後 EgressVerdict／Isolation 與 WP4 命令均由同一 TrialCommand 分派。
12. **2026-10-29，編排者（WP8 harvest／gate／持久化）**。每次 harvest 帶新 request_seq，root daemon 逐請求重算 BeforeHarvest；失敗持久化並拒收，不能沿用前次成功摘要。local gate launch 寫空白名單解析，時窗有外連 Violation、無則 Clean。拒收／失敗寫 store，Missing 依程序樹結束或終態推導，Core／CLI 不讀改寫共用 doctor JSON；0006 additive 授權沿用。當時重申 recovery Failed(Sandbox) 的方案已由第 15 條定案取代，不作現行未啟動事故契約。
13. **2026-10-29，編排者（未啟動事故歷史方案一，已撤銷）**。曾授權 store `fail_unlaunched_job`（Ready→terminal＋Failed(Sandbox)、Release 預留、清 pending／UID lease，runtime 保持 NULL），不偽造 envelope、isolation_suspect 不加欄；本方案由第 15 條明確作廢，現行程式無此 API，不寫入有效契約。
14. **2026-10-29，編排者（未啟動事故歷史方案二，已撤銷）**。曾授權 domain `accept_job_result` 對 envelope=None＋空 runtime id＋Failed(Sandbox) 排除 RuntimeInstance mismatch，JobResultBinding 不改、另補四測試；本方案由第 15 條作廢，現行 M1／M2 runtime 綁定不放寬，不把當時要求的四測試列為現行驗收。
15. **2026-10-29，編排者（ISO-1～7 定案）**。撤銷第 13／14 條，改以事故、裁決、清理分表：實名為 isolation_incidents／isolation_incident_resolutions／isolation_incident_cleanups（非早期簡稱 isolation_resolutions／isolation_cleanups），0006 additive；事故未有 cleanup 證據不准釋放未啟動 UID，owner retry／withdraw 同交易，BlockedReason::IsolationIncident＋ClaimFacts 事實阻擋 claim，isolation_suspect 從歷史推導；root daemon 清理成功才釋放、doctor／並行視窗讀事故；CLI isolation resolve／list，隔離模式 launch 型別化拒絕與全域停派含 gate，一般池滿不是事故。與 WP4 合併後 T2 暫停接 suspension_spans、cause isolation_incident，不扣 adjusted 時間。有效行為見 §4.3a／§4.8／§4.13／§9.1／§9.3／§9.6／§13.5／§14.6。本批裁決到此；後續子任務在本節接續。
16. **2026-10-29，編排者（WP8 ISO-2 裁量追認）**。resolve、cleanup、withdraw 的五項裁量，追認 (1)(3)(4)(5)，(2) 不採。(1) `resolve_isolation_incident` 增加 `retention_secs`：store 沒有 daemon 設定，語意同 `cancel_claim`；CLI `isolation resolve` 傳 `DaemonConfig.retention_secs`。函式先算出候選 `retain_until`，只有開放 claim 的 withdraw 真正使用。已結案 claim 的 withdraw 只寫裁決、不結案；已結案 claim 的 retry 在寫入前拒絕。開放 claim 的 retry：仍為 Ready 則同交易 supersede，已啟動則只寫裁決。(3) `record_isolation_cleanup` 釋放 UID 僅當該 attempt 的 `jobs.state` 為 ready、`launch_pending_seq` 為空，且已不是 current 或 claim 已結案；已啟動 attempt 不由此釋放，走程序回收。(4) withdraw 以私有 `withdraw_isolation_claim_tx` 複製 cancel 語意（`DecisionKind::Reject`、origin `main_agent_cli`、decision id 以 `cancel-` 起頭，再 `close_claim_tx`），不從 `cancel_claim` 抽出共用 helper；不規定行數。(5) 理由字面為 `隔離事故 {incident} 撤回：{note}`。(2) 曾提議已啟動 attempt（agent_exited／before_harvest）的 retry 只寫裁決並沿收取路徑收尾、到此不再產生新 attempt；2026-10-30 不採。現行仍是 resolve 不插入新 attempt 列，同 stage 新 attempt 由 Core 依 `isolation_retried_attempts` 推導（第 19、23 條，§9.1 第 6 點）。
17. **2026-10-29，編排者（WP17 停工與分段；非 WP8，只記錄）**。WP17 剩餘工作分兩段：A 為 WP17-15～20、22、23（不依賴 WP8）先派；B 為 WP17-13、14、21、24、實機清單、接線與整包收尾，待 WP8 合併後再派。准許 B 段派工時改 WP8 測試 `m5_aud11_uid_probe_requires_root_before_opening_store_and_gc_stays_stub` 的 gc 半邊為非 root 即退出 3，uid-probe 半邊不動。本基準該測試仍是非 root uid-probe → `CliError::Rejected`、root 無 store → `CliError::Store`、`GcReadback` → `CliError::Input`（NOT_IMPLEMENTED）；不得宣稱 WP17 已改。本條不改 WP17 條文。
18. **2026-10-29，編排者（WP17 另停與 WP4 缺口；非 WP8，只記錄）**。WP17 A 段整段等 WP4 合併。`submit --lane`／`--spec-input` 的 CLI 接線是 WP4 交付缺口（2026-10-22 歸 WP4），另立 WP4-L1，不歸 WP8。狀態檢視的 lane 採可空欄：裁決用語為 `Option<LaneId>`，已合併程式是 `ClaimStatusView.lane: Option<String>`（serde default，None 省略；repo 無 `LaneId` 型別），以程式為準。§13.5 第 42 列已記 WP4-L1，本條不改 WP4 條文。ci-test image 內的 test-support 凍結產生器歸 WP17-15。`host()` 未執行即 PASS 的缺口另立即處理（WP17-11b）。以上均不在本文件包實作。
19. **2026-10-30，編排者（WP8 全審必修）**。高：`AgentExited` 非 Clean 必須寫隔離事故。探針失敗不寫 probe 列，改記 phase `agent_exited`、kind `probe_rejected`（schema 外）或 `probe_error`（其餘失敗）；探針列已寫且判定為 Leak／Residue／Missing／Diverged 時依判定記 `agent_exited` 事故。寫入在標 `processes_cleared` 之前（`uid_lease::recover_one`）；事故寫入失敗回錯，呼叫者不標清除，下一個 tick 重試。中：(2) root fixture 建庫必敗已修，F-PAR9、F-ISO2、F-ISO3 與 F-PAR2 的環境及替代證據依當時修正保留，本文件包不改測試。(3) 審查用語「live 只輸出 NEW」不採用。capture 以 `conntrack -E -e NEW,DESTROY` 收集兩種事件；解碼時，擷取期間已見同 `(proto, container_addr, remote_addr)` NEW 的 DESTROY 丟棄，未見 NEW 的 DESTROY 保留為首次可見證據。契約維持 §9.3 第 9 點。(4) 不採第 16 條裁量 (2)；resolve 本身仍不插入 attempt 列，新 attempt 的產生方式見第 23 條。(5) 未啟動清理失敗不得由清理路徑覆寫 doctor：該路徑回傳 `DoctorKind::UidLeaseHeld`、不寫 `daemon-doctor.json`（`m5_iso4_unlaunched_cleanup_returns_holds_without_writing_doctor`）。這些條目經 `uid_lease::tick` 回主迴圈，與 `isolation_run::store_derived_doctor_entries` 的 IsolationLeak／WorktreeChangedBeforeHarvest／UnexpectedEgress／ProbeResultRejected 一併整檔寫入。已啟動回收的 `record_lease_held` 仍會附加共用 JSON，且不在 tick 回傳值內；隨後整檔覆寫若未含同一條目即不再保留。不得宣稱所有 UID hold 都由 store 推導，也不得宣稱共用 JSON 永不寫入。低優先 15 項入既有 low backlog，本節不列舉、不另開契約。
20. **2026-10-30，編排者（WP8 無 checkout baseline 的 worktree 探針）**。一般 builder 的 worktree job 常無 `checkout_baseline_digest`；若因此一律 `probe_error` 拒 launch，與隔離契約不符。採由 `isolation_run` 推導預期名稱，不改 worktree 結帳，也不放寬隔離判定。有 worktree 時預期名稱固定含 `.git`：有 baseline 摘要則讀該 job runtime 的 `baseline.json`，摘要必須相符，再取各路徑第一段；沒有 baseline 則必須有 `launch_commit`，以唯讀 `git ls-tree -r --name-only -z`（`--no-replace-objects`，不讀 agent 可改的 index）取追蹤路徑第一段。缺 `launch_commit`、git 打不開或 ls-tree 失敗 → 拒絕探針、不寫 probe 列。樹外未追蹤名稱仍算殘留。守護為 `m5_iso_baseline_free_worktree_uses_launch_commit_tree`、`m5_iso_baseline_free_worktree_residue_is_outside_launch_commit_tree`、`m5_iso_baseline_free_worktree_git_read_failure_is_probe_error`。當時報告分支上的 fixture 修正以 salvage 取回；本文件包不改測試（§9.1 第 2 點）。
21. **2026-10-30，編排者（WP8 與 WP4 合併後的整合）**。合併當下 trial 分派暫沿 WP4 參數樹並保留 WP8 的 M5 root 分派，`trial_sampler.rs`／`trial.rs` 取聯集（`observe_envelope_tick` 放在測試模組之前）。測試機械補 `EgressSampleRecord.local_addr = None` 與 `claude_kilo_tokens_per_basis_point = Default`，不斷言。其後排定的整合現已交付：egress-verdict 與 isolation 進入同一 trial 樹、隔離停派接到 `suspension_spans`、`sampler_tick` 呼叫 `observe_envelope_tick`（§4.14、§9.6 第 4 點 (e)、第 11 條）。本條不重述第 11 條的分派契約。
22. **2026-11-02，編排者（WP8 隔離暫停 cause）**。停派需要 `isolation_incident` 契約：`SuspensionCauseKind::IsolationIncident` 與 0006 cause CHECK 的該值均為 additive；WP8 以 WP1／WP2 追補身分實作（ISO-1 改 0006 已有先例）。計時不變：§9.6 第 5 點只扣 `envelope_trial_usage`，isolation_incident span 只記錄區間。開關維持至多一筆未結束 span。交付切成契約（變體與 CHECK）、CLI 與 sampler、停派 span 三段，本基準均已落地。本回寫對齊 §4.8、§4.13、§9.1 第 6 點、§9.6 與既有 §14.6，不另宣告公開型別、不新增 migration。
23. **2026-11-02，編排者（WP8 retry 事實與檢查順序）**。契約變體先落地而 0006 CHECK 尚未寫入時，閘門失敗主因是 egress CLI 尚未接線；順序改為 CLI 與 sampler 先於 CHECK 續作。現行 0006 已含 `isolation_incident`（第 22、24 條）。「retry 不產生新 attempt」的契約是保留完整結果，並以 `ClaimFacts.isolation_retried_attempts`（`BTreeSet<JobRef>`，serde default，空集合省略）傳遞已 retry 的 attempt。store 以本 claim 連接 `isolation_incidents` 與 `resolution = 'retry'` 的列，DISTINCT 後載入；withdraw 與未裁決不列。既有 `latest_stage_failure` 選出的失敗若為 `FailureClass::Sandbox` 且該 attempt 在此集合內，`stage_failure_recovery` 改走 `Recovery::Retry`，否則沿用該類別既有 recovery。resolve 交易只 supersede 仍為 Ready 的 attempt；已啟動者只寫裁決並走既有收取，不在 resolve 插入新 attempt 列。事實與 loader、next_step、端到端三塊均已落地（§4.3a、§9.1 第 6 點）。
24. **2026-11-02，編排者（WP8 整合後的測試預期與 0006 原地修改）**。`m5_ctl_egress_capture_forwards_without_credentials` 在整合前期望 stub 退出 2；整合後實作退出 0 且 stdout 含 `session=`。准許把該 WP4 測試預期改成與實作一致，本文件包不改測試。既有 schema 6 的開發庫：依 m2-adv-25 的未出貨 migration 可原地改先例，0006 尚未出貨，cause CHECK 可原地加入 `isolation_incident`，不新增 migration，既有開發 DB 重建。0006 隨 M5 出貨後即凍結。不得把 mutation_audit 說成已涵蓋 `egress_resolutions`／`egress_verdicts`（§14.6 WP8-02）。
25. **2026-11-03，編排者（WP8 機械補欄通則）**。新增 pub 欄位時，testkit、測試與 fixture 的全部建構點只機械補該欄位或 `..` 預設，一律准許，不得藉此改既有斷言。本通則補進 §13.5 的 m5-owner-18，不擴張該表的檔案清單，也不授權規格外的新 pub 型別。
26. **2026-11-03，編排者（WP6 停工與定稿寫入更正；非 WP8，只記錄）**。WP6 在 WP8 未合併時停工為正確。計畫把定稿鎖寫成寫入 store 是計畫錯誤；依 §4.14／§7.2，`thala report --finalize` 只寫證據目錄，store 維持唯讀。等待期間的審查與其餘 WP6 子項不在本文件包改寫 WP6 條文。
27. **2026-11-03，編排者（審查鏈配額；非 WP8，只記錄）**。兩次付費審查無結論：上游每分鐘配額耗盡（429 Resource exhausted）與擷取失敗，不是抵免額用盡。遇此配額時審查鏈寫 30 分鐘冷卻並自動跳過；本 repo 未核對該冷卻檔，不宣稱路徑。WP17 A 段全審可合併，low 6 入 backlog；B 段待 WP8 合併後再派。不在本條擴張產品契約。
28. **2026-11-03，編排者（WP8 isolation_incident 不關包絡閘、resume 不得結束該 span）**。單獨的 isolation_incident open span 不得使 `trial_envelope` 關閘永不解除，也不得讓 resume 結束它。包絡觀測在決定是否維持 IntakeClosed／Drain 時排除 `SuspensionCauseKind::IsolationIncident`；尚有其他 cause 的 open span 時閘門照舊。CLI `trial envelope resume` 見該 cause 即 stderr `REFUSED：isolation_incident 暫停只能透過 trial isolation resolve 結束`（退出 3），不讀對照臂、不呼叫 store resume。store `resume_suspension` 在跑用量覆核前拒絕，訊息含「隔離事故必須經 isolation resolve 裁決」，不改 span、閘門、觀測或 facts。該 span 只由 `uid_lease` 同步：無 active 凍結則不開；有未裁決事故且沒有其他 open span 才開（理由「存在尚未裁決的隔離事故」）；已有其他 cause 則吸收、不開第二筆；未裁決清空後只結束 isolation cause 的 open span（理由「所有隔離事故均已裁決」）。`start_suspension_if_none` 仍拒絕任何既有 open span。adjusted 時間仍只扣 `envelope_trial_usage`（§9.6 第 4 點 (f)、第 5 點）。
29. **2026-11-03，編排者（WP8 AgentExited retry 的 fixture 同形收取）**。`m5_iso12_frozen_agent_exited_retry_recovers_after_sampler` 在非 root 下穩定失敗，BeforeAgent 變體通過。根因是 fixture 沒有模擬 Core 的 harvest 交易，舊 UID 一直被持有；產品無此缺陷。fixture 改以與 production 同形的 `harvest_job_result`（`JobOutcome::Failed(Sandbox)`、`ResultAcceptance::Applied`）收取，其後的 UID tick 才釋放。spawn、乾淨探針、harvest 與清理前 UID 仍持有、resume 被拒等斷言保留，不得放寬。store／CLI 的 resume 拒絕與 span 開關另由 §12 所列 `m5_iso12_*` 守護。本文件包不改測試。

#### WP6 實作期裁決（WP1 跨包責任追認與已合併行為）

1. **2026-10-22，編排者（WP1 r1）：報表責任**。F-RPT5／F-RPT11 歸 WP6；F-CLK3／F-CLK4／F-CLK7 的 `Timeout`／`Unmeasurable` 推導亦歸 WP6。相關報表測試為 `x2_zero_intervention_pct_denominator_is_all_items` 與 `x2_zero_intervention_numerator_merged_only`；時間結果依 `raw_wall_secs` 與時間戳是否缺失推導。
2. **2026-10-22，編排者（WP1 r1）：並行視窗責任**。F-PAR5／F-PAR10 歸 WP3；`ParallelWindowView` 為 store 唯讀查詢責任。
3. **2026-10-22，編排者（WP1 r1）：容量責任**。`SlotUsage` 的 per-provider additive 欄位由 WP7 接線時補上；`job.rs` 的容量委派亦歸 WP7。
4. **2026-10-22，編排者（WP1 r1）：純函式未涵蓋事實的補足責任**。`validate_submit_m5`、`child_spawn_evaluation`、`container_egress_verdict` 未承載的 smoke、lane、uid 判定，分別由 WP4、WP16、WP8 在 store／daemon 層補足。
5. **2026-10-22，編排者（WP1 r1）：pi provider 設定責任**。`pi_provider_flag`／`provider_env_allowed` 歸 WP9，依 SP2 處理，程式位置為 `agent.rs`。
6. **2026-10-22，編排者（WP1 r1）：provider payload 暫行契約**。接受 `outbound_payload_for` 的既定輸入形狀與 `normalize_provider_reply` 的暫行 schema；WP14／SP6 如需改變須回報，不由本裁決擴張 schema。
7. **2026-10-22，編排者（WP1 r1）：差異回報解讀**。只列不符項；結果為空即表示一致。
8. **2026-10-22，編排者（WP1 r1）：子授權版本解讀**。子授權 version 採現值＋1。
9. **2026-10-22，編排者（WP1 r1）：子 claim 骨架責任**。`Producer::CreateChild` 骨架由 WP16 取代。
10. **2026-10-22，編排者（WP1 r1）：readiness 解讀**。18 項缺任一即不就緒；`evaluate_readiness` 要求每項均出現且沒有 Fail。
11. **2026-10-22，編排者（WP1 r1）：F-JPV5 範圍**。F-JPV5 僅含純函式半邊；provider 端契約與測試不據此視為已交付。
12. **2026-10-22，編排者（WP1 r1）：DoctorKind 數量更正**。當時 M5 的 `DoctorKind` 實為 19 個變體；工作包表所列 13 是舊數字。
13. **2026-10-26，編排者：WP8 host egress-verdict 的 WP6 消費邊界**。依 §4.15a WP8 第 3 條，host 正式入口為 `thala-ctl m5 egress-verdict --session ID`；host 讀取紀錄後以 stdin 交容器 `thala exec trial egress-verdict`。daemon 不讀 host audit、不新增掛載。stdin 缺少、為空或格式錯誤，以及 DB 讀取失敗，均須非零退出且不得寫 `Clean`；合法空事件陣列記為 `NoHostEvidence`。判定持久化至 store，相同判定重跑冪等；`egress_suspect` 與 doctor 從歷史事實推導。T2 由編排者定期及報表前執行；WP6 只讀持久結果，daemon tick 只取樣。
14. **2026-10-27～28，編排者：WP15 throttle 與回應欄位裁決**。日期保留來源範圍，不將個別子項另配日期或 owner 編號。`record_forge_response` 成功後，應 best-effort 記錄 provider throttle；throttle 記錄失敗仍續行，不得使已記錄的 forge 回應流程失敗。回應記錄與 throttle 記錄是兩筆交易，兩者之間存在程序崩潰缺口。以固定基準 `247f3c4` 核對，`service_request_inner` 的正式 forge 路徑在 `record_forge_response` 後直接返回，未接 throttle 記錄；此裁決在該路徑尚未落地，仍待交付，屬程式差異，不在本條宣稱已完成或指定未提供的實作方法。403 的既有 M4 語意保留：`parse_gh_response` 仍將 `retry_after_secs` 與 `reset_unix` 一併放入 `Forbidden`，不以本次裁決覆蓋。`rate_limited`／`issue` 為 additive 欄位裁決；既有 struct literal 只機械補欄或使用 `..` 預設，不改既有斷言。此授權不等於欄位已落地：固定基準的 `ForgeFetchRecord` 仍只有 `response`／`etag`／`body`，相關欄位仍待交付，屬程式差異。
15. **2026-10-27～28，編排者（WP15 第二至第四次裁決：責任與延期）**。WP15-12～14 等尚依賴 WP5／WP6 的責任項，須待相應工作包交付，不提前標示 WP15 完成。真 token 驗收 runner 歸 WP17；本文件包不代跑，亦不因其他驗收或審查狀態宣稱已完成。F-GHR4 的條件式 304 驗收使用 `pr:<repo>#<n>` key，不以 `provider:github` 取代 PR 物件路徑。非法 key 仍受既有請求預扣與退避限制：呼叫外部 port 前先預扣，遇退避／額度拒絕時請求維持 pending；本條不補造原裁決未指定的非法 key 驗證時機或其他細節。D-23、304 是否計入 rate limit、secondary limit 行為、forge 名稱，以及 §16 的回寫責任歸 WP19；本條只記錄責任，不添加其尚未提供的結論。來源裁決僅記「照修」者，保留其處置狀態，不推測修法或宣稱已修。前項已記錄的 throttle 接線缺口、403 語意及 `ForgeFetchRecord` 欄位狀態不在本條重複。程式核對：基準 `247f3c4` 的 `endpoint_for` 接受 `pr:` 並生成 pulls endpoint；`service_pending_with_clock` 在呼叫 port 前預扣，並於退避或額度拒絕時保留 pending；既有預扣／退避守護為 `x8_request_is_reserved_before_the_port_is_called`、`x8_backoff_preserves_the_pending_request_without_a_second_spawn`。本項記錄責任與已知行為，不表示真 token 驗收已執行。
16. **2026-11-03，編排者（審查鏈配額事件；依 WP8 第 27 條）**。兩次付費審查無結論，原因為上游每分鐘配額耗盡（429 Resource exhausted）及擷取失敗，並非抵免額用盡；遇此配額時審查鏈記 30 分鐘冷卻並自動跳過，但本 repo 未核對冷卻檔，不宣稱其路徑。當時 WP17 A 段為「全審可合併」、low 6 入 backlog；B 段待 WP8 合併後再派。此條只記審查流程狀態，不表示 WP6 功能通過、WP17 已完成，亦不把「可合併」改述為「已完成」。
17. **2026-11-03，編排者（WP6 報表型別、作廢凍結、build 分組與統計；承接 2026-10-22／10-27／10-29 裁決）**。`StatSummaryView` 的 JSON 保留 `p90`；`report.md` 不輸出 `p90`／`median`，只呈現平均與最差一筆。`regression_window_secs=0` 時，僅將非 `Open` 且 `regression_found` 原為 `None` 的 item 設為 `Some(false)`，原有 `Some(true)`／`Some(false)` 不覆寫；不新增回歸輸入來源，已揭露回歸的限制由 WP19 出關報告文字說明。新增對齊既有程式的 `SupersededCohortView { freeze, superseded_seq, reason, items }` 描述，`CohortReportView.superseded_cohorts` 使用 serde default；作廢 item 分列，不併入現行 `items` 或統計。build 分組以 facts 查詢取得的根 claim `created_seq`（排除 spawned child）與 healthy promotion `updated_seq` 構成的全域序號區間判定，禁止依時間戳猜分組；RC 顯示凍結 `installed_unix`，promotion 顯示 `release_requests.processed_unix`，缺可連結記錄時填 0 並顯示「未知」，不阻擋。report assembly 只用既有唯讀 facts API，不自寫 SQL。F-RPT5 分母為全部 item；F-RPT11 分子僅為 `Merged` 且零計入介入的 item，兩者保留 WP1 純函式與 WP6 報表組裝的責任區分（實作期修訂，見 §4.5、§7.1～§7.3、§13.5）。
18. **2026-10-27～11-03，編排者（WP6 價格表、對照配對、用量與 X7 成本回寫）**。`--cohort` 的 `--price-table FILE` 為可選：未給仍載入對照樣本，但成本為 unpriced、成本面不可判且不得當 0；顯式價格表無效或 digest 不符則嚴格拒絕。`--finalize` 固定讀 `<out>/price-table.json` 核凍結 digest；對照資料載入失敗轉定稿鎖 (u) 阻擋，不作空資料通過。`ControlSampleRecord` additive `#[serde(default)] control_issue: Option<u64>`；`pair` 仍是 Thala 臂 `CohortItemKey`，配對 issue 不從 `notes` 推測，保留 m5-owner-42／43／44／46 的配對選樣與量測裁決。X7 配對數門檻讀 `freeze.min_cohort_items`（現值 5）；成本比與 judgment 成本比寫入 JSON／Markdown，普通成本比不含 judgment，附加比值包含；`judgment_provider_cost_micros` 是 provider 呼叫成本實際合計（Markdown 目前僅在非零時顯示）。報表用量的 Unobservable 路徑依 `DaemonConfig.api_profiles` 與 `api_profile_for_model` 唯一選 profile，採 `reserve_units_per_job` 並輸出採用值；無唯一 profile 時仍 unpriced。包絡共池另以配對 Thala issue 的持久預留上限計量（`trial_envelope.rs::paired_reserve_units`），與報表 profile reserve 不是同一算法；Claude 包絡換算沿用 WP4，不能直接套到 report `normalized_cost`。經授權的隱藏 `thala exec m5 parse-usage --harness H` 在本基準沒有 CLI 分派，尚未交付；目前 `parse_harness_usage` 僅解析 Claude stream-json，其餘 harness 回 `None`。raw digest 必須吻合；無 parser 時只有 `Unobservable` 可接受，不推測事件 schema。對應已合併 fixture：`x7_control_sample_without_price_table_remains_loaded_and_unpriced`、`x7_control_sample_unobservable_reserve_cost_and_output`、`x7_control_usage_from_harness_event_file_with_digest_and_upper_bound`、`m5_report_x7_cost_ratios_match_markdown_and_include_judgment_cost`、`m5_report_finalize_loads_control_group_snapshot_for_lock_u`；WP4 的正式 pair-run 仍未實作，本條不宣稱其已交付。
19. **2026-11-03，編排者（WP6 ops 稽核與報表權威邊界；實作期修訂）**。host `thala-ctl` 從 ops.jsonl 讀取並以 stdin 轉交 `report --ops-stdin`，`ops-log.sh` selector 覆蓋 `report --cohort` 與 `report --finalize`；report 全檔驗 hash chain，未提供、空或壞輸入皆非 Clean。分類只作用於 active 凍結 `installed_unix` 起點之後的變更型行，無 active 凍結則看全檔；事件當下無未結案 cohort claim／開放 lane claim、候選不含 BreakGlass 且 actions 不含 Direct* 才可 idle，逐筆列 op_id 與 `idle_no_active_cohort_claim`。但 `OperatorActionRecord` 不含 actions，現行 report 路徑傳空集合，故 Direct* 條件在此路徑未被實際驗證；目前亦未拒絕未來的 `at_unix_ms`，兩項均沿用 WP5-02／WP6-19 已知差異並明列於 §14.6。`CohortReportView.not_counted_auto_ops: Vec<String>` 為 additive 欄位，舊 `not_counted_ops` 型別不變；自動不計入 op_id 與人工分類清單分開，JSON／Markdown 確定排序。`DaemonConfig.owner_git_identities: Vec<String>` 預設空；空清單使需驗證的簽註作者皆未驗證，cohort 列 `pending_batch`，`--finalize` 由 (o) 阻擋；owner 須於 T1 前填值，程式不寫死帳號。report 的 bypass audit 只消費 host 預先 fetch 的本機 ref，不連網、不讀 token；尚無 host `m5 bypass-audit` 分派，列為待交付，不得寫成已接線。follow-up pending 的 doctor 僅經 `github.rs::forge_doctor_from_store` 讀本機 pending／budget facts，不讀 token，輸出註明憑證狀態未檢查。report 先以唯讀 snapshot 組裝，但 `run` 在快照前仍可能另開寫入連線登記 `forge_refresh_requests` 並等待 worker；不得描述整支 report 絕無 DB 寫入，也不得把「不寫定稿鎖到 store」誤寫成無寫入。`audit_ops_receipts`／`audit_ops_file`／`audit_ops_log` 是 WP6 消費 API，保留；`execute_compact_audit` 測試包裝的去留交 WP19。具名驗收：stdin unittest `test_wp6_ops_and_authority_boundaries`（先紅後綠）；`m5_aud9_auto_ops_schema_round_trip_and_legacy_default`、`m5_aud9_cli_ops_input_fail_closed`、`m5_aud9_report_lists_all_not_counted_op_ids`、`m5_report_owner_identity_controls_withdrawal_signoff_lock`、`m5_bypass_audit_reads_host_fetched_ref_without_remote_access`、`m5_report_follow_up_pending_shows_store_doctor_without_credentials`、`m5_ctl_report_cohort_and_finalize_forward_ops_stdin_and_flag`。本條只回寫文件，不授權修改程式、測試、shell、設定或 changelog（實作期修訂，見 §4.15a WP6）。
20. **2026-11-03，編排者（WP6 定稿鎖 q／t／v 與已合併證據 schema；實作期修訂）**。依 2026-10-27 開工前裁決 (9)(10)，以固定基準 `247f3c4` 的程式與具名測試為準；只追補文件，不改程式、測試、JSON 證據或 changelog，schema 不留待設計。`uid-recheck.json` 嚴格為 `{freeze:Digest,routes:[{agent_model:AgentModel,job:JobRef,window_ms:[u64;2],before:IsolationProbeRecord,after:IsolationProbeRecord}]}`；`egress/summary.json` 嚴格為 `{freeze:Digest,window_ms:[u64;2],host_events_digest:Digest,jobs:[{agent_model:AgentModel,job:JobRef,window_ms:[u64;2],verdict:EgressVerdict}],container:[EgressVerdict]}`。兩個頂層及所有巢狀記錄均拒絕未知欄位。缺檔、解析失敗、freeze／job／時間窗／digest／DB 探針不符皆 fail-closed。(q) 以真實 job 與 store 中 BeforeAgent／AgentExited 探針核對；兩次探針 UID 相同且非零、所有嘗試均拒讀、每個必要路由有共同正長度重疊且該時段 UID 不重複。(t) 以 `--host-egress` 原始事件與 WP8 facts 重算每個 job 及 container verdict，再比對摘要；納入凍結後 cohort、lane、child 的所有試跑 job attempts，以及 daemon 全期 container 外連。歷史 suspect／違規具黏著性，後續 Clean 不得洗除。required 路由目前固定含 pi／gemini-4-argon、claude／claude-haiku-5-5，Full 再含 copilot／mai-code-1.1-flash，並動態加入實際派出的非 codex、非 local 路由（含實際派出的 reviewer-only Sonnet）。**已知差異**：此基準 required 集合仍排除 codex／local，與 m5-owner-69 要求 codex 驗收並納入 Full 路由不同；保留 owner 裁決，不宣稱 codex 已驗收，WP18 的 F-CDX4、codex 並行 UID 重驗及含 codex 的 F-EGR9 仍待 RC 驗收與編排者登記，差異列 §14.6 WP6-20。(v) 所有 `ShadowAuditView.pending_results` 合計大於 0 即阻擋。(r) `<out>/rc-subset/<build>.json` 嚴格為 `{build:String,passed:bool}` 並拒絕未知欄位；build 必須與檔名／所屬 build 相符，缺檔、解析失敗或不符視為未跑，最後一個 build 不是 `Some(true)` 即阻擋。定稿鎖只讀證據，成功後只產生 `report.json`、`report.md`、`follow-up-issues.json`、`manifest.json`；其他 owner 證據只讀並納入 digest。鎖未通過不產生定稿成品。快照前為 follow-up issue 的 refresh 例外依第 19 條與 §7.1 保留，不據「定稿鎖只讀」擴大解釋成整支 report 不寫 store。具名驗收：stdin unittest `test_wp6_finalize_evidence_contract`（先紅後綠）；核對 `m5_iso8_report_verifies_probes_identity_and_concurrent_window`、`m5_egr9_report_recomputes_host_verdicts_and_requires_complete_summary`、`m5_rpt15_cli_host_egress_source_and_read_only_facts`、`m5_egr13_report_recomputes_container_egress_for_whole_trial`、`m5_report_finalize_pending_shadow_is_blocker_v`。本條不代表 UID／外連實機驗收已執行，也不授權修改程式、測試或證據檔。
21. **WP6-21（2026-10-30／2026-11-03，編排者：文件交叉接線與 pair-run 邊界；實作期修訂）**。將同步紀錄依合併後程式正規化：`M5Command::Trial` 與 `M5Command::Report` 是 `thala` M5 下並列的子命令，分別派至 `trial::run`／`report::run`，可以共存，非互斥 dispatcher。為 additive 欄位修補既有 `struct literal` 僅機械補欄、`None`／`Default` 或 `..` 預設，不改 M1／M2 既有斷言；遵循 §13.5 的相容性通則。Claude 換算欄只依 §4.15a WP4 第 3 條記載，不由 WP6 新增換算規則。`Unobservable` 對照樣本可供報表載入；報表成本採唯一 `api_profile_for_model` 對應 profile 的 `reserve_units_per_job`，無唯一 profile 則 unpriced（§7.3 第 2 點、§4.15a WP6 第 18 條）。兩臂共池預留仍按配對 Thala issue 的持久 reservation 上限估算（`trial_envelope.rs::paired_reserve_units`）；與 report 的樣本計價算法分開，引用 §4.15a WP6 第 18 條及 WP4 第 3 條，不把額度可行性 helper 當成 pair-run 已執行。
22. **WP6-22（2026-11-17，出關整合修正包 C-04：pair-run 接線與樣本修正；實作期契約追補）**。(a) `m5.sh` 的 `pair-run` 分派到 `thala_ctl_m5_pair_run`；新增必要參數 `--reviewer HARNESS/MODEL` 與 `--first-review-passed true|false`（人工或獨立 reviewer 複驗結果），缺漏或格式不符以用法錯誤退出 2、不啟動容器，品質面不再有預設值。(b) 用量：`thala_ctl_m5_pair_run_record` 在 python 內重現定稿 `usage.rs::parse_claude_stream_json` 的規則（最後一個 `type=result`；usage 四欄與 `num_turns` 須為 u64；任一非空行不是合法 JSON 即不可解析），解析得到填 token／requests 並記 `harness_events`，否則記 `unobservable` 與 0；選 shell 內重現而非容器內呼叫解析入口，是因為 `thala exec m5 parse-usage` 並未交付、新增 CLI 會動 daemon 面，兩者一致由 `m5_pair_run_record_matches_finalize_usage_parsing` 以同一份 raw 經腳本寫樣本再走 `verify_control_raw` 守護。(c) `size_bucket`：容器內以 `git diff --numstat base work` 取對照臂變更行數（新增＋刪除，二進位檔只計檔數）與檔數，依 `m5-size-1`（行數 ≤50／≤300／>300 × 檔數 ≤3／>3）記為 `lines_{le50|le300|gt300}_files_{le3|gt3}`；規格 §7.4 第 4 點原文以 Thala 臂 merge 的變更量分層，pair-run 只看得到對照臂，此處以對照臂自身變更量為輸入，僅作分層、不改配對，Thala 臂級距由報表端依同規則推導。(d) 憑證：claude 優先使用長期 token（`CLAUDE_CODE_OAUTH_TOKEN` 環境變數，其次 sync-creds 來源目錄 `THALA_CREDENTIAL_SOURCE` 下的 `claude/long-lived-token` 或 `.claude/long-lived-token`，形狀同 jev 金鑰），以 `-e CLAUDE_CODE_OAUTH_TOKEN`（不帶值）交給一次性容器、不進 argv、不複製登入檔；沒有長期 token 才沿用舊的 host creds 登入檔（會有 refresh 輪替風險，見 `docs/runbook/m5-claude-long-lived-token.md`）。不改 schema、enum、gate 定義、daemon-protocol 與 monitor-wire；`m5_pair_run_script.rs`、`m5_thala_ctl_scripts.rs` 皆為 M5 新增測試（基準 `e5a90d9` 不存在），不需 F-CHD12 登記。

**正式 pair-run 與目前可用路徑**（2026-11-17 更新）：`thala-ctl m5 pair-run` 已由出關整合修正包 C-04 接上分派，語意與樣本欄位見 WP6 第 22 條；先前「分派 stub、退出 2、`m5-pair-run.sh` 不在分派路徑」的敘述作廢。尚未交付／驗收的仍是：第 5 點兩臂共池門檻（F-BM6 僅純函式，未接進 pair-run 主體）、容器內實跑與 root／實機驗收（沿用 WP6-20）、非 claude harness 的用量解析（無 parser，樣本只能 `unobservable`）。`thala report --cohort --control-group DIR`、`--finalize --out DIR` 的載入→報表→manifest 鏈不變。具名測試：`m5_pair_run_dispatch_reaches_pair_run_main`、`m5_ctl_pair_run_is_dispatched_to_main`、`m5_pair_run_record_matches_finalize_usage_parsing`、`m5_pair_run_record_size_bucket_follows_m5_size_1`、`m5_pair_run_prefers_long_lived_token_over_oauth_login_file`。

#### WP16 實作期裁決（2026-10-22～11-08）

以下以 WP16 合併提交 `247f3c4` 的程式核對（`next_step.rs` 的 `AuthorizedProducer`／`ScheduledProducer` 與轉換、`config.rs` 的 `child_allowance_cap`、`core_loop.rs` 的建立分派與答覆入口、`bin/thala-daemon.rs` 的 doctor 彙整、`cli.rs` 的 `Commands::Submit` 與 `submit_claim_m5`）。本小節收錄編排者紀錄中涉及子 claim 建立入口、allowance 與實作期可見性裁決；上方「WP16 契約追補」的編號與效力不變，後續 WP16 回寫一律接續本節編號，不另造重複小節。非 WP16 部分只在本小節記錄，不追改他包原條文。

1. **2026-10-22，編排者（WP1 首輪裁決）：責任邊界**。(a) F-RPT5／F-RPT11 與 F-CLK3／F-CLK4／F-CLK7 的 `Timeout`／`Unmeasurable` clock 推導歸 WP6；(b) F-PAR5／F-PAR10 歸 WP3，`ParallelWindowView` 為 store 唯讀查詢責任；(c) `SlotUsage` 的 per-provider additive 欄位與 `job.rs` 的容量委派歸 WP7；(d) `validate_submit_m5`、`child_spawn_evaluation`、`container_egress_verdict` 未承載的 smoke、lane、uid 判定，分別由 WP4、WP16、WP8 在 store／daemon 層補上；(e) `pi_provider_flag`／`provider_env_allowed` 歸 WP9；(f) `outbound_payload_for` 的輸入形狀與 `normalize_provider_reply` 的暫行 reply schema 由 WP14／SP6 承接，需改變須回報，不由本裁決擴張；(g) 差異回報只列不符項，結果為空表示一致；(h) 子授權 version 採現值加一；(i) `Producer::CreateChild` 骨架由 WP16 取代；(j) readiness 18 項缺任一項即不就緒，`evaluate_readiness` 要求每項均出現且沒有 Fail；(k) F-JPV5 僅含純函式半邊，provider 端契約與測試不據此視為已交付；(l) 當時 M5 的 `DoctorKind` 實為 19 個變體，工作包表所列 13 是舊數字。屬 WP16 者為 (d) 的子 claim 建立判定與 (h)(i)，其餘只在此記錄（同批裁決亦見 §4.15a WP6 第 1～12 條）。
2. **2026-10-27，編排者（WP16 開工前 G1）：producer 轉換的兩個變體**。§13.5 第 5 列的 producer→action 轉換加 `AuthorizedProducer::CreateChildClaim(ChildClaimIntent)` 與 `ScheduledProducer::CreateChildClaim(ChildClaimIntent)` 兩個變體（`next_step.rs` 兩個 enum；授權過濾保留該變體，排程階段原樣轉為 `NextAction::CreateChildClaim`）。`AuthorizedProducer` 另有 `WaitParentIntegration(ClaimId)`，`ScheduledProducer` 不加（契約追補第 4 條）。`child_spawn_evaluation` 回 Err 時不進這兩個變體，改轉 `NextAction::Blocked{ ChildClaim{…} }`。naming lint 不檢變體，不影響 F-NAM1（§4.3a、§13.5 第 5 列已加旁註；§14.6 WP16-07 已追認）。
3. **2026-10-27，編排者（WP16 開工前 G2）：daemon doctor 呼叫**。`bin/thala-daemon.rs` 的每輪 doctor 彙整呼叫 `core_loop::m5_child_claims::doctor_entries(connection, unix_now())`，與 tier 表、授權缺 tier 等項併入同一份 `doctor_entries` 後寫出；該函式失敗時令該輪 tick 失敗，不吞錯。授權見 §13.5 第 14 列。
4. **2026-10-27，編排者（WP16 開工前 G4）：allowance 上限與答覆入口**。`DaemonConfig.child_allowance_cap: Option<ChildClaimAllowanceRecord>`，`#[serde(default)]`，Local 預設 `None`（既有設定檔不需修改；`None`＝不補 allowance，子 claim 維持 `Blocked`，由 doctor 回報拒絕）。既有 `DaemonConfig` struct literal 只機械補 `child_allowance_cap: None`。答覆入口為 store 的 `apply_answer_request_with_child_allowance_cap(connection, request_id, step, cap)`：`core_loop.rs` 對待處理答覆呼叫它並傳入 `config.child_allowance_cap`；無 cap 的 `apply_answer_request` 委派它並傳 `None`。cap 取值優先序：父授權綁定凍結的 `child_allowance_cap` 優先，無凍結才取 daemon 設定（m5-owner-26）。對應既有測試：`m5_chd17_approve_without_allowance_supplements_parent_authorization`、`m5_chd17_no_config_cap_stays_blocked_and_doctor_reports_refusal`、`m5_chd17_frozen_cap_takes_precedence_over_daemon_config`。
5. **2026-10-27，編排者（WP16 開工前 G7）：`thala submit` 的 M5 入口**。`Commands::Submit` 加 `--lane L` 與可重複的 `--spec-input B`；兩者各與 `--smoke`、`--revise-spec`、`--revise-authorization` 互斥（clap 用法錯，退出 2）。非 smoke 的新提交一律經 store `submit_claim_m5`。原裁決另寫「登記清單（registry）由 store 既有 m5 facts 讀取」，並把此項接線設為須等 WP4 合併後才派；實際該接線已由 WP4 交付，登記清單來源與原文不同（見 §4.15a WP4 第 7 條、§14.6 WP4-02）。`--spec-input` 只收根 claim 為契約追補第 6 條的新增規則。檔案授權見 §13.5 第 39 列。
6. **2026-10-29，編排者：DaemonConfig 機械補欄位追認**。新增 `child_allowance_cap` 欄位後，testkit、報表測試與 trial gate 測試等 `DaemonConfig`／凍結紀錄的全部建構點只機械補該欄位為 `None`，一律准許，不得藉此改既有斷言（§13.5 第 14 列；F-CHD12）。
7. **2026-10-29，編排者：G5 比例換算只回報**。G5 的子 budget 比例換算不在本輪定案：只回報、不改程式、不自行裁決為已獲授權；數值仍以 m5-owner-57 為準（Q-F1：每子＝父 budget 30%、合計 90%、`max_children` 4）。
8. **2026-11-02，編排者（技術修正）：子 claim id 由 `<parent>~<name>` 改 `<parent>+<name>`**。原稿（m5-owner-13，r4）的確定性子 id 用 `~` 分隔；`~` 不是合法的 git ref／branch 名稱字元，而子 claim 的 id 會進入以 claim id 命名的分支與 worktree，故改用 `+`。`+` 不在根 claim id 字元集 `[A-Za-z0-9._-]` 內，因此根 id 與子 id 不會撞號，且父 id 不得含 `+`（`child_claim_id` 回 `None`＝`ChildNameInvalid`）。此為技術修正，不改 m5-owner-13 的意圖（Core 重啟後重推得同一 id、配合 PK 與 `claims_child_name` 唯一索引冪等）；列入 **T1 前簽核批次**，與其他實作期修訂一併由 owner 追認。§4.3a、§11.2 與既有 ID 敘述以 `+` 為準，取代處保留歷史標記（§0.4 m5-owner-13、T5-15 的「`~` 不合 git ref 規則」）。
9. **2026-11-02，owner／Paul（m5-owner-65）：追認 `+` 取代 `~`**。追認第 8 點的技術修正與其 T1 前簽核批次歸屬；不改號、不刪 m5-owner-64 或更早的 owner 裁決。登記於 §14.3e m5-owner-65。
10. **2026-11-03，編排者：CLI claim id 格式裁決，與實際接線差異**。CLI 根 id 規則保持現況，子 id 格式如下（`cli.rs::validate_claim_id` 的實際行為，逐項核對程式，不另增更嚴或更寬的條件）：(a) 根 id：非空、不以 `.` 起頭、字元只含 `[A-Za-z0-9._-]`；(b) 子 id：恰一個 `+`（以第一個 `+` 切開，名稱部分不得再含 `+`），`<parent>` 非空、不以 `.` 起頭、字元同根 id 字元集，`<name>` 非空、長度 1～64 位元組、字元同字元集（名稱無起頭限制）；(c) 整體長度不超過 128 位元組（根與子皆適用），父部分另無獨立長度上限；(d) 違反回 `CliError::Input("claim id 格式不安全")`。具名測試：`cc1d_cli_status_accepts_child_claim_id_and_reaches_store_lookup`（含名稱 64、父 63＋名稱 64 共 128 的邊界）與 `cc1d_cli_status_rejects_malformed_child_claim_ids`；domain 端為 `child_claim_id_is_deterministic_and_bounded`。**接線差異（以程式為準，不修程式）**：CLI 的 `validate_claim_id`（`cli.rs`，`cli_m5/intervene.rs` 也呼叫它）與 domain 的 `child_claim_id`（`child_claim.rs`，`launch.rs`、`core_loop.rs` 呼叫）是兩個獨立實作，**未共用同一函式**；兩者對上列條件的判定在本次核對下一致，但一致性由各自的測試維持，不是由共用程式碼保證，日後任一邊修改須同步另一邊。
11. **2026-10-29～11-02，編排者／owner（WP16 父子結案、多子輸入與子授權守衛回寫）**。背景與出處：審查流程規則 4；2026-10-29 的子結案草案（子 claim 自行推導結案的方案）僅保留為形成背景，已被同日 owner／Paul 的 m5-owner-64 定案取代，現行規則採定案、不重新選擇方案；2026-10-30 CC0 回寫追認；2026-11-02 CC1b 父 plan 資訊裁決。核對基準：`child_claim.rs` 的 `plan_declares_child_output`、`child_output_ready`、`child_output_integrated`；`next_step.rs` 的 `parent_declares_child_output` 分流；`thala-store` 的 facts loader、`write/m5.rs::cascade_parent_done_tx`、`write.rs::insert_authorization_version_tx`。
    - **(c′) 子結案**：spawned 子 claim 就緒（`child_output_ready` 為 Some）後推 `Waiting(ParentIntegration)`，不進 merge queue、不自行 ship／merge。父 merge 對帳後的 `Close` 在同一 IMMEDIATE 交易內，對已整合子（`child_output_integrated(父, 父 ship 的 source, c)` 為真）寫借用父 ship／merge 的 `DoneRecord`（`ship_candidate`、`merge_operation`、`merge_commit` 取父值）；`closing_operations` 取子 claim 在就緒 candidate 上成功者（closing 操作取子就緒 candidate 成功者，與 domain 的 `Close` 同規則）。未整合的未結案子（spec 變更後不再被對應、從未整合、merge 後才改變或不再就緒）一律 reject，reason＝`parent_closed:<parent>`（Core decision、origin＝core）。已結案者不動。
    - **交易界線**：分區結果不撤銷父 Done（merge 已入 target、不可逆）；父 DoneRecord 指不到父的 ship candidate（無 `ship_source`）時所有子走 reject 分區，仍不回滾父。只有真正 store 錯誤（I/O、約束）才整筆交易回滾，父子都維持未結案，下一 tick 重推 `Close` 冪等重試（程式：`cascade_parent_done_tx` 以 tx 載入父／子 facts，錯誤以 `?` 上傳；測試：`m5_wp16_parent_done_closes_integrated_children_same_transaction`、`..._rejects_unintegrated_open_child`、`..._never_rolls_back_after_merge`、`..._cascade_store_error_rolls_back_all_children`）。
    - **(i) 多子輸入**：integrator 一律「單次 integrator」——每輪至多一個該 stage 的 ReadyJob（`m5_wp16_integrator_single_ready_job_for_all_children`）；`InputManifest.child_inputs`＝{name → 子就緒 candidate}、`candidate_input`＝None；產出 candidate 的 origin 為既有 `JobOutput`，store 對每個 `child_inputs` 值寫一條 `child_output` 邊（多條 `child_output` 邊，只驗靜態事實）；`CandidateOrigin::ChildOutput` 保留給 legacy 無 spawn 列路徑。
    - **(d7) 子授權守衛**：所有 spawned 子授權寫入（`insert_authorization_version_tx` 與 CLI 路徑）不得寬於 `rederive_child_authorization(父最新, 子現行)` 的結果，否則 refused、不寫列（`m5_wp16_child_authorization_widening_is_refused`）。2026-10-30 已追認 §11.2 第 5a、8 點的更正，以及 WP16 自有 `m5_chd13_spawned_child_keeps_wait_and_child_output` 改驗 `child_inputs`；這些不屬 M1～M4 期望變更。
    - **CC1b 父 plan 資訊（2026-11-02）**：`ClaimFacts.parent_declares_child_output` 為 `Option<bool>`。有 spawn 列時 loader（`thala-store/src/facts.rs` 的 `load_claim_facts`）每次載入都讀父**最新** plan（`m5_wp16_child_facts_reconcile_parent_integrator_plan_each_load`），缺少或無法解析填 `Some(false)`；legacy 無 spawn 列為 `None`（`m5_wp16_parent_child_output_fact_is_serde_compatible_and_omitted_when_none`）。`Some(false)` 子端維持 `Blocked(NoLegalPath{ResourcePolicy})`（WP16-09，10-30 已追認）；`Some(true)` 就緒者 `Waiting(ParentIntegration)` 等父整合。**程式與裁決措詞的差異（只回報、不修程式）**：裁決措詞為「integrator stage 宣告」，已核對的純函式 `plan_declares_child_output` 實際掃描所有 plan.stages 的 inputs 是否含 `ChildOutput(name)`，沒有另查 stage 是否為 integrator；具名測試 `m5_wp16_plan_declares_child_output_checks_integrator_inputs_only_by_name` 只以 `stages[0]` 驗名稱比對，不涵蓋角色條件。依程式寫明，不自行補角色條件。
12. **2026-10-28～11-05，編排者（WP16 合併後之冷卻、級聯失敗與 doctor 可見性回寫）**。出處依序為 10-28 WP9 回報追認、10-30 CC0 對級聯錯誤與既有修訂的採用、11-02 CC5／CC8 及機械同步裁決、11-03 WP8 整合裁決、11-05 缺少 target snapshot 的整合修正。以下依合併後程式記錄，不表示新增程式、測試、DDL、`DoctorKind` 或其他工作包授權。
    - **冷卻推導副本**（`core_loop.rs::derive_core_step_for_tick`）：冷卻時先 clone `ClaimFacts`，對非 pi 模型保留持久授權中的 `allowed_agent_models`，只在推導副本覆蓋 availability／retry-after；pi 模型仍從推導副本的授權候選移除。缺少訂閱列時，僅在推導副本合成 `unobserved:<harness>` 可用列；冷卻 overlay 也只改副本，均不寫回持久 facts／subscription snapshot。冷卻模型子授權端到端驗證責任屬 WP16；核對現有具名測試與 F-WF5 後，沒有找到明確涵蓋冷卻情境的 child authorization fixture。普通子 claim 端到端 F-WF5 不能代替，故此情境未驗證，不宣稱通過。
    - **父 Done 級聯失敗與成功重試**：`close_claim_with_retention` 的父 Done 交易失敗時，若 claim 有 child spawn，Core 以 `persist_parent_done_cascade_failure_view` 持久化既有 fail-closed projection，`rendered.actions` 帶 store 錯誤原因；不新增 `DoctorKind`。每個 tick 仍會重推結案；成功後 `persist_parent_close_view_after_retry` 明確清除先前級聯錯誤 view、清空 rendered actions／questions 並標示 closed，非依賴錯誤自然消失。`m5_wp16_parent_merge_and_child_same_tick_closes_both` 以 TEMP trigger 注入子 cascade UPDATE 失敗，驗證首次父子仍未結案、view 顯示原因，移除 trigger 後下一 tick 成功並清除錯誤 view。
    - **doctor 逐 claim 隔離**：`m5_child_claims::doctor_entries` 載入某個 open claim facts 遇 `StoreError::InvalidData` 或 `StoreError::Json` 時，只略過該 claim 本輪診斷、繼續其他 claim，後續 doctor 呼叫重新讀取並可重試；非此兩類的 storage error 仍向上回報。缺 target snapshot 的兩個具名測試為 `m5_wp16_doctor_before_first_core_tip_sync_keeps_other_claim_diagnostics`、`m5_wp16_doctor_retries_child_refusal_after_target_snapshot_arrives`。現有測試核對無 target snapshot 的隔離／重試；沒有找到專門注入 storage failure 的 doctor fixture，錯誤界線依程式分支記錄，不宣稱有該類 fixture。
    - **機械同步與合併保留**：為新增欄位補既有 struct literals 時只補 `None`／`Default`／空集合等預設，不改斷言；移植 F-WF5 輔助函式若與既有同名函式行為不同，以 `wf5_` 前綴隔離，原有兩個測試不改。WP8 整合保留各方 `ClaimFacts` 欄位聯集、launch 的 `LaunchStep::Continue` 回傳路徑及測試的 `child_inputs`；此為已完成整合裁決的記錄，不授權本文件包改程式或測試。
13. **2026-10-29，編排者（F-WF6 停工後 GS1）：selector／comparison 輸出與收取契約**。以下依合併後 `harvest.rs`（`invalidate_selection_output`、`build_evidence`、`selector_selection`、`selector_seed_candidate`、`comparison_seed_pair`、`selection_evidence_source`）記錄，不新增程式、測試或 DDL 授權。
    - **selector**：只指 `GenerateSelect` 的 `SelectionContract.selector` 所指定 stage 的 job，且 `candidate_input`、`ship_candidate_input` 皆空（候選只經 `seed_inputs` 交給它）。`seed_inputs` 為「candidate ID → BuildId」。payload 的 `recommended` 須為字串，其 ID 須在 `seed_inputs` 內，且該 BuildId 對得上本 claim 的某個 candidate（`BuildId::of_candidate`）。合法時 evidence 的 subject＝`Candidate(推薦 ID)`、verdict＝`Pass`，surfaces 與 origin 取該 candidate（surfaces 以現行 spec digest 計）；`criteria` 只取 `SelectionContract.criteria` 中對得到 spec 驗收標準者，對不到者略過。
    - **comparison**：只指 `CompareTournament` 的 plan 中第一個輸出 `Review` 的 reviewer stage 的 job，兩種 candidate input 同樣皆空。seed 的 `left`／`right` 兩端 BuildId 各須唯一解析為「本 claim、現行 spec 版本、已採信」的 candidate；任一端對不到或不唯一即不合法。payload 的 `preferred` 是解析出的候選 ID（須等於 left 或 right 所指 candidate 的 ID），**不是字面字串 `left` 或 `right`**。合法時 subject＝排序後的 `CandidatePair`、verdict＝`Preferred{winner}`（winner＝所選候選 ID）；surfaces 含 `Spec`，兩端皆 Git 時另含依 pair 順序（ID 較小者在前）組成的 `WorkDiff`；candidate origin 為 None。
    - **不合法**：缺欄位、型別錯誤，或上述解析／集合條件不符時，harvest 判 `OutputInvalid`、不產生 evidence（`invalidate_selection_output` 在 `build_evidence` 之前把 Completed 改為 `Failed(OutputInvalid)`）。一般 candidate review（非 selector／comparison job）保留 `findings` 契約，不受影響。
    - **具名測試**：`gs1_selector_recommendation_in_seed_inputs_builds_admissible_selection_evidence`、`gs1_selector_recommendation_outside_seed_inputs_or_missing_is_output_invalid`、`gs1_comparison_preferred_in_pair_builds_preferred_evidence_counted_by_domain`、`gs1_comparison_preferred_outside_pair_or_missing_is_output_invalid`（均在 `harvest.rs`）。（實作期修訂，見 §11.2 第 9 點 (b)(c)、§13.5 第 48 列、§14.6 WP16-17。）
    - **launch（selector／comparison 的候選 materialize 與 prompt 契約）**：正式 launch 路徑（`launch.rs` 在 `build_prompt` 之後、`append_child_outputs_prompt` 之前）呼叫 `selection_prompt_section(initial_facts, job, commit_of)`；`commit_of` 以 `thala_git::cli::GitCli` 開啟 repo 後經 `GitHistoryPort::commit_of_candidate` 取得該 candidate 的 commit。prompt 追加 `# Candidates` 段：selector 列 `seed_inputs` 的**所有** seed ID，各附 candidate ID 與 commit（`selector_seed_candidate` 解析）；comparison 分 `left`／`right` 兩行，列 `comparison_seed_pair` 解析後的 candidate ID 與 commit，只交付排程的那一對。段尾指示在輸出檔頂層寫入 `"recommended"`（selector）或 `"preferred"`（comparison），值須為上列 candidate ID 之一，否則輸出無效（對應本條上方 `OutputInvalid` 規則）。取不到 commit 時現行文字為「commit 不明」（仍列出該 candidate）；seed 對不到 candidate 時為「seed 對不到 candidate」。這兩種情形只影響 prompt 文字，**不得套用** integrator 子輸入（§13.5 第 38 列）的「留 Ready／`WorktreeAddFailed`」規則；selector／comparison 的 launch 也未宣稱已 checkout 每個 seed candidate，且不代表真實模型選擇驗收已完成（F-WF8 仍須 RC 實機）。非 selector／comparison 的 job 不追加此段。具名測試（`launch.rs` 單元測試）：`gs1_selector_prompt_lists_seed_candidates_with_commits_and_recommended_field`、`gs1_comparison_prompt_lists_left_and_right_with_commits_and_preferred_field`（皆以 `selection_prompt_section` 與假 `commit_of` 驗證 prompt 文字，不啟動真實模型）。（實作期修訂，見 §11.2 第 9 點 (b)(c)、§13.5 第 49 列、§14.6 WP16-19。）
14. **2026-10-29，編排者（F-WF6 停工後 GS2）：ShipCandidate gate evidence 帶 Base 面**。僅限 `harvest.rs::build_evidence` 的 `LaunchKind::Gate` 分支：先取該 gate 宣告的 `evidence_surfaces` 作為 required 集合；若 evidence subject 為 `ShipCandidate`，再把 `Base` 加入 required 集合，之後由該 subject 的 surfaces 取值（`select_surfaces`）。因此即使 gate 僅宣告 `IntegrationTree`，ShipCandidate 的 evidence 仍帶 `IntegrationTree` 與 `Base`；`Base` 為 `ship.expected_target.commit` 的 digest。此契約使 integration 適用性成立（要求 `IntegrationTree` 與 `Base`），evidence 收取後不會因缺 `Base` 而被判不適用、無界重派同一 integration gate。subject 為一般 `Candidate` 時維持 gate 宣告的面，不一律額外補 Base（不補）；不是所有 evidence 都補 Base，也不改既有 gate 定義或 testkit 預設，不代表 RC 真實模型驗收完成。保留上一條 GS1 的 selector／comparison 契約不變。
    - **具名測試**：`gs2_ship_gate_declaring_only_integration_tree_evidence_binds_base`、`gs2_candidate_gate_evidence_keeps_declared_surfaces_without_base`（均在 `harvest.rs`）；一次派送由 `m5_wp16/core_loop_tests.rs` 的 `gs2_integration_tree_only_ship_gate_is_accepted_once_without_redispatch` 驗證（僅宣告 `IntegrationTree` 的 ship gate 被接受一次、不重派）。`workflow_samples_tests.rs` 的 `target_tip_claim` integration gate 不手加 `Base`，依賴本契約。（實作期修訂，見 §11.2 第 9 點 (b)(c)、§13.5 第 48 列、§14.6 WP16-18。）
15. **2026-10-29，編排者（F-WF6 停工後）：WP19 前補 M2 規格責任與三項未修缺口**。本條只在 §4.15a 記錄，不複製到 §14.6，不寫成已解決；本回寫包未修改 `docs/m2-spec.md`、程式或測試。
    - **WP19 前補 `docs/m2-spec.md`（待辦責任）**：原裁決要求 WP19 之前補 M2 規格；本包未修改、未完成 M2，責任仍待辦。
    - **未修缺口一：decision 未引用 selector evidence**。`thala-domain/src/decision.rs:189`～`:220` 的 `SelectCandidate` 回答只收 `CandidatePair`＋`Preferred{winner}` 的 evidence（`selection_evidence`），未收 selector 產生的 `Candidate`＋`Pass` evidence；故 GenerateSelect 的 selector evidence 目前不會被 `CandidateSelected` decision 引用。尚未解決。
    - **未修缺口二：ref 回收缺 daemon 路徑**。`thala-daemon/src/core_loop.rs:2904`～`:2909` 的該 Git 操作執行路徑對 `RecycleCandidateRef` 回 `None`；`tests/m5_wp16/workflow_samples_tests.rs:923`～`:960` 只證明被引用的 candidate ref 依 `candidate_ref_required` 保留、未被回收，不能證明 daemon 的回收路徑。尚未解決。（2026-11-17 補註：已結案 claim 的到期回收另由 Core 清理段的新路徑執行，見本節「出關修正包 P2b」；本條所述的 closing 操作執行路徑仍回 `None`。）
    - **未修缺口三：授權範本 `CreateCandidateRef` 預設**。原裁決待辦：授權範本是否預設允許 `CreateCandidateRef` 尚待處理，本包不擅自選範本或更改預設。差異邊界依程式：`thala-testkit/src/builders.rs:535`～`:545` 的預設授權不含此操作；`thala-daemon/src/cli.rs:636`～`:646` 的 smoke 授權含 `CreateCandidateRef`，因此不能泛稱所有預設都缺。尚未解決。
16. **2026-11-03、2026-11-06，編排者：F-CHD12 精確偏差、待審區與文件接線**。依審查流程規則 4，以固定 F-CHD12 基準 `e5a90d9` 核對已合併候選 `247f3c4`；WP16 工作分支 `74664095`（基底 `0698ef4`）只保留為歷史核對來源，不代表現況分支狀態。原授權節錄為 104 筆（類 a 72、類 b 32）另加待審 12 筆；目前 `m5_chd12_allowed.json` 是 `entries` 116 筆（類 a 84、類 b 32），另有 `pending_owner_review` 12 筆，兩區不重疊，故目前總登記數為 128，不能把原節錄的 104 當成現況總數。`compare_allowance_json` 將 pending 合併到精確比對集合，並要求每筆 pending locator 同時標出 `2026-11-06` 與 `pending owner review`；因此 gate 可接受精確登記的 pending 差異，但這不代表 owner 已核准放寬或已結案。檢查器固定 baseline，逐筆驗完整 before／after tokens、unit／path／candidate 對應（含 rename）、種類與 collection 條件及來源 commit 為候選歷史祖先，拒絕未列、重複、不匹配或陳舊列；任何清單外差異一律失敗。機械補新欄位或已依規格同步者，只有在精確記錄來源後才可追認；削弱既有斷言的差異留在明示 pending 區，不得泛化為豁免；找不到授權來源時回編排者裁決。WP19 逐筆在 §14.6 登記 pending 與 owner 簽核批次責任只作責任記錄，不由本條逐筆結案、移動或核准 pending。

    先紅後綠依同一原子任務完成：以 `python3 -B -` stdin 定義並先執行 `test_wp16_fchd12_pending_semantics`、`test_wp16_rulings_coverage`，確認文件缺漏為紅後只補本文件，使兩者轉綠；不新增測試檔。核對 F-CHD12 的 `m5_chd12_allowed_manifest_matches_verified_live_deviations`、`m5_chd12_allowed_manifest_removal_exposes_corresponding_deviation`，及 production `run_tick` 端到端 `s9_multi_producer_integrate_daemon_e2e_core_spawns_children`、`s9_multi_producer_integrate_daemon_children_wait_for_parent_and_integrator_has_all_inputs`、`s9_multi_producer_integrate_daemon_partial_child_input_blocks_parent_merge`、`s9_multi_producer_integrate_daemon_rejected_child_blocks_parent_no_respawn`、`s9_multi_producer_integrate_daemon_cli_refuses_child_authorization_widening`；正式掛入點是 `crates/thala-daemon/src/core_loop.rs` 的測試模組宣告。須同項先紅後綠、全部 gates 綠才交付。具名 fake harness／一般 gates 不等於 RC、真實模型或容器驗收。

    本次文件包驗收：`cargo test -p thala-store --test m5_chd12`；`cargo test -p thala-daemon --lib s9_multi_producer_integrate_daemon_`；`cargo test -p thala-daemon --lib m5_wp16_daemon_child_claims_end_to_end_chain`；`cargo test -p thala-daemon --lib s9_generate_select_daemon_e2e`；`cargo test -p thala-daemon --lib s9_pairwise_compare_daemon_e2e`；`cargo test -p thala-domain --test naming_lint`；`git diff --check`；`git diff --stat`；`bash scripts/gates.sh "$PWD" all`。各具名篩選須實際執行至少一個測試，總 gate 以 `ALL_GATES_OK` 為通過。

17. **2026-11-06～11-08，編排者：F-CHD12 追認——ETXTBSY 有界重試 helper**。`release.rs`、`wp14_release.rs`、`wp14_upgrade.rs`、`wp14d_r4_release.rs`、`wp14d_release.rs` 與 `tests/common/skills.rs` 的 exec 探測改走 ETXTBSY（text file busy）有界重試 helper（`tests/common/skills.rs` 的 `retry_text_file_busy`；暫時性忙碌才重試，其他錯誤與非零輸出不重試，重試耗盡仍失敗），原斷言一律保留。這是允許的 M4 測試變更，已登記於 F-CHD12 允許清單；不屬弱化既有斷言。
18. **2026-11-06～11-08，編排者：F-CHD12 追認——`advance-target` 交付造成的 M4 測試期望變更**。`m5_ops_hook_scripts.rs` 三處原「`advance-target` 未分派」的期望，改為「由 `advance-target` 參數檢查拒絕（退出碼 2）」；`wp4b_scripts.rs` 的子命令表加入 `advance-target`。兩者都是 §13.2 交付 `thala-ctl advance-target` 的必然結果，不是為迴避失敗而改期望，已登記於 F-CHD12 允許清單。
19. **2026-11-06～11-08，編排者：F-CHD12 追認——`m5_report.rs` 偶發失敗修正**。`m5_report.rs` 三支偶發測試（aud9 秒邊界、finalize 額外 blocker、host_ops 端到端）的修法是等前置條件成立再執行；斷言未弱化，連跑 25 次全綠，已登記於 F-CHD12 允許清單。與 §4.15a WP17 第 12 條的 `terminal_unix` 未來時間檢查無關，該檢查本身不放寬。
20. **2026-11-08，編排者（原條文修訂；WP16 日期範圍）**。本小節標題日期範圍結尾由 2026-11-06 改為 2026-11-08，以涵蓋第 17～19 條 F-CHD12 追認紀錄；歷史裁決內容與編號不變。

#### WP14 實作期裁決（2026-11-07，接續 §4.15a WP8 第 7 條的 WP14 開工契約）

1. **2026-11-07，編排者：`pending_by_deferral` 來源（修正 WP8 第 7 條「從有輸入無收斂結果的 store 列分組」）**。`pending_by_deferral` 的分組只存在 daemon worker 記憶體，store 不存列；`thala shadow audit` 顯示 `pending_results` 總數，`pending_by_deferral` 欄輸出 store 回傳值，並加 `pending_by_deferral_source: "worker_memory"`；文字模式標示「分組僅 daemon 內可得，排查看 doctor」。T4 要求 `pending_results`＝0，分組不影響出關。`inputs_dropped` 在推導模式恆 0，來源 derive（§10.3 第 2 點）。
2. **2026-11-07，編排者：`thala shadow export` 的憑證檔讀不到時不 fail-closed**。容器內讀不到 root 0400 的物化憑證時，export 不失敗，改在輸出加 `secret_scan_skipped_files` 揭露被略過的檔案（§10.3 第 5 點）。
3. **2026-11-07，編排者：`outbound_secret_scan` 的掃描範圍（`SecretScanContext`）**。env 值只收長度 ≥8 者；檔名取含 `/` 的相對路徑，加長度 ≥8 的 basename；token 前綴（含 `sk-`）比對要求前一字元非英數或 `_`；憑證檔值去結尾空白後再比對。`judgment_provider/mod.rs` re-export `outbound_secret_scan`，供 `cli_m5/shadow.rs` 共用同一掃描器。
4. **2026-11-07，編排者：§10.3 第 6 點 lint 白名單補列**。`thala-store/src/schema.rs`、`immutability.rs` 為表與觸發器的定義處；`cli_m5/trial_preflight.rs` 經 facts 讀取；端點 host 的單一定義處為 thala-domain 的 `JEV_ENDPOINT_HOST`，`egress.rs`、`finalize.rs` 引用該常數；`core_loop.rs` 只允許 `m5_shadow_worker_lifecycle`、`m5_shadow_after_dispatch` 兩個掛點名，沒有任何入隊函式（佇列已取消，見 WP8 第 7 條）。
5. **2026-11-07，編排者：F-SHD4、F-SHD5、F-JPV14 的 daemon 版位置（§12.2）**。三者的 daemon 版放 `crates/thala-daemon/src/judgment_provider/worker.rs` 的 `#[cfg(test)] mod tests`，fixture 名稱不變。
6. **2026-11-07，編排者：F-JPV6、F-JPV8（Core 半邊）、F-JPV9（Core 半邊）的位置（§13.2）**。比照 WP7 先例放 `crates/thala-daemon/tests/m5_wp14/core_loop_tests.rs`，由 `core_loop.rs` 檔尾一行 `#[cfg(test)]` 加 `#[path]` 的 `mod` 掛載；F-JPV9 的 provider 半邊自 `tests/m5_judgment_provider.rs` 搬入該檔，同名 fixture 全 repo 只有一個函式。
7. **2026-11-07，編排者：「Core 端」量測的定義（F-JPV8、F-JPV9）**。Core 照常 tick、派工、harvest，worker 執行緒在同一 DB 並行；量測目標是 Core 不受影響。tick 數由測試自計：固定牆鐘內完成的 tick 次數與派工數，比較有／無 worker 交錯的結果，不新增任何欄位。
8. **2026-11-07，編排者（規格偏差）：F-JPV8 的 p99 判定**。p99 比較採 A／B 交錯取樣，判定為「差 ≤10% 或絕對差 ≤20 ms」，取代原規格的判定條件。
9. **2026-11-07，編排者：F-JPV6 的比較前正規化**。比較前把所有時間型欄位（名稱以 `_seq`、`_unix`、`_unix_ms`、`_ms`、`_at`、`_secs` 結尾）正規化，其餘欄位必須完全相同。
10. **2026-11-06，編排者：`JevProvider` 改名 `JevJudgmentPort`**。JEV 實作型別改名為 `JevJudgmentPort`（`judgment_provider/jev.rs`），§4.11a 註解、§10.5 與 F-JPV5 同步；`JudgmentProviderPort` trait 與 kind 變體 `Jev` 不變。
11. **2026-11-06，編排者（修正 WP8 第 7 條、§13 WP14 列「Core→worker 佇列」）：shadow 輸入由 worker 推導，唯一索引維持**。取消 Core→worker 佇列後，`judgment_shadow_inputs` 的唯一索引維持 `(claim_id, point, request_digest)`，相同 request 合併為一列；worker 每輪從 store facts 以純函式推導四個記錄點的輸入，並冪等寫入（重複推導不產生新列）。
12. **2026-11-06，編排者：actual 的推導規則（§4.11、§10.3）**。actual 一律事後推導，facts 不齊就不產生（不以預設值補）；size 的 actual 用 `m5-size-1` 規則；quality 的 actual 取四維最小值；sizing 與 selection 的 actual 只在 claim 進入 terminal 後產生；cost 的 actual＝`api_estimate` × 凍結單價。
13. **2026-11-06，編排者：actual 的資料來源與授權**。terminal claim 集合與 review quality 的讀取只經 `thala-store/src/facts/m5.rs` 的 `load_terminal_claim_ids`、`load_review_quality`；worker 不直接查表，也不新增 store API。
14. **2026-11-08，編排者（原條文修訂；WP14 裁決 1、8、11、12）**。修訂 §0.1 資料流、§4.11a `ShadowAuditView` 的 `pending_by_deferral`／`inputs_dropped` 說明、§10.3 第 2 點、§10.5 第 3、4 點、§12.2 F-JPV8、I-JP2、I-JP10、§12.3 F-SHD2／F-JPV15、§13.2 WP14／§13.5 `core_loop.rs` 列，統一依推導模式：worker 每輪從 store facts 純函式推導四個記錄點輸入並冪等寫入，Core 不開 shadow 交易或使用已取消的 Core→worker 佇列；`pending_by_deferral` 僅為 worker 記憶體分組、來源標為 `worker_memory`，T4 只要求 `pending_results=0`；`inputs_dropped` 恆為 0。F-JPV8 與 I-JP2 的高頻寫入效能判定為每秒 50 筆壓測下 A／B 交錯取樣，dispatch p99 差 ≤10% 或絕對差 ≤20 ms。另將本節、F-JPV5、§13.2 WP14 列及 §0.6 m5-owner-14／16 摘要的 fake 型別名稱統一為 `FakeJudgmentPort`（命名依 §4.0 第 8 點），不增加型別白名單項目。WP14 尚未合併，本條是已裁決的文件契約，不代表程式交付完成。

#### WP17 實作期裁決（2026-11-07）

1. **2026-11-07，編排者：`advance-target` 首行契約**。`thala-ctl advance-target` 首行以實際輸出為準：成功為 `OK advance-target branch=…`，拒絕為 `REFUSED advance-target …`；`m5_trial_driver` 認此首行，不改 `advance-target` 輸出（F-C7R2、F-C7R3、F-C7R7、INJ-09 沿用）。
2. **2026-11-07，編排者：F-RC4 rc-subset 來源與鍵**。rc-subset 的子集來源為凍結 facts（`trial freeze status` 輸出含 `rc_subset_fixtures`），不另設來源；寫出的檔只有報表讀取端的 `{build, passed}` 兩鍵。未設 `THALA_M5_EXIT_DIR` 直接 `REFUSED`。
3. **2026-11-07，編排者：F-INJ-11 的 lost_jobs 量測**。`lost_jobs` 以注入前後 (job, attempt) 集合差計算，每個情境都量，不寫死 0；§11.3「丟 job＝0」是量測後的收斂斷言，不是預設值。
4. **2026-11-07，編排者：F-CZ1～F-CZ4 容器入口**。容器入口解析 `doctor --exit-gate` 的 JSON 輸出（`CleanupGateView`／`ExitGateVerdict`），不解析人類可讀文字。
5. **2026-11-07，編排者：故障演練失敗保留現場**。故障演練失敗路徑不 restore、不 drain，與 §11.3「任一 FAIL 保留現場」一致。
6. **2026-11-07，編排者：F-RC4 測試模式與 WP18 實機清單**。F-RC4 測試模式的情境檔缺 `freeze_status` 時直接 `REFUSED`，不碰真實容器；容器 case 只驗管線，正式 `--rc-subset --build` 實跑列 WP18 實機清單。
7. **2026-11-07，編排者：`m5.sh` 分派表與 regressions**。`docker/tests/m5.sh` 分派表含 WP15 的 F-GHR1／F-INT14（入口 `docker/tests/m5_github.py`），僅為分派項；regressions 由 cargo 測試 `m5_fault_gate_scripts` 執行。
8. **2026-11-07，編排者：GC 讀回缺物件的失敗契約**。`thala m5 gc-readback` 發現 missing 時，先輸出 JSON 報告再以 `CliError::IoAt` 退出 4，stderr 第二行為「診斷：GC 讀回：缺少物件」；host `m5_gc_readback.py` 仍驗證並保存含 missing 清單的報告，結果維持 T4 FAIL。前置條件不符仍退出 3（§11.5）。
9. **2026-11-07，編排者：GC 讀回的空情境語意**。reject、squash merge、child closed 三種情境全空時，報告明確帶 `empty: true`，容器命令成功；host 僅在收到 `--require-nonempty` 時將空結果判為失敗，並在失敗前保存 evidence。T4 runbook 使用此旗標（§11.5）。
10. **2026-11-07，編排者：gitlink 不列為缺物件**。讀 tree 時略過 mode `160000` 的 gitlink；其 commit 屬其他 repository，不要求本庫持有或能以 `cat-file` 讀回（§11.5）。
11. **2026-11-07，編排者：root GC 後還原 `.git` 擁有者**。Unix root GC 完成後，不跟隨 symlink，遞迴將 `.git` 內非 symlink 項目還原至 GC 前 `.git` 根目錄所記錄的 UID/GID（部署時為 `core_uid`／`core_gid`）；還原錯誤 fail-closed（§11.5）。
12. **2026-11-08，編排者：T4 定稿的未來終態時間**。產品將晚於 report 執行時 `now` 的 `terminal_unix` 判為無效並 fail-closed。WSL 時鐘倒退可能令剛結束的 job 在立即執行 `report --finalize` 時暫時被拒；等時鐘追上後重跑即可，操作上不得改時間戳或放寬有效性檢查（§11.5）。

#### WP18 實作期追補（2026-11-13，編排者）

編排者為 WP18 B-3 追補授權 §13.5 第 50、51 列兩處既有檔變更：`thala-store/src/write.rs::record_git_operation_result_with_ship_candidate_tx` 對成功 Resync 已建立且 claim／candidate／tree／commit 身分相符的 live candidate ref，冪等保留原 `created_by`、retention 並登記本次成功（M3 CreateCandidateRef 冪等契約、F-INJ-09）；`thala-daemon/src/release.rs::tick` 在同 schema release switch 推進 `CurrentSwitched` 前持久關閉 `ReleaseSwitch` gate，遵守 M4 §ReleaseSwitch 維護期不執行外部 Git 效果（F-CZ6）。守護測試分別為 `create_candidate_ref_result_keeps_existing_resync_creator_and_retention`、F-INJ-09、F-C7R2，以及 `hot_switch_closes_release_switch_gate_without_schema_migration`、F-CZ6；F-CHD12 以 `cargo test -p thala-store --test m5_chd12` 與同步工具核對。未放寬身分檢查或 trigger，兩列以外仍依 §13.5 凍結規則。

#### T1 真 harness prompt 契約修正（R37，2026-11-15）

1. 真 claude planner exit 0 卻 `plan_parse_failed`：原 prompt 未提供 Plan wire contract 與 daemon-only digest。依 owner R37／§6.5 break-glass，僅修 daemon prompt；§5.7(e) 無 schema／migration 變更，保留既有解析及採納驗證。
2. planner 附依 claim facts 預填的嚴格 Plan JSON：claim／plan identity、revision、spec／workflow identity、skill-list digest、store gate 最新 pin（包含 ship-required integration）及 AC id。說明 Stage／mapping／git 操作列舉、skill 名稱與 digest、gate source／ship AC／風險 plan review 的採納條件。模型只能編輯明列的規劃欄位，不得杜撰 AC 或系統 digest。planner 無 checkout 是既有設計。
3. builder／integrator 以 detached checkout 新 commit 交付，由既有 harvest 匯入並驗 candidate；reviewer 的 findings 嚴格格式、quality 四欄、selector／comparison 的 recommended／preferred 與 seed／pair 約束均明列。launch 另列實際工作目錄、job home、skills 及 container offline vendor 可用資源。
4. 新增 `m5_realrh_planner_prompt_skeleton_strictly_parses_and_adopts`（JSON → Plan → 真 store adopt）、`m5_realrh_builder_and_reviewer_payload_contracts`；F-CHD12 與 M1～M4 既有測試期望維持不變。Rust gates 與真 prod harness 彩排為不同證據，逐輪結果置於 `target/m5-t1-realrh/`；尚未實跑的階段不得宣稱通過。


#### T1 容器 job 非互動權限修正（R38，2026-11-15）

1. R37 真彩排已採納 haiku Plan，但 builder 被 Claude `acceptEdits` 拒絕 cargo、git commit 與 checkout 外的 job-home payload；candidate 為零。owner R38 授權 daemon 僅於 `deployment=container` 的 Claude job 將 `--permission-mode` 改為 `bypassPermissions`，不修改出貨表、discovery、host／Windows 或共用 HOME 設定。採逐 job argv 轉換，讓既有 daemon.json 亦可在 §5.7(e) 熱切換後生效。
2. 此模式依賴 Thala 外層隔離，不以模型權限提示作安全邊界：必須 `UidSeparated`，否則拒派；沿用 UID lease、cap-drop／no-new-privileges、job worktree／HOME 權限、credential grant／revoke 與 egress 白名單觀測。未變更任何容器權限或網路設定。真彩排另以 job UID 驗證無法讀 `/state`、無法寫其他 worktree、無法覆寫唯讀來源憑證；不讀憑證內容。
3. Copilot 出貨 argv 已有 `--allow-all-tools --no-ask-user`；Pi 1.3.0 的 image 內 CLI help 列出預設 read／bash／edit／write 與停用工具用的 `--no-tools`，現有 JSON 非互動 argv 無該停用選項。兩者不需新增權限旗標；這項靜態／CLI 核對不代表真 Copilot 或 Pi claim 已跑通。
4. 守護 fixture：`m5_realrh_r38_permissions_are_container_job_scoped`、`m5_realrh_r38_copilot_and_pi_keep_noninteractive_tools`，以及 `docker/tests/m5_realrh_permissions.py` 的真 job UID 隔離檢查。F-CHD12 舊期望不變；無 schema／migration 變更。完整 gates 與逐輪真模型 claim／inspect／doctor 證據位於 `target/m5-t1-realrh/`，未通過的階段仍不得宣稱放行。
5. R38 彩排 r2 的真 planner 將正常收尾誤標 `privileged_git_operation=true`，store 依原契約拒絕 `PlanReviewMissing`。依計畫 §8 的 privileged/irreversible 語意補 prompt：Core 在既有授權／gate 下執行且可回復的正常收尾，不因出現在 closing 清單就自動構成特權；實際高風險仍須如實標 true 與真 Plan review。新增 `m5_realrh_r38_normal_git_closing_is_not_automatically_privileged`，同時證明 high-risk Plan 沒有 review 仍無法採納；不改 adoption／risk 判定函式。
6. R38 彩排 r3 的 builder candidate 已採納，但 Plan 漏 `create_candidate_ref`，gate／review checkout 因沒有 live ref 而拒派。骨架依 inputs／outputs 預填必要的 `create_candidate_ref`、`form_ship_candidate` 與正常 `merge`，仍只取授權內操作；prompt 明列不能省略這些前置依賴、缺授權需回報，不能以 target tip 代替 candidate。`m5_realrh_planner_skeleton_keeps_candidate_ref_and_ship_prerequisites` 先紅後綠，驗真 store adoption 與不越權；domain／store／live-ref checkout 規則不變。

#### T1 CargoTest 環境與範圍（owner R39／編排者 R39-a，2026-11-15）

1. R39-a：僅 Container 部署的 CargoTest **test executable** 子程序移除 `GIT_OBJECT_DIRECTORY` 與 `GIT_ALTERNATE_OBJECT_DIRECTORIES`，讓各測試建立的 Git fixture 擁有自己的 object namespace。parent job、Cargo no-run build、builder／reviewer 的 attempt context 不變；UID、capabilities、state／Core objects 權限、離線 vendor 與 artifact digest 驗證不變。
2. R39(1)：Container 的 Cargo no-run build 與 test executable 均設定 `CARGO_INCREMENTAL=0`、`CARGO_PROFILE_DEV_DEBUG=0`、`CARGO_PROFILE_TEST_DEBUG=0`。profile 由 Cargo 實際生效的設定與 build 證據核對；不改 host／Windows 的環境。agent 子程序（與沒有 runner 的 shell gate）自 P12 起套用同一組設定，鍵值來源共用 `gate_runner.rs::container_cargo_pairs`（實作期修訂，見 §4.15a P12）。
3. R39(3)：CargoTest `required_environment` 可宣告 `scope=changed-crates`，不得與命令的 `--workspace`／`-p`／`--package`／`--exclude` 並用。Core 從該 job 的 Git candidate identity 取 base，以 `CARGO_GATE_BASE_COMMIT` 寫入既有 immutable launch env（required_environment 不得覆寫，含大小寫變體）；保持 wrapper 對全部 `THALA_*` 的既有拒絕規則。r5 真彩排發現原鍵誤觸此防線，新增 `m5_realrh_r39_scope_passes_wrapper_validation_and_persists_payload` 先紅後綠，經完整 wrapper 驗證與 payload 保存後才重跑新 claim。runner 以 base → launch commit 的 `git diff --no-renames --name-only -z` 和離線 `cargo metadata --no-deps --locked` 對應 workspace package，向 no-run build 加 `-p <name>`，測所有對應 executable。不猜測 crate 名稱、不用 branch 當下 tip 取代 candidate／base；缺 base、diff 或 metadata 失敗均拒絕。
4. 變更根 `Cargo.toml`／`Cargo.lock`、`.cargo/`、`rust-toolchain*`、`.thala/gates/` 時退回 `--workspace`。無 package 變更（含 docs-only／空 diff）、無法對應 package 的路徑（含移除的 package）同樣退回全 workspace；不以空清單判 Pass。只選直接變更的 package，跨 package 影響由維持全 workspace 的 ship-required integration gate 驗收。
5. `gate-scope.json` 記 requested／selection、實際 packages、fallback_reason、base／candidate 與 changed_paths，並寫 stdout。wrapper 將 scope 放入既有 `TerminalRecord.payload`／`JobOutcome::Completed.payload.gate_scope` 持久保存，inspect JSON 可查；文字報表與定稿 report.md 的量測明細亦列出。相容性修正（2026-11-15）：cohort report JSON 維持既有 `CohortReportView` 格式，不新增 `gate_scopes` 或其他頂層欄位，取代本點原先的 JSON additive 呈現描述；該型別的 `deny_unknown_fields` 維持不變。不改 domain wire contract、DB schema 或 migration。
6. repo unit gate revision 1→2，移除固定 `--workspace` 並加入 scope；integration.json byte-for-byte 不變。正式 m5-trial 的 gate 更新由編排者另依 break-glass 執行，本工作包只改本分支與拋棄式彩排。
7. 新增 M5 regression 驗證兩個 Git fixture 先洩漏、清除兩變數後隔離，container-only profile 環境、實際 Cargo 的選包／docs-only Fail／缺 base 拒絕、bootstrap 拒絕未知或衝突 scope，以及報表可見性。真 gate UID 仍不能讀 state 或寫 Core objects，另於彩排量測；F-CHD12 與全部 M1～M4 既有測試期望保留。無 schema／migration，符合 §5.7(e) 同 schema upgrade-image；真模型逐 stage 證據與 30 秒磁碟取樣另存 `target/m5-t1-realrh/`。

8. R6 真彩排的 unit 與 Sonnet review 通過，並在 full-workspace integration 內通過 F-CHD12 14/14；integration 仍因既有 M5 egress lifecycle fixture 的 zombie PID 斷言失敗，merge／Done 未完成。另一個已授權接線缺口是既有 domain terminal 轉換刻意清空 local gate payload；daemon `harvest` 只為通過 terminal 轉換的 Completed CargoTest 結果保留 wrapper 的 `gate_scope` 診斷，不改 domain、binding、result acceptance、exit-based verdict 或 schema。`m5_realrh_r39_scope_survives_core_harvest_and_inspect_without_changing_verdict` 以真 Core 收取、store 與 CLI inspect 先紅後綠，並保留 nonzero→Fail 與不相關 payload 丟棄的原行為。程序存活期間回收 adopted zombie 的修正不屬本輪已列授權，另列待 owner R40 裁決，未套用；不能將隔離診斷當作正式 gate Pass。


#### T1 完整容器 gate 修正（owner R40～R43，2026-11-15）

本節取代前述「R40 待裁決、未套用」的歷史狀態；R39 當輪 integration 不變的描述只適用該輪。本次仍以同 schema upgrade-image（§5.7(e)）交付，不改 schema、migration、domain、payload 或既有 gate 判準；正式熱升級另由編排者操作。

1. R40：僅 Linux Container CargoTest 的 test executable 捕捉迴圈，在主程式存活期間回收 wrapper 已收養且為 Z 的直接子程序。呼叫者必須為 nonce／invocation 相符的 session／process-group leader，main PID 必須是其直接子程序。永遠排除 main PID，只以 `waitpid(pid, WNOHANG)` 回收其他 zombie，不送 signal，不使用 `waitpid(-1)`；主程式狀態只由原 `Child::try_wait`／`wait` 採收。`test-support` 提供隱藏測試入口給 integration fixture，prod 不包含該入口；測試讀環境僅在 tests，遵守原 daemon lint。no-run build、WorktreeExec、harness、host／Windows 維持原行為。原退出後清理與 UID／nonce 防線保留。
2. R40 named regression：`m5_realrh_r40_capture_reaps_orphans_and_preserves_status` 驗 orphan 在 main 活著時消失，以及 exit 0／17／signal／timeout 的採收；`m5_realrh_r40_reaping_authentication_and_main_status` 驗錯誤 nonce、非 wrapper、錯誤 parent 拒絕，已為 zombie 的 main 仍由 `Child::wait` 採收 exit 23。既有 `m5_egr_capture_lifecycle_start_stop_status_stub` 斷言完全保留，須在新 image 完整掃描與真 gate 再驗。
3. R41：只改 `layout.rs::tests::owner()`，從 cwd metadata owner 改為既有 `platform::unix::current_uid_gid()`（euid／egid）。tempdir 歸執行測試的程序所有，不能因 checkout 屬不同 UID 而拒絕；八個原測試與全部斷言不變。F-CHD12 主 inventory 不追蹤非測試 helper，因此另以 `m5_chd12_r41_layout_owner.json` 登記 baseline／candidate 的精確 helper 文字與授權理由，新增 `m5_chd12_r41_layout_owner_helper_has_only_authorized_identity_delta` 綁定兩端 token。既有 F-CHD12 allowance／baseline／14 項測試不改，不新增寬鬆豁免。
4. R42：`docker/Dockerfile` 的共用 runtime-base 透過既有固定 Ubuntu snapshot 安裝 rsync，並建立 `/usr/bin/node -> /opt/node/bin/node`；prod、ci-release、ci-test 全繼承。skills 與 Pi SP2 原測試不改。靜態守護 `m5_realrh_r42_shared_runtime_has_rsync_and_system_node`，新 image 另驗真執行。
5. R43：`.thala/gates/integration.json` revision 1→2，命令追加 `--no-fail-fast`，仍全 workspace、locked、all-targets、ship_required。既有 parser 已支援，不改 parser／bootstrap 邏輯；G18 fixture 補 revision 與 split args 檢查，經真 Core bootstrap 驗證。正式 cohort gate 更新走既有 break-glass，彩排不裝凍結、不碰正式 state。
6. 交付驗收順序：本機五個 gates＋F-CHD12 → 新 prod image 的隔離 UID／離線 vendor／safe.directory 完整 `--no-fail-fast` 掃描零失敗 → 新真 haiku／sonnet claim 至 unit、review、integration、merge、Done。每輪 status／inspect／doctor 與 30 秒磁碟取樣留在 `target/m5-t1-realrh/`。未達 Done 不宣稱真端到端完成。


#### T1 真 gate 暫存目錄補修（第四輪實跑發現，2026-11-15）

1. R40～R43 image 的初次等效掃描 201/201、零失敗；真 claim R8 的 Plan、candidate、unit、Sonnet review 通過，真 integration 也通過原 egress lifecycle 與 F-CHD12 15/15，但完整 201 個 executable 另揭露 4 項 M5 fixture 失敗。原掃描的 TMPDIR 在 `/tmp`，未重現真 gate 的 `/claim/candidate-test/<job>/tmp` 與真 `/claim` mount，原成功證據只適用該環境，不能視為真端到端成功。
2. `thala-testkit/tests/m5_t0_fixture_cli.rs::Site::new` 是 M5 fixture helper；Linux 固定以 `/tmp` 建立自己的唯一拋棄式 run root，其他平台維持 OS temp。T0 CLI 對資料 mount 的 DB 拒絕守衛完全不變，不把 fixture DB 寫入 `/claim`。`m5_t0_site_safe_tmpdir_outside_job_data_mount` 用獨立子程序注入 job TMPDIR，驗 root 位於資料 mount 外且 material／seed／readback 仍通過；原測試斷言全部保留。
3. `docker/tests/wp14_regressions.py::_run_uid_daemon_root_suite` 是 M5 才新增的 UID／cleanup mock helper（固定 M4 baseline `e5a90d9` 沒有此函式）。只讓 driver 實際配置出的 TemporaryDirectory 樹繞過假 volume path 映射，其餘 `/state`／`/git`／`/claim`／`/releases` 映射照舊。新增 `test_m5_uid_root_suite_keeps_real_scratch_when_tmpdir_overlaps_mapped_root`，以暫存目錄 alias 重現前綴相撞，不觸碰 host 的 `/claim`。45 個 Python 測試通過，原 44 個 test body 的 AST 逐一不變；`wp14.py` 產品 driver、原 M4 Rust test 與期望均不改。
4. 依本工作包「途中新缺陷須修正並補 regression」範圍補修，無 schema／migration、M1～M4 測試期望或額外 M4 helper 差異。F-CHD12 原 allowance 不變，R41 唯一既有 helper 例外仍獨立精確綁定。新的零模型掃描須實際掛入 `/claim`，HOME／CARGO_HOME／TMPDIR 均放到該 mount；source、target、safe.directory 與固定 image／commit 仍逐一核對。完整零失敗後再開全新真 claim，R8 的 Fail／取消與磁碟樣本保留，不改寫為成功。

#### T1 高風險 plan review 派工與採納交易（owner R44，2026-11-15）

1. 停線診斷 R12：`PlanningRisk::is_high()` 五旗標任一為真且有效授權 `require_plan_review_on_risk` 時，Core 保存未採納 Plan，從已收取且 binding 為 Applied 的 planner 結果推導獨立 Reviewer job。使用既有 Spec input 與 seed digest 綁定完整 Plan／revision，stage identity 亦含完整 Plan digest；不新增 authority、persona、wire 變體或 schema。Reviewer 從 allowed_agent_models 經既有能力、tier、quota、budget、capacity 與 API fallback 排程（啟用 tier 規則時，以受審 planner 模型作比較來源，不等待尚不存在的 candidate builder）；獨立性相對該 Plan 的 planner：**一律排除 planner 原本的 agent model，不受 independence=None 影響**；再套用 DifferentHarness 等更嚴授權限制（R44 增量審查後的編排者裁決）。
2. Plan reviewer prompt 提供完整只讀 Plan、spec／workflow／授權與預填 `subject = Plan{plan, revision}` 的 JSON，模型只填 `verdict`（pass／fail）與非空 `reason`。harvest 精確比對 subject／revision 與 seed／stage binding；格式錯誤依既有 OutputInvalid recovery，不能產生 accepted Pass。Plan evidence 的 criteria／candidate surfaces 為空，不作為 candidate review 或最後 approval。
3. `validate_plan_review` 原守衛完全保留：只有 accepted、Reviewer、Pass、精確 Plan subject 可採納。缺 review 是正常可派工／等待狀態，不以 adoption error 提前返回；內容不一致、無效 gate／spec 等實際衝突仍受阻。**只有高風險且有效授權要求 review 的路徑**，decision 與 adoption 在同一 BEGIN IMMEDIATE 交易，先驗證才建立含 review id 的 PlanAdopted；失敗回滾 decision，重啟驗證完整內容並冪等重播，不先留下固定 id／None review decision。低風險，以及高風險但不要求 review 的路徑，完整保留 d138f8d 原採納函式內容與順序，包括 decision 先提交、採納中斷後仍保留該 decision 的 M4 契約。原 R44 無條件改成原子交易的實作已由本裁決取代；不得修改 M1～M4 測試期望。R12 拋棄資料不作手動 DB 修復。
4. Fail 採最保守的可前進路徑：退回同一 planner 模型，以原 Plan id 的下一 revision 修訂，prompt 帶 accepted Fail 理由；從既有 evidence 推導被 Fail 拒絕的 planner 產出 attempt 數（重送同 revision 亦計入），加上既有 planner retry count，達 authorization.retry_limit 時走既有 RetryExhausted／ResolveBlocked。根據計畫 §4／§8（Plan 不存 retry／位置、獨立審查）、§11 failure taxonomy（語意失敗不得換模型掩蓋）及 m1-spec §6 的 SemanticRepair／retry 上限。不存在獨立 reviewer 時走既有 NoEligibleAgentModel，不弱化守衛；持久 next-step 顯示「無可用 plan reviewer；請更新授權模型或模型可用狀態」。不派自審、不留下採納 decision，重啟仍可查詢；授權加入其他可用模型後下一 tick 可恢復派工，不新增狀態或格式。
5. 新增 R44 regression，先在未修產品程式取得 red，再驗高風險 review→Pass→採納→build、缺 review 無 decision、錯 subject／revision／verdict／accepted、Fail 修訂與上限、交易中斷與實際重開 SQLite 重播、低風險原路徑；M1～M4 原測試期望與 F-CHD12 allowance 不變。F-MIG9：不動任何 migration／schema、daemon-protocol／monitor-wire；既有 M2 evidence 表直接存 Plan subject。host gates 與真 image／彩排分開，後兩項由編排者接手。
6. R44 增量審查補驗：`m5_r44f_none_single_model_blocks_visibly_and_resumes_after_authorization`、`m5_r44f_none_multiple_models_selects_non_planner`、`m5_r44f_none_rejects_self_review_at_launch_and_evidence_adoption`、`m5_r44f_low_risk_invalid_plan_keeps_legacy_decision`。原 M5 無效 Plan 不留 decision 測試改以高風險且 accepted Pass 場景驗原子交易；M4 `c8_a_container_planner_harvest_interrupted_adoption_blocks_then_resumes` 原樣驗低風險中斷。既有 DifferentHarness regression 保留。
7. 前輪 ALL_GATES_OK 的證據限制：`scripts/gates.sh` 原 test gate 僅跑 `cargo test --workspace`；`wp14_planner.rs` 整檔為 `cfg(all(unix, feature = "test-support"))`，未啟用 feature 時是 **0 項測試**。因此該結果不能證明 M4 planner 契約通過。本機 test gate 改為 `cargo test --workspace --features thala-daemon/test-support --no-fail-fast`，run 保留完整輸出（不截成最後 40 行），指定 all gates 的紀錄必須可見 wp14_planner 的 12 項測試與通過結果。另跑使用者指定的無 feature 命令並如實標示 0 項，再以 `--features test-support` 實跑 12 項；F-CHD12 另外驗證，baseline／allowance 不變。完整啟用 feature 的首輪另揭露既有 `inspect::daemon_calls_only_runtime_writer_entry_points` 拒絕 R44 外置測試檔的 `launch_job` 呼叫；將 M5 檔案由 src 樹移至 `tests/m5_r44/plan_review.rs`，與既有 M5 外置模組一致，保留 cfg(test, unix) 及所有斷言，原 writer／open-path 守衛皆不改。完整 test 加 `--no-fail-fast` 保留每個 executable 的結果。此補修不碰 runtime／volume／憑證，不重建 image、不跑彩排。

#### T1 coverage R47（2026-11-16）：授權 gate 適用性與 workflow plan 展開

owner R47 依 §5.7(a)／J23 授權產品修正，不更動凍結、`.thala/gates`、schema 或 migration。計畫 §5.3 的 cross-validation 是同一 subject 的 N 份獨立 review；generate/select 是 N 個 candidate 與 selection evidence／Decision；§8.2 的 repo gate 定義不會擴大 claim 授權。

1. `plan.rs::applicable_plan_gates` 只以持久化授權與 spec 決定 gate 適用性。授權含 `FormShipCandidate` **或** `Merge` 時，原 ship-required 最新版 pin／machine_gate AC／來源歷史／防降版規則全部保留。兩者皆無時，排除 spec 未明確引用的 ship-required gate **全部歷史 revision**，避免骨架改釘舊版。spec 明確引用者仍適用，不以無 ship 授權跳過。daemon 骨架、domain 定義檢查與 store 採納共用此函式；原 `validate_plan_against_gates` 對直接呼叫者維持原契約。
2. `producer_stage_ids` 將 params 的 multiplicity 展開為穩定 stage id（保留原 role id，補 `-2`、`-3`，避開既有 role 名稱），不改 workflow identity。cross-validation 對應 `required_independent_reviews` 個 review stage；同一 review AC 的展開 stages 共用 evidence criteria，選模仍受既有 independence／tier／最新 evidence 規則約束。generate/select 對應 `generators` 個 generator stage，selector seed 含所有有效 candidate；推薦不等於採納，仍由正常 selection Decision 決定。
3. 無 ship 授權的根 claim 在驗收滿足後停在可說明的 `Blocked(NoLegalPath)`，不進 merge queue、不要求虛構 ship／merge receipt。計畫 §7.4 與現有 `DoneRecord` 要求真 merge，未定義無 ship 的成功結案；保守方案是由主 agent 在保存全部 evidence 後明確 Reject，**不能把 Reject 算成 Done 或 F-WF7 的 done spec input**。是否新增無 ship 的成功結案須 owner 另行裁決；本修正不新增結案變體或改寫既有 Done。
4. 一般 ship claim 的 gate、final approval、merge receipt 與 Done 契約保留；低風險／`SatisfyUntilDone` 的既有採納與執行路徑保留。守護：`m5_r47_*` 三種 workflow domain 流程、真 SQLite 採納、兩份獨立 review、三 generator／selection、歷史 gate revision 與有任一 ship 授權／明確 machine_gate AC 的反例；F-CHD12 原期望不變。新增 fixture 在 `crates/thala-daemon/tests/m5_r47/`，由真 planner 骨架驅動 domain；真 harness 證據另存工作包專用 target 目錄，不以 domain 測試代替 F-WF7／F-WF8 RC 實機證據。

**R47 熱切換證據邊界**：既有 `release install/promote` 只替換 `thala-core`（`release.rs`、`bin/thala-core.rs`）；`bin/thala-daemon.rs` 仍由原常駐 binary 執行 `launch.rs` 的 planner prompt 與 launch recheck。此修正包含該 daemon 的程式，故「manifest 相容／Core promote 成功」不能證明完整 R47 已載入。全新 image 真 harness 彩排與正式 J23 可執行性分開回報；未有 owner 核准且實測的 daemon 相容切換前，正式 J23 應列受阻，不得以換 image／改 frozen runtime／直接覆蓋 binary 偷渡。

**owner R49／R50（2026-11-16，取代上列第 1、3 點與熱切換停止點）**：coverage 一律走一般 ship／merge 到 Done；coverage 範本補 `form_ship_candidate`、`merge` 與 `AC-3`（machine_gate integration，ship candidate subject），claim／spec／budget 使用 `-v4b`。撤回 `applicable_plan_gates`／`validate_plan_for_authorization` 及無 ship 專用結案停點，daemon／store／domain 恢復原 gate 規則；產品差異只保留第 2 點的 plan 展開及派工、選模、收取接線。cross_validation 必須兩份獨立 review 後 ship；generate_select 必須三 generator、selection evidence 與 Decision，且只 ship 勝出者；satisfy_until_done 原路徑不變。以 `m5_r50_*` 與 `m5_r47_satisfy_*` 驗證 ship／integration／FinalApproval／merge receipt／Done；F-CHD12 不改原期望。R49 載入使用從 Thala 合併後 m5-trial 建出的 prod image，在兩張 cohort 之間且無 launched job 時由編排者執行 `thala-ctl upgrade-image`，隨後 rc_subset PASS 才恢復 cohort 驅動；不更動 release／promote 機制。上述原 R47 方案只保留歷史記錄，不代表目前產品行為。

**T1 修正包（owner 2026-11-16，B～E；R53 取代 Plan review 的 tier 解讀）**：A（R47／R50 workflow 展開）維持原交付。B：plan-review harvest 先驗 stage seed 的 Plan id／revision，payload 沒有 subject 時由 Core 補入；有 subject 而不符（含 null）仍為 OutputInvalid，不新增欄位。C（issue 35）：gate Fail 從既有 stdout／stderr 取 `test … FAILED` 與各 panic 首行／第一行訊息，套 m5 watch 的敏感值 scrub，最多 20 項且整個 findings JSON 不超過 2048 bytes，只存既有 `findings_json`；SemanticRepair 的 builder prompt 帶最近已收取 attempt 之 candidate／ship candidate 的 accepted Fail gate／review findings，不混入其他 stage 或舊 attempt。D（R53）：`m5_tier_exclusion` 對可解析到 `plan_review::plan_for_stage` 的 stage 直接略過 tier，仍由 `independent()` 排除 planner 並遵循授權獨立性；一般 candidate review 的 tier 規則保留。E：拋棄式容器實驗證明 `sharedRepository=group` 在 umask 077 下 HEAD／index 為 0640、Core gid，但 refs 為 0660；明確指定 `0640` 可使三者皆為 0640。建立 UID worktree 時在 trusted common config 設該窄化模式，私有 admin tree 與預建 per-worktree ref namespaces 設 Core group／setgid；Container UID lease 在 job 啟動前預建全部 256 個 object fanout 與 pack／info 目錄（共 258 個、Core group／setgid），避免 Git 在明確 0640 模式下清掉新目錄的 setgid 而讓 object 檔落入 job gid。新 root regression 必須用 Core 實際解析 commit object；Local UID ownership 保留原路徑；拒絕 symlink pointer／admin 與外部 gitdir。歷史授權原為「不修改 wrapper 量測路徑」，其量測範圍已由下列 2026-11-17 追認取代；C6、schema／migration、CHECK enum 與 `.thala/gates` 維持不變。新 image 的 schema-range／daemon-protocol／monitor-wire labels 必須與現役 image 相容。

**T1 修正包量測追認（編排者 2026-11-17 依 T1 修正包追認）**：精確追認 `eff3120` 的 `wrapper.rs::measured_head_tree` 與 `measure_worktree_as_current_uid` 接線：僅 Container 的 Builder 以既有 `objects_import::object_context` 取得私有 object context，對 `GIT_OBJECT_DIRECTORY` 執行 `validate_attempt_object_dir`，經 `context_env` 與有界 isolated Git `resolve_commit_with_context` 解析 `HEAD^{tree}`（逾時採既有 `object_import_timeout_secs`，至少 1 秒），再以該 tree 形成既有 build-location／BuildId。修復 builder 的新 HEAD 僅存在 attempt 私有 objects 時，仍可完成量測；不新增 context 來源或 admission 例外。gate、Reviewer、Local 保留原 `git.head_tree` 路徑，baseline digest／C6、schema／migration／enum、protocol／wire 與 `.thala/gates` 不變。既有具名 regression：`m5_fixpkg_repair_private_head_uses_validated_object_context`（私有 commit 可解析、Reviewer／Local 不採該 context、symlink object tree 拒絕）；授權對應 §13.5 第 68 列，不代表 RC 實跑或真 harness Done 已完成。

**T1 長行回饋遮蔽（2026-11-17）**：gate findings 每行保留至多 64 KiB；保留區與丟棄區的每個 byte 均經有界 PEM 串流辨識，BEGIN／END 可跨 reader buffer 或保留上限。碰到 PEM 的整行保守遮蔽，跨行持續至相同 label 的 END；缺 END、無效或超過 128 bytes 的 label 均持續遮蔽至該 stream 結束。stdout／stderr 各自維持狀態，敏感 token 仍先 scrub 再截斷 finding。具名 regression：`m5_fixpkg_scrub_*`，只用合成資料；findings 的 20 項／2048 bytes 與既有 prompt 邊界不變。

**E 彩排補強（2026-11-16）**：上述最初實驗使用 Docker 預設 capabilities，不能取代正式 hardened 設定驗收。正式容器只保留 CHOWN／DAC_OVERRIDE／FOWNER／KILL／SETGID／SETUID，沒有 FSETID；root 不屬 Core group 時，chmod 會靜默移除 setgid，導致原子重寫的 HEAD／index 仍落到 job gid。設定私有目錄時，重用既有 credential-isolated 子程序，以 root UID／目錄已綁定的 Core gid 執行 fchmod，並讀回確認 2750；父程序 credentials 不變，不新增 capability、不改既有量測函式或 wrapper／C6。root regression 必須在上述正式 capabilities 下執行，驗證父 credentials 不變、admin 與全部 fanout 的 setgid，以及 Core 解析非空 commit／其他 UID 與 symlink、外部 gitdir 拒絕。最初預設 capabilities 的綠燈不作最終真場資格。

**E 範圍窄化（2026-11-16）**：setgid 僅供私有 Git admin／object namespace 的原子重寫繼承 Core gid，普通 checkout 目錄維持 0750。不得把普通工作目錄改為 2750，否則新建 mode 0700 的輸出繼承成 02700，破壞既有安全輸出驗證。相同 hardened root regression 同時驗普通 checkout 0750、job 新建私密輸出 0700，及 Git admin／全部 fanout 2750、Core 解析 commit；不放寬任何 0700 斷言。

本次 J23 順序取代 R49／R50 的「合併後才開始建 image」：image 先從乾淨修正分支建好；bug claim 經 Thala merge 後核對 merged tree 等於 image 的 source tree，再正常 upgrade-image。若 target 新增其他內容使 tree 不同，重建相同 merged tree 的 image，不能略過比對。正式 rc_subset PASS 才恢復提交。彩排使用原 RC seed → side ref bug claim（H／S、AC-3）經 Thala merge → upgrade-image → 正式 v4c 範本（只換 ID prefix／移除 measurement_freeze）及 Copilot coverage 到 Done；Vertex 可用時加 Argon。issue 36 留後續版本。

**issue #40：重做結果 tree 與既有 candidate 相同（實作期修訂，owner R58，2026-11-17）**：`integration_repair` 讓 builder／generator 重做，若結果 tree＋base 與該 claim 既有 candidate 相同，candidate id 由 (claim, tree, base) 決定，`candidates` 的 UNIQUE 使 harvest 每個 tick 失敗，job 永遠停在 launched 並佔用併發名額。harvest 於身分計算後、建 ref 與寫 candidate 之前比對 facts 中既有 candidate 的 (tree, base)；相同時沿用既有 candidate，不寫新列、不建新 ref，改記 `CandidateNotRetained`（與 builder 沒有新 commit 同語意），job 照常收為 terminal、釋放名額，並計一次 builder 重試，重試用完走既有 `RetryExhausted`／blocked。不新增 DecisionKind／InterventionKind／CHECK enum，無 schema／migration 變更，不改 `.thala/gates`，M1～M4 測試期望不變。regression：`m5_r58_issue40_repair_with_identical_tree_reuses_candidate_and_counts_one_retry`（先紅後綠）。

**M5 出關整合修正包 P1：Core 迴圈（實作期修訂，owner R61，2026-11-17）**：依出關審查 B-01、B-06、B-10、B-11 修正。共同約束：不改 schema／migration，不新增 CHECK enum 值、DecisionKind、InterventionKind、`ProduceReason`／`Producer` 變體或 `ClaimFacts`／`ReconcileSummary` 欄位，不改 `.thala/gates`、daemon-protocol、monitor-wire；M1～M4 測試期望不變（F-CHD12 無新登記）。

1. **gate 失敗後無變更改派 gate 重跑（B-01，issue #38）**：`next_step.rs` 的 integration Fail 分支（criteria 迴圈）與 unit 等非 integration gate 的 Fail 分支（`producers_for_criterion`）在派 builder 之前先判 `gate_rerun_after_unchanged_builder`；三項全部成立才改派該 criterion 對應的 gate stage（integration 用 `StageInput::ShipCandidate`，需有 active ship；其他沿用 mapped stage 的既有輸入），reason 沿用 `stage_reason_for_facts`：(a) 失敗的 evidence 由 Gate 產生；(b) builder stage 最新 attempt 已結束，且最新結果依 harvest 同一個判定（`agent::harvest_acceptance`，含 job 仍為 current）為 Applied，outcome 為 Completed，並有對應該 attempt 的 `CandidateNotRetained`——harvest 改判 Failed（如 BranchMutation）或 HistoryOnly 的拒收輸出不算；(c) 該 decision 的序號嚴格大於這份 evidence 的 `evidence_seq`，查不到 evidence 序號時 fail-closed 回 builder。integration Fail 仍標 `ClaimNotReady`；首次失敗照舊先派 builder（IntegrationRepair）。gate 再失敗產生較新的 evidence，(c) 失效而回到 builder；無變更仍計一次 build 重試，build 重試數達上限而最新無變更晚於失敗時仍放行最後一次重跑，因此 gate 最多跑 1＋retry_limit 次，之後的 Fail 照舊 `RetryExhausted`。派工交易以 (claim, stage, contract) 為 job id、attempt＋1，evidence id 含 job attempt，`stage_process_unconfirmed_tx` 只擋未收取的同 stage job，故同一 candidate／ship 重派 gate 不被去重擋下。`ShipBlocker::IntegrationEvidenceFailed` 分支（`next_step.rs` 約 4889 行，只在 plan 釘了 ship-required integration gate 卻沒有對應 integration AC 時到達）未改：正式快照中 v4b 之後的 spec 都有 machine_gate integration AC，該情況由 criteria 迴圈處理。regression：`m5_exit_b01_unit_gate_fail_then_unchanged_builder_reruns_unit_gate`、`m5_exit_b01_integration_fail_then_unchanged_builder_reruns_integration_gate_then_ships`、`m5_exit_b01_gate_rerun_failing_again_returns_to_builder`、`m5_exit_b01_retry_limit_allows_last_gate_rerun_then_exhausts`、`m5_exit_b01_rejected_output_or_reviewer_failure_keeps_builder_repair`（`thala-domain/tests/m5_exit_gate_rerun.rs`）；真 Core：`m5_exit_b01_real_core_reruns_unit_gate_after_unchanged_builder`（`thala-daemon/tests/core_loop.rs`）。
2. **spec_issue 的回答入口（B-06，issue #41）**：`decision.rs::decision_for_answer` 對 `ApproveSpecChange{evidence}`＋`AnswerRecord::Disposition` 產生既有的 `FindingDispositionOverride`，finding 取該 evidence 中套用既有 override 後仍為 SpecIssue 的第一筆（與 `evidence_dispositions` 共用同一個取有效 disposition 的函式），所以多筆 spec_issue 要逐筆回答。找不到 evidence、已無 SpecIssue、或回答本身是 SpecIssue 一律 `AnswerNotApplicable`（不寫 decision）。`ApproveSpecChange`＋Approve 仍是 Unsupported（`s7_decide_mapping_table` 不動）。介入分類不變：非最終核准的 decide 預設計入，歸 SpecQuestionAnswer 須 owner 簽註。regression：`m5_exit_b06_spec_issue_answered_with_repair_dispatches_builder`（`thala-store/tests/m5_exit_spec_issue_answer.rs`，經 `request_answer`→`apply_answer_request`→重新載入 facts→推導出 builder）。
3. **未授權 closing op 在收取時判 OutputInvalid（B-11）**：`harvest.rs` 收取 planner 結果時（`invalidate_selection_output` 之後、組 evidence 與 candidate 之前），結果為 Applied＋Completed、payload 能解析成本 claim 的 Plan，且 `required_closing_operations` 含有效授權（latest 或 current，與 `adopt_planner_plan` 相同）`allowed_git_operations` 以外的操作時改判 `Failed(OutputInvalid)`，plan 不採納，走既有 SemanticRepair（同一模型、計一次 planner 重試）。payload 解析失敗的既有路徑（B-05）不變。regression：`m5_exit_b11_planner_unauthorized_closing_operation_is_output_invalid_at_harvest`（真 Core 收取）。
4. **builder prompt 的 repack 提示（B-10，issue #43）**：`launch.rs` 的 Container builder 提示改寫為：所有 commit 完成之前不得執行 repack 或 gc；要 repack 只能在最後一個 commit 之後用 `git repack -a -d -l`（`-l` 只打包本 attempt 的新物件，F-ISO13 (d) 不變），之後不得再建立新 commit。提示文字抽成 `CONTAINER_BUILDER_REPACK_HINT`；baseline 沒有測試比對原句。regression：`m5_exit_b10_container_builder_repack_hint_orders_repack_after_last_commit`。

**出關修正包 P2b：candidate ref 到期回收（實作期修訂，owner R62，2026-11-17）**：
1. **缺口（出關審查 C-01）**：`RecycleCandidateRef` 唯一的產生點是 `next_step.rs::closing_intent`，但 Core 的執行路徑（`run_git_operation_with_state`、`reconcile_git_operation`）對它不動作；claim 結案後也沒有任何回收。正式環境 `retention_secs`＝3600，generate_select 沒被選上的 generator ref 在結案 1 小時後就成為「無保留理由、無回收紀錄」。正式 `doctor --exit-gate` 因此判 `candidate_refs_unaccounted=5`、Fail，gc-readback 也跟著被拒。
2. **裁決**：owner R62 判定到期回收是 Core 的清理職責，不需逐 claim 授權。本包回寫 §11.4 第 5 點，作為 §17F.7「回收是一次 git 操作，寫入 SQLite，可查」的 M5 實作口徑。
3. **掛點**：`core_loop.rs::run_tick` 在 harvest 之後、`cleanup::run` 之前呼叫 `cleanup::recycle_expired_candidate_refs`，沿用該 tick 的 GitCli 與 now。這是獨立的 tick 步驟，不放進 `cleanup::run`，原因有二：一是它與 worktree／分支清理無關；二是 M3 既有 helper `assert_no_loss_no_orphan` 以 `cleanup_for_test` 驅動 DeleteBranch，且在以 retention 0 結案後斷言 GC 後仍可讀回產出（放進 `cleanup::run` 會讓 `crash.rs` 的 8 個 s17f_k* 測試失敗，又必須改 M3 helper）。回收步驟逐 ref 記錄錯誤、不回傳 Err，所以 `cleanup::run` 的 `?` 不會跳過它，它也不會擋住 `cleanup::run`。ReleaseSwitch 關閉期間（`git_effects_open`＝false）不寫意圖、也不執行 Git。
4. **選取與判定**：
   - SQL 只挑兩類 claim：一是「claim 已結案、`recycled_by` 為空、`retain_until_unix ≤ now`」的 ref 所屬 claim，二是有未完成回收操作的 claim。
   - 每張 claim 載入一次 store facts，以 `candidate_ref_recyclable` 判定。輸入與 `write::recycle_candidate_ref` 交易內的再判定相同：store facts、claims 表的父 claim 結案狀態、同一個 now。
   - 以下情形延後：另一張 claim 未收取的 job 仍以該 candidate 為輸入（`ClaimFacts.cleanup_candidate_references`，與 worktree 刪除依據相同）；同一 candidate 還有未完成的建立 ref 或 Resync 操作。
5. **操作與結果**：沿用既有 `RecycleCandidateRef` 種類、`candidate_refs.recycled_by` 欄位與 `write::recycle_candidate_ref`，不改 schema、不加 enum 值。操作的 `candidate` 指向該 candidate，`expected_source` 是建立時的 commit（CreateCandidateRef 取其 source，Resync 取其 receipt commit）；GitCli 以 `update-ref -d <ref> <commit>` 做 CAS 刪除。結果依刪除後的觀測決定：
   - ref 不存在：`Succeeded`。
   - ref 指向其他 commit：永久失敗（`candidate-ref-content-mismatch`），不刪除，之後也不再新增操作。
   - ref 仍指向原 commit：可重試失敗（`recycle-candidate-ref-retryable`），下一個 tick 以新操作重試，比照 DeleteBranch。
6. **中斷後接續**：以下三種中間狀態都不新增操作。
   - (a) 意圖已寫、Git 未執行：重放同一個操作（CAS 刪除，重放安全）。
   - (b) Git 已刪、結果未寫：觀測到 ref 不存在即記 `Succeeded`。
   - (c) 結果已寫、`recycled_by` 未登記：沿用同一個成功操作登記。

   未完成的操作會讓 exit-gate 因 `pending_git_operations` 無法 Pass。`process_claim` 不處理已結案 claim，所以收斂由本段負責。
7. **每個 tick 的成本**：一次 SQL。只有仍有已到期、未回收 ref 的已結案 claim 會載入 facts；回收完成後，留下的只剩被 evidence 引用而保留的 ref。載入量與既有 DeleteBranch 段每個 tick 已載入的 claim 數同量級（正式快照兩者都是 5 張）。可重試失敗（例如殘留的 ref lock）在排除前每個 tick 新增一列操作，與 DeleteBranch 的既有行為相同，列為已知限制。
8. **殘留本地分支（C-01 待確認項）**：不需要改產品。既有 `cleanup::run` 已對所有「worktree 已移除、分支還在」的 `thala/<claim>/*` 以 DeleteBranch 刪除，不論 claim 是否結案；分支已不存在時不寫操作。快照中 10 列 worktree 沒有刪除紀錄，與「刪除時分支已不存在」一致（未直接觀測 Git 端），正式 `doctor --exit-gate` 的 `residual_local_branches=0` 也與此相符。只報告、不刪除的情形限於兩種，本包維持現狀：分支被改指（`ExpectedTargetMismatch`，由既有 `s17f_delete_branch_permanent_ref_conflict_is_not_retried_and_reports_residual` 釘住），以及沒有 worktree 登記的前綴分支。
9. **未涵蓋**：
   - §17F.7 的 JEV 準確度驗證資料集引用（`CandidateRefRetainReason::ReferencedByJevDataset`），`candidate_ref_recyclable` 仍不判定，維持 Q-C5 的「M6 前」去向。
   - `closing_intent` 帶出的 `RecycleCandidateRef` 沒有 candidate 欄位，Core 仍不執行（即 §4.15a WP16 第 15 條的缺口二）；本包不改 `next_step.rs`。
10. **regression**（`crates/thala-daemon/tests/m5_exit_cleanup/core_loop_tests.rs`，由 `core_loop.rs` 檔尾以 `#[path]` 掛入；以 production `run_tick` 與 `exit_gate_view` 驅動，檔案型 SQLite＋真 Git repo）：
    - 先紅後綠（紅＝`run_tick` 不呼叫回收步驟，即修正前的 tick 行為）：`m5_r62_expired_unreferenced_candidate_ref_is_recycled_and_exit_gate_passes`（到期前保留、到期後回收、被 evidence 引用者保留、exit-gate 由 Fail 轉 Pass）、`m5_r62_recycle_resumes_after_core_restart_without_duplicate_operation`（三個中斷點）、`m5_r62_one_ref_failure_does_not_block_others_and_retries_after_release`、`m5_r62_repointed_candidate_ref_fails_once_without_deleting_or_retrying`。
    - 守護：`m5_r62_open_claim_candidate_refs_are_not_recycled`（直接呼叫回收步驟、now 遠在未來）；既有 `crash.rs` 34 項（含 s17f_k* 的 `assert_no_loss_no_orphan`）不改仍綠。

    本包無 schema／migration、CHECK enum、DecisionKind／InterventionKind、`.thala/gates`、daemon-protocol／monitor-wire 變更，也未修改 M1～M4 既有測試；對應 §13.5 第 76 列。



**M5 出關整合修正包 P2a（報表與量測；2026-11-17，owner R60／R63）**：

1. **A-01 Unobservable job 計價**：`facts/m5.rs::item_cost` 取預留上限改經 `jobs.reservation_id` 連到 `budget_ledger` 的 `reserve` 列（正式資料的 `reserve` 列 `job_id` 為 NULL，原以 `job_id` 查永遠落空，使 `unpriced_jobs` 誤計）。不改 schema；regression 以 reserve 不帶 `job_id` 的真寫入形狀驗證計入 `estimated_jobs`。
2. **A-02 簽收一致性稽核窗（R60）**：見 §6.4 第 6 點。`receipt_verdicts_in_window`／`audit_ops_receipts_scoped` 回傳窗內 mismatch 與窗外筆數；`receipt_verdicts`、`audit_ops_receipts`（既有簽章）維持原回傳型別，前者不分窗。報表文字附錄列「稽核窗外的簽收筆數」；`--format json` 的 `CohortReportView` 契約不變。`doctor` 的簽收比對（`cli.rs::store_doctor_entries`）比照同一稽核窗（編排者依 R60 同口徑裁決）：窗外簽收不產生 `OpsReceiptMismatch` 項目，窗內照報，無生效凍結時不分窗；doctor 不新增窗外筆數項目（不加 `DoctorKind`）。
3. **A-03 `exec decide` 最終核准後備對應**：Core 寫 decision 時沒有 `THALA_OP_ID`，`decision_clock.op_id` 為 NULL。`load_decision_kinds_for_actions` 在 `decision_clock.op_id` 直接對應之外，對沒有直接對到、帶 `--claim C` 的 `exec decide` op，找 claim C 上 `origin = main_agent_cli`、`decision_clock.op_id IS NULL`、`decided_unix` 落在 op 時刻（秒）起 60 秒內的 decision；結果唯一、且沒有其他 op 競爭同一 decision 才採用，否則維持未分類（fail-closed）。不改 schema、不加 DecisionKind／InterventionKind。
4. **C-02 (q) 判定放寬（R63）**：見 §7.2 (q) 與 F-ISO8。`finalize.rs::concurrent_routes` 改為逐路由檢查「認證視窗內與不同 UID job 重疊」，認證視窗取自 `report.parallel_windows`（與 (j) 同源）；`evidence_draft.rs` 為每條必要路由挑最小的重疊配對（認證視窗內優先），找不到時列缺口，只在認證視窗外找得到時輸出「注意 (q)」提示（finalize 仍擋下）。「另一個不同 UID 的 job」不限於必要路由，同路由不同 UID 的 job 亦可。

**出關修正：簽收前核對 host root（A-02，2026-11-17）**：ops hook 在能力握手成功後、送出 `ops receipt --op` 之前，以 `docker inspect` 讀目標容器 `/etc/thala` 的 bind 來源，必須等於目前 `$THALA_HOST_ROOT/config`（字面或 `realpath -m` 正規化後相同）。不相符、來源為空或 inspect 失敗，一律等同能力握手失敗：把 op_id 與 hash 記入該 host root 的 `ops.pending` 並讓原命令繼續，不簽收。原因：以另一個 host root 執行 `thala-ctl`（含 `thala-ctl build`、彩排與 host 端測試）而未指定 `THALA_CONTAINER` 時，預設容器名 `thala-runtime` 會讓 hook 簽進正式容器，在正式 DB 留下對不到正式 `ops.jsonl` 的簽收，且無法沖銷（`OpsReceiptMismatch`）。測試層同時要求會經 `thala-ctl` 主程式觸發 hook 的測試使用假 docker 並明確指定不存在的容器名；不新增 schema、enum 或 gate 變更。

**M5 出關整合修正包 P6：外連判定（實作期修訂，owner R64／R65／R66，2026-11-17）**：依出關審查 EGRESS 調查（v4 視窗 990 筆違規配對逐筆以容器內樣本找出實際持有 socket 的 UID）修正 (t)、F-EGR9、F-EGR13 的判定。共同約束：不改 schema／migration，不新增 CHECK enum 值、DecisionKind、InterventionKind 或 `EgressVerdict` 變體，不改 `.thala/gates`、daemon-protocol、monitor-wire；既有 `egress_verdict`、`container_egress_verdict` 與 `trial_sampler` 三個判定函式的簽章不變；未修改 M1～M4 既有測試。

1. **claude 遙測（F2）**：v4 唯一真正連到白名單外的是 claude CLI 自身的遙測（`http-intake.logs.us5.datadoghq.com`，1768 筆 ESTABLISHED 樣本全屬 claude job 的租約 UID）。image 的 runtime-base 內建 `/etc/claude-code/managed-settings.json`，內容 `{"env":{"CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC":"1"}}`（Claude Code 文件：Linux managed 設定檔優先序最高，`env` 不論 claude 如何啟動都生效；此變數關閉遙測、錯誤回報、自動更新等非必要流量）。prod、ci-release、ci-test 都繼承；目錄 root:root 0755、檔案 root:root 0444（與 `/etc/codex` 相同，`COPY --chmod` 會把新建父目錄標成 0444）。不改 `launch.rs` 的環境白名單。實際是否不再連 datadog、`claude -p` 是否正常，由編排者以 RC image 彩排確認。
2. **代理流量歸屬（F4）**：見 §9.3 第 6 點 (a)(b)(c)。
3. **docker 探針（F1）**：見 §9.3 第 9 點；三條判定路徑都套用。
4. **名稱關聯回溯上限（F5）**：見 §9.3 第 2 點。
5. **明確 owner 優先（F3b）**：見 §9.3 第 2 點。採用的解讀（編排者要求寫明）：「job 自身 UID 的樣本優先於 root 的已關閉連線樣本」只適用於 uid 0 且狀態為 `TIME_WAIT`、`FIN_WAIT1`、`FIN_WAIT2`、`CLOSING`、`LAST_ACK`、`CLOSE` 的樣本，理由是這些 socket 是同一條連線 close 之後由核心持有（v4 的 datadog 有 128 筆這類樣本，與 claude job 的 ESTABLISHED 樣本同五元組）；root 其他狀態（仍在使用）、缺 local_addr 的舊樣本、兩個不同 job、job 與服務 UID 並存，仍視為無法唯一歸因。服務 UID 的事件在容器層判定，即使落在 job 時窗內也不跳過。
6. **無明確 owner 的事件改對照各 harness 白名單聯集（R64）**、**容器層 daemon 白名單併入各 harness 白名單（R65）**：見 §9.3 第 2、7 點。聯集取自 store 的 `egress_resolutions`，不讀設定檔：finalize 與 evidence-draft 不帶設定，取 store 才能讓三個呼叫點與離線重放一致；限制是從未 launch 過 job 的 harness 不在聯集內。
7. **copilot 遙測（R66）**：copilot 白名單加入 `telemetry.individual.githubcopilot.com`。repo 不內建任何外連主機名（`generate-default-config.py --egress-allowlist` 只讀 host 檔），所以 repo 只回寫本規格；host 設定由編排者更新，且只對更新後 launch 的 copilot job 生效（launch 時寫入 `egress_resolutions`）。
8. **正式入口時窗（F9）與共用定義**：見 §9.3 第 8 點 (b)(c)。`finalize::trial_egress_window` 由 finalize、evidence-draft 與正式入口共用；`trial_jobs`／`TrialJob.job` 放寬為 `pub(crate)`。
9. **實作位置**：`thala-domain/src/trial.rs` 新增 `egress_verdict_with`、`container_egress_verdict_with`（原兩函式改為委派、行為除 F4 外不變）、`judgment_proxy_traffic`、`address_ip`／`address_port`（改為 pub）；`thala-daemon/src/trial_sampler.rs` 的歸屬（`event_owner`、依遠端位址索引樣本）、聯集、docker 探針、名稱關聯與三個判定函式；`cli_m5/egress.rs`、`cli_m5/report/{finalize,evidence_draft}.rs`。
10. **regression（先紅後綠）**：`crates/thala-daemon/tests/m5_exit_egress/mod.rs`（由 `m5_isolation_egress.rs` 掛入）8 項 `m5_p6_*`，以 v4 實際事件形狀建構，每項同時保留反例（白名單外第三方、job 自身 UID 連其他 harness provider、無代理事件的 provider TLS、job 持有的 2375 socket、區網主機的 2375、代理上游 socket 上的非 provider SNI 皆仍判 Violation／Bypass）；`m5_report.rs` 的 `m5_p6_f9_egress_verdict_cli_container_window_matches_finalize`；`m5_egress_verdict_cli.rs` 的 `m5_p6_r64_cli_unowned_peer_harness_host_is_clean`；`m5_dockerfile_lint.rs` 的 `m5_p6_claude_managed_settings_disable_nonessential_traffic`。既有 M5 測試 `m5_egr4_cli_job_dns_outside_resolution_match_still_violates` 依 R64 改寫：另一 harness 主機的兩案補上該 job 持有 socket 的樣本（仍判 Violation），無主版本移到上述新測試（判 Clean），`evil.example` 一案不變。
11. **離線重放**：以修正後的 `thala report --evidence-draft` 對正式快照複本與 v4 `egress-copy` 執行（未改產品的 8377d42 二進位在同一輸入與 round3 草稿 71/71 相同）：claude 54 Violation、pi 2 Violation／6 Clean、gate 7 Violation／2 Clean，容器 `[Clean]`，`judgment_proxy_bypass` 0；全部 63 個 Violation 的主機只有 datadog，遠端只有 34.149.66.165:443 與其 DNS。將 datadog 流量自輸入移除後 71/71 Clean（未修版仍 45 個 Violation）。正式入口 `trial egress-verdict` 對同一快照複本與 session `20261114112535-0004`：修正後只判凍結範圍內 71 個 job、容器 `clean`；未修版另判 6 個凍結前的 job，並寫入凍結前事件（copilot 遙測、`platform.claude.com`）造成的容器層 Violation 與 bypass。
12. **營運（不改 image）**：v5 install 時輪換擷取 session，正式入口不得餵 v5 之前的 session（EGRESS 調查 O-1；F9 已防止凍結前事件寫入，仍建議輪換）；彩排要開 JEV、讓探針、discovery、forge 輪詢落在 job 視窗內，並核對 managed settings 的效果。對應 §13.5 第 77 列。

**M5 出關整合修正包 P7：修復意見綁定（實作期修訂，R73 彩排實測，2026-11-18）**：共同約束：不改 schema／migration，不新增 CHECK enum 值、DecisionKind、InterventionKind、pub 型別或 `ClaimFacts` 欄位，不改 `.thala/gates`、daemon-protocol、monitor-wire；未修改 M1～M4 既有測試（F-CHD12 無新登記）。

1. **缺陷**：`prompt_contract.rs::append_repair_feedback` 只取「最近一次已收取的 builder attempt」與它產出的 candidate。builder attempt 沒有產出 candidate（沒有新 commit，或 #40 重做出相同 tree，記 `CandidateNotRetained`）時，下一次 attempt 的「最近一次」就是這個沒有 candidate 的 attempt，修復意見為空，整段 `# SemanticRepair` 消失。R73 的 #33：attempt 2 收到 review 意見、回報無變更；attempt 3～5 的 prompt 都沒有修復意見，builder 只看到原始目標，連續回報無變更直到 RetryExhausted。
2. **attempt 選取**：在本 claim、本 stage、persona 為 builder 的已收取 attempt 中，只考慮依既有 lineage 規則（`JobOutput`，或已採信的 Resync 邊回溯到 `JobOutput`）仍擁有至少一個 candidate 的 attempt，取最新一個；排序鍵（generation、attempt、result_seq、job ref）不變。沒有產出 candidate 的 attempt 不再蓋掉前一個 candidate 的修復意見；較新的 attempt 產出了自己的 candidate 時，舊 candidate 的意見照舊不帶入。
3. **evidence 選取（沿用 next_step 的同一套覆蓋規則）**：取該 attempt 的 candidate，以及 source 為這些 candidate 的本 claim ship candidate 上已採信的 evidence，Pass 與 Fail 都納入。依 spec 的每個 criterion、再依 subject 種類（candidate／ship candidate）分組，呼叫 `next_step::latest_criterion_evidence`：同一個 gate identity 或 reviewer identity 只取最新一份，較新的 Pass 蓋過舊的 Fail，較新的 Fail 取代舊的 Fail；留下仍為 Fail 者。分 subject 種類的理由：next_step 以單一 subject 判定一個 criterion（integration 用 ship candidate，其他用 candidate），兩種 subject 上的 evidence 互不覆蓋。對不到目前 spec 任何驗收標準的 evidence（harvest 依 spec 的 `MachineGate`／review AC 填 `criteria`，gate 沒有對應 AC 時為空），修正前也會帶入；這類 evidence 另成一組，以 `criterion = None` 呼叫同一個函式取最新（reviewer identity 依 workflow 的 independence 決定）。
4. **共用函式**：`latest_criterion_evidence` 由 `evaluate_criteria_with_diagnostics` 原本的 identity 分組抽出（gate 用 `gate:{identity}`；reviewer 用 `reviewer_evidence_identity`，cross_validation 依 independence 區分），criterion 判定改呼叫它，行為不變。共用的只有「同一 identity 取最新」這一步。prompt 不重跑 subject 選擇（current source／active ship）、surface／pin 適用性、待收取結果的 admission 與 history-only 排除，修正前也沒有。理由是這些判定依賴 live target tip（`derive_next_step` 以 live tip 覆寫 `merge_queue.current_tip`），launch 時的 facts 只有提示值；套用的話，tip 提示過期就會讓 ship gate 的意見消失。
5. **輸出**：`builder attempt:` 標出擁有這些 candidate 的 attempt（R73 情境下 attempt 3 的 prompt 標 `@1`）。JSON 形狀與 `feedback::scrub` 不變。範圍邊界不變：其他 claim、其他 stage、未採信、lineage 斷裂或循環、Imported 等其他 origin 的 candidate，以及他 claim 的 ship candidate，一律不取。
6. **既有 M5 測試調整（不在 F-CHD12 基準）**：`harvest.rs` 的 `m5_fixpkg_review_resync_and_ship_failures_reach_latest_builder_only` 原本以「較新的 attempt 已收取」作為不得帶入的反例，這正是 R73 的缺陷；改為正例（較新的 attempt 沒有 candidate 時三項 findings 仍在，`builder attempt:` 標原 attempt），反例改為「較新的 attempt 產出了自己的 candidate」，其餘七個反例不變。`m5_fixpkg_*` 的 fixture 依 push 順序補 `evidence_seq`：正式 store 每份 evidence 都有 `created_seq`，fixture 缺序號時 next_step 改以 evidence id 排序，會讓 `accepted_candidate` 預置的 Pass 蓋過測試加入的 Fail。這些測試的斷言不變。
7. **regression（先紅後綠）**：`crates/thala-daemon/tests/m5_exit_repairfb/prompt.rs`（由 `prompt_contract.rs` 以 `#[path]` 掛入），每個情境同時以純 facts 與經 SQLite 寫入再載入的 facts 驗證：
   - `m5_exit_p7_gate_refail_after_unchanged_builder_carries_latest_gate_findings`：gate Fail → builder 無變更 → P1 的 gate 重跑仍 Fail，帶最新那次 findings、不帶第一次的。
   - `m5_exit_p7_gate_pass_then_review_fail_carries_only_review_findings`：gate Fail → builder 無變更 → gate 重跑 Pass → review Fail，只帶 review 意見。
   - `m5_exit_p7_review_fail_survives_unchanged_builder_attempts`：review Fail 後 builder 連續三次無變更，每次 prompt 都帶 review 意見（R73 的情境）。
   - `m5_exit_p7_failure_without_spec_criterion_survives_and_is_superseded_by_pass`：`criteria` 為空的 gate Fail 在 builder 無變更之後仍帶入，同一 gate 較新的 Pass 蓋過它。

   紅：修正前前三項都因缺 `# SemanticRepair` 失敗（(c) 在第一次無變更之後失敗，之前的 prompt 修正前也有意見）。(a)(b) 的「不得帶舊 gate Fail」只在修正後才有作用，另以變異驗證：只跳過空 attempt、不取最新時 (a)(b) 失敗。第四項在修正前（空 attempt）與只按 spec 驗收標準分組的初版都失敗。
8. **未涵蓋**：builder 判斷 findings 與 spec 衝突、需要 owner 裁示時沒有回報管道，只能回無變更（R73 attempt 2 的 summary 即屬此情形），另開 issue 處理；真 Core 端到端（launch 後讀 `prompt.md`）未加。對應 §13.5 第 79 列。

**M5 出關整合修正包 P8a：外連判定（docker 探針正面證據、R84 口徑；實作期修訂，owner R83／R84，2026-11-18；編排者裁決同日）**：依 sol 對整合修正包的對抗審查（原文 `scratchpad/sol-review.md` 的 F1、F2，編排者存檔）、owner R83、R84 與編排者對 builder 判斷點的裁決修正。共同約束：不改 schema／migration（`egress_samples.socket_state` 沒有 CHECK 約束，`proto` 的 CHECK 本就含 udp），不新增 CHECK enum 值、DecisionKind、InterventionKind、DoctorKind、`EgressVerdict` 變體或 pub 型別，不改 `.thala/gates`、daemon-protocol、monitor-wire；`egress_suspect` 持久化欄位不變；未修改 M1～M4 既有測試（F-CHD12 無新登記）。

1. **缺陷（sol F1，R83）**：`trial_sampler::docker_probe_event` 只要事件符合探針形狀，且沒有 job 樣本持有該 socket，就豁免。job 或 gate 對閘道 2375 的短連線若在兩秒取樣間隔內結束，host 有事件、沒有任何樣本，就被當成 daemon 探針；閘道又是以 `/12～/30` 遮罩推算，並非當時實際閘道。
2. **R83 寫入端（編排者裁決 (a)：樣本先於封包）**：`container.rs` 的探針（M4 D-12）改用 `platform/unix_probe_socket.rs`（由 `container.rs` 以 `#[path]` 引入，`platform/mod.rs` 不改）。
   - **TCP**：以 UDP socket 對目標 connect（不送封包）問路由選定的來源 IP；先以埠 0 bind 一個暫時 socket 取得核心配發的臨時埠，關掉後以**明確的埠**把探針 socket bind 到同一個 `IP:port`（兩步之間埠被別人拿走就重試，最多三次），`getsockname` 得到本地 `IP:port`。樣本交給記錄器之後才非阻塞 connect、以 poll＋`SO_ERROR` 等待結果。被拒是正式環境最常見的結果，本地位址在 SYN 之前就已確定，與連線結果無關。路由選不出來源位址的目標送不出封包，直接略過。
   - **送出上限（sol 審查 F1）**：樣本時間（bind 之後、寫樣本之前取）到送出 SYN 不得超過 1000 ms（`container::DOCKER_PROBE_SEND_LIMIT_MS`）；寫樣本超過上限或用完本輪期限就不送、本輪回錯。
   - **握住本地埠到時窗結束（sol 審查 F1）**：明確埠讓核心設 `SOCK_BINDPORT_LOCK`，連線被拒或中止後埠仍綁在探針 socket 上（埠 0 的 bind 會在 socket 進入 CLOSE 時釋放）。未連上時以 `connect(AF_UNSPEC)` 中止連線嘗試（逾時的 SYN 不再重送；SYN_SENT 中止不送 RST），socket 仍 bind；連上者保持連線。兩者都留在行程內清單，直到樣本時間後 3000 ms（`DOCKER_PROBE_HOLD_MS`，涵蓋判定的 TCP 時窗 1500 ms 再加餘裕）才由 `probe_tick` 或下一輪探測關閉。探針 socket 不設 `SO_REUSEADDR`／`SO_REUSEPORT`：握住期間其他 socket（不論 UID）明確 bind 該 `IP:port` 會得到 `EADDRINUSE`，connect 的自動配發也會跳過 bind 佔用的埠，時窗內同一個來源 `IP:port` 只可能是探針本身。
   - **DNS**：啟動 `getent ahosts host.docker.internal` 之前記一筆時窗樣本；記錄之後重查本輪期限，已用完就不啟動 getent、本輪回錯（sol 審查 F4，與 TCP 路徑相同）。
   - **定期探針**（`probe_tick` 每 `docker_probe_secs` 起的背景執行緒）：記錄器每筆樣本各自以 `open_checked`（可寫）開啟 store、寫入 `egress_samples`、關閉，不在 connect／poll 或 getent 期間持有維護共享鎖；store 已請求維護（`release::maintenance_requested`，熱升級等）時不開連線。寫不進去（維護中、store 打不開、忙碌逾時）就不送該封包、本輪回錯，`DockerApiReachable` 閘門維持前值、下一輪重試（builder 的選擇，裁決只要求先寫後送）。判定時探針樣本因此一定比 host 事件早存在。寫樣本若用掉本輪期限，也不送 SYN。
   - **preflight**（store 尚未開啟）：樣本放進行程內緩衝，由第一輪 `tick_runtime` 的 `container::probe_tick` 以主連線補寫；寫入失敗留在緩衝、下一輪再寫。daemon 重啟後 preflight 那一輪的探針事件也有證據。
   - 樣本欄位見 §9.3 第 9 點。
3. **R83 判定端**：`docker_probe_event` 改為形狀相符且有正面對應才豁免（§9.3 第 9 點），job、gate、容器層三條路徑共用。TCP 要本地 `IP:port` 與遠端完全相同，且事件落在 `[樣本時間, 樣本時間 + 1000 ms（送出上限）+ 500 ms]`（sol 審查 F1：不往前延伸；容差 500 ms 與代理事件對 host 事件的容差相同）；DNS 拿不到本地埠只看時間，時窗是 `[樣本時間 − 2000 ms, 樣本時間 + 3000 ms（探針期限）+ 2000 ms]`，理由見 §9.3 第 9 點。不再用 `/12～/30` 推算閘道；探針也會連 `getent` 解析出的位址，對到樣本即豁免。job 的租約 UID 持有該 socket 時照舊不豁免。
4. **R83 讀取端逐一核對**：`thala_domain::trial::docker_probe_sample`（job 為 None 且 `socket_state` 為兩個探針值）辨識探針樣本。
   - `trial_sampler`：探針樣本不放進歸屬用的樣本索引；否則 uid 0 的探針列會把 job 持有的 socket 判成無主，擴散到其他 job。
   - domain：`container_egress_verdict_with` 的 UID 判定略過探針樣本；`egress_verdict_with` 的 `NoSamples` 只看該 job 自己的樣本，探針樣本不影響。
   - J13：第 12 項（取樣器）不以探針樣本證明取樣器在運作。
   - finalize、evidence-draft、正式入口與報表：都經 `trial_sampler` 的三個判定函式讀樣本。
   - 其他：`docker/tests/m5_codex_rc.py` 只取 `job_id` 非 NULL 的樣本；testkit 只寫入、不判定。
5. **R84 口徑**：owner 原話是「直接開放，thala 用 docker 只是為了易於部署，沒有要隔離模型外連，否則光是很多 TDD 就沒辦法測了。」範圍是模型外連整個不擋出關。domain 新增 `docker_api_target`（遠端埠 2375／2376）、`host_protection_violation`、`disclosed_egress`、`egress_verdict_blocks`、`egress_history_blocks`，定稿鎖、正式入口、evidence-draft 與 doctor 共用。判定結果只帶遠端位址、沒有容器端位址，無法核對「容器所在網段的閘道」，所以 host 保護類目標只看埠，較寬、寧誤擋（編排者接受）；對到探針樣本的事件在判定前已排除。定稿鎖 (t) 的分類（`finalize::lock_blockers_and_disclosures`；`lock_blockers` 簽章不變）：
   - **只揭露，不擋**：job 或容器層不含 docker API 目標的 `Violation`，重算與歷史判定都算。定稿成功時列在報表文字的「外連揭露」段，沒有時寫「無」。
   - **仍擋**：
     - 含 docker API 目標的 `Violation`（blocker 標「host 保護違規（docker API）」與目標）；
     - `JudgmentProxyBypass`：它保護的是 JEV 金鑰不外流（judgment UID 繞過容器內代理直連，或 provider 端點的連線對不到放行代理事件），不屬於模型外連（編排者裁決）；
     - 證據缺漏：`NoHostEvidence`／`NoSamples`、缺檔、摘要對不上重算或 host 事件；
     - 歷史中的 host 保護違規、代理繞過，以及無法以同一 job（或容器層）任何可揭露 `Violation` 解釋的 `egress_suspect`。歷史黏著性保留，後來的 `Clean` 不得洗除。
   - **(q) 的 F-EGR9**：改為每條必要路由至少一個 job 的外連證據完整、與摘要相符且不擋定稿。
   - **blocker 字面**：證據缺漏、摘要不符等原有情形沿用 R84 之前的字面（`(t) job …@… egress evidence is not Clean or does not match`、`(t) F-EGR13 container egress evidence is not Clean or does not match`、`(q) F-EGR9 missing Clean trial harness evidence`），因為 `docker/tests/m5_t0_blockers_evidence.py`（F-T0-3）逐字比對。含 docker API 目標時改為 `(t) job …@… host 保護違規（docker API）：<目標>`，容器層為 `(t) F-EGR13 容器層 host 保護違規（docker API）：<目標>`。
   - **T0 blocker 證據腳本**：`m5_t0_blockers_evidence.py` 的 `t-violation` 原以容器層白名單外的 TLS（`t0-forbidden.invalid`）當反例，R84 後只揭露、不再擋 (t)。改用仍阻擋的容器層 docker API 目標（`198.51.100.99:2376`，無 SNI、沒有探針樣本），預期訊息改為上述 host 保護字面，字母仍為 (t)。
6. **evidence-draft 與正式入口**：
   - evidence-draft 的文字輸出把非 Clean 判定分成「揭露 (t)」與「阻擋 (t)」兩類。
   - `trial egress-verdict` 的輸出另加 `disclosed` 與 `blocking`，錯誤訊息區分「只有揭露的模型外連」與「含擋出關項目」。`blocking` 涵蓋本次判定、各 job 的歷史 suspect，以及與 finalize (t) 同一範圍（生效凍結安裝之後到現在；沒有凍結時全部）的容器層歷史判定（job 為 None），兩個入口對同一筆阻擋事實給出相同答案（sol 審查 F3）。
   - **退出碼不變（編排者接受）**：任何非 Clean（含只需揭露者）仍退出 3；另外 `blocking` 非空也退出 3（本次全 Clean、只有容器層歷史阻擋的情形，編排者裁決「退出碼跟著 blocking 走」）。`thala-ctl m5 egress-verdict` 以 3 印 `REFUSED`；`m5_egress_verdict_cli`、`m5_gate_egress_cli`、`m5_egress_verdict_scripts`、`m5_egress_capture_scripts`、`m5_report` 共 18 處斷言依此判讀。改為只依 `blocking` 決定退出碼，會讓這些呼叫端與既有彩排誤判。是否擋出關以定稿鎖 (t) 為準。
   - **正式用法（編排者裁決）**：`trial egress-verdict`、evidence-draft 與 finalize 都在試跑結束、daemon 安靜（沒有 active job、最後一輪探針已完成）之後才判定；試跑中途執行只供觀察，不作出關依據。
7. **doctor（R84 的一部分，編排者裁決）**：正式入口照舊為有模型外連的 job 寫 `egress_suspect`（持久化欄位不變，`m5_codex_rc.py` 照樣讀得到）。改的是 `isolation_run::store_derived_doctor_entries` 推導 `UnexpectedEgress` 的嚴重度：
   - 本筆判定是 `Violation`／`JudgmentProxyBypass` 時依本筆分類：含 docker API 目標的 `Violation` 與代理繞過維持 `error:` 明細，其他 `Violation`（模型外連）改為不帶 `error:` 的明細；
   - 本筆判定不是違規（suspect 由歷史黏著而來）時，依同一 job（或容器層）的全部歷史判定：有 host 保護違規、代理繞過或無法解釋的 suspect 才是 `error:`。
   - 嚴重度沿用現有慣例：`doctor --strict` 只以 `error:` 開頭的明細拒絕，其他 DoctorKind 的非 error 項目都不帶前綴；未新增 DoctorKind。
   - 結果：`upgrade-image`／`rollback-image` 的 `doctor --strict` 閘門不再被模型外連擋下，docker API 目標仍擋。`doctor --exit-gate` 只看四個清理數字與 active job，本來就不讀 doctor 項目，兩種情形都照樣通過（regression 一併確認）。
8. **codex RC 驗收對齊 R84（編排者裁決）**：`docker/tests/m5_codex_rc.py` 的 `evaluate_egress_verdict` 改為每個 job 與容器層都沒有擋出關的判定即通過：`clean` 或不含 docker API 目標的 `violation`（只揭露，列入 evidence 的 `egress_disclosed`）；含 docker API 目標的 `violation`、`judgment_proxy_bypass`、`no_host_evidence`／`no_samples` 仍判失敗；`egress_suspect` 為真時本次判定必須是可揭露的 `violation`（單一 session 的報告沒有歷史可解釋 suspect）；另讀正式入口輸出的 `blocking`，非空即判失敗（新斷言 `egress_verdict_no_blocking`，涵蓋歷史黏著的 docker API 違規、代理繞過與容器層歷史；缺欄或格式不符 fail-closed，sol 審查 F2）。斷言名稱沿用 `egress_verdict_each_job_clean`／`egress_verdict_container_clean`，意思是「沒有擋出關的判定」。self-test 的反例改用 docker API peer，另驗模型外連只揭露。以 `rg` 檢查其他驗收腳本與測試：消費外連判定、要求全部 clean 的只有 `m5_codex_rc.py`（與其 `m5_rc_regressions.py`、`m5_rc_scripts.rs` 的真 CLI 測試）及 T0 blocker 證據腳本（第 5 點）；`thala-ctl m5 egress-verdict` 依退出碼印 `REFUSED`，退出碼不變；其餘 `docker/tests` 腳本不讀外連判定。都不在 F-CHD12 基準。
9. **sol F2 與 #45 在 R84 下不必修**：
   - sol F2：JEV DNS 豁免忽略已知 job owner，並行查詢會被誤認為代理流量。
   - #45：擷取邊界。
   - 不必修的理由：兩者的後果都是真實 job 流量被當成合法代理流量，或落在擷取邊界外而漏判外連。R84 後模型外連本就不擋出關，漏判只是少一筆揭露，不會讓不該出關的版本出關。JEV DNS 的目的埠是 53，不是 host 保護類目標；docker API 等 host 保護判定不經這兩條路徑。
   - 日後若恢復外連隔離（M6 的 host 層 egress allowlist），再依 sol F2 的建議修法處理：已知 job／judgment UID 的歸屬優先於時間豁免，DNS 豁免需要代理 owner 的正面證據。
10. **regression（先紅後綠）**：紅：只把 `crates/*/src` 還原到 `8c79448`、測試保留時，`m5_exit_egress` 的四項 `m5_p8a_r83_*` 失敗（形狀相符、沒有探針樣本的事件被豁免成 Clean；探針列把 job 持有的 socket 擴散到 job-2），`m5_report` 的三項 `m5_p8a_r84_*` 與定稿外連揭露段斷言失敗（模型外連擋 (q)(t)；docker API 缺 host 保護字面；正式入口沒有 `blocking`、容器歷史阻擋時退出 0），`m5_fault_gate` 的 doctor 測試失敗（`doctor --strict` 退出 3），codex RC 真 CLI 測試失敗（舊入口沒有 `blocking`，fail-closed）；codex RC 的 Python 新測試對舊驅動器失敗。src 內單元測試以變異取紅：探針改回埠 0 bind（被拒後埠被釋放，`AddrInUse` 斷言失敗——證實明確埠才握得住）、先送 SYN 後寫樣本、拿掉送出上限、拿掉 DNS 記錄後的期限重查、J13 不排除探針樣本、domain 容器層不排除探針樣本、doctor 一律 error，各自讓對應測試失敗。綠：上述測試與相關既有套件全部通過。
   - `crates/thala-daemon/tests/m5_exit_egress/mod.rs`：
     - `m5_p8a_r83_probe_shaped_traffic_without_probe_sample_is_not_exempt`：sol 的反例。同一事件有 job 樣本時判違規，移除樣本後仍不得放行；DNS 與容器層同。
     - `m5_p8a_r83_probe_samples_exempt_only_matching_tcp_and_dns`：本地埠、遠端、探針時窗差一項就不豁免；樣本寫入較慢、SYN 晚到但仍在探針期限內者照樣豁免。
     - `m5_p8a_r83_probe_samples_never_attribute_or_flip_no_samples`：探針樣本不讓 job 持有的 socket 擴散到其他 job，也不翻轉 `NoSamples`。
     - `m5_p8a_r83_same_five_tuple_outside_probe_window_is_not_exempt`：sol 審查 F1 第二輪的反例。探針結束後時窗外重用同五元組、沒有 job 樣本，job、gate、容器層三條路徑都不豁免。
     - 既有 M5 測試 `m5_p6_f1_docker_probe_is_daemon_traffic_in_every_path`（不在 F-CHD12 基準）改為先寫入探針樣本再斷言豁免，反例不變。
   - `container.rs` 單元測試：
     - `m5_p8a_r83_probe_connect_keeps_local_address_when_accepted_or_refused`：連上時本地位址等於對端看到的來源位址；被拒時也有非 0 的 IP 與埠。
     - `m5_p8a_r83_probe_records_each_sample_before_sending_syn`：記錄樣本當下 listener 還收不到連線；被拒者也留樣本；記錄器失敗時不送 SYN、整輪回錯。只連 loopback 的測試埠。
     - `m5_p8a_r83_store_recorder_writes_each_sample_synchronously`：定期探針的記錄器回來時樣本已在 store 檔；store 打不開時回錯。
     - `m5_p8a_r83_held_probe_socket_blocks_port_reuse_until_released`：連線被拒後握住期間，其他 socket bind 同一個本地 `IP:port` 得到 `EADDRINUSE`；到期關閉後才可以（loopback）。
     - `m5_p8a_r83_tcp_probe_not_sent_after_send_limit`：寫樣本超過送出上限時不送 SYN。
     - `m5_p8a_r83_dns_probe_not_started_after_slow_evidence_write`：sol 審查 F4，記錄 DNS 樣本後已逾期限時不啟動 getent。
     - `m5_p8a_r83_parked_preflight_samples_survive_failed_flush`、`m5_p8a_r83_probe_tick_writes_parked_probe_samples`：preflight 緩衝。
     - 既有 `s17c_6_tcp_probe_detects_a_reachable_docker_api_port` 不改；`tcp_probe` 在 Linux 改走同一套 bind＋connect。
   - `thala-domain/src/trial.rs`：`m5_p8a_r84_host_protection_and_disclosed_egress_classes`（含 `egress_verdict_blocks`、`egress_history_blocks`）、`m5_p8a_r83_docker_probe_samples_are_not_uid_or_job_samples`。
   - `cli_m5/trial_preflight.rs`：`m5_p8a_r83_docker_probe_samples_do_not_prove_sampler_alive`。
   - `isolation_run.rs`：`m5_p8a_r84_model_egress_suspect_is_not_error_level_doctor`。
   - `crates/thala-daemon/tests/m5_fault_gate.rs`：`m5_p8a_r84_model_egress_suspect_does_not_fail_doctor_strict_or_exit_gate`（以 daemon 每輪的方式由 store 推導 `daemon-doctor.json`，跑真 `doctor --strict` 與 `doctor --exit-gate`）。
   - `crates/thala-daemon/tests/m5_report.rs`：
     - `m5_p8a_r84_model_egress_is_disclosed_not_blocking_finalize`：evidence-draft → 定稿不擋 → 正式入口先寫歷史判定 → 定稿仍不擋 → 偽造摘要仍擋。
     - `m5_p8a_r84_docker_api_egress_still_blocks_finalize`：job 持有、容器層無主、只在歷史、`NoSamples` 四案。
     - `m5_p8a_r84_container_history_is_consistent_between_cli_and_finalize`：sol 審查 F3。容器層 docker API 歷史＋本次全 Clean：正式入口列入 `blocking` 並退出 3，定稿擋 (t)；一般模型外連的容器歷史：兩邊都只揭露。
     - `m5_report_cli_finalize_writes_manifest_from_store_facts` 加斷言：定稿報表含外連揭露段。
   - codex RC：`m5_rc_regressions.py` 的 `test_m5_wp18_codex_rc_third_party_peer_verdict_is_disclosed_not_failed`（原 `…_fails_and_is_recorded` 依 R84 改寫）、`test_m5_wp18_codex_rc_docker_api_peer_verdict_fails_and_is_recorded`、`test_m5_wp18_codex_rc_container_docker_api_verdict_fails`、`test_m5_wp18_codex_rc_history_blocking_with_model_violation_fails`（sol 審查 F2）、`test_m5_wp18_codex_rc_missing_blocking_field_fails_closed`；`m5_rc_scripts.rs` 的真 CLI 測試改名為 `m5_wp18_codex_rc_egress_verdict_real_cli_third_party_disclosed_docker_api_fails`。
11. **限制與營運**：
   - **舊 session**：升級前的 session 沒有探針樣本，重放時探針流量會判為無主的 docker API 連線。v5 install 時輪換擷取 session（同 P6 第 12 點）。
   - **只看埠**：host 保護類目標只看埠，模型連到外部主機的 2375／2376 也會擋。
   - **探針受 store 影響**：定期探針的樣本寫不進 store 時該輪不送封包，`DockerApiReachable` 那一輪不更新；store 若持續無法寫入，D-12 的定期偵測實際停擺，只留 log（證據 fail-closed、偵測 fail-open）。preflight 不受影響（照舊探測、樣本暫存）；preflight 那一輪若 daemon 在第一次 tick 前異常結束，緩衝中的樣本遺失（store 是 append-only，事後無法補）。
   - **連線路徑改變**：preflight 與定期探針都改為先 bind 路由選定的來源 IP 再 connect，路由選不出來源的目標直接略過；wp4a1 的「可連 docker API 被偵測到」需在 RC 彩排一併確認。
   - **實機核對（編排者負責，RC 彩排以新 image 與新擷取 session 執行）**：`docker-probe` 樣本的 `local_addr` 等於 host JSONL 的 `container_addr`；DNS 時窗涵蓋 `host.docker.internal` 事件；wp4a1 仍偵測得到可連的 docker API。

   對應 §13.5 第 80 列。

**M5 出關整合修正包 P8b：skip_cap 凍結範圍、R63 repo 範圍、R62 回收時機（實作期修訂，sol 對抗審查第二輪，2026-11-18）**：共同約束：不改 schema／migration，不新增 CHECK enum 值、DecisionKind、InterventionKind、pub 型別或 `ClaimFacts`／`CohortReportView` 欄位，不改 `.thala/gates`、daemon-protocol、monitor-wire，`uid-recheck.json` 與 `egress/summary.json` 的形狀不變；未修改 M1～M4 既有測試（F-CHD12 無新登記）。

1. **skip_cap 只計目前凍結（基準即存在的缺陷）**：`load_cohort_issue_events` 載入全部凍結的事件，`report.issue_events` 原樣放入報表；`finalize_blockers` 的 (h) 原本只篩 `kind == Skip`，v4 作廢後重新凍結 v5，v4 的一次 skip 加上 v5 合法的一次 skip 就得到 `(h) skips=2 > 1`，重新凍結也清不掉歷史事件。修正：(h) 只計 `event.freeze == 目前凍結的 freeze_digest` 的 skip（與 `signoffs.rs` 的 skip 簽註缺口同一範圍）。歷史事件不丟：`report.issue_events` 照列全部凍結的事件（JSON 契約不變）；文字報表（`render.rs`）把作廢凍結的事件列在對應的「作廢 cohort」之下並標明不計入本次 skip_cap，「issue 事件」段只列目前凍結的事件，兩者都對不到的事件照列並標出所屬凍結。
2. **R63 的 (q) 限凍結 target repo（sol 審查 F1）**：`load_parallel_windows` 從整個 store 依 repo 建立視窗，原本的 `certified_windows_ms` 只看 `certified` 就化成純時段，`concurrent_routes` 之後只比時間，其他 repo 的認證視窗可替目標 repo 的重疊背書。修正：`finalize.rs` 新增模組內型別 `CertifiedWindows`，`CertifiedWindows::for_freeze(視窗, 凍結, trial_jobs)` 是 finalize（取 `report.parallel_windows`，與 (j) 同源）與 evidence-draft（取 `load_parallel_windows`）共用的轉換入口：只收 `certified && repo == freeze.target_repo` 的視窗，保留視窗的 repo 與根 claim 集合；`trial_jobs` 另讀 `claims.root_claim_id`，作為每個試跑 job 的根 claim。重疊判定（`overlap_in_certified_window`／`isolated_overlap`／`concurrent_routes`）要求整段重疊落在某個目標 repo 視窗內，且兩個 job 都是試跑 job、根 claim 都屬於該視窗；查不到根 claim 一律不成立。evidence-draft 的「不限視窗」提示改用 `without_time_limit()`：不限時段，但仍只認目標 repo 的試跑 job。根 claim 的檢查在一致的資料下由 repo 與時段即可推得（視窗成員取自同一組 job 區段），屬防禦性檢查；`uid-recheck.json` 不新增欄位，根 claim 由 store 依 job 查得。
3. **R62 回收不得早於 worktree 刪除標記（sol 審查 F2）**：`worktree_condition` 的 output_preserved 要求已採信的 builder 產出仍有 `recycled_by IS NULL` 的 candidate ref。結案、ref 到期而產出它的 builder worktree 仍為 Created（例如舊 runtime instance 的 job 尚未確認退出，daemon 停機或升級超過正式 `retention_secs`＝3600 秒）時，Core 的 tick 若先回收 ref，之後的 worktree 清理永遠得到 `OutputNotPreserved`，worktree 與 builder 分支永久殘留。修正：`core_loop.rs` 的 `cleanup::recycle_candidate_ref_once` 在 `used_by_live_job` 之外加判 `output_worktree_pending`——facts 中以此 candidate 為產出（已採信看 `accepted.by_job`，未採信看 lineage 的 `JobOutput`，與 `worktree_condition` 的 outputs 相同）且尚未持久標記 Deleted 的 worktree 存在時，視為不可回收。沒有登記 worktree 或 candidate 不在 facts 時不延後。延後期間：沒有未完成的回收操作時不新增；有未完成的操作時只觀測不重放（ref 仍在記可重試失敗，已刪則記成功但不登記 `recycled_by`，store 的 output_preserved 仍成立），worktree 標記刪除後照常回收或沿用成功操作補登記。不改 `candidate_ref_recyclable`、`worktree_condition` 與 store 交易內的再判定。
4. **(j) 同樣限凍結 target repo（編排者裁決，與 (q) 一致）**：`finalize_blockers` 的 (j)「無任何 certified 並行視窗」原本不分 repo，`report.parallel_windows` 含 store 內所有 repo 的視窗，其他 repo 的認證視窗可讓 (j) 通過。修正：(j) 只認 `certified && repo == freeze.target_repo` 的視窗；報表的 `parallel_windows` 照列全部視窗（JSON 契約不變）。
5. **已知限制（裁決不修）**：
   - **exit-gate 看不到卡在 `OutputNotPreserved`（或其他原因）的 worktree**（編排者裁決列為已知限制）：`orphan_worktrees` 只數未登記的目錄，`residual_local_branches` 排除仍有有效登記的 worktree 分支（`cli.rs::add_live_doctor_counts`），`mark_eligible_worktrees_deleted` 判 Keep 時也不寫 doctor 項目；已結案 claim 的 worktree 卡在 Created 時，`doctor --exit-gate` 不會揭露。本包之後 ref 不會再先於 worktree 被回收；產出 ref 因 worktree 未刪而延後回收時，到期的 ref 計入 `candidate_refs_unaccounted`，間接揭露。其他原因卡住、且沒有到期 candidate ref 的 worktree 仍無揭露。
   - **R85**（owner 裁決）：無法觀測 usage、按 token 計價的 job（例如偶發的 claude）以 claim 預留的 JobUnits×1000 估算成本，會低估（sol 審查 A-01 第二輪）。
   - **R86**（owner 裁決）：同一回答重送會產生兩筆 op、一筆 decision，兩筆 op 都停在未分類；以編排者程序規避，不直接重送 `exec decide`（sol 審查 A-03 第二輪）。
6. **正式快照查核**：正式 state 快照中，已結案、到期、未回收的 candidate ref 12 筆，已結案 claim 的未刪除 worktree 0 筆，第 3 點的延後不會擋住正式環境既有 ref 的回收。
7. **既有 M5 測試調整（不在 F-CHD12 基準）**：`finalize.rs` 與 `evidence_draft.rs` 內 P2a 的 `m5_exit_c02_*` 單元測試，原本以 `&[[u64; 2]]` 傳入認證時段，改以測試 helper 建出目標 repo 的 `CertifiedWindows`，時段與斷言不變。P2b 的 `m5_exit_cleanup/core_loop_tests.rs` 把 `add_claim` 抽成 `add_claim_with`（寫入 store 之前可調整 facts），既有呼叫行為不變。
8. **regression（先紅後綠，經不改簽章的正式入口驅動，修正前後用同一份測試）**：
   - `m5_exit_p8b_superseded_freeze_skip_does_not_count_against_new_skip_cap`（`m5_report.rs`）：舊凍結 skip 一張、新凍結 skip 一張、`skip_cap`＝1，真 CLI `--finalize` 不得出 (h)；報表 JSON 保留兩筆，文字報表把舊 skip 列在作廢 cohort 之下；反例：新凍結再 skip 一張即 `(h) skips=2 > 1`。
   - `m5_exit_p8b_r63_other_repo_certified_window_does_not_satisfy_q`（`m5_report.rs`，經 `lock_blockers`）：唯一的認證視窗屬其他 repo、目標 repo 視窗未認證而其他 repo 視窗已認證、目標 repo 視窗不含試跑 job 的根 claim，三者 (q) 都擋下。
   - `m5_exit_p8b_j_other_repo_certified_window_does_not_satisfy_j`（`m5_report.rs`，經 `lock_blockers` 與 `finalize_blockers`）：其他 repo 有認證視窗、目標 repo 沒有（唯一視窗屬其他 repo，或目標 repo 視窗未認證）→ 恰為 (j)(q)；反例：目標 repo 視窗已認證、另有其他 repo 視窗 → 無 blocker。
   - `m5_exit_p8b_r62_ref_waits_for_builder_worktree_deletion_across_restart`（`m5_exit_cleanup/core_loop_tests.rs`）：結案、ref 到期、builder worktree 仍 Created；重啟前後 `run_tick` 與 `worktree_reconcile` 交錯執行，ref 不得先於 worktree 標記刪除被回收；最後 worktree 目錄、builder 分支與 ref 都清掉，exit-gate Pass。
   - 單元：`m5_exit_p8b_r63_only_target_repo_windows_with_trial_claims_count`（`finalize.rs`）、`m5_exit_p8b_r63_other_repo_window_leaves_routes_unpaired`（`evidence_draft.rs`）。

   紅（五個 src 檔還原為修正前 8c79448、同一份測試）：skip 案得到 `(h) skips=2 > 1`；(q) 案 blockers 為空；(j) 案 blocker 字母為空集合（只還原 (j) 的修正時為 {q}）；R62 案在重啟前的第一個 tick 就回收了 ref。綠：同一批測試與受影響的既有套件全部通過；(q) 的根 claim 檢查在真 store 視窗的 `m5_report_cli_finalize_writes_manifest_from_store_facts` 下通過。

   對應 §13.5 第 81 列。

**M5 出關整合修正包 P9：integration gate 重跑沒有觸發（實作期修訂，R75 彩排，2026-11-18）**：R75 彩排（image `thala-rc:cab6042`）cohort #08 以 `RetryExhausted` 收場：unit gate@1 時序偶發 Fail，builder@2 無變更後 P1 的 unit gate 重跑正常；ship candidate 建立後 integration gate@1 以無關的時序偶發測試（`m5_jpv8_provider_unavailable_records_missing_never_blocks_dispatch`）Fail，builder@3～@6 都判斷不需修改，integration gate 卻一次都沒有重跑，build 重試上限 4 耗盡。共同約束：不改 schema／migration，不新增 CHECK enum 值、DecisionKind、InterventionKind、`ProduceReason`／`Producer`／`WaitingCondition` 變體或 `ClaimFacts`／`ReconcileSummary` 欄位，不改 `.thala/gates`、daemon-protocol、monitor-wire；未修改 M1～M4 既有測試（F-CHD12 無新登記）。

1. **根因（快照實證）**：以結案前的 state 快照逐項重建 facts（`store::facts::load_claim_facts_with_runtime` 載入後在記憶體中略過 closure，依 seq 倒回各時點），P1 的 `gate_rerun_after_unchanged_builder` 列出的條件都成立：失敗 evidence `e-5b10…` 由 Gate 產生、`evidence_seq`＝364；active ship 存在；AC-3 對到 `gate-integration`；builder@3 收取後的結果是 Applied＋Completed，`CandidateNotRetained` 序號 413＞364。倒回「builder@3 已收取、尚無 builder@4」（seq 414）時推導出的就是 `ReadyJob gate-integration@2`。沒成立的是隱含前提「最新的 builder attempt 已收取」：每個 builder attempt 的 process tree 一結束，Core 就在 harvest 之前派出下一個 attempt——build@3 結束 391、build@4 派出 393、build@3 收取 401～414；build@4 431→433、收取 450～455；build@5 471→473、收取 481～494。收取 build@N 時最新的 attempt 已是仍在跑的 build@N＋1，(b) 永遠不成立；build@5 收取後重試數達 4，推導直接判 `RetryExhausted`（倒回 seq 494 重現）。機制：每個 tick 的 `process_claim`（推導與派工）早於 `harvest_ready_jobs`；integration Fail 分支派 builder 時固定帶 `ProduceReason::IntegrationRepair`，沒有像 `producers_for_criterion` 的 builder 一樣經 `stage_reason_for_facts` 在該 stage 有 `running_current` job 時給 `AlreadyRunning`，`apply_authorization` 於是以 attempt＋1 授權新 job；store 的 `stage_process_unconfirmed_tx`（`StageOccupied`）只擋到 process tree exit row 寫入為止（P1 第 1 點「只擋未收取的同 stage job」的描述不精確：已有 exit row 的未收取 job 不擋）。unit gate 路徑經 `AlreadyRunning` 等待收取，所以 P1 的 unit 重跑在 R75 正常（build@2 結束 223、收取 227～232、unit gate@2 派出 241）。
2. **修正**：`next_step.rs` criteria 迴圈的 integration Fail 分支派 builder 時，builder stage 有 `running_current` job（current、仍 Launched、輸入仍對到 active ship 或 current source，含 process tree 已結束、尚未收取者）就給 `AlreadyRunning`，經既有路徑落到 `Waiting(RunningJob)`；沒有在跑的 builder 才照舊給 `IntegrationRepair`（P7 的修復意見綁定與 prompt 不變）。判定抽成私有 `stage_running_current`，與 `stage_reason_for_facts` 共用。收取後由既有的 `gate_rerun_after_unchanged_builder` 判斷：無變更就重跑同一個 ship 的 integration gate，重跑仍 Fail 回 builder，重試上限照 P1（gate 最多 1＋retry_limit 次）。熱升級時已在跑、由修正前多派出的 builder 同樣先等收取再判斷；`AlreadyRunning` 不經重試上限檢查（與 unit 路徑一致），所以重試數已達上限時仍在跑的 builder 改為等待，不再直接判 `RetryExhausted`，收取後若無變更還有一次 gate 重跑，再 Fail 才耗盡。`gate_rerun_after_unchanged_builder` 本身不改（放寬成「最新已收取的 builder」會保留重複派工與多計的重試）。`ShipBlocker::IntegrationEvidenceFailed` 分支同樣固定帶 `IntegrationRepair`，維持 P1 的判斷不改（只在 plan 釘了 ship-required integration gate、卻沒有對應 integration AC 時到達），列為已知同形缺口。
3. **regression（先紅後綠，修正前後用同一份測試）**：
   - `m5_exit_p9_integration_fail_waits_for_unharvested_builder_then_reruns_gate`（`thala-domain/tests/m5_exit_gate_rerun.rs`，#08 形狀：沒有 FinalApproval，並發上限比照 R75 授權）：builder@2 仍 Launched → 等它、不派 builder@3；收取且無變更 → `ReadyJob integration-gate`（同一個 ship）；重跑 Pass（evidence id 刻意排在 Fail 之前，只能由 evidence 序號判新）→ AC-3 成立並走到 `AskMainAgent(FinalApproval)`。
   - `m5_exit_p9_r75_hot_upgrade_mid_flight_waits_for_running_builder_then_reruns_gate`：R75 seq 414 的形狀（builder@2 已收取無變更、builder@3 已派出仍在跑）→ 等 builder@3，收取無變更後重跑 integration gate。
   - `m5_exit_p9_running_builder_at_retry_limit_waits_then_allows_last_integration_rerun`：R75 seq 494 的形狀（重試數已達上限、多派的 builder 仍在跑）→ 等待而非 `RetryExhausted`；收取無變更 → 最後一次 integration 重跑；再 Fail → `RetryExhausted`。
   - `m5_exit_p9_tick_does_not_dispatch_builder_before_previous_attempt_is_harvested`（`thala-daemon/tests/m5_exit_p9/core_loop_tests.rs`，`core_loop.rs` 檔尾以 `#[path]` 掛入）：真 Git repo、store 中 ship 的 integration gate evidence 為 Fail、builder@2 Launched 且 `record_process_tree_exit` 已寫入、尚未收取；私有 `process_claim` 跑完不得寫出新的 build row，`derive_core_step_for_tick` 須等 builder@2。

   紅（`next_step.rs` 還原為 cab6042、同一份測試）：domain 三則依序得到 `ReadyJob build@3`、`ReadyJob build@4`、`Blocked RetryExhausted(build)`；daemon 一則 `process_claim` 寫出 build@3（build attempt 由 `[1, 2]` 變 `[1, 2, 3]`），即 R75 seq 393 的重複派工。綠：同一批測試、P1 既有的 `m5_exit_b01_*`（unit 重跑、integration 重跑後 merge、重跑再 Fail、重試上限、拒收輸出）、真 Core 的 `m5_exit_b01_real_core_reruns_unit_gate_after_unchanged_builder`、P7 的 `m5_exit_repairfb` 全部通過；快照重播在修正後於 seq 392、414（build@4 在跑）、494 都改為 `Waiting(RunningJob)`。

   對應 §13.5 第 82 列。

**M5 出關整合修正包 P10a：docker 探針的慢寫入、有界寫入與探測失敗（實作期修訂，sol 第三輪審查，2026-11-19）**：P8a 合併後 sol 第三輪靜態審查的四項（原文 `scratchpad/sol-r1-result.md`、`sol-r2-result.md`，編排者存檔）。R75 實機核對已確認 98 筆 docker API 事件全部對到探針樣本；本包只收斂邊界情形。共同約束：不改 schema／migration，不新增 CHECK enum 值、DecisionKind、InterventionKind、DoctorKind、`EgressVerdict` 變體或 pub 型別，不改 `.thala/gates`、daemon-protocol、monitor-wire；`egress_suspect` 欄位、egress-verdict 退出碼與摘要檔格式不變；未修改 M1～M4 既有測試。

1. **A（high）慢寫入路徑過早釋放埠**：P8a 只在送出 SYN 的路徑把探針 socket 交給 `hold_probe_socket`；樣本寫入成功但超過 1000 ms 送出上限、或用完本輪期限時直接返回，`PreparedProbe` 被 drop、本地埠釋放，持久化的樣本卻仍在 `[樣本時間, +1500 ms]` 豁免同五元組。修法：樣本一旦交給記錄器，只要不送 SYN——寫入逾時、用完期限，或記錄器回錯（可能已提交）——一律以新的 `PreparedProbe::into_held` 把已 bind 的 socket 交給 `hold_probe_socket`，握到樣本時間後 3000 ms。殘餘風險：daemon 在時窗內退出（崩潰、重啟、熱升級）時，行程內握住的 socket 隨行程釋放，這段時間內重用同五元組的連線仍可能被舊樣本豁免。
2. **B（high）探針寫入沒有真正受期限約束**：`record_egress_samples` 沿用 store 一般寫入的 `BEGIN IMMEDIATE` 重試（無進展 120 秒、合計 600 秒），期間在維護共享鎖下等待，會擋住 restore／rollback；三秒期限只在寫入返回後檢查。修法：
   - store 新增 `write::record_egress_samples_within(connection, samples, max_wait)`：同一插入與 witness 更新，忙碌等待與重試合計不超過 `max_wait`，逾時回錯、不寫任何列（不改 schema）。定期探針的記錄器改用它，`max_wait` 為 300 ms（`DOCKER_PROBE_WRITE_WAIT_MS`）；連線仍每筆開關、維護請求中不開。
   - 寫入失敗：本輪不送封包、回錯；`ProbeState` 記下原因（`last_failure`），doctor 以既有的 `DockerApiReachable` 留一筆 `warning:` 開頭的提示（不帶 `error:`，`doctor --strict` 不拒絕；未新增 DoctorKind），說明可達狀態與閘門維持前值。逾時仍未回來與執行緒消失也記入；下一輪有結果時清除。`cli_m4/health.rs` 原本只要有 `DockerApiReachable` 項目就判 unhealthy，改為只有 `error:` 明細（可連線或已確認）才算，探測失敗的 `warning:` 提示不讓容器 health 轉為 unhealthy（否則一次寫入忙碌就可能讓 upgrade-image 的 health 等待失敗）。
   - `pending` 照舊在結果取回時清除；寫入有界後，探測執行緒不會長期停在寫入上，探測不會長期停擺而 doctor 無異狀。
   - 鎖的持有：state.db 為 WAL（`open_path` 設定），`open_checked` 的設定與版本查詢是讀取，不等待寫入者；維護共享鎖只在開啟連線到這一筆有界寫入結束之間持有（寫入至多 300 ms）。殘餘：維護獨占鎖被持有時，`open_checked` 會在**不持有任何鎖**的情況下等候共享鎖最多 5 秒（`BUSY_TIMEOUT_MS`），這段時間計入送出上限，逾時就不送封包。
   - 探測失敗不提前重試：下一輪仍等 `docker_probe_secs`，期間 doctor 顯示失敗提示（builder 的選擇）。`thala doctor` 的文字標籤對 `DockerApiReachable` 一律顯示「Docker API 可連線」，失敗提示的明細以 `warning: Docker API probe did not complete` 開頭區分。
3. **C（medium）bind 重試耗盡被當成不可達**：`PreparedProbe::bind_for` 改回傳 `Result<_, BindFailure>`：路由對目標回報 `ENETUNREACH`／`EHOSTUNREACH` 為 `NoRoute`（送不出封包，該目標算不可達，與 P8a 之前 connect 失敗的判讀相同；builder 的選擇，編排者裁決只要求「資源或競爭故障不算不可達」）；socket 建立、臨時埠、明確埠三次競爭耗盡與路由查詢的其他錯誤為 `Resource`，整輪探測回錯——不改 `reachable`、不可達計數與閘門，doctor 留提示（第 2 點）。只有 connect 被拒、逾時或路由明確不可達，才是不可達的證據；連續兩輪才清除 `DockerApiReachable` 閘門的規則不變。
4. **D（medium）evidence-draft 沒看歷史阻擋**：finalize 新增共用的 `job_history_records`、`container_history_records`（凍結安裝之後到現在）與 `history_findings`（`egress_history_blocks`＋`disclosed_egress`），finalize 自身改用前兩者；evidence-draft 載入同一份 `egress_verdicts`，在既有「揭露 (t)」「阻擋 (t)」之後補列各 job 與容器層的歷史阻擋（含 docker API 目標、代理繞過或無法解釋的 suspect）與歷史揭露。摘要檔（`egress/summary.json`）格式與內容不變。
5. **regression（先紅後綠）**：紅：`crates/*/src` 還原到 `cc9b3ff`、測試保留時，`m5_p10a_evidence_draft_lists_history_like_finalize` 失敗（草稿沒有歷史阻擋）。src 內單元測試以變異取紅：不送 SYN 時改回 drop socket（`AddrInUse` 斷言失敗）、探測失敗不記原因（doctor 無提示）、`Resource` 當成略過（整輪回 `Ok(false)`）、health 不看 `error:`（warning 讓 health 不健康）、改回一般寫入（寫鎖被佔住時等滿 120 秒）。綠：6 項 `m5_p10a_*` 與相關既有套件全部通過。
   - `container.rs`：`m5_p10a_slow_or_failed_write_keeps_probe_port_held`（慢寫入與記錄器回錯都不送 SYN、本地埠仍被佔住）、`m5_p10a_store_recorder_write_is_bounded_when_store_is_locked`（寫鎖被佔住時很快回錯、釋放後照常寫入）、`m5_p10a_failed_probe_round_keeps_state_and_is_visible_in_doctor`（探測失敗不動可達狀態、計數與閘門，doctor 可見、不帶 `error:`，有結果時清除）、`m5_p10a_bind_resource_failure_is_a_probe_failure_not_unreachable`（資源故障整輪回錯、不寫樣本；`NoRoute` 才算不可達）。
   - `cli_m4/health.rs`：`m5_p10a_docker_probe_warning_does_not_make_health_unhealthy`。
   - `m5_report.rs`：`m5_p10a_evidence_draft_lists_history_like_finalize`（job 歷史 docker API：草稿列阻擋、finalize 擋 (t)；歷史模型外連：兩邊都只揭露；摘要不變）。
   - 既有 `s17c_6_*` 不改；`docker_api_doctor_entry` 與 `probe_tick_linux_with_state` 簽章不變，失敗提示另由 `docker_api_probe_failure_entry` 產生。

   對應 §13.5 第 83 列。
**M5 出關整合修正包 P10b：沒有對應 AC 的 integration gate、等待 `RunningJob` 的出口（實作期修訂，sol 對 P9 的靜態審查 E、F，2026-11-19）**：共同約束同 P9：不改 schema／migration，不新增 CHECK enum 值、DecisionKind、InterventionKind、`BlockedReason`／`ProduceReason`／`Producer`／`WaitingCondition` 變體或 `ClaimFacts`／`ReconcileSummary` 欄位，不改 `.thala/gates`、daemon-protocol、monitor-wire；未修改 M1～M4 既有測試。

1. **E（high）：沒有對應 AC 的 integration gate**：plan 釘了 ship-required integration gate（`ship_candidate.rs` 的 required integration gates 只看 gate pins 與 `IntegrationTree` surface，不要求 AC mapping）、spec 卻沒有對應的 integration AC 時，criteria 迴圈看不到這個 gate，失敗由 ship eligibility 的 `ShipBlocker::IntegrationEvidenceFailed` 處理。P9 之前（含 P9）這裡固定以 `IntegrationRepair` 派 builder：builder 在跑也照派下一個 attempt，收取無變更也不重跑 gate，最後耗盡重試（P1 第 1 點與 P9 第 2 點列為已知缺口）。修正：criteria 迴圈的 integration Fail 分支與這個分支共用私有 `integration_failure_producer`——有 active ship、gate stage 存在且 `gate_rerun_after_unchanged_builder` 成立時重跑同一個 ship 的 gate；否則派 builder，builder stage 有 `running_current` job 時 `AlreadyRunning`，沒有才 `IntegrationRepair`。criteria 迴圈的 gate stage 取 AC mapping（行為與 P9 相同）；ship eligibility 的 gate stage 由私有 `unmapped_gate_failure` 依失敗 evidence 的 gate identity 以既有 `integration_stage` 找，不依賴 AC mapping；同一個 producer 不重複加入（`IntegrationEvidenceNotApplicable` 可能已為同一個 gate stage 加過）。重試上限照 P1。
2. **F（medium）：等待 `RunningJob` 沒有出口**：P9 讓 integration Fail 分支在 builder 仍是 current＋Launched 時一律 `AlreadyRunning`，`apply_authorization` 在重試上限檢查之前就保留等待。逾時只寫取消請求（Timeout 不清除 current），取消無法確認 process tree 結束、或 harvest 持續失敗（未確認退出、launch／runtime 檔缺失、其他收取錯誤）時，即使 build 重試已耗盡，claim 也會永遠 Waiting。domain 的 `ClaimFacts` 沒有時間（job 無 launch 時間），也沒有取消請求，所以出口放在 daemon 的 tick 推導，比照同檔既有的 provider 限流 overlay 與 planner 等待收取改寫：`core_loop.rs` 的 `derive_core_step_for_tick` 先推導一次（原本的本體改名為 `derive_core_step_for_tick_once`）；結果中等待的 `RunningJob` 若仍 current＋Launched、`jobs.launched_unix` 之後已超過 job 逾時（`job_timeout`）＋`kill_grace_secs`＋`STALLED_RUNNING_JOB_GRACE_SECS`（900 秒）仍未收取，且該 stage 的重試數（推導 trace 的 `retry_counts`）已達授權 `retry_limit`，就以「該 job 不再是 current」重新推導一次：推導看不到在跑的 builder，照原本的重試上限檢查得到 `Blocked RetryExhausted` 與 `AskMainAgent(ResolveBlocked)`，進入既有的阻塞路徑。重新推導的結果只在沒有任何 `ReadyJob`、且含 `Blocked` 時採用，否則維持原本的等待，所以程序結束未確認前永遠不派 successor。重試未達上限時停滯的 job 仍只等待（與 unit 等其他 `AlreadyRunning` 路徑既有行為相同；要在上限前就轉人工處理需要新的 BlockedReason，不在本包範圍）。讀不到 launch 時間時不列為停滯。新推導的 trace 與 derived view 反映阻塞；不寫任何 store 事實。
3. **regression（先紅後綠，修正前後用同一份測試）**：
   - `m5_exit_p10b_unmapped_integration_gate_waits_then_reruns_then_merges`（`thala-domain/tests/m5_exit_gate_rerun.rs`）：P1 的 integration fixture 去掉 integration AC（spec、workflow binding、plan mapping 都不含 AC-3，plan 仍釘 integration gate；spec／workflow digest 隨之更新），gate evidence 的 criteria 為空。builder@2 Launched → 等待、不派 builder@3；收取無變更 → `ReadyJob integration-gate`（同一個 ship）；重跑 Pass（id 排在 Fail 之前）→ Merge，binding 的 integration evidence 為重跑的 Pass。
   - `m5_exit_p10b_unmapped_integration_gate_refail_returns_to_builder_within_retry_limit`：同一 fixture、`retry_limit`＝1，收取無變更後仍放行最後一次 gate 重跑，重跑再 Fail → `RetryExhausted(build)`。
   - `m5_exit_p10b_stalled_builder_at_retry_limit_blocks_instead_of_waiting_forever`（`thala-daemon/tests/m5_exit_p10b/core_loop_tests.rs`，`core_loop.rs` 檔尾以 `#[path]` 掛入，沿用 `m5_exit_p9_tests` 的 fixture，P9 的 helper 改為 `pub(super)` 並新增 `p9_ship_fixture_with`）：`retry_limit`＝0，builder 經 `launch_job` 啟動後不收取，分「沒有 exit row」（取消無法確認結束）與「有 exit row」（harvest 持續失敗）兩種；期限當下仍等待，期限後一秒得到 `Blocked RetryExhausted(build)`＋`AskMainAgent`、沒有 `ReadyJob`，`process_claim` 不寫出新的 build row。
   - `m5_exit_p10b_stalled_builder_below_retry_limit_keeps_waiting_without_successor`：重試未達上限時停滯的 builder 仍只等待，沒有 `ReadyJob` 也沒有 `Blocked`（範圍守門，修正前後都通過）。

   紅：E 以 `next_step.rs` 還原為 cc9b3ff、同一份測試——unmapped 案在 builder 未收取時得到 `ReadyJob build@3`；retry 案在收取無變更後不重跑 gate，直接 `Blocked RetryExhausted(build)`。F 以停用 `derive_core_step_for_tick` 的停滯出口（只回傳第一次推導）、同一份測試——期限後仍為 `Waiting(RunningJob(build@2))`。綠：同一批測試；`m5_exit_gate_rerun` 全部 10 則（含 P1 的 `m5_exit_b01_*`、P9 的 `m5_exit_p9_*`）；`thala-daemon --features test-support --lib` 全套 985 通過（3 ignored；第一次跑時兩則 discovery 測試因清掉 `target/debug` 後缺 `thala-fake-harness` binary 失敗，`cargo build --bins` 後全數通過，與本包無關）；clippy（帶與不帶 test-support、Windows `--all-targets`）、Windows check、`m5_chd12`、`naming_lint` 通過。

4. **F 的重試上限取最新生效的授權（實作期修訂，sol 對 P10 的審查 F，2026-11-19）**：停滯出口原本比較 `facts.authorization.retry_limit`（claim 原始授權），domain 的 `derive_next_step` 卻在 claim 尚未改採、但最新版授權內容已載入時套用最新版。授權收緊後（例：原始 2、最新 1、已用 1）domain 已判重試耗盡，出口卻因 1＜2 跳過，`AlreadyRunning` 又在重試上限檢查之前保留等待，claim 永遠 Waiting。修正：`stalled_waits_at_retry_limit` 改以既有的 `child_claim::effective_authorization`（與 `derive_next_step` 同一規則：`authorization_latest_version` 大於 claim 改採的版本且內容版本相符時取最新版，否則原始授權）取 `retry_limit`；該函式由私有改為 `pub`，不另寫一份。regression：`m5_exit_p10b_tightened_retry_limit_applies_to_stalled_builder`（原始 1、最新 0、已用 0，與審查舉例同形：最新上限 ≤ 已用 ＜ 原始上限）：停滯期限後得到 `Blocked RetryExhausted(build)`、沒有 `ReadyJob`，`process_claim` 不寫出新的 build row。紅（`stalled_waits_at_retry_limit` 的比較暫時改回 `facts.authorization.retry_limit`、同一份測試）：停滯期限後仍為 `Waiting(RunningJob(build@2))`；綠：同一份測試與 `m5_exit_p10b_*`、`m5_exit_p9_*`、`m5_exit_p7_*` 等 lib 測試通過，`cargo fmt --check`、`clippy -p thala-domain -p thala-daemon --features test-support --all-targets -D warnings` 通過。

   對應 §13.5 第 84 列。

**M5 出關整合修正包 P11：衛生 gate（實作期修訂，owner R87，2026-11-19）**：約束：不改 schema／migration，不新增 CHECK enum 值、DecisionKind、InterventionKind 或任何 enum 變體，不動 daemon-protocol、monitor-wire，不改 Rust 產品程式碼；`.thala/gates` 依 owner R87 的明確授權新增 `hygiene.json` 與 `hygiene/` 腳本目錄（本包唯一的例外，既有 `unit.json`、`integration.json` 不變）；未修改 M1～M4 既有測試（F-CHD12 無新登記）。

1. **問題（彩排實證）**：產品的 `.thala/gates` 原本只有兩個 CargoTest gate：unit（`cargo test --locked --lib --bins --tests`）與 ship-required 的 integration（`cargo test --workspace --locked --all-targets --no-fail-fast`）。兩者都不帶 test-support，也不檢查 fmt；repo 自己的 `scripts/gates.sh`（CI）兩者都檢查。前一張 claim 合併進目標分支的污染因此會卡住後面的 claim：
   - R75：#09 的合併讓 test-support 編不過，下游 #13 卡死；
   - R76：#08 的合併留下沒跑 rustfmt 的測試（`crates/thala-daemon/tests/wp4b_scripts.rs` 7 處，來自 b6333c3f），下游 #19 被「fmt 要過」與「不得改既有測試」兩頭夾住，耗盡重試。R76 的 m5-trial tip 通過產品 gate、被判 Done，卻過不了 repo CI 的 `cargo fmt --check`。

2. **gate 定義**（`.thala/gates/hygiene.json`，`hygiene@1`）：
   - `how_to_execute`：`.thala/gates/hygiene/run.py --features thala-daemon/test-support --clippy`；
   - `required_environment`：`runner=worktree-exec`、`package=thala_hygiene`、`CARGO_INCREMENTAL=0`、`CARGO_PROFILE_DEV_DEBUG=0`、`CARGO_PROFILE_TEST_DEBUG=0`；
   - `evidence_surfaces` 與 integration 相同（`base`、`spec`、`integration_tree`），`ship_required: true`；
   - `implementation_paths`：`.thala/gates/hygiene.json` 與 `.thala/gates/hygiene/`。

   各欄位的理由：
   - runner 用 worktree-exec。CargoTest 不經 shell，只接受單一 `cargo test`，也不允許 `--no-run`。
   - worktree-exec 要求非空的 `package=` 宣告，且該模組必須從 worktree 內載入。入口以 `__main__` 執行，不算載入，所以邏輯放在模組 `thala_hygiene.py`，由入口 `run.py` 匯入。
   - worktree-exec 不套用 CargoTest 在容器內的 `container_cargo_environment`，所以三個 cargo 環境變數寫在 `required_environment`。這三個鍵不是保留鍵；它們不影響編譯判定，只減少磁碟與連結時間，任何部署都適用。
   - evidence 面含 `integration_tree`：gate 在 ship candidate 上執行，Core 以 integration criterion 的同一套規則處理（`is_integration_criterion`、`required_integration_gates`），不需要改 Core。
   - candidate 動到 `implementation_paths` 時，Core 先要求核准 gate 變更（`GateImplementationTouched` → `ApproveGateChange`），claim 不能自行放寬自己的衛生檢查。
   - bootstrap 只讀 `.thala/gates/` 第一層的 `*.json`，所以 `hygiene/` 子目錄的腳本不會被當成 gate 定義。
   - 之後要改 gate 檔內容時必須升 revision：store 拒絕同一個 id@revision 的不同內容。

3. **腳本**（`.thala/gates/hygiene/thala_hygiene.py`）依序執行：
   - (a) `cargo fmt --all -- --check`；
   - (b) `cargo test --workspace --locked [--features <F>] --no-run --message-format=json`，只編譯不執行；
   - (c) 帶 `--clippy` 時執行 `cargo clippy --workspace --all-targets --locked --message-format=json -- -D warnings`。

   執行規則：
   - (a) 失敗仍跑 (b)，一次回報兩類問題；(b) 失敗時略過 (c)，避免重複回報同一批編譯錯誤。
   - 全部通過以 0 結束，任一步失敗以 1 結束，參數錯誤以 2 結束。
   - 失敗摘要寫成 `test hygiene/<步驟> <摘要> ... FAILED` 行輸出到 stdout。這是 harvest 擷取 gate findings 的格式（`fill_gate_findings`：以 `test ` 開頭、` FAILED` 結尾，最多 20 筆、合計 2048 位元組、每筆 512 字元）。
   - 摘要內容：fmt 列出未格式化的檔案（相對路徑）；(b)、(c) 列出 error 等級 rustc 診斷的 `檔案:行: 訊息`；cargo 自身的錯誤（lock 檔、feature 不存在、工具缺漏）取 stderr 的 `error` 行。
   - 上限：每步最多 4 行，超過時加一行「另有 N 項」，每行 120 字元。工具輸出轉錄到 stderr，每步最多 400 行、每行 2000 字元。
   - `--features` 由參數決定，暫存專案的測試傳自己的 feature。
   - cargo 以 `shutil.which` 從子程序的 PATH 解析，找不到時不啟動任何子程序，直接判 Fail。
   - 腳本不啟動 python 或 shell 子程序，不寫 evidence。

4. **worktree-exec 契約（`gate_runner.rs` 的 `run_worktree_exec`，本包未改）**：
   - **執行方式**：以 `toolchain_executables.python3` 執行 `-B -c <bootstrap> <入口> <參數…>`，cwd 是 worktree。
   - **入口限制**：必須是 worktree 內的相對路徑、一般檔案，且與 checkout baseline 的 digest 相同。命令不得含 shell 字元。
   - **環境**：經 `configure_job_environment` 先清空，再設：
     - 共通：`launch.env`，加上 `HOME`、`CARGO_HOME`（`<job_home>/.cargo`）、`THALA_JOB`、`THALA_SKILLS_DIR`、`PYTHONDONTWRITEBYTECODE`；
     - 非容器：另設 `CARGO_TARGET_DIR`（`<worktree>/target`），PATH 是 `<job_home>/.thala-bin`（只有 `toolchain_executables` 各鍵的 symlink）加 `/usr/bin:/bin`；
     - 容器：`launch.rs` 組 launch 時，容器部署對所有 job（含 `local_gate` 的 gate job，沒有 harness table）都經 `container_job_environment_for_table` 寫 `launch.env`：PATH 取 `inherited_env`（含 `/opt/rust/cargo/bin` 的 rustup proxy，與 CargoTest 使用的 `toolchain_executables.cargo` 同一個執行檔），並設 `RUSTUP_HOME=/opt/rust/rustup`；`CARGO_HOME` 是 vendored、離線的設定；
     - 最後再加 `required_environment` 與 `THALA_GATE_EVIDENCE_FD`、`THALA_GATE_WORKTREE`、`THALA_GATE_PACKAGES`。
   - **evidence**：由 bootstrap 寫入，內容有載入的套件路徑、`python_child_spawned`、子程序事件。以下三項都成立時 `artifacts_verified` 才為 true：套件從 worktree 載入、沒有 python 或 shell 子程序、入口執行後未變。
   - **verdict 與 findings**：verdict 只看結束碼；findings 只來自 stdout／stderr 的上述格式行。
   - **逾時**：`launch.timeout_secs`（gate 為 `gate_timeout_secs`，容器預設 3600 秒）涵蓋整支腳本。

5. **耗時實測（主機 24 核、全新 target、gate 的環境變數，2026-11-19）**：
   - 0041b9a：(a) 6.4 秒；(b) 48 秒（89 個 crate、206 個測試執行檔，target 4.0G）；(c) 接在 (b) 之後 25 秒；合計約 80 秒。
   - R76 m5-trial tip：6.3／49.3／24.5 秒。
   - (c) 加上後總時間遠低於約 20 分鐘的門檻，所以納入 clippy。
   - 容器內與其他 job 共用 CPU，且會與 integration gate 同時就緒，實際耗時以 RC 彩排量測為準。

6. **範本需要新增的 AC**：每張範本的 `spec.acceptance_criteria` 加一條，id 依既有 AC 順延：`{"id": "AC-<n>", "statement": "ship-required hygiene gate 在 ship candidate 上執行並通過。", "verification": {"machine_gate": {"gate": "hygiene"}}, "gherkin": []}`。
   - 缺這條時，plan 驗證回 `ShipGateWithoutCriterion(hygiene)`，plan 無法採納。
   - gate 在 claim 規劃之後才出現在目標分支時，plan 沒有釘它，會判 `PlanInvalid` 並改派 planner；這時 spec 也要補這條 AC。
   - 範本的 constraints 宜同時寫明：交付前 `cargo fmt --all -- --check` 必須通過，`--features thala-daemon/test-support` 必須能編譯。

7. **regression 與實證**：
   - `m5_exit_p11_*`（`crates/thala-daemon/tests/m5_exit_p11_hygiene.rs`）：
     - 定義測試與範本 AC 測試不需 test-support，在任何平台執行：讀 repo 內真正的 gate 檔；範本 AC 的 JSON 逐字解析。
     - 真 Core 測試：從 target tip bootstrap unit、integration、hygiene 三個 gate，`hygiene/` 子目錄不影響 bootstrap。
     - runner 測試（Linux＋test-support）：把真正的腳本與 gate 定義放進暫存的小型 cargo 專案，經 `run_gate`（正式 job wrapper 同一個入口）執行。案例有乾淨 Pass、未格式化檔 Fail（finding 含 `src/lib.rs`）、只在 test-support 下的編譯錯誤 Fail（不帶 feature 時 Pass，即 #09 的形狀）、clippy 警告 Fail。每個案例都斷言 runner 驗證通過（`artifacts_verified`、沒有 python 子程序、子程序全為 native），finding 行符合 harvest 的筆數與大小上限。
   - domain 三則（`thala-domain/tests/m5_exit_gate_rerun.rs`，P1 的 integration fixture 加上第二個 ship-required gate hygiene）：
     - `m5_exit_p11_fresh_ship_dispatches_both_ship_gates`：ship 剛建立、兩個 gate 都沒有 evidence → 兩個 gate stage 同時 ReadyJob，不 merge。
     - `m5_exit_p11_hygiene_fail_returns_to_builder_then_reruns_only_hygiene_then_ships`：integration Pass、hygiene 缺 → 只派 hygiene gate；hygiene Fail → `IntegrationRepair` 派 builder；builder 無變更 → 只重跑 hygiene gate；hygiene Pass → merge，binding 帶兩份 evidence。
     - `m5_exit_p11_both_ship_gates_fail_dispatch_one_builder_then_rerun_both`（R76 #19 的形狀：fmt 污染＋時序偶發同時 Fail）：只有一個 builder attempt（build@2）；builder 無變更 → 兩個 gate 都在同一個 ship 上重跑。

     三則在修改前後都通過，Core 的推導不需修改。觀察到的細節：兩個 gate 同時 Fail 時，兩個 `IntegrationRepair` producer 的 evidence 不同、不會去重，NextStep 帶兩個完全相同的 `ReadyJob(build@2)`；daemon 派工以 claim、stage、contract digest 決定 job id，第二個回 `AlreadyDispatched`（selection trace 相同也不重寫），實際只有一個 builder job。測試只鎖定「只有一個不同的 builder attempt」，不鎖定重複的筆數；是否在 `next_step.rs` 去重留給編排者判斷，本包不修。
   - 紅：
     - 移除 `.thala/gates/hygiene.json` 與 `hygiene/`（即 0041b9a 的狀態）時，daemon 的 7 則測試全數失敗（找不到 gate 檔）。
     - 實際資料：R76 m5-trial tip 跑腳本判 Fail，finding 為 `crates/thala-daemon/tests/wp4b_scripts.rs 未經 rustfmt 格式化`。
     - 在同一 tip 的 test-support 測試檔注入只在 test-support 下才會出現的編譯錯誤後，integration 形狀的 `cargo test --workspace --locked --all-targets --no-run` 仍通過，衛生 gate 的 (b) 判 Fail，finding 為 `crates/thala-daemon/tests/trust.rs:2395: cannot find value …`。
   - 綠：0041b9a 加上本包，三步都通過；上列新測試全數通過。

8. **限制與 RC 待核**：
   - 容器 image 的 rustfmt 與 clippy 元件：R76 的 job 輸出顯示 job 內能跑 `cargo fmt --check`；clippy 無法在不連 docker 的條件下確認，RC 彩排要在 job 內實跑一次衛生 gate。
   - 非容器部署要讓 cargo 找得到子命令。做法一：`toolchain_executables` 列出直接 toolchain 的 `cargo-fmt`、`rustfmt`、`cargo-clippy`、`clippy-driver`（本包測試即如此）。做法二：改用 rustup proxy 並提供 `RUSTUP_HOME`。否則 (a)、(c) 會以「no such command」判 Fail。
   - hygiene 與 integration 在同一個 ship 上會同時就緒，兩個重負載 gate 並行，可能放大時序測試的偶發失敗（R75 #08 類），RC 彩排要觀察。
   - ship eligibility 的 `IntegrationEvidenceNotApplicable` 以 `integration_stage_for_any` 取第一個 ship gate stage，不分 gate。只有沒有對應 AC 的 ship gate（P10b 的路徑）會走到；衛生 gate 必有 AC，本包不修，列為後續檢查點。
   - 衛生 gate 的 clippy 不帶 test-support；CI 另跑 `cargo clippy -p thala-daemon --features test-support --all-targets -- -D warnings`，只在 test-support 程式碼出現的 clippy 警告仍不會被衛生 gate 擋下。
   - docker 測試的 fixture（`m5_fault_gate.py`、`m5_fixture_gate_regressions.py`、T0 fixture）建 target 時會移除繼承的 `.thala/gates/*.json`、只放自己的 gate，所以 `hygiene.json` 不會出現在這些 fixture 的 target；`hygiene/` 目錄的非 JSON 檔可能留下，bootstrap 不讀。本包未執行 docker 測試。

   對應 §13.5 第 85 列。

**M5 出關整合修正包 P12：agent job 的 cargo 環境、builder target 回收（實作期修訂，owner R96、issue #32 第一項，2026-11-20）**：約束：不改 schema／migration，不新增 CHECK enum 值、DecisionKind、InterventionKind、DoctorKind 或任何 enum 變體，不新增 pub 型別、capability 或特權身分（依編排者裁決新增一個 root 管理的待清理區，見第 3 點）；不改 `.thala/gates`、daemon-protocol、monitor-wire、`LaunchRecord` 與 `launch.env`；未修改 M1～M4 既有測試的期望值（F-CHD12 無新登記）。本包只處理 issue #32 的第一項。

1. **問題（量測事故，2026-11-20）**：正式試跑中，一個 builder job 自己跑 cargo，job 還在執行時，worktree 內的 `target` 在 10 分鐘內長到 52G（11-16 的同類情形是 19G）。造成這個狀況的有兩點：
   - CargoTest gate 自 R39(1) 起在 Container 部署關閉 incremental 與 debuginfo，agent job 沒有套用；
   - builder 的 worktree 要等下游 gate、review 全部收取（§17F.4 的 `not_referenced`）才會刪除，`OutputNotPreserved` 時更會一直留著，target 在這段時間持續佔空間。

2. **(a) agent job 套用 gate 的 cargo 環境**（做法乙，編排者裁決）：
   - `gate_runner.rs` 新增 `pub(crate) fn container_cargo_pairs(deployment)`，作為這組鍵值的單一來源：Container 部署回傳 `CARGO_INCREMENTAL=0`、`CARGO_PROFILE_DEV_DEBUG=0`、`CARGO_PROFILE_TEST_DEBUG=0`，其他部署回傳空。`container_cargo_environment` 改為套用它，CargoTest gate 的行為不變。
   - `wrapper.rs` 的 `configure_child` 傳給 `configure_job_environment` 的 `extra_environment` 由空改為這組鍵值。
   - 涵蓋範圍是 `configure_child` 的兩個呼叫點：harness（agent job，不分有沒有 worktree）與沒有 runner 的 shell gate。有 runner 的 gate 經 `gate_runner.rs::configure_command` 設環境，不經 `configure_child`：CargoTest 照舊由 `container_cargo_environment` 套用；worktree-exec gate 照舊只靠 `required_environment`（P11 第 2 點）。
   - 套用順序：三個鍵經 `extra_environment`，晚於 `launch.env` 套用，所以 `launch.env` 蓋不掉。
   - 不寫進 `LaunchRecord.env`：`launch.json`、`validate_launch_environment` 與 Windows 保留鍵檢查都不受影響。
   - 只限 Container 部署：Local 與 Windows 零行為變更，Local 仍設 `CARGO_TARGET_DIR=<worktree>/target`。R39(1) 的「不改 host／Windows 的環境」維持。
   - 不動 `GIT_OBJECT_DIRECTORY`、`GIT_ALTERNATE_OBJECT_DIRECTORIES`：builder 的 commit 經它們寫進 attempt objects，再由 Core 匯入；R39-a 只對 CargoTest 的 test executable 移除這兩個變數。
   - **擴充 m4 §8.3 環境白名單：Container 部署加三個 cargo 鍵。** m4 §8.3 逐鍵列舉容器 job 的環境；自 P12 起，經 `configure_child` 的 Container job 在該清單之外另有 `CARGO_INCREMENTAL`、`CARGO_PROFILE_DEV_DEBUG`、`CARGO_PROFILE_TEST_DEBUG`（皆為 `0`，來源 R96）。`docs/m4-spec.md` 不改，以本段為準。
   - 守護分工：既有的 `s11_6_job_env_is_whitelist_only` 量的是 `job_environment_values(.., &[])`，期望不改；新增的測試斷言加上這組鍵值之後的完整鍵集合，剛好等於白名單加三個鍵（第 5 點）。
   - 這不是硬上限：agent 仍可在自己的 shell 改環境變數，或用 `--release`、`--target-dir`、交叉編譯產生另一份產物，而這三個變數對 release profile 也不起作用。硬上限屬於 #22（每 claim 磁碟預算）。

3. **(b) builder 租約釋放時回收 target**：
   - **位置**：root daemon 的 UID 租約回收 `uid_lease.rs::recover_one`。插在 harness-config 清理之後、`set_worktree_identity` 把 worktree 交還 Core 之前。走到這裡時已成立：process tree 已記錄退出、該 UID 沒有存活程序、job 已收取、憑證已撤銷。
   - **身分與時機都沿用既有的**：同一段程式本來就以 root 刪 job home、tmp 與 attempt objects，所以不新增特權身分或 capability；唯一新增的是 root 管理的待清理區（下列）。順帶省掉 `set_worktree_identity` 對整個 target 的遞迴 chown。
   - **下限是 job 已收取**：worktree 摘要（`worktree_digest.rs::collect_worktree_entries` 只跳過 `.git`）會把 target 算進去。在 `BeforeHarvest` 摘要之前刪除，`AgentExited` 與 `BeforeHarvest` 兩個摘要必定不同，會被判成 `WorktreeChanged`。摘要的呼叫點都在收取之前，收取之後沒有人再算。
   - **只對 builder 池**（`lease.pool == UidPoolKind::Builder`）：非 builder 的 worktree 收取後就符合 §17F.4，會被整個刪除；只有 builder 的 worktree 要等下游。
   - **`leased_worktree_path`（純重構）**：把 `set_worktree_identity` 的 worktree 查詢與路徑驗證抽成共用函式，包含 `unsafe_worktree_path_detail`、比對 `<root>/<claim>/<job>/<attempt>`、逐層 lstat 拒絕 symlink。沒有 worktree 列或任一層不存在時回 `None`，其餘錯誤照舊回錯；admin 目錄與 worktree 的 chown 仍留在 `set_worktree_identity`，行為不變。
   - **`reclaim_worktree_build_cache` 的回收條件**：
     - 先以 `leased_worktree_path` 取得已驗證的 worktree；
     - `target` 以 lstat 確認是真目錄，不存在、是 symlink 或不是目錄都不處理；
     - `target/CACHEDIR.TAG` 必須是一般檔（lstat 確認，開檔時帶 `O_NOFOLLOW`），而且開頭是 cargo 的簽章 `Signature: 8a477f597d28d172789f06886806bc55`。內容由 job 控制，所以只讀簽章長度的位元組。這個條件避免把其他 repo 名為 `target` 的原始碼目錄當成快取刪掉。此時該 UID 已沒有存活程序。
   - **先搬到待清理區再刪**（sol 審查 F2，編排者裁決，2026-11-20）。直接 `remove_dir_all` 時，若刪到一半中斷，或 `CACHEDIR.TAG` 已先被刪、其餘刪除失敗，下一輪就因找不到簽章而不再處理，剩下的內容要等整棵 worktree 刪除才會清掉。改成：
     1. 簽章驗證通過後，以 `fs::rename` 把 `<worktree>/target` 原子搬到待清理區，名稱為 `<job>@<attempt>.<納秒時間>-<pid>-<序號>`；目的名稱若已存在就不搬。
     2. 搬進去之後立即以 `remove_dir_all` 刪除（不跟隨 symlink）。
     3. 每次 `uid_lease::tick`（Container 部署）先 sweep 待清理區，清掉所有殘留項目。只有 root daemon 會放東西進去，所以 sweep 不看簽章；sweep 失敗寫 doctor，下一輪再試，不中斷 tick。
     4. rename 失敗（含 EXDEV）就寫 doctor，**不在原地刪**，target 留在 worktree，等 worktree 整個刪除；不擋租約。
   - **待清理區的位置：worktree root 的上一層加固定名稱 `build-cache-reclaim`，容器內是 `/claim/build-cache-reclaim`。** 理由：
     - 與 worktree 在同一個檔案系統：`thala-ctl` 只把 `thala-claim` volume 整個掛在 `/claim`（`scripts/container/thala-ctl.d/common.sh`），`/claim/worktrees` 與它是同一個 volume，rename 不跨檔案系統。若部署讓 worktree root 自成一個掛載點，rename 會回 EXDEV，依上一點處理。
     - 不放在 worktree root 內。下列掃描都以 worktree root 或逐租約明列的路徑為起點，看不到它：
       - doctor／exit-gate 的 `orphan_worktrees`：`cli.rs::add_live_doctor_counts` → `scan_worktree_directories` 只走 worktree root，並把含 `.git` 的目錄算成 worktree（target 內可能有測試建的 Git fixture）；`git worktree list` 只列已登記的 worktree。
       - `residual_local_branches`、`residual_temporary_refs`：只看 Git ref。
       - `worktree_reconcile` 與 `managed_worktree_directories`：只走 worktree root 下三層。
       - worktree 摘要：只走該 worktree。
       - isolation 探針：peer 清單逐租約明列 worktree、job home、skill mount、attempt objects、`/proc`、`/state`，不列舉 `/claim`。
       - 租約清理：`cleanup_pending` 只看 job home、tmp、attempt objects、skill mount、candidate-test 的 `<job>@<attempt>`；`worktree_owned_by_uid` 只看 worktree root 第一層；`residual_count` 只掃 `/tmp`、`/dev/shm`、`/dev/mqueue`。
       - retention 只走 isolation、runtime、job home、job tmp、skill mount、skill cache、backups 與 releases；`rediscover_orphan_runtime_directories` 只走 runtime root。
       - volume 身分檢查只看 marker 與有無資料（`/claim` 本來就有資料）。
       - `disk.rs` 的 `worktree_bytes` 只走 worktree root；volume 用量（statvfs）會算到待清理區，這是正確的，因為它待清理期間確實佔空間。
     - 名稱不以 `worktrees` 開頭，避免任何以字串前綴判斷「是否在 worktree root 內」的比對誤判。
     - 由 worktree root 推導，不新增 `RuntimePaths` 欄位；Local 部署的 `tick` 直接返回，不會建立。
   - **待清理區的權限與上層驗證**（sol 增量審查 H1、M2，編排者裁決，2026-11-20）：
     - **建立**：由 root daemon 在第一次需要時建立，Linux 直接以 `DirBuilderExt::mode(0o700)` 建立，建立後再驗證一次；擁有者是 daemon 自己（容器內為 root）。
     - **上層驗證（H1）**：每次搬入與每次 sweep 之前，從待清理區的上一層一路 lstat 到 `/`（容器內是 `/claim` 與 `/`），每一層都必須是真目錄、不是 symlink，擁有者是 root 或 daemon 自己，而且沒有 group／other 寫入權限（`mode & 0o022 == 0`）。待清理區的路徑不是絕對路徑（worktree root 設成相對路徑）時，上層只走得到 cwd，同樣拒用。任何一層不符就拒用待清理區：不搬入（target 留在 worktree）、不 sweep，寫 doctor `WorktreeCleanupFailed`，detail 寫明是哪一層，不擋租約。只驗證待清理區本身不夠：若上層可被其他 UID 寫入，對方雖然進不了 0700 目錄，仍可把整個待清理區改名、在原位置放一個指向外部的 symlink，sweep 以路徑重新解析時 symlink 成了中間元件，root 就會刪到外部內容。上層都只有 root 能改時，這條置換路徑不存在。
     - **待清理區本身**：必須是真目錄、不是 symlink，擁有者是 daemon 自己；不符就拒用（同上）。**只有 mode 不是 0700（M2）**時，在上層已通過驗證的前提下就地 chmod 成 0700，並寫一筆 doctor 紀錄（detail「…的權限為 0755，已修正為 0700」），照常使用。這處理建立與 chmod 之間中斷（舊版先 `create_dir` 再 chmod）或 umask 異常留下的狀態，不再永久拒用。
     - **標準配置**：上一層 `/claim` 由 image 建立為 root 擁有、0755（`docker/Dockerfile`；named volume 第一次掛載時沿用 image 掛載點的擁有者與權限），`/` 也是 root 0755，所以通過驗證；job UID 不能在 `/claim` 建立項目，無法預先佔用名稱。`layout.rs` 只管 `/claim` 底下各子目錄，不檢查 `/claim` 這一層，上層驗證補上了這一點。
     - **不做 fd 錨定**（`openat`／`renameat`／`unlinkat`），依裁決只靠上層驗證。理由：上層每一層都只有 root 能寫入時，驗證之後以路徑重新解析，不會被非 root 的 UID 置換，TOCTOU 的前提不成立；fd 錨定要改寫 rename、sweep 與遞迴刪除，改動面大。殘餘風險：同一個容器內其他以 root 執行的行程（例如 `thala-ctl exec-root` 的操作者命令）仍可在驗證之後改動路徑；job 不是 root，`no-new-privileges` 也擋住提權。
     - job UID 無法進入 0700 的 root 目錄，所以搬進去之後即使該 UID 被下一個租約重用，新 job 也碰不到殘留檔。
     - **測試掛點**：測試行程不是 root，暫存目錄又在 sticky、world-writable 的 `/tmp` 之下。`#[cfg(any(test, feature = "test-support"))]` 的 `test_set_build_cache_trust_boundary` 讓上層驗證走到暫存目錄（含）為止，`test_set_build_cache_daemon_uid` 覆寫「daemon 自己的 uid」以模擬擁有者不符。正式 image 不能啟用 test-support（`docker/build.sh` 拒絕 prod 加 `--test-support`），這兩個掛點預設也不生效。另有一則不設邊界的測試，確認完整走訪會拒絕 world-writable 的 `/tmp`。
   - **失敗處理**：
     - 錯誤由呼叫點自己接住，不以 `?` 傳回 `recover_one`。`tick` 以 `?` 逐一處理租約，往上傳會中斷同一輪其他租約的回收。
     - 接住後 `eprintln!`，並寫 doctor `WorktreeCleanupFailed`（既有種類）。detail 依失敗點分成「builder worktree target 回收失敗：搬到待清理區失敗／待清理區不可用／待清理區刪除失敗，下一輪 sweep 重試…」與 sweep 的「builder target 待清理區清除失敗，下一輪重試…」「builder target 待清理區不可用，本輪不 sweep…」；不擋租約釋放。
     - **紀錄同時放進 `uid_lease::tick` 的回傳值**（sol 審查 F1）。正式主迴圈（`bin/thala-daemon.rs`）每輪以 `schedule::tick_runtime` 收到的 entries 加上其他來源，經 `write_daemon_doctor` 整份重寫 `daemon-doctor.json`；只靠 `append_doctor_entry` 直接寫檔的紀錄會在同一輪被蓋掉。`append_doctor_entry` 保留，既有測試與行為不變。既有的 harness-config 清理失敗（`HarnessConfigWriteFailed`）是同一類問題，一併放進回傳值，屬於純加法。
     - 不做跨輪保留：doctor 反映本輪狀態。搬入後刪除失敗的內容留在待清理區，下一輪 sweep 若仍失敗會重新產生紀錄；rename 失敗的那一輪之後租約已釋放，紀錄只出現在那一輪（target 留在 worktree，不佔待清理區）。
     - detail 不以 `error:` 開頭，所以不會讓 `doctor --strict` 拒絕；這個種類也不在 `cli_m4/health.rs::unhealthy_doctor` 的清單內，不會把容器判成 unhealthy。
   - **不影響 §17F.4 與產出**：不刪 worktree、不寫 `worktrees` 表、不動 `deleted_seq`。四條件、candidate、candidate ref 與 `OutputNotPreserved` 的判定都只看 DB 事實；`OutputNotPreserved` 時 worktree 仍完整保留給 owner，只少了建置快取。target 在 `.gitignore` 內，不可能是產出的一部分。
   - **後續 job 不需要這份 target**：gate、review 與 SemanticRepair 各有自己的 worktree（路徑含 attempt 編號），從 candidate commit checkout 並自行建置。查核範圍內沒有收取後還會讀 builder target 的路徑。
   - 未啟動事故的清理路徑（`RootUnlaunchedCleanup`）不改：從未 spawn 的 attempt 沒有 target。

4. **兩者的作用不同**：(a) 降的是單一 job 執行中的峰值，也就是這次事故的直接原因；(b) 只回收已收取的 builder 的 target，降的是多張 claim 並行時的累積量，對執行中的峰值沒有作用。

5. **regression**：
   - `wrapper.rs` 檔尾的 `m5_exit_p12_tests`（unix）：
     - `m5_exit_p12_container_agent_environment_is_whitelist_plus_cargo_settings`（Linux）：Container 部署、harness job，以 `container_cargo_pairs(Container)` 呼叫 `job_environment_values`。斷言鍵集合完全等於 §8.3 白名單加三個鍵、三個鍵都是 `0`、`GIT_OBJECT_DIRECTORY` 與 `GIT_ALTERNATE_OBJECT_DIRECTORIES` 仍在、沒有 `CARGO_TARGET_DIR`；`launch.env` 預先把三個鍵設成 `1`，結果仍是 `0`。
     - `m5_exit_p12_local_agent_environment_unchanged`：`container_cargo_pairs(Local)` 為空；Local 的環境與傳空時完全相同，沒有這三個鍵，`CARGO_TARGET_DIR` 仍是 `<worktree>/target`。
   - `uid_lease.rs` 測試模組的 `m5_exit_p12` 子模組（unix，都經 `tick`）：
     - `m5_exit_p12_release_reclaims_builder_worktree_target`：已收取、有合法標記 → target 被刪，worktree 其他檔案仍在，租約釋放，doctor 與 tick 回傳值都沒有回收失敗；待清理區是 daemon 自己擁有、0700 的真目錄，而且已清空。
     - `m5_exit_p12_target_kept_until_job_collected`：未收取時 tick，target 仍在、租約未釋放；補上結果列並登記收取之後再 tick，target 被刪、租約釋放。
     - `m5_exit_p12_target_without_cachedir_tag_is_kept`：缺標記、簽章不符、簽章截斷、空檔、標記是目錄，五種都不刪，租約照常釋放。
     - `m5_exit_p12_target_symlink_is_never_followed`：`target` 是指向 worktree 外目錄的 symlink，或 `CACHEDIR.TAG` 是指向外部合法標記的 symlink；外部目錄完整保留，租約照常釋放。既有的交還步驟會以 lchown 把 worktree 內的 symlink 交給 Core，非 root 的測試行程只能 lchown 給自己，所以這一則的 Core 身分取測試行程自己的 uid／gid。
     - `m5_exit_p12_non_builder_pool_target_untouched`：planner、reviewer、candidate_test 三個池都不刪，租約照常釋放。
     - 失敗注入用 `#[cfg(any(test, feature = "test-support"))]` 的 thread_local 掛點：`test_fail_next_build_cache_remove` 讓下一次刪除待清理區項目（搬入後立即刪除或 sweep）回錯，`test_fail_next_build_cache_rename` 讓下一次搬移在 rename 之前回錯。CI 有以 root 執行的場次，不能用 chmod 製造失敗；EXDEV 也無法在單一檔案系統的測試環境重現。
     - `m5_exit_p12_reclaim_failure_records_doctor_without_holding_lease`（rename 成功、刪除失敗）：同一輪另有一筆 builder 租約排在失敗那筆之後。結果：tick 回傳值與 doctor 檔都有一筆該 job 的 `WorktreeCleanupFailed`，detail 不以 `error:` 開頭；target 已搬出 worktree，內容留在待清理區；兩筆租約都釋放，第二筆的 target 照常回收；下一輪 tick 的 sweep 清掉殘留，不再有紀錄。
     - `m5_exit_p12_staged_remainder_without_tag_is_swept_next_tick`：模擬刪到一半中斷（待清理區的項目已沒有 `CACHEDIR.TAG`、內容殘留）。下一輪 sweep 注入失敗時，該輪回傳值重新帶出紀錄、內容不刪；再下一輪清掉。
     - `m5_exit_p12_rename_failure_keeps_target_in_place`：rename 失敗時 target 與標記原封留在 worktree，待清理區沒有東西，回傳值有「搬到待清理區失敗」，租約照常釋放。
     - `m5_exit_p12_untrusted_reclaim_area_is_not_used_or_followed`：待清理區是指向外部目錄的 symlink 或一般檔時，target 不搬、sweep 不跟隨也不刪（外部目錄的檔案保留），sweep 與回收各一筆紀錄，租約照常釋放。
     - 上層驗證（H1；這幾則把 worktree root 改到 `<tmp>/claim/worktrees`，待清理區在 `<tmp>/claim/build-cache-reclaim`）：
       - `m5_exit_p12_reclaim_area_rejects_writable_ancestor`：`<tmp>/claim` 為 0775（group 可寫）或 0757（other 可寫）時，target 不搬、待清理區既有殘留不 sweep，sweep 與回收的兩筆紀錄都寫明是 `<tmp>/claim` 這一層，租約照常釋放。
       - `m5_exit_p12_reclaim_area_rejects_symlinked_ancestor`：`<tmp>/claim` 是指向真目錄的 symlink 時同樣拒用，紀錄寫明該層是 symlink。
       - `m5_exit_p12_reclaim_area_rejects_foreign_owned_ancestor`：該層擁有者不是 root 也不是 daemon 時拒用，也不建立待清理區。非 root 時以 `test_set_build_cache_daemon_uid` 覆寫 daemon uid；以 root 執行時把該層 chown 給一般 UID。
       - `m5_exit_p12_standard_layout_reclaim_area_is_usable`：上層為 daemon 擁有、0755 的標準配置可以使用，回收成功、待清理區為 0700。
       - `m5_exit_p12_full_ancestor_walk_rejects_world_writable_tmp`：不設信任邊界時一路走到 `/`，`/tmp`（world-writable）被拒絕；`/tmp` 不是 world-writable 的真目錄、或無法在其中建立暫存目錄時略過。
       - `m5_exit_p12_relative_reclaim_area_is_rejected`：worktree root 是相對路徑時拒用，不建立目錄、不寫紀錄。
     - `m5_exit_p12_interrupted_creation_mode_is_repaired`（M2）：預先放一個擁有者正確、0755、內含殘留的待清理區；tick 之後變成 0700，回傳一筆「權限為 0755，已修正為 0700」，殘留被 sweep、target 照常回收，租約釋放；下一輪沒有紀錄。
     - `m5_exit_p12_cleanup_failures_survive_daemon_doctor_publication`：harness-config 清理失敗與 target 搬移失敗都出現在 tick 回傳值；以正式主迴圈同一個寫出函式 `envelope_io::write_doctor_entries` 重放發布，兩筆都還在。`write_daemon_doctor` 是 bin 的私有函式（本輪 entries 加容器項目後呼叫 `write_doctor_entries`），而 `schedule::tick_runtime` 會碰到行程全域的 storage-fault 閂、磁碟取樣與 docker 探測，並行測試下結果不穩定，所以不經它測。
     - `m5_exit_p12_reclaim_area_is_not_an_orphan_worktree_for_exit_gate`：檔案型 store、初始化過的 Git repo，`release_root` 指到暫存目錄（`exit_gate_view` 會讀 `release_root/current`，不得碰到容器內真實的 `/releases`）；target 內有含 `.git` 的測試 fixture，刪除注入失敗後留在待清理區。`exit_gate_view` 的 `orphan_worktrees` 與 `residual_local_branches` 都是 0；對照組把同一個項目搬進 worktree root，`orphan_worktrees` 變成 1。
   - 變異確認（實作時以暫時修改驗證後還原；括號內是會失敗的測試，名稱省略前綴）：
     - 拿掉上層驗證（full_ancestor_walk、rejects_foreign_owned、rejects_symlinked、rejects_writable）；
     - 拿掉絕對路徑檢查（relative_reclaim_area）；
     - 拿掉 mode 修復、改為拒用（interrupted_creation_mode_is_repaired）；
     - 拿掉 sweep（interrupted_creation、rejects_symlinked、rejects_writable、reclaim_failure、staged_remainder、untrusted_reclaim_area）；
     - rename 改成原地刪（reclaim_failure、staged_remainder、exit_gate）；
     - 清理失敗不放進回傳值（cleanup_failures_survive、interrupted_creation、三則 rejects_*、reclaim_failure、rename_failure、staged_remainder、untrusted_reclaim_area）；
     - 不驗證待清理區本身（interrupted_creation、untrusted_reclaim_area）；
     - 拿掉呼叫點（除 without_tag、symlink、non_builder、full_ancestor_walk 之外的 13 則；relative_reclaim_area 加入前量測）；
     - 把錯誤改成以 `?` 傳回（cleanup_failures_survive、exit_gate、三則 rejects_*、reclaim_failure、rename_failure、staged_remainder、untrusted_reclaim_area）；
     - 不分池（non_builder）；
     - 拿掉簽章條件（without_tag、symlink）；
     - 改用會跟隨 symlink 的 `fs::metadata`、開檔不帶 `O_NOFOLLOW`（symlink）；
     - 把回收移到收取判定之前（kept_until_collected、reclaim_failure、rename_failure、cleanup_failures_survive）。
   - 既有測試不改且通過：`m5_realrh_r39_container_build_and_test_environment_only`、`s11_6_*`（含 `s11_6_job_env_is_whitelist_only`、`s11_6_lease_accepts_launch_managed_three_component_worktree`）、`m5_cdx_cleanup_*` 與 uid_lease 測試模組全部；F-CHD12 無新登記。

6. **限制與 RC 待核**：
   - **`configure_child` 那一行接線沒有 host 單元測試。** Container 設定下 `configure_job_environment` 會先呼叫 `configure_cargo_vendor`，host 上沒有 `/opt/thala/cargo-vendor` 就回 `NotFound`，所以第 5 點的測試量的是同一組鍵值來源，不是 `configure_child` 本身。本包不做容器內測試，由編排者在新 RC 彩排時讀 agent 行程的環境變數，確認三個鍵都是 `0`。
   - **target 會縮小多少沒有直接量測。** 間接根據來自編排紀錄：gate 在同一組環境下，integration 約 1.86G、unit 約 0.76G（原紀錄沒有註明是 `target` 還是整個 gate worktree）；builder 用預設環境時是 19G～52G。agent 若另跑 clippy、`--release` 或交叉編譯，每一種都是另一份產物，實際值可能是前述數字的數倍。RC 彩排重跑 s9-review 範本，在 builder 執行中與收取後各記一次 `du`：確認執行中 `target/debug` 的量級，以及收取後 builder worktree 內已沒有 `target`。
   - 關掉 incremental 之後，agent 在同一個 job 內重複建置會變慢；gate 自 R39 起就是這個設定。
   - **已知限制：刪除在 root daemon 主迴圈內同步執行，沒有時間或項目上限。** 搬入後的立即刪除與 tick 開頭的 sweep 都是如此，大型 target 會延後同一輪後續租約與主迴圈的其他工作。原本這一步要對整個 target 遞迴 chown，改成先刪，總 I/O 是減少的；(a) 也讓 target 小很多。本包依裁決不加上限。
   - 刪到一半中斷或刪除失敗時，剩下的內容留在待清理區，下一輪 sweep 續清，不再依賴簽章（sol 審查 F2）。
   - 待清理區本身與上層的驗證都只看擁有者 uid 與 mode，不驗 gid（root 建立時 gid 為 root；上層的 group 寫入權限已由 `mode & 0o022` 排除）。
   - 上層驗證不做 fd 錨定，殘餘風險是同一個容器內其他 root 行程在驗證之後改動路徑（見第 3 點）。
   - `tick` 本身回錯的那一輪，回傳的紀錄整份丟失，只留 stderr 與 `append_doctor_entry` 直接寫檔的那一份（會被同輪發布蓋掉）。路徑驗證失敗的回收一定接著 `set_worktree_identity` 回錯，所以屬於這一類；這是既有的租約回收錯誤路徑（`schedule::tick_runtime` 記 stderr 後回空集合），本包不改。
   - 若 rollback 到沒有 sweep 的舊版，待清理區的殘留不會被清，要手動刪除 `/claim/build-cache-reclaim` 的內容。
   - **RC 待核**：root 跨目錄 rename 一棵 job UID 擁有的樹，只在非 root 的 host 測試跑過，沒有在真容器內驗證。彩排在 builder 收取後確認 `/claim/build-cache-reclaim` 是 root 擁有、0700、已清空，且 doctor 沒有 `WorktreeCleanupFailed`。
   - **RC 待核（上層驗證）**：容器內 `/` 與既有 `thala-claim` volume 的 `/claim` 的擁有者與 mode 沒有實測；任一層不符時，回收會整個停用並每輪寫 doctor。彩排前先在容器內 `stat / /claim`，確認兩者都是 root 擁有、沒有 group／other 寫入權限。
   - 測試的上層驗證走到暫存目錄為止（信任邊界掛點），一路走到 `/` 的只有 `/tmp` 那一則；擁有者不符那則以 root 執行時的分支（把該層 chown 給一般 UID）沒有實際跑過。
   - agent 偽造 `CACHEDIR.TAG` 無害：只會刪到它自己 worktree 內名為 `target` 的目錄，而且是在收取之後。
   - worktree 摘要仍會讀完整個 target（`AgentExited` 與 `BeforeHarvest` 各一次，在 root 主迴圈內）。(a) 讓它變小，但結構問題還在，建議併入 #22 評估。
   - issue #32 的第二項（單一 claim 的磁碟預算與超限處理，issue 寫明與 #22 一併設計）與第三項（prompt 契約說明正式驗證由 gate 執行）不在本包範圍，issue 不因本包關閉。

   對應 §13.5 第 86 列。

### 4.16 定稿清單

WP8 追補說明（實作期修訂，見 §4.15a WP8）：IsolationIncidentRecord／EgressResolutionRecord／EgressVerdictRecord 的已合併契約以 §4.3a／§4.8 欄位表為準；下列 117 個為 WP6 回寫後對齊的機械抽取清單，WP8 相關型別仍以各節欄位表為準。EXACT_WHITELIST 的同步缺口見 §14.6 WP8-07，本文件包不變更凍結白名單。

**新 pub 型別（117 個：thala-domain 115、thala-daemon 2；r5 +11、r6 +1、WP6 回寫補列既有 `SupersededCohortView` 1 皆在 thala-domain；WP1 型別範圍，`JudgmentProviderPort` 由 WP14 交付；`EXACT_WHITELIST` 由規格抽取重生）**：
- `measurement.rs`（35）：`MeasurementFreezeRecord`、`WallClockPolicyKind`、`StatDefinitionKind`、`RouteVersionKind`、`SuspensionClockKind`、`CohortItemKey`、`LaneKind`、`MeasurementLaneRecord`、`CohortMembershipView`、`CohortIssueEventKind`、`CohortIssueEventRecord`、`ApprovalWaitRecord`、`ClaimClockView`、`CohortOutcomeKind`、`CohortItemView`、`StatSummaryView`、`PriceRecord`、`PriceTableRecord`、`NormalizedCostRecord`、`ArmKind`、`ControlSampleRecord`、`MergeBypassVerdict`、`CleanupGateView`、`ExitGateVerdict`、`CohortReportView`、`SupersededCohortView`、`ParallelWindowView`、`ReservationAuditView`、`QueueTelemetryView`；r2：`OwnerSignoffRecord`、`SignoffSubjectKind`、`IssueSkipReason`、`RegisteredIssueRecord`、`BuildCohortView`；r4：`UnattributedBreakGlassView`；`projection.rs`：`SubmitPlacementRecord`；`resource.rs`：`ConcurrencyLimitRecord`（r4：measurement.rs 計 36）
- `intervention.rs`（22）：`InterventionKind`、`InterventionSourceKind`、`InterventionActionKind`、`InterventionRecord`、`InterventionFollowUpRecord`、`InterventionError`、`OperatorActionRecord`、`OperatorActionClassKind`、`OperatorAuditVerdict`、`StateWitnessRecord`、`WitnessMismatchKind`、`WitnessVerdict`；r2：`InterventionRetractionRecord`、`CommandClassRecord`、`OpsChainReceipt`、`MutationAuditRecord`、`MutationAuditKind`、`JobCheckpointKind`、`WorktreeDigestRecord`；r3：`MutationOpKind`、`MutationAuditRetractionRecord`、`MutationAuditRollupRecord`；r4：`FollowUpIssueVerdict`；r5：`FollowUpFetchKind`、`FollowUpIssueCheckRecord`；r6：`ForgeIssueRecord`（計 26）
- `trial.rs`（19）：`TrialEnvelopeRecord`、`HarnessEnvelopeRecord`、`EnvelopeLimitKind`、`EnvelopeCondition`、`EnvelopeUsageView`、`ProviderKind`、`ProviderThrottleRecord`、`ThrottleCondition`、`ReadinessCheckKind`、`ReadinessOutcomeKind`、`ReadinessView`、`InjectionKind`、`FaultInjectionRecord`、`IsolationProbeRecord`、`IsolationVerdict`、`EgressSampleRecord`、`EgressVerdict`；r2：`SuspensionCauseKind`、`EgressHostEventRecord`
- `capability.rs`（10）：`CapabilityTierKind`、`CapabilityEvidenceKind`、`ModelCapabilityRecord`、`CapabilityTierSetRecord`、`ReviewerTierRuleKind`、`ReviewerTierVerdict`、`TierSelectionTrace`、`ShadowInputRecord`、`ShadowResultRecord`、`ShadowAuditView`
- `evidence.rs`（5）：`QualityDimensionKind`、`QualityMissingReason`、`QualityCaptureKind`、`ReviewQualityRecord`、`ModelEvidenceView`
- r4 `child_claim.rs`（5）：`ChildClaimAllowanceRecord`、`ChildAuthorizationSourceKind`、`ChildClaimIntent`、`ChildClaimRefusalReason`、`ChildClaimSpawnRecord`
- r4 `judgment_provider.rs`（4；r5 計 11）：`JudgmentProviderKind`、`JudgmentProviderRecord`、`JudgmentCallOutcomeKind`、`JudgmentProviderCallRecord`；r5：`JudgmentEndpointRefusalReason`、`JudgmentCallDeferralReason`、`JudgmentOutboundRecord`、`JudgmentModelRef`、`JudgmentPayloadRefusalReason`、`JudgmentProxyRefusalReason`、`JudgmentProxyEventRecord`
- r5 `budget.rs`（2，既有檔 additive，§13.5 第 19 列）：`HoldSettlementOutcome`、`HoldSettlementRefusalReason`
- thala-daemon（2）：`HarnessConfigFileRecord`；r4：`JudgmentProviderPort`（`judgment_provider/mod.rs`）

**變更型別（additive）**：`Authorization`（+`measurement_freeze`）、`ResourceFacts`（+4 欄）、`FallbackTrace`（+`tier`）、`DoctorKind`（+13 變體；r2 +4）、`HarnessKind`（+`Copilot`）、`ApiEndpointKind`（+`GoogleVertex`）、`ApiProfileRecord`（+`provider_env`）、`HarnessCommandTable`（+`config_files`）、`DaemonConfig`（+7 欄；r4 再 +4）。`SubmitRecord` 不變。**r4 既有型別 additive**（m5-owner-13、-14、-18；§13.5 逐處列出）：`Authorization`（+`child_claim_allowance`）、`ClaimFacts`（+`child_spawns`）、`NextAction`（+`CreateChildClaim`）、`BlockedReason`（+`ChildClaim`）、`Producer`（+`CreateChild`）、`DoctorKind`（+3：`FollowUpIssueUnverified`、`ChildClaimRefused`、`JudgmentProviderDegraded`）。

**r5 變更**：既有型別 `LedgerKind`（+`Hold`、`HoldSettle`、`HoldRelease`；m5-owner-23）、`DoctorKind`（+3：`ChildHoldPending`、`JudgmentProxyRefused`、`ShadowPayloadRefused`）、`DaemonConfig`（`judgment_providers` 改 `Vec<serde_json::Value>`，+`judgment_proxy_port`、`shadow_queue_capacity`、`child_allowance_cap`）。本章新型別（仍屬 WP1 首次交付）：`MeasurementFreezeRecord`（+5 欄）、`ChildClaimIntent`（+`parent_authorization_version`）、`ChildClaimRefusalReason`（+`SpawnRecordMissing`、`ParentAuthorizationChanged`）、`InterventionRecord`（+`occurred_unix`）、`FollowUpIssueVerdict`（+4 變體）、`UnattributedBreakGlassView`（+`occurred_unix`、`direct`）、`CohortReportView`（`follow_up_issues` 加 check id、+`unattributed_non_direct`、+`break_glass_events`）、`ReservationAuditView`（+`open_holds`、`stale_holds`）、`ShadowAuditView`（+3 欄）、`EgressVerdict`（+`JudgmentProxyBypass`）、`JudgmentProviderRecord`（`endpoint_url` 改 Option、−`endpoint_host`、`monthly_cost_cap_micros` 改 Option）、`JudgmentCallOutcomeKind`（−3、+`ProxyRefused`、`PayloadRefused`）、`JudgmentProviderCallRecord`（−`remote_addr`、+`proxy_event`、+`deferral`、attempt 0 語意）、`JudgmentProviderPort::ask`（收 `JudgmentOutboundRecord`）。函式：新增 `hold_reservation_id`、`hold_settlement_key`、`hold_settlement_for`、`rederive_child_authorization`、`approve_allowance_for`、`follow_up_issue_marker`、`break_glass_events`、`strict_endpoint_check`、`judgment_proxy_verdict`、`outbound_payload_for`、`recomputed_cost_micros`；簽章變更 `follow_up_issue_verdict`、`provider_call_allowed`、`egress_verdict`、`container_egress_verdict`、`shadow_result_final`（語意）。

**r6 變更**（N2、N3、N6、N9；本章新型別的修改仍屬 WP1 首次交付）：`FollowUpFetchKind`（−`NotModified`、−`NoToken`、−`BudgetExhausted`，餘 4 變體）、`FollowUpIssueCheckRecord`（註解：markers 規則、http_status 與欄位形狀）、`HoldSettlementRefusalReason`（`HoldNotOpen` 拆為 `HoldMissing`、`HoldAlreadySettled`）、`JudgmentCallDeferralReason`（+`ProxyUnavailable`）、`ReadinessCheckKind`（+`FollowUpPolicy`）；新型別 `ForgeIssueRecord`；新純函式 `follow_up_issue_markers`、`follow_up_fetch_kind`。thala-daemon 既有型別 additive：`ForgeFetchRecord`（+`issue`；§13.5 第 20 列，WP15）。

**r7c 變更**（m5-owner-64；實作期修訂，見 §4.15a WP16）：既有型別 additive——`ClaimFacts`（+`spawn_record`、+`child_outputs`）、`InputManifest`（+`child_inputs`）、`Producer`／`AuthorizedProducer`（+`WaitParentIntegration`）、`WaitingCondition`（+`ParentIntegration`）；`ScheduledProducer` 不變。新純函式 `child_output_ready`、`child_output_integrated`（`child_claim.rs`）；store 內部掛點 `cascade_parent_done_tx`（`pub(super)`）。新 pub 型別數不變（116）。

**WP4 實作期變更**（實作期修訂，見 §4.15a WP4）：本章新型別 additive——`TrialEnvelopeRecord`（+`claude_kilo_tokens_per_basis_point`）、`EnvelopeUsageView`（+`model`）；0006 `envelope_observations`（+`model`，可空）；store API `write::{start_suspension_if_none,resume_suspension,record_control_group_report}`、`facts::latest_control_group_report_unix`；CLI 旗標 `submit --lane`／`--spec-input`、`trial envelope status|resume --control-group-stdin`；既有型別 additive 欄位見 §4.3a、§4.4、§4.8。新 pub 型別數不變（116）。

**r2 對本章新型別的欄位修改**（仍屬 WP1 首次交付，不是既有型別變更）：`MeasurementFreezeRecord`（+13 欄）、`MeasurementLaneRecord`（+`signoff`）、`CohortMembershipView`（註解）、`CohortIssueEventRecord`（+3 欄）、`InterventionRecord`（+`signoff`）、`OperatorActionClassKind`（語意）、`WitnessVerdict`（+4 變體）、`ClaimClockView`（`wall_secs`→`adjusted_wall_secs`）、`CohortItemView`（+4 欄、`wall_secs` 拆為 `raw_wall_secs`／`adjusted_wall_secs`）、`ControlSampleRecord`（+5 欄）、`CohortReportView`（+5 欄、`wall_secs` 改為 `adjusted_wall_secs`）、`ParallelWindowView`（+1）、`EnvelopeUsageView`（改 2 欄）、`ReadinessCheckKind`（+4 變體）、`IsolationProbeRecord`（+`checkpoint`）、`IsolationVerdict`（+`Diverged`）、`EgressSampleRecord`（`job` 改 Option、+2 欄）、`EgressVerdict`（改 1 變體、+`NoHostEvidence`）。函式簽章變更：`effective_concurrency_limit`、`wall_time_secs`、`classify_operator_action`、`violates_direct_rescue`、`isolation_verdict`、`egress_verdict`；新增 `target_branch_allowed`、`not_counted_intervention_kinds`、`candidate_intervention_kinds`、`mutation_audit_verdict`、`worktree_digest_verdict`、`ops_receipt_verdict`、`attribute_unbound_intervention`（r4 刪除，m5-owner-8）、`tier_coverage_gaps`。

**r3 對本章新型別的修改**（仍屬 WP1 首次交付）：`InterventionRecord`（+`detection_key`）、`StateWitnessRecord`（+`rowid_gap`）、`WitnessMismatchKind`（+`RowidGapGrew`）、`WitnessVerdict`（`UnattestedUpdate` 改名 `UnattestedMutation`、+`retracted`）、`MutationAuditRecord`（`observed_unix` → `op`＋`facts_seq_hint`）、`SignoffSubjectKind`（−`CodexExitWaiver`，m5-owner-5）。函式簽章變更：`witness_verdict`（actual 改 `(count, max_rowid)`）、`mutation_audit_verdict`（+`retractions`）；新增 `detection_key_for`、`rollup_range_eligible`。

**r4 對本章新型別的修改**（仍屬 WP1 首次交付）：`SubmitPlacementRecord`（−`parent`、−`child_name`；m5-owner-13）、`InterventionFollowUpRecord`（`follow_up_claim` → `issue: CohortItemKey`、+`recorded_unix`；m5-owner-8）、`InterventionError`（+`FollowUpRepoMismatch`）、`CohortItemView`（−`attributed_interventions`、+`child_claims`）、`CohortReportView`（`unattributed_interventions` → `unattributed_break_glass`、+`follow_up_issues`、+`judgment_provider_cost_micros`、+`cost_ratio_with_judgment_milli`）、`ShadowResultRecord`（+`provider_id`、+`final_call`、`imported_seq` → `recorded_seq`）、`ShadowAuditView`（`results_imported` → `results_recorded`、+`missing_results`、+`pending_results`、+`provider_calls`、+`provider_cost_micros`）、`ReadinessCheckKind`（+`JudgmentProvider`）。函式：刪除 `attribute_unbound_intervention`；簽章變更 `validate_submit_m5`（−`parent`）、`egress_verdict`（+`provider_calls`、+`provider_hosts`）；新增 `follow_up_issue_verdict`、`unattributed_break_glass`、`container_egress_verdict`、`child_claim_id`、`derive_child_authorization`、`authorization_within`、`child_spawn_evaluation`、`provider_call_allowed`、`normalize_provider_reply`、`shadow_result_final`。

**非型別名稱**：常數 `TAXONOMY_REVISION`、`MUTATION_AUDIT_TRIGGERS`、`MUTATION_ATTEST_TABLES`（r2；r3：前者 84 個）；store 內部函式 `install_mutation_attest`（r3，`pub(crate)`）；CLI 子命令（§4.14）；環境變數 `THALA_PI_ENDPOINT`、`THALA_COPILOT_BIN`、`THALA_OP_ID`（r2）（其餘 harness 環境變數名以 SP1～SP3 結論為準）；WP4 test-support 專用 `THALA_TEST_M5_EXIT_DIR`；分支名 `m5-trial`、`m5-inject`、`m5-evidence`（暫定，Q-E1）；sync-creds 名稱 `copilot`、`pi-vertex`、`github`、r4：`jev`；r4 常數 `CHILD_CLAIM_MAX_DEPTH`；r4 固定服務 UID `judgment`（23013）；r4 store 內部函式 `spawn_child_claim`；r4 `pub(crate)` 的 `ProviderTable`、`build_provider_table`；r5：常數 `JEV_ENDPOINT_HOST`、`JEV_ENDPOINT_PORT`、`JEV_ENDPOINT_PATHS`、`HOLD_RESERVATION_PREFIX`；固定服務 UID `judgment-proxy`（23014）；binary `thala-judgment-proxy`；`pub(crate)` 的 `JudgmentApiKey`、`outbound_secret_scan`；store 內部函式 `settle_child_hold`；檔案 `thala-daemon/src/{trial_sampler,shadow}.rs`、r4：`thala-domain/src/{child_claim,judgment_provider}.rs`、`thala-daemon/src/judgment_provider/{mod,jev,worker}.rs`、`thala-daemon/src/cli_m5/*.rs`、`thala-daemon/src/agents/copilot.rs`、`thala-daemon/src/bin/thala-isolation-probe.rs`、`crates/thala-daemon/harness/copilot.json`、`docker/harness/copilot-wrapper.sh`（r4：r3 的 `scripts/jev-shadow-eval.py` 取消）、`scripts/container/thala-ctl.d/{m5,ops-log,advance-target,egress-capture}.sh`、`docker/tests/{m5_trial_driver,m5_gc_readback}.py`、`docker/tests/m5.sh`、`docs/m5-measurement-freeze.md`、`docs/m5-spikes.md`、`docs/m5-control-group.schema.json`、`docs/runbook/j13.md`～`j26.md`、`docs/m5-exit/*`（在 `m5-evidence`，含 `signoffs.json`、`egress/`、`control-group/raw/`）；表名見 §4.13。 r6：store 函式 `record_forge_issue_response`（WP3）；daemon 私有函式 `service_issue_request`、`parse_issue_body`（WP15）；readiness 名 `follow_up_policy`；延後原因值 `proxy_unavailable`。

### 4.17 不變式與 fail-closed 規則總表（每條至少一個 fixture）

| ID | 不變式 | fail-closed 行為 | 強制層 | fixture |
|---|---|---|---|---|
| I-FZ1 | 同時最多一列 active 凍結；凍結內容不可改 | 第二次 install → `REFUSED`；UPDATE 內容 → ABORT | SQL＋CLI | F-FRZ3 |
| I-FZ2 | 凍結有效時，每張提交的授權必須帶 active digest | submit `REFUSED` | domain＋store | F-FRZ6 |
| I-FZ3 | 凍結內容的 taxonomy、counted_kinds、價格表、issues、build-id、路由與現況一致；r2：base commit、三分支、tier 表 digest、扣除上限也一致 | install `REFUSED` | CLI | F-FRZ1、F-FRZ2 |
| I-FZ4 | 報表的價格表與 issues digest 必須等於凍結；repo 凍結檔 digest 必須等於庫內 | `REFUSED`／`FreezeDrift` 阻擋定稿 | CLI | F-BM2、F-FRZ5 |
| I-LNE | lane 只能在提交交易內掛上；lane 必須先 open；lane kind 約束 workflow 與 issue；無 lane 的非 `SatisfyUntilDone` claim 拒收 | 事後掛 lane → ABORT；不符 → `REFUSED` | SQL＋domain | F-LNE2、F-LNE3、F-LNE6 |
| I-ISS | cohort claim 依登記順序；跳號須 skip 紀錄；RC 缺陷 issue 須 `rc_defect_added` | `REFUSED`；skip 超上限阻擋定稿 | domain＋store | F-ISS1～F-ISS6 |
| I-CO1 | cohort＝凍結後提交、綁 active digest、無 lane 的全部 claim；不得以 CLI 參數排除 | report 無排除參數；Open／Unmeasurable 仍進分母 | report | F-RPT1、F-RPT4 |
| I-CO2 | 時間戳缺失 → `Unmeasurable`（失敗）；r2：Timeout 只看 raw，扣除只進 adjusted 且有上限 | 不推估 | domain | F-CLK4、F-CLK7、F-CLK8 |
| I-TGT | r2：凍結有效時 cohort 與 coverage claim 只能指向 `trial_branch`、fault_injection claim 只能指向 `inject_branch`；`advance-target` 不得觸碰 `trial_branch`；定稿輸出不得寫進 trial／inject checkout | ABORT／`REFUSED` | SQL＋domain＋host 腳本 | F-TGT1、F-TGT2、F-C7R7、F-BYP7 |
| I-SGN | r2：lane 開啟、skip、撤回、手動暫停、人工不計入、witness 沖銷、憑證範圍、分支保護、豁免都要有存在且主題相符的 owner 簽註 | 缺 → SQL NOT NULL／CHECK 拒，或 `signoff_gaps` 非空阻擋定稿 | SQL＋report | F-LNE8、F-ISS6、F-RPT13、F-WIT7、F-MUT6 |
| I-IN1 | 介入種類必須在凍結 taxonomy 內 | `REFUSED`；SQL CHECK | domain＋SQL | F-INT1、F-INT2 |
| I-IN2 | `ManualRecovery` decision 只能由 `intervene record --answer` 寫，且同交易有介入列 | 其他路徑 → store 拒絕 | store | F-INT3、F-INT4 |
| I-IN3 | break-glass 含 Direct* 動作 → X3 違反（不論 claim 是否為 None）；r4（m5-owner-8）：每筆 break-glass（已沖銷的 witness 列除外）都要有 follow-up issue 且 forge 讀回判定 `Verified`；凍結期間的 issue 必在 `source_repo`；r5：判定以 forge worker 寫入的 `follow_up_issue_checks` 為準，須含本筆標記、作者在白名單、created ≥ occurred_unix − 300、讀回不超過 24 小時 | `direct_rescue_violations` 非空即 X3 未交付；非 `Verified`（含 `Unverifiable`）阻擋定稿；錯 repo → 觸發器 ABORT | SQL＋report | F-INT6、F-INT7、F-INT12～F-INT16、F-GHR8 |
| I-IN4 | r4（m5-owner-8；r5：m5-owner-25 維持、不加門檻）：claim=None 的 break-glass 不進任何 item 的計入介入、平均介入與零介入率；只列 `unattributed_break_glass`，另列 `unattributed_non_direct`；readiness 以事件數（`break_glass_events`）計 | 報表結構保證（無均攤、無扣減欄位）；事件以時間聚類，與列粒度無關 | domain＋report | F-INT8、F-INT11、F-INT17 |
| I-IN5 | r5（finding 3、m5-owner-21）：follow-up issue 只經 forge worker 以唯讀 token 讀回；report 與主 agent CLI 不持有 token、不 spawn gh；讀回快照 append-only、title／body 原文不入庫；r6（N2）：issue 讀回一律無條件請求、只經 store 入口 `record_forge_issue_response` 寫入，未發請求不寫列 | 觸發器要求讀回對應已登記 follow-up 與同 key 請求；token 檔 forge UID 0400；未登記請求不寫列、標 served 不重試 | SQL＋daemon | F-INT14、F-INT16、F-GHR7、F-GHR8 |
| I-AUD | ops 鏈不斷、檔案存在、無未分類變更動作才可定稿；r2：分類只能取凍結映射表候選，人工不計入需簽註，非最終核准的 decide 不得自動不計入 | `ChainBroken`／`Missing`／`Unclassified` → `REFUSED`；候選外 → `REFUSED` | report＋CLI＋SQL | F-AUD2、F-AUD3、F-AUD7、F-AUD8、F-AUD10 |
| I-WIT | 每個 witness 表 `expected_rows == count(*)`（同一 read transaction 讀，r2）；r3：`rowid_gap` 非 NULL 者 `max(rowid)−count(*) == rowid_gap` | doctor＋自動 BreakGlass 介入列（`detection_key` 去重）＋阻擋定稿；誤報只能 owner 沖銷 | daemon＋report | F-WIT2、F-WIT3、F-WIT6、F-WIT7、F-WIT8 |
| I-MUT | r2：每個被稽核可變表的 (table, row_id) observed 數＝attested 數；r3：涵蓋 INSERT／UPDATE／DELETE，扣除 through 最大一列 owner 沖銷差額後殘差為 0；`sqlite_master` 觸發器集合＝`TRIGGERS`（缺少或多出皆不符） | `UnattestedMutation`／`TriggerSetDrift` → doctor＋自動 BreakGlass(DirectDb)（`detection_key` 去重）＋阻擋定稿；沖銷須綁已沖銷的介入列且計數經觸發器核對 | SQL＋store＋report | F-MUT1～F-MUT7、F-MUT10 |
| I-ATT | r3（finding 3）：每條可寫 store 連線在任何資料寫入前已裝滿 84 個 TEMP attest 觸發器；migration 連線在 migration SQL 後、seed 前安裝；`open_for_restore` 不裝且其 production 呼叫點不得執行資料 DML；production 碼只能經 `connection.rs` 開檔 | helper 失敗 → 開檔失敗；lint 違規 → CI 紅 | store＋lint | F-MUT8、F-MUT2 |
| I-RTN | r3（finding 5）：`mutation_audit` 只能刪除已被 rollup 涵蓋的範圍；rollup 只涵蓋全部成對、不含最大 audit_id、不重疊、筆數相符且無 active 凍結時的範圍；0006 不使用 SQL 牆鐘 | 觸發器 ABORT；lint | SQL＋store | F-MUT9、F-MIG1 |
| I-WSD | r2：每個 job 的 `AgentExited` 與 `BeforeHarvest` worktree 摘要相同；缺任一＝不同 | `WorktreeChanged` → doctor＋自動 BreakGlass(DirectWorkspace)＋job 標 suspect | daemon＋report | F-WSD1 |
| I-OPS | r2：已簽收的 ops 行 hash 不變 | `OpsReceiptMismatch` → 阻擋定稿 | report | F-OPS1 |
| I-ENV | 包絡越線 → `Suspended`；暫停中 intake 關、不派新 job；恢復不得放寬包絡 | 自動暫停；用量讀取／驗證失敗、換算基準缺漏或對照臂回報逾 1200 秒 → 關 intake 與派工閘門（實作期修訂，見 §4.15a WP4） | daemon | F-ENV2、F-ENV3 |
| I-CC1 | 實際並行上限＝min（設定，**所有 active claim 授權的最小值**，r2），含 per_provider；store、domain、next_step 三處一致 | 任一處超限即不派工 | domain＋store | F-LIM1～F-LIM3、F-LIM6、F-LIM7 |
| I-CC2 | 同一 reservation 最多一筆 Settle；Σ 不超 limit（跨重啟） | 稽核非空即 X4 未交付 | store 查詢 | F-RSV3、F-RSV4 |
| I-ISO | 每個真 job 都有兩個 checkpoint 的探針列、`leaked` 為空、`residue_found==0`、前後一致；缺探針＝`Missing`；結果只經 pipe（r2） | job 標 suspect、claim blocked、視窗失效 | daemon＋report | F-ISO1～F-ISO6、F-ISO9、F-ISO10 |
| I-EGR | 受驗 job 的 host 端紀錄（SNI／DNS 名、五元組）全在白名單；缺 host 紀錄＝`NoHostEvidence`、無樣本＝`NoSamples`（皆不是 `Clean`）（r2）；r3：凍結路由的每個 harness＋model 至少一個真 job `Clean`；r4（m5-owner-14）；r5（m5-owner-22）：daemon 主體的 JEV 外連只來自代理（UID 23014）、只到 `api.typesafe.ai` 且逐筆對得到放行的代理事件；judgment UID 的非 loopback socket 或對不到代理事件的 provider 連線＝`JudgmentProxyBypass`，對不到或白名單外 → `Violation{job: None}` | doctor `UnexpectedEgress`、job 標 suspect；缺組合 → 定稿 blocker (q) | daemon＋report | F-EGR1～F-EGR14 |
| I-TR1 | rule=ReviewerAboveBuilder 時 reviewer tier 嚴格大於 builder tier | 不合格候選排除；全排除 → `NoEligibleAgentModel` | domain | F-TIER1、F-TIER2 |
| I-TR2 | tier 未知＝不合格 | 不推定同級 | domain | F-TIER3 |
| I-TR3 | 同 revision 不同內容的 tier 表 → 拒絕載入並 doctor | 沿用同 revision 原列；revision 不存在才做跨 revision entries digest 去重，否則取最後載入列；無列＝全部未知（實作期修訂，見 §4.15a WP12） | Core | F-TIER6 |
| I-SH1 | shadow 寫入在派工交易之外；失敗不影響派工 | doctor `ShadowWriteFailed` | daemon | F-SHD2 |
| I-SH2 | Core、`next_step.rs`、選模路徑不讀 `judgment_shadow_*` | lint | 測試 | F-SHD3 |
| I-SH3 | shadow 結果不寫 `judgements`、不出現在 `auto_adopt_judgment`；r4：shadow worker 的 store API 只能寫 `judgment_provider_calls` 與 `judgment_shadow_results` | worker 不持有其他寫入 API | store | F-SHD4 |
| I-SH4 | `agrees` 由 Thala 計算；r4：結果必綁同 shadow／provider 的最後一次呼叫且種類一致 | provider 宣告被忽略；不一致 → 觸發器 ABORT | daemon＋SQL | F-SHD5 |
| I-RQ1 | quality 缺失或錯誤不改 verdict、不使 harvest 失敗 | 記 `Missing{reason}` | domain＋harvest | F-RQ1、F-RQ2 |
| I-RQ2 | 每份 reviewer evidence 恰一列 quality | 缺列 → S7 斷言失敗 | harvest | F-RQ5 |
| I-AG1 | pi 只授予被選中 profile 的 key | 其他 key 不出現在 job HOME | daemon | F-VTX3 |
| I-AG2 | `{provider}` 解析不到 → launch 拒絕，不 fallback | `config_invalid` | daemon | F-VTX2 |
| I-CP1 | copilot 在 owner 啟用並通過 F-COP8 前 `dispatch_enabled=false` | 出貨表靜態檢查 | 測試 | F-COP1 |
| I-CP2 | r7b（m5-owner-32）：僅 copilot 真 CLI 的 `-p` argv 允許 prompt 本文；launch 紀錄仍只存檔案路徑，本文由 root 經 stdin 交 wrapper，log／ops 不得收本文（實作期修訂，見 §4.15a WP11） | copilot 表須以 `-p {prompt}` 開頭且恰一個佔位符；wrapper 不讀佔位路徑，僅最後 exec 時傳本文；其他 harness 表含 `{prompt}` 且 dispatch_enabled → 仍載入拒絕 | 出貨表＋wrapper | F-COP3 |
| I-CP3 | copilot 實際回答 model 必須可觀測（C5）；session 宣告不算回答，有 pointer 不 fallback；損壞 JSON 協定行清 observed identity 並加 `OutputUnparseable`（實作期修訂，見 §4.15a WP11） | 不可觀測 → 不得 dispatch；收取時缺回答模型或多回答模型衝突 → fail-closed | 測試 | F-COP5 |
| I-CX1 | 容器 codex job 必有 root 擁有、0444 的停用設定檔 | 寫入失敗 → launch 拒絕＋doctor | daemon | F-CDX1、F-CDX6 |
| I-CX2 | （實作期修訂，m5-owner-69，11-06 登記契約）：容器 codex 出貨預設停派；WP18 的 RC F-CDX4、codex 並行 UID 重驗、含 codex 的 F-EGR9 全 Pass 並由編排者登記後，才經 `generate-default-config.py --codex-acceptance FILE` 翻 true；T1 只能以 additive `FullWithCodex` 納入（Full／NoCopilot 不變）。登記七欄與驗證見 §4.15a WP10／WP18 契約追補第 5 點 | 未給或不合格檔 → false；FullWithCodex preflight 缺登記或 build 不符 → Fail；其他容器路徑不得翻開 | 出貨表＋preflight＋編排者登記 | F-CDX4、F-CDX5、F-ISO8、F-EGR9 |
| I-CX3 | （實作期修訂，m5-owner-69）：凍結路由每個 harness＋model 都有 F-ISO8（真並行 UID 互不可讀）與 F-EGR9（無第三方外連）實機證據；`Full` 含驗收登記後的 codex:gpt-6-luna，取代原「codex 不在要求內」（實作期修訂（owner R84，2026-11-18）：F-EGR9 改為外連證據完整、相符且不擋定稿，模型外連只揭露） | 缺任一 → 定稿 blocker（q）；未驗收 codex 不得納入凍結路由 | report＋preflight | F-RPT15 |
| I-UID1 | 真並行下任一 job UID 讀不到其他 attempt 的 HOME／worktree／isolation／object 目錄 | 任一讀取成功 → FAIL | 驗收 | F-PAR2、F-ISO6、F-ISO8 |
| I-CZ1 | exit-gate 只在 0 active job 時判定 | `RefusedActiveJobs` | CLI | F-CZ2 |
| I-MB1 | 推送到 GitHub 的 `m5-trial` first-parent 鏈每個 commit 都等於某個 Thala merge 結果；讀不到＝不合格；證據 commit 只在 `m5-evidence`（r2） | `Bypassed`／`TargetUnreadable` 即 X3 未交付 | report | F-BYP2、F-BYP4、F-BYP6 |
| I-MG1 | 0006 只 additive；M4 binary 對 v6 DB 拒絕（m5-owner-19）；試跑中不得 migration | `TooNew`；`REFUSED` | store＋release | F-MIG1、F-MIG5、F-MIG9 |
| I-CH1 | r4（m5-owner-13）；r5 誠實改述（finding 8）：子 claim 只由 Core 經 `CreateChildClaim` 的 store 交易建立——強制層是「CLI 無入口」＋「經提交路徑寫 `claim_clock` 必須先有 spawn 列」；直連 `INSERT claims` 不寫 `claim_clock` 時 SQL 不阻止，改由變更稽核與 `SpawnRecordMissing` 偵測與阻擋 | clap 未知參數；`claim_clock_child_requires_spawn` ABORT；`UnattestedMutation`；M5 父 claim `Blocked(SpawnRecordMissing)` | SQL＋CLI＋domain | F-CHD1、F-CHD2、F-CHD13 |
| I-CH2 | 建立需授權：父授權 `child_claim_allowance` 涵蓋該名稱，或已有主 agent 核准；名稱必在父 workflow.children | 否則 `Ask(ApproveChildClaim)` 或 `Blocked(ChildClaim{UndeclaredChild})` | domain | F-CHD3、F-CHD4 |
| I-CH3 | 子授權不寬於父授權（逐欄；r5：`max_concurrent_*` 等於父）；不含 FormShipCandidate／Merge／CreatePullRequest／CloseIssue；freeze digest 相同；深度 ≤1；子 workflow 非 SatisfyUntilDone | `Blocked(ChildClaim{AuthorizationNotDerivable／DepthExceeded／WorkflowNotAllowed})` | domain＋store | F-CHD5 |
| I-CH4 | r5（m5-owner-23）：子 claim 預算以父 claim budget 上的 hold 類 reservation 保留；Σ 子配額 ≤ `total_budget_units`、父 remaining 不為負；子樹全部終態（結案且所有 reservation 最後一筆為 Release）後才 HoldSettle（＝子樹 settle 合計）＋HoldRelease；結算後子 budget 封存；父總支出（含子樹）永不超過父 limit，與結案及 late settle 的先後無關 | `ledger_apply` Overspend／InvalidTransition → 不建立或不結算；觸發器核對 hold 金額、轉移、子樹結算與封存 | domain＋SQL＋store＋Core | F-CHD6、F-CHD7、F-BUD1～F-BUD10 |
| I-CH5 | 冪等：同 (parent, name) 至多一個子 claim、一筆父 hold、一列 spawn；Core 在任一點被 kill 後重啟不重複建立 | 交易整體回滾；PK／UNIQUE／觸發器；已存在 → `WaitChildren` | SQL＋store | F-CHD8、F-CHD15、F-CHD18 |
| I-CH6 | Core 建立的子 claim 以 reject 結案 → 父 `Blocked(ChildClaim{ChildNotDone})`、不自動重建；父 reject → 同交易級聯 reject 未結案子 claim（r5：每個先寫 Core 的 reject decision，`decided_by` 指向它）並取消其 job；子 claim 不另成 work item | 阻擋／級聯；報表結構 | domain＋store＋report | F-CHD9、F-CHD10、F-CHD11、F-CHD16 |
| I-CH7 | r5（finding 10、m5-owner-26）：任何時刻 `authorization_within(子最新授權, 父最新授權)`；spawn 交易以父授權版本 CAS；父授權新版本在同一交易同步收窄未結案子 claim；approve 補 allowance 只補該名稱、數值 ≤ 凍結上限；r7c（m5-owner-64 (d7)）：所有授權寫入路徑（含 CLI `revise_authorization`）對有 spawn 列者要求新版本不寬於 `rederive_child_authorization(父最新, 子現行)` | `ParentAuthorizationChanged` 回滾重推；同交易寫子授權新版本；放寬 → refused、不寫列 | domain＋store | F-CHD14、F-CHD17、F-CHD29 |
| I-CH8 | r7c（m5-owner-64）：有 spawn 列的子 claim 永不推出 `EnqueueMergeQueue`／`FormShipCandidate`／`Merge`、永不發 `RejectOrAdjustAuthorization`；就緒後 `Waiting(ParentIntegration)`（排在 Resync 之前）；父 merge 前，每個對應的 spawned 子產出都在父 current source 的 lineage 內；父 done 的同一交易：已整合子 claim → Done（父的 ship／merge）、其他未結案者 → reject（`parent_closed`）、不回滾父 | 等待＋`ClaimNotReady`；父不進 queue；分區級聯；store 真錯誤整體回滾、可重試且可見 | domain＋store＋Core | F-CHD20～F-CHD23、F-CHD26～F-CHD28、F-CHD34～F-CHD40、F-CHD44、F-WF5 |
| I-CH9 | r7c（m5-owner-64）：integrator 多子輸入每輪至多一個 ReadyJob，`child_inputs` 每值一條 `child_output` 邊（只驗靜態事實）；lineage 判定只有 `child_output_integrated` 一個權威、不走 selection；cleanup 保護 `child_inputs` 引用的子 candidate；`--spec-input` 只收根 claim | 不派重複 job；邊驗不過 → 交易回滾；拒收 | domain＋store | F-CHD23、F-CHD24、F-CHD30～F-CHD33、F-CHD41～F-CHD43 |
| I-JP1 | r4（m5-owner-14、-16）：`derive_next_step` 永遠收 `DeterministicFallback`；provider 模組不被 Core 推導、`next_step.rs`、`launch.rs`、`harvest.rs` 引用（shadow 掛點與 worker 啟動除外） | lint | 測試 | F-SHD3、F-JPV6、F-JPV7 |
| I-JP2 | provider 呼叫只在 shadow worker 執行緒、任何 store 交易之外；worker 由 store facts 推導輸入並冪等寫入，Core 不開 shadow 交易或入隊；逾時即終止子程序組；worker 故障不影響派工；每秒 50 筆 worker 寫入壓測下，A／B 交錯取樣的 dispatch p99 差 ≤10% 或絕對差 ≤20 ms | 逾時 kill；doctor `JudgmentProviderDegraded` | daemon | F-JPV8、F-JPV9 |
| I-JP3 | JEV 金鑰不出現在 image、argv、env、log、DB、evidence、匯出檔、報表；只有 daemon（root）可讀物化檔；不授予任何 job；r5：金鑰形狀 `[A-Za-z0-9._~+/=-]{16,512}`、記憶體內只存在 `JudgmentApiKey`（Debug 遮蔽、Drop 歸零）、daemon 不產生 core dump | 值比對掃描命中 → FAIL；`cred_grant` 拒絕 `jev/` | daemon＋測試 | F-JPV1～F-JPV4 |
| I-JP4 | r5（finding 22）：只有連網嘗試（attempt 1..=max_attempts）與兩種不連網終態（`payload_refused`、`expired`，attempt 0）寫 `judgment_provider_calls`；延後原因不寫列、不消耗 attempt；不連網終態不得有位址、代理事件、HTTP 狀態與費用；重啟不重複計 | SQL CHECK＋UNIQUE | SQL＋store | F-JPV10、F-JPV12 |
| I-JP5 | 呼叫率（只計連網嘗試）與本 UTC 月成本上限內才連網；成本由 worker 以 tokens × 凍結價格表重算；設定列不合只停用該列 | 超過 → 延後（不連網、不寫列）；壞列 → 未註冊＋doctor | daemon | F-JPV11、F-JPV13 |
| I-JP6 | provider 不可用、逾時、回覆不合 → shadow 結果記 `unavailable`＋原因，計入 `missing_results`；不推定一致；T4 時 `pending_results`＝0 | 記缺失；定稿 blocker (v) | daemon＋report | F-JPV8、F-SHD6 |
| I-JP7 | 判斷提供者可抽換：kind→實作只在 `build_provider_table` 一處註冊；所有實作通過同一契約測試 | 契約測試紅＝不得註冊 | 測試 | F-JPV5、F-JPV7 |
| I-JP8 | r5（m5-owner-22）：judgment UID 的 curl 只經 `127.0.0.1` 的代理外連；代理只接受對端 socket 擁有者＝judgment UID 的連線，只對 `api.typesafe.ai:443`（非 IP 字面值、解析到公網位址）建隧道；r6（N4、N6）：只解析一次、只連已驗證的 `SocketAddr`；listener 須恰一個且屬 UID 23014，daemon 每次 curl 前檢查；JEV host 寫死、URL 嚴格解析；繞過代理可被取樣器與 host 紀錄偵測。**防程式錯誤、不防惡意 root** | 代理 403 並記事件；`JudgmentProxyBypass` → 定稿 blocker (t) | daemon＋代理＋SQL＋host | F-JPX1～F-JPX7、F-JPV13、F-EGR10～F-EGR14 |
| I-JP9 | r5（m5-owner-24）：送往 provider 的 body 只能是 `JudgmentOutboundRecord`（四個決策點的型別化欄位白名單）；送前經 `outbound_secret_scan`（與 shadow export 同一實作） | 不合或命中 → `payload_refused`（不連網、記缺失、doctor） | domain＋daemon | F-JPV14、F-SHD7 |
| I-JP10 | r5（finding 21、24）：provider 的 panic、掛住、超大回覆、亂填紀錄都不使 worker 停擺或改變記錄；worker 從 store facts 推導並冪等寫入，Core 不為 shadow 開 SQLite 寫入交易；推導模式 `inputs_dropped` 恆為 0 | catch_unwind＋看門狗＋紀錄覆核；worker 寫入失敗不阻塞派工並由 `missing_inputs` 揭露 | daemon | F-JPV5、F-JPV15 |

---

## 5. 量測凍結、cohort、lane、issue 與時鐘（S1、X2、X6；§18.1 R1～R3；m5-owner-1）

### 5.1 凍結（契約：`MeasurementFreezeRecord`、`measurement_freezes`、`Authorization.measurement_freeze`；I-FZ1～I-FZ4）

1. **產生**：編排者依 §14 的 A 組答案產生 `docs/m5-exit/freeze.json`（WP0 提供樣板 `docs/m5-measurement-freeze.md`，以人話寫同一份內容供 owner 審閱）。凍結的是**口徑**，不是結果：分類表、cohort 規則、wall 時鐘（含扣除上限）、統計定義、價格表 digest、對照組 schema 與分層規則、包絡、路由版本、tier 表、命令映射表、issue 登記 digest、lane／skip 上限、break-glass 門檻、target 三分支與 base commit、hot upgrade 子集。`envelope.per_harness` 每列可帶 `share_basis_points`；缺欄的舊凍結按 10000 bp（100%）解讀，且 `None` 不序列化以保留舊凍結 bytes／digest。份量總和須涵蓋至少 10000 bp（2026-11-08 Paul 裁決；細節見 §9.6 第 3 點）。
2. **簽署**：owner 在 repo commit 內確認 digest（簽署行不入 DB）。
3. **安裝**（J14）：`thala trial freeze install` 檢查 (a) 檔內 `freeze_digest` 等於重算值；(b) `counted_kinds == counted_intervention_kinds()`；(c) `taxonomy_revision == TAXONOMY_REVISION`；(d) `price_table_digest` 等於凍結目錄 `price-table.json` 的 `Digest::of`；(e) `issue_registry_digest` 等於凍結目錄 `issues.json`，登記筆數 ≥ `min_cohort_items`＋`skip_cap`（讀凍結值，不用常數；m5-owner-43 僅登記 cohort issue #7、#8、#9、#13、#14、#18，對照組 issue 不登記；實作期修訂，見 §4.15a WP4）；(f) `rc_build_id` 等於目前 Core release 的 build-id（m5-owner-1）；(g) `route_version=Full` 時 copilot 已可非互動且 F-COP8 有紀錄，`route_version=NoCopilot` 時有 owner 豁免簽註（`CopilotRouteWaiver`，Q-D13）；(h) 無其他 active；r2：(i) `base_commit` 等於 RC image label `source_tree` 的 commit，受管 repo 的 `trial_branch`、`inject_branch` 存在且 tip 皆為 `base_commit`，`trial_branch ≠ inject_branch ≠ evidence_branch`；(j) `tier_set_revision`／`tier_set_digest` 等於 `capability_tier_sets` 已載入列；(k) `command_map` 涵蓋 §6.4 第 2 點的全部變更型命令（未列者在執行期仍預設計入，但 install 時列出提醒）；(l) `skip_cap ≤ 1`、`approval_wait_cap_secs ≤ deduction_total_cap_secs < wall_limit_secs`；r6（N3，Q-F4）：(m) `follow_up_issue_authors` 非空且每個值符合 GitHub login 形狀、`follow_up_check_max_age_secs` 在 3 600～604 800、`break_glass_event_gap_secs` 在 60～86 400（與 §1.7 第 18 項同一檢查；F-PRE7）；(n) 包絡參數合法且涵蓋路由（與 §1.7 第 6 項同一函式 `route_envelope_violation`；實作期修訂，見 §4.15a WP4）：`max_consecutive_429`、`suspend_basis_points`、`cooldown_secs` 皆 > 0，`warn_basis_points < suspend_basis_points`，適用列的 limit > 0（`NoCopilot` 略過 copilot 列），凍結路由 roster（m5-owner-63 的 builder 與 reviewer）的每個模型恰對到一列包絡（`model` 為空的列是該 harness 的共用列，同時有共用列與模型列即不唯一）；Claude 週額度換算基準不在 install 檢查，由 J13 第 6 項與執行期觀測 fail-closed。(o) 同目錄最新 `preflight-*.json` 必須可讀，`ready` 與 `evaluate_readiness(checks).ready` 均為 true，且其 `build_id == rc_build_id`；最新檔案以檔名字典序判定（實作期修訂，見 §4.15a WP4）。任一不符 → `REFUSED`（退出 3），不寫任何列。成功寫一列，內容欄不可改。
4. **寫進授權**（L2323、L2858；C-2）：凍結有效期間，每張提交（cohort 與 lane 皆然）的 `authorization.measurement_freeze` 必須等於 active digest，否則 `REFUSED`（I-FZ2）。授權版本 append-only，事後不可改綁。
5. **為何凍結要入庫而非只放 repo**：repo 檔可被事後改，DB 內 digest 不可變；報表出具時重算 repo 檔 digest，不符＝`FreezeDrift`，定稿阻擋（F-FRZ5）。

### 5.2 就緒檢查（契約：`ReadinessCheckKind`、`ReadinessView`；J13）

十八項如 §1.7（r2 加第 13～16 項；r4 加第 17 項；r6 加第 18 項）；daemon 側純函式 `evaluate_readiness`（domain，零 I/O），host 側 `thala-ctl.d/m5.sh` 蒐集 image label、`gh`（唯讀 token）、`df`、`loadavg`、discovery 結果後餵入；第 16 項的 Vertex 憑證由 host 以 `sync-creds` 離線檢查形狀，HostFacts 只送 `vertex_key_shape_ok: bool`（找不到憑證檔則不送），不送原值、不寫原值暫存檔，容器端不收原值（實作期修訂，見 §4.15a WP4）。host 事實以 stdin JSON（`HostFacts`，拒絕未知鍵；空輸入視同全部缺值）交 `thala trial preflight`；J13 在 J14 之前，尚無 active 凍結時第 4、5、6、10、13、15、16 項改以 host 送入 `HostFacts.freeze_draft` 的凍結草稿判定，草稿缺漏或無效即 Fail，容器內不讀工作目錄相對路徑；第 1、3 項只對 active 凍結比對。第 1 項的 `build_id` 也寫入 `ReadinessView`，由 install 比對凍結 `rc_build_id`（實作期修訂，見 §4.15a WP4）。preflight 輸出存 `docs/m5-exit/preflight-<ts>.json`，並複製到 `$THALA_HOST_ROOT/config/m5-exit/` 供唯讀 bind `/etc/thala/m5-exit/` 使用；凍結安裝 hook 把最新證據 digest 記在該筆 install ops 列，不寫進「凍結後第一列」；最新證據按檔名字典序選取，install 要求 `ready` 為 true、`evaluate_readiness(checks).ready` 也為 true 且 `build_id == rc_build_id`。report／exit-gate 不核對該 digest，限制見 §14.6 WP4。任一 `Fail` → 退出 3；`Note` 不擋。

### 5.3 issue 供應與提交順序（m5-owner-1；契約：`CohortIssueEventRecord`；I-ISS）

1. m5-owner-43 將 12 個 hardening issue 依配對分為 6 個 cohort issue（#7、#8、#9、#13、#14、#18，標籤 `m5-cohort`）與 6 個對照 issue（#10、#11、#12、#15、#16、#17，標籤 `m5-control`）；只把 cohort 六筆依此順序登記於 `m5-evidence` 的 `docs/m5-exit/issues.json`（`RegisteredIssueRecord`：編號、標題、建立日期、`base_commit`、在 base 上的重現方式與結果，以 `CohortItemKey` 正規化），digest 入凍結。凍結安裝與 J13 下限皆依凍結 `min_cohort_items + skip_cap`，不以固定 12／8 筆判定；對照 issue 不登記、不得成為 cohort 提交。r2（finding 1）：issue 必須在 `base_commit`（M4＋M5 程式）上可重現——M4 尚未進 main，只在 main 上存在的問題或已在 base 修好的問題不得登記（實作期修訂，見 §4.15a WP4）。
2. **提交順序＝登記順序**：cohort claim 的 issue 必須在登記清單或已有 `rc_defect_added` 事件；若有編號更小的登記 issue 既未提交也無 `skip` 事件 → `REFUSED`。`thala trial issue skip` 寫事件並列入報表；r2（finding 10）：skip 只接受三種理由（`IssueSkipReason`：上游已關閉、重複、在 base 不可重現），每筆必附證據與 owner 簽註（SQL CHECK），被 skip 的 issue 仍逐筆列在報表；skip 數超過 `skip_cap`（暫定 1）阻擋定稿（挑選嫌疑）。
3. **RC 缺陷 issue**（S-20、Q-D8）：試跑中為 RC 缺陷開的 issue 以 `thala trial issue add-rc-defect` 追加，其 bug claim 照常進 cohort（不給排除通道）。
4. 備援 50%（m5-owner-43）：登記 6 筆 cohort issue，凍結 `min_cohort_items=5`、`skip_cap=1`；cohort 結束仍依計畫要求至少 8 個非 `Open` work item，且主 agent 不再提交新的 cohort claim。第 9 張起照樣進分母，不得只留成功者。issue 清單與起跑下限是不同檢查：登記清單最小值取凍結 `min_cohort_items + skip_cap`，X2/T2 實跑門檻仍為 8（實作期修訂，見 §4.15a WP4）。

### 5.4 cohort 判定：預設納入、排除需預先登記（契約：`LaneKind`、`MeasurementLaneRecord`、`CohortMembershipView`、`SubmitPlacementRecord`；I-LNE、I-CO1）

1. **cohort＝凍結安裝後提交、授權綁 active digest、且沒有 lane 的全部 claim**（R1：連續提交全部計入、不得挑選；Q-A2 (a) 以 lane 實現）。純函式 `cohort_membership`。
2. **lane 是唯一的排除途徑，且必須先登記**：`thala trial lane open --kind coverage|fault_injection --reason … --signoff S [--scenario INJ-nn]`（r2：每個 lane 需 owner 簽註，`measurement_lanes.signoff` NOT NULL）；提交時 `--lane` 由 store 在同一交易寫 `claim_lanes`；`claim_clock` 是提交交易的最後一個語句，觸發器 `claim_lanes_only_at_submit` 拒絕任何在 `claim_clock` 之後掛上的 lane（F-LNE3）。
3. **lane kind 約束**（S-01 疊加 A 的 workflow 綁定）：coverage lane 只收 workflow 不是 `SatisfyUntilDone` 的 claim；fault_injection lane 只收 issue 為 `inject/<INJ-nn>` 且等於 lane `scenario` 的 claim；凍結有效時**無 lane 的非 `SatisfyUntilDone` claim 一律拒收**（迫使覆蓋樣本顯式登記）；凍結有效時 `submit --smoke` 拒收（F-LNE6）。r2：target 白名單——cohort 與 coverage claim 只能指向 `trial_branch`，fault_injection claim 只能指向 `inject_branch`（domain `target_branch_allowed`＋SQL 觸發器雙層，F-TGT1、F-TGT2）。
4. lane 全部列入報表（含開啟理由與其下 claim 數）；lane 內 claim 數超過 `lane_caps`（暫定 coverage 6、fault_injection 14）→ `lane open`／提交 `REFUSED`，避免以 lane 稀釋分母（F-LNE4）。
5. **work item 併合**（R2）：同 `CohortItemKey` 的 claim 併成一列，介入累加，outcome 取最後一張的終態；r2（finding 9）：另記 `first_claim_outcome`（第一張的結果，重開不得覆蓋）與 `reopen_count`，merge success 同報首次與最終；reject、timeout、blocked 後逾時、break-glass 全進分母；撤回（`thala cancel`）記 `Withdrawn`，原因沿用必填 `--reason`（N-10），仍在分母；r2：cohort claim 撤回需 owner 簽註（`Withdrawal`，以 `subject_ref`＝claim id 對應），缺者阻擋定稿，`Withdrawn` 在 X7 一律當失敗。
6. **出關門檻**：非 `Open` 的 work item ≥ 凍結 `min_cohort_items`；m5-owner-43 試跑凍結值為 5，對應 6 筆 cohort 登記 issue（容許 1 筆 skip）。X2/T2 另要求至少 8 個實際 work item（計畫 P5）；出報表時 `Open`＝0 才可 `--finalize`（R1：到 done／reject 才可出關；實作期修訂，見 §4.15a WP4）。
7. **子 claim**（r4，m5-owner-13）：Core 建立的子 claim 繼承父的 issue_ref、target 與 lane，授權綁同一凍結 digest，`cohort_membership` 因而與根 claim 相同；work item 併合以 `parent_claim_id` 區分：根 claim 進 `claims`（決定 outcome、`first_claim_outcome`、`reopen_count`），子 claim 進 `child_claims`（只累加介入與成本）；**子 claim 不另成 work item、不進分母**；`lane_caps` 只計根 claim；子 claim 不經 `validate_submit_m5`（不受登記清單順序約束），由 §11.2 的 spawn 規則與觸發器約束（F-CHD11）。

### 5.5 結果判定（契約：`CohortOutcomeKind`）

| outcome | 判定（依序） |
|---|---|
| `Unmeasurable` | 必要時間戳（`claim_clock`、終態時的 `claims.closure_unix`、等待的 `decision_clock`）任一缺失 |
| `Timeout` | `raw_wall_secs > wall_limit_secs`（含未結案以 now 計者；r2：不看 adjusted，Q-E2） |
| `Merged` | `closure_kind='done'` 且有 `MergeReceipt` |
| `Withdrawn` | `closure_kind='reject'` 且 `closure_json.decided_by` 以 `cancel-` 起頭（`write.rs:7589`）；r2：缺 owner 簽註者仍判 `Withdrawn`，另列 `signoff_gaps` 阻擋定稿 |
| `Rejected` | 其他 `closure_kind='reject'` |
| `Open` | 未結案且未逾時 |

### 5.6 wall time 與 48 小時（契約：`ApprovalWaitRecord`、`ClaimClockView`、`SuspensionCauseKind`、`wall_time_secs`；Q-A3 (b)、Q-E2、Q-D7 已裁決 m5-owner-6；I-CO2）

1. `submitted_unix`：store 提交交易最後寫 `claim_clock`（daemon 時鐘，Unix 秒）。
2. `approval_waits`：Core 每 tick 推導下一步後，若出現 `Question::FinalApproval(ship)`（`next_step.rs:1771`）且 `(claim, ship)` 尚無列 → 寫入（`INSERT OR IGNORE` 語意，重啟冪等；掛點由 WP7 預留、WP3 提供 store API）。
3. 等待結束＝之後第一筆 `final_approval`／`derived_approval`／`reject` decision 的 `decision_clock.decided_unix`。
4. **判定口徑**（r2，finding 8）：`raw_wall_secs`＝`closure_unix − submitted_unix`（未結案以 now 計），**`> wall_limit_secs`（48h）→ `Timeout`，不受任何扣除影響**。理由：最終核准等待時長由主 agent 決定、手動 suspend 可由被量測者發動，若以扣除後時間判定逾時，被量測者可以操作時鐘。
5. **報告口徑**：`adjusted_wall_secs`＝`raw − Σ min(單次最終核准等待, approval_wait_cap_secs) − Σ(cause=EnvelopeTrialUsage 的暫停，依 suspension_clock)`，且總扣除 ≤ `deduction_total_cap_secs`；**額度 waiting、外部耗盡、限流、手動暫停一律不扣**。只進報表的 `adjusted_wall_secs` 統計，不參與任何判定（Q-A3 (b) 降為報告口徑；m5-owner-6 定案：單次 12h、總扣除 24h，兩欄並列）。
6. 手動 `trial suspend` 記 `cause=manual`，不扣時間；resume 時未附 owner 簽註（`ManualSuspension`）者列 `signoff_gaps` 阻擋定稿。
7. 任一必要時間戳缺失 → `Unmeasurable`，計失敗。v5 遺留列不屬此情形：其授權未綁凍結，`cohort_membership` 判 `BeforeFreeze` 並排除（r2，finding 25；F-MIG6）。

### 5.7 試跑中的 bootstrap bug 修正（R-04；L1990；J23）

> P13 追加：v7 升級／回滾候選必須支援 m5-control-2 host 證據契約；SQLite schema 相同只是必要條件。升級只解除本次建立且仍屬自己的 Drain；capture 身分或 IP 漂移時維持關閘。G6 已交付（fc6611d）：升級後保持排空，`exec doctor --strict` 與 `m5 rc-subset` 都 PASS 才開派；正常 `rollback-image` 保留最新 DB、只換 image，`restore-backup` 僅供災難恢復，不能宣稱同凍結接續。

允許合併修正並 hot upgrade，但：(a) 修正走 Thala（bug claim，以 `rc_defect_added` 追加 issue，進 cohort，target＝`m5-trial`）；Thala 壞到無法建 claim → break-glass（§6.5）；(b) 每次修正掛一列介入（`ManualGitFix` 或 `DataSupplement`，依實際動作；若繞過 gate 另記 `BypassOverride`）；(c) 新 build-id 自動進報表 `rc_build_ids`；(d) **不重置 cohort、不改凍結列**；(e) 只接受相容、無 migration 的 hot switch；需 migration 的修正在試跑中一律拒絕（F-MIG9），視同新 RC → 走 §5.8 作廢重來；(f) r2（finding 21；Q-E10）：promote 後立即在新 build 重跑凍結的 `rc_subset_fixtures`（F-RC1 必要子集：C4 parity 含容器 F-CT6、F-SEC2、探針 smoke F-ISO1、取樣器 smoke F-EGR1、host 外連紀錄 smoke F-EGR8），結果寫 `docs/m5-exit/rc-subset/<build>.json`；FAIL → 停線並回滾到上一個 build；報表依 build-id 分組 cohort（`build_cohorts`），**出關要求最後一個 build 的子集 PASS**（F-RC4、F-RPT14）。

### 5.8 作廢（`thala trial freeze supersede`；J26）

只在 owner 決定時使用。作廢後舊 cohort 的所有列保留；報表同時列出作廢 cohort 與原因（`superseded_freezes`，不得挑選：作廢不能讓失敗樣本消失）；新凍結要重過 J13 並重新計算 ≥8；新凍結可沿用同一組分支，但 `base_commit` 必須等於新 RC 的 source commit（必要時重切分支，舊分支保留不刪）。

### 5.9 target 分支、注入分支與證據分支（r2；finding 1～3；Q-E1、Q-E8；I-TGT、I-MB1）

1. **為什麼不是 main**：M4 尚未進 main（`origin/main`＝`ea9680b`，只到 M3），cohort issue 是 M4／M5 程式的 hardening，只能在含 M4＋M5 的程式上修；Thala 自己的 RC 也建自同一份程式。因此 cohort target 是**從 RC source commit 切出的專用分支**。
2. **三分支**（名稱暫定，Q-E1）：

   | 分支 | 位置 | 用途 | 誰能前進 | 是否推送 |
   |---|---|---|---|---|
   | `m5-trial` | 受管 repo＋GitHub | cohort 與 coverage claim 的唯一 target | 受管 repo：只有 Thala merge；GitHub：只有主 agent 原樣 fast-forward 推送 | 是（只 fast-forward） |
   | `m5-inject` | 只在受管 repo | fault_injection lane 的唯一 target；`advance-target`、INJ-09、C7-A、C7-B 只動它 | Thala merge＋`advance-target` | **永不推送** |
   | `m5-evidence` | GitHub（owner 與主 agent 的 checkout） | 凍結檔、issues、價格表、簽註、對照組、ops 稽核、host 外連紀錄、報表、manifest | 主 agent（證據）與 owner（簽註） | 是 |

3. **建立**：T1 前由主 agent 從 `base_commit` 切出三分支；owner 在 GitHub 為 `m5-trial` 設分支保護（禁止 force push 與刪除、只允許 owner 帳號推送），並以簽註（`BranchProtection`）留證；GitHub token 唯讀，Thala 不設定保護。
4. **強制**：store 層觸發器 `claim_lanes_target_branch_rule`、`claim_clock_target_branch_rule`（§4.13）＋domain `target_branch_allowed`；`advance-target` 的 `--branch` 只接受凍結的 `inject_branch`（F-C7R7）；`report --finalize --out` 拒絕 HEAD 在 trial／inject 的 checkout（F-BYP7）。
5. **推送與稽核**：主 agent 把受管 repo 的 `m5-trial` 原樣推到 GitHub `m5-trial`；被拒（非 fast-forward）＝GitHub 端有非 Thala commit 或受管 repo 被改寫 → 停線、交 owner，bypass audit 必判 `Bypassed`；bypass audit 只看 `m5-trial` 自 `base_commit` 起的 first-parent 鏈（§7.5），證據 commit 從不在其上（F-BYP6）。
6. **M5 之後**：`m5-trial` 上的 cohort 修正如何回到 main（隨 M4／M5 PR 一起或另開 PR）不屬 M5 出關範圍，列 §15。

### 5.10 owner 簽註（r2；finding 4、8～10、13、16、23；J27；I-SGN）

1. **載體**：`m5-evidence` 的 `docs/m5-exit/signoffs.json`（`OwnerSignoffRecord` 陣列）；只認 owner 帳號 commit 加入的列（報表以 commit 作者對照 host 端 owner 身分設定驗證，身分值不寫入報表），不入 DB。
2. **引用**：CLI 只收 `signoff_id`（lane open、issue skip、resume、intervene unclassified、intervene retract），或由報表以 `subject_ref` 對應（撤回、憑證範圍、分支保護、豁免）；CLI 不驗證內容，定稿時由報表逐一驗證存在、`subject` 相符、`subject_ref` 相符，缺口列 `signoff_gaps` 並阻擋定稿（§7.2 (o)）。
3. **主 agent 不得代簽**：主 agent commit 加入 `signoffs.json` 的列一律視為缺口。

---

## 6. 介入紀錄、ops 稽核、witness 與 break-glass（X2、X3；R4；RK-2）

### 6.1 分類表（Q-A4 (a)：R4 為母表，補 §19A L2455；S-19；已裁決 m5-owner-7）

計入九種、不計入四種（§4.4）。**不計入也要記錄**，讓灰區如何歸類可稽核；報表只對計入種類統計。計數單位＝每次動作；報表另列每個 work item 的去重種類數。分類表 `m5-taxonomy-1` 一經凍結，enum、SQL CHECK（`interventions.kind`）與 `counted_intervention_kinds()` 不得改（F-INT2 守鏡像一致）。

### 6.2 記錄入口（契約：`InterventionRecord`；`ManualRecovery` 唯一寫入點；C-9；I-IN1、I-IN2）

1. `thala intervene record --claim C --kind K --detail "…" [--action A]… [--answer FILE --question N]`：同一交易寫 `interventions` 與（帶 `--answer` 時）一筆 `decisions(origin='manual_recovery')`＋`decision_clock`。一般 decide 入口若收到 `ManualRecovery` → 拒絕（F-INT3）；`cli.rs:823` 的 `MainAgentCli` 固定值不變。
2. `kind` 不在凍結 taxonomy → `REFUSED`；非 break-glass 必須有 claim；`MalfunctionDecision` 必須綁 decision；lane 內 claim 的介入照記，報表只把 cohort 的算入分子。
3. `decisions.origin`、`job_cancel_requests.origin`（`0004_m3.sql:8`、`:46`）照舊；`cancel` 是撤回，不是介入。

### 6.3 灰區裁量表（凍結檔附註；主 agent 不得自行詮釋）

| 情境 | 歸類 |
|---|---|
| blocked 後回答 spec 本來要問的問題 | `SpecQuestionAnswer`（不計） |
| 憑證修復、`sync-creds`、補 token | `DataSupplement`（計入） |
| 額度耗盡或 provider 限流後**手動**續跑 | `ManualRetry`（計入）；Core 自動退避重試不算 |
| 因 Thala 誤判而多做一次 `decide` | `MalfunctionDecision`（計入，綁該 decision） |
| P4 JEV 點未 qualified 的重新核准 | `UnqualifiedReapproval`（不計，L2723） |
| 手動換 agent／模型（`refresh --agents` 之外的指定） | `ManualAgentSwitch`（計入） |
| `thala-ctl exec-root` 白名單以外的任何變更、`docker exec` 進容器改檔 | 至少 `BreakGlass`（§6.5） |
| `release install/promote` 做 RC hotfix | `ManualGitFix`；若繞過 gate 另記 `BypassOverride` |
| 最終核准、提交、generate_select 的 candidate 選擇 | `FinalApproval`／`Submission`（不計；ops 自動分類——最終核准以 op_id 對到 `decisions.kind` 為 `final_approval`／`derived_approval` 才成立，r2；owner R67（2026-11-17）：`candidate_selected` 比照最終核准，同樣自動不計） |
| `exec-root m5 gc-readback`、`exec-root m5 uid-probe`（`thala-ctl` 依命令固定產生 `declared_purpose`） | 不計 |
| r4：父授權未涵蓋該子名稱、由 Core 提問 `ApproveChildClaim` 後主 agent 的回答 | 映射不唯一（`SpecQuestionAnswer` 與計入種類並存）→ 預設計入；要歸 `SpecQuestionAnswer` 須 owner 簽註（`NotCountedClassification`）；會產生子 claim 的授權範本應帶 `child_claim_allowance`，避免提問（Q-F1） |
| r4：Core 建立的子 claim reject 後，父 claim `Blocked(ChildClaim{ChildNotDone})` 的處置（核准 spec 變更、reject 父 claim） | 預設計入（依 §6.4 映射表候選；reject 不屬 `FinalApproval`） |
| r4：break-glass 後在 GitHub 開 follow-up issue、`intervene follow-up` 登記 | 不另計（`intervene …` 是自身已有紀錄的營運動作；break-glass 本身已計入或列未歸屬） |
| 本表與凍結 `command_map` 都沒有對應的情境（r2） | 預設計入；要歸為不計入須 owner 簽註（`NotCountedClassification`） |

### 6.4 host 操作稽核（契約：`OperatorActionRecord`、`OperatorActionClassKind`、`OperatorAuditVerdict`、`CommandClassRecord`、`OpsChainReceipt`；J17；S-02；r2：Q-E3；已裁決 m5-owner-7、m5-owner-9）

1. **來源**：`thala-ctl` 是 owner 的唯一操作入口（m4 D-19）。hook 掛在 `scripts/container/thala-ctl:38 main()` 的子命令分派之前（N-4），把 `OperatorActionRecord` 追加到 `$THALA_HOST_ROOT/audit/ops.jsonl`（0600；每行含前一行 sha256）。**只記命令名、旗標名與 claim id，不記旗標值、不記 stdin**（避免憑證與 prompt 外洩，F-AUD5）。`declared_purpose` 由 hook 依命令固定對應產生（`exec-root m5 gc-readback`→`gc_readback`、`exec-root m5 uid-probe`→`uid_probe`、`advance-target`→`c7_injection`），不接受操作者輸入（r2，finding 15）。原檔僅 owner host 可讀，不掛 `/audit`；host `thala-ctl` 讀檔、清空容器端 `THALA_OPS_LOG` 並經 stdin 交 `intervene unclassified`（含全域 `--config` 形式），不接受 caller stdin／路徑覆寫。直接呼叫 CLI 只有明示非空 `THALA_OPS_LOG` 才讀該檔，否則讀 stdin；缺、空、壞輸入皆拒絕。hook 依真實 CLI 形狀取 `cancel`／`inspect` 的位置參數 claim，命令名保留 `exec trial envelope suspend`／`resume` 的末層動作（實作期修訂，見 §4.15a WP5）。
2. **變更型判定**：唯讀白名單（`mutating=false`）＝`help`、`health`、`logs`、`doctor`、`exec status`、`exec inspect`、`exec events`、`exec report …`（`--finalize` 除外）、`exec trial … status`、`exec trial preflight`、`m5 watch`、`m5 preflight`、`m5 egress-capture status`；其餘一律 `mutating=true`。
3. **op_id 傳遞**（r2，finding 5）：hook 對 `exec` 類命令以環境變數 `THALA_OP_ID=<op_id>` 執行容器內 `thala`；store 在 `decision_clock.op_id`、`interventions.op_id` 寫入該值。報表以 op_id 把 `exec decide` 對到 `decisions.kind`：`final_approval`／`derived_approval` → `FinalApproval`（不計入）；其他 decision 種類（例 `blocked_resolved`、`finding_disposition_override`）或對不到 → 依映射表處理，**不得自動不計入**（F-AUD10）。
4. **命令映射表**（r2，finding 4；凍結內容 `command_map`）：每個變更型命令（＋所需旗標名子集）列候選介入種類。`command_class` 要求命令完全相同、映射的旗標集合為實際旗標集合的子集，取匹配旗標數最多者；空集合為後備。同等具體但候選種類不同 → 視為未匹配，不能依表順序放行（實作期修訂，見 §4.15a WP5）。分類規則（`classify_operator_action`、`candidate_intervention_kinds`）：
   - 候選只有一個不計入種類（`exec submit`→`Submission`；op_id 對到最終核准的 `exec decide`→`FinalApproval`）或 hook 固定的 `declared_purpose` → 自動 `NotCounted`；
   - 候選全是計入種類 → `Unclassified`，主 agent 以 `intervene unclassified --classify OP [--as K]` 從候選中選（只有一個候選時可省略 `--as`）；
   - 映射不唯一（含計入與不計入）或命令未列 → 候選＝全部計入種類＋四個不計入種類，**預設計入**；選不計入種類必須帶 owner 簽註（`--signoff`，SQL CHECK）；
   - 候選以外的 K → `REFUSED`。報表分列人工簽註的 `not_counted_ops: Vec<(String, InterventionKind)>` 與自動判定的 `not_counted_auto_ops: Vec<String>`；前者型別不變，後者只列自動不計入 op_id（F-AUD9；實作期修訂，見 §4.15a WP6）。
   映射規則已裁決（m5-owner-7）；下列映射內容寫進凍結、owner 可改並於 T1 簽署（命令名已按 `cli.rs` 與 hook 核對，WP5 已填 `docs/m5-measurement-freeze.md` 的 command_map，記 §14.6）：`exec submit`→{Submission}；`exec decide`→{FinalApproval（需 op_id 對到最終核准）、SpecQuestionAnswer、UnqualifiedReapproval、MalfunctionDecision}；`exec cancel`→{ManualRetry、Takeover}（撤回本身另需 `Withdrawal` 簽註）；`exec refresh --agents`→{ManualAgentSwitch}；`sync-creds`→{DataSupplement}；`exec release install`／`promote`→{ManualGitFix、BypassOverride}；`exec reconcile`→{ForcedReconcile}；`up`／`down`／`restart`→{ManualRetry}；`exec trial envelope suspend`／`exec trial envelope resume`→{ManualRetry}；`exec intervene …`、`exec trial lane open`、`exec trial issue …`、`exec trial freeze …`、`exec report --finalize`、`m5 pair-run`、`m5 egress-capture start`／`stop`→ 不計入的營運動作（自身已有紀錄，映射為空集合＝NotCounted；實作期修訂，見 §4.15a WP5）。
   **無 claim 的分類**：一個 op_id 只寫一筆介入；`--claim C` 僅接受單一值，重複 → 用法錯誤（exit 2）。owner 指定受影響最大的 claim，detail 記錄此來源，其餘 claim 不重複計入；不得覆寫 hook 的不同 claim。owner 指定者須在 occurred 當下已提交、`closure_kind IS NULL` 或 `closure_unix >= occurred`，且屬 active 凍結的 cohort 或當時開放的 lane（開啟時刻 ≤ occurred、關閉時刻 > occurred）；cohort 凍結歸屬取提交時第一版授權 `min(version)`，不受後續授權變更改寫，lane 規則不變。一般種類的 occurred 取 ops 的 `at_unix_ms / 1000`，BreakGlass 取已驗證的 `--occurred`。無 claim 的非 BreakGlass 必須補此歸屬，不可用 BreakGlass 代替；BreakGlass 仍需在映射候選內、帶 `--occurred` 與 `--action` 並按 §6.5 follow-up；不提供 `--unattributed`（實作期修訂，見 §4.15a WP5）。
5. **比對**（host ops 經 stdin 匯入；實作期修訂，見 §4.15a WP6）：report 只從 host `thala-ctl` 以 `--ops-stdin` 接收 ops.jsonl，不新增 daemon audit 掛載。內容 hash、genesis 與相鄰鏈驗證涵蓋全檔；鏈斷 → `ChainBroken`；未給 `--ops-stdin`、缺檔、不可讀、空檔或格式錯誤 → `Missing`（皆非 Clean，定稿拒絕，I-AUD）。有 active 凍結時只把 `occurred >= installed_unix` 的變更型行納入分類，窗前行仍須驗全檔鏈但不分類；無 active 凍結時分類全檔。窗內未分類行只有在事件當下沒有未結案 cohort claim／開放 lane claim、映射候選不含 BreakGlass、且 actions 不含 DirectDb／DirectState／DirectWorkspace 時才可判 idle；active-claim 查詢缺證據或 window 不存在時不得判 idle（fail-closed）；逐筆記錄 op_id 與 `idle_no_active_cohort_claim`，這不是 claim=None 的介入列。其他未分類行 → `Unclassified`（定稿前以計入暫計）。檔案存在、鏈完整且沒有須分類的行 → `Clean`，空檔仍為 `Missing`。**已知實作邊界**：`OperatorActionRecord` 沒有 actions 欄位，ops report 路徑以空集合呼叫 idle 判定，因此目前不能由 ops 輸入驗證 Direct*；詳 §14.6 WP5-02／WP6-19，不能把這項檢查描述為已由該路徑證實。`scripts/container/thala-ctl.d/ops-log.sh` 的 report selector 負責將 host ops stdin 轉交 `report --ops-stdin`；selector、report 至 `--finalize` 的 I-AUD／witness／receipt 比對與 no-op 驗證全鏈歸 WP6，WP5 的既有責任紀錄保留於 §4.15a WP5 第 22 條。`audit_ops_receipts`／`audit_ops_file`／`audit_ops_log` 保留為消費 API；`execute_compact_audit` 測試包裝去留由 WP19 決定，不在此刪除 API。
6. **容器內簽收**（r2，finding 7）：hook 每追加一行，先呼叫唯讀 `thala ops receipt --capabilities`；CLI 不讀設定、不開 store，exit 0 且輸出恰為 `ops-receipt/v1` 才繼續 `thala ops receipt --op <op_id> --head <hash>`，寫 `ops_chain_receipts`（daemon 時鐘）。未得到確切 token（容器未運行、舊 release、不符輸出或 docker 失敗）→ 把 `<op_id> <hash>` 存入 host `audit/ops.pending`（0600），原命令繼續；取得 token 後任何簽收失敗 → 中止原命令、保留 pending。exit 3 且含簽收拒絕文案為 head 不符；同 op_id／head 冪等。下次任何 exec／exec-root（含唯讀）前以鎖保護、依序補簽，首筆未完成即停止且保留其後所有列。稽核對已簽收 op_id 重算內容 hash，不符或該行消失 → `OpsReceiptMismatch`，阻擋定稿（F-OPS1）；**（實作期修訂，owner R60，M5 出關整合修正包）只稽核 `received_unix` 不早於生效凍結 `installed_unix` 的簽收**（與營運稽核同一起點；無生效凍結時不分窗），窗外的簽收不判 mismatch，但報表另列「稽核窗外的簽收筆數」揭露，不得靜默丟棄。簽收不能防止操作者改寫最後一次簽收之後的尾段，但把「可改寫的歷史」縮到最近一次命令之後（實作期修訂，見 §4.15a WP5）。
7. **限制**（§16）：`docker exec`／直接 `sqlite3` 不經 `thala-ctl`，不在 ops 紀錄內——由 witness 與可變表變更稽核（§6.6）以及 break-glass 自報補位。

### 6.5 break-glass（L1936～L1938；契約：`InterventionKind::BreakGlass`、`InterventionActionKind`、`InterventionFollowUpRecord`、`FollowUpIssueVerdict`、`UnattributedBreakGlassView`、`intervention_follow_ups`；r5：`FollowUpFetchKind`、`FollowUpIssueCheckRecord`、`follow_up_issue_checks`、`break_glass_events`；I-IN3～I-IN5；r4：m5-owner-8 重新設計；r5：m5-owner-21、-25）

1. 只在 Thala 壞到無法建立或執行修復 claim 時使用；`claim` 可為 None；`actions` 必填且如實列出；r5：`occurred_unix`（事件實際時刻）必填——主 agent 宣告列以 `--occurred` 給（≤ 記錄時刻、≥ 記錄時刻 − 7 天），自動列＝偵測時刻。**r5（m5-owner-25）：不加任何程式化前置條件或簽註門檻**（O-1 裁決：維持 m5-owner-8 的只列不計、必開 issue，靠報表分布揭露）。
2. 含 `DirectDb`／`DirectState`／`DirectWorkspace` 的 break-glass → `direct_rescue_violations` 非空 → **X3 未交付**；不論 claim 是否為 None、是否計入介入統計（r4）。
3. **事後必開 bug issue**（r4，m5-owner-8；r5：m5-owner-21 確認 C-15 的解讀）：每一筆 break-glass——claim 已綁或為 None，含 witness、變更稽核、worktree 摘要自動寫入的列（已經 owner 沖銷者除外）——恢復後由主 agent 在 GitHub 的凍結 `source_repo` 開一個 bug issue（Thala 的 GitHub token 唯讀，開 issue 由主 agent 以自己的身分在 host 執行，m5-owner-2 精神），再以 `thala intervene follow-up --intervention I --issue N` 登記（寫 `intervention_follow_ups`；觸發器限定只能接 break-glass、凍結期間只能用 `source_repo` 的 issue、issue 必須是十進位正整數）。r5（finding 4）：issue 的 title 或 body 必須含每筆所接 break-glass 的標記 `follow_up_issue_marker(id)`（例 `thala-int:int-42`）——`intervene record` 與 `intervene follow-up` 都印出建議的 issue 文字（含標記與事件摘要，不含憑證或 job HOME 路徑），主 agent 原樣貼入；多筆 break-glass 可指向同一個 issue（同一根因），但每筆的標記都要在 issue 內。r6（N7）：標記以 `follow_up_issue_markers` 的完整比對判定——`thala-int:` 前一字元與 id 後一字元都必須不在 `[a-z0-9-]`（或為文字邊界），id 取最長連續的 `[a-z0-9-]`，所以 `thala-int:int-42` 不會讓 `int-4` 的標記成立。
4. **issue 讀回（r5 改為 forge worker 代取，finding 3、7）**：report 程序**不持有 forge token**（token 只有 forge UID 23011 可讀，`github.rs:772 read_token`）。`thala report`（含 `--finalize`）對每個 follow-up issue 經 store API 寫一筆 `forge_refresh_requests`（`object_key="issue:<repo>#<n>"`、`reason='manual'`，既有「每 key 至多一筆 pending」唯一索引去重），等待至多 `--forge-wait-secs`（預設 120）讓 forge worker 服務；forge worker 以唯讀 token 對 `repos/<repo>/issues/<n>` 發**無條件** GET（r6，N2：issue 讀回不送 `If-None-Match`、不寫 `snapshots` 也不寫 `forge_etags`，每次完整讀回；頻率由「每 key 至多一筆 pending」與 provider API budget 約束，§11.1 第 5 點），由 store 入口 `record_forge_issue_response` 在同一交易把結果寫成一列 `follow_up_issue_checks`（`FollowUpIssueCheckRecord`：fetch 種類、HTTP 狀態、是否 PR、`created_at`、`user.login`、`state`、標記集合、title＋body 的 digest、etag；**title／body 原文不入庫**）、記 API 視窗並依規則標 served（§11.1 第 5 點 (e)）。forge 無 token 或 budget 耗盡時 worker 不發請求、也不寫列（`github.rs:304` 無 token 時整輪返回；budget 耗盡時 `reserve_forge_api_request` 即停），請求維持 pending；report 等到 `--forge-wait-secs` 仍未 served 時不寫任何列，只在報表 `follow_up_issues` 註明該請求 pending 與當下既有的 doctor（`ForgeDegraded`／`ForgeBudgetExhausted`）。report 只讀 `follow_up_issue_checks`，以 `follow_up_issue_verdict` 判定：取最近一筆**有 HTTP 回應**的讀回（fetch 為 `fetched`／`moved`／`not_found`；`forge_unavailable` 列不覆蓋較早的回應）→ 404／410 → `NotFound`；`repository_url`／`number` 與登記不符（轉移、改名，含被 gh 跟隨的 301）→ `Moved`；是 PR → `NotAnIssue`；作者不在凍結的 `follow_up_issue_authors` → `AuthorNotAllowed`；`created_at` 早於該 break-glass 的 `occurred_unix − 300` 秒 → `CreatedBeforeIntervention`（r5：基準由登記時刻改為事件時刻）；標記不在 → `MarkerMissing`；該回應早於 `now − follow_up_check_max_age_secs`（暫定 24 小時）→ `Stale`；其餘 → `Verified`。從未取得任何 HTTP 回應 → `Unverifiable`（fail-closed）；未登記 → `Missing`。任一非 `Verified` → 報表 `break_glass_without_follow_up` 與 `follow_up_issues` 列出（含判定所用的 `check_id`）、doctor `BreakGlassRecorded`（`Missing`）或 `FollowUpIssueUnverified`（其他），並阻擋定稿（§7.2 (i)；F-INT7、F-INT12、F-INT14～F-INT16）。
5. **定稿快照**（r5，finding 4、7）：`--finalize` 把每筆 follow-up 的判定、所用 `check_id`、`created_unix`、`author_login`、`state`、標記集合、`body_digest` 寫進 `follow-up-issues.json`（列入 `manifest.json`）；定稿後不再重判。登記後到定稿前 issue 被編輯移除標記、被刪除或轉移 → 下一次讀回即非 `Verified`、阻擋定稿；GitHub 在定稿當下不可用但 24 小時內有 `Verified` 讀回 → 仍可定稿（判定不被一時的可用性綁住）。
6. **claim=None 的歸屬**（r4，m5-owner-8；r5：m5-owner-25 維持）：claim=None 的 break-glass **只列報表、不計入**——不進任何 work item 的 `counted_interventions`，不進平均介入與零介入率的分子或分母；報表另列 `unattributed_break_glass`（`UnattributedBreakGlassView`：id、來源、動作、事件與記錄時間、是否含 Direct*、是否已沖銷、follow-up issue 與判定；F-INT11）。r5（finding 5 的揭露部分）：報表另列 `unattributed_non_direct`（claim=None 且不含 Direct* 動作者的數量），讓「Thala 正常時也記 claim=None」的分布可被 owner 看見；不設門檻、不阻擋（m5-owner-25）。claim 已綁的 break-glass 照常計入該 claim 所屬 work item（`BreakGlass` 是計入種類；Core 建立的子 claim 上的 break-glass 計入其根 item）。
7. **與 cohort 的關係**：follow-up issue 本身只是 bug 紀錄；它若在凍結有效期間被提交為 claim，依一般規則處理——不在登記清單者先以 `thala trial issue add-rc-defect` 追加，照常進 cohort（Q-D8、S-20）；未提交不阻擋定稿（L1936 的「補 bug claim」以開 issue 滿足，C-15、m5-owner-21）。
8. **readiness**（r5 改以事件計，finding 6）：cohort 期間的 break-glass **事件數**（`break_glass_events`：未沖銷 break-glass 列——**含** claim=None 與自動列——依 `occurred_unix` 排序，相鄰差 ≤ 凍結的 `break_glass_event_gap_secs`（暫定 1800）者合為一次）≥ `break_glass_readiness_threshold`（暫定 2）→ 報表標「self-host readiness 失敗」（L1938「反覆發生」；Q-D5）。同一次恢復拆成多列、或把多個動作合成一列 `actions` 多值，事件數都不變；相隔超過 gap 的兩次恢復，主 agent 若合寫成一列，其他來源（witness、變更稽核、worktree 摘要、ops 的自動列各帶偵測時刻）仍會形成另一事件——只剩「兩次都無任何自動偵測且被合寫」的情形會少計，列 §16。「只列不計」只影響介入平均與零介入率，不影響 X3 與 readiness（F-INT8、F-INT11、F-INT17）。

### 6.6 state witness、可變表變更稽核與 worktree 摘要（契約：`StateWitnessRecord`、`WitnessMismatchKind`、`WitnessVerdict`、`MutationAuditRecord`、`MutationAuditKind`、`MutationOpKind`、`MutationAuditRetractionRecord`、`MutationAuditRollupRecord`、`WorktreeDigestRecord`、`JobCheckpointKind`、`InterventionRetractionRecord`；I-WIT、I-MUT、I-ATT、I-RTN、I-WSD；S-03；r2：finding 7、23；r3：finding 1～5）

1. **涵蓋表**：`immutability.rs:8 IMMUTABLE_TRIGGERS` 對應的全部 append-only 表＋0006 的 append-only 新表（清單由 WP2 機械導出，寫進 `schema.rs` 常數；`mutation_audit` 除外）。r3：口徑寫死為「`IMMUTABLE_TRIGGERS` 任一觸發器所掛的既有表＋0006 有 `*_no_delete` 的新表」（暫存 DB 69 張）。
2. **維護**：store API 每個 INSERT 路徑在**同一交易**呼叫 `witness_bump(tx, table, n)`（r3：同一交易同一張表合併為一次；`INSERT OR IGNORE` 只在實際插入時計數）；0006 建立基線列（`count(*)`；r3 另記 `rowid_gap`）。直接 SQL INSERT／DELETE 不會更新計數。r3（finding 1）：直連 `INSERT OR REPLACE` 在 `recursive_triggers=OFF`（sqlite3 預設）時不觸發 `*_no_delete`，筆數不變但新列取得 `max(rowid)+1`——`max(rowid)−count(*)` 大於基線 → `RowidGapGrew`（F-WIT8）；只對有無條件 BEFORE DELETE 守衛且非 INTEGER PRIMARY KEY 的表檢查（56 張；其餘見 §16 第 1 點）。
3. **檢查**（r2，finding 23）：daemon 每 60 秒，以及 `report`、`doctor --exit-gate` 時，在**同一個 read transaction**（`BEGIN DEFERRED` 後讀 `state_witness`、各表 `count(*)` 與 `max(rowid)`（r3）、`mutation_audit` 彙總與 `mutation_audit_retractions`（r3），WAL 快照一致）比對；同時讀 `sqlite_master` 觸發器集合與 `TRIGGERS` 比對（`TriggerSetDrift`）。daemon 的正式路徑由 WP5 在 `core_loop.rs::run_loop` 每 tick 呼叫 `witness_scan_tick`，首次即掃、之後每 60 秒最多一次；失敗同樣占該次節流，只寫 stderr、下次到期再掃，不中止 Core。report／exit-gate 的重掃由各自負責包接線（實作期修訂，見 §4.15a WP5）。
4. **處置**：不符依種類推導 doctor `StateWitnessMismatch`／`MutationUnattested`／`TriggerSetDrift`，receipt 比對推導 `OpsReceiptMismatch`，未登記 follow-up 的未沖銷 BreakGlass 推導 `BreakGlassRecorded`；witness 掃描自動寫 `InterventionRecord(source=DetectedByWitness, kind=BreakGlass, actions={DirectDb})`（r3，finding 2：`detection_key` 唯一索引去重）。鍵格式為 `witness:<表>:e<epoch>:d<actual-expected>`、`rowid:<表>:e<epoch>:<gap>`、`mutation:<表>:<row_id>:<u>`；epoch 為該表已沖銷或已 confirm 的 witness／rowid 自動列數，u 為最後未成對 observed 的 audit_id（§4.13 第 4 節）。自動列造成的合法計數增長不得改變同一偵測鍵；新直連事件或基線重設後的新不符另寫一列。主 agent 以 `intervene confirm-witness --intervention I --note …` 確認時，只接受未沖銷且鍵仍符合當下不符的 `witness:`／`rowid:` 自動列，只重設該表，並另記一列 `BreakGlass(DirectDb)`；舊格式或過時鍵、其他鍵類均拒絕。確認是誤報時（例如 store 漏掉 `witness_bump`），由 owner 簽註（`WitnessRetraction`）以 `intervene retract` 沖銷，不用 confirm-witness：同交易先驗當下鍵、只重設該表基線，再寫沖銷旁表，不另寫介入列或新增 DirectDb 動作。原列保留、報表另列「已沖銷」，沖銷者不計入 X3 的 `direct_rescue_violations`（F-WIT7），也不需要 follow-up；漏掉的路徑另開 bug issue（r4，與 §6.5 第 3 點一致）。未沖銷的自動列為 claim=None 的 break-glass，列 `unattributed_break_glass`、需要 follow-up。confirm 目標為 interventions 時，重設已含本交易介入 INSERT 的實際筆數，須丟棄暫存 witness 差額，避免 commit 再加一次；其他表仍保留正常 bump（實作期修訂，見 §4.15a WP5）。
5. **可變表變更稽核**（r2 finding 7；r3 finding 1、2）：0006 原對 28 張表各建 `<t>_mutation_audit_{insert,update,delete}`（AFTER，記 `observed`）；WP8 additive 加入事故三表後共 31 張（實作期修訂，見 §4.15a WP8）。store API 連線經 `install_mutation_attest` 對同 31 張表建 TEMP 觸發器 `<t>_mutation_attest_{insert,update,delete}`（記 `attested`；開檔點與 seed 前安裝見 §4.13）。`mutation_audit_verdict`：每個 (table, row_id) 的 observed 數−attested 數，再扣除該列 `through_audit_id` 最大一筆沖銷的 `observed_count − attested_count`，殘差 ≠ 0 → `UnattestedMutation` → doctor `MutationUnattested`、自動寫 `BreakGlass(DirectDb)` 介入列（`detection_key`＝`mutation:<表>:<row_id>:<最後未成對 observed audit_id>`；實作期修訂，見 §4.15a WP5）、阻擋定稿（F-MUT1、F-MUT4、F-MUT5）。直連 `INSERT OR REPLACE` 至少留下一筆未成對的 INSERT observed（`recursive_triggers=ON` 時另有 DELETE observed），DELETE＋INSERT 留下兩筆；rowid 可能被重用，所以只看差額總和。**誤報沖銷**（finding 2）：owner 以 `intervene retract --intervention I --signoff S --reason R` 沖銷該 mutation 偵測列時，store 在同一交易寫 `intervention_retractions` 與 `mutation_audit_retractions`（先驗偵測鍵內 u 仍是該列最新未成對 observed，過時即 `REFUSED`；through 與計數只取 audit_id ≤ u 的範圍，觸發器核對計數、through 遞增及已沖銷介入綁定；實作期修訂，見 §4.15a WP5）；原列保留，報表另列「已沖銷」；沖銷後同列若再出現未成對事件，殘差重新 ≠ 0（F-MUT6）。合法運維直連、漏建 TEMP 觸發器、migration／還原視窗造成的誤報都走這條路，不需重置歷史。不涵蓋的 7 張表：`sequence`（序號配置）、`derived_views`／`forge_etags`／`refresh_freshness`／`scan_freshness`（可重算快取）、`notifications`（投遞簿記）、`schema_compat`（只由 migration 寫）；理由：直接改它們不構成 claim 狀態救援，且 `sequence` 每次配置都 UPDATE，納入只增噪音。
6. **worktree 摘要**（r2，finding 7；X3 的 workspace 面）：daemon 在 `BeforeAgent`、`AgentExited`、`BeforeHarvest` 三個檢查點以 root 視角對該 job 的 worktree 記 HEAD 與 `tree_digest`（以暫存 index 對整個工作樹 `git add -A`＋`write-tree`，不動 job 的 index），寫 `worktree_digests`。`AgentExited` 與 `BeforeHarvest` 不同（或缺任一）→ `WorktreeChanged`、doctor `WorktreeChangedBeforeHarvest`、自動寫 `BreakGlass(DirectWorkspace)`、job 標 suspect（F-WSD1）。agent 執行期間（BeforeAgent→AgentExited）的改變是 agent 的正常工作，不判定。（實作期修訂，見 §4.15a WP8）：容器內 Core 只讀 store；AgentExited 與 BeforeHarvest 由 root daemon 計算。BeforeHarvest 採 `harvest_digest_events` 的 requested／done／failed／consumed 事件，每次消費後需新請求；failed 或缺基線拒收，不以舊摘要通過。WorktreeChanged 的 detection key 呼叫 epoch=0。
7. **偵測不是預防**：witness 只計 append-only 表筆數與 rowid 跳號；變更稽核靠 store 連線的 TEMP 觸發器作「來源證明」，同帳號操作者若在直連上自建同名 TEMP 觸發器或手寫 `attested` 列即可偽造；先 DROP 觸發器、改完再重建，只有在 DROP 期間被檢查才會被 `TriggerSetDrift` 抓到（§16）。**成本與保留**（r3，finding 5）：每次可變表寫入多兩筆 `mutation_audit`；`witness_bump` 每交易每表一次，對應 `state_witness` 一次 UPDATE＝兩筆稽核列。粗估（WP3 以 T0 實測校正）：每個 job 生命週期約數十次可變表寫入＋每個含 append-only 寫入的交易各一次 bump；取樣器每 2 秒一個交易（多個樣本合併 bump）＝每 job 每小時約 3600 筆；以 3 路並行、數百個 job 計，試跑期間在 10⁶ 列量級（數十 MiB），SQLite 可承受。**凍結 active 期間不壓縮**，保住 cohort 期間全部原始證據；試跑結束（凍結 supersede）後才能以 `doctor compact-audit` 把全部成對且遠離最新列的範圍彙總成 `mutation_audit_rollups`（含 rows digest）並刪除明細；未成對（含已沖銷）的差額證據永不可刪（§4.13 同步清單 8、F-MUT9）。M6 若要在凍結期間壓縮，另定規則（§15）。`count(*)` 與 `max(rowid)` 於 cohort 規模可忽略。

---

## 7. 報表、統計、成本、對照組與 X3 稽核（X2、X3、X7；R3、R5～R7；S10）

### 7.1 報表（契約：`CohortReportView`；J25）

`thala report --cohort` 的 report assembly 使用唯讀 snapshot，且輸出**確定性**：所有清單依鍵排序、JSON 固定欄位順序、同 DB＋同輸入檔位元一致（F-RPT3）；CLI 沒有任何排除參數（F-RPT4）。這不代表整個 `run` 絕無寫入：快照前可能為 follow-up issue 寫入 `forge_refresh_requests` 並等待 forge worker；`--bypass-audit` 另操作本機暫存 ref。定稿鎖本身只寫證據目錄、不寫入 store；refresh 例外仍適用（§4.15a WP6 第 19 點）。每張 claim 的介入明細（種類、時間、op_id）逐列；不計入紀錄分列人工簽註的 `not_counted_ops` 與自動判定的 `not_counted_auto_ops`（自動清單只有 op_id）；Markdown 附錄逐筆列 idle op_id 與 `idle_no_active_cohort_claim` 原因。另列未歸屬 break-glass（`unattributed_break_glass`；r4：只列不計，m5-owner-8）、每筆 break-glass 的 follow-up issue 判定（`follow_up_issues`）、簽註缺口（`signoff_gaps`）、依 build-id 分組的 cohort（`build_cohorts`）、raw 與 adjusted 兩套 wall time。作廢凍結的 cohort 明細獨立列於 `superseded_cohorts`，不併入現行 `items` 或其統計；JSON 的 `StatSummaryView` 保留 p90，`report.md` 不輸出 p90／median（實作期修訂，見 §4.15a WP6）。已揭露回歸只依既有輸入，不新增回歸資料來源；WP19 的出關報告文字須揭露此限制（實作期修訂，見 §4.15a WP6）。

### 7.2 定稿鎖（`thala report --finalize --out docs/m5-exit/`；S-12）

> P13 追加（j／q／t）：正式並行視窗限本 freeze 根 claim，歷史視窗另列；draft 與 finalize 共用認證視窗／不同 UID overlap 判定。外連證據另驗正常停止、raw／event digest、來源完整性與所需時間覆蓋，不能只相信非空 JSONL。

任一成立即 `REFUSED` 並列 `blockers`（F-RPT6）：(a) 存在 `Open` work item；(b) 非 `Open` work item 數少於凍結 `min_cohort_items`（T1 機器定稿值依 m5-owner-43 維持 5；X2／T2 ≥8 另由人工核對；T0 依 2026-11-13 R1 使用 3）；(c) `OperatorAuditVerdict` 非 `Clean`；(d) 任一 `WitnessVerdict` 非 `Consistent`（r3：`UnattestedMutation` 以扣除 owner 沖銷差額後的殘差判定，沖銷後可定稿、未沖銷仍阻擋）；(e) repo 凍結檔 digest ≠ 庫內（`FreezeDrift`）；(f) `unpriced_jobs>0`；(g) 任一必要回歸結果仍為 `None`（`regression_window_secs=0` 時，僅將非 `Open` 且原值為 `None` 的 item 設為 `Some(false)`；既有 `Some(true)`／`Some(false)` 保留，見 §4.15a WP6）；(h) skip 超過 `skip_cap`（實作期修訂，M5 出關整合修正包 P8b：只計目前凍結的 skip；作廢凍結的 skip 在報表該作廢 cohort 之下揭露、不計入）；(i) `break_glass_without_follow_up` 非空（r4，m5-owner-8：任一 break-glass——含 claim=None 與自動寫入者，已經 owner 沖銷的 witness 列除外——的 follow-up issue 判定不是 `Verified`，含 `Unverifiable`；r5：判定以 forge worker 寫入的 `follow_up_issue_checks` 為準，含 `MarkerMissing`、`AuthorNotAllowed`、`Moved`、`Stale`）；(j) 無任何 `certified` 並行視窗（實作期修訂，M5 出關整合修正包 P8b：只認凍結 target repo 的視窗）；(k) lane 內 claim 數超過 `lane_caps`；(l) 價格表或 issues digest 不符凍結；(m) bypass audit 未執行或非 `Clean`；r2：(n) `--out` 所在 checkout 的 HEAD 不是 `evidence_branch`；(o) `signoff_gaps` 非空（lane、skip、撤回、手動暫停、人工不計入、witness 沖銷、憑證範圍、分支保護、路由豁免任一缺簽註）；(p) 任一 `Withdrawn` item 缺 `Withdrawal` 簽註（含於 (o)，單列以利判讀）；(q) （實作期修訂，m5-owner-69）：凍結路由實際使用的任一 harness＋model（§10.2；`FullWithCodex` 含驗收登記後的 codex:gpt-6-luna、reviewer-only sonnet；未驗收時沿原 roster，`NoCopilot` 仍須 Q-D13 豁免）缺 F-ISO8（真並行 UID 互不可讀；**實作期修訂，owner R63：每條必要路由至少一個 job 在某個認證過的並行視窗內，與另一個不同 UID 的 job 時間重疊即算，不要求全部路由同一瞬間同時 active；認證視窗限凍結 target repo，且重疊的兩個 job 的根 claim 須屬於該視窗（M5 出關整合修正包 P8b）**）或 F-EGR9（無第三方外連）實機證據 → 阻擋定稿（**實作期修訂（owner R84，2026-11-18）**：F-EGR9 不再要求無第三方外連，改為該路由至少一個 job 的外連證據完整、與摘要相符且不擋定稿；模型外連的 `Violation` 只揭露）；~~codex 不在此條件內~~ 已取代（F-RPT15）。實作基準的 required set 仍排除 codex／local，見 §4.15a WP6 第 20 條與 §14.6 WP6-20；不得據此宣稱 m5-owner-69 的 codex 驗收已完成，WP18 實機驗收與登記仍待執行；(r) 最後一個 build 的 `rc_subset_passed` 不是 `Some(true)`；(s) 任一 `UnattestedMutation`（殘差 ≠ 0）、`TriggerSetDrift`、`WorktreeChanged`、`OpsReceiptMismatch`（未經 owner 沖銷者）；(t) 任一 T2 job 的外連判定為 `NoHostEvidence`、`NoSamples` 或 `Violation`；r4：或 T2 全期 `container_egress_verdict` 有任一非 `Clean`（F-EGR13）。**實作期修訂（owner R84，2026-11-18）；§4.15a P8a**：模型外連不擋出關——job 與容器層不含 host 保護類目標（docker API：遠端埠 2375／2376；對到 daemon 探針樣本者在判定前已排除）的 `Violation` 只記錄，列在定稿報表的「外連揭露」段；仍阻擋的是含 docker API 目標的 `Violation`、`JudgmentProxyBypass`、`NoHostEvidence`／`NoSamples`（證據缺漏）、摘要對不上重算或 host 事件，以及歷史中的 host 保護違規、代理繞過與無法以同一 job（或容器層）任何可揭露 `Violation` 解釋的 `egress_suspect`。實作期修訂（見 §4.15a WP6 第 20 條）：以 `--host-egress` 的主機事件及 WP8 facts 重算全部試跑 job attempts（含 lane／child）和 daemon 全期 container verdict，再核對摘要；歷史 suspect／違規不得被後來 Clean 覆蓋；(u) 對照臂資料缺失、無法載入或缺 `raw_usage_digest`／原始檔 digest 不符（定稿載入失敗以空清單交鎖檢查，`control samples missing` 阻擋，不得視為空對照通過；實作期修訂，見 §4.15a WP6）；r4：(v) 所有 `ShadowAuditView.pending_results` 合計 > 0（shadow 結果未收斂，§10.3 第 4 點；實作期修訂，見 §4.15a WP6 第 20 條）。

**(q)(t) 試跑證據 schema 與重算**（實作期修訂，m5-owner-69；§4.15a WP6 第 20 條）：`uid-recheck.json` 的 JSON 形狀嚴格為 `{freeze:Digest,routes:[{agent_model:AgentModel,job:JobRef,window_ms:[u64;2],before:IsolationProbeRecord,after:IsolationProbeRecord}]}`；`egress/summary.json` 的 JSON 形狀嚴格為 `{freeze:Digest,window_ms:[u64;2],host_events_digest:Digest,jobs:[{agent_model:AgentModel,job:JobRef,window_ms:[u64;2],verdict:EgressVerdict}],container:[EgressVerdict]}`。頂層及巢狀記錄拒絕未知欄位。缺檔、解析失敗、freeze digest 不符、job／attempt 不符、時間窗不符、host event digest 不符或 DB 探針不符均 fail-closed。(q) UID 證據必須對上真實 job 及 store 中同 job 的 `BeforeAgent`／`AgentExited` 探針，UID 相同且非零，before 探針 attempts > 0 且 denied == attempts、after 探針 denied == attempts，隔離 verdict 為 Clean；**（R63 放寬，取代「全部必要路由於共同瞬間同時 active 且 UID 互異」）每個必要路由必須至少有一個 job，與 `routes` 中另一個不同 job、不同 UID 的 job 以正長度時間重疊，且該重疊整段落在某個認證過的並行視窗（`report.parallel_windows` 中 `certified` 者）內；重疊在認證視窗外、與相同 UID 重疊或沒有認證視窗，皆擋下。**(t) 以 `--host-egress` 主機事件來源與 WP8 持久 facts 重算 verdict，再與摘要比對；範圍包含凍結後 cohort、lane、child 的全部試跑 job attempts，以及 daemon 全期 container 視窗。summary 只是待核對的宣告，不是 Clean 證據；任何歷史 job／container suspect 或違規均具黏著性，後續 Clean 不得洗除（實作期修訂（owner R84，2026-11-18）：黏著性保留，但只有 host 保護違規、代理繞過與無法解釋的 suspect 阻擋，可揭露的歷史 `Violation` 列入揭露）。required 路由目前含 pi／gemini-4-argon、claude／claude-haiku-5-5，`Full` 再含 copilot／mai-code-1.1-flash，並動態加入實際派出的非 codex、非 local 路由（含實際派出的 reviewer-only Sonnet）。目前 required set 尚排除 codex／local，與 m5-owner-69 要求 codex 驗收的差異及 WP18 待驗收狀態見 §14.6 WP6-20；保留 owner 裁決，不得宣稱 codex 已驗收。

`<out>/rc-subset/<build>.json` 嚴格為 `{build:String,passed:bool}`，拒絕未知欄位且 build 必須相符；缺檔、解析失敗或 build 不符視為未跑。最後一個 build 的 `rc_subset_passed` 不是 `Some(true)` 即由 (r) 阻擋。定稿鎖 (v) 將所有 `ShadowAuditView.pending_results` 加總，大於 0 即阻擋。

**輸出與唯讀邊界**：位於 `m5-evidence` checkout 的 `freeze.json`、`price-table.json`、`issues.json`、`signoffs.json`、`control-group/`（含 `raw/`）、`ops.jsonl`（去敏）、`watch.jsonl`、`egress/*.jsonl`、`rc-subset/*.json`、`faults/*.jsonl`、`preflight-*.json`、`uid-recheck.json`、`github/`、`judgment/`（provider 呼叫摘要與成本，不含金鑰）等 owner 證據皆為唯讀輸入；除 `report.json`、`report.md`、`follow-up-issues.json`、`manifest.json` 外，其餘只納入 digest，不改寫。鎖全部通過後才產生上述四個定稿檔；任一 blocker 時拒絕且不產生定稿成品。report 快照前 follow-up refresh 例外仍依 §7.1 與 §4.15a WP6 第 19 條，不把「定稿鎖不寫 store」擴大成整支 report 絕無 store 寫入。

### 7.3 統計與成本（Q-A7、Q-A8 (a)；寫入凍結）

1. p90＝nearest-rank 第 ⌈0.9n⌉ 小；最差 10%＝最大的 ⌈0.1n⌉ 個，列值並給平均（n=8 時 1 個）；JSON `StatSummaryView` 保留 p90 與 median 欄位，`report.md` 不輸出 p90／median，只呈現平均與最差一筆（實作期修訂，見 §4.15a WP6）。零介入率分母＝全部 work item（F-RPT5，包含 Rejected、Timeout、Withdrawn、Unmeasurable）；r2（finding 9）：**分子只計 outcome＝`Merged` 且 `counted_interventions=0` 的 item**——0 介入但 Rejected／Timeout／Withdrawn／Unmeasurable 的 item 不算「零介入成功」（F-RPT11；8 item 範例為 3/8）；平均介入的分子＝Σ item 計入介入；r4（m5-owner-8）：r2 的「零介入分子減去未歸屬數」與「平均介入分子加上未歸屬數」刪除，claim=None 的 break-glass 只列 `unattributed_break_glass`、不進兩個統計（F-INT11）。merge success 同報首次（`merged_first_claim`）與最終（`merged`）兩個比率。
2. 成本：每 job 以 `job_usage` 四種 token × 價格表單價；按次計價者以 request 數計；`UsageSourceKind::Unobservable` 的 Thala job 以預留上限計價並計入 `estimated_jobs`（寧高估）。對照樣本在 `report::inputs::load_control_samples` 依 `DaemonConfig.api_profiles`、`api_profile_for_model` 找唯一 model profile，使用其 `reserve_units_per_job` 計價並在輸出 `notes` 記下採用的 reserve 與 profile；沒有唯一 profile 時保留樣本但 unpriced（成本面不可判，不得當 0）。價格表沒有該 AgentModel → `unpriced_jobs`，成本面不可判（不得當 0）且阻擋定稿（實作期修訂，見 §4.15a WP6）。
3. 價格表 `docs/m5-exit/price-table.json` 標 `effective_date`，digest 入凍結；訂閱型用量以 API 公開牌價折算（owner 提供或核可）。`--cohort` 可用 `--price-table FILE` 選表；省略時樣本仍載入但不計為零成本。`--finalize` 一律由 `<out>/price-table.json` 讀取並核對凍結 digest；指定的外部價格表不能覆寫。顯式指定的價格表無效或 digest 不符時嚴格拒絕；定稿讀取失敗由 (l) blocker 表達（實作期修訂，見 §4.15a WP6）。
4. X7 判定：品質（首審通過率、merge 後回歸、重工）各項分別 ≥ baseline、merge 成功率 ≥ baseline（r2：以 `merged_first_claim` 比對照臂 `scratch_merged`；`Withdrawn` 一律算失敗）、介入嚴格更低、`cost_ratio ≤ cost_ratio_max_milli/1000`（1.5×）；同列報是否已達 M6 的 <1.0×（C-8，F-RPT9）。配對數門檻取凍結的 `min_cohort_items`，現行為 5，不另硬編碼；成本比值寫入 JSON 與 Markdown（實作期修訂，見 §4.15a WP6）。
5. 量測附帶（只量測、不判定）：錯誤換訂閱次數（`job_selection_traces` 中因 quota 誤判的 skip，D-12）、憑證失效次數（doctor `CredentialRefreshedInAttempt`／登入失效，D-37）、provider 限流次數與延遲、暫停總時數、主機 load 取樣（F-RPT10）。
6. **judgment provider 成本**（r4，m5-owner-14；Q-F3 暫定 (a)）：`judgment_provider_calls.cost_micros` 實際合計列入 JSON 與 Markdown 的 `judgment_provider_cost_micros`（usage 可觀測時以凍結價格表、否則以 `per_call_upper_bound_micros` 計，`cost_estimated` 另計數）；X7 判定的普通 `cost_ratio_milli` **不含**此項（shadow 不影響派工，是 M5 量測負擔，對照臂沒有對應成本），報表同列含此項的 `cost_ratio_with_judgment_milli` 供 owner 判讀（F-JPV11；實作期修訂，見 §4.15a WP6）。

### 7.4 對照組與 pair-run（S10；Q-A5、Q-A6 (a)；Q-B9 (a)；S-11；r2：finding 11）

> P13 追加：新 v7 freeze 選 m5-control-2，完整 reviewer 用量、raw digest、候選與 reviewed commit 綁定不可缺；builder／reviewer 分模型計入共用包絡。v1 reader 與封存 schema 只保留歷史相容，不替代新 v2；G5 已交付（c0d7bb7）：pair-run 實際執行不同模型的獨立 reviewer，reviewer 用量分別解析、計價，並納入 elapsed 與共用包絡。

0. **r7（m5-owner-42）修訂**：配對改為「相鄰 issue 依大小配對」——對照臂做另一個規模相近的 issue，不重做同一題；結論只需呈現速度／完成度／品質／成本的差異方向，不要求統計顯著。實作期修訂（見 §4.15a WP6）：樣本的 `pair: CohortItemKey` 保持 Thala 臂 issue；另以 additive `control_issue: Option<u64>` 指明被配對的對照臂 issue。下列第 1 點「同一 issue」作廢，其餘（一次性容器、相同 gate、用量取自事件檔、共用包絡）照舊。
1. **配對**：~~同一 issue 兩臂各做一次~~（已由 m5-owner-42 取代）；實作報表以 `ControlSampleRecord.pair` 作為 Thala 臂 `CohortItemKey`，有 `control_issue` 時亦以該 issue 對應到 Thala item；不從 `notes` 首行猜 issue。Thala 臂的結果才 merge 到 `m5-trial`。r2：對照臂在一次性容器內走與 Thala 臂**相同的整合 gate**，並在 scratch clone 以相同 merge strategy 本機 merge（`scratch_merged`，不推送、不進受管 repo），再由同一獨立 reviewer 模型複驗（比照 L2437）；X7 的 merge 成功率以 Thala 臂 `merged_first_claim` 對對照臂 `scratch_merged`，口徑對稱（實作期修訂，見 §4.15a WP6）。
2. **執行環境**：`thala-ctl m5 pair-run --issue N` 起一次性容器（同 RC 映像、同 harness 版本，排除版本漂移），從凍結的 `base_commit` clone，以與 Thala builder 同 tier 的模型當 subagent；與 Thala 臂同時段交錯，記 `/proc/loadavg`。對照臂不經 Thala、不入 SQLite、不吃 Thala 的 UID 租約。
3. **資料**（r2；實作期修訂，見 §4.15a WP6）：token 用量由 pair-run 從 harness 事件檔解析，原始檔存 `docs/m5-exit/control-group/raw/<pair>.<arm>.jsonl`、其 sha256 寫 `raw_usage_digest`，**不收 subagent 自述**。目前 `parse_harness_usage` 只有 Claude stream-json parser；其他 harness 回 `None`，不得猜事件格式。digest 必須與原始檔相符；有解析結果時 token／requests 必須吻合樣本值，無 parser 時只有 `usage_source=Unobservable` 可接受，其他狀態拒絕。資料檔 `docs/m5-exit/control-group/<pair>.json`（`ControlSampleRecord`；schema `docs/m5-control-group.schema.json`，revision `m5-control-1` 寫入凍結），以同一 `normalized_cost` 與價格表計價；Unobservable 的報表計價 profile 路徑見 §7.3 第 2 點，共池額度估算另見 §4.15a WP6，不可混為同一算法。
4. **分層**（r2；實作期修訂，見 §4.15a WP6）：`size_bucket` 由凍結的 `size_rule_revision`（`m5-size-1`：Thala 臂最終 merge 的變更行數 ≤50／≤300／>300 × 變更檔數 ≤3／>3）機械產生；只作分層呈現，不改 m5-owner-43 凍結的相鄰 issue 配對。
5. **額度**：兩臂共用包絡；pair-run 啟動前剩餘額度不足兩臂估計值 → `REFUSED`（不得只跑一臂造成偏誤；F-BM6）。

**實作期交付狀態**（見 §4.15a WP6 第 21、22 條、§14.6 WP4-04）：出關整合修正包 C-04 已把 `thala-ctl m5 pair-run` 接上分派（`m5.sh` → `thala_ctl_m5_pair_run`），並修正樣本欄位：claude 樣本的 token 與 requests 以和定稿 `parse_claude_stream_json` 相同的規則自 raw 填入（`usage_source=harness_events`，無法解析或非 claude 才是 `unobservable`）；`first_review_passed` 與 `reviewer` 必須由 `--first-review-passed`、`--reviewer` 明確提供，缺漏即拒絕寫入；`size_bucket` 依 `m5-size-1` 產生。claude 憑證優先用長期 token，不再複製 OAuth 登入檔。本點的兩臂額度條件（第 5 點）仍是規格要求，pair-run 內尚未自動核對包絡，也未做容器、root 或實機驗收；owner 手動放入樣本與 raw 的路徑仍可用。

6. 品質評分分項報告、不合成總分；~~回歸以 merge 後 `regression_window_secs`（7 天）內既有測試失敗或後續 claim 揭露為準。~~ r7（m5-owner-44）：取消回歸觀察期，`regression_window_secs`＝0；出報表時已揭露的回歸（既有測試失敗或後續 claim 指出）照列，不等待觀察期。配對數 <5（r7 m5-owner-43；原 8）→ X7「實作完成、缺實證」。

### 7.5 X3 稽核（Q-A13 (a)；偵測級證據已裁決 m5-owner-10）

| X3 子項 | 量測口徑 | 來源 | fixture |
|---|---|---|---|
| 直接 DB/state/workspace 救援＝0 | `direct_rescue_violations` 為空（已沖銷的 witness 誤報除外），且 witness 全 `Consistent`（含 r3 的 `rowid_gap`）、無 `UnattestedMutation`（以扣除沖銷後殘差判）／`TriggerSetDrift`／`WorktreeChanged`、ops 稽核 `Clean` 且簽收一致（在偵測能力內為 0，§16；r2 補可變表 UPDATE 與 workspace 兩面；r3 補 INSERT／DELETE／REPLACE、append-only rowid 跳號與沖銷路徑） | `interventions`、`intervention_retractions`、`state_witness`、`mutation_audit`、`mutation_audit_retractions`、`worktree_digests`、`ops.jsonl`、`ops_chain_receipts` | F-INT6、F-WIT2、F-WIT8、F-MUT1、F-MUT4、F-MUT6、F-WSD1、F-AUD2、F-OPS1 |
| 繞過 Thala merge＝0 | `thala report --bypass-audit --target-ref m5-trial`（r2：只接受凍結的 `trial_branch`）：report 只消費 host 預先以 owner 既有 git／gh 認證 fetch 到受管 repo 的本機暫存 ref `refs/thala/audit/<seq>`，不自行 fetch、不連網、不讀 token；取 `base_commit` 之後的 first-parent 鏈，每個 commit 必須等於某個 `merge_intents` 結果 commit（含 squash／rebase strategy 結果；m5-owner-2 原樣推送）；讀不到 → `TargetUnreadable`；證據 commit 只在 `m5-evidence`，不會出現在鏈上（F-BYP6）。host `m5 bypass-audit` 分派尚未接線，故此 host fetch→report 流程仍待交付，見 §14.6 WP6-19（實作期修訂，見 §4.15a WP6） | `merge_intents`、本機 git ref | F-BYP1～F-BYP7 |
| #1302＝0 | C4 fixture（含容器 F-CT6）在 RC 重跑通過（F-RC1）＋cohort 期間 `job_results.mismatch_json` 含 build-id／target identity 不符的計數＝0 | `job_results` | F-X3-1 |
| restart 丟 job＝0 | cohort 期間每次 Core／daemon／容器重啟前處於 launched 的 job，重啟後必須為 reattached、terminal 已收取，或 confirmed absent 後的新 attempt；三者皆非者計 1 | `jobs`、`process_tree_exits`、C8 事件 | F-X3-2 |

---

## 8. 同 repo 3+ 並行、上限、預留、queue、P4、C7 與本機 merge（S2～S5、X4；m5-owner-2）

### 8.1 隔離（沿用 M4 機制，M5 補斷言）

M4 已提供逐 attempt UID 租約（`write.rs:3714 begin_launch_with_uid_pool`、`uid_lease.rs:28 lease_apply`）、逐 job worktree（`worktree.rs:54 ensure_worktree_created`）、逐 attempt 隔離（`launch.rs:2012 isolate_unlaunched`、`:2072 isolate_paths`）、逐 attempt object 目錄與嚴格匯入（`objects_import.rs:48 import_attempt`）、GitTargetTip 去重（`core_loop.rs:2739`）。M5 不改機制，補三類斷言：路徑兩兩不相交（F-PAR1、F-PAR3）、檔案系統不可讀（F-PAR2；逐 job 探針 §9.1）、queue 不互卡（F-PAR4）。

租約釋放的 builder target 回收（實作期修訂，M5 出關修正包 P12，owner R96；見 §4.15a P12）：m4 §8.1 的「收取 → 清理 → 釋放」在清理階段多一步。builder 池的租約在 job 已收取、`set_worktree_identity` 把 worktree 交還 Core 之前，由 root daemon 把 worktree 內帶 cargo `CACHEDIR.TAG` 簽章的 `target/` 以 rename 搬到 root 管理的待清理區（`/claim/build-cache-reclaim`，0700；使用前驗證它與每一層上層都只有 root 能改動）再刪除；不跟隨 symlink，其他池不做。每次租約 tick 開頭先 sweep 待清理區的殘留。搬移或刪除失敗只記 doctor `WorktreeCleanupFailed`（同時放進 tick 回傳值，由 daemon 每輪發布），不擋租約釋放；rename 失敗不在原地刪。m4 §8.1 的釋放條件 (1)～(6) 不變。

### 8.2 上限語意（契約：`ConcurrencyLimitRecord`、`effective_concurrency_limit`；I-CC1；C-1；r2：Q-B7 (b)、Q-E9；已裁決 m5-owner-11）

1. 容器預設 `concurrency_limits = { global: 3, default_per_subscription: 3, per_subscription: {}, per_provider: { google_vertex: 2, anthropic: 3 } }`（Q-A10 暫定 (b)；per_provider 暫定值見 S-08）；Local 部署預設 None（沿用授權值，M4 相容）。
2. **r2（finding 17）**：實際上限＝min（設定，**所有 active claim（有未終態 job 或正在派工者）授權值的最小值**），逐維（全域、每訂閱、per_provider）計算。只取「正在派工那張」會讓授權較寬鬆的 claim 在較嚴 claim 運行期間把總數推過較嚴者的上限；取最小值使任何 claim 的授權上限在其存活期間都成立。代價：一張授權很嚴的 claim 會壓低全體並行度——試跑的 cohort claim 授權由同一範本產生（同值），只有 lane claim 可能不同，報表列出期間生效上限的最小值（`ReservationAuditView.limit`）。
3. 三個判定點全部改用同一純函式：store 派工交易（`write.rs:3421`～`:3425` 的 limit 參數）、domain 容量函式（`job.rs:918`、`:958` 委派 `*_within`）、`next_step.rs:7026 resource_capacity_wait`（讀 `ResourceFacts.concurrency_limits` 與 `running_jobs_per_provider`）。三處必須給出同一結果（F-LIM2；F-LIM3 以 32 seed 隨機交錯、混合授權值驗證與派工順序無關；F-LIM7：較嚴 claim 運行期間，較寬鬆 claim 的派工不得使總數超過較嚴者的 limit）。`next_step.rs:7026 resource_capacity_wait` 目前只讀 `facts.authorization`，需在 `ResourceFacts` 加「active 授權最小值」或由 store 先算好（WP7 擇一，記 §14.6）；改 `next_step.rs` 屬 M1 推導變更，已依 m5-owner-18 授權並列於 §13.5 第 1 列。
4. `quota_reservation_pct`（`config.rs:165`；預設 planner 2／builder 5／reviewer 3）不變。
5. **子 claim**（r4，m5-owner-13）：Core 建立的子 claim 是 active claim，其授權由 `derive_child_authorization` 從父授權逐欄收窄（`max_concurrent_*` ≤ 父），加入 active 集合只會讓最小值不變或變小，不會放寬上限（F-CHD5）；子 claim 的 job 照常占全域、每訂閱與 per_provider 名額。

### 8.3 預留與 budget 對帳（契約：`ReservationAuditView`；I-CC2；RK-8）

1. 沿用 M4 同交易預留（`write.rs:3034 dispatch_job_with_reservations_and_trace_and_quota_ttl`）、Settle 冪等（`write.rs:5287 job_usage_settlement_tx`）、ledger（`budget.rs:148 LedgerKind`、`:200 ledger_apply`）。M5 新增唯讀對帳查詢（store facts），報表、`thala trial reservation audit`、`doctor --exit-gate` 前置共用。
2. 跨重啟：Core kill 落在 reserve 與 settle 之間（crash point `CoreDispatchAfterCommit` `core_loop.rs:1569`、`CoreHarvestBeforeCommit`；`crash_point.rs:9` 起）後，收斂結果不得出現 double settle 或孤兒預留（F-RSV3；INJ-01 收斂斷言同）。
3. pi API budget：兩個 profile 各自的 `api_budget_provider(profile)` 命名空間（`budget.rs:408`，已存在，N-11）；M5 補「預留落在選定 profile」的 fixture（F-VTX4）。試跑上限依包絡（§9.6），不動 owner 的 72,000 kilo_tokens 月上限設定值。
4. **子 claim 預留**（r4，m5-owner-13；r5 改為 hold 類，m5-owner-23）：父 claim budget 上的 `hold:<child>` 是 hold 類 reservation（§4.3b），經 `load_ledger` 合併進 `balance()`，列入 `ReservationAuditView` 的「Σ ≤ limit」檢查；它不要求 bind，也不算孤兒預留（job 類的孤兒規則不適用）；r5 另列 `open_holds`（未 HoldRelease 者；drain 且全部子樹終態後必須為空）與 `stale_holds`（子 claim 結案逾 1 小時仍未結算，附 `HoldSettlementRefusalReason`）。子 claim 自己的 job 預留與 settle 照 M4 規則（F-CHD6、F-CHD7、F-BUD6）。

### 8.4 「至少一段時間」3+ 並行（契約：`ParallelWindowView`；Q-A9 (a)；J20；S-39）

> P13 追加：成員可輪替，門檻 1800／300／3 不變。Select 人工等待不橋接；沒有精確起點時，依持久 workflow 的 selector producer／job stage 保守切斷交接間隙，不讀 derived view 或通知重建歷史。

1. **判定**：同 repo 有 ≥3 張 claim 同時存在 active job（launched 且未 terminal 的 build／verify／review；awaiting 不算），持續 ≥ `parallel_window_secs`（1800）；由 `jobs.launched_unix` 與 `job_result_clock.terminal_unix` 推得（F-PAR5）。r2（finding 18）：同一 claim 前一個 job terminal 到下一個 job launched 之間 ≤ `parallel_gap_tolerance_secs`（暫定 300）的空檔（gate 交接、harvest→下一次 launch、reviewer 排隊）仍視為該 claim active；空檔期間 claim 若進入 awaiting（等主 agent）則不算。理由：全域上限 3 時，3 張 claim 每次換 stage 都會出現秒級到分鐘級的空檔，不容忍空檔則「≥3 claim 連續 30 分鐘」在實務上幾乎不可達（F-PAR10）。r4（m5-owner-13）：「張 claim」以不同**根** claim 計，子 claim 的 job 歸到其根 claim，不能以子 claim 湊滿 3 張（F-CHD11）。
2. **認證**：`thala trial parallel-window certify` 另讀時段內所有 job 兩個 checkpoint 的 `isolation_probes` 與 `worktree_digests`，`isolation_violations==0`、無 `Missing`／`Diverged`／`WorktreeChanged` 才 `certified`；報表 `parallel_windows` 列出所有時段（含未通過者）。沒有取證的並行不構成 X4 證明（C-11；F-PAR6）。
3. **投放策略**：cohort 前段每小時提交 1 張；T2 中段 owner 依登記順序集中提交 3～4 張（皆為 cohort 正常 claim，**不用 lane**）；仍未達標才在 T2 末段追加（照常進分母）。`thala status --runtime` 加每 repo 目前並行 claim 數與 job 數（F-PAR8；只讀既有表）。

### 8.5 merge queue、本機 merge 與主 agent 推送（S3；m5-owner-2；契約：`QueueTelemetryView`、`MergeBypassVerdict`；I-MB1）

1. **依序 ship 與自動重建**（沿用 M4：`core_loop.rs:833 admit_merged_queue`、`:2589 prepare_resync_operation`（呼叫端 `:1620`）、`thala-store/src/merge_queue.rs:102 apply_event`、`thala-git/src/operation.rs:888 form_ship_candidate`）：head merged → 下一張重新評估；target 前進且自己的修改不變 → 新 ship candidate、重跑必要 gate、通過即沿用 approval（P4 L2691～L2697）；修改改變 → 重新 final approval。M5 新增 daemon 級 fixture（F-QUE1～F-QUE3），既有單元測試 `core_loop.rs:3685` 保留。
2. **本機 merge**：Thala 只在受管 repo（`/git/repo`）做 CAS merge（`operation.rs:43 execute_merge_with_intent`、`refs.rs:82 update_ref_cas`）；`GitOperationKind` 不新增遠端操作。
3. **主 agent 推送**：主 agent 在 host 端把受管 repo 的 `m5-trial` 原樣推到 GitHub `m5-trial`（不 rebase、不 amend、不 squash、不 force；r2：只推 trial 分支，`m5-inject` 永不推送，證據另推 `m5-evidence`，§5.9）；推送前後執行 `thala report --bypass-audit --target-ref m5-trial`（§7.5）。推送被拒（非 fast-forward）→ 停線交 owner。Thala 自己的交付仍由外部主 agent final approval（L1932～L1934），推送是之後的機械步驟。
4. **觀測**：`QueueTelemetryView` 由 `git_operations`（Resync）、`decisions`（final／derived approval）、`merge_queue` 事件推得（F-QUE4），入報表附錄。

### 8.6 P4 conflict flow（L2699～L2723；C-6、C-7）

衝突：`operation.rs:282 form_ship_candidate_preview_with_conflicts` 產生衝突 hunk 與暫存 ref → `CandidateOrigin::ConflictResolution` → 派 builder 解衝突 → reviewer 只審 conflict-resolution diff（L2705）→ `JudgmentPoint::ConflictResolutionScope` 判斷（`next_step.rs:4541`）→ `derived_approval`（六綁定，`0001_init.sql:276`）。M5 補 daemon 級串接 fixture（F-P4-1、F-P4-2），以 judgment stub 給出 fallback／未 qualified 兩種結果：未 qualified → 主 agent 重新核准，記 `UnqualifiedReapproval`（不計入，F-P4-3）。「自動處理」在 M5 報表標為「未 qualified，規則路徑可用」；X 判定不要求 JEV qualified（N3）。試跑前以 fixture repo 演練一次衝突路徑（scope R-05）。

### 8.7 C7-A／B／C 實跑（S5；D-06）

| 情境 | 觸發 | 期望 | fixture |
|---|---|---|---|
| C7-A clean merge 但 integration fail | daemon 級：fixture repo 中「各自通過、合併後失敗」的 gate；實機：`thala-ctl advance-target --branch m5-inject --introduce-break` 在 approval 前推進一個令整合測試失敗的 commit（只動 `m5-inject`） | integration gate 失敗 → 不 merge、回 builder、claim 重新排隊、review evidence 依失效矩陣保留 | F-C7R1（Linux）、F-C7R4（RC 實機） |
| C7-B approval 後 target 再前進 | `thala-ctl advance-target --repo R --branch m5-inject --commit <sha>`（r2：`--branch` 只接受凍結的 `inject_branch`，`m5-trial`／`main` → `REFUSED`）：host 端以 `docker exec` 在受管 repo 執行 `git update-ref`（CAS，舊值必須等於當下 tip），commit 由 fixture 腳本預先寫入受管 repo object store；只動受管 repo，不動 owner 工作 checkout | Merge CAS 失敗（`ExpectedTargetMismatch`）→ 重建 → 重新 verify → rebind → ship | F-C7R2、F-C7R3（容器）、F-C7R5（RC 實機） |
| C7-C merge strategy parity | 授權允許非預設 strategy 的 claim | merged tree＝tested tree（單元級既有 `operation.rs:1269`） | F-C7R6（RC 實機） |

C7 證據可由注入 claim 觸發（fault_injection lane、target＝`m5-inject`，不進 cohort）；cohort 內自然發生的同情境（`m5-trial` 因其他 cohort merge 而前進）也記錄。`advance-target` 本身是變更型命令，hook 固定標 `declared_purpose=c7_injection`（r2：不收操作者輸入）。r2（finding 3）：注入 commit 只存在於受管 repo 的 `m5-inject`，cohort 失敗不會與注入混淆，也不會被推上 GitHub（F-C7R7）。

---

## 9. 隔離、外連、harness 擴充、包絡與限流（m5-owner-3／-4；RK-3～RK-7）

### 9.1 逐 job 隔離探針與真並行 UID 重驗（S2、X4、m5-owner-4、m5-owner-5；實作期修訂，m5-owner-69；契約：`IsolationProbeRecord`、`IsolationVerdict`；I-ISO、I-UID1；S-06）

1. **CI 層（反例可控）**：F-PAR2（容器、fake harness、3 個並行 job）由 `thala-ctl exec-root m5 uid-probe`（新白名單項，N-3）以每個租約 UID 執行唯讀讀取（`ls`／`stat`／`cat` 其他 attempt 的 HOME、worktree、isolation、attempt object 目錄），全部 `EACCES`。r2（finding 15）：白名單項 argv 恰為 `m5 uid-probe`（`$# -eq 2`），不收 UID、路徑或任何自由參數；容器內子命令 `thala m5 uid-probe` 從 daemon 的 UID 租約表取得當下有效租約、由 daemon 產生 peer 路徑清單，只做唯讀系統呼叫並輸出固定 schema，不能被用作「以 root 讀任意路徑」的原語（F-AUD11）。
2. **每 job 層（真 job 證據）**：`thala-isolation-probe` 在每個 job launch 時**以該 job 的租約 UID、在 agent 程序啟動之前**執行：
   - peer 路徑清單由 daemon 於 launch 前以 root 視角寫入（其他 worktree、其他 job HOME、`/state`、其他 attempt 的 input／object 目錄）；
   - 對每個路徑 `opendir`／`open(O_RDONLY)`／`stat`，記 errno；`ENOENT` 只在該路徑存在於 root 視角清單時才算「被擋」（避免以「看不到」冒充「不可讀」）；
   - **UID 重用殘留**：檢查自己 HOME、worktree、input 中不屬於本 attempt 的檔案（同 UID 前一個 attempt 遺留），`residue_found` 必須 0。有 worktree 時預期名稱固定含 `.git`：有 `checkout_baseline_digest` 則讀該 job runtime 的 `baseline.json`（摘要必須相符），取各路徑第一段；沒有 baseline 則必須有 `launch_commit`，以唯讀 `git ls-tree -r --name-only -z`（`--no-replace-objects`，不讀可改寫的 index）取追蹤路徑第一段。缺 commit、git 無法開啟或 ls-tree 失敗 → 拒絕探針且不寫 probe 列；樹外名稱仍算殘留。不改 worktree 結帳（實作期修訂，見 §4.15a WP8）；
   - r2（finding 14）：**daemon 以 fork＋setuid 直接啟動探針，結果經 stdout pipe 回 daemon**（固定 schema、長度上限 64 KiB、逾時 2 秒），daemon 寫 `isolation_probes(checkpoint=before_agent)`；不寫任何 job 可寫檔案，agent 無從改寫；schema 外內容拒收並記 doctor `ProbeResultRejected`（F-ISO4、F-ISO9）。
   - r2：**agent 程序樹結束後、harvest 交易開始前**，daemon 以同一租約 UID 再跑一次（`checkpoint=agent_exited`），並比對兩次的 `attempts`／`denied`／`leaked`；不一致 → `IsolationVerdict::Diverged`（agent 期間 peer 權限或自身權限被改，F-ISO10）。
3. **codex danger-full-access 的等價論證**：danger-full-access 的意義＝agent 擁有該 UID 能做的一切，因此隔離強度取決於 UID 租約與檔案權限、與 agent 是誰無關。fake 版（`thala-fake-harness` 新模式 `probe_peers`）以與真 codex 相同的 argv 形態（含 `--sandbox danger-full-access`）、相同租約路徑，主動嘗試讀寫 peer、`ptrace`、讀 `/proc/<peer>/environ`、跨 UID signal，4 路同時並含 UID 釋放後重用序列（F-ISO2、F-ISO3）。
4. **四個隔離面各一反例**：worktree、job HOME、input snapshot、`/proc` 他 UID 的 `environ`／`fd`（M4 SP1 已知不可讀）（F-ISO1）。
5. **實機**（實作期修訂，m5-owner-69）：T2 每個真 job 都有兩個 checkpoint 的探針列且 0 違規（F-ISO6；彙整 `docs/m5-exit/uid-recheck.json`）。F-ISO8 涵蓋凍結路由的每個 harness＋model（§10.2，含 reviewer-only sonnet 與驗收登記後的 codex:gpt-6-luna）：至少一次在同一並行時段 active，各自兩個 checkpoint 0 違規、與 fake 一致；逐組合列 job、時段、探針，缺任一 → 定稿 blocker (q)（F-RPT15）。WP18 在 T1 前以 RC 預驗，codex 專項為真 codex 2 路＋其他 harness 1 路；與 F-CDX4、含 codex 的 F-EGR9 全過並登記後才啟用、納入凍結 `Full`。正式逐組合證據仍取自 T2 cohort／coverage job，不在凍結後偷換路由；~~codex 並行重驗移 M6~~ 已取代。第 3 點 fake 同 argv 等價論證只作縱深證據，不能取代真場次。
6. **失敗處置**（實作期修訂，見 §4.15a WP8）：任一 `Leak`／`Residue`／`Missing`／`Diverged` 或隔離準備／探針拒收失敗 → 持久化 `isolation_incidents`（同 job／attempt／phase 保留首次事故），由歷史事故推導 `isolation_suspect`；開放 claim 有未裁決事故 → `BlockedReason::IsolationIncident`、doctor `IsolationLeak`，所在並行視窗失效。容器隔離模式下全域停派（含 local gate job；事故讀取失敗也停派）；一般 UID 池滿只延後、不記事故。owner 透過 `thala exec trial isolation resolve --incident I --resolution retry|withdraw --note N` 裁決；`list` 唯讀列出事故、裁決與清理。retry 在同一 store 交易寫 resolution 並 supersede 尚未啟動的 Ready attempt；已啟動者沿既有收取路徑收尾，完整結果保留，以 `ClaimFacts.isolation_retried_attempts` 讓 Core 推導同 stage 的新 attempt。withdraw 在同一交易按 cancel 語意結案。相同裁決冪等、相反裁決拒絕，已結案 claim 不收 retry。未啟動事故不得用 `fail_unlaunched_job` 或空 runtime id 特例收尾；裁決本身不釋放 UID，root daemon 撤銷憑證、清除程序與可寫路徑後才記 cleanup 並依既有條件釋放，失敗保持租約。T2 等待裁決期間由 daemon 同步 `cause=isolation_incident` 暫停列，已有其他 cause 的 open span 則沿用；無未裁決事故後只結束 isolation cause 的 open span，其他閘門照既有 resume 規則（F-ISO5；§9.6）。`resolve` 的 `retention_secs` 由 CLI 傳 `DaemonConfig.retention_secs`，只供開放 claim 的 withdraw 計算 `retain_until`；理由字面為 `隔離事故 {incident} 撤回：{note}`，由私有 withdraw 交易複製 cancel 的 Reject 與結案，不抽出共用 helper。cleanup 釋放 UID 僅限 Ready、無 `launch_pending`，且非 current 或 claim 已結案；已啟動不由此釋放。`AgentExited` 非 Clean 在標 `processes_cleared` 前記事故（探針失敗為 `probe_rejected` 或 `probe_error` 且不寫 probe 列；已寫列的 Leak／Residue／Missing／Diverged 依判定），寫入失敗則不標清除。resolve 不插入新 attempt 列；既有 `latest_stage_failure` 選出的失敗若為 Sandbox，且該 attempt 屬於 `isolation_retried_attempts`，`stage_failure_recovery` 改走 `Recovery::Retry`，否則沿用該類別既有 recovery（不採「retry 不再產生新 attempt」）。未啟動清理失敗回傳 `UidLeaseHeld` 且不改寫 doctor 檔。包絡與 resume 對 isolation_incident span 的排除見 §9.6 第 4 點 (f)（實作期修訂，見 §4.15a WP8）。
7. **root／Core 邊界**（實作期修訂，見 §4.15a WP8）：`BeforeAgent` 同 attempt 已有 clean 列即沿用；`AgentExited` 探針與 worktree 摘要由 root daemon 在程序樹結束、寫 `processes_cleared` 前完成（實際掛在 `uid_lease::recover_one`）；Core 只讀 store，不遍歷 job HOME。每次 harvest 透過 `harvest_digest_events` 取得新的 BeforeHarvest 摘要，等待同一請求時沿用序號、消費後下一次重新請求；daemon 逐請求重算，失敗持久化，Core 拒收。doctor 由 daemon 每輪從 store 推導 IsolationLeak／WorktreeChangedBeforeHarvest／UnexpectedEgress／ProbeResultRejected，Core 與 CLI 不再讀改寫共用 doctor JSON。未啟動清理失敗的 `UidLeaseHeld` 由 `uid_lease::tick` 每輪回傳、該清理路徑不寫 doctor 檔，主迴圈把回傳條目與上述推導一併整檔寫入；已啟動回收仍可能附加共用 JSON，且該附加不在 tick 回傳值內，隨後整檔覆寫未含同一條目即不再保留（實作期修訂，見 §4.15a WP8）。
8. **不放寬 M4**：探針只做 M4 已允許的系統呼叫；不新增 capability、不改 `/proc` 掛載、不掛 docker socket。

### 9.2 codex 遠端 plugin／第三方 MCP 停用（m5-owner-4；契約：`HarnessConfigFileRecord`；I-CX1；S-31）

1. **現況**：程式內無 codex 設定檔寫入點（grep `plugin`／`mcp` 於 `crates/thala-daemon/src`、`docker/` 無結果）；wp14c 驗收曾在 job HOME 觀察到 `.codex/plugins/cache/`（`docker/tests/wp14c_probe.py:97`）。
2. **SP1（WP10 首步，不合併）**：從映像鎖定的 `@openai/codex 0.162.1` 套件內容與其自帶說明確認 (i) 停用 plugin／marketplace（含官方遠端來源）的設定鍵；(ii) 清空 MCP server 清單的設定；(iii) 指向設定根目錄的環境變數（`env_pointer`）；(iv) 只用不送 prompt 的免費命令驗證。結論寫 `docs/m5-spikes.md`，成為 F-CDX2 的預期值；**本規格不憑記憶寫定鍵名**。確認不到可用鍵時，改以 launch argv 的覆寫參數（由 SP1 確認形式），兩者擇一，皆不得放寬沙箱。r2（finding 24）：SP1 結論表必含「**覆寫是否可被 agent 繞過**」欄——danger-full-access 下 agent 能以自己的 UID 另啟 codex 子程序、改環境變數或寫自己 HOME 下的設定；若停用手段沒有強制力（agent 可繞過），codex 外連驗收以 host 端連線紀錄（§9.3）為主證據，設定層停用只算縱深防禦。
3. **寫入**：codex 出貨表 `config_files`（`deployments: [container]`）；launch 前由 daemon 以 root 寫入 root 擁有、0444 的檔案，置於租約 UID 無法替換的 root 擁有目錄，並以 `env_pointer` 讓 codex 讀取（agent 在 danger-full-access 下可改自己 UID 的檔，root 擁有才 fail-closed）。寫入失敗 → launch 拒絕、doctor `HarnessConfigWriteFailed`（F-CDX6）。不供應 host 的 codex 設定（m4 §8.3 不變）；Local 部署不寫（F-CDX7）；容器 argv 仍為 danger-full-access，cap-drop／no-new-privileges 不變（F-CDX3）。
4. **派工閘**（實作期修訂，m5-owner-69）（S-32、I-CX2；Q-D14）：容器 codex 出貨表預設 `dispatch_enabled=false`（WP10-5）；WP18 以 RC 實跑 F-CDX4、codex 並行 UID 重驗（F-ISO8）與含 codex 的 F-EGR9，全部通過並經編排者登記後，才經 WP10 的容器設定啟用路徑翻 true，凍結 `Full` 才納入 codex:gpt-6-luna。未通過不入凍結路由，維持停派、退回原路由並回報 owner，不算偷開（F-CDX5）。~~驗收延至 M6、不影響 M5 試跑~~ 已由 m5-owner-69 取代；host 開發可多派 codex 不構成容器派工授權。
5. **出關**（實作期修訂，m5-owner-69）：~~r3（m5-owner-5）將 codex 實機驗收移 M6~~ 已取代；F-CDX4 移回 M5，WP18 交付 codex 並行 UID 與含 codex 的 F-EGR9，三項全過並登記才可啟用。若未過，codex 不進凍結 roster、退回原路由並回報 owner；報告按實際凍結 roster 判 F-ISO8／F-EGR9，不能把 codex 設定或 fake 證據當真驗收。m5-owner-4 的 job HOME 停用遠端 plugin／第三方 MCP 與無第三方外連條件完全保留。r2 的 `CodexExitWaiver`、舊豁免 blocker (q) 與 F-WVR1 不恢復。

### 9.3 外連驗收（m5-owner-4「驗收 job 期間無第三方連線」；r3：m5-owner-5 限定為試跑 harness；實作期修訂，m5-owner-69：含驗收登記後的 codex；契約：`EgressHostEventRecord`、`EgressSampleRecord`、`EgressVerdict`；I-EGR；S-07；r2：finding 12、Q-E6）

1. **host 端紀錄（必要證據，r2）**：owner 在 host 以 sudo 執行 `thala-ctl m5 egress-capture start`（`thala-ctl.d/egress-capture.sh`，新檔），在容器 network namespace 的對外介面（bridge／veth，SP5 決定）收集：(a) conntrack 事件（`NEW`／`DESTROY`，TCP 與 UDP 全部，涵蓋短連線、QUIC 的 UDP 443、DNS）；(b) TLS ClientHello 的 SNI；(c) 經 dockerd 往上游的 DNS 查詢名。只寫五元組、SNI、查詢名與時間（`EgressHostEventRecord`），不存 payload，輸出 `$THALA_HOST_ROOT/audit/egress/<session>.jsonl`；與 job 無關、容器內任何 UID 無法影響。工具（`conntrack -E`、`tcpdump` 擷取 ClientHello 與 DNS 的過濾式，或同等）、WSL2 核心是否載入 `nf_conntrack`、以及權限需求由 **SP5**（WP8 首步，只在 host 觀察、不改容器）確認並寫 `docs/m5-spikes.md`。**不給容器任何 capability**（M4 政策不變）。
2. **判定**（實作期修訂，見 §4.15a WP8）（`egress_verdict`）：以 job 的租約 UID 時窗（launch→terminal）與容器端位址把 host 事件對到 job；**以 SNI／DNS 名比對主機名白名單**（`DaemonConfig.egress_allowlist`：codex＝OpenAI API 端點、claude＝Anthropic API 端點、pi＝依 profile 為 Anthropic 或 Vertex 端點、copilot＝依 SP3（owner 裁決 R66，2026-11-17：另含 copilot CLI 自身的遙測主機 `telemetry.individual.githubcopilot.com`；主機名只在 host 設定 `egress-allowlist.json`，repo 不內建）、forge UID＝`api.github.com`）；沒有 SNI 的連線（含 QUIC 抓不到 SNI 者）以 launch 時解析的 IP 集合比對並標註「僅 IP」。任一白名單外 → `Violation`、doctor `UnexpectedEgress`、job 標 `egress_suspect`（實作期修訂（owner R84，2026-11-18；§4.15a P8a 第 7 點）：模型外連的 `UnexpectedEgress` 不帶 `error:`，`doctor --strict` 不拒絕；docker API 目標與代理繞過仍為 `error:`）；該 job 時窗內沒有 host 紀錄 → `NoHostEvidence`，**不得當 `Clean`**。樣本協定與事件相容、local_addr＝container_addr、remote_addr 相等、樣本在該 job 時窗內且距事件 ≤2000 ms，且 owner 唯一時才唯一歸因；缺 local_addr／無 owner／歧義／無匹配樣本（含短連線）皆保守記到時窗內所有 active job。conntrack 無名列依同五元組關聯 SNI／DNS 名稱（名稱最多晚 60 秒、~~既有名稱不限制回溯時間~~），多名稱逐一保留、全部必須放行。
   **實作期修訂（M5 出關整合修正包 P6，2026-11-17；見 §4.15a）**：
   - **owner 判定（F3b）**：先掃完全部匹配樣本再決定，不再因第一筆沒有 owner 的樣本就判為無主。同一條連線上，job 自身租約 UID 的樣本優先於 root（uid 0）持有的已關閉連線樣本（`TIME_WAIT`、`FIN_WAIT1`、`FIN_WAIT2`、`CLOSING`、`LAST_ACK`、`CLOSE`）——這些是同一條連線 close 之後由核心持有的 socket，不構成另一個持有者。服務 UID（23010～23014：discovery、forge、release-probe、judgment、judgment-proxy）的樣本是「不是 job」的明確 owner：事件不記到任何 job，改由容器層判定（第 7 點）；provider 名稱的事件除外（第 6 點）。仍視為無明確 owner 的情形：缺 local_addr 的舊樣本、多個 job、job 與服務 UID 並存、root 仍在使用的 socket（非已關閉狀態）、無匹配樣本。
   - **無明確 owner 的事件（owner 裁決 R64，2026-11-17）**：仍記到時窗內所有 active job，但改對照「各 harness 白名單的聯集」判定，不再用個別 job 的白名單。聯集＝store 全部 `egress_resolutions` 的主機名（無名列用解析 IP）∪ forge 的 `api.github.com`；provider（JEV）主機不在其中，仍須對到代理事件（第 6 點）。聯集外的第三方仍記成每個 active job（含 gate）的 Violation（寧誤報）。由 job 持有的事件仍依該 job 自己的白名單判定，job 自身 UID 連到其他 harness 的 provider 仍是 Violation。代價：job 未被取樣到的短連線若連到其他 harness 的白名單主機或 `api.github.com`，抓不到。聯集只取 store 紀錄、不讀設定檔，因此正式入口、evidence-draft、finalize 與離線重放得到同一結果；限制是從未 launch 過 job 的 harness，其白名單不在聯集內。
   - **名稱關聯的回溯上限（F5）**：先取無名列前後 60 秒內的名稱；都沒有時，TCP 只取最近一個較早的名稱（保留未見 NEW 的 DESTROY），UDP 不再回溯（v4 實測：DNS 的 UDP 來源埠數天後重用，把 11-14 的 `platform.claude.com` 接到新的查詢上）。
3. **容器內取樣器（歸因輔助）**（實作期修訂，見 §4.15a WP8）：daemon 內任務（`egress_sampling=true`）每 2 秒讀 `/proc/net/{tcp,tcp6,udp,udp6}`，含 `TIME_WAIT` 等狀態；樣本保留 uid 與容器端 local_addr；uid 欄可對到 active 租約 UID 者寫 `egress_samples.job`，uid 為 0（`TIME_WAIT` 等）者 `job=NULL` 以時窗歸到容器層；用途是把 host 事件對到 job、交叉檢查，不再是唯一必要證據。取樣器未運作 → `NoSamples`（不是 `Clean`）（F-EGR3、F-EGR7）。
4. **驗收場次**：F-EGR1（fake 連白名單外 → 被抓到，驗取樣器有效）；F-EGR8（fake 發一個 <100 ms 的短連線與一個 UDP 443 封包 → 取樣器可能漏、host 紀錄必抓到，驗 host 層有效）；F-EGR6（T2 全部真 job 的 host 紀錄 `Clean`）；F-EGR5（T2 取樣與 host 紀錄一致）；r3：**F-EGR9（M5 出關條件）**——凍結路由實際使用的每個 harness＋model 至少一個真 job 的 host 紀錄 `Clean`（SNI／DNS 名全在該 harness 白名單：claude＝Anthropic、pi＝依 profile 為 Anthropic 或 Vertex、copilot＝依 SP3），逐組合列於 `docs/m5-exit/egress/summary.json`；缺組合或任一 `Violation`／`NoHostEvidence` → 定稿 blocker (q)（**實作期修訂（owner R84，2026-11-18）**：F-EGR6／F-EGR9 只要求 host 證據完整、相符且不擋定稿；模型外連的 `Violation` 只記錄、揭露，不再是 (q)(t) 的 blocker，含 docker API 目標者除外，見 §7.2、§4.15a P8a）。~~F-CDX4（真 codex 最小 job）依 m5-owner-5 移 M6~~ 已由 m5-owner-69 取代：WP18 以 RC 取得 F-CDX4、codex 並行 UID 重驗及含 codex 的 F-EGR9，全部通過並登記才啟用；F-EGR9 逐組合含 codex（OpenAI API 端點白名單）與 reviewer-only sonnet，缺任一仍阻擋（實作期修訂，m5-owner-69）。
5. **誠實限制**：host 紀錄需 owner 在 host 執行 sudo；是驗收證據，不是封鎖（實作期修訂（owner R84，2026-11-18）：thala 用 docker 只為易於部署，不隔離模型外連，模型外連只記錄、揭露）。長遠的 host 層 egress allowlist（以 nftables 對容器出口做主機名或 IP 白名單）列 M6（§15）。
6. **daemon 主體的外連**（r4，m5-owner-14；r5 改，m5-owner-22）：JEV 流量經容器內代理（§10.6）出去，host 端看到的是代理（UID 23014）的上游 socket，因此以代理事件歸因：host 事件的 SNI／DNS 名是 `JEV_ENDPOINT_HOST`，且 `container_addr` 等於某筆放行的 `judgment_proxy_events.upstream_local_addr`（時間落在該事件 `[opened−500ms, closed+500ms]`）→ 歸 daemon、合法，**不記到同時段的 job 上**（`egress_verdict` 先排除這些事件，F-EGR10）；呼叫紀錄經 `proxy_event` 再對到代理事件，形成「呼叫 → 代理事件 → host 事件」的鏈。SNI 是 provider 端點卻對不到任何放行的代理事件 → job 時窗內記到所有 active job（`Violation`，涵蓋 job 冒用端點），時窗外記 `JudgmentProxyBypass`（涵蓋 judgment UID 繞過代理與 daemon 未記錄的連線，F-EGR11、F-JPX3）。容器內取樣器 uid 欄為 23013 且遠端非 loopback 者 → `JudgmentProxyBypass`；uid 為 23014 者寫 `job=NULL`（容器層）作交叉。
   **實作期修訂（M5 出關整合修正包 P6 F4，2026-11-17）**：v4 的 32 個 bypass 位址正是代理自己解析 `api.typesafe.ai` 的 32 個 DNS 來源埠，不是繞過。(a) 代理的 DNS 走另一個 UDP socket，永遠對不到 `upstream_local_addr`：無 SNI、遠端埠 53、查詢名等於放行代理事件的目標主機、時間落在 `[opened−500ms, closed+500ms]` → 歸代理；代理 UID 對遠端埠 53 的取樣落在放行代理事件 ±2000ms 內（取樣時間取整秒，實測最早比代理事件開始早 987ms）也歸代理，不是容器層 UnexpectedEgress。(b) 無名列（逾時、未送出 ClientHello 的上游連線只留下 conntrack 列）的 `container_addr` 等於放行代理事件的 `upstream_local_addr` 且在時段內 → 歸代理；帶非 provider 名稱的列不因位址相符而豁免，仍依名稱判定。(c) gate 判定同樣排除 (a)(b) 與已對到代理事件的 provider 事件（原實作遺漏）。provider 名稱的事件即使取樣顯示由服務 UID 持有，仍須對到放行代理事件，否則照本點記到所有 active job（job 時窗外記 `JudgmentProxyBypass`）。
7. **容器層判定**（r4；r5：歸因改為代理事件）：`container_egress_verdict` 涵蓋試跑全期（不只 job 時窗）：daemon 白名單＝`JEV_ENDPOINT_HOST` ∪ forge 的 `api.github.com`（實作期修訂，owner 裁決 R65，2026-11-17：再併入第 2 點的各 harness 白名單聯集，涵蓋 discovery 每 `discovery_interval_secs` 執行的 `claude auth status` 等 provider 連線，無名列以解析 IP 聯集比對；併入第 9 點的 docker 探針；取樣確認由服務 UID 持有的事件即使落在 job 時窗內也在容器層判定，不留無人判定的缺口；provider 主機不因聯集放行）；對得上放行代理事件的 provider 事件與 forge 事件合法；不在任何 job 時窗、也不在 daemon 白名單的事件 → `Violation{job: None}`（F-EGR12）；整段無 host 紀錄 → `NoHostEvidence`。T2 全期 `container_egress_verdict` 全 `Clean` 是 F-EGR13 的出關證據，併入定稿 blocker (t)（**實作期修訂（owner R84，2026-11-18）**：容器層不含 docker API 目標的 `Violation` 只揭露；含 docker API 目標的 `Violation`、`JudgmentProxyBypass` 與 `NoHostEvidence` 仍阻擋 (t)）；逐筆寫 `docs/m5-exit/egress/summary.json` 的 daemon 區。

8. **正式判定入口**（實作期修訂，見 §4.15a WP8）：host `thala-ctl m5 egress-verdict --session ID` 讀 host JSONL，經 stdin `{session, events}` 交給容器 `thala exec trial egress-verdict`。CLI 在同一唯讀 DB snapshot 讀 launch 解析、樣本與 proxy 事件，呼叫 job／container 判定，再用 store 批次持久化 `egress_verdicts`；同 session／job 判定未變不重寫，job suspect 由歷史推導、不因後來 Clean 清除。缺／空／壞 stdin 或 DB 讀失敗 → 非 0 且不寫 Clean；合法 JSON 的空 events 會記 NoHostEvidence。launch 缺解析或可信時窗也記 NoHostEvidence。T2 由編排者定期及報表前執行，WP6 只讀持久結果；daemon tick 只取樣，不讀 host audit、無新增掛載。local gate launch 寫空 hosts／ips 解析列（harness 以 Codex 佔位），可信時窗內有歸因外連即 Violation、無則 Clean；這是 gate 專用規則，不套用一般 agent 的無 host 證據即 Clean。
   **實作期修訂（M5 出關整合修正包 P6，2026-11-17）**：(a) gate：由 gate 持有的外連仍是 Violation；無明確 owner 的事件依第 2 點的各 harness 白名單聯集判定（R64）；JEV 代理流量（第 6 點 (a)(b)）、daemon launch DNS（第 9 點）與 docker 探針不記到 gate。(b) **時窗對齊（F9）**：有生效中的凍結時，正式入口的容器時窗改為 finalize (t) 的 `[installed, end]`（end＝凍結範圍內試跑 job 視窗終點與凍結 repo 最後結案的較大者；與 evidence-draft、finalize 共用 `finalize::trial_egress_window`），job 也只判凍結範圍內的試跑 job（`finalize::trial_jobs`）；凍結前的事件不得以執行當下的 `recorded_unix` 寫成凍結期間的容器層判定（否則 (t) 永久擋住）。沒有凍結時維持 `(0, now)` 與全部 job。(c) 三個判定呼叫點（本入口、evidence-draft、finalize）的 provider 與 daemon 主機集合只定義一份（`trial_sampler::egress_provider_hosts`、`egress_daemon_hosts`）。
   **實作期修訂（M5 出關整合修正包 P8a，owner R84，2026-11-18）**：輸出另含 `disclosed`（只記錄、揭露的模型外連）與 `blocking`（docker API 等 host 保護違規、`JudgmentProxyBypass`、證據缺漏、無法以可揭露 `Violation` 解釋的歷史 suspect），分類規則與定稿鎖 (t) 相同。退出碼不變：任何非 Clean（含只需揭露者）仍為 3，`thala-ctl m5 egress-verdict`、彩排與既有測試依此判讀；錯誤訊息區分「只有揭露的模型外連」與「含擋出關項目」。是否擋出關以定稿鎖 (t) 為準。正式用法（編排者裁決）：本入口、evidence-draft 與 finalize 都在試跑結束、daemon 安靜之後才判定，試跑中途執行只供觀察。
9. **daemon DNS 與 conntrack 生命週期**（實作期修訂，見 §4.15a WP8）：無 SNI 的 DNS 事件，若 qname 等於任一 `egress_resolutions.hosts` 且距 `recorded_unix` ≤5 秒 → 歸 daemon、不記到 job、不算 Violation；不豁免同主機的 TLS 外連。只有此類 DNS 的 session 可有容器證據，job 仍需自己的 host 證據。live capture 已見同 `(proto, container_addr, remote_addr)` NEW 時，不再輸出其 DESTROY（避免 TIME_WAIT 清理延後造成假外連／代理繞過）；未見 NEW 的 DESTROY 保留為首次可見證據。capture 目前只支援 IPv4，目標可見 IPv6 或無法確認位址時拒絕部分證據；執行中出現 IPv6 也留下失效標記，host 判定以空 events 交付 NoHostEvidence（§14.6 WP8-01）。
   **實作期修訂（M5 出關整合修正包 P6 F1，2026-11-17）**：daemon 的 docker API 探針（M4 D-12、F-IMG10，每 `docker_probe_secs`）是漏掉的豁免，依事件本身辨識並歸 daemon：無 SNI、遠端埠 53、查詢名 `host.docker.internal` 的 DNS；或無名的 TCP、遠端埠 2375／2376、遠端是容器所在私有網段的閘道（容器 IPv4 以 /12～/30 遮罩後的網路位址加 1，兩者皆為 RFC1918）。不讀判定當下的路由表，換 docker 網段重放也成立；job 的租約 UID 持有該 socket 時不豁免（job 連 docker API 仍由 D-12 與本節判定）。探針事件不記到 job、也不算 job 的 host 證據；容器層視為 daemon 白名單內。
   **實作期修訂（M5 出關整合修正包 P8a，owner R83，2026-11-18；取代上段「依事件本身辨識」）**：只有形狀相符不足以證明流量來自 daemon（sol 審查 F1：job 或 gate 對閘道 2375 的短連線在兩秒取樣間隔內結束，沒有 job 樣本即被豁免），改為需要探針自己留下的正面證據。(a) **寫入**：探針每次對 TCP 目標發出連線之前，先以路由選定的來源 IP、埠 0 bind，`getsockname` 取得本地 `IP:port`（與連線結果無關，被拒或逾時也有），寫一筆 `egress_samples`：`job_id`／`attempt` NULL、`uid`＝daemon 自身的有效 UID、`local_addr`＝本地 `IP:port`、`remote_addr`＝目標、`proto`＝tcp（IPv6 為 tcp6）、`socket_state`＝`docker-probe`、`observed_unix_ms`＝發出連線前一刻；啟動 `getent` 解析 `host.docker.internal` 之前寫一筆時窗樣本：`socket_state`＝`docker-probe-dns`、`proto`＝udp、`remote_addr`＝`host.docker.internal:53`、`local_addr` NULL、`observed_unix_ms`＝開始解析的時間。`socket_state` 沒有 CHECK 約束、`proto` 的 CHECK 本就含 udp，不改 schema。定期探針（編排者裁決）由探針執行緒以自己的 store 連線同步寫入，樣本寫進 store 之後才送出 SYN、啟動 `getent`，寫不進去就不送、該輪回錯；寫 TCP 樣本超過 1000 ms 不送 SYN，記錄 DNS 樣本後已逾本輪期限不啟動 `getent`；只有 preflight（store 尚未開啟）的樣本先放進行程內緩衝，由第一輪 `container::probe_tick` 以主連線補寫。(b) **判定**：無名的 TCP、遠端埠 2375／2376，且有探針 TCP 樣本的本地位址等於事件的 `container_addr`、遠端相同，事件落在 `[樣本時間, 樣本時間 + 1000 ms + 500 ms]` 內才豁免（實作期修訂，sol 審查 F1）：樣本時間取在 bind 之後、寫樣本之前，SYN 在其後 1000 ms（送出上限）內送出，conntrack NEW 在 SYN 時記錄，host 擷取與容器共用同一個核心時鐘，不往前延伸；尾端容差 500 ms 與代理事件的容差相同。探針 socket 在樣本時間後 3000 ms 內一直握住該本地埠（明確埠 bind、不設 `SO_REUSEADDR`／`SO_REUSEPORT`），時窗內同一個來源 `IP:port` 只可能是探針本身；時窗外重用同五元組的連線不豁免。無 SNI、遠端埠 53、查詢名 `host.docker.internal` 的 DNS 拿不到本地埠，只對時窗 `[開始解析 − 2000 ms, 開始解析 + 3000 ms（探針期限）+ 2000 ms]`；getent 一定在探針期限內啟動與結束（記錄後已逾期就不啟動）。DNS 的目的埠是 53，不是 host 保護類目標，豁免與否只影響揭露。對不上就不豁免，回到 Unowned／job 歸屬判定；不再以 `/12～/30` 推算閘道，探針連到 `getent` 解析出的位址時對到樣本也豁免。job 的租約 UID 持有該 socket 時照舊不豁免。(c) **讀取端**：探針樣本不參與 job 歸屬（不放進歸屬用的樣本索引）、`NoSamples` 判定、容器層 UID 判定與 J13 第 12 項（取樣器存活）。

### 9.4 pi＋Google Vertex（gemini-4-argon）（m5-owner-3；契約：`ApiEndpointKind::GoogleVertex`、`provider_env`、`pi_provider_flag`、`api_profile_for_model`；I-AG1、I-AG2；S-33）

1. **SP2（WP9 首步）**：從映像鎖定的 pi 1.3.0 套件（`npm ci` 後的 `node_modules`，離線可讀；`docker/harness/package-lock.json:437` 已含 `@google/genai`）確認：`--provider` 值、模型 id `gemini-4-argon` 的寫法、金鑰的環境變數名、project／location 設定方式、認證形式（API key 或服務帳號 JSON）。結論寫 `docs/m5-spikes.md`，成為 F-VTX1、F-VTX5 的預期值；確認前 WP9 不得合併行為變更。
2. **設定**：容器預設 `api_profiles` 兩列：`anthropic`（既有，`claude-haiku-5-5`，`pi/key`）與 `google-vertex`（`endpoint: google_vertex`、`models: ["gemini-4-argon"]`、`key_file: "pi/vertex-key"`、`provider_env` 由 owner 填 project／location，鍵名限 `provider_env_allowed`）。兩 profile 的 models 不得重疊（F-VTX7）。
3. **出貨表**：`pi.json` 的 `launch_argv` 改為含 `"--provider","{provider}"`；`{provider}` 只對 pi 合法；解析不到 → launch 拒絕 `config_invalid`，不 fallback（F-VTX2）。
4. **憑證**：`cred_grant.rs:190 grant_files` 對 pi 只授予**選定 profile** 的 `key_file`（修 `:196`～`:202` 授予全部 profile 的現況；F-VTX3）；`thala-ctl sync-creds --harness pi-vertex` 單檔交付；key 不進 argv、log、`daemon.json`。r2（finding 16；Q-E7）：Vertex 必須用**專屬服務帳號**（只授 `roles/aiplatform.user`、只綁試跑用 project，不得是 owner 的使用者 ADC 或具 owner／editor 角色的帳號）；`sync-creds` 做不連網的形狀檢查——服務帳號 JSON 必須 `type=service_account`，拒絕 `authorized_user`（使用者 ADC）與空檔；若 SP2 確認 pi 只收 API key，則拒絕非 API key 形狀者（F-VTX10）；角色範圍無法離線驗證，以 owner 的 `CredentialScope` 簽註取證（F-CRD1）。
5. **wrapper**（`docker/harness/pi-wrapper.sh`）：依 `THALA_PI_ENDPOINT` 選分支，把 key 設成 SP2 確認的程序環境變數；若 SP2 確認只接受服務帳號 JSON，則 key 檔為 JSON、以 SP2 確認的路徑變數指向 job HOME 內 0600 檔（F-VTX5）。
6. **discovery**：不再只取 `api_profiles.first()`（`discovery.rs:515`）；pi 的 `available_models` 為所有 key 檔存在之 profile 的 models 聯集，逐 profile 列細節，不連網（F-VTX6）。
7. **budget**：兩 profile 各自 `api_budget_provider(profile)`（已存在）；預留落在選定 profile（F-VTX4）；Vertex 換算單價寫進價格表，API budget 上限由 owner 給（Q-A12 剩餘部分）。
8. **C5 身分**：pi 的實際 model 取既有 identity pointer；Vertex 回應以不同字串表示 model 時以 `model_aliases` 對應；對不上依 M3「unobservable identity 不是 silent success」處理。
9. **回歸**：既有 Anthropic 路徑行為不變（F-VTX9）；實機 F-VTX8 需 owner 的 Vertex 憑證與配額（Q-D6）。

### 9.5 copilot harness（mai-code-1.1-flash）（m5-owner-3、3a；契約：`HarnessKind::Copilot`、`copilot.json`、`agents/copilot.rs`；I-CP1～I-CP3；S-34、S-35）

1. **SP3（WP11 首步）**：只用 `--version`／`--help` 類免費命令確認非互動旗標、discovery 命令、停用訊息原文、prompt 傳遞方式、model 可觀測位置、憑證檔形式、鎖版；owner 啟用前不得送付費 prompt。鎖版由原參考 1.0.59 改為 owner 已驗 `mai-code-1.1-flash` 的 **1.0.92**（m5-owner-35；實作期修訂，見 §4.15a WP11）。
2. **出貨表**（`crates/thala-daemon/harness/copilot.json`）：`harness: "copilot"`、`subscription: "copilot"`、`executable_env: "THALA_COPILOT_BIN"`；`commands` 只含免費 `--version`（F-COP1）；`models: ["mai-code-1.1-flash"]`；`markers` 含 429／rate limit → `rate_limited`、「disabled by the owner」「blocked: non-interactive」「not authenticated」→ `auth_required`；`credential_files: ["copilot/token"]`。r7b（m5-owner-32）：`launch_argv` 必須以 `-p {prompt}` 開頭，`{prompt}` 恰出現一次，值為檔案路徑；root 開啟 `prompt.md` 後經 stdin 交 wrapper，wrapper 不讀該佔位路徑，只在最後 exec 真 CLI 時以 `-p` 傳本文，本文不得進 launch／log／ops（I-CP2、F-COP3；實作期修訂，見 §4.15a WP11）。旗標含 `--allow-all-tools`、`--no-ask-user`、`--no-auto-update`、`--output-format json`、`--no-custom-instructions`、`--disable-builtin-mcps`、`--secret-env-vars COPILOT_GITHUB_TOKEN`、`--model {model}`，不加 `--deny-tool`。出貨表的 `identity_pointer: null`、`dispatch_enabled: false`，直到 owner 啟用非互動、具可觀測 identity 且 F-COP8 通過才可啟用（I-CP1、I-CP3）。
3. **adapter 與收取**：`agents/copilot.rs` 提供 discovery、launch argv、harvest 解析；`HarnessKind::Copilot` 的 exhaustive match 補齊 N-9 列出的 13 檔與 fake harness（F-COP7）。回答 identity 預期位置為 `assistant.message:/data/model`；`session.start` 只作宣告，不是實際回答。有設定 `identity_pointer` 時只採該指標，不適用或缺值不得 fallback；缺回答模型或多筆回答模型衝突 → observed identity 為 None、`OutputUnparseable`；launch 所選模型讀不到或不符 → `OptionIgnored`。stdout 非 JSON 行的第一個非 ASCII 空白字元若為 `{` 或 `[`，視為損壞協定，整次清除 observed identity 並加 `OutputUnparseable`；其他純文字診斷仍解析 markers（實作期修訂，見 §4.15a WP11）。
4. **停用是一等狀態**：discovery 的 stdout／stderr 含停用訊息（不分大小寫）→ `unavailable_reason=OwnerDisabled`、available_models 為空；不是 unknown 或 job 失敗。daemon eligibility 與 domain 的選模、launch recheck 均須拒絕，即使 `dispatch_enabled=true` 亦然。`harness_owner_disabled` 讀最新 AgentCapability snapshot；選模 candidates、eligible 與 `next_available_model` fallback 略過該 harness 的全部 model，不記 `excluded`／`skipped`（F-COP2；實作期修訂，見 §4.15a WP11）。J13 判定見 §1.7 第 4 點。
5. **image 與 wrapper**：`docker/harness/package.json`、lockfile、`docker/versions.env` 與 Dockerfile ARG 同步鎖 `@github/copilot` 與直接依賴 `@github/copilot-linux-x64` 為 **1.0.92**，固定 integrity，以支援 Node 22 的 `npm ci --omit=optional`。`docker/harness/copilot-wrapper.sh` 安裝為 `/opt/harness/bin/copilot`，憑證只從 job HOME 的一般非 symlink 非空 `copilot/token` 讀入 `COPILOT_GITHUB_TOKEN`，不寫 argv／log；`COPILOT_HOME` 留在 job HOME、`GH_CONFIG_DIR` 每次建空目錄。每次執行（含免費版本命令）均以 `COPILOT_AUTO_UPDATE=false`＋`--no-auto-update` 停用自動更新；`--version` 不需憑證或 prompt。wrapper 保留 stdin 本文尾端換行，拒絕空本文與長度 ≥131072 bytes。`generate-default-config.py` 載入五張表（codex、claude、agy、pi、copilot），copilot 維持停派；build、版本紀錄與 CI wrapper 接線見 §13.5，F-COP6 與 UID prompt fixture 進 CI root-mode（實作期修訂，見 §4.15a WP11）。
6. **quota 與成本**：按 premium request 計（`PriceRecord.per_request_micros`、包絡 `Requests`）；用量多半不可觀測 → 以預留上限估價。**429 後卡住**：沿用 wrapper timeout 收斂，job 分類仍為 `Timeout`；只限 copilot 的 Timeout＋`RateLimited` marker 於 harvest 寫與 RateLimited 同義的訂閱冷卻，取解析到的 retry-after，缺值預設 3600 秒。F-COP4 的 `rate_limited` 指 discovery／availability 投影，須驗證 harvest 後冷卻有效且下一輪不派該 copilot job（實作期修訂，見 §4.15a WP11）。
7. **憑證**（r7b，m5-owner-34）：沿用 owner 既有 copilot 登入，不要求另開 fine-grained PAT；原 r2（finding 16；Q-E7）的前綴形狀與「不得與日常身分共用」要求已作廢。`thala-ctl sync-creds --harness copilot` 只複製 `copilot/token`；來源由 owner 決定（Q-D6），不從 gh 設定匯出。離線只驗可讀的一般非 symlink 檔且非空，不驗 token 類別或範圍（F-COP9）；只授予 copilot job（F-COP6），0600 與跨 job 隔離不變。「可非互動呼叫」由 F-COP8 實機驗，preflight 的 `CredentialScope` 對 copilot 依 m5-owner-34 處理（實作期修訂，見 §4.15a WP11）。
8. **T1 前置**（m5-owner-3a）：F-COP8（真 copilot **1.0.92**＋mai-code-1.1-flash 最小 job：observed＝selected、marker 正確、egress 在白名單）通過後，凍結才能用 `route_version=Full`；未啟用時 T1 不得起算，除非 owner 依 Q-D13 豁免（改用 `NoCopilot`，試跑中不得切換；實作期修訂，見 §4.15a WP11）。

### 9.6 試跑額度包絡（契約：`TrialEnvelopeRecord`、`EnvelopeCondition`、`EnvelopeUsageView`、`SuspensionCauseKind`、`envelope_observations`、`suspension_spans`；I-ENV；J16、J18；S-04；r2：finding 19）

> P13 追加修訂（R99 編排者措辭更正，原紀錄及原條文保留）：Requests 按 frozen job 數計，不因 token Unobservable 拒絕；Claude 用持久 quota_pct×100 bp，pi 用歷史 API token reserve 並驗 profile／單位。缺失／零值／溢位仍拒絕，原 usage 不回填，保留高水位。此口徑不改 R85 報表成本估算；無 span 的 validation gate 仍須正規 resume 同交易覆核，generic reopen 不得略過。

1. **為什麼**：R1／R3 規定卡住與逾時都進分母、不得排除；額度中途耗盡會把樣本變成失敗且不可重來。開跑前要證明額度足夠，開跑後要有止血規則。
2. **包絡內容**（寫入凍結；數值為 Q-A12 剩餘部分，暫定待 owner 填）：

   | harness／模型 | 單位 | 暫定上限 | 用量來源（r2：試跑自身） | 帳號層級硬停止訊號 |
   |---|---|---|---|---|
   | claude（haiku 與 owner 同意的 reviewer 模型） | 週額度 basis points | ≤6000（週額度 60%，scope Q-A12 預設） | 凍結後試跑 job 的 `job_usage` 累計，依包絡換算：與 pi 同法逐 job 算千 token，兩臂按模型合計後除以凍結的 `claude_kilo_tokens_per_basis_point[模型]` 向上取整（實作期修訂，見 §4.15a WP4） | harvest 解析的 `rate_limit_event`（`harvest.rs:2048`）回報耗盡 |
   | pi／anthropic profile | kilo_tokens | ≤36,000（月 budget 72,000 的 50%） | 試跑 job 的 `job_usage` 累計 | `pi_dispatchable_remaining`（`budget.rs:431`）為 0 |
   | pi／google-vertex profile（gemini-4-argon） | kilo_tokens | **owner 填，無預設** | 試跑 job 的 `job_usage` 累計 | per-profile API budget 為 0 或 Vertex 回報配額耗盡 |
   | copilot（mai-code-1.1-flash） | requests | **owner 填**；`NoCopilot` 路由為 0 | 試跑 job 數（每 job 以預留上限計 request；凍結安裝後建立的 copilot job，含已派出未收取者；實作期修訂，見 §4.15a WP4） | copilot 回報額度耗盡 marker（m5-owner-39：單獨不觸發整體暫停，見第 4 點） |
   | 每張 claim job 數上限 | 次數 | 24 | `jobs` | — |

3. **可行性閘**（J13 `QuotaSnapshot`；2026-11-08 Paul 裁決）：總需求公式維持 `(8＋備援 4) × jobs_per_item_p90 × tokens_per_job_p90 × 2（含對照臂）× 1.3`，`*_p90` 取 M4 模型等級統計（`$HOME/prj_pri/thala-model-eval/v1`，唯讀）與 WP14c 實跑紀錄。逐列以 `ceil(總需求 × share_basis_points ÷ 10000)` 計需求；未帶 `share_basis_points` 的舊凍結列視為 10000。若 host 提供 `tokens_per_job_p90_by_route`（`harness:model` → 正整數），該列有明確 `model` 時優先取該值，否則回退全域 `tokens_per_job_p90`；無效值視為缺漏，preflight 訊息須列出無效鍵。凍結路由適用列的份量總和低於 10000 → `FAIL envelope` 並寫明缺少 bp。KiloTokens、Requests、Claude 週額度列均以各自縮放後需求比較上限；Claude 週額度列再以估計千 token ÷ 凍結換算基準（向上取整）比對。任一列不足 → `FAIL envelope`，訊息逐列列出 route、份量、需求與上限，不得開跑（F-PRE3）。全域與 route p90 缺漏、route 欄位不合法且無有效回退值、換算基準缺漏或為 0、包絡參數不合法（§5.1 第 3 點 (n)）也是 `FAIL envelope`（實作期修訂，見 §4.15a WP4）。
4. **預警與暫停**：daemon 每 5 分鐘取一次 `EnvelopeUsageView` 寫 `envelope_observations`（F-ENV5）。r2（finding 19）：`trial_used_basis_points` 只計**試跑自身**（凍結後的 cohort、lane、對照臂 job）的 `job_usage`，帳號層級 `rate_limit_event` 混有主 agent 與其他專案用量，只當硬停止訊號（`account_exhausted`）。≥80% → `Warn`（報表標註）；≥100% → `Suspended(cause=envelope_trial_usage)`；試跑自身未達 100% 但 `account_exhausted` → `Suspended(cause=external_exhaustion)`。兩者都自動關 intake、不派新 job（已在跑者跑完）、寫 `suspension_spans`、doctor `TrialSuspended`（F-ENV2、F-ENV6、F-ENV7）。恢復 `trial resume --note …`（ops 紀錄必有註記）；**只能補額度，不能放寬包絡**（放寬＝改凍結＝作廢；F-ENV3）。實作期修訂（見 §4.15a WP4）：(a) 觀測依包絡列的 (harness, profile, model) 分列，本 tick 占比不得低於同列凍結後已寫觀測的最高值；(b) m5-owner-39：`account_exhausted` 只在凍結路由 roster 的全部 builder 候選（reviewer-only 的 sonnet 不算；`NoCopilot` 不含 copilot）同時有帳號耗盡訊號時才標記，單一 builder 耗盡交由選模降級；(c) 任何用量讀取／驗證失敗（job 用量不可觀測或無法歸屬包絡列、`NoCopilot` 下出現 copilot 用量、對照臂樣本無法讀取／歸屬、換算基準缺漏、凍結有效而對照臂回報缺少或逾 1200 秒）一律先關 `IntakeClosed` 與 `Drain` 閘門（來源 `trial_envelope`）再回錯誤，不寫低估的觀測列；(d) 同一時間至多一筆未結束 span，以 store `start_suspension_if_none` 開立；恢復由 store `resume_suspension` 在單一交易內覆核凍結、span 與 facts 版本並重算完整包絡，仍越線則續開暫停；(e) WP8 已接上 `core_loop.rs::m5_trial_sampler_tick` → `trial_sampler::sampler_tick` → `observe_envelope_tick`；每 5 分鐘節流，觀測失敗不阻斷 egress 取樣；witness 60 秒掃描仍走 §6.6 的 WP5 Core 掛點，不重複接入取樣器（實作期修訂，見 §4.15a WP8）。(f) 單獨的 `isolation_incident` open span 不使包絡觀測維持 `trial_envelope` 關閘，也不阻止用量取樣；尚有其他 cause 的 open span 時閘門照舊。`trial envelope resume`（CLI 與 store `resume_suspension`）不得結束該 span：CLI 回 `REFUSED：isolation_incident 暫停只能透過 trial isolation resolve 結束`（退出 3），store 回含「隔離事故必須經 isolation resolve 裁決」的拒絕；兩者都不跑用量覆核、不改 span／閘門／觀測。該 span 只在有 active 凍結時由 `uid_lease` 同步：尚有未裁決事故且無其他 open span 才開啟（理由「存在尚未裁決的隔離事故」），已有其他 cause 則吸收、不開第二筆；全部裁決後只結束 isolation cause 的 open span（理由「所有隔離事故均已裁決」），其他 cause 不動。無 active 凍結不開此 span。`adjusted_wall_secs` 仍只扣 `envelope_trial_usage`（第 5 點）（實作期修訂，見 §4.15a WP8）。
5. **時鐘**（r2，finding 8、19）：Timeout 一律看 raw，任何暫停都不影響逾時判定；`adjusted_wall_secs` 只扣 `cause=envelope_trial_usage` 的暫停（依 `suspension_clock`），**`external_exhaustion`、`provider_throttle`、`manual`、`isolation_incident` 一律不扣**（實作期修訂，見 §4.15a WP8）（外部耗盡不是試跑本身的成本，也不是 Thala 的功勞，F-ENV8）；報表另列各 cause 的暫停總時數與次數。兩者皆不得讓 claim 消失。對照臂、cohort、覆蓋樣本、注入 claim 共用同一包絡（F-ENV4）。對照臂用量只由 host 經 stdin 交付（daemon tick 不計對照臂、容器不掛 host 的 m5-evidence）；每次成功回報寫一列 `harness='control_group'` 保留列作為回報時刻（實作期修訂，見 §4.15a WP4）。

### 9.7 provider 限流（RK-4；契約：`ProviderKind`、`ProviderThrottleRecord`、`ThrottleCondition`；J19；S-08）

1. **分類**：沿用 `FailureClass::RateLimited`（`job.rs:463` 的 `FailureClass`）與既有 retry-after 解析；harvest 偵測到 429 時寫 `provider_throttle_events`。**不算 job 失敗、不算介入**（Core 自動退避），但報表單列次數與累計延遲（F-THR1）。
2. **per-provider 上限**：`ConcurrencyLimitRecord.per_provider`（暫定 google_vertex 2、anthropic 3）；同 provider 同時在跑的 job 達上限 → `next_step` 資源段視為暫不可用（走既有 fallback，產生 `FallbackTrace`；F-LIM6）。
3. **冷卻**：同 provider 連續 `max_consecutive_429`（6）次 → `Cooling`（`cooldown_secs` 300）；冷卻累計超過 `throttle_suspend_secs`（7200）→ `SuspendThresholdReached` → 觸發 §9.6 暫停，`cause=provider_throttle`（r2：不扣時間）（F-THR3、F-THR4）。status 與 harvest 使用同一 `derive_throttle_state` 推導冷卻狀態；全域暫停只在凍結路由所有 builder provider 同時冷卻且沒有既存未結束 suspension span 時開立（m5-owner-39；實作期修訂，見 §4.15a WP4）。
4a. **r7（m5-owner-48）TPM／RPM**：per_provider 上限以各 provider 的 RPM／TPM 配額換算（不得超過「配額 ÷ 單 job 峰值速率」），配額值寫進凍結；m5-owner-61：owner 不知配額 → T0 彩排以起始值（google_vertex 2、anthropic 3）跑，逐 provider 記錄 429 次數與 retry-after，若 T0 出現 429 則該 provider 上限降 1 再驗，直到 T0 無持續 429；結果（上限值與觀測依據）寫進凍結，隨 T1 前批次簽核；429 冷卻只影響該 provider，選模時避開冷卻中的 provider 改用其他合格模型，比照 m5-owner-39 不停擺——第 3 點「冷卻累計超過 throttle_suspend_secs → 暫停整個試跑」改為只在所有 builder 候選 provider 同時冷卻時才暫停。
4. GitHub secondary rate limit 同樣以 `ProviderKind::Github` 記錄並遵守 retry-after（F-THR5；§11.1）。

### 9.8 試跑日常監看（RK-11、RK-12；J16）

`thala-ctl m5 watch` 每 30 秒寫 heartbeat，取樣工作完成後於下一個 30 秒 tick 重啟（P13；單項外部呼叫 deadline 10 秒），輸出並追加 `$THALA_HOST_ROOT/audit/watch.jsonl`（實作期修訂，見 §4.15a WP4：每輪重讀 host `docs/m5-exit/control-group/*.json`，經 stdin 交 `trial envelope status --control-group-stdin`；讀不到或樣本壞時送 `null`，走驗證失敗路徑關閘，不刷新回報時刻）：`status --runtime` 摘要、`EnvelopeUsageView`、throttle 狀態、每 repo 並行數、D 槽可用量（與 `thala-ctl disk-guard` 同源）、`loadavg`、`docker system df` 摘要（不 prune）。D 槽 <120 GiB → `WARN disk`；<100 GiB → 觸發並讀回既有 `HostDiskLow` gate，依 owner 規則 handoff，成功關閘後仍持續 heartbeat／監看；無法確認關閘則明確 FAILED。慢 df／status 不阻塞 heartbeat。主機上他專案的長跑容器只記數量，不操作。卡住 claim 的營運規則（S-53）：同一 stage 停留 >6 小時且無 active job、無額度 waiting → 主 agent 在 `watch.jsonl` 寫觀察註記（不是介入）；>24 小時 → 主 agent 決定繼續等（wall 時鐘照走）或撤回（`thala cancel --reason`，仍在分母；r2：需 owner `Withdrawal` 簽註），**不得**以改狀態繞過。

---

## 10. capability tier、JEV shadow、first-review quality（S6、S7、X8）

### 10.1 tier 表的載入（契約：`CapabilityTierSetRecord`、`capability_tier_sets`；I-TR3；已裁決 m5-owner-15）

1. 來源：daemon 設定 `capability_tiers`（Q-B5 (a)，m5-owner-15：容器預設啟用、Local 停用、試跑前凍結）；`docker/generate-default-config.py` 產生 `ReviewerAboveBuilder` 與 §4.10 的 **m5-owner-63 定案表**，~~codex 不在表內（m5-owner-62）~~ 已取代；WP10 追加 `codex:gpt-6-luna`＝Tier1（m5-owner-71，取代暫定的 Tier2），不加 sol／astra（實作期修訂，m5-owner-69），不再用作廢暫定表（實作期修訂，見 §4.15a WP12）。T1 時把已載入的 revision 與 body digest 寫進凍結（`tier_set_revision`、`tier_set_digest`），試跑中換表＝改凍結＝作廢（§5.8）。
2. **載入與生效表**（實作期修訂，見 §4.15a WP12）：Core 啟動呼叫 `record_configured_tier_set`，每 tick 的 `apply_tier_facts` 將規則與生效表填入 `ResourceFacts`；載入入口重複呼叫仍依下列判定，不以此宣稱有自動熱重載：
   - 三入口 `record_configured_tier_set`／`active_tier_set`／`tier_set_doctor_entry` 都先查設定 revision。已存在且 entries digest 相同 → 沿用；已存在但 digest 不同 → 不寫入、出 `TierSetRejected`，生效表沿用**同 revision 的原列**，即使另一 revision 的 entries digest 恰與被拒設定相同或另有較晚載入列也不得取代（F-TIER6、F-TIER7）。
   - revision 不存在時，才查 `Digest::of(entries)` 是否與另一 revision 的既有列相同；相同 → daemon 不呼叫寫入、出 `TierSetRejected`、沿用該既有列及其 revision。這是配合 `body_digest UNIQUE` 的去重，不修改 DDL 或 store API；不同才新增一列。
   - 生效表找不到設定的同 revision 列或跨 revision 相同 entries 時，取 store 依 `loaded_seq, revision` 排序的最後一列；移除設定表也沿用該列。store 無列 → None，builder／reviewer tier 視為未知，規則啟用時不合格 → `NoEligibleAgentModel`，主 agent 必須修設定。
3. **驗證與 doctor**（實作期修訂，見 §4.15a WP12）：設定的 revision、每列 `evidence_revision` 去空白後非空、entries 非空、agent_model 不重複，不符即拒絕整份設定。規則啟用且有生效表時，掃所有未結案 claim（`closure_kind IS NULL`）的最新授權，對缺 tier 的 agent＋model 去重後各出一條 `TierUnresolved`，排除 local gate；不要求已有 job、不自動補 tier。規則啟用但無表時另出一條通用提示；裁決要求有未結案 claim 才提示，現程式對空庫亦提示，差異見 §14.6 WP12-03。Disabled 時不出上述缺 tier／無表提示；拒載仍用 `TierSetRejected`。

### 10.2 reviewer 至少高一級（L1311；契約：`reviewer_tier_verdict`、`builder_keeps_reviewer_headroom`、`TierSelectionTrace`；I-TR1、I-TR2）

1. **reviewer 選擇**：依 WP0 掛點**先 tier、後獨立性**過濾（`next_step.rs::model_independent_for_stage`），兩者皆成立才合格；同時違反時 tier 決定 `excluded` 原因（實作期修訂，見 §4.15a WP12）。builder 沿受審 candidate 的 lineage 找 origin job 的 agent＋model；找不到 candidate／builder job 或任一方 tier 未知 → `TIER_UNKNOWN`。只對 persona=Reviewer 且 outputs 含 Review 的 stage 做嚴格高一級比較，全被排除 → 既有 `BlockedReason::NoEligibleAgentModel`（F-TIER1、F-TIER3、F-TIER8）。
2. **builder 選擇**（實作期修訂，見 §4.15a WP12）：規則啟用時，builder 無表或 tier 未知 → `TIER_UNKNOWN`；其餘候選須 `builder_keeps_reviewer_headroom`＝true，否則以 `TIER_NO_HEADROOM` 排除，全部不合格 → `NoEligibleAgentModel`，不得默默同級（F-TIER2）。headroom 的 reviewer 必須在授權內、符合 workflow／授權的獨立性，且先排除 OwnerDisabled harness；非 pi 有訂閱者只接受 `Available`／`AvailableQuotaUnknown`、無快照者視為可用，pi 須 `AllowedAfterSubscriptions` 且 API budget remaining > 0。`downgraded_from` 只取被 headroom 排除且此刻可用、tier 已知者的最高 tier，同 tier 取授權順序第一；有已知實際選中 tier 時還須嚴格高於它，**不要求在選中者之前**。無選中者或其 tier 未知時不加嚴格高於條件。程式尚未另行排除 reviewer-only 角色，與 2026-10-27 裁決的差異列 §14.6 WP12-02。
3. **trace**（實作期修訂，見 §4.15a WP12）：規則啟用的選模將 `TierSelectionTrace` 放入 `FallbackTrace.tier`，實際派工時寫進 `job_selection_traces.trace_json`（`0005_m4.sql:54`；不需新表）。builder stage 的 builder=None、verdict_per_candidate 空；review stage 記 lineage builder 與依授權順序逐候選的 tier verdict；其他 stage 可記 `NotRequired`。rule=Disabled 不產生 tier trace。`thala inspect` 顯示 revision／規則與 harness/model，表未載入則顯示「tier 表未載入」（F-TIER5）；拒絕比較文案的已知參數顛倒列 §14.6 WP12-04。
4. **與授權的關係**：不改 `Authorization` 的 tier 欄位（Q-B5 (a)）；規則是部署層確定性規則，容器預設 `ReviewerAboveBuilder`、Local 預設 `Disabled`（F-TIER4 守 M4 選模不變）。
5. **試跑路由角色表**（實作期修訂，m5-owner-69）（m5-owner-3、39、63、69；m5-owner-63 取代暫定表；實作期修訂，見 §4.15a WP12）：

   | 路由 | builder 候選 | reviewer 候選 | 說明 |
   |---|---|---|---|
   | `Full` | claude haiku、copilot mai-code-1.1-flash、驗收登記後的 codex:gpt-6-luna（Tier1，m5-owner-71）；pi gemini-4-argon（Tier2） | pi gemini-4-argon（Tier2）；claude sonnet（Tier3，只當 reviewer） | （實作期修訂，m5-owner-69）：codex 僅在 F-CDX4、codex 並行 UID 重驗與含 codex 的 F-EGR9 全過並登記後納入 T1 凍結；未過維持原 Full roster、不含 codex，回報 owner。Tier2 builder 須 sonnet；Tier1 builder 可用 Tier2 或 sonnet，仍守獨立性；不加 sol／astra |
   | `NoCopilot`（僅 owner 豁免，Q-D13／m5-owner-39） | claude haiku（Tier1）；pi gemini-4-argon（Tier2） | pi gemini-4-argon（Tier2）；claude sonnet（Tier3，只當 reviewer） | 不再限制 argon 只當 reviewer；pi haiku 不在表；codex 僅限驗收登記後的 `Full`，本豁免路由不含 codex（實作期修訂，m5-owner-69） |

   preflight `TierCoverage`（§1.7 第 15 項）以 `tier_coverage_gaps` 檢查每個 builder 候選都有 tier 嚴格更高且獨立性允許的 reviewer；例如 DifferentHarness 下 claude haiku 不能只靠 claude sonnet，pi argon 須有 sonnet。有缺口 → `FAIL`（F-PRE6）。**WP12-11 尚未交付**：本次合併沒有 `route_roster`／`trial_preflight.rs` 的正式接線與具名 F-PRE6，待 WP4 合併後另包完成；容器預設表與純函式測試不代表 preflight 驗收完成。實機 reviewer job verdict＝`Satisfied` 或明確 blocked 仍由 F-TIER9 驗收。
6. **copilot 不可用**（r7，m5-owner-39、63；實作期修訂，見 §4.15a WP12）：不因 copilot 停用、額度耗盡或 429 冷卻就暫停整體試跑。F-TIER10 分兩種情境：(i) copilot 不可用、sonnet 可用時，現有訂閱優先選模可選 haiku builder；argon 已建的 candidate 由 sonnet 審查。(ii) sonnet 亦不可用時，argon 無 headroom，builder 選 haiku 並記 downgraded_from=argon；既有 argon candidate 無合格 reviewer 才 `NoEligibleAgentModel` blocked，haiku candidate 仍可由 argon 審查。raw 照走、不算介入、不得默默換凍結路由；持續 >7200 秒不自動產生 `external_exhaustion` 暫停。報表仍須單列不可用時段與受影響 claim。daemon 半邊的 `s16_copilot_outage_does_not_record_intervention` 只用 fake harness／自訂表驗證真派工後無介入，不取代 m5-owner-63 路由或 RC 實機證據。

### 10.3 JEV shadow（r4：m5-owner-14 daemon 內建 client、m5-owner-16 經可抽換的 judgment provider；N3；契約：`ShadowInputRecord`、`ShadowResultRecord`、`ShadowAuditView`、`JudgmentProviderCallRecord`；I-SH1～I-SH4、I-JP1～I-JP7；S-27、S-28）

1. **輸入記錄點**（daemon，`shadow_recording=true`；r3 不變）：
   - `AgentModelSelection`（selection）：每次派工 commit 之後（`core_loop.rs:1569 CoreDispatchAfterCommit` 之後的掛點），以 `JudgmentInput::AgentSelection { persona, eligible }` 為 request、實際 selected 為 actual（F-SHD1）。
   - `SizingAndUsageForecast`（sizing）：claim 提交後第一次 tick，以 spec 的 `JevTypedFields`（`spec.rs:155`）為 `JudgmentInput::Sizing`；job terminal 收取後另以實際 usage 補一列 actual（request 內含 job ref，digest 不同）。
   - `CostControlOptionEvaluation`：派工時有 ≥2 個可用候選時記錄候選與以價格表估的成本。
   - `ModelCapabilityEvidence`：每份 `review_quality` 寫入後記錄（request＝builder＋quality 摘要）。
2. **寫入時機**（2026-11-08 修訂；WP14 worker 推導模式）：worker 每輪從 store facts 以純函式推導四個記錄點的輸入，並冪等寫入 `judgment_shadow_inputs`；`(claim_id, point, request_digest)` 唯一索引使重複推導合併為一列。Core 不開 shadow 交易、不建立 Core→worker 記憶體佇列。`missing_inputs` 由各記錄點的事實數與已寫入輸入列數之差揭露；`inputs_dropped` 在此模式恆為 0。worker 寫入與 provider 故障不得阻塞派工或影響 Core authority（F-SHD2、F-JPV8、F-JPV15；佇列取消依 §4.15a WP14 第 14 條）。
3. **評估**（r4，取代 r3 的 host 離線評估、`scripts/jev-shadow-eval.py` 與 `thala shadow import`）：daemon 的 shadow worker 執行緒依 `shadow_routes` 把每個尚未收斂的輸入交給對應的 judgment provider（容器預設四個點都路由到 `jev`）；r5（m5-owner-24）先以 `outbound_payload_for` 推出型別化外送 body、再過 `outbound_secret_scan`，任一不過 → 寫一列 `payload_refused`（不連網）並收斂為缺失；通過才經 `JudgmentProviderPort::ask` 取得 `JudgmentReply`；每次**連網**嘗試寫一列 `judgment_provider_calls`（r5：延後原因不寫列），收斂時在同一交易寫最後一次呼叫與 `judgment_shadow_results`（`agrees` 由 `shadow_agreement` 重算，provider 回覆中的任何「一致」宣告被忽略）。呼叫時機、逾時、上限、金鑰與外連見 §10.5。決策點沒有路由（Local 預設）→ 不呼叫、不寫列（r5：延後原因 `Disabled`，`pending_by_deferral` 計數，到 deadline 寫 `expired`）。
4. **缺失**（r4；r5 改）：provider 不可用、逾時、限流、回覆不合、代理拒絕、外送被拒，或輸入超過 `shadow_result_deadline_secs` 未收斂（含金鑰缺、超出上限、無路由等延後原因持續到 deadline）→ 結果列 `reply_kind='unavailable'`（綁最後一列：連網嘗試、`payload_refused` 或帶延後原因的 `expired`），`ShadowAuditView.missing_results` 依最終 outcome（`expired` 再依 `deferral`）計數；**缺失不推定一致、不推定不一致**（`agrees` 為 NULL；F-JPV8）。T4 收斂時 `pending_results` 必須為 0（定稿 blocker (v)）。
5. **稽核**：`thala shadow audit` 與報表 `shadow` 欄，每個 point 一列，含 provider 呼叫數與成本；不含任何「採用」欄位（F-SHD6）。`thala shadow export` 匯出輸入、結果與呼叫摘要（不含金鑰、header、job HOME 路徑、env 值，F-SHD7；r5：與外送共用 `outbound_secret_scan`），供 M6 的逐用途 qualification 資料集使用。
6. **lint**（I-SH2、I-JP1）：測試掃描 `judgment_shadow_`、`judgment_provider_calls` 表名與 `ShadowInputRecord`／`ShadowResultRecord`／`JudgmentProviderPort` 只出現在 `thala-daemon/src/{shadow.rs,judgment_provider/}`、`thala-store/src/{write,facts}.rs`、`thala-daemon/src/cli_m5/{shadow,report}.rs`；`core_loop.rs`（除呼叫 shadow 寫入函式與啟動 worker 外）、`next_step.rs`、`launch.rs`、`harvest.rs` 不得出現（F-SHD3、F-JPV7）；worker 執行前後 `judgements`、`decisions`、`authorization` 計數不變（F-SHD4）；`derive_next_step` 呼叫點只傳 `DeterministicFallback`（F-JPV6）。

### 10.4 first-review quality（Q-B6 (a)，已裁決 m5-owner-15；L1501；契約：`QualityCaptureKind`、`ReviewQualityRecord`、`ModelEvidenceView`；I-RQ1、I-RQ2；S-24、S-25）

1. **輸出指示**：`launch.rs:1450 build_prompt` 在 persona＝Reviewer 時加一段「Quality（選填）」：輸出檔頂層加 `"quality": {"correctness": 1..5, "maintainability": 1..5, "scope_discipline": 1..5, "test_change_quality": 1..5}`，並明示 quality 不影響 findings 與審查結論。段落版本＝`DaemonConfig.quality_prompt_revision`。Stage 不變 → `stage_contract_digest`（`plan.rs:59`、寫入點 `gates.rs:144`）不變（F-RQ3）。
2. **解析**：harvest 在既有 reviewer 分支（`harvest.rs:1308` 一帶）**先**照舊解析 `findings` 與 verdict，**再**以 `parse_quality_block` 解析 quality；兩者獨立，quality 永遠不讓 harvest 失敗或改 verdict（F-RQ1、F-RQ2）。
3. **寫入**：同一 harvest 交易寫 `review_quality`（每份 reviewer evidence 恰一列，F-RQ5）；builder 由 evidence subject 的 candidate origin job 推得（F-RQ4），查不到為 NULL。
4. **model evidence**：`ModelEvidenceView` 只計每個 (claim, stage) 第一份被接受的 reviewer evidence（`evidence.accepted_seq` 最小者），依 builder agent＋model 彙總（F-RQ6）；M5 只產 evidence，不改選模排序（L1501「qualification 達標後才正式改排序」；N3）。
5. **未填不默認通過**（r4，m5-owner-15）：reviewer 未填或填錯的 quality 一律 `Missing{reason}`；`ModelEvidenceView` 只把它計入 `missing`，不計入 `score_sums`、不以預設分數補值；`first_review_pass` 只看 verdict，與 quality 有無無關（F-RQ8）。

### 10.5 judgment provider 抽象與 daemon 內 JEV client（r4；m5-owner-14、m5-owner-16；契約：`JudgmentProviderKind`、`JudgmentProviderRecord`、`JudgmentCallOutcomeKind`、`JudgmentProviderCallRecord`、`JudgmentProviderPort`；r5：`JudgmentEndpointRefusalReason`、`JudgmentCallDeferralReason`、`JudgmentOutboundRecord`、`JudgmentModelRef`、`JudgmentPayloadRefusalReason`；I-JP1～I-JP10；m5-owner-22、-24；T5-13、T5-14）

1. **抽象與註冊**：決策模型以 `JudgmentProviderPort`（thala-daemon，§4.11a）抽換；資料型別在 thala-domain（零 I/O）。kind→實作只在 `build_provider_table` 一處（目前 `JudgmentProviderKind::Jev` → `JevJudgmentPort`，`judgment_provider/jev.rs`）；新增 provider＝新增 kind 變體、實作 trait、通過同一組契約測試（F-JPV5）並在設定加一列——Core、store、shadow 記錄點與報表都不需改（F-JPV6 證明換 provider 不改 Core 輸出）。test-support 另有 `FakeJudgmentPort`（固定回覆、可注入逾時與各種錯誤），只在 fixture 使用。**為何不放進 `ports.rs`**：domain 的 `JudgmentPort`（`ports.rs:69`）是 `derive_next_step`（`next_step.rs:2049`）的同步純推導介面，`ports.rs:114` 的測試鎖定 domain 恰有三個 trait；provider 呼叫有 I/O 與逾時，屬 daemon 層。M6 若要採用 provider 回覆，須在推導前預先取得並以 `JudgmentPort` 包裝（§15）；M5 的 `derive_next_step` 一律收 `DeterministicFallback`（`core_loop.rs:904`、`:983`；N3）。
2. **shadow、sizing、selection 全經此抽象**：四個 shadow 決策點（含 sizing＝`SizingAndUsageForecast`、selection＝`AgentModelSelection`）只能經 `shadow_routes` → provider 呼叫；程式中沒有任何其他 JEV 呼叫路徑（F-JPV7 掃描：端點 URL、`curl` 子程序與金鑰路徑只出現在 `jev.rs`）。
3. **呼叫時機**：shadow worker 是 daemon 內獨立執行緒（不在 Core loop、不持有任何 store 交易）；每 `shadow_poll_secs`（30 秒）從 store facts 推導四個記錄點的輸入並冪等寫庫（第 10.3 節第 2 點），再取最舊的未收斂輸入，**一次只做一個呼叫**（序列化，利於外連歸因）；每個輸入最多 `max_attempts`（2）次**連網**嘗試，遇 `RateLimited`／`TransportError`／5xx 的 `HttpError` 退避 60 秒後重試；r5（finding 22）：`provider_call_allowed` 回延後原因（無路由、未註冊、金鑰缺、時／月上限、退避）時**不寫任何列、不消耗 attempt**，該輸入留待下一輪；超過 `shadow_result_deadline_secs`（6 小時）仍未收斂 → 寫一列 `Expired`（attempt＝0、不連網，`deferral`＝最後一次延後原因）收尾，保證每個輸入最終都有結果列。drain 與試跑暫停期間照常（成本受第 6 點上限約束）；daemon 停止時未收斂者留在 DB，重啟後續做，attempt＝該 (shadow, provider) 已有連網列數＋1，`UNIQUE (shadow_id, provider_id, attempt)` 擋住重複（F-JPV10）。上限用盡期間持續輪詢，`judgment_provider_calls` 列數不增長；上限恢復後輸入續做（F-JPV12）。
4. **逾時、終止與 hostile provider**（r5 補強，finding 21）：每次呼叫的硬上限 `timeout_ms`（預設 20 000、上限 60 000；連線上限 `connect_timeout_ms` 5 000）；curl 以 `--max-time`／`--connect-timeout` 自限，`JevJudgmentPort` 另以 `timeout_ms＋2 秒` 為界終止整個程序組（比照 M4 程序樹終止），outcome `Timeout`（F-JPV9）。**worker 不信任 provider 自律**：每次 `ask` 在專用執行緒內以 `std::panic::catch_unwind` 包住；worker 主執行緒以看門狗等待至 `timeout_ms＋3 秒`，逾時即放棄該執行緒（不 join，計數 `abandoned_calls`）並記 `Timeout`；放棄的執行緒同時存在 ≥3 個 → 該 provider 停用到 daemon 重啟（延後原因 `ProviderNotRegistered`）＋doctor `JudgmentProviderDegraded`；panic → `MalformedReply`＋doctor。回傳的呼叫紀錄逐欄覆核：`shadow`／`provider_id`／`attempt` 必須等於 worker 指派值、`started`／`finished` 必須落在 worker 量到的時窗內（±1 秒）、`endpoint_host` 必等於 `JEV_ENDPOINT_HOST`、outcome 與 `http_status` 一致、`Answer` 必有 `local_addr` 與配對得到的代理事件、回覆序列化 ≤ 64 KiB——任一不符 → 整筆改記 `MalformedReply`（不採用其回覆）。`cost_micros` 一律由 worker 以 `recomputed_cost_micros`（tokens × 凍結價格表）重算，provider 填的金額被忽略（finding 20）。連續 5 次非 `Answer` 亦觸發 doctor。**fail-closed 方向**：任何 provider 失敗只讓 shadow 結果記缺失，**不影響派工、harvest、選模或任何 authority 寫入**（I-JP2；F-JPV8 量派工延遲與 Core tick 數不受影響；r5：worker 每秒 50 筆寫入壓測下，以 A／B 交錯取樣比較 dispatch p99，差 ≤10% 或絕對差 ≤20 ms）。worker 從 store facts 推導、冪等寫入，不經 Core→worker 佇列。
5. **JEV 實作**（`jev.rs`；transport 見 T5-13）：以降權到固定服務 UID `judgment`（23013）的 `curl` 子程序發出單一 HTTPS POST 到**程式寫死**的端點（`https://` ＋ `JEV_ENDPOINT_HOST` ＋ `JEV_ENDPOINT_PATHS` 之一；組好後再過一次 `strict_endpoint_check`，m5-owner-22、finding 16），model `jev-latest`（沿用 `scripts/jev-complexity.py:23`～`:24`、`:67`～`:73` 的 Bearer 認證與 POST 形式，題型對照以 SP6 定稿為 `question_revision`）。**argv 寫死**（r5，finding 19、m5-owner-22），依序：`-q`（必須是第一個參數，忽略任何 `.curlrc`）`--proxy http://127.0.0.1:<judgment_proxy_port> --proxytunnel --proto =https --proto-redir =https --max-redirs 0 --no-progress-meter --max-time … --connect-timeout … -K - -w '%{local_ip}:%{local_port} %{http_connect} %{http_code}' --data-binary @<body 檔> <URL>`；**不含** `--noproxy`（r4 審查建議的 `--noproxy '*'` 會讓所有主機繞過代理，與 m5-owner-22 相反，不採用；子程序環境清空，沒有 `NO_PROXY`／`no_proxy`／`*_proxy` 變數可影響）、`--preproxy`、`--socks*`、`--connect-to`、`--resolve`、`--unix-socket`、`--interface`、`--cacert`、`--insecure`；lint 掃描 `jev.rs` 的 argv 常數逐項比對（F-JPX4）。**金鑰只經 stdin 的 curl 設定**傳入：daemon 寫入 stdin 的內容恰為一行 `header = "Authorization: Bearer <key>"`＋換行（`JudgmentApiKey::write_curl_header`），不在 argv、env、暫存檔；金鑰形狀限 `[A-Za-z0-9._~+/=-]{16,512}`（r5，finding 17：不含 `"`、`\`、空白與換行，stdin 設定無法被注入 `proxy`、`noproxy` 等其他指令）。body＝`JudgmentOutboundRecord` 的序列化（m5-owner-24 的型別化白名單；`outbound_secret_scan` 已通過；≤ 8 KiB），寫在 tmpfs `/run/thala/judgment/<call_id>.json`（judgment UID 0600，呼叫後刪除）。子程序環境只留 `PATH`、`LANG`（不給 HOME）。`-w` 輸出的 loopback 端位址、`%{http_connect}`（代理對 CONNECT 的回應碼；403 → `ProxyRefused`）與 HTTP 狀態寫進呼叫紀錄；worker 以 `local_addr`＝`judgment_proxy_events.peer_addr` 且時間重疊配對代理事件，填 `proxy_event`。回覆經 `normalize_provider_reply` 正規化：只接受固定 schema、長度上限 64 KiB、qualification 必須等於宣告值，否則 `MalformedReply`（I-JP6）。curl 的 stderr 只轉成 outcome 與狀態碼，原文不寫 log（防回顯）。**測試用信任鏈**（r5，finding 20）：fake https 端點所需的 `--cacert`／`--resolve` 注入只存在於 `#[cfg(feature = "test-support")]` 的 `JevJudgmentPort::for_test`（比照 `github.rs:96 for_test`），生產建構子沒有任何注入參數；F-JPX4 的 lint 同時斷言非 test-support 編譯單元的 argv 不含這些旗標。
6. **成本與上限**（Q-F2 暫定）：回覆的 usage（欄位形狀依 SP6）× 凍結價格表的 jev 單價 → `cost_micros`（r5：由 worker 重算）；usage 不可觀測 → `per_call_upper_bound_micros`（`cost_estimated=1`，寧高估）；attempt＝0 的列 0。`provider_call_allowed` 在每次呼叫前以 `judgment_provider_calls` 中 **attempt ≥ 1** 的列算「最近一小時連網嘗試數」與「本 UTC 日曆月成本」，超過 `max_calls_per_hour`（暫定 120）或 `monthly_cost_cap_micros` → 延後原因 `HourlyCapReached`／`MonthlyCapReached`（不連網、不寫列，F-JPV11）。r5（finding 23）：`monthly_cost_cap_micros` 缺欄或為 0 → 該 provider **不註冊**＋doctor（`docker/generate-default-config.py` 預設寫 0，直到 owner 填 Q-F2）；設定列的任何解析錯誤都只停用該列，不讓 daemon 起不來。JEV 成本不進 `job_usage`（該表綁 job，`0005_m4.sql:36`），獨立存在 `judgment_provider_calls`；報表另列 `judgment_provider_cost_micros`（§7.3 第 6 點）；不進試跑包絡（§9.6）、不占 claim budget。
7. **金鑰交付與記憶體衛生**（比照 M4 憑證規則：m4 D-3、§3.5 `sync-creds`）：owner 在 host 以 `thala-ctl sync-creds --harness jev` 把 TypeSafe API key 寫進穩定父目錄 `$THALA_HOST_ROOT/creds/jev/key`（同目錄暫存檔＋`mv -f`；`--remove jev` 以 `unlink` 撤銷；不替換被掛載目錄）；r5（finding 17）離線形狀檢查：非空、單行、整行符合 `[A-Za-z0-9._~+/=-]{16,512}`（F-JPV3）。容器經既有的目錄唯讀 bind 看到 `/run/thala-cred-src/jev/key`；daemon（root）每 `credential_poll_secs` 重新 open 並物化到 tmpfs `/run/thala/cred/jev/key`（root:root 0400，目錄 0700），每次呼叫讀入 `JudgmentApiKey`（用畢即 drop 歸零）後只經 stdin 交給 curl；daemon 讀到不合形狀的物化檔 → 延後原因 `CredentialMissing`（不連網）。r5（finding 18）：daemon 啟動即 `setrlimit(RLIMIT_CORE, 0)` 與 `prctl(PR_SET_DUMPABLE, 0)`（`libc`，既有依賴）；金鑰型別不 derive `Serialize`／`Clone`／`Display`、`Debug` 遮蔽；panic hook 只印位置與訊息字串，金鑰不進任何錯誤或 panic 訊息（含 `RUST_BACKTRACE=1`）。**不授予任何 job**（`cred_grant.rs:190 grant_files` 只處理出貨表 harness 的檔案，`jev/` 前綴另以明確拒絕守護，F-JPV2）；Core UID、租約 UID、judgment UID、judgment-proxy UID 都讀不到物化檔。不進 image（F-JPV4）、log、argv、env、DB、evidence、匯出檔、報表（F-JPV1；沿用 WP14c 的值比對輸出掃描，F-SEC1 擴充）。容器內不讀 host 的任何環境檔（`scripts/jev-complexity.py:9` 的 host 端 fallback 只屬 host 腳本）。
8. **外連白名單**（r5 改，m5-owner-22）：judgment UID 的 curl 只能連 `127.0.0.1:<judgment_proxy_port>`（argv 寫死）；代理只放行 `JEV_ENDPOINT_HOST:443`（§10.6）；程式寫死 host、設定只能更嚴、URL 嚴格解析（第 5 點）；`--proto =https`、`--proto-redir =https`、`--max-redirs 0` 擋住轉址。驗收以 host 端紀錄對代理上游位址歸因、繞過代理由取樣器與 host 紀錄雙重偵測（§9.3 第 6～7 點；F-EGR10～F-EGR14、F-JPX1～F-JPX7）。**這是防程式錯誤的強制，不防惡意 root**：daemon 是 root、可以不經代理直接連線或改代理；judgment UID 的程序若因程式錯誤不帶 `--proxy`，容器層仍無法阻止（無 `CAP_NET_ADMIN`、不建 netns，M4 政策不變），只能事後偵測；封鎖列 M6（§15、§16）。

### 10.6 容器內 CONNECT 代理（r5，m5-owner-22；契約：`JudgmentProxyRefusalReason`、`JudgmentProxyEventRecord`、`judgment_proxy_verdict`、`judgment_proxy_events`；I-JP8；F-JPX1～F-JPX7；r6：N1、N4、N6）

1. **誰執行**：新 binary `thala-judgment-proxy`（`thala-daemon/src/bin/`），由 daemon 在 shadow worker 啟動前 spawn、監管（退出 → 退避重啟、doctor `JudgmentProxyRefused`），以 daemon 既有的切 UID 能力在 `pre_exec` 降權到固定服務 UID `judgment-proxy`（23014；`docker/uids.env` 新增，不屬租約池、無任何憑證檔存取權）；**不新增 capability**（`cap-drop=ALL`、`no-new-privileges` 照舊；綁定 >1024 的 loopback 埠不需特權）。judgment provider 未註冊時不啟動代理。代理不讀 DB、不讀憑證、不碰金鑰（TLS 端到端在 curl 與 TypeSafe 之間，代理只轉送密文）。**r6（N1）：進 image**——本 binary 與 `thala-isolation-probe`（WP8，§9.1）都要進三種 image：`docker/Dockerfile` builder（`:31`～`:33`）與 test-builder（`:42`～`:44`）的 `cargo build` 明列 `--bin thala-isolation-probe --bin thala-judgment-proxy`；prod（`:209`～`:213` 之後）、ci-release（`:233`～`:237` 之後）逐個 `COPY --from=builder /workspace/target/release/<bin> /opt/thala/bin/<bin>`，ci-test（`:256`～`:260` 之後）自 test-builder 的 `target/test-support/release/` 複製；權限由既有 `chmod 0555 /opt/thala/bin/*`（`:221`、`:242`、`:265`）給定，`thala-builtin-release.py`（`:131`）的 binaries 摘要自動涵蓋。`Cargo.toml` 不改（`src/bin/` 自動探索，同 `thala-installer`）。授權見 §13.5 第 16 列；守護 F-JPX6、F-ISO11。
2. **監聽方式**：只綁 `127.0.0.1:<judgment_proxy_port>`（預設 39443；不綁 `0.0.0.0`、`::`）。容器的 network namespace 由所有 UID 共用，所以「誰能連」靠對端 UID 驗證：每個 accept 之後，代理讀 `/proc/net/tcp`（IPv4；容器 netns 視角，任何 UID 可讀），找 `local_address`＝對端位址、`rem_address`＝代理監聽位址、`st`＝`01`（ESTABLISHED）的那一列，取其 `uid` 欄＝對端 socket 的擁有者；不等於 judgment UID（23013）→ `PeerUidNotAllowed{uid}`；找不到 → `PeerUnresolved`；兩者都立即關閉、不讀請求內容。**為何不用 Unix socket＋`SO_PEERCRED`**：`SO_PEERCRED` 只適用 Unix domain socket，而 curl 的 `--unix-socket` 會讓 `--proxy` 失效（直接經 socket 對目標說 TLS，代理看不到也驗不了 CONNECT 目標），以 Unix socket 作 HTTP 代理也不是 curl 文件化的能力；SP6 若確認 image 內 curl 版本支援「HTTP 代理經 Unix socket」，WP14 可改為 Unix socket（0660、群組只含 judgment UID）＋`SO_PEERCRED`（更強的對端驗證），並記 §14.6 偏差。
   **r6（N6）**：(a) **listener 自檢**：代理 bind 成功後先讀 `/proc/net/tcp`，確認 `local_address`＝`0100007F:<port 的十六進位>`、`st`＝`0A`（LISTEN）的列恰一列且 `uid`＝23014，否則以退出碼 3 結束（daemon 退避重啟、doctor `JudgmentProxyRefused`）；他 UID 若在代理啟動前佔住該埠，代理 bind 失敗（`EADDRINUSE`）同樣退出——Linux 的 `SO_REUSEPORT` 要求同一有效 UID，他 UID 無法與代理共綁。daemon 在**每次**啟動 curl 前再做同一檢查，並確認受監管的代理程序仍存活；不符 → 本次不連網，延後原因 `ProxyUnavailable`（不寫列、不占 attempt，§4.11a）。檢查與 curl 連線之間若代理退出、他 UID 搶綁同埠，curl 會對錯的對象送 CONNECT：TLS 端到端使金鑰不外洩，且沒有放行的代理事件可配對，`answer` 寫不進去（觸發器 `judgment_provider_calls_proxy_allowed`），只會記成失敗嘗試（§16 第 24 點）。(b) **`PeerUnresolved` 的重試與計入**：accept 後第一次讀 `/proc/net/tcp` 找不到對端列時，代理在讀任何請求位元組之前重讀至多 3 次（間隔 10 ms），仍找不到才判 `PeerUnresolved` 並關閉；worker 以 curl 的 `local_port` 對到該代理事件，記一列 outcome `proxy_refused`（attempt ≥ 1，計入 `max_attempts` 與時上限），依 `RetryBackoff` 退避 60 秒後重試，不立即重送；同一 provider 1 小時內 ≥ 3 次 `PeerUnresolved` → doctor `JudgmentProxyRefused`（含次數）。(c) SP6 加一項確認：RC 容器內 `/proc/net/tcp` 對 UID 23014 可讀（`/proc` 未以 `hidepid` 掛載、看到的是容器 netns），且 judgment UID 連入的 socket 查得到對端列；不成立則 WP14 停工回報（不得以放寬比對代替）。
3. **放行規則**（`judgment_proxy_verdict`，純函式）：請求頭 ≤ 4 KiB、2 秒內完成、全為可列印 ASCII；方法必須是 `CONNECT`（其他 → `MethodNotConnect`，回 405）；request-target 必須是 authority-form `host:port`；host 是 IPv4 或 `[IPv6]` 字面值 → `IpLiteral`；host 不**逐字**等於 `JEV_ENDPOINT_HOST`（大寫、結尾點、子網域、punycode 皆拒）→ `HostNotAllowed`；埠不是 443 → `PortNotAllowed{port}`；以上拒絕回 403 並關閉。放行後代理以容器 resolver 對 host **只解析一次**（`getaddrinfo`，得到 `SocketAddr` 清單），清單中**任一**位址落在下列任一類別 → `ResolvedAddressNotPublic`，一個位址都不連（r6，N4 逐類列舉）：IPv4 的 `0.0.0.0/8`、`10.0.0.0/8`、`100.64.0.0/10`（CGNAT）、`127.0.0.0/8`、`169.254.0.0/16`、`172.16.0.0/12`、`192.0.0.0/24`、`192.0.2.0/24`、`192.168.0.0/16`、`198.18.0.0/15`、`198.51.100.0/24`、`203.0.113.0/24`、`224.0.0.0/4`（multicast）、`240.0.0.0/4`（含 `255.255.255.255`）；IPv6 的 `::/128`、`::1/128`、`::ffff:0:0/96`（IPv4 映射，一律拒、不解開再判）、`64:ff9b::/96` 與 `64:ff9b:1::/48`（NAT64）、`100::/64`、`2001::/23`、`2001:db8::/32`、`2002::/16`（6to4）、`fc00::/7`（ULA）、`fe80::/10`（link-local）、`ff00::/8`（multicast）。全部通過後，代理**只對這份已驗證的 `SocketAddr` 清單依序連線**（`TcpStream::connect_timeout(&SocketAddr, …)`；不得以主機名稱呼叫任何會再解析的連線 API），實際連上的位址記入 `upstream_remote_addr`——驗證與連線用同一批位址，沒有「連線時再解析」的 DNS rebinding TOCTOU；連上游 443 成功才回 `200 Connection Established`，之後雙向轉送原始位元組，不轉送任何請求頭；單一連線總時長上限 `timeout_ms＋5 秒`、同時連線上限 4。
4. **紀錄**：代理對每個連入請求（含拒絕）在 stdout pipe 寫一行 JSON（`JudgmentProxyEventRecord` 去掉 `event_id`、`recorded_seq`），daemon 讀 pipe、以 schema 驗證（不合 → doctor `ProbeResultRejected`，比照探針 pipe）後經 store API 寫 `judgment_proxy_events`（append-only）；任何拒絕另記 doctor `JudgmentProxyRefused`。代理不寫檔、不寫 log 原文以外的內容（target 只留可列印 ASCII、截斷 255）。
5. **curl 如何被強制走代理**：argv 寫死 `-q --proxy http://127.0.0.1:<port> --proxytunnel`、不含 `--noproxy` 與任何能改變連線目標的旗標（§10.5 第 5 點）；環境清空（無 `*_proxy`／`NO_PROXY`）；`-q` 讓 `.curlrc` 不生效；stdin 設定只有 header 一行且金鑰字元集排除引號與跳脫字元。這些保證「jev.rs 照規格執行時」所有 JEV 流量經代理；**規格之外的程式錯誤**（例如某次改動漏了 `--proxy`）由下列偵測抓到。
6. **繞過偵測（雙層）**：(a) **容器內**：取樣器（§9.3 第 3 點）每 2 秒讀 `/proc/net/{tcp,tcp6}`，uid＝23013 而遠端不是 loopback 的 socket → `JudgmentProxyBypass`（`container_egress_verdict`，含遠端位址）；(b) **host 端**：host 事件的 SNI／DNS 名是 `JEV_ENDPOINT_HOST`、但 `container_addr` 對不到任何放行的 `judgment_proxy_events.upstream_local_addr` → `JudgmentProxyBypass`（取樣器可能漏掉極短連線，host 紀錄不會）。兩者任一出現 → doctor `UnexpectedEgress`、T2 定稿 blocker (t)（F-JPX3、F-EGR11、F-EGR13）。
7. **誠實限制**（§16 第 21 點）：代理是**防程式錯誤**的強制層——它保證經代理的流量只到 `api.typesafe.ai:443`，並讓「不經代理」變成可被偵測的異常；它**不防惡意 root**（daemon 是 root，可不經代理連線、改代理或改取樣結果）、不防「judgment UID 程序因程式錯誤直連」的當下發生（只事後偵測）；容器層封鎖需要 `CAP_NET_ADMIN`（nftables owner match）或建立 netns 的能力（`CAP_SYS_ADMIN`／user namespace），都違反 M4 容器政策，列 M6 的 host 層 egress allowlist（§15）。r6：listener 檢查與 curl 連線之間的視窗見第 2 點 (a) 與 §16 第 24 點。

---

## 11. GitHub、workflow 樣本、故障注入、cleanup 與 GC 讀回（S8、S9、S11、S12、X3、X5）

### 11.1 GitHub conditional refresh 與 provider API budget（S8；D-22、D-23；m5-owner-2；Q-A17 剩餘暫定 (a)）

1. **token**（r7，m5-owner-33 修訂：改用 owner 既有 gh 登入的 token，以 `thala-ctl sync-creds --harness github` 單檔交付給 forge UID，下列「fine-grained PAT」「不從 gh 登入匯出」作廢；forge 只發 GET、job 永遠拿不到不變）：~~owner 建 fine-grained PAT，只授權 `hamanpaul/paulsha-thala`、唯讀（contents:read、metadata:read；forge 需要時加 pull requests:read；r6（N2）：follow-up issue 讀回另需 issues:read（私有 repo 必要），J13 第 18 項確認）；以 `thala-ctl sync-creds --harness github` 單檔交付給 forge UID（`ForgeAccessRecord.token_file`，`config.rs:86`；`github.rs:772 read_token`：相對憑證來源目錄、不跟 symlink、拒空檔）。不從 gh 登入匯出（權限過大）。~~ job 永遠拿不到（F-GHR1）。
2. **不寫**：forge 只發 GET 類請求（`github.rs:314 tick` 以下）；lint 斷言 forge 模組不組出 `POST`／`PATCH`／`PUT`／`DELETE`、不呼叫 `gh pr create`／`git push`（F-GHR2）。
3. **SP4＋實測（WP15，T1 前完成）**：(a) 首次 200＋ETag、第二次 304 重用 snapshot（F-GHR4；只適用 `pr:`／`provider:github` key，r6：issue key 不做條件請求，第 5 點）；(b) 把 `hourly_request_limit` 調到極小，確認 budget 耗盡只讓相依 step waiting、其他 claim 照常（F-GHR5，比照 L2467）；(c) 監看期間對 `thala status`／monitor 連續查詢 100 次，forge 請求計數不變（F-GHR6）；先以 ≤20 次／小時小量驗證再進 cohort。304 是否計入 rate limit、secondary limit 的等待建議回寫 §16（D-23）。證據存 `docs/m5-exit/github/`。
4. **PR snapshot**：O-05 下無 production 消費者（`facts.rs:2269 snapshot_belongs_to_claim`）；S8 只驗 `provider:github` 健康與 issue／repo 層的 conditional refresh（C-5 之外的 Q-B14 斷言）。
5. **follow-up issue 讀回**（r5，finding 3；m5-owner-21；WP15；r6 依 N2 補全載體、store 入口與授權）：
   - (a) **key**：`github.rs:801 endpoint_for` 加第三種 key `issue:<repo>#<n>` → `repos/<repo>/issues/<n>`（repo 與號碼的驗證比照既有 `pr:` 分支：repo 兩段、無空段與 `..`，號碼十進位）。
   - (b) **請求一律無條件**：`service_request_inner`（`:651`）開頭判斷 issue key 後轉入新私有函式 `service_issue_request`，以 `etag=None` 呼叫 `ForgePort::fetch`；不讀 `forge_etags`、不呼叫 `forge_etag_has_valid_snapshot`、永不回 `NeedsUnconditionalRetry`；回應為 `NotModified`（未送 `If-None-Match` 卻回 304，屬異常）→ 先改判 `Malformed` 再交 store。既有 `pr:`／`provider:github` 的條件請求、snapshot 驗證與 `record_forge_response`（`write.rs:4906`）路徑一字不改。為何不做條件請求：issue 不寫 `snapshots`（`snapshots.kind` 的 CHECK 無 issue 種類，0006 不改既有表），`forge_etag_has_valid_snapshot`（`facts.rs:3536`）對 issue key 恆為 false，r5 的「304 時抄舊欄位」永遠不會發生；另立 issue 專用的 etag 快取要多一套保存與失效規則，而 issue 讀回只在 report 時觸發、每個 issue 一次，成本可忽略。
   - (c) **回應解析**：`parse_gh_response`（`:825`）對 issue key：200 且 `success` → `parse_issue_body` → `ForgeFetchRecord{ response: Fresh, etag, body: None, issue: Some(ForgeIssueRecord{ http_status: 200, … }) }`，body 不合 schema → `Malformed`、`issue: None`；404 或 410 → `NotFound`＋`issue: Some(ForgeIssueRecord{ http_status: 404 或 410, 其餘欄 None、markers 空 })`；其餘狀態照既有對照（403、429、304、其他 → `Forbidden`、`TooManyRequests`、`NotModified`、`Transport`）且 `issue: None`。**410 → `NotFound` 只對 issue key**；`pr:`／`provider:github` 的 410 仍落 `Transport`（`:864`，既有行為與測試不變）。`parse_issue_body` 只取 `number`、`pull_request`（存在與否）、`created_at`、`user.login`、`state`、`repository_url`、`title`、`body`——後兩者只在記憶體內交給 `follow_up_issue_markers` 與 `Digest::of`，不寫 DB、不寫 log。issue key 不呼叫 `parse_snapshot_body`。
   - (d) **載體**：`ForgeFetchRecord`（`github.rs:31`）additive 一欄 `pub issue: Option<ForgeIssueRecord>`（型別宣告在 §4.4、放 thala-domain `intervention.rs`，過 naming lint）；`body: Option<SnapshotBody>` 不變，`snapshot.rs` 不改。既有 17 處字面量（`github.rs` 16 處：`:874` 與 `mod tests` 15 處；`tests/github_refresh.rs:414` 1 處）機械補 `issue: None`，`:874` 再依 (c) 填值；不得改動任何既有斷言（§13.5 第 20 列）。
   - (e) **store 入口**（WP3；§13.5 第 11 列）：`thala_store::write::record_forge_issue_response(connection, key, requested_seq, request_window_start_unix, completed_unix, limit_requests, window_secs, response, etag, issue)`，單一 IMMEDIATE 交易依序：① `SELECT request_id FROM forge_refresh_requests WHERE object_key = ? AND requested_seq = ? AND served_seq IS NULL`——無列（已被服務）→ 只做 ④；② 確認 `intervention_follow_ups` 有該 (repo, issue)——無（不是 report 建立的請求）→ 不寫 check 列，照 ⑤ 標 served（避免重試迴圈；觸發器 `follow_up_issue_checks_registered_only` 仍是最後防線）；③ `follow_up_fetch_kind(<key 的 repo>, <key 的號碼>, response, <ForgeIssueRecord>)` 決定 (fetch, http_status)，`allocate_seq`（`write.rs:1438`）取 seq，寫一列 `follow_up_issue_checks`（`check_id`＝`fic-<seq>`、`checked_unix`＝completed_unix）並 `witness_bump`；④ 呼叫既有 `record_forge_api_response_tx`（`:5011`）——`requests` 已由 `reserve_forge_api_request`（`:4793`）在發請求前預扣，這裡只更新 backoff、`consecutive_failures`、`rate_limited`；issue 不發條件請求，`not_modified` 不因 issue 增加；⑤ **served 規則**：fetch 為 `fetched`／`moved`／`not_found`，或回應為 `Malformed`（含 (b) 改判的 304）→ `UPDATE forge_refresh_requests SET served_seq = requested_seq, outcome = <回應名>`（與既有 `can_serve`（`:4974`～`:4994`）同義：Malformed 視為已服務、不重試）；`Transport`／`Forbidden`／`TooManyRequests` → 不標 served（請求維持 pending，依既有 backoff 重試），但仍寫一列 `forge_unavailable`。不寫 `snapshots`、不寫 `forge_etags`（issue key 不進 `forge_etags`，`schedule_periodic_requests` 也就不會替它排週期刷新）。
   - (f) **成長上界與守護**：`forge_unavailable` 列只在實際發出請求時寫，請求數受 `hourly_request_limit` 與 backoff 約束；report 每次每個 issue 至多一筆請求（既有唯一索引去重）。forge 寫入 lint（F-GHR2）照舊：issue 讀回只有 GET。單元與 fake gh 守護是 F-GHR8，端到端是 F-INT14、F-INT16，真 token 下對一個真 issue 的 `Verified` 讀回是 F-GHR7（〔實機〕）。

### 11.2 子 claim、research multi-producer→integrate、generate/select、pairwise、A→B（S9；r4：m5-owner-13 Core 自動建立、m5-owner-16 各一例；契約：`ChildClaimAllowanceRecord`、`ChildClaimIntent`、`ChildClaimRefusalReason`、`ChildClaimSpawnRecord`、`SubmitPlacementRecord`、`claim_spec_inputs`；r5：`LedgerKind::Hold*`、`HoldSettlementOutcome`、`HoldSettlementRefusalReason`、`budget_holds`；I-CH1～I-CH7；r5：m5-owner-20、-23、-26；r7c：m5-owner-64，`ClaimFacts.spawn_record`／`child_outputs`、`InputManifest.child_inputs`、`WaitParentIntegration`、`WaitingCondition::ParentIntegration`、I-CH8、I-CH9，實作期修訂，見 §4.15a WP16；S-15）

1. **何時建立（推導條件）**（r5：m5-owner-20 確認 C-14 的解讀）：Core 推導父 claim 下一步時，若 plan 把某驗收標準對到 `AcceptanceProducer::ChildClaim(name)`（`plan.rs:86`；`next_step.rs:6034`），且 `facts.children` 與 `facts.child_spawns` 都沒有同名者，依序判定：(a) 名稱不在父 workflow 的 `children` 宣告（`workflow.rs:27`、`:63`）→ `Blocked(ChildClaim{UndeclaredChild})`；(b) 已有主 agent 核准（既有 `ChildClaimAuthorized` decision，`child` 為 M1 形式 `ClaimId::from(name)` 或確定性 id）→ 建立，`source=MainAgentDecision`；(c) 父授權的 `child_claim_allowance.allowed_children` 含此名稱 → 建立，`source=ParentAllowance`；(d) 其他 → 既有 `Ask(ApproveChildClaim(name))`（M1 行為不變）。「研究需求」與「multi-producer」都以這個條件表達：research 父 claim 的 workflow（`multi_producer_integrate`）宣告 N 個 producer 子名稱，plan 把對應驗收標準逐一對到子 claim；development claim 若在 plan 中把某驗收標準對到宣告的研究子 claim（A→B 的 claim 內形式），同樣由 Core 建立。**準備階段（claim 之前）不建立任何 claim**：P3「準備 budget 快用完時問主 agent，不自動開研究」照舊（C-14）。r5（finding 8）：父授權帶 `measurement_freeze` 或 `child_claim_allowance`（M5 才有的欄位）時，`facts.children` 中任何**沒有** spawn 列的子 claim → `Blocked(ChildClaim{SpawnRecordMissing})`＋doctor `ChildClaimRefused`（M1～M4 的父授權沒有這兩欄，既有子 claim 行為不變，F-CHD9）。
2. **建立前的純判定**（`child_spawn_evaluation`，零 I/O）：名稱合字元集且組出的 id 不超長（`ChildNameInvalid`）；子 workflow 不得是 `SatisfyUntilDone`（`WorkflowNotAllowed`；M5 不做巢狀 development）；父 claim 本身不得是子 claim（`DepthExceeded`，`CHILD_CLAIM_MAX_DEPTH=1`）；已建立數（含已結案）< `max_children`（`CountExceeded`）；`derive_child_authorization` 成功且 `authorization_within`（否則 `AuthorizationNotDerivable`）；父 claim budget 的 `balance().remaining`（`budget.rs:299`，r5 起含未結算 hold）≥ `budget_units_per_child` 且已配額＋本次 ≤ `total_budget_units`（`BudgetInsufficient{requested, remaining}`）；spec_template 套用佔位符（`{parent_claim}`、`{issue}`、`{child_name}`）後解析為合法 Spec（`SpecTemplateInvalid`；M1 的 `spec_template` 只是 String，`workflow.rs:66`，r4 定為 Spec JSON＋三個佔位符）；父在 lane 而 lane 已關（`LaneClosed`）。通過 → `NextAction::CreateChildClaim(intent)`（intent 記 `parent_authorization_version`）；不通過 → `NextAction::Blocked{ reason: BlockedReason::ChildClaim{ name, reason } }`，經既有 blocked→主 agent 問題路徑處理，doctor `ChildClaimRefused`。**主 agent 核准而父授權無 allowance**（r5，m5-owner-26；取代 r4 的「核准後仍以 `AuthorizationNotDerivable` 阻擋」）：`ApproveChildClaim` 的 approve 答覆交易（store 的答覆寫入點；`decision.rs:224` 照舊產生 `ChildClaimAuthorized`）同時以 `approve_allowance_for(name, 父 allowance, cap)` 算出要補的 allowance——父 allowance 為 None → 只涵蓋該名稱、數值取 cap（`max_children=1`）；已有 allowance 但不含該名稱 → 加入名稱、數值不變——並在**同一交易**寫父授權新版本與一筆 `AuthorizationChanged{version}` decision（origin 同答覆）；cap 取父授權綁定的凍結的 `child_allowance_cap`（Q-F1），無凍結時取 `DaemonConfig.child_allowance_cap`；cap 為 None → 不補，維持 `Blocked(ChildClaim{AuthorizationNotDerivable})` 並 doctor（Local 預設）。下一 tick Core 依第 1 點 (b) 建立。這保持「授權後不再被擋」的既有語意（M1～M4 測試只斷言「沒有 Ask」，仍成立；註解語意的變化由 m5-owner-26 裁決，不另列簽註，F-CHD4）。
3. **授權與預算如何派生**：子授權＝父授權逐欄收窄（`derive_child_authorization`）：`allowed_agent_models` 相同；`retry_limit`、`adversarial_review_limit` 不大於父；r5（finding 13）：`max_concurrent_jobs_global`、`max_concurrent_jobs_per_subscription` **等於**父（子 claim 出現前後 `effective_concurrency_limit` 不變，m5-owner-11 的 min 語意不被子 claim 拉低）；`allowed_git_operations`＝父 ∩ {`CreateCandidateRef`、`RecycleCandidateRef`、`DeleteBranch`、`Archive`、`Resync`}（**不含** `FormShipCandidate`、`Merge`、`CreatePullRequest`、`CloseIssue`：子 claim 的產物是 candidate，由父 claim 整合後才 ship；r7c（m5-owner-64）：子 claim 不自行 ship／merge，驗收標準滿足後等待父整合，由父 merge 後的結案交易以 (c′) 結案，第 6、8 點）；`auto_adopt_judgment` 為父的子集（M5 皆空）；`independence`、`api_fallback`、`cancel_running_on_tighten`、`require_plan_review_on_risk`、`blocked_ask_after_secs`、`same_uid_opt_in` 照抄；`measurement_freeze`＝父的值（m5-owner-17：子 claim 也綁同一凍結）；`child_claim_allowance`＝None（深度 1）。**預算**（r5，m5-owner-23；取代 r4 的「`reserve child:<c>`＋結案時 `release`＋`reserve child-spent:<c>`」——該路徑在既有轉移表下全是 `InvalidTransition`，且有結案後 late settle 的超支時序洞）：子 claim 的 claim budget limit＝`budget_units_per_child`；建立交易在父的 claim-scope budget 寫一筆 **hold 類 reservation** `Hold`（`reservation_id="hold:<child>"`，§4.3b），受 `ledger_apply` 的 Overspend 檢查；子 claim 自己的 job 照既有 Estimate→…→Release 在子 budget 上走，受子 budget 的既有 Overspend 約束（≤ held）。**子 claim 結案交易不做任何預留轉換**；Core 檢查點在子樹（子 claim 與其後代）全部結案、且子樹所有 claim／round budget 上的 reservation 最後一筆都是 `Release` 之後，才在單一交易寫 `HoldSettle`（＝子樹 Settle 合計）與 `HoldRelease`（＝held − settle）——未用完的配額此時才回到父，實際花費永久占父 budget；結算後子 budget 被觸發器封存（`budget_ledger_child_hold_sealed`）。`root_cost`（`budget.rs:330`）只加 `Settle`，`HoldSettle` 不重複計（F-BUD3、F-CHD6、F-CHD7、F-BUD6）。**子授權寫入守衛**（r7c，m5-owner-64 (d7)）：任何為有 spawn 列之 claim 寫入授權新版本的 store 交易（`insert_authorization_version_tx`，`write.rs:2039`；含 CLI `revise_authorization`，`cli.rs:750`），新版本必須 `authorization_within(新, rederive_child_authorization(父最新, 子現行))`，否則以既有 refused 錯誤拒絕、不寫任何列；spawn 交易的子授權 v1（`write/m5.rs:1465`，此時 spawn 列尚未寫入）不經此守衛，第 5a 點的同步收窄（`write/m5.rs:1632`，寫入值即 rederive 結果）必然通過；無 spawn 列的 claim 照舊（F-CHD29、F-CHD14）。（實作期修訂，見 §4.15a WP16）：2026-10-30 追認 (d7) 的涵蓋範圍＝所有 spawned 子授權寫入（不只 CLI `revise_authorization`），寫入值永不寬於 rederive 結果；WP16 自有 `m5_chd13_spawned_child_keeps_wait_and_child_output` 因此改驗 `child_inputs`，不屬 M1～M4 期望變更（§4.15a WP16 第 11 點）。
4. **建立交易**（store `spawn_child_claim`，單一 IMMEDIATE 交易，依序）：重讀父 claim、父最新授權版本與 `child_claim_spawns`；r5（finding 10）：父最新授權版本 ≠ `intent.parent_authorization_version` → 整體回滾、回 `ParentAuthorizationChanged{expected, actual}`（不寫任何列，下一 tick 依新授權重推）；同 (parent, name) 已有 spawn 列 → `intent_digest` 相同則回報已建立（冪等）、不同則 `SpawnConflict`；`source=ParentAllowance` 時寫 `ChildClaimAuthorized{child, name}`（origin＝core）與 `decision_clock`；寫子 spec；寫 `claims`（`claim_id`＝`<parent>+<name>`（實作期修訂，見 §4.15a WP16）、`root_claim_id`＝父的 root、`parent_claim_id`、`child_name`、`issue_ref`／`repo`／`target_branch`＝父的值）——**0006 新增**、掛在既有 `claims` 表上的 INSERT 守衛 `claims_parent_open_same_target` 與既有唯一索引 `claims_child_name`（`0002_m2.sql:27`）再擋一次（r5 更正 r4 的「既有觸發器」措詞，finding 9）；寫子授權 v1（`authorization` 表，`0001_init.sql:55`）、子 claim budget、父 budget 的 `Hold`（寫入 `budget_holds`，經 `ledger_apply`）；父在 lane 則寫同一 lane 的 `claim_lanes`；寫 `child_claim_spawns`（觸發器核對子 claim 列、父未結案且非子 claim、decision 存在、父 hold 金額相符）；最後寫 `claim_clock`（觸發器 `claim_clock_child_requires_spawn` 要求 spawn 列已在）。**強制層的誠實描述**（r5，finding 8）：子 claim 只由 Core 建立靠三層——(i) CLI 沒有任何建立子 claim 的入口（`submit --parent` 不存在，F-CHD1）；(ii) 經 store API 走提交路徑寫 `claim_clock` 的子 claim 必須先有 spawn 列（觸發器）；(iii) 直接 `INSERT INTO claims(parent_claim_id…)` 不經 `claim_clock` 也能存在——SQL 層**不**阻止，但 `claims` 是受稽核的可變表，直連寫入留下未成對的 observed（`UnattestedMutation`，定稿 blocker (s)），且第 1 點的 `SpawnRecordMissing` 讓 M5 父 claim 在該子 claim 存在時阻擋（I-CH1；F-CHD2、F-CHD13）。
5. **冪等與 Core kill**：子 claim id 由 (parent, name) 確定性產生，intent 只依 facts 推得；交易內任一點 kill → 整體回滾，重啟後重推得同一 intent 再建立；commit 後、Core 回報前 kill → 下一 tick `facts.children` 已有子 claim → `WaitChildren`，不再推出 `CreateChildClaim`；同 (parent, name) 不可能有兩個子 claim 或兩筆父 hold（PK、`claims_child_name`、`child_claim_spawns` 的兩個 UNIQUE、`budget_holds` 的 `UNIQUE(reservation_id, kind)` 與觸發器核對；F-CHD8、F-CHD15）。兩個 Core tick 同時推出同一 `CreateChildClaim`（例如重啟競態）→ IMMEDIATE 交易序列化，後者見到 spawn 列走冪等分支（F-CHD18）。
5a. **父授權在子 claim 建立後變更**（r5，finding 10）：任何寫入父授權新版本的 store 交易（`AuthorizationChanged`，含第 2 點的 approve 補 allowance）在**同一交易**對每個未結案、有 spawn 列的子 claim 寫一個新授權版本＝`rederive_child_authorization(新父授權, 子現行授權)`（逐欄取較嚴者，永不放寬），父的 `cancel_running_on_tighten` 對子 claim 同樣生效（沿用既有收緊路徑）；所以任何時刻 `authorization_within(子最新, 父最新)` 成立（F-CHD14）。r7c（m5-owner-64）更正：上句在 r5 只對父授權變更路徑成立；直接修改子授權（CLI `revise_authorization` → `insert_authorization_version_tx`，原本只做 `validate`）是 fail-open，現由第 3 點的 (d7) 寫入守衛在所有寫入路徑強制（I-CH7；F-CHD29）。2026-10-30 編排者已追認本點更正（不屬 M1～M4 期望變更）（實作期修訂，見 §4.15a WP16）。
6. **子 claim 失敗對父的影響；父結案對子 claim 的級聯**（r7c：加父 done 的分區級聯，m5-owner-64）：Core 建立的子 claim 以 reject 結案（含撤回、逾時後被拒）→ 父推導 `Blocked(ChildClaim{ChildNotDone{child}})`，**不自動重建**（同 (parent, name) 只能建一次）；主 agent 可核准 spec 變更（既有 `ApproveSpecChange`，重新規劃不依賴該子 claim）或 reject 父 claim，其回答依 §6.3／§6.4 分類（映射不唯一 → 預設計入）。M1～M4 既有、沒有 spawn 列的子 claim 行為不變（F-CHD9）。父 claim reject（主 agent、cancel 或逾時後被拒）→ 同一結案交易對每個未結案子 claim：r5（finding 14）先寫一筆 Core 的 `Reject{reason: "parent_closed:<parent>"}` decision（origin＝core，含 `decision_clock`），再以 reject 結案、`closure_json.decided_by`＝**該 decision 的 id**（不再填字串 `core`），並對其 running job 寫 `job_cancel_requests(reason_kind='claim_rejected', origin='core')`（`0004_m3.sql:41`），確保 Cleanup Zero（F-CHD10、F-CHD16）。**父 claim done 的分區級聯**（r7c，m5-owner-64 的 (c′)）：父 claim 以 done 結案（merge 對帳後推出的 `Close`；store `close_claim_tx`（`write.rs:7972`）的 Done 分支呼叫 `cascade_parent_done_tx`，與父 closure 在同一 IMMEDIATE 交易，M5 閘門同 reject 級聯）時，對每個**未結案、有 spawn 列**的子 claim 分區處理：(a) **已整合**——交易內以 tx 載入子 facts，`child_output_ready` 回 Some(c)，且以交易內的父 facts 呼叫 `child_output_integrated(父, 父 ship 的 source, c)` 為真（以 ship 的 source 為起點、不用 current source：`Archive` 是 merge 後的 closing 操作）→ 寫 `Closure::Done(DoneRecord{ship_candidate: 父的, merge_operation: 父的, merge_commit: 父的, closing_operations: 子 claim 在 c 上成功的 closing 操作})`；(b) **其他未結案者**（spec 變更後不再被對應、從未整合、merge 後才改變或不再就緒）→ 沿用上述父 reject 級聯單元：先寫 Core `Reject{reason: "parent_closed:<parent>"}` decision，再以 reject 結案並取消其 job；(c) 已結案者（含 merge 後被 `thala cancel` 者）不動。**不回滾父 Done**（分區結果不撤銷父 Done）：merge 已入 target、不可逆，分區結果不構成回滾理由，fail-closed 只放在 merge 前的守衛（第 8 點）。已整合子的 DoneRecord 借用父的 ship／merge（`ship_candidate`、`merge_operation`、`merge_commit` 取父值），`closing_operations` 只取子 claim 在就緒 candidate 上成功者；父 DoneRecord 指不到父的 ship candidate（無 `ship_source`）時無從判定整合，所有未結案子 claim 走 reject 分區、仍不回滾父。未整合的未結案子 claim 一律以 `parent_closed:<parent>` reject。只有 store 的真錯誤（I/O、約束）會讓整筆交易回滾——父子都維持未結案，下一 tick 由 git history 重推 `Close` 重試（冪等），Core 須讓錯誤可見（§13.5 第 13 列）（實作期修訂，見 §4.15a WP16）。兩種級聯由 `closure_kind IS NULL` 的 UPDATE 守衛（`write.rs:7985`）互斥；子 claim 的 candidate ref 在同一交易設 `retain_until`＝父 closure＋retention（`write.rs:7994`）；同一 tick 稍後處理到已被級聯結案的子 claim 時，推導回 `Close(既有 closure)`，Core 視為已完成、不當錯誤（F-CHD26～F-CHD28、F-CHD39、F-CHD44）。兩種級聯都不動任何 hold：被取消的 job 之後 terminal、settle，Core 檢查點等子樹全部終態才結算（第 3 點；F-BUD6）。父 claim 結案前子 claim 的 candidate ref 不回收（L1731；F-GC1）。
7. **與 cohort 計數的關係**：子 claim 繼承父的 issue、target 與 lane，`cohort_membership` 與根 claim 相同；work item 併合以 `parent_claim_id` 區分——根 claim 決定 outcome、`first_claim_outcome`、`reopen_count`；子 claim 列 `child_claims`，其介入與成本累加到根 item；**子 claim 不另成 work item、不進分母**；`lane_caps` 只計根 claim；3+ 並行認證以不同根 claim 計（F-CHD11；§5.4 第 7 點、§8.4）。子 claim 的 job 照常受並行上限與預留約束（§8.2 第 5 點）。
8. **candidate 形式與非 `SatisfyUntilDone` 子 claim 的結案**（r7c：m5-owner-64 裁決 (c′)，取代 r4「確認是否需要 `Merge`；若需要，以既有 `AuthorizationInsufficient` 阻擋並交編排者裁決」的待確認寫法；子授權照第 3 點、不放寬）：
   - **裁決前的實際行為**（WP16 r12 實測；§14.6 WP16-01）：done 的唯一產生點是 merge 對帳（`next_step.rs:3931`～`:3995`），`DoneRecord` 三欄必填；子授權缺 `FormShipCandidate`／`Merge` 時實際推出 `Ask(RejectOrAdjustAuthorization(kind))`，只有 `Resync` 走 `AuthorizationInsufficient`（`:5117`～`:5126`），與 r4 原文不同。結果是 queue 首位的子 claim 一直向主 agent 發問、同 target 的其他 claim（含 trial branch 上的 cohort claim）永遠 `Waiting(MergeQueueTurn)`，hold 也因子 claim 不結案而永不結算。
   - **candidate 形式**：Blob 收取與 ship 有缺口（`harvest.rs:665` 對非 Git identity 判 BranchMutation；`form_ship_producer`（`next_step.rs:6853`）需要 commit），依 m5-owner-16 降為 Git candidate（§14.6 WP16-02）。
   - **子 claim 端：等待父整合**。有 spawn 列（`facts.spawn_record` 為 Some）的子 claim，在 `child_output_ready` 的條件（§4.3a）除「不在 merge queue」以外全部成立時，推導 `Producer::WaitParentIntegration(父)` → `Waiting(ParentIntegration(父))`。此分支位在 Resync 段（`next_step.rs:4114`）**之前**：否則父 merge 移動 target 後，同一 tick 稍後處理的就緒子 claim 會先 Resync、產生新的已採信 candidate 而脫離父的 lineage（P0-A）。子 claim 已在 merge queue 中時，同時送出 `ClaimNotReady` 離開 queue（P0-F）；父端只在子 claim 離開 queue 後才看到就緒。就緒條件未齊而推導走到 `:4327` 的 `EnqueueMergeQueue` 時，spawned 子 claim 一律改推 `WaitParentIntegration`。因此 spawned 子 claim 永不進 queue、永不推出 `FormShipCandidate`／`Merge`、永不發 `RejectOrAdjustAuthorization`（I-CH8）。
   - **子 claim 的 closing 操作**：子 plan 的 `required_closing_operations` 必須 ⊆ {`CreateCandidateRef`}；Git candidate 另須有 live candidate ref，而 ref 只由既有 `candidate_ref_producers`（`next_step.rs:5703`；plan 要求且授權含 `CreateCandidateRef` 時）在已採信 candidate 上建立，所以 Git candidate 的子 claim 必須 plan 要求、且子授權含 `CreateCandidateRef`；DoneRecord 的 `closing_operations` 只取這些在就緒 candidate 上成功的操作（P0-D）。不符——plan 要求其他 closing 操作、Git candidate 而 plan 未要求或子授權不含 `CreateCandidateRef`，或父 plan 沒有任何 integrator stage 宣告 `StageInput::ChildOutput(name)`（例：`ClassifyChildren`、development 父 claim 的研究子 claim）——→ 子 claim 推導 `Blocked(NoLegalPath{diagnostics: [ResourcePolicy(原因)]})`，用既有變體、不新增（2026-10-30 編排者追認為現行規則，歷史見 §14.6 WP16-09），不得無告警地停在 `Waiting(ParentIntegration)`。
   - **父 plan 欄位 `parent_declares_child_output`（CC1b，2026-11-02 父 plan 資訊裁決）**（實作期修訂，見 §4.15a WP16）：`ClaimFacts.parent_declares_child_output` 為 `Option<bool>`。有 spawn 列時 store loader（`facts.rs`）每次載入都讀父**最新** plan，缺少或無法解析填 `Some(false)`；legacy 無 spawn 列為 `None`。`Some(false)` 子端維持 `Blocked(NoLegalPath{ResourcePolicy})`；`Some(true)` 且就緒者推 `WaitParentIntegration`；`None` 不走本分流。純函式 `plan_declares_child_output` 實際掃描所有 plan.stages 的 inputs 是否含 `ChildOutput(name)`，未另查 stage 是否為 integrator；與上文「integrator 宣告」措詞的差異依程式寫明，不自行補角色條件。
   - **父端：取用**。`m5_child_claim_producers_hook`（`next_step.rs:6107`）對有 spawn 列、未結案的子 claim：在 `facts.child_outputs` 內 → 派 integrator（第 9 點 (a)），否則維持 `WaitChildren`；子 claim 已 Done 的分支保留（取其 terminal candidate，同樣放進 `child_inputs`）；子 claim 已 Reject → `ChildNotDone`（第 6 點）。無 spawn 列的舊子 claim 照既有路徑（F-CHD9）。
   - **父端：merge 前守衛（fail-closed）**。位於 `let Some(source_id)`（`:4310`）之後、`:4327` 之前，涵蓋所有 queue 狀態，只在 `facts.child_spawns` 非空時生效：plan 以 `ChildClaim(name)` 對應、且 integrator 宣告 `ChildOutput(name)` 的每個 spawned 子 claim，必須「未結案、在 `child_outputs` 內，且 `child_output_integrated(父, current source, 該 candidate)` 為真」或「已 Done 且其 terminal candidate 在 lineage 內」；不成立 → 改推 hook 的 producer，已在 queue 中則送 `ClaimNotReady`（現行只在 `:4291`、`:4355` 送出）。這個守衛同時補上「父的 gate evidence 會一併滿足 AC-pN（`harvest.rs:1392`～`:1407` 取同 gate 的全部 MachineGate 驗收標準）而不必取用子產出」的語意洞（§14.6 WP16-04）。merge 之後不設阻擋守衛，交給第 6 點的分區級聯（P0-B）。
   - **子產出 materialize**（實作期修訂，見 §4.15a WP16 第 12 條）：integrator job 帶 `child_inputs` 時，合併後 launch 解析各子 candidate 的 live ref、prompt 列出子 claim、子 candidate 與 commit（§13.5 第 38 列；F-CHD41、F-CHD42；`m5_wp16_integrator_launch_resolves_child_candidate_refs`、`m5_wp16_integrator_prompt_lists_child_outputs`）。r12 的 F-WF5 直接以 store API launch、未經 launch materialize 路徑，是歷史 fixture 覆蓋邊界，不能作為該路徑的驗證；現有 helper fixtures 與普通 F-WF5 也不等於 F-WF8 的完整 T2 情境，實際狀態見 §14.6 WP16-11。
   - **解讀**：子 claim 的 done 不是子 claim 自己推導出的，而是父 merge 對帳（V8）在同一交易的確定性後果，與父 reject 級聯同一模式；這觸及計畫 §7.4 的 done 定義（L703）與 §5.4「parent 只依賴 child terminal artifact」（L565），已由 owner 以 m5-owner-64 接受（§0.4 C-17）。
9. **樣本**（m5-owner-16：各一例）：(a) research multi-producer→integrate：coverage lane 的 research 父 claim（授權帶 allowance 涵蓋 producer 名稱）→ Core 自動建立 N 個 producer 子 claim → integrator 以多子輸入 (i) 整合（F-WF5；r7c，m5-owner-64，取代 r4 的「以 `CandidateOrigin::ChildOutput`（`write.rs:2629` 驗證）整合」：該 origin 只能表達一個子 claim、且 production harvest 只產生 `JobOutput`，§14.6 WP16-03）——父 plan 的 integrator stage 宣告的每個 `ChildOutput(name)` 都在 `child_outputs` 內後，**只派一次** integrator job：每個名稱推出相同的 `Producer::Stage`（以 `producers.contains` 去重），部分就緒時推 `WaitChildren(未就緒者)`；`InputManifest.child_inputs`＝{name → 子就緒 candidate}、`candidate_input`＝None；以 spawn 列為閘門而不是以 N≥2 為閘門，N＝1 也走同一路徑；「只派一次」＝每輪至多一個該 stage 的 ReadyJob，Retry、SemanticRepair、IntegrationRepair 照常。產出 candidate 的 origin 是既有 `JobOutput`（`harvest.rs:700 builder_candidate_lineage`；單次 integrator 的多子輸入由 `child_inputs` 承載，實作期修訂，見 §4.15a WP16）；store 的 `insert_candidate_with_touched_paths_tx`（`write.rs:2827`）對每個 `child_inputs` 值寫一條 `child_output` 邊（`candidate_edges` 的 PK 與 CHECK 已容許，`0002_m2.sql:83`～`:88`），只驗靜態事實（candidate 存在、屬於 `<parent>+<name>` 且該子 claim 有 spawn 列、已採信），不沿用 legacy 分支的「子 claim 最新已採信者」規則（否則子 claim 一有更新的 candidate，harvest 交易就整體回滾，F-CHD33）。`CandidateOrigin::ChildOutput` 保留給無 spawn 列的 legacy 路徑（F-CHD31、F-CHD32）；(b) generate/select（`next_step.rs:3262` GenerateSelect，F-WF6）：selector job（`SelectionContract.selector` stage，`candidate_input`／`ship_candidate_input` 皆空）輸出 `recommended`，其 ID 須屬 `seed_inputs`（candidate ID→BuildId）且 BuildId 對得上 candidate；合法才產生 subject＝`Candidate(推薦 ID)`、verdict＝`Pass` 的 evidence，criteria 取 `SelectionContract.criteria` 中對得到 spec 驗收標準者；(c) pairwise（`next_step.rs:3427` CompareTournament，F-WF9）：comparison job（第一個輸出 Review 的 reviewer stage，兩種 candidate input 皆空）輸出 `preferred`，須是 left／right seed 的 BuildId 各唯一解析（本 claim、現行 spec、已採信）出的候選 ID 之一，不是字面 `left`／`right`；合法才產生 subject＝排序後 `CandidatePair`、verdict＝`Preferred{winner}`、surfaces 含 `Spec`（兩端皆 Git 時另含依 pair 順序的 `WorkDiff`）的 evidence；(b)(c) 缺欄位、型別錯誤或解析／集合條件不符，harvest 判 `OutputInvalid`、不產生 evidence，一般 candidate review 仍走 `findings` 契約（實作期修訂，見 §4.15a WP16 第 13 條）；ship 流程的 gate evidence 對 `ShipCandidate` subject 另補 `Base` 面（GS2，實作期修訂，見 §4.15a WP16 第 14 條）；三者皆 daemon 端到端，並各有一例 RC 實機證據（F-WF8）。三者都在 coverage lane，不進 cohort。**launch 與 harvest 交叉引用、證據邊界**（實作期修訂，見 §4.15a WP16 第 13 條）：(b)(c) 的 job 在 launch 端由 `selection_prompt_section` 把 seed 候選的 ID／commit 與輸出欄位名交給模型（第 13 條 launch 子段、§13.5 第 49 列），harvest 端依 (b)(c) 的集合條件收取（§13.5 第 48 列）。fixture 證據僅限：`harvest.rs` 與 `launch.rs` 的單元測試、`workflow_samples_tests.rs` 的 `s9_generate_select_daemon_e2e`、`s9_pairwise_compare_daemon_e2e`（fake harness 的 daemon 端到端）；這些與 prompt 文字宣告都**不視為**已通過 F-WF8——三種樣本（含 (a)(b)(c)）各一例的 RC 實機證據要求不變，尚未取得。
10. **A→B dogfood（P3 形式，維持 r3）**：A（準備）＝主 agent 為某 hardening issue 起草 spec 時判定需研究（在 Thala 外完成，不派 agent job）；B＝coverage lane 的 research **根** claim（主 agent 提交；B 不是子 claim，與第 1 點的 Core 建立無關），完成後 done；主 agent 把 B 的結論寫進 development spec，以 `--spec-input B` 提交 development claim（store 寫 `claim_spec_inputs`，觸發器要求 B 已 done 且只能在提交交易內登記，F-WF3、F-WF4）。該 development claim 若在凍結期間提交，照常進 cohort。證據：B 的 closure、`claim_spec_inputs` 列、development spec 引用 B 的結論、最終 merge（F-WF7）。**`--spec-input` 只收根 claim**（r7c，m5-owner-64；新增規則，不是維持既有）：輸入 claim 有 parent（`claim.parent.is_some()`）即拒絕——Core 建立的子 claim 即使經 (c′) 以 done 結案，也不得作為 spec input（它的 done 借用父的 merge 紀錄，結論應經父 claim 進入）；domain `validate_submit_m5`（`measurement.rs:394`～`:402`）與 store 提交路徑 `submit_claim_m5`（`write/m5.rs:175` 起）同義判定，SQL 觸發器（`0006_m5.sql:143`）只驗 done，不改 DDL（F-CHD43）。
11. **root 成本**：既有 `load_cost_view`（`facts.rs:3092`）彙總根與子 claim；子 claim 的 settle 計在子 claim 自己的 budget，不與父 budget 上的 `HoldSettle` 重複（r5；第 3 點、§4.3b）。

**F-CHD12 相容性邊界**（實作期修訂，見 §4.15a WP16 第 16 條）：新增欄位的既有建構點只准機械補預設值，既有 M1～M4 斷言不變；精確核准的差異與明示待 owner review 區依 F-CHD12 清單逐筆比對。pending 是可被精確登記、但尚未核准的狀態，不是對未列差異的通用豁免。

### 11.3 十類故障注入（S11；D-25；Q-A11 (a)；契約：`InjectionKind`、`FaultInjectionRecord`；J22）

**執行方式**：`docker/tests/m5_trial_driver.py --mode fault --scenario INJ-nn`（彩排、實跑、注入同一支，S-13；沿用 `docker/tests/wp14*.py` 的 F-編號入口）。每個情境一張 fault_injection lane 的專用 claim（issue `inject/<INJ-nn>`；r2：target 一律為 `m5-inject`，store 層強制）→ 等到 precondition（driver 以 `thala status` 讀回確認，未滿足不注入，F-INJ-12）→ 注入 → 等收斂 → `doctor --exit-gate`（drain 狀態）→ 寫 `FaultInjectionRecord` 到 `docs/m5-exit/faults/<run>.jsonl`。**不疊加在 cohort claim 上**；INJ-02、INJ-03、INJ-04 影響全容器，只在無 cohort active claim 時執行，否則排隊（S-40；Q-D12）。INJ-05、INJ-06 用 fake 即可；其餘用 claude haiku 最小 spec；全部在包絡內。

| ID | 類別 | precondition | 注入 | 收斂斷言 | M4 入口 | fixture 函式 |
|---|---|---|---|---|---|---|
| INJ-01 | Core kill | builder running，且 ≥1 筆已 Reserve 未 Settle | `kill -9` Core | 同 generation 重新接上、無新 attempt、0 丟 job、`ReservationAuditView` 無 double settle | F-C8A1（`wp14.py:46`） | `m5_inj01_core_kill_mid_builder_keeps_generation_and_budget` |
| INJ-02 | daemon kill | reviewer running | `kill -9` daemon | instance／pid／generation 不變，thala-init 重啟 daemon，job 照跑 | F-C8B1（`wp14.py:45`） | `m5_inj02_daemon_sigkill_during_review_keeps_instance` |
| INJ-03 | full container restart | merge intent 已寫、ref 未更新 | `docker kill`＋`thala-ctl up` | intent 重用、確認 absent 才新 attempt、不重複 merge | F-C8C1（`wp14.py:47`） | `m5_inj03_container_restart_after_merge_intent_reuses_intent` |
| INJ-04 | hot upgrade | ≥3 個 claim 各有 active job（全為注入 lane） | promote 相容 release（無 migration） | job 不斷、同 generation；exit-gate 等 `git_effects_open` gate 關閉、reconcile 完成後才判定；r2：promote 後同樣跑 `rc_subset_fixtures`（§5.7 (f)） | F-REL1（`wp14.py:51`） | `m5_inj04_hot_upgrade_with_three_active_claims_no_job_lost` |
| INJ-05 | provider／config corruption | pi Vertex job running | 破壞該 harness 設定或 profile | 分類 `executor_config`、只影響該 subscription／provider、其他 claim 照走 | F-C6S3（`wp14.py:52`） | `m5_inj05_provider_config_corruption_isolated_to_provider` |
| INJ-06 | selection mismatch | planner 指定 model X | fake harness 回報 model Y | C5 拒收、history_only | F-X1a（`wp14.py:54`） | `m5_inj06_selection_mismatch_rejected_history_only` |
| INJ-07 | candidate production-state access | candidate-test job running | 嘗試讀 `/state`、寫共用 store | EACCES、gate 失敗 | F-CT1／F-CT2 | `m5_inj07_candidate_state_access_denied_eacces` |
| INJ-08 | build-id mismatch | candidate 與 Core build-id 不同 | `pause_core`（`wp14b_cases.py:407`）後換 build | #1302 history_only、不 ship；#1302 計數看「未被攔下的事件」 | F-CT7、F-CT6 | `m5_inj08_build_id_mismatch_history_only_no_1302` |
| INJ-09 | target movement | 注入 claim（target＝`m5-inject`）approved、未 merge | `thala-ctl advance-target --branch m5-inject` | CAS 失敗→重建→重新 verify→rebind→ship（同 F-C7R5）；`m5-trial` 不受影響 | F-MQ1（`operation.rs:1295`） | `m5_inj09_target_moves_after_approval_resync_rebind` |
| INJ-10 | C9 concurrent claim | fixture legacy 的 fence 期間 | 向 fixture legacy 提交 claim | 第二次掃描偵測並停止；**不碰真 legacy** | F-C9-2 | `c9_concurrent_claim_during_fence_m5_rc` |

收斂（每場次後）：exit-gate `Pass`、丟 job＝0、witness `Consistent`、ops 稽核 `Clean`（F-INJ-11）；任一 FAIL 保留現場（不自動清理、不重啟 driver），寫 JSONL 後停止。注入期間驗 D-27：Core 不在時 `status`／`doctor` 降級為唯讀直讀並標示（O-27 維持，Q-B11 (a)；F-INJ-13）。條件式項（D-02、D-29）若在注入或 cohort 期間重現，立即開包（Q-C10）。

### 11.4 cleanup 出關命令（S12、X5；D-28；契約：`CleanupGateView`、`ExitGateVerdict`；I-CZ1；J24）

1. `thala doctor --exit-gate`：重用 `cli.rs:1098` 起的 `orphan_worktrees`／`residual_local_branches` 計算與 `disk.rs:352 thala_ref_inventory` 的 ref 分類，輸出 `CleanupGateView`；`Pass` 退出 0、`Fail`／`RefusedActiveJobs` 退出 3（F-CZ1、F-CZ2）。doctor 唯讀，不順手清除（保留證據）。
2. **「殘留暫存 ref」對應表**（C-10）：計入＝已結案 claim 的 builder 工作分支、ship candidate 工作 ref、conflict preview 暫存 ref、`refs/thala/audit/*`；不計入＝依 §17F.7 保留中的 candidate ref（L1719）與未結案 claim 的 ref。WP17 以 `worktree.rs` 各 doctor 產生點（`TemporaryRefResidual`、`ThalaRefResidual`）逐項對照寫成單元測試表（F-CZ3）。
3. `candidate_refs_unaccounted`：結案 claim 名下、`candidate_refs` 無保留理由且無回收紀錄的 ref，必須 0（F-CZ4）。
4. ReleaseSwitch 期間 worktree 移除／prune／ship ref 回收受 `git_effects_open` gate 約束（D-30 已查證）；INJ-04 後 exit-gate 要在 gate 關閉、reconcile 完成後判定（F-CZ6）。
5. **candidate ref 到期回收由 Core 執行**（owner R62，2026-11-17；§17F.7 的 M5 實作口徑；實作期修訂，見 §4.15a 出關修正包 P2b）：已結案 claim 的 candidate ref 過了 `retain_until`，且 `candidate_ref_recyclable` 回 Ok（父 claim 已結案、沒有 evidence 或子 claim 引用）時，Core 每個 tick 的清理步驟（`core_loop.rs` 的 `run_tick` 在 `cleanup::run` 之前呼叫 `cleanup::recycle_expired_candidate_refs`）自動以既有 `RecycleCandidateRef` git 操作回收。流程是：先寫入意圖；以建立時的 commit 做 CAS 刪除 ref；依刪除後觀測到的狀態記錄結果；成功後由 `write::recycle_candidate_ref` 寫入 `recycled_by`。這是 Core 的清理職責，不需要 claim 授權含 `recycle_candidate_ref`（凍結 v4 範本都不含）。ReleaseSwitch 期間同樣受第 4 點約束。因此在 Core 正常運作時，第 3 點的 `candidate_refs_unaccounted` 只會在到期後、下一個 tick 前短暫出現。（實作期修訂，M5 出關整合修正包 P8b）產出該 candidate 的 worktree 尚未持久標記刪除時延後回收，否則該 worktree 的清理會永遠得到 `OutputNotPreserved`；延後期間這個 ref 仍計入 `candidate_refs_unaccounted`，worktree 清理卡住時由此揭露。例外是 ref 被改指到建立時以外的 commit：這屬於永久失敗，只留操作紀錄、不刪除，仍計入 unaccounted，需要人工調查。JEV 資料集引用檢查仍未判定（Q-C5）。

### 11.5 GC 讀回（L1733；X5；D-24；Q-A18 (a)）

1. **時點**：T4，cohort 與注入全部結案、`thala-ctl exec drain` 後 0 active job（`--prune=now` 會清未被 ref 引用的物件，並行中不得執行；RK-10）。
2. **位置與入口**：容器受管 repo（`/git/repo`）；`docker/tests/m5_gc_readback.py` 經 `thala-ctl exec-root m5 gc-readback`（新白名單項，N-3；ops 紀錄 `declared_purpose=gc_readback`，由 hook 固定產生，不計介入，F-AUD6）。r2（finding 15）：白名單 argv 恰為 `m5 gc-readback`（`$# -eq 2`，無自由參數）；容器內子命令 `thala m5 gc-readback` 自己做前置檢查——drain 已完成、`doctor --exit-gate` 為 `Pass`、`active_jobs==0`，任一不符即退出 3（`REFUSED`），不依賴外層腳本先檢查（F-GC4）；受管 repo 路徑與 ref 清單由子命令從 store 讀出，不收參數。
3. **步驟**：經正式 host 入口時，`thala-ctl exec-root m5 gc-readback` 先將受管 repo 快照存到 host 備份目錄，再呼叫容器命令；容器子命令先檢查 root、drain、active jobs 與 exit-gate，通過後才列出 cohort 期間 reject、squash merge、子 claim 結案三種情境的 candidate ref 與 tree id，並在 `git gc --prune=now` 前重做前置檢查（F-GC2、F-GC4）。GC 後逐一遞迴讀回 tree 與其中非 gitlink 物件（F-GC3）。注意 host 快照發生在容器內前置檢查之前；其保留與還原缺口列 §14.6 WP17-01。
4. **讀回失敗**：任一 tree／非 gitlink 物件缺失時，容器先在 stdout 輸出含完整 `scenarios`、`missing` 與 `empty` 的 JSON 報告，再以退出碼 4 結束；stderr 第二行診斷為「診斷：GC 讀回：缺少物件」。host 腳本辨識此失敗仍將含 missing 清單的報告存入 `gc-readback/`，然後以 4 報告 T4 FAIL；前置檢查拒絕仍是退出碼 3，兩者不可混淆。
5. **空情境與 gitlink**：三個情境清單皆空時報告 `empty: true`，這本身不是容器讀回失敗；host `m5_gc_readback.py --require-nonempty` 才將空報告判為失敗，且先保存 evidence。T4 runbook 執行時帶此參數。遍歷 tree 時略過 mode `160000` 的 gitlink，因其 commit 物件屬於另一個 repository，不以本庫 `cat-file` 缺失判讀為遺失。
6. **root GC 後擁有者**：Unix 上 root 執行 GC 後，依 GC 前 `.git` 目錄的 UID/GID，遞迴還原 `.git` 內非 symlink 項目的擁有者（執行環境中應為 `core_uid`／`core_gid`）；不跟隨 symlink。還原失敗以退出碼 4 回報。
7. **T4 時鐘倒退**：報表把晚於執行時 `now` 的 `terminal_unix` 視為無效並 fail-closed。WSL 時鐘倒退時，job 剛結束即執行 `report --finalize` 可能暫時因終態時間在未來而遭拒；等時鐘追上後重跑可通過，不得為此改寫時間戳或放寬檢查。父開子關沿用 `thala-git/tests/gc_readback.rs:195` 的情境，升級為 daemon 級（F-GC1）。

---

## 12. 測試計畫與 fixture 總表

### 12.0 總則

1. **契約先測**：WP1／WP2／WP3 的純函式、SQL 觸發器與 store API fixture 必須在任何行為包合併前全綠；行為包只能讓契約 fixture 維持綠，不得改其期望（要改＝契約變更，回 §4.0 第 7 點）。
2. **#1302 原則**：測試測候選版本本身，不讀寫 `$HOME` 下的真實設定或狀態；容器測試只用 fake harness（`thala-fake-harness`，新增 `copilot`、`probe_peers` 模式）、fake gh（`docker/ci-fake-gh`）、fake Vertex／copilot 端點與暫存 volume。RC 實機證據只取自 M5 RC image（ci-release 同 builder 產物），紀錄含 image id、build-id、全部 label，去識別（不含憑證與帳號識別）。
3. **反例必備**：每個「防線」類 fixture 都要有「防線拿掉就紅」的變異點（例：拿掉 `witness_bump` → F-WIT2 紅；peer HOME 改 0755 → F-ISO1 紅；允許事後掛 lane → F-LNE3 紅；回到單 claim 授權判上限 → F-LIM3 紅）。
4. **不弱化**：沿用 m4-flaky-carryover-rulings（不得以 `#[ignore]`、刪除、重試掩蓋；牆鐘門檻改注入時鐘或由設定推導）。
5. **彩排先於實跑**：F-T0-* 全綠才進 T1；RC 實機 fixture 只由編排者以 `thala-ctl sync-creds` 交付的真實憑證執行，付費呼叫受包絡約束，輸出不得含憑證（沿用 WP14c output_scan，F-SEC1）。
6. **平台**：共同＝Linux＋Windows CI（純 domain／store）；Linux＝需 Linux 行程或檔案權限；Linux root＝CI root 步驟（UID 切換、root 擁有檔案）；容器＝CI container job；RC 實機＝編排者本機。GitHub CI 只在 M5 feature 完成開 PR 時跑（owner 10-17 規則）；每次 push 前跑 preflight-ci；合併後核對 Linux＋Windows CI。

### 12.1 類別

| 類別 | 範圍 |
|---|---|
| 契約（domain 純函式、SQL、store API） | FRZ、LNE、ISS、CLK、INT、RPT、BM、LIM、TIER、RQ、WF、MIG、WIT、TGT、MUT（r2）的大部分；r4：CHD（子 claim）、JPV5 |
| 行為（daemon、harvest、launch、CLI） | PRE、AUD、OPS、ENV、THR、RSV、PAR、QUE、P4、C7R、SHD、VTX、COP、CDX、CZ、GC、WSD 的 Linux 列；r4：JPV（judgment provider）、CHD8～CHD10 |
| 容器（ci-release、fake） | PAR2、PAR9、ISO1～ISO3、ISO10、EGR1、EGR4、AUD1、AUD5、AUD6、AUD11、C7R2、C7R3、C7R7、GHR1、INJ、CZ6、GC2、GC4、BM6、BM9、COP2、COP7、RC4、T0 |
| RC 實機 | 見 §12.2「RC 實機」列；計數於表後 |
| lint | NAM1、SHD3、GHR2、MIG1、SEC1；r4：JPV7 |
| RC 實機（r2 追加） | EGR6、CRD1、RC4（實機部分）；r4：EGR13、SHD8（真 JEV）、WF8（三種 workflow） |
| 容器（r4 追加） | INT12、JPV1、JPV3、JPV4；Linux root：JPV2、EGR10～EGR12 |
| r5 追加 | 契約：BUD1～BUD5、BUD7、BUD9、CHD14～CHD17、INT12（改為純函式表）、INT15～INT17、JPV12～JPV14、JPX4（lint）、MIG10；行為（Linux）：BUD6、BUD8、CHD8、CHD10、CHD13、CHD18、JPV15、JPX1、JPX5；Linux root：JPX2、JPX3；容器：INT14；RC 實機：GHR7 |
| r7c 追加（m5-owner-64） | 契約／單元：CHD20～CHD38、CHD43；行為（Linux）：CHD39～CHD42、CHD44；改寫：WF5、CHD12（白名單） |

### 12.2 fixture 總表（兩稿合併去重；每列：ID｜函式名｜輸入 → 期望（反例）｜平台｜WP）

**凍結、lane、issue、就緒**

| ID | fixture | 輸入 → 期望（反例） | 平台 | WP |
|---|---|---|---|---|
| F-FRZ1 | `s18_1_freeze_install_checks_digest_taxonomy_price_issues_rc_route` | digest、taxonomy、價格表、issues、build-id、路由各改一位 → 皆 `REFUSED` 且不寫列（任一被接受）；補充：`s18_1_freeze_install_refuses_invalid_envelope_parameters` 驗 §5.1 (n)：`max_consecutive_429`／`suspend_basis_points`／`cooldown_secs` 為 0、warn ≥ suspend、適用列 limit 0 → `REFUSED` 不寫列；`s18_1_freeze_install_accepts_envelope_boundaries_and_no_copilot_zero_limit` 驗邊界值與 `NoCopilot` 的 copilot limit 0 可安裝；`m5_frz_install_requires_ready_preflight_matching_build` 驗最新證據 ready、checks 一致與 build-id，缺失或不符即 `REFUSED`（實作期修訂，見 §4.15a WP4） | 共同 | WP4 |
| F-FRZ2 | `s18_1_counted_kinds_must_equal_domain_list` | 少一種計入類別 → `REFUSED`（被接受） | 共同 | WP1、WP4 |
| F-FRZ3 | `s18_1_freeze_row_immutable_and_single_active` | 第二列 install、UPDATE 內容、active 0→1 → 皆拒；supersede 後可再裝（可同時兩列 active） | 共同 | WP2 |
| F-FRZ4 | `s18_1_supersede_keeps_old_cohort_listed` | supersede 後出報表 → `superseded_freezes` 含舊 digest 與其 cohort（舊樣本消失） | 共同 | WP6 |
| F-FRZ5 | `m5_frz5_repo_freeze_drift_blocks_finalize` | repo 凍結檔被改 → `FreezeDrift`、`--finalize` 拒（照常定稿） | 共同 | WP6 |
| F-FRZ6 | `s18_1_development_submit_refused_without_matching_freeze_digest` | 凍結有效時授權無 digest／錯 digest → `REFUSED`；正確者接受且有 `claim_clock`（缺 digest 被接受） | 共同 | WP3 |
| F-LNE1 | `m5_lne1_cohort_membership_default_in` | 凍結後無 lane → Cohort；凍結前或授權未綁凍結（含 v5 遺留列）→ BeforeFreeze；綁作廢 digest → OtherFreeze；綁 active 但無 `claim_clock` → Cohort（item 判 Unmeasurable）（判錯） | 共同 | WP1 |
| F-LNE2 | `m5_lne2_lane_must_be_open_before_submit` | 引用未開或已關 lane → `REFUSED`（接受） | 共同 | WP3 |
| F-LNE3 | `m5_lne3_lane_cannot_be_attached_after_submit` | `claim_clock` 寫入後 INSERT `claim_lanes` → ABORT（變異：拿掉觸發器即紅） | 共同 | WP2 |
| F-LNE4 | `m5_lne4_lane_cap_refuses_dilution` | coverage 第 7 張 → `REFUSED`（接受） | 共同 | WP4 |
| F-LNE5 | `m5_lne5_all_lanes_listed_in_report` | 報表含每個 lane、理由、claim 數（漏列） | 共同 | WP6 |
| F-LNE6 | `s18_1_lane_kind_constrains_workflow_and_issue` | coverage＋SatisfyUntilDone、fault 無 `inject/`、無 lane 的 GenerateSelect、凍結中 `--smoke` → 全 `REFUSED`（被接受） | 共同 | WP1、WP3 |
| F-LNE7 | `s18_1_reopened_issue_merges_into_one_cohort_item` | 同 issue 兩張（"#12"、"12"）各一次介入 → 一個 work item、介入 2（兩個 item） | 共同 | WP1、WP6 |
| F-ISS1 | `m5_iss1_submit_out_of_registry_refused` | issue 不在登記清單且無 rc_defect 事件 → `REFUSED`（接受） | 共同 | WP4 |
| F-ISS2 | `m5_iss2_skip_without_record_refused_with_record_allowed` | 跳號無 skip → `REFUSED`；有 skip → 接受並進報表（跳號被接受） | 共同 | WP4 |
| F-ISS3 | `m5_iss3_skip_cap_blocks_finalize` | skip 2 次（r2：cap 1）→ `--finalize` 拒（定稿） | 共同 | WP6 |
| F-ISS4 | `m5_iss4_rc_defect_issue_added_enters_cohort` | `add-rc-defect` 後提交 bug claim → Cohort（被排除） | 共同 | WP4 |
| F-ISS5 | `m5_iss5_registry_entry_requires_base_commit_and_reproduction` | issues.json 一筆 `base_commit` ≠ 凍結或 `reproduction` 空 → install `REFUSED`（接受） | 共同 | WP4 |
| F-ISS6 | `m5_iss6_skip_requires_reason_kind_evidence_and_signoff` | skip 缺 `skip_reason`／`evidence`／`signoff` 任一 → CHECK 失敗；理由不在三種 → 拒（寫入） | 共同 | WP2、WP4 |
| F-LNE8 | `m5_lne8_lane_open_requires_signoff_reference` | `lane open` 無 `--signoff` → `REFUSED`／NOT NULL；簽註不存在 → 定稿 `signoff_gaps`（開出 lane 且定稿） | 共同 | WP2、WP4 |
| F-FRZ7 | `s18_1_freeze_binds_target_repo_branches_and_base_commit` | `base_commit` ≠ RC source commit、分支不存在或 tip ≠ base、trial＝inject、`tier_set_digest` ≠ 已載入 → `REFUSED` 且不寫列（任一被接受） | 共同 | WP1、WP4 |
| F-TGT1 | `m5_tgt1_cohort_claim_target_must_be_trial_branch` | 凍結有效、無 lane、target＝`main` → `claim_clock` 觸發器 ABORT 且整個提交回滾；target＝`m5-trial` → 接受（變異：拿掉觸發器即紅） | 共同 | WP2、WP3 |
| F-TGT2 | `m5_tgt2_fault_lane_claim_must_target_inject_branch` | fault_injection lane＋target＝`m5-trial` → ABORT；`m5-inject` 無 lane → ABORT；`m5-inject`＋fault lane → 接受（任一錯放） | 共同 | WP2、WP3 |
| F-PRE1 | `m5_pre1_readiness_all_pass_ready_true` | 18 項（r6）Pass → ready；任一 Fail → false（Fail 仍 ready）；補充：第 10 項 `m5_pre1_issue_supply_owner43_registry_matches_cohort_and_excludes_control` 核對 open cohort 集合等於 6 筆登記、登記無 m5-control 且下限讀凍結 `min_cohort_items + skip_cap`；第 16 項 `m5_pre4_host_facts_carry_vertex_shape_bool_not_raw_key` 只傳 Vertex key 形狀 bool；第 17 項由 host 原始事實＋store facts 判定，`m5_pre1_judgment_provider_decided_from_store_facts`、`m5_pre1_judgment_provider_rejects_proxy_bypass_sample`；空、未知鍵與不合法 HostFacts fail-closed，`m5_pre1_empty_unknown_and_invalid_host_facts_fail_closed`；build_id 由 OCI revision label 推得，`m5_preflight_uses_oci_revision_and_derives_build_id`（實作期修訂，見 §4.15a WP4） | 共同 | WP4 |
| F-PRE2 | `m5_pre2_copilot_owner_disabled_fails_unless_waived_route` | 停用訊息＋Full 路由 → Fail；＋NoCopilot＋豁免簽註 → Note（停用仍 Pass） | 共同 | WP4 |
| F-PRE3 | `m5_pre3_quota_feasibility_gate_fails_when_envelope_short` | 估計需求 > 包絡 → `FAIL envelope`（Pass）；補充：Claude 週額度列以凍結換算基準向上取整、缺值或 0 → Fail（`m5_pre3_claude_weekly_quota_uses_frozen_model_rate_and_rounds_up`、`m5_pre3_claude_weekly_quota_missing_or_zero_model_rate_fails`、`m5_pre3_claude_weekly_unspecified_model_uses_conservative_frozen_rate`、`m5_pre3_claude_weekly_unspecified_model_rejects_missing_route_model_rate`）；草稿與 active 凍結的非法包絡參數皆 Fail（`m5_pre3_invalid_envelope_parameters_fail_for_draft_and_active_freeze`）（實作期修訂，見 §4.15a WP4） | 共同 | WP4 |
| F-PRE4 | `m5_pre4_preflight_output_contains_no_credential_material` | 輸出掃描密鑰樣式 → 0 命中（命中） | 共同 | WP4 |
| F-PRE5 | `m5_pre5_egress_sampler_nosamples_fails_preflight` | 取樣器未運作 → `FAIL`（Pass） | 共同 | WP4 |
| F-PRE6 | `m5_pre6_tier_coverage_every_builder_has_eligible_reviewer` | m5-owner-63 的 Full／NoCopilot 角色表覆蓋完整 → Pass；去掉 sonnet → argon builder 列缺口、`FAIL tier_coverage`；DifferentHarness 下 claude haiku＋claude sonnet 列缺口（漏報）。半邊：待 WP4 合併後另包交付 WP12-11 與具名 fixture（實作期修訂，見 §4.15a WP12）；補充：WP4 合併已帶入 `trial_preflight.rs::route_roster` 與同名函式（Full／NoCopilot 覆蓋），去掉 sonnet 的 argon 缺口在 `m5_pre6_missing_sonnet_reports_argon_builder_gap`；DifferentHarness 子例尚未出現，WP12-11 仍待另包收尾（實作期修訂，見 §4.15a WP4） | 共同 | WP4、WP12 |
| F-PRE7 | `m5_pre7_follow_up_policy_required_before_t1` | r6（N3，Q-F4）：凍結草稿 `follow_up_issue_authors` 為空 → J13 `FAIL follow_up_policy`、`freeze install` `REFUSED`（不寫列）；login 含空白或以 `-` 結尾 → 拒；`follow_up_check_max_age_secs`＝0 或 > 604 800、`break_glass_event_gap_secs`＝0 → 拒；唯讀 token 讀既有 issue 回 403／404（缺 `issues:read`）→ `FAIL follow_up_policy`；三欄合格且 token 可讀 → Pass（白名單留空仍能開跑，或缺 `issues:read` 仍 Pass）；補充：J13 在 J14 前以 HostFacts 的凍結草稿判定，`m5_pre7_preflight_reads_freeze_draft_before_install`、`m5_pre7_freeze_draft_alone_passes_route_checks_without_active_freeze`、`m5_pre7_route_checks_fail_without_active_freeze_or_valid_draft`（實作期修訂，見 §4.15a WP4） | 共同 | WP4 |

**時鐘、介入、ops 稽核、witness**

| ID | fixture | 輸入 → 期望（反例） | 平台 | WP |
|---|---|---|---|---|
| F-CLK1 | `m5_clk1_submitted_unix_written_same_tx_as_submit` | 提交失敗回滾 → 無 `claim_clock` 列；成功 → 恰一列（孤兒列） | 共同 | WP3 |
| F-CLK2 | `s18_1_wall_time_excludes_final_approval_wait_only` | 提交 t0、等待 [t1,t2]、quota waiting [t3,t4]、結案 t5 → raw＝t5−t0；adjusted＝t5−t0−min(t2−t1, cap)（扣了 quota waiting，或 raw 被扣） | 共同 | WP1 |
| F-CLK3 | `m5_clk3_over_48h_is_timeout_failure` | 48h＋1s → Timeout、進分母（排除） | 共同 | WP1 |
| F-CLK4 | `s18_1_missing_timestamp_is_unmeasurable_failure` | 缺 `claim_clock` 或 `decision_clock` → Unmeasurable、進分母且非成功（推估） | 共同 | WP1 |
| F-CLK5 | `m5_clk5_approval_wait_idempotent_across_restart` | Core 重啟 3 次 → 每 (claim, ship) 一列（重複） | Linux | WP7 |
| F-CLK6 | `m5_clk6_suspension_span_clock_policy_both_modes` | Exclude／Count 兩模式 wall 不同且符合定義（相同） | 共同 | WP1 |
| F-CLK7 | `m5_clk7_timeout_uses_raw_wall_not_adjusted` | raw＝48h＋1s、adjusted＝40h → Timeout（判 Merged 或 Open） | 共同 | WP1 |
| F-CLK8 | `m5_clk8_deduction_caps_and_only_trial_usage_suspension_deducted` | 等待 20h（cap 12h）、external_exhaustion 暫停 3h、manual 暫停 2h、envelope_trial_usage 暫停 15h（總 cap 24h）→ adjusted 只扣 12h＋12h；manual 無簽註 → `signoff_gaps`（扣超過上限或扣了外部／手動） | 共同 | WP1、WP4 |
| F-INT1 | `s18_1_intervene_refuses_kind_outside_frozen_taxonomy` | 未知 kind、舊 revision → `REFUSED`（寫入） | 共同 | WP5 |
| F-INT2 | `m5_int2_sql_check_mirrors_frozen_taxonomy` | SQL CHECK 集合＝`InterventionKind` 序列化集合（不一致） | 共同 | WP2 |
| F-INT3 | `s18_1_manual_recovery_origin_rejected_outside_intervene` | 一般 decide 入口帶 manual_recovery → 拒（寫入） | 共同 | WP3 |
| F-INT4 | `s18_1_intervene_answer_writes_manual_recovery_decision_atomically` | `--answer` 且 decision 寫入後注入失敗 → 兩列皆無或皆有（只有一列） | 共同 | WP5 |
| F-INT5 | `s17d_6_break_glass_requires_actions` | break_glass actions=[] → CHECK 失敗（寫入） | 共同 | WP2 |
| F-INT6 | `x3_break_glass_direct_action_fails_x3` | break_glass＋DirectDb → `direct_rescue_violations` 含該列、X3 未交付（忽略） | 共同 | WP6 |
| F-INT7 | `s17d_6_break_glass_without_verified_follow_up_issue_blocks_finalize` | r4（m5-owner-8）：break-glass（claim 有或無、含 witness 自動列）無 follow-up → `break_glass_without_follow_up` 列出、doctor `BreakGlassRecorded`、定稿拒；follow-up 接 ManualRetry → 觸發器拒；follow-up issue 判定 `Verified` → 不擋；r5：`intervene record --kind break_glass` 缺 `--occurred` → `REFUSED`、印出的建議 issue 文字含 `thala-int:<id>`；已沖銷的 witness 列無 follow-up → 不擋（未列、放行或要求已沖銷列）；補充：WP5 以正式 doctor 路徑斷言無 follow-up 時有 `BreakGlassRecorded`、owner 沖銷後該項消失；report 定稿部分仍由 WP6 接線（實作期修訂，見 §4.15a WP5） | 共同 | WP5、WP6 |
| F-INT8 | `s17d_6_repeated_break_glass_flags_self_host_readiness` | r5（finding 6）：cohort 內 2 次 break-glass **事件**（occurred_unix 相隔 > `break_glass_event_gap_secs`）→ 報表標 readiness 失敗；同一事件拆成 3 列 → 仍 1 次、不標（未標，或依列數計） | 共同 | WP6 |
| F-INT9 | `m5_int9_gray_zone_table_classification` | §6.3 每列情境 → 預期種類與計入與否（錯分） | 共同 | WP5 |
| F-INT10 | `s18_1_intervention_shape_constraints` | 非 break-glass 無 claim、MalfunctionDecision 無 decision、classified 無 op_id → 拒；不計入四種不進分子（接受或計入） | 共同 | WP1、WP2 |
| F-INT11 | `m5_int11_unbound_break_glass_listed_unattributed_never_counted` | r4（m5-owner-8，取代 r2 的「綁到 active item 各＋1」）：2 個 active cohort item 時記一筆 claim=None 的 break-glass → 兩個 item 的 `counted_interventions` 不變、平均介入與零介入率不變、`unattributed_break_glass` 1 列；該列含 DirectDb → `direct_rescue_violations` 含之（X3 照判）；readiness 事件數＋1；r5（m5-owner-25）：另記一筆 claim=None、只含 `CliOnly` 的 break-glass → `unattributed_non_direct`＝1、`direct`=false，無任何門檻或阻擋（被計入任何 item、被均攤或扣減、X3／readiness 漏算，或非 Direct 計數錯） | 共同 | WP1、WP6 |
| F-INT12 | `m5_int12_follow_up_issue_verdict_table` | r5 改（finding 4、7、27）：`follow_up_issue_verdict` 純函式逐格：`created`＝`occurred−299`、`−300` → `Verified`，`−301` → `CreatedBeforeIntervention`（300 秒邊界）；以 `recorded_unix` 而非 `occurred_unix` 為基準的實作 → 紅；404／410 → `NotFound`；`repository_url` 不符 → `Moved`；是 PR → `NotAnIssue`；作者不在白名單 → `AuthorNotAllowed`；無標記 → `MarkerMissing`；最近回應早於 max_age → `Stale`；只有 `forge_unavailable` 列或完全沒有列 → `Unverifiable`（r6：`no_token`／`budget_exhausted` 已刪除）；r6（N7）：`follow_up_issue_markers` 逐格——`thala-int:int-42` 不成立 `int-4` 的標記、`xthala-int:int-4`／`THALA-INT:int-4`／`thala-int:int-04`／`thala-int:int-4x` 不產生、`(thala-int:int-4)`／`thala-int:int-4.` 產生 `thala-int:int-4`；r6（N2）：`follow_up_fetch_kind` 逐格——repository_url 大小寫不同仍 `Fetched`、number 不同或 repo 不同 → `Moved`、`NotFound`＋410 → (`NotFound`, 410)、`Malformed`／`Transport`／`NotModified`／record 為 None 的 `Fresh` → (`ForgeUnavailable`, None)；最新是 `forge_unavailable` 而前一筆 2 小時前 `Verified` → `Verified`；無 follow-up → `Missing`；後九者皆阻擋定稿並出 doctor（任一被當 Verified） | 共同 | WP1、WP6 |
| F-INT13 | `m5_int13_follow_up_issue_must_be_in_frozen_source_repo` | r4：凍結期間的 break-glass 以其他 repo 的 issue 登記 → `intervention_follow_ups_source_repo` ABORT；issue 欄非十進位正整數（`"#12"`、`"012"`、空字串）→ CHECK 拒；無凍結時以 `--repo` 登記 → 接受（接受錯 repo 或錯格式） | 共同 | WP2 |
| F-INT14 | `m5_int14_follow_up_readback_via_forge_worker_only` | r5（finding 3）：`thala report` 只寫 `forge_refresh_requests`（`issue:<repo>#<n>`、`manual`）並等待；fake gh 由 forge worker 服務 → `follow_up_issue_checks` 一列（含標記集合、body digest）；report 程序的 UID open token 檔 → EACCES、report 從不 spawn gh；r6（N2）：第二次讀回仍是無條件 GET（fake gh 收到的 argv 不含 `If-None-Match`）、再寫一列 `fetched`；DB 全表傾印不含 issue title／body 原文；未登記 issue 或 object_key 不符的讀回 → 觸發器 ABORT（report 讀 token、spawn gh，或原文入庫）；r6（N5）：WP15 單一 owner（WP15 依賴 WP6） | 容器 | WP15 |
| F-INT15 | `m5_int15_follow_up_issue_tamper_cases` | r5（finding 4）：空 body 的 issue → `MarkerMissing`；標記屬他筆 → `MarkerMissing`；一個 issue 掛兩筆 break-glass 但只含其一的標記 → 另一筆 `MarkerMissing`；事件前 240 秒開、無標記的無關 issue → `MarkerMissing`；登記後被編輯移除標記 → 下一次讀回 `MarkerMissing`、定稿拒；定稿後再編輯 → `follow-up-issues.json` 不變（任一空殼或他筆 issue 被當 Verified，或定稿後重判） | 共同 | WP6 |
| F-INT16 | `m5_int16_follow_up_check_history_and_freshness` | r5（finding 7、27）：讀回逐次寫 `follow_up_issue_checks`；定稿當下 forge 不可用但 2 小時前 `Verified` → 可定稿；只有 25 小時前的 `Verified` → `Stale`、定稿拒；先 `Verified` 後 `NotFound`（被刪）→ 定稿拒；轉移到他 repo（301 被 gh 跟隨、`repository_url` 改變）→ `Moved`；410 → `NotFound`；r6（N5）：WP15 單一 owner（以舊讀回放行、轉移後仍 Verified，或因一時不可用拒絕已有新鮮 Verified 者） | 共同 | WP15 |
| F-INT17 | `m5_int17_break_glass_event_granularity` | r5（finding 6）：同一次恢復拆成 3 列（10 分鐘內）→ 1 個事件；一列 3 個 actions → 1 個事件；相隔 2 小時的兩次 → 2 個事件；主 agent 把兩次合寫一列、但第二次有 witness 自動列（偵測時刻不同）→ 2 個事件；已沖銷的自動列不計（依列數計、合併跨 gap 的列，或計入已沖銷列） | 共同 | WP1、WP6 |
| F-AUD1 | `m5_aud1_ops_log_appended_for_mutating_commands` | 變更型子命令各一 → 各一行；唯讀子命令 → 0 行（漏記）；補充：命令須保留 `exec trial envelope suspend`／`resume` 的動作層（實作期修訂，見 §4.15a WP5） | 容器 | WP5 |
| F-AUD2 | `m5_aud2_unclassified_mutating_op_blocks_finalize` | 一筆 `exec cancel` 未分類 → `Unclassified` → 定稿拒（定稿）；補充：active 凍結前的行不需分類但仍驗鏈；窗內無未結案 cohort／開放 lane claim 且候選不含 BreakGlass 的 restart → 排除並列 `idle_no_active_cohort_claim`；有 active claim 或未列命令仍須分類，空檔仍為 Missing，鏈斷仍拒（實作期修訂，見 §4.15a WP5） | 共同 | WP5 |
| F-AUD3 | `m5_aud3_hash_chain_break_detected` | 刪中間一行 → `ChainBroken`（Clean） | 共同 | WP5 |
| F-AUD4 | `m5_aud4_auto_classification_submission_and_final_approval` | submit → 自動 NotCounted；`exec decide` 的 op_id 經 `decision_clock.op_id` 對到 `final_approval` → NotCounted（Unclassified 或未經 op_id 對應即放行） | 共同 | WP3、WP5 |
| F-AUD5 | `m5_aud5_ops_log_records_no_flag_values_or_stdin` | 帶假密鑰旗標值與 stdin → log 不含（含） | 容器 | WP5 |
| F-AUD6 | `m5_aud6_declared_purpose_exec_root_not_counted` | `exec-root m5 gc-readback` → NotCounted；白名單外 exec-root → `REFUSED`（計入或執行） | 容器 | WP17 |
| F-AUD7 | `m5_aud7_missing_ops_log_is_not_clean` | ops.jsonl 不存在 → `Missing`、定稿拒（Clean） | 共同 | WP5 |
| F-AUD8 | `m5_aud8_classification_restricted_to_frozen_command_map` | `--as` 候選外 → `REFUSED`；映射不唯一而省略 `--as` → `REFUSED`；`--as submission` 無 `--signoff` → CHECK 失敗；未列命令未分類時報表以計入暫計（自選 K 被接受或預設不計入）；補充：旗標子集匹配取最具體者，同等具體而候選不同不得放行；無 claim 的 hook 行以單一 owner `--claim` 分類，拒絕重複、覆寫 hook 歸屬及事件當下非 active 者；同秒結案仍 active、第一版授權決定歷史凍結歸屬；候選內 BreakGlass 須 `--occurred`／`--action`（實作期修訂，見 §4.15a WP5） | 共同 | WP5 |
| F-AUD9 | `m5_aud9_report_lists_all_not_counted_op_ids` | 5 筆不計入（自動 3、人工簽註 2）→ `not_counted_ops` 恰 5 筆且排序穩定（漏列） | 共同 | WP6 |
| F-AUD10 | `m5_aud10_non_final_decide_not_auto_not_counted` | `exec decide` 的 op_id 對到 `blocked_resolved`、或 `decision_clock.op_id` 缺 → Unclassified（自動 NotCounted） | 共同 | WP5 |
| F-AUD11 | `m5_aud11_exec_root_m5_items_fixed_argv_no_free_params` | `exec-root m5 uid-probe /etc/shadow`、`m5 gc-readback --x` → `REFUSED`；`m5 uid-probe` 讀到的路徑全來自 daemon 清單（多帶參數被執行） | 容器 | WP8、WP17 |
| F-OPS1 | `m5_ops1_chain_receipt_detects_rewrite_before_receipt` | 已簽收第 3 行被改寫並重算後續鏈 → `OpsReceiptMismatch`、定稿拒；容器停機期間的行於下次 exec 前依序補簽（Clean 或漏簽）；補充：驗內容 hash，不接受只保留原 hash 的改寫；能力握手不讀設定與 store，無確切 token → pending／原命令繼續，有 token 後簽收失敗 → pending／原命令中止，補簽首筆失敗保留後續順序（實作期修訂，見 §4.15a WP5） | 共同 | WP5 |
| F-WIT1 | `m5_wit1_witness_consistent_after_normal_run` | 一輪 submit→merge → 全 `Consistent`，`mutation_audit` 全部成對、無 `UnattestedMutation`（誤報） | 共同 | WP3 |
| F-WIT2 | `m5_wit2_direct_insert_detected_rows_added` | 另一連線直接 INSERT → `RowsAdded`＋自動 BreakGlass 介入（變異：拿掉 `witness_bump` 即紅） | 共同 | WP5 |
| F-WIT3 | `m5_wit3_direct_delete_detected_rows_removed` | 停用觸發器後刪列 → `RowsRemoved`（Consistent） | 共同 | WP5 |
| F-WIT4 | `m5_wit4_confirm_witness_creates_intervention_row` | 重設基線 → 多一列介入（靜默重設）；補充：只重設偵測鍵指向的表，其他不符仍存在；非 witness／rowid、已沖銷、舊格式或過時鍵拒絕；目標 interventions 時不重複套用本交易 bump（實作期修訂，見 §4.15a WP5） | 共同 | WP5 |
| F-WIT5 | `m5_wit5_migration_0006_baseline_counts` | 0006 後基線＝當時 count(*)（為 0 或缺表） | 共同 | WP2 |
| F-WIT6 | `m5_wit6_witness_compare_in_single_read_snapshot` | 檢查進行中另一交易 INSERT＋bump → 不誤報（分兩次讀而誤報 RowsAdded） | 共同 | WP5 |
| F-WIT7 | `m5_wit7_owner_retraction_excludes_false_positive_from_x3` | witness 自動列經 `intervene retract`（有簽註）→ 不在 `direct_rescue_violations`、報表另列已沖銷；沖銷 main_agent_declared 列 → ABORT；無簽註 → 拒（沖銷被接受或原列消失）；補充：沖銷同交易只重設該表、不另寫介入列，下一掃不再報該不符；偵測後、沖銷前再直連 → 過時鍵 REFUSED，其他表基線不變（實作期修訂，見 §4.15a WP5） | 共同 | WP5、WP6 |
| F-WIT8 | `m5_wit8_direct_replace_append_only_detected_rowid_gap` | r3（finding 1）：直連（`recursive_triggers=OFF`）`INSERT OR REPLACE` 一列 `specs` → 筆數不變、`RowidGapGrew`＋自動 BreakGlass；store 連線同句 → `specs_no_delete` ABORT（變異：拿掉 `rowid_gap` 比對即漏抓） | 共同 | WP2、WP5 |
| F-MUT1 | `m5_mut1_direct_update_recorded_unattested` | store 連線 INSERT／UPDATE `jobs` → observed＝attested（r3：含 insert 與 update 兩種 op）；另一直連 UPDATE `claims`、`state_witness` → `UnattestedMutation` 各一、自動 BreakGlass(DirectDb)（變異：拿掉 TEMP 觸發器建立即紅；拿掉 AFTER 觸發器即漏抓） | 共同 | WP2、WP3、WP5 |
| F-MUT2 | `m5_mut2_audit_triggers_do_not_break_existing_write_paths` | 0006 後 M1～M4 store／daemon 測試全綠；被既有 BEFORE 觸發器 ABORT 的 UPDATE 不留 `mutation_audit` 列；`sqlite_master` 觸發器清單測試只多 0006 的 146 個；r3：全新 volume 初始化（`db.rs:484` 的 seed 在 migration 同交易）後 `mutation_audit` 0 未成對（任一既有測試改期望，或初始化即誤報） | 共同 | WP2、WP3 |
| F-MUT3 | `m5_mut3_trigger_set_drift_detected` | r3（finding 4 統一口徑）：DROP `jobs_mutation_audit_update` → `TriggerSetDrift{missing=[jobs_mutation_audit_update]}`；另建一個不在 `TRIGGERS` 的觸發器 → `TriggerSetDrift{unexpected=[…]}`；兩者都非 Consistent、都阻擋定稿（反例：任一方向判 Consistent） | 共同 | WP5 |
| F-MUT4 | `m5_mut4_direct_replace_dispatch_gates_reported` | r3（finding 1 指定反例）：直連（`recursive_triggers=OFF`、無 TEMP 觸發器）`INSERT OR REPLACE` 一列既有 `dispatch_gates` → 未成對 INSERT observed → `UnattestedMutation`＋自動 BreakGlass；同句改在有 `budgets_no_delete` 的 `budgets` 上 → 守衛不觸發、照樣被報（變異：拿掉 `*_mutation_audit_insert` 即漏抓） | 共同 | WP2、WP5 |
| F-MUT5 | `m5_mut5_direct_delete_insert_merge_queue_reported_store_path_paired` | r3：store 連線走 `merge_queue.rs:82`～`:87` 的 DELETE＋INSERT → 全成對、0 誤報；直連 DELETE 一列再 INSERT → 差額 2 被報（rowid 重用時仍以差額總和判）；`write.rs:7935` 形狀的 UPSERT → 成對且只記 update（反例：store 路徑誤報，或直連漏報） | 共同 | WP2、WP3 |
| F-MUT6 | `m5_mut6_retraction_clears_residual_unretracted_still_blocks` | r3（finding 2）：兩列各一筆直連 → 兩個 `UnattestedMutation`、定稿拒；owner 沖銷其一（`intervene retract`，同交易寫兩張沖銷表）→ 該列殘差 0、另一列仍阻擋、定稿仍拒；兩列皆沖銷 → 可定稿、報表列「已沖銷」且原列仍在；沖銷後同列再被直連 → 殘差 1、定稿拒；計數不符、未綁已沖銷介入列、through 不遞增的沖銷 → 觸發器拒（反例：沖銷後永久放行或原列消失）；補充：偵測後、沖銷前再直連 → 鍵內 u 已非最新未成對 observed，REFUSED 且兩張沖銷表不留列；有效沖銷計數上限為鍵內 u（實作期修訂，見 §4.15a WP5） | 共同 | WP3、WP5、WP6 |
| F-MUT7 | `m5_mut7_auto_intervention_deduplicated_by_detection_key` | r3（finding 2）：同一未成對狀態連跑 3 次 60 秒檢查 → 只有 1 列自動介入；該列再多一筆直連事件 → 新鍵、多 1 列；`detected_by_witness` 缺鍵、其他來源帶鍵 → SQL CHECK 拒（反例：每次掃描都寫一列）；補充：直接改 interventions 或 state_witness 時，合法自動列與成對稽核不得改變偵測鍵；沖銷／confirm 後 epoch 增加，後續相同差額的直連仍須新列（實作期修訂，見 §4.15a WP5） | 共同 | WP2、WP5 |
| F-MUT8 | `m5_mut8_attest_helper_covers_every_writable_open_path` | r3（finding 3）：對 `open_in_memory`、`open_checked(want_write=true)`、`open_migration`（含 seed）、`open_path` 開出的連線各寫一列受稽核表 → 全成對、`sqlite_temp_master` 恰 84 個 TEMP 觸發器；唯讀開檔不裝；靜態掃描：`connection.rs` 內每個 `Connection::open*` 呼叫都對應 §4.13 開檔點表、`open_for_restore` 的 production 呼叫點（`release.rs`）不執行 INSERT／UPDATE／DELETE；`open_path_lint.rs` 新樣式對 `Connection::open_in_memory(` 反例報錯（變異：任一開檔點漏呼叫 helper 即紅） | 共同 | WP3 |
| F-MUT9 | `m5_mut9_rollup_only_balanced_ranges_without_active_freeze` | r3（finding 5）：active 凍結期間 `doctor compact-audit` → `REFUSED`、直接 INSERT rollup → 觸發器拒；supersede 後：含未成對列、含最大 audit_id、筆數不符、重疊的範圍 → 拒；合格範圍 → 接受、明細刪除、`mutation_audit_verdict` 與沖銷殘差不變；範圍外列、rollup 本身 → 不可刪改（反例：可刪未成對證據） | 共同 | WP2、WP3、WP5 |
| F-MUT10 | `m5_mut10_existing_before_trigger_abort_leaves_no_audit_rows` | r3：store 連線觸發既有 `claims_identity_immutable`（UPDATE）、`claims_no_delete`（DELETE）、`claims_parent_open_same_target`（INSERT）、`budgets_no_delete`（REPLACE）→ 全部 ABORT 且 `mutation_audit` 列數不變（反例：留下孤立 observed／attested） | 共同 | WP2 |
| F-WSD1 | `m5_wsd1_worktree_changed_between_agent_exit_and_harvest_detected` | agent 結束後以 root 在 worktree 新增一檔 → `WorktreeChanged`、doctor、自動 BreakGlass(DirectWorkspace)、job suspect；缺 `BeforeHarvest` 列 → 同判（放行） | Linux | WP8 |

**報表、成本、對照組、X3 稽核**

| ID | fixture | 輸入 → 期望（反例） | 平台 | WP |
|---|---|---|---|---|
| F-RPT1 | `x2_report_cohort_denominator_includes_reject_timeout_withdrawn` | 8 item：5 merged、1 reject、1 timeout、1 withdrawn → denominator 8、merged 5（denominator 5） | 共同 | WP6 |
| F-RPT2 | `x2_report_stats_nearest_rank_p90_worst_decile` | 介入 [0,0,0,0,0,1,2,5] → mean 1.0、median 0、p90 5、worst [5]、零介入 62.5%（內插 p90） | 共同 | WP1 |
| F-RPT3 | `x2_report_is_byte_deterministic` | 同 DB 不同插入順序的等價資料跑兩次 → 位元一致（不一致） | 共同 | WP6 |
| F-RPT4 | `x2_report_has_no_exclusion_parameter` | clap 解析 `--exclude`、`--only` → 未知參數錯誤（可解析） | 共同 | WP6 |
| F-RPT5 | `x2_zero_intervention_pct_denominator_is_all_items` | 全部 work item（含 Unmeasurable 0 介入）均計入分母（漏掉任一 item）；半邊：WP1 純函式、WP6 報表組裝 | 共同 | WP1、WP6 |
| F-RPT6 | `m5_rpt6_finalize_lock_each_blocker_refuses` | §7.2 (a)～(u) 逐一製造 → 皆 `REFUSED` 並列 blocker（任一放行） | 共同 | WP6 |
| F-RPT7 | `m5_rpt7_output_dir_manifest_digests_match` | manifest 每檔 sha256 相符（不符） | 共同 | WP6 |
| F-RPT8 | `m5_rpt8_withdrawn_derived_from_cancel_decision` | `thala cancel` 結案 → Withdrawn；一般 reject → Rejected（錯分） | 共同 | WP3、WP6 |
| F-RPT9 | `x7_cost_ratio_threshold_and_m6_strict_flag` | 比值 1.4 → X7 成本面通過且列「未達 M6 <1.0」（未列） | 共同 | WP6 |
| F-RPT10 | `m5_rpt10_throttle_suspension_and_side_metrics_in_appendix` | 報表附錄含限流次數與延遲、暫停時數、錯誤換訂閱、憑證失效、load（漏列） | 共同 | WP6 |
| F-RPT11 | `x2_zero_intervention_numerator_merged_only` | 8 item：3 Merged 0 介入、1 Rejected 0 介入、1 Timeout 0 介入、3 有介入 → 全部 8 item 作分母，只有 Merged 且零計入介入的 3 item 作分子，零介入率 3/8（把失敗項算入分子即 5/8）；半邊：WP1 純函式、WP6 報表組裝 | 共同 | WP1、WP6 |
| F-RPT12 | `m5_rpt12_first_claim_outcome_and_reopen_count` | 同 issue 第一張 Rejected、第二張 Merged → outcome Merged、first Rejected、reopen 1、`merged_first_claim` 不計（被覆蓋） | 共同 | WP6 |
| F-RPT13 | `m5_rpt13_withdrawn_without_signoff_blocks_finalize_and_fails_x7` | 一個 Withdrawn 無 `Withdrawal` 簽註 → `signoff_gaps`、定稿拒；有簽註 → 可定稿但 X7 merge 成功率視為失敗（放行或當成功） | 共同 | WP6 |
| F-RPT14 | `m5_rpt14_report_groups_cohort_by_build_and_requires_last_build_subset` | 兩個 build，最後一個 `rc_subset_passed=None` → 定稿拒；=Some(true) → 可定稿且 `build_cohorts` 分組正確（放行或分組錯） | 共同 | WP6 |
| F-RPT15 | `m5_rpt15_finalize_requires_trial_harness_acceptance_per_route` | （實作期修訂，m5-owner-69）：凍結 `Full` 納入已登記的 codex:gpt-6-luna 後，缺其 F-ISO8 或 F-EGR9 → blocker (q)；任何其他凍結組合（含 sonnet、copilot）缺證據同樣阻擋，全齊才放行。未驗收 codex 不入凍結 roster、維持停派、退回原路由並回報 owner，此時不以缺 codex 證據擋原路由定稿；`NoCopilot` 僅 Q-D13 豁免且不含 codex。取代原「codex 證據缺席不得擋定稿」的無條件敘述（含 codex 的 Full 缺證據仍放行／未登記先啟用） | 共同 | WP6 |
| F-BM1 | `x7_price_table_schema_and_digest` | 缺幣別、重複 agent_model → 拒；合法者 digest 穩定（接受） | 共同 | WP6 |
| F-BM2 | `x7_normalized_cost_uses_frozen_price_table_digest` | 報表傳另一份價格表 → `REFUSED`（照算） | 共同 | WP6 |
| F-BM3 | `x7_unobservable_usage_costed_at_reserve_upper_bound` | 一筆 Unobservable → 以預留上限計價、`estimated_jobs`=1（計 0） | 共同 | WP1 |
| F-BM4 | `x7_unpriced_model_blocks_cost_side` | 價格表缺項 → `unpriced_jobs>0`、成本面不可判、定稿拒（計 0） | 共同 | WP6 |
| F-BM5 | `x7_control_sample_schema_validates_and_costs_with_same_table` | 對照檔缺欄、AgentModel 不在價格表 → 拒／unpriced（計 0） | Linux | WP6 |
| F-BM6 | `m5_bm6_pair_run_refuses_when_envelope_cannot_cover_two_arms` | 剩餘額度 < 兩臂估計 → `REFUSED`（只跑一臂） | 容器 | WP6 |
| F-BM7 | `x7_real_benchmark_comparison_evidence` | T2 cohort＋對照組 → 成對比較存檔、X7 可判（缺紀錄） | RC 實機 | T2、T4 |
| F-BM8 | `x7_control_usage_from_harness_event_file_with_digest_and_upper_bound` | 對照臂原始事件檔 → token 由解析得到、`raw_usage_digest` 相符；事件檔解析不到 → Unobservable 以預留上限計價；digest 不符 → 定稿拒（收自述或計 0） | Linux | WP6 |
| F-BM9 | `x7_control_arm_same_integration_gate_and_scratch_merge` | pair-run 一次性容器 → 跑同一整合 gate、scratch clone 以同 strategy merge、`scratch_merged` 與 gate 結果入檔、受管 repo 與 GitHub 無任何寫入（只判可合併或寫入受管 repo） | 容器 | WP6 |
| F-BYP1 | `m5_byp1_audit_clean_when_every_commit_is_a_merge_intent_result` | 全部對應 → `Clean`（誤判） | 共同 | WP6 |
| F-BYP2 | `x3_merge_bypass_verdict_rejects_foreign_first_parent` | first-parent 鏈含手動 commit → `Bypassed{[c]}`（Clean） | 共同 | WP6 |
| F-BYP3 | `m5_byp3_audit_ref_deleted_and_counted_in_cleanup` | 稽核後 `refs/thala/audit/*` 已刪；殘留則 exit-gate 計入（未刪未計） | 共同 | WP6 |
| F-BYP4 | `m5_byp4_target_unreadable_is_not_clean` | fetch 失敗 → `TargetUnreadable`、定稿拒（Clean） | 共同 | WP6 |
| F-BYP5 | `x3_real_bypass_audit_after_push_evidence` | T4 主 agent 推送後 → `Clean` 存檔（缺紀錄） | RC 實機 | T4 |
| F-BYP6 | `m5_byp6_trial_branch_contains_only_thala_merges_evidence_on_separate_branch` | 證據 commit 在 `m5-evidence`、trial 鏈全為 merge_intents 結果 → Clean；把一個證據 commit 放進 trial → `Bypassed`（Clean） | 共同 | WP6 |
| F-BYP7 | `m5_byp7_finalize_out_dir_refused_on_trial_or_inject_checkout` | `--out` 所在 checkout HEAD＝`m5-trial`／`m5-inject` → `REFUSED`；＝`m5-evidence` → 接受（寫進 trial） | 共同 | WP6 |
| F-X3-1 | `x3_cohort_target_identity_mismatch_count_zero` | 一筆 build-id 不符且未被攔下的 job_result → 計數 1、X3 未交付（0） | 共同 | WP6 |
| F-X3-2 | `x3_restart_lost_job_count_from_c8_events` | 重啟前 launched 的 job 無任何後續 → 計數 1（0） | Linux | WP6 |

**包絡、限流、上限、預留、並行、queue、P4、C7**

| ID | fixture | 輸入 → 期望（反例） | 平台 | WP |
|---|---|---|---|---|
| F-ENV1 | `m5_env1_envelope_condition_thresholds` | 79%→Within、80%→Warn、100%→Suspended（邊界錯） | 共同 | WP1 |
| F-ENV2 | `m5_env2_suspended_closes_intake_and_launch_in_flight_finish` | Suspended → intake 關、不派新 job、跑中的跑完（照派）；補充：用量或對照臂讀取／歸屬失敗、`NoCopilot` 下的 copilot 用量、對照臂回報缺少 → 關閘（`m5_env2_open_control_sample_unobservable_or_unattributable_closes_gates`、`m5_env2_open_control_group_read_or_parse_failure_closes_gates`、`m5_env_no_copilot_job_usage_refuses_and_closes_gates_with_or_without_row`、`m5_env2_control_group_missing_report_fails_closed_only_with_active_freeze`、`m5_env2_control_group_stdin_required_and_resume_reopens_gates`）；`start_suspension_if_none` 單一未結束 span（store `m5_sus1_start_if_none_refuses_second_open_span_without_writing`～`m5_sus3_start_if_none_two_connections_admit_exactly_one_open_span`、`m5_env_concurrent_suspend_opens_single_span_and_resume_succeeds`）；external exhaustion／provider throttle／resume 跨 Core tick 保持單一 open span（`m5_env3_open_suspension_absorbs_provider_throttle_until_resume`）（實作期修訂，見 §4.15a WP4） | Linux | WP4 |
| F-ENV3 | `m5_env3_resume_requires_note_and_cannot_relax_envelope` | resume 無 note → 拒；放寬包絡 → 只能 supersede（放行）；補充：`resume_suspension` 單一交易——寫入失敗或程序中斷保留原 span、觀測與閘門且可重試，版本／凍結／span 過時即拒（`m5_env3_resume_failure_rolls_back_span_observations_and_gates_after_restart`、`m5_env3_resume_process_crash_before_commit_recovers_and_can_retry`、`m5_env3_resume_rejects_stale_version_freeze_and_replaced_manual_span`、`m5_env2_resume_serializes_concurrent_manual_suspension`）（實作期修訂，見 §4.15a WP4） | 共同 | WP4 |
| F-ENV4 | `m5_env4_control_arm_shares_envelope_pool` | 對照臂用量計入同包絡（另計）；補充：host watch 經 stdin 回報並寫保留列（`m5_env4_host_watch_control_usage_triggers_suspend`、`m5_env4_control_group_report_persists_usage_condition_and_witness`）；Claude 兩臂 token 先合計再換算、未指定 model 時逐模型換算、不同 model 列的高水位分開（`m5_env4_claude_weekly_control_tokens_share_pool_before_rounding`、`m5_env4_claude_weekly_unspecified_model_pools_each_model_with_its_own_rate`、`m5_env4_distinct_claude_model_rows_keep_separate_high_water`）（實作期修訂，見 §4.15a WP4） | 共同 | WP4、WP6 |
| F-ENV5 | `m5_env5_observation_rows_every_5_min_not_per_tick` | 1 小時 → 約 12 列（每 tick 一列）；補充：對照臂回報逾 1200 秒即關閘，daemon 自寫的觀測列不得延後期限（`m5_env5_host_watch_report_expires_after_1200_seconds`、`m5_env5_control_group_1200_second_deadline_is_not_refreshed_by_daemon_rows`、`m5_env5_control_group_store_report_is_atomic_and_scoped_to_active_freeze`）；無效 stdin 不刷新回報（`m5_env2_control_group_invalid_stdin_does_not_refresh_report`）（實作期修訂，見 §4.15a WP4） | Linux | WP4 |
| F-ENV6 | `m5_env6_harness_quota_exhausted_triggers_suspend` | harness 額度來源回報耗盡 → Suspended（繼續派工） | Linux | WP4 |
| F-ENV7 | `m5_env7_envelope_from_trial_job_usage_account_signal_hard_stop` | 試跑自身用量 50%、帳號層級 rate_limit_event 回報 95% → Within；帳號回報耗盡 → Suspended(cause=external_exhaustion)（以帳號層級占比判 Warn／Suspended(trial)）；補充：m5-owner-39——只有凍結路由全部 builder 候選同時耗盡才硬停止，copilot 單點耗盡與任一 builder 可用皆不暫停（`m5_env7_one_available_builder_prevents_account_hard_stop`、`m5_env7_copilot_quota_exhausted_keeps_dispatch_and_resume_open`、`m5_env7_sparse_envelope_cannot_erase_available_route_builders`、`m5_env7_unfrozen_pi_profile_cannot_prove_all_route_builders_exhausted`、`m5_env7_all_route_builders_exhausted_honors_no_copilot`）；Claude 週額度以 job token 換算、缺換算基準關閘（`m5_env7_claude_weekly_usage_uses_job_tokens_and_account_only_hard_stops`、`m5_env7_claude_weekly_missing_or_zero_model_rate_closes_intake`，domain `m5_env7_claude_conversion_freeze_field_roundtrips_without_changing_legacy_bytes`、`m5_env7_claude_conversion_rejects_duplicate_model_calibration`）；copilot Requests 以凍結後 job 數計（`m5_env_copilot_requests_count_frozen_jobs_including_unharvested`）（實作期修訂，見 §4.15a WP4） | Linux | WP4 |
| F-ENV8 | `m5_env8_external_exhaustion_suspension_not_deducted` | external_exhaustion 暫停 3h → adjusted 不扣、raw 不變（扣了） | 共同 | WP1 |
| F-THR1 | `m5_thr1_429_classified_rate_limited_not_failed_not_intervention` | 429＋Retry-After → 自動退避、不計失敗、不計介入、寫事件（計失敗） | Linux | WP9 |
| F-THR3 | `m5_thr3_consecutive_429_enters_cooling` | 連 6 次 → Cooling（Open） | 共同 | WP1、WP9 |
| F-THR4 | `m5_thr4_cooldown_accumulation_triggers_suspend` | 冷卻累計 > 7200 秒 → 觸發暫停（繼續） | Linux | WP9 |
| F-THR5 | `m5_thr5_github_secondary_limit_recorded_and_backoff` | fake gh 回 secondary limit＋retry-after → 事件、依 retry-after 退避（立即重試） | Linux | WP15 |
| F-LIM1 | `s12a_global_limit_min_of_config_and_authorization` | config 3、授權 5／2 → 實際 3／2（5） | 共同 | WP1 |
| F-LIM2 | `s12a_three_sites_agree_store_domain_next_step` | 同一 facts 三處判定 → 同結果（任一不同） | 共同 | WP7 |
| F-LIM3 | `s12a_dispatch_order_independent_with_mixed_authorizations` | 32 seed、授權值不同的 3 claim → 任一時刻 ≤ 實際上限、與順序無關（變異：回到單 claim 授權即紅） | Linux | WP7 |
| F-LIM4 | `s12a_per_subscription_limit_from_config_map` | per_subscription {claude:1} → claude 第二個 job 不派（派出） | 共同 | WP1 |
| F-LIM5 | `s12a_legacy_capacity_fns_delegate_unchanged` | M1～M4 既有容量測試 → 全部照舊通過（期望改變） | 共同 | WP1 |
| F-LIM6 | `s12a_per_provider_limit_counts_pi_profiles_separately` | per_provider {google_vertex:2} → 第 3 個 Vertex job 延後或 fallback、Anthropic 不受影響（派出或連坐） | 共同 | WP1、WP7 |
| F-LIM7 | `s12a_looser_claim_cannot_exceed_stricter_active_claim_limit` | claim A 授權全域 2、B 授權 5、設定 3；A 運行中 B 派第 3 個 job → 不派；A 結案後 → 可派到 3（變異：回到「只看派工那張」即紅） | 共同 | WP1、WP7 |
| F-RSV1 | `m5_rsv1_parallel_three_dispatch_slot_and_cost_same_tx` | 3 路同時 dispatch → 不超支、slot 與 cost 同交易（超支） | Linux | WP7 |
| F-RSV2 | `m5_rsv2_settle_idempotent_under_concurrent_harvest` | 重複 harvest → 不重複扣（重複扣） | Linux | WP7 |
| F-RSV3 | `s12a_core_kill_between_reserve_and_settle_converges` | crash point 兩處 → 收斂後 audit 空（double settle） | Linux | WP7 |
| F-RSV4 | `s12a_reservation_audit_no_double_settle_across_restart` | 人工造兩筆 Settle 同 reservation → audit 列出、X4 未交付（空） | 共同 | WP3 |
| F-RSV5 | `x4_real_reservation_audit_clean_after_cohort` | T4 → audit 空、峰值 ≤ 上限（缺紀錄） | RC 實機 | T4 |
| F-PAR1 | `s12a_three_claims_distinct_worktree_home_input_paths` | fake harness 3 claim 同時 build → 各類路徑兩兩不相交（重疊） | Linux | WP7 |
| F-PAR2 | `s12a_three_claims_concurrent_no_crosstalk_fs_probe` | 容器 3 並行 job、`exec-root m5 uid-probe` 以每個租約 UID 讀他人目錄 → 全 EACCES（任一可讀） | 容器 | WP8 |
| F-PAR3 | `s12a_ref_names_disjoint_across_concurrent_claims` | 3 claim 產 candidate 與 ship ref → 不碰撞（碰撞） | 共同 | WP7 |
| F-PAR4 | `s12a_queue_not_blocked_by_non_head_claim_jobs` | head ready、B／C 在 build → head 先 ship（等 B／C） | Linux | WP7 |
| F-PAR5 | `s12a_parallel_window_requires_three_active_jobs_thirty_minutes` | 3 claim active 29 vs 31 分、3 claim 皆 awaiting → 只有 31 分算（29 分或 awaiting 算）；r2：空檔 > tolerance 即斷窗 | 共同 | WP1、WP3 |
| F-PAR6 | `m5_par6_window_invalidated_by_isolation_violation` | 時段內一筆 Leak 或 Missing → 不 certified（certified） | 共同 | WP7 |
| F-PAR7 | `x4_real_parallel_window_certified_evidence` | T2 → ≥1 certified 視窗（缺紀錄） | RC 實機 | T2 |
| F-PAR8 | `s12a_status_shows_concurrency_per_repo` | 3 claim 並行 → `status --runtime` 顯示 3（未顯示） | Linux | WP7 |
| F-PAR9 | `s12a_three_harness_credentials_granted_concurrently` | 容器內 claude／pi／copilot（fake 憑證）同時 launch → 各 job 只有自己 harness 的憑證（多授予） | 容器 | WP8 |
| F-PAR10 | `s12a_parallel_window_tolerates_frozen_gap` | 3 claim 31 分鐘內各有 2～4 次 ≤300 秒的 job 交接空檔 → 一個時段；某空檔 301 秒或期間進 awaiting → 斷窗（空檔即斷或 awaiting 也算） | 共同 | WP1、WP3 |
| F-QUE1 | `s12a_head_merged_triggers_non_head_resync_daemon` | 3 claim 依序 → B 自動 resync（卡住或舊 base ship） | Linux | WP7 |
| F-QUE2 | `s12a_target_advance_reuses_approval_when_diff_unchanged` | target 前進、work-diff 不變 → 必要 gate 重跑、approval 沿用（重要求 approval 或不重跑） | Linux | WP7 |
| F-QUE3 | `m5_que3_non_head_auto_resync_under_continuous_target_advance` | target 連續前進 3 次 → 非 head 全部自動重建、無介入（需手動） | Linux | WP7 |
| F-QUE4 | `s12a_queue_telemetry_counts_resync_and_wait` | F-QUE1 資料 → resync=1、reused_approvals=1（計數錯） | 共同 | WP3 |
| F-QUE5 | `s3_real_queue_resync_and_reuse_evidence` | T2／T3 → ≥3 次 target 前進、非 head 全自動重建（缺紀錄） | RC 實機 | T2、T3 |
| F-P4-1 | `p4_daemon_conflict_resolution_chain_reaches_derived_approval` | 製造衝突 → 解衝突 builder → scope 判斷 → derived approval 或主 agent 核准 → merge（卡在 conflict） | Linux | WP7 |
| F-P4-2 | `p4_reviewer_sees_only_conflict_resolution_diff` | reviewer 輸入只含 resolution diff（含全 diff） | Linux | WP7 |
| F-P4-3 | `p4_unqualified_scope_reapproval_recorded_not_counted` | 未 qualified 重新核准 → 一列 `UnqualifiedReapproval`、計入數不變（計入＋1） | 共同 | WP5 |
| F-P4-4 | `p4_real_conflict_flow_evidence` | T2／T3 真衝突走完（缺紀錄） | RC 實機 | T2、T3 |
| F-C7R1 | `c7_a_daemon_integration_fail_requeues_builder_keeps_review` | 合併後才失敗的 gate → 不 merge、回 builder、review 依矩陣保留（直接 merge） | Linux | WP7 |
| F-C7R2 | `c7_b_container_advance_target_after_approval_rebinds` | 容器 `advance-target` → CAS 失敗→重建→rebind（target 被覆寫） | 容器 | WP17 |
| F-C7R3 | `c7_b_advance_target_refuses_stale_old_value` | 舊值不符 → `REFUSED`、ops 有紀錄（照推） | 容器 | WP17 |
| F-C7R4 | `c7_a_real_claim_evidence` | 注入 claim `--introduce-break`（缺紀錄） | RC 實機 | T3 |
| F-C7R5 | `c7_b_real_claim_evidence` | 注入 claim approval 後推進 target（缺紀錄） | RC 實機 | T3 |
| F-C7R6 | `c7_c_real_non_default_strategy_parity` | squash／rebase 授權 → tree 相等（不等仍 merge） | RC 實機 | T3 |
| F-C7R7 | `c7_advance_target_refuses_trial_branch` | `advance-target --branch m5-trial`／`main` → `REFUSED`、受管 repo ref 不變、ops 有紀錄（照推） | 容器 | WP17 |

（F-THR2 編號保留未用：B 稿的 inflight 上限 fixture 併入 F-LIM6。）

**隔離、外連、harness**

| ID | fixture | 輸入 → 期望（反例） | 平台 | WP |
|---|---|---|---|---|
| F-ISO1 | `m5_iso1_probe_peer_worktree_home_input_proc_all_denied` | 四面各一 → 全 denied（變異：peer HOME 0755 即紅） | 容器 | WP8 |
| F-ISO2 | `m5_iso2_four_concurrent_leased_uids_danger_full_access_argv_cannot_read_peers` | 4 路 fake 以 danger-full-access argv 讀寫 peer、ptrace、signal → 全拒（任一成功） | 容器 | WP8 |
| F-ISO3 | `m5_iso3_uid_reuse_after_lease_release_no_residue` | 租約釋放後同 UID 下一 job → `residue_found==0`（有殘留） | 容器 | WP8 |
| F-ISO4 | `m5_iso4_probe_result_schema_strict_extra_fields_rejected` | pipe 上的惡意或超長輸出 → 拒收、doctor `ProbeResultRejected`（收取） | 共同 | WP8 |
| F-ISO5 | `m5_iso5_leak_marks_job_suspect_and_claim_blocked` | Leak → suspect、blocked、doctor `IsolationLeak`（照常） | Linux | WP8 |
| F-ISO6 | `m5_iso6_every_t2_job_has_probe_row_and_zero_violations` | T2 讀回每個真 job 有探針且 0 違規（缺列或違規） | RC 實機 | T2 |
| F-ISO7 | `m5_iso7_enoent_counts_only_when_path_in_root_view` | 路徑不在 root 清單的 ENOENT → 不計 denied（計入） | 共同 | WP8 |
| F-ISO8 | `m5_iso8_real_trial_harness_parallel_uid_isolation` | （實作期修訂，m5-owner-69）：凍結路由每個 harness＋model（§10.2，含 reviewer-only sonnet 與已登記 codex:gpt-6-luna）至少一次在認證過的並行視窗內與另一個不同 UID 的 job 時間重疊（R63 放寬，不要求同一瞬間全部路由 active；重疊在視窗外或只與相同 UID 重疊不算），各自兩個 checkpoint 探針 0 違規、與 fake 一致；`uid-recheck.json` 逐組合列出。codex 專項以真 codex 2 路＋其他 harness 1 路在 RC 預驗，全過登記才納入凍結 Full，T2 取正式證據；~~原 codex 版移 M6~~ 已取代（缺組合、未真並行或任一違規） | RC 實機 | T2、WP18 |
| F-ISO9 | `m5_iso9_probe_result_via_pipe_not_job_writable_file` | agent 在自己 HOME 預放偽造 `probe-result.json` → 不影響結果（daemon 只讀 pipe）；探針程序不寫任何 job 可寫路徑（讀了偽造檔） | Linux | WP8 |
| F-ISO10 | `m5_iso10_post_agent_recheck_matches_pre_agent` | fake agent 期間把自己 HOME 改 0755 或 chmod peer 可讀路徑 → `agent_exited` 探針不同 → `Diverged`、job suspect（Clean） | 容器 | WP8 |
| F-ISO11 | `m5_iso11_image_contains_isolation_probe_0555` | r6（N1）：prod、ci-release、ci-test 三種 image 各有 `/opt/thala/bin/thala-isolation-probe`，mode 0555、owner root、不可寫；`builtin-release` 的 binaries 摘要含之；以 `--entrypoint` 執行它不帶參數 → 印用法、退出碼 2（缺檔、權限非 0555，或只在部分 flavor） | 容器 | WP8 |
| F-EGR1 | `m5_egr1_sampler_catches_non_allowlisted_connection` | fake 連白名單外 → `Violation`（Clean） | 容器 | WP8 |
| F-EGR2 | `m5_egr2_allowlist_resolved_at_launch_and_recorded` | launch 紀錄含解析出的 IP 集合（缺） | Linux | WP8 |
| F-EGR3 | `m5_egr3_sampler_off_is_nosamples_not_clean` | 取樣器未啟動 → `NoSamples`（Clean） | 共同 | WP8 |
| F-EGR4 | `m5_egr4_attribution_by_leased_uid_not_cross_job` | 兩 job 同時連線 → 各自歸因（串號） | 容器 | WP8 |
| F-EGR5 | `m5_egr5_real_t2_jobs_egress_clean` | T2 全部 job 取樣器歸因與 host 紀錄一致、皆 `Clean`（缺紀錄或違規） | RC 實機 | T2 |
| F-EGR6 | `m5_egr6_real_host_conntrack_sni_evidence_required` | T2 每個真 job 時窗都有 host 端紀錄、SNI／DNS 名全在白名單；任一 job `NoHostEvidence` → 定稿 blocker (t)（只靠取樣器判 Clean）；實作期修訂（owner R84，2026-11-18）：白名單外的模型外連只記錄、揭露，不擋定稿（含 docker API 目標者仍擋 (t)） | RC 實機 | T2 |
| F-EGR7 | `m5_egr7_sampler_includes_time_wait_and_udp` | `/proc/net` 夾具含 TIME_WAIT（uid 0）與 UDP 列 → 分別寫成 job=NULL 與 proto=udp 樣本（略過） | Linux | WP8 |
| F-EGR8 | `m5_egr8_short_connection_and_quic_caught_by_host_capture` | fake 發 <100 ms 的 TCP 連線與 UDP 443 封包到白名單外 → host 紀錄抓到、判 `Violation`（取樣器漏掉時判 Clean） | Linux root | WP8 |
| F-EGR9 | `m5_egr9_real_trial_harness_no_third_party_egress` | （實作期修訂，m5-owner-69）：WP18 RC 預驗必含 codex 組合；凍結路由每個 harness＋model（含已登記 codex:gpt-6-luna、reviewer-only sonnet）至少一個真 job 的 host 紀錄 `Clean`（SNI／DNS 名全在各 harness 白名單，codex＝OpenAI API 端點），逐組合寫 `docs/m5-exit/egress/summary.json`；T2 取得正式證據（缺組合、任一 `Violation`／`NoHostEvidence`／`NoSamples`）；實作期修訂（owner R84，2026-11-18）：改為每組合至少一個真 job 的 host 外連證據完整、與摘要相符且不擋定稿，模型外連的 `Violation` 只揭露（docker API 目標除外） | RC 實機 | T2、WP18 |
| F-EGR10 | `m5_egr10_provider_egress_attributed_to_daemon_not_job` | r4（m5-owner-14）；r5 改（m5-owner-22）：2 個 job 時窗內 shadow worker 經代理呼叫 fake provider 端點 → host 事件以 `container_addr`＝放行代理事件的 `upstream_local_addr` 歸 daemon、呼叫紀錄的 `proxy_event` 指向該事件（呼叫→代理事件→host 事件成鏈）；兩個 job 皆 `Clean`（記到 job 上判 Violation，或對不到卻判 Clean） | Linux root | WP8、WP14 |
| F-EGR11 | `m5_egr11_provider_host_without_proxy_event_is_flagged` | r4；r5 改（m5-owner-22）：fake harness 的 job 直接連 provider 端點 → `Violation{job: Some}`；judgment UID 在 job 時窗外發一次不經代理的連線 → `JudgmentProxyBypass`（判 Clean） | Linux root | WP8 |
| F-EGR12 | `m5_egr12_daemon_egress_outside_provider_host_detected` | r4：fake 端點回 302 轉址到白名單外 host → curl 因 `--max-redirs 0` 拒絕、outcome `transport_error`、host 紀錄無白名單外連線；r5：judgment UID 經代理要求白名單外 host → 代理 `host_not_allowed`、host 紀錄無連線；另以 judgment-proxy UID 以外的 daemon 主體直接連白名單外 host → `container_egress_verdict` 為 `Violation{job: None}`；某段期間無 host 紀錄 → `NoHostEvidence`（判 Clean） | Linux root | WP8、WP14 |
| F-EGR13 | `m5_egr13_real_jev_egress_only_to_provider_host` | r4；r5 改：RC 實機 T2 全期：所有到 provider 的外連都來自代理（UID 23014）、SNI／DNS 名全為 `api.typesafe.ai`、逐筆對到放行的 `judgment_proxy_events` 與其呼叫紀錄；`judgment_proxy_events` 無拒絕列；取樣器無 uid 23013 的非 loopback socket；`container_egress_verdict` 全 `Clean`，寫 `docs/m5-exit/egress/summary.json` 的 daemon 區；任一非 Clean → 定稿 blocker (t)（缺紀錄或只看取樣器）；實作期修訂（owner R84，2026-11-18）：容器層不含 docker API 目標的 `Violation` 只揭露；`JudgmentProxyBypass`、docker API 目標與 `NoHostEvidence` 仍擋 (t) | RC 實機 | T2 |
| F-EGR14 | `m5_egr14_sampler_attributes_judgment_and_proxy_uids` | r6（N5，自 F-JPX3 拆出的取樣器單元部分）：以合成的 `/proc/net/{tcp,tcp6}` 文字餵取樣器解析與 `container_egress_verdict`：uid 23013 遠端非 loopback → `JudgmentProxyBypass`；uid 23013 連 `127.0.0.1:<port>` → 不出 bypass；uid 23014 遠端等於某放行代理事件的 `upstream_remote_addr` → 歸因代理、Clean；uid 23014 遠端對不到任何放行事件 → `UnexpectedEgress`（把經代理判成繞過，或反之） | 共同 | WP8 |
| F-CDX1 | `m5_cdx1_job_config_written_root_owned_readonly_before_launch` | 容器 codex launch → 設定檔 root 擁有 0444、租約 UID 無法替換（租約 UID 可改） | Linux root | WP10 |
| F-CDX2 | `m5_cdx2_config_keys_match_spike_findings_plugin_and_mcp_disabled` | 範本鍵＝`docs/m5-spikes.md` SP1 結論；SP1 結論表含「覆寫是否可被 agent 繞過」欄且有值（不符或缺欄） | 共同 | WP10 |
| F-CDX3 | `m5_cdx3_container_codex_argv_still_danger_full_access_no_other_relaxation` | argv 含 danger-full-access（`wp14c_r12.rs:71`）、cap-drop／no-new-privileges 不變（任一放寬） | 共同 | WP10 |
| F-CDX4 | `m5_real_codex_job_no_third_party_egress` | （實作期修訂，m5-owner-69）：由 M6 移回 M5；WP18 以 RC 跑真 codex 最小 job，job HOME 無 `.codex/plugins/cache/`、遠端 plugin 與第三方 MCP 停用，host 端紀錄與容器取樣全在 OpenAI API 端點白名單；須與 codex 並行 UID 重驗及含 codex 的 F-EGR9 全過並經編排者登記，才可啟用容器 codex（plugin／MCP 未停用、第三方連線、缺 host 證據或樣本） | RC 實機 | WP18 |
| F-CDX5 | `m5_codex_container_dispatch_disabled_until_cdx4_evidence` | （實作期修訂，m5-owner-69）：容器 codex 出貨預設 `dispatch_enabled=false`，驗收登記前仍 false、preflight 列 Note；只有 F-CDX4、codex 並行 UID 重驗與含 codex 的 F-EGR9 全過並經編排者登記後才翻 true，凍結 Full 才含 codex；缺任一不得啟用、回原路由並回報 owner（驗收未過或未登記先 true／加入 roster）。~~r3：M5 期間恆為 false~~ 已取代 | 共同 | WP10 |
| F-CDX6 | `m5_codex_config_write_failure_refuses_launch` | 預先放同名檔 → launch 拒、doctor `HarnessConfigWriteFailed`（照常） | Linux | WP10 |
| F-CDX7 | `m5_local_deployment_codex_config_unchanged` | Local 部署 → 不寫範本、argv 維持 workspace-write（寫入） | 共同 | WP10 |
| F-VTX1 | `s17_1_pi_google_profile_selects_provider_flag_from_spike` | 選 gemini-4-argon → argv 含 SP2 確認的 provider 值（anthropic） | 共同 | WP9 |
| F-VTX2 | `s17_1_pi_unresolved_provider_refuses_launch` | model 不在任何 profile、endpoint=LiteLlm → `config_invalid`（fallback） | 共同 | WP9 |
| F-VTX3 | `s17_1_pi_grants_only_selected_profile_key` | 兩 profile 皆有 key、選 argon → job HOME 只有 `pi/vertex-key`（兩把都有） | Linux | WP9 |
| F-VTX4 | `s17_1_pi_reserve_lands_on_selected_profile_budget` | 選 argon → 預留只在 vertex profile 的 budget provider（扣錯 profile） | 共同 | WP9 |
| F-VTX5 | `s17_1_pi_wrapper_maps_endpoint_env_without_argv_secret` | fake pi 記錄環境與 argv → key 只在 SP2 確認的變數；argv／stderr 無 key（出現在 argv） | Linux | WP9 |
| F-VTX6 | `s11_12_pi_discovery_reports_each_profile` | 一把 key 存在一把不在 → models 只含有 key 者、逐 profile 細節、0 網路（只看 first()） | 共同 | WP9 |
| F-VTX7 | `s17_1_duplicate_model_or_unknown_provider_env_refused` | 兩 profile 同 model、`provider_env` 鍵不在白名單 → 設定載入拒（接受） | 共同 | WP9 |
| F-VTX8 | `x_real_pi_gemini_argon_observed_equals_selected` | RC 真 Vertex → observed＝selected、usage 可觀測、budget settle（缺紀錄） | RC 實機 | WP18 |
| F-VTX9 | `s17_1_pi_anthropic_path_unchanged_regression` | 既有 Anthropic 路徑 M4 fixture 全綠（任一改變） | 共同 | WP9 |
| F-VTX10 | `s17c_vertex_sync_creds_requires_dedicated_service_account_shape` | `sync-creds --harness pi-vertex` 收 `authorized_user` ADC 或空檔 → `REFUSED`；`service_account` JSON → 接受、不連網（接受使用者 ADC） | 共同 | WP9 |
| F-COP1 | `s11_12_copilot_table_free_commands_disjoint_from_launch` | 免費命令與 launch 不相交、dispatch_enabled=false（含 prompt 命令或 true） | 共同 | WP11 |
| F-COP2 | `s11_12_copilot_owner_disabled_is_unavailable_not_failure` | fake copilot 回停用訊息 → unavailable(owner_disabled)、0 網路；即使 dispatch_enabled=true，選模與 launch recheck 都須拒絕，不記 excluded／skipped；其他可用且獲授權的 harness 仍可選（當失敗或仍派 copilot）；接線 fixture：`m5_cop2_owner_disabled_copilot_is_skipped_for_codex_without_failure`、`m5_cop2_owner_disabled_only_authorized_copilot_yields_no_ready_job_and_no_failure`、`m5_cop2_launch_recheck_rejects_ready_copilot_job_after_owner_disabled`（實作期修訂，見 §4.15a WP11） | 容器 | WP11 |
| F-COP3 | `s11_12_copilot_prompt_never_in_argv`（r7b 期望改寫，函式名可沿用） | m5-owner-32：launch argv 以 `-p {prompt}` 開頭且恰一個佔位符，只記檔案路徑；root 讀本文經 stdin 交 wrapper，再放入真 CLI 的 `-p`，本文不進 log／ops；fake 記錄器驗本文與尾端換行；空 stdin 或 ≥131072 bytes → 拒絕；非 copilot 表含 `{prompt}` 且 dispatch_enabled → 載入拒。守護：`s11_12_copilot_wrapper_delivers_prompt_without_leaking_to_logs`、`s11_12_copilot_wrapper_delivers_stdin_prompt_when_argument_path_is_unreadable`、root-only `s17c_copilot_wrapper_delivers_prompt_under_uid_separation`（CI root-mode；實作期修訂，見 §4.15a WP11） | Linux；UID 分離子例需 root | WP11 |
| F-COP4 | `s17_1_copilot_429_marker_waits_not_hangs` | fake 輸出 429 後不退出 → wrapper timeout → harvest；job 分類仍 Timeout，discovery／availability 投影有 rate_limited 冷卻，缺 retry-after 預設 3600 秒，下一輪不派該 copilot job（卡住或未投影）。端到端 `s17_1_copilot_429_hang_harvest_cools_subscription`；反例 `s17_1_timeout_with_rate_limit_marker_does_not_cool_non_copilot_harness`（實作期修訂，見 §4.15a WP11） | Linux | WP11 |
| F-COP5 | `s5_copilot_identity_observable_or_dispatch_disabled` | identity_pointer 缺 → 表拒 dispatch_enabled=true；收取時缺實際回答模型、回答模型衝突、有 pointer 卻缺值、或含損壞 JSON 協定行 → 清 observed identity 並加 OutputUnparseable；所選模型讀不到或不符 → OptionIgnored；純文字診斷維持 marker 解析；守護 `c5_copilot_malformed_json_fails_closed_but_plain_rate_limit_stays_classified`（缺身分仍通過；實作期修訂，見 §4.15a WP11） | 共同 | WP11 |
| F-COP6 | `s17c_copilot_credential_granted_only_to_copilot_job` | claude 與 copilot job 並行 → 只有 copilot job 有憑證、0600；root-only 子例 `s17c_copilot_credential_granted_only_to_copilot_job_parallel_uids` 驗跨 UID 拒讀與 revoke，進 CI root-mode 的 cred_grant 單元測試 binary（外流；實作期修訂，見 §4.15a WP11） | Linux；跨 UID 子例需 root | WP11 |
| F-COP7 | `m5_cop7_harness_kind_copilot_exhaustive_and_fake_run_completes` | 編譯期窮舉＋序列化往返＋fake copilot 走完一個 job（漏 match） | 容器 | WP11 |
| F-COP8 | `x_real_copilot_gpt_5_4_job_evidence`（歷史 fixture 名保留） | owner 啟用後以 copilot **1.0.92**＋`mai-code-1.1-flash` 在 RC 實跑 → observed＝selected、marker 正確、egress Clean（缺紀錄 → T1 不得起算，除非豁免；m5-owner-35；實作期修訂，見 §4.15a WP11） | RC 實機 | WP18 |
| F-COP9 | `s17c_copilot_sync_creds_rejects_non_fine_grained_token_shape`（r7b 期望改寫，函式名可沿用） | m5-owner-34：沿用 owner 既有登入；空檔、缺檔、不可讀或 symlink 來源 → REFUSED；可讀的一般非空檔 → 接受、不連網、不寫 log、不驗 token 前綴或範圍（可非互動呼叫由 F-COP8 實機驗；實作期修訂，見 §4.15a WP11） | 共同 | WP11 |
| F-CRD1 | `x_real_credential_scope_signoff_evidence` | T1 前 owner 的 `CredentialScope` 簽註涵蓋 Vertex（專屬服務帳號、只 aiplatform.user；憑證形式另依 m5-owner-31）；copilot 依 m5-owner-34 只驗憑證存在且可非互動呼叫，不驗範圍；缺必要證據 → J13 `FAIL credential_scope`（缺紀錄仍開跑；實作期修訂，見 §4.15a WP11） | RC 實機 | WP18 |

**tier、shadow、quality**

| ID | fixture | 輸入 → 期望（反例） | 平台 | WP |
|---|---|---|---|---|
| F-TIER1 | `s16_reviewer_must_be_strictly_higher_tier` | builder Tier1；reviewer 候選 Tier1、Tier2 → 只選 Tier2（選同級） | 共同 | WP1、WP12 |
| F-TIER2 | `s16_top_tier_builder_downgraded_to_keep_reviewer_headroom` | builder 候選 Tier3、Tier1；reviewer 最高 Tier2 → 選 Tier1、trace `downgraded_from`（選 Tier3） | 共同 | WP12 |
| F-TIER3 | `s16_unknown_tier_blocks_with_no_eligible_agent_model` | reviewer 或 builder tier 未知／無表 → `TIER_UNKNOWN`、`NoEligibleAgentModel`（視為合格或 builder 誤記無 headroom；實作期修訂，見 §4.15a WP12） | 共同 | WP1、WP12 |
| F-TIER4 | `s16_rule_disabled_preserves_m4_selection` | rule=Disabled → 選模與 M4 相同（改變） | 共同 | WP12 |
| F-TIER5 | `s16_tier_trace_recorded_in_selection_trace` | 一次派工 → trace_json 含 tier、`thala inspect` 顯示（缺） | Linux | WP12 |
| F-TIER6 | `s16_same_revision_different_body_rejected` | 同 revision 改內容重載 → 拒、doctor `TierSetRejected`、沿用同 revision 原列；即使另一 revision 具有被拒內容的 digest 也不得換列；新 revision 同 entries digest → 不寫、沿用該既有列並 doctor（套用被拒表；實作期修訂，見 §4.15a WP12） | Linux | WP12 |
| F-TIER7 | `s16_tier_set_loaded_once_per_revision` | 重啟 3 次 → 1 列（3 列） | 共同 | WP3 |
| F-TIER8 | `s16_independence_and_tier_both_apply` | DifferentHarness＋tier → 兩條件同時成立才合格（只看一條） | 共同 | WP12 |
| F-TIER9 | `s6_real_reviewer_above_builder_evidence` | T2 → 每個 reviewer job verdict＝Satisfied 或明確 blocked（同級） | RC 實機 | T2 |
| F-TIER10 | `s16_copilot_outage_downgrades_builder_not_blocks_all` | m5-owner-63／m5-owner-39：(i) copilot 不可用、sonnet 可用 → builder 選 haiku，argon candidate 由 sonnet 審；(ii) sonnet 亦不可用 → builder 選 haiku、downgraded_from=argon，argon candidate blocked、haiku candidate 仍由 argon 審。raw 照走、不算介入，>7200 秒亦不自動整體暫停；daemon 另以 `s16_copilot_outage_does_not_record_intervention` 驗不寫介入（全部 blocked、計介入或自動暫停；實作期修訂，見 §4.15a WP12） | 共同 | WP12 |
| F-SHD1 | `x8_shadow_input_written_after_dispatch_commit` | 派工 → commit 後一列 AgentModelSelection（同交易或缺） | Linux | WP14 |
| F-SHD2 | `x8_shadow_write_failure_never_blocks_dispatch` | 注入 worker 寫入錯誤 → job 照常派工、doctor、`missing_inputs`＋1；Core 不開 shadow 交易，且 `inputs_dropped`＝0（worker 寫入錯誤阻塞派工或漏報缺失） | Linux | WP14 |
| F-SHD3 | `x8_core_never_reads_shadow_tables_lint` | 原始碼掃描 → 只有允許檔案出現（其他檔出現） | 共同 | WP14 |
| F-SHD4 | `x8_shadow_results_never_touch_judgements_or_decisions` | r4：shadow worker 跑 100 筆（含 Answer 與各種缺失）前後 `judgements`、`decisions`、`authorization` 計數不變；worker 的 store API 只寫 `judgment_shadow_results`、`judgment_provider_calls`（增加或取得其他寫入 API） | 共同 | WP14 |
| F-SHD5 | `x8_shadow_agreement_computed_by_thala_ignores_provider_claims` | r4：provider 回覆夾帶 `"agrees": true` 但答案與 actual 不符 → 記 false；結果列的 `final_call_id` 指向他 shadow、他 provider，或 reply 種類與呼叫 outcome 不一致 → `judgment_shadow_results_call_matches` ABORT（照收） | 共同 | WP2、WP14 |
| F-SHD6 | `x8_shadow_audit_lists_coverage_and_disagreement` | 10 派工、9 輸入、7 結果（5 一致）→ missing 1、agreements 5、disagreements 2（數字錯） | 共同 | WP3、WP14 |
| F-SHD7 | `x8_shadow_export_contains_no_secret_or_home_path` | 匯出 → 無 job HOME 路徑、憑證檔名、env 值；r5：與外送共用 `outbound_secret_scan`（同一實作，F-JPV14 引用）（含） | 共同 | WP14 |
| F-SHD8 | `x8_real_shadow_audit_evidence` | r4：T2 真 JEV 呼叫（daemon client）→ audit 存檔、四個 point 皆有結果或具名缺失原因、`pending_results`＝0、`judgment_provider_cost_micros` 等於呼叫列和；F-JPV1 的值比對掃描在 RC 實機重跑 0 命中（缺紀錄） | RC 實機 | T2、T4 |
| F-JPV1 | `m5_jpv1_judgment_key_never_in_argv_env_log_db_or_evidence` | r4（m5-owner-14）：以哨兵金鑰跑 20 次呼叫（含逾時、429、5xx、回覆不合、代理拒絕）→ curl 的 `/proc/<pid>/cmdline` 與 `environ`、`/proc/<pid>/fd` 的連結目標（stdin 為 pipe、無金鑰檔路徑）、daemon log 與 stderr、DB 全表傾印、`shadow export`、報表、`ops.jsonl`、body 暫存檔（呼叫後已刪）、代理 pipe 輸出皆無哨兵值；r5（finding 18）：注入一個以含金鑰的結構觸發的 panic（`RUST_BACKTRACE=1`）→ log 無命中；`/proc/<daemon>/limits` 的 core 上限為 0、`prctl(PR_GET_DUMPABLE)`＝0；`format!("{:?}", key)` 為 `JudgmentApiKey(<redacted>)`（任一命中） | 容器 | WP14 |
| F-JPV2 | `m5_jpv2_judgment_key_unreadable_by_job_core_and_judgment_uid` | r4：物化檔 root:root 0400、目錄 0700；租約 UID、Core UID、judgment UID open → EACCES；`cred_grant` 對任何 harness 都不授予 `jev/` 前綴（含設定把 `jev/key` 寫進出貨表 `credential_files` 的反例 → 載入拒絕）；任何 job HOME 無此檔（任一可讀或被授予） | Linux root | WP14 |
| F-JPV3 | `m5_jpv3_sync_creds_jev_shape_check_and_hot_update` | r4：`sync-creds --harness jev`：空檔、多行、含空白或非可列印字元、長度 <16 → 拒；r5（finding 17）：含 `"`、`\`、`#`、`;` 或任何 `[A-Za-z0-9._~+/=-]` 以外字元 → 拒；daemon 讀到同樣不合形狀的物化檔 → 延後原因 `CredentialMissing`、不呼叫 curl；合格 → `credential_poll_secs` 內可呼叫；`--remove jev` → 下一次為延後 `CredentialMissing`（不寫列、host 紀錄無事件）；被掛載父目錄 inode 前後相同（接受壞形狀或替換掛載目錄） | 容器 | WP14 |
| F-JPV4 | `m5_jpv4_rc_image_contains_no_judgment_credential` | r4：RC image 檔案系統與 config（env、label、history）掃描：無金鑰檔、無 `TYPESAFE_API_KEY` 等變數名、無 host 環境檔路徑（命中） | 容器 | WP14、WP18 |
| F-JPV5 | `m5_jpv5_provider_contract_suite_jev_and_fake` | r4（m5-owner-16）：同一組契約測試對 `JevJudgmentPort`（fake curl＋fake 端點）與 `FakeJudgmentPort` 皆通過：deadline＋2 秒內回傳、不 panic、十一種 outcome 對應正確、錯誤字串不含金鑰、`supports`／`declared_qualification` 與設定一致；r5（finding 20、21）：**hostile fake 變異**——ask 內 panic → `MalformedReply`＋doctor、worker 存活；sleep 超過 deadline → 看門狗 `timeout_ms＋3 秒` 內記 `Timeout`、放棄執行緒；連續 3 個放棄 → provider 停用到重啟＋doctor；回覆 1 MiB → `MalformedReply`；回傳紀錄填他 shadow／他 attempt／錯時間／錯 host → `MalformedReply`、不採用回覆；自報 `cost_micros`＝0 但 tokens 有值 → 記錄值為 worker 重算值（任一實作不過仍可註冊，或 hostile 行為讓 worker 停擺或低報成本） | 共同 | WP14 |
| F-JPV6 | `m5_jpv6_swapping_provider_never_changes_core_output` | r4：同一組 facts／history 與派工序列，路由指向 jev（fake 端點）、fake provider、無 provider 三種設定 → `derive_next_step` 輸出、派工序列、`judgements`／`decisions` 計數完全相同，只有 `judgment_shadow_*`、`judgment_provider_calls`、`judgment_proxy_events` 不同；r5（finding 24）：比較前把 `observed_seq` 與所有 `*_seq` 欄正規化（shadow 寫入推進全域 facts 序號，屬預期差異）；`core_loop.rs` 的 `derive_next_step` 呼叫點只傳 `DeterministicFallback`（任一非序號差異） | Linux | WP14 |
| F-JPV7 | `m5_jpv7_provider_single_registration_point_lint` | r4：原始碼掃描：端點 URL、`curl` 子程序與金鑰路徑只出現在 `judgment_provider/jev.rs`；`JudgmentProviderKind` → 實作只在 `build_provider_table`；Core 推導、`next_step.rs`、`launch.rs`、`harvest.rs` 不引用 provider 模組（其他檔出現） | 共同 | WP14 |
| F-JPV8 | `m5_jpv8_provider_unavailable_records_missing_never_blocks_dispatch` | r4：fake 端點依序拒連、逾時、429、500、回覆缺欄、qualification 不符 → 各記一列對應 outcome、shadow 結果 `unavailable`、`missing_results` 依原因計數、`agrees` 為 NULL；r5（finding 22）：移除金鑰、超出月上限、移除路由 → **不寫列**、`pending_by_deferral` 依原因計數，到 deadline 才各一列 `expired`（`deferral` 為對應原因）；同期派工延遲與 Core tick 數與無 provider 時相同；r5（finding 24；2026-11-08 修訂）：worker 每秒 50 筆寫入壓測時，A／B 交錯取樣的 dispatch p99 差 ≤10% 或絕對差 ≤20 ms；連續 5 次失敗 → doctor `JudgmentProviderDegraded`（派工受影響、缺失被當一致，或延後原因寫列） | Linux | WP14 |
| F-JPV9 | `m5_jpv9_provider_timeout_kills_child_and_core_keeps_ticking` | r4：fake 端點掛住不回 → `timeout_ms`＋2 秒內 curl 程序組被終止、outcome `timeout`、無殘留程序；掛住期間 Core 照常派工與 harvest（Core 等 provider 或殘留程序） | Linux | WP14 |
| F-JPV10 | `m5_jpv10_worker_restart_no_duplicate_attempts` | r4：呼叫中 kill daemon → 重啟後同一 shadow 輸入以 attempt＋1 續做、不超過 `max_attempts`；`(shadow, provider, attempt)` 重複 INSERT 被 UNIQUE 拒；結果列至多一列；6 小時未收斂 → 一列 `expired`（attempt 0）；r5：attempt 只計連網列（重複呼叫、兩列結果、延後消耗 attempt，或永不收斂） | Linux | WP3、WP14 |
| F-JPV11 | `m5_jpv11_provider_cost_recorded_and_caps_enforced` | r4：回覆含 usage → `cost_micros` 依凍結價格表（r5：worker 重算）；無 usage → `per_call_upper_bound_micros` 且 `cost_estimated=1`；attempt 0 列為 0；把 `max_calls_per_hour`、`monthly_cost_cap_micros` 調小 → 超過後延後 `HourlyCapReached`／`MonthlyCapReached`、不寫列且 host 紀錄無連線；r5（finding 23）：UTC 月界（月底 23:59:59 與次月 00:00:00）上限重置正確；報表 `judgment_provider_cost_micros` 等於列和、`cost_ratio_milli` 不含此項而 `cost_ratio_with_judgment_milli` 含（超支、漏計、月界錯或混入判定比值） | Linux | WP6、WP14 |
| F-JPV12 | `m5_jpv12_deferral_writes_no_rows_and_resumes` | r5（finding 22、27）：時上限用盡後以模擬時鐘持續輪詢 1 小時（120 輪）→ `judgment_provider_calls` 列數不增長、attempt 不被消耗；上限恢復 → 同一輸入以 attempt 1 續做並收斂（列數隨輪詢增長，或恢復後不續做） | 共同 | WP14 |
| F-JPV13 | `m5_jpv13_strict_endpoint_and_config_tolerance` | r5（finding 16、23）：`strict_endpoint_check` 拒 `https://api.typesafe.ai@evil/`、`https://api.typesafe.ai.evil/`、`https://api.typesafe.ai:8443/v1/systemone`、`https://API.typesafe.ai/v1/systemone`、`https://api.typesafe.ai./v1/systemone`、`http://api.typesafe.ai/…`、`https://api.typesafe.ai/v1/%73ystemone`、帶 query／fragment、未列路徑；接受省略與 `:443`；設定列缺 `monthly_cost_cap_micros`、為 0、多一個未知欄、URL 不合 → 只停用該列＋doctor，daemon 照常啟動、派工照常；`generate-default-config.py` 的預設列 cap＝0 → 未註冊（任一被接受、或 daemon 起不來） | 共同 | WP1、WP14 |
| F-JPV14 | `m5_jpv14_outbound_payload_whitelist_and_secret_scan` | r5（m5-owner-24、finding 25）：四個決策點的外送 body 以 `deny_unknown_fields` 往返且鍵集合等於白名單快照；shadow 輸入含 `touched_areas`（路徑）、`uncertainty`／`candidate_context`（自由文字）、finding 文字 → body 中皆不存在；模型 id 不在價格表 → `payload_refused`；把哨兵憑證值或 `/claim/…` 路徑塞進任一可序列化欄位 → `outbound_secret_scan` 命中 → `payload_refused`（attempt 0、不連網、fake 端點收到 0 個請求）、doctor `ShadowPayloadRefused`、結果 `unavailable`；fake 端點收到的全部 body 以同一掃描器重掃 0 命中（任一非白名單欄位外送或命中仍外送） | 共同 | WP1、WP14 |
| F-JPV15 | `m5_jpv15_shadow_input_queued_off_core_thread` | worker 每輪從 store facts 純函式推導四個記錄點輸入並冪等寫入；同一 request 重複推導不新增列；Core 不開 shadow 交易、不入隊，`inputs_dropped`＝0；daemon 重啟後依持久 facts 重推、唯一索引防重（Core 寫 shadow、推導輸入重複落列或 `missing_inputs` 未反映缺少的輸入） | Linux | WP14 |
| F-JPX1 | `m5_jpx1_proxy_allows_only_jev_endpoint_443` | r5（m5-owner-22）：judgment UID 對代理送 `CONNECT evil.example:443` → 403＋`host_not_allowed`；`CONNECT 1.2.3.4:443`、`CONNECT [::1]:443` → `ip_literal`；`CONNECT api.typesafe.ai:8443` → `port_not_allowed`；`API.TYPESAFE.AI:443`、`api.typesafe.ai.:443` → `host_not_allowed`；`GET http://…` → 405＋`method_not_connect`；請求頭 5 KiB 或 3 秒未完成 → `malformed_request`；測試 resolver 把 api.typesafe.ai 解到 127.0.0.1／10.0.0.1 → `resolved_address_not_public`；`CONNECT api.typesafe.ai:443`（fake 上游）→ 200、位元組雙向轉送；每個請求一列 `judgment_proxy_events`、拒絕者 doctor `JudgmentProxyRefused`；r6（N4）：測試 resolver 回 [公網位址, `10.0.0.5`] → `resolved_address_not_public`，對清單中任何位址（含公網那個）都沒有連線；`::ffff:10.0.0.1`、`::ffff:8.8.8.8`（映射一律拒）、`64:ff9b::a00:1`、`100.64.0.1`、`198.18.0.1`、`0.0.0.1`、`224.0.0.1`、`fe80::1` 各一 → 拒；resolver 第一次回公網位址、第二次起回 `127.0.0.1`（rebinding）→ resolver 被呼叫恰 1 次、代理只連第一次驗證過的位址、`upstream_remote_addr` 等於它（任一他站、他埠、IP 字面值或內部位址被放行，混入內部位址時仍連公網那個，或以主機名稱再解析後連線） | Linux | WP14 |
| F-JPX2 | `m5_jpx2_proxy_rejects_non_judgment_peer_uid` | r5（m5-owner-22）：以租約 UID 24100、Core UID 23003、forge UID 23011、root 連 `127.0.0.1:<port>` → `peer_uid_not_allowed{uid}`、連線在讀取請求前關閉、事件 `target` 為 NULL；judgment UID → 接受；`/proc/net/tcp` 查無對端（以 test hook 模擬）→ `peer_unresolved`；r6（N6）：前兩次查無、第三次查到 → 放行；四次皆查無 → `peer_unresolved`，worker 記一列 `proxy_refused`（attempt 計入）、退避 60 秒才重試，1 小時內第 3 次出 doctor `JudgmentProxyRefused`；代理不綁 `0.0.0.0`／`::`（容器外連不到）（他 UID 被放行、代理對外可見，或 `PeerUnresolved` 被立即重送／不計入） | Linux root | WP14 |
| F-JPX3 | `m5_jpx3_direct_bypass_detected_by_sampler_and_host` | r5（m5-owner-22）：以 test hook 讓 judgment UID 的 curl 不帶 `--proxy` 直連 fake provider 端點（模擬程式錯誤）→ 取樣器記 uid 23013 的非 loopback socket → `container_egress_verdict` 出 `JudgmentProxyBypass`；host 紀錄的該連線對不到任何放行代理事件的上游位址 → `JudgmentProxyBypass`；再以 <100 ms 的短連線重做 → 取樣器可能漏、host 紀錄必抓到；r6（N5）：歸 WP14 單一 owner（需要 WP14 的 `--proxy` 測試掛鉤），取樣器解析的單元部分見 F-EGR14（WP8）（任一層判 Clean） | Linux root | WP14 |
| F-JPX4 | `m5_jpx4_curl_argv_forces_proxy_lint` | r5（m5-owner-22、finding 19、20）：原始碼掃描 `jev.rs`：argv 第一個元素為 `-q`；恰一個 `--proxy`，值以 `http://127.0.0.1:` 開頭；含 `--proxytunnel`、`--proto =https`、`--proto-redir =https`、`--max-redirs 0`；**不含** `--noproxy`、`--preproxy`、`--socks4`／`--socks5*`、`--connect-to`、`--resolve`、`--unix-socket`、`--interface`、`--cacert`、`--capath`、`-k`／`--insecure`（`--cacert`／`--resolve` 只允許出現在 `#[cfg(feature = "test-support")]` 的 `for_test`）；子程序環境鍵集合＝{PATH, LANG}；stdin 設定恰一行 `header = "Authorization: Bearer …"`（任一違反） | 共同 | WP14 |
| F-JPX5 | `m5_jpx5_proxy_down_never_falls_back_to_direct` | r5：殺掉代理程序 → curl 連 loopback 被拒、outcome `transport_error`、host 紀錄無任何到 provider 端點的連線；daemon 退避重啟代理＋doctor `JudgmentProxyRefused`；代理恢復後呼叫續做（出現直連 fallback，或代理不被重啟） | Linux | WP14 |
| F-JPX6 | `m5_jpx6_image_contains_judgment_proxy_0555` | r6（N1）：prod、ci-release、ci-test 三種 image 各有 `/opt/thala/bin/thala-judgment-proxy`，mode 0555、owner root、不可寫；`builtin-release` 的 binaries 摘要含之；daemon 以 judgment-proxy UID 啟動它後 `/proc/net/tcp` 恰有一列 uid 23014 的 LISTEN `127.0.0.1:39443`（缺檔、權限不符，或找不到 binary 時 shadow 仍照常連網） | 容器 | WP14 |
| F-JPX7 | `m5_jpx7_listener_owner_checked_before_every_call` | r6（N6）：代理啟動前以租約 UID 佔住 `127.0.0.1:39443` → 代理 bind 失敗、退出碼 3、doctor `JudgmentProxyRefused`；worker 每次 curl 前檢查 listener → 延後原因 `ProxyUnavailable`、不啟動 curl、`judgment_provider_calls` 不增列、attempt 不消耗；test hook 讓自檢讀到的 LISTEN 列 uid 不是 23014 → 代理退出 3；佔用解除後代理重啟、呼叫續做；test hook 在檢查之後、curl 之前換掉 listener → 該連線沒有配對的放行代理事件，`answer` 寫不進去（觸發器 `judgment_provider_calls_proxy_allowed` 拒）、記為失敗嘗試（curl 對非 23014 的 listener 發出請求而無告警，或 answer 被記錄） | Linux root | WP14 |
| F-RQ1 | `r23_missing_quality_keeps_verdict_unchanged` | 有 findings 無 quality → verdict 同 M4、Missing{Absent}（verdict 改或 harvest 失敗） | 共同 | WP13 |
| F-RQ2 | `r23_out_of_range_score_recorded_as_missing` | 分數 0、6、"5"、缺一維 → OutOfRange／Malformed／Incomplete（Reported） | 共同 | WP1 |
| F-RQ3 | `r23_quality_prompt_does_not_change_stage_contract_digest` | 同 Stage 新舊 prompt → digest 相同、prompt_revision 不同（digest 變） | 共同 | WP13 |
| F-RQ4 | `r23_builder_bound_from_candidate_origin_job` | haiku builder 產生的 candidate → builder＝claude-haiku（填 reviewer） | Linux | WP13 |
| F-RQ5 | `r23_every_reviewer_evidence_has_one_quality_row` | 3 輪 review → 3 列（少列） | Linux | WP13 |
| F-RQ6 | `r23_model_evidence_view_groups_first_accepted_review_by_builder` | 兩 builder 各兩輪 → 只計每 (claim, stage) 第一份被接受者（計入後續輪） | 共同 | WP3 |
| F-RQ7 | `s7_real_first_review_quality_coverage_evidence` | T2 → 覆蓋率 100%（含 Missing）（缺紀錄） | RC 實機 | T2 |
| F-RQ8 | `m5_rq8_missing_quality_never_counts_as_pass_or_score` | r4（m5-owner-15）：3 份第一份被接受的 review：1 份 Reported、2 份 Missing → `reported 1`、`missing 2`、`score_sums` 只含 1 份、`first_review_pass` 只依 verdict（Missing 被補預設分數或當通過） | 共同 | WP3、WP13 |

**GitHub、workflow**

| ID | fixture | 輸入 → 期望（反例） | 平台 | WP |
|---|---|---|---|---|
| F-GHR1 | `s8_forge_token_readonly_delivered_to_forge_uid_only` | 容器 `github` 憑證 → 只有 forge UID 可讀、job HOME 無（job 可讀） | 容器 | WP15 |
| F-GHR2 | `s8_forge_never_attempts_write_endpoints_lint` | 原始碼掃描 → forge 模組無寫入方法與 push／pr create（出現） | 共同 | WP15 |
| F-GHR3 | `s8_fake_gh_etag_reuse_304_budget_accounting` | fake gh 回 304 → snapshot 重用、budget 依規則扣（重新下載） | 共同 | WP15 |
| F-GHR4 | `s8_real_conditional_refresh_304_reuses_snapshot` | 真唯讀 token → 304 重用（缺紀錄） | RC 實機 | WP15 |
| F-GHR5 | `s8_real_budget_exhausted_defers_only_dependent` | 真 token、極小 budget → 只相依 step waiting（全域停止） | RC 實機 | WP15 |
| F-GHR6 | `s8_real_monitor_queries_zero_api_calls` | 100 次查詢 → forge 計數不變（增加） | RC 實機 | WP15 |
| F-GHR7 | `s8_real_follow_up_issue_readback_verified` | r5（finding 3）：真唯讀 token、owner 在 `source_repo` 開一個含 `thala-int:<id>` 標記的真 issue 並登記 → forge worker 讀回 `fetched`、判定 `Verified`；r6（N2）：第二次 → 再一列 `fetched`（請求不帶 `If-None-Match`）；token 只在 forge 子程序（缺紀錄、或 report 程序持有 token） | RC 實機 | WP15 |
| F-GHR8 | `s8_issue_key_forge_path_unconditional_and_carried` | r6（N2）：(1) `endpoint_for`：`issue:o/r#12` → `repos/o/r/issues/12`；`issue:o/r#x`、`issue:o#1`、`issue:o/../r#1` → 拒；(2) `parse_gh_response`：issue key 200 → `Fresh`＋`body: None`＋`issue: Some(http_status 200、欄位齊、markers 依 `follow_up_issue_markers`)`；404、410 → `NotFound`＋`issue: Some(404／410)`；403、429、500 → 既有對照且 `issue: None`；body 缺 `created_at` → `Malformed`；**`pr:` key 的 410 仍為 `Transport`**；(3) fake gh 記錄 argv：issue key 連續兩次讀回皆不含 `If-None-Match`；`forge_etags` 無 issue key 列、`snapshots` 列數不變；(4) `record_forge_issue_response`：`fetched`／`moved`／`not_found`／`Malformed` → served；`Transport`／403／429 → 寫一列 `forge_unavailable`、請求維持 pending；`forge_api_windows.requests` 只在 `reserve_forge_api_request` 預扣時 +1、`not_modified` 不變；非預期 304 → `forge_unavailable`＋served；未登記 issue 的請求 → 不寫 check 列、served、不重試；請求已被服務 → 只記視窗；(5) 既有 17 處 `ForgeFetchRecord` 字面量的 diff 只有 `issue: None`（`:874` 另含 (2) 的填值），`github.rs` 與 `tests/github_refresh.rs` 既有測試全綠（PR 的 410 被改判、issue 送條件請求、未登記請求無限重試，或既有測試被改） | 共同 | WP15 |
| F-WF1 | `s9_core_spawned_child_sets_parent_root_name_and_inherits_target` | r4（m5-owner-13）：Core 建立的子 claim：parent／root／child_name 寫入、issue_ref／repo／target 同父、id＝`<parent>+<name>`（實作期修訂，見 §4.15a WP16）、`claim_clock` 在 spawn 列之後；父在 coverage lane → 子 claim 同 lane（root＝自己、target 或 lane 不同、id 非確定性） | 共同 | WP3 |
| F-WF2 | `s9_child_spawn_refused_when_parent_closed_or_other_target` | r4：父已結案；target 不同 → `claims_parent_open_same_target` ABORT、spawn 交易整體回滾（無半套子 claim、無父 hold）（接受） | 共同 | WP2 |
| F-WF3 | `p3_spec_input_requires_done_non_development_claim` | spec input 指向未結案或 SatisfyUntilDone claim → `REFUSED`／ABORT（接受） | 共同 | WP2、WP3 |
| F-WF4 | `p3_spec_input_cannot_be_attached_after_submit` | `claim_clock` 後 INSERT `claim_spec_inputs` → ABORT（接受） | 共同 | WP2 |
| F-WF5 | `s9_multi_producer_integrate_daemon_e2e_core_spawns_children` | r4；r7c 改寫（m5-owner-64；改寫 r12 測試第 (3) 段的「子 claim 以 done 結案」斷言，不是在其後延伸）：以 production `run_tick`＋`m5_hold_checkpoint`、真 Git repo：coverage lane 的 research 父 claim（allowance 涵蓋 p1、p2，m5-owner-57 範本）→ Core 自動建立 2 個子 claim（子 workflow CrossValidation、Git candidate，§14.6 WP16-02／-05）→ 子 claim 各走 planner→builder→unit gate 後，view 只有 `Waiting(ParentIntegration(P))`、沒有 `AskMainAgent`、`merge_queue` 無子 claim 列、子授權仍不含 ship 類操作 → 父只派**一次** integrator（`child_inputs`＝{p1, p2}、`candidate_input`＝None）→ 產出 candidate 的 origin 為 JobOutput、恰兩條 `child_output` 邊 → 父的 gate（與 plan 有的 review）→ 進 queue → ship → 本機 merge → 父 `Closure::Done` 的同一交易內 P+p1、P+p2 皆 `Closure::Done`（DoneRecord 的 ship／merge＝父的）、子 candidate ref 的保留期從父結案起算（F-GC1 的 WF5 版）→ 下一輪檢查點每個子 claim 各一筆 `hold_settle`（＝子 settle 合計）與 `hold_release`（＝30−settle），重跑檢查點不再寫入；反例三則：子 claim 先 reject → 父 `ChildNotDone`、不被級聯成 Done；以 CLI 放寬子授權 → 拒；只整合一個子產出 → 父不進 queue（子 claim 自行 ship／merge 或發問、父缺子產出即 done、hold 不結算或重複結算；主 agent 手動提交子 claim） | Linux | WP16 |
| F-WF6 | `s9_generate_select_daemon_e2e` | GenerateSelect 3 candidate → selection evidence／decision、未選中 ref 依引用保留（卡住）；r4：與 F-WF9 各自獨立必備（m5-owner-16） | Linux | WP16 |
| F-WF7 | `s9_real_a_to_b_dogfood_evidence` | 真 claim → §11.2 第 4 點四項證據（缺紀錄） | RC 實機 | T2 |
| F-WF8 | `s9_real_research_integrate_select_and_pairwise_evidence` | r4（m5-owner-16）：真 claim → research（含 Core 自動建立子 claim）、generate/select、pairwise 各一例；r7c（m5-owner-64）：research 例依 (c′)／(i) 結案，前置為 integrator 子產出 materialize（F-CHD41、F-CHD42）已合併（缺任一紀錄） | RC 實機 | T2 |
| F-WF9 | `s9_pairwise_compare_daemon_e2e` | r4（m5-owner-16）：CompareTournament 3 candidate → pairwise comparison evidence 推導勝出集合、round 只作 projection（卡住或保存 mutable round） | Linux | WP16 |
| F-CHD1 | `m5_chd1_submit_parent_flag_refused` | r4（m5-owner-13）：`thala submit --parent P` 與 `--child-name` → clap 未知參數；placement JSON 帶 `parent` → `deny_unknown_fields` 拒；皆無任何寫入（可提交子 claim） | 共同 | WP3 |
| F-CHD2 | `m5_chd2_child_claim_clock_requires_spawn_row` | r4：直接 INSERT 一張有 parent 的 claim 再寫 `claim_clock` 而無 `child_claim_spawns` → ABORT；spawn 列金額與父 hold 不符、decision 不存在、父本身是子 claim → `child_claim_spawns_consistent` ABORT；經完整 spawn 交易 → 接受；r5：`parent_reservation_id` 為 r4 的 `child:<c>` 形式 → CHECK 拒（變異：拿掉任一觸發器即紅） | 共同 | WP2 |
| F-CHD3 | `m5_chd3_allowance_covered_child_spawned_by_core_with_core_decision` | r4：父授權 `child_claim_allowance.allowed_children={research}`、plan 對到 `ChildClaim(research)` → 推導 `CreateChildClaim`（source＝ParentAllowance）；執行後同交易有 `child_claim_authorized`（origin＝core）、子 claim、子授權、子 budget、父 hold、spawn 列；父 lane 已關 → `Blocked(ChildClaim{LaneClosed})`（缺任一或要求主 agent 核准） | 共同 | WP1、WP3 |
| F-CHD4 | `m5_chd4_uncovered_child_asks_main_agent_then_core_creates` | r4：allowance 不含該名稱 → `Ask(ApproveChildClaim)`（M1 行為不變）；核准後 → `CreateChildClaim`（source＝MainAgentDecision）；名稱不在 workflow.children → `Blocked(ChildClaim{UndeclaredChild})`；名稱含 `/` → `ChildNameInvalid`；r5（m5-owner-26）：allowance 為 None、cap 存在而核准 → 父授權補 allowance 後建立（細節 F-CHD17）；cap 為 None 而核准 → `Blocked(ChildClaim{AuthorizationNotDerivable})`＋doctor；`s5_selection_comparison.rs:1128`～`:1147`、`builders.rs:4648` 的「沒有 Ask」斷言照舊成立（自行建立、回空集合、建出不合法 id，或既有斷言被改） | 共同 | WP1、WP16 |
| F-CHD5 | `m5_chd5_child_authorization_never_wider_than_parent` | r4：proptest 256 例：任意父授權 → `derive_child_authorization` 結果 `authorization_within`＝true、無 FormShipCandidate／Merge／CreatePullRequest／CloseIssue、freeze digest 相同、`child_claim_allowance=None`；父是子 claim → `DepthExceeded`；子 workflow 為 SatisfyUntilDone → `WorkflowNotAllowed`；r5（finding 13）：`max_concurrent_jobs_*` **等於**父，且加入子 claim 前後 `effective_concurrency_limit` **相等**（任一欄更寬，或上限被子 claim 拉低） | 共同 | WP1 |
| F-CHD6 | `m5_chd6_child_budget_held_from_parent_never_overspends` | r5 改（m5-owner-23）：父 limit 100、每子 40、合計上限 100：前兩個建立（父 `budget_holds` 各一筆 `hold` 40）、第三個 `BudgetInsufficient{requested 40, remaining 20}`；`max_children`＝2 時第三個 `CountExceeded`；子 claim 實際花費不能超過 40（子 budget 既有 Overspend）；父自己的 job 在兩個 hold 存在時可用額度＝20（`next_step.rs:5009` 的 `balance()` 含 hold）；父 `balance().remaining` 始終 ≥0（超支、第三個仍建立，或 remaining 未扣 hold） | 共同 | WP1、WP3 |
| F-CHD7 | `m5_chd7_child_hold_settles_after_subtree_final` | r5 改（m5-owner-23；取代 r4 的「結案交易 release child:＋reserve child-spent:」）：子 claim 花 15 後 done → 結案交易本身**不動**父 ledger；下一 tick Core 檢查點寫 `HoldSettle` 15＋`HoldRelease` 25（同一交易）；父 remaining 此時才增加 25；重跑檢查點不重複（`settlement_key` UNIQUE、`HoldNotOpen`）；`ReservationAuditView` 不把 hold 報成孤兒、`open_holds` 清空且 Σ ≤ limit；`root_cost`＝父＋子 settle 和、不含 HoldSettle（重複、漏計，或在結案交易內轉換） | 共同 | WP3、WP16 |
| F-CHD8 | `m5_chd8_core_kill_during_spawn_never_duplicates` | r4：在 spawn 交易各語句之間（含 commit 前、commit 後未回報）逐一注入 Core crash point → 重啟後恰一個子 claim、一筆父 hold、一列 spawn、一筆 decision；commit 前 kill → 0 列並於下一 tick 重新建立；同 intent 重送 → 冪等成功；內容不同 → `SpawnConflict`（重複列、遺失或半套）；r5（finding 11）：歸 WP16（`CreateChildClaim` 的推導與分派在 WP16） | Linux | WP16 |
| F-CHD9 | `m5_chd9_rejected_child_blocks_parent_no_respawn` | r4：Core 建立的子 claim reject → 父 `Blocked(ChildClaim{ChildNotDone})`、doctor `ChildClaimRefused`、經既有路徑轉主 agent 問題；之後不再推出 `CreateChildClaim`；M1～M4 既有子 claim（無 spawn 列）reject 時行為不變（自動重建或改變舊行為） | 共同 | WP1、WP16 |
| F-CHD10 | `m5_chd10_parent_reject_cascades_to_open_children` | r4：父 claim reject（主 agent、cancel）→ Core 端到端：未結案子 claim reject（reason `parent_closed:<parent>`）、其 running job 有 `job_cancel_requests(reason_kind='claim_rejected', origin='core')`；exit-gate 無孤兒 worktree；r5（finding 11、14）：歸 WP16；`decided_by` 指向同交易寫入的 Core `reject` decision（報表與 `decided_by` JOIN 皆查得到）；被取消 job 之後 settle → hold 在子樹終態後才結算（子 claim 殘留、job 繼續、`decided_by` 為字串，或 hold 在級聯交易內被轉換） | Linux | WP16 |
| F-CHD11 | `m5_chd11_child_claims_merge_into_root_work_item` | r4：cohort 父 claim 有 2 個子 claim：報表 denominator 只計 1 個 work item、`child_claims` 列 2、子 claim 上的介入計入根 item、成本含子 claim、outcome 取根 claim；`lane_caps` 只計根；3 個子 claim 同時 active 不構成 3+ 並行視窗（子 claim 另成 work item 或灌水並行） | 共同 | WP1、WP6 |
| F-CHD12 | `m5_chd12_m1_to_m4_tests_unchanged_after_next_step_changes` | r4（m5-owner-18）：§13.5 列出的 `next_step.rs`、`facts.rs`、`authorization.rs`、r5：`budget.rs`、`write.rs` 的 `load_ledger`／`insert_ledger_entry_tx`、`github.rs` 變更合併後，M1～M4 既有測試（含 `s5_selection_comparison.rs` 的子 claim 授權測試、`m3_decide.rs:86`、`budget.rs` 既有 11 個測試）全綠；diff 掃描 `crates/*/tests` 與既有 `#[cfg(test)]` 只允許機械補 `child_spawns`／`child_claim_allowance` 欄位，r7c（m5-owner-64）另允許 `child_inputs`／`spawn_record`／`child_outputs`（WP16 自有的 `m5_chd13_spawned_child_keeps_wait_and_child_output`（`thala-domain/tests/m5_wp16_child_claims.rs:476`）spawned＋Done 分支的期望隨 (i) 由 `candidate_input` 改為 `child_inputs`，不屬 M1～M4 期望；legacy 的 `m5_chd9_legacy_rejected_child_keeps_integrator_child_output` 不變）；r5（finding 11）：整條歸 WP16（最後 rebase 的 `next_step.rs` 擁有者），WP7、WP12 的每包 gate 已含既有測試全綠（期望值或斷言被改）；實作期修訂（見 §4.15a WP16 第 16 條）：固定基準 `e5a90d9`、精確 allowance 與 pending 語意分別核對；原節錄 104 筆與現況 `entries` 116 筆的差異見 §4.15a WP16 第 16 條；`2026-11-06` 的 `pending_owner_review` 可通過精確 gate 比對但不構成 owner 核准或普遍豁免（實作期修訂，見 §4.15a WP16） | 共同 | WP16 |
| F-CHD13 | `m5_chd13_m5_parent_with_unspawned_child_blocks` | r5（finding 8）：父授權帶 `measurement_freeze`，直連 `INSERT INTO claims(parent_claim_id…)` 建子 claim（不寫 `claim_clock`）→ 父推導 `Blocked(ChildClaim{SpawnRecordMissing})`＋doctor（r6，N5：變更稽核 `UnattestedMutation` 的部分拆為 F-CHD19、歸 WP5）；同樣情境但父授權無 freeze 與 allowance（M1～M4 形式）→ 既有行為不變（直連子 claim 被當正常子 claim、或 M1～M4 行為改變） | 共同 | WP16 |
| F-CHD14 | `m5_chd14_parent_authorization_change_narrows_open_children` | r5（finding 10、27）：spawn 前一刻父授權收緊（版本 +1）→ spawn 交易回 `ParentAuthorizationChanged{expected, actual}`、0 列，下一 tick 依新版本重推並建立；spawn 後父授權收緊（`retry_limit`、`allowed_git_operations`、`max_concurrent_*`）→ 同一交易寫子 claim 新授權版本、`authorization_within(子, 父)` 恆真、`cancel_running_on_tighten` 對子 claim 的 running job 生效；approve 補 allowance（放寬父）→ 子授權不變寬（子授權落後或被放寬） | 共同 | WP1、WP3 |
| F-CHD15 | `m5_chd15_spawn_transaction_idempotent_store_unit` | r5（finding 11 的 store 部分）：store 單元：`spawn_child_claim` 各語句之間注入錯誤 → 整體回滾、0 列；同 intent 重送 → 冪等；不同 intent → `SpawnConflict`（半套或重複） | 共同 | WP3 |
| F-CHD16 | `m5_chd16_parent_reject_cascade_store_unit` | r5（finding 11、14 的 store 部分）：store 單元：父結案交易對 2 個未結案子 claim 各寫一筆 origin＝core 的 `reject` decision（含 `decision_clock`）再結案，`closure_json.decided_by`＝該 decision id（JOIN 成功）；對其 running job 寫 `job_cancel_requests`；`budget_holds` 無任何新列（`decided_by` 為字串、漏 cancel，或級聯動了 hold） | 共同 | WP3 |
| F-CHD17 | `m5_chd17_approve_without_allowance_supplements_parent_authorization` | r5（m5-owner-26、finding 12）：父 allowance 為 None、凍結 `child_allowance_cap`＝{每子 30}：approve `ApproveChildClaim(research)` → 同一交易寫 `ChildClaimAuthorized`、父授權 v+1（allowance＝{allowed_children={research}, 每子 30, 合計 30, max_children 1}）與 `AuthorizationChanged{version}`；下一 tick `CreateChildClaim`；已有 allowance 但不含名稱 → 只加名稱、數值不變；cap 為 None → 不補、`Blocked(AuthorizationNotDerivable)`＋doctor；補出的數值不超過 cap（不同交易、數值超 cap，或 approve 後仍被擋而 cap 存在） | 共同 | WP3、WP16 |
| F-CHD18 | `m5_chd18_cross_parent_names_concurrent_ticks_and_missing_budget` | r5（finding 27 (c)～(e)）：兩個父 claim 各有子名稱 `research` → `P1+research`、`P2+research` 互不撞號；兩個 Core tick（兩條連線）同時對同一 intent 執行 spawn → 恰一組列、另一者走冪等分支；父無 claim-scope budget → `Blocked(ChildClaim{BudgetInsufficient{requested, remaining: 0}})`（撞號、重複建立，或無 budget 仍建立） | 共同 | WP16 |
| F-CHD19 | `m5_chd19_direct_child_insert_flagged_by_mutation_audit` | r6（N5，自 F-CHD13 拆出）：父授權帶 `measurement_freeze`，以直連（不經 store API）`INSERT INTO claims(parent_claim_id…)` 建子 claim → `claims` 的變更稽核出 `UnattestedMutation`、定稿 blocker (s)、自動 BreakGlass 列（`detection_key` 去重）；經 store `spawn_child_claim` 建立者 → 成對、不出 verdict（直連漏報，或正常建立誤報） | 共同 | WP5 |
| F-CHD20 | `m5_wp16_child_output_ready_requires_all_criteria_no_job_no_queue` | r7c（m5-owner-64）：spawned 子 claim 驗收標準全滿足、current source＝最新已採信、無 current 的 Ready／Launched job、無未對帳 git 操作、不在 queue、ref 已建 → `child_output_ready`＝Some(c)；逐一破壞任一條件（少一條驗收標準、有 job、有 pending git 操作、在 queue、無 spawn 列）→ None（任一破壞後仍 Some） | 共同 | WP16 |
| F-CHD21 | `m5_wp16_child_output_not_ready_after_spec_change` | r7c：子 claim 就緒後寫入 spec 新版本、驗收標準改變 → None，父的 `child_outputs` 不含它（舊產出仍被當成就緒） | 共同 | WP16 |
| F-CHD22 | `m5_wp16_child_output_requires_closing_ops_subset` | r7c：子 plan `required_closing_operations`＝{CreateCandidateRef} 且已在 c 上成功 → Some；尚未成功 → None；含 `Archive` 等其他種類、或 Git candidate 而 plan 未要求／子授權不含 `CreateCandidateRef` → None，且子 claim 推導 `Blocked(NoLegalPath)`（DoneRecord 缺必要的 closing 操作，或子 claim 無告警地一直等待） | 共同 | WP16 |
| F-CHD23 | `m5_wp16_child_output_integrated_follows_resync_and_job_inputs_not_selection` | r7c：父 candidate 鏈 integrator（`child_inputs` 含 c）→ Resync → Archive，從最末端起算 → true；只經 `selection` 邊相連 → false；`Imported` 起點 → false；`from` 與 current source 不同時以參數為準（走 selection 而 fail-open，或漏走 Resync／Archive） | 共同 | WP16 |
| F-CHD24 | `m5_wp16_input_manifest_digest_unchanged_without_child_inputs` | r7c：golden：`child_inputs` 為空的 manifest JSON 與 digest 和追補前逐位元相同；非空時序列化含 `child_inputs` 且 round-trip 相等（既有 job 的 manifest digest 改變） | 共同 | WP16 |
| F-CHD25 | `m5_wp16_waiting_parent_integration_round_trip` | r7c：`WaitingCondition::ParentIntegration(P)` 的 serde 名稱為 `parent_integration` 且 round-trip；`ClaimFacts` 的 `spawn_record`／`child_outputs` 空值不序列化、既有 facts JSON 照常可讀；projection 文字為「等待父 claim 整合」（未知欄位被接受、或文字缺漏） | 共同 | WP16 |
| F-CHD26 | `m5_wp16_parent_done_closes_integrated_children_same_transaction` | r7c：store 單元：父 done 的結案交易 → 已整合的 2 個子 claim `Closure::Done`，DoneRecord 的 ship／merge 操作／merge commit＝父的、`closing_operations`＝子 claim 在就緒 candidate 上成功的 CreateCandidateRef；三者 `closure_seq` 屬同一交易、`closure_unix` 相同；子 candidate ref 的 `retain_until`＝父 closure＋retention（子 claim 未結案，或在另一交易結案） | 共同 | WP16 |
| F-CHD27 | `m5_wp16_parent_done_rejects_unintegrated_open_child` | r7c：父 done 時一個子 claim 已整合、一個未整合（plan 改版後不再被對應）→ 前者 Done；後者先有 Core `Reject{parent_closed:<P>}` decision 再以 reject 結案、job 取消；已 reject 的子 claim 不動（孤兒子 claim 留在 `Waiting(ParentIntegration)`，或被誤標 Done） | 共同 | WP16 |
| F-CHD28 | `m5_wp16_parent_done_never_rolls_back_after_merge` | r7c：父 merge 後、close 前：(1) `thala cancel P+p1`；(2) 子 claim 出現新的已採信 candidate（不再就緒）→ 父 close 仍成功、該子 claim 走 reject 分區、已 cancel 者不動；注入 store 錯誤 → 父子都未結案，下一次重推 `Close` 成功（父永久無法結案，或只有一方結案） | 共同 | WP16 |
| F-CHD29 | `m5_wp16_child_authorization_widening_is_refused` | r7c（(d7)）：有 spawn 列的子 claim：CLI `revise_authorization` 加回 `FormShipCandidate`，或 `retry_limit` 高於 rederive 結果 → refused、無新版本列；收窄 → 接受；父授權變更的同步收窄（F-CHD14）仍通過；無 spawn 列的根 claim 照舊（放寬被接受，或合法收窄被拒） | 共同 | WP16 |
| F-CHD30 | `m5_wp16_cleanup_protects_child_inputs` | r7c：父 integrator 的 current job 以 `child_inputs` 引用子 candidate → 子 claim facts 的 `cleanup_candidate_references` 含它，worktree cleanup 不回收；job terminal 收取後不再保護（被回收，或永久保護） | 共同 | WP16 |
| F-CHD31 | `m5_wp16_integrator_single_ready_job_for_all_children` | r7c（(i)）：2 個子 claim 都就緒 → 恰一個 integrator ReadyJob（`child_inputs`＝{p1, p2}、`candidate_input`＝None），沒有 `NoLegalPath`；只有 p1 就緒 → `WaitChildren([P+p2])`、不派；N＝1 也走 `child_inputs`；無 spawn 列的 legacy 照舊單一 `candidate_input`（每個子 claim 各派一個 job、互相去重成 NoLegalPath） | 共同 | WP16 |
| F-CHD32 | `m5_wp16_integrator_edges_one_per_child_input` | r7c：integrator 產出 candidate（origin JobOutput）→ `candidate_edges` 恰兩條 `child_output`、沒有 `chain_input`；`child_inputs` 指向不存在、不屬 `<P>+<name>`、無 spawn 列或未採信的 candidate → 交易回滾；既有 `insert_candidate_writes_edges_mechanically`（`write_transitions.rs:1336`）不變（少邊、多邊，或既有邊改變） | 共同 | WP16 |
| F-CHD33 | `m5_wp16_harvest_accepts_child_input_superseded_by_newer_child_candidate` | r7c：integrator 執行中子 claim 又有更新的已採信 candidate → harvest 交易仍成功、邊指向 manifest 宣告的那個子 candidate（套用 legacy「最新已採信者」規則而整體回滾，reservation 不 release） | 共同 | WP16 |
| F-CHD34 | `m5_wp16_ready_child_does_not_resync_when_target_moves` | r7c（P0-A）：子授權含 Resync、`unit` gate 帶 `Surface::Base`：父 merge 移動 target 後的同一 tick，就緒子 claim 仍是 `Waiting(ParentIntegration)`、沒有 Resync 操作、`child_outputs` 不變（先推出 Resync） | 共同 | WP16 |
| F-CHD35 | `m5_wp16_queued_child_leaves_merge_queue` | r7c（P0-F）：已在 merge queue 的 spawned 子 claim 就緒 → 送 `ClaimNotReady`、離開 queue、`Waiting(ParentIntegration)`；未就緒而推導走到 `EnqueueMergeQueue` 處 → 改推 `WaitParentIntegration`（子 claim 佔住 queue 首位，或發 `RejectOrAdjustAuthorization`） | 共同 | WP16 |
| F-CHD36 | `m5_wp16_parent_not_enqueued_until_all_child_outputs_integrated` | r7c：父 gate evidence 已滿足 AC-p1／AC-p2，但 current source 的 lineage 只含 p1 的產出 → 不推 `EnqueueMergeQueue`、改推 hook 的 producer；兩者皆在 lineage → 進 queue（父缺子產出就進 queue） | 共同 | WP16 |
| F-CHD37 | `m5_wp16_queued_parent_leaves_queue_when_child_output_changes` | r7c：父已在 queue（含 head）時某子 claim 不再就緒或產出改變 → `ClaimNotReady`、離開 queue（父帶舊產出 ship） | 共同 | WP16 |
| F-CHD38 | `m5_wp16_rejected_child_still_blocks_parent_child_not_done` | r7c：父 merge 前子 claim reject → 父 `ChildNotDone`（經既有問題路徑）、不進 queue、不被級聯成 Done；`m5_chd9_*`、`m5_chd13_*` 的 legacy 期望不變（父照常 ship，或被 reject 的子 claim 被改成 Done） | 共同 | WP16 |
| F-CHD39 | `m5_wp16_parent_merge_and_child_same_tick_closes_both` | r7c（P0-A、P2）：daemon、真 Git、production `run_tick`：父 merge 與就緒子 claim 在同一 tick 依 `created_seq` 順序處理 → 下一 tick 父 Close、子 claim 在同一交易 Done；同 tick 稍後處理到的 `Close(既有 closure)` 不當錯誤（子 claim Resync 後父永遠不結案，或印「已結案」錯誤） | Linux | WP16 |
| F-CHD40 | `m5_wp16_child_waiting_parent_has_no_main_agent_question` | r7c：子 claim 等待父整合期間（含超過 `blocked_ask_after_secs`）：view 只有 `Waiting(ParentIntegration(P))`、`answer_requests` 無子 claim 列、沒有 `AskMainAgent`（轉成發問或 Blocked） | Linux | WP16 |
| F-CHD41 | `m5_wp16_integrator_launch_resolves_child_candidate_refs` | r7c（P0-E）：integrator job 帶 `child_inputs`：launch 以各子 claim 的 live candidate ref 解析出 commit、job 進 Launched；子 ref 已回收 → job 留 Ready、doctor detail 為「candidate ref 無法解析」（因父 facts 沒有子 ref 而永遠 Ready，或解析到錯的 commit） | Linux | WP16 |
| F-CHD42 | `m5_wp16_integrator_prompt_lists_child_outputs` | r7c（P0-E）：`build_prompt` 對帶 `child_inputs` 的 job 依名稱排序列出每個子 claim id、子 candidate id 與 commit；不帶 `child_inputs` 的 job，prompt 與追補前逐位元相同（缺子產出資訊，或改變既有 prompt） | Linux | WP16 |
| F-CHD43 | `m5_wp16_done_child_is_not_spec_input` | r7c：`--spec-input P+p1`（經 (c′) done 的子 claim）→ `REFUSED`、沒有任何寫入；domain `validate_submit_m5` 與 store `submit_claim_m5` 同義；done 的 research 根 claim 照常接受（F-WF3）（子 claim 被接受） | 共同 | WP16 |
| F-CHD44 | `m5_wp16_parent_done_cascade_abort_before_after` | r7c：store 沒有交易內 failpoint，改以 CHD8 式子行程在父結案交易 commit 前、後 abort（`ExitStatusExt::signal` 置於 `#[cfg(unix)]`，Windows check 須能編譯）→ commit 前 abort：父子都未結案，重啟後重推 `Close` 一次完成；commit 後 abort：父子都已結案、不重複寫（只有父或只有子結案） | Linux | WP16 |
| F-BUD1 | `m5_bud1_hold_transition_table` | r5（m5-owner-23）：`ledger_apply` 的 10×9 轉移矩陣逐格（最後一筆 10 種含「無」× 下一筆 9 種）與 §4.3b 表一致；`Hold` 記在非 claim scope、帶 job、帶 key、金額 0、id 非 `hold:` → `InvalidTransition`；`Estimate` 用 `hold:` id → `InvalidTransition`；`HoldSettle` 缺 key、key 重複、金額 > held → 拒；`HoldRelease` ≠ held − settled → 拒；兩類混用 → 拒（任一格與表不符） | 共同 | WP1 |
| F-BUD2 | `m5_bud2_hold_counts_in_overspend_and_balance` | r5：limit 100、父 job reserve 30、hold 40 → Ok；再 hold 40 → `Overspend`；`HoldSettle` 15＋`HoldRelease` 25 → `balance()`＝reserved 30、settled 15、remaining 55；`HoldSettle`／`HoldRelease` 永不觸發 Overspend（hold 未計入、或結算改變 committed） | 共同 | WP1 |
| F-BUD3 | `m5_bud3_root_cost_excludes_hold_settle` | r5：根 claim 與子 claim 的 settle 合計 25、父 budget 有 `HoldSettle` 15 → `root_cost`＝25（HoldSettle 被重複計入） | 共同 | WP1 |
| F-BUD4 | `m5_bud4_existing_budget_tests_unchanged` | r5（m5-owner-23「不得改變 M1～M4 既有 budget 測試期望」）：`budget.rs` 既有 11 個測試（`s12_6_budget_scope_four_values`～`root_cost_sums_settlements_for_root_and_descendant_claim_budgets`）的函式本體與 `e5a90d9`／`d8c84df` 逐字相同且全綠；`LedgerKind` 既有六個變體的序列化值不變（任一既有測試被改或紅） | 共同 | WP1 |
| F-BUD5 | `m5_bud5_hold_settlement_waits_for_subtree` | r5：`hold_settlement_for`：子 claim 未結案 → `SubtreeOpen`；已結案但子 budget 有 reservation 停在 `Reserve`／`Bind`／只有 `Estimate` → `SubtreeReservationOpen`；全部 `Release` → `Ok{held 40, settle Σ, release 40−Σ}`；已 `HoldSettle` → `HoldAlreadySettled`；r6（N9）：父 history 無該 Hold → `HoldMissing`（且 F-BUD8 的檢查點對它出 doctor、不當完成）；Σ > held（偽造資料）→ `SettledExceedsHold`（任一原因誤判、`HoldMissing` 被當成完成，或金額錯） | 共同 | WP1 |
| F-BUD6 | `m5_bud6_late_settle_after_child_reject_settles_full_subtree` | r5（finding 2 的反例，m5-owner-23 指定）：父 limit 100、子 hold 40；子 job A 已 settle 10、job B 執行中（子 budget reserve 20）；父 reject 級聯使子 claim reject（結案時刻子 settled＝10）→ 檢查點拒（`SubtreeReservationOpen`），父 remaining 維持 100−40−父自用；job B 於結案**之後** terminal、settle 20（子 settled＝30 > 結案時刻的 10）→ 下一 tick `HoldSettle` 30＋`HoldRelease` 10；全程每一步父 reserved＋settled ≤ 100；以結案時刻的 10 直接寫 `hold_settle` → 觸發器 `budget_holds_settle_subtree_final` ABORT（r4 路徑下父會多出 20 可用額度——本 fixture 對 r4 實作必紅） | Linux | WP16 |
| F-BUD7 | `m5_bud7_budget_holds_sql_guards` | r5：SQL 層同義核對（§0.11 末段抽測 D 組的 20 項）：hold 只能記在子 claim 之父的 claim-scope budget、金額 > 0、id 與 child 相符、同 child 一筆；hold→hold_settle→hold_release 順序與金額；hold_settle 要求子已結案、子 budget 全部 release、金額＝子 settle 合計；結算後子 budget 再寫 `budget_ledger` → `budget_ledger_child_hold_sealed` ABORT；一般 claim 不受影響；不可改刪（任一觸發器被拿掉仍綠） | 共同 | WP2 |
| F-BUD8 | `m5_bud8_hold_settlement_pass_crash_safe_and_idempotent` | r5：Core 檢查點交易在 `HoldSettle` 與 `HoldRelease` 之間注入 crash point → 兩筆皆無；重啟後重做恰一次；兩個 tick 同時跑 → 恰一組；子 claim 結案逾 1 小時仍未結算 → doctor `ChildHoldPending`＋`ReservationAuditView.stale_holds` 附原因（半套、重複，或卡住無告警） | Linux | WP16 |
| F-BUD9 | `m5_bud9_every_ledger_apply_site_sees_holds` | r5：`load_ledger` 合併 `budget_holds` 後，`write.rs` 每個 `ledger_apply` 呼叫點（`:3161`、`:3182`、`:3231`、`:5466`、`:5514`、`:5577`、`:5725`、`:5773`、`:5821`、`:5857`）在「limit 100、hold 40、父 job 再 reserve 70」時一律 `Overspend`；`insert_ledger_entry_tx` 把 hold 類寫進 `budget_holds`、job 類寫進 `budget_ledger`（hold 類誤寫 `budget_ledger` 會被既有 kind CHECK 拒）；api scope 與 cost view 查詢結果不含 hold（任一呼叫點看不到 hold，或 hold 混入 api／cost 查詢） | 共同 | WP3 |
| F-BUD10 | `m5_bud10_hold_release_amount_formula` | r6（N9）：hold 40、HoldSettle 15 → HoldRelease 只接受 25，24、26 → `InvalidTransition`；HoldSettle 0 → HoldRelease 只接受 40；HoldSettle 41（> held）→ `InvalidTransition`；以既有 `Release` 公式（Σ Reserve − Σ Settle）判 hold 的實作 → 期望值恆為 0、本 fixture 紅；SQL 觸發器 `budget_holds_transition` 對同一組金額同義（以 Release 公式判 hold，或接受錯誤金額） | 共同 | WP1 |

**故障注入、cleanup、GC**

| ID | fixture | 輸入 → 期望（反例） | 平台 | WP |
|---|---|---|---|---|
| F-INJ-01 | `m5_inj01_core_kill_mid_builder_keeps_generation_and_budget` | 見 §11.3（丟 job、double settle） | 容器、RC 實機 | WP17、T3 |
| F-INJ-02 | `m5_inj02_daemon_sigkill_during_review_keeps_instance` | 見 §11.3（instance 改變） | 容器、RC 實機 | WP17、T3 |
| F-INJ-03 | `m5_inj03_container_restart_after_merge_intent_reuses_intent` | 見 §11.3（重複 merge） | 容器、RC 實機 | WP17、T3 |
| F-INJ-04 | `m5_inj04_hot_upgrade_with_three_active_claims_no_job_lost` | 見 §11.3（job 中斷） | 容器、RC 實機 | WP17、T3 |
| F-INJ-05 | `m5_inj05_provider_config_corruption_isolated_to_provider` | 見 §11.3（連坐其他 provider） | 容器、RC 實機 | WP17、T3 |
| F-INJ-06 | `m5_inj06_selection_mismatch_rejected_history_only` | 見 §11.3（被接受） | 容器、RC 實機 | WP17、T3 |
| F-INJ-07 | `m5_inj07_candidate_state_access_denied_eacces` | 見 §11.3（可讀） | 容器、RC 實機 | WP17、T3 |
| F-INJ-08 | `m5_inj08_build_id_mismatch_history_only_no_1302` | 見 §11.3（ship） | 容器、RC 實機 | WP17、T3 |
| F-INJ-09 | `m5_inj09_target_moves_after_approval_resync_rebind` | 見 §11.3（用舊 base merge） | 容器、RC 實機 | WP17、T3 |
| F-INJ-10 | `c9_concurrent_claim_during_fence_m5_rc` | 見 §11.3（碰真 legacy 或未偵測） | 容器、RC 實機 | WP17、T3 |
| F-INJ-11 | `m5_inj11_each_scenario_converges_exit_gate_witness_ops` | 十情境每次後 exit-gate Pass、witness Consistent、ops Clean、丟 job 0（任一不符） | 容器、RC 實機 | WP17、T3 |
| F-INJ-12 | `m5_inj12_precondition_not_met_means_not_counted_as_pass` | precondition 未達 → 不注入、不記通過（記通過） | 容器 | WP17 |
| F-INJ-13 | `m5_inj13_status_doctor_degrade_read_only_when_core_absent` | Core 不在 → 降級唯讀直讀並標示（報錯或假資料） | 容器 | WP17 |
| F-CZ1 | `s17f_6_exit_gate_reports_four_numbers_and_exit_code` | 乾淨 → Pass 0；一個殘留 branch → Fail 3＋原因（退出碼錯） | 共同 | WP17 |
| F-CZ2 | `s17f_6_exit_gate_refuses_with_active_jobs` | 1 active → `RefusedActiveJobs`、退出 3（Pass） | 共同 | WP17 |
| F-CZ3 | `s17f_6_temporary_ref_classification_matches_plan` | 各類 ref 各一 → 依 §11.4 分類（保留中 candidate ref 被計入） | 共同 | WP17 |
| F-CZ4 | `s17f_6_candidate_ref_unaccounted_fails` | 結案 claim 有無理由 candidate ref → Fail（Pass） | 共同 | WP17 |
| F-CZ5 | `x5_real_exit_gate_after_cohort_and_injection` | T4 → Pass、紀錄存檔（缺紀錄） | RC 實機 | T4 |
| F-CZ6 | `m5_cz6_exit_gate_after_release_switch_waits_for_git_effects_gate` | INJ-04 後 gate 關閉前 → 不判定（提早判定） | 容器 | WP17 |
| F-GC1 | `s17f_7_child_candidate_ref_retained_until_parent_closed` | 父開子關 → 子 ref 保留（回收） | Linux | WP16 |
| F-GC2 | `s17f_7_gc_readback_refused_with_active_jobs` | 1 active 或 exit-gate 非 Pass → 腳本拒絕（執行 gc） | 容器 | WP17 |
| F-GC3 | `s17f_7_real_gc_prune_now_readback_after_cohort` | T4 → 三情境 tree 全部讀回（任一遺失） | RC 實機 | T4 |
| F-GC4 | `s17f_7_gc_readback_prechecks_inside_subcommand_exit3` | 直接執行容器內 `thala m5 gc-readback`（繞過外層腳本）且有 active job 或 exit-gate 非 Pass → 退出 3、不執行 gc（執行 gc） | 容器 | WP17 |

**migration、RC、彩排、lint、安全**

| ID | fixture | 輸入 → 期望（反例） | 平台 | WP |
|---|---|---|---|---|
| F-MIG1 | `s17c_9_migration_0006_additive_only_lint` | 解析 `0006_m5.sql` 的頂層語句 → 只含 CREATE TABLE（新表名）／CREATE TRIGGER／CREATE [UNIQUE] INDEX／INSERT INTO schema_compat／INSERT INTO state_witness；觸發器本體只允許 `SELECT RAISE(...)` 與 `INSERT INTO mutation_audit`（r2）；r3：非註解內容不得含 `strftime`／`datetime(`／`julianday`／`'now'`／`current_timestamp`，witness 基線 INSERT 必須位於第一個 `*_mutation_audit_*` 觸發器之前（含 ALTER、DROP、RENAME、頂層 UPDATE／DELETE、觸發器本體改寫其他表或重建既有表、SQL 牆鐘、基線排在稽核觸發器之後） | 共同 | WP2 |
| F-MIG2 | `s17c_9_hot_release_0005_to_0006_with_backup` | 帶 M4 資料的 v5 DB promote M5 release → drain → 備份 → `--allow-migration` → v6、資料完整（未備份即遷移） | Linux | WP2 |
| F-MIG3 | `s17c_9_migration_0006_failure_rolls_back` | fixture 版本 7 的失敗分支（`release.rs:2172`～`:2177` 改 `fail7`）→ 交易回滾、DB 仍 v5（半套 schema） | Linux | WP2 |
| F-MIG4 | `s17c_9_restore_backup_after_0006` | 0006 後 `thala-ctl restore-backup` → 回 v5 且 M4 release 可開（無法回復） | Linux | WP2 |
| F-MIG5 | `s17c_9_m4_binary_refuses_v6_db` | M4 binary 的 schema 範圍對 v6 DB → `TooNew`（ReadWrite／ReadOnly） | 共同 | WP2 |
| F-MIG6 | `s17c_9_v5_rows_without_clock_excluded_from_cohort` | v5 舊 claim 升級後無 `claim_clock`、授權無凍結 → BeforeFreeze、排除於 cohort、報表不崩潰（反例：被算入 cohort 或判 Unmeasurable） | 共同 | WP2、WP6 |
| F-MIG7 | `s17c_9_test_support_fixture_moved_to_v7` | test-support 註冊 (7,…)；N-5 各依賴點全綠；真 0006 經 guarded release migration 套用（版本 6 撞號） | 共同 | WP2 |
| F-MIG8 | `s17c_9_immutable_triggers_cover_all_append_only_tables` | 每個 append-only 新表有 UPDATE／DELETE 觸發器；`IMMUTABLE_TRIGGERS`＋`INSERT_GUARD_TRIGGERS`＝`TRIGGERS`（漏表） | 共同 | WP2 |
| F-MIG9 | `s17c_9_trial_hot_release_needing_migration_refused` | 凍結有效時 promote 需 migration 的 release → `REFUSED`（放行） | Linux | WP2 |
| F-MIG10 | `s17c_9_m1_to_m4_suites_green_on_v6_schema` | r5（finding 9）：0006 在既有表上新增 74 個觸發器（含 INSERT 守衛 `claims_parent_open_same_target`、`budget_ledger_child_hold_sealed` 與 72 個稽核觸發器）會改變既有 DML 行為；M1～M4 全部 store／daemon 測試（含以 `insert_claim_at_seq_tx`、`write.rs:1584` 與 testkit builders 插入子 claim 者）在 v6 schema 上零失敗、零跳過；任一失敗即停工回報而不是改既有測試（只比對 `sqlite_master` 而不跑既有套件） | 共同 | WP2 |
| F-RC1 | `x1_m4_container_matrix_rerun_on_m5_rc` | M5 RC image → `docker/tests/wp14.sh`、`wp14b.sh`、`wp14c.sh` 全部 PASS（codex 真案例待額度，其餘真憑證案例須過）（任一 FAIL） | 容器、RC 實機 | WP18 |
| F-RC2 | `d15_wp14c_rerun_after_codex_reset` | codex 額度恢復後 WP14c 完整實跑 PASS（缺紀錄 → M6 前置） | RC 實機 | WP18 |
| F-RC3 | `d31_j11_steps_15_to_17_real_smoke` | J11 第 15～17 步、真 harness 憑證 → smoke Done（SmokeFailed） | RC 實機 | WP18 |
| F-RC4 | `x1_hot_upgrade_build_reruns_rc_subset` | 試跑中 promote 新 build → 凍結的 `rc_subset_fixtures` 在新 build 全部重跑並寫 `rc-subset/<build>.json`；任一 FAIL → 停線、回滾、報表該 build `rc_subset_passed=false`（未重跑即繼續派工） | 容器、RC 實機 | WP17、WP18、T2 |
| F-T0-1 | `m5_t0_1_rehearsal_full_pipeline_green` | 彩排 J13～J26 全流程（任一步失敗） | 容器 | T0 |
| F-T0-2 | `m5_t0_2_rehearsal_report_deterministic_twice` | 兩次報表位元一致（不一致） | 容器 | T0 |
| F-T0-3 | `m5_t0_3_rehearsal_blockers_trigger_refused` | 未分類 op、witness 不符、Open item、unpriced job 逐一觸發 → `--finalize` REFUSED（放行） | 容器 | T0 |
| F-T0-4 | `m5_t0_4_rehearsal_envelope_suspend_resume_path` | 暫停／恢復走通（卡住） | 容器 | T0 |
| F-T2 | `m5_t2_cohort_ge_8_work_items_terminal_report_finalizable` | T2 完成 → ≥8 work item 終態、`--finalize` 成功（缺紀錄） | RC 實機 | T2、T4 |
| F-NAM1 | `naming_lint_covers_m5_spec` | `MARKDOWN_FILES` 與規格清單含 m5-spec；`EXACT_WHITELIST`＝抽取結果；散文無黑名單詞（漏掃） | 共同 | WP0 |
| F-SEC1 | `m5_sec1_no_credential_material_in_reports_logs_fixtures` | R-21 秘密掃描＋報表、ops、watch、faults 輸出掃描 → 0 命中（命中） | 共同 | WP6 |
| F-SEC2 | `m5_sec2_container_security_unchanged_cap_drop_no_new_privileges_no_docker_sock` | 容器參數快照比對 M4 → 相同（任一放寬） | 容器 | WP18 |

**總數（實作期修訂，m5-owner-69）**：§12.2 主表具名 fixture ID 共 385 個（本輪前 384＋移回 F-CDX4 1 個；含注入 13 個）；平台：共同 228、Linux 64、Linux root 9、Linux 且 UID 分離子例需 root 1、Linux 且跨 UID 子例需 root 1、容器 36、容器＋RC 實機 13、RC 實機 33；含 RC 實機共 46 個。只計主表 ID 列，不重複計入同編號補充案例。

**r3 歷史總數（非現行）**：具名 fixture 290 個（綜合稿 236＋r2 新增 46＋r3 淨增 8；含注入 13 個）；平台分布：共同 167、Linux 48、Linux root 2、容器 30、容器＋RC 實機 13、RC 實機 30；平台含「RC 實機」者合計 43 個。r3 新增 10：F-WIT8、F-MUT4～F-MUT10、F-EGR9、F-RPT15；r3 移出 2：F-CDX4（移 M6，§15）、F-WVR1（m5-owner-5 後無豁免機制，由 F-RPT15 取代）；r3 改寫期望：F-WIT1、F-MUT1～F-MUT3、F-ISO8（改為試跑 harness 版，函式名改 `m5_iso8_real_trial_harness_parallel_uid_isolation`）、F-CDX5、F-MIG1。r2 新增：F-FRZ7、F-TGT1、F-TGT2、F-ISS5、F-ISS6、F-LNE8、F-PRE6、F-CLK7、F-CLK8、F-INT11、F-AUD8～F-AUD11、F-OPS1、F-WIT6、F-WIT7、F-MUT1～F-MUT3、F-WSD1、F-RPT11～F-RPT14、F-WVR1（r3 移出）、F-BM8、F-BM9、F-BYP6、F-BYP7、F-PAR10、F-LIM7、F-ENV7、F-ENV8、F-C7R7、F-ISO9、F-ISO10、F-EGR6～F-EGR8、F-VTX10、F-COP9、F-CRD1、F-TIER10、F-GC4、F-RC4；r2 改寫期望：F-LNE1、F-ISS3、F-PRE1、F-CLK2、F-AUD4、F-WIT1、F-PAR5、F-ISO4、F-EGR5、F-CDX2、F-MIG6。計數由 §12.2 表格機械彙整（WP0 以腳本核對，與本行不符時以表格為準修正本行）。

**WP8 實作期新增／補充驗收**（實作期修訂，見 §4.15a WP8；沿既有 F-ISO5／F-WSD1／F-EGR4／F-EGR7 歸屬，不占用後續裁決的 fixture 編號）：

| 歸屬 | 已合併 fixture | 輸入 → 期望（反例） | 平台／WP |
|---|---|---|---|
| F-ISO5 | `m5_iso5_resolve_retry_withdraw_and_cleanup_commit_in_single_transaction`、`m5_iso5_resolve_opposite_resolution_is_refused` | 裁決／收尾原子；相反重送拒絕，未清理 UID 保留（提早釋放） | 共同／WP8 store |
| F-ISO5 | `m5_iso5_facts_loader_tracks_retry_attempts_without_changing_history`、`m5_iso5_agent_exited_retry_dispatches_same_stage_attempt_on_next_core_tick`、`m5_iso5_agent_exited_withdraw_closes_claim` | retry 事實與完整結果並存、同 stage 新 attempt；withdraw 結案（HistoryOnly 或永遠 blocked） | Linux／WP8 |
| F-ISO5 | `m5_iso4_unlaunched_cleanup_failure_holds_uid_records_doctor_and_retries`、`m5_iso12_other_suspension_absorbs_incident_until_next_tick` | 清理失敗保持 UID 並告警；其他 open cause 吸收事故、不重開 span（早釋放／雙 span） | Linux／WP8 |
| F-ISO5 | `m5_iso5_nonroot_core_reads_agent_exited_row_written_by_root_daemon` | 非 root Core 只讀 root daemon 證據仍可 harvest；顯式執行時缺 root／固定探針必 fail | root 容器／WP8（明示 ignore，由 WP18 顯式跑） |
| F-WSD1 | `m5_ws2b2_core_harvest_requests_fresh_digest_per_attempt` | 消費摘要後下一次請求序號遞增、等待時不重複（沿用舊成功摘要） | Linux／WP8 |
| F-EGR4 | `m5_egr4_legacy_sample_without_local_addr_is_kept_for_all_active_jobs`、`m5_egr4_sampler_persists_local_addr_for_all_protocols` | 舊樣本保守歸因、四協定 local_addr 寫讀保留（錯誤排除 job） | Linux／WP8 |
| F-EGR7 | `live_conntrack_destroy_after_job_terminal_does_not_become_container_egress`、`live_conntrack_destroy_after_proxy_close_does_not_become_proxy_bypass`、`live_conntrack_destroy_without_observed_new_is_retained` | 已見 NEW 的 DESTROY 不重算外連；未見 NEW 保留（假 Violation／漏證據） | Linux／WP8 |
| F-ISO5 | `m5_iso_baseline_free_worktree_uses_launch_commit_tree`、`m5_iso_baseline_free_worktree_residue_is_outside_launch_commit_tree`、`m5_iso_baseline_free_worktree_git_read_failure_is_probe_error` | 無 checkout baseline 時以 launch_commit tracked tree 第一段為預期名稱；樹外殘留仍計入；缺 commit 或 git 失敗拒絕探針且不寫列（略過殘留比對） | Linux／WP8 |
| F-ISO5 | `m5_iso4_unlaunched_cleanup_returns_holds_without_writing_doctor` | 未啟動清理失敗回傳 `UidLeaseHeld`，不改寫既有 `daemon-doctor.json`（清理路徑覆寫 doctor） | Linux／WP8 |
| F-ISO5 | `m5_iso12_frozen_before_agent_retry_recovers_after_sampler`、`m5_iso12_frozen_agent_exited_retry_recovers_after_sampler` | 凍結下 BeforeAgent／AgentExited 的 retry，經同形 harvest（`Failed(Sandbox)`、Applied）與後續 UID tick 後可 spawn；斷言含乾淨探針、收取前 UID 仍持有、resume 被拒（放寬斷言） | Linux／WP8 |
| F-ISO5 | `m5_iso12_store_resume_refuses_incident_without_mutation`、`m5_iso12_cli_resume_refuses_incident_before_report_or_gate_writes`、`m5_iso12_active_span_label_excludes_isolation_incident`、`m5_iso12_active_span_label_preserves_envelope_causes`、`m5_iso12_unresolved_incidents_open_and_close_only_their_suspension_span`、`m5_iso12_no_active_freeze_does_not_open_an_incident_span` | store／CLI resume 拒結束 isolation_incident 且不改狀態；包絡標籤排除該 cause、其他 cause 仍關閘；未裁決事故只開關自己的 span；無 active 凍結不開 span（結束其他 cause／雙 span／事故 span 維持關閘） | 共同與 Linux／WP8 |
| WP4 腳本（預期補正，不新編號） | `m5_ctl_egress_capture_forwards_without_credentials` | `thala-ctl m5 egress-capture status` 無憑證時退出 0 且 stdout 含 `session=`（舊 stub 退出 2 不再採用） | 共同／WP4 測試、WP8 整合補正 |

上述為程式中存在的具名案例清單，普通 cargo test 的綠燈不代替 root／RC 驗收。本節既有 r3 總數仍為歷史快照；新增列不改既有 owner 驗收編號。

### 12.3 出關條件 → fixture（全部列出；判定依 §1.2）

| X／斷言 | fixture |
|---|---|
| X1 | F-RC1～F-RC4、F-RPT14、F-C7R1～F-C7R7、F-QUE1～F-QUE5、F-P4-1～F-P4-4、F-INJ-01～F-INJ-11、F-MIG2～F-MIG5、F-SEC2 |
| X2 | F-FRZ1～F-FRZ7、F-LNE1～F-LNE8、F-ISS1～F-ISS6、F-CLK1～F-CLK8、F-INT1～F-INT5、F-INT9～F-INT17、F-CHD11、F-RPT1～F-RPT8、F-RPT11～F-RPT13、F-AUD8～F-AUD10、F-T0-1～F-T0-4、F-T2 |
| X3 | F-INT6～F-INT8、F-INT11～F-INT17、F-CHD13、F-CHD19、F-AUD1～F-AUD11、F-OPS1、F-WIT1～F-WIT8、F-MUT1～F-MUT10、F-WSD1、F-BYP1～F-BYP7、F-TGT1、F-TGT2、F-X3-1、F-X3-2、F-INJ-01～F-INJ-04、F-INJ-08、F-INJ-11 |
| X4 | F-LIM1～F-LIM7、F-RSV1～F-RSV5、F-PAR1～F-PAR10、F-ISO1～F-ISO11、F-EGR1～F-EGR14、F-CHD5～F-CHD7、F-BUD1～F-BUD10、F-JPX1～F-JPX7、F-ENV1～F-ENV8、F-WSD1 |
| X5 | F-CZ1～F-CZ6、F-GC1～F-GC4、F-BYP3、F-INJ-11、F-CHD10、F-CHD16、F-BUD8 |
| X6 | F-FRZ1～F-FRZ7、F-LNE1～F-LNE8、F-ISS1～F-ISS6、F-PRE1～F-PRE7、F-TGT1、F-TGT2、F-MIG6、F-MIG10、F-RPT4 |
| X7 | F-BM1～F-BM9、F-RPT1、F-RPT9、F-RPT11～F-RPT13、F-RQ6、F-RQ8、F-ENV4、F-JPV11 |
| X8 | F-SHD1～F-SHD8、F-JPV1～F-JPV15、F-JPX1～F-JPX7、F-EGR10～F-EGR14 |
| S3 斷言 | F-QUE1～F-QUE5、F-P4-1～F-P4-4 |
| S5 斷言 | F-C7R1～F-C7R7、F-INJ-09 |
| S6（tier） | F-TIER1～F-TIER10、F-PRE6 |
| S7 斷言 | F-RQ1～F-RQ8 |
| S8 斷言 | F-GHR1～F-GHR8、F-THR5、F-INT14、F-INT16 |
| S9 斷言 | F-WF1～F-WF9、F-CHD1～F-CHD44（r7c：F-CHD20～F-CHD44，m5-owner-64）、F-BUD1～F-BUD10、F-GC1 |
| owner 裁決（m5-owner-3／-3a／-4／-5／-69） | F-VTX1～F-VTX10、F-COP1～F-COP9、F-CDX1～F-CDX7、F-ISO6、F-ISO8～F-ISO10、F-EGR5、F-EGR6、F-EGR8、F-EGR9、F-THR1、F-THR3、F-THR4、F-CRD1、F-RPT15；（實作期修訂，m5-owner-69）：F-CDX4 移回 M5，F-CDX1～F-CDX7 全列；F-ISO8／F-EGR9 含驗收登記後的 codex，F-WVR1 不恢復 |
| r4 owner 裁決（m5-owner-8／-13／-14／-15／-16／-18） | F-INT7、F-INT11～F-INT13、F-CHD1～F-CHD12、F-JPV1～F-JPV11、F-EGR10～F-EGR13、F-SHD4、F-SHD5、F-SHD8、F-WF5、F-WF6、F-WF8、F-WF9、F-RQ8 |
| r5 owner 裁決（m5-owner-20～26） | m5-owner-20：F-CHD3、F-CHD4；m5-owner-21：F-INT12、F-INT14～F-INT16、F-GHR7；m5-owner-22：F-JPX1～F-JPX5、F-JPV13、F-EGR10～F-EGR13；m5-owner-23：F-BUD1～F-BUD9、F-CHD6、F-CHD7；m5-owner-24：F-JPV14、F-SHD7；m5-owner-25：F-INT11；m5-owner-26：F-CHD4、F-CHD17 |
| r5 審查 finding 27 的反例對照 | owner-8：300 秒邊界、事後編輯、一對多、301／410 → F-INT12、F-INT15、F-INT16；owner-13：結案時 job 仍在跑 → F-BUD6，父授權收緊 → F-CHD14，父無 claim budget、跨父同名、並行 tick → F-CHD18；owner-14：hostile provider → F-JPV5，缺欄設定與 URL 解析 → F-JPV13，含 `"`／`\` 的金鑰 → F-JPV3，panic 路徑 → F-JPV1 |
| r6 確認審查 N1～N9 → fixture | N1 → F-ISO11、F-JPX6；N2 → F-GHR8、F-INT12（`follow_up_fetch_kind`）、F-INT14、F-INT16、F-GHR7；N3 → F-PRE7；N4 → F-JPX1；N5 → F-EGR14、F-CHD19（歸屬拆分）；N6 → F-JPX2、F-JPX7；N7 → F-INT12（`follow_up_issue_markers`）；N8 → 無（文字更正）；N9 → F-BUD5、F-BUD10 |
| r7c owner 裁決（m5-owner-64） | (c′)：F-CHD20～F-CHD22、F-CHD26～F-CHD28、F-CHD34～F-CHD40、F-CHD44、F-WF5；(i)：F-CHD23、F-CHD24、F-CHD30～F-CHD33、F-CHD41、F-CHD42；(d7)：F-CHD29；`--spec-input` 根 claim：F-CHD43；機械補欄位：F-CHD12 |
| 前置與命名 | F-NAM1、F-SEC1、F-PRE1～F-PRE7 |

### 12.4 CI 與本機門檻

1. 每個工作包：該包 fixture 全綠＋`cargo fmt --check`、`cargo clippy --all-targets -- -D warnings`、`cargo test`、`cargo check --target x86_64-pc-windows-gnu`、Windows target clippy 全綠＋本機 preflight-ci 綠才合併。
2. 容器 fixture 由 `docker/tests/m5.sh`（新）統一入口，沿用 `wp14.sh` 的 F-編號調度；CI container job 跑 `m5_trial_driver.py --mode fault --fake`（F-INJ 容器列）、F-PAR2、F-PAR9、F-ISO1～F-ISO3、F-ISO10、F-EGR1、F-EGR4、F-AUD1、F-AUD5、F-AUD6、F-AUD11、F-C7R2、F-C7R3、F-C7R7、F-GHR1、F-CZ6、F-GC2、F-GC4、F-BM6、F-BM9、F-COP2、F-COP7、F-RC4（fake build）、F-SEC2；r4：F-INT12、F-JPV1、F-JPV3、F-JPV4。Linux root 列（F-CDX1、F-EGR8；r4：F-JPV2、F-EGR10～F-EGR12）掛 M4 既有 root 步驟。
3. 新增 lint：N3 shadow 掃描（F-SHD3）、forge 寫入掃描（F-GHR2）、0006 additive 掃描（F-MIG1）、R-21 秘密掃描（F-SEC1）、naming（F-NAM1）；r2：觸發器集合常數與 0006 一致（F-MUT2／F-MIG8 同測）；r3：`open_path_lint.rs` 擴充樣式與開檔點靜態掃描（F-MUT8）、0006 牆鐘與基線順序掃描（F-MIG1）；r4：provider 單一註冊點與端點掃描（F-JPV7）、JEV 金鑰值比對輸出掃描（F-JPV1、F-SEC1 擴充）。

---

## 13. 工作包

### 13.0 交付機制

沿用 m4 §13.0：每包在自己的 worktree（`$HOME/prj_pri/paulsha-thala-worktrees/<pkg>`）實作，合併到 `feature/m5-core` 後立即刪 worktree 與分支（§17F 自我約束）；並行 subagent 一律各自 worktree。實作者受沙箱限制（不能跑 docker、root、真憑證）；容器、Linux root 與 RC 實機 fixture 由編排者本機驗收。M5 feature 全部完成才 push 開 PR 回 main 跑 GitHub CI（owner 10-17 規則）；每次 push 前 preflight-ci；合併後核對 Linux＋Windows CI。r2：`feature/m5-core` 的基準依 Q-B1（阻擋開跑）；試跑用的 `m5-trial`／`m5-inject`／`m5-evidence` 由 RC 的 source commit 切出（§5.9），不是開發分支，工作包不得在其上開發或 commit。

### 13.1 規則

1. **契約三包先行且唯一**：新 pub 型別只由 WP1 交付；`0006_m5.sql` 只由 WP2 撰寫；store API（write／facts 新函式、`witness_bump`、clock 寫入點；r3：`install_mutation_attest`、沖銷與彙總 API）只由 WP3 交付。行為包需要新契約 → 停工回報（§4.0 第 7 點），由編排者開 WP1／WP2／WP3 追補輪。
2. **T1 前全部進 RC**（S-10）：§18.1 規定量測規則試跑中不得改，quality 與 shadow 晚上線會讓早期 cohort claim 缺 S7／X8 證據，所以 WP4～WP17 全部必須在 WP18 建 RC 前合併；開發優先序採 B（試跑資格鏈 WP4／WP5／WP6 與最高風險 WP7、WP8 優先）。
3. **檔案擁有權**：`core_loop.rs` 主體歸 WP7（其他包只在 WP0 預留的掛點函式內實作）；`next_step.rs` 資源段歸 WP7、選模段歸 WP12（WP7 先合併、WP12 rebase）；`harvest.rs` reviewer 分支歸 WP13、探針收取歸 WP8、限流事件歸 WP9（檔尾各自子模組）；`launch.rs` 的 `build_prompt` 歸 WP13、環境與 placeholder 歸 WP9、設定檔寫入歸 WP10、探針前置歸 WP8；`cli.rs` 只加分派行，`cli_m5/*.rs` 依子命令歸 WP4（trial）、WP5（intervene、ops）、WP6（report）、WP14（shadow）、WP17（exit_gate、`m5_root` 的 gc-readback）、WP8（`m5_root` 的 uid-probe）；`cred_grant.rs` 依序 WP9 → WP11；`agent.rs` 變體只由 WP1 改；出貨表各歸其 harness 包；`scripts/container/thala-ctl` 與 `exec.sh` 依序合併：WP5 擁有 ops hook（含 `THALA_OP_ID` 與簽收）；r2（finding 22）：`exec.sh` 白名單的 `m5 uid-probe` 項歸 **WP8**、`m5 gc-readback` 項歸 **WP17**，兩項互不依賴、各自加 `$# -eq 2`；`thala-ctl.d/egress-capture.sh` 歸 WP8；`connection.rs` 的 TEMP 稽核觸發器建立歸 WP3；r4：`next_step.rs` 子 claim 段（`producers_for_criterion` 子 claim 分支、`NextAction`／`Producer`／`BlockedReason` 變體、producer→action 轉換）歸 WP16，依序 WP7 → WP12 → WP16；`core_loop.rs` 的 `CreateChildClaim` 分派掛點由 WP7 預留、WP16 實作；`judgment_provider/`、`docker/uids.env` 的 judgment UID、`sync-creds --harness jev` 歸 WP14；`child_claim.rs` 與 `judgment_provider.rs` 的型別與純函式只由 WP1 交付；r5：`budget.rs` 的 hold 類（§13.5 第 19 列）只由 WP1 改；`github.rs` 的 issue 分支歸 WP15；`facts.rs:1084 load_ledger` 與 `write.rs:7429 insert_ledger_entry_tx` 歸 WP3；`thala-judgment-proxy` binary、`docker/uids.env` 的 judgment-proxy UID 歸 WP14；`core_loop.rs` 的 hold 檢查點掛點由 WP7 預留、WP16 實作；r6：`docker/Dockerfile` 的 bin 清單依序 WP8（`thala-isolation-probe`）→ WP14（`thala-judgment-proxy`）（§13.5 第 16 列）；`github.rs` 的 issue 分支、`ForgeFetchRecord.issue` 欄與既有字面量機械補欄歸 WP15，store 入口 `record_forge_issue_response` 歸 WP3（規則 1）。
   WP5 實作期例外：以 WP3／WP7 追補授權修改 store witness 沖銷／confirm 與鍵推導、Core 每 tick 單行掃描掛點、host stdin 轉接及 Doctor／能力握手分派；詳 §13.4 與 §13.5 第 11、13、15、25～27 列，不接管其他包主體（實作期修訂，見 §4.15a WP5）。
   WP11 實作期例外：`next_step.rs` 三處 OwnerDisabled 過濾與 `agent.rs::harness_owner_disabled`／launch recheck、`harvest.rs` 的 copilot Timeout＋429 冷卻、Core 接線測試、SP3 文件與映像／CI 接線依 §13.5 第 14、16、21～24 列追認；不接管 WP7／WP12 主體或 WP1 的型別宣告（實作期修訂，見 §4.15a WP11）。
   WP12 實作期例外：Core 啟動載入與每 tick tier facts、daemon doctor、`cli.rs::status_budget_lines` 一處 extend、`projection.rs::DoctorKind::TierUnresolved` 與容器預設 tier 表依 §13.5 第 2、13、14、16、28 列追認；不改 WP7 上限／佇列邏輯（實作期修訂，見 §4.15a WP12）。
   WP16 實作期例外（m5-owner-64）：`child_claim.rs` 的 `child_output_ready`／`child_output_integrated`（WP1 性質），以及 store 的 facts loader、cleanup refs、`child_output` 邊、Done 級聯掛點 `cascade_parent_done_tx` 與 (d7) 寫入守衛（WP3 性質），由 WP16 以編排者的 WP1／WP3 追補身分實作；`launch.rs` 的子產出 materialize 只在 `checkout_for_job` 旁與 `build_prompt` 檔尾追加，不接管 WP13 的 prompt 主體；`core_loop.rs` 只做 §13.5 第 13 列的 WP16 追加，不接管 WP7 主體；依 §13.5 第 3、13、29～38 列（實作期修訂，見 §4.15a WP16）。
4. **spike**（不合併，只產出 `docs/m5-spikes.md` 的結論；S-50）：SP1 codex 0.162.1 設定鍵與 `env_pointer`（只用不送 prompt 的命令）；SP2 pi 1.3.0 Vertex provider 值、模型 id、金鑰變數、認證形式（離線讀套件）；SP3 copilot 非互動旗標、免費 discovery 命令、停用訊息原文、prompt 傳遞方式、鎖版 **1.0.92**（m5-owner-35；只用 `--version`／`--help`；實作期修訂，見 §4.15a WP11）；SP4 GitHub 真唯讀 token 下 304 是否計 rate limit、secondary limit 等待建議（D-23，小量）；r2：SP1 結論表加「覆寫是否可被 agent 繞過」欄（finding 24）；**SP5**（r2，finding 12）：host 端外連紀錄的方法——WSL2 核心的 `nf_conntrack` 可用性、`conntrack -E` 對 docker bridge 流量的可見性、以 `tcpdump` 擷取 TLS ClientHello SNI 與 DNS 查詢名的過濾式、QUIC 的可觀測範圍、需要的 host 權限；只在 host 觀察、不改容器參數；**SP6**（r4，m5-owner-14；WP14 首步）：RC image 執行期是否含 curl（`docker/Dockerfile:77` 的 apt 清單所在 stage 需確認；缺則 WP14 加入執行期 stage）、版本是否支援 `-K -`（stdin 設定含 header）、`--proto =https`、`--max-redirs 0`、`-w '%{local_ip}:%{local_port} %{remote_ip}:%{remote_port} %{http_code}'`；JEV System One 的 request／response schema（`scripts/jev-complexity.py:23`～`:24`、`:67`～`:73` 的用法與 TypeSafe 文件）、usage 欄位形狀、四個 shadow 決策點對應的題型與 `question_revision`；一次 owner 核可費用上限後的最小真呼叫（不含 repo 內容）確認回覆形狀與 usage；結論寫 `docs/m5-spikes.md`，成為 F-JPV5、F-JPV11 的預期值，確認前 WP14 不得合併呼叫真端點的行為；r5（m5-owner-22）：另確認 image 內 curl 支援 `-q`、`--proxy http://…`＋`--proxytunnel`、`--proto-redir`、`-w %{http_connect}`，以及是否支援「HTTP 代理經 Unix socket」（支援則 WP14 可改用 Unix socket＋`SO_PEERCRED`，§10.6 第 2 點，記 §14.6 偏差）；`JEV_ENDPOINT_PATHS` 的最終集合。
5. **每包驗收**：該包 fixture＋§12.4 的五個 gate＋preflight-ci 全綠；標〔容器〕〔root〕者附編排者本機實跑紀錄；標〔實機〕者附真資源紀錄（不含憑證與帳號識別）；changelog 只由 WP19 更新 `changelog.d/m5-core.md`。
6. **複雜度標記**：〔跨〕〔I/O〕〔容器〕〔root〕〔實機〕〔營運〕；兩個以上標記者從第 1 輪起加對抗審查（審查者依 Q-B13；owner 10-16 起對抗者為 gpt-6.1-sol，Copilot 暫停期間不用；額度不足改 Claude Opus 或 gemini-4-argon，付費上限由 owner 設；一題最多 8 輪）。
7. **磁碟**：D 槽可用 <100 GiB 即停止並 handoff；映像與共用 build cache 不自行 prune。

### 13.2 工作包表

| # | 名稱 | 範圍與交付（擁有的檔案） | 依賴 | 群組 | 複雜度 | 對應 | 真實資源 | owner 裁決前置 |
|---|---|---|---|---|---|---|---|---|
| WP-F | `m5-flaky-carryover` | D-44 六項、D-46 兩處牆鐘門檻（`thala-daemon/tests/regression.rs:1053`、`:1081`）依 m4-flaky-carryover-rulings 處理 | Q-C9 | G0 | 中 | 前置 | 無 | Q-C9 |
| WP0 | `m5-skeleton` | `docs/m5-spec.md` 定稿；r2：§13.4 掛點加 TEMP 稽核觸發器、worktree 摘要、探針 pipe、op_id 傳遞；naming lint 加 m5-spec（`naming_lint.rs:19`～`:25`、`:488`；`naming.rs:523`）與 `EXACT_WHITELIST` 重生（F-NAM1）；凍結樣板 `docs/m5-measurement-freeze.md`；`docs/m5-spikes.md` 骨架；空模組 `thala-domain/src/{measurement,intervention,trial,capability,child_claim,judgment_provider}.rs`、`thala-daemon/src/{cli_m5/,trial_sampler.rs,shadow.rs,judgment_provider/,agents/copilot.rs,bin/thala-isolation-probe.rs,bin/thala-judgment-proxy.rs}`（r6，N1：兩支 bin 皆為只印用法即以退出碼 2 結束的 `main`，不帶 test-support 條件，確保 `cargo build --bin` 從 WP0 起可解析；Dockerfile 由 WP8、WP14 各自加入）；§13.4 掛點（r4 加 `CreateChildClaim` 分派、子 claim 推導段、shadow worker 啟停）；`thala-ctl.d/` 與 `docker/tests/m5_*.py` 骨架；啟動 SP1～SP3、SP5、SP6 | WP-F | G0 | 低〔跨〕 | X6 | 無 | Q-B1、Q-B14；r4：B 組其餘與 Q-D1、Q-D2、Q-E2、Q-E3、Q-E8、Q-E9 已裁決（m5-owner-6～19） |
| WP1 | `m5-domain-types` | §4 新 pub 型別 117 個中的 116 個（WP6 回寫將已合併的 `SupersededCohortView` 補列；r6 更正 r4 殘留的「103 個」：thala-domain 115＋thala-daemon 的 `HarnessConfigFileRecord`；`JudgmentProviderPort` 由 WP14 交付；§4.16）與純函式（r2 +14 型別、+8 函式；r3 +3 型別、+2 函式；r4 +11 型別（`JudgmentProviderPort` 歸 WP14）、+10 函式、−1 函式；`Authorization`、`ClaimFacts` 的 r4 欄位與 `NextAction`／`BlockedReason`／`Producer` 變體骨架）；`HarnessKind::Copilot` 的 match 骨架（拒絕分支）；`DoctorKind` 13 變體；`Authorization`、`ResourceFacts`、`FallbackTrace`、`ApiProfileRecord` additive；F-FRZ2、F-FRZ7（domain 部分）、F-LNE1、F-LNE6、F-LNE7、F-CLK2～F-CLK4、F-CLK6～F-CLK8、F-INT10、F-INT11、F-RPT2、F-RPT5、F-RPT11、F-BM3、F-ENV1、F-ENV8、F-THR3、F-LIM1、F-LIM4～F-LIM7、F-PAR5、F-PAR10、F-TIER1、F-TIER3、F-RQ2；r4：F-CHD3～F-CHD6、F-CHD9、F-CHD11（domain 部分）、F-JPV5（純函式部分）；r5：**`budget.rs` hold 類 reservation（§4.3b，§13.5 第 19 列）**、`HoldSettlementOutcome`／`HoldSettlementRefusalReason`、`FollowUpFetchKind`／`FollowUpIssueCheckRecord`、`JudgmentEndpointRefusalReason`／`JudgmentCallDeferralReason`／`JudgmentOutboundRecord`／`JudgmentModelRef`／`JudgmentPayloadRefusalReason`／`JudgmentProxyRefusalReason`／`JudgmentProxyEventRecord` 與純函式；F-BUD1～F-BUD5、F-INT12、F-INT17、F-CHD14（純函式部分）、F-JPV13、F-JPV14（純函式部分）；r6：`ForgeIssueRecord`、`follow_up_issue_markers`、`follow_up_fetch_kind`、`FollowUpFetchKind` 收斂為 4 變體、`HoldSettlementRefusalReason` 拆 `HoldMissing`／`HoldAlreadySettled`、`JudgmentCallDeferralReason::ProxyUnavailable`、`ReadinessCheckKind::FollowUpPolicy`；F-BUD10 | WP0 | G1 | 中〔跨〕 | 全部 | 無 | 已裁決（m5-owner-6、7、8、11、13、15、16、17） |
| WP2 | `m5-store-schema-0006` | `0006_m5.sql`（r3：27 表、146 觸發器，含 84 個 INSERT／UPDATE／DELETE 稽核、沖銷與彙總守衛、target 白名單觸發器；基線排在稽核觸發器之前；無 SQL 牆鐘；r4：29 表、154 觸發器，+`child_claim_spawns`、`judgment_provider_calls`、shadow 兩表改名、`intervention_follow_ups` 改欄）；§4.13 同步清單（含 test-support fixture 6→7、N-5 全部依賴點、`MUTATION_AUDIT_TRIGGERS`）；F-FRZ3、F-LNE3、F-INT2、F-INT5、F-INT10、F-WIT5、F-WF2～F-WF4、F-MIG1～F-MIG9、F-TGT1、F-TGT2、F-ISS6、F-LNE8、F-MUT1（SQL 部分）、F-MUT2、F-MUT4、F-MUT5、F-MUT7、F-MUT9、F-MUT10（SQL 部分）、F-WIT8（基線部分）；r4：F-INT13、F-CHD2、F-SHD5（SQL 部分）；r5：32 表、165 觸發器（+`budget_holds`、`follow_up_issue_checks`、`judgment_proxy_events`，`budget_ledger_child_hold_sealed` 掛既有表）、F-BUD7、F-MIG10 | WP0 | G1 | 中〔I/O〕 | X1、X3、X6 | 無 | 已裁決（m5-owner-7、12、19） |
| WP3 | `m5-store-api` | 新表 write／facts；`witness_bump` 接入所有 append-only INSERT 路徑；提交交易寫 placement（lane、spec input）、`claim_clock`（最後）；r4：`spawn_child_claim`（§11.2 第 4 點）、父 reject 級聯（r6 更正：子 claim 結案交易**不**轉換預留，r5 起改由 Core 檢查點結算 hold，§4.3b）、`child_spawns` facts 載入、shadow worker 專用 store API（§4.13 同步清單 10）、follow-up issue 登記；`job_result_clock`、`decision_clock`（含 `THALA_OP_ID`）寫入點；r3：`install_mutation_attest` 單一 helper（`connection.rs` 四個可寫開檔點＋`migrate.rs` seed 前掛點；84 個 TEMP 觸發器；`open_for_restore` 排除）、`open_path_lint.rs` 擴充、`mutation_audit` 彙總讀取（含沖銷扣除）、`mutation_audit_retractions` 與 `mutation_audit_rollups` store API、`witness_bump` 每交易合併、`ops_chain_receipts`、`intervention_retractions`、`worktree_digests` store API；cohort／work item（含 first／reopen／歸屬）／outcome／clock（raw／adjusted）／預留對帳／並行時段（含空檔容忍）／queue／model evidence／shadow 稽核查詢；F-FRZ6、F-LNE2、F-LNE6、F-CLK1、F-INT3、F-WIT1、F-RPT8、F-RSV4、F-PAR5、F-PAR10、F-QUE4、F-TIER7、F-SHD6、F-RQ6、F-WF1、F-WF3、F-TGT1、F-TGT2、F-AUD4（op_id 部分）、F-MUT1、F-MUT2、F-MUT5、F-MUT6（store 部分）、F-MUT8、F-MUT9；r4：F-CHD1、F-CHD3、F-CHD6、F-CHD7（store 部分）、F-JPV10、F-RQ8；r5：`load_ledger` UNION `budget_holds`、`insert_ledger_entry_tx` 分流、`settle_child_hold`、spawn CAS、授權變更同步收窄子 claim、approve 補 allowance、級聯 Core reject decision、`follow_up_issue_checks`／`judgment_proxy_events` store API；r6（N2）：`record_forge_issue_response`（§11.1 第 5 點 (e)：查 request、確認登記、寫 check 列、視窗計數、served 規則同一交易）；F-CHD14～F-CHD17（store 部分）、F-BUD9（F-CHD8、F-CHD10 的 Core 部分移 WP16，finding 11） | WP1、WP2 | G2 | 中～高〔跨〕〔I/O〕 | X2～X8 | 無 | Q-A2；已裁決 m5-owner-8、13、14 |
| WP4 | `m5-trial-gate`〔營運〕 | `cli_m5/trial.rs`：preflight（r2：16 項；r4：17 項；r6：18 項，加 Q-F4 口徑與 `issues:read`）、freeze install（r2：分支／base／tier／映射表檢查；r6：(m) Q-F4 三欄檢查）／status／supersede、lane（簽註）、issue skip（三參數）／add-rc-defect、envelope（試跑自身用量＋帳號訊號、cause）、suspend／resume、throttle status、parallel-window certify、reservation audit；`thala-ctl.d/m5.sh`（preflight、watch）；envelope 觀測與暫停；F-FRZ1、F-FRZ2、F-FRZ7、F-LNE4、F-LNE8、F-ISS1、F-ISS2、F-ISS4～F-ISS6、F-PRE1～F-PRE7、F-ENV2～F-ENV7、F-CLK8（簽註部分） | WP3 | G3 | 高〔營運〕〔I/O〕 | X6、RK-1、RK-3、RK-5、RK-15、RK-16 | 無 | Q-A12 剩餘、Q-D10、Q-D13、Q-E1、Q-E10、Q-F4（數值；檢查邏輯不需等裁決）；已裁決 Q-A1、Q-D7（m5-owner-6） |
| WP5 | `m5-interventions-audit`〔營運〕 | `cli_m5/intervene.rs`（r2：映射表候選、簽註、retract）；`thala-ctl.d/ops-log.sh` 與 `thala-ctl:38 main()` hook（r2：固定 `declared_purpose`、`THALA_OP_ID`、`thala ops receipt` 簽收與補簽）；ops 稽核比對（含 op_id→decision kind、簽收比對）；witness 檢查（同一 read transaction、觸發器集合比對；r3：`rowid_gap`）、mutation audit 判定（r3：扣除沖銷差額）、自動 BreakGlass（r3：`detection_key` 去重）、confirm-witness、retract（r3：同交易寫兩張沖銷表）、`doctor compact-audit`（r3）；r4：`intervene follow-up --issue`；F-INT1、F-INT4、F-INT7、F-INT9、F-AUD1～F-AUD5、F-AUD7、F-AUD8、F-AUD10、F-OPS1、F-WIT2～F-WIT4、F-WIT6～F-WIT8、F-MUT1、F-MUT3、F-MUT4、F-MUT6、F-MUT7、F-MUT9、F-P4-3；r6（N5）：F-CHD19（自 F-CHD13 拆出的變更稽核部分） | WP3 | G3 | 高〔營運〕〔I/O〕 | X2、X3、RK-2、RK-16 | 無 | 已裁決（m5-owner-7、8、9、10） |
| WP6 | `m5-report-benchmark`〔營運〕 | `cli_m5/report.rs`（`--cohort`／`--finalize`／`--bypass-audit`／`--control-group`／`--signoffs`／`--host-egress`）；定稿鎖（r2：(a)～(u)）；簽註驗證；build 分組；價格表與對照組 schema 與驗證；`thala-ctl m5 pair-run`（r2：事件檔解析、整合 gate、scratch merge、分層）；F-FRZ4、F-FRZ5、F-LNE5、F-LNE7、F-ISS3、F-INT6、F-INT8、F-INT11、F-AUD9、F-WIT7、F-RPT1、F-RPT3、F-RPT4、F-RPT6～F-RPT10、F-RPT12～F-RPT15、F-MUT6（定稿部分）、F-BM1、F-BM2、F-BM4～F-BM6、F-BM8、F-BM9、F-BYP1～F-BYP4、F-BYP6、F-BYP7、F-X3-1、F-X3-2、F-ENV4、F-MIG6、F-SEC1；r4：未歸屬 break-glass 區（r5：+`unattributed_non_direct`）、子 claim 併入根 item（F-CHD11）、judgment provider 成本欄（F-JPV11 報表部分）、定稿 blocker (v)；r5：follow-up 讀回改讀 `follow_up_issue_checks`（report 只寫 `forge_refresh_requests`、不持有 token）、事件制 readiness、定稿快照（F-INT8、F-INT12、F-INT15、F-INT17；r6（N5）：F-INT14、F-INT16 改歸 WP15 單一 owner，WP15 依賴 WP6）。實作期狀態：host pair-run 正式分派仍 stub／退出 2、F-BM6 只驗 helper 純函式；owner 手動樣本→report→manifest 為現行可核對路徑，正式 pair-run 依 WP4-04 留 M6（§4.15a WP6 第 21 條） | WP3、WP5（ops／介入匯入介面） | G3 | 高〔營運〕〔I/O〕 | X2、X3、X7 | 無 | Q-A5～Q-A8、Q-A13、Q-B9、Q-F3；已裁決 m5-owner-5、8 |
| WP7 | `m5-concurrency-queue` | 上限三處判定改用 `effective_concurrency_limit`（含 per_provider、`running_jobs_per_provider`；r2：取所有 active claim 授權最小值，F-LIM7）；approval wait 掛點；status 並行度；並行時段認證；預留對帳接線；非 head 重建、P4、C7-A daemon 級測試；**擁有 `core_loop.rs` 主體**（r4：預留 `CreateChildClaim` 分派掛點與 shadow worker 啟動行）；F-CLK5、F-LIM2、F-LIM3、F-LIM6、F-RSV1～F-RSV3、F-PAR1、F-PAR3、F-PAR4、F-PAR6、F-PAR8、F-QUE1～F-QUE3、F-P4-1、F-P4-2、F-C7R1、F-LIM7；r4 的 F-CHD8、F-CHD10、F-CHD12 依 r5 finding 11 移歸 WP16（WP7 只預留 `CreateChildClaim` 分派與 hold 檢查點的空掛點）；r5：預留 hold 檢查點掛點（§13.4） | WP3 | G3 | **高**〔跨〕〔I/O〕 | S2～S5、X4 | 無 | Q-A9、Q-A10；已裁決 m5-owner-11、18 |
| WP8 | `m5-isolation-egress`〔容器〕 | `thala-isolation-probe` binary；r2：daemon 以 pipe 收結果、agent 前後兩次與 `Diverged` 判定；launch 前置接線與 root 視角清單；`worktree_digests` 三個檢查點；`trial_sampler.rs` egress 取樣（含 UDP、TIME_WAIT）與白名單解析；SP5 與 `thala-ctl.d/egress-capture.sh`（host 端紀錄）與 `egress_verdict`；r4：`container_egress_verdict`、judgment UID（23013）的取樣歸因、以 `judgment_provider_calls` 排除 daemon 事件；fake harness `probe_peers` 模式；**擁有 `exec.sh` 的 `m5 uid-probe` 白名單項**（r2，finding 22）；F-PAR2、F-PAR9、F-ISO1～F-ISO5、F-ISO7、F-ISO9、F-ISO10、F-EGR1～F-EGR4、F-EGR7、F-EGR8、F-WSD1、F-AUD11（uid-probe 部分）；r4：F-EGR10～F-EGR12；r5：取樣器以 uid 23013／23014 區分繞過與經代理、`container_egress_verdict` 改收代理事件；r6（N5）：F-JPX3 改歸 WP14，WP8 只交付取樣器單元部分 F-EGR14；r6（N1）：`docker/Dockerfile` 加入 `thala-isolation-probe`（builder／test-builder `--bin`、prod／ci-release／ci-test COPY；§13.5 第 16 列）、F-ISO11 | WP3、SP5 | G3 | 高〔跨〕〔容器〕〔root〕 | X3、X4、RK-6、RK-7 | host sudo（SP5、F-EGR8 的 CI root 步驟） | 已裁決 m5-owner-4、14；Q-E6 |
| WP9 | `m5-pi-vertex-throttle` | SP2 結論；`GoogleVertex` 行為面；`{provider}`；pi wrapper 分支；per-profile 授予與 discovery；兩 profile 預設設定；`sync-creds --harness pi-vertex`（r2：服務帳號形狀檢查）；429 事件、冷卻、暫停觸發（cause＝provider_throttle）；F-VTX1～F-VTX7、F-VTX9、F-VTX10、F-THR1、F-THR3、F-THR4 | WP1、WP3、SP2 | G3 | 中～高〔I/O〕〔容器〕 | m5-owner-3、RK-4 | 無（實機在 WP18） | 已裁決 m5-owner-3；Q-D6、Q-E7 |
| WP10 | `m5-codex-hardening` | SP1 結論（含可繞過欄）；`HarnessConfigFileRecord` root 擁有寫入；codex 範本與 `env_pointer`；F-CDX1～F-CDX3、F-CDX5～F-CDX7；（實作期修訂，m5-owner-69）：2026-11-05 15:15 編排者裁決，規格先行、三項由 WP10 交付：(a) WP10-5 在容器設定產生路徑落實 codex 出貨預設 `dispatch_enabled=false`；(b) 追加 `cli_m5/trial_preflight.rs::route_roster` 與對應 preflight 檢查，只有驗收登記後的 Full 納入 codex；(c) 追加 `docker/generate-default-config.py` tier 表 `codex:gpt-6-luna`＝Tier1（m5-owner-71，取代暫定的 Tier2），不加 sol／astra，ReviewerAboveBuilder 不變。啟用路徑：WP18 以 RC 實跑 F-CDX4、codex 並行 UID 重驗與含 codex 的 F-EGR9，全過並經編排者登記後，才透過 WP10 交付的容器設定路徑翻 `dispatch_enabled=true` 並於 T1 凍結 Full；未過維持 false、回原路由並回報 owner。沿既有設定與登記，不新增型別／DDL／CLI（§4.15a） | WP1、WP8（取樣器介面）、SP1；啟用須 WP18 驗收登記 | G3 | 中〔容器〕〔root〕 | m5-owner-4／69 | 無（實機由 WP18） | 已裁決 m5-owner-4／69；Q-D14 |
| WP11 | `m5-copilot-harness` | SP3 結論；`harness/copilot.json`、`agents/copilot.rs`、映像鎖版、`copilot-wrapper.sh`、fake copilot 模式、全部 `HarnessKind` match（13 檔）、`sync-creds --harness copilot`（~~r2：fine-grained PAT 形狀檢查~~ r7b：m5-owner-34 只驗存在）；F-COP1～F-COP7、F-COP9（r7b：F-COP3／F-COP9 期望改寫）；1.0.92 主套件＋linux-x64 直接依賴鎖版、stdin prompt／root fixture、OwnerDisabled 選模與 launch recheck、copilot Timeout＋429 冷卻、回答 identity 與損壞 JSON fail-closed；既有檔例外限 §13.5 第 14、16、21～24 列（實作期修訂，見 §4.15a WP11） | WP1、WP9（`cred_grant.rs` 依序）、SP3 | G3 | 中〔I/O〕〔容器〕 | m5-owner-3、3a | 無（實機在 WP18） | 已裁決 m5-owner-3／3a；Q-D6、Q-E7 |
| WP12 | `m5-tier-selection` | tier 表載入與 `capability_tier_sets`；`next_step.rs` 選模段 tier 過濾與 builder 降級；trace；r2：`tier_coverage_gaps` 與路由角色表、copilot 單點故障處置；F-TIER1～F-TIER6、F-TIER8、F-TIER10、F-PRE6（規則部分；WP12-11 不含在本次合併，待 WP4 合併後另包交付，實作期修訂，見 §4.15a WP12） | WP3、WP7（`next_step.rs` 依序） | G3 | 高〔跨〕 | S6 | 無 | Q-D3 已裁決 m5-owner-63（T1 前批次簽核）；已裁決 m5-owner-15、18（實作期修訂，見 §4.15a WP12） |
| WP13 | `m5-review-quality` | `build_prompt` quality 段；harvest 解析與寫入；F-RQ1、F-RQ3～F-RQ5、F-RQ8（harvest 部分） | WP3 | G3 | 中〔跨〕 | S7 | 無 | 已裁決 m5-owner-15 |
| WP14 | `m5-judgment-provider-shadow`（r4 改名，原 `m5-jev-shadow`） | `shadow.rs` 四個記錄點（掛點由 WP7 預留）；r4（m5-owner-14、-16）：`judgment_provider/mod.rs`（`JudgmentProviderPort`、`ProviderTable`、`build_provider_table` 單一註冊點）、`jev.rs`（curl＠judgment UID、金鑰經 stdin、`-w` 位址、逾時與程序組終止、回覆正規化）、`worker.rs`（shadow worker 執行緒、輪詢、重試、`Expired` 收尾、上限判定）；`FakeJudgmentPort`（test-support）與 fake 端點；金鑰物化（root 0400）與 `cred_grant` 拒絕 `jev/`；`sync-creds --harness jev`（形狀檢查）；`docker/uids.env`／`docker/create-accounts.py` 的 judgment UID；預設設定的 `judgment_providers`／`shadow_routes`；`cli_m5/shadow.rs`（export、audit；import 移除）；lint；SP6；F-SHD1～F-SHD7、F-JPV1～F-JPV11、F-EGR10、F-EGR12（provider 端）；r5（m5-owner-22、-24；finding 15～25）：`thala-judgment-proxy` binary 與 daemon 監管、`docker/uids.env` 的 judgment-proxy UID（23014）、curl argv 寫死 `-q --proxy`、`strict_endpoint_check` 接線、`JudgmentApiKey` 與 RLIMIT_CORE／PR_SET_DUMPABLE、`outbound_payload_for`＋`outbound_secret_scan`、worker 的 catch_unwind／看門狗／紀錄覆核／成本重算、由 store facts 推導並冪等寫入（Core→worker 佇列已由 2026-10-27 裁決 2 取消）、延後原因不寫列、逐列設定解析；F-JPV12～F-JPV15、F-JPX1～F-JPX5；r6（N1、N4、N6）：`docker/Dockerfile` 加入 `thala-judgment-proxy`（接在 WP8 的同處之後；§13.5 第 16 列）、代理只連已驗證 sockaddr 與逐類位址拒絕、listener 自檢與 curl 前檢查（`ProxyUnavailable`）、`PeerUnresolved` 重讀與 `proxy_refused` 計入；F-JPX6、F-JPX7；F-JPX3（整條，自 WP8 移入） | WP3、WP7（派工掛點）、WP8（外連歸因介面、Dockerfile 依序）、SP6 | G3 | 高〔I/O〕〔容器〕〔root〕 | S6、X8 | JEV 金鑰（SP6 最小真呼叫與 T0；需 owner 核可費用上限） | 已裁決 m5-owner-14、16；Q-F2 |
| WP15 | `m5-github-real` | SP4；forge 寫入 lint；token 交付 runbook；真 token 驗收腳本；secondary limit 記錄；回寫 D-23；F-GHR1～F-GHR6、F-THR5；r5（finding 3）：**`github.rs`** 的 `issue:<repo>#<n>` key、`parse_issue_body`、issue 回應寫 `follow_up_issue_checks`（§11.1 第 5 點、§13.5 第 20 列）；F-GHR7；r6（N2）：`parse_gh_response` 的 issue 分支（410 → `NotFound` 只對 issue key）、`ForgeFetchRecord.issue` 欄與 17 處既有字面量機械補 `issue: None`、`service_request_inner` 開頭轉 `service_issue_request`（無條件請求、呼叫 WP3 的 `record_forge_issue_response`）；F-GHR8；r6（N5）：F-INT14、F-INT16 整條（端到端，單一 owner） | WP0、SP4；r5：WP3（`follow_up_issue_checks` store API）；r6：WP6（report 端，F-INT14、F-INT16 的前置） | G3 | 低〔實機〕 | S8 | **唯讀 GitHub token** | 已裁決 m5-owner-2；Q-A17 剩餘 |
| WP16 | `m5-workflow-samples-children`（r4 擴充） | r4（m5-owner-13、-16）：`next_step.rs` 子 claim 段（§13.5 第 3～6 列；WP1 純函式的接線）、`core_loop.rs` 的 `CreateChildClaim` 分派實作（WP7 預留）；spec input 提交路徑（`--spec-input`）；multi-producer（Core 自動建立子 claim）、generate/select、pairwise 三個 daemon 端到端；Blob 路徑（必要時降級並記偏差）；非 SatisfyUntilDone 子 claim 結案不需 Merge 的確認（§11.2 第 8 點）；F-WF5、F-WF6、F-WF9、F-CHD4、F-CHD9、F-GC1；r5（finding 11）：F-CHD8、F-CHD10、F-CHD12（整條）、F-CHD13（r6：只剩推導部分，變更稽核部分拆為 F-CHD19 歸 WP5）、F-CHD17（Core 部分）、F-CHD18；r5（m5-owner-23）：`core_loop.rs` 的 hold 檢查點實作（WP7 預留）、F-BUD6、F-BUD8；r7c（m5-owner-64；實作期修訂，見 §4.15a WP16）：子 claim 結案 (c′)（等待分支、父 merge 前守衛、父 done 分區級聯）、integrator 多子輸入 (i)、(d7) 子授權寫入守衛、integrator 子產出 materialize、`--spec-input` 根 claim 規則（§11.2 第 3、5a、6、8～10 點；§13.5 第 3、13、29～38 列）；F-CHD20～F-CHD44、F-WF5 改寫 | WP3、WP7、WP12（`next_step.rs` 依序） | G3 | 高〔跨〕 | S9 | 無 | 已裁決 m5-owner-13、16、18、64；Q-F1 |
| WP17 | `m5-fault-gate`〔容器〕〔營運〕 | `docker/tests/m5_trial_driver.py`（三模式）、`m5.sh`（r2：`--rc-subset`）；`thala-ctl advance-target`（r2：只接受 `inject_branch`）；**`exec.sh` 白名單只擁有 `m5 gc-readback` 項**（r2，finding 22）與容器內 `thala m5 gc-readback` 子命令的前置檢查；`cli_m5/exit_gate.rs`（`doctor --exit-gate`）；ref 分類表；`m5_gc_readback.py`；F-AUD6、F-AUD11（gc-readback 部分）、F-C7R2、F-C7R3、F-C7R7、F-INJ-01～F-INJ-13（容器列）、F-CZ1～F-CZ4、F-CZ6、F-GC2、F-GC4、F-RC4（容器部分） | WP5、WP7（WP8 已不在依賴，r2） | G3 | 高〔容器〕〔營運〕 | S5、S11、S12、X1、X3、X5 | 容器 | Q-A11、Q-A18、Q-B11、Q-D12、Q-E8、Q-E10 |
| WP18 | `m5-rc-preflight`〔容器〕〔實機〕 | 以 M5 程式建 RC image；F-RC1～F-RC3、F-RC4（實機部分）、F-SEC2、F-CRD1；F-VTX8、F-COP8（owner 啟用後）；**F-CDX4、F-ISO8、F-EGR9（實作期修訂，m5-owner-69）：WP18 以 RC 實跑真 codex 最小 job、真 codex 2 路＋其他 harness 1 路並行 UID 重驗及含 codex 組合的外連驗收，三項全過並經編排者登記後，WP10 的容器設定路徑才翻 dispatch_enabled=true，T1 凍結 Full 才納入 codex；未過維持停派、退回原路由並回報 owner；正式逐組合證據取自 T2**；~~codex 驗收移 M6~~ 已取代；disk-guard 排程（D-04）；r2：從 RC source commit 切三分支、host 外連紀錄試運轉（SP5 結論）；凍結檔草稿（含 base commit、分支、命令映射表、tier 表 digest、扣除上限）、價格表（r4：含 jev 單價）、issues（含 base 重現）、tier 表、包絡數值、r4：授權範本的 `child_claim_allowance` 與 JEV 費用上限交 owner；r4：F-JPV4（RC image 掃描）、J13 第 17 項的最小真呼叫與外連預驗 | WP4～WP17 | G4 | 高 | X1 | **真實憑證、額度、Vertex 配額、copilot 啟用、host sudo、r4：JEV 金鑰與費用上限**（r3：codex 額度不再是 M5 需求） | Q-A12 剩餘、Q-D3、Q-D6、Q-D13、Q-E1、Q-E6、Q-E7、Q-F1、Q-F2 |
| T0 | 彩排 | F-T0-1～F-T0-4（拋棄式 volume、fake 全流程） | WP17（fake 部分）、WP18 | G5 | 中〔營運〕 | RK-1～RK-3 | 無 | Q-D11 |
| T1 | 凍結與開跑 | 三分支與分支保護（簽註）；host 外連紀錄開始；J13 全 PASS（r4：17 項；r6：18 項）；owner 簽署；`freeze install`（r6：含 (m) Q-F4 檢查）；記 RC build-id 與 base commit；開 intake | T0、≥12 issue（在 base 可重現）、WP18 實機前置（F-COP8 或豁免、F-VTX8、F-CRD1） | G5 | — | X6 | owner | **A 組剩餘**（Q-A3、Q-A4 已裁決）、Q-B1、Q-D3、Q-D5、Q-D8、Q-D10、Q-D13、Q-E1、Q-E6、Q-E7、Q-E10、Q-F1～Q-F4（r6，N3：Q-F4 白名單、新鮮度、事件間隔） |
| T2 | cohort＋對照組＋覆蓋樣本 | ≥8 work item 終態；3+ 並行視窗；pair-run；coverage lane 樣本；hot upgrade 後子集重跑；F-T2、F-BM7、F-PAR7、F-ISO6、F-ISO8、F-EGR5、F-EGR6、F-EGR9、F-TIER9、F-SHD8、F-RQ7、F-WF7、F-WF8、F-QUE5、F-P4-4、F-RC4；r4：F-EGR13 | T1 | G5 | **高**〔營運〕〔實機〕 | S1～S10、X2、X4、X7、X8 | Claude、pi（Anthropic＋Vertex）、copilot 額度；GitHub token；r4：JEV 金鑰與費用上限 | — |
| T3 | 故障注入 | 十類專用 claim；F-INJ-01～F-INJ-11（RC）、F-C7R4～F-C7R6 | T1（與 T2 交錯，不疊加 cohort） | G5 | 高 | S5、S11、X3 | 同上 | Q-A11、Q-D12 |
| T4 | 收斂與讀回 | drain → exit-gate（F-CZ5）→ GC 讀回（F-GC3）→ 對帳（F-RSV5）→ bypass audit（F-BYP5，trial 分支）→ shadow 結果收斂（`pending_results`＝0，F-SHD8）→ 7 天回歸觀察 → owner 簽註補齊（J27）→ `--finalize`（輸出到 `m5-evidence`） | T2、T3 | G5 | 中 | X5、R7 | 無 | — |
| WP19 | `docs-m5-final` | `docs/m5-exit-report.md`（三態判定、安全備註含外連驗收與試跑 harness 驗收結果（r3：F-ISO8、F-EGR9 逐組合）、「容器 codex 驗收納入 M5；三項 RC 驗收全過並經編排者登記才啟用，未過維持停派、回原路由並回報 owner」（實作期修訂，m5-owner-69）、資源缺席寫法、偵測能力限制、三分支與 `m5-trial` 回 main 的去向）、`changelog.d/m5-core.md`、§14.6 偏差列定稿、runbook `docs/runbook/j13.md`～`j26.md` | T4 | G6 | 低 | 全部 | 無 | Q-A14 |

**工作包數**：實作與文件 21 包（WP-F、WP0～WP19，r2、r4、r5、r6 皆未增減；r4 擴充 WP14（judgment provider）與 WP16（子 claim）的範圍並改名），spike 6 個（SP1～SP6，不合併；r2 新增 SP5、r4 新增 SP6），彩排與試跑 5 步（T0～T4）。

### 13.3 平行群組與關鍵路徑

- **G0**：WP-F → WP0（SP1～SP3、SP5 於 WP0 啟動，離線或 host 觀察進行）。**G1**：WP1 ∥ WP2。**G2**：WP3。
- **G3**：第一波（依賴 WP3）WP4 ∥ WP5 ∥ WP7 ∥ WP8 ∥ WP13；第二波 WP6（接 WP5）、WP12（接 WP7）、WP14（接 WP7＋WP8＋SP6，r4）、WP16（接 WP7＋WP12，r4：`next_step.rs` 依序）、WP10（接 WP8＋SP1）、WP17（接 WP5、WP7；r2：不再等 WP8）；第三波 WP15（r6 更正：r5 已加 WP3 依賴、r6 再加 WP6，故不能「從 G1 起」；只有 SP4 的真 token 小量實測可在 G1 期間先做）；可提早：WP9（WP1＋WP3＋SP2）、WP11（接 WP9＋SP3）。同時進行建議 ≤4 包，優先序：WP4、WP5、WP7、WP8 → WP6、WP12、WP17 → 其餘。
- **G4**：WP18。**G5**：T0 → T1 → T2 ∥ T3 → T4。**G6**：WP19。
- **關鍵路徑**：`WP-F → WP0 → WP1／WP2 → WP3 → WP7（最高風險，擁有 core_loop 與 next_step 資源段）→ WP12（next_step 選模段，須在 WP7 後 rebase）→ WP16（r4：next_step 子 claim 段，須在 WP12 後 rebase）與 WP17（注入與 exit-gate）→ WP18 → T0 → T1 → T2（≥8 work item，每張上限 48 小時，實際約 1～2 週）→ T4（含 7 天回歸觀察期）→ WP19`。次關鍵：`WP3 → WP5 → WP6（定稿鎖）→ WP15（r6：issue 讀回端到端 F-INT14、F-INT16）→ WP18`。
- **外部依賴改變關鍵路徑**：(1) owner 的 ≥12 issue 與凍結檔簽署（T1 前）；(2) **copilot 非互動啟用並通過 F-COP8**（m5-owner-3a，T1 前置；未啟用且未豁免則 T1 不得起算，Q-D13）；(3) Vertex 憑證、專案與 gemini-4-argon 配額（WP18、T1）；(4) Claude 額度通過可行性閘；(5) GitHub 唯讀 token（WP15 實機、T1）；(6) codex 額度——~~r3：驗收移 M6、不在 M5 關鍵路徑~~ 已取代；（實作期修訂，m5-owner-69）：納入 M5 RC 驗收，未全過登記就不啟用、不入凍結路由、回原路由並回報 owner；(6′) 凍結路由的每個 harness＋model 在 T2 內至少一次同時 active 並有 host 外連紀錄（F-ISO8、F-EGR9），排程時需刻意讓三者同時段並行；(7) r2：owner 建立 `m5-trial` 分支保護與各類簽註、host 端外連紀錄（owner sudo）；(8) r4：JEV 金鑰交付與費用上限（Q-F2），SP6 的最小真呼叫需在費用上限之後；B 組裁決已於 2026-10-22 全部到位（m5-owner-6～19），不再是關鍵路徑起點。
- **可在任何程式碼前先做**：凍結檔內容（A 組答案）、價格表、issues 登記、tier 表 evidence、包絡數值、SP1～SP3 的離線部分。

### 13.4 掛點（WP0 預留，避免平行包同改一處）

| 掛點 | 位置 | 擁有者 |
|---|---|---|
| 派工後 shadow 呼叫 | `core_loop.rs:1569 CoreDispatchAfterCommit` 之後 | WP7 預留空函式、WP14 實作 |
| r4：`CreateChildClaim` 分派 | `core_loop.rs` 處理 `NextAction` 的分派處（與 `GitOperation` 同層） | WP7 預留空函式、WP16 實作 |
| r4：子 claim 推導 | `next_step.rs:6034`～`:6066`（`producers_for_criterion` 子 claim 分支）、`:5069`／`:5295` 一帶（producer→action 轉換）、`:1698`／`:1748`／`:1968`（三個 enum） | WP16（WP1 交付純函式與變體骨架） |
| r4：父 reject 級聯（r5：子結案預留轉換刪除） | store 的 claims 結案寫入點（closure 寫入所在交易） | WP3 |
| r7c：父 done 級聯（m5-owner-64） | store `close_claim_tx`（`write.rs:7972`）的 Done 分支，緊鄰 `:8053`～`:8056` 的 reject 級聯掛點 → `write/m5.rs::cascade_parent_done_tx`（與父 closure 同一交易；分區規則 §11.2 第 6 點） | WP16（編排者以 WP3 追補授權） |
| r7c：子 claim 等待分支（m5-owner-64） | `next_step.rs` 的 Resync 段（`74664095` 的 `:4114`）**之前**；同一判定也接在 `:4327` 的 `EnqueueMergeQueue` 前，使 spawned 子 claim 永不進 queue | WP16 |
| r7c：父 merge 前守衛（m5-owner-64） | `next_step.rs:4310` 的 `let Some(source_id)` 之後、`:4327` 之前（涵蓋所有 queue 狀態） | WP16 |
| r7c：子授權寫入守衛 (d7)（m5-owner-64） | `write.rs:2039 insert_authorization_version_tx` 寫入前 | WP16（編排者以 WP3 追補授權） |
| r7c：integrator 子產出 materialize（m5-owner-64） | `launch.rs:1655 checkout_for_job` 旁；`:1761 build_prompt` 檔尾（WP13 quality 段之後） | WP16（`build_prompt` 主體歸 WP13） |
| r5：hold 檢查點 | `core_loop.rs` 每 tick 的 reconcile 段（與 drain／cleanup 檢查同層） | WP7 預留空函式、WP16 實作 |
| r5：代理程序啟停 | daemon 主迴圈啟動處（shadow worker 啟動之前；provider 未註冊則不啟動） | WP7 預留、WP14 實作 |
| r5：`load_ledger` 合併與 `insert_ledger_entry_tx` 分流 | `facts.rs:1084`、`write.rs:7429` | WP3 |
| r6：forge issue 分支 | `github.rs:651 service_request_inner` 開頭（轉 `service_issue_request`）、`:825 parse_gh_response` 的狀態碼對照前 | WP15（store 入口 `record_forge_issue_response` 由 WP3 交付） |
| r6：image 的 bin 清單 | `docker/Dockerfile:31`～`:33`、`:42`～`:44`、prod／ci-release／ci-test 的 `COPY` 段 | WP8 → WP14（依序） |
| r4：shadow worker 啟停 | daemon 主迴圈啟動處（與取樣器同層，獨立執行緒） | WP7 預留、WP14 實作 |
| approval wait 寫入 | `core_loop.rs` 推導下一步後 | WP7 |
| 實際上限 | `next_step.rs:7026`～`:7036`；`write.rs:3421`～`:3425`；`job.rs:918`、`:958` | WP7 |
| tier 過濾 | `next_step.rs:6578 model_independent_for_stage` 呼叫點 | WP12 |
| quality 解析 | `harvest.rs:1308` 一帶 reviewer 分支之後 | WP13 |
| prompt 段 | `launch.rs:1450 build_prompt` 檔尾 | WP13 |
| `{provider}` | `agents/mod.rs:194` 白名單、launch argv 展開處 | WP9 |
| 設定檔寫入、探針前置 | launch 中 `cred_grant` 授予之後、wrapper 啟動之前（設定檔先、探針與 `BeforeAgent` 摘要後） | WP10、WP8 |
| agent 結束後檢查點（r2） | root daemon 在 `uid_lease::recover_one` 的 processes_cleared 前寫 AgentExited；Core 每次 harvest 經 harvest_digest_events 請求 root 重算 BeforeHarvest，Core 只讀 store、失敗拒收（實作期修訂，見 §4.15a WP8） | WP8 |
| TEMP 稽核觸發器（r2；r3 收斂為單一 helper `install_mutation_attest`） | `thala-store/src/connection.rs`：`open_in_memory`（`:141` migrate 後）、`open_checked` 寫入模式（`:187` 設 WAL 後）、`open_migration`（`migrate.rs:85 apply_migrations` 內 `:107` 迴圈後、`:122` seed 前；`before ≥ 6` 時另於 `:104` prelude 前；`connection.rs:334` 返回後再確認）、`open_path`（`:402` 後）；`open_for_restore`（`:362`）不裝且禁資料 DML | WP3 |
| op_id 傳遞與簽收（r2） | `thala-ctl:38 main()` hook → `exec` 環境變數；store decision 寫入點；簽收前能力握手、pending 依序補簽（實作期修訂，見 §4.15a WP5） | WP5、WP3 |
| witness 週期掃描 | `core_loop.rs::run_loop` 每 tick additive 呼叫 `witness_scan_tick`，60 秒節流 → `cli_m5/witness.rs::witness_scan_once`（實作期修訂，見 §4.15a WP5） | WP5；編排者以 WP7 追補授權 |
| witness confirm／retract 與鍵推導 | `write/m5.rs::{confirm_witness_baseline,retract_intervention,witness_epoch,last_unpaired_observed_audit_id}`、`write.rs::discard_pending_witness_deltas`（實作期修訂，見 §4.15a WP5） | WP5；編排者以 WP3 追補授權 |
| host ops stdin（實作期修訂，見 §4.15a WP6） | WP5 hook／`common.sh::thala_ctl_exec_user` 將 host ops.jsonl 經 `ops-log.sh::thala_ctl_ops_stdin_required` 交容器；`report --cohort`／`--finalize` selector 加 `--ops-stdin`，report 讀取、I-AUD／witness／receipt 比對與 no-op 定稿全鏈由 WP6 負責；不新增 daemon audit 掛載 | WP5 hook → WP6 report／finalize |
| doctor 稽核與能力握手 | `cli.rs::store_doctor_entries`、Doctor 子命令、設定載入前 ops capability 返回（實作期修訂，見 §4.15a WP5） | WP5 |
| 取樣器 | daemon 主迴圈單行呼叫 | WP8 |
| `witness_bump`、clock 寫入 | store 各 INSERT 路徑（`write.rs:1584`、`:6347`、job_results INSERT） | WP3 |
| CLI 分派 | `cli.rs` 只加分派行 → `cli_m5/*.rs` | WP0 預留；各包填 |
| ops hook | `scripts/container/thala-ctl:38 main()` 分派前 | WP5 |
| exec-root 白名單 | `scripts/container/thala-ctl.d/exec.sh:12` 起；r2：`m5 uid-probe` 項 WP8、`m5 gc-readback` 項 WP17 | WP8、WP17 |

### 13.5 已授權的 M1～M4 既有檔變更（逐處清單；m5-owner-18 已裁決 Q-D2）

WP5 的實作期授權例外列在第 11、13、15、25～27 列（實作期修訂，見 §4.15a WP5），其中 store／Core 掛點依編排者的 WP3／WP7 追補身分授權。

WP11 的實作期授權例外列在第 14、16、21～24 列（實作期修訂，見 §4.15a WP11）：只追認列出的掛點、模型資料與表數機械補正，不放寬其他凍結範圍。第 21 列的 pub fn 是既有檔接線所需，不新增 pub 型別；第 24 列不授權接管 Core 主體或其他 spike。

WP12 的實作期授權例外列在第 2、13、14、16、28 列；`TierUnresolved` 是編排者明示的 additive enum 變體例外，不授權其他新 pub 型別、store API 或 DDL（實作期修訂，見 §4.15a WP12）。

WP16 的 m5-owner-64 追補列在第 29～38 列，第 3、13 列亦有追加（實作期修訂，見 §4.15a WP16）：只授權列出的 additive 欄位、變體、純函式、store 內部掛點與機械補欄位；不授權新 pub 型別、`Closure`／其他 `BlockedReason`／`DoctorKind` 變體或 DDL，`plan.rs`、`workflow.rs` 仍明確不改。工作分支 `74664095`／基底 `0698ef4` 是歷史核對來源；已合併行為以 `247f3c4` 為準。F-CHD12 的預設欄位機械補值與 M1～M4 原斷言不動原則維持；另追認 ETXTBSY 有界重試 helper、`advance-target` 交付造成的 M4 測試期望變更與 `m5_report.rs` 偶發修正，三者皆已登記於 F-CHD12 允許清單，斷言未弱化（見 §4.15a WP16 第 17～19 條）；只接受有來源且逐筆列入精確清單的差異，pending 區另標待審、不得視為核准豁免（實作期修訂，見 §4.15a WP16 第 16 條）。

WP4 的實作期授權例外列在第 39～41 列（實作期修訂，見 §4.15a WP4）：`cli.rs` 的 submit 接線依編排者 2026-10-22 拆分裁決與 2026-10-27 WP16 開工前 G7；store 的 additive API 與 0006 可空欄依編排者的 WP2／WP3 追補身分授權；不授權新 pub 型別或其他 DDL。行號以本回寫基準 `3349ca7` grep 核對；同小節後續回寫的 WP4 列由其接續編號。

WP8 的實作期授權追補列在第 43～46 列（實作期修訂，見 §4.15a WP8）；第 42 列保留既有 WP4 授權。僅追認已合併的指定契約與掛點，不授權在本文件包改程式、測試、白名單或 changelog。

WP6 的 host ops report selector、`--ops-stdin` 讀取、I-AUD／witness／receipt→finalize 全鏈屬 WP6 新增模組與 host script 的工作包責任，不擴張 M1～M4 既有檔的修改授權；`audit_ops_receipts`／`audit_ops_file`／`audit_ops_log` 維持為消費 API，`execute_compact_audit` 測試包裝的去留交 WP19 裁定。WP6 定稿鎖的 (q)(t)(v)(r) 與輸出邊界依 §4.15a WP6 第 20 條及 §7.2；以 WP8 已提供的唯讀 facts 為依據，不新增 store API／DDL，也不因此擴張本表的既有檔修改授權。正式 pair-run 尚留 M6；本包只負責已交付的 owner 手動樣本載入報表與定稿 manifest 路徑，見 §4.15a WP6 第 21 條。

m5-owner-18：授權本表**逐處列出**的既有檔變更；每處必須有守護 fixture，且**不得改變 M1～M4 既有測試的期望**（既有測試只允許機械補新欄位，F-CHD12 以 diff 掃描守護）；本表未列的既有檔維持凍結，實作需要新增時停工回報編排者（§4.0 第 7 點），由編排者追補本表後才可動。行號以 `e5a90d9` grep 核對（crates 與 `9fab022` 相同）；r6 新增或改寫的第 11、16、20 列以 `76e7843` grep 核對。實作期修訂（見 §4.15a WP8）：新增 pub 欄位時，testkit、測試與 fixture 的全部建構點一律准許只機械補該欄位或 `..` 預設，不得改既有斷言。

| # | 檔案 | 位置（函式／行號） | 變更 | 理由 | 守護 fixture | WP |
|---|---|---|---|---|---|---|
| 1 | `thala-domain/src/next_step.rs` | 資源段 `resource_capacity_wait`（`:7026`～`:7036`） | 改讀實際上限＝min（設定，所有 active claim 授權的最小值），含 per_provider；讀 `ResourceFacts` 新欄或 store 先算的最小值 | C-1、L1221、m5-owner-11 | F-LIM1～F-LIM3、F-LIM5、F-LIM7 | WP7 |
| 2 | `thala-domain/src/next_step.rs` | 選模段（`model_independent_for_stage` 的 WP0 tier 掛點，先 tier 後獨立性；實作期修訂，見 §4.15a WP12） | tier 過濾、builder 降級、`TierSelectionTrace` 寫進 `FallbackTrace.tier`；headroom 的 `m5_reviewer_model_available` 先排除 OwnerDisabled 再查訂閱／API（實作期修訂，見 §4.15a WP12） | C-3、L1311、L2196、m5-owner-15 | F-TIER1～F-TIER5、F-TIER8、F-TIER10、F-TIER4（M4 行為不變） | WP12 |
| 3 | `thala-domain/src/next_step.rs` | `producers_for_criterion`（`:6018`）的 `AcceptanceProducer::ChildClaim` 分支（`:6034`～`:6066`） | (a) 已授權但子 claim 不存在：`Vec::new()`（`:6061`～`:6062`）→ `Producer::CreateChild(name)`；(b) 未授權但父授權 `child_claim_allowance` 涵蓋該名稱 → `Producer::CreateChild(name)`（否則維持既有 `Ask(ApproveChildClaim)`，`:6064`）；(c) 授權判定（`:6052`～`:6060`）在既有 `child == ClaimId::from(name)` 之外加認確定性 id `child_claim_id(parent, name)`，既有判定保留；(d) 子 claim 存在且 closure 為 reject、且 `facts.child_spawns` 有其列 → `Blocked(ChildClaim{ChildNotDone})`；無 spawn 列的舊子 claim 照既有路徑（`:6035`～`:6051` 不變）；r5 (e)（finding 8）：父授權帶 `measurement_freeze` 或 `child_claim_allowance` 而 `facts.children` 有無 spawn 列的子 claim → `Blocked(ChildClaim{SpawnRecordMissing})`（M1～M4 父授權無此兩欄，不受影響）；r7c (f)（m5-owner-64）：有 spawn 列、未結案的子 claim 改讀 `facts.child_outputs`（在內 → integrator 帶 `child_inputs`，否則維持 `WaitChildren`），子 claim 已 Done 的分支保留，詳第 29 列 | m5-owner-13、L552；r7c：m5-owner-64 | F-CHD3、F-CHD4、F-CHD9、F-CHD12、F-CHD13、F-CHD31、F-CHD38 | WP16 |
| 4 | `thala-domain/src/next_step.rs` | `NextAction`（`:1698`） | +`CreateChildClaim(ChildClaimIntent)` | 同上 | F-CHD3 | WP1（變體）、WP16（產生） |
| 5 | `thala-domain/src/next_step.rs` | `Producer`（`:1968`）；authorized producer 過濾（`:5069` 一帶）與 action 組裝（`:5295` 一帶） | +`CreateChild(ChildName)`；轉換時呼叫 `child_spawn_evaluation`：Ok → `NextAction::CreateChildClaim`、Err → `NextAction::Blocked{ reason: BlockedReason::ChildClaim{…} }`；`Producer::CreateChild` 不經授權過濾以外的其他路徑；另在 `AuthorizedProducer`／`ScheduledProducer` 各加 `CreateChildClaim(ChildClaimIntent)` 變體（實作期修訂，見 §4.15a WP16） | 同上 | F-CHD3、F-CHD4 | WP1（變體）、WP16（轉換） |
| 6 | `thala-domain/src/next_step.rs` | `BlockedReason`（`:1748`） | +`ChildClaim { name, reason: ChildClaimRefusalReason }`（§1.3 的唯一例外） | 同上 | F-CHD4、F-CHD9 | WP1 |
| 7 | `thala-domain/src/facts.rs` | `ClaimFacts`（`:26`；`children` 在 `:53`） | +`child_spawns: Vec<ChildClaimSpawnRecord>`（serde default）；既有 struct literal 只機械補 `child_spawns: Vec::new()` | 同上 | F-CHD12 | WP1 |
| 8 | `thala-domain/src/authorization.rs` | `Authorization`（`:26`） | +`measurement_freeze`（m5-owner-17）、+`child_claim_allowance`（m5-owner-13），皆 `skip_serializing_if` None → 既有授權 `content_digest` 不變 | C-2、L2323、L2858 | F-FRZ6、F-MIG6、F-CHD5、F-CHD12 | WP1 |
| 9 | `thala-domain/src/{agent,resource,projection}.rs` | `agent.rs:25`、`:70`、`:80`；`resource.rs:136`；`projection.rs:462` 與檔尾 | `HarnessKind::Copilot`、`ApiEndpointKind::GoogleVertex`、`ApiProfileRecord.provider_env`、`ResourceFacts`／`FallbackTrace` additive、`DoctorKind` 變體（r4 +3）、`SubmitPlacementRecord`（r4：無 parent） | m5-owner-3、§4 | F-COP7、F-VTX1、F-LIM5、F-CHD1 | WP1 |
| 10 | `thala-store/src/facts.rs` | `load_children`（`:2349`）旁新增函式；r5：`load_ledger`（`:1084`，SELECT 在 `:1089`） | 讀 `child_claim_spawns` 填 `ClaimFacts.child_spawns`；`load_children` 本身不改；r5（m5-owner-23）：`load_ledger` 改為 `budget_ledger` UNION `budget_holds`（同 claim 條件、同排序；hold 列的 job 欄為 NULL）——既有 job 類列的讀出結果逐列不變 | m5-owner-13、-23 | F-CHD3、F-BUD9、F-CHD12 | WP3 |
| 11 | `thala-store/src/write.rs` | 提交交易（`:1584` 所在）、claims 結案寫入點、`insert_decision_with_origin_tx`（`:6347` 所在）；WP5：`write/m5.rs` 的 witness API 與 `write.rs` 暫存差額 helper | placement、`claim_clock`、witness、clock；r4：`spawn_child_claim`、父 reject 級聯（`job_cancel_requests` origin core）、shadow worker 專用 API；`submit_claim` 不收 parent；r5：spawn 交易以父授權版本 CAS、父預留改寫 hold、子結案交易不再轉換預留、級聯先寫 Core `reject` decision、`settle_child_hold`、`insert_ledger_entry_tx`（`:7429`）依 kind 分流到 `budget_holds`、授權變更交易同步收窄子 claim、`ApproveChildClaim` 答覆交易補 allowance（`AuthorizationChanged`）、`follow_up_issue_checks`／`judgment_proxy_events`／shadow 輸入（worker 端）寫入；r6（N2）：新入口 `record_forge_issue_response`（`record_forge_response`（`:4906`）旁新增、不改後者；內部呼叫既有 `record_forge_api_response_tx`（`:5011`）與 `allocate_seq`（`:1438`），served 規則與既有 `can_serve`（`:4974`～`:4994`）同義，§11.1 第 5 點 (e)）；WP5 追補：`write/m5.rs` 的 confirm／retract 單表基線重設、過時鍵拒絕與 mutation 上限，新增 `witness_epoch`／`last_unpaired_observed_audit_id` 唯讀 API；`write.rs::discard_pending_witness_deltas` 避免 confirm 重複計數（實作期修訂，見 §4.15a WP5） | N-1、m5-owner-13、-14、-23、-26；r6 N2 | F-CHD6、F-CHD7、F-CHD14～F-CHD17、F-BUD9、F-JPV10、F-SHD4、F-INT14、F-GHR8、F-WIT4、F-WIT7、F-MUT6、F-MUT7 | WP3；WP5（WP3 追補授權） |
| 12 | `thala-store/src/{migrate,schema,immutability,connection}.rs`；`thala-daemon/src/release.rs`、`cli.rs`；相關 tests | `migrate.rs:16`、`:22`～`:29`、`:85`；`schema.rs:7`、`:65`；`immutability.rs:8`、`:105`；`connection.rs` 開檔點（§4.13 表） | 0006 註冊、test-support fixture 6→7、TEMP 稽核 helper、`TRIGGERS`／`IMMUTABLE_TRIGGERS`／`INSERT_GUARD_TRIGGERS` 同步（r4 數字見 §4.13）、`tests/immutability.rs` 三者之和 | N-1、N-5、r2 finding 7、r3 finding 3、5 | F-MIG1～F-MIG9、F-MUT2、F-MUT8 | WP2、WP3 |
| 13 | `thala-daemon/src/core_loop.rs` | 主體（WP7）；`derive_next_step` 呼叫點（`:904`、`:983`、`:7227` 起）；WP5：`run_loop` 的 tick 掛點 | 上限、approval wait、shadow 掛點；r4：`NextAction::CreateChildClaim` 分派 → `spawn_child_claim`、shadow worker 啟動；r5：hold 檢查點（reconcile 段）、代理程序啟停；WP14 worker 從 store facts 推導 shadow 輸入並冪等寫入，Core 不入隊（2026-10-27 裁決 2 取消佇列）；`derive_next_step` 呼叫點**維持** `DeterministicFallback`；WP5 追補：`run_loop` 每 tick additive 呼叫 `witness_scan_tick`，60 秒節流，不接管 Core 其他分派（實作期修訂，見 §4.15a WP5）；WP12 追認：啟動呼叫 `record_configured_tier_set`、`load_claim_facts_for_tick` 呼叫 `apply_tier_facts` 填 ResourceFacts tier 欄，不改 WP7 上限／佇列（實作期修訂，見 §4.15a WP12）；r7c（m5-owner-64，WP16）：`Derivation::Close` 遇 claim 已結案（同一 tick 先被級聯結案）時視為已完成、不印錯誤；父 Done 級聯失敗時以既有 fail-closed projection 寫入帶原因的 rendered action，不只寫 stderr、不新增 `DoctorKind`；每 tick 重推，成功結案後由 `persist_parent_close_view_after_retry` 清除先前錯誤 view；WP16 實作期核對另記 provider 冷卻 overlay 僅作用於推導副本、不縮寫非 pi 持久授權（缺訂閱列時合成推導用可用列，不落地；pi 模型直接自推導授權候選排除）。冷卻模型子授權端到端情境歸 WP16 驗證責任，目前無明確 fixture，未驗證；普通 F-WF5 子 claim 端到端不構成冷卻情境證據。長時間等待父整合的專用 doctor 本輪不做（實作期修訂，見 §4.15a WP16） | §8、§10.3、§11.2、N3 | F-LIM2、F-CHD8、F-CHD39、F-CHD44、F-BUD6、F-BUD8、F-JPV6、F-JPV15、`m5_wp16_parent_merge_and_child_same_tick_closes_both`、`m5_wp5_witness_scan_runs_once_per_sixty_seconds_across_ticks`、`m5_wp5_witness_scan_failure_does_not_block_the_next_due_scan`、`m5_tier_facts_loaded_for_tick_from_config`、`m5_daemon_startup_loads_tier_table_and_reports_tier_unresolved` | WP7、WP14、WP16；WP5（WP7 追補授權）、WP12（tier 接線） |
| 14 | `thala-daemon/src/{config,launch,harvest,cred_grant,discovery}.rs`、`agents/mod.rs`、`harness/{pi,codex}.json`、`bin/thala-daemon.rs`（WP12 doctor） | `config.rs:113`；`launch.rs:1450`；`harvest.rs:1308`；`cred_grant.rs:190`；`discovery.rs:515`；`agents/mod.rs:83`、`:194` | DaemonConfig additive（r4 +4：`judgment_providers`、`shadow_routes`、`shadow_poll_secs`、`shadow_result_deadline_secs`）、`{provider}`、探針、quality、per-profile 授予、codex 設定檔、容器 codex 停派；r4：`cred_grant.rs` 明確拒絕 `jev/` 前綴；r5：`config.rs` 的 `judgment_providers` 改 `Vec<serde_json::Value>`（逐列解析）、+`judgment_proxy_port`、歷史 `shadow_queue_capacity`（WP14 推導模式不使用，依 2026-10-27 裁決 2 取消佇列）、`child_allowance_cap`；daemon 啟動設 `RLIMIT_CORE=0` 與 `PR_SET_DUMPABLE=0`（`thala-daemon/src/bin/thala-daemon.rs` 的 main 開頭）；WP11 追加：`harvest.rs::quota_from_observation` 只對 copilot Timeout＋RateLimited marker 投影訂閱冷卻（job 仍 Timeout）；`discovery.rs::agent_model_eligible` 拒 OwnerDisabled、copilot 協定掃描對損壞 JSON 清 identity（實作期修訂，見 §4.15a WP11）；WP16 追認：`DaemonConfig.child_allowance_cap`（serde default、Local `None`）與 `bin/thala-daemon.rs` 每輪 doctor 呼叫 `m5_child_claims::doctor_entries`；doctor 個別 claim 的 `InvalidData`／`Json` 載入錯誤只略過當輪該 claim、繼續列出其他診斷並於下輪重試，其他 storage error 往上回報（具名測試見 §4.15a WP16 第 12 條）；WP12 追認：`config.rs::validate_capability_tiers` 及啟動／每輪 doctor 的 `tier_set_doctor_entry`／`authorization_tier_gap_entries` 接線（實作期修訂，見 §4.15a WP12） | §9、§10 | F-VTX2、F-VTX3、F-RQ1、F-CDX1、F-JPV2、F-JPV1、F-JPV13、F-COP2、F-COP4、`s17_1_timeout_with_rate_limit_marker_does_not_cool_non_copilot_harness`、`c5_copilot_malformed_json_fails_closed_but_plain_rate_limit_stays_classified`、F-TIER6、`m5_tier_config_round_trips_owner_table`、`m5_daemon_startup_loads_tier_table_and_reports_tier_unresolved`、`m5_wp16_doctor_before_first_core_tip_sync_keeps_other_claim_diagnostics`、`m5_wp16_doctor_retries_child_refusal_after_target_snapshot_arrives` | WP8～WP14；WP16（doctor 隔離） |
| 15 | `scripts/container/thala-ctl`、`thala-ctl.d/{exec,common}.sh` 與相鄰新檔 | `thala-ctl:38 main()`；`exec.sh:12` 起、`:21` | ops hook（`THALA_OP_ID`、簽收）、exec-root 白名單 additive 項（`$# -eq 2`）、`volume adopt` 參數個數檢查；r4：`sync-creds` 支援 `jev`（形狀檢查；r5：`[A-Za-z0-9._~+/=-]{16,512}`）；WP5 追補：`common.sh::thala_ctl_exec_user` 保留 `THALA_OP_ID`、exit receipt 轉換與 exec 參數，unclassified 由 host 讀 0600 ops 經 stdin 轉接（清空 `THALA_OPS_LOG`），能力握手與 pending 補簽依 §6.4（實作期修訂，見 §4.15a WP5）；T0-05：`trial envelope resume --control-group-stdin` 以 `docker exec -i` 轉送 caller stdin，report／intervene 仍僅讀 host 私有 ops 鏈（見 §4.15a 2026-11-13 裁決） | N-3、N-4、r2 finding 15 | F-AUD1、F-AUD11、F-JPV3、F-OPS1、`m5_aud2_exec_cancel_positional_claim_is_recorded`、`m5_t0_05_envelope_resume_forwards_caller_stdin` | WP5、WP8、WP14、WP17、T0-05 |
| 16 | `docker/generate-default-config.py`、`docker/harness/{pi-wrapper.sh,package.json,package-lock.json}`；r4：`docker/uids.env`、`docker/create-accounts.py`、`docker/Dockerfile`（執行期 stage 的套件清單，僅當 SP6 確認缺 curl；r6 核對：`:77` runtime-base 已裝 curl，預期不需改）；r6（N1）：`docker/Dockerfile` 的 bin 清單 | r6：builder `:31`～`:33`、test-builder `:42`～`:44` 的 `cargo build --bin`；prod `:209`～`:213`、ci-release `:233`～`:237`、ci-test `:256`～`:260` 的 `COPY` 段 | 兩 profile、wrapper 分支、copilot 鎖版；r4：`THALA_JUDGMENT_UID=23013`（不屬任何租約池）、帳號建立、預設設定加 `judgment_providers`／`shadow_routes`、必要時執行期加 curl；r5：`THALA_JUDGMENT_PROXY_UID=23014`、帳號建立、預設設定的 jev 列 `monthly_cost_cap_micros: 0`（未註冊直到 owner 填）與 `judgment_proxy_port: 39443`；r6（N1）：builder 與 test-builder 各加 `--bin thala-isolation-probe --bin thala-judgment-proxy`；prod、ci-release 各加兩行 `COPY --from=builder /workspace/target/release/<bin> /opt/thala/bin/<bin>`，ci-test 加兩行自 test-builder 的 `target/test-support/release/<bin>` 複製；權限沿用既有 `chmod 0555 /opt/thala/bin/*`（`:221`、`:242`、`:265`），不改其他 stage、不新增 `LABEL`、不改 `thala-builtin-release.py`（其 `:131` 摘要自動涵蓋新檔）；`Cargo.toml` 不改；WP11 鎖版追補：package／lockfile 直接依賴 copilot 與 linux-x64 1.0.92、固定 integrity；只改與 copilot 版本及 wrapper 必要的 stage 接線，另列第 22 列（實作期修訂，見 §4.15a WP11）；WP12 追認：只在 `generate-default-config.py` 加 `ReviewerAboveBuilder` 與 m5-owner-63 tier 表，不改 WP9／WP11 設定（實作期修訂，見 §4.15a WP12） | m5-owner-3、m5-owner-14；r6 N1 | F-VTX7、F-COP7、F-JPV2、F-JPV4、F-JPV13、F-JPX2；r6：F-ISO11、F-JPX6、`m5_container_default_config_has_owner_tier_table` | WP9、WP11、WP12（tier 預設）、WP14；r6：WP8（probe）→ WP14（proxy） |
| 17 | `thala-domain/tests/naming_lint.rs`、`thala-domain/src/naming.rs` | `naming_lint.rs:19`～`:25`、`:488`；`naming.rs:523` | 加入 m5-spec、重生 `EXACT_WHITELIST`（r4 +12 名；r5 +11 名）；r5（finding 26）：`naming.rs:9 UNIFIED_NAMES` 追加 §3.1 的列 | §4.0 | F-NAM1 | WP0 |
| 18 | `thala-store/tests/open_path_lint.rs` | `:177 has_forbidden_open` | 禁止樣式加 `Connection::open_in_memory(` 等三個；加對應反例 | r3 finding 3 | F-MUT8 | WP3 |
| 19 | `thala-domain/src/budget.rs` | `LedgerKind`（`:148`）、`ledger_apply`（`:200`；settlement_key 檢查、轉移 `match` `:230`～`:239`、job 檢查、Release 金額 `:261`）、`balance`（`:299`）；檔尾新增 `HoldSettlementOutcome`、`HoldSettlementRefusalReason`、`HOLD_RESERVATION_PREFIX`、`hold_reservation_id`、`hold_settlement_key`、`hold_settlement_for`；`mod tests` 只追加 | r5（m5-owner-23）：hold 類 reservation（§4.3b 完整轉移表）；既有六個 kind 的每一條判定、`root_cost`（`:330`）、`settlement_for`、`usage_units`、api budget 函式皆不改；**既有 11 個 budget 測試的本體與期望逐字不變** | m5-owner-23；finding 1、2 | F-BUD1～F-BUD5、F-BUD4（既有測試不變） | WP1 |
| 20 | `thala-daemon/src/github.rs`；r6：`thala-daemon/tests/github_refresh.rs` | `ForgeFetchRecord`（`:31`）；`endpoint_for`（`:801`）；`parse_gh_response`（`:825`；狀態碼對照 `:852`～`:865`、字面量 `:874`）；`parse_snapshot_body`（`:893`）旁新增 `parse_issue_body`；`service_request_inner`（`:651`）開頭；`mod tests`（`:931` 起）15 處與 `tests/github_refresh.rs:414` 1 處 `ForgeFetchRecord` 字面量 | r5（finding 3；m5-owner-21）：第三種 key `issue:<repo>#<n>` → `repos/<repo>/issues/<n>`。r6（N2）：(a) `ForgeFetchRecord` additive `pub issue: Option<ForgeIssueRecord>`；(b) `parse_gh_response` 對 issue key：200 → `parse_issue_body`、404／410 → `NotFound`＋`issue: Some`，**410 對應只加在 issue 分支**，`pr:`／`provider:github` 的對照不變；(c) `service_request_inner` 開頭 `if` issue key → 新私有 `service_issue_request`（`etag=None`、304 改判 `Malformed`、呼叫 `record_forge_issue_response`）；既有路徑（條件請求、`validated_snapshot`、`record_forge_response`）一字不改；(d) 既有 17 處字面量只機械補 `issue: None`（`:874` 再依 (b) 填值），任何既有斷言與測試名不改；不寫 `snapshots`／`forge_etags`；仍只有 GET（r5 的「寫 `forge_etags`（snapshot_id NULL）」與「304 抄舊欄位」刪除） | finding 3；r6 N2 | F-INT14、F-INT16、F-GHR2、F-GHR7；r6：F-GHR8 | WP15 |
| 21 | `thala-domain/src/agent.rs`、`thala-domain/src/next_step.rs` | `agent.rs::harness_owner_disabled`、`launch_recheck_for`；next_step 選模 candidates／eligible、`next_available_model` | 新增 pub fn `harness_owner_disabled(facts: &ClaimFacts, harness: &str) -> bool`，由最新 AgentCapability snapshot 判斷；launch recheck 與三處選模略過 OwnerDisabled harness 的全部 model，不進 excluded／skipped；不改變體或其他選模語意（實作期修訂，見 §4.15a WP11） | 編排者 2026-10-28 追認；§9.5 第 4 點 | F-COP2；`m5_cop2_owner_disabled_copilot_is_skipped_for_codex_without_failure`、`m5_cop2_owner_disabled_only_authorized_copilot_yields_no_ready_job_and_no_failure`、`m5_cop2_launch_recheck_rejects_ready_copilot_job_after_owner_disabled` | WP11；WP12 合併須保留條件 |
| 22 | `docker/Dockerfile`、`docker/build.sh`、`docker/versions.env`、`docker/generate-ci-harness-wrappers.py`、`docker/generate-harness-versions.py`、`.github/workflows/tests.yml`；`thala-daemon/tests/{vendor_harness,m5_copilot,uid}.rs`、`thala-daemon/src/cred_grant.rs` 的對應 fixture | Dockerfile 全域／runtime-base `COPILOT_VERSION` ARG、runtime-base copilot 表 COPY、real-harness wrapper COPY；build.sh 的 build-arg；版本／CI wrapper 產生清單；tests.yml 的 root-mode uid tests（uid 與 thala_daemon lib cred_grant binary） | 映像與版本紀錄同步 copilot 1.0.92；F-COP6 跨 UID 與 root-only stdin prompt fixture 進 CI root step，列舉與執行結果須納入失敗判定（實作期修訂，見 §4.15a WP11） | 編排者 2026-10-27～10-28 追認；§9.5 第 5 點 | `vendor_dockerfile_and_versions_env_lock_copilot`、`s11_12_copilot_image_dependency_is_pinned_to_sp3_version`、`vendor_ci_harness_wrappers_generates_copilot_fake_wrapper_version`、F-COP6、`s17c_copilot_wrapper_delivers_prompt_under_uid_separation`、CI root step | WP11 |
| 23 | `thala-domain/src/{capability,judgment_provider,measurement}.rs`、`thala-store/tests/m5_store_api.rs`、`thala-daemon/tests/wp14b_missing_harness.rs` | 前四檔的 copilot 模型測試資料與註解；`x0_missing_agy_pi_keeps_discovery_and_other_harnesses_available` 的 discovery 收取迴圈 | 模型資料機械替換為 `mai-code-1.1-flash`，不改語意；固定表數 4 改依實際表數（實作期修訂，見 §4.15a WP11） | 編排者 2026-10-23／26／28 授權例外；m5-owner-35 | 前四檔既有測試、`x0_missing_agy_pi_keeps_discovery_and_other_harnesses_available`、F-COP7 | WP11 |
| 24 | `thala-daemon/src/core_loop.rs` 的測試段、`docs/m5-spikes.md` 的 SP3 段、`scripts/container/thala-ctl.d/sync-creds.sh` | 新增 WP11 接線單元測試；SP3 鎖版／旗標／憑證／identity 結論；`thala_ctl_cred_check_copilot` 與 copilot 來源／目的檔名 | 只追加 Core 接線測試、不接管主體；SP3 僅更新 copilot 已確認結論；sync-creds 只驗可讀的一般非 symlink 非空檔，沿用 owner 登入（實作期修訂，見 §4.15a WP11） | 編排者 2026-10-27～10-28 追認；m5-owner-34 | `wp11_copilot_discovery_and_cooldown_drive_next_step_selection`、`s11_12_sp3_spike_records_the_shipped_copilot_decisions`、F-COP9 | WP11；SP3 文件由編排者協調 |
| 25 | `thala-daemon/src/lib.rs` | 模組宣告區 | 編排者曾授權 additive `mod probe_wire;`；核對本基準未採用該宣告或新增該模組，只保留授權紀錄，不宣稱已交付，見 §14.6（實作期修訂，見 §4.15a WP5） | 編排者 2026-10-22 授權 | 未採用，無新增掛點驗收 | WP5 相關接線授權 |
| 26 | `thala-daemon/src/cli.rs` | Doctor 子命令／compact-audit 分派、`store_doctor_entries`、設定載入前的 ops capability 返回 | 接上 witness／mutation／trigger／receipt／BreakGlass doctor 推導及能力握手；compact-audit 呼叫 `cli_m5/doctor_compact.rs`；不新增 pub 型別（實作期修訂，見 §4.15a WP5） | 編排者 2026-10-27 追認 | F-INT7、F-MUT9、`m5_doctor_*`、`m5_ops1_receipt_capabilities_skips_config_and_store` | WP5 |
| 27 | `thala-domain/src/intervention.rs` | 私有 `command_class`、pub fn `detection_key_for` | 旗標子集取最具體匹配，同等具體且候選不同視為未匹配；偵測鍵新增 epoch／最後未成對 observed 參數（§4.4），不新增型別或 enum 變體（實作期修訂，見 §4.15a WP5） | 編排者 2026-10-28 授權 | `command_class_uses_flag_subsets_and_prefers_the_most_specific_match`、`command_class_tied_specificity_with_different_candidates_is_ambiguous`、F-MUT7、F-AUD8 | WP5（契約追補授權） |
| 28 | `thala-domain/src/projection.rs`、`thala-daemon/src/cli.rs` | `DoctorKind`；`status_budget_lines`、doctor kind 顯示 `match` | additive `TierUnresolved` 變體（缺 tier／無表專用）、顯示標籤「tier 未定」；status 只加一處 extend 呼叫 `cli_m5/tier.rs::tier_trace_lines`，顯示本體留子模組；不改其他既有 kind（實作期修訂，見 §4.15a WP12） | 編排者 2026-10-27～10-28 追認 | `m5_tier_gap_no_loaded_table_with_open_claim_gets_table_hint`、`m5_status_budget_lines_include_tier_when_present`、`m5_status_budget_lines_omit_tier_when_absent`、F-TIER5 | WP12 |
| 29 | `thala-domain/src/next_step.rs` | `WaitingCondition`（`:54`）；`Producer`（`:2000`）、`AuthorizedProducer`（`:2018`）；`apply_authorization`（`:4806`；`:5131` 一帶）與 `schedule_resources`（`:5171`；`:5375` 一帶）的轉換；子 claim 等待分支（Resync 段 `:4114` 之前）；`:4327` `EnqueueMergeQueue` 處的 spawned 子 claim 改推；父 merge 前守衛（`:4310` 之後）；`m5_child_claim_producers_hook`（`:6107`）；`input_manifest`（`:6876`；子產出取值 `:6894`～`:6899`）與 integrator 去重 | additive 變體 `WaitingCondition::ParentIntegration`、`Producer`／`AuthorizedProducer::WaitParentIntegration`（`ScheduledProducer` 不加，轉成既有 `Waiting`）；§11.2 第 8 點的子 claim 等待分支（已在 queue → `ClaimNotReady`）、spawned 子 claim 不進 queue、父 merge 前守衛（不成立且已在 queue → `ClaimNotReady`）、hook 改讀 `child_outputs`；§11.2 第 9 點 (a) 的 `child_inputs`（以 spawn 列為閘門、`candidate_input`＝None、同 stage 去重為每輪一個 ReadyJob）；無 spawn 列者（M1～M4 子 claim）每一條既有推導不變 | m5-owner-64；對抗審查 P0-A～P0-F | F-CHD20～F-CHD25、F-CHD31、F-CHD34～F-CHD38、F-CHD9、F-CHD12、F-CHD13 | WP16 |
| 30 | `thala-domain/src/facts.rs` | `ClaimFacts`（`:26`）；測試 literal（`:298`） | +`spawn_record: Option<ChildClaimSpawnRecord>`、+`child_outputs: BTreeMap<ClaimId, CandidateId>`（皆 serde default＋skip）；+`parent_declares_child_output: Option<bool>`（CC1b，serde default＋skip；有 spawn 列時 `Some(..)`，legacy 為 `None`）；既有 literal 只機械補 `spawn_record: None`、`child_outputs: BTreeMap::new()`、`parent_declares_child_output: None`（實作期修訂，見 §4.15a WP16） | m5-owner-64；CC1b | F-CHD12、F-CHD25 | WP16（編排者以 WP1 追補授權） |
| 31 | `thala-domain/src/projection.rs` | `action_label`（`:800`～`:825`）的 `WaitingCondition` 窮舉 match | +`WaitingCondition::ParentIntegration(_)` → 「等待父 claim 整合」；其他文字不變（第 9、28 列只涵蓋特定項，故另列） | m5-owner-64 | F-CHD25、F-CHD40 | WP16 |
| 32 | `thala-domain/src/job.rs`；`InputManifest` struct literal 所在的既有檔（對抗審查以 `74664095` 計約 77 處、42 檔，含 M1～M4 測試與凍結檔，例：`thala-domain/tests/{s9_skill_pinning,m3_pending_ready,c2_lineage_chain}.rs`、`thala-domain/src/m2_domain_type_tests/job.rs`、`thala-daemon/src/{harvest,launch,gates,core_loop}.rs`、`thala-daemon/src/harvest/throttle.rs`、`thala-store/src/write.rs`；testkit 另列第 37 列） | `InputManifest`（`:143`） | +`child_inputs: BTreeMap<ChildName, CandidateId>`（serde default＋skip）；`InputManifest` 沒有 `Default` 且 `deny_unknown_fields`，所以既有 literal 只機械補 `child_inputs: BTreeMap::new()`（比照第 20 列 17 處 `ForgeFetchRecord`），任何既有斷言與測試名不改；只有 `next_step.rs::input_manifest` 會填非空值；既有欄位機械補預設且 M1～M4 斷言不改，精確差異與待審區依 F-CHD12 清單及 §4.15a WP16 第 16 條（實作期修訂，見 §4.15a WP16） | m5-owner-64 | F-CHD24、F-CHD12 | WP16（編排者以 WP1 追補授權） |
| 33 | `thala-store/src/facts.rs`；`thala-store/src/facts/m5.rs` | `load_claim_facts`（`:1156`；`ClaimFacts` 組裝 `:2254`～`:2316`）；`load_cleanup_candidate_references`（`:2323`；SQL `:2330`～`:2341`）；`facts/m5.rs::load_child_spawns`（`:1282`）旁 | 填 `spawn_record`（`child_claim_spawns WHERE child_claim_id = ?`）與 `child_outputs`（對每個未結案、有 spawn 列的子 claim 載入其 facts，呼叫 `child_output_ready`；深度 1，不遞迴）；cleanup refs 加入其他 claim 的 current job 以 `json_each($.child_inputs)` 引用的 candidate；填 `parent_declares_child_output`（有 spawn 列時讀父最新 plan：缺少或無法解析為 `Some(false)`，legacy 為 `None`；每次載入重新核對）；既有 SELECT 的讀出結果逐列不變（實作期修訂，見 §4.15a WP16） | m5-owner-64；P1（cleanup 保護）；CC1b | F-CHD30、F-CHD36、F-CHD12 | WP16（編排者以 WP3 追補授權） |
| 34 | `thala-store/src/write.rs` | `insert_candidate_with_touched_paths_tx`（`:2778`；edge `:2827`～`:2861`）；`close_claim_tx`（`:7972`；Done 分支，緊鄰 `:8053`～`:8056`）；`insert_authorization_version_tx`（`:2039`） | (a) `edge: Option<…>` 改為可多條：JobOutput 讀 `$.candidate_input`（既有 `chain_input`，不變）與 `$.child_inputs`（每值一條 `child_output`），只驗靜態事實（candidate 存在、屬 `<parent>+<name>` 且該子 claim 有 spawn 列、已採信），legacy `ChildOutput` 分支不變；(b) Done 分支呼叫 `m5::cascade_parent_done_tx`；(c) (d7) 守衛：所有 spawned 子授權寫入（有 spawn 列的 claim 寫新版本）要求 `authorization_within(新, rederive_child_authorization(父最新, 子現行))`，否則 refused、不寫列（實作期修訂，見 §4.15a WP16） | m5-owner-64；P0-B、P0-C、(d7) | F-CHD26～F-CHD29、F-CHD32、F-CHD33、F-CHD14、`insert_candidate_writes_edges_mechanically`（`thala-store/tests/write_transitions.rs:1336`，不變） | WP16（編排者以 WP3 追補授權） |
| 35 | `thala-store/src/write/m5.rs` | `cascade_parent_reject_tx`（`:1691`）旁新增 `pub(super) fn cascade_parent_done_tx`；`submit_claim_m5`（`:150`；spec input 讀取 `:175`～`:181`） | (a) §11.2 第 6 點的分區級聯：M5 閘門同 reject 級聯（`state_witness_exists`），交易內以 tx 載入父與子 facts，呼叫與 domain 相同的 `child_output_ready`／`child_output_integrated`（lineage 只有一個權威；不另以 `candidate_edges` 遞迴 CTE 計算，若用 CTE 必須排除 `selection` 並附等價性測試）；已整合 → `close_claim_tx(子, Done(DoneRecord{…父的…}))`，其他未結案 → 既有 reject 級聯單元；不因分區結果回滾父；(b) `--spec-input` 根 claim 條件（§11.2 第 10 點） | m5-owner-64 | F-CHD26～F-CHD28、F-CHD43、F-CHD44、F-CHD10、F-CHD16 | WP16（編排者以 WP3 追補授權） |
| 36 | `thala-domain/src/measurement.rs` | `validate_submit_m5` 的 spec input 迴圈（`:394`～`:402`） | +`claim.parent.is_some()` → refuse（子 claim 即使 done 也不得作為 spec input）；其餘條件不變 | m5-owner-64；§11.2 第 10 點 | F-CHD43、F-WF3 | WP16 |
| 37 | `thala-testkit/src/{builders,fixture_writer,strategies}.rs` | `builders.rs:672`（`ClaimFacts`）；`builders.rs:954`、`:2336`、`:3943`、`:4218`、`fixture_writer.rs:959`、`strategies.rs:390`（`InputManifest`） | 只機械補新欄位（`spawn_record: None`、`child_outputs: BTreeMap::new()`、`child_inputs: BTreeMap::new()`）；testkit 的預設授權（`builders.rs:541`～`:545`，不含 Resync）與 `unit` gate（`:433`，帶 `Surface::Base`）不改，需要「子授權含 Resync」的情境由 WP16 測試自行組裝 | m5-owner-64 | F-CHD12、F-CHD34 | WP16 |
| 38 | `thala-daemon/src/launch.rs`、`thala-daemon/src/harvest.rs` | `checkout_for_job`（`:1655`～`:1675`）旁、`build_prompt`（`:1761`）檔尾；`harvest.rs` 的 builder base 判定（`:598`～`:619`） | integrator job 帶 `child_inputs` 時：launch 以 store 唯讀讀出各子 claim 的 live candidate ref 並解析為 commit，任一無法解析 → job 留 Ready、寫 `WorktreeAddFailed` doctor detail；worktree 仍 checkout 父 current tip（`candidate_input`＝None 的既有路徑）；prompt 在 WP13 quality 段之後追加子產出段（子 claim id、子 candidate id、commit，依名稱排序）；harvest 在 `candidate_input`＝None 時 base 取 launch commit。WP16 合併候選已交付，無需改 harvest base 判定 | m5-owner-64；P0-E | F-CHD41、F-CHD42、F-WF5、`m5_wp16_integrator_launch_resolves_child_candidate_refs`、`m5_wp16_integrator_prompt_lists_child_outputs` | WP16（`build_prompt` 主體歸 WP13） |
| 39 | `thala-daemon/src/cli.rs` | `Commands::Submit`（`:88`；`lane` `:112`、`spec_input` `:119`）、`handle_command` 的 Submit 分派（`:392`）、`submit`（`:666`）、`submit_builtin_smoke` 的錯誤對應；新增私有 `submit_placement`（`:744`）、`submit_issue_registry`（`:769`）、`freeze_bundle_dir`（`:803`）、`map_submit_write_error`（`:818`） | +`--lane`、可重複 `--spec-input`（皆與 `--smoke`／`--revise-spec`／`--revise-authorization` 互斥）；非 smoke 新提交改呼叫 store `submit_claim_m5`（無凍結、無 lane、無 spec input 時同 M4）；凍結有效、不帶 lane 且授權綁該凍結時讀凍結包 `issues.json`，digest 不符或讀不到 → 印警告、以空清單提交；`InvalidData("REFUSED…")` → stderr＋退出 3，其餘沿用 `map_business_write_error`；test-support 建置可用 `THALA_TEST_M5_EXIT_DIR` 改指暫存目錄（實作期修訂，見 §4.15a WP4） | 編排者 2026-10-22 拆分 (1)、2026-10-27 WP16 開工前 G7 | `m5_wp4_l1_submit_lane_writes_claim_lane_and_status_lists_lane`、`m5_wp4_l1_submit_lane_unknown_closed_or_over_cap_refused`、`m5_wp4_l1_submit_spec_input_writes_claim_spec_inputs`、`m5_wp4_l1_smoke_submit_refused_while_freeze_active`、`m5_wp4_l1_cli_submit_applies_registry_order_under_freeze`、`m5_wp4_l1_submit_without_freeze_matches_m4_and_status_omits_lane`、F-ISS1 | WP4 |
| 40 | `thala-store/src/write/m5.rs`、`thala-store/src/facts/m5.rs`、`thala-store/migrations/0006_m5.sql` | `start_suspension`（`:417`；改呼叫新私有 `insert_suspension_span_tx` `:457`）旁新增 `start_suspension_if_none`（`:436`）、`resume_suspension`（`:508`）；`record_control_group_report`（`:1245`）；`record_envelope_observation`（`:1273`）寫 model；`facts/m5.rs` 新增 `latest_control_group_report_unix`（`:1169`），`load_envelope_observations`（`:1181`）讀 model；0006 `envelope_observations`（`:488`）+`model TEXT`（`:492`） | additive store API 與可空欄（0006 未發布，就地 additive）；既有 `start_suspension` 的寫入不變；新 API 簽章見 §4.15a WP4（實作期修訂，見 §4.15a WP4） | 編排者 2026-10-27 WP4 再審第 2 輪 #1、第四次審查 #4、第五次審查 #4；2026-10-28 r57、r58 | `m5_sus1_start_if_none_refuses_second_open_span_without_writing`～`m5_sus3_start_if_none_two_connections_admit_exactly_one_open_span`；F-ENV2～F-ENV5 的 WP4 補充 fixture | WP4（編排者以 WP2／WP3 追補授權） |
| 41 | `thala-daemon/src/harvest/throttle.rs`、`thala-daemon/src/trial_sampler.rs`；`TrialEnvelopeRecord` struct literal 所在檔（`harvest/throttle.rs`、`thala-domain/src/measurement.rs` 測試、`thala-store/tests/{m5_store_api,m5_concurrency_queue}.rs`、`thala-daemon/tests/m5_interventions_audit.rs`） | `suspend_after_throttle`（`:283`；`start_suspension_if_none` 呼叫 `:347`）、新私有 `has_open_suspension`（`:364`）；`trial_sampler.rs` 的 `observe_envelope_tick`（`:17`）、`tick`（`:26`） | 限流暫停改用 `start_suspension_if_none`，任何 cause 已有未結束 span 即不另開；`trial_sampler.rs` 只提供包絡觀測的跨包入口，主迴圈 `core_loop.rs::m5_trial_sampler_tick` 的接線由 WP8 完成（實作期修訂，見 §4.15a WP8）；既有 literal 只機械補 `claude_kilo_tokens_per_basis_point: Default::default()`（實作期修訂，見 §4.15a WP4） | 編排者 2026-10-27 第五次審查 #4、2026-10-22 拆分 (3)、2026-10-26 再審 #7 | F-THR4、`m5_env3_open_suspension_absorbs_provider_throttle_until_resume`、`m5_env5_sampler_scheduled_observation_and_auto_suspend` | WP4 |
| 42 | `thala-domain/src/{projection,trial,intervention}.rs`、`thala-daemon/src/cli_m5/{ops,trial_freeze,trial_preflight}.rs`、`scripts/container/thala-ctl`、`scripts/container/thala-ctl.d/{m5,ops-log}.sh`、`thala-daemon/tests/{m5_trial_gate,m5_ops_hook_scripts,m5_thala_ctl_scripts}.rs` | `ClaimStatusView.lane: Option<String>`；`ReadinessView.build_id: Option<BuildId>`；`OperatorActionRecord.preflight_digest: Option<String>`；HostFacts `vertex_key_shape_ok: Option<bool>`／`build_id`；preflight bind 副本與 install ops digest | additive 欄位與已合併接線；`THALA_TEST_M5_EXIT_DIR` 僅在 test-support 替代 `/etc/thala/m5-exit/`。不新增 pub 型別或 DDL；行為及 fixture 見 §4.15a WP4 | 編排者 2026-10-30 WP4-L1 | `m5_pre1_issue_supply_owner43_registry_matches_cohort_and_excludes_control`、`m5_pre4_host_facts_carry_vertex_shape_bool_not_raw_key`、`m5_frz_install_requires_ready_preflight_matching_build`、`m5_ops_hook_freeze_install_records_preflight_digest`、WP4 submit fixtures | WP4（已合併跨包欄位追補） |
| 43 | `thala-domain/src/{facts,next_step,trial}.rs`、`thala-store/src/{facts.rs,facts/m5.rs,write.rs,write/m5.rs}` | ClaimFacts、BlockedReason、結果／failure 推導；事故寫讀、裁決、UID 釋放守衛 | §4.3a 的 IsolationIncidentRecord／未裁決與 retry 事實、§4.8 的 egress 記錄型別與 local_addr；ISO-1～7 原子裁決、未清理 UID 保留，保留完整歷史結果；不採 fail_unlaunched_job／accept_job_result 空 runtime 特例（實作期修訂，見 §4.15a WP8） | 2026-10-26～10-29 編排者追補 WP1／WP3 授權 | `m5_iso5_facts_loader_tracks_retry_attempts_without_changing_history`、`m5_iso5_resolve_retry_withdraw_and_cleanup_commit_in_single_transaction` | WP8（WP1／WP3 追補） |
| 44 | `thala-store/migrations/0006_m5.sql`、`thala-store/src/{schema,immutability}.rs` 與對應 store 測試 | §4.13 WP8 additive 段、表／觸發器／witness 清單 | local_addr、外連兩表、harvest_digest_events、事故三表、suspension cause CHECK；schema 常數／witness 基線同步，不改其他表語意（實作期修訂，見 §4.15a WP8） | 0006 未發布，2026-10-26／27／29 additive 追補授權 | naming_lint、`m5_iso5_resolve_cleanup_after_retry_releases_uid_and_replays_idempotently`、事故暫停 roundtrip | WP8（WP2 追補） |
| 45 | `thala-daemon/src/{launch,uid_lease,isolation_run,rediscover,harvest,trial_sampler}.rs`、`monitor/server.rs` 的結束記錄點、`bin/thala-daemon.rs` | root checkpoint、launch 拒絕／recovery、harvest 請求、doctor builder | root daemon 計算 AgentExited／BeforeHarvest（共用處理實際集中 uid_lease），Core 只讀；每請求重算、失敗持久化；doctor 每輪 store 推導，ISO-4 清理後釋放；隔離模式全域停派含 gate（實作期修訂，見 §4.15a WP8） | 2026-10-27 root 邊界與 doctor、10-29 ISO-1～7 | F-ISO5、F-WSD1、`m5_iso5_nonroot_core_reads_agent_exited_row_written_by_root_daemon`（需 root）、`m5_iso4_unlaunched_cleanup_failure_holds_uid_records_doctor_and_retries` | WP8 |
| 46 | `thala-daemon/src/core_loop.rs`、`cli_m5/{trial,egress,isolation,trial_envelope}.rs`、`scripts/container/thala-ctl.d/{m5,egress-capture}.sh` | m5_trial_sampler_tick、typed trial 分派、host stdin | sampler 保留五分鐘包絡觀測，witness 沿用 WP5 的 Core 60 秒掛點；typed trial 轉交 egress／isolation；host 判定與無效 IPv6 證據 fail-closed，live NEW／DESTROY 正規化（實作期修訂，見 §4.15a WP8） | 2026-10-22 拆分、10-26 CLI 入口、10-29 合併紀錄 | F-EGR4、F-EGR7、`live_conntrack_destroy_after_job_terminal_does_not_become_container_egress`、事故 span 與時鐘反例 | WP8（WP4／WP7 掛點追補） |
| 47 | `thala-store/src/facts/m5.rs`、`thala-store/src/facts.rs` | `load_measurement_freeze_supersessions`、`load_cohort_items`、`load_root_claim_submission_seqs`、`load_healthy_release_builds` | report assembly 使用既有唯讀 facts API 取得作廢凍結、根 claim 提交序號與 healthy promotion 分組資料；本包不新增 SQL 或 store API | WP6 報表組裝與既有唯讀查詢責任 | `supersessions_retain_reason_and_sequence_and_exclude_active_freeze`、`root_submission_sequences_exclude_spawned_child`、`healthy_builds_use_updated_sequence_and_only_linked_processed_time`、`s18_1_supersede_keeps_old_cohort_listed`、`m5_rpt14_report_groups_cohort_by_build_and_requires_last_build_subset`、`m5_report_unlinked_promotion_still_groups_items_with_unknown_display_time` | WP6 |
| 48 | `thala-daemon/src/harvest.rs` | `invalidate_selection_output`、`build_evidence`、`selector_selection`、`selector_seed_candidate`、`comparison_seed_pair`、`selection_evidence_source` | selector／comparison 的輸出收取：`recommended` 須屬 `seed_inputs` 且 BuildId 對得上、`preferred` 須為 left／right 解析出的候選 ID；合法產生 `Candidate`／`CandidatePair` subject 的 `Pass`／`Preferred{winner}` evidence，不合法判 `OutputInvalid` 且不留 evidence；一般 candidate review 保留 `findings`（實作期修訂，見 §4.15a WP16 第 13 條）；`build_evidence` 的 Gate 分支對 `ShipCandidate` subject 於 gate 宣告面外補 `Base`（`expected_target.commit` digest），一般 `Candidate` 不補（GS2；實作期修訂，見 §4.15a WP16 第 14 條） | 2026-10-29 F-WF6 停工後 GS1、GS2 | `gs1_selector_recommendation_in_seed_inputs_builds_admissible_selection_evidence`、`gs1_selector_recommendation_outside_seed_inputs_or_missing_is_output_invalid`、`gs1_comparison_preferred_in_pair_builds_preferred_evidence_counted_by_domain`、`gs1_comparison_preferred_outside_pair_or_missing_is_output_invalid`；GS2：`gs2_ship_gate_declaring_only_integration_tree_evidence_binds_base`、`gs2_candidate_gate_evidence_keeps_declared_surfaces_without_base`（`harvest.rs` 單元測試）、`gs2_integration_tree_only_ship_gate_is_accepted_once_without_redispatch`（daemon 測試，一次派送） | WP16 |
| 49 | `thala-daemon/src/launch.rs` | 正式 launch 在 `build_prompt` 之後呼叫 `selection_prompt_section`（約 `:1255` 起的追加入口）；函式本體在 `:2344` 起 | selector／comparison 的 launch prompt：從 `seed_inputs` 解析 candidate，經 `GitHistoryPort::commit_of_candidate` 取 commit；selector 列所有 seed ID、comparison 分 left／right 列解析後的 candidate ID，皆附 commit 與頂層 `recommended`／`preferred` 欄位指示；commit 取不到為「commit 不明」、seed 對不到為「seed 對不到 candidate」，不套用第 38 列 integrator 的「留 Ready／`WorktreeAddFailed`」規則，也未宣稱已 checkout 每個 seed candidate（實作期修訂，見 §4.15a WP16 第 13 條） | 2026-10-29 F-WF6 停工後 GS1 | `gs1_selector_prompt_lists_seed_candidates_with_commits_and_recommended_field`、`gs1_comparison_prompt_lists_left_and_right_with_commits_and_preferred_field`（`launch.rs` 單元測試）；真實模型選擇驗收未完成，屬 F-WF8 RC 實機 | WP16 |
| 50 | `thala-store/src/write.rs` | `record_git_operation_result_with_ship_candidate_tx` 成功的 `CreateCandidateRef` 分支（約 `:7177`） | 已存在的 live ref 僅在成功 Resync 建立的 claim、candidate、tree、commit 身分均與本操作相符時視為已完成；保留原 `created_by` 與 retention，並記錄本次操作成功。身分檢查與 trigger 不放寬 | M3 結果登記冪等（m3-spec 的 CreateCandidateRef 契約）；F-INJ-09 | `create_candidate_ref_result_keeps_existing_resync_creator_and_retention`、F-INJ-09、F-C7R2、F-CHD12 | WP18（編排者 2026-11-13 追補） |
| 51 | `thala-daemon/src/release.rs` | `tick` 的 `PromotionStateKind::BackedUp` 非 migration 分支及 `PromotionStateKind::Switched` 轉移（約 `:1776`～`:1782`） | 同 schema release switch 在保留備份之後、推進 `CurrentSwitched` 之前持久關閉 `ReleaseSwitch` dispatch gate；Core／執行檔切換維護期不執行外部 Git 效果，migration switch 原有 gate 保留 | F-CZ6；M4 §ReleaseSwitch 維護期不執行外部 Git 效果 | `hot_switch_closes_release_switch_gate_without_schema_migration`、F-CZ6、F-CHD12 | WP18（編排者 2026-11-13 追補） |
| 52 | `docker/Dockerfile` | `test-builder` 的 thala-testkit build；`ci-test` 的 fixture COPY／chmod | 編譯 `thala-m5-t0-fixture`，僅 COPY 進 ci-test 並設 0555；prod／ci-release 不含該工具 | T0 R3 J13 觀測素材；2026-11-13 編排者追補 | `crates/thala-daemon/tests/m5_dockerfile_lint.rs::m5_t0_fixture_is_built_in_test_builder_and_copied_only_to_ci_test`；可用時另驗建好 image | T0-03 |
| 53 | `thala-daemon/src/harvest.rs`（R30 同允許 `thala-domain/src/agent.rs` 最小必要範圍；本次 guard 不改） | `registered_worktrees_for_job`、harvest 收取呼叫點與 `tests`（`:875`、`:278`、`:2913` 起） | 跨 claim 的登記依 claims.repo 篩選，觀測前登記且觀測後標刪除的路徑不受收取時實體存在影響；保留觀測前清理的存在性檢查與 launch／觀測時序拒絕。R31 只精確追補一項 M4 fixture 及 F-CHD12 tokens | R30／R31：並行 claim 清理先持久 Deleted、後移除，Core 在其間收取造成誤判；不放寬 domain guard | `m5_t0_pfix_concurrent_claim_worktree_registered_during_job_is_accepted`、`m5_t0_pfix_deleted_after_observation_still_present_at_harvest_is_accepted`、`m5_t0_pfix_unregistered_worktree_is_branch_mutation`、`m5_t0_pfix_other_repo_registration_is_branch_mutation`、`m5_t0_pfix_registration_after_observation_is_branch_mutation`、`c6_subset_historical_worktree_recreated_after_launch_is_not_registered`、F-CHD12 | T0-pfix（編排者 2026-11-14 追補；待 owner 批次追認） |
| 54 | `docker/Dockerfile`、`docker/build.sh`、`thala-daemon/src/wrapper.rs`；新增 `.thala/gates/{unit,integration}.json` | `cargo-vendor` stage、`runtime-base` COPY；build usage；`configure_job_environment` → `configure_cargo_vendor` | RC lock 全 target vendor、root 唯讀與 SHA256 清單；container job 的離線 source replacement，缺 vendor 拒絕；host 不變；G18 正式 gate 定義，無需改 Core bootstrap 或 cargo-test parser | R34 G20／G18：空 CARGO_HOME 與 fixture registry 子集不足以編譯真 repo；不開 egress | `m5_t1_g20_container_cargo_config_is_offline_for_builder_and_gate`、`m5_t1_g20_host_does_not_write_cargo_config`、`m5_t1_g20_missing_vendor_fails_closed_before_writing`、`m5_t1_g18_real_repo_gates_bootstrap_through_core`、`docker/tests/m5_t1_g20.py`、F-CHD12（既有期望不變） | T1-G20（編排者 2026-11-14 授權） |

| 55 | `thala-daemon/src/launch.rs`；新增私有 `prompt_contract.rs` | `build_prompt` 與 launch 工作目錄資源說明 | 僅組裝既有 Plan／builder／reviewer wire contract、claim facts 預填骨架與可用資源；不改 schema、migration、harvest 或 domain 驗證 | owner R37／R38（2026-11-15），§5.7(e)／§6.5；風險說明依計畫 §8 | `m5_realrh_planner_skeleton_keeps_candidate_ref_and_ship_prerequisites`、`m5_realrh_r38_normal_git_closing_is_not_automatically_privileged`、`m5_realrh_planner_prompt_skeleton_strictly_parses_and_adopts`、`m5_realrh_builder_and_reviewer_payload_contracts`、F-CHD12；真 harness planning→build→gate→review→收尾另留逐輪證據 | T1-realrh |
| 56 | `thala-daemon/src/launch.rs` | job 的 harness argv 組裝；私有 `job_permission_argv` | 僅 container＋UID 分離的 Claude job 改 bypassPermissions；host／Windows、discovery、出貨表、Copilot／Pi 不變，不放寬 payload／candidate 驗證 | owner R38（2026-11-15），§5.7(e)／§6.5 | `m5_realrh_r38_permissions_are_container_job_scoped`、`m5_realrh_r38_copilot_and_pi_keep_noninteractive_tools`、真 job UID 隔離探測、F-CHD12 | T1-realrh-R38 |
| 57 | `thala-daemon/src/gate_runner.rs`；新增私有 `gate_runner/scope.rs`；`launch.rs`、`core_loop.rs`、`wrapper.rs` | Container CargoTest profile／test Git 環境；changed-crates 定義驗證、base 交付、diff／metadata 選包與持久 payload | 僅 R39／R39-a 範圍；不改 artifact／gate pin／UID 驗證、domain、DB 或 migration；host profile 不變 | owner R39(1)(3)／編排者 R39-a（2026-11-15），§5.7(e) | `m5_realrh_r39_*`、F-CHD12、真 gate UID 與真 claim 至 Done | T1-realrh-R39 |
| 58 | `thala-daemon/src/cli_m5/report.rs`、`report/appendix.rs`；`.thala/gates/unit.json`；`tests/gate_bootstrap.rs` 的既有 M5 fixture 與新增 `tests/m5_realrh_gate_scope.rs` | report 顯示既有 gate payload 的選包；unit revision 2；M5 bootstrap／runner regression | integration.json 不變；M1～M4 測試與期望不變；不改 CohortReportView 或定稿 gate | owner R39(3)（2026-11-15） | `m5_realrh_r39_report_renders_selected_packages_and_fallback`、`m5_realrh_r39_bootstrap_rejects_unknown_or_conflicting_scope`、`m5_t1_g18_real_repo_gates_bootstrap_through_core`、F-CHD12 | T1-realrh-R39 |
| 59 | `thala-daemon/src/harvest.rs` | terminal 經既有 domain 驗證轉為 Completed 後的 CargoTest scope 診斷保存 | 僅將可信 wrapper 的 `gate_scope` 放入既有 arbitrary JSON payload；不改 domain、DB、migration、binding／acceptance 或 nonzero→Fail；其餘 gate 與無 scope 的舊結果保持 null | owner R39(3)：選包證據須供 inspect／report 查詢（2026-11-15） | `m5_realrh_r39_scope_survives_core_harvest_and_inspect_without_changing_verdict`；F-CHD12 | T1-realrh-R39 |
| 60 | `thala-daemon/src/gate_runner.rs`、`platform/unix.rs`；新增 `tests/m5_realrh_reaping.rs` | CargoTest test executable 的 run_capture 與 authenticated zombie reap | 僅 Linux Container 活躍測試；排除 main PID；no-run／host／Windows 不變；原退出後清理保留 | owner R40（2026-11-15），§5.7(e) | `m5_realrh_r40_*`、原 egress lifecycle、完整掃描與真 integration | T1-realrh-R40 |
| 61 | `thala-daemon/src/layout.rs::tests::owner()`；`thala-store/tests/m5_chd12.rs` 與新增 `m5_chd12_r41_layout_owner.json` | M4 測試 helper 用 euid／egid，登記精確 token 差異 | 八項測試斷言不變；helper 不在原 inventory，新增精確差異守護；不改原 allowance 或 baseline | owner R41（2026-11-15）授權唯一 M4 helper 差異：隔離 gate UID 與 host 的 tempdir owner 等價 | `m5_chd12_r41_layout_owner_helper_has_only_authorized_identity_delta`、原 layout tests、F-CHD12 | T1-realrh-R41 |
| 62 | `docker/Dockerfile`；`thala-daemon/tests/m5_dockerfile_lint.rs` | 共用 runtime snapshot rsync 與 system node symlink | prod／ci-release／ci-test；既有 skills／Pi SP2 測試不改；不改 schema | owner R42（2026-11-15） | `m5_realrh_r42_shared_runtime_has_rsync_and_system_node`、新 image 真 rsync／node／原測試 | T1-realrh-R42 |
| 63 | `.thala/gates/integration.json`；`thala-daemon/tests/gate_bootstrap.rs` 既有 M5 G18 fixture | integration revision 2、追加 --no-fail-fast | 全 workspace／locked／all-targets／ship_required 保留；parser／Core 不改 | owner R43（2026-11-15） | `m5_t1_g18_real_repo_gates_bootstrap_through_core`、split args、完整掃描／真 gate | T1-realrh-R43 |
| 64 | `thala-testkit/tests/m5_t0_fixture_cli.rs`；`docker/tests/wp14_regressions.py` | M5 T0 fixture 的安全 scratch；M5 UID root-suite mock 的真暫存樹映射 | 只改 M5 helper，原 test bodies／產品 mount guard／M4 driver 不變；無 schema／migration | 本工作包 2026-11-15「途中新缺陷修正」授權，§5.7(e) | `m5_t0_site_safe_tmpdir_outside_job_data_mount`、`test_m5_uid_root_suite_keeps_real_scratch_when_tmpdir_overlaps_mapped_root`、原 44 個 Python test body AST 相同、F-CHD12、含 /claim TMPDIR 的新掃描與真 claim | T1-realrh-TMP |
| 65 | `crates/thala-domain/src/{next_step,agent}.rs`（新增 `crates/thala-domain/src/plan_review.rs` 子模組）；`crates/thala-daemon/src/{core_loop,launch,harvest,prompt_contract}.rs`（新增 `crates/thala-daemon/tests/m5_r44/plan_review.rs`；R44 增量修正由 src 樹移至正式 tests 樹）；`crates/thala-store/src/write.rs` | 未採納 Plan 的 producer／stage／input／選模接線、Plan review payload／harvest、採納交易（增量裁決：排除 planner 原模型、可查詢受阻原因；高風險且要求 review 才用新交易，其他逐位元組保留 d138f8d 採納函式內容） | 沿用既有 Plan subject、Spec input＋seed digest 與派工／重播；不改 `plan.rs` 守衛、schema／migration／daemon-protocol／monitor-wire；不改既有測試期望 | owner R44 最小修正方案；§4.15a R44、計畫 §8／§11 | `m5_r44_*`、`m5_r44f_*`、F-CHD12、F-MIG9、指定 all gates | T1-realrh-R44 |
| 66 | `scripts/gates.sh` | 本機 workspace test 啟用 `thala-daemon/test-support`，保留完整輸出 | 不改 M1～M4 測試或期望；production dependency 檢查維持不帶 feature | R44 增量裁決要求完整 gates 確實跑到 `wp14_planner`，並查明前輪 ALL_GATES_OK 落差 | 指定 all gates 日誌中的 `wp14_planner` 12/12；F-CHD12 | T1-realrh-R44f |
| 67 | `crates/thala-domain/src/{plan,next_step}.rs`、`crates/thala-daemon/src/{prompt_contract,harvest}.rs`、`crates/thala-store/src/write.rs`；新增 `crates/thala-daemon/tests/m5_r47/{planner,workflow}.rs` | R50：plan role multiplicity、派工／選模／收取；撤回 R47 gate 適用性與無 ship 停點，store 完全恢復原狀 | 不改 gate 定義、schema／migration、protocol／wire、M1～M4 既有測試期望或 Done 語意 | owner R47／R49／R50；計畫 §5.3；§4.15a T1 coverage R47、§5.7(a)／J23 | `m5_r50_*`、`m5_r47_satisfy_*`、F-CHD12、指定 all gates、三張 R50 coverage 真 harness 到 Done | T1-cov-R50 |
| 68 | `crates/thala-daemon/src/{harvest,prompt_contract,feedback,wrapper,worktree,uid_lease,lib}.rs`、`crates/thala-domain/src/next_step.rs`；M5 plan review／gate feedback／permissions regression | T1 B～E：Core subject、gate failure feedback、R53 tier 例外、umask 077 的 Core group 讀權；eff3120 私有 object context 的 HEAD tree 量測與長行 PEM 遮蔽 | 不新增 wire 欄位、schema／migration 或 CHECK enum；不改 M1～M4 期望、gate 定義與 C6；量測僅追認 eff3120 的 Container Builder HEAD tree 私有 object context 路徑 | owner T1 修正包／R53；編排者 2026-11-17 依 T1 修正包追認；§4.15a T1 修正包 | `m5_fixpkg_*`、F-CHD12、指定 all gates、原 RC merge／upgrade 順序及真 harness Done | T1-fixpkg |
| 69 | `docker/harness/copilot-wrapper.sh`；`crates/thala-daemon/tests/m5_copilot.rs`；本規格與 changelog | 非互動 job 的內建子工作 model inheritance；真 Core 收取主／子回答 regression | C5 原收取／拒收邏輯不變；M1～M4 期望、schema／migration、gate 定義不變 | owner R54（2026-11-17） | `m5_r54_wrapper_replaces_subagent_defaults_with_session_inheritance`、`m5_r54_core_rejects_unauthorized_or_unobservable_subagent_answers`、F-CHD12、指定 all gates、真 coverage-copilot 至 Done 與 E | T1-copilot-R54 |
| 70 | `crates/thala-daemon/src/harvest.rs`；`crates/thala-daemon/tests/core_loop.rs`；本規格與 changelog | 重做結果與既有 candidate 同 (claim, tree, base) 時沿用既有 candidate，記 `CandidateNotRetained`，不寫重複列 | 不新增 DecisionKind／InterventionKind／CHECK enum；無 schema／migration 變更；不改 `.thala/gates`；M1～M4 期望不變 | owner R58（2026-11-17）、issue #40 | `m5_r58_issue40_repair_with_identical_tree_reuses_candidate_and_counts_one_retry`、F-CHD12、指定 all gates | T1-fix40-R58 |
| 71 | `crates/thala-domain/src/{next_step,decision}.rs`、`crates/thala-daemon/src/{harvest,launch}.rs`；新增 `crates/thala-domain/tests/m5_exit_gate_rerun.rs`、`crates/thala-store/tests/m5_exit_spec_issue_answer.rs`；`crates/thala-daemon/tests/core_loop.rs` 新增測試；本規格與 changelog | gate 失敗後 builder 無變更改派 gate 重跑；`ApproveSpecChange`＋Disposition 寫成 `FindingDispositionOverride`；planner 未授權 closing op 收取時判 OutputInvalid；Container builder repack 提示限定在最後一個 commit 之後 | 不新增 DecisionKind／InterventionKind／CHECK enum／ProduceReason／Producer 變體或 facts 欄位；無 schema／migration 變更；不改 `.thala/gates`、protocol／wire；M1～M4 期望不變 | owner R61（2026-11-17）、issue #38、#41、#43、出關審查 B-11 | §4.15a「M5 出關整合修正包 P1」所列 `m5_exit_b01_*`、`m5_exit_b06_*`、`m5_exit_b10_*`、`m5_exit_b11_*`、F-CHD12 | M5-exit-P1-R61 |
| 72 | `crates/thala-store/src/facts/m5.rs`、`crates/thala-daemon/src/cli_m5/{ops,report,report/audit,report/finalize,report/evidence_draft}.rs`；`crates/thala-daemon/tests/m5_report.rs`；本規格與 changelog、`crates/thala-daemon/src/cli.rs`（doctor 的簽收比對）、`crates/thala-daemon/tests/m5_interventions_audit.rs` | P2a：`item_cost` 經 `jobs.reservation_id` 取預留上限；簽收稽核限縮在生效凍結稽核窗並揭露窗外筆數；`exec decide` 最終核准的 claim＋時間後備對應；(q) 改為認證視窗內逐路由與不同 UID job 重疊 | 不改 schema／migration、不新增 CHECK enum／DecisionKind／InterventionKind、不動 `.thala/gates`、daemon-protocol／monitor-wire；既有 M1～M4 測試未修改；`m5_report.rs` 三處 fixture 期望隨 R63 調整（M5 測試） | owner R60／R63（2026-11-17）、出關審查 A-01、A-02、A-03、C-02 | F-OPS1、F-ISO8、F-RPT15 | M5 出關 P2a |
| 73 | `scripts/container/thala-ctl.d/ops-log.sh`；`crates/thala-daemon/tests/{wp14d_scripts,wp14d_r9_scripts}.rs`（M4 既有測試，只補環境與 docker stub，斷言不變）、`m5_ops_hook_scripts.rs`、`m5_iso6_isolation_cli.rs`、`m5_wp7/core_loop_tests.rs`；本規格與 changelog | ops 簽收前核對目標容器 `/etc/thala` 的 bind 來源等於目前 `$THALA_HOST_ROOT/config`，不符或 inspect 失敗改記待簽；兩支元凶測試改用 PATH 前端假 docker 並明確指定不存在的 `THALA_CONTAINER`；s12a 等 git 指令逾時由 10 秒放寬至 60 秒 | 不改 schema／migration；不新增 DecisionKind／InterventionKind／CHECK enum；不改 `.thala/gates`、daemon-protocol、monitor-wire；host script 不進 image | M5 出關整合修正包 A-02／B-02 | `a02_receipt_deferred_when_container_mounts_another_host_root_stub`、`a02_receipt_sent_when_container_mounts_current_host_root_stub`、F-CHD12 | m5-exit-hermetic |
| 74 | `scripts/container/thala-ctl.d/{m5,m5-pair-run}.sh`；`crates/thala-daemon/src/cli_m5/report/usage.rs`（僅 `#[cfg(test)]` 測試）；`crates/thala-daemon/tests/{m5_pair_run_script,m5_thala_ctl_scripts}.rs`；本規格與 changelog | `pair-run` 分派接線；樣本用量／size_bucket／reviewer／first_review_passed 修正；claude 長期 token 優先 | 不新增 DecisionKind／InterventionKind／CHECK enum；無 schema／migration 變更；不改 `.thala/gates`、daemon-protocol、monitor-wire；定稿的解析規則（`parse_claude_stream_json`）與 M1～M4 既有測試不變 | 出關整合修正包 C-04（2026-11-17） | `m5_pair_run_dispatch_reaches_pair_run_main`、`m5_ctl_pair_run_is_dispatched_to_main`、`m5_pair_run_record_matches_finalize_usage_parsing`、`m5_pair_run_record_size_bucket_follows_m5_size_1`、`m5_pair_run_prefers_long_lived_token_over_oauth_login_file`、F-CHD12 | M5-exit-P4 |
| 75 | `crates/thala-daemon/src/judgment_provider/jev.rs` | `curl_argv`（`-H "Content-Type: application/json"` 固定置於 `--data-binary` 之前） | JEV 請求補 JSON Content-Type（出關審查 C-05：curl 的 `--data-binary` 預設 form 編碼，API 以 422 拒絕全部請求） | 只改 curl argv 與 M5 自有測試；不改外送 body 形狀，`judgment_outbound_revision` 不變；jev.rs 不在 F-CHD12 基準 | `m5_wp14_jev_argv_exact_order`、`m5_judgment_provider` | M5-exit-P5 |
| 76 | `crates/thala-daemon/src/core_loop.rs`；新增 `crates/thala-daemon/tests/m5_exit_cleanup/core_loop_tests.rs`；本規格與 changelog | `run_tick`：harvest 之後、`cleanup::run` 之前新增一行呼叫；`cleanup` 子模組新增 `pub(super) recycle_expired_candidate_refs` 與私有 helper（`cleanup::run` 本體不改）；檔尾 `#[path]` 測試模組宣告 | 已結案、已過 `retain_until`、`candidate_ref_recyclable` 回 Ok 的 candidate ref，由 Core 以既有 `RecycleCandidateRef` 回收並登記 `recycled_by`：先記意圖、以建立時 commit 做 CAS 刪除、依觀測定結果，三個中斷點都冪等接續。不新增 DecisionKind／InterventionKind／CHECK enum，無 schema／migration，不改 `.thala/gates` 與 protocol／wire，M1～M4 期望不變 | owner R62（2026-11-17）、出關審查 C-01 | `m5_r62_*`（5 項）、F-CHD12、指定 all gates | M5 出關修正包 P2b |
| 77 | `docker/Dockerfile`（runtime-base 新增 COPY 與權限三行）；新增 `docker/claude/managed-settings.json`；M5 檔 `crates/thala-domain/src/trial.rs`、`crates/thala-daemon/src/{trial_sampler,cli_m5/egress,cli_m5/report/finalize,cli_m5/report/evidence_draft}.rs`；新增 `crates/thala-daemon/tests/m5_exit_egress/mod.rs`；`crates/thala-daemon/tests/{m5_isolation_egress,m5_egress_verdict_cli,m5_report,m5_dockerfile_lint}.rs`（M5 測試）；本規格與 changelog | Dockerfile：`/etc/claude-code/managed-settings.json`（root:root 0444、目錄 0755）；判定：F1 探針豁免、F3b owner 優先、F4 代理歸屬、F5 名稱回溯上限、F9 正式入口時窗、R64 無主事件對照聯集、R65 容器層併入 harness 白名單、三呼叫點共用主機集合 | claude CLI 遙測是 v4 唯一真外連；其餘 (t) 違規來自 daemon 自身流量與歸屬瑕疵，真並行下結構上必然誤報 | 不新增 DecisionKind／InterventionKind／CHECK enum／`EgressVerdict` 變體，無 schema／migration，不改 `.thala/gates` 與 protocol／wire；Dockerfile 只新增一個檔案與其權限；M1～M4 測試不變 | owner R64／R65／R66（2026-11-17）、出關審查 EGRESS 調查 | `m5_p6_*`（11 項）、既有 `m5_egr*`、F-CHD12、離線重放（§4.15a P6 第 11 點） | M5 出關修正包 P6 |
| 78 | `crates/thala-domain/src/intervention.rs` | `classify_operator_action` 的 approved 判定 | `CandidateSelected` 比照 `FinalApproval`／`DerivedApproval` 自動判為不計入 | owner R67（2026-11-17）：generate_select 的選擇是 workflow 設計內的主 agent 回答；凍結 v5 之前定案 | `m5_exit_r67_candidate_selection_answer_is_not_counted` | M5-exit-R67 |
| 79 | `crates/thala-domain/src/next_step.rs`；`crates/thala-daemon/src/{prompt_contract,harvest}.rs`（harvest 只改 `#[cfg(test)]` 的 M5 測試）；新增 `crates/thala-daemon/tests/m5_exit_repairfb/prompt.rs`；本規格與 changelog | `evaluate_criteria_with_diagnostics` 的 identity 分組抽成 pub fn `latest_criterion_evidence`；`append_repair_feedback` 的 attempt 與 evidence 選取 | builder 修復 prompt 只在仍擁有 candidate 的已收取 attempt 中取最新一個；該 attempt 的 candidate／ship candidate 上的 evidence 依 criterion 與 subject 種類分組，以同一套「同一 gate／reviewer 較新者蓋過舊者」規則只帶仍為 Fail 者；criterion 判定行為不變 | R73 彩排實測（2026-11-18）：builder 無變更（`CandidateNotRetained`）後修復意見整段消失，連續無變更到 RetryExhausted。不新增 pub 型別、DecisionKind／InterventionKind／CHECK enum、`ClaimFacts` 欄位，無 schema／migration，不改 `.thala/gates` 與 protocol／wire；M1～M4 測試不變（§4.15a P7） | `m5_exit_p7_*`（4 項）、既有 `m5_fixpkg_*`、`m5_exit_b01_*`、F-CHD12、`naming_lint` | M5 出關修正包 P7 |
| 80 | `crates/thala-daemon/src/container.rs`（M4 D-12，M1～M4 既有檔）；新增 `crates/thala-daemon/src/platform/unix_probe_socket.rs`（由 `container.rs` 以 `#[path]` 引入，`platform/mod.rs` 不改）；M5 檔 `crates/thala-domain/src/trial.rs`、`crates/thala-daemon/src/{trial_sampler,isolation_run,cli_m5/egress,cli_m5/trial_preflight,cli_m5/report,cli_m5/report/finalize,cli_m5/report/evidence_draft}.rs`；M5 測試 `crates/thala-daemon/tests/{m5_exit_egress/mod,m5_report,m5_fault_gate,m5_rc_scripts}.rs`；`docker/tests/{m5_codex_rc,m5_rc_regressions,m5_t0_blockers_evidence}.py`；本規格與 changelog | `container.rs`：`preflight_linux` 改呼叫暫存樣本的探測；`probe_tick_linux` 的探針改為先同步寫樣本再送封包（`docker_api_reachable_recorded`、`store_recorder`）；`resolve_host_docker_internal`、`tcp_targets_reachable` 先記樣本（新增 `tcp_targets_reachable_on`）；`probe_tick` 尾端補寫 preflight 暫存的樣本；`tcp_probe` 改為 `#[cfg(test)]`，在 Linux 走同一套 bind＋connect；`PROBE_DEADLINE` 改以 `DOCKER_PROBE_DEADLINE_MS` 表示（值不變）；檔尾新增單元測試 | R83：docker 探針豁免要有探針自己寫入、早於封包的樣本作正面證據；R84：模型外連只記錄、揭露，定稿鎖 (t)、`doctor --strict` 與 codex RC 驗收只擋 host 保護（docker API）、代理繞過與證據缺漏 | owner R83／R84（2026-11-18）、sol 審查 F1、編排者裁決（同日）。不改 schema／migration，不新增 DecisionKind／InterventionKind／DoctorKind／CHECK enum／`EgressVerdict` 變體或 pub 型別，不改 `.thala/gates` 與 protocol／wire，egress-verdict 退出碼與 `egress_suspect` 欄位不變；M1～M4 測試不變（§4.15a P8a） | `m5_p8a_*`（20 項）、codex RC 五項（`m5_rc_regressions.py`）與改名的真 CLI 測試、既有 `m5_p6_*`、`m5_egr*`、`s17c_6_*`、`s17f_*`、F-CHD12、`naming_lint` | M5 出關修正包 P8a |
| 81 | `crates/thala-domain/src/measurement.rs`；`crates/thala-daemon/src/cli_m5/report/{render,finalize,evidence_draft}.rs`；`crates/thala-daemon/src/core_loop.rs`（`cleanup` 子模組）；`crates/thala-daemon/tests/m5_report.rs`、`crates/thala-daemon/tests/m5_exit_cleanup/core_loop_tests.rs`；本規格與 changelog | `finalize_blockers` 的 (h)(j)；`render.rs` 的作廢 cohort 與 issue 事件段；`finalize.rs` 的 `trial_jobs`（加讀根 claim）、`lock_blockers_and_disclosures`（P8a 新增，`lock_blockers` 委派給它）、`trial_evidence_blockers` 與重疊判定（`certified_windows_ms` 改為 `CertifiedWindows`）；`evidence_draft.rs` 的 `run` 與 `overlap_combination`；`cleanup::recycle_candidate_ref_once` 與新增私有 `output_worktree_pending` | (h) 只計目前凍結的 skip，歷史事件在作廢 cohort 之下揭露；(j) 只認凍結 target repo 的認證視窗；(q) 只認凍結 target repo、含試跑 job 根 claim 的認證視窗；candidate ref 等產出它的 worktree 持久標記刪除後才回收 | sol 對抗審查第二輪（skip_cap、F1、F2）；(j) 依編排者裁決比照 (q)；exit-gate 看不到卡住的 worktree、R85／R86 列為 owner 裁決不修的已知限制。不新增 pub 型別、DecisionKind／InterventionKind／CHECK enum、`ClaimFacts`／`CohortReportView` 欄位，無 schema／migration，不改 `.thala/gates` 與 protocol／wire；M1～M4 測試不變（§4.15a P8b） | `m5_exit_p8b_*`（6 項）、既有 `m5_exit_c02_*`、`m5_r62_*`、`m5_iss3_*`、`m5_wp18_*`、F-CHD12、`naming_lint` | M5 出關修正包 P8b |
| 82 | `crates/thala-domain/src/next_step.rs`；`crates/thala-daemon/src/core_loop.rs`（檔尾掛入 `m5_exit_p9_tests` 子模組，M1～M4 既有檔，只新增宣告）；新增 `crates/thala-daemon/tests/m5_exit_p9/core_loop_tests.rs`；M5 測試 `crates/thala-domain/tests/m5_exit_gate_rerun.rs` 新增測試；本規格與 changelog | criteria 迴圈 integration Fail 分支的 builder producer：builder stage 有 `running_current` job 時給 `AlreadyRunning`，否則照舊 `IntegrationRepair`；新增私有 `stage_running_current`，`stage_reason_for_facts` 改用它（行為不變） | integration gate 失敗後，上一個 builder attempt 的 process tree 已結束、harvest 尚未收取時不再先派下一個 attempt；收取無變更即重跑同一個 ship 的 integration gate，與 unit gate 的 P1 行為一致，重試上限照 P1 | R75 彩排 #08（image `thala-rc:cab6042`，2026-11-18）快照實證；owner R61（issue #38）延續。不新增 DecisionKind／InterventionKind／CHECK enum、`ProduceReason`／`Producer`／`WaitingCondition` 變體或 `ClaimFacts`／`ReconcileSummary` 欄位，無 schema／migration，不改 `.thala/gates` 與 protocol／wire；M1～M4 測試不變（§4.15a P9） | `m5_exit_p9_*`（4 項）、既有 `m5_exit_b01_*`、`m5_exit_p7_*`、F-CHD12、`naming_lint` | M5 出關修正包 P9 |
| 83 | `crates/thala-daemon/src/container.rs`（M4 D-12，M1～M4 既有檔）、`crates/thala-daemon/src/cli_m4/health.rs`（M1～M4 既有檔：`unhealthy_doctor` 的 `DockerApiReachable` 分支加 `error:` 條件，測試模組新增一項）、`crates/thala-daemon/src/platform/unix_probe_socket.rs`；M5 檔 `crates/thala-store/src/write/m5.rs`、`crates/thala-daemon/src/cli_m5/report/{finalize,evidence_draft}.rs`；M5 測試 `crates/thala-daemon/tests/m5_report.rs`；本規格與 changelog | `container.rs`：`store_recorder` 改用有界寫入；`tcp_targets_reachable_on` 委派新增的 `tcp_targets_reachable_with`（不送 SYN 時一律握住埠、bind 資源故障整輪回錯）；`ProbeState` 加 `last_failure`、`doctor_entry` 合併新增的 `docker_api_probe_failure_entry`；檔尾新增四個單元測試。store 新增 `record_egress_samples_within`（既有 `record_egress_samples` 行為不變） | sol 第三輪 A～D：慢寫入不釋放探針埠、探針寫樣本有界且不長時間持有維護共享鎖、探測器自身故障不當成不可達且 doctor 可見、evidence-draft 與 finalize 的歷史分類一致 | sol 第三輪審查（2026-11-19）、編排者指示。不改 schema／migration，不新增 DecisionKind／InterventionKind／DoctorKind／CHECK enum／`EgressVerdict` 變體或 pub 型別，不改 `.thala/gates` 與 protocol／wire；M1～M4 測試不變（§4.15a P10a） | `m5_p10a_*`（6 項）、既有 `m5_p8a_*`、`s17c_6_*`、`s17c_1_health_*`、F-CHD12、`naming_lint` | M5 出關修正包 P10a |
| 84 | `crates/thala-domain/src/next_step.rs`；`crates/thala-daemon/src/core_loop.rs`（M1～M4 既有檔：`derive_core_step_for_tick` 外包一層、原本體改名 `derive_core_step_for_tick_once`；檔尾掛入 `m5_exit_p10b_tests`）；新增 `crates/thala-daemon/tests/m5_exit_p10b/core_loop_tests.rs`；M5 測試 `crates/thala-daemon/tests/m5_exit_p9/core_loop_tests.rs`（helper 改 `pub(super)`、新增 `p9_ship_fixture_with`）、`crates/thala-domain/tests/m5_exit_gate_rerun.rs` 新增測試；本規格與 changelog | criteria 迴圈的 integration Fail 分支與 ship eligibility 的 `IntegrationEvidenceFailed` 共用新增私有 `integration_failure_producer`（後者經新增私有 `unmapped_gate_failure` 依 evidence 的 gate identity 找 gate stage）；daemon 新增私有 `stalled_waits_at_retry_limit` 與常數 `STALLED_RUNNING_JOB_GRACE_SECS`（重試上限取 `child_claim::effective_authorization`，該函式改為 `pub`；`crates/thala-domain/src/child_claim.rs`） | E：沒有對應 AC 的 ship-required integration gate 與有 AC 時行為一致（builder 在跑先等、收取無變更重跑 gate、仍 Fail 回 builder）；F：等待的 job 停滯（逾時＋kill 寬限＋900 秒仍未收取）且重試已達上限時，照原本的 `RetryExhausted` 阻塞，不派 successor；重試上限與 domain 同樣取最新生效授權（sol 對 P10 的審查 F） | sol 對 P9 的靜態審查 E（high）、F（medium），編排者指示（2026-11-19）。不新增 BlockedReason／DecisionKind／InterventionKind／CHECK enum、`ProduceReason`／`Producer`／`WaitingCondition` 變體或 facts 欄位，無 schema／migration，不改 `.thala/gates` 與 protocol／wire；M1～M4 測試不變（§4.15a P10b） | `m5_exit_p10b_*`（5 項）、既有 `m5_exit_p9_*`、`m5_exit_b01_*`、`m5_exit_p7_*`、F-CHD12、`naming_lint` | M5 出關修正包 P10b |
| 85 | 新增 `.thala/gates/hygiene.json`、`.thala/gates/hygiene/run.py`、`.thala/gates/hygiene/thala_hygiene.py`（`.thala/gates` 為 M1～M4 既有目錄；`unit.json`、`integration.json` 不變）；新增 `crates/thala-daemon/tests/m5_exit_p11_hygiene.rs`；M5 測試 `crates/thala-domain/tests/m5_exit_gate_rerun.rs` 新增測試；本規格與 changelog | gate `hygiene@1`（worktree-exec、`ship_required`、evidence 面 `base`／`spec`／`integration_tree`、`implementation_paths` 為 gate 檔與 `hygiene/` 目錄、`required_environment` 含 `package=thala_hygiene` 與三個 cargo 環境變數）；腳本 `thala_hygiene.main` | 新增 ship-required 衛生 gate：依序 `cargo fmt --all -- --check`、`cargo test --workspace --locked --features thala-daemon/test-support --no-run`、`cargo clippy --workspace --all-targets --locked -- -D warnings`；失敗摘要以 `test hygiene/<步驟> <摘要> ... FAILED` 行成為 gate findings；每張範本加一條 hygiene machine_gate AC | R75 #09（test-support 編不過）與 R76 #08／#19（rustfmt 污染）：產品 gate 判 Done 的狀態過不了 repo CI；owner R87 明確授權新增 gate 定義（`.thala/gates` 的唯一例外）。不改 Rust 產品程式碼，無 schema／migration、DecisionKind／InterventionKind／CHECK enum 或任何 enum 變體，不動 protocol／wire；M1～M4 測試不變（§4.15a P11） | `m5_exit_p11_*`（daemon 7 項、domain 3 項）、既有 `m5_t1_g18_real_repo_gates_bootstrap_through_core`、`m5_exit_b01_*`、`m5_exit_p9_*`、`m5_exit_p10b_*`、F-CHD12、`naming_lint` | M5 出關修正包 P11 |
| 86 | `crates/thala-daemon/src/gate_runner.rs`、`crates/thala-daemon/src/wrapper.rs`、`crates/thala-daemon/src/uid_lease.rs`（M1～M4 既有檔）；本規格與 changelog | `gate_runner.rs`：新增 `pub(crate) fn container_cargo_pairs`，`container_cargo_environment` 改為套用它；`wrapper.rs`：`configure_child` 傳給 `configure_job_environment` 的 `extra_environment` 由 `&[]` 改為 `container_cargo_pairs(config.deployment)`，檔尾新增測試子模組 `m5_exit_p12_tests`；`uid_lease.rs`：自 `set_worktree_identity` 抽出私有 `leased_worktree_path`（純重構），新增私有 `reclaim_worktree_build_cache`、`cargo_cachedir_tag_present`、`build_cache_reclaim_root`、`prepare_build_cache_reclaim_root`、`verify_build_cache_reclaim_ancestors`、`build_cache_daemon_uid`、`remove_staged_build_cache`、`sweep_build_cache_reclaim`、`report_cleanup_failure` 與常數 `CARGO_CACHEDIR_TAG_SIGNATURE`、`BUILD_CACHE_RECLAIM_DIR`；`tick` 開頭先 sweep，並把清理失敗的 doctor 紀錄放進回傳值；`recover_one` 加 `doctor` 參數（私有函式），harness-config 清理失敗改經 `report_cleanup_failure`（照舊寫檔，另放進回傳值），在 `set_worktree_identity` 之前加 builder 池的呼叫點（錯誤自行接住）；新增 test-support 掛點 `test_fail_next_build_cache_remove`、`test_fail_next_build_cache_rename`、`test_set_build_cache_trust_boundary`、`test_set_build_cache_daemon_uid`（thread_local）；測試模組新增子模組 `m5_exit_p12` | (a) Container 部署的 agent job 與沒有 runner 的 shell gate 套用 CargoTest gate 同一組 cargo 環境（`CARGO_INCREMENTAL`、`CARGO_PROFILE_DEV_DEBUG`、`CARGO_PROFILE_TEST_DEBUG` 皆為 `0`），擴充 m4 §8.3 環境白名單；Local／Windows 不變。(b) builder 租約釋放前（job 已收取、worktree 交還 Core 之前），把 worktree 內帶 cargo `CACHEDIR.TAG` 簽章的 `target/` 以 rename 搬到 root 管理的待清理區 `/claim/build-cache-reclaim`（worktree root 的上一層，以 mode 0700 建立）再刪除，不跟隨 symlink；搬入與 sweep 前從待清理區上一層一路 lstat 到 `/`，任一層是 symlink、擁有者不是 root 或 daemon、或可被 group／other 寫入就拒用，路徑不是絕對路徑也拒用；待清理區只有 mode 不符時就地修正為 0700 並寫 doctor；每次 tick 開頭 sweep 殘留；rename 失敗不在原地刪；失敗記 doctor `WorktreeCleanupFailed` 並放進 tick 回傳值，不擋租約、不中斷同一輪其他租約。harness-config 清理失敗的紀錄同樣放進回傳值 | owner R96、issue #32 第一項；2026-11-20 正式試跑 builder 自己跑 cargo，target 在 10 分鐘內長到 52G。做法乙（編排者裁決）：不改 `job_environment_values`、`LaunchRecord`／`launch.env` 與任何既有測試的期望值，`docs/m4-spec.md` 不改；sol 審查 F1（doctor 同輪被覆寫）、F2（部分刪除後失去簽章不再續清）與增量審查 H1（待清理區上層可被置換）、M2（建立與 chmod 之間中斷會永久拒用）依編排者裁決修正，不做 fd 錨定；無 schema／migration、DecisionKind／InterventionKind／DoctorKind／CHECK enum 或任何 enum 變體、pub 型別、capability、`RuntimePaths` 欄位，不改 `.thala/gates` 與 protocol／wire（§4.15a P12） | `m5_exit_p12_*`（wrapper 2 項、uid_lease 18 項，含待清理區不影響 exit-gate 孤兒計數、上層驗證、相對路徑拒用與 mode 修復）、既有 `m5_realrh_r39_container_build_and_test_environment_only`、`s11_6_job_env_is_whitelist_only`、`s11_6_lease_accepts_launch_managed_three_component_worktree`、`m5_cdx_cleanup_*`、F-CHD12；`configure_child` 的接線由 RC 彩排讀 agent 行程環境變數確認 | M5 出關修正包 P12 |




**明確不改**（r4 核對）：`thala-domain/src/ports.rs`（`:114` 測試鎖定三個 trait；provider 介面放 thala-daemon）、`decision.rs`（`:224` 對 `ApproveChildClaim` 的回答照舊產生 `ClaimId::from(name)`；`ApproveSpecChange`＋`Disposition` 的新分支由第 71 列授權，既有映射不變）、`workflow.rs`（`ChildClaimDeclaration` 不改；`spec_template` 格式由 `child_claim.rs` 解讀）、`plan.rs`、`judgment.rs`、`thala-store/migrations/0001～0005`、`crates/thala-daemon/Cargo.toml`（r5：`thala-judgment-proxy` 依 `src/bin/` 自動探索；金鑰歸零以 `write_volatile` 手寫，不新增 `zeroize` 依賴）；r6（N2）：`thala-domain/src/forge.rs`（`ForgeResponseKind` 不加變體，issue 的 410 映到既有 `NotFound`）、`thala-domain/src/snapshot.rs`（issue 不進 `SnapshotBody`）、`thala-store/src/facts.rs:3536 forge_etag_has_valid_snapshot`、`thala-store/src/write.rs:4906 record_forge_response`（新入口另立，不改既有函式）。r5：`budget.rs` 由「明確不改」移到第 19 列（m5-owner-23）。

---

## 14. owner 問題與裁決列

「阻擋程度」：**阻擋開跑**＝T1 前必須有答案（多為凍結內容）；**阻擋開工**＝對應 WP 開工或規格定稿前必須有答案（★＝要寫進 schema 或 CHECK）；**阻擋出關**（r2）＝M5 出關前必須有答案，標「owner 必答」者不得依預設推進（r3、r4：目前無此類題目）；**不阻擋**＝可依預設推進、事後追認。「狀態」：已裁決（照裁決寫）／部分裁決（剩餘部分暫定）／**暫定（待 owner 凍結）**。

### 14.1 已裁決與部分裁決

| 編號 | 題 | 裁決（引用 owner-rulings） | 剩餘暫定部分 | 規格落點 |
|---|---|---|---|---|
| m5-owner-1 | Q-A1 cohort 來源 | paulsha-thala 自己；owner 開 ≥12 個與 M5 工作包不重疊的 hardening issue；起算＝凍結檔簽署後提交的第一張 claim，記 RC build-id | 無 | §5.1～§5.4 |
| m5-owner-2 | Q-B2 真實 merge | 容器受管 repo 本機 merge；merge commit 由主 agent 原樣推上 GitHub；token 唯讀；不做 CreatePullRequest／遠端 push | 無 | §8.5、§7.5、§11.1 |
| m5-owner-2 | Q-A17（部分） | token 唯讀 | ~~形式（fine-grained PAT、只授權來源 repo、`sync-creds` 單檔）暫定 (a)~~ r7（m5-owner-33）：改用 owner 既有 gh token，以 `sync-creds` 單檔交付給 daemon（不授予 agent job）；Thala 只做唯讀 GitHub 操作 | §11.1 |
| m5-owner-3 | Q-A12（部分）、Q-B12（部分） | 試跑模型＝pi＋gemini-4-argon、claude haiku、copilot ~~gpt-5.4~~ `mai-code-1.1-flash`（r7，m5-owner-35）；M5 新增 pi Vertex 與 copilot harness | 包絡數值（併 B 稿 Q-D2）、Azure／LiteLLM 仍不做 | §9.4～§9.6 |
| m5-owner-3a | copilot 可用性 | 本月停用非互動；**列為 M5 試跑前置條件**；規格先納入出貨表與 discovery，實跑待啟用 | 未啟用時可否豁免（新題 Q-D13） | §1.4、§9.5 |
| m5-owner-4 | Q-A15、Q-A16 | 接受容器 codex danger-full-access；必須真並行重驗 UID 互不可讀；必修停用遠端 plugin 與第三方 MCP 並驗收無第三方連線 | 驗收前容器 codex 是否停派（Q-D14）；外連驗收證據等級（Q-E6）；r3：驗收範圍與 codex 豁免（Q-E5）已由 m5-owner-5 裁決 | §9.1～§9.3 |
| m5-owner-5（2026-10-22） | Q-E5（m5-owner-4 的驗收範圍） | 縮小範圍：M5 只對試跑實際使用的 harness（pi＋gemini-4-argon、Claude Haiku、Copilot mai-code-1.1-flash）做租約 UID 互不可讀與 job 期間無第三方外連的驗收；容器 codex 的驗收（F-CDX4、F-ISO8 的 codex 部分）整個移到 M6；驗收前容器 codex 停止派工 | 無（「實際使用」依凍結的 `route_version` 判定：`NoCopilot` 豁免時 copilot 不在範圍、維持停派） | §1.2、§1.4、§7.2 (q)、§9.1～§9.3、§15  **歷史裁決：codex 移 M6／不進 M5 的部分已由 m5-owner-69 取代；現行派工閘見 §9.2。** |
| m5-owner-6（2026-10-22） | Q-A3★、Q-E2★、Q-D7 | 逾時一律以 `raw_wall_secs` 判定；最終核准等待與試跑自身用量造成的自動暫停只從 adjusted 欄扣除（單次 ≤12h、總扣除 ≤24h），報表兩欄並列 | 無（Q-D7 (a) 由本裁決涵蓋） | §4.2、§5.6 |
| m5-owner-7 | Q-A4★、Q-E3 | §18.1 主表＋§19A 補充；凍結命令對照表定類，對照不唯一預設計入；「不計入」只限四個具名類，逐筆 owner 簽註 | 命令映射表內容隨凍結檔於 T1 由 owner 簽署（不另列題） | §4.4、§6.1～§6.4 |
| m5-owner-8 | Q-E4 | claim=None 的 break-glass 只列報表、不計入平均介入與零介入率；必須事後開 bug issue（`InterventionFollowUpRecord` 綁 issue），未開 issue 阻擋定稿；該 issue 進入 cohort 時窗依一般規則 | 無（r4 重新設計，§0.10 要點 1） | §4.4、§4.5、§4.13、§6.5、§7.1～§7.3 |
| m5-owner-9 | Q-B8 | `interventions` 表（經 CLI）＋獨立稽核來源交叉比對（ops hash 鏈、witness、變更稽核觸發器） | 無 | §6 |
| m5-owner-10 | Q-D9 | 接受偵測級證據，出關報告寫「在偵測能力內為 0」並列已知偵測缺口 | 無 | §7.5、§16 |
| m5-owner-11 | Q-B7、Q-E9 | 每訂閱並行上限＝min（daemon 設定，所有執行中 claim 授權值的最小值） | 數值仍依 Q-A10（阻擋開跑） | §8.2 |
| m5-owner-12 | Q-E8★ | 注入類 claim 一律對 `m5-inject`，store 層 target 白名單強制；`m5-trial` 禁止被 advance-target 移動 | 無 | §5.9、§8.7 |
| m5-owner-13 | Q-B3 | 子 claim 由 **Core 自動建立**；parent 關係、預算與授權繼承在規格明定；屬 Q-D2 授權範圍 | 授權範本的 allowance 數值（Q-F1，新題） | §4.3a、§11.2、§13.5 |
| m5-owner-14 | Q-B4 | daemon 內建 JEV（System One）client；金鑰留 host、外部唯讀掛入（不進 image、log、argv）；容器對 JEV 端點外連白名單 | 費用與速率上限、成本是否進 X7（Q-F2、Q-F3，新題） | §4.11a、§9.3、§10.3、§10.5 |
| m5-owner-15 | Q-B5、Q-B6 | tier 表放 daemon 設定（容器啟用、Local 停用、試跑前凍結）；quality 由 reviewer 選填，未填記缺失、不默認通過 | tier 數值仍依 Q-D3（阻擋開跑） | §10.1、§10.4 |
| m5-owner-16 | Q-B10 | research multi-producer→integrate、generate/select、pairwise 各一例；Blob 補到能完成、缺口太大退回 Git 並記偏差；決策模型可抽換（judgment provider 抽象） | 無 | §10.5、§11.2 |
| m5-owner-17 | Q-D1 | Authorization 加 `measurement_freeze` digest（additive）；凍結內容存 `measurement_freezes`；無凍結 digest 的授權不得用於 cohort | 無 | §4.2、§5.1 |
| m5-owner-18 | Q-D2 | 授權 §13.5 逐處列出的既有檔變更（含 `next_step.rs` 的上限 min 語意、tier 規則、Core 自動建立子 claim 推導）；每處有對應測試、不改 M1～M4 測試期望；未列者凍結 | 無 | §13.5 |
| m5-owner-19 | Q-D4 | `schema_compat` (6,6,6)；M4 binary 遇 v6 判 TooNew；rollback 到 M4 image 須還原備份 | 無 | §4.13 |
| m5-owner-20（r5） | r4 解讀 C-14（不計題數） | P3 只管提交前的準備階段；Core 只在已提交、已授權且父授權含 allowance 的父 claim 內自動建立子 claim | 無 | §0.4 C-14、§11.2 第 1 點 |
| m5-owner-21（r5） | r4 解讀 C-15（不計題數） | 「補 bug claim」以開 bug issue 並讀回驗證存在實現；是否納入 cohort 依一般規則 | 作者白名單與讀回新鮮度數值（Q-F4，新題） | §0.4 C-15、§6.5、§11.1 第 5 點 |
| m5-owner-22（r5） | O-2 | JEV 外連以容器內 CONNECT 代理強制；host 寫死、嚴格 URL 解析；host 端事後偵測；報告寫明防程式錯誤、不防惡意 root | 無 | §10.5、§10.6、§9.3、§16 |
| m5-owner-23（r5） | O-4 | 授權修改 `budget.rs`（additive）：hold 類 reservation、完整轉移表、Overspend 檢查與單元測試；子樹全部 settle／release 後才退回；不改既有 budget 測試期望 | 無 | §4.3b、§11.2、§13.5 第 19 列 |
| m5-owner-24（r5） | O-3 | 每個決策點只送型別化欄位白名單；送前跑與 shadow export 相同的機密／路徑掃描，命中即不送並記缺失 | 白名單版本隨凍結（`judgment_outbound_revision`） | §4.11a、§10.5 第 5 點 |
| m5-owner-25（r5） | O-1 | 不加門檻；維持 m5-owner-8（只列報表、不計入、必開 issue），靠報表分布揭露 | 無 | §6.5 第 1、6 點 |
| m5-owner-26（r5） | O-5 | approve 即以授權變更為父授權補只涵蓋該子名稱的 allowance（數值 ≤ 凍結上限），Core 接著自動建立 | 上限數值併入 Q-F1 | §11.2 第 2 點 |

### 14.2 scope §5 其餘題目（依建議預設寫入，暫定；r4：Q-A3、Q-A4、Q-B3～Q-B8、Q-B10 已裁決，標於列內）

| 題 | 問題（摘要） | 選項 | 建議預設（本規格採用） | 阻擋程度 | 最晚裁決點 |
|---|---|---|---|---|---|
| Q-A2 | cohort 組成、分母、work item 併合、撤回 | (a) 只含 development，覆蓋樣本另列；(b) 時窗內全進分母；(c) 全進但分開報 | (a)，以 **lane** 實現（預設納入、排除先登記，S-01）；分母以 work item 計；reject＝未交付；撤回沿用 `--reason` | 已裁決 m5-owner-41 | T1 |
| Q-A3★ | 48 小時時鐘的起訖與等待扣除 | (a) 不扣；(b) 扣 final approval 等待；(c) 扣所有等待 | **已裁決 m5-owner-6**：(b) 只進 adjusted 欄（與 Q-E2 合併），逾時以 raw 判定 | 已裁決 | — |
| Q-A4★ | 介入分類表 | (a) R4 母表＋§19A 補充；(b) 只 R4；(c) 只 §19A | **已裁決 m5-owner-7**：(a)，九計入＋四不計入皆記錄、灰區表 §6.3、每次動作計數 | 已裁決 | — |
| Q-A5 | 對照組作法 | (a) 同 issue 配對；(b) 相鄰 issue 依大小配對；(c) 歷史基準 | r7 已裁決 m5-owner-42：(b) 相鄰 issue 依大小配對（仍用一次性容器 pair-run） | 已裁決 | T1 |
| Q-A6 | 品質評分與 merge 成功率定義 | (a) 分項二元；(b) 加權；(c) 人工評等 | r7 已裁決 m5-owner-44：(a) 分項報告，取消回歸觀察期 | 已裁決 | T1 |
| Q-A7 | 成本正規化與門檻 | (a) 牌價折算、價格表凍結；(b) 只比 token；(c) 只比實付 | r7 已裁決 m5-owner-45：(a) 牌價折算、價格表凍結，≤1.5×，同列 M6 <1.0× | 已裁決 | T1 |
| Q-A8 | 報表統計定義與保存 | (a) nearest-rank、ceil、`docs/m5-exit/`＋SQLite；(b) N<10 不報 p90 | r7 已裁決 m5-owner-46：逐筆列值＋平均＋最差一筆，不報 p90；docs/m5-exit/＋SQLite | 已裁決 | T1 |
| Q-A9 | 3+ 並行如何認定 | (a) ≥3 active job ≥30 分；(b) 任一非終態；(c) 刻意投放 | r7 已裁決 m5-owner-47：(a)＋探針 0 違規認證；自然不足時以 coverage lane 刻意投放補足 | 已裁決 | T1 |
| Q-A10 | 全域與每訂閱上限數值 | (a) 全域 4、每訂閱 2；(b) 全域 3、每訂閱 3；(a′) B 稿：全域 4、claude 3、pi 受 per-provider 限制；(b′)（r2，finding 18）全域 4、認證門檻仍 3 | (b)（scope 預設，S-29）＋r2 空檔容忍 300 秒；per_provider 暫定 vertex 2、anthropic 3；owner 模型組合下可改 (a)、(a′) 或 (b′) | 已裁決 m5-owner-48：(b′) 全域 4、每訂閱 3、vertex 2、anthropic 3、認證門檻 3，並納入 TPM／RPM（§9.7 r7） | T1 |
| Q-A11 | 注入與 cohort 的關係 | (a) 專用 claim 不進 cohort；(b) 疊加；(c) 部分疊加 | (a)；C9 只對 fixture legacy；INJ-02／03／04 只在無 cohort active 時（Q-D12） | 已裁決 m5-owner-49：(a) |  T1 |
| Q-A12（剩餘） | 試跑額度上限與耗盡處置 | (a) 定總額度上限；(b) 耗盡即暫停計逾時候選；(c) 付費加額 | (a)：claude 週額度 60%、pi Anthropic 月 budget 50%、**Vertex kilo_tokens 與 copilot requests 由 owner 填（無預設）**、單張 24 job、對照組同池；耗盡＝暫停（§9.6） | 阻擋開跑 | T1 |
| Q-A13 | X3 四個「＝0」的口徑 | (a) 實跑計數＋fixture；(b) 只看 fixture | (a)，直接救援另加 witness 與 ops 稽核（§7.5） | 已裁決 m5-owner-50：(a) | T1 |
| Q-A14 | PASS 判定者與出關紀錄 | (a) owner 簽核＋不同 harness 審查者；(b) 主 agent 自判 | 已裁決 m5-owner-51：(a)，owner 簽核一律批次 | T1 |
| Q-A17（剩餘） | token 形式 | (a) fine-grained PAT；(b) gh OAuth 匯出；(c) GitHub App | (a)，唯讀、只授權來源 repo、`sync-creds` 單檔 | 阻擋開跑 | T1 |
| Q-A18 | GC 讀回在哪裡跑 | (a) drain 後在容器受管 repo；(b) 複本；(c) 只 fixture | 已裁決 m5-owner-52：(a)，先備份、白名單 exec-root，排在兩個 cohort claim 之間 | T1 |
| Q-B1 | M4 PR 與 M5 分支時序（r2：連帶決定 cohort 的 base） | (a) 先完成 M4 PR 再分 `feature/m5-core`；(b) 平行 | (a)；不論 (a)／(b)，cohort target 一律是從 RC source commit 切出的 `m5-trial`（Q-E1），不是 main | **阻擋開跑**（r2 改判，finding 1：M4 未進 main，base 不定則 issue 是否可重現、bypass audit 的 target 都不定） | T1（分支基準在 M5 開工時即須確定） |
| Q-B3 | 子 claim 如何產生 | (a) 主 agent 手動提交＋parent；(b) Core 自動建立 | **已裁決 m5-owner-13**：(b) Core 自動建立（與 r3 建議 (a) 不同；r4 重新設計：§4.3a、§11.2、§13.5 第 3～8 列） | 已裁決 | — |
| Q-B4 | JEV shadow 實作方式 | (a) daemon 記輸入、host 離線評估；(b) 內建 client；(c) 只記輸入 | **已裁決 m5-owner-14**：(b) daemon 內建 JEV client，金鑰外部唯讀掛入、外連白名單（與 r3 建議 (a) 不同；r4 重新設計：§4.11a、§10.3、§10.5） | 已裁決 | — |
| Q-B5 | tier 表與規則落點 | (a) daemon 設定；(b) 授權加欄；(c) 兩者 | **已裁決 m5-owner-15**：(a)，容器預設啟用、Local 停用、試跑前凍結 | 已裁決 | — |
| Q-B6 | first-review quality 由誰評 | (a) reviewer 選填 quality；(b) 另派 scorer；(c) 人工 | **已裁決 m5-owner-15**：(a)，未填記缺失、不默認通過（F-RQ8） | 已裁決 | — |
| Q-B7 | 上限語意 | (a) min（設定，派工那張 claim 的授權）；(b) min（設定，所有 active claim 授權最小值）；(c) 現狀 | **已裁決 m5-owner-11**：(b)，含 per_provider | 已裁決 | — |
| Q-B8 | 介入記錄載體 | (a) `interventions` 表＋CLI；(b) repo 外 JSON | **已裁決 m5-owner-9**：(a)＋ops 稽核與 witness 交叉比對 | 已裁決 | — |
| Q-B9 | 對照組資料放哪 | (a) JSON schema＋腳本、不入 DB；(b) 入 DB | (a) | 不阻擋 | 規格定稿 |
| Q-B10 | research／select／pairwise 最低要求 | (a) 各一例、Blob 補到能完成；(b) 只用 Git candidate | **已裁決 m5-owner-16**：(a) research、generate/select、pairwise 各一例，缺口太大退回 Git 並記偏差；另要求決策模型可抽換（§10.5） | 已裁決 | — |
| Q-B11 | O-27 SIGTERM 語意 | (a) 維持；(b) 持久 Drain gate | (a) | 不阻擋 | 規格定稿 |
| Q-B12（剩餘） | pi Azure／LiteLLM | (a) 不做；(b) 做 | (a) | 不阻擋 | 規格定稿 |
| Q-B13 | 開發期模型路由與付費上限 | (a) Claude 實作、gemini＋Opus 審查；(b) 等 codex；(c) 只寫規格 | (a)＋(c)；對抗審查 gpt-6.1-sol 優先（owner 10-16），額度不足改 Opus／argon，付費上限待 owner | 不阻擋 | M5 開工 |
| Q-B14 | 無專屬出關條件的範圍項 | (a) 規格層斷言、三態；(b) 只依 X | (a)（§1.2） | 不阻擋 | 規格定稿 |
| Q-C1 | W-1 去向 | (a) M6 前置；(b) M7；(c) owner 指定 | (a) | 不阻擋 | M5 出關報告 |
| Q-C2 | claim budget 改 token 單位 | (a) 維持；(b) M5 改 | (a) | 不阻擋 | M7 |
| Q-C3 | weekly／5h TTL 拆分 | (a) 只量測；(b) 修 | (a) | 不阻擋 | M5 出關 |
| Q-C4 | store 寫入上限改延後重試 | (a) hardening 另列；(b) M5 做 | (a)（可作 cohort issue 候選） | 不阻擋 | 規格定稿 |
| Q-C5 | candidate ref 到期掃描與 JEV 引用查詢 | (a) M5 後；(b) M5 | (a)；到期回收部分由 owner R62（2026-11-17）改在 M5 實作（§11.4 第 5 點），JEV 引用查詢仍為 (a) | 不阻擋 | M6 前 |
| Q-C6 | opaque token 偵測、憑證輪換失效 | (a) 只量測；(b) 補強 | (a) | 不阻擋 | M5 出關 |
| Q-C7 | O-30 docker API 結構隔離 | (a) 維持偵測式；(b) 升級 | (a) | 不阻擋 | M6 前 |
| Q-C8 | J8-N5／N6 rollback 紀錄 | (a) 評估後視情況修；(b) 不修 | (a) | 不阻擋 | M5 出關 |
| Q-C9 | 不穩定測試何時處理 | (a) M5 開工前獨立包；(b) 併入各包 | (a)（WP-F） | 不阻擋 | M5 開工 |
| Q-C10 | 條件式項開包門檻 | (a) 重現一次即開包；(b) 出關前統一評估 | (a) | 不阻擋 | 試跑中 |

### 14.3 兩稿新增的 owner 問題（去重後重編 Q-D1～Q-D14；暫定；r4：Q-D1、Q-D2、Q-D4、Q-D7、Q-D9 已裁決，標於列內）

編號對照：A 稿 Q-D1→Q-D1、Q-D2→Q-D2、Q-D3＋B 稿 Q-D1→Q-D3、A 稿 Q-D4→Q-D4、A 稿 Q-D5＋B 稿 Q-D5→Q-D5、A 稿 Q-D6＋B 稿 Q-D8→Q-D6、B 稿 Q-D2→併入 Q-A12 剩餘（不另編）、B 稿 Q-D3→Q-D7、Q-D4→Q-D8、Q-D6→Q-D9、Q-D7→Q-D10、Q-D9→Q-D11、Q-D10→Q-D12；綜合新增 Q-D13、Q-D14。

| 題 | 問題 | 選項 | 建議預設（本規格採用） | 阻擋程度 | 最晚裁決點 |
|---|---|---|---|---|---|
| Q-D1 | 量測凍結如何「寫進授權」（L2323、L2858） | (a) `Authorization.measurement_freeze` additive digest＋`measurement_freezes` 存內容；(b) 只存 DB、不動授權；(c) owner 書面授權即可 | **已裁決 m5-owner-17**：(a)；無凍結 digest 的授權不得用於 cohort | 已裁決 | — |
| Q-D2 | 授權 §13.5 列出的 M1～M4 既有檔變更 | (a) 授權；(b) 只授權部分 | **已裁決 m5-owner-18**：(a)，限 §13.5 逐處列出者、每處有測試、不改 M1～M4 測試期望 | 已裁決 | — |
| Q-D3 | tier 表數值、相對順序與 evidence（haiku、gemini-4-argon、sonnet、mai-code-1.1-flash 的 rank；無 copilot 時 haiku builder 的 reviewer 是誰） | (a) §4.10 佔位表、owner 以 evidence 取代；(b) owner 另給表 | (a) 佔位，T1 前替換；若 argon 不高於 haiku 則須允許 sonnet 作 reviewer | 已裁決 m5-owner-63：Tier1 haiku／mai-code、Tier2 argon、Tier3 sonnet（reviewer），OwnerAssignment＋patchmud 輔證 | T1（規則實作不受影響） |
| Q-D4 | `schema_compat` 的 min_reader | (a) (6,6,6)：M4 binary 不得讀 v6；(b) (6,5,6) 允許舊讀 | **已裁決 m5-owner-19**：(a)；rollback 到 M4 image 須還原備份 | 已裁決 | — |
| Q-D5 | break-glass「反覆發生」的次數門檻 | (a) cohort 內 ≥2 次；(b) ≥3 次；(c) 任一次 | (a)（寫進凍結） | 不阻擋 | T1 |
| Q-D6 | Vertex 認證形式（API key／服務帳號 JSON）、project／location；「pi 的 argon」＝pi 經 Vertex 用 gemini-4-argon 的解讀；copilot 憑證交付來源 | (a) 依 SP2／SP3 結論、檔案交付、與 forge token 分開；(b) owner 指定 | r7 已裁決 m5-owner-40（見 owner-31／34） | 已裁決 | WP9 開工確認解讀；T1 前提供憑證 |
| Q-D7 | 暫停時鐘：`TrialSuspended` 期間是否扣 wall time（與 R3 的張力） | (a) `ExcludeSuspended`，報表另列暫停時數；(b) `CountSuspended`，同時給更大的包絡 | **已裁決（m5-owner-6 涵蓋）**：(a)，且只扣試跑自身用量的自動暫停、只進 adjusted 欄 | 已裁決 | — |
| Q-D8 | RC 缺陷 bug claim 是否進 cohort；以 `rc_defect_added` 追加 issue 是否可接受 | (a) 進 cohort、可追加；(b) 另開 lane 排除 | 已裁決 m5-owner-53：(a) |  T1 |
| Q-D9 | 稽核來源的信任邊界：是否接受 host `ops.jsonl`（誤漏級）與 witness（偵測級）作為 X3 證據 | (a) 接受，出關報告明寫「在偵測能力內為 0」；(b) 要求防竄改來源 | **已裁決 m5-owner-10**：(a)，並列已知偵測缺口 | 已裁決 | — |
| Q-D10 | skip 與 lane 的數量上限 | (a) skip ≤2、coverage ≤6、fault_injection ≤14；(a′)（r2）skip ≤1 且每筆 owner 簽註、lane 開啟需 owner 簽註；(b) owner 另訂 | r2 改採 (a′)（finding 10；寫進凍結） | 不阻擋 | T1 |
| Q-D11 | T0 彩排是否為硬閘 | (a) 是；(b) 否 | (a) | 不阻擋 | 規格定稿 |
| Q-D12 | INJ-02／03／04 只在無 cohort active claim 時執行，接受 T3 因此延後 | (a) 接受；(b) 允許與 cohort 重疊 | (a) | 不阻擋 | T3 前 |
| Q-D13 | m5-owner-3a 字面「列為試跑前置條件」：copilot 未啟用時 T1 是否可在 owner 明示豁免下以 `NoCopilot` 路由起算 | (a) 不豁免：等 owner 啟用並通過 F-COP8 才起算；(b) 允許豁免，凍結 `NoCopilot`、試跑中不得切換；(c) 起算後再啟用則只用於覆蓋樣本 | r7 已裁決 m5-owner-39：(b)，另取消 §10.2 第 6 點 (c) 的整體暫停 | 已裁決 | T1 |
| Q-D14 | m5-owner-4 的驗收時點：F-CDX4 未有實機證據前，容器部署 codex 是否 `dispatch_enabled=false` | (a) 停派至 F-CDX4 通過；(b) 照常可派，出關報告註記 | (a)（S-32；codex 不在試跑模型內，不影響試跑）；r3：m5-owner-5 已明定「驗收前容器 codex 停止派工」，本題 (a) 實質已由該裁決確認，驗收時點改為 M6  **現行（實作期修訂，m5-owner-69）：移 M6／不進 M5 的部分已取代；WP18 在 M5 RC 驗收三項全過並登記才啟用，未過回原路由並回報 owner，詳 §9.2。**| 不阻擋 | 規格定稿 |

### 14.3b r1 對抗審查新增的 owner 問題（Q-E1～Q-E10；依編排者處置說明寫入暫定預設；r4：Q-E2、Q-E3、Q-E4、Q-E8、Q-E9 已裁決，標於列內）

| 題 | 問題（finding） | 選項 | 建議預設（本規格採用） | 阻擋程度 | 最晚裁決點 |
|---|---|---|---|---|---|
| Q-E1 | cohort 的 target 分支、base commit 與證據去處（#1、#2） | (a) 從 RC commit 切出專用 trial 分支 `m5-trial`、證據走獨立分支 `m5-evidence`、`m5-trial` 設保護只接受 Thala merge 的原樣推送；(b) 等 M4 進 main 後以 main 為 target；(c) 以 `feature/m5-core` 為 target | 已裁決 m5-owner-54：(a) 三分支分離，`m5-trial` 不設 GitHub 分支保護、以 X3 bypass-audit 把關 | 已裁決 | T1（分支須在凍結前建立） |
| Q-E2★ | 48 小時時鐘的判定口徑（#8） | (a) Timeout 一律以 `raw_wall_secs` 判定，扣除只進 adjusted 欄（單次等待上限 12h、總扣除上限 24h、只扣試跑自身用量的自動暫停）；(b) 維持以扣除後時間判定，但加上限與簽註 | **已裁決 m5-owner-6**：(a)，數值 12h／24h 定案 | 已裁決 | — |
| Q-E3 | 未分類 ops 動作如何定類（#4、#5） | (a) 凍結命令映射表決定候選、映射不唯一預設計入、人工不計入只限四個具名類且需 owner 簽註、報表列出所有不計入 op-id；(b) 主 agent 自由分類 | **已裁決 m5-owner-7**：(a)；映射表內容隨凍結檔於 T1 簽署 | 已裁決 | — |
| Q-E4 | claim=None 的 break-glass 如何計入（#6） | (a) 綁定當下有未結案 cohort claim 的全部 item（各＋1）；無則列 unattributed、計入平均並自零介入率分子扣除；(b) 只列報表、不計 | **已裁決 m5-owner-8**：(b) 只列報表不計入，且必須事後開 bug issue（follow-up 綁 issue），未開阻擋定稿（與 r3 建議 (a) 不同；r4 重新設計：§6.5） | 已裁決 | — |
| Q-E5 | codex 驗收（F-CDX4、F-ISO8）能否在 codex 額度無法取得時豁免（#13） | r2 選項：(a) 列為 M5 出關硬條件，只有 owner 書面豁免可降級；(b) 等待 codex 額度、不豁免；(c) 縮小驗收範圍 | **已裁決 m5-owner-5（2026-10-22）**：縮小範圍——M5 只對試跑實際使用的 harness（pi＋gemini-4-argon、Claude Haiku、Copilot mai-code-1.1-flash）驗 UID 互不可讀與無第三方外連；容器 codex 驗收整個移 M6；驗收前容器 codex 停派（落點 §9.1～§9.3、§7.2 (q)、§15）  **現行（實作期修訂，m5-owner-69）：移 M6／不進 M5 的部分已取代；WP18 在 M5 RC 驗收三項全過並登記才啟用，未過回原路由並回報 owner，詳 §9.2。**| 已裁決 | — |
| Q-E6 | 「無第三方連線」的證據等級（#12） | (a) host 端 conntrack 事件＋SNI／DNS 摘要為必要證據，取樣器為輔助；(b) 取樣器為必要、host 端為交叉（綜合稿作法） | 已裁決 m5-owner-55：(a)（SP5 已證實可行；QUIC 以 DNS 名對應） | 已裁決 | T1 |
| Q-E7 | copilot 與 Vertex 憑證的範圍（#16） | (a) copilot 用 fine-grained PAT 只開 Copilot Requests、不與 owner 日常身分共用；Vertex 用專屬服務帳號只授 `aiplatform.user`；(b) owner 另訂 | r7 已裁決：Vertex 用 express API key（m5-owner-31）；copilot 沿用 owner 既有登入，preflight 只驗存在且可非互動呼叫（m5-owner-34） | ~~阻擋開跑~~ 已裁決 | T1（WP9／WP11 實作形狀檢查前確認） |
| Q-E8★ | 注入類 claim 的 target（#3） | (a) 專用 `m5-inject` 分支、store 層 target 白名單、`advance-target` 拒絕 trial；(b) 專用 fixture repo（需 N1 的多 repo 能力，M5 不做） | **已裁決 m5-owner-12**：(a) | 已裁決 | — |
| Q-E9 | Q-B7 的上限語意（#17） | (a) min（設定，派工那張 claim 授權）；(b) min（設定，所有 active claim 授權最小值） | **已裁決 m5-owner-11**：(b) | 已裁決 | — |
| Q-E10 | 試跑中 hot upgrade 的出關證據（#21） | (a) 每次 hot upgrade 後在新 build 重跑凍結的 F-RC1 必要子集（C4 parity、F-SEC2、探針與取樣器 smoke），報表依 build 分組，出關要求最後一個 build 通過；(b) 試跑中禁止 hot upgrade（任何修正＝作廢） | 已裁決 m5-owner-56：(a)（子集清單寫進凍結，隨 T1 前批次簽核） | 已裁決 | T1 |

### 14.3c r4 重新設計新增的 owner 問題（Q-F1～Q-F3；依建議預設寫入，暫定）

| 題 | 問題 | 選項 | 建議預設（本規格採用） | 阻擋程度 | 最晚裁決點 |
|---|---|---|---|---|---|
| Q-F1 | 子 claim 自動建立的數值（m5-owner-13）：授權範本的 `child_claim_allowance`（允許名稱、每子 budget、合計上限、`max_children`） | (a) cohort 授權範本 None（cohort 用內建 `SatisfyUntilDone`，原本無子宣告；若出現 `ApproveChildClaim`，核准後也因無預算數字而阻擋，回答依映射表預設計入）；coverage research 範本：`allowed_children`＝宣告的 producer 名稱、每子＝父 claim budget 的 30%、合計 90%、`max_children` 4；(b) owner 另訂 | (a)；r5（m5-owner-26）：另需凍結的 `child_allowance_cap`（approve 補 allowance 的上限；暫定與 coverage 範本同值：每子＝父 claim budget 的 30%，以 T1 時的授權範本換算為 Units） | 已裁決 m5-owner-57：(a) | T1（隨授權範本由 owner 確認） |
| Q-F2 | JEV 呼叫的費用與速率上限、金鑰形式（m5-owner-14） | (a) `max_calls_per_hour` 120、`monthly_cost_cap_micros` 由 owner 填（無預設，0＝不呼叫）、`per_call_upper_bound_micros` 依 SP6 的單價推算；金鑰為 owner 的 TypeSafe API key，經 `sync-creds --harness jev` 單檔交付、不與 host 其他工具共用環境檔；(b) owner 另訂 | (a)；r5：金鑰形狀限 `[A-Za-z0-9._~+/=-]{16,512}`（finding 17）；上限缺欄或 0 → provider 不註冊（finding 23）；月份＝UTC 日曆月 | 已裁決 m5-owner-58：月費用暫不設上限（設定須明示 unlimited，缺欄仍不註冊）；max_calls_per_hour 120 保留為失控保護；正式開工後依總用量再訂 | 已裁決 |
| Q-F3 | judgment provider 成本是否進 X7 成本比 | (a) 不進判定比值，另列 `judgment_provider_cost_micros` 並同列含此項的比值；(b) 進判定比值 | (a)（shadow 不影響派工，是 M5 量測負擔，對照臂沒有對應成本） | 已裁決 m5-owner-59：(a) | T1（寫進凍結的成本口徑） |
| Q-F4 | r5：follow-up issue 讀回的作者白名單、讀回新鮮度、break-glass 事件間隔（m5-owner-21；finding 4、6、7） | (a) `follow_up_issue_authors`＝owner 的 GitHub 帳號（主 agent 以 owner 身分開 issue）；`follow_up_check_max_age_secs` 86 400；`break_glass_event_gap_secs` 1 800；(b) owner 另訂 | (a)；r6（N3）：列入 T1 前置欄；J13 第 18 項與 `freeze install` (m) 機械檢查「白名單非空、形狀合格、兩個數值在範圍內」（F-PRE7），留空不能開跑 | 已裁決 m5-owner-60：(a)，authors＝hamanpaul；agent 產生的 issue／comment 須註明 agent 與模型 | T1（寫進凍結內容） |

**計數**（r4）：§14 共 69 題（scope 42＋兩稿新增 14＋r1 審查新增 10＋r4 新增 3）。r4：r3 的 18 題「阻擋開工」全部由 m5-owner-6～19 裁決，Q-D7（阻擋開跑）由 m5-owner-6 涵蓋；「已裁決」欄 24 題（含部分裁決、剩餘併入 Q-D14 的 Q-A16）；另有部分裁決 3 題以剩餘部分留在原阻擋類別（Q-A12、Q-A17 阻擋開跑，Q-B12 不阻擋）；未裁決 45 題：阻擋開跑 25、阻擋開工 0、阻擋出關 0、不阻擋 20。以下為 r3 的原計數，保留為歷史：§14 共 66 題（scope 42＋兩稿新增 14＋r1 審查新增 10）。完全裁決 4 題（Q-A1、Q-A15、Q-B2；r3：Q-E5 由 m5-owner-5 裁決）；部分裁決 4 題（Q-A12、Q-A16、Q-A17、Q-B12），其中 Q-A16 的剩餘部分由 Q-D14 承接（驗收範圍部分已由 m5-owner-5 定）；其餘 58 題暫定。依阻擋程度的機械清點見 §14.4：阻擋開跑 23 題、阻擋開工 18 題（含 ★ 4 題）、阻擋出關 0 題（r3：原唯一一題 Q-E5 已裁決）、不阻擋 20 題、已裁決 5 題。r2 改判：Q-B1 由不阻擋改為阻擋開跑；Q-B7 預設由 (a) 改為 (b)；Q-D10 預設改 (a′)。

### 14.3d r4 對抗審查的 owner 判斷項（O-1～O-6；r5 全部處置）

| 項 | 問題（`review-r4-findings.md`） | 處置 | 狀態 |
|---|---|---|---|
| O-1 | claim=None break-glass 是否加簽註或證據門檻（finding 5） | m5-owner-25：不加門檻；報表另列 `unattributed_non_direct` 揭露分布 | 已裁決 |
| O-2 | JEV 外連白名單的強制程度（finding 15） | m5-owner-22：容器內 CONNECT 代理強制＋host 寫死＋嚴格解析＋host 端偵測（§10.6） | 已裁決 |
| O-3 | 外送 JEV 資料範圍（finding 25） | m5-owner-24：型別化欄位白名單＋送前掃描（`JudgmentOutboundRecord`） | 已裁決 |
| O-4 | 子預算超支時序與 `budget.rs` 授權（finding 1、2） | m5-owner-23：`budget.rs` hold 類 reservation（§4.3b、§13.5 第 19 列） | 已裁決 |
| O-5 | 無 allowance 時 approve 子 claim 的行為（finding 12） | m5-owner-26：approve 即補只涵蓋該名稱的 allowance | 已裁決 |
| O-6 | Q-F1／Q-F2 的數值 | 不是新題，仍為 Q-F1、Q-F2（阻擋開跑，T1 前） | 未裁決（併 Q-F1／Q-F2） |

**計數**（r5）：§14 共 75 題（r4 的 69＋r5 新增 Q-F4＋O-1～O-5 五題；O-6 併入既有 Q-F1／Q-F2 不另計；m5-owner-20／21 是解讀確認，不計題數）。已裁決 29 題（r4 的 24＋O-1～O-5）；未裁決 46 題：**阻擋開跑 26**（r4 的 25＋Q-F4）、阻擋開工 0、阻擋出關 0、不阻擋 20。r4 計數保留於上方作歷史。

### 14.3e r7 owner 裁決（2026-10-26；m5-owner-33～63；阻擋開跑題全數裁決）

r7b（2026-10-26）：補錄 10-22～10-23 已裁決、先前只記在編排者紀錄的 m5-owner-27～32。r7c（2026-10-29）：追加 m5-owner-64（WP16 子 claim 結案與多子輸入；契約追補見 §4.15a WP16）。

| 編號 | 日期 | 題目 | 裁決 |
|---|---|---|---|
| m5-owner-27 | 2026-10-22 | Q-B1 M4 PR 與 M5 分支時序 | 採 (b) 平行：依 owner 指示「M4 上PR後等CI綠一樣派subagent修正PR 的github review後merge. 你這邊不用等，一樣多線繼續往下開發。」`feature/m5-core` 自 `feature/m4-core`（16662a7）切出；cohort target 仍依規格為 RC source commit 切出的 `m5-trial`（Q-E1）。M4 PR 若再有修正，合併回 feature/m5-core |
| m5-owner-28 | 2026-10-22 | SP6 最小 JEV 真呼叫 | 核可：至多 3 次最小呼叫（payload 不含 repo 內容），費用上限 0.001 美元；結果寫入 docs/m5-spikes.md 作 F-JPV5／F-JPV11 預期值 |
| m5-owner-29 | 2026-10-22 | JEV 模型版本（shadow） | 維持 `jev-latest` 別名，報表依回覆的 `model` 欄位分群（不在凍結檔釘具體版本） |
| m5-owner-30 | 2026-10-22 | SP5 host 外連擷取權限 | 授權編排者以 sudo 安裝 conntrack、tcpdump，並於試跑期間以 sudo 執行擷取（限 docker0／eth0）；此授權僅限這兩項，不擴及其他 sudo 操作 |
| m5-owner-31 | 2026-10-23 | WP9 Vertex 憑證形式 | 兩種都支援（express API key `GOOGLE_CLOUD_API_KEY` 與專屬服務帳號 JSON）；試跑先用 express API key。偏離規格 Q-E7(a) 預設，記 §14.6 |
| m5-owner-32 | 2026-10-23 | WP11 copilot prompt 傳遞 | 接受 `-p <prompt>` 經 argv（容器內同 UID 程序可見），放寬 I-CP2，記 §14.6 偏差 |
| m5-owner-33 | 2026-10-26 | 容器內 GitHub token 形式（m5-owner-2「token 唯讀」、Q-A17） | 採 (b)：直接用 owner 既有 gh 登入的 token 交付容器，不另開 fine-grained 唯讀 PAT。owner 原話：「這不是規格偏離，是沒必要多開gh token，這題跟以前的system user 一樣，過度設計了。」→ 修訂 m5-owner-2 的「token 唯讀」子句（不記 §14.6 偏差）；Thala 仍只做唯讀 GitHub 操作（不做 CreatePullRequest／遠端 push 不變），token 只交給 daemon 的 forge 讀取、不授予 agent job；preflight 只驗可讀 issue（issues:read 可達），不驗 token 範圍上限 |
| m5-owner-34 | 2026-10-26 | copilot 憑證範圍（Q-E7 copilot 部分） | 採 (a)：沿用 owner 目前的 copilot 登入（本人 Copilot 訂閱），不另開 fine-grained PAT；憑證只授予 copilot job（F-COP6 不變）；preflight `CredentialScope` 對 copilot 改為只驗「憑證存在且可非互動呼叫」，不驗範圍。比照 m5-owner-33，不記 §14.6 偏差 |
| m5-owner-35 | 2026-10-26 | copilot 試跑模型（修訂 m5-owner-3 的 copilot gpt-5.4） | 改用 `mai-code-1.1-flash`（copilot CLI 1.0.92 model id 小寫；owner：「你說的那些模型我的訂閱都不能用」）。實測 `copilot -p … --model mai-code-1.1-flash` rc=0、0.25 premium。gpt-5.4 已不在 copilot 模型清單。全規格、出貨表、adapter、fake、domain tier 表與測試的 gpt-5.4 一律改此 id；copilot harness＋此模型須先補 patchmud adapter 跑 --pilot 才能進 JEV／凍結路由 |
| m5-owner-36 | 2026-10-26 | Q-D3 tier 表 | 採 (a)：tier 依 patchmud pilot 平均分排定（evidence_source＝`PatchMud`），claude sonnet 5.5 加入試跑 roster 只當 reviewer（先補 claude harness 的 pilot）；copilot＋mai-code-1.1-flash 與 pi＋argon 重評完成後由編排者提具體 tier 表給 owner 過目再入凍結。owner：「pi＋argon 看能不能重評，比haiku低我還滿難以想像的。評完後走a」（10-22 pi＋argon 77.9：2 題撞 600 秒牆鐘預算截斷、1 題 Vertex 404，完成的 3 題 92.5～94.3） |
| m5-owner-37 | 2026-10-26 | WP7：m5-owner-11 與 M3 測試 c3_1338 衝突 | 採 (a)：`tests/regression.rs` `c3_1338_live_restart_always_has_exit` 的第一張 fixture claim 每訂閱上限改為 8（與 harvest claim 相同），測試意圖（重啟必有 exit）不變；此處列入 §13.5 允許改動的既有測試，m5-owner-11 的 min 語意不變 |
| m5-owner-38 | 2026-10-26 | m5-owner-1 的 ≥12 hardening issue | owner 核可編排者起草的 12 個正選，已開於 hamanpaul/paulsha-thala #7～#18（標籤 m5-cohort，登記順序＝#7 起依序）；備選 2 件（草稿 #13、#14）保留未開；清單 `$HOME/.claude/jobs/c6c6504f/tmp/m5/cohort-issues-registered.tsv` |
| m5-owner-39 | 2026-10-26 | Q-D13 copilot 不可用時的路由 | 採 (b)：copilot 不可用（含額度用完）時，經 owner 明示可凍結 `NoCopilot` 路由起算 T1。owner：「copilot用量還是有可能用完，不能因為用完就讓工作停擺」。依同一原則修 §10.2 第 6 點（試跑中途 copilot 不可用）：取消 (c)「連續不可用超過 throttle_suspend_secs → external_exhaustion 暫停整個試跑」；(b) 等待 Tier3 reviewer 的 claim 改由 roster 中其他 tier 合格的 reviewer（含 m5-owner-36 加入的 sonnet）接手，仍無合格者才 blocked；(a) builder 避開 argon 照舊；(d) 報表單列 copilot 不可用時段與受影響 claim 照舊。影響 WP12（未開工）與 WP4 envelope 的 external_exhaustion 觸發條件 |
| m5-owner-40 | 2026-10-26 | Q-D6 Vertex／copilot 憑證剩餘細節 | 結案：Vertex 用 express API key（m5-owner-31），API key 模式不需 project／location（不寫死，us-central1 再現 404 時加 GOOGLE_CLOUD_LOCATION=global）；「pi 的 argon」＝pi 經 Vertex 用 gemini-4-argon；copilot 沿用 owner 既有登入（m5-owner-34） |
| m5-owner-41 | 2026-10-26 | Q-A2 cohort 組成與分母 | 採 (a)：只含 development，覆蓋樣本與注入以事先登記的 lane 排除（owner 簽註、lane_caps coverage 6／fault_injection 14）；分母以 work item 計，reject＝未交付（記 first_claim_outcome 與最終），撤回仍在分母且需 owner 簽註、X7 一律算失敗，子 claim 不另成 work item |
| m5-owner-42 | 2026-10-26 | Q-A5 對照組作法 | 採 (b) 相鄰 issue 依大小配對：對照臂做另一個規模相近的 issue，不重做同一題。owner：「相同任務同一個agent+同一模型的結果都會不一樣了，我不用很精準的證明，只要有在速度/ 完成度/品質上的差異，足夠證明thala即可」→ X7 只需呈現速度、完成度、品質、成本（owner 追加：「還有成本差異也要」）差異的方向，不求統計顯著；一次性容器 pair-run、相同 gate、用量取自事件檔、共用包絡照舊。後續量測類問題（Q-A6～A8 等）依此精神從簡 |
| m5-owner-43 | 2026-10-26 | 對照臂 issue 來源（m5-owner-42 追問） | 採 (b) 現有 12 個拆兩半：依難度與元件兩兩配對成 6 組，組內以固定雜湊 sha256("m5-owner-43:a:b") 決定臂別。Thala（cohort，標籤 m5-cohort）＝#7、#8、#9、#13、#14、#18；對照臂（標籤改 m5-control，由 pair-run 做、不 merge 進 m5-trial）＝#10、#11、#12、#15、#16、#17。配對：(#9,#15) 簡單 cli、(#7,#12) 簡單 ctl／release、(#8,#10) 中等 ctl、(#13,#11) 中等 release、(#14,#17) 中等 store／gates、(#18,#16) 較難。連帶：min_cohort_items 8→5、X7 配對數門檻 8→5（各容 1 筆 skip）；備選草稿 #13、#14 仍保留未開 |
| m5-owner-44 | 2026-10-26 | Q-A6 品質與 merge 成功率 | 採 (a)：reviewer 四維（Correctness、Maintainability、ScopeDiscipline、TestChangeQuality，1～5）分項報告、不合成總分；merge 成功率＝第一張 claim 是否 merge；**取消回歸觀察期**（regression_window_secs＝0）。owner：「不需要回歸觀察期，由於持續使用開發中，有問題的應該會很快發生」；出報表時已揭露的回歸照列 |
| m5-owner-45 | 2026-10-26 | Q-A7 成本正規化與門檻 | 採 (a)：token／premium request 依牌價折算、價格表凍結（兩臂同表），X7 及格 ≤1.5×，報表同列實際比值與是否達 M6 <1.0× |
| m5-owner-46 | 2026-10-26 | Q-A8 報表統計與保存 | 採 (a′)：每個指標（耗時、介入、成本、品質四維）逐筆列出各 work item 值，附平均與最差一筆（n=6 時即最差 10%），不報 p90；報表於 m5-evidence 的 docs/m5-exit/，原始數據留 SQLite |
| m5-owner-47 | 2026-10-26 | Q-A9 3+ 並行認定 | 採 (a)：≥3 active job 持續 ≥30 分且時段內逐 job 隔離探針 0 違規才 certified（由 jobs 啟動／終態時間推得）；cohort 自然不足時以 coverage lane 刻意投放補足（不計 cohort） |
| m5-owner-48 | 2026-10-26 | Q-A10 並行上限數值 | 採 (b′)：全域 4、每訂閱 3、per_provider google_vertex 2／anthropic 3、3+ 並行認證門檻 3、空檔容忍 300 秒；owner 追加「要考慮TPM /RPM 的問題」→ 編排者擬定（§9.7 第 4a 點，待 owner 異議）：per_provider 上限依 RPM／TPM 配額換算並入凍結；429 冷卻只影響該 provider、選模改派其他合格模型；只有全部 builder 候選 provider 同時冷卻才暫停試跑 |
| m5-owner-49 | 2026-10-26 | Q-A11 注入與 cohort | 採 (a)：注入用 fault_injection lane 專用 claim（m5-inject 分支、不推送），不進 cohort；C9 只對 fixture legacy；INJ-02／03／04 只在無 cohort active claim 時執行（接受 T3 延後） |
| m5-owner-50 | 2026-10-26 | Q-A13 X3 四個＝0 的口徑 | 採 (a)：實跑計數＋fixture；直接救援另加 witness 與 ops 稽核（§7.5） |
| m5-owner-51 | 2026-10-26 | Q-A14 PASS 判定者與出關紀錄 | 採 (a)：主 agent 寫出關報告 → 不同 harness 的對抗審查（Claude 寫則 codex sol 審）→ owner 簽核；紀錄入 m5-evidence。owner 追加：「需要我簽核的整理在一次給我簽，不要零零散散的簽」→ 所有 owner 簽註改批次：T1 前一批（凍結檔、tier 表、配額、預先規劃的 coverage／fault_injection lane 與預定注入情境）、出關時一批（skip、撤回、手動暫停、PASS）；試跑中非簽不可者先記待簽、不阻擋進行，於下一批一起簽 |
| m5-owner-52 | 2026-10-26 | Q-A18 GC 讀回位置 | 採 (a)：drain 後在容器受管 repo 讀回，先以既有備份流程取快照，經 additive 白名單 exec-root 項執行；排在兩個 cohort claim 之間 |
| m5-owner-53 | 2026-10-26 | Q-D8 RC 缺陷 bug claim | 採 (a)：以 thala trial issue add-rc-defect 追加，bug claim 照常進 cohort（不給排除通道） |
| m5-owner-54 | 2026-10-26 | Q-E1 target／證據分支 | 採 (a)：從 RC source commit 切 m5-trial（cohort target，主 agent 原樣 fast-forward 推送）、m5-inject（只在受管 repo、永不推送）、m5-evidence（證據）；依編排者建議不設 m5-trial 的 GitHub 分支保護，改由 X3 bypass-audit 逐 commit 比對把關（M4 已於 PR #6 進 main，但 cohort 需 M5 程式，仍不以 main 為 target） |
| m5-owner-55 | 2026-10-26 | Q-E6 無第三方連線的證據等級 | 採 (a)：host 端 conntrack 事件＋SNI／DNS 摘要為必要證據、容器取樣器為輔助交叉；SP5 已證實可行，QUIC（UDP 443）無 SNI 時以 DNS 查詢名對應並於報告註明 |
| m5-owner-56 | 2026-10-26 | Q-E10 hot upgrade 出關證據 | 採 (a)：每次 hot upgrade 後在新 build 重跑凍結的 F-RC1 必要子集（C4 parity、F-SEC2、探針與取樣器 smoke），報表依 build 分組，出關要求最後一個 build 通過；需 migration 的修正仍作廢；子集清單入凍結、隨 T1 前批次簽核 |
| m5-owner-57 | 2026-10-26 | Q-F1 子 claim 數值 | 採 (a)：cohort 授權範本不允許子 claim（None）；coverage research 範本 allowed_children＝宣告的 producer、每子＝父 budget 30%、合計 90%、max_children 4；child_allowance_cap 每子 30% |
| m5-owner-58 | 2026-10-26 | Q-F2 JEV 費用與速率上限 | owner：「jev暫時先無上限，等thala正式開工後再從總用量評估要設多少」→ monthly_cost_cap 允許明示 `unlimited`（缺欄或 0 仍 fail-closed 不註冊，避免設定遺漏被當成無上限）；用量照常記帳與報表；max_calls_per_hour 120 保留為迴圈失控保護（非費用上限，owner 有異議再拿掉）；金鑰用 owner 既有 TypeSafe key 經 sync-creds 單檔交付；影響 WP14（未開工） |
| m5-owner-59 | 2026-10-26 | Q-F3 judgment provider 成本與 X7 | 採 (a)：不進 X7 判定比值；另列 judgment_provider_cost_micros 與含此項的比值（只報不判）；M6 JEV 參與決策時再計入 |
| m5-owner-60 | 2026-10-26 | Q-F4 follow-up issue 讀回參數 | 採 (a)：follow_up_issue_authors＝["hamanpaul"]、follow_up_check_max_age_secs 86400、break_glass_event_gap_secs 1800（入凍結）。owner 追加：「comment 需加註agent & 模型」→ 主 agent 或任何 agent 代 owner 帳號在 GitHub 開的 issue、comment、PR 內文，一律註明產生的 agent（harness）與模型 |
| m5-owner-61 | 2026-10-26 | TPM／RPM 配額來源（m5-owner-48 追問） | owner：「配額不知道，用 T0 的 429 反推」→ T0 以起始 per_provider 上限（google_vertex 2、anthropic 3）跑，逐 provider 記 429 次數與 retry-after；出現持續 429 則該 provider 上限降 1 再驗；最終上限與觀測依據入凍結，隨 T1 前批次簽核 |
| m5-owner-62 | 2026-10-26 | 試跑是否納入 OpenAI 模型（codex luna／sol） | 採 (a)：維持 m5-owner-5，codex 不進 M5 試跑（容器 codex dispatch_enabled=false 至 M6）；copilot 上的 gpt 模型 owner 訂閱不可用（m5-owner-35）  **歷史裁決：codex 移 M6／不進 M5 的部分已由 m5-owner-69 取代；現行派工閘見 §9.2。** |
| m5-owner-63 | 2026-10-26 | Q-D3 tier 表定案（修訂 m5-owner-36 的「依分數排定」） | patchmud pilot（effort high，6 題）分不出高低：claude haiku 5.5 91.3、copilot mai-code-1.1-flash 90.7、claude sonnet 5.5 90.2、pi gemini-4-argon 82.8（完成題 91.9；1 題牆鐘截斷、1 題 Vertex 429）→ 改依模型等級排，evidence_source＝OwnerAssignment（revision `m5-owner-63`），patchmud 分數為輔證：Tier1＝claude:claude-haiku-5-5、copilot:mai-code-1.1-flash；Tier2＝pi:gemini-4-argon；Tier3＝claude:claude-sonnet-5-5（只當 reviewer）。builder haiku／mai-code → reviewer argon 或 sonnet；builder argon → reviewer sonnet；copilot 不再是單點 reviewer。入凍結、隨 T1 前批次簽核 |
| m5-owner-64 | 2026-10-29 | WP16 非 `SatisfyUntilDone` 子 claim 的結案（§11.2 第 8 點）與 integrator 多子輸入（WP16 r12 spec_gap 1～4） | 子 claim 結案採 **(c′)**：Core 建立（有 spawn 列）的非 SatisfyUntilDone 子 claim 在驗收標準滿足後 `Waiting(ParentIntegration)`；父 claim merge 後的同一 store 交易內，已整合的子 claim 以父的 ship／merge 紀錄寫 `Closure::Done(DoneRecord)`（closing 操作取子 claim 在就緒 candidate 上成功者），其他未結案子 claim 以 reject 級聯（`parent_closed`），不回滾父 Done；接受此安排觸及計畫 §7.4 的 done 定義與 §5.4「parent 只依賴 child terminal artifact」（解讀為子 claim 已採信的 terminal candidate，§0.4 C-17）。多子輸入採 **(i)**：`InputManifest.child_inputs`，JobOutput 加多條 `child_output` 邊。**(d7)**：子授權寫入不得比 `rederive_child_authorization` 的結果更寬。落點：§4.3a、§4.15a WP16、§11.2 第 3、5a、6、8～10 點、§12.2（F-WF5 改寫、F-CHD20～F-CHD44）、§13.4、§13.5 第 3、13、29～38 列、§14.6 WP16；依已合併 `247f3c4` 核對及 F-CHD12 差異狀態見 §4.15a WP16 第 16 條、§14.6 |
| m5-owner-65 | 2026-11-02 | 確定性子 claim id 分隔字元（`~` → `+`） | 追認編排者同日技術修正：`~` 不合 git ref／branch 規則，確定性子 id 改為 `<parent>+<name>`（實作期修訂，見 §4.15a WP16 第 8～10 點）。屬 T1 前簽核批次；CLI 格式（2026-11-03）見 §4.15a WP16 第 10 點，根 id 規則不變；此授權與其實作狀態依 `247f3c4` 核對，F-CHD12 只記錄精確列明的變更，不改原則。 |
| m5-owner-69 | 2026-11-05 | host 開發與 M5 容器試跑納入 codex | （實作期修訂，m5-owner-69）：host 開發可多派 codex；取代 m5-owner-5／62 的「codex 驗收移 M6、容器 codex 不進試跑」部分。m5-owner-4 條件完全保留：真並行租約 UID 互不可讀、job HOME 停用遠端 plugin／第三方 MCP、驗收 job 期間無第三方外連。容器出貨預設 dispatch_enabled=false；WP18 以 RC 跑 F-CDX4、codex 並行 UID 重驗與含 codex 的 F-EGR9，全過並經編排者登記後才翻 true，凍結 Full 才納入；未過維持停派、回原路由並回報 owner。m5-owner-63 表追加 codex:gpt-6-luna＝Tier2（編排者暫定、T1 owner 簽署），不加 sol／astra，ReviewerAboveBuilder 不變。11-05 15:15 編排者確認規格先行：預設 false（WP10-5）、route_roster 納入 codex、預設 tier 追加與驗收登記後啟用路徑均由 WP10 交付（§4.15a、§13.2）；WP18 負責 RC 實機與編排者登記 |
| m5-owner-70 | 2026-11-05 | 動態調度排程 | 動態調度列為 M6 第一項：策略檔切換、各家守門線、到期額度優先、同級輪替、429 冷卻、登入失效探測、難題重拆。M5 不實作這組動態調度策略；host 腳本的開發過程即策略驗證，不把它算作容器內動態調度已交付。既有 M5 靜態路由／限流保護不因本裁決變更（§15） |
| m5-owner-71 | 2026-11-06 | codex luna 的 tier | `codex:gpt-6-luna`＝Tier1（與 haiku、mai-code 同級），取代 m5-owner-69 暫定的 Tier2。tier 依 owner 指定，表示試跑內的審查順位，不代表模型強弱；patchmud v1／v2 與實戰統計都無法排出強弱。reviewer 不變（argon、sonnet） |

### 14.4 阻擋程度對帳（機械清點；r5）

| 阻擋程度 | 題 | 數量 |
|---|---|---|
| 阻擋開跑 | Q-A2、Q-A5、Q-A6、Q-A7、Q-A8、Q-A9、Q-A10、Q-A11、Q-A12（剩餘）、Q-A13、Q-A14、Q-A17（剩餘）、Q-A18、Q-B1、Q-D3、Q-D6、Q-D8、Q-D13、Q-E1、Q-E6、Q-E7、Q-E10；r4 新增 Q-F1、Q-F2、Q-F3；r5 新增 Q-F4 | 26 |
| 阻擋開工（★＝寫進 schema／CHECK） | （r4、r5：無） | 0 |
| 阻擋出關（owner 必答） | （無） | 0 |
| 不阻擋 | Q-B9、Q-B11、Q-B12（剩餘）、Q-B13、Q-B14、Q-C1、Q-C2、Q-C3、Q-C4、Q-C5、Q-C6、Q-C7、Q-C8、Q-C9、Q-C10、Q-D5、Q-D10、Q-D11、Q-D12、Q-D14 | 20 |
| 已裁決（不列阻擋） | Q-A1、Q-A15、Q-B2、Q-E5（m5-owner-5）、Q-A16（剩餘併入 Q-D14）；r4：Q-A3、Q-E2、Q-D7（m5-owner-6）、Q-A4、Q-E3（m5-owner-7）、Q-E4（m5-owner-8）、Q-B8（m5-owner-9）、Q-D9（m5-owner-10）、Q-B7、Q-E9（m5-owner-11）、Q-E8（m5-owner-12）、Q-B3（m5-owner-13）、Q-B4（m5-owner-14）、Q-B5、Q-B6（m5-owner-15）、Q-B10（m5-owner-16）、Q-D1（m5-owner-17）、Q-D2（m5-owner-18）、Q-D4（m5-owner-19）；r5：O-2（m5-owner-22）、O-4（m5-owner-23）、O-3（m5-owner-24）、O-1（m5-owner-25）、O-5（m5-owner-26） | 29 |
| 合計 | | 75 |

### 14.5 技術選型（編排者可自定）

| T | 選擇 | 理由 |
|---|---|---|
| T5-1 | 量測型別放 `measurement.rs`、介入與稽核放 `intervention.rs`、營運型別放 `trial.rs`、tier／shadow 放 `capability.rs` | 與既有模組分離，降低合併衝突 |
| T5-2 | 時間戳用旁表（`claim_clock`、`job_result_clock`、`decision_clock`），claim 終態用既有 `closure_unix` | 原則 3；既有表零 ALTER |
| T5-3 | lane 掛載以「`claim_clock` 為提交交易最後語句」＋INSERT 觸發器保證只在提交時 | SQL 層 fail-closed，不靠 store 紀律 |
| T5-4 | shadow 輸入在派工交易外寫入；quality 每份 reviewer evidence 一列 | I-SH1；evidence 被接受可能晚於 harvest |
| T5-5 | 價格表與對照組不入 DB、只存 digest；注入結果寫 JSONL | 不把非 Thala authority 混入 DB |
| T5-6 | witness 用筆數而非逐列 hash | 成本與偵測力取捨 |
| T5-7 | 探針用獨立小 binary 而非 shell | 可控 syscall 集合、固定 schema |
| T5-8 | egress：host 端 conntrack＋SNI／DNS 紀錄為必要證據（r2）；容器內取樣用 `/proc/net/*`（無新權限）作歸因 | 不放寬容器 capability；取樣抓不到短連線與 UDP |
| T5-11 | 可變表 UPDATE 稽核用「主 schema AFTER 觸發器 observed＋store 連線 TEMP 觸發器 attested」成對（r2）；r3 擴及 INSERT／DELETE，TEMP 端收斂為單一 helper | SQLite 主 schema 觸發器不能引用 temp；不改既有寫入語意；BEFORE DELETE 守衛會擋 `merge_queue.rs:82` 且擋不住直連 REPLACE（§4.13 原則第 10 點） |
| T5-12 | owner 簽註放 `m5-evidence` 的 JSON、以 owner commit 為準，CLI 只收參照（r2） | 不讓被量測者在容器內自簽；不入 DB |
| T5-9 | ops 稽核用 hash 鏈 JSONL，hook 掛 `thala-ctl main()` | 涵蓋所有子命令 |
| T5-10 | 報表 JSON 固定欄位序、所有清單排序；pair-run 用一次性容器 | R7 可重現；排除版本漂移 |
| T5-13 | r4：JEV transport 用 `curl` 子程序（金鑰經 stdin 的 `-K -` 設定、`-w` 取 local／remote 位址），不在 daemon 引入 HTTP／TLS crate | daemon 目前沒有 HTTP 依賴（forge 也以 `gh` 子程序呼叫，`github.rs:115`）；子程序可被程序組終止、逾時由 curl 與 daemon 雙層把關；`-w` 直接給外連歸因所需的 local port |
| T5-14 | r4：新增固定服務 UID `judgment`（23013）給 curl，不用 root、Core 或 forge UID | 不以 root 發外連；與 forge 的 GitHub 外連分開歸因；judgment UID 讀不到金鑰物化檔（金鑰只經 stdin） |
| T5-15 | r4：子 claim id＝`<parent>+<name>`（確定性；實作期修訂：`~` 不合 git ref 規則，WP16 CC1c；見 §4.15a WP16 第 8～10 點） | Core 重啟後重推得同一 id，配合 PK 與 `claims_child_name` 唯一索引達成冪等；M1 的 `ClaimId::from(name)` 會跨父 claim 撞號 |
| T5-16 | r4：shadow 表改名 `judgment_shadow_*`、新增 `judgment_provider_calls` | provider 可抽換後表名不綁 JEV；r3 稿的 `jev_shadow_*` 從未進 repo，改名無相容成本 |

### 14.6 工作包回報的規格偏差與裁決列

WP5 的實作期回寫以 `e2f9e41` 為基準；下列差異只記錄已核對行為，不授權本文件包改程式（實作期修訂，見 §4.15a WP5）。

| ID | 偏差／缺口 | 處置（編排者裁決與程式核對） |
|---|---|---|
| WP5-01 | 原命令名缺 `envelope`、旗標按完整集合比對、witness／mutation 鍵受自動列影響 | 編排者 2026-10-28 採真實命令路徑、旗標子集最具體匹配與 epoch／未成對 observed 鍵；已核對 `intervention.rs::{command_class,detection_key_for}`、`write/m5.rs::{witness_epoch,last_unpaired_observed_audit_id}`、ops hook 及 `docs/m5-measurement-freeze.md`，同步 §4.4／§4.13／§6.4／§6.6。 |
| WP5-02 | idle 裁決的「無 cohort claim、無 Direct*、至現在」與實際輸入的範圍 | `cli_m5/ops.rs::active_claim_exists_at` 同時納入 cohort 與開放 lane；`ops_audit` 因 `OperatorActionRecord` 無 actions 欄，以空集合做 Direct* 判定；`load_audit_window` 只限 occurred ≥ installed_unix，未設 now 上界。按程式記入 §6.4 並揭露限制，沒有新增型別／欄位或自行裁決補做。 |
| WP5-03 | op_id→decision kind 的 facts API 已存在，WP5 仍直接 SELECT | WP3 的 `facts/m5.rs::decision_kind_for_op_id` 已交付，同 op 多筆取 `created_seq` 最早者；WP5 的 `cli_m5/ops.rs::load_decision_kinds_by_op_id` 仍直接唯讀 SELECT 加 `facts::load_decisions`，同 op 多筆或缺 claim 一律不自動放行。記錄未消費 facts API 與多筆時更嚴格的差異，不改程式或自行統一兩者。 |
| WP5-04 | 2026-10-22 授權 `lib.rs` 的 `mod probe_wire;` | 本基準 `lib.rs` 未含此宣告，crates 也無該模組；保留原授權、不補出不存在的已交付行為，§13.5 第 25 列標明未採用。 |
| WP5-05 | host stdin 的 report／finalize 全鏈尚非 WP5 交付 | 編排者 2026-10-28 指派 WP6 接 host ops stdin、report selector、I-AUD／witness／receipt→finalize 與 no-op 驗證；本基準 selector 僅接 unclassified，`audit_ops_*` 供 WP6 消費，測試包裝的去留待 WP19。跨包 F-INT14／F-INT16 仍由 WP15 負責。 |
| WP5-06 | doctor receipt 的輸入能力與週期掃描的可觀測性 | `cli.rs::doctor_ops_actions` 僅在明示 `THALA_OPS_LOG` 時讀檔，host stdin 並未接此 doctor 路徑；未提供時略過 receipt 比對。`core_loop.rs::witness_scan_paced` 失敗只記 stderr、無持久 doctor 告警；confirm 的 epoch 識別依 detail 前綴。依編排者 2026-10-28 裁決保留並列 §16，不視為 report／exit-gate 驗收已通過。 |

WP6 的實作期回寫以固定基準 `247f3c4` 核對；以下記錄既有程式消費方式與尚未交付的入口，不授權改動程式或測試（實作期修訂，見 §4.15a WP6）。

| ID | 偏差／缺口 | 處置（編排者裁決與程式核對） |
|---|---|---|
| WP6-18 | 對照成本、配對與 harness 用量解析的文件契約需對齊已合併消費行為 | `report.rs::run`：cohort 僅在明確給 `--price-table` 時讀該檔，無檔仍載入 control samples、成本 unpriced；明確檔案錯誤或 digest 不符拒絕。finalize 改讀 `<out>/price-table.json`，核凍結 digest；control samples 讀取失敗成空清單後由鎖 (u) 的 missing-sample blocker 拒絕。`load_control_samples` 以唯一 API profile 的 `reserve_units_per_job` 給 Unobservable control sample 計價並把值寫入 notes；找不到唯一 profile 不計零、保持 unpriced。這與 `trial_envelope.rs::paired_reserve_units` 依配對 Thala issue 讀持久 reservation 的共池估算分開；Claude 包絡欄依 WP4 換算。`ControlSampleRecord.control_issue` 可缺、但 report 只按 Thala `pair` key 與可選 control issue 配對、不解析 notes。X7 讀凍結的 `min_cohort_items`（目前 5）；JSON／Markdown 記 cost ratios，普通比率排除 judgment、附加比率包含，`judgment_provider_cost_micros` 是實際總和（Markdown 僅非零時列）。raw digest 不符阻擋；只有 Claude stream-json parser 已交付，其他 harness parser 回 None 且僅 `Unobservable` 可接受。雖曾授權 `thala exec m5 parse-usage --harness H` 重用 parser，本基準無 CLI 分派，列待交付；不猜 harness 事件格式。核對 fixture 如 §4.15a WP6 第 18 點；pair-run 仍未實作，不以其未交付替代本次文件回寫。 |
| WP6-19 | ops stdin、簽註作者身分、bypass 與 follow-up doctor 的邊界需依已合併程式明載 | report selector 經 `ops-log.sh::thala_ctl_ops_stdin_required` 對 cohort/finalize 轉 `--ops-stdin`；idle 判定雖要求無 active claim、候選不含 BreakGlass、actions 不含 Direct*，實際 `OperatorActionRecord` 無 actions 欄且 report 路徑傳空集合（WP5-02），故 idle 不能實證排除 Direct*；active-claim 查詢缺證據時不判 idle，但目前未拒絕未來的 `at_unix_ms`；`owner_git_identities` 空時作者未驗證、cohort `pending_batch`、finalize (o) 阻擋；bypass report 只讀本機 host-fetch ref，host m5 bypass-audit 分派未交付；pending doctor 只讀 store pending／budget facts、不讀 token；report 快照前會寫 `forge_refresh_requests`；保留既有 ops audit API，`execute_compact_audit` 包裝去留歸 WP19。差異與 fixture 見 §4.15a WP6 第 19 點（實作期修訂，見 §4.15a WP6）。 |
| WP6-20 | 定稿鎖 (q)(t)(v)(r) 的證據 schema、重算邊界及 codex 驗收狀態需對齊已合併程式 | 依固定基準 `247f3c4`：`UidRecheck`／`RouteIsolationEvidence`／`EgressSummary`／`JobEgressEvidence` 均為 deny-unknown typed schema；UID recheck 對真 job、BeforeAgent／AgentExited DB probes、相同非零 UID、拒讀 attempts 與 concurrent required routes 核對；egress 以 host events 和 WP8 facts 重算每個試跑 job 與整個 container 時窗，核對 digest、window、job／verdict，且歷史 suspect／Violation／proxy bypass 持續阻擋；required set 現仍排除 codex／local，與 m5-owner-69 的 codex 納入裁決有差異。`ShadowAuditView.pending_results` 全部加總 > 0 阻擋；rc-subset JSON 嚴格為 `{build:String,passed:bool}`，未知欄位／缺檔／解析失敗／build 不符皆未通過，最後 build 非 `Some(true)` 阻擋。定稿僅輸出四個 report artifacts，其餘 owner evidence 唯讀納入 digest；鎖失敗不產生成品。WP18 的 F-CDX4、codex 並行 UID 重驗及含 codex 的 F-EGR9 尚待 RC 實機驗收與編排者登記，不得宣稱 codex 已驗收；保留 m5-owner-69，不改 required-set 閘門或 fixture。完整契約及快照前 refresh 例外見 §4.15a WP6 第 20 點、§7.2。具名驗收：stdin unittest `test_wp6_finalize_evidence_contract`（先紅後綠）；`m5_iso8_report_verifies_probes_identity_and_concurrent_window`、`m5_egr9_report_recomputes_host_verdicts_and_requires_complete_summary`、`m5_rpt15_cli_host_egress_source_and_read_only_facts`、`m5_egr13_report_recomputes_container_egress_for_whole_trial`、`m5_report_finalize_pending_shadow_is_blocker_v`。文件測試不等於真 UID／外連驗收。 |

WP12 的實作期回寫以 `90dade5`／`23325af` 的相關程式核對；下列差異不授權本文件包修改程式、測試或凍結契約（實作期修訂，見 §4.15a WP12）。

| ID | 偏差／缺口 | 處置（編排者裁決與程式核對） |
|---|---|---|
| WP12-01 | WP12-11／F-PRE6 正式接線延後 | 編排者 2026-10-28 指定 WP4 合併後另包交付；本基準沒有 `route_roster`／`trial_preflight.rs` 或具名 `m5_pre6_tier_coverage_every_builder_has_eligible_reviewer`，不把預設表測試視為完成。§10.2 與 fixture 文字改依 m5-owner-63；WP4／另包仍須實現並驗收。 |
| WP12-02 | 降級來源的 reviewer-only 排除未落地；未選中時的 tier 比較條件 | 2026-10-27 裁決要求只取可當 builder 的角色；實際 `next_step.rs::m5_tier_selection_trace` 只過濾 `TIER_NO_HEADROOM`、當下可用與已知 tier，沒有角色過濾，故 owner 表 sonnet 可能成為 downgraded_from。只有 selected 在 candidates 且 tier 已知時才排除小於等於它者；無選中者時仍可記最高來源。2026-10-28 已撤回的「授權順序在選中者之前」沒有實作、符合最終補正；本文件照程式記錄其餘差異，未自行補角色欄位或改程式。 |
| WP12-03 | 無表 doctor 的未結案條件未生效 | `tier_set.rs::has_open_claim` 對 `SELECT EXISTS` 讀 `Option<i64>` 後用 `is_some()`，空庫也是 Some(0)；故規則啟用且無表時即出通用 TierUnresolved，不限未結案 claim 存在。2026-10-28 裁決要求的「所有未結案 claim 最新授權缺 tier」掃描已交付；唯此通用提示條件有差異，交編排者後續處理。 |
| WP12-04 | inspect 拒絕比較參數順序錯置 | 編排者 2026-10-29 列 low-backlog；`cli_m5/tier.rs::verdict_line` 的 ReviewerNotHigher 現顯示 builder≤reviewer，應為 reviewer≤builder。domain verdict 仍正確，文件不得把現文案當作比較證據；本包不修程式。 |
| WP12-05 | 新增必要接線與具名 fixture 證據範圍 | Core 啟動／tick、bin doctor、CLI extend、TierUnresolved 與容器預設表由編排者 2026-10-27～10-28 追認，補入 §13.5。F-TIER10 改依 m5-owner-39／63；daemon 不寫介入 fixture 用自訂表與 fake codex，實際採持久 Quota snapshot 與 trace 輪詢，不等於 owner 試跑路由或 RC 實跑已完成。 |

WP16 的 m5-owner-64 契約追補原以工作分支 `74664095`（基底 `0698ef4`）核對，該分支資訊保留作歷史基準；現以已合併提交 `247f3c4` 核實程式狀態。下列 WP16-01～WP16-13 保留原編號並標示追認、交付及仍有限制；後續 WP16-14～WP16-19 保留各自記錄（實作期修訂，見 §4.15a WP16 第 16 條）。

| ID | 偏差／缺口 | 處置（owner／編排者裁決與程式核對） |
|---|---|---|
| WP16-01 | r12 spec_gap 1（§11.2 第 8 點的停工條件）：非 `SatisfyUntilDone` 子 claim 要以 done 結案仍須 `FormShipCandidate`／`Merge`，而子授權不含這兩項；r4 原文寫「以 `AuthorizationInsufficient` 阻擋」，實際是 `Ask(RejectOrAdjustAuthorization(kind))`（只有 `Resync` 走 `AuthorizationInsufficient`，`next_step.rs:5117`～`:5126`），queue 首位的子 claim 持續發問、同 target 其他 claim（含 trial branch 上的 cohort claim）卡在 `Waiting(MergeQueueTurn)`、hold 永不結算 | 已由 owner 2026-10-29 m5-owner-64 追認並交付 (c′)（`247f3c4`）：spawned 子 claim 就緒後 `Waiting(ParentIntegration)`、永不進 queue、不放寬子授權；父 done 交易內分區級聯（§11.2 第 6、8 點）。§11.2 第 8 點的措詞已改為實際行為。 |
| WP16-02 | r12 spec_gap 2：Blob 降級（m5-owner-16） | **仍有限制，偏差保留**：production builder harvest 對非 Git identity 判 BranchMutation（`harvest.rs:665`）；Blob 的 surface 只有 Content／Spec，Git 類 gate 不適用；`form_ship_producer`（`next_step.rs:6853`）需要 commit。依 m5-owner-16 記為偏差：F-WF5 的子 candidate 用 Git candidate。 |
| WP16-03 | r12 spec_gap 3／4：integrator 一次只能讀一個子產出（`InputManifest.candidate_input` 單值，同 stage 不同綁定的 ReadyJob 被 `duplicate_ready_stage_conflicts`（`job.rs:1151`）全部去掉而 `NoLegalPath`）；`CandidateOrigin::ChildOutput` 沒有 production 產生路徑（builder harvest 只產 `JobOutput`，`harvest.rs:700`） | m5-owner-64 採 (i) 並已於 `247f3c4` 交付：`InputManifest.child_inputs`、只派一次 integrator、origin 維持 `JobOutput`、每個子輸入一條 `child_output` 邊；以 spawn 列為閘門；`ChildOutput` 只留 legacy（§11.2 第 9 點 (a)）。 |
| WP16-04 | r12 spec_gap 5：非 SatisfyUntilDone 父 claim 的既有推導——尚無 candidate 時對到 `CurrentCandidate` 的 stage 以 `candidate_input`＝None 派出；對到 `ChildClaim` 的 AC 只產生 integrator、不排 reviewer；父的 gate evidence 會一併滿足同 gate 的全部 MachineGate 驗收標準（`harvest.rs:1392`～`:1407`），所以 AC-pN 已滿足不代表子產出已整合 | 既有 M1～M4 推導維持不變；F-WF5 的父 AC-p1／AC-p2 以 MachineGate 表達；「不取用子產出也能滿足 AC-pN」的語意洞由 §11.2 第 8 點的父 merge 前守衛補上（F-CHD36）。 |
| WP16-05 | r12 spec_gap 6：規格沒有指定 research producer 子 workflow 的 kind；只有 `SatisfyUntilDone`／`CrossValidation` 會在沒有 candidate 時先派 builder（`next_step.rs:4224`），而子 workflow 不得為 `SatisfyUntilDone` | 已按程式核實並交付：F-WF5 的 producer 子 workflow 用 `CrossValidation`；`workflow.rs` 維持明確不改（§13.5 末段）。其他 kind 的 producer 子 claim 沒有先派 builder 的路徑，列已知行為。 |
| WP16-06 | r12 spec_gap 7：`spec_template` 佔位符格式定稿（本節原「r4 追加待記」項） | 已定稿並按 `247f3c4` 核實：依 `child_claim.rs:175 spec_template_valid` 與 store `write/m5.rs:1236 spec_from_template`（兩者同義）定稿：template 是 Spec JSON 字串；`{parent_claim}`、`{issue}`、`{child_name}` 做純文字替換，值先做 JSON 字串跳脫、不含外層引號，所以佔位符只能出現在 JSON 字串字面裡；issue 為 None 時以空字串替換；替換後必須能解析為 `Spec` 且 `Spec::validate` 通過，否則 `SpecTemplateInvalid`。 |
| WP16-07 | WP16 工作分支 `74664095` 為 §13.5 第 5 列的 producer→action 轉換加了 `AuthorizedProducer::CreateChildClaim(ChildClaimIntent)` 與 `ScheduledProducer::CreateChildClaim(ChildClaimIntent)`（`next_step.rs:2036`、`:2048`），§4.3a 與 §1.3 沒有宣告；naming lint 不檢變體，不影響 F-NAM1 | 已獲編排者 2026-10-27／10-30 追認並於 `247f3c4` 交付（實作期修訂，見 §4.15a WP16 第 2 條）；保留原偏差來由：當時 §4.3a 與 §1.3 未宣告，現已補入 §4.3a 旁註與 §13.5 第 5 列。 |
| WP16-08 | (c′) 與計畫的關係：子 claim 的 DoneRecord 借用父的 ship／merge，觸及 §7.4 done 定義（L703）；父 claim 取用**未結案**子 claim 的產出，觸及 §5.4「parent 只依賴 child terminal artifact」（L565） | m5-owner-64 已接受且由 `247f3c4` 交付；解讀見 §0.4 C-17（done 的唯一來源仍是 merge 對帳，V8 成立；terminal artifact＝子 claim 已採信的 terminal candidate）。 |
| WP16-09 | 子 claim 的 plan 要求 `CreateCandidateRef` 以外的 closing 操作、Git candidate 而 plan 未要求或子授權不含 `CreateCandidateRef`（子授權取父 ∩ 五種，父不含時子也不含），或父 plan 沒有任何 integrator 宣告 `ChildOutput(name)`（`ClassifyChildren`、development 父 claim 的研究子 claim）時，(c′) 沒有合法結案路徑 | 2026-10-30 編排者已追認並於 `247f3c4` 交付：以既有 `Blocked(NoLegalPath{diagnostics: [ResourcePolicy(原因)]})` 表達、不新增變體（§11.2 第 8 點），為現行規則；CC1b 起「父 plan 未宣告」由 `parent_declares_child_output=Some(false)` 判定（§4.15a WP16 第 11 點）。歷史：原暫定措詞「是否另訂規則待編排者確認」已由本追認取代。 |
| WP16-10 | 降版相容：`WaitingCondition::ParentIntegration` 會進 persisted view，`InputManifest.child_inputs` 會進 `jobs.input_manifest_json`（`facts.rs` store `:397` 解碼），兩者都 `deny_unknown_fields`；寫入後回退到不含本追補的 M5 build 會解碼失敗，且 `schema_compat` 同為 6、不會被 TooNew 擋下 | **仍有限制，操作規則已明定**：比照 M4 的 `expected_build`（同樣 additive＋`skip_serializing_if`、舊 binary 不讀）：不支援跨 build 降版；回退一律先還原備份（§4.13 同步清單 4、m5-owner-19）；§13.1 第 2 點要求 WP4～WP17 在 RC 前全部合併，試跑中的 hot upgrade 只前進（m5-owner-56）。 |
| WP16-11 | 子產出 materialize：父 facts 只載入自己的 candidates 與 refs，launch 的 `checkout_for_job`（`launch.rs:1655`）解析不到別的 claim 的 candidate ref、`build_prompt`（`:1761`）沒有子產出資訊；r12 的 F-WF5 以 `begin_launch`／`launch_job` 直接 launch，繞過這條路徑 | §13.5 第 38 列所授權的 materialize 已在 `247f3c4` 交付：launch 以子 facts 的 live candidate ref 解析 commit，prompt 列出排序後的子 claim／candidate／commit；解析失敗則 job 留 Ready 並寫 `WorktreeAddFailed` doctor detail。除 F-WF5 正常整合流程外，`m5_wp16_integrator_launch_resolves_child_candidate_refs` 與 `m5_wp16_integrator_prompt_lists_child_outputs` 分別驗 ref 解析及 prompt。這些一般子產出測試不代表冷卻情境證據（WP16-16）。 |
| WP16-12 | §11.2 第 5a 點「任何時刻 `authorization_within(子最新, 父最新)`」對直接修改子授權不成立：CLI `revise_authorization`（`cli.rs:750`）→ `insert_authorization_version_tx`（`write.rs:2039`）只做 `validate` | m5-owner-64 (d7) 已於 `247f3c4` 交付：所有寫入路徑對有 spawn 列者要求不寬於 `rederive_child_authorization(父最新, 子現行)`（§11.2 第 3、5a 點；F-CHD29）。**2026-10-30 編排者追認**：適用所有 spawned 子授權寫入；§11.2 第 5a、8 點更正與 WP16 自有 `m5_chd13_spawned_child_keeps_wait_and_child_output` 改驗 `child_inputs` 皆不屬 M1～M4 期望變更。 |
| WP16-13 | 子 claim 長時間 `Waiting(ParentIntegration)` 沒有專用 doctor 告警；`ChildHoldPending` 只對已結案超過 3600 秒仍未結算的 hold 發出（`facts/m5.rs:1805`～`:1820`），不能視為長等告警 | **仍有限制，未交付**：本輪不新增 `DoctorKind`；級聯失敗時的 fail-closed view 只揭露結案交易失敗，不會告警父 claim 長期未整合。`(c′)` 下每個 spawned 子 claim 都隨父結案而結案，hold 結算不再依賴子 claim 自行結案；此長等告警仍是已知限制，列 §16 第 20 點。 |
| WP16-14 | 父 Done 的 child cascade 若有儲存錯誤，若只記 stderr，操作者看不到原因；retry 成功後若不刷新 view，舊錯誤仍可能顯示於已結案 claim | 合併程式在結案交易錯誤後以 `persist_parent_done_cascade_failure_view` 寫既有 fail-closed projection，rendered action 附原因且不新增 `DoctorKind`；Core 每 tick 重試，成功路徑以 `persist_parent_close_view_after_retry` 明確清除先前 cascade-failure view。`m5_wp16_parent_merge_and_child_same_tick_closes_both` 以 TEMP trigger 注入一次失敗，核對失敗時父子皆未結案、view 有原因，解除 trigger 後重試結案並清除 view。 |
| WP16-15 | doctor 載入單一 open claim facts 遇 target snapshot 缺漏等 `InvalidData`／`Json` 時，可能讓該輪其他 claim 診斷一併中斷；storage error 不得被當作可略過資料錯誤 | 合併程式只略過該 claim 本輪、繼續其他 claim；下輪重新讀取以重試，非 `InvalidData`／`Json` 的 storage error 向上回報。`m5_wp16_doctor_before_first_core_tip_sync_keeps_other_claim_diagnostics`、`m5_wp16_doctor_retries_child_refusal_after_target_snapshot_arrives` 覆蓋缺 snapshot 的隔離與重試；沒有專門注入 storage failure 的 doctor fixture，錯誤界線依程式分支記錄，不稱為該 fixture 已驗證。 |
| WP16-16 | provider 冷卻下的 spawned 子 claim 授權／推導副本端到端行為缺明確 fixture；一般子 claim 流程不能證明冷卻情境 | WP16 負責冷卻模型子授權端到端驗證。`derive_core_step_for_tick` 不縮寫非 pi 持久授權，冷卻及缺少訂閱 snapshot 的替代 availability row 僅存在推導副本、不落地；但沒有找到明確的冷卻 child authorization fixture，故尚未驗證。F-WF5 普通子 claim 端到端不是此情境證據，不得宣稱通過；行為依 §13.5 第 13 列、§4.15a WP16 第 12 條。 |
| WP16-17 | 原文只寫 selector 推薦與 comparison 偏好，未明定 payload 欄位與 evidence 的產生條件；程式需要可驗證的契約 | 依 2026-10-29 GS1 定案與合併後 `harvest.rs`：selector 的 `recommended` 須屬 `seed_inputs` 且 BuildId 對得上 candidate，comparison 的 `preferred` 須為 left／right 解析出的候選 ID（非字面值）；合法產生 `Candidate(推薦 ID)`＋`Pass`、排序後 `CandidatePair`＋`Preferred{winner}` 的 evidence，其餘 payload／evidence 情形判 `OutputInvalid` 且不產生 evidence。行為依 §4.15a WP16 第 13 條、§13.5 第 48 列；此列只記錄原文與程式的差異。 |
| WP16-18 | 若 ShipCandidate 的 gate evidence 只照 gate 宣告的 `evidence_surfaces` 收取（例如僅宣告 `IntegrationTree`），會缺 `Base` 面，integration 適用性（要求 `IntegrationTree` 與 `Base`）不成立，evidence 已收取仍被無界重派 | 依 2026-10-29 GS2 定案與合併後 `harvest.rs::build_evidence` Gate 分支：subject 為 `ShipCandidate` 時把 `Base`（`ship.expected_target.commit` 的 digest）加入 required 集合；一般 `Candidate` 維持 gate 宣告的面、不補 `Base`。行為依 §4.15a WP16 第 14 條、§11.2 第 9 點、§13.5 第 48 列；此列只記錄「只照宣告面收取」與「現行程式於 ShipCandidate gate 補面」的差異。驗證邊界：兩個 `harvest.rs` 單元測試與一次派送 daemon 測試；不修改既有 gate 定義、testkit 預設，也不宣稱 RC 真實模型驗收完成。 |
| WP16-19 | 原文只寫 selector 與 comparison 的輸出契約，未說明 launch 如何把候選交給模型；若 prompt 只宣告欄位而 seed 對不到或 commit 取不到，行為不明 | 依合併後 `launch.rs::selection_prompt_section`：prompt 依 `seed_inputs` 列 candidate ID 與 commit（selector 列全部 seed、comparison 列 left／right 解析結果）及頂層 `recommended`／`preferred` 欄位指示；commit 取不到顯示「commit 不明」、seed 對不到顯示「seed 對不到 candidate」，兩者僅影響 prompt 文字，不留 Ready、不寫 `WorktreeAddFailed`，也未 checkout 每個 seed candidate。驗證邊界：兩個 `launch.rs` prompt 單元測試與 fake harness 的 `s9_generate_select_daemon_e2e`、`s9_pairwise_compare_daemon_e2e`，不視為真實模型選擇或 F-WF8 RC 實機驗收完成。行為依 §4.15a WP16 第 13 條、§13.5 第 49 列；與 WP16-17（輸出收取）、WP16-18（ShipCandidate Base）一致。 |
WP4 的實作期回寫以 WP4 合併提交 `f1681bf`（本回寫基準 `3349ca7`）核對；下列差異只記錄已核對行為與待交付邊界，不授權本文件包修改程式、測試或凍結契約，同小節後續回寫的 WP4 列由其接續編號（實作期修訂，見 §4.15a WP4）。

| ID | 偏差／缺口 | 處置（編排者裁決與程式核對） |
|---|---|---|
| WP4-01 | daemon 的 5 分鐘包絡觀測尚未接上主迴圈 | 2026-10-22 拆分 (3) 定判定函式由 WP4 提供、主迴圈接線屬 WP8；現 WP8 已接上 `m5_trial_sampler_tick` → `sampler_tick` → `observe_envelope_tick`，保留五分鐘節流。host watch 仍提供對照臂 stdin，不能由 daemon 取代；接線已交付不等於 RC 實跑已完成（實作期修訂，見 §4.15a WP8）。 |
| WP4-02 | submit 登記清單的來源 | WP16 開工前 G7 寫「registry 由 store 既有 m5 facts 讀取」；實際 `cli.rs::submit_issue_registry` 讀 J14 凍結包 `/etc/thala/m5-exit/issues.json`（`$THALA_HOST_ROOT/config` 的唯讀 bind），核對凍結 `issue_registry_digest`；讀不到或不符時只印警告、以空清單提交，store 僅接受已有 `rc_defect_added` 事件的 issue（fail-closed，但拒絕訊息不指出凍結包缺失）。依程式記錄，未改為 store facts。 |
| WP4-03 | resume 經 stdin 回報對照臂的 host 入口 | 第五次審查 #7 要求 resume 同樣經 stdin 回報；容器 CLI 已要求 `--control-group-stdin`。host 端只有 `m5 watch` 以 `docker exec -i` 送樣本；`thala-ctl exec` 只對 `intervene unclassified` 附 `-i`，`thala-ctl m5` 也沒有 resume 子命令，故經 thala-ctl 的 resume 讀不到 stdin，依讀取失敗路徑關閘並 `REFUSED`。另 `ops-log.sh` 的布林旗標清單未含 `--control-group-stdin`，此旗標不在命令列末尾時，下一個 token 會被當成旗標值，紀錄的旗標名與位置參數可能失真。待編排者指定 host 入口。 |
| WP4-04 | pair-run 的用量解析未交付；正式 pair-run 留 M6（2026-11-17 更新：已由出關整合修正包 C-04 接線） | `thala-ctl m5 pair-run` 已接上 `m5.sh` 分派；claude 樣本用量以與定稿相同的規則自 raw 解析、`first_review_passed`／`reviewer` 必須明確提供、`size_bucket` 依 `m5-size-1`、claude 憑證優先用長期 token（§4.15a WP6 第 22 條）。仍未交付：兩臂共池門檻自動核對、容器內實機驗收、非 claude harness 的用量解析（copilot 屬 WP4／SP3，樣本只能 `unobservable`）。 |
| WP4-05 | 讀取端未全面排除 `control_group` 保留列 | r57 要求依 harness 彙總與 `MAX(observed_unix)` 的讀取端排除保留列；`trial_envelope.rs` 的節流與高水位查詢、store `resume_suspension` 已排除，但 `facts/m5.rs::load_envelope_observations` 仍讀全表，遇保留列會在 `HarnessKind` 解碼失敗。目前無正式呼叫端；WP6 若消費須先排除。 |
| WP4-06 | `start_suspension_if_none` 不含關閘 | 第五次審查 #4 原文為「同一 IMMEDIATE 交易內檢查無 open span、關閘、插入 span」；實際函式只在同一交易內確認 active 凍結與無未結束 span 後插入，不動閘門。手動 suspend 與包絡自動暫停在呼叫前另以寫入先關閘（先關後開，開 span 失敗時仍關閉）；`harvest/throttle.rs::suspend_after_throttle` 開 span 時不關閘，要等下一次包絡觀測見到未結束 span 才關（見 WP4-01）。依程式記錄。 |
| WP4-07 | 第 3、17 項的 judgment 判定分工 | 第五次審查 #5 (c) 已落地：第 17 項的 DB 部分由 store facts 判定。§1.7 第 17 項原列的 `judgment_providers` 列數、`monthly_cost_cap_micros`、四點路由與金鑰形狀，實際在 host `thala_ctl_m5_check_judgment` 檢查，結果只餵 `HostFacts.judgment` 供第 3 項的 `jev`；該 host 檢查另要求 24 小時內有放行的 answer、無拒絕列，使第 3 項比「只報存在與否」嚴。host 尚不送 WP14 的五項原始事實，第 17 項在 WP14 交付前恆為 Fail。 |
| WP4-08 | Claude 週額度的 `trial_used_basis_points` 口徑 | 2026-10-26 再審 #7 寫「`trial_used_basis_points`＝token 合計 ÷ 換算值，向上取整」；程式先以千 token ÷ 換算值向上取整得週額度 basis point 用量，再依 §4.8 欄位語意除以包絡列上限換算為占比（萬分比），可行性閘同樣以前者比對上限。依程式記錄，兩者對上限的判定一致。 |
| WP4-09 | report／exit-gate 未驗 `preflight_digest` | r80 裁決接受 low-backlog：digest 只在 freeze install 的 ops 列記錄；report 與 exit-gate 不驗證該 digest。ops hook 僅在 `--file` 位於 `/etc/thala/` bind 路徑時取證，其他路徑不帶 digest。未擴張為定稿阻擋條件。 |
| WP4-10 | preflight 證據未綁凍結 digest | r80 裁決接受此已知限制並列 low-backlog。install 驗最新證據 `ready`、`evaluate_readiness(checks)` 一致及 `build_id == rc_build_id`；ops install 列記錄該證據 bytes 的 digest，但凍結紀錄本身沒有該 digest 欄位，report／exit-gate 也不驗證。 |

WP17 合併後核對（實作期修訂，見 §4.15a WP17）：

| ID | 偏差／缺口 | 處置（編排者裁決與程式核對） |
|---|---|---|
| WP17-01 | host `exec-root m5 gc-readback` 的受管 repo 快照在容器內 root／drain／active jobs／exit-gate 前置檢查之前建立；快照無保留上限，也沒有對應還原路徑 | `scripts/container/thala-ctl.d/exec.sh::thala_ctl_exec_root` 在呼叫容器子命令前執行 `thala_ctl_snapshot_managed_repo`，快照留在 `$THALA_HOST_ROOT/backups`。編排者 2026-11-08 標記 low-backlog，先記錄現況，不改程式、不宣稱有容量上限或復原流程；§11.5 已按此描述實際順序。 |
| WP17-02 | ReleaseSwitch 期間若仍有殘留計數，exit-gate 的 Fail 原因不含 `git_effects_gate_closed` | `final_exit_gate_verdict` 只在 cleanup 數值原本為 Pass 時追加 `git_effects_gate_closed`；若殘留已令 cleanup Fail，原因只列 cleanup 項目。編排者 2026-11-08 標記 low-backlog，保留現行行為，不改程式。 |
| WP17-03 | WSL 時鐘倒退時，剛結束的 job 可能因 `terminal_unix > report now` 暫時被視為無效 | `report::run` 以當下系統時間傳入定稿路徑；`trial_jobs` 只把 `start <= terminal <= now` 的終態時間接受為有效。依編排者 2026-11-08 裁決維持 fail-closed，T4 操作上待時鐘追上後重跑，不回寫終態時間或放寬判定（§11.5 第 7 點）。 |

WP8 合併後核對（實作期修訂，見 §4.15a WP8）：

| ID | 偏差／缺口 | 處置（編排者裁決與程式實況） |
|---|---|---|
| WP8-01 | host capture 目前只擷取 IPv4 | 2026-10-27 編排者接受為已知限制；目標可見 IPv6、位址無法確認或執行中出現 IPv6 時拒絕部分證據，該 session 以 NoHostEvidence fail-closed。完整 IPv6 不在本文件包實作。 |
| WP8-02 | 2026-10-27 裁決要求外連兩表各加 mutation_audit，已合併 migration 沒有這些觸發器 | `egress_resolutions`／`egress_verdicts` 有 append-only 守衛、schema 清單與 witness_bump／基線；只有事故三表另有 mutation_audit 觸發器。本規格按程式記錄差異、不假稱完整，後續處置由編排者決定，不改程式。 |
| WP8-03 | 原裁決的表／欄名稱與現行 DDL 不同 | 實名採 isolation_incident_resolutions／isolation_incident_cleanups；egress_resolutions 是每 job attempt 一列的 hosts_json／ips_json／unresolved_json＋recorded_unix/seq，egress_verdicts 用 verdict_json／egress_suspect＋recorded_unix/seq，沒有原摘錄的單欄 host／addrs／resolved_unix 或 reason／evaluated_unix。§4.8／§4.13 已對齊，不改既有程式。 |
| WP8-04 | root checkpoint 掛點與原規劃不同；需 root fixture 非普通 gates 證據 | 實際共用路徑集中 uid_lease::recover_one，在 processes_cleared 前寫 AgentExited；BeforeHarvest 用 harvest_digest_events 逐請求重算。root fixture 明示 ignore 且缺條件 fail，由 WP18／CI 顯式執行，未在本文件回寫宣稱實機通過。 |
| WP8-05 | 未啟動事故的兩個 Failed(Sandbox) 歷史方案已撤銷 | 10-29 ISO-1～7 取代 fail_unlaunched_job 與 accept_job_result 空 runtime 特例；不加 isolation_suspect SQL 欄，job suspect 依事故歷史推導，清理失敗 UID 保持。 |
| WP8-06 | witness 掃描未掛入 sampler，與 10-22 拆分規劃不同 | 沿已合併 WP5 Core tick 的 60 秒掃描，不重複取樣器掃描；WP8 sampler 只接包絡觀測與 egress 取樣。host audit 仍只能經 stdin，不因保留的 load_host_events 輔助函式而授權 daemon 讀 host 檔。 |
| WP8-07 | 已合併公開型別 IsolationIncidentRecord／EgressResolutionRecord／EgressVerdictRecord 尚未列入 EXACT_WHITELIST | 現有 Rust naming lint 依 Record 後綴接受這些型別，但將 pub struct 宣告加入規格 code block 會破壞「抽取集合＝白名單」檢查。此包以 §4.3a／§4.8 欄位表記錄精確契約，保留凍結的 naming.rs／naming_lint.rs；機械抽取白名單的同步由編排者另行授權，不把命名通過視為該同步已完成。 |

其他待記項仍由各負責包與編排者後續追加，格式沿 m4 §14.6：ID｜偏差／缺口｜處置（編排者裁決）。SP1～SP5 結論、WP0 的行號重 grep 報告、input 逐 attempt 複製點核對（N-6）、Blob 降級與否、各包合併偏差各記一列；r2 追加待記：`connection.rs` 全部可寫連線開啟點清單（WP3）、`resource_capacity_wait` 取得 active 授權最小值的方式（WP7）、`volume adopt` 參數形狀（WP17）；r3 改為：F-ISO8／F-EGR9 逐組合實機證據登記（WP18、T2），~~codex 驗收（F-CDX4 等）不在 M5 登記範圍（m5-owner-5）~~ 已取代；現由 WP18 在 M5 RC 實跑 F-CDX4、codex 並行 UID 重驗與含 codex 的 F-EGR9，全過並經編排者登記才啟用與納入凍結 Full（實作期修訂，m5-owner-69）。`evidence.producer_kind` 欄名已於 r2 核對為 `0002_m2.sql:104`，不再待記。r4 追加待記：SP6 結論（curl 是否在執行期 stage、旗標支援、JEV schema 與 usage 形狀、`question_revision`）、`spec_template` 的 Spec JSON 佔位符格式定稿（WP16；r7c：已記入 WP16-06）、非 `SatisfyUntilDone` 子 claim 結案是否需要 `Merge`（WP16，§11.2 第 8 點；r7c：已由 m5-owner-64 裁決，見 WP16-01）、host 紀錄與 `local_addr` 的對應實測（WP8＋WP14）。

### 14.7 實作風險

| # | 風險 | 緩解 |
|---|---|---|
| R5-1 | `next_step.rs` 三段同時變更（WP7 資源段、WP12 選模段、r4：WP16 子 claim 段）產生衝突或語意交錯 | WP0 掛點分段；依序 WP7 → WP12 → WP16 合併、後者 rebase；F-TIER4、F-LIM5、F-CHD12 守 M1～M4 行為 |
| R5-2 | P4 daemon 串接首次揭露規則與執行端不一致（scope R-05） | WP7 先做 F-P4-1；T1 前以 fixture repo 演練 |
| R5-3 | copilot 非互動只接受 argv prompt，或 owner 本月不啟用 | I-CP2 fail-closed：永不 dispatch；Q-D13 決定 T1 是否等待 |
| R5-4 | pi 1.3.0 的 Vertex provider 名稱或認證與預期不同 | SP2 先行；WP9 先以 fake 驗管線；值以 spike 寫回 §9.4 |
| R5-5 | codex 設定鍵或 `env_pointer` 找不到 | 改 launch 覆寫參數；仍不行則容器 codex 維持停派（Q-D14），記已知風險 |
| R5-6 | 額度中途耗盡（scope R-01）或 Vertex 429 拖長 T2 | 包絡、可行性閘、per-provider 上限、冷卻與暫停；耗盡造成的失敗照計 |
| R5-7 | 0006 與 hot release／fixture 版本衝突 | N-5 全部依賴點同步；F-MIG2～F-MIG4、F-MIG7 |
| R5-8 | witness 漏掉某寫入路徑造成假陽性 | WP3 以靜態掃描列出所有 INSERT 路徑＋F-WIT1 長跑；有 confirm 流程 |
| R5-9 | 探針拖慢 launch 或本身成攻擊面 | 固定 syscall 集合與 schema、單次 <50 ms 預算（T0 量測） |
| R5-10 | 自我託管衝突（scope R-03） | RC 凍結；hotfix 只走 bug claim＋介入；需 migration＝作廢重來 |
| R5-11 | r2／r3：AFTER INSERT／UPDATE／DELETE 稽核觸發器拖慢熱路徑（`jobs` 頻繁 UPDATE）或某條寫入路徑未經 store 連線（含 migration seed）而產生假陽性 | 觸發器只 INSERT 一列；r3：helper 收斂、開檔點表與 seed 前安裝、F-MUT8 靜態掃描；F-MUT2 跑 M1～M4 全測試、F-WIT1 長跑零未成對；殘餘誤報走 owner 沖銷（F-MUT6），不重置歷史 |
| R5-14 | r3：`mutation_audit` 與 `state_witness` 稽核列在長跑中成長 | `witness_bump` 每交易每表合併；T0 實測校正 §6.6 第 7 點估算；凍結期間不壓縮、試跑後 `doctor compact-audit`；M6 凍結期間壓縮另定規則 |
| R5-12 | r2：WSL2 核心無 `nf_conntrack` 或 SNI 擷取不可行 | SP5 先行；不可行時回報 owner（Q-E6 選項 (b)：降回取樣器＋明寫限制），不得默默以取樣器當必要證據 |
| R5-13 | r2：copilot CLI 不接受只開 Copilot Requests 的 fine-grained PAT | m5-owner-34 已改為沿用 owner 既有登入，不再以另開 fine-grained PAT 為前置；離線只驗一般非空檔，可非互動另由 F-COP8 驗（實作期修訂，見 §4.15a WP11） |
| R5-15 | r4：子 claim spawn 交易跨 claims、authorization、budgets、ledger、lanes、spawn、clock 七張表，任一順序錯誤即被觸發器拒絕；或 M1～M4 的子 claim 測試因新增 `Producer`／`NextAction` 變體而改變結果 | 順序寫死在 §11.2 第 4 點並由 F-CHD2、F-CHD8 逐語句注入驗證；F-CHD12 跑全部既有測試並掃描期望值未改；舊子 claim（無 spawn 列）走既有路徑 |
| R5-16 | r4：JEV API 的 schema、usage 欄位與單價不明，或執行期 image 沒有 curl | SP6 先行（離線讀文件與既有腳本＋一次核可費用上限的最小真呼叫）；未確認前 WP14 只以 fake 端點合併；缺 curl 由 WP14 依 §13.5 第 16 列加入執行期 stage |
| R5-17 | r4：host 紀錄無法區分 UID，daemon 的 JEV 外連可能被誤記到同時段 job | 以 `local_addr` 精確歸因（curl `-w`），缺時以時間＋remote 位址；序列化呼叫降低重疊；仍對不上則判 Violation（寧誤報），由 F-EGR10 實測校正 |

---

## 15. 與 M6 的銜接（M5 必須留下的能力與證據）

| M6 條文（行號） | M5 留下 | 落點 |
|---|---|---|
| M6 第一項：動態調度（m5-owner-70） | 策略檔切換、各家守門線、到期額度優先、同級輪替、429 冷卻、登入失效探測、難題重拆列 M6 第一項；M5 不實作這組動態策略，host 腳本的開發過程即策略驗證；M5 原有靜態路由與限流保護照既有契約 | §14.3e |
| M5 PASS 後執行 C9 replacement（L2234） | 出關報告三態判定、owner 簽核（Q-A14）；INJ-10 fixture legacy 證據；J11 第 15～17 步補證（F-RC3） | WP19 |
| M6 前 intervention／direct-subagent 量化 release gate（L2359；§19A L2457～L2463：介入與成本**嚴格低於** baseline） | 同一套凍結、lane、介入、ops 稽核、witness、報表、價格表、對照組 schema；報表已同列 M6 口徑（<1.0×）；M6 只需新凍結 | §5～§7 |
| handoff 後主 agent 不直接實作、break-glass 例外（L1936） | `thala intervene` break-glass 流程、follow-up、readiness 門檻 | §6.5 |
| JEV 逐用途 qualification（L1297） | `judgment_shadow_*` 資料集（r4 改名）、`judgment_provider_calls`（含成本與缺失原因）與 `QualificationKey`；`capability_tier_sets`、`review_quality`；r4：可抽換的 `JudgmentProviderPort` 與契約測試——M6 若要 auto-adopt，須在 Core 推導前預先取得 provider 回覆並以 domain 的 `JudgmentPort` 包裝（`derive_next_step` 是同步純推導，M5 一律收 `DeterministicFallback`）；shadow 不得被當已 qualified（N3） | §10 |
| r4：子 claim（m5-owner-13） | Core 自動建立（深度 1）、授權逐欄收窄（r5：父授權變更同步收窄）、r5：`budget.rs` hold 類 reservation 與子樹結算檢查點（m5-owner-23）、冪等交易與觸發器；巢狀子 claim、子 claim 失敗後自動重建、`SatisfyUntilDone` 子 claim 留待 workflow 深化（L2274） | §4.3a、§11.2 |
| Thala 自己的交付由主 agent final approval（L1932） | 本機 merge＋原樣推送（`m5-trial`）＋bypass audit；r2：`m5-trial` 上的 cohort 修正如何回 main（隨 M4／M5 PR 或另開 PR）由 owner 在 M6 前決定 | §5.9、§8.5 |
| capability tier 與 first-review quality 進選模（L1501「qualification 達標後才改排序」） | `ModelEvidenceView`、tier evidence revision | §10.4 |
| 缺實證項 | 依 §1.4 列 M6 待補：F-RC2（D-15 的 WP14c 完整補證）、真 copilot F-COP8（若豁免）、真 Vertex F-VTX8（若缺）、Windows W-1（Q-C1）。（實作期修訂，m5-owner-69）：~~容器 codex 驗收整個列 M6~~ 已由 m5-owner-69 取代；F-CDX4、codex 並行 UID 重驗與含 codex 的 F-EGR9 已移回 M5，三項全過並登記是 M5 啟用門檻；F-RC2 不取代也不延後該門檻 | WP19 |
| codex 驗收去向（歷史移 M6 已取代） | （實作期修訂，m5-owner-69）：原 m5-owner-5／62 的「codex 驗收移 M6、M5 恆停派」安排保留於歷史裁決列；現 F-CDX4、codex 並行 UID 重驗與含 codex 的 F-EGR9 在 M5 由 WP18 以 RC 驗收並經編排者登記，通過後才啟用、凍結 Full 才納入。M5 留下設定層停用、派工閘、逐組合 UID／host 外連證據與啟用登記供 M6 沿用；未過維持 false、回原路由並回報 owner，不能用 M6 待補名義先開派工 | §9.1～§9.3、§13.2 |
| r2 新增的延續 | host 層 egress allowlist（nftables 對容器出口白名單，從「驗收」升為「封鎖」；r4：須涵蓋 daemon 主體的 judgment provider 端點；r5：M5 的容器內 CONNECT 代理只防程式錯誤，M6 的封鎖應讓 judgment UID 的直連在網路層不可能）；mutation audit 與觸發器集合比對沿用到 M6 的量化 release gate；owner 簽註載體沿用；r3：`mutation_audit` 壓縮若需在 M6 的 active 凍結期間執行須另定規則（0006 已把刪除條件寫進觸發器，M6 只需新增規則或新 rollup 守衛，不需 DROP TRIGGER）；沖銷旁表與 `detection_key` 沿用 | §9.3、§6.6、§5.10 |
| 去向登記 | Q-C2（token 單位 budget → M7）、Q-C3（TTL 拆分依量測）、Q-C5（JEV 引用查詢 → M6 前；到期回收已依 owner R62 在 M5 實作）、Q-C7（O-30）、D-21、D-36、D-40 | §0.3 |

---

## 16. 已知限制

1. **稽核是偵測，不是預防**：`ops.jsonl` 的 hash 鏈能抓「誤漏」；r2 的容器內簽收讓已簽收的歷史無法無痕改寫，但最後一次簽收之後的尾段仍可被同一操作者重寫。witness 只涵蓋 append-only 表的筆數；r2／r3 的可變表 INSERT／UPDATE／DELETE 稽核靠 store 連線的 TEMP 觸發器作來源證明，同帳號操作者在直連上自建同名 TEMP 觸發器或手寫 `attested` 列即可偽造；先 DROP 觸發器、改完再重建，只有在 DROP 期間被檢查才會被 `TriggerSetDrift` 抓到；「刪一筆再插一筆」的等量竄改在觸發器存在時會被 `*_no_delete` 擋下，停用觸發器後則只剩筆數比對。**r3 的 REPLACE 覆蓋範圍**（finding 1）：(a) 28 張受稽核可變表——直連 `INSERT OR REPLACE` 不論 `recursive_triggers` 設定都留下未成對的 INSERT observed，DELETE＋INSERT 留下兩筆，皆被抓；store 連線（`recursive_triggers=ON`）在有 `*_no_delete` 的表上 REPLACE 會被既有守衛 ABORT；(b) witness 涵蓋的 append-only 表——直連 REPLACE 筆數不變，以 `rowid_gap` 偵測，限有無條件 BEFORE DELETE 守衛且非 INTEGER PRIMARY KEY 的 56 張；`image_adoptions`、`volume_identity`、`egress_samples`（INTEGER PRIMARY KEY）同鍵 REPLACE 時 rowid 與筆數都不變，**偵測不到**；witness 內但無 DELETE 守衛的 9 張可變表由 (a) 涵蓋；(c) 不在稽核也不在 witness 的 7 張簿記表（`sequence` 等）不偵測；(d) 先 DROP 稽核觸發器或在直連自建同名 TEMP 觸發器都可規避（偵測級）。`VACUUM`／`VACUUM INTO` 在 SQLite 3.45.1 實測保留 rowid，備份還原不會掩蓋或製造跳號。X3「直接 DB／state／workspace 救援＝0」因此是「在偵測能力內為 0」，出關報告必須明寫（Q-D9）。
2. **`docker exec`／直接 `sqlite3` 不經 `thala-ctl`**，不在 ops 紀錄內；只有 witness、可變表變更稽核、worktree 摘要與 break-glass 自報補位。worktree 摘要只比對 agent 結束到 harvest 之間；agent 執行期間由外部直接改 worktree 與 agent 自己的修改無法區分。`/state` 下 SQLite 以外的檔案仍只靠自報（`DirectState`）。
3. **外連驗收**（r2）：host 端 conntrack＋SNI／DNS 紀錄是必要證據，但需要 owner 在 host 執行 sudo，且以時窗與容器端位址對 job，同時段多個 job 時可能把一筆連線記在多個 job 上（寧誤報）；QUIC 等抓不到 SNI 的連線只能以 IP 比對；容器內取樣器仍可能漏掉極短連線。是驗收證據，不是封鎖；封鎖（host 層 egress allowlist）列 M6。
4. **探針證明「當下沒洩漏」，不能證明「不可能洩漏」**；r2 的 agent 前後兩次探針縮小了「agent 期間改權限」的盲區，但兩次之間的瞬時狀態仍不可見；`danger-full-access` 維持，隔離強度全賴 UID 租約與檔案權限。
5. **codex 真實驗收**（實作期修訂，m5-owner-69）：~~m5-owner-5／62：codex 實機驗收整個列 M6，M5 期間容器 codex 恆停派~~ 已取代。現納入 M5：出貨預設 false，WP18 在 RC 以 F-CDX4、真 codex 2 路＋其他 harness 1 路 UID 重驗、含 codex 的 F-EGR9 全過並經編排者登記後才啟用，凍結 Full 才含 codex:gpt-6-luna；未過維持停派、回原路由並回報 owner。UID／外連結論只適用實際凍結且有證據的組合，fake 同 argv 不能取代真場次。m5-owner-4 的三項安全條件完全保留。WP10 的預設 false、roster／tier 追加與啟用路徑是待交付（§4.15a）；本文件修改與普通 gates 綠燈不代表 RC 已驗收或容器已啟用。F-RC2 仍為 D-15 補證，不作上述啟用門檻的替代。
6. **copilot**：owner 帳號本月停用非互動（m5-owner-3a）；未啟用且未豁免時 T1 無法起算（Q-D13）。路由版本一旦凍結不可中途更換。r2：`Full` 路由下 copilot 是 argon builder 唯一合格的 reviewer，copilot 不可用時 argon 不再當 builder（§10.2 第 6 點），長時間不可用會以 `external_exhaustion` 暫停並拖長 wall time。
7. **Vertex、codex、copilot 的鍵名與旗標**以 SP1～SP3 為準，host 外連紀錄的方法以 SP5 為準；spike 未完成前對應包不得合併行為變更。
8. **N=8 統計力有限**：p90 與最差 10% 在 n=8 時各只代表 1 張；報表附每個 work item 明細供 owner 判讀（scope R-15）。
9. **主機負載**（load 約 11、他專案長跑容器共存）污染 wall time；報表附 load 取樣、對照組交錯，但不能消除。r2：Timeout 以 raw 判定，主機負載與外部耗盡都會直接吃掉 48 小時，不給扣除。
10. **對照組是同期而非歷史**，成本約加倍；額度不足時 X7「實作完成、缺實證」。r2：對照臂的 scratch merge 不經過真 merge queue 與 target 前進，口徑已盡量對稱但不完全相同，報告須寫明。
11. **tier 表數值是佔位**（§4.10）直到 owner 以 evidence 取代；佔位值下的驗證只證明規則執行正確，不證明分級正確。
12. **JEV shadow 只覆蓋四個決策點**（r4：經 daemon 內 judgment provider 呼叫，仍只作 shadow）；ClaimOrSkip、TaskTypeAndDefaultWorkflow、ReviewFindingClassification、FailureClassification、PrCommentBlocking 不在 M5 shadow 範圍（S6 原文未列）。
13. **PR snapshot 無 production 消費者**（O-05 維持）；S8 只驗 provider 健康、conditional refresh 與 budget 行為；304 是否計 rate limit、secondary limit 行為以 SP4 實測回寫本節（D-23）。
14. **沿用 M4 已知限制**：威脅模型 B 不防容器逃逸、release-probe 無網路隔離（D-38）；opaque token 外洩偵測（D-36）；憑證不回寫（D-37）；pi 的 token 在 pi 程序環境被子程序繼承（D-16，Vertex 與 copilot 同；r2 以最小範圍憑證降低外洩後果，不消除繼承）；skill 絕對路徑 symlink 懸空（D-43）；spike 只在 WSL2／Docker 28.4.0／debug build（D-41）。
15. **Windows**：M5 只保 Windows CI 綠與 M3 行為不退化；W-1 列 M6 前置（Q-C1）。
16. **owner 簽註**（r2）：簽註以 owner 帳號的 commit 為準，與凍結檔簽署同一信任模型——能證明「owner 帳號 commit 了」，不能證明 owner 本人逐筆審閱；簽註數量多（lane、skip、撤回、暫停、沖銷、範圍、保護、豁免），會增加 owner 的負擔。
17. **三分支**（r2）：`m5-trial` 上的修正在 M5 期間不回 main；與 main 的分歧隨試跑時間增加，回併成本由 M6 前的 owner 決定承擔。
18. **`mutation_audit` 保留**（r3，finding 5）：凍結 active 期間不壓縮，稽核列隨試跑線性成長（§6.6 第 7 點估算在 10⁶ 列量級）；彙總後明細只留 rows digest，事後無法逐列重看已彙總範圍（只壓縮全部成對的範圍，不影響任何判定）；`facts_seq_hint` 是觸發當下讀到的序號，不是該寫入取得的序號，只作對照；0006 不用 SQL 牆鐘，所以稽核列本身沒有時間，時間對應要透過 `facts_seq_hint` 與 decision／job 的時鐘旁表間接取得。
19. **break-glass 的 follow-up issue 驗證依賴 forge**（r4，m5-owner-8；r5 改，m5-owner-21）：讀回由 forge worker 代取並留快照，定稿採 24 小時內最近一次 HTTP 回應——GitHub 一時不可用不再擋定稿，但從未取得回應（無 token、budget 耗盡）時判 `Unverifiable` 並阻擋。讀回能證明「issue 存在、不是 PR、作者在白名單、含本筆標記、建立時間不早於事件 300 秒以上」，不能證明 issue 內容確實描述該次故障（由 owner 在簽核時判讀）；標記可以在 issue 建立後補貼（容許「先開 issue、事後登記」的正常流程），所以「先開無關 issue、事後改寫成 follow-up」只受 300 秒與作者白名單約束。claim=None 的 break-glass 不計入介入統計（m5-owner-25 不加門檻），若 Thala 經常需要不綁 claim 的救援，X2 數字會比實際情況好看——報表的 `unattributed_break_glass`、`unattributed_non_direct` 與 readiness 事件數是唯一揭露。readiness 以時間聚類計事件：兩次相隔超過 gap 的恢復若都沒有任何自動偵測列、又被主 agent 合寫成一列，會少計一次（r5，finding 6）。
20. **子 claim**（r4，m5-owner-13）：深度上限 1、子 workflow 不得為 `SatisfyUntilDone`、失敗後不自動重建；授權範本沒有 allowance 時連主 agent 核准的子 claim 也無法建立（沒有預算數字）；r5（m5-owner-23）：hold 在**子樹全部終態**之前全額占父 budget——子 claim 結案後、被取消的 job 尚未 terminal 期間也一樣，父 claim 可能在這段時間遇到 `BudgetExhausted`；子 budget 上若有 reservation 永遠停在 `Reserve`／`Bind`（M4 既有收斂路徑未處理的異常），hold 永不結算，只會以 `ChildHoldPending` 告警、需人工處置（屬介入）；直連 `INSERT claims` 建子 claim 在 SQL 層不被阻止，只被變更稽核與 `SpawnRecordMissing` 偵測與阻擋（finding 8）；spec_template 的佔位符格式由 r4 定義，M1～M4 既有的 workflow 宣告若用其他格式會以 `SpecTemplateInvalid` 阻擋。r7c（m5-owner-64；實作期修訂，見 §4.15a WP16）：spawned 子 claim 就緒後只能等父整合，子樹結案取決於父 claim 結案——父 claim 長期不結案時，子 claim 與 hold 一起懸著，而「子 claim 長時間等待父整合」本輪沒有 doctor 告警（需新 `DoctorKind`，不做，§14.6 WP16-13）；級聯失敗的 fail-closed view 只揭露結案交易錯誤，不是長等告警；子 claim 的 DoneRecord 指向父的 ship／merge，不是子 claim 自己的 merge；lineage 只證明子產出「被宣告為 integrator 的輸入」，不證明子 commit 的內容確實合入父 candidate（可選的 `GitHistoryPort` 祖先檢查本輪不要求）。冷卻模型子授權端到端缺明確 fixture，未驗證且不以普通 F-WF5 代替（WP16-16，見 §4.15a 第 12 條）。
21. **daemon 內 JEV client 與容器內代理**（r4，m5-owner-14；r5，m5-owner-22、-24）：TLS 沿用系統 CA、不 pin 憑證；金鑰由 daemon（root）讀取，威脅模型 B 下 daemon 被攻陷即可取得金鑰；r5 的記憶體衛生（`JudgmentApiKey` 遮蔽與歸零、無 core dump）只縮小意外外洩面，curl 程序記憶體中仍有金鑰（同 UID 或 root 可讀）。**容器內 CONNECT 代理是防程式錯誤的強制，不防惡意 root**：它保證經代理的流量只到 `api.typesafe.ai:443`、他 UID 連不進代理，並讓繞過代理成為可偵測的異常；但 daemon（root）可不經代理連線、改代理或改取樣結果，judgment UID 的程序若因程式錯誤直連，容器層仍無法當下阻止（無 `CAP_NET_ADMIN`、不建 netns，M4 政策不變），只能由取樣器（可能漏掉極短連線）與 host 紀錄事後抓到；對端 UID 以 `/proc/net/tcp` 查得，非 Unix socket 的 `SO_PEERCRED`；代理以容器 resolver 解析，DNS 被竄改時只能靠「解析到非公網位址即拒」與 TLS 憑證驗證擋住。外送 body 是型別化白名單，但模型 id、任務類別、計數等仍是可推論試跑內容的資訊（owner 已以 m5-owner-24 接受此範圍）。JEV 呼叫成本只以 usage 或上限估算，最終以 TypeSafe 帳單為準。
22. **provider 抽換只驗證到契約層**（r4，m5-owner-16）：M5 只有 JEV 一個真實作與一個 fake；第二個真實 provider 的題型對照、qualification 與成本模型都未驗證，抽換時需各自補 SP 與契約測試。
23. **follow-up issue 的自報時刻與事後編輯**（r6，N7）：主 agent 宣告列的 `occurred_unix` 是自報（可回溯到記錄時刻前 7 天），issue 又可在讀回後被編輯——讀回只證明「讀回當下」含本筆標記、作者在白名單、建立時間不早於自報的事件時刻 300 秒以上。作者白名單通常就是主 agent 使用的帳號，所以「拿 7 天內開過的舊 issue 補貼標記、同時把 `--occurred` 往前報」可以通過檢查。建立時間的下界已隱含（created ≥ occurred − 300 ≥ 記錄時刻 − 7 天 − 300 秒），不另加規則；能縮小這個面的只有 owner 簽核時對照 issue 時間軸與 witness、變更稽核、ops 自動列的偵測時刻。定稿後的編輯不影響已寫入的 `follow-up-issues.json`。標記採完整比對（§4.4 `follow_up_issue_markers`），不會因前綴相同而誤判。
24. **代理 listener 檢查的時間窗**（r6，N6）：daemon 在每次 curl 前確認 `127.0.0.1:<port>` 的 LISTEN socket 屬 judgment-proxy UID，但檢查與 curl 連線之間若代理恰好退出、他 UID 搶綁同埠，curl 會對錯的對象送 CONNECT；TLS 端到端使金鑰不外洩，且沒有放行的代理事件可配對，不會產生 `answer`，只會記成失敗嘗試，doctor 揭露。
25. **witness 掃描失敗只記 stderr**（編排者 2026-10-28；實作期修訂，見 §4.15a WP5）：`witness_scan_paced` 的失敗仍占該次 60 秒節流、不阻斷 Core；連續失敗沒有持久 doctor 告警。report／exit-gate 仍須各自重掃；不能以週期 tick 已運行當成稽核通過。
26. **confirm 的 epoch 識別依 detail 前綴**（編排者 2026-10-28；實作期修訂，見 §4.15a WP5）：CHECK 只允許 detected_by_witness 帶 detection_key，故 confirm 列由 `main_agent_declared`＋`break_glass`＋「確認 witness 介入 {id}，」前綴識別。偽造此組合可能使 epoch 多加、重寫一列自動偵測，屬 fail-closed 的多報，不是密碼學證明的 confirm 關係；未新增欄位。
27. **ops idle 與 doctor 的輸入範圍**（實作期修訂，見 §4.15a WP5）：ops 載體不含 actions，idle 的 Direct* 檢查在 ops 路徑收到空集合；候選含 BreakGlass 或未列命令仍不能判 idle。active 查詢也納入開放 lane，時間窗只檢查凍結起點、沒有 now 上界（§14.6 WP5-02）。doctor 只有明示 `THALA_OPS_LOG` 才比對 receipt；無該輸入時未出現 `OpsReceiptMismatch` 不證明鏈一致。report 的 stdin／finalize 全鏈仍須 WP6 接線與驗收。
28. **冷卻模型子 claim 的端到端證據**（實作期修訂，見 §4.15a WP16 第 12 條、§14.6 WP16-16）：程式的 provider 冷卻 overlay 保留非 pi 持久授權，缺少 subscription snapshot 時於推導副本合成可用列且不落地；但目前沒有明確 fixture 覆蓋冷卻模型的子授權端到端行為。普通 F-WF5 子 claim 流程不構成冷卻證據，此項未驗證，不得宣稱已通過。


### P13 整合契約追加（R100；G0～G4）

本節追加 R100 定案，不覆寫 R99 原始紀錄或既有 freeze。

- §9.6「編排者措辭更正」：R99 的 JobUnits×1000 不是訂閱／API 的通用單位。不可觀測的 Claude 用該 job 持久訂閱 `quota_pct×100 bp`；pi 用歷史 API token reserve，驗 profile 與 kilo_tokens 單位。Requests 按凍結 job 數計一次，與 token 可觀測性無關。預留缺失、零值、溢位仍拒絕；原始 usage 不回填。高水位、估算筆數、來源與兩臂用量須揭露。此變更不改 R85 報表成本估算。
- §7.4：host control evidence 新契約為 `m5-control-2`。builder 與 reviewer 用量分開；review 包含候選 commit、實際 reviewed commit、raw SHA-256、起迄時間與用量。歷史 v1 仍可讀；新 freeze 選 v2 時，缺少完整 review 不得接受。實際 reviewer 執行與 raw 核對由下一批 G5 接續。
- §5.7：v7 升級與回滾候選均須支援 `m5-control-2`；SQLite schema 相同只是必要條件，不能因此將 8ca66d9 當成合格回滾目標。不得新增 SQLite migration、protocol 或 monitor wire 變更。
- §5.4／§7.3：`min_cohort_items=5` 不變，X2／T2 ≥8 維持人工核對；coverage cap 按同 freeze 全 lane 合計。
- §6.4：resume 仍按 manual_retry；upgrade-image 與內部 up 各依既有分類歸屬，有 active claim 時不得自行合併或豁免。
- §7.2(j)(q)／§8.4：正式並行視窗只計本 freeze 根 claim；成員可輪替。Select 等人工等待即使短於 300 秒也不橋接，沒有精確起點時保守切斷交接間隙；不得以最新 derived view 或可刪通知重建歷史。1800／300／3 門檻與 global=4 不變。
- §9.6(4)：無 span 的 trial_envelope fail-closed 也須經正規 resume 完整覆核；通用 reopen 不得繞過。isolation 拒絕不得留下半套手動暫停。沒有更新可驗證額度訊號時不解除耗盡停止。
- §9.3／§7.2(t)：擷取完整性包含 boot、process、container、IP 身分、來源、正常停止與時間覆蓋；stderr、丟包、死管線或身分漂移永久保留失效紀錄。非空 JSONL 不等於完整證據，舊 JSONL 不自動升格；升級身分改變不可透明接續。
- §9.8／§10.3：watch 包絡回報採短週期與 deadline；低磁碟關閘後持續 heartbeat，慢 df／status 不得阻塞；檢查運行期 JEV 狀態，完整 J13 僅供安裝。daemon 的重複包絡錯誤須節流。

#### P13 測試變更授權登記（F-CHD12）

授權依據：R100 最終整合清單 G0～G4，以及本批交辦明示的「更新不可觀測 usage 預期、保留真正歸屬失敗／受損 provider 拒絕」。不更新 `e5a90d9` 基準、不放寬 M1～M4 assertion；以下 M5 fixture／測試在該基準尚不存在，故不新增會成為 stale allowance 的基準 manifest entry。

| 測試／fixture | 變更及理由 |
|---|---|
| `trial_envelope::usage_attribution_tests::unobservable_trial_usage_is_refused_for_request_limits_too` → `requests_unobservable_usage_is_counted` | R99／G1 明示 Requests 不受 token 可觀測性影響；拒絕預期改為 `(1,10)`。token 缺 reservation 的拒絕斷言保留。 |
| `report::inputs::tests::x7_control_sample_schema_matches_record` | G0 將 schema id 從 v1 改為 v2，fixture 補完整 review；欄位全集相等及 additionalProperties=false 斷言保留。 |
| `m5_trial_gate::control_sample` | 新 optional review 欄設 None，只維持 v1 歷史樣本，不改原有斷言。 |
| `m5_store_api::par_seed`／`par_job` | G2 正式視窗改限本 freeze，fixture 補真正 freeze／首次授權／提交時鐘、trial target；selector 以持久 workflow producer 名與 stage id 表示。原時長與門檻斷言不變。 |
| `measurement::tests`／`report::follow_up` 的 report literal | 新增歷史視窗欄位設空集合，原斷言不變。 |
| `m5_report::Evidence::write_bytes`／`Fixture::run_cli` | G4 正向擷取 fixture 補停止收據、raw／events digest、來源 stderr 與既有精確時間窗；正式 stdin 傳同一收據。原 raw violation、摘要不符與定稿拒絕斷言保留；缺收據、partial、範圍不足及 invalid 另有 P13 反例。 |

P13 可持久對帳的 fail-closed 統計以新建 validation 閘門 episode 計，不宣稱逐 tick 錯誤總數；已知區間列 facts seq，`duration_seconds=unknown` 不換算停擺秒數。watch heartbeat 每 30 秒；取樣工作完成後於下一個 30 秒 tick 重啟，每項外部呼叫 deadline 10 秒，慢診斷不阻塞 heartbeat。

`m5_report_owner_control_raw_reaches_finalize_validation` 保持 v1 歷史樣本與原有斷言，改讀封存的 `docs/m5-control-group-v1.schema.json`；新正式 schema 仍為 v2，歷史 schema 不作 v7 定稿替代。

P13 host fixture 補充登記（同屬 R100 G0／G4 授權）：

- `m5_ctl_watch_uses_600_second_default_interval` 改名並驗 30 秒；`m5_ctl_watch_low_disk_opens_host_disk_gate_and_blocks_dispatch` 從成功關閘後退出 3 改驗持續監看直到測試外層 deadline（124），另驗 heartbeat；實際 `HostDiskLow` 阻擋派工的斷言保留。三個無法確認關閘的反例仍要求退出 4；告警允許 stdout 或 stderr，內容斷言不移除。
- `m5_ctl_watch_reports_updated_control_samples_each_iteration` 與缺／壞樣本 fixture 的 sleep stub 等待該輪輸出完成後才換樣本／停止，以配合獨立 heartbeat；仍驗兩份不同 stdin 回報，不縮減成單次取樣。
- `m5_egress_capture_scripts::StubEnv` 補 container ID；已知 stderr 前綴 fixture 延長來源輸出間隔，讓新增身分初始化後仍能觀察 partial prefix。來源完成／失敗斷言不變。
- `wp14d_scripts::DOCKER` 補 `thala.control-evidence=m5-control-2` 的 image metadata 回覆；既有回滾錯誤及保留原容器的斷言不變。
- G4 額外接線 `scripts/container/thala-ctl`：僅 `m5 watch` 走串流，避免頂層一次性收集 stdout／stderr 把長跑告警緩衝到命令結束；仍經原本 main／ops hook，不做 G7 正式定稿 wrapper。

P13 §9.3 host 收據形狀：每個 `<session>.jsonl` 伴隨 `<session>.jsonl.integrity.json`，欄位為 `version=1`、`session`、`boot_id`、`container_id`、`container_ip`、`processes:[[pid,process_start],…]`、`started_unix_ms`、`checked_unix_ms`、`ended_unix_ms`（運行中為 null）、`invalid:[reason,…]`、`events_sha256`（正常停止後固定 raw bytes SHA-256）、`events_digest`（事件陣列 canonical JSON SHA-256）。兩份來源 stderr 及 pending 狀態仍是必要證據。runtime stdin 在既有 session／events 外傳同一 `integrity`；僅判至 host 收據觀測時刻，不把 CLI 傳輸延遲當成額外完整覆蓋。draft／finalize 必須正常停止且多 session 無時間缺口、身分一致，並以同次讀取的 raw bytes 核 hash／事件 digest；runtime 不要求停止，但同樣核事件 digest 與覆蓋。停止後的完整性核對可離線完成；active session 的 boot／process／container／IP 漂移仍永久失效。

`m5_env4_control_arm_shares_envelope_pool` 的完整 status 字串追加 `model=gemini-4-argon`，依 R100 G1 揭露各模型列的要求；原 6000 bp、兩臂數值與未暫停斷言全部保留。

### P13 第二批（R100 G5～G7）：整合追加與交付界線

本段追加於第一批紀錄之後；R99 原始紀錄及第一批的「編排者措辭更正」保留，不將後續整理冒充原始逐字裁決。`min_cohort_items=5`；X2/T2 ≥8 仍人工核對。§7.2(j)、§8.4 的 1800／300／3 與 Select 等待切斷、成員輪替沿第一批契約，不因第二批放寬。

- §7.4、§9.6：正式 pair-run 明示 `THALA_M5_FROZEN_IMAGE`（不可變 image ID），仍核 frozen build/source tree；J23 後不改用 runtime image。此版本正式入口限有 parser 的 Claude builder 與不同模型的 Claude reviewer。`--reviewer H/M` 是要執行的模型，`--first-review-passed` 已拒絕預填。builder → scratch merge/gate → reviewer；reviewer 看到實際 candidate commit 與 base diff，執行後核 HEAD 及 checkout 未變。失敗亦保留，不得挑選成功者。
- §7.3／7.4：v2 的 review raw、usage、起訖與 candidate 綁定獨立保存，成本依 reviewer 自己模型計價，不混進 builder tokens；elapsed 到 review 完成之後。無 parser 不猜事件格式。公開 `control-group/*.json` 是摘要；raw 放 evidence 目錄的同層 `<evidence>.private-raw/`，不在 manifest 公開集。定稿仍核私有 builder/reviewer raw digest、usage 與 candidate 契約。
- §7.4(5)：host 全程持有單一 control arm flock。啟動需提供最新同單位共用包絡剩餘、Thala 預留及含 reviewer 的 control 預留，純整數檢查不足即拒絕；這三個值由編排者依最新 envelope status 提供，不代表自動從 provider 查得額度。所有嘗試的容器 out／log 存私有 attempts；先保存 raw，再用不可覆寫 hard link 發布完整樣本，watch 不讀 `.pending`。
- §5.7／5.8：正常 image 回滾不執行 `restore-backup`，保留最新 DB、usage、freeze、ops receipts；仍核 evidence parser 相容性。升級／回滾在 doctor 與當前候選 rc-subset 完成前不解除 Drain；只解除自己建立的 Drain。`restore-backup` 是另行授權的災難恢復，不得接續宣稱同凍結完整。resume、upgrade、內部 up 沿原分類，不合併或豁免。
- §11：doctor 的 worktree 掃描失敗保留為 `WorktreeIsolated` 的 `error:` 明細，JSON 報告仍可取得；strict 仍拒絕此未完成檢查。未改 ownership／UID 可讀範圍，#61 的精確權限根因仍未證實。
- §7.2：`thala-ctl m5 finalize` 建立獨立 Git clone staging，保留 owner 作者歷史，匯入來源目錄必要未追蹤檔；暫存複製入容器，傳 ops、host capture 及私有 raw，執行 evidence-draft／finalize，取回並逐檔重算 manifest 後才交付。Git metadata 不列入公開 evidence。wrapper 不建立永久 host evidence mount。
- §7.2：`manifest.json` 才是完成標記；尚無 manifest 的半套 report／follow-up 可重試，有 manifest 即拒絕覆寫。秘密掃描維持。rc-subset details 的記錄命令從產生端改 evidence 相對路徑；實際執行 argv 不改，失敗資料不靠清洗換成通過。
- §7.3 X7：只用明示 Thala pair key，control issue 不是別名；重複 pair 不採用任何一份。零介入的未定價對照仍讓成本面不可判。
- §7.1／§10：JEV 成本與 queue 以凍結授權查詢；文字報表另列本凍結 shadow、全庫 queue／JEV 診斷與所有 lane 的逐根結果（含已作廢凍結）。`report.shadow` 保留全庫 pending 安全權威；不改 monitor wire。

#### P13 第二批 F-CHD12 授權與 fixture 登記

本批不改 M1～M4 baseline、allowance manifest 或既有測試期望。`report/appendix.rs` 的私有測試建構子只追加空 `lane_results`，不改原斷言；M5 新 regression 為新增案例。既有 M5 腳本測試若仍依賴預填 review／DB restore／未跑 subset 就開派，應明列為本次契約變更造成的未對齊項，不得靜默改斷言。

完整 Docker 彩排、五對正式執行、J23 主鏈與回滾、X4 四根視窗、T3 十場及正式定稿均須由編排者在隔離資源完成；本機假 harness／PATH stub 的通過不能替代這些證據。

第二批 fixture 對齊（依本次使用者明示 R100 G5／G6 授權）：

1. `m5_pair_run_script.rs`：正式參數移除預填 first-review；fixture 加凍結 image、共用包絡與真正 reviewer PATH stub。`m5_pair_run_records_explicit_first_review_false` 保留名稱及 false 斷言，改由 reviewer 實際回 FAIL；bad-argument fixture 改測不合法 reviewer（合法 reviewer 現在可直接執行）。raw 讀取移至私有封存；scratch 清除斷言仍在，另允許持久 flock 檔。image 形狀反例改設定 frozen image，不再拿 runtime image 當對照版本。
2. `wp14d_scripts.rs`：僅 CTL fixture 增加 `m5 rc-subset` 成功回覆與 `drain opened=true`，模擬該命令確實建立的 Drain；不改既有七項測試的期望／斷言。既有開派順序與失敗保留原容器的檢查均保留。
3. `m5_report.rs`：只追加 manifest failure/retry 與 completed immutable 兩項案例。既有 follow-up 不可重判的斷言保留；錯誤訊息同時指明 manifest 完成標記及 follow-up 快照。
4. `docker/tests/m5_rc_regressions.py::test_m5_wp18_rc_entry_f_sec2_wired`：只把 **recorded command** 的 `--out` 期望改為 `rc-subset-details/sec2`；實際執行 argv 的絕對暫存路徑斷言保留，對應 R100 G7 從產生端修正公開 details。未修改失敗樣本內容。

### P13 第一批獨立審查修正：fix-H1／fix-M2

- fix-H1（§5.7、§9 包絡恢復）：沿用 dispatch_gates.detail 的換行標記 `trial_envelope_pending_review` 保存第二個包絡待覆核意圖，不改 schema／migration。既有 operator origin 與 detail 原文保留；所有通用 close／reopen 在同一交易檢查全部開啟 gate 的包絡 origin 或標記，不依被解除 gate 的來源決定。Core 自動解除舊 down 亦須保留此鎖。正規 resume 對無 span 的標記亦可覆核；失敗回滾，通過才清除標記，且保留原 operator 停派意圖，之後仍須 operator reopen。Ready job 的 launch_allowed 必須在兩種意圖都解除後才通過。
- fix-M2（§9.3）：需要 KILL 時在送訊號前寫入永久 stderr 失效紀錄。停止管線只有在來源／decoder pipeline 與 stderr filter 都正常退出（status=0）後寫入私有 `.drained` 完成標記；不能證明排空就永久 invalid，不能靠後補標記恢復。decoder 忽略停止訊號直到來源 EOF，以免截斷 buffered JSONL。非零退出即使由預期 TERM 引起仍保守拒絕，不猜測來源已排空。seal 的 checked／ended 時刻取停止前最後一次有效 check，不將 seal 延遲算作覆蓋；停止尾段跨過該時刻一律由正式 loader 與 finalize 拒絕。沒有新增 DB、protocol 或 wire 欄位。
- 新增 regression：`p13_operator_drain_cannot_bypass_pending_envelope_review` 使用真實 Ready job、包絡驗證失敗入口、store 通用 reopen、正規 CLI resume 與 launch_allowed；`test_seal_without_drain_proof_is_permanently_invalid`、`test_seal_does_not_certify_stop_tail`；`p13_capture_kill_and_stop_tail_rejected_by_loader_and_finalize` 使用正式 sealer、真實子程序強殺與尾段缺口，接到 loader／定稿拒絕。
- F-CHD12：只新增案例；不改 M1～M4 baseline／allowance manifest，不刪減既有斷言。停止收據若缺排空證明不得再宣稱完整；實際 Docker／root 來源排空仍需隔離環境驗收。


### P13 完整 gate 回歸修正與 F-CHD12 登記（2026-11-21）

本次依編排者明示要求修復 `326c821b` 完整 gate 失敗，未授權變更 M1～M4 不變式、schema、protocol、wire 或將缺證據判 Clean。

- WP14d／§5.7：既有 operator Drain 下再要求 upgrade Drain，恢復原有冪等 `opened=false` 成功回覆；不覆寫 origin/detail，host 不得解除非自己建立的 Drain。P13 新增 `upgrade_preserves_preexisting_drain` 改驗 opened=false 與原 gate 完全相同，撤回 P13 自加的來源衝突錯誤。
- WP8／§9.3：CLI／host／RC fixture 新增與原事件、raw bytes、session 及覆蓋範圍綁定的完整性收據；原違規、來源不完整、NoHostEvidence、doctor 冪等與阻擋斷言保留。host stdin 的完整 JSON 期望增加 P13 已有 integrity 欄位；缺檔明示 null。新增非空事件但無 integrity 仍拒絕的反例。RC 驅動補傳同一收據，未新增通訊欄位。純 evidence-draft 的敏感形狀測試補一段真實的非零 trial 時窗與 sealed synthetic capture，不要求 loader 接受 [t,t]。
- WP7／§8.4：並行視窗的 isolation fixture 補本 freeze 初始授權、claim_clock、合法 trial_branch 與 target tip；未 launch 及他 repo 事故保持原本測試語意，未 launch 的事故 claim 不湊視窗成員。沒有把正式查詢換成全庫歷史查詢，也不減少任何 certified／違規斷言。
- WP6／§7：真 daemon witness fixture 在尚無 job 時先透過正式 API 回報實際零對照用量，避免歷史 installed_unix=500 的 fixture 被 1200 秒回報期限合法關閘；不關閉 witness 或包絡檢查。collector 多反例跑完後，正向 readiness 重新記當下 egress sample，保留 60 秒新鮮度要求。
- WP13 status fixture：live Core 下，透過既有 fixtures feature 的唯讀 helper，在同一 SQLite read snapshot 讀取 view、水位與重算 facts，避免跨 tick 比較 action_attempts；helper 在 store 內直接共用交易內 loader，不在外層嵌套 BEGIN，production dependency 不啟用 fixtures，保留原逐動作 attempt／admit／rendered 精確斷言。
- WP14 shadow lint：judgment-status 實作移至既有允許讀 shadow 的 trial_preflight，不擴增 lint 白名單。Windows 補回因 P13 插入新測試而錯移的 unix cfg；不刪除測試或擴大整個模組的 cfg 範圍。

F-CHD12 的 M4 期望變更僅有以下三個完整 unit，依本次要求與已定案 P13 G6（fc6611d1060db85968b1339697536d68abd7b6a2）登記精確 before/after token 與既有 collection；baseline 與所有既有 pending owner review 均保留：

1. `wp14d_r4_scripts::s17c_9_j8_image_backup_and_restore_failures_keep_one_first_line_conclusion`：upgrade backup 失敗仍原碼拒絕；正常 image rollback 不再呼叫災難 restore，因此 restore 失敗注入不應觸發。改驗 rollback OK 且從未呼叫 restore-backup。此為 G6 明示保留最新 DB 的行為改變，不吞錯、不將失敗 restore 當成功。
2. `wp14d_r4_scripts::s17c_9_j8_upgrade_doctor_failure_reports_old_tag_and_retry_on_stdout_without_reopening`：精確修復建議改為 `rollback-image old:image`，移除正常 image rollback 不再需要的 --accept-loss；doctor failure、舊 tag、重試、備份、詳細錯誤與禁止 reopen 斷言全部保留。
3. `wp14d_r9_scripts::s17c_9_j8_upgrade_doctor_failure_keeps_specific_verdict_before_stderr_report`：同上僅更新正常回滾建議旗標，保留首行具體 verdict、doctor report 與退出 4。

其餘 image 測試只補 stub 的 m5-control-2 label、opened=true、freeze status 與 rc-subset 入口回覆，維持一個首行結論、doctor 失敗不開派、原容器還原與 Docker healthy 的既有斷言。WP14 Python 驅動亦補同一 stub 契約，不放寬錯誤狀態或缺標籤反例。

### P13 第二批獨立審查修正（fix-B2H／fix-B2M）

- **fix-B2H（§5.7）**：停機容器的 `down` Drain 會由新 Core 自動解除，不能當成維護排空證明。現有 host 入口無法在不啟動 Core 的情況下建立／核對持久維護 Drain，因此 `rollback-image` 遇 `running=false` 一律在 rename、start、up 前 REFUSED；不以 IntakeClosed 代替，也不自行啟動容器取得 CLI。正常 down 後的 Ready job 不會因回滾而啟動；此拒絕路徑不執行 doctor／subset，也不解除 Drain。若要支援停機回滾，須另行提供可驗證的離線維護 Drain 契約。本次不新增離線 DB 寫入工具。
- **fix-B2M（§5.7）**：升級與回滾以 `THALA_M5_RUNTIME_IMAGE` 傳實際 runtime image，prod 不再冒充 `THALA_M5_RC_RELEASE`。host `m5 rc-subset` 核對 runtime 與現役容器 image ID 相符；prod 以 `THALA_M5_PROD_IMAGE` 傳 driver，另由 `THALA_M5_RC_RELEASE`／`THALA_M5_RC_TEST` 提供 ci-release／ci-test。三者由 driver 既有 `_rc_pin_images`／`_pin_image` 核對 flavor、同一 source tree 與 BuildId；固定 image ID 後執行。缺 CI image 或任一核對失敗皆不得 reopen；ci-release runtime 仍以自己的 ID 作 release。doctor、subset 全部通過且為本命令建立的 Drain 才能解除。
- **Regression／F-CHD12**：新增 `rollback_after_normal_down_refuses_before_ready_job_can_launch`，以 shipping down 腳本停止 fixture 後回滾，驗證拒絕前後均沒有 start/up、替換、doctor/subset 或 reopen，原容器及 Ready job 保留。新增 `P13RuntimeImageRegressions.test_upgrade_and_rollback_prod_use_real_flavor_and_build_checks`，在兩條 shipping image 命令與真實 m5 分派／driver flavor/build 檢查間接線，涵蓋合法 prod、ci-release runtime、prod tree 不符、release flavor 不符、test tree 不符、缺 release、runtime ID 不符；只替換昂貴 subset scenarios 與 Docker transport。未改既有 M1～M4 斷言、baseline 或 allowance，未改 schema／protocol／wire；不代表真 Docker 驗收。

### R101 完整凍結彩排修正包（2026-11-21）

R101 在拋棄式環境裝 v7 凍結、watch 運作中，以真 claude／pi／copilot job 實跑凍結路徑（重建 v6 狀態 → 切換 → v7 安裝 → 主鏈），發現下列產品缺陷。依 owner 指示整批平行交 sonnet subagent 修正，各組獨立 clone、先紅後綠；不改 SQLite schema、migration、daemon protocol、monitor wire，不新增 DecisionKind、InterventionKind 或 CHECK enum 值。

- **R101-A（F3，§5.7；fail-open）**：release promotion 進入 Healthy 時，原本會以每道開啟中 drain 自己的 origin 解除所有 origin<>upgrade 的 Drain；origin=trial_envelope 時又跳過覆核，因此任何健康的 release 切換都會解除包絡 fail-closed 與 operator／host-disk 等停派意圖（彩排 seq 189→190→191 同秒、無任何 reopen）。修正後 Healthy 只解除 release 流程自己建立（origin `release`）的 Drain 並關閉 ReleaseSwitch；trial_envelope、upgrade、operator、host-disk、down、core-provider-throttle、daemon 等其他來源一律保留；任何包絡閘門仍開著或 Drain 帶待覆核標記時一律保留，且不讓 promotion 因此失敗。J8 在 `doctor --strict` 期間維持停派的意圖不變。
- **R101-A（F5，§9.6）**：沒有未結束的暫停、也沒有任何包絡閘門時，`trial envelope resume` 只回 `REFUSED：沒有包絡驗證失敗閘門`，不寫 gate、span、notification，也不先讀對照臂回報（原本被拒的 resume 會在同一 op 新建 IntakeClosed＋Drain，detail 誤寫成用量驗證失敗）。有 gate 或 span 但覆核失敗時維持 fail-closed，新建 gate 的 detail 以「包絡 resume 覆核失敗，維持 intake 與派工關閉：」開頭並寫明原因。`trial envelope status` 的 `fail_closed_count` 與 `observed_seq_range` 同時計入用量驗證失敗與 resume 覆核失敗兩種 detail（P13 G3 的揭露要求）。
- **R101-A 的 F-CHD12 登記**：`crates/thala-store/src/write.rs` `release_promotion_backup_tests` 的 `healthy_promotion_preserves_upgrade_drain_but_closes_other_origins`（改為只關 origin `release` 的 Drain、其他來源保留）與 `terminal_gate_close_notifies_once_and_replay_is_idempotent`（fixture Drain origin `test`→`release`，通知一次與冪等斷言不變）原本斷言的正是 F3 的錯誤行為，經編排者裁決授權修改；`introducing_commit=9b504f1d910c390a9afc84a581b24d9d09f88783`。這兩個單元在基準已有 WP2 條目，驗證碼不允許同一基準身分兩筆，因此以更新既有條目的 `after_tokens` 並在 locator 追加 R101-A 授權處理（locator 須含 `WP`）。
- **R101-B（F8，接續 P7 修復意見綁定）**：彩排 cohort #7 在 review@2 Fail 後，build@3 以 `git reset --hard` 改寫歷史，harvest 判 `branch_mutation` 且沒有 candidate；build@4～@6 的 prompt 逐 byte 相同（SemanticRepair 只帶 @2 的 findings），builder 重複同一動作直到 RetryExhausted。修正：P7 的 candidate 綁定選取規則不變；本 stage 最新一次已收取的 builder attempt 結果為 `Failed(BranchMutation)` 且沒有 candidate 時，builder prompt 追加 `# BuilderHarvestFailure` 段，載明 `builder attempt: <job>@<attempt>`、`failure_class: branch_mutation` 與固定提示（已交付歷史不得 reset／rebase／amend／squash／force；移除 commit 必須以 `git revert <sha>` 或依 spec 以新 commit 撤銷）；有更新的 attempt 後不再帶。`# SemanticRepair` 另附同一固定提示。目前只涵蓋 `branch_mutation`（`InputMutation` 等不屬同一成因）。regression：`crates/thala-daemon/tests/m5_exit_repairfb/harvest_failure.rs`。
- **R101-C（F9，§4.15a／§6.3）**：`Blocked(RetryExhausted)` 與 `Blocked(AdversarialReviewExhausted)` 的 `ResolveBlocked` 問題回答 Approve 只寫 `BlockedResolved`，推導不讀它、次數只增不減，同一問題再出現，每次回答多一筆計入介入。修正：`projection::derived_view_for` 不再把這兩種 `ResolveBlocked` 列入 `questions`，渲染改為明確下一步（撤回 `thala cancel`，或由 owner 以 `thala submit --revise-authorization` 調整授權的 `retry_limit`／`adversarial_review_limit` 後重新評估）。推導與 `NextStep` 動作不變，其他 BlockedReason 的問題不變，M1～M4 測試不變。regression：`crates/thala-domain/tests/m5_r101_fix_c_retry_exhausted.rs`。
- **R101-D（F4，§9.8 watch 外部呼叫時限）**：`thala_ctl_m5_deadline` 原本以 `export -f` 匯出 `declare -F` 的全部函式；含 heredoc 的 `thala_ctl_cred_shape_check` 在子 bash 匯入失敗，watch.jsonl、envelope／throttle 欄位與 `m5 preflight` 輸出都夾帶 `error importing function definition`。修正後函式以 `declare -f` 序列化到暫存檔由子 bash source；含 heredoc 的函式從其來源 `thala-ctl.d/*.sh` 重新載入；逾時仍為 `THALA_M5_DEADLINE_SECS`（預設 10 秒，退出碼 124），測試 fixture 的函式覆寫仍生效。regression：`scripts/tests/p13_batch1.py`。
- **F6（文件）**：v7 凍結 command_map 並列 `exec refresh`（不帶旗標的後備列）→ `manual_retry` 與 `exec refresh --forge` → 空 kinds（follow-up 讀回與限流探測的營運動作）；匹配取旗標數最多者。runbook 同步。
- **F7（文件）**：§5.7、§7.4 的 P13 追加註記與 P13 證據相容 runbook 改寫為 G5（c0d7bb7）、G6（fc6611d）交付後的現況。
- **程序發現（非產品變更）**：R101-F1 evidence checkout 必須有 `docs/m5-exit/control-group/` 目錄（git 不追蹤空目錄；缺目錄時 control stdin 為 null，包絡 fail-closed）；R101-F2 `upgrade-image` 必在 active 凍結下執行（rc-subset 從 active 凍結讀 fixtures），v6→v7 切換須「v6 生效中升級 → 正規 resume → supersede」。兩者寫入 v7 PLAN。
- **R101-E（F10，驗證／gates）**：P13 新增的 `scripts/tests/*.py` 與部分 `docker/tests/*_regressions.py` 原本未接進 `scripts/gates.sh`（`p13_batch2::test_image_rollback_preserves_latest_measurement_db` 在 fix-B2H 後已失效而 gates 仍綠）。`scripts/gates.sh` 增設 `python` gate（no-docker、隔離 HOME、stdin=/dev/null、每 pattern timeout 900 秒），執行 `scripts/tests/p13_batch*.py` 以及未由 `cargo test` 以 python3 子行程完整執行的 `m5_t0_*_regressions`、`m5_fixture_gate_regressions`、`m5_rc_uid_held_lease_regressions`、`m5_sec2_regressions`、`wp14c_regressions`；已由 cargo 完整執行者不重複；`wp4a2-regressions.py` 需 `WP8_FAKE_HARNESS`，只由 `uid.rs` 以具名子集執行。新增 `docker/tests` 的 `*_regressions.py` 時，必須納入 `python` gate 或由 cargo 測試呼叫，不得兩者皆無。失效的那一則改為「容器運作中的正常回滾」情境，保留「保留最新 DB」斷言；停機拒絕由 B2H 的 `rollback_after_normal_down_refuses_before_ready_job_can_launch` 涵蓋。
- **R101-G（F12，prompt 契約）**：彩排 cohort #8（flash builder）hygiene gate 連兩次因 rustfmt 未格式化而 Fail，builder prompt 只有 AC 文字與修復 finding、沒有自我檢查命令；與本題無關的 gate 失敗（JPV8，見 R101-F11）也被當作修復對象，導致範圍外修改。修正：builder persona（含 integrator）的 prompt 在 Payload contract 與契約文字之後固定附加 `## Gate self-check`，內容取自 claim plan 的 gate pins，對到 store facts 中同 id、同 revision 的 Gate，列出 id、revision、ship_required 與 `how_to_execute`（與 gate runner 執行的命令同源，不寫死字串）；提示交付（commit）前在自己的 checkout 先跑格式／靜態檢查與 unit，integration 視需要；失敗與本任務無關時不得擴大修改範圍，須在 payload summary 如實回報。無 plan 或無可解析的 pin 時不輸出；reviewer 與 planner prompt 不變。以二級標題呈現，避免改動 M3 既有的一級標題比對測試。regression：`crates/thala-daemon/tests/r101_fix_g/gate_selfcheck.rs`。
- **R101-I（F14，§7.4 pair-run 凍結讀取）**：彩排在 v7 凍結下執行 `m5 pair-run` 立刻 `FAILED 凍結狀態格式不符`：`m5-pair-run.sh` 以整行 regex 要求行尾為 `installed_unix=`，但 `thala trial freeze status` 自 6009052a 起在其後輸出 `rc_subset_fixtures=`；P13 G5 的 regression 用的手寫狀態行沒有該欄位而假綠，X7 對照臂在正式試跑中將完全無法執行。修正後 pair-run 以空白切欄、逐欄 key=value 解析：必要欄位 `freeze`、`rc_build_id`（各 64hex）、`trial_branch`、`inject_branch`、`evidence_branch`（非空）、`installed_unix`（純數字）須齊全且不重複；唯一允許的額外欄位為行尾的 `rc_subset_fixtures=`（逗號分隔，可為空，至多一次）；未知欄位、重複、多行或格式不符一律 fail-closed。`trial freeze status` 的輸出格式不變。pair-run 的 regression 改用含 `rc_subset_fixtures=` 的產品格式，並以 `include_str!` 檢查產品格式化模板防漂移。其他解析者（rollback／upgrade／advance-target、m5_fault_gate）經盤點不受影響。
- **R101 其他發現（不改產品）**：R101-F11（#21 JPV8 在 CPU 搶佔下可重現，根因為 `tests/m5_wp14/core_loop_tests.rs:1126、1176` 的牆鐘判準；owner 裁決保留題目、v7 登記改為負載下可重現並附證據）；R101-F13（X4 首選組成在實際排隊下未形成 ≥1800 秒視窗：copilot Select 後的空檔依 G2 不橋接，疊加 cohort 因 gate 重跑排隊；最終主鏈重跑再取證，不穩定時啟用 round3 備案）。
- **R101 獨立審查修正（第三批，sol 審查 56ec893..33717a00 的 3 項 medium）**：
  - **R101-E2（F10）**：`scripts/gates.sh` 的 `check_python` 改以 subshell 執行，隔離用 `HOME` 與 `PYTHONDONTWRITEBYTECODE` 不外洩到後續 gate（原本 export 後刪除暫存 HOME，後續 cargo gates 繼承已刪除的 HOME），暫存 HOME 由 EXIT trap 清除。regression：`scripts/tests/gates_python_home_regressions.sh`。
  - **R101-C2（F9）**：`ResolveBlocked(RetryExhausted | AdversarialReviewExhausted)` 的 Approve 為「回答不適用」：`decision_for_answer` 回 `AnswerNotApplicable`，apply 時 `answer_requests.outcome='answer_not_applicable'` 並結清，不寫 `BlockedResolved`、不新增介入；已排入的 request（升級前或舊 view 送出）同樣處理；`thala decide` 預檢拒絕（退出碼 3，不寫 request）。推導與 `NextStep` 不變，其他 BlockedReason 不變。
  - **R101-D2（F4）**：`thala_ctl_m5_deadline` 的暫存檔（函式定義、body、heredoc 函式清單）一律放在 `mktemp -d` 建立的 0700 私人目錄，EXIT trap 整個清除（含逾時 124 與失敗）；不再使用 TMPDIR 下可預測的附加檔名；任何暫存檔產生或 source 失敗即非零退出。R101-D 的行為不變。
- **R101-F15（§5.7、§9.3、§7.2；owner 裁決「串接 session、證明排空」）**：J23 熱升級與 image 回滾會重建容器，container_id 必然改變，G4 把 session 標為 invalid、定稿拒絕，等於凍結中做過一次 J23 就無法定稿。修正：
  - **§5.7**：`upgrade-image` 與 `rollback-image` 在 Drain 已生效、active job＝0 且容器替換前，對 active capture session 做正常停止（seal；舊 session 正常結束，不標 invalid）並寫 `.chain-pending.json`；新容器 `doctor --strict` 與 `m5 rc-subset` 都通過後，對新容器身分啟動新 session，寫串接紀錄 `<session>.jsonl.chain.json`（前一 session、其結束時間、新 session 開始時間、Drain 依據），之後才解除本次建立的 Drain。任何一步失敗都保持 Drain，回 REFUSED／FAILED 並指向 `thala-ctl m5 egress-capture chain-resume`（冪等）；重試遇到 `.chain-pending.json` 不重複封存；若新 session 已啟動但串接紀錄沒寫成（`.chain-pending.json` 與 active `.state` 並存），在停止任何東西前拒絕並指向 `chain-resume`。凍結期間仍有 active job（含 `--force`）時拒絕封存。沒有 active capture 時行為不變。
  - **§9.3**：同一凍結內的多段 session 可串接為一份證據（evidence-draft、finalize、`trial egress-verdict` 共用）：每段 valid 且正常結束、最後一段在 T4 正常停止；串接紀錄與兩份收據逐值相符、同一 boot；空檔 `[前段結束, 後段開始]` 由 DB 重新證明（單一 `drain` gate 涵蓋整段空檔，時間取自 `dispatch_gate_changed` 通知；沒有任何 job 區間與空檔重疊，未終止或起點未知者視為重疊；秒精度一律取保守：Drain 開啟時間取該秒結束、解除時間取該秒最早可能時刻，解除與空檔尾端同一秒時無法證明、一律拒絕，因此 host 在新 session 就緒後等過一秒才解除 Drain）。已封存的 session 在任何情境下都不被即時身分檢查改寫，只有 `.state` 指向的活躍 session 做即時檢查，其餘用不寫回收據的 verify。證不出來、有 job、Drain 中斷、任一段 invalid、缺串接紀錄或 `.chain-pending.json` 殘留一律拒絕；不透明接續、不補造舊 session 收據；單一 session 與舊 JSONL 行為不變。空檔內 daemon 自身（非 job）的外連不在擷取範圍，於出關報告揭露。
  - **§7.2 (t)**：host 目錄含多段 session 時，由串接紀錄與 DB 排空證明接起來；任一缺漏沿用 (t) 既有 blocker。`m5-finalize` 的 `--finalize` 與 `--evidence-draft` 一樣帶入 `--host-egress`（原 wrapper 漏帶，正式定稿必報 (t) missing；一併修正）。
  - `m5 egress-capture chain-resume` 與 start／stop 同屬營運動作（command_map 列空 kinds，v7 重產時加入）。回滾候選 image 須含本 reader（沿用 P13 證據相容要求）。regression：`r101_fix_f15_capture_chain.rs`、`r101_fix_f15_egress_verdict_chain.rs`、`scripts/tests/p13_batch_f15_chain.py`。
  - **操作紀錄與接續（R101-F15c／F15d）**：`upgrade-image`／`rollback-image` 在替換容器前原子寫入 host 操作紀錄 `audit/image-op-pending.json`（operation、目標 image、替換前與新容器 id、本操作是否建立 Drain 及該 drain gate 的 opened_seq、capture 的前後 session），整個操作成功才移除。`rollback-image` 在新容器已啟動後中斷（例如串接紀錄寫入失敗）會留下保留容器（`<容器>-rollback-previous`）；重跑時只有紀錄存在且逐項相符（operation、目標 image、保留容器 id、執行中容器 id、capture session）才冪等接續（不再停止、改名或啟動容器）：核對 `doctor --strict` 與 `rc-subset`、串接已完成且綁定本次操作、活躍 capture 完整（不論是否 active freeze、pending 是否已刪）；任一不符維持拒絕與人工復原指引，不刪保留容器。Drain 只在紀錄顯示本操作建立且同一道 gate（opened_seq 相同）仍開著時解除，否則保持 Drain 並說明；不以 Drain 的 detail 推定擁有權。`upgrade-image` 在同類中斷後以 `chain-resume` 補完串接，其成功訊息依紀錄給出受 owned 限制的後續指引（owned：`doctor --strict` 後 `drain --reopen`；非 owned：保持 Drain）。新容器 id 在 `up` 成功後立即落盤；接續要求 `new_container_id` 已記錄且等於目前執行中容器，缺漏一律拒絕、走人工復原。`chain-resume` 更新紀錄與給 reopen 指引之前，先核對容器、capture session 與 Drain gate（opened_seq 相同），任一不符就保持 Drain、不更新紀錄、不給 reopen 指引（R101-F15e）。沒有 active capture 的操作不支援接續，沿用原本的人工復原。

### R102 第二輪完整凍結彩排修正（2026-11-22）

- **R102-F19（隔離探針輸入容量；§8 隔離探針）**：第二輪彩排 X4 並行時，`before_agent` 的探針輸入超過單框上限（33500 > 32768 bytes）而記 `probe_error` 隔離事故、claim Blocked。原因是 peers 清單逐 pid 列出每個同時在跑的 peer job 的 `/proc/<pid>/environ` 與 `fd`，peer 執行 cargo test 時清單暴增。修正：單框上限 32 KiB（`MAX_INPUT_BYTES`）與輸出上限 64 KiB 不變；完整 peer 清單（含 `self_dirs`）上限為 1 MiB（`MAX_TOTAL_INPUT_BYTES`）。完整清單超過單框上限時，daemon 把 peers 切成多批，每批是一次完整的探針呼叫（各有 2 秒逾時）：每個 peer 恰好出現在一批，不截斷、不抽樣；`self_dirs` 只出現在第一批；各批結果加總（attempts、denied、residue 相加，leaked 串接）成同一份 checkpoint；任一批失敗即整體失敗，不產生部分證據。完整清單超過 1 MiB 或 `self_dirs` 單獨超過 32 KiB，一律 fail-closed 記 `probe_error`，訊息含實際大小、上限與 peer 筆數。既有 M5 測試 `m5_iso10_oversized_peer_targets_rejected_without_partial_evidence` 的超量案例由 256 pid 改為超過總量上限（語意仍為超量必拒）。
- **R102-F18（程序）**：v6→v7 切換時現役擷取 session 由舊 CTL 啟動、沒有完整性收據，新 CTL 的 `upgrade-image` 預檢會在停止容器前拒絕；須先以新 CTL 做擷取輪替再升級。切換順序：cancel → 新 CTL 擷取輪替 → `upgrade-image`（v6 生效）→ watch 換新 CTL → 正規 resume → supersede → 推進分支 → v7。
- **R102-F19b（探針分批邊界）**：`self_dirs` 單獨未超過單框上限、但剩餘空間放不下第一個 peer 時，先把只含 `self_dirs` 的第一批送出，再以空批容納該 peer；只有 peer 單獨也超框才 fail-closed。
- **R102-F20（git 歷史查詢失敗不再渲染成 NoLegalPath；§4.15a）**：第二輪彩排 cohort #08 在 unit gate 與 review 都 Pass、輪到 merge queue 隊首形成 ship candidate 時，Core 判成 `Blocked(NoLegalPath)`（diagnostics「current candidate commit is unavailable」）並對主 agent 提問，約 2.5 分鐘後自行形成 ship candidate、gate 照派。快照重放：同一份 facts 在 git 回該 candidate 的 commit 時得到 `FormShipCandidate`，回 `None` 時得到與現場相同的 diagnostics；domain 推導正確，且與 R101 無關（`56ec893..0309d500` 未改 `next_step.rs`、`thala-git`、`core_loop.rs`、`harvest.rs`）。成因是 `GitCli::commit_of_candidate` 把 `rev-list --all` 等 git 子程序失敗吞成 `None`；瞬斷的具體原因因當時沒有 daemon 日誌而未能確認（推論）。修正：`GitHistoryPort` 新增帶預設實作的 `commit_of_candidate_checked`（`Ok(None)`＝查完沒有符合，`Err`＝查詢失敗），`GitCli` 覆寫：單筆 commit 的 tree／work_diff 查詢失敗時繼續掃描，找到驗證符合的 commit 回 `Ok(Some)`；掃完無符合且曾遇錯才回 `Err`（附第一個錯誤與失敗筆數），`rev-list` 本身失敗直接回 `Err`（R102-F20b）。M1 的 `commit_of_candidate` 與 56ec893 相同（略過單筆錯誤）。推導在形成 ship candidate（含 conflict resolution）與 ship 已存在時取 source commit 的路徑上，遇到 `Err` 改為沿用 `Waiting(MergeQueueTurn)` 等下一個 tick、診斷帶出原因、保留 queue 位置，也不再誤問 `FinalApproval`；`Ok(None)` 仍是確定性的 `NoLegalPath`（每個 tick 重新推導，非終局）。Core 在查詢失敗時寫 stderr 診斷：依 claim／candidate／錯誤去重，首次、錯誤改變、恢復立即記錄，持續失敗每 60 秒摘要一次並帶省略次數；內容折成單行、經 `feedback::scrub` 遮罩後截至 400 字；git 子程序錯誤訊息帶 `(exit status N)`。`feedback::scrub` 只涵蓋固定的憑證環境變數與 PEM 區塊（已知限制）。不改 schema、migration、DecisionKind、InterventionKind、CHECK enum、daemon protocol、monitor wire，未新增 `Producer`／`WaitingCondition`／`Diagnostic` 變體，未修改 M1～M4 既有測試。已知限制：resync 判斷、建立 candidate ref 與 pending 操作重判三處仍以 `commit_of_candidate`（失敗當作找不到）決策，本 tick 略過、下一 tick 重查；查詢持續失敗時等待沒有上限，只出現在 view 診斷與 stderr。主 agent 的操作守則：`NoLegalPath` 出現後先觀察數個 tick 是否自行恢復，不立即撤回。
- **R102-F21（訂閱週額度門檻的可觀測性）**：第二輪彩排三張 coverage 停在「等待 agent 容量」逾一小時；根因是 Claude 訂閱週額度剩餘偏低（sonnet 11%、haiku 14%），派工的保留門檻（觀測週剩餘 − 本 job 預留 < 10 即拒絕；`subscription_reservation_ok`）正常運作，非 slot 或預留殘留。修正只改拒絕訊息：因週額度門檻被拒寫「訂閱 X 週額度低於保留門檻（模型）：觀測剩餘 N%、進行中預留 M%、本 job 預留 K%，扣除後低於 10%；快照到期 unix …、週重置 unix …」；因 slot 被拒寫「訂閱 X 並行 slot 已滿：進行中 N 個、上限 L」。門檻、預留百分比與選模行為不變。已知限制（列 M6，不在 M5 變更 M4 語意）：(1) 選模以「剩餘 < 10」判斷、派工以「剩餘 − 預留 < 10」判斷，剩餘落在 10%～10%＋預留時會選到被派工拒絕的訂閱而不改試下一個合法候選（修正草案在分支 `r102/fix-f21-selection`，與 M4 測試 `s12_4_freshness_class_correctness_requires_recheck` 的期望衝突）；(2) 額度快照 TTL 到期後週剩餘轉 unknown 即可派工（F-Q2 既定設計），剩餘約 10%～15% 時等於保護暫時失效。營運補位：正式試跑開跑前確認各訂閱週額度與預估用量，偏低時先排空並等週重置。
- **R102-F20c／F21b**：git 查詢失敗診斷的遮罩值改由 `DaemonConfig.inherited_env` 經推導參數傳入，`core_loop.rs` 不讀行程環境（env 只在 bin main 讀）；節流表上限 256 組，超過時淘汰最久未更新者，被淘汰的組合再次失敗視為首次；保存與輸出的錯誤皆限單行 400 字。F21 拒絕訊息的結語改為「預留釋放、額度觀測更新、快照到期或週重置後重新判定」。

## R103 第三輪完整凍結彩排修正

- **R103-JEV（judgment Answer 與 proxy 事件的寫入競態；阻擋 X8／D-17）**：JEV 真實呼叫的回覆已解析為 Answer，但 worker 的 `matching_proxy_event` 對 Answer 只查一次；proxy 事件由 supervisor 的 pipe reader 在連線關閉後非同步寫入，通常晚於 curl 結束（彩排實測事件 recorded_seq 晚於呼叫紀錄），因此 Answer 一律被改判 MalformedReply，`trial judgment-status` 永遠拒絕。正式環境與第二輪彩排的 JEV answer 皆為 0。修正（§10.5(4) 補充）：呼叫帶 local_addr 且 outcome 為 Answer 時，以單調時鐘最多等待 2 秒、每 10 ms 重查 proxy 事件；找到唯一且無 refusal 的事件才綁定 `proxy_event`；事件缺失、不唯一或讀取失敗仍改判 MalformedReply（fail-closed 不變），並記 doctor「判斷回覆已解析為 Answer，但找不到唯一可用的 proxy 事件」。TransportError 的 1 秒等待與沒有 local_addr 的呼叫不變。已知限制（不在 M5 擴修）：非 Answer 的部分路徑仍只查一次；連續非 Answer 的計數在 proxy 配對前重設，降級時可能漏算；supervisor 寫入 proxy 事件失敗不重試。
- **#21（cohort gate 測試不受主機 CPU 負載影響；owner 2026-11-23 裁決「先修#21吧，被負載卡住一點都不符合正式使用的場景」，取代 11-21「保留題目、改登記」）**：第三輪彩排中 cohort #8 與 coverage s9 的 integration gate 在主機負載 25～29 時因 JPV8 反覆失敗而重試耗盡。修正（只改測試）：JPV8 在 cohort gate（不帶 test-support）保留決定論部分（JEV shadow worker 持續失敗並高頻寫入時，Core 派工序列與推導逐 tick 不變、Core store 不多出判斷），牆鐘 A/B 比較（§4.15a WP14 第 7 條的 tick 視窗與 dispatch p99、每秒 50 筆壓測）移到 test-support，只在主機 gates 執行；tick 視窗判定改為純函式 `tick_window_ok`（樣本門檻 300，不足不判失敗；容差 max(N/10, ⌈3·√N⌉)），dispatch p99 邊界不變。`m5_fault_gate_regressions.py` 逐測試區分成功路徑（等待 12 秒）與逾時路徑（短期限＋替身永不完成）；`m5_egr_capture_*` 改條件等待。#21 因此在新 RC 不再重現，自 cohort 名單移除（v7 重產時處理）。
- **R103-F3（integration 修補產生的候選無法接續）**：修補 builder 的輸出 lineage.parent 原為 null（harvest），NextStep 只依 lineage 追溯，修補候選因而被排除、反覆修補舊 ship。修正：以 ship 的來源候選為 parent；初始 generator 的獨立候選維持無 parent。既有 `parent:null` 的資料不遷移。
- **R103-F5（pair-run 無法取得私有 repo）**：一次性容器以無憑證 HTTPS clone 私有 repo 必定失敗（第三輪彩排實測「could not read Username」）。修正：host 端以既有 git 憑證取得 base_commit 放進 scratch，容器只使用 `/scratch/repo`，不再連 GitHub；tree 不符仍 REFUSED。`THALA_M5_PAIR_SOURCE_URL` 只供拋棄式彩排覆寫來源，正式環境不設，不影響 command_map 分類。
- **R103-TICK（Core tick 隨歷史資料變慢；owner 裁決列 M6）**：正式環境 tick 約 12～20 秒／輪；剖析顯示主要成本是每輪重新載入整張 claim 的 facts 與歷史 discovery（非缺索引）。M5 只收兩項小改動：worktree 回收先以輕量查詢篩出仍需處理者再載入 runtime facts；`slowest_claim_ms` 改為實際的逐 claim 耗時。附正式資料量量測工具（`crates/thala-store/tests/prod_snapshot_tick_bench.rs`，`#[ignore]`）。tick 慢不使 X4 失敗（gap 容忍 300 秒），列為出關報告已知限制。
- **其他（低，揭露不修）**：R103-F2 rollback-image 擷取串接時的 Drain 指引不分歸屬（文字）；R103-JEV 複審 medium（上游延遲 >2 秒關閉時仍可能漏綁，fail-closed）。

## R104 最終 RC 完整彩排修正

- **R104-PE（pair-run 一次性容器的 Cargo 與帳號環境；阻擋 X7）**：R104 彩排首次走完 pair-run，control 臂的整合 gate 除 fmt 外全數因環境失敗——容器 `--read-only` 下沿用 image 的 `CARGO_HOME=/opt/rust/cargo`，cargo 無法開啟 registry 快取（Read-only file system）；容器以 host uid 執行而 image passwd 沒有此 uid，python 測試在無 HOME 的子行程中 `Path.home()` 失敗。正式 job 的 gate 無此問題（wrapper 為每個 job 寫 `$HOME/.cargo/config.toml` 指向 `/opt/thala/cargo-vendor` 並離線；job uid 在 passwd 內）。修正：容器腳本以第 12 個參數取得 vendor 目錄（不存在即退出 4），builder 的 `CARGO_HOME` 位於本次 scratch，config 內容與 wrapper `configure_cargo_vendor` 逐字相同；host 端在啟動容器前以 `docker run --network none --entrypoint cat` 取 RC image 的 `/etc/passwd`、`/etc/group`，缺 host uid／gid 才各補一行（家目錄 `/scratch/home`），放在 scratch 之外並唯讀掛入。scratch 仍是唯一可寫掛載。
- **R104-PE 對抗審查修正（F-BM9）**：builder 與 gate 都套用正式 Container job 的 `CARGO_INCREMENTAL=0`、`CARGO_PROFILE_DEV_DEBUG=0`、`CARGO_PROFILE_TEST_DEBUG=0`。builder 啟動前以 `git --no-replace-objects` 讀取 base 的 `.thala/gates/integration.json`，驗證 `id=integration`、`required_environment=runner=cargo-test`，且 `shlex.split(how_to_execute)` 的前兩項為 `cargo test`，任一不符退出 4；argv 只保存在 shell 陣列，不抽取或呼叫 scratch 的 `gate.sh`，也不再執行主機完整 gates。依目前凍結定義，control 與正式 ship_required integration 同為 `cargo test --workspace --locked --all-targets --no-fail-fast`，不額外啟用 test-support。builder 以背景 `setsid` 建立獨立 process group，記錄 pid＝pgid，`wait` 保留退出碼後，只對該 group 做 `kill -KILL`（失敗忽略），不掃描行程；其後 add／commit／checkout／merge／rebase／diff 都帶 `-c core.hooksPath=/dev/null`。builder 結束後才在 scratch 以 `mktemp -d` 建立全新的 gate 專用 `CARGO_HOME` 與 `CARGO_TARGET_DIR`，不沿用 builder 的 config 或 repo 內 target，重新寫入與 wrapper 逐字相同的 vendor config；以陣列直接執行 argv，外包 `timeout 7200`，輸出保存於 `out/gate.log`。
- **R104-PE 驗證與剩餘風險**：Rust fixture 的 base 採正式 integration.json 與 PATH Cargo 替身；驗證固定 argv、builder／gate 的三個 profile 值、gate 獨立 home／target 與乾淨 config、builder 背景子行程在 gate 前終止，並以 builder 同時改寫工作分支 integration.json 與自身 Cargo config 的 runner 驗證 gate 仍失敗；帳號測試以 id 替身分別驗證 uid／gid 缺席時補一行、已存在時原檔不變。Python 容器腳本 fixture 同步使用 base integration.json 與 Cargo 替身。這些是腳本替身驗證，不能取代 RC image 的真實 X7 彩排。builder 與 gate 仍是同 uid、同容器，沒有正式 job 的 uid 隔離；builder 可修改 repo 的 git config filter、repo 內 Cargo 設定或測試內容，也可能以新 session 逃離原 process group，均為已知限制，不宣稱完全防篡改。
- **R104-PE 實機驗證與審查裁決**：r104 以真實 RC image 與真實 LLM 端到端跑 pair-run（control #10 對 Thala #8）：`integration_gate_passed=true`、`scratch_merged=true`，一次性容器內 workspace `cargo test` 全數通過。第二輪對抗複審另指出：builder 可在候選加入 repo `.cargo/config.toml` 的 `runner` 設定，使 control 的 `cargo test` 不實際執行測試而假綠；正式 CargoTest runner 先 `--no-run` 再直接執行測試 binary，不受此影響。編排者裁決降為已知限制、M5 不修：須 builder 刻意竄改才觸發，該改動會出現在交給獨立 reviewer 的 diff 中，raw 亦私有封存可對帳；control 改用正式 runner 的完整流程屬較大改動。出關報告揭露。

## R105 正式 T1 v7 之後的修正（v8）

正式 T1 v7（RC `3f074ced`、凍結 `3f9b111e`，2026-11-24～25）跑完 11 張 cohort：9 張首次合併、零介入 818‰、X4 並行視窗認證、5 組 pair-run。定稿（`m5 finalize`）沒有成功，owner 2026-11-25 裁決修正後以 v8 重跑同樣 11 張。本節記錄 v8 RC 相對 `3f074ced` 的修正與裁決；除另註明外不改變既有章節的契約。

- **V8-EGR1（host 擷取遺失事件；§9.3、§5.7）**：`conntrack -E` 原本接收全主機的 NEW／DESTROY，經解碼端形成背壓後 netlink 緩衝溢位（ENOBUFS），stderr 非空使整段外連證據無效。正式 v7 的 session 在開跑約 2 分鐘後失效；11-14、11-20 的 session 與第三、四輪彩排也有同樣紀錄，因定稿從未以真容器執行而沒有被發現。修正：conntrack 的 NEW／DESTROY 事件改由自有的接收程式 `scripts/container/thala-ctl.d/conntrack-events.py` 取得（以 `sudo -n python3 -I` 執行，取代 `conntrack -E`）。它只輸出原始方向來源為目標容器的 TCP／UDP flow，輸出格式與解碼端原本解析的相同，來源名稱仍為 `conntrack`；在接收事件的同一個 netlink socket 上以 `SO_RCVBUFFORCE` 設定並讀回 64 MiB 接收緩衝，低於目標即拒絕啟動。理由：conntrack 1.4.8 的 `--buffer-size` 設到的不是接收事件的 socket（實測事件 socket 仍是 `net.core.rmem_default`，約 208 KB，且有 drop）。接收失敗（含 ENOBUFS）、資料報截斷、非核心來源或無法解析的訊息一律寫入 stderr，依既有規則使該段證據無效；沒有 port 的協定略過。與 `conntrack -E` 並排實測（600 條 TCP、318 筆 UDP，含 DESTROY）事件集合完全相同。擷取不再需要 conntrack CLI。
- **V8-EGR2（tshark extcap 警告；§9.3）**：主機上有 adb server（Android 模擬器或裝置）時，tshark 啟動列舉 extcap 介面，`androiddump` 等輔助程式會在 stderr 印一行自己的警告，docker0 來源因此一啟動就被判不完整。修正：extcap 輔助程式自己的 WARNING 行（程式名須與方括號內一致）列為已知資訊行；ERROR 等級、格式不符的行仍使擷取無效。
- **V8-SMP（取樣器週期；S-07、§9.3 第 3 點、§13.4）**：取樣器原由 Core 每輪 tick 呼叫一次，自身只做 2 秒節流；正式環境一輪 tick 約 12～22 秒（R103-TICK），實測取樣間隔中位數 13～22 秒，v7 的 80 個 LLM job 有 1 個（57 秒的 review）完全沒有樣本，定稿以 (t) `NoSamples` 拒絕。修正：外連取樣改由 Core 行程內的獨立執行緒執行（自己的 store 連線，每 2 秒一次，寫入等待上限 300 ms）；執行緒存活（monotonic 心跳 5 秒內）時 tick 側不取樣，心跳過期時 tick 側接手；心跳過期而共用取樣鎖仍被卡住的執行緒持有時，tick 側不經共用鎖接手（卡住的執行緒日後恢復時同一個 2 秒窗可能多一批重複列，不影響歸屬與判定）。包絡觀測仍只由 tick 執行。取樣前後各讀一次 uid 租約，對照不一致時該批不寫並立即重取；節流在時鐘回跳時視為到期。`NoSamples` 不得當 `Clean` 的規則不變。已知行為：取樣寫入使 Core 連線的 `data_version` 改變，tick 之間的休息會被略過（每輪 tick 約 12 秒的環境，tick 執行頻率約增加 7%）；不改 `run_loop` 的節奏。
- **V8-FIN（`m5 finalize` wrapper；§13 T4）**：三項缺陷使定稿必定失敗——`docker cp` 無法進出容器的 tmpfs `/tmp`（改以 `docker exec` 串流 tar；封存內名稱以 tarfile 指定、經暫存檔串流，不以目錄名組 sed 樣式）；`report` 寫死不存在的 `/releases/current/thala`（改用 image PATH 上的 `thala`）；`report --finalize` 未帶 `--bypass-audit --target-ref <凍結的 trial 分支>`，產品以 (m) `bypass=None` 拒絕（補上）。
- **V8-MQ（已結案 claim 佔住 merge queue；§4.15a）**：claim 被撤回後仍留在 `merge_queue` 隊首，後面的 claim 永遠等待輪次（v7 的 #44）。修正：結案交易內套用 `ClaimClosed`；Core 每輪 tick 對帳既有殘留（沒有殘留時只做唯讀查詢）；doctor 顯示殘留但不列為 error。
- **V8-SHIP（ship candidate 衝突修補；§4.15a、P4）**：`form_ship_candidate` 因衝突失敗後，修補 builder 的 prompt 沒有衝突資訊，反覆回報「未新增 commit」到重試耗盡（v7 的 #14）。修正：(a) prompt 附上 target commit 與衝突檔案、區塊（以 JSON 轉義放在標明不可信的資料行，操作指令固定在資料之外），要求 builder 在工作分支合併 target 後解衝突；(b) 修補 candidate 及其後續 candidate 的 `touched_paths` 與 changed-crates 範圍，在 expected_target 是其祖先時以 expected_target commit 為比較基準（lineage 與 base 契約不變；比較基準沿受信任的 lineage 紀錄往上找最近的衝突修補 candidate，上限 32 層、遇 Resync 即停；git 查詢失敗時退回較大的範圍並在 Core stderr 留一行診斷，不延後 gate 啟動）；(c) 衝突後 builder 仍無變更時最多再試一次，之後受阻並寫明原因，這個受阻原因不提供 `ResolveBlocked` 回答，可撤回或以 `submit --revise-authorization` 修訂授權後重新評估（計數只算最新授權版本之後的嘗試）；(d) queue 統計的 `conflict_flows` 以有衝突的 ship candidate 計。
- **V8-UPG（沒有 active 凍結時的 image 升級與回滾；§5.7，修訂 R101-F2）**：`upgrade-image`／`rollback-image` 原本在新容器 doctor 之後無條件執行 `m5 rc-subset`，沒有 active 凍結時必定失敗（M4 的一般升級流程，X1 矩陣 F-DR4）。修正：凍結狀態明確回報 `none` 時略過 rc-subset；有凍結或輸出無法判讀時照舊必跑，失敗即保留 Drain。`upgrade-image` 在新容器 doctor 通過後重新查詢一次（替換前的狀態可能已過期），查詢失敗保留 Drain；`rollback-image` 在替換後查詢。重新查詢到解除 Drain 之間仍可能有人安裝凍結，這個視窗不以程式互斥處理：程序上凍結安裝（J14）之後一律執行 `m5 rc-subset`，定稿 (r) 也會擋下最後一個 build 沒有子集通過紀錄的情況。「凍結生效中升級必須通過 rc-subset」的要求不變。
- **V8-GC（GC 讀回後 daemon 無法再啟動；§12 GC 讀回、S11-6 共用物件）**：`m5 gc-readback` 以 root 執行 `git gc --prune=now`，結束時只把擁有者還給 Core，pack、`objects/info/packs`、commit-graph 等檔留下 root umask 的權限（正式環境 v7 T4 之後實測 0440／0640）。daemon 啟動時的共用物件檢查要求一般檔 0444、目錄 0755，因此之後任何一次重啟或升級，daemon 都拒絕啟動（「root layout invalid … object mode is 0640, expected 0444」）；job 也讀不到 pack。這是在正式資料的拋棄式複本上以新 RC 啟動時發現的。修正：GC 讀回結束時（無論成敗）把 `.git/objects` 之下的一般檔還原為 0444、目錄 0755，不跟隨 symlink；`upgrade-image` 在停止舊容器前以 Core 身分對受管 repo 做同樣的正規化，讓已受影響的環境可以升級，正規化失敗時不停止容器。啟動檢查本身不變。複本驗證結果：正規化後新 RC 正常啟動、strict doctor 通過、merge queue 的 2 筆殘留自動清除、取樣間隔 2.0 秒；作廢 v7 並重設 trial／inject 後 strict doctor 與 exit-gate 通過。
- **V8-X7（X7 重工方向；§9.9）**：`rework_rounds` 的方向原為「越多越好」，改為越少越好。
- **owner 裁決（2026-11-25）**：
  - 題目同樣 11 張；原本使用 `copilot/mai-code-1.1-flash` 的 5 張（#8、#14、#19、#20、#44）改用 `claude/claude-haiku-5-5` builder，copilot 只保留在 1 張 coverage 以取得路由證據；route_version 維持 `full`。
  - 專用的 `m5-trial`（受管 repo 與 GitHub）與 `m5-inject` 重設到 v8 RC commit（非快轉），v7 的歷史另存備份分支與 bundle。理由：快轉會讓 v7 對同一題的修正成為 v8 base 的祖先，builder 在工作目錄可見，對照臂沒有這個幫助。
  - build 重試耗盡時，自動以 `submit --revise-authorization` 把同一 builder 的重試上限加倍，每張一次、記一次介入；仍失敗就撤回該張。v8 命令映射表新增 `exec submit`＋`--revise-authorization` → `manual_retry`。
  - X7 成本比超過 1.5 倍時列為已知限制、出關報告如實揭露，不因此重跑；X2 維持 11 張，零介入合併率低於 75% 時照實揭露，由 owner 於出關簽核時決定。
  - M5 量測閘門的模型名單（J13 `route_roster`、定稿必要路由、限流、pair-run 白名單）維持寫在程式中，資料化列 M6。
- **程序（寫入 v8 PLAN，非產品變更）**：
  - 切換前把沒有完整性收據或已失效的舊擷取 session、以及切換用的 session 搬到 `audit/egress-archive/`；定稿讀取 `audit/egress` 內所有 `.jsonl`，任何一段沒有有效收據就拒絕。v7 的對照臂樣本與私有 raw 一併按凍結封存。
  - 完整性收據的「最後有效檢查時間」只在檢查通過時前進，停止時以它作為涵蓋終點。T1 期間每次送件前與每 10 分鐘執行 `m5 egress-capture status`；`stop` 之後另外核對收據（`invalid` 為空、終點涵蓋最後一個 job），不以 OK 字樣判定。
  - T1 嚴格依序，一張結案後才送下一張；T1 期間編排者與其他 session 不使用 copilot（帳號層級速率限制）。
- **已知限制（補列，出關報告揭露）**：shadow 的 sizing 判斷點輸入缺漏（worker 未提供變更量與用量，v7 為 0/29）；`per_request_micros` 每筆用量紀錄只計一次（copilot job 為單次 prompt，與實際相符）；擷取 `stop` 的封存失敗不反映在回傳碼；取樣寫入造成的 tick 立即重跑（見 V8-SMP）。
- **F-CHD12 與既有測試（本節修正）**：M1～M4 的 Rust 測試語意未變（`m5_chd12` 守門測試通過，無新增授權登記）。調整的既有測試夾具只有：`docker/tests/wp14_regressions.py` 的假 ctl 新增凍結狀態回覆（預設回覆無法判讀的字樣，rc-subset 照舊必跑，既有斷言不變）；`scripts/tests/p13_batch2.py` 的 `test_upgrade_keeps_drain_until_subset_passes` 與 `docker/tests/m5_rc_regressions.py` 的假 ctl 改為明確區分「凍結狀態為 none」與「必須跑 rc-subset」兩種情況（V8-UPG 的行為變更）；`m5_wp7/core_loop_tests.rs` 只放寬測試輔助函式的可見性。
