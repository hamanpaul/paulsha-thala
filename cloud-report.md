# m5-isolation-egress r84 雲端報告（ISO-4）

- 起點：`wt/m5-core/m5-isolation-egress` @ `0ee4dae3be26424181503485bb62d83466362f1c`（核對相符）
- 產出 commit：`b6396be`（已推回 `wt/m5-core/m5-isolation-egress`）
- 結果：完成並提交；失敗項目全部判定為環境因素（逐條列於下文）

## 做了什麼

只在容器模式（`DeploymentKind::Container`）生效，Local 路徑不變。

1. **未啟動事故清理（`crates/thala-daemon/src/uid_lease.rs`）**
   - `tick` 在既有租約回收之後呼叫 `clean_unlaunched_incidents`（啟動序列的 `reconcile` 同樣會跑）。
   - 對象：`load_isolation_incidents_pending_cleanup` 中 job 從未 launch（runtime 欄位全 NULL）的 attempt，依 attempt 分組。
   - 只有該 attempt 的**全部**事故都有 owner 裁決才清理；未裁決時不動現場（不殺程序、不刪目錄、不寫 doctor），owner 長時間不裁決就一直持有。
   - 依序執行的步驟：
     1. 確認沒有 spawn：仍為 Ready、runtime 欄位全 NULL、沒有 launch 中登記、沒有程序樹退出列，而且 launch 準備已整份封存（runtime 目錄、HOME、skill mount，local gate 另含 candidate-test 目錄都不在原位）。
     2. 終止租約 UID 的程序並確認已消失。受保護身分一律拒絕；沒有現役租約時跳過這一步。
     3. 撤銷憑證。
     4. 復原 worktree 身分。
     5. 清理 HOME／TMP／attempt objects／candidate，再以既有 `cleanup_pending` 確認沒有殘留。
   - 全部步驟成功後，逐筆呼叫 `record_isolation_cleanup`，最後一筆寫入時由 store 釋放 UID。
   - 任何一步失敗就停在該步，UID 保持持有：stderr 留紀錄；doctor 寫一筆 `UidLeaseHeld`，內容含事故 id、失敗步驟、錯誤與「自事故偵測起已持有 N 秒」。同一 job 只保留最新一筆，清理完成後移除，下一輪重試。
   - 本流程不寫 `process_tree_exits`，也不標記 `processes_cleared`。
   - 清理步驟以私有 trait `UnlaunchedCleanup` 注入：正式版是 `RootUnlaunchedCleanup`，單元測試用假步驟。沒有新增 pub 型別或欄位。
2. **rediscover（`launch.rs` 的 `rediscover_ready_jobs`）**
   - 載入尚待清理的事故 attempt。local gate 的 candidate-test 目錄仍在原位時，納入存在判定與「沒有 runtime 目錄與 launch.json」的封存分支。
   - 效果：重啟後能補完「事故已記錄、封存只做一半（或尚未清除登記）」的狀態。其餘中間狀態沿用既有放棄路徑。
3. **retention（`retention.rs`）**
   - 新增類別 `IsolationArchive`（隔離事故封存）。
   - 回收條件全部成立才刪：
     - 從未 launch、仍為 Ready、沒有 launch 中登記
     - 沒有退出列
     - UID 租約已釋放
     - 該 attempt 每筆事故都有 resolution **與** cleanup
     - 最後一筆 cleanup 起已滿 `retention_secs`
   - 符合條件時，只刪 `isolation_root` 下名稱嚴格符合 `launch-abandoned-<job>@<attempt>-<序>-<pid>-<32 hex>` 的封存。
   - 事故列、裁決與清理紀錄永不刪。只有 resolution、只有 cleanup、或只是 runtime 為 NULL，都不會觸發回收。
