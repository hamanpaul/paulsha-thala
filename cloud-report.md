# m5-isolation-egress r91 雲端報告（停工）

- 起點 HEAD：`7407015b19abcb78c2ba0c7f9cede2d6c041bcf5`（已核對）
- 子任務：WP8 review6 #2（medium）——容器 root 驗收 fixture 在 root 下必然失敗
- 結論：**停工**。依審查修法改完 root fixture 的 store 初始化後，5 支中 4 支已能以 root 跑綠（其中 F-PAR2 需容器映像內的探針，屬環境）；
  **F-ISO5 跑到 launch 後撞上一個產品缺陷（非環境）**，修法需要設計裁決，且不在本項列出的檔案內，依通則停工回報。
  wt 分支未提交、未推送；程式改動放在本報告分支。

## 1. 先紅（root＋`THALA_M5_ROOT_FIXTURES=1`，改動前）

5 支全部在建 DB 處 panic：

- `s12a_three_claims_concurrent_no_crosstalk_fs_probe`、`s12a_three_harness_credentials_granted_concurrently`、
  `m5_iso2_four_concurrent_leased_uids_danger_full_access_argv_cannot_read_peers`、`m5_iso3_uid_reuse_after_lease_release_no_residue`：
  `m5_isolation_parallel/mod.rs:259` → `MaintenanceLockInvalid("root 不可在 state database 不存在時建立維護鎖")`
- `m5_iso5_before_agent_leak_never_spawns_wrapper`：`common/launch_recovery.rs:725` →
  `資料庫維護鎖無效：root 不可在 state database 不存在時建立維護鎖`

## 2. 改動（只動本項列出的兩個檔）

1. `crates/thala-daemon/tests/m5_isolation_parallel/mod.rs`
   - `Fixture::with_harnesses`：`config.core_uid` 為 `Some`（只有 root 時）就先把 state 目錄 chown 給 Core，
     再以 `platform::unix::run_as_uid(Core UID)` 子程序 `open_path` 初始化 store；root 之後只開既有 DB，再做 setuid／chown。
     非 root 路徑完全不變。
   - `m5_iso3_…`：修掉 DB 問題後暴露的 fixture 錯誤——直接 `UPDATE jobs SET terminal_collected=1` 違反 store C8 觸發器
     （`C8: terminal 收取需先有結果且不可撤回`）。比照 `cred_grant.rs` 單元先插入最小 `job_results` 列再標收取。
2. `crates/thala-daemon/tests/common/launch_recovery.rs`
   - `build_ready_launch_fixture_with`（原 725 行處）：`#[cfg(unix)]` 且 root 時呼叫新私有 helper `initialize_store_as_core`
     （暫存根目錄 0711 讓 Core 可穿越、state 目錄交給 `TEST_CORE_UID`、以 Core UID 子程序初始化 store）。非 root 不變。

## 3. 轉綠結果（root＋`THALA_M5_ROOT_FIXTURES=1`，改動後）

| fixture | 結果 | 摘要 |
|---|---|---|
| F-PAR9 `s12a_three_harness_credentials_granted_concurrently` | ok | `1 passed` |
| F-ISO2 `m5_iso2_four_concurrent_leased_uids_…` | ok | `1 passed` |
| F-ISO3 `m5_iso3_uid_reuse_after_lease_release_no_residue` | ok | `1 passed`（含 C8 修正） |
| F-PAR2 `s12a_three_claims_concurrent_no_crosstalk_fs_probe` | 環境 FAIL／替代證據 ok | 見下 |
| F-ISO5 `m5_iso5_before_agent_leak_never_spawns_wrapper` | **產品 FAIL** | 見第 4 節 |

F-PAR2：雲端直接跑時 `thala m5 uid-probe` 回 `uid-probe job-0@1：探針無法啟動：No such file or directory`——
正式探針路徑固定為 `/opt/thala/bin/thala-isolation-probe`（`isolation_run::PROBE_BINARY`），只存在於
`docker/Dockerfile` 的 prod／ci-release／ci-test 映像（ci-test stage 已 COPY），雲端主機沒有，屬環境。
替代證據：在 `unshare -m --propagation private` 的私有 mount namespace 內以 tmpfs 蓋住 `/opt`、放入同一次建置的
`target/debug/thala-isolation-probe` 後實跑：`test …s12a_three_claims_concurrent_no_crosstalk_fs_probe ... ok`、`1 passed`
（含 chmod 755 反例必須拒絕的後半段）。真實 `/opt` 未被改動（事後檢查無 `thala` 目錄）。

## 4. 停工原因：F-ISO5 撞上產品缺陷（spec_gaps）

修好 DB 後 F-ISO5 跑進 `launch_ready_jobs`，`spawn_wrapper` 確實未被呼叫、wrappers 為空，但隔離事故的 kind 是
`probe_error` 而不是 `leak`：

