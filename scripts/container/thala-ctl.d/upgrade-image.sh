#!/usr/bin/env bash
set -euo pipefail
thala_ctl_upgrade_image() {
  if [[ "${1:-}" == --help || "${1:-}" == -h ]]; then
    echo 'OK upgrade-image <tag> [--force]：drain、備份、替換 image，保留回退資訊'
    return 0
  fi
  local image="${1:-}" force=false previous backup output rc=0 ctl directory
  [[ $# -gt 0 ]] && shift
  if [[ "${1:-}" == --force ]]; then force=true; shift; fi
  if [[ $# -ne 0 || -z "$image" || "$image" == -* || -z "${THALA_HOST_ROOT:-}" ]]; then
    echo 'REFUSED 需要 image tag 與 THALA_HOST_ROOT' >&2; return 2
  fi
  ctl="${THALA_CTL:-$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)/thala-ctl}"
  output=$("$ctl" disk-guard 2>&1) || { rc=$?; echo 'REFUSED host 磁碟檢查未通過'; printf '%s\n' "$output"; return "$rc"; }
  output=$(THALA_IMAGE="$image" "$ctl" preflight 2>&1) || { rc=$?; echo 'REFUSED 新 image preflight 未通過'; printf '%s\n' "$output"; return "$rc"; }
  previous=$(docker inspect --format '{{.Config.Image}}' "${THALA_CONTAINER:-thala-runtime}") || { echo 'FAILED 無法讀取前一 image'; return 4; }
  if [[ "$force" == false ]]; then
    output=$("$ctl" exec drain --reason upgrade --wait --timeout "${THALA_DRAIN_TIMEOUT:-120}" 2>&1) || { rc=$?; echo 'REFUSED 排空未完成；未停止容器'; printf '%s\n' "$output"; return "$rc"; }
  fi
  backup="image-upgrade-$(date -u +%Y%m%dT%H%M%S)-${RANDOM}.sqlite"
  output=$(docker exec --user thala-core -e THALA_CONFIG=/etc/thala/daemon.json \
    "${THALA_CONTAINER:-thala-runtime}" /releases/current/thala-core --backup-to "/state/backups/$backup" 2>&1) || { echo 'FAILED 升級前備份失敗；未停止容器'; printf '%s\n' "$output"; return 4; }
  directory="$THALA_HOST_ROOT"
  mkdir -p "$directory"
  python3 - "$directory/image-upgrade.json" "$previous" "$image" "$backup" "$force" <<'PY'
import json, os, sys, tempfile
path, previous, image, backup, force = sys.argv[1:]
fd, temporary = tempfile.mkstemp(prefix='.image-upgrade-', dir=os.path.dirname(path))
with os.fdopen(fd, 'w') as target:
    json.dump(dict(previous_image=previous, image=image, backup=backup, force=force == 'true'), target)
    target.flush(); os.fsync(target.fileno())
os.replace(temporary, path)
fd = os.open(os.path.dirname(path), os.O_RDONLY); os.fsync(fd); os.close(fd)
PY
  docker stop -t 60 "${THALA_CONTAINER:-thala-runtime}" >/dev/null || { echo 'FAILED 停止容器失敗'; return 4; }
  docker rm "${THALA_CONTAINER:-thala-runtime}" >/dev/null || { echo 'FAILED 移除已停止容器失敗'; return 4; }
  output=$(THALA_IMAGE="$image" "$ctl" up 2>&1) || { rc=$?; echo "FAILED 新 image 啟動失敗；備份=$backup"; printf '%s\n' "$output"; return "$rc"; }
  if [[ "$force" == true ]]; then echo "OK image=$image；--force 以 C8-C 語意處理執行中 job；備份=$backup"; else echo "OK image=$image；備份=$backup"; fi
  printf '%s\n' "$output"
}
if [[ "${BASH_SOURCE[0]}" == "$0" ]]; then
  [[ -z "${THALA_HOST_ENV:-}" ]] || . "$THALA_HOST_ENV"
  thala_ctl_upgrade_image "$@"
fi
