<!-- managed-by: hamanpaul/paulsha-conventions@v1.0.19 -->
<!-- 此為 canonical 真檔；AGENTS.md / GEMINI.md / .github/copilot-instructions.md 為指向本檔的 symlink，只維護本檔 -->
policy_version: 1.0.19

# Agent Policy Checklist

本 repo 受 hamanpaul project policy v1.0.19 管轄。
所有 agent 進入 session 時，必須依下列 checklist 行動。

## 本 repo 的 profile
- policy_profile: `flat` （見 `.project-policy.yml`）
- policy_version: `1.0.19`

## 本 repo 定位
- `paulsha-thala` 是取代 `paulsha-cortex` 的全新 AI agent 工作編排核心：Rust＋SQLite、單一狀態權威、Linux 與 Windows 並行、以單一 Docker 容器部署並在容器內自我開發。
- 唯一規範來源是 `docs/refactor-plan-v0.3.10.html`（重構計畫）與 `docs/m1-spec.md`（M1 實作規格）；程式與測試若與計畫衝突，以計畫為準，衝突本身要回報，不自行裁決。
- 名詞政策（計畫 §21A P1）：對外文件、CLI、log、錯誤訊息只用統一名稱（claim、spec、驗收標準、plan、stage、gate、evidence、candidate、job、budget、準備、判斷、下一步、授權、snapshot、daemon、ship candidate、git 操作）；Rust 識別字用它們的英文直譯（`Claim`、`Spec`、`AcceptanceCriterion`、`Plan`、`Stage`、`Gate`、`Evidence`、`Candidate`、`Job`、`Budget`、`Preparation`、`Judgment`、`NextStep`、`Authorization`、`Snapshot`、`ShipCandidate`、`GitOperation`），不得再造另一套內部名（WorkSpec、PolicyGrant、ArtifactRevision 之類一律禁止）。
- 不變式 V1～V8 與 merge gate C1～C9 是測試，不是文件：沒有對應測試的功能不算完成；測試必須測候選版本本身（#1302），不得讀寫使用者真實設定或 `$HOME` 下的真實狀態。
- 工具鏈：Rust stable（2021 edition）、`rusqlite`（不用 ORM）；`cargo fmt --check`、`cargo clippy --all-targets -- -D warnings`、`cargo test` 必須全綠；`cargo check --target x86_64-pc-windows-gnu` 必須通過（雙平台契約）。
- 模型分工（owner 10-08 裁決；2026-10-16 `m4-adversary-model` 更新）：builder 依 JEV 路由（Codex `gpt-6-luna`／`gpt-6.1-sol`、agy／Claude Haiku 等，額度逼近上限時進 luna 模式拆分子任務）；reviewer 用 Claude Sonnet（或 agy／`gemini-4-argon`／Claude 退路）；對抗審查用 Codex `gpt-6.1-sol`。
- 每個工作包在各自 worktree（`../paulsha-thala-worktrees/<pkg>`）實作，合併後立即刪除 worktree 與分支，不留孤兒（計畫 §17F）。
- 設計原則（owner 2026-12-05）：DRY、KISS、YAGNI。適用於程式、測試、規格與流程，也適用於審查意見。
  - DRY：動手前先找 repo 既有的工具、規則與文件（例如 `scripts/gates.sh`），能沿用就不另做。同一件事只寫在一個地方，其他地方引用它。
  - KISS：遇到問題，先看能不能拿掉造成它的來源，其次才是加規則或機制。修正讓東西變長、變複雜時，停下來重新看範圍。
  - YAGNI：只做目前的驗收條件或已裁決的範圍需要的。「也許用得到」的記入待辦，不寫進規格或程式。
  - 審查：建議新增機制之前，先說明不加的具體代價；能用刪除、合併或引用既有做法解決的，優先那樣建議。

## 動工前
- [ ] 確認當前分支不是 `main`
  - 若在 `main`，先開 `feature/<slug>` 分支
  - 若在 `feature/*`，可直接工作，或再開 `wt/<feature>/<subtask>`
  - 本 repo 未宣告 `branch_source`，所以仍為 feature-only。下游在支援此契約的正式引擎版本可用 `branch_source.allowed_prefixes: [feature, fix]` opt-in；`fix/<slug>` 作 base 時也只能收 `wt/<相同 slug>/<subtask>`，詳見 `docs/branch-source-contract.md`
