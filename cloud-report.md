# m5-isolation-egress r88 雲端報告（rv5 #5：缺列與拒收 doctor 持久化）

- 起點 HEAD：`a875d8a02d7e1ead865f789c5bd3a278013817c2`（符合）
- wt 分支新 commit：`67b616a66b4c4aea85b341f7bbed36d2f0626092`（已推 `wt/m5-core/m5-isolation-egress`）
- cargo 以非 root 使用者 `builder` 執行（`CARGO_HOME=/tmp/builder-cargo`）；mingw 已安裝，Windows gate 有執行。

## finding 判定
成立。舊推導把「只有乾淨 BeforeAgent、沒有 AgentExited」一律當 Clean，終態 job 的 doctor 為空（F-ISO5 的 missing 情境在變異下重現 `[missing] ... []`）；AgentExited 拒收與 Core 的 IsolationLeak 都對共用 `daemon-doctor.json` 讀改寫，隨後被 daemon 整檔覆寫。

## 改動
1. `uid_lease.rs`：tree-exit 的 AgentExited 探針失敗改寫入 `isolation_incidents`（phase=`agent_exited`，schema 拒收 `probe_rejected`、其他失敗 `probe_error`，reason=`agent-exited 探針失敗：…`）；移除 `record_probe_rejected` 的 JSON 讀改寫。事故寫入失敗回 Err，不寫 processes_cleared，下個 tick 重試。
2. `harvest.rs`（Core）：移除 `record_isolation_doctor` 與 `claim_of`；`run_agent_exited_isolation` 只判定與記 stderr，不再碰 doctor 檔（簽章去掉 `config`）。
3. `isolation_run.rs::store_derived_doctor_entries`：無 AgentExited 時，job 已終態或租約已寫 `processes_cleared_seq`（含已釋放）→ `Missing`（`agent_ended`，讀取失敗 fail-closed）；仍在執行／從未 spawn 不判。未裁決 `probe_rejected` 事故另重建 `ProbeResultRejected`（detail＝reason，與 launch 當輪條目相同可去重）。
4. `bin/thala-daemon.rs` 未改：啟動與每輪 builder 本已呼叫 `store_derived_doctor_entries`。

## 測試（先紅後綠，已做變異驗證）
- 新增 `isolation_run::m5_wp8_store_derived_doctor_reports_missing_once_agent_ended`（終態／cleared／已釋放 → Missing；執行中／Ready 不列；跨 tick、doctor 檔覆寫、重開連線相同）。
- 改寫 `uid_lease::tree_exit_probe::m5_iso4_agent_exited_probe_rejection_records_doctor`（WP8 自有測試，原本斷言的正是本裁決移除的 JSON 寫入）：tick 後有 `agent_exited/probe_rejected` 事故、預放的 doctor 檔逐位元組不變、store 推導出 ProbeResultRejected＋事故 IsolationLeak＋Missing，第二個 tick 不重複，覆寫＋重開連線後相同。
- 新增 `m5_iso4_agent_exited_failure_not_cleared_until_incident_is_stored`（TEMP trigger 讓事故寫入失敗 → 不清除；移除後重試成功）。
- `tree_exit_probe_failure_still_clears_but_writes_no_row` 追加 `probe_error` 事故斷言；ISO-5 doctor 測試追加 ProbeResultRejected 斷言。
- `harvest` 的 `m5_iso10_core_harvest_reads_rows_only_missing_without_agent_exited` 追加「不建立 doctor 檔、store 推導有 Missing」。
- 整合 `m5_isolation_egress`：F-ISO5 改以新連線 `store_derived_doctor_entries` 取 doctor（期望 IsolationLeak 不變）並斷言 harvest 不碰 doctor 檔；新增真 daemon＋monitor Unix socket 測試 `m5_iso4_agent_exited_rejection_survives_doctor_rewrite_and_daemon_restart`（啟動重建、整檔覆寫後週期重發、daemon 重啟後仍在）。
- 變異：`agent_ended` 恆 false → 3 個 lib 測試與 F-ISO5 紅；停用 ProbeResultRejected 推導 → 真 daemon 測試紅。

