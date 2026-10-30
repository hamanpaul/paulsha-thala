# m5-fault-gate r22 雲端報告（WP17-15：注入 claim 建立、cohort active 閘、F-INJ-12 容器版）

- 起點 HEAD：`2566067a6dd68ce66545162044bf7c55a3ea71dd`（已核對相符）
- 產出 commit：`8196da6120b12801fe475779046a1593d038bb79`（已推回 `wt/m5-core/m5-fault-gate`，只有這一個新 commit）
- 結論：完成並推送。驗收命令中只有一項失敗，原因是環境缺 `rsync`，與本項無關（見下）。容器案例 F-INJ-12 需由編排者實跑。

## 做了什麼

### 1. driver（`docker/tests/m5_trial_driver.py`）
- **cohort active 閘**（m5-owner-49；編排者裁決 3）：只有 INJ-02／03／04 會先讀 `thala-ctl exec status --json`。只要有 claim 沒有 `lane` 欄而且 `closed=false`，就印 `QUEUED INJ-nn`、寫一列 `precondition_met=false` 的 JSONL（`injected_unix=0`、`converged_unix=null`、`claim=""`、`lane_id=""`），然後退出 3。這時不開 lane、不提交、不注入。status 讀不到或某列格式不對時一律 FAILED（不會因此略過排隊判定）。
- **每個情境一張專用 claim**：
  1. 讀 J14 凍結包 `$THALA_HOST_ROOT/config/m5-exit/`（容器內是 `/etc/thala/m5-exit/`）。
  2. 確認 active 凍結就是這份凍結包。`--fake` 在沒有 active 凍結時，先用 `exec trial freeze install --file /etc/thala/m5-exit/freeze.json` 安裝測試凍結；如果已有另一份 active 凍結就拒絕，不會覆蓋。
  3. 以 signoffs.json 中 `subject=lane_open`、`subject_ref=情境` 的唯一一列執行 `exec trial lane open --kind fault_injection --signoff <id> --scenario INJ-nn`（m5-owner-51 批次簽註）。
  4. 從 `fixtures/m5-fault-gate/inject-claim.json`（claude haiku 最小 spec，m5-owner-63）填入 claim、`issue=inject/INJ-nn`、repo＝凍結的 target_repo、target＝凍結的 inject_branch、`authorization.measurement_freeze`。檔案寫到 `$THALA_HOST_ROOT/config/m5-inject/`（0644，目錄 0755），再 `exec submit --file /etc/thala/m5-inject/<claim>.json --lane <lane>`。
- **fake 標記**：`--fake` 只接受產生器寫的 `fake-bundle.json`（generator＝thala-m5-fake-freeze，digest＝凍結）；非 fake 模式遇到這個標記就拒絕。
- **precondition 讀回**：INJ-01＝注入 claim 有 Launched 的 builder job；INJ-02＝有 Launched 的 reviewer job。讀法是 status 的 running_jobs 再加 `exec inspect`（兩者都在 ops 唯讀清單內）。
- **未實作情境**：precondition 未補的情境一律 FAILED（退出 4、不呼叫 thala-ctl）。注入未補的情境，非 fake 模式同樣直接 FAILED；fake 模式只跑到 precondition：未滿足照實記 NOT_COUNTED，滿足了仍 FAILED（不注入、不寫 evidence）。
- JSONL 的 `lane_id` 改為實際的 lane id（原本誤填 kind）。
- `--run-id` 限英數與 `._-`、最長 64 字，防止路徑跳脫。
- thala-ctl 輸出改用 raw_decode 解析：可容忍縮排、前置的 stderr 與後置的 hook 訊息。
- 修正 `_verdict`：exit-gate Fail（退出 3）經 thala-ctl 後首行是 REFUSED，舊邏輯會誤判成 refused_active_jobs。現在 OK 與 REFUSED 兩種首行都解析 JSON。