- [ ] 若本任務跨多個子項，先建議用 `git worktree` 拆開

## 改 code 時
- [ ] **同一 PR 必須新增 `changelog.d/<slug>.md` fragment**（R-09 實際檢查的就是這個；
      只寫 `CHANGELOG.md [Unreleased]` 會 FAIL）
  - 檔名 slug＝分支名去掉 issue number，例：`feature/155-migrate-codex-relay-hook`
    → `changelog.d/migrate-codex-relay-hook.md`
  - fragment 必須 **commit** 才算（只 `git add` 不進 diff，R-09 仍 FAIL）
  - 發版時由 fragment 收攏進 `CHANGELOG.md`，因此並行 PR 不會在同一段互相衝突
- [ ] 另同步補 `CHANGELOG.md [Unreleased]` entry（repo 慣例，與 fragment 併存）
- [ ] 除非可明確標示為 docs-only / test-only / chore，否則不得省略 changelog
- [ ] code_paths 涵蓋的檔案變動皆視為 code change
      （本 repo 的 code_paths 含 `**/*.md`，故連改 `CLAUDE.md`／docs 也算）

## 改版號時（release 觸發時）
- [ ] 嚴格遵循 `<MAJOR>.<MINOR>.<PATCH>[-fix.N]`
- [ ] PATCH bump 對應 profile：
  - `stage-driven`: 一個 stage 落地
  - `flat`: 一個 feature batch 完成
- [ ] MINOR bump 需滿足：feature 群組全 landed + 7 天無 hotfix
- [ ] MAJOR bump 需使用者明確核可

## 完成任務（claim done）前
- [ ] `changelog.d/<slug>.md` fragment 已新增且已 commit（或 PR 標 `skip-changelog` + 理由）
- [ ] `CHANGELOG.md [Unreleased]` 有對應 entry
- [ ] `VERSION` 內容與意圖一致（release label PR 才可偏離 latest tag）
- [ ] PR body checklist 全勾（R-11；本 repo 目前無 PR template 檔案，
      checklist 由 PR body 自行帶出）
- [ ] **policy_check 必須帶 PR 上下文跑**，裸跑會給出假的 `fail: 0`：
      ```bash
      python3 -m policy_check --repo . \
        --pr-title "<PR 標題>" --pr-body "<PR body>" --pr-labels "<labels>" \
        --pr-base-ref main --pr-head-ref "feature/<slug>"
      ```
      CI 走 `.github/workflows/policy-check.yml` → conventions 的
      `reusable-policy-check.yml`，會傳這五個參數並啟用一批 PR／diff-aware 規則
      （含 R-09 的 diff 判定）；少了它們本機看不到那些 rule 的真實結果
- [ ] 若本 repo 有額外測試 / lint / build 指令，需一併通過
- [ ] 若跳過任何檢查，PR 必須帶對應豁免 label + 理由

## 禁止
- 直接 commit 到 `main`
- 建立不符合命名規則的分支（必須 `feature/<slug>` 或 `wt/<feature>/<subtask>`）
- 發明新 `policy-exempt:*` label（**只能用 policy 列舉的白名單**）
- 把 agent symlink（AGENTS.md / GEMINI.md / .github/copilot-instructions.md）還原成獨立複本（`agent_files.mode: symlink` 下 R-14 會 FAIL）

## Exemption Labels 白名單
僅允許使用以下 labels 豁免對應規則（其他一律視同未豁免）：
- `policy-exempt:readme-sections` — R-02 README 必備段落
- `policy-exempt:changelog-format` — R-04 CHANGELOG 格式
- `policy-exempt:pr-title` — R-10 PR title conventional-commit 格式
- `policy-exempt:branch-name` — R-12 分支來源規則
- `policy-exempt:agent-files` — R-13 agent convention files 存在
- `policy-exempt:cli-help` — R-16 CLI help 同步
- `skip-changelog` — R-09 code 變動要求 CHANGELOG entry（特殊用途，需附理由）
- `wip` — R-11 自動通過 PR body checkbox 未全勾（work in progress）

> 各 policy 版本新增的 exemption label 列於下方對應「新增規則」段。

## v1.0.1 新增規則（issue 連結 / docs 對齊 / 語言）
> 本段於 policy 1.0.1 隨 R-17 / R-18 與語言規範新增。

