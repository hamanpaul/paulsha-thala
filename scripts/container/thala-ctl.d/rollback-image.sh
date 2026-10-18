#!/usr/bin/env bash
set -euo pipefail
thala_ctl_rollback_image() {
  if [[ "${1:-}" == --help || "${1:-}" == -h ]]; then
    echo 'OK rollback-image <tag> [--accept-loss] [--force]：drain、手動還原升級前備份、替換 image'
    return 0
  fi
  local image="${1:-}" accept=() force=false output rc=0 backup ctl running
  [[ $# -gt 0 ]] && shift
  while [[ $# -gt 0 ]]; do case "$1" in --accept-loss) accept=(--accept-loss);; --force) force=true;; *) echo 'REFUSED 未知旗標'; return 2;; esac; shift; done
  if [[ -z "$image" || "$image" == -* || -z "${THALA_HOST_ROOT:-}" || ! -f "$THALA_HOST_ROOT/image-upgrade.json" ]]; then echo 'REFUSED 需要 image tag 與升級前的 host 狀態檔'; return 3; fi
  backup=$(python3 - "$THALA_HOST_ROOT/image-upgrade.json" "$image" <<'PY'
import json, sys
state=json.load(open(sys.argv[1]))
if state['previous_image'] != sys.argv[2]: raise SystemExit(3)
print(state['backup'])
PY
  ) || { echo 'REFUSED 舊 image 與備份紀錄不符'; return 3; }
  ctl="${THALA_CTL:-$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)/thala-ctl}"
  running=$(docker inspect --format '{{.State.Running}}' "${THALA_CONTAINER:-thala-runtime}") || { echo 'FAILED 無法確認容器狀態'; return 4; }
  if [[ "$running" == true ]]; then
    if [[ "$force" == false ]]; then
      output=$("$ctl" exec drain --reason upgrade --wait --timeout "${THALA_DRAIN_TIMEOUT:-120}" 2>&1) || { rc=$?; echo 'REFUSED 排空未完成；未停止容器'; printf '%s\n' "$output"; return "$rc"; }
    fi
    docker stop -t 60 "${THALA_CONTAINER:-thala-runtime}" >/dev/null || { echo 'FAILED 停止容器失敗'; return 4; }
  elif [[ "$running" != false ]]; then echo 'REFUSED 容器狀態未知'; return 3; fi
  output=$(THALA_IMAGE="$image" bash "$(dirname "${BASH_SOURCE[0]}")/restore-backup.sh" "$backup" "${accept[@]}" 2>&1) || { rc=$?; echo 'REFUSED 還原未完成；保留已停止的容器'; printf '%s\n' "$output"; return "$rc"; }
  docker rm "${THALA_CONTAINER:-thala-runtime}" >/dev/null || { echo 'FAILED 移除已停止容器失敗'; return 4; }
  output=$(THALA_IMAGE="$image" "$ctl" up 2>&1) || { rc=$?; echo 'FAILED 舊 image 啟動失敗'; printf '%s\n' "$output"; return "$rc"; }
  if [[ "$force" == true ]]; then echo "OK image=$image；--force 以 C8-C 語意處理執行中 job"; else echo "OK image=$image"; fi
  printf '%s\n' "$output"
}
if [[ "${BASH_SOURCE[0]}" == "$0" ]]; then
  [[ -z "${THALA_HOST_ENV:-}" ]] || . "$THALA_HOST_ENV"
  thala_ctl_rollback_image "$@"
fi