## 驗收命令結果
| 命令 | 結果 |
|---|---|
| `cargo fmt --all -- --check`（含 gates.sh fmt） | 通過 |
| `cargo clippy -q --workspace --all-targets -- -D warnings` | 通過 |
| `cargo clippy -q -p thala-daemon --features test-support --all-targets -- -D warnings` | 通過 |
| `cargo clippy -q --workspace --all-targets --features thala-daemon/test-support -- -D warnings` | 通過 |
| `cargo clippy -p thala-daemon --features test-support --all-targets --target x86_64-pc-windows-gnu -- -D warnings` | 通過 |
| gates.sh windows（check --workspace --all-targets＋windows clippy）、domain-deps | 通過 |
| `cargo test -p thala-daemon --features test-support --lib` | 619 過、1 敗、3 ignored；失敗為 `skills::periodic_scan_tests::s9_6_sync_skills_keeps_nested_symlink_boundary_and_invalid_entries`：`rsync: command not found`（環境缺 rsync；skills.rs 未改） |
| lib 目標模組（isolation_run／uid_lease／m5_probe_harvest／m5_worktree_harvest），有／無 test-support | 各 54 過、2 ignored（WP18 root） |
| `--test m5_isolation_egress` | 63 過、9 ignored（WP18 root／Docker） |
| `--test m5_iso6_isolation_cli／m5_egress_verdict_cli／uid／uid_daemon／m5_residue／wp5_container` | 9／13／19（35 ignored root）／7（4 ignored）／11／6 全過 |
| `--test harvest／c6／harvest_1302／wp14_r7`（harvest fixture 使用者） | 38／14／21／7 全過 |
| `--test m5_pi_vertex`（非本項，順手跑） | 3 敗：缺 Node.js（環境） |

未執行（依 4b）：`cargo test --workspace` 全量、`cargo test -p thala-daemon --features test-support --no-fail-fast` 全量；root／Docker 的 ignored 驗收（含本輪改了 doctor 讀法的 `m5_iso5_nonroot_core_reads_agent_exited_row_written_by_root_daemon`），留 WP18／編排者本機。

## spec_gaps
1. 裁決提到 `before_harvest` phase 的「探針」拒收／失敗；規格 §9.1 只有 before_agent／agent_exited 兩次探針，BeforeHarvest 是 worktree 摘要檢查點，其失敗已由 `harvest_digest_events` 的 failed 答覆＋DetectedByWitness 介入列持久化並推導 WorktreeChangedBeforeHarvest，故本輪未寫 `before_harvest` 事故。
2. Missing 只對有 probe 列的 job 推導（容器 job spawn 前必有 BeforeAgent 列）；沒有任何 probe 列卻已執行的 job（如升級前舊 job）不判缺列，避免升級誤報。
3. 由 probe 列推導的 Missing／Leak／Diverged 在 owner 裁決相關事故後仍持續列出（store 沒有把判定連到裁決的事實）；只有事故衍生的條目會隨裁決消失。是否要隨裁決清除請編排者決定。
4. AgentExited 探針失敗現在成為未裁決事故 → 容器模式全域停派＋claim blocked（符合 §9.1(6) stop-the-line，但比舊行為「只讓該 job Failed(Sandbox)」更重），請確認。
5. 範圍外觀察：`uid_lease.rs` 的 `record_lease_held`／`replace_unlaunched_hold`（UidLeaseHeld）仍讀改寫共用 doctor 檔，同一輪即被 daemon 整檔覆寫；非本 finding（M4 s11_6／ISO-4），未改。
6. AgentExited 探針成功但回報 Leak／Diverged 時不寫事故（只 harvest 失敗＋doctor）；不在本裁決範圍。

## 未完成
無（本項範圍內）。
