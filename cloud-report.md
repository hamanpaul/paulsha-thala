# m5-report-benchmark r16 雲端報告

結果：**停工**（wt 分支未提交、未推送）。程式改動已一併放在本報告分支，供編排者本機以非 root 複核後取用。

- 起點 HEAD：`7f72290a6f06e2f0055ad4b2759c57895ab6b90b`（符合任務書）
- 改動檔案：`crates/thala-daemon/src/cli_m5/report/x7.rs`（只有這一檔）

## 做了什麼（子任務 11/25：x7.rs 型別名補正）

- `X7QualityDimension` → `X7QualityDimensionView`、`X7Summary` → `X7SummaryView`。
- 全 repo 只有 x7.rs 用到這兩個名稱（report.rs、tests/m5_report.rs 沒有引用），共 9 行，只改識別字，不改行為與測試期望。
- `X7DirectionKind` 沒動；naming.rs、naming_lint.rs、changelog、docs 都沒改。

## 驗收命令結果

| 命令 | 結果 |
|---|---|
| `cargo test -p thala-domain --test naming_lint` | 改名前紅（就是這兩個名稱），改名後 20/20 通過 |
| `cargo test -p thala-daemon --test m5_report` | root：6 過、20 敗（全是 `MaintenanceLockInvalid("root 不可在 state database 不存在時建立維護鎖")`）；非 root：26/26 通過（一般與 `--features test-support` 都通過） |
| gates fmt / clippy / domain-deps | 通過 |
| gates windows（check + windows-clippy） | 依編排者補充 1 執行 `apt-get install gcc-mingw-w64-x86-64` 後通過 |
| `cargo clippy -p thala-daemon --features test-support --all-targets --target x86_64-pc-windows-gnu -- -D warnings` | 通過 |
| `cargo clippy -q -p thala-daemon --features test-support --all-targets -- -D warnings` | 通過 |
| `cargo clippy -q --workspace --all-targets --features thala-daemon/test-support -- -D warnings` | 通過 |
| `cargo test --workspace`（非 root，逐 crate 分段） | domain 769/0、git 163/0、store 522/0、testkit 112/0、init 11/0；daemon 共 704 過、4 敗，4 個都是環境因素（見下） |
| `cargo test -p thala-daemon --features test-support --no-fail-fast`（非 root，分段） | 有 1 個失敗無法判定為環境因素；release.rs 另有 12 個未執行（見下） |

非 root 做法：依編排者補充 2 建立 `builder` 使用者、複製 cargo registry 到它自己的 CARGO_HOME（離線編譯）、暫時把 `/root` 設為 711 以讀取 toolchain、把 repo chown 給它，再以 `runuser` 執行。沿用同一個 `target/`。跑完已全部還原：repo 擁有者改回 root、`/root` 改回 700、`userdel -r builder`。

磁碟配額兩次用滿（ld 出現 Bus error），因此刪除了 `target/debug/incremental`、Windows 建置產物，最後刪除整個 `target/debug` 再重建。builder 執行時設定 `CARGO_INCREMENTAL=0`。

## 失敗逐條判定（非 root 執行）

環境因素（與本輪無關，未修改任何測試或產品碼）：

1. `skills::periodic_scan_tests::s9_6_sync_skills_keeps_nested_symlink_boundary_and_invalid_entries`：容器沒有 `rsync`（`sync-skills.sh: rsync: command not found`）。
2. `s17_1_pi_vertex_api_key_mode_passes_owner_location_through`、`s17_1_pi_wrapper_maps_endpoint_env_without_argv_secret`、`sp2::s17_1_pi_google_profile_selects_provider_flag_from_spike_locked_1_3_0`：fixture 以 `PATH=/usr/bin:/bin` 呼叫 node，但容器的 node 在 `/opt/node22/bin`。暫時建立 `/usr/bin/node` 符號連結後 3 個都通過，連結已移除。
3. `linux_s9_4_test_process_output_reaping_kills_descendants_on_parent_exit`（skills.rs）：容器 PID 1 是 firecracker init，回收孤兒 zombie 要約 1～1.5 秒（已實測）。測試只等 1 秒讓 `/proc/<pid>` 消失，所以固定失敗。
4. `s11_7_crash_after_runtime_json_before_sqlite`、`s11_7_crash_after_spawn_adopts_running_wrapper`、`s17f_k4_crash_after_spawn_adopts_running_wrapper`（crash.rs）：結果是 `ForeignProcess != Alive`。用 strace 確認了時序：wrapper 寫完 runtime.json 後，先跑 `measure_worktree_fresh_at_launch`（兩次 `git ls-files`），之後才 spawn harness；測試一看到 runtime.json 就 probe，這時 tree member 數為 0，nonce 也不符。單獨執行曾通過 1 次，屬時序相依；相關程式碼由 feature/m5-core 合併進來，不是 WP6 的提交。
5. root 身分：以 root 跑時 m5_report 有 20 個失敗（MaintenanceLockInvalid），以非 root 跑全過。root 下的全量失敗清單沒有收集完：那次執行被移到背景，已停止，改用非 root 執行。

**無法判定為環境因素（停工原因）**：

6. `lifecycle::c8_d3_automatic_restore_with_periodic_workers_resumes_refresh`（release.rs:1304）：3 次執行都固定失敗（`restore blocked by worker`）。promotion 停在 `Switched`、backup 已建立，daemon stderr 有 3 次 `fixture Core crash`，但 60 秒內沒有進入 RollingBack／RolledBack。相關程式碼（release.rs、M4）WP6 沒有改過，本輪也只改名，但我無法證明成因是環境，所以依規定停工。可能與本 VM 的時序有關：release 測試在這裡普遍很慢，7 個測試花了 1010 秒。
7. release.rs 未執行的 12 個測試（單批會超過 600 秒前景上限）：`c8_d_daemon_crash_mid_switch_resumes_or_rolls_back`、`c8_d_health_window_digest_mismatch_rolls_back`、`c8_d_new_core_crashloop_rolls_back_pointer`、`c8_d_new_core_crashloop_with_one_tick_per_process_restores_backup`、`c8_d_promote_rechecks_digest_after_install_toctou`、`c8_d_switched_restart_digest_mismatch_rolls_back`、`release_store_reader_child`、`s17c_9_bundled_sqlite_vacuum_into_concurrent_backup_preserves_winner`、`s17c_9_image_return_a_b_a_reevaluates_current`、`s17c_9_image_return_a_b_a_reevaluates_current_after_schema_restore`、`s17c_9_image_upgrade_before_first_core_uses_core_owned_lock`、`s17c_ctl_manual_restore_after_periodic_workers_stop_resumes_refresh`。release.rs 其餘 21 個都通過。

## spec_gaps

1. `X7QualityDimensionView`、`X7SummaryView`（以及既有的 `X7DirectionKind`）是 thala-daemon 內的 pub 型別，但沒有在 docs/m5-spec.md 的 code block 宣告。這次是依編排者裁決改用合規後綴；是否補進規格或改成 `pub(crate)`，請編排者決定。

## 未完成項目

- wt 分支未提交、未推送（停工）。
- 第 6 點需要編排者本機以非 root 複核；第 7 點的 12 個 release 測試沒有執行。
