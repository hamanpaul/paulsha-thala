# paulsha-thala

Thala 把一張工作單（claim）交給多家 AI agent 規劃、實作、審查和測試，通過後合併到指定 repo 的分支。你負責寫需求和最後核准，派工、重試、額度與合併順序由 Thala 處理。

```mermaid
flowchart LR
  you[你或主 agent] -->|submit| plan[規劃]
  plan --> build[實作]
  build --> check[測試 gate<br/>與獨立審查]
  check -->|未通過| build
  check -->|通過| approve{你核准}
  approve --> merge[依序合併到目標分支]
```

- **送件才開始。** Thala 不會自己挑 issue，也不會把成果推到 GitHub。合併只發生在它管理的 checkout。
- **狀態只有一份。** 每一步都寫進 SQLite，重啟後從中斷的地方接續。
- **優先用訂閱額度。** 支援 Claude、Codex、agy，另可啟用 Copilot 與 pi。額度用完會換其他可用的模型，都不能用時才停下。

各元件怎麼合作，見[架構圖](docs/architecture/README.md)。

## Install

| | 直接部署 | 單一帳號容器 | 多 UID 容器 |
|---|---|---|---|
| 適合 | 自己管理的 Linux 主機 | 權限有限、但能執行 Docker 的主機 | 需要隔離各個 job |
| 執行方式 | systemd user unit，共用你的帳號 | 容器，共用你的帳號，不需要額外權限 | 容器，每個 job 使用獨立 UID |
| 可管理的 repo | 多個 | 多個 | 一個 |
| 安裝步驟 | [直接部署](docs/runbook/direct-install.md) | [單一帳號容器](docs/runbook/container-shared.md) | [建置](docs/runbook/j1.md)、[首次啟動](docs/runbook/j2.md) |

三種方式都用 Docker 建置，再由 `scripts/container/thala-ctl` 操作。直接部署執行時不需要 Docker。

**共用帳號的兩種方式只納入可信任的 repo。** job 能讀到部署憑證和其他 repo 的檔案。

## Usage

```bash
thala-ctl repo add --repo team/app --target-branch main <來源>   # 加入 repo
thala-ctl exec submit --file claim.json                          # 送件
thala-ctl exec status --text                                     # 看進度與下一步
thala-ctl exec decide --claim ID --question 0 --answer a.json    # 回答問題或核准
thala-ctl pause --repo team/app --reason "核對設定"               # 做完目前步驟後暫停
thala-ctl resume --repo team/app
thala-ctl doctor                                                 # 健康檢查
```

| 想做的事 | 文件 |
|---|---|
| 查全部指令與退出碼 | [CLI 參考](docs/cli.md) |
| 調整設定、在本機執行 daemon | [設定](docs/configuration.md) |
| 管理多個 repo、同步上游、暫停、升級與還原 | [多 repo 操作手冊](docs/m7-multi-repo-upgrade.md) |
| 用範本簡化送件 | [送件授權範本](docs/m7-repo-template.md) |
| 處理卡住的 claim | [受阻後怎麼繼續](docs/m7-blocked-resume.md) |
| 讓同一個 issue 的後續 claim 參考先前的經驗 | [同案經驗](docs/same-issue-experience.md) |
| 設定模型順序與額度上限 | [調度策略](docs/scheduling-policy.md) |
| 新增 harness 或模型 | [評估到開放派工的流程](docs/runbook/add-harness-or-model.md) |
| 讓其他程式讀取狀態 | [Monitor consumer](docs/monitor-consumer.md) |
| 容器的憑證、升級與故障排除 | [容器操作步驟](docs/runbook/) |
| 讓主 agent 操作 Thala | [thala-orchestrator skill](docs/skills/thala-orchestrator/SKILL.md) |

## Performance

以下是 Thala 自己的處理時間，不含 agent 執行。每列的前後版本都在同一台 Linux 開發機比較，前三列使用合成的大量歷史，紀錄少時差距會小很多。

| 項目 | 改善前 | 改善後 | 版本 |
|---|---:|---:|---|
| Core 每輪處理，已有 512 張結案 claim | 1,638 ms | 2.6 ms | 0.0.5 |
| 重讀大量歷史觀測 | 5.7 秒 | 7 ms | 0.0.3 |
| 判定大量外連紀錄 | 5.9～21.9 分鐘 | 0.13～1.2 秒 | 0.0.3 |
| 執行完整測試（開發用） | 約 44 分鐘 | 約 93～105 秒 | 0.0.3 |

**和直接叫 agent 做相比，Thala 完成度較好，但比較貴也比較慢。** 2026 年 12 月初以五組相近的工作配對比較，首次審查與回歸結果持平，成本是 2.9 倍，重工也較多。樣本少，之後的版本還沒有重測，詳見[M5 報告](docs/m5-exit-report.md)。

量測方法與完整數據見[效能量測](docs/performance.md)，可用 [TestPilot](testpilot/README.md) 重現。

## Development

```bash
cargo test --workspace
cargo test -p thala-daemon --features test-support
```

測試只用暫存目錄，不會碰到你的設定。需要 root 的測試預設略過，由 CI 執行。Windows 版在 CI 編譯並測試，還沒有用真實 agent 跑過。

規格以[重構計畫](docs/refactor-plan-v0.3.10.html)和 `docs/m1-spec.md` 至 `docs/m6-spec.md` 為準，後續工作見[開發順序](docs/m7-roadmap.md)與 GitHub issues。

## Version

版本號只寫在 `VERSION`，每版變更見 [CHANGELOG](CHANGELOG.md)。升級前先看該版說明，資料庫更新後無法用舊版開啟。
