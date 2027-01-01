# 設定

設定檔是一份 JSON，由 `--config` 或 `THALA_CONFIG` 指定，缺少時拒絕啟動。部署後的位置是直接部署的 `~/.config/thala/<instance>/daemon.json`，或容器部署的 `$THALA_HOST_ROOT/config/daemon.json`。

**用產生器建立，不要手寫。** `docker/generate-default-config.py --help` 列出全部選項。修改後先檢查再載入。

```bash
thala-ctl exec admin check-config
thala-ctl reload
```

## 常用欄位

| 欄位 | 說明 |
|---|---|
| `repo_id`、`repo_dir` | 單一 repo 的識別與 checkout |
| `repos` | 多 repo 清單，由 `thala-ctl repo` 維護，見[多 repo 操作手冊](m7-multi-repo-upgrade.md) |
| `same_uid_execution_enabled` | 允許以同一帳號執行 job。每張 claim 的授權也要同意（`same_uid_opt_in`）才會派工 |
| `harness_tables` | 各家 agent 的命令與可用模型。`dispatch_enabled` 決定是否派工，copilot 與 pi 預設關閉 |
| `capability_tiers` | 模型分級，決定誰能規劃、實作與審查 |
| `toolchain_executables` | job 可用的工具，值是絕對路徑。`python3` 可以指向虛擬環境，job 與 gate 都看得到該環境的套件 |
| `job_timeout_secs`、`gate_timeout_secs` | job 與 gate 的時限 |
| `worktree_capacity` | 所有 claim 合計同時存在的 worktree 上限，包含已完成、還沒清除的。到達時顯示「等待 workspace 容量」。同時執行的 job 數另由授權與 `concurrency_limits` 限制 |
| `api_profiles`、`api_budget_limits` | pi 使用的 API 與預算 |
| `backup_keep`、`retention_secs` | 備份份數與清理期限 |
| `disk` | 磁碟警告與暫停派工的門檻 |

模型順序與額度上限另由[調度策略](scheduling-policy.md)管理，要用 `thala scheduling apply` 啟用才生效。

## 升級時核對差異

先更新主機端的 `thala-ctl` 及同版的 `scripts/direct/`，再執行 `thala-ctl upgrade-runtime <image>`。命令會列出新版新增但尚未設定的欄位，以及仍沿用舊預設的變更。

```text
設定新增 toolchain_executables.rustfmt 未設定 → （已隱藏）
設定預設值變更 backup_keep 3 → 5
```

提示不會改寫設定。需要採用時自行修改，再用 `admin check-config` 檢查。已自訂的值不會列出，字串與清單內容會隱藏。

## 在本機執行 daemon

開發時不必安裝成服務。以下設定全部放在暫存目錄。

```bash
cargo build --workspace
dev="$(mktemp -d)"
python3 docker/generate-default-config.py crates/thala-daemon/harness "$dev/daemon.json" \
  --repo-id demo --same-uid-root "$dev/data" --same-uid-run "$dev/run"
git clone <來源> "$dev/data/git/repo"
target/debug/thala --config "$dev/daemon.json" admin check-config
target/debug/thala-daemon --config "$dev/daemon.json"
```

`thala-daemon` 在前景執行並監督 `thala-core`。真正派工還需要 agent CLI 與憑證，請改用[直接部署](runbook/direct-install.md)。`THALA_FAKE_*`、`THALA_TEST_*` 與 `THALA_CRASH_POINT` 只供測試，正式環境不得設定。
