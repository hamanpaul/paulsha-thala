# agy 登入資料

`thala-ctl sync-creds --harness agy` 從憑證來源的
`.gemini/antigravity-cli/antigravity-oauth-token` 複製單一登入檔，目的檔權限為
`0600`。同步只檢查檔案可讀且非空，不輸出內容；`--remove agy` 可移除快取來源。
容器憑證來源的 `gemini/` 會映射到 job HOME 的 `.gemini/`；登入檔僅授予 agy job。

正式 image 在建置時複製主機上的 agy。已實測版本為 1.5.23；建置前可用
`agy --version` 與 `agy models` 確認版本及所需模型識別字。目前實測可用版本為 1.5.23；最低版本以 image 建置時的主機版本為準。
派工使用 `gemini-4-neon-high` 與 `gemini-4-hydrogen-high`，job HOME 必須可寫。
