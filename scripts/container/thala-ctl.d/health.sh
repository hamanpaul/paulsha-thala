thala_ctl_health() {
  if [[ "${1:-}" == "--help" || "${1:-}" == "-h" ]]; then
    printf 'OK health：docker inspect 與容器內 thala health\n'
    return 0
  fi
  local inspect out="" status=0
  inspect="$(docker inspect --format '{{if .State.Health}}{{.State.Health.Status}}{{else}}none{{end}}' "$THALA_CONTAINER" 2>/dev/null || true)"
  if [[ -z "$inspect" ]]; then
    thala_ctl_failed "docker inspect 失敗"
  fi
  out="$(thala_ctl_exec_raw health "$@")" || status=$?
  if (( status >= 125 )); then
    thala_ctl_failed "docker exec health 失敗"
  fi
  if (( status == 1 )) || [[ "$inspect" == "unhealthy" ]]; then
    printf 'FAILED thala=%s inspect=%s\n%s\n' "$status" "$inspect" "$out"
    exit 4
  fi
  if (( status == 2 )); then
    printf 'REFUSED thala=2 inspect=%s\n%s\n' "$inspect" "$out"
    exit 3
  fi
  if (( status != 0 )) || [[ "$inspect" != "healthy" ]]; then
    printf 'FAILED thala=%s inspect=%s\n%s\n' "$status" "$inspect" "$out"
    exit 4
  fi
  thala_ctl_ok "thala=0 inspect=healthy"
}

thala_ctl_logs() {
  local since=""
  while (($# > 0)); do
    case "$1" in
      --help|-h)
        printf 'OK logs [--since D]\n'
        return 0
        ;;
      --since)
        shift
        since="${1:-}"
        [[ -n "$since" ]] || thala_ctl_usage "logs --since 需要時間"
        ;;
      *) thala_ctl_usage "logs 未知參數 $1" ;;
    esac
    shift
  done
  local out="" status=0
  if [[ -n "$since" ]]; then
    out="$(docker logs --since "$since" "$THALA_CONTAINER" 2>&1)" || status=$?
  else
    out="$(docker logs "$THALA_CONTAINER" 2>&1)" || status=$?
  fi
  if (( status != 0 )); then
    thala_ctl_failed "docker logs 失敗"
  fi
  printf 'OK logs\n%s\n' "$out"
}

thala_ctl_direct_health() {
  if [[ "${1:-}" == "--help" || "${1:-}" == "-h" ]]; then
    printf 'OK health：user unit 與 thala health\n'
    return 0
  fi
  local unit out="" status=0
  unit="$(thala_ctl_direct_systemctl is-active "$THALA_DIRECT_UNIT" 2>/dev/null)" || true
  [[ -n "$unit" ]] || unit=unknown
  out="$(thala_ctl_exec_raw health "$@" 2>&1)" || status=$?
  if (( status == 1 )) || [[ "$unit" != active ]]; then
    printf 'FAILED thala=%s unit=%s\n%s\n' "$status" "$unit" "$out"
    exit 4
  fi
  if (( status == 2 )); then
    printf 'REFUSED thala=2 unit=%s\n%s\n' "$unit" "$out"
    exit 3
  fi
  if (( status != 0 )); then
    printf 'FAILED thala=%s unit=%s\n%s\n' "$status" "$unit" "$out"
    exit 4
  fi
  printf 'OK thala=0 unit=active\n%s\n' "$out"
}

thala_ctl_direct_logs() {
  local since=""
  while (($# > 0)); do
    case "$1" in
      --help|-h) printf 'OK logs [--since D]\n'; return 0 ;;
      --since) shift; since="${1:-}"; [[ -n "$since" ]] || thala_ctl_usage "logs --since 需要時間" ;;
      *) thala_ctl_usage "logs 未知參數 $1" ;;
    esac
    shift
  done
  local out=""
  local -a args=(--user -u "$THALA_DIRECT_UNIT" --no-pager)
  [[ -z "$since" ]] || args+=(--since "$since")
  if thala_ctl_is_shared; then
    args=("$(thala_ctl_shared_name)"); [[ -z "$since" ]] || args+=(--since "$since")
    out="$(docker logs "${args[@]}" 2>&1)" || thala_ctl_failed "docker logs 失敗"
  else
    out="$(journalctl "${args[@]}" 2>&1)" || thala_ctl_failed "journalctl 失敗"
  fi
  printf 'OK logs\n%s\n' "$out"
}
