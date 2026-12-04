### Changed

- production image 的 agent CLI 不再鎖版（owner 2026-12-03 裁決）：建置時安裝 claude、codex、pi、copilot 的當下最新版，agy 由建置主機當下的執行檔複製；`harness-versions.json` 記錄實際安裝的版本，`/opt/thala/agy.sha256` 記錄真正的 agy 執行檔（`agy-real`）的雜湊。容器內不更新，升版以重建並替換 image。CI image 維持固定版本。
- Thala 自己執行的 git 一律帶 `gc.auto=0` 與 `maintenance.auto=false`，共用 object store 的 gc 只經 gc-readback 執行，避免自動 gc 寫出帶寫入位元的檔案而讓下一次啟動被擋。
- CI：linux 工作在 test-support 步驟之後的九個步驟改為 `if: ${{ !cancelled() }}`，前一步有測試失敗時仍會執行（失敗照常使工作失敗），並新增檢查腳本防止條件被改掉。

### Added

- agy 派工：啟用 `gemini-4-neon-high`、`gemini-4-hydrogen-high`。改用 `--output-format stream-json`，以 `init` 事件的 `/init/model` 作為實際模型；提示經 wrapper 由 stdin 交付（上限 128 KiB）；job 只授予 `.gemini/antigravity-cli/antigravity-oauth-token`，`thala-ctl sync-creds --harness agy` 同步該檔；收取時保留 agy 的結果與用量事件。

### Fixed

- `thala health` 在 daemon 啟動滿三個 forge 週期後一律回報「刷新逾期」：forge 刷新完成或失敗時寫入 `ForgeRefresh` 新鮮度紀錄；沒有紀錄時不納入判定，`periodic_secs=0`（停用定期刷新）不參與判定。
- planner 的 plan 缺少 daemon 擁有的欄位（`skill_list_digest`、`id`、`claim`、`revision`、`spec_version`、`workflow`、`gate_pins`）時，claim 不再永久受阻：job 啟動時保存交給 planner 的骨架，收取時依它補上缺漏欄位；欄位值與骨架不同則判為輸出無效並走重試；`gate_pins` 視為集合，只差順序時改回骨架順序而不判無效（PR #83 的 root-mode CI 抓到）。
- 測試：`s16_tier_trace_recorded_in_selection_trace` 等不到 tier trace 時，失敗訊息列出 claim 各 job 的結果、launch 拒絕與原因，以及 daemon／Core stderr 末段（遮蔽祕密與家目錄路徑）。

（以上由 Thala 在容器內自行完成並合併到 dogfood 分支：issue #73～#77、#79、#81，以及 #80 的第一部分。）

### Release

- 第一次發版 0.0.1：`VERSION` 由 0.1.0 改為 0.0.1；刪除 tag `m5-rc-5481002`（R-07 以最新 tag 比對 VERSION），合併後在 `main` 打 `v0.0.1`。
- 測試：discovery 的 4 個測試改為 agy 可派工後的新行為（可派工表 3 張、agy 的 argv、身分欄位與登入檔），F-CHD12 允許清單同步登記。
