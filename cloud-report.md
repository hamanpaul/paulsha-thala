# m5-report-benchmark r22 雲端報告（WP6-16 report.md 人話渲染與位元確定性）

- 起點 HEAD：`bda66f185369fc5f7086c8304a8c35f53aa42745`（相符）
- 提交：`40ee5a039c119261b6bb687a09bc24269f9e0af9`，已推回 `wt/m5-core/m5-report-benchmark`（單一 commit、無 force push）
- 執行身分：非 root 使用者 `builder`（`CARGO_HOME=/tmp/builder-cargo`）；mingw（`gcc-mingw-w64-x86-64`）已安裝，Windows gate 有實跑

## 做了什麼

只動任務列出的 3 檔：

1. `crates/thala-daemon/src/cli_m5/report/render.rs`（新檔）：`render_markdown(&CohortReportView, &X7SummaryView, &MeasurementFreezeRecord, &[String])`。章節固定順序：凍結與 build 分組 → work item 明細表（每列一個 item：outcome、首張 claim outcome、重開、raw／adjusted wall、計入介入、首審、審查輪數、重工、回歸、成本）＋claim 與介入明細（種類、occurred_unix、op_id）→ 每指標平均與最差一筆（`mean_milli` 轉 3 位小數、`worst_decile` 第一個值並標出該 item；n=0 寫「無資料」）＋四維品質（依 `model_evidence` builder 彙總）→ X7 四面方向、成本比值（上限 1.500×、是否達 M6 <1.000×）、judgment 成本只報不判 → break-glass／follow-up／未歸屬 → 不計入的 op → 簽註缺口（pending_batch 待批次簽核）→ X3（直接救援＋ops 稽核、bypass、#1302＋restart）→ 附錄（blockers、witness、沖銷紀錄、lane、issue 事件、量測附帶）。不輸出 p90 與 median；不含目前時間、主機名、路徑；清單沿用報表已排序的順序。
2. `crates/thala-daemon/src/cli_m5/report.rs`：加 `mod render;`；`--format text` 與定稿的 `report.md` 都走 `render_markdown`；刪除舊 `format_text`／`format_statistic`；X7 以 `x7::x7_summary(&report.items, &[], …)` 產生（`--control-group` 尚未接入、`report.control` 為空 → 零配對、「實作完成、缺實證」）。JSON 與 `StatSummaryView` 不動（仍含 p90 欄）。
3. `crates/thala-daemon/tests/m5_report.rs`：
   - F-RPT3 `x2_report_is_byte_deterministic`：兩個 tempdir DB 以不同插入順序寫入等價資料（claim 含同 item 兩張根 claim 反序提交、lane 成員反序、結案反序；介入、lane、follow-up、check 列與不同 claim 的結案交錯），各跑 `--format json` 與 text → 兩兩位元一致、同 DB 重跑一致、text 不含 tempdir 路徑。
   - `m5_report_markdown_has_no_p90_and_lists_each_item`：6 個 item → 明細 6 列（依 key 排序）、介入「n=6，平均 0.333，最差 2（owner/repo#14）」、四個指標都有平均與最差、全文不含 p90／P90／median／中位數；JSON 仍保留 p90 欄。

## TDD 紀錄

- 實作前：`m5_report_markdown_has_no_p90_and_lists_each_item` 紅（明細列 left 0 ≠ right 6）；`x2_report_is_byte_deterministic` 在舊 text 格式下已綠（JSON 與逐列 JSON 文字本來就確定）。
- 反例驗證：暫時讓渲染帶入 `std::process::id()` → F-RPT3 紅（「text：不同插入順序的輸出不一致」），已還原。
- 實作後：兩者皆綠；既有 text 斷言（「平均 2.000，最差 2」、「無資料」、pending、readiness FAIL、已沖銷、restart 丟 job／未交付、pending_batch）全部維持。

## 驗收命令結果

| 命令 | 結果 |
|---|---|
| `cargo fmt --check` | rc=0 |
| `cargo clippy --all-targets -- -D warnings` | rc=0 |
| `cargo clippy -q -p thala-daemon --features test-support --all-targets -- -D warnings` | rc=0 |
| `cargo clippy -q --workspace --all-targets --features thala-daemon/test-support -- -D warnings` | rc=0 |
| `cargo clippy -p thala-daemon --features test-support --all-targets --target x86_64-pc-windows-gnu -- -D warnings` | rc=0 |
| `cargo check --workspace --target x86_64-pc-windows-gnu` | rc=0 |
| `scripts/gates.sh . fmt`／`clippy`／`windows`（含 windows-clippy）／`domain-deps` | 全部 rc=0 |
| `cargo test -p thala-daemon x2_report_is_byte_deterministic` | 1 passed |
| `cargo test -p thala-daemon --test m5_report` | 44 passed, 0 failed |
| `cargo test -p thala-daemon --lib` | 557 passed, 1 failed（環境，見下） |
| `cargo test -p thala-domain --test naming_lint` | 20 passed |

環境因素失敗（不改測試或產品碼）：`skills::periodic_scan_tests::s9_6_sync_skills_keeps_nested_symlink_boundary_and_invalid_entries` — `sync-skills.sh: line 43: rsync: command not found`；雲端映像沒有 rsync，依規定網路只用於 cargo 與 mingw，未另裝。與本項（report 渲染）無關。

未執行（依 4b 由編排者本機完整重跑）：`cargo test --workspace`、`cargo test -p thala-daemon --features test-support --no-fail-fast`、`scripts/gates.sh . test`／`all`、preflight-ci。

## spec_gaps

1. 明細表的「四維品質分項」：`CohortItemView` 沒有逐 item 的 reviewer 四維分數（Correctness、Maintainability、ScopeDiscipline、TestChangeQuality），只有 `first_review_pass`、`review_rounds`、`rework_attempts`、`regression_found`。report.md 每列只能列這四項，四維只能依 `model_evidence` 的 builder 平均列出（目前 `model_evidence` 未接入，顯示「無資料」）。逐 item 四維與每維「最差一筆」需要 WP1 加 additive 欄位，或另外裁決。
2. 渲染簽章：任務寫 `render_markdown(&CohortReportView, &X7Summary)`。實際型別是 `X7SummaryView`；另外加了 `&MeasurementFreezeRecord`（readiness 門檻、X7 配對門檻、成本上限）與已沖銷區文字列（不在 CohortReportView 內，既有 text 測試需要），用來保留舊 text 的內容。函式是 `pub(super)`，沒有新增 pub 型別。
3. X7 零配對時，`x7_summary` 把成本方向回成 `Worse`（`control_total == 0`），report.md 照列「成本：較差」，同時寫「成本面不可判」。這是 x7 模組既有行為，本項不改；要不要在缺實證時改成持平或不可判，留給接入 `--control-group` 的子任務或編排者。
4. F-RPT3 的「不同插入順序」：介入、lane、issue 事件、follow-up、check 的 id／seq 由全域 seq 產生，seq 本身是報表內容，所以這些列在兩庫一定落在相同 seq。測試改變的是不帶 seq 的列（claim、claim_clock、claim_lanes、結案對象）的順序，以及帶 seq 列與哪一張 claim 結案交錯；兩庫帶 seq 列「彼此之間」的順序沒辦法改而仍保持等價。

## 未完成項目

無（本子任務範圍內）。`--control-group` 接入 X7、`model_evidence` 填值由後續子任務處理。
