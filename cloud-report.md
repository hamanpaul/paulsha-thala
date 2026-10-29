# m5-fault-gate r17 雲端報告（WP17-12：advance-target 凍結 inject_branch 檢查，F-C7R7 host 部分）

- 起點 HEAD：`012a6f722020a18638afe7f78297e72c9409c2a1`（與指定值相符）
- 結果：已提交並推送 wt 分支 `wt/m5-core/m5-fault-gate`，新 commit `9c2a6013012e34ecc8374750be5ce3dd285fd73b`（單一 commit，只含下列 2 檔）

## 做了什麼

改動 2 檔（皆在任務列出的範圍內）：

1. `scripts/container/thala-ctl.d/advance-target.sh`
   - 實作 `thala_ctl_advance_target_inject_branch`：經 `docker exec --user thala-core` 在容器內執行 `thala trial freeze status`（THALA_CONFIG 的選法與 `thala_ctl_exec_user` 相同），解析空白或換行分隔的 `key=value`，成功時在 stdout 印出凍結的 `inject_branch`。
   - fail-closed（回 1 → 主流程 `REFUSED` 3）：docker／status 非零退出、缺 `inject_branch` 或 `trial_branch`、同一欄位出現不一致的值、`inject_branch == trial_branch`、出現 `active=` 但值不是 `1`／`true`。
   - `thala_ctl_advance_target`（主流程）：參數檢查（退出 2）→ 讀凍結（失敗 `REFUSED advance-target 無 active 凍結或無法讀取凍結的 inject_branch`，退出 3）→ `--branch` ≠ 凍結的 inject_branch（含等於 trial_branch、`main`）→ `REFUSED advance-target branch=<B> 不是凍結的 inject_branch=<I>`，退出 3，不呼叫 cat-file／update-ref → 相等才進 WP17-10 的 CAS。
   - `thala_ctl_advance_target_cas` 不變（仍可單獨 source 呼叫）；檔頭註解改為描述現行行為。
2. `crates/thala-daemon/tests/m5_fault_gate_scripts.rs`
   - fake docker 新增 `trial freeze status` 分支（`FAKE_DOCKER_FREEZE_STATUS`／`FAKE_DOCKER_FREEZE_RC`）。
   - 新測試 `advance_target_refuses_trial_and_main_branch_host`：凍結 `inject_branch=m5-inject trial_branch=m5-trial` 下 `--branch m5-trial`、`--branch main` 皆 REFUSED 3，且 fake 紀錄有查詢凍結、無 cat-file／update-ref；`--branch m5-inject`（單行與多行兩種輸出）→ OK 且有 `update-ref refs/heads/m5-inject`；無凍結、status 退出 3、status 退出 1、缺 inject_branch、inject＝trial、inject_branch 重複不一致、`active=0` → 皆 REFUSED 且不進 CAS。
   - 本包既有測試 `advance_target_main_fails_closed_without_frozen_inject_branch`：原斷言「docker 紀錄為空」與本項規定的「經 docker exec 讀凍結」互斥，改為斷言「無 cat-file／update-ref」（測試名與 REFUSED 3 期望不變；是本包 WP17-10 的 fixture，不是 M1～M4 測試）。

TDD 紅燈紀錄：新測試在實作前失敗於 `m5_fault_gate_scripts.rs:413`（`branch=m5-trial stderr= log=`：stub 沒有查詢凍結；`--branch m5-inject` 案例也會因 stub 固定拒絕而紅）。實作後 8/8 綠。另以 `set -euo pipefail` 直接執行腳本（非 source）手動驗證 m5-inject→OK、m5-trial／main→REFUSED 3、無凍結→REFUSED 3。

## 環境處理

- Windows：`x86_64-pc-windows-gnu` target 已在；缺 C 交叉編譯器，依編排者補充以 `apt-get install -y gcc-mingw-w64-x86-64` 安裝後 windows gate 可執行。
- 非 root：依補充 2 建立使用者 `builder`，`CARGO_HOME=/tmp/builder-cargo`（registry 複製一份，root 的 registry 有 7 個檔對其他使用者不可讀），toolchain 直接用 rustup 目錄下 1.96.1 的 bin（`/root` 只加 o+x 供穿越），repo 暫時 chown 給 builder、沿用同一個 target，跑完已 chown 回 root。`CARGO_INCREMENTAL=0`。
- 磁碟：中途一度滿（test-support 那套測試執行檔原本不存在）；刪除可重建的快取（`target/debug/incremental`、windows target 目錄、跑完的大型測試執行檔）後恢復，未複製 target。

