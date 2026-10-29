# m5-fault-gate r19 雲端報告（停工）

## 結論
停工，未修改程式或測試，未提交、未推送 wt/m5-core/m5-fault-gate。本輪子任務 WP17-15（driver 的注入 claim 建立、cohort active 閘、F-INJ-12 容器版）detail 首行的前置「需等 m5-trial-gate（WP4）合併」在本分支不成立；而且 detail 所說「已在 feature/m5-core」的命令與欄位，有兩項在任何看得到的分支上都不存在。

## 做了什麼
1. `git fetch origin wt/m5-core/m5-fault-gate`、`git checkout -B wt/m5-core/m5-fault-gate origin/wt/m5-core/m5-fault-gate`；HEAD = `9c2a6013012e34ecc8374750be5ce3dd285fd73b`，與指定值一致。
2. 讀了 `docs/m5-spec.md` §11.3～§11.5、§4.14、§5.1 第 3 點、§5.4、§5.9、§13.2 WP4／WP17 列、§14.3e（m5-owner-41／-49），以及 `docker/tests/m5_trial_driver.py`、`m5.sh`、`m5_fault_gate.py`、`m5_fault_gate_regressions.py`。
3. 檢查前置（只讀）：
   - 本分支：`crates/thala-daemon/src/cli_m5/mod.rs` 的 `M5Command::Trial(StubArgs)` 仍是 WP0 stub，執行時回「尚未實作」、退出 2；沒有 `cli_m5/trial*.rs`。`git merge-base --is-ancestor origin/wt/m5-core/m5-trial-gate HEAD` → 否；兩者 merge-base 是 `0698ef4`。本分支最後一次同步 feature/m5-core 是 `9747ce9`（第二親代 `0698ef4`）。`feature/m5-core` 不在 remote 上，看不到。
   - WP4 分支 tip（`origin/wt/m5-core/m5-trial-gate` = `e5c6648`，r73）：有 `trial freeze install --file F`、`trial lane open --kind fault_injection --reason R --signoff S --scenario INJ-nn`（成功輸出 `OK lane=<lane_id> kind=… signoff=…`）；store 有 `submit` 寫 `claim_lanes` 的 API（`write/m5.rs`）。**但** `cli.rs` 的 `Commands::Submit` 沒有 `--lane` 旗標（WP4 分支沒改 `cli.rs`）；`thala status --json` 也沒有任何 lane 欄：`ClaimStatusView`（`projection.rs:375`，`deny_unknown_fields`）沒有 lane 或 target 欄，WP4 分支沒改 `projection.rs`。
4. 基線檢查（無改動，只作參考）：`python3 -m py_compile docker/tests/m5_trial_driver.py` → OK；`bash -n docker/tests/m5.sh` → OK；`python3 -I docker/tests/m5_fault_gate_regressions.py` → 14 tests OK。

## 停工原因（逐條）
1. 本分支沒有 WP4：容器內 `thala-ctl exec trial freeze install`／`trial lane open` 都會回「尚未實作」。detail 要求「以合併後實際命令與欄位為準」，但本分支沒有可依據的合併結果。
2. `thala submit --lane L` 的 CLI 接線（§4.14、J15；§4.15a 2026-10-22 裁決歸 WP4）在 WP4 tip 也不存在。driver 若要提交注入 claim 就得自己假設旗標形狀，或直接寫 SQLite，兩者都被禁止。
3. 「status 的 lane 欄」不存在，規格也沒定義。`requires_no_cohort_active` 要讀 status、找「無 lane 的 active claim」；`StatusView`／`ClaimStatusView` 目前只有 claim、running_jobs 等欄。新增欄位屬新 pub 欄位（只由 WP1 交付，§13.1），本包不得擅定。
4. fake 模式要安裝測試凍結，但 WP4 的 install 會檢查以下各項：(a) `freeze_digest`，要用 Rust `freeze_digest()` 重算；(f) `rc_build_id`＝目前 Core release；(g) copilot 路由或豁免簽註；(i) `THALA_BUILD_SOURCE_TREE` commit，且受管 repo 的 trial／inject 分支 tip 都等於它；(j) tier 表已載入。另外還要 price-table.json，以及至少 12 筆的 issues.json。其中 build-id 與 source tree 每個 image 都不同，放在 `docker/tests/fixtures` 的靜態凍結檔滿足不了。在 Python 重做 `Digest::of` 的正規化序列化，等於新增檔案格式契約，所以這屬於規格缺漏。

## 驗收命令
- `python3 -m py_compile docker/tests/m5_trial_driver.py`：OK（基線，無改動）
- `bash -n docker/tests/m5.sh`：OK（基線）
- `python3 -I docker/tests/m5_fault_gate_regressions.py`：14 tests OK（基線）
- cargo fmt --check、各條 clippy（含 test-support、Windows target）、cargo test：未執行（本子任務只改 Python／bash，且沒有改動）
- windows gate：未執行
- 容器案例 `m5.sh … --case F-INJ-12`：實作者不得執行 docker；也沒有可跑的實作

## spec_gaps
1. WP17-15 依賴 WP4 合併進 feature/m5-core，再同步進本分支；目前本分支 HEAD 不含 WP4。
2. `thala submit --lane L` 的 CLI 接線（歸 WP4）在 WP4 tip 缺席；需 WP4 補上，或編排者指定負責包。
3. cohort active 判定需要可讀的 lane 資訊。請裁決做法：(a) 由 WP1／WP4 在 status 加欄位（需寫進規格 code block）；或 (b) 改用既有唯讀命令（例如 `trial lane` 的列表或 `report`），並指名命令與輸出欄位。
4. fake 模式凍結安裝的來源需要裁決：(a) image 內 test-support 的凍結產生器；(b) 由某個 thala 命令依當下 build-id／source tree 產出凍結檔與 digest；或 (c) 允許 driver 在 Python 重算 digest，並把正規化序列化寫進規格。同時要指定 fake 模式的 tier 表、price table、issues 與 copilot 豁免簽註怎麼備妥。
5. 附帶觀察（不屬本項，未改動）：`docker/tests/m5_fault_gate.py` 的 `host()` 不啟動容器、不執行 `inside`，直接印 `PASS F-INJ-13`。這違反「未實作一律 FAIL，不得當 PASS」，建議另派子任務處理。

## 未完成項目
- WP17-15 全部：driver 的凍結安裝（fake）、`fault_injection` lane 開啟、`inject/<INJ-nn>` 注入 claim 提交（target＝inject_branch）、`requires_no_cohort_active` 的 status 讀回與 `QUEUED`（precondition_met=false、退出 3）、F-INJ-12 兩例容器版、`m5.sh` 調度表的 F-INJ-12 項、對應離線回歸測試。