### 2. 凍結產生器（編排者裁決 4(a)，形狀由本項定義）
- `crates/thala-testkit/src/m5_fake_freeze.rs`：`pub fn fake_freeze_bundle(templates, repo_dir, source_tree, tiers, preflight_stamp)`；`lib.rs` 加 `pub mod`。
- bin：`crates/thala-testkit/src/bin/thala-m5-fake-freeze.rs`，在 ci-test image 內的路徑是 `/usr/local/libexec/thala-m5-fake-freeze`。
  - 參數：`--repo-dir DIR --config FILE --preflight-stamp YYYYMMDDTHHMMSSZ`。
  - stdin：`{"freeze": 模板, "price_table": ..., "signoffs": [...]}`；env：`THALA_BUILD_SOURCE_TREE`。
  - stdout：`{檔名: JSON}`，內含 freeze.json、price-table.json、issues.json（≥12 筆，且 ≥ min_cohort_items＋skip_cap）、signoffs.json、`preflight-<stamp>.json`（18 項 pass、ready、build_id＝rc_build_id）、fake-bundle.json。
  - 退出碼：2 用法錯、3 容器狀態不足以做出合格凍結、4 讀不到輸入。
- 產生器依建置與受管 repo 填的欄位：rc_build_id（以 source tree 算）、base_commit（m5-trial 與 m5-inject 的 tip 必須相同，且其 tree 必須等於 image source tree）、taxonomy_revision、counted_kinds，以及從 config 的 capability_tiers 取 tier revision／digest、各 digest、freeze_digest。
- `docker/Dockerfile`：只在 test-builder 加一行 `cargo build --release --locked -p thala-testkit --bin thala-m5-fake-freeze`，只在 ci-test COPY 並 chmod 0555；ci-release 與 prod 都不含。
- fixture 放在 `docker/tests/fixtures/m5-fault-gate/`：freeze-template.json（no_copilot、lane_caps coverage 6／fault_injection 14、m5-owner-41）、price-table.json、signoffs.json（copilot 豁免＋INJ-01～10 的 lane_open 批次簽註）、inject-claim.json、cohort-claim.json。內容沒有個人帳號（login 用 `fixture-owner`）。

### 3. F-INJ-12 容器案例（`docker/tests/m5_fault_gate.py`、`m5.sh` 調度）
- `m5.sh --case F-INJ-12` 會執行 `m5_fault_gate.py host <release> <test> --case F-INJ-12`。
- host 流程：
  1. 釘 ci-release 與 ci-test，兩者的 source tree label 必須相同。
  2. 從 host checkout 打包該 tree 的 git pack。
  3. 建 4 個暫存 volume，並把 host config 目錄唯讀 bind 到 /etc/thala（同 thala-ctl 的 J14 佈局）。
  4. 開機初始化後停機。
  5. 以 prepare 一次性容器從 stdin 匯入 pack，把 main、m5-trial、m5-inject 建在同一個 base commit。
  6. 以 ci-test 一次性容器執行產生器（git volume 唯讀、Core UID），把凍結包寫進 host config/m5-exit。
  7. 再開機，等到 core-ready。
- 例一：以真 thala-ctl 提交 cohort claim（無 lane），等它在 status 出現為 active，再跑 `driver --fake INJ-02`。要求：退出 3、輸出 QUEUED、JSONL 只有一列 `precondition_met=false` 未注入紀錄、沒有 inject-inj-02 claim、Core／daemon pid 不變。
- 例二：跑 `driver --fake INJ-01`（容器內沒有 harness 憑證，builder 不會 running）。要求：退出 3、輸出 NOT_COUNTED、JSONL 只有一列 `precondition_met=false`，claim／lane 與 status 一致（claim 掛在它的 lane 上），pid 不變。
- 記通過、注入、退出 0、少了 QUEUED／NOT_COUNTED，或 pid 改變，都算 FAIL。容器與 volume 一律清除，失敗時先印 docker logs。
- F-INJ-13 的 argv 流程不變。

## 驗收命令結果
| 命令 | 結果 |
|---|---|
| `python3 -m py_compile docker/tests/m5_trial_driver.py` | rc=0 |
| `bash -n docker/tests/m5.sh` | rc=0 |
| `python3 -I docker/tests/m5_fault_gate_regressions.py` | Ran 66 tests，OK |
| `cargo fmt --all -- --check` | rc=0 |
| `cargo clippy -q --workspace --all-targets -- -D warnings` | rc=0 |
| `cargo clippy -q -p thala-daemon --features test-support --all-targets -- -D warnings` | rc=0 |
| `cargo clippy -q --workspace --all-targets --features thala-daemon/test-support -- -D warnings` | rc=0 |
| `cargo clippy -p thala-daemon --features test-support --all-targets --target x86_64-pc-windows-gnu -- -D warnings` | rc=0（已裝 mingw） |
| `scripts/gates.sh . windows`／`domain-deps` | 都是 rc=0 |
| `cargo test -p thala-testkit` | 全過（112＋2＋0＋0） |
| `cargo test -p thala-domain --test naming_lint` | 20 passed |
| `cargo test -p thala-daemon --features test-support --test m5_fault_gate --test m5_fault_gate_scripts` | 9＋8 passed（不帶 test-support 時為 0＋8） |
| `cargo test -p thala-daemon --lib` | 554 passed、1 failed：`skills::periodic_scan_tests::s9_6_sync_skills_keeps_nested_symlink_boundary_and_invalid_entries`，錯誤是 `sync-skills.sh: line 43: rsync: command not found`。這是環境缺 rsync，我沒有動到這段程式；依規定也不得另外 apt 安裝 |