```
[thala] isolation refusal for job-launch-e2e@1 (before_agent／probe_error): 缺少隔離探針檢查點紀錄：探針輸入無法編碼：No such file or directory (os error 2)
panicked at crates/thala-daemon/tests/m5_isolation_egress.rs:1153:5: 探針洩漏必須先寫隔離事故：[… "before_agent", "probe_error", …]
```

strace 確認缺的是 `runtime/job-<job>@<attempt>/baseline.json`。根因：

- `isolation_run.rs::attempt_self_dirs`（WP8 擁有）只要 `launch.worktree_path` 是 `Some` 就無條件讀 `baseline.json`。
- `worktree.rs`（M3／M4）只在 `job.input.expected_build` 為 `Some` 或 local gate 時才寫 `baseline.json`、設
  `checkout_baseline_digest`（F-X0a 的註解：M4 prod workloads 沒有 expected build）。
- domain 的 `expected_build` 對 `StageInput::Spec`（一般 builder 的首個 job）為 `None`。

所以**容器部署下每個有 worktree、沒有 expected build 的 harness job（一般 builder），BeforeAgent 探針都會固定以
`probe_error` 拒絕 launch**（AgentExited 檢查點也走同一個函式）。既有 isolation_run 與 m5_iso7_launch 單元都用
`worktree_path: null`，沒有涵蓋這個情況。這不是 root 或環境問題，只是 root fixture 以前從沒跑到這裡。

需要編排者裁決（不自行擴張）：

1. **spec_gap-1**：§9.1(2)「UID 重用殘留：檢查自己 HOME、worktree、input 中不屬於本 attempt 的檔案」在沒有
   checkout baseline（`checkout_baseline_digest = None`）時，worktree 的預期內容從哪裡來？可能的方向（擇一需裁決）：
   (a) 容器部署一律寫 `baseline.json`（改 `worktree.rs`，連帶 wrapper／gate_runner 的 baseline 驗證語意，屬 M3／M4 檔，需 §13.5 授權）；
   (b) `isolation_run` 在無 baseline 時改由 `launch_commit` 的 git tracked tree 推導預期名稱（新增 git 讀取）；
   (c) 無 baseline 時 worktree 不做殘留比對（會弱化 I-ISO）。
2. **spec_gap-2**：裁決後 F-ISO5 才能以 root 跑綠；同時建議補一支不需 root 的單元（有 worktree、無 baseline 的 launch
   manifest 走 BeforeAgent spec 建構），避免再被 `worktree_path: null` 的 fixture 掩蓋。

## 5. 驗收命令（非 root 使用者 `builder` 跑 cargo；toolchain 複製到 /tmp、CARGO_HOME 在 /tmp）

| 命令 | 結果 |
|---|---|
| `cargo fmt --all -- --check` | ok |
| `cargo clippy -q -p thala-daemon --features test-support --all-targets -- -D warnings` | ok |
| `cargo clippy -q --workspace --all-targets --features thala-daemon/test-support -- -D warnings` | ok |
| `cargo clippy -q --workspace --all-targets -- -D warnings` | ok |
| `cargo clippy -q -p thala-daemon --features test-support --all-targets --target x86_64-pc-windows-gnu -- -D warnings` | ok（mingw 已以 apt 安裝） |
| `cargo check -q --workspace --all-targets --target x86_64-pc-windows-gnu` | ok |
| `cargo clippy -q -p thala-daemon --target x86_64-pc-windows-gnu --all-targets -- -D warnings` | ok |
| `cargo test -p thala-daemon --features test-support --test m5_isolation_egress` | ok：64 passed、9 ignored |
| `cargo test -p thala-daemon --test m5_isolation_egress`（無 feature） | ok：0 tests（target 需 test-support） |
| `cargo test -p thala-daemon --features test-support --test launch`（`ready_launch_fixture` 主要使用者，非 root 迴歸） | ok：43 passed |
| `cargo test -p thala-daemon --features test-support --lib` | 621 passed、1 failed、3 ignored |
| 5 支 root fixture（root＋`THALA_M5_ROOT_FIXTURES=1`） | 見第 3 節 |

`--lib` 唯一失敗 `skills::periodic_scan_tests::s9_6_sync_skills_keeps_nested_symlink_boundary_and_invalid_entries`：
`stdout=FAILED sync-skills 複製失敗`，`thala-ctl.d/sync-skills.sh` 呼叫 `rsync`，雲端主機沒有 `rsync`（第 5 點只允許裝 mingw），
屬環境；本項沒有改 src，lib 測試不含 tests/ 的程式。

未跑：整包 `cargo test --workspace`、`cargo test -p thala-daemon --features test-support --no-fail-fast`（依 4b 由編排者本機完整重跑）。

## 6. 未完成

- F-ISO5 root 轉綠（待 spec_gap-1 裁決）。
- 本項改動未提交到 wt 分支；改動與本報告一起在 `m5-cloud-report/m5-isolation-egress-r91`。
