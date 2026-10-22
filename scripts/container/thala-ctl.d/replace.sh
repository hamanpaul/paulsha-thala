#!/usr/bin/env bash
# WP12: callable standalone or sourced by WP4b's command dispatcher.
set -euo pipefail
thala_ctl_replace() {
  if [[ "${1:-}" == --help || "${1:-}" == -h ]]; then
    echo 'OK replace [run] --legacy fixture --legacy-root DIR [--dry-run] | resume --recover --legacy-root DIR | abort --legacy-root DIR | status'
    return 0
  fi
  if [[ -z "${THALA_HOST_ROOT:-}" ]]; then
    echo 'REFUSED 缺少 THALA_HOST_ROOT' >&2
    return 3
  fi
  local installer_path="$THALA_HOST_ROOT/bin/thala-installer"
  if [[ ! -x "$installer_path" ]]; then
    echo 'REFUSED 缺少與 image 同版本的 host thala-installer' >&2
    return 3
  fi
  export THALA_INSTALLER_STATE="${THALA_INSTALLER_STATE:-$THALA_HOST_ROOT/installer}"
  export THALA_CTL="${THALA_CTL:-${THALA_CTL_DIR:-$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)}/thala-ctl}"
  local installer_output installer_status=0 action="${1:-run}" arg dry_run=false
  for arg in "$@"; do [[ "$arg" != --dry-run ]] || dry_run=true; done
  case "${1:-}" in
    run|resume|abort|status) installer_output=$("$installer_path" "$@" 2>&1) || installer_status=$? ;;
    *) installer_output=$("$installer_path" run "$@" 2>&1) || installer_status=$? ;;
  esac
  case "$installer_status" in
    0)
      if [[ "$dry_run" == true ]]; then echo 'OK replacement dry-run 檢查完成'
      else
        case "$action" in
          status) echo 'OK replacement status 已讀取';;
          abort) echo 'OK replacement abort 已完成';;
          *) echo 'OK replacement 完成';;
        esac
      fi ;;
    2) echo 'FAILED installer 用法或 build flavor 不符' ;;
    3) echo 'REFUSED replacement 停止；請查看 journal' ;;
    *) echo 'FAILED installer 執行失敗；請查看 journal' ;;
  esac
  # Preserve installer diagnostics without introducing a second command verdict.
  while IFS= read -r line; do
    case "$line" in OK*|REFUSED*|FAILED*) printf '  %s\n' "$line";; *) printf '%s\n' "$line";; esac
  done <<< "$installer_output"
  return "$installer_status"
}
if [[ "${BASH_SOURCE[0]}" == "$0" ]]; then
  thala_ctl_replace "$@"
fi
