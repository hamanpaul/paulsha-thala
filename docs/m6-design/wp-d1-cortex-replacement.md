# M6 WP-D1：cortex 汰換與正式安裝設計（r8）

> 本文件是 M6 規格（`docs/m6-spec.md`）§6.5 要求的「設計先行」定稿，經對抗審查通過並已併入 owner 2026-12-05 的裁決（見文末）。審查紀錄在編排目錄。文中以 `~` 表示操作者家目錄，`<編排目錄>` 表示主 agent 的編排目錄，`../paulsha-cortex/` 表示與本 repo 同層的 cortex repo。

## 1. 適用範圍與證據界線

本設計以目前工作目錄的 `docs/m6-spec.md` r18 為準，尤其是 §0.2、§0.3 第 12 項、§1.1、§2.1、§6.1 與 §6.2。

r7 修訂（owner 2026-12-16）：交接主機為 gb10（Q25），9900X 留給 serialwrap，不在範圍。正式直接部署採非 root 同 UID，由 owner 帳號（UID 1000）執行並使用 user 層 systemd（Q30～Q32）；A-INT 在 gb10 為獨立 instance。§3～§7 的盤點修訂進度與證據界線見下方 r8 修訂。

r8 修訂（12-17）：§3～§7 改為 gb10 實況，依 12-16 唯讀盤點、主控補查與 12-17 查證；另一台主機的主機事實在各節以「另一台主機（r1～r6）」保留出處，契約文字不變。本次已完成 §3～§7。

r6 以 [r5](<編排目錄>/m6/design/WP-D1-r5.md) 為基稿，只處理[第 5 輪審查](<編排目錄>/m6/design/WP-D1-review5.md)的 D7～D10 與「可以刪的」。owner 2026-12-05 的四項裁決維持不變。

舊 Thala 環境的保存物與 volume，仍依規格 §11 第 7 項，在讀回驗證通過後移除，不另外要求 owner 確認。

r6 唯讀查證的 Thala HEAD 是：

```text
4182d15b37306f8eb8c8f49ff9a39e596f3a5c48
```

工作目錄為 `m6-spec`，分支為 `feature/m6-spec`。開始與結束時都只有既有的 `docs/m6-spec.md` 修改。本次沒有修改任何檔案、操作服務、執行測試或開 issue，也沒有讀取憑證檔或環境檔的內容。

以下 authority 數量、服務盤點、Git OID 與路徑清單，沿用 r4、r5 及其引用的 r1、r2、r3 查證快照，並非 r6 重新完成主機盤點。

r6 重新查證的範圍包括：

- 直接投遞 queue 與 authority 根覆寫的程式。
- 已載入 shell function 與直接 import 的維運腳本。
- `retire-delivered`、`close-delivered`、`recover-superseded` 的 admission 與實際產物。
- `final-e2e.sh`、`watch-reject.sh` 的讀取用途。
- 規格的 Hippo session 邊界與 Thala 的 repo admission。
- system unit 的執行身分，以及本機 Unix 權限手冊。

下列限制仍影響盤點的完成程度：

| 查證項目 | 已有證據或限制 | 本文的處理 |
|---|---|---|
| systemd 執行狀態 | r1 的 `systemctl [--user] status --no-pager --lines=0 …` 回 `Failed to connect to bus: Operation not permitted` | 只採用單元檔與 symlink 證據；交接時補查實際狀態。 |
| Docker 容器與 volume | r1 的 `docker ps -a …` 遭 Docker socket 拒絕 | 舊 Thala 容器名稱、掛載、restart policy 與 volume 名稱待查。 |
| system 層 authority | r1 讀取 `/var/lib/cortex/coordinator/jobs.json` 遭 `PermissionError` | 不推定內容為空；交接前須補查。 |
| 程序 | r1 在可見 `/proc` 沒有找到 cortex 入口 | 不能據此宣稱其他 PID namespace 沒有 writer。 |
| 環境設定 | 只列檔名與程式中的變數名稱 | 各 instance 實際的路徑覆寫值待查。 |
| 暫存來源 | r1 搜尋 `/tmp` 有 62 個存取錯誤，`~/.cache` 有 4 個 | 不把搜尋不到當成不存在。 |
| 非服務入口停用 | r6 確認呼叫路徑與權限語意，沒有執行阻斷或繞過實測 | §4.5 是待實作及驗證的停用契約，不宣稱主機已符合。 |

**本稿是設計與候選清單，尚不是可直接執行的刪除清單。** 各項刪除前置必須在入列前結清；不明 authority、未結案工作、未對帳操作或可復活 writer 仍阻擋交接。watcher 尚未完成新的監看功能，不作為阻擋其他項目清理的全域條件；其處理見 §4.4。

本文使用下列路徑縮寫：

- `T`：目前的 Thala worktree。
- `P`：`../../paulshaclaw`。
- `C`：`~/projects/paulshaclaw/.venv/lib/python3.12/site-packages/paulsha_cortex`。
- `J0`：`~/.agents/coordinator/jobs.json`。
- `Jc`：`~/.agents/coordinator-cortex/jobs.json`。
- `Ji/<instance>`：`~/.agents/instances/<instance>/coordinator/jobs.json`。
- `Jc/jobs/927`：該 JSON 的 `/jobs/927`，不是檔案行號。

另一台主機（r1～r6）：r1 已比對當時的 `C` 與 cortex checkout 的七個相關程式檔，結果位元組相同：`config/runtime.py`、`config/paths.py`、`trust_root/registry.py`、`coordinator/registry.py`、`coordinator/claim.py`、`coordinator/work_bridge.py`、`control/client.py`。gb10 的執行副本與備份原始碼版本不同，以下 gb10 行號以執行副本為準。[r1 查證紀錄](<編排目錄>/m6/design/WP-D1-r1.md:38)

## 2. 設計決定

1. 沿用 `installer_next` 與既有十七步引擎。
2. 新增正式 cortex adapter，不以 fixture adapter 操作真實主機。
3. 發布專用的 replacement installer 產物。
4. 一般 Thala release 不自動啟用破壞性 installer。
5. 交接只有一份 journal 與一把 replacement 鎖。
6. journal 同時記錄 cortex 汰換、舊 Thala 退役與新 Thala 安裝的進度。
7. 第 10 步開始後，清單固定，只能向前續做。
8. 已建立的正式 DB 永遠不因續跑而重建。
9. 先解除共用項目的 cortex 相依，再刪除舊來源。
10. 不修補 cortex、不建立 legacy fence。第 2、3 步改為停用全部入口並確認停用生效，步號不變。
11. 刪除前，以第二次 authority scan 四項為零，以及 writer 無法復活的確認作為防護。

既有程式提供兩個接點：

- `LegacyAdapterPort`：目前承載 fence、停止、掃描、刪除與不存在驗證；M6 將其中 fence 的操作及檢查改成入口停用，不新增另一套流程。
- `InstallTargetPort`：安裝、repo 初始化、DB 驗證、doctor、smoke 與開放送件。

本設計補齊既有 host 對 fixture 根目錄的相依，不另外建立交接狀態機。[既有接點](crates/thala-daemon/src/installer.rs:5)

## 3. authority 與建立、修改入口

### 3.1 路徑解析本身也是 authority

gb10 的執行副本 `C` 為 0.1.10，於 08-29 安裝；`~/projects/paulsha-cortex-backup-20261021` 原始碼與它經 `diff -rq` 比對不同版。`C/config/runtime.py:14` 定義根鍵，`:66` 讀取 `<instance>-manager.env`。兩個 cortex 程序的 PSC 值以雜湊比對確認，未輸出原值：

| 變數 | gb10 解析值 | 證據 |
|---|---|---|
| `PSC_INSTANCE` | `cortex` | 程序環境 |
| `PSC_AGENTS_ROOT` | `~/.agents` | 程序環境 |
| `PSC_CONTROL_ROOT` | `~/.agents/control/cortex` | 程序環境 |
| `PSC_COORDINATOR_ROOT` | `~/.agents/coordinator` | 未設定，預設 |
| `PSC_SPECS_ROOT` | `~/.agents/specs` | 未設定，預設；manager 的 `--specs-dir` 同路徑 |
| `PSC_MONITOR_STATE_ROOT` | `~/.agents/monitor` | 程序環境 |
| `PSC_PROJECT_CONFIG_ROOT` | `~/.agents/config/paulsha` | 程序環境 |
| `PSC_RUN_ROOT` | `~/.agents/run/cortex` | 程序環境 |
| `PSC_REPO_ROOT` | `~/projects/paulshaclaw` | 程序環境 |
| `PSC_WORKTREE_ROOT` | `~/projects/paulshaclaw-worktrees` | 未設定；`C/config/paths.py:506–512` sibling 規則 |

psc、cockpit、cost 環境沒有 PSC_*，依 `runtime.py:66` 讀取 `cortex-manager.env`；內容未讀，推定同一組根，遷移後不再使用 cortex。adapter 必須取得每個入口的實際解析結果，不能只掃預設路徑；覆寫 control 或 agents 根可改變 queue，故須依 §4.5 阻斷執行來源並停止已載入的投遞程序。

另一台主機（r1～r6）：原四層解析與七個檔案位元組比對見 r1 查證紀錄。

### 3.2 authority 清單

gb10 依 §3.1 解析 coordinator、control、monitor、specs、project config、run 與 repo 根。`J0` 的 jobs、slices、workflows 是工作 authority；`delivery-journal.json` 與 commit-spool 記錄交付效果，control requests 是尚未消費的命令。monitor snapshot、status 與 runtime handoff 是投影，不能單獨證明結案。工作來源須追溯 repo spec、OpenSpec、todo 與 provider；程序、排程及 Git 登記也須核對。

盤點範圍仍包含下列 authority 與輸入；位置依 §3.1 的 gb10 解析根判定，未列出實際查證結果者不得推定存在或不存在。

| authority 或輸入 | 位置與用途 |
|---|---|
| Job、Slice、workflow run | `<coordinator>/jobs.json`；gb10 的 `J0` 現況見 §3.3。 |
| claim 的工作來源綁定 | `<monitor>/work-items.snapshot.json` 的來源與 ownership。 |
| 工作來源原件 | 受管 repo 的 spec、OpenSpec、todo 與已保存的 provider 資料，依 snapshot 逐筆追溯。 |
| git 操作與交付進度 | `<coordinator>/delivery-journal.json`；gb10 的檔案與內容查證狀態見 §3.4。 |
| 尚未消費的控制命令 | `<control>/requests/*.json`；gb10 現況見 §3.4。 |
| 控制結果、程序鎖與投影 | `<control>/done`、`status.json`、`activity.json`、`manager.lock`；不能代替 jobs 與交付 authority。 |
| builder、reviewer、gate 的交付入口 | commit-spool、review-verdicts、job spec、prompt、gate ledger 與 exit 檔；gb10 commit-spool 的查證狀態見 §3.4。 |
| 額度與派工資格 | quota reservations、qualification index、receipts、admission decisions。 |
| 執行設定 | instance bootstrap、project config、model identities、systemd 設定與 drop-in；gb10 服務現況見 §4.1。 |
| 程序與復活來源 | systemd、timer、launcher、CLI、維運腳本及 job template；gb10 現況見第 4 節。 |
| Git 登記與 ref | 每個受管 repo 的 common git dir；建立者證據來自 jobs、workflow 與 reclaim 紀錄，不能由 ref 前綴判斷。 |

掃描器沿用 cortex 的 `trust_root/registry.py` 資產登記檢查漏項，並直接唯讀檢查，不能 import cortex 執行盤點，以免載入 `JobRegistry` 清理暫存檔而產生副作用。另一台主機（r1～r6）：原 authority 資產登記、建立修改者與程式行號見 r6；這些行號不作為 gb10 執行副本的行號。

### 3.3 已找到的 authority 根目錄

主控補查與 12-17 查證以 `json.load` 只輸出筆數與身分欄位：

| registry | gb10 現況 |
|---|---|
| `J0` | 唯一 registry；659,193 B、最後寫入 10-29、schema 2；頂層鍵 `jobs`、`slices`、`workflows`、`reclaim_resets`、`legacy_records`、`seq`。jobs 144（exited 109、failed 35，無 dispatched 或 running），slices 0、reclaim_resets 0、legacy_records 4；workflows 5（superseded 3、done 1、ongoing 1）。 |

五個 run 分屬兩個工作身分：一個有 1 個附 completion 的 done 與 2 個附 work-abandon 證據的 superseded；另一個是 cockpit-jobs-three-axis，包含 ongoing `workflow-50c108cca6becb446bd3`（current_phase `verify`）及 1 個附 work-abandon 證據的 superseded。job 已退出不代表工作已結案，superseded 也不等於 reject。

**gb10 不存在的根**：`~/.agents/coordinator-cortex`、`~/.agents/instances/*`、`/var/lib/cortex*`、`/opt/cortex` 不傳入掃描器。`crates/thala-daemon/src/installer/cortex_scan.rs:608` 的 `scan_cortex_root` 對不存在的 jobs.json 回無法讀取錯誤；`cortex_writers.rs:300` 的 `scan_legacy_roots` 逐一掃描呼叫端給的根。adapter 每次掃描另行確認這些根缺席，出現即阻擋。

另一台主機（r1～r6）：七份 registry 的盤點見 r2。

#### 3.3.1 按工作身分整理世代

審查 D4 成立。建立新 run 時，registry 會把相同 `repo`、`work_id` 的既有 ongoing run 自動改為 superseded。這個動作不要求拒絕證據。[程式依據](../paulsha-cortex/paulsha_cortex/coordinator/registry.py:5347)

掃描器採用以下判定：

1. 先在各 authority 根內，按 `repo`、`work_id` 整理 workflow 世代。
2. 保留各 run 的 `run_id`、`claim_key`、來源 revision 與 planning authority。
3. 串接 slice、job、completion、abandon、交付 journal 與工作來源。
4. 依來源與交付證據確認承接關係，不只取時間最新的一筆。
5. 不因跨 instance 的工作名稱相同，就合併兩份 authority。
6. 對來源改變、缺少承接證據或仍有未完成部分的工作，保留阻擋。

工作結案投影如下：

| 證據組合 | 投影 |
|---|---|
| 後繼 run 已完成，完成證據有效，且涵蓋前代被承接的工作 | 工作投影為 `done`；被完整涵蓋的歷史 superseded run 不另計未結案 claim。 |
| 有有效的明確拒絕或正式 abandon 證據，且沒有仍待完成的後繼工作 | 工作投影為 `reject`。 |
| 後繼 run 仍 ongoing、failed、needs_human，或有未完成 slice | 工作仍未結案。 |
| 只有 superseded 狀態，無法證明承接、完成或拒絕 | 列入未決工作，阻擋交接。 |
| 只有 done 字樣或 merge revision，缺少必要完成證據 | 列入未決工作，阻擋交接。 |
| 已有交付，但只有 `retire-delivered` 的 retirement evidence 或 `abandoned` outcome | 不據此投影為 `done` 或 `reject`；完成契約未滿足時仍阻擋交接。 |
| `topic` 或可證明未曾 claim 的待辦 | 不直接算成進行中的 claim。 |
| 無法區分未曾 claim 與遺失執行紀錄 | 阻擋交接。 |

完成證據的格式、雜湊與引用檢查沿用 cortex 既有契約。`read_completion_record` 會驗證正規化資料的 canonical JSON hash，並檢查 verification evidence；adapter 不另定一套完成格式。[程式依據](../paulsha-cortex/paulsha_cortex/coordinator/completion.py:480)

abandon 證據的 `authority_digest` 是工作授權摘要（work_authority_digest），等於該 run 的 `source_revision`，只要求為 64 字元小寫十六進位；內容雜湊在檔名：檔名必須是 `<run_id>-<整份 JSON 的 canonical_json_hash>.json`，改動任一欄位都會使檔名不符。掃描器不把 `authority_digest` 當成內容自我雜湊。

`retire-delivered` 寫出的 schema 是 `cortex-work-retire-delivered/v1` 或 `/v2`，registry 轉為 `superseded`，並發布 `abandoned` outcome。這些產物不能因命令名稱含有 delivered，就代替完成證據。[retirement 產物](../paulsha-cortex/paulsha_cortex/coordinator/work_actions.py:8035)、[狀態轉移](../paulsha-cortex/paulsha_cortex/coordinator/registry.py:6926)、[outcome](../paulsha-cortex/paulsha_cortex/coordinator/work_actions.py:8103)

這項投影不改寫 legacy authority。它也不免除 active attempt、pending effect 或 writer 的獨立檢查。

#### 3.3.2 已確認的歷史 run 例子

另一台主機（r1～r6）：r2 從 `Jc/workflows` 讀到 `ship-preflight-evidence` 的兩筆紀錄：

| run | 狀態與欄位 |
|---|---|
| `workflow-9b1d81c5f18e832332b3` | `superseded`；附有 `evidence/work-abandon/` 引用。 |
| `workflow-544686ae6b9c0a83a1a8` | `done`；附有 completion 引用與 `merge_revision=744b900b3bcb6cb350fa02c2bf56836a94bb349a`。 |

兩筆的 `repo`、`work_id`、`claim_key` 與 `source_revision` 相同。前者引用的 JSON 使用 `cortex-work-abandon/v1` schema。

這證明不能把兩筆 run 當成兩個待 owner 結案的 claim。本文尚未完成這項工作的整套 completion 與來源讀回，因此不宣稱它已通過正式 scan。

#### 3.3.3 未決工作的處置

依 owner 裁決，處置原則已定：**有交付的補結案，其餘拒絕。** 不再將「是否繼續執行」列為一般待選事項。

D1-2 產出一份按工作整理的未決清單。每列包含：

- authority 根、repo 與工作身分。
- 相關 run、slice 與來源 revision。
- 阻擋原因與缺少的證據。
- 按裁決應補結案或拒絕的處置。
- 已查證可用的正式入口與 admission 條件。
- 該入口實際產出的證據，以及能否通過 §3.3.1 的核對結果。

補結案或拒絕的寫入，必須在交接第 2 步停用入口前，透過 legacy 正式入口完成。

| 工作情況 | 可用入口與限制 |
|---|---|
| 已有可驗證交付，且既有完成證據足夠 | 讀回完成證據並依 §3.3.1 判定；不為改狀態另做 retirement。 |
| 已有交付，但缺少完成契約要求的證據 | 只有入口 admission 與產出證據都已確認符合 §3.3.1，才能用該正式入口補結案；目前未確認適用路徑的工作標示「無已確認入口」。 |
| 無交付，ongoing 且符合 pre-delivery abandon 條件 | 使用 `cortex work abandon`，帶 exact `--expected-run-id`、actor 與 reason，依有效證據投影為拒絕。 |
| 已 superseded，且只是補交新的 abandon 證據 | 不可使用 abandon 強行補寫；既有入口會拒絕不同 authority 的新 evidence。 |
| 沒有已確認可用的入口 | 維持阻擋，交主 agent 回報；不先執行 retirement，不由 installer 改 JSON，也不以裁決代替結案證據。 |

r6 確認以下兩個入口不能直接當成上述缺口的解法：

- `retire-delivered` 會把 run 改為 `superseded`，產出 retirement evidence 與 `abandoned` outcome，沒有建立 `CompletionRecord`。[registry](../paulsha-cortex/paulsha_cortex/coordinator/registry.py:6903)、[work action](../paulsha-cortex/paulsha_cortex/coordinator/work_actions.py:8093)
- `close-delivered` 明確拒絕已有 `WorkflowRun` 的工作，因此不能拿來補上述 ongoing run；其他工作若要採用，仍須逐筆核對 admission 與其產物的既有驗證契約。[admission](../paulsha-cortex/paulsha_cortex/coordinator/work_actions.py:8168)、[產物](../paulsha-cortex/paulsha_cortex/coordinator/work_actions.py:8265)

