# m5-trial-gate r76 雲端報告（WP4 review7 #1：Vertex key 原值不得跨信任邊界）

- 起點 HEAD：`6abf08810ee5a33b65e784cbb6932a378c40caff`（符合）
- wt 分支新 commit：`8587f3c5efcf6c378b5c5bdc6e0d8a763d0b36dd`（已推 `wt/m5-core/m5-trial-gate`）
- 結果：完成並推送。

## 做了什麼

照編排者 10-30 裁決（照審查修法）：

1. `scripts/container/thala-ctl.d/m5.sh`
   - `thala_ctl_m5_check_vertex`：改為只在 host 端用 sync-creds 既有的離線形狀檢查（`thala_ctl_cred_shape_check pi-vertex`，放在子殼裡跑，只取結果）判定 `$THALA_HOST_ROOT/creds/pi/vertex-key`（或 `/etc/thala/creds/pi/vertex-key`）。輸出只有 `true`／`false`，找不到憑證檔就不輸出。原值不進 shell 變數、不寫暫存檔。
   - 移除 `GOOGLE_CLOUD_API_KEY` 環境變數的退路：host 環境變數不是憑證交付路徑，保留它可能讓沒 sync 的憑證被判成綠燈。
   - 移除 `docker exec --user thala-core` 讀容器內 `pi/vertex-key` 的退路（§2.2：Core 對 Vertex 憑證檔為「—」）。
   - 暫存檔改為 `in/vertex_key_shape_ok`；`write_facts` 只收 `true`／`false`，寫成 HostFacts 的 `vertex_key_shape_ok: bool`。
   - `tainted()` 補上 `AIza` 形狀，以及 `GOOGLE_CLOUD_API_KEY`／`VERTEX_API_KEY` 兩個環境變數值的比對，屬縱深防護（審查情境提到 tainted 不攔 AIza）。
2. `crates/thala-daemon/src/cli_m5/trial_preflight.rs`
   - `HostFacts.vertex_api_key: Option<String>` 改為 `vertex_key_shape_ok: Option<bool>`。因為有 `deny_unknown_fields`，帶 `vertex_api_key` 的 HostFacts 會被整份拒收（exit 2），容器端不收原值。
   - `credential_scope_readiness` 的判定：`Some(true)` 通過，`Some(false)` 判「Vertex 憑證形狀不合法，未通過 sync-creds 離線形狀檢查」，`None` 判「缺少 Vertex 憑證」。
   - 移除不再使用的 `is_vertex_express_api_key_shape` 與它的單元測試，形狀判定已移到 host。另補 `m5_pre4_host_facts_carry_vertex_shape_bool_not_raw_key` 取代。
3. `docs/m5-spec.md` §5.2：補一句說明 HostFacts 只送 `vertex_key_shape_ok: bool`，並旁註「（實作期修訂，WP4 review7）」。
4. 測試
   - `m5_thala_ctl_scripts.rs`：
     - 新增 `m5_pre4_vertex_key_raw_value_stays_in_host_shape_check`。用假 key（`AIza` 前綴、拆字面）跑真的 `thala-ctl m5 preflight`。docker stub 在交付 HostFacts 當下快照 host 暫存目錄，驗證 HostFacts、host 暫存目錄、host root（扣掉憑證檔本身）、preflight 證據、docker 與 gh argv 都沒有原值；也驗證沒有對容器內 `vertex-key` 的 docker exec，且含 AIza 的 signoffs.json 不會被轉送。
     - 新增 `m5_pre4_vertex_key_shape_check_reports_bool_only`：authorized_user ADC、空檔、字元集不合三種情況都送 `false`；缺憑證檔時不送欄位；環境變數裡的 key 不轉送。
     - stub 的 argv-leak 偵測加上 `AIza`，`assert_clean` 也加入假 Vertex key。
   - `m5_trial_gate.rs`：
     - fixture 改用 `vertex_key_shape_ok: true`；credential_scope 反例 1、2 改用 `null`／`false`。
     - collector stub 改印 `true`，並斷言 HostFacts 帶布林、不帶 `vertex_api_key`。
     - 新增 `m5_pre4_host_facts_refuses_raw_vertex_key`：帶原值的 HostFacts 一律 exit 2、stdout 為空、stderr 不含原值。

## 先紅後綠紀錄

實作前，新測試與改過的測試都是紅的：
- `m5_pre4_vertex_key_raw_value_stays_in_host_shape_check`：`host-facts-stdin contains credential material`
- `m5_pre4_vertex_key_shape_check_reports_bool_only`：`left: None, right: Some(Bool(false))`
- `m5_pre1_host_collector_uses_frozen_repo_and_branch_names`：`left: Null, right: Bool(true)`
- `m5_pre4_host_facts_refuses_raw_vertex_key`：`left: Some(3), right: Some(2)`，代表原值被接受
- `m5_pre6_credential_scope_rejects_false_green…`：`HostFacts JSON 格式錯誤`，新欄位尚不存在

