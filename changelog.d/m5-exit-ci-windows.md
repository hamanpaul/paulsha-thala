### Fixed

- 修正 M5 Windows CI 測試的平台假設：worktree 與 harvest 觀測路徑沿用既有正規化，Cargo vendor 內容使用正規化後的路徑作精確比對，簽註報表 fixture 在 Windows 保留 PATH 以執行 git。
- 依賴 Linux Docker mountinfo 的 T0 測試及 POSIX 執行檔的 image 測試明確標示適用平台；不刪測試、不放寬斷言，Linux 執行條件與產品行為不變。
- M5 CI 第二輪：image 驗收依 helper 無 build-info／marker 的協定檢查標記缺席；benign stderr fixture 避開 1 秒期限並等待完整狀態；Windows 明列 Linux 效能、UID proxy 與 bash collector 的測試限制；live Core 投影比對改在同一 SQLite snapshot 載入 runtime slot／quota／exit 事實，保留原斷言。
