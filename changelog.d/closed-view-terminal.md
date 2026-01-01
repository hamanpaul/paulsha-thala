### Fixed
- Core 以 `Done` 結案的 claim，以及父 claim 結案級聯結案的子 claim，現在會寫入終局 derived view（`closed=true`、`rendered.actions` 與 `questions` 清空）；`status` 對 `closed=true` 的投影不再回報 `view_stale=true`，consumer 可分辨「尚未更新」與「已結案」。終局 view 寫入失敗只記錄，不回滾結案、不中止同一 tick 的其他 claim（closed-view-terminal）。