實作後全部轉綠。另做了一次變異檢查：暫時拿掉 `tainted()` 裡的 `"AIza"`，`m5_pre4_vertex_key_raw_value_stays_in_host_shape_check` 會轉紅；檢查完已還原。

## 驗收命令結果

環境：雲端 root。cargo 改由非 root 使用者 `builder` 執行（`runuser`，`CARGO_HOME=/tmp/builder-cargo`）。mingw 已用 apt 安裝。

| 命令 | 結果 |
|---|---|
| `scripts/gates.sh . fmt`（`cargo fmt --all -- --check`） | 通過（rustfmt 套用後重驗） |
| `cargo clippy -q --workspace --all-targets -- -D warnings` | 通過 |
| `cargo clippy -q -p thala-daemon --features test-support --all-targets -- -D warnings` | 通過 |
| `cargo clippy -q --workspace --all-targets --features thala-daemon/test-support -- -D warnings` | 通過 |
| `cargo clippy -p thala-daemon --features test-support --all-targets --target x86_64-pc-windows-gnu -- -D warnings` | 通過 |
| `scripts/gates.sh . windows`（`cargo check --workspace --all-targets --target x86_64-pc-windows-gnu`＋windows-clippy） | 通過 |
| `scripts/gates.sh . domain-deps` | 通過 |
| `cargo test -p thala-daemon --features test-support --test m5_thala_ctl_scripts` | 17 passed |
| `cargo test -p thala-daemon --features test-support --test m5_trial_gate` | 112 passed |
| `--test m5_ops_hook_scripts --test wp4b_scripts --test wp14d_scripts --test wp14d_r4_scripts`（同樣 source m5.sh） | 23／11／7／7 passed |
| `cargo test -p thala-domain --test naming_lint`（spec 有改） | 20 passed |
| `cargo test -p thala-daemon --lib`（含與不含 `--features test-support`） | 526／574 passed，9 failed，全部屬環境因素（見下） |

### lib 的 9 個失敗：全部屬環境因素，與本項無關

- 8 個 `layout::tests::*`（s11_6_missing_shared_pack_and_info_are_created、s11_6_shared_objects_require_world_readable_immutable_files、s17c_2_init_crash_points_converge_with_intake_closed_{backups_permissions,layout_mkdir_before_permissions,local_state_mkdir_before_permissions}、s17c_2_seeded_git_config_with_group_and_other_write_is_refused、s17c_2_seeded_git_layout_requires_core_owned_components、s17c_2_worktrees_layout_survives_git_worktree_prune）
  - 原因：這些測試要求 root 身分（`expected 0:0`、`chown … Operation not permitted`），以非 root 的 builder 跑才失敗。
  - 驗證：以 root 直接執行同一個已建好的 lib 測試二進位，`layout::tests` 14 個全過。
- 1 個 `skills::periodic_scan_tests::s9_6_sync_skills_keeps_nested_symlink_boundary_and_invalid_entries`
  - 原因：雲端映像沒有 `rsync`（`sync-skills.sh: line 43: rsync: command not found`）。依規則，apt 只能用來裝 mingw，所以沒有安裝 rsync。
  - `sync-skills.sh` 本項沒有修改。

### 未執行（依 4b 交由編排者本機非 root 完整重跑）

- `cargo test --workspace`（整包）
- `cargo test -p thala-daemon --features test-support --no-fail-fast`（整包，含 release.rs 等慢測試）
- 其他與本項無關的 thala-daemon test target

## spec_gaps

1. 裁決要求「同步改 §4.3a／§5.2 相關一行」，但 §4.3a（第 940～1211 行，子 claim 自動建立）沒有任何 Vertex、preflight 或 HostFacts 相關內容，所以只改了 §5.2。請編排者確認 §4.3a 是否為筆誤。
2. host 端只檢查約定路徑 `creds/pi/vertex-key`。如果 Vertex profile 設成非預設的 `key_file`（`cred_grant.rs` 註解有提到 `pi/trial-vertex-key` 這類情況），J13 第 16 項會判「缺少 Vertex 憑證」，是 fail-closed，不會誤判綠燈。這是舊有限制，本項未擴張處理。
3. 形狀判定改用 sync-creds 的檢查（express key `[A-Za-z0-9._~+/=-]{16,512}` 或 service_account JSON）之後，原 Rust 端「AIza 開頭、長度 35～45」的較嚴檢查已移除。這符合 §1.7 第 16 項「通過 sync-creds 的離線形狀檢查」與 m5-owner-31／40（兩種形式都要支援），但寬鬆程度和舊程式不同，特此記錄。

## 未完成項目

無（本子任務 1/4 範圍內）。
