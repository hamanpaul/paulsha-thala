### Added

- 完成 M1 核心交付：`thala-domain`、`thala-store`、`thala-testkit` 三個 crate，包含 V1～V8 不變式、SQLite append-only store、typed workflow 與純函式下一步推導。整合 C1／C3／C7／C9 fixtures、§12.2 失效矩陣與雙平台契約檢查；Linux 與 Windows 的 format、clippy、test、cross-target gates 維持同一套 workspace 契約。M1 提供可測試的 domain/store/testkit library，尚未提供使用者 CLI 或 daemon。
