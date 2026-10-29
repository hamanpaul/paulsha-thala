# m5-fault-gate r18 雲端報告（停工）

## 結論
停工，未提交、未推送 wt/m5-core/m5-fault-gate。本輪子任務 WP17-13 的前置條件「需等 m5-isolation-egress（WP8）合併」不成立。

## 做了什麼
1. `git fetch` + `git checkout -B wt/m5-core/m5-fault-gate origin/wt/m5-core/m5-fault-gate`；HEAD = `9c2a6013012e34ecc8374750be5ce3dd285fd73b`，與指定值一致。
2. 檢查前置：
   - 本分支沒有 `crates/thala-daemon/src/cli_m5/m5_root.rs`，也沒有 `crates/thala-daemon/tests/m5_exec_root_scripts.rs`。
   - `git merge-base --is-ancestor origin/wt/m5-core/m5-isolation-egress HEAD` → 否（WP8 分支 b6396be 未併入本分支）。WP8 分支上這兩個檔案存在（`Command::GcReadback(super::StubArgs)` stub 與 `m5_aud11_uid_probe_requires_root_before_opening_store_and_gc_stays_stub` 測試）。
   - 本分支已有 WP17-4/5/6 的成果：`cli_m5/gc_readback.rs::run(config: &DaemonConfig) -> Result<String, CliError>`、`tests/m5_fault_gate_scripts.rs::m5_aud11_gc_readback_fixed_argv_refuses_extra_params`。
3. 未修改任何程式或測試檔；未執行 cargo（沒有可驗收的改動）。

## 停工原因（逐條）
1. 本任務要改的 3 個檔案中，`m5_root.rs` 與 `m5_exec_root_scripts.rs` 在本分支不存在；它們歸 WP8 擁有（§13.1 第 3 點、§13.4），本包不得自行建立或併入 WP8 未合併分支（規則：不得 merge／rebase、不得碰他包檔）。
2. 改 WP8 測試 `..._gc_stays_stub` 的斷言需編排者明准；`docs/m5-spec.md` spec-gaps WP17 段查無此授權。

## 驗收命令
- cargo fmt --check：未執行（無改動）
- cargo clippy（各條，含 test-support、Windows target）：未執行
- cargo test -p thala-daemon m5_aud11：未執行
- windows gate：未執行

## spec_gaps
1. WP17-13 依賴 WP8 合併進 feature/m5-core 再同步進本分支；目前未滿足。
2. 需編排者裁決：WP17-13 是否准許改 WP8 的 `m5_aud11_uid_probe_requires_root_before_opening_store_and_gc_stays_stub`（只機械改 gc 部分為「非 root → 退出 3」，uid-probe 部分不動）。

## 未完成項目
- WP17-13 全部（m5_root `GcReadback` 改無參數並接 `super::gc_readback::run(config)`；F-AUD11 合併 gc-readback 斷言；刪除 `m5_fault_gate_scripts.rs` 的重複輔助測試；CLI `thala m5 gc-readback --x` → 退出 2、非 root → 退出 3 斷言）。
