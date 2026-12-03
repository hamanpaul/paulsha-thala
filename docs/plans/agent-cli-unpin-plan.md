# Agent CLI 版本政策實作計畫

## 根因與證據

`docker/Dockerfile` 的 production stage 以 `npm ci` 使用固定 lockfile；`docker/versions.env` 固定五個 agent 版本，而 `docker/generate-harness-versions.py` 把實際輸出與固定版本比對。`docker/build.sh` 要求 agy 固定 SHA256。這使 image 重建仍無法取得新版。

## 裁決與工作

owner 於 2026-12-03 核定做法 A：production 建置時取得最新版，agy 複製建置主機當下執行檔，記錄其版本及 SHA256；容器內不更新，以重建及替換 image 升版、以前一 image 回復。CI 維持固定版本，確保測試可重現。

- [ ] 先新增不同版本輸入的失敗測試。
- [ ] 修改 production 建置與實際版本記錄，保留 CI 固定版本。
- [ ] 核對每個 job 的 launch 或 discovery 記錄包含實際版本。
- [ ] 更新規格與 runbook，登記受影響既有測試。
- [ ] 為每條 machine gate 驗收新增持久的自動化測試。
- [ ] 執行 hygiene、unit 與 integration，提交 candidate。
