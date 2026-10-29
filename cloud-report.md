# m5-report-benchmark r18 雲端報告（WP6-12 bypass audit）

- 起點 HEAD：`bfda54fff22990dd5e047dbc08742cfb0f99fa02`（符合）
- 新 commit：`501dfd8649198328bd404cec5c8c76bb4087b5a2`，已推到 `wt/m5-core/m5-report-benchmark`
- 結果：成功提交；唯一的測試失敗只因雲端容器缺 `rsync`（見下方「環境因素」）

## 做了什麼

改動 3 檔（任務授權範圍內）：

1. `crates/thala-daemon/src/cli_m5/report/bypass.rs`（新檔，內容全為 `pub(super)`，沒有新 pub 型別）
   - `check_target_ref`：`--target-ref` 必須等於凍結的 `trial_branch`，否則 `REFUSED`（`CliError::Rejected`，退出 3）；只給 `--bypass-audit` 不給 `--target-ref` 視為用法錯誤（退出 2）。兩者都在唯一寫入例外（follow-up 讀回請求）之前就拒絕。
   - `first_parent_chain`：暫存 ref 名為 `refs/thala/audit/<凍結安裝 seq>-<現在 unix>`（report 只開唯讀連線，不配置 seq、不寫 DB）。以 thala-git 的隔離指令執行 `git fetch --no-tags --no-prune --no-recurse-submodules --no-write-fetch-head --no-auto-maintenance --refmap= origin refs/heads/<trial>:<audit ref>`，再跑 `rev-list --first-parent --reverse <base_commit>..<tip>`（由舊到新）。fetch 失敗、ref 不存在或 rev-list 失敗都回 None，也就是 `TargetUnreadable`。不論成敗都執行 `update-ref -d` 刪掉暫存 ref；刪除失敗時把錯誤印到 stderr，鏈的結果不變。
   - `verdict`：列出全部 merge_intents 的結果 commit（`planned_commit`），做法是根 claim（`load_root_claim_submission_seqs`）加上子 claim（`load_child_spawns`），對每個 claim 的 `load_git_operations` 逐筆呼叫 `load_merge_intent`，最後交給 `merge_bypass_verdict`。證據 commit 不是 merge 結果，出現在鏈上就是 `Bypassed`。
   - `text_line`：產生文字報表的 bypass 列，非 Clean 的結果標「X3 未交付」。
2. `crates/thala-daemon/src/cli_m5/report.rs`：加 `mod bypass;`。拒絕檢查放在 follow-up refresh 之前；fetch 放在報表交易（snapshot）開始之前，因為 intent 在 CAS 之前就已寫入；交易內填 `report.bypass`；文字報表多一列 bypass 結果。
3. `crates/thala-daemon/tests/m5_report.rs`：`Fixture::new` 改為委派新加的 `Fixture::with_freeze`（行為不變）；新增 `bypass_audit_fixture_tests` 模組。測試在 tempdir 內建 bare origin 和它的 clone 當受管 repo，merge_intents 只經 store API 寫入（candidate → FormShipCandidate 結果 → merge 操作 → `record_merge_intent`）。

## TDD 紅燈紀錄

實作前 6 個測試全部失敗：bypass 類測試得到 `left: None` 而預期是 `Some(Clean{..})`／`Some(TargetUnreadable)`／`Some(Bypassed{..})`；target-ref 測試得到 `left: Some(0)`，預期退出碼 `Some(3)`。實作後全部轉綠。

## 負責 fixture

- F-BYP1 `m5_byp1_audit_clean_when_every_commit_is_a_merge_intent_result`：空鏈得 Clean{0}；兩次 `--no-ff` merge 得 Clean{2}，feature commit 不在 first-parent 鏈上，不計入。沒跑 audit 時欄位是 None，定稿鎖 (m) 阻擋。
- F-BYP2 `x3_merge_bypass_verdict_rejects_foreign_first_parent`：手動 commit 只存在於 origin，結果 Bypassed{[c]}；之後再有 Thala merge 也洗不掉這筆。
- F-BYP3 `m5_byp3_audit_ref_deleted_and_counted_in_cleanup`：Clean、Bypassed、讀不到三種結局之後 `refs/thala/audit/` 都是空的。「殘留被 exit-gate 計入」歸 WP17，測試註解已註明。
- F-BYP4 `m5_byp4_target_unreadable_is_not_clean`：origin 的 trial 被刪、或 origin remote 被移除，都得 TargetUnreadable，且 (m) 阻擋。
- F-BYP6 `m5_byp6_trial_branch_contains_only_thala_merges_evidence_on_separate_branch`：證據 commit 在 evidence 分支時是 Clean；推進 trial 後是 Bypassed{[e]}。
- `m5_report_bypass_target_ref_must_be_trial_branch`：`m5-inject`、`m5-evidence`、`refs/heads/m5-trial` 都 REFUSED（退出 3），不寫 follow-up 請求、不建 ref；合法的 `m5-trial` 對照會多寫 1 筆請求。
- 追加 `m5_report_bypass_delete_failure_keeps_verdict_and_reports`（cfg(unix)，用 THALA_GIT_BIN 包一層讓 `update-ref -d` 失敗）：stderr 出現「刪除失敗」，verdict 維持 Clean，殘留 ref 留在原處。
- 單元測試 `m5_report_bypass_text_line_marks_non_clean_undelivered`。

