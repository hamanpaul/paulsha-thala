# 單一帳號容器

適用於權限有限、但能執行 Docker 的主機。整個容器以你的帳號執行，不需要 root 或任何額外的 capability，一個容器可管理多個 repo。操作方式和直接部署相同，差別只在服務跑在容器裡。

**只納入可信任的 repo。** 所有 job 共用同一個帳號，能讀到部署憑證和其他 repo 的檔案。需要以不同 UID 隔離 job 時，改用[原本的容器部署](j2.md)，但只支援一個 repo。兩種容器的資料不能互轉。

## 需求

- 可執行 `docker` 的一般帳號，Docker 以預設的 rootful 模式執行。rootless Docker 尚未驗證。
- 主機上有 `git`、`python3` 與 Thala 的 checkout。
- 設定與資料目錄在本機磁碟，兩者不可互相包含。

## 安裝

在 Thala 的 checkout 執行。`image` 可以是在其他主機建好後以 `docker save`、`docker load` 帶過來的映像。

```bash
set -euo pipefail
umask 077
instance=default
image=thala:local
C="$HOME/.config/thala/$instance"
D="$HOME/.local/share/thala/$instance"
ctl="$PWD/scripts/container/thala-ctl"

mkdir -p "$C/config" "$D/data" "$D/runtimes"
python3 docker/generate-default-config.py crates/thala-daemon/harness "$C/config/daemon.json" \
  --repo-id app --managed-release \
  --same-uid-root "$D/data" --same-uid-run /run/thala --program-prefix /opt
chmod 0600 "$C/config/daemon.json"
python3 scripts/direct/ctl-env.py write --container --instance "$instance" \
  --config "$C/config/daemon.json" --runtimes-dir "$D/runtimes"

export THALA_HOST_ENV="$C/ctl.env"
THALA_IMAGE="$image" "$ctl" up --fresh
```

只有 `$C/config` 與 `$D/data` 會掛進容器。`ctl.env` 和操作紀錄留在 `$C`，job 碰不到。

`up --fresh` 會先檢查映像與容器條件，再啟動名為 `thala-<instance>` 的容器。Docker 重啟後容器會自動恢復。

## 放入憑證與 repo

先依[直接部署的說明](direct-install.md#放入憑證與-repo)準備 Thala 專用的登入。

```bash
THALA_CREDENTIAL_SOURCE="$HOME/.thala-cred-src" "$ctl" sync-creds --harness claude
"$ctl" sync-skills --src "$HOME/.agents/skills"
"$ctl" seed-repo <第一個 repo 的路徑、bundle 或 URL>
"$ctl" reload
"$ctl" repo list
```

`reload` 會等載入完成才返回。確認 `repo list` 顯示「已載入」，再加入第二個 repo 並開放收件。

```bash
"$ctl" repo add --repo team/beta --target-branch main <第二個 repo>
"$ctl" repo list
"$ctl" exec doctor --strict
"$ctl" exec intake open
```

- **主機上的檔案會自動帶進容器。** `submit --file`、`decide --answer`、`repo add` 與 `sync-target` 可直接使用主機路徑，命令結束後會刪除暫存副本。repo 的路徑要含 `/`，例如 `./beta`，否則會當成 remote 名稱。
- **私有 repo 用本機 checkout 當來源。** 容器沒有主機的 Git 登入資料。先在主機更新 checkout，再執行 `sync-target --repo ID <路徑>`。以本機路徑加入的 repo，每次同步都要指定來源。

## 日常、升級與退回

| 工作 | 命令 |
|---|---|
| 健康與診斷 | `"$ctl" health`、`"$ctl" doctor`、`"$ctl" logs --since 10m` |
| 停止、再次啟動 | `"$ctl" down`、`"$ctl" up --resume-fresh` |
| 升級 | `"$ctl" upgrade-runtime <新映像>` |
| 退回上一版 | `"$ctl" rollback-runtime`，會放棄升級後寫入的資料 |

升級會先排空、備份資料庫，再以新映像重建容器，檢查通過才恢復派工。退回需要舊映像，**確認新版穩定前不要刪除舊映像**。新版起不來時，先執行 `"$ctl" down --crash`，再執行 `"$ctl" rollback-runtime`。上一個容器的紀錄會留在 `$C/previous-container.log`。暫停、多 repo 維護與完整備份見[多 repo 操作手冊](../m7-multi-repo-upgrade.md)，其中 systemd 的步驟不適用，設定目錄是 `$C/config`。

## 調整資源與網路

在 `ctl.env` 加入 `THALA_MEMORY`、`THALA_PIDS_LIMIT` 或 `THALA_DOCKER_NETWORK`，再執行 `"$ctl" restart` 套用。重新執行 `ctl-env.py write` 會還原這個檔案。要讓主機上的其他程式讀取狀態，把 [monitor consumer](../monitor-consumer.md) 端點設在資料目錄下，例如 `$D/data/consumer/monitor.sock`。
