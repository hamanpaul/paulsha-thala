### Fixed

- 修正 M5 Windows CI 測試的平台假設：worktree 與 harvest 觀測路徑沿用既有正規化，Cargo vendor 內容使用正規化後的路徑作精確比對，簽註報表 fixture 在 Windows 保留 PATH 以執行 git。
- 依賴 Linux Docker mountinfo 的 T0 測試及 POSIX 執行檔的 image 測試明確標示適用平台；不刪測試、不放寬斷言，Linux 執行條件與產品行為不變。