4. **測試**
   - `uid_lease` 單元：注入步驟的成功／逐步失敗／重試、等待全部裁決、已 launch 的 attempt 不走此流程、以真實步驟加假 pid 的端到端與 5 個反例。
   - `#[ignore]` root 測試：`m5_iso4_root_unlaunched_cleanup_kills_uid_processes_and_releases_lease`（缺 root 時明確失敗）。
   - `retention` 單元：回收與 6 種保留反例，含 Local 部署不回收。
   - 整合測試 `tests/m5_iso4_rediscover/mod.rs`（掛在 `m5_isolation_egress`）：重啟補完封存與清除登記、反例，以及「停機期間已裁決 → 啟動對帳先保持持有 → rediscover 補完 → 清理並釋放」。

## 先紅後綠紀錄

- `uid_lease` 已先寫好實作，因此以「`clean_unlaunched_incidents` 改為直接 return」模擬退化跑紅（之後已移除，提交內沒有暫時碼）。6 筆失敗：
  - `..._runs_steps_in_order...`／`..._waits_until_every...`：`left: [] right: [ConfirmNeverSpawned, StopUidProcesses, RevokeCredentials, RestoreWorktreeIdentity, RemoveWritablePaths]`
  - `..._failure_holds...`：`ConfirmNeverSpawned 失敗後不得執行後續步驟`
  - `m5_iso4_root_tick_cleans...`：`left: [] right: 1`
  - `m5_iso4_root_tick_holds...`：`launch 中登記: [] right: 1`
  - `m5_iso4_retention_reclaims...`：removed 為空，預期兩筆封存
- 整合測試（rediscover 改動前）：
  - `登記未清、封存未完成：candidate-test 目錄必須封存：[]`
  - `未裁決：candidate-test 目錄必須封存：[]`
- 實作後全部轉綠。

## 驗收命令結果

以非 root 使用者 `builder` 執行：toolchain 複製到可讀位置，`CARGO_HOME` 放在 `/tmp`。第一次帶 debuginfo 的建置把磁碟配額用完，之後改設 `CARGO_INCREMENTAL=0`、`CARGO_PROFILE_{DEV,TEST}_DEBUG=0`，未改 repo 設定。

| 命令 | 結果 |
|---|---|
| `cargo fmt --all -- --check` | ✅ |
| `cargo clippy --workspace --all-targets -- -D warnings` | ✅ |
| `cargo clippy -q -p thala-daemon --features test-support --all-targets -- -D warnings` | ✅ |
| `cargo clippy -q --workspace --all-targets --features thala-daemon/test-support -- -D warnings` | ✅ |
| `cargo check --workspace --all-targets --target x86_64-pc-windows-gnu`（已裝 mingw） | ✅ |
| `cargo clippy -p thala-daemon --target x86_64-pc-windows-gnu --all-targets -- -D warnings` | ✅ |
| `cargo clippy -p thala-daemon --features test-support --all-targets --target x86_64-pc-windows-gnu -- -D warnings` | ✅ |
| `scripts/gates.sh . domain-deps` | ✅ |
| `cargo test -p thala-daemon --lib iso4` | ✅ 10 passed、1 ignored（root） |
| `cargo test -p thala-daemon --features test-support --test m5_isolation_egress iso4` | ✅ 4 passed |
| root 測試以 root 直接執行 lib 測試 binary（`--ignored --exact`） | ✅ passed；以非 root 執行時明確失敗 |
| `cargo test -p thala-daemon --lib --no-fail-fast` | 568 passed、1 failed（環境 E1） |
| `--features test-support` 的 `m5_isolation_egress`／`uid`／`uid_daemon`／`wp13_storage`／`wp7_r11_rulings` | ✅ 53／19／7／4／9 passed |
| `--features test-support` 的 `launch`／`wp14b_c8c1` | ✅ 43／5 passed |
| `--features test-support` 的 `crash` | 32 passed、2 failed（環境 E4） |
| `cargo test --workspace --no-fail-fast`（timeout 590s） | thala-daemon 各 target 都跑完，失敗只有 E1～E3；跑到 thala-store `m5_store_api` 時逾時 |

