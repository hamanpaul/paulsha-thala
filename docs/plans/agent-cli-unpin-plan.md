# Agent CLI 版本政策實作計畫

## 根因與證據

`docker/Dockerfile` 的 production stage 以 `npm ci` 使用固定 lockfile；`docker/versions.env` 固定五個 agent 版本，而 `docker/generate-harness-versions.py` 把實際輸出與固定版本比對。`docker/build.sh` 要求 agy 固定 SHA256。這使 image 重建仍無法取得新版。

原本 production 的 `sha256sum` 對 `/opt/harness/bin/agy` 計算雜湊；`docker/harness/agy-wrapper.sh:4` 顯示此路徑是啟動 `/opt/harness/bin/agy-real` 的 wrapper。`docker/Dockerfile:237,257-262` 則顯示建置時安裝真正執行檔、複製 wrapper 與紀錄雜湊的位置，因此舊紀錄對應的是 wrapper 而非實際執行檔。

## 裁決與工作

owner 於 2026-12-03 核定做法 A：production 建置時取得最新版，agy 複製建置主機當下執行檔，記錄實際執行檔 `/opt/harness/bin/agy-real` 的版本及 SHA256（寫入 `/opt/thala/agy.sha256`）；容器內不更新，以重建及替換 image 升版、以前一 image 回復。CI 維持固定版本，確保測試可重現。

- [x] 先新增不同版本輸入的失敗測試。
- [x] 修改 production 建置與實際版本記錄，保留 CI 固定版本。
- [x] 核對每個 job 的 launch 或 discovery 記錄包含實際版本。
- [x] 更新規格與 runbook，登記受影響既有測試。
- [x] 為每條 machine gate 驗收新增持久的自動化測試。

## 修復審查發現的證據

`docker/tests/wp14b.py:103-116` 仍把 production 實際版本比對 CI lockfile 和固定 copilot 版本；`docker/tests/wp14b_cases.py:146-163` 將它用於 production F-IMG4。`crates/thala-daemon/tests/vendor_harness.rs:143-334` 仍要求預期 agy 雜湊、允許 URL 或缺席，與 `docker/build.sh:53-62` 的必填本機檔案政策衝突。`docker/tests/wp14b_regressions.py:564-590` 同樣保留舊輸入斷言。

`docker/tests/test_agent_cli_unpin.py:28-45` 的入口早於 `ProductionWiring`，直接執行只跑一項測試；cargo integration gate 沒有呼叫此檔。`crates/thala-daemon/tests/build_info.rs:110-113,259-262` 與 `m5_copilot.rs:1189-1229` 重複寫死 CI 版本，導致更新權威輸入時驗收錯誤失敗。

`crates/thala-daemon/tests/vendor_harness.rs` 的 Copilot 建置與 wrapper 測試仍直接斷言 `1.0.92`；更新 CI 權威版本時，即使 wrapper 與版本紀錄正確，測試仍會失敗。這兩項測試不存在於 F-CHD12 基準 `e5a90d9`，因此不需新增既有測試的登記。

## agy SHA256 對應檢查

- [x] 為 production SHA256 路徑這條 machine gate 驗收新增持久自動化測試，檢查安裝、複製與紀錄指令。
