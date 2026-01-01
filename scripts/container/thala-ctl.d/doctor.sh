thala_ctl_doctor() {
  if [[ "${1:-}" == "--help" || "${1:-}" == "-h" ]]; then
    printf 'OK doctor：先 disk-guard，再 exec doctor、docker system df 與各路徑可用量\n'
    return 0
  fi
  if (($# > 0)); then
    thala_ctl_usage "doctor 不接受參數"
  fi
  local guard_status=0
  if thala_ctl_disk_guard_check; then
    :
  else
    guard_status=$?
    if (( guard_status != 4 )); then
      return "$guard_status"
    fi
    local path free line lines="" first=1
    while IFS= read -r path; do
      [[ -n "$path" ]] || continue
      if free="$(thala_disk_free_bytes "$path" 2>&1)"; then
        printf -v line '  path=%s avail=%s' "$path" "$free"
      else
        printf -v line '  path=%s avail=unknown' "$path"
      fi
      if (( first )); then
        lines="$line"
        first=0
      else
        lines+=$'\n'"$line"
      fi
    done < <(thala_ctl_disk_paths)
    printf '%s\n' "$lines"
    return 4
  fi
  local doctor_out="" status=0 df_out="" path free lines=""
  doctor_out="$(thala_ctl_exec_mapped doctor)" || status=$?
  if (( status != 0 )); then
    printf '%s\n' "$doctor_out"
    return "$status"
  fi
  df_out="$(docker system df 2>&1)" || { printf 'FAILED docker system df 失敗\n'; return 4; }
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
