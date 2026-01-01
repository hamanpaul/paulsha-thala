### Fixed
- codex job 以非 0 結束且 `turn.failed` 回報「You've hit your usage limit」時，由程式判為週額度或 5 小時額度用盡（或單一模型不可用）並改派其他模型；重置時間依該 job 的 rollout 求得時差後換算寫入額度觀測。既有安裝不必修改 `daemon.json`，但要升級 runtime，只更換 Core 不會生效。