刪除 r5 把 `recover-superseded` 當作通用前置的建議。它會恢復 `ongoing`、重設 verify／review 為 pending，並增加 verify attempt；它不是單純恢復結案資格的入口。[程式依據](../paulsha-cortex/paulsha_cortex/coordinator/registry.py:6769)

abandon 的限制另見 `cli.py:69–72`、`work_actions.py:1848–1851` 與 `registry.py:6805–6830`。[abandon 限制](../paulsha-cortex/paulsha_cortex/coordinator/registry.py:6805)

沿用工作世代整理，不要求所有缺拒絕證據的歷史 superseded 逐筆再請 owner 決定。96 筆 ongoing、274 筆 superseded 與 41 筆 slice，不直接轉成同等數量的裁決要求。

##### gb10：cockpit-jobs-three-axis（Q27）

owner 12-16 Q27 原話：「cortex 那個沒結案的 workflow cockpit-jobs-three-axis：結案放棄」。`paulshaclaw#322` 與 PR #329 不動。唯讀查證：PR #329 於 2026-08-29 09:07 UTC merged，head 為 `feature/322-cockpit-jobs-three-axis`；issue #322 於 08-26 closed。此 run 有 1 筆 pr_refs、1 筆 issue_refs、0 筆 openspec_refs，completion_record_path 為 null，沒有通過的 ship 步與 active job。

- `cortex work abandon`：`C/coordinator/registry.py:2772–2806` 的 admission 拒絕非空 pr_refs（2805 只允許 pre-delivery），此 run 不能使用。
- `cortex work retire-delivered`：`C/coordinator/work_actions.py:3592,3698` 先以 provider 證明每個 PR terminal；`C/coordinator/registry.py:2835–2876` 要求 ongoing、無 active job、pr_refs 非空。這是唯一 admission 成立的正式入口，將 run 改為 superseded，寫出 `evidence/work-retire-delivered/<run_id>-<digest>.json`（schema `cortex-work-retire-delivered/v1`）並發布 abandoned outcome。
- 命令形式為 `.venv/bin/cortex work retire-delivered cockpit-jobs-three-axis --repo <擁有者>/paulshaclaw --expected-run-id workflow-50c108cca6becb446bd3 --actor <actor> --reason <reason>`（`C/coordinator/cli.py:200–212,222,616`），或 `.venv/bin/cortex recover work cockpit-jobs-three-axis retire-delivered`（`C/porcelain/recover.py:56–73,119,168`）。兩者均以 control request 交 manager daemon 執行，必須在交接第 2 步停用入口前、manager 仍執行時使用 .venv 0.1.10 console；pipx 是不同的 0.1.9。對舊系統寫入依規格 §1.5 由 owner 執行當批再簽核。以上只唯讀查程式，未執行 cortex 命令。
- §3.3.1 一般判定表不變：retirement evidence 單獨存在仍未決，現行掃描器 `RetireOnly` 會在第 7 步阻擋。`close-delivered`、`recover-superseded` 依 r6 已排除。

owner 12-17 Q35 裁決：交接第 2 步前經 manager 執行 retire-delivered，執行當批再簽核；掃描器只對該 `run_id` 與該份 retirement 證據雜湊依 Q27 投影為拒絕，未套用的綁定列出由呼叫端阻擋。實作屬 d1q27bind 卡，不改一般判定表。

`retire-delivered` 只改 registry，不更新 delivery-journal，journal 的 `ship.phase` 仍停在 `merged`；`merged` 代表不可逆的外部效果已完成，剩下的只是 cortex 自己的收尾記帳。因此 `scan_legacy_roots` 對 `delivery_not_done`、phase 恰為 `merged`、且 `run_id` 屬於同一根本次實際套用的 owner 裁決的效果，不計入 `pending_effects`，並逐筆記入 `LegacyScanRecord.settled_by_ruling`（`<run_id> phase=merged`），rehearse 報告的 scan 一併輸出供簽核。其他 phase、沒有裁決或裁決未套用的 run、其他種類的效果照舊計入；`scan_cortex_effects` 的輸出不變。

### 3.4 四個零的讀取契約

`LegacyScanRecord` 已有四個輸出欄位：

- `non_terminal_claims`
- `active_attempts`
- `pending_effects`
- `live_writers`

定義見[既有型別](crates/thala-domain/src/replacement_fence.rs:99)。

真實 adapter 必須：

1. 直接讀取已確認的全部 authority。
2. 檢查 registry schema 與必要欄位。
3. 依 §3.3 的工作投影計算未結案數。
4. 對照 pending control request、交付 journal、交易紀錄與 spool。
5. 檢查程序、job unit、socket 與其他 writer。
6. 對無法讀取、格式損壞或版本不支援回傳錯誤。
7. 不以檔案時間、空的 status 或服務表象補成零。

gb10 現況（metadata）：未結案工作 1 件（Q27 處置前）；active attempt 0；control/cortex/requests 0 個、planning-transactions 0、workflow-report-transactions 0。commit-spool 有 25 個目錄（08-29，其中 24 個為 `dr-x------`），delivery-journal.json 為 20,006 B（08-29）；內容未讀，由 D1-2 掃描器判定，不以時間推論 pending effects。live writer 包括 monitor、manager wrapper 與 manager daemon，manager.lock 被持有，兩個 user 單元 active。仍在寫入的投影是 control/cortex/status.json、monitor/work-items.snapshot.json、monitor/github-issue-sync.json 與 `~/projects/paulshaclaw/runtime/handoff/*.json`。

另一台主機（r1～r6）：`/var/lib/cortex` authority 尚未完成讀取。

## 4. 程式使用者、修改入口與復活途徑

### 4.1 服務與套件

| 入口或套件 | gb10 現況及處置 |
|---|---|
| user cortex manager／monitor 與 timer | `cortex-manager.service` disabled 但由 enabled timer 帶起而 active；timer `OnBootSec=2min`、`OnUnitActiveSec=300`；`cortex-monitor.service` enabled、active。wants 分別為 `timers.target.wants/cortex-manager.timer` 與 `default.target.wants/cortex-monitor.service`。依 §4.5 停用。 |
| 兩份 cortex 套件 | `~/projects/paulshaclaw/.venv` 的 0.1.10 為執行副本；pipx `~/.local/share/pipx/venvs/paulsha-cortex` 為 0.1.9，`~/.local/bin/cortex` 是其 console symlink，沒有服務使用。 |

單元 `Restart=on-failure`、`RestartSec=10`、`StartLimitBurst=5/300s`，WorkingDirectory 為 `~/projects/paulshaclaw`，EnvironmentFile 為 `-%h/.agents/core/runtime/cortex.env` 與 `cortex-manager.env`，ExecStart 直接執行 .venv 的 paulsha_cortex。linger=yes，user manager 開機即啟動。gb10 全部以 owner 帳號（uid 1000）的 user manager 執行，沒有 cortex-* 系統帳號。

hippo、conventions、demo、idk instance、system manager／monitor、job 範本與 egress proxy 在 gb10 不存在；沒有 drop-in、alias、範本實例、transient 與 system 單元。owner crontab、`/etc/crontab`、`/etc/cron.d` 沒有 cortex；其他使用者 spool 需 root，待查。shell rc、autostart、agent CLI hooks 沒有 cortex 或 psc 啟動行。另一台主機（r1～r6）：原 system principal 與服務盤點見 r1、r6。

### 4.2 paulshaclaw

gb10 checkout `46bf454a`，12-17 核對：psc launcher、cost、cockpit 自 12-14 起在 tmux 執行；bot、core daemon 未執行。安裝為 repo .venv 的 paulshaclaw 0.2.7 editable 與 cortex 0.1.10 非 editable，非 pipx；`~/.local/bin/psc` 指向 .venv/bin/psc，屬 paulshaclaw，保留。

| 使用者或入口 | gb10 證據與遷移 |
|---|---|
| cockpit | `cockpit/app.py:8,914–923` import control client 並 submit tick；WP-C6 改讀，WP-C8 停用寫入。 |
| bot | `bot/listener.py:17,229`；WP-C7 遷移，WP-C8 停用寫入。 |
| core daemon | `core/daemon.py:14,359,420` 建 job 與 submit tick；WP-C8 停用。 |
| launcher | `launcher/supervisor.py:230,232,322,431,438` 的 ensure、`PSC_MANAGER_DISABLED` 與 fallback；WP-C9 移除。 |
| CLI | `cli.py:22–49` 轉送 cortex；WP-C9 移除。 |
| start | `scripts/start.sh:245,261,270,284,303,325,559,615` 安裝、啟動與讀 manager env；WP-C9 移除。 |
| cutover | `scripts/cutover-to-planes.sh:47–48,55,115` 從 GitHub pipx 安裝、安裝服務與啟用；WP-C9 移除。 |
| release／import | `scripts/release-artifacts.sh:99`、`scripts/check_import_surface.py:10–31`；更新檢查。 |

WP-C6～C10 尚未部署；Q26 依規格遷移，交接日先停 psc 或設 `PSC_MANAGER_DISABLED=1` 再動 cortex，已載入舊程式的 cockpit 仍須停止（§4.5 R7）。另一台主機（r1～r6）：原 pipx 安裝與行號見 r1。

### 4.3 金鑰來源的使用者

gb10 的 `scripts/jev-complexity.py:42–43` 已只讀 `TYPESAFE_API_KEY`（D1-11，`1c99a489f` 為受管分支祖先）。判斷金鑰位於 `~/thala-host/creds/jev/key`（108 B、0600、12-11，以唯讀 bind 掛入容器），來源待查，列於 §11；不讀取或輸出金鑰內容。`m5-cred-src-build.sh`、八支 router、`thala-model-eval`、canary helper 與 §4.4.3 的 A、B、M 舊 system 維運腳本在 gb10 不存在。

另一台主機（r1～r6）：原金鑰來源腳本與八支 router 的盤點見 r2；憑證來源與同步契約仍依規格執行。

### 4.4 hippo watcher 與其他使用者

#### 4.4.1 `hippo-adoption-bro-watch` 保留並改接 Thala

gb10 不適用（主控已確認（12-17））：沒有該 unit，也沒有 `~/.agents/state/hippo-adoption-bro-watch-*`。另一台主機（r1～r6）：以下保留 owner 12-05 裁決與紀錄。

既有腳本位於：

```text
~/.agents/state/hippo-adoption-bro-watch-20260909/watch.py
```

它直接讀取 `Jc`，把 cortex pin 加入 Python import path，並 import `read_completion_record`。因此不能只搬移檔案而保留原讀取方式。[既有腳本](~/.agents/state/hippo-adoption-bro-watch-20260909/watch.py:13)

改接方式如下：

1. 腳本與測試搬到 `~/ops/hippo-adoption-bro-watch/`；獨立通知狀態、去重紀錄與 lock 也離開待清理的舊位置。
2. 保留 `hippo-adoption-bro-watch.service` 與 timer 的用途，更新執行路徑；停用舊實作，避免 timer 再讀 cortex。
3. 移除 `REGISTRY`、`PIN`、cortex import 與舊 issue 到 workflow 的查找。
4. 沿用 Thala monitor protocol 2，使用 `Status`、`NextStep`、`WorkflowProgress`、`Inspect`；連線與唯讀權限沿用 WP-C1e，不直接讀正式 DB。
5. 保留既有通知去重、通知成功後才記錄已送出，以及讀取失敗不宣稱完成的行為。通知沿用既有 bro 接點。
6. 改接完成後，只有核准的監看目標才啟用 timer；不在腳本內自行建立 claim、回答問題、重試工作或修復服務。

現有查詢與資料形狀見 [monitor 查詢](crates/thala-domain/src/projection.rs:357)、[claim 狀態](crates/thala-domain/src/projection.rs:412)、[查詢分派](crates/thala-daemon/src/monitor/server.rs:715)。

**送 owner 確認的監看對象提案：**

| 對象 | 提議監看的內容 |
|---|---|
| owner 指定的、正式 Thala 確實承接的 claim | 工作進度、待主 agent 回答的問題、受阻原因、結案，以及 monitor 可讀的 candidate／evidence。 |
| 同一批目標的讀取狀態 | monitor 不可用、runtime 身分改變、`degraded` 或 `view_stale`；發生時通知不可確認，不推定成功。 |

目標由正式部署身分與明確 claim ID 清單設定。啟用前必須透過該正式 Thala 的 monitor 確認 claim 存在；不能只把任意 ID 填進設定。

提案不限定 Hippo repo，不自動納入所有 claim，也不把舊 `hippo#146` 或 `cortex#857` 猜成新的 claim ID。實際通知驗收使用 owner 指定、該正式部署確實承接的 claim，不要求為 watcher 提前增加多 repo 能力。

Hippo 在多 repo 完成前由直接開 session 實作；多 repo 屬 M7。現有 CLI 也會拒絕與 daemon 設定 repo 不符的提交，因此不能把 M6 的 Hippo session 預設成可監看的 Thala claim。[規格 §0.2](docs/m6-spec.md:26)、[M7 邊界](docs/m6-spec.md:90)、[CLI admission](crates/thala-daemon/src/cli.rs:715)

`closed=true` 只表示已結案，不能單獨當成成功交付。成功、拒絕與取消須依 monitor 可取得的結案及 evidence 資料區分；資料不足時只通知「已結案，交付結果待確認」。工程交付也不等於 runtime 已部署或 Hippo 採用率已改善。

Hippo 直接 session 的成果仍由該 session 交付並附證據，不由 watcher 偽造 Thala claim 狀態。Hippo 的 offer／read／applied 與採用率成效另依既定裁決交 Hippo 處理；需要程式提供讀取方式時，到 `paulsha-hippo` 開 issue，不在 Thala 另造採用率 authority。本次只記錄此交付方向，不實際開 issue。

**清理不等待 watcher 全部改接完成。** 先搬出腳本及通知狀態、停止舊實作並記錄其不再執行 cortex 讀取；新的目標確認與通知驗收可繼續進行。尚未證明解除使用關係的個別項目不得入列，但不得因此把其他已符合條件項目的清理一併擋住。固定清單必須在第 10 步前確定，不能在清理途中追加 watcher 的舊相依項目。

#### 4.4.2 明確保留的其他使用者

gb10 的 hippo repo `tests/test_lifecycle_phases_vocabulary.py:41` 是禁止依賴 cortex 的檢查，保留；patchmud 沒有命中。另一台主機（r1～r6）：其他保留使用者見 r6。

#### 4.4.3 維運入口逐支對照

gb10 沒有表列的 54 支腳本；另一台主機（r1～r6）的表格保留作紀錄。

依 owner 裁決，以實際用途判斷對應入口。有對應就改名改接；沒有就移除。只找到名稱相近的命令，不等於有相同操作。

Thala 入口的查證依據：

- **CLI**：`status --claim … --json`、`status --runtime --json`、`inspect --claim … JOB@ATTEMPT`、`doctor`、`submit`、`decide`、`cancel`。[命令定義](crates/thala-daemon/src/cli.rs:85)
- **monitor**：`Status`、`NextStep`、`WorkflowProgress`、`Inspect`、`RuntimeStatus`、`Doctor`。[查詢定義](crates/thala-domain/src/projection.rs:357)
- **thala-ctl**：已有 `up`、`down`、`restart`、`health`、`doctor`、`upgrade-image`、`rollback-image` 等入口，目前以容器為前提；直接部署的對應由 WP-A0／WP-A4 提供，不能當成目前已可用。[命令分派](scripts/container/thala-ctl:41)
- 現有 `thala budget api create` 是追加 API budget，不是 cortex quota shadow demand 投影。[程式依據](crates/thala-daemon/src/cli_m4/budget.rs:32)

表中的新名稱是改接後的名稱提案。重複的唯讀監看合併為 `thala-claim-watch.py`；已有正式操作入口時直接沿用，不新增同義的包裝腳本。

路徑縮寫：

```text
A = ~/.agents/log/quota-enforce-canary-20260930/
B = ~/.agents/scratch/porcelain-program/
M = ~/.claude/jobs/9fd00ba1/tmp/
```

r5 表內有 A 的六支、B 的兩支與 M 的 44 支腳本。r6 補入 M 的 `final-e2e.sh` 與 `watch-reject.sh`，合計 54 支；這仍是候選盤點，各檔須完成使用者與身分查證。

