### Fixed
- cortex 掃描：abandon 證據改依 cortex 實際格式檢查（`authority_digest` 等於 run 的 `source_revision`，檔名為整份內容的 canonical 雜湊），真實證據不再被判為無效。
- `scan_legacy_roots`：已套用 owner 裁決且 phase 為 `merged` 的 `delivery_not_done` 效果不計入 `pending_effects`，改記入 `LegacyScanRecord.settled_by_ruling` 並輸出於 rehearse 報告。
