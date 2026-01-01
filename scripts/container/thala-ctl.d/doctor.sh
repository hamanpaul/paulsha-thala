thala_ctl_doctor() {
  if [[ "${1:-}" == "--help" || "${1:-}" == "-h" ]]; then
    printf 'OK doctor：先 disk-guard，再 exec doctor、docker system df 與各路徑可用量\n'
    return 0
  fi
  if (($# > 0)); then
    thala_ctl_usage "doctor 不接受參數"
  fi
  thala_ctl_disk_guard_check
  local doctor_out="" status=0 df_out="" path free lines=""
  doctor_out="$(thala_ctl_exec_mapped doctor)" || status=$?
  if (( status != 0 )); then
    printf '%s\n' "$doctor_out"
    exit "$status"
  fi
  df_out="$(docker system df 2>&1)" || thala_ctl_failed "docker system df 失敗"
  while IFS= read -r path; do
    [[ -n "$path" ]] || continue
    free="$(thala_disk_free_bytes "$path")"
    lines+=$'\n'"path=${path} avail=${free}"
  done < <(thala_ctl_disk_paths)
  printf 'OK doctor\n%s\n%s%s\n' "$doctor_out" "$df_out" "$lines"
}

thala_ctl_reload() {
  if [[ "${1:-}" == "--help" || "${1:-}" == "-h" ]]; then
    printf 'OK reload：admin check-config 後送 SIGHUP\n'
    return 0
  fi
  if (($# > 0)); then
    thala_ctl_usage "reload 不接受參數"
  fi
  local out="" status=0
  out="$(thala_ctl_exec_mapped admin check-config)" || status=$?
  if (( status != 0 )); then
    printf '%s\n' "$out"
    exit "$status"
  fi
  docker kill -s HUP "$THALA_CONTAINER" >/dev/null || thala_ctl_failed "SIGHUP 失敗"
  thala_ctl_ok "reload"
}

thala_ctl_init_reset() {
  if [[ "${1:-}" == "--help" || "${1:-}" == "-h" ]]; then
    printf 'OK init-reset：送 SIGHUP，不檢查設定\n'
    return 0
  fi
  if (($# > 0)); then
    thala_ctl_usage "init-reset 不接受參數"
  fi
  docker kill -s HUP "$THALA_CONTAINER" >/dev/null || thala_ctl_failed "SIGHUP 失敗"
  thala_ctl_ok "init-reset"
}

thala_ctl_direct_doctor() {
  if [[ "${1:-}" == "--help" || "${1:-}" == "-h" ]]; then
    printf 'OK doctor：先 disk-guard，再檢查 thala、user unit 與各路徑可用量\n'
    return 0
  fi
  (($# == 0)) || thala_ctl_usage "doctor 不接受參數"
  thala_ctl_disk_guard_check
  local doctor_out="" status=0 unit_out path free lines=""
  doctor_out="$(thala_ctl_exec_mapped doctor)" || status=$?
  if (( status != 0 )); then
    printf '%s\n' "$doctor_out"
    exit "$status"
  fi
  unit_out="$(thala_ctl_direct_systemctl show "$THALA_DIRECT_UNIT" --property=ActiveState,SubState,NRestarts,MemoryCurrent,TasksCurrent 2>&1)" || thala_ctl_failed "systemctl show 失敗"
  while IFS= read -r path; do
    [[ -n "$path" ]] || continue
    free="$(thala_disk_free_bytes "$path")"
    lines+=$'\n'"path=${path} avail=${free}"
  done < <(thala_ctl_disk_paths)
  printf 'OK doctor\n%s\n%s%s\n' "$doctor_out" "$unit_out" "$lines"
}

thala_ctl_direct_reload() {
  if [[ "${1:-}" == "--help" || "${1:-}" == "-h" ]]; then
    printf 'OK reload：admin check-config 後送 SIGHUP\n'
    return 0
  fi
  (($# == 0)) || thala_ctl_usage "reload 不接受參數"
  local out="" status=0
  out="$(thala_ctl_exec_mapped admin check-config)" || status=$?
  if (( status != 0 )); then
    printf '%s\n' "$out"
    exit "$status"
  fi
  thala_ctl_direct_systemctl kill -s HUP --kill-whom=main "$THALA_DIRECT_UNIT" >/dev/null || thala_ctl_failed "SIGHUP 失敗"
  thala_ctl_ok "reload"
}

thala_ctl_direct_init_reset() {
  if [[ "${1:-}" == "--help" || "${1:-}" == "-h" ]]; then
    printf 'OK init-reset：送 SIGHUP，不檢查設定\n'
    return 0
  fi
  (($# == 0)) || thala_ctl_usage "init-reset 不接受參數"
  thala_ctl_direct_systemctl kill -s HUP --kill-whom=main "$THALA_DIRECT_UNIT" >/dev/null || thala_ctl_failed "SIGHUP 失敗"
  thala_ctl_ok "init-reset"
}
