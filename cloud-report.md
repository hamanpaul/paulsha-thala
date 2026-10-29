# m5-report-benchmark r19 雲端報告（WP6-13：簽註載入與 signoff_gaps，F-RPT13）

- 起點 HEAD：`6126f22feba849b6d5705fd43a0d10e2e097a5f2`（與指定值相符）
- wt 分支新 commit：`5e08a7de04bdd00f9ef50c7581401440a34e4ded`（已推 `wt/m5-core/m5-report-benchmark`，單一 commit）
- commit 標題寫成「feat(m5-report-benchmark): 雲端 session 產出 r19」：雲端平台規則禁止把模型識別字寫進 commit 訊息，所以省略了指定字串中的 `claude-opus-5-5`；兩行 trailer（Co-Authored-By、Claude-Cloud）照原樣保留。

## 做了什麼

改動只有三個檔：

1. `crates/thala-daemon/src/cli_m5/report/signoffs.rs`（新檔）
   - `load_signoffs`：讀 `OwnerSignoffRecord` 陣列（serde、`deny_unknown_fields`）；拒絕 symlink 與非一般檔、重複的 `signoff_id`、不是真實日期的 `signed_date`（必須 YYYY-MM-DD，含閏年；`+026-…` 這類寫法也拒）。拒絕時回 `REFUSED：簽註檔無法讀取或格式不符`，而且在 follow-up 讀回請求寫入之前就拒。
   - 需要簽註的對象（只看 active 凍結）：
     - lane 開啟：ref＝lane_id，比對 CLI 帶入的 id
     - issue skip：ref＝`<repo>#<issue>`，比對 CLI 帶入的 id
     - Withdrawn item：ref＝item 鍵
     - manual 暫停：ref＝span_id，比對 resume 的 `--signoff`
     - 人工不計入分類：ref＝op_id，比對分類時的 `--signoff`
     - witness 沖銷：ref＝intervention id，比對沖銷時的簽註
     - 憑證範圍：ref＝`vertex`（m5-owner-34：copilot 不驗範圍）
     - 分支保護：ref＝凍結的 trial_branch
     - 路由豁免：ref＝`copilot`，只在 route_version=NoCopilot 時要求
   - 對應規則：CLI 已帶 `signoff_id` 的，只驗該 id 存在且 subject 相符，不退回用 subject_ref 對應（引用了不存在或主題不符的簽註就是缺口）；沒帶 id 的，用 subject＋subject_ref 對應。缺口字串為 `<subject>:<ref>`，subject 與 serde 的 snake_case 拼法相同，連同 `author_unverified:<id>` 一起依字典序寫入 `signoff_gaps`。
   - commit 作者驗證（`verify_authors`／pub `author_gaps`）：
     - 只認「HEAD 版本仍有、且由 owner 作者的非 merge commit 相對其父 commit 新增的完全相同列」。
     - git 走 `thala_git::GitCli`（隔離設定），另加 `--no-replace-objects`、`--literal-pathspecs`；作者取 `%ae`，不套 mailmap。
     - 身分清單是 None 或空時，每列都是 `author_unverified`，但仍可用於主題對應（fail-closed，因為缺口非空就會擋定稿）。
     - 已設定身分時，非 owner 加入、被非 owner 改寫或未 commit 的列，不得用於對應。
     - 身分值不寫進報表。
   - pub `withdrawal_blocker`：產生 §7.2 (p) `(p) withdrawn_without_signoff=<item>`，留給 WP6-14 的定稿流程與 domain `finalize_blockers` 的 (o) 並列。
   - `pending_batch_line`／`text_line`：--cohort 的 blockers 多一列 `pending_batch：signoff_gaps N 筆待下一批 owner 簽核（--cohort 不阻擋，--finalize 依 (o) 阻擋）`；文字報表多一列 `signoff_gaps（pending_batch）：…`。
2. `crates/thala-daemon/src/cli_m5/report.rs`：加 `pub mod signoffs;`。`run` 在快照交易外先載入簽註並做作者驗證，身分來源傳 None（見 spec_gaps 1），交易內呼叫 `signoffs::populate`，再把 pending_batch 列接進 blockers；`format_text` 加缺口列。
3. `crates/thala-daemon/tests/m5_report.rs`：在檔尾加 `signoff_fixture_tests` 模組。

