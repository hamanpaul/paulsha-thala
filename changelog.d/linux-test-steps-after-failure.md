# Linux 測試失敗後續步驟

- 根因與證據：`.github/workflows/tests.yml` 的 linux 工作在 `daemon test-support and Linux test execution count` 後有九個步驟未設定 `if`。GitHub Actions 預設會在前置步驟失敗時跳過它們；`docs/m5-exit-report.md` 第 6.1 節第 103 行記錄 root-mode 與後續步驟因 test-support 每輪失敗而從未在 runner 執行。
- 修改後續步驟條件，讓取消以外的前置失敗不再阻止執行；步驟自己的錯誤仍會使 linux 工作失敗。
- 驗收任務：新增持久的本機自動化檢查，逐一驗證 machine gate 後續步驟都設有繼續條件。