## 驗收命令結果（最終一輪皆以非 root 的 builder 執行，程式碼與提交內容相同）

| 命令 | 結果 |
|---|---|
| `bash -n scripts/container/thala-ctl.d/advance-target.sh` | OK |
| `cargo test -p thala-daemon --test m5_fault_gate_scripts` | ok：8 passed／0 failed |
| `cargo test -p thala-daemon --features test-support --test m5_fault_gate_scripts --test m5_ops_hook_scripts --test wp4b_scripts`（相關 test target） | 8／22／11 passed，0 failed |
| `scripts/gates.sh . fmt`（`cargo fmt --all -- --check`） | GATE fmt rc=0 |
| `scripts/gates.sh . clippy`（`cargo clippy --workspace --all-targets -- -D warnings`） | GATE clippy rc=0 |
| `scripts/gates.sh . windows`（`cargo check --workspace --all-targets --target x86_64-pc-windows-gnu` 與 windows clippy） | GATE windows rc=0、GATE windows-clippy rc=0 |
| `scripts/gates.sh . domain-deps` | GATE domain-deps rc=0 |
| `cargo clippy -q -p thala-daemon --features test-support --all-targets -- -D warnings` | rc=0（無輸出） |
| `cargo clippy -q --workspace --all-targets --features thala-daemon/test-support -- -D warnings` | rc=0（無輸出） |
| `cargo clippy -p thala-daemon --features test-support --all-targets --target x86_64-pc-windows-gnu -- -D warnings` | rc=0 |

## 整包測試（編排者後來補充可不跑；以下是已跑部分的照實紀錄）

依編排者補充，`cargo test --workspace` 與 `cargo test -p thala-daemon --features test-support --no-fail-fast` 不列為本次驗收、由編排者本機以非 root 完整重跑。補充送達前已用 builder 跑過下列範圍（每個命令受 10 分鐘上限，故分段）：

- thala-domain／thala-git／thala-init／thala-testkit／thala-store：74 個測試執行檔 1460 passed、0 failed；thala-testkit 的 unittest 與 doc-tests 在 10 分鐘上限時被截斷，**未跑完**。
- thala-daemon（test-support）lib＋bins：623 passed、1 failed。
- thala-daemon（test-support）84 個整合 test target：分 4 組，合計 1107 passed，失敗與未完成見下節；release.rs 另分 3 批。
- **未跑**：不帶 test-support 的 `cargo test -p thala-daemon`（`cargo test --workspace` 的 daemon 部分）。

### 失敗與未完成（逐一判定：皆屬環境或時序，與本次改動無相依）

本次 diff 只動 `advance-target.sh` 與獨立整合 test crate `m5_fault_gate_scripts.rs`；下列測試所在的 test target 與 src 都不引用 advance-target（已 grep 確認；release.rs 只引用 restore-backup.sh），編出來的受測程式與基線相同。

