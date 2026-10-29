# m5-trial-gate r73 雲端報告

- 起點：`wt/m5-core/m5-trial-gate` @ `186d03a69574a72840e04657c345b63bcbaade7e`（已核對）
- 產出 commit：`e5c6648f29d1568a18db7eba1f75455e2a6eb239`（已推回 `wt/m5-core/m5-trial-gate`）
- 處理項目：rv6 #1（單一未結束 span 契約被 WP9 路徑打破），依編排者 10-29 裁決 (a)

## finding 核對

成立。舊版 `suspend_after_throttle` 只看有沒有未結束的 `provider_throttle` span，再以非原子的
`start_suspension` 另開一筆；manual／external_exhaustion 已開時會出現兩筆未結束 span，
之後 `thala trial envelope resume` 永遠回「必須恰好有一筆未結束的暫停」。新端到端測試在舊實作上
重現：Core tick 後 spans＝`[provider_throttle(open), manual(open)]`。

## 改動

1. `crates/thala-daemon/src/harvest/throttle.rs` `suspend_after_throttle`（裁決授權的呼叫點）：
   - 前置檢查改為「任何 cause 有未結束 span → 視為已暫停，不另開」；
   - 寫入改呼叫 store `start_suspension_if_none`（同一交易判定）；寫入失敗時，凍結已作廢或此刻已有
     任一未結束 span（他程序搶先）→ 視為已暫停回 Ok，其餘錯誤照舊上拋；
   - 新增檔內私有輔助 `has_open_suspension`（不是 pub 型別、不改 store 語意）。
2. WP9 測試 `m5_thr4_cooldown_accumulation_triggers_suspend`（裁決授權）：改成三種情境——無其他暫停
   時仍在 8206 恰好開一筆 provider_throttle（原期望保留）；ExternalExhaustion／Manual 已開時全程不開
   provider_throttle、只有原 span 且仍未結束。
3. 新端到端測試 `m5_env3_open_suspension_absorbs_provider_throttle_until_resume`
   （`crates/thala-daemon/tests/m5_trial_gate.rs`，`#[cfg(unix)]`）：manual（真 CLI
   `trial envelope suspend`）與 external_exhaustion（store `start_suspension_if_none`）兩種 →
   Vertex 429 冷卻累計 7261 秒（仍在冷卻）→ 真 `thala-core` 第一個 tick 後只有原 span →
   真 CLI `trial envelope resume --control-group-stdin` 成功、原 span 結束 → 重啟 Core 的下一個 tick
   開新的 provider_throttle span，且只有它未結束。時間以實際時鐘換算，冷卻窗涵蓋測試全程（約 1.5 秒）。

先紅後綠：兩個測試在舊實作上都失敗（訊息如上），修正後通過；新端到端測試連跑 5 次皆通過。

## 驗收命令（以非 root 使用者 builder 執行）

| 命令 | 結果 |
|---|---|
| `cargo fmt --all -- --check` | 通過 |
| `cargo clippy --workspace --all-targets -- -D warnings` | 通過 |
| `cargo clippy -q -p thala-daemon --features test-support --all-targets -- -D warnings` | 通過 |
| `cargo clippy -q --workspace --all-targets --features thala-daemon/test-support -- -D warnings` | 通過 |
| `cargo clippy -p thala-daemon --features test-support --all-targets --target x86_64-pc-windows-gnu -- -D warnings` | 通過 |
| `scripts/gates.sh . windows`（windows check＋windows-clippy；已裝 mingw） | 通過 |
| `scripts/gates.sh . domain-deps` | 通過 |
| `cargo test -p thala-daemon --features test-support --lib m5_thr` | 28 passed |
| `cargo test -p thala-daemon --features test-support --test m5_trial_gate` | 105 passed |
| `cargo test -p thala-daemon --features test-support --test m5_pi_vertex_wiring` | 4 passed |
| `cargo test -p thala-daemon --lib` | 534 passed，1 failed（環境） |
| `cargo test -p thala-daemon --features test-support --lib` | 582 passed，1 failed（環境） |

環境因素失敗（唯一一個）：`skills::periodic_scan_tests::s9_6_sync_skills_keeps_nested_symlink_boundary_and_invalid_entries`，
原因是雲端容器沒有 `rsync`（`sync-skills.sh: line 43: rsync: command not found`）。本項沒有改 skills 或
sync-skills；依規定網路只用於 cargo／rustup 與 mingw，未另裝 rsync。

依編排者補充（縮小驗收範圍）未執行：`cargo test --workspace`（gates.sh test）與
`cargo test -p thala-daemon --features test-support --no-fail-fast` 全量，留給編排者本機以非 root 重跑。

## spec_gaps

無新缺口。本項依裁決 (a) 實作；規格 §9.6／§9.7 需記載「同一時間至多一筆未結束 suspension span，
provider_throttle 遇已有暫停不另開、不另記原因」，裁決已指派 WP19 補記，本包不改 docs。

## 未完成項目

無（本子任務 1/2 已完成；子任務 2/2 由編排者另派）。
