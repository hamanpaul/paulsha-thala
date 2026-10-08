### Added

- 完成 M1 核心交付：`thala-domain`、`thala-store`、`thala-testkit` 三個 crate，包含 V1～V8 不變式、SQLite append-only store、typed workflow 與純函式下一步推導。整合 C1／C3／C7／C9 fixtures、§12.2 失效矩陣與雙平台契約檢查；Linux 與 Windows 的 format、clippy、test、cross-target gates 維持同一套 workspace 契約。M1 提供可測試的 domain/store/testkit library，尚未提供使用者 CLI 或 daemon。
- Codex（gpt-6-astra）對 M1 程式碼對抗審查的六項 high 已修：每條連線 `recursive_triggers` 防 `INSERT OR REPLACE` 繞過 V1；receipt 遺失的 merge 對帳綁 expected target 為 parent；推導入口讀 live `git.tip()`；驗收標準判定採同 subject 最新一筆 evidence（解 ReReview 活鎖）；`HeadMerged` 事件帶 claim 與 ready_seq（重放 no-op）；全域並行量統計全部 claim 且訂閱鍵一致。