### 環境因素失敗（逐條）

- **E1** `skills::periodic_scan_tests::s9_6_sync_skills_keeps_nested_symlink_boundary_and_invalid_entries`：容器沒有 `rsync`（`sync-skills.sh: rsync: command not found`），依規定不另行 apt 安裝。
- **E2** `m5_egress_capture_scripts::m5_egr_capture_lifecycle_start_stop_status_stub`：PID 1 是 firecracker 的 `process_api`，不回收孤兒程序；被 stop 的程序成為 zombie（已以 ps 確認 defunct、PPID 1），`/proc/<pid>` 因此殘留。
- **E3** `m5_pi_vertex` 3 筆：
  - `s17_1_pi_vertex_api_key_mode_passes_owner_location_through`
  - `s17_1_pi_wrapper_maps_endpoint_env_without_argv_secret`
  - `sp2::s17_1_pi_google_profile_selects_provider_flag_from_spike_locked_1_3_0`

  fixture 以 `PATH=/usr/bin:/bin` 尋找 `node`，本容器的 node 只在 `/opt/node22/bin`。
- **E4** `crash`：`s11_7_crash_after_spawn_adopts_running_wrapper`、`s17f_k11_crash_after_sqlite_launch_reattaches_without_redispatch`。
  - 失敗的斷言在呼叫 rediscover 之前的 `inspect_runtime`（`ForeignProcess != Alive`），本項改動不在這條路徑上。
  - 兩者單獨重跑都能通過；`s11_7` 在未改動的 base `0ee4dae` 上同樣失敗。判定為本環境的程序識別時序不穩。

### 未執行

依編排者補充縮小驗收範圍，以下未跑：

- 完整的 `cargo test --workspace`（只跑到中途逾時）
- 完整的 `cargo test -p thala-daemon --features test-support --no-fail-fast`（release.rs 等其餘 target）

## spec_gaps

1. **doctor 持久性**：daemon 主迴圈每輪以當輪收集的 `doctor_entries` 覆寫 `daemon-doctor.json`。uid_lease 以檔案寫入的 `UidLeaseHeld`（既有的 `record_lease_held` 與本項的持有原因）會在同一輪被覆寫，monitor 只看得到一瞬間；stderr 則持久。要持久顯示，需要在 `bin/thala-daemon.rs` 主迴圈併入，或改成由 store 推導，這不在本項的檔案範圍。
2. **launch 路徑**：launch 路徑目前還沒有呼叫 `record_isolation_incident`；`load_launchable_jobs`／`launch_recheck_for` 也不看未裁決事故。事故 attempt 一旦清除 launch 中登記，仍是 current Ready，下一輪可能被重新 launch（探針重跑、重複封存）。應由後續子任務處理：偵測 → 記錄 → 封存 → 清除登記，並阻止重新 launch。
3. **清理前置與封存範圍綁定**：未啟動清理的前置是「launch 準備已整份封存」（HOME 也必須不在原位，因為既有的 `isolate_unlaunched` 會連 HOME 一起封存）。若後續子任務決定事故時不封存 HOME，此前置會讓清理一直保持持有，需同步調整。
4. **封存保留期**：計畫沒有指定事故封存的保留期長度，本項沿用 `retention_secs`，從最後一筆 cleanup 起算。
5. **其他封存的回收**：沒有事故的一般 `launch-abandoned-*` 與 `runtime-orphan-*` 封存仍沒有回收規則（M3 既有行為，本項未擴張）。
6. **沒有現役 UID 租約的事故 attempt**：不終止任何程序、不做 UID 殘留檢查（沒有可歸屬的 UID），只清目錄與復原 worktree 身分後寫清理證據。

## 未完成項目

無（本項範圍內）。完整 workspace 與 test-support 全套測試留給編排者在本機以非 root 重跑。