| 舊入口 | 對應的 Thala 入口（或「無」） | 處置與新名稱 | 依據 |
|---|---|---|---|
| `A/cx.sh` | CLI `status`、`status --runtime`、`inspect` | 改名改接為 `thala-canary-snapshot.sh`；只收集現有 Thala 查詢結果，移除 cortex env、ledger、pin 與 service 讀取。 | `cx.sh:7–24`；現有 CLI 提供工作及 runtime 查詢，但不提供原 cortex ledger。 |
| `A/drafts/qproj.py` | 無相同 quota shadow demand 投影入口 | 移除。 | `qproj.py:4–15` import cortex quota 模組並自行重算投影；API budget 命令不等價。 |
| `A/reuse-complete-on-review-exit.sh` | 無人工 `run complete` 收取入口 | 移除。 | `:5–24` 綁定舊 PID、job、run 與 `cx run complete`。 |
| `A/reuse-complete-2.sh` | 無人工 `run complete` 收取入口 | 移除。 | `:5–24` 是前支腳本的另一個固定 job 情境。 |
| `A/reuse-restart-on-verify-exit.sh` | 無 cortex verification exit→harvest／reuse receipt 的對應操作 | 移除。 | `:6–38` 專為舊收取視窗注入重啟；`thala-ctl restart` 不是該測試契約。 |
| `A/rollback-on-verify-exit.sh` | 無 cortex quota drop-in 回退入口 | 移除。 | `:17–24` 移動舊 systemd quota drop-in；`rollback-image` 是另一種回退。 |
| `B/batch-endgame.sh` | 無自動 review-attest、解決 PR threads、resume 的等價入口 | 移除。 | `:28–34` 自動寫入審查及恢復；Thala consumer 不取得這些權限。 |
| `B/batch-supervisor.sh` | 無 `work resume`／`retry-build` 等價 CLI | 移除。 | `:34–50` 自動恢復與重試；Thala 既有狀態推進不由外部 supervisor 代做。 |
| `M/abandon-on-window.sh` | 無「等 provider freshness 後 abandon 以重新 claim」入口 | 移除；未決工作按 §3.3.3 一次處置。 | `:2–3,16–25` 是 cortex planning 恢復手段，不等同單純取消 claim。 |
| `M/e2e514.sh` | 無舊 topic→todo／planning define 驗證入口 | 移除。 | `:2–5,22` 綁定 cortex 工作來源與歷史測試。 |
| `M/final-e2e.sh` | CLI `status --claim`；monitor `NextStep`、`WorkflowProgress` | 移除舊腳本；工作進度併入 `thala-claim-watch.py`，刪除 cortex planning recovery／artifact 診斷。 | [`:2–32`](~/.claude/jobs/9fd00ba1/tmp/final-e2e.sh:2) 讀 jobs 與 planning evidence；不保留舊 work ID 或跳過 define 的判定。 |
| `M/final-start.sh` | 無舊工作來源 `work start` 入口 | 移除。 | `:2–13` 等待 cortex snapshot 後啟動固定工作。 |
| `M/final-validate.sh` | 無 `reset-reclaim-budget` 及舊 planning 驗證入口 | 移除。 | `:2–4,16–28` 驗證 cortex 歷史缺陷。 |
| `M/p2b-permissions-venv.sh` | 無 cortex trust-root／venv 權限配置入口 | 移除。 | `:6–77` 等建立及改權限於 `/opt/cortex`、`/var/lib/cortex`；不套用到 Thala。 |
| `M/p2b-permissions.sh` | 無 cortex trust-root 權限配置入口 | 移除。 | 同檔的 cortex 資產、principal、ACL 配置。 |
| `M/p2b-scaffold-venv.sh` | 無 cortex 目錄骨架入口 | 移除。 | 全檔建立 cortex 專屬部署骨架。 |
| `M/p2b-scaffold.sh` | 無 cortex 目錄骨架入口 | 移除。 | 全檔建立 cortex 專屬部署骨架。 |
| `M/p6.sh` | 無 cortex Phase 2b 權限修復入口 | 移除。 | 全檔處理 cortex 部署樹、env 與 principal。 |
| `M/perm-latest.sh` | 無 cortex 權限修復入口 | 移除。 | 全檔處理 cortex 路徑、ACL 與部署權限。 |
| `M/perm-new.sh` | 無 cortex 權限修復入口 | 移除。 | 全檔處理 cortex 路徑、ACL 與部署權限。 |
| `M/perm4.sh` | 無 cortex 權限修復入口 | 移除。 | 全檔處理 cortex 路徑、ACL 與部署權限。 |
| `M/perm5.sh` | 無 cortex 權限修復入口 | 移除。 | 全檔處理 cortex 路徑、ACL 與部署權限。 |
| `M/r9-attacks.sh` | 無直接執行舊主機攻擊腳本的操作入口 | 移除。 | `:19–80` 攻擊 cortex env、jobs、spool、verifier 與 job unit；不改路徑後套用正式 Thala。 |
| `M/recover-on-window.sh` | 無 `recover-planning` 入口 | 移除。 | `:2–4,16–26` 等待 cortex authority 視窗後恢復 planning。 |
| `M/redeploy.sh` | `thala-ctl upgrade-image`；直接部署沿用 WP-A0／WP-A4 的升級入口 | 改名改接到正式 Thala 升級入口；新操作名稱為 `thala-ctl upgrade-image`，移除重複腳本。 | `:2–5,19–87` 是舊 venv 替換；目前 Thala 已有正式升級命令，直接部署不得照搬 Docker。 |
| `M/rerun-diag.sh` | 無 abandon→auto-claim 的 planning 診斷入口 | 移除。 | `:2–4,20–34` 綁定舊 planning artifacts 與恢復流程。 |
| `M/rerun2.sh` | 無 abandon→重新 planning 的入口 | 移除。 | `:2–4,14–41` 依賴舊 snapshot、registry 與 artifacts。 |
| `M/s6.sh` | 無 cortex four-way 骨架入口 | 移除。 | `:1–11` 建立 cortex 路徑與帳號擁有權。 |
| `M/scaf4.sh` | 無 cortex four-way 骨架入口 | 移除。 | `:1–11` 建立 cortex 路徑與帳號擁有權。 |
| `M/scaf5.sh` | 無 cortex four-way 骨架入口 | 移除。 | `:1–11` 建立 cortex 路徑與帳號擁有權。 |
| `M/snap.py` | 無 cortex work-items snapshot 的對應讀取 | 移除。 | `:2` 直接讀 `/var/lib/cortex/monitor/work-items.snapshot.json`；不能改讀 Thala DB。 |
| `M/soak_watch.py` | `RuntimeStatus`、`Doctor`、`thala-ctl health` | 改名改接為 `thala-soak-watch.py`，與下一支合併；移除舊 provider、circuit、coverage-shadow 專屬檢查。 | `:5–59`；`hippo-manager`／`hippo-monitor` 在此也是 cortex instance，不能當成 Hippo 本體服務。 |
| `M/soak_watch2.py` | `RuntimeStatus`、`Doctor`、`thala-ctl health` | 合併到 `thala-soak-watch.py`，移除 env 展開、sudo cortex status 與舊 shadow 檢查。 | `:15–16,34–145`；只保留現有 Thala 入口確實能回答的健康項目。 |
| `M/tick-build.sh` | 無外部 tick→強制 build 派工入口 | 移除。 | `:4–15` 直接送 cortex control request；Thala 由 Core 推導派工。 |
| `M/v2.sh` | 無舊 `work start`／planning artifacts 驗證入口 | 移除。 | `:2–12` 依賴固定 cortex 工作及 registry。 |
| `M/v3.sh` | 無舊 `work start`／planning artifacts 驗證入口 | 移除。 | `:2–12` 依賴固定 cortex 工作及 registry。 |
| `M/validate517.sh` | 無 cortex #517 恢復驗證入口 | 移除。 | `:2–4,13–20` 以 abandon、start 驗證舊缺陷。 |
| `M/w10.sh` | CLI `status --claim`；monitor `NextStep`、`WorkflowProgress` | 改名改接，合併為 `thala-claim-watch.py`。 | 全檔為舊 env＋cortex status 輪詢；改用明確 Thala claim ID。 |
| `M/w3.sh` | 同上 | 改名改接，合併為 `thala-claim-watch.py`。 | `:4–5` 展開 system cortex env 後查 status。 |
| `M/w4.sh` | 同上 | 改名改接，合併為 `thala-claim-watch.py`。 | 全檔為同類 cortex status 輪詢。 |
| `M/w5.sh` | 同上 | 改名改接，合併為 `thala-claim-watch.py`。 | 全檔為同類 cortex status 輪詢。 |
| `M/w6.sh` | 同上 | 改名改接，合併為 `thala-claim-watch.py`。 | 全檔為同類 cortex status 輪詢。 |
| `M/w7.sh` | 同上 | 改名改接，合併為 `thala-claim-watch.py`。 | 全檔為同類 cortex status 輪詢。 |
| `M/w8.sh` | 同上 | 改名改接，合併為 `thala-claim-watch.py`。 | 全檔為同類 cortex status 輪詢。 |
| `M/w9.sh` | 同上 | 改名改接，合併為 `thala-claim-watch.py`。 | 全檔為同類 cortex status 輪詢。 |
| `M/watch-reject.sh` | 工作受阻資訊沿用 monitor `NextStep`、`WorkflowProgress`；無 cortex planning artifact 診斷入口 | 移除舊腳本；一般受阻監看沿用 `thala-claim-watch.py`，刪除 planning recovery／artifact 輪詢。 | [`:4–21`](~/.claude/jobs/9fd00ba1/tmp/watch-reject.sh:4) 只讀舊 planning 診斷；不新增 Thala artifact authority。 |
| `M/watch-runs.sh` | CLI `status --claim`；monitor `WorkflowProgress` | 改名改接，合併為 `thala-claim-watch.py`。 | `:2–3` 原本只讀 jobs 觀察工作進度；不保留舊 work ID 查找。 |
| `M/watch_e2e.sh` | 無舊控制 request 的 `request show` 對應入口；工作進度已有 monitor | 移除舊腳本，工作進度沿用 `thala-claim-watch.py`。 | `:6–8` 同時輪詢舊 request 與 status；不重建 request authority。 |
| `M/watch_e2e2.sh` | 同上 | 移除舊腳本，工作進度沿用 `thala-claim-watch.py`。 | `:5–7` 為同類 request＋status 輪詢。 |
| `M/watch_ledger.sh` | 無 cortex `not_claimable` ledger 的對應入口 | 移除。 | `:2,5–19` 專為 cortex #675 的殭屍 run 掃描。 |
| `M/watch_run.py` | CLI `status --claim`；monitor `WorkflowProgress` | 改名改接，合併為 `thala-claim-watch.py`。 | `:4` 等直接讀舊 jobs，改讀 monitor。 |
| `M/watch_selfhost.py` | 無舊 provider snapshot 的對應讀取；工作進度已有 monitor | 移除舊腳本，工作進度沿用 `thala-claim-watch.py`。 | `:4–5,27` 綁定 system cortex snapshot、env 與 status。 |
| `M/wci.sh` | 無固定 cortex PR #713 的 Thala 操作入口 | 移除。 | `:2–8` 是舊 repo 的一次性 GitHub CI 輪詢，不是 Thala runtime 功能。 |
| `M/wci2.sh` | 同上 | 移除。 | `:2–8` 與前支相同用途。 |
| watcher 所需的 Hippo session 成果與採用率成效讀取 | 無對應 Thala claim 的前提；Thala monitor 只提供其實際承接的工作與 runtime 事實 | session 成果由該 session 交付；需要 Hippo 提供成效讀取時，到 `paulsha-hippo` 開 issue。 | §4.4.1 與規格 §0.2；不因此保留任何 cortex 腳本或資料。 |

改接後的腳本放在 `~/ops/thala-m6/`，不再放在 cortex 的 log、scratch、runtime pin 或舊 job 暫存目錄。`thala-claim-watch.py` 與 `thala-soak-watch.py` 只讀取現有入口；缺少的舊欄位直接刪除，不補一套投影或恢復機制。

表中「移除」均表示完成歸屬、使用者與固定清單核對後，才在核准步驟移除。到 Hippo 開 issue 的事項屬後續實作工作，本次唯讀修訂沒有實際送出。

### 4.5 停用必須涵蓋的入口

D7 成立。`submit_request` 不要求 manager 存活，直接寫入 queue；`cx` 是可留在既存 shell 裡的 function；`tick-build.sh` 直接用 venv Python import 投遞函式。因此，只停止 systemd、移除 console link 或改名腳本都不足以完成停用。[queue 投遞](../paulsha-cortex/paulsha_cortex/control/client.py:37)、[shell function](~/.agents/log/quota-enforce-canary-20260930/cx.sh:7)、[直接 import](~/.claude/jobs/9fd00ba1/tmp/tick-build.sh:5)

停用沿用主機既有的服務管理、程序停止與 Unix 權限操作。對 cortex 專屬的 Python package 根、原始碼副本與腳本，暫時設為 `mode 000`，並核對有效 ACL，使舊執行身分無法讀取程式或搜尋 package 目錄；不能只移除檔案的 execute bit。

此操作只作用於固定清單內的 cortex 專屬項目。不更動共用 Python、整個 paulshaclaw venv 或共用父目錄；停用前的 mode、ACL 與物件身分記入原 journal，供 abort 恢復及續跑核對。

Linux 目錄搜尋權限不足會回 `EACCES`；檔案 execute bit 不等於 Python 讀取原始碼所需的 read 權限。root 或具 `CAP_DAC_OVERRIDE`、`CAP_DAC_READ_SEARCH` 的程序可以略過相關檢查，因此這些身分另以停止既有程序與停用具名啟動來源驗證，不能拿一般 UID 的權限測試代替。[本機 path_resolution 手冊](/usr/share/man/man7/path_resolution.7.gz)解壓文字第 56～60、206～208、241～257 行；[capabilities 手冊](/usr/share/man/man7/capabilities.7.gz)解壓文字第 117～125 行。

| 類別 | 實際阻斷方式 | 適用身分 | 驗證方法 |
|---|---|---|---|
| CLI、control queue、直接 Python 執行 | 撤銷具名 console、模組及原始碼副本的讀取／搜尋權限，涵蓋 pipx、paulshaclaw 內副本、`/opt/cortex`、runtime pin、checkout、demo runtime 與已確認的備份入口；停止所有既存投遞程序。 | 人工 shell、user unit、paulshaclaw 及 system principal 的實際 UID／群組；具 DAC 略過能力者依本節的可信任維運邊界處理。 | 分別以 console、`python -m paulsha_cortex.cli`、直接 import `submit_request` 驗證不能投遞；既存 requests 仍納入 scan。 |
| 已載入的 shell function | 可控制的 shell 清除舊 function；其他既存 shell 即使仍保留 function，也必須因它所指向的全部 cortex 程式副本不可讀而無法執行。 | 所有已確認載入 canary／batch helper 的互動及背景 shell 身分。 | 在停用前先載入 `cx` 類 function，停用後從同一 shell 呼叫；確認失敗且沒有新增 request，不能只測重新開啟的 shell。 |
| 已存活的投遞程序 | 先停用其 supervisor／scheduler，再依 PID、啟動時間、UID 與程序樹停止程序及子程序；已 import 模組或持有檔案描述符的程序，不能靠改權限處理。 | 所有既存 Python、shell、launcher 與獨立投遞程序，包括 privileged 程序。 | 驗證原程序身分與子程序均已消失；保留一個預先 import 的投遞程序作負向情境，漏停時必須阻擋後續掃描及刪除。 |
| manager | 停止全部 instance，停用服務與復活來源，並阻斷其 cortex 程式副本。 | user manager 的實際身分及 system `cortex-manager`。 | 核對 unit、程序樹、endpoint 與執行來源；直接啟動及等待 restart 週期都不能復活。 |
| monitor | 停止全部相關程序與觸發者，並阻斷其 cortex 程式副本。 | user monitor 的實際身分及 system `cortex-manager`。 | 確認來源確認、ownership、snapshot 與事件寫入程序已停止，且已知啟動入口失效。 |
| job 與 helper | 停用範本實例及觸發者，停止 job、子程序與 helper，阻斷具名 shim／腳本／模組來源。 | `cortex-builder`、`cortex-reviewer-planner`、`cortex-gate` 與實際 user job 身分。 | 核對既存及 transient job、程序樹和 spool；仍有可寫入的程序或可啟動來源就停止。 |
| installer／service 管理 | 停止已存活的安裝或還原程序，停用具名自動入口，撤銷舊安裝、權限修復及還原腳本的讀取／執行權限。 | user 維運身分、root 及具管理權限的 scheduler。 | 逐一核對安裝／還原來源與排程；root 維運在交接期間只透過本 installer 操作，不宣稱 Unix 權限可阻止 root 主動重裝。 |
| paulshaclaw | 部署 WP-C8／WP-C9 的停用結果，停止仍載入舊程式的程序，再以更新後程式啟動保留的 consumer。 | 實際 bot、cockpit、daemon、launcher 與 `psc` 身分。 | 驗證無 cortex import／轉送、零舊 request、零舊服務啟動；同時核對實際安裝物。 |
| 人工維運腳本 | 按 §4.4 改接或退役，停用舊腳本的讀取／執行來源，並停止已載入的舊程序。 | 各 canary、batch、redeploy、權限修復與還原入口的實際執行身分。 | 逐支對照清冊；直接以 `bash`／Python 指定舊檔、已載入 function 與背景程序均須受前述處置涵蓋。 |
| 登入與開機 | 停用具名 wants、timer、alias、transient unit 及其他 scheduler，必要時使用既有 systemd mask 阻止交接期間啟動。 | user／system service manager 與各 scheduler 的執行身分。 | 核對連結、有效單元狀態與排程，完成程序觀察窗；交接後依 X9 驗證重新登入與重開機。 |

#### gb10 停用清冊

| 入口 | 實際程式副本或啟動來源 | 阻斷方式 | 適用身分 | 驗證方法 |
|---|---|---|---|---|
| R1 monitor | cortex-monitor.service，enabled、Restart=on-failure、linger | `systemctl --user disable --now`，移除 wants 並依 §7.2 記錄；執行副本 package 設 mode 000。linger 保持 yes；單元停用、wants 移除、程式不可讀三層阻斷。 | owner user manager | UnitFileState disabled、ActiveState inactive、wants 不存在、.venv python import 失敗、觀察窗無重啟；交接後依 X9 重開機驗證。 |
| R2 manager | cortex-manager.timer 觸發 cortex-manager.service | 先 disable --now timer 並移除 wants，再停 service；只停 service 會在 300 秒內復活。 | owner user manager | timer 與 service inactive、timer disabled；觀察 max(2×300, 30)=600 秒無觸發。 |
| R3 launcher fallback | `supervisor.py:230–283,431,438` | 前置 WP-C9 已部署且不含 ensure_cortex 與 paulsha_cortex，主 agent 停止舊 psc、cost、cockpit；package mode 000 令 fallback 失敗。只設 PSC_MANAGER_DISABLED=1 擋不住已載入的 cockpit。 | owner | 內容檢查、舊程序不存在、import 失敗。 |
| R4 start | `scripts/start.sh:261,270,284,303,559,615` | WP-C9 移除 cortex 安裝及 fallback；package mode 000。 | owner | 內容檢查及 import 失敗。 |
| R5 cutover | `scripts/cutover-to-planes.sh:47–48,55,115` | WP-C9 移除；GitHub pipx 重裝不受本機 mode 000 影響，交接期間只由主 agent 經 installer 操作。 | owner 可信任維運身分 | 內容檢查。 |
| R6 console | `~/.local/bin/cortex` 指向 pipx 0.1.9；`.venv/bin/cortex` 0.1.10；`cli.py:22–49` 轉送 | 兩個 console 檔與兩份 site-packages/paulsha_cortex 設 mode 000，symlink 留至第 10 步；WP-C9 移除轉送。 | owner | 兩 console 非 0 且無新 request；兩 venv 的 `python -m paulsha_cortex.cli` 與直接 import `paulsha_cortex.control.client` 失敗。 |
| R7 建立與修改 | cockpit `app.py:914–923`、core `daemon.py:359,420`、bot `listener.py:17,229` | WP-C8 停用；已載入 control client 的舊 cockpit 可直接寫 requests，改權限擋不住，必須停止程序，前置同 R3。 | owner | 內容檢查、舊程序不存在、第二次 scan 的 control request 為零。 |

第 2、3 步 gb10 順序：前置檢查（內容與舊程序）→ timer → manager service → monitor → 四個程式副本 mode 000 → 依 PID 與啟動時間停止命令列含 paulsha_cortex 的殘留程序 → 逐入口驗證。system 層、job 範本、egress proxy 不適用；第 2 步不移除單元檔、不 mask，刪除單元檔屬第 10 步。

源碼備份 `~/projects/paulsha-cortex-backup-20261021` 有 17 個未提交修改與 1 個 stash，不在自動入口；owner 12-17 Q36 裁決保留，列為 owner 接受的保留項，不改權限、不入列、不停用。R6 只處理兩個 console 與兩份 site-packages。另一台主機（r1～r6）：上方通則與原候選入口保留作紀錄。

每個具名入口都必須在清冊記錄上表三個欄位，另綁定實際程式副本、程序身分與啟動來源。類別層級的「已停用」不能代替逐入口證據。

第 2、3 步按以下順序完成：

1. 核對固定清冊、實際執行身分與全部已知程式副本。
2. 依 §7.2 記錄原狀與具名意圖，停用自動啟動來源及程式讀取／搜尋路徑。
3. 停止已載入舊程式的程序及子程序；無法確認程序範圍時停止交接。
4. 沿用 `c9_cortex_entrypoints_disabled`，驗證直接 Python、已載入 function 與既存投遞程序。
5. 對 `PSC_AGENTS_ROOT`、`PSC_CONTROL_ROOT`、`PSC_COORDINATOR_ROOT` 等覆寫情境重做驗證，包含指向原盤點外、可寫的隔離根目錄；不能依賴舊根的權限或第二次 scan 自然找到新根。
6. 完成停用後才進入第二次 authority scan，並持續維持停用至清理完成。

測試中的投遞目標全部使用暫存根，不向真實 authority 發送探測 request。正式環境的程序、權限與啟動來源核對由有主機可見性的維運身分執行；缺乏權限或可見性就不能宣稱通過。

具管理權限的 installer／owner 是可信任維運身分。交接期間不另行還原權限、複製程式或手動重裝 cortex；本設計不宣稱能阻止 root 或 owner 主動撤銷停用措施。它仍要求停止這些身分既有的投遞程序，並停用全部已知自動入口。

**不交付 legacy fence 相容修補。** 不在 cortex 的交易、spawn 或 git 路徑新增檢查，也不向 pipx 0.1.14、paulshaclaw 內的 0.1.10 或 `/opt/cortex` 部署 fence。

停用不是交易內的 write fence。停用期間若仍有漏停入口產生新工作，第二次 scan 必須找出並擋下；第二次 scan 之後仍須維持所有入口失效，不能用先前的零結果放行仍存活的投遞程序。[規格 r17 §0.3 第 12 項](docs/m6-spec.md:53)、[§6.1](docs/m6-spec.md:421)

## 5. 第 10 步的允許清單

### 5.1 清單格式與凍結規則

允許清單使用固定資料，不接受執行時 glob。

每筆至少包含：

```text
path
kind
歸屬證據
全部已知使用者
各使用者的遷移或退役證據
預期的檔案身分
對應的 Git 清理項目
刪除前置條件
預定移除步驟（第 2～4 步停用連結或第 10 步清理）
不存在驗證方式
```

