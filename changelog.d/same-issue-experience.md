### Added

- 同一個 issue 的後續 claim 會收到先前 claim 的裁定、退回原因、阻礙與合併過的做法，見[同案經驗](../docs/same-issue-experience.md)。`inspect` 可查每個 job 收到的內容，`workflow stats` 比較有附與沒有附的成效。資料庫更新到 schema 9。

### Changed

- preflight 的測試改用 `scripts/run_workspace_tests.py` 並行執行，項目不變，時間約為原本的三分之一。
