### Changed

- [開發順序](../docs/m7-roadmap.md)把 JEV 自動判斷移出 M7，接下來只剩跨主機管理。

### Fixed

- job 執行中換新的 Codex 登入會存回 Thala 的憑證，約 10 天後不再登入失敗，也不必重新同步。`sync-creds` 遇到較舊的來源會保留 Thala 的登入。適用直接部署與單一帳號容器。
- [直接部署的安裝步驟](../docs/runbook/direct-install.md#放入憑證與-repo)改用 Thala 專用的登入。原本的 `sync-creds` 範例一定會被拒絕，也會複製平常使用的登入。