## TDD 紅燈紀錄

先用空殼模組讓測試能編譯，三個 fixture 都是紅的：

- `m5_rpt13_…`：在 `signoff_gaps` 不含 `withdrawal:owner/repo#12` 那行失敗。
- `…pending_batch…`：斷言失敗，`left: []`，right 是 15 筆預期缺口。
- `…non_owner…`：斷言失敗，`left: []`，`right: ["author_unverified:so-2"]`。

實作後全部轉綠。

## Fixture（tests/m5_report.rs）

- `m5_rpt13_withdrawn_without_signoff_blocks_finalize_and_fails_x7`
  - 用 `cancel_claim` 造出 Withdrawn。
  - 沒有 Withdrawal 簽註時：gaps 含 `withdrawal:owner/repo#12`；domain `finalize_blockers` 有 (o)；`withdrawal_blocker` 有 (p)；`finalizable` 為 false。
  - 補簽後：withdrawal 缺口消失，gaps 只剩 `author_unverified:*`（身分來源未接上，fail-closed）；(p) 為 None；`x7_summary` 的 completion＝Worse（反例：放行，或把撤回當成功）。
- `m5_report_signoff_gaps_pending_batch_do_not_block_cohort`
  - 涵蓋：lane（CLI id 正確，以及 id 存在但主題不符）、兩個 skip（一個簽、一個缺）、三種 manual 暫停（缺簽、批次以 ref 補簽、resume 帶了不存在的 id 而另有 ref 相符的列——仍判缺口，不退回 ref 對應）、自動暫停（不需簽註）、人工不計入分類（id 主題不符）、witness 沖銷（有簽）、NoCopilot 路由豁免、分支保護缺簽。
  - 結果：`--cohort` 退出 0；缺口精確等於預期並依字典序；blockers 有 pending_batch；文字報表含 pending_batch；未帶簽註檔時所有對象都是缺口。
- `m5_report_signoff_by_non_owner_commit_is_gap`（tempdir git repo，注入身分）
  - 身分 A＝owner、列由身分 B commit → `author_unverified:so-2`。
  - None 或空清單 → 每列都是缺口。
  - B 改寫 A 的列 → 缺口。
  - A 用自己的 commit 改回 → 驗證通過。
  - 工作區未 commit 的列 → 缺口。
  - 不在 git 裡的檔 → 缺口。
  - 缺口字串不含任何身分值。
- 單元測試（signoffs.rs）：`m5_report_signoff_gaps_cited_id_never_falls_back_to_subject_ref`、`m5_report_signoffs_reject_duplicate_id_bad_date_unknown_field_and_symlink`。

## 驗收命令結果

以非 root 使用者 builder 跑 cargo（toolchain 唯讀共用，`CARGO_HOME=/tmp/builder-cargo`）。

| 命令 | 結果 |
|---|---|
| `cargo fmt --all -- --check` | 通過 |
| `cargo clippy --all-targets -- -D warnings` | 通過 |
| `cargo clippy --workspace --all-targets -- -D warnings`（gates） | 通過（同上） |
| `cargo clippy -q -p thala-daemon --features test-support --all-targets -- -D warnings` | 通過 |
| `cargo clippy -q --workspace --all-targets --features thala-daemon/test-support -- -D warnings` | 通過 |
| `cargo clippy -p thala-daemon --features test-support --all-targets --target x86_64-pc-windows-gnu -- -D warnings` | 通過（已裝 gcc-mingw-w64-x86-64） |
| `cargo clippy -p thala-daemon --target x86_64-pc-windows-gnu --all-targets -- -D warnings` | 通過 |
| `cargo check --target x86_64-pc-windows-gnu`、`cargo check --workspace --all-targets --target x86_64-pc-windows-gnu` | 通過 |
| `scripts/gates.sh . domain-deps` | 通過 |
| `cargo test -p thala-daemon m5_rpt13` | 通過（該 filter 在所有 target 共 91 組結果為 ok，0 FAILED） |
| `cargo test -p thala-daemon --test m5_report` | 37 passed |
| `cargo test -p thala-daemon --test m5_ops_hook_scripts`（另一個會呼叫 `thala report` 的 target） | 22 passed |
| `cargo test -p thala-domain --test naming_lint` | 20 passed |
| `cargo test -p thala-daemon --lib` | 557 passed，1 failed，1 ignored；唯一的失敗是環境因素，見下 |

