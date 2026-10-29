# m5-isolation-egress r90 雲端報告

## 做了什麼（子任務 1/5：WP8 review6 #1 補正）
- `crates/thala-daemon/src/uid_lease.rs`：測試 helper `tree_exited_with_claim_facts`（r89 新增，位於 `#[cfg(unix)] mod tree_exit_probe`）原本直接呼叫 store 的程序樹退出 writer，改經 `rediscover.rs` 既有入口 `crate::rediscover::record_test_process_tree_exit`（同樣帶 `"tree_exited"` 理由，語意相同）。全檔已不含該 writer 名稱字串（結構測試以 `contains` 比對）。
- 說明：實際 uid_lease.rs 只有這一處直接呼叫（r89 diff 中僅 +138 行一處），非兩處。
- `crates/thala-daemon/src/rediscover.rs`：該 test helper 的 cfg 由 `all(test, target_os = "linux")` 放寬為 `all(test, unix)`，對齊呼叫端 `cfg(unix)` 模組（非 Linux 的 unix 也能編譯）；Windows 仍不編譯，不產生 dead_code。未新增函式、未加邏輯。
- 未改 `tests/inspect.rs` 或任何既有測試期望。

## 驗收命令（以非 root 使用者 builder 執行）
- `cargo fmt --all -- --check`：通過
- `cargo test -p thala-daemon --features test-support --test inspect daemon_calls_only_runtime_writer_entry_points`：通過（1 passed）
- `--test inspect`：7 passed
- `--test m5_isolation_egress`（含 m5_iso7_launch）：64 passed、9 ignored（既有 root/docker 項）
- `--test uid`：19 passed、35 ignored；`--test uid_daemon`：7 passed、4 ignored
- `cargo test -p thala-daemon --features test-support --lib`：621 passed、1 failed、3 ignored
  - 失敗：`skills::periodic_scan_tests::s9_6_sync_skills_keeps_nested_symlink_boundary_and_invalid_entries`，原因 `sync-skills.sh: rsync: command not found`——雲端容器未裝 rsync（環境因素，與本項改動無關；依規定網路只限 cargo/rustup 與 mingw，故未安裝 rsync）。含 m5_iso10 在內的 uid_lease 測試全綠。
- `cargo clippy --workspace --all-targets -- -D warnings`：通過
- `cargo clippy -q -p thala-daemon --features test-support --all-targets -- -D warnings`：通過
- `cargo clippy -q --workspace --all-targets --features thala-daemon/test-support -- -D warnings`：通過
- `cargo check --workspace --all-targets --target x86_64-pc-windows-gnu`：通過（已裝 gcc-mingw-w64-x86-64）
- `cargo clippy -p thala-daemon --target x86_64-pc-windows-gnu --all-targets -- -D warnings`：通過
- `cargo clippy -p thala-daemon --features test-support --all-targets --target x86_64-pc-windows-gnu -- -D warnings`：通過
- `scripts/gates.sh . domain-deps`：通過

## 未跑（依 4b）
- `cargo test --workspace` 全包、`cargo test -p thala-daemon --features test-support --no-fail-fast` 全套（含 release.rs），由編排者本機重跑。

## spec_gaps
- 無。

## 提交
- wt/m5-core/m5-isolation-egress：7407015b19abcb78c2ba0c7f9cede2d6c041bcf5
