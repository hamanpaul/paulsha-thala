# 量不到的路徑回傳 unknown。thala_disk_free_bytes 失敗時會在子 shell 內 exit 4，
# 若直接 command substitution 會被外層 set -e 吞掉，因此這裡先轉成判定值。
thala_ctl_disk_free_or_unknown() {
  local free=""
  if free="$(thala_disk_free_bytes "$1")" && [[ "$free" =~ ^[0-9]+$ ]]; then
    printf '%s\n' "$free"
  else
    printf 'unknown\n'
  fi
}

thala_ctl_disk_guard_check() {
  local critical hysteresis path free unknown="" low=0 recovered=1
  critical="$(thala_ctl_gib_bytes "${THALA_HOST_DISK_CRITICAL_GIB:-100}")" || thala_ctl_usage "磁碟門檻無效"
  hysteresis="$(thala_ctl_gib_bytes "${THALA_HOST_DISK_HYSTERESIS_GIB:-20}")" || thala_ctl_usage "磁碟滯後無效"
  local -a paths=()
  while IFS= read -r path; do
    [[ -n "$path" ]] && paths+=("$path")
  done < <(thala_ctl_disk_paths)
  for path in "${paths[@]+"${paths[@]}"}"; do
    free="$(thala_ctl_disk_free_or_unknown "$path")"
    if [[ "$free" == unknown ]]; then
      [[ -n "$unknown" ]] || unknown="$path"
      low=1
      recovered=0
      continue
    fi
    if (( free < critical )); then
      low=1
      recovered=0
    fi
    if (( free < critical + hysteresis )); then
      recovered=0
    fi
  done
  if [[ -n "$unknown" ]]; then
    if thala_ctl_container_running; then
      thala_ctl_exec_raw drain --reason host-disk >/dev/null || true
    fi
    thala_ctl_failed "無法取得路徑可用空間：$unknown"
  fi
  if (( low )); then
    if thala_ctl_container_running; then
      thala_ctl_exec_raw drain --reason host-disk >/dev/null || true
    fi
    thala_ctl_refused "host 磁碟低於門檻"
  fi
  if (( recovered )) && (( ${#paths[@]} > 0 )) && thala_ctl_container_running; then
    local status_out="" status=0
    status_out="$(thala_ctl_exec_raw drain status --json)" || status=$?
    if (( status == 0 )) && printf '%s' "$status_out" | python3 -c '
import json, sys
raw = sys.stdin.read()
start = raw.find("{")
if start < 0:
    raise SystemExit(1)
data = json.loads(raw[start:])
raise SystemExit(0 if any(g.get("reason") == "host_disk_low" and g.get("closed_seq") is None for g in data.get("gates", [])) else 1)
'; then
      thala_ctl_exec_raw drain --reopen --reason host-disk >/dev/null || thala_ctl_failed "無法關閉 HostDiskLow"
    fi
  fi
}

thala_ctl_disk_guard() {
  if [[ "${1:-}" == "--help" || "${1:-}" == "-h" ]]; then
    printf 'OK disk-guard：低於門檻開 HostDiskLow，回到門檻加滯後才關閉該 gate\n'
    return 0
  fi
  if (($# > 0)); then
    thala_ctl_usage "disk-guard 不接受參數"
  fi
  thala_ctl_disk_guard_check
  thala_ctl_ok "host 磁碟高於門檻"
}
