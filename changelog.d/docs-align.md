### Changed

- README 縮短為用途、安裝、常用指令、量測結果與文件入口。完整指令移到[CLI 參考](docs/cli.md)，欄位說明移到[設定](docs/configuration.md)，並新增[直接部署的首次安裝](docs/runbook/direct-install.md)。
- [架構圖](docs/architecture/README.md)依 0.0.5 重新核對，補上直接部署與多 repo 的流程，並標明兩種部署的差別。
- 開發順序只保留未完成的項目，orchestrator skill 與容器操作步驟改用現行指令。

### Fixed

- 容器部署的 `thala-ctl --help` 會列出 `pause`、`resume` 與 `m5`。
- `drain`、`intake`、`budget`、`retention`、`forge` 與 `volume` 的說明不再標示「尚未實作」。
