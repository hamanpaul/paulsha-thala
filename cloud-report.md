# m5-isolation-egress r87 雲端報告（ISO-7：launch 隔離拒絕點、全域停派與回歸）

- 基底：`c3f0996`（已核對）；wt 分支新 commit：`a875d8a`（只此一個）。
- 改動檔：`crates/thala-daemon/src/launch.rs`、`crates/thala-daemon/tests/m5_isolation_egress.rs`（掛模組＋root fixture 改斷言）、新增 `crates/thala-daemon/tests/m5_iso7_launch/mod.rs`。未動 changelog、docs、store、isolation_run.rs、uid_lease.rs。

## 做了什麼

1. **型別化拒絕點**（launch.rs）：私有 `LaunchStep { Continue, HaltRound }`、`IsolationRefusal { phase, kind, reason }`、`LaunchAuthorization::IsolationHalt`。authorize 之後的拒絕點一律走 `refuse_for_isolation`：先 `record_isolation_incident`，再照舊 `isolate_unlaunched`＋`clear_launch_pending`；job 留 Ready、UID lease 持有；不論事故寫入成敗都回 `HaltRound`（寫入失敗 → 本輪停止後續 launch）。
   - BeforeAgent 探針：`before_agent/leak|residue|probe_error|probe_rejected`（`before_agent_refusal` 直接對 `run_before_agent_probe` 的結果分類，doctor 與原本相同）。
   - `lease_apply` 失敗：`launch_prepare/lease_unsafe`；`cred_grant::materialize` 失敗：`launch_prepare/credential_failed`；白名單紀錄失敗（僅容器）：`launch_prepare/missing`。
   - 一般 `UidPoolExhausted` 不變（可重試、不建事故、不停派）。
2. **全域停派（僅容器部署）**：`launch_ready_jobs` 每輪開頭讀未裁決事故，非空即本輪不 launch（含 local gate）；讀取失敗以 `Err` 回傳（與 `load_launchable_jobs` 同處理），不當空集合。`authorize_launch` 的 IMMEDIATE 交易內重查，查詢錯誤即 `IsolationHalt`。harvest／cancel／UID 清理／rediscover 不受影響。Local 與空事故集合行為不變。
3. **測試接縫**：`launch::override_container_root_owner_for_test`（test-support，thread_local）只替換容器準備目錄的 root 擁有者，讓非 root 走完整容器 launch。
4. **停派與 T2 暫停計時現況**：停派已接（每輪開頭＋authorize 重查）；`suspension_spans` 未寫，T2 暫停計時尚未開始，待 WP4×WP8 合併時接 WP4 的 suspension 寫入 API。

## 測試（`m5_iso7` filter，非 root 注入探針）

`m5_iso7_launch::` 9 支：四種探針拒絕（事故、job suspect、claim `Blocked(IsolationIncident)`、doctor `IsolationLeak`／`ProbeResultRejected`、同 repo 並行視窗失效、第二輪 spawn 0 且不準備任何 job）；launch_prepare 三種；事故寫入失敗停本輪；authorize 交易內重查（中途事故／讀取失敗）；owner retry 新 attempt 重新探針並產生新事故、再 retry 乾淨即 launch；withdraw 關 claim、UID 清理前不重用（他 job 只得一般池滿）；重啟後不變；一般池滿；空事故集合與 Local 回歸。
root fixture `m5_iso5_before_agent_leak_never_spawns_wrapper` 改斷言持久狀態（事故列、store 重建 doctor、pending 清除、lease 持有、claim blocked、下一輪停派），維持 `#[ignore]`。

先紅證據（變異測試，各自至少一支轉紅後還原）：去掉每輪開頭停派、去掉 authorize 重查、事故不寫入、拒絕後繼續本輪、lease_apply 照舊回錯、Local 也停派、residue 誤記 leak、不清 launch 中登記——8 個變異全部被抓到。

## 驗收命令（以非 root `builder` 使用者執行）

| 命令 | 結果 |
|---|---|
| `cargo fmt --all -- --check`（gates fmt） | 通過 |
| `cargo clippy --workspace --all-targets -- -D warnings`（gates clippy） | 通過 |
| `cargo clippy -q -p thala-daemon --features test-support --all-targets -- -D warnings` | 通過 |
| `cargo clippy -q --workspace --all-targets --features thala-daemon/test-support -- -D warnings` | 通過 |
| `cargo clippy -p thala-daemon --features test-support --all-targets --target x86_64-pc-windows-gnu -- -D warnings` | 通過（已裝 mingw） |
| gates windows（`cargo check --workspace --all-targets --target x86_64-pc-windows-gnu`＋windows clippy）、domain-deps | 通過 |
| `--test m5_isolation_egress`（含 m5_iso7 9 支） | 62 passed、9 ignored |
| `--lib`（test-support） | 617 passed、1 failed（環境，見下） |
| 相關 target：launch、m5_iso6_isolation_cli、c5、m5_copilot、m5_pi_vertex_wiring、uid、uid_daemon、wp14b、wp14b_c8c1、wp14b_missing_harness、wp7_r12_rulings、lifecycle、m5_concurrency_queue、regression、wp5_periodic | 全部通過 |
| `--test crash` | 33 passed、1 failed（環境，見下） |

環境因素失敗（與本項無關）：
- `skills::periodic_scan_tests::s9_6_sync_skills_keeps_nested_symlink_boundary_and_invalid_entries`：容器缺 `rsync`。
- `crash::s17f_k4_crash_after_spawn_adopts_running_wrapper`：`ForeignProcess`≠`Alive`；把 launch.rs 換回基底版本重跑 5/5 同樣失敗，屬本雲端容器的程序識別環境。

未執行：`cargo test --workspace --no-fail-fast`、`cargo test -p thala-daemon --features test-support --no-fail-fast` 全量（依 4b 由編排者本機跑）。root／Docker 驗收：root fixture 以 root 試跑因 store 拒絕 root 建維護鎖而無法執行，**未列為通過**，留 WP18。

## spec_gaps

1. 白名單紀錄失敗的事故 kind：DDL 沒有專屬值，暫用 `missing`（phase `launch_prepare`），請裁決。
2. `lease_apply` 不回型別化錯誤且 uid_lease.rs 不在本項檔案清單：authorize 後 lease_apply 的任何失敗都記 `lease_unsafe`（reason 帶原錯誤），不只「UID 不安全或已有程序」。
3. `isolation_run::before_agent_allows_spawn` 現在只剩其單元測試使用；分類邏輯在 launch.rs 重寫一份（isolation_run.rs 不在清單），建議後續項收斂。
4. 新增 test-support 公開函式 `override_container_root_owner_for_test`（非型別／欄位），供非 root 端到端測試。
5. local gate 的 candidate gate 未另寫端到端（停派在逐 job 之前，結構上涵蓋）。
6. 測試的故障注入用 TEMP trigger 與一筆 `detected_unix=-1` 的事故列（只用於失敗注入）。
7. T2 `suspension_spans` 未接（WP4×WP8）。
