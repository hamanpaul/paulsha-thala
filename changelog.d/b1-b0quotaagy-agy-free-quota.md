### Added

- agy 免費額度：盤點時執行 `agy -p /usage --output-format json`（上限 10 秒，間隔 300 秒），把 gemini 與 claude／gpt 兩組額度轉成額度觀測並依模型寫入快照；任何失敗都只是未知，不影響盤點與派工。
- 訂閱週額度的 `source`：agy 由週與 5 小時視窗的觀測時間推得，分不出來時為 `null`。

### Changed

- 免費額度的有效期改用設定的 `weekly_quota_ttl_secs`（原寫死 21600）；查詢外部命令時不再持有快取鎖；curl 名稱集中為 `QUOTA_CURL_TOOL`。

### Notes

- 既有安裝要在 `daemon.json` 的 agy 表手動加上 `free_quota`（值為 `["/usage"]`）才會查詢；退回舊版前先移除該宣告，否則舊版會拒絕整張表。出貨表與設定產生器不改。
