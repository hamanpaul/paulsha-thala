# m5-report-benchmark r23 雲端報告（WP6-17 附錄量測，F-RPT10）

- 起點 HEAD：`40ee5a039c119261b6bb687a09bc24269f9e0af9`（核對相符）
- wt 分支新 commit：`765784ae55eb44709dab007722f6964202cc79e5`（已推 `wt/m5-core/m5-report-benchmark`）

## 做了什麼（3 檔，皆在任務清單內）

- `crates/thala-daemon/src/cli_m5/report/appendix.rs`（新檔，型別全為 `pub(super)`／私有）：
  - provider 限流：`load_provider_throttle_events`，只取凍結安裝（`installed_unix`）之後；每 provider（含 github）列次數、`retry_after` 累計、未附 `retry_after` 次數；合計寫入 `report.throttle_events`。
  - 暫停：`load_suspension_spans(凍結)`；進行中時段算到報表時刻；依原因分列；合計寫入 `report.suspended_secs_total`。
  - 錯誤換訂閱：cohort claim（含子 claim）全部 attempt 的 `load_job_selection_trace`，計 `SkipToNext`／`TemporarilyUnavailable` 的 skip（waiting、doctor 不可用不計）。
  - 憑證失效：`load_credential_grants` 中 `refreshed_in_attempt=true`（doctor `CredentialRefreshedInAttempt` 的持久來源）＋`load_job_results` 中 `Failed(Auth)`（登入失效）。
  - load：`--finalize` 讀 `<out>/watch.jsonl` 每列頂層 `loadavg` 原值逐筆列出；`--cohort` 寫無資料。
  - 任一來源讀不到 → 該列寫「無資料」，不當 0。
- `report.rs`：加 `mod appendix;`，在快照交易內呼叫 `appendix::populate`，文字輸出（`--format text` 與定稿 `report.md`）在 render 輸出後接「量測附帶明細」小節。JSON 欄位順序不變。
- `tests/m5_report.rs`：F-RPT10 `m5_rpt10_throttle_suspension_and_side_metrics_in_appendix`（2 筆 throttle anthropic／github＋凍結前反例、1 段暫停、quota skip 與非 quota skip 反例、refreshed／未 refreshed 授予、Auth／RateLimited 結果；先驗空狀態各列為 0、load 為無資料）。appendix.rs 另有 2 個單元測試（讀不到寫無資料、watch.jsonl 解析）。
- TDD：測試先紅（`- provider 限流：0 次: []`，附錄小節不存在），實作後轉綠。

## 驗收命令（以非 root 使用者 builder 執行）

| 命令 | 結果 |
|---|---|
| `cargo fmt --check` | 通過 |
| `cargo clippy -q --workspace --all-targets -- -D warnings` | 通過 |
| `cargo clippy -q -p thala-daemon --features test-support --all-targets -- -D warnings` | 通過 |
| `cargo clippy -q --workspace --all-targets --features thala-daemon/test-support -- -D warnings` | 通過 |
| `cargo clippy -p thala-daemon --features test-support --all-targets --target x86_64-pc-windows-gnu -- -D warnings` | 通過（已裝 mingw） |
| `cargo check --workspace --target x86_64-pc-windows-gnu` | 通過 |
| `cargo test -p thala-daemon m5_rpt10` | 1 passed |
| `cargo test -p thala-daemon --test m5_report` | 45 passed |
| `cargo test -p thala-daemon --lib` | 559 passed、1 failed、1 ignored（見下） |
| `scripts/gates.sh . domain-deps` | 通過 |
| `cargo test -p thala-domain --test naming_lint` | 20 passed |

- 環境因素失敗（逐一判定）：`skills::periodic_scan_tests::s9_6_sync_skills_keeps_nested_symlink_boundary_and_invalid_entries`，輸出 `sync-skills.sh: line 43: rsync: command not found`；雲端容器沒有 rsync（網路限制不得另裝），與本項無關（本項只動 report）。
- 未執行（依 4b）：`cargo test --workspace`、`cargo test -p thala-daemon --features test-support --no-fail-fast`、thala-daemon 其他 test target；由編排者本機完整重跑。

## spec_gaps

1. `CohortReportView.throttle_events`（u32）與 `suspended_secs_total`（u64）無法表達「無資料」：store 讀取失敗時 JSON 兩欄保持 0，附錄文字列寫無資料；render.rs 既有「provider 限流 N 次；暫停總秒數 M」一列也會印 0（render.rs 不在本任務可改清單，未動）。
2. D-12「因 quota 誤判的 skip」：`FallbackTrace` 不記實際額度，無法區分誤判與正確判定；本實作計全部 quota 判定 skip（`SkipToNext`、`TemporarilyUnavailable`），文字標明口徑。
3. `watch.jsonl` 格式未定（WP4 交付）：暫以每列頂層 `loadavg` 原值列出，其餘列只計數；WP4 定稿後需核對欄位名。
4. 附錄小節接在 render 輸出的最後（「完整欄位見 report.json」之後），因不得改 render.rs；若要併入 render 的「量測附帶」小節需授權改 render.rs。
5. 「登入失效」取 job result `Failed(Auth)`（含 history_only 結果）；規格未明定來源。

## 未完成項目

- 無（本子任務範圍內）。冷卻判定（WP9）、watch 產生（WP4）不在本項。