symlink 項目另記錄連結本身的身分與目標字串。目錄項目包含經審查的子項目清冊。adapter 不得把共用父目錄當成遞迴刪除捷徑。

**gb10 需要的清單欄位。** 文件層 `protected_paths` 固定保留路徑；子清冊的 `container` 區分 `venv_package` 與 `repo_untracked`，種類另支援 `socket` 與 `empty_directory`，`vanishes_on_stop` 記錄停止時可能自行消失的項目。目錄子項目核對採「可少不可多」：依 journal 可解釋的缺席可接受，新增子項目則停止。第 2 步設為 mode 000 的項目，刪除前依停用紀錄恢復擁有者權限並核對身分。`d1adapter-fmt` 實作欄位與格式，`d1adapter-a` 實作刪除計畫及子清冊核對，`d1adapter-b` 實作權限恢復與精確刪除、續跑。

第 10 步之前：

1. 完成全部入列項目的歸屬與使用者查證。
2. 固定清單內容與 digest。
3. 把清單 digest、installer source tree 與部署身分寫入 journal。
4. 讓 owner 對最終固定清單的一次簽核綁定這份清單（Q37）。

第 2～4 步停用會移除或替換的連結及入口，必須在首次停用前完成上述清單綁定。停用的意圖與結果按 §7.2 記錄；這些項目仍由第 10～11 步核對。

停用會改變 mode、ACL 或 mask 的項目，使用同一份逐項紀錄保存停用前與預期停用後狀態。後續身分核對接受已記錄的變更，不把清單外的權限變動視為合法。

watcher 的未完成工作依 §4.4.1 單獨記錄，不阻擋無相依項目的入列；不得把未完成改接的依賴宣稱為已解除。

第 10 步開始後：

- 不增加路徑。
- 不重新展開 glob。
- 不重新發現並收納新 ref。
- 不因檔名相似而擴大範圍。
- 尚存項目的身分或 Git OID 改變時停止。
- 已刪項目的缺席按 §7.4 的 journal 契約處理。
- 只能續做原清單中尚未完成的項目。

### 5.2 user 單元候選

**gb10（r8）**

gb10 的使用者均為 user 層 systemd；依 §4.1 的 unit、timer 指向與 12-16 盤點確認歸屬。入列前須完成停止、停用、writer 消失與復活探測。

| 相對於 `~/.config/systemd/user/` | 證據與處置 |
|---|---|
| `cortex-manager.service` | manager 服務檔，08-27。 |
| `cortex-manager.timer` | manager timer，08-27。 |
| `cortex-monitor.service` | monitor 服務檔，08-27。 |
| `default.target.wants/cortex-monitor.service` | 08-21 啟動連結；第 2 步 disable 移除，依 §7.2 記錄。 |
| `timers.target.wants/cortex-manager.timer` | 08-21 啟動連結；第 2 步 disable 移除，依 §7.2 記錄。 |

gb10 沒有 drop-in；hippo、conventions、demo 單元及其連結在 gb10 不存在，屬另一台主機 r1 紀錄。`/run/user/1000/systemd/units/invocation:*` 是 systemd 執行期連結，不入列。兩個 wants 父目錄保留。

另一台主機（r1～r6）紀錄，gb10 不適用。

以下每列都是獨立項目。歸屬來自 §4.1 的 `ExecStart`、timer 指向與 drop-in。使用者是 systemd。入列條件是停止、停用、writer 消失與復活探測通過。

| 路徑，相對於 `~/.config/systemd/user/` | 狀態 |
|---|---|
| `cortex-manager.service` | 候選 |
| `cortex-manager.timer` | 候選 |
| `cortex-monitor.service` | 候選 |
| `cortex-manager.service.d/` | 含 active drop-in 與備份；須固定全部子項目。 |
| `cortex-monitor.service.d/` | 含 active drop-in 與備份；須固定全部子項目。 |
| `hippo-manager.service` | 候選 |
| `hippo-manager.timer` | 候選 |
| `hippo-monitor.service` | 候選 |
| `hippo-manager.service.d/` | 已找到 `zzz-release-runtime.conf`；須固定全部子項目。 |
| `hippo-monitor.service.d/` | 已找到 `zzz-release-runtime.conf`；須固定全部子項目。 |
| `conventions-manager.service` | 候選 |
| `conventions-manager.timer` | 候選 |
| `conventions-monitor.service` | 候選 |
| `demo-manager.service` | 實際 authority 待查。 |
| `demo-manager.timer` | 實際 authority 待查。 |
| `default.target.wants/hippo-manager.service` | 啟動 symlink；停用移除時按 §7.2 記錄，只刪連結本身。 |
| `default.target.wants/hippo-monitor.service` | 啟動 symlink；停用移除時按 §7.2 記錄，只刪連結本身。 |

其餘 wants、aliases、runtime mask 與 transient unit，必須由交接前盤點補成具名項目。不得刪除整個 `default.target.wants` 或 `timers.target.wants`。

`hippo-adoption-bro-watch` 的 service 與 timer 保留並更新接點，不列為 cortex 單元刪除。

### 5.3 system 單元候選

**gb10（r8）**

gb10 不存在 system 層 cortex 單元；全部操作使用 owner 帳號與 user 層 systemd，不需 root。另一台主機 r1 的 system 單元紀錄不適用於 gb10。

另一台主機（r1～r6）紀錄，gb10 不適用。

根目錄是 `/etc/systemd/system/`。r1 已由檔名與 `ExecStart` 確認以下十一個檔案：

```text
cortex-manager.service
cortex-monitor.service
cortex-egress-proxy.service
cortex-job@.service
cortex-job-jit@.service
cortex-job-ro@.service
cortex-job-ro-jit@.service
cortex-reviewer-job@.service
cortex-reviewer-job-jit@.service
cortex-gate-job@.service
cortex-gate-job-jit@.service
```

每個範本的實例、drop-in、alias 與 wants 連結仍須具名列出。無法存取 systemd bus 時，不得把「只看到範本檔」解讀為「沒有實例」。

### 5.4 程式與狀態候選

**gb10（r8）**

12-16 盤點與 12-17 查證只讀檔名及 metadata。下列均須固定身分與子清冊、完成 §3 工作結案及停止相關 writer；各列另有前置如下。

| 路徑 | 歸屬證據與使用者 | 入列前置 |
|---|---|---|
| `~/.local/share/pipx/venvs/paulsha-cortex/` | pipx 0.1.9；沒有服務使用，CLI 使用該 venv；`pipx_metadata.json` 在內隨目錄刪除 | CLI 停用；凍結時展開子項與連結，12-17 查證未涵蓋此目錄。 |
| `~/.local/bin/cortex` | 08-26 symlink 指向上述 venv 的 `bin/cortex`；CLI 使用 | CLI 停用，依 §5.8 unlink。 |
| `~/projects/paulshaclaw/.venv` 的 cortex 子清冊 | 0.1.10 套件與 console；paulshaclaw import 使用 | WP-C6～C10 遷移已部署且不再 import cortex。 |
| `~/projects/paulshaclaw/runtime/handoff/` | cortex 的 handoff manifest，manager 寫入、coordinator 讀取 | cortex 停止；遷移後 cockpit 改讀 Thala monitor。 |
| `~/.agents/coordinator/` | jobs、delivery journal、evidence 等為 cortex 工作狀態；cortex 與 paulshaclaw 路徑解析使用 | 工作結案，遷移後 paulshaclaw 不再讀寫；固定子清冊。 |
| `~/.agents/control/cortex/` | status、lock、requests、done 為 cortex control；cortex 與 paulshaclaw 路徑解析使用 | writer 停止，遷移後 paulshaclaw 不再讀寫。 |
| `~/.agents/monitor/work-items.snapshot.json`、`~/.agents/monitor/github-issue-sync.json` | cortex monitor 的 snapshot 與同步狀態；monitor 使用 | monitor 與讀取者遷移或停止。 |
| `~/.agents/run/cortex/` | 僅有 `project-monitor.sock`，monitor 使用 | monitor 停止；socket 設 `vanishes_on_stop`，正常結束可能自行刪除（`monitor/server.py:272–284`），依停用紀錄驗證。 |
| `~/.agents/specs/` | 空目錄；cortex 與 paulshaclaw 路徑解析使用 | 遷移後 paulshaclaw 不再讀寫；列為 `empty_directory`。 |
| `~/.agents/config/paulsha/project-cortex.yaml` | cortex 專案設定；cortex 使用 | 停用後確認無保留使用者。 |
| `~/.agents/log/manager.log` | cortex manager log；manager 使用 | manager 停止，保留共用 log 父目錄。 |

`coordinator/` 頂層包含 `jobs.json`、`delivery-journal.json`、`not-claimable.json`、`planning-probe-cache.json`、`commit-spool/`、`coverage-shadow/`、`engineering-outcomes/`、`evidence/`、`logs/`、`planning-transactions/`、`review-sandboxes/`、`workflow-manifests/`、`workflow-report-transactions/`。`commit-spool` 下 24 個目錄為 `dr-x------`，刪除前補擁有者寫入權限並記錄；`review-sandboxes/debug-eKKuzq` 是 cortex reviewer 建立的 paulshaclaw clone，無 symlink 或 hardlink。候選目錄在同一 device。paulshaclaw `config/paths.py:100–101,145–146,149–150` 將 coordinator、control、specs 指向同一 agents 根，故上述遷移前置不可省略。

**.venv 子清冊（主控已確認（12-17））。** `container=venv_package` 的容器為 `~/projects/paulshaclaw/.venv`，只列 `lib/python3.12/site-packages/paulsha_cortex/`（22 個頂層子項，11M）、`lib/python3.12/site-packages/paulsha_cortex-0.1.10.dist-info/`（8 個檔）及 `bin/cortex`（一般檔、198 B、nlink 1）。`RECORD` 除套件與 dist-info 外只列 `../../../bin/cortex`；三者無 symlink 與 hardlink。保留整個 venv、`.venv/bin/psc`、`~/.local/bin/psc`、`__editable__.paulshaclaw-0.2.7.pth` 與其他套件；不用 pip 或 pipx 卸載流程。

**runtime/handoff（主控已確認（12-17））。** `container=repo_untracked` 只列 `runtime/handoff/`；`git status` 顯示整個 `runtime/` 為未追蹤且未 ignore，其中僅 13 個 `wf-*.json`，9 個仍被改寫，最新為 12-17 02:43。執行副本 `coordinator/autonomy.py:26` 的預設路徑相對 unit WorkingDirectory；`manager.py:201–212,2359` 寫入，`completion.py:584`、`autonomy.py:497`、`manager_daemon.py:408` 讀取。paulshaclaw 原始碼不含 .venv 僅在 `cockpit/app.py:408` 註解及 `cockpit/models.py:245` 提示提及，並不讀寫；WP-C6 遷移後 cockpit 讀 Thala monitor。清空後空的 `runtime/` 不入列，Git 不顯示空目錄。

不入列並保留：`~/projects/cortex-runtime/bin/agy` 雖由 `cortex.env` 引用，其他使用者待查；`~/projects/paulsha-cortex-backup-20261021` 是源碼備份，owner Q36 接受保留，見 §5.7；`~/.agents/config/paulsha/model-identities.yaml` 歸屬待查；`~/.agents/log/bro-hook.log` 為共用 log。清單外一律保留。

另一台主機（r1～r6）紀錄，gb10 不適用。

| 路徑 | 歸屬證據與使用者 | 入列前置 |
|---|---|---|
| `~/.local/share/pipx/venvs/paulsha-cortex/` | cortex 0.1.14 `METADATA`；manager、monitor、CLI 與 watcher 使用 | 全部執行入口完成處置；watcher 依 §4.4.1 解除舊讀取，pipx 登記與 console link 分別列清理責任。 |
| `~/.local/bin/cortex` | symlink 指向上述 venv | 確認沒有保留的 CLI 使用者；按 §5.8 unlink。 |
| paulshaclaw venv 內的 cortex 0.1.10 | 該環境的 `METADATA` 與四個 import 使用者 | WP-C9 更新安裝環境；不能刪整個 paulshaclaw venv。 |
| `/opt/cortex/` | system unit 的程式、shim 與 env 來源 | system 使用者與舊維運入口全部完成處置。 |
| `/var/lib/cortex/` | system unit 的工作目錄與狀態根 | authority 完整掃描、工作結案、全部子項目查證。 |
| `/var/lib/cortex-builder/` | 已列出目錄；job service 使用 cortex-builder principal | 內容與其他使用者待查。 |
| `/var/lib/cortex-gate/` | 已列出目錄；job service 使用 cortex-gate principal | 內容與其他使用者待查。 |
| `/var/lib/cortex-manager/` | system unit 的 HOME、cache 與設定落點 | 內容與其他使用者待查。 |
| `/var/lib/cortex-reviewer-planner/` | 已列出目錄；reviewer service 使用該 principal | 內容與其他使用者待查。 |
| `/var/lib/cortex-install-receipts/` | 已列出目錄 | receipt 內容與使用者待查。 |
| `~/.agents/coordinator/` | `J0` 與 journal；cortex registry、舊 batch 使用 | 使用入口依 §4.4 處置；工作依 §3.3 完成整理與結案。 |
| `~/.agents/coordinator-cortex/` | `Jc` 與 journal；watcher、canary 使用 | watcher 解除舊讀取；canary 依 §4.4 處置，不等待新 watcher 目標確認。 |
| `~/.agents/control/` | cortex control 路徑；paulshaclaw 也解析此根 | 只列已證明屬於 cortex 的子項目。 |
| `~/.agents/monitor/` | snapshot、requests、event spool、runtime attestations | consumer、hook 與全部 writer 完成處置。 |
| `~/.agents/run/cortex/` | cortex runtime socket／lock 族 | 程序與 endpoint 消失。 |
| `~/.agents/run/hippo/` | r1 已列出；名稱不足以證明歸屬 | 待確認實際 runtime。 |
| `~/.agents/specs/` | `C/config/paths.py:478–479`；manager 的 `--specs-dir` | 查證其他使用者；空目錄不等於可刪共用根。 |
| `~/.agents/instances/conventions/` | `Ji/conventions` 與 instance 狀態結構 | 27 筆 slice 與全部使用者完成處置。 |
| `~/.agents/instances/hippo-issue-41/` | `Ji/hippo-issue-41` | 工作與全部使用者完成處置。 |
| `~/.agents/instances/hippo-issues-18-41/` | registry 與 delivery journal | 工作、交付操作與使用者完成處置。 |
| `~/.agents/instances/hippo-open-issues/` | `Ji/hippo-open-issues` | 工作與全部使用者完成處置。 |
| `~/.agents/instances/idk-open-issues/` | registry 與 snapshot | 工作、13 筆 slice 與全部使用者完成處置。 |

下列補漏位置已找到，但不能只憑名稱整批列入：

- `~/.agents/config/paulsha/` 的 model identities 與備份。
- `~/.agents/config/hippo-issue-41/`。
- `~/.agents/config/hippo-issues-18-41/`。
- `~/.agents/runtime/dispatch/`。
- `~/.agents/maintenance-backups/` 內六個 cortex 相關保存目錄。
- `~/.agents/ops/quarantine/2026-09-28-issue-1120-1121/idk-retired/`。
- `~/.agents/log/quota-enforce-canary-20260930/`。
- `~/.agents/scratch/porcelain-program/`。
- §4.4 所列舊維運腳本，包含 r6 補入的 `final-e2e.sh` 與 `watch-reject.sh`。
- 原始碼、runtime 與維運產物的其他備份。

r1 在上述 quarantine 找到 `idk-manager.env` 與三個舊 unit。它們是復原來源，也屬 C9 殘留盤點。[盤點依據](<編排目錄>/m6/design/WP-D1-r1.md:419)

### 5.5 環境檔候選

**gb10（r8）**

| 路徑 | 歸屬證據與使用者 | 入列前置 |
|---|---|---|
| `~/.agents/core/runtime/cortex.env` | unit 的 EnvironmentFile，602 B；cortex 使用，內容未讀 | §4.3 金鑰來源證明完成。 |
| `~/.agents/core/runtime/cortex-manager.env` | manager 的 EnvironmentFile，1152 B；manager 使用，內容未讀 | §4.3 金鑰來源證明完成。 |

來源證明未完成時各項設為 `pending_dependency` 暫緩，不阻擋其他無相依項目；不得刪除共用父目錄。

另一台主機（r1～r6）紀錄，gb10 不適用。

根目錄是 `~/.agents/core/runtime/`。以下只採用檔名證據：

```text
conventions.env
conventions-manager.env
cortex-manager-hippo-ab.env
cortex-manager.env
cortex-manager.env.bak-autosync-20261008
cortex-manager.env.bak-json-argv-20260927
cortex-manager.env.bak-pre-344-virtualenv-20260914
cortex-manager.env.bak-pre-857-live-20260927
cortex-manager.env.bak-pre-gate-pythonpath-20261006
cortex-manager.env.bak-pre-gate-removal
cortex-manager.env.bak-pre-gatecmd-20260815
cortex-manager.env.bak-pre-interval-20260814
cortex-manager.env.bak-pre-p1-20260906-2330
cortex-manager.env.bak-pre-preflight-module-20260826
cortex-manager.env.bak-pre-psc-python-20260911
cortex-manager.env.bak-pre-q1-shadow-20260928
cortex-manager.env.bak-pre-sbin-path-20260827
cortex-manager.env.bak-pre-skip-tests-20260912
hippo-manager.env
hippo-manager.env.bak-pre-518-20260814
demo-manager.env
```

每一項都要確認讀取者。`cortex-manager.env` 與備份不能在 §4.3 的來源遷移完成前列為可刪。

`cortex.env`、`hippo.env`、`demo.env` 出現在 unit 的 `EnvironmentFile`，但 r1 目錄列舉沒有看到。它們登記為「盤點時未見；交接時驗證不存在」，不能推定其他位置也不存在。

以下檔案有非 cortex 使用者，保留：

```text
demo-agent.env
demo-agent-cost.env
demo-agent-telegram.env
```

依據是 `demo-agent-cost.service:7–9` 與 `demo-agent-telegram.service:9–13`。不得刪整個 `core/runtime`。[r1 紀錄](<編排目錄>/m6/design/WP-D1-r1.md:433)

### 5.6 runtime pins

**gb10（r8）**

gb10 沒有 runtime pin；另一台主機 r1 的 pin 盤點不適用。

另一台主機（r1～r6）紀錄，gb10 不適用。

r1 列舉到 36 個 `cortex-*` pin。根目錄是 `~/.agents/runtime-pins/`：

```text
cortex-1229527e-20260915
cortex-18ce7430-20260928
cortex-1c448d55-20260924a
cortex-21956b03-20260927
cortex-23ef227f-20260928
cortex-2c6cceea-20260930
cortex-2d54b1df-20260916d
cortex-325af52e-20260927
cortex-3e07bd81-20260916c
cortex-442fe23f-20260918a
cortex-45db6df-20260925a
cortex-5597fa2b-20260927
cortex-6443e792-20261006
cortex-668cd4f2-20260917b
cortex-75565400-20260915b
cortex-79ba6447-20260908
cortex-7fa4716b-20260923a
cortex-811411ab-20260917a
cortex-90a0cca6-20260914
cortex-90a0cca6-hotfix888-20260914
cortex-98ad561c-20261009
cortex-992ea74d-20261007
cortex-9aaa221d-20261008
cortex-9cb2cd4c-20261007
cortex-9cfea483-20260930
cortex-a28b8b17-20261006
cortex-a8323abd-20260921a
cortex-b80f7a25-20260928
cortex-bd8f1444-20261008
cortex-d0bf8103-20260916b
cortex-d641186c-20260928
cortex-d99df4d9-20260926a
cortex-dcacf138-20261007
cortex-e834fc6c-20261008
cortex-ee52d4f5-20261008
cortex-f11fdf29-20260916
```

