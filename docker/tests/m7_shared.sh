#!/usr/bin/env bash
# 單一帳號容器的實機流程：安裝、兩個 repo、同步、暫停、升級、停機讀取、退回與還原。
# 用法：m7_shared.sh <image> [升級用 image]。省略第二個時，以相同內容建立 Id 不同的 image。
# 只使用自己的暫存目錄與容器，結束時清除。
set -uo pipefail
old="${1:?需要 image}"; new="${2:-}"
repo="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
[[ "$(id -u)" != 0 ]] || { echo '請用一般帳號執行' >&2; exit 2; }
work="$(mktemp -d /tmp/thala-shared.XXXXXX)"; host="$work/host"; config="$host/config"; data="$work/data"; runtimes="$work/runtimes"
instance="ci-$$"; container="thala-$instance"; derived=""; broken="thala-shared-broken:$instance"; failed=0
cleanup() {
  docker rm -f "$container" >/dev/null 2>&1
  docker rmi "$broken" >/dev/null 2>&1
  [[ -z "$derived" ]] || docker rmi "$derived" >/dev/null 2>&1
  chmod -R u+w "$work" 2>/dev/null; rm -rf -- "$work"
}
trap cleanup EXIT
if [[ -z "$new" ]]; then
  derived="thala-shared-next:$instance"; new="$derived"
  printf 'FROM %s\nLABEL thala.test-next=1\n' "$old" | docker build -q -t "$derived" - >/dev/null || exit 1
fi

# 契約檢查會通過、但服務無法啟動的 image。
docker build -q -t "$broken" - >/dev/null <<DOCKERFILE || exit 1
FROM $old
RUN mv /opt/thala/bin/thala-daemon /opt/thala/bin/thala-daemon.real && \\
  printf '#!/bin/sh\\n[ "\$1" = --build-info ] || { echo unusable-version >&2; exit 1; }\\nexec /opt/thala/bin/thala-daemon.real "\$@"\\n' > /opt/thala/bin/thala-daemon && \\
  chmod 0555 /opt/thala/bin/thala-daemon
DOCKERFILE

out=""
expect() { # <退出碼> <說明> <命令...>
  local want="$1" name="$2" status=0
  shift 2
  out="$("$@" 2>&1)" || status=$?
  if [[ "$status" == "$want" ]]; then echo "ok $name"; return; fi
  echo "FAIL $name（退出碼 $status，預期 $want）"; printf '%s\n' "$out" | head -20; failed=1
}
check() { if "${@:2}"; then echo "ok $1"; else echo "FAIL $1"; printf '%s\n' "$out" | head -20; failed=1; fi; }
contains() { [[ "$out" == *"$1"* ]]; }
commit() { git -C "$1" -c user.name=test -c user.email=test@example.invalid commit -q --allow-empty -m "$2"; }
ctl() { "$repo/scripts/container/thala-ctl" "$@"; }
same_tip() { [[ "$(git -C "$work/beta" rev-parse main)" == "$(git -C "$data/git/team/beta" rev-parse main)" ]]; }
loaded() { # 等 daemon 與 Core 都載入 beta
  local _
  for _ in $(seq 1 20); do out="$(ctl repo list 2>&1)"; [[ "$out" == *'repo=team/beta target_branch=main 可派工=是'* ]] && return 0; sleep 1; done
  return 1
}

umask 077; mkdir -p "$config" "$data" "$runtimes"
for name in alpha beta; do git init -q -b main "$work/$name"; commit "$work/$name" one; done
docker run --rm --entrypoint python3 "$old" /usr/share/thala/generate-default-config.py /usr/share/thala/harness /dev/stdout \
  --repo-id alpha --managed-release --same-uid-root "$data" --same-uid-run /run/thala --program-prefix /opt > "$config/daemon.json" || exit 1
python3 -I "$repo/scripts/direct/ctl-env.py" write --container --instance "$instance" --config "$config/daemon.json" --runtimes-dir "$runtimes" || exit 1
export THALA_HOST_ENV="$host/ctl.env" THALA_HOST_DISK_CRITICAL_GIB="${THALA_HOST_DISK_CRITICAL_GIB:-1}" THALA_HOST_DISK_HYSTERESIS_GIB=0

THALA_IMAGE="$old" expect 0 '主機與映像檢查' ctl preflight
THALA_IMAGE="$old" expect 0 '首次安裝' ctl up --fresh
(( failed == 0 )) || exit 1
expect 0 '種入第一個 repo' ctl seed-repo "$work/alpha"
expect 0 '重新載入' ctl reload
# shellcheck disable=SC2016
expect 0 '一般帳號且沒有 capability' docker exec "$container" sh -c \
  '[ "$(id -u)" != 0 ] && ! grep -E "^Cap(Eff|Prm|Bnd|Amb):" /proc/self/status | grep -v 0000000000000000'
