#!/usr/bin/env bash
# WP11: standalone entry and WP4b dispatcher function.
set -euo pipefail
thala_ctl_restore_backup() {
  if [[ "${1:-}" == --help || "${1:-}" == -h ]]; then
    echo 'OK restore-backup <備份檔名> [--accept-loss]：災難恢復：停止容器後以 Core UID 還原，不得接續同凍結'
    return 0
  fi
  local backup="${1:-}" accept=() running output rc=0
  [[ $# -gt 0 ]] && shift
  if [[ "${1:-}" == --accept-loss ]]; then accept=(--accept-loss); shift; fi
  if [[ $# -ne 0 || ! "$backup" =~ ^[a-zA-Z0-9][a-zA-Z0-9._-]*\.sqlite$ ]]; then
    echo 'FAILED 備份檔名不合法；必須是 /state/backups 下的 sqlite 檔名'; return 2
  fi
  running=$(docker inspect --format '{{.State.Running}}' "${THALA_CONTAINER:-thala-runtime}") || { echo 'FAILED 無法確認容器已停止'; return 4; }
  if [[ "$running" != false ]]; then echo 'REFUSED 容器仍在執行；請先停止'; return 3; fi
  if [[ -z "${THALA_IMAGE:-}" ]]; then echo 'REFUSED 缺少 THALA_IMAGE；請先設定後再還原'; return 3; fi
  # Only the state volume is mounted. No /releases/current edits and no promotion id.
  output=$(docker run --rm --network none --read-only --user thala-core \
    --mount "type=volume,src=${THALA_STATE_VOLUME:-thala-state},dst=/state" \
    -e THALA_CONFIG=/etc/thala/daemon.json -e USER="${USER:-operator}" --entrypoint /opt/thala/bin/thala \
    "$THALA_IMAGE" volume restore-backup "/state/backups/$backup" "${accept[@]}" 2>&1) || rc=$?
  case "$rc" in
    0) echo 'OK 備份已還原' ;;
    3) echo 'REFUSED 備份還原遭拒絕' ;;
    *) echo "FAILED 備份還原失敗（docker run 退出碼 $rc）"; rc=4 ;;
  esac
  printf '%s\n' "$output"
  return "$rc"
}
if [[ "${BASH_SOURCE[0]}" == "$0" ]]; then
  [[ -z "${THALA_HOST_ENV:-}" ]] || . "$THALA_HOST_ENV"
  thala_ctl_restore_backup "$@"
fi
