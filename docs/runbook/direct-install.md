# 直接部署的首次安裝

適用於自己管理的 Linux 主機。服務以 systemd user unit 執行，所有 job 共用部署帳號。Docker 只用來建置及匯出 runtime。升級、加入 repo 與還原見[多 repo 操作手冊](../m7-multi-repo-upgrade.md)。

## 需求

- 非 root 帳號，已啟用 linger（`loginctl enable-linger`）。
- `git` 2.38 以上、`python3`、`gcc`、可用的 Docker，以及已安裝的 `agy`（會包進 runtime）。
- user manager 已委派 memory 與 pids，`/run/user/<uid>` 是 tmpfs。

**先決定是否接受 Docker 風險。** 部署帳號能使用 Docker，job 就能經由 Docker 取得主機 root 權限。以下指令以 `--docker-api-reachable-ack` 表示你已接受。不接受時請勿繼續，否則 `preflight` 和 `up` 都會拒絕。

## 安裝

在 Thala 的乾淨 checkout 執行。`repo_id` 用來識別第一個 repo，只能用單段名稱。需要 `owner/name` 時，產生後再改 `daemon.json`。

```bash
set -euo pipefail
umask 077
instance=default
repo_id=app
image=thala:local
C="$HOME/.config/thala/$instance"
D="$HOME/.local/share/thala/$instance"
ctl="$PWD/scripts/container/thala-ctl"

mkdir -p "$C" "$D/runtimes" "$D/data"
THALA_AGY_FILE="$(command -v agy)" THALA_HOST_ROOT="$C" "$ctl" build --tag "$image"

python3 docker/generate-default-config.py crates/thala-daemon/harness "$C/daemon.json" \
  --repo-id "$repo_id" --managed-release \
  --same-uid-root "$D/data" --same-uid-run "/run/user/$(id -u)/thala-$instance" \
  --program-prefix "$D/runtimes/current" --docker-api-reachable-ack
chmod 0600 "$C/daemon.json"
python3 scripts/direct/ctl-env.py write --instance "$instance" \
  --config "$C/daemon.json" --runtimes-dir "$D/runtimes"

export THALA_HOST_ENV="$C/ctl.env"
"$ctl" preflight
THALA_IMAGE="$image" "$ctl" up --fresh
```

`up --fresh` 會匯出 runtime、建立資料目錄、安裝並啟動 user unit，不覆寫既有設定。

## 放入憑證與 repo

```bash
THALA_CREDENTIAL_SOURCE="$HOME" "$ctl" sync-creds --harness claude --harness codex
"$ctl" sync-skills --src "$HOME/.agents/skills"
"$ctl" seed-repo <URL 或 bundle>
"$ctl" reload
"$ctl" repo list                 # 等幾秒，顯示「已載入」再繼續
"$ctl" exec doctor --strict
"$ctl" exec intake open
```

`doctor --strict` 通過後才開放收件。repo 的目標分支要先有 [gate 定義](../m7-multi-repo-upgrade.md#2-在來源-repo-準備-gate)，claim 才能驗收。

## 日常

服務紀錄用 `"$ctl" logs` 或 `journalctl --user -u thala-default` 查看。停止用 `"$ctl" down`，會先等執行中的 job 完成。再次啟動用 `"$ctl" up --resume-fresh`，**不可再用 `--fresh`**。
