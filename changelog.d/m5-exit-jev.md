### Fixed
- JEV judgment provider 的 curl 請求補上 `Content-Type: application/json`。之前 `--data-binary` 預設送 `application/x-www-form-urlencoded`，JEV API 驗證失敗並回 422，正式環境 40 次呼叫全部失敗，shadow 結果都是 unavailable（M5 出關審查 C-05）。
