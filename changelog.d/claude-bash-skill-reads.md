### Added

- [新增 harness 或模型的流程](../docs/runbook/add-harness-or-model.md)：從評估、映像、憑證、實際驗證到開放派工與移除。

### Changed

- `reload` 會等 daemon 與 Core 載入完成才回報 `OK`，逾時回報 `FAILED`。以前送出訊號就返回，緊接著的命令可能被拒絕。
- [開發順序](../docs/m7-roadmap.md)改為新的 M8：合併流程自動化、依任務類型選用工作流程、同案經驗、不中斷升級與跨主機管理。

### Fixed

- Claude 用 Bash 讀取必讀的 `SKILL.md` 時，不再誤判為沒有讀取而重試到次數用完。
- Codex 的快取 token 分開記錄，不再全部算成一般輸入。預算與總量不變，之前的紀錄不會改寫。
- 直接部署與單一帳號容器會清理啟動失敗留下的資料夾，封存時也不再留下登入檔。
