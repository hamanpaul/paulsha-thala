# m5-isolation-egress r85 雲端報告（ISO-5：doctor 重建與並行視窗失效改用事故來源）

- 起點 HEAD：`b6396be390a6c116b8549f15fe888aa83ebfab18`（核對相符）
- wt 分支新 commit：`3d825f6`（已推送 `wt/m5-core/m5-isolation-egress`）
- 執行身分：非 root 使用者 `builder`（`CARGO_HOME=/tmp/builder-cargo`，沿用同一 target 目錄）；mingw 已安裝，Windows gate 有執行。

## 做了什麼

1. **doctor（`crates/thala-daemon/src/isolation_run.rs`）**：`store_derived_doctor_entries` 新增讀取
   `load_unresolved_isolation_incidents`，每個未裁決事故產生一筆 `IsolationLeak`（claim／job 取事故列，
   detail 含 incident_id、phase／kind、reason），不依賴 probe 列，因此涵蓋零 probe 列的探針錯誤、schema 拒收、
   launch_prepare 類；裁決後不再列出。既有 `ProbeResultRejected`（`before_agent_allows_spawn` 當輪回報）不變。
2. **doctor builder（`crates/thala-daemon/src/bin/thala-daemon.rs`，只動啟動段）**：啟動時第一次整檔覆寫
   `daemon-doctor.json` 前也併入 store 推導條目（`#[cfg(unix)]`，去重）。理由：迴圈在 git effects 關閉時會提早
   return、不重寫 doctor，重啟後若只靠迴圈，未裁決事故會從 doctor 消失。每輪迴圈原本的呼叫保留。
3. **並行視窗（`crates/thala-store/src/facts/m5.rs`）**：`load_parallel_windows` 起載入 `WindowIncidents`
   （全部歷史事故，不因裁決／清理隱藏；repo 經 job→claim→根 claim，與視窗以根 claim 分組一致；以及每個 launched
   job 的 seq 端點），傳入 `window_view`。計數規則：
   - 視窗起訖以 seq 定義：起點＝開窗那一秒 launch 的視窗 job 之 launch 前錨點（`launch_pending_seq`，無則
     `created_seq`）最小者；終點＝關窗那一秒結束的視窗 job 之 terminal `result_seq` 最大者，任一無 terminal
     seq（仍在執行）即無上界。同秒先後由 seq 決定，邊界取保守側。
   - 同 repo、`detected_seq` 落在範圍內的事故計入，不要求事故 job 曾 launch、不要求事故 claim 在視窗 claims 內。
   - 視窗 job 自身的事故不論偵測先後都計入（與既有探針／摘要逐 job 判定一致）。
   - 每個事故列只走訪一次，同時符合兩條件也只計一次；owner 裁決不讓舊視窗恢復有效。
4. 沒有新增 pub 型別／欄位、DDL、changelog；只動本項列出的檔案與對應測試。

## 測試（先紅後綠）

| 測試 | 紅燈訊息（實作前） | 結果 |
|---|---|---|
| `isolation_run::tests::m5_iso5_doctor_rebuilds_unresolved_incidents_without_probe_rows` | `assertion left == right failed: []  left: 0 right: 3` | 綠 |
| `m5_concurrency_queue::m5_iso5_unlaunched_fourth_claim_incident_invalidates_window` | `同 repo、落在視窗 seq 範圍內的事故恰計一次 … isolation_violations: 0, certified: true  left: 0 right: 1` | 綠 |
| `m5_concurrency_queue::m5_iso5_window_incident_endpoints_are_seq_ordered` | `開窗 job 自身的事故計入 … isolation_violations: 0  left: 0 right: 1` | 綠 |

- doctor 測試：三筆零 probe 列事故（before_agent/probe_error、before_agent/probe_rejected、launch_prepare/lease_unsafe）
  → 三筆 `IsolationLeak`；doctor 檔整檔覆寫＋`open_path` 重開連線後重建結果相同；裁決其一後剩兩筆。
- 視窗測試全用 store 既有 API（`write_claim_facts_fixture`、`dispatch_job`、`begin_launch`、`launch_job`、
  `harvest_job_result_with_usage`、`record_isolation_*`、`resolve_isolation_incident`）。反例：開窗前（同秒、seq 較早）、
  他 repo、關窗後（同秒、seq 較晚）的他 claim 事故不計入。