- **R-17（PR↔issue，FAIL gate）**：PR body 引用 issue（`#N`）時必須為 closing-keyword 形式（`Closes` / `Fixes` / `Resolves #N`），merge 由 GitHub 原生自動關閉 issue 並留下 cross-reference；只引用不關閉時上 `policy-exempt:issue-link`。
- **R-18（docs 對齊，WARN，不擋 merge）**：`code_paths` 有變動但 `README.md` / `docs/**` 未同步時提醒；純內部變動可上 `policy-exempt:docs-sync`。
- **語言規範（checklist）**：依 repo 來源決定語言——`github.com/hamanpaul/*`、`github.com/paulc-arc/*` → zh-tw；arcadyan GitLab → en_US。涵蓋 PR 標題／內文與所有 comment。本 repo 屬 `hamanpaul` → zh-tw。
- **動工前（軟性，不打斷流程）**：若任務對應某 issue，`gh issue view <N>` 核對相關性後分支可命名 `feature/<N>-<slug>`，開 PR 於 body 寫 `Closes #N`；查無對應 issue 照常進行，不另開、不停。
- **Exemption 白名單新增**：`policy-exempt:issue-link`（R-17）、`policy-exempt:docs-sync`（R-18）。

## v1.0.2 新增規則（CI 測試 / 版本同步）
> 本段於 policy 1.0.2 隨 R-19 / R-20 新增。

- **R-19（CI 必須跑測試，FAIL gate）**：repo 存在 `tests/`（含 `test_*.py` / `*_test.py`）時，`.github/workflows/**` 必須有至少一個 workflow 實際執行測試（pytest / unittest / npm test 等）；新增測試套件而 CI 未涵蓋時須同步補上；豁免 label `policy-exempt:ci-tests`。本 template 已內建 `tests.yml` 骨架（tests/ 出現即自動執行 pytest）。
- **R-20（workflow policy_version 同步，FAIL gate，無豁免 label，比照 R-14）**：workflow 內宣告的 `policy_version` / `POLICY_VERSION` semver 字面值必須與 `.project-policy.yml` 的 `policy_version` 一致；input 宣告與 `${{ inputs.* }}` 模板表達式不在檢查範圍。
- **Exemption 白名單新增**：`policy-exempt:ci-tests`（R-19）。R-20 不設豁免。

## v1.0.3–1.0.4 新增規則（機密掃描 tier）
> 本段於 policy 1.0.3 隨 R-21 與 `tier` 欄位新增，1.0.4 將標記 config 化。

- **R-21（機密掃描，FAIL gate）**：宣告 `tier: shareable` 的 repo 含雇主機敏標記（內部代號、裝置型號、build 主機等）、個人絕對路徑或憑證模式則 FAIL；`tier: work` / `personal` 視為 not-applicable；合法引用上 `.project-policy.yml` 的 `secret_scan.allow`，命中時上 `policy-exempt:secret-scan` 並附理由。1.0.4 將機敏標記改為 baseline 資料檔 + per-repo extend-only 疊加。
- **`.project-policy.yml` 新增**：`tier`（`shareable` / `work` / `personal`）與 `secret_scan.allow` / `secret_scan.markers` / `secret_scan.public_names`。
- **Exemption 白名單新增**：`policy-exempt:secret-scan`（R-21）。

## v1.0.5 新增規則（doc-alignment 三層治理）
> 本段於 policy 1.0.5 隨 R-22 新增。

- **R-22（doc 懸空引用，FAIL / WARN）**：搬移／改名／刪除 code 產物（檔案、`def` / `class`）後，`README.md` / `docs/**` 仍殘留引用時偵測——本次變更新破壞 **FAIL**、陳年懸空 **WARN**、無 diff context（本地）降 WARN；無法即時處理上 `policy-exempt:doc-reference` 並附理由。
- **Doc-alignment review（advisory）**：除 R-22 抓得到的結構性懸空，另留意語意陳舊（引用都還在、但 docs 描述了已被改掉的架構／行為）；發現時於 PR 留言建議作者更新。不擋 merge；建議將 GitHub Copilot 設為 PR reviewer 啟用此層。
- **`.project-policy.yml` 新增**：`doc_reference.allow`。
- **Exemption 白名單新增**：`policy-exempt:doc-reference`（R-22）。

