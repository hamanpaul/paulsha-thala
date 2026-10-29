# m5-trial-gate r77 雲端報告（WP4 review7 #2：throttle status 改用 Core 推導）

- 起點 HEAD：`8587f3c5efcf6c378b5c5bdc6e0d8a763d0b36dd`（相符）
- wt 分支新 commit：`37112086a4b6eec35b5694d6214d147e1e36fddf`（已推送到 `wt/m5-core/m5-trial-gate`）
- 結果：完成並推送。

## 做了什麼

依編排者 10-30 裁決，照審查建議修正：

1. `crates/thala-daemon/src/cli_m5/trial_report_views.rs`
   - 刪除自寫的重播 `throttle_counts` 與 `provider_successes`。自寫版有三處與 Core 不一致：冷卻到期就把連續數歸零、冷卻窗取 `max(cooldown, retry_after)`、provider 由 harness 字串推斷。另外它把 forge 成功也算成成功。
   - `throttle_status` 改為直接呼叫 WP9 的 `harvest::derive_throttle_state` 與 `harvest::provider_successes`。provider 解析走 `classified_provider`，也就是 `provider_of`。事件範圍與 Core 相同：凍結安裝後、now 以前。
   - 新增私有 `provider_condition`，與 Core 判定「是否冷卻中」的方式一致：
     - `now >= cooling_until` 時回 `Open`。
     - 冷卻窗未到期時回 `Cooling`。成功只會歸零連續數，不會提前結束已開的冷卻窗。
     - 是否達暫停門檻沿用 domain `throttle_condition`。
   - 輸出新增 `cooling_until_unix=`（J19「各 provider 冷卻窗」），放在 `cooling_secs_total` 之前。
2. `harvest/throttle.rs`：只把 `derive_throttle_state` 與 `provider_successes` 改成 `pub(crate)`。`harvest.rs` 檔尾 WP9 的 `pub(crate) use throttle::{…}` 加入這兩個名稱。因為 `mod throttle` 是私有模組，不加 re-export 就無法共用。
3. 測試（`tests/m5_trial_gate.rs`）
   - `m5_wp4_throttle_expired_cooling_resets_streak_and_keeps_total` 改名為 `m5_wp4_throttle_status_matches_core_derivation_after_expired_cooling`，並改斷言審查情境：
     - 6 次 429 之後：`open consecutive=6 cooling_until=305 total=300`。
     - t=400 再 1 次、now=401：`cooling consecutive=7 cooling_until=700 total≈301`。
     - 之後再成功一次：`cooling consecutive=0 cooling_until=700`。
   - `…_uses_bound_pi_profile_and_forge_response` 改名為 `…_follows_core_for_pi_profile_and_forge_response`。Github 這半改成與 Core 一致：forge 回應不中斷序列，結果為 `cooling consecutive=6`。
   - 另外兩個逐字斷言只機械補上新欄位 `cooling_until_unix=0`。

## 先紅後綠

- 改測試後、實作前跑了一次：5 個 throttle 測試中 4 個失敗。關鍵的失敗是新測試得到 `consecutive_429=0`，Core 推導為 6。
- 實作後 5 個全部通過。
- 變異檢查：把 `provider_condition` 換回純 `throttle_condition`，新測試轉紅（`condition=cooling`，預期 `open`）。檢查後已還原。

## 驗收（非 root 的 builder，`CARGO_HOME=/tmp/builder-cargo`；mingw 已安裝）

| 命令 | 結果 |
|---|---|
| `gates.sh . fmt` | 通過 |
| `clippy --workspace --all-targets -D warnings` | 通過 |
| `clippy -p thala-daemon --features test-support --all-targets` | 通過 |
| `clippy --workspace --all-targets --features thala-daemon/test-support` | 通過 |
| `clippy -p thala-daemon --features test-support --all-targets --target x86_64-pc-windows-gnu` | 通過 |
| `gates.sh . windows`、`gates.sh . domain-deps` | 通過 |
| `--test m5_trial_gate` | 112 passed |
| `--test m5_ops_hook_scripts`、`--test m5_thala_ctl_scripts` | 23／17 passed |
| `thala-domain --test naming_lint` | 20 passed |
| `thala-daemon --lib`（含與不含 test-support） | 582／534 passed，各 1 failed |

lib 的失敗只有 `skills::…s9_6_sync_skills_keeps_nested_symlink_boundary_and_invalid_entries`。原因是雲端映像沒有 `rsync`（`rsync: command not found`），屬環境因素，與本項無關。

未執行（依 4b）：`cargo test --workspace` 整包，以及 `cargo test -p thala-daemon --features test-support --no-fail-fast` 整包。

## spec_gaps

1. Core 的 `provider_successes` 只把 job 結果算成成功，forge 成功回應不中斷 `Github` 的連續 429。因此 Github 序列在整個凍結期間只增不減。status 已照 Core 的行為顯示；這是否符合 §9.7(4) 的意圖，需要 WP9／owner 裁決。
2. Core 的派工 deadline 另外包含 retry-after 投影（`provider_throttle_deadlines`），status 的 ThrottleCondition 與 `cooling_until_unix` 只反映冷卻推導，沒有包含 retry-after。依 §14 第 5 點，兩者不混為一談。
3. 除了裁決點名的 `harvest/throttle.rs`，`harvest.rs` 檔尾 WP9 的 re-export 也加了兩個名稱，這是共用所必需的。另有兩個 WP4 測試被改名，如上所列。

## 未完成項目

無（本子任務 2/4 範圍內）。
