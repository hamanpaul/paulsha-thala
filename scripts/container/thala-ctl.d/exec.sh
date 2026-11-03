thala_ctl_exec() {
  if [[ "${1:-}" == "--help" || "${1:-}" == "-h" ]]; then
    printf 'OK exec <thala 參數>：可執行 status --runtime、admin claims 與 submit --smoke --claim-id\n'
    return 0
  fi
  if (($# == 0)); then
    thala_ctl_usage "exec 需要 thala 參數"
  fi
  thala_ctl_exec_mapped "$@"
}

thala_ctl_exec_root() {
  if [[ "${1:-}" == "--help" || "${1:-}" == "-h" ]]; then
    printf 'OK exec-root：白名單 admin init-layout --repair、volume adopt 與 m5 gc-readback\n'
    return 0
  fi
  local allowed=0
  if [[ "${1:-}" == "admin" && "${2:-}" == "init-layout" && "${3:-}" == "--repair" && $# -eq 3 ]]; then
    allowed=1
  fi
  if [[ "${1:-}" == "volume" && "${2:-}" == "adopt" ]]; then
    allowed=1
  fi
  if [[ "${1:-}" == "m5" && "${2:-}" == "gc-readback" && $# -eq 2 ]]; then
    allowed=1
  fi
  if [[ "${1:-}" == "m5" && "${2:-}" == "uid-probe" && $# -eq 2 ]]; then
    allowed=1
  fi
  if (( allowed == 0 )); then
    thala_ctl_refused "不在 exec-root 白名單"
  fi
  local out="" status=0
  out="$(thala_ctl_exec_user root "$@" 2>&1)" || status=$?
  if (( status == 0 )); then
    printf 'OK thala 命令完成\n%s\n' "$out"
    return 0
  fi
  if (( status == 3 )); then
    printf 'REFUSED thala 命令拒絕\n%s\n' "$out"
    exit 3
  fi
  printf 'FAILED thala 或 Docker 命令失敗\n%s\n' "$out"
  if (( status == 2 || status == 5 )); then exit "$status"; fi
  exit 4
}