環境因素（已逐一判定，與本項無關）：

- `skills::periodic_scan_tests::s9_6_sync_skills_keeps_nested_symlink_boundary_and_invalid_entries`：stdout 為 `scripts/container/thala-ctl.d/sync-skills.sh: line 43: rsync: command not found`。雲端容器沒有 rsync；本項沒有改 skills.rs 或 sync-skills.sh；rsync 也不在授權的 apt 安裝範圍內，所以沒有安裝。

依 4b 沒有跑：`cargo test --workspace` 整包、`cargo test -p thala-daemon --features test-support --no-fail-fast`、release.rs 等慢測試，以及 preflight-ci。這些由編排者在本機用非 root 重跑。

## spec_gaps

1. **owner 身分來源未接線**（缺口 8）：編排者已授權 DaemonConfig additive `owner_git_identities`，但本子任務限改三個檔；`config.rs` 屬 §13.5 第 14 列（WP8～WP14），而且全 workspace 約有 20 處 DaemonConfig struct literal 需要補欄位，所以本輪沒有加這個欄位。
   - `run` 目前傳 None，每列都是 `author_unverified`，效果等同裁決中的「空清單」。
   - 欄位加入後，只要把 `report.rs` 呼叫 `verify_authors` 的 None 換成 `Some(&config.owner_git_identities)`。
2. **CLI 引用 id 不驗 subject_ref**：依任務指示，CLI 已帶 `signoff_id` 的只驗「存在＋主題」。但 §5.10 第 2 點寫的是「存在、subject、subject_ref 皆相符」。兩者牴觸的原因：lane_id 在 lane 開啟時才配置（`lane-<seq>`），T1 前批次簽核的 lane 無法預先寫出 lane_id。請裁決後回寫規格。
3. **subject_ref 格式規格未定**：本輪採用以下格式，請確認後回寫 §5.10：
   - lane：lane_id
   - issue skip、Withdrawal：`<repo>#<issue>`
   - manual 暫停：span_id
   - 人工不計入分類：op_id（缺 op_id 時用 intervention id）
   - witness 沖銷：intervention id
   - 憑證範圍：`vertex`
   - 分支保護：凍結的 trial_branch
   - 路由豁免：`copilot`
4. **`load_suspension_spans` 不回傳 `signoff`**：報表在同一唯讀交易用 `SELECT signoff FROM suspension_spans WHERE span_id=?` 補讀（cli_m5 已有唯讀 SQL 前例）。建議 WP3 讓 store API 回傳該欄。
5. **`pending_batch` 的呈現沒有專屬欄位**（`CohortReportView` 已凍結）：放在 --cohort 的 `blockers` 一列與文字報表一列；(o) 只由 domain `finalize_blockers` 產生，(p) 由 `withdrawal_blocker` 產生，留給 WP6-14 接上定稿。
6. **模組可見性**：任務寫 `mod signoffs;`，但 non-owner fixture 必須在 tests/m5_report.rs 注入身分，因此比照 `pub mod x7` 改為 `pub mod signoffs`。只公開兩個函式（`author_gaps`、`withdrawal_blocker`），沒有新增 pub 型別。
7. **作者比對本身不防偽**：git author email 可由提交者自填，§5.10 選擇以 commit 作者為準（不驗簽章）；另外作者 email 採精確字串比對（不分大小寫的比對未實作）。
8. 日期驗證與 `inputs.rs` 的 `valid_effective_date` 重複：該函式是 inputs.rs 的私有函式，本輪限改三個檔，所以沒有抽成共用函式。

## 未完成項目

- 沒有寫入 signoffs.json，也沒有代簽（依任務「不做」）。
- --finalize 的定稿執行（含把 (p) 接進 blockers）歸 WP6-14。
- DaemonConfig 身分欄位的接線見 spec_gaps 1。
