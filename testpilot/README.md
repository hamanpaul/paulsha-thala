# thala 的 TestPilot 案例

使用 Linux、Python 3.11 以上、Git、GNU time 和 repo 的 Rust 工具鏈。採用 [TestPilot Core 1.0.0](https://github.com/hamanpaul/testpilot-core/releases/tag/v1.0.0) 的 SDK 2.0。從 repo 根目錄執行。所有命令都能在另一份完整 checkout 重現。

## 安裝與驗證

```bash
bash testpilot/verify.sh
tp="$PWD/target/testpilot/venv/bin/testpilot"
out="$PWD/target/testpilot"
"$tp" --root "$out" list-plugins
"$tp" --root "$out" list-cases thala
"$tp" --root "$out" ./testpilot --case gate-domain-deps --repeat 2
```

安裝腳本驗證官方 wheel 的 SHA-256，在 `target/testpilot/venv` 安裝本次建出的 plugin wheel，離開 checkout 驗證案例探索、重複執行、錯誤分類和逾時。以路徑 `./testpilot` 執行時會讀取目前 checkout 的 plugin。從已安裝的 wheel 執行可用 `"$tp" --root "$out" run thala --case gate-fmt`。換了程式或案例後，重新建 wheel 再執行。

## 選擇案例

每個 [YAML](thala_testpilot/cases) 對應一個案例，檔名去掉副檔名就是 `--case` 的值。可多次指定 `--case`。使用 Core 的 `--repeat` 重測。Core 逐案執行，各案例中的 Cargo、測試執行器和 gate 仍採用原本的平行方式。平行跑獨立工作時，為每個程序建立不同的 `--root` 目錄和 `THALA_TESTPILOT_TARGET`。比較耗時時，請固定 CPU 和系統負載。

| 要核對的項目 | 案例 |
| --- | --- |
| 工作區 gate，含測試、Python、格式、依賴、Clippy、Windows GNU 編譯 | `gate-all` |
| 工作區測試與 test-support | `gate-test` |
| Cargo 原始測試流程 | `test-workspace`、`test-workspace-all`、`test-daemon-support` |
| GitHub 實際退避時間 | `test-github-backoff` |
| 七個正式執行檔、ELF 各區段、CLI 和建置身分 | `release-native`、`release-x86-64` |
| 七檔壓縮順序與逐檔還原 | `release-archive` |
| 外連判定與 SQLite 寫入 | `measure-egress-dense`、`measure-egress-evidence` |
| 30,000 筆觀測的合成資料與 25 輪 tick 重讀 | `measure-snapshot-tick` |
| 認領、觀測與空白資料庫 | `measure-snapshot-facts`、`measure-snapshot-open` |
| 下一步、審查、Git 和 doctor | `measure-derive`、`measure-compare`、`measure-git`、`measure-doctor` |
| spec 輸入、skill、ship candidate 及訂閱額度 | `probe-spec-inputs`、`probe-skill-lookup`、`probe-ship-paths`、`probe-subscription-quota` |

```bash
"$tp" --root "$out" ./testpilot --case gate-test
"$tp" --root "$out" ./testpilot --case measure-egress-dense --case measure-egress-evidence
"$tp" --root "$out" ./testpilot --case measure-snapshot-tick --repeat 3
"$tp" --root "$out" ./testpilot --case release-native
```

Windows GNU 檢查需要交叉編譯工具鏈，不會啟動 Windows。x86_64 Linux 在其他架構需提供 Cargo 的 linker、runner、CC 和 AR。傳輸包案例另需 GNU tar 與支援對應指令集的 xz。原本的忽略條件、錯誤和時間限制照常生效。每個案例只嘗試一次，失敗留在當輪紀錄。

## 判讀與比較

Core 的報告在 `$out/plugins/thala/reports/`。正式比較前先確認各輪 `run.json` 的 `provenance.source_fixed` 是 `true`。可在另一個 worktree 執行相同案例，或以 `THALA_TESTPILOT_REPO` 指定待測 checkout。為兩邊指定不同的建置目錄，避免基準版與候選版相互覆寫。待測版本需具備案例使用的介面。

- `result` 只代表 YAML 的判定條件。失敗、缺少環境、設定無效與結果不明分開記錄。量測成功並不表示已達到效能目標。
- `artifacts/<案例>/<步驟>/commands.jsonl` 逐條記錄參數、結束碼、經過時間、CPU 時間和峰值 RSS。對應的 `.out`、`.err`、`.time` 保留輸出和 GNU time 原始數值。建置與準備資料另外記時。
- `metrics.json` 會記錄候選版 commit、來源樹和該案例的核對結果。`elapsed_ns` 包含啟動計時命令的時間，`peak_rss_kib` 是 GNU time 觀察到的最大常駐記憶體。多行程案例的 RSS 不可當作整個系統的記憶體總和。
- `samples.json` 的 `ns_per_op` 為各量測程式自行計算的操作耗時。tick 的 `tick_ms` 只包括重讀。報告中的整案時間包含編譯、資料建立和驗證。
- `binaries.json` 是各執行檔的實際大小、摘要和區段。`archives.json` 是傳輸大小。對照原版時分別計算同一項目的中位數，再以原版除以候選版。
- 輸出摘要取自 [效能量測](../docs/performance.md) 中相同輸入的原始結果。外連判定按 `verdict_id` 排序，排除執行當下才決定的 `recorded_unix`，核對其他欄位、輸出、錯誤與輸入摘要。

子程序使用獨立的暫存 HOME，只繼承需要的工具鏈及測試資源設定。重讀案例先自行建立合成 SQLite 資料庫，所有寫入都在測試目錄中執行。若命令逾時或中斷，保留結果未確認的狀態，不重新執行同一次嘗試。

## 基準與候選版對照

預設用本機 Git 的 `c3e5bb0b1bef2f79de677d3847c54babdca30ef8`。指定其他基準時將 `THALA_TESTPILOT_BASE` 設成完整的 40 位 commit SHA。兩個版本各有測試目錄、Cargo target 和暫存 HOME。基準版從本機複製到暫存目錄，量測範例以候選版的同一份程式碼執行。執行前請確認本機已有該 commit。

```bash
"$tp" --root "$out" ./testpilot --case compare-release-native
"$tp" --root "$out" ./testpilot --case compare-egress-dense --case compare-egress-evidence
"$tp" --root "$out" ./testpilot --case compare-test-inventory
```

- 每個 `measure-*` 均有對應的 `compare-*`。另有 `compare-release-native` 與 `compare-release-x86-64`。先跑基準，接著跑候選。輸出摘要或契約欄位不一致時保留兩邊的 `pair.json` 資料並回報失敗。各項倍率為基準值除以候選值。
- `compare-test-inventory` 執行兩版完整的 test gate，再逐個執行檔列舉測試和忽略項目，保留重複次數。計時只包含 gate。可在 `inventory.json`、`baseline/inventory.json`、`differences.json` 查看新增、移除與轉為忽略的測試。原有案例、目標或原本會執行的次數減少，以及忽略清單改變都會導致失敗。

## Monitor 與外連判定

以下案例都使用候選版的 Rust 函式庫或正式 CLI。量測程式使用各自版本的 release 最佳化設定。搭配相同來源的成對量測時，同一個 TestPilot 程序會重用暫存的基準原始碼以避免重編譯。程序結束時移除暫存目錄。完整測試另外複製 checkout。

| 案例 | 核對項目 |
| --- | --- |
| `monitor-status`、`monitor-history` | 34 組狀態和 11 組歷史查詢。用 Unix socket 驗證回覆、錯誤、後續請求、EOF 和 4 MiB 上下各一個 byte |
| `monitor-stream`、`monitor-large`、`monitor-pages` | 分段讀寫與 230 筆請求、7 組大型回覆、和原版逐頁比對 476 組分頁及錯誤 |
| `monitor-subscriptions`、`monitor-events` | 四組共 81 個訂閱者，驗證前後兩次通知，另從 30,000 筆觀測查詢 120 次事件 |
| `egress-brief`、`egress-packed`、`egress-reverse`、`egress-common` | 短 job、重疊 job、逆序事件、共用遠端位址 |
| `egress-loopback`、`egress-shared`、`egress-dnsnew` | 每組含 1,200 輪、每輪 1,024 個 socket 的額外取樣 |
| `egress-lookups`、`egress-proxymix`、`egress-denied`、`egress-gate` | DNS、代理、被拒位址和 gate 的結束碼、錯誤及寫入 |
| `compare-egress-proxy`、`compare-egress-direct` | 分別以 512 和 128 個固定種子產生資料。四個獨立目錄平行驗證。每份資料在兩版各執行三次，驗證反向輸入、重送、錯誤摘要與資料庫累積結果 |

`replies.jsonl`、`closures.jsonl` 和 `subscriptions.json` 分列各次請求或訂閱群組的量測。monitor 行程和查詢程式分開時，服務的尖峰用量來自 Linux 的 `VmHWM`。固定種子的外連比對在 `part-*/seeds.jsonl` 留下輸入摘要，遇到差異時另存兩份請求和前後的資料庫紀錄。