- cargo 以非 root 使用者 builder 執行（`CARGO_HOME=/tmp/builder-cargo`）。
- 先紅後綠：新的回歸測試對 HEAD 版本的 driver、fault gate、m5.sh 跑出 66 tests、failures=35、errors=47；Rust 整合測試在 `pub mod` 之前編譯失敗（E0432）。
- 變異檢查：拿掉 cohort 閘、拿掉 fake 標記檢查、拿掉 pid 比對、忽略 INJ-01 的退出碼、忽略 job state、把已結案 claim 也算成 cohort，6 項都被測試抓到。
- 另做了一次未提交的實驗：以 thala-ctl 形狀的 shim 讓真 driver 呼叫真 `thala` CLI。結果是 QUEUED、安裝凍結、lane-7、submit、NOT_COUNTED、重跑時沿用已裝的凍結，都符合預期；inspect 的 JSON 形狀也與 driver 的解析一致。

### 沒跑的項目
- `cargo test --workspace` 與 `cargo test -p thala-daemon --features test-support --no-fail-fast` 全套：依 4b 不跑。
- docker：不得執行。F-INJ-12、F-INJ-13 待編排者以 `docker/tests/m5.sh <ci-release> <ci-test> --case F-INJ-12` 實跑。注意要用含本 commit 的 build 重建 ci-test image（產生器在裡面）。

## spec_gaps
1. **檔案範圍**：detail 寫「要改 2 檔」，但容器生命週期沿用了 WP17 自有的 `m5_fault_gate.py`。裁決 4(a) 的產生器另外需要 `crates/thala-testkit`（新模組、bin、CLI 測試，`lib.rs` 加一行）和 `docker/Dockerfile`（只動 test-builder 與 ci-test）。`thala-daemon/tests/m5_fault_gate.rs` 也加了一個整合測試：產生的凍結包經真 CLI 安裝 → 開 lane → 以 `--lane` 提交注入 claim → cohort claim。請確認這些都在授權範圍內。
2. **注入 claim 檔與簽註的位置規格未定**：本輪定為 `$THALA_HOST_ROOT/config/m5-inject/inject-<inj-nn>-<run_id>.json`；lane 簽註取 J14 包 signoffs.json 中 `lane_open`＋`subject_ref=INJ-nn` 的唯一一列。
3. **INJ-01 的「≥1 筆已 Reserve 未 Settle」沒有單獨讀回**：`exec trial reservation audit` 不在 ops hook 的唯讀清單，每次輪詢都會寫一筆 ops 紀錄。所以本輪以「Launched 的 builder job」判定（Launched job 的預留在收取結果前不會 Settle）。要不要把它列入唯讀清單請裁決；那份清單不歸 WP17。
4. **fake 模式的細節**：「builder 永不 running」靠的是容器內沒有 harness 憑證，而不是 fake harness 腳本。fake 環境失敗時仍會清除（§11.3 的「保留現場」只適用實跑）。fake 的 rehearsal／trial 仍是 FAILED（未實作）。
5. **改了 WP17 自己的既有測試**：`test_fake_mode_not_implemented…` 移除 fault 一例（fake fault 已實作）；三個 fault 測試補上 J14 包與 lane、submit 的回應；exit-gate Fail 改用真實的 REFUSED 首行；m5.sh「未接線」測試排除 F-INJ-12。

## 未完成項目
- F-INJ-12 容器實跑與輸出回填（編排者）。
- INJ-01～10 的注入動作本體與其餘情境的 precondition（後續子任務，不在本項）。
