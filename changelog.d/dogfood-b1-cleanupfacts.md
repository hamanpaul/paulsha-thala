### 變更
- Core 每個 tick 的 worktree 分支清理改用 `load_claim_facts`，不再為每個 claim 載入 runtime 資源（能力與 quota snapshot）；清理行為不變，tick 耗時明顯下降。
