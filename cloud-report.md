# m5-report-benchmark r17 雲端報告（WP6-11 X3 計數）

- 起點：`wt/m5-core/m5-report-benchmark` @ `92bb48c`（已核對）
- 結果：驗收通過，已提交並推送一個 commit `bfda54f` 到 `wt/m5-core/m5-report-benchmark`
- 執行身分：非 root 使用者 `builder`（`CARGO_HOME=/tmp/builder-cargo`，repo 與 target 交給它），已裝 `gcc-mingw-w64-x86-64`，Windows gate 有實跑

## 做了什麼

1. `crates/thala-daemon/src/cli_m5/report/x3.rs`（新檔，全部 `pub(crate)`／`pub(super)`）
   - `target_identity_mismatches(results)`：`acceptance=applied` 且 `mismatch_json` 原文含 `"build_id"`（`BindingMismatch::BuildId` 的標籤，與 0002 觸發器的 `instr` 判準相同）才計 1；history_only（已攔下）不計；竄改成無法解碼的文字照樣計。
   - `restart_lost_jobs(jobs, exits, restarts)`：每次重啟（`before`→`after` runtime instance）前在 `before` 下 launch 的 job，必須是 reattached（仍在 `after` 下 launched）、terminal 已收取，或 confirmed absent（`process_tree_exits` 有列）後已有同 claim、同 stage、attempt 較大的新 attempt；三者皆非計 1。
   - `populate`：取 cohort 每個 item 的 claims＋child_claims 的 job、job result 判定與 process tree exit；重啟取 `runtime_instances` 相鄰兩列、且新列 `created_seq` 晚於量測凍結安裝序號者（cohort 期間）。
   - `text_line`：文字報表加一列 `X3 #1302 target identity 不符：N；restart 丟 job：M`，任一非 0 加註「（X3 未交付）」。
2. `crates/thala-daemon/src/cli_m5/report.rs`：加 `mod x3;`，在同一唯讀交易內 `interventions::populate` 之後呼叫 `x3::populate`，文字輸出加 `x3::text_line`。
3. `crates/thala-store/src/facts.rs`（依編排者 2026-10-27 缺口 6 裁決，唯讀、additive）：
   - `load_job_result_acceptances(connection, claim)`：回傳 `(job, result_seq, applied, mismatch_json 原文)`。
   - `load_runtime_instances(connection)`：全部 runtime instance 與 `created_seq`，依建立順序。
4. 測試
   - F-X3-1 `x3_cohort_target_identity_mismatch_count_zero`（x3.rs mod tests，共同）：applied＋build_id 不符 → 1 且文字含「未交付」；反例 history_only／無不符／非 target identity 不符 → 0。另有 4 個分支測試（標籤對齊 serde、竄改文字、三種恢復條件與 stage 不同的 attempt、範圍外 job）。
   - F-X3-2 `x3_restart_lost_job_count_from_c8_events`（`tests/m5_report.rs`，`#[cfg(unix)]`，只用 store 寫入 API＋真 CLI）：重啟前 0 → C8 確認 absent 並記新 instance 後 1（文字含「restart 丟 job：1」「未交付」）→ 補新 attempt（generation +1）後 0。
   - store：`m5_report_facts::job_result_acceptances_keep_stored_tag_and_raw_mismatch`、`m5_report_facts::runtime_instances_list_every_instance_change_in_creation_order`。
   - 紅燈紀錄（樁回傳 0 時）：F-X3-1 `left: 0 right: 1`；F-X3-2 在計數斷言 `left: 0 right: 1`（造資料步驟全成功）。

## 驗收命令結果

| 命令 | 結果 |
|---|---|
| `cargo fmt --all -- --check` | 通過 |
| `cargo clippy --all-targets -- -D warnings` | 通過（途中修 `type_complexity`→私有 type alias、測試 `cloned_ref_to_slice_refs`） |
| `cargo clippy -q -p thala-daemon --features test-support --all-targets -- -D warnings` | 通過 |
| `cargo clippy -q --workspace --all-targets --features thala-daemon/test-support -- -D warnings` | 通過 |
| `cargo clippy -p thala-daemon --features test-support --all-targets --target x86_64-pc-windows-gnu -- -D warnings` | 通過 |
| `cargo check --workspace --target x86_64-pc-windows-gnu`（另加 `--all-targets`） | 通過 |
| `cargo test -p thala-daemon x3_` | lib 5 passed；`m5_report` 2 passed |
| `cargo test -p thala-daemon --lib` | 554 passed、1 failed、1 ignored；失敗為 `skills::periodic_scan_tests::s9_6_sync_skills_keeps_nested_symlink_boundary_and_invalid_entries`，stderr `sync-skills.sh: line 43: rsync: command not found`——雲端容器沒有 rsync，屬環境因素，與本項無關（未改 skills 或腳本） |
| `cargo test -p thala-daemon --test m5_report` | 27 passed |
| `cargo test -p thala-store`（全部 test target） | 全數通過（含 `m5_store_api` 46 passed） |
| `cargo test -p thala-domain --test naming_lint` | 20 passed |
| `scripts/gates.sh . domain-deps` | 通過 |

未跑（依編排者縮小範圍的補充指示）：`cargo test --workspace` 全部、`cargo test -p thala-daemon --features test-support --no-fail-fast`、`scripts/gates.sh . all`。rsync 依指示不自行安裝。

## spec_gaps

1. 任務書列的可用 API `load_job_results` 不回傳 `acceptance`／`mismatch_json`，而報表不得自寫 SQL；我把缺口 6 裁決的「build-id 唯讀查詢」解讀為涵蓋已存的 build-id 判定，新增 `facts::load_job_result_acceptances`（附 store 測試）。請編排者確認在授權範圍內；不在的話請改由 WP3 交付同簽名函式。
2. facts 只能列出 C8 runtime instance 變更（`runtime_instances` 新列）的重啟時刻；runtime instance 不變的 Core／daemon 重啟（INJ-01、INJ-02 類）沒有任何持久紀錄，`restart_lost_jobs` 數不到這類重啟後卡住的 job（只能從 open item／active job 間接看到）。要涵蓋需新增重啟事件契約（WP1／WP2／WP3）。
3. 經 store API 寫入時，applied 列的 `mismatch_json` 一律是 NULL，0002 觸發器也擋下 build-id 不符卻 applied 的寫入，所以 #1302 計數在實跑中恆為 0，只能抓到繞過觸發器的直寫。依任務書以 `mismatch_json` 判斷：applied 但 actual_build≠expected_build、mismatch 為 NULL 的竄改列不在這個口徑內，這類直寫改由 witness／mutation audit 偵測。
4. §7.2 定稿鎖 (a)～(v) 沒有把 `target_identity_mismatches`／`restart_lost_jobs` > 0 列為 blocker；本項只填欄位並在文字標「X3 未交付」，沒改 domain 的 `finalize_blockers`。
5. 「confirmed absent 後的新 attempt」採同 claim、同 stage、attempt 較大（對齊 Core 的 attempt 編號；stage 合約改變時 job id 也會變），不要求 generation +1。
6. #1302 子項另需 F-RC1 C4 重跑（WP18），不在本項。

## 未完成項目

無（本子任務範圍內）。上面列的未跑驗收由編排者本機以非 root 完整重跑。
