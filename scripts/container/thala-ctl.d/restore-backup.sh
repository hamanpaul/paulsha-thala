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
    echo 'REFUSED 備份必須是 /state/backups 下的 sqlite 檔名' >&2; return 2
  fi
  running=$(docker inspect --format '{{.State.Running}}' "${THALA_CONTAINER:-thala-runtime}") || { echo 'FAILED 無法確認容器已停止' >&2; return 4; }
  if [[ "$running" != false ]]; then echo 'REFUSED 容器仍在執行；請先停止' >&2; return 3; fi
  if [[ -z "${THALA_IMAGE:-}" ]]; then echo 'REFUSED 缺少 THALA_IMAGE' >&2; return 3; fi
  # Only the state volume is mounted. No /releases/current edits and no promotion id.
  output=$(docker run --rm --network none --read-only --user thala-core \
    --mount "type=volume,src=${THALA_STATE_VOLUME:-thala-state},dst=/state" \
    -e THALA_CONFIG=/etc/thala/daemon.json -e USER="${USER:-operator}" --entrypoint /opt/thala/bin/thala \
    "$THALA_IMAGE" volume restore-backup "/state/backups/$backup" "${accept[@]}" 2>&1) || rc=$?
  case "$rc" in
    0) echo 'OK 備份已還原' ;;
    3) echo 'REFUSED 備份還原遭拒絕' >&2 ;;
    *) echo 'FAILED 備份還原失敗' >&2; rc=4 ;;
  esac
  printf '%s\n' "$output"
  return "$rc"
}
thala_ctl_direct_restore_backup() {
  if [[ "${1:-}" == --help || "${1:-}" == -h ]]; then
    echo 'OK restore-backup <備份檔名> [--accept-loss]：停止服務後還原備份'
    return 0
  fi
  local backup="${1:-}" accept=() state status=0 root state_dir output rc=0
  [[ $# -gt 0 ]] && shift
  if [[ "${1:-}" == --accept-loss ]]; then accept=(--accept-loss); shift; fi
  if [[ $# -ne 0 || ! "$backup" =~ ^[a-zA-Z0-9][a-zA-Z0-9._-]*\.sqlite$ ]]; then
    echo 'REFUSED 備份必須是 /state/backups 下的 sqlite 檔名' >&2; return 2
  fi
  state=$(thala_ctl_direct_systemctl is-active "$THALA_DIRECT_UNIT" 2>/dev/null) || status=$?
  case "$state:$status" in
    active:0|active:3|activating:0|activating:3|reloading:0|reloading:3|deactivating:0|deactivating:3) echo 'REFUSED 服務仍在執行；請先停止' >&2; return 3 ;;
    inactive:3|failed:3|inactive:0|failed:0) ;;
    *) echo 'FAILED 無法確認服務已停止' >&2; return 4 ;;
  esac
  if [[ ${THALA_RESTORE_PROGRAM_ROOT+x} ]]; then
    root="$THALA_RESTORE_PROGRAM_ROOT"
  else
    root=$(thala_ctl_config_value paths.program_root) || { echo 'FAILED 無法讀取程式根目錄' >&2; return 4; }
  fi
  if ! thala_ctl_is_shared && [[ "$root" != /* || ! -x "$root/bin/thala" || ! -f "$root/bin/thala" ]]; then
    echo 'REFUSED 還原程式根目錄無效' >&2; return 3
  fi
  state_dir=$(thala_ctl_config_value paths.state_dir) || { echo 'FAILED 無法讀取狀態目錄' >&2; return 4; }
  if thala_ctl_is_shared; then
    # 退回時指定的是舊 runtime，其餘使用 current。
    root="${THALA_RESTORE_PROGRAM_ROOT:-current/thala}"; root="${root%/thala}"
    output=$(thala_ctl_shared_run "${root##*/}" /opt/thala/bin/thala volume restore-backup "$state_dir/backups/$backup" "${accept[@]}" 2>&1) || rc=$?
  else
    output=$(env THALA_CONFIG="$THALA_DIRECT_CONFIG" THALA_RUN_DIR="$THALA_DIRECT_RUN_DIR" PATH="$root/bin:$PATH" LANG="${LANG:-C.UTF-8}" USER="${USER:-operator}" "$root/bin/thala" volume restore-backup "$state_dir/backups/$backup" "${accept[@]}" 2>&1) || rc=$?
  fi
  case "$rc" in
    0) echo 'OK 備份已還原' ;;
    3) echo 'REFUSED 備份還原遭拒絕' >&2 ;;
    *) echo 'FAILED 備份還原失敗' >&2; rc=4 ;;
  esac
  printf '%s\n' "$output"
  return "$rc"
}
if [[ "${BASH_SOURCE[0]}" == "$0" ]]; then
  [[ -z "${THALA_HOST_ENV:-}" ]] || . "$THALA_HOST_ENV"
  thala_ctl_restore_backup "$@"
fi