# shellcheck disable=SC2016
expect 0 '容器看不到 ctl.env 與操作紀錄' docker exec "$container" sh -c '[ ! -e "$1/ctl.env" ] && [ ! -e "$1/audit" ]' sh "$host"
expect 0 '健康檢查' ctl health
expect 0 '嚴格診斷' ctl exec doctor --strict
expect 0 '加入主機上的第二個 repo' ctl repo add --repo team/beta --target-branch main "$work/beta"
check '兩個 repo 都可派工' loaded
commit "$work/beta" two
expect 0 '同步主機上的來源' ctl sync-target --repo team/beta "$work/beta"
check '目標分支已快轉' same_tip
expect 0 '暫停' ctl pause --repo team/beta --reason 測試 --wait
expect 0 '恢復' ctl resume --repo team/beta
expect 0 '讀取紀錄' ctl logs --since 10m
mv "$data/git/team/beta/.git" "$work/beta-git"
damaged() { # beta 損壞時 alpha 仍可派工
  local _
  for _ in $(seq 1 20); do out="$(ctl repo list 2>&1)"; [[ "$out" == *'repo=alpha '*'可派工=是'* && "$out" != *'repo=team/beta target_branch=main 可派工=是'* ]] && return 0; sleep 1; done
  return 1
}
check '一個 repo 損壞不影響另一個' damaged
mv "$work/beta-git" "$data/git/team/beta/.git"
check '修復後恢復派工' loaded
expect 0 '讀取資料識別' ctl volume-key; key="$out"
expect 0 '取消登記' ctl repo remove --repo team/beta
removed() { local _; for _ in $(seq 1 20); do out="$(ctl repo list 2>&1)"; [[ "$out" == *repo=alpha* && "$out" != *team/beta* ]] && return 0; sleep 1; done; return 1; }
check '取消登記已載入' removed
started="$(docker inspect --format '{{.State.StartedAt}}' "$container")"
expect 0 '沿用原 checkout 重新加入' ctl repo add --repo team/beta --target-branch main "$data/git/team/beta"
check '重新加入後可派工' loaded
check '增減 repo 沒有重啟容器' [ "$started" = "$(docker inspect --format '{{.State.StartedAt}}' "$container")" ]
expect 0 '升級' ctl upgrade-runtime "$new"
check '升級後 beta 仍可派工' loaded
expect 0 '停止升級後的版本' ctl down
expect 0 '停止後仍可查詢' ctl exec status --json
expect 3 '停止後不可加入 repo' ctl repo add --repo other "$work/beta"
expect 0 '再次啟動' ctl up --resume-fresh
expect 0 '重新啟動' ctl restart
expect 0 '退回' ctl rollback-runtime
check '退回後 beta 仍可派工' loaded
THALA_HEALTH_TIMEOUT_SECS=15 expect 4 '升級到無法啟動的版本會失敗' ctl upgrade-runtime "$broken"
expect 0 '停止無法啟動的版本' ctl down --crash
expect 0 '從無法啟動的版本退回' ctl rollback-runtime
check '退回後兩個 repo 仍可派工' loaded
check '升級紀錄不在掛進容器的目錄' [ -z "$(find "$config" -name 'runtime-upgrade*')" ]
check '保留無法啟動時的紀錄' grep -q unusable-version "$host/previous-container.log"
expect 0 '資料識別' ctl volume-key; check '資料識別不變' [ "$out" = "$key" ]
backup="$(basename -- "$(find "$data/state/backups" -name 'runtime-upgrade-*.sqlite' | head -1)")"
expect 3 '執行中拒絕還原' ctl restore-backup "$backup" --accept-loss
expect 0 '停止' ctl down
expect 0 '還原備份' ctl restore-backup "$backup" --accept-loss
expect 0 '還原後啟動' ctl up --resume-fresh
expect 0 '還原後嚴格診斷' ctl exec doctor --strict
docker rm -f "$container" >/dev/null; docker create --name "$container" "$old" >/dev/null
expect 4 '不動用同名的其他容器' ctl up --resume-fresh
expect 0 '其他容器仍在' docker inspect "$container"
out="$(find "$data" "$host" ! -user "$(id -u)"; find "$data" -maxdepth 1 -name '.inbox-*')"
check '檔案都屬於部署帳號且沒有殘留的收件暫存' [ -z "$out" ]
exit "$failed"
