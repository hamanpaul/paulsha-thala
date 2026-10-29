# m5-report-benchmark r20 雲端報告（WP6-14 定稿鎖：報表外事實）

- 基準 HEAD：`5e08a7de04bdd00f9ef50c7581401440a34e4ded`（相符）
- 新 commit：`825ac1dd7f0fb4a43526f5ceff064e069a55a7cd`（已推 `wt/m5-core/m5-report-benchmark`）
- 執行身分：非 root 使用者 `builder`（`runuser`，`CARGO_HOME` 放 /tmp）；Windows 交叉編譯器 mingw-w64 已以 apt 安裝。

## 做了什麼

改動 3 檔（皆在本任務清單內）：

1. `crates/thala-daemon/src/cli_m5/report/finalize.rs`（新檔）
   - `pub fn lock_blockers(out_dir, freeze, &mut report, now)`：先以 `<out>/rc-subset/<build>.json`（`{"build","passed"}`，deny_unknown_fields；讀不到、無法解析或 build 欄不符＝None）填 `build_cohorts.rc_subset_passed`，再合併 WP1 `finalize_blockers`、`signoffs::withdrawal_blocker`（(p)）與 `external_blockers`，依 §7.2 字母穩定排序。
   - `pub(crate) fn external_blockers`：(e) `<out>/freeze.json` 重算 digest 與 digest 欄任一 ≠ 庫內 → `(e) FreezeDrift`（含無法解析）；(l) `<out>/price-table.json`、`<out>/issues.json` 的 `Digest::of` ≠ 凍結；(n) `git rev-parse --abbrev-ref HEAD` ≠ `evidence_branch`（git 失敗＝unreadable）；(s) witness 清單中 UnattestedMutation／TriggerSetDrift／WorktreeChanged／OpsReceiptMismatch → `(s) <kind>`；(u) `report.control` 每筆經 `verify_control_raw(<out>/control-group/raw)`。
   - `refuse_protected_checkout`：HEAD＝trial／inject → 在組報表與寫讀回請求前直接 REFUSED（F-BYP7）。
   - 只讀一般檔（不跟隨 symlink）；git 經 `GitCli`（隔離設定、120 秒期限）。
2. `crates/thala-daemon/src/cli_m5/report.rs`：`pub mod finalize;`；移除 `--finalize` 的「尚未實作」早退；`--finalize` 一律重新組裝報表（含讀回等待），價格表固定讀 `<out>/price-table.json`（不符只記 (l)、不中斷）；blockers 非空 → 退出 3，stderr 首行 `REFUSED`、每個 blocker 一行；空 → 交 WP6-15（目前回「尚未實作」退出 2）。`usage` 已被消費，拿掉其 `#[allow(dead_code)]`。
3. `crates/thala-daemon/tests/m5_report.rs`：新增 F-RPT6、F-FRZ5、F-BYP7；F-ISS3、F-RPT14 補定稿半邊；`Evidence`（測試自己的 git checkout）、`finalize_refused`（真 CLI、只帶 PATH 與暫存目錄、斷言不寫 facts）；`registry()` 抽出並擴為 issue 12～16（`Fixture::submit` 共用）。

TDD 紅燈紀錄：(1) 編譯紅：`unresolved import thala_daemon::cli_m5::report::finalize`；(2) 骨架後執行期紅：CLI 測試 `left: Some(2) right: Some(3)`（「尚未實作」）、F-RPT6 `(a) open item: []`。實作後轉綠。

## 驗收命令結果

| 命令 | 結果 |
|---|---|
| `cargo fmt --check` | 通過 |
| `cargo clippy --all-targets -- -D warnings` | 通過 |
| `cargo clippy -q -p thala-daemon --features test-support --all-targets -- -D warnings` | 通過 |
| `cargo clippy -q --workspace --all-targets --features thala-daemon/test-support -- -D warnings` | 通過 |
| `cargo clippy -p thala-daemon --features test-support --all-targets --target x86_64-pc-windows-gnu -- -D warnings` | 通過 |
| `cargo check --workspace --all-targets --target x86_64-pc-windows-gnu` | 通過 |
| `scripts/gates.sh . fmt／clippy／windows／domain-deps` | 四段皆 `ALL_GATES_OK` |
| `cargo test -p thala-daemon m5_rpt6` | 1 passed |
| `cargo test -p thala-daemon --test m5_report`（含／不含 test-support） | 40 passed |
| `cargo test -p thala-domain --test naming_lint` | 20 passed |
| `cargo test -p thala-daemon --lib` | 557 passed、1 failed、1 ignored — 失敗的 `skills::periodic_scan_tests::s9_6_sync_skills_keeps_nested_symlink_boundary_and_invalid_entries` 為 `rsync: command not found`（雲端容器無 rsync；網路限制不得另裝），與本項無關，屬環境因素 |

未跑（依 4b）：`cargo test --workspace`、`cargo test -p thala-daemon --features test-support --no-fail-fast`、gates.sh 的 test 段——由編排者本機非 root 完整重跑。

## spec_gaps／偏差（逐條）

1. 可見性：任務寫 `mod finalize;`＋`pub(crate) fn external_blockers`；F-RPT6 必須在 `tests/m5_report.rs` 以測試組裝的報表呼叫，故比照 signoffs／x7 改 `pub mod finalize` 並新增 `pub fn lock_blockers`（函式，非新 pub 型別；`external_blockers` 維持 pub(crate)）。
2. F-RPT6「全部通過」基準除 (c) 外，(j)（`parallel_windows` CLI 未填）、(m)（bypass 需受管 repo）、(o)（owner 身分未接，簽註列一律 `author_unverified`）也無 CLI 來源，只在測試組裝輸入直接填；後續子任務接上來源後應改回真資料。
3. 字母重疊：§7.2 (p) 含於 (o)、(s) 的四種 witness 也必然觸發 (d)；F-RPT6 對這兩類以兩字母並列判定「恰含」。
4. (s) 依規格原文另含 `OpsReceiptMismatch`（任務只列三種）；目前報表 witness 不產生此項（WP6-19）。
5. 實際 CLI 下 Open item 的 `regression_found` 恆為 None，故 (a) 必伴隨 (g)；F-RPT6 的 (a) 案在測試中隔離。
6. 定稿鎖全數通過時目前回「尚未實作」（退出 2），待 WP6-15 寫出目錄。
7. REFUSED 文字經 `CliError::Rejected(&'static str)` 印在 stderr；因 cli.rs 不在可改範圍，以一次性 `String::leak` 帶動態 blocker 行。
8. `--finalize` 忽略 `--price-table`、固定讀 `<out>/price-table.json`（沿用參數說明）；價格表不符時以空表組裝，有 job 時會同時出 (f)。
9. `--finalize` 的簽註仍取 `--signoffs`，規格未定是否改讀 `<out>/signoffs.json`。
10. (u) 依 `report.control`；CLI 目前未接 `--control-group`，真實執行下 (u) 要等該子任務接上才會出現；原始檔目錄定為 `<out>/control-group/raw`。
11. commit 主旨依系統限制不含模型識別字（同 r19 慣例）。

## 未完成項目

- (q)(t)：WP6-21。寫出 evidence 目錄、manifest：WP6-15。(c) 真 ops 匯入：WP6-19（屆時改回真匯入並移除 F-RPT6 的直接填欄）。
