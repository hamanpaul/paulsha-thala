# m5-report-benchmark r21 雲端報告（WP6-15）

- 起點：`825ac1dd7f0fb4a43526f5ceff064e069a55a7cd`（核對相符）
- 結果：已提交並推送 `wt/m5-core/m5-report-benchmark`，新 commit `bda66f185369fc5f7086c8304a8c35f53aa42745`（只有這一個）

## 做了什麼

只改三個檔：

- `crates/thala-daemon/src/cli_m5/report/output.rs`（新檔）
  - `write_evidence(out, report, checks, report_md)`：在定稿鎖全數通過後呼叫。
    - 產生 `report.json`：`serde_json` pretty，欄位序依型別宣告，結尾換行。
    - 產生 `report.md`：暫用 `format_text` 的純文字摘要，WP6-16 會替換。
    - 產生 `follow-up-issues.json`：每列含 intervention、issue、verdict、check_id、created_unix、author_login、state、markers、body_digest，不含 title／body。所用讀回跟 `follow_up_issue_verdict` 同一筆（最近一筆有 HTTP 回應者），依 intervention 排序。
    - 產生 `manifest.json`：out 目錄下所有一般檔的相對路徑（以 `/` 分隔）→ sha256。遞迴走訪、不跟 symlink、排除頂層 manifest 自身，依路徑排序。
    - 寫法是同目錄暫存檔＋rename。
    - `follow-up-issues.json` 已存在 → Refused（定稿後不重判）。
    - 讀不到檔或檔名非 UTF-8 → Refused（fail-closed）。
  - `secret_scan`：以下列代號回報命中，比對不分大小寫：
    - R01 `sk-ant-`
    - R02 `sk-proj-`
    - R03 `sk-` 後接 ≥16 個 `[a-z0-9_-]`
    - R04 獨立字詞 bearer
    - R05 `ghp_`
    - R06 `github_pat_`
    - R07 `-----BEGIN`
    - R08 個人家目錄的絕對路徑（POSIX 的 home／Users，以及 Windows 磁碟的 Users，含 JSON 的 `\\`）；樣式字串以拼接產生。
  - 掃描範圍：要寫出的四個檔，加上主 agent 放入的全部既有檔。任一命中就一個檔都不寫，拒絕訊息只列檔名與代號；檔名本身命中時連檔名也不印。
- `crates/thala-daemon/src/cli_m5/report.rs`
  - 新增 `pub mod output;`。
  - 在報表唯讀快照交易內讀取 `follow_up_issue_checks`，只在 `--finalize` 時讀。
  - 原本回 NOT_IMPLEMENTED 的地方改為寫出 evidence；拒絕時經 `finalize::refused` 結束，退出碼 3。
- `crates/thala-daemon/tests/m5_report.rs`
  - F-RPT7 `m5_rpt7_output_dir_manifest_digests_match`
  - F-SEC1 `m5_sec1_no_credential_material_in_reports_logs_fixtures`
  - F-INT15 `m5_int15_follow_up_issue_tamper_cases`：補上後半段。

TDD 紀錄：

- 先以 stub 跑出紅燈：
  - F-RPT7、F-INT15 失敗在 `unwrap` 的 `Err(["尚未實作"])`。
  - F-SEC1 失敗在 R01 的 `left: [] right: ["R01"]`。
- 實作後轉綠。
- 變異測試：
  - 拿掉「不覆蓋」守衛 → F-RPT7、F-INT15 紅。
  - 不掃既有檔 → F-SEC1 紅。

## 驗收命令（以非 root 使用者 builder 執行）

| 命令 | 結果 |
|---|---|
| `cargo fmt --all -- --check` | 通過 |
| `cargo clippy -q --workspace --all-targets -- -D warnings` | 通過 |
| `cargo clippy -q -p thala-daemon --features test-support --all-targets -- -D warnings` | 通過 |
| `cargo clippy -q --workspace --all-targets --features thala-daemon/test-support -- -D warnings` | 通過 |
| `cargo check --workspace --all-targets --target x86_64-pc-windows-gnu` | 通過（已裝 mingw） |
| `cargo clippy -p thala-daemon --features test-support --all-targets --target x86_64-pc-windows-gnu -- -D warnings` | 通過 |
| `cargo clippy -p thala-daemon --target x86_64-pc-windows-gnu --all-targets -- -D warnings` | 通過 |
| `cargo test -p thala-daemon --test m5_report`（含 m5_rpt7、m5_sec1、m5_int15） | 42 passed |
| `cargo test -p thala-daemon --lib` | 557 passed、1 failed，失敗屬環境因素，見下 |
| `scripts/gates.sh . domain-deps` | ALL_GATES_OK |
| `cargo test -p thala-domain --test naming_lint` | 20 passed |

`--lib` 的環境因素：

- 以 builder 的預設群組跑時，`layout::tests` 有 8 個失敗。原因是它們要求 gid 0（`expected <uid>:0`），而且 chown 不被允許。改以 `runuser -g root` 讓主要群組為 0 後，14 個 layout 測試全過。
- 剩下的 `skills::periodic_scan_tests::s9_6_sync_skills_keeps_nested_symlink_boundary_and_invalid_entries` 失敗是因為容器沒有 `rsync`（`rsync: command not found`），跟本項無關。

未跑（依第 4b 點）：

- `cargo test --workspace`
- `cargo test -p thala-daemon --features test-support --no-fail-fast`
- 其餘 thala-daemon test target

## spec_gaps

1. **output 模組的可見性**：任務寫「加 `mod output;`」，實作改為 `pub mod output;`，並把 `write_evidence` 與 `secret_scan` 設成 `pub fn`。原因是 CLI 的定稿鎖目前一定擋下：(c)(j)(m)(o) 還沒有 CLI 來源，(q)(t) 待 WP6-21 補判。整合測試因此只能直接呼叫寫出函式，做法比照 WP6-14 的 `pub mod finalize`。沒有新增 pub 型別，輔助結構都是私有。
2. **R03 沒有左側字詞邊界**：這沿用 wp14c 的語意。主 agent 放入的檔若含 `disk-`、`task-` 開頭、後接 ≥16 字元的識別字（例如 `disk-guard-…`），會被誤判並拒絕定稿（fail-closed）。是否加左邊界請編排者裁決。
3. **R08 的範圍是本項自定**：「個人絕對路徑樣式」的精確範圍（home／Users 家目錄根與 Windows 的 Users 目錄、要求絕對路徑起點）沒有規格原文，是本項自行定的。
4. **CLI 層的「已存在」拒絕沒有直接測到**：「再次 --finalize 回 Refused」目前在 CLI 層是由 (i) 等定稿鎖先擋下。「follow-up-issues.json 已存在」這條拒絕由 `write_evidence` 測試直接驗證；要等定稿鎖能在 CLI 全數通過後，才能補端到端驗證。
5. **report.md 暫用純文字**：目前沿用 `format_text` 的純文字輸出，WP6-16 會替換成正式渲染。

## 未完成

無（本子任務範圍內）。
