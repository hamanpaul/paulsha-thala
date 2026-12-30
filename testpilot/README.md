# thala 的 TestPilot 案例

使用 Linux、Python 3.11 以上、Git、GNU time 和 repo 的 Rust 工具鏈。採用 [TestPilot Core 1.0.0](https://github.com/hamanpaul/testpilot-core/releases/tag/v1.0.0) 的 SDK 2.0。從 repo 根目錄執行。所有命令都能在另一份完整 checkout 重現。

## 安裝與驗證

```bash
bash testpilot/verify.sh
tp="$PWD/target/testpilot/venv/bin/testpilot"
out="$PWD/target/testpilot"
"$tp" --root "$out" list-plugins
"$tp" --root "$out" list-cases thala
"$tp" --root "$out" run thala --case gate-domain-deps --repeat 2
```

安裝腳本驗證官方 wheel 的 SHA-256，在 `target/testpilot/venv` 安裝本次建出的 plugin wheel，離開 checkout 驗證案例探索、重複執行、錯誤分類和逾時。以路徑 `./testpilot` 執行時會讀取目前 checkout 的 plugin。從已安裝的 wheel 執行可用 `"$tp" --root "$out" run thala --case gate-fmt`。換了程式或案例後，重新建 wheel 再執行。

## 選擇案例

每個 [YAML](thala_testpilot/cases) 對應一個案例，檔名去掉副檔名就是 `--case` 的值。可多次指定 `--case`。使用 Core 的 `--repeat` 重測。Core 逐案執行，各案例中的 Cargo、測試執行器和 gate 仍採用原本的平行方式。平行跑獨立工作時，為每個程序建立不同的 `--root` 目錄和 `THALA_TESTPILOT_TARGET`。比較耗時時，請固定 CPU 和系統負載。

預設沿用每份 checkout 的 `target`。指定外部 `THALA_TESTPILOT_TARGET` 或讓 `target` 指向共用目錄時，plugin 在該目錄下以 `testpilot-worktrees/<路徑摘要>` 分開各份 checkout 的 Cargo 產物。相同 checkout 仍可重用建置。基準版另依 commit 隔離。

若磁碟疑似離線，先從正常的檔案系統執行 `--case probe-build-device`。預設檢查原始碼所在裝置，也可用 `THALA_TESTPILOT_STORAGE_DEVICE` 指定 Linux 裝置名稱，例如 `sdb` 或 `nvme0n1p2`。只讀 sysfs 和程序的掛載資訊，不開啟待查的資料區塊或在該掛載點試寫。適用於直接掛載的 SCSI 或 NVMe 磁碟及分割區。裝置離線、無可寫掛載、唯讀或 ext4 緊急唯讀保護都會使案例失敗。歷史錯誤計數另列，無法據此判定資料完整性。

可先指定 `THALA_TESTPILOT_TARGET`，再執行 `--case measure-build-storage`。案例向 Cargo 核對實際建置目錄，在建置、案例工作與測試暫存目錄各開啟一份會自動清除的暫存檔，寫入後執行 `fsync` 並讀回比對。同步或讀取時的 I/O 錯誤會使本次檢查失敗。這項檢查只涵蓋當下的檔案操作。執行結果 `metrics.json` 的 `storage` 分別記錄根目錄（`root`）、原始碼（`repo`）、Cargo（`target`）、案例（`scratch`）和子程序暫存（`tmp`）的裝置編號、總位元組數及一般帳號可用位元組數。相同裝置的可用空間不可重複加總。外部 Cargo 目錄只影響建置。子程序使用 `/tmp` 以保留既有路徑與 Unix socket 長度限制，若需一起移到副碟，可在只對本次程序生效的掛載命名空間內將專用暫存目錄綁至 `/tmp`。

| 要核對的項目 | 案例 |
| --- | --- |
| 建置、測試與暫存目錄所在裝置與可用空間 | `measure-build-storage` |
| 比對測試使用的 Linux PID namespace、可見程序數和 CPU 清單 | `probe-process-scope` |
| 唯讀檢查 Linux 裝置、可寫掛載和 ext4 緊急唯讀狀態 | `probe-build-device` |
| 工作區 gate，含測試、Python、格式、依賴、Clippy、Windows GNU 編譯 | `gate-all` |
| 工作區測試與 test-support | `gate-test` |
| 歷史測試斷言和允許的變更清單 | `test-historical-assertions` |
| skill 目錄、TEMP 稽核觸發器及預備陳述式 | `compare-skill-directory`、`probe-fixture-triggers`、`measure-statement-inventory` |
| Cargo 原始測試流程 | `test-workspace`、`test-workspace-all`、`test-daemon-support` |
| Linux 派送延遲與暫存目錄 | `measure-jpv8-phases`、`measure-jpv8-io`、`measure-jpv8-tmpfs`、`test-workspace-tmpfs` |
| 安裝時其他程序反覆變更檔案鎖，持鎖者須持續可見（Linux） | `test-install-lock-churn` |
| 唯讀連線開啟、首次讀取、獨占鎖和損壞檔案 | `probe-readonly-open` |
| 外連歷史讀完後的 SQLite schema 記憶體、唯讀限制和維護鎖 | `probe-egress-cache` |
| 安裝時舊環境仍在寫入的程序、鎖與服務 | `test-install-lock-writers` |
| claim 關閉、首次 gate evidence 和工作目錄清理 | `test-cleanup-flow` |
| K6 收取中斷與重啟，核對交易與工作目錄 | `test-harvest-recovery` |
| 週期探索、登入狀態、停滯與錯誤紀錄 | `test-periodic-discovery` |
| WP14b 建置識別、Core 重啟、provider 故障和 dispatch 時限 | `test-wp14b`、`test-jpv8`、`test-core-restart` |
| GitHub 限流、重試與監控 | `test-github-backoff`、`measure-github-refresh` |
| 403 退避前一秒和到期當秒，另保留原本實等流程 | `test-github-backoff-deadline`、`test-github-backoff-wall`、`measure-github-backoff` |
| 外連取樣、socket 歸屬、時窗和 CLI 判定 | `test-trial-sampler` |
| 獨立程序群組退出、父程序回收與 Skill 期限（Linux） | `test-isolated-group`、`test-process-tree` |
| daemon 限流、判斷、取樣與暫存資料庫隔離（Linux） | `test-daemon-fixtures`、`test-daemon-seeds` |
| daemon 函式庫全套與安裝跨程序觀察 | `test-daemon-lib`、`measure-daemon-intervals`、`measure-daemon-memory`、`test-installer-process`、`test-installer-process-clock`、`test-installer-probes`、`test-installer-pid` |
| WP14d r3 還原、符號連結與繼承輸出管線的子程序截止時間 | `test-wp14d-r3` |
| 配對腳本的映像檢查、隔離與實際 gate 驗收 | `test-pair-run` |
| WP14d r4 升級、回退及失敗時的第一行結論與復原狀態 | `test-wp14d-r4` |
| 關機未確認時拒絕移除，核對 30 秒期限內的探測及系統時間 | `test-shutdown-clock`、`test-shutdown-wall` |
| C9 依序驗證安裝中斷後的 17 種復原情境 | `test-installer-cuts` |
| 替換安裝的成功、續跑、程序標記、正式替換、停用與退役紀錄，核對第 9 步的累計等待和實際等待 | `test-installer-clock`、`test-installer-wall` |
| 真實 SQLite 寫鎖、重試期限與解鎖後恢復 | `test-stall-deadline`、`test-stall-wall`、`test-trial-gate` |
| 驗證兩個資料庫獨立準備 | `test-release-fixtures` |
| 完整 release 測試，含自動還原的兩個連線入口與 30 秒實等 | `test-release-restore` |
| 七個正式執行檔、ELF 各區段、CLI 和建置身分 | `release-native`、`release-x86-64` |
| 七檔壓縮順序與逐檔還原 | `release-archive` |
| 離線 gh 呼叫記錄 | `compare-forge-log` |
| 每 16 輪取樣提供一筆 host 事件 | `compare-egress-frequent`、`compare-egress-frequent-pinned` |
| 外連判定與 SQLite 寫入 | `measure-egress-dense`、`measure-egress-evidence` |
| 30,000 筆觀測的合成資料與 25 輪 tick 重讀 | `measure-snapshot-tick` |
| 凍結後的登記順序、同編號及已跳過的 issue | `test-registry-order` |
| 額度及模型觀測分批邊界 | `test-runtime-batches` |
| 認領、觀測與空白資料庫 | `measure-snapshot-facts`、`measure-snapshot-open` |
| Linux perf 對同一組 snapshot 讀取的 CPU 取樣 | `measure-snapshot-cpu` |
| 下一步、審查、Git 和 doctor | `measure-derive`、`measure-compare`、`measure-git`、`measure-doctor` |
| spec 輸入、skill、ship candidate 及訂閱額度 | `probe-spec-inputs`、`probe-skill-lookup`、`probe-ship-paths`、`probe-subscription-quota` |
| job、candidate 來源及待派工結果 | `measure-job-lookup`、`measure-candidate-stage`、`compare-pending-ready` |
| job 與帳本、預留及 merge queue | `compare-job-rows`、`compare-cancel-claims`、`compare-reservations`、`compare-merge-queue` |
| gate 目錄與變更路徑 | `compare-gate-paths` |
| plan 驗證與子 claim 授權 | `compare-plan-gates`、`compare-authorizations` |
| 並行時窗、隔離證據與稽核簽收 | `compare-route-evidence`、`compare-receipts` |
| job 接受狀態與資料庫結構 | `compare-acceptances`、`compare-migrations` |
| LLVM 重複指令、daemon 測試建置 | `compare-profiles-outline`、`compare-test-profiles` |
| SQLite 全域記憶體統計在不同執行緒數下的成本 | `compare-sqlite-counters` |
| SQLite 預設建置、唯讀游標快取釋放和交易隔離 | `probe-sqlite-memory` |
| 403 退避期間監控連線的 CPU 取樣 | `sample-monitor-cpu` |
| 外連收據與主機稽核 | `compare-capture-receipts`、`compare-host-verdict`、`compare-host-ops`、`compare-host-manifest` |
| 外連擷取、主機稽核及相關腳本回歸 | `test-capture-receipts`、`test-host-verdict`、`test-egress-capture`、`test-host-audit`、`test-ops-scripts` |
| provider 冷卻與 gate 失敗記錄 | `test-throttle-suspension`、`test-provider-throttle`、`compare-provider-states`、`compare-provider-deadlines`、`compare-gate-findings`、`compare-gate-streams` |
| doctor、隔離證據與歷史報表 | `test-isolation`、`measure-doctor-merge`、`compare-doctor-cycle`、`compare-report-history` |
| planner 輸出、子 claim、candidate 參照、finding | `compare-planner-outputs`、`compare-child-names`、`compare-candidate-references`、`compare-finding-order` |
| 介入紀錄、worktree 與 doctor | `test-interventions`、`compare-doctor-witness` |
| evidence 的來源與採信順序 | `compare-evidence-selection` |
| 安裝交接檔、報表檔與分段檢查 | `compare-installer-files`、`compare-evidence-files`、`test-report-evidence` |
| job result 欄位與隔離的 snapshot | `compare-job-results`、`probe-snapshot-filters`、`probe-snapshot-order`、`probe-snapshot-scan`、`probe-snapshot-pages`、`test-snapshot-scans` |
| 探針本地埠的繼承和釋放 | `test-probe-inheritance` |
| doctor 寫檔與 gate 歷史 | `test-envelope`、`compare-doctor-output`、`compare-gate-records` |
| 報表中的介入歸屬、原序與計數 | `compare-cohort-interventions` |
| 歷史 job、重啟與 watch 取樣 | `compare-prior-jobs`、`compare-restart-report`、`compare-runtime-history`、`compare-report-samples` |
| 報表附錄、job、摘要文字與長篇內容 | `compare-report-gates`、`test-report-jobs`、`compare-digest-text`、`compare-claim-definitions` |
| 派送輸入、帳本查詢與 worker 歷史 | `compare-dispatch-inputs`、`compare-harvest-ledger`、`probe-ledger-joins`、`compare-worker-history` |
| 連結器、相同程式碼折疊與 ELF 載入需求 | `compare-linkers`、`compare-linkers-merge`、`compare-loader` |
| 七個執行檔的相依套件建置設定 | `compare-profiles-libraries`、`compare-profiles-domain`、`compare-profiles-parsing` |
| job 輸入、用量與子 claim 帳本 | `compare-job-inputs`、`compare-trial-usage`、`compare-subtree-budgets` |
| 試跑與對照樣本的用量 | `compare-envelope-usage`、`compare-control-usage` |
| 代理、shadow 提交與摘要 | `compare-proxy-lookup`、`compare-shadow-commit`、`compare-write-json` |
| JSON 解碼、穩定排序與程序探針鎖檔 | `probe-json-input`、`probe-stable-order`、`test-daemon-lint` |
| 解析 Dockerfile 中的 npm 相依套件與驗證安裝 | `check-harness-dependencies`、`test-locked-install` |
| 整合測試用的七個執行檔 | `measure-test-binaries` |

```bash
"$tp" --root "$out" run thala --case gate-test
"$tp" --root "$out" run thala --case measure-egress-dense --case measure-egress-evidence
"$tp" --root "$out" run thala --case measure-snapshot-tick --repeat 3
"$tp" --root "$out" run thala --case release-native
```

Windows GNU 檢查需要交叉編譯工具鏈，不會啟動 Windows。x86_64 Linux 在其他架構需提供 Cargo 的 linker、runner、CC 和 AR。傳輸包案例另需 GNU tar 與支援對應指令集的 xz。原本的忽略條件、錯誤和時間限制照常生效。每個案例只嘗試一次，失敗留在當輪紀錄。

### SQLite、告警與歷史報表

- `compare-gate-paths` 以公開的 Gate 介面逐項核對 3,148,800 組實作與變更路徑，以及 349,525 種路徑驗證。計時報告使用 Linux 執行緒 CPU 時間，首項命中每批 20 萬次。
- `compare-plan-gates`、`compare-authorizations` 各驗證 4,096 組，核對 gate、技能、查詢次序及父項變更的影響。這兩案交錯執行兩版程式，在各自的行程量測。
- `compare-forge-log` 只使用兩個版本本次建出的 `thala-fake-gh`。112 組輸入涵蓋不存在的記錄、換行、UTF-8、標頭和模擬權杖有無，比對退出碼、標準輸出與錯誤以及記錄檔摘要。零至 1,048,576 筆資料各跑一輪暖機和七輪交錯量測。
- `compare-route-evidence` 檢查 8,192 組並行時窗與隔離證據。`compare-receipts` 檢查 4,096 組簽收判定與稽核文字。兩案在同一個行程內計算兩版函式的執行緒 CPU 時間。
- `compare-acceptances` 先比對 2,400 組儲存欄位，再用三種資料量核對逐列與整批讀取。`compare-migrations` 在兩版分別建立空資料庫，比對所有主表、索引和暫存物件定義，核對外鍵、遞迴觸發器與 schema 版本。
- `compare-profiles-outline` 使用工具鏈的 LLVM 選項，三種編譯設定都要核對七個執行檔與兩組外連輸出。`compare-test-profiles` 在各自新的目錄建置 daemon 的 lib、lifecycle、release、m5_trial_gate 四個測試目標，照原命令完整執行，再比對兩者的測試清單及忽略狀態。`test-profiles.json` 分別記錄冷建置、沿用建置的測試時間和大小。
- `compare-doctor-cycle` 使用七組外連記錄，包含一百萬筆正常記錄、稀疏告警、重複告警、只有最後兩筆重複與最後一筆資料損壞。原版、只換讀取路徑、兩部分都更新的版本依六種次序交錯執行。三者的 `daemon-doctor.json` 必須逐位元組相同。`samples.json` 中的 `read_ns` 是衍生告警的時間，`ns` 還包含合併與寫檔。
- `compare-report-history` 重用相同資料，另核對 256 至 16,384 個 job 的隔離探針。`compare-merge-queue` 比對 8,192 組查詢，包含無效文字、負序號與 SQLite 型別錯誤。10 萬列的首筆查詢比較整個行程，較小資料集比較執行緒 CPU 時間。
- `test-throttle-suspension` 以單一測試執行緒執行暫停判斷的十一項案例。可比較相同 CPU 上暖建置的執行時間和 CPU 秒數，包含 150 筆重疊與同時發生的限流事件。
- `test-provider-throttle` 涵蓋 daemon、試行 gate、報表和 GitHub 的限流案例。`compare-provider-states` 比對讀取限流和成功紀錄後的狀態，包含 4,096 組輸入中的 1,904 組錯誤。另以五組資料各量七對樣本，分開檢視耗時與峰值 RSS。
- `compare-provider-deadlines` 和 `compare-reservations` 各比對 4,096 組，包括錯誤內容和順序。`compare-gate-streams` 使用合成文字，核對每次讀取後的遮蔽狀態。`compare-gate-findings` 再從 stdout、stderr 檔案核對結果。
- `compare-doctor-witness` 依序驗證 7 組介入紀錄，含同一 attempt 的兩種數字寫法、job 內含冒號、無關記錄、末筆解碼失敗。每種組合完整核對 18 次輸出。另以 `test-interventions` 跑原有整合測試。
- `compare-planner-outputs`、`compare-child-names`、`compare-candidate-references`、`compare-finding-order` 各比對 4,096 組結果。前者分別執行兩個版本。後三者取出兩版的實際函式，使用相同的輸入交錯執行，以執行緒 CPU 時間比較。
- `compare-job-results` 核對 1,470 組欄位型別、JSON 和解碼順序，另用三種筆數與長度比對整批載入及逐列處理。
- `probe-snapshot-pages` 只用原有索引，以相同的讀取順序、種類和隔離條件核對 20 組查詢。預設連線為 `by-seq`。`cacheN` 的頁面快取建議上限為 N KiB，`mapN` 的映射上限為 N KiB，頁面快取建議上限為 64 KiB。每組先核對順序與內容，再取七次耗時和執行緒 CPU 的中位數。峰值 RSS 是該組獨立程序的最高值，記在 `scans.json`。
- `probe-snapshot-scan` 沿用 `probe-snapshot-order` 的隔離及索引組合，直接編譯候選版的重播檢查，對照完整 SQL 排序、全表掃描、按種類用觀測序號排序及強制逆序後回到原查詢四種方式。16 組樣本各核對三個查詢的筆數及依序計算的 SHA-256。
- `probe-snapshot-order` 比對六種查詢的 ID 與完整內容，包含隔離表為空和有資料的情形。每項取三次的執行時間和執行緒 CPU 中位數。觀測索引只建立在暫存副本。
- `probe-snapshot-filters` 只在合成副本建立兩個索引。各用有、無隔離紀錄的副本比較四種查詢，核對每個欄位的內容、順序和筆數。`scans.json` 記錄副本大小與每組計時，不列入正式版重讀成績。
- `test-envelope` 分別跑寫檔單元測試和 envelope 整合測試。`compare-doctor-output` 比對五種報告的內容和權限，另驗證寫入超過檔案大小上限、目標是目錄及暫存檔已存在時的行為。
- `compare-job-history` 建立各 32,768 筆 UID 租約與憑證授權。同一個 CPU 各交錯五輪，核對完整歷史、尚未釋放的租約及單一 job 嘗試的憑證授權。逐組比對筆數及序列化內容摘要，記錄耗時與峰值 RSS。
- `compare-dispatch-gates` 對照 169 組歷史與啟用中的 gate，包含同序號、跳脫字元、負值、無效型別和損壞的 UTF-8。四種歷史長度各交錯量測五輪，記錄相同 CPU 的時間和程序峰值 RSS。
- `compare-gate-records` 比對 15,688 組 gate 歷史及各欄位解碼失敗的次序。三種資料規模各量測全部記錄、指定記錄及 review 查詢，記錄每組的時間與峰值記憶體。
- `compare-evidence-selection` 比對 64 組採信與解碼錯誤的排列。每筆效能樣本從相同資料庫的獨立副本開始，計時不含複製與清理，最多加入 65,536 筆無關結果。
- `compare-installer-files` 核對 244 種長度，另核對目錄、檔案不存在與符號連結。`compare-evidence-files` 核對 64,938 組輸入、短讀取與區段交界，並量測二進位、文字、JSON、密集標點及八種樣式均命中的輸入。兩案都以同一檔案的摘要核對輸出。
- `test-probe-inheritance` 只在本機回送位址執行 100 輪。拒絕連線後，父行程關閉探針，子行程持有期間該埠仍須無法重綁。回收子行程後須可重綁。
- `measure-test-binaries` 使用目前工作區的 Cargo 測試建置清單。只計整合測試實際使用的七個執行檔。兩版要分別指定各自的 checkout 與建置目錄。
- `check-harness-dependencies` 需要 npm 和網路。在獨立的暫存目錄為 Linux x64 及 arm64 解析 real-harness 的相依版本，停用安裝腳本。為了讓 npm 依指定架構處理平台套件，僅在預檢的暫存清單使用 `optionalDependencies`，再逐一要求 Dockerfile 指定的套件都出現在鎖定檔且符合指定平台。完整安裝驗收仍由 `test-locked-install` 執行。

### 報表、用量與寫入

- `compare-runtime-history` 核對安裝時間、同序號、欄位型別及損壞等 192 組結果，另比對十組工作量。兩版各讀相同的唯讀資料庫，最多 262,144 筆，最長 epoch 8 KiB。計時不含資料準備。
- `compare-prior-jobs` 比對 2,048 組不同順序與重複鍵的下一步。`compare-restart-report` 比對 32,768 組重啟、接手與重試條件，另以 8 種 SQLite 歷史量測讀取和計數，以 4 種工作量測 job 建立到計數的時間。`compare-report-samples` 比對 322 種 watch 檔案輸入，涵蓋換行、UTF-8 損壞與檔案缺失。
- `compare-report-gates` 在 504 組正常及損壞的 job、gate 資料核對附錄內容，獨立保留局部欄位的讀取錯誤。`test-report-jobs` 執行 daemon 既有的報表單元與整合測試。
- `compare-digest-text` 核對 8,832 組摘要，分別量測讀、寫、跳脫字元與首尾錯誤。`compare-claim-definitions` 核對 spec 和 plan 直至 8 MiB，分開記錄實際經過時間、CPU 及峰值 RSS。
- `compare-harvest-ledger` 從相同來源複製資料庫，實際收取 job，核對 claim 和 API 預留、結算鍵衝突及回滾，另量測 12 種工作量的時間與峰值 RSS。
- `compare-dispatch-inputs` 核對 688 組帳本、預留和錯誤順序。`probe-ledger-joins` 對 15 種資料分布比較原查詢和十一種候選查詢，保存執行計畫，核對九欄內容及列序。後者只在暫存資料庫測試不同 SQL。
- `compare-worker-history` 在兩個暫存 checkout 的同一個測試模組附加相同的量測函式，核對原檔與其他追蹤檔案，執行指定的單一測試。四種歷史長度各新增 11 次，另以 512 筆資料比較保留或移除 provider 後重讀三次的成本。檢查通知數、呼叫次數與輸入、結果、呼叫三表筆數。
- `compare-linkers` 和 `compare-linkers-merge` 比對工具鏈預設、LLD 及 LLD 安全折疊相同程式碼的結果。後者另開啟 LLVM 函式合併。
- `compare-loader` 比較預設連結、LLD 和 LLD 加上 RELR。以 `readelf` 核對 21 個檔案，在 `loaders.json` 保留解譯器、相依庫及各庫版本需求與 RELR 標記。三種設定都要比對 CLI、外連判定及 36 筆量測。案例通過仍須檢查載入需求差異。
- `compare-profiles-domain` 對照目前的正式設定、只把 `thala-domain` 設為 z，以及擴大套用至 CLI 和文字處理等套件的結果。每一組都檢查七個執行檔，兩種工作負載各做六輪順序互換量測。
- `compare-profiles-parsing` 每次只將 rusqlite 或 serde_json 的正式建置設為等級 z，固定 SQLite 與其他套件設定，核對七支執行檔、命令輸出與兩種外連判定成本。
- `compare-profiles-libraries` 比較預設、指定套件及相依套件以 z 最小化大小的設定。核對 21 個執行檔、CLI 及兩組外連輸出，記錄 36 筆時間、CPU 和峰值 RSS。
- `compare-cancel-claims` 比對 48 組取消檢查的 claim 清單與錯誤。兩版都讀取同一份資料庫，核對 8 種資料分布、64 筆量測的結果與順序。
- `compare-job-inputs`、`compare-trial-usage` 分別比對 2,048 組 job 輸入、4,000 組單筆與分組用量。兩案都記錄實際經過時間和執行緒 CPU 時間。`compare-subtree-budgets` 核對 2,060 組子 claim 的 budget、帳本、文字編碼與錯誤順序。
- `compare-envelope-usage` 比對 6,000 組試跑輸入和 58,524 次費率。`compare-control-usage` 比對 6,000 組、42,215 筆對照樣本，沿用測試的 freeze 和預留資料。基準版以估算副本計量，呈現估計標記時仍讀原樣本。
- `compare-proxy-lookup` 交錯驗證唯一、重複、損壞事件、時間窗及等待期限，22 次無命中的 TransportError 都要實等至少 1 秒。`compare-shadow-commit` 透過 rusqlite 的 profile 回呼量測 BEGIN 完成到 COMMIT 完成的時間，同時記錄完整寫入時間。`compare-write-json` 在同一行程內比對分開與合併產生 JSON 及摘要的結果。
- `probe-json-input` 比對 118,784 組 JSON 的解碼結果、錯誤類別、位置及訊息。`probe-stable-order` 探索 160 種排序工作量，確認相同鍵仍按輸入次序排列。這兩個案例只比較處理方法。`test-daemon-lint` 執行原有 lint 測試，核對程序探針和 workspace 的 Cargo 鎖檔。

## 派送延遲與暫存目錄

- `measure-jpv8-phases` 在 test-support 的除錯測試建置上執行原本的 JPV8，額外記錄本執行緒各交易的取鎖、執行、提交奈秒數及 busy 回呼次數。每批仍對照兩組各 120 筆派工與每秒寫入筆數，沿用原有門檻。完整取樣在 `dispatch.json`。每個批次的 `costs` 分列無 worker 和有 worker 的 p99 樣本交易與兩筆交易各自的取鎖中位數。額外計時有成本，完整 gate 不開啟此記錄。
- `measure-jpv8-io` 以 `strace` 追蹤當次 Cargo 建出的 JPV8，保留測試的派送 p99、寫入速率與重試門檻。`io.json` 依執行緒列出 WAL 同步與寫入鎖區間的微秒數。兩次 `fcntl` 的進入時間差含追蹤成本。`busy` 只計核心回報 `EAGAIN` 的寫入鎖要求，同一程序內也可能在 SQLite 中等待。`sleeps_ns_us` 記錄 1～100 毫秒的短等待，每對值依序為要求的奈秒數和系統呼叫經過的微秒數。
- `measure-jpv8-tmpfs` 僅將子程序的 `TMPDIR` 指向 `/dev/shm` 下的獨立目錄。`test-workspace-tmpfs` 用相同暫存方式執行原有測試 gate、列出每個目標與忽略項目。這兩項需 `findmnt` 和允許執行程式的 tmpfs，單獨報告。正式測試的 `TMPDIR` 和 SQLite 同步設定維持原狀。

## 判讀與比較

Core 的報告在 `$out/plugins/thala/reports/`。正式比較前先確認各輪 `run.json` 的 `provenance.source_fixed` 是 `true`。可在另一個 worktree 執行相同案例，或以 `THALA_TESTPILOT_REPO` 指定待測 checkout。為兩邊指定不同的建置目錄，避免基準版與候選版相互覆寫。待測版本需具備案例使用的介面。

- `result` 只代表 YAML 的判定條件。失敗、缺少環境、設定無效與結果不明分開記錄。量測成功並不表示已達到效能目標。
- `artifacts/<案例>/<步驟>/commands.jsonl` 逐條記錄參數、結束碼、經過時間、CPU 時間和峰值 RSS。對應的 `.out`、`.err`、`.time` 保留輸出和 GNU time 原始數值。建置與準備資料另外記時。
- `test-daemon-lib`、`measure-daemon-intervals`、`measure-daemon-memory` 和 `test-wp4a2` 都先以 Cargo 的 `--profile test` 建置同一候選版本的 `thala-fake-harness`。該設定與整合測試一致，建置時間另存。
- `test-repo-fixture` 執行完整的 fixture_atomicity 目標，對照全新及已存在的暫存 repo 與逐項 Git 指令產生的本地設定，另保留共用模組內需要 root 的測試。
- `measure-daemon-memory` 先由 Cargo 確認本次函式庫測試檔案，再照常執行所有預設的 daemon 函式庫測試。Linux 上比對執行檔身分後讀取 VmHWM 和 VmRSS。`peaks.json` 列出峰值上升時的執行緒名稱、耗時及輸出長度。名稱可能被截短，多個測試同時執行時不能把峰值歸因於單一測試。
- `measure-daemon-intervals` 使用 libtest 單執行緒完整執行 daemon 函式庫測試。以約 4 ms 間隔觀測輸出長度，依序記錄通過項目的名稱與兩次完成間隔（奈秒）到 `intervals.json`，並列出最長的 20 項。執行失敗時保留完成間隔，另以 `failed_ns` 列出失敗項目及其間隔，仍須檢查結束碼與失敗數。單次取樣內可能有多筆完成，後幾筆記為零。這是含排程延遲的近似值，僅用來找出耗時項目。
- `gate-test`、`test-github-backoff-deadline` 等 Rust 測試會將各目標最末一列摘要中的秒數寫入 `metrics.json` 的 `target_seconds`，依耗時遞減排列。保留重複執行的每一筆，缺少時間的目標仍計入測試數。`compare-test-inventory` 另記 `baseline_target_seconds`。`report-performance` 分列命令全程與最久的目標。平行目標的時間會重疊。
- `metrics.json` 會記錄候選版 commit、來源樹和該案例的核對結果。`elapsed_ns` 包含啟動計時命令的時間，`peak_rss_kib` 是 GNU time 觀察到的最大常駐記憶體。多行程案例的 RSS 不可當作整個系統的記憶體總和。
- `samples.json` 的 `ns_per_op` 為各量測程式自行計算的操作耗時。tick 的 `tick_ms` 只包括重讀。報告中的整案時間包含編譯、資料建立和驗證。
- `binaries.json` 是各執行檔的實際大小、摘要和區段。`archives.json` 是傳輸大小。對照原版時分別計算同一項目的中位數，再以原版除以候選版。
- 輸出摘要取自 [效能量測](../docs/performance.md) 中相同輸入的原始結果。外連判定按 `verdict_id` 排序，排除執行當下才決定的 `recorded_unix`，核對其他欄位、輸出、錯誤與輸入摘要。

共用同一個 Cargo 建置目錄的量測程式會從編譯函式庫到連結完成持有檔案鎖，避免不同 features 的同名 rlib 互相覆寫。不同建置目錄可以平行編譯，鎖在量測前釋放。

子程序使用獨立的暫存 HOME，只繼承需要的工具鏈及測試資源設定。重讀案例先自行建立合成 SQLite 資料庫，所有寫入都在測試目錄中執行。若命令逾時或中斷，保留結果未確認的狀態，不重新執行同一次嘗試。

## 基準與候選版對照

預設用本機 Git 的 `c3e5bb0b1bef2f79de677d3847c54babdca30ef8`。指定其他基準時將 `THALA_TESTPILOT_BASE` 設成完整的 40 位 commit SHA。兩個版本各有測試目錄、Cargo target 和暫存 HOME。基準版從本機複製到暫存目錄，量測範例以候選版的同一份程式碼執行。執行前請確認本機已有該 commit。

```bash
"$tp" --root "$out" run thala --case compare-release-native
"$tp" --root "$out" run thala --case compare-egress-dense --case compare-egress-evidence
"$tp" --root "$out" run thala --case compare-test-inventory
```

- 對照外連、tick、Git、doctor 或下一步時，將案例名稱的 `measure-` 改成 `compare-`。另有 `compare-release-native` 與 `compare-release-x86-64`。先跑基準，接著跑候選。輸出摘要或契約欄位不一致時保留兩邊的 `pair.json` 資料並回報失敗。各項倍率為基準值除以候選值。
- `compare-test-inventory` 執行兩版完整的 test gate，再逐個執行檔列舉測試和忽略項目，保留重複次數。計時只包含 gate。可在 `inventory.json`、`baseline/inventory.json`、`differences.json` 查看新增、移除與轉為忽略的測試。原有案例、目標或原本會執行的次數減少，以及忽略清單改變都會導致失敗。
- `compare-test-coverage` 可在原版難以重跑時獨立核對測試覆蓋範圍。用 `THALA_TESTPILOT_REPORTS="$reference:$current"` 依序指定原本通過的 `compare-test-inventory` 執行目錄，以及本次通過的 `test-workspace-inventory` 或 `measure-workspace-cpu` 執行目錄。各目錄限一份完整清單，兩者都必須使用乾淨的 checkout。先核對原報告中的基準 commit 與目前設定一致，再比對其 `baseline/inventory.json` 和候選清單。可使用不同版本的外掛。只輸出清單差異和兩份來源紀錄，不以這兩次的耗時計算倍率。

## Monitor 與外連判定

以下案例都使用候選版的 Rust 函式庫或正式 CLI。量測程式使用各自版本的 release 最佳化設定。搭配相同來源的成對量測時，同一個 TestPilot 程序會重用暫存的基準原始碼以避免重編譯。程序結束時移除暫存目錄。完整測試另外複製 checkout。

| 案例 | 核對項目 |
| --- | --- |
| `compare-table-rows` | 用 Unix socket 逐筆比對 178 種表格查詢與後續回覆。對 11 組資料交錯執行 158 次，含二進位、跳脫字元、4 MiB 邊界和過長欄名。 |
| `compare-workflow-cycles` | 比對五個 producer 的 16,807 種工作流程驗證結果。單核交錯量測六種依賴圖，包含長鏈、共用來源和循環。 |
| `compare-job-windows`、`compare-sample-windows` | 比對 8,192 組 job 時窗與回呼次序，以及 262,144 個 socket 時窗的取樣順序。 |
| `measure-monitor-open` | 空資料和八個模型各開 100 條 SQLite 唯讀連線，分開記錄開啟、兩次查詢同一個序號與關閉。每筆都須與初始序號相同。 |
| `measure-monitor-p95` | 空資料和八個模型各跑四輪，每輪 100 條新連線，每條連續兩筆狀態回覆。保存 1,600 筆耗時、回覆摘要與伺服器記憶體。 |
| `monitor-status`、`monitor-history` | 34 組狀態和 11 組歷史查詢。用 Unix socket 驗證回覆、錯誤、後續請求、EOF 和 4 MiB 上下各一個 byte |
| `monitor-stream`、`monitor-large`、`monitor-pages` | 分段讀寫與 230 筆請求、7 組大型回覆、和原版逐頁比對 476 組分頁及錯誤 |
| `monitor-subscriptions`、`monitor-events` | 四組共 81 個訂閱者，驗證前後兩次通知，另從 30,000 筆觀測查詢 120 次事件 |
| `egress-brief`、`egress-packed`、`egress-reverse`、`egress-common` | 短 job、重疊 job、逆序事件、共用遠端位址 |
| `egress-loopback`、`egress-shared`、`egress-dnsnew` | 每組含 1,200 輪、每輪 1,024 個 socket 的額外取樣 |
| `egress-lookups`、`egress-proxymix`、`egress-denied`、`egress-gate` | DNS、代理、被拒位址和 gate 的結束碼、錯誤及寫入 |
| `compare-egress-proxy`、`compare-egress-direct` | 分別以 512 和 128 個固定種子產生資料。四個獨立目錄平行驗證。每份資料在兩版各執行三次，驗證反向輸入、重送、錯誤摘要與資料庫累積結果 |

`replies.jsonl`、`closures.jsonl` 和 `subscriptions.json` 分列各次請求或訂閱群組的量測。monitor 行程和查詢程式分開時，服務的尖峰用量來自 Linux 的 `VmHWM`。固定種子的外連比對在 `part-*/seeds.jsonl` 留下輸入摘要，遇到差異時另存兩份請求和前後的資料庫紀錄。

## CI 與政策檢查

`test-ci-workspace` 和 `test-ci-support` 使用工作區的平行測試入口，核對各執行檔的最後一行測試摘要。`test-pytest` 需要 PATH 中的 pytest。`test-plugin` 從安裝好的 wheel 執行，先跑上面的安裝與驗證指令。

| 案例 | 驗收內容 |
| --- | --- |
| `check-host`、`check-windows-gnu` | 主機與 Windows GNU 跨平台編譯 |
| `test-regressions-rc-wall` | 跑同一組 RC 離線回歸，由系統時鐘實等三個 job 的兩次輪詢間隔 |
| `test-fault-gate-scripts` | 在 Rust 執行全部 9 項故障 gate 腳本測試，包含離線回歸 |
| `test-rc-scripts` | 跑 Rust 的整個 `m5_rc_scripts`，包括候選 CLI 的外連判定和腳本入口 |
| `measure-fault-exec` | 使用 Linux perf 核對同一套離線故障測試的 exec 次數，列出最常見的 32 個程序名稱。 |
| `test-regressions-fault-gate`、`test-regressions-rc` | 經由 Rust 的回歸入口分別執行故障 gate 和 RC 的完整離線測試，保存各組的 unittest 輸出與總耗時。[分組方式](../docs/performance.md#測試) 保留每個方法內的原始順序 |
| `test-python-home`、`test-linux-workflow` | HOME 隔離與 workflow 的失敗處理 |
| `test-agent-unpin`、`test-native-arch`、`test-monitor-consumer` | 各自重跑 repo 的回歸程式 |
| `test-build-identity` | 在暫存副本檢查正例，另驗證三種錯誤都會被攔下 |
| `test-installer`、`test-crash-points`、`test-t0` | 安裝、故障點與正式 CLI |
| `test-wp4a2` | 以這次 Cargo 回報的執行檔跑 30 項回歸 |

`check-policy` 需要與 repo 版本一致的 conventions。設定 `THALA_TESTPILOT_POLICY_SRC` 指向含有 `policy_check` 的目錄，並提供 `THALA_TESTPILOT_PR_TITLE`、`THALA_TESTPILOT_PR_BODY`，選用 `THALA_TESTPILOT_PR_LABELS` 和 `THALA_TESTPILOT_PR_BASE`。預設 base 是 `main`，head 從當前分支取得。檢查時會帶入全部五個參數。

## Docker 與 root

Docker 案例需要乾淨的 Git 工作目錄和可用的本機 Docker。產生報告的 `--root` 請放在 repo 外或忽略的 `target/` 下。建置正式映像時，`THALA_AGY_FILE` 可指定 agy 程式，預設從 PATH 查找。建置過程沿用 repo 既有的 Docker 入口和相依套件來源。

```bash
"$tp" --root "$out" run thala --case build-image-ci-release --case build-image-ci-test --case build-image-prod
"$tp" --root "$out" run thala --case docker-images --case docker-wp9
"$tp" --root "$out" run thala --case root-ci --case root-layout --case root-rc --case root-more
```

- 依 Git 來源樹產生三個本機標籤。已有同一標籤時，驗證來源、類型與七個檔案並回報 `built: false`。首次建置 prod 時也驗證替換安裝程式的來源與 SHA-256。映像會保留供後續測試使用。
- 可以用 `THALA_IMAGE_CI_RELEASE`、`THALA_IMAGE_CI_TEST`、`THALA_IMAGE_PROD` 指定既有映像。來源樹或類型不符會失敗。`docker-images` 比對 prod 和 ci-release 的七個檔案，並以 `--include-ignored` 執行兩個容器測試目標。
- `docker-wp4a1`、`docker-wp8`、`docker-wp9`、`docker-wp14`、`docker-wp14b` 和 `docker-wp14c` 沿用原本的驗收腳本和結束碼。WP14 的磁碟門檻不變。WP14c 只測無憑證的處理，核對六項延後、沒有送出 job、清理與輸出掃描成功。延後的登入案例不算通過。
- root 案例使用暫存容器和唯讀掛載，網路關閉。從這次 Cargo 的 JSON 取得測試檔。單獨跑 CI、RC 或其他已知目標時，只建置對應的函式庫測試和整合測試。layout 仍探索所有目標，以保留重名和新加入的權限案例。`root-ci` 取用 workflow 裡列舉和執行測試的同一段腳本。`root-layout` 逐一執行其他目標的 worktree 權限測試。`root-rc` 從發版腳本讀取容器清單。`root-more` 補跑 core、monitor、權限和發版的額外案例。失敗時 `logs` 指向該批的完整輸出。

## 重播帳本、監控輸入與子程序

| 案例 | 核對項目 |
| --- | --- |
| `compare-ledger` | 比較兩版的 16,000 筆帳本和 32,768 筆預留結果，再檢查原有摘要。歷史包含反序、同序號與混合預算，七組輸入各交錯測七輪 |
| `compare-monitor-input` | 32 組真實連線核對空格、無效字元、EOF、換行、後續請求和 4 MiB 邊界，比對兩版每筆回覆的摘要及長度 |
| `test-monitor-server`、`test-monitor-wire` | 原有 monitor 函式庫與八個整合測試目標 |
| `monitor-memory` | 同一份合成資料上開啟 32 條唯讀連線，分開記錄 SQLite schema、分頁和陳述式。另量測每條連線設定 64 KiB 分頁快取和主動歸還閒置頁的差異 |
| `compare-wait` | 同一個 ci-release 映像和同一顆 CPU，依序核對帳號查詢、普通結束、非零結束、2 MiB 管線和延遲退出。五組各交錯測九輪 |
| `test-wait-errors` | 以 strace 核對正常等待和五種實際錯誤注入。需 Linux 支援追蹤自己的子程序 |

帳本和子程序比較的 `samples.json` 逐筆列出版本、輪數、次數和內部計時。倍率是相同輸入下兩版耗時中位數的比值。監控輸入的 `wire.jsonl` 另記錄 Linux 的行程統計。

## 獨立 Linux 來賓

建立開機環境的案例只需執行一次。使用新的 `THALA_TESTPILOT_TARGET` 可從頭建置。量測時保留相同 target。從 ARM64 Linux 執行 IPv4 和 IPv6 案例需要 KVM、Docker、tar 和 mke2fs。

```bash
"$tp" --root "$out" run thala --case prepare-arm-guest
"$tp" --root "$out" run thala --case test-ipv4 --case test-ipv6
```

- `prepare-arm-guest` 使用 repo 的 Ubuntu 版本、映像摘要、快照和 ci-release 的憑證鏈，從 [Dockerfile](thala_testpilot/probes/arm.Dockerfile) 建置來賓磁碟與 QEMU。可透過 `THALA_TESTPILOT_ARM_DISK_IMAGE` 和 `THALA_TESTPILOT_ARM_QEMU_IMAGE` 指定現有的建置映像與工具映像。可改用含有 kernel、initrd 和 check.ext4 的 `THALA_TESTPILOT_ARM_BOOT`。來賓以 [arm-init.sh](thala_testpilot/probes/arm-init.sh) 啟動。
- 每個案例將候選版的 Git 封存、Cargo 剛建出的測試程式與 ci-test 映像裝入暫存的唯讀磁碟。來賓的 Docker 使用獨立網路，不掛載主機的 Docker socket。IPv4 需要相容的 Linux ARM64 Docker CLI，可用 `THALA_TESTPILOT_ARM_DOCKER` 指定。IPv6 使用來賓內建的 CLI。核對[測試名稱](thala_testpilot/probes/network-tests.txt)、數目和正常關機訊號。IPv4 五項與 IPv6 一項分開計算。
- `prepare-x86-guest` 從 `THALA_TESTPILOT_X86_PACKAGES` 指向的目錄核對 [13 個 Ubuntu amd64 套件的 SHA-256](thala_testpilot/probes/x86-packages.sha256)，使用 dpkg-deb 和 cpio 建置核心與來賓檔案系統。套件只解開到暫存目錄。也可透過 `THALA_TESTPILOT_X86_BOOT` 指向已有 kernel.img 和 base.cpio 的目錄。
- `test-linux-x86-64` 需要 `THALA_TESTPILOT_X86_QEMU_IMAGE` 指向含 qemu-system-x86_64 的本機映像。交叉編譯沿用 Cargo linker、runner 及 cc 的目標環境變數。工作區執行 thala-domain、thala-store、thala-git，需完整 Linux 核心的[十三個目標](thala_testpilot/probes/x86-targets.txt) 各自使用隔離的虛擬機。再把同一批執行檔放入單一虛擬機重跑，逐一核對檔案摘要與測試計數。
- `test-locked-install` 直接執行既有的 amd64 容器相依套件驗收。需要獨立 buildx 時，同時設定 `THALA_TESTPILOT_BUILDX_CONFIG` 和 `THALA_TESTPILOT_BUILDX_BUILDER`。請使用專用且不含個人登入資訊的 Docker 設定。

## SQLite、記憶體與執行檔

| 案例 | 核對與記錄 |
| --- | --- |
| `compare-snapshot-authorization` | 兩版都要在撤銷讀取授權後拒絕讀取，恢復後取得同一份資料。包含兩個資料表、唯讀及可寫連線和六種設定。 |
| `compare-snapshot-starts` | 對相同的 30,000 筆觀測，各啟動九對單核及多核的獨立程序，在相同核心交錯執行。每次開啟新連線，逐次核對三次讀取的輸出摘要 |
| `compare-snapshot-readers` | 以 1、2、4、5 條共存連線讀取 30,000 筆觀測，主連線重讀六次。交錯量測兩版共 32 組，核對完整結果摘要、資料庫結構、經過時間與程序 CPU 時間。`first_ns` 只計第一筆 claim 的 facts，開啟連線與後續重讀另計。 |
| `test-snapshot-digests` | 核對摘要格式、snapshot 識別碼與內容、錯誤優先順序及完整 runtime 觀測測試。 |
| `test-runtime-readers` | 逐條檢查交易、授權、連線登記及重讀結果。 |
| `compare-snapshot-transactions` | 從相同的 30,000 筆觀測開始，在七種交易模式下交錯執行 82 次。每次核對重讀、資料庫結構、寫入筆數及完整性。首次讀取時間同樣另列在 `first_ns`。 |
| `compare-ledger-store` | 39 組帳本輸出與錯誤，再以 4 至 120 萬列交錯量測載入、取代與啟動。每次操作都還原同一份資料庫。 |
| `compare-shadow-export` | 沿用 `m5_shadow` 的測試資料建立流程，逐一比對三種資料量的邊界序號、標準輸出與錯誤輸出。最大的資料庫有 4,096 筆大型輸入，需要約 1 GiB 暫存空間。 |
| `measure-egress-heap` | 用 Valgrind Massif 量測 512 個 job 外連判定的配置尖峰，保留 `massif.out`、`massif.log` 和判定摘要。 |
| `measure-mappings` | 逐一跑空白程式、CLI 建置資訊與說明、tick 說明、兩組外連及 tick。每組三輪，`mappings.json` 分開保留 GNU time 的峰值 RSS 與每 4 毫秒從 Linux smaps 取得的最大樣本。短命令可能來不及取樣。 |
| `compare-symbols-native`、`compare-symbols-x86-64` | 以相同平台和符號設定獨立建置基準與候選。`changes.json` 為每支執行檔的位元組增減與符號名稱，依絕對差異排序。 |
| `measure-symbols` | 另建保留符號的七個執行檔，以 GNU nm 分組，將同名不同 JSON reader 的符號記在 `*.pairs`。`symbols.json` 的 `generic_symbols` 按首個 `::<` 之前的函式名稱分組，列出位元組合計、不同完整名稱數與前綴。這些數字只用來找出重複例化較多的函式。同名不保證機器碼相同，正式大小以 `compare-release-native` 為準。 |

## 領域規則

`compare-ship-paths` 先比對 1,537 行結果和摘要，再將兩版固定在相同 CPU 上交替執行。父節點和衝突區段各有四種規模，另核對正序、重複、打散、依檔名分組與每段不同檔名的修改。每輪都計算在 `samples.json`。

下列案例從待測 checkout 取出私有函式，與量測程式一起在暫存目錄編譯。參考算法用於驗證輸出，和指定 git 基準的兩版比較分開記錄。沒有對應的函式時，案例會失敗。每個案例的 `metrics.json` 保存取用原始碼的摘要、時鐘類別與各種輸入的每次耗時。

- `measure-running-jobs` 核對 8,192 組輸入中各 stage 的第一個執行中 job，記錄經過時間。
- `measure-child-outputs` 核對 4,096 張父子關係圖、131,072 次產出查找。
- `measure-candidate-sources` 核對 4,096 組 candidate 來源、選擇和次序。
- `measure-selector-reviews` 核對 8,192 組審查條件。此案例與前兩項使用 Linux 執行緒 CPU 時鐘。
- `measure-dispatch-balance` 核對 8,192 組派工預算與預留排除條件，再以空帳本、短帳本及 12,000 筆長帳本比較八種組合。

## 用量、限流及 Linux 程序

| 案例 | 核對與記錄 |
| --- | --- |
| `compare-review-order` | 取出兩版的排序與每個身分的最新一筆判斷。以 8,192 組缺序號與重複鍵的 evidence 比對次序。 |
| `measure-snapshot-encoding` | 逐位元組核對 6,000 筆探索與 24,000 筆額度的 JSON。對同一版的一般編碼與專用編碼，分別測試配置、重用緩衝區的時間。 |
| `compare-dispatch-cache` | 使用兩版各自的 M3 fixture 重讀 claim 與派工，核對工作數、帳本、觀測序號和摘要。四種歷史長度及操作組合各用六種快取設定交錯八輪，記錄總時間與 p50、p99。 |
| `measure-statement-cache` | 同一版本比較 SQLite 預設與 6 種預備陳述式容量。以 7 種順序重讀 18,816 次，分開記錄唯讀連線、可寫連線及持寫鎖時的觀測。每次均比對結果和資料庫結構。 |
| `compare-model-evidence`、`compare-model-performance` | 取出兩版的模型查詢，比對 8,192 組 evidence 與 4,096 組統計的結果、順序與錯誤，含 752 組錯誤。再以九種資料分布交錯執行 120 次計時。 |
| `compare-usage-cost` | 比較十二組用量、單價與預留順序。240 次計時逐次核對總金額、估計與缺價筆數。記下經過時間 `ns` 和執行緒 CPU 時間 `cpu_ns`。 |
| `compare-raw-usage` | 以固定種子比較 3,072 組建置及審查紀錄，含七種錯誤。另對七種資料量各跑九輪，包含 30 萬行進度、8 MiB 單行及連續兩個長結果。 |
| `compare-provider-history` | 核對 326 組 provider 清單、完整呼叫、時間與費用邊界和錯誤。另以不同筆數、模型名稱長度、月初和最近一小時等條件交錯量測 30 組。 |
| `compare-provider-throttle` | 分別依兩版限流函式的介面傳入迭代器或複製後的切片，核對 65,536 組成功事件、429、冷卻與時鐘邊界。另計時五種事件數與順序。 |
| `compare-connection-names` | 取出兩版 TCP 與 UDP 名稱關聯函式，核對 16,384 組借用與移交資料的結果，再以執行緒 CPU 時鐘比較十一組輸入。 |
| `test-install-host` | 安裝時的服務停用、恢復、程序身分與啟動時間檢查。 |
| `compare-installer-processes` | 兩版在同一個 Linux CPU 上交錯執行 8 對，每次清查 32 輪。逐輪檢查測試程序本身的啟動時間、身分與命令列，報告保留耗時與筆數。 |
| `compare-process-start` | 用 `strace -y` 記錄 201 次程序查詢的檔名和描述元，確認候選版省去額外的 statx。兩版限定相同 CPU 各執行十輪，每輪 160,000 次查詢。 |

## 同核對照與編譯設定

- `compare-egress-pinned` 以同一份輸入跑三輪外連判定，從可用 CPU 的頭、中、尾各取一個。每輪兩版綁定同一個 CPU，重複選到的 CPU 會依序執行。三輪各自驗證標準輸出、錯誤輸出、輸入與 SQLite 判定內容，資料庫要通過完整性檢查。每輪的順序會交錯，輸出量大，建議單獨執行。
- `compare-egress-frequent-pinned` 對 8,192 筆 host 事件採用相同的三輪同核對照。每輪都核對兩版各自的輸入、輸出及資料庫判定。
- `compare-trial-cli` 比較 27 條試跑路徑的兩種說明語法、全域 `--config` 與無效選項。暖機後每條指令交錯量測兩版各 7 輪，共 1,512 筆，逐次核對結束狀態、標準輸出及錯誤訊息。
- `compare-startup` 先暖機，再對七種命令各交錯執行兩版 51 次。建置資訊與 release manifest 先各自核對來源樹或執行檔摘要，再比較固定欄位和結束狀態。一般命令和錯誤命令都逐位元組比對輸出。
- `compare-linkers` 比較預設 linker、工具鏈附帶的 LLD、LLD 加 `--icf=safe`。`compare-linkers-merge` 會增加 LLVM 的 `-enable-merge-functions` 後再測同一組連結設定。使用下列建置設定案例相同的 CLI、外連判定和七檔量測。
- `compare-profiles-code`、`compare-profiles-combined` 與 `compare-profiles-cold` 會以三種設定各建出七個執行檔。每組先核對 CLI、建置資訊及 manifest，再以六個排列各跑兩組外連判定。設定只經由 Cargo 的 `--config` 套用在各自的暫存建置，詳細設定、七檔大小與逐次紀錄在 `profiles.json` 及 `samples.json`。這裡的 `cold` 是調整編譯時的大小最佳化，與清空快取重建的計時分開。
- 上述各項使用 [meter.c](thala_testpilot/probes/meter.c) 和系統的 `cc`。其中 `ns` 從 fork 前計到 wait4 回收子程序，CPU 秒數與 RSS 只計該子程序。執行命令的外層時間另列於 `commands.jsonl`。

## 稽核與目錄量測

- `test-historical-assertions` 執行既有的 `m5_chd12`，檢查 M1 至 M4 測試與變更清單。需要完整的 Git 歷史。
- `compare-skill-directory` 從兩版的 skill 掃描程式擷取讀取和排序邏輯。核對不存在的目錄、0 至 16,384 筆的路徑順序、非 UTF-8 名稱及兩種 Unicode 組字方式。暖機後各跑 15 輪，共 150 筆。
- `test-fixture-main` 核對記憶體副本的 schema、併發開啟與寫入隔離、稽核，以及比對 JSON 與 SQLite 的測試。
- `test-installer-probes` 在獨立暫存目錄複製候選版，先跑第 25 秒重啟、完整 30 秒和最後一次探測。另把觀察窗改短為 29 秒、略過最後一次探測，各自確認失敗的測試名稱、通過數和退出碼。測試結束即刪除該目錄。
- `test-directory-inputs` 在 Linux 以暫存資料核對 daemon 的目錄掃描、憑證來源與啟動輸入。需要 root 的測試保留原本的獨立驗證流程。
- `test-daemon-services` 在 Linux 執行 daemon 的 GitHub、容器、操作紀錄與試營運準備測試。各項自行開啟資料庫，原有的空白或損壞資料庫情境仍使用各自的初始狀態。
- `test-facts-fixtures` 執行 store 組裝 facts、runtime 觀測及寫入交易的三個完整測試目標。每次取得獨立的記憶體連線，保留資料損壞、交易回滾和多連線的檢查。
- `test-scheduling-fixtures` 分開核對 store 與 daemon 的同名並行派工測試。含調度策略與授權還原，store 50 項、daemon 9 項，另有 1 項維持原有忽略設定。
- `test-lease-fixtures` 核對 UID 租約的 90 項與 M5 store 的 124 項測試，含完整初始化和每條連線稽核。
- `test-memory-fixtures` 執行使用空白 main 副本的隔離、保留、派工、寫入轉換及往返測試，分開核對三組通過數。
- `compare-fixture-threads` 用 1、4、10 個執行緒各開啟 8 個獨立資料庫。兩個版本各跑四輪，逐次核對外鍵、相同主鍵寫入與兩筆稽核。以 `total_changes()` 區分新連線是否執行了 migration，將次數及時間記在 `samples.json`。基準版若沒有 `open_fixture_in_memory`，則使用該版的 `open_in_memory`。
- `probe-fixture-triggers` 在獨立副本比較一般安裝、交易內安裝與複製 TEMP 後再檢查三種方法。核對每個稽核觸發器的順序、名稱及內容，寫入 dispatch gate，檢查稽核與回滾。`fixtures.json` 記錄 TEMP 結構版本，`samples.json` 記錄每種方法各九輪 CPU 時間。
- `measure-statement-inventory` 使用與 `compare-dispatch-cache` 相同的六種容量與測試資料。在派送及重讀結束時計算每條 SQLite 預備陳述式的用量，與整條連線的用量核對。`statements.json` 保存查詢、位元組數、p50、p99 與結果摘要。

## 核對預設忽略的測試

使用 `measure-workspace-cpu` 找出耗用 CPU 最多的測試執行檔。它以 GNU time 作為 Cargo 的本機 runner，進入各測試前移除該 runner，讓內部啟動的 Cargo 沿用原設定。照常執行測試 gate，核對每次啟動的檔名、次數和各目標的測試及忽略清單。`executables.json` 依使用者與系統 CPU 時間合計排序，時間單位為秒，峰值 RSS 單位為 KiB。不同目標同時執行，實際時間和峰值不可相加。文件測試仍須通過，沒有獨立的 runner 計時。即使 gate 失敗也保留已有的 `executables.time` 原始紀錄。此案例用於診斷，正式總耗時使用未加計時程序的 gate。

`test-workspace-inventory` 在候選版執行完整測試 gate，保存實際執行目標與 `--ignored --list` 的清單。也可用 `compare-test-inventory` 的候選版清單。用同一候選版和相同的外掛 wheel 收集下列結果，把各次執行所用的 `--root` 以冒號連接成 `THALA_TESTPILOT_REPORTS`。

- `root-ci`、`root-layout`、`root-rc`、`root-more`。依執行檔核對重複名稱。CLI 安裝的描述元限制測試由同一目標的父案例啟動子程序。
- `test-ipv4`、`test-ipv6`、`docker-images`、`docker-wp14`、`test-locked-install`、`test-t0`。
- `compare-snapshot-tick` 或 `measure-snapshot-tick`。只採計候選版。

執行 `"$tp" --root "$summary" run thala --case report-ignored`。環境變數和輸出目錄的設法同下節。`artifacts/report-ignored/run/RESULTS.md` 每個目標和名稱只列一次，`manifest.json` 保留來源與狀態，`sources/` 可重播。任何輸入案例失敗，或任一忽略項目失敗或缺少紀錄，核對都會失敗。另行執行的 WP14b、WP14c 不計入這份清單。

## 產生效能報告

先在欲核對的候選版執行 `bash testpilot/verify.sh`。使用安裝好的同一份 wheel，為每批量測指定新的輸出目錄。在前述安裝與驗證設定的 `tp`、`out` 下執行。

```bash
results=$(mktemp -d "$out/measurements.XXXXXXXX")
summary=$(mktemp -d "$out/summary.XXXXXXXX")
"$tp" --root "$results" run thala --case compare-release-native --case compare-snapshot-tick
THALA_TESTPILOT_REPORTS="$results" "$tp" --root "$summary" run thala --case report-performance
```

`THALA_TESTPILOT_REPORTS` 可列出以冒號分隔的多個量測目錄。彙整時指定同一個 checkout 與 `THALA_TESTPILOT_BASE`。每個步驟開始及結束時都核對 commit 和來源樹。若切換版本，該步驟失敗。若有已暫存、未暫存或未追蹤的檔案，仍可做開發測試，但 `checkout_clean` 為 `false` 的量測不能納入正式報告。舊封存資料缺少這個欄位時沿用原檢查。報告拒絕來源有異動、不同的 Core 或 plugin、尚未結束、重複輪次和缺少配對的資料。各案例通過與否都會列出。若來源有失敗，仍產生報告並讓報告案例回報失敗。只有通過的成對量測納入倍率。尚未進入步驟就失敗的案例會標示無法核對版本。

### 核對同版實等與快速測試

用 `measure-github-backoff` 重跑 403 快速版並取得分段時間。結果中的 `phase_ns` 保留 14 段耗時，`monitor_p95_ns` 依次列出基準及三次 403 後的 p95，單位都是奈秒。四組各以 100 條新連線取樣。各段 p95 不超過基準的 2 倍，或低於 40 毫秒才通過。漏掉一段或先後順序改變也會失敗。

`report-test-clocks` 讀取同一個 commit、來源樹及外掛產生的測試結果。每組都須同時提供系統時間與快速版。Rust 另核對目標、每個通過的測試名稱及重複次數，Python RC 核對回歸數量。可只比較一組，也可合併 403、SQLite 爭鎖、替換安裝、關機與 RC 五組。任何來源失敗、缺少對照或內容不同都無法通過。

```bash
wall=$(mktemp -d "$out/wall.XXXXXXXX")
fast=$(mktemp -d "$out/fast.XXXXXXXX")
"$tp" --root "$wall" run thala --case test-github-backoff-wall
"$tp" --root "$fast" run thala --case test-github-backoff-deadline --repeat 5
THALA_TESTPILOT_REPORTS="$wall:$fast" "$tp" --root "$summary" run thala --case report-test-clocks
```

在 `artifacts/report-test-clocks/run/RESULTS.md` 查看各組輪數、中位數和倍率。命令耗時包括建置，Rust 測試時間取自各目標的測試摘要。兩者各自比較，不混入跨版本的目標倍率。原始數值與核對使用的檔案列在 `manifest.json`。

### 讀取及重播效能報告

在 `plugins/thala/reports/<執行識別>/artifacts/report-performance/run/` 讀取 `RESULTS.md` 與 `manifest.json`。前者分工作量列出兩版中位數、樣本組數與目標，後者保存版本、逐輪結果、讀取檔案的 SHA-256 及計算值。執行檔比較採七檔合計，測試採完整 test gate，tick 的重讀和全程分開。每批操作的時間含該案例設定的重複次數。量測目標未達會在表內標示。

同目錄的 `sources/` 只收錄生成報告所讀取的檔案，每份都可依 `manifest.json` 核對 SHA-256。彙整後可直接把 `THALA_TESTPILOT_REPORTS` 設為這個 `sources/` 目錄，在相同的候選版執行 `report-performance` 重建相同報告。原始完整命令、建置及失敗日誌仍留在各自的 Core 執行目錄。報告另外列出通過測試的數目和各命令耗時，保留每輪失敗。