## v1.0.6 新增規則（agent 慣例檔 symlink 單一真檔 / 引擎 pin attestation）
> 本段於 policy 1.0.6 隨 R-23 與 agent 慣例檔單一真檔模型新增。

- **agent 慣例檔單一真檔（R-13 / R-14 升級）**：canonical `CLAUDE.md` 為唯一真檔，`AGENTS.md` / `GEMINI.md` / `.github/copilot-instructions.md` 改為指向它的 symlink，只維護一份，消除四份 byte-identical 複本。`.project-policy.yml` 設 `agent_files.mode: symlink`（預設 `copy` 向後相容，下游可漸進遷移）；`symlink` 模式下 R-14 強制鏡像檔為 resolve 到 `CLAUDE.md` 的 symlink，divergent 複本／錯誤目標／canonical 為 symlink 皆 FAIL。
- **R-23（引擎 pin ⟷ policy_version attestation，FAIL gate）**：workflow `uses:` 指向 `conventions_engine.repo` 的引擎版本（tag `@vX.Y.Z`，或 SHA `@<sha>` + 尾註 `# vX.Y.Z`）必須與 `.project-policy.yml` 的 `policy_version` 一致，否則 FAIL；純 SHA 無註解 WARN；`./` 在地引用或未設 `conventions_engine.repo` 則 not-applicable。閉合「repo 實際 pin 的引擎版本 ⟷ 宣告 policy_version」這條既有引擎只驗 intra-repo、看不到的缺口。
- **`.project-policy.yml` 新增**：`agent_files.mode`（`copy` / `symlink`）、`conventions_engine.repo`（`owner/repo`，空字串為 NA sentinel）。
- **Exemption 白名單新增**：`policy-exempt:engine-pin`（R-23）。
- **禁止新增**：把 agent symlink 還原成獨立複本（`agent_files.mode: symlink` 下 R-14 會 FAIL）。

## v1.0.7 新增規則（MOC 對齊）
> 本段於 policy 1.0.7 隨 R-24 新增。

- **R-24（moc-alignment，opt-in，FAIL/WARN）**：repo 於 `.project-policy.yml` 宣告 `moc`（`static` / `map` / `triggers`）後生效（未宣告 → not-applicable）。三瓣：靜態鮮度（`moc.triggers` 命中但 `moc.static` 未同步 → WARN）／動態連結懸空（`moc.map` 連到不存在的受治理產物 `openspec/changes/**`・`docs/superpowers/{specs,plans}/**`，本次新破壞 FAIL、陳年 WARN）／動態連結孤兒（active openspec change・plan・spec 未被連結 → WARN，永不 FAIL）。內容跟著專案走（留各專案 repo），引擎只出規則；platform-agnostic（純 git-level，不依賴 GitHub/GitLab）。
- **MOC 狀態語意對齊（advisory）**：`moc.map` 上某 stage 宣稱 done 是否真 done、被 postpone 的 stage 是否還誤掛 done，屬語意層，由 Copilot reviewer 留言提醒，不入確定性規則。
- **Exemption 白名單新增**：`policy-exempt:moc-alignment`（R-24）。

## v1.0.12 新增規則（隨 paulsha-conventions 1.0.8→1.0.12 升級）

- **R-14（無豁免）**：本 repo 採 symlink 模式；`AGENTS.md`、`GEMINI.md`、`.github/copilot-instructions.md` 必須持續指向 `CLAUDE.md`。
- **R-21（tier: shareable 生效）**：全 repo 不得含個人絕對路徑、使用者名或雇主／廠商識別；一律改用 `$HOME`、env、相對路徑或測試暫存目錄。
- **R-22（doc-reference，diff-aware）**：本次 PR 新造成的 README / docs 懸空引用為 FAIL；陳年問題屬 WARN。
- **R-23（引擎 pin attestation）**：`policy-check.yml` 的 reusable workflow pin、`policy_engine_ref`、`.project-policy.yml` 的 `policy_version` 必須同步對齊。
- **R-24（moc-alignment）**：僅在 `.project-policy.yml` 宣告 `moc` 時生效；未宣告則 not-applicable。
- **升版流程**：調整 policy pin 前，先以目標引擎版本在本機實跑 policy-check 確認零 fail，再推送分支。
