> owner 2026-12-03 裁決：production 建置時安裝五種 agent CLI 當下最新版；agy 複製建置主機當下執行檔，記錄實際版本及 SHA256。容器內不更新；升版以重建並替換 image，回復使用前一 image。CI image 維持固定版本以確保測試可重現。本裁決取代下文歷史鎖版規定。

# paulsha-thala M4 實作規格（v0.3.10 計畫 · M4 Single-container Docker Self-host Runtime）

> **版本**：M4 規格 v0.3-r4 修訂稿（r3 經 astra 第 3 輪對抗審查 3 條逐條處置後的版本；r3 是 r2 經 astra 第 2 輪 5 條處置的版本，r2 是 v0.3 定稿草案經 astra 第 1 輪 16 條處置、併入 SP3 本機實測的版本；未經 owner 裁決）。**日期**：2026-10-15。**來源計畫版本**：`docs/refactor-plan-v0.3.10.txt`（v0.3.10；M4 列 L2137～L2182，M5 列 L2183～L2230，及 §17C、§17D、§17F、§19 等展開章節）。
> **產出流程**：範圍筆記（`$HOME/.claude/jobs/c6c6504f/tmp/m4/m4-scope.md`，由四份唯讀盤點 sweep-plan／sweep-deferrals／sweep-code／sweep-env 合成）→ 兩個 spike（SP1 容器拓樸與權限、SP2 process 收容；報告 `sp1-report.md`、`sp2-report.md`，同目錄）→ 三份獨立草稿 → 三位評審 → 合成稿 v0.2 → 對抗審查（覆蓋面 6 條、故障面 13 條，共 19 條；處置見 §0.9）→ 定稿草案 v0.3 → astra（gpt-6-astra）第 1 輪對抗審查 16 條，每條經懷疑者以 repo 原文與程式逐條查證（16 條皆成立，其中 3 條嚴重度由 high 調為 medium），依編排者裁決與 SP3 本機實測（`sp3-report.md`，同目錄）修訂 → 修訂稿 r2（處置見 §0.10、§0.11）→ 修訂稿 r3 → 本修訂稿 r4（見下兩行）。三稿視角：**A＝契約優先**（先定型別、schema、寫入者分工、協定，再推行為）；**B＝故障優先**（先列故障與恢復要求，再推設計與 fixture）；**C＝操作者優先**（先列操作者旅程、runbook 與故障排除，再推機制）。評審總分（滿分 60）：評審一 A 49／B 54／C 53，選 B；評審二 A 47／B 53／C 50，選 B；評審三 A 47／B 47／C 51，選 C。**主幹＝B**（2 票）。合成作法：以 B 為主幹，移植評審列出的全部 grafts（去重後 A 稿 21 項、C 稿 22 項，共 43 項移植；B 稿 13 項為主幹保留），逐條處置全部 blockers（三位評審 × 三稿共 46 條），衝突以計畫原文與現有程式為準並記入 §0.6～§0.8；合成時另以 repo 原文與 SP1／SP2 報告查出 9 項評審未列的修正（§0.8，N-1～N-9）。
> **r3 產出**（2026-10-15）：r2 → astra（gpt-6-astra）第 2 輪對抗審查 5 條（`astra-r2-findings.json`，同目錄），每條經懷疑者以 repo 原文與 `feature/m3-core` `121b49b` 的程式查證（5 條皆成立，#1、#2 嚴重度由 high 調為 medium），依編排者裁決（§0.12 末段 (a)～(d)）修訂 → 修訂稿 r3（處置見 §0.12；第 1 輪部分落實項的「r3 補完」註記見 §0.10）。
> **r4 產出**（2026-10-15）：r3 → astra（gpt-6-astra）第 3 輪對抗審查 3 條（`astra-r3-findings.json`，同目錄），每條經懷疑者以 repo 原文與 `feature/m3-core` `121b49b` 的程式查證（3 條皆成立，嚴重度皆維持 medium），修訂時再以 grep 自行核對行號，依編排者裁決（§0.13 末段 (a)～(c)）修訂 → 本修訂稿 r4（處置見 §0.13；前兩輪部分落實項的「r4 補完」註記見 §0.10 #8、#16 與 §0.12 #2、#5）。；**v1.0 定稿（2026-10-15）**：astra 第 4 輪 2 項 medium（F-REL12 驗收歸屬、F-REL34 (d) 情境與 migration 零 active 契約互斥）由編排者直接採納修正（§0.14），不需推翻既有裁決；之後的規格修正比照 M3 以 §14.6 裁決列記錄
> **檔案落點**：審定後為 `docs/m4-spec.md`；本稿只寫在工作流輸出路徑（`$HOME/.claude/jobs/c6c6504f/tmp/m4/m4-spec-r4.md`；前三版為同目錄的 `m4-spec-r3.md`、`m4-spec-r2.md`、`m4-spec-draft.md`），未改 repo。
> **引用慣例**：計畫寫「L行號」（`docs/refactor-plan-v0.3.10.txt`）；規格寫「m1／m2／m3 §x Lyyy」（`docs/m1-spec.md`、`docs/m2-spec.md`、`docs/m3-spec.md`）；出關報告寫「exit §x Lyyy」（`docs/m3-exit-report.md`）；spike 報告寫「SP1 §x」「SP2 §x」；程式寫 `crates/<crate>/src/<file>.rs:行號`，全部以 `feature/m3-core` `121b49b` grep 確認（2026-10-15）；計畫要新增的檔案（例 `agents/pi.rs`、`installer.rs`）標「新檔」。查不到的寫「未查到」。家目錄一律以 `$HOME` 表示（R-21）。
> **鐵律**：唯一規範來源為計畫；與計畫衝突者記錄於 §0.3，不翻案；本規格對計畫字面的偏離一律列 owner 問題（§14.1），不自行定案。M1～M3 已裁決項（m1 §13.4、m2 §13.8、m3 §14.1／§14.6 的 owner 已裁決列與編排者裁決列）不翻案。範圍以 §18 M4 列為準、不刪減（§1）。P1 命名：新 pub 型別只用統一名稱或 naming lint 後綴白名單（`crates/thala-domain/src/naming.rs:499` 的 `SUFFIX_WHITELIST`：Id、Ref、Kind、Error、Port、View、Facts、Trace、Event、Outcome、Condition、Reason、Record、Key、Intent、Receipt、Verdict、Evaluation、Producer），全部先在 §4 code block 宣告（§4.0）；散文以反引號出現的非型別 CamelCase 名稱集中列在 §4.12 的 `text` code block；新 pub 型別定稿清單見 §4.13。每條出關條件至少一個具名 fixture，並標平台（§1.3、§12）。thala-domain 零 I/O。測試不得讀寫真實 `$HOME`、使用者 git 設定、真實憑證或網路；容器測試只用 fake harness、fake gh、fake pi 端點與暫存 volume，真實 harness 證據只在編排者本機另行取得（§12.0）。
> **未裁決項標示**：凡 owner 尚未裁決者一律標「編排者暫定」，並可在 §14.1（owner 問題 O-xx）或 §14.2（技術選型 T-xx）以編號追溯；需編排者授權的 M1～M3 既有檔變更列在 §13.6（第 1～28 列編排者已授權，2026-10-15，astra r1 後；第 29、30 列於 astra r1 處置後追加授權；第 1、30 列於 astra r2 後擴充改寫、第 31、32 列 astra r2 後新增，皆標「編排者已授權（2026-10-15，astra r2 後）」；第 3、6 列於 astra r3 後改寫工作包歸屬、第 33 列 astra r3 後新增，皆標「編排者已授權（2026-10-15，astra r3 後）」）。
> **repo 前提**：HEAD＝`feature/m3-core` `121b49b`（M3 出關，未合併 main；`origin/main`＝`af06fc2`）。M4 WP0a 開工前依 O-00 決定分支基準，並以基準程式重新 grep 本規格引用的掛點行號（記入 §14.6）。migration 目前到 0004（`crates/thala-store/src/migrate.rs:15`），M4 新增 0005；若 M3 合併 main 時另增 migration，0005 順延為「最後一號＋1」。

---

## 0. 併入與修正總表（可稽核）

### 0.1 計畫章節 → 本規格落點

| 計畫章節（行號） | 內容 | 本規格落點 |
|---|---|---|
| §18 M4 列 L2137–L2181 | 範圍 S1～S10、出關 X1～X9、明確不做 N1～N4 | §1.2～§1.4（逐條） |
| §17C.1 L1740–1756 | tini -s → thala-init → daemon；thala-init 職責 | §3.1、§5.1～§5.3 |
| §17C.3 L1762–1771 | runtime envelope | 沿用 m3 §6.2；容器路徑 §3.3 |
| §17C.4 L1773–1783（還原 L1850–1860） | persistent volumes 與權限 | §3.3、§3.4、§5.5 |
| §17C.5 L1785–1787（還原 L1862–1864） | credential 由 host 唯讀來源、逐 job materialize | §8.4 |
| §17C.6 L1789–1791（還原 L1866–1868） | daemon 權限、非 privileged、不掛 Docker socket | §2、§3.6 |
| §17C.7 L1793–1801；§17C.8 L1803–1805 | C8 四種重啟語意；runtime instance | §5.4～§5.6 |
| §17C.9 L1807–1826 | Core hot release、release manifest、promotion gate、備份與回退 | §9 |
| §17C.10 L1828–1838 | full image upgrade 的 drain 序列 | §5.7、§9.6 |
| §17C.11 L1840–1842 | bubblewrap／namespace 只作 hardening | §1.4（不做）、§8.1 |
| §17D.1～17D.7 L1897–1942；還原 L1944–1979 | candidate-test domain、#1302 build identity、merge ≠ promotion ≠ image replace、promotion TOCTOU | §8.6、§8.7、§9.4 |
| C5 L241–250；C6 L252–256；C8 L264–335；C9 L372–392 | 出關 gate | §10.7（C5／C6 容器內）、§5（C8-A／B／C）、§9（C8-D）、§11.1（C9） |
| C7 L258–262、L337–370；V8 L627–639、L657–667；L1068–1072 | merge queue、CAS、兩步對帳 | §10.1～§10.4 |
| §11.12 L1004–1018；§17.2 L1537–1557 | discovery 定期化、零付費、可用性判定表 | §6 |
| §9.6 L832–858 | skill 清單定期掃描與可重現 | §6.5、§6.6 |
| §17 L1505–1524；§17.1 L1526–1535 | subscription-first、pi 最後、fallback 說明 | §7.1～§7.3 |
| §12 L1152–1163；§12A L1221–1223 | budget 鏈、settle 冪等、每訂閱預留 | §7.4～§7.6 |
| §11.6 L958–960；L1036–1038 | 多 UID、每 job 獨立 HOME／config／input | §8.1～§8.5 |
| External API Budget L2465–2467；§15 L1376、L1420 | conditional refresh、budget、dependency scope、monitor 只讀 | §10.5、§10.6 |
| §19 L2339–2357；§19.1 L2361–2394；§19.2～19.4 L2396–2421 | replacement installer 十七步與失敗語意 | §11.1 |
| §17F.5～17F.7 L1707–1733 | doctor、Cleanup Zero、candidate 保存 | §11.2、§11.3 |
| §22 L2751–2858 | 開放實作問題 | §14.2（逐項處置，含 T-xx） |

### 0.2 M1～M3 推給 M4 的每一項的決定（範圍筆記 §2 的 A～K 共 74 項；「阻擋」欄沿用範圍筆記判斷）

| ID | 項目（摘要） | 阻擋 | M4 決定 | 落點 |
|---|---|---|---|---|
| A1 | 單一 image：tini、thala-init、daemon、Core、四 harness、skills、Git/toolchain、optional Hippo | 是 | 承接。skills 不烘進 image（唯讀掛載，O-13）；Hippo 不入 image（O-11）；pi 視 O-01 | §3.2 |
| A2 | thala-init 重啟迴圈、上限即 unhealthy、SIGTERM 轉 drain | 是 | **修正（Z27；待 owner 裁決 O-27）**：重啟迴圈與上限承接；SIGTERM 改為「關派工＋daemon 優雅關閉、不寫持久 gate、不等 job」，完整 drain 由 `thala-ctl down`／`upgrade-image` 在 stop 之前完成；未 drain 的 `docker stop` 會終止 job（C8-C 語意），屬已列出的計畫字面偏離（§16 第 22 項）。另新增 SIGHUP 重置（不重啟容器即可恢復，保住執行中 job）；狀態寫 `/run/thala/init-health.json`（C 稿）（對抗審查 coverage-6） | §5.1、§5.3、§14.1 O-27 |
| A3 | PID 1 收割 orphan；daemon 不得是 PID 1 直接 child；不靠 waitpid | 是 | 承接；thala-init 不設 subreaper、只 wait 自己的 daemon。SP1 §4.1 已驗：daemon 被 SIGKILL 後 Core 與 job 由 PID 1 收養並存活，新 daemon 沿用既有 Core（Core lock） | §5.1 |
| A4 | runtime instance 由容器啟動注入 | 是 | 承接（T-02）：thala-init 產生，經 `THALA_RUNTIME_INSTANCE_ID` 傳 daemon；SP1 §4.1、§4.6 已驗 daemon 重啟沿用、容器重建換新 | §5.4 |
| A5 | image 二進位不可變、關自動更新、唯讀 rootfs | 是 | 承接；唯讀 rootfs 為結構保證，環境變數停更新只是加強 | §3.2、§3.6 |
| A6 | job HOME 路徑段不得含 `.claude` | 是 | 承接；設定載入時驗證，違反即拒絕啟動 | §3.3、§8.3 |
| A7 | toolchain 全域可讀 | 是 | 承接：`/opt/rust` 0755、root 擁有，job 另給私有 `CARGO_HOME` | §3.2、§8.3 |
| A8 | `/bin/kill` 必須存在 | 否 | 承接為 image 建置檢查（procps） | §3.2 |
| A9 | root 布局初始化與 `UidSeparationUnavailable` 具體原因 | 是 | 承接，並加嚴：容器模式布局不合格**拒絕啟動**，不退回同 UID；啟動時只**建立缺少的**目錄（SP1 §3：空的 `.git/worktrees` 會在 daemon 啟動後消失，下次啟動即靜默退成 Observe），既有項目擁有者／權限不符不自動修正、列出逐項原因；DB 不存在時由 daemon 以 Core UID 執行 `thala-core --init`（SP1 §3：daemon 不自建 DB，現行 `thala-core` 無此旗標，`crates/thala-daemon/src/bin/thala-core.rs:98`～`:100`）；`--init` 與 `IntakeClosed` gate、`volume_identity` 同一交易，`volume-set.json` 帶初始化狀態（D-25） | §5.2、§5.6、§8.2 |
| A10 | service 註冊 | 否 | 不做（容器內由 tini／thala-init 取代；M7） | §1.4 |
| A11 | store 寫入停滯 120 秒／總上限 600 秒 | 否 | 沿用 M3 常數（`crates/thala-store/src/write.rs:61`、`:63`），只在磁碟滿 fixture 驗證不留半套 | §11.3 |
| A12 | setsid 逃逸、無 cgroup | 裁決 | **改以逐 attempt UID 租約＋「該 UID 無程序」掃描收容**（T-13 改寫），cgroup 不列 MVP。SP2 §3(c) 實測：每 job 獨占 UID 時，掃 `/proc` 取該 UID → SIGKILL → 回收 → 重掃，在 60 程序含持續再生者下 1～2 輪收斂；cgroup 方案需 init 階段持有 SYS_ADMIN（SP2 §2、§4） | §8.1 |
| B1 | attempt HOME／config／input 隔離（env 全量繼承） | 是 | 承接：Linux job env 改白名單，config 由範本生成，TMPDIR 逐 attempt | §8.3 |
| B2 | credential 最小化、逐 attempt、結束清除、不進 claim state | 是 | 承接：授予紀錄兩階段、收取即撤銷、不回寫；撤銷時比對授予檔 digest，偵測到 attempt 內刷新即 doctor `CredentialRefreshedInAttempt`（C 稿） | §8.4 |
| B3 | candidate-test domain | 是 | 承接：candidate-test UID 池＋獨立 HOME／state／tmp；不新增 Persona（T-07） | §8.6 |
| B4 | `ship_required` evidence 必須來自 UID 分離 | 是 | 承接；容器模式只有 UID 分離（A9 加嚴後自然成立） | §8.2 |
| B5 | 獨立 object store、刻意規避防護、外部 filter 隔離 | 裁決 | 威脅模型 B（O-07）：做結構可保證者（物件不可被他 job 替換、跨 attempt 不同 UID）；D-2 為共用 store 只有 Core 寫＋逐 attempt object 目錄＋嚴格匯入（對抗審查後）；匯入早於收取的第一個共用 repo 查詢、匯入前 lstat 驗證與 Core 私有 quarantine（astra r1 #1、SP3 §1）；行為型規避不做 | §2、§8.5 |
| B6 | Unix endpoint 權限跟隨 symlink | 否 | 由布局消除：socket 在 `/state`（Core UID 0700）內，job 無法建立替換路徑 | §3.3 |
| B7 | WorktreeExec symlink 規避 | 否 | 不做（行為型，O-07） | §1.4 |
| B8 | `within_allowed_scope` 細粒度 | 否 | 不做（計畫 M4 列未要求；沿用 M3 恆 true，O-20） | §1.4 |
| B9 | claude keychain 實機查明 | 否 | 容器內只用檔案憑證；Linux 容器不適用 keychain；Windows 主機另列 M7 | §8.4 |
| B10 | submodule 基準 | 否 | 不做；維持 M3 fail-closed | §1.4 |
| C1 | agent snapshot 定期刷新 | 是 | 承接：daemon 排程，預設 600 秒；憑證來源變更另以 30 秒輪詢觸發 | §6.2 |
| C2 | skill 清單定期掃描 | 是 | 承接：Core 每 60 秒 polling（T-10），並採用世代目錄＋完成標記；同步只對 entry 解一層參照，目錄樹內部 symlink 原樣交給 M3 掃描器判定（D-34；astra r1 #2） | §6.5 |
| C3 | pi discover | 是 | 承接：`HarnessKind::Pi`、`harness/pi.json`、本機 profile 檢查（不連網） | §7.1 |
| C4 | agy discover | 是 | 承接 discover；`dispatch_enabled` 維持 false（O-02） | §6.3 |
| C5 | credential 移除／登入失效／quota 變化後更新 snapshot，不依賴 launch | 是 | 承接；憑證來源改掛目錄以避開單檔 bind 的 inode 釘住 | §6.2、§8.4 |
| C6 | codex／claude 無免費額度命令 | 是 | 以真實 job 事件為 quota 來源（T-12）；出貨表 `quota_readable` 維持 false（`crates/thala-daemon/src/agents/mod.rs:419` 寫死），M4 不改；claude 的 `rate_limit_event` 解析已在 repo，codex 來源未查到 | §7.3 |
| C7 | skill 使用機械觀測 | 裁決 | T-18：能機械觀測就採用，否則保留自報；不擋出關 | §6.6 |
| C8 | discovery 持久化兩份 | 否 | 整併為 store 單一入口 | §6.4 |
| D1 | 真實 usage 與 Settle | 是 | 承接；claim budget 維持 job 單位（Settle＝預留，M3 行為）；pi 的 API budget 以千 token 計，Settle＝min(實際, 預留)、超出記 overrun（D-7、D-13） | §7.5 |
| D2 | 每訂閱額度預留 | 裁決 | M4 實作並以 store 併發測試驗收（O-14） | §7.4 |
| D3 | API budget 建立路徑 | 是 | 承接：provider 命名空間 `pi:<profile>`（D-14）；設定宣告、Core 啟動時冪等寫入、版本化 budget id；`api_budget_remaining` 只計各 profile 的現役列 | §7.5 |
| D4 | 可用訂閱集合為空改走 pi | 是 | 承接；預算不足以 store 端 `pi_dispatchable_remaining` 歸 0（D-14），推導自然 blocked，不改 M1 的 `> 0` 條件；pi 落入首選 eligible 的缺口、以及排除 pi 後空集合要能進 API lane，需一點 M1 修補（D-23，§13.6 第 1 列，編排者已授權 2026-10-15；astra r1 #6） | §7.2 |
| D5 | weekly／5h 免費來源與 TTL | 是 | 承接（T-12）：已知 <10% 的 weekly 觀測一律保持到 `resets_at_unix`（L1545 的喚醒條件），不受 TTL 影響；TTL 只套用在 ≥10% 的觀測；沒有 reset 時間的 <10% 觀測以 TTL 作保守過期（對抗審查 coverage-5） | §7.3 |
| D6 | root／claim 成本基礎資料 | 是 | 承接：`CostView`，不做 analytics（Z15） | §7.6 |
| D7 | 「為什麼跳下一個訂閱／為什麼進 pi」 | 是 | 承接：`FallbackTrace` 存派工紀錄與 derived view | §7.2 |
| D8 | `CostControlOptionEvaluation` 不呼叫 | 否 | 維持不呼叫 | §1.4 |
| E1 | 本機 Merge 執行者與 `HeadMerged` 產生者 | 是 | 承接：thala-git `execute(Merge)`＝以 CAS 把 target ref 前進到 ship ref commit；先寫 `merge_intents`（planned commit＝ship ref commit）再 CAS（D-15）；Core 在對帳 Done 時套用 `HeadMerged` | §10.1、§10.2 |
| E2 | V8 兩步對帳與 receipt 遺失重查 | 是 | 承接：live 呼叫 M1 `reconcile_merge`（`crates/thala-domain/src/git_operation.rs:153`） | §10.3 |
| E3 | development 到 Done 劇本；Archive | 是／裁決 | Done 劇本承接（fixture repo）；Archive 計畫未定義，不做 | §10.4 |
| E4 | provider CAS 與 receipt 來源 | 裁決 | O-05 預設：只做受管 repo 本機 CAS | §10.1 |
| E5 | ship ref 回收 | 否 | **M3 已有刪除者**：daemon 的 worktree 對帳 `cleanup_closed_claim_refs`（`crates/thala-daemon/src/worktree.rs:1987`，ship 前綴在 `:2040`）已對 `closure_kind IS NOT NULL` 的 claim 刪 `refs/thala/ship/<claim>/*`。M4 只擴充這個唯一刪除者：刪除成功（或發現 ref 已不存在）後寫 `ship_refs.recycled_seq`；Core 不另設刪除者（對抗審查 coverage-3） | §10.4 |
| E6 | 衝突路徑端到端實跑 | 否 | M5 實跑；M4 只保持 fixture 綠 | §15 |
| E7 | `ExpectedResult` 型別可能不足 | 風險 | 以本機 Merge 的 receipt＝ship ref commit 降低風險；不足時記 §14.6 | §10.1 |
| E8 | `CreatePullRequest`／`CloseIssue` live | 裁決 | O-05 預設不做；後果見 §10.5（PR 觀測在 M4 無 production 消費者） | §10.5、§14.1 O-21 |
| F1 | C8-C 容器重啟實測 | 是 | 承接 | §5.5 |
| F2 | C8-D 與 D2～D4 | 是 | 承接 | §9 |
| F3 | migration 前備份與回退 | 是 | 承接：VACUUM INTO（SP3 §4：bundled SQLite 3.45.0 支援），保留 3 份；還原由 Core UID 執行，且在 rename 前把該 promotion 改寫為終結狀態（D-26；astra r1 #8）；開檔入口與還原以維護鎖互斥，手動還原另走不檢查現役 promotion 狀態的入口（D-26；astra r3 #1、#2）；`ReleaseSwitch` 期間暫停外部效果並拒收全部業務寫入（D-27；astra r1 #9） | §9.5 |
| F4 | 舊 binary 遇較新 schema 必須拒絕 | 是 | 承接：`migrate_with` 拒絕較新版本；所有正式開檔點改用不 migrate 的 `open_checked`，以編譯期 `SchemaRangeRecord` 與 DB 內 `schema_compat` 判定（D-17） | §9.7 |
| F5 | PID namespace／hidepid 下 inspect 回 `Unreadable` | 是 | SP1 §4.2 已驗：Docker 預設 `/proc` 無 hidepid，root（無 SYS_PTRACE）可讀他 UID 的 `stat` 與 `cmdline`，inspect 只用這兩者；容器設定禁止 hidepid；不可讀時拒絕啟動（沿用 M3 fail-closed） | §5.2、§5.5 |
| F6 | C5、C8-A、C8-B 容器內重驗 | 是 | 承接 | §5.3、§10.7 |
| F7 | git 子行程不可中斷、legacy pending 寬限 120 秒 | 否 | 沿用；drain 的「0 active」包含 pending git 操作 | §5.7 |
| G1 | C9 installer 與十七步 | 是 | 承接：host 端 `thala-installer` bin、檔案型 fixture legacy（A 稿）；lock＝flock＋持有者紀錄，持有者已死需 `--recover`（D-21）；第 12 步子狀態可續做、第 15 步 smoke 以固定 claim id 冪等續做（D-29；astra r1 #14） | §11.1 |
| G2 | legacy 是什麼、誰停止 | 裁決 | O-03 預設：M4 只對 fixture legacy；cortex adapter 不進 M4 build | §11.1 |
| H1 | GitHub conditional refresh、snapshot 寫入者 | 是 | 承接：daemon forge worker（forge UID）執行、Core 只寫 refresh intent（T-08 修正）；寫入者分工見 §9.9 | §10.5、§9.9 |
| H2 | external API budget／backoff 數值 | 是 | O-06 預設數值 | §10.6 |
| H3 | C6 的 GitHub 403／429 注入 | 是 | 承接（fake gh） | §10.7 |
| I1 | doctor 磁碟用量 | 是 | 承接：每 volume 水位、worktree 用量、Thala 各區大小；另加 host 端磁碟守衛與儲存故障閂（D-9 補充；WSL2 下容器內看不到 C:） | §11.2 |
| I2 | retention：runtime 目錄、skill 快取、job HOME、notification、log | 否 | 承接（長期運行與磁碟規則需要） | §11.3 |
| I3 | `refs/thala/*` 殘留盤點 | 否 | 承接 | §11.2 |
| I4 | candidate ref 到期掃描、JEV 引用查詢 | 否 | 不做（M4+；doctor 只報數量） | §1.4 |
| J1 | Windows 真 harness 實跑 | 裁決 | **編排者裁決（2026-10-15）**：不是容器出關條件，但 M4 內以非阻擋項 W-1 承接（M3 exit §8 第 10、13 項）；Windows CI 維持全綠，且不得以 CI 綠取代 W-1 | §1.7、§14.1 O-08 |
| J2 | Windows `s11_12_daemon_startup_inventory` 間歇失敗 | 否 | 不在 M4 範圍；若 M4 變更使其惡化則記 §14.6 | §14.4 |
| J3 | Windows git 逾時 filter 殘留 | 否 | 不做 | §1.4 |
| J4 | Windows 多帳號隔離 | 否 | M7 | §1.4 |
| K1 | 多 repo | 裁決 | O-09：不做並行；補 `repo_id` fail-closed | §10.4 |
| K2 | build-id 格式 | 是 | T-06：candidate tree id＋executed artifact digest；release 以 binary sha256 為身分 | §8.7、§9.2 |
| K3 | #1289 gate evidence 的 production parity 實跑 | 是 | 承接為容器內 #1302 重跑（candidate-test UID） | §8.7 |
| K4 | M3 待覆核暫定（C5 rollout 取 model、prompt stdin、scope 恆 true） | 裁決 | O-20：沿用並在容器內重驗 | §10.7、§14.1 |
| K5 | Hippo integration | 裁決 | O-11：不入 image，維持 no-op | §1.4 |
| K6 | R19 usage／cost capability | — | 併入 D1、D6 | §7.5、§7.6 |
| K7 | `rust-toolchain.toml` 未鎖版本 | 是 | O-12：鎖 1.96.1 | §3.2、§13 WP0a |
| K8 | gate runner 只有兩種 | 否 | 不擴充 | §1.4 |

**阻擋 M4 的項目 → 代表 fixture**（A 稿 §0.2 的「逐項落點」移植；只列上表「阻擋」欄為「是」者，依族分組；fixture 的輸入／期望／反例見各章）：

| 族 | 阻擋項 | 代表 fixture |
|---|---|---|
| A 容器拓樸 | A1、A2、A3、A4、A5、A6、A7、A9 | F-IMG2、F-IMG8、F-IMG9、F-INIT1～F-INIT6、F-C8B1、F-C8B2、F-IMG3、F-IMG6、F-ISO7、F-ISO1、F-VOL3、F-VOL4、F-CTL5 |
| B 隔離 | B1、B2、B3、B4 | F-ISO3、F-ISO8、F-CRED1～F-CRED4、F-CRED8、F-CT1～F-CT5、F-ISO1、F-ISO12～F-ISO20 |
| C snapshot | C1、C2、C3、C4、C5、C6 | F-SNAP1～F-SNAP4、F-SNAP10、F-SK1、F-PI1、F-SNAP7、F-Q1、F-Q6、F-SK7、F-CTL6 |
| D 資源與 budget | D1、D3、D4、D5、D6、D7 | F-B1、F-B3、F-B5、F-B8、F-B9、F-PI2～F-PI4、F-Q2、F-Q3、F-Q7、F-B6、F-PI6、F-PI9 |
| E merge | E1、E2、E3 | F-MQ1～F-MQ7、F-MQ10 |
| F C8 | F1～F6 | F-C8C1～F-C8C5、F-C8B3、F-REL1～F-REL12、F-REL17～F-REL20、F-REL23、F-REL25、F-REL27～F-REL35、F-X1a、F-X0a |
| G C9 | G1 | F-C9-1～F-C9-21 |
| H GitHub | H1、H2、H3 | F-GH1～F-GH10、F-C6S1、F-C6S2、F-C6S4 |
| I doctor | I1 | F-DOC1、F-DOC3、F-DOC4、F-DOC8、F-DOC9 |
| K 其他 | K2、K3、K7 | F-CT6、F-CT7、F-IMG4、F-IMG2（toolchain 版本） |

### 0.3 計畫內部矛盾、留白與 M3 落差（記錄，不翻案）

**計畫留白與矛盾**（Z 編號沿用範圍筆記 §5.1，證據行號已回查）：

| Z | 內容 | 本規格處置 |
|---|---|---|
| Z1 | M4 要求「C9 全通」（L2162、L2178），但 C9 實際執行在 M6（L2234、L2250） | M4 以 fixture legacy 跑完十七步並通過 X9 的五節點；真實 cutover 屬 M6（O-03）。M4 build 不含 cortex adapter（§11.1） |
| Z2 | 「C6 execution subset」未定義 | 採 L256 原文三張 claim × 四種注入，在容器內跑（O-04，§10.7） |
| Z3 | `/claim`（L1781）與 `/work`（L1858）並存 | 以 §17C.4 正文 `/claim` 為準（O-18） |
| Z4 | C8-C「新的 generation」（L308）與「新 attempt」（L1799） | 沿用 m3 §0.5 第 11 條定稿：attempt+1，generation 依 `generation_after` |
| Z5 | 每訂閱額度預留在 M4（L2144）與 M5（L2192）重疊，M4 無出關條件 | M4 實作並以 store 併發 fixture 驗收；M5 實跑（O-14） |
| Z6 | V8 讀「當下 target HEAD」（L639、L667）vs 不可變 merge 結果（L1072） | 以 L1072 為準；M1 `reconcile_merge` 已依此實作 |
| Z7 | R16（L2490）殘文 | 視為殘文 |
| Z8 | 5h／unknown「暫定」字樣（L1522、L2610） | 以 §17.2 判定表 L1547、L1549 為準 |
| Z9 | L933「agy 後補」 | 沿用 m3 §0.5 第 1 條：agy 在 MVP；M4 只 discover（O-02） |
| Z10 | R28（L2502、L2534）container 延 M7 | 殘文；M4 為單容器 |
| Z11 | monitor「M4 foundation」（L2483） | 沿用 m3 §0.5 第 3 條；M4 只補 fallback 說明欄（T-17） |
| Z12 | M4 列未提 thala-init、manifest 回退、刪除四條件、candidate ref GC | thala-init 與 manifest 回退依 §17C 正文納入；candidate ref GC 讀回屬 M5 實跑（L1733） |
| Z13 | R24 Hippo「M4 integration」無出關條件 | O-11：不入 image |
| Z14 | R19 usage／cost「自 M4 可表達」 | 併入 §7.5、§7.6 |
| Z15 | 「root/claim 成本基礎資料」無欄位定義；完整 analytics 屬 M7（L2276） | `CostView`：每 job 實際 token、overrun、root 彙總；不做 analytics |
| Z16 | external API budget 數值、client、backoff 無條文 | O-06 預設；§10.6 |
| Z17 | 「candidate-test image 的 build-id」（L2789）vs 一般 Core 變更不重建 image（L1920） | 解讀為 candidate binary 的 build-id，不另建 image（T-06） |
| Z18 | hot release 機制（M4）與 production promotion 為獨立 claim（L1930、L2795） | O-15：M4 交付機制與操作者命令；promotion claim workflow 不在 M4 |
| Z19 | N4 與 L2785、L2793（daemon 控制 Docker）字面矛盾 | 殘文；Thala 在容器內不接觸 docker |
| Z20 | 「0 付費」證明方式與「正確 discover」判準 | fake CLI argv ⊆ 免費命令表、fake pi 端點請求數＝0；「正確」＝六欄等於 image 宣告版本表與實際登入狀態（§6.3） |
| Z21 | 定期刷新週期與執行者 | agent：daemon 每 600 秒；skill：Core 每 60 秒（T-09、T-10） |
| Z22 | X9 列五節點、§19.1 有十七步 | 十七步全做；五節點為必過斷言（§11.1） |
| Z23 | doctor「disk」範圍 | O-19：worktree 用量＋各 volume 水位＋Thala 各區大小 |
| Z24 | C8-C workload 未寫 | fake harness 長 job（`THALA_FAKE_SCENARIO` sleep＋分段輸出） |
| Z25 | M5／M6 量化門檻寫法不一致 | 不影響 M4；`job_usage` 保留足夠欄位供 M5 量測 |
| Z26 | 檔尾 v0.3.8、§18.5 引用 | 文書殘留，不影響 |

**本稿新增的計畫留白**（範圍筆記未列）：

| Z | 內容 | 本規格處置 |
|---|---|---|
| Z27 | L1756「轉發 SIGTERM 進入 drain」與 docker stop 的寬限期（預設數秒後 SIGKILL）不相容：drain 要等 running job 結束（L1833），可能數小時 | 編排者暫定：SIGTERM 只做「關閉派工（行程內）＋daemon 優雅關閉」；完整 drain 由 host 腳本在 stop 之前以 `thala drain --wait` 完成（§5.7）。未 drain 直接 stop＝C8-C 語意（job 被終止、claim state 不丟、確認不存在後新 attempt）。這是對 L1756 字面的偏離，列 owner 問題 O-27（§14.1），§0.2 A2 標「修正」 |
| Z28 | §17C.9 的「daemon 切回前一 release」假設 daemon 能操作新舊兩種 schema；M3 的 daemon 直接寫 SQLite（discovery、runtime instance、launch） | daemon 宣告支援的 schema 範圍；超出範圍的 release 一律視為 image 升級（§9.3） |
| Z29 | persistent `/releases/current` 與 image 升級的關係未定義：新 image 的 daemon 可能啟動舊的 hot-released Core | image 變更時以 image 內建 release 為準，經同一 promotion gate（§9.6） |
| Z30 | PullRequest snapshot 只歸屬於有成功 `CreatePullRequest` 的 claim（`crates/thala-store/src/facts.rs:2191` 的 `snapshot_belongs_to_claim`）；O-05 預設 M4 不做 PR 建立 | M4 的 PR 觀測沒有 production 消費者；X8 與 C6 以 fixture 關聯 PR 驗證（§10.5，O-21） |
| Z31 | L1787「Core 本身不需要 provider secret」是否涵蓋 GitHub token | 採涵蓋解讀：GitHub token 只給 forge UID 子程序，Core 不持有（§10.5） |
| Z32 | §17C.4 寫 `/git` 為「bare mirrors / object cache」（L1779、L1856），M3 的 `root_git_layout_valid` 假設 `<repo>/.git` 子目錄，SP1 以 non-bare 布局實跑通過（SP1 §2） | 合成稿預設 non-bare `/git/<repo>/.git`（沿用 M3 程式、已實測）；改 bare 列 O-24（A 稿），若 owner 要求 bare，WP4a-2／WP8 改以 gitdir 本身檢查並記 §14.6 |
| Z33 | L2417 只規定「replacement 新 container 在 legacy 刪除完成前不得開放 intake」，未規定非 C9 的首次啟動 | 合成稿把它推廣為**所有新安裝**的預設：新 DB 初始化時寫 `IntakeClosed` gate，C9 第 16 步或操作者 `thala intake open` 才解除（D-18，A 稿 §0.5 第 8 點） |
| Z34 | L1868「workflow、下一步、授權、選模、evidence、merge queue 都不得搬進 daemon」與 D-4（GitHub refresh 在 daemon） | 解讀為不衝突：forge worker 只做外部觀測 I/O 並寫 snapshot（與 M3 daemon 寫 AgentCapability snapshot 同類），「誰需要刷新」仍由 Core 依推導寫 refresh intent；寫入者分工見 §9.9 |

**M3 實作與計畫的落差**（G 編號沿用範圍筆記 §5.2）：G-01（skill 掃描在 Core）沿用 T-10；G-02 定期刷新 → §6；G-03 任一行程開 DB 都 migrate → §9.7；G-04 Core 從 daemon 同目錄啟動 → §9.6；G-05 Merge 未實作 → §10.1；G-06 無 candidate-test UID → §8.6；G-07 憑證整檔複製不清除、env 全量繼承 → §8.3、§8.4；G-08 quota 無主動來源、Settle＝估計值 → §7.3、§7.5；G-09 skill 使用自報 → §6.6；G-10 setsid 逃逸 → §8.1；G-11 boot_id 當 instance → §5.4；G-12 E4 在同 UID 取得 → §10.7（容器內 UID 分離重做）；G-13 單一 repo → §10.4；G-14 build-id → §8.7；G-15 工具鏈未鎖 → §3.2；G-16 無 retention → §11.3；G-17 monitor socket 位置 → §3.3；G-18 daemon／Core 無協定版本 → §9.2。合成時另查到（評審未列，§0.8）：G-19 pi 可經首選 eligible 或 JEV 判斷先於可用訂閱被選（`crates/thala-domain/src/next_step.rs:4059`～`:4132`）→ D-23；G-20 DB 必須先由 Core 建立、`thala-core` 無 `--init`（SP1 §3）→ §5.2；G-21 空的 `.git/worktrees` 在 daemon 啟動後消失、下次啟動靜默退成 Observe（SP1 §3）→ §8.2；G-22 `api_budget_remaining` 加總所有 `scope='api'` budget（`crates/thala-store/src/facts.rs:2584`）→ D-14；G-23 `DerivedViewRecord` 為 `deny_unknown_fields`（`crates/thala-domain/src/projection.rs:272`～`:273`），Core 熱切若改 view 格式，舊 daemon 的 monitor 解不開 → D-16；G-24 claim budget 的估計是每 job `Units(1)`（`crates/thala-domain/src/next_step.rs:733`），Core 以此金額 Reserve（`crates/thala-daemon/src/core_loop.rs:1296`）→ D-13。

### 0.4 對範圍筆記預設的修正（設計決定；理由見各章，裁決狀態見 §14）

| # | 範圍筆記預設 | 本稿決定 | 故障依據 |
|---|---|---|---|
| D-1 | persona 固定 UID＋一個 candidate-test UID（T-07）；process 收容走 SP2 cgroup（T-13） | **逐 attempt UID 租約池**（planner／builder／reviewer／candidate-test 四池）；租約釋放前必須「該 UID 在容器 PID namespace 內沒有任何程序」；有殘留即由 daemon 以 UID 為單位 SIGKILL 後再釋放。SP2 §3(c) 已實測可行（§0.5）；殘餘風險：掃描與 kill 非原子（先殺 session leader、設輪數上限、殘留即告警）、D-state 程序殺不掉（租約保持、doctor）。**租約 UID 會被後續 attempt 重用**，所以釋放條件另含 (4) 該 attempt 的全部可寫路徑（job HOME、TMPDIR `/claim/tmp/<job>@<attempt>`、candidate-test 目錄 `/claim/candidate-test/<job>@<attempt>/`）已刪（astra r1 #4）、(5) attempt object 目錄已刪、(6) `/tmp`、`/dev/shm`、`/dev/mqueue` 無該 UID 擁有的檔案且無該 UID 的 SysV IPC 物件（SP3 §1.5）；池 UID 的主群組為同號私有群組、無輔助群組（對抗審查 coverage-1、failure-7；§3.4、§8.1）。**分層**（astra r1 #3）：退出列只代表 wrapper／tree 已死、不要求 UID 歸零；殘留程序回收以退出列為前提、不以已收取為前提；容器模式的收取改為等該 UID 歸零（daemon 寫 `uid_leases.processes_cleared_seq`）；釋放在收取與清理之後 | setsid 逃逸的程序仍保有 UID；同 persona 並行 job 互寫 HOME／worktree（M5 L2188 cross-talk）；他 job 預先持有的可寫 fd |
| D-2 | builder 不寫共用 objects，改 alternates＋每 job object 目錄（O-07） | **對抗審查後改回範圍筆記方向並加強**（合成稿 v0.2 的 sticky 3775 方案廢止）：容器模式下共用 `objects/` 只有 Core UID 能寫（core 0755／檔案 0444）；每 attempt 一個 object 目錄 `/claim/attempt-objects/<job>@<attempt>`（租約 UID:core 2750），job 以 `GIT_OBJECT_DIRECTORY` 寫入、共用 store 以 `GIT_ALTERNATE_OBJECT_DIRECTORIES` 唯讀提供；收取時 Core 以自己的 UID 經 `index-pack --strict` 匯入（內容重算名稱＋fsck＋連通性），匯入後刪除 attempt 目錄（租約釋放條件 (5)）。SP3 §1 已實測主幹成立（§0.11）；之後若任一項被推翻 → 停工回報編排者，**不得**改回 job 可寫共用 store（§8.5）。**astra r1 與 SP3 後補強**：(a) 匯入排在收取對該 attempt 的第一個需要新物件的共用 repo 查詢之前（`crates/thala-daemon/src/harvest.rs:450` 的 `head_commit`；v0.3 寫的 `:561` 是 `ensure_builder_branch_ref` 的定義、呼叫點在 `:482`），wrapper 的量測（`crates/thala-daemon/src/wrapper.rs:1404`～`:1411`）以 daemon 寫入的 launch 資料提供 object context（astra r1 #1）；(b) 匯入前 lstat 驗證（禁止 symlink、FIFO、socket、裝置、`info/` 下名稱含 `alternates` 的檔、非預期名稱）、兩段命令皆有逾時、租約 UID 已歸零才匯入、`index-pack` 在 Core 私有 quarantine 成功後才搬進共用 store（SP3 §1.4、§1.7）；(c) job 可以自行產生 pack（SP3 §1.4 c8a），pack 與 loose object 一樣經驗證與重算 | 物件替換讓「受測內容」與「審查內容」不同；sticky 只擋非擁有者，租約 UID 被後續 attempt 重用時擋不住（coverage-1），且 git 對已存在物件不驗內容，可被預先植入同名毀損物件（failure-1） |
| D-3 | host 以唯讀單檔 bind mount 憑證（O-10） | 改為唯讀掛載**專用目錄**（host 同步腳本維護）；daemon 每 30 秒輪詢、複製到 tmpfs 快取；逐 attempt 授予紀錄兩階段；收取即撤銷；**不回寫**（同 UID 受管部署見 D-22 的修正）；SP1 §4.5 實測 discovery 會在 HOME 內寫檔，所以來源目錄不能當 HOME，discovery 一律用暫存 HOME。SP3 §3 實測：單檔 bind 看不到 rename 替換與刪除（刪除後容器仍讀得到舊內容）；目錄 bind 看得到目錄內檔案的替換、刪除、新增，但看不到**被掛載的目錄本身**被替換——因此憑證與 skills 都掛**穩定的父目錄**（一次建立、永不替換），host 以同目錄暫存檔 `mv -f` 更新、`unlink` 撤銷，skills 世代以相對 symlink `current` 經 `mv -T` 切換；daemon 每次輪詢重新 open、不長期持有 fd | 單檔 bind 會釘住舊 inode，host 端刪除或以 rename 更新都看不到 → X5「移除 credential」永不反映；job 回寫是快取污染途徑 |
| D-4 | GitHub refresh 在 Core 側（T-08） | daemon 的 forge worker 以專用 forge UID 執行 `gh`；Core 只依 dependency scope 寫 refresh intent | L1787 Core 不持 secret；token 外洩面只剩 forge UID 子程序 |
| D-5 | 只有 Core 可 migrate、較新 schema 拒絕（T-05） | 加上：daemon 宣告 `DAEMON_SCHEMA_MIN..=DAEMON_SCHEMA_MAX`；hot release 只允許同 schema；含 migration 的 Core release 須 drain 且在 daemon 範圍內；超出範圍＝image 升級；image 升級失敗由 host 腳本回到前一 image＋備份 | daemon 會寫 DB；切回前一 release 時 daemon 必須仍能操作 DB（Z28） |
| D-6 | daemon 從 `/releases/current` 啟動 Core、首次開機種入（T-04） | 加上 image 內建 release 規則（Z29）：image 變更時採用內建 release（經 digest 與相容 gate），同 image 重啟則沿用 current | 新 daemon＋舊 hot-released Core 不相容 |
| D-7 | 以真實值 Settle（WP7） | Usage 記實際；Settle＝min(實際, 預留)；超出部分記 `overrun_units` 並自後續可用額扣除；usage 不可觀測時全額 Settle | M1 `ledger_apply` 在 settled 超過 limit 時回 `Overspend`（`crates/thala-domain/src/budget.rs:147`），harvest 交易會中止而卡死 |
| D-8 | 容器內 UID 與布局初始化（WP4a-1、WP4a-2） | 容器模式（`deployment = container`）禁止退回同 UID；布局不合格、volume 身分不符、Docker API 可達（D-12 的明示 ack 例外）、`/proc` 不可讀，一律拒絕啟動並寫具體原因 | 靜默降級會讓 X3 與 `ship_required` 失效；錯掛空 volume 會從乾淨 DB 重新開始而孤立舊 job |
| D-9 | 磁碟告警門檻 100 GiB（O-19） | 兩段水位：warn 只報 doctor；critical 由 daemon 暫停 launch（不新增 `BlockedReason`／`LaunchRefusal` 變體）；以 tmpfs 限額容器做 ENOSPC fixture；可設 `disk.critical_pauses_launch=false` 改為只告警（O-19）。另加：host 端 `thala-ctl disk-guard`（讀 Windows 側可用量，低於門檻開 `HostDiskLow` gate；O-29）與儲存故障閂（寫入回 EIO／EROFS／ENOSPC 時停 launch、收取退避，不靠 `statvfs`）——WSL2 下容器內 `statvfs` 看不到 C: 耗盡，vhdx 長不大時寫入回 EIO 而不是 ENOSPC（對抗審查 failure-9） | 磁碟滿時重試只會讓失敗風暴擴大 |
| D-10 | C9 installer 為 host 端 CLI（WP12） | 加上：journal 存 host 端（不進任何 SQLite）；M4 build 不含 cortex adapter；任何檢查失敗維持 fence＋停止，解除只能 `thala-installer abort` | 第 13 步會初始化乾淨 SQLite，journal 放進去會被清掉；物理上排除誤刪真 cortex |
| D-11 | thala-init backoff 與上限（T-01） | 加上 SIGHUP：重置計數並重啟 daemon，不必重啟容器（保住執行中 job）；`thala-ctl reload`（設定變更）與 `init-reset` 都送 SIGHUP（C 稿的 SIGUSR1 併入） | unhealthy 後只能 `docker restart` 會把所有 job 殺掉 |
| D-12 | 不使用 Docker socket（N4） | 加上啟動檢查與**週期檢查**（週期隨 doctor 每 300 秒，對抗審查 failure-13）：容器內不得連到 host dockerd 的 TCP API（SP3 §2 實測：本機 dockerd 只監聽 `127.0.0.1:2375`，預設 bridge 容器連閘道、`host.docker.internal`、127.0.0.1 的 2375／2376 皆被拒，容器內無 docker.sock，`docker info` 無 TCP 警告；`preflight` 預期 `OK`。這是 host 設定事實、不是結構保證，改綁 `0.0.0.0` 即可達，所以探測保留）；啟動時可連到即拒絕啟動，執行中可連到即開 `DockerApiReachable` dispatch gate 停止 launch。補 host 端 `thala-ctl preflight`（`up` 前自動執行的一次性容器探測）與明示降級：owner 可設 `docker_api_reachable_ack=true` 讓 daemon 啟動，但 doctor 常駐 error `DockerApiReachable`，出關報告把 X3 標「未完成」（評審二 blocker 的處置）。**astra r1 #5 後降級**：探測與 gate 是偵測式——gate 只停新 launch，已在執行的 job 網路權限不變、偵測延遲最長 300 秒；§2.3 把此項從「結構保證」移到「偵測並停派工」，出關證據取得期間 gate 曾開啟者 X3 判未完成 | 惡意 job 經網路控制 host docker＝完全逃逸 |
| D-13 | 以真實值 Settle、Units＝token（B 稿 T-23） | 加 `budgets.unit_kind`：claim budget 維持 `job_units`（M1 推導估計每 job `Units(1)`，Settle＝預留，不寫 Usage 列）；pi 的 API budget 用 `kilo_tokens`（A 稿 §0.5 第 4 點） | 若 claim budget 改計 token，`settle = min(實際, 1)` 會讓每個 job 記巨量 overrun，claim budget 立即耗盡（G-24） |
| D-14 | API budget 以 provider 為 owner | provider 命名空間 `pi:<profile>`；現役列（版本最大者）的 limit 是該 profile 的**總上限**（不是增量）；`api_budget_remaining`＝現役 limit −（該 profile **所有版本**的未結預留＋已結算＋overrun），不足該 profile 單 job 預留量時視為 0；dispatch 交易內再算一次（對抗審查 failure-8；O-28）；GitHub 額度另用 `forge_api_windows`，不進 `budgets`（A 稿 §0.5 第 3 點） | 現行加總所有 `scope='api'`（G-22）：多版本列或其他 API 用途被重複計入；剩餘 > 0 但不足一個 job 時 dispatch 每 tick 因 `Overspend` 失敗 |
| D-15 | Merge＝CAS 前進到 ship ref commit | CAS 前先寫 `merge_intents`（planned commit＝ship ref commit、expected old、strategy）；重做時先查 target history 是否已含 planned commit（A 稿 §0.5 第 5 點） | Core 在 CAS 後、寫結果前被殺；ship ref 若已被回收仍能確定當初要合入的 commit |
| D-16 | monitor 協定沿用 1、view 變更 additive | release manifest 加 `monitor_wire`，與 daemon 不同即 `RequiresImageUpgrade`；M4 對外 view 的新欄位使 `MONITOR_WIRE` 由 1 升 2（O-25）（A 稿 §0.5 第 2 點） | `DerivedViewRecord` 為 `deny_unknown_fields`（G-23），新 Core 寫出新欄位會讓舊 daemon 的 monitor 解碼失敗 |
| D-17 | 只有 Core migrate（T-05） | 所有正式開檔點改 `open_checked`（不 migrate），以編譯期 `SchemaRangeRecord` 判定；DB 內 `schema_compat(version, min_reader, min_writer)` 供日後較舊 binary 判讀；只有 `open_for_migration` 能升版（A 稿 §5.8、C 稿 §5.1）；全部開檔入口在開檔之前先取維護共享鎖（D-26；astra r3 #1）；既有入口的呼叫點遷移與 `open_path` 限測試在同一包（WP3）完成（D-24；astra r3 #3） | 現行 `open_path` 每次開檔都 migrate（`crates/thala-store/src/connection.rs:82`）；`migrate_with` 對較新 schema 靜默略過 |
| D-18 | C9 第 12 步才關 intake | 所有新 DB 初始化即寫 `IntakeClosed` gate；C9 第 16 步或操作者 `thala intake open` 解除；`thala submit --smoke` 只在 gate 存在且 DB 無任何 claim 時收一張；同一 smoke claim id、內容相同的重送視為已提交（冪等，astra r1 #14）（A 稿 §0.5 第 8 點）；gate 只擋新 claim，`submit --revise-spec`／`--revise-authorization` 修訂既有 claim 不受影響（astra r2 #1） | L2417；避免全新容器在 owner 確認前接單（Z33） |
| D-19 | host 腳本 `thala-container.sh` 多個子命令 | 單一入口 `thala-ctl`：子命令表、退出碼 0／2／3／4／5、首行 `OK`／`REFUSED`／`FAILED`；`down` 在有 active job 時預設拒絕，只有 `--crash` 走 C8-C（C 稿 §0.5 第 1 點）；`down` 先開 `Drain` gate（origin＝down）再查 0 active，拒絕時只還原本次開的 gate，通過才 stop（astra r1 #13）。**astra r2 #4 補強**：`begin_launch`（`crates/thala-store/src/write.rs:2749`）在既有 IMMEDIATE 交易內重讀 `dispatch_gates`，`launch_allowed` 為 false 即不寫 `launch_pending_seq`、不取租約、回 false（§5.7、§8.1；§13.6 第 31 列），所以已通過 daemon 預檢、尚未 `begin_launch` 的在途 launch 只有兩種先後：gate 先提交 → 不 launch；`launch_pending` 先提交 → `drain status` 計入 active、`down` 拒絕 | 日常停機與故障注入共用路徑時，誤操作會靜默殺 job |
| D-20 | `thala release install` 以 root 經 docker exec 執行 | CLI 一律以 Core UID 執行（`thala-ctl exec`）；release install／promote／rollback／adopt-image 只寫 `release_requests` 列，由 daemon（root）執行；manifest 以**專用 release-probe UID**（不屬任何租約池、不綁 job）、空環境、rlimit 與逾時執行 `thala-core --release-manifest` 取得，前後以 UID 掃描回收殘留程序（對抗審查 failure-2；A 稿 §5.5、C 稿 §0.5 第 9 點）；來源以 `openat2(RESOLVE_BENEATH｜RESOLVE_NO_SYMLINKS)` 開啟並拒絕硬連結（failure-12） | 未核准的 binary 不以 root 執行；CLI 不需 `/releases` 寫權；`exec-root` 縮成白名單 |
| D-21 | installer lock＝flock | flock 保證互斥；lock 檔另記 pid＋start time＋nonce＋run id；journal 有未完成 run 且持有者已死時，一般重跑拒絕，須 `thala-installer resume --recover`（C 稿 §11.4） | 自動接手會讓操作者忽略前次中斷的原因 |
| D-22 | 憑證不回寫 | 加偵測：授予時記 digest（只存 tmpfs，不進 SQLite），撤銷時比對，不同即 doctor `CredentialRefreshedInAttempt`（C 稿） | O-10 的輪換式 refresh token 風險需要偵測訊號。2027-01-01 owner 修正（#122）：同 UID 受管部署會把 job 內換新的 Codex 登入存回 `credential_source_dir`，只接受同一帳號、較晚換新的登入，且只更新 token 與換新時間。多 UID 部署維持不回寫 |
| D-23 | 不改 M1 推導 | 唯一例外（編排者已授權 2026-10-15，§13.6 第 1 列；astra r2 後擴充）：(1) 首選 eligible 排除 `harness == "pi"`（`crates/thala-domain/src/next_step.rs:4059`），只作用於「從其他模型新選擇」：`reason` 為 `SemanticRepair` 且 `semantic_model`（`:4041`～`:4048`，失敗 attempt 的 agent＋model）本身就是該 pi 時保留，沿用 M1「Semantic 修復沿用該 attempt 的 agent＋model」的契約（m1 §6.5 第 4 點 L1437、m1 L1929），但進入選取前另須 `api_fallback == AllowedAfterSubscriptions` 且 `api_budget_remaining > 0`（與 API lane 同一組進場條件），不成立即 `NoEligibleAgentModel`（astra r2 #3）；(2) 排除後 eligible 為空（`:4076`）時，若「排除前」有通過同一組過濾的 pi、`reason` 不是 `SemanticRepair`、`api_fallback == AllowedAfterSubscriptions` 且 `api_budget_remaining > 0`，改以該 pi 走與 `:4316`～`:4369` 相同的 API lane；否則照舊 `NoEligibleAgentModel`（astra r1 #6）。pi 只能經 API lane 進場，或以 `SemanticRepair` 沿用同一 pi（同一組進場條件；C 稿 §13.2 第 1 列） | pi 在 `allowed_agent_models` 時會進入首選 eligible，JEV 判斷或 `eligible[0]` 可能先選 pi，違反 subscription-first（L1507～L1524）（G-19）；只排除而不補 (2) 時，授權只含 pi 或訂閱全被獨立性剔除的 claim 在 API budget 充足下仍 `NoEligibleAgentModel`（`:4076`～`:4078` 先於 API lane 就 `continue`），違反 L1555；排除若不分 `reason`，前次已合法使用 pi 的 `SemanticRepair` 會被清空 eligible、又被空集合分支以 `SemanticRepair` 拒絕，違反 m1 §6.5 第 4 點（astra r2 #3） |
| D-24 | WP0、WP4 各為單包 | WP0 拆 WP0a（規格、lint、CI 骨架、toolchain）與 WP0b（空模組、掛點、clap stub、預切檔）；WP4 拆 WP4a（image、thala-init、容器啟動檢查、CI container job）與 WP4b（`thala-ctl`、`thala health`、runbook 實跑）（評審三 blocker）；astra r1 #16 後 WP4a 再拆 WP4a-1（image、thala-init、容器啟動檢查、image flavor，只依 WP0b）與 WP4a-2（volume 身分、`--init`、首次 release 種入，依 WP1～WP3），WP2 另依 WP1，quota 真實輸出擷取改為 WP7 前置的 SP4（§13.2～§13.4）；astra r2 #5 後：dispatch gate 的最小實作（store 端 gate 入口與交易內檢查、daemon `gates.rs`、`thala drain`／`intake` CLI）歸 WP3，WP0b 只留簽名凍結、恆 open 的 stub；F-REL25 單一 owner＝WP11 且 WP11 依 WP9；WP4b 另依 WP5（§13.3～§13.5）；astra r3 #3 後：WP2 只 additive 新增開檔入口，不限制 `open_path`、不啟用 F-REL16；WP3 遷移全部正式呼叫點、為既有入口加維護鎖，同包最後一步才把 `open_path` 限為測試並啟用 F-REL16（§13.3、§13.4、§13.6 第 3、6、33 列） | 兩包都在關鍵路徑上且過重 |
| D-25 | （合成稿 v0.2：先寫四份 `volume-set.json`，`--init` 建 DB 後 daemon 再補 `volume_identity`） | `thala-core --init --volume-set-key <key>` 在**同一交易**內套用 migration 1～5、寫 `schema_compat`、`IntakeClosed` gate 與 `volume_identity`；`volume-set.json` 帶 `state`（`initializing`／`complete`），`release_records`、`image_builtin_releases`、`image_adoptions` 的補記冪等且在標 `complete` 之前完成；標 `complete` 後 DB 消失一律拒絕啟動、不建新 DB（§5.6 決策表；對抗審查 failure-3、failure-4） | 非原子初始化的崩潰窗口會讓新 DB 的 intake 預設開啟（違反 D-18）、身分永久不符，或在舊 `/claim` 上建出空 DB（FM-05） |
| D-26 | （合成稿 v0.2：daemon 以 root 複製備份並 rename） | 備份還原由**Core UID** 執行 `thala-core --restore-from <備份> --promotion <id>`（產出檔 core 0600），之後 daemon 跑 `ensure_db_sidecar_ownership`；`thala volume restore-backup` 同樣以 Core UID 執行（對抗審查 failure-5）。**astra r1 #8 後補強**：還原在 rename 之前，於 `state.db.restore-tmp` 內把該 promotion 改寫為 `rolled_back`（reason `restored_from_backup`）、關閉快照內的 `ReleaseSwitch` gate、追加通知，rename 因此原子帶入終結狀態，不留「rename 後、`RolledBack` 寫入前」的窗口（§9.5）。**astra r2 #2 後補強**：刪除現役 sidecar 之前，daemon 先排空現役 DB 的連線（monitor 以與全域 stop 分離的維護旗標停止服務並釋放每個連線的唯讀 handle、daemon 關閉自己的連線；§13.6 第 32 列），還原程序再以資料庫檔的 EXCLUSIVE 鎖證明沒有其他連線、以 journal 模式切換讓 SQLite 把 WAL（含 `RollingBack`）併入主檔並自行刪除 WAL，之後才 rename；取不到鎖即不動任何檔、保持 `RollingBack` 於下一輪重做（§9.5 第 (0)、(4) 步；T-43）。**astra r3 後補強**：(1) 跨開檔入口的**維護鎖** `state.db.maint`（與 `state.db` 同目錄、永不 rename 或刪除）：`thala-store` 的全部開檔入口在開 DB 之前取共享鎖並持有到連線關閉，還原程序在開現役 DB 之前以非阻塞方式取排他鎖、持有到 rename 與目錄 fsync 完成；取代 r3 的「rename 後持鎖 5 秒」——固定等待管不到「已開檔、尚未取 SQLite 鎖」的連線（astra r3 #1；§9.5、§9.7、T-45）；(2) 還原分兩個入口：daemon 自動回退的 `thala-core --restore-from <備份> --promotion <id>` 保留 `rolling_back` guard；手動的 `thala volume restore-backup` 不帶 promotion id、不檢查現役 promotion 狀態，以停機、維護排他鎖、備份身分與 `--accept-loss` 為契約，並在 restore-tmp 內終結快照的 promotion、寫一列 `manual_restore` 紀錄（astra r3 #2；§9.5、T-46） | root 複製出的 `state.db` 擁有者是 root，違反 m3 §6.9.3 L2597（B-2），daemon 拒絕啟動、Core 開不了檔，回退本身把系統卡死；monitor 或 CLI 連線仍開著時刪除現役 WAL，`RollingBack` 可能只在 WAL 而隨之遺失，或舊 inode 上的連線關閉時以檔名刪掉新 DB 的 WAL（astra r2 #2）；已開檔、尚未取 SQLite 鎖的連線在 rename 後恢復時落在舊 inode，可能以檔名建立或刪除新 DB 的 sidecar（astra r3 #1）；手動還原被自動回退的 guard 擋下，image 回退無法完成（astra r3 #2） |
| D-27 | （合成稿 v0.2：`ReleaseSwitch` 只擋 launch 與 CLI 寫入） | `ReleaseSwitch` 期間 Core 不執行任何有外部效果的 GitOperation（Merge、FormShipCandidate、CreateCandidateRef、DeleteBranch、RecycleCandidateRef）、daemon 的 forge worker 暫停、worktree 對帳只報告不刪除；`thala volume restore-backup` 先比較現役 DB 與備份的 `sequence` 最大值與 claim 數，有差異時必須 `--accept-loss`，否則退出 3（對抗審查 failure-6）。**astra r1 #9 後補強**：`ReleaseSwitch` 期間另拒收全部會寫 DB 的業務命令（submit、decide、cancel、budget、intake、drain／reopen、release 請求），gate 檢查與寫入在同一個 IMMEDIATE 交易（§5.7）。**astra r2 #1 後補強**：拒收以實際 CLI 呼叫鏈為準——`submit`（`submit_claim`）、`submit --revise-spec`（`insert_spec`）、`submit --revise-authorization`（`insert_authorization_version`）、`decide`（`request_answer`）、`cancel`（`cancel_claim`）、`budget api create`（`insert_budget`），cli.rs 把拒絕對應為退出碼 3；`insert_decision`（harvest）與 `request_job_cancel`（Core 的取消推導）是 Core 內部寫入，不擋；M3 沒有 job 層的 cancel 命令（§5.7、§13.6 第 30 列） | 健康期內的 CAS、forge 請求、ref 回收不可逆，回退還原備份後 DB 與 target／遠端不一致；image 層回退若靜默還原會吃掉升級後的全部寫入 |
| D-28 | （合成稿 v0.2：容器 fixture 一律寫「正式 image」，實際用 `THALA_FAKE_HARNESSES=1` 變體） | 三種 image flavor：**prod**（真實 harness、Thala 無 test-support）、**ci-release**（Thala 二進位與 prod 同一 builder 產物、無 test-support，只把 harness／gh／pi 換成 fake 外部執行檔）、**ci-test**（Thala 帶 test-support，只給 crash point、fixture release、fake legacy 用）。X1 的 C8-A／B／C／D 同 schema 熱切、X3、F-INIT4、F-IMG* 一律在 release flavor（ci-release 或 prod）上跑；出關另需編排者本機以 prod image 重跑「prod 重跑清單」並記 image id 與 label（F-X0a）；release flavor 的 daemon 拒絕 `build_flavor=test_support` 的 release（§3.2、§12.0；對抗審查 coverage-2、failure-10） | 驗證複本必須等於 production：在帶 test-support 或 fake rootfs 的 image 上取得的證據不等於出貨物 |
| D-29 | （合成稿 v0.2：C9 第 12 步 `up --fresh` 不可續做） | 第 12 步拆子狀態（volume 建立、容器啟動、`seed-repo`、healthy）記入 journal；`thala-ctl up --resume-fresh --installer-run <id>` 只在既有 volume／容器都帶同一 `thala.installer-run` label（已記 key 時另比對 volume-set key）時允許；第 11 步已驗證刪除完成者，`resume --recover` 只重驗第 11 步再接續（對抗審查 failure-11）；第 15 步的 smoke claim id 在提交前先寫入 journal，提交與續做以它冪等，第 13 步的 claims＝0 在 smoke 已提交後改驗「只有該 smoke claim」（astra r1 #14） | legacy 已刪後 installer 若在第 12 步崩潰，原設計會停在 `InstallFailed` 且無續做路徑 |
| D-30 | （v0.3：forge worker 以回應結果寫 `forge_api_windows`） | spawn `gh` 之前在同一 store 交易內先把本視窗 `requests` 加 1 並提交；回應只更新 `not_modified`／`rate_limited`／`consecutive_failures`／backoff；結果未知的請求不退回額度（§10.5、§10.6；astra r1 #15） | 請求已送出、入帳前崩潰時，重啟後計數未增加而重送，反覆可突破 `hourly_request_limit` |
| D-31 | （v0.3：以內建 release 是否曾記入 `image_builtin_releases` 判斷 image 更換） | 另設 append-only 的 `image_adoptions`（最近一次採用的 image 身分）；啟動時本 image 與最近採用者不同即重走相容判定與 promotion gate，相同才沿用 `current`，且沿用前另對 `current` 重判相容、不被本 daemon 接受就改採本 image 內建 release（§9.6；astra r1 #11） | A→B→A 時 A 已在歷史表內而被當成同一 image 重啟，A 的 daemon 搭配 B 的 Core；還原備份後 `current` 與 DB 不一致 |
| D-32 | （v0.3：`release_compat` 依序判定、第一個成立者為結果） | 先排除拒絕與 image 升級（第 1～4 步，提前回傳），再合併 drain 需求（envelope、terminal、stage 契約）與 migration 需求，最後一起輸出（§9.3；astra r1 #10） | stage 契約與 schema 同時改變時回 `DrainThenSwitch{migration: None}`，不備份、不傳 `--allow-migration` |
| D-33 | （v0.3：`--allow-migration` 要求 promotion 狀態為 `BackedUp`） | 改為要求 `Switched`（§9.4 先寫 `switched` 再切 `current`、再以新 Core 啟動），並驗證備份檔存在且 sha256 等於 `backup_sha256`、`from`／`to` 與 DB 版本一致、`ReleaseSwitch` 與 `Drain` gate 皆在、0 active、0 pending git；重放時依 DB 版本決定是否帶旗標（§9.4、§9.7；astra r1 #7） | 啟動新 Core 時狀態已是 `Switched`，合法 migration 一律被拒，C8-D3 路徑不可達 |
| D-34 | （v0.3：`sync-skills` 以 `rsync -aL` 全面解參照） | 只對 entry（skills root 的直接子項）解一層參照，目錄樹內部 symlink 原樣保留給 Core 以 M3 §9.2 的同一掃描器判定；懸空 entry 以世代內的固定懸空 symlink 保留，清單照實報 `DanglingSymlink`（§3.5、§6.5；astra r1 #2） | 全面解參照讓內部越界 symlink 變成普通檔，越界內容進 generation、快取與 job 掛載，繞過 m3 §9.2 L2975；懸空 entry 讓 rsync 回 23 或靜默消失 |


### 0.5 SP1／SP2 已完成的實測與對規格的影響（合成時納入；報告在工作流目錄，未進 repo）

兩份 spike 報告在三份草稿完成前已產出，但三稿都把 SP1／SP2 當成待做。合成稿直接採用其結論；限制：debug build、WSL2 核心 6.6.87.2、Docker 28.4.0、cgroup v2，其他主機可能不同（SP1 §6、SP2 §7）。

| 實測 | 結論 | 對規格的影響 | 落點 |
|---|---|---|---|
| SP1 §4.1 拓樸 | `tini -s` 直接帶 daemon：daemon 一死容器即退出；加 init 層後 daemon 被 SIGKILL，Core 與 job 由 PID 1 收養並存活，新 daemon 沿用既有 Core（Core lock） | thala-init 必要、不是 subreaper；C8-B 設計成立 | §3.1、§5.1 |
| SP1 §4.1 容器停止 | `docker stop`／`rm` 後 PID namespace 結束，所有 job 必死；store 完整保留 | 「daemon 重啟不殺 job」不得延伸到容器重啟；容器重啟一律走 C8-C | §5.5 |
| SP1 §4.3 capability | `--cap-drop=ALL` 加 DAC_OVERRIDE、SETUID、SETGID、CHOWN、FOWNER、KILL 六項為最小集（逐項移除皆有失敗證據）；不需 SYS_PTRACE、DAC_READ_SEARCH、SYS_ADMIN、SETPCAP | O-16 候選集定案；F-IMG5 比對此集合 | §3.6 |
| SP1 §4.2 `/proc` | 無 hidepid；root 無 SYS_PTRACE 仍可讀他 UID 的 `stat`（含 start time）與 `cmdline`；`cwd`、`exe`、`fd`、`environ` 不可讀 | inspect 與 UID 掃描只能依賴 `stat`、`status`、`cmdline` | §5.2、§8.1 |
| SP1 §4.4 唯讀根 | `--read-only` 需 tmpfs `/tmp`（1777，Core 在內建立隔離 git 環境）與 `/run` | 容器參數 | §3.6 |
| SP1 §3 啟動前提 | DB 必須先由 Core UID 建立（daemon 回 `state database must be initialized by Core before daemon startup`）；空 `.git/worktrees` 在 daemon 啟動後消失，下次啟動靜默退成 Observe | 新增 `thala-core --init`；布局只建缺少目錄；容器模式不得靜默降級 | §5.2、§8.2 |
| SP1 §4.4 帳號 | 唯讀根下不能 useradd | 所有 UID（含四個租約池）烘進 image | §3.2、§3.4 |
| SP1 §4.5 discovery | 無憑證時三 harness 免費命令正常、無付費跡象；codex 的 node shim 需 `toolchain_executables.node` 與 `inherited_env.PATH`；CLI 會在 HOME 內寫檔 | `daemon.json` 由 image 產生並含兩項；discovery 用暫存 HOME | §3.2、§6.2 |
| SP1 §3 docker exec | `docker exec` 不繼承 PID 1 環境，CLI 缺 `THALA_CONFIG` 即失敗 | `thala-ctl exec` 一律帶 `-e THALA_CONFIG` | §3.5 |
| SP2 §2 cgroup | 非 privileged 容器預設 `/sys/fs/cgroup` 唯讀；需 init 階段 SYS_ADMIN remount 才能委派 | cgroup 不列 MVP（D-1） | §8.1 |
| SP2 §3 收容 | 獨占 UID＋subreaper＋`/proc` UID 掃描 kill：60 程序含 respawner，1～2 輪、0.2～0.36 秒收斂；環境標記需 SYS_PTRACE 且漏掉 `env -i`（59/60）；缺 KILL 會 EPERM；reap 迴圈遇 `(0,0)` 必須跳出 | D-1 採用；環境標記不作機制；KILL 必要；reap 迴圈規則入 §8.1 | §8.1 |
| 未涵蓋 | sticky objects 下 git 行為（D-2；對抗審查後 D-2 改寫，SP3 (1) 改驗 attempt object 目錄與嚴格匯入）、單檔與目錄 bind 在 host rename 後的可見性（D-3）、容器到 host dockerd TCP 的可達性（D-12）、帶憑證時 CLI 免費命令的行為、codex `--sandbox workspace-write` 在容器內啟動 | 列 SP3（§13.2）；D-2、D-3、D-12 三項與 SQLite 版本**已由 SP3 完成**，結論併入見 §0.11；帶憑證時的 CLI 免費命令與 codex sandbox 啟動仍未驗，屬 WP14 | §13.2、§0.11 |

### 0.6 評審移植（grafts）→ 合成稿落點與取捨

三位評審列出的 grafts 去重後：A 稿 21 項、C 稿 22 項移植；B 稿 13 項為主幹保留。「取捨」欄記錄與主幹或程式衝突時的處置。

| # | 來源（評審） | 移植內容 | 落點 | 取捨 |
|---|---|---|---|---|
| GA-01 | A §0.5-3（一） | `api_budget_remaining` 加總所有 `scope='api'`（`crates/thala-store/src/facts.rs:2584`）→ `pi:<profile>` 命名空間；GitHub 額度另用時間窗表 | D-14、§7.5、§10.6 | 採用；GitHub 表沿用 B 的 `forge_api_windows` |
| GA-02 | A §0.5-5、§10.2（一） | 先寫 `merge_intents` 再 CAS，崩潰後依意圖重查 | D-15、§10.1、F-MQ10 | 採用；planned commit＝ship ref commit（B 的 Merge 不另 `commit-tree`） |
| GA-03 | A §0.5-2、§5.3（一） | manifest 加 `monitor_wire` | D-16、§4.6、§9.3、F-REL20 | 採用 |
| GA-04 | A §5.8、§0.5-1（一、二） | 不 migrate 的 `open_checked`＋編譯期 `SchemaRangeRecord`；列出 cli.rs 開檔點 | D-17、§9.7 | 採用；B 的 `open_existing`／`open_for_core` 改名併入 |
| GA-05 | A §0.5-8、§5.6（一） | 新安裝預設 intake 關閉，第 16 步開放 | D-18、§5.7、§11.1 | 採用；以 dispatch gate 表的 `IntakeClosed` 承載 |
| GA-06 | A §4.0、§4.10（一、二） | 新型別與散文名稱先宣告 | §4.0、§4.12 | 採用 |
| GA-07 | A §11.2（一） | 十七步每步標 X9 節點；`installer_next` 只在 1～9 全部通過時回 `RemoveLegacy` | §11.1、F-C9-18 | 採用（B 表已有節點欄，補保證與 property fixture） |
| GA-08 | A §12.4（一） | 出關→測試總表 | §12.3 | 併入 B 的 §12.3 |
| GA-09 | A §1.3（二） | 出關表的 pi 資源欄 | §1.3 | 併入 B 的「O-01 未到位時」欄 |
| GA-10 | A §1.5（二） | pi 資源未到位時的出關報告寫法 | §1.5 | 採用（加欄） |
| GA-11 | A §5.1（二） | SQLite 寫入者矩陣 | §9.9 | 採用，依合成稿的表改寫 |
| GA-12 | A §0.2（二） | 阻擋項逐項落點 | §0.2 新表 | 採用 |
| GA-13 | A F-X9-1、F-C9-9（二） | adapter 呼叫順序斷言；正式 build 無 legacy adapter | F-C9-1、F-C9-12 | 併入既有 fixture |
| GA-14 | A F-C8B2（二） | `c8_b_container_proc_readable_for_inspect` | F-C8B3 | 採用（改編號） |
| GA-15 | A §13.2（二） | 需授權的 M1～M3 既有檔變更 | §13.6 | 與 GC-21 合併 |
| GA-16 | A §13.1-2（三） | 契約不足即停工回報 | §13.1 | 採用 |
| GA-17 | A §13.1-3（三） | `cli_m4/*`、`monitor/m4/*` 預切，`cli.rs`、`server.rs` 只加分派行 | §13.1、WP0b | 採用（取代 C 的 `cli_runtime.rs` 等命名） |
| GA-18 | A §13.3 WP12（三） | fake legacy 以檔案為 intake | §11.1、WP12 | 採用 |
| GA-19 | A §13.5、§14.1（三） | 前置裁決表、「不回覆時」欄 | §13.7、§14.1 | B 已有，補新問題 |
| GA-20 | A §13.3 SP2（三） | setsid 逃逸以環境標記找回 | §8.1 | **不採用為機制**：SP2 §3(b) 實測需 SYS_PTRACE 且漏 `env -i`；只記為已否決的備援 |
| GA-21 | A §14.1（三） | O-21 預算單位、O-24 bare／non-bare、O-25 monitor 協定 | §14.1 O-23、O-24、O-25 | 採用；A 的 O-21 改號 O-23（B 已用 O-21） |
| GC-01 | C §1.0（一、二、三） | 操作者旅程 | §1.6 | 採用 |
| GC-02 | C §3.6（一、二、三） | `thala-ctl` 單一入口、子命令表、退出碼、首行結論、`down` 拒絕 | D-19、§3.5 | 採用，併入 B 的腳本命令 |
| GC-03 | C §3.7（一、二、三） | runbook J1～J12 | §3.7 | 採用，改用合成稿命令名 |
| GC-04 | C §3.8（一、二、三） | 故障排除矩陣 | §3.8 | 採用，狀態名對齊 §4 |
| GC-05 | C §3.9（一、二） | 可觀察性（status 欄、health 退出碼、init 健康檔） | §3.9、§5.3 | 採用 |
| GC-06 | C §0.5-2、§9.4（一） | drain 為持久化閘門、原因與重開條件 | §5.7 | 採用；表結構沿用 B 的 `dispatch_gates` |
| GC-07 | C §5.2（一、二） | 新表 DDL 草案 | §9.7 | 採用，表集合依合成稿 |
| GC-08 | C §5.1（一） | `schema_compat` 表 | D-17、§9.7 | 採用 |
| GC-09 | C §5.5（一） | 備份與回退的 SQL 面 | §9.5 | 採用 |
| GC-10 | C §0.5-6、§6.4（一） | skills generation 目錄＋原子 `current`＋紀錄 generation | §6.5 | B 已同設計；補保留 3 代。C 稿的 `rsync -aL` 經 astra r1 #2 改為只對 entry 解一層參照（D-34） |
| GC-11 | C §6.2（一、二） | 憑證來源同步含刪除傳遞 | §6.2、§8.4 | B 已有輪詢與刪除；補 sha256 比對；C 的 `credential_events` 表不採用（只有診斷用途，事件寫 daemon log） |
| GC-12 | C §6.3（一、二） | 0 付費證明三層 | §6.3、F-SNAP10 | 採用 |
| GC-13 | C §11.4（一） | lock 記 pid＋start time＋nonce，持有者已死需 `--recover` | D-21、§11.1 | 採用；與 flock 並用 |
| GC-14 | C §11.8（一） | doctor 的 worktree／branch／ref 報告 | §11.2 | 採用 |
| GC-15 | C §13.4（一、三） | WP0 預留掛點 | §13.5 | 採用 |
| GC-16 | C §14.5（一、三） | 需 owner 提供的資源清單 | §14.7 | 採用 |
| GC-17 | C §4.11（一、二） | 新 pub 型別定稿（字母排序） | §4.13 | 採用 |
| GC-18 | C F-C9-14／16／18／19（二） | 注入式 C9 fixture | F-C9-13～F-C9-16 | 採用 |
| GC-19 | C F-C8-D11／D15／D16／D17（二） | promote TOCTOU、crashloop 回退、回退拒讀新 schema、promotion 崩潰續做 | F-REL17～F-REL19；D17 併入 F-REL7 | 採用 |
| GC-20 | C §13 開頭（三） | 一包一 owner 一 worktree；Codex 不能寫 `.git` 時由回收腳本提交 | §13.0 | 採用 |
| GC-21 | C §13.2（三） | 22 列需授權的既有檔變更 | §13.6 | 與 GA-15 合併；C 的第 2、3 列因 D-14 改走 store 而刪除 |
| GC-22 | C §13.1（三） | WP0 一次寫定、之後不改結構 | §13.1 | 採用；WP0 拆兩包（D-24） |

**B 稿主幹保留**（評審列為 graft，合成稿原樣保留或強化）：GB-01 §1.1 故障清單骨架（加欄）；GB-02 D-7 Settle＝min；GB-03 D-8 容器模式拒絕降級；GB-04 D-9 兩段水位與 ENOSPC fixture；GB-05 D-10 installer journal、無 cortex adapter、只有 abort 解除 fence；GB-06 D-11 SIGHUP；GB-07 D-5、D-6 schema 範圍與內建 release；GB-08 §5.3 健康判定、§5.7 drain gate；GB-09 §8.1 逐 attempt UID 租約；GB-10 §12.0、§12.3；GB-11 §13.2 spike 清單（更新為 SP3）；GB-12 §9.1、§6.1 故障表、F-VOL、F-DR、F-C8C4、F-C9-7／8／11、反例欄、§14.5、§15；GB-13 §13.4 擁有權表、掛點清單、O-19、O-22、故障 fixture 先行。

### 0.7 blocker → 處置（三位評審 × 三稿，共 46 條）

| # | 評審／稿 | blocker（摘要） | 處置 | 落點 |
|---|---|---|---|---|
| J1-A1 | 一／A | 只有 persona UID＋一個 candidate-test UID，逃逸收容押在 SP2 cgroup，X2 無確定機制 | 採 B 的逐 attempt UID 租約；SP2 已實測可行；cgroup 不列 MVP | D-1、§8.1 |
| J1-A2 | 一／A | 第 12 步引用 `init-volumes.sh`、`run.sh`、`exec.sh`，需與 host 腳本清單對齊 | 改為 `thala-ctl` 子命令；§11.1 第 12～16 步只引用 §3.5 表內存在的子命令，表中以「C9 引用」欄標記 | §3.5、§11.1 |
| J1-A3 | 一／A | 無 ENOSPC fixture | 保留 B 的限額 tmpfs fixture | F-DOC3、F-DOC4、F-REL9 |
| J1-A4 | 一／A | Settle 未處理 `Overspend`（`crates/thala-domain/src/budget.rs:231`） | D-7＋D-13：job 單位照 M3；千 token 取 min(實際, 預留)、overrun 另記 | §7.5、F-B1 |
| J1-A5 | 一／A | thala-init grace（A 25 秒、C 45 秒、B 50 秒）不一致 | 統一：thala-init 等 daemon 50 秒、`thala-ctl down` 用 `docker stop -t 60`；SIGTERM 只做 daemon 優雅關閉、不等 job，等 job 由 drain 完成 | §5.1、§5.7 |
| J1-A6 | 一／A | 憑證移除後的刪除傳遞未寫 | B 的 30 秒輪詢＋C 的刪除傳遞與事件 | §6.2、§8.4、F-SNAP1、F-CRED7 |
| J1-B1 | 一／B | sticky objects 依賴 git 行為，alternates 備案需硬性規則 | D-2 改寫為硬性切換規則；§8.5 寫明 alternates 方案與切換條件；SP3 列此項。**對抗審查後**：sticky 方案廢止，D-2 直接採 alternates 方向（逐 attempt object 目錄）並加 Core 的 `index-pack --strict` 匯入（§0.9 coverage-1、failure-1） | D-2、§8.5、§13.2 |
| J1-B2 | 一／B | daemon 持 gh token：擁有權表與寫入者分工需說明 | §9.9 寫入者矩陣（Core 寫 refresh 請求；daemon 寫服務結果、snapshot、ETag、視窗）；Z34；擁有權表加 `github.rs`、`thala-fake-gh` | §9.9、§13.4 |
| J1-B3 | 一／B | 第 8 步寫成必經路徑，與計畫條件式不同 | 改回條件式（L2377～L2379）並明列 `StopIfAnyFailed` 語意 | §11.1 |
| J1-B4 | 一／B | 第 9 步「2 個 scheduler 週期」未定義 | 觀察窗＝max(2 × adapter 宣告的 restart 週期, 30 秒)；fixture 週期 1 秒；編排者暫定 T-27 | §11.1、F-C9-19 |
| J1-B5 | 一／B | `quota_readable` 的處置未明寫 | §7.3 明寫出貨表維持 false（`crates/thala-daemon/src/agents/mod.rs:419`），來源改真實 job 事件 | §7.3、§0.2 C6 |
| J1-B6 | 一／B | `FixtureLegacy` 以 `pub(crate)` 規避白名單，需確認 lint 是否掃 | 已查：lint 正規式 `\bpub\s+(?:struct\|enum\|trait)`（`crates/thala-domain/tests/naming_lint.rs:61`～`:62`）不匹配 `pub(crate)`；維持 `pub(crate)`，若日後改 pub 須改用白名單後綴 | §11.1 |
| J1-C1 | 一／C | 篇幅長、型別重複 | 以 B 的 §4 為唯一型別章；C 的 `runtime.rs`、`installer.rs` 新模組不採用，只移植必要欄位與變體 | §4、§4.13 |
| J1-C2 | 一／C | 第 8 步 PreserveOnFailure 語意混淆 | 同 J1-B3；C 的「路徑集合不變」改為 F-C9-13 的測試斷言（legacy digest 不變） | §11.1、F-C9-13 |
| J1-C3 | 一／C | 逐 attempt UID 池大小與 CI 只建 23001～23003（`.github/workflows/tests.yml`）未說清 | §3.4 寫明池範圍與大小；CI root 步驟改建每池 2 個 UID 與群組；image 烘入全部池使用者 | §3.4、§12.4 |
| J1-C4 | 一／C | 第 12 步的 `thala-ctl up --fresh` 需存在 | §3.5 子命令表含 `up [--fresh] [--intake-closed]` | §3.5 |
| J1-C5 | 一／C | 無 ENOSPC fixture | 同 J1-A3 | — |
| J1-C6 | 一／C | GitHub 在 daemon 的 port 歸屬需與擁有權對齊 | 同 J1-B2 | — |
| J1-C7 | 一／C | Settle 未處理 `Overspend` | 同 J1-A4 | — |
| J2-A1 | 二／A | F-C9-6 只在兩點 kill | 採 B 的 F-C9-7（每步之間 kill），加 `--recover` | F-C9-7 |
| J2-A2 | 二／A | 無集中故障清單；缺 release 檔被換、promotion 中途崩潰 fixture | 採 B 的 FM 表並擴充；F-REL7、F-REL8、F-REL17 | §1.1、§9.8 |
| J2-A3 | 二／A | 命名混用；X7 反例不足 | 全稿統一「F-編號＋測試函式名」；X7 的訂閱全不可用與預算不足 fixture 皆有反例欄 | §12.2、F-PI2、F-PI3、F-B2 |
| J2-A4 | 二／A | 操作面薄 | 移植 C 的 §3.5～§3.9 | §3.5～§3.9 |
| J2-B1 | 二／B | F-C8B2 名稱是 `c8_a_…`，X1 的 C8-A 只指向 F-C8B2 | 重新編號：C8-A＝F-C8A1；原 F-C8B3 改 F-C8B2；新增 F-C8B3；§12、§15 同步 | §5.8、§12.2、§12.3 |
| J2-B2 | 二／B | F-INIT3「job 存活（非容器）」模糊 | 改寫：非容器環境驗 SIGTERM 路徑不殺 job；容器內 `docker stop` 後 job 必死（SP1 §4.1），屬 C8-C | §5.8 |
| J2-B3 | 二／B | FM 表只有單一 fixture、無變異點；FM-13、FM-22 缺平台與 WP | FM 表加「平台」「WP」「改回即紅的變異點」三欄並補齊 | §1.1 |
| J2-B4 | 二／B | §12.3 的 X9 漏鎖、OutsideRoot、abort | X9 列列出 F-C9-1～F-C9-19 | §12.3 |
| J2-B5 | 二／B | 缺操作者回復步驟與狀態名詞對照 | 同 J2-A4 | — |
| J2-C1 | 二／C | F-C8-B11 以測試 image 變體判 FAIL 是循環論證 | 不移植；F-INIT4 對正式 image 斷言 ppid 與 ENTRYPOINT 順序 | F-INIT4 |
| J2-C2 | 二／C | 無集中 FM 表 | 採 B 的 FM 表 | §1.1 |
| J2-C3 | 二／C | F-C8-C10 反例不成對、缺容器內 setsid UID 掃描 | 採 B 的 F-C8C1（反例：舊 job 被當存活、未確認就新 attempt）與 F-C8C4 | §5.8 |
| J2-C4 | 二／C | §4 過長、WP 表在稿尾 | 同 J1-C1；WP 表與掛點同章 | §4、§13 |
| J2-C5 | 二／C | F-C9 編號自 10 起 | 合成稿 F-C9-1～F-C9-19 連號，§12.3 已核對 | §11.1、§12.3 |
| J3-A1 | 三／A | Codex 不能寫 `.git`，無交付機制 | §13.0：`scripts/wt.sh`、`scripts/codex-launch.sh`、`scripts/codex-harvest.sh`（回收時提交）、`scripts/gates.sh`（repo 內皆存在） | §13.0 |
| J3-A2 | 三／A | 缺操作面 | 同 J2-A4 | — |
| J3-A3 | 三／A | 容器測試全壓本機 docker，無回報與重跑流程、無 runner 假設 | §12.0 加「容器測試失敗的回報與重跑」；O-22 runner 假設與退路 | §12.0、O-22 |
| J3-A4 | 三／A | 輪換 token 無偵測訊號 | D-22 `CredentialRefreshedInAttempt`、F-CRED8 | §8.4 |
| J3-B1 | 三／B | O-16：可連 dockerd TCP 且 owner 不處理時全部 X 無法驗證，無檢查腳本與降級路徑 | D-12 補 `thala-ctl preflight` 與 `docker_api_reachable_ack`；O-16「不回覆時」改寫 | §3.5、§3.6、O-16 |
| J3-B2 | 三／B | WP12 的 fixture 若用 socket 須由編排者跑 | 檔案型 intake（A） | §11.1、WP12 |
| J3-B3 | 三／B | 無 Codex `.git` 交付機制 | 同 J3-A1 | — |
| J3-B4 | 三／B | WP0 過重、`cli.rs` 未拆 | D-24 拆 WP0a／WP0b；`cli_m4/*` 預切 | §13.3 |
| J3-C1 | 三／C | WP0 是串行瓶頸 | D-24；WP0a、WP0b 各設完成上限（編排者暫定 1 與 2 個工作日） | §13.3 |
| J3-C2 | 三／C | WP4 是最大單包 | D-24 拆 WP4a／WP4b | §13.3 |
| J3-C3 | 三／C | O-19 預設自動關派工閘門 | **部分採納**：保留 critical 自動暫停 launch（FM-18：不暫停會形成 ENOSPC 失敗風暴），但門檻 10 GiB、不殺 job、空間恢復自動重開、可設 `disk.critical_pauses_launch=false`；O-19「不回覆時」寫明此行為 | D-9、§11.2、O-19 |
| J3-C4 | 三／C | `exec-root` 白名單與 UID 23003 寫死，需與 SP1 一致 | SP1 §4.3 已定六項 capability；`thala-ctl exec` 用 image 內使用者名 `thala-core`（預設 23003，與 CI 相同）；`exec-root` 白名單＝`admin init-layout --repair`、`volume adopt`；WP4b 驗收前不凍結 | §3.4、§3.5 |
| J3-C5 | 三／C | WP12 socket | 同 J3-B2 | — |

### 0.8 合成時查到、評審未列的修正（repo 原文為準）

| # | 發現 | 證據 | 處置 |
|---|---|---|---|
| N-1 | B 稿 T-23「claim budget Units＝token」與現有程式不符：推導估計每 job `Units(1)`，Core 以此 Reserve claim budget | `crates/thala-domain/src/next_step.rs:733`；`crates/thala-daemon/src/core_loop.rs:1296` | D-13：claim budget 維持 job 單位；只有 pi 的 API budget 以千 token 計 |
| N-2 | pi 在 `allowed_agent_models` 時會進入首選 eligible，JEV 判斷或 `eligible[0]` 可能先選 pi | `crates/thala-domain/src/next_step.rs:4059`～`:4132` | D-23，需編排者授權（§13.6 第 1 列）；F-PI4 加判斷選 pi 的反例 |
| N-3 | SP1／SP2 報告已完成，三稿仍當作待做 | `sp1-report.md`、`sp2-report.md` | §0.5 採用；§13.2 改為 SP3 只做未涵蓋項 |
| N-4 | B 稿 §5.2「DB 不存在 → 由 Core 首次啟動建立」與 SP1 實測不符 | SP1 §3 | §5.2 改為 daemon 以 Core UID 執行 `thala-core --init`；F-VOL3 |
| N-5 | 空 `.git/worktrees` 消失會讓 daemon 靜默退成 Observe | SP1 §3 | §8.2：每次啟動建立缺少的目錄；擁有者不符才拒絕；F-ISO1 改寫 |
| N-6 | A 稿主張 Rebase 不支援；現行 FormShipCandidate 對 Squash 與 Rebase 一律單一 parent | `crates/thala-git/src/operation.rs:812`～`:813` | 依程式保留 B 的作法（Rebase 與 Squash 同拓樸），A 的 F-MRG10 不移植 |
| N-7 | 計畫 §17C.4 寫 `/claim` 為「per-job UID ownership」，支持 D-1 | L1781、L1858 | D-1 引用；O-07 理由補強 |
| N-8 | B 稿的 `InstallerFence` gate 會擋 launch；L2417 只要求擋 intake | L2417 | 改名 `IntakeClosed`，只擋 submit（`launch_allowed` 忽略之）；D-18 |
| N-9 | `RuntimeStatusView`、`ClaimStatusView` 皆為 `deny_unknown_fields`，新欄位會讓舊 client 解碼失敗 | `crates/thala-domain/src/projection.rs:364`～`:366`、`:415`～`:417` | `MONITOR_WIRE` 升 2（O-25），同 image 的 CLI 一併升級 |

### 0.9 對抗審查處置表（合成稿 v0.2 → 本定稿草案；19 條逐條查證）

查證方式：每條先讀合成稿對應段落，再讀計畫原文與 `feature/m3-core` `121b49b` 的程式（行號皆以 grep 確認）。判定只有三種：**採納並修正**（依建議或建議中的一個選項改寫）、**部分採納**（採用其中一部分，未採部分附理由）、**不採納**（附理由與證據）。

| id | 嚴重度 | 判定 | 查證要點 | 處置位置（或不採納部分的理由） |
|---|---|---|---|---|
| coverage-1 | high | 採納並修正 | §3.4 池只有 8 個 builder UID、§8.1 釋放條件 (1)～(4) 不含 objects；sticky 只擋非擁有者，同 UID 的後續 attempt 可 unlink／rename 前一 attempt 的 loose object；原 F-ISO4 只測兩個同時存在的不同 UID | 採建議 (b)：D-2 改為逐 attempt object 目錄＋Core 嚴格匯入，共用 store 只有 Core 能寫（§0.4 D-2、§8.5）；釋放條件加 (5)(6)（§8.1、§4.5 `UidLeaseFacts`）；新增 F-ISO12（同 UID 連續租約）、F-ISO15（殘留檔）；FM-19、FM-21 的變異點與新 FM-30 指向 F-ISO12（§1.1）；§2.3 改為附條件敘述 |
| coverage-2 | high | 採納並修正 | §12.4 以 `THALA_FAKE_HARNESSES=1` 建 image；§9.3 的 `5..=6` 只存在於 test-support；`open_path` 限 `cfg(test-support)`；多個 fixture 寫「正式 image」卻無 flavor 定義 | D-28：三種 flavor（§3.2「image flavor」表、§12.0、§12.4）；X1 C8-A／B／C／D、X3、F-INIT4、F-IMG* 限 release flavor；F-REL4／F-REL9／F-REL19／F-REL23 標 ci-test；新增 F-IMG9（release flavor 無 test-support 標記、`thala-installer --list-adapters` 無 fixture）與 F-REL27（release daemon 拒收 test-support release）；`ReleaseManifestRecord.build_flavor`（§4.6） |
| coverage-3 | medium | 採納並修正 | 已確認 `cleanup_closed_claim_refs`（`crates/thala-daemon/src/worktree.rs:1987`）對 `closure_kind IS NOT NULL` 的 claim 刪 `refs/thala/ship/<claim>/*`（`:2040`，經 `delete_ref_if_present` `:2055` 帶舊值 `update-ref -d`），由 daemon 的 `worktree_reconcile`（`:1290`；呼叫點 `crates/thala-daemon/src/bin/thala-daemon.rs:270`、`:416`）每輪執行；合成稿 §10.4 未提 | §10.4 改寫為擴充既有函式、單一刪除者（daemon）；§9.9 寫入者表 `ship_refs.recycled_seq` 改由 daemon 寫；F-MQ8 加「每個被刪 ref 對應一列 `recycled_seq`」與「只刪不記帳即紅」；新增 F-MQ11（結案前已有 `merge_intents`，回收不影響 `find_by_expected_result` 重查）；§13.6 第 25 列、§13.4 擁有權 |
| coverage-4 | medium | 採納並修正 | 已確認 migration 整批在單一 `with_immediate_retry` 交易內（`crates/thala-store/src/migrate.rs:50`～`:51`），注入「中途失敗」整筆 rollback，DB 本來就仍是 v5，移除還原步驟 F-REL4 仍綠 | 新增 F-REL23（0006 已提交、新 Core 不健康 → 還原備份：檔案 sha256 等於備份、`user_version`=5、備份後寫入消失、前一 release 啟動、generation 不增）；FM-06 的變異點與代表 fixture 改指 F-REL23，F-REL4 保留為「migration 自身失敗」 |
| coverage-5 | medium | 採納並修正 | 計畫 §17.2 L1545「已知 <10% → 跳下一個訂閱，喚醒條件 weekly reset 時間」；合成稿 §7.3 以 `min(resets_at, observed+TTL)` 過期，與 L1545 矛盾；§0.2 D5 敘述與 §7.3 不一致 | §7.3 合併規則改寫（<10% 保持到 reset；≥10% 才套 TTL；無 reset 時間的 <10% 以 TTL 保守過期）；§4.3 `merge_quota_windows` 說明；§0.2 D5；F-Q2 限 ≥10% 與越過 reset；新增 F-Q7（<10% 逾 TTL 未到 reset 仍 `SkipToNext`） |
| coverage-6 | low | 採納並修正 | 計畫 L1756「轉發 SIGTERM 進入 drain」；合成稿 §5.1 的 SIGTERM 不進 drain，§0.2 A2 卻標「承接」，§14.1 無對應問題 | §0.2 A2 改「修正（Z27）」；§0.3 Z27；新增 O-27（§14.1）；§16 第 22 項明寫「未 drain 的 docker stop 會終止 job」為已列出的計畫偏離；§5.1 引用 O-27 |
| failure-1 | high | 採納並修正 | 與 coverage-1 同根；另查 git 對已存在物件只 freshen 不驗內容（外部事實，未在 repo 查證），合成稿 §10.1 第 2 步只比 `tree(C)` 的 id | 同 coverage-1 的 D-2 改寫：共用 store 對 job 唯讀，job 物件只經 Core 的 `index-pack --strict`（由內容重算名稱、fsck、連通性）進入共用 store（§8.5）；新增 F-ISO13（預植同名毀損物件、懸空引用 → 匯入拒絕）；§2.3 改為「附條件」 |
| failure-2 | high | 採納並修正 | 合成稿 §9.7 `uid_leases.job_id`、`attempt` 為 NOT NULL 且外鍵指 `jobs`；install 由 `release_requests` 驅動、沒有 job | 採建議的「與 job 無關的專用身分」：固定 release-probe UID 23012（不屬任何池、不綁 job，因此 `uid_leases` DDL 不變）；空環境、rlimit、10 秒逾時；探測前後以 §8.1 回收迴圈掃該 UID；daemon 啟動時把該 UID 的殘留程序視為前次崩潰的殘留一律回收（§2.1、§2.2、§3.1、§3.4、§9.2、§9.4）；新增 F-REL24；F-REL22 期望改寫 |
| failure-3 | high | 採納並修正 | 合成稿 §5.2 第 5 步：`--init` 建 schema 後 daemon 才補 `release_records`、`image_builtin_releases`，§5.6 再寫 `volume_identity`，三者不同交易 | D-25：`--init` 同一交易寫 schema、`schema_compat`、`IntakeClosed`、`volume_identity`（§5.2、§9.7 `open_for_migration`）；補記冪等並定義續做規則（§5.6 決策表、§9.6 第 2 項防呆）；新增 F-VOL4（四個崩潰點重啟後 intake 仍關閉並收斂）；`VolumeSetRecord`、`VolumeSetStateKind`、`VolumeSetVerdict`（§4.6） |
| failure-4 | medium | 採納並修正 | 合成稿 §5.6「四份 key 相同、/state 無 DB → 續做首次初始化」沒有區分「初始化中」與「已完成後 DB 遺失」 | `volume-set.json` 加 `state`；`complete` 且 DB 不存在 → 拒絕啟動並提示以 `/state/backups` 還原，不建 DB、不動 `/claim`（§5.6）；新增 F-VOL5 |
| failure-5 | medium | 採納並修正 | m3 §6.9.3 L2597（B-2）：root 模式下 DB owner ≠ `core_uid` 即拒絕啟動；`ensure_db_sidecar_ownership` 只處理 `-wal`／`-shm`／`-journal`（`crates/thala-daemon/src/bin/thala-daemon.rs:956`） | D-26：還原改由 Core UID 執行 `thala-core --restore-from`（§9.5）；`thala volume restore-backup` 同樣以 Core UID（§3.5、§9.6）；F-REL4、F-REL7、F-REL23 加「`state.db` owner＝core、0600、Core 可寫入」 |
| failure-6 | medium | 採納並修正 | Core 在 Core 行程內執行 GitOperation（`crates/thala-daemon/src/core_loop.rs:5019`、`:5043` 的 `git.execute`）；合成稿的 `ReleaseSwitch` 只擋 launch 與 CLI 寫入 | D-27：`ReleaseSwitch` 期間暫停外部效果（§4.6 `git_effects_allowed`、§5.7 gate 表、§9.4 第 3 步）；`restore-backup` 比較 `sequence`（`crates/thala-store/migrations/0001_init.sql:1`）與 `claims` 列數、需 `--accept-loss`（§3.5、§9.6）；新增 F-REL25、F-CTL3 |
| failure-7 | medium | 部分採納 | 已確認降權路徑 `setgroups(0, NULL)`（`crates/thala-daemon/src/platform/unix.rs:70`）清空輔助群組；M3 CI 以主群組 23004 讓 job 寫 `objects/`（`.github/workflows/tests.yml:94`～`:96`、m3 §6.9.4 L2618） | **採納**：gid 規則（池 UID 主群組＝同號私有群組、無輔助群組；candidate-test 不含 core 或任何共用群組，§3.4）、共用 store 的 mode 目標（0444／0755，§8.5）、以 `/proc/self/status` 的 Groups 欄斷言（新增 F-ISO14）。**不採納**「修改 `unix.rs:70` 的 setgroups」：D-2 改為 Core 唯一寫者後 job 不需任何共用群組，清空輔助群組正是想要的行為，改它只會擴大權限面 |
| failure-8 | medium | 採納並修正 | 合成稿 §7.5「新列成為現役、`api_budget_remaining` 只計現役列並只扣該列 overrun」；升版後舊列的已用量與 overrun 消失 | D-14 改寫：現役 limit＝profile 總上限；剩餘＝現役 limit − 該 profile 全部版本的（未結預留＋已結算＋overrun）；dispatch 交易內重算（§7.2、§7.5、§4.4 `api_profile_remaining`）；F-B5 加「v1 超支後升版」、F-B8 數值改寫；O-28 讓 owner 確認「總量」語意 |
| failure-9 | medium | 採納並修正 | 合成稿 §11.2 自承容器內 `statvfs` 看不到 C:；`critical_bytes` 預設 10 GiB 低於 owner 既有的 100G handoff 規則；ENOSPC fixture 只用 tmpfs | (1) host 端 `thala-ctl disk-guard`：每次 `up`／`build`／`upgrade-image`／`sync-*`／`doctor` 前自動執行，也可由 owner 排程，低於門檻（預設 100 GiB）開 `HostDiskLow` gate（§3.5、§5.7、§11.2；O-29）；(2) 儲存故障閂：EIO／EROFS／ENOSPC 一律停 launch、收取指數退避（§11.2、§4.11 `StorageFaultRecord`）；新增 F-DOC8（EROFS 必做；EIO 以 device-mapper 注入，runner 不支援時依 O-22 改本機）、F-DOC9；(3) 容器內 `critical_bytes` 保留 10 GiB 並明寫只涵蓋容器可見的 ext4；(4) §16 第 10 項改寫 |
| failure-10 | medium | 採納並修正 | 與 coverage-2 同根；F-IMG4 在 fake image 上比對版本表近乎恆真 | D-28；F-IMG2、F-IMG4 平台改「容器 prod」；§12.3 列「prod 重跑清單」，出關專屬 fixture F-X0a 要求記錄 image id 與 label，缺則 X1 C8-A／B／C／D、X3 為「實作完成、缺實證」（§1.3 判定規則） |
| failure-11 | low | 採納並修正 | 合成稿 §3.5 `up --fresh`：任一同名 volume 或容器已存在即 `REFUSED`；C9 第 12～16 步沒有 `seed-repo`，第 15 步 smoke 的 repo 來源未定義 | D-29：第 12 步子狀態（`InstallProgressRecord`，§4.9）、`up --resume-fresh --installer-run <id>`、`seed-repo --if-same`、`volume-key`（§3.5）；第 12b 步明列放入 fixture repo（§11.1）；第 11 步完成後的續做規則；新增 F-C9-20、F-CTL4 |
| failure-12 | low | 採納並修正 | 合成稿 §9.4 第 1 步只以 `O_NOFOLLOW` 開來源（只防最後一段）；`/claim` 下的 worktree 與 job HOME 由租約 UID 控制 | 以 `openat2`（`RESOLVE_BENEATH｜RESOLVE_NO_SYMLINKS｜RESOLVE_NO_MAGICLINKS｜RESOLVE_NO_XDEV`）相對 `/claim` 開啟，`fstat` 要求一般檔且 `st_nlink == 1`；不可用時逐層 `O_NOFOLLOW｜O_DIRECTORY`（§9.4 第 1 步）；新增 F-REL26 |
| failure-13 | low | 部分採納 | 合成稿 §5.2 第 2 步只在啟動時檢查 2375／2376 與固定 socket 路徑 | **採納**：週期檢查（隨 doctor 每 300 秒）、探測擴及預設路由閘道、`host.docker.internal`（可解析時）與 `/var/run/docker.sock`、`/run/docker.sock`；可連即開 `DockerApiReachable` gate 並使 `thala health` 退出 1（§5.2、§5.7、§11.2）；新增 F-IMG10。**不採納**「掃描其他埠」：任意埠掃描無法窮舉、會在容器網路上產生大量連線，改在 §16 第 23 項明寫「只探測 2375／2376 與已知 socket 路徑；dockerd 在其他埠監聽不在防護範圍，屬 owner 的 host 設定責任」 |

**統計**：19 條中採納並修正 17 條、部分採納 2 條（failure-7、failure-13）、不採納 0 條。新增 fixture 20 個（§12.2）；新增 owner 問題 O-27～O-29（§14.1）；新增技術選型 T-32～T-37（§14.2）；新增需授權的既有檔變更第 25～28 列（§13.6）。

### 0.10 astra 第 1 輪處置表（定稿草案 v0.3 → 修訂稿 r2；16 條逐條查證）

來源：astra（gpt-6-astra）第 1 輪對抗審查 16 條（`astra-r1-findings.json`，同目錄）。每條先由懷疑者以 repo 原文與 `feature/m3-core` `121b49b` 的程式查證（16 條皆 confirmed；#5、#9、#12 的嚴重度由 high 調為 medium），修訂時再以 grep 自行核對下表引用的行號。判定只有三種：**採納並修正**、**部分採納**（附未採部分的理由）、**不採納**（附理由與證據）。

| # | 嚴重度（astra → 查證後） | 標題 | 查證結論（要點與證據） | 判定 | 處置位置 |
|---|---|---|---|---|---|
| 1 | high → high | attempt 物件匯入晚於既有驗證，正常 builder commit 會被拒收 | 成立且比 astra 所述更早失敗：`builder_candidate_at_harvest`（`crates/thala-daemon/src/harvest.rs:355`）在 `:449` 先以 `head_commit`（`rev-parse --verify --quiet HEAD^{commit}`，`crates/thala-git/src/worktree.rs:126`）、`:464`～`:465` 再以 `commit_is_ancestor`（`merge-base --is-ancestor`，`crates/thala-git/src/refs.rs:185`）查共用 repo，都早於 `:482` 的 `ensure_builder_branch_ref`（v0.3 寫的 `:561` 是函式定義）；wrapper 在 `crates/thala-daemon/src/wrapper.rs:1404`～`:1411` 先量測；thala-git 每個呼叫都移除 `GIT_OBJECT_DIRECTORY`／`GIT_ALTERNATE_OBJECT_DIRECTORIES`（`crates/thala-git/src/git_env.rs:14`～`:15`、`:70`）。新 commit 只在 attempt 目錄時 wrapper 量得 `head_commit=None`，harvest 在 `:398` 即走 `Failed(BranchMutation)` | 採納並修正 | 匯入移到 `:449` 之前，`:449`～`:482` 的既有驗證不改；wrapper 量測以 `LaunchRecord.env` 內 daemon 寫入的 object context 執行，量測前跑同一 lstat 驗證、每個 git 呼叫有逾時（D-2、§8.5）；§13.5 掛點；§13.6 第 27 列依編排者裁決擴充改寫；新增 F-ISO19（完整 builder→wrapper→harvest，不得直接呼叫匯入函式）；FM-30 變異點 |
| 2 | high → high | 全面解參照 skills symlink 繞過 M3 已裁決的目錄邊界 | 成立：`rsync -aL` 解參照整棵樹，內部越界連結被換成普通檔，Core 掃描器再也看不到 symlink；違反 m3 §9.2 L2975（只有 entry 本身可指向 root 外，內部越界判 `TargetOutsideRoot`，`crates/thala-domain/src/skill.rs:85`、`:126`）與 F-S18（m3 L3013）；懸空 entry 另會讓 rsync 回 23 或靜默消失，違反 m3 §9.3「Invalid 項進清單、不靜默吞掉」 | 採納並修正 | D-34；§3.5 `sync-skills`、§6.5、O-13、GC-10；新增 F-SK7（越界 canary 的 bytes 不得出現在 generation、skill-cache、job 掛載；懸空 entry 為 Invalid）；FM-43 |
| 3 | high → high | 殘留程序回收與退出確認形成循環等待 | 成立：v0.3 §8.1 以「已收取＋已有退出列」為 SIGKILL 前提，又在退出確認加上 UID 歸零；現碼收取要 `confirmed_exit`（`crates/thala-daemon/src/harvest.rs:176`～`:186`），退出列只在 `Harvestable`／`ExitedWithoutTerminal`／`ConfirmedAbsent` 時寫入（`crates/thala-daemon/src/rediscover.rs:67`）；wrapper 在寫 terminal 前死亡而 setsid 子程序存活時三者互等，池逐次耗盡 | 採納並修正 | 分層（D-1、§8.1）：退出列不要求 UID 歸零；回收前提＝wrapper 已死（有退出列）；容器模式的收取等 UID 歸零（`uid_leases.processes_cleared_seq`）；釋放在收取與清理之後。收取閘門落在既有檔 `harvest.rs:176` 一帶，列 §13.6 第 29 列（**編排者已授權**）；新增 F-ISO18；改寫 F-C8C4；FM-36；**r3 補完**（astra r2 後）：r2 在檔頭、§13.3 WP0b／WP3、§13.5 (b)、§14.4 第 10 項、§16 第 28 項仍殘留「待授權」措辭，r3 一律改為「已授權」 |
| 4 | high → high | UID 釋放條件漏掉 attempt TMPDIR 與 candidate state | 成立：v0.3 釋放條件 (4)～(6) 不含 `/claim/tmp/<job>@<attempt>`（§8.3）與 `/claim/candidate-test/<job>@<attempt>/{home,tmp,state}`（§8.6），兩者皆租約 UID 0700；§11.3 的「收取後 1 小時」又是延後刪除，不是釋放前提 | 採納並修正 | 條件 (4) 擴為該 attempt 的全部可寫路徑，(6) 加 `/dev/mqueue` 與 SysV IPC（併 SP3 §1.5）；`UidLeaseFacts`（§4.5）；§11.3 容器模式於釋放前刪除；§2.3 前提 (c)；新增 F-ISO20（池大小 1、舊 TMPDIR 與 candidate state 留 canary）；FM-21 |
| 5 | high → medium | Docker API 探測成功後，既有 job 仍可持續連線 | 成立：§2.3 把它列為結構保證，但 D-12、§3.6、§5.7 的 `DockerApiReachable` gate 只停 launch，F-IMG10 只驗新 launch。降為 medium：觸發要 owner 在執行中改 host 設定（SP3 §2 實測本機目前不可達） | 採納並修正（降級安全契約，不加新機制） | §2.3 移到「偵測並停派工」；D-12；§3.6、§3.8 的處置文字（先 drain 或 `down --crash`）；§1.3 出關證據期間 gate 曾開啟 → X3 未完成；§16 第 23 項；改寫 F-IMG10（既有 job 在探測前後各連一次假端點，記為已知殘餘）；結構隔離另列 O-30，不納入本輪 |
| 6 | medium → medium | 首選排除 pi 後，空訂閱集合反而無法進入 API fallback | 成立：`crates/thala-domain/src/next_step.rs:4076`～`:4078` 在 eligible 為空時直接 `NoEligibleAgentModel` 並 `continue`；API lane（`:4334`～`:4369`）只在已選出訂閱且不可用、`next_available_model`（`:5860`）又無替代時才進入。授權只含 pi，或訂閱全被 `reassign_from`／`semantic_model`／獨立性剔除時，違反 L1555 | 採納並修正 | D-23、§7.2；§13.6 第 1 列依編排者裁決擴充改寫；新增 F-PI9（only-pi、獨立性剔除、`ApiFallback` 未允許、budget 不足、容量等待、`SemanticRepair`）；另規定 pi 不寫 Quota snapshot，免得經 `next_available_model` 繞過 API lane；**r3 補完**（astra r2 #3）：排除只作用於「從其他模型新選擇」，`SemanticRepair` 沿用同一 pi 時保留並套用 API lane 的進場條件（D-23、§7.2、§13.6 第 1 列擴充）；F-PI9 加 (h)～(l)、(f) 改寫；新增 FM-46 |
| 7 | high → high | migration 啟動時的 promotion 狀態不符合自己的 guard | 成立：§9.4 先 `CurrentSwitched`、再以 `--allow-migration` 啟動新 Core，此時持久化狀態已是 `Switched`；§9.7 卻要求 `BackedUp`，合法 migration 一律被拒 | 採納並修正 | D-33；§9.4 第 3.4、3.5 步與第 4 點重放規則、§9.7 guard；`ReleasePromotionRecord.backup_sha256`（§4.6）；新增 F-REL28（只接受 `Switched`）；F-REL7 改為從 `Requested` 跑完整 promote 路徑、禁止預置 `BackedUp` |
| 8 | high → high | 還原 state.db 會抹掉恢復所需的 RollingBack 紀錄 | 成立：`release_promotions` 在被備份的 `state.db` 內（§9.7 DDL）；快照取自 `ReleaseSwitch` gate 開啟後、`BackedUp` 之前，內含的 promotion 只會是 requested／waiting_drain；rename 後、`RolledBack` 寫入前崩潰，重啟會依快照重新 promote | 採納並修正（採懷疑者的較小修法） | D-26；§9.5 在 rename 前改寫 restore-tmp；§9.4 第 4 點不變式；§9.7 轉移規則與 §9.9 寫入者；`thala volume restore-backup` 共用同一函式；新增 F-REL29（rename 前、後各殺一次）；改寫 F-REL23、F-CTL3；FM-38。**未採** astra 的「DB 外獨立 restore journal」：多一個 DB 之外的狀態來源與 fsync 順序，改寫快照即可原子帶入終結狀態；**r3 補完**（astra r2 #2）：刪除現役 sidecar 之前排空連線，並以排他鎖與 journal 切換把 `RollingBack` 固化進主檔（§9.4 第 3.7 步與第 4 點、§9.5 第 (0)、(4) 步）；§13.6 第 32 列（monitor 維護旗標）；F-REL29 加 (d)(e)；新增 FM-47、T-43；**r4 補完**（astra r3 #1、#2）：r3 以「rename 後持鎖 5 秒」推定舊檔開檔者必然失敗，對已開檔、尚未取 SQLite 鎖的連線不成立，改以跨開檔入口的維護鎖（§9.5 第 (4) 步、§9.7、§13.6 第 33 列、F-REL34、F-REL35、FM-49、T-45）；`restore-backup` 共用還原函式時被套上自動回退的 `rolling_back` guard，改為自動回退與手動還原兩個入口（§9.5、§9.6、F-CTL3、F-REL33 (c)、F-REL29 (f)、FM-50、T-46） |
| 9 | high → medium | ReleaseSwitch 未封住 cancel 等寫入，回退會遺失已確認操作 | 成立：§5.7 的 `ReleaseSwitch` 列 CLI 欄只列 submit／decide，`Drain` 列明寫 cancel 照常；Ready 不算 active，零 active 的 claim 可在備份後被 cancel。降為 medium：只在健康期內回退的窗口發生，後果有界 | 採納並修正 | D-27；§5.7 gate 表 CLI 欄列全部業務寫入、同一 IMMEDIATE 交易檢查；§9.4 第 3.3 步；既有寫入入口屬既有檔變更，列 §13.6 第 30 列（**編排者已授權**）；改寫 F-REL14；新增 F-REL31（交錯與回退收斂）；FM-39；**r3 補完**（astra r2 #1）：第 30 列改為實際 CLI 寫入入口（補 `request_answer`、`insert_spec`、`insert_authorization_version`；`insert_decision`、`request_job_cancel` 改列為 Core 內部寫入、不擋）並加 cli.rs 的退出碼對應；修訂分支不受 `IntakeClosed` 影響；F-REL14 改為逐入口、有效輸入，F-REL31 加 `decide` 與兩種修訂 |
| 10 | medium → medium | 相容判定的第一個命中會丟掉必要 migration | 成立：§9.3 第 5、6 步早於第 7 步回 `DrainThenSwitch{migration: None}` | 採納並修正 | D-32；§9.3 改為「先排除、再合併」；`release_compat` 說明（§4.6）；新增 F-REL32；FM-45 |
| 11 | medium → medium | 歷史上看過 image 不代表本次只是同一 image 重啟 | 成立：`image_builtin_releases` 以 `image_build_id` 為主鍵、只記「曾見過」且禁止 UPDATE；A→B→A 落入「同 image 重啟」沿用 current＝B；`rollback-image` 未處理 `/releases/current` | 採納並修正 | D-31；§9.6、§9.7 新表 `image_adoptions`、§5.2 第 5 步補記；`rollback-image` 說明；新增 F-REL33；FM-44 |
| 12 | high → medium | release binary 被設成 0444，初始化與切換後都無法執行 | 成立：§9.2 寫「目錄與檔案 0555／0444」，`thala-core` 缺 x 位，Core UID 的 execve 會 EACCES；F-REL10 只驗目錄。降為 medium：措辭缺漏，第一次整合測試就會失敗 | 採納並修正 | §9.2、§3.3：`build-<id>` 目錄 0555、`thala-core` 0555、`manifest.json` 0444、`.staging-*` 0711；改寫 F-REL10（斷言檔案模式並實際 execve 已 rename 的 binary） |
| 13 | medium → medium | 預設 down 的零 active 檢查與 stop 之間仍可 launch | 成立：§3.5 的 `down` 只讀 `drain status`，§5.7 明定 Ready 不算 active，檢查與 stop 之間 daemon 仍可 launch 既有 Ready | 採納並修正 | D-19；§3.5 `down`；§5.7 新增 origin＝down 的 `Drain` gate 與其自動關閉規則；§3.8；O-27 的前提（§14.1）；新增 F-CTL5；改寫 F-CTL1；FM-40；**r3 補完**（astra r2 #4）：`begin_launch` 交易內重檢 gate（§5.7、§8.1；§13.6 第 31 列）；新增 F-CTL7、F-DR5、FM-48；F-CTL5 註明只涵蓋 gate 提交之後 |
| 14 | medium → medium | C9 smoke 提交成功但 journal 未完成時無法冪等續做 | 成立：`submit --smoke` 只收 DB 無任何 claim 時的一張，`InstallProgressRecord` 沒有 smoke 身分；續做重送被拒，重驗第 13 步的 claims＝0 也不成立 | 採納並修正 | D-29；§11.1 第 13、15 步與續做規則；`InstallProgressRecord` 加 smoke 欄、`InstallTargetPort::smoke` 帶 progress（§4.9、§4.11）；`submit_allowed` 說明（§4.6）；新增 F-C9-21；FM-41 |
| 15 | medium → medium | GitHub budget 在回應後才記帳，崩潰重試可突破上限 | 成立：§10.5 結果才寫 `forge_api_windows`，§10.6 卻要求所有請求（含失敗）都計 | 採納並修正 | D-30；§10.5、§10.6、`ExternalApiBudgetFacts` 說明（§4.8）；新增 F-GH10；FM-42 |
| 16 | medium → medium | 工作包依賴圖存在缺邊及循環 | 成立：WP2 用 WP1 交付的 `SchemaRangeRecord` 卻與 WP1 平行；WP4a 只依 WP0b，卻交付需 0005、store API 與 release 種入的完整初始化，種入又在依賴 WP4a 的 WP11；§7.3 要 WP7 開工前取得 WP14 擷取的真實輸出，WP14 又依賴 WP7 | 採納並修正 | D-24；§13.2 新增 SP4（quota 真實輸出擷取，不合併）；§13.3 WP2 依 WP1、WP4a 拆 WP4a-1／WP4a-2、首次種入歸 WP4a-2（`release_seed.rs`，WP11 重用）；§13.4 群組、關鍵路徑與擁有權重算，並列出需要 DB／launch／憑證快取的容器 fixture 的啟用時點；§13.3 區分實作者與驗收者；**r3 補完**（astra r2 #5）：gate 最小實作移入 WP3，WP0b 的 `gates.rs` stub 恆 open；F-REL25 單一 owner WP11 且 WP11 依 WP9（WP9 以新增的 F-MQ12 驗收接線）；WP4b 依 WP5；F-DR2、F-DR3 改歸 WP3；F-DR1 的 launch 斷言列入延後清單（§13.3～§13.5、T-44）；**r4 補完**（astra r3 #3）：開檔入口的過渡讓 WP2／WP3 實質互等——WP2 只 additive 新增入口，`open_path` 限測試與 F-REL16 的啟用移到 WP3、在遷移全部呼叫點之後（§13.3、§13.4、§13.6 第 3、6、33 列） |

**統計**：16 條全部採納並修正（#5 以降級安全契約處理、#8 採懷疑者的較小修法），部分採納 0、不採納 0。astra r1 新增 fixture 13 個、修改 9 個（含為 `image_adoptions` 補斷言的 F-VOL4）；SP3 併入另新增 4 個、修改 5 個（§0.11）；合計新增 17 個、修改 14 個（§12.2 末列出）。新增 D-30～D-34、FM-36～FM-45、O-30、T-38～T-42；§13.6 第 1、27 列依編排者裁決擴充改寫，第 1～28 列標「編排者已授權」；新增第 29、30 列待授權（兩列隨後於 astra r1 處置後由編排者授權，見 §13.6）。

**r3 補完註記**（astra r2 後；§0.12）：上表 #3、#6、#8、#9、#13、#16 在 r2 只部分落實——#6 的排除誤傷 `SemanticRepair` 沿用、#8 未處理其他連線、#9 的入口清單與實際 CLI 呼叫鏈不符、#13 未涵蓋已通過預檢的在途 launch、#16 漏了 gate 實作的歸屬與依賴、#3 留有「待授權」殘字；r3 依 §0.12 補完，並在「處置位置」欄以「r3 補完」標示。

**r4 補完註記**（astra r3 後；§0.13）：上表 #8、#16 與 §0.12 #2、#5 在 r3 仍只部分落實——#8／r2 #2 的還原協定以固定等待（rename 後持鎖 5 秒）代替開檔排空，且把自動回退的 `rolling_back` guard 套到手動還原；#16／r2 #5 的依賴自檢漏了開檔入口的過渡（WP2 關閉舊入口早於 WP3 遷移呼叫點）。r4 依 §0.13 補完，並在「處置位置」欄以「r4 補完」標示。

**編排者裁決的落點**（astra r1「需編排者裁決」段；2026-10-15，編排者授權）：(a) §13.6 第 1 列（上表 #6）與第 27 列（上表 #1）依 astra 指出的精確擴充改寫，全部 28 列標「編排者已授權（2026-10-15，astra r1 後）」，實作者不得超出列內範圍（§13.6）；(b) O-27、O-24 維持暫定；O-27 依賴的 `down` 安全性已依上表 #13 修正（§14.1）；(c) O-08：Windows 真 harness 實跑是 M3 出關報告 §8 第 10、13 項（`docs/m3-exit-report.md:178`、`:181`）交給 M4 的承接項，以非阻擋項 W-1 承接（§1.7、§14.1）；(d) §13.3 工作包表區分「實作者」與「驗收者」，需 root／UID、loop mount、docker 的 fixture 明列由編排者或 CI 實跑（含 WP11 的 F-REL24、WP13 的 F-DOC8）。

### 0.11 SP3 併入表（`sp3-report.md`；2026-10-15）

SP3 在編排者本機（WSL2、Docker 28.4.0、容器內 git 2.43.0）回答了 §13.2 列的 (1)～(3) 與 bundled SQLite 版本；(4)（缺 `.claude.json`／`config.toml` 時的免費命令）未做，仍屬 WP14。每項修正都附上改回時會轉紅的 fixture（S-11、S-14 只記錄事實，不設 fixture）。

| # | SP3 結論（出處） | 規格修正 | fixture |
|---|---|---|---|
| S-1 | D-2 主幹成立：attempt UID 只能寫自己的 attempt 目錄與 `.git/worktrees/<id>`；Core 以 `pack-objects --revs`→`index-pack --strict` 匯入成功；毀損、名稱與內容不符、懸空引用皆被拒；預植同名物件不會進共用 store（SP3 §1.2～§1.4、§1.6） | D-2、§8.5 驗證段改為「已實測」；§14.6 m4-sp3 | F-ISO13（改） |
| S-2 | 洞 1：attempt 目錄內的 `info/alternates` 會被 Core 的 git 採用，已演示把另一 attempt 未匯入的物件帶進共用 store、candidate 讀得到（SP3 §1.4 c5） | §8.5 匯入前 lstat 驗證（Core 執行）：任何 symlink、FIFO、socket、裝置，`info/` 下名稱含 `alternates` 的檔，頂層除兩位 hex 目錄、`pack`、`info` 以外的名稱，fan-out 檔名非 38 位 hex，`pack/` 內非 `pack-<hex>.(pack\|idx\|rev)` → 整個匯入拒絕、doctor `ObjectImportRejected`；wrapper 量測前跑同一驗證 | F-ISO16（新） |
| S-3 | 洞 2：FIFO 讓 Core 的 `pack-objects` 永久阻塞，`timeout` 可止血且無殘留行程（SP3 §1.4 c6） | 匯入兩段命令皆有逾時（`object_import_timeout_secs`，預設 120 秒）；匯入只在租約 UID 已無存活行程後進行，消除驗證後被替換的 TOCTOU | F-ISO17（新） |
| S-4 | 失敗的 `index-pack` 在共用 store 留下 `tmp_pack_*`（`count-objects` 報 garbage）；改在 Core 私有 quarantine 匯入可避免（SP3 §1.4 末、exp4） | `index-pack` 在 `/git/.thala-import/<job>@<attempt>/`（Core 0700、與共用 store 同一檔案系統）執行，成功後依序把 `.pack`、`.rev`、最後 `.idx` 搬進共用 `objects/pack`；失敗只刪 quarantine | F-ISO13（改） |
| S-5 | job 可自行 `repack` 產生 pack 且合法；不加 `-l` 會把 alternates 全部打包（體積問題）（SP3 §1.4 c8a） | 刪除「job 不產生 pack」措辭（§13.2 SP3 列）；pack 與 loose object 一樣經驗證與重算；job prompt 範本說明 `repack` 加 `-l` | F-ISO13（改） |
| S-6 | 在共用 repo 建分支或寫 `refs/` 會 EACCES，job 必須用 detached HEAD（SP3 §1.2） | §8.3、§8.5：job 一律 detached HEAD（與 M3 對 builder worktree 的 detached 要求一致，`crates/thala-daemon/src/harvest.rs:462`）；分支 ref 只由 Core 在匯入後建立；`checkout -b` 的 EACCES 屬預期 | F-ISO4（改） |
| S-7 | 非 core UID 直接讀共用 repo 會被 `dubious ownership` 擋，要 `GIT_DIR` 或 `-c safe.directory`（SP3 §1.3） | §8.3、§8.6：job HOME 的 `.gitconfig` 範本加入 `safe.directory=/git/<repo>`（只影響擁有者檢查，不給寫權）；直接讀共用 repo 的工具一律帶 `GIT_DIR`（thala-git 自身已帶 `safe.directory`，`crates/thala-git/src/git_env.rs:63`） | F-ISO4（改） |
| S-8 | 刪 attempt 目錄不會清掉 `/tmp`、`/dev/shm` 殘留與 SysV IPC；root 缺 CAP_IPC_OWNER 不能直接 `ipcrm`，先降權成該 UID 即可；`/dev/mqueue` 對 job 可寫；Core 刪不掉 attempt 目錄（SP3 §1.5） | §8.1 條件 (6)：`/tmp`、`/dev/shm`、`/dev/mqueue` 由 daemon 以 root `find -xdev -user <uid> -delete`；SysV IPC 由 daemon fork 後降權成該 UID 執行 `ipcrm`（不新增 capability）；attempt 目錄與其他路徑一律由 daemon（root）刪除，不由 Core | F-ISO15（改） |
| S-9 | 同 UID 的後續租約能改寫尚未刪除的前一 attempt 目錄；已匯入的共用物件動不了（SP3 §1.6） | 「刪除先於釋放」維持（條件 (5)） | F-ISO12（沿用） |
| S-10 | 本機 dockerd 只監聽 `127.0.0.1:2375`；預設 bridge 容器連閘道、`host.docker.internal`、127.0.0.1 的 2375／2376 全部立即被拒；容器內無 docker.sock（SP3 §2） | D-12、O-16、§3.6：寫入實測事實，`preflight` 預期 `OK`、不需 ack；週期探測保留（設定事實不是結構保證）；§2.3 降級併 astra r1 #5 | F-IMG1（改） |
| S-11 | 容器可連 host 上綁 `0.0.0.0` 的其他服務（實測 22、3003）（SP3 §2） | §2.3「不防」、§3.6、§16 第 27 項：已知暴露面，限制屬 host 防火牆（本輪不改） | —（記錄，不設 fixture） |
| S-12 | 單檔 bind 看不到 rename 替換與刪除；目錄 bind 看得到目錄內的變更，看不到被掛載目錄本身被替換；掛父目錄、以相對 symlink `current` 經 `mv -T` 切換可見（SP3 §3） | D-3、§3.3、§3.5 `sync-creds`／`sync-skills`、§6.5、§8.4：掛穩定父目錄；同目錄暫存檔 `mv -f` 更新、`unlink` 撤銷、`mv -T` 切換世代；禁止替換被掛載目錄本身；daemon 每次輪詢重新 open | F-CTL6（新）、F-SK4（改） |
| S-13 | bundled SQLite 為 3.45.0（`libsqlite3-sys 0.28.0`，無 `SQLITE_OMIT_*`），支援 `VACUUM INTO`；目標檔已存在即失敗（SP3 §4） | §9.5 寫入版本事實；備份一律寫新檔名、失敗刪半成品、不覆寫既有備份；§16 第 14 項 | F-REL30（新） |
| S-14 | 300 MB 單檔匯入約 6 秒，小 commit 毫秒級（SP3 §1.7 第 8 點） | §14.6 m4-sp3；匯入逾時預設值的依據 | — |
| S-15 | 未驗：偽造 `.idx`、驗證到匯入之間的競態實驗、POSIX mq 殘留、使用者自訂 bridge、Docker Desktop／Windows 路徑（SP3 §5） | §14.4 第 1 項、§16 第 3 項列為殘餘；mq 與 SysV 殘留由 F-ISO15 在 CI 補驗 | F-ISO15（改） |

### 0.12 astra 第 2 輪處置表（修訂稿 r2 → 本修訂稿 r3；5 條逐條查證）

來源：astra（gpt-6-astra）第 2 輪對抗審查 5 條（`astra-r2-findings.json`，同目錄）。每條先由懷疑者以 repo 原文與 `feature/m3-core` `121b49b` 的程式查證（5 條皆 confirmed；#1、#2 的嚴重度由 high 調為 medium），修訂時再以 grep 自行核對下表引用的行號，並各自補查了懷疑者未列的相關程式。判定沿用 §0.10 的三種：**採納並修正**、**部分採納**、**不採納**。

| # | 嚴重度（astra → 查證後） | 標題 | 查證結論（要點與證據） | 判定 | 處置位置 |
|---|---|---|---|---|---|
| 1 | high → medium | 第 30 列仍漏掉實際 CLI 寫入入口，回退會遺失已確認操作 | 成立：`thala decide` 呼叫 `request_answer`（`crates/thala-daemon/src/cli.rs:541`，定義 `crates/thala-store/src/write.rs:4726`）；`submit --revise-spec` 呼叫 `insert_spec`（`cli.rs:428`，`write.rs:1142`），`--revise-authorization` 呼叫 `insert_authorization_version`（`cli.rs:470`，`write.rs:1373`），兩者都不經 `submit_claim`（`cli.rs:387`）。r2 列的 `insert_decision`（`write.rs:3462`）在非測試程式只由 harvest 呼叫（`crates/thala-daemon/src/harvest.rs:349`、`:686`），`request_job_cancel`（`write.rs:3089`）只由 Core 的取消推導呼叫（`crates/thala-daemon/src/core_loop.rs:551`），兩者都不是 CLI 入口；M3 的 `cancel` 子命令只收 claim（`cli.rs:105`、呼叫 `cancel_claim` 於 `:585`），沒有 job 層 cancel 命令，r2 §5.7 與 F-REL14 的「job cancel」不存在。修訂時另查到：cli.rs 把這些入口的 store 錯誤一律對應為「資料庫操作失敗」（退出碼 4，`cli.rs:161`～`:166`），「維護中」退出碼 3 需要一併修改這五個呼叫點的錯誤對應。降為 medium：只在健康期內回退的窗口發生（同 r1 #9） | 採納並修正 | D-27；§5.7 gate 表 `ReleaseSwitch`／`IntakeClosed` 列（實際入口、不擋項與理由、修訂分支不受 `IntakeClosed` 影響）；§9.4 第 3.3 步；§13.6 第 30 列依編排者裁決擴充改寫；改寫 F-REL14（逐入口、有效輸入、各 CLI 由擁有包補案）、F-REL31（加 `decide` 與兩種修訂）；FM-39 |
| 2 | high → medium | 刪除現役 WAL 前未排空其他連線，RollingBack 仍可能在 rename 前遺失 | 成立：r2 §9.5 只要求 daemon 關閉自己的連線，(3) 的 `wal_checkpoint(TRUNCATE)` 作用於 restore-tmp，(4) 直接刪現役 `-wal`／`-shm`。monitor 每個連線以 `open_read_only` 持有長駐唯讀 handle（`crates/thala-daemon/src/monitor/server.rs:207`），且 monitor 與 daemon 共用同一個全域 stop 旗標（`crates/thala-daemon/src/bin/thala-daemon.rs:325`、`:327`），現有程式無法只停 monitor；`ReleaseSwitch` 期間唯讀 CLI（`open_read_only`，`cli.rs:618`、`:649`、`:665`、`:850`）照常。SQLite 只在最後一條連線關閉時 checkpoint，`RollingBack` 可能只在 WAL；刪 WAL 後、rename 前崩潰即違反 §9.4 第 4 點的不變式。修訂時另查到：被拒的 CLI 寫入行程以 `open_path` 開檔時會把 journal 設為 WAL（`crates/thala-store/src/connection.rs:111`～`:116`），若它開在舊 inode 上、在新 DB 開啟後才關閉，SQLite 會以檔名刪掉新 DB 的 WAL——所以只排空 monitor 不夠，刪除與 rename 期間必須證明沒有任何其他連線。F-REL29 的三個崩潰點都在 restore-tmp 提交之後，單連線測試會假綠。降為 medium：需要崩潰窗口與讀者在線同時成立，且 `current` 已先切回 | 採納並修正（排空＋排他鎖＋journal 切換，取代懷疑者建議的「先 checkpoint 再手動刪 sidecar」：後者在 checkpoint 之後、刪除之前仍可能有新連線） | D-26；§9.4 第 3.7 步與第 4 點；§9.5 第 (0)、(4) 步與 `restore-backup` 段；§9.9 monitor 註記；§13.5、§13.6 第 32 列（monitor 維護旗標，與全域 stop 分離）；T-43；F-REL29 加 (d)(e)；FM-47；§14.4 第 12 項；§16 第 30 項；**r4 補完**（astra r3 #1）：資料庫檔的 EXCLUSIVE 鎖只約束已取得 SQLite 鎖的連線，r3 再以「rename 後持鎖 5 秒」處理其餘連線，管不到開檔後、第一次存取前暫停者，也在還原程序死亡時失效；改以維護鎖排除（§9.5 第 (4) 步、§9.7、§13.6 第 33 列、F-REL34、F-REL35、FM-49、T-45） |
| 3 | medium → medium | 新增的 SemanticRepair 排除條件會阻斷已選用 pi 的語意修復 | 成立：`semantic_model`（`crates/thala-domain/src/next_step.rs:4041`～`:4048`）經 `:4068`～`:4070` 的過濾使 eligible 只剩失敗 attempt 的 model；r2 的 (i) 不分 reason 排除 pi，前次為 pi:P 時 eligible 被清空，(ii) 又因 reason 是 `SemanticRepair` 拒走 API lane，落到 `:4076` 的 `NoEligibleAgentModel`，違反 m1 §6.5 第 4 點（m1 L1437）與 m1 L1929「Semantic 類 repair 必須沿用上一個 attempt 的 agent＋model」。`:4317` 的 `SemanticRepair` 限制位於「已選出訂閱、判定不可用」之後的替換分支，r2 把它放大成所有 pi 修復的禁令。修訂時另查到：現行 M1 沿用 pi 時不查 `api_fallback` 與 API budget（pi 沒有訂閱快照，`:4283` 以「snapshot unavailable」視為可用），M4 須明定沿用時的檢查 | 採納並修正（依編排者裁決 (a)） | D-23；§7.2；§13.6 第 1 列依編排者裁決擴充改寫（範圍 `:4041`～`:4078`）；F-PI9 加 (h)～(l)、(f) 改寫；FM-25 註記、新增 FM-46 |
| 4 | medium → medium | down 的新 fixture 未涵蓋已通過 gate 檢查的在途 launch | 成立：`begin_launch`（`crates/thala-store/src/write.rs:2749`）的 IMMEDIATE 交易只檢查 state、is_current、claim closure 與 same-uid opt-in 就寫 `launch_pending_seq`（`:2781`），不讀 `dispatch_gates`；daemon 在 `crates/thala-daemon/src/launch.rs:976` 做預檢、`:982` 才呼叫 `begin_launch`，兩者之間可被 `down` 的 `Drain` gate 插入。r2 的 §13.6 第 30 列不含 `begin_launch`；F-CTL5 的兩個暫停點都在 gate 提交之後，非原子實作也會通過。後果為 job 被 `docker stop` 終止（C8-C 語意，claim 可恢復），但破壞 D-19 的承諾，且同一缺口也影響 upgrade 與 `ReleaseSwitch` 的 drain | 採納並修正 | D-19；§3.5 `down`；§5.7（launch 的 gate 檢查與 `launch_pending`／租約同交易）；§8.1 租約段；§13.6 第 31 列（新增）；新增 F-CTL7（容器交錯）、F-DR5（store 層，各 gate 與兩種先後）；F-CTL5 註明只涵蓋 gate 提交之後；新增 FM-48 |
| 5 | medium → medium | 工作包仍漏掉 gate 實作依賴，逐包全綠要求形成隱含循環 | 成立：r2 §13.5 寫 `gates::dispatch_open`／`git_effects_open`「WP11 實作、WP9 接線」，WP9（G4）依賴欄只有 WP3，WP11（G5）不依 WP9，F-REL25 卻同時歸 WP11、WP9（§12.2、FM-34），兩包互等；WP4b 的 `down` 需要 WP11 的 `cli_m4/drain.rs`，F-CTL6 需要 WP5 的憑證輪詢，依賴欄都沒有。修訂時另查到：`gates.rs` 不在 WP0b 的空模組清單；F-DR1（新容器仍不 launch、reopen 後派工）需要 WP8 的 launch 卻未列入延後清單；F-REL14 的 `submit --smoke`、`budget api create`、`release *` 分屬 WP12、WP7、WP11 的 CLI | 採納並修正（依編排者裁決 (c)：gate 的最小實作移入較早的 WP3） | D-24；§13.3 WP0b（`gates.rs` 恆 open stub、簽名凍結、monitor 維護旗標掛點）、WP3（gate 最小實作、第 30、31 列）、WP4b（依 WP5）、WP9（以 F-MQ12 驗收接線）、WP11（依 WP9；移出 drain／intake CLI 與 `gates::load`）；§13.4 群組、關鍵路徑、依賴圖自檢、延後清單（加 F-CTL7、F-DR1）、擁有權；§13.5 掛點；§13.7；F-REL25 單一 owner WP11、F-REL31 歸 WP11、F-DR2／F-DR3 改歸 WP3、新增 F-MQ12；FM-34；T-44；**r4 補完**（astra r3 #3）：依賴自檢漏了開檔入口的過渡，r4 把 `open_path` 限測試與 F-REL16 的啟用移到 WP3 的最後一步，WP2 只 additive（§13.3、§13.4、§13.6 第 3、6、33 列） |

**統計**：5 條全部採納並修正（#2 的修法比懷疑者建議更嚴：以排他鎖證明沒有其他連線），部分採納 0、不採納 0。新增 fixture 3 個（F-CTL7、F-DR5、F-MQ12）；修改 6 個（F-PI9、F-REL14、F-REL25、F-REL29、F-REL31、F-CTL5）；另改歸屬 2 個（F-DR2、F-DR3：WP11 → WP3）；修改的 F-REL25（原 WP11、WP9）與 F-REL31（原 WP3、WP11）同時改為單一 owner WP11。新增 FM-46～FM-48、T-43、T-44；§13.6 第 1、30 列擴充改寫，新增第 31、32 列，四列皆標「編排者已授權（2026-10-15，astra r2 後）」。

**編排者裁決的落點**（astra r2「需編排者裁決」段；2026-10-15，編排者授權）：(a) 保留 M1 `SemanticRepair`「沿用同 agent＋model」契約：§13.6 第 1 列的 pi 排除只作用於首選 eligible 的新選擇，沿用同一 pi 時套用 API lane 的進場條件（上表 #3；D-23、§7.2、§7.7 的 F-PI9 (h)～(l)）；(b) §5.7 的完整寫入封鎖與無競態停止：實際 CLI 寫入入口、cli.rs 退出碼對應、修訂分支的 `IntakeClosed` 規則與交易邊界補進 §13.6 第 30 列與 §5.7（上表 #1），down 對已通過 gate 預檢的在途 launch 以 `begin_launch` 交易內重檢處理（上表 #4；§13.6 第 31 列、F-CTL7、F-DR5）；(c) gate 實作的前置 owner：gate 的最小實作移入 WP3，WP0b 只留恆 open 的 stub，F-REL25 單一 owner WP11 且 WP11 依 WP9，WP4b 依 WP5（上表 #5；§13.3～§13.5）；(d) 刪除現役 WAL 前排空其他連線：§9.4、§9.5、F-REL29 依上表 #2 修正。

**仍待 owner 的事項**：本輪沒有新增 owner 問題。T-43 的 30 秒重試上限與 rename 後持鎖時間、T-44 的工作包調整屬編排者可自定的技術選型；修訂分支不受 `IntakeClosed` 影響是依 L2417「submit／claim intake」字面的解讀（不是偏離），不列 owner 問題。

### 0.13 astra 第 3 輪處置表（修訂稿 r3 → 本修訂稿 r4；3 條逐條查證）

來源：astra（gpt-6-astra）第 3 輪對抗審查 3 條（`astra-r3-findings.json`，同目錄）。每條先由懷疑者以 repo 原文與 `feature/m3-core` `121b49b` 的程式查證（3 條皆 confirmed，嚴重度皆維持 medium），修訂時再以 grep 自行核對下表引用的行號，並各自補查了懷疑者未列的程式。判定沿用 §0.10 的三種：**採納並修正**、**部分採納**、**不採納**。

| # | 嚴重度（astra → 查證後） | 標題 | 查證結論（要點與證據） | 判定 | 處置位置 |
|---|---|---|---|---|---|
| 1 | medium → medium | rename 後持鎖五秒不能保證所有舊檔連線已退出 | 成立：r3 §9.5 第 (4) d 步以 `BUSY_TIMEOUT_MS`（`crates/thala-store/src/connection.rs:23`）推定 rename 前已開舊路徑的行程必在舊 inode 上失敗；但 busy timeout 只在等待 SQLite 鎖時計時，`open_read_only`（`connection.rs:91`～`:108`）與 `open_path`（`:82`～`:88`）在 `Connection::open` 與第一次存取之間沒有任何換代檢查。在該窗口暫停的 CLI 於還原程序退出後恢復，拿到的是無人競爭的舊 inode；寫入型連線（`configure` 在 `:111`～`:118` 先設 `journal_mode=WAL`）可在舊 inode 上重設 WAL，並以檔名建立或刪除新 DB 的 sidecar。SQLite 官方〈How To Corrupt An SQLite Database File〉§2.5 明載這種「開啟中的檔案被 rename、再以原名建立新檔」的情形，兩邊以檔名共用 rollback journal 與 WAL，行為未定義（§14.4 第 12 項）。還原程序在 rename 後死亡時，五秒等待也一併消失。F-REL29 (e) 只測已持有讀交易的 CLI。修訂時另查到：正式程式的 `Connection::open*` 全部集中在 `connection.rs`（`:74`、`:83`、`:92`；全 crates 的正式程式 grep 無其他呼叫，測試碼另有直接開檔，例如 `crates/thala-daemon/tests/cli.rs:526`），一個維護鎖即可涵蓋全部入口；std 的檔案鎖 API 已是 M3 慣用作法（`daemon.lock`、`core.lock`，`crates/thala-daemon/src/bin/thala-daemon.rs:754`～`:858`），std 開檔一律 close-on-exec。daemon spawn 的 job 若繼承鎖描述元，還原會永遠取不到鎖，所以 fixture 必須斷言沒有繼承 | 採納並修正（依編排者裁決 (a)：跨開檔入口的維護鎖，取代「rename 後持鎖 5 秒」） | §0.2（F3、F C8 列）；D-17、D-26；§3.3、§3.8；§4.11 `StoreConnectionReceipt` 與 `StoreError` 兩個變體；§5.2 第 5 步、§5.7 不擋項說明；§9.1；§9.4 第 3.7 步與第 4 點；§9.5 第 (4) 步；§9.7 開檔入口；§9.9；§13.6 第 33 列（新增）；T-43 改寫、新增 T-45；新增 F-REL34、F-REL35；F-REL16 擴充、F-REL29 (e) 改寫；FM-47 改寫、新增 FM-49；§14.4 第 12 項 (d)；§16 第 30、31 項 |
| 2 | medium → medium | 自動回退的 RollingBack guard 誤套到手動還原 | 成立：r3 §9.5 第 (4) b 步要求帶 promotion id 時現役 promotion 必為 `rolling_back`，下一段又讓 `thala volume restore-backup` 共用同一函式，只有不帶 promotion id 者略過 b；升級前備份的檔名必帶 promotion id（§9.5 檔名規則），所以 F-REL33 (c)（現役 promotion 為 `healthy`）、§9.6 的 `rollback-image`（新 daemon 起不來，現役為 `switched`）與 F-CTL3 帶 promotion id 的案例，在通過 `--accept-loss` 之後仍被 b 拒絕。修訂時另查到：手動還原若不終結快照內的 promotion，舊 image 的 daemon 會依快照內 requested／waiting_drain 的列重新 promote（§9.4 第 4 點、FM-38），所以手動入口仍須在 restore-tmp 內終結快照的 promotion，只是不讀、也不檢查現役 DB 的狀態 | 採納並修正（依編排者裁決 (b)：自動回退與手動還原分成兩個入口） | D-26；§3.5 `restore-backup`／`rollback-image`；§4.6 `ReleaseRequestKind` 加 `ManualRestore`；§9.1；§9.5 自動回退與手動還原兩段；§9.6；§9.7 DDL（`release_requests.kind` 加 `manual_restore`）與寫入規則；§9.9；新增 T-46；改寫 F-CTL3（加 (d)～(f)）、F-REL33 (c)，F-REL29 加 (f)；新增 FM-50；§16 第 32 項 |
| 3 | medium → medium | WP2 關閉舊開檔入口早於 WP3 遷移呼叫點，逐包驗收仍無法成立 | 成立：r3 §9.7 把 `open_path` 限 `#[cfg(any(test, feature = "test-support"))]`，F-REL16 與這項限制都歸 WP2（§9.8、§12.2、§13.3、§13.6 第 3 列），正式呼叫點的遷移卻歸 WP3（§13.6 第 6 列）。grep 確認 `crates/thala-daemon/src/cli.rs:322`、`:385`、`:412`、`:453`、`:525`、`:571`，`crates/thala-daemon/src/core_loop.rs:71`，`crates/thala-daemon/src/bin/thala-daemon.rs:238` 仍直接呼叫 `open_path`。只合併 WP2 時，正式建置找不到函式、F-REL16 必紅；WP3 又依 WP2，形成實質互等。修訂時另查到：thala-store 目前只有 `fixtures` feature（`crates/thala-store/Cargo.toml:9`～`:11`），`test-support` feature 與 thala-daemon 整合測試的啟用方式（`crates/thala-daemon/Cargo.toml:29`～`:31`、`:52`）要在同一包內補齊；`core_loop.rs:105` 的 `run_loop` 以 `Connection` 為參數型別，`crates/thala-daemon/tests/common/monitor.rs:190` 以 `Connection` 回傳 `open_path` 的結果，入口改回傳型別時須一併調整 | 採納並修正（依編排者裁決 (c)） | D-17、D-24；§9.7；§12.1、§12.2；§13.3 WP2、WP3、WP11；§13.4 G2、依賴圖自檢、擁有權；§13.5；§13.6 第 3、6 列改寫、第 33 列；§13.7；F-REL16 改歸 WP3 |

**統計**：3 條全部採納並修正，部分採納 0、不採納 0。新增 fixture 2 個（F-REL34、F-REL35）；修改 4 個（F-REL16：改歸 WP3 並擴充反例；F-REL29：(e) 改寫、加 (f)；F-REL33：(c) 改寫；F-CTL3：加 (d)～(f)）。新增 FM-49、FM-50、T-45、T-46，新 pub 型別 `StoreConnectionReceipt`（§4.13 改為 84 個）；§13.6 第 3、6 列改寫，新增第 33 列，三列皆標「編排者已授權（2026-10-15，astra r3 後）」。

**編排者裁決的落點**（2026-10-15，編排者授權，astra r3 後）：(a) 還原協定改為跨開檔入口的維護鎖：與 `state.db` 同 volume 的鎖檔 `state.db.maint`，以 std 檔案鎖 API（Linux 為 `flock(2)`）實作；`open_checked`、`open_for_migration`、monitor 與 CLI 的唯讀開檔（`open_read_only`）、CLI 與 Core、daemon 的開檔、test-support 的 `open_path` 都在開檔前取共享鎖並持有到連線關閉；還原程序在 §9.5 第 (4) 步開檔前以非阻塞方式取排他鎖（取不到即同 a 的失敗處置），持有到 rename 完成並 fsync 目錄後才釋放，取代「rename 後持鎖 5 秒」；SQLite 官方文件的混用風險與 2026-10-15 的本機實測一併引用（§14.4 第 12 項）；§13.6 新增第 33 列；補 F-REL34（開檔後、首次取 SQLite 鎖前暫停的連線使還原取不到排他鎖而不動任何檔；持有共享鎖的閒置唯讀連線阻擋還原；rename 後殺還原程序；job 不繼承鎖）與 F-REL35（每個入口先取鎖再開檔）（上表 #1）。(b) `rolling_back` guard 只適用帶 promotion id 的自動回退；手動還原（§9.6、F-CTL3、F-REL33 (c)）走 `thala volume restore-backup` 入口，不帶 promotion id、不檢查 promotion 狀態，但必須持有維護排他鎖、daemon 已停、由操作者明示命令，並寫一列手動還原紀錄——以 0005 新表 `release_requests` 的 CHECK 加一個 `manual_restore` 值作最小擴充（上表 #2；T-46）。(c) WP2 只新增 `open_checked`、`open_for_migration`（含維護共享鎖）與還原用入口，不限制 `open_path`、不啟用 F-REL16；WP3 遷移全部呼叫點後，同包最後一步才把 `open_path` 限為 test-support 並啟用 F-REL16（上表 #3；§13.3～§13.5、§13.7）。依賴欄不需新增邊：WP3 原本就依 WP2，WP11 依 WP3；重算後無缺邊、無循環（§13.4）。

#### §0.14 astra 第 4 輪處置表（編排者直接處置，v1.0 定稿）

| # | 嚴重度 | 標題 | 處置 |
|---|---|---|---|
| 1 | medium | F-REL12 仍要求 WP2 驗收尚未遷移的 daemon／CLI | 採納：F-REL12 整合驗收改歸 WP3（與正式呼叫點遷移同包）；WP2 只驗新入口對 v4 DB 回 `SchemaNeedsMigration` 的單元案（§9.8、§12.2） |
| 2 | medium | F-REL34 (d) 的存活 job 與 migration 還原前提互斥 | 採納：(d) 拆為獨立的鎖描述元繼承情境，不執行 migration 或還原，保留 §17C.9／§9.7 的 migration 前零 active 契約；保留移除 close-on-exec 後必失敗的斷言；(a)～(c) 維持完整回退流程（§9.8） |

**收斂紀錄**：astra 四輪發現數 16 → 5 → 3 → 2，第 4 輪兩項皆為測試歸屬與情境，無設計缺陷；本版定為 v1.0。


**仍待 owner 的事項**：本輪沒有新增 owner 問題。T-45（維護鎖的實作與等待上限）、T-46（手動還原的入口與紀錄形式）屬編排者可自定的技術選型；§16 第 31 項（外部工具不受維護鎖約束）列為操作規則，寫入出關報告。

---

## 1. 範圍、出關條件、明確不做

### 1.0 威脅模型等級（O-07，編排者暫定 B：結構隔離）
M3 為 A（防誤用，m3 §1.0 L213）。M4 採 **B**：凡能靠 UID、檔案權限、mount、PID namespace 保證的隔離全部做，並以故障 fixture 證明；專為騙過偵測設計的行為型規避（m3 §1.0 列舉者，除了被 D-1、D-2 結構性消除的「他 job 預先持有的可寫 fd」「替換他人 loose object」；後者的前提是共用 object store 只有 Core 能寫、job 物件一律經 Core 嚴格匯入，§8.5）不做。細節見 §2。若 owner 要求完整對抗防護，X3 與 S5 的出關會被推翻（§14.1 O-07）。

### 1.1 故障清單 → 恢復要求 → 設計（主幹；B 稿，合成時加平台、WP 與變異點欄）

「改回即紅的變異點」：把設計拿掉或改回 M3 行為時，代表 fixture 必須轉紅；WP 驗收的「先紅後綠」commit 對以此為準（§13.1）。

| FM | 故障 | 恢復要求（計畫依據） | 設計落點 | 代表 fixture | 平台 | WP | 改回即紅的變異點 |
|---|---|---|---|---|---|---|---|
| FM-01 | Core 被殺（含 hot upgrade 的 Core 重啟） | 無損、同 attempt、同 generation（L282、L1795） | M3 C8-A；容器內重驗 | F-C8A1 `c8_a_container_core_kill_reattaches_same_generation` | 容器 | WP14 | Core 重啟改走新 attempt → generation 增加 |
| FM-02 | daemon 被殺（SIGKILL） | 容器、instance、job、generation 不變（L290、L1797） | thala-init 重啟；daemon 非 PID 1 直接 child | F-C8B1 `c8_b_container_daemon_sigkill_instance_pid_generation_unchanged` | 容器 | WP14 | ENTRYPOINT 改為 `tini -s -- thala-daemon` → 容器退出（F-INIT4 同時轉紅） |
| FM-03 | daemon 反覆崩潰 | 上限即 unhealthy 並停止派工（L1756） | thala-init 計數、init 健康檔、SIGHUP 恢復 | F-INIT1 `s17c_1_thala_init_backoff_then_unhealthy_stops_restart` | Linux | WP4a-1 | 移除上限 → 無限重啟 |
| FM-04 | 容器 stop／kill／recreate、host 重開機 | claim state 不丟；確認舊 job 不存在才新 attempt；不虛構存活（L308～L310、L1799） | 新 instance、epoch 閘門、UID 程序掃描 | F-C8C1 `c8_c_container_recreate_new_instance_attempt_after_confirmed_absent` | 容器 | WP14 | 跳過 epoch 閘門直接新 attempt |
| FM-05 | 錯掛或遺失 volume | 不從空 DB 重新開始而孤立舊資料（L1754、L1777） | volume-set 身分檢查 | F-VOL1 `s17c_4_volume_set_mismatch_refuses_start` | 容器 | WP4a-2 | 移除身分比對 → 建立新 DB |
| FM-06 | hot upgrade 中途 daemon 崩潰、新 Core 起不來、migration 失敗、migration 已提交但新 Core 不健康 | 回退、DB 可讀、無半套 schema、job 可 harvest、generation 不增（L1822～L1826） | promotion 狀態可續做；備份還原（Core UID 執行，D-26） | F-REL23 `c8_d3_committed_migration_unhealthy_core_restores_backup_bytes`、F-REL4、F-REL7、F-REL18 | Linux、容器 test | WP11 | 移除還原步驟 → F-REL23 的 DB 停在 v6；改回 root 複製還原 → F-REL23 的 owner 斷言轉紅（F-REL4 是 migration 自身失敗，整筆 rollback，不能偵測此變異；對抗審查 coverage-4） |
| FM-07 | 核准後 release 檔被換 | 切換前重算 digest，不符拒絕（L1942） | sha256 命名、唯讀、promote 與 spawn 前各重算 | F-REL8 `s17d_7_promotion_rehash_mismatch_refused`、F-REL17 | Linux | WP11 | 移除 spawn 前重算 → 以被換的檔啟動 |
| FM-08 | 新 release 與 schema、協定、契約不相容 | 拒絕熱切、要求 drain 或換 image（L328、L1820） | 相容 verdict | F-REL2 `c8_d2_incompatible_manifest_refused_requires_drain`、F-REL3 | Linux、共同 | WP11 | 拿掉任一相容檢查 → 照樣熱切 |
| FM-09 | provider config 損壞、CLI 消失、timeout | 只有依賴者受影響（L256） | M3 C6＋容器內重驗 | F-C6S3 `c6_subset_executor_config_corruption_in_container`、F-C6S5 | 容器 | WP14 | executor 錯誤升為全域 freeze |
| FM-10 | credential 被移除或失效 | snapshot 反映、進 doctor、不靠 launch（L1016、L1553） | 憑證目錄輪詢＋定期 discovery | F-SNAP1 `s11_12_periodic_discovery_reflects_credential_removal_without_launch` | Linux、容器 | WP5 | 改回只在 launch 時重盤 → 期間 snapshot 不變 |
| FM-11 | quota 用盡（weekly、5h）、RPM／TPM | 跳下一訂閱／暫不可用／只 waiting（L1545～L1551） | 真實 job 事件更新 quota；每訂閱預留 | F-Q1 `s17_2_real_job_quota_event_updates_snapshot`、F-PI5 | 共同 | WP7 | 忽略非阻擋事件 → 不換訂閱 |
| FM-12 | 全部訂閱不可用、pi 預算不足或 pi 失效 | pi 受 API budget；pi 也不可用 → blocked 並說明（L1555、L1535） | `pi_dispatchable_remaining`、`FallbackTrace` | F-PI2、F-PI3 `s17_2_pi_refused_when_api_budget_insufficient` | 共同 | WP7 | 改回「剩餘 > 0 即可」→ dispatch 每 tick 因 `Overspend` 失敗 |
| FM-13 | 實際用量超過預留 | settle 冪等且不卡住（L1163） | D-7 overrun | F-B1 `s12_settle_overrun_never_fails_harvest` | 共同 | WP7 | Settle 改回實際值 → harvest 因 `Overspend` 中止 |
| FM-14 | GitHub 403／429、限流、回應壞掉 | 只讓依賴 step waiting；壞 observation 隔離；monitor 不打 API（L256、L2467） | forge worker、budget、backoff、ETag | F-C6S1 `c6_subset_github_429_waits_only_dependent_claim`、F-GH1 | 容器、Linux | WP10 | monitor 呼叫 forge → 呼叫數隨查詢增加 |
| FM-15 | merge 前 target 前進 | CAS 失敗、回 manager、改綁新 ship candidate（L360～L366） | `update_ref_cas` | F-MQ1 `c7_b_live_target_moves_after_approval_cas_fails_and_rebinds` | Linux | WP9 | 改成無條件 update-ref → target 被覆寫 |
| FM-16 | merge 後、讀回前外部 target 前進；receipt 或 DB 紀錄遺失 | 仍 Done；不重做 merge（L1072） | `merge_intents`＋M1 `reconcile_merge` live | F-MQ3、F-MQ4 `v8_r2_live_receipt_lost_recovered_without_remerge`、F-MQ10 | Linux | WP9 | 移除 intent 與 history 預查 → `execute` 呼叫 2 次 |
| FM-17 | C9：掃描後新增 claim、fence 後 writer 復活、installer 中途崩潰 | 保留資料並停止；不得先刪再救（L384～L392、L2394） | 十七步 journal、fence 驗證、writer 復活偵測、`--recover` 重驗 | F-C9-2 `c9_r1_claim_created_before_fence_detected_by_second_scan_stop`、F-C9-4、F-C9-7 | Linux | WP12 | 續做時跳過第 6 步重掃 → 刪除 |
| FM-18 | 磁碟滿 | 不留半套交易；不形成重試風暴；doctor 回報（L1705、L1709） | 兩段水位、launch 暫停 | F-DOC3 `s17f_5_disk_critical_pauses_launch_running_jobs_continue`、F-DOC4 | 容器 | WP13 | 移除 critical gate → 失敗 job 數隨時間增加 |
| FM-19 | candidate 讀 production state、連 production socket、改 release | 不可能（L1903、L1946） | candidate-test 池＋權限 | F-CT1 `s17d_1_candidate_test_cannot_read_state_db`、F-CT2、F-CT3、F-ISO12 | Linux root、容器 | WP8 | candidate-test UID 加入 core 群組 → 可讀；租約 UID 重用時前一 attempt 的物件或共用 store 可被改寫 → F-ISO12 轉紅（對抗審查 coverage-1） |
| FM-20 | build-id 不符 | test-target-mismatch、不接受 evidence（L1907、L1961） | #1302 runner 容器內重驗 | F-CT7 `c4_1302_container_build_id_mismatch_is_test_target_mismatch` | 容器 | WP8 | 不比對 executed artifact → 接受 |
| FM-21 | job 逃出 process tree（setsid） | 只有真死才新 attempt（L1032） | D-1 UID 掃描 | F-C8C4 `x2_uid_lease_process_scan_blocks_new_attempt_until_absent`、F-ISO10、F-ISO12、F-ISO15、F-ISO20 | Linux root、容器 | WP8 | 只殺 process group → 逃逸者存活而租約被釋放；釋放條件拿掉 (5)(6) → 同 UID 的下一個租約讀寫前一 attempt 殘留（F-ISO12、F-ISO15 轉紅）；釋放條件漏掉 TMPDIR 或 candidate-test 目錄 → F-ISO20 轉紅（astra r1 #4） |
| FM-22 | skill 同步到一半、skill 被改 | 不採用半套；job 可重現（L844） | 世代目錄＋完成標記；內容定址快取 | F-SK3 `s9_6_incomplete_generation_not_adopted`、F-SK2 | Linux、共同 | WP5 | 不檢查 `.complete` → 採用半套 |
| FM-23 | 容器內程序連到 host docker API（含執行中 host 設定改變） | 不使用 Docker socket（L1791、L1948） | D-12 啟動檢查、週期檢查與 `thala-ctl preflight` | F-IMG1 `s17c_6_container_cannot_reach_docker_api`、F-IMG7、F-IMG10 | 容器 | WP4a-1、WP4b | 移除啟動檢查 → 可連時照常啟動；移除週期檢查 → F-IMG10 在執行中開監聽後仍 launch |
| FM-24 | hot release 的新 Core 寫出舊 daemon monitor 解不開的 view | monitor 只查 local SQLite 且持續可用（L2467） | manifest `monitor_wire`（D-16） | F-REL20 `c8_d2_monitor_wire_mismatch_refused` | Linux | WP11 | 拿掉 `monitor_wire` 比對 → 熱切後 monitor 解碼失敗 |
| FM-25 | pi 先於可用訂閱被選 | subscription-first、pi 最後（L1507～L1524） | D-23 首選 eligible 排除 pi（只作用於新選擇；`SemanticRepair` 沿用同一 pi 見 FM-46） | F-PI4 `s17_2_subscription_first_pi_not_selected_while_available` | 共同 | WP1 | 拿掉排除 → 判斷選 pi 時派出 pi |
| FM-26 | installer 持有者在執行中死亡 | 不自動接手、續做前重驗（L2392） | D-21 lock 紀錄＋`--recover` | F-C9-17 `c9_dead_lock_holder_requires_recover` | Linux | WP12 | 自動接手 → 未重驗即續刪 |
| FM-27 | API budget 被重複計算、混入非 pi 額度，或升版後舊版本的用量與 overrun 消失 | 受 API budget 限制（L2174、L1524） | D-14 命名空間、profile 總上限 | F-B8 `s12_6_api_budget_remaining_is_profile_total_minus_all_versions`、F-B5 | 共同 | WP3、WP7 | 改回加總所有 api 列，或只看現役列 → 剩餘偏大（F-B8 得 1950 或 850） |
| FM-28 | attempt 內 harness 刷新 token | 不回寫；可偵測（L1864） | D-22 digest 比對 | F-CRED8 `s17c_5_credential_refreshed_in_attempt_detected_not_written_back` | Linux | WP8 | 移除比對 → 沒有 doctor 紀錄 |
| FM-29 | 新 volume 未初始化，或布局目錄在啟動後消失 | 首次啟動可用、不靜默降級（L1777、L960） | `thala-core --init`、只建缺少目錄 | F-VOL3 `s17c_2_fresh_volume_core_init_then_daemon_starts`、F-ISO1 | 容器、Linux root | WP4a-2、WP8 | 移除建目錄 → 第二次啟動退成 Observe |
| FM-30 | 租約 UID 被後續 attempt 重用；job 預先植入同名毀損 loose object | 受測內容＝審查內容；共享 object、attempt 隔離（L1779、L1781） | D-2 改寫：共用 store 只有 Core 寫、逐 attempt object 目錄、`index-pack --strict` 匯入（§8.5） | F-ISO12 `s11_6_reused_uid_cannot_alter_prior_attempt_objects`、F-ISO13、F-ISO19 | Linux root、容器 | WP8 | 共用 store 改回 job 可寫 → F-ISO12 轉紅；匯入改為直接複製 loose object → F-ISO13 轉紅；匯入移回 `harvest.rs:450` 之後，或 wrapper 量測不帶 object context → F-ISO19 的正常 builder commit 被拒（astra r1 #1） |
| FM-31 | 首次初始化中途崩潰；初始化完成後 DB 遺失 | intake 在 owner 確認前不開放（L2417）；不從空 DB 重新開始而孤立舊資料（L1754、L1777） | D-25：`--init` 單一交易、`volume-set.json` 的 `state` | F-VOL4 `s17c_2_init_crash_points_converge_with_intake_closed`、F-VOL5 | 容器、Linux | WP4a-2 | gate 與 schema 分交易 → F-VOL4 出現無 gate 的 v5 DB；拿掉 `complete` 判斷 → F-VOL5 建出新 DB |
| FM-32 | 底層儲存回 EIO／EROFS；Windows 側磁碟耗盡而容器內 `statvfs` 看似充足 | 不留半套交易、不形成重試風暴（L1705、L1709） | 儲存故障閂、`thala-ctl disk-guard`（D-9 補充） | F-DOC8 `s17f_5_storage_eio_erofs_pauses_launch_without_retry_storm`、F-DOC9 | Linux root、Linux | WP13、WP4b | 移除故障閂 → 故障期間 launch 持續、收取重試次數超過退避上限 |
| FM-33 | 未核准 release 的 manifest 探測留下程序或讀到他 job；install 來源路徑含 symlink 或硬連結 | 未核准 binary 不以 root 執行、不觸及 production 與他 job（L1942、L1946、L1948） | release-probe UID、`openat2`（D-20） | F-REL24 `s17c_9_release_probe_uid_isolated_and_reaped`、F-REL26 | Linux root、容器 | WP11 | 探測改借租約 UID 或探測後不回收 → F-REL24 轉紅；改回只 `O_NOFOLLOW` → F-REL26 轉紅 |
| FM-34 | 回退還原備份時健康期內已發生的外部效果與 DB 不一致；image 層回退靜默丟資料 | 回退後 DB 可讀、job 可 harvest（L1822）；target 不重複前進 | D-27 | F-REL25 `c8_d3_release_switch_pauses_git_effects_rollback_converges`、F-CTL3、F-MQ12 | Linux | WP11（WP9 的接線由 F-MQ12 驗收；astra r2 #5） | `ReleaseSwitch` 期間照常執行 Merge → 回退後 target 已前進而 DB 不知 |
| FM-35 | 出關證據取自帶 test-support 或 fake rootfs 的 image | 驗證對象等於出貨物（X1、X3） | D-28 image flavor | F-IMG9 `s17c_1_release_image_binaries_have_no_test_support`、F-REL27、F-X0a | 容器、容器 prod、共同 | WP4a-1、WP11、WP14 | release flavor 改以 test-support 建置 → F-IMG9 轉紅 |
| FM-36 | wrapper 在寫 terminal 前死亡、setsid 子程序以租約 UID 存活 | 只有真死才新 attempt（L1032、L2164）；不得互等卡死而耗盡 UID 池 | 分層：退出列只代表 wrapper／tree 已死 → 殘留程序回收 → UID 歸零（`processes_cleared_seq`）→ 收取 → 清理 → 釋放（D-1、§8.1；astra r1 #3） | F-ISO18 `x2_wrapper_dead_without_terminal_setsid_straggler_reaped_before_collect`、F-C8C4 | Linux root、容器 | WP8 | 回收改回以「已收取」為前提 → 卡在 `KeepForDoctor` 且池耗盡；收取不等 UID 歸零 → 逃逸程序存活時已收取、可派新 attempt |
| FM-37 | attempt object 目錄含 `info/alternates`、symlink、FIFO 或非預期名稱 | 他 attempt 的物件不得經匯入進共用 store；匯入不得卡死 Core（L1779、L1781） | 匯入前 lstat 驗證、逾時、UID 歸零後才匯入、私有 quarantine（D-2、§8.5；SP3 §1.4） | F-ISO16 `s11_6_import_rejects_attempt_dir_alternates_symlink_and_unexpected_names`、F-ISO17 | Linux root、容器 | WP8 | 拿掉驗證 → F-ISO16 的受害 attempt 物件進入共用 store；拿掉逾時 → F-ISO17 卡住 |
| FM-38 | 回退還原 `state.db` 時在 rename 前後崩潰 | 只完成一次回退、不重試已失敗的 promotion（L1822） | 還原在 rename 前改寫 restore-tmp 內的 promotion 為終結狀態（D-26；astra r1 #8） | F-REL29 `c8_d3_restore_rename_crash_points_converge_to_single_rollback` | Linux | WP11 | 拿掉改寫 → 重啟後依快照內的 requested 重新 promote |
| FM-39 | `ReleaseSwitch` 期間的 cancel、budget、decide、spec／授權修訂等業務寫入在回退後消失 | 已確認的操作不因回退遺失（L1822） | 實際 CLI 寫入入口（`submit_claim`、`insert_spec`、`insert_authorization_version`、`request_answer`、`cancel_claim`、`insert_budget`）在各自交易內檢查 gate，cli.rs 對應退出碼 3（D-27；astra r1 #9、r2 #1；§13.6 第 30 列） | F-REL31 `c8_d3_business_writes_racing_release_switch_never_lost`、F-REL14 | Linux | WP3、WP11 | 只擋 submit／decide → F-REL31 的 cancel 在回退後消失；gate 檢查移到交易外 → 交錯案的寫入遺失；入口清單改回 r2（擋 `insert_decision` 而非 `request_answer`、漏 `insert_spec`／`insert_authorization_version`）→ F-REL31 的 decide 與修訂在回退後消失、F-REL14 的修訂命令成功 |
| FM-40 | `down` 的 0 active 檢查與 stop 之間 launch | 預設 down 不終止 job（D-19） | 先開 `Drain` gate 再檢查（§3.5、§5.7；astra r1 #13） | F-CTL5 `s17c_ctl_down_opens_drain_before_check_no_launch_race` | 容器 | WP4b | 改回只讀 status → F-CTL5 的 Ready 被 launch 後被 stop 終止 |
| FM-41 | C9 第 13～15 步崩潰（smoke 已提交、journal 未記） | 可重做、不清 DB（L2392；D-29） | smoke 固定 claim id、冪等提交（§11.1；astra r1 #14） | F-C9-21 `c9_resume_after_kill_in_steps_13_to_15_smoke_idempotent` | 容器 | WP12 | 續做時重新產生 claim id → 因 DB 非空被拒 |
| FM-42 | forge 請求已送出、結果入帳前 daemon 崩潰 | 不突破 external API budget（L2467） | spawn 前先計數（D-30；astra r1 #15） | F-GH10 `x8_forge_request_counted_before_spawn_survives_crash` | Linux | WP10 | 改回回應後才計數 → 反覆崩潰後觀測請求數超過上限 |
| FM-43 | skill 目錄樹內部 symlink 指向 entry 外，或 entry 懸空 | 越界內容不進快取與 job；Invalid 項可觀測（m3 §9.2 L2975、§9.3） | 同步只對 entry 解一層參照（D-34；astra r1 #2） | F-SK7 `s9_6_sync_skills_keeps_nested_symlink_boundary_and_invalid_entries` | Linux | WP4b | 改回 `rsync -aL` → canary bytes 出現在 generation、skill-cache 與 job 掛載；懸空 entry 消失 |
| FM-44 | 以保留的 volume 從 image B 回到 image A；或還原備份後 `current` 指向本 daemon 不接受的 release | daemon 與 Core 相容、image 回退語意成立（L1824、L1828） | `image_adoptions` 與啟動時對 `current` 的相容重判（D-31；astra r1 #11） | F-REL33 `s17c_9_image_return_a_b_a_reevaluates_current` | Linux | WP11 | 改回「看過即同 image」→ A 的 daemon 啟動 B 的 Core |
| FM-45 | migration 與 drain 需求同時出現；`--allow-migration` 的狀態 guard 與切換順序不一致 | 需要 migration 時一定先備份、合法 migration 不被拒（L1818、L1822） | D-32、D-33 | F-REL32 `c8_d2_compat_combines_drain_and_migration_requirements`、F-REL28 | 共同、Linux | WP1、WP11 | 改回第一個命中即回 → F-REL32 的 migration 為 None；guard 改回要求 `BackedUp` → F-REL28 的合法 migration 被拒 |
| FM-46 | 前次 attempt 合法使用 pi，結果需要 `SemanticRepair` | 沿用該 attempt 的 agent＋model（m1 §6.5 第 4 點 L1437）；pi 仍受 API budget 與授權（L1555） | 首選排除 pi 只作用於新選擇；沿用同一 pi 時套用 API lane 的進場條件（D-23、§7.2；astra r2 #3） | F-PI9 `s17_2_empty_subscription_candidates_enter_api_lane_with_guards` 的 (h)～(l) | 共同 | WP1 | 改回不分 reason 排除 → (h) 為 `Blocked(NoEligibleAgentModel)`；沿用時不查 budget 與 `api_fallback` → (i)(j) 派出 pi |
| FM-47 | 回退還原刪除現役 sidecar 時仍有 monitor 或 CLI 連線，`RollingBack` 只在 WAL | rename 前崩潰仍只完成一次回退（L1822；§9.4 第 4 點不變式）；舊 inode 上的連線不得動到新 DB | 排空連線（monitor 維護旗標）＋維護排他鎖（§9.7；astra r3 #1）＋資料庫檔 EXCLUSIVE 鎖＋journal 切換讓 WAL 併入主檔，之後才 rename（D-26、§9.5；astra r2 #2） | F-REL29 `c8_d3_restore_rename_crash_points_converge_to_single_rollback` 的 (d)(e)、F-REL34 `c8_d3_restore_maintenance_lock_blocks_open_before_first_access` | Linux | WP11 | 拿掉排他鎖或 journal 切換、改回直接刪 sidecar → (d) 重啟後 promotion 不是 `rolling_back`、(e) 在讀者持有時照樣刪除；不排空 monitor → (e) 逾時不還原 |
| FM-48 | `down` 開 `Drain` gate 時，daemon 已通過預檢、尚未 `begin_launch` | 預設 down 不終止 job（D-19） | `begin_launch` 交易內重檢 gate，與 `launch_pending`、租約同交易（§5.7、§8.1、§13.6 第 31 列；astra r2 #4） | F-CTL7 `s17c_ctl_down_races_in_flight_launch_past_gate_precheck`、F-DR5 `s17c_10_begin_launch_rechecks_gates_in_same_transaction` | 容器、Linux | WP4b、WP3 | `begin_launch` 不讀 gate → F-CTL7 (a) launch 1 次後被 stop 終止、F-DR5 的 gate 案寫入 `launch_pending` |
| FM-49 | 連線已開現役 DB 的舊路徑、尚未取得任何 SQLite 鎖時暫停，還原 rename 之後才恢復；或還原程序在 rename 之後死亡 | 舊 inode 上的連線不得服務查詢，也不得建立或刪除新 DB 的 sidecar（L1822；SQLite howtocorrupt §2.5） | 跨開檔入口的維護鎖 `state.db.maint`：每個入口在開檔之前取共享鎖、持有到關閉；還原在開現役 DB 之前取排他鎖、持有到 rename 與目錄 fsync 完成；鎖檔永不 rename（D-26、§9.5、§9.7；astra r3 #1） | F-REL34 `c8_d3_restore_maintenance_lock_blocks_open_before_first_access`、F-REL35 `s17c_9_every_store_open_entry_takes_maintenance_lock_first` | Linux、共同 | WP11、WP2（WP3 補案） | 改回固定等待（例如 rename 後持鎖 5 秒）→ F-REL34 (a) 在放行後於舊 inode 設 WAL 或動到新 sidecar；入口在第一個 SQL 才取鎖 → F-REL35 第一組出現 `-wal`／`-shm`；鎖描述元被 job 繼承 → F-REL34 (d) 永遠取不到排他鎖 |
| FM-50 | image 升級已完成（現役 promotion 為 `healthy`）或新 daemon 起不來（停在 `switched`）後，操作者以升級前備份手動回退 | 承諾的 image 回退可完成（L1824；§9.6），已確認的寫入不靜默遺失（D-27），快照內的 promotion 不被重放（FM-38） | 兩個還原入口：`rolling_back` guard 只屬帶 promotion id 的自動回退；手動入口 `thala volume restore-backup` 不帶 promotion id、不檢查現役 promotion 狀態，以停機、維護排他鎖、備份身分與 `--accept-loss` 為契約，在 restore-tmp 內終結快照的 promotion 並寫一列 `manual_restore` 紀錄（D-26、§9.5；astra r3 #2） | F-CTL3 `s17c_ctl_restore_backup_requires_accept_loss` 的 (d)～(f)、F-REL33 `s17c_9_image_return_a_b_a_reevaluates_current` 的 (c)、F-REL29 的 (f) | Linux、容器 | WP11 | guard 套到手動入口 → F-CTL3 (d)(e) 與 F-REL33 (c) 被拒；拿掉自動回退入口的 guard → F-REL29 (f) 照樣還原；手動還原不終結快照 → 舊 daemon 重新 promote |

### 1.2 M4 範圍（§18 M4 原文 L2140–L2158 逐條；不得刪）

| # | 計畫原文（行號） | 本規格落點 | 主要故障 fixture（§12） |
|---|---|---|---|
| S1 | 單一Thala image：tini＋daemon＋Core＋Codex＋Claude＋agy＋pi＋canonical skills＋Git/toolchain＋optional Hippo components（L2140） | §3、§5 | F-IMG1～F-IMG10、F-INIT1～F-INIT6、F-C8A1、F-C8B1～F-C8B3、F-VOL1～F-VOL5、F-CTL1～F-CTL7、F-X0a |
| S2 | daemon啟動時與定期更新可用agent snapshot與skill清單snapshot（L2142） | §6 | F-SNAP1～F-SNAP10、F-SK1～F-SK7 |
| S3 | pi走Azure／LiteLLM profile；subscription-first fallback；weekly quota snapshot；5h狀態；每訂閱額度預留（L2144） | §7.1～§7.4 | F-PI1～F-PI9、F-Q1～F-Q7、F-RSV1～F-RSV5 |
| S4 | minimum claim/API budget：reserve→bind→settle；root/claim成本基礎資料（L2146） | §7.5、§7.6 | F-B1～F-B9 |
| S5 | attempt HOME/config/input isolation；credential最小化；candidate-test domain（L2148） | §8 | F-ISO1～F-ISO20、F-CRED1～F-CRED8、F-CT1～F-CT7 |
| S6 | Core hot release、C8-C/D（L2150） | §5.5、§5.7、§9 | F-C8C1～F-C8C5、F-REL1～F-REL35、F-DR1～F-DR5、F-CTL3 |
| S7 | live merge queue CAS、V8 actual tree reconcile（L2152） | §10.1～§10.4 | F-MQ1～F-MQ12 |
| S8 | GitHub conditional refresh、external API budget/backoff；Monitor只查local SQLite（L2154） | §10.5～§10.7 | F-GH1～F-GH10、F-C6S1～F-C6S5 |
| S9 | C9 replacement installer與fence流程（L2156） | §11.1 | F-C9-1～F-C9-21 |
| S10 | doctor worktree/branch/ref/disk報告（L2158） | §11.2、§11.3 | F-DOC1～F-DOC9、F-RET1～F-RET6 |

### 1.3 出關條件（§18 M4 原文 L2162–L2178 逐條；每條至少一個具名 fixture；全表見 §12.3）

平台標記（image flavor 見 §3.2；對抗審查 coverage-2、failure-10）：**共同**＝Linux＋Windows CI；**Linux**＝Linux CI 一般步驟；**Linux root**＝Linux CI 的 sudo 步驟（`--ignored`）；**容器**＝CI container job，以 **ci-release** image 執行（Thala 二進位與 prod 同一 builder 產物、無 test-support，只有 harness／gh／pi 換成 fake 外部執行檔）；**容器 test**＝CI container job，以 **ci-test** image（Thala 帶 test-support）執行，只用於 crash point、fixture release、fake legacy；**容器 prod**＝編排者本機以 **prod** image 執行（真實 harness 執行檔、不提供憑證、不送 prompt、不付費）；**容器實機**＝編排者本機 prod image＋真實憑證（不能進 CI）。fixture 輸入寫「release image」者指 ci-release 或 prod（兩者 Thala 二進位相同）。

| # | 計畫原文（行號） | 代表 fixture（每條至少一個；完整清單 §12.3） | 平台 | 需 pi 資源（O-01）？未到位時 |
|---|---|---|---|---|
| X1 | C5、C6 execution subset、C8-A/B/C/D、C9全通（L2162） | `c5_container_suite_fake_harness`、`c5_container_real_codex_claude_observed_equals_selected`、`c6_subset_github_429_waits_only_dependent_claim`、`c8_a_container_core_kill_reattaches_same_generation`、`c8_b_container_daemon_sigkill_instance_pid_generation_unchanged`、`c8_c_container_recreate_new_instance_attempt_after_confirmed_absent`、`c8_d_container_hot_switch_running_job_same_generation`、`c8_d2_incompatible_manifest_refused_requires_drain`、`c8_d3_migration_failure_restores_backup_and_previous_release`、`c8_d3_committed_migration_unhealthy_core_restores_backup_bytes`、`c8_d4_old_db_old_job_harvested_by_new_core`、`c9_delete_requires_fence_stop_second_scan_all_zero_in_order`、`c9_resume_after_kill_in_steps_13_to_15_smoke_idempotent`、`c8_d3_allow_migration_guard_accepts_only_switched_with_verified_backup`、`c8_d3_restore_rename_crash_points_converge_to_single_rollback`、`x0_prod_image_rerun_evidence` | 容器、容器 test、容器 prod、容器實機、Linux | **C5 只能宣告 codex／claude 全通**；pi 的 C5 只有 fake（`c5_pi_observed_model_equals_selected_fake`），不能宣告「C5 全通」 |
| X2 | container restart不丟claim state；真死job才新attempt（L2164） | `c8_c_container_recreate_new_instance_attempt_after_confirmed_absent`、`c8_c_finished_before_stop_collected_not_retried`、`c8_c_reused_pid_is_foreign_after_recreate`、`x2_uid_lease_process_scan_blocks_new_attempt_until_absent`、`s17c_4_volume_set_mismatch_refuses_start`、`s17c_2_init_crash_points_converge_with_intake_closed`、`s17c_4_db_missing_after_init_complete_refuses_start`、`x2_wrapper_dead_without_terminal_setsid_straggler_reaped_before_collect` | 容器、Linux root、Linux | 不受影響 |
| X3 | candidate不能讀production state；build-id parity通過（L2166） | `s17d_1_candidate_test_cannot_read_state_db`、`s17d_1_candidate_test_cannot_connect_monitor_socket`、`s17d_1_candidate_test_cannot_modify_releases_current`、`s17d_1_candidate_test_receives_no_credentials`、`c4_1302_container_parity_candidate_binary_executed`、`c4_1302_container_build_id_mismatch_is_test_target_mismatch`、`s17d_7_promotion_rehash_mismatch_refused`、`s11_6_reused_uid_cannot_alter_prior_attempt_objects`、`s11_6_harvest_import_rejects_corrupted_or_preplanted_object`、`s17c_9_release_probe_uid_isolated_and_reaped`、`s17c_1_release_image_binaries_have_no_test_support`、`s11_6_builder_commit_accepted_through_wrapper_and_harvest_in_container_mode`、`s11_6_import_rejects_attempt_dir_alternates_symlink_and_unexpected_names`、`s11_6_reused_uid_cannot_access_prior_tmpdir_or_candidate_state`、`x0_prod_image_rerun_evidence` | 容器、容器 prod、Linux root | 否（但若以 `docker_api_reachable_ack` 啟動，或出關證據取得期間 `DockerApiReachable` gate 曾開啟，X3 判未完成，D-12、§2.3） |
| X4 | Codex/Claude/agy/pi都能正確discover（L2168） | `s11_12_container_discover_matches_image_manifest`、`s11_12_pi_discover_six_fields_no_network`、`s11_12_agy_discover_reports_unknown_login_honestly`、`x4_real_four_harness_discover_evidence` | 容器、共同、容器實機 | **不能出關**（pi 執行檔不存在，image 無法含 pi；只有 fake 證明管線）。agy 另需 O-02 的執行檔來源 |
| X5 | 移除credential、登入失效或quota變化後agent snapshot更新；盤點0付費呼叫（L2170） | `s11_12_periodic_discovery_reflects_credential_removal_without_launch`、`s11_12_periodic_discovery_reflects_logout`、`s17_2_real_job_quota_event_updates_snapshot`、`s11_12_container_zero_paid_calls_over_three_cycles`、`s11_12_credential_dir_rename_replace_detected`、`s17_2_below_threshold_weekly_persists_until_reset`、`s17c_ctl_sync_creds_updates_visible_without_replacing_mounted_dir` | Linux、容器、容器實機 | codex／claude 部分可出關；pi 列只有 fake |
| X6 | skill新增/更新後下一個job取得新清單snapshot且可重現（L2172） | `s9_6_periodic_scan_new_skill_visible_to_next_job`、`s9_6_updated_skill_next_job_new_digest_previous_job_reproducible`、`s9_6_incomplete_generation_not_adopted`、`s9_6_container_skill_sync_generation_swap`、`s9_6_sync_skills_keeps_nested_symlink_boundary_and_invalid_entries`、`s17f_retention_keeps_cache_referenced_by_retained_jobs` | 共同、Linux、容器 | 不受影響 |
| X7 | pi Azure／LiteLLM fallback可用且受API budget限制（L2174） | `s17_2_empty_subscription_set_dispatches_pi_within_api_budget`、`s17_2_pi_refused_when_api_budget_insufficient`、`s17_2_pi_overrun_reduces_remaining_and_blocks_next`、`s17_1_fallback_trace_explains_skip_and_pi`、`s17_1_pi_key_never_in_launch_json_or_sqlite`、`s17_2_empty_subscription_candidates_enter_api_lane_with_guards`、`x7_real_pi_fallback_evidence` | 共同、Linux、容器實機 | **不能出關**：「可用」需要真實 Azure／LiteLLM 端點證據；fake 只證明 fallback 與 budget 邏輯 |
| X8 | GitHub conditional refresh不因Monitor查詢造成全量API耗盡（L2176） | `x8_monitor_queries_never_call_forge`、`x8_conditional_refresh_304_reuses_snapshot`、`x8_forge_budget_exhausted_defers_only_dependent`、`x8_monitor_module_does_not_reference_forge_lint`、`x8_forge_request_counted_before_spawn_survives_crash` | 共同、Linux、容器 | 不受影響（真 token 驗證屬 M5 L2200；見 §10.5 的 Z30 限制） |
| X9 | C9：fence → stop legacy → post-shutdown第二次authority scan → attempts/effects/process/writer皆為0 → 才允許delete（L2178） | `c9_delete_requires_fence_stop_second_scan_all_zero_in_order`、`c9_r1_claim_created_before_fence_detected_by_second_scan_stop`、`c9_r1_claim_create_after_fence_fails_closed`、`c9_r2_writer_restart_after_fence_blocked_and_delete_refused`、`c9_check_failure_preserves_state_table`、`c9_injected_failure_steps_2_to_9_preserves_legacy_digest`、`c9_dead_lock_holder_requires_recover`、`c9_resume_after_kill_in_step_12_reaches_step_16`、`c9_resume_after_kill_in_steps_13_to_15_smoke_idempotent` | Linux、容器、共同 | 否 |

**出關判定規則**（沿用 m3 Q-54 的 fail-closed，編排者暫定）：每條 X 的狀態只能是「已交付」「實作完成、缺實證」「未完成」三者之一；標「容器實機」的 fixture 缺紀錄者，該 X 為「實作完成、缺實證」，**M4 不出關**。X1 的 C8-A／B／C／D 與 X3 另需 F-X0a（編排者本機以 prod image 重跑 §12.3「prod 重跑清單」，紀錄含 image id 與全部 label）；只有 ci-release 的 CI 綠而缺 F-X0a 者，同樣是「實作完成、缺實證」（D-28）。X3 另需出關報告附上取證期間 `refresh_freshness(docker_api_probe)` 的紀錄；期間 `DockerApiReachable` gate 曾開啟者 X3 為「未完成」（gate 只停新 launch，既有 job 可能已連到 docker API，§2.3；astra r1 #5）。Windows 真 harness 實跑（W-1，§1.7）不影響任何 X 的判定。S10 與 S3 的「每訂閱額度預留」沒有專屬出關條件，以 §12.3 的範圍 fixture 全綠為準。

### 1.4 明確不做（§18 M4 L2181＋M5 邊界＋本規格 YAGNI）
- **L2181 原文**：不做多repo並行；不做JEV全面auto-adopt；不做遠端主機；不使用Docker socket。
  - N1：不做多 repo 並行。只補 `repo_id` 與 `claim.repo` 比對 fail-closed（O-09，§10.4）。
  - N2：不做 JEV 全面 auto-adopt；M4 不新增 judgment 呼叫點。
  - N3：不做遠端主機（M8）；monitor transport 不變。
  - N4：不使用 Docker socket。image 不含 docker CLI；容器不掛 `/var/run/docker.sock`；容器內程序不得連到 host dockerd 的 TCP API（D-12）；所有 docker 操作只在 host 腳本與 `thala-installer`（host 端）。
- **M5 項目不提前**：8 張真實 claim、同 repo 3+ claim 並行實跑、C7-A／B／C 的真實 claim 實跑（M4 只有 fixture repo 版）、JEV shadow、first-review quality、direct-subagent benchmark、故障注入十類的量測（M4 只提供注入入口與 fixture）、GitHub 真 token 實跑（L2200）。
- **O-05 預設下不做**：遠端 push、`CreatePullRequest`、`CloseIssue`、PR merge API；`Archive`（計畫未定義）。
- **不做**：service 註冊（A10）；bubblewrap／額外 namespace（L1842 只作 hardening）；cgroup 收容（D-1 取代）；Hippo（O-11）；candidate ref 到期掃描與 JEV 資料集引用查詢（I4）；`CostControlOptionEvaluation`（D8）；細粒度 scope 判定（B8）；submodule（B10）；Windows 多帳號、Windows git filter 殘留（J3、J4）；Windows 真 harness 實跑（J1）不列出關條件，以非阻擋項 W-1 承接（§1.7）；gate runner 擴充（K8）；行為型刻意規避防護（B5 中的行為部分、B7）；release 簽章（L2848 的「簽章」：M4 以 sha256＋操作者核准代替，§9.2）；promotion 作為獨立 claim workflow（O-15）；blue-green 自我升級（L2795）。
- **不新增**：`Persona` 變體（避免重建 `jobs` 表 CHECK，`crates/thala-store/migrations/0001_init.sql:164`）；`SnapshotKind` 變體；`FailureClass`、`LaunchRefusal`、`BlockedReason` 變體（沿用 m3 §1.4 的限制；需要新狀態時改用 daemon 端 dispatch gate 與 doctor）；`GitOperationKind` 變體（ship ref 回收走 cleanup，§10.4）；`budgets.scope` 值（T-11；`budgets` 只 additive 加 `unit_kind` 欄，D-13）。
- **不重建任何既有表**：0005 全部 additive（§9.7）。
- **不改 M1 推導**（`next_step.rs`）：pi 預算不足由 store 端 `pi_dispatchable_remaining` 處理（§7.2）；`HeadMerged` 與 `FallbackTrace` 在 Core 端完成（§10.2、§7.2）。**唯一例外**是 D-23（首選 eligible 排除 pi，以及排除後空集合進 API lane），列 §13.6 第 1 列，編排者已授權（2026-10-15）；其他非改不可者依 m3 §13.2 停下請編排者授權。

### 1.5 資源未到位時的出關矩陣（明確標示）

| 資源 | 缺席時無法達成 | 缺席時仍可交付 | 出關報告寫法（A 稿 §1.5） |
|---|---|---|---|
| O-01 pi（執行檔、端點、key、API budget 金額） | X4 的 pi 部分（因此 X4 整條）；X7 整條；X1 的「C5 全通」（只能宣告 codex／claude）；S1 的 image 完整性（缺 pi） | pi 出貨表、adapter、fake pi、fallback 與 budget 邏輯、X5／X7 的 fake 部分；其餘 X 不受影響 | X4、X7 寫「實作完成、缺實證」；X1 寫「C5：codex／claude 路徑全通，pi 路徑缺實證」；X5 寫「fake 證明成立，實機列缺 pi」 |
| O-02 agy 執行檔來源與 sha256 | X4 的 agy 部分（image 內沒有 agy 就無法 discover） | 若 owner 同意從本機已安裝檔複製（記 sha256；SP1 §1 已記本機檔 sha256 前後綴），可在編排者本機 image 內取得；CI image 一律用 fake agy | X4 的 agy 列寫「版本與安裝已實證、登入狀態未知（誠實回報）」或「缺 image 來源」 |
| O-06 GitHub token | 無（X8 以 fake gh 驗證；真 token 屬 M5 L2200） | 全部 | X8 寫「機制以 fake gh 證明；真 token 屬 M5」 |
| O-10 憑證供應確認 | X5、X3 的容器實機證據（若 owner 不允許容器使用與 host 相同帳號） | fake 部分 | 對應實機列寫「缺實證」 |
| O-26 真實 harness 付費實跑核可（C 稿 O-22） | X1 的 C5 實機、X4 實機、UID 分離下的 E4 重做 | CI 可跑的全部 fake 版 | 同上 |
| 編排者本機真實憑證 | X1 的 C5 實機、X4、X5 的實機列 | CI 可跑的全部 fake 版 | 同上 |
| Windows 主機與真實憑證（W-1，§1.7） | 無（W-1 不是出關條件） | 全部 X | 出關報告 W-1 段寫「已完成」並附五項證據，或「未完成，列 M6 前置條件」 |

### 1.6 操作者旅程（C 稿 §1.0 移植；每條在 §3.7 有逐步命令、成功訊號與失敗回復）

M4 交付的是「owner 在一台 WSL2 主機上，用一組 host 命令就能建置、啟動、餵資料、監看、升級、取代並回復的單一 Thala 容器」。旅程中的每個行為都對應到後續章節的機制與 §12 的 fixture。

| # | 旅程 | 操作者入口 | 成功時看到什麼 | 出事時怎麼回復 | 機制 |
|---|---|---|---|---|---|
| J1 | 建置 image | `thala-ctl build` | 首行 `OK`；image label 含 source tree、內建 release id、各 harness 版本 | 工作樹不乾淨、vendor sha256 不符 → `REFUSED`（退出 3） | §3.2 |
| J2 | 首次啟動 | `thala-ctl preflight`、`thala-ctl up --fresh`、`thala-ctl seed-repo <url>`、`thala-ctl exec intake open` | `thala-ctl health` 退出 0；`status --runtime` 顯示 UID 分離、派工閘門開、intake 開 | 布局或容器檢查失敗 → daemon 拒絕啟動並寫原因 → `thala-ctl exec-root admin init-layout --repair` → `thala-ctl reload` | §5.2、§8.2 |
| J3 | 供應／撤銷憑證 | `thala-ctl sync-creds`；`thala-ctl sync-creds --remove <harness>` | 30 秒內 status 顯示 agent 可用／不可用與原因 | `thala-ctl exec refresh --agents` 立即重盤；doctor `CredentialSourceMissing` | §6.2、§8.4 |
| J4 | 供應／更新 skills | `thala-ctl sync-skills` | 60 秒內 status 的 skill 清單 digest 與 generation 更新 | 半套世代 → doctor `SkillGenerationIncomplete`；`thala-ctl exec refresh --skills` | §6.5 |
| J5 | 主 agent 日常 | `thala-ctl exec submit／status／decide／cancel` | 與 M3 相同，另含 fallback 說明與成本摘要 | M3 既有回復路徑 | §7.2、§7.6 |
| J6 | 健康與監看 | `thala-ctl health`、`thala-ctl exec status --runtime`、`thala-ctl logs` | init 狀態、daemon 重啟次數、閘門、release、schema、刷新鮮度、磁碟、API budget | 依 §3.8 故障排除矩陣 | §3.9 |
| J7 | doctor 與磁碟告警 | `thala-ctl doctor` | 容器內 doctor＋host 端補充（`docker system df`） | warn：清理建議；critical：launch 自動暫停、空間恢復後自動重開 | §11.2 |
| J8 | image 升級 | `thala-ctl upgrade-image <tag>` | drain → 0 active → 換容器 → reconcile → 內建 release 採用 → doctor → 閘門重開 | 任一步失敗停在閘門關閉、舊 volume 不動；`thala-ctl rollback-image <old-tag>` | §5.7、§9.6 |
| J9 | Core hot release | `thala-ctl exec release install …`、`thala-ctl exec release promote …` | 相容 → 熱切且 job 不斷；需 migration → `REFUSED` 並提示 drain | 新 Core 起不來 → daemon 自動切回並 doctor `ReleaseRolledBack`；migration 失敗 → 還原備份 | §9.4 |
| J10 | 設定變更 | 編輯 host 端 `daemon.json`，`thala-ctl reload` | daemon 重啟、runtime instance 不變、job 不斷 | 新設定無效 → `reload` 先驗設定並 `REFUSED`；已套用者 daemon 拒絕啟動 → thala-init backoff → 改回後 `reload` | §5.1 |
| J11 | C9 取代 | `thala-ctl replace --legacy fixture …`（包裝 host 端 `thala-installer`） | 十七步逐步 Done；刪除只在第二次掃描全 0 後發生 | 刪除前任何失敗 → 保留全部 legacy 資料並停止；`thala-installer abort` 解除 fence；中斷後 `resume --recover` | §11.1 |
| J12 | 故障排除 | `thala-ctl health`、`thala-ctl exec doctor`、`thala-ctl exec drain status` | 每個 unhealthy 狀態都有具名原因 | §3.8 的逐列回復命令 | §3.8 |

### 1.7 M3 承接的非阻擋項（不是出關條件；編排者裁決 2026-10-15，astra r1 後）

| 項 | 來源 | 驗收 | owner | 時程 | 落點 |
|---|---|---|---|---|---|
| W-1 | Windows 真 harness 實跑：M3 出關報告 §8 第 10、13 項（`docs/m3-exit-report.md:178`、`:181`）交給 M4；O-08 | 在 Windows 主機（非容器、非 WSL）以真實 codex、claude 各跑至少一個真實 job，比照 M3 E4 的五項證據（exit §5）：(1) 出貨表值；(2) materialized＝skills_after 且 `skill_list_digest` 等於 pinned 快照；(3) `used_skills_json` 與 `skill_usage_reported`；(4) job id／attempt／選定與觀測 model／outcome；(5) `thala status` 的 skill 清單與「新增 skill 後下一個 job 不重啟即可見」。紀錄去識別（不含帳號識別、nonce），寫入 `docs/m4-exit-report.md` 的 W-1 段。**Windows CI 綠不能取代本項** | 編排者 | M4 出關報告前完成；未完成則出關報告明列「W-1 未完成，列為 M6 前置條件」 | §1.5、§14.1 O-08、§14.3、§14.7、§16 第 13 項 |

- W-1 不影響 X1～X9 的判定，也不計入 §12 的 fixture 總數（它是證據紀錄，不是測試）。真實 job 的次數受 O-26 的付費實跑上限約束。

---
## 2. 威脅模型與信任邊界

### 2.1 主體（principal）

| 主體 | 身分 | 信任 | 說明 |
|---|---|---|---|
| P-HOST | host 使用者、host 腳本、`docker exec`（容器內 root） | 完全信任 | 唯一能操作 docker 的一方（N4）；操作入口一律 `thala-ctl`（D-19）；`thala` CLI 經 `docker exec --user thala-core -e THALA_CONFIG=…` 以 Core UID 執行，只有白名單子命令經 `thala-ctl exec-root` 以 root 執行（D-20、O-17） |
| P-INIT | tini（PID 1）、thala-init（root） | 完全信任、極小 | 不碰 state、不碰 job（L1756） |
| P-DAEMON | thala-daemon（root，`--cap-drop=ALL` 後只加回 SP1 §4.3 實測的六項，§3.6） | 信任 | 切 UID、管理 process tree、materialize 憑證、安裝 release（L1783、L1791）；不做 workflow／選模／evidence（L1868） |
| P-CORE | core UID | 信任，但不持 secret | 擁有 `/state`（L1777）；不持任何 provider 或 forge secret（L1787、Z31） |
| P-JOB | planner／builder／reviewer UID 池（逐 attempt 租約，D-1；UID 會被後續 attempt 重用） | 不信任（agent 輸出） | 只能寫自己的 worktree、HOME、TMPDIR、自己 attempt 的 object 目錄（D-2）；共用 object store 唯讀 |
| P-CAND | candidate-test UID 池（逐 attempt 租約） | 不信任（候選程式） | 執行 gate 與候選 binary；看不到 production state、socket、release 寫入區、任何憑證（L1903、L1946、L1948） |
| P-PROBE | release-probe UID（固定一個，不屬任何池、不綁 job） | 不信任（未核准 binary） | 只執行未核准 release 的 `thala-core --release-manifest`（D-20）：空環境、rlimit、10 秒逾時、一次只跑一個；探測前後以 UID 掃描回收（§9.4；對抗審查 failure-2） |
| P-DISC | discovery UID | 半信任 | 執行 harness 的免費命令；暫存 HOME 內有憑證副本，每次盤點後刪除 |
| P-FORGE | forge UID | 半信任 | 只執行 `gh`；token 只在此程序環境（D-4） |
| 外部 | provider、GitHub、host dockerd | 不在信任範圍 | 回應可能壞掉、限流、失效 |

### 2.2 資產與存取矩陣（R＝讀，W＝寫，—＝不可；容器模式）

| 資產 | P-DAEMON | P-CORE | P-JOB | P-CAND | P-PROBE | P-DISC | P-FORGE |
|---|---|---|---|---|---|---|---|
| `/state`（SQLite、備份、`core-runtime.json`、monitor socket） | RW（root） | RW（擁有者，0700） | — | — | — | — | — |
| `/releases/build-*`（唯讀 release） | RW（安裝時） | R | R | R | R | — | — |
| `/releases/.staging-*`（安裝中） | RW | — | — | — | 只能執行被探測的那個檔 | — | — |
| `/releases/current` | W（原子切換） | R | R | R | R | — | — |
| `/run/thala/cred`（憑證 tmpfs 快取，root 0700） | RW | — | — | — | — | — | — |
| job HOME 內授予的憑證檔 | W（建立／刪除） | — | 只有自己 attempt 的（0600） | —（不授予） | — | — | — |
| forge token | R（讀檔交給子程序） | — | — | — | — | — | 只在子程序環境 |
| `/git` 共用 refs、`packed-refs`、config、hooks、`worktrees/` 登記 | R | RW | R | R | — | — | — |
| `/git` 共用 `objects/`（core:core，目錄 0755、檔案 0444） | R | RW（唯一寫者） | R | R | — | — | — |
| attempt object 目錄 `/claim/attempt-objects/<job>@<attempt>`（租約 UID:core 2750） | RW（建立、刪除） | R（收取匯入） | 只有自己 attempt 的 RW | 只有自己 attempt 的 RW | — | — | — |
| TMPDIR `/claim/tmp/<job>@<attempt>`、`/claim/candidate-test/<job>@<attempt>/`（租約 UID 0700） | RW（建立；租約釋放前刪除，§8.1 條件 (4)） | — | 只有自己 attempt 的 RW | 只有自己 attempt 的 RW | — | — | — |
| 匯入 quarantine `/git/.thala-import/<job>@<attempt>`（core 0700） | RW（只在啟動時清殘留） | RW（唯一使用者） | — | — | — | — | — |
| runtime envelope（`launch.json` 等，root:core 0750） | RW | R | 只持 stdout／stderr fd | 同左 | — | — | — |
| skill cache／materialized mount | RW | RW（cache） | R（自己的 mount） | R（自己的 mount） | — | — | — |
| `/tmp`、`/dev/shm`、`/dev/mqueue`（容器內僅有的 1777 位置）與 SysV IPC | RW（租約釋放前清除該 UID 的檔案；IPC 由 daemon 降權成該 UID 後 `ipcrm`，SP3 §1.5） | RW | RW（自己的檔） | RW（自己的檔） | RW（自己的檔） | RW | RW |
| host docker API（socket 與 TCP） | — | — | — | — | — | — | — |

### 2.3 防與不防
- **防（以權限結構保證，並有故障 fixture）**：candidate 讀寫 production state、socket、release 寫入區（X3）；job 讀他 attempt 的 HOME、worktree、憑證（不同 UID）；job 寫入或替換共用 object store（共用 store 只有 Core 能寫，D-2）；同一租約 UID 的後續 attempt 讀寫前一 attempt 的 object 目錄與殘留檔（租約釋放條件 (5)(6)，§8.1）；job 預先植入同名毀損物件讓受測內容與審查內容不同（Core 以 `index-pack --strict` 由內容重算物件名稱，§8.5）；未核准 release 的 manifest 探測觸及他 job（release-probe UID，§9.4）；job 寫共用 refs、worktree 登記、config、hooks（沿用 m3 §6.9.4，容器內重驗）；逃出 process tree 的程序讓「真死」誤判（D-1）；同 attempt 憑證在 attempt 結束後仍可讀（撤銷）；靜默退回同 UID（D-8）；release 檔在核准後被換（L1942）；attempt 內刷新 token 未被察覺（D-22，偵測而非防止）；attempt object 目錄內的 `info/alternates`、symlink、FIFO 把他 attempt 的物件帶進共用 store 或卡死 Core（匯入前 lstat 驗證與逾時，§8.5；SP3 §1.4）；skill 目錄樹內部 symlink 把 entry 外的內容帶進快取與 job（同步只對 entry 解一層參照，§6.5）。
- **偵測並停派工（不是結構保證；astra r1 #5）**：容器內連 host docker API（D-12）。結構上保證的只有「不掛 docker.sock、image 不含 docker CLI」；TCP 可達性取決於 host 設定（SP3 §2 實測本機 dockerd 只綁 `127.0.0.1:2375`、預設 bridge 容器不可達）。daemon 在啟動時與之後每 300 秒探測，可連即開 `DockerApiReachable` gate：**只停止新 launch，已在執行的 job 的網路權限不變**，偵測延遲最長 300 秒。doctor 與 `thala health` 的處置文字要求 owner 先 `thala-ctl exec drain --wait`（等 job 結束）或 `thala-ctl down --crash`（終止 job），再於 host 關閉監聽。若 owner 以 `docker_api_reachable_ack` 啟動，或出關證據取得期間 `DockerApiReachable` gate 曾開啟，X3 判未完成（D-12、§1.3）。需要結構隔離（host 防火牆或 network namespace）時另由 owner 裁決（O-30）。
- **不防（威脅模型 B，記入 §16）**：容器逃逸與 kernel 漏洞；host root；harness 執行檔本身被植入（只以版本與 digest 鎖定降低）；job 經網路外洩自己 attempt 拿到的憑證（最小化只能縮小範圍）；同一 attempt 內的改檔後復原、偽造 `__file__`、改寫 filter 腳本等行為型規避（m3 §1.0 列舉，D-1／D-2 消除者除外）；provider 端 token 輪換造成的失效（只能偵測並進 doctor，§8.4）；容器經 bridge 網路連到 host 上綁 `0.0.0.0` 的其他服務（SP3 §2 實測 22、3003 可達；限制屬 host 防火牆，§16 第 27 項）。
- **與 M3 的差異**：M3 列為「不防」的「同 UID 的其他 job 預先持有產物的可寫 fd」與「共用 `objects/` 的 loose object 替換」，在 D-1／D-2 下變成結構不可能，**前提**是：(a) 共用 object store 對所有 job UID 唯讀；(b) job 寫入的物件只經 Core 的嚴格匯入進入共用 store；(c) 租約 UID 釋放前該 attempt 的全部可寫路徑（job HOME、TMPDIR、candidate-test 目錄、attempt object 目錄）與 `/tmp`、`/dev/shm`、`/dev/mqueue` 殘留檔、SysV IPC 物件已清除（§8.1 條件 (4)～(6)；astra r1 #4、SP3 §1.5）；(d) 匯入前的 lstat 驗證拒絕 `info/*alternates*`、symlink、FIFO 與非預期名稱，且只在租約 UID 已無存活行程後匯入（§8.5；SP3 §1.4）。四者任一被放寬，此保證即失效（對抗審查 coverage-1、failure-1）；fixture 見 §8.8 的 F-ISO4、F-ISO12、F-ISO13、F-ISO15～F-ISO17、F-ISO19、F-ISO20。

### 2.4 信任邊界上的資料流規則
1. secret 只在三處出現：host 唯讀來源目錄、`/run/thala/cred` 快取、job HOME 內授予的檔案（與 forge 子程序的環境）。`launch.json`、`runtime.json`、SQLite、derived view、log 一律不得含 secret（L1028、L1535）；以 fixture 掃描 bytes 驗證（`s17_1_pi_key_never_in_launch_json_or_sqlite`、`s17c_5_credential_bytes_absent_from_state_and_envelope`）。
2. 不信任主體的輸出只經 Core 驗收路徑進入狀態（沿用 m3：terminal 由 wrapper 寫、身分由 Core 組成）。
3. 外部回應（provider、GitHub）先解析、驗證、再寫 snapshot；解析失敗的回應不寫入，已寫入的壞列走 `isolate_snapshot`（沿用 m3 §11.5 F-C6-3）。

---

## 3. 拓樸

### 3.1 process 樹

```text
PID 1   tini -s                        （root；subreaper；主 child 結束即退出；不加 -g）
└─ thala-init                          （root；不設 subreaper；只 waitpid 自己的 daemon）
   └─ thala-daemon                     （root，最小 capabilities；自設 PR_SET_CHILD_SUBREAPER）
      ├─ thala-core                    （core UID；執行檔＝/releases/current/thala-core）
      ├─ wrapper（root）→ job shell     （租約 UID；新 session；harness process tree）
      ├─ wrapper（root）→ gate／候選    （candidate-test 租約 UID；新 session）
      ├─ discovery 子程序               （discovery UID；暫存 HOME）
      ├─ release-probe 子程序           （release-probe UID；空環境、rlimit、10 秒逾時；只跑 --release-manifest）
      └─ forge 子程序 gh                （forge UID；token 只在環境）
```

- daemon 自設 subreaper（`crates/thala-daemon/src/platform/unix.rs:273`），所以 wrapper 死後的孫程序歸 daemon；daemon 死後，其子孫歸最近的 subreaper 祖先——thala-init 不是 subreaper，因此歸 tini（PID 1）收割（L1756「job 的 orphan 由 PID 1 的 subreaper 收割」）。thala-init 若設 subreaper，會收到 job 的孤兒並可能把 job 退出誤判成 daemon 退出，故**禁止**（F-INIT5）。
- daemon 的父程序必須是 thala-init、不得是 PID 1（L290）：`s17c_1_daemon_not_direct_child_of_pid1`。
- daemon 不靠 waitpid 判 job 退出（L1756）：退出碼由 terminal.json 記錄（沿用 m3 §6.2）。
- **實證**（SP1 §4.1，shell 原型 init）：daemon 被 SIGKILL 後 Core（PPID 變 1）與 job 存活，新 daemon 1 秒後起、沿用既有 Core（Core lock）、runtime instance 不變；無 init 層時 daemon 一死容器即退出。限制：SP1 的模擬 job 是 `docker exec` 起的孤兒，不是 daemon 後代，後代路徑由 F-C8B1 在 WP14 驗。

### 3.2 image（多階段；Dockerfile 在 `docker/Dockerfile`）

| 層 | 內容 | 鎖定方式 | 故障考量 |
|---|---|---|---|
| builder | 鎖版 Rust（O-12：1.96.1）；`cargo build --release --locked`；建置時以環境變數 `THALA_BUILD_SOURCE_TREE` 注入 source tree id（build.rs 只讀環境變數、不呼叫 git） | `rust-toolchain.toml` 改鎖版；`Cargo.lock` | 未注入或工作樹不乾淨 → build id 為 `unknown`，不得作為 release 安裝（§9.2） |
| runtime 基底 | Ubuntu 24.04，以 digest 釘住 | digest | — |
| 系統套件 | tini、git（≥2.38，M3 CI 門檻）、procps（`/bin/kill`，A8）、ca-certificates、gh | apt 版本＋基底 digest；gh 以官方 release tarball＋sha256 | 建置時斷言 `/bin/kill`、`git --version ≥ 2.38`、`tini --version` 存在（F-IMG2） |
| Rust toolchain（runtime） | `/opt/rust`（RUSTUP_HOME、共用 CARGO_HOME registry 快取唯讀），root 0755 | 同 builder 版本 | 候選自建需要（L1912）；全域可讀（A7） |
| node＋harness | node 22（tarball＋sha256）；`@openai/codex@0.162.1`、`@anthropic-ai/claude-code@2.1.300` 以 `docker/harness/package-lock.json` 的 integrity 安裝到 `/opt/harness` | lockfile integrity | 版本與本機現況一致（sweep-env §1）；codex 與 E4 時的 0.161.0 不同，WP14 在容器內重做 E4 證據（O-12） |
| agy | `/opt/harness/bin/agy`，來源依 O-02 | sha256 | CI image 以 build arg 不含 agy，改用 fake agy |
| pi | 依 O-01 | 待定 | 缺席時 image 不完整（§1.5） |
| Thala | `/opt/thala/bin/{thala-init,thala-daemon,thala-core,thala,thala-installer}`；`/opt/thala/builtin-release/manifest.json` | 由 builder 產生；manifest 內含 binary sha256 | image 內建 release 規則（§9.6） |
| 版本表 | `/opt/thala/harness-versions.json`：各 harness 預期的 `--version` 輸出 | 建置時由實際執行 `--version` 產生 | X4「正確 discover」的比對基準（§6.3） |
| 帳號 | `/etc/passwd`、`/etc/group` 在建置時建立 `thala-core`、discovery、forge、release-probe 與四個租約池的全部 UID，每個 UID 帶同號私有群組（§3.4） | Dockerfile 由 `docker/uids.env` 產生 | 唯讀根下無法 useradd（SP1 §4.4）；池 UID 少建一個，該 UID 的 job 會因無帳號而失敗（F-IMG8） |
| 預設設定 | `/opt/thala/daemon.default.json`：含 `inherited_env.PATH`、`toolchain_executables.node`、容器路徑 | 建置時產生；host 以 `/etc/thala/daemon.json` 覆蓋 | codex 是 `#!/usr/bin/env node` shim，缺這兩項時 `cli_present=false`（SP1 §4.5，`crates/thala-daemon/src/discovery.rs:239` 的 shim 檢查） |

- 不含：docker CLI、Hippo、使用者 `.claude.json`、`config.toml`、任何憑證、canonical skills（O-13）。
- 自動更新：唯讀 rootfs（`--read-only`）與 `/opt` root 擁有是結構保證；另設 harness 已知的停更新環境變數作加強（各 CLI 支援的變數名稱未查證，WP4a-1 實測後記 §14.6）。
- image label：`org.opencontainers.image.revision`＝source tree id、`thala.builtin-release`＝內建 release id、`thala.daemon-protocol`、`thala.schema-range`、`thala.monitor-wire`（`thala-ctl upgrade-image` 預檢用）。
- 大小參考：SP1 §1 的 debug 版 image 1.7 GB（codex 與 node 452 MB 最大、apt 356 MB、debug Thala 三件 325 MB）；prod 與 ci-release image 的 Thala 二進位用 release build（下表），WP4a-1 可評估只裝 node 執行階段。

**image flavor**（D-28；對抗審查 coverage-2、failure-10）：同一個 `docker/Dockerfile`、同一個 builder stage，以 build arg 產生三種 image。

| flavor | Thala 二進位 | harness、gh、pi | 用途 | build arg |
|---|---|---|---|---|
| **prod** | `cargo build --release --locked`，**不帶** test-support | 真實（`docker/harness/package-lock.json`、O-01、O-02） | owner 正式運行；「容器 prod」「容器實機」fixture；F-X0a | 無 |
| **ci-release** | 與 prod **同一 builder 產物**（同一 stage、同一 `THALA_BUILD_SOURCE_TREE`；sha256 相同） | fake 外部執行檔：`thala-fake-harness` 以 `THALA_FAKE_AS` 包成 `codex`／`claude`／`agy`／`pi`，`thala-fake-gh` 作 `gh`；這兩個 test-support bin 以獨立 `CARGO_TARGET_DIR`、`--features test-support --bin <名稱>` 另建，不影響 Thala 二進位 | CI container job 的預設；所有標「容器」的 fixture | `THALA_FAKE_HARNESSES=1` |
| **ci-test** | `--features test-support`（crash point、fixture release、`open_path`、`thala-fake-legacy`） | fake | 只給標「容器 test」的 fixture | `THALA_FAKE_HARNESSES=1`、`THALA_TEST_SUPPORT=1` |

- 每個 Thala 二進位（`thala-daemon`、`thala-core`、`thala`、`thala-installer`）支援 `--build-info`，輸出 JSON 含 `build_flavor`（`release`／`test_support`）與 source tree；test-support build 另含標記字串 `THALA_TEST_SUPPORT_BUILD`（`#[cfg(feature = "test-support")]` 的 `#[used] static`）。release flavor 的 image 內任一 Thala 二進位出現該標記，或 `thala-installer --list-adapters` 列出任何 adapter，F-IMG9 即失敗。
- image label 加 `thala.flavor`（`prod`／`ci-release`／`ci-test`）；`thala-ctl up` 對 `ci-test` 的 image 拒絕以 production 模式啟動（首行 `REFUSED`），只接受 `THALA_CONTAINER_TEST_IMAGE` 指定的測試流程。
- release flavor 的 daemon 拒絕 manifest 為 `build_flavor=test_support` 的 release（`ReleaseIncompatReason::TestSupportBuild`，§9.3；F-REL27），所以 test-support 的 Core 無法經 promotion 進入 release 容器。

### 3.3 volume 與路徑（O-18：以 `/claim` 為準）

| 掛載點 | 型別 | 擁有者／權限 | 內容（對應 `RuntimePaths`，`crates/thala-daemon/src/config.rs:15`） |
|---|---|---|---|
| `/state` | named volume `thala-state` | core:core 0700 | `state.db`（含 -wal／-shm）、`state.db.maint`（維護鎖檔：空檔、與 `state.db` 同擁有者 0600、永不 rename 或刪除；§9.7，astra r3 #1）、`backups/`、`core.lock`、`core-runtime.json`、`daemon-ready.json`、`monitor.sock`、`volume-set.json` |
| `/git` | named volume `thala-git` | 依 m3 §6.9.4 布局，但容器模式的 `objects/` 全部 core:core（目錄 0755、檔案 0444），只有 Core 能寫（D-2） | 受管 repo（`repo_dir`）；`.thala-import/<job>@<attempt>/`（匯入用的 Core 私有 quarantine，core 0700，與共用 store 同一檔案系統，§8.5；SP3 §1.4）；`volume-set.json`（root 0644） |
| `/claim` | named volume `thala-claim` | root:root 0755 | `runtime/`、`worktrees/`、`isolation/`（M3 的隔離區，`isolate_paths` 用，`crates/thala-daemon/src/launch.rs:1747`）、`attempt-objects/<job>@<attempt>`（attempt object 目錄，租約 UID:core 2750，D-2；不放在 `isolation/` 之下以免與隔離區混用）、`job-homes/`、`skill-mounts/`、`skill-cache/`、`candidate-test/`、`release-probe/`（release-probe UID 0700 的暫存 HOME）、`tmp/`、`volume-set.json`；同一檔案系統以保 rename 原子性 |
| `/releases` | named volume `thala-releases` | root:root 0755；`build-*` 目錄 0555、其中 `thala-core` 0555、`manifest.json` 0444（皆 root；§9.2，astra r1 #12）；`.staging-*` 0711 | `build-<id>/{thala-core,manifest.json}`、`current`（相對 symlink）、`.staging-*`（安裝中） |
| `/skills` | host 唯讀 bind（穩定父目錄 `$THALA_HOST_ROOT/skills`，一次建立、永不替換；SP3 §3） | 唯讀 | `gen-<n>/`（含 `.complete`）、`current` → `gen-<n>`（相對 symlink，以 `mv -T` 切換；§6.5） |
| `/run/thala-cred-src` | host 唯讀 bind（穩定父目錄 `$THALA_HOST_ROOT/creds`，一次建立、永不替換；D-3、SP3 §3） | 父目錄 0700 root | `codex/auth.json`、`claude/.credentials.json`、`pi/<key 檔>`、`forge/token` |
| `/etc/thala` | host 唯讀 bind（`$THALA_HOST_ROOT/config`） | 唯讀 | `daemon.json`（J10；缺檔時 daemon 用 image 預設檔） |
| `/run/thala` | tmpfs | root 0755 | `instance-id`、`init-health.json`（§5.1）、`storage-fault.json`（§11.2，儲存故障閂）、`cred/`（root 0700 快取）、`grants/`（授予檔 digest，root 0700，D-22） |
| `/tmp` | tmpfs | 1777 | 只給系統程序；job 一律用 `/claim/tmp/<job>@<attempt>` |

- job HOME＝`/claim/job-homes/<job>@<attempt>`；任何路徑段等於 `.claude` 都在設定載入時拒絕（A6，`s11_6_job_home_path_with_dot_claude_rejected_at_config_load`）。job HOME 之下的 `.claude/.credentials.json` 合法（E4 第 2 次成功配置，exit §5）。
- monitor socket 在 `/state` 內（0700 core）：只有 root（CLI 經 `docker exec`）與 Core UID 能連線；candidate-test 無法觸及（X3）；B6 的 symlink 問題因 job 無法在 `/state` 建立任何路徑而消失。
- `volume-set.json` 見 §5.6。

### 3.4 UID 與群組（預設值，編排者暫定，可設定）

| 名稱 | UID／GID | 用途 |
|---|---|---|
| core | 23003／23003 | Core；與 CI root-mode 一致（`.github/workflows/tests.yml` 建 23001～23003） |
| discovery | 23010 | 免費命令盤點 |
| forge | 23011 | `gh` 子程序 |
| release-probe | 23012／23012 | 未核准 release 的 `--release-manifest` 探測（D-20）；不屬任何租約池、不屬 core 或任何共用群組（對抗審查 failure-2） |
| planner 池 | 24000～24003 | 租約 |
| builder 池 | 24100～24107 | 租約（池大小＝builder 最大並行） |
| reviewer 池 | 24200～24203 | 租約 |
| candidate-test 池 | 24300～24303 | 租約；與其他池相同不屬任何共用群組（共用 objects 對它唯讀是因檔案 0444／目錄 0755，不靠群組） |

**群組規則**（對抗審查 failure-7）：每個 UID 的主群組是**同號私有群組**（gid＝uid），不加入任何輔助群組；降權沿用 `setgroups(0, NULL)` 後 `setgid`、`setuid`（`crates/thala-daemon/src/platform/unix.rs:70`～`:78`），所以 job 程序的 `/proc/self/status` Groups 欄必為空、Gid 欄為租約 UID 的同號群組（F-ISO14）。容器模式下沒有任何資源靠群組授權給 job：共用 objects 由 Core 唯一寫入（D-2）、attempt object 目錄的群組是 core（只為讓 Core 收取時可讀），租約 UID 不在 core 群組。合成稿 v0.2 的 `thala-git`（23004）群組廢止。

**image 烘入**：上表全部 UID（含四個池的每一個 UID）在建置時建立帳號與同號私有群組（SP1 §4.4）；`thala-ctl exec` 以使用者名稱 `thala-core` 執行，數值 UID 由 `docker/uids.env` 決定（預設 23003，與 CI 相同），WP4b 驗收前不凍結（評審三 blocker J3-C4）。

**CI root-mode 對應**（評審一 blocker J1-C3）：現行 `.github/workflows/tests.yml` 的 root 步驟只建 23001（builder）、23002（reviewer）、23003（core）與群組 23003、23004。M4 保留這三個與群組 23003、23004（`thala-test-jobs`，M3 測試的 job 主群組，對應 m3 §6.9.4 L2618 的「`objects/` 對 job 群組可寫」，只供 Local 部署的 M3 測試）不變，另建每池 2 個 UID（24000～24001、24100～24101、24200～24201、24300～24301）、23010、23011、23012，每個帶同號私有群組；容器模式測試由設定讀池範圍（不寫死），所以 CI 的小池與 image 的完整池用同一程式路徑。池耗盡的 fixture（F-ISO6）以池大小 1 的設定執行。

池大小決定各類最大並行；耗盡時 Ready 留在原地、daemon 不 launch、doctor `UidPoolExhausted`（F-ISO6）。容器內不得有 UID 等於 host 憑證檔擁有者的使用者（避免 bind 進來的 0600 檔意外可讀）：啟動檢查 `s17c_5_no_container_uid_matches_cred_source_owner`。

### 3.5 host 腳本 `thala-ctl`（操作者唯一入口；D-19、T-31；C 稿 §3.6 移植，併入 B 稿命令）

`scripts/container/thala-ctl`（bash，`set -euo pipefail`；設定只來自 `$THALA_HOST_ENV` 指向的環境檔，以及 `THALA_HOST_ROOT`、`THALA_IMAGE`、`THALA_CONTAINER`（預設 `thala-runtime`）等環境變數；不含個人路徑，R-21）。子命令實作拆在 `scripts/container/thala-ctl.d/<子命令>.sh`，各包只新增自己的檔（§13.4）。所有子命令有 `--help`；輸出**首行為結論** `OK`／`REFUSED`／`FAILED` 加原因；**退出碼**：0 成功、2 用法錯、3 安全檢查拒絕、4 docker 或容器內命令失敗、5 等待逾時。

| 子命令 | 動作 | 安全檢查（不過即 `REFUSED`，退出 3） | C9 引用 |
|---|---|---|---|
| `build [--tag T]` | 讀 `docker/versions.env`、驗 vendor sha256、`docker build`（注入 `THALA_BUILD_SOURCE_TREE`）、寫 label | 工作樹不乾淨（build id 會是 unknown）；vendor 缺檔或 sha256 不符 | — |
| `preflight` | 以一次性容器（同網路、同 §3.6 參數）探測：host 閘道與 `host.docker.internal` 的 2375／2376、容器內是否有任何 `*.sock`、`/proc` 的 hidepid、CapEff（SP3 §2：本機預期 `OK`） | 可連 docker API 且設定未明示 `docker_api_reachable_ack`；CapEff 不等於六項 | 第 12 步前 |
| `up [--fresh｜--resume-fresh] [--intake-closed] [--installer-run <id>] [--expect-volume-key <key>]` | 先跑 `preflight` 與 `disk-guard`；`--fresh` 建立全新 volume 組（`docker volume create --label thala.installer-run=<id>`；未帶 `--installer-run` 時 label 值為 `manual-<unix 時間>`）；以 §3.6 固定參數 `docker run`（容器帶同一 label）；等 healthy（預設 120 秒）；成功首行 `OK container=<名稱> volume_set=<key>`。`--resume-fresh`（D-29）：缺的 volume 以同一 label 建立、既有者沿用；容器已存在且 image id 相同 → `docker start`（已在執行則只等 healthy） | 容器已存在（`--resume-fresh` 的同 label、同 image 例外）；`--fresh` 時任一同名 volume 已存在；`--resume-fresh` 時任一既有同名 volume 或容器的 `thala.installer-run` label 不等於 `--installer-run`，或帶 `--expect-volume-key` 而 `/git/volume-set.json` 的 key 不符；image label `thala.flavor=ci-test`（§3.2）；`THALA_HOST_ROOT` 在 9p（`/mnt/<磁碟>`）上 | 第 12a 步 |
| `down [--crash]` | 預設（D-19；astra r1 #13）：(1) `exec drain --reason down` 開持久 `Drain` gate（origin＝down，detail 記本次 runtime instance id 與呼叫者；已有開著的 `Drain` gate 時不另開，記為「非本次開啟」）；(2) gate 生效**之後**才讀 `exec drain status --json`，`active_jobs > 0` 或 `pending_git_operations > 0` 即拒絕，且只在 gate 是本次開的時候以 `exec drain --reopen --reason down` 還原；(3) 通過才 `docker stop -t 60`，gate 保持開啟，由下次容器啟動後的 daemon 依 §5.7 自動關閉；`docker stop` 失敗（退出 4）時同 (2) 還原。daemon 已通過預檢、尚未 `begin_launch` 的在途 launch 由 `begin_launch` 交易內的 gate 重檢處理（§5.7；astra r2 #4）：gate 先提交即不 launch，`launch_pending` 先提交則 (2) 的 status 計入 active 而拒絕。daemon 未就緒、無法開 gate 時只能 `--crash`（§3.8） | 有 active job 或 pending git 且未帶 `--crash`；`ReleaseSwitch` gate 開啟中（`drain` 被拒，等 promotion 結束）；帶 `--crash` 時首行寫明「將以 C8-C 語意處理執行中 job」並記錄 | — |
| `restart [--crash]` | `down` 後 `up` | 同 `down` | — |
| `reload` | 先在容器內 `thala admin check-config` 驗新設定，再送 SIGHUP（tini 轉給 thala-init，D-11） | 新設定不合法 | 第 12b 步 |
| `init-reset` | 送 SIGHUP（不驗設定；用於 `restarts_exhausted`） | — | — |
| `exec <thala 參數…>` | `docker exec --user thala-core -e THALA_CONFIG=/etc/thala/daemon.json $THALA_CONTAINER thala …`（SP1 §3：docker exec 不繼承 PID 1 環境） | — | 第 13～16 步 |
| `exec-root <thala 參數…>` | 以 root 執行 | 白名單外子命令（白名單：`admin init-layout --repair`、`volume adopt`） | — |
| `health` | `docker inspect` 健康狀態＋`exec health` | — | 第 12c、13 步 |
| `logs [--since D]` | `docker logs` | — | — |
| `sync-creds [--harness H]… [--remove H]` | 把 host 上出貨表列出的憑證檔、pi key、forge token 寫到掛載的穩定父目錄 `$THALA_HOST_ROOT/creds` 內：先寫**同目錄**暫存檔再 `mv -f`（原子、容器可見）；`--remove` 以 `unlink` 刪除（容器可見）；**不得**對該目錄或其上層做 `rm -r`＋`mkdir` 或 rename 替換（容器會釘住舊目錄，之後的更新都看不到；SP3 §3） | 只複製出貨表列出的檔名；不複製 `.claude.json`、`config.toml`；父目錄已掛載後拒絕重建 | — |
| `sync-skills [--src DIR]` | 對 canonical store 的每個 entry（直接子項）只解**一層**參照（D-34；astra r1 #2）：entry 是 symlink 時以 `readlink -f` 取目標目錄，以 `rsync -a`（**不得** `-L`／`--copy-links`）把目標內容複製到 `gen-<n>/<name>/`，目錄樹內部的 symlink 原樣保留（連結字串不改），交給 Core 以 m3 §9.2 的掃描器判定；懸空 entry 在 `gen-<n>` 留一個指向世代內不存在路徑的相對 symlink（`<name> -> .missing/<name>`），讓清單照實報 `DanglingSymlink`；寫 `.complete`；以 `ln -s gen-<n> current.tmp && mv -T current.tmp current` 原子切換（相對 symlink）；保留最近 3 代；只在掛載的穩定父目錄 `$THALA_HOST_ROOT/skills` 內操作，不替換它本身（SP3 §3） | 來源不存在；任一 entry 的複製失敗（該世代不寫 `.complete`、不切換） | — |
| `seed-repo <url｜bundle> [--if-same]` | 以一次性容器在 `/git` volume 內 clone 受管 repo，交 daemon 布局初始化 | `/git/<repo>` 已存在（帶 `--if-same` 且既有 repo 的 HEAD 等於來源 HEAD 時視為已完成、退出 0，供續做冪等，D-29） | 第 12b 步 |
| `volume-key` | 以一次性容器唯讀掛 `thala-git`，印出 `/git/volume-set.json` 的 key 與 `state`（§5.6） | volume 不存在 | 第 12a 步 |
| `doctor` | 先跑 `disk-guard`；`exec doctor`＋host 端 `docker system df` 與 `THALA_HOST_DISK_PATHS` 各路徑可用量 | — | — |
| `disk-guard` | 讀 `THALA_HOST_DISK_PATHS`（預設含 Windows 系統磁碟的 9p 掛載點與 `docker info` 的 Docker Root Dir）各路徑的 `statvfs` 可用量；任一低於 `THALA_HOST_DISK_CRITICAL_GIB`（預設 100，對齊 owner 的 WSL handoff 規則）→ 容器在執行時 `exec drain --reason host-disk` 開 `HostDiskLow` gate；全部回到門檻＋20 GiB 以上且該 gate 開著 → `exec drain --reopen --reason host-disk`（只關這個 gate）。`up`、`build`、`upgrade-image`、`sync-creds`、`sync-skills`、`doctor` 先自動執行；owner 可另以 host 排程（cron 或 Windows 工作排程器）定期執行（O-29；對抗審查 failure-9） | 任一路徑低於門檻（首行 `REFUSED`，退出 3；被其他子命令呼叫時該子命令也拒絕） | — |
| `restore-backup <檔名> [--accept-loss]` | 容器必須已停止；以一次性容器（目前 image、`--user thala-core`、只掛 `thala-state`）執行 `thala volume restore-backup`（D-26、D-27）。這是**手動還原入口**（§9.5；astra r3 #2）：不帶 promotion id、不檢查現役 promotion 狀態；先取維護排他鎖，再比較與還原，在還原複本內終結快照的 promotion 並寫一列 `manual_restore` 紀錄 | 容器在執行；維護排他鎖 30 秒內取不到（另有一次性容器或工具開著 `state.db`）；比較出現役 DB 的 `sequence` 最大值或 claim 數大於備份而未帶 `--accept-loss`（先列出將丟失的 seq 範圍、claim 數與最多 50 個 claim id） | — |
| `upgrade-image <tag>` | J8 全流程（§3.7）；前一 image tag 與預定備份名稱記在 host 端狀態檔 | 新 image label 的 `daemon_protocol` 與現役不同時仍可升級，但流程強制含 drain | — |
| `rollback-image <tag> [--accept-loss]` | 以舊 tag 重跑換容器步驟；必要時經 `restore-backup`（手動還原入口，現役 promotion 為 `healthy` 或 `switched` 都不影響；§9.5，astra r3 #2）放回升級前備份（Core UID，D-26） | 舊 image 的 schema 範圍不含現役 DB 且無對應備份（L1824）；需要還原備份而 `restore-backup` 的比較出現差異且未帶 `--accept-loss`（D-27；對抗審查 failure-6） | — |
| `replace …` | 包裝 host 端 `thala-installer`（§11.1） | 只接受 `--legacy fixture`（O-03） | 全部 |

- `upgrade-image`、`rollback-image` 只在 drain 成功後才 stop；帶 `--force` 時等同 `down --crash` 並記錄。
- **子命令一致性**：§11.1 第 12～16 步只引用本表「C9 引用」欄標示的子命令（評審一 blocker J1-A2、J1-C4 的處置）；F-CTL2 以各子命令 `--help` 列舉與本表比對。

### 3.6 容器參數（`thala-ctl up` 固定使用）
- `--read-only`；tmpfs：`/run/thala`、`/tmp`（1777；Core 在內建立隔離 git 環境，SP1 §4.4）。
- `--cap-drop=ALL`，加回 SP1 §4.3 實測的六項：`DAC_OVERRIDE`、`SETUID`、`SETGID`、`CHOWN`、`FOWNER`、`KILL`（逐項移除皆有失敗證據；`KILL` 啟動不需要，但跨 UID 取消與 UID 租約回收需要，SP2 §3(d)）；`--security-opt no-new-privileges`（setuid 檔在 exec 時不提權，阻止 job 以 setuid binary 逃出 UID 比對，SP2 §3(c) 列的殘餘風險之一）。不加 SYS_PTRACE、DAC_READ_SEARCH、SYS_ADMIN、SETPCAP。不得 `--privileged`、不得 `--pid=host`、不得掛 `/var/run/docker.sock`、不得掛 host `$HOME`（L1791）。
- `/proc` 不得 hidepid（F5；SP1 §4.2 確認 Docker 預設不設）；inspect 與 UID 掃描只讀 `/proc/<pid>/{stat,status,cmdline}`，不依賴 `cwd`、`exe`、`fd`、`environ`。
- daemon 以 root 讀寫 Core UID 擁有的 `/state`（0700）靠 `CAP_DAC_OVERRIDE`（SP1 §4.3：沒有它的 root 連 `ls /state` 都失敗）；m3 §6.9.3 的 seteuid 方案不採用。
- `--pids-limit`（預設 4096，編排者暫定）與 `--memory`（owner 設定）作外層保險，只限整個容器（SP2 §2）。
- 網路：使用者自訂 bridge；容器內連 host 閘道的 2375／2376 必須失敗（D-12）。SP3 §2 實測（預設 bridge）：本機 dockerd 只監聽 `127.0.0.1:2375`，容器連 `172.17.0.1`、`host.docker.internal`、127.0.0.1 的 2375／2376 皆立即被拒，容器內沒有任何 docker.sock，`docker info` 無 TCP 警告；使用者自訂 bridge 未實測（轉發語意預期相同，由 F-IMG1 在 WP4a-1 確認）。容器出站網路可達 host 上綁 `0.0.0.0` 的服務（實測 22、3003），屬已知暴露面，限制由 host 防火牆處理（§16 第 27 項）。daemon 在啟動時與之後每 300 秒（隨 doctor 週期）探測：預設路由閘道（`/proc/net/route`）與 `host.docker.internal`（可解析時）的 TCP 2375／2376（各 1 秒逾時），以及 `/var/run/docker.sock`、`/run/docker.sock` 是否存在；執行中變成可連且未設 ack → 開 `DockerApiReachable` gate（只停止新 launch，不影響已在執行的 job，§2.3）、doctor error（處置文字提示先 drain 或 `down --crash`）、`thala health` 退出 1；連續兩個週期不可連後 daemon 自動關閉該 gate（對抗審查 failure-13）。可連時的處置順序：(1) owner 關閉 dockerd 的 TCP 監聽，或改綁 127.0.0.1（bridge 網路內的容器連不到 host loopback；本機目前即是此狀態，SP3 §2），或加 host 防火牆規則；(2) 都不做時，owner 可在 `daemon.json` 設 `docker_api_reachable_ack=true` 明示接受，daemon 才會啟動，但 doctor 常駐 error `DockerApiReachable`，出關報告 X3 判「未完成」（O-16）。
- `--restart unless-stopped`：崩潰後由 docker 重啟＝C8-C 語意。
- log：json-file，`max-size=50m`、`max-file=5`（I2）。
- HEALTHCHECK：`thala health --quiet`（§5.3；只把退出碼 1 視為 unhealthy）。

### 3.7 操作者劇本（runbook；C 稿 §3.7 移植，改用合成稿命令；每步列成功訊號與失敗回復）

**J1 建置**：`thala-ctl build` → 成功訊號：首行 `OK image=<tag> source=<tree> release=<build-id>`。失敗：工作樹不乾淨 → 提交後重跑；vendor 缺檔 → 依 `docker/vendor/README.md` 取得（agy 依 O-02、pi 依 O-01；pi 缺席時 X4、X7 未完成，§1.5）。

**J2 首次啟動**：
1. host 準備 `$THALA_HOST_ROOT/{creds,skills,config}`；複製 `docker/daemon.container.json` 為 `config/daemon.json` 並填 `repo_id`、`api_profiles`、`forge`（可留空）。
2. `thala-ctl sync-creds --harness codex --harness claude`；`thala-ctl sync-skills`。
3. `thala-ctl preflight` → `OK`（docker API 不可達、`/proc` 無 hidepid、CapEff 為六項）。
4. `thala-ctl up --fresh` → daemon 依 §5.2、§5.6 寫入四份 `volume-set.json`（`state=initializing`）、布局、以 Core UID 執行 `thala-core --init` 在同一交易建 DB、`IntakeClosed` gate 與 `volume_identity`、補記 release、最後把四份標成 `complete`，等到 healthy。
5. `thala-ctl seed-repo <url>` → `thala-ctl reload`（daemon 依 §8.2 套用受管 repo 布局）。
6. 驗收：`thala-ctl exec status --runtime` 顯示 `isolation=uid_separated`、派工閘門開、intake 關、四個 harness 的 discover 結果、skill generation；`thala-ctl doctor` 無 error。
7. `thala-ctl exec intake open`（非 C9 的 RC 安裝由操作者開；C9 由第 16 步開）。
- 失敗回復：啟動被拒 → `thala-ctl logs` 看原因 → 布局問題 `thala-ctl exec-root admin init-layout --repair` → `thala-ctl reload`；docker API 可達 → 依 §3.6 處置後重跑 `preflight`。

**J3 憑證**：供應＝`sync-creds`；撤銷＝`sync-creds --remove claude`。daemon 每 30 秒 `stat` 來源目錄，變更即更新 tmpfs 快取並排入該 harness 的 discovery；status 下一輪顯示 `claude: unavailable（憑證不存在）`。不想等就 `thala-ctl exec refresh --agents`。token 失效 → host 重新登入後再 `sync-creds`。

**J4 skills**：`sync-skills` 後 Core 在 60 秒內掃到新 generation；status 顯示新 digest 與 generation；下一個形成的 ReadyJob 即 pin 新清單（X6）。壞 skill 列在 status 與 doctor，不進清單（L856）。

**J5 日常**：`thala-ctl exec submit --file <claim.json>`、`exec status [claim]`、`exec decide …`、`exec cancel <claim>`（m3 §10.7）。M4 增加：status／inspect 顯示 `FallbackTrace`、`CostView` 摘要與閘門狀態。

**J6 監看**：`thala-ctl health`；`thala-ctl exec status --runtime`（§3.9 欄位）；`thala-ctl exec events --after <cursor>`；`thala-ctl logs --since 10m`。

**J7 doctor 與磁碟**：`thala-ctl doctor`（先跑 `disk-guard`：Windows 側或 Docker Root Dir 可用量低於 100 GiB → `HostDiskLow` gate，新 launch 暫停；回到 120 GiB 以上自動關閉）。容器內 warn（可用 < 100 GiB）→ doctor `DiskWarn`；critical（< 10 GiB）→ daemon 開 `DiskCritical` gate（新 launch 暫停；running job、收取、retention 照常），可用量回到 critical 的 2 倍以上自動關閉；清理依 doctor 的 Thala 用量明細；host build cache 由操作者 `docker builder prune`（Thala 不碰 docker）。

**J8 image 升級**（L1828～L1838）：`thala-ctl upgrade-image <new-tag>` 依序：
1. 預檢新 image label（source tree、`daemon_protocol`、schema 範圍、`monitor_wire`、harness 版本差異印出）。
2. `exec drain --reason upgrade` → `Drain` gate（持久化於 SQLite）。
3. `exec drain --wait --timeout <N>` → active job 與 pending git 操作皆 0；等太久時操作者可逐 claim `cancel`；逾時退出 5、閘門保持關閉。
4. 在 host 狀態檔記錄前一 image tag 與預定備份名稱 → `docker stop -t 60` → `docker rm` → 以新 tag `up`（同一組 volume）。
5. 新容器啟動 → reconcile（runtime instance 閘門、rediscover、worktree 對帳）→ daemon 依 §9.6 把 image 內建 release 當成一次 promotion（需 migration 時因已 drain 而允許，先備份）。
6. `exec doctor --strict`（無 error 級 entry）。
7. 第 6 步 doctor 通過後 `exec drain --reopen` 關閉 origin＝upgrade 的 `Drain` gate；內建 release 到 `Healthy` 不自動關閉 origin＝upgrade 的 `Drain` gate（m4-wp14a-r11-rulings (c)），doctor 失敗時閘門保持關閉。
- 任一步失敗：腳本停在當步、閘門保持關閉、舊 volume 不動，首行 `FAILED` 並列出下一步建議（重試或 `rollback-image <old-tag>`）。

**J9 Core hot release**：`thala-ctl exec release install --from <candidate 產物路徑> --expect-source-tree <tree>` → daemon 處理請求（§9.4：以 `openat2` 安全開啟來源、複製、算 sha256、以 release-probe UID 取 manifest、唯讀化、rename）→ `exec release status` 顯示相容判定 → `exec release promote <release-id> --approve-sha256 <hex>`：`HotSwitch` 則熱切（job 不斷、generation 不變）；`DrainThenSwitch` 則狀態停在 `WaitingDrain`，操作者 `exec drain --reason release` 後 promotion 自動續做；`RequiresImageUpgrade` → `REFUSED` 並提示走 J8。新 Core 不健康 → daemon 自動回退並記 doctor `ReleaseRolledBack`。

**J10 設定變更**：編輯 `$THALA_HOST_ROOT/config/daemon.json` → `thala-ctl reload`（先驗設定再 SIGHUP；runtime instance 與 job 不受影響）。

**J11 C9 取代**：§11.1 的操作流程（`--dry-run` → 正式執行 → 停在任一步時保留資料 → `thala-installer resume --recover` 或 `thala-installer abort`）。

**J12 故障排除**：§3.8。

### 3.8 故障排除矩陣（C 稿 §3.8 移植；狀態名對齊 §4）

| 症狀（`thala-ctl health`、status 或 doctor） | 判讀 | 回復 |
|---|---|---|
| init 狀態 `restarts_exhausted` | daemon 連續崩潰；job 仍在執行並寫 envelope | `thala-ctl logs` 看最後退出原因 → 修正（多為設定或布局）→ `thala-ctl init-reset` |
| init 狀態 `backoff`，最後退出原因為設定錯 | 設定驗證失敗 | 改回 host 設定 → `thala-ctl reload` |
| daemon 拒絕啟動，原因含布局或 `UidSeparationUnavailable` 的 detail | UID 分離條件不成立（D-8） | `thala-ctl exec-root admin init-layout --repair` → `thala-ctl reload` |
| daemon 拒絕啟動，原因含 volume 身分不符 | 錯掛 volume（§5.6） | 掛回正確 volume；確定要丟棄才 `thala-ctl exec-root volume adopt --discard <volume>` |
| daemon 拒絕啟動，原因含可連 docker API；或 doctor `DockerApiReachable` | D-12 | 依 §3.6 關閉 dockerd TCP 監聽或改綁 127.0.0.1 → `thala-ctl preflight` → `thala-ctl reload`；`docker_api_reachable_ack` 只在明示接受風險時設定（X3 判未完成） |
| doctor `CoreRestartsExhausted`（M3） | Core 連續崩潰 | 看 Core log；若剛 promote，daemon 已自動回退；否則 `exec release promote <前一 release>` |
| doctor `ReleaseIncompatible` | 現役 release 與 daemon 協定、schema 範圍或 `monitor_wire` 不符（多在 image 升級後） | 依 J8 重跑，或 `thala-ctl rollback-image` |
| doctor `JobUndetermined`（M3） | runtime instance 改變但舊 job 未確認結束 | 等舊 job 自然結束或 `exec cancel`；不提供人工解除（m3 Q-41） |
| doctor `UidLeaseHeld` | 逃逸程序仍以租約 UID 執行，或釋放前的清理（HOME、TMPDIR、candidate-test 目錄、attempt object 目錄、`/tmp`／`/dev/shm`／`/dev/mqueue`、SysV IPC）未完成 | wrapper 已死（有退出列）後，daemon 在 straggler 寬限後自動以 UID SIGKILL，歸零後才允許收取（§8.1）；清理超過掃描上限者下一 tick 重試；仍有殺不掉的程序（D-state）則 `thala-ctl restart --crash`（C8-C 語意） |
| doctor `UidPoolExhausted` | 並行 attempt 超過池大小 | 降低授權並行上限，或擴池（需重建 image） |
| `DiskCritical` gate 開啟 | 可用空間低於 critical | 依 doctor 用量明細清理；回升後自動重開 |
| `Drain` gate 開啟但沒有升級在進行 | 前次升級或 drain 中斷；或 origin＝down 的 gate（`down` 之後容器尚未重新啟動或 reconcile 尚未通過） | origin＝down 者在容器重新啟動、runtime instance 已改變且 reconcile 通過後由 daemon 自動關閉（§5.7）；其他：完成升級（重跑 J8）或確認後 `exec drain --reopen` |
| `IntakeClosed` gate 開啟、submit 被拒 | 新安裝預設（D-18）或 C9 第 16 步未完成 | 非 C9：`exec intake open`；C9：完成 installer |
| agent `unavailable`（憑證不存在或登入失效） | 來源缺檔或 token 失效 | `thala-ctl sync-creds --harness <h>`；token 失效先在 host 重新登入 |
| doctor `CredentialRefreshedInAttempt` | harness 在 attempt 內刷新了 token（未回寫，D-22） | 觀察是否接續出現登入失效；provider 若輪換 refresh token，依 O-10 處理 |
| doctor `ApiBudgetExhausted` | pi 現役 API budget 不足一個 job 的預留 | `exec budget api create --profile <p> --limit <n>`（新版本列，§7.5） |
| doctor `ForgeBudgetExhausted`／`ForgeDegraded` | GitHub 額度用完、403／429、無 token | 等視窗或 backoff；只有依賴 PR 觀測的 claim 在 waiting（C6）；無 token 則 `sync-creds` 補 `forge/token` |
| doctor `SkillGenerationIncomplete` | `current` 指向無 `.complete` 的世代 | 重跑 `thala-ctl sync-skills` |
| `thala-ctl down` 回 `REFUSED: active jobs` | 有 job 執行中或 pending git（`down` 已還原它自己開的 `Drain` gate） | `exec drain` ＋ `exec drain --wait`；確定接受 C8-C 語意才 `down --crash` |
| `disk-guard` 首行 `REFUSED`，或 `HostDiskLow` gate 開啟 | Windows 側或 Docker Root Dir 可用量低於門檻（WSL2 下容器內 `statvfs` 看不到） | 清理 host 空間、依 owner 既有流程壓縮 vhdx → 重跑 `thala-ctl disk-guard`（回到門檻＋20 GiB 自動關 gate） |
| `thala health` 退出 1 或 2，原因含 storage fault（`/run/thala/storage-fault.json`） | 底層儲存回 EIO／EROFS／ENOSPC（§11.2 儲存故障閂） | 查 host 磁碟與 vhdx；恢復後 daemon 的寫入探測成功即自動解除，不需重啟容器 |
| `DockerApiReachable` gate 開啟 | 執行中變成可連 host docker API（D-12 週期檢查）；gate 只停新 launch，已在執行的 job 仍可連（§2.3） | 先 `exec drain --wait`（等既有 job 結束）或 `thala-ctl down --crash`（終止既有 job），再依 §3.6 關閉 dockerd TCP 監聽或改綁 127.0.0.1；連續兩個週期不可連後自動關閉；出關證據期間若發生，X3 判未完成（§1.3） |
| daemon 拒絕啟動，原因含「初始化已完成但 state.db 不存在」 | DB 遺失（FM-31；`volume-set.json` 為 `complete`） | 不會自動建新 DB；`thala-ctl down --crash`（daemon 未就緒時 `down` 無法查 drain 狀態，只能走 `--crash`）→ `thala-ctl restore-backup <檔名>` 從 `/state/backups` 還原 → `thala-ctl up` |
| `thala-ctl restore-backup` 回 `REFUSED`，原因含「維護鎖被占用」 | 另有一次性容器、殘留的 `thala` 行程或外部工具開著 `state.db`（維護共享鎖未釋放；§9.5，astra r3 #1） | 結束該行程（`docker ps -a` 找出掛 `thala-state` 的容器）→ 重跑 `restore-backup`；不得刪除或替換 `state.db.maint` |
| daemon 拒絕啟動，原因含「初始化未完成且 <volume> 非空」 | 首次初始化中斷後掛了別的 volume | 掛回原 volume，或以 `--fresh` 重建全新 volume 組 |

### 3.9 可觀察性（C 稿 §3.9 移植）
- **`thala status --runtime`**（只讀 SQLite、`daemon-ready.json`、`/run/thala/init-health.json` 與 `/run/thala/storage-fault.json`，L2467）：`RuntimeStatusView` additive 欄位（§4.10）——runtime instance、init 狀態與 daemon 在本 instance 內的啟動次數、信任模式、全部未關閉 gate 與原因、現役與前一 release（id、sha256 前 12 碼、schema、`monitor_wire`、進行中 promotion）、各刷新種類最後成功時間與最後錯誤（`refresh_freshness`；skill 沿用 M3 `scan_freshness`）、各 volume 水位、各 pi profile 的 API budget（上限、已預留、已結算、overrun、剩餘）、GitHub 視窗用量與 backoff。
- **`thala health [--quiet]`**（§5.3）：退出碼 0 healthy；1 unhealthy；2 degraded（gate 開啟、刷新逾期超過三個週期、API budget 用完）。docker HEALTHCHECK 只把 1 視為 unhealthy。
- **log**：daemon 與 Core 寫 stderr（docker json-file 輪替）並寫 `--log-file`（§11.3 輪替）；thala-init 的訊息以 `init:` 前綴寫 stderr。
- **通知**：新增 `NotificationKind` 變體 `DispatchGateChanged`、`ReleaseChanged`、`DiskAlert`；0005 重建 `notifications_kind_known` trigger（`crates/thala-store/migrations/0004_m3.sql:165`；只重建 trigger，不重建表）。

---
## 4. 新型別與變更型別

規則：thala-domain 只放純型別與純函式（零 I/O）；新 pub 型別名稱全部以 `SUFFIX_WHITELIST` 後綴結尾（§檔頭）；既有型別的變更一律 additive（新欄位 `#[serde(default, skip_serializing_if = …)]`，讓既有 snapshot 的 id 重算不變，沿用 m3 Q-03 的作法）；WP1 是唯一交付 domain 型別的包。`HarnessKind` 增加 `Pi` 後，三處 exhaustive match（`crates/thala-daemon/src/config.rs:163`、`crates/thala-daemon/src/core_loop.rs:357`、`crates/thala-daemon/src/cli.rs:1255`）由 WP1 同包修補。

### 4.0 宣告規則（A 稿 §4.0 移植）
1. 本規格新增的 pub 型別與被散文以反引號引用的新型別，全部先在本章 code block 宣告；行為章（§5～§11）只能引用已宣告者、既有程式型別或 §4.12 列出的非型別名稱。
2. 新 pub 型別名稱以 `SUFFIX_WHITELIST` 結尾（檔頭）。naming lint 的 Rust 掃描正規式是 `\bpub\s+(?:struct|enum|trait)`（`crates/thala-domain/tests/naming_lint.rs:61`～`:62`），`pub(crate)` 不在掃描範圍；WP0a 把 `docs/m4-spec.md` 加入 `MARKDOWN_FILES`（`naming_lint.rs:19`～`:24`）與規格型別抽取（`naming_lint.rs:487`），本章 code block 內的 `pub struct|enum|trait` 名稱因此進入 `EXACT_WHITELIST`。定稿清單見 §4.13。
3. 散文不得出現 `BLACKLIST`（`crates/thala-domain/src/naming.rs:792`）的詞；lint 只跳過表格列、code fence 與含「黑名單／禁止／禁用／不得」的行。
4. 契約不足即停工：行為包發現需要新欄位、新表、新檔案格式或新 CLI 旗標時，停工回報編排者，由編排者決定改 WP1／WP2／WP3 並更新本規格（§13.1；A 稿 §13.1 第 2 條）。

### 4.1 倒推索引（型別 ← fixture）

| 型別 | 存在理由（故障／fixture） |
|---|---|
| `ApiProfileRecord`、`ApiEndpointKind` | FM-12；`s11_12_pi_discover_six_fields_no_network`、`s17_1_pi_key_never_in_launch_json_or_sqlite` |
| `QuotaWindowRecord`、`QuotaWindowKind`、`QuotaSourceKind` | FM-11；`s17_2_real_job_quota_event_updates_snapshot`、`s17_2_quota_observation_expires_to_unknown_after_reset` |
| `SubscriptionReservationRecord`、`SubscriptionReservationError` | FM-11；`s12a_concurrent_dispatch_never_exceeds_per_subscription_slots` |
| `FallbackTrace`、`FallbackSkipRecord` | FM-12；`s17_1_fallback_trace_explains_skip_and_pi` |
| `UsageRecord`、`UsageSourceKind`、`SettlementOutcome`、`CostView` | FM-13；`s12_settle_overrun_never_fails_harvest`、`s12_cost_view_root_aggregates_children` |
| `UidPoolKind`、`UidLeaseRecord`、`UidLeaseFacts`、`UidReleaseCondition`、`UidLeaseId` | FM-21、FM-19、FM-36；`x2_uid_lease_process_scan_blocks_new_attempt_until_absent`、`x2_wrapper_dead_without_terminal_setsid_straggler_reaped_before_collect`、`s11_6_reused_uid_cannot_access_prior_tmpdir_or_candidate_state` |
| `CredentialGrantRecord`、`CredentialGrantStateKind`、`CredentialGrantId` | FM-10；`s17c_5_credential_revoked_at_harvest_and_reconciled_after_crash` |
| `ReleaseId`、`ReleaseManifestRecord`、`RuntimeContractFacts`、`ReleaseCompatVerdict`、`ReleaseIncompatReason` | FM-06～FM-08；`c8_d2_*`、`c8_d3_*` |
| `PromotionId`、`ReleasePromotionRecord`、`PromotionStateKind`、`PromotionEvent`、`PromotionOutcome` | FM-06、FM-38、FM-45；`c8_d_daemon_crash_mid_switch_resumes_or_rolls_back`、`c8_d3_allow_migration_guard_accepts_only_switched_with_verified_backup`、`c8_d3_restore_rename_crash_points_converge_to_single_rollback` |
| `DispatchGateRecord`、`DispatchGateReason` | FM-18、Z27；`s17c_10_drain_gate_survives_container_recreate` |
| `ShipRefRecord` | E5；`s17f_6_cleanup_zero_includes_ship_refs_after_done` |
| `ForgeObjectKey`、`ForgeRefreshIntent`、`ForgeRefreshReason`、`ForgeResponseKind`、`ForgeEtagRecord`、`ExternalApiBudgetFacts`、`ForgeRefreshVerdict` | FM-14；`x8_*`、`c6_subset_github_*` |
| `InstallerRunId`、`InstallerStepKind`、`LegacyScanRecord`、`InstallerStopReason`、`InstallerRunRecord`、`InstallerStepEvent`、`InstallerStepOutcome` | FM-17；`c9_*` |
| `VolumeKind`、`VolumeUsageRecord`、`DiskWatermarkCondition`、`ThalaRefResidueRecord` | FM-18；`s17f_5_*` |
| `SkillSourceRecord` | FM-22；`s9_6_incomplete_generation_not_adopted` |
| `VolumeSetKey` | FM-05；`s17c_4_volume_set_mismatch_refuses_start` |
| `DeploymentKind` | D-8；`s11_6_container_mode_refuses_same_uid_fallback_with_reason` |
| `BudgetUnitKind` | FM-13、FM-27；`s12_6_job_units_claim_budget_chain_unchanged_plus_usage_row`、`s12_settle_overrun_never_fails_harvest` |
| `SchemaRangeRecord`、`SchemaOpenVerdict` | F4、D-17；`s17c_9_store_refuses_newer_schema`、`s17c_9_daemon_and_cli_never_migrate` |
| `MergeIntentRecord` | FM-16、D-15；`s7_merge_intent_reused_after_kill_before_cas` |
| `ReleaseRequestKind`、`ReleaseRequestRecord` | D-20；`s17c_9_release_request_processed_by_daemon_cli_has_no_releases_write`；手動還原紀錄列（FM-50）：`s17c_ctl_restore_backup_requires_accept_loss` |
| `InstallerLockRecord` | FM-26、D-21；`c9_dead_lock_holder_requires_recover` |
| `InitHealthRecord`、`InitStateKind` | FM-03；`s17c_1_health_reports_unhealthy_on_exhausted_or_no_ready` |
| `ReleaseStatusView`、`RefreshFreshnessRecord`、`RefreshKind`、`ApiBudgetStatusView` | §3.9 可觀察性；`s17f_5_doctor_reports_disk_per_volume_and_worktree_bytes`、`s17_1_fallback_trace_explains_skip_and_pi` |
| `VolumeSetRecord`、`VolumeSetStateKind`、`VolumeSetVerdict` | FM-31、D-25；`s17c_2_init_crash_points_converge_with_intake_closed`、`s17c_4_db_missing_after_init_complete_refuses_start` |
| `BuildFlavorKind` | FM-35、D-28；`s17c_1_release_image_binaries_have_no_test_support`、`c8_d2_test_support_release_refused_by_release_daemon` |
| `InstallProgressRecord` | D-29、FM-41；`c9_resume_after_kill_in_step_12_reaches_step_16`、`c9_resume_after_kill_in_steps_13_to_15_smoke_idempotent` |
| `StorageFaultRecord` | FM-32；`s17f_5_storage_eio_erofs_pauses_launch_without_retry_storm` |
| `StoreConnectionReceipt` | FM-47、FM-49；`c8_d3_restore_maintenance_lock_blocks_open_before_first_access`、`s17c_9_every_store_open_entry_takes_maintenance_lock_first` |

### 4.2 agent.rs additive：pi

```rust
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum HarnessKind {
    Codex,
    Claude,
    Agy,
    Pi, // M4 additive
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ApiEndpointKind {
    AzureOpenAi,
    LiteLlm,
}

/// pi 的 API profile；不含任何 secret。`key_file` 是憑證來源目錄下的相對路徑，內容只由 daemon 讀取。
/// M4 只允許一個 profile（A 稿 §7.1；多 profile 屬 M5 以後）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ApiProfileRecord {
    pub profile: String,           // budget provider＝api_budget_provider(profile)＝"pi:<profile>"（D-14）
    pub endpoint: ApiEndpointKind,
    pub base_url: String,          // 非 secret；discovery 不連線
    pub models: Vec<String>,
    pub key_file: String,
    pub unit_kind: BudgetUnitKind, // M4 只接受 KiloTokens（D-13）
    pub reserve_units_per_job: Units, // 每個 pi job 在 API budget 的預留量
    pub budget_version: u32,       // 對應 api_budget_id(profile, version)
}

/// pi 的登入狀態純判定：profile 合法且 key 檔存在（不讀內容、不連網）。
pub fn api_profile_login_state(profile: &ApiProfileRecord, key_file_present: bool) -> LoginState;
```

### 4.3 resource.rs additive：quota 視窗、每訂閱預留、fallback 說明

既有 `SubscriptionAvailability`（M1 型別）additive 欄位（m4-wp1-r4-rulings、m4-wp1-r5-rulings (a)；皆 `#[serde(default, skip_serializing_if = "Option::is_none")]`）：`weekly_reset_unix`、`five_hour_reset_unix`、`observed_unix`（兩視窗較新者）、`valid_until_unix`（只在輸出時取兩視窗到期的 min，判定不得讀它）、`weekly_observed_unix`、`five_hour_observed_unix`（各視窗自身最近一次觀測時間；各視窗只接受不舊於此值的事件，無 usage 事件不移動它）。

```rust
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum QuotaWindowKind {
    Weekly,
    FiveHour,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum QuotaSourceKind {
    RealJobEvent, // 真實 job 的 harness 事件（免費訊號，L1014）
    FreeCommand,  // harness 的免費額度命令（目前三個 harness 皆無）
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct QuotaWindowRecord {
    pub window: QuotaWindowKind,
    pub used_pct: Option<u8>,          // 0..=100；None＝事件未帶用量
    pub resets_at_unix: Option<u64>,
    pub source: QuotaSourceKind,
    pub observed_unix: u64,
}

/// 把視窗觀測併入既有可用性（§7.3；對抗審查 coverage-5）。Weekly：used_pct ≥ 90（剩餘 <10%）的觀測有效至
/// `resets_at_unix`（L1545 的喚醒條件），不受 TTL 影響；沒有 reset 時間者有效至 `observed_unix + weekly_ttl_secs`；
/// 剩餘 ≥10% 的觀測有效至 `min(resets_at_unix, observed_unix + weekly_ttl_secs)`；過期即 unknown（L1547）。
pub fn merge_quota_windows(
    previous: &SubscriptionAvailability,
    windows: &[QuotaWindowRecord],
    now_unix: u64,
    weekly_ttl_secs: u64,
) -> SubscriptionAvailability;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SubscriptionReservationRecord {
    pub subscription: String,
    pub job: JobRef,
    pub slot: bool,          // 是否佔一個並行 slot
    pub quota_pct: u8,       // 預留的週額度百分點
    pub reserved_seq: Seq,
    pub released_seq: Option<Seq>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, thiserror::Error)]
#[serde(rename_all = "snake_case")]
pub enum SubscriptionReservationError {
    #[error("訂閱 {subscription} 的並行 slot 已滿（上限 {limit}）")]
    SlotsFull { subscription: String, limit: u32 },
    #[error("訂閱 {subscription} 扣除預留後週額度低於 10%")]
    QuotaReservedBelowThreshold { subscription: String },
}

/// 扣除進行中預留後的週剩餘；觀測為 unknown 時回 None（unknown 不算低於 10%，L1518）。
pub fn effective_weekly_remaining(
    observed: &SubscriptionAvailability,
    active: &[SubscriptionReservationRecord],
) -> Option<u8>;

pub fn subscription_reservation_ok(
    subscription: &str,
    active: &[SubscriptionReservationRecord],
    observed: &SubscriptionAvailability,
    limit: u32,
    quota_pct: u8,
) -> Result<(), SubscriptionReservationError>;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FallbackSkipRecord {
    pub agent_model: AgentModel,
    pub subscription: String,
    pub decision: AvailabilityDecision,
    pub effective_weekly_remaining_pct: Option<u8>,
    pub reset_unix: Option<u64>,
}

/// 「為什麼跳到下一個訂閱／為什麼進 pi」（L1535）；Core 形成，存派工紀錄與 derived view。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FallbackTrace {
    pub skipped: Vec<FallbackSkipRecord>,
    pub selected: Option<AgentModel>,
    pub entered_api: bool,
    pub api_budget_remaining: Option<Units>,
    pub api_estimate: Option<Units>,
    pub refusal: Option<String>, // 固定文字，例：「API budget 不足」「pi 不可用」
}

pub fn fallback_trace(
    order: &[AgentModel],
    resources: &ResourceFacts,
    api_fallback: ApiFallback,
    estimate: Units,
) -> FallbackTrace;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ResourceFacts {
    pub subscriptions: Vec<SubscriptionAvailability>,
    pub api_budget_remaining: Units, // M4：store 端已扣除 overrun（§7.5）
    pub running_jobs_global: u32,
    pub running_jobs_per_subscription: BTreeMap<String, u32>,
    pub workspace_capacity: u32,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub subscription_reservations: Vec<SubscriptionReservationRecord>, // M4 additive
}
```

### 4.4 budget.rs additive：預算單位、usage、settle、成本（D-7、D-13、D-14）

```rust
/// 預算單位（A 稿 §4.4，合成稿只保留 M4 用到的兩種；之後的單位 additive 追加）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BudgetUnitKind {
    JobUnits,   // M1～M3 語意：推導估計每 job Units(1)；claim budget 一律此單位
    KiloTokens, // 千 token（input＋output，不含 cache），無條件進位；pi 的 API budget
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum UsageSourceKind {
    HarnessEvents, // codex／claude 的事件串流
    ApiResponse,   // pi 的 API 回應
    Unobservable,  // 取不到 → 全額 settle（保守）
}

/// 每個 launched attempt 恰一列的真實用量（append-only；§7.5）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct UsageRecord {
    pub job: JobRef,
    pub agent_model: AgentModel,
    pub source: UsageSourceKind,
    pub input_tokens: u64,
    pub output_tokens: u64,
    pub cache_read_tokens: u64,
    pub cache_write_tokens: u64,
    pub cost_micros: Option<u64>, // 只呈現，不入 ledger
}

/// 依單位換算；JobUnits 回 None（claim budget 不寫 Usage 列）；Unobservable 回 None。
pub fn usage_units(unit: BudgetUnitKind, usage: &UsageRecord) -> Option<Units>;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SettlementOutcome {
    pub usage: Option<Units>, // 寫 Usage 列的金額（None＝不寫）
    pub settle: Units,        // JobUnits：＝reserved；KiloTokens：＝min(usage, reserved)，不可觀測時＝reserved
    pub release: Units,       // ＝ reserved − settle
    pub overrun: Units,       // ＝ usage − settle（飽和）；只有 KiloTokens 可能 > 0
}

/// 永不使 ledger_apply 回 Overspend（D-7；`crates/thala-domain/src/budget.rs:231`）：settle 不超過 reserved。
pub fn settlement_for(unit: BudgetUnitKind, reserved: Units, usage: Option<&UsageRecord>) -> SettlementOutcome;

pub fn api_budget_provider(profile: &str) -> String;           // "pi:<profile>"（D-14）
pub fn api_budget_id(profile: &str, version: u32) -> BudgetId; // "api:pi:<profile>:v<version>"

/// profile 剩餘＝現役列 limit（profile 總上限）− 該 profile 全部版本的（未結預留＋已結算）− 全部 overrun，飽和到 0
/// （D-14；對抗審查 failure-8）。升版只改上限，不會讓舊版本的已用量或 overrun 消失。
pub fn api_profile_remaining(active_limit: Units, consumed_all_versions: Units, overrun_all_versions: Units) -> Units;

/// profile 剩餘不足一個 job 的預留量即視為 0，讓 M1 的 `> 0` 條件自然不選 pi（D-14）。
pub fn pi_dispatchable_remaining(profile_remaining: Units, reserve_per_job: Units) -> Units;

/// status／inspect 的成本基礎資料（L1163「彙總整個 root 成本」；不做 analytics）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CostView {
    pub claim: ClaimId,
    pub claim_tokens: u64,      // 本 claim 各 job 的 input＋output（取自 job_usage，不是 ledger）
    pub root_tokens: u64,       // root 與其子 claim 合計（沿用 root_cost 的歸屬規則）
    pub claim_jobs_settled: Units, // claim budget（JobUnits）的已結算量
    pub api_settled: Units,     // pi API budget（KiloTokens）的已結算量
    pub api_overrun: Units,
    pub unobserved_jobs: u32,
    pub cost_micros: Option<u64>, // 有價格表才有
}
```

### 4.5 job.rs additive：UID 租約與憑證授予

```rust
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct UidLeaseId(pub String);

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct CredentialGrantId(pub String);

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum UidPoolKind {
    Planner,
    Builder,
    Reviewer,
    CandidateTest,
}

/// 本機 gate stage（agent_model == AgentModel::local_gate()）一律用 CandidateTest 池（T-07 改寫）。
pub fn uid_pool_for(persona: Persona, local_gate: bool) -> UidPoolKind;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct UidLeaseRecord {
    pub id: UidLeaseId,
    pub pool: UidPoolKind,
    pub uid: u32,
    pub gid: u32,
    pub job: JobRef,
    pub leased_seq: Seq,
    pub processes_cleared_seq: Option<Seq>, // daemon 確認該 UID 已無任何程序時寫一次（回收後或本來就無）；容器模式收取的前提（astra r1 #3）
    pub released_seq: Option<Seq>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct UidLeaseFacts {
    pub collected: bool,
    pub tree_exit_recorded: bool,      // 退出列（wrapper／tree 已死）；不要求 UID 歸零（astra r1 #3）
    pub live_pids_with_uid: Vec<u32>, // 容器 PID namespace 內以該 UID 執行的程序
    pub home_removed: bool,            // (4) job HOME
    pub tmpdir_removed: bool,          // (4) /claim/tmp/<job>@<attempt>（astra r1 #4）
    pub candidate_test_removed: bool,  // (4) /claim/candidate-test/<job>@<attempt>/；非 CandidateTest 池恆 true
    pub worktree_released: bool,       // (4) worktree 已依 §17F.4 回收或已轉為 Core 擁有
    pub attempt_objects_removed: bool, // (5) /claim/attempt-objects/<job>@<attempt> 已刪除（D-2）
    pub residual_files_with_uid: u32,  // (6) /tmp、/dev/shm、/dev/mqueue 內該 UID 擁有的項目數（有上限的掃描；SP3 §1.5）
    pub residual_ipc_with_uid: u32,    // (6) 該 UID 擁有的 SysV IPC 物件數（SP3 §1.5）
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum UidReleaseCondition {
    Releasable,
    NotCollected,
    TreeExitMissing,
    ProcessesRemain { pids: Vec<u32> },
    CleanupPending,
}

/// 依序判定（astra r1 #3 的分層）：無退出列 → TreeExitMissing（wrapper 可能仍在：不回收、不收取）；
/// 仍有程序 → ProcessesRemain（wrapper 已死：daemon 在 straggler 寬限後以 UID 回收，歸零前不收取）；
/// 未收取 → NotCollected（UID 已歸零，Core 可收取）；條件 (4)～(6) 任一未成立 → CleanupPending
/// （daemon 刪除路徑與殘留；UID 會被後續 attempt 重用，對抗審查 coverage-1、astra r1 #4）；全部成立 → Releasable。
pub fn uid_release_condition(facts: &UidLeaseFacts) -> UidReleaseCondition;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CredentialGrantStateKind {
    Intended,
    Materialized,
    Revoked,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CredentialGrantRecord {
    pub id: CredentialGrantId,
    pub job: JobRef,
    pub harness: HarnessKind,
    pub files: Vec<String>, // job HOME 下的相對路徑；不含內容
    pub state: CredentialGrantStateKind,
    pub refreshed_in_attempt: Option<bool>, // 撤銷時比對授予檔 digest 的結果（D-22）；digest 本身只存 tmpfs
    pub seq: Seq,
}
```

### 4.6 release.rs（新模組）：manifest、相容判定、promotion、dispatch gate

```rust
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct ReleaseId(pub String); // "build-" + binary sha256 前 16 hex

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct PromotionId(pub String);

/// release manifest（L1816、L2848）；由 binary 自報（`thala-core --release-manifest`）後由 daemon 寫檔。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ReleaseManifestRecord {
    pub format_version: u32,       // 1
    pub release: ReleaseId,
    pub source_tree: Option<BuildId>, // None＝建置時未注入（不得安裝）
    pub binary_sha256: Digest,
    pub schema_version: u32,       // 此 release 讀寫的 SQLite user_version（恰一值）
    pub daemon_protocol: u32,
    pub monitor_wire: u32,         // derived view 與 monitor 回覆的格式版本（D-16；M4＝2）
    pub envelope_format: u32,      // runtime envelope format_version（M3 為 1）
    pub terminal_contract: u32,
    pub stage_contract: u32,
    pub build_flavor: BuildFlavorKind, // D-28；release flavor 的 daemon 拒收 TestSupport
}

/// 編譯期決定的 build flavor（D-28；對抗審查 coverage-2）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BuildFlavorKind {
    Release,
    TestSupport,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RuntimeContractFacts {
    pub daemon_protocol: u32,
    pub monitor_wire: u32,
    pub daemon_schema_min: u32,
    pub daemon_schema_max: u32,
    pub db_schema_version: u32,
    pub running_envelope_formats: BTreeSet<u32>,
    pub running_terminal_contracts: BTreeSet<u32>,
    pub current_stage_contract: u32,
    pub active_jobs: u32,          // launch_pending＋已 launch 未收取
    pub pending_git_operations: u32,
    pub drain_gate_active: bool,
    pub daemon_build_flavor: BuildFlavorKind,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ReleaseIncompatReason {
    SourceTreeUnknown,
    TestSupportBuild, // release flavor 的 daemon 遇 test-support manifest（D-28）
    SchemaBeyondDaemonRange { release: u32, daemon_max: u32 },
    SchemaOlderThanDb { release: u32, db: u32 },
    MigrationRequired { from: u32, to: u32 },
    DaemonProtocol { release: u32, daemon: u32 },
    MonitorWire { release: u32, daemon: u32 },
    EnvelopeFormat { format: u32 },
    TerminalContract { contract: u32 },
    StageContract { release: u32, current: u32 },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ReleaseCompatVerdict {
    HotSwitch,                                        // C8-D、C8-D4
    DrainThenSwitch { migration: Option<(u32, u32)> }, // C8-D2、C8-D3（L1818、L1820）
    RequiresImageUpgrade(Vec<ReleaseIncompatReason>),  // D-5
    Refused(Vec<ReleaseIncompatReason>),
}

/// 先排除（§9.3 第 1～4 步，提前回 Refused／RequiresImageUpgrade），再合併 drain 需求（第 5、6 步）與
/// migration 需求（第 7 步）：任一成立回 DrainThenSwitch{migration}，否則 HotSwitch（D-32；astra r1 #10）。
pub fn release_compat(manifest: &ReleaseManifestRecord, facts: &RuntimeContractFacts) -> ReleaseCompatVerdict;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PromotionStateKind {
    Requested,
    WaitingDrain,
    BackedUp,
    Switched,
    Healthy,
    RollingBack,
    RolledBack,
    Refused,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ReleasePromotionRecord {
    pub id: PromotionId,
    pub from: Option<ReleaseId>,
    pub to: ReleaseId,
    pub approved_sha256: Digest,
    pub origin: String,           // 操作者身分字串（O-15）
    pub state: PromotionStateKind,
    pub backup: Option<String>,   // 相對 /state 的備份路徑
    pub backup_sha256: Option<Digest>, // 備份檔的 sha256；--allow-migration 與還原前核對（astra r1 #7、#8）
    pub reason: Option<String>,
    pub requested_seq: Seq,
    pub updated_seq: Seq,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PromotionEvent {
    Rehashed { sha256: Digest },
    CompatEvaluated(ReleaseCompatVerdict),
    DrainSatisfied,
    BackupWritten { path: String },
    BackupFailed { detail: String },
    CurrentSwitched,
    CoreHealthy { build: Option<BuildId> },
    CoreUnhealthy { detail: String },
    RollbackCompleted,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PromotionOutcome {
    Continue,
    WaitForDrain,
    SwitchNow,
    RestartCore,
    RollBack { restore_backup: bool },
    Finished,
    Refused { reason: String },
}

/// promotion 狀態機（純函式）；daemon 崩潰後以持久化的 record 重放即可續做（FM-06）。
/// 還原備份時的 RolledBack（reason＝restored_from_backup）由還原函式在 restore-tmp 內寫入，不經本函式（D-26；astra r1 #8）。
pub fn promotion_next(record: &ReleasePromotionRecord, event: &PromotionEvent) -> (ReleasePromotionRecord, PromotionOutcome);

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DispatchGateReason {
    Drain,              // 擋 launch 與新 Ready 列（§5.7）；origin＝down 者於容器重新啟動且 reconcile 通過後自動關
    DiskCritical,       // 擋 launch
    ReleaseSwitch,      // 擋 launch、全部業務寫入命令（同一交易內檢查）與一切外部效果（Git 變更、forge、ref 回收；D-27、astra r1 #9）
    IntakeClosed,       // 只擋新 claim 的 submit（D-18、L2417）；不擋 launch，也不擋修訂既有 claim（astra r2 #1）
    HostDiskLow,        // 擋 launch；只由 `thala-ctl disk-guard` 開關（D-9 補充；O-29）
    DockerApiReachable, // 擋 launch；daemon 週期探測開、連續兩週期不可連後關（D-12）
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DispatchGateRecord {
    pub reason: DispatchGateReason,
    pub opened_seq: Seq,
    pub closed_seq: Option<Seq>,
    pub detail: String,
}

/// IntakeClosed 以外任一未關閉即不 launch（Ready 列保留；不新增 LaunchRefusal 變體）；IntakeClosed 不影響 launch。
/// 權威判定：store 的 begin_launch 在寫 launch_pending 與取租約的同一交易內套用本函式（§5.7、§13.6 第 31 列；astra r2 #4）。
pub fn launch_allowed(gates: &[DispatchGateRecord]) -> bool;

/// ReleaseSwitch 未關閉時回 false：Core 不執行有外部效果的 GitOperation、daemon 暫停 forge worker 與 worktree 對帳的刪除
/// （D-27；對抗審查 failure-6）。其他 gate 不影響外部效果。
pub fn git_effects_allowed(gates: &[DispatchGateRecord]) -> bool;

/// IntakeClosed 未關閉時只接受 smoke 且 DB 內尚無任何 claim；ReleaseSwitch 未關閉時一律拒絕。
/// 同一 smoke claim id、內容相同的重送在 store 端先判為已存在（冪等回覆，不再寫入、不經本函式；astra r1 #14）。
pub fn submit_allowed(gates: &[DispatchGateRecord], existing_claims: u32, smoke: bool) -> bool;

/// 每個 binary 的編譯期 schema 範圍（A 稿 §5.3；D-17）。M4 build：readable／writable 皆 5..=5。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SchemaRangeRecord {
    pub readable_min: u32,
    pub readable_max: u32,
    pub writable_min: u32,
    pub writable_max: u32,
    pub migrates_to: Option<u32>, // 只有 Core 有值
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SchemaOpenVerdict {
    ReadWrite,
    ReadOnly,
    NeedsMigration { db: u32, target: u32 },
    TooNew { db: u32, max_known: u32 },
}

/// `compat`＝DB 內 `schema_compat` 對該 DB 版本的 (min_reader, min_writer)；查無則 None（C 稿 §5.1）。
pub fn schema_open_verdict(range: &SchemaRangeRecord, db_version: u32, compat: Option<(u32, u32)>) -> SchemaOpenVerdict;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ReleaseRequestKind {
    Install,
    Promote,
    Rollback,
    AdoptImage,
    ManualRestore, // 手動還原的紀錄列：由 `thala volume restore-backup` 在還原複本內直接寫成已處理（outcome＝done），daemon 不處理（§9.5；astra r3 #2）
}

/// CLI（Core UID）寫入、daemon（root）處理的 release 請求（D-20；A 稿 §5.5、C 稿 §9.3）；`ManualRestore` 例外，見上。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ReleaseRequestRecord {
    pub kind: ReleaseRequestKind,
    pub release: Option<ReleaseId>,
    pub source_path: Option<String>,        // Install：只接受 /claim 之下（openat2 RESOLVE_BENEATH｜NO_SYMLINKS、nlink==1）或 image 內建路徑
    pub expect_source_tree: Option<BuildId>,
    pub approved_sha256: Option<Digest>,    // Promote：操作者明確輸入
    pub origin: String,
    pub requested_seq: Seq,
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct VolumeSetKey(pub String);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum VolumeSetStateKind {
    Initializing,
    Complete,
}

/// 每個 volume 根目錄下 `volume-set.json` 的內容（§5.6；D-25；對抗審查 failure-3、failure-4）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct VolumeSetRecord {
    pub format_version: u32, // 1
    pub key: VolumeSetKey,
    pub state: VolumeSetStateKind,
    pub created_unix: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum VolumeSetVerdict {
    FreshInit,                      // 四個 volume 皆空、皆無檔、無 DB → 產生新 key
    ResumeInit { key: VolumeSetKey }, // 初始化中斷：補寫缺檔、重跑 --init（冪等）、補記、標 complete
    Ready,                          // 四份 complete、key 相同、DB 的 volume_identity 相同
    Refuse { detail: String },      // 其餘：key 不符、complete 但 DB 消失、缺檔的 volume 非空、DB 缺 volume_identity
}

/// §5.6 的決策表（純函式）。`files` 為四個 volume（State、Git、Claim、Releases）各自讀到的紀錄；
/// `volume_nonempty` 為缺檔 volume 是否有 `lost+found` 以外的內容；`db_key` 為 DB 內 `volume_identity` 的 key（DB 不存在或 user_version＝0 時 None）。
pub fn volume_set_verdict(
    files: &[(VolumeKind, Option<VolumeSetRecord>)],
    volume_nonempty: &[(VolumeKind, bool)],
    db_user_version: Option<u32>, // None＝DB 不存在；Some(0)＝已建檔但 --init 未提交（§5.6 第 2 列可續跑）；Some(n≥1)＝已初始化（m4-wp1-r3-rulings (c)）
    db_key: Option<&VolumeSetKey>,
) -> VolumeSetVerdict;
```

### 4.7 ship_candidate.rs／merge_queue.rs additive：ship ref 與 queue 推進

```rust
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ShipRefRecord {
    pub ship_candidate: ShipCandidateId,
    pub claim: ClaimId,
    pub reference: String, // refs/thala/ship/<claim>/<ship_candidate>
    pub created_seq: Seq,
    pub recycled_seq: Option<Seq>,
}

/// Merge 的意圖紀錄：CAS 之前在獨立交易寫入；重做時沿用、不重算（D-15；A 稿 §10.2）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MergeIntentRecord {
    pub operation: OperationId,
    pub planned_commit: CommitId, // ＝ship ref commit
    pub planned_tree: TreeId,
    pub expected_old: CommitId,   // 核准時的 target tip
    pub strategy: MergeStrategy,
    pub created_seq: Seq,
}

/// 對帳 Done／ReceiptMissingRecovered 且 claim 仍為 queue head → HeadMerged（Core 端套用，不改 M1 推導）。
/// `ready_seq` 由呼叫端（WP9）自該 claim 的 merge queue entry 取得（m4-wp1-r1-rulings (b)）。
pub fn queue_event_after_merge(
    view: &MergeQueueView,
    claim: &ClaimId,
    ready_seq: Seq,
    reconciliation: &MergeReconciliation,
) -> Option<MergeQueueEvent>;
```

### 4.8 forge.rs（新模組）：conditional refresh 與 external API budget

```rust
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct ForgeObjectKey(pub String); // "pr:<owner>/<repo>#<n>"、"provider:github"

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ForgeRefreshReason {
    Dependency, // 推導需要（只有真正依賴的 claim）
    Periodic,   // ProviderStatus 與已追蹤物件的低頻刷新
    Manual,     // thala refresh --forge
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ForgeRefreshIntent {
    pub key: ForgeObjectKey,
    pub reason: ForgeRefreshReason,
    pub claim: Option<ClaimId>,
    pub requested_seq: Seq,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ForgeResponseKind {
    Fresh,                                                        // 200
    NotModified,                                                  // 304
    Forbidden { retry_after_secs: Option<u64>, reset_unix: Option<u64> },  // 403
    TooManyRequests { retry_after_secs: Option<u64>, reset_unix: Option<u64> }, // 429
    NotFound,
    Malformed,
    Transport,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ForgeEtagRecord {
    pub key: ForgeObjectKey,
    pub etag: Option<String>,
    pub last_response: ForgeResponseKind,
    pub fetched_unix: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ExternalApiBudgetFacts {
    pub window_start_unix: u64,
    pub window_secs: u64,         // 3600
    pub limit_requests: u32,      // O-06 預設 1000
    pub used_requests: u32,       // 所有請求都計（含 304、失敗）；spawn gh 之前即在交易內計入，結果未知也不退回（D-30；astra r1 #15）
    pub backoff_until_unix: Option<u64>,
    pub consecutive_failures: u32,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ForgeRefreshVerdict {
    Allowed,
    Deferred { until_unix: u64 },        // backoff 中
    BudgetExhausted { until_unix: u64 }, // 視窗額度用完
}

pub fn forge_refresh_verdict(budget: &ExternalApiBudgetFacts, now_unix: u64) -> ForgeRefreshVerdict;
pub fn forge_budget_after(budget: &ExternalApiBudgetFacts, response: &ForgeResponseKind, now_unix: u64) -> ExternalApiBudgetFacts;
/// dependency scope：只回推導正在等待 PR 觀測的 claim 所需的 key（L2467）。
pub fn forge_refresh_needed(facts: &ClaimFacts, trace: &DerivationTrace, repo_slug: &str, now_unix: u64) -> Vec<ForgeObjectKey>; // repo_slug 來自 ForgeAccessRecord（m4-wp1-r2-rulings (d)）
```

### 4.9 replacement_fence.rs additive：installer 十七步

```rust
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct InstallerRunId(pub String);

/// §19.1 L2366–2388 的十七步，順序即列序。
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum InstallerStepKind {
    AcquireLock,
    EstablishFence,
    VerifyFenceEffective,
    StopLegacy,
    AwaitShutdownAck,
    AuthorityScan,
    VerifyZero,
    StopIfAnyFailed,     // 第 8 步：條件分支（L2377～L2379），不是必經的保留動作
    VerifyNoAutoRestart,
    RemoveLegacy,
    VerifyAbsent,
    InstallThala,
    InitializeSqlite,
    Doctor,
    ProductionSmoke,
    EnableThala,
    ReleaseLock,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LegacyScanRecord {
    pub non_terminal_claims: Vec<String>, // 只有 done／reject 算 terminal（L2421）
    pub active_attempts: u32,
    pub pending_effects: u32,             // 含未對帳 git 操作
    pub live_writers: Vec<String>,        // 程序與 writer
    pub scanned_unix: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum InstallerStopReason {
    LockHeld,
    LockHolderDead { run: InstallerRunId }, // 前次 run 未完成且持有者已死：一般重跑拒絕，須 --recover（D-21）
    FenceIneffective { surface: String },
    ShutdownNotAcknowledged,
    NonTerminalClaims,
    ActiveAttempts,
    PendingEffects,
    LiveWriters,
    WriterCanRestart { writer: String },
    AbsenceNotVerified,
    InstallFailed,
    DoctorFailed,
    SmokeFailed,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct InstallerRunRecord {
    pub id: InstallerRunId,
    pub step: InstallerStepKind,
    pub fence: ReplacementFence,        // M2 既有 reducer 的狀態
    pub first_scan: Option<LegacyScanRecord>,
    pub post_shutdown_scan: Option<LegacyScanRecord>,
    pub stopped: Option<InstallerStopReason>,
    pub deletion_started: bool,
    pub recovered_from: Option<InstallerRunId>, // `resume --recover` 接手的前一個 run
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub install_progress: Option<InstallProgressRecord>, // 第 12 步的子狀態（D-29）
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub aborted: bool, // `thala-installer abort` 完成後為 true（m4-g4-r1-rulings (b)）
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target: Option<InstallerTargetRecord>, // 第 1 步取得 lock 後寫入；續做、--recover、abort 前比對（m4-wp12-r1-rulings (a)）
    pub journal_seq: u64,
}

/// C9 第 12 步的子狀態與第 15 步的 smoke 身分；每完成一項先寫 journal 再做下一項（D-29；對抗審查 failure-11、astra r1 #14）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct InstallProgressRecord {
    pub installer_run_label: String,              // volume 與容器的 `thala.installer-run` label 值
    pub container_started: bool,                  // 12a：`up --fresh`／`--resume-fresh` 成功
    pub volume_set_key: Option<VolumeSetKey>,     // 12a 完成後以 `thala-ctl volume-key` 讀回
    pub repo_seeded: bool,                        // 12b：`seed-repo --if-same`＋`reload`
    pub healthy: bool,                            // 12c：`thala-ctl health` 退出 0
    pub smoke_claim: Option<ClaimId>,             // 15：提交前先寫入 journal 的固定 smoke claim id（`smoke-<run id>`），跨 recovered run 沿用
    pub smoke_submitted: bool,                    // 15：`submit --smoke` 成功，或確認同 id、同內容的 claim 已存在
    pub smoke_done: bool,                         // 15：該 smoke claim 已 done
}

/// 本 run 操作的 legacy 根目錄身分；續做、`--recover`、`abort` 前以目前的正規化路徑與 (device, inode) 比對，不符即拒絕（m4-wp12-r1-rulings (a)）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct InstallerTargetRecord {
    pub root: String,  // 正規化後的絕對路徑
    pub device: u64,
    pub inode: u64,
}

/// installer lock 檔的持有者紀錄；互斥由 flock 保證，本紀錄只供判斷持有者是否已死（D-21；C 稿 §11.4）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct InstallerLockRecord {
    pub run: InstallerRunId,
    pub pid: u32,
    pub start_time_ticks: u64, // /proc/<pid>/stat 第 22 欄
    pub nonce: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum InstallerStepEvent {
    LockAcquired,
    LockBusy,
    FenceEstablished,
    FenceProbe { surface: String, rejected: bool },
    LegacyStopped,
    ShutdownAcked { acknowledged: bool },
    Scanned(LegacyScanRecord),
    AutoRestartProbe { writer: String, can_restart: bool },
    RemovalProgress { finished: bool },
    AbsenceVerified { absent: bool },
    StepSucceeded,
    StepFailed { detail: String },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum InstallerStepOutcome {
    Advance(InstallerStepKind),
    Stop(InstallerStopReason),
    Done,
}

/// 純狀態機；以 fence_apply 檢查 DeleteRefusal，任一檢查失敗只能 Stop（L2377–2379、L2394）。
pub fn installer_next(run: &InstallerRunRecord, event: &InstallerStepEvent) -> (InstallerRunRecord, InstallerStepOutcome);
```

### 4.10 projection.rs／skill.rs additive：doctor 與 skill 來源

```rust
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum VolumeKind {
    State,
    Git,
    Claim,
    Releases,
    Skills,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct VolumeUsageRecord {
    pub volume: VolumeKind,
    pub total_bytes: u64,
    pub available_bytes: u64,
    pub thala_bytes: Option<u64>, // 有上限的目錄掃描；逾時則 None
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DiskWatermarkCondition {
    Normal,
    Warn,
    Critical,
}

pub fn disk_condition(usage: &VolumeUsageRecord, warn_bytes: u64, critical_bytes: u64) -> DiskWatermarkCondition;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ThalaRefResidueRecord {
    pub prefix: String,   // refs/thala/candidates、refs/thala/ship、其他
    pub count: u32,
    pub residual: u32,    // 不屬於任何未結 claim 或保留政策者
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DoctorView {
    pub orphan_worktrees: u32,
    pub residual_local_branches: u32,
    pub temporary_refs: u32,
    pub candidate_refs: u32,
    pub entries: Vec<DoctorEntry>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub volumes: Vec<VolumeUsageRecord>,          // M4 additive
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub worktree_bytes: Option<u64>,              // M4 additive（L1709）
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub thala_refs: Vec<ThalaRefResidueRecord>,   // M4 additive
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DoctorKind {
    // M3 十六種不變（SkillInvalid … SnapshotIsolated），以下 M4 additive：
    SkillInvalid, AgentUnavailable, WorktreeKept, WorktreeIsolated, WorktreeCleanupFailed,
    WorktreeAddFailed, LocalBranchResidual, TemporaryRefResidual, CandidateRefCount,
    UidSeparationUnavailable, CredentialNotCopied, SharedArtifactDir, JobUndetermined,
    CoreRestartsExhausted, TickSlow, SnapshotIsolated,
    DiskWarn,
    DiskCritical,
    UidPoolExhausted,
    UidLeaseHeld,
    CredentialSourceMissing,
    CredentialRevokeFailed,
    ReleaseIncompatible,
    ReleaseRolledBack,
    ForgeBudgetExhausted,
    ForgeDegraded,
    RetentionFailed,
    ThalaRefResidual,
    SkillGenerationIncomplete,
    CredentialRefreshedInAttempt, // D-22
    DockerApiReachable,           // D-12（ack 下常駐，或週期探測發現可連；error 級）
    ApiBudgetExhausted,           // pi profile 剩餘不足一個 job 的預留
    StorageFault,                 // 底層儲存回 EIO／EROFS／ENOSPC（§11.2 儲存故障閂；寫不了 DB 時只出現在 health）
    ObjectImportRejected,         // 收取時 attempt 物件匯入共用 store 失敗（D-2；§8.5）
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SkillSourceRecord {
    pub generation: String,               // "gen-<n>"（current 的解析結果）
    pub complete_marker: Option<Digest>,  // .complete 內容 digest
}

// SkillListSnapshot additive：
//   #[serde(default, skip_serializing_if = "Option::is_none")] pub source: Option<SkillSourceRecord>,

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum InitStateKind {
    Running,
    Backoff,
    RestartsExhausted,
    Stopping,
}

/// thala-init 寫的 `/run/thala/init-health.json`（thala-init 手寫 JSON、無 serde 依賴；daemon 與 `thala health` 以本型別解析）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct InitHealthRecord {
    pub format_version: u32,
    pub runtime_instance_id: String,
    pub state: InitStateKind,
    pub daemon_starts: u32,
    pub window_restarts: u32,
    pub last_exit: Option<String>, // 「exited 1」「signaled 9」「spawn_failed」之類固定格式
    pub updated_unix: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RefreshKind {
    AgentDiscovery,
    CredentialPoll,
    ForgeRefresh,
    DiskSample,
    DockerApiProbe, // D-12 週期探測（對抗審查 failure-13）
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RefreshFreshnessRecord {
    pub kind: RefreshKind,
    pub last_ok_unix: Option<u64>,
    pub last_error: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ReleaseStatusView {
    pub current: Option<ReleaseId>,
    pub previous: Option<ReleaseId>,
    pub current_sha256_prefix: String,
    pub schema_version: u32,
    pub monitor_wire: u32,
    pub promotion: Option<PromotionStateKind>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ApiBudgetStatusView {
    pub profile: String,
    pub budget: BudgetId,
    pub limit: Units,
    pub reserved: Units,
    pub settled: Units,
    pub overrun: Units,
    pub remaining: Units, // 已扣 overrun
}

// RuntimeStatusView additive（皆 #[serde(default)]；因 deny_unknown_fields，MONITOR_WIRE 由 1 升 2，O-25）：
//   init: Option<InitHealthRecord>, gates: Vec<DispatchGateRecord>, release: Option<ReleaseStatusView>,
//   refresh: Vec<RefreshFreshnessRecord>, volumes: Vec<VolumeUsageRecord>,
//   api_budgets: Vec<ApiBudgetStatusView>, forge: Option<ExternalApiBudgetFacts>
// ClaimStatusView additive：fallback: Option<FallbackTrace>, cost: Option<CostView>
```

### 4.11 thala-daemon 與 thala-store 型別

```rust
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DeploymentKind {
    Local,     // M3 行為（非容器；可同 UID opt-in）
    Container, // 容器模式：禁止退回同 UID（D-8）
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ForgeAccessRecord {
    pub repo_slug: String,          // owner/repo
    pub token_file: String,         // 憑證來源目錄下相對路徑
    pub hourly_request_limit: u32,  // O-06
    pub periodic_secs: u64,
}

/// daemon 與 Core 遇儲存故障時寫的 `/run/thala/storage-fault.json`（tmpfs；DB 本身可能寫不了；§11.2）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct StorageFaultRecord {
    pub first_unix: u64,
    pub last_unix: u64,
    pub writer: String,       // "daemon" 或 "core"
    pub errno_class: String,  // "eio"、"erofs"、"enospc"、"sqlite_ioerr"、"sqlite_readonly"、"sqlite_full" 之一
    pub detail: String,       // 不含 secret 的固定格式訊息
    pub consecutive_failures: u32,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DiskWatermarkRecord {
    pub warn_bytes: u64,     // O-19 預設 100 GiB
    pub critical_bytes: u64, // 預設 10 GiB
    pub critical_pauses_launch: bool, // 預設 true；false＝只告警（O-19，評審三 blocker J3-C3）
}

// DaemonConfig additive（皆有預設值；Local 部署可省略）：
//   deployment: DeploymentKind, repo_id: String,
//   discovery_interval_secs: u64 (600), skill_scan_interval_secs: u64 (60), credential_poll_secs: u64 (30),
//   uid_pools: BTreeMap<UidPoolKind, Vec<(u32, u32)>>, discovery_uid: Option<(u32, u32)>, forge_uid: Option<(u32, u32)>,
//   api_profiles: Vec<ApiProfileRecord>（M4 至多一個）, api_budget_limits: BTreeMap<String, Units>（key＝profile）,
//   docker_api_reachable_ack: bool (false；D-12), docker_probe_secs: u64 (300；D-12 週期探測),
//   release_probe_uid: Option<(u32, u32)>（23012；D-20）, release_probe_timeout_secs: u64 (10),
//   storage_probe_secs: u64 (30；§11.2 儲存故障閂的寫入探測間隔),
//   quota_reservation_pct: BTreeMap<Persona, u8>, weekly_quota_ttl_secs: u64,
//   forge: Option<ForgeAccessRecord>, disk: DiskWatermarkRecord,
//   release_health_secs: u64 (120), backup_keep: u32 (3), log_file_max_bytes: u64,
//   object_import_timeout_secs: u64 (120；§8.5 匯入與 wrapper 量測的每個 git 呼叫；SP3 §1.4)
// RuntimePaths additive：release_root、credential_source_dir、credential_cache_dir、candidate_test_root、job_tmp_root、
//   attempt_objects_root（/claim/attempt-objects，D-2）、release_probe_root（/claim/release-probe，D-20）、
//   import_quarantine_root（/git/.thala-import，§8.5；SP3 §1.4）

/// gh CLI 的 anti-corruption port（§22 L2762 選 CLI；fake gh 可在無網路下測）。
pub trait ForgePort {
    fn fetch(&self, key: &ForgeObjectKey, etag: Option<&str>) -> Result<ForgeFetchRecord, ForgeError>;
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ForgeFetchRecord {
    pub response: ForgeResponseKind,
    pub etag: Option<String>,
    pub body: Option<SnapshotBody>, // 已驗證的 PullRequest／ProviderStatus
}

#[derive(Debug, thiserror::Error)]
pub enum ForgeError {
    #[error("gh 無法啟動：{0}")]
    Spawn(String),
    #[error("gh 逾時")]
    Timeout,
}

#[derive(Debug, thiserror::Error)]
pub enum ReleaseError {
    #[error("release 檔 digest 與核准值不符")]
    DigestMismatch,
    #[error("release 目錄不是唯讀或擁有者不是 root")]
    NotImmutable,
    #[error("備份失敗：{0}")]
    Backup(String),
    #[error("install 來源路徑不安全：{0}")]
    UnsafeSource(String), // 路徑任一段為 symlink、跨檔案系統、非一般檔或 nlink≠1（failure-12）
    #[error("release-probe 探測失敗：{0}")]
    Probe(String),        // 逾時、rlimit、輸出不可解析、探測後 UID 仍有程序（failure-2）
    #[error("I/O：{0}")]
    Io(String),
}

/// C9 legacy 的抽象；M4 只有 fixture 實作（cortex 實作屬 M6，不編進 M4）。
pub trait LegacyAdapterPort {
    fn establish_fence(&self) -> Result<(), InstallerError>;
    fn probe_surfaces(&self) -> Result<Vec<(String, bool)>, InstallerError>; // (surface, 寫入是否被拒)
    fn stop_and_disable(&self) -> Result<(), InstallerError>;
    fn shutdown_acknowledged(&self, timeout_secs: u64) -> Result<bool, InstallerError>;
    fn authority_scan(&self) -> Result<LegacyScanRecord, InstallerError>;
    fn writers_can_restart(&self) -> Result<Vec<(String, bool)>, InstallerError>;
    fn remove_all(&self) -> Result<(), InstallerError>;
    fn verify_absent(&self) -> Result<bool, InstallerError>;
    fn lift_fence_and_reenable(&self) -> Result<(), InstallerError>; // 只供 abort（第 10 步開始前）
    fn restart_period_secs(&self) -> u64; // adapter 宣告的 writer／scheduler 重啟週期；第 9 步觀察窗＝max(2 × 本值, 30 秒)（T-27）
}

/// 第 12～16 步（安裝 Thala 容器、放入 fixture repo、初始化、doctor、smoke、開放 intake）；production 實作呼叫 `thala-ctl`
/// 的 `up --fresh｜--resume-fresh --intake-closed --installer-run <id>`、`volume-key`、`seed-repo --if-same`、`reload`、`health`、
/// `exec doctor --strict`、`exec submit --smoke`、`exec intake open`（§3.5「C9 引用」欄）。每個方法都必須可重做（D-29）。
pub trait InstallTargetPort {
    /// 12a：`progress.container_started` 為 false 時建立；已有 label 的 volume／容器時以 `--resume-fresh` 續做；回傳 volume-set key。
    fn install(&self, progress: &InstallProgressRecord) -> Result<VolumeSetKey, InstallerError>;
    /// 12b：`seed-repo --if-same <fixture bundle>`＋`reload`。
    fn seed_repo(&self) -> Result<(), InstallerError>;
    fn initialize_clean_state(&self) -> Result<(), InstallerError>;
    fn doctor_clean(&self) -> Result<bool, InstallerError>;
    /// 12c：`thala-ctl health` 退出 0 即 true（m4-g4-r1-rulings (b)）。
    fn health(&self) -> Result<bool, InstallerError>;
    /// 15a：以 `progress.smoke_claim` 冪等提交（同 id、同內容視為已提交；m4-wp12-r1-rulings (b)）；成功後 Engine 先寫 `smoke_submitted` 再等待。
    fn submit_smoke(&self, progress: &InstallProgressRecord) -> Result<(), InstallerError>;
    /// 15b：該 smoke claim 是否已 done。
    fn smoke_done(&self, progress: &InstallProgressRecord) -> Result<bool, InstallerError>;
    fn enable_intake(&self) -> Result<(), InstallerError>;
}

#[derive(Debug, thiserror::Error)]
pub enum InstallerError {
    #[error("installer lock 已被持有")]
    LockHeld,
    #[error("legacy adapter：{0}")]
    Adapter(String),
    #[error("journal：{0}")]
    Journal(String),
    #[error("目標路徑不在 adapter 宣告的根目錄內")]
    OutsideRoot,
}

/// thala-store 開檔入口（`open_checked`、`open_for_migration`、`open_read_only`、test-support 的 `open_path`）的回傳值：
/// SQLite 連線與維護鎖檔 `<db>.maint` 的共享鎖同生命週期（§9.5、§9.7；D-26；astra r3 #1）。
/// 實作 `Deref`／`DerefMut`（Target＝`rusqlite::Connection`），既有以 `&Connection`／`&mut Connection` 為參數的函式不改簽名。
/// 欄位宣告順序即 drop 順序：先關連線、再釋放鎖；不提供拆開兩者的方法。
pub struct StoreConnectionReceipt {
    connection: rusqlite::Connection,
    maintenance_lock: std::fs::File, // std `File::try_lock_shared` 取得（Linux 為 flock(2)）；std 開檔一律 close-on-exec
}

// thala-store StoreError additive 變體：
//   SchemaNewerThanBinary { db: u32, max_known: u32 }   // F4
//   SchemaNeedsMigration { db: u32, required: u32 }     // 不得 migrate 的開檔入口
//   UidPoolExhausted { pool: UidPoolKind }
//   SubscriptionReservation(SubscriptionReservationError)
//   IntakeClosed                                         // D-18：submit 被 IntakeClosed gate 拒絕（CLI 退出碼 3）
//   ReleaseSwitchInProgress                              // ReleaseSwitch gate 期間的全部業務寫入（同一交易內判定；CLI 退出碼 3，「維護中」；astra r1 #9）
//   MaintenanceInProgress                                // 維護鎖被還原程序以排他方式持有：共享鎖等待逾時（BUSY_TIMEOUT_MS），或排他鎖取不到（§9.5、§9.7；CLI 沿用退出碼 4；astra r3 #1）
//   MaintenanceLockInvalid(String)                       // 鎖檔是 symlink 或非一般檔、描述元與 `<db>.maint` 不是同一檔，或 euid 0 而 state.db 不存在（不代建；§9.7）
```

`ForgeFetchRecord` 雖不是 serde 型別，仍以 Record 後綴命名以通過 naming lint。`StoreConnectionReceipt` 同理：它持有連線與鎖、不是資料型別，以 Receipt 後綴命名（「持有維護共享鎖」的憑據）。

### 4.12 散文引用的非型別名稱與既有型別（naming lint 用）

```text
ReadyJob NoEligibleAgentModel HeadMerged ClaimNotReady ClaimClosed ExpectedTargetMismatch ExpectedSourceMissing
ProviderRejected ReceiptMissingRecovered NotInHistory TreeMismatch StrategyMismatch MergeCommit ResultTree
UidSeparated SameUidOptIn ConfirmedAbsent ForeignProcess ExitedWithoutTerminal KeepForDoctor
AvailableQuotaUnknown UnavailableDoctor SkipToNext WaitingOnly TemporarilyUnavailable AllowedAfterSubscriptions
GitSnapshot PullRequest ProviderStatus AgentCapability GitTargetTip SkillList CreatePullRequest CloseIssue
RecycleCandidateRef DeleteBranch FormShipCandidate CreateCandidateRef CursorExpired ConfigInvalid InvalidData
BootEpoch AzureOpenAi LiteLlm RealJobEvent FreeCommand HarnessEvents ApiResponse CandidateTest
HotSwitch DrainThenSwitch RequiresImageUpgrade WaitingDrain BackedUp RollingBack RolledBack DiskCritical
ReleaseSwitch IntakeClosed NotModified TooManyRequests BudgetExhausted AcquireLock EstablishFence
VerifyFenceEffective AwaitShutdownAck AuthorityScan VerifyZero StopIfAnyFailed VerifyNoAutoRestart RemoveLegacy
VerifyAbsent InstallThala InitializeSqlite ProductionSmoke EnableThala ReleaseLock LockHeld LockHolderDead FenceIneffective
WriterCanRestart DiskWarn UidPoolExhausted UidLeaseHeld CredentialSourceMissing CredentialRevokeFailed
ReleaseIncompatible ReleaseRolledBack ForgeBudgetExhausted ForgeDegraded RetentionFailed ThalaRefResidual
SkillGenerationIncomplete SchemaNewerThanBinary SchemaNeedsMigration StageOccupied CoreRestartsExhausted
UidSeparationUnavailable CredentialNotCopied SnapshotIsolated JobUndetermined MergeResultMismatch
FixtureLegacy RangeInclusive AlreadyCollected JobUnits KiloTokens Unobservable MonitorWire ReadWrite ReadOnly
NeedsMigration TooNew Install Promote Rollback AdoptImage Running Backoff RestartsExhausted Stopping
AgentDiscovery CredentialPoll ForgeRefresh DiskSample CredentialRefreshedInAttempt DockerApiReachable
ApiBudgetExhausted DispatchGateChanged ReleaseChanged DiskAlert ReleaseSwitchInProgress
Squash Rebase Observe Healthy Requested Refused Switched Collected Pi Drain Intended Materialized Alive Unreadable
Blocked Status Archive CostControlOptionEvaluation Overspend Rehashed CompatEvaluated CurrentSwitched SchemaOlderThanDb
Failed Succeeded Ok Err Some Done Missing Periodic Manual Transport Malformed Timeout MergeQueueHeadMismatch
GitAfterRefUpdateBeforeResult GitMergeAfterIntentBeforeCas ProtocolMismatch OutsideRoot Establish
RequestDestructiveDelete DeleteAllowed Advance Stop ShutdownNotAcknowledged AbsenceNotVerified InstallFailed DoctorFailed
SmokeFailed WorktreeKept WorktreeCleanupFailed InstallerFence RestartSourceActive
TestSupportBuild HostDiskLow DockerApiProbe StorageFault ObjectImportRejected Initializing Complete FreshInit ResumeInit
Ready Refuse Release TestSupport UnsafeSource Probe CoreInitBeforeCommit CandidateChecks
DanglingSymlink TargetOutsideRoot SemanticRepair BranchMutation AgentCapacity RunningJob AlreadyRunning
ManualRestore MaintenanceInProgress MaintenanceLockInvalid DerefMut LockFileEx
```

其中 `InstallerFence`（B 稿，改名 `IntakeClosed`）與 `RestartSourceActive`（C 稿，對應 `WriterCanRestart`）只在 §0 對照表與 fixture 來源註記中出現，不是合成稿的型別或變體。`DerefMut`（Rust 標準 trait）與 `LockFileEx`（Windows 檔案鎖 API）只在 §9.7、§13.6 第 33 列說明維護鎖的實作時出現（astra r3 #1）。

既有型別（不重新宣告，散文直接引用）：`DaemonConfig`、`RuntimePaths`、`HarnessCommandTable`、`ReplacementFence`、`FenceEvent`、`DeleteRefusal`、`MergeReceipt`、`MergeReconciliation`、`MergeStrategy`、`GitOperation`、`GitOperationResult`、`OperationId`、`CommitId`、`TreeId`、`ShipBinding`、`ShipCandidate`、`MergeQueueEvent`、`MergeQueueView`、`SubscriptionAvailability`、`AvailabilityDecision`、`ResourceFacts`、`Budget`、`BudgetId`、`BudgetOwner`、`BudgetScope`、`LedgerKind`、`LedgerEntry`、`LedgerError`、`Units`、`BuildId`、`Digest`、`JobRef`、`JobIsolation`、`Persona`、`SnapshotBody`、`SkillListSnapshot`、`DoctorEntry`、`DoctorView`、`DoctorKind`、`ClaimFacts`、`DerivationTrace`、`AgentModel`、`ApiFallback`、`LoginState`、`StoreError`、`OutcomeUnknown`、`GitCli`、`RuntimeInstanceSource`、`DerivedViewRecord`、`RuntimeStatusView`、`ClaimStatusView`、`NotificationKind`、`MonitorProtocolVersion`、`MonitorError`、`HarnessKind`、`HarnessCommandKind`、`ExpectedResult`、`VerificationKind`、`CrashPoint`、`TestRuntime`、`BlockedReason`、`LaunchRefusal`、`FailureClass`、`SnapshotKind`、`GitOperationKind`、`ExecutedArtifact`、`ClaimId`、`Seq`、`LaunchRecord`、`SkillInvalidReason`、`ProduceReason`。

### 4.13 新 pub 型別定稿（C 稿 §4.11 移植；字母排序，供 `EXACT_WHITELIST` 抽取核對）

```text
ApiBudgetStatusView ApiEndpointKind ApiProfileRecord BudgetUnitKind BuildFlavorKind CostView
CredentialGrantId CredentialGrantRecord CredentialGrantStateKind DeploymentKind DiskWatermarkCondition DiskWatermarkRecord
DispatchGateReason DispatchGateRecord ExternalApiBudgetFacts FallbackSkipRecord FallbackTrace ForgeAccessRecord
ForgeError ForgeEtagRecord ForgeFetchRecord ForgeObjectKey ForgePort ForgeRefreshIntent
ForgeRefreshReason ForgeRefreshVerdict ForgeResponseKind InitHealthRecord InitStateKind InstallProgressRecord
InstallTargetPort InstallerError InstallerLockRecord InstallerRunId InstallerRunRecord InstallerStepEvent
InstallerStepKind InstallerStepOutcome InstallerStopReason LegacyAdapterPort LegacyScanRecord MergeIntentRecord
PromotionEvent PromotionId PromotionOutcome PromotionStateKind QuotaSourceKind QuotaWindowKind
QuotaWindowRecord RefreshFreshnessRecord RefreshKind ReleaseCompatVerdict ReleaseError ReleaseId
ReleaseIncompatReason ReleaseManifestRecord ReleasePromotionRecord ReleaseRequestKind ReleaseRequestRecord ReleaseStatusView
RuntimeContractFacts SchemaOpenVerdict SchemaRangeRecord SettlementOutcome ShipRefRecord SkillSourceRecord
StorageFaultRecord StoreConnectionReceipt SubscriptionReservationError SubscriptionReservationRecord ThalaRefResidueRecord UidLeaseFacts UidLeaseId
UidLeaseRecord UidPoolKind UidReleaseCondition UsageRecord UsageSourceKind VolumeKind
VolumeSetKey VolumeSetRecord VolumeSetStateKind VolumeSetVerdict VolumeUsageRecord
（共 84 個）
```

上列每個名稱都在 §4.2～§4.11 的 code block 以 `pub struct|enum|trait` 宣告一次，且以 `SUFFIX_WHITELIST` 結尾；既有型別的 additive 變更（`HarnessKind`、`ResourceFacts`、`DoctorView`、`DoctorKind`、`RuntimeStatusView`、`ClaimStatusView`、`SkillListSnapshot`、`DaemonConfig`、`RuntimePaths`、`StoreError`、`NotificationKind`）不列入。

---
## 5. 容器生命週期：thala-init、runtime instance、volume 身分、C8-A／B／C、drain（S1、S6 的 C8-C、X1、X2）

### 5.1 thala-init（T-01；新 crate `crates/thala-init`，只依賴 libc）
- **形式**（L2846）：極小 Rust binary，無 async、無 SQLite、無業務邏輯；Linux 專用（Windows target 編譯成印出「不支援」即退出的 main，維持 `cargo check --target x86_64-pc-windows-gnu` 綠）。
- **啟動**：(1) 以 `getrandom` 產生 16 bytes，instance id＝`ci-`＋32 hex；寫 `/run/thala/instance-id`（0644，只供診斷）與 `/run/thala/init-health.json`（`InitHealthRecord`，tmp＋fsync＋rename 原子寫，0644；每次狀態變化重寫）；(2) 清除自身環境，以白名單環境（`PATH`、`LANG`、`THALA_CONFIG`、`THALA_RUNTIME_INSTANCE_ID`）exec 出 daemon（fork＋exec，daemon 是 thala-init 的 child）；(3) 不設 `PR_SET_CHILD_SUBREAPER`；只對 daemon 的 pid 做 `waitpid`。
- **重啟迴圈**：daemon 結束（任何退出碼或訊號）→ 若 thala-init 已收到 SIGTERM，thala-init 以 0 退出；否則依序等待 1、2、4、8、16、32、60、60… 秒後重啟。daemon 連續存活超過 600 秒則 backoff 歸零。滑動 600 秒視窗內第 10 次重啟前，把 init 健康檔的 `state` 寫成 `restarts_exhausted`（附次數、最後退出狀態、時間）並**停止重啟**、自身保持存活（容器不退出，操作者可 `docker exec`）（L1756「超過即把容器標為 unhealthy 並停止派工」；daemon 不在就不會 launch）。執行中的 job 不受影響（它們不在 daemon 的 session）。
- **訊號**：
  - SIGTERM／SIGINT（docker stop 經 tini 轉來）→ 轉送 SIGTERM 給 daemon（daemon 依 m3 §6.1.2 L2319 優雅關閉：停 launch、停 monitor、停 Core、不殺 job）→ 等 daemon 退出（上限 50 秒，小於 `docker stop -t 60`；第二次 SIGTERM 立即結束）→ thala-init 退出 → tini 退出 → 容器停止，kernel 終止容器內剩餘程序（含 job）。**這是 C8-C 語意**，不是 drain（Z27）。這是對 L1756「轉發 SIGTERM 進入 drain」字面的偏離，編排者暫定、待 owner 裁決 O-27：未 drain 就 `docker stop` 會終止執行中 job（claim state 不丟，確認不存在後新 attempt）；要保住 job 必須先走 `thala-ctl down`（有 active job 時預設拒絕）或 `upgrade-image`（先 drain）（§16 第 22 項）。
  - SIGHUP（`thala-ctl reload`／`thala-ctl init-reset`）→ 歸零計數、`state` 寫回 `running`；daemon 在執行中則先轉送 SIGTERM、等其退出（上限 50 秒）再立即重啟（設定重載），daemon 不在則立即重啟。runtime instance 不變、job 不斷（D-11；C 稿的 SIGHUP 重載與 SIGUSR1 重置合併為一個訊號）。
  - SIGCHLD：只處理 daemon；不收割其他 pid（它們不是 thala-init 的 child）。
- **寬限時間統一**（評審一 blocker J1-A5）：thala-init 等 daemon 50 秒；`thala-ctl down` 一律 `docker stop -t 60`；daemon 的優雅關閉（m3 §6.1.2）只做停 launch、停 monitor、停 Core（core-stop 上限 30 秒），不等 job；要等 job 結束只能用 drain（§5.7）。
- **thala-init 自身死亡**：tini 的主 child 結束 → 容器停止＝C8-C。這是可接受的（L1756「唯一不隨 daemon 退出的 process」；它本身不升級，變更視為 image upgrade）。

### 5.2 daemon 啟動序列（M4 在 m3 §6.1.1 前段追加；每一步都可被 kill，重啟後同序列冪等完成）
1. 載入設定；`deployment = container` 時檢查：job HOME 等路徑段不含 `.claude`（A6）、`release_root`／`credential_source_dir` 已設定。
2. **容器環境檢查**（容器模式；任一失敗 → stderr 寫具體原因、doctor 檔寫入、非零退出，由 thala-init backoff）：`/proc/1/status` 可讀且其他 UID 的 `/proc/<pid>/stat` 可讀（F5）；`/var/run/docker.sock` 不存在；連 host 閘道 2375／2376 失敗（D-12，1 秒逾時；設定 `docker_api_reachable_ack=true` 時改為記 doctor error `DockerApiReachable` 後繼續）；CapEff 不含六項以外的 capability（§3.6）；容器內沒有 UID 等於憑證來源檔擁有者（§3.4）；rootfs 唯讀（嘗試寫 `/opt/thala/.probe` 必須 EROFS）；`THALA_RUNTIME_INSTANCE_ID` 已注入（§5.4）。docker API 探測之後每 `docker_probe_secs`（預設 300）重做一次，結果寫 `refresh_freshness(kind=docker_api_probe)`；執行中變成可連 → `DockerApiReachable` gate（§3.6、§5.7；對抗審查 failure-13）。
3. **volume 身分**（§5.6 決策表，`volume_set_verdict`）：`Refuse` 即拒絕啟動並列出不符處；`FreshInit` 產生新 key、四份 `volume-set.json` 以 `state=initializing` 原子寫入；`ResumeInit` 補寫缺檔（只寫到空 volume）。
4. **root 布局**（§8.2）：只建立**缺少的**目錄（含 `.git/worktrees`；SP1 §3 實測空目錄會在 daemon 啟動後消失）；既有項目擁有者或權限不符不自動修正，容器模式下即拒絕啟動並列出逐項原因，不退回同 UID（D-8）。修正只走 `thala-ctl exec-root admin init-layout --repair`。
5. **DB 開啟與首次初始化**（D-25；對抗審查 failure-3、failure-4）：daemon 一律以不 migrate 的 `open_checked` 開檔（§9.7；開檔之前先取 `state.db.maint` 的維護共享鎖、持有到連線關閉，astra r3 #1）。第 3 步判定為 `FreshInit` 或 `ResumeInit` 時依序（每步冪等）：(a) 依 §9.6 第 1 項把 image 內建 release 種入 `/releases/current`（只動檔案系統；`release_seed.rs`，不經 release-probe 與 promotion，WP4a-2）；(b) DB 不存在或 `user_version == 0` → 以 Core UID 執行 `/releases/current/thala-core --init --volume-set-key <key>`（新旗標）：**同一交易**內套用 migration 1～5（含 0005 插入的 `schema_compat` 列）、寫 `IntakeClosed` gate、寫 `volume_identity`，提交後退出（`open_for_migration` 同時以 Core UID 建立維護鎖檔 `state.db.maint`，§9.7；SP1 §3 實測 daemon 不自建 DB，現行 `thala-core` 只解析 `--config`、`--isolation`、`--runtime-instance`，`crates/thala-daemon/src/bin/thala-core.rs:98`～`:100`）；DB 已存在且 `volume_identity` 的 key 與 volume-set key 相同 → 跳過；(c) 以 insert-if-absent 補記 `release_records`、`image_builtin_releases` 與本 image 的第一筆 `image_adoptions`（D-31）；(d) 四份 `volume-set.json` 原子改寫為 `state=complete`。任一步之間崩潰，下次啟動第 3 步重判為 `ResumeInit`、從 (a) 冪等重做；初始化期間只要 DB 已提交 schema，`IntakeClosed` gate 就一定同時存在（F-VOL4）。`user_version` 不在 daemon 範圍 → 若存在進行中的 promotion 或 image 內建 release 待採用，交 §9 的流程；否則拒絕啟動（`SchemaNeedsMigration`／`SchemaNewerThanBinary`）。
6. **release**：§9.6 的 image 內建 release 規則與未完成 promotion 的續做。
7. **憑證快取**：從 `/run/thala-cred-src` 複製到 `/run/thala/cred`（§8.4）；撤銷殘留授予（`Intended`／`Materialized` 且 job 已收取者）。
8. **UID 租約對帳**（§8.1）：前一 runtime instance 的租約，其 UID 在新容器內必然沒有程序，daemon 直接寫 `processes_cleared_seq`；本 instance 的租約（daemon 自身重啟，job 可能仍在執行）依 §8.1 的分層重算、不動執行中的程序；release-probe UID 若有程序，一律視為前次崩潰的殘留而回收（§9.2）。
9. **dispatch gate 載入**（§5.7）；有未關閉 gate 則 launch 停用。origin＝down 的 `Drain` gate 若記錄的 runtime instance 與本次不同，待第 10 步的 runtime instance 閘門通過且 Core 就緒後由 daemon 自動關閉（astra r1 #13）。
10. 接 m3 §6.1.1 原序列：runtime instance 與 epoch 閘門（§5.4）、Core spawn（由 `/releases/current`，§9.6）、monitor、discovery、`daemon-ready.json`（additive 欄位 `release`、`schema_version`、`monitor_wire`；讀端沿用 m3-wp11-r6-rulings (b) 的「嚴格解析、忽略未知欄位」）。

### 5.3 健康判定（`thala health`；HEALTHCHECK 每 30 秒）
`thala health` 的退出碼（C 稿 §3.9）：**1 unhealthy** ⇔ 任一成立：init 健康檔 `state` 為 `restarts_exhausted`；容器啟動超過 120 秒仍無 `daemon-ready.json`；monitor `Status` 5 秒內無回應；doctor 有 `CoreRestartsExhausted`（m3 L2540）、`ReleaseIncompatible` 或 `DockerApiReachable`；`DockerApiReachable` gate 未關閉；儲存故障閂（`/run/thala/storage-fault.json`，§11.2）持續超過 60 秒。**2 degraded** ⇔ 非 unhealthy 但有未關閉的 `Drain`／`DiskCritical`／`ReleaseSwitch`／`HostDiskLow` gate、設定的刷新種類（含 `docker_api_probe`）逾期超過三個週期、儲存故障閂在 60 秒以內，或 doctor `ApiBudgetExhausted`。forge 刷新成功或失敗時會寫入 `ForgeRefresh` 新鮮度紀錄；完全沒有此類紀錄時不納入逾期判定。有紀錄且最後成功時間存在時，以最後成功時間判定；有紀錄但沒有成功時間時，以 daemon 啟動時間作為首次刷新失敗的基準。只有 `periodic_secs` 大於零的 forge 設定會參與逾期判定，零代表停用定期刷新。否則 **0**。docker HEALTHCHECK 只把 1 視為 unhealthy。health 只讀檔與 monitor，不寫任何狀態。

### 5.4 runtime instance（T-02；L1805、L2807）
- 來源：thala-init 每次**容器啟動**產生一次並注入（m3 §6.8 L2564 的優先序 (1)），daemon 重啟沿用同一環境值 → `runtime_instance_for` 沿用同 id（`crates/thala-domain/src/job.rs:752`）；容器重啟 → 新值 → 新 id。容器內 boot_id 與主機相同，不得作為判準（`crates/thala-daemon/src/bin/thala-daemon.rs:1043` 的 `BootEpoch` 路徑在容器模式**停用**：未注入即拒絕啟動）。
- epoch 閘門沿用 m3 §6.8：舊 instance 的未收取 launched job 全部確認不存在（寫 `process_tree_exits(reason='runtime_instance_changed')`）後才寫新 id；任一 `Alive`／`Unreadable` → 不寫新 id、不 launch、doctor `JobUndetermined`。
- **M4 加強（D-1）**：容器模式下「確認不存在」另需該 job 的 UID 租約在容器 PID namespace 內沒有任何程序（新容器內必然成立，因舊容器的程序全被 kernel 終止）；這把 C8-C 的判定從「PID＋start time 比對」提升為「PID＋start time 比對且 UID 無程序」。

### 5.5 C8-C：full container restart／image replacement（L298–310、L1799）

SP1 §4.1 實測：容器停止（含優雅的 `docker stop`）即 PID namespace 結束，所有 job 必死、store 完整保留。因此「daemon 重啟不殺 job」不得延伸到容器重啟；容器重啟一律走本節的 runtime instance 換代與 reconcile，任何「job survived container restart」的宣稱都是錯的。


| 故障情境 | 期望 | 反例 |
|---|---|---|
| 長 job 執行中 `docker rm -f`，以相同 volume `run` | 新 instance id ≠ 舊；舊 job `process_tree_exits(runtime_instance_changed)`；有 terminal.json → 正常收取；沒有 → `ExitedWithoutTerminal` → 依 retry 規則 attempt+1（`retry_limit` 含首次，exit §7 第 33 項）；claim、candidate、evidence、ledger 列數不少於重啟前 | 舊 job 被當成存活；未確認就新 attempt；claim state 遺失；「job survived container restart」 |
| job 剛寫完 terminal.json 就 stop | 收取為 completed，不新 attempt | 重跑已完成 job |
| stop 時 terminal.json 只寫了暫存檔 | 暫存檔不被讀（m3 F-H 系列）；視為 `ExitedWithoutTerminal` | 讀半檔 |
| 新容器中舊 PID 被新程序重用 | start time 不符 → `ForeignProcess`，tree 0 → 確認不存在 | 以 PID 判活 |
| 舊 runtime 目錄存在、SQLite 無對應 Ready（準備殘留） | 依 m3 表 6-2 第 12 列回收 | 刪除未登記 runtime 目錄 |
| 新容器的 `/proc` 不可讀 | 啟動檢查即失敗（§5.2 第 2 步），不進閘門 | 閘門永遠卡在 `Unreadable` 而無訊息 |
| Core 在新容器先於 daemon 對帳收取 | 斷言接受 `Collected` 或 `AlreadyCollected`（exit §5 L95–121 的 E4 教訓第 6 點） | 測試因順序不定而間歇失敗 |

### 5.6 volume 身分（D-8、D-25；FM-05、FM-31）
- **`volume-set.json`**（`VolumeSetRecord`，§4.6）寫在 `/state`、`/git`、`/claim`、`/releases` 四個 volume 根目錄（`/state` 那份 core 0600，其餘 root 0644；一律 tmp＋fsync＋rename 原子寫），欄位 `key`、`state`（`initializing`／`complete`）、`created_unix`。SQLite 單列表 `volume_identity` 存同一個 key，**只由** `thala-core --init` 在建 schema 的同一交易內寫入（§5.2 第 5 步；對抗審查 failure-3）。
- **啟動決策表**（`volume_set_verdict`，純函式；每次啟動 §5.2 第 3 步）：

| # | 觀察到的狀態 | 判定 | 動作 |
|---|---|---|---|
| 1 | 四個 volume 皆無 `volume-set.json`、皆為空（除 `lost+found`）、DB 不存在 | `FreshInit` | 產生新 key（隨機 16 bytes hex），四份以 `initializing` 寫入，接 §5.2 第 4、5 步 |
| 2 | 現有的檔案 key 相同、沒有任何一份是 `complete`；缺檔的 volume 皆為空；DB 不存在、`user_version == 0`，或 `volume_identity` 的 key 相同 | `ResumeInit{key}` | 補寫缺檔，從 §5.2 第 5 步 (a) 冪等重做到 (d) |
| 3 | key 相同、部分 `complete` 部分 `initializing`、DB 的 `volume_identity` 相同 | `ResumeInit{key}` | 只剩補記與標 `complete`（第 5 步 (c)(d)） |
| 4 | 四份皆 `complete`、key 相同、DB 的 `volume_identity` 相同 | `Ready` | 照常啟動 |
| 5 | 任一份為 `complete` 而 DB 不存在（或 `user_version == 0`） | `Refuse` | 拒絕啟動，原因「初始化已完成但 state.db 不存在」，提示以 `thala-ctl restore-backup` 從 `/state/backups` 還原；**不建 DB、不動 `/claim`**（對抗審查 failure-4） |
| 6 | 任兩份 key 不同，或檔案 key 與 `volume_identity` 不同 | `Refuse` | 拒絕啟動，列出哪一處不符（例：`/state` 是新的空 volume 但 `/claim` 有舊 key） |
| 7 | 缺檔的 volume 非空 | `Refuse` | 拒絕啟動（例：初始化中斷後換掛了別的 `/claim`） |
| 8 | DB 存在、`user_version ≥ 1` 但沒有 `volume_identity` 列 | `Refuse` | 拒絕啟動（`--init` 是單一交易，不可能出現；出現即視為錯掛或損毀） |

- **不自動修復**：owner 以 `thala-ctl` 掛回正確 volume，或明確執行 `thala-ctl exec-root volume adopt --discard <volume>`（只有在被丟棄的 volume 沒有未收取 job 時允許；本命令屬 WP4a-2，F-VOL2）。
- 理由：daemon 若在空 `/state` 上重新開始，`/claim` 下的舊 runtime 目錄與 worktree 會變成「沒有意圖紀錄的目錄」被隔離，舊 claim 從此消失（違反 X2「不丟 claim state」）；初始化若非原子，崩潰窗口會讓新 DB 沒有 `IntakeClosed` gate（違反 D-18、L2417），或讓 key 檔與 DB 永久不符而卡死全新安裝（F-VOL4、F-VOL5）。

### 5.7 drain 與 dispatch gate（L1830–1838；Z27；持久化閘門的原因與重開條件採 C 稿 §9.4）
- **gate 是持久化資料**，不是行程內旗標：`dispatch_gates` 表（§9.7）每列一個原因（`DispatchGateReason`）、`opened_seq`、單次寫入的 `closed_seq`、`detail`。容器重建後仍在（F-DR1）。每次開關寫 `DispatchGateChanged` 通知。
- **命令**（Core UID，經 `thala-ctl exec`）：`thala drain [--reason upgrade|release|operator|host-disk|down] [--wait] [--timeout <secs>]`（`host-disk` 開的是 `HostDiskLow` gate，其他四種開 `Drain` gate；`down` 只由 `thala-ctl down` 使用，detail 記錄開啟時的 runtime instance）、`thala drain status [--json]`（`active_jobs`、`pending_git_operations`、全部未關閉 gate 與原因）、`thala drain --reopen [--reason host-disk|down]`（`--reason down` 只關 origin＝down 的 `Drain` gate）、`thala intake open`。
- **各 gate 的效果**（`launch_allowed`、`submit_allowed`，§4.6）：

| gate | Core | daemon | CLI | 誰開 | 誰關（重開條件） |
|---|---|---|---|---|---|
| `Drain` | 不建立新 Ready 列（derived view 顯示「派工閘門關閉：<原因>」，不新增 `BlockedReason`）；照常推導、收取、清理 | 不 launch 既有 Ready 列（本輪略過，不是 launch refusal） | submit／decide／cancel 照常 | 操作者 `thala drain`；`thala-ctl upgrade-image`；`thala-ctl down`（origin＝down，D-19） | promotion 或 image 內建 release 到 `Healthy` 後 daemon 自動關（origin＝upgrade 者除外：只由 J8 第 6 步 doctor 通過後的 `thala drain --reopen` 關，m4-wp14a-r11-rulings (c)）；`thala drain --reopen` 手動關，但 runtime instance 閘門未通過（`JobUndetermined`）、Core 未就緒或現役 release 不相容時拒絕（退出 3）；`RolledBack` 時保持開啟等操作者確認；origin＝down 者：daemon 在目前 runtime instance 與 gate 記錄的不同（容器已重新啟動）、runtime instance 閘門通過且 Core 就緒後自動關，同一容器內的 daemon 重啟不關（避免 `down` 進行中被重開；astra r1 #13） |
| `DiskCritical` | 同 `Drain` | 同 `Drain` | 照常 | daemon 依水位（§11.2；`critical_pauses_launch=false` 時不開） | 可用量回到 critical 的 2 倍以上，daemon 自動關 |
| `ReleaseSwitch` | 同 `Drain`，另**不執行任何有外部效果的 GitOperation**（Merge、FormShipCandidate、CreateCandidateRef、DeleteBranch、RecycleCandidateRef；`git_effects_allowed`，D-27），操作保持 requested、gate 關閉後才執行 | 同 `Drain`；forge worker 暫停；worktree 對帳只報告不刪除（含 ship ref 回收） | **全部會寫 DB 的業務命令**以「維護中」退出碼 3 拒絕（`ReleaseSwitchInProgress`）。入口依實際 CLI 呼叫鏈（astra r2 #1；§13.6 第 30 列）：`submit`（`submit_claim`）、`submit --smoke`（WP3 的 smoke 冪等入口）、`submit --revise-spec`（`insert_spec`）、`submit --revise-authorization`（`insert_authorization_version`）、`decide`（`request_answer`）、`cancel <claim>`（`cancel_claim`）、`budget api create`（`insert_budget`）、`intake open`、`drain`／`drain --reopen`（含 `--reason host-disk`、`down`）、`release install`／`promote`／`rollback`／`adopt-image`（WP3 的 gate 與 release 請求入口）。**不擋**：唯讀命令（status、inspect、events、doctor（含 `--confirm-absent`）、`drain status`、`release status`）；觀測類 `refresh --agents`／`--skills`／`--forge`（寫的是可重新觀測的 snapshot 或刷新請求，回退後遺失只造成重新觀測；還原窗口的連線安全由 §9.5 第 (4) 步的維護排他鎖保證，§9.7；astra r3 #1）；Core 內部寫入 `insert_decision`（harvest，`crates/thala-daemon/src/harvest.rs:349`、`:686`）與 `request_job_cancel`（Core 的取消推導，`crates/thala-daemon/src/core_loop.rs:551`）——它們是推導與收取的產物，還原後由 durable envelope 與 facts 重新產生，擋下只會讓 Core 在 gate 期間反覆報錯。M3 沒有 job 層的 cancel 命令（`cancel` 只收 claim）。檢查在寫入的同一個 IMMEDIATE 交易內、第一個寫入之前讀 `dispatch_gates`，所以 gate 與寫入只有兩種先後：寫入先提交 → 進入備份；gate 先提交 → 寫入被拒（D-27；astra r1 #9） | daemon（需要 migration 的 promotion，§9.4） | promotion 到 `Healthy` 或 `RolledBack` 後 daemon 自動關 |
| `IntakeClosed` | 照常 | 照常（不擋 launch） | submit 拒絕（`IntakeClosed`，退出 3）；`submit --smoke` 只在 DB 無任何 claim 時收一張（同一 smoke claim id、內容相同的重送冪等回成功，D-29）；`submit --revise-spec`／`--revise-authorization` 不受影響（修訂既有 claim，不是新 claim 的 intake；L2417 擋的是「submit／claim intake」；astra r2 #1） | `thala-core --init`（每個新 DB，與 schema 同一交易，D-18、D-25） | C9 第 16 步或操作者 `thala intake open` |
| `HostDiskLow` | 同 `Drain` | 同 `Drain` | 照常 | `thala-ctl disk-guard`（host 端，O-29） | `disk-guard` 量到全部路徑回到門檻＋20 GiB；或操作者 `thala drain --reopen --reason host-disk` |
| `DockerApiReachable` | 同 `Drain` | 同 `Drain`（只停新 launch；已在執行的 job 的網路權限不變，§2.3） | 照常 | daemon 週期探測（D-12；設 `docker_api_reachable_ack=true` 時不開，只記 doctor） | 連續兩個探測週期不可連，daemon 自動關 |

- **`--wait` 的「0 active」**：`active_jobs`（launch 準備中＋已 launch 未收取）＝0 且 `pending_git_operations`＝0（定義同 `RuntimeContractFacts`）。Ready 列不算 active（`Drain` 下不會被 launch）。未對帳 git 操作也要歸零（F7：git 子行程中途被打斷會留下 pending 操作，image 替換後由新 Core 對帳，但 drain 要求先歸零以免跨版本對帳）。逾時以退出碼 5 結束並列出仍在執行的 job，gate 保持開啟。
- `thala-ctl upgrade-image` 只在 `thala drain --wait` 成功後才 stop；`--force` 時等同 `thala-ctl down --crash` 並記錄。
- **launch 的 gate 檢查與 `launch_pending` 同交易**（astra r2 #4；§13.6 第 31 列）：daemon 在 launch 前讀到的 gate 狀態與 launch 預檢（`crates/thala-daemon/src/launch.rs:976` 的 `may_launch`）都只是省工；權威判定在 `begin_launch`（`crates/thala-store/src/write.rs:2749`）既有的 IMMEDIATE 交易內——寫 `launch_pending_seq`（`:2781`）與取得 UID 租約（§8.1）之前讀 `dispatch_gates` 並套 `launch_allowed`；不允許即回 false，daemon 走既有的「不 launch」路徑（`launch.rs:982`：隔離本輪準備的目錄、Ready 保留；不是 launch refusal、不寫 doctor）。因此任何 gate 與任何 launch 只有兩種先後：gate 先提交 → 該 launch 不發生；`launch_pending` 先提交 → 之後讀 `drain status` 的人（`--wait`、`thala-ctl down`、`upgrade-image`、promotion 的 drain 判定）一定看到 `active_jobs` ≥ 1（F-DR5、F-CTL7）。
- **`down` 開的 `Drain` gate**（D-19；astra r1 #13）：`thala-ctl down` 先開 gate、gate 生效之後才讀 0 active，使「檢查」與「stop」之間不會有新 launch（Ready 列不算 active，必須由 gate 擋）；拒絕或 stop 失敗時只還原本次開的 gate；已存在的 upgrade／release／operator gate 不動；容器重新啟動後依上表由 daemon 自動關閉。已通過 daemon 預檢、尚未 `begin_launch` 的在途 launch 由上一項的交易內重檢處理（F-CTL7；astra r2 #4）。
- SIGTERM 的處置見 §5.1：只做 daemon 優雅關閉，不寫 gate、不等 job。

### 5.8 fixture（容器生命週期）

| fixture | 輸入 | 期望 | 反例 | 平台 | WP |
|---|---|---|---|---|---|
| F-INIT1 `s17c_1_thala_init_backoff_then_unhealthy_stops_restart` | thala-init 執行一個立即退出的假 daemon | 間隔依序 1、2、4…；第 10 次前寫 unhealthy 並停止；thala-init 存活 | 無限快速重啟；thala-init 退出使容器停止 | Linux | WP4a-1 |
| F-INIT2 `s17c_1_sighup_resets_unhealthy_and_keeps_jobs` | `restarts_exhausted` 狀態下有一個以 setsid 執行的長 job；送 SIGHUP。另案：daemon 正常執行中送 SIGHUP（`thala-ctl reload`） | 前者 state 回 `running`、計數歸零、daemon 重啟；後者 daemon 優雅結束後立即重啟；兩案 runtime instance 不變、job 未受影響且之後被收取一次 | 需重啟容器才能恢復；job 被殺；reload 換了 instance | Linux、容器 | WP4a-1 |
| F-INIT3 `s17c_1_sigterm_forwarded_daemon_graceful_jobs_untouched` | **非容器**環境：thala-init 下的真實 daemon，與一個由 daemon launch、以 setsid 執行的長 job；對 thala-init 送 SIGTERM | daemon exit 0、`daemon-ready.json` 刪除、thala-init 在 50 秒內退出；job 未被 daemon 或 thala-init 殺（仍在執行，由測試事後清理）。容器內 `docker stop` 會因 PID namespace 結束而殺掉 job（SP1 §4.1），那是 C8-C，見 F-C8C1（評審二 blocker J2-B2） | thala-init 直接 SIGKILL daemon；daemon 關閉時殺 job | Linux | WP4a-1 |
| F-INIT4 `s17c_1_daemon_not_direct_child_of_pid1` | release image 啟動 | daemon 的 ppid＝thala-init 的 pid、≠1；tini 為 PID 1；`docker inspect` 的 ENTRYPOINT 依序為 tini、thala-init（只對 release flavor 斷言——CI 用 ci-release、出關另以 prod 重跑（F-X0a）；不用 ci-test，評審二 blocker J2-C1、對抗審查 coverage-2） | daemon 為 PID 1 直接 child（L290 直接 FAIL） | 容器 | WP4a-1 |
| F-INIT5 `s17c_1_thala_init_is_not_subreaper` | 讀 `/proc/<thala-init>/status` 與 prctl 狀態；殺 daemon 後觀察孤兒的父程序 | thala-init 非 subreaper；孤兒歸 PID 1 | 孤兒歸 thala-init | 容器 | WP4a-1 |
| F-INIT6 `s17c_1_health_reports_unhealthy_on_exhausted_or_no_ready` | init 健康檔寫 `restarts_exhausted`；另案延遲 ready；另案開一個 `Drain` gate | 前兩案 `thala health` 退出 1；第三案退出 2 | health 寫狀態；誤報 healthy；degraded 被當 unhealthy | Linux | WP4a-1 |
| F-C8B1 `c8_b_container_daemon_sigkill_instance_pid_generation_unchanged` | release image 內長 job；`kill -9 <daemon>` | 容器存活；thala-init 重啟 daemon；instance id、job PID＋start time、generation 不變；新 daemon 可 inspect／cancel／collect | 容器退出；generation 增加 | 容器 | WP14 |
| F-C8A1 `c8_a_container_core_kill_reattaches_same_generation` | release image 內長 job；`kill -9 <core>` | daemon 由 `/releases/current` 重啟 Core；同 attempt、同 generation；stdout／stderr／terminal 完整 | job 被殺；新 attempt | 容器 | WP14 |
| F-C8B2 `s17c_8_runtime_instance_changes_only_on_container_restart` | daemon 重啟三次後再 `docker restart` | 前三次 instance 不變；容器重啟後改變 | daemon 重啟即換 instance | 容器 | WP4a-1 |
| F-C8B3 `c8_b_container_proc_readable_for_inspect` | release image、六項 capability；daemon inspect 另一個租約 UID 的 job（A 稿 F-C8B2） | 回 `Alive`（非 `Unreadable`）；只讀 `stat`、`status`、`cmdline` | `Unreadable` 使 epoch 閘門永久卡住 | 容器 | WP4a-1 |
| F-C8C1 `c8_c_container_recreate_new_instance_attempt_after_confirmed_absent` | 長 job 執行中 `rm -f`＋相同 volume `run` | §5.5 第一列 | §5.5 第一列反例 | 容器 | WP14 |
| F-C8C2 `c8_c_finished_before_stop_collected_not_retried` | job 寫完 terminal 後立刻 stop | completed、無新 attempt | 重跑 | 容器 | WP14 |
| F-C8C3 `c8_c_reused_pid_is_foreign_after_recreate` | 純函式表＋容器內以 fixture 讓新程序取得舊 PID | `ForeignProcess` → 確認不存在 | 誤判存活 | Linux、容器 | WP4a-1 |
| F-C8C4 `x2_uid_lease_process_scan_blocks_new_attempt_until_absent` | 同一容器內 job 以 setsid 逃出 tree 並持續執行，wrapper 已寫 terminal | tree 0 → 退出列寫入（不等 UID 歸零）；該 UID 仍有程序 → **不收取**、租約不釋放、doctor `UidLeaseHeld`；straggler 寬限後 daemon 以 UID SIGKILL 至歸零、寫 `processes_cleared_seq`，之後 Core 才收取，再清理、釋放；收取前不出現新 attempt（astra r1 #3） | 逃逸程序存活時就收取或新 attempt；重用 UID | Linux root、容器 | WP8 |
| F-C8C5 `c8_c_proc_unreadable_refuses_start_with_reason` | 以 hidepid 掛 `/proc` 啟動（fixture 容器參數） | daemon 拒絕啟動、原因含「/proc 不可讀」 | 進入閘門後永久 `JobUndetermined` | 容器 | WP4a-1 |
| F-VOL1 `s17c_4_volume_set_mismatch_refuses_start` | 以新的空 `thala-state` 搭配舊 `thala-claim` 啟動 | 拒絕啟動、原因列出 `/state` 與 `/claim` 不符；不建立新 DB | 從空 DB 開始、舊 runtime 目錄被隔離 | 容器 | WP4a-2 |
| F-VOL2 `s17c_4_volume_adopt_refuses_discard_with_uncollected_jobs` | `thala volume adopt --discard claim`，被丟棄 volume 有未收取 job | 拒絕 | 丟棄後孤立 job | Linux | WP4a-2 |
| F-VOL3 `s17c_2_fresh_volume_core_init_then_daemon_starts` | 全新 volume 組首次 `up`；另案：`/state` 為空但其他 volume 有 `complete` 的 `volume-set.json` | 前者：四份 `initializing` → `current` 種入 → Core UID 執行 `thala-core --init` → DB schema 5、`schema_compat` 一列、`IntakeClosed` gate 一列、`volume_identity` 一列（同一交易）、`state.db` owner＝core 0600 → 補記 → 四份 `complete` → daemon 就緒；後者拒絕啟動（決策表第 5 或 7 列） | daemon 以 root 自建 DB；錯掛時建立新 DB | 容器 | WP4a-2 |
| F-VOL4 `s17c_2_init_crash_points_converge_with_intake_closed` | 全新 volume 組；分別在 (i) 四份 `initializing` 寫完、`--init` 前，(ii) `--init` 交易內 migration 後、提交前（test-support crash point `CoreInitBeforeCommit`），(iii) `--init` 提交後、補記前，(iv) 補記後、標 `complete` 前 kill daemon（或 Core），各自重啟（對抗審查 failure-3） | 每案重啟後判定 `ResumeInit` 並收斂到四份 `complete`；(ii) 重啟前 DB 不存在或 `user_version == 0`；任何時刻只要 `user_version == 5`，`IntakeClosed` gate 與 `volume_identity` 各恰一列；`release_records`、`image_builtin_releases`、`image_adoptions` 各恰一列（D-31）；最終 `thala submit`（非 smoke）以 `IntakeClosed` 拒絕 | 出現 v5 但無 gate 的 DB；重啟後拒絕啟動卡死；補記重複；把同一 release 當 image 更換而觸發 promotion | Linux、容器 test | WP4a-2 |
| F-VOL5 `s17c_4_db_missing_after_init_complete_refuses_start` | 初始化完成並跑過一個 job 後刪除 `state.db`（含 -wal／-shm），重啟 daemon（對抗審查 failure-4） | 拒絕啟動，原因「初始化已完成但 state.db 不存在」並提示 `thala-ctl restore-backup`；不建立任何 DB；`/claim` 的 runtime 目錄與 worktree 位元組不變；以備份還原後可啟動、舊 job 照常收取 | 建立新的空 DB；隔離 `/claim` 的舊目錄 | Linux、容器 | WP4a-2 |
| F-DR1 `s17c_10_drain_gate_survives_container_recreate` | `thala drain` 後 recreate | 新容器仍不 launch；reconcile 後依規則 reopen | 新容器立即派工 | 容器 | WP11（launch 斷言依 §13.4 延後到 WP8 合併後） |
| F-DR2 `s17c_10_drain_wait_counts_pending_git_operations` | 有 pending Merge 操作與一個執行中 job | `--wait` 直到兩者皆 0 才成功 | 只看 job | Linux | WP3（astra r2 #5：drain CLI 歸 WP3） |
| F-DR3 `s17c_10_drain_reopen_refused_before_reconcile` | 新容器 runtime instance 閘門未通過（`JobUndetermined`）時 `thala drain --reopen`（C 稿 F-DR4） | 退出 3 並說明原因；gate 保持開啟 | 重開後派工 | Linux | WP3（astra r2 #5：drain CLI 歸 WP3） |
| F-DR4 `s17c_10_image_upgrade_full_flow` | `thala-ctl upgrade-image <tag>`，舊容器有一個執行中 job（C 稿 F-DR3） | J8 七步依序；drain 等到 job 收取；內建 release 採用；gate 最終關閉；無新 attempt | 跳步；未 drain 即 stop | 容器 | WP14 |
| F-DR5 `s17c_10_begin_launch_rechecks_gates_in_same_transaction` | store 層、表驅動（astra r2 #4）：對每種會擋 launch 的 gate（`Drain`、`DiskCritical`、`ReleaseSwitch`、`HostDiskLow`、`DockerApiReachable`）各開一列後對一個 Ready job 呼叫 `begin_launch`；另案只開 `IntakeClosed`；交錯案：兩條連線分別提交「開 `Drain` gate」與 `begin_launch`，兩種先後各跑一次（以測試鉤子讓 `begin_launch` 停在交易開始之前） | gate 案一律回 false，`jobs.launch_pending_seq` 仍為 NULL、無新通知、無新 `uid_leases` 列（容器模式設定）；`IntakeClosed` 案回 true；交錯案：gate 先提交 → false；`begin_launch` 先提交 → 隨後的 `thala drain status` 計得 `active_jobs`＝1 | gate 開著仍寫 `launch_pending`；gate 檢查在交易外而交錯案寫入 `launch_pending` | Linux | WP3 |
| F-IMG1 `s17c_6_container_cannot_reach_docker_api` | 容器內嘗試 `/var/run/docker.sock` 與閘道、`host.docker.internal` 的 2375／2376；`find / -xdev -name '*.sock'`（SP3 §2） | 皆失敗、沒有任何 `*.sock`；daemon 啟動檢查通過；`thala-ctl preflight` 首行 `OK` | 可連到 docker API；容器內出現 docker.sock | 容器 | WP4a-1 |
| F-IMG2 `s17c_1_image_contains_required_binaries_and_no_docker_cli` | 檢查 **prod** image（不是 ci-release：ci-release 的 harness 是 fake；對抗審查 failure-10） | `tini`、`/bin/kill`、git ≥ 2.38、gh、codex、claude、（agy）、thala 五個 bin 存在；`docker` 不存在；`/opt` root 擁有；label `thala.flavor=prod` | 缺 `/bin/kill`；含 docker CLI；以 ci-release 的結果代替 | 容器 prod | WP4a-1 |
| F-IMG3 `s17c_1_rootfs_read_only_harness_cannot_self_update` | 以 job UID 嘗試寫 `/opt/harness` 與 `/usr` | EROFS／EACCES | 可寫 | 容器 | WP4a-1 |
| F-IMG4 `s17c_1_harness_versions_match_image_manifest` | **prod** image：比對 `harness-versions.json` 與實際 `--version`，以及 `docker/harness/package-lock.json` 鎖定的版本（ci-release 上比對 fake 版本近乎恆真，不計） | 三者相等 | 漂移；只在 ci-release 上跑 | 容器 prod | WP4a-1 |
| F-IMG5 `s17c_1_cap_set_is_minimal_and_unprivileged` | 讀 `/proc/self/status` 的 CapEff；檢查非 privileged | 等於 SP1 §4.3 的六項 | 多出 CAP_SYS_ADMIN 等 | 容器 | WP4a-1 |
| F-IMG6 `s11_6_job_home_path_with_dot_claude_rejected_at_config_load` | job_home_root 含 `.claude` 段 | 設定載入失敗、訊息指出路徑段 | 啟動後才在 claude job 失敗 | 共同 | WP4a-1 |
| F-IMG7 `s17c_6_preflight_docker_tcp_reachable_refuses_unless_acknowledged` | 測試網路上放一個假 2375 監聽；`thala-ctl preflight` 與 daemon 啟動；另案設 `docker_api_reachable_ack=true` | 前者 `REFUSED`（退出 3）且 daemon 拒絕啟動；後者 daemon 啟動但 doctor error `DockerApiReachable`、`thala health` 退出 1 | 可連時照常啟動且無紀錄 | 容器 | WP4b |
| F-IMG8 `s17c_1_image_bakes_pool_users_and_daemon_config_env` | 檢查 release image | §3.4 每個 UID 都有帳號且主群組為同號私有群組、不屬任何其他群組；預設設定含 `inherited_env.PATH` 與 `toolchain_executables.node`；codex discovery `cli_present=true`（SP1 §4.5） | 缺帳號；codex 因 shim 判 not found | 容器 | WP4a-1 |
| F-IMG9 `s17c_1_release_image_binaries_have_no_test_support` | ci-release 與 prod image；另以 ci-test image 作反例（對抗審查 coverage-2） | release flavor：`/opt/thala/bin/*` 的 `--build-info` 皆為 `build_flavor=release`、位元組中無 `THALA_TEST_SUPPORT_BUILD` 標記；`thala-installer --list-adapters` 無任何 adapter、`run --legacy fixture` 以退出碼 2 拒絕且零副作用；內建 release 的 manifest `build_flavor=release`；ci-release 與 prod 的 Thala 二進位 sha256 相同；ci-test 反例上述皆不成立而被測試抓到 | release image 帶 test-support；fixture adapter 存在於出貨物 | 容器、容器 prod | WP4a-1 |
| F-IMG10 `s17c_6_periodic_docker_api_probe_opens_gate` | 容器正常啟動（不可連）並 launch 一個長 job 後，在測試網路的閘道位址開一個假 2375 監聽；`docker_probe_secs` 設 2；之後關閉監聽（對抗審查 failure-13；astra r1 #5） | 一個週期內開 `DockerApiReachable` gate、新 launch 停止、doctor error（處置文字含先 drain 或 `down --crash`）、`thala health` 退出 1、`refresh_freshness(docker_api_probe)` 更新；長 job 在 gate 開啟前、後各連一次假端點，**兩次皆可連**，測試把結果記為已知殘餘（gate 不是結構阻擋，§2.3）；出關證據產生器把 gate 開啟期間標為「X3 證據無效」；關閉監聽後連續兩週期不可連即關 gate、恢復 launch；設 ack 時只記 doctor 不開 gate | 只在啟動時檢查；可連期間照常 launch；把既有 job 的連線結果寫成「已阻擋」 | 容器 | WP4a-1 |
| F-CTL1 `s17c_ctl_down_refuses_with_active_jobs_unless_crash` | 有一個執行中 job 時 `thala-ctl down`；另案 `down --crash`；另案已有 upgrade 開的 `Drain` gate 時 `down` 被拒 | 第一案 `REFUSED`、退出 3、容器仍在、本次開的 `Drain` gate 已還原（`dispatch_gates` 無開著的 origin＝down 列）；第二案首行寫明 C8-C 語意並停止容器；第三案 upgrade 的 gate 保持開啟 | 靜默停止殺 job；拒絕後 gate 留著使派工停擺；誤關 upgrade 的 gate | 容器 | WP4b |
| F-CTL2 `s17c_ctl_first_line_verdict_and_exit_codes` | 每個子命令的成功、用法錯、安全拒絕、docker 失敗、逾時各一案；並以 `--help` 列舉子命令 | 首行 `OK`／`REFUSED`／`FAILED`；退出碼 0／2／3／4／5；子命令集合等於 §3.5 表 | 首行不是結論；退出碼混用；表與實作不符 | Linux、容器 | WP4b |
| F-CTL3 `s17c_ctl_restore_backup_requires_accept_loss` | 備份之後再 submit 兩張 claim、收取一個 job；停容器後 `thala-ctl restore-backup <備份>`；另案帶 `--accept-loss`；另案現役 DB 不存在（F-VOL5 情境）（對抗審查 failure-6）。astra r3 #2 加入（手動入口；備份一律由完整 promote 路徑產生、檔名帶 promotion id，**不得**預置任何 promotion 狀態）：(d) 現役 promotion 已走到 `healthy` 後停容器、以 `--accept-loss` 還原；(e) 以 test-support crash point 在 `CurrentSwitched` 之後、健康判定之前停容器（模擬 §9.6 的新 daemon 起不來，現役為 `switched`），再以 `--accept-loss` 還原；(f) 另一個一次性容器的 `thala` 唯讀命令停在 test-support 暫停鉤子、持有維護共享鎖時執行 `restore-backup` | 第一案 `REFUSED`（退出 3），列出 seq 範圍、claim 數差 2 與兩個 claim id，DB 不動；第二案還原、`state.db` owner＝core 0600；第三案不需 `--accept-loss` 直接還原；(d)(e) 皆成功：還原後快照中全部未終結的 promotion 為 `rolled_back`（reason `restored_from_backup`）、快照內的 `ReleaseSwitch` gate 已關、恰有一列 `release_requests(kind='manual_restore', outcome='done')`，其 payload 記備份檔名、sha256、`accept_loss`＝true 與比較的三項數值，舊 image 的 daemon 啟動後不重放任何 promotion（astra r1 #8）；(f) `REFUSED`（退出 3，原因「維護鎖被占用」），不建 restore-tmp，`state.db` 的 inode 與內容不變 | 靜默還原吃掉升級後寫入；以 root 擁有的檔還原；還原後舊 daemon 重新 promote 快照內的 requested 列；手動還原被自動回退的 `rolling_back` guard 拒絕（astra r3 #2）；以預置 `rolling_back` 製造假綠；沒有紀錄列；(f) 照樣 rename | Linux、容器 | WP11 |
| F-CTL4 `s17c_ctl_up_resume_fresh_requires_matching_installer_label` | `up --fresh --installer-run R1` 後刪除容器（volume 保留）；`up --resume-fresh --installer-run R1`；另案 `--installer-run R2`；另案帶錯誤的 `--expect-volume-key`；另案 volume 是手動建立、無 label（對抗審查 failure-11） | 第一案沿用 volume、重建容器、healthy、key 不變；其餘三案 `REFUSED`（退出 3）且不建立、不刪除任何 volume | `--fresh` 誤刪重建；label 不符仍沿用 | 容器 | WP4b |
| F-CTL5 `s17c_ctl_down_opens_drain_before_check_no_launch_race` | 容器內有一張 Ready（無 active job）；以測試鉤子讓 `thala-ctl down` 暫停在 (a) 開 gate 之後、讀 status 之前，(b) 讀 status 之後、`docker stop` 之前，暫停期間讓 daemon 跑 launch 週期；另案讓 `docker stop` 以假失敗（退出 4）結束（astra r1 #13）。(a)(b) 都在 gate 提交之後才讓 daemon 跑 launch 週期；gate 提交前已通過預檢的在途 launch 由 F-CTL7 涵蓋（astra r2 #4） | (a)(b) 暫停期間 launch 次數 0、該 Ready 仍在，`down` 成功停止容器且沒有 job 被終止；下次 `up` 後 runtime instance 改變、reconcile 通過，origin＝down 的 gate 由 daemon 自動關閉、該 Ready 被 launch；stop 失敗案 gate 被還原、容器照常派工；同一容器內只重啟 daemon（`init-reset`）不關閉該 gate | 檢查與 stop 之間 launch、job 被 stop 終止；daemon 重啟就重開 gate；stop 失敗後 gate 留著 | 容器 | WP4b |
| F-CTL6 `s17c_ctl_sync_creds_updates_visible_without_replacing_mounted_dir` | 容器執行中，host 端 `thala-ctl sync-creds` 以同目錄暫存檔＋`mv -f` 更新 claude 憑證，之後 `--remove claude`；記錄被掛載父目錄的 inode；另以反例腳本用 `rm -r`＋`mkdir` 重建父目錄（SP3 §3） | 更新與刪除都在 `credential_poll_secs` 內反映到 `/run/thala/cred` 與 snapshot（`credential_ok` 由 true 變 false）；父目錄 inode 前後相同；反例腳本下容器看不到後續更新，測試以 inode 改變判定失敗 | 以單檔 bind 或替換父目錄，容器釘住舊內容、撤銷不生效 | 容器 | WP4b |
| F-CTL7 `s17c_ctl_down_races_in_flight_launch_past_gate_precheck` | 容器內有一張 Ready（無 active job）；以 test-support 鉤子讓 daemon 暫停在「本輪 gate 預檢與 launch 預檢已通過、呼叫 `begin_launch` 之前」：(a) 暫停期間執行 `thala-ctl down`，待 `down` 開 gate 並讀完 status（`docker stop` 之前）再讓 daemon 繼續；(b) 改讓 daemon 先完成 `begin_launch`（`launch_pending` 已提交）並暫停在 spawn 之前，再執行 `thala-ctl down`（astra r2 #4） | (a) `begin_launch` 回 false：launch 次數 0、無 `launch_pending_seq`、無新 `uid_leases` 列、該 Ready 仍在，`down` 成功停止容器且沒有 job 被終止；(b) `down` 讀到 `active_jobs` ≥ 1 → `REFUSED`（退出 3）、本次開的 gate 已還原、容器仍在；daemon 繼續後 job 正常 launch、未被終止、之後被收取一次 | (a) daemon 恢復後照樣 launch、隨即被 stop 終止；(b) 未計入 active 而停止容器 | 容器 | WP4b（launch 斷言依 §13.4 延後到 WP8 合併後） |

---
## 6. 定期 agent／skill snapshot（S2、X4、X5、X6）

### 6.1 故障模式

| 故障 | 恢復要求 | 設計 |
|---|---|---|
| host 刪除或替換憑證檔，但沒有任何 launch 需求 | snapshot 仍要反映（L1016） | 憑證目錄輪詢（30 秒）＋定期 discovery（600 秒）；不依賴 launch（§6.2） |
| 單檔 bind mount 釘住舊 inode | host 端變更必須可見 | 改掛目錄（D-3、§8.4） |
| harness 的免費命令卡住 | 不拖住其他 harness、status、cancel（m3 E3） | 沿用 M3 有限併發池與逾時；本輪結果為 unknown 不抹掉既有有效觀測 |
| discovery 誤觸付費路徑 | 0 付費（L1014、#1312） | 命令表只收免費命令（M3）；pi discovery 不連網；容器內三輪 argv 稽核 |
| skill 同步到一半被掃描 | 不採用半套清單 | 世代目錄＋`.complete` 標記＋原子切換 `current`（§6.5） |
| skill 被更新後要重跑舊 job | 舊 job 的清單仍可重現（L844） | 內容定址快取＋retention 保留被引用的 entry（§11.3） |
| daemon 與 Core 各寫一份 discovery | 雙寫競態、重複 snapshot | 整併為 store 單一入口（§6.4） |

### 6.2 agent discovery 的定期化（T-09；Z21）
- **執行者**：daemon（L1012「container內daemon啟動時自動盤點，之後定期刷新」）。daemon 主迴圈只透過 WP0b 預留的 `schedule.rs` 掛點排程，排程本身不阻塞迴圈（沿用 `crates/thala-daemon/src/bin/thala-daemon.rs:706` 的 `queue_daemon_discovery` 與 discovery 池）。
- **觸發**：(1) 啟動（M3）；(2) 每 `discovery_interval_secs`（預設 600）對每個 harness 排一次；(3) 憑證來源變更：daemon 每 `credential_poll_secs`（預設 30）對 `/run/thala-cred-src` 做 `stat`（存在、大小、mtime、inode），另每 10 次輪詢以 sha256 比對一次內容（防同 mtime 覆寫；C 稿 §6.2）；某 harness 的檔案新增／刪除／變更 → 更新快取（§8.4；來源消失即刪快取，刪除傳遞）並立即排該 harness 的 discovery；結果寫 `refresh_freshness(kind=credential_poll)`，來源消失另記 doctor `CredentialSourceMissing`。C 稿的 `credential_events` 表不採用（只有診斷用途；事件寫 daemon log）；(4) M3 既有的觀測到期重盤（`crates/thala-daemon/src/discovery.rs:1046`）、launch 前過期重盤（`crates/thala-daemon/src/launch.rs:1856`）、`thala refresh --agents`。
- **執行身分**：discovery UID（§3.4）；暫存 HOME 位於 `/claim/tmp/discovery-<seq>/`，只放該 harness 的憑證副本，任務結束即刪除（成功或失敗皆刪；daemon 啟動時清除殘留）。HOME 必須可寫：SP1 §4.5 實測 claude 與 codex 的免費命令會在 HOME 內寫 `.claude.json`、`.claude/backups/`、`.codex/tmp/` 等檔，所以唯讀來源目錄不能當 HOME。環境只給 `inherited_env.PATH` 與 `toolchain_executables.node`（codex 的 node shim，SP1 §4.5）。
- **結果寫入**：store 單一入口（§6.4），內容未變不寫（沿用 `insert_snapshot_if_changed`，`crates/thala-store/src/write.rs:5040`）。
- **「移除 credential」的語意**：來源檔不存在 → 快取刪除 → discovery 的 login 命令回未登入或失敗 → `credential_ok=false` → `decide_availability` 回 `UnavailableDoctor`（`crates/thala-domain/src/resource.rs:37`）＋doctor `CredentialSourceMissing`。已在執行的 job 不受影響（它們持有自己的授予副本）。
- **「登入失效」**：login 命令回 logged_out（免費）；或真實 job 以 auth 失敗結束（`FailureClass` 的 auth，L1045）→ M3 `quota_after_job` 路徑寫 `credential_ok=false`。
- **「quota 變化」**：§7.3。

### 6.3 「正確 discover」的判準（X4；Z20）
每個 harness 的六欄（m3 §4.2）必須等於下列基準，由 `s11_12_container_discover_matches_image_manifest` 在 release image 內比對：

| 欄 | 基準 | codex | claude | agy | pi |
|---|---|---|---|---|---|
| 安裝 | 執行檔存在且可執行 | 是 | 是 | O-02 到位才有 | O-01 到位才有；CI 用 fake |
| 版本 | `/opt/thala/harness-versions.json`（建置時產生） | 等於 | 等於 | 等於 | 等於 |
| model | 出貨表宣告（未觀測者標 unverified，m3 E3） | 宣告值 | 宣告值 | 空（不派工） | `ApiProfileRecord.models` |
| 登入 | 有授予憑證 → logged_in；無 → logged_out | login 命令 | auth 命令 | **unknown**（憑證位置未查到；誠實回報，不猜） | key 檔存在＋profile 合法 → logged_in（不連網） |
| 額度可讀 | 出貨表（M3：三者皆 false，`crates/thala-daemon/src/agents/mod.rs:419`） | false | false | false | 不適用（API budget 取代） |
| skill 支援 | 出貨表（E4 實證值） | materialized_directory | materialized_directory | unknown | O-01 後實證；未實證前 unknown |

CI 的容器 job 沒有憑證，期望「logged_out」（SP1 §4.5 已在無憑證容器內實測：claude、codex 的 `cli_present`、版本、`logged_out` 正確，agy 不列入 agents）；編排者本機有憑證，期望「logged_in」（`x4_real_four_harness_discover_evidence`）。

**0 付費證明**（X5「盤點 0 付費呼叫」；L1014、L1557 #1312、L2652；C 稿 §6.3 移植，三層）：
1. **型別**：`HarnessCommandKind`（`crates/thala-domain/src/agent.rs:51`）不新增任何送 prompt 的變體；`harness/pi.json` 只有版本命令（O-01 確認後才可能加免費的登入狀態命令）；pi 的登入狀態由 key 檔是否存在判定，不做任何網路探測。
2. **出貨表靜態檢查**：M3 的 `s11_12_shipped_harness_tables_free_commands_disjoint_from_launch`（`crates/thala-daemon/tests/discovery.rs:33`）擴及 `harness/pi.json`（F-SNAP10）。
3. **執行**：fake harness（新增 `THALA_FAKE_AS=pi`）記錄 argv；fixture 跑「啟動盤點＋至少 3 個週期＋憑證移除觸發＋reset 到期重評＋`refresh --agents`＋100 次 `thala status`」，斷言四個 harness 的 argv ⊆ 命令表、付費計數 0、fake pi 端點請求數 0（F-SNAP4；CI container job 內再跑一次）。

### 6.4 discovery 持久化整併（C8）
`thala-daemon.rs` 的 `persist_discovery`（`crates/thala-daemon/src/bin/thala-daemon.rs:1751`）與 Core 的 `persist_core_discovery`（`crates/thala-daemon/src/core_loop.rs:323`）改呼叫 store 的單一入口 `persist_discovery_batch`（同一交易：AgentCapability snapshot＋必要時的 Quota snapshot 合併），兩呼叫端只保留排程差異。store 入口由 WP3 交付，WP5 改兩個呼叫端；`core_loop.rs` 的修改只限把呼叫改到新入口（WP9 擁有主體，此處為單行替換，§13.4）。

### 6.5 skill 清單的定期掃描（T-10；C2；X6）
- **執行者**：維持 Core（m3 §0.5 第 24、34 條的偏離沿用，Q-02）；**新增週期**：每 `skill_scan_interval_secs`（預設 60）掃描一次，加上 M3 既有的啟動與形成新 ReadyJob 前掃描、`thala refresh --skills`。只做 polling＋digest 比對，不做 filesystem watch（L2840）。
- **skills 來源**（D-34；astra r1 #2；SP3 §3）：canonical store 有以 symlink 登記的 skill（entry 本身指向 root 外，owner 裁決 2026-10-10，m3 §9.2 L2975），另有 12 個目標不存在的 symlink（exit L44～L60）。`thala-ctl sync-skills` 對每個 entry **只解一層參照**：entry 是 symlink 時以 `readlink -f` 取目標目錄，以 `rsync -a`（不得 `-L`／`--copy-links`）把目標內容複製到 `/skills/gen-<n>/<name>/`；entry 是一般目錄時同樣 `rsync -a`。目錄樹**內部**的 symlink 原樣保留（連結字串不改），由 Core 在 `gen-<n>` 內以 m3 §9.2 的同一掃描器判定：解析後落在該 entry 之外者 Invalid（`TargetOutsideRoot`，`crates/thala-domain/src/skill.rs:85`、`:126`），懸空者 Invalid（`DanglingSymlink`）；Invalid 項的內容不進 digest、不進快取、不 materialize。合法的相對內部連結在 `gen-<n>` 內仍可解析；指向絕對路徑的內部連結在容器內多半懸空或越界，一律依掃描結果判 Invalid（§16 第 29 項）。懸空 entry 在 `gen-<n>` 留一個指向世代內不存在路徑的相對 symlink（`<name> -> .missing/<name>`），讓清單照實報 `DanglingSymlink`，不讓 rsync 回 23 或靜默消失（m3 §9.3「Invalid 項進清單」）。全部 entry 複製成功後寫 `/skills/gen-<n>/.complete`（內容＝該世代的檔案清單 digest），再以 `ln -s gen-<n> current.tmp && mv -T current.tmp current` 原子切換相對 symlink `current`（保留最近 3 代；C 稿 §6.4）。`/skills` 掛的是穩定父目錄，腳本不替換它本身（SP3 §3：被掛載的目錄本身被替換時容器看不到）。Core 每次掃描先 `readlink` 一次 `current`、確認 `.complete` 存在，再掃描該世代目錄；無 `.complete` 的世代不採用、清單維持上一份、doctor `SkillGenerationIncomplete`。
- **可重現**：`SkillListSnapshot.source` 記錄世代名稱與 `.complete` digest（§4.10）；job 記錄清單 digest（M3）；materialize 一律從內容定址快取複製（m3 §9.4），快取 entry 被任何 retention 期內 job 引用就不得刪除（§11.3）。因此「重跑舊 job 的清單」只需 digest，不需舊世代目錄還在。
- 多 UID：`/skills` 唯讀、對 Core UID 可讀；快取在 `/claim/skill-cache`（Core UID 寫、job 唯讀）。

### 6.6 skill 使用的機械觀測（T-18；C7；不擋出關）
codex `--json` 的 command_execution 事件與 claude stream-json 的 Read 工具事件若出現對 `THALA_SKILLS_DIR/<name>/SKILL.md` 的讀取（exit §5 已見兩者皆有此類事件），記為機械觀測的使用；payload 自報保留為輔。兩者不一致時以機械觀測為準並記 diagnostic。agy、pi 未實證前維持自報。

### 6.7 fixture（snapshot）

| fixture | 輸入 | 期望 | 反例 | 平台 | WP |
|---|---|---|---|---|---|
| F-SNAP1 `s11_12_periodic_discovery_reflects_credential_removal_without_launch` | 無任何 Ready；刪除憑證來源目錄內的 codex 檔 | `credential_poll_secs` 內 snapshot `credential_ok=false`、status 顯示不可用、doctor `CredentialSourceMissing`；期間 0 次 launch | 只有 launch 時才更新 | Linux、容器 | WP5 |
| F-SNAP2 `s11_12_periodic_discovery_reflects_logout` | fake harness 的 login 命令改回 logged_out | 下一個 interval 內反映 | 永遠沿用舊值 | 共同 | WP5 |
| F-SNAP3 `s11_12_credential_dir_rename_replace_detected` | 以 rename 替換來源檔（新 inode） | 快取更新、discovery 觸發 | 看不到替換 | Linux | WP5 |
| F-SNAP4 `s11_12_container_zero_paid_calls_over_three_cycles` | release image、fake harness／fake pi 端點、跑三個 interval | 所有 argv ⊆ 免費命令表；付費計數 0；fake pi 端點請求數 0 | 任一 prompt 或 launch 旗標出現在盤點 | 容器 | WP5 |
| F-SNAP5 `s11_12_discovery_hang_does_not_block_periodic_other_harness` | codex fake 的 version 命令 sleep 超過逾時 | 其他 harness 照常更新；codex 本輪 unknown 不抹掉既有有效觀測 | 整輪卡住 | 共同 | WP5 |
| F-SNAP6 `s11_12_container_discover_matches_image_manifest` | release image（CI 無憑證） | 六欄等於 §6.3 基準（logged_out） | 版本不符、登入狀態猜測 | 容器 | WP5 |
| F-SNAP7 `s11_12_agy_discover_reports_unknown_login_honestly` | agy 出貨表、無已知憑證位置 | login＝unknown、`dispatch_enabled=false`、不出現在可選 model | 回 logged_in 或 logged_out | 共同 | WP6 |
| F-SNAP8 `s11_12_discovery_persist_single_entry_no_duplicate_snapshot` | daemon 與 Core 同時寫相同觀測 | 只有一筆 snapshot | 兩筆 | 共同 | WP5 |
| F-SNAP9 `s11_12_discovery_temp_home_removed_after_task` | discovery 成功與失敗各一次；以 kill 中斷一次後重啟 daemon | 暫存 HOME 皆被刪除（重啟時清殘留） | 憑證副本殘留 | Linux | WP5 |
| F-SK1 `s9_6_periodic_scan_new_skill_visible_to_next_job` | 新增 skill 世代、無任何 Ready action | `skill_scan_interval_secs` 內 snapshot 更新；下一個 job 的 pinned 清單含新 skill | 要等 Ready action 或重啟 | 共同 | WP5 |
| F-SK2 `s9_6_updated_skill_next_job_new_digest_previous_job_reproducible` | job A 用 D1；更新 skill 後 job B；之後從快取重新 materialize A 的清單 | B＝D2；A 重新 materialize 的 bytes digest＝D1 | A 不可重現 | 共同 | WP5 |
| F-SK3 `s9_6_incomplete_generation_not_adopted` | `current` 指向無 `.complete` 的世代 | 清單不變、doctor `SkillGenerationIncomplete` | 採用半套 | Linux | WP5 |
| F-SK4 `s9_6_container_skill_sync_generation_swap` | 容器執行中 host 端 `sync-skills`（`mv -T` 切換相對 symlink `current`；SP3 §3）；記錄被掛載父目錄的 inode | 掃描恰好看到舊或新世代之一，不混合；新世代在 `skill_scan_interval_secs` 內可見；父目錄 inode 前後相同 | 混合兩世代；替換被掛載目錄本身而容器看不到新世代 | 容器 | WP5 |
| F-SK5 `s9_6_skill_source_record_does_not_change_existing_snapshot_id` | 舊 SkillListSnapshot JSON（無 source）重算 id | id 不變 | 既有列讀不回 | 共同 | WP1 |
| F-SK6 `s9_6_mechanical_skill_usage_from_harness_events` | fake codex／claude 事件含 SKILL.md 讀取，payload 自報不同 | 記錄機械觀測、diagnostic 記不一致 | 只採自報 | 共同 | WP5 |
| F-SK7 `s9_6_sync_skills_keeps_nested_symlink_boundary_and_invalid_entries` | temp canonical store：(a) entry `a` 是指向 root 外目錄 `A` 的 symlink，`A` 內有合法的相對內部連結；(b) entry `b` 內的 `scripts/data` 分別是指向 entry 外 canary 檔（內容為固定隨機字串）的相對與絕對 symlink；(c) entry `c` 是懸空 symlink。執行 `thala-ctl.d/sync-skills.sh` 後由 Core 掃描，再 launch 一個引用 `a` 的 fake harness job（astra r1 #2） | (a) Valid、digest 等於直接掃描 `A` 的結果、可 materialize；(b) Invalid（`TargetOutsideRoot`，理由為固定文字），canary 字串不出現在 `gen-<n>`、`/claim/skill-cache`、job 的 skill 掛載目錄的任何檔案 bytes 中；(c) 清單含 `c` 且為 Invalid（`DanglingSymlink`），腳本退出 0、`.complete` 存在 | 改回 `rsync -aL` → canary bytes 出現在 generation、快取或 job 掛載；`c` 從清單消失或腳本因 rsync 回 23 而失敗 | Linux | WP4b |
| F-SNAP10 `s11_12_shipped_harness_tables_free_commands_disjoint_from_launch`（擴充） | 四個出貨表（含 `harness/pi.json`） | 每個免費命令與 launch 命令不相交；pi 只有版本命令 | pi 出貨表含送 prompt 的命令 | 共同 | WP6 |

---
## 7. pi、subscription-first fallback、quota、每訂閱預留、budget（S3、S4、X4 的 pi、X7）

### 7.1 pi harness（C3；O-01）
- M4 只允許一個 pi profile（A 稿 §7.1；多 profile 屬之後里程碑）。`HarnessKind::Pi`（§4.2）；出貨表 `crates/thala-daemon/harness/pi.json`（新檔）；adapter `crates/thala-daemon/src/agents/pi.rs`；執行檔以 `THALA_PI_BIN` 或 PATH 解析（沿用 `crates/thala-daemon/src/config.rs:163`）。載入器不再寫死三個檔（`crates/thala-daemon/src/agents/mod.rs:124`），改為讀 harness 目錄下所有 `*.json` 並以 `HarnessKind` 驗證檔名。
- **discover（不連網）**：版本＝`pi --version`（命令表的 Version 命令）；登入＝`api_profile_login_state(profile, key 檔是否存在)`（§4.2），不讀 key 內容、不打端點；model＝profile 宣告；額度可讀＝不適用；skill 支援＝出貨表（實證前 unknown）。`base_url` 只存設定，discovery 從不連線（`s11_12_pi_discover_six_fields_no_network` 以 fake 端點的請求計數為 0 證明）。
- **launch**：argv、provider 選項與 key 的交付方式依 pi 的實際 CLI（**未查到**；O-01）。規格約束（與 CLI 無關）：key 只能以「job HOME 下 0600 檔案」或「只存在於 harness 程序環境」交付；`launch.json`、`runtime.json`、SQLite、derived view、log 不得含 key bytes（L1028、L1535）。若 pi 只能從環境變數讀 key，由 wrapper 在 exec harness 前從授予檔讀出並設入該程序環境，不寫進 `launch.json` 的 env 區（`s17_1_pi_key_never_in_launch_json_or_sqlite`）。
- **C5 身分**：pi 的實際 model 取自 API 回應中的 model 欄（原生協定輸出，m3 §7.5 原則）；出貨表 `identity_pointer` 指向該欄。取不到 → 依 M3「unobservable identity 不是 silent success」處理。
- **usage**：API 回應中的 token 計數 → `UsageRecord{source: ApiResponse}`；欄位名稱依 pi 輸出（未查到，WP6 實證）。

### 7.2 subscription-first fallback 與 pi 進場（L1505–1535；D4、D7；D-14、D-23）
- 推導沿用 M1 的 API lane：`next_step` 在可用訂閱為空、`ApiFallback::AllowedAfterSubscriptions` 且 `api_budget_remaining > 0` 時挑 `harness == "pi"` 的 model（`crates/thala-domain/src/next_step.rs:4336`～`:4337`、`:4345`）。**這段不改**。
- **API budget 的 store 端輸入**（D-14；A 稿 §7.3；取代 B 稿的 Core 端預檢）：`load_resources` 計算 `ResourceFacts.api_budget_remaining` 的段落（`crates/thala-store/src/facts.rs:2584`，現行加總所有 `scope='api'`）改為：只看 provider＝`pi:<profile>` 的列；以**現役列**（該 profile 版本最大者）的 limit 作為 profile 總上限，剩餘＝`api_profile_remaining(現役 limit, 該 profile 全部版本的未結預留＋已結算, 該 profile 全部 overrun)`（舊版本的用量與 overrun 照算，升版不會讓它們消失；對抗審查 failure-8），最後經 `pi_dispatchable_remaining`（不足一個 job 的 `reserve_units_per_job` → `Units(0)`）。因此 API budget 不足時推導自然不選 pi、claim 得 `Blocked(NoEligibleAgentModel)`（L1555「pi 也不可用 → blocked」），不新增 `BlockedReason` 變體，也不會出現「推導說可用、dispatch 每 tick `Overspend`」的循環（FM-12）。
- **dispatch 交易**（`dispatch_job`，`crates/thala-store/src/write.rs:2481`）：pi job 在同一交易寫 (1) claim budget 的 Estimate＋Reserve（M3，job 單位）、(2) 現役 API budget 的 Estimate＋Reserve（金額＝`reserve_units_per_job`，千 token）與 `job_api_reservations` 列；訂閱型 job 寫每訂閱預留（§7.4）。交易內另以 `api_profile_remaining` 重算 profile 剩餘，不足 `reserve_units_per_job` 即回滾（同一 tick 內多次派工時 facts 已過時；現役列自己的 ledger 不含舊版本用量，`ledger_apply` 不會因此回 `Overspend`，所以不能只靠它）。任何一筆 `ledger_apply` 或此重算失敗 → 整筆回滾、本 tick 不派；下一 tick 的 facts 已反映 → 推導不選 pi。
- **首選 eligible 的缺口與空集合分支**（D-23；G-19；FM-25；astra r1 #6）：pi 若在 `allowed_agent_models`，會進入首選 eligible（`crates/thala-domain/src/next_step.rs:4059`），JEV 判斷或 `eligible[0]` 可能在訂閱可用時先選 pi，違反 subscription-first（L1507～L1524）。但只排除 pi 還不夠：`:4076`～`:4078` 在 eligible 為空時直接 `NoEligibleAgentModel` 並 `continue`，API lane（`:4316`～`:4369`）只在「已選出一個訂閱、判定不可用、`next_available_model`（`:5860`）又無替代」時才會到達；所以授權只含 pi、或非 pi 的訂閱全被 `reassign_from`／`semantic_model`／獨立性剔除時，API budget 再充足也會 blocked，違反 L1555「可用訂閱集合為空 → pi 可用（受 API budget 與授權）」。M4 唯一的 M1 修補（§13.6 第 1 列，編排者已授權 2026-10-15；astra r2 後擴充）：(1) 首選 eligible 排除 `harness == "pi"`，但只作用於「從其他模型新選擇」——`reason` 為 `SemanticRepair` 且 `semantic_model`（`:4041`～`:4048`，失敗 attempt 的 agent＋model）本身就是該 pi 時保留，沿用 M1「Semantic 修復沿用該 attempt 的 agent＋model」的契約（m1 §6.5 第 4 點 L1437、m1 L1929；astra r2 #3）。保留下來的 pi 是 eligible 的唯一一項（`:4068`～`:4070` 的過濾只留同一 model），所以不經 JEV 判斷；進入選取前另須 `api_fallback == AllowedAfterSubscriptions` 且 `api_budget_remaining > 0`（與 API lane 同一組進場條件；授權包含該 pi 與獨立性已由 `:4066`～`:4071` 的同一過濾保證），不成立 → `NoEligibleAgentModel`；並行容量沿用 `schedule_resources` 既有的 `resource_capacity_wait`（`:4381`～`:4390`）只等待。現行 M1 沿用 pi 時不查這兩個條件（pi 沒有訂閱快照，`:4283` 以「snapshot unavailable」視為可用），M4 補上是因為 API budget 不足時 dispatch 交易的重算會每 tick 回滾（FM-12）；(2) 排除後 eligible 為空時，若「排除前」的 eligible 中有 pi（即通過同一組 `reassign_from`、`semantic_model`、`model_independent` 過濾）、`reason` 不是 `SemanticRepair`（前次 model 不是 pi 的 Semantic 修復不得換成 pi；與 `:4317` 替換分支的語意一致，但 `:4317` 本身只管「已選出訂閱、判定不可用」之後的替換，不是所有 pi 修復的禁令）、`api_fallback == AllowedAfterSubscriptions` 且 `api_budget_remaining > 0`，就以該 pi 走與 `:4334`～`:4369` 相同的 API lane（不經 JEV 判斷、不查訂閱快照，並行容量不足時沿用 `resource_capacity_wait` 只等待）；任一條件不成立照舊 `NoEligibleAgentModel`。API lane 的 pi 選取抽成同檔私有函式供兩處共用，`:4334`～`:4369` 的既有行為不變（F-PI4、F-PI9）。另外 pi job 收取時不寫 Quota snapshot（§7.3），pi 因此永遠不出現在 `ResourceFacts.subscriptions`，`next_available_model` 不會把 pi 當成替代訂閱而繞過 API lane 的授權與 budget 檢查（F-PI9）。
- **`FallbackTrace`**：每次選模（不論是否進 pi）由 Core 以 `fallback_trace(order, resources, api_fallback, estimate)` 形成：列出依序被跳過的每個訂閱與原因（`AvailabilityDecision`、扣除預留後的週剩餘、reset 時間）、最後選中者、是否進 API、API 剩餘與估計。寫入：(1) 派工交易內的 `job_selection_traces`（job 層、不可變）；(2) derived view 的 diagnostic（claim 層、隨推導覆寫）。`thala status`／`thala inspect` 顯示（T-17）。避免 silent fallback（L1535）。
- `fallback_trace` 是投影，不是第二套選模邏輯：proptest 斷言其 `selected` 等於推導對同一 facts 的選擇（A 稿 F-PI6 的作法，併入 F-PI6），不一致即測試失敗。API 的「估計」＝該 profile 的 `reserve_units_per_job`。
- **RPM／TPM**：`WaitingOnly` 只 waiting，不換訂閱、不進 pi（L1551；`s17_2_rpm_tpm_waits_not_pi`）。
- **pi 也不可用**（未登入、profile 無效、API budget 0）→ M1 推導得 blocked；`FallbackTrace.refusal` 填原因；最早 reset 時間或憑證修復後重新評估（L1555）。

### 7.3 quota 觀測：weekly 與 5h（T-12；C6；D5）
- **只用免費訊號**（L1014）：三個訂閱 harness 都沒有免費額度命令；出貨表的 `quota_readable` 在 discovery 寫死為 false（`crates/thala-daemon/src/agents/mod.rs:419`），M4 不改這個值（評審一 blocker J1-B5）。weekly／5h 的主要來源是**真實 job 的事件**：
  - claude：stream-json 的 `rate_limit_event`，`rate_limit_info.unifiedWindows.{five_hour,seven_day}.{utilization,resetsAt}`。repo 已解析阻擋型事件以取得 retry-after（`crates/thala-daemon/src/discovery.rs:1697`、`:1718`）；M4 擴充為**所有**此類事件都轉成 `QuotaWindowRecord`（seven_day→Weekly、five_hour→FiveHour；used_pct＝utilization×100 取整、上限 100）。非阻擋事件是否帶 utilization：未查證，以 SP4 擷取的實機 stream 取證並記 §14.6。
  - codex：**未查到**免費額度來源（repo 只有 `turn.completed` 帶 `usage.input_tokens` 的測試樣本，`crates/thala-daemon/src/discovery.rs:2372`）。線索（未查證，A 稿 §7.4 引編排者實測紀錄）：rollout 事件可能有 `token_count.rate_limits`；WP7 開工前必須以 SP4 擷取的真實輸出（去識別後存成 fixture，§13.2；astra r1 #16）核對，核對不到的欄位不得宣稱可讀。WP7 實機檢查事件串流與 rollout 檔是否帶額度欄；沒有就維持 unknown（§17.2 L1547：unknown 視為可用、真實 quota 錯誤即改標 exhausted）。
  - agy：不派工 → unknown。
  - pi：API 制，沒有 weekly 概念，受 API budget 限制（L1524）；pi job 收取時一律不寫 Quota snapshot（§7.2；astra r1 #6）。
- **合併規則**（`merge_quota_windows`；對抗審查 coverage-5）：Weekly 依觀測值分兩類——(1) 已知剩餘 <10%（used_pct ≥ 90）：有效至 `resets_at_unix`，期間一律 `SkipToNext`（L1545 的喚醒條件是 reset 時間；額度到 reset 前只會單調下降，TTL 不得讓它過期成 unknown 而被當成可用）；沒有 reset 時間者以 `observed_unix + weekly_ttl_secs` 作保守過期；(2) 剩餘 ≥10%：有效至 `min(resets_at_unix, observed_unix + weekly_ttl_secs)`（預設 TTL 21600 秒，編排者暫定），因為之後可能惡化。過期 → `weekly_remaining_pct = None`（unknown，L1547 視為可用）。FiveHour：used_pct ≥ 100 → `five_hour_exhausted = true`，至 `resets_at_unix`（沒有 reset 時間 → 1 小時後再試，L1547 的「都沒有則 1 小時後再試」）。真實 job 以 quota 錯誤結束 → exhausted（M3 已有）。
- **何時寫**：harvest 交易內（沿用 `crates/thala-daemon/src/harvest.rs:266` 的 `quota_after_job` 位置）；同 model 多訂閱時不寫（M3 已有的歸屬保護，`crates/thala-daemon/src/harvest.rs:1209`）。

### 7.4 每訂閱並行 slot 與額度預留（L1221–1223、L2824；T-11；O-14）
- **資料**：小表 `subscription_reservations`（§9.7），不改 `budgets.scope` 的 CHECK（`crates/thala-store/migrations/0001_init.sql:76`）。
- **同一交易**（L2824）：`dispatch_job`（`crates/thala-store/src/write.rs:2481`）的交易內依序：(1) 讀該訂閱進行中的預留；(2) `subscription_reservation_ok`（slot 數 < `Authorization.max_concurrent_jobs_per_subscription`；扣除預留後週剩餘 ≥ 10% 或 unknown）；(3) 寫 ledger Estimate＋Reserve（M3）；(4) 寫 `subscription_reservations`。任一失敗整筆 rollback，Core 本 tick 對該 ReadyJob 回 Waiting（不 churn）。
- **額度預留語意**：每個進行中 job 預留 `quota_reservation_pct[persona]`（預設 planner 2、builder 5、reviewer 3，編排者暫定）個百分點；`effective_weekly_remaining = observed − Σ預留`（飽和）；低於 10% → `SkipToNext`。觀測若在 job 執行中到達、已含部分消耗，會與預留重複扣——**刻意保守**：只會提早換訂閱，不會超用（§16 已知限制）。unknown 觀測不扣（unknown 不算低於 10%，L1518）。
- **釋放**：harvest 的 Settle 交易內、supersede 的 Release 交易內（m3 §7.8 四條鏈）；`released_seq` 只能寫一次（trigger）。

### 7.5 budget：reserve → bind → settle（L1156–1163；D1、D3；D-7、D-13、D-14）

| 預算 | 單位 | Estimate＋Reserve（dispatch，Core） | Bind（launch，daemon） | Usage（harvest，Core） | Settle（harvest，Core） | Release |
|---|---|---|---|---|---|---|
| claim budget | `job_units`（M1～M3 語意） | `estimated_units`（M1 推導，每 job `Units(1)`，`crates/thala-domain/src/next_step.rs:733`；`crates/thala-daemon/src/core_loop.rs:1296`） | M3 | 不寫 | ＝預留（M3 行為） | 0 |
| pi API budget | `kilo_tokens` | `reserve_units_per_job` | 與 claim 的 Bind 同交易 | `usage_units`（可觀測時） | `settlement_for`：min(實際, 預留)；不可觀測＝預留 | 預留 − settle |

- **為什麼 claim budget 不改成 token**（D-13；N-1）：M1 的估計是每 job `Units(1)`；若 claim budget 改計 token，`settle = min(實際, 1)` 會讓每個 job 都記巨量 overrun、claim budget 立即耗盡。真實 token 一律記在 `job_usage`，供 `CostView` 與 M5 量測使用。
- **超支不卡收取**（D-7）：M1 的 `ledger_apply` 在 reserved＋settled 會超過 limit 時回 `Overspend`（`crates/thala-domain/src/budget.rs:147`、`:231`）；照實 settle 會讓 harvest 交易中止、job 永遠收不了（#1306 類卡死）。所以 Settle 不超過預留，超出部分寫 `job_usage.overrun_units`；store 計算 profile 剩餘時把 overrun 一併扣除（`api_profile_remaining`，飽和），再經 `pi_dispatchable_remaining` 輸入推導（§7.2）。結果：帳不爆、收取不卡、超用立刻反映在後續可用額（F-B1、F-B2）。單一 job 的超出量在 M4 不中途中止（daemon 不讀 job 的即時用量），上限即「一個 job 的實際用量 − 預留」，以 `reserve_units_per_job` 控制（§16）。
- **usage 一律記錄**（含只動 claim budget 的訂閱型 job）：每個 launched attempt 在 harvest 交易內寫恰一列 `job_usage`；不可觀測寫 `source='unobservable'`，`CostView.unobserved_jobs` 計數。
- **usage 來源**：codex `turn.completed.usage`（欄位完整性未查證，WP7 實證）；claude stream-json 的結果事件 usage（未查到 repo 內解析，WP7 實證）；pi 的 API 回應（O-01）。
- **settlement key**：claim 沿用 `<job>:<attempt>:terminal`（m3 §7.8）；API 為 `<job>:<attempt>:terminal:api`；supersede 為 `…:superseded` 與 `…:superseded:api`（M3 鏈：Bind→Settle(0)→Release 全額）。`settlement_key` 的 UNIQUE（0001）保證重複 harvest 不重複扣（L1163）。
- **API budget 建立路徑**（D3、D-14）：設定 `api_budget_limits: {profile → limit}` 與 `ApiProfileRecord.budget_version`；Core 啟動時以 `api_budget_id(profile, version)`、provider＝`api_budget_provider(profile)`、`unit_kind='kilo_tokens'` 冪等 `insert_budget`（`crates/thala-store/src/write.rs:1491`）。操作者也可 `thala budget api create --profile <p> --limit <n>`（A 稿 §5.5；寫下一個版本列）。調整額度＝新版本列（budgets 為 append-only，`budgets_no_delete`）；新列的 limit 是該 profile 的**總上限**，不是增量（編排者暫定，O-28；對抗審查 failure-8），新列成為**現役列**；舊列只承接既有 reservation 的結算、不再接新預留；剩餘一律以 `api_profile_remaining` 計，舊版本的已結算、未結預留與 overrun 照算（F-B5、F-B8）。`thala budget api create` 先印出該 profile 目前的已用量（含 overrun）與新上限下的剩餘；新上限低於已用量時照樣建立，但剩餘為 0 並警告。
- **冪等**（L1163）：`job_usage` 以 `(job_id, attempt)` 為主鍵，重放寫入相同內容即 no-op、不同內容即拒絕（`InvalidData`）。

### 7.6 root／claim 成本基礎資料（D6；Z15）
- `CostView`（§4.4）：claim 的實際 token（input＋output，取自 `job_usage`）、root 彙總（root 與其子 claim；沿用 `root_cost` 的歸屬規則，`crates/thala-domain/src/budget.rs:277`，但以 `job_usage` 的實際值計）、claim budget 已結算 job 數、pi API budget 已結算千 token 與 overrun、不可觀測 job 數、金額（有價格表時）。
- 呈現：`thala status <claim>` 一行成本摘要；`thala inspect` 列每 job 的 usage 與 `FallbackTrace`。不做 analytics、不做跨 claim 報表（M7，L2276）。
- M5 需要的欄位（L2204、L2335）全部可由 `job_usage` 重建：harness、model、四種 token、cost、時間。

### 7.7 fixture（pi、fallback、quota、預留、budget）

| fixture | 輸入 | 期望 | 反例 | 平台 | WP |
|---|---|---|---|---|---|
| F-PI1 `s11_12_pi_discover_six_fields_no_network` | fake pi、fake 端點計數器、有／無 key 檔各一 | 六欄正確；有 key＝logged_in、無＝logged_out；端點請求數 0 | 為判斷登入打 API | 共同 | WP6 |
| F-PI2 `s17_2_empty_subscription_set_dispatches_pi_within_api_budget` | 三訂閱皆 `UnavailableDoctor`；授權 `AllowedAfterSubscriptions`；API 預算足夠 | 選 pi、派工；同一交易內 claim budget（job 單位）與現役 API budget（千 token）各一筆 Reserve、`job_api_reservations` 一列；`FallbackTrace` 列出三個跳過原因與進 pi | 直接 blocked；silent fallback；只寫一邊的 Reserve | 共同 | WP7 |
| F-PI3 `s17_2_pi_refused_when_api_budget_insufficient` | 同上但現役列剩餘（已扣 overrun）＞0 且 ＜ `reserve_units_per_job` | `api_budget_remaining`＝0 → 推導 `Blocked(NoEligibleAgentModel)`；`FallbackTrace.refusal`＝「API budget 不足」；doctor `ApiBudgetExhausted`；無 ledger 列；之後每 tick 不嘗試 dispatch | dispatch 交易每 tick 因 `Overspend` 失敗 | 共同 | WP3、WP7 |
| F-PI4 `s17_2_subscription_first_pi_not_selected_while_available` | 一個訂閱 `AvailableQuotaUnknown`；pi 也在 `allowed_agent_models`；fake JEV 的選模判斷回 pi | 選該訂閱、不選 pi（pi 不在首選 eligible，D-23）；`FallbackTrace` 無 pi | unknown 被當低於 10% 而進 pi；判斷選 pi 就派 pi | 共同 | WP1、WP7 |
| F-PI5 `s17_2_rpm_tpm_waits_not_pi` | 唯一訂閱 `WaitingOnly` | waiting、不進 pi | 進 pi | 共同 | WP7 |
| F-PI6 `s17_1_fallback_trace_explains_skip_and_pi` | 依序：週 7%、5h 耗盡、未登入 → 進 pi | status／inspect 顯示三列原因、reset 時間、API 剩餘；proptest：任意 facts 下 `selected` 等於推導的選擇 | 只顯示結果；說明與實際選擇不一致 | 共同 | WP1、WP7 |
| F-PI7 `s17_1_pi_key_never_in_launch_json_or_sqlite` | pi job 執行完；掃描 runtime 目錄、SQLite dump、derived view、daemon／Core log | 找不到 key bytes | 任一處出現 | Linux | WP6 |
| F-PI8 `c5_pi_observed_model_equals_selected_fake` | fake pi 回應 model 欄＝／≠選定 | 相等 → 接受；不等 → contract_violation；缺欄 → 不得 silent success | 接受 payload 自報 | 共同 | WP6 |
| F-PI9 `s17_2_empty_subscription_candidates_enter_api_lane_with_guards` | 表驅動（astra r1 #6）：(a) `allowed_agent_models` 只含 pi、`AllowedAfterSubscriptions`、API 足夠；(b) 同 (a) 但 API 剩餘 0；(c) 非 pi 訂閱全被 `model_independent` 剔除、pi 獨立；(d) 同 (a) 但 `api_fallback` 不是 `AllowedAfterSubscriptions`；(e) 同 (a) 但全域並行已滿；(f) `SemanticRepair` 且前次 model 非 pi（兩案：前次的訂閱已從授權移除；仍在授權內但判定不可用（`:4317` 分支）；兩案的 pi 都可用且 API 足夠）；(g) 一個 pi job 收取後再推導一次。astra r2 #3 加入沿用案——前次 attempt 為 pi:P 且以 Semantic 失敗結束：(h) `AllowedAfterSubscriptions`、API 足夠、容量足夠，另有一個可用訂閱也在 `allowed_agent_models`；(i) 同 (h) 但 API 剩餘 0；(j) 同 (h) 但 `api_fallback` 不是 `AllowedAfterSubscriptions`；(k) 同 (h) 但全域並行已滿；(l) 同 (h) 但授權修訂後 `allowed_agent_models` 已不含 pi:P | (a)(c) 選 pi、派工，`FallbackTrace.entered_api=true`；(b)(d)(f) `Blocked(NoEligibleAgentModel)`，`FallbackTrace.refusal` 有原因（(f) 不換成 pi）；(e) waiting（`AgentCapacity`）、不 blocked；(g) 沒有 pi 的 Quota snapshot、`ResourceFacts.subscriptions` 不含 pi；(h) 沿用 pi:P、派工（不換成可用訂閱、不經 JEV），`FallbackTrace.selected`＝pi:P、`entered_api=true`；(i)(j)(l) `Blocked(NoEligibleAgentModel)`，(i)(j) 的 `FallbackTrace.refusal` 有原因；(k) waiting（`AgentCapacity`）；既有 F-PI4、F-PI5 照綠 | 只排除 pi 而不補空集合分支 → (a)(c) 為 blocked；pi 經 `next_available_model` 進場而跳過 budget 檢查；改回 r2 的不分 reason 排除 → (h) 為 blocked；沿用 pi 時不查 budget 與 `api_fallback` → (i)(j) 派出 pi；(f) 換成 pi 或 (h) 換成訂閱 → 違反「Semantic 修復不換模型」 | 共同 | WP1、WP7 |
| F-Q1 `s17_2_real_job_quota_event_updates_snapshot` | fake claude 輸出 seven_day utilization 0.93 的事件 | Quota snapshot 週剩餘 7 → 下一次選模 `SkipToNext` | 忽略非阻擋事件 | 共同 | WP7 |
| F-Q2 `s17_2_quota_observation_expires_to_unknown_after_reset` | 兩案：(a) 週剩餘 40% 的觀測逾 TTL（未到 resetsAt）；(b) 週剩餘 5% 的觀測越過 resetsAt | 兩案週剩餘皆回 unknown（可用） | (a) 永久沿用舊值；(b) 越過 reset 仍判低於 10% | 共同 | WP1 |
| F-Q7 `s17_2_below_threshold_weekly_persists_until_reset` | claude 的 seven_day utilization 0.95、resetsAt＝4 天後；時間推進 7 小時（大於預設 TTL 6 小時）；另案同觀測但無 resetsAt（對抗審查 coverage-5） | 前者到 resetsAt 前每次選模皆 `SkipToNext`（L1545），越過 resetsAt 才回 unknown；後者逾 TTL 回 unknown | 6 小時後被當成可用而派工 | 共同 | WP1 |
| F-Q3 `s17_2_five_hour_exhausted_until_reset_then_available` | five_hour utilization 1.0、resetsAt＝T | T 前 `TemporarilyUnavailable`，T 後可用；無 reset 時 1 小時 | 原地等待 | 共同 | WP1 |
| F-Q4 `s17_2_claude_rate_limit_event_parser_table` | 各種事件樣本（含缺欄、非數字） | 解析表；壞事件不寫 snapshot | 壞事件讓 harvest 失敗 | 共同 | WP7 |
| F-Q5 `x5_real_quota_change_reflected_container` | 容器實機：真實 claude job 後讀 snapshot | 週／5h 值與事件一致 | — | 容器實機 | WP14 |
| F-Q6 `s17_2_quota_unknown_codex_stays_available_until_real_quota_error` | codex 無額度來源；真實 job 回 quota 錯誤 | 之前 unknown 可用；之後 exhausted | 未觀測就判 exhausted | 共同 | WP7 |
| F-RSV1 `s12a_subscription_slot_and_cost_reserved_in_same_transaction` | 在 Reserve 與 reservation 寫入之間注入 crash point | 兩者皆無或皆有 | 只有其一 | 共同 | WP3 |
| F-RSV2 `s12a_concurrent_dispatch_never_exceeds_per_subscription_slots` | proptest：多 ReadyJob 交錯派工、harvest、supersede | 任何時刻每訂閱進行中預留 ≤ 上限 | 超過上限 | 共同 | WP3 |
| F-RSV3 `s12a_quota_reservation_skips_to_next_before_overrun` | 觀測 20%、已有 3 個 builder 預留 5 點 | 第 4 個改選下一訂閱 | 四個都派到同一訂閱 | 共同 | WP7 |
| F-RSV4 `s12a_reservation_released_exactly_once_on_harvest_and_supersede` | 四條 ledger 鏈（m3 F-B3） | 每條恰釋放一次 | 重複釋放或洩漏 | 共同 | WP3 |
| F-RSV5 `s12a_unknown_quota_not_reduced_by_reservation` | 觀測 unknown＋多個預留 | 仍可用 | unknown 被扣成低於 10% | 共同 | WP1 |
| F-B1 `s12_settle_overrun_never_fails_harvest` | pi API budget（千 token）：預留 100、實際 250、limit 200 | Usage 250、Settle 100、Release 0、overrun 150；harvest 成功；現役列剩餘＝max(0, 200−100−150)＝0，下一個 pi 依 F-PI3 被擋 | Settle 250 使 `ledger_apply` 回 `Overspend`、harvest 中止 | 共同 | WP7 |
| F-B2 `s17_2_pi_overrun_reduces_remaining_and_blocks_next` | pi job 超用使剩餘 < 下一估計 | 下一個 pi 依 F-PI3 被擋 | 超支後仍派 pi | 共同 | WP7 |
| F-B3 `s12_unobservable_usage_settles_full_reservation` | pi job 無 usage 事件 | API budget Settle＝預留；`job_usage.source=unobservable`；`unobserved_jobs`＋1 | Settle 0 | 共同 | WP7 |
| F-B4 `s12_job_usage_replay_idempotent_conflict_rejected` | 重放相同與不同 usage | 相同 no-op、不同拒絕 | 重複計 | 共同 | WP3 |
| F-B5 `s12_api_budget_created_from_config_versioned` | v1 limit 1000：十個 pi job 各預留 100、實際 115（已結算 1000、overrun 150）；改設 2000 並升版本；再改設 1100 並升版本（對抗審查 failure-8） | 三個 budget 列；舊 reservation 在舊列結算；升到 2000 後剩餘＝2000−1000−150＝850；升到 1100 後剩餘 0（不足一個 job）且 CLI 警告 | 改寫既有 budget；升版後剩餘為 2000（舊用量與 overrun 消失） | 共同 | WP7 |
| F-B6 `s12_cost_view_root_aggregates_children` | root＋兩個子 claim 的 job usage | `root_tokens`＝三者 input＋output 合計；`unobserved_jobs` 正確 | 只算估計 | 共同 | WP7 |
| F-B7 `x7_real_pi_fallback_evidence` | 容器實機：三訂閱以設定停用 → 真實 pi job | 派 pi、usage 來自 API 回應、settle、`FallbackTrace` 完整；O-01 未到位則本列缺 → X7 未完成 | — | 容器實機 | WP14 |
| F-B8 `s12_6_api_budget_remaining_is_profile_total_minus_all_versions` | `pi:p` 的 v1（limit 500，已結算 400、overrun 30）與 v2（現役，limit 1000＝profile 總上限，未結預留 100、已結算 50）、另一筆非 `pi:` 前綴的 api budget（limit 1000，未用） | `api_budget_remaining`＝1000−(400＋100＋50)−30＝420；`reserve_units_per_job`＝500 時為 0；dispatch 交易內重算得同值 | 加總全部 api 列得 1950；只看現役列得 850（漏掉 v1 的用量與 overrun） | 共同 | WP3 |
| F-B9 `s12_6_job_units_claim_budget_chain_unchanged_plus_usage_row` | 訂閱型 job 的完整鏈（dispatch → launch → harvest），usage 可觀測 | claim budget 的 Estimate／Reserve／Settle 金額為 `Units(1)`、Bind 記 0（沿用 M1～M3 既有行為，m4-wp3-r2-rulings (3)），無 Usage 列；`job_usage` 一列含實際 token | claim budget 寫入 token 或出現 overrun | 共同 | WP3、WP7 |

---
## 8. attempt isolation、credential 最小化、candidate-test domain、build-id parity（S5、X3）

### 8.1 逐 attempt UID 租約（D-1；A12、G-10；T-13 改寫）
- **租約**：daemon 在 `begin_launch` 的交易內（m3 §6.3 第 4e 步），先讀 `dispatch_gates`、`launch_allowed` 為 false 即回 false 而不取租約（§5.7；§13.6 第 31 列；astra r2 #4），否則向 `uid_pool_for(persona, local_gate)` 對應的池取一個沒有未釋放租約的 UID，寫 `uid_leases`（部分唯一索引：同一 uid 只能有一筆 `released_seq IS NULL`）。job HOME、TMPDIR、worktree（含 `.git/worktrees/<id>/`）chown 給該 UID，並建立 attempt object 目錄 `/claim/attempt-objects/<job>@<attempt>`（租約 UID:core 2750，D-2）；wrapper 以該 UID 啟動 job shell（`crates/thala-daemon/src/platform/unix.rs:69` 一帶的降權路徑，`LaunchRecord.uid_gid` 改由租約填入，取代 `crates/thala-daemon/src/launch.rs:717` 的 persona 固定 UID）。
- **釋放條件**（`uid_release_condition`；分層見下一項）：(1) job 已收取；(2) 已有 process tree 退出列；(3) 容器 PID namespace 內沒有任何程序以該 UID 執行（掃 `/proc/<pid>/status` 的 Uid 行），且 daemon 已寫 `uid_leases.processes_cleared_seq`；(4) 該 attempt 的**全部可寫路徑**已清除（astra r1 #4）：job HOME、TMPDIR `/claim/tmp/<job>@<attempt>`（§8.3）、candidate-test 池的 `/claim/candidate-test/<job>@<attempt>/`（含 `home`、`tmp`、`state`，§8.6）一律由 daemon 以 root 刪除，worktree 已依 §17F.4 四條件回收或已轉為 Core 擁有；(5) attempt object 目錄已刪除（Core 收取匯入後由 daemon 刪除，§8.5；Core 對該目錄只有 r-x、刪不掉，SP3 §1.5）；(6) `/tmp`、`/dev/shm`、`/dev/mqueue`（唯讀 rootfs 下容器內僅有的 1777 位置）沒有該 UID 擁有的項目，且沒有該 UID 擁有的 SysV IPC 物件（SP3 §1.5）：檔案由 daemon 以 root `find <dir> -xdev -user <uid> -delete`（DAC_OVERRIDE、FOWNER 足以刪 sticky 目錄內他人的檔）；SysV IPC 由 daemon fork 出的子程序以本節同一降權路徑切成該 UID 後 `ipcrm`（六項 capability 沒有 CAP_IPC_OWNER，root 直接 `ipcrm` 會被拒；降權後可刪，不新增 capability）；掃描合計上限 10 萬項或 5 秒，超過則本輪不釋放並記 `UidLeaseHeld`。(4)～(6) 的理由：池 UID 會被後續 attempt 重用（§3.4 的 builder 池只有 8 個），同 UID 的下一個租約對前一 attempt 留下的檔案與 IPC 物件擁有完整的擁有者權限；SysV shm 預設 0644，不清會成為租約間的資料通道（對抗審查 coverage-1；astra r1 #4；F-ISO12、F-ISO15、F-ISO20）。容器模式下 job HOME 與 TMPDIR 不適用 §11.3 的「收取後 1 小時」延後刪除。
- **分層與殘留程序**（setsid 逃逸，FM-21、FM-36；astra r1 #3）：v0.3 以「已收取＋退出列」為回收前提、又要求退出確認前 UID 歸零；wrapper 在寫 terminal 前死亡而 setsid 子程序存活時三者互等（收取要 `confirmed_exit`，`crates/thala-daemon/src/harvest.rs:176`～`:186`；退出列只在 `Harvestable`／`ExitedWithoutTerminal`／`ConfirmedAbsent` 時寫，`crates/thala-daemon/src/rediscover.rs:67`），租約永不釋放、池逐次耗盡。改為四層，每層只依賴前一層：
  1. **退出列**（M3 原樣：rediscover 依 tree 0 寫 `process_tree_exits`）：只代表 wrapper 與它的 process tree 已死，**不**要求條件 (3)。
  2. **殘留程序回收**：有退出列且該 UID 仍有程序 → 等 `straggler_grace_secs`（M3 既有設定，`crates/thala-daemon/src/config.rs:46`）→ daemon 以 UID 為單位 SIGKILL（它們屬於已結束的 attempt，殺掉是安全的）→ 依下述回收迴圈直到歸零。**不**要求已收取。期間 doctor `UidLeaseHeld`（含 pid 清單）。
  3. **UID 歸零**：該 UID 無任何程序時 daemon 寫一次 `uid_leases.processes_cleared_seq`。容器模式下 Core 的收取在既有 `confirmed_exit` 之外另要求此欄已寫（`harvest.rs:184` 之後插入；§13.6 第 29 列，**編排者已授權**）；builder 的物件匯入也以此為前提（§8.5）。之後該 UID 不可能再有新程序：只有 daemon 會以它 spawn，而租約仍被持有；`no-new-privileges` 擋住以 setuid 換入。
  4. **收取 → 清理 → 釋放**：收取（含匯入）之後，daemon 依條件 (4)～(6) 清理，全部成立才寫 `released_seq`。
- **回收迴圈**（SP2 §3(c)、§5 第 5 點）：先殺該 attempt 的 session leader 與 wrapper 子樹，再以 `/proc/<pid>/status` 的 Uid 列掃描該 UID 的全部程序並 SIGKILL，`waitpid(-1, WNOHANG)` 回收（回 `(0,0)` 即跳出，不得空轉），再重掃；最多 10 輪，仍有殘留 → 租約保持、doctor `UidLeaseHeld`（含 pid 清單），下一個 tick 再試。D-state 程序殺不掉也走同一路徑（不釋放）。環境標記（`THALA_JOB_NONCE`）不作機制：SP2 §3(b) 實測需 SYS_PTRACE 且漏掉 `env -i` 的程序（A 稿的 SP2 備援不採用）。
- **setuid 逃逸**：`--security-opt no-new-privileges`（§3.6）使 setuid 檔在 exec 時不提權，job 無法以 setuid binary 換 UID 逃出比對（SP2 §3(c) 列的殘餘風險之一）。
- **實證與計畫依據**：SP2 §3(c) 在每 job 獨占 UID 的條件下，60 個程序含每 10 ms 再生的 respawner，三種 kill 順序皆 1～2 輪、0.2～0.36 秒收斂到 0；理論上掃描與 kill 非原子，所以保留輪數上限與告警。計畫 L1781 寫 `/claim`「per-job UID ownership」，L960 只要求「至少」分 Core、builder、reviewer、candidate-test UID。
- **與「真死才新 attempt」的關係**（L1032、L2164）：stage 的 current job 仍是 `Launched` 時推導只等待（`ProduceReason::AlreadyRunning` → `RunningJob`，`crates/thala-domain/src/next_step.rs:4256`～`:4263`），所以新 attempt 只在前一 attempt 被收取（Terminal）之後才會產生；容器模式下收取要等 UID 歸零（上一項第 3 層），所以「逃逸程序存活時不派新 attempt」由收取閘門保證，不再把條件 (3) 加進退出確認（v0.3 的作法正是循環等待的來源），也不改 M1 的推導。容器重建（runtime instance 改變）時舊容器的程序已被 kernel 終止，daemon 在 §5.2 第 8 步直接寫 `processes_cleared_seq`。殺不掉的程序（D-state）讓收取與租約保持，doctor `UidLeaseHeld`，由操作者決定 `restart --crash`（§3.8）。
- **池耗盡**：不 launch、Ready 保留、doctor `UidPoolExhausted`（F-ISO6）；不新增 `LaunchRefusal` 變體（daemon 端容量等待，與 worktree_capacity 相同處理）。
- **重啟對帳**（§5.2 第 8 步）：對每筆未釋放租約重算條件；job 已不存在於 SQLite（不可能，除非 volume 被換——已由 §5.6 擋下）→ doctor。
- **非容器（Local）部署**：沿用 M3 的 persona 固定 UID 與同 UID opt-in；租約只在 `deployment = container` 啟用。Windows 不受影響。
- 理由：L960 只要求「至少」分 Core、builder、reviewer、candidate-test UID；m3 L230 把「逐 job 身分」留給 M4。逐 attempt UID 同時解決三個故障：setsid 逃逸的真死判定、同 persona 並行 job 互寫（M5 L2188 cross-talk）、他 job 預先持有的可寫 fd（m3 §1.0 原列「不防」）。

### 8.2 root 布局與容器模式的信任模式（A9、B4；D-8）
- 容器模式下 daemon 啟動時執行 `ensure_root_layout`：**只建立缺少的目錄**並設定其擁有者與權限（含 `.git/worktrees`：SP1 §3 實測空目錄會在 daemon 啟動後消失，下次啟動即靜默退成 Observe）；已存在者只檢查、不修改（修正只走 `thala-ctl exec-root admin init-layout --repair`）。布局依 m3 §6.9.4 設定 `/git/<repo>/.git` 的擁有者與權限（`config`、`refs/`、`packed-refs`、`worktrees/`、`hooks/`、`info/`、`logs/` 屬 Core UID 且對 job 唯讀）；**另外**檢查共用 `objects/` 整棵為 core 擁有、對群組與他人不可寫（目錄 0755、檔案 0444；D-2）；缺少的 `objects/pack`、`objects/info` 與匯入用的 `/git/.thala-import/`（0700）以 Core UID 建立（§8.5）。全新 repo（`thala-ctl seed-repo` 剛 clone）也走同一函式。
- 每一項檢查有具名原因（例：「`.git/worktrees` 不存在」「`refs/` 對群組可寫」「`objects/3f` 對他人可寫」）；任一失敗 → **拒絕啟動**，`UidSeparationUnavailable` 的 detail 列出全部失敗項（m3 §6.9.2 的「只寫 `UidSeparationUnavailable`」在容器模式改為具體清單）。
- 容器模式不允許 `SameUidOptIn`：`trust_mode`（`crates/thala-daemon/src/bin/thala-daemon.rs:864`）在 `deployment = container` 時只有兩個結果——`UidSeparated` 或拒絕啟動。因此容器產出的 evidence 一律 `isolation = uid_separated`，`ship_required` gate 的要求自然成立（B4）。

### 8.3 HOME、config、input 隔離（B1；A6、A7）
- **環境白名單**（取代 Linux 的 `inherited_env` 全量繼承，`crates/thala-daemon/src/launch.rs:1389`）：`PATH`（image 固定值）、`LANG`、`LC_ALL`、`TZ`、`TERM=dumb`、`HOME`、`USER`、`LOGNAME`、`TMPDIR`、`XDG_CONFIG_HOME`／`XDG_CACHE_HOME`／`XDG_DATA_HOME`／`XDG_STATE_HOME`（皆在 job HOME 下）、`CARGO_HOME`（job 私有）、`RUSTUP_HOME`（`/opt/rust`，唯讀）、`GIT_CONFIG_NOSYSTEM=1`、`GIT_CONFIG_GLOBAL=<job HOME>/.gitconfig`、`GIT_OBJECT_DIRECTORY=/claim/attempt-objects/<job>@<attempt>`、`GIT_ALTERNATE_OBJECT_DIRECTORIES=/git/<repo>/.git/objects`（容器模式；D-2）、`THALA_JOB`、`THALA_SKILLS_DIR`、`PYTHONDONTWRITEBYTECODE`，以及出貨表新欄位 `env_passthrough` 宣告的非 secret 變數（值取自 daemon 設定）。`THALA_*` 的 production 路徑（`THALA_CONFIG`、state、socket）一律不傳。Windows 與 Local 部署維持 M3 行為。
- **config**：job HOME 每 attempt 全新；`.gitconfig` 由範本生成（`user.name`／`user.email` 取 `job_git_identity`；容器模式另加 `safe.directory=/git/<repo>`，讓非 core UID 直接讀共用 repo 時不被 `dubious ownership` 擋——只影響擁有者檢查、不給寫權，SP3 §1.3）；harness 設定檔只由出貨表的範本生成（M4 範本為空或最小必要，例如停用自動更新的設定），**不供應** host 的 `.claude.json`、`config.toml`（sweep-env §2：前者 141 KB、後者 46 KB，含專案狀態）。缺少這些檔時：SP1 §4.5 實測無憑證下的免費命令可無互動執行（CLI 會自行建立 `.claude.json` 等檔）；有憑證時的免費命令列 SP3 (4)，送 prompt 的 job 啟動列 WP14。
- **input**：每 job 獨立 worktree（M3）、seed input 與 skill mount 唯讀（M3）、TMPDIR＝`/claim/tmp/<job>@<attempt>`（租約 UID 0700；租約釋放前由 daemon 刪除，§8.1 條件 (4)）。
- **toolchain**（A7）：`/opt/rust` 0755 root；job 以私有 `CARGO_HOME` 建置，registry 快取另設唯讀共用來源（image 內預熱）；不再需要 CI 的 `chmod o+x "$HOME"` 權宜作法。
- **job HOME 路徑**（A6）：§3.3。

### 8.4 credential 最小化（B2；O-10 修正為 D-3）
- **來源**：host 同步腳本維護的**穩定父目錄** `$THALA_HOST_ROOT/creds`（一次建立、永不替換），以目錄唯讀 bind 到 `/run/thala-cred-src`（父目錄 0700 root）。不掛單檔：SP3 §3 實測單檔 bind 會釘住當下 inode，host 端以 rename 更新或刪除檔案時容器看不到，刪除後容器甚至仍讀得到舊憑證（sweep-env §5 選項 A 的缺點），X5 會永遠不成立；目錄 bind 看得到目錄內檔案的 `mv -f` 替換、刪除與新增，但看不到**被掛載目錄本身**被替換，所以 `sync-creds` 只在目錄內以同目錄暫存檔 `mv -f` 更新、以 `unlink` 撤銷（§3.5）。daemon 每次輪詢都重新 open 檔案，不長期持有 fd（已開的 fd 讀的是舊 inode）。
- **快取**：daemon 啟動時與每次輪詢偵測到變更時，把來源複製到 `/run/thala/cred`（tmpfs，root 0700）；來源刪除 → 快取刪除。容器重啟後快取為空、重新複製（不屬於 claim state，L2164 不涵蓋）。
- **授予**（兩階段，比照 §17F.2 的意圖先行）：launch 前在交易內寫 `credential_grants(state='intended', files=[出貨表 credential_files])` → 複製到 job HOME（租約 UID、0600、`create_new`，沿用 `crates/thala-daemon/src/skills.rs:282` 的路徑限制與 `:1538` 的權限設定）→ 標 `materialized`。只授予**被選中的那個 harness** 的檔案（provider-specific）；candidate-test 池永遠不授予（L1948；gate 若宣告需要 forge 憑證，M4 一律拒收該 gate，`s17d_1_candidate_test_receives_no_credentials`）。
- **撤銷**：harvest 交易提交後立即刪除授予檔並標 `revoked`；刪除失敗 → doctor `CredentialRevokeFailed`、下一輪重試。daemon 重啟時，`intended`／`materialized` 且 job 已收取或已不存在者一律刪檔撤銷（中途崩潰的殘留）。
- **不回寫**（多 UID 部署。同 UID 受管部署依 D-22 的修正存回 Codex 登入）：job 內 CLI 刷新 token 後寫回 job HOME 的新值**不**帶回快取或 host（防快取污染；威脅模型 B）。代價：若 provider 使用輪換式 refresh token，任何一方刷新都可能讓另一方失效——偵測方式為 discovery 的 login 命令或真實 job 的 auth 失敗，結果是 `credential_ok=false`＋doctor，修復方式是 owner 在 host 重新登入並 `thala-ctl sync-creds`（O-10，需 owner 確認容器與 host 共用帳號）；attempt 內刷新另由 D-22 偵測。
- **刷新偵測**（D-22；C 稿）：materialize 時計算每個授予檔的 sha256，存 `/run/thala/grants/<grant>.digest`（root 0700 tmpfs，不進 SQLite）；撤銷前重算，不同即 `credential_grants.refreshed_in_attempt = true`＋doctor `CredentialRefreshedInAttempt`（只偵測，仍不回寫）。容器重啟後 digest 檔隨 tmpfs 消失，殘留授予照常撤銷、`refreshed_in_attempt` 記為 None。
- **secret 不入狀態**：`credential_grants` 只存相對路徑；fixture 掃描 bytes（§2.4）。
- **claude keychain**（B9）：容器內不適用；只用檔案憑證。

### 8.5 共用 Git object 的結構保護（D-2 改寫：Core 唯一寫者＋逐 attempt object 目錄＋嚴格匯入；B5 的結構部分）
- **合成稿 v0.2 的 sticky 方案廢止**（對抗審查 coverage-1、failure-1）：sticky bit 只擋「非擁有者」刪改；租約 UID 會被後續 attempt 重用（§3.4 池），同 UID 的下一個租約能 unlink、rename、改寫前一 attempt 留下的 loose object——包括已被 candidate、ship ref 或 review 引用者。另外 git 寫物件時若同名檔已存在只更新時間、不驗內容（外部事實，repo 內未查證），job 可以預先寫入「名稱是某個預期物件、內容卻是別的」的檔案，之後 Core 或他 job 產生同一物件時沿用毀損檔，§10.1 第 2 步只比對 `tree(C)` 的 id 也看不出來。兩者都讓受測內容與審查內容不同。
- **共用 store 只有 Core 能寫**：容器模式下 `/git/<repo>/.git/objects/` 整棵 core:core，目錄 0755、檔案 0444（Core umask 022；共用 repo 不設 `core.sharedRepository`）；job、candidate-test、discovery、forge、release-probe 一律唯讀。Local 部署維持 m3 §6.9.4 L2618（`objects/` 對 job 群組可寫）。
  - **git 鎖檔例外（2026-12-03 補充）**：git 指令進行中會在 `objects/` 底下留下短暫的鎖檔（例如自動維護的 `objects/maintenance.lock`），權限帶擁有者寫入位元（0644，設了 `core.sharedRepository=0640` 時是 0640）；daemon 可能在 Core 仍在執行 git 時重新啟動。啟動時的檢查略過「檔名以 `.lock` 結尾、Core 擁有、權限不超出 0644 的一般檔案」，不改動它；目錄、symlink、不是 Core 擁有、群組或其他人可寫、或其他名稱的可寫檔案仍然拒絕。這類鎖檔只有 Core 能寫，不影響「只有 Core 能寫」的保證。例外只涵蓋進行中的鎖檔；git 把鎖檔 rename 成正式檔之後留下的寫入位元（`info/packs`、`pack/multi-pack-index`）不在此列，仍由 gc-readback 在 gc 後還原權限，Thala 以外觸發的 repack（例如 git 的自動 gc）不會還原，列為待處理事項（`docs/m5-exit-report.md` 第 5 節）。測試：`m5_layout_shared_objects_skip_core_owned_git_lock_files`、`m5_layout_shared_objects_lock_skip_is_narrow`。
- **attempt object 目錄**：launch 準備時 daemon 建立 `/claim/attempt-objects/<job>@<attempt>`（租約 UID:core 2750；core 群組只為讓 Core 收取時可讀，租約 UID 不在 core 群組）；job 環境帶 `GIT_OBJECT_DIRECTORY` 指向它、`GIT_ALTERNATE_OBJECT_DIRECTORIES` 指向共用 store（§8.3）。job 的 `git add`／`git commit` 只寫自己的目錄與 `worktrees/<id>/`；繞過這兩個變數的 git 呼叫寫共用 store 會 EACCES（fail-closed，只影響該 job 自己）。job 若把自己的目錄改成 Core 不可讀，收取匯入失敗、candidate 不被接受（同樣只影響自己）。
- **收取匯入的位置**（astra r1 #1）：匯入必須早於收取對該 attempt 的**第一個需要新物件的共用 repo 查詢**。現行 `builder_candidate_at_harvest`（`crates/thala-daemon/src/harvest.rs:355`）在 `:449` 以 `head_commit`（`rev-parse --verify --quiet HEAD^{commit}`，`crates/thala-git/src/worktree.rs:126`）、`:464`～`:465` 以 `commit_is_ancestor`（`merge-base --is-ancestor`，`crates/thala-git/src/refs.rs:185`）、`:473` 以 `candidate_identity_of`、`:480` 以 `touched_paths` 查共用 repo，最後才在 `:482` 呼叫 `ensure_builder_branch_ref`（v0.3 寫的 `:561` 是它的定義）；thala-git 每個呼叫都移除繼承的 `GIT_OBJECT_DIRECTORY`／`GIT_ALTERNATE_OBJECT_DIRECTORIES`（`crates/thala-git/src/git_env.rs:14`～`:15`、`:70`），所以新 commit 只在 attempt 目錄時這些查詢全部失敗。容器模式下 WP0b 預留的掛點 `objects_import::import_attempt()` 放在 `:403` 的 `head == launch_commit` 判斷之後、`:449` 之前；匯入成功後 `:449`～`:482` 的既有驗證**原樣**在共用 repo 上執行（驗的是已匯入、已 fsck 的物件），不改其邏輯；匯入失敗走既有的 `Failed(BranchMutation)`＋`record_unretained_builder_output` 路徑，另記 doctor `ObjectImportRejected`（列出原因與物件 id，不含內容）。§13.6 第 27 列。
- **wrapper 的量測**（astra r1 #1）：wrapper 在 job 結束時量測 `head_commit` 與 `head_descends_from_launch`（`crates/thala-daemon/src/wrapper.rs:1381` 的 `measure_workspace_check`，`:1404`～`:1411`），這發生在匯入之前。容器模式下 builder 分支的這兩個 git 呼叫改用 object context：`GIT_OBJECT_DIRECTORY`／`GIT_ALTERNATE_OBJECT_DIRECTORIES` 取自 daemon 寫入 `LaunchRecord.env` 的值（`launch.json` 為 root:core 0750，job 不可改；不讀 job 環境或 worktree 內任何設定），經 thala-git 的 extra env 機制傳入（`isolated_git_command` 先移除繼承變數、再套 extra env，`git_env.rs:70`～`:73`）；量測前先跑下述 lstat 驗證，每個 git 呼叫有逾時（`object_import_timeout_secs`）。驗證失敗或逾時 → `head_commit = None`，harvest 依 `:398` 走 `Failed(BranchMutation)`（只影響該 job 自己）。wrapper 的量測只作一致性比對，接受與否以 Core 匯入後在 `:449`、`:464`～`:465` 的重算為準。
- **匯入前置與步驟**（Core UID；SP3 §1.4、§1.7）：(i) 前置：該租約的 `processes_cleared_seq` 已寫（UID 已無存活行程，§8.1 第 3 層），驗證後不會被替換；(ii) **lstat 驗證**：對 attempt 目錄做不跟隨 symlink 的走訪——任何 symlink、FIFO、socket、裝置檔；`info/` 下名稱含 `alternates` 的檔（SP3 c5 已演示它會讓 Core 的 git 讀到另一 attempt 的物件並匯入共用 store）；頂層除兩位 hex 目錄、`pack`、`info` 以外的名稱；fan-out 下檔名非 38 位 hex；`pack/` 下非 `pack-<hex>.pack`／`.idx`／`.rev` 的名稱——任一出現即整個匯入拒絕；(iii) 以 attempt 目錄為 object 目錄、共用 store 為 alternates 執行 `git pack-objects --revs --stdout`（輸入 HEAD，`--not` launch commit、目前 target 與該 claim 已接受的 candidate ref），管線交給 `git index-pack --strict --stdin`，兩段命令都有逾時（SP3 c6：FIFO 會讓 `pack-objects` 永久阻塞）；(iv) `index-pack` 在 **Core 私有 quarantine** `/git/.thala-import/<job>@<attempt>/`（core 0700，與共用 store 同一檔案系統）以 `GIT_OBJECT_DIRECTORY=<quarantine>`、`GIT_ALTERNATE_OBJECT_DIRECTORIES=<共用 objects>` 執行，成功後依序把 `.pack`、`.rev`、最後 `.idx` rename 進共用 `objects/pack`（git 以 `.idx` 辨識 pack，最後放 `.idx` 讓新 pack 原子出現）並 fsync；失敗只刪 quarantine，共用 store 不留 `tmp_pack_*`（SP3 §1.4 末）。`index-pack` 由內容重算每個物件的名稱並做 fsck 與連通性檢查：名稱與內容不符、懸空引用、格式錯誤一律使匯入失敗；預植同名物件時共用 store 保留原物件（SP3 c2、c2c 已實證）。job 可以自行 `repack` 產生 pack（SP3 c8a），pack 與 loose object 一樣經 `pack-objects`／`index-pack` 驗證與重算，沒有「job 不產生 pack」的前提；prompt 範本說明 `repack` 加 `-l`（否則會把 alternates 全部打包，屬體積問題）。
- 不論成敗，匯入結束後由 **daemon（root）** 刪除 attempt object 目錄（§8.1 條件 (5)；Core 對它只有 r-x、刪不掉，SP3 §1.5）。planner、reviewer、gate 等沒有要收取的 commit 的 job 不匯入，收取後直接刪除目錄。
- **detached HEAD**（SP3 §1.2）：容器模式下 job 一律在 detached HEAD 上工作（與 M3 對 builder worktree 的要求一致：`harvest.rs:462` 要求登記的 worktree `detached` 且無 branch）；job 在共用 repo 建分支或寫 `refs/` 會 EACCES（fail-closed，屬預期）；分支 ref 只由 Core 在匯入後於 `:482` 建立。
- **群組**（對抗審查 failure-7）：job 不需要任何共用群組。池 UID 的主群組是同號私有群組，降權沿用 `setgroups(0, NULL)`（`crates/thala-daemon/src/platform/unix.rs:70`）清空輔助群組，該行不改；candidate-test 能讀共用 store 是因為檔案 0444／目錄 0755，不是因為群組（F-ISO4、F-ISO14）。
- Thala 執行 git 時一律設定 `gc.auto=0` 與 `maintenance.auto=false`，停用自動 gc 與自動維護；共用 store 的 gc 經 M5 gc-readback 執行並還原權限。共用 store 的 pack 與 gc 只由 Core UID 執行（job 只能在自己的 attempt 目錄內 `repack`，其產物照常經匯入驗證）；job HOME 的 `.gitconfig` 維持 `gc.auto=0`（m3 §6.9.4 L2618）。
- **驗證**（SP3 §1 已實測 (a)～(d) 成立，§0.11；WP8 的第一批提交為 F-ISO19、F-ISO13、F-ISO16、F-ISO12、F-ISO4）：(a) 帶兩個變數在 worktree 內 `git commit` 成功、新物件只出現在 attempt 目錄；(b) 匯入後 candidate-test UID 以 `GIT_DIR` 或 `safe.directory` 可 `git cat-file -p <commit>`、不可寫共用 store；(c) 對毀損物件、預植同名物件、懸空引用、`info/alternates`、FIFO 的匯入失敗；(d) 單次匯入耗時：300 MB 單檔約 6 秒、小 commit 毫秒級（SP3 §1.7 第 8 點，記 §14.6；不設硬門檻）。日後任一項被推翻 → 停工回報編排者（§13.1 契約不足即停工），**不得**改回 job 可寫的共用 store、不得略過匯入驗證、不得退回同 UID。未驗（SP3 §5）：偽造 `.idx` 讓 pack 內物件名稱說謊（`index-pack` 由內容重算名稱，預期同 c2b）；驗證到匯入之間的競態實驗（已由 UID 歸零前置消除）。
- 不防：同一 attempt 內的改檔後復原等行為型規避（§2.3）。

### 8.6 candidate-test domain（B3；T-07 改寫；X3）
- **誰在此 domain 執行**：所有本機 gate job（`AgentModel::local_gate()`，runner `cargo-test`／`worktree-exec`；m3 §7.9），以及任何執行候選 Thala binary 的測試。不新增 `Persona`：以 `uid_pool_for(persona, local_gate = true)` 選 CandidateTest 池。
- **路徑**：`/claim/candidate-test/<job>@<attempt>/{home,tmp,state}`（租約 UID 0700）；候選若要啟動自己的 daemon／Core，其 state、SQLite、socket、workspace 只能在此 `state/` 下（L1903、L1946）。環境白名單（§8.3）不含任何 production `THALA_*`。整個 `/claim/candidate-test/<job>@<attempt>/` 在租約釋放前由 daemon 刪除（§8.1 條件 (4)；astra r1 #4），§11.3 不另保留。候選讀共用 repo 時帶 `GIT_DIR` 或依 `.gitconfig` 範本的 `safe.directory`（SP3 §1.3）。
- **看不到**：`/state`（Core UID 0700）→ production SQLite 與 monitor socket 皆不可讀不可連；`/releases` 只能讀不能寫，`current` 無法變更；`/run/thala/cred` 與 `/run/thala-cred-src` 不可讀（root 0700）；他 attempt 的 HOME 與 worktree 不可讀（不同 UID、0700）。
- **不需要 Docker**：候選在同容器內以 UID 隔離（L1948）。

### 8.7 build-id parity（K2、K3；T-06；X3）
- **gate 的 #1302**：沿用 m3 §7.4.2 的受信任 runner——expected＝`BuildId::of_candidate`（`crates/thala-domain/src/ids.rs:702`），actual＝runner 記錄的 `ExecutedArtifact` digest 與載入位置；不符 → test-target-mismatch、evidence 不接受（L1907、L1961）。M4 在 release image、candidate-test UID 下重跑整組 `c4_1302_live_*`（`c4_1302_container_parity_candidate_binary_executed`），並新增注入：讓 PATH 上的已安裝 `thala` 比候選先被找到（`c4_1302_container_build_id_mismatch_is_test_target_mismatch`）。
- **release 的 parity**（L1942）：release 身分＝binary sha256；核准時記 `approved_sha256`；切換前與 spawn 前各重算一次，不符拒絕（§9.4）。`source_tree` 只作一致性資訊，不作安全身分。
- 不另建 candidate-test image（Z17）。

### 8.8 fixture（isolation）

| fixture | 輸入 | 期望 | 反例 | 平台 | WP |
|---|---|---|---|---|---|
| F-ISO1 `s11_6_container_mode_refuses_same_uid_fallback_with_reason` | 容器模式：(a) `.git/worktrees` 不存在；(b) `refs/` 群組可寫 | (a) 目錄被建立（Core UID 擁有）、照常啟動，重啟兩次仍為 UID 分離；(b) 拒絕啟動，detail 指出 `refs/` 群組可寫 | (a) 靜默退成 Observe（SP1 §3）；(b) 退回 `SameUidOptIn` 照常派工 | Linux root、容器 | WP8 |
| F-ISO2 `s11_6_two_builder_attempts_get_distinct_uids_and_cannot_read_each_other` | 兩個 builder job 並行 | UID 不同；互讀 HOME、worktree、TMPDIR 皆 EACCES | 同 UID 互寫 | Linux root、容器 | WP8 |
| F-ISO3 `s11_6_job_env_is_whitelist_only` | `inherited_env` 含 `SECRET_X`、`THALA_CONFIG` | job 環境不含兩者；只含白名單＋`env_passthrough` | 全量繼承 | Linux | WP8 |
| F-ISO4 `s11_6_job_cannot_write_shared_objects_and_commits_land_in_attempt_dir` | builder A 在 detached HEAD 上 commit 一個新檔，另嘗試 `git checkout -b x`；之後 builder B（另一 UID）與 candidate-test 對共用 store 中 A 的物件嘗試 unlink／rename／覆寫，並以 `.gitconfig` 範本的環境 `git cat-file -p`（SP3 §1.2、§1.3） | A 的新物件只在 A 的 attempt 目錄、收取匯入後出現在共用 store（core 0444）；`checkout -b` 以 EACCES 失敗（預期）；B 與 candidate-test 的寫入一律 EACCES、讀取成功；B 自己 commit 成功；範本移除 `safe.directory` 時 candidate-test 的讀取得 `dubious ownership`（改回即紅） | 共用 store 可被 job 寫；candidate-test 讀不到 | Linux root、容器 | WP8 |
| F-ISO12 `s11_6_reused_uid_cannot_alter_prior_attempt_objects` | builder 池大小 1：attempt 1（UID a）commit 並收取；attempt 2 取得同一 UID a 後嘗試 unlink／rename／覆寫 attempt 1 匯入的物件、讀寫 attempt 1 的 attempt 目錄與 HOME（對抗審查 coverage-1；FM-19、FM-21、FM-30 的變異點） | 租約 1 釋放前 attempt 1 的 object 目錄與 HOME 已刪除；attempt 2 對共用 store 的寫入 EACCES；attempt 1 的物件內容與 candidate、ship ref 的引用不變 | 同 UID 改寫成功；租約在殘留存在時就被釋放 | Linux root、容器 | WP8 |
| F-ISO13 `s11_6_harvest_import_rejects_corrupted_or_preplanted_object` | job 在自己的 attempt 目錄 (a) 寫入名稱為某 blob 的 hash、內容不同的 loose object 並在 commit 中引用；(b) commit 引用一個不存在的物件；(c) 名稱為共用 store 已有物件的毀損檔；(d) job 自行 `repack -a -d -l` 產生合法 pack（對抗審查 failure-1；SP3 §1.4 c2、c2b、c3、c8a） | (a)(b) 匯入失敗、不建立分支 ref、candidate 不接受、doctor `ObjectImportRejected`；(c) 共用 store 的原物件不變、匯入不採用毀損檔；(d) 匯入成功；四案共用 `objects/pack` 都不出現 `tmp_pack_*`、`git count-objects -v` 無 garbage（私有 quarantine，SP3 §1.4 末）；四案 attempt 目錄最後都被 daemon 刪除 | 毀損物件進入共用 store；以名稱判斷「已存在」而略過內容驗證；失敗的匯入在共用 store 留垃圾 | Linux root、容器 | WP8 |
| F-ISO14 `s11_6_lease_process_groups_exclude_core_and_shared_groups` | 四個池各一個 job 讀 `/proc/self/status`（對抗審查 failure-7） | Gid 欄為租約 UID 的同號群組、Groups 欄為空；candidate-test 不含 core 群組；仍能讀共用 store | 輔助群組含 core 或其他共用群組 | Linux root、容器 | WP8 |
| F-ISO15 `s11_6_uid_release_requires_no_residual_files_in_shared_writable_dirs` | job 在 `/tmp`、`/dev/shm` 留下自己擁有的檔案與 AF_UNIX socket、建立 POSIX mq（`/dev/mqueue`）與 SysV shm（`ipcmk -M`，0644）後結束並被收取；池大小 1 再派下一個同池 job（對抗審查 coverage-1；SP3 §1.5） | 租約釋放前 daemon 刪除這些檔案與 mq，並以降權成該 UID 的子程序 `ipcrm` 掉 SysV 物件（`ipcs` 中該 UID 為 0）；下一個 job 看不到、也讀不到前一 attempt 的 shm 內容；掃描超過上限時租約保持、`UidLeaseHeld` | 殘留檔或 SysV shm 被同 UID 的下一個 attempt 讀到；root 直接 `ipcrm` 失敗後仍釋放租約 | Linux root、容器 | WP8 |
| F-ISO16 `s11_6_import_rejects_attempt_dir_alternates_symlink_and_unexpected_names` | 兩個並行 attempt（不同 UID）：受害者 attempt V 有未匯入的 secret blob；攻擊者 attempt E 在自己的 attempt 目錄放 `info/alternates` 指向 V 的目錄，並 commit 一個 tree 引用 V 的 tree；另三案分別把一個 loose object 換成指向 Core 專屬檔的 symlink、把 fan-out 目錄換成指向他處的 symlink、在頂層放非預期名稱（SP3 §1.4 c4、c5） | 四案匯入皆在 lstat 驗證被拒、doctor `ObjectImportRejected`；共用 store 的物件集合前後相同（以 `cat-file --batch-all-objects` 的 digest 比較）；V 的 secret 不出現在共用 store、candidate-test 讀不到；wrapper 量測同樣拒絕（`head_commit=None`） | 拿掉驗證 → 受害者物件經 E 的匯入進入共用 store（SP3 已演示） | Linux root、容器 | WP8 |
| F-ISO17 `s11_6_import_fifo_bounded_by_timeout_and_rejected` | attempt 目錄中新 blob 的位置放 FIFO；`object_import_timeout_secs` 設 5；另案以測試替身略過 lstat 驗證，只驗逾時層（SP3 §1.4 c6） | 正常路徑在 lstat 驗證即拒絕；略過驗證的另案中 `pack-objects` 在 5 秒內被終止、匯入失敗、沒有殘留 git 行程、Core 的 tick 不被卡住；wrapper 量測同樣在逾時內返回 | Core 或 wrapper 永久阻塞 | Linux root、容器 | WP8 |
| F-ISO18 `x2_wrapper_dead_without_terminal_setsid_straggler_reaped_before_collect` | builder 池大小 1：job 以 setsid 留下一個持續執行的子程序後，wrapper 在寫 terminal 前被 SIGKILL；`straggler_grace_secs` 設 2；同 stage 有待派的下一 attempt（astra r1 #3） | 退出列寫入（`ExitedWithoutTerminal`，不等 UID 歸零）→ 寬限後 daemon 以 UID SIGKILL 至歸零 → `processes_cleared_seq` 寫入 → Core 收取（依 retry 規則）→ 清理 → 租約釋放 → 下一 attempt 才 launch 並取得同一 UID；過程中沒有任何時刻「逃逸程序存活且已收取」；另案 wrapper 寫完 terminal 才被殺，覆蓋 Core 端 `confirmed_exit` 的 `Harvestable` 分支 | 卡在 `KeepForDoctor`、池耗盡；逃逸程序存活時已收取或已派出新 attempt | Linux root、容器 | WP8 |
| F-ISO19 `s11_6_builder_commit_accepted_through_wrapper_and_harvest_in_container_mode` | 容器模式、fake harness 的 builder job 在 worktree 內 commit 兩個新檔後正常結束，走完整的 launch → wrapper 量測 → terminal → rediscover → Core 收取路徑（**不得**直接呼叫匯入函式）；另案 (b) attempt 目錄含毀損物件、(c) 預植與共用 store 同名的假物件（astra r1 #1） | terminal 的 `head_commit`＝新 commit、`head_descends_from_launch=true`；Core 在 `harvest.rs:450` 之前完成匯入，`:449`～`:482` 的既有驗證通過、分支 ref 建立、candidate 被接受；(b) `Failed(BranchMutation)`＋doctor `ObjectImportRejected`；(c) 被接受，但共用 store 中該物件保持原內容 | 匯入掛點移回 `:449` 之後 → 正常 commit 被判 `BranchMutation`；wrapper 不帶 object context → `head_commit=None` | Linux root、容器 | WP8 |
| F-ISO20 `s11_6_reused_uid_cannot_access_prior_tmpdir_or_candidate_state` | builder 與 candidate-test 池大小皆 1：attempt 1 在 TMPDIR `/claim/tmp/<job>@<attempt>` 與 `/claim/candidate-test/<job>@<attempt>/{home,tmp,state}` 留下 canary 檔（含測試用 SQLite 與 socket）後被收取；attempt 2 取得同一 UID（astra r1 #4） | 租約 1 釋放前上述目錄已被 daemon 刪除；attempt 2 對這些路徑的讀、寫、改名、刪除皆 ENOENT；測試以 `find /claim -xdev -uid <uid>` 確認釋放時 `/claim` 下沒有該 UID 擁有的項目 | 舊 TMPDIR 或 candidate state 留到 retention，被同 UID 的下一 attempt 讀寫 | Linux root、容器 | WP8 |
| F-ISO5 `s11_6_uid_lease_not_reused_while_process_with_uid_alive` | 租約 UID 的逃逸程序存活 | 該 UID 不被新 attempt 取得 | 重用 UID | Linux root | WP8 |
| F-ISO6 `s11_6_uid_pool_exhausted_waits_and_reports` | builder 池大小 1、兩個 builder Ready | 第二個不 launch、doctor `UidPoolExhausted`；第一個收取並釋放後 launch | launch 失敗被當 job 失敗 | Linux root | WP8 |
| F-ISO7 `s11_6_pool_uid_can_execute_toolchain_without_home_chmod` | 租約 UID 執行 `cargo --version` | 成功；不需 `chmod o+x "$HOME"` | 權限錯誤 | 容器 | WP4a-1 |
| F-ISO8 `s11_6_host_config_files_never_supplied` | 來源目錄另放 `.claude.json`、`config.toml` | job HOME 不出現兩者 | 整檔供應 | Linux | WP8 |
| F-ISO9 `s11_6_uid_lease_reconciled_after_daemon_crash` | 租約寫入後、spawn 前 kill daemon | 重啟後租約依條件釋放或 adopt，不洩漏 | 永久佔用 UID | Linux root | WP8 |
| F-ISO10 `s11_6_straggler_killed_by_uid_then_lease_released` | 逃逸程序在寬限後仍在 | daemon 以 UID SIGKILL、再掃描、釋放；doctor 有紀錄 | 只殺 process group 而漏掉逃逸者 | Linux root | WP8 |
| F-ISO11 `s11_6_uid_reap_converges_with_respawner_and_bounded_rounds` | 租約 UID 下有每 10 ms 以 setsid 再生的 respawner 與 60 個逃逸程序；另案讓 `waitpid` 回 `(0,0)`；另案以 fake 程序表回報一個 SIGKILL 後仍存在的 pid（模擬 D-state） | 10 輪內殘留 0、租約釋放；`(0,0)` 時跳出不空轉；殺不掉者 → 租約保持、`UidLeaseHeld` | 掃一次就釋放；空轉；殘留仍釋放租約 | Linux root、容器 | WP8 |
| F-CRED1 `s17c_5_credential_granted_only_for_selected_harness` | 選 claude 的 job | job HOME 只有 claude 的授予檔 | 也有 codex 檔 | Linux | WP8 |
| F-CRED2 `s17c_5_credential_revoked_at_harvest_and_reconciled_after_crash` | 收取後；另案在 materialize 與標記之間 kill daemon | 授予檔刪除、`revoked`；重啟後殘留被刪 | 收取後仍可讀 | Linux | WP8 |
| F-CRED3 `s17c_5_refreshed_token_not_written_back` | fake harness 在 job 中改寫授予檔 | 快取與來源不變；下一 job 得到原值 | 回寫污染 | Linux | WP8 |
| F-CRED4 `s17c_5_credential_bytes_absent_from_state_and_envelope` | 跑完 codex、claude、pi 各一 job；掃描 SQLite、runtime、log | 找不到任何來源檔 bytes | 出現 | Linux | WP8 |
| F-CRED5 `s17c_5_no_container_uid_matches_cred_source_owner` | 來源檔擁有者 UID 與某容器 UID 相同 | 啟動拒絕 | 0600 檔被該 UID 讀到 | 容器 | WP4a-1 |
| F-CRED6 `s17c_5_cred_cache_rebuilt_after_container_restart` | 容器重啟 | `/run/thala/cred` 依來源重建 | 沿用舊快取（tmpfs 不可能，用以防日後改成 volume） | 容器 | WP4a-1 |
| F-CRED7 `x5_real_credential_removal_container` | 容器實機：`thala-ctl sync-creds` 後以 `--remove claude` 移除 | 30 秒內 snapshot 反映 | — | 容器實機 | WP14 |
| F-CRED8 `s17c_5_credential_refreshed_in_attempt_detected_not_written_back` | fake harness 在 job 中改寫授予檔（模擬 token 刷新） | 撤銷時 `refreshed_in_attempt=true`、doctor `CredentialRefreshedInAttempt`；快取與來源不變 | 未偵測；改寫值回寫 | Linux | WP8 |
| F-CT1 `s17d_1_candidate_test_cannot_read_state_db` | candidate-test 租約 UID 嘗試開 `/state/state.db`（含唯讀） | EACCES | 可讀 | Linux root、容器 | WP8 |
| F-CT2 `s17d_1_candidate_test_cannot_connect_monitor_socket` | 同上，連 `/state/monitor.sock` | EACCES | 可連並查詢 | Linux root、容器 | WP8 |
| F-CT3 `s17d_1_candidate_test_cannot_modify_releases_current` | 嘗試改 `/releases/current`、寫 `build-*` | 失敗 | 成功 | 容器 | WP8 |
| F-CT4 `s17d_1_candidate_test_receives_no_credentials` | gate job；另案 gate 宣告需要 forge 憑證 | HOME 無任何憑證；宣告者被拒收 | 繼承憑證 | Linux root | WP8 |
| F-CT5 `s17d_1_candidate_daemon_uses_isolated_state_and_socket` | gate 中啟動候選 thala daemon | 其 state／socket 在 candidate-test `state/` 下；production 列數不變 | 寫到 production | 容器 | WP8 |
| F-CT6 `c4_1302_container_parity_candidate_binary_executed` | release image、candidate-test UID 跑 `c4_1302_live_*` | 全綠；actual＝候選產物 digest | 測到已安裝 binary | 容器 | WP14 |
| F-CT7 `c4_1302_container_build_id_mismatch_is_test_target_mismatch` | PATH 上放已安裝 thala 先於候選 | test-target-mismatch、evidence 不接受 | 接受 | 容器 | WP8 |

---
## 9. Core hot release、C8-D、store schema 0005 與 migration（S6、X1 的 C8-D）

### 9.1 故障模式

| 故障 | 恢復要求 | 設計 |
|---|---|---|
| 安裝中途崩潰，release 目錄半套 | 不得被當成可用 release | 先寫 `.staging-*`，fsync 後 rename；啟動時清除舊 staging |
| 核准後檔案被換 | 切換前重算 digest（L1942） | 目錄 0555 root；切換前與 spawn 前各重算 |
| 新 release 與 DB schema、daemon 協定、envelope、terminal、stage 契約不相容 | 拒絕熱切、要求 drain（L1801、L1818、L1820） | `release_compat` |
| 需要 migration | 只能 drain 後執行；先備份（L1818、L1822） | VACUUM INTO；drain gate＋0 active 才允許 |
| migration 中途失敗 | DB 無半套 schema（L1822） | 單一交易（沿用 `crates/thala-store/src/migrate.rs:26`）；失敗即 rollback |
| 新 Core 起不來或不健康 | daemon 切回前一 release、還原備份（L1822） | promotion 狀態機＋健康期限 |
| 回退時前一 release 讀不了已 migrate 的 DB | 只能還原備份，不得讓舊 binary 跑新 schema（L1824） | `release_compat` 對前一 release 再判一次；store 拒絕較新 schema（F4） |
| promotion 進行中 daemon 崩潰 | 重啟後續做或回退 | 狀態持久化在 `release_promotions`，`promotion_next` 純函式重放 |
| 任一行程開 DB 就 migrate（G-03） | 舊 binary 不可升級 schema | daemon、CLI、monitor 一律不 migrate（§9.7） |
| image 升級後 `/releases/current` 仍指向舊 hot release（Z29） | 新 daemon 與 Core 相容 | image 內建 release 規則（§9.6） |
| 備份時磁碟不足 | 不得在無備份下 migrate | 備份失敗即 Refused |
| 新 Core 寫出舊 daemon 的 monitor 解不開的 view（FM-24） | monitor 持續可用 | manifest `monitor_wire` 不同即 `RequiresImageUpgrade`（D-16） |
| install 後、promote 前 release 檔被換（FM-07） | 以核准值為準 | promote 時與 spawn 前各重算（F-REL17） |
| 新 Core 啟動即反覆退出 | 不卡在 `CoreRestartsExhausted` | 健康期內退出 3 次即回退（F-REL18） |
| migration 已提交、新 Core 才不健康 | 還原備份後 DB 回到舊 schema 且可用（L1822） | Core UID 執行 `--restore-from`；F-REL23 是唯一能偵測「還原步驟被拿掉」的 fixture（對抗審查 coverage-4） |
| 還原出的 `state.db` 擁有者不是 Core | 回退不得把系統卡死 | 還原由 Core UID 執行（D-26；對抗審查 failure-5） |
| 健康期內新 Core 已做了外部效果（target CAS、forge 請求、ref 回收），之後回退還原備份 | DB 與外部狀態一致、target 不重複前進 | `ReleaseSwitch` 期間暫停一切外部效果（D-27；F-REL25） |
| 未核准 binary 的 manifest 探測逃逸或讀到他 job | 未核准 binary 不得觸及 production 與他 job（L1946） | release-probe UID、rlimit、逾時、前後 UID 掃描（F-REL24；對抗審查 failure-2） |
| install 來源路徑中間層是 symlink 或來源是硬連結 | root 不得把 job 指定的任意檔複製到全域可讀的 `/releases` | `openat2` 拒絕 symlink 與跨檔案系統、要求 `nlink == 1`（F-REL26；對抗審查 failure-12） |
| test-support 的 Core 被 promote 進 release 容器 | 出貨物不含 test-support | release flavor 的 daemon 拒收（F-REL27；對抗審查 coverage-2） |
| 還原備份的 rename 前後崩潰 | 只完成一次回退、不重試失敗的 promotion（L1822） | 還原在 rename 前改寫 restore-tmp 內的 promotion 為終結狀態（D-26；F-REL29；astra r1 #8） |
| `ReleaseSwitch` 期間已確認的 cancel、budget 等寫入被回退吃掉 | 已確認操作不遺失 | 全部業務寫入在同一交易檢查 gate（D-27；F-REL31；astra r1 #9） |
| migration 需求被契約不相容蓋掉；`--allow-migration` 的 guard 與切換順序不一致 | 需要 migration 時一定先備份，合法 migration 不被拒（L1818） | D-32、D-33（F-REL32、F-REL28；astra r1 #10、#7） |
| 回到舊 image，或還原後 `current` 不被本 daemon 接受 | daemon 與 Core 相容（L1824） | `image_adoptions`＋啟動時對 `current` 重判相容（D-31；F-REL33；astra r1 #11） |
| 還原時有連線已開現役 DB、尚未取得任何 SQLite 鎖（或還原程序在 rename 後死亡） | 舊 inode 上的連線不得服務查詢或動到新 DB 的 sidecar（L1822；SQLite howtocorrupt §2.5） | 跨開檔入口的維護鎖：入口先取共享鎖、還原取排他鎖到 rename 與目錄 fsync 完成（D-26；F-REL34、F-REL35；astra r3 #1） |
| image 回退時現役 promotion 是 `healthy` 或 `switched`，不是 `rolling_back` | 手動還原可完成，快照內的 promotion 不被重放（L1824、L1822） | 手動入口不檢查現役 promotion 狀態、在還原複本內終結快照並寫紀錄列；`rolling_back` guard 只屬自動回退（D-26；F-CTL3、F-REL33、F-REL29 (f)；astra r3 #2） |

### 9.2 release 目錄與 manifest（L1807–1816；T-04）
- 佈局：`/releases/build-<id>/{thala-core, manifest.json}`；`<id>`＝binary sha256 前 16 hex（`ReleaseId`），內容決定名稱，同一 binary 重複安裝為 no-op。rename 進位前把 `build-<id>` 目錄設為 0555、`thala-core` 設為 **0555**（Core UID 要執行它；v0.3 寫成檔案一律 0444 會讓 execve 得 EACCES，astra r1 #12）、`manifest.json` 設為 0444，三者皆 root 擁有；`.staging-<隨機>` 目錄為 root 0711（release-probe UID 只能進入、不能列目錄），其中的 `thala-core` 在探測前就是 root 0555；`current` 為相對 symlink（指向 `build-<id>`）。
- manifest（`ReleaseManifestRecord`，§4.6）由 binary 自報：`thala-core --release-manifest` 輸出編譯期常數（schema version＝`MIGRATIONS` 最大值、`DAEMON_PROTOCOL`、`MONITOR_WIRE`（M4＝2，D-16）、`ENVELOPE_FORMAT`（M3＝1，`crates/thala-daemon/src/wrapper.rs:415`）、`TERMINAL_CONTRACT`、`STAGE_CONTRACT`、建置時注入的 source tree、`BUILD_FLAVOR`），daemon 以 **release-probe UID**（§3.4 的 23012；不屬任何租約池、不綁任何 job，所以 `uid_leases` 不需要無 job 的列）、空環境、`--release-manifest` 單一參數執行此命令（未核准的 binary 不以 root 執行，D-20；對抗審查 failure-2）。探測規則：一次只跑一個；`RLIMIT_CPU` 5 秒、`RLIMIT_AS` 1 GiB、`RLIMIT_NPROC` 32、`RLIMIT_FSIZE` 1 MiB、牆鐘逾時 10 秒；HOME＝`/claim/release-probe/<request>`（0700，探測後刪除）；探測前該 UID 必須沒有任何程序、探測後以 §8.1 的回收迴圈 SIGKILL 該 UID 全部程序並確認歸零；daemon 啟動時該 UID 若有程序，一律視為前次崩潰的殘留而回收。探測輸出只接受 4 KiB 以內、可被 `ReleaseManifestRecord` 嚴格解析的 JSON；任何違反 → 請求 `refused`（`ReleaseError::Probe`）。daemon 再補上自己算的 sha256 後寫檔。
- 新常數 `DAEMON_PROTOCOL`（G-18：daemon 與 Core 之間目前無協定版本，未查到）：M4 定為 1，Core 以 `--daemon-protocol` 參數接收、不符即拒絕啟動。monitor 協定由 `MonitorProtocolVersion(1)` 升為 2（`crates/thala-daemon/src/monitor/server.rs:19` 的 `SUPPORTED_PROTOCOL`；O-25）：`DerivedViewRecord`、`ClaimStatusView`、`RuntimeStatusView` 皆為 `deny_unknown_fields`（`crates/thala-domain/src/projection.rs:272`、`:365`、`:416`），additive 欄位仍會讓 v1 client 解碼失敗；同 image 的 CLI 一併升版，v1 請求回既有的 `MonitorError::ProtocolMismatch`（`server.rs:241`～`:245`）。`MONITOR_WIRE`＝manifest 與 `daemon-ready.json` 宣告的同一數值。
- 簽章（L2848）：M4 不做；身分＝sha256＋操作者核准紀錄（§14.2 T-21）。

### 9.3 相容判定（`release_compat`；D-5；Z28）
判定分兩階段（D-32；astra r1 #10：v0.3 的「依序判定、第一個成立者為結果」會讓第 5、6 步搶先回 `migration: None`，丟掉第 7 步的 migration 需求，之後不備份、也不傳 `--allow-migration`）。

**第一階段：排除**（依序判定，第一個成立者即為結果，與 v0.3 相同）
1. `source_tree` 為 None → `Refused([SourceTreeUnknown])`。
1a. daemon 為 release flavor 而 manifest 的 `build_flavor` 為 `test_support` → `Refused([TestSupportBuild])`（D-28；test-support 的 daemon 兩者皆接受，fixture release 靠此成立）。
2. `daemon_protocol` ≠ daemon 的 → `RequiresImageUpgrade`。
2a. `monitor_wire` ≠ daemon 的 → `RequiresImageUpgrade([MonitorWire])`（D-16：derived view 由新 Core 寫、由舊 daemon 的 monitor 讀；A 稿 §5.4 第 4 點）。
3. release 的 `schema_version` 不在 `daemon_schema_min..=daemon_schema_max` → `RequiresImageUpgrade([SchemaBeyondDaemonRange])`（daemon 本身也讀寫 DB：discovery、runtime instance、launch；daemon 不認得的 schema 會讓 daemon 壞掉）。
4. `schema_version` < DB 版本 → `Refused([SchemaOlderThanDb])`（L1824：不得讓舊 binary 跑在新 schema 上）。

**第二階段：合併需求**（第一階段都不成立時，三項全部評估，不提前回傳）
5. 任一執行中 job 的 envelope 或 terminal 版本 release 無法解碼 → `needs_drain = true`（L1820）。
6. `stage_contract` ≠ 現役 → `needs_drain = true`。
7. `schema_version` > DB 版本 → `migration = Some((db, release))`（L1818；migration 一律隱含 drain）。
8. 輸出：`migration` 為 Some 或 `needs_drain` 為真 → `DrainThenSwitch{migration}`；否則 `HotSwitch`。

M4 production 的 `DAEMON_SCHEMA_MIN..=MAX`＝`5..=5`（0005 之後）。因此 M4 的實際效果：**改 schema 的 release 一律走 image 升級**；hot release 只用於同 schema 的 Core 變更。`DrainThenSwitch{migration: Some}` 路徑（C8-D3）以 test-support 的 fixture release 驗證：test-support build 的 daemon 範圍為 `5..=6`，fixture Core 帶一個 0006 測試 migration（可注入「中途失敗」或「提交後不 tick」）。這條路徑只存在於 Linux 的 test-support 測試與 ci-test image（平台「容器 test」）；release flavor 的 daemon 範圍恆為 `5..=5`，並依第 1a 步拒收 fixture release（D-28）。

### 9.4 promotion 流程（`thala release install|promote|status|rollback`；O-15）
1. **install**（CLI 以 Core UID 經 `thala-ctl exec` 執行；D-20）：`thala release install --from <path> [--expect-source-tree <tree>]` 寫 `release_requests(kind=install)` 後輪詢結果（上限 120 秒，逾時退出 5）。daemon 每輪處理請求：開來源（對抗審查 failure-12）——image 內建路徑直接開；`/claim` 之下的路徑以 `/claim` 的目錄 fd 為基準呼叫 `openat2(RESOLVE_BENEATH｜RESOLVE_NO_SYMLINKS｜RESOLVE_NO_MAGICLINKS｜RESOLVE_NO_XDEV)`（Linux ≥ 5.6；不可用時逐層 `openat(O_NOFOLLOW｜O_DIRECTORY)`，最後一段 `O_NOFOLLOW`），再對 fd `fstat` 要求一般檔、`st_nlink == 1`、大小 ≤ 512 MiB，任一不符 → `refused`（`ReleaseError::UnsafeSource`），`/releases` 不新增任何檔 → 自 fd 複製到 `/releases/.staging-<隨機>/` → 以 release-probe UID 執行 `--release-manifest` 取得 manifest（§9.2）→ 算 sha256 → 寫 manifest.json → fsync 檔與目錄 → chmod → rename 成 `build-<id>` → 寫 `release_records`、請求結果。來源是候選建置產物時必須帶 `--expect-source-tree`，與 manifest 不符即拒絕。
2. **promote**：`thala release promote <release-id> --approve-sha256 <hex>` 寫 `release_requests(kind=promote)`；daemon 驗證後寫 `release_promotions(state='requested', origin=<操作者>)`。核准值由操作者明確輸入（TOCTOU 基準，L1942）；Thala 自身不產生核准（L1934）。**rollback**：`thala release rollback` 寫 `release_requests(kind=rollback)`，以同一流程切回前一 release；前一 release 讀不了現役 DB 且沒有對應備份 → `Refused`（L1824；F-REL19）。**adopt-image**：`thala release adopt-image` 對既有 volume 重跑 §9.6 第 2 項（內建 release 先前被拒時的手動重試）。CLI 不需要 `/releases` 寫權，job 無法寫 `release_requests`（`/state` 對 job 不可讀寫）。
3. daemon 處理（每步先寫狀態再做事，`promotion_next` 決定下一步）：
   1. `Rehashed`：重算 `/releases/build-<id>/thala-core` 的 sha256；≠ 核准值 → `Refused`（FM-07；install 後被換也在這裡攔下，F-REL17）。
   2. `CompatEvaluated`：`RequiresImageUpgrade`／`Refused` → `Refused`＋doctor `ReleaseIncompatible`；`DrainThenSwitch` 且（無 drain gate 或 active_jobs > 0 或 pending git > 0）→ `WaitingDrain`（等待，不自行 drain）。
   3. 需要 migration：寫 `ReleaseSwitch` gate（擋 launch，也擋**全部**會寫 DB 的業務命令：submit（含兩種修訂）、decide、cancel、budget、intake、drain／reopen、release 請求在 gate 期間回「維護中」退出碼（入口依實際 CLI 呼叫鏈，見 §5.7；astra r2 #1），且檢查與寫入在同一交易，避免還原備份丟掉已確認的寫入（astra r1 #9，§5.7）；並暫停一切外部效果——Core 不執行有外部效果的 GitOperation、daemon 暫停 forge worker、worktree 對帳只報告不刪除，所以健康期內即使新 Core 推導出 Merge 也不會前進 target，回退還原備份後 DB 與外部狀態仍一致；D-27，對抗審查 failure-6）→ 由舊 Core 以 `thala-core --backup-to` 執行 `VACUUM INTO`（§9.5；目標一律是新檔名）→ fsync → 記錄備份路徑與 `backup_sha256` → `BackedUp`；失敗（含 ENOSPC）→ 刪除半成品、`Refused`（FM-18）。
   4. `CurrentSwitched`：先寫 `switched` 狀態（同一交易記 `from`），再建立 `current.next` 相對 symlink → rename 覆蓋 `current`（原子）→ fsync `/releases`。每步先寫狀態再做事，所以第 5 步啟動新 Core 時持久化狀態必為 `Switched`；§9.7 的 `--allow-migration` guard 以此為準（D-33；astra r1 #7）。
   5. 停 Core（m3 §6.1.2 的 core-stop 協作停止，上限 30 秒，逾時 SIGKILL——Core 在交易邊界被殺由 SQLite 保證原子）→ spawn 前再重算一次 sha256 → 以新 Core 啟動；需要 migration 且 DB 仍為 `from` 的 schema 時傳 `--allow-migration <promotion-id>`（§9.7）；DB 已是 `to` 的 schema（migration 已在前次提交）時不帶旗標，冪等。
   6. 健康：`release_health_secs`（預設 120）內新 Core 寫出 `core-runtime.json`（含 build 資訊等於 manifest 的 source tree）且 tick 前進至少 3 次 → `Healthy`、關閉 `ReleaseSwitch`／`drain` gate。 健康期內新 Core 退出 3 次即判不健康、不等逾時（C 稿 F-C8-D15；F-REL18）。
   7. 不健康（Core 退出、逾時、build 不符）→ `RollingBack`：停 Core → `current` 切回 `from`（fsync）→ 有備份則先排空現役 DB 的連線（monitor 進入維護、daemon 關閉自己的連線；§9.5 第 (0) 步；astra r2 #2），再以 **Core UID** 執行前一 release 的 `thala-core --restore-from <備份> --promotion <id>`（§9.5 的自動回退入口；不由 root 複製，D-26）：還原檔在 rename 之前已把該 promotion 改寫為 `rolled_back`、關閉快照內的 `ReleaseSwitch` gate（astra r1 #8），rename 一完成 DB 即處於終結狀態（還原程序取不到維護排他鎖或資料庫檔的 EXCLUSIVE 鎖時不動任何檔、以非零退出，promotion 保持 `RollingBack`，daemon 解除 monitor 維護、下一輪重做）→ daemon 跑 `ensure_db_sidecar_ownership`（`crates/thala-daemon/src/bin/thala-daemon.rs:956`）→ 解除 monitor 維護（之後的新連線開新檔）→ 啟動前一 Core → doctor `ReleaseRolledBack`（沒有備份的回退，則在現役 DB 直接寫 `RolledBack`）。前一 release 對還原後 DB 再跑一次 `release_compat`，不相容 → daemon 不啟 Core、unhealthy（不可能發生於 M4 範圍，作為防呆）。
4. **daemon 在任一步崩潰**：重啟時讀未終結的 promotion 列與 `current` 實際指向，以 `promotion_next` 重放：`BackedUp` → 從第 3.4 步續做；`Switched` 但新 Core 尚未健康 → 依 DB 的 `user_version` 決定：仍為 `from` 的 schema → 以 `--allow-migration` 重新啟動新 Core，已為 `to` → 不帶旗標啟動，之後重做健康檢查（D-33）；`RollingBack` → 從頭完成回退（`current` 切回、還原；還原函式冪等，restore-tmp 每次覆寫）。**不變式**（astra r1 #8）：還原的 rename 是回退的提交點——rename 之前崩潰，現役 DB 仍是 `rolling_back`（第 3.7 步寫入；§9.5 第 (4) 步在刪除任何 sidecar 之前，以維護排他鎖、資料庫檔的 EXCLUSIVE 鎖與 journal 切換把它併入主檔，所以不會出現「只在 WAL、隨 WAL 被刪」的情形；astra r2 #2），重放重做還原；rename 之後崩潰，DB 已是 `rolled_back`（終結），重放不再動作；任何時刻都不會依快照內的 requested／waiting_drain 列重新 promote（FM-06、FM-38）。
5. job 不受影響：hot switch 只重啟 Core（L320）；job 的結果都在 durable envelope，新 Core 重新收取（L1822）。

### 9.5 備份（F3；L2850）
- 方法：`VACUUM INTO`（rusqlite bundled SQLite；`crates/thala-store` 依賴 `rusqlite 0.31` features `bundled`，根 `Cargo.toml`）。SP3 §4 已查：`libsqlite3-sys 0.28.0` 內建 SQLite 3.45.0（`Cargo.lock` 與 registry 原始碼確認，build.rs 沒有任何 `SQLITE_OMIT_*`），支援 `VACUUM INTO`（需 ≥ 3.27），並以同一份 amalgamation 實跑成功；WP11 仍以 rusqlite 實際呼叫一次作煙霧測試（F-REL30）。限制：目標檔已存在即失敗（`output file already exists`），所以備份一律寫新檔名、不覆寫既有備份，失敗（含 ENOSPC）時刪除半成品。不引入 backup API feature。
- 保留：最近 3 份（`backup_keep`）；正在被 promotion 引用者不刪。
- 檔名：`/state/backups/<promotion>-<from>-to-<to>-<unix>.sqlite`（Core UID 0600）；備份由**舊** Core 以 `thala-core --backup-to <path>` 執行 `VACUUM INTO` 並 fsync（C 稿 §5.5、§9.5）；完成後計算 sha256，由 daemon 記入 `release_promotions.backup_sha256`（astra r1 #7、#8）。
- 還原（SQL 面；C 稿 §5.5；對抗審查 failure-5；astra r1 #8、r2 #2、r3 #1、#2）。**兩個入口**（astra r3 #2）：daemon 自動回退以 Core UID spawn 一次性的 `thala-core --restore-from <備份> --promotion <id>`（`--promotion` 必填；本段）；操作者的手動還原只經 `thala volume restore-backup`（下一段）。兩者共用同一個還原函式，以 crate 內部參數區分來源（不新增 pub 型別），第 (4) b 步的 `rolling_back` guard 只屬自動回退。**維護鎖**（astra r3 #1；§9.7）：鎖檔 `state.db.maint` 與 `state.db` 同目錄、永不 rename 或刪除；`thala-store` 的每個開檔入口在開 DB 之前取共享鎖並持有到連線關閉，所以「已開檔、尚未取得任何 SQLite 鎖」的連線同樣持有共享鎖；還原程序取得排他鎖，即證明沒有任何經由開檔入口的連線開著現役 DB，而這把鎖不隨 DB 的 rename 更換。自動回退只在 daemon 確認 Core 已停止時執行。**(0) 排空（daemon；進度保證）**：monitor 進入維護——設起與全域 stop 分離的維護旗標（§13.6 第 32 列），accept 迴圈對新連線不開 DB、立即關閉；既有服務執行緒在與 stop 相同的檢查點結束並釋放各自的 `open_read_only` handle（連同其維護共享鎖）；daemon 等待 monitor 連線數歸零（上限 10 秒，逾時本輪不還原、解除維護、promotion 保持 `RollingBack`，下一輪重做）；daemon 關閉自己的全部 DB 連線（主迴圈、forge worker 等 daemon 內執行緒；連線關閉即釋放各自的維護共享鎖）。CLI 的業務寫入已被 `ReleaseSwitch` gate 擋下，但唯讀 CLI 與被拒的寫入行程仍可能短暫開著現役 DB，所以 (0) 只提供進度保證，安全由第 (4) 步的維護排他鎖保證 → 以 **Core UID** spawn 一次性的 `thala-core --restore-from <備份> --promotion <id>`：(1) 複製備份為 `state.db.restore-tmp`（新檔由 Core UID 建立，`fchmod 0600`；已存在的同名暫存檔連同殘留的 `state.db.restore-tmp.maint` 先刪，重放冪等）並 fsync；(2) 核對複本的 sha256 等於備份檔（現役 DB 讀得到時另以 `open_read_only` 讀 `release_promotions.backup_sha256` 核對，核對後立即關閉、釋放其維護共享鎖），`user_version` 等於 `from` 的 schema；(3) **終結改寫**：以 `open_checked` 開 restore-tmp（其衍生鎖檔 `state.db.restore-tmp.maint` 只有還原程序自己使用，關閉連線後刪除），在單一 IMMEDIATE 交易內把該 promotion 列寫成 `rolled_back`（reason `restored_from_backup`，更新 `updated_seq`）、關閉快照內開著的 `ReleaseSwitch` gate（`Drain` gate 依 §5.7 保持開啟等操作者確認）、追加一則 `ReleaseChanged` 通知；提交後 `PRAGMA wal_checkpoint(TRUNCATE)`、關閉連線，確認不存在 `state.db.restore-tmp-wal`／`-shm`，再 fsync；(4) **獨占、固化與替換**（同一條連線依序完成；現役 `state.db` 不存在時（F-VOL5 情境）仍取 a0 的維護排他鎖，略過 a～c；astra r2 #2、r3 #1）：a0. **維護排他鎖**：以 `try_lock_maintenance_exclusive`（§9.7）對 `state.db.maint` 取排他鎖，每次嘗試皆非阻塞；取不到 → 每秒重試，與 a 合計上限 30 秒（編排者暫定，T-43），仍取不到 → 不開現役 DB、不動任何檔、以非零退出（daemon 依 §9.4 第 3.7 步保持 `RollingBack`、下一輪重做）；鎖檔不存在時以 Core UID 建立（0600）；a. 以 `open_for_restore`（§9.7：必須傳入 a0 的排他鎖描述元；不做 schema 檢查、不另取共享鎖）開現役 `state.db`（現役 DB 可能已是 `to` 的 schema，前一 release 的 `open_checked` 會拒開；第 (2) 步開過的現役 DB 連線必須已關閉），在第一次存取前設 `PRAGMA locking_mode=EXCLUSIVE`，第一次存取即取得資料庫檔的 EXCLUSIVE 鎖。這一層兜底不經開檔入口的連線（例如外部 `sqlite3` 工具，§16 第 31 項）：WAL 模式下每條已取得 SQLite 鎖的連線都持有資料庫檔的 SHARED 鎖，SQLite 自己也以「取得 EXCLUSIVE 鎖」判定自己是最後一條連線；取不到 → 同 a0 的重試與失敗處置；b. **只限自動回退**：讀該 promotion 列的 `state`（只讀這一欄，不依賴其他 schema 內容），必須為 `rolling_back`，否則同 a0 的失敗處置（這是重放保護：rename 之前崩潰時，現役 DB 必為 `rolling_back`，§9.4 第 4 點）；手動還原不執行本步（下一段）；c. `PRAGMA journal_mode=DELETE`，要求回傳 `delete`：SQLite 在排他鎖下先把 WAL 全部 checkpoint 進主檔、再自行刪除 `state.db-wal`，`RollingBack` 從此在主檔內；fsync `state.db`；排他模式不使用共享記憶體檔，殘留的 `state.db-shm` 在持鎖期間刪除（§14.4 第 12 項 (c)）；`state.db-wal` 若仍存在即同 a0 的失敗處置；d. rename `state.db.restore-tmp` 覆蓋 `state.db`（回退的提交點）→ fsync 目錄 → 關閉此連線（rollback 模式下關閉不依檔名刪除 WAL）→ 釋放維護排他鎖。此後的開檔者先取得共享鎖才開檔，開到的必是新檔；還原程序在 rename 之後任何時點死亡，鎖隨行程釋放，而此前沒有任何經由開檔入口的連線開著舊 inode。r3 的「rename 後繼續持鎖至少 5 秒，讓舊 inode 上的行程失敗」刪除：busy timeout 只在等待 SQLite 鎖時計時，管不到開檔後、第一次存取前暫停的連線，還原程序在 rename 後死亡時也直接略過（astra r3 #1；SQLite 官方〈How To Corrupt An SQLite Database File〉§2.5：開啟中的檔案被 rename、再以原名建立新檔時，兩邊以檔名共用 rollback journal 與 WAL，行為未定義；§14.4 第 12 項 (d)）；e. 以 `open_checked` 重新開新檔（取共享鎖），驗證 `user_version` 與該 promotion 為 `rolled_back`，輸出複本在終結改寫前的 sha256 → 退出。daemon 之後執行 `ensure_db_sidecar_ownership` 與 B-2 的 owner 檢查（m3 §6.9.3 L2597），再解除 monitor 維護（之後的新連線開的是新檔；F-REL29 (e)）。還原窗口（秒級）內新開的 CLI 在取維護共享鎖時最多等 5 秒（`BUSY_TIMEOUT_MS`），逾時得到 `MaintenanceInProgress`（退出 4），重試即可（§16 第 30 項）。a、c 依賴 SQLite 的鎖與 journal 行為：編排者已於 2026-10-15 以本機 SQLite 3.45.1 實測（§14.4 第 12 項 (a)～(c)）；WP11 以 F-REL29 (d)(e) 與 F-REL34 在 bundled 3.45.0 上實證，不符時停工回報（§13.1「契約不足即停工」；§14.4 第 12 項），不得改回「直接刪 sidecar」或任何固定等待。root 不得直接複製或 rename 備份檔：root 建出的 `state.db` 擁有者是 root，daemon 會依 B-2 拒絕啟動、Core 也開不了 0600 的 root 檔，回退本身把系統卡死。
- **手動還原** `thala volume restore-backup <備份> [--accept-loss]`（`thala-ctl restore-backup`，§3.5、§9.6；astra r3 #2）：與自動回退共用還原函式，但**不帶 promotion id、不執行第 (4) b 步、不讀也不檢查現役 DB 的 promotion 狀態**。升級前備份的檔名雖帶 promotion id（本節檔名規則），手動還原時現役 promotion 可能已是 `healthy`（F-REL33 (c)）或停在 `switched`（§9.6 的新 daemon 起不來）；`rolling_back` guard 是自動回退的重放保護，不適用於停機後的手動還原。安全契約：(i) 容器已停止（`thala-ctl` 先以 `docker inspect` 確認，否則 `REFUSED` 退出 3），daemon 不在執行，(0) 不適用；(ii) **第 (1) 步之前**即取得 a0 的維護排他鎖並持有到 d 完成（每秒重試、上限 30 秒；取不到即退出 3，不建 restore-tmp、不動任何檔；執行中的 daemon 一直持有主連線的共享鎖，所以取得排他鎖也證明 daemon 不在執行）；(iii) 由操作者明示命令，並在持鎖下以 `open_for_restore` 的唯讀連線做 §9.6 的比較（D-27：任一項現役 DB 大於備份而未帶 `--accept-loss` 即退出 3、不動任何檔）；(iv) 第 (2) 步只核對複本 sha256 等於備份檔，`user_version` 由第 (3) 步的 `open_checked` 依本 binary 的範圍判定。第 (3) 步改為**手動終結改寫**：在 restore-tmp 的單一 IMMEDIATE 交易內，把快照中**全部**未終結的 promotion 列（`requested`、`waiting_drain`、`backed_up`、`switched`、`rolling_back`）寫成 `rolled_back`（reason `restored_from_backup`）、關閉快照內開著的 `ReleaseSwitch` gate（`Drain` gate 依 §5.7 保持）、插入一列 `release_requests(kind='manual_restore')`（`origin` 為操作者身分字串；`payload_json` 記備份檔名、備份 sha256、`accept_loss`，以及比較的三項數值，現役 DB 不存在或讀不到時記 `absent`／`unreadable`；`requested_unix`＝`processed_unix`＝當下、`outcome`＝`done`。daemon 只處理 `processed_unix IS NULL` 的列，所以不會處理它）、追加一則 `ReleaseChanged` 通知；之後同第 (4) 步的 a、c、d、e（a0 已在 (ii) 取得；e 改為驗證 `user_version` 與該紀錄列）。快照內的 promotion 必須終結，否則舊 image 的 daemon 會依快照內的 requested／waiting_drain 列重新 promote（§9.4 第 4 點、FM-38）——這是改寫還原複本，不是檢查現役狀態。現役 `state.db` 不存在（F-VOL5 情境）時直接還原（比較記 `absent`、略過 a～c）。daemon 下次啟動時照常執行 `ensure_db_sidecar_ownership` 與 B-2 的 owner 檢查。`thala-core --restore-from` 不接受缺少 `--promotion` 的呼叫，手動還原只有本入口（F-REL29 (f)、F-CTL3）。
- 還原後的語意：備份之後才收取的 job 在還原後顯示為未收取，Core 從 durable envelope 重新收取（generation 不增加；C 稿 §9.5 第 8 點，F-REL4）。不提供「把較新 schema 的 DB 降回較舊 release」的手動命令（L1824）。

### 9.6 Core 執行檔來源與 image 內建 release（D-6；G-04；Z29）
- 容器模式：daemon 一律從 `/releases/current/thala-core` spawn Core（取代 `crates/thala-daemon/src/bin/thala-daemon.rs:1940` 起的「daemon 同目錄」規則；Local 部署維持 M3 行為）。spawn 前重算 sha256 並與 `release_records` 比對。
- image 內建 release：image 含 `/opt/thala/bin/thala-core` 與 `/opt/thala/builtin-release/manifest.json`；image 身分＝`image_build_id`（建置時寫入內建 manifest 旁的 `image-build-id`，由 image label `thala.builtin-release` 與四個 Thala 二進位的 sha256 組成）。DB 內分兩張表：`image_builtin_releases` 是**曾安裝**的歷史（只增不改）；`image_adoptions` 是**每次採用**一列（append-only），最近一次採用＝`adopted_seq` 最大者（D-31；astra r1 #11）。daemon 啟動時：
  1. `current` 不存在（首次）→ 以 `release_seed.rs` 種入內建 release（只動檔案系統：複製到 `.staging-*`、設 §9.2 的模式、rename 成 `build-<id>`、建立相對 symlink `current`；內建 manifest 由 builder 產生、屬 image 本身，不經 release-probe 與 promotion；WP4a-2，WP11 的 install 重用同一函式的後半段），之後在 §5.2 第 5 步 (c) 補記 `release_records`、`image_builtin_releases`、`image_adoptions`。
  2. 本 image 的 `image_build_id` ≠ 最近一次採用者（含從未採用，以及歷史上採用過、但不是最近一次，例如 A→B→A 的回到 A）→ **image 轉換**：若沒有任何採用紀錄、`current` 正指向本 image 的內建 release 且 `release_records` 已有該列（＝首次初始化在補記前中斷）→ 只補記、不視為 promotion（對抗審查 failure-3 的防呆）；否則視為一次 promotion（origin＝`image-builtin`，核准值＝image 內 manifest 的 sha256），走 §9.4 同一套 gate；需要 migration 時，因 image 升級前已 drain（host 腳本前置條件），可直接進行；到 `Healthy` 時在同一交易追加一列 `image_adoptions`。
  3. 本 image 與最近一次採用者相同（同一 image 重啟）→ 先以本 daemon 的 `RuntimeContractFacts` 對 `current` 的 manifest 重跑 `release_compat`：`HotSwitch` → 沿用 `current`（可能是之後 hot-promote 的 release）；其他結果（例如還原備份後 `current` 仍指向較新 schema 的 release）→ 依第 2 項把本 image 的內建 release 當作 promotion 採用，不 spawn 不相容的 Core。
- image 升級失敗（新 image 的 daemon 起不來、內建 release 回退失敗）：容器 unhealthy；`thala-ctl rollback-image` 依 host 端狀態檔以前一 image tag 重建容器，並把 promotion 前的備份放回 `/state`（經 `thala-ctl restore-backup`：`docker run --rm --user thala-core` 只掛 `thala-state` 執行 `thala volume restore-backup`，即 §9.5 的手動還原入口：不帶 promotion id、不檢查現役 promotion 是否為 `rolling_back`——此時多半是 `switched` 或 `healthy`；D-26，astra r3 #2）。還原前先比較現役 DB 與備份：在維護排他鎖下以 `open_for_restore` 的唯讀連線、`PRAGMA query_only` 只讀三項——`PRAGMA user_version`、`SELECT max(next) FROM sequence`（`crates/thala-store/migrations/0001_init.sql:1`）、`SELECT count(*) FROM claims`（`:26`）；這兩張表自 0001 起存在，所以舊 image 的 binary 讀較新 schema 的這三項不屬於 F4 的「操作較新 schema」（不寫、不解讀新表）。任一項現役 DB 大於備份 → 列出 seq 範圍、claim 數差與最多 50 個不在備份中的 claim id，未帶 `--accept-loss` 即退出 3；讀取失敗也要求 `--accept-loss`（D-27；對抗審查 failure-6）。現役 DB 不存在（F-VOL5 情境）則直接還原。`/releases/current` 不由 host 腳本改寫：舊 image 的 daemon 啟動時依本節第 2、3 項重判並改採本 image 的內建 release（D-31；astra r1 #11）。這是 image 層回退，不在容器內自行完成（N4）。

### 9.7 store schema 0005 與 migration 規則（T-05；F4；G-03；D-17）

**開檔入口**（`crates/thala-store/src/connection.rs`；A 稿 §5.8 與 C 稿 §5.1 合併，B 稿的 `open_existing`／`open_for_core` 改名併入）：
- `open_checked(path, range: &SchemaRangeRecord, want_write: bool)`：**不 migrate**；開檔之前先取維護共享鎖（見下方「維護鎖」），回傳 `StoreConnectionReceipt`；開檔後讀 `user_version`，DB 版本大於本 binary 的 `readable_max` 時再讀 DB 內 `schema_compat` 該版本的 (min_reader, min_writer)，以 `schema_open_verdict` 判定：`TooNew` → `StoreError::SchemaNewerThanBinary`；`NeedsMigration` → `StoreError::SchemaNeedsMigration`；寫入需求遇 `ReadOnly` → `SchemaNeedsMigration`。M4 build 的範圍：daemon、CLI、installer、monitor、Core 皆 `readable 5..=5`、`writable 5..=5`；只有 Core 的 `migrates_to = Some(5)`。
- 正式程式的開檔點全部改用 `open_checked`（WP3，§13.6 第 6 列；A 稿逐點列出，已 grep 確認）：Core（`crates/thala-daemon/src/core_loop.rs:71`）、daemon bin main（`crates/thala-daemon/src/bin/thala-daemon.rs:238`）、CLI 六處（`crates/thala-daemon/src/cli.rs:322`、`:385`、`:412`、`:453`、`:525`、`:571`）；CLI 的唯讀查詢（`cli.rs:618`、`:649`、`:665`、`:850`）與 monitor（`crates/thala-daemon/src/monitor/server.rs:207`）沿用 `open_read_only`（`connection.rs:91`），另以 `schema_open_verdict` 檢查版本。
- **維護鎖**（astra r3 #1；D-26；T-45；§13.6 第 3、33 列）：(1) 鎖檔 `<db>.maint`（現役為 `/state/state.db.maint`）：空檔、從不寫入；unix 以 `O_NOFOLLOW` 開啟並要求一般檔，否則 `StoreError::MaintenanceLockInvalid`；永不 rename、永不刪除（還原只 rename DB 本身）；擁有者與 `state.db` 相同、0600——Core UID 的開檔者以 `O_CREAT` 建立，euid 0 的開檔者需要建立時，以同一描述元改為 `state.db` 的擁有者與 0600（比照 `core.lock` 的 `open_core_lock_at`，`crates/thala-daemon/src/bin/thala-daemon.rs:827`～`:847`，以及 SQLite unix VFS 對 sidecar 的既有作法，m3 §6.9.3 L2597），`state.db` 不存在時 euid 0 不代建、回 `MaintenanceLockInvalid`。(2) **共享端**：`open_checked`、`open_for_migration`、`open_read_only` 與 test-support 的 `open_path` 一律**先**取共享鎖、取得後才 `Connection::open`；使用 std 的檔案鎖 API（`try_lock_shared`；與 M3 的 `daemon.lock`、`core.lock` 同一組 API，`crates/thala-daemon/src/bin/thala-daemon.rs:852`～`:858`；Linux 為 `flock(2)`，Windows 為 `LockFileEx`）；被排他持有時每 50 毫秒重試，至多 `BUSY_TIMEOUT_MS`（5 秒，`connection.rs:23`），逾時回 `StoreError::MaintenanceInProgress`（CLI 沿用既有的「資料庫操作失敗」對應，退出 4）。回傳 `StoreConnectionReceipt`（§4.11），連線與鎖同生命週期。std 開檔一律 close-on-exec，所以 daemon spawn 的 Core、wrapper、job 不會繼承鎖描述元（F-REL34 (d)）。`open_in_memory`（`connection.rs:73`）不涉檔案、不取鎖。(3) **排他端**：`try_lock_maintenance_exclusive(db)`（非阻塞，成功即回傳持有排他鎖的描述元）與 `open_for_restore(db, lock)`（先驗證傳入描述元與 `<db>.maint` 為同一檔（dev、ino），再開不做 schema 檢查、不另取共享鎖的原始連線）只供還原函式使用（§9.5）。(4) 正式程式的 `rusqlite::Connection::open*` 只出現在 `connection.rs`（`:74`、`:83`、`:92`；全 crates 的正式程式 grep 確認，測試碼不在此限，例如 `crates/thala-daemon/tests/cli.rs:526`），由 F-REL16 的擴充反例強制，所以正式程式無法繞過維護鎖；外部工具不受約束（§16 第 31 項）。(5) test-support 暫停鉤子（WP3）：每個入口在取得共享鎖、完成 `Connection::open` 之後、第一個 SQL 之前，若環境變數指定的暫停檔存在即停住（寫 `<暫停檔>.entered`、上限 60 秒；比照 `crates/thala-daemon/src/bin/thala-daemon.rs:988`～`:1008` 的既有暫停鉤子），供 F-REL34、F-CTL3 (f) 重現 astra r3 #1 的窗口；release build 不含。(6) 工作包：WP2 交付新入口（`open_checked`、`open_for_migration`、`try_lock_maintenance_exclusive`、`open_for_restore`）與 `StoreConnectionReceipt`；WP3 為既有的 `open_read_only`、`open_path` 加鎖並改回傳型別、加暫停鉤子（§13.6 第 33 列）；排他端只由 WP11 的還原使用，而 WP11 依 WP3，所以不存在「已有還原、卻仍有入口未加鎖」的版本（astra r3 #3）。
- `open_for_migration(path, guard)`：唯一會升版的入口，只有兩個呼叫者：`thala-core --init --volume-set-key <key>`（DB 不存在或 `user_version == 0`；**同一交易**內 migrate 到最新、0005 插入 `schema_compat` 列、寫 `IntakeClosed` gate 與 `volume_identity`——`migrate_with` 增加一個「同交易 seed」參數，在 `apply_migrations`（`crates/thala-store/src/migrate.rs:50`～`:51`）的 `with_immediate_retry` 交易內、提交前執行；test-support crash point `CoreInitBeforeCommit` 在 seed 後、提交前讓行程退出；D-25，對抗審查 failure-3）與 `thala-core --allow-migration <promotion-id>`（D-33；astra r1 #7：§9.4 先寫 `switched` 再切 `current`、再以新 Core 啟動，所以 guard 以 `Switched` 為準。以下條件全部在同一連線、同一 IMMEDIATE 交易內重驗：該 promotion 狀態為 `Switched`；`backup` 非 None、備份檔存在且 sha256 等於 `backup_sha256`；`to` 的 manifest `schema_version` 等於本 binary 的 `migrates_to`，DB 的 `user_version` 等於 `from` 的 schema（已等於 `to` 時不 migrate、直接以 `open_checked` 開，冪等）；`ReleaseSwitch` 與 `Drain` gate 皆開啟；`active_jobs`＝0 且 `pending_git_operations`＝0。任一不符 → `SchemaNeedsMigration`。fixture 必須從 `Requested` 跑完整 promote 路徑，不得直接把 DB 預置成某個狀態，F-REL7、F-REL28）。
- `migrate_with`（`crates/thala-store/src/migrate.rs:26`）：`user_version` 大於 `migrations` 最大版本時回 `SchemaNewerThanBinary`（目前是靜默略過，F4）。
- 既有 `open_path`（`connection.rs:82`，每次開檔都 migrate）在 **WP3 遷移全部正式呼叫點之後**、於同一包的最後一步限 `#[cfg(any(test, feature = "test-support"))]`（thala-store 目前只有 `fixtures` feature，`crates/thala-store/Cargo.toml:9`～`:11`；WP3 新增 `test-support`，由 thala-daemon 的 `test-support` 轉發、整合測試以 dev-dependencies 啟用，§13.6 第 6、33 列），M1～M3 測試照用；WP2 只新增入口、不動 `open_path`（astra r3 #3）。正式程式樹不得呼叫（lint `daemon_never_calls_open_path_in_container_paths`，F-REL16，以 grep 型測試＋反例檔；WP3 啟用）。`open_in_memory`（`connection.rs:73`）照舊 migrate 到最新（測試專用）。
- **`schema_compat`**（C 稿 §5.1）：0005 建表並插入 `(5, 5, 5)`；**之後每支 migration 必須在同一交易插入自己的一列**，lint `every_migration_after_0005_declares_schema_compat`（F-REL21）掃 `migrations/*.sql` 斷言。M3 binary（不認得 `schema_compat`）若在容器外開 M4 DB 仍會靜默略過，出關報告記「不得以 M3 binary 開 M4 DB」為操作規則（§16）。

**0005 DDL 草案**（C 稿 §5.2 的作法：欄位名為規格，WP2 可調型別細節但不得刪欄；全部 additive，不重建任何表、不改既有 CHECK；只重建一個 trigger）：

```sql
-- D-13：預算單位；既有列預設 job_units，等同 M1～M3 語意
ALTER TABLE budgets ADD COLUMN unit_kind TEXT NOT NULL DEFAULT 'job_units'
  CHECK (unit_kind IN ('job_units','kilo_tokens'));

-- D-17：schema 相容表；之後每支 migration 必須插入自己的一列
CREATE TABLE schema_compat (version INTEGER PRIMARY KEY, min_reader INTEGER NOT NULL, min_writer INTEGER NOT NULL);
INSERT INTO schema_compat VALUES (5, 5, 5);

-- §7.4：每訂閱 slot 與額度預留
CREATE TABLE subscription_reservations (
  job_id TEXT NOT NULL, attempt INTEGER NOT NULL,
  subscription TEXT NOT NULL,
  slot INTEGER NOT NULL CHECK (slot IN (0,1)),
  quota_pct INTEGER NOT NULL CHECK (quota_pct BETWEEN 0 AND 100),
  ledger_reservation_id TEXT NOT NULL,
  reserved_seq INTEGER NOT NULL, released_seq INTEGER,
  PRIMARY KEY (job_id, attempt), FOREIGN KEY (job_id, attempt) REFERENCES jobs(job_id, attempt)
);
CREATE INDEX subscription_reservations_active ON subscription_reservations(subscription) WHERE released_seq IS NULL;

-- §7.2：pi job 的 API 預留
CREATE TABLE job_api_reservations (
  job_id TEXT NOT NULL, attempt INTEGER NOT NULL,
  budget_id TEXT NOT NULL REFERENCES budgets(budget_id),
  reservation_id TEXT NOT NULL UNIQUE, profile TEXT NOT NULL,
  PRIMARY KEY (job_id, attempt), FOREIGN KEY (job_id, attempt) REFERENCES jobs(job_id, attempt)
);

-- §7.5：真實用量（每個 launched attempt 恰一列）
CREATE TABLE job_usage (
  job_id TEXT NOT NULL, attempt INTEGER NOT NULL,
  agent_harness TEXT NOT NULL, agent_model TEXT NOT NULL,
  source TEXT NOT NULL CHECK (source IN ('harness_events','api_response','unobservable')),
  input_tokens INTEGER NOT NULL CHECK (input_tokens >= 0), output_tokens INTEGER NOT NULL CHECK (output_tokens >= 0),
  cache_read_tokens INTEGER NOT NULL CHECK (cache_read_tokens >= 0), cache_write_tokens INTEGER NOT NULL CHECK (cache_write_tokens >= 0),
  settled_units INTEGER NOT NULL CHECK (settled_units >= 0),
  overrun_units INTEGER NOT NULL DEFAULT 0 CHECK (overrun_units >= 0),
  cost_micros INTEGER CHECK (cost_micros IS NULL OR cost_micros >= 0),
  recorded_seq INTEGER NOT NULL,
  PRIMARY KEY (job_id, attempt), FOREIGN KEY (job_id, attempt) REFERENCES jobs(job_id, attempt)
);

-- §7.2：選模說明（job 層，不可變）
CREATE TABLE job_selection_traces (
  job_id TEXT NOT NULL, attempt INTEGER NOT NULL, trace_json TEXT NOT NULL,
  PRIMARY KEY (job_id, attempt), FOREIGN KEY (job_id, attempt) REFERENCES jobs(job_id, attempt)
);

-- §8.1：逐 attempt UID 租約
CREATE TABLE uid_leases (
  lease_id TEXT PRIMARY KEY,
  pool TEXT NOT NULL CHECK (pool IN ('planner','builder','reviewer','candidate_test')),
  uid INTEGER NOT NULL, gid INTEGER NOT NULL,
  job_id TEXT NOT NULL, attempt INTEGER NOT NULL,
  leased_seq INTEGER NOT NULL, processes_cleared_seq INTEGER, released_seq INTEGER, release_reason TEXT,
  FOREIGN KEY (job_id, attempt) REFERENCES jobs(job_id, attempt)
);
CREATE UNIQUE INDEX uid_leases_one_active_per_uid ON uid_leases(uid) WHERE released_seq IS NULL;

-- §8.4：憑證授予（不含任何 secret 或 digest）
CREATE TABLE credential_grants (
  grant_id TEXT PRIMARY KEY, job_id TEXT NOT NULL, attempt INTEGER NOT NULL,
  harness TEXT NOT NULL, files_json TEXT NOT NULL,
  state TEXT NOT NULL CHECK (state IN ('intended','materialized','revoked')),
  refreshed_in_attempt INTEGER CHECK (refreshed_in_attempt IS NULL OR refreshed_in_attempt IN (0,1)),
  seq INTEGER NOT NULL,
  FOREIGN KEY (job_id, attempt) REFERENCES jobs(job_id, attempt)
);

-- §9.2～§9.6：release
CREATE TABLE release_records (release_id TEXT PRIMARY KEY, manifest_json TEXT NOT NULL, binary_sha256 TEXT NOT NULL, installed_seq INTEGER NOT NULL);
CREATE TABLE release_requests (
  request_seq INTEGER PRIMARY KEY,
  kind TEXT NOT NULL CHECK (kind IN ('install','promote','rollback','adopt_image','manual_restore')),  -- manual_restore：手動還原的已處理紀錄列（§9.5；astra r3 #2）
  payload_json TEXT NOT NULL, origin TEXT NOT NULL, requested_unix INTEGER NOT NULL,
  processed_unix INTEGER, outcome TEXT CHECK (outcome IS NULL OR outcome IN ('done','refused','failed')), detail TEXT
);
CREATE TABLE release_promotions (
  promotion_id TEXT PRIMARY KEY, from_release TEXT, to_release TEXT NOT NULL REFERENCES release_records(release_id),
  approved_sha256 TEXT NOT NULL, origin TEXT NOT NULL,
  state TEXT NOT NULL CHECK (state IN ('requested','waiting_drain','backed_up','switched','healthy','rolling_back','rolled_back','refused')),
  backup_path TEXT, backup_sha256 TEXT, reason TEXT, requested_seq INTEGER NOT NULL, updated_seq INTEGER NOT NULL
);
CREATE TABLE image_builtin_releases (image_build_id TEXT PRIMARY KEY, release_id TEXT NOT NULL REFERENCES release_records(release_id), first_seen_seq INTEGER NOT NULL);
-- D-31：最近一次採用的 image 身分（append-only；最近一次＝adopted_seq 最大者）
CREATE TABLE image_adoptions (adopted_seq INTEGER PRIMARY KEY, image_build_id TEXT NOT NULL, release_id TEXT NOT NULL REFERENCES release_records(release_id), promotion_id TEXT);

-- §5.7：持久化 gate
CREATE TABLE dispatch_gates (
  gate_id TEXT PRIMARY KEY,
  reason TEXT NOT NULL CHECK (reason IN ('drain','disk_critical','release_switch','intake_closed','host_disk_low','docker_api_reachable')),
  origin TEXT NOT NULL, detail TEXT NOT NULL,
  opened_seq INTEGER NOT NULL, closed_seq INTEGER
);
CREATE UNIQUE INDEX dispatch_gates_one_open_per_reason ON dispatch_gates(reason) WHERE closed_seq IS NULL;

-- §10.1：merge 意圖與 ship ref
CREATE TABLE merge_intents (
  operation_id TEXT PRIMARY KEY REFERENCES git_operations(operation_id),
  planned_commit TEXT NOT NULL, planned_tree TEXT NOT NULL, expected_old TEXT NOT NULL,
  strategy TEXT NOT NULL CHECK (strategy IN ('merge_commit','squash','rebase')),
  created_seq INTEGER NOT NULL
);
CREATE TABLE ship_refs (
  ship_candidate_id TEXT PRIMARY KEY REFERENCES ship_candidates(ship_candidate_id),
  claim_id TEXT NOT NULL REFERENCES claims(claim_id), ref_name TEXT NOT NULL,
  created_seq INTEGER NOT NULL, recycled_seq INTEGER  -- recycled_seq 只由 daemon 的 cleanup_closed_claim_refs 寫（§10.4）
);

-- §10.5～§10.6：GitHub refresh（額度不進 budgets，D-14；forge_api_windows.requests 在 spawn gh 之前於同一交易遞增，D-30）
CREATE TABLE forge_etags (object_key TEXT PRIMARY KEY, etag TEXT, last_response TEXT NOT NULL, fetched_unix INTEGER NOT NULL, snapshot_id TEXT);
CREATE TABLE forge_api_windows (
  window_start_unix INTEGER PRIMARY KEY, requests INTEGER NOT NULL CHECK (requests >= 0),
  not_modified INTEGER NOT NULL DEFAULT 0, rate_limited INTEGER NOT NULL DEFAULT 0,
  backoff_until_unix INTEGER, consecutive_failures INTEGER NOT NULL DEFAULT 0
);
CREATE TABLE forge_refresh_requests (
  request_id TEXT PRIMARY KEY, object_key TEXT NOT NULL,
  reason TEXT NOT NULL CHECK (reason IN ('dependency','periodic','manual')),
  claim_id TEXT, requested_seq INTEGER NOT NULL, served_seq INTEGER, outcome TEXT
);
CREATE UNIQUE INDEX forge_refresh_requests_one_pending_per_key ON forge_refresh_requests(object_key) WHERE served_seq IS NULL;

-- §5.6：volume 身分；§3.9：刷新鮮度（skill 沿用 M3 的 scan_freshness，其 CHECK 只允許 'skill_list'）
-- 只由 thala-core --init 在 migration 同一交易內寫入（D-25）
CREATE TABLE volume_identity (singleton INTEGER PRIMARY KEY CHECK (singleton = 1), volume_set_key TEXT NOT NULL, created_unix INTEGER NOT NULL);
CREATE TABLE refresh_freshness (
  kind TEXT PRIMARY KEY CHECK (kind IN ('agent_discovery','credential_poll','forge_refresh','disk_sample','docker_api_probe')),
  last_started_unix INTEGER, last_ok_unix INTEGER, last_error TEXT
);

-- §3.9：通知種類（只重建 trigger，不重建 notifications 表）
DROP TRIGGER notifications_kind_known;
-- CREATE TRIGGER notifications_kind_known …：沿用 0004 的清單（crates/thala-store/migrations/0004_m3.sql:165）再加
--   'dispatch_gate_changed','release_changed','disk_alert'
```

**trigger 與寫入規則**：`job_usage`、`job_selection_traces`、`job_api_reservations`、`release_records`、`image_builtin_releases`、`image_adoptions`、`merge_intents`、`volume_identity` 禁止 UPDATE 與 DELETE；`subscription_reservations.released_seq`、`uid_leases.processes_cleared_seq`、`uid_leases.released_seq`、`release_promotions.backup_sha256`、`dispatch_gates.closed_seq`、`ship_refs.recycled_seq`、`forge_refresh_requests.served_seq`、`release_requests.processed_unix` 只能由 NULL 寫成值一次（`ship_refs.recycled_seq` 的唯一寫入者是 daemon 的 worktree 對帳，§10.4；`release_requests` 的 `manual_restore` 列由還原函式以 INSERT 直接帶入 `processed_unix` 與 `outcome`，不經 UPDATE，§9.5）；`credential_grants.state` 只能前進；`release_promotions.state` 只能依 `promotion_next` 的轉移表前進，另允許任何非終結狀態直接寫成 `rolled_back`，但只限 reason＝`restored_from_backup`（§9.5 的終結改寫：自動回退只改寫該 promotion，手動還原改寫快照中全部未終結者；astra r1 #8、r3 #2）；`forge_etags`、`forge_api_windows`、`refresh_freshness` 是工作狀態，允許 UPDATE（`forge_api_windows.requests` 只增不減），舊時間窗只由 retention 刪除。同包更新 `crates/thala-store/src/schema.rs` 的表名常數、`immutability.rs` 的 trigger 名單，`tests/migration.rs` 加 `v4_database_migrates_to_v5_preserving_rows`。

### 9.8 fixture（hot release、C8-D、store）

| fixture | 輸入 | 期望 | 反例 | 平台 | WP |
|---|---|---|---|---|---|
| F-REL1 `c8_d_container_hot_switch_running_job_same_generation` | release image；長 job 執行中 promote 同 schema 的新 Core | job 不中斷；新 Core reattach；generation 不增；執行中 Core 的 `/proc/<pid>/exe` 對應 `build-<新 id>`、sha256＝核准值 | job 被殺；跑到舊 binary | 容器 | WP14 |
| F-REL2 `c8_d2_incompatible_manifest_refused_requires_drain` | manifest 的 envelope／stage 契約與執行中 job 不相容；另案需要 migration | 狀態 `WaitingDrain`；不切換；drain 達成後才切 | 「binary 正確就切」 | Linux | WP11 |
| F-REL3 `c8_d2_schema_beyond_daemon_range_requires_image_upgrade` | release schema 6、daemon 範圍 5..=5 | `Refused`＋`RequiresImageUpgrade` 原因 | 熱切後 daemon 寫壞 DB | 共同 | WP1、WP11 |
| F-REL4 `c8_d3_migration_failure_restores_backup_and_previous_release` | test-support：drain 後 promote 帶 0006 的 fixture Core，注入 migration 中途失敗 | DB 仍為 v5、可讀；`current` 回前一 release；還原備份；`state.db` owner＝core、0600、Core 可寫入；之後 harvest 成功、generation 不增。註：migration 是單一交易，本案整筆 rollback，不能證明還原步驟本身（由 F-REL23 證明；對抗審查 coverage-4） | 半套 schema；舊 Core 跑在 v6 | Linux、容器 test | WP11 |
| F-REL5 `c8_d3_new_core_health_timeout_rolls_back` | 新 Core 啟動後不 tick | 120 秒內回退；doctor `ReleaseRolledBack` | 卡在新 release | Linux | WP11 |
| F-REL6 `c8_d4_old_db_old_job_harvested_by_new_core` | v5 DB＋舊 Core 啟動的執行中 job；promote 相容的新 Core | job 結束後新 Core 完整 harvest；evidence 接受 | 新 Core 拒收舊 envelope | Linux、容器 | WP11 |
| F-REL7 `c8_d_daemon_crash_mid_switch_resumes_or_rolls_back` | test-support：從 `thala release promote` 寫入 `Requested` 起跑完整 promote 路徑（**不得**預置 DB 狀態），帶需要 migration 的 fixture Core；在 `BackedUp`、`Switched`（migration 提交前、提交後各一案）、`RollingBack`（還原 rename 之前）四類點 kill daemon（C 稿 F-C8-D17 併入；astra r1 #7、#8） | 重啟後依狀態續做或完成回退；`Switched` 兩案依 DB 版本決定是否帶 `--allow-migration`，migration 恰執行一次；結果與未崩潰相同；有還原備份者，`state.db` owner＝core、0600、Core 可寫入（對抗審查 failure-5） | 半切換；還原檔擁有者為 root；`Switched` 重放時合法 migration 被拒 | Linux | WP11 |
| F-REL8 `s17d_7_promotion_rehash_mismatch_refused` | 核准值 X、檔案 sha256 Y；另案切換前一刻以 root 替換檔案 | `Refused`；spawn 前重算也攔下 | 用 Y 啟動 | Linux | WP11 |
| F-REL9 `c8_d_backup_enospc_refuses_promotion` | `/state` 為容量極小的 tmpfs，需要 migration | 備份失敗 → `Refused`；DB 未動 | 無備份就 migrate | 容器 test | WP11 |
| F-REL10 `s17c_9_release_dir_immutable_and_named_by_digest` | install 同一 binary 兩次；中途 kill install；另以 image 內建 release 的首次種入（`release_seed.rs`）做一次（astra r1 #12） | 一個 `build-<id>`；staging 殘留於下次啟動清除；目錄 0555、`thala-core` 0555、`manifest.json` 0444（皆 root）；實際 execve rename 後的 `thala-core --build-info` 成功（Linux root 步驟另以 Core UID 執行一次） | 兩份；半套目錄可被 promote；`thala-core` 缺執行位而 execve 得 EACCES | Linux | WP11 |
| F-REL11 `s17c_9_store_refuses_newer_schema` | v6 DB 以 v5 程式的三個入口開啟 | 全部 `SchemaNewerThanBinary` | 靜默略過 | 共同 | WP2 |
| F-REL12 `s17c_9_daemon_and_cli_never_migrate` | v4 DB；啟動 daemon 與 CLI（daemon 與 CLI 的正式開檔點已由 WP3 遷移到 `open_checked`；astra r4 #1） | `SchemaNeedsMigration`，DB 仍 v4 | daemon 或 CLI 把 DB 升到 v5 | 共同 | WP3（WP2 只驗新入口 `open_checked` 對 v4 DB 回 `SchemaNeedsMigration` 的單元案） |
| F-REL13 `s17c_9_image_builtin_release_adopted_on_image_change` | 以 image A 啟動並 hot-promote X；換 image B | B 的內建 release 經 gate 成為 current；同 image 重啟則保留 X | B 的 daemon 啟動 X | 容器 | WP11 |
| F-REL14 `s17c_9_cli_writes_refused_during_release_switch` | 以 WP3 的 store 入口直接開一列 `ReleaseSwitch` gate（不經 promotion 流程），之後分兩層逐一執行（astra r1 #9、r2 #1）：**store 層**——§13.6 第 30 列的每個入口（`submit_claim`、`insert_spec`、`insert_authorization_version`、`request_answer`、`cancel_claim`、`insert_budget`）與 WP3 的新寫入入口（gate 開關、release 請求、smoke 冪等）各以**有效輸入**呼叫一次（`request_answer` 用有開放問題的 claim、修訂用版本遞增的 spec 與授權、cancel 用未結案 claim）；**CLI 層**——`thala submit`、`submit --revise-spec`、`submit --revise-authorization`、`decide`、`cancel <claim>`、`intake open`、`drain`、`drain --reopen`（含 `--reason host-disk`、`down`），以及唯讀的 `status`、`inspect`、`doctor`、`drain status`；`submit --smoke`（WP12）、`budget api create`（WP7）、`release install`／`promote`／`rollback`／`adopt-image`（WP11）由擁有該 CLI 的包在合併時加入同一個表驅動測試；對照組：同一批有效輸入在 gate 關閉後全部成功 | store 層一律 `StoreError::ReleaseSwitchInProgress`、DB 無新列（含 `answer_requests`、`specs`、`authorization`、`budgets`）；CLI 層寫入命令訊息為「維護中」、退出碼 3（不是「資料庫操作失敗」的 4）；唯讀命令照常；對照組全部成功（證明拒絕來自 gate，不是輸入無效）；`insert_decision`、`request_job_cancel` 不在本表（Core 內部寫入，§5.7）；WP14 開工前核對表內已含 §5.7 列出的全部命令 | 只擋 submit／decide，cancel、`decide` 或兩種修訂成功後被備份還原吃掉；入口錯置（擋 `insert_decision` 而非 `request_answer`）；以無效輸入使命令因其他原因失敗而假綠；拒絕時退出碼 4 | Linux | WP3（WP7、WP11、WP12 補 CLI 案） |
| F-REL15 `v4_database_migrates_to_v5_preserving_rows` | M3 fixture DB | 0005 後列數與內容不變 | 遺失 | 共同 | WP2 |
| F-REL16 `daemon_never_calls_open_path_in_container_paths` | 掃描 daemon、CLI、monitor、installer 原始碼的開檔呼叫；附一個呼叫 `open_path` 的反例檔，以及一個在 `connection.rs` 以外直接呼叫 `rusqlite::Connection::open` 的反例檔（astra r3 #1：維護鎖不可被繞過） | production 路徑只用 `open_checked`／`open_read_only`／`open_for_migration`／`open_for_restore`；`rusqlite::Connection::open*` 只出現在 `connection.rs`；兩個反例都被抓到 | lint 恆綠 | 共同 | WP3（遷移全部呼叫點後、同包最後一步啟用；WP2 不交付本 lint，astra r3 #3） |
| F-REL17 `c8_d_promote_rechecks_digest_after_install_toctou` | install 完成後、promote 前以 root 改寫 `build-<id>/thala-core`（C 稿 F-C8-D11） | promote `Refused`（`Rehashed` 不符）；`current` 不動 | 照常切換 | Linux | WP11 |
| F-REL18 `c8_d_new_core_crashloop_rolls_back_pointer` | 新 Core 啟動即退出（C 稿 F-C8-D15） | 健康期內第 3 次退出即 `RollingBack` → `RolledBack`、doctor `ReleaseRolledBack`；不消耗 M3 的 Core 重啟上限 | 卡在 `CoreRestartsExhausted` | Linux | WP11 |
| F-REL19 `c8_d_rollback_refused_when_previous_cannot_read_schema` | test-support：migration 成功到 v6 後 `release rollback` 到只認 v5 的 release，且無對應備份（C 稿 F-C8-D16） | `Refused`（`release_compat` 第 4 步 `SchemaOlderThanDb`）；DB 不動 | 舊 binary 開新 schema | Linux | WP11 |
| F-REL20 `c8_d2_monitor_wire_mismatch_refused` | manifest `monitor_wire`＝3、daemon＝2（A 稿 §0.5 第 2 點） | `Refused`，原因 `RequiresImageUpgrade([MonitorWire])`；`current` 不動；monitor 照常回覆 | 熱切後 monitor 解 derived view 失敗 | Linux | WP1、WP11 |
| F-REL21 `every_migration_after_0005_declares_schema_compat` | 掃 `migrations/*.sql`；附一個不插 `schema_compat` 的反例檔 | 0005 起每支 migration 都插入自己的一列；反例被抓到 | lint 恆綠 | 共同 | WP2 |
| F-REL22 `s17c_9_release_request_processed_by_daemon_cli_has_no_releases_write` | 以 Core UID 執行 `thala release install`；另案 job UID 嘗試寫 `release_requests` | CLI 只寫請求列、`/releases` 由 daemon 寫入；manifest 由 release-probe UID 取得（`/proc/<pid>/status` 的 Uid＝23012）；job UID 無法開 DB | CLI 直接寫 `/releases`；未核准 binary 以 root 或租約 UID 執行 | Linux root、容器 | WP11 |
| F-REL23 `c8_d3_committed_migration_unhealthy_core_restores_backup_bytes` | test-support：drain 後 promote 帶 0006 的 fixture Core，0006 **成功提交**（DB 為 v6），fixture Core 隨後不 tick（另案：啟動即反覆退出）；備份之後、切換之前以測試輔助寫入一列可辨識資料（對抗審查 coverage-4） | 進 `RollingBack` → `RolledBack`；還原複本在終結改寫前的 sha256 等於備份檔，改寫只觸及該 promotion 列、`ReleaseSwitch` gate 列、一則通知與 `sequence`（以表級 diff 斷言）；`user_version`＝5；備份之後的測試列消失；`state.db` owner＝core、0600、Core 可寫入；前一 release 啟動並重新收取 envelope 中的 job、generation 不增 | 移除還原步驟 → DB 停在 v6、前一 release 依 F4 拒絕開檔；root 複製還原 → owner 斷言轉紅 | Linux、容器 test | WP11 |
| F-REL24 `s17c_9_release_probe_uid_isolated_and_reaped` | candidate-test 租約存在時 install 一個惡意候選：其 `--release-manifest` 嘗試讀該 candidate-test job 的 HOME、對其程序送訊號、以 setsid 留下背景程序、睡過逾時（對抗審查 failure-2） | 讀取與訊號皆 EACCES／EPERM；逾時被 SIGKILL；探測後 release-probe UID 程序數 0（回收迴圈）；請求 `refused`、`/releases` 無新 `build-*`；daemon 重啟時殘留的 probe 程序被回收 | 借用租約 UID 而讀到他 job；殘留程序存活 | Linux root、容器 | WP11 |
| F-REL25 `c8_d3_release_switch_pauses_git_effects_rollback_converges` | test-support：drain 前已有一張 claim 的 ship candidate 核准、Merge 尚未請求；promote 需要 migration 的 fixture Core，新 Core 在健康期內推導出 Merge 後被判不健康並回退（對抗審查 failure-6）。WP11 依 WP9：本案需要真實的 `execute(Merge)`；WP9 自身的 gate 接線以 F-MQ12 驗收（astra r2 #5） | 健康期內 target ref 不動、`execute(Merge)` 呼叫 0 次、ship ref 未被回收、forge 呼叫 0 次；回退還原後前一 Core 執行 Merge，target 恰前進一次、`HeadMerged` 恰一次、claim 收斂到 Done | 健康期內 CAS 成功、回退後重做或誤判 | Linux | WP11 |
| F-REL26 `s17c_9_release_install_rejects_symlinked_or_hardlinked_source` | install 來源 (a) 中間目錄是指向 `/state` 的 symlink；(b) 最後一段是 symlink；(c) 來源是 `nlink == 2` 的硬連結；(d) 正常候選產物（對抗審查 failure-12） | (a)(b)(c) `refused`（`UnsafeSource`）、`/releases` 與 `.staging-*` 無新檔；(d) 照常安裝 | root 複製了 `/state` 的內容進全域可讀的 `/releases` | Linux root、容器 | WP11 |
| F-REL27 `c8_d2_test_support_release_refused_by_release_daemon` | release flavor 的 daemon 收到 `build_flavor=test_support` 的 manifest；另案 test-support daemon 收到同一 manifest（對抗審查 coverage-2） | 前者 `Refused([TestSupportBuild])`、`current` 不動；後者照常判定 | test-support Core 被 promote 進 release 容器 | 共同 | WP1、WP11 |
| F-REL28 `c8_d3_allow_migration_guard_accepts_only_switched_with_verified_backup` | test-support：完整 promote 路徑走到 `Switched` 後以 `--allow-migration` 啟動新 Core；另案分別讓 promotion 狀態為 `Requested`、`WaitingDrain`、`BackedUp`、`Healthy`，或備份 sha256 與 `backup_sha256` 不符、`ReleaseSwitch` 或 `Drain` gate 已關、`active_jobs`＝1、DB 已是 `to` 的 schema（astra r1 #7） | 主案 migration 成功並到 `Healthy`；狀態或條件不符各案 `SchemaNeedsMigration`、DB 不動；DB 已是 `to` 者不 migrate、正常開檔（冪等） | guard 要求 `BackedUp` 使合法 migration 被拒；以預置 `BackedUp` 製造假綠 | Linux | WP2、WP11 |
| F-REL29 `c8_d3_restore_rename_crash_points_converge_to_single_rollback` | test-support：需要 migration 的 promote 在新 Core 不健康後回退；分別在 (a) restore-tmp 終結改寫提交後、rename 之前，(b) rename 之後、fsync 目錄之前，(c) rename 與 fsync 之後、前一 Core 啟動之前 kill daemon 與還原中的 Core（astra r1 #8）。astra r2 #2 加入：(d) 還原程序完成 §9.5 第 (4) c 步（journal 切換、WAL 已由 SQLite 刪除）之後、rename 之前 kill；(e) 不 kill，但測試以 test-support 把 daemon 連線的 `wal_autocheckpoint` 設為 0，並在 `RollingBack` 寫入前保持一條 monitor 連線與一個持有讀取交易的唯讀 CLI 行程；排空前只複製主檔讀出該 promotion 不是 `rolling_back`（證明它只在 WAL）；唯讀行程在 10 秒後釋放；另案唯讀行程持有超過 30 秒。astra r3 #2 加入：(f) 自動回退入口的 guard——以完整 promote 路徑走到 `Healthy`（**不得**預置狀態），停止 daemon（使維護鎖可取得）後，以 `thala-core --restore-from <該 promotion 的備份> --promotion <id>` 直接執行；另以不帶 `--promotion` 的 `thala-core --restore-from` 執行 | (a)～(d) 每案重啟後該 promotion 為 `rolled_back`（reason `restored_from_backup`）、`ReleaseSwitch` gate 已關、`current` 指向 `from`；還原恰完成一次、不重新 promote、不重跑失敗的 migration；(a)(d) 重啟時重做還原（restore-tmp 被覆寫）後收斂到相同結果，(d) 重啟前只讀主檔即得 `rolling_back`；(e) monitor 連線被維護關閉，還原等到唯讀行程釋放（它經 `open_read_only` 持有維護共享鎖）才取得維護排他鎖並完成，結果同上，monitor 重新連線後讀到 `rolled_back`（新檔）；持有超過 30 秒的另案：還原程序非零退出，`state.db` 的 inode 與 WAL 內容不變、promotion 仍為 `rolling_back`，讀者釋放後下一輪完成回退；(f) 兩案皆非零退出，除 restore-tmp 外不建任何檔，`state.db` 的 inode 與內容不變、promotion 仍為 `healthy`；第一案的退出原因是第 (4) b 步的 guard（已取得維護排他鎖之後），不是取不到鎖；第二案在參數解析即被拒（`rolling_back` guard 只屬自動回退入口；手動入口見 F-CTL3） | 依快照內的 requested 列重新 promote；回退做兩次；gate 留著；讀者在線時照樣刪除 WAL 或 rename，(d) 重啟後 promotion 不是 `rolling_back`；還原後 monitor 仍讀舊檔；拿掉自動回退入口的 guard，或 `--restore-from` 缺 `--promotion` 時退化成手動語意 → (f) 照樣還原 | Linux | WP11 |
| F-REL30 `c8_d_backup_vacuum_into_never_overwrites_and_removes_partial` | 以 rusqlite 實際對 v5 DB 執行 `VACUUM INTO`；再以相同目標檔名執行一次；另案目標所在的 tmpfs 在寫入中途滿（SP3 §4） | 第一次成功、內容可讀且列數相同；第二次失敗（`output file already exists`）且既有備份 bytes 不變；ENOSPC 案半成品被刪除、promotion `Refused` | 覆寫既有備份；半成品被當作備份 | Linux | WP11 |
| F-REL31 `c8_d3_business_writes_racing_release_switch_never_lost` | test-support：零 active、有 Ready 的 claim，另一張 claim 帶一個開放問題；以測試鉤子讓 `thala cancel`、`decide`、`submit --revise-spec`、`submit --revise-authorization` 與 `insert_budget`（`budget api create` 的 store 入口；CLI 案由 WP7 補入 F-REL14）的交易分別在 daemon 開 `ReleaseSwitch` gate 的交易之前與之後提交；之後新 Core 不健康而回退（astra r1 #9、r2 #1） | gate 先提交者被拒（CLI 退出 3、無列）；寫入先提交者出現在備份與還原後的 DB；回退後每個回覆成功的寫入都仍存在——已取消的工作不被重新 launch、答案仍在且 Core 之後照常處理、修訂後的 spec 與授權仍是最新版本 | 寫入回覆成功卻在回退後消失；已取消的 claim 被重跑；修訂回覆成功卻在回退後回到舊版本 | Linux | WP11 |
| F-REL32 `c8_d2_compat_combines_drain_and_migration_requirements` | 表驅動（daemon 範圍 5..=6、DB＝5、release schema＝6）：(a) 只有 schema 前進；(b) schema 前進＋`stage_contract` 改變；(c) schema 前進＋執行中 job 的 envelope 不可解碼；(d) schema 不變、只有 `stage_contract` 改變；(e) schema 不變、契約相同；(f) `monitor_wire` 不同＋schema 前進（astra r1 #10） | (a)(b)(c) `DrainThenSwitch{migration: Some((5, 6))}`，promotion 會備份並傳 `--allow-migration`；(d) `DrainThenSwitch{migration: None}`；(e) `HotSwitch`；(f) `RequiresImageUpgrade([MonitorWire])`（第一階段提前回傳） | (b)(c) 回 `migration: None` 而不備份 | 共同 | WP1 |
| F-REL33 `s17c_9_image_return_a_b_a_reevaluates_current` | test-support 以兩個模擬 image 身分 A、B（不同 `image_build_id` 與內建 release）：(a) A 啟動、hot-promote X、同 A 重啟；(b) A → B（同 schema）→ 以同一組 volume 回到 A；(c) A → B（B 的內建 release 為 schema 6、daemon 範圍 5..=6；B 的 image 轉換 promotion 走到 `healthy`）→ 停容器、以 `restore-backup --accept-loss` 還原升級前備份（手動入口；現役 promotion 為 `healthy`，**不得**預置成 `rolling_back`；astra r3 #2）→ 回到 A（daemon 範圍 5..=5）（astra r1 #11） | (a) 沿用 X；(b) 回到 A 時判為 image 轉換，A 的內建 release 經 promotion gate 成為 current、`image_adoptions` 追加 A；(c) 手動還原成功（不因現役 promotion 為 `healthy` 被拒），還原後快照內 B 的 promotion 為 `rolled_back`、最近採用者為 A，但 `current` 仍指向 B 的 release，相容重判不為 `HotSwitch` → 改採 A 的內建 release，daemon 不 spawn B 的 Core；三案 daemon 與 Core 相容 | 回到 A 時沿用 B 的 Core；以「曾見過」判定同一 image；手動還原被 `rolling_back` guard 拒絕（astra r3 #2） | Linux | WP11 |
| F-REL34 `c8_d3_restore_maintenance_lock_blocks_open_before_first_access` | test-support（astra r3 #1）：需要 migration 的 promote 在新 Core 不健康後回退；在 monitor 排空、daemon 關閉自己的連線之後：(a) 一個唯讀 CLI 行程停在 `open_read_only` 的暫停鉤子（已取得維護共享鎖並完成 `Connection::open`，尚未執行第一個 SQL，所以尚未取得任何 SQLite 鎖）；另案停在 `open_checked`（寫入型 CLI，尚未設定 journal 模式）；兩案暫停都超過 30 秒，之後放行；(b) 一條只持有維護共享鎖、沒有任何 SQLite 交易的閒置唯讀連線，持有 10 秒後關閉；(c) 一個 CLI 在還原持有維護排他鎖期間開始開檔（停在等待共享鎖），測試在 rename 之後、釋放鎖之前以 F-REL29 (b) 的切點 kill 還原程序；(d) 獨立情境（不執行 migration 也不還原現役 DB，以保留計畫 §17C.9 與 §9.7「migration 前零 active」契約；astra r4 #2）：經正式 launch 路徑啟動一個長時間執行的 fake job，停止 Core 並關閉 daemon 與 monitor 自有連線後，在 wrapper 與 job 仍存活時嘗試取得維護排他鎖 | (a) 還原每秒以非阻塞方式嘗試維護排他鎖，30 秒內取不到 → 非零退出且未開現役 DB：`state.db` 的 inode、主檔 bytes 與 `-wal` 內容不變，restore-tmp 以外沒有新檔，promotion 仍為 `rolling_back`；放行後該 CLI 讀到的是仍為現役的舊檔並正常結束，沒有建立或刪除任何 sidecar；下一輪回退完成，結果同 F-REL29；(b) 還原等到該連線關閉才取得排他鎖並完成，證明門檻是維護鎖而不是 SQLite 鎖；(c) 排他鎖隨行程死亡釋放，等待中的 CLI 取得共享鎖後開到的是新檔（inode 等於 rename 前的 restore-tmp、讀得 `rolled_back`），daemon 重啟後不重做還原；(d) 立即取得維護排他鎖（不執行 migration 或還原），之後釋放；job、wrapper 與停止前的 Core 子程序都沒有繼承維護鎖的描述元（`/proc/<pid>/fd` 沒有指向 `state.db.maint` 者）；(a)～(c) 維持完整 migration 回退流程 | 以「rename 後持鎖 5 秒」或任何固定等待取代維護鎖 → (a) 放行後在舊 inode 上設 WAL，或建立、刪除新 DB 的 sidecar；入口在第一個 SQL 才取鎖 → (a) 照樣 rename；鎖描述元沒有 close-on-exec → (d) 移除 close-on-exec 後永遠取不到排他鎖；鎖檔隨 DB 一起 rename → (c) 開到舊檔 | Linux | WP11 |
| F-REL35 `s17c_9_every_store_open_entry_takes_maintenance_lock_first` | 表驅動（astra r3 #1、#3）：WAL 模式、無 sidecar 的 v5 DB。第一組：測試先對 `<db>.maint` 取排他鎖，再分別呼叫 `open_checked`（讀、寫）、`open_for_migration`、`open_read_only`、`open_path`（test-support）；第二組：先由各入口開檔，再由測試嘗試非阻塞排他鎖，之後 drop 連線再試；第三組：鎖檔是 symlink 或非一般檔；第四組（Linux root 步驟）：euid 0 的入口在鎖檔不存在時開檔，`state.db` 分別存在、不存在；另驗 `open_for_restore` 拒收非 `<db>.maint` 的描述元 | 第一組：每個入口在 5 秒（`BUSY_TIMEOUT_MS`）內回 `StoreError::MaintenanceInProgress`，且 DB 未被開啟（不出現 `-wal`／`-shm`）；第二組：連線存活期間排他鎖取不到，drop 之後立即取得（先關連線、再釋放鎖）；第三組：`MaintenanceLockInvalid`，symlink 目標不變；第四組：`state.db` 存在時鎖檔建立後即為 `state.db` 的擁有者、0600，不存在時不建立、回 `MaintenanceLockInvalid`；`open_for_restore` 拒收 | 某入口先開 DB 再取鎖；連線關閉前鎖已釋放；跟隨 symlink；root 建出 root 擁有的鎖檔使 Core 開不了 | 共同（第三、四組限 Linux） | WP2（WP3 補 `open_read_only`、`open_path` 案） |


### 9.9 SQLite 寫入者分工（A 稿 §5.1 移植；C 稿 §5.4 併入；評審一 blocker J1-B2 的處置）

| 表 | Core | daemon | `thala` CLI（Core UID） | `thala-core --init`／`--allow-migration`／`--restore-from` | monitor |
|---|---|---|---|---|---|
| `budgets` | pi API budget 的冪等建立（啟動時，§7.5） | — | submit（claim）、`budget api create`（api） | — | — |
| `budget_ledger` | Estimate／Reserve（dispatch）、Usage／Settle／Release（harvest、supersede） | Bind（launch） | — | — | — |
| `job_usage`、`job_selection_traces`、`job_api_reservations` | dispatch 或 harvest 交易內 | — | — | — | — |
| `subscription_reservations` | dispatch（建立）、harvest／supersede（釋放） | — | — | — | — |
| `uid_leases`、`credential_grants` | — | launch 交易、`processes_cleared_seq`（UID 歸零，astra r1 #3）、收取後撤銷與釋放、重啟對帳 | — | — | — |
| `release_requests` | — | 寫處理結果 | 建立 | `thala volume restore-backup`（手動還原）：只在 restore-tmp 內插入一列已處理的 `manual_restore` 紀錄（§9.5；astra r3 #2） | — |
| `release_records`、`release_promotions`、`image_builtin_releases`、`image_adoptions` | — | 全部 | — | `--restore-from`（自動回退）：只在 restore-tmp 內把該 promotion 寫成 `rolled_back`（§9.5；astra r1 #8）；`thala volume restore-backup`（手動還原，同一函式）：在 restore-tmp 內把快照中全部未終結的 promotion 寫成 `rolled_back`（astra r3 #2） | — |
| `dispatch_gates` | — | `DiskCritical`、`ReleaseSwitch`、`DockerApiReachable` 開關；`Drain` 自動關閉（含 origin＝down 者） | `drain`、`drain --reopen`、`intake open`；`drain --reason host-disk`／`--reopen --reason host-disk`（`HostDiskLow`，由 `thala-ctl disk-guard` 呼叫）；`drain --reason down`／`--reopen --reason down`（由 `thala-ctl down` 呼叫）；`ReleaseSwitch` 開啟時以上全部被拒（D-27） | `IntakeClosed`（`--init`，與 schema 同一交易）；`--restore-from`／`thala volume restore-backup`：關閉 restore-tmp 內的 `ReleaseSwitch` 列 | — |
| `merge_intents`、`ship_refs` | `merge_intents`（Merge，CAS 前）；`ship_refs` 建立（FormShipCandidate 同交易） | `ship_refs.recycled_seq`（worktree 對帳 `cleanup_closed_claim_refs`，唯一的 ship ref 刪除者，§10.4；對抗審查 coverage-3） | — | — | — |
| `forge_refresh_requests` | 建立（dependency、periodic） | 標記服務結果 | 建立（manual，`refresh --forge`） | — | — |
| `forge_etags`、`forge_api_windows` | — | forge worker（`requests` 在 spawn `gh` 之前遞增並提交，D-30） | — | — | — |
| `snapshots` | SkillList、GitTargetTip、Quota（harvest）、AgentCapability（到期重盤） | AgentCapability（啟動與週期盤點）、PullRequest／ProviderStatus（forge worker） | `refresh --agents`、`refresh --skills` | — | — |
| `volume_identity` | — | — | — | 唯一寫入者（`--init`，與 schema 同一交易，D-25） | — |
| `refresh_freshness` | — | 全部 | — | — | — |
| `schema_compat`、`user_version` | — | — | — | 唯一升版者 | — |
| 其他 M1～M3 表 | 沿用 m3 §5.4 | 沿用 | 沿用 | — | — |

- monitor 一律 `open_read_only`，不寫任何表（L1420）；回退還原期間由 daemon 以維護旗標暫停服務並關閉全部連線，還原完成後的新連線開新檔（§9.5 第 (0) 步；§13.6 第 32 列；astra r2 #2）；monitor 的唯讀連線同樣持有維護共享鎖（§9.7；astra r3 #1）。
- **與 L1868 的關係**（Z34）：daemon 寫 PullRequest／ProviderStatus snapshot，與 M3 已有的「daemon 寫 AgentCapability snapshot」同類，屬外部觀測 I/O；「哪張 claim 需要哪個 PR 觀測」由 Core 依推導寫 `forge_refresh_requests`，daemon 不推導、不選模、不決定 workflow。token 只在 daemon 讀檔後交給 forge UID 子程序的環境（§10.5）。
- **檔案擁有權**：`github.rs`、`thala-fake-gh` 歸 WP10；`forge_*` 表的 store 入口歸 WP3（§13.4）。

---
## 10. live merge queue CAS、V8、GitHub conditional refresh、external API budget、C5／C6 容器內重驗（S7、S8、X1 的 C5／C6、X8）

### 10.1 本機 Merge 執行者（E1、E4；O-05；L1068–1070）
- 位置：thala-git 的 `execute(Merge)`（取代 `crates/thala-git/src/operation.rs:26`～`:31` 對 Merge 回 `m2-not-implemented`；`CreatePullRequest`、`CloseIssue`、`Archive` 維持原狀）。
- 前置驗證與意圖（驗證在受管 repo `/git` 內、交易外執行，m3 §7.10；意圖另以獨立交易寫入）：
  1. ship ref `refs/thala/ship/<claim>/<ship_candidate>`（由 FormShipCandidate 建立，`crates/thala-git/src/operation.rs:820`）存在並解析為 commit C；不存在 → `Failed{ExpectedSourceMissing}`（推導依 M1 重建 ship candidate）。
  2. `tree(C)` 等於 `expected_result`（`ResultTree`）；parent topology 符合 strategy：MergeCommit＝[target, source]、Squash／Rebase＝[target]（與 FormShipCandidate 的 `commit_tree` 參數一致，`operation.rs` 的 parents 規則）。不符 → `Failed{ProviderRejected{code:"ship-ref-mismatch"}}`，**不前進 target**。容器模式下共用 store 的每個物件都由 Core 寫入或經 `index-pack --strict` 由內容重算名稱後匯入（§8.5），所以 tree id 相等即內容相等；Local 部署沿用 M3 的威脅模型 A。
  3. **寫意圖**（D-15；A 稿 §0.5 第 5 點、§10.2）：CAS 之前以獨立交易寫 `merge_intents`（`MergeIntentRecord`：planned commit＝C、planned tree＝`tree(C)`、expected old＝`expected_target.commit`、strategy）；已存在即沿用，不重算。ship ref 之後即使被回收或改寫，重做時仍以 intent 為準。
- 動作：先查 target history 是否已含 planned commit（是 → 視為 CAS 已成功，直接回 `Succeeded`，不再 update-ref；這讓重做冪等）；否則 `update_ref_cas("refs/heads/<target>", C, Some(expected_target.commit))`（`crates/thala-git/src/refs.rs:82`；git `update-ref <ref> <new> <old>` 在 ref lock 下比對舊值，L1070「受保護 ref update」）。
  - `Ok(true)` → `Succeeded{receipt: Some(MergeReceipt{commit: C, tree: tree(C), strategy_used: strategy})}`。receipt 即本機 merge 產生的 commit（L2852）。
  - `Ok(false)` → `Failed{ExpectedTargetMismatch{actual}}`（C7-B；L362）。
  - 命令錯誤且事後無法確定 ref 狀態 → `Err(OutcomeUnknown)`：呼叫端不寫結果，下一 tick 以 `reconcile_merge` 的 receipt 遺失路徑查證（m1 §9.4 L1636）。
- 結果寫回與 ship ref 登記在同一 store 交易（`record_git_operation_result`，`crates/thala-store/src/write.rs:3637`）；FormShipCandidate 成功時同交易寫 `ship_refs`。
- **`ReleaseSwitch` 期間不執行**（D-27）：Core 在呼叫 `execute` 前檢查 `git_effects_allowed`，gate 未關閉時 Merge 與其他有外部效果的操作保持 requested、不寫結果（F-REL25）。
- **crash point**（test-support，`crates/thala-daemon/src/crash_point.rs`）：沿用 `GitAfterRefUpdateBeforeResult`（`:24`），新增 `GitMergeAfterIntentBeforeCas`（F-MQ10）。
- **strategy**：沿用現行 FormShipCandidate 的 parent 規則（`crates/thala-git/src/operation.rs:812`～`:813`：MergeCommit＝[target, source]，Squash 與 Rebase＝[target]）；A 稿的「Rebase 一律不支援」與程式不符，不採用（N-6）。
- 不做：遠端 push、PR merge API、平台 auto-merge（L1070「禁止無條件平台 auto-merge」）。

### 10.2 `HeadMerged` 的產生（E1）
next_step 的推導已在每 tick 呼叫 `reconcile_merge`（`crates/thala-domain/src/next_step.rs` 的 `reconciled.merge_reconciliation`，`crates/thala-domain/src/git_operation.rs:153`），但全 repo 沒有 `HeadMerged` 的產生者（grep 僅 reducer 與 store 錯誤型別）。M4 在 **Core 端**（不改 M1）：admit 交易內，若本 tick 的 `merge_reconciliation` 為 `Done` 或 `ReceiptMissingRecovered` 且 `queue_event_after_merge` 回 `Some(HeadMerged{claim, ready_seq})`，就以 `merge_queue::apply_event` 套用；head 不符時 store 回 `MergeQueueHeadMismatch`（`crates/thala-store/src/connection.rs:63`），Core 記 diagnostic、不中止 tick。之後 claim 依 M1 的 closing 路徑 Close，`ClaimClosed` 再次移除為 no-op。

### 10.3 V8 兩步對帳的 live 情境（E2；L1072；Z6）
沿用 M1 `reconcile_merge` 的五種結果與處置（m1 §9.5 L1639）。M4 只提供 live 輸入（真 git history port）並以 fixture repo 證明兩個驗收情境：
- **合入成功後、讀回前外部 target 前進**：fixture 在 CAS 成功後、Core 下一 tick 前，以另一 writer（Core UID 的測試輔助）在 target 上追加 commit → `relation_to_tip` 為 Ancestor → Done（`v8_r1_live_external_advance_after_merge_still_done`）。
- **合入成功但回應或 DB 紀錄遺失**：以 crash point `GitAfterRefUpdateBeforeResult`（m3 §7.10 已有，K7）在 CAS 成功後、寫結果前 kill Core → 重啟後 `find_by_expected_result`（`crates/thala-git/src/history.rs:309`）找回 → `ReceiptMissingRecovered`，`execute` 呼叫次數＝1（`v8_r2_live_receipt_lost_recovered_without_remerge`）。
- `TreeMismatch`／`StrategyMismatch`：本機 Merge 以 ship ref commit 直接前進 target，結構上不會發生；以注入（外部把 target 改成同 parent 不同 tree 的 commit 並偽造 receipt）驗證處置為 Ask(MergeResultMismatch)，不得 done（`v8_live_tree_mismatch_never_done`）。

### 10.4 Done 劇本、ship ref 回收、repo id（E3、E5、K1；O-09）
- **development 到 Done**（E3，fixture repo，fake harness）：submit → plan → build → verify（gate，candidate-test 池）→ review → `thala decide` final approval → FormShipCandidate → integration gate → Merge（本機 CAS）→ V8 Done → `HeadMerged` → Close → Cleanup Zero（含 ship ref）。`e0_development_claim_reaches_done_via_local_merge` 在 Linux 與容器各跑一次。Archive：計畫未定義，不做。
- **ship ref 回收**（E5；對抗審查 coverage-3）：**M3 已有唯一的刪除者**——daemon 每輪的 worktree 對帳（`worktree_reconcile`，`crates/thala-daemon/src/worktree.rs:1290`；呼叫點 `crates/thala-daemon/src/bin/thala-daemon.rs:270`、`:416`）內的 `cleanup_closed_claim_refs`（`worktree.rs:1987`）對 `closure_kind IS NOT NULL` 且 worktree 紀錄皆已刪除的 claim，刪除 `refs/thala/ship/<claim>/*`（`:2040`），經 `delete_ref_if_present`（`:2055`）以 `update-ref -d <ref> <old>` 帶舊值；失敗進 doctor `TemporaryRefResidual`、下一輪重試。M4 **只擴充這個函式**，不在 Core 另設刪除者（兩個刪除者會對同一 ref 競態，且既有路徑不記帳）：(1) 刪除成功，或發現 ref 已不存在而 `ship_refs.recycled_seq IS NULL` → 寫 `recycled_seq`（先刪 ref 後記帳；兩步之間崩潰由下一輪的「ref 不存在＋未記帳」補記，冪等）；(2) `ReleaseSwitch` 未關閉時只報告不刪（D-27）。§17F.3 L1691 明列 ship candidate 工作 ref 屬結案清除的暫存 ref；Cleanup Zero 的「暫存 ref 數」把它計入（`s17f_6_cleanup_zero_includes_ship_refs_after_done`）。不新增 `GitOperationKind`。
- **與 merge intent 的先後**：刪除只發生在 claim 結案之後；Merge 的 `merge_intents` 在 CAS 之前已持久化（§10.1 第 3 步），Done 的對帳以 `find_by_expected_result`（`crates/thala-git/src/history.rs:309`）依 expected result tree 查 target history，不讀 ship ref，所以回收不影響已結案 claim 的 V8 重查（F-MQ11）。claim 未結案時 ship ref 不會被這個刪除者動到；F-MQ10 的「期間 ship ref 被回收」是注入外部刪除，用來證明 intent 不依賴 ship ref。
- **repo id**（O-09）：`DaemonConfig.repo_id`；submit 時 `claim.repo` ≠ `repo_id` → 拒絕（CLI 退出碼 2、不寫列）；Core 的 `sync_target_tip`（`crates/thala-daemon/src/core_loop.rs:2311`）對不符的 claim 不讀 tip、記 diagnostic。不做多 repo 並行（N1）。

### 10.5 GitHub conditional refresh（H1；D-4；Z30、Z31；L2467）
- **分工**：Core 只決定「誰需要什麼」：每 tick 以 `forge_refresh_needed(facts, trace)` 找出推導正在等待 PR 觀測的 claim（spec 含 `VerificationKind::GitSnapshot{kind: PullRequest}` 的驗收標準且目前為 Missing，或 ship 規則需要 PR 狀態），把 key 寫成 `forge_refresh_requests(reason='dependency')`；同 key 未服務的請求合併。daemon 的 forge worker（WP0b 預留的 `github.rs` 掛點）每輪取請求、經 `forge_refresh_verdict` 檢查 budget 與 backoff 後，**先在同一 store 交易內把本視窗的 `forge_api_windows.requests` 加 1 並提交**（D-30；astra r1 #15），再以 forge UID 執行 `gh api`（T-08 的 CLI 選型不變）；回應寫 snapshot、`forge_etags`，並只更新 `forge_api_windows` 的 `not_modified`／`rate_limited`／`consecutive_failures`／backoff，不再補 `requests`。已遞增的額度即使請求結果未知（崩潰、逾時）也不退回，重啟後以計數為準，所以反覆在「送出後、入帳前」崩潰也不會突破上限。
- **conditional request**：有 ETag 就帶 `If-None-Match`；304 → 不改 snapshot、只更新 `fetched_unix`；200 → 解析驗證後寫 `SnapshotBody::PullRequest`（`crates/thala-domain/src/snapshot.rs:13`）或 `ProviderStatus`（`:16`）。304 是否不計入 GitHub 的 primary rate limit：外部事實、未查證；Thala 自己的 budget **一律計入**（保守），所以結論不依賴這個外部事實。
- **incremental**：只刷新被請求的 key；`Periodic` 只刷新 `provider:github`（每 `periodic_secs`，預設 900）與目前仍被非終態 claim 引用的 key（每 3600 秒；m4-wp10-r2-rulings (b)、m4-wp10-r3-rulings (a)），不全量掃描 repo。
- **dependency scope**（C6）：forge 降級只讓「正在等 PR 觀測」的 claim 停在 Waiting（`Missing` 驗收標準自然不滿足）；其他 claim、monitor、query 不受影響。
- **Monitor 只查 local SQLite**：monitor 的每個連線用 `open_read_only`（`crates/thala-daemon/src/monitor/server.rs:207`）；monitor 模組不得引用 forge 模組（lint `x8_monitor_module_does_not_reference_forge_lint`）；CLI 的 `status`／`inspect` 也不觸發 refresh（只有 `thala refresh --forge` 寫 `Manual` 請求）。
- **Z30 的後果（重要限制）**：PullRequest snapshot 只歸屬於有成功 `CreatePullRequest` 的 claim（`crates/thala-store/src/facts.rs:2191`）；O-05 預設下 M4 不建立 PR，所以 **M4 的 production 環境沒有任何 claim 會依賴 PR 觀測**，forge worker 實際只刷新 `provider:github`。X8 與 C6 的 GitHub 部分以 test-support fixture 入口插入「已成功的 `CreatePullRequest`」來建立依賴關係（沿用 m3 §5.6 的 fixture 專用入口 cfg gate）。真實消費者要等 PR 流程上線（O-21）。
- **token**：唯讀 fine-grained token（O-06），放在憑證來源目錄 `forge/token`；daemon 讀檔後只交給 `gh` 子程序的環境（`GH_TOKEN`），不寫任何檔、不給 Core（Z31）。token 不存在 → forge worker 停用、doctor `ForgeDegraded`、依賴 PR 的 claim 停在 Waiting。

### 10.6 external API budget 與 backoff（H2；O-06）
- **budget**：每小時視窗 `hourly_request_limit`（預設 1000），所有請求皆計（含 304、失敗），且在 spawn `gh` 之前計入（§10.5；D-30）。用完 → `BudgetExhausted{until: 視窗結束}`、doctor `ForgeBudgetExhausted`；只有等待中的請求延後。
- **backoff**（`forge_budget_after`）：403／429 帶 `retry-after` → 照用；帶 rate-limit reset 時間 → 等到 reset；都沒有 → 60 秒起、每次失敗加倍、上限 3600 秒（GitHub secondary rate limit 建議至少等 1 分鐘：外部事實、未查證；60 秒下限為保守值）。`Transport` 與 `Malformed` 也計入連續失敗。成功一次即歸零。
- **壞回應**：`Malformed` 不寫 snapshot；若既有 snapshot 列本身損壞，走 m3 的 `isolate_snapshot` → doctor `SnapshotIsolated`，推導以前一筆有效值或 unknown 繼續（L256「壞 observation 要 quarantine」，m3 F-C6-3）。

### 10.7 C5 與 C6 execution subset 的容器內重驗（X1；F6；O-04；O-20）
- **C5**（L241–250）：(1) 以 release image、fake harness 在 CI container job 跑 `crates/thala-daemon/tests/c5.rs` 全套（`c5_container_suite_fake_harness`）；(2) 編排者本機以真實 codex、claude 在容器內（UID 分離）各跑至少一個真實 job，observed model＝selected（`c5_container_real_codex_claude_observed_equals_selected`）——同時重做 E4 的 skill 交付證據（exit §5），因為 M3 證據是同 UID、非容器、codex 0.161.0（G-12、O-12）；(3) pi：fake 版 F-PI8，真實版依 O-01；(4) agy：不派工，C5 不適用（記入出關報告）。codex 的 observed model 取 rollout 檔、prompt 經 stdin 等 M3 暫定（exit §7 第 2、3 項）沿用並在容器內重驗（O-20）。
- **C6 execution subset**（L256 原文情境全做）：三張 claim 同時存在——A 依賴 GitHub observation（fixture 關聯 PR）、B 本機 verify-only（gate）、C 另一 executor（claude）的 review；四種注入：

| fixture | 注入 | 期望（只有依賴者受影響） | 反例 | 平台 | WP |
|---|---|---|---|---|---|
| F-C6S1 `c6_subset_github_429_waits_only_dependent_claim` | fake gh 回 429＋retry-after | A Waiting；B、C 完成；monitor 查詢 p95 不超過同一個 daemon 基準的 2 倍，或低於 40 毫秒；backoff 依 retry-after | 全域 freeze | 容器 | WP10 |
| F-C6S2 `c6_subset_github_403_backoff_monitor_responsive` | fake gh 連續 403 無 reset | backoff 60→120→240；A Waiting；其他照常 | 每 tick 重打 | 容器 | WP10 |
| F-C6S3 `c6_subset_executor_config_corruption_in_container` | codex fake 回 ConfigInvalid | 沿用 m3 F-C6-1 的期望，在容器內成立 | — | 容器 | WP14 |
| F-C6S4 `c6_subset_malformed_pr_observation_isolated` | fake gh 回不可解析 JSON；另案直接插入壞 PR snapshot 列 | 前者不寫、後者 isolate；每張 claim 下一步非空 | projection crash | 容器 | WP10 |
| F-C6S5 `c6_subset_timeout_classified_in_container` | harness sleep 超過 timeout | `Timeout`，不被分成 Unknown | 誤判 | 容器 | WP14 |

### 10.8 fixture（merge queue 與 forge）

| fixture | 輸入 | 期望 | 反例 | 平台 | WP |
|---|---|---|---|---|---|
| F-MQ1 `c7_b_live_target_moves_after_approval_cas_fails_and_rebinds` | ship candidate D1 對 T1 通過 integration 並核准；merge 前外部把 target 推到 T2 | Merge `Failed{ExpectedTargetMismatch{T2}}`；target 不變；下一步重建 D2＝merge(T2,B) 並重跑依賴 base 的 evidence；ship 綁定改為 D2／T2（L360–366） | 以舊綠燈 merge | Linux | WP9 |
| F-MQ2 `c7_c_live_strategy_parity_merged_tree_equals_tested` | 三種 strategy 各一 | merged commit＝ship ref commit；tree＝受測 tree；strategy_used＝ship 的 strategy | 偷改成 squash | Linux | WP9 |
| F-MQ3 `v8_r1_live_external_advance_after_merge_still_done` | §10.3 第一情境 | Done | 判 TreeMismatch | Linux | WP9 |
| F-MQ4 `v8_r2_live_receipt_lost_recovered_without_remerge` | §10.3 第二情境 | `ReceiptMissingRecovered`；execute 次數 1 | 重做 merge | Linux | WP9 |
| F-MQ5 `v8_live_tree_mismatch_never_done` | §10.3 注入 | Ask(MergeResultMismatch)；不 done | done | Linux | WP9 |
| F-MQ6 `s12a_head_merged_advances_queue_next_claim_reevaluates` | A、B 同時 ready；A merge | `HeadMerged` 套用；B 成為 head 並依新 tip 重建 ship candidate；C 不搶 | queue 卡在 A | Linux | WP9 |
| F-MQ7 `e0_development_claim_reaches_done_via_local_merge` | §10.4 劇本 | Done、Cleanup Zero（含 ship ref） | 停在 Merge | Linux、容器 | WP9 |
| F-MQ8 `s17f_6_cleanup_zero_includes_ship_refs_after_done` | done 與 reject 各一；另案在刪 ref 後、寫帳前 kill daemon（對抗審查 coverage-3） | 該 claim 的 ship ref 數 0；**每個被刪的 ref 恰對應一列 `recycled_seq`**；kill 案重啟後補記、不重刪；Core 端沒有任何 ship ref 刪除呼叫 | ship ref 殘留；只刪 ref 不記帳（拿掉記帳即紅——既有 sweep 本來就會刪 ref，只驗 ref 數 0 是假綠） | Linux | WP9 |
| F-MQ11 `s7_ship_ref_recycle_after_close_keeps_merge_reconcile_by_expected_result` | claim Done（`merge_intents` 已存在）後 ship ref 被 daemon 回收；之後以該 Merge 的 `ExpectedResult` 與 live history port 直接呼叫 M1 `reconcile_merge`，一案帶原 receipt、一案不帶 receipt（模擬遺失） | 帶 receipt → Done；不帶 → `find_by_expected_result` 仍找到 merge commit、結果 `ReceiptMissingRecovered`；兩案都不讀 ship ref、`execute` 呼叫 0 次；`recycled_seq` 已寫 | 回收後對帳失敗或要求重做 merge | Linux | WP9 |
| F-MQ9 `s12a_claim_repo_mismatch_fail_closed` | `claim.repo` ≠ `repo_id` | submit 拒絕、不寫列 | 對錯的 repo 讀 tip | 共同 | WP9 |
| F-MQ10 `s7_merge_intent_reused_after_kill_before_cas` | 在 `GitMergeAfterIntentBeforeCas` 切點 kill Core；另案在 CAS 成功後、寫結果前 kill（`GitAfterRefUpdateBeforeResult`），且期間 ship ref 被回收（A 稿 F-MRG2） | 重啟後沿用同一 planned commit；history 已含 planned commit 時不再 update-ref；`execute(Merge)` 實際 update-ref 恰一次；`HeadMerged` 恰一次 | 產生第二個 merge commit；以回收後的 ship ref 重算 | Linux | WP9 |
| F-MQ12 `s7_release_switch_gate_holds_git_effects_until_closed` | 以 WP3 的 store 入口直接開一列 `ReleaseSwitch` gate（不經 promotion 流程）；一張 claim 的 ship candidate 已核准、Core 推導出 Merge；另一張已結案 claim 有待回收的 ship ref；之後關閉 gate（astra r2 #5） | gate 開啟期間 `execute(Merge)` 與其他有外部效果的 GitOperation 呼叫 0 次、操作保持 requested、target ref 不動；`cleanup_closed_claim_refs` 只報告、ship ref 未刪、無 `recycled_seq`；gate 關閉後 Merge 恰執行一次、claim 收斂到 Done、ship ref 恰回收一次 | gate 開啟期間照常 CAS 或刪 ref；gate 關閉後不恢復 | Linux | WP9 |
| F-GH1 `x8_monitor_queries_never_call_forge` | 依賴 PR 的 claim 存在；連續 1000 次 status／inspect／events 查詢 | fake gh 呼叫次數只來自 forge worker 的排程（與查詢次數無關）；`forge_api_windows.requests` 不隨查詢增加 | 查詢觸發 refresh | Linux、容器 | WP10 |
| F-GH2 `x8_conditional_refresh_304_reuses_snapshot` | 第二次刷新 fake gh 回 304 | snapshot 不變、ETag 沿用、budget 計 1 | 重寫 snapshot 或不帶 ETag | 共同 | WP10 |
| F-GH3 `x8_forge_budget_exhausted_defers_only_dependent` | limit 3、5 個依賴請求 | 前 3 個服務、其餘延到下個視窗；非依賴 claim 不受影響；doctor `ForgeBudgetExhausted` | 超出 limit | 共同 | WP10 |
| F-GH4 `x8_monitor_module_does_not_reference_forge_lint` | 掃描 monitor 模組原始碼；反例檔 | 無 forge 引用；反例檔被抓到 | lint 恆綠 | 共同 | WP10 |
| F-GH5 `x8_backoff_honors_retry_after_and_reset` | 表驅動：retry-after、reset、兩者皆無 | 依 §10.6 | 固定間隔重試 | 共同 | WP1 |
| F-GH6 `x8_token_only_in_forge_subprocess_env` | 檢查 Core 環境、SQLite、log、forge 子程序環境 | 只有子程序環境有 token | Core 可讀 token | Linux root | WP10 |
| F-GH7 `x8_no_token_degrades_only_dependent` | 無 token 檔 | forge 停用、doctor `ForgeDegraded`、依賴者 Waiting | daemon 失敗 | 共同 | WP10 |
| F-GH8 `x8_dependency_scope_only_waiting_claims_requested` | 三張 claim，只有一張有 PR 驗收標準且 Missing | 只產生該 claim 的 key | 全部 claim 都請求 | 共同 | WP1 |
| F-GH9 `x8_refresh_requests_coalesce_per_key` | 同 key 連續 10 tick 請求 | 只有一筆未服務請求 | 堆積 | 共同 | WP3 |
| F-GH10 `x8_forge_request_counted_before_spawn_survives_crash` | `hourly_request_limit`＝5；fake gh 把每次被呼叫寫入觀測紀錄；以 test-support crash point 在 `gh` 返回後、結果入帳前殺 daemon，同一視窗內反覆重啟 10 次（astra r1 #15） | fake gh 的觀測次數 ≤ 5；`forge_api_windows.requests` ≥ 觀測次數；額度用完後只有等待中的請求延後、doctor `ForgeBudgetExhausted` | 回應後才計數 → 每次重啟重送，觀測次數超過上限 | Linux | WP10 |

---
## 11. C9 replacement installer 與 fence；doctor、磁碟與 retention（S9、S10、X9）

### 11.1 C9 installer（G1、G2；O-03；L2339–2421；Z1、Z22；D-10）

**形式**：host 端 bin `thala-installer`（`crates/thala-daemon/src/bin/thala-installer.rs`，程式邏輯在 `installer.rs`）。它不在 Thala 容器內執行：停止 legacy 屬 host 動作，第 12～16 步需要 docker（host 腳本）；容器內 Thala 不碰 docker（N4）。 操作者入口是 `thala-ctl replace …`（§3.5，薄包裝）；子命令：`thala-installer run --legacy fixture --legacy-root <dir> [--dry-run]`、`resume --recover`、`abort`、`status`。host 端取得方式：`thala-ctl build` 時從 image 抽出 `/opt/thala/bin/thala-installer` 到 `$THALA_HOST_ROOT/bin/`（與 image 同版本，不在 host 另行編譯）。release flavor 抽出的 installer 不含任何 legacy adapter，`run --legacy fixture` 以退出碼 2 拒絕（F-C9-12、F-IMG9）；M4 的 C9 fixture 執行需要 test-support 的 installer（`FixtureLegacy` 只存在於 test-support build），CI 與編排者本機以 `cargo build --features test-support --bin thala-installer` 或自 ci-test image 抽出取得，出關報告標明 installer 的 flavor（D-28）。

**legacy 對象**（O-03）：M4 只編譯 `FixtureLegacy` adapter（`pub(crate)`；naming lint 的 Rust 掃描正規式 `\bpub\s+(?:struct|enum|trait)` 不匹配 `pub(crate)`，`crates/thala-domain/tests/naming_lint.rs:61`～`:62`，日後若改 pub 必須改用白名單後綴；評審一 blocker J1-B6）。它驅動 test-support bin `thala-fake-legacy`：一個可程式化的假 legacy，狀態目錄（JSON 檔當 authority，claim 狀態 running／waiting／blocked／done／reject、attempt、未對帳 effect）、三種 intake／mutation surface **全部以檔案實作**（intake 目錄投遞、控制命令檔、scheduler 定時寫入；不用 Unix socket，Codex 沙箱可跑——A 稿 §13.3 WP12，評審三 blocker J3-B2）、一個 writer 程序、一個會自動重啟 writer 的 supervisor；每個 surface 與 writer 在寫入前於同一檔案鎖內檢查 fence 檔，並提供「不落地的探測」模式供第 3 步使用。cortex adapter 屬 M6（L2234、L2250），**不存在於 M4 的任何 build**——因此 M4 的 installer 物理上不可能刪除真實 cortex 資料（no-archive 裁決，L376、L2341）。`FixtureLegacy` 所有刪除限制在 adapter 宣告的根目錄內（越界 → `InstallerError::OutsideRoot`）。

**journal**：host 端 `$THALA_INSTALLER_STATE/journal.json`（原子寫，每步「先寫將做什麼、做完寫結果」），內容為 `InstallerRunRecord`。不放進任何 SQLite：legacy 的會被刪、Thala 的會在第 13 步初始化。**lock**（D-21；C 稿 §11.4）：對 `$THALA_INSTALLER_STATE/installer.lock` 取 `flock`（互斥由 kernel 保證，行程結束自動釋放），取得後寫入 `InstallerLockRecord`（pid、start time、nonce、run id）。重跑時若 journal 有未完成 run 且其持有者已死（pid 不存在或 start time 不符）→ 一般 `run` 以 `LockHolderDead` 停止並提示；`resume --recover` 開新 run id（`recovered_from` 指向前一 run）接手，**前一 run 的檢查結果不算數**：第 10 步尚未開始者從第 2 步重新 fence、重新掃描；第 10 步已開始者先重驗第 2、3、9 步與第 7 步的四個 0，全部仍成立才續做冪等刪除，任一不成立 → Stop（L2392）。第 11 步已記 `AbsenceVerified{absent: true}` 者，legacy 已不存在、沒有可 fence 或可掃描的對象，改為只重驗第 11 步（仍不存在）後，從第 12 步的第一個未完成子步續做；重驗發現 legacy 又出現 → Stop（D-29；對抗審查 failure-11）。第 12 步已完成者從第一個未記完成的步驟（13～17）續做；第 13 步的 claims 驗證與第 15 步的提交依上表的 smoke 身分規則冪等（astra r1 #14）。

**十七步**（§19.1 L2366～L2388；`installer_next` 純狀態機；任何「Stop」都保留全部 legacy 資料並維持 fence，不自動解除；「對應 X9 節點」欄採 A 稿 §11.2 的標法）：

| 步 | 動作 | 失敗語意 | 對應 X9 節點 |
|---|---|---|---|
| 1 | `flock` 取得 lock；讀 journal，若有未完成 run 則續做 | 已被持有 → Stop(`LockHeld`) | — |
| 2 | 建立 legacy admission／write fence（`FenceEvent::Establish`） | 失敗 → Stop | fence |
| 3 | 對**每個**已知 surface 做寫入探測，必須被拒 | 任一 surface 接受寫入 → Stop(`FenceIneffective{surface}`)（L2368） | fence |
| 4 | 停止並停用 intake、scheduler、daemon、control endpoint | 失敗 → Stop | stop legacy |
| 5 | 等 shutdown 確認（程序消失、pidfile 消失、endpoint 不可連） | 逾時 → Stop(`ShutdownNotAcknowledged`) | stop legacy |
| 6 | 從權威儲存**再次**列舉 legacy state（post-shutdown 第二次 authority scan） | 讀取失敗 → Stop | second scan |
| 7 | 驗證 non-terminal claims＝0（只有 done／reject 算 terminal，L2421）、active／pending attempts＝0、pending／未對帳 effects＝0、legacy 程序／writer＝0 | 任一非 0 → 第 8 步 | 四個 0 |
| 8 | `StopIfAnyFailed`：**條件分支**（L2377～L2379）——第 2～7 步任一檢查失敗 → 保留全部 legacy state／workspace、停止 replacement（寫對應的 `InstallerStopReason`，不進第 9、10 步）；全部通過 → 直接進第 9 步 | 不是必經的保留動作（評審一 blocker J1-B3、J1-C2） | — |
| 9 | 驗證沒有 writer 能自動重啟：`writers_can_restart` 全為 false，且觀察窗＝max(2 × adapter 宣告的 `restart_period_secs`, 30 秒) 內無新 legacy 程序（T-27，編排者暫定；fixture 的週期為 1 秒，評審一 blocker J1-B4） | 可重啟或觀察窗內出現新程序 → Stop(`WriterCanRestart`) | no writer |
| 10 | journal 先寫 `deletion_started=true`，再刪 legacy runtime／state／config／workspace（冪等） | 中途崩潰 → `resume --recover` 時**先重驗第 2、3、9 步與第 7 步的四個 0**，全部仍成立才繼續刪；任一不成立 → Stop（不得「已經刪了一半就硬刪完」） | delete |
| 11 | 驗證刪除完成 | 未刪淨 → Stop(`AbsenceNotVerified`) | — |
| 12 | 安裝（子狀態記於 `InstallProgressRecord`，每完成一項先寫 journal；D-29）：**12a** `InstallTargetPort::install`：`thala-ctl up --fresh --intake-closed --installer-run <run id>`（續做時改 `--resume-fresh`，已記 key 時加 `--expect-volume-key`；§3.5「C9 引用」欄）；新 DB 由 `thala-core --init` 在同一交易建立並帶 `IntakeClosed` gate（D-18、D-25；L2417：legacy 刪除完成前不開 intake）；完成後以 `thala-ctl volume-key` 讀回 key 記入 journal。**12b** `seed_repo`：`thala-ctl seed-repo --if-same <fixture bundle>`＋`thala-ctl reload`——第 15 步 smoke 用的 fixture repo 由此放入（真實受管 repo 屬 M6）。**12c** `thala-ctl health` 退出 0 | 任一子步失敗 → Stop(`InstallFailed`)；journal 保留已完成子步，`resume --recover` 從第一個未完成子步續做（不重跑 `--fresh`） | — |
| 13 | 初始化乾淨 SQLite（`thala-core --init`，§5.2 第 5 步）；以 `thala-ctl health` 等就緒並驗證 claims＝0；journal 已記 `smoke_claim` 且 `smoke_submitted` 為真時（第 15 步之後的續做）改驗「claims 只有該 smoke claim」（astra r1 #14） | 失敗 → Stop | — |
| 14 | `thala-ctl exec doctor --strict`：無 error 級 entry | 失敗 → Stop(`DoctorFailed`) | — |
| 15 | production smoke：M4 為 fixture repo＋fake harness 的 verify-only smoke claim（真實 smoke 屬 M6）。(a) `smoke_claim` 為 None 時先產生固定 claim id `smoke-<run id>` 並寫入 journal，之後的 recovered run 一律沿用（前一 run 已記者照抄）；(b) 以該 id 產生 `claim.json`，`thala-ctl exec submit --smoke --file <claim.json>` 送出（`IntakeClosed` 下只接受 DB 無任何 claim 時的一張，D-18；A 稿 §11.2）；DB 已有同 id、內容相同的 claim 時 CLI 回成功、不重寫（冪等），同 id 內容不同 → Stop(`SmokeFailed`)；(c) 回覆成功後寫 `smoke_submitted=true`；(d) 等待該 claim done（逾時 1800 秒），寫 `smoke_done=true`（D-29；astra r1 #14） | 失敗 → Stop(`SmokeFailed`)；`resume --recover` 從第一個未完成的子項續做，不清 DB、不重新產生 id | — |
| 16 | `thala-ctl exec intake open`：關閉 `IntakeClosed` gate、開放 intake | — | — |
| 17 | 釋放 lock、journal 標完成 | — | — |

- **與 M2 reducer 的關係**：第 2～10 步的每個觀測都轉成 `FenceEvent` 餵 `fence_apply`（`crates/thala-domain/src/replacement_fence.rs:71`），第 10 步前必須 `RequestDestructiveDelete` 回 `DeleteAllowed`；任何 `DeleteRefusal`（`:61`）都對應到 Stop。M4 不改 M2 reducer 的語意。
- **C9-R1**（L378–388）：第 1 步後、fence 前，fixture 從另一 surface 建立新 claim → 第 6 步的第二次 scan 看見 → 第 7 步非 0 → Stop、保留；fence 後嘗試建立 → surface 拒絕（fail-closed）。
- **C9-R2**（L390–392）：fence 後 scheduler 嘗試重啟 writer 或 writer 嘗試寫入 → surface 拒絕；第 9 步偵測 writer 可重啟 → Stop。
- **`installer_next` 的保證**（A 稿 §11.2）：只在第 1～7、9 步全部通過（第 8 步走通過分支）且 `fence_apply(…, RequestDestructiveDelete)` 回 `DeleteAllowed` 時回 `Advance(RemoveLegacy)`；以 property 測試覆蓋任意事件序列（F-C9-18）。
- **abort**：`thala-installer abort` 只在 Stop 狀態且第 10 步尚未開始時可用（C 稿 §11.4）：`lift_fence_and_reenable`、journal 標 aborted、釋放 lock。這是唯一解除 fence 的路徑（明確的 owner 動作）；第 10 步開始後拒絕並說明（刪除已開始，只能 `resume --recover` 往前完成）。
- **操作者流程**（J11；C 稿 §11.5）：(1) `thala-ctl replace --legacy fixture --legacy-root <dir> --dry-run`：只跑第 1 步與一次停機前掃描（不建 fence、不停服務），列出 non-terminal claim、attempt、effect、writer、restart 來源；(2) 正式執行：每步在終端印一行 `[n/17] <步驟> Done｜Stopped(<原因>)`；(3) 停在任一步時輸出「資料已保留」與可選的下一步（修正後 `resume --recover`，或 `abort`）；(4) 完成：`thala-ctl health` 退出 0，journal 最後一行為第 17 步完成。
- **「半舊半新 healthy」**（L2769）：新 Thala 在第 16 步前 intake 關閉；legacy 在第 2 步後無法寫入；兩者不會同時接受工作。

| fixture | 輸入 | 期望 | 反例 | 平台 | WP |
|---|---|---|---|---|---|
| F-C9-1 `c9_delete_requires_fence_stop_second_scan_all_zero_in_order` | 全部 terminal 的 fixture legacy；以記錄型 adapter 包住 `FixtureLegacy`，記下每次 port 呼叫（A 稿 F-X9-1 併入） | journal 的步序：fence（2、3）→ stop（4、5）→ second scan（6）→ 四個 0（7）→ no writer（9）→ delete（10）；adapter 呼叫序列中 `remove_all` 之前必有 `establish_fence`、全部 `probe_surfaces`、`stop_and_disable`、`shutdown_acknowledged`、`authority_scan`、`writers_can_restart`；`fence_apply` 的 `DeleteAllowed` 先於任何刪除 | 任何刪除早於第 7 步；呼叫順序任一顛倒（改回即紅） | Linux | WP12 |
| F-C9-2 `c9_r1_claim_created_before_fence_detected_by_second_scan_stop` | 第一次掃描後、fence 前建立 claim | 第二次 scan 看見、Stop、legacy 全部保留 | 刪除 | Linux | WP12 |
| F-C9-3 `c9_r1_claim_create_after_fence_fails_closed` | fence 後建立 claim | surface 拒絕；不刪該 claim | 建立成功 | Linux | WP12 |
| F-C9-4 `c9_r2_writer_restart_after_fence_blocked_and_delete_refused` | fence 後 scheduler 重啟 writer | 寫入被拒；第 9 步 Stop | 進入刪除 | Linux | WP12 |
| F-C9-5 `c9_check_failure_preserves_state_table` | 表驅動：四個計數各自非 0 | 每案 Stop、legacy 位元組完全不變 | 任一案刪除 | Linux | WP12 |
| F-C9-6 `c9_fence_ineffective_on_one_surface_stops_before_stop` | 一個 surface 不檢查 fence | 第 3 步 Stop；未停 legacy | 繼續 | Linux | WP12 |
| F-C9-7 `c9_crash_at_each_step_resumes_safely` | 在 17 步每一步之間 kill installer 後重跑 | 結果與未崩潰相同；第 10 步中斷者重驗後才續刪 | 重跑時跳過檢查 | Linux | WP12 |
| F-C9-8 `c9_second_installer_refused_by_lock` | 兩個 installer 並行 | 第二個 Stop(`LockHeld`) | 兩個並行刪除 | Linux | WP12 |
| F-C9-9 `c9_new_thala_intake_closed_until_smoke_passes` | 第 12～15 步之間嘗試 `thala submit`（非 smoke）；另案 `submit --smoke` 送第二張 | 皆拒絕（`IntakeClosed`，退出 3）；第一張 smoke 照常接受 | 接受 | 容器 | WP12 |
| F-C9-10 `c9_installer_container_install_steps_12_to_16` | CI container job 真跑 docker（安裝的是 ci-release image；host 端 installer 為 test-support build） | 新容器 healthy、DB 乾淨、smoke 通過、intake 開放 | — | 容器 | WP12 |
| F-C9-11 `c9_adapter_refuses_path_outside_declared_root` | fixture 宣告根目錄外的刪除 | `OutsideRoot` | 刪到根目錄外 | Linux | WP12 |
| F-C9-12 `c9_m4_build_has_no_real_legacy_adapter` | 檢查 `thala-installer --list-adapters` 與原始碼；正式 build（無 test-support）執行 `thala-installer run --legacy fixture`（A 稿 F-C9-9 併入） | 只有 fixture，且只存在於 test-support build；正式 build 以退出碼 2「M4 無正式 legacy adapter（M6）」拒絕、零副作用 | 出現 cortex adapter；正式 build 執行任何步驟 | 共同 | WP12 |
| F-C9-13 `c9_injected_failure_steps_2_to_9_preserves_legacy_digest` | 對第 2～7、9 步逐一注入失敗（C 稿 F-C9-14） | 每案在該步 Stop；legacy 狀態目錄與 workspace 的檔案 digest 全部不變；journal 有第 8 步的 Stop 紀錄（第 9 步失敗者為第 9 步紀錄） | 任何刪除或修改 | Linux | WP12 |
| F-C9-14 `c9_shutdown_ack_timeout_stops` | fixture 的某個元件不回 shutdown ack（C 稿 F-C9-16） | 第 5 步 Stop(`ShutdownNotAcknowledged`)；未掃描、未刪除 | 繼續掃描 | Linux | WP12 |
| F-C9-15 `c9_abort_allowed_only_before_deletion` | 第 5 步 Stop 後 `abort`；另案第 10 步開始後 `abort`（C 稿 F-C9-18） | 前者 fence 解除、legacy 恢復可寫、journal 標 aborted；後者拒絕並說明 | 後者允許 | Linux | WP12 |
| F-C9-16 `c9_supervisor_not_disabled_blocks_delete` | supervisor 未停用、writer 已停（C 稿 F-C9-19 的 `RestartSourceActive` 對應 `WriterCanRestart`） | 第 9 步 Stop(`WriterCanRestart`)；不刪 | 刪除 | Linux | WP12 |
| F-C9-17 `c9_dead_lock_holder_requires_recover` | 第 7 步後 kill installer，直接重跑 `run`；再以 `resume --recover` 重跑（C 稿 §11.4） | `run` 以 `LockHolderDead` 停止；`resume --recover` 開新 run、從第 2 步重新 fence 與掃描 | 自動接手；沿用前一 run 的掃描結果 | Linux | WP12 |
| F-C9-18 `c9_installer_next_never_removes_before_all_checks` | property：任意 `InstallerStepEvent` 序列（A 稿 F-C9-7） | 只有第 1～7、9 步全部通過且 `DeleteAllowed` 時才出現 `Advance(RemoveLegacy)`；任一 Stop 之後只會回 `Stop` 或釋放 lock | 反例序列產生 `RemoveLegacy` | 共同 | WP1 |
| F-C9-19 `c9_restart_check_window_uses_adapter_period` | adapter 宣告 `restart_period_secs`＝1；scheduler 已停用但殘留的 legacy 子程序在觀察窗內第 25 秒啟動新 writer；另案觀察窗內無任何新 legacy 程序 | 前者 Stop(`WriterCanRestart`)；後者在 30 秒後通過（觀察窗＝max(2×1, 30)） | 觀察窗長度不依規則 | Linux | WP12 |
| F-C9-20 `c9_resume_after_kill_in_step_12_reaches_step_16` | CI container job、fixture legacy：分別在 (a) 12a 容器已啟動但 journal 尚未記錄、(b) 12b 完成後、(c) 12c 之前 kill installer，各以 `resume --recover` 續做（對抗審查 failure-11） | 每案只重驗第 11 步；以 `--resume-fresh` 沿用帶同一 run label 的 volume 與容器；`seed-repo --if-same` 視為完成；最終第 16 步完成、intake 開放、volume-set key 前後一致；legacy 目錄不再被觸碰 | 停在 `InstallFailed` 無法續做；`--fresh` 被拒或重建 volume；對已刪除的 legacy 重新 fence | 容器 | WP12 |
| F-C9-21 `c9_resume_after_kill_in_steps_13_to_15_smoke_idempotent` | CI container job、fixture legacy：分別在 (a) 第 13 步驗證後、第 14 步前，(b) 第 15 步寫入 `smoke_claim` 後、提交前，(c) smoke 已提交、CLI 回覆前，(d) 回覆成功後、`smoke_submitted` 寫入 journal 前，(e) smoke 已 done、`smoke_done` 寫入前 kill installer，各以 `resume --recover` 續做（astra r1 #14） | 每案都不清 DB、沿用同一 smoke claim id、DB 內恰一張 smoke claim，最終到第 16 步且 intake 開放；(c)(d)(e) 的續做不送出新 claim（同 id、同內容回成功），第 13 步改驗「只有該 smoke claim」 | 續做時重新產生 id 而被 `IntakeClosed` 拒；重驗 claims＝0 失敗而卡在 Stop；以清 DB 重跑 | 容器 | WP12 |

### 11.2 doctor：worktree／branch／ref／disk（S10；I1、I3；O-19；L1709）
- **既有**：孤兒 worktree、殘留本地分支、暫存 ref、candidate ref 計數與無法刪除原因（`DoctorView`，`crates/thala-domain/src/projection.rs:465`；`load_doctor_facts`，`crates/thala-store/src/facts.rs:1845`；`add_live_doctor_counts`，`crates/thala-daemon/src/cli.rs:664`）。
- **新增**：
  - `worktree_bytes`：`worktree_root` 下目錄大小（有上限的走訪：最多 200 萬個 inode 或 10 秒，超過回 None 並附原因）。
  - `volumes`：每個 volume 的 `statvfs` 總量與可用量、Thala 各區大小（runtime、job-homes、skill-cache、skill-mounts、tmp、backups、releases）。
  - `thala_refs`：`git for-each-ref refs/thala/` 依前綴分組；`candidates` 的殘留＝不屬任何保留政策者（M4 只報數量，到期回收不做，I4）；`ship` 的殘留＝claim 已結案仍存在者；未知前綴全部算殘留。
  - **worktree／branch／ref 報告**（C 稿 §11.8）：沿用 M3 的四個計數與 entries（`DoctorView`、`load_doctor_facts`、`add_live_doctor_counts`）；暫存 ref 計數納入 ship ref；candidate ref 只報數量與最早到期日（到期回收屬 M4+，I4）；「無法刪除原因」沿用 M3 的 `WorktreeKept`、`WorktreeCleanupFailed` 等 entries，M4 新增 `RetentionFailed`、`ThalaRefResidual`（列出 ref 與原因）。
  - 新 DoctorKind（§4.10）。
- **水位**（D-9）：`warn_bytes`（預設 100 GiB；只看容器可見的 ext4，owner 的 WSL handoff 門檻改由 host 端磁碟守衛負責，見下方）→ doctor `DiskWarn`；`critical_bytes`（預設 10 GiB）→ doctor `DiskCritical`＋daemon 開 `DiskCritical` dispatch gate（不 launch 新 job；執行中 job、收取、cleanup、retention 照常）；回到 critical 以上 2 倍後自動關閉 gate（遲滯，避免抖動）。數值為編排者暫定。 可設 `critical_pauses_launch=false` 改為只告警（O-19；評審三 blocker J3-C3 的部分採納：保留自動暫停是因為 FM-18 的重試風暴，但不殺 job、可自動恢復、可關）。
- **WSL 注意**（對抗審查 failure-9）：容器內 `statvfs` 看到的是 Docker Root Dir 所在的 ext4（vhdx 內）可用量，不是 Windows C: 的可用量（sweep-env §9：vhdx 實體位置未查到、C: 剩 167G）。vhdx 的虛擬上限通常遠大於 C: 的實際剩餘，C: 耗盡時 ext4 仍顯示充足、vhdx 卻長不大，寫入回 **EIO**（不是 ENOSPC），ext4 也可能被 remount 成唯讀。因此容器內的 `critical_bytes`（10 GiB）**只涵蓋容器可見的 ext4**，不能保護 WSL2 主機；主機側的保護靠下面兩項。
- **host 端磁碟守衛**：`thala-ctl disk-guard`（§3.5）以 host 視角讀 `THALA_HOST_DISK_PATHS`（預設含 Windows 系統磁碟的 9p 掛載點與 Docker Root Dir）的可用量，低於 `THALA_HOST_DISK_CRITICAL_GIB`（預設 100，對齊 owner 既有的 WSL「<100G 即 handoff」規則）即開 `HostDiskLow` gate（停新 launch、不殺 job），回到門檻＋20 GiB 自動關閉；每次 `up`、`build`、`upgrade-image`、`sync-creds`、`sync-skills`、`doctor` 前自動執行，owner 可另以 host 排程定期執行（O-29）。沒有排程時，兩次 `thala-ctl` 呼叫之間發生的耗盡只能由下一項攔住。
- **儲存故障閂**（daemon 與 Core 各自實作；`StorageFaultRecord`，§4.11）：任何寫入失敗而錯誤屬儲存類（SQLite 回 `SQLITE_IOERR*`、`SQLITE_READONLY`、`SQLITE_FULL`，或檔案寫入回 EIO、EROFS、ENOSPC）即：(1) 寫 `/run/thala/storage-fault.json`（tmpfs；此時 DB 可能寫不了，所以不依賴 SQLite 的 gate）；(2) daemon 以行程內閂停止 launch；(3) daemon 與 Core 的收取、派工與狀態寫入改為指數退避（1、2、4…上限 60 秒），不在每個 tick 重試；(4) daemon 每 `storage_probe_secs`（預設 30）對 `/state`、`/claim` 各做一次「建立暫存檔＋fsync＋刪除」，並對 SQLite 做 `BEGIN IMMEDIATE; ROLLBACK`，連續成功 2 次即解除閂、刪除故障檔、恢復 launch；若此時容器內可用量仍低於 critical，照常開 `DiskCritical` gate。`thala health`：故障 60 秒以內退出 2、超過退出 1（§5.3）。交易不留半套由 SQLite 原子性保證；故障解除後 harvest 重做一次，`settlement_key` 的 UNIQUE 保證不重複 settle。
- **host 端補充**（C 稿 §11.7）：容器內看不到 vhdx 所在的 Windows 磁碟與 docker build cache；`thala-ctl doctor` 在 host 端補上 `docker system df` 與 `THALA_HOST_DISK_PATHS` 各路徑的可用量（F-DOC7）。
- 時機：daemon 每 300 秒計算一次並寫 `daemon-doctor.json`（`crates/thala-daemon/src/bin/thala-daemon.rs:696`）；同一週期重做 docker API 探測（D-12，`docker_probe_secs` 預設等於此週期）；`thala doctor` 讀最新結果並即時補 live 計數。

### 11.3 retention（I2；G-16；L2768）
規則：**只刪「確定已沒有任何人需要」的東西**；每次刪除失敗 → doctor `RetentionFailed`、下一輪重試；retention 永不阻塞 tick；在 `DiskCritical` 時提高執行頻率。

| 對象 | 刪除條件 | 預設 | 不得刪的反例 |
|---|---|---|---|
| runtime 目錄 `runtime/job-<id>@<attempt>/` | job 已收取、有退出列、收取後超過 `retention_secs` | 14 天 | 未收取或無退出列（C8 需要） |
| job HOME、TMPDIR、candidate-test 目錄 | 容器模式：租約釋放前由 daemon 刪除（§8.1 條件 (4)；astra r1 #4），不延後；Local 部署：收取後（憑證在收取時已撤銷） | 容器：收取後、釋放前；Local：收取後 1 小時 | 未收取；容器模式下延到釋放之後（同 UID 的下一 attempt 可讀寫） |
| 匯入 quarantine `/git/.thala-import/<job>@<attempt>` | 匯入結束（成功或失敗）即由 Core 刪除；daemon 啟動時清殘留（§8.5） | — | 匯入進行中 |
| skill mount | 收取後 | 收取後即刪 | 執行中 |
| skill cache entry | 未被 retention 期內任何 job 的清單引用、且不在目前清單 | 30 天未引用 | 被保留 job 引用（X6 可重現） |
| notification | seq < 所有有效 cursor 的最小值、且超過保留期；過期 cursor 回 `CursorExpired`（M3 已有） | 7 天 | 有效 cursor 之後的事件 |
| `/state/backups` | 超過 `backup_keep` 份且未被進行中 promotion 引用 | 3 份 | promotion 進行中的備份 |
| release 目錄 | 非 current、非前一個、非進行中 promotion 引用、且超過最近 3 個 | 3 個 | current／前一個 |
| daemon／Core log | `--log-file` 超過 `log_file_max_bytes` 輪替成 `.1`（只留一份）；stderr 由 docker json-file 輪替（§3.6） | 50 MB | — |
| candidate ref | M4 不回收（I4；§17F.7 的 90 天屬 M4+） | — | — |
| ship ref | 結案即回收（§10.4） | — | 未結案 claim 的 ship ref |

### 11.4 fixture（doctor 與 retention）

| fixture | 輸入 | 期望 | 反例 | 平台 | WP |
|---|---|---|---|---|---|
| F-DOC1 `s17f_5_doctor_reports_disk_per_volume_and_worktree_bytes` | release image、已知大小的 fixture 檔 | 每 volume 有總量／可用量；worktree_bytes 誤差 ≤ 1 個 block／檔 | 缺 disk 欄 | 容器 | WP13 |
| F-DOC2 `s17f_5_doctor_counts_thala_ref_residue_by_prefix` | 已結案 claim 留 ship ref、未知前綴 ref | 依前綴分組、殘留計數正確；doctor `ThalaRefResidual` | 只算 temp ref | Linux | WP13 |
| F-DOC3 `s17f_5_disk_critical_pauses_launch_running_jobs_continue` | `/claim` 為限額 tmpfs 填到 critical | 新 job 不 launch、執行中 job 完成並被收取；釋放空間後 gate 關閉 | 繼續 launch 造成 ENOSPC 失敗風暴 | 容器 | WP13 |
| F-DOC4 `s17f_5_sqlite_full_aborts_transaction_without_partial_state` | `/state` 為限額 tmpfs，在 harvest 交易中填滿 | 交易整筆失敗、DB 可讀、下一輪空間恢復後收取一次 | 半套列；重複 settle | 容器 | WP13 |
| F-DOC5 `s17f_5_worktree_bytes_walk_bounded` | 超大目錄樹 | 10 秒內回 None＋原因，不阻塞 daemon | daemon 卡住 | Linux | WP13 |
| F-DOC6 `s17f_5_disk_warn_only_reports` | 可用量介於 warn 與 critical | doctor `DiskWarn`；照常 launch | 誤停派工 | 共同 | WP13 |
| F-DOC7 `s17f_5_ctl_doctor_adds_host_complement` | 容器內 doctor＋`thala-ctl doctor`（C 稿 F-K27）；另案 `critical_pauses_launch=false` 且可用量低於 critical | 前者輸出容器內 volume 水位與 host 補充欄位；後者 doctor `DiskCritical` 但不開 gate、照常 launch | 無 host 補充；關閉選項無效 | 容器、Linux | WP4b、WP13 |
| F-DOC8 `s17f_5_storage_eio_erofs_pauses_launch_without_retry_storm` | Linux root：`/state` 與 `/claim` 放在 loop 裝置的 ext4 上。(a) EROFS：harvest 交易進行中 `mount -o remount,ro`；(b) EIO：以 device-mapper（`dm-error` 或 `dm-flakey`）讓寫入回 EIO（runner 不支援 device-mapper 時依 O-22 改由編排者本機執行並附紀錄）；60 秒後恢復可寫（對抗審查 failure-9） | 故障期間：harvest 交易整筆失敗、DB 可讀且無半套列；`storage-fault.json` 存在；新 launch 0；收取重試依退避（60 秒內不超過 7 次）；`thala health` 先退出 2、60 秒後退出 1；恢復後 2 次探測成功即解除，該 job 恰收取一次、settle 恰一次 | 每 tick 重試形成風暴；故障期間仍 launch；恢復後重複 settle；只認 ENOSPC 而對 EIO 無反應 | Linux root | WP13 |
| F-DOC9 `s17f_5_host_disk_guard_opens_and_closes_host_disk_gate` | `THALA_HOST_DISK_PATHS` 指向限額 tmpfs（測試門檻 1 GiB、遲滯 0.2 GiB）；填到門檻以下後執行 `thala-ctl disk-guard` 與 `thala-ctl up`；釋放空間後再執行 `disk-guard`；另案觸發時已有升級用的 `Drain` gate（對抗審查 failure-9） | 低於門檻：首行 `REFUSED`、退出 3、`HostDiskLow` gate 開啟、新 launch 停止、`up` 一併拒絕；回到門檻＋遲滯：gate 關閉；另案只關 `HostDiskLow`，`Drain` gate 保持 | 只報告不動作；關 gate 時誤關 `Drain` | Linux、容器 | WP4b |
| F-RET1 `s17f_retention_never_deletes_uncollected_runtime_dir` | 超過保留期但未收取的 runtime 目錄 | 不刪 | 刪除（C8 失去證據） | 共同 | WP13 |
| F-RET2 `s17f_retention_keeps_cache_referenced_by_retained_jobs` | cache entry 只被 10 天前的 job 引用 | 不刪；該 job 仍可重新 materialize | 刪除導致不可重現 | 共同 | WP13 |
| F-RET3 `s15_notification_compaction_respects_active_cursor` | 有效 cursor 在 seq 100 | 只刪 <100 且過保留期者；過期 cursor 得 `CursorExpired` | 刪掉 cursor 之後的事件 | 共同 | WP13 |
| F-RET4 `s17f_retention_keeps_current_and_previous_release` | 6 個 release | 留 current、前一個、與最近 3 個 | 刪掉 current | Linux | WP13 |
| F-RET5 `s17f_retention_failure_reports_and_retries` | 讓刪除回 EACCES | doctor `RetentionFailed`、tick 不中止、下一輪重試 | tick 中止 | 共同 | WP13 |
| F-RET6 `s17f_retention_backups_keep_three_not_in_use` | 5 份備份，其中一份被 promotion 引用 | 刪到 3 份且不刪被引用者 | 刪被引用者 | Linux | WP13 |

---
## 12. 測試計畫與 fixture 總表

### 12.0 總則（故障優先的測試環境）
- **沿用 m3 §12.0**：`TestRuntime` 的 temp 根目錄、不碰真實 `$HOME`、`env_clear()` 後明列環境、條件輪詢＋上限（不用固定 sleep）、平台專屬名稱以 `linux_`／`windows_` 前綴並以 cfg 守衛。
- **新 fake**：
  - `thala-fake-harness` 增加 `THALA_FAKE_AS=pi`，以及 claude 的 `rate_limit_event`（含非阻擋事件）、codex 的 `turn.completed.usage`、pi 的 API 回應（model、usage）模擬；繼續記 argv、付費計數、執行計數。
  - **fake gh**（test-support bin `thala-fake-gh`）：依 scenario 回 200／304／403／429／壞 JSON，記錄每次呼叫與帶的 `If-None-Match`。
  - **fake pi 端點**：本機 loopback 的計數器（只計數、不回真資料），用於證明 discovery 0 請求；pi 的「API 回應」由 fake pi 直接產生，不需要真的 HTTP。
  - **fake legacy**：test-support bin `thala-fake-legacy`（`FixtureLegacy` adapter 驅動）：三種 surface 全部以檔案實作、writer、會重啟 writer 的 supervisor，全部是本機程序與暫存目錄，不用 Unix socket（Codex 沙箱可跑，§11.1）。
  - **fixture release**：test-support 建置的 `thala-core` 變體，可宣告不同 manifest 常數、帶 0006 測試 migration、注入「migration 中途失敗」「啟動後不 tick」。
  - **SP4 擷取的 quota 輸出**：codex rollout 的 `token_count.rate_limits` 與 claude stream-json 的 `rate_limit_event`、結果事件 usage 的真實樣本，去識別後存為 fixture（WP7 提交；§13.2；astra r1 #16）。
- **容器測試**（CI container job 與編排者本機）：`crates/thala-daemon/tests/container/` 下的測試以 `#[ignore]` 標記，只在 `THALA_CONTAINER_TEST_IMAGE` 有值時執行；測試透過 host 腳本建立暫存 volume（名稱含隨機後綴）並在結束時刪除。image 分三種 flavor（§3.2；D-28）：標「容器」的 fixture 一律在 **ci-release**（Thala 二進位無 test-support、與 prod 同一 builder 產物，只有 harness／gh／pi 換成 fake 外部執行檔，`THALA_FAKE_HARNESSES=1`）上跑；只有標「容器 test」的 fixture（需要 crash point、fixture release、fake legacy）用 **ci-test**（另加 `THALA_TEST_SUPPORT=1`）；每個容器測試在結果中記錄所用 image 的 id 與 `thala.flavor` label，出關報告逐條標明。
- **容器 prod**（只在編排者本機；D-28；對抗審查 failure-10）：以 `thala-ctl build` 產生的 prod image（真實 harness、無 test-support）重跑 §12.3 的「prod 重跑清單」；不提供憑證、不送 prompt（C8 類 workload 用 `worktree-exec` gate 的長 job：`sleep`＋分段輸出，不需 harness、不付費）；紀錄 image id、全部 label、每個 fixture 的結果寫入 `docs/m4-exit-report.md`（F-X0a）。
- **容器實機**（只在編排者本機）：使用真實憑證；只跑 §12.3 標「容器實機」的 fixture；不進 CI、不提交任何憑證或帳號識別；紀錄（job id、版本、時間、結果）寫入 `docs/m4-exit-report.md`，比照 exit §5。
- **root**：UID 租約、attempt object 目錄與共用 store 權限、殘留檔與 SysV IPC／`/dev/mqueue` 掃描、release-probe、candidate-test 權限測試需要 root，在 CI 的 sudo 步驟（建立 §3.4 的 UID 池與群組）或容器內執行。
- **磁碟**：ENOSPC 一律以限額 tmpfs 製造；EROFS 以 loop 裝置 ext4 的 `remount,ro` 製造；EIO 以 device-mapper（`dm-error`／`dm-flakey`）製造（F-DOC8；Linux root，runner 不支援時依 O-22 改本機）；一律不碰 host 磁碟。
- **容器測試失敗的回報與重跑**（評審三 blocker J3-A3）：(1) CI container job 失敗 → 上傳 `docker logs`、`thala doctor --json`、installer journal、`init-health.json` 為 artifact，WP owner 在 PR 回報 run URL 與失敗的 fixture；(2) 判定為環境問題（runner 無 docker、磁碟不足、拉 image 逾時）→ 依 O-22 由編排者本機以同一 commit、同一命令重跑，紀錄（命令、image id、結果）附在 PR，並在 §14.6 記一列；(3) 判定為程式問題 → 回該 WP 修正，不得以本機綠代替 CI 紅；(4) 間歇失敗 → 連續重跑 3 次，任一失敗即當程式問題處理，並在 §14.6 記 flaky 列。
- **命名前綴**：`s17c_*`（§17C 容器）、`s17d_*`（§17D candidate）、`s17f_*`（§17F doctor／retention）、`s11_6_*`、`s11_12_*`、`s9_6_*`、`s12_*`／`s12a_*`（budget、預留、queue）、`s17_1_*`／`s17_2_*`（fallback）、`c4_1302_*`、`c5_*`、`c6_subset_*`、`c7_*`、`c8_a_*`～`c8_d4_*`、`c9_*`、`v8_*`、`x0_*`（prod 重跑紀錄）、`x2_*`～`x8_*`（出關條件專屬）、`e0_*`、`spike_*`。

### 12.1 類別
- **A. domain 純函式／proptest**（`crates/thala-domain/tests/`，共同）：`release_compat`、`promotion_next`、`installer_next`、`settlement_for`、`merge_quota_windows`、`effective_weekly_remaining`、`subscription_reservation_ok`、`fallback_trace`、`uid_release_condition`、`forge_refresh_verdict`、`forge_budget_after`、`forge_refresh_needed`、`disk_condition`、`queue_event_after_merge`、`launch_allowed`、`submit_allowed`、`api_profile_login_state`、`usage_units`、`pi_dispatchable_remaining`、`api_budget_provider`、`schema_open_verdict`；每個都有表驅動＋至少一個 proptest（例：任意事件序列下 `installer_next` 不會在四個 0 未全部成立時產生 RemoveLegacy；任意交錯下預留不超過上限）。
- **B. store**（共同）：0005 migration、trigger、`open_checked`／`open_for_migration`、維護鎖（F-REL35；astra r3 #1）、`schema_compat`、預留同交易、usage 冪等、forge 請求合併。
- **C. daemon 整合（非容器）**（Linux；部分共同）：periodic discovery、憑證輪詢、授予與撤銷、UID 租約（root）、merge、forge worker、release promotion、retention。
- **D. thala-init**（Linux）：以假 daemon 測重啟、訊號、unhealthy。
- **E. 容器**（CI container job）：ci-release image 的 C5（fake harness）、C6 subset、C8-A／B／C、C8-D 同 schema 熱切、X3、X4（無憑證）、X5（0 付費）、X6、X8、C9 第 12～16 步、磁碟；ci-test image 只跑 C8-D3 與其他需要 test-support 的案例。
- **E2. 容器 prod**（編排者本機）：§12.3「prod 重跑清單」。
- **F. 容器實機**（編排者本機）：真實 codex、claude（、agy、pi）的 discover、C5、E4 skill 證據、credential 移除、quota 事件、pi fallback。

### 12.2 fixture 總表（由各章表格機械彙整；輸入／期望／反例見各章；評審二 blocker J2-A3：全稿一律「F-編號＋測試函式名」）

| ID | fixture | 章節 | 平台 | WP |
|---|---|---|---|---|
| F-INIT1 | `s17c_1_thala_init_backoff_then_unhealthy_stops_restart` | §5.8 | Linux | WP4a-1 |
| F-INIT2 | `s17c_1_sighup_resets_unhealthy_and_keeps_jobs` | §5.8 | Linux、容器 | WP4a-1 |
| F-INIT3 | `s17c_1_sigterm_forwarded_daemon_graceful_jobs_untouched` | §5.8 | Linux | WP4a-1 |
| F-INIT4 | `s17c_1_daemon_not_direct_child_of_pid1` | §5.8 | 容器 | WP4a-1 |
| F-INIT5 | `s17c_1_thala_init_is_not_subreaper` | §5.8 | 容器 | WP4a-1 |
| F-INIT6 | `s17c_1_health_reports_unhealthy_on_exhausted_or_no_ready` | §5.8 | Linux | WP4a-1 |
| F-C8B1 | `c8_b_container_daemon_sigkill_instance_pid_generation_unchanged` | §5.8 | 容器 | WP14 |
| F-C8A1 | `c8_a_container_core_kill_reattaches_same_generation` | §5.8 | 容器 | WP14 |
| F-C8B2 | `s17c_8_runtime_instance_changes_only_on_container_restart` | §5.8 | 容器 | WP4a-1 |
| F-C8B3 | `c8_b_container_proc_readable_for_inspect` | §5.8 | 容器 | WP4a-1 |
| F-C8C1 | `c8_c_container_recreate_new_instance_attempt_after_confirmed_absent` | §5.8 | 容器 | WP14 |
| F-C8C2 | `c8_c_finished_before_stop_collected_not_retried` | §5.8 | 容器 | WP14 |
| F-C8C3 | `c8_c_reused_pid_is_foreign_after_recreate` | §5.8 | Linux、容器 | WP4a-1 |
| F-C8C4 | `x2_uid_lease_process_scan_blocks_new_attempt_until_absent` | §5.8 | Linux root、容器 | WP8 |
| F-C8C5 | `c8_c_proc_unreadable_refuses_start_with_reason` | §5.8 | 容器 | WP4a-1 |
| F-VOL1 | `s17c_4_volume_set_mismatch_refuses_start` | §5.8 | 容器 | WP4a-2 |
| F-VOL2 | `s17c_4_volume_adopt_refuses_discard_with_uncollected_jobs` | §5.8 | Linux | WP4a-2 |
| F-VOL3 | `s17c_2_fresh_volume_core_init_then_daemon_starts` | §5.8 | 容器 | WP4a-2 |
| F-VOL4 | `s17c_2_init_crash_points_converge_with_intake_closed` | §5.8 | Linux、容器 test | WP4a-2 |
| F-VOL5 | `s17c_4_db_missing_after_init_complete_refuses_start` | §5.8 | Linux、容器 | WP4a-2 |
| F-DR1 | `s17c_10_drain_gate_survives_container_recreate` | §5.8 | 容器 | WP11（launch 斷言延後到 WP8） |
| F-DR2 | `s17c_10_drain_wait_counts_pending_git_operations` | §5.8 | Linux | WP3 |
| F-DR3 | `s17c_10_drain_reopen_refused_before_reconcile` | §5.8 | Linux | WP3 |
| F-DR4 | `s17c_10_image_upgrade_full_flow` | §5.8 | 容器 | WP14 |
| F-DR5 | `s17c_10_begin_launch_rechecks_gates_in_same_transaction` | §5.8 | Linux | WP3 |
| F-IMG1 | `s17c_6_container_cannot_reach_docker_api` | §5.8 | 容器 | WP4a-1 |
| F-IMG2 | `s17c_1_image_contains_required_binaries_and_no_docker_cli` | §5.8 | 容器 prod | WP4a-1 |
| F-IMG3 | `s17c_1_rootfs_read_only_harness_cannot_self_update` | §5.8 | 容器 | WP4a-1 |
| F-IMG4 | `s17c_1_harness_versions_match_image_manifest` | §5.8 | 容器 prod | WP4a-1 |
| F-IMG5 | `s17c_1_cap_set_is_minimal_and_unprivileged` | §5.8 | 容器 | WP4a-1 |
| F-IMG6 | `s11_6_job_home_path_with_dot_claude_rejected_at_config_load` | §5.8 | 共同 | WP4a-1 |
| F-IMG7 | `s17c_6_preflight_docker_tcp_reachable_refuses_unless_acknowledged` | §5.8 | 容器 | WP4b |
| F-IMG8 | `s17c_1_image_bakes_pool_users_and_daemon_config_env` | §5.8 | 容器 | WP4a-1 |
| F-IMG9 | `s17c_1_release_image_binaries_have_no_test_support` | §5.8 | 容器、容器 prod | WP4a-1 |
| F-IMG10 | `s17c_6_periodic_docker_api_probe_opens_gate` | §5.8 | 容器 | WP4a-1 |
| F-CTL1 | `s17c_ctl_down_refuses_with_active_jobs_unless_crash` | §5.8 | 容器 | WP4b |
| F-CTL2 | `s17c_ctl_first_line_verdict_and_exit_codes` | §5.8 | Linux、容器 | WP4b |
| F-CTL3 | `s17c_ctl_restore_backup_requires_accept_loss` | §5.8 | Linux、容器 | WP11 |
| F-CTL4 | `s17c_ctl_up_resume_fresh_requires_matching_installer_label` | §5.8 | 容器 | WP4b |
| F-CTL5 | `s17c_ctl_down_opens_drain_before_check_no_launch_race` | §5.8 | 容器 | WP4b |
| F-CTL6 | `s17c_ctl_sync_creds_updates_visible_without_replacing_mounted_dir` | §5.8 | 容器 | WP4b |
| F-CTL7 | `s17c_ctl_down_races_in_flight_launch_past_gate_precheck` | §5.8 | 容器 | WP4b（launch 斷言延後到 WP8） |
| F-SNAP1 | `s11_12_periodic_discovery_reflects_credential_removal_without_launch` | §6.7 | Linux、容器 | WP5 |
| F-SNAP2 | `s11_12_periodic_discovery_reflects_logout` | §6.7 | 共同 | WP5 |
| F-SNAP3 | `s11_12_credential_dir_rename_replace_detected` | §6.7 | Linux | WP5 |
| F-SNAP4 | `s11_12_container_zero_paid_calls_over_three_cycles` | §6.7 | 容器 | WP5 |
| F-SNAP5 | `s11_12_discovery_hang_does_not_block_periodic_other_harness` | §6.7 | 共同 | WP5 |
| F-SNAP6 | `s11_12_container_discover_matches_image_manifest` | §6.7 | 容器 | WP5 |
| F-SNAP7 | `s11_12_agy_discover_reports_unknown_login_honestly` | §6.7 | 共同 | WP6 |
| F-SNAP8 | `s11_12_discovery_persist_single_entry_no_duplicate_snapshot` | §6.7 | 共同 | WP5 |
| F-SNAP9 | `s11_12_discovery_temp_home_removed_after_task` | §6.7 | Linux | WP5 |
| F-SK1 | `s9_6_periodic_scan_new_skill_visible_to_next_job` | §6.7 | 共同 | WP5 |
| F-SK2 | `s9_6_updated_skill_next_job_new_digest_previous_job_reproducible` | §6.7 | 共同 | WP5 |
| F-SK3 | `s9_6_incomplete_generation_not_adopted` | §6.7 | Linux | WP5 |
| F-SK4 | `s9_6_container_skill_sync_generation_swap` | §6.7 | 容器 | WP5 |
| F-SK5 | `s9_6_skill_source_record_does_not_change_existing_snapshot_id` | §6.7 | 共同 | WP1 |
| F-SK6 | `s9_6_mechanical_skill_usage_from_harness_events` | §6.7 | 共同 | WP5 |
| F-SK7 | `s9_6_sync_skills_keeps_nested_symlink_boundary_and_invalid_entries` | §6.7 | Linux | WP4b |
| F-SNAP10 | `s11_12_shipped_harness_tables_free_commands_disjoint_from_launch` | §6.7 | 共同 | WP6 |
| F-PI1 | `s11_12_pi_discover_six_fields_no_network` | §7.7 | 共同 | WP6 |
| F-PI2 | `s17_2_empty_subscription_set_dispatches_pi_within_api_budget` | §7.7 | 共同 | WP7 |
| F-PI3 | `s17_2_pi_refused_when_api_budget_insufficient` | §7.7 | 共同 | WP3、WP7 |
| F-PI4 | `s17_2_subscription_first_pi_not_selected_while_available` | §7.7 | 共同 | WP1、WP7 |
| F-PI5 | `s17_2_rpm_tpm_waits_not_pi` | §7.7 | 共同 | WP7 |
| F-PI6 | `s17_1_fallback_trace_explains_skip_and_pi` | §7.7 | 共同 | WP1、WP7 |
| F-PI7 | `s17_1_pi_key_never_in_launch_json_or_sqlite` | §7.7 | Linux | WP6 |
| F-PI8 | `c5_pi_observed_model_equals_selected_fake` | §7.7 | 共同 | WP6 |
| F-PI9 | `s17_2_empty_subscription_candidates_enter_api_lane_with_guards` | §7.7 | 共同 | WP1、WP7 |
| F-Q1 | `s17_2_real_job_quota_event_updates_snapshot` | §7.7 | 共同 | WP7 |
| F-Q2 | `s17_2_quota_observation_expires_to_unknown_after_reset` | §7.7 | 共同 | WP1 |
| F-Q7 | `s17_2_below_threshold_weekly_persists_until_reset` | §7.7 | 共同 | WP1 |
| F-Q3 | `s17_2_five_hour_exhausted_until_reset_then_available` | §7.7 | 共同 | WP1 |
| F-Q4 | `s17_2_claude_rate_limit_event_parser_table` | §7.7 | 共同 | WP7 |
| F-Q5 | `x5_real_quota_change_reflected_container` | §7.7 | 容器實機 | WP14 |
| F-Q6 | `s17_2_quota_unknown_codex_stays_available_until_real_quota_error` | §7.7 | 共同 | WP7 |
| F-RSV1 | `s12a_subscription_slot_and_cost_reserved_in_same_transaction` | §7.7 | 共同 | WP3 |
| F-RSV2 | `s12a_concurrent_dispatch_never_exceeds_per_subscription_slots` | §7.7 | 共同 | WP3 |
| F-RSV3 | `s12a_quota_reservation_skips_to_next_before_overrun` | §7.7 | 共同 | WP7 |
| F-RSV4 | `s12a_reservation_released_exactly_once_on_harvest_and_supersede` | §7.7 | 共同 | WP3 |
| F-RSV5 | `s12a_unknown_quota_not_reduced_by_reservation` | §7.7 | 共同 | WP1 |
| F-B1 | `s12_settle_overrun_never_fails_harvest` | §7.7 | 共同 | WP7 |
| F-B2 | `s17_2_pi_overrun_reduces_remaining_and_blocks_next` | §7.7 | 共同 | WP7 |
| F-B3 | `s12_unobservable_usage_settles_full_reservation` | §7.7 | 共同 | WP7 |
| F-B4 | `s12_job_usage_replay_idempotent_conflict_rejected` | §7.7 | 共同 | WP3 |
| F-B5 | `s12_api_budget_created_from_config_versioned` | §7.7 | 共同 | WP7 |
| F-B6 | `s12_cost_view_root_aggregates_children` | §7.7 | 共同 | WP7 |
| F-B7 | `x7_real_pi_fallback_evidence` | §7.7 | 容器實機 | WP14 |
| F-B8 | `s12_6_api_budget_remaining_is_profile_total_minus_all_versions` | §7.7 | 共同 | WP3 |
| F-B9 | `s12_6_job_units_claim_budget_chain_unchanged_plus_usage_row` | §7.7 | 共同 | WP3、WP7 |
| F-ISO1 | `s11_6_container_mode_refuses_same_uid_fallback_with_reason` | §8.8 | Linux root、容器 | WP8 |
| F-ISO2 | `s11_6_two_builder_attempts_get_distinct_uids_and_cannot_read_each_other` | §8.8 | Linux root、容器 | WP8 |
| F-ISO3 | `s11_6_job_env_is_whitelist_only` | §8.8 | Linux | WP8 |
| F-ISO4 | `s11_6_job_cannot_write_shared_objects_and_commits_land_in_attempt_dir` | §8.8 | Linux root、容器 | WP8 |
| F-ISO12 | `s11_6_reused_uid_cannot_alter_prior_attempt_objects` | §8.8 | Linux root、容器 | WP8 |
| F-ISO13 | `s11_6_harvest_import_rejects_corrupted_or_preplanted_object` | §8.8 | Linux root、容器 | WP8 |
| F-ISO14 | `s11_6_lease_process_groups_exclude_core_and_shared_groups` | §8.8 | Linux root、容器 | WP8 |
| F-ISO15 | `s11_6_uid_release_requires_no_residual_files_in_shared_writable_dirs` | §8.8 | Linux root、容器 | WP8 |
| F-ISO16 | `s11_6_import_rejects_attempt_dir_alternates_symlink_and_unexpected_names` | §8.8 | Linux root、容器 | WP8 |
| F-ISO17 | `s11_6_import_fifo_bounded_by_timeout_and_rejected` | §8.8 | Linux root、容器 | WP8 |
| F-ISO18 | `x2_wrapper_dead_without_terminal_setsid_straggler_reaped_before_collect` | §8.8 | Linux root、容器 | WP8 |
| F-ISO19 | `s11_6_builder_commit_accepted_through_wrapper_and_harvest_in_container_mode` | §8.8 | Linux root、容器 | WP8 |
| F-ISO20 | `s11_6_reused_uid_cannot_access_prior_tmpdir_or_candidate_state` | §8.8 | Linux root、容器 | WP8 |
| F-ISO5 | `s11_6_uid_lease_not_reused_while_process_with_uid_alive` | §8.8 | Linux root | WP8 |
| F-ISO6 | `s11_6_uid_pool_exhausted_waits_and_reports` | §8.8 | Linux root | WP8 |
| F-ISO7 | `s11_6_pool_uid_can_execute_toolchain_without_home_chmod` | §8.8 | 容器 | WP4a-1 |
| F-ISO8 | `s11_6_host_config_files_never_supplied` | §8.8 | Linux | WP8 |
| F-ISO9 | `s11_6_uid_lease_reconciled_after_daemon_crash` | §8.8 | Linux root | WP8 |
| F-ISO10 | `s11_6_straggler_killed_by_uid_then_lease_released` | §8.8 | Linux root | WP8 |
| F-ISO11 | `s11_6_uid_reap_converges_with_respawner_and_bounded_rounds` | §8.8 | Linux root、容器 | WP8 |
| F-CRED1 | `s17c_5_credential_granted_only_for_selected_harness` | §8.8 | Linux | WP8 |
| F-CRED2 | `s17c_5_credential_revoked_at_harvest_and_reconciled_after_crash` | §8.8 | Linux | WP8 |
| F-CRED3 | `s17c_5_refreshed_token_not_written_back` | §8.8 | Linux | WP8 |
| F-CRED4 | `s17c_5_credential_bytes_absent_from_state_and_envelope` | §8.8 | Linux | WP8 |
| F-CRED5 | `s17c_5_no_container_uid_matches_cred_source_owner` | §8.8 | 容器 | WP4a-1 |
| F-CRED6 | `s17c_5_cred_cache_rebuilt_after_container_restart` | §8.8 | 容器 | WP4a-1 |
| F-CRED7 | `x5_real_credential_removal_container` | §8.8 | 容器實機 | WP14 |
| F-CRED8 | `s17c_5_credential_refreshed_in_attempt_detected_not_written_back` | §8.8 | Linux | WP8 |
| F-CT1 | `s17d_1_candidate_test_cannot_read_state_db` | §8.8 | Linux root、容器 | WP8 |
| F-CT2 | `s17d_1_candidate_test_cannot_connect_monitor_socket` | §8.8 | Linux root、容器 | WP8 |
| F-CT3 | `s17d_1_candidate_test_cannot_modify_releases_current` | §8.8 | 容器 | WP8 |
| F-CT4 | `s17d_1_candidate_test_receives_no_credentials` | §8.8 | Linux root | WP8 |
| F-CT5 | `s17d_1_candidate_daemon_uses_isolated_state_and_socket` | §8.8 | 容器 | WP8 |
| F-CT6 | `c4_1302_container_parity_candidate_binary_executed` | §8.8 | 容器 | WP14 |
| F-CT7 | `c4_1302_container_build_id_mismatch_is_test_target_mismatch` | §8.8 | 容器 | WP8 |
| F-REL1 | `c8_d_container_hot_switch_running_job_same_generation` | §9.8 | 容器 | WP14 |
| F-REL2 | `c8_d2_incompatible_manifest_refused_requires_drain` | §9.8 | Linux | WP11 |
| F-REL3 | `c8_d2_schema_beyond_daemon_range_requires_image_upgrade` | §9.8 | 共同 | WP1、WP11 |
| F-REL4 | `c8_d3_migration_failure_restores_backup_and_previous_release` | §9.8 | Linux、容器 test | WP11 |
| F-REL5 | `c8_d3_new_core_health_timeout_rolls_back` | §9.8 | Linux | WP11 |
| F-REL6 | `c8_d4_old_db_old_job_harvested_by_new_core` | §9.8 | Linux、容器 | WP11 |
| F-REL7 | `c8_d_daemon_crash_mid_switch_resumes_or_rolls_back` | §9.8 | Linux | WP11 |
| F-REL8 | `s17d_7_promotion_rehash_mismatch_refused` | §9.8 | Linux | WP11 |
| F-REL9 | `c8_d_backup_enospc_refuses_promotion` | §9.8 | 容器 test | WP11 |
| F-REL10 | `s17c_9_release_dir_immutable_and_named_by_digest` | §9.8 | Linux | WP11 |
| F-REL11 | `s17c_9_store_refuses_newer_schema` | §9.8 | 共同 | WP2 |
| F-REL12 | `s17c_9_daemon_and_cli_never_migrate` | §9.8 | 共同 | WP3（WP2 單元案） |
| F-REL13 | `s17c_9_image_builtin_release_adopted_on_image_change` | §9.8 | 容器 | WP11 |
| F-REL14 | `s17c_9_cli_writes_refused_during_release_switch` | §9.8 | Linux | WP3（WP7、WP11、WP12 補 CLI 案） |
| F-REL15 | `v4_database_migrates_to_v5_preserving_rows` | §9.8 | 共同 | WP2 |
| F-REL16 | `daemon_never_calls_open_path_in_container_paths` | §9.8 | 共同 | WP3 |
| F-REL17 | `c8_d_promote_rechecks_digest_after_install_toctou` | §9.8 | Linux | WP11 |
| F-REL18 | `c8_d_new_core_crashloop_rolls_back_pointer` | §9.8 | Linux | WP11 |
| F-REL19 | `c8_d_rollback_refused_when_previous_cannot_read_schema` | §9.8 | Linux | WP11 |
| F-REL20 | `c8_d2_monitor_wire_mismatch_refused` | §9.8 | Linux | WP1、WP11 |
| F-REL21 | `every_migration_after_0005_declares_schema_compat` | §9.8 | 共同 | WP2 |
| F-REL22 | `s17c_9_release_request_processed_by_daemon_cli_has_no_releases_write` | §9.8 | Linux root、容器 | WP11 |
| F-REL23 | `c8_d3_committed_migration_unhealthy_core_restores_backup_bytes` | §9.8 | Linux、容器 test | WP11 |
| F-REL24 | `s17c_9_release_probe_uid_isolated_and_reaped` | §9.8 | Linux root、容器 | WP11 |
| F-REL25 | `c8_d3_release_switch_pauses_git_effects_rollback_converges` | §9.8 | Linux | WP11 |
| F-REL26 | `s17c_9_release_install_rejects_symlinked_or_hardlinked_source` | §9.8 | Linux root、容器 | WP11 |
| F-REL27 | `c8_d2_test_support_release_refused_by_release_daemon` | §9.8 | 共同 | WP1、WP11 |
| F-REL28 | `c8_d3_allow_migration_guard_accepts_only_switched_with_verified_backup` | §9.8 | Linux | WP2、WP11 |
| F-REL29 | `c8_d3_restore_rename_crash_points_converge_to_single_rollback` | §9.8 | Linux | WP11 |
| F-REL30 | `c8_d_backup_vacuum_into_never_overwrites_and_removes_partial` | §9.8 | Linux | WP11 |
| F-REL31 | `c8_d3_business_writes_racing_release_switch_never_lost` | §9.8 | Linux | WP11 |
| F-REL32 | `c8_d2_compat_combines_drain_and_migration_requirements` | §9.8 | 共同 | WP1 |
| F-REL33 | `s17c_9_image_return_a_b_a_reevaluates_current` | §9.8 | Linux | WP11 |
| F-REL34 | `c8_d3_restore_maintenance_lock_blocks_open_before_first_access` | §9.8 | Linux | WP11 |
| F-REL35 | `s17c_9_every_store_open_entry_takes_maintenance_lock_first` | §9.8 | 共同 | WP2（WP3 補案） |
| F-C6S1 | `c6_subset_github_429_waits_only_dependent_claim` | §10.7 | 容器 | WP10 |
| F-C6S2 | `c6_subset_github_403_backoff_monitor_responsive` | §10.7 | 容器 | WP10 |
| F-C6S3 | `c6_subset_executor_config_corruption_in_container` | §10.7 | 容器 | WP14 |
| F-C6S4 | `c6_subset_malformed_pr_observation_isolated` | §10.7 | 容器 | WP10 |
| F-C6S5 | `c6_subset_timeout_classified_in_container` | §10.7 | 容器 | WP14 |
| F-MQ1 | `c7_b_live_target_moves_after_approval_cas_fails_and_rebinds` | §10.8 | Linux | WP9 |
| F-MQ2 | `c7_c_live_strategy_parity_merged_tree_equals_tested` | §10.8 | Linux | WP9 |
| F-MQ3 | `v8_r1_live_external_advance_after_merge_still_done` | §10.8 | Linux | WP9 |
| F-MQ4 | `v8_r2_live_receipt_lost_recovered_without_remerge` | §10.8 | Linux | WP9 |
| F-MQ5 | `v8_live_tree_mismatch_never_done` | §10.8 | Linux | WP9 |
| F-MQ6 | `s12a_head_merged_advances_queue_next_claim_reevaluates` | §10.8 | Linux | WP9 |
| F-MQ7 | `e0_development_claim_reaches_done_via_local_merge` | §10.8 | Linux、容器 | WP9 |
| F-MQ8 | `s17f_6_cleanup_zero_includes_ship_refs_after_done` | §10.8 | Linux | WP9 |
| F-MQ11 | `s7_ship_ref_recycle_after_close_keeps_merge_reconcile_by_expected_result` | §10.8 | Linux | WP9 |
| F-MQ12 | `s7_release_switch_gate_holds_git_effects_until_closed` | §10.8 | Linux | WP9 |
| F-MQ9 | `s12a_claim_repo_mismatch_fail_closed` | §10.8 | 共同 | WP9 |
| F-MQ10 | `s7_merge_intent_reused_after_kill_before_cas` | §10.8 | Linux | WP9 |
| F-GH1 | `x8_monitor_queries_never_call_forge` | §10.8 | Linux、容器 | WP10 |
| F-GH2 | `x8_conditional_refresh_304_reuses_snapshot` | §10.8 | 共同 | WP10 |
| F-GH3 | `x8_forge_budget_exhausted_defers_only_dependent` | §10.8 | 共同 | WP10 |
| F-GH4 | `x8_monitor_module_does_not_reference_forge_lint` | §10.8 | 共同 | WP10 |
| F-GH5 | `x8_backoff_honors_retry_after_and_reset` | §10.8 | 共同 | WP1 |
| F-GH6 | `x8_token_only_in_forge_subprocess_env` | §10.8 | Linux root | WP10 |
| F-GH7 | `x8_no_token_degrades_only_dependent` | §10.8 | 共同 | WP10 |
| F-GH8 | `x8_dependency_scope_only_waiting_claims_requested` | §10.8 | 共同 | WP1 |
| F-GH9 | `x8_refresh_requests_coalesce_per_key` | §10.8 | 共同 | WP3 |
| F-GH10 | `x8_forge_request_counted_before_spawn_survives_crash` | §10.8 | Linux | WP10 |
| F-C9-1 | `c9_delete_requires_fence_stop_second_scan_all_zero_in_order` | §11.1 | Linux | WP12 |
| F-C9-2 | `c9_r1_claim_created_before_fence_detected_by_second_scan_stop` | §11.1 | Linux | WP12 |
| F-C9-3 | `c9_r1_claim_create_after_fence_fails_closed` | §11.1 | Linux | WP12 |
| F-C9-4 | `c9_r2_writer_restart_after_fence_blocked_and_delete_refused` | §11.1 | Linux | WP12 |
| F-C9-5 | `c9_check_failure_preserves_state_table` | §11.1 | Linux | WP12 |
| F-C9-6 | `c9_fence_ineffective_on_one_surface_stops_before_stop` | §11.1 | Linux | WP12 |
| F-C9-7 | `c9_crash_at_each_step_resumes_safely` | §11.1 | Linux | WP12 |
| F-C9-8 | `c9_second_installer_refused_by_lock` | §11.1 | Linux | WP12 |
| F-C9-9 | `c9_new_thala_intake_closed_until_smoke_passes` | §11.1 | 容器 | WP12 |
| F-C9-10 | `c9_installer_container_install_steps_12_to_16` | §11.1 | 容器 | WP12 |
| F-C9-11 | `c9_adapter_refuses_path_outside_declared_root` | §11.1 | Linux | WP12 |
| F-C9-12 | `c9_m4_build_has_no_real_legacy_adapter` | §11.1 | 共同 | WP12 |
| F-C9-13 | `c9_injected_failure_steps_2_to_9_preserves_legacy_digest` | §11.1 | Linux | WP12 |
| F-C9-14 | `c9_shutdown_ack_timeout_stops` | §11.1 | Linux | WP12 |
| F-C9-15 | `c9_abort_allowed_only_before_deletion` | §11.1 | Linux | WP12 |
| F-C9-16 | `c9_supervisor_not_disabled_blocks_delete` | §11.1 | Linux | WP12 |
| F-C9-17 | `c9_dead_lock_holder_requires_recover` | §11.1 | Linux | WP12 |
| F-C9-18 | `c9_installer_next_never_removes_before_all_checks` | §11.1 | 共同 | WP1 |
| F-C9-19 | `c9_restart_check_window_uses_adapter_period` | §11.1 | Linux | WP12 |
| F-C9-20 | `c9_resume_after_kill_in_step_12_reaches_step_16` | §11.1 | 容器 | WP12 |
| F-C9-21 | `c9_resume_after_kill_in_steps_13_to_15_smoke_idempotent` | §11.1 | 容器 | WP12 |
| F-DOC1 | `s17f_5_doctor_reports_disk_per_volume_and_worktree_bytes` | §11.4 | 容器 | WP13 |
| F-DOC2 | `s17f_5_doctor_counts_thala_ref_residue_by_prefix` | §11.4 | Linux | WP13 |
| F-DOC3 | `s17f_5_disk_critical_pauses_launch_running_jobs_continue` | §11.4 | 容器 | WP13 |
| F-DOC4 | `s17f_5_sqlite_full_aborts_transaction_without_partial_state` | §11.4 | 容器 | WP13 |
| F-DOC5 | `s17f_5_worktree_bytes_walk_bounded` | §11.4 | Linux | WP13 |
| F-DOC6 | `s17f_5_disk_warn_only_reports` | §11.4 | 共同 | WP13 |
| F-DOC7 | `s17f_5_ctl_doctor_adds_host_complement` | §11.4 | 容器、Linux | WP4b、WP13 |
| F-DOC8 | `s17f_5_storage_eio_erofs_pauses_launch_without_retry_storm` | §11.4 | Linux root | WP13 |
| F-DOC9 | `s17f_5_host_disk_guard_opens_and_closes_host_disk_gate` | §11.4 | Linux、容器 | WP4b |
| F-RET1 | `s17f_retention_never_deletes_uncollected_runtime_dir` | §11.4 | 共同 | WP13 |
| F-RET2 | `s17f_retention_keeps_cache_referenced_by_retained_jobs` | §11.4 | 共同 | WP13 |
| F-RET3 | `s15_notification_compaction_respects_active_cursor` | §11.4 | 共同 | WP13 |
| F-RET4 | `s17f_retention_keeps_current_and_previous_release` | §11.4 | Linux | WP13 |
| F-RET5 | `s17f_retention_failure_reports_and_retries` | §11.4 | 共同 | WP13 |
| F-RET6 | `s17f_retention_backups_keep_three_not_in_use` | §11.4 | Linux | WP13 |

共 222 個具名 fixture（各章表格；合成稿 v0.2 為 180 個，對抗審查新增 20 個，astra r1 與 SP3 併入新增 17 個，astra r2 新增 3 個，astra r3 新增 2 個；r3 此處的「217」漏計 astra r2 的 3 個，r4 一併更正），另加下表 5 個出關專屬 fixture，合計 227 個（不含 §12.3 另列的 M3 既有測試重跑）。

**astra r1 與 SP3 併入的 fixture 異動**（§0.10、§0.11）：新增 17 個——F-ISO16～F-ISO20、F-SK7、F-CTL5、F-CTL6、F-PI9、F-REL28～F-REL33、F-C9-21、F-GH10；修改 14 個——F-ISO4、F-ISO13、F-ISO15、F-C8C4、F-IMG1、F-IMG10、F-SK4、F-REL7、F-REL10、F-REL14、F-REL23、F-CTL1、F-CTL3、F-VOL4。

**astra r2 的 fixture 異動**（§0.12）：新增 3 個——F-CTL7、F-DR5、F-MQ12；修改 6 個——F-PI9（加 (h)～(l)、(f) 改寫）、F-REL14（逐入口、有效輸入、各 CLI 由擁有包補案）、F-REL25（單一 owner WP11）、F-REL29（加 (d)(e)）、F-REL31（加 `decide` 與兩種修訂、單一 owner WP11）、F-CTL5（註明只涵蓋 gate 提交之後）；改歸屬 2 個——F-DR2、F-DR3（WP11 → WP3）；F-DR1 的 launch 斷言列入 §13.4 延後清單。

**astra r3 的 fixture 異動**（§0.13）：新增 2 個——F-REL34（維護鎖排除「已開檔、尚未取 SQLite 鎖」的連線、rename 後殺還原程序、job 不繼承鎖；WP11）、F-REL35（每個開檔入口先取鎖再開檔；WP2，WP3 補案）；修改 4 個——F-REL16（改歸 WP3、加 `rusqlite::Connection::open` 反例）、F-REL29（(e) 改以維護排他鎖描述、加 (f) 自動回退 guard 的反向案）、F-REL33（(c) 改為手動入口、現役 promotion 為 `healthy`、不得預置）、F-CTL3（加 (d)～(f)：現役 `healthy`／`switched` 的手動還原、`manual_restore` 紀錄列、維護鎖被占用）。

**出關專屬、未列在各章表格的 fixture**：

| ID | fixture | 輸入 | 期望 | 反例 | 平台 | WP |
|---|---|---|---|---|---|---|
| F-X1a | `c5_container_suite_fake_harness` | release image（fake harness）內執行 `crates/thala-daemon/tests/c5.rs` 全部案例 | 全綠，與非容器結果相同 | 容器內 identity 來源失效而 silent success | 容器 | WP14 |
| F-X1b | `c5_container_real_codex_claude_observed_equals_selected` | 容器實機、UID 分離：codex、claude 各一個真實 planning job | observed model＝selected；skill 交付與使用紀錄完整（重做 E4，exit §5 的五項） | 只有同 UID 證據 | 容器實機 | WP14 |
| F-X4a | `x4_real_four_harness_discover_evidence` | 容器實機（有憑證） | codex、claude logged_in 且六欄等於 §6.3；agy（O-02）login unknown；pi（O-01）logged_in | 任一 harness 缺紀錄 → X4 未完成 | 容器實機 | WP14 |
| F-X6a | `s9_6_container_new_skill_visible_real_job` | 容器實機：`sync-skills` 加入探針 skill 後的下一個真實 job | pinned 清單含探針、materialized 數＋1（比照 exit §5 探針驗證，但改由定期掃描觸發） | 需要手動 refresh | 容器實機 | WP14 |
| F-X0a | `x0_prod_image_rerun_evidence` | 編排者本機以 `thala-ctl build` 產生的 prod image（`thala.flavor=prod`）重跑下方「prod 重跑清單」；不提供憑證、不送 prompt（D-28；對抗審查 coverage-2、failure-10） | 清單內每個 fixture 在 prod image 上通過；出關報告記錄 image id、全部 label、Thala 二進位 sha256（須等於同 commit 的 ci-release）與逐條結果 | 只有 ci-release 的 CI 綠；prod 與 ci-release 的 Thala 二進位 sha256 不同 | 容器 prod | WP14 |

### 12.3 出關條件 → fixture（全部列出；狀態判定依 §1.3；A 稿 §12.4 的出關→測試總表併入）

| 出關 | fixture（全部） |
|---|---|
| X1 C5 | F-X1a、F-X1b、F-PI8（pi fake；真實依 O-01） |
| X1 C6 execution subset | F-C6S1～F-C6S5、F-GH2、F-GH3 |
| X1 C8-A | F-C8A1、F-X0a；M3 既有 `c8_a_core_kill_reattaches_same_attempt_same_generation`（非容器回歸） |
| X1 C8-B | F-C8B1、F-C8B3、F-INIT4、F-INIT5、F-X0a；M3 既有 `c8_b_daemon_sigkill_rediscovers_by_durable_identity`（非容器回歸） |
| X1 C8-C | F-C8C1～F-C8C5、F-X0a |
| X1 C8-D | F-REL1～F-REL10、F-REL13、F-REL17～F-REL20、F-REL23、F-REL25、F-REL27～F-REL29、F-REL31～F-REL34、F-X0a |
| X1 C9 | F-C9-1～F-C9-21 |
| X2 | F-C8C1～F-C8C4、F-VOL1～F-VOL5、F-DR1、F-DR3、F-ISO5、F-ISO9、F-ISO11、F-ISO18 |
| X3 | F-CT1～F-CT7、F-ISO1、F-ISO2、F-ISO4、F-ISO12～F-ISO17、F-ISO19、F-ISO20、F-REL8、F-REL17、F-REL22、F-REL24、F-REL26、F-IMG1、F-IMG7、F-IMG9、F-IMG10、F-X0a |
| X4 | F-SNAP6、F-SNAP7、F-SNAP10、F-PI1、F-IMG4、F-IMG8、F-X4a |
| X5 | F-SNAP1～F-SNAP5、F-SNAP8～F-SNAP10、F-Q1、F-Q5～F-Q7、F-CRED7、F-CRED8、F-CTL6 |
| X6 | F-SK1～F-SK7、F-RET2、F-X6a |
| X7 | F-PI2～F-PI7、F-PI9、F-B1、F-B2、F-B5、F-B7、F-B8（F-B5、F-B8 依 O-28 的總量語意） |
| X8 | F-GH1～F-GH10 |
| X9 | F-C9-1～F-C9-21（含鎖 F-C9-8、F-C9-17，越界 F-C9-11，abort F-C9-15，第 12 步續做 F-C9-20，第 13～15 步 smoke 續做 F-C9-21；評審二 blocker J2-B4） |
| S1（範圍） | F-IMG1～F-IMG10、F-INIT1～F-INIT6、F-C8B2、F-CTL1、F-CTL2、F-CTL4、F-CTL5、F-CTL7 |
| S3 每訂閱預留（範圍；無出關條件，Z5） | F-RSV1～F-RSV5、F-Q2～F-Q4 |
| S4（範圍） | F-B3、F-B4、F-B6、F-B9 |
| S5（範圍） | F-ISO3、F-ISO6～F-ISO8、F-ISO10、F-CRED1～F-CRED6 |
| S6（範圍） | F-REL11、F-REL12、F-REL14～F-REL16、F-REL21、F-REL30、F-REL35、F-DR2、F-DR4、F-DR5、F-CTL3 |
| S7（範圍） | F-MQ1～F-MQ12 |
| S10（範圍） | F-DOC1～F-DOC9、F-RET1、F-RET3～F-RET6 |

**prod 重跑清單**（F-X0a；D-28；對抗審查 coverage-2、failure-10）：F-INIT4、F-INIT5、F-IMG1～F-IMG5、F-IMG8、F-IMG9、F-C8A1、F-C8B1、F-C8B3、F-C8C1、F-C8C2、F-VOL1、F-VOL3、F-REL1、F-CT1～F-CT3、F-CT5、F-CT7、F-ISO4、F-ISO12、F-ISO14、F-SNAP6（無憑證，期望 logged_out）。其中 F-IMG2、F-IMG4 **只**在 prod 上有意義（平台「容器 prod」）；其餘在 CI 以 ci-release 跑、出關前再以 prod 重跑一次。C8 類以 `worktree-exec` gate 的長 job 作 workload，不需 harness、不付費；F-REL1 的第二個 release 以只改註解的 commit 建置（source tree 與 sha256 皆不同）。缺任一項 → X1 的 C8-A／B／C／D、X3 為「實作完成、缺實證」（§1.3）。

**M3 測試在容器內重跑**（F6；CI container job 以 image 內的測試 binary 執行，名單）：`tests/c5.rs`、`tests/c6.rs`、`tests/c8.rs`、`tests/lifecycle.rs`、`tests/uid.rs`、`tests/uid_daemon.rs`、`tests/trust.rs`、`tests/skills.rs`、`tests/monitor.rs`、`tests/worktree.rs`（皆在 `crates/thala-daemon/tests/`）。在容器內失敗者記 §14.6 並由對應 WP 修正；不得以「非容器已綠」代替。

### 12.4 CI 步驟（WP0a 建骨架、WP4a-1 啟用）
- **Linux job**：沿用 `.github/workflows/tests.yml` 現有步驟；root-mode 步驟保留 23001～23003（M3 測試），另建 §3.4「CI root-mode 對應」列的每池 2 個 UID、23010、23011、23012（皆帶同號私有群組；23004 維持 M3 的 `thala-test-jobs`）；F-DOC8 的 loop 裝置、`remount,ro` 與 device-mapper，以及 F-ISO15 的 SysV IPC（`ipcmk`／`ipcs`）與 `/dev/mqueue` 殘留也在此步驟；加入 WP8 的 `--ignored` 測試檔（照 M3 作法列舉並比對實跑數，m3-wp11-r6-rulings (a)）。
- **Windows job**：不變；M4 新程式以 cfg 守衛，必須保持全綠（O-08）。
- **container job**（新，Linux）：`docker build` 兩次——ci-release（`THALA_FAKE_HARNESSES=1`，不含 agy 與 pi 的真實檔）與 ci-test（另加 `THALA_TEST_SUPPORT=1`）→ 先跑 F-IMG9（ci-release 必須沒有 test-support 標記、ci-test 必須有）→ 平台「容器」的 fixture 與 §12.3 的 M3 重跑名單在 ci-release 上跑、平台「容器 test」者在 ci-test 上跑 → 上傳 doctor、journal 摘要與兩個 image 的 id 和 label（D-28）。ubuntu-latest runner 是否提供 docker 與足夠磁碟：外部事實、未查證；WP0a 以實際 push 驗證，不可用時依 O-22 改由編排者本機執行並附紀錄（不設 self-hosted），流程見 §12.0「容器測試失敗的回報與重跑」。
- **preflight**：`.project-policy.yml` 的 preflight steps 不含 docker；WP0a 決定是否新增 `docker build` 步驟（T-15）。
- 每次 push 前跑 preflight-ci；合併後等 Linux＋Windows（＋container）CI 結果再推進（owner 既有規則）。

---
## 13. 工作包

### 13.0 交付機制（C 稿 §13 開頭移植；評審三 blocker J3-A1、J3-B3）
- 分支 `feature/m4-core`（來源見 O-00）。每包 `THALA_FEATURE=feature/m4-core scripts/wt.sh add <pkg>`：**一包一 owner、一包一 worktree**（並行 subagent 必須各自 worktree）；合併用 `scripts/wt.sh merge <pkg>`，成功後立即刪 worktree 與分支（`scripts/wt.sh` 在 repo 內存在）。
- Codex 沙箱不能建立 Unix socket、不能寫 `.git`、不能跑 docker 或 sudo、拿不到真實憑證（範圍筆記 §4.5）。交付方式：`scripts/codex-launch.sh <worktree> <prompt-file>` 啟動；完成後 `scripts/codex-harvest.sh <worktree> <jobId> <pkg>` 把未提交變更收成一個 commit（腳本註明「Codex sandbox 不可寫 .git，由回收腳本提交」）；`scripts/gates.sh <worktree> all` 跑五個 gate。三支腳本都在 repo 內。
- 標〔容器〕〔root〕〔實機〕的測試與 socket 整合測試由編排者本機或 CI 實跑；失敗的回報與重跑依 §12.0。

### 13.1 規則（沿用 m3 §13.1，追加契約、容器與擁有權規則）
- **型別集中**：thala-domain 的新 pub 型別與純函式只由 WP1 交付（含 `HarnessKind::Pi`、三處 match 修補、D-23 的 M1 修補）；store 拆兩包（WP2 只動 SQL 與開檔入口，WP3 寫 API）。
- **契約先行、契約不足即停工**（A 稿 §13.1 第 1、2 條）：行為包（WP4a-1～WP13）只能使用已合併的 §4、§9.7 契約；發現需要新欄位、新表、新檔案格式或新 CLI 旗標時停工回報編排者，由編排者決定改 WP1／WP2／WP3 並更新本規格，不得在行為包內自行擴充。
- **WP0b 一次寫定結構**（C 稿 §13.1）：`Cargo.toml` 的 member、各 crate 的 `mod` 宣告與空模組、預切檔、掛點、clap stub 由 WP0b 寫定；之後各包不得改這些檔的結構，只能填自己的模組。
- **預切檔**（A 稿 §13.1 第 3 條）：CLI 新子命令拆到 `crates/thala-daemon/src/cli_m4/{setup,drain,intake,release,budget,retention,forge,health,admin,volume}.rs`（新檔），`cli.rs` 只加分派行；monitor 新狀態欄拆到 `crates/thala-daemon/src/monitor/m4/{gates,release,refresh,api_budget,disk,forge}.rs`（新檔），`monitor/server.rs` 只加呼叫行；`thala-ctl` 子命令拆到 `scripts/container/thala-ctl.d/<子命令>.sh`。
- **檔案擁有權**（G3 平行的前提，§13.4）：`core_loop.rs` 主體歸 WP9，其他包只在檔尾追加子模組或做 WP0b 預留掛點的單行呼叫；`thala-daemon.rs` 主迴圈只呼叫 WP0b 預留的掛點；migration 只由 WP2 撰寫。
- **故障 fixture 先行**：每包先提交預期會紅的 fixture（含反例），再實作到綠；驗收附「先紅後綠」commit 對，紅的理由須對應 §1.1 的「改回即紅的變異點」。
- **每包驗收**：該包 fixture 全綠＋五個 gate（fmt、clippy、test、windows-check、windows-target-clippy）＋merge 後 Linux、Windows（WP4a-1 起加 container）CI 綠並附 run URL；每次 push 前跑 preflight-ci；標〔容器〕者另附編排者本機 docker 實跑紀錄；標〔實機〕者附真實 harness 紀錄（不含憑證與帳號識別）。
- **複雜度標記**：〔跨〕〔I/O〕〔Win〕〔容器〕〔實機〕〔root〕；兩個以上標記＝高複雜度，依 owner 10-09 規則從第 1 輪起加 gpt-6-astra 對抗審查（每題最多 8 輪）。
- **changelog**：只由 WP15 更新 `changelog.d/m4-core.md` 與 `CHANGELOG.md [Unreleased]`（沿用 m3-wp0-dev-01 裁決）。
- **磁碟**：WSL 磁碟剩餘少於 100 GiB 即停止並交接（owner 既有規則）；image 與 build cache 由 host 人工 prune。
- **需編排者授權的既有檔變更**：見 §13.6（規格工作流不自授權）。

### 13.2 spike（不合併，只產出報告；結論寫入 §14.6）

| # | 名稱 | 要回答的問題 | 狀態 | 執行環境 |
|---|---|---|---|---|
| SP1 | `m4-spike-container` | 拓樸、最小 capability、`/proc`、唯讀根、無憑證 discovery、重啟後 store | **已完成**（`sp1-report.md`；結論見 §0.5） | 編排者本機 docker |
| SP2 | `m4-spike-proc-containment` | cgroup v2 委派可行性、setsid 逃逸的找回與回收、環境標記可靠度 | **已完成**（`sp2-report.md`；結論見 §0.5） | 編排者本機 docker |
| SP3 | `m4-spike-git-bind-tcp` | (1) D-2（對抗審查後改寫）：帶 `GIT_OBJECT_DIRECTORY`／`GIT_ALTERNATE_OBJECT_DIRECTORIES` 在 worktree 內 `git commit` 只寫 attempt 目錄；Core UID 以 `pack-objects`→`index-pack --strict` 匯入成功；匯入對毀損、預植同名、懸空引用的物件失敗；candidate-test 可讀匯入後的共用 store、不可寫；(2) 單檔 bind 與目錄 bind 在 host 以 rename 替換或刪除後，容器內的可見性（D-3）；(3) 本機容器能否連到 host dockerd 的 TCP 2375／2376（D-12）；(4) 缺 `.claude.json`／`config.toml` 時 codex、claude 免費命令的行為（只跑免費命令、不送 prompt） | **(1)～(3) 與 bundled SQLite 版本已完成**（2026-10-15，`sp3-report.md`；併入見 §0.11，含兩個新發現的洞與修正）；(4) 未做，併入 WP14 的實機證據 | 編排者本機 docker＋root |
| SP4（新；astra r1 #16） | `m4-spike-quota-capture` | codex rollout 檔是否帶 `token_count.rate_limits`（weekly、5h 的使用率與 reset）、`turn.completed.usage` 的欄位是否完整；claude stream-json 的非阻擋 `rate_limit_event` 是否帶 `unifiedWindows.*.utilization`、結果事件的 usage 欄位 | 待做；**WP7 開工前**完成（取代 v0.3「WP7 開工前以 WP14 擷取的真實輸出核對」，該寫法與 WP14 依賴 WP7 形成循環） | 編排者本機：優先取既有的本機紀錄（codex 的 rollout 檔、claude 的 stream-json 輸出；路徑以 `$HOME` 表示），不足時才跑最少量真實 job（受 O-26 的付費上限）；輸出去識別（刪帳號識別、prompt 內容、nonce）後交 WP7 以 fixture 提交；不合併、不改 repo |

帶憑證的免費命令行為、SP3 (4) 與 codex `--sandbox workspace-write` 在容器內啟動（需送 prompt）不屬 spike，延到 WP14 的實機證據（SP1 §6）。

### 13.3 工作包表

v0.3 與更早段落（§0.4、§0.7 的歷史紀錄）寫的「WP4a」指 WP4a-1 與 WP4a-2 合稱。「實作者」欄：Codex 沙箱能完成的部分（不能寫 `.git`、不能跑 docker、sudo、root／UID 測試、拿不到真實憑證，§13.0）。「驗收者」欄：需 root／UID、loop mount、docker 或真實憑證的 fixture，由編排者本機或 CI（root 步驟、container job）實跑並附紀錄；粗體「編排者驗收」者只認編排者本機紀錄（編排者裁決 2026-10-15，astra r1 後）。

| # | 名稱 | 範圍與交付（擁有的檔案） | 依賴 | 群組 | 複雜度 | 對應 | 實作者 | 驗收者 |
|---|---|---|---|---|---|---|---|---|
| WP0a | `m4-skeleton-spec` | `docs/m4-spec.md` 定稿 commit；naming lint 加入 m4-spec（`crates/thala-domain/tests/naming_lint.rs:19`～`:24`、`:487`）與 `EXACT_WHITELIST` 重生；`rust-toolchain.toml` 鎖 1.96.1；`.github/workflows/tests.yml` 的 container job 骨架（只 build）與 root 步驟池帳號；`.project-policy.yml` 的 `code_paths` 加 `docker/**`、`scripts/container/**`（T-15）；掛點行號重新 grep 報告 | spec 定稿、O-00、O-12、O-18 | G0 | 低〔跨〕（上限 1 個工作日，編排者暫定） | — | Codex 可做 | CI（push 驗證 container job 骨架只 build）；編排者核對掛點行號重新 grep 的報告 |
| WP0b | `m4-skeleton-hooks` | 新 crate `crates/thala-init`（空 main）；daemon 空模組 `schedule.rs`、`gates.rs`、`release.rs`、`merge.rs`、`github.rs`、`installer.rs`、`disk.rs`、`retention.rs`、`uid_lease.rs`、`cred.rs`、`cred_grant.rs`、`agents/pi.rs`；`objects_import.rs`、`storage_fault.rs`、`container.rs`、`release_seed.rs`；thala-git 新檔 `object_import.rs` 的 `mod` 宣告；`cli_m4/*`（含 `restore.rs`）、`monitor/m4/*` 預切檔與 clap stub；domain 空模組 `release.rs`、`forge.rs`；§13.5 的全部掛點（含 `git_effects_open`、`import_attempt`、`object_context`、`probe_tick`、`processes_cleared`（§13.6 第 29 列，已授權））；`gates.rs` 的介面（`load`、`dispatch_open`、`git_effects_open`、gate 開關）與 `release::current_compatible()` 簽名凍結，stub 一律回「開放／相容」、開關為 no-op，分別由 WP3、WP11 填實作（astra r2 #5）；monitor 維護旗標與「等待連線數歸零」的介面（§13.6 第 32 列，WP11 呼叫）；crash point 名稱 `CoreInitBeforeCommit`；`cred.rs` 快取 API 簽名；`docker/`、`scripts/container/thala-ctl` 與 `thala-ctl.d/` 骨架；`config.rs` 的 M4 設定型別與預設值 | WP0a；SP1、SP2 結論（已有） | G0 | 中〔跨〕（上限 2 個工作日，編排者暫定） | — | Codex 可做 | CI（五個 gate） |
| WP1 | `m4-domain-types` | §4.2～§4.10 全部 domain 型別與純函式（含 `volume_set_verdict`、`api_profile_remaining`、`git_effects_allowed`、`BuildFlavorKind` 與 `release_compat` 第 1a 步、`merge_quota_windows` 的 <10% 規則）；`HarnessKind::Pi` 與三處 match；D-23 的 M1 修補（§13.6 第 1 列，已授權：首選排除 pi＋排除後空集合進 API lane；astra r2 後擴充：`SemanticRepair` 沿用同一 pi 時保留並套用 API lane 的進場條件，F-PI9 (h)～(l)）；`release_compat` 兩階段（D-32）；`uid_release_condition` 的分層（§8.1）；domain tests（§12.1 A） | WP0b | G1 | 中高〔跨〕 | 全部 X 的型別前提 | Codex 可做 | CI（共同；含 proptest） |
| WP2 | `m4-store-schema-0005` | `migrations/0005_m4.sql`（§9.7 DDL）；`migrate.rs`（拒絕較新；`migrate_with` 的同交易 seed 參數，D-25）、`connection.rs`（**只 additive**，astra r3 #3：`open_checked`、`open_for_migration`、`open_for_restore`、`try_lock_maintenance_exclusive`、維護鎖的共享端與 `StoreConnectionReceipt`、`StoreError` 的 `MaintenanceInProgress`／`MaintenanceLockInvalid`；**不**限制 `open_path`、不改 `open_read_only`、不啟用 F-REL16，所以 WP2 單獨合併時既有呼叫點照常編譯）；`schema.rs`、`immutability.rs`；`tests/{migration,immutability,constraints}.rs`；0005 含 `image_adoptions`、`uid_leases.processes_cleared_seq`、`release_promotions.backup_sha256` 與 `restored_from_backup` 轉移規則、`release_requests.kind` 的 `manual_restore`（astra r3 #2）；`open_for_migration` 的 `Switched` guard（D-33）；lint F-REL21；F-REL35 的新入口案例 | WP0b、WP1（`SchemaRangeRecord`、`SchemaOpenVerdict`、`schema_open_verdict`；astra r1 #16） | G2 | 中 | S6、F4、G-03 | Codex 可做 | CI（共同） |
| WP3 | `m4-store-api` | 新表的 write／facts 入口（預留同交易、usage 冪等、overrun 計入 remaining、`api_budget_remaining` 改為 profile 總上限語意並在 dispatch 交易內重算（D-14、O-28）、租約、授予、release 請求與 promotion、gate、merge intent、ship ref、forge 請求合併與視窗、volume 身分、刷新鮮度）；`persist_discovery_batch`；`load_cost_view`；**開檔入口的過渡**（astra r3 #3；§13.6 第 6、33 列）：全部正式開檔點改 `open_checked`（cli.rs 六處、`core_loop.rs:71`（含 `:105` `run_loop` 的參數型別）、`bin/thala-daemon.rs:238`），既有 `open_read_only` 與 `open_path` 加維護共享鎖並改回傳 `StoreConnectionReceipt`（唯讀呼叫點只做型別相容）、test-support 暫停鉤子、測試輔助的型別標註；**同包最後一步**把 `open_path` 限 `#[cfg(any(test, feature = "test-support"))]`（thala-store 新增 `test-support` feature，thala-daemon 轉發並供整合測試啟用）並啟用 lint F-REL16；`SUPPORTED_PROTOCOL`＝2；**dispatch gate 的最小實作**（astra r2 #5；原屬 WP11 的 gate 部分前移，消除 WP9／WP11／WP4b 的互等）：gate 開關與查詢的 store 入口、daemon `gates.rs`（`load`（§5.2 第 9 步，含 origin＝down 的自動關閉）、`dispatch_open`、`git_effects_open`，以及供 WP4a-1、WP13、WP11 呼叫的開關）、`cli_m4/drain.rs`（`drain`、`drain status`、`--wait`、`--reopen` 與其拒絕條件；「現役 release 不相容」經 WP0b 凍結的 `release::current_compatible()` 判定，WP11 合併前 stub 回相容）、`cli_m4/intake.rs`；既有業務寫入入口同交易檢查 `ReleaseSwitch`／`IntakeClosed` 並改 cli.rs 五個呼叫點的退出碼對應（§13.6 第 30 列，已授權）；`begin_launch` 交易內的 gate 重檢與租約取得（§13.6 第 31 列，已授權）；smoke claim 同 id 冪等的 store 入口；forge 視窗 spawn 前遞增的入口；`processes_cleared_seq`、`image_adoptions` 的入口 | WP1、WP2 | G3 | 中高〔跨〕 | S3、S4、S6～S8 | Codex 可做 | CI（含 F-DR2、F-DR3、F-DR5、F-REL16、F-REL35 的 `open_read_only`／`open_path` 案，以及 F-REL14 的 store 層與 M3、WP3 CLI 案）；monitor 與 socket 整合由編排者或 CI 實跑 |
| WP4a-1 | `m4-image-init`〔容器〕〔I/O〕〔root〕 | `docker/Dockerfile`、`versions.env`、`uids.env`、`docker/harness/package-lock.json`、版本表與預設設定產生；`crates/thala-init` 實作；daemon 啟動序列 §5.2 第 1～2 步（`container.rs`：容器環境檢查與 docker API 週期探測 `probe_tick`；`DockerApiReachable` gate 經 `gates.rs` 的開關入口，WP3 合併前為 no-op stub，F-IMG10 的 gate 斷言本來就延到 WP8；astra r2 #5）；image flavor（三種 build arg、`--build-info`、test-support 標記，D-28）；release-probe UID 與全部池帳號、同號私有群組烘入；CI container job 啟用（ci-release 與 ci-test 兩個 image） | WP0b（SP1） | G1 | **高** | S1、X1 C8-B | Codex 可寫 Dockerfile、thala-init 與程式（沙箱不能跑 docker） | **編排者或 CI container job**：F-INIT2、F-INIT4、F-INIT5、F-C8B2、F-C8B3、F-C8C3、F-C8C5、F-IMG1、F-IMG3、F-IMG5、F-IMG8～F-IMG10、F-ISO7、F-CRED5、F-CRED6；**編排者本機（prod image）**：F-IMG2、F-IMG4、F-IMG9 的 prod 部分；需要 DB、launch 或憑證快取者依 §13.4「容器 fixture 的啟用時點」延後轉為必跑；其餘 CI |
| WP4a-2 | `m4-container-bootstrap`〔容器〕〔I/O〕 | daemon 啟動序列 §5.2 第 3～5 步：volume 身分（§5.6 決策表、`volume-set.json` 的 `state`）、`layout::ensure_missing()`（objects 布局由 WP8 填）、`db::open_or_init()`；`thala-core --init --volume-set-key`（單一交易，D-25）；`thala volume adopt`（`cli_m4/volume.rs`）；首次 release 種入 `release_seed.rs`（只動檔案系統、不需 release-probe 與 promotion，§9.6 第 1 項；WP11 的 install 重用其後半段）；`release_records`、`image_builtin_releases`、`image_adoptions` 的補記 | WP1、WP2、WP3、WP4a-1 | G4 | 中高 | S1、X2 基礎 | Codex 可寫（沙箱不能跑 docker） | **編排者或 CI container job**：F-VOL1、F-VOL3、F-VOL5；**ci-test 容器**：F-VOL4；其餘 CI |
| WP4b | `m4-host-ctl`〔容器〕 | `scripts/container/thala-ctl` 與 `thala-ctl.d/` 的 build、preflight、up（含 `--resume-fresh`、`--installer-run`、`--expect-volume-key`）、down、restart、reload、init-reset、exec、exec-root、health、logs、sync-creds、sync-skills、seed-repo（含 `--if-same`）、volume-key、disk-guard、doctor；`thala health`（`cli_m4/health.rs`）、`thala admin check-config`／`init-layout --repair`（`cli_m4/admin.rs`）；runbook J1～J7、J10、J12 的實跑紀錄；`down` 先開 `Drain` gate 再檢查（D-19；gate 由 WP3 的 drain CLI 開關）；`sync-creds`／`sync-skills` 的穩定父目錄、同目錄 `mv -f`、`mv -T` 與 entry 層解參照（D-34；SP3 §3） | WP4a-2（間接取得 WP3 的 drain CLI）、WP5（F-CTL6 的憑證輪詢；astra r2 #5）；SP3（已完成） | G5 | 中 | S1、D-12、D-19 | Codex 可寫腳本與 CLI（沙箱不能跑 docker） | **編排者或 CI container job**：F-IMG7、F-CTL1、F-CTL2、F-CTL4～F-CTL7、F-DOC7、F-DOC9（需要 launch 的斷言依 §13.4 延後到 WP8 合併後）；F-SK7 在 Linux CI；runbook J1～J7、J10、J12 由編排者本機實跑並記紀錄 |
| WP5 | `m4-periodic-snapshot`〔I/O〕 | `schedule.rs`（discovery 週期、憑證輪詢）、`cred.rs`（來源目錄同步、tmpfs 快取、sha256 比對）、discovery UID 與暫存 HOME、skill 世代掃描與 `SkillSourceRecord`、機械 skill 使用觀測、discovery 持久化整併、`refresh_freshness`（agent、credential） | WP3 | G4 | 中高 | S2、X4、X5、X6 | Codex 可做單元；daemon 整合需編排者／CI | **編排者或 CI container job**：F-SNAP1、F-SNAP4、F-SNAP6、F-SK4；其餘 CI |
| WP6 | `m4-harness-pi-agy`〔I/O〕〔實機〕 | `harness/pi.json`、`agents/pi.rs`、載入器改讀目錄、agy 出貨表更新、pi 的 C5 identity 與 usage 解析、fake pi、F-SNAP10 | WP3；資源 O-01、O-02 | G4 | 中高 | X4、X7、C5 | Codex 可做 fake 部分 | CI；真實 pi／agy 證據由編排者本機取得（O-01、O-02；計入 WP14 的 F-X4a、F-B7） |
| WP7 | `m4-quota-budget-fallback`〔跨〕 | quota 事件解析與 `merge_quota_windows` 接線、每訂閱預留接線、usage 寫入與 `settlement_for`、pi API 預留與結算、`thala budget api create`（`cli_m4/budget.rs`）、`FallbackTrace` 寫入與呈現、`CostView` 與 `monitor/m4/api_budget.rs`；擁有 `harvest.rs`；pi job 不寫 Quota snapshot；quota 事件欄位以 SP4 的真實輸出 fixture 為準 | WP3、WP6、SP4 | G5 | 中高 | S3、S4、X7 | Codex 可做 domain／store；daemon 整合需編排者／CI | CI；SP4 的真實輸出 fixture 由編排者提供；daemon 整合由編排者或 CI |
| WP8 | `m4-isolation-candidate-test`〔跨〕〔I/O〕〔root〕〔容器〕 | `uid_lease.rs`（租約、分層回收（退出列 → 回收 → `processes_cleared_seq` → 收取 → 清理 → 釋放）、釋放條件 (4)～(6) 的路徑刪除與殘留掃描、降權 `ipcrm`）、`objects_import.rs` 與 thala-git `object_import.rs`（lstat 驗證、逾時、私有 quarantine、`index-pack --strict` 匯入，經 `harvest.rs` 在 `:449` 之前的掛點，D-2）、`wrapper.rs` 的 builder 量測 object context（§13.6 第 27 列）、`cred_grant.rs`（授予、撤銷、digest 偵測；只依 WP0b 定義的快取 API 簽名）、環境白名單、config 範本（含 `safe.directory`）、`ensure_root_layout`（共用 objects 只有 Core 可寫的檢查）、容器模式禁止同 UID、candidate-test 路徑與池、`c4_1302` 容器注入；擁有 `launch.rs`、`wrapper.rs`、`gate_runner.rs`、`skills.rs` 的憑證部分；第一批提交為 F-ISO19、F-ISO13、F-ISO16、F-ISO12、F-ISO4（D-2 驗收） | WP3、WP4a-2；SP3（已完成）；§13.6 第 29 列的授權（收取閘門） | G5 | **高** | S5、X2、X3 | Codex 可寫程式（沙箱不能跑 root／UID 與 docker 測試） | **CI root 步驟或編排者（root／UID）**：F-C8C4、F-ISO1、F-ISO2、F-ISO4～F-ISO6、F-ISO9～F-ISO20、F-CT1、F-CT2、F-CT4；**CI container job 或編排者**：F-C8C4、F-ISO1、F-ISO2、F-ISO4、F-ISO11～F-ISO20、F-CT1～F-CT3、F-CT5、F-CT7；其餘 CI |
| WP9 | `m4-merge-v8`〔跨〕〔I/O〕 | thala-git `execute(Merge)`；`merge_intents`；Core 端 `HeadMerged`；ship ref 登記（FormShipCandidate）；擴充既有 `cleanup_closed_claim_refs` 寫 `recycled_seq`、`ReleaseSwitch` 時只報告（單一刪除者，§10.4）；`core_loop.rs` 的 `git.execute` 前與 `cleanup_closed_claim_refs` 刪除前，經 WP0b 預留的呼叫行使用 WP3 實作的 `gates::git_effects_open`（astra r2 #5）；repo id；E0 劇本；crash point `GitMergeAfterIntentBeforeCas`；擁有 `core_loop.rs` 主體與 `crates/thala-git/src/operation.rs` | WP3（O-05、O-09） | G4 | **高** | S7、X1（Done 劇本） | Codex 可做 git 測試；Core loop 整合需編排者／CI | **CI container job 或編排者**：F-MQ7；F-MQ12（以 WP3 的 store 入口直接開 gate，不需 WP11）與其餘在 CI |
| WP10 | `m4-github-refresh`〔I/O〕 | `github.rs` forge worker、`thala-fake-gh`、forge UID 子程序、ETag／視窗／backoff、`forge_refresh_needed` 的 Core 端接線（`core_loop.rs` 檔尾子模組 `forge_intent`）、`cli_m4/forge.rs`、`monitor/m4/forge.rs`、monitor lint、C6 subset 的 GitHub 半邊；`forge_api_windows.requests` 在 spawn `gh` 之前遞增（D-30） | WP3（O-06、O-21） | G4 | 中高 | S8、X8、X1 C6 | Codex 可做 fake gh 部分 | **CI root 步驟或編排者**：F-GH6；**CI container job 或編排者**：F-C6S1、F-C6S2、F-C6S4、F-GH1；其餘 CI |
| WP11 | `m4-hot-release-c8d`〔跨〕〔I/O〕〔容器〕 | daemon `release.rs`（請求處理、install 的 `openat2` 來源檢查、release-probe UID 探測、promote、狀態機、備份、Core UID 還原 `--restore-from`、image 內建規則、`ReleaseSwitch` 期間的外部效果暫停）、`cli_m4/restore.rs`（`thala volume restore-backup` 與 `--accept-loss` 比較）、`thala-ctl.d/restore-backup.sh`、Core 從 `current` 啟動、`DAEMON_PROTOCOL`、`MONITOR_WIRE`、`thala-core --release-manifest`／`--allow-migration`／`--backup-to`／`--daemon-protocol`、`cli_m4/release.rs`（drain／intake CLI 與 `gates::load` 已移到 WP3，astra r2 #5）、`monitor/m4/{gates,release}.rs`、`thala-ctl.d/{upgrade-image,rollback-image}.sh`、fixture release（test-support）；擁有 `thala-daemon.rs` 的 Core spawn 段；還原的終結改寫（D-26 補強）、還原前的連線排空（呼叫 monitor 維護旗標，§13.6 第 32 列）、維護排他鎖（使用 WP2 的 `try_lock_maintenance_exclusive`／`open_for_restore`；T-45）與資料庫檔排他鎖、journal 切換（§9.5 第 (0)、(4) 步；T-43）、自動回退與手動還原兩個入口及 `manual_restore` 紀錄列（T-46；astra r3 #1、#2）、`release::current_compatible()` 的實作、promotion 到 `Healthy`／`RolledBack` 時經 WP3 的入口關 gate、`--allow-migration` 的 `Switched` guard 與重放（D-33）、`image_adoptions` 與啟動時對 `current` 的相容重判（D-31）、release 檔案模式（§9.2）；install 重用 `release_seed.rs` | WP3、WP4a-2、WP9（F-REL25 需要真實的 `execute(Merge)`；astra r2 #5）；§13.6 第 32 列（已授權） | G5 | **高** | S6、X1 C8-D | Codex 可做 release 與 migration 程式與一般 Linux 測試 | **編排者驗收**：F-REL24（Linux root＋容器：惡意候選的 release-probe 隔離與回收）；**編排者或 CI（root／容器）**：F-REL22、F-REL26、F-DR1、F-CTL3、F-REL6、F-REL13；**ci-test 容器**：F-REL4、F-REL9、F-REL23；runbook J9 由編排者實跑；其餘 CI |
| WP12 | `m4-c9-installer`〔I/O〕 | `bin/thala-installer.rs`、`installer.rs`、`FixtureLegacy`、test-support bin `thala-fake-legacy`（檔案型 surface）、journal、flock＋`InstallerLockRecord`、`resume --recover`（含第 11 步完成後的續做規則）、第 12 步子狀態（`InstallProgressRecord`）、`abort`、`InstallTargetPort` 的 `thala-ctl` 實作、`thala-ctl.d/replace.sh`、`thala submit --smoke`；第 15 步 smoke 固定 claim id 冪等續做（D-29） | WP1、WP3（O-03）；第 12～16 步依 WP4b | G4 | **高**（破壞性語意） | S9、X9、X1 C9 | Codex 可做（檔案型 fixture 在沙箱可跑） | **CI container job 或編排者**：F-C9-9、F-C9-10、F-C9-20、F-C9-21；runbook J11 由編排者實跑；其餘 CI |
| WP13 | `m4-doctor-retention`〔I/O〕 | `disk.rs`（statvfs、有上限走訪、水位 gate、`critical_pauses_launch`）、`storage_fault.rs`（儲存故障閂、退避、寫入探測；Core 端以檔尾子模組接線）、`refs/thala/*` 盤點、`retention.rs`、log 輪替、`cli_m4/retention.rs`、`monitor/m4/{disk,refresh}.rs`、通知 compaction（`core_loop.rs` 檔尾子模組） | WP3 | G4 | 中 | S10 | Codex 可做 | **編排者驗收**：F-DOC8（Linux root：loop 裝置 ext4、`remount,ro`、device-mapper；託管 runner 不支援時一律本機，O-22）；**CI container job 或編排者**：F-DOC1、F-DOC3、F-DOC4、F-DOC7；其餘 CI |
| WP14 | `m4-container-acceptance`〔容器〕〔實機〕 | §12.3 全部容器與容器實機 fixture；M3 測試容器重跑名單；真實 harness 證據（codex、claude；agy、pi 依 O-02、O-01）；runbook J8、J9、J11 實跑；出關報告的證據段；W-1 的 Windows 實機證據（非阻擋，§1.7） | WP4a-1～WP13 | G6 | **高** | X1～X9 | 編排者（Codex 不能跑 docker 與真實憑證） | **編排者本機**：容器 F-C8B1、F-C8A1、F-C8C1、F-C8C2、F-DR4、F-CT6、F-REL1、F-C6S3、F-C6S5、F-X1a；容器 prod F-X0a；容器實機 F-Q5、F-B7、F-CRED7、F-X1b、F-X4a、F-X6a；W-1（Windows 主機，§1.7）；CI 跑 fake 版 |
| WP15 | `docs-m4-final` | m4-spec 偏差表對齊；`docs/m4-exit-report.md`；`changelog.d/m4-core.md`；`CHANGELOG.md`；README（容器部署、`thala-ctl`、新 CLI 子命令，R-16） | WP14 | G7 | 低 | — | Codex 可做 | CI；編排者核對出關報告 |

### 13.4 平行群組、關鍵路徑、檔案擁有權
- **G0**：WP0a → WP0b（SP1、SP2、SP3 已完成）；SP4 由編排者與 G0～G4 並行，必須在 WP7 開工前完成。
- **G1**：WP1 ∥ WP4a-1（WP4a-1 只依賴 WP0b）。
- **G2**：WP2（依 WP1；astra r1 #16：WP2 的開檔入口使用 WP1 交付的 `SchemaRangeRecord` 與 `schema_open_verdict`；astra r3 #3：WP2 只 additive 新增開檔入口，既有入口與呼叫點不動）。
- **G3**：WP3（依 WP1、WP2）。
- **G4**：WP4a-2（另需 WP4a-1）∥ WP5 ∥ WP6 ∥ WP9 ∥ WP10 ∥ WP12 ∥ WP13（皆依 WP3）。
- **G5**：WP4b（另依 WP5）∥ WP8 ∥ WP11（另依 WP9）（三包皆依 WP4a-2；astra r2 #5）；WP7（依 WP6、SP4）。同時開工建議不超過 4 包，優先 WP8、WP11、WP9、WP12（高複雜度、在關鍵路徑上）；WP12 的第 12～16 步容器測試在 WP4b 合併後補跑。
- **G6**：WP14。**G7**：WP15。
- **關鍵路徑**：`WP0a → WP0b → WP1 → WP2 → WP3 → WP4a-2 → WP8／WP11 → WP14 → WP15`。v0.3 的 `max(WP1 → WP3, WP4a)` 漏了 WP2 對 WP1、完整初始化對 WP2／WP3 的依賴（astra r1 #16）；WP4a-1 與 WP1～WP3 並行，不在關鍵路徑上。astra r2 #5 後：WP11 另需 WP9（G4，高複雜度）；WP9 晚於 WP4a-2 合併時，關鍵路徑改為 `WP0a → … → WP3 → WP9 → WP11 → WP14 → WP15`，群組數不變；WP3 因承接 gate 的最小實作而加重，仍在關鍵路徑上。**O-01 晚到時**改走 `WP6（真實半邊）→ WP7 → WP14`，屬外部依賴、編排者無法縮短；此時依 §1.5，X4 與 X7 以「實作完成、缺實證」狀態等待，M4 不出關。**SP4 晚到時** WP7 不得以猜測的欄位開工（§7.3）。
- **依賴圖自檢**（astra r1 #16、r2 #5、r3 #3）：每包只使用依賴欄中已合併包的契約（§13.1）；圖中沒有循環——WP7 需要的真實 quota 輸出改由 SP4 提供（不合併），不再依賴 WP14；首次 release 種入改由 WP4a-2 的 `release_seed.rs` 提供，WP11 只重用。**gate 的歸屬**（astra r2 #5）：gate 的實作（store 入口、業務寫入與 `begin_launch` 的交易內檢查、daemon `gates.rs`、drain／intake CLI）由 WP3 提供，WP0b 只留簽名凍結、恆 open 的 stub。因此 WP4a-1（G1，只依 WP0b）的 `probe_tick` 在 WP3 合併前開關 gate 是 no-op，其 gate 斷言（F-IMG10）本來就延後到 WP8（屆時 WP3 已合併）；WP9 以 F-MQ12 在 WP3 的真 gate 上驗收接線，不需 WP11；F-REL25（需要 promotion 與真實 Merge）只歸 WP11，WP11 依 WP9、WP9 不依 WP11；WP4b 的 `down` 用 WP3 的 drain CLI（經 WP4a-2 間接依賴），F-CTL6 依 WP5；`release::current_compatible()` 的 stub 回相容，WP11 合併前 `drain --reopen` 不會因 release 不相容而拒絕（F-DR3 只測 runtime instance 閘門）。**開檔入口的過渡**（astra r3 #3）：WP2 只 additive 新增入口（含維護鎖與還原用入口），不動既有 `open_path`、`open_read_only` 與其呼叫點，所以 WP2 單獨合併時正式建置照常、F-REL16 尚未啟用；WP3 在同一包內完成全部正式呼叫點遷移（§13.6 第 6 列）與既有入口加鎖（第 33 列），最後一步才把 `open_path` 限為測試、啟用 F-REL16，WP3 合併時五個 gate 與 F-REL16 同時成立；G4 起的各包皆依 WP3，開工時 lint 已生效。維護鎖的排他端只由 WP11（依 WP3）使用，所以不存在「已有還原、卻仍有入口未加鎖」的版本。依賴欄不需新增邊（WP3 原本就依 WP2）；重算後無缺邊、無循環：WP2 → WP3 → {WP4a-2、WP5、WP6、WP9、WP10、WP12、WP13} → {WP4b、WP8、WP11（另依 WP9）、WP7} → WP14 → WP15。§13.6 第 29～33 列皆已授權（第 29、30 列 astra r1 處置後、第 31、32 列 astra r2 後、第 33 列 astra r3 後）。
- **容器 fixture 的啟用時點**（astra r1 #16 的延伸）：容器內的 daemon 要等 WP4a-2 才能完成初始化，launch 要等 WP8 的租約，憑證快取要等 WP5。因此下列 fixture 先由所屬包以 `#[ignore]` 提交（測試碼與期望照寫），由括號內的包在合併時轉為必跑並附實跑紀錄：F-INIT4、F-INIT5、F-C8B2、F-C8C3 的容器半邊、F-IMG8 的 discovery 斷言（WP4a-2）；F-CRED6（WP5）；F-INIT2 的容器案、F-C8B3、F-IMG10、F-CTL1、F-CTL5、F-CTL7、F-DOC9、F-DR1 的 launch 斷言（WP8；WP8 若先合併，則所屬包合併時直接必跑；F-CTL7、F-DR1 為 astra r2 #5 補列）。WP14 開工前檢查：不得仍有任何被延後的 fixture 維持 `#[ignore]`。 F-REL14 的 `submit --smoke`、`budget api create`、`release *` CLI 案不是延後項，而是由擁有該 CLI 的 WP12、WP7、WP11 在合併時加入同一個表驅動測試（WP14 開工前核對齊全）。
- **檔案擁有權**（B 稿 §13.4 移植並補新檔）：

| 檔案 | 擁有者 | 其他包可做的事 |
|---|---|---|
| `crates/thala-daemon/src/core_loop.rs` | WP9 | WP5（discovery 呼叫改單一入口，單行；檔尾 `skill_schedule`）、WP7（檔尾 `fallback`）、WP10（檔尾 `forge_intent`）、WP13（檔尾 `compaction`）；WP11 只改 Core spawn 相關的掛點呼叫 |
| `crates/thala-daemon/src/bin/thala-daemon.rs` | WP0b 預留掛點；Core spawn 段歸 WP11 | WP4a-1（啟動檢查）、WP4a-2（volume 身分、布局、DB 初始化、首次種入）、WP5（排程、憑證快取）、WP8（租約對帳、授予殘留撤銷）、WP13（disk）只填自己的掛點 |
| `crates/thala-daemon/src/bin/thala-core.rs` | WP0b 預留參數解析掛點 | WP4a-1（`--build-info`）、WP4a-2（`--init --volume-set-key`）、WP11（`--release-manifest`、`--allow-migration`、`--backup-to`、`--restore-from`、`--daemon-protocol`）各自新增分支 |
| `crates/thala-daemon/src/cli.rs` | WP0b（分派行） | 各包只改自己的 `cli_m4/*.rs`；WP3 另依 §13.6 第 30 列改五個既有寫入呼叫點（`:387`、`:428`、`:470`、`:541`、`:585`）的錯誤對應 |
| `crates/thala-daemon/src/monitor/server.rs` | WP0b（呼叫行、維護旗標掛點，§13.6 第 32 列）；`SUPPORTED_PROTOCOL` 由 WP3 改 | 各包只改自己的 `monitor/m4/*.rs`；WP11 只呼叫維護旗標介面 |
| `crates/thala-daemon/src/cred.rs` | WP5 | WP8 只呼叫快取 API |
| `crates/thala-daemon/src/gates.rs`（新檔）、`cli_m4/drain.rs`、`cli_m4/intake.rs` | WP3（WP0b 預留恆 open 的 stub；astra r2 #5） | WP4a-1（`DockerApiReachable`）、WP13（`DiskCritical`）、WP11（release 相關的開關）只呼叫開關入口；WP9 只在 WP0b 預留的呼叫行使用 `git_effects_open` |
| `uid_lease.rs`、`cred_grant.rs` | WP8 | — |
| `launch.rs`、`wrapper.rs`、`gate_runner.rs` | WP8（`wrapper.rs` 的 builder 量測只限 §13.6 第 27 列範圍） | — |
| `harvest.rs` | WP7 | WP8 只填三個 WP0b 預留的單行掛點：收取交易後的撤銷；`:403` 之後、`:449` 之前的 `import_attempt`（§13.6 第 27 列）；`:184` 之後的 UID 歸零檢查（§13.6 第 29 列，授權後） |
| `agents/`、`harness/*.json` | WP6 | WP5 只讀 |
| `github.rs`、`thala-fake-gh` | WP10 | — |
| `crates/thala-daemon/src/crash_point.rs` | WP9（新增 merge 切點） | `CoreInitBeforeCommit` 由 WP0b 預留名稱、WP4a-2 實作觸發；F-REL29（還原 rename 前後與 journal 切換之後）與 F-GH10（forge 結果入帳前）需要的切點同樣由 WP0b 預留名稱、WP11／WP10 實作觸發；F-REL34 的「開檔後、第一個 SQL 前」暫停鉤子屬 thala-store（WP3，§9.7），其 rename 後的切點沿用 F-REL29 者；F-CTL7、F-DR5 需要的 `begin_launch` 前後暫停鉤子由 WP0b 預留名稱，store 端由 WP3、daemon 端由 WP8 實作觸發；其他包需要新切點時向 WP9 提出 |
| `crates/thala-daemon/src/worktree.rs` | WP9（`cleanup_closed_claim_refs` 的擴充，§10.4） | 其他包不改 |
| `objects_import.rs`、thala-git `object_import.rs`（新檔）與 `GitCli` 的 object context 建構方式 | WP8 | — |
| `storage_fault.rs` | WP13 | daemon 主迴圈與 Core 只呼叫 |
| `container.rs`（啟動檢查與 docker API 週期探測） | WP4a-1 | WP5 的 `schedule::tick()` 只呼叫 `container::probe_tick()` |
| `cli_m4/restore.rs` | WP11 | — |
| `crates/thala-git/src/operation.rs` | WP9 | — |
| `crates/thala-store/migrations/`、`migrate.rs`、`connection.rs` | WP2 | WP3 只依 §13.6 第 6、33 列改既有入口（`open_read_only`、`open_path` 加鎖與回傳型別、test-support 暫停鉤子、`open_path` 的 cfg 限制；astra r3 #3） |
| `crates/thala-store/Cargo.toml`、`crates/thala-daemon/Cargo.toml` 的 `test-support` feature；以 `Connection` 標註 `open_path` 結果的測試輔助（`crates/thala-daemon/tests/common/monitor.rs:190` 等） | WP0b（Cargo 結構） | WP3 只新增、轉發 feature 與改型別標註（§13.6 第 33 列）；其他包不改 |
| `crates/thala-store/src/write.rs`、`facts.rs` | WP3 | 後續包只呼叫 |
| `docker/` | WP4a-1 | — |
| `release_seed.rs`（首次 release 種入，§9.6 第 1 項）、`cli_m4/volume.rs` | WP4a-2 | WP11 的 install 只呼叫 `release_seed.rs` |
| `scripts/container/thala-ctl`、`thala-ctl.d/` | WP4b | WP11（`upgrade-image.sh`、`rollback-image.sh`、`restore-backup.sh`）、WP12（`replace.sh`）各自新增檔案 |
| `thala-fake-legacy`、`installer.rs`、`bin/thala-installer.rs` | WP12 | — |

### 13.5 掛點（WP0b 預留，避免平行包同改一處；C 稿 §13.4 移植並對齊 §5.2）
- `thala-daemon.rs` 啟動序列（§5.2）：`container::preflight()`（WP4a-1，第 2 步）、`volume::check_identity()`（WP4a-2，第 3 步）、`layout::ensure_missing()`（WP4a-2；objects 布局由 WP8 填，第 4 步）、`db::open_or_init()`（WP4a-2，第 5 步；首次種入呼叫 `release_seed::seed_builtin()`）、`release::startup()`（WP11，第 6 步）、`cred::initial_sync()`（WP5，第 7 步）、`uid_lease::reconcile()`（WP8，第 8 步）、`gates::load()`（WP3，第 9 步；含 origin＝down 的自動關閉；WP0b stub 恆 open；astra r2 #5）。
- `thala-daemon.rs` 主迴圈（`crates/thala-daemon/src/bin/thala-daemon.rs:552` 的 sleep 之前）：`schedule::tick()`（WP5；內部再呼叫 `github::tick()`（WP10）、`disk::tick()`（WP13）、`retention::tick()`（WP13）、`storage_fault::probe_tick()`（WP13）、`container::probe_tick()`（WP4a-1）、`uid_lease::tick()`（WP8：分層回收與清理））、`release::process_requests()`（WP11）。
- `core_loop.rs`：派工前 `gates::dispatch_open(&connection)?`（WP0b 預留呼叫行、stub 恆 open；WP3 實作；這是 Core 建立 Ready 列前的檢查，launch 的權威判定在 `begin_launch` 交易內，§5.7）；`git.execute` 前（`crates/thala-daemon/src/core_loop.rs:5019`、`:5043`）`gates::git_effects_open(&connection)?`（WP0b 預留呼叫行；WP3 實作；WP9 以 F-MQ12 驗收，D-27；astra r2 #5）；檔尾子模組 `skill_schedule`（WP5）、`fallback`（WP7）、`forge_intent`（WP10）、`compaction`（WP13）。
- `launch.rs` 的 launch 準備：`uid_lease::lease()`、`cred_grant::materialize()`（WP8）。
- `harvest.rs`（三個單行掛點，WP8 填）：(a) 收取交易提交後：`cred_grant::revoke()`；(b) `confirmed_exit` 判定（`crates/thala-daemon/src/harvest.rs:176`～`:186`）之後：`uid_lease::processes_cleared(&connection, job)?`，容器模式下未歸零即本輪不收取（astra r1 #3；§13.6 第 29 列，已授權）；(c) `builder_candidate_at_harvest`（`:355`）內，`:403` 的 `head == launch_commit` 判斷之後、`:449` 的 `head_commit` 之前：`objects_import::import_attempt()`（容器模式才動作，D-2；astra r1 #1；§13.6 第 27 列）。v0.3 把 (c) 寫在 `ensure_builder_branch_ref`（呼叫點 `:482`、定義 `:561`）之前，晚於 `:449`～`:480` 的共用 repo 查詢，正常 builder commit 會先被判 `BranchMutation`。
- `wrapper.rs` 的 `measure_workspace_check`（`crates/thala-daemon/src/wrapper.rs:1381`）builder 分支：`objects_import::object_context(&launch)`（WP8 填；容器模式回傳由 `LaunchRecord.env` 取得的 extra env 並先跑 lstat 驗證，Local 回空；§13.6 第 27 列）。
- `worktree.rs` 的 `cleanup_closed_claim_refs` 刪除 ref 之前：`gates::git_effects_open()`（WP9 接線、WP3 實作，D-27）。
- `begin_launch`（`crates/thala-store/src/write.rs:2749`）交易內的 gate 重檢與租約取得：WP3（§13.6 第 31 列；astra r2 #4），不需 daemon 掛點；daemon 的 `launch.rs:982` 沿用既有的「回 false 即不 launch」路徑。
- `monitor/server.rs` 的維護旗標（與全域 stop 分離）與「等待連線數歸零」：WP0b 預留（§13.6 第 32 列）；WP11 在 §9.5 第 (0) 步設起、還原程序退出後解除（astra r2 #2）。
- `release::current_compatible()`：WP0b 預留（stub 回相容）；WP11 實作；WP3 的 `drain --reopen` 呼叫（astra r2 #5）。
- `bin/thala-core.rs` 參數解析：`--init --volume-set-key`（WP4a-2）、`--release-manifest`／`--allow-migration`／`--backup-to`／`--restore-from`／`--daemon-protocol`（WP11）；各 Thala bin 的 `--build-info`（WP4a-1）。
- `thala-store` 開檔入口的維護鎖與 test-support 暫停鉤子：不需 WP0b 掛點——`connection.rs` 的新入口由 WP2 新增、既有入口由 WP3 改（§13.6 第 3、6、33 列；astra r3 #1、#3）；WP11 的還原只呼叫 `try_lock_maintenance_exclusive`／`open_for_restore`，`cli_m4/restore.rs` 的手動入口同樣只呼叫這兩個函式與 `open_checked`。

### 13.6 需編排者授權的 M1～M3 既有檔變更（A 稿 §13.2 與 C 稿 §13.2 合併；規格工作流不自授權）

| # | 檔案與位置 | 變更 | 理由 | 執行包 | 授權狀態 |
|---|---|---|---|---|---|
| 1 | `crates/thala-domain/src/next_step.rs:4041`～`:4078`（`semantic_model`、首選 eligible 與其空集合分支；astra r2 後由 `:4059` 起擴為 `:4041` 起） | (i) 首選 eligible 排除 `harness == "pi"`，只作用於「從其他模型新選擇」：`reason` 為 `SemanticRepair` 且 `semantic_model`（`:4041`～`:4048`）本身就是該 pi 時保留（m1 §6.5 第 4 點 L1437、m1 L1929 的沿用契約；astra r2 #3）；(ii) 依 (i) 保留的 pi（必為 eligible 的唯一一項）在進入 `:4080` 起的選取前另須 `api_fallback == AllowedAfterSubscriptions` 且 `api_budget_remaining > 0`，不成立 → `NoEligibleAgentModel`；授權與獨立性沿用 `:4066`～`:4071` 的既有過濾，並行容量沿用 `:4381`～`:4390` 的既有 `resource_capacity_wait`；(iii) `:4076` 的 `eligible.is_empty()` 分支：「排除前」的 eligible 中有 pi（通過同一組 `reassign_from`、`semantic_model`、`model_independent` 過濾）、`reason` 不是 `SemanticRepair`、`api_fallback == AllowedAfterSubscriptions` 且 `api_budget_remaining > 0` 時，以該 pi 走與 `:4334`～`:4369` 相同的 API lane（不經 JEV 判斷、不查訂閱快照；並行容量不足時經 `resource_capacity_wait` 只等待）；否則照舊 `NoEligibleAgentModel`（前次 model 不是 pi 的 Semantic 修復不得換成 pi）；(iv) API lane 的 pi 選取抽成同檔私有函式供兩處共用，`:4316`～`:4369` 的既有行為不變（含 `:4317` 替換分支的 `SemanticRepair` 限制）。範圍以外的推導一律不改 | D-23；subscription-first（L1507～L1524）；L1555；m1 §6.5 第 4 點；astra r1 #6、r2 #3；**M1 推導唯一的變更** | WP1 | 編排者已授權（2026-10-15，astra r1 後）；(i) 的 `SemanticRepair` 保留、(ii) 與範圍擴為 `:4041` 起：**編排者已授權（2026-10-15，astra r2 後）** |
| 2 | `crates/thala-store/src/migrate.rs:26` | 較新版本回 `SchemaNewerThanBinary` | F4、L1824 | WP2 | 編排者已授權（2026-10-15，astra r1 後） |
| 3 | `crates/thala-store/src/connection.rs:82` 一帶 | **只 additive**（astra r3 #3）：新增 `open_checked`、`open_for_migration`（兩者開檔前取維護共享鎖，回傳 `StoreConnectionReceipt`）、還原用的 `try_lock_maintenance_exclusive` 與 `open_for_restore`、`StoreError` 的 `MaintenanceInProgress`／`MaintenanceLockInvalid`；不動既有 `open_path`、`open_read_only`（兩者加鎖、`open_path` 的 cfg 限制改由第 6、33 列在 WP3 完成） | G-03、D-17、D-26；astra r3 #1、#3 | WP2 | 編排者已授權（2026-10-15，astra r1 後）；改為只 additive 並加維護鎖：**編排者已授權（2026-10-15，astra r3 後）** |
| 4 | `crates/thala-store/src/facts.rs:2584` | `api_budget_remaining` 只計現役 `pi:` 列、扣 overrun、套單 job 預留門檻 | D-14 | WP3 | 編排者已授權（2026-10-15，astra r1 後） |
| 5 | `crates/thala-store/src/write.rs:2481`（`dispatch_job`） | 同交易加 API 預留、每訂閱預留 | L2824 | WP3 | 編排者已授權（2026-10-15，astra r1 後） |
| 6 | `crates/thala-daemon/src/cli.rs:322`、`:385`、`:412`、`:453`、`:525`、`:571`；`core_loop.rs:71`（及 `:105` `run_loop` 的參數型別）；`bin/thala-daemon.rs:238`；`crates/thala-store/src/connection.rs:82`（`open_path`） | 開檔改 `open_checked`；全部遷移完成後，**同包最後一步**把 `open_path` 限 `#[cfg(any(test, feature = "test-support"))]` 並啟用 F-REL16（astra r3 #3：這兩項原屬第 3 列的 WP2，WP2 單獨合併時正式建置會找不到函式） | D-17；astra r3 #3 | WP3 | 編排者已授權（2026-10-15，astra r1 後）；`open_path` 的限制與 F-REL16 移入本列：**編排者已授權（2026-10-15，astra r3 後）** |
| 7 | `crates/thala-domain/src/naming.rs`、`crates/thala-domain/tests/naming_lint.rs:19`～`:24`、`:487` | 加入 m4-spec 與 `EXACT_WHITELIST` | P1 lint | WP0a | 編排者已授權（2026-10-15，astra r1 後） |
| 8 | `rust-toolchain.toml`、`.github/workflows/tests.yml`、`.project-policy.yml` | 鎖 1.96.1；root 步驟加池帳號；container job；`code_paths` | O-12、T-14、T-15 | WP0a | 編排者已授權（2026-10-15，astra r1 後） |
| 9 | `crates/thala-daemon/src/config.rs:15`、`:163` | M4 設定欄位與 `RuntimePaths` additive；Pi 執行檔解析 | §4.11 | WP0b（型別）、WP1（match） | 編排者已授權（2026-10-15，astra r1 後） |
| 10 | `crates/thala-daemon/src/launch.rs:717`、`:1389` | UID 租約取代 persona 固定 UID；Linux 環境改白名單 | §8.1、§8.3 | WP8 | 編排者已授權（2026-10-15，astra r1 後） |
| 11 | `crates/thala-daemon/src/skills.rs:282`、`:1538` 一帶 | 授予與撤銷生命週期 | §8.4 | WP8 | 編排者已授權（2026-10-15，astra r1 後） |
| 12 | `crates/thala-daemon/src/bin/thala-daemon.rs:1940`、`:1043` 與啟動序列 | Core 從 `/releases/current` 啟動；容器模式停用 boot_id 退路；§5.2 新步驟 | §5.2、§9.6 | WP0b（掛點）、WP4a-1、WP4a-2、WP11 | 編排者已授權（2026-10-15，astra r1 後） |
| 13 | `crates/thala-daemon/src/bin/thala-core.rs:98`～`:100` | 新旗標 `--init --volume-set-key`、`--release-manifest`、`--allow-migration`、`--backup-to`、`--restore-from`、`--daemon-protocol`、`--build-info` | §5.2、§9、§3.2 | WP4a-1（`--build-info`）、WP4a-2（`--init`）、WP11 | 編排者已授權（2026-10-15，astra r1 後） |
| 14 | `crates/thala-daemon/src/core_loop.rs:2124`～`:2129`；`crates/thala-git/src/operation.rs:26`～`:31` | 實作 Merge 與其對帳 | §10.1 | WP9 | 編排者已授權（2026-10-15，astra r1 後） |
| 15 | `crates/thala-daemon/src/agents/mod.rs:124` | 載入器改讀目錄 | §7.1 | WP6 | 編排者已授權（2026-10-15，astra r1 後） |
| 16 | `crates/thala-daemon/src/harvest.rs:975`（`settlement_entries`）、`:266`、`:1209` | Usage、`settlement_for`、API 結算、quota 事件 | §7.3、§7.5 | WP7 | 編排者已授權（2026-10-15，astra r1 後） |
| 17 | `crates/thala-daemon/src/bin/thala-daemon.rs:1751`、`core_loop.rs:323` | discovery 持久化整併 | C8 | WP5 | 編排者已授權（2026-10-15，astra r1 後） |
| 18 | `crates/thala-daemon/src/monitor/server.rs:19` | `SUPPORTED_PROTOCOL`＝2 | O-25、D-16 | WP3 | 編排者已授權（2026-10-15，astra r1 後） |
| 19 | `crates/thala-domain/src/resource.rs`（`ResourceFacts`） | additive `subscription_reservations` | §4.3 | WP1 | 編排者已授權（2026-10-15，astra r1 後） |
| 20 | `crates/thala-domain/src/skill.rs`（`SkillListSnapshot`） | additive `source` | §4.10 | WP1 | 編排者已授權（2026-10-15，astra r1 後） |
| 21 | `crates/thala-domain/src/projection.rs`（`DoctorKind`、`DoctorView`、`RuntimeStatusView`、`ClaimStatusView`、`NotificationKind`） | additive 變體與欄位 | §4.10、§3.9 | WP1 | 編排者已授權（2026-10-15，astra r1 後） |
| 22 | `crates/thala-domain/src/agent.rs`（`HarnessKind`）與三處 match（`crates/thala-daemon/src/config.rs:163`、`core_loop.rs:357`、`cli.rs:1255`） | `Pi` | §4.2 | WP1 | 編排者已授權（2026-10-15，astra r1 後） |
| 23 | `crates/thala-domain/src/budget.rs` | additive `BudgetUnitKind`、`settlement_for` 等純函式；不改 `ledger_apply` | D-7、D-13 | WP1 | 編排者已授權（2026-10-15，astra r1 後） |
| 24 | `crates/thala-store/migrations/0004_m3.sql:165` 的 trigger | 0005 重建 `notifications_kind_known` | §3.9 | WP2 | 編排者已授權（2026-10-15，astra r1 後） |
| 25 | `crates/thala-daemon/src/worktree.rs:1987`～`:2053`（`cleanup_closed_claim_refs`） | 刪除成功或 ref 已不存在時寫 `ship_refs.recycled_seq`；`ReleaseSwitch` 未關閉時只報告 | §10.4、D-27；對抗審查 coverage-3、failure-6 | WP9 | 編排者已授權（2026-10-15，astra r1 後） |
| 26 | `crates/thala-daemon/src/core_loop.rs:5019`、`:5043`（`git.execute`） | 呼叫前檢查 `git_effects_allowed` | D-27；對抗審查 failure-6 | WP0b（掛點）、WP9 | 編排者已授權（2026-10-15，astra r1 後） |
| 27 | `crates/thala-daemon/src/harvest.rs:355`（`builder_candidate_at_harvest`）的 `:403` 之後、`:449` 之前；`crates/thala-daemon/src/wrapper.rs:1381`～`:1411`（`measure_workspace_check` 的 builder 分支）；`crates/thala-git/src/cli.rs:37`（`GitCli`，additive 的 object context 建構方式）與新檔 `crates/thala-git/src/object_import.rs` | 容器模式：(i) Core 在 harvest 對該 attempt 的第一個需要新物件的共用 repo 查詢（`:449` 的 `head_commit`、`:464`～`:465` 的 `commit_is_ancestor`、`:473` 的 `candidate_identity_of`、`:480` 的 `touched_paths`、`:482` 的 `ensure_builder_branch_ref`）之前完成 attempt 物件的嚴格匯入（§8.5：lstat 驗證、逾時、租約 UID 已歸零、私有 quarantine、`index-pack --strict`）；匯入失敗走既有 `Failed(BranchMutation)` 路徑並記 doctor `ObjectImportRejected`；`:449`～`:482` 的既有驗證本身不改；(ii) wrapper 的 builder 量測（`:1404` 的 `head_commit`、`:1407` 的 `commit_is_ancestor`）改用 daemon 寫入 `LaunchRecord.env` 的 `GIT_OBJECT_DIRECTORY`／`GIT_ALTERNATE_OBJECT_DIRECTORIES` 作 object context（不讀 job 環境），量測前跑同一 lstat 驗證、每個 git 呼叫有逾時；(iii) thala-git 只 additive 增加帶 object context 的 `GitCli` 建構方式與匯入函式，`isolated_git_command` 先移除繼承變數再套 extra env 的既有順序（`crates/thala-git/src/git_env.rs:70`～`:73`）不改。Local 部署與 Windows 行為不變 | D-2；astra r1 #1；SP3 §1.4；對抗審查 coverage-1、failure-1 | WP0b（掛點、預切檔）、WP8 | 編排者已授權（2026-10-15，astra r1 後） |
| 28 | `crates/thala-store/src/migrate.rs:26`、`:50`～`:51` | `migrate_with` 增加同交易 seed 參數（`--init` 寫 gate 與 `volume_identity`） | D-25；對抗審查 failure-3 | WP2 | 編排者已授權（2026-10-15，astra r1 後） |
| 29 | `crates/thala-daemon/src/harvest.rs:176`～`:186`（`confirmed_exit` 判定之後） | 容器模式：收取在既有 `confirmed_exit` 之外另要求該 job 的 UID 租約已寫 `processes_cleared_seq`（UID 已無存活程序），未寫即本輪不收取（與 `:184` 相同的提前返回）；不改 `confirmed_exit` 本身、不改 `crates/thala-daemon/src/rediscover.rs:67` 的退出列寫入、不改 M1 推導；Local 部署不變 | D-1 的分層；L1032、L2164；astra r1 #3 | WP0b（掛點）、WP8 | **編排者已授權（2026-10-15，astra r1 處置後）**（astra r1 處置新增；未授權時 FM-36 無解，F-ISO18 不能驗收） |
| 30 | `crates/thala-store/src/write.rs` 的既有 CLI 業務寫入入口（依實際呼叫鏈，astra r2 #1）：`submit_claim`（`:1290`；`thala submit`，`crates/thala-daemon/src/cli.rs:387`）、`insert_spec`（`:1142`；`submit --revise-spec`，`cli.rs:428`）、`insert_authorization_version`（`:1373`；`submit --revise-authorization`，`cli.rs:470`）、`request_answer`（`:4726`；`thala decide`，`cli.rs:541`）、`cancel_claim`（`:4567`；`thala cancel`，`cli.rs:585`）、`insert_budget`（`:1491`；M4 的 `budget api create` 經此入口）；以及 `cli.rs` 上述五個呼叫點的錯誤對應 | 在各自既有的 IMMEDIATE 交易內、第一個寫入之前讀 `dispatch_gates`：`ReleaseSwitch` 未關閉 → `StoreError::ReleaseSwitchInProgress`；`submit_claim` 另依 `IntakeClosed` 判 `submit_allowed`（D-18 原本就需要、v0.3 漏列）；`insert_spec`、`insert_authorization_version` 不檢查 `IntakeClosed`（修訂既有 claim 不是 intake，L2417）；只改公開入口，`submit_claim` 交易內共用的 `insert_spec_tx`、`insert_authorization_tx`、`insert_budget_tx` 不重複檢查；`cli.rs` 五個呼叫點把這兩個 `StoreError` 變體對應為退出碼 3 的拒絕（訊息「維護中」或「目前不收新 claim」），其他錯誤維持退出碼 4（`cli.rs:161`～`:166`）；不改其他寫入邏輯。**不在本列**：`insert_decision`（`:3462`，只由 harvest 呼叫，`crates/thala-daemon/src/harvest.rs:349`、`:686`）與 `request_job_cancel`（`:3089`，只由 Core 的取消推導呼叫，`crates/thala-daemon/src/core_loop.rs:551`）是 Core 內部寫入，不加檢查（§5.7）；M4 新增的寫入入口（gate、release 請求、smoke 冪等）屬 WP3 的新程式 | D-18、D-27；astra r1 #9、r2 #1 | WP3 | **編排者已授權（2026-10-15，astra r1 處置後）**；入口清單更正、cli.rs 錯誤對應與修訂分支的 `IntakeClosed` 規則：**編排者已授權（2026-10-15，astra r2 後）** |
| 31 | `crates/thala-store/src/write.rs:2749`（`begin_launch`） | 在既有 IMMEDIATE 交易內、寫 `launch_pending_seq`（`:2781`）之前讀 `dispatch_gates` 並套 `launch_allowed`（§4.6）；不允許 → 回 `Ok(false)`，不寫 `launch_pending_seq`、不寫通知、不取 UID 租約（daemon 沿用 `crates/thala-daemon/src/launch.rs:982` 的既有「不 launch」路徑：隔離本輪準備的目錄、Ready 保留，不是 launch refusal）；容器模式的 UID 租約取得（§8.1；v0.3～r2 已寫在本交易內但未列入本表）與 gate 檢查同一交易，租約池的參數以 additive 方式傳入；既有判斷（state、is_current、claim closure、same-uid opt-in）不改；Local 部署只多 gate 檢查 | D-19；§5.7；§8.1；astra r2 #4 | WP3（store 入口；租約池的選擇由 WP8 自 `launch.rs` 的既有呼叫點傳入） | **編排者已授權（2026-10-15，astra r2 後）**（未授權時 FM-48 無解，F-CTL7、F-DR5 不能驗收） |
| 32 | `crates/thala-daemon/src/monitor/server.rs:144`～`:207`（`spawn_connection`、`serve_connection` 的開檔與迴圈檢查點）、兩個平台 accept 迴圈的呼叫參數（`crates/thala-daemon/src/monitor/unix.rs:96`、`crates/thala-daemon/src/monitor/windows.rs:127`）、`crates/thala-daemon/src/bin/thala-daemon.rs:325`～`:342`（monitor 啟動） | additive 的**維護旗標**，與 daemon 全域 stop（`thala-daemon.rs:325`、`:327` 目前與 monitor 共用同一個旗標）分離：旗標設起時 accept 迴圈接受新連線後不開 DB、立即關閉；既有服務執行緒在與 stop 相同的檢查點結束並釋放各自的 `open_read_only` handle；提供「等待連線數歸零」（沿用既有的連線計數）與解除維護的介面；旗標未設時行為與 M3 相同；Windows 只為編譯一致而傳參數，行為不變 | D-26；§9.5 第 (0) 步；astra r2 #2 | WP0b（掛點）、WP11（呼叫） | **編排者已授權（2026-10-15，astra r2 後）**（未授權時 FM-47 只能靠排他鎖逾時等 monitor 客戶端自行斷線，回退可能無限延後） |
| 33 | 維護鎖的共享端套用到既有開檔入口（astra r3 #1）。`crates/thala-store/src/connection.rs` 的開檔函式：`:73` `open_in_memory`（不涉檔案，不改）、`:82`～`:88` `open_path`、`:91`～`:108` `open_read_only`（新入口 `open_checked`、`open_for_migration`、`open_for_restore` 屬第 3 列）；唯讀開檔點 `crates/thala-daemon/src/cli.rs:618`、`:649`、`:665`、`:850` 與 monitor `crates/thala-daemon/src/monitor/server.rs:207`；CLI 寫入開檔點 `cli.rs:322`、`:385`、`:412`、`:453`、`:525`、`:571`、`core_loop.rs:71`、`bin/thala-daemon.rs:238` 經第 6 列改為 `open_checked` 後即取鎖，本列不另改；以 `Connection` 標註 `open_path` 結果的測試輔助（`crates/thala-daemon/tests/common/monitor.rs:190`，其餘由 WP3 grep 補列）；`crates/thala-store/Cargo.toml:9`～`:11`（`[features]`）與 `crates/thala-daemon/Cargo.toml:29`～`:31`、`:52`（`test-support` 轉發、dev-dependencies） | `open_path`、`open_read_only` 在 `Connection::open` 之前取 `<db>.maint` 的共享鎖、持有到連線關閉（§9.7），回傳型別由 `Connection` 改為 `StoreConnectionReceipt`（`Deref`／`DerefMut`；呼叫點只做型別相容調整，不改行為）；test-support 的「開檔後、第一個 SQL 前」暫停鉤子；thala-store 新增 `test-support` feature（目前只有 `fixtures`），thala-daemon 的 `test-support` 轉發之；thala-daemon 與 thala-store 自身的整合測試（例如 `crates/thala-store/tests/connection.rs`、`busy_retry.rs`、`dual_writer.rs`）以 dev-dependencies 啟用該 feature，不得用 `required-features`（未帶 feature 的 `cargo test` 會靜默略過這些測試而假綠）（`open_path` 的 cfg 限制本身屬第 6 列）；monitor 的維護旗標仍屬第 32 列；Local 部署與 Windows 只多一次檔案鎖（std 檔案鎖 API 兩平台皆有） | D-26；§9.5 第 (4) 步；§9.7；SQLite howtocorrupt §2.5；astra r3 #1 | WP3 | **編排者已授權（2026-10-15，astra r3 後）**（未授權時 FM-49 無解，F-REL34、F-REL35 不能驗收） |
| 34 | `crates/thala-daemon/src/harvest.rs` 的 `harvest_job`（呼叫 `builder_candidate_at_harvest` 之前，只對 builder） | 呼叫前檢查 `gates::git_effects_open`，關閉時本輪不收取此 job、稍後重試：同時擋住 `ensure_builder_branch_ref`（`update_ref_cas` 建 builder branch ref）與 `objects_import::import_attempt`（寫共用 object store），ReleaseSwitch 期間不產生這兩類 git 效果 | D-27 範圍擴充（WP0b Sonnet 審查 #6；位置由 WP0b 第 2 輪改到 `harvest_job`，因 `builder_candidate_at_harvest` 內沒有「本輪不收取」的中性返回值） | WP0b（掛點）、WP3（實作）、WP9（F-MQ12 驗收含此路徑） | 編排者已授權（2026-10-15，WP0b 審查後） |
| 35 | `crates/thala-daemon/src/container.rs` 的 `probe_tick` 簽名與 `crates/thala-daemon/src/schedule.rs` 的呼叫行（WP0b 凍結的掛點） | `probe_tick` 改為接收呼叫端已持有的 `&Connection`（`schedule::tick` 傳入），不得自行開 DB；探測結果經 `gates::set_gate`（WP3 實作）與主迴圈的行程內 doctor 清單輸出，不直接改寫 `daemon-doctor.json`；探測錯誤只記錄不向上傳，DNS 與 connect 有整體逾時上限 | WP4a-1 Sonnet 審查 high #1、#2、medium #5（原實作以 `open_path` 開正式 DB 並 migrate、doctor kind 直接寫檔且被主迴圈覆蓋） | WP4a-1 | 編排者已授權（2026-10-15，WP4a-1 審查後） |

`crates/thala-daemon/src/platform/unix.rs:70` 的 `setgroups(0, NULL)` **不改**：D-2 改寫後 job 不需任何共用群組，清空輔助群組正是需要的行為（對抗審查 failure-7 的不採納部分；F-ISO14 斷言其結果）。

C 稿 §13.2 的第 2 列（`next_step.rs:4336` 的 `> 0` 改 `>= estimated_units`）與第 3 列（`decide_availability` 加預留旗標）**不採用**：D-14 的 store 端 `pi_dispatchable_remaining` 與 §7.4 的 store 端預留扣除已達成同樣效果，不必再改 M1。

**授權狀態**（編排者裁決 2026-10-15，astra r1 後；astra r2、r3 後追加）：第 1～30 列已授權（第 29、30 列於 astra r1 處置後追加授權：無第 29 列則 F-ISO18 的循環等待無解、WP8 卡住；無第 30 列則 F-REL14、F-REL31 無法驗收）；astra r2 後第 1、30 列擴充改寫、新增第 31、32 列，皆**編排者已授權（2026-10-15，astra r2 後）**（無第 31 列則 FM-48 無解；無第 32 列則還原時無法排空 monitor，FM-47 的回退可能無限延後）。astra r3 後第 3、6 列改寫工作包歸屬（開檔入口的過渡，astra r3 #3），新增第 33 列（維護鎖，astra r3 #1），皆**編排者已授權（2026-10-15，astra r3 後）**（無第 33 列則 FM-49 無解，F-REL34、F-REL35 不能驗收）。實作者不得超出列內範圍；需要列外變更時依 §13.1「契約不足即停工」回報。第 1、27 列已依 astra r1 #6、#1 指出的精確範圍擴充改寫；第 1、30 列再依 astra r2 #3、#1 擴充改寫。

### 13.7 前置裁決對照（各包開工前至少要有答案或依編排者暫定）

| 包 | 需要 |
|---|---|
| WP0a | O-00、O-12、O-18、T-15 |
| WP0b | SP1、SP2 結論（已有）、T-01～T-03 |
| WP1 | O-03、O-05、O-07、O-09、O-14、O-15、O-23、O-28、§13.6 第 1 列（已授權）、T-05、T-06、T-07、T-11、T-19、T-23、T-32、T-34 |
| WP2 | WP1 已合併；O-05、O-14、T-05、T-11、T-29、T-36、T-40、T-42、T-45、§13.6 第 3、28 列（已授權；第 3 列 astra r3 後只 additive） |
| WP3 | O-14、O-23、O-28、T-11、T-29、T-39、T-44、T-45、§13.6 第 4～6、30、31、33 列（已授權） |
| WP4a-1 | O-02、O-10、O-11、O-13、O-16、O-17、O-27、T-01、T-02、T-03、T-34、T-37 |
| WP4a-2 | O-24、T-36、T-40 |
| WP4b | O-16、O-17、O-27、O-29、SP3（已完成）、T-31、T-38；WP5 已合併（F-CTL6） |
| WP5 | O-10、O-13、T-09、T-10、T-18 |
| WP6、WP7 | **O-01（資源）**、O-02、O-14、O-23、O-28、T-12、T-23；WP7 另需 SP4 |
| WP8 | O-07、O-10、SP3（已完成）、T-06、T-07、T-13、T-19、T-32、T-41、§13.6 第 27、29 列（已授權） |
| WP9 | O-05、O-09、O-24、§13.6 第 25、26 列（已授權）；WP3 的 gate 實作（依賴欄） |
| WP10 | O-04、O-06、O-21、T-08、T-39 |
| WP11 | O-15、O-25、T-04、T-05、T-21、T-22、T-30、T-33、T-34、T-40、T-42、T-43、T-45、T-46、§13.6 第 32 列（已授權）；WP9 已合併（F-REL25） |
| WP12 | O-03、T-26、T-27、T-28 |
| WP13 | O-19、O-29、T-35 |
| WP14 | O-01、O-02、O-04、O-08（W-1）、O-10、O-20、O-22、O-26、O-30 |

---
## 14. owner 問題、技術選型、風險與裁決列

### 14.1 owner 問題表（範圍筆記 O-00～O-20 逐條，加 O-21～O-26，對抗審查後加 O-27～O-29，astra r1 後加 O-30；O-08 已由編排者裁決，其餘全部「編排者暫定，待 owner 複核」）

「不回覆時」欄：**安全**＝不破壞、不可逆後果與出關翻案皆無；**不足**＝採預設也無法滿足某條出關條件；**翻案風險**＝技術上安全，但 owner 意圖若不同，出關判定會被推翻。

| O | 問題 | 編排者預設（採用／修正範圍筆記） | 理由 | 不回覆時 | 影響的 X |
|---|---|---|---|---|---|
| O-00 | M3 何時合併 main、M4 從哪裡分出 | **採用**：開 `feature/m3-core → main` PR 請 owner 合併；合併後由 main 分出 `feature/m4-core`；合併前沿用本機已有、指向 `121b49b` 的 `feature/m4-core` | M2 也先經 #4 入 main；避免 M4 PR 帶入 456 個 M3 commit | 安全 | 無 |
| O-01 | pi 資源：執行檔來源與版本、Azure 或 LiteLLM、endpoint 與 model、key 交付方式（`LLMSHARE_API_KEY` 是否即是）、API budget 金額 | **採用**：WP6 先以 fake pi 完成出貨表、adapter、fallback 與 budget；真實證據待資源。**補充**：key 一律走憑證來源目錄的檔案（不經 host 環境變數）；budget 單位為 token（T-23），owner 需給 token 上限而非金額 | 本機沒有 pi（sweep-env §1），憑證與端點皆未查到 | **不足**：X4、X7 不能出關；X1 的 C5 只能宣告 codex／claude（§1.5） | X1、X4、X7 |
| O-02 | agy：來源與 sha256、憑證位置、停用自動更新、是否派工 | **採用**：只 discover、`dispatch_enabled=false`；image 內固定 1.3.5（owner 同意時從本機已安裝檔複製並記 sha256）；登入狀態誠實回 unknown。**補充**：CI image 一律 fake agy | X4 只要求 discover；M3 裁決 agy 不派工（m3 §14.5 第 2 項） | 大致安全；但未提供來源時 X4 的 agy 部分只能在編排者本機 image 完成 | X4 |
| O-03 | C9 在 M4 的對象 | **採用並加強**：fixture legacy 跑完十七步；cortex adapter **不編進** M4 任何 build（D-10）；任何 Stop 維持 fence，只有 `abort` 能解除 | 真實 cutover 屬 M6（L2234、L2250）；no-archive（L376） | 安全（零破壞） | X1 C9、X9 |
| O-04 | C6 execution subset 的定義 | **採用**：L256 原文三張 claim × 四種注入，在容器內跑；GitHub 用 fake gh | minimal C6 的超集 | 安全 | X1 C6 |
| O-05 | merge 路徑與 GitHub 寫入權 | **採用**：只在受管 repo 本機 CAS＋MergeReceipt＋V8；不做遠端 push、PR、CloseIssue。**新增後果說明**：PR 觀測在 M4 沒有 production 消費者（Z30），見 O-21 | L2777 未定；不碰遠端可避免誤寫 main；Thala 自己的 PR 由外部主 agent 核准（L1934） | M4 安全；**M5 開跑前必須裁決**（L2186 真實 merge） | X1（Done 劇本）、X8 的實質意義 |
| O-06 | GitHub token 種類、client、budget、backoff | **採用**：`gh` CLI port；唯讀 fine-grained token；每小時 1000 次；retry-after 優先，否則 60→3600 秒倍增。**修正**：所有請求（含 304）都計入 Thala 的 budget，結論不依賴「304 不計 GitHub 額度」這個未查證的外部事實；token 只給 forge UID 子程序（D-4） | X8 只要求不因 monitor 查詢耗盡 | 安全：無 token 時 X8 以 fake gh 驗證 | X8、X1 C6 |
| O-07 | M4 威脅模型等級 | **修正**：採 B（結構隔離），機制為**逐 attempt UID 租約**（D-1）＋**共用 object store 只有 Core 寫、逐 attempt object 目錄、收取時 `index-pack --strict` 匯入**（D-2；對抗審查後取代合成稿 v0.2 的 sticky 方案，方向回到範圍筆記的「alternates＋每 job object 目錄」並加嚴格匯入），取代 cgroup；行為型規避不做 | UID 粒度變細後，M3「不防」清單中的兩項變成結構不可能（前提見 §2.3）；計畫 L1781 寫 `/claim`「per-job UID ownership」；SP2 已驗 D-1（§0.5）；sticky 擋不住 UID 重用與預植物件（對抗審查 coverage-1、failure-1）；D-2 主幹已由 SP3 §1 實測（另補兩個洞，§0.11），WP8 首批 fixture 再驗（§8.5） | **翻案風險**：owner 若要求完整對抗防護，X3、S5 出關被推翻 | X2、X3 |
| O-08 | Windows 真 harness 是否屬 M4 | **編排者裁決（2026-10-15，astra r1 後）**：不是容器出關條件；但 M3 出關報告 §8 第 10、13 項（`docs/m3-exit-report.md:178`、`:181`）已交給 M4，以非阻擋項 **W-1** 承接——驗收＝codex、claude 各一個 Windows 主機真實 job，比照 M3 E4 的五項證據；owner＝編排者；時程＝M4 出關報告前完成，或在出關報告明列為 M6 前置條件；Windows CI 維持全綠，但不得以 CI 綠取代 W-1（§1.7） | 計畫 M4 列沒有 Windows、容器是 Linux；但 M3 交接項不能無聲消失 | 安全（不影響 X 的判定）；未完成時轉為 M6 前置條件 | 無（W-1 不是出關條件） |
| O-09 | 多 repo | **採用**：不做並行；補 `repo_id` 與 `claim.repo` 比對 fail-closed | N1；收掉 M3 的已接受風險 | 安全 | 無 |
| O-10 | 憑證供應與 token 刷新 | **修正**（D-3）：host 同步腳本維護專用目錄，以**目錄**唯讀 bind；daemon 輪詢、tmpfs 快取、逐 attempt 授予、收取即撤銷、**不回寫**。**仍需 owner 確認**：容器與 host 共用同一帳號憑證；若 provider 輪換 refresh token，任一方刷新可能讓另一方失效（偵測訊號為 doctor `CredentialRefreshedInAttempt`，D-22；修復需 host 重新登入） | 單檔 bind 釘住 inode，X5「移除 credential」會永不反映；回寫是快取污染途徑 | **翻案風險**：owner 若不允許共用帳號，X1 C5、X4、X5 的容器實機證據無法取得 | X1、X4、X5 |
| O-11 | Hippo 是否入 image | **採用**：不入 image，no-op | L1614 optional、L1463 不阻擋；沒有元件定義 | 安全 | 無 |
| O-12 | 版本鎖定 | **採用**：codex 0.162.1、claude 2.1.300、agy 1.3.5、Rust 1.96.1、Ubuntu 24.04 digest；容器內重做 E4 證據 | build-id parity 與可重現的前提；M3 證據是 0.161.0 | 安全；鎖 Rust 會改 CI（WP0a 驗證） | X1 C5、X3、X4 |
| O-13 | skills 怎麼進容器 | **採用並加強**：host 腳本只對 entry 解一層參照、目錄樹內部 symlink 原樣保留給 Core 掃描器判定（D-34；astra r1 #2），複製到 `/skills/gen-<n>/`、寫 `.complete`、以相對 symlink `current` 經 `mv -T` 原子切換；掛穩定父目錄、唯讀；不烘進 image | 烘進 image 違反 X6「不重啟即可見」；直接掛 symlink 會斷；半套同步要能偵測（FM-22）；全面解參照會繞過 m3 §9.2 的目錄邊界（FM-43） | 安全 | X6 |
| O-14 | 每訂閱額度預留在 M4 驗收或 M5 | **採用**：M4 實作，store 併發 fixture 驗收；M5 實跑。**補充**：額度預留百分點預設 planner 2／builder 5／reviewer 3，重複扣屬刻意保守 | L1223「MVP就要做」 | 安全 | 無（S3 範圍） |
| O-15 | hot release 範圍 | **採用**：機制＋操作者命令（install、promote 需明確輸入核准 sha256）；promotion 作為獨立 claim workflow 不在 M4 | L1930、L2795 | 安全 | X1 C8-D |
| O-16 | 容器權限 | **採用並加強**：root daemon、`--cap-drop=ALL` 後加回 SP1 §4.3 實測的六項（DAC_OVERRIDE、SETUID、SETGID、CHOWN、FOWNER、KILL）、`no-new-privileges`、非 privileged、不掛 socket、唯讀 rootfs；**新增**：容器內不得連到 host dockerd TCP（D-12），SP3 §2 實測本機 dockerd 只監聽 `127.0.0.1:2375`、預設 bridge 容器不可達、容器內無 docker.sock，`preflight` 預期 `OK`、不需 ack（這是設定事實、不是結構保證，所以探測保留）；`thala-ctl preflight` 在 `up` 前檢查，daemon 啟動時與之後每 300 秒探測（執行中變成可連即開 `DockerApiReachable` gate，對抗審查 failure-13）；可連時 owner 擇一：關閉 TCP 監聽、改綁 127.0.0.1、加防火牆規則，或在設定明示 `docker_api_reachable_ack=true`。**astra r1 #5 後**：探測與 gate 只停新 launch、不影響已在執行的 job，§2.3 把此項降為「偵測並停派工」，出關證據期間 gate 曾開啟者 X3 判未完成；結構隔離另列 O-30 | L1791、L1868；可連 docker API＝完全逃逸 | 不會靜默降級：可連且 owner 不處理 → daemon 拒絕啟動（**不足**：全部 X 無法在容器內驗證）；owner 明示 ack → daemon 啟動但 doctor 常駐 error、X3 判未完成（評審三 blocker J3-B1） | 全部；ack 時 X3 |
| O-17 | host 主 agent 如何下指令與監看 | **採用**：`docker exec <容器> thala …`；socket 不掛出容器 | 不增加暴露面；不違反 N4（docker 在 host） | 安全 | 無 |
| O-18 | 計畫殘文 Z3、Z4、Z6～Z10、Z19 | **採用**：一律以 v0.3.10 新條文為準（§0.3） | 新條文是較晚裁決 | 安全 | 無 |
| O-19 | doctor disk 範圍與門檻 | **修正**（D-9）：兩段水位——warn 100 GiB 只報 doctor；critical 10 GiB 由 daemon 開 `DiskCritical` gate 暫停新 launch（不新增 `LaunchRefusal`／`BlockedReason`），可用量回到 critical 的 2 倍自動關閉；可設 `critical_pauses_launch=false` 改為只告警；build cache 由 host 人工 prune。**對抗審查補充**：容器內水位只涵蓋容器可見的 ext4；WSL2 主機側由 host 端磁碟守衛（O-29）與儲存故障閂負責（§11.2） | 計畫只寫 worktree 用量（L1709）；磁碟滿的重試風暴要擋（FM-18） | 安全：預設只暫停新 launch、不殺 job、空間恢復自動重開（評審三 blocker J3-C3 的部分採納：自動行為保留但可關） | 無（S10 範圍） |
| O-20 | M3 待覆核暫定（C5 rollout 取 model、prompt stdin、scope 恆 true、Q-41 無人工解除、E4 fail-closed） | **採用**：沿用並在容器內重驗 | M4 宣稱「C5 全通」需要這些暫定成立 | **翻案風險**（C5 全通） | X1 C5 |
| O-21（新） | O-05 預設下 PR 觀測沒有 production 消費者（Z30）：M4 是否要做 `CreatePullRequest` live（需寫入 token 與遠端 push），讓 GitHub refresh 有真實依賴者 | **預設不做**：M4 以 fixture 關聯 PR 驗證 X8 與 C6；forge worker 在 production 只刷新 `provider:github`；PR 流程隨 O-05 在 M5 前裁決 | 寫入 token 與遠端 push 擴大 M4 範圍與風險；X8 的機制（budget、ETag、dependency scope、monitor 不打 API）以 fixture 可完整證明 | **翻案風險**：owner 若認為 X8 需要真實依賴者，X8 在 M4 不能出關 | X8 |
| O-22（新） | CI container job 的 runner：GitHub 託管 ubuntu-latest 是否可用 docker 與足夠磁碟（未查證）；不可用時是否允許 self-hosted runner | **預設**：先用託管 runner；不可用時容器 fixture 改由編排者本機執行並附紀錄，不設 self-hosted | 外部事實未查證；self-hosted 涉及 owner 機器與憑證安全 | 安全，但容器 fixture 的「CI 綠」改為「本機紀錄」 | X1～X9 的容器列 |
| O-23（新；A 稿 O-21） | 預算單位語意：claim budget 是否維持 job 單位、pi API budget 是否以千 token 計 | **預設**：claim budget 維持 job 單位（不改 M1 的估計來源）；pi API budget 以千 token 計；超出截斷入帳並記 overrun；不可觀測以預留結算（D-7、D-13） | M1 推導估計每 job `Units(1)`（N-1）；不改 M1 也能讓真實用量入帳 | **翻案風險**：owner 若要 claim budget 也以 token 計，需改 M1 估計來源（屬 M5／M7） | X7、S4 |
| O-24（新；A 稿） | `/git` 用 bare 還是 non-bare | **預設**（astra r1 後維持暫定）non-bare `/git/<repo>/.git`（沿用 M3 的 `root_git_layout_valid`、SP1 與 SP3 已實測）；計畫寫 bare mirrors（L1779），若 owner 要求 bare，WP4a-2／WP8 改以 gitdir 本身檢查並記 §14.6 | Z32 | 安全（布局細節，不影響出關判定） | X1、X3（布局） |
| O-25（新；A 稿） | monitor 協定升為 2、不相容 v1 client | **預設**升為 2；v1 請求回既有的 `MonitorError::ProtocolMismatch` | view 型別皆 `deny_unknown_fields`，新欄位使 v1 client 解碼失敗（N-9）；同 image 的 CLI 一起升版；paulshaclaw consumer 屬 M6 | 安全 | 無 |
| O-26（新；C 稿 O-22） | 真實 harness 付費實跑（C5 實機、X4 實機、UID 分離下的 E4 重做、pi 實機）的核可與次數上限 | **預設**：只跑出關所需的最少 job（codex、claude 各至少一個 planning job；pi 依 O-01），在編排者本機容器內，紀錄去識別 | C5 全通（L2162）與 X4 需要真實證據 | **不足**：未核可時 X1 的 C5 實機、X4 實機列缺實證 | X1、X4、X5 |
| O-27（新；對抗審查 coverage-6） | L1756 寫 thala-init「轉發 SIGTERM 進入 drain」；但 drain 要等 running job 結束（L1833），`docker stop` 的寬限期內做不到（Z27）。SIGTERM 的語意要採哪一種 | **預設**（astra r1 後維持暫定）：SIGTERM＝行程內停止派工＋daemon 優雅關閉，不寫持久 gate、不等 job；完整 drain 由 `thala-ctl down`（先開 origin＝down 的 `Drain` gate 再檢查 0 active，有 active job 時預設拒絕；astra r1 #13 已修正 v0.3 檢查與 stop 之間仍可 launch 的缺口，本預設依賴的「走 `down` 不會誤殺 job」因此成立）與 `upgrade-image`（先 drain）在 stop 之前完成；未 drain 直接 `docker stop` 會終止 job，走 C8-C 恢復（§5.1、§16 第 22 項） | 寬限期內不可能等完長 job；若 SIGTERM 寫持久 `Drain` gate，每次 host 重開機後都要人工 reopen 才會派工 | **安全**：最壞情況是 job 被終止後依 C8-C 新 attempt，claim state 不丟（X2 已證明）。**翻案風險**：owner 若要 SIGTERM 寫持久 `Drain` gate，§5.1、§5.7 與 F-INIT3 改寫，並需定義重開條件 | X1 C8-C、X2 |
| O-28（新；對抗審查 failure-8） | pi API budget 升版時，新 limit 是 profile 的**總上限**還是**增量** | **預設**：總上限。剩餘＝現役 limit −（該 profile 全部版本的未結預留＋已結算＋overrun）；新上限低於已用量時剩餘為 0 並警告（§7.5） | 總量語意下升版不會讓舊用量與 overrun 消失，也不會在 owner 不知情時放大可花金額；增量語意需要 owner 每次自己扣掉已用量 | **安全**：總量語意可花的金額不會超過 owner 設過的最高上限；若 owner 本意是增量，只會比預期少派 pi，不會超支 | X7 |
| O-29（新；對抗審查 failure-9） | host 端磁碟守衛的門檻，以及是否由 owner 在 host 排程定期執行 `thala-ctl disk-guard` | **預設**：門檻 100 GiB（對齊 owner 既有的 WSL「<100G 即 handoff」規則）、遲滯 20 GiB；每次 `up`、`build`、`upgrade-image`、`sync-*`、`doctor` 前自動執行；不設排程（Thala 不管理 host 的排程器） | 容器內 `statvfs` 看不到 C:；host 排程屬 owner 環境 | **安全**：沒有排程時仍有儲存故障閂停止 launch 與退避，代價是低水位告警較晚出現 | 無（S10 範圍） |
| O-30（新；astra r1 #5） | docker API 防護要不要從「偵測並停派工」升為結構隔離：job 啟動前以 host 防火牆或 network namespace 封鎖閘道的 2375／2376，讓已在執行的 job 也連不到 | **預設不做**：維持偵測式（啟動檢查、每 300 秒探測、`DockerApiReachable` gate 只停新 launch），§2.3 據實降級敘述；出關證據期間 gate 曾開啟者 X3 判未完成；SP3 §2 實測本機目前不可達 | 結構隔離需要 NET_ADMIN 或 host 端規則，與 §3.6 的六項 capability 衝突、超出本輪範圍；可達性本來就取決於 owner 的 host 設定 | **翻案風險**：owner 若要求結構隔離，§2.3、§3.6 與 X3 判定需改寫並新增 fixture | X3 |

### 14.2 技術選型（編排者可自定；範圍筆記 T-01～T-18 逐條＋T-19～T-31，對抗審查後加 T-32～T-37，astra r1 與 SP3 後加 T-38～T-42，astra r2 後加 T-43、T-44，astra r3 後加 T-45、T-46）

| T | 選型 | 處置 | 落點 |
|---|---|---|---|
| T-01 | thala-init 形式與 backoff | 採用；**加 SIGHUP 重置**（D-11）、明定不設 subreaper | §5.1 |
| T-02 | runtime instance 來源 | 採用；容器模式停用 boot_id 退路 | §5.4 |
| T-03 | volume 對應 | 採用；加 `/run/thala`、`/run/thala-cred-src`、`/claim/tmp`、`/claim/candidate-test` | §3.3 |
| T-04 | Core 執行路徑 | 採用；**加 image 內建 release 規則**（D-6） | §9.6 |
| T-05 | migration 由誰做 | 採用；**加 daemon schema 範圍**（D-5） | §9.3、§9.7 |
| T-06 | build-id parity | 採用 | §8.7 |
| T-07 | candidate-test 落法 | **修正**：不新增 Persona（同），但改為 CandidateTest **UID 池**，由 `uid_pool_for(persona, local_gate)` 選取 | §8.6 |
| T-08 | GitHub client 與 monitor 邊界 | **修正**：`gh` CLI 不變；執行者改為 daemon forge worker（forge UID），Core 只寫 intent（D-4） | §10.5 |
| T-09 | 刷新週期 | 採用（600／60／1 小時）；**加憑證輪詢 30 秒** | §6.2 |
| T-10 | skill 掃描執行者 | 採用；**加世代目錄與 `.complete`** | §6.5 |
| T-11 | 每訂閱預留資料結構 | 採用（小表、同交易） | §7.4 |
| T-12 | quota 來源 | 採用；claude 事件已有解析基礎，codex 來源未查到 | §7.3 |
| T-13 | process 收容 | **修正**：以逐 attempt UID＋`/proc` UID 掃描取代 cgroup（D-1）；SP2 已驗（§0.5）；環境標記不採用 | §8.1 |
| T-14 | CI | 採用；runner 可用性見 O-22 | §12.4 |
| T-15 | policy 範圍 | 採用：`code_paths` 加 `docker/**`、`scripts/container/**`（WP0a） | §13.3 |
| T-16 | 驗收 repo | 採用：fixture repo；dogfood 屬 M5 | §10.4 |
| T-17 | monitor 交付 | 採用：status／inspect 補 fallback 說明與成本摘要 | §7.2、§7.6 |
| T-18 | skill 使用機械觀測 | 採用：能觀測就用，不擋出關 | §6.6 |
| T-19（新） | UID 租約池大小與範圍 | §3.4 預設；耗盡時等待＋doctor | §8.1 |
| T-20（新） | 共用 objects 保護機制 | **廢止**（對抗審查 coverage-1、failure-1）：sticky＋setgid 擋不住租約 UID 重用與預植物件；由 T-32 取代 | §8.5 |
| T-21（新） | release 身分與簽章 | sha256 命名＋操作者核准值；不簽章 | §9.2 |
| T-22（新） | hot release 與 schema | 同 schema 才熱切；migration 須 drain 且在 daemon 範圍；超出＝image 升級 | §9.3 |
| T-23（新） | budget 單位與超支 | claim budget＝job 單位、pi API budget＝千 token（D-13）；Settle＝min(實際, 預留)；overrun 另記並扣可用額（D-7） | §7.5 |
| T-24（新） | volume 身分 | 四處 `VolumeSetKey` 必須一致 | §5.6 |
| T-25（新） | 磁碟水位 | 兩段＋遲滯 | §11.2 |
| T-26（新） | installer journal | host 端 JSON＋flock；不進任何 SQLite | §11.1 |
| T-27（新） | C9 第 9 步觀察窗 | max(2 × adapter 宣告的 `restart_period_secs`, 30 秒) | §11.1 |
| T-28（新） | installer lock | flock＋`InstallerLockRecord`；持有者已死時一般重跑拒絕，須 `resume --recover`（D-21） | §11.1 |
| T-29（新） | 開檔入口與 schema 相容 | `open_checked`／`open_for_migration`（A 稿命名）＋`schema_compat`（C 稿）＋編譯期 `SchemaRangeRecord`（D-17） | §9.7 |
| T-30（新） | release 請求 | CLI 以 Core UID 寫 `release_requests`，daemon 執行；manifest 以 release-probe UID 取得（D-20；對抗審查 failure-2 修正，原為 candidate-test UID） | §9.4 |
| T-31（新） | host 腳本 | 單一入口 `thala-ctl`、子命令拆檔、退出碼 0／2／3／4／5（D-19） | §3.5 |
| T-32（對抗審查） | 共用 objects 保護 | 共用 store 只有 Core 寫（0755／0444）；逐 attempt object 目錄（租約 UID:core 2750）；收取時 Core UID 以 `pack-objects`→`index-pack --strict` 匯入；匯入後刪除（D-2） | §8.5 |
| T-33（對抗審查） | 未核准 release 的 manifest 探測身分 | 固定 release-probe UID 23012（不綁 job、`uid_leases` 不變）、空環境、rlimit、10 秒逾時、前後 UID 掃描回收（D-20） | §9.2 |
| T-34（對抗審查） | image flavor | prod／ci-release／ci-test；`--build-info` 與 test-support 標記；release daemon 拒收 test-support release（D-28） | §3.2、§12.0 |
| T-35（對抗審查） | 儲存故障閂 | EIO／EROFS／ENOSPC／SQLite I/O 類錯誤即停 launch、退避 1～60 秒、每 30 秒寫入探測、連續 2 次成功解除 | §11.2 |
| T-36（對抗審查） | 首次初始化 | `--init` 單一交易寫 schema、`schema_compat`、`IntakeClosed`、`volume_identity`；`volume-set.json` 的 `state`；§5.6 決策表（D-25） | §5.2、§5.6 |
| T-37（對抗審查） | docker API 探測 | 啟動時與每 300 秒；預設路由閘道與 `host.docker.internal` 的 2375／2376、兩個 socket 路徑；可連即開 gate，連續兩週期不可連自動關 | §3.6、§5.7 |
| T-38（astra r1） | skills 同步 | entry 層解一層參照、`rsync -a`（不 `-L`）、懸空 entry 以世代內懸空 symlink 保留、相對 symlink `current` 以 `mv -T` 切換、掛穩定父目錄（D-34；SP3 §3） | §3.5、§6.5 |
| T-39（astra r1） | forge 額度計數時點 | spawn `gh` 之前在交易內遞增並提交；結果未知不退回（D-30） | §10.5、§10.6 |
| T-40（astra r1） | image 身分與採用 | `image_adoptions` append-only、以最近一次採用判定 image 轉換、啟動時對 `current` 重判相容（D-31） | §9.6、§9.7 |
| T-41（SP3） | attempt 物件匯入的防護 | lstat 驗證（無 symlink／FIFO／socket／裝置、無 `info/*alternates*`、名稱白名單）、逾時 120 秒、UID 歸零後才匯入、Core 私有 quarantine、`.idx` 最後搬入；wrapper 量測同一驗證（§8.5） | §8.5 |
| T-42（astra r1） | 回退還原的提交點 | restore-tmp 內先寫 `rolled_back`、關 `ReleaseSwitch` 再 rename；`restored_from_backup` 的轉移只限此路徑（D-26） | §9.5、§9.7 |
| T-43（astra r2） | 回退還原時現役 DB 的連線處置 | daemon 以與全域 stop 分離的 monitor 維護旗標排空 monitor、關閉自己的連線（進度保證）；還原程序以 `locking_mode=EXCLUSIVE` 取得資料庫檔的 EXCLUSIVE 鎖證明沒有其他連線、以 `journal_mode=DELETE` 讓 SQLite 把 WAL 併入主檔並自行刪除，rename、fsync 目錄後關閉連線並釋放維護排他鎖（astra r3 後刪除 r3 的「rename 後持鎖至少 5 秒」，改由 T-45 的維護鎖排除開檔後尚未取 SQLite 鎖的連線）；取不到鎖（維護排他鎖或資料庫檔的 EXCLUSIVE 鎖）每秒重試、合計上限 30 秒（編排者暫定）後放棄並保持 `RollingBack`（D-26）。**不採**：只 checkpoint 再手動刪 sidecar（checkpoint 之後仍可能有新連線，舊 inode 上的寫入連線關閉時會以檔名刪掉新 DB 的 WAL）；以 SQLite backup API 寫回現役檔（需引入新 feature，與 §9.5「不引入 backup API feature」衝突） | §9.5、§13.6 第 32 列 |
| T-44（astra r2） | dispatch gate 的實作歸屬與 launch 的交易邊界 | gate 的最小實作（store 入口、交易內檢查、daemon `gates.rs`、drain／intake CLI）歸 WP3，WP0b 只留恆 open 的 stub；launch 的權威 gate 判定在 `begin_launch` 交易內，daemon 的預檢只是省工（D-19、D-24） | §5.7、§13.3～§13.5 |
| T-45（astra r3） | 開檔與還原的互斥 | 跨開檔入口的維護鎖 `<db>.maint`：std 檔案鎖 API（`try_lock_shared`／`try_lock`，與 M3 的 `daemon.lock`、`core.lock` 相同；Linux 為 `flock(2)`）；共享端在 `Connection::open` 之前取得、等待上限 `BUSY_TIMEOUT_MS`（5 秒），排他端非阻塞、每秒重試；鎖檔永不 rename 或刪除，擁有者同 `state.db`；正式程式的 `rusqlite::Connection::open*` 只在 `connection.rs`（F-REL16 強制）。**不採**：開檔世代檢查（以 (dev, ino) 比對或 `SQLITE_FCNTL_HAS_MOVED` 發現換代後重開）——每個入口都要在第一個 SQL 之前檢查、仍有檢查與使用之間的窗口，且讓遲到者自行發現換代，不如直接排除該窗口；固定等待——見 astra r3 #1 | §9.5、§9.7、§13.6 第 33 列 |
| T-46（astra r3） | 手動還原的入口與紀錄 | `thala volume restore-backup` 為手動入口：不帶 promotion id、不檢查現役 promotion 狀態，以停機、維護排他鎖（第 (1) 步之前取得）、備份身分與 `--accept-loss` 為契約；restore-tmp 內終結快照中全部未終結的 promotion，並寫一列已處理的 `release_requests(kind='manual_restore')`（最小 DDL 擴充：只在 0005 新表的 CHECK 加一個值）。**不採**：新增 `--require-state` 旗標（`--promotion` 必填即足以區分自動入口）；另建手動還原表（多一張表與 trigger，`release_requests` 已有 origin、payload 與處理結果欄位） | §9.5、§9.7、§9.9 |

**§22 開放實作問題的 M4 處置**：L2758／L2771 service 機制 → 不做（tini／thala-init 取代）；L2762 GitHub client → `gh` CLI（T-08）；L2765 Hippo → 不做（O-11）；L2766 capability schema → 出貨表＋`ApiProfileRecord`；L2768 notification retention → §11.3；L2769 半舊半新 → §11.1 intake gate；L2771 pi profile schema → `ApiProfileRecord`；weekly quota parser → §7.3；GitHub budget 數值 → O-06；L2775 fence 共同 fail-closed → §11.1 第 3 步探測每個 surface；L2777 forge CAS → 本機 CAS（O-05）；L2779 strategy result tree → 本機 Merge 直接前進到 ship ref commit；L2785、L2793 → 殘文（Z19）；L2787 image build／pin → §3.2；L2789 → T-06；L2791、L2809 credential → §8.4；L2795 promotion claim → 不做（O-15）；L2799 PID 1／tini → §3.1、§5.1；L2801 跨 UID inspect／cancel 與 capability → SP1 §4.3 已定案＋§3.6；L2807 runtime instance → §5.4；L2811 release 不可變與原子指標 → §9.2、§9.4；L2813 Core-only 與 drain 的界線 → §9.3；L2822 quota 讀取 → §7.3；L2824 slot＋cost 同交易 → §7.4；L2830 多 repo → M7；L2840 skill 掃描週期 → §6.5；L2846 thala-init → §5.1；L2848 manifest 格式／簽章／user_version → §9.2、§9.3；L2850 備份 → §9.5；L2852 merge receipt → §10.1；L2856 candidate ref 到期 → M4+；L2803、L2805、L2854、L2858 → M3／M1／M5 已處理或屬 M5。

### 14.3 遺留給 M5／M6／M7 的項目

| 項目 | 去向 | 依據 |
|---|---|---|
| 8 張真實 claim、同 repo 3+ 並行實跑、C7-A／B／C 真實 claim、JEV shadow、first-review quality、direct-subagent benchmark、故障注入十類的量測、GitHub 真 token 實跑 | M5 | L2186～L2208 |
| PR 建立與合併（`CreatePullRequest`、遠端 push）、`CloseIssue`；GitHub refresh 的真實依賴者 | M5 前裁決（O-05、O-21） | L2186、L2777 |
| candidate ref 到期掃描與 JEV 資料集引用查詢；GC 讀回實跑 | M4+／M5 | L1729、L1733、L2856 |
| C9 對真實 cortex 的 adapter 與 destructive cutover | M6 | L2234、L2250 |
| paulshaclaw consumer migration、monitor v1 凍結 | M6 | L1407、L2254 |
| Windows 真 harness、Windows 多帳號、service 註冊、多 repo、完整 analytics、promotion 作為 claim workflow、release 簽章 | M7 或 owner 指定 | L2266、L2276、L2795 |
| 遠端主機與 HTTP transport | M8 | L1616、L1426 |

### 14.4 實作風險
1. **D-2 的殘餘風險**：SP2 已驗 D-1 可行（§0.5）；SP3 §1 已實測 D-2 主幹（git 在 worktree 內遵循 `GIT_OBJECT_DIRECTORY` 與 alternates、`index-pack --strict` 由內容重算並驗證連通性），並找到兩個洞（`info/alternates`、FIFO），已以 lstat 驗證、逾時與 UID 歸零前置補上（§0.11）。仍未實測：偽造 `.idx`、驗證到匯入之間的競態實驗（由 UID 歸零前置消除）、大量小物件的匯入耗時（SP3 §5）。日後任一項被推翻，WP8 停工回報編排者，不得退回 job 可寫的共用 store；收取多一步匯入，harvest 變慢（§16 第 3 項）。
2. **codex 無免費 quota 來源**：weekly 可能長期 unknown；依 §17.2 視為可用，代價是只能在真實 quota 錯誤後才換訂閱。
3. **容器內 CLI 行為未實證**：缺 `.claude.json`／`config.toml`、唯讀 rootfs、UID 分離下 codex `--sandbox workspace-write` 能否運作（旗標來源見 m3 §14.6 m3-e4-prep-rulings (d)）都未驗（SP1 §6 也未驗）；WP14 若失敗，可能需要在出貨表範本中補最小設定，屬 harness 層修補。
4. **token 輪換**（O-10）：容器與 host 共用帳號時可能互相讓對方失效；只能偵測。
5. **WSL vhdx**：image 分層、build cache、volume 會使 vhdx 只長不縮（sweep-env §9）；容器內 doctor 看不到 C: 水位，C: 耗盡時寫入回 EIO。M4 以 host 端 `thala-ctl disk-guard`（O-29）與儲存故障閂處理（§11.2）；編排者仍依 owner 既有規則監控，低於 100G 即 handoff。
6. **Windows CI 間歇失敗（J2）**：M4 不處理；若 M4 變更讓它更頻繁，記 §14.6 並另開工作。
7. **fixture release 的真實度**：C8-D3 以 test-support 的 0006 測試 migration 驗證，production 的 M4 範圍內沒有「同 daemon 範圍內的 schema 前進」，實際第一次發生會在之後的里程碑。
8. **EIO 注入依賴 device-mapper**：F-DOC8 的 EIO 案需要 loop＋device-mapper；託管 runner 可能不支援，依 O-22 改由編排者本機執行（EROFS 案不受影響）。
9. **三種 image 都要建**：CI 每次建 ci-release 與 ci-test 兩個 image，磁碟與時間成本上升；prod 重跑（F-X0a）只在出關前由編排者本機做一次。
10. **§13.6 的追加列**：第 29、30 列（astra r1 處置後）、第 31、32 列（astra r2 後）與第 33 列（astra r3 後）皆已授權；任一列被撤回時，FM-36、FM-39、FM-48、FM-47、FM-49 無解，WP8、WP3、WP11、WP4b 的對應 fixture 不能驗收（§13.4）。
11. **SP4 的資料可得性**：若本機既有紀錄沒有 codex 的 `token_count.rate_limits`，需要少量付費實跑（O-26）；仍取不到時 codex 的 quota 維持 unknown（§7.3）。
12. **SQLite 鎖語意（2026-10-15 編排者本機實測，SQLite 3.45.1）**（astra r2 #2）：(a) 另一連線持有讀交易時，`locking_mode=EXCLUSIVE` 下切換 `journal_mode=DELETE` 回 `database is locked`，符合「取不到鎖就不動檔、維持 `RollingBack`、下一輪重做」；(b) 沒有其他連線時切換成功，WAL 內容併入主檔且 `-wal` 被刪除，資料完整，持鎖期間其他連線讀取回 `database is locked`；(c) **`-shm` 不會被刪除**：§9.5 第 (4) 步須在持鎖期間另行刪除 `state.db-shm`（WAL 已併入、DELETE 模式不使用 shm，刪除安全）後才 rename。WP11 仍以 F-REL29 (d)(e) 在 bundled 3.45.0 上實證，行為不符時停工回報。(d) **astra r3 #1 的補充**：(a)～(c) 只涵蓋已取得 SQLite 鎖的連線。SQLite 官方文件〈How To Corrupt An SQLite Database File〉（`https://www.sqlite.org/howtocorrupt.html`，2026-10-15 查閱）§2.5 明載：開啟中的資料庫檔被 rename（或 unlink）、再以原名建立新檔時，兩邊仍以檔名共用 rollback journal 與 WAL，回復或 rollback 可能用到另一個檔的內容而毀損，行為未定義；§1.4 另載主檔與 hot journal 錯配即可能毀損。r3 以「rename 後持鎖 5 秒」推定舊檔開檔者必然失敗，對「已開檔、尚未取 SQLite 鎖」的連線不成立；r4 改以維護鎖排除這個窗口（§9.5、§9.7），WP11 以 F-REL34 在 bundled 3.45.0 上實證。

### 14.5 pi 資源未到位時的處置
見 §1.5。補充：WP6、WP7 的 fake 部分照常合併；`harness/pi.json` 以 `dispatch_enabled=false` 出貨，直到 O-01 到位且 WP14 取得真實證據才改為 true；這段期間 next_step 的 pi 分支不會選到 pi（`allowed_agent_models` 不含 pi），所以 production 不會派出無法執行的 pi job。 §13.6 第 1 列（D-23）已於 2026-10-15 授權（含排除後空集合進 API lane 的分支，astra r1 #6），所以 O-01 到位且 WP14 取得真實證據後即可改為 `dispatch_enabled=true`（§7.2）。

### 14.6 工作包回報的規格偏差與裁決列
（WP15 填寫；格式沿 m3 §14.6。SP1、SP2、SP3 的結論、WP0a 的掛點重新 grep 報告、各包合併時的偏差，各記一列。編排者裁決隨時追加。）

| ID | 偏差／缺口 | 處置（編排者裁決） |
|---|---|---|
| m4-sp1（已完成，2026-10-15） | SP1 結論：thala-init 層必要；六項 capability 為最小集；`/proc` 無 hidepid 可讀 `stat`／`cmdline`；唯讀根需 tmpfs `/tmp`、`/run`；DB 須由 Core 先建立；空 `.git/worktrees` 會消失；UID 須烘進 image；codex shim 需 node 設定；docker exec 需 `THALA_CONFIG` | 合成稿採用（§0.5）；未涵蓋項移 SP3 |
| m4-sp2（已完成，2026-10-15） | SP2 結論：非 privileged 容器內 cgroup 需 init 階段 SYS_ADMIN；獨占 UID＋subreaper＋`/proc` 掃描 kill 可收斂；環境標記不可靠；KILL 必要 | 合成稿採用 D-1、不採 cgroup 與環境標記（§0.5、§8.1） |
| m4-sp3（已完成，2026-10-15） | SP3 結論：D-2 主幹成立，另有兩個洞（`info/alternates` 被採用、FIFO 卡死）與失敗匯入留下的 `tmp_pack_*`；SysV IPC 需降權 `ipcrm`、`/dev/mqueue` 可寫；job 必須 detached HEAD，非 core UID 讀共用 repo 需 `GIT_DIR` 或 `safe.directory`；單檔 bind 看不到替換與刪除、目錄 bind 看不到被掛載目錄本身被替換；本機 dockerd 只綁 `127.0.0.1:2375`、預設 bridge 不可達，容器可達 host 綁 `0.0.0.0` 的服務；bundled SQLite 3.45.0 支援 `VACUUM INTO`；300 MB 單檔匯入約 6 秒、小 commit 毫秒級；(4) 缺設定檔的 CLI 行為未做 | 併入本修訂稿（§0.11 的 S-1～S-15）；(4) 併入 WP14 |
| m4-astra-r1（2026-10-15） | v0.3 定稿草案的 astra 第 1 輪對抗審查 16 條（懷疑者逐條查證皆成立；3 條降為 medium）與「需編排者裁決」段 | 16 條採納並修正；處置表 §0.10；新增 D-30～D-34、FM-36～FM-45、O-30、T-38～T-42、fixture 17 個，修改 14 個；§13.6 第 1、27 列擴充改寫並與第 2～28 列一起標「編排者已授權」，新增第 29、30 列待授權（隨後於 astra r1 處置後授權）；O-08 以 W-1 承接 |
| m4-astra-r2（2026-10-15） | 修訂稿 r2 的 astra 第 2 輪對抗審查 5 條（懷疑者逐條查證皆成立；#1、#2 降為 medium）與「需編排者裁決」段 (a)～(d) | 5 條採納並修正；處置表 §0.12；第 1 輪部分落實項的補完見 §0.10「r3 補完」；新增 FM-46～FM-48、T-43、T-44、fixture 3 個（F-CTL7、F-DR5、F-MQ12），修改 6 個，F-DR2／F-DR3 改歸 WP3；§13.6 第 1、30 列擴充改寫、新增第 31、32 列，皆「編排者已授權（2026-10-15，astra r2 後）」；gate 最小實作移入 WP3、WP11 依 WP9、WP4b 依 WP5；無新增 owner 問題 |
| m4-astra-r3（2026-10-15） | 修訂稿 r3 的 astra 第 3 輪對抗審查 3 條（懷疑者逐條查證皆成立，皆維持 medium）與編排者裁決 (a)～(c) | 3 條採納並修正；處置表 §0.13；前兩輪部分落實項的補完見 §0.10 #8、#16 與 §0.12 #2、#5 的「r4 補完」；新增 FM-49、FM-50、T-45、T-46、pub 型別 `StoreConnectionReceipt`、fixture 2 個（F-REL34、F-REL35），修改 4 個（F-REL16 改歸 WP3 並加反例、F-REL29 加 (f)、F-REL33 (c)、F-CTL3 加 (d)～(f)）；§13.6 第 3、6 列改寫、新增第 33 列，皆「編排者已授權（2026-10-15，astra r3 後）」；WP2 只 additive，`open_path` 限制與 F-REL16 移到 WP3；無新增 owner 問題 |
| m4-sp4（已完成，2026-10-15） | codex、claude 的 quota 與 usage 真實輸出擷取（WP7 前置，§13.2） | codex：rollout `token_count.rate_limits`（primary weekly：`used_percent`、`window_minutes`=10080、`resets_at`；secondary 可為 null 或 5h；972 個 rollout、3 種結構變體）；claude：stream-json `rate_limit_event.rate_limit_info.unifiedWindows.{five_hour,seven_day}.{utilization,resetsAt}` 與 `result.usage`／`total_cost_usd`（E4 實跑樣本）。去識別樣本與對應規則交 WP7 建 fixture；不需付費實跑（O-26 不觸發） |
| m4-synth（2026-10-15） | 三稿合成：主幹 B；移植 A 21 項、C 22 項；處置 46 條 blocker；評審未列的修正 N-1～N-9 | 合成稿全文；待 owner 複核 §14.1 |
| m4-adversarial（2026-10-15） | 合成稿 v0.2 的對抗審查 19 條（覆蓋面 6、故障面 13） | 採納並修正 17、部分採納 2（failure-7、failure-13）、不採納 0；處置表 §0.9；新增 D-25～D-29、O-27～O-29、T-32～T-37、§13.6 第 25～28 列、20 個 fixture；待 owner 複核 |
| m4-wp0-grep（2026-10-15） | WP0a 以 M4 分支基準（`121b49b`）重新 grep §13.5、§13.6 引用的掛點行號（報告在編排者暫存，不進 repo） | 內容全部相符；兩處行號落差已更正：`harvest.rs:449`→`:450`（`head_commit` 呼叫點）；API lane 起點範圍收緊（§13.6 第 1 列改為 `next_step.rs:4041`～`:4078`）。§13.6 第 24 列（`0004_m3.sql:165`）由 WP2 自行核對 |
| m4-astra-r1～r4（2026-10-15） | Codex astra 對抗審查四輪：16 → 5 → 3 → 2 項（high 9 → 2 → 0 → 0） | 全部採納（處置表 §0.10、§0.12、§0.13、§0.14）；編排者裁決：§13.6 第 1～35 列授權、O-08 改非阻擋項 W-1、工作包分實作者／驗收者、保留 M1 SemanticRepair 沿用、gate 最小實作歸 WP3、flock 維護鎖、手動還原獨立入口、open_path 限制移到 WP3；規格定為 v1.0 |
| m4-sp3（已完成，2026-10-15） | SP3：D-2 per-attempt object 目錄＋Core 嚴格匯入成立，另找到 `info/alternates` 滲入與 FIFO 卡死兩洞；dockerd TCP 只綁 127.0.0.1；單檔 bind 看不到 rename 替換；SQLite 3.45.0 支援 VACUUM INTO | 併入 §8.5（lstat 驗證、timeout、私有 quarantine）、§8.1（/tmp、/dev/shm、/dev/mqueue、SysV IPC 由 daemon 掃除）、§3.6／O-16、§8.4（掛父目錄＋current symlink）、§9.5；併入表 §0.11 |
| m4-sqlite-lock（2026-10-15） | 編排者本機實測 SQLite 3.45.1 的 EXCLUSIVE 與 journal_mode 切換語意 | 有讀交易時取不到鎖；無其他連線時 WAL 併入並刪除、`-shm` 殘留須在持鎖期間刪除（§14.4 第 12 項）；WP11 仍以 F-REL29 (d)(e) 在 bundled 3.45.0 上實證 |
| m4-wp0a-merge（2026-10-15） | WP0a `m4-skeleton-spec`：m4-spec v1.0、naming lint 納入 m4-spec（`EXACT_WHITELIST` 依 m1～m4 重生為 347 項）、`rust-toolchain.toml` 鎖 1.96.1（補 rustfmt、clippy 與 `x86_64-pc-windows-gnu` target，原檔缺少時 Windows gate 失敗）、CI container job 骨架（ci-release build）、root 步驟池帳號、policy `code_paths` 加 `docker/**`、`scripts/container/**` | 一次性分支 CI r1（`ca2e318`，run 38726444648）linux、windows、container 三 job 全綠；合併 feature/m4-core。preflight 的 docker 步驟延後到 WP4a-1 決定 |
| m4-wp0b-r1-rulings（2026-10-15） | WP0b Sonnet 審查 7 項 | 全部採納：CI 依 rust-toolchain.toml 安裝 1.96.1；`M4Command` 每變體帶子檔 `XxxArgs` 與 `run`、cli.rs 單一分派臂、stub 子命令隱藏；掛點簽名凍結（`import_attempt` 帶 connection／config／git 並區分拒絕與 IO 錯誤、`lease`／`materialize`／`revoke` 帶 connection 與 config）；`dispatch_open`／`git_effects_open` 回 `io::Result<bool>`，關閉時略過而非中止；`uid_lease::lease` 改名 `lease_apply`（租約在 `begin_launch` 交易內取得，第 31 列）；harvest 建 builder ref 納入 D-27（§13.6 第 34 列）；`run_git_operation_with_state` 的第三個 `git.execute` 呼叫點補掛點；`uid_pools`、`api_profiles` 兩個設定欄位因型別屬 WP1 改由 WP1 補；tests/common 的 struct literal 補欄屬 additive 修補；changelog 依 §13.1 只由 WP15 彙整（WP0a 的 fragment 由 WP15 併入 `m4-core.md`）；第 2 輪實作偏差（編排者採納）：第 34 列掛點位於 `harvest_job`；`import_attempt` 以 `io::Result<bool>` 區分拒絕（`Ok(false)`）與 IO 錯誤，未新增 pub 型別；`builder_candidate_at_harvest` 多 `paths` 與 `object_import_timeout_secs` 參數；`CliError` 改 `pub(crate)` 供子檔回傳；`lease_apply` 註解避開 `begin_launch` 字樣（`inspect.rs` 守門測試限該字樣只出現在 launch.rs） |
| m4-wp0b-r2-rulings（2026-10-15） | WP0b 第 2 輪 Sonnet 確認審查 4 項 | (1) high 採納：`run_git_operation_with_state` 的 `git_effects_open` 移到 intent 持久化（`record_git_operation_requested`、`insert_git_operation`）之前，關閉時不寫 intent、下一輪由推導重新產生——對帳路徑只觀察不重新執行，且會在寬限期後把未執行 intent 記為 `core-ref-not-observed` 失敗；(2) CI Setup Rust 改明確 `rustup toolchain install 1.96.1 --profile minimal …` 並斷言與 toolchain 檔一致；(3) 第 34 列的 harvest 閘門對所有 builder 收取一律延遲（含不產生 git 效果的路徑）為已接受取捨：只延遲不遺失，ReleaseSwitch 期間多佔 builder 與 worktree 容量；(4) `dispatch_open` 在交易外檢查，權威判定在 `begin_launch` 交易內（第 31 列），WP3 確認 `dispatch_job` 同交易檢查。建議（不強制）：WP3 之前把 `builder_candidate_at_harvest` 的 `paths`、逾時收成小 struct |
| m4-wp1-r1-rulings（2026-10-15） | WP1 第 1 輪：新增欄位與 `HarnessKind::Pi` 使 thala-store 等既有 struct literal／match 無法編譯；spec_gap：`queue_event_after_merge` 取不到 `ready_seq`、`api_profile_login_state` 的合法條件未定 | (a) 允許 WP1 在任何 crate 做機械性修補（補新欄位中性預設、Pi 分支中性行為），不得改既有行為與既有測試期望值；(b) `queue_event_after_merge` 增加 `ready_seq: Seq` 參數，由呼叫端（WP9）自 merge queue entry 取得；(c) pi profile 合法＝名稱、base URL、key 路徑非空、model 清單非空、單位 KiloTokens、reserve 為正、budget version 存在 |
| m4-wp1-r2-rulings（2026-10-15） | WP1 Sonnet 審查 11 項（F-PI4 假綠、F-PI9 缺案、SemanticRepair 找不到前次 job 放行 pi、fallback_trace 與推導不一致、merge_quota_windows 兩缺陷、volume_set_verdict 缺第 8 列、schema compat 語意、release_compat 缺 fixture、pi capability 非中性、forge key、first_scan） | 全部交 WP1 第 3 輪修正。裁決：(a) fallback_trace 等於推導；推導與 trace 都不扣預留，預留只在 store 的 `dispatch_job` 同交易強制（WP3、§13.6 第 5 列），M1 推導不因預留改變；(b) 「<10%」指剩餘 <10（用量 >90）；(c) `schema_open_verdict` 照 D-17：DB 版本高於 binary 時以 binary 版本對 compat 的 `min_reader`／`min_writer` 判定；(d) `ForgeObjectKey` 的 repo 用 `repo_slug`，`forge_refresh_needed` 加 slug 參數；(e) `first_scan` 由第一個 Scanned 寫入、StopLegacy 後寫 `post_shutdown_scan`；(f) §4.10 的若干投影型別實作在 `release.rs` 而非 `projection.rs`，名稱一致，接受 |
| m4-wp4a1-r1-rulings（2026-10-15） | WP4a-1 第 1 輪：本機 docker 實建失敗（apt 憑證順序）、Sonnet 9 項、astra 8 項（含共用建置階段未定義 UID）、跨包契約缺口（DockerApiReachable 屬 WP1、refresh_freshness 寫入屬 WP3）、F-INIT6 與 prod 驗收歸屬 | 全部交第 2 輪。裁決：(a) doctor 項目經主迴圈行程內清單輸出，kind 待併入 WP1 後接上；(b) refresh_freshness 由 WP3 接線，WP4a-1 只保存探測結果並呼叫 `gates::set_gate`；(c) F-INIT6 移歸 WP4b，prod image 完整驗收延到 WP14，不得以缺件案例計通過；(d) WP4a-1 依賴改為 WP0b＋WP1；`probe_tick` 簽名依 §13.6 第 35 列；`Cargo.lock` 新增 thala-init 的 libc 依賴採納 |
| m4-wp1-r3-rulings（2026-10-15） | WP1 第 3 輪 spec_gaps：weekly 與 5h 共用 `observed_unix`／`valid_until_unix`；`forge_refresh_needed` 缺 slug；`volume_set_verdict` 無法區分 `user_version` 0 與 ≥1 缺 identity；F-PI9(g) 屬 store | (a) 共用觀測時間欄位接受為 M4 已知限制（<10% 觀測保持到 reset 不受影響；≥10% 的 weekly TTL 可能被 5h 事件延長，最壞結果是真實 job 回 quota 錯誤後改標；M5 實跑評估，列 §16）；(b) §4.8 `forge_refresh_needed` 增 `repo_slug` 參數（已同步）；(c) `volume_set_verdict` 第三參數改為 `db_user_version: Option<u32>`：Some(0) 依 §5.6 第 2 列可 ResumeInit、Some(n≥1) 且無 identity 依第 8 列 Refuse（WP1 第 4 輪實作）；(d) F-PI9(g) 移交 WP7 |
| m4-wp2-r1-rulings（2026-10-15） | WP2 第 1 輪：M3 既有 `crates/thala-store/tests/connection.rs` 三個斷言 `user_version == 4` 在 0005 後為 5 | 允許只改這三處（或改引用最新版本常數）；additive migration 使最新版本遞增屬必然變化，不視為修改 M1～M3 fixture 期望行為 |
| m4-wp1-merge（2026-10-15） | WP1 `m4-domain-types`：§4.2～§4.10 domain 型別與純函式、`HarnessKind::Pi` 與機械性修補、D-23 M1 修補（首選排除 pi、空集合進 API lane、SemanticRepair 沿用 pi 與缺前次 job 不放行）、`merge_quota_windows`（<10% 保持到 reset）、`fallback_trace`＝推導、`release_compat` 兩階段、`schema_open_verdict`（D-17 compat）、`volume_set_verdict`（`db_user_version`）、`uid_release_condition`、`installer_next` 的 `first_scan`、forge key 用 `repo_slug`、`uid_pools`／`api_profiles` 設定欄位 | Codex 4 輪（r1 卡跨 crate 修補授權、r2 全綠、r3 修 Sonnet 11 項、r4 volume 判定）；Sonnet 審查 1 次（11 項全採納，m4-wp1-r1～r3-rulings）；Codex 第 5 輪修共用欄位回歸（m4-wp1-r4-rulings 推翻共用欄位）；編排者補 test-support 輔助碼 7 處 Pi 分支；一次性 CI r1（run 38750324571）因 Pi match 失敗、r2（`35e1a57`，run 38754570933）linux、windows、container 全綠 |
| m4-wp2-merge（2026-10-16） | WP2 `m4-store-schema-0005`：`0005_m4.sql`（20 張新表、27 個 trigger、`notifications_kind_known` 依第 24 列重建）、migrate 拒絕較新 schema 與同交易 seed（含 seed 後 FK 檢查）、新開檔入口 `open_checked`／`open_for_migration`／`try_lock_maintenance_exclusive`／`open_for_restore`（flock 維護鎖、euid 以 /proc/self/status 判定、`libc::O_NOFOLLOW｜O_CLOEXEC`）、既有 `open_path`／`open_read_only` 未限制（WP3 處理） | Codex 3 輪（r1 僅 user_version 斷言、r2 全綠、r3 修 Sonnet 9 項）；Sonnet 審查 2 次（9 項全採納、確認 3 low 依 m4-wp2-r3-rulings 處置）；一次性 CI r1（run 38760618910）Windows 因 `open_for_restore` 正向測試在非 unix 必拒而失敗（m4-wp2-ci-r1，編排者修測試）；r2（`488f0ef`，run 38765024701）linux、windows、container 全綠 |
| m4-wp2-ci-r1（2026-10-15） | WP2 一次性 CI r1（run 38760618910）：Windows 的 `open_for_restore_is_writable_without_migrating_or_taking_a_shared_lock` 失敗——非 unix 平台的 `open_for_restore` 無法驗證鎖描述元檔案身分而一律拒絕 | 編排者修測試：正向案例限 `#[cfg(unix)]`；新增 `open_for_restore_fails_closed_on_non_unix` 斷言非 unix 必拒（還原只在 Linux 容器內執行，§9.5） |
| m4-wp3-r1-rulings（2026-10-15） | WP3 第 1 輪：開檔入口改回傳 `StoreConnectionReceipt` 後，既有測試檔（例如 `tests/wp12b_r6_rulings.rs`）的連線型別標註無法編譯 | 授權 WP3 修改 daemon／store 全部測試檔中「只因回傳型別改變」的型別標註與存取方式，不得改測試期望值或邏輯（§13.6 第 6、33 列的必然延伸） |
| m4-wp4a1-r3-rulings（2026-10-15） | WP4a-1 astra r3 3 項 medium：runtime 缺原生編譯工具（容器內自建 Thala 需 C 編譯器供 bundled SQLite）；延後案例只有文字；doctor 測試只驗 helper；另 F-INIT3 拆成「容器內 supervisor＋假 daemon」與「本機真 daemon」兩段證據 | 全部採納交第 4 輪：runtime 自鎖版 snapshot 安裝 gcc、libc6-dev、pkg-config，F-ISO7 以租約 UID 與私有 CARGO_HOME 實際編譯並執行最小 Rust 程式（含 bundled SQLite 依賴）；延後案例必須以測試碼交付並標明依賴包與啟用條件，未啟用時輸出 DEFERRED 且不計通過（§13 規則：執行可延後、測試碼須先交）；doctor 測試驅動主迴圈彙整路徑跨多 tick 讀回；F-INIT3 拆分證據接受，完整拓樸（真 daemon 於 thala-init 下、含 DB 初始化）由 WP4a-2 補 |
| m4-wp4a1-r4-rulings（2026-10-16） | WP4a-1 第 4 輪本機實建：F-ISO7 tmpfs 預設 noexec 致 build script 無法執行；常跑的 doctor 真 daemon 容器案例無 DB 初始化必失敗（astra r4 high 同）；astra r4 另 3 項（延後腳本 exec -i、F-INIT2 殺 daemon 次數、F-IMG10 測試本體）；ci-test 的 thala-init 回報 release | tmpfs 加 exec；需要 DB 初始化的真 daemon 案例一律延到 WP4a-2（以測試碼交付、DEFERRED 不計通過），主迴圈彙整單元測試保留；astra 3 項照修；Core 啟動 ENOENT 錯誤訊息須帶路徑，交 WP4a-2；thala-init 無 test-support feature，回報自身 flavor 為 release 接受 |
| m4-wp4a1-r5-rulings（2026-10-16） | WP4a-1 astra r5：4 medium（延後腳本 listener helper 未定義變數、長 job fixture 會被 wrapper 清掉、F-IMG10 名額與恢復斷言、F-C8C3／F-C8C5 無依據延後）與延後時點、F-IMG9 adapter、M3 容器重跑的歸屬 | 全部交第 6 輪。裁決：(a) F-C8C5 在 WP4a-1 容器驗收實跑：fixture 容器只為此案授權 `--cap-add SYS_ADMIN`，前置步驟把 `/proc` 重掛為 `hidepid=2` 後自 bounding set 移除 SYS_ADMIN，再 exec 正常 entrypoint；斷言 daemon 拒絕啟動、原因含「/proc 不可讀」；環境不允許重掛時測試失敗並印出證據，不得 DEFERRED；(b) F-C8C3 的純函式表必須在 Rust 測試中實跑，容器半邊（重建後新程序取得舊 PID）測試本體寫進延後腳本、WP4a-2 啟用；(c) F-INIT2 的容器案與 F-C8B3 需要真 launch，啟用時點改為 WP8（同步更正 §13.3 前「容器 fixture 的啟用時點」段）；(d) F-IMG9 以表格涵蓋 image 內 `/opt/thala/bin/*` 全部現有執行檔，之後新增執行檔的包在合併時自動被同一表涵蓋，不另列 DEFERRED（若確有 WP12 才加入 image 的執行檔，需點名）；(e) M3 容器重跑屬 WP14 範圍（§12.4 名單），腳本標 WP14；(f) 延後腳本的三個錯誤照 astra 修法修正，F-IMG10 要有兩個派工名額與 UID，恢復斷言檢查實際 launch 紀錄與程序 |
| m4-wp4a1-r6-rulings（2026-10-16） | WP4a-1 r6 spec_gap：自 bounding set 移除 SYS_ADMIN（`PR_CAPBSET_DROP`）需要 CAP_SETPCAP，r5 裁決只授權 SYS_ADMIN | F-C8C5 fixture 容器另授權 `--cap-add=SETPCAP`（只此容器）；重掛 `/proc` 後以 `setpriv --bounding-set=-sys_admin,-setpcap --inh-caps=-sys_admin,-setpcap` 一併移除兩者再 exec 正常 entrypoint；daemon preflight 必須只看到既定六個能力（否則以能力原因拒絕即為測試失敗）；腳本在 exec 前印出 `/proc/self/status` 的 CapBnd 供證據 |
| m4-wp4a1-r7-rulings（2026-10-16） | WP4a-1 astra r6：4 medium，都在延後腳本中待後續包啟用的案例（F-IMG10 把 root wrapper PID 當 builder 程序、F-C8C3 容器半邊未經產品 process probe、F-C8B3 未經 daemon inspect、F-IMG10 缺 §12 列出的安全狀態斷言）；另指出 `container.rs` 的 doctor 訊息缺 drain／`down --crash` 處置文字 | WP4a-1 以 r8（9767950）合併，不再追加輪次；以下列為啟用包的**必做項**（啟用時未完成即不得把該 fixture 計為通過）：(a) WP4a-2：F-C8C3 容器半邊改由候選版本的實際 process probe／inspect 判定並斷言 `ForeignProcess`、舊 job 確認不存在；`container.rs` 的 doctor 訊息補齊 F-IMG10 列要求的處置文字（授權 WP4a-2 修改 `container.rs` 的 doctor 文字）；(b) WP8：F-IMG10 以 root wrapper 的 PID／start time／nonce 驗 launch 紀錄、另追蹤 harness 後代並對照 `uid_leases` 驗租約 UID，補齊 health 退出 1、`docker_api_probe` 鮮度、doctor 處置文字、既有 job 在 gate 前後的實際連線與 X3 證據失效；F-C8B3 經 daemon 的 process port 探測租約 UID 並斷言 `Alive`（Python 讀檔只作前提） |
| m4-wp4a1-r8-rulings（2026-10-16） | WP4a-1 一次性 CI r2（38792005342）：GitHub runner 上 F-C8C5 的 `/proc` 重掛被拒（`cannot remount proc read-write, is write-protected`，Docker 預設 AppArmor 設定檔禁止 mount）；本機 WSL 無 AppArmor 可重掛 | F-C8C5 fixture 容器另授權 `--security-opt apparmor=unconfined`（只此容器；SYS_ADMIN／SETPCAP 仍在 exec thala-init 前移除）；仍不能重掛時測試失敗並印證據，不得 DEFERRED |
| m4-wp3-r2-rulings（2026-10-16） | WP3 第 2 輪 spec_gaps：(1) `api_budget_remaining` 派工門檻需要目前設定的 `reserve_units_per_job`，store facts 只能由歷史預留推導；(2) drain 逾時規格要求退出碼 5，`cli.rs` 只有 2／3／4；(3) F-B9 要求 claim budget 的 Bind 為 `Units(1)`，M1～M3 既有行為與 fixture 記 Bind 為 0；另：builder 在自身 session 內呼叫了 astra 審查並嘗試呼叫 Sonnet CLI | (1) Core 在 facts 載入後依 `DaemonConfig.api_profiles` 覆寫目前的 per-job 預留（`core_loop.rs` 檔尾子模組，符合擁有權規則），store 不讀設定；(2) 授權 `cli.rs` 新增 drain 逾時退出碼 5（第 30 列延伸）並列出仍執行的 jobs；(3) 依「M1～M3 已裁決項不翻案」，F-B9 改為與既有行為一致（Bind 記 0，Estimate／Reserve／Settle 為 `Units(1)`），修規格不改 fixture；(4) builder 不得自行呼叫任何 AI 代理或其 CLI，審查由編排者獨立安排（launcher 規則已加） |
| m4-wp3-r3-rulings（2026-10-16） | WP3 Sonnet 審查 6 medium＋3 low | 全部交第 3 輪，另裁決：rate limit 的到期仍以合併後的 `valid_until_unix` 判定，接受為 M4 已知限制（最壞是提早把訂閱判為可用、真實 job 再遇 rate limit 時重試；不新增 domain 欄位），列 §16；`mark_uid_processes_cleared` 屬內部清理寫入，不受 ReleaseSwitch 封鎖（§5.7） |
| m4-wp3-r4-rulings（2026-10-16） | WP3 astra r1 4 high＋4 medium 與兩處規格缺漏：API 預留生命週期的 store 入口歸屬（§7.5 vs §13.6 第 5、16 列）、spawn 失敗的 UID 租約恢復（§8.1） | (a) WP3 提供 API 預留 Bind／Usage／Settle／Release 與 job 生命週期同交易的 store 入口（含取消或被取代且未 launch 時全額 Release），daemon／Core 接線歸 WP7；(b) 租約綁 (job, attempt)，同 attempt 重試沿用既有租約，從未 launch 的 attempt 被取代或取消時直接釋放（無程序可能存在，不需 processes_cleared）；(c) drain 逾時退出碼 5；(d) promotion 進 Switched 前必須有 backup digest；(e) `cargo test -p thala-store` 不帶 feature 須可編譯 |
| m4-wp3-r5-rulings（2026-10-16） | WP3 一次性 CI r1：Linux test-support 步驟 90 個測試失敗、Windows monitor 2 個失敗；根因是 `monitor/client.rs` 的 `PROTOCOL` 仍為 1、server 只收 2。WP3 r4 spec_gap：M4 子命令掛在 `thala m4 <子命令>` 下，與 §5.7 等處的 `thala drain`／`thala intake` 不符 | (a) 依 §4.11「同 image 的 CLI 一併升版」，授權 WP3 把 `monitor/client.rs` 的 `PROTOCOL` 改為 2（§13.6 第 18 列擴及 client）；既有測試中手寫的 protocol 1 請求只可改輸入版本號，不改期望；補「v1 請求回 `ProtocolMismatch`」測試；(b) 授權 WP3 把 `cli.rs` 的 `#[command(subcommand)] M4(...)` 改為 `#[command(flatten)]`，M4 子命令直接成為 `thala` 的子命令（`thala drain`、`thala intake ...`、`thala volume ...` 等），補 CLI 解析測試（`thala drain` 可解析、`thala m4` 不存在）；(c) 實作者必須通過 `cargo test -p thala-daemon --features test-support --no-fail-fast`（CI 第二個測試步驟） |
| m4-wp3-r6-rulings（2026-10-16） | WP3 r5：test-support daemon 測試仍有 14 個失敗：真 Core 與 CLI 在沒有 DB 的 tempdir 啟動時 `unable to open database file`／「資料庫操作失敗」（`open_checked` 依 D-17、D-25 不建檔不 migrate）；monitor 的 malformed framing 與大量 replay 測試仍收不到 Events | (a) 行為符合 D-17／D-25，不改正式程式：M1～M3 測試中啟動真 Core、daemon 或 CLI 的前置步驟（`tests/common/**` 的 helper 或該測試檔的 setup），改為先以 test-support 的 `open_path` 建立並 migrate DB 再啟動——只改前置、不改期望；若有既有測試的**期望**本身是「首次啟動會自動建 DB」，不改，列入 spec_gaps；非容器 dev 模式的首次建檔由 WP4a-2 的 `db::open_or_init()` 提供（WP3 與 WP4a-2 之間 dev 模式 daemon 需先手動初始化，屬已知過渡）；(b) 搜尋測試中仍以 protocol 1 手寫的請求（含原始 JSON 字串）並改為 2 |
| m4-wp3-r7-rulings（2026-10-16） | WP3 r4～r6 Sonnet 確認：1 medium（harvest 遇既有 `job_usage` 且 settled／overrun 不同即永久失敗）＋3 low；M2 測試 `s15_version_mismatch_rejected` 的期望 `supported` 由 1 改 2 | (a) 追認：`s15_version_mismatch_rejected` 的 `supported` 期望隨 `SUPPORTED_PROTOCOL`＝2（§13.6 第 18 列、m4-wp3-r5-rulings (a)）同步改 2，屬裁決背書的期望變更，不算放寬；(b) harvest 遇既有 `job_usage`：沿用既有列的 settled／overrun 結算、不再重寫，並補測；(c) 每 tick 對帳的接線補測；(d) `gates.rs` 測試前置改回 store API（`record_runtime_instance`），不可行時註明原因 |
| m4-wp3-r8-rulings（2026-10-16） | WP3 astra r4：r7(b)「harvest 沿用既有 job_usage 的 settled／overrun」與 §7「實際超支完整扣除後續額度」衝突——既有列若記錯 overrun，harvest 成功卻漏扣（反例：上限 200、預留 100、usage 250k、預先記 overrun=0 → remaining 回 100，應為 0） | **取代 r7(b)**：`job_usage` 的 settled／overrun 是衍生欄位，由 store 依持久化的觀測 usage（tokens、source、model）與該 job 的預留（API 預留或 claim budget 的訂閱單位）以同一函式計算；呼叫端不得提供不一致的值——`record_job_usage` 若帶 settled／overrun 必須等於計算值，否則 `InvalidData`（或改為內部計算，介面變更須符合 §4 已宣告型別）；harvest 遇既有列以同一函式重算比對，一致即沿用、不一致回 `InvalidData`（依建構不會發生）；觀測欄位不可變並沿用重放比對；`api_budget_remaining` 與 dispatch 重算因此只讀一致的衍生值。補 astra 反例測試：harvest 成功、remaining＝0、後續 dispatch 被拒、重放不重複結算；以及「預先記入不一致 settled／overrun 被拒」測試（含非 API 路徑） |
| m4-adversary-model（2026-10-16 16:45，Paul 指示） | astra 額度消耗過大 | 自此對抗審查改用 Codex `gpt-6.1-sol`（effort high），取代 gpt-6-astra；每題最多 8 輪的上限不變。repo `CLAUDE.md` 的模型分工列待 WP15 一併更新 |
| m4-cost-policy（2026-10-16 20:10，Paul 同意） | Codex 消耗過快：JEV v1 取「整包難度與本輪修正難度的較大值」使幾乎每輪都派強級，且每輪實作後都接一次 gpt-6.1-sol 對抗審查；Paul 另指示 terra 不如 luna、移出實作模型 | (a) 路由改 jev-router-v2：修正輪只依本輪修正難度定等級（<1.5 弱、<2.8 中、≥2.8 強），第 1 輪依整包難度且保留安全敏感升級；≥6 輪且上一輪 gate 失敗才升級。(b) 審查分級：每包首次對抗審查用 gpt-6.1-sol；上一輪對抗有 high 時再用 sol；只剩 medium 以下時改由 agy claude-sonnet-4-6（sandbox、唯讀）確認後進 CI，agy 429 時退回 sol。(c) 實作模型移除 gpt-5.6-terra；中級候選為 agy gemini-3.8-flash-high、agy claude-sonnet-4-6、Claude sonnet |
| m4-ci-flaky-policy（2026-10-16） | M1～M3 既有時序／效能測試在負載或 Windows runner 上偶發失敗：`s17f_4_deleted_append_keeps_recheck_and_write_in_one_immediate_transaction`、`s17f_6_cleanup_zero_after_real_claim_close`（注意：在 WP5 分支為確定性失敗，屬回歸而非 flaky）、`c6_eight_claims_parallel_tick_budget`（5 秒預算）、`c8_a_core_restart_backoff_stops_after_ten_fast_deaths`（Windows）、`m3_wp13_daemon_refused_discovery_keeps_previous_snapshot`（Windows；第一個 daemon 在測試記下快照後、被結束前可能再寫一份）、`m3_wp10_r10_succeeded_candidate_ref_without_registration_is_repaired`（負載下 git 命令偶發失敗；2026-10-16 WP5 r4 回收時失敗、單獨重跑 2/2 過） | CI job 若**只**因上列測試失敗，重跑失敗的 job 一次（`gh run rerun --failed`），重跑綠即視為通過並在合併列記錄；清單外的失敗一律擋合併。上列測試屬 M1～M3 凍結 fixture，不在 M4 各包修改；列入 §16 待 WP15 出關報告記錄 |
| m4-wp3-r9-rulings（2026-10-16） | WP3 一次性 CI r4 的 Windows 重跑：`thala-init` 單元測試 `s17c_1_thala_init_backoff_delay_window_helpers` 以 `Instant::now() - Duration::from_secs(601)` 建輸入，Windows runner 開機不到 10 分鐘時溢位 panic（WP4a-1 已合併的測試缺陷；正式程式用 `saturating_duration_since`，無此問題） | 授權 WP3 修正該測試：基準改為 `Instant::now() + Duration::from_secs(3600)` 再減（或 `checked_sub` 並在不可得時改用加法建構），不改斷言；同時搜尋 M4 新增測試中其他 `Instant::now() - ` 形式一併修正 |
| m4-g4-r1-rulings（2026-10-16） | G4 第 1 輪四個包依「契約不足即停工」回報缺口：WP9（repo id 比對需改 `cli.rs` submit、crash point 需改 `crash_point.rs`）；WP12（`submit --smoke` 無掛點、第 12c 步無 health 方法、journal 無 aborted 表示）；WP5（`cred::initial_sync`／`schedule::tick` stub 無參數、啟動與主迴圈呼叫點不在授權列、discovery 以憑證來源當 HOME 且無 UID 降權、Core 無週期 skill 掃描呼叫點、機械 skill 觀測需改 discovery 的事件解析）；WP13（儲存故障閂無 launch 與 Core tick 掛點、monitor 未呼叫 `monitor/m4/{disk,refresh}.rs`、「有效 cursor」無跨行程來源、daemon／Core 未實作 `--log-file`） | (a) **WP9**：授權在 `cli.rs` 的 submit 入口加 repo id 比對（只此一處）、在 `crash_point.rs` 加 `GitMergeAfterIntentBeforeCas` 變體。(b) **WP12**：授權 `cli.rs` 的 submit 加 `--smoke` 旗標並接到 installer 的 smoke 路徑（D-29：固定 claim id、冪等）；§4 修訂：`InstallTargetPort` 新增 `fn health(&self) -> Result<bool, InstallerError>`（12c），`InstallerRunRecord` 新增 `#[serde(default)] aborted: bool`（abort 完成後 true）。(c) **WP5**：授權 `bin/thala-daemon.rs` 的啟動（約 :300）、主迴圈（約 :621）與 :789 一帶的呼叫行；授權修改 WP0b 留下的 `cred::initial_sync`、`schedule::tick` stub 簽名以傳入所需設定與路徑（兩模組屬 WP5）；授權 `discovery.rs` 的最小修改：暫存 HOME（不再以憑證來源當 HOME／USERPROFILE）、discovery UID 降權路徑、codex `--json` 與 claude stream-json 事件中 SKILL.md 讀取的機械觀測解析；授權 `core_loop.rs` 主迴圈加一行呼叫檔尾子模組的週期 skill 掃描；skills.rs／wrapper 只在必要時做呼叫接線（skills.rs 的授予與撤銷屬 WP8，不碰）；機械觀測與自報不一致的 diagnostic 不新增持久化欄位，走既有 diagnostic／doctor 路徑或 stderr，列 §16。(d) **WP13（六個變體共用）**：授權 launch 路徑（`launch.rs` spawn 前一行）檢查行程內儲存故障閂、Core tick 錯誤處理處加一行呼叫 `storage_fault` 檔尾子模組；授權 `monitor/server.rs` 加呼叫 `monitor/m4/{disk,refresh}.rs` 的呼叫行；授權 `bin/thala-daemon.rs`、`bin/thala-core.rs` 實作 `--log-file` 寫入與依 `log_file_max_bytes` 輪替成 `.1`（§11.3）；通知 compaction 改在 **daemon** 端執行：monitor server 在記憶體維護目前連線訂閱的 cursor 登錄（不持久化、不新增表或檔案格式），compaction 以 store 函式接收「保護起點」參數（刪除條件＝seq 小於保護起點且超過保留期；無有效訂閱時只依保留期），由 daemon 既有週期迴圈呼叫；過期 cursor 沿用 M3 的 `CursorExpired`；`core_loop.rs` 檔尾的 compaction 子模組不再需要 |
| m4-g4-r2-rulings（2026-10-16 13:20，恢復後） | G4 第 1～2 輪後新增的缺口：WP13-luna（`schedule::tick` 不傳 config／路徑／DB 給 disk、retention、storage_fault；daemon-doctor 無 disk 項目掛點）；WP6（pi adapter 的 discover 拿不到 `ApiProfileRecord` 與憑證來源目錄；fake pi 的 usage 欄位未定）；WP12（§4 新增的 `InstallerRunRecord.aborted` 未落 domain）；09:40 session 中斷，各包未完成工作以 `wip(...)` commit 保存 | 不另開契約補強包（避免作廢 WP5 已完成的接線與 WP13 對照基底 695ffb9），改為：(e) **WP13（六個變體共用）**：授權修改 `schedule::tick` 的簽名與內容，把 config、路徑與 DB 連線傳給 disk、retention、storage_fault 的 tick；授權 `bin/thala-daemon.rs` 的 daemon-doctor 輸出加一個彙整 disk doctor 項目的呼叫（與既有 container 項目並列）。(f) **WP6**：授權 `discovery.rs` 呼叫 adapter 處把 `DaemonConfig.api_profiles` 中對應的 `ApiProfileRecord` 與憑證來源目錄傳入 pi adapter（`agents/mod.rs` 的 adapter discover 介面可加一個 context 參數）；fake pi 回應採 OpenAI 相容格式 `{"model": "...", "usage": {"prompt_tokens": N, "completion_tokens": N, "total_tokens": N}}`，parser 依此解析；真實 pi 欄位待 WP14 實證（O-01）。(g) **WP12**：授權在 thala-domain 的 `InstallerRunRecord` 加 `aborted` 欄位（依 §4，serde default）並修補相關 struct literal。(h) **共用檔歸屬與合併順序**：`schedule.rs`、`discovery.rs`、daemon 啟動序列以 WP5 為主；合併順序原則 WP5 → WP4a-2 → WP6 → WP9 → WP10 → WP12 → WP13 勝出變體，後合併者先 merge feature 再解衝突（保留雙方語意）。(i) 中斷的輪次以 WIP commit 為基底續做，統計記「session 中斷」 |
| m4-wp9-r3-rulings（2026-10-16） | WP9 r3：新增的 repo id 比對在 M1～M3 設定（daemon 未設定 repo id）下把所有 claim 判為不符——CLI 拒絕 submit、Core 略過全部 claim，test-support 64 個 panic；M2 測試 `git_unimplemented_operations_are_rejected_not_unknown` 期待 Merge 回 `m2-not-implemented` | (a) repo id 比對只在 daemon 有設定 repo id（容器模式的 volume 身分或設定值）時生效；未設定時沿用 M1～M3 行為（不比對、不略過），CLI 與 Core 同一規則，補「未設定時不比對」與「設定後不符被拒」兩個測試；(b) 追認：Merge 依 §10.1（§13.6 第 14 列）已實作，授權 WP9 把 Merge 自該 M2 測試的「未實作操作」清單移除，其他操作的期望不變 |
| m4-wp9-r4-rulings（2026-10-16） | WP9 astra r1：4 medium；編排者審查重點誤寫「Drain 期間禁止 git 副作用」，與 §4.6、§5.7 矛盾；§10.1 與 store 原子入口只登記成功結果，§10.4／F-MQ8 卻要求每個被刪的 ship ref 都有回收紀錄 | (a) 以規格為準：只有 ReleaseSwitch 封住 git 副作用（`git_effects_allowed`），Drain 不封、照常清理；WP9 不得為 Drain 新增封鎖。(b) 衝突型結果的 ship ref 也要在記錄 merge 結果的同一交易登記（帶衝突結果），cleanup 刪除時照樣寫 `recycled_seq`；授權 WP9 在 thala-store 加最小的登記入口（或擴充既有入口的結果種類），補 F-MQ8 的衝突案例。(c) 其餘 astra 發現照修（含 E0 development→Done 驗收本體） |
| m4-wp9-r6-rulings（2026-10-16） | WP9 astra r2：3 medium（升級前建立、無登記的 ship ref 被 cleanup 刪除時不記帳；F-MQ7 容器入口未測 ci-release 產物；F-MQ6 未驗證下一張 claim 接任與重新綁定）；naming.rs 的 InstallerTargetRecord 為編排者 feature 提交（a149842）經合併帶入，非 WP9 修改 | (a) 無登記的既有 ship ref：cleanup 刪除前在同一交易補登記（標示來源為既有 ref）並寫 `recycled_seq`，維持「每個被刪的 ship ref 都有回收紀錄」（§10.4、F-MQ8）；(b) F-MQ7 容器驗收須針對 ci-release image 的產物；(c) F-MQ6 補下一張 claim 接任與重新綁定的斷言 |
| m4-wp9-r9-rulings（2026-10-16） | WP9 對抗 r3（gpt-6.1-sol）：2 medium；沒有 candidate 紀錄的 ship ref 無法滿足 `ship_refs` 外鍵（`0005_m4.sql`），與 F-MQ8「每個被刪 ship ref 都有回收紀錄」衝突 | F-MQ8 的回收紀錄要求適用於**已登記**（有 `ship_refs` 列）的 ship ref；沒有 candidate 的孤兒 ref 照樣刪除，並在 cleanup 回報與 doctor 項目中記錄（ref 名稱與刪除時間），不改 schema；列 §16 已知限制。其餘發現照修（含 git 讀取失敗不得把已成功的 Merge 記成失敗） |
| m4-wp9-r10-rulings（2026-10-16） | WP9 對抗 r4（gpt-6.1-sol）：1 medium（恢復對帳可略過持久化 intent，把不同 commit 記為合入成功）；§10.1（intent 為準）與 §10.3（沿用 M1 expected-tree 搜尋）的優先順序；§5.7 要求 worktree 對帳在 ReleaseSwitch 期間只報告不刪，但 `worktree.rs` 的移除與 prune 仍無 gate，不在 WP9 授權掛點內 | (a) 已有持久化 merge intent 時，恢復對帳以 intent 的 planned commit 為準；只有沒有 intent 時才退回 M1 的 expected-tree 搜尋。(b) `worktree.rs` 的 worktree 移除與 prune 在 ReleaseSwitch 期間只報告不刪：列為 **WP11 必做**（WP11 負責 ReleaseSwitch 流程，屆時授權該兩處掛點），不影響 WP9 合併 |
| m4-wp12-r1-rulings（2026-10-16） | WP12 astra r1：2 high（檔案型 intake 可沿 symlink 刪根目錄外檔案；續做與 abort 未驗證 legacy 根目錄是否屬原 run）、3 medium（刪除 legacy 後必定停住無法完成 13～16 步；四個容器驗收案例無測試本體；F-C9-13 未測到步驟失敗後停止）；規格缺漏：InstallerRunRecord 無目標身分、第 13／15 步契約不足（`smoke` 合併提交與等待，違反「提交成功先記錄再等待」） | (a) §4 新增 `InstallerTargetRecord { root, device, inode }` 與 `InstallerRunRecord.target`（serde default），第 1 步取得 lock 後寫入；續做、`--recover`、`abort` 前比對正規化路徑與 (device, inode)，不符拒絕（以 `InstallerError::Journal` 回報，不新增 enum 變體）。(b) §4 修訂：`InstallTargetPort::smoke` 拆為 `submit_smoke`（冪等提交）與 `smoke_done`；Engine 在 `submit_smoke` 成功後先寫 `smoke_submitted` 再輪詢 `smoke_done`。(c) 第 13 步的「claims＝0」由 `doctor_clean` 實作負責（經 thala-ctl 的狀態查詢；檔案型 fixture 以 fixture 狀態判定）；smoke 使用 thala 內建固定 smoke spec，不另傳 claim.json。(d) F-C9-9／10／20／21 仍屬 WP12，須交付可由編排者／CI 直接執行的測試本體（腳本或 test-support 測試）；真實 `thala-ctl` 串接部分標「半邊：待 WP4b」。(e) 其餘 astra 發現照修 |
| m4-wp6-r1-rulings（2026-10-16） | WP6 astra r1：F-PI7（key 不外洩）歸 WP6，但完整憑證授予與 wrapper 接線屬 WP8 | F-PI7 拆兩半：WP6 驗 adapter 層（key 只從憑證來源目錄檔案讀取，不出現在 argv、env、log、snapshot、錯誤訊息；以 fake pi 檢查實際收到的 argv／env 與 daemon log）；經憑證授予（`grants`）與 wrapper 交付到 job 的半邊標「半邊：待 WP8」，由 WP8 合併時轉為必跑（列入 G5 必做）。其餘 astra 發現照修 |
| m4-wp4a2-r1-rulings（2026-10-16） | WP4a-2 astra r1：2 high（身分判定前寫鎖檔使全新 volume 必被拒；Core 初始化前先要求 DB 存在，阻斷 FreshInit／ResumeInit）、7 medium；規格缺漏：全新 repo 的建立順序未閉合（§5.6 要求無 marker 的 `/git` 為空，layout 卻要求 `.git` 已存在；§11.1 12a 初始化後 12b 才 seed-repo）；Local 首次初始化入口與 m4-wp3-r6-rulings (a) 不一致 | (a) 啟動順序：先判定 volume 身分（§5.6），身分允許後才建立或寫入任何鎖檔與 marker；FreshInit／ResumeInit 路徑不得要求 DB 預先存在。(b) 未 seed 狀態：無 marker 的全新 volume，`/git` 為空屬正常的「尚未 seed」狀態，layout 只建立必要目錄、不要求 `.git`；daemon 正常啟動（IntakeClosed 仍關），等 `thala-ctl seed-repo`（12b）。seed 之後 Git 布局不合格即拒絕啟動，不得降為 Observe 繼續。(c) Local 首次初始化：DB 不存在時與容器模式走同一條 `thala-core --init` 路徑，volume-set key 由本機產生並存於 state 目錄的 `volume-set.json`；補 Local 模式的初始化測試（D-17 不變：只有 `--init` 會建檔 migrate）。(d) 其餘 astra 發現照修 |
| m4-wp4a2-r3-rulings（2026-10-16） | WP4a-2 r3 依 m4-wp4a2-r1-rulings (a)「身分判定後才寫鎖檔」連 daemon 單例鎖也延後，M3 測試 `s11_2_second_daemon_refuses_to_start` 失敗 | 更正 (a)：daemon 單例鎖（`daemon.lock`）照 M1～M3 最先取得，第二個 daemon 必須被拒；volume 身分判定（§5.6）把 daemon 自己建立的執行期檔案（`daemon.lock` 等鎖檔、`daemon-doctor.json`、`daemon-ready.json`）視為非內容，不因它們把全新 volume 判為非空；只有 marker、DB 與 repo 等內容檔參與判定 |
| m4-wp4a2-r4-rulings（2026-10-16） | WP4a-2 對抗 r2（gpt-6.1-sol）：2 high（驗收腳本外掛合成 release 掩蓋 image 缺少初始化產物；adopt 只查目前 DB，無法阻止刪除外來 volume 的未收取 job）＋6 medium；image 產物歸屬未閉合（§3.2、§9.6 指定 Core 在 `/opt/thala/bin/thala-core`，正式 manifest／image-build-id 生成未接上 Dockerfile） | (a) 授權 WP4a-2 修改 `docker/Dockerfile`：建置階段產生 builtin-release 的 `manifest.json` 與 `image-build-id`，首次種入的 Core 來源為 image 內 `/opt/thala/bin/thala-core`；驗收腳本不得再外掛合成 release，必須驗證候選 image 自帶的產物。(b) adopt 外來 volume：以唯讀方式開啟該 volume 的 DB，確認無 active job、無未收取結果後才允許刪除；DB 無法讀取或 schema 不認得時一律拒絕（fail closed）。(c) 其餘發現照修 |
| m4-wp4a2-r5-rulings（2026-10-16） | WP4a-2 對抗 r3（gpt-6.1-sol）：5 medium；來源識別格式（§4 `Option<BuildId>` vs 建置注入 Git revision）；layout 崩潰恢復（§5.2 可續做 vs §8.2 禁止自動修正既有權限）；初始化期間更換 image（WP4a-2 續做與 WP11 image 轉換的交接） | (a) 經 `docker/build.sh` 建置的 image，`BuildId` 為建置注入的 Git revision（含 dirty 標記時照實保留），不得為 null；只有缺少 revision 資訊的本機開發建置可為 None，且這種 manifest 不得被安裝。(b) 初始化在建立任何目錄前先於 volume 寫入「初始化進行中」marker（列出本次要建立的目錄）；續做時只修正 marker 列出的目錄權限，完成後移除 marker；無 marker 的既有目錄依 §8.2 不自動修正。(c) 初始化完成前更換 image：以新 image 續做，只有 release 實際種入成功才記為已採用（不得預先記帳）；初始化完成後的 image 轉換屬 WP11。(d) 其餘發現照修 |
| m4-wp4a2-r6-rulings（2026-10-16） | m4-wp4a2-r5-rulings (a) 要求 `BuildId` 保留 Git revision，與 domain 定義衝突：`BuildId(pub Digest)`（`ids.rs:699`），Digest 只接受 64 字元小寫十六進位，且 `BuildId::of_candidate` 以 git tree 計算（§7.4.2 受信任 runner）；r6 image 建置因此失敗；本機實建另見 F-INIT4 Core ppid＝0 | **更正 r5 (a)**：建置入口注入 Git **tree** id（`git rev-parse HEAD^{tree}`，工作樹必須乾淨），image 端以 `BuildId::of_candidate(CandidateIdentity::Git{tree})` 計算 `source_tree`，與 gate #1302 同一定義；工作樹有未提交變更時 `source_tree` 為 None（不得安裝），不得以 commit revision 或 dirty 標記當 BuildId。F-INIT4（Core 必須是 daemon 的子程序）與其餘對抗發現照修 |
| m4-wp4a2-r7-rulings（2026-10-16） | WP4a-2 對抗 r5（gpt-6.1-sol）：1 high（版本 0 DB 被錯誤拒絕，Core 初始化崩潰後無法續做）＋2 medium；§5.6 缺「既有 complete 組配中某個非 state volume 換成無 marker 的空 volume」的決策格 | (a) 版本 0（`user_version＝0`，`--init` 中途崩潰留下的空 DB）屬 ResumeInit，應可續做，不得拒絕。(b) §5.6 新增一格：state／其他成員皆 complete 且 key 相符，但某非 state 成員為無 marker 的空 volume → **拒絕啟動**，doctor 指出缺 marker 的成員名稱；只有操作者明確執行 `thala volume adopt` 才初始化該成員（fail closed，不自動補建）。(c) 其餘發現照修 |
| m4-wp5-r1-rulings（2026-10-16） | WP5 astra r1：1 high（失敗的週期 discovery 可覆蓋有效登入觀測並記為成功）＋7 medium；M3 測試 `discovery.rs` 約 2763 行的期望由「HOME 等於 credential home、USERPROFILE 等於 HOME」改為兩者不存在；§6.2 保留 Core 到期重盤觸發，但 §2.2 禁止 Core 讀 secret | (a) 追認期望變更方向（依 m4-g4-r1-rulings (c) 不得以憑證來源當 HOME），但正確期望是：discovery 子程序的 HOME 與 USERPROFILE 皆設為**本次專用的暫存 HOME**（存在、空、權限正確、結束後清除），不是「不存在」；補斷言子程序實際取得的值。(b) 到期重盤由 **daemon** 的週期 tick 依 refresh_freshness 判定並執行（daemon 持有憑證）；Core 不觸發需要 secret 的重盤，只讀 snapshot；WP5 負責 daemon 端接線，Core 端只保留讀取。(c) 其餘 astra 發現照修 |
| m4-wp5-r2-rulings（2026-10-16） | WP5 對抗 r2（gpt-6.1-sol）：2 high（容器省略 discovery_uid 時仍以 root 執行；手動 refresh 繞過 daemon 快取與 discovery UID）＋6 medium；手動 refresh 權責未閉合；Local 相容路徑；M3 測試 `tests/core_loop.rs` 約 576 行改由 daemon 啟動且刪除了原 Core 關閉成功斷言 | (a) `thala refresh --agents` 不得在 CLI 內執行帶 secret 的 discovery：CLI 將對應的 refresh_freshness 標為過期（經 WP3 入口），由 daemon 週期 tick 以 discovery UID 與快取立即執行，CLI 等待結果或逾時回報；不新增 schema；授權 WP5 修改 `cli.rs` 的 refresh 路徑。(b) Local 模式沿用 M1～M3 以 state 目錄為基礎的路徑，容器專用路徑只在容器模式生效；授權必要的設定接線。(c) 容器模式缺 discovery_uid 一律拒絕執行 discovery（fail closed），不得以 root 執行。(d) M3 測試改由 daemon 啟動可接受，但被刪除的「Core 關閉成功」斷言必須以等價驗證恢復；不得刪除斷言。(e) 其餘發現照修 |
| m4-wp5-r8-rulings（2026-10-16） | WP5 r8 依 m4-wp5-r2-rulings (a) 把 `thala refresh --agents` 全面改為委派 daemon，M3 測試 `s11_12_*`（在沒有 daemon 的情況下由 CLI 執行 refresh）失敗：「盤點環境不可用／等待 daemon 刷新 agent 逾時」 | 更正 (a)：委派只適用於**容器模式**（憑證只在 daemon 的快取中，CLI 不得執行帶 secret 的 discovery）；**Local 模式**維持 M1～M3 行為，CLI 直接執行 refresh（使用者自己的憑證與 HOME）。M3 測試期望不改 |
| m4-wp5-r9-rulings（2026-10-16） | WP5 對抗 r3（gpt-6.1-sol）：4 medium；憑證來源布局不一致：§3.3（約 751 行）為 `codex/auth.json`、`claude/.credentials.json`，出貨表為 `.codex/auth.json`、`.claude/.credentials.json`，`cred.rs` 直接以出貨表路徑讀來源 | 憑證**來源目錄**依 §3.3 布局（`<source>/codex/auth.json`、`<source>/claude/.credentials.json`，不帶點）；出貨表的路徑是 harness HOME（tmpfs 快取／暫存 HOME）內的**目的地**；`cred.rs` 同步時由來源布局對應到目的地。其餘發現照修 |
| m4-wp5-r12-rulings（2026-10-16） | WP5 已 12 輪，對抗審查發現數收斂（1H7M→2H6M→4M→3M→3M）但每輪仍出現新的邊界 medium；WP6 與 G5（WP4b、WP7 間接）等待 WP5 合併 | 停止條件：r13 修 r5 的 3 項後再做一次對抗確認；若結果只剩 medium 以下，WP5 即可合併，剩餘 medium 轉為後續包（WP14 容器驗收或指定 G5 包）的必做項並記錄；出現 high 才再開輪 |
| m4-wp10-r1-rulings（2026-10-16） | WP10 astra r1：2 high（正式排程仍呼叫空函式，forge 未接上；snapshot 寫入後崩潰使相同請求永久重放失敗）＋8 medium；接線授權未閉合（§10.5 要求正式 Core／daemon 接線，共用檔分屬 WP5／WP9）；fake binary 的 feature gate 涉及 Cargo 結構；原子回應落盤涉及 WP3 store | (a) 授權 WP10 在 `schedule.rs` 的 tick 加一行 forge tick 呼叫（沿用 WP5 的可擴充 context）、在 daemon-doctor 彙整加 forge doctor 項目的呼叫、在 `core_loop.rs` 主迴圈加一行呼叫檔尾 `forge_intent` 子模組；合併時依 m4-g4-r2-rulings (h) 順序解衝突。(b) 授權在 thala-daemon 的 Cargo.toml 為 `thala-fake-gh` 加 `required-features = ["test-support"]`。(c) 授權 WP10 在 thala-store 加最小入口，讓 forge 回應、snapshot、`forge_api_windows` 與 ETag 在同一交易寫入（崩潰後重放冪等）。(d) root／container 驗收仍須交付可直接執行的測試本體。(e) 其餘 astra 發現照修 |
| m4-wp10-r2-rulings（2026-10-16） | WP10 astra r2：4 medium；§10.5 要求 `thala refresh --forge` 寫 Manual 請求但 CLI 無此旗標；修正「週期刷新自行延長依賴保留期」需要「最近依賴時間」，`forge_etags.fetched_unix` 不具此語意 | (a) 授權 WP10 在 `cli.rs` 的 refresh 加 `--forge`，寫入 Manual forge 請求（經 WP3 的 forge 請求入口）。(b) 不擴充 schema：依賴保留以推導決定——只有仍被非終態 claim 引用的 PR 才在刷新範圍內，週期刷新本身不得延長保留期；claim 全部終態後該 PR 自然退場。(c) 其餘 astra 發現照修（含前輪要求的 root／C6 容器測試本體） |
| m4-wp10-r3-rulings（2026-10-16） | WP10 對抗 r3（gpt-6.1-sol）：6 medium；§10.5 的「最近 24 小時保留」與 m4-wp10-r2-rulings (b) 不一致；monitor 的 forge 狀態 helper 沒有正式入口 | (a) §10.5 的依賴保留以 m4-wp10-r2-rulings (b) 為準（只刷新仍被非終態 claim 引用的 PR），24 小時的寫法作廢；合併請求時必須保留所有 claim 的依賴，不得因合併遺失其他 claim。(b) 授權 WP10 在 `monitor/server.rs` 加一行呼叫 `monitor/m4/forge.rs`，額度資訊取自 `DaemonConfig` 與 `forge_api_windows`。(c) 其餘發現照修 |
| m4-wp10-r8-rulings（2026-10-16） | 編排者本機以 `THALA_RUN_SOCKET_INTEGRATION=1` 實跑 WP10 整合測試：3 個 C6 子集測試失敗（測試輔助函式把不存在的 forge_etags 列當成非空 u64）；CI 未設此變數，這些測試在 CI 中提前返回而假綠 | (a) 只需要 Unix socket 的整合測試不得以環境變數開關（GitHub Linux runner 有 Unix socket），必須在 CI 的 test-support 步驟實跑；只有需要 root 或 docker 的測試可保留開關並標明由編排者／CI root 或 container job 實跑。(b) 修正測試輔助函式：429／403／malformed 情境沒有成功抓取時 forge_etags 可無列，讀取為 `Option`，C6 斷言（只阻塞依賴的 claim、monitor 保持回應、壞觀測隔離）照樣成立。此規則適用所有 M4 包 |
| m4-wp5-r14-rulings（2026-10-16） | 一次性 CI r2 Windows：`s11_12_credential_dir_rename_replace_detected` 失敗（r1 時 Windows 碰巧通過）。Windows std 沒有穩定 inode，同長度同內容的 rename 在同一 mtime tick 內無法以 metadata 區分 | F-SNAP3 在 §16 平台欄本為 Linux：測試以 `#[cfg(unix)]` 限定（編排者直接修正，不改產品語意、不放寬斷言）；Windows 的憑證替換偵測仍由 mtime／長度涵蓋，不另立保證 |
| m4-wp4a2-r12-rulings（2026-10-16） | 本機實建 r12：F-VOL4(iv) 停在補充列提交之後，檢查容器讀到 release_records＝0。原因是編排者 r12 發現要求唯讀檢查使用 `immutable=1`，這會忽略 WAL，而 store 是 WAL 模式 | 修正前一條指示：驗收腳本的檢查容器以 `--user 0`、`mode=ro`（不得用 immutable）開 SQLite，`/state` 以可寫掛載讓 SQLite 建 -shm；檢查本身不寫入。編排者直接修正驗收腳本（7a06ce4），不改產品 |
| m4-wp4a2-r12b-rulings（2026-10-16） | 本機實建 r12b：F-VOL4 全過；F-VOL5 的真 job 跑不完——`init_repo` 只建空 repo（沒有 commit、沒有 main），Core 報「缺少目標分支 snapshot：repo/main」。容器內真 job 依賴 WP8 的租約 UID／root wrapper（同 m4-wp4a1-r7-rulings (b) 延後 F-INIT2 容器案的理由） | F-VOL5 拆兩半：(a) WP4a-2：初始化完成（四份 `complete`、DB 已有 schema 與 gate）、daemon 曾 ready 並開過 intake，停容器後刪除 `state.db`／`-wal`／`-shm`，重啟必須拒絕（原因「初始化已完成但 state.db 不存在」＋提示 `thala-ctl restore-backup`），且 `/claim`、`/git` 位元組不變、不重建 DB；(b) WP8：在可跑真 job 後補「跑過一個 job 再刪 DB」的版本（`init_repo` 須有初始 commit 與 main，先 git refresh 再 submit）。(a) 通過即可把 F-VOL5 計為 WP4a-2 通過，(b) 列入 G5 carryover |
| m4-wp10-x8-timing-rulings（2026-10-17） | WP4a-2 一次性 CI r1（38926163182）Linux：WP10 的 `x8_slow_forge_does_not_delay_unrelated_ready_launch` 失敗——假 gh 停 1 秒、斷言 launch < 500ms，CI 負載下 launch 本身可超過 500ms。WP10 合併後 socket 整合測試不再以環境變數跳過，這是它第一次在 CI 實跑 | 包自己的測試不得列入 flaky 清單，改修測試時間差：假 gh 停 5 秒、launch 門檻 3 秒（仍可區分「等了 forge」與「沒等」，斷言語意不變）。編排者直接在 feature 修正。WP14 前檢查其他以絕對毫秒門檻判斷「沒被阻塞」的測試 |
| m4-wp5-r15-rulings（2026-10-17） | WP5 一次性 CI r4 Windows（含重跑）與本機 r11／r12／r15 反覆出現 `m3_wp13_daemon_refused_discovery_keeps_previous_snapshot` 失敗：測試在第一個 daemon 仍執行時就以「第一筆含 codex 的 snapshot」為基準；WP5 讓 discovery 按 harness 分批持久化，第一輪 daemon／Core 收尾時可再寫入後續 harness 的 snapshot | 測試前置修正（斷言不變）：第一輪 daemon 停止後，等最新 agent snapshot 連續 1 秒不變才取基準；仍斷言被拒絕的 discovery 不得新增或取代 snapshot。編排者直接修正。修正併入 feature 後，`m3_wp13` 移出已知 flaky 清單 |
| m4-wp11-r1-rulings（2026-10-17） | WP11 r1 依 §13.1 停工並回報兩個契約缺口：(1) 主迴圈只持有 `&Connection`，release 模組無法讓 daemon 釋放維護共享鎖，還原取不到排他鎖；(2) `cli_m4/volume.rs` 只有 `Adopt`，`restore.rs` 無法接上 `thala volume restore-backup` | (a) 授權 WP11 修改 `thala-daemon.rs` 主迴圈的連線持有方式：引入 daemon 程序內的**維護排空登記**（通用機制，非只主連線）——每個 daemon 持有的 SQLite 連線（主迴圈、monitor 依 §13.6 第 32 列、日後 WP5 的 discovery／憑證 worker 與 WP10 的 forge worker）在每次使用前檢查維護要求；收到要求時關閉連線並回報已排空，維護結束後重開。主迴圈在維護期間不推進任何 claim／job（等同 ReleaseSwitch 的外部效果暫停），正常流程的行為與 M1～M3 一致。(b) 授權 `cli_m4/volume.rs` additive 新增 `Restore` 子命令，分派到 `cli_m4/restore.rs`。(c) WP5 尚未併入 feature：WP11 以通用登記介面實作並為現有 worker（WP10 forge worker）接上；WP5 合併時由編排者把其 worker 接上登記 |
| m4-wp11-r2-rulings（2026-10-17） | WP11 r2 再次停工：§9.5 第 6 步要求新 Core 的 `core-runtime.json` 自報與 manifest 相符的 build，但 `core_loop.rs` 的 `CoreRuntimeIdentity`（寫入）與 `thala-daemon.rs` 的讀取型別（`deny_unknown_fields`）都沒有此欄位、也未授權 | (d) 授權兩端同步 additive：`CoreRuntimeIdentity` 新增 `build: Option<BuildId>`（`skip_serializing_if = "Option::is_none"`），值為 Core 啟動所用 release manifest 的 build（m4-wp4a2-r7 的 `BuildId::of_candidate(Git{tree})`），Local／無 manifest 為 None；daemon 讀取型別同步加入且容許缺欄位（舊 Core 相容）。(e) **WP11 契約補充預先授權**：在 §13.3 WP11 列範圍內的 additive 補充（新可選欄位、新 enum 變體、已授權檔案中的新入口、test-support fixture）直接實作，於回覆列為 `contract_additions`；只有需要改變 M1～M3 既有行為／測試期望，或改動其他包擁有的語意時才停工回報。不得以單一缺口停工而不實作其餘部分 |
| m4-wp5-cred6-rulings（2026-10-17） | WP5 合併前啟用 F-CRED6（§13.3 容器 fixture 啟用時點：憑證快取等 WP5）：本機實跑時 container preflight 拒絕「credential source file owner UID 1000 exists in the container」——ubuntu 基底 image 保留預設 `ubuntu`（UID／GID 1000），而 1000 是最常見的 host 憑證擁有者；CI runner 是 UID 1001 故未暴露 | runtime-base 建立帳號前移除基底的 `ubuntu` 使用者與群組（§3.4 只允許計畫列出的容器帳號；F-CRED5 的檢查不放寬）；`docker/tests/wp4a2.sh` 匯出 `WP5_READY=1` 啟用 F-CRED6。編排者直接修正 |
| m4-wp11-r3-rulings（2026-10-17） | WP11 r3 實作主體後回報三缺口：(1) release.rs 的 native syscall（openat2 等）必須在 platform 模組（unsafe lint）；(2) 程序環境只能由 bin 讀（env lint），`current_compatible()` 無 config 參數；(3) 正式 Core 開檔範圍固定 schema 5，schema 6 的 `--allow-migration`／C8-D 驗收無法進行 | (1) 授權在 daemon 的 platform 模組 additive 新增 release 需要的 syscall helper（安全包裝），release.rs 只呼叫安全介面；unsafe lint 不放寬。(2) 授權 bin main（`thala-daemon.rs`、`thala-core.rs`）與 CLI 入口 additive 讀取所需環境值並以參數／設定欄位注入 release 模組；`current_compatible()` 改為接受注入值；env lint 不放寬。(3) 授權 test-support 下註冊一個 schema 6 fixture migration（只在 `--features test-support` 編譯），Core 開檔接受範圍改由已註冊 migration 推導（正式建置仍為 5）；用於 C8-D 與 `--allow-migration` 驗收，完成 F-REL25 |
| m4-wp6-wp5merge-rulings（2026-10-17） | WP6 併入含 WP5 的 feature：`discovery.rs`、`core_loop.rs`、`thala-daemon.rs` 衝突——WP5 把 discovery 改為「per-run 暫存 HOME＋複製快取憑證＋discovery_uid」並把 rediscovery 移到 daemon；WP6 在 adapter.discover 加入 `api_profile` 與憑證目錄參數 | (a) `DiscoveryTask` 採 WP5 欄位（`credential_cache_dir`、`job_tmp_root`、`discovery_uid`）再加 WP6 的 `api_profiles`；不保留 `credential_source_home`／`credential_source_dir`。(b) `adapter.discover(table, runner, api_profile, credential_home)` 的憑證位置傳 per-run 暫存 HOME（快取副本）；pi key 從暫存 HOME 的快取副本讀取（pi 的 harness 表 `credential_files` 須含 key 檔，§3.3 版面），仍不得出現在 argv／env／log／snapshot（F-PI7 adapter 半邊）。(c) `core_loop.rs` 採 WP5 版（rediscovery 由 daemon 擁有），WP6 的 pi／agy 走同一條 daemon discovery 路徑。(d) `thala-daemon.rs` 的 discovery 呼叫採 WP5 參數再加 `api_profiles` |
| m4-wp11-adv1-rulings（2026-10-17） | WP11 對抗審查 r1 指出：WP3 的 `advance_release_promotion`（thala-store write.rs）對所有 `Switched` 都要求備份，但 §9.4 同 schema 熱切換不需備份；WP11 因此另寫狀態持久化入口繞過 | 依 §9.4：只有 schema 變更（`--allow-migration`、from_schema≠to_schema）的切換要求備份；授權 WP11 修改 `advance_release_promotion` 的備份前提為「僅 migration 切換」並補測（同 schema 無備份可切換、migration 無備份拒絕），移除 WP11 另寫的狀態持久化入口，release 狀態一律經 store 單一入口 |
| m4-wp4b-adv1-rulings（2026-10-17） | WP4b 首次對抗審查（8H6M1L）回報規格待裁決：§11.1 第 15 步仍寫 `claim.json --file`；installer 的 image 包裝與 host 抽取跨包；runbook 實跑紀錄 | (a) smoke 以 m4-wp12-r1-rulings (c) 的內建固定 smoke 為準，§11.1 第 15 步文字同步改為「內建固定 smoke（不讀外部 claim 檔）」。(b) host installer 交付鏈由 WP4b 負責：授權 `docker/Dockerfile` additive 把 host installer 打包進 image（供 `thala-ctl build` 抽取），`build.sh` 抽取並驗 digest。(c) runbook J1～J7、J10、J12 的實跑紀錄屬編排者驗收（§13.3），WP4b 只交付 runbook 文字與可執行步驟 |
| m4-wp7-adv1-rulings（2026-10-17） | WP7 首次對抗審查（4H4M）回報契約缺口：`quota_reservation_pct` 進不了既有 store 派工介面；§7.6 inspect 的 usage／trace 缺 CLI 入口與 `InspectView::Job` 欄位；FallbackTrace 要等於推導；WP7 需要的共用檔掛點 | (a) 授權 store 派工入口 additive 接收 `quota_reservation_pct`（或含它的預留設定）。(b) 授權 additive 的 `thala inspect` job 層 usage／trace 呈現：`InspectView::Job` 新增可選欄位與對應 CLI 輸出，WP7 擁有。(c) FallbackTrace 由同一次推導產出：推導結果 additive 攜帶選模上下文（候選、排除理由、SemanticRepair、獨立性判斷後的選擇），不改 M1 選模結果與順序；Core 在同交易寫 FallbackTrace 與 claim diagnostic。(d) 共用檔只允許最小掛點：`core_loop.rs` 的派工交易呼叫點（預留、trace 寫入）、`harvest.rs`（WP7 擁有）、`monitor/m4/api_budget.rs`；WP7 對 WP10 模組與共用檔主體的其他修改須還原 |
| m4-wp11-adv2-rulings（2026-10-17） | WP11 對抗審查 r2 指出 m4-wp11-adv1-rulings 以「from／to schema 不同」作為備份前提，與 F-REL33(c)（DB 已還原、`current` 仍指向較新 schema 時必須能回採舊 image）衝突 | **修正 m4-wp11-adv1-rulings**：備份前提改為「本次切換會對 DB 執行 migration」，即 DB 目前的 `user_version` 低於目標 release 的 schema；DB 已等於目標 schema（含 D-31 還原後回採舊 image）不需備份。schema 不得以 migration 降版；DB 高於目標 schema 的切換仍拒絕（除非是規格定義的還原路徑）。補測：同 schema 無備份可切、migration 無備份拒絕、F-REL33(c) 回採舊 image 無備份可切 |
| m4-wp8-r3-rulings（2026-10-17） | WP8 r3：20 個啟動真 daemon 的 test-support 測試失敗，連健康 claim 都「沒有可用的 agent model」——疑為 WP5 移交 (a)（Local 穩態缺來源時 login 逾時不得沿用 LoggedIn）實作過寬，把 Local 模式「從未設定憑證來源」也當撤銷 | Local 模式（M3 語意）：憑證來源目錄不存在、且從未觀測過任何來源檔時，不視為撤銷，沿用 harness 自身登入狀態；只有 (i) 容器模式，或 (ii) 曾有持久化的來源指紋、之後來源消失／變更，才推得撤銷並讓 login 逾時合併改為 LoggedOut。M1～M3 測試期望不得改 |
| m4-wp7-adv2-rulings（2026-10-17） | WP7 對抗審查 r2（1H4M）回報：(1) pi 進入訂閱替代路徑違反 §7.2；(2) Core 讀不到 job HOME 內的 Codex rollout 額度；(3) Claude quota 事件（SP4 樣本）缺事件時間 | (1) 授權 WP7 在 `thala-store` `facts.rs` 加最小過濾入口，pi 不進訂閱替代候選；M1 選模規則不動。(2) 由 wrapper（以 job UID 執行、可讀 job HOME）在 job 結束時從 rollout 抽出 quota 觀測，寫入 Core 收取的 wrapper 結果（additive 欄位）；授權 `wrapper.rs` 只限此 additive 輸出（與 WP8 的憑證部分分開，合併時由編排者處理衝突）；不得放寬 HOME 權限或提升 Core 權限。(3) 保守合併：同一 reset 視窗內，耗盡狀態保留到 `reset_at` 過去為止；無可靠時間戳的觀測不得把「已耗盡」降回「未耗盡」，只能維持或升級 |
| m4-wp8-adv1-rulings（2026-10-17） | WP8 首次對抗審查（7H2M）回報：(1) §8.3 寫 `/opt/rust`，image 與預設設定用 `/opt/rust/rustup`／`/opt/rust/cargo`；(2) 規格要求 `env_passthrough`，凍結的 harness 指令表型別沒有；(3) WP8 新增 store 兩個 refresh completion API 與 `credential-source-fingerprints.json`；(4) WP8 分支早於 WP6 合併，`agents/pi.rs` 仍為空 | (1) `/opt/rust` 是工具鏈根目錄；權威值為 `RUSTUP_HOME=/opt/rust/rustup`、`CARGO_HOME=/opt/rust/cargo`（image 與預設設定），job 環境與候選 image 一致使用。(2) 授權 WP8 additive 在 harness 指令表型別加 `env_passthrough: Vec<String>`（serde default 空），並更新出貨表；環境白名單＝固定白名單＋該 harness 的 env_passthrough。(3) 追認兩個 store API 與指紋持久化格式（WP5 移交所需、additive）。(4) WP8 先併入含 WP6 的 feature，F-PI7 grants 半邊在含 WP6 的候選上驗收 |
| m4-wp7-adv3-rulings（2026-10-17） | WP7 對抗審查 r3（1H3M）回報：(1) §7.2 要求 pi 未登入／profile 無效時 blocked，但 API lane 只接授權與 budget；(2) 非預設 weekly TTL 未傳到 store 的視窗重載與派工檢查 | (1) 授權 Core 在 API 派工路徑加最小可用性掛點：pi 的 discovery 結果（登入、profile 有效）不可用時該 job blocked、不占預留與名額；pi 仍不進訂閱候選，M1 選模順序不變。(2) 授權 additive 參數把設定的 quota TTL 傳進 `facts.rs` 的視窗載入與派工檢查，收取、載入、派工三處用同一值 |
| m4-wp8-r13-rulings（2026-10-17） | WP8 F-INIT2 容器案：假 Codex 未讀到 scenario。根因：daemon 依 M3 語意以**行程環境**的 `executable_env`（THALA_CODEX_BIN 等）解析 harness 執行檔並覆寫設定檔的 `harness_executables`；測試以 `docker run --env THALA_CODEX_BIN=…` 傳入，但 `thala-init` 啟動 daemon 時 `env_clear()` 只保留 PATH、LANG、THALA_CONFIG、THALA_RUNTIME_INSTANCE_ID，變數在 thala-init 被丟棄 | `thala-init` 轉傳 harness 表 `executable_env` 宣告的變數（THALA_CODEX_BIN、THALA_CLAUDE_BIN、THALA_AGY_BIN、THALA_PI_BIN），僅在容器環境已設定時轉傳；其餘變數照樣清除。理由：與 M3 daemon 從行程環境讀取的語意一致，容器環境由 host 端 thala-ctl 設定、信任等級同設定檔 |
| m4-wp13-select-rulings（2026-10-19） | WP13 受控對照七變體 rubric 審查完成，opus 變體最高分（3/3/4/3）且唯一 0 high，選為合併版本；三個 Claude 變體共同回報 spec_gaps | (a) 授權 daemon 的 platform 模組 additive 新增 WP13 需要的 helper（statvfs、stderr／log 導向），unsafe 只在 platform。(b) 授權 WP13 在 `cli_m4/health.rs`（WP4b 已合併）additive 接上 storage_fault 退出碼：故障 60 秒內 2、超過 1。(c) `--log-file` 為可選旗標，M4 期間 thala-init 不傳；daemon 帶 `--log-file` 時以 `--log-file <state_dir>/core.log` 啟動 Core，Core 自寫檔、不繼承 daemon 管線（避免 EPIPE）。(d) 測試共用設定把 `critical_bytes` 調低（例如 1 MiB），避免 CI runner 空間觸發 DiskCritical。(e) WP5 已把週期工作拆成 `schedule::tick_runtime`，WP13 的 disk／retention／storage_fault tick 接在 `tick_runtime`，不改 WP5 的 worker 結構 |
| m4-wp4a1-merge（2026-10-16） | WP4a-1 `m4-image-init`：`docker/Dockerfile`（apt snapshot、ci-release／ci-test／prod flavor）、`versions.env`、`uids.env`、harness `package-lock.json`、`thala-init`（PID 1、supervisor、退避與 exhausted、SIGHUP 恢復、instance id 注入）、wrapper（env_clear）、daemon 容器 preflight（能力、唯讀 rootfs、instance id、Docker API 不可達、/proc 可讀）、`container.rs` 的 docker API 週期探測、`docker/tests/wp4a1.sh` 與 `wp4a1-deferred.sh`（延後案例依 m4-wp4a1-r5／r7-rulings 由 WP4a-2、WP5、WP8、WP4b、WP14 啟用） | Codex 9 輪（luna）；Sonnet 審查與本機實建 3 次；astra 6 輪；一次性 CI 4 次，最終 38799536839 三 job 綠（container job 原樣建置兩個 image、wp4a1.sh 全過、F-C8C5 實跑）；併入最新 feature 後本機 gates＋test-support 全綠 |
| m4-wp12-merge（2026-10-16） | WP12 `m4-c9-installer`：host 端 `thala-installer`、installer.rs（Engine、journal、flock＋InstallerLockRecord、`resume --recover`、第 12 步子狀態、abort、InstallerTargetRecord 目標身分比對）、以 fd 為錨點的根目錄存取（symlink／hardlink 逃逸防護）、FixtureLegacy 與 `thala-fake-legacy`、`InstallTargetPort`（含 health、submit_smoke／smoke_done）、`thala-ctl.d/replace.sh`、`thala submit --smoke`、F-C9-9／10／20／21 容器測試本體 | Codex 4 輪（gpt-6.1-sol；r1 契約不足停工、r2 停工、r3 綠、r4 修 astra）；astra 1 輪、Sonnet 確認 1 次（0H0M3L，3 個 low 與 CtlTarget 契約轉 WP4b）；一次性 CI 38865347760 三 job 首跑綠；合併順序依 m4-g4-r2-rulings (h) 為原則，WP12 與其他包重疊小、先就緒先合併 |
| m4-wp9-merge（2026-10-16） | WP9 `m4-merge-v8`：thala-git `execute(Merge)`、merge_intents（崩潰恢復以 intent 的 planned commit 為準）、Core 端 HeadMerged、ship ref 登記（含衝突結果；孤兒 ref 照刪並記 cleanup 回報與 doctor）、cleanup 寫 recycled_seq、ReleaseSwitch 時只報告、git.execute 與 merge-tree 前經 `gates::git_effects_open`、repo id（只在 daemon 有設定時比對）、E0 development→Done 驗收、crash point GitMergeAfterIntentBeforeCas | Codex 11 輪（r1～r7 gpt-6.1-sol；r8 起經 JEV 路由，仍為 sol）；對抗審查 5 輪（r1～r2 astra、r3～r5 gpt-6.1-sol，最終無發現）；一次性 CI 38891873201 三 job 首跑綠；worktree 移除／prune 的 ReleaseSwitch gate 轉 WP11；合併順序依 m4-g4-r2-rulings (h) 為原則，WP9 先就緒先合併 |
| m4-wp10-merge（2026-10-16） | WP10 `m4-github-refresh`：github.rs forge worker（回應／snapshot／windows／ETag 同交易落盤、spawn 前先記帳、逾時與管線讀取上限、回應 PR 號碼比對）、`thala-fake-gh`（限 test-support）、forge UID 子程序、ETag／視窗／backoff、依賴保留（只刷新仍被非終態 claim 引用的 PR）、`forge_intent` Core 接線、`thala refresh --forge`、`cli_m4/forge.rs`、`monitor/m4/forge.rs` 與 monitor 接線、C6 subset GitHub 半邊（Unix socket 整合測試不再以環境變數開關，CI 實跑） | 9 輪（r1～r2 gpt-5.6-terra、r3～r7 gpt-6.1-sol、r8 agy gemini-3.8-flash-high（JEV v2）、r9 sol）；對抗審查 5 輪（r1～r2 astra、r3～r5 sol，最終無發現）；一次性 CI 38904002637 三 job 綠；併入含 WP9 的 feature 後本機 gates＋test-support 全綠；F-GH6（root）由 CI root 步驟、F-C6S1／2／4 與 F-GH1 的容器證據歸 WP14 |
| m4-wp4a2-merge（2026-10-17） | WP4a-2 `m4-container-bootstrap`：容器 bootstrap 與 volume 生命週期（volume-set 標記與 §5.6 決策表、`thala volume adopt`、`--init` 單交易與崩潰點收斂、首次 release 種入、BuildId＝候選 tree、身分先於鎖、container preflight、state DB 與 sidecar 0600／Core UID 擁有權（Local 既有 DB 收緊後繼續、owner 不符 fail-closed）），F-VOL1／F-VOL3／F-VOL4／F-VOL5(a)／F-C8C3 容器半邊／F-INIT3 驗收 | 14 輪（r1～r7 luna／sol、r8～r13 agy gemini-3.8-flash-high（JEV v2）、r14 sol）；對抗審查 6 輪＋grok-4.7 確認 2 輪（最終無發現）；編排者本機實建 `docker/tests/wp4a1.sh`／`wp4a2.sh` 皆通過（19 通過、6 依裁決延後）；本機 root-mode 22/22；一次性 CI 38951097860 三 job 綠；F-VOL5(b) 與 F-INIT2 容器案歸 WP8 |
| m4-wp5-merge（2026-10-17） | WP5 `m4-periodic-snapshot`：週期 discovery 與憑證輪詢（daemon 觸發、per-run 暫存 HOME、容器 discovery_uid、憑證快取與 §3.3 版面、Local 保留 M3 CLI refresh）、機械 skill 觀測（Windows 路徑）、週期工作移出主迴圈（獨立 worker＋非阻塞通道，不延遲無關 launch）、`schedule::tick` 擁有者；image 移除基底 `ubuntu`（UID 1000）並啟用 F-CRED6 | 18 輪（luna／terra／sol、r14 agy gemini、r18 agy opus（週額度中斷，編排者補 fmt））＋編排者修正（F-SNAP3 限 Linux、m3_wp13 基準時機、合併解衝突、F-CRED6）；對抗審查（astra／sol）＋grok-4.7 確認；剩 2 medium 依停止規則移交 WP8；本機 gates、test-support、root-mode 22/22、容器驗收 20 通過 5 延後；一次性 CI 38983388052 三 job 綠 |
| m4-wp6-merge（2026-10-17） | WP6 `m4-harness-pi-agy`：pi 與 agy harness adapter（pi 走 OpenAI 相容 usage 格式、API profile、key 只從憑證快取副本讀取且不出現在 argv／env／log／snapshot（F-PI7 adapter 半邊））、agy adapter、fake pi／agy；併入 WP5 的 discovery 介面（per-run 暫存 HOME＋快取副本＋discovery_uid，rediscovery 由 daemon 擁有） | 7 輪（luna／sol）；對抗審查 2 輪（astra）＋grok-4.7 確認（無發現）；本機 root-mode 22/22；一次性 CI 38988748395 三 job 綠；F-PI7 grants 半邊歸 WP8 |
| m4-wp7-merge（2026-10-17） | WP7 `m4-quota-budget-fallback`：quota 事件解析與 `merge_quota_windows` 接線（Codex rollout 經 wrapper 輸出、Claude 無時間戳保守合併）、每訂閱預留、usage 與 settlement、pi API 預留結算與可用性掛點（pi 不進訂閱替代）、`thala budget api create`、FallbackTrace（同次推導）、CostView、`monitor/m4/api_budget.rs`、inspect job usage／trace | 4 輪（r1 grok-4.7 額度中斷、r2～r4 sol）；對抗審查 3 輪（sol）＋確認（agy gemini-3.8-flash-high，無發現）；本機 gates＋test-support、root-mode 全過；依 10-17 起的批次規則不跑一次性 CI，最終 PR 時一併跑 GitHub CI |
| m4-wp11-merge（2026-10-17） | WP11 `m4-hot-release-c8d`：daemon `release.rs` 狀態機（install／promote／health／Healthy／RolledBack）、`openat2` 來源檢查、digest 重驗、備份（私有暫存＋不可覆寫原子發布）與兩種還原（自動回退、`thala volume restore-backup`）、`--allow-migration`（備份前提＝會執行 migration）、DAEMON_PROTOCOL／MONITOR_WIRE、`thala-core` release 旗標與 build 自報、維護排空登記（主迴圈、monitor、WP5 worker、WP10 forge worker）、ReleaseSwitch 期間外部效果與 worktree 移除暫停、thala-ctl.d 腳本、fixture release | 11 輪（r1～r4、r7～r11 sol，r5～r6 grok-4.7）；對抗審查 3 輪（sol）＋確認（agy gemini，無發現）；本機 gates＋test-support、乾淨負載 3 輪（release 32、c6 14、wp5_periodic 11 全過）、root-mode 22/22；依批次規則不跑一次性 CI |
| m4-wp4b-merge（2026-10-17） | WP4b `m4-host-ctl`：host 端 `thala-ctl`（build 含 host installer 抽取、preflight、up／down（先開 Drain）、restart、reload、init-reset、exec、exec-root、health、logs、sync-creds／sync-skills（穩定父目錄、同目錄 mv、mv -T）、seed-repo、volume-key、disk-guard（經一次性容器查 volume 空間）、doctor）、`thala health`、`thala admin check-config／init-layout --repair`、image HEALTHCHECK、WP12 的 3 個 low 與 CtlTarget 契約 | 8 輪（r1 grok-4.7 額度中斷、r2／r4 sol、r3／r5～r8 agy gemini）；對抗審查 1 輪（sol，8H6M1L）＋確認（agy gemini，14 項皆落實）；本機實建 wp4b.sh 可實作項全過（F-CTL2／4／6、F-IMG7、F-INIT6、F-DOC7、F-DOC9）、wp4a2 回歸 22／4、root-mode 22/22；延後：F-DOC9 launch 與 C9 smoke Done（WP8 合併後以 WP8_READY=1 重跑）、F-DOC7 volume（WP13）；runbook 實跑屬編排者（WP14） |
| m4-wp13-merge（2026-10-19） | WP13 `m4-doctor-retention`（受控對照勝出：opus 變體）：disk 水位 gate（statvfs、有上限走訪於背景執行緒、critical_pauses_launch）、storage_fault 閂（daemon 與 Core 皆觸發、退避、探測、launch 讀 storage-fault.json、擋 launch 時隔離準備目錄）、refs/thala 盤點、retention（runtime／skill cache／release／backup，背景執行、RetentionFailed 不中止）、通知 compaction（daemon 端、cursor 保護起點）、`--log-file`（Core 自寫檔）、`thala health` 儲存故障退出碼、tick 接在 schedule::tick_runtime | 七變體受控對照（luna／terra／sol／gflash／haiku／sonnet／opus，固定 Sonnet rubric 審查，opus 3/3/4/3、唯一 0 high）；整合輪 r3（sol）併入目前 feature 並修審查 G 的 4 medium 與 m4-wp13-select-rulings (a)～(e)；確認審查（agy gemini）無發現；本機 gates＋test-support、root-mode 23/23 全過；F-DOC1／3／4／8 容器與 root 案歸 WP14 |
| m4-wp8-merge（2026-10-19） | WP8 `m4-isolation-candidate-test`：容器 UID 隔離（UID pool 租約、process scan、setsid straggler 回收）、candidate test 隔離（§17D）、thala-init 監督（F-INIT2 重啟上限、SIGHUP 恢復、BIN 變數轉送）、process probe（F-C8B3）、DockerApiReachable（F-IMG10）、job log 由 wrapper 設為 Core 可讀並以 O_PATH 穿越 0711 上層、wrapper 不繼承 job TMPDIR、gate_runner 失敗必寫診斷且不輸出未信任引數、預設設定補 python3 | 26 輪（r18～r22、WP13 r3 為編排者直派 sol，記入 jev-overrides；r23 起經 JEV）；本機 gates＋test-support、root-mode 46/46（uid 32）、wp8.sh（含 wp4a2：fixtures 23/23、deferred passed=26）連續三次全過、WP8_READY=1 WP13_READY=1 wp4b.sh 全過（C9 smoke Done、F-DOC7 volume、F-DOC9、F-CTL1/5/7）；sol 對抗審查 1 medium（診斷洩漏引數）於 r26 修正、確認審查無發現；M3 容器重跑歸 WP14 |
| m4-wp14a-rulings（2026-10-20） | WP14a `m4-wp14-container-fixtures`：(a) §12.4 M3 容器重跑名單改在 ci-test image 執行可接受——ci-release 依設計不含 test-support（crash_point 編譯排除），M3 測試執行檔只能來自 ci-test；條件是 wp14 斷言 ci-test 與 ci-release 共用同一 runtime-base（OS 套件、UID／群組設定、/opt 佈局與入口腳本的 layer digest 或等價內容 digest 相同），C5（F-X1a）、F-CT6 與 10 項容器 fixture 仍在 ci-release 執行。(b) 授權 WP14a 修正容器驗收實跑揭露的產品缺陷：`harvest.rs`（planner 採納讀 DecisionKind、採納失敗可見阻塞且可重放、branch_mutation 的已登記 worktree 判定）、`core_loop.rs`（採納失敗 view、process_claim 開頭重放採納，tick 階段順序不變）、`release.rs`（容器以 Core UID 量測 /proc/PID/exe digest）、`envelope_io.rs`＋doctor 寫入端（daemon-doctor.json 由 state 目錄擁有者可讀）、`cli.rs` 錯誤訊息、`upgrade-image.sh`（installer label、預檢、doctor 明細）；每項須有反例測試 | astra 對抗審查 r1 規格矛盾兩項由編排者裁決 |
| m4-wp14a-r11-rulings（2026-10-20） | WP14a 確認審查 r4：(c) J8 第 6 步與 §5.7 `Drain` 列矛盾（內建 release 於第 5 步即到 `Healthy` 自動關 `Drain`，早於 doctor；J8 要求任一步失敗閘門保持關閉）——以 J8 為準：`Healthy` 自動關閉不適用 origin＝upgrade 的 `Drain` gate，只由 doctor `--strict` 通過後的 `drain --reopen` 關閉；其他 origin 行為不變；授權 WP14a 修改 `thala-store` 的 promotion 終態關閘邏輯並補「真實 promotion 到 Healthy 後 doctor 失敗 → gate 仍關、無新 launch」反例。(d) branch_mutation 對『launch 後登記、job 執行期間已標記 Deleted』路徑的判定採收取時存在性（r10）並接受兩項殘餘：①他 claim 的 worktree 實體刪除失敗、收取時仍存在 → 無辜 job 得 BranchMutation（fail-closed 方向，diagnostic 列出路徑，操作者處理）；②job 重建該路徑、之後被 Thala 的刪除重試移除 → 未報（違規 worktree 已被 Thala 移除，效果已撤銷）。精確判定需新增『實體刪除完成』事實與 wrapper 觀測 seq（schema 變更），不在 WP14a 範圍，列入 g5 carryover。(e) wp14 驅動須把受審來源綁定到輸入 image：乾淨 worktree、兩個輸入 image 的 revision label 等於 HEAD tree，且出貨二進位 build-info 的 source tree 相符，否則拒絕 | 確認審查 r4 三項由編排者裁決 |
| m4-wp14a-merge（2026-10-20） | WP14a `m4-wp14-container-fixtures`：`docker/tests/wp14.sh`／`wp14.py`（ci-release 跑 F-C8A1、F-C8B1、F-C8C1、F-C8C2、F-DR4、F-REL1、F-C6S3、F-C6S5、F-CT6、F-X1a；ci-test 跑 M3 c6、c8、lifecycle、uid、uid_daemon、trust、skills、monitor、worktree 一般與 root；runtime-base 等價內容 digest 含 /opt/rust、/opt/node；輸入 image 綁定受審 source tree；F-X0a 與真實憑證案例 DEFERRED 至 WP14b／WP14c）；產品修正依 m4-wp14a-rulings 與 m4-wp14a-r11-rulings（planner 採納、branch_mutation、Core UID 量測 runtime digest、doctor 檔可讀、upgrade-image doctor 前不重開、Healthy 不關 origin＝upgrade 的 Drain）；C9 oracle 修正（測試錯、產品對） | 12 輪（JEV 派工：codex、agy gemini、sol）；astra 對抗 1 次、確認審查 5 次（末次 agy gemini 0 項）；本機 gates＋test-support 全綠（flaky：s17f_4、m3_wp7_os_lock、m3_wp7_r14 各重跑 3/3）、root-mode 46/46、wp14.sh 29/29（r12，乾淨 worktree、image revision＝HEAD tree）、無殘留容器／volume |
| m4-wp14b-rulings（2026-10-20） | WP14b `m4-wp14b-prod-rerun`：(a) owner 裁決 WP14 真實憑證「codex／claude 實跑，pi 先缺」，O-02 agy 本機檔複製未獲同意——prod image 允許在 `THALA_AGY_URL`／`THALA_AGY_SHA256`、`THALA_PI_URL`／`THALA_PI_SHA256` 未提供時建置：對應執行檔不放入 image（不得放 fake 替代品），`harness-versions.json` 對該 harness 記為缺（不得猜版本），image 加 label `thala.harness-absent`（逗號分隔，例 `agy,pi`，全部提供時為空字串）；只提供 URL 或只提供 sha256 仍拒絕建置；有提供者照舊驗 sha256。F-IMG2／F-IMG4 對 label 宣告缺少的 harness 改斷言『確實不存在且 discover 誠實回報未安裝』，未宣告者照舊要求存在且版本三方一致。出關報告依 §1.5：X1 的 C5 只宣告 codex／claude，X4 的 agy／pi 列寫「缺 image 來源」，X7 為「實作完成、缺實證」。授權 WP14b 修改 `docker/Dockerfile`、`docker/build.sh`、`docker/generate-harness-versions.py` 及對應測試。(b) prod 實跑揭露：daemon 啟動時 `resolve_harness_executables` 對任一 harness 執行檔不存在即整體失敗（`harness executable was not found on PATH: agy`），thala-init 反覆重啟、永不 healthy，違反 FM-09／C6「CLI 消失只影響依賴者」。裁決：執行檔不存在（NotFound）的 harness 標為不可用——不派工、discover snapshot 誠實回報未安裝／執行檔缺，daemon 照常啟動，其他 harness 不受影響；執行檔存在但設定不合法（相對路徑含目錄、非一般檔案等）仍屬 config 錯誤照舊拒絕。授權 WP14b 修改 `config.rs`、`bin/thala-daemon.rs`、`cli.rs` 與 discover 相關碼，須有非容器單元／整合反例（缺 agy、缺 pi、兩者皆缺時 daemon 可啟動且 codex／claude 可派工；不合法設定仍拒絕）| 編排者依 owner 10-20 前裁決與 §1.5 O-01／O-02 處置；(b) 依 prod 實跑 |
| m4-wp14-vendor-rulings（2026-10-20） | owner 10-20 授權（取代 m4-wp14b-rulings (a) 中「O-02 未同意、O-01 缺」的前提；(a) 的「未提供時可缺」能力保留供 CI 與未提供來源的建置）：(1) O-02 agy：同意以編排者本機已安裝的 agy 執行檔放入**本機** prod image（不推送 registry），記錄版本與 sha256；版本以實際檔為準（本機現為 1.4.2，§3 版本表的 1.3.5 需同步更新或記為實際值），仍 `dispatch_enabled=false`、只 discover。(2) O-01 pi：image 內安裝 pi 執行檔（來源、版本與 integrity 由實作包鎖定並記錄），provider＝Anthropic API，model＝`claude-haiku-5-5`（僅作測試），憑證＝owner 環境的 `ANTHROPIC_AUTH_TOKEN`，只經 `thala-ctl sync-creds` 以憑證來源目錄檔案交付（沿用 O-01 補充：不經 host 環境變數、不進 image、不進 log／repo／報告）；API budget：owner 10-20 定每月 200 美元；以 Haiku 5.5 最高單價（>100K prompt 的 output 2.50 美元／百萬 token，乘 inference_geo 1.1 倍）反推保證不超支的硬上限＝72,000 kilo_tokens（T-23 單位，≈72M token；200÷2.75≈72.7M）；實際以 input 為主的負載成本遠低於此（10:1、≤100K 單價約 0.15 美元／百萬 token），待實際 usage 累積後可由 owner 上調。真實 pi 呼叫僅限最小測試 prompt。實作由 owner 指定的 subagent 在 `wt/m4-core/m4-vendor-harness` 進行（不經 JEV，記入 jev-overrides），完成後併入 feature 再供 WP14b／WP14c 使用 | owner 10-20 指示 |
| m4-wp14-vendor-r1-rulings（2026-10-20） | vendor subagent 回報的規格缺口：(1) 版本表改為 agy 1.4.3（本機 agy 會自動更新：10-20 由 1.4.2 升至 1.4.3，建置一律用編排者暫存區的固定副本並核 sha256，版本更新時同步 versions.env、Dockerfile ARG 與測試）、pi＝npm `@earendil-works/pi-coding-agent@1.3.0`（原 `@mariozechner` 套件已更名），以 package-lock integrity 鎖定。(2) T-23 補充：pi API budget 的 `usage_units` 計入 input＋output＋cache_write＋cache_read（皆以 1 token 計）——72,000 kilo_tokens 的保證以每 token 2.75 美元／百萬計，cache 寫入（1.25×input）與讀取（0.1×input）單價皆低於此，全部計入才能維持每月 200 美元不超支；不可觀測者照舊 settle 全額預留。(3) profile 的 `base_url` 目前不傳給 pi（pi 直連 api.anthropic.com），M4 只支援 Anthropic 官方端點，doctor／文件須寫明；非官方端點列 M5。(4) token 以 `ANTHROPIC_AUTH_TOKEN` 存在 pi 程序環境、會被 pi 的子程序繼承——符合「只存在 harness 程序環境」，記為已知風險，不另處理。(5) 單一 job 中任一 usage 不合法即整 job 不可觀測、settle 全額預留：採納（保守）。(6) 真實 Anthropic 呼叫回 `400 invalid_request_error`（token 未綁 workspace，須 `anthropic-workspace-id` header）：待 owner 提供 workspace ID 或換綁定 workspace 的 key；若給 workspace ID，以憑證來源目錄新檔交付（不進 image），由 pi wrapper 寫入 pi 的 models.json 自訂 header | vendor subagent 回報，編排者裁決；(6) 待 owner |
| m4-wp14-vendor-pi-real（2026-10-20） | 第 (6) 項結案：owner 改發綁定 Default workspace 的 key（仍以 `ANTHROPIC_AUTH_TOKEN` 提供），不需 `anthropic-workspace-id` header；`pi/workspace-id` 選用憑證檔保留給未綁 workspace 的 key。真實最小呼叫（image `thala-wp14-prod:vendor`、`thala-ctl sync-creds --harness pi` 交付、單一測試容器預設 bridge、job UID 降權、pi.json argv＋stdin prompt、`claude-haiku-5-5`）成功：stopReason=stop，usage input 4／output 4／cache_write 2446／cache_read 0（計 2,454 token），成本約 0.0003 美元；輸出與 stderr 皆不含 token，測試容器與交付憑證已清除 | owner 提供 key，編排者實跑 |
| m4-wp14b-merge（2026-10-21） | WP14b `m4-wp14b-prod-rerun`：`docker/tests/wp14b.sh`／`wp14b.py`／`wp14b_cases.py`／`wp14b_probe.py`／`wp14b_regressions.py` 與 `crates/thala-daemon/tests/wp14b*.rs`——F-X0a prod 重跑清單 26 項全部在 prod image 上實跑（F-INIT4/5、F-IMG1～5/8/9、F-C8A1、F-C8B1、F-C8B3、F-C8C1、F-C8C2、F-VOL1/3、F-REL1、F-CT1/2/3/5/7、F-ISO4/12/14、F-SNAP6），prod 與 ci-release 出貨二進位 sha256 比對、輸入 image 綁定受審 source tree；產品修正依 m4-wp14b-rulings（a：agy／pi 缺席時 prod 仍可建置並標 `thala.harness-absent`；b：缺 harness 執行檔 → unavailable、daemon 不中止）與 m4-wp14b-r5-rulings（no-candidate gate 不 pin expected_build、`worktree.rs` 在 expected_build 為 None 時仍寫 baseline.json）；F-C8C1 以獨立準備設 retry_limit=2（含首次），其餘案例 1；F-CT7 以「暫停 Core（BEGIN IMMEDIATE 下 SIGSTOP）→ daemon 啟動 pin 錯 expected_build 的 job → drain → 恢復 Core 收取」驗 #1302 history_only（確認審查判定為合法同步屏障）；併入 vendor（m4-wp14-vendor-rulings、-r1-rulings、-pi-real） | 11 輪（JEV 派工：codex luna／sol、agy gemini、claude opus）；astra 對抗 1 次、確認審查 1 次（agy gemini 0 項）；本機 gates＋test-support 全綠（flaky：s17f_4、m3_wp7_os_lock、c8_d3、x8×2 各重跑 3/3）、root-mode 46/46、wp14b.sh 26/26＋F-X0a PASS 並出 EVIDENCE（r11，乾淨 worktree）、無殘留容器／volume；外部：snapshot.ubuntu.com 間歇 5xx＋BuildKit GC（Max Used 12GiB）使 apt 層常失快取，重試後建成 |
| m4-wp14c-rulings（2026-10-21） | WP14c（`m4-wp14c-real-harness`）真實實跑揭露之產品修補授權與例外：(a) `layout.rs`：容器 `/claim/skill-cache` 改為 Core UID 擁有 0755（§6.5「Core UID 寫、job 唯讀」）；對 §8.2「已存在者只檢查、不修改」與 m4-wp4a2-r5-rulings (b) 設**唯一例外**：啟動時若 skill-cache 恰為真目錄、root:root、0755，只對該目錄本身 chown 為 Core UID（不跟隨 symlink、不遞迴、不動內容），其餘任何不符照舊拒絕；此例外只為修正前建立的 volume，其他目錄不得比照。(b) `harvest.rs`（及其 doctor 傳遞所需的 `monitor/server.rs` 最小改動）：planner job completed／applied 但 payload 缺漏、非物件、Plan 解析失敗或 claim 不符時，寫 `JobUndetermined` doctor（detail 只含 job 與原因代碼 payload_missing／payload_not_object／plan_parse_failed／plan_claim_mismatch，不含 payload），claim 保持受阻、不自動重試、需主 agent 處理。(c) codex harness 出貨表加 `--add-dir {home}`；container 覆寫見 m4-wp14c-codex-sandbox-rulings。(d) WP14c 驅動的密鑰掃描為驗收工具，不是產品；其排除與例外須滿足：排除只限精確授予位置（job HOME 根下的憑證檔），值比對涵蓋所有其他檔案與整個容器生命週期內見過的刷新值，任何輸出（含路徑）都須同時通過 TOKEN 與值比對 | 編排者依 WP14c 實跑與 astra r1 補授權列 |
| m4-x3-probe-evidence-merge（2026-10-22） | `m4-x3-probe-evidence` 合併：依 §1.3 出關判定規則，F-X0a（`docker/tests/wp14b.sh`）的 EVIDENCE 新增 `x3_docker_api_probe`（每個 prod 案例結束前唯讀讀取 `refresh_freshness(docker_api_probe)` 與 `dispatch_gates`（reason=docker_api_reachable，含已關閉列）），F-X0a 判定要求至少一案例探測成功且全部案例該 gate 0 列。2026-10-22 prod 重跑 26/26 PASS（prod image `sha256:b23b9335…`）：F-INIT4 探測 last_ok_unix 有值、全部案例 docker_api_reachable gate 0 列 → X3 取證完成。實跑揭露並修正產品競態：`release.rs` 的 `reap_probe` 讀 `/proc/<pid>/status` 遇 ESRCH（程序在列舉與讀取之間結束）被當錯誤，使 `release install` 偶發拒絕；改為與 ENOENT 同視為已消失，其他錯誤仍 fail-closed | 編排者合併紀錄 |
| m4-wp14c-merge（2026-10-21） | `m4-wp14c-real-harness` 合併：`docker/tests/wp14c.sh` 以真實憑證（只經 `thala-ctl sync-creds`）在 prod image 實跑 F-X4a、F-X1b、F-Q5、F-X6a、F-CRED7、F-B7，r12／r13 皆 6/6 PASS、output_scan PASS（codex gpt-6-luna、claude claude-haiku-5-5、pi claude-haiku-5-5 皆 observed＝selected）；產品自 r13 起未變，r14～r18 只強化驗收驅動密鑰掃描，r18 驅動的完整實跑因 codex 週額度用盡待補。產品修正見 m4-wp14c-rulings、m4-wp14c-codex-sandbox-rulings；root-mode 48/48。審查：sol 對抗 r1、Claude Opus 確認、gemini-4-argon 確認 0 發現 | 編排者合併紀錄 |
| m4-wp14d-merge（2026-10-21） | `m4-wp14d-runbook` 合併：runbook J8／J9／J11 四輪實跑揭露之缺陷全部修正——rollback-image 前提檢查先於移除容器、舊 image 起不來時恢復原容器為 running 並以 Docker HEALTHCHECK 驗收（Drain 保持關閉）、還原後 current 指向未登記 release 時舊 image 改採內建 release、promote 同步拒絕 REFUSED／3、`exec status --runtime`（唯讀不跟隨 symlink）、installer 第 15 步 1800 秒單調截止含 submit（新增 `InstallTargetPort::submit_smoke_timeout`，預設實作轉呼叫 `submit_smoke`）、thala-ctl 所有子命令首行唯一結論並分流 stdout／stderr。補註與裁決：(a) m4-wp14d-r4-rulings (b) 的 rollback-image 提示可與首行結論同行或另起一行（J8-N9，資訊完整即可）；(b) rollback-image 的 doctor error 同 upgrade-image 一律 FAILED／4；(c) J8-N5／N6（rollback 後 `previous` 可能指向未登記 release、F2b 恢復後 promotion 記成 from=to）列為觀察，不擋出關，M5 評估；(d) J11 第 15～17 步需真實 harness 憑證，本輪停在 SmokeFailed 屬預期。審查：sol 對抗 r1～r7、gemini-4-argon 確認 0 發現 | 編排者合併紀錄 |
| m4-flaky-carryover-merge（2026-10-21） | `m4-flaky-carryover` 合併：registered_migration（基線必敗）根因為 skills 掃描誤含 state／release 產物；s17f_4／s17f_5／m3_wp7_r14／periodic restore／crashloop／release-switch／installer／OS lock／gh timeout／C9 oracle 等改為事件或條件等待；產品修正 thala-store connection 與 release 在 fork／dup 描述元存活時仍正確釋放維護鎖。上限一律由設定值推導或以「極大逾時＋watchdog」、注入時鐘判定，並以錯誤實作實測證明不弱化（m4-flaky-carryover-rulings）。審查：sol 對抗 r1／r2、Claude Opus 修正輪、gemini-4-argon 確認 0 發現 | 編排者合併紀錄 |
| m4-wp14c-r15-rulings（2026-10-21） | WP14c 確認審查（Claude Opus）裁決：(a) host 端只讀 `CREDENTIALS` 主路徑與 sync-creds 支援的同組 alternate（每個 harness 取第一個存在的一般檔、不跟隨 symlink），不得 walk 整個 `THALA_WP14C_CRED_SOURCE`；已存在但讀取失敗即 Failure（fail closed）。(b) probe 自身印到 stdout 的內容（observe／scan JSON），在容器內輸出前先以「來源＋累積檔＋當下 job HOME」值集合自我比對，命中則不輸出內容、只輸出固定的外洩標記並使 output_scan FAIL。(c) host 直接擷取的 docker logs、thala CLI 輸出只比對來源值與 TOKEN；容器內刷新出的無特徵 opaque token 若只出現在 daemon stderr 屬殘餘風險（產品不記錄憑證值為既有不變式），列入 M4 出關報告 | 編排者依 WP14c 確認審查 r4 裁決 |
| m4-wp14c-codex-sandbox-rulings（2026-10-21） | WP14c 真實實跑揭露：codex-cli 0.162.1 的 `--sandbox workspace-write` 以 bubblewrap 建立 user namespace；Thala 容器依 §3.6 以 `--cap-drop=ALL`、`no-new-privileges` 執行，非特權 user namespace 不可用，codex 每個 shell 指令都以「bwrap: No permissions to create a new namespace」失敗，planner 讀不到 skill、寫不出 payload。裁決：(a) **container 部署**的 codex 啟動參數改為 `--sandbox danger-full-access`（不使用 `--dangerously-bypass-approvals-and-sandbox`），依賴 Thala 的外層隔離（容器、每 job 租約 UID、唯讀 `/skills`、隔離 worktree、job HOME 0700）；不得為了讓 codex 內建 sandbox 可用而放寬容器的 capability、seccomp、apparmor 或 user namespace 設定。(b) **local 部署**維持 `--sandbox workspace-write` 並保留 `--add-dir {home}`（job HOME 下 payload.json 可寫）。(c) 兩種部署的差異以「部署別的 harness 表覆寫」實作（例如 image 內建 daemon.json 的 codex launch_argv，或 harness 表依 deployment 選擇），F-SNAP4 類 argv 測試分別驗兩種部署。(d) 此取捨列入 M4 出關報告的安全備註，由 owner 複核 | 編排者依 WP14c 真實實跑診斷裁決（待 owner 複核） |
| m4-flaky-carryover-rulings（2026-10-21） | M4 收尾子包 `m4-flaky-carryover`（不穩定測試根因處理）授權：(a) 範圍＝編排者 g5-carryover 所列不穩定測試（含 M1～M3 既有 fixture）；對 `m4-ci-flaky-policy` 的凍結，本包為明示例外，但只准修改測試的**等待與隔離機制**，不得弱化斷言語意。(b) 「不弱化」的判準：原測試驗證的上限、順序、次數、不阻塞等性質，修改後必須仍能抓到同一類錯誤實作（審查以反例檢驗：若錯誤實作在原測試會失敗、在新測試會通過，即屬弱化）。牆鐘門檻在負載下不穩時，改用注入時鐘、產品自身記錄的單調耗時或事件序，而不是放大牆鐘等待；若必須保留牆鐘上限，上限要由受測設定值推導（例如設定值×常數＋固定餘裕）並在註解說明。(c) 產品碼只在根因確屬產品競態或缺陷時修改，須附先紅後綠的回歸測試與根因說明；不得改變對外契約。(d) 測試隔離：全域鉤子、旗標、mutex 必須在所有分支（含逾時、panic）以 drop guard 還原，單一失敗不得擴散到其他測試。(e) 不得以 #[ignore]、刪除測試或重試掩蓋 | 編排者依 owner「依 pln 完成 M4」與 flaky r1 對抗審查（gpt-6.1-sol）補授權列 |
| m4-wp14d-r5-rulings（2026-10-21） | WP14d r5 確認審查裁決：(a) rollback-image 恢復原容器的驗收＝容器 running 且 Docker HEALTHCHECK（`docker inspect` 的 `State.Health.Status`）為 `healthy`；HEALTHCHECK 本就接受因 Drain gate 而 degraded 的 daemon。不得為了通過等待而提前開閘，也不得改動 host `health` 與 `thala health` 的既有期望；恢復後 Drain gate 保持關閉，結論仍為 `FAILED`（rollback 未完成），並提示 `doctor --strict` 與 `exec drain --reopen` 的人工步驟。(b) upgrade-image 的 doctor --strict 回報 error（含 `thala` 以退出碼 3 表示的 doctor error）屬「容器內命令失敗」：首行 `FAILED`、退出碼 4，不得映射成 `REFUSED`／3；`REFUSED`／3 只用於 thala-ctl 自身的前提與安全檢查。(c) installer 第 15 步的 1800 秒單調截止從**提交 smoke 之前**開始計時，提交本身（`submit_smoke` 的外部程序）也受剩餘時間限制，逾時即記 `SmokeFailed` | 編排者依 WP14d r5 確認審查（gpt-6.1-sol）裁決 |
| m4-wp14d-r4-rulings（2026-10-21） | WP14d r4 確認審查提出的規格矛盾裁決：(a) `thala-ctl` 所有子命令（含 upgrade-image、rollback-image）維持 §3.5「輸出**首行為結論**」，沒有例外；子命令的內層輸出（含內層 thala-ctl／thala 命令自己的 OK／REFUSED／FAILED 行）一律先緩存，印出唯一結論行後再以兩格縮排附在下方（比照 replace.sh 的縮排慣例），整份 stdout 只能有一行以結論字開頭且位於第一行。r4 回報與編排者 r3 finding（J8-N3）寫成「最後一行」者以本列為準更正。(b) upgrade doctor 失敗：首行 `FAILED` 結論，下一行起提示 `thala-ctl rollback-image <old-tag> --accept-loss` 或修正後重試（J8-N4），結論與提示寫 stdout，診斷可寫 stderr。(c) hot switch 自動回退（rolled_back）後，`release status` 的 `previous` 表示「被撤回的 release」（回退前嘗試切入、失敗而撤回者），`current` 為回退後生效的 release；§9.4 status 欄位依此解讀。(d) rollback-image 舊 image 啟動失敗時，須把原容器恢復為**執行中**並等到 healthy（不只改回名稱），失敗時結論 `FAILED` 並提示人工步驟 | 編排者依 WP14d r4 確認審查（gpt-6.1-sol）裁決，規格為準 |
| m4-wp14d-rulings（2026-10-21） | runbook J8／J9／J11 實跑（WP14 的「runbook 實跑」）揭露的缺陷由新子包 `m4-wp14d-runbook` 修正，授權範圍：(a) `scripts/container/thala-ctl` 與 `thala-ctl.d/` 的 rollback-image、replace、exec、build；(b) WP11 release（還原後 `/releases/current` 指向未登記 release 時，舊 image daemon 依 §9.6 改採本 image 內建 release，不得 crashloop；正常升級中途不得誤觸）、`release promote` 在可同步判定不相容時回 `REFUSED`（§3.5 退出碼 3）並提示 J8、`release status` 顯示相容判定；(c) WP12 installer 第 15 步 smoke 以單調時鐘牆鐘 1800 秒截止（含外部查詢阻塞），診斷文字更正；(d) 新增 `thala exec status --runtime`（§3.7 J2 第 6 步、J6 已引用；只讀、只輸出狀態目錄內且不跟隨 symlink 的資料）；(e) rollback-image：所有前提與參數檢查在移除現役容器之前完成；舊 image 起不來時須自動回到原 image 的容器（`--resume-fresh`），不得留下無容器狀態，收尾比照 upgrade-image（doctor --strict 後重開閘門）。其他已通過 fixture 的期望不變 | 編排者依 runbook 實跑結果與 astra r1（規格缺授權列）裁決 |
| m4-wp14b-r5-rulings（2026-10-20） | WP14b r5 實作者 spec_gaps：(1) prod 重跑的 C8／F-INIT5／F-REL1／F-CT／F-ISO14 workload 採『無 candidate 的 worktree-exec gate』形態（build_input＝no_candidate、不設 expected_build、acceptance 必須 applied、mismatch 空）；不改用預置 candidate（預置 builder 產出違反『只準備輸入、結果只觀察』），§12.2／§5.5 各列不要求以 candidate 為輸入。(2) F-C8C1 以 `THALA_WP14B_RETRY_STAGE=1` 令 AC-1 指向該 gate stage，並在確認同 job attempt 2（新 runtime instance、舊 job confirmed absent）之後、釋放 attempt 2 之前執行 `thala drain --reason operator`，以確定性斷言『無第 3 個 attempt』：可接受——§5.5 第一列的驗收點是確認舊 job 不存在後才有新 attempt，drain 只停新派工、不影響執行中 job 的完成與收取。(3) Core 對無驗收標準對應的 stage 不重推導、首 tick 可能 supersede 預備的 Ready job：屬 testkit 組態限制，記入 g5 carryover，M5 dogfood 用正式 claim 時再評估 | 編排者裁決 |
| m4-wp3-merge（2026-10-16） | WP3 `m4-store-api`：新表 write／facts 入口、每訂閱與 API 預留同交易、usage 冪等與 overrun、API 預留生命週期入口（含未 launch 釋放）、UID 租約（同 attempt 冪等、未 launch 釋放）、憑證授予、release 請求與 promotion（Switched 前需 backup digest）、dispatch gate 最小實作與 daemon `gates.rs`（含 stale down gate 單交易對帳）、merge intent、ship ref、forge 請求、volume 身分、刷新鮮度（probe 原子寫入）、開檔入口過渡（`open_path` 限 test-support、F-REL16）、`SUPPORTED_PROTOCOL`＝2、drain／intake CLI（opened 回報、逾時退出碼 5）、Core 依設定覆寫 API 預留門檻、共用 schema range；另含：API 預留 Bind／Usage／Settle／Release 與 job 生命週期同交易的 store 入口（harvest 帶 usage、capability、touched paths 的完整公開入口；重放比對；usage 衍生欄位由 store 計算，m4-wp3-r8-rulings）、launch 中被取代的資源釋放、monitor client 與 server 協定 2、M4 子命令改為 `thala` 頂層子命令（flatten）、測試前置依 D-17／D-25 預先建 DB（含 root 與 Windows）、thala-init 測試的 Instant 溢位修正 | Codex 11 輪（luna）；Sonnet 審查 5 次、astra 5 輪（最終 []）；一次性 CI 5 次，最終 38817815759 三 job 首跑綠（基底含 WP4a-1 的 feature 1bcc9df）；回收腳本自 r4 起實跑 test-support daemon 測試與 Windows test-support clippy |
| m4-wp2-r2-rulings（2026-10-15） | WP2 Sonnet 審查 5 medium＋4 low（root 判定依賴 /proc/self 擁有者、O_NOFOLLOW 寫死 x86 值、F-REL35 第一組假綠、open_for_restore 缺正向測試、部分唯一索引無測試等） | 全部交第 3 輪；允許 thala-store 新增 unix 條件式 libc 依賴；既有 migration.rs 版本號、表數與 MIGRATIONS 切片的改寫屬 additive migration 必然結果，採納 |
| m4-wp1-r4-rulings（2026-10-15） | WP1 確認審查：共用 `valid_until_unix` 使 5h 到期提早清掉仍有效的 weekly（含 <10%，第 3 輪回歸）；舊事件過濾被移除 | **推翻 m4-wp1-r3-rulings (a)**：`SubscriptionAvailability` 新增 additive 欄位 `weekly_observed_unix`、`five_hour_observed_unix`（serde 預設；§13.6 第 19 列範圍），判定一律依各視窗自己的觀測與 reset，不讀共用 `valid_until_unix`（只在輸出時取 min）；各視窗只接受不舊於自身觀測的事件；無 usage 事件不移動到期基準。WP1 第 5 輪實作 |
| m4-wp4a1-r2-rulings（2026-10-15） | WP4a-1 astra r2：CA bootstrap 改從浮動 archive 安裝，破壞 O-12 系統套件鎖定 | runtime-base 改以 `COPY --from=<digest 鎖定的 builder 階段>` 取得 CA bundle（`/etc/ssl/certs/ca-certificates.crt`），再以 https 連 apt snapshot 安裝鎖版 ca-certificates；全程不使用浮動來源。其餘 astra r2 發現交第 3 輪 |
| m4-wp2-r3-rulings（2026-10-15） | WP2 第 3 輪確認審查 3 項 low | (1) 鎖檔 `O_NOFOLLOW` 為縱深防禦，後續 symlink_metadata＋same_file 檢查才是主防線，接受、程式註解說明；(2) `open_for_restore` 的「持舊鎖 fd 後鎖路徑被換成 symlink」分支測試交 WP3 補（WP3 改既有開檔入口）；(3) `/proc` 不可讀時所有鎖入口 fail-closed，接受（thala-store `unsafe_code=forbid` 不能用 `geteuid`）；Linux 部署需掛 `/proc`（容器預設具備） |
| m4-wp1-r5-rulings（2026-10-15） | WP1 第 5 輪 spec_gaps：§4.3 未宣告 `weekly_observed_unix`／`five_hour_observed_unix`；store 載入路徑仍以 M3 `effective_availability` 依共用 `valid_until_unix` 清除 quota；新增測試無獨立 fixture ID；一次性 CI r1 因 test-support 輔助碼的 `HarnessKind` match 缺 Pi 而失敗 | (a) §4.3 補宣告兩欄（serde 預設，additive）；(b) store 載入路徑改依各視窗分別判定交 WP3（WP3 brief 已加）；(c) 新增 quota 案例歸 F-Q2／F-Q7 系列，pi capability 案例歸 F-PI9；(d) 編排者補 test-support 輔助碼 7 處 match（名稱型回 "pi"，斷言型 `unreachable!`：M4 出貨表尚無 pi，WP6 交付 pi.json 後由 WP6 改為實際斷言）；Codex 規則加 test-support all-targets clippy |

### 14.7 需 owner 提供的資源清單（C 稿 §14.5 移植；開工前即可準備）
- **pi**（O-01）：執行形態、執行檔或套件來源與版本、profile（Azure 或 LiteLLM、endpoint、model 對照）、key 檔、API budget 的千 token 上限。
- **agy**（O-02）：官方檔案與 sha256（或同意用 host 已安裝檔，SP1 §1 已記本機檔 sha256），以及是否接受「登入狀態未知」為正確 discover。
- **GitHub**（O-06、O-21）：唯讀 fine-grained token；是否要在 M4 建立真實 PR 依賴者。
- **付費實跑**（O-26）：容器內真實 harness job 的次數上限。
- **憑證共用**（O-10）：容器與 host 共用同一帳號登入，或容器專用登入。
- **docker TCP**（O-16、O-30）：SP3 §2 實測本機目前不可達（dockerd 只綁 `127.0.0.1:2375`），維持此設定即可；日後若改綁 `0.0.0.0`，選擇關閉監聽、改回 127.0.0.1、加防火牆規則，或明示 ack；是否要求結構隔離見 O-30。
- **Windows 主機**（W-1，O-08）：一台能跑 codex、claude 真實 job 的 Windows 主機與其登入，供編排者在 M4 出關報告前取得五項證據。
- **SP4 的資料**：允許編排者讀取本機既有的 codex rollout 與 claude stream-json 紀錄（只擷取額度與 usage 欄位、去識別），必要時核可少量付費實跑（O-26）。
- **host 磁碟守衛**（O-29）：確認門檻 100 GiB 與 `THALA_HOST_DISK_PATHS`（Windows 系統磁碟的 9p 掛載點、Docker Root Dir）；是否在 host 排程定期執行 `thala-ctl disk-guard`。
- **SIGTERM 語意**（O-27）與 **pi API budget 升版語意**（O-28）的確認。

---

## 15. 與 M5 的銜接（M4 必須預留的能力）

| M5 條文（行號） | M4 預留 | 落點 |
|---|---|---|
| 同 repo 3+ claim 並行，worktree／HOME／input 互不干擾（L2188；§12A L1209–1233） | 逐 attempt UID 租約讓並行 job 在權限上互不可讀寫（D-1）；池大小、`worktree_capacity`、每訂閱 slot 皆可設定；GitTargetTip 以 (repo, branch) 去重（`crates/thala-daemon/src/core_loop.rs:2311`） | §8.1、§7.4 |
| merge queue 依序 ship；main 前進時自動重建；P4 conflict flow（L2190） | 本機 Merge＋`HeadMerged` 讓 queue 能連續推進；C7-B 的 CAS 失敗路徑已有 fixture；target 前進的注入點（測試輔助 writer） | §10.1、§10.2 |
| 每訂閱並行上限與額度預留；不重複扣、不超支（L2192、L2218） | slot＋cost 同交易；Settle 冪等且永不超支；overrun 扣可用額 | §7.4、§7.5 |
| C7-A／B／C 實跑（L2194） | fixture repo 版 C7-B、C7-C；C7-A 的 integration gate 失敗路徑沿用 M1／M2 規則 | §10.8 |
| JEV sizing／usage／model selection／cost shadow（L2196） | `job_usage`（harness、model、四種 token、成本；每個 launched attempt 一列，含只動 claim budget 的訂閱型 job）＋`job_selection_traces`；claim budget 維持 job 單位（O-23），token 量測不經 ledger | §7.5、§7.6 |
| GitHub conditional refresh 與 provider API budget 真實運作（L2200） | forge worker、budget、backoff、ETag 都可設定；真 token 只差 O-06 的 token 與 O-21 的 PR 流程 | §10.5、§10.6 |
| direct-subagent matched benchmark、normalized cost ≤ 1.5×（L2204、L2335） | 每 job 的 token 與（有價格表時的）金額可換算同一價格表 | §7.6 |
| 十類故障注入（L2206） | Core kill（F-C8A1）、daemon kill（F-C8B1）、full container restart（F-C8C1）、hot upgrade（F-REL1）、provider／config 損壞（F-C6S3）、selection mismatch（F-X1a 的 c5 套件）、candidate production-state access（F-CT1、F-CT2）、build-id mismatch（F-CT7）、target movement（F-MQ1）、C9 concurrent claim（F-C9-2）——每類都有可重複的注入入口與 host 腳本命令 | §5、§8、§9、§10、§11 |
| worktree lifecycle 完整 cleanup；孤兒 worktree／殘留 branch／殘留暫存 ref＝0（L2208、L2220） | ship ref 回收、`refs/thala/*` 盤點、retention；doctor 計數涵蓋 ship ref | §10.4、§11.2、§11.3 |
| §18.1 量測規則（L2321–2337） | 介入來源欄位（`decisions.origin`、`job_cancel_requests.origin`，m3 §14.2）不變；break-glass 紀錄格式屬 M5（L2858） | — |
| C1～C9 整合；restart 不丟 job、#1302＝0（L2212、L2216） | 容器出關矩陣（§12.3）保持可重複執行，M5 直接重跑；prod 重跑清單（F-X0a）讓 M5 的證據也取自出貨物 | §12.3 |
| Docker Thala 在 M5 是 isolated RC（L2399、L2417） | 獨立 volume 與 `VolumeSetKey`；C9 installer 只對 fixture 動作；新 DB 預設 `IntakeClosed`，M5 的 RC 由操作者 `thala intake open` 開放（D-18） | §5.6、§5.7、§11.1 |
| 不做多 repo merge queue、不做 remote host（L2229） | 單一 repo＋`repo_id` fail-closed | §10.4 |

---

## 16. 已知限制

1. **pi 全依賴 O-01**：資源未到位前 X4、X7 不能出關，「C5 全通」只能限定 codex／claude（§1.5）。
2. **GitHub refresh 在 M4 沒有 production 消費者**（Z30）：X8 與 C6 的 GitHub 半邊以 fixture 關聯 PR 證明機制；真實依賴者要等 PR 流程（O-05、O-21）。
3. **D-2 的前提與殘餘**：逐 attempt UID（D-1）已由 SP2 在本機驗證可收斂（理論上掃描與 kill 非原子，保留輪數上限與告警；D-state 程序會讓租約與收取保持）。D-2 的主幹已由 SP3 §1 實測；收取多一步匯入，harvest 變慢（300 MB 單檔約 6 秒）。結構保證的前提是：共用 store 對 job 唯讀；匯入不可略過，且排在收取的第一個共用 repo 查詢之前；匯入前做 lstat 驗證、租約 UID 已歸零；租約釋放前已清除該 attempt 的全部可寫路徑與 `/tmp`、`/dev/shm`、`/dev/mqueue`、SysV IPC 殘留（§2.3）。未實測：偽造 `.idx`、POSIX mq 殘留、使用者自訂 bridge（SP3 §5）。
4. **codex 的 weekly／5h 沒有已知免費來源**：可能長期 unknown；只在真實 quota 錯誤後換訂閱。claude 的非阻擋 `rate_limit_event` 是否帶 utilization 也未查證。
5. **額度預留刻意保守**：觀測與預留可能重複扣，導致提早換訂閱；不會超用。
6. **token 單位與價格**：ledger 以 token 計；金額只在有價格表時呈現；cache token 不入 ledger（T-23）。
7. **credential 不回寫**：輪換式 refresh token 可能讓容器或 host 一方失效；只能偵測並請 owner 重新登入（O-10）。
8. **威脅模型 B**：不防容器逃逸、host root、harness 執行檔被植入、job 外洩自己 attempt 的憑證、同 attempt 內的行為型規避（§2.3）。
9. **hot release 的 migration 路徑只有 fixture 驗證**：production 的 M4 daemon schema 範圍是 `5..=5`，改 schema 一律走 image 升級；image 升級的回退由 host 腳本完成，不在容器內自動。
10. **WSL 磁碟**：容器內 doctor 看不到 Windows C: 與 vhdx 的實際上限（sweep-env §9）；vhdx 不會自動縮小。C: 耗盡時 vhdx 長不大、寫入回 EIO 而不是 ENOSPC，容器內 `critical_bytes` 只涵蓋容器可見的 ext4；主機側的保護是 host 端 `thala-ctl disk-guard`（只在被呼叫或 owner 排程時執行，O-29）與儲存故障閂（停 launch、退避，不能阻止已在執行的 job 寫入失敗）（對抗審查 failure-9）。
11. **CI container job 的 runner 未查證**（O-22）；不可用時容器 fixture 改為編排者本機紀錄。
12. **未實測的 CLI 行為**：有憑證時唯讀 rootfs 與缺大型設定檔下的免費命令（SP3 (4)）、UID 分離下 codex sandbox 的 job 啟動（WP14 實機）尚未驗證；SP1 §4.5 只驗了無憑證的免費命令。
13. **Windows**：M4 的容器、UID 租約、thala-init、installer 都是 Linux 專用；Windows 只保證 CI 綠與既有 M3 行為不退化；Windows 真 harness 實跑以非阻擋項 W-1 承接（§1.7），未完成則列為 M6 前置條件。
14. **外部事實未查證**：GitHub 304 是否計入 rate limit、secondary rate limit 的建議等待、託管 runner 的 docker 與磁碟、各 CLI 停用自動更新的環境變數名稱。本規格的設計都不依賴這些事實成立（保守計數、唯讀 rootfs）。bundled SQLite 的版本已由 SP3 §4 查明（3.45.0，支援 `VACUUM INTO`，目標檔須不存在），WP11 仍以 F-REL30 實際呼叫一次。
15. **claim budget 仍是 job 單位**（O-23）：claim 層級的成本上限以 job 數計；真實 token 只在 `job_usage` 與 `CostView` 呈現，不入 claim ledger。
16. **pi 派工需要一點 M1 修補**（D-23）：§13.6 第 1 列未獲授權前，pi 不能安全進入 `allowed_agent_models`，X7 不出關。
17. **spike 環境侷限**：SP1、SP2 只在 WSL2（核心 6.6.87.2）、Docker 28.4.0、cgroup v2、debug build 下實測；其他主機的 `ptrace_scope`、`/proc` 預設、Docker 旗標行為可能不同（SP1 §6、SP2 §7）。
18. **M3 binary 不認得 `schema_compat`**：容器外以 M3 binary 開 M4 DB 仍會靜默略過較新版本；出關報告列為操作規則「不得以 M3 binary 開 M4 DB」。
19. **C9 第 12～15 步失敗時沒有回到 legacy 的路徑**：legacy 已刪、Thala 的 intake 仍關閉，installer 停止並回報；no archive 下這是計畫的既定取捨（L376、L2394；A 稿 §11.2）。M4 只對 fixture 動作，不影響真實 cortex。
20. **`docker_api_reachable_ack`**：owner 明示接受時，「容器內不得連 docker API」的防護不成立，X3 判未完成（D-12）。
21. **`thala-init` 自身不升級**：變更 tini 或 thala-init 一律視為 image 升級，必須 drain（L1756）。
22. **SIGTERM 不進 drain（對 L1756 字面的偏離，待 O-27）**：未經 `thala-ctl down`／`upgrade-image` 而直接 `docker stop`（含 host 重開機、Docker Desktop 重啟）會終止全部執行中 job；claim state 不丟，job 依 C8-C 在確認不存在後新 attempt（X2）。這是編排者暫定、已列出的計畫偏離（對抗審查 coverage-6）。
23. **docker API 探測範圍有限**：只探測預設路由閘道與 `host.docker.internal` 的 2375／2376，以及 `/var/run/docker.sock`、`/run/docker.sock`；dockerd 在其他埠或其他位址監聽不在防護範圍，屬 owner 的 host 設定責任；執行中發生的暴露最長 300 秒（一個探測週期）後才被偵測（對抗審查 failure-13 的不採納部分）。**偵測後也不切斷既有 job**（astra r1 #5）：`DockerApiReachable` gate 只停新 launch，已在執行的 job 仍可連到 docker API，直到 owner 先 drain 或 `down --crash`、再於 host 關閉監聽；這是偵測式防護，不是結構保證（§2.3；結構隔離見 O-30）。
24. **pi API budget 以總量計**（O-28）：升版設定的是 profile 總上限；owner 若以增量思考，實際可用量會比預期少（不會超支）。
25. **release-probe 只防禦 manifest 探測**：未核准 binary 在探測期間仍能讀全域可讀的位置（`/releases`、`/opt`、image 內檔案）並經網路外連；探測受 rlimit 與 10 秒逾時限制，但不做網路隔離（M4 不加 network namespace，L1842）。
26. **租約殘留掃描有上限**：釋放條件 (6) 的掃描上限 10 萬項或 5 秒，超過時租約保持並告警；惡意 job 可藉大量小檔延遲自己 UID 的釋放（只影響池容量，不影響隔離）。
27. **容器可連 host 上綁 `0.0.0.0` 的服務**（SP3 §2 實測 22、3003）：容器預設出站網路經 bridge 閘道可達這些服務，屬已知暴露面；Thala 不限制容器網路（M4 不加 network namespace，L1842），限制由 owner 的 host 防火牆處理。
28. **§13.6 第 29～33 列是 astra 處置後追加的既有檔變更**（第 29、30 列 astra r1 處置後、第 31、32 列 astra r2 後、第 33 列 astra r3 後，皆編排者已授權）：撤回任一列時，對應故障（FM-36、FM-39、FM-48、FM-47、FM-49）無解，F-ISO18、F-REL14／F-REL31、F-CTL7／F-DR5、F-REL29 (d)(e)、F-REL34／F-REL35 不能驗收。
29. **skill 目錄樹內以絕對路徑指向 entry 內的 symlink**：在 host 上合法（M3 掃描在 host 解析），同步進容器後解析位置改變而多半懸空或越界，依掃描結果判 Invalid（D-34）；需要的 skill 應改用相對連結。
30. **回退還原的窗口**（astra r2 #2、r3 #1）：還原期間 monitor 暫停服務；新開的 CLI 在取維護共享鎖時最多等 5 秒，逾時得到 `MaintenanceInProgress`（退出 4，重試即可）；其他連線（含已開檔、尚未存取者）持續持有維護共享鎖超過 30 秒時，還原放棄並於下一輪重做，回退因此延後（不會在連線仍開著時刪除 sidecar 或 rename）。
31. **維護鎖只約束 Thala 的開檔入口**（astra r3 #1）：操作者以 `sqlite3` 等外部工具，或以不含維護鎖的 M3 binary（第 18 項）開現役 `state.db` 時不受約束；其中已取得 SQLite 鎖者仍由 §9.5 第 (4) a 步的資料庫檔 EXCLUSIVE 鎖擋下，開檔後尚未存取的外部連線則可能落在舊 inode（SQLite howtocorrupt §2.5 的情境）。操作規則：容器執行中與還原期間不得以外部工具開 `state.db`，不得刪除或替換 `state.db.maint`；出關報告列入操作規則。
32. **手動還原丟棄現役 DB 的 promotion 歷程**（astra r3 #2）：`thala volume restore-backup` 以備份整檔取代現役 DB，現役 DB 中備份之後的 promotion 列（例如已 `healthy` 的 image 轉換）隨之消失，還原複本只留一列 `manual_restore` 紀錄（備份身分、`accept_loss` 與比較的三項數值）；需要完整歷程時，操作者應在還原前自行另存現役 DB（`thala-ctl` 不自動保存；D-27 的 `--accept-loss` 已要求明示接受遺失）。
