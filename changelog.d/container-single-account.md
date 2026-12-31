### Added

- **權限有限的主機也能用一個容器管理多個 repo。** [單一帳號容器](docs/runbook/container-shared.md)以你的帳號執行，不需要 root 或額外的 capability，增減 repo、同步上游、暫停、升級與退回的操作和直接部署相同。原有的多 UID 容器不變。

### Fixed

- 直接部署手動以 `up --fresh` 安裝時會建立安裝識別，之後的 `up --resume-fresh`、重啟與升級不再被拒絕。
