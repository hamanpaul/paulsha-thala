### Fixed
- 現象：agy 表宣告 `free_quota` 後，每次盤點都記錄「免費額度查詢失敗：agy 結束碼 Some(78)」，agy 週額度一直未知。
- 原因：出貨的 `agy` 是 wrapper，提示必須由 stdin 交付；免費用量查詢（`-p /usage --output-format json`）沒有提示內容，被以 78 擋下。既有測試的假 agy 沒有經過 wrapper，測不出來。
- 修正：wrapper 對這一組完整參數（四個，內容與順序皆須相符）直接轉給 `agy-real`，其他沒有提示的呼叫仍以 78 拒絕；新增測試以 `include_str!` 載入出貨 wrapper 驗證。
