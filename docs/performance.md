# 效能量測

以相同機器、Rust 工具鏈、CPU 配置及資料比較兩個版本。以下為 Linux 本機方法，使用合成資料，不需要登入或連線到正式服務。每個版本至少跑三次，取中位數，分開報告各項工作。單一指令的倍率無法代表所有 daemon 工作。

## TestPilot

[案例與執行方式](../testpilot/README.md) 使用 TestPilot Core 1.0.0 的 SDK 2.0。每個案例都會記下這次使用的 git 版本和來源樹。執行檔、資料準備、被量測的操作各有獨立紀錄。要重現測試時間，選 `gate-test`，GitHub 403 退避、R105-F6 寫鎖、C9、替換安裝、關機確認與 RC 外連判定的期限採下述測試時鐘，其餘逾時仍使用原本設定。要比較執行時間與記憶體，可先選 `measure-egress-dense`、`measure-egress-evidence` 和 `measure-snapshot-tick`。

要從 TestPilot 原始紀錄產生統計，見[產生效能報告](../testpilot/README.md#產生效能報告)。使用已安裝的 plugin，輸入同一候選版、同一基準和同一份 wheel 的結果。各工作量獨立判定，失敗輪次一併列出。測試欄同時列出包含建置的全程時間，以及 Rust 測試框架回報耗時最長的目標。

工作量要分開判讀。例如相同的帳本查詢在舊紀錄多、budget 少時與相反分布的成本不同。TestPilot 的 `probe-ledger-joins` 保存十二種查詢的執行計畫與輸出比對，含大量 budget 配上空帳本或極少分錄的情境，`compare-dispatch-inputs` 在兩個版本核對產品實際的派送輸入。`compare-worker-history` 將資料準備排除於每次計時之外，使用同一個 CPU 比對新增和重讀。

## 測試

比較主機與容器的安裝測試時，在兩個環境分別選 `--case probe-process-scope --case test-installer-clock --case test-installer-process-clock --repeat 3`。安裝程式逐次清查可見的程序。案例核對 `/proc/self` 和目前 PID，並記錄 PID namespace、當下可見程序數與 CPU 清單，不擷取其他程序的命令列。使用獨立 PID namespace 時也要在該環境內掛載 procfs。一般測試與隔離測試各自報告，保留所有檢查。

使用副碟建置時，先以 [`measure-build-storage`](../testpilot/README.md) 核對 Cargo 與測試暫存所在裝置。切換磁碟後，另以 `measure-jpv8-phases` 檢查寫鎖和提交耗時，再比較測試時間。

`test-fixture-cleanup` 在專用暫存目錄執行四項回歸，涵蓋技能快取、掛載、release 與 Dockerfile 生成的唯讀目錄。四項都要通過，連結指向的外部檔案和目錄權限必須保持原狀，結束時 `remaining` 必須是零。請以一般帳號執行，root 可以刪除唯讀目錄中的檔案。

先在候選版安裝 plugin。設定 `THALA_TESTPILOT_REPO` 指向待測目錄，兩版各自沿用該目錄的 Cargo target。TestPilot 為每個案例建立拋棄式 HOME。第一次可能含建置，之後沿用建置結果。若要比較三輪熱建置，先用相同設定跑過一次。

```bash
umask 022
bash testpilot/verify.sh
tp="$PWD/target/testpilot/venv/bin/testpilot"
out="$PWD/target/testpilot"
export THALA_TESTPILOT_REPO="$PWD"
export CARGO_BUILD_JOBS=10 RUST_TEST_THREADS=4 PROPTEST_CASES=512
unset THALA_TEST_SKIP_WALL_CLOCK THALA_TESTPILOT_TARGET
"$tp" --root "$out" run thala --case gate-test --repeat 3
```

測試建置省略 DWARF 和符號表，開啟 SQLite、rusqlite、serde_json、store 與 domain 的編譯最佳化。測試斷言、溢位檢查、案例數及逾時條件維持原設定。若要在測試失敗時查看帶函式名稱與行號的堆疊，可用 `CARGO_PROFILE_TEST_STRIP=none CARGO_PROFILE_TEST_DEBUG=2 RUST_BACKTRACE=1 cargo test` 重新建置。

`compare-sqlite-counters` 在兩個新目錄各自建置 thala-testkit 的函式庫測試，分別指定 SQLite 的 `SQLITE_DEFAULT_MEMSTATUS` 為 1 和 0，並檢查靜態程式庫。使用 1、4 和 10 個執行緒，每組交錯執行四輪。每次均核對測試名稱、次數和忽略狀態，計時與記憶體記在 `samples.json`。

在本 repo 內建置時，隨附 SQLite 預設採 `SQLITE_DEFAULT_MEMSTATUS=0`。各監控執行緒仍各自開啟唯讀連線，各自持有維護鎖，配置與釋放時省去更新全域記憶體統計的互斥鎖。Thala 沒有使用 SQLite 的全域記憶體用量、峰值、全域狀態或軟硬 heap limit 介面。這些 SQLite 介面在這個設定下不生效。原本的單連線 `sqlite3_db_release_memory` 保留。若要對照原建置，可在呼叫 Cargo 時設定 `LIBSQLITE3_FLAGS=-DSQLITE_DEFAULT_MEMSTATUS=1`，外部提供的選項優先。

`probe-sqlite-memory` 檢查預設編譯選項，以兩條正式連線驗證在唯讀游標讀到一半時，寫入端提交更新與新資料。讀取端歸還閒置頁面後，原本的游標仍必須看到先前的資料，後續查詢須看見更新，唯讀連線也必須繼續拒絕寫入。

`test-install-lock-churn` 在 Linux 暫存目錄建立 192 個無關檔案鎖，再持有安裝要檢查的鎖。
另一執行緒反覆釋放及重新取得其中 96 個無關鎖。512 次探測都應回報正確的持有者，
加鎖前與解鎖後應為空。若探測漏失，會以同一程序的 `fdinfo` 確認鎖仍在，
另記立即重查的結果。第一次漏失即算失敗。報告只保留計數，含每次探測及漏失時的清單讀取次數分布。
安裝仍只讀取 `/proc/locks`。未命中時若相鄰兩份清單完全相同，短於一頁的清單即可停止，達一頁時至少讀取四次。持續變動時最多讀取八次。
這能降低分段讀取時其他鎖消失導致的漏失，無法保證取得同一瞬間的全系統鎖清單。

有兩份分開完成的測試清單時，用 `compare-test-coverage` 逐項核對測試名稱、執行次數與忽略狀態。只採用成功實跑的來源，舊清單僅用於覆蓋範圍核對。兩版一起執行及計時仍用 `compare-test-inventory`。輸入方式見 [TestPilot 說明](../testpilot/README.md)。

用 `measure-jpv8-phases` 拆解同一個 p99 樣本中的兩筆寫入交易。Core 先在第一筆核對是否要關閉舊 runtime 的 down gate，再執行派工交易。兩者都先取得寫鎖。鎖等待時間與提交時間分開報告，取樣階段不輸出紀錄。若未達 JPV8 門檻，仍保留所有已完成的批次，並回報失敗。

用 `test-periodic-discovery` 單獨執行 `wp5_periodic` 整組。當單一工具停滯時，仍須確認其他工具能更新，整批成功時間未被提前更新，並在原有期限內留下錯誤紀錄。

用 `measure-workspace-cpu` 逐一記錄完整測試中各執行檔的耗時、CPU 與記憶體。多個 gate 同時壓測時，可分開用 `test-jpv8`、`test-core-restart` 和 `test-install-lock-writers` 核對派工 p99、快速重啟告警和鎖的持有者，再重跑完整測試。

`test-workspace-inventory` 保存候選版的完整測試與忽略清單。用 [TestPilot 核對預設忽略的測試](../testpilot/README.md#核對預設忽略的測試) 連結 root、來賓和容器的額外執行紀錄。缺項和失敗均會讓核對失敗。

若要找出 daemon 函式庫內較久的測試，另跑 [TestPilot](../testpilot/README.md) 的 `measure-daemon-intervals`。它會將測試改成單執行緒逐一完成，時間不併入完整測試的並行測量。另以 `measure-daemon-memory` 區分函式庫測試程序的 Linux 記憶體峰值與 Cargo 報告裡含子程序的峰值。

若要比較預設併發，先執行 `unset RUST_TEST_THREADS`，兩個版本都沿用此環境。

測試 gate 的子行程會遮蔽群組與其他使用者的寫入權限，保留呼叫端更嚴格的 umask。直接執行 Cargo 時，沿用上述的 `umask 022`，讓暫存目錄符合權限案例的前提。

Linux 的 daemon 測試建立暫存 repo 時，若 Git 初始化的設定檔只有 core 區段，會一次寫入測試帳號、停用自動清理與背景維護的固定值。已有 repo 或不同模板仍交給 Git 設定。用 TestPilot 的 `test-repo-fixture` 核對設定檔位元組和既有鍵的更新。

報表、試跑 gate、drain、plan 審查、隔離暫停與 daemon 限流、判斷及取樣的磁碟測試以本版 `open_path` 建立起始資料庫。在 WAL checkpoint 完成並關閉連線後，才讀取空白資料庫的位元組。每個測試在自己的暫存目錄以排他方式建立新檔，寫入並同步後仍經過 `open_path`，各自取得維護鎖、WAL 和 TEMP 稽核觸發器。`test-report-jobs` 比對全新和複製的資料庫設定、稽核成對紀錄與寫入隔離。`test-daemon-fixtures` 一併執行這項核對和受影響的 daemon 測試。`test-trial-gate` 保留完整 CLI 與 SQLite 爭鎖測試。migration 和復原案例仍從原本指定的起點執行。可用 `test-daemon-seeds` 驗證 drain、plan 審查及隔離暫停的 50 項測試。

使用 `test-daemon-services` 驗證 GitHub、容器、操作紀錄與試營運準備。需要完整 schema 的部分測試從空白範本複製，仍逐連線建立稽核觸發器。

組裝 facts、runtime 觀測及寫入交易的記憶體資料庫由 `test-facts-fixtures` 驗證。這三個目標中適用的初始化流程維持獨立資料庫，M1 至 M4 受保護的測試保留原有呼叫。比對 JSON 和 SQLite 兩條路徑的記憶體測試，以及 store 共用的 `seeded`、`seeded_m3`、`seeded_m3_with_planner`，會複製已完成 migration 的空白 main。隔離、保留、派工、寫入轉換與往返測試也在各自的共用設定採用此方式，可用 `test-memory-fixtures` 核對。UID 租約和 M5 store 的部分測試也使用空白副本。新庫結構、可寫開啟入口、需要 root 的租約測試與受歷史斷言保護的測試仍用原始設定，可用 `test-lease-fixtures` 和 `test-historical-assertions` 核對。調度策略、並行派工與授權還原的測試也採用同一種獨立副本。可用 `test-scheduling-fixtures` 核對交易與授權的結果。每個案例都會在自己的連線執行種子 SQL 或建立指定的 claim 和 budget。直接驗證 migration 的測試仍從空白資料庫開始。範本與各案例都經過同一個開啟流程，連線設定、TEMP 稽核觸發器及後續寫入彼此獨立。同一程序內，各執行緒依序完成空白副本與 TEMP 觸發器的初始化，取回連線後即可平行執行。若鎖中毒或複製失敗，該案例仍執行完整 migration。TestPilot 的 `test-store` 執行完整 store 測試，`test-fixture-main` 核對併發初始化、稽核及兩條路徑，`compare-fixture-threads` 交錯比較兩版的開啟成本與重做 migration 的次數。

`test-cleanup-flow` 只選取完整的 `s17f_6_cleanup_zero_after_real_claim_close`，讓 daemon 與 Core 執行建置、審查、gate 和工作目錄清理。仍須在第一次執行單元測試 gate 時留下已採納的通過證據。可使用 TestPilot 的 `--repeat` 逐輪保存結果。

`test-harvest-recovery` 執行 K6 兩個收取中斷案例。重啟 daemon 後，Core 仍須完成收取並寫入唯一的結果。若 daemon 先於測試讀回結果就要清理，會在記錄 Deleted 前暫停。測試讀到暫停標記時要求 terminal 已收取，工作目錄及 Git 登記仍存在。原有的 claim 結案與清理檢查照常執行。

F-CT7 啟動時，daemon 可能早於 Core 回報就緒。測試等候首次發布 `core-runtime.json`，逾時或內容損壞仍會失敗。已觀測到 PID 的 F-C8C2 不等待替代程序。

容器 F-C8C2 沿用 F-CT7 的暫停方式，確認仍是觀測到的 Core，再取得 SQLite 寫入鎖並暫停該程序。釋放寫入鎖之後才呼叫 drain，讓寫入 terminal、重建與收取維持原有順序。

F-CHD12 依輸入順序驗證所有原始碼，包含未被引用的檔案。走訪測試時逐檔解析，遇到相同路徑及模組的引用則重用已收集的測試內容，逐次保留各自的條件。可執行 `cargo test -p thala-store --test m5_chd12 -- --test-threads=1 --nocapture`，以同一份候選原始碼比對每行診斷、基準與候選案例數、重新命名和欄位證明。

4 個驗證 release 探測次數的案例各自啟動同一份測試執行檔，以 `--exact` 執行自身，並確認子行程恰好通過 1 例。這樣可避免其他案例在 fork 時繼承尚未關閉的寫入描述元。原本注入一次 `ETXTBSY`、探測三次的斷言仍須通過。

R105-F6 的 `test-stall-deadline` 仍由另一條 SQLite 連線持有 `BEGIN IMMEDIATE` 寫鎖。原有的 busy handler 必須真的等到 SQLite 回傳鎖競爭，才將這個測試執行緒的重試時鐘移到 119,999 毫秒。下一次寫入又遇到鎖時才移到 120 秒。過早放棄或多重試一次都會失敗。兩次嘗試都保留版本讀取及實際 SQLite 錯誤，並檢查爭鎖期間的觀測時間未變、派工仍開放，解鎖後下一輪已寫入新觀測。

`test-stall-wall` 以系統單調時鐘跑同一案例，另要求實際經過至少 120 秒。`test-trial-gate` 執行整個目標。測試時鐘只在 `test-support` 中提供，離開指定的 tick 就清除。

C9 跨程序測試預設以 `test-installer-process-clock` 逐次回覆第 9 步的等待要求。安裝子程序沿用實際探測與 journal，每次請求須為 100 毫秒。父程序在第 250 或 300 次回覆前確認尚未移除舊資料，再寫入存活的 writer PID，下一次探測必須回報 `WriterCanRestart`。無 writer 時須恰好 300 次等待，接著到達第 12 步才會遇到測試預設的安裝失敗。以 `test-installer-process` 實等第 25 秒重啟與完整 30 秒，最後一次探測的額外邊界測試在兩種模式都由父程序控制。以 `report-test-clocks` 核對兩組測試名稱及耗時。

2026-12-29 的 owner 裁決允許在維持 F-C9-19 目的且能測紅時縮短實等。F-CHD12 登記的變動限於 `c9_engine_process_entry`、`c9_restart_check_window_uses_adapter_period_other_process` 和 `c9_restart_check_window_observes_full_thirty_seconds` 三個既有測試。測試收集條件不變。用 `test-installer-probes` 驗證 29 秒提早完成會使完整觀察及最後一次探測失敗，只略過終點探測則只會使最後一次探測失敗。用 `test-historical-assertions` 核對既有測試的完整變更紀錄。

owner 已於 2026-12-30 追認 R105-F6 資料庫寫鎖、替換安裝、關機確認與 RC 外連判定四組測試以測試時鐘縮短等待。四組都保留實等案例 `test-stall-wall`、`test-installer-wall`、`test-shutdown-wall`、`test-regressions-rc-wall`，發版前必須與 `test-github-backoff-wall`、`test-installer-process` 一併執行。

僅在 test-support 的安裝測試資料讀取端，若剛開啟的 `writer.json` 沒有任何位元組，等 1 毫秒後從同一個已核對的檔案再讀一次。`test-installer-pid` 驗證寫入完成、仍空白、格式錯誤、路徑遭替換與符號連結的行為。

替換安裝的六個單元測試在第 9 步仍逐次檢查舊服務能否重啟。每次等待須為 100 毫秒，成功路徑、程序標記、正式替換與停用紀錄復原各合計 30 秒，第十步故障續跑與退役紀錄復原各合計 60 秒。標記測試仍建立兩個實際程序，確認只停止帶有指定標記的那個。只有這六個測試的執行緒會累計要求的時長，其他步驟沿用原始時鐘。TestPilot 的 `test-installer-clock` 與 `test-installer-wall` 跑相同六例，後者由 Cargo 在編譯單元測試時選定系統時間並驗證耗時下限。比較時以 Rust 測試摘要區分執行和重編譯時間。`test-daemon-lib` 包含第 9 步即時注入，`test-installer-process` 仍在第 25 秒啟動程序並另外核對完整 30 秒的觀察窗。

`test-wp14d-r4` 執行七項升級與回退腳本測試。模擬 Docker 只有在輸出映像標籤或改動檔案時才載入相應模組，每次命令都啟動獨立程序，仍核對第一行結論、結束碼、復原狀態和診斷訊息。

`test-shutdown-clock` 在關機未確認的測試中只推進該次移除所在測試執行緒的時鐘。移除流程每 100 毫秒輪詢一次，到第 30 秒時拒絕移除。測試逐項核對 300 次程序探測、600 次系統和使用者服務探測、保留檔案的內容及尚未寫入移除意圖。`test-shutdown-wall` 在同一個案例用系統時間驗證至少等滿 30 秒。其他關機測試繼續使用真實時間。`test-wp14d-r3` 在整合測試中直接載入安裝模組，沿用正式函式庫的探測介面。這也會執行該模組的 PID 檔案測試，預期 27 項通過、3 項維持預設忽略。

TestPilot 的 `test-release-restore` 執行整個 release 測試目標。各案例使用獨立的暫存目錄、資料庫和 Core，持有共用讀鎖。需要全域 monitor 狀態或跨程序檔案描述元的案例持有獨占寫鎖。`test-release-fixtures` 單獨啟動測試程序，在第一份資料庫仍開啟時準備第二份，並驗證讀寫雙向排斥。F-REL34(a) 的兩個入口仍照原順序各實等至少 30 秒，保留讀取程序持有的維護鎖，比對還原前的檔案識別碼、資料庫和 WAL 內容，再驗證解鎖後的還原結果。

在 Linux 另開 session 的程序樹測試清理時，整組只送一次 SIGKILL，等待同一 session 和程序群組內的存活成員退出，最多兩秒。主程序仍由持有 Child 的測試回收。TestPilot 的 `test-isolated-group` 核對退出與回收順序，`test-process-tree` 連同 Skill 測試驗證。僅建立程序群組的 Skill 測試仍沿用自己的期限。

Linux 測試會以同一支可執行檔單獨執行 `m5_p8a_r83_held_probe_socket_blocks_port_reuse_until_released`，避免其他案例在 fork 時繼承 socket。釋放前仍需拒絕綁定，釋放後立即綁回，沒有重試。兩個並行派工案例先用 `open_path` 在新副本啟用 WAL。工作執行緒各自開啟連線，在原同步點同時開始交易，仍須各有一個成功和一個因容量拒絕的結果。可用 `cargo test -p thala-store --test m6_shared_quota --test m6_dispatch_guard_line` 核對。

TestPilot 的 root 驗證使用 Cargo 回報的測試執行檔。`root-layout` 保留所有目標以尋找同名測試。CI、RC 及其餘清單能先確定目標時，只要求 Cargo 建置清單中的目標，仍根據實際執行檔列舉忽略項目。

測試 gate 先讓 Cargo 建置，依回報的測試目標分批交回 Cargo。慢測試清單與完整測試中另外 13 個耗時較長的目標各自排成一批。先啟動離線腳本和跨程序等待，讓函式庫開頭的 JPV8 在磁碟寫入較少時量測。清單中的 `m5_trial_gate` 延後幾批，仍在一般批次之前啟動。`github_refresh` 等其他批次全部結束才單獨執行，以減少並行工作對監控延遲的影響。`m6_agy_quota`、`trust` 與 `wp5_periodic` 各有約十秒的等待，排在一般批次之前，以免拖長收尾。清單只影響排程，實際建置清單決定要執行的目標，重複出現的名稱只需分派一次。Linux 同時執行的批數取可用 CPU 數的五分之三，無條件捨去，上限 12 批。未設定 `RUST_TEST_THREADS` 時，`--lib` 批次內最多使用 10 個執行緒，單獨的 `release` 批次最多 6 個，`github_refresh` 批次最多 2 個，錯開三組監控量測的 job 啟動。其餘批次最多 3 個，且均不超過可同時執行的批數。已指定的執行緒數維持原值。每批保留 `--no-fail-fast`，所有批次完成後才回報結果。指定 `RUST_TEST_THREADS=1`、核心不足或非 Linux 時由 Cargo 一次執行。Linux CI 依原有順序對 workspace 和 daemon test-support 各使用一次這個流程，並把測試框架的輸出格式傳給每批測試。預設忽略的 root 測試另依 CI 執行。跨平台編譯檢查不代表原生 Windows 測試。

Linux 有 8 個以上可用核心時，`bash scripts/gates.sh . all` 可同時執行各個 gate。Cargo 仍負責協調同一建置目錄的存取。Python 的六組測試各自在隔離的 HOME 執行，沿用原有探索條件與每組的 900 秒期限。輸出依既有順序排列，任何一組失敗都會使整體失敗。需要逐一執行時，可指定 `RUST_TEST_THREADS=1`。

離線故障測試中直接指定 Python 路徑且只用標準函式庫的模擬指令使用 `-ISB`。每次仍啟動獨立程序，沿用原始參數與檔案，隔離套件搜尋路徑，省去載入 site 與寫入 bytecode。用 `python3 -m pytest tests/test_workspace_gate.py` 核對核心數、循序執行、案例清單與失敗回報。請在已安裝專案測試相依套件的環境執行。

用 `measure-fault-exec` 追蹤 Linux 上整套離線故障測試。使用 Linux perf 的 `PERF_RECORD_COMM exec` 事件，僅記錄測試程序及子程序，保留 SIGSTOP 的程序狀態。相同核心程序名稱合併，名稱可能截短，不含 shell 內建命令。先用兩次接續的 exec 確認支援，遺失事件或測試失敗均不通過。原始 perf 資料隨暫存目錄清除。效能報告採用未追蹤時的計時。

離線故障測試的模擬 Docker 與 thala-ctl 仍為獨立程序。若 Python 提供相容的 JSON 加速器，就以標準預設值直接讀寫測試資料。格式錯誤及未提供加速器的環境交給標準 json 模組。用 `test-regressions-fault-gate` 驗證輸出、結束碼、呼叫紀錄及錯誤位置，用 `measure-fault-exec` 確認程序數與成本。

離線故障與 RC 測試在 Linux 有至少 8 個可用核心時，由 `scripts/run_regressions.py` 預設以 unittest 類別分組，同時執行的組數為可用 CPU 數的一半，無條件捨去且最多 8 組。依方法數估計每組耗時，另將宣告 `SCENARIOS` 的類別乘上情境數，優先啟動耗時較長的類別。故障回歸的 `LostJobsMeasurementTests` 每個方法都建立獨立目錄和資料庫，明確設定 `PARALLEL_METHODS` 才按方法分組。子類別不繼承分組設定，各方法內十個情境的順序保持不變。每組有獨立的暫存 HOME，依原順序執行該組所有案例和類別的初始化與清理。TestPilot 的 `test-regressions-fault-gate`、`test-regressions-rc` 可單獨執行兩組回歸。任何一組失敗都會使整體失敗，其餘組仍跑完。指定 `RUST_TEST_THREADS=1` 時，直接執行各自的原始測試檔案。

`test-regressions-rc` 的外連判定使用已寫好的擷取檔時，只推進該測試私有模組內的單調時鐘。三個 job 在前兩次查詢都必須仍在執行，第三次才結束。每次間隔一秒，重疊時間必須剛好一秒。延遲建立擷取檔、逾時清理和 `--self-test` 子程序仍用系統時間。用 `test-regressions-rc-wall` 在同一版實等兩次輪詢間隔。用 `test-rc-scripts` 包含 Rust 整合測試和候選 CLI。

檢查 JPV8 的 SQLite 同步與寫入鎖延遲時，使用 [TestPilot 派送延遲與暫存目錄](../testpilot/README.md#派送延遲與暫存目錄) 的三個診斷案例。追蹤和 tmpfs 的數字與一般磁碟的測試分開列示。

`github_refresh` 的 `c6_subset_github_403_backoff_monitor_responsive` 只在 test-support 的這個 daemon 內推進 GitHub 時間。時鐘檔案路徑只由 daemon 入口讀取，不傳給其他 job。每段 403 都要由 worker 呼叫模擬 gh，從回應完成時間算出 60、120、240 秒的期限，並自行寫入 SQLite。測試在每段到期前一秒等到 worker 確實判定退避，核對沒有新增呼叫或計費。前兩段推到到期當秒，要求各發生一次重試。第一段跨過整點。監控的 100 次查詢和 p95、三個 claim 的進度、job 和等候逾時仍在真實時間下驗證。2026-12-29 的 owner 裁決允許在維持測試目的的前提下縮短這 180 秒等待。

`measure-github-refresh` 執行完整的 github_refresh 測試，依測試名稱分開核對 403、429 和無效回應的 26 個階段，各自以同一個 daemon 的基準判定監控 p95。保留 X8 的 3,000 次獨立請求。

依 2026-12-30 的 owner 裁決，F-C6S1 及共用這項檢查的案例在每段監控 p95 不超過基準的 2 倍，或低於 40 毫秒時通過。基準已由約 41 毫秒降至約 4 毫秒，若只用 2 倍門檻，容許的延遲也會縮小約十倍。40 毫秒約等於改善前的基準。實測剛好 40 毫秒時仍須符合 2 倍門檻。

TestPilot 的 `measure-github-backoff` 量測同一個快速版的 14 個階段。啟動與監控基準之後，每筆 403 分別記錄回應、100 次監控請求、claim 進度和退避期限。全部斷言完成後才輸出結果。各段時間不含測試結束後的清理。

TestPilot 的 `test-github-backoff` 執行整組。用 `test-github-backoff-deadline` 單獨重跑 403，或以 `test-github-backoff-wall` 在同一候選版實等 60 秒和 120 秒，兩組結果分開記錄。用 [TestPilot 核對同版實等與快速測試](../testpilot/README.md#核對同版實等與快速測試) 匯總多輪結果。

容器驗收中，WP4a-1 和 WP8 都會在 Docker bridge 的閘道位址開啟同一個模擬 Docker API 連接埠 2375。依 CI 順序執行這兩組，避免同時占用。WP4a-1 核對程序關係時，依就緒紀錄的 PID 和完整執行路徑辨識 daemon。剛 fork 的子程序可能暫時帶著相同命令列，列舉先後不應影響結果。WP8 的 wrapper-dead 案例使用既有的測試暫停點，在 Core 收取提交後、下一次派工前停止 Core，再核對下一個 claim 的 UID。WP14 的 F-DR4 在升級後重新派工，已登記且尚未交付的 worktree 可能暫時只有 root 能讀。最終的 `doctor --strict` 在交付後以 Core 身分執行一次。沒有 worktree 的待派 job、其他 attempt 及已刪除的 worktree 不影響這項等待。

F-C8C3 在新舊容器各自啟動並回收短命子程序，讓兩個命名空間盡量從同一個 PID 開始測試。舊容器仍須先刪除，兩個實際程序的 PID 必須相同且啟動時刻不同，最後用產品探測確認為 ForeignProcess。重建 20 次仍未重用就失敗。

TestPilot 的 `compare-forge-log` 對照兩版模擬指令輸出與執行後的記錄。模擬 GitHub 的工具逐行檢查整份呼叫記錄，遇到無效 UTF-8 仍回報讀取失敗。監控測試仍在檔案出現時立即讀取，期限為 10 秒。模擬工具先在同目錄寫完首筆記錄，再以硬連結建立記錄檔。若檔案已存在或環境不支援硬連結，仍依原方式附加寫入。

```bash
cargo test -p thala-daemon --features test-support --bin thala-fake-gh --test github_refresh
```

若要單獨重跑歷史斷言、目錄、稽核觸發器或預備陳述式，請見 [TestPilot 稽核與目錄量測](../testpilot/README.md#稽核與目錄量測)。量測時保持 Git 工作目錄乾淨，輸出放到 `target/` 或 repo 外。

用 `test-gate-cargo` 驗證路徑信任、工作目錄、分段建置和測試環境，`test-directory-inputs` 另核對啟動時的原始檔名和追蹤檔案差異。

用 `compare-tracked-paths` 比對候選版與基準版各自的追蹤檔案差異函式。逐一核對兩側各有零至三筆的 7,225 種路徑、模式與摘要組合，再用六種輸入核對前 16 筆及有無省略的判定。計時不含建立檔案清單，異序輸入每輪重新準備。

## 執行檔

用 `compare-symbols-native` 和 `compare-symbols-x86-64` 核對兩次建置的 ELF 符號。程式和唯讀資料依位址去重後再加總同名項目。保留符號的建置可能改變最佳化與對齊，符號合計僅供定位。正式檔案的大小和各區段仍以 `compare-release-native` 和 `compare-release-x86-64` 為準。

透過 `compare-loader` 同時檢查二進位檔大小和 ELF 載入需求。各組的 `loader_changes` 列出與預設建置不同的檔案，`loaders.json` 可用來判讀是否新增依賴或版本要求。測試用的連結選項只套用於該次建置。

正式建置對 `thala-domain`、`thala-git` 與 `clap_builder` 採 `opt-level = "z"`。其他 Rust 套件沿用 `s`，SQLite 維持等級 2。`compare-profiles-domain` 核對三種組合的 CLI 與外連判定，分別記錄 CPU、峰值 RSS 和大小。另用 `compare-profiles-parsing` 單獨比較 rusqlite 與 serde_json 的建置設定。

比照 Dockerfile 的正式建置，記錄七個未壓縮執行檔的個別與合計位元組數。不要把舊檔、測試工具、共用快取或編譯中間檔計入。

```bash
"$tp" --root "$out" run thala --case compare-release-native
"$tp" --root "$out" run thala --case measure-test-binaries
```

`measure-test-binaries` 依 Cargo 這一次的測試建置清單逐檔記錄摘要、大小及 ELF 區段。兩版分開執行，測試產物和正式產物各自比較。

## 執行時間與峰值記憶體

兩版使用相同的 `crates/thala-daemon/examples/measure.rs`。TestPilot 在暫存目錄取得基準版與建立合成資料，逐項比對輸出。

```bash
"$tp" --root "$out" run thala --case compare-derive --case compare-compare --repeat 3
"$tp" --root "$out" run thala --case compare-git --case compare-doctor --repeat 3
"$tp" --root "$out" run thala --case compare-egress-pinned
"$tp" --root "$out" run thala --case compare-snapshot-tick --repeat 3
```

- `derive` 以 testkit 的 scenario A 擴充為 1,024 項驗收標準，保留整合 gate，為其餘標準提供相符的 gate 或審查 evidence。驗證資料後計時推導三次，在計時區間外輸出完整 JSON。以 `cmp` 核對結果。
- `compare` 以 1,024 個已接受的 candidate 和循環賽 plan 量測首輪審查前的進度。先驗證資料，計時三次並在每次結束後核對完成數為 0、需要 523,776 次比較。這個情境只量到還沒有審查紀錄的情況。
- Git 與 doctor 各在單一行程內計時三次，分別讀取 256 MiB 的追蹤檔案及 1,500 個 job 的隔離探針和 worktree 摘要。由案例核對兩版輸出摘要。daemon 啟動與每輪寫檔前，先以既有 doctor 項目為索引，依序加入由 store 推導且尚未列出的項目。原有重複項目與容器警告保持不變。推導外連訊息時只暫存可疑項目的內容，依同一 job 或容器的全部歷史決定嚴重度。任何一列讀取失敗，就像原本整批讀取失敗一樣，不輸出這批外連訊息。
- `prepare` 產生 512 個 job、131,072 筆取樣和 2,048 筆事件。`prepare-dense` 產生 128 個 job，每個 job 每輪 16 個 socket，共 1,200 輪、2,457,600 筆取樣和 512 筆事件。範例在計時前建好資料，目錄必須是新的。
- 每次重跑 CLI 都要用新目錄重新建立資料，避免量到已寫入判定的重送。比對輸入、輸出、錯誤訊息、退出碼和 `egress_verdicts`。依 `verdict_id` 排序，比對除實際寫入時間 `recorded_unix` 以外的所有欄位。兩組預期分別有 513 與 129 筆，包括容器的判定。

## 多個 job 的外連判定

TestPilot 的 `compare-egress-frequent` 另測 host 事件較多的情境。每個 job 仍有 256 輪取樣，每 16 輪增加一筆事件，總共 512 個 job、131,072 筆取樣和 8,192 筆 host 事件。兩版共用量測程式，核對輸入、輸出、錯誤輸出和 513 筆判定。用 `compare-egress-frequent-pinned` 在同一個 CPU 上交錯量測兩版。原有兩組資料與摘要仍各自核對。

定稿核對用量原始檔時，逐行計算摘要，保留最後一個 `result` 的判定。`parse_harness_usage` 只為 Claude 呼叫 `parse_claude_stream_json` 讀取用量欄位。遇到無效 JSON 仍讀到檔尾，沿用讀檔、摘要、審查判定和用量的錯誤順序。用 `cargo test -p thala-daemon --features test-support --lib report::usage::` 核對。比較記憶體時，分開量測單行、多行進度後接一筆結果、連續兩個長結果及最後一行損壞的情況。

`trial egress-verdict` 的唯讀連線把 `cache_size` 設為 `-256`，建議 SQLite 使用 256 KiB 的分頁快取。此值只對該連線有效。判定完成並讀完歷史後，結束讀取交易，釋放預備敘述，再以 `PRAGMA writable_schema=RESET` 清除這條專用唯讀連線已解析的 schema。RESET 保持 schema 寫入關閉。請 SQLite 收回不用的分頁後，才建立寫入連線。`probe-egress-cache` 確認釋放前後的 schema 用量、唯讀限制、維護鎖及後續讀取結果。原本的維護共享鎖仍持有到函式結束。核對兩版的輸出、錯誤、判定列與 `PRAGMA default_cache_size`，並分別記錄密集取樣與分散取樣的耗時與峰值 RSS。

`trial egress-verdict` 和 `report --evidence-draft` 在同一份 SQLite snapshot 中讀取證據。兩者都按 job 原序收回結果。前者在讀取歷史前先釋放樣本和證據索引，在輸出前釋放歷史狀態。讀取連線的維護鎖仍持有到指令結束。按 job 數和事件數估計工作量，執行緒上限取可用 CPU 數、16、job 數除以 16 和估計比對次數除以 50 萬的最小值。工作量不足、只有單核或無法建立執行緒時，由原執行緒完成。SQLite 連線、資料庫寫入與輸出只在原執行緒處理。定稿時逐一比對摘要，不保留所有重算的判定。

- `trial egress-verdict` 依寫入順序逐列解碼歷史。開啟寫入連線前，只按需要新增的判定筆數配置陣列。每個 job 跨 session 保留歷史可疑標記，只將同 session 最後一筆與本次判定比對。容器層的揭露與阻擋限凍結時窗內，含兩端，去重則比對同 session 的所有判定。任何一列讀取失敗時，整批不寫入。
- 各 job 共用每筆事件的代理證據與白名單聯集。至少 16 筆 job 解析、解析筆數乘事件數達 50 萬，且本次需檢查至少 64 筆事件時，才為可共用的區段建立索引。違規位址和主機名稱依第一次出現的順序揭露。外連報告依每行首次出現的位置去重，揭露與擋出關各自計算。草稿和定稿共用歷史讀取流程，逐筆解碼所有紀錄，再按 job、attempt 與容器時窗篩選。同一主體的代理繞過與歷史可疑標記各記一次，包含位址的違規保留揭露與阻擋所需的內容。
- 草稿依排序好的 job 和 attempt 對照隔離探針，各檢查點都取讀取順序的最後一筆，仍依原序核對 UID、權限和重疊時窗。
- 事件時間遞增或遞減時，依原序合併該 job 持有的事件與無主事件。靠近時窗邊界時，仍逐筆重新判斷歸屬。事件時間亂序時，保留所有可能的持有者，逐一核對時窗。
- 對所有 job 都放行的無主事件，只需一筆證明有主機證據。其他無主事件須有相同遠端位址、主機名稱和代理判定，且兩筆事件前後的取樣週期均在時窗內，才可省略重複比對。服務 UID 持有的提供者事件仍要核對代理證據。
- 同一對本地與遠端位址的重複 job 取樣，僅在 job、attempt、UID、協定與狀態都相同時共用內容。每次寫入的順序與時刻仍分別記下，逐一核對事件時窗。需揭露的取樣及探針各自保留。用 `test-trial-sampler` 比對完整紀錄和共用內容的歸屬與判定，涵蓋同時刻、時鐘回撥、不同持有者及缺少本地位址。
- Docker 探針仍逐筆解碼。TCP 依本地與遠端位址、DNS 依全部 host 事件的時間檢查是否可能匹配，每個事件時刻只需一筆符合的探針。時窗重疊時只保留能涵蓋新時刻的樣本，再按排序後的探針時間查找。保留時窗兩端、事件形狀、協定與 job 持有 socket 的原有判斷。即使沒有事件，損壞的探針樣本仍會回報錯誤。
- daemon 啟動 job 時的 DNS 解析依完整主機名與正負 5 秒比對。逐列驗證代理事件，按上游位址和目標主機整理放行時窗。代理的上游連線與 DNS 查詢依事件前後各 500 毫秒核對，代理 UID 的 DNS 取樣依放行時窗前後各 2 秒判定。對不到事件的取樣仍逐筆驗證，先核對容器時窗、UID 和代理證據，再保留各位址第一次違規的取樣。
- 以 `cargo test -p thala-daemon --features test-support --lib trial_sampler::` 驗證 257 筆請求與 8,192 筆事件的批次與逐筆判定。另用 512 筆解析和 1,152 筆事件，比對索引與逐筆掃描在正序、倒序、亂序、時間上限、零值與取樣被截斷時的結果。Linux 可在指令前加上 `taskset -c`，分別指定一個與多個可用 CPU。

判定容器外連事件時，少量 job 或事件直接比對。遇到前幾個時窗無法涵蓋的事件才整理其餘時窗。測試包含起點、終點、重疊時窗和服務本身的連線。增大量測資料時固定事件內容，分別查找第一個 job、最後一個 job 和所有時窗之外的時間。

```bash
cargo test -p thala-domain --lib container_events_match
```

配對連線名稱時，先依協定、容器位址和遠端位址分組。相鄰的同名證據只有在時窗重疊時才合併，保留首末時間。TCP 在時窗內找不到名稱時，仍收錄最近一個較早時刻的全部名稱。UDP 只看時窗內的證據。同一段證據重用已排序的名稱，遇到第一筆多名事件才展開事件清單。

依遠端位址分組的樣本若按時間正序或倒序排列，只查詢 job 時窗與事件前後兩秒的交集。亂序樣本逐筆核對。比對時保留相同時間的所有資料及寫入順序，另測試時鐘倒退與時間上下限。

固定事件數，分別量測全部同名、同一連線交替多個名稱、來源埠重用、亂序與各自不同連線。逐列比對時間、位址、名稱、session 及順序，並分開記錄峰值記憶體和展開後的列數。

```bash
cargo test -p thala-daemon --features test-support --lib -- connection_names_ sample_windows_preserve_
cargo test -p thala-daemon --features test-support --test m5_egress_verdict_cli --test m5_gate_egress_cli --test r101_fix_f15_egress_verdict_chain
```

### 外連事件收據

檢查、封存和驗證收據時分段讀取事件檔。檢查及封存每次讀取 32 KiB 再延伸到換行，依原有分行規則剖析各筆事件。原始位元組與重新編碼的 JSON 陣列各自計算摘要。封存仍在檢查兩個來源已排空之後另讀一次原始檔。記憶體用量仍受單筆特長資料影響。

`compare-capture-receipts` 讓兩版各自對同一份 524,288 筆的合成輸入建立收據，分別量封存和驗證耗時、峰值 RSS，核對收據內容，再確認修改一個位元組且長度相同時驗證會失敗。`test-capture-receipts` 涵蓋跨批次資料、混合換行、末筆毀損時的錯誤順序和記憶體用量。`test-egress-capture` 跑完整外連擷取腳本整合測試。

主機外連判定從最早的 session 開始讀取，依序檢查讀取錯誤、JSON 和 session，核對完成後才執行 Docker。請求仍以當前 session 開頭，其餘紀錄依舊到新列於 `previous`。分批讀到完整行，單行超過批次大小時保留整行。部分證據只做檢查，仍送出空的事件清單。暫存請求在寫入前即移除檔名，透過獨立的讀取描述元交給標準輸入。暫存空間須足夠容納序列化的請求及較早的紀錄。

`compare-host-verdict` 用相同的 524,288 筆已封存事件驗證兩版。以測試替身接收 Docker 標準輸入，核對每個位元組、退出收據、原始檔和封存內容。計時及峰值 RSS 涵蓋主機端的收據驗證、請求組裝與交付。容器內的判定另行量測。`test-host-verdict` 執行主機腳本整合測試，`test-capture-receipts` 另涵蓋跨 session 和換行、錯誤順序、權限及暫存空間的記憶體用量。

## 歷史 snapshot

`test-snapshot-scans` 核對全部、能力及額度三組掃描，涵蓋列順序、錯誤、隔離狀態與每輪呼叫次數。用 `compare-snapshot-tick` 比較讀取三萬筆觀測並完整重播 25 輪的時間和峰值記憶體。

Linux 安裝 Valgrind 後，可使用 `measure-egress-heap`。它以保留符號的 release 執行相同的 512 個 job，核對輸入、輸出與 513 筆判定摘要。`massif.out` 記錄呼叫堆疊，`heap_bytes` 和 `heap_extra_bytes` 分別是尖峰取樣的配置量及配置器估計的額外用量。程序的峰值 RSS 仍由 `measure-egress-evidence` 獨立量測。

用 `compare-snapshot-starts` 比較開啟程序、首次讀取與兩次重讀的合計成本。單核及平行兩組各交錯執行九對，採用同一批 CPU 的第一核和全部可用核心（最多八核）。每對的兩個版本共用同一份合成資料庫，每次啟動新程序。報告分別列出牆鐘、CPU 時間與峰值 RSS。

在 Linux 允許 perf 對子程序取樣時，`measure-snapshot-cpu` 沿用 `measure-snapshot-facts` 的 30,000 筆合成資料。五輪各自開啟讀取程序，各載入三次，核對完整輸出摘要。取樣涵蓋開啟、首次讀取、兩次重讀及寫出結果。依函式名稱合計的樣本數在 `symbols.json`，原始輸出另存。取樣時保留符號，耗時和記憶體不列入倍率。

store 直接以 serde 的 DeserializeOwned 限定 JSON 解碼型別，省去逐一列舉型別的實作。保留 SQLite 的文字檢查與 serde_json 字串解碼。`test-store` 包含中文字元、跳脫、重複鍵、巢狀上限及錯誤位置的對照。

資料庫與 JSON 的摘要使用同一張唯讀表解析。只接受 64 個小寫十六進位字元，保持原始的 JSON 解碼錯誤與欄位位置。

在同一條唯讀連線或經 `open_checked` 開啟的可寫連線上，只有 SQLite 持有讀取交易、未開啟髒讀、沒有附加資料庫或會遮蔽主庫的暫存物件時，才會重用已核對的額度與探索結果。可寫連線的暫存稽核觸發器仍然啟用。

第一次讀取額度和模型觀測時，若已確認有同一份讀取交易，先使用既有索引依觀測序號逐列核對。遇到相同序號、無法解碼的序號或 ID 時，丟棄暫存的累計值，仍在同一個交易內依序號和 ID 重新讀取。其他連線一開始就以兩欄排序。TestPilot 的 `compare-snapshot-transactions` 和 `compare-snapshot-readers` 用 `first_ns` 分開記錄首次讀取和之後的重讀。`report-performance` 會把首次讀取、整批重讀和 CPU 時間換算成秒數，逐項列出中位數和倍率。

每個執行緒最多登記四條連線，僅保存弱參照。額度和探索結果由各自的連線持有，互不共用。開啟連線會優先重用空位，滿時取消最早的登記。未登記的連線仍逐筆核對。用 `test-runtime-readers` 驗證舊交易、其他連線提交、撤銷授權與位置重用，用 `compare-snapshot-readers` 比較不同連線數下的結果、耗時與程序 CPU 時間。

每類讀取期間都保持 `PRAGMA main.data_version` 的游標開啟。其他連線提交讓版本改變，同一條可寫連線則透過提交回呼記錄變動。任一情形都清除兩類結果，重新核對歷史。更改 SQLite 讀取授權會使預備陳述式失效，即使版本沒變，版本查詢被重新編譯或淘汰時也會重新核對。寫入交易內、可變借用過的連線、呼叫端取代或移除提交回呼後，以及超過暫存門檻的資料，仍完整讀取。

重讀 runtime 觀測前，SQLite 在原查詢內先確認隔離表是否為空。表中有資料時仍按 snapshot 的識別碼逐筆排除。每次執行重新確認隔離狀態，不跨交易保存。`probe-snapshot-order` 記錄排序和隔離條件對 CPU、執行時間與結果順序的影響。

帶時間的探索結果只在所有登入失敗期限都未跨越的時間區間內重用。同一輪可一併保存各工具最後一筆原始觀測。依時間合併登入狀態時，各工具仍遵循觀測的先後順序。訂閱的額度時效每次重新計算。

唯讀連線核對歷史額度和模型探索時，每讀取 256 筆就請 SQLite 釋放已用完的頁面。正在使用的游標保持原有交易可見範圍，呼叫端的 `cache_size` 維持不變。開啟連線時不提早載入 schema。用 `test-runtime-readers` 驗證讀取中另一條連線提交後的結果、作用中的游標與自訂快取大小。

用 `probe-snapshot-pages` 比較同一份合成資料在十種頁面快取與檔案映射設定下的讀取時間和記憶體。隔離表為空和不為空時各核對三組識別碼的筆數及有序摘要。設定只用於該組唯讀連線。

重播 tick 時，每輪仍依序掃描所有未隔離的 snapshot、模型探索和額度資料。三種掃描共用查詢。當隔離表為空，只需在各自的查詢中確認一次。表中有資料時仍逐一排除。每列從 SQLite 借用文字並驗證 UTF-8。重播量測只保留上一筆的觀測序號、識別碼與累計筆數。按種類篩選時先依觀測序號讀取，三種查詢都逐筆核對序號及同序號的識別碼順序。若順序不符、欄位無效或識別碼長於 64 bytes，就保留讀取游標，在同一交易重新執行原有的完整 SQL 排序與解碼。這項變更只影響重播量測，正式資料庫沒有增加索引。`probe-snapshot-scan` 在暫存副本核對 48 組筆數與有序摘要。用 `cargo test -p thala-store --test prod_snapshot_tick_bench id_scans_filter` 核對隔離條件及無效欄位的錯誤。

用 `cargo test -p thala-store --test runtime_facts verified_` 核對同一連線和跨連線提交、回滾、隔離、損壞、暫存遮蔽、授權改變及登入期限。量測首次讀取時只重播一次，記錄 `load_claim_facts_with_runtime`。重讀計時使用原有 `total_ms`，另記整個測試程序的時間。

計算額度與探索紀錄的摘要時，按既有 JSON 鍵名順序寫出欄位，省去為每筆建立完整物件和重新排序。兩種觀測共用相同的模型欄位編碼，鍵名固定，字串仍由 serde 處理跳脫。`measure-snapshot-encoding` 逐筆比對 30,000 筆完整 JSON，並分開量測新建和重用緩衝區的成本。用 `cargo test -p thala-domain --lib -- snapshot:: digest::` 核對字串跳脫、選填欄位的省略和 null、完整 JSON 位元組及摘要。

Linux ARM64 上的 `sha2` 由共用的 domain 啟用原有的 `asm` 功能，函式庫在執行時檢查處理器支援。單獨建置 store 和整個 workspace 使用相同設定。可執行 `cargo tree --locked -p thala-store -i sha2 -e features` 核對。

讀取額度與模型的歷史觀測時，SQLite 連線留在原執行緒。每類前 256 筆直接處理。後續先開一個驗證執行緒，送出一批後若沒有閒置執行緒，才為下一批增開一個。驗證執行緒最多七個，另為 SQLite 保留一個可用 CPU，依送出順序合併。已驗證的批次按原順序交回，清空輸入字串、列位置與結果，重用其空間。驗證執行緒也重用摘要緩衝區。批次結束時，容量超過 128 筆的結果陣列和超過 64 KiB 的摘要緩衝區會釋放。每批輸入上限為 96 列或 64 KiB，超過單批大小的一列照常在原執行緒處理。這是工作分配的門檻，資料本身的限制維持不變。單核或第一個執行緒建立失敗時逐列完成。後續若無法增開執行緒，已建立的執行緒繼續處理剩餘批次。

核對 snapshot 時，逐列清空並重用寫入 JSON 的緩衝區。每批各自配置緩衝區，直接處理大列時在使用後釋放超過單批上限的暫存空間。每筆都核對種類、序號、識別碼與摘要。重讀歷史時以固定長度的緩衝區比對小寫十六進位文字，省去重建每一筆識別碼的字串。單筆讀取也必須先通過身分與內容驗證。用 `test-snapshot-digests` 核對大寫、長度不符、兩欄同時損壞及錯誤順序。同批相鄰的額度若訂閱、工具及模型都相同，只需將最後一筆送回原執行緒。探索紀錄依序交付，保留登入狀態與失效時間的合併規則。

可在 Linux 分別用 `taskset` 限制一個 CPU 與開放多個 CPU，執行 TestPilot 的 `test-runtime-batches`，直接核對 `runtime_facts` 的四個分批測試。兩條路徑都要驗證相同序號、失敗期限、超大列、隔離與損壞回報順序。效能比較要同時記錄行程最大常駐記憶體與耗時，因為多個執行緒會各自保留一批資料。

父 claim 與未結案的子 claim 在同一筆交易內依序使用已讀取的訂閱。父端若採用 runtime 的驗證、排序與時效規則，第一個未結案的子 claim 會依儲存的觀測順序載入訂閱。下一筆交易會重新讀取，仍會看到新增與隔離的 snapshot。以 `cargo test -p thala-store --test m5_store_api child_outputs_keep_parent_subscriptions` 驗證同序號與重新讀取的情況。

## 結案後的收尾

以 Linux release 建置，在獨立的暫存 Git repo 與 SQLite 資料庫比對。每張結案 claim 有兩個到期但受 evidence 保護的 candidate ref，以及一個已刪除且路徑不存在的 worktree。分支均已不存在。每五張中一張從未發出 DeleteBranch，其餘已有成功紀錄。512 張中有 102 張從未發出操作，雙 repo 各 51 張。

在 `9f8ffd553e` 的量測中，Core 每輪為每張結案 claim 載入兩次完整 facts，分別檢查到期 ref 與已刪除的 worktree。每次有 50 條 SQL，光是查詢 job 的 candidate 參照就要掃三次 jobs。因此每輪載入次數與單次成本都隨歷史增加。daemon 也對每張結案 claim 啟動兩次 `git for-each-ref`。

Core 先排除 evidence 直接引用、透過 ship candidate 引用及衝突解決時保留的來源 candidate ref。分支依同一 claim 與分支的最後一筆操作篩選。從未發出刪除操作時，按 repo 列出本機分支，只略過確定不存在的分支。下輪重新列舉，分支出現就能清理。已發出但尚未完成或可重試的操作仍要對帳。

daemon 對每個 repo 各列舉一次分支與 ship ref，按完整 claim ID 處理，也核對 Git 已刪除但尚未登記回收的 ship ref。已刪除的 worktree 每輪仍檢查路徑，確認不存在才略過事件重播。

Core 的 `run_tick` 暖機兩輪後取 11 輪中位數。daemon 另測 `worktree_reconcile`，暖機後至少跑五輪且滿五秒。箭頭左側為修正前（`9f8ffd553e`），右側為修正後（`c22f41d0fb`）。差值用未四捨五入的時間計算。

| 每輪中位數（ms） | repo 數 | 0 張 | 49 張 | 512 張 | 修正後 512 張比 0 張多 |
|---|---:|---:|---:|---:|---:|
| Core | 1 | 0.04 → 0.06 | 41.64 → 0.93 | 1638.35 → 2.60 | 2.54 |
| Core | 2 | 2.97 → 2.91 | 47.50 → 5.45 | 1678.64 → 6.42 | 3.51 |
| daemon 盤點 | 1 | 4.87 → 4.74 | 84.58 → 6.89 | 782.99 → 8.13 | 3.40 |
| daemon 盤點 | 2 | 8.46 → 8.49 | 90.16 → 12.31 | 855.37 → 14.30 | 5.81 |

閒置時輪間隔設為 100 ms，Core 暖機後量至少六秒。CPU 以一個核心為 100%，用行程的使用者與核心態時間除以經過時間。Git 子程序另計。daemon 只量盤點階段與輪間等待，未涵蓋其他服務。

| 單核使用率（%） | repo 數 | 0 張 | 49 張 | 512 張 | 512 張的 Git 子程序 |
|---|---:|---:|---:|---:|---:|
| Core | 1 | 0.82 → 0.50 | 23.49 → 1.16 | 89.41 → 4.48 | 4.32 → 0.83 |
| Core | 2 | 1.16 → 1.15 | 24.43 → 1.81 | 89.26 → 4.91 | 4.57 → 4.09 |
| daemon 盤點 | 1 | 0.79 → 0.79 | 6.17 → 1.19 | 11.68 → 2.75 | 78.20 → 4.91 |
| daemon 盤點 | 2 | 1.18 → 1.37 | 6.42 → 1.98 | 11.68 → 3.57 | 79.48 → 9.33 |

512 張且沒有待收尾工作時，兩條 Core 清理路徑每輪共載入完整 facts 的次數從 1,024 降至 0。

## 監控連線延遲

`probe-readonly-open` 在暫存目錄檢查缺檔、SQLite 獨占鎖、有效與損壞檔案。唯讀連線不建檔、不可改資料，也不提早載入 schema。另列持有獨占鎖時的開啟時間。鎖競爭與損壞仍由實際讀取回報。

`measure-monitor-p95` 使用正式 Unix socket 監控服務。每條連線先量測建立連線、發出請求到讀完首行的總時間，再從送出第二筆相同請求量到讀完回覆。兩次計時都不含比對回覆所花的時間。每輪取 100 筆排序後的第 95 筆，原始耗時與百分位數保存在 `latency.json`。這項診斷使用固定的測試資料。GitHub 403 整合測試仍逐筆重新連線，以當下的 daemon 和 Core 狀態量測。

用 `sample-monitor-cpu` 在 Linux 執行原本的 403 退避測試，先建置保留符號的測試程式，再用 `perf` 取樣。只彙總監控連線執行緒在使用者空間的 CPU 樣本，依函式名稱計數到 `symbols.json`。缺少 SQLite 樣本、取樣遺失、測試失敗或 14 個階段不完整都不通過。CPU 樣本不包含排隊等待的時間。正式計時仍用 `measure-github-backoff`。

## 監控查詢

doctor 與 witness 依序解碼每筆介入紀錄，只保留本次需要的鍵和條目。doctor 先從 worktree 摘要收集 job，遇到第一個有效的 worktree 偵測鍵才建立索引。同一 job 的不同 attempt 分開處理。介入紀錄任一欄解碼失敗時，捨棄這次從介入紀錄取得的整批 job，仍顯示來自摘要的項目。Unix 將報告逐段寫入同目錄的私有暫存檔，避免再配置完整 JSON。檔案同步、擁有者、0640 權限、改名與目錄同步維持原順序。

同一 job 的重複外連告警可共用最近一筆相同的 JSON。代理繞過和直接違規依本筆判定；沿用歷史的告警要讀完所有列後才能分類。每筆告警仍依原序查詢 claim，最後再以完整條目去重。索引只保存條目在結果中的位置，輸出順序直接取自首次出現的順序。`compare-doctor-cycle` 同時核對去重後的順序、整檔輸出和後續列解碼失敗的行為。

監控服務按實際收到的位元組計算 4 MiB 上限，包含空格和換行。讀取時先記住分段尾端連續的半形空格數，下一段還有內容才補回。字串內的空格保留原樣。只有空格的輸入即使沒有換行，仍視為格式錯誤。TestPilot 的 `monitor-subscriptions` 同時核對第一筆和後續通知，記錄 1、24 和 32 條訂閱連線的記憶體。比較相同連線數和請求長度的 `VmHWM` 與 `RssAnon`。

`status` 逐一組合 claim，沿用同一份 SQLite snapshot 已解碼的選模紀錄。每批只查最多 512 個已通過核對的 claim。計算待答數時仍逐筆驗證問題、回答和來源，已處理的回答按原來的序號與識別碼降冪分回各個 claim。`inspect` 只保留目標 job 需要的資料，找到相符紀錄後繼續檢查後續列。連線在解碼後釋放請求原文，避免長時間訂閱保留整個緩衝區。

可用 `cargo test -p thala-daemon --features test-support --lib monitor::` 驗證資料損壞與並行變更。量測時固定回覆內容，分別增加其他 job、candidate、evidence 或隔離事故的數量，逐位元組核對回覆及錯誤。

讀取 claim 與決定的退回理由時，直接使用解碼後的字串。結構不符或型別錯誤時，仍經過原本的 JSON 轉換，以保留重複鍵、巢狀上限和錯誤位置。載入待答問題時先核對所有 SQLite 欄位，再使用監控協定的問題解碼器。可執行 `cargo test -p thala-store --lib reject_read_preserves_normalized_values_and_error_locations` 核對退回理由。決定列的種類為 `reject` 時，只從 JSON 值解碼已確定的退回變體。TestPilot 的 `test-store` 包含 `reject_decisions_keep_both_readers_values_and_errors`，同時核對依 claim 和依操作讀取的值與錯誤，包含兩條路徑各自的錯誤位置。

讀取已儲存的投影時，先借用 SQLite 文字欄位，確認後續欄位的型別，再將原文字的 UTF-8 位元組交給監控連線使用的解碼器。用 `cargo test -p thala-store --test monitor_facts` 核對多位元組文字、無效跳脫字元、型別與錯誤順序。

查詢 `Status` 或 `RuntimeStatus` 時，同一份 SQLite snapshot 內有八筆以上的訂閱才合併核對 job 結果。只有實際使用的模型和 job 指定的模型相同，而且結果已套用，才標為已驗證。遇到損壞的 JSON 會回到逐一核對，讓每個模型仍能在第一筆符合的結果停下。額度觀測為空時不複製訂閱，仍檢查限流與登入狀態。

每個訂閱會重複列出所屬工具的版本和模型清單。先以 UTF-8 長度和引號估算回覆大小的下限。確定超限時省略這些複本，繼續核對同一份 snapshot 和其他查詢錯誤，最後才決定回覆。直接查詢仍取得完整清單。驗證時可在同一條連線再送出一個請求，區分回覆超過 4 MiB（含換行）後關閉連線，以及查詢錯誤後仍可讀取下一個請求。

用 `measure-monitor-open` 拆解監控的資料庫開啟成本。先依監控流程登記連線及取得維護鎖，再在兩個獨立交易中各讀一次 facts 序號，關閉 SQLite 後才解除登記。這組量測不含 socket 傳輸及完整查詢，另用 `measure-monitor-p95` 核對首筆和第二筆完整回覆。

Linux 使用 `poll` 等待監控連線或非阻塞 socket 就緒。每次最多等候原本的 10 毫秒，讀寫仍沿用既有期限。可用同一條連線連續請求，分別一次寫出或將每筆請求分成四段寫出，核對每次的回覆內容、回覆順序與總時間。

查詢資料表時，先借用文字並計算長度，只有本頁要回傳的欄位才複製。以 JSON 跳脫後的長度判定是否放得下，保留游標及換行的預留量。首列超限時仍依原文字節數由大到小省略，等長先省略右側欄位。回覆超限時仍完成序列化檢查，只傳出原有錯誤。用 `cargo test -p thala-daemon --features test-support --lib monitor::` 及 `cargo test -p thala-daemon --features test-support --test m6_monitor_table_rows` 核對。量測可比較 100 列短欄位、單列 96 欄各 256 KiB 的純文字，以及單列 64 欄各 72,000 個換行。逐份核對回覆的完整位元組。

查詢最近結案資料時，先按原來的時間和序號排列列號，再在同一份 SQLite snapshot 逐筆讀取完整資料。驗證結案原因時直接使用解碼所得的字串，仍拒絕空白內容，保留有效內容兩端的空白。計算 JSON 大小時包含跳脫字元、逗號、游標和行尾換行。首筆資料本身已經放不進 4 MiB 回覆時，立即回報原有的 `Malformed` 錯誤。能分頁時只保留放得下的前幾筆，仍檢查原本會讀取的範圍，包含用來判斷下一頁的額外一筆。事件查詢也用相同的 JSON 編碼計算大小。

可用 `cargo test -p thala-daemon --features test-support --test m6_monitor_recent_closures` 核對游標、行長與損壞資料的處理。量測時使用相同的資料庫，分別請求零筆、一般大小和單筆接近 4 MiB 的資料，比對完整回覆及尖峰常駐記憶體。

可用 `cargo test -p thala-daemon --features test-support --lib status_keeps_answers_scoped_and_ordered_across_claims` 檢查跨批次的順序和資料損壞。計時時，以同一份資料庫分別查單一 claim 和全部 claim。先比對完整回覆，再固定每個 claim 的待答數，把 claim 數由 1 增至 1,024，比較含啟動及結束的耗時與峰值記憶體。

監控的 `doctor` 在同一份 snapshot 讀取 job，僅保留已收取結果的 planner。SQLite 先按原序排列 job 結果的列號，再逐筆讀取完整內容。每個 job 採用第一筆結果，後續資料仍要通過解碼。先依 claim 和 job 順序列出 plan 採納錯誤，再列出各 claim 最新的無效輸出。同序號取 job 順序較後者。量測時固定 claim 數，分別增加 job 數、planner 比例和每筆結果大小，核對回覆及尾筆資料損壞時的錯誤。

```bash
cargo test -p thala-daemon --features test-support --lib doctor_keeps_first_planner_result_and_job_order_for_ties
cargo test -p thala-store --test write_transitions job_results_keep_sequence_order_and_late_errors_across_temp_tables
```

## 下一步與判斷

驗證工作流程時，依名稱順序從尚未檢查的 producer 出發，移除已走過的依賴。遇到走過的名稱時，只須比對目前路徑。第一次形成的循環仍從第一個重複的名稱開始報告。`compare-workflow-cycles` 對照全部五個位置各自不指定來源、指定任一位置或指定不存在的來源，另量測六組不同長度與形狀的依賴。

推導時只在第二次按 job 查找 plan 輸出時建立索引。選取最新 plan 時倒序檢查，取得有效 plan 後跳過排序較早或同鍵的結果。其他審查仍依原順序選取。讀取 workflow、spec、授權與 plan 時直接借用 SQLite 欄位，保留父 claim 的 plan 內容無法解析與讀取失敗的不同處理。派工共用目前 job 的計數查詢，未收取的 job 仍包含已被取代的嘗試。

```bash
cargo test -p thala-domain --lib latest_valid_plan_preserves_ties_and_first_planner_independence
cargo test -p thala-store --test m5_store_api m5_wp16_latest_plan_preserves_parent_and_child_read_errors
cargo test -p thala-store --test dispatch current_and_uncollected_job_counts_keep_local_distinct
```

彙整重試時，同一個 job 的同一次嘗試只計一次，歸到最先出現的 stage。對帳和派工查詢最近的合併操作時，同鍵仍各自取原來的那筆。授權和選模沿用同一批候選，紀錄保留授權順序，選模依策略排序。候選重複時以第一個名次為準，未入列的候選保持相對順序。

```bash
cargo test -p thala-domain --lib -- candidate_not_retained_counts latest_merge_preserves_ties
cargo test -p thala-domain --test m6_scheduling --test m6_reassign_ready --test m6_selection_order
```

依狀態查找 job 時，按原來的派工順序記下要回傳的位置，再按 claim 首次出現的順序核對全部歷史。只保留查詢所需的 job 和 attempt。寫入時若只找一筆，仍讀到該 claim 的最後一列，保留第一筆符合的結果。讀取 job 與 budget 帳本時，先依欄位順序檢查 SQLite 型別，再解析 JSON。用 `cargo test -p thala-store --lib --test runtime_facts` 核對未選列損壞、重複鍵、跳脫字元與錯誤順序。

Core 每輪檢查取消條件時，只在記憶體保留未收取的 job 所屬 claim。每個 claim 共用一份回傳位置清單，仍按原次序讀取與核對所有相關的歷史 job，包含已結案的 claim。TestPilot 的 `compare-cancel-claims` 比對新舊兩版在重複列、未選中歷史損壞和空清單等情況下的結果，記錄八種資料分布的耗時與峰值記憶體。

比較記憶體用量時，分別準備全部 job 待派、每個 claim 僅一筆待派，以及同一 claim 只有一筆待派的資料庫。用正式建置的 store 對同一副本執行 `load_launchable_jobs`，在計時前逐筆比對結果與順序。固定待派筆數，增加已結束的 job 數並量測峰值 RSS。

單一價格列先核對模型，依用量欄位數直接計算各項乘積。用量計價在鍵嚴格遞增、順序一致時直接讀取下一筆。小表與前八次其他查找依原始順序進行，之後才為超過 32 列的表依原順序建立首筆參照的索引，重複鍵一律取第一筆。以 `u128` 加總後按實際寬度選用 `u64` 或 `u128` 做無條件進位。用 `cargo test -p thala-domain --lib measurement::` 核對重複鍵、缺漏、反序與金額邊界。量測分開記錄按序、逆序、打亂順序與只有一筆需要預留上限的用量。

推導下一步時，只有 Git 目標、合併後可用的 gate 或授權需要覆寫才複製 claim 的整份資料。對帳保留同一 job 和 attempt 的第一個 job，驗收沿用原輸入中第一個可採用的完成結果。若整組 evidence 缺少任一序號，就採用來源 job 的結果序號或 candidate 接受序號。gate 變更核准仍會查看所有已接受的相關 evidence，驗收則另外排除本輪不可採用的資料。

驗證 plan 時，每個 gate 的身分只需計算一次。相同版本保留第一筆，重複的 pin 仍按輸入順序逐次核對來源。多個 stage 需要技能時共用同一份清單的摘要。比對實作路徑和變更路徑時，先核對排序後各自的第一筆，兩組相差不到四倍時依序推進，數量差距較大時由小集合查找大集合，回報原順序中第一條命中的實作路徑。

判斷 evidence 時，gate 和 candidate 按原順序查找，遇到重複識別時取第一筆。驗收接受任一相符的 pin，變更核准仍看同名的第一個 pin。比較時保留重複名稱、不同版本、找不到 gate 以及 lineage 祖先與子 candidate 分別核准的情形。

採用 plan、讀取 claim 和驗收 evidence 共用 gate 欄位解碼，各自保留原有檢查。驗收逐筆解碼 job 結果，依 binding 的 job、attempt 和結果序號查詢採信狀態。只保留來源 job 的完整結果。遇到第一筆採信錯誤時，仍讀完其餘結果，讓後續解碼錯誤維持原本的優先順序。比對前後版本時，固定相符的 evidence、candidate 和 job 筆數，增添其他歷史資料，再分別量測耗時與峰值 RSS。另將末筆改為無效資料，比對兩版的第一個錯誤。

```bash
cargo test -p thala-domain --lib -- gate_checks_keep_pin_order gate_changes_report_first
cargo test -p thala-domain --lib -- criterion_accepts_any_pinned_revision evidence_lookups_keep_first_match
cargo test -p thala-store --lib -- evidence_gate_reads selected_evidence_and_candidates
cargo test -p thala-store --test write_transitions -- evidence_checks_all plan_adoption_checks_gate
```

授權還原後，依序核對相鄰兩個子版本之間的父版本，排除兩端同序號的版本。從還原事件和變更決定各讀一次版本集合。遇到損壞的變更資料時沿用逐版查詢，保留第一個命中就停止的行為。可用 `cargo test -p thala-store --test m5_store_api --test m6_authorization_revisions -- authorization_revisions_only revisions_require` 核對。

Core 每輪都讀取 provider 冷卻期限。只有符合的 pi 模型需從授權清單移除，其他模型用訂閱資料判斷是否可派工。第二次推導等待時還原原有訂閱，保留已收窄的授權。Git 目標、gate 和新授權同時生效時，推導共用一份 claim 資料。子 claim 預演離開合併佇列時，只覆寫就緒檢查所見的佇列位置。可用以下命令核對原始資料、派工、等待和排除原因。比對無關冷卻前後的完整推導時，共用同一個 Git 提交，避免建立時間不同導致目標版本相異。

```bash
cargo test -p thala-daemon --features test-support --lib -- m5_thr1_ m5_thr3_ m5_thr4_
cargo test -p thala-domain --lib -- live_tip_and_revised queued_child_checks m5_wp16_
```

循環賽依 candidate 配對核對已接受的審查，第一個缺漏之後的有效比較仍計入進度。淘汰賽在第一個缺漏停止，保留輪空順序。相同排序鍵仍取最後一筆可用的 evidence。沿 candidate 來源查找時，同一 ID 以輸入的第一筆為準，遇到循環停止。相同 stage 的違規結果共用最後失敗紀錄，逐筆判斷重試。

讀取子 claim 及其後代的 budget 與帳本時，依 claim 和 budget 順序每批最多查詢 256 個編號。所有 budget 都先解碼，包括不列入子樹的 API 項目，再按原順序讀取帳本。用 `cargo test -p thala-store --lib subtree_budgets_keep` 比對跨批次順序、同序號分錄與欄位錯誤。

budget 試算借用既有紀錄，按照序號套用飽和加減。若會改變餘額的紀錄出現逆序，才將這些紀錄連同待驗證的金額一起穩定排序。同序號時沿用輸入順序，待驗證的紀錄排最後。派送時若無本 stage 的當前 Ready job，就直接使用原本的帳本。可執行 `cargo test -p thala-domain --lib budget` 核對相同序號、金額上限、綁定順序、子 claim 結算及重複預留的情形。

啟動或取代 job 時，沿用原帳本查詢和排序，每筆都先解碼，再保留相關預留。派工與結算只在讀取該列期間借用文字，保留分錄時才複製。種類先由同一個 serde 列舉辨識，包含跳脫字元或未知名稱時回到原本的 JSON 解碼。TestPilot 的 `compare-dispatch-inputs`、`compare-harvest-ledger` 及 `compare-ledger-store` 分別比對派工輸入、結算和啟動或取代 job 的結果。核對新分錄時，按同一順序累計餘額並檢查結算。寫入後再次讀取，才能看到同一筆交易內的變更。完整帳本查詢仍回傳全部分錄。用 `cargo test -p thala-store --test dispatch --test runtime_facts` 核對寫入、損壞欄位與錯誤順序。

收取 job 時，claim 與 API 的結算各自讀取當時的帳本。只保存同一筆預留或相同結算鍵的完整分錄，其餘影響同一個 budget 的列只需記住序號、種類和金額。相同序號維持輸入順序，新的分錄依實際取得的序號加入，逐步核對預留、結算與釋放。`compare-harvest-ledger` 比較兩版的結果、帳本與回滾狀態。

派工時，先檢查所有訂閱預留。再次查詢可用額度時仍逐筆驗證，只保留該訂閱尚未釋放的預留。帳本按序號核對估算及預留上限，只記錄可能因飽和加減而影響結果的扣減。建立 job 後再查一次帳本，沿用該交易實際取得的序號。同一筆預留跨 budget 的錯誤仍優先回報。量測記憶體時分開增加已釋放的訂閱預留和歷史分錄，同時比對成功寫入及失敗回滾後的資料。

```bash
cargo test -p thala-domain --lib dispatch_reservation_matches
cargo test -p thala-store --lib dispatch_reads_validate
cargo test -p thala-store --test dispatch
```

同批外連判定使用同一筆交易和序號。每列仍先檢查參數，首列才準備 SQL，失敗時整批回滾。用 `cargo test -p thala-store --test m5_egress_store` 核對錯誤順序、交易及列數。

寫入判斷呼叫和代理事件時直接取得列舉標籤。記錄判斷結果時先檢查兩欄型別，再解碼判斷點和借用的實際結果。可用 `cargo test -p thala-store --test m5_store_api shadow_result_checks_column_types_before_tags_and_json` 核對錯誤順序和交易回滾。

反覆寫入判斷輸入、代理事件、呼叫及結果時，重用同一連線的 SQLite 預備陳述式。先在寫鎖外編碼輸入與回覆，仍在原來的位置檢查錯誤。每筆交易各自更新序號與列數，驗證序號後依原有設定同步提交，才複製要回傳的紀錄。以 `cargo test -p thala-store --test m5_store_api -- repeated_shadow_writes shadow_writes_assign_returned_ids` 核對重複輸入、觸發器、交易回滾、回傳值與參數錯誤的順序。

讀取全部或待處理的判斷輸入時，先依序號和輸入識別碼排序列號，在同一份 SQLite snapshot 逐筆解碼。SQLite 欄位型別錯誤仍優先於內容錯誤。可執行 `cargo test -p thala-store --test m5_store_api shadow_input_scans` 核對順序、上限及錯誤優先順序。即使已找到最早可用輸入，仍會檢查後續資料。沒有可派送的輸入時，逾期判斷也要核對已移除的提供者。

同一輪檢查無路由的判斷輸入時，第一遍讀滿 32 筆才會在讀取交易中記下 `main.data_version`。同一連線在兩次查詢間只做讀取，且第二次核對時版本相同，便可重用第一遍的結果。若無法確認版本、允許髒讀、有附加資料庫或暫存物件可能遮蔽主表，就按原本流程重查。其他提供者的輸入與呼叫紀錄仍須逐筆驗證。可用 `cargo test -p thala-daemon --features test-support --lib judgment_provider::worker::tests::unrouted_` 核對。

```bash
cargo test -p thala-domain --lib comparison_
cargo test -p thala-domain --lib candidate_lineage_keeps
cargo test -p thala-domain --lib latest_stage_failure_matches
cargo test -p thala-domain --lib pending_evidence_keeps
cargo test -p thala-domain --lib criterion_evidence_preserves
cargo test -p thala-domain --lib evidence_order_falls_back
cargo test -p thala-daemon --features test-support --lib later_invalid_input_or_unrelated_call
```

同一筆 evidence 有多項審查結果時，依 claim 和 evidence 找出各項最新的判斷，序號相同取最後一筆。保持需要修正、重新審查、spec 問題和駁回的優先順序，駁回理由沿用原序。首次查詢 candidate ref 直接查找，重複查找較長的清單才按編號排序。子 claim 名稱須同時出現在 stage 輸入、驗收標準對應和已建立的子 claim 中，取交集後按名稱列一次。

```bash
cargo test -p thala-domain --lib -- finding_overrides candidate_refs_preserve integrator_names
```

同一個來源的多筆子 claim 產出共用追溯進度。沿實際來源走訪，命中後仍可繼續找前一代。查詢同一批 job 時，少量查詢直接核對，建立索引時保留重複編號與相同 attempt 的第一筆。派工和進度查詢仍按 stage 的原順序比對符合條件的產出。

取得目前選擇時，從後往前核對決定序號，保留同序號最後一筆。只需要最新 candidate 時直接取最大值。量測時分開調整 job 數、產出數、stage 數、選擇次數與來源鏈長度，核對同一 attempt 跨 stage、缺失來源、循環、選擇失效及並列順序。

```bash
cargo test -p thala-domain --lib -- job_lookup_keeps generate_select_matches producer_progress_requires latest_selection_keeps child_outputs_share_a_walk
cargo test -p thala-domain --test m5_wp16_child_claims
```

審查驗收標準時，已適用的審查沿用原順序。其餘 evidence 的診斷順序仍以整組是否都有序號來決定。選擇 candidate 時，逐一核對 selector 的 job、attempt 與驗收標準，同 ID 的 candidate 分別核對內容。同一筆 candidate 在這次選擇中只建立一次內容摘要，每筆審查仍核對所需的內容與時效。派工計算可用 budget 時，排除目前 stage 的 Ready job 預留帳戶，維持同序號的入帳順序。

只查詢 claim 在 merge queue 的位置時，保留到第一筆命中為止。後續資料仍逐列檢查欄位型別、UTF-8 及負序號，維持原有錯誤優先順序。量測時分開比較隊首、中段、末尾與不在隊列的 claim。

```bash
cargo test -p thala-domain --lib -- review_diagnostics_use_ selector_review_checks_ selector_review_reuses_ stage_dispatch_balance_keeps_
cargo test -p thala-store --lib queue_prefix_preserves_
```

驗證提交的 spec 輸入時，每次都核對 claim 的父節點、結案和 workflow。內嵌的 workflow 在同一個程序只計算一次識別值。查找以原始順序的第一筆為準。測試 `spec_inputs_use_the_first_matching_claim_even_out_of_order` 涵蓋反序、遺漏和重複 ID。

## 派工與限流

讀取 UID 租約與憑證授權時，直接從 SQLite 的文字欄位解碼，保留結果內需要的字串。同一查詢後面的欄位若有 SQLite 型別或文字編碼錯誤，仍優先於前面的資料內容錯誤。用 `test-store` 核對損壞案例，用 `compare-job-history` 核對整批及過濾後的輸出、耗時與記憶體。

派工、提交、git 操作、還原和健康檢查依原本順序讀取 gate，逐列核對 SQLite 型別、原因和序號，只保留尚未關閉的 gate。已關閉的記錄也會檢查文字編碼。若資料有誤，SQLite 欄位錯誤仍優先於先前的 JSON 或序號錯誤。監控仍取得完整歷史。用 `compare-dispatch-gates` 比對兩種讀取與原版的結果及錯誤。報告將沒有歷史、短記錄、長記錄和大量記錄分開列出。

從同一 claim 讀取 job 時只保存一份不超過 1,024 bytes 的輸入 JSON，遇到重複輸入才保留已解碼的值。逐列完成欄位型別檢查後，完整文字相同才能重用。每次查詢重新建立暫存，較長的輸入仍逐筆解析。

依執行中 job 的原順序選取各 stage 的工作。比對待派工動作時，保留原有的綁定衝突、同一 attempt 對應多個 stage，以及保留動作的估計用量和輸出位置。

讀取 SQLite 試跑資料時，將列舉標籤或摘要字串直接交給原有 JSON 解碼器。選填欄位仍區分 NULL 和空字串，無效標籤或摘要仍回報 JSON 解碼錯誤。用 `test-store` 和 `compare-provider-states` 核對。

讀取限流事件時依觀測時間和編號逐筆檢查。派工只留每個 provider 的時間與最晚的 retry-after 期限。凍結生效前的 retry-after 仍有效。連續 429 次數和累計冷卻時間從凍結安裝後推導，同秒成功先於 429。額外以亂序成功、重疊冷卻、未來事件的損壞欄位驗證期限和錯誤。

計算凍結或子 claim 的摘要時，從已按鍵排序的 JSON 移除頂層摘要欄，保留同名的巢狀欄位。判斷暫停時，每次都讀取及驗證最新凍結，沿用這次驗證的 builder 名單。暫停、成功紀錄和事件仍逐項檢查。使用 `test-throttle-suspension` 核對重疊冷卻、無凍結、名單變化與寫入失敗。

暫停判斷與試行報表依同一套規則彙整各 provider 的連續次數、累計冷卻秒數與結束時間，僅暫存從凍結生效到允許時鐘誤差上限的事件時間。附錄逐筆累計。範圍外的事件仍須通過全部欄位檢查，確認沒有事件時也會讀取成功紀錄。

TestPilot 的 `test-provider-throttle` 執行限流相關測試。`compare-provider-states` 對照完整讀取路徑，以 4,096 組輸入逐一比對推導結果及錯誤。另以不同記錄長度、事件數和完成數量分成五組，各量七對時間及峰值 RSS。

```bash
cargo test -p thala-domain --lib running_stage
cargo test -p thala-domain --test m3_pending_ready
cargo test -p thala-daemon --features test-support --lib --test m5_trial_gate --test m5_report --test m5_github -- throttle m5_thr
```

核對 ship candidate 的父節點時保留最早同名 candidate，並依序檢查是否循環。衝突解法先查上次命中的區段及其相鄰區段。反覆跨區段搜尋時，若輸入依起點排序就先用二分查找。無法直接確認涵蓋時才按檔名和起點建索引，記住同檔先前最大的終點。每個修改區段都必須由單一原始區段完整涵蓋，仍按輸入順序回報第一個違規區段。

## 試跑用量

比對 local gate 時直接核對 harness 和 model 兩個完整欄位。用量分組全部為空時，省去每列的索引配置。非空分組仍依順序檢查 local gate 計量限制及每筆用量的歸屬。

同一批 job 按原順序核對用量，只有第一筆符合條件時才準備明細查詢。下次呼叫重新核對讀取權限。依 harness、profile 和模型分組，保留未指定模型的共用列與重複列。對照臂樣本沒有 profile，必須能歸到唯一一列。先驗證所有 review 的完整性與歸屬，再依樣本順序讀取不可觀測用量的配對預留。兩臂的共用週額度仍按模型分別合計後換算。

量測時固定包絡列數，再增加 job、樣本和備註長度。比較用量、狀態文字與第一個錯誤。把產生資料與讀取檔案的時間和用量計算分開記錄。

```bash
cargo test -p thala-store --test m5_contract_plus trial_usage_
cargo test -p thala-daemon --features test-support --lib trial_envelope::
cargo test -p thala-daemon --features test-support --test m5_trial_gate control_usage_
```

## 報表

彙整報表時，仍先逐筆解碼所有介入紀錄，未歸屬的損壞資料也會回報。依根 claim 與子 claim 建立項目索引，再按原先的序號與識別碼順序分給各項目。只有同一筆屬於多個項目時才複製。未計入的種類保留在明細，總次數和相異種類數各自計算。

讀取多個 claim 的時鐘、觀測資格、審查和重做次數時，重用同一連線的 SQL 敘述。每次仍會重新綁定參數並讀取當下交易的資料。介入紀錄先逐欄檢查 SQLite 型別及文字編碼，再解碼內容。每批最多 128 筆，分配後逐批釋放暫存空間。以 `test-store` 核對 257 筆跨批次的次序、指定一筆和讀取全部的錯誤，以及同一連線建立暫存表和回滾後的結果。

`compare-cohort-interventions` 以五份合成資料庫各執行五對交錯讀取。每對沿用同一資料庫與 CPU，兩版各開一個新程序。測試涵蓋沒有根 claim、單一 claim 的長短紀錄、沒有介入的 128 組，以及 512 組共 32,768 筆介入。計時只含報表載入。比較全部輸出的摘要，包括同序號的順序、計數、未計數項。峰值 RSS 包含開啟資料庫及輸出摘要。

同一份唯讀交易內，附錄逐個 claim 讀取一次 job 和 job result。讀不到 job 時，依賴完整 job 清單的兩個計數顯示無資料。任一結果損壞時，登入失效計數顯示無資料。任一來源損壞都只撤回該 claim 的 gate 範圍。依 job 查詢選模紀錄只重用 SQL 敘述，每次都重新讀取並解析當前資料。

報表的樣式檢查若同一段有大量可能的起點，會逐位元組檢查。較稀疏時分組搜尋大小寫字母及標點，輸出仍按代號順序。八項都命中後，仍完整讀至檔尾並核對摘要與讀取錯誤。用 TestPilot `compare-evidence-files` 比較兩版的分段行為和檔案結果。

訂閱對帳按預留編號讀取。多筆訂閱共用同一個編號時，仍依原查詢選取訂閱，避免重複計入金額。每筆 budget 重用同一份收支明細。計算尖峰並行數時按啟動時間走訪 job，以結束時間最早者優先移除，起訖相接或長度為零的區間不重疊。

模型表現統計依接受序號與 evidence ID 選出各 gate 和審查 stage 的第一筆，再讀取該筆審查內容。可在同一批合成資料增加每筆審查大小及不同 candidate 數量，分別檢查排序和查找成本。

```bash
cargo test -p thala-store --test m5_store_api -- reservation_audit parallel_window
cargo test -p thala-store --test m6_model_performance
```

逐列讀取 `watch.jsonl` 並保留報表需要的負載值和其他列數。任一處 UTF-8 無效時，整份取樣沿用讀取失敗的結果。gate 範圍按 job 和 attempt 配對，若較後的列有誤，只捨棄該 claim 的範圍。登入失敗總數遇到資料錯誤時仍標記為無法取得。

X3 逐列檢查 job result 的原始文字，遇到無法解析的 JSON 也照常比對 build ID。重啟計數使用每個 claim 和 stage 的最大 attempt。重複出現同一個 runtime instance 時，取凍結安裝後第一筆符合的變更。逐列核對每個 runtime instance 的五個欄位，包括安裝前與沒有待判斷 job 的情形。若後一筆晚於安裝，前一筆即使早於安裝也要計入。遇到第一次重啟時才整理待判斷的 job，後續從排序的啟動清單找出受影響的 job。這些資料只在本次報表中使用。

定稿時分段核對現有檔案，同一次讀取同步計算 SHA-256 與檢查 F-SEC1。保留跨段的前後文，到檔尾再判定尚未檢查的位置。找到符合項目仍讀到檔尾，保留錯誤與代碼順序。可用 `cargo test -p thala-daemon --features test-support --lib -- evidence_digest_and_patterns evidence_read_error` 驗證短讀、跨段規則與中途錯誤。

以 `cargo test -p thala-daemon --features test-support --test m5_report` 驗證輸出，再執行 `cargo test -p thala-daemon --features test-support --lib -- report::` 和 `cargo test -p thala-store --test runtime_facts result_acceptances`，檢查重啟、損壞欄位和取樣邊界。

報表的 evidence 草稿先排除與任何認證視窗都不相交的 job，再按開始時間、job 編號與嘗試次數降序挑選配對。先查能否沿用已收錄的 job，新增數量相同時保留第一對。每一對都要通過原有的 job、UID、時間、repo 和根 claim 檢查。定稿時仍獨立核對。

簽收稽核保留稽核窗外的計數。多次查找大量操作時，先按操作編號排序，在同編號中比對簽收並重算內容摘要。沿用 hook 的 JSON 格式，連續 ASCII 直接送入 SHA-256，DEL 及非 ASCII 字元仍按 UTF-16 跳脫。

```bash
cargo test -p thala-daemon --features test-support --lib cli_m5::
cargo test -p thala-daemon --features test-support --test m5_report --test m5_ops_hook_scripts
```

模型報表按 claim 和 stage 各求一次最早接受的審查序號，保留並列的 evidence。按原來的順序逐筆讀取全部審查，未列入統計的後續資料若損壞仍回報錯誤。量測時分別增加同一組的審查次數、無關的 evidence 筆數與單筆審查大小。

一般 gate 輸出的完整行可一起掃描 PEM 標記。保留不完整的尾行、失敗測試、panic 與其後首個非空行的處理。核對 job 環境覆蓋同名設定時也測試空字串。

```bash
cargo test -p thala-store --test m5_store_api r23_model_evidence
cargo test -p thala-daemon --features test-support --lib -- gate_findings feedback::
```

### 主機稽核與 evidence 清單

續寫時在原有檔案鎖內逐行驗證 UTF-8，保留最後一筆非空紀錄及檔尾換行情形。凍結安裝前檢查和清單回讀以 64 KiB 分段計算檔案摘要。`test-host-audit` 涵蓋不同換行、空白、較早的 UTF-8 錯誤、檔尾改動與記憶體用量。`test-ops-scripts` 執行主機腳本整合測試。

`compare-host-ops` 產生 1,048,576 筆相連的稽核紀錄，固定最後時間晚於測試時鐘，檢查追加內容、序號、前筆摘要及交付簽收的參數。只有容器簽收由測試替身接手。`compare-host-manifest` 驗證含一個 1 GiB 稀疏檔案的清單，檢查兩版輸入未被改動。兩項案例都只計算實際指令的時間和峰值 RSS，排除產生合成輸入的時間。

## Core 鎖探測

Unix 上 daemon 探測 Core 鎖成功後立即解鎖，以免同時啟動的子程序繼承檔案描述元，讓探測用的鎖持續到子程序執行新程式。Core 自己持有的鎖不受影響。用 `cargo test -p thala-daemon --bin thala-daemon core_lock_probe_` 核對描述元仍有副本及另一個 Core 持有鎖的情境。

## 容器監看

擷取事件和診斷訊息使用不同的管線。測試在原有五秒期限內等到診斷檔有內容，仍核對每個檔案的權限與診斷文字。

`thala-ctl m5 egress-capture` 每次都重新讀取狀態檔。一般短檔由 Bash 直接取第一個符合的欄位，保留等號、反斜線與空白。檔案缺失、過長或含特殊位元組時沿用原有管線與錯誤輸出。收到 extcap 診斷時才載入對應的正規表示式。分段訊息仍須在原來的一秒內補齊整行。

`thala-ctl m5 watch` 每輪取樣時收集一次呼叫端的函式定義，在一個 Bash 子程序內查詢含有 heredoc 的函式來源。若準備失敗，各指令自行收集。磁碟警示由產生取樣紀錄的 Python 程序一起回傳。該輪磁碟空間不足時，交接程序沿用同一份函式定義。單獨呼叫交接程序時重新收集。檔名間以 NUL 分隔，保留路徑內的空白和換行。每次呼叫仍有各自的私有暫存目錄、來源檔案、覆寫函式和期限。使用 `strace -f -e trace=process` 可核對子程序數。

```bash
python3 -I -B -m unittest discover -s scripts/tests -p p13_batch1.py
cargo test -p thala-daemon --test m5_thala_ctl_scripts --test m6_a4_direct_ctl --test m5_egress_capture_scripts
```

## 判斷請求

在同一份合成資料和相同的 HostFacts 下執行 `thala trial preflight --format json`，分別增加外連樣本、無關的代理事件及已配對的回覆。核對兩版的全部檢查內容、錯誤輸出、退出碼與資料庫內容。另跑 `thala trial judgment-status`，核對無回覆、拒絕列、繞過代理、損壞資料和時窗邊界。

就緒檢查在查詢完成後才讀取時鐘。連續遞增且相距不超過 60 秒的樣本，兩端的有效區間即可涵蓋中間各筆。Docker 探針樣本不能證明取樣器存活。最近一次繞過代理的樣本和最近一次代理拒絕各自保留。上述兩個指令和外連判定在掃描歷史時採用相同的連線分頁快取建議。

在交易中且連線可以隔離讀取時，判斷紀錄的結果、同意、不同意、不可用及待處理數由同一次查詢計算。每個 provider 的結果各算一筆，沒有任何結果的輸入只算一次待處理。自動提交時維持分開查詢。收集曾有呼叫的 provider 名稱時，逐列檢查、去重，略去呼叫的排序。匯出與依輸入查詢仍依原序回傳。

派工按紀錄序號與輸入 ID 保留每個路由最早的輸入，再依序號、判斷點與 provider 選出一筆。每條路由仍依序檢查，只有要處理的逾期輸入需要排序。同一輪若沒有需要寫回的逾期輸入，且連線可隔離讀取、提交版本相同，才重用這批結果。等待代理寫入時，已核對過整批仍無符合事件，版本未變便沿用先前結果。遇到多筆符合的事件仍要讀到最後，避免漏報損壞。各次等待間隔與期限照舊。

查詢 provider 的一小時呼叫數和 UTC 當月費用時只重用 SQL 預備陳述式。每次重新綁定時間界線及 provider。兩個子查詢保留原文，讓非整數費用的 SQLite 欄名和錯誤訊息也維持一致。

處理逾期輸入時已經逐列核對呼叫紀錄。這一輪沒有回寫，且讀取隔離和版本檢查都通過，派工就只需依輸入和 provider 重讀呼叫。若其他連線有提交，或查詢失敗，仍重新核對全部紀錄。讀取量測凍結時借用 SQLite 的文字，依原順序檢查欄位型別、JSON 和整數範圍。

比較 `thala shadow export --since SEQ` 時，兩版讀取同一份隔離資料庫，分別傳入第一筆以前、輸入、呼叫與結果各自的序號，以及 `18446744073709551615`。逐位元組比對輸出與錯誤，並核對退出碼。舊列仍要通過驗證，符合游標的資料才留到輸出。外送掃描會檢查原始位元組與解碼後的字串，匯出的物件鍵另行掃描。比對包含跳脫字元、相鄰字串、重疊命中和非 UTF-8 輸入。

保存 plan 和判斷請求時核對正式寫入的 JSON 位元組及摘要。請求摘要不符時，保留原本的錯誤和序號。

每次讀取最多 8 KiB。前 65,537 bytes 用於解析回覆和判定是否超過 64 KiB，其餘只保留末尾 2,048 bytes，以取得 curl 輸出的連線狀態。Linux 沿用短指令的子程序退出通知，逾時仍會終止並回收原程序組。

下列測試涵蓋回覆長度與分段邊界、金鑰隔離、逾時及代理拒絕原因。模擬 curl 讀完標準輸入後才通知測試開始檢查。代理會先關閉連線再寫入事件，依序發送的請求都要收到回覆和對應事件。

```bash
cargo test -p thala-daemon --features test-support --lib cli_m5::trial_preflight::
cargo test -p thala-daemon --features test-support --lib judgment_provider::worker::
cargo test -p thala-store --test m5_store_api -- judgment_provider_ids shadow_audit_counts_pending_inputs unordered_shadow_scan
cargo test -p thala-store --test m5_store_api plan_and_shadow_preserve_canonical_bytes_and_digests
cargo test -p thala-store --test m5_store_api -- judgment_calls_for_shadow measurement_freeze_views
cargo test -p thala-daemon --features test-support --test m5_shadow
cargo test -p thala-daemon --features test-support --lib judgment_provider::scan::
cargo test -p thala-daemon --features test-support --lib judgment_provider::jev::
cargo test -p thala-daemon --features test-support --test m5_judgment_provider --test m5_judgment_proxy
```

## Skill 目錄

先按作業系統的原始檔名排序，再按原有規則檢查路徑與正規化。計算摘要時若名稱或完整路徑已排序，直接沿用原順序。未排序的輸入仍保留同名項目的相對順序。

建立 job 時直接借用該次推導所讀的清單。plan 驗證和派工用名稱或 digest 查找第一筆符合的項目，與用量計價共用查找方式。即使清單未排序、存在同名或同 digest 的項目，仍按原來的順序回報錯誤。名稱解析只採用第一筆，移除採信時的舊 digest 則涵蓋全部同名項目。量測時分開記錄少量指定、全數指定、反序清單與重複名稱。

```bash
cargo test -p thala-domain --lib --test s9_skill_pinning
cargo test -p thala-daemon --features test-support --lib skill
cargo test -p thala-daemon --features test-support --test skills
```

## 設定檔與安裝

CLI 只展開選中的多層子命令，保留頂層說明、各層 `--help` 與全域 `--config` 的位置。退役盤點按 claim 彙整仍有效的 ship ref，取名稱排序的第一筆。讀取 release 歷史時逐列驗證 SQLite 欄位，維持欄位錯誤和 JSON 錯誤的回報順序。

```bash
cargo test -p thala-daemon --features test-support --lib -- nested_help_preserves cli_m4::retire_inventory
cargo test -p thala-store --lib -- release_history_checks provider_tags_preserve
```

交接核對 marker 與 evidence、退役記錄檔案摘要時，按各自原有的規則開檔。分段計算 SHA-256 與實際讀取的長度，讀取中斷則重試。需要解析的 JSON 仍讀取完整內容。以空檔、短檔、跨讀取邊界及大型檔案比較摘要、長度及峰值記憶體，另驗證目錄、符號連結與缺少檔案時的結果。

```bash
cargo test -p thala-daemon --features test-support --lib -- installer::handoff_tests installer::retire_ports_tests installer::retire_exec_tests installer::retire_stage_tests
```

Linux 等候短指令、gate、隔離探針、Docker API 的 DNS 查詢和帳號查詢結束時，使用 `pidfd` 接收子程序退出通知。若無法取得描述元或等待就緒失敗，沿用原本的等待間隔。喚醒後仍由 `try_wait` 取得狀態。帳號查詢要同時取得退出狀態並讀完輸出，保留共用期限。可分別執行 `cargo test -p thala-daemon --lib platform::tests::` 與 `cargo test -p thala-daemon --lib deployment::inventory::`，檢查非零退出、強制回收、繼承管線和提早關閉輸出。

`gh` 和安裝流程的 `thala-ctl` 查詢各使用兩個執行緒，同時讀取標準輸出與標準錯誤。兩個執行緒讀完才通知等待者。程序退出和讀取共用同一期限。如果子程序退出後仍有後代持有管線，到期時沿用原本的程序群組清理。可用 `cargo test -p thala-daemon --features test-support --lib -- platform::tests:: x8_gh_ c9_ctl_target_ docker_probe_resolver` 核對。

探索 harness 時也會在 Linux 使用退出通知。若程序已退出而後代仍持有標準錯誤管線，會等候剩下的輸出，沿用每輪最多 20 毫秒與原本的總期限。以 `cargo test -p thala-daemon --features test-support --lib --test github_refresh -- linux_discovery_` 檢查兩條管線、非零退出及逾時後的回收。

`test-install-host` 核對安裝期間停用與恢復主機服務的行為。`compare-installer-processes` 在 Linux 同一處理器上交錯清查兩版的程序清單，每輪必須找到量測程序並確認 PID、UID、啟動 ticks 和命令列。主機上的程序數會變動，報告同時列出整批經過時間、CPU 時間及按各次實際筆數換算的每筆 CPU 時間。量測程式不輸出其他程序的命令列。

設定檔和 harness 指令表保留原有的 JSON 解析器與錯誤位置。Linux 安裝流程每次讀取程序命令列的前後都核對身分，重用讀取空間。讀取 procfs 時不依賴檔案大小，持續讀到結尾。程序狀態依最後一個右括號定位，逐欄取得程序身分。可用 `cargo test -p thala-daemon --lib process_entry_tests` 檢查長命令列、非 UTF-8 名稱與缺少欄位的情況。寫入安裝紀錄時，排空緩衝區後依序同步檔案、重新命名、同步目錄。可用下列案例檢查跨緩衝區的解析錯誤、寫入中途失敗和程序身分。

```bash
cargo test -p thala-daemon --features test-support --lib -- \
  config_reads_across_buffers journal_writes_keep_pretty_json system_host_checks_units
```
