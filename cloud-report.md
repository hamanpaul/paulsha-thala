# m5-trial-gate r75 雲端回報（WP4-L1）

- 起點：`905dfb8`（核對相符）；wt 分支新 commit：`9dd2f9f`（已推 `wt/m5-core/m5-trial-gate`）。
- 範圍：只做子任務 WP4-L1（`thala submit --lane／--spec-input` 接線改走 `submit_claim_m5`、status 顯示 lane）。

## 做了什麼

1. `cli.rs` Submit 段：`Commands::Submit` 加 `--lane L`（可選）與可重複的 `--spec-input B`（兩者與 `--smoke`、`--revise-*` 在 clap 互斥）。
   - `submit_placement`：spec input 的 claim id 格式錯或重複 → 用法錯（退出 2）。
   - 一般提交改呼叫 `write::submit_claim_m5(record, workflow, placement, registry, now)`；無凍結、無 lane、無 spec input 時與 M4 相同（既有 `submit_claim` 本來就以預設 placement 與空清單委派同一入口）。
   - 登記清單：只在凍結有效、無 `--lane`、授權綁該凍結時讀取受管 repo 的 `refs/heads/<evidence_branch>:docs/m5-exit/issues.json`，且 `Digest::of` 必須等於凍結的 `issue_registry_digest`；讀不到或不符 → 空清單（store 只接受已有 `rc_defect_added` 的 issue，fail-closed），並在 stderr 提示。
   - `map_submit_write_error`：store 的 `REFUSED` → `CliError::Rejected`（退出 3），細節印到 stderr；其餘沿用 `map_business_write_error`。套在一般提交與兩種 smoke 路徑（凍結有效時 smoke 由原本的退出 4 改為 REFUSED 退出 3）。
   - 文字 status 在 lane 為 Some 時多印一行 `lane：L`。
2. `thala-domain/src/projection.rs`：`ClaimStatusView` 加 `lane: Option<String>`（serde default、None 不序列化）。
3. `monitor/server.rs::claim_status`：以 `facts::load_claim_lane` 從 `claim_lanes` 讀出。
4. `docs/m5-spec.md` §4.3a code block 加一行宣告，旁註「實作期修訂，WP4-L1」。
5. 測試（`thala-daemon/tests/m5_trial_gate.rs` 檔尾；先紅後綠）：
   - `m5_wp4_l1_submit_lane_writes_claim_lane_and_status_lists_lane`
   - `m5_wp4_l1_submit_lane_unknown_closed_or_over_cap_refused`
   - `m5_wp4_l1_submit_spec_input_writes_claim_spec_inputs`
   - `m5_wp4_l1_smoke_submit_refused_while_freeze_active`
   - `m5_wp4_l1_cli_submit_applies_registry_order_under_freeze`
   - `m5_wp4_l1_submit_without_freeze_matches_m4_and_status_omits_lane`（含 `--parent` 仍為未知參數）
   - 紅燈紀錄（實作前）：6 個全紅——`--lane`／`--spec-input` 為未知參數（退出 2「參數格式錯誤」）；凍結下 smoke 與 cohort 提交為退出 4「資料庫操作失敗」。
   - 反例：拿掉登記清單的 digest 核對 → 「登記清單遭改」案例轉紅（被改的清單放行了 issue 4），已還原。
   - 既有 `git_output` 抽出 `git_command` 共用（行為不變），供 `git mktree` 經 stdin 建 evidence 分支。

## 驗收命令（以非 root 帳號執行；mingw 已安裝）

