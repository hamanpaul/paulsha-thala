# m5-isolation-egress r89 雲端報告

- 基準 HEAD：`67b616a66b4c4aea85b341f7bbed36d2f0626092`（相符）
- 新 commit：`6227e3c6a9e2935d1da6493aa8d37b4abfce4acd`（已推 `wt/m5-core/m5-isolation-egress`）
- 執行身分：非 root 使用者 `builder`（toolchain 複製到 `/opt`，`CARGO_HOME=/tmp/builder-cargo`）；已安裝 `gcc-mingw-w64-x86-64`

## 處理的 finding

WP8 review6 #1（high）：AgentExited 檢查點判出 Leak／Residue／Diverged／Missing（探針本身沒失敗）時不寫 `isolation_incidents`。

### 修法（照編排者 10-30 裁決）

- `crates/thala-daemon/src/uid_lease.rs` `record_agent_exited_at_tree_exit`：`record_agent_exited_once` 回 `Ok`（本 tick 才寫列，或先前 tick 已寫列）之後，呼叫 `job_isolation_verdict`；非 Clean 就 `record_isolation_incident(phase='agent_exited', kind=leak/residue/diverged/missing)`。這一步在 `mark_uid_processes_cleared` 之前，fail-closed 規則與原本相同：事故寫入失敗就回 `Err`、不寫清除標記，下一個 tick 不重跑探針，只沿用已寫入的列重新判定並補寫事故。探針失敗走原本的 `probe_error`／`probe_rejected` 路徑，行為不變。
- `crates/thala-daemon/src/isolation_run.rs`（同 crate 的相鄰檔，WP8 模組）：新增 `pub(crate) fn verdict_incident`，負責把判定對應到事故的 kind 與說明。`store_derived_doctor_entries` 的 detail 改用這個函式，字串完全相同。
- `crates/thala-daemon/src/harvest.rs:438～`：只更新註解。容器模式的收取以清除標記為前提，而清除標記只在事故寫入之後才寫，所以 harvest 不再重複寫事故，維持 root daemon 單一寫入者；harvest 照舊判 `Failed(Sandbox)`。

### 測試（先紅後綠）

- `uid_lease::tests::tree_exit_probe::m5_iso10_tree_exit_verdict_records_agent_exited_incident`（單元）：clean／diverged／leak／residue／missing 五種情況，驗證事故的 (job, claim, phase, kind)，以及 monitor inspect 的 `isolation_suspect`。修正前的失敗訊息：`diverged：[]`（right 應有一筆 `agent_exited`／`diverged` 事故）。
- `uid_lease::tests::tree_exit_probe::m5_iso10_tree_exit_verdict_incident_failure_keeps_processes_uncleared`（單元）：事故寫入失敗時不清除標記；下一個 tick 不重跑探針，補寫事故後才清除。修正前的失敗訊息：`判定事故寫入失敗須回報`。
- `m5_isolation_egress` 的 `m5_iso7_launch::m5_iso10_agent_exited_verdict_records_incident_blocks_claim_and_halts_launch`（整合，非 root）：情境是 job 已 launch、程序樹已結束，跑 `uid_lease::tick`。驗證四項：事故存在；claim 整張只剩 `Blocked(IsolationIncident)`；doctor 為 `IsolationLeak`；`launch_ready_jobs` 全域停派（其他 claim 的 job spawn 0 次、未取租約）。接著以真 CLI `thala trial isolation resolve` 裁決，驗證停派解除（spawn 1 次）、事故歷史保留。Clean 對照組則照常 launch。修正前的失敗訊息：`diverged：[]  left: 0 right: 1`。

## 驗收命令結果

| 命令 | 結果 |
|---|---|
| `cargo fmt --all -- --check`（gates fmt） | 通過 |
| `scripts/gates.sh . clippy`（`cargo clippy --workspace --all-targets -- -D warnings`） | 通過 |
| `cargo clippy -q -p thala-daemon --features test-support --all-targets -- -D warnings` | 通過 |
| `cargo clippy -q --workspace --all-targets --features thala-daemon/test-support -- -D warnings` | 通過 |
| `cargo clippy -p thala-daemon --features test-support --all-targets --target x86_64-pc-windows-gnu -- -D warnings` | 通過 |
| `scripts/gates.sh . windows`（check＋windows-clippy） | 通過 |
| `scripts/gates.sh . domain-deps` | 通過 |
| 新測試 filter（`m5_iso10_tree_exit`、`m5_iso10_agent_exited`） | 3/3 通過 |
| `cargo test -p thala-daemon --features test-support --lib` | 621 通過、1 失敗（環境因素，見下） |
| `cargo test -p thala-daemon --lib tree_exit_probe`（不帶 feature） | 7/7 通過 |
| `--test m5_isolation_egress`（含 iso7／iso4／parallel／egress_provider 子模組） | 64 通過、9 ignored（root／WP18） |
| `--test m5_iso6_isolation_cli`、`m5_residue`、`uid`、`m5_egress_verdict_cli`、`wp5_container`、`wp14c_r12`、`harvest` | 全部通過 |
| `--test m5_pi_vertex` | 3 通過、3 失敗（環境因素，見下） |

### 環境因素造成的失敗（與本項無關，已逐一判定）

1. `skills::periodic_scan_tests::s9_6_sync_skills_keeps_nested_symlink_boundary_and_invalid_entries`：`sync-skills.sh: line 43: rsync: command not found`，雲端容器沒有 rsync。本項沒有改到 skills.rs 與腳本。
2. `m5_pi_vertex` 三個 `s17_1_*`：`SP2 需要 Node.js …: NotFound`。測試的 PATH 限定為 `/usr/bin:/bin`，雲端的 node 在 `/opt/node22/bin`。本項沒有改到 pi 相關程式。

### 未執行（依 4b）

- 整包 `cargo test --workspace` 與 `cargo test -p thala-daemon --features test-support --no-fail-fast`（含 release.rs 等慢測試），由編排者在本機以非 root 完整重跑。

## spec_gaps

- 無新契約需求，沒有新增 pub 型別、欄位、表或 CLI 旗標。
- 觀察（不阻擋）：已 launch 的 attempt 帶有 `agent_exited` 事故時，UID 租約照 M4 路徑在收取與清理後釋放，不等事故裁決；ISO-1 的 cleanup 守衛只作用於未啟動的 attempt。這和既有的 `probe_error`／`probe_rejected` 型 `agent_exited` 事故是同一個生命週期，本輪沒有改動。是否要求已 launch 的 attempt 也要等裁決才釋放 UID，請編排者判斷。
- 觀察（不阻擋）：既有的 `m5_iso5_leak_marks_job_suspect_and_claim_blocked` 直接寫入探針列與清除標記，繞過 tree-exit，所以仍然只斷言 `JobRecoveryBlocked(Sandbox)`。本輪沒有改它的期望值，事故、停派與裁決路徑改由上面的新測試涵蓋。

## 未完成項目

- 無（本子任務 1/5 範圍內）。