worktree 登記與 drop-in 提供其中多數的歸屬證據。watcher 原本使用 `cortex-79ba6447-20260908`；依 §4.4.1 解除相依後，不等待新監看目標確認才清理 pin。每個 pin 的其他使用者查證仍須完成。[r1 紀錄](<編排目錄>/m6/design/WP-D1-r1.md:475)

同目錄的三個 `hippo-*` pin 必須另外確認內容與用途。

### 5.7 明確保留的共用項目

**gb10（r8）**

下列均為 `protected_paths`，不得將父目錄當成遞迴刪除捷徑：

```text
~/.agents/                       ~/.agents/state/
~/.agents/run/                   ~/.agents/core/runtime/
~/.agents/config/                ~/.agents/config/paulsha/
~/.agents/log/                   ~/.agents/control/
~/.agents/monitor/               ~/.config/systemd/user/
~/.config/systemd/user/default.target.wants/
~/.config/systemd/user/timers.target.wants/
~/.local/bin/                    ~/.local/share/pipx/
~/.local/share/pipx/shared/      ~/projects/paulshaclaw/
~/projects/paulshaclaw/.venv/    ~/projects/paulshaclaw/.venv/bin/psc
~/.local/bin/psc                 ~/projects/paulshaclaw-worktrees/
```

另保留 `~/.agents/AGENTS.md`、`backups/`、`skills/`、全部 `state/`（屬 paulshaclaw）、`log/cost.log`、`log/dream.log` 與 §5.4 的未入列項目。`~/projects/paulsha-cortex-backup-20261021` 的 main 等於 origin/main，含 1 個 stash 與 17 個未提交修改；依 owner 12-17 Q36 接受保留，交接報告及 doctor 均照列。

另一台主機（r1～r6）紀錄，gb10 不適用。

下列父目錄不進入遞迴刪除清單：

```text
~/.agents/
~/.agents/state/
~/.agents/run/
~/.agents/core/runtime/
~/.agents/runtime-pins/
~/.agents/config/
~/.agents/registry/
~/.agents/log/
~/.agents/maintenance-backups/
~/.agents/ops/
```

`P/paulshaclaw/config/paths.py:75–133` 把 state、run、log、control、coordinator 與 specs 放在相同 agents 根下。

r1 另列出以下非整批刪除項目：

```text
state/bro-queue
state/config
state/coordinator
state/cost
state/space-monitor.json
state/telegram-chat-bindings.json
state/telegram-message-pane-map.json
state/telegram-message-pane-map.lock
run/telegram.ready
```

這些項目保留，除非另有逐項歸屬證據。`state/coordinator` 不能與 cortex 的 `coordinator` 因名稱相同而合併處理。[r1 紀錄](<編排目錄>/m6/design/WP-D1-r1.md:522)

### 5.8 合法 symlink 的刪除語意

**gb10（r8）**

gb10 的 `~/.local/bin/cortex` 指向 pipx venv 的 `bin/cortex`；venv 內亦有連結，例如 `bin/python`。凍結時展開 venv 子清冊並將每個 symlink 獨立列入，先逐項 unlink，再刪一般檔與目錄。`~/.local/bin/psc` 保留。`~/.agents` 僅有的 `AGENTS.md`、`skills/serialwrap` 兩個 symlink 均保留。

每個待刪連結記錄身分與原始目標字串；父路徑以 directory descriptor 與 `O_NOFOLLOW` 核對，末元件以不跟隨連結的 metadata 與 readlink 核對後 unlink，只刪連結，不走訪目標。種類、身分或目標改變、或出現清冊外連結即停止。第 11 步驗證連結本身不存在。pipx 登記位於 venv 內，隨清冊刪除，不呼叫套件卸載流程。

另一台主機（r1～r6）紀錄，gb10 不適用。

審查 D3 成立。`rooted.rs` 的 `validate` 拒絕 symlink，`unlink` 先經過會套用檢查的 `exists`，遞迴刪除也套用相同限制。[路徑檢查](crates/thala-daemon/src/installer/rooted.rs:95)、[刪除操作](crates/thala-daemon/src/installer/rooted.rs:204)

r2 的 `ls -ld` 確認：

```text
~/.local/bin/cortex
  -> ~/.local/share/pipx/venvs/paulsha-cortex/bin/cortex

~/.local/share/pipx/venvs/paulsha-cortex/bin/python
  -> python3
```

正式 adapter 使用以下契約：

1. 清單將 symlink 列為獨立種類，記錄連結身分與原始目標字串。
2. 父路徑沿用既有 directory descriptor 與 `O_NOFOLLOW` 檢查。
3. 最末元件使用不跟隨連結的 metadata 與 readlink 核對。
4. 只對已核對的父目錄及最末名稱執行 unlink。
5. 不開啟、走訪或刪除連結指向的物件。
6. 連結身分、種類或目標字串改變時停止。
7. 第 11 步驗證連結本身不存在，不能用跟隨目標的存在檢查代替。

只在既有 helper 補上明確的連結核對與 unlink 操作，不放寬一般檔案讀寫或遞迴刪除的 symlink 限制。

venv 子清冊中的連結先逐項 unlink，再刪除已核對的一般檔案與目錄。遇到清冊外的連結就停止，不交給遞迴工具自動處理。

console link、venv 內容與 pipx 登記各有具名清單項目。正式 adapter 負責清單內的檔案與連結操作；不得把它們同時交給未列範圍的套件卸載流程。

省略這項操作會讓正常的 CLI link 或 venv 清理在部分刪除後永久失敗。全面放寬 symlink 檢查則會破壞既有路徑邊界。

## 6. Git 清理清單

### 6.1 查證方法與結果

**gb10（r8）**

主控已確認（12-17）的 clone 入列規則：在 `~/projects/paulshaclaw-worktrees/` 的獨立 `wf-*` clone，必須同時滿足 (a) `jobs.json` 的 worktree 或 workflow 路徑欄位與 clone 路徑相等，證明建立者；(b) 所有本地 branch head 可由 paulshaclaw 主 repo 的 ref 或遠端追蹤 ref 到達，沒有未推送 commit；(c) 工作樹乾淨且沒有 stash。任一不成立就保留並列入報告。第 10 步再核對三條件，不能擴大刪除。

12-17 唯讀使用 `git worktree list --porcelain`、`git for-each-ref`、`git stash list`、`GIT_OPTIONAL_LOCKS=0 git status --porcelain` 與 `git log`；`jobs.json` 只比對路徑與分支欄位。paulshaclaw common dir 為 `~/projects/paulshaclaw/.git`：6 個 worktree 登記、8 個 local branch、2 個 `refs/cortex`、1 筆 stash、11 個 tag、108 個遠端追蹤 ref。63 個 `wf-*` 為獨立 clone，並非 worktree 登記；origin 指向 GitHub 的 paulshaclaw，均有 `refs/cortex/base`（`coordinator/job_workspace.py:132` 的 BASE_REF），無 symlink 或 hardlink。另有一個登記 `cockpit-jobs-closeout-todo`。

試算：46 個有路徑證據（`workflow_repo_root` 46、`worktree` 28、`workflow_input_root` 25，均為路徑相等，彼此重疊）；17 個沒有。46 個中 20 個有未追蹤 planning 副本，1 個 `wf-72ebb1c905-tdd-red-23-a6269ce3` 的 feature/322 head `622649a` 不可到達；無 clone 有 stash。因此 25 個可入列（worktree-isolation 21、ship 3、subagent-build 1），38 個保留。這只是試算，固定清單須重新核對並逐一具名。

| 保留項目 | 理由 |
|---|---|
| `feature/330-finalize-closeout-todo`、`chore/330-finalize-closeout-todo`、`debug/preflight-6be`、`tmp/preflight-322`、`feature/unify-vllm-model-name` | jobs 無建立者證據。 |
| `~/projects/paulshaclaw-verify-candidate`、`~/projects/paulshaclaw-worktrees/cockpit-jobs-closeout-todo`、`/tmp/paulshaclaw-candidate-322`、`/tmp/paulshaclaw-candidate-6be-debug-kmOoEf`、`/tmp/paulshaclaw-preflight-322` | 5 個非主 checkout 登記無建立者證據；後三者 prunable 也不代表可刪。 |
| stash | jobs 無建立者證據，不刪。 |
| 17 個 clone | 無路徑建立者證據。 |
| 20 個 clone | 有未追蹤檔：`docs/superpowers/` 的 cockpit-jobs-three-axis 系列、`reports/`、`openspec/changes/` 目錄副本。 |
| 1 個 clone | `wf-72ebb1c905-tdd-red-23-a6269ce3` 有不可到達的 head。 |

health-integrator 的 15 個 prunable 登記指向另一台主機路徑，沒有 cortex 建立者證據，保留。hippo、conventions、patchmud 等其他 repo 沒有 `refs/cortex`；cortex 備份 checkout 非受管 repo，也沒有 `refs/cortex`。

另一台主機（r1～r6）紀錄，gb10 不適用。

r1 對各 repo 執行：

```bash
git -C <repo> worktree list --porcelain
git -C <repo> for-each-ref --format='%(refname) %(objectname)'
```

再以 registry 的 `workflow_repo`、`branch`、`worktree` 與 job 身分交叉比對。[盤點依據](<編排目錄>/m6/design/WP-D1-r1.md:557)

| repo | worktree 登記總數 | 與 registry 分支交集 |
|---|---:|---:|
| paulsha-cortex | 311 | 73 個 local ref |
| paulshaclaw | 11 | 5 個 local ref |
| paulsha-hippo | 24 | 6 個 local ref |
| paulsha-conventions | 5 | 未找到交集 |
| embedebuguide | 1 | 未找到交集 |
| paulsha-patchmud | 10 | 未找到交集 |

這些數量不是刪除授權。

registry 證明某個 job 使用過分支，不一定證明目前的 worktree 登記由 cortex 建立。正式清單還須比對建立紀錄與 Git common dir。

### 6.2 其他 repo 的具名 ref 候選

**gb10（r8）**

| repo／完整 ref | 盤點 OID | 建立者證據與可到達性 |
|---|---|---|
| paulshaclaw `refs/heads/feature/322-cockpit-jobs-three-axis` | `c16ffd8a03ef02c35edc1161a4b1adaabbb933ef` | jobs 的 branch 欄位；提交可由 main 與 origin 追蹤 ref 到達，不計待刪 ref。 |
| paulshaclaw `refs/heads/feature/330-cockpit-jobs-three-axis-closeout` | `07bf3da8172b37a03848cc31ddc3fdd30ed6bb6c` | jobs 的 branch 欄位；提交可由 main 與 origin 追蹤 ref 到達，不計待刪 ref。 |
| paulshaclaw `refs/cortex/mirror/6a2c582701ada651/default` | `df3719ce1c49dd8ff215003deb1b489bd7778877` | monitor 11-23 fetch；12 個提交本機無其他 ref 到達，GitHub main 有，可再 fetch。 |
| paulshaclaw `refs/cortex/mirror/6a2c582701ada651/pull/329` | `c16ffd8a03ef02c35edc1161a4b1adaabbb933ef` | 同一 monitor namespace；提交可由 main 與 origin 追蹤 ref 到達。 |
| health-integrator `refs/cortex/mirror/e7582d6508737353/default` | `9b642d63f5c8c26c38fdfd507a4ab03c9af6128a` | 08-26 盤點；namespace 符合 repo slug 雜湊；12-17 未重查，可到達性須在入列前查證。 |

執行副本 `monitor/git_mirror.py:127–130` 使用 `refs/cortex/mirror/` 加 repo slug SHA-256 前 16 個十六進位字元；`<擁有者>/paulshaclaw` 與 `<擁有者>/health-integrator` 分別符合表中雜湊。health-integrator 盤點位置為 `~/prj_pri/health-integrator`。所有 ref 須於固定清單時重新核對證據及 OID。

另一台主機（r1～r6）紀錄，gb10 不適用。

以下保留 r4 的 ref、OID 與 registry 關聯快照。刪除前必須重新核對 OID。

| repo／完整 ref | 盤點 OID | 建立者追查入口 |
|---|---|---|
| paulshaclaw `refs/heads/feature/296-bro-canonical-source` | `21583482c86148925cf0c1cfb903f70378714e15` | `Jc/jobs/1` |
| paulshaclaw `refs/heads/feature/324-deploy-testpilot-case` | `84f5312bd638b30b6ba869b92b9e3b202835481d` | `Jc/jobs/2` |
| paulshaclaw `refs/heads/feature/334-launcher-anywhere-startup-v2` | `288a0b0aecf61530929ced7b07ba5a598bc4b77d` | `J0/jobs/1397` |
| paulshaclaw `refs/heads/feature/341-footer-agent-selection` | `97a30eef5a7a0f6663cf0573d3252653e754d649` | `Jc/jobs/361` |
| paulshaclaw `refs/heads/feature/375-cockpit-stale-workitem-click` | `2f3effb18ebed2193eac36e6e80b5253d379f305` | `Jc/jobs/921` |
| hippo `refs/heads/feature/105-issue-105-proposal-soft-repair` | `143438881798b1bf4c41cc89c89f6713f6069590` | `Ji/hippo-open-issues/jobs/7` |
| hippo `refs/heads/feature/106-issue-106-router-skipped-profile-provenance` | `7b634e8f983e6633d51ee62bdfdfd2d3c2ed5bc3` | `Ji/hippo-open-issues/jobs/5` |
| hippo `refs/heads/feature/109-issue-109-normalize-tags-migration` | `2af1647eb36f53c35596b991958ef52b8ecd7edb` | `Ji/hippo-open-issues/jobs/6` |
| hippo `refs/heads/feature/146-issue-146-task-memory-payload` | `46818e859fce2be019cbca8bd7eeb066e5baef9a` | `Jc/jobs/89` |
| hippo `refs/heads/feature/74-issue-74-local-harness-input-slicing` | `da4dc4ce7bad90024f6f2b2dbbe9334bd3d4c023` | `Ji/hippo-open-issues/jobs/39` |
| hippo `refs/heads/feature/98-issue-98-search-retrieval-schema` | `5b953a583479cfb65c4fc2acd356f8016f80501a` | `Ji/hippo-open-issues/jobs/0` |

另有四個具名 cortex ref：

```text
paulshaclaw:
refs/cortex/mirror/6a2c582701ada651/default
0721e72fb5e7147fcbd311e19c6fbfde41a1c57f

refs/cortex/reclaimed/wf-596e97bbb9-tdd-red-1448-d4d56031/20260831T050140Z-6bfd2d23a3e5
6bfd2d23a3e5fc98b6951e490f80328ba2e5bdd5

refs/cortex/reclaimed/wf-d3c2b7be35-subagent-build-20-6611fdcb/20260915T125329Z-4bda8ea39d65
4bda8ea39d65409f4b1d389811c3cd448a337fd9

paulsha-hippo:
refs/cortex/mirror/399c3322f6c56e15/default
3b93e8631b656bff4ce0c0d27a909ab3fbc4c51a
```

兩個 reclaimed ref 有對應 job：

- `J0/jobs/1402`：`wf-596e97bbb9-tdd-red-1448`。
- `Jc/jobs/19`：`wf-d3c2b7be35-subagent-build-20`。

兩者也有 `evidence/worktree-reclaim/` 紀錄。正式清單須把紀錄與完整 ref 綁定。mirror ref 仍須核對 repo hash 與建立紀錄。

### 6.3 cortex repo 的 ref 候選

另一台主機（r1～r6）紀錄，gb10 不適用。

以下保留 r1 的 73 個 registry 關聯 ref。每列依序為完整 ref、盤點 OID、job 索引。它們仍須補齊使用者與建立者證據。

