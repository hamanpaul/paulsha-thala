thala_ctl_exec() {
  if [[ "${1:-}" == "--help" || "${1:-}" == "-h" ]]; then
    printf 'OK exec <thala 參數>：可執行 admin claims 與 submit --smoke --claim-id\n'
    return 0
  fi
  if (($# == 0)); then
    thala_ctl_usage "exec 需要 thala 參數"
  fi
  thala_ctl_exec_mapped "$@"
}

thala_ctl_exec_root() {
  if [[ "${1:-}" == "--help" || "${1:-}" == "-h" ]]; then
    printf 'OK exec-root：白名單 admin init-layout --repair 與 volume adopt\n'
    return 0
  fi
  local allowed=0
  if [[ "${1:-}" == "admin" && "${2:-}" == "init-layout" && "${3:-}" == "--repair" && $# -eq 3 ]]; then
    allowed=1
  fi
  if [[ "${1:-}" == "volume" && "${2:-}" == "adopt" ]]; then
    allowed=1
  fi
  if (( allowed == 0 )); then
    thala_ctl_refused "不在 exec-root 白名單"
  fi
  local out="" status=0
  out="$(docker exec --user root -e THALA_CONFIG=/etc/thala/daemon.json "$THALA_CONTAINER" thala "$@")" || status=$?
  if (( status >= 125 )); then
    thala_ctl_failed "docker exec 失敗"
  fi
  if (( status == 0 )); then
    printf 'OK\n%s\n' "$out"
    return 0
  fi
  if (( status == 3 )); then
    printf 'REFUSED\n%s\n' "$out"
    exit 3
  fi
  printf 'FAILED\n%s\n' "$out"
  exit "$status"
}
