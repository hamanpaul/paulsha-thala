# m5-workflow-samples-children r15 雲端報告（子任務 1/15：D7）

- 起點 HEAD：`74664095ae8f9c254309eac71d283c5e07b6e80e`（核對相符）
- 產出 commit：`0406d22`（已推回 `wt/m5-core/m5-workflow-samples-children`，單一新 commit）
- 執行身分：非 root 使用者 `builder`（toolchain 1.96.1 副本、`CARGO_HOME=/tmp/builder-cargo`）；mingw 已安裝

## 做了什麼
1. 先寫測試 `m5_wp16_child_authorization_widening_is_refused`（`crates/thala-store/tests/m5_store_api.rs`），實作前為紅：
   `assertion failed: is_refused(write::insert_authorization_version(&parent.conn, &child, 2, &wider))`（m5_store_api.rs:2373，`retry_limit+1` 的直接放寬被接受）。
2. `crates/thala-store/src/write/m5.rs` 新增 `pub(super) fn require_spawned_child_authorization_within_tx`：有 `child_claim_spawns` 列的子 claim，新版本必須 `authorization_within(新, rederive_child_authorization(父最新, 子最新))`，否則 `REFUSED：…`（不寫入）；父或子缺授權也拒絕（fail-closed）；無 `state_witness`（schema < 6）時略過，與 `narrow_open_children_tx` 同一手法。
3. `crates/thala-store/src/write.rs` 的 `insert_authorization_version_tx` 在配 seq／INSERT 之前呼叫上述檢查。spawn 的 v1 寫在 spawn 列之前天然略過；父收緊的 narrow 寫入即 rederive 結果，必通過。
4. 測試涵蓋：五種直接放寬（retry_limit、max_concurrent_jobs_global、加 Merge、加 DeleteBranch、帶 child_claim_allowance）被拒且 0 列；父放寬後子落後時把子拉到父新值仍被拒；直接收窄成功；父收緊的 narrow 路徑仍寫子新版本且 within 父；無 spawn 列的 M1～M4 形式子 claim 放寬照舊寫入。

## 驗收命令結果
- `cargo fmt --all -- --check`：通過
- `cargo clippy --workspace --all-targets -- -D warnings`：通過
- `cargo clippy -q -p thala-daemon --features test-support --all-targets -- -D warnings`：通過
- `cargo clippy -q --workspace --all-targets --features thala-daemon/test-support -- -D warnings`：通過
- windows：`cargo check --workspace --all-targets --target x86_64-pc-windows-gnu`、`cargo clippy -p thala-daemon --target x86_64-pc-windows-gnu --all-targets -- -D warnings`、`cargo clippy -p thala-daemon --features test-support --all-targets --target x86_64-pc-windows-gnu -- -D warnings`：皆通過
- domain-deps gate：通過
- `cargo test -p thala-store --no-fail-fast`：全部通過（m5_store_api 40/40，含新測試、F-CHD14、F-CHD17）
- `cargo test -p thala-daemon --features test-support --lib`：591 過、3 失敗，皆為環境因素：
  - `discovery::tests::linux_c5_fake_harness_rollout_is_thread_bound_and_fail_closed`、`linux_discovery_timeout_bounds_pipe_readers_after_parent_exits`：只跑 `--lib` 不會建 `thala-fake-harness` binary；`cargo build -p thala-daemon --features test-support --bins` 後重跑 `discovery::tests` 29/29 通過
  - `skills::periodic_scan_tests::s9_6_sync_skills_keeps_nested_symlink_boundary_and_invalid_entries`：容器沒有 `rsync`（`rsync: command not found`），依規則不另裝
  - m5_wp16 的 lib 內測試（core_loop.rs 掛載）全部通過
- `cargo test -p thala-daemon --features test-support --test cli`：37/37；`--test m5_interventions_audit`：70/70；`--test core_loop`：42 過、1 ignored（既有）

## 未執行（依第 4b 點）
- `cargo test --workspace` 整包、`cargo test -p thala-daemon --features test-support --no-fail-fast` 整包（含 release.rs 等慢測試）：交編排者本機非 root 重跑

## spec_gaps
1. 已 spawn 的子 claim 若其 workflow 宣告 children 並推出 `Ask(ApproveChildClaim)`，approve 答覆交易的 `supplement_child_allowance_tx` 會替子 claim 補 allowance——此為放寬（深度 1 子授權必須 `child_claim_allowance=None`），D7 後該答覆整筆以 REFUSED 失敗（先前會靜默放寬，之後再被 `DepthExceeded` 擋）。是否改為「spawned 子 claim 不補 allowance、只記核准」待編排者裁決。
2. D7 檢查對有 spawn 列的子 claim 一律生效（含已結案者）；任務描述未區分開閉，依字面實作。
3. CLI 層（`thala` 修訂授權，cli.rs:779 → `insert_authorization_version`）未另寫 daemon 測試：本項授權檔案只含 thala-store；store 層測試已覆蓋同一入口。
4. 本項列入 §13.5 待 WP19 補登（m5-owner-64）。