```text
refs/heads/feature/1020-copilot-review-late-observation 091c0b23fd553c8df2b788b66ac0ccd570449414 Jc/927
refs/heads/feature/1021-copilot-timeout-new-head-review-rearm 4a6faa50fee4add79d040ad5e2b940064ae25b5a Jc/928
refs/heads/feature/1099-quota-snapshot-window-refinement 6352c3b71ec6f380de94589aff5d70cd29860538 Jc/1011
refs/heads/feature/1198-quota-admission-enforce-runbook bd37f7f2b30f31e424f953aa6c153a78612f8082 Jc/1029
refs/heads/feature/1282-adoption-review-followups 072084db1fd567d62cbc10cf4e984272ea874a21 Jc/1053
refs/heads/feature/1283-dangerous-command-blocklist 3d49ef3fee35a330b53c95ea99d3e79ff6eb1a19 Jc/1046
refs/heads/feature/1289-installer-launch-authorities c53fd7d2115e82cd03090cfdfc0a880fe44417a4 Jc/1044
refs/heads/feature/1291-system-deploy-ops-defects 01d29b3de6fecfc4319c8ea4a2605cb68e25e1d8 Jc/1045
refs/heads/feature/1295-upgrade-venv-umask a31352d44071ec21856cca1d9d9fa33489298160 Jc/1047
refs/heads/feature/1296-intake-model-flags 5ffc47eaff3e3f80d4cdd6a364e5e24bb64c5d59 Jc/1054
refs/heads/feature/1297-copilot-probe-reap c8de13e91edcf7bf7e8fcde222be558d287673a6 Jc/1055
refs/heads/feature/1304-codex-readonly-sandbox e4453a1c020426c44fabd1a29e049e6512e6da39 Jc/1084
refs/heads/feature/1305-worktree-containment-authority f2de9464379ff188f1cd4a19e8ea25a73a6099c6 Jc/1098
refs/heads/feature/1306-auto-retry-fallback 329a43a58c4c60fc22d91fe7f1493326f652cdb3 Jc/1089
refs/heads/feature/1307-async-long-requests efaedf1238374f1dcc7b69a405931b7fae97283a Jc/1099
refs/heads/feature/1309-task-memory-disposition 59ea7f01415f40b2d432ff4643563b4284b837d6 Jc/1092
refs/heads/feature/1311-ship-clean-behind-autosync 3ecce1f7666a3a855df79443292fb924a6df2fd9 Jc/1165
refs/heads/feature/1314-archive-ref-namespace da64fb6c0982cce3a640f7fcbbfff8657a1dc271 Jc/1290
refs/heads/feature/1321-reviewer-sandbox-retention 91f88cfa2e4182d5900d45535f82091d75d09797 Jc/1339
refs/heads/feature/1322-delivery-authority-refresh 4cfa5a299407246fda10e8069951f85a73ccd58e Jc/1291
refs/heads/feature/1334-main-sync-committer-identity f6fdeb6363cf187d990a1b4b7460bbdf2c3ffe3e Jc/1302
refs/heads/feature/1336-main-sync-reverify-builder-context b89909459cf49085a05ab2d8af17effd12d23f57 Jc/1303
refs/heads/feature/1338-retry-build-killed-repair 8f40c6418754d1aa68f35c68c4344c497b0ccf17 Jc/1308
refs/heads/feature/1339-pr-change-authority-rebind 9384b69b9c39493feff0535467912ed961602f2f Jc/1372
refs/heads/feature/1340-qualification-test-fixed-clock 5737558ccd908525fca7008a9f887ec01ce73440 Jc/1374
refs/heads/feature/1342-copilot-fix-round-accounting 1cbaf12d968f250f013518cf6ae47e525505f678 Jc/1373
refs/heads/feature/1345-autosync-source-job-unify 4875d35ad14a360151399e20d1bf900076b05147 Jc/1366
refs/heads/feature/1356-autosync-carry-forward-review 45e4409d01fe7bde4e476b8055c37476a75f945d Jc/1402
refs/heads/feature/1360-pr-authority-rebind-v2 8d9b78f292dc83c87a580c5ab201bc6869a26cdb Jc/1427
refs/heads/feature/1363-builder-admission-after-autosync c517c71e0b5cdc9228238d5c66c543997644045b Jc/1469
refs/heads/feature/1365-retry-review-all-review-cards 7bca967966fbf328983ef67ffef9c8c68ab969b0 Jc/1475
refs/heads/feature/1366-ship-preflight-evidence 781e25945c018beedbd33050bcf0ecdec46a7f65 Jc/1508
refs/heads/feature/1367-status-work-id-label 4d533d240a5635ceb6fbfba2c87bd9740849b88a Jc/1512
refs/heads/feature/1368-readme-dangling-refs 00b35ebc5c79736d031ae85d8819e3318967e0a4 Jc/1516
refs/heads/feature/479-retry-build-preserve-proof 25cdf1e66b1218c846366a03cb348f8453f9091c Jc/840
refs/heads/feature/501-fix-verification-contract-hash-overwrite e33c3a6083d79326264d6a229630b5f01bfa5036 J0/488
refs/heads/feature/518-fix-instance-config-isolation 83a31e35e3d4493e40c3aaffad897a5aa363bdc8 J0/479
refs/heads/feature/579-reviewer-sandbox-job-scoped-name 7be9fa6d58e8791f38b567bedc76caaa6b53b137 Jc/836
refs/heads/feature/623-trust-root-manager-visibility 27f01597fd3a3184436b8158286ca14142eba28d J0/505
refs/heads/feature/665-trust-root-executor-hardening dd9574f353f417b185b662ce2bf59353142d2d74 J0/506
refs/heads/feature/681-trust-root-copilot-toolchain-pinning dbc6c7396620d79f177fd099351639ddfd286e72 J0/507
refs/heads/feature/692-trust-root-home-fail-closed 03c0986535cdae441242f905d75bb9c2eddf3e07 J0/508
refs/heads/feature/695-generated-asset-attestation 1f8e97b04e108a7af8515b1c5f30d2f54e094586 J0/509
refs/heads/feature/716-trust-root-agent-loop-qualification 519d3a6fb1bebc01722ce7d24f0b306eff3c78f6 J0/510
refs/heads/feature/763-manager-gitconfig-delivery c3f10d45e507152c8971b575c1a18ba0fd9d704d J0/511
refs/heads/feature/799-agy-builder-support b34878f0d1b44919adeee79285f6fc16525b146b J0/1161
refs/heads/feature/800-installer-shared-config-guard 40c698ae7a9689e5fc9d9f995ee0bff33bcb46e7 J0/1166
refs/heads/feature/802-planning-artifact-manifest-binding bdda3c21ccf8427ccfaaacb3e0ca22c1845f7bd1 J0/1167
refs/heads/feature/805-trust-root-agy-builder-grant 5fd313c08c3a1d7ccd0ef022a58cebfd9c13b9d3 J0/1274
refs/heads/feature/812-planning-kind-bound-exact-match 7377e0b410b630b7da1c475d9515187cf33ab318 Jc/837
refs/heads/feature/819-daemon-tick-clock-not-idle aa50f2587f647e5562cef4b5b8d76c413cad5e24 Jc/711
refs/heads/feature/826-outcome-taxonomy-signals 580164a16ebe9a9a4ad118ea2e341e1f2fbb81cf Jc/551
refs/heads/feature/831-sizing-stability-direction cff8bb9b87d16f725f89dc3ad81f61172365219f Jc/40
refs/heads/feature/849-execution-profile-schema-core aff60c7641b2487f6c11aa84fb7937fbb435ce0b Jc/709
refs/heads/feature/850-executor-backoff-store-core 05c387e17aaf24ce4be078325d44d4e976b4b7e8 Jc/578
refs/heads/feature/862-recovery-registry-receipt 6eb17695e628c64a16ebfded8098cd115f073a60 Jc/710
refs/heads/feature/866-quota-observation-schema-core 54df1cef7d7b372ebd8698c4d0a577e543ff4143 Jc/671
refs/heads/feature/871-maintainer-fallback-authorization-v2 a1fe6c19265516969e11dcb2b4b962a0f5f82667 Jc/841
refs/heads/feature/874-reviewer-honest-stop-terminal 83664a9756d3f2ff2d8dfbe800311dfc56bd09d7 Jc/838
refs/heads/feature/879-fix-monitor-fs-event-convoy 3d95a9bfbe825c65ecce626a0a36ba349710ba46 Jc/441
refs/heads/feature/880-fix-agy-reviewer-json-schema 8b3de21020e6b198ae97379ad557653118836152 Jc/450
refs/heads/feature/885-fix-standard-archive-step-evidence a9a930b59806f4fd1d407c431b3a02b5cd80cb64 Jc/848
refs/heads/feature/911-ship-lane-no-openspec 342f01c4c0c84055cc7fd5201c32a6783ccf6666 Jc/571
refs/heads/feature/922-reviewer-authority-hashes-echo dbf126c3311bcef707a0b5fa3b95eb834de6e3b2 Jc/563
refs/heads/feature/928-executor-backoff-terminal-admission 33cde32d9045497cc28e10c11dcce3fc21bdbddd Jc/657
refs/heads/feature/929-executor-backoff-slice-consumers 6b4160f61f18b4323d1b7a067c8b12b09a9d71d6 Jc/683
refs/heads/feature/946-executor-backoff-reconcile-replay 9e32d6231dcd400eed2315a48194c8c10b84a31b Jc/752
refs/heads/feature/948-copilot-review-adopt-existing 76ea50470a511cf137a525b8f7b8f8654e19ffc1 Jc/753
refs/heads/feature/956-review-gate-adjudication-exit 66cb26480e6fd7c2b63143aa88e0d4a5186db007 Jc/839
refs/heads/feature/961-openspec-remote-archive-authority-reconciliation 6ae0b97eb2a1023bb83fce3c4970324bb61342d9 Jc/960
refs/heads/feature/966-registry-revision-cas 822b105adccc11950ce44e794ad95074cf8b8e1a Jc/970
refs/heads/feature/983-delivery-journal-conditional-commit d8b64c1c730c0031176fc8eb472d3189bc547d81 Jc/966
refs/heads/feature/987-main-probe-gate d19982b52ef5224ca989350bde69447d6947965a Jc/981
```

r1 另記錄 cortex repo 有 52 個 `refs/cortex`、2 個 `refs/archive`、2 個 `refs/tmp` 與 stash。逐項歸屬尚未完成，不能把上述 73 個 ref 當成全部清理範圍。[盤點依據](<編排目錄>/m6/design/WP-D1-r1.md:624)

### 6.4 worktree 登記與 source checkout

另一台主機（r1～r6）紀錄，gb10 不適用。

r1 以 `git rev-parse --git-common-dir` 確認以下 checkout 共用 cortex 的 `.git`：

| 位置，相對於 `~/prj_pri/` | 盤點 HEAD |
|---|---|
| `paulsha-cortex-runtime-main` | `e989a055a73fd6228857928ce830e9e7a13bc2f4` |
| `paulsha-cortex-issue-1037-wt` | `ab404a07d19651e54f59ac93a3b68f801febad1a` |
| `paulsha-cortex-wt-961-plan` | `9e15657265749c2477169ae794fa5b5f99411d39` |
| `.cortex-bootstrap-luna-max` | `73ad9067e0cf2868d75a1964f00e9733db8a3cf2` |
| `phase2-finalize-v6` | `5f47cc4f5104958352669159309a5cf07368f920` |

主 checkout 是 `paulsha-cortex`，盤點 HEAD 為 `4572f19ddad68e09e8ca23f64c7cb38909c28d66`。[r1 紀錄](<編排目錄>/m6/design/WP-D1-r1.md:706)

另有九個掛著 registry 關聯分支的 worktree 登記：

- cortex 的 `scratchpad/mergetest`。
- cortex 的 `scratchpad/wt/1018`。
- cortex 的 `scratchpad/wt/1027`。
- cortex 的 `scratchpad/wt/1049`。
- cortex 的 `scratchpad/wt/1050`。
- cortex 的 `scratchpad/wt/954`。
- cortex 的 `scratchpad/wt/986`。
- cortex 的 `scratchpad/wt/991`。
- hippo 的 `/tmp/hippo-pr149-fix`。

前八個的共同前綴是：

```text
/tmp/claude-1000/-home-paul-chen-prj-pri-paulsha-cortex/dfcf9fe8-32d0-414e-b806-42a00a13d1f5/
```

r1 的命令將九筆都標為 `prunable`，原因是原目錄不存在。這只證明有殘留 metadata，不證明建立者。

正式清單須記錄：

- 完整 worktree 路徑。
- common git dir。
- metadata 的具體位置。
- HEAD 與完整 ref。
- cortex 建立紀錄。
- 是否仍有使用者。

### 6.5 刪除順序

第 10 步依序執行：

1. 驗證全部允許清單 ref 的 OID。
2. 驗證全部 worktree 身分與建立者。
3. 移除清單內的 worktree 與對應 metadata。
4. 以預期舊 OID 條件刪除清單內的 ref。
5. 移除已無依賴的 cortex runtime pin 與 source checkout。
6. 最後移除持有相關清冊的 legacy 狀態。

不能使用沒有範圍限制的 `git worktree prune`。remote ref、tag 與 stash 必須各自有清單與證據，才能刪除。

gb10 的 clone 在第 10 步重新核對 §6.1 三條件，任一改變即停止。monitor 停止前 mirror ref 的 OID 可能變動；固定清單在 WP-D5 唯讀演練後重產並簽核。不能執行無範圍的 `git worktree prune`，不刪 stash；remote ref 與 tag 必須各自有清單與證據才能刪除。

第 11 步分別驗證：

1. 目錄不存在。
2. worktree metadata 不存在。
3. 指定 ref 不存在。

## 7. installer 引擎與 adapter 接線

### 7.1 發布方式

r4 查證的 `installer.rs:57–75` 只在 `test-support` 編入引擎與 fixture。一般 release 的正式操作入口仍拒絕 replacement。[程式依據](crates/thala-daemon/src/installer.rs:57)

新增明確的 build feature，例如 `replacement-install`：

| 產物 | 引擎 | adapter |
|---|---|---|
| 一般 release | 維持不開放破壞性操作 | 無 |
| replacement installer | 既有 host engine | 正式 cortex adapter |
| test-support | 同一份 engine | fixture 與測試替身 |

專用產物必須：

- 與交接候選版本來自相同 source tree。
- 帶有 build flavor 與 source tree。
- 透過既有 release 產物流程交付 digest。
- 不包含 fake harness 或故障注入入口。
- 由 owner 在交接日明確選用。
- 對未知 adapter、設定或清單格式直接拒絕。

專用產物避免把日常 CLI 變成隨時可刪 legacy 的入口，不新增第二套 installer。

保留 `c9_installer_build.rs` 的一般 release 邊界測試，另加專用產物的正反向測試。

### 7.2 真實 adapter

依 Q37，owner 只簽核最終固定清單與交接日開始時間；D5 唯讀演練不需簽核。之後主 agent 與 installer 依中止條件自動進行，條件成立時停下等 owner。

新增 `installer/cortex.rs`，沿用 `LegacyAdapterPort`。原 fence 接點改名並改成停用語意；host、第 2、3 步及測試一併更新，不以假 fence 成功回覆保留舊契約。

| 方法 | 真實行為 |
|---|---|
| `disable_entrypoints`，取代 `establish_fence` | 第 2 步依 §4.5 停用全部已知入口、程式讀取／搜尋路徑與存活投遞程序；逐項記錄原狀、意圖與結果，不修改 cortex 程式。 |
| `probe_surfaces` | 第 3 步按入口及實際身分驗證停用，涵蓋直接 Python、已載入 function、既存程序及 authority 根覆寫；不要求 cortex 回傳 fence 拒絕。 |
| `stop_and_disable` | 第 4 步冪等核對 user／system service、timer、job instance 與 scheduler 的停止及停用結果；補完同一 journal 中尚未完成的操作。 |
| `shutdown_acknowledged` | 確認程序、子程序、job unit、socket 與 writer 全部停止，包含已預載投遞模組的獨立程序。 |
| `authority_scan` | 讀取全部實際 authority；回傳四項結果或錯誤。 |
| `writers_can_restart` | 檢查啟動連結、timer、launcher、維運入口、執行副本、有效權限與程序觀察窗。 |
| `remove_all` | 只處理已凍結的允許清單與 Git 清單，並核對先前停用已移除項目的紀錄。 |
| `verify_absent` | 逐項驗證路徑、metadata、ref 與復活來源；停用已移除的連結仍須驗證缺席。 |
| `reenable_entrypoints`，取代 `lift_fence_and_reenable` | 只在第 10 步之前，依 journal 恢復本次停用前的入口、權限、連結與服務狀態，再記錄 abort 完成。 |

gb10 的停用由 `d1disable-b`（判定）與 `d1disable-c1`～`d1disable-c3`（停用操作、journal 介面與主機實作）實作，清單格式由 `d1adapter-fmt`、刪除計畫與執行由 `d1adapter-a`（計畫與判定）、`d1adapter-b1` 與 `d1adapter-b1b`（rooted 操作）、`d1adapter-b2`（執行器）、Git 由 `d1git-a`／`d1git-b`、組裝由 `d1adapter-c1`／`d1adapter-c2` 實作，對應上表各方法。timer 的 `OnUnitActiveSec=300`、`OnBootSec=120`，service `RestartSec=10`，故 `restart_period_secs=300`，觀察窗為 600 秒。全部使用 owner 帳號及 user 層 systemd。

`restart_period_secs` 必須涵蓋已知 restart 與 timer 週期。r1 的 manager timer 證據是 300 秒，不能只填 service 的 `RestartSec=10`。觀察窗沿用 `max(2 × period, 30 秒)`。[規格依據](docs/m4-spec.md:2974)

**審查 D5 的逐項 journal 契約保留，適用範圍隨停用提前到第 2 步。D7 的權限與程序處置也使用同一份紀錄。**

r3 的唯讀查證依據如下：

- 本機 [`systemctl` 手冊](/usr/share/man/man1/systemctl.1.gz)解壓後第 861～878 行說明，`disable` 會移除指向指定 unit 檔的連結，包含手動建立的連結；它可能比先前 `enable` 建立的範圍更多。
- cortex 的 `_run_uninstall` 先呼叫 `stop`，再呼叫 `disable`。[程式依據](../paulsha-cortex/paulsha_cortex/porcelain/service.py:1258)
- 原 host 在第 4 步呼叫 `stop_and_disable`，並在第 10 步前透過原恢復接點處理 abort。[停止接點](crates/thala-daemon/src/installer/host.rs:399)、[恢復接點](crates/thala-daemon/src/installer/host.rs:612)
- r3 的 `ls -ld` 確認兩個 `default.target.wants/hippo-{manager,monitor}.service` 連結存在。

第 2～4 步沿用 §7.3 的同一份 journal。每個停用操作都按以下順序處理：

1. 將停用會改變、移除或替換的入口、權限與連結逐一對應到固定清單；無法界定範圍或涉及清單外項目時停止。
2. 核對原物件身分；連結另核對目標字串。
3. 記錄原先的 mode、ACL、mask、入口、啟用與執行狀態；程序另記 PID、啟動時間、UID 及所屬啟動來源。
4. 在操作前持久化具名意圖，綁定清單項目、原始資料、預期停用結果與實際步號。
5. 執行停用及必要的停止。
6. 逐項驗證有效權限、入口與程序結果，再持久化完成紀錄；不能只以命令成功代替核對。
7. 操作後、完成紀錄前中斷時，依具名意圖核對並補記；沒有意圖的缺席或權限變動仍拒絕。

第 4 步重用相同操作與紀錄，不再為第 2 步已完成的項目建立另一份進度。

第 10～11 步及其恢復入口讀取這些逐項紀錄。先前停用已完成移除的連結不必再取得第 10 步刪除意圖，但仍須通過缺席驗證。只有整步的「停用成功」紀錄，不足以解釋具名項目的缺席。

第 10 步前 abort，必須依同一 journal 恢復本次停用所改變的 mode、ACL、mask、入口、原連結路徑與目標字串，以及原先的服務啟用與執行狀態。不能以一律 `enable`、一律啟動代替原狀恢復。

獨立 shell 或 Python 程序停止後，不能恢復其記憶體狀態，也不能憑紀錄中的命令字串自動重放投遞。abort 恢復其原有可用入口；需要重啟獨立維運工作的項目須明確列出，不假稱原程序已還原。

路徑被其他物件占用時停止，不覆寫新物件；核對成功後才記錄 abort 完成。第 10 步開始後仍禁止 abort。[規格 r17 §6.2](docs/m6-spec.md:435)

### 7.3 一份 journal、一把鎖與多根目錄綁定

審查 D2 成立。原 host 每一步都呼叫 `verify_target`。`current_target` 直接 canonicalize `legacy_root`，再透過 `fixture::rooted::Root` 核對根目錄身分。CLI 初始化另要求根目錄與 installer state 不包含彼此。[逐步核對](crates/thala-daemon/src/installer/host.rs:371)、[根目錄綁定](crates/thala-daemon/src/installer/host.rs:582)、[重疊檢查](crates/thala-daemon/src/installer/host.rs:821)

gb10 的根為 `~/.agents`、`~/.config/systemd/user`、`~/.local/bin`、`~/.local/share/pipx/venvs`、`~/projects/paulshaclaw`（含 `.git`、`.venv`、`runtime`）、`~/projects/paulshaclaw-worktrees` 與 health-integrator（只有 ref）。installer state 依 §8.1 位於 `~/.local/state/thala-installer/<instance>/`，在所有刪除項目與正式 DB 之外。

正式接線作以下最小調整：

1. 把 `installer/rooted.rs` 的共用 I/O 模組移到 `installer` 層宣告，讓 fixture 與正式 adapter 引用同一份程式。
2. 將 fixture 根目錄身分檢查留在 fixture 接線中。
3. 正式 host 改為綁定 adapter 種類、固定清單 digest、installer source tree、主機與部署身分。
4. 透過所選 adapter 核對各路徑的身分及逐項刪除進度。
5. 正式入口與恢復入口都採用相同綁定，不再要求某個待刪目錄永久存在。
6. state 重疊檢查改為逐項比對實際刪除範圍，不能以清單所有路徑的共同祖先代替。

沿用既有 journal 型別承載這些必要欄位。fixture 的 root/device/inode 綁定仍保留在自己的情境中。host 不再直接引用 `fixture::rooted::Root`。

`/opt/cortex` 可以是待刪項目，但不是正式交接必須永久存在的身分根。`/` 不作為可遞迴刪除的 legacy root。

installer state 必須：

- 位於全部刪除項目之外。
- 位於正式 DB 之外。
- 使用固定且經核對的正式路徑。
- 綁定主機、清單、候選版本與安裝目標。
- 由所有正式入口使用同一把 kernel lock。

不能讓第二個程序藉由更換 `THALA_INSTALLER_STATE`，取得另一把正式 replacement 鎖。

journal 記錄：

- owner 對最終固定清單與交接日開始時間的兩筆簽核（Q37）。
- 允許清單與 Git 清單 digest。
- 各項操作的意圖與完成結果，包含第 2～4 步停用造成的具名入口、權限變更與連結移除。
- 停用前的原始資料、服務狀態與 abort 恢復結果。
- 舊 Thala 退役、讀回與移除結果。
- 正式部署與 DB 身分。
- 安裝子步與固定 smoke 提交內容。
- marker 寫入結果。

不做這項調整，會使合法的多根目錄清理在刪掉 `/opt/cortex` 後，被 host 自己的身分檢查鎖死。

### 7.4 第 10～11 步的續跑

原 host 在部分刪除後會回到第 2 步。M6 §6.2 要求從 journal 記錄的位置繼續刪除與驗證。[原行為](crates/thala-daemon/src/installer/host.rs:300)

M6 改為：

1. 讀回原 journal 與原清單。
2. 核對 §7.3 的固定綁定。
3. 依 §4.5 核對入口仍停用、沒有新 writer，且復活阻擋仍有效；不建立或驗證 fence。
4. 核對尚存項目仍符合原先身分及已記錄的停用後權限。
5. 依第 2～4 步停用與第 10 步清理的逐項紀錄，處理已刪項目的缺席。
6. 從第 10 步未完成項目繼續。
7. 完成後執行第 11 步。
8. 不恢復 legacy，也不重新發現並擴大清單。

