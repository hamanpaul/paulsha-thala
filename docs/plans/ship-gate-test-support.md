# Ship gate 的 test-support 覆蓋計畫

## 根因與證據

`.thala/gates/integration.json` revision 2 的 workspace 測試命令未啟用 `thala-daemon/test-support`；`crates/thala-daemon/tests/discovery.rs:1` 和 `crates/thala-daemon/tests/m4_merge.rs:1` 以該 feature 控制整個測試檔，因此原命令不執行它們。`.thala/gates/hygiene.json` 雖啟用 feature，命令只執行 clippy；unit gate 則只選變更的 crate。

## Tasks

- [x] 為每條指派給 machine gate 的驗收新增持久自動化測試：以合成 Cargo workspace 驗證 ship-required integration gate 啟用 feature、執行失敗測試並回傳失敗；同時檢查 hygiene 的 ship-required 定義。
- [x] 將 integration gate 加入 daemon test-support，提升 revision，保留 workspace 與現有失敗彙整語意。
- [x] 記錄耗時控制、root-mode 與 Windows 的補驗責任。

## 執行時間與範圍

integration 與 hygiene 都是 ship-required，在形成 ship candidate 後執行；unit 仍依變更的 crate 執行，避免每個工作階段重跑整套。integration 將 workspace 測試與 test-support 合併為單一 Cargo 命令，使用 Cargo 預設平行度與 `--no-fail-fast` 收集失敗；預期額外成本與本機 preflight test-support 約 40 分鐘、GitHub CI 約 75 分鐘同量級，實際依快取與硬體而異。若資源受限可由執行環境設定 Cargo 平行度，不以跳過測試縮短時間。

一般 Linux gate 不以 root 執行 ignored 的 root-mode UID 測試；GitHub CI 的 root-mode 步驟以 sudo、UID 池與 `--ignored` 補驗。Windows 測試也由 GitHub CI 補驗：cross-check 在 Linux CI 執行，原生 Windows job 在 main 或 PR 加上 `ci:windows` label 時執行；此 gate 不代表已在 Windows 執行。容器專用案例仍依既有 CI 容器工作執行。