1. `skills::periodic_scan_tests::s9_6_sync_skills_keeps_nested_symlink_boundary_and_invalid_entries`（lib）：`rsync: command not found`，容器沒裝 rsync。
2. `crash::s11_7_crash_after_spawn_adopts_running_wrapper`：wrapper 被判為 `ForeignProcess`；重跑 3 次都重現。同 helper 的 `s17f_k4_crash_after_spawn_adopts_running_wrapper` 在整組跑時通過、單獨跑則失敗，結果看執行順序與時序。`docs/m3-spec.md` 的 m3-wp7-merge 紀錄第 (4) 點已列此測試「高負載本機下偶發（CI 綠）」。本容器的 PID 1（`/process_api --firecracker-init`）約 2 秒才回收孤兒 zombie（實測孤兒結束後 /proc 項目還留約 1.9 秒），`/proc` 型存活判定會受影響。
3. `m5_pi_vertex` 的 `s17_1_pi_wrapper_maps_endpoint_env_without_argv_secret`、`s17_1_pi_vertex_api_key_mode_passes_owner_location_through`、`sp2::s17_1_pi_google_profile_selects_provider_flag_from_spike_locked_1_3_0`：fixture 以 `PATH=/usr/bin:/bin` 找 `node`，本容器的 Node 只在 `/opt/node22/bin`（NotFound）。
4. `skills::linux_s9_4_test_process_output_reaping_kills_descendants_on_parent_exit`：「descendant remained after bounded output reaping」，測試要求孤兒在 1 秒內從 /proc 消失；本容器 PID 1 回收約需 2 秒（同第 2 點），重跑 2 次都重現。
5. `wp14d_release::s17c_9_daemon_process_requests_refuses_migration_under_freeze_without_stale_promotion`：整組並行時 `ExecutableFileBusy`（ETXTBSY，並行 fork 與寫入可執行檔的競態），單獨重跑 2/2 通過。
6. `release::lifecycle::c8_d3_automatic_restore_with_periodic_workers_resumes_refresh`：60 秒內等不到 RolledBack（單獨跑也失敗，71 秒）。fsync 實測正常（約 0.25ms），負載約 1；推測與第 2 點的 zombie 回收延遲影響 Core 存活／鎖持有判定有關（stderr 有 `Core lock held by pid=…`），**本環境無法再進一步證實**，請編排者以非 root 本機重跑確認。
7. release.rs 在 10 分鐘上限內**未跑完**（不是失敗，也不是通過）：`lifecycle::c8_d3_restore_maintenance_lock_blocks_open_before_first_access_automatic`、`lifecycle::c8_d3_restore_rename_crash_points_converge_to_single_rollback`、`lifecycle::c8_d_daemon_crash_mid_switch_resumes_or_rolls_back`、`lifecycle::s17c_9_image_return_a_b_a_reevaluates_current_after_schema_restore`、`lifecycle::s17c_9_image_upgrade_before_first_core_uses_core_owned_lock`、`lifecycle::s17c_ctl_manual_restore_after_periodic_workers_stop_resumes_refresh`。release.rs 其餘 27 個通過。

root 身分的早期執行（已由上面的非 root 執行取代）：thala-store 28 個、thala-daemon lib 多個、`wp4b_scripts::s17c_ctl_sync_creds_claude_quota_snapshot_credential_ok_toggle` 都因 `MaintenanceLockInvalid("root 不可在 state database 不存在時建立維護鎖")` 失敗；非 root 重跑時 thala-store 全綠、wp4b_scripts 11/11。

## spec_gaps

1. `thala trial freeze status` 的輸出格式不在本分支：WP4（m5-trial-gate）尚未合併進 `wt/m5-core/m5-fault-gate`（本分支的 `cli.rs` 沒有 trial 子命令），本環境也不得用網路讀 feature/m5-core。實作依任務書描述的 WP4 現況（文字 `key=value`，含 `inject_branch=`、`trial_branch=`），單行或多行都能解析。WP4 合併後若改成 JSON 或欄位名不同，會 fail-closed（一律 REFUSED），需要再補一輪解析。
2. 規格沒有定義「無 active 凍結」時 `status` 的輸出與退出碼。本實作把非零退出、缺欄位、`active=` 值不是 `1`／`true` 一律視為無 active 凍結 → REFUSED。若 WP4 用別的 active 表示法（例如 `active=yes`），需要對齊。
3. REFUSED 文字（`不是凍結的 inject_branch=…`、`無 active 凍結或無法讀取凍結的 inject_branch`）在規格中沒有固定字面，§4.14 只規定 `REFUSED`。
4. 依任務書，ops 紀錄（F-C7R7 的「ops 有紀錄」）由 WP5 hook 負責，容器版 F-C7R7 留給 WP17-23，本項沒做。

## 未完成項目

- 本子任務（WP17-12 host 部分）已完成。
- 未跑：不帶 test-support 的 daemon 整包測試、thala-testkit unittest／doc-tests 的剩餘部分、release.rs 的 6 個慢測試（見上）。依補充交給編排者本機以非 root 重跑。