第 2 步設為 mode 000 的項目，在刪除前核對身分並依原 journal 停用紀錄恢復擁有者權限；中斷後先核對已記錄的權限狀態再續跑。`commit-spool` 的 24 個唯讀目錄同樣先記錄意圖、補擁有者寫入權限，續跑時核對已記錄狀態，不將其他權限變動視為合法。

各項刪除前先持久化意圖，刪除並完成必要的持久化後再記錄結果。停用會移除的具名連結也遵守這個順序。

| journal 與檔案狀態 | 恢復處理 |
|---|---|
| 有第 2～4 步具名停用移除的完成紀錄，連結本身不存在 | 視為該項已完成移除；第 10 步接受紀錄，第 11 步仍驗證缺席。 |
| 有第 10 步逐項完成紀錄，項目不存在 | 視為該項已完成。 |
| 有具名停用移除或刪除意圖，項目不存在，但完成紀錄尚未寫入 | 驗證該具名項目的缺席，補記對應結果，不要求重建原物件。 |
| 項目尚未完成移除，仍存在且身分符合原清單 | 從原項目續做。 |
| 沒有該項的移除意圖，卻無法找到預期項目 | 視為狀態不一致，停止；不能只憑整步停用成功接受缺席。 |
| 已完成的項目重新出現，或尚存項目身分改變 | 停止，不自動刪除新物件。 |

停用的逐項紀錄必須屬於原 journal，並綁定原清單與部署身分。不能以其他 run 的停用紀錄接受缺席。

祖先目錄是原清單中的已刪項目時，adapter 依 journal 判定其子項目缺席，不要求重新開啟該祖先。這項規則同時適用於程序內續跑與重新啟動 installer。

發現新 writer、清單漂移或未知殘留時停止。安全檢查不能重新定義刪除範圍。

## 8. 舊 Thala 退役與直接部署接點

### 8.1 WP-A0 提供的接點

WP-D1 消費 WP-A0 r4 的同 UID 入口與布局，consumer 與 Core 同 UID（Q30 Q-D）：

- P：`~/.local/share/thala/<instance>/runtimes/<build-id>/` 與 `current`。
- C：`~/.config/thala/<instance>/`，包含 `daemon.json`（0600）與 `deployment.json`。
- S：`~/.local/share/thala/<instance>/data/`，包含 `credential-source`；`sync-creds` 排除 jev/key。
- R：`/run/user/<uid>/thala-<instance>`。
- installer state：`~/.local/state/thala-installer/<instance>/`，位置固定，位於刪除清單與正式 DB 之外。

主機前置檢查後，自固定候選 image 匯出 runtime，核對 digest、build identity 與正式標記；產生同 UID 設定（gate 逾時 7200、provider 停用），建立 S 布局、安裝 user unit。首次啟動關閉 intake，並在同一交易寫入 `IntakeClosed`；之後 seed-repo（同 UID 時 daemon 不建 repo）、驗證 DB、執行 doctor 與同 UID smoke，再開放送件。
既有容器 `CtlTarget` 繼續使用。直接部署新增 `InstallTargetPort` 實作，共用 smoke 的格式、固定身分與結果驗證；提交內容必須依 §8.4 綁定部署模式。

現有 `CtlTarget::install` 走 `up --fresh/--resume-fresh`。`initialize_clean_state` 實際只執行 health。直接部署不能照搬 Docker 命令。[程式依據](crates/thala-daemon/src/installer/target.rs:211)

### 8.2 舊 Thala 的退役

舊 Thala 退役納入同一份 journal，分兩段：第 1～9 項在交接第 4 步內完成（第 10 步之前，失敗時保留全部舊資料、可回原狀）；第 10、11 項屬不可回頭階段，在交接第 10 步內、讀回通過後執行。

1. 確認 IntakeClosed 閘門已開（Thala 只有這道閘門擋新送件；decide 與 cancel 沒有獨立閘門，所有 claim 結案後沒有可改的對象，因此第 1、2 項合起來就是關閉寫入）。
2. 確認所有 claim 已結案。
3. 確認 active／pending attempt、未對帳 git 操作與 merge queue 都為零。
4. 取得 DB、repo 物件、candidate／ship ref 與 evidence 的一致保存物。
5. 從保存物抽樣讀回已結案 claim 的 candidate 與 evidence。
6. 移除舊容器的自動啟動設定（`docker update --restart=no`）。
7. 停止舊容器。
8. 確認舊 runtime 已停止。
9. 將 consumer 改指向新正式部署；切換期間顯示不可用。
10. （第 10 步內）讀回驗證通過後移除舊容器。
11. （第 10 步內）移除固定清單內的舊 volume。

第 10、11 項遵守規格 §11 第 7 項，不增加一次 owner 確認。依 owner 12-17 Q37，journal 只登記最終固定清單與交接日開始時間兩筆簽核；D5 唯讀演練不需簽核。

保存物不在移除清單：保留到 retain_until（不短於 candidate_refs 的最大 retain_until_unix），之後依一般保留期處理；保存物不匯入新的正式 DB，此流程不建立永久 legacy archive。順序依規格 §6.4（gb10 段先 --restart=no 再停止）與 d1retire-a 的判定實作（installer/retire.rs）。

### 8.3 正式 DB 的一次建立

直接部署首次啟動可能包含 DB 建立。第 13 步負責確認已建立的乾淨正式 DB，不能再做第二次初始化。

1. 首次安裝只接受不存在的正式 DB，或同一 installer run 已建立的 DB。
2. 建立 DB 時，同一交易寫入必要 schema 與 `IntakeClosed`。
3. 把部署與 DB 身分記入 journal。
4. 中斷後依目標中的 run 身分辨認已成功的建立。
5. 身分不同或存在不明 DB 時停止。
6. 第 13 步只驗證 schema、身分、關閉送件與 claims 集合。
7. 第 15 步之後續跑，只允許原先的同一張 smoke claim。
8. 任何失敗都不清空 DB。

不新增 DB 重置選項。

### 8.4 smoke 的完整提交契約

審查 D1 成立。原 target 使用 `submit --smoke --claim-id`，內建提交內容固定 `same_uid_opt_in=false`。Core 在 `SameUidOptIn` 模式會阻擋未 opt-in 的 ready action。[target](crates/thala-daemon/src/installer/target.rs:294)、[內建內容](crates/thala-daemon/src/cli.rs:697)、[Core 檢查](crates/thala-daemon/src/core_loop.rs:857)

不修改 Core 的授權檢查，也不把內建 smoke 預設改成全面 opt-in。直接部署沿用已有的 `submit --smoke --file`。[既有提交入口](crates/thala-daemon/src/cli.rs:718)

第 15 步第一次提交前：

1. 核對第 14 步確認的部署身分與實際隔離模式。
2. 沿用既有 `smoke-<installer_run_label>` 固定 claim ID。
3. 以既有 smoke 內容為基礎，產生完整 `SubmitRecord`。
4. 固定 claim ID、repo、target branch、spec、authorization、budget 與 workflow。
5. UID 隔離可選模式（M7）使用 `same_uid_opt_in=false`。
6. 正式環境只走同 UID 模式，使用 `same_uid_opt_in=true`。
7. 將部署模式、完整提交內容及其 digest 持久化到同一 installer state，並由 journal 綁定。
8. 第 15 步的提交準備完成後，才以固定檔案執行 `submit --smoke --file`。

同 UID 授權只作用於這張固定 smoke claim。spec、budget 與其他授權沿用既有 smoke 契約，不藉此擴張工作範圍。

重跑必須讀回原提交內容。不得重新產生不同授權，也不得先提交再透過 revise 補上 opt-in。

若部署模式或提交內容與 journal 不符，停止第 15 步，維持 intake 關閉。不得靜默切換模式或修改既有 claim。

既有 `submit_smoke_claim` 已接受同一 ID、同內容的重送。只有 claim 數為一且提交內容相符時，才視為冪等成功；其他內容仍被拒絕。[程式依據](crates/thala-store/src/write.rs:1916)

M6 驗收只要求同 UID 情境走到真實 claim 結案，不能只檢查提交成功；UID 隔離情境移至 M7。

省略這份提交契約，會讓規格允許的同 UID 部署在 legacy 已刪除後無法派工，最終卡在 smoke 逾時。

## 9. 交接日十七步

下表是唯一交接流程。依 owner 12-17 Q37，journal 須先有 owner 對最終固定清單與交接日開始時間的兩筆簽核；之後由主 agent 與 installer 依中止條件自動進行，條件成立時停下等 owner。D5 唯讀演練不需簽核。十七步均由 owner 帳號執行，不需 root；舊 Thala 為 gb10 的容器 `thala-runtime`，使用 docker 群組即可。

| 步 | 動作與完成條件 |
|---|---|
| 1 | 取得唯一 replacement 鎖；核對 journal、候選版本、部署身分與固定清單。 |
| 2 | 依 §4.5 停用全部 legacy instance 的建立、修改、啟動及復活入口，並停止既存投遞程序；操作前按 §7.2 持久化具名意圖與原狀，完成後記錄逐項結果。 |
| 3 | 按實際身分驗證服務、直接 Python、已載入 function、預載投遞程序與 authority 根覆寫情境；未停用或不可確認時停止，不建立 fence。 |
| 4 | 冪等核對並補完舊服務、timer、job instance 與 scheduler 的停止及停用；沿用第 2 步的逐項 journal，不重做已完成操作；在同一 journal 完成舊 Thala 退役子流程的第 1～9 項（§8.2）。 |
| 5 | 確認 legacy 與舊 Thala 已停止；endpoint、獨立投遞程序、子程序與 job unit 不再存活。 |
| 6 | 從全部 authority 做第二次掃描，包含停用期間可能新增的工作及操作。 |
| 7 | 確認未結案 claim、active／pending attempt、未對帳操作、writer 四項都是零。 |
| 8 | 任一檢查失敗就停止並保留全部舊資料；全部通過才進第 9 步。 |
| 9 | 驗證全部已知復活入口與程式讀取／搜尋路徑仍失效；完成足夠長的程序觀察窗，確認 writer 無法復活。 |
| 10 | 先持久化不可回頭的進度，再依固定清單移除 Git 項目、程式、設定與狀態；先前停用已移除的項目按 §7.4 核對紀錄與缺席。舊 Thala 的容器與固定清單內的 volume 依 §8.2 第 10、11 項在本步內、讀回通過後移除。 |
| 11 | 分別驗證路徑、連結本身、worktree metadata、ref 與復活入口不存在，包含第 2～4 步已移除的具名連結。 |
| 12 | 以 WP-A0 r4 的同 UID 入口安裝固定候選版本：匯出 runtime、產生設定、安裝 user unit、首次啟動、seed-repo；以 owner 帳號執行，不需 root，intake 關閉。 |
| 13 | 驗證唯一的乾淨正式 DB；不重新初始化。 |
| 14 | 執行 doctor，確認預期隔離模式為同 UID、權限、憑證接點與部署身分；同 UID 模式、Docker API 的 `docker_api_reachable_ack=true` 與 consumer 可讀 DB 歸為 owner 已接受，不算失敗，`doctor --strict` 只拒絕 error。接著完成規格 §8 的安裝後驗證；#43 驗證同 UID 布局的物件權限。 |
| 15 | 依 §8.4 固定並提交完整 smoke 內容，等待真實 claim 結案；滿足規格 §7.2 後寫入 handoff marker。 |
| 16 | 開放送件；consumer 唯讀屬協定層（Q30 Q-D），不需建群組；owner 保有回答與最終核准權限。 |
| 17 | 記錄完成並釋放鎖。 |

第 2、3 步取代原計畫的建立與驗證 fence，步號不變。入口漏停用而在第 6 步前產生的新工作，必須由第二次 scan 擋下；第 6 步後仍須維持停用，不宣稱具備交易內 fence 的保證。

固定 smoke ID 沿用現有 host 在提交前先寫入 journal 的做法，並擴充為綁定完整提交內容。[既有接點](crates/thala-daemon/src/installer/host.rs:490)

第 17 步之後：

1. 執行同 repo 兩張 ready claim 的 merge queue smoke。
2. 執行重新登入與重開機驗證：Thala 的 user unit 經 linger 自動起來，cortex 沒有起來。
3. 將結果登記為 X3 與 X9 證據。
4. 不重新執行安裝或初始化 DB。

## 10. 驗證設計

所有 fixture 使用暫存根與隔離 HOME。測試不得讀寫使用者的真實 agents、憑證、systemd 或 Docker 狀態。

以下名稱是本設計的驗收契約，不表示目前程式已全部實作。r6 沿用 r5 的 `c9_cortex_entrypoints_disabled` 擴充情境，不另建 cortex fence 或另一套測試流程。

| 測試 | 必須驗證的情境 |
|---|---|
| `c9_cortex_scan_all_instances` | hippo、conventions、idk 或 system authority 有未結案工作時停止，且零刪除。 |
| `c9_cortex_scan_unknown_state_refused` | 損壞 schema、不可讀 authority、未決 superseded 與未完成 slice 不能變成零。 |
| `c9_cortex_scan_work_generations` | 有效後繼完成證據才能涵蓋前代；只有 merge、retirement evidence 或 `abandoned` outcome 的已交付工作仍阻擋，不能誤投影成成功或拒絕。 |
| `c9_cortex_scan_abandon_evidence` | 有效 abandon 可支持拒絕投影；superseded 字樣與 retire-delivered evidence 不可冒充正式 abandon，掃描也不補寫證據。 |
| `c9_cortex_r1_work_before_second_scan_detected` | 停用前，或漏停用入口在停用與第二次 scan 之間建立的工作，被第二次 scan 找到並阻擋刪除；取代原 `create_before_fence_detected` 契約。 |
| `c9_cortex_entrypoints_disabled` | 按 §4.5 的實際身分驗證全部入口，涵蓋直接 Python、已載入 function、預載投遞程序及環境根覆寫；漏停、仍可投遞或不可確認時停止。 |
| `c9_cortex_r2_restart_sources_block_delete` | user/system service、timer、demo manager、launcher、CLI、維運、安裝入口或仍可讀的程式副本可復活 writer 時不刪。 |
| `c9_shared_consumers_block_allowlist` | 金鑰腳本或仍在執行的舊 watcher 讀取者，使其依賴項目不能入列；不把 watcher 新功能未完成當成全清單阻擋。 |
| `c9_hippo_watch_pending_does_not_block_other_cleanup` | 新 watcher 目標尚待確認時，舊實作已停止並搬出；無相依項目仍可清理，且不宣稱 watcher 改接驗收完成。 |
| `c9_shared_parent_preserved` | state、run、core/runtime、registry 與非 cortex 子項目保持不變。 |
| `c9_allowlisted_symlink_unlinked_only` | CLI link、wants link 與 venv 內連結只刪本身；外部目標保持不變，包含斷鏈情境。 |
| `c9_symlink_identity_or_parent_changed_refused` | 連結身分或目標字串改變時停止；父元件是 symlink 時仍拒絕。 |
| `c9_git_oid_changed_refused` | 任一 ref 移動時停止；其他 ref 與 worktree 不變。 |
| `c9_git_metadata_removed_exactly` | 清單內目錄、metadata、ref 消失；清單外登記保留。 |
| `c9_partial_delete_resume_fixed_manifest` | 任一項目前後中斷，只續做原項目；涵蓋停用已移除 wants、部分 Git 清理後重啟，以及原 journal 的逐項紀錄。 |
| `c9_multi_root_resume_after_root_removed` | 多個互不包含的根中，一個已刪且第 11 步未完成時，重新啟動仍能從原 journal 續跑。 |
| `c9_multi_root_binding_changed_refused` | 清單或部署身分改變時拒絕；state 只對實際刪除範圍做重疊檢查。 |
| `c9_single_production_lock` | 不同 CLI state 參數仍不能同時操作同一正式交接。 |
| `c9_direct_install_resume_preserves_db` | DB 建立前後及 journal 寫入前後中斷，始終保留同一 DB。 |
| `c9_direct_smoke_idempotent` | M6 只驗同 UID smoke，UID 隔離情境移 M7；提交回覆遺失後仍只有原 claim，且內容或模式漂移會被拒絕。 |
| `c9_old_thala_retirement` | drain 仍可寫入時拒絕；缺物件或 evidence 時拒絕讀回通過。 |
| `c9_old_thala_readback_then_remove` | 讀回失敗不移除；成功後自動移除保存物與 volume。 |
| `c9_installer_artifact_boundary` | 一般 release 無真實 adapter；專用產物有正式 adapter 且無 fixture／注入入口。 |
| `c9_direct_handoff_end_to_end` | 真實多根目錄結構 fixture、合法 symlink、拋棄式舊 Thala 與直接部署走完同一十七步，不依賴 legacy fence。 |

`c9_cortex_entrypoints_disabled` 在同一測試契約內補齊以下情境：

1. 保留可執行的 Python，撤銷 cortex package／source 的讀取與搜尋權限，確認 `python -m` 與直接 import 均不能投遞。
2. 在停用前載入 `cx` 類 shell function，停用後由同一 shell 呼叫，確認不能藉保留的 function 執行舊模組。
3. 在停用前啟動已 import `submit_request` 的等待程序；漏停時必須阻擋，正確停止其程序樹後才能通過。
4. 將 authority 覆寫為暫存的原根與盤點外可寫根，包含第二次 scan 後才嘗試投遞的情境，確認兩者均無新 request。
5. 分別驗證實際一般 UID／群組與具管理權限的程序處置；不能用 root 代跑一般 UID 的權限測試，也不能宣稱 `mode 000` 阻擋 root。
6. 故意留下一個可讀副本、存活投遞程序或可復活入口，確認交接停止且零刪除。

測試只刪掉 console link、只移除 execute bit、只改名腳本或只限制原 authority 根時，必須能抓出直接 Python 或根覆寫仍可投遞的缺口。

D5 在既有續跑測試中一併驗證：

1. 第 2 步或第 4 步已有具名意圖，但停用後、完成紀錄前中斷，可以核對缺席並補記。
2. 缺少具名意圖時，即使有整步停用成功紀錄，仍拒絕該連結缺席。
3. 已完成移除的連結重新出現時停止，不刪除新物件。
4. 第 4 步不重複操作第 2 步已完成的具名項目。

既有 `c9_abort_allowed_only_before_deletion` 加入第 2～4 步停用後 abort 的情境。它須驗證原入口、mode、ACL、mask、連結路徑、目標字串與服務狀態恢復；不重放獨立投遞程序，第 10 步開始後仍拒絕 abort。[既有測試位置](crates/thala-daemon/src/installer/tests.rs:465)

watcher 與改接的維運腳本，沿用各自既有測試，驗證沒有 cortex 套件、registry、env 與 pin 時仍可執行。`final-e2e.sh` 與 `watch-reject.sh` 的舊診斷讀取須消失；保留的進度或受阻監看由同一個 `thala-claim-watch.py` 驗收。

watcher 另驗證：

- 目標是 owner 指定、正式 Thala monitor 確認存在的 claim。
- 不要求 Hippo repo 已受管，也不為 Hippo 直接 session 虛構 claim。
- monitor 不可用、部署身分改變或資料陳舊時，不宣稱交付成功。
- 正式通知驗收使用已承接的實際 claim；目標尚未確認不阻擋無相依項目清理。

未決工作的處置驗證「有交付補結案、其餘拒絕」。入口 admission 與產出證據必須一起驗證；找不到符合 §3.3.1 的路徑時，保留「無已確認入口」並阻擋，不先 retirement，也不以 `recover-superseded` 恢復執行。

既有 C9-R1、C9-R2、鎖、越界、abort、程序觀察窗與 smoke 續跑測試繼續使用。涉及 fence 與 M6 新續跑語意的斷言須依 r17 更新，不能同時保留相反契約。

實作沿用 `scripts/gates.sh` 與 repo 必要檢查。最終驗證要測交接使用的專用產物與正式候選版本，不能只測 test-support。