- 變異檢查（暫改後已還原）：拿掉 seq 下界、拿掉 seq 上界、不計視窗 job 自身事故、改成只讀未裁決事故——四者皆使上列測試轉紅。

## 驗收命令（非 root `builder` 執行）

| 命令 | 結果 |
|---|---|
| `cargo fmt --all -- --check` | 通過 |
| `cargo clippy -q --workspace --all-targets -- -D warnings` | 通過（首次因 `Option::is_none_or` 超出 MSRV 1.80 被擋，已改 `matches!`） |
| `cargo clippy -q -p thala-daemon --features test-support --all-targets -- -D warnings` | 通過 |
| `cargo clippy -q --workspace --all-targets --features thala-daemon/test-support -- -D warnings` | 通過 |
| `cargo clippy -p thala-daemon --features test-support --all-targets --target x86_64-pc-windows-gnu -- -D warnings` | 通過 |
| `cargo check --workspace --target x86_64-pc-windows-gnu` | 通過 |
| `cargo test -p thala-store --no-fail-fast` | 36 個 target，547 passed、0 failed |
| `cargo test -p thala-daemon --features test-support --lib --no-fail-fast` | 615 passed、3 failed、3 ignored（3 項皆環境因素，見下） |
| `cargo test -p thala-daemon --lib isolation_run`（無 feature） | 14 passed、1 ignored |
| `cargo test -p thala-daemon --features test-support --test m5_isolation_egress --test m5_egress_verdict_cli --test m5_concurrency_queue` | 53＋13＋9 passed，9 ignored（需 root／容器） |
| `cargo test -p thala-daemon --features test-support --test lifecycle --test uid --test uid_daemon`（啟動 doctor 相關） | 31＋19＋7(+1) passed，39 ignored |

### 環境因素失敗（逐一判定，與本項無關）

1. `discovery::tests::linux_c5_fake_harness_rollout_is_thread_bound_and_fail_closed`、
   `discovery::tests::linux_discovery_timeout_bounds_pipe_readers_after_parent_exits`：只跑 `--lib` 時
   `target/debug/thala-fake-harness` 尚未建出（`fake harness binary is missing`）；`cargo build --bins` 後重跑 7 passed。
2. `skills::periodic_scan_tests::s9_6_sync_skills_keeps_nested_symlink_boundary_and_invalid_entries`：
   容器缺 `rsync`（`sync-skills.sh: line 43: rsync: command not found`）；依規定網路只用於 cargo 與 mingw，未安裝。

### 沒跑的（依 4b）

- `cargo test --workspace --no-fail-fast` 整包、`cargo test -p thala-daemon --features test-support --no-fail-fast` 整包
  （含 release.rs 等慢測試）、`scripts/gates.sh`：留編排者本機非 root 完整重跑。

## spec_gaps

1. **launch 沒有專屬 seq**：視窗起點只能用 launch 前錨點（`launch_pending_seq`，無則 `created_seq`），會把
   begin_launch 到 launch_job 之間（以及未經 launch 中登記者自建立起）偵測的事故也算進視窗（fail-closed 側）。
   要精確需 launch seq 欄位（DDL，屬 WP2），本項未做。
2. **視窗 job 自身事故不受 seq 範圍限制**：描述只寫「detected_seq 落在視窗範圍內」；本實作另把與視窗重疊的 job
   之事故不論偵測時點都計入（偵測時點不等於發生時點，與既有探針／摘要逐 job 判定一致）。若編排者要求嚴格只依 seq，請裁決。
3. **計數單位**：「同一事故不重複計數」以事故列為單位；同一 job 若同時有探針判定違規與事故列，兩種證據各計一次。
4. **repo 歸屬**：描述為 job→claim→repo；實作取根 claim 的 repo，與視窗以根 claim 分組一致（子 claim 與根 repo 不同時以根為準）。
5. **daemon 實機重啟**：未寫真 daemon 重啟的端到端測試；以 `open_path` 重開連線＋doctor 檔整檔覆寫的單元測試代表，
   啟動段 doctor 併入由 lifecycle／uid 相關 target 回歸確認未破壞既有行為。

## 未完成項目

- 無（本子任務範圍內）。後續子任務（事故實際寫入路徑等）依編排另派。