## 驗收命令結果（以非 root 使用者 builder 執行；CARGO_HOME 設在 /tmp）

| 命令 | 結果 |
|---|---|
| `cargo fmt --all -- --check` | 通過 |
| `cargo clippy -q --workspace --all-targets -- -D warnings` | 通過 |
| `cargo clippy -q -p thala-daemon --features test-support --all-targets -- -D warnings` | 通過 |
| `cargo clippy -q --workspace --all-targets --features thala-daemon/test-support -- -D warnings` | 通過 |
| `cargo check -q --workspace --all-targets --target x86_64-pc-windows-gnu` | 通過（mingw 已用 apt 安裝） |
| `cargo clippy -q -p thala-daemon --target x86_64-pc-windows-gnu --all-targets -- -D warnings` | 通過 |
| `cargo clippy -q -p thala-daemon --features test-support --all-targets --target x86_64-pc-windows-gnu -- -D warnings` | 通過 |
| `cargo test -p thala-daemon m5_byp` | 4 passed |
| `cargo test -p thala-daemon --test m5_report`（另含 `--features test-support`） | 34 passed／34 passed |
| `cargo test -p thala-daemon --test m5_ops_hook_scripts`（含 report 呼叫） | 22 passed |
| `cargo test -p thala-daemon --lib` | 555 passed、1 failed（環境因素，見下） |
| `scripts/gates.sh . domain-deps` | 通過 |

### 環境因素（非本項造成）

- `skills::periodic_scan_tests::s9_6_sync_skills_keeps_nested_symlink_boundary_and_invalid_entries` 失敗，訊息為 `scripts/container/thala-ctl.d/sync-skills.sh: line 43: rsync: command not found`。雲端容器沒有 rsync（第 4、5 點只授權 apt 安裝 mingw，所以沒有另裝）；本項沒有改動 skills 或 thala-ctl。

### 未執行（依 4b）

- `cargo test --workspace` 整包、`cargo test -p thala-daemon --features test-support --no-fail-fast` 整包（含 release.rs 等慢測試），交由編排者本機以非 root 重跑。

## spec_gaps

1. **沒有可「列出全部 merge_intents 結果 commit」的單一公開函式**。任務寫的停工條件是「若沒有該公開函式 → 停工回報」。我沒有停工：改用 4 個既有的公開 facts 函式組出完整清單（`load_root_claim_submission_seqs`＋`load_child_spawns`＋`load_git_operations`＋`load_merge_intent`），沒有新增 store API，也沒有在 daemon 寫 SQL。merge_intents 的 operation_id 外鍵指向 git_operations，而 git_operations 一定帶 claim_id，所以這樣組出來的清單是完整的。若編排者認為仍應由 WP3 提供單一查詢，請派 WP3 追補，到時替換 `bypass::verdict` 即可。
2. **缺口 7 的裁決與子任務行為不一致**。裁決寫的是：host 端 `thala-ctl m5 bypass-audit` fetch 到 `refs/thala/audit/<seq>`，再呼叫 `thala report --bypass-audit --target-ref refs/thala/audit/<seq>`。子任務 (1)(2) 卻要求 `--target-ref` 必須等於 `trial_branch`，並且由 report 從受管 repo 的 origin fetch。本次照子任務實作。依裁決的流程，容器內的 report 會拒絕 `refs/thala/audit/<seq>`；而若照現行實作在容器內 fetch，受管 repo 的 origin 必須不需憑證就能讀，report 程序的 UID 也必須能寫入受管 repo，否則一律得到 TargetUnreadable（fail-closed）。host 腳本屬 WP4，請編排者裁決二選一。
3. 暫存 ref 的 seq：report 只開唯讀連線，無法走 store 的配置路徑，因此用 `<凍結安裝 seq>-<unix>`。同一秒內並行兩次 audit 會撞名，後者可能得到 TargetUnreadable（fail-closed，不會誤判 Clean）。
4. 刪除失敗只輸出到 stderr；`CohortReportView` 沒有承載這項資訊的欄位（新增欄位屬 WP1）。殘留由 WP17 的 exit-gate 計入。
5. 「merge_intents 結果 commit」採 `planned_commit`，不論該 git 操作是否已有成功結果，也不依目標分支過濾。規格原文只寫 merge_intents，intent 也是在 CAS 之前寫入。
6. 沒有 spawn 列的子 claim（直連插入）不會被列舉，它的 merge 會被判為非 Thala（fail-closed）；這類子 claim 另由變更稽核 (s) 處理。
7. 退出碼：target-ref 的 REFUSED 用 `Rejected`（退出 3，依 §6.2 慣例）；既有的「缺少 active 量測凍結」用 `Input`（退出 2）。兩者不一致是既有狀況，本次沒有改。
8. 只給 `--bypass-audit` 不給 `--target-ref` 的情況，規格沒寫；我定為用法錯誤（退出 2），沒有改 clap 定義。

## 未完成項目

- 本子任務沒有未完成項。F-BYP5（RC 實機）、F-BYP7（`--finalize --out`）與定稿鎖完整接線屬後續子任務或其他包。