本次只有唯讀靜態查證，沒有執行上述測試。

## 11. 交接前必須補完的查證

1. 取得各入口實際解析的 authority 路徑，並完成 §4.5 的阻斷方式、適用身分與驗證方法清冊。 gb10（12-16）：大致完成：systemd 兩個程序的 PSC_* 根已以雜湊比對確認；psc、cockpit、cost 實際解析的根待確認。
2. 完成 `/var/lib/cortex*` 與 `/opt/cortex` 的逐項歸屬與使用者盤點。 gb10（12-16）：不適用：`/var/lib/cortex*`、`/opt/cortex` 不存在。
3. 完成 `m5-cred-src-build.sh` 的具體改接與隔離驗收。 gb10（12-16）：不適用：`m5-cred-src-build.sh` 不存在；`~/thala-host/creds/jev/key` 的來源待查。
4. 完成 watcher 腳本與通知狀態搬出、舊實作停止及舊相依解除的證據；正式 Thala claim 的目標確認與改接驗收單獨追蹤。 gb10（12-16）：沒有 `hippo-adoption-bro-watch`，不適用。
5. 完成八支 router、`jev-complexity.py` 與其他金鑰使用者的改接。 gb10（12-16）：router 不存在；`jev-complexity.py` 已完成（D1-11）。
6. 完成 pipx 兩份 cortex 副本、原始碼、runtime pin 與 demo runtime 的處置，確認直接 Python 及根覆寫不能繞過停用。 gb10（12-16）：清單已列出：pipx 0.1.9 與 `~/.local/bin/cortex`、paulshaclaw `.venv` 的 0.1.10 與 `.venv/bin/cortex`、`~/projects/paulsha-cortex-backup-20261021`、`~/projects/cortex-runtime/bin/agy`；處置未做。
7. 補齊全部 unit instance、drop-in、wants、alias、其他 scheduler 及已存活的獨立投遞程序。 gb10（12-16）：完成：3 個 user 單元與 2 個 wants，沒有 drop-in、alias、system 單元、crontab、autostart、rc、agent hooks；linger=yes。其他使用者的 cron spool 需 root，未查。
8. 按 §3.3 整理 workflow 世代與 41 筆 slice；依「有交付補結案、其餘拒絕」完成處置並讀回證據，沒有符合完成契約之入口的例外明確回報。 gb10（12-16）：已讀 jobs.json：jobs 144、slices 0、workflows 5，其中 ongoing 1（cockpit-jobs-three-axis），依 Q27 結案放棄。
9. 對照交付 journal、交易與 spool，證明未對帳操作為零。 gb10（12-16）：部分完成，只有 metadata：delivery-journal 08-29、commit-spool 25 檔、交易 0、control requests 0。
10. 補齊 cortex worktree 登記與其餘 ref 的逐項證據。 gb10（12-16）：清單完成，建立者證據未查：paulshaclaw 有 5 個 worktree 登記、7 個非 main 分支、2 個 refs/cortex/mirror、1 個 stash、63 個 wf-* 獨立 clone；health-integrator 有 1 個 refs/cortex/mirror。
11. 對 conventions、embedebuguide 與歷史 registry 所列其他 repo 完成建立者追查。 gb10（12-16）：完成（gb10 範圍）。
12. 完成 §4.4 維運對照表的逐項改接或移除，包含 `final-e2e.sh`、`watch-reject.sh`；確認備份、quarantine、scratch 與維運產物沒有留下復原入口。 gb10（12-16）：完成（gb10 範圍）。
13. 取得舊 Thala 的實際容器、volume、掛載與 restart policy 清單。 gb10（12-16）：完成：thala-runtime、4 個 volume、unless-stopped、3 個唯讀 bind。
14. 在有主機可見性的環境完成 WP-D5 唯讀演練。 gb10（12-16）：未做。
15. 重新送審最終固定清單。 gb10（12-16）：未做。

已定：63 個 `wf-*` clone 的入列規則見 §6.1；`paulshaclaw/runtime/handoff/` 與 `.venv` 子清冊的逐項處置見 §5.4。盤點紀錄：`GB10-CORTEX-INVENTORY-20261216`。

Hippo 本體事項依裁決送 Hippo issue，不轉成 cortex 修補或 M6 多 repo 功能。

## 12. 拆成 claim 的建議

以下路徑以 `crates/thala-daemon/src/` 為基準，除非另有標示。每張實作 claim 另包含 changelog fragment 與 `CHANGELOG.md` entry。

### D1-1：固定盤點與清單契約

- **目標**：定義 authority、使用者、路徑與 Git 清單的可驗證格式。
- **影響檔案**：新增 `installer/cortex_inventory.rs`、對應測試、`docs/m6-replacement.md`。
- **驗收**：
  1. 缺歸屬或缺使用者處置證據時拒絕該項入列。
  2. 共用父目錄與未展開項目不能進入可執行清單。
  3. 未知路徑、schema 與不可讀 authority 不能被省略；入口須具備 §4.5 的阻斷、身分及驗證欄位。
  4. watcher 新功能尚未完成，不阻擋無相依項目入列。

### D1-2：真實 authority 掃描與工作世代投影

- **目標**：把實際 authority 投影成 `LegacyScanRecord`，產出按工作整理的未決清單。
- **影響檔案**：`cortex_inventory.rs`、新增 `installer/cortex_scan.rs`、掃描測試。
- **驗收**：
  1. 七份已知 registry 與 system 根都受掃描；active attempt、未對帳操作與不可讀 authority 獨立阻擋。
  2. 有效後繼完成證據才能涵蓋歷史 superseded；狀態字樣、retirement evidence 或 `abandoned` outcome 不可代替已交付工作的完成證據。
  3. 未決工作附身分、阻擋原因、依裁決的處置，以及正式入口 admission 與產出證據的核對；無適用入口時不先 retirement。
  4. 停用期間漏入的新工作由第二次 scan 找到，不因沒有 fence 而省略。

### D1-3：停用全部 legacy 入口與確認停用生效

- **目標**：依 r17 改寫第 2、3 步，停用全部已知建立、修改及復活入口；不修補 cortex。gb10 只有 user 層，privileged 程序驗證不適用（Q25）。
- **影響檔案**：`installer.rs`、`installer/host.rs`、既有交接步驟型別與測試；正式停用操作沿用 D1-4b 的 adapter。
- **驗收**：
  1. fence 接點及必要條件改為入口停用，沒有假 fence 成功紀錄，也不向任何 cortex 副本部署修補。
  2. 沿用 `c9_cortex_entrypoints_disabled` 驗證直接 Python、已載入 function、存活投遞程序與 authority 根覆寫；漏停或不可確認時停止。
  3. 第 2～4 步共用逐項 journal、原狀與 abort 契約，包含有效權限及程序身分。
  4. C9-R1 依第二次 scan 阻擋新工作；C9-R2 依全部復活來源失效成立，scan 後仍維持停用。

### D1-4a：共用 rooted helper 與連結操作

- **目標**：移除 rooted 模組的 fixture 掛載相依，補上只刪連結本身的操作。
- **影響檔案**：`installer.rs`、`installer/fixture.rs`、`installer/rooted.rs`；測試放在既有 helper 測試模組。
- **驗收**：
  1. fixture 與正式 adapter 引用同一份 helper。
  2. 清單內 symlink 可 unlink，外部目標保持不變。
  3. 父元件 symlink 與連結身分漂移仍被拒絕。
  4. 一般讀寫與遞迴刪除的限制不放寬。

### D1-4b：正式 cortex adapter 與精確刪除

- **目標**：接上入口停用、service 管理、shutdown、固定清單與不存在驗證。
- **影響檔案**：新增 `installer/cortex.rs`、adapter 測試。
- **驗收**：
  1. 按 §4.5 停用程式讀取／搜尋路徑、服務與投遞程序；按實際身分驗證，不明狀態使流程停止；gb10 只有 user 層，privileged 程序驗證不適用（Q25）。
  2. shared parent 與清單外項目不變；路徑身分或使用者證據失效時不擴大刪除。
  3. 連結、venv 內容與套件登記按具名項目處理；第 2～4 步操作共用 journal，支援第 10 步前恢復原權限及服務狀態。
  4. watcher 尚未完成新的監看功能，不阻擋無相依項目清理。

### D1-5：Git 清理

- **目標**：依建立者證據精確移除 worktree metadata 與 ref。
- **影響檔案**：新增 `installer/cortex_git.rs`、`cortex.rs`、Git fixture 測試。
- **驗收**：
  1. 完整 ref、OID、common dir 與建立者都須核對。
  2. OID 移動時停止。
  3. 清單外 worktree、ref、tag 與 stash 保留。

### D1-6：多根目錄綁定與不可回頭的續跑

- **目標**：取代 host 的單一 fixture root 前提，補上停用與第 10 步清理共用的逐項進度。
- **影響檔案**：`crates/thala-domain/src/replacement_fence.rs`、`installer/host.rs`、續跑測試；既有檔名不代表仍要求 legacy fence。
- **驗收**：
  1. host 綁定固定清單與部署身分，不直接依賴 fixture 根；待刪根消失後仍能續跑第 10～11 步。
  2. 停用已移除 wants 或改變權限時，部分清理後重啟仍能依同一 journal 核對；有具名意圖但缺結果時核對後補記。
  3. 沒有具名意圖的缺席、清單或部署漂移、未記錄的權限變動均停止，不能 abort 或擴權。
  4. 續跑依 §4.5 核對入口仍停用且 writer 無法復活，不重建 fence。

### D1-7：專用 installer 產物

- **目標**：讓正式引擎與 adapter 可用，保留一般 release 邊界。
- **影響檔案**：`Cargo.toml`、`installer.rs`、`c9_installer_build.rs`。
- **驗收**：
  1. 一般 release 仍拒絕真實 replacement。
  2. 專用產物只列出核定的正式 adapter。
  3. 專用產物沒有 fixture、fake runtime 與故障注入入口。

產物包裝與 release workflow 若超出檔案限制，另拆接線 claim。

### D1-8：直接部署 target

- **目標**：消費 WP-A0 r4 的同 UID 入口與布局，實作 `InstallTargetPort`。
- **影響檔案**：新增 `installer/direct_target.rs`、`installer/target.rs`、直接部署測試。
- **驗收**：
  1. 以 owner 帳號執行同 UID 安裝，不需 UID 分支或 root 能力；不呼叫 Docker 專用安裝命令，只有匯出 runtime 時讀取 image。
  2. 使用 §8.1 的布局、憑證與協定層 consumer 唯讀契約，完成設定、user unit、首次啟動及 seed-repo。
  3. 產生 §8.4 的完整 smoke 提交內容，只走 `same_uid_opt_in=true`。
  4. 安裝與 resume 核對同一部署身分。

### D1-9：正式 DB 與 smoke 續跑

- **目標**：確保一次建立 DB，並重送同一張、同內容的真實 smoke claim。
- **影響檔案**：`direct_target.rs`、`installer/host.rs`、DB／smoke 續跑測試。
- **驗收**：
  1. DB 建立後的中斷不重新初始化。
  2. 不明 DB 與不同部署身分一律拒絕。
  3. 提交回覆遺失後重送原內容，仍只有原 smoke claim。
  4. 同 UID 能完成 smoke；模式或內容漂移時停止。

### D1-10：舊 Thala 退役

- **目標**：把停止寫入、一致保存、讀回與移除接入同一 journal。
- **影響檔案**：新增 `installer/retire.rs`、`installer/host.rs`、退役測試。
- **驗收**：
  1. 未結案、active job、未對帳操作或 merge queue 任一非零就停止。
  2. candidate 或 evidence 讀回失敗時不移除。
  3. 讀回成功後於第 10 步移除舊容器與固定清單內的 volume，保存物保留到 retain_until；不增加 owner 確認。
  4. 第 10 步拒絕接受未完成退役的舊環境。

### D1-11：移除 Thala 端 cortex 金鑰 fallback

- **目標**：讓 `jev-complexity.py` 不再依賴 cortex env。
- **影響檔案**：`scripts/jev-complexity.py`、離線測試。
- **驗收**：
  1. 明確交付 `TYPESAFE_API_KEY` 時正常取得輸入。
  2. 未交付時明確失敗。
  3. 不讀 cortex env，不輸出金鑰。

八支 router、`~/ops/thala-m5/m5-cred-src-build.sh`、watcher 與維運入口，在各自核定範圍處理，不由 adapter 自行代修。

前兩者與維運入口按對應待刪項目的使用者證據驗收，包含 r6 補列的兩支腳本。watcher 依 §4.4.1 先解除舊相依；新的正式 Thala claim 目標確認及通知驗收不作為 D1-4b 的全域前置，也不預設 Hippo 已受管。

### D1-12：接線與交接彩排

- **目標**：完成 WP-E2 所需的單一流程彩排。
- **影響檔案**：端到端測試、彩排入口、`docs/m6-replacement.md`。
- **驗收**：
  1. 真實多根目錄 fixture、合法 symlink 與拋棄式舊 Thala 走完十七步；無 legacy fence 時仍按 §4.5、第二次 scan 與 writer 無法復活驗收。
  2. 中途故障仍使用同一 journal、鎖與固定清單。
  3. 直接部署（同 UID）依序完成 doctor、安裝後驗證、真實 smoke 與 marker。
  4. 清理後的 paulshaclaw 與保留使用者不再依賴已刪 cortex 項目。

## 13. owner 裁決（2026-12-05）

| 項目 | owner 裁決 | 改到哪些節 |
|---|---|---|
| `hippo-adoption-bro-watch` | 「保留，改接 Thala」。搬出 `~/.agents/state/`，改讀 Thala monitor；改接未完成不得阻擋其他項目清理。 | §4.4.1、§5.1～§5.6、§10～§12 |
| 未決 legacy 工作 | 「有交付的補結案，其餘拒絕」。保留工作世代整理與正式 admission，不以裁決代替 authority 證據。 | §3.3.3、§10～§12 |
| 純 cortex 維運入口 | 逐支確認 Thala 的對應入口；有就改名改接，沒有就移除；Thala 修不到且屬 Hippo 的部分，到 Hippo repo 開 issue。 | §4.3～§4.5、§5.4、§10～§12 |
| legacy fence 修補 | 「不修補，cortex棄用。」取消 cortex 修補；第 2、3 步改為停用全部入口與確認生效，刪除前依第二次 scan 與 writer 無法復活確認。 | §2、§3.3.3、§4.5、§5.1～§5.2、§7、§9～§12 |

### 13.1 需要 owner 裁決的事

只有 watcher 的監看對象尚待確認。

提案為 §4.4.1：監看 **owner 指定的、正式 Thala 確實承接的 claim**，通知工作進度、待回答問題、受阻與結案；讀取故障、部署身分改變、降級或陳舊資料明確標示不可確認。

實際正式部署與 claim ID 清單由 owner 確認。此提案不限定 Hippo repo，不自動沿用舊 cortex issue 對象，也不要求把 Hippo 的直接 session 搬入 M6 Thala。

這項確認不阻擋其他項目清理。沒有符合既有完成契約之正式入口的 legacy 結案例外，仍須附 §3.3.3 的逐工作資料回報，但不重新提出「是否繼續執行」的選項。

smoke 授權接線、多根目錄綁定、連結刪除語意與歷史 run 投影，均沿用既有規格與本設計，不另交 owner 選擇。

gb10 沒有此 watcher，本節在 gb10 不適用，保留作紀錄（主控已確認（12-17））。

## 14. 審查處置（第 1 輪）

以下保留既有審查紀錄；涉及 owner 後續裁決及後續審查的現行做法，以 r6 正文為準。

| 編號 | 處置 | 改在哪一節 | 一句理由 |
|---|---|---|---|
| D1 | 採納 | §8.1、§8.4、§9、§10、D1-8～D1-9 | 已確認內建 smoke 不授權同 UID，改用既有 file 提交並在提交前固定完整內容及部署模式。 |
| D2 | 採納 | §7.3～§7.4、§10、D1-4a、D1-6～D1-7 | 已確認 host 直接依賴仍須存在的 fixture root，改以固定清單與部署身分綁定，保留同一引擎。 |
| D3 | 採納 | §5.1～§5.4、§5.8、§10、D1-4a～D1-4b | 已確認 helper 拒絕合法 symlink，補上只 unlink 最末連結的操作，保留父路徑與遞迴限制。 |
| D4 | 採納 | §3.3～§3.4、§5.4、§10～§11、D1-2、§13 | 已確認 superseded 可由新 run 自動產生，先整理工作世代與證據，只處理仍未決工作。 |
| 可以刪的 1 | 採納 | §3.3.3、§13 | 刪除所有缺拒絕證據的 superseded 都須逐筆裁決的全面要求。 |
| 可以刪的 2 | 採納 | §4.3、§11、D1-11 | 已定位並唯讀確認 `m5-cred-src-build.sh:22–28`，以具體改接及驗收取代尚未定位的待查敘述。 |

## 15. 審查處置（第 2 輪）

| 編號 | 處置 | 改在哪一節 | 一句理由 |
|---|---|---|---|
| D5 | 採納 | §5.1～§5.2、§7.2～§7.4、§9、§10、D1-4b、D1-6 | 已確認 disable 會移除連結，以同一 journal 記錄具名意圖與結果，供第 10～11 步接受合法缺席，並保留第 10 步前的原狀恢復責任；r5 隨停用提前，適用於第 2～4 步。 |

## 審查處置（第 3 輪）

| 編號 | 處置 | 改在哪一節 | 一句理由 |
|---|---|---|---|
| D6 | 採納 | §6.2 | r3 誤改了 ref 名稱；恢復為 `feature/146-issue-146-task-memory-payload`，OID 不變。 |

## 依 owner 裁決的修改

| 裁決 | 改在哪一節 | 一句說明 |
|---|---|---|
| `hippo-adoption-bro-watch` 保留、改接 Thala | §4.4.1、§5、§10～§13 | 搬出腳本與通知狀態、解除 cortex 相依，提出 monitor 監看對象送 owner 確認，改接未完成不阻擋其他項目清理。 |
| 有交付的補結案，其餘拒絕 | §3.3.3、§10～§13 | 依工作世代與交付證據，透過正式入口補結案或拒絕，不再一般性詢問是否繼續執行。 |
| 維運入口有對應就改名改接，沒有就移除；Hippo 本體事項到 Hippo 開 issue | §4.3～§4.5、§5.4、§10～§13 | 六支 canary、兩支 batch 與逐檔補查的舊維運腳本均列出現有入口、處置、新名稱及依據，重複用途合併或直接沿用正式入口。 |

## 審查處置（第 5 輪）

| 編號 | 處置 | 改在哪一節 | 一句理由 |
|---|---|---|---|
| D7 | 採納 | §3.1、§4.1、§4.5、§5.1、§7.2～§7.4、§9～§12 | 已確認 queue 可直接投遞且根可覆寫，補明各入口的權限阻斷、執行身分與程序停止驗證，沿用 `c9_cortex_entrypoints_disabled`，不新增 cortex fence。 |
| D8 | 採納 | §3.3.1、§3.3.3、§10～§12 | 已確認 retire-delivered 不產生 CompletionRecord，改為同時核對 admission 與產出證據，無適用完成入口就保留阻擋且不先 retirement。 |
| D9 | 採納 | §4.4.3、§5.4、§10～§12 | 已確認兩支漏列腳本讀取舊 authority，補入同表並將一般監看併入既有提案，移除 cortex 專屬診斷。 |
| D10 | 採納 | §4.4.1、§4.4.3、§10～§13 | 規格與 CLI 均不支持預設 Hippo 已受管，監看目標改為 owner 指定、正式 Thala 確實承接的 claim，Hippo session 成果與成效資料另依既定裁決處理。 |
| 可以刪的 | 採納並刪除 | §3.3.3、§10 | 已確認 recover-superseded 會恢復 ongoing 並重啟 verify 流程，刪除其通用前置建議，無入口時沿用例外回報。 |