| 命令 | 結果 |
|---|---|
| `cargo fmt --all -- --check` | 通過 |
| `cargo clippy --workspace --all-targets -- -D warnings` | 通過 |
| `cargo clippy -q -p thala-daemon --features test-support --all-targets -- -D warnings` | 通過 |
| `cargo clippy -q --workspace --all-targets --features thala-daemon/test-support -- -D warnings` | 通過 |
| `cargo check --workspace --all-targets --target x86_64-pc-windows-gnu` | 通過 |
| `cargo clippy -p thala-daemon --target x86_64-pc-windows-gnu --all-targets -- -D warnings` | 通過 |
| `cargo clippy -p thala-daemon --features test-support --all-targets --target x86_64-pc-windows-gnu -- -D warnings` | 通過 |
| `scripts/gates.sh . domain-deps` | 通過 |
| `cargo test -p thala-domain` | 全過（lib 363；integration 含 naming_lint 全過） |
| `cargo test -p thala-daemon --features test-support --test m5_trial_gate` | 111 過（含新增 6） |
| 相關 target：`cli` 37、`c9_installer_cli` 6、`monitor` 28（4 ignored 為既有）、`m4_merge` 7、`wp4b_host` 6、`inspect` 7、`m5_interventions_audit` 70、`m5_concurrency_queue` 9、`m5_tier_selection` 22、`m5_ops_hook_scripts` 23、`m5_thala_ctl_scripts` 15 | 全過 |
| `cargo test -p thala-daemon --lib` | 526 過／9 失敗（環境因素，見下） |
| `cargo test -p thala-daemon --features test-support --lib` | 574 過／9 失敗（同上 9 個） |

環境因素（與本項無關，逐一確認）：
- `layout::tests` 8 個（`s11_6_missing_shared_pack_and_info_are_created`、`s11_6_shared_objects_require_world_readable_immutable_files`、`s17c_2_init_crash_points_converge_with_intake_closed_{backups_permissions,layout_mkdir_before_permissions,local_state_mkdir_before_permissions}`、`s17c_2_seeded_git_config_with_group_and_other_write_is_refused`、`s17c_2_seeded_git_layout_requires_core_owned_components`、`s17c_2_worktrees_layout_survives_git_worktree_prune`）：錯誤為 layout owner 須 0:0，非 root 帳號必失敗；以 root 直接跑同一測試 binary 14/14 全過。
- `skills::periodic_scan_tests::s9_6_sync_skills_keeps_nested_symlink_boundary_and_invalid_entries`：雲端容器未安裝 `rsync`（`sync-skills.sh: rsync: command not found`）；依規定網路只用於 cargo／mingw，未安裝。

未執行（依 4b）：整包 `cargo test --workspace`、`cargo test -p thala-daemon --features test-support --no-fail-fast` 全量（含 release.rs 等慢測試）、`thala-store` 測試（未改動）、`policy_check`（changelog 依 §13.1 第 5 點歸 WP19，本包不新增 fragment）。

## spec_gaps

1. **`LaneId` 型別不存在**：裁決寫 `lane: Option<LaneId>`，但程式與規格的 lane id 一律是 `String`（`MeasurementLaneRecord.lane_id`、`SubmitPlacementRecord.lane`、`load_claim_lane`）。新 pub 型別屬 WP1 契約，故採 `Option<String>`，並在 §4.3a 那一行註明；請編排者確認或改派 WP1。
2. **登記清單的來源未定**：規格與裁決只說「呼叫端讀入」，沒有旗標、stdin 契約或 store 表。本實作讀容器內受管 repo 的凍結 evidence 分支並核對 digest（不符即 fail-closed）。部署面尚缺「把 `m5-evidence` 同步成受管 repo 的 `refs/heads/m5-evidence`」的步驟（`seed-repo` 只 clone 預設分支、`advance-target` 未實作；host 的 evidence checkout 不在容器內）。若編排者偏好 host 經 stdin 交付（同 preflight、`--control-group-stdin` 的模式），需新增 CLI 旗標，屬規格外，未自行加。
3. `--smoke` 與 `--lane`／`--spec-input` 互斥（用法錯，退出 2）：規格未明訂，採保守做法（smoke 路徑本來就沒有 placement）。
4. REFUSED→退出 3 只套在 submit 路徑；其他命令的 `map_business_write_error` 不變。凍結有效時 `submit --smoke` 的退出碼因此由 4 變 3（安裝程序若依退出碼分流，請留意）。
5. monitor wire：`ClaimStatusView` 是 `deny_unknown_fields`，lane 為 Some 時舊版 client 會解碼失敗；M4 曾為 additive 欄位升 `MONITOR_WIRE`，本項未升（同 image CLI 一併升級），請編排者判斷是否需要。

## 未完成項目

- 無（本子任務範圍內）。正式把關待編排者本機以非 root 完整重跑 gates 與 `--no-fail-fast` 全量測試。
