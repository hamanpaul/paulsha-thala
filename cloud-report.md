# m5-workflow-samples-children r17 雲端報告（子任務 3/15：GS2）

- 基準 HEAD：`b9683f771cec9e5cb073914711a95e20078ee1d8`（核對相符）
- 產出 commit：`d7c9f21`（已推 `wt/m5-core/m5-workflow-samples-children`）
- 執行身分：cargo 全部以非 root 使用者 `builder` 執行（`CARGO_HOME=/tmp/builder-cargo`）；mingw 已以 apt 安裝。

## 做了什麼

1. **production 修正**（`crates/thala-daemon/src/harvest.rs`）：`build_evidence` 的 gate 分支，subject 為 `ShipCandidate` 時，required 面一律加入 `Surface::Base`。ship candidate 身分本身綁定 base；gate 定義驗證不動。`build_evidence` 改為 `pub(crate)`，只改可見性、沒有新名稱，讓測試 helper 能直接走 production。
2. **production 形狀測試**（先紅後綠）：
   - `harvest::tests::gs2_ship_gate_declaring_only_integration_tree_evidence_binds_base`：gate 只宣告 IntegrationTree，evidence 的面必須是 `{IntegrationTree, Base}`，且等於 ship candidate 的現行面；admission 也要通過。
     - 修正前失敗：`left: {IntegrationTree}`、`right: {Base, IntegrationTree}`。
   - `harvest::tests::gs2_candidate_gate_evidence_keeps_declared_surfaces_without_base`：反例。subject 為 candidate 時不補 Base。
   - `core_loop::m5_wp16_tests::ship_gate_evidence_tests::gs2_integration_tree_only_ship_gate_is_accepted_once_without_redispatch`：daemon 端到端，用 testkit 的 integration gate（只宣告 IntegrationTree）。production `run_tick` 派出一次，收取後即被採信，不重派並走到 merge。
     - 修正前失敗：Base 斷言失敗。另做了一次對照：暫時拿掉 Base 斷言、撤回修正，結果在重派斷言紅（`left: 2, right: 1`，attempt 2 為 Ready）。對照後兩檔皆已還原。
3. **測試 helper 改走 production 形狀**（`tests/m5_wp7/core_loop_tests.rs`，期望值未改）：
   - 刪除手加 Base 的 `ship_gate_surfaces`。
   - 新增 `production_gate_evidence`：組最小 LaunchRecord 與 JobResult，再呼叫 `crate::harvest::build_evidence`。
   - `harvest_ship_gate`、`harvest_pass` 的 gate 分支，以及 `queue_claim` 預寫的 ship gate evidence，都改用它。
   - `harvest_pass` 的 reviewer 對 ship 時改用完整 ship 面，與 production reviewer 分支同形。
   - `harvest_ship_gate` 改為 `pub(super)`，供 WP16 測試使用。
   - 只改 helper 之後，修正前有 3 個 WP7 測試轉紅：`s12a_target_advance_reuses_approval_when_diff_unchanged`、`m5_que3_non_head_auto_resync_under_continuous_target_advance`、`p4_daemon_conflict_resolution_chain_reaches_derived_approval`，證實 production 的缺陷。修正後全部轉綠。
   - testkit（`thala-testkit`）現況沒有手加 Base 的程式；r14 的手加 Base 位於當時停工、未提交的 `workflow_samples_tests.rs`，所以本輪不改 testkit。

## 驗收命令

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
| `cargo test -p thala-daemon --lib -- gs2_ m5_wp7_tests` | 18 passed |
| `cargo test -p thala-daemon --lib` | 556 passed，1 failed（環境因素） |
| `cargo test -p thala-daemon --features test-support --lib` | 604 passed，1 failed（同一條環境失敗） |
| `--features test-support --test regression --test inspect --test harvest_1302 --test harvest` | 全過（11／7／21／38） |
| `--features test-support --test core_loop --test m5_tier_selection --test m5_concurrency_queue` | 全過（42／22／9） |
| `--features test-support --test m4_merge` | 6 passed，1 failed（修正前基準也失敗，見下） |

### 失敗逐條判定

1. `skills::periodic_scan_tests::s9_6_sync_skills_keeps_nested_symlink_boundary_and_invalid_entries`
   - 原因：`rsync: command not found`。容器沒有 rsync，依規則不另裝，屬環境因素。r15、r16 也是同一條。
2. `m4_merge::e0_development_claim_reaches_done_via_local_merge_with_daemon`
   - 現象：daemon 啟動後隨即以「缺少目標分支 snapshot：repo/main」結束。
   - 對照：暫時還原本輪三檔、在基準 `b9683f7` 上重跑，失敗完全相同；之後以 diff 還原並逐檔 cmp 核對。
   - 不帶 daemon 的 e0 變體（完整走到 merge）通過。
   - 判定：與本項無關的既有失敗。疑為 daemon 執行端在 Core 補種 target-tip snapshot 之前就載入 claim facts 的啟動時序問題。這個 target 不在 4b 要求範圍內（主動加跑），請編排者以本機非 root 重跑確認。

### 未執行

- 整包 `cargo test --workspace` 未跑。
- `cargo test -p thala-daemon --features test-support --no-fail-fast` 未整包跑：release.rs 等慢測試及其他 target 未跑（4b 不要求）。

## spec_gaps

1. 本裁決（GS2）尚未登記到 `docs/m5-spec.md` §14.6、§13.5，依裁決由 WP19 記載；docs 不由本包修改。
2. `build_evidence` 改為 `pub(crate)`：只改可見性、未新增名稱，供 `#[path]` 掛入的 WP7／WP16 測試走 production。請編排者追認。
3. m4_merge e0 帶 daemon 的變體在基準上就失敗（見上），建議另行排查 daemon 啟動時序。
