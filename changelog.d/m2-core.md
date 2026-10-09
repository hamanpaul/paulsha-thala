### Added

- M2 核心交付（`feature/m2-core`）：candidate surface 與 `ContentManifest`、gate 權威（`gates` 表、plan pinned identity、gate 自我修改防線）、C2 lineage chain 與 #501（契約 identity 與 evidence identity 分離）、C4 fake-green 防線（accepted gate evidence 必有結果列；payload verdict 不採信）、#1302 candidate-target 機械比對（`BuildId` digest 相等）、worktree ownership schema（migration 0002 `m2`：gates／candidate surface／worktree／candidate ref 表；0003 `m2_evidence_guards`：evidence 接受的 trigger 防線）、`thala-git` 系統 git CLI adapter（最低 git 2.38，`THALA_GIT_BIN` 可指定執行檔）。
- 規格 `docs/m2-spec.md` 與實作對齊：§13.8 偏差表記錄 wp4～wp7 與 wp3-dev-01（NFC 正規化）的裁決；§13.5 續列 M3 待辦。
- 已知限制（M3 待辦）：facts-only 推導不驗 gate 來源（production 推導路必帶 git）；fixture 入口的 `cfg(feature = "fixtures")` gate 與 grep lint；harvest verdict 形成的測試；真 crash injection 歸 M3／M5。M2 仍是 library，尚未提供使用者 CLI 或 daemon。
