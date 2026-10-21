### Added

- M4 本機 prod image 內含 agy 與 pi（m4-wp14-vendor-rulings）：`docker/build.sh` 新增 `THALA_AGY_FILE`＋`THALA_AGY_SHA256` 本機檔來源（以 `--build-context thala-vendor` 交給 Dockerfile，建置前後都核對 sha256，與 `THALA_AGY_URL` 互斥；兩者皆未提供時照舊列入 `thala.harness-absent`），agy 版本表改為 1.4.3（建置用編排者暫存區的固定副本並核 sha256）；pi 改為 npm `@earendil-works/pi-coding-agent@1.3.0`，鎖在 `docker/harness/package-lock.json`，`THALA_PI_URL`／`THALA_PI_SHA256` 停用。`harness/pi.json` 改對真實 pi CLI（`--mode json --provider anthropic`，身分與 usage 取自 assistant `message_end` 事件，usage 為各次 API 呼叫的總和），憑證檔改為與 `thala-ctl sync-creds` 一致的 `pi/key`，由 image 內的 pi wrapper 在 exec 前設進 pi 程序環境（Bearer），不進 image、argv 或 log；token 未綁 workspace 時，選用的 `pi/workspace-id` 經同一 `sync-creds` 交付，wrapper 寫進 pi `models.json` 作為 `anthropic-workspace-id` header（內容不合法即拒絕）。M4 只支援 Anthropic 官方端點，profile 的 `base_url` 不傳給 pi。pi API budget 的 `usage_units` 改為 input、output、cache write、cache read 全部計入。預設設定加入 pi 命令表與單一 Anthropic profile（model `claude-haiku-5-5`，僅作測試），API budget 為每月 200 美元換算的 72,000 kilo_tokens（換算依據見 `docs/runbook/j2.md`）。pi 仍 `dispatch_enabled=false`。

### Fixed

- WP14b prod image 重跑：缺少 harness 執行檔時 daemon 將該 harness 標為 unavailable 而不再中止；no-candidate 的 worktree-exec gate 在未 pin expected build 時仍寫入 checkout baseline；prod image 在 agy／pi 缺席時仍可建置並標記 `thala.harness-absent`。新增 `docker/tests/wp14b.sh`，在 prod image 上實跑 F-X0a 清單並比對 prod 與 ci-release 出貨二進位。
