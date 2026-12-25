thala_ctl_down_drain() {
  local crash="$1"
  local drain_out="" drain_status=0
  opened=0
  drain_out="$(thala_ctl_exec_raw drain --reason down 2>&1)" || drain_status=$?
  if printf '%s\n' "$drain_out" | grep -q 'opened=true'; then
    opened=1
  fi
  if (( crash == 0 && drain_status != 0 )); then
    thala_ctl_refused "無法開啟 Drain；daemon 未就緒或 ReleaseSwitch 時只能 --crash"
  fi
  if (( crash == 0 )); then
    local status_out="" status_code=0
    status_out="$(thala_ctl_exec_raw drain status --json 2>&1)" || status_code=$?
    if (( status_code != 0 )); then
      if (( opened )); then
        thala_ctl_exec_raw drain --reopen --reason down >/dev/null || true
      fi
      thala_ctl_failed "無法讀取 drain status"
    fi
    local verdict
    verdict="$(printf '%s' "$status_out" | python3 -c '
import json, sys
raw = sys.stdin.read()
start = raw.find("{")
data = json.loads(raw[start:])
reasons = [g.get("reason") for g in data.get("gates", []) if g.get("closed_seq") is None]
if "release_switch" in reasons:
    print("release")
elif int(data.get("active_jobs", 0)) > 0 or int(data.get("pending_git_operations", 0)) > 0:
    print("busy")
else:
    print("clear")
')" || thala_ctl_failed "drain status 不是 JSON"
    if [[ "$verdict" == "release" || "$verdict" == "busy" ]]; then
      if (( opened )); then
        thala_ctl_exec_raw drain --reopen --reason down >/dev/null || true
      fi
      if [[ "$verdict" == "release" ]]; then
        thala_ctl_refused "ReleaseSwitch gate 開啟中"
      fi
      thala_ctl_refused "active jobs 或 pending git"
    fi
  fi
}

thala_ctl_down_body() {
  local crash=0
  while (($# > 0)); do
    case "$1" in
      --crash) crash=1 ;;
      *) thala_ctl_usage "down 未知參數 $1" ;;
    esac
    shift
  done
  local opened=0
  thala_ctl_down_drain "$crash"
  if ! docker stop -t 60 "$THALA_CONTAINER" >/dev/null 2>&1; then
    if (( opened )); then
      thala_ctl_exec_raw drain --reopen --reason down >/dev/null || true
    fi
    if (( crash )); then
      thala_ctl_failed "將以 C8-C 語意處理執行中 job；docker stop 失敗"
    fi
    thala_ctl_failed "docker stop 失敗"
  fi
  if (( crash )); then
    thala_ctl_ok "將以 C8-C 語意處理執行中 job"
  else
    thala_ctl_ok "container=${THALA_CONTAINER} stopped"
  fi
}

thala_ctl_down() {
  if [[ "${1:-}" == "--help" || "${1:-}" == "-h" ]]; then
    printf 'OK down [--crash]：先開 Drain，再檢查 active job，最後 docker stop\n'
    return 0
  fi
  thala_ctl_down_body "$@"
}

# 直接部署與容器共用 Drain 判定，再確認 user unit 的行程已退出。
thala_ctl_direct_down() {
  if [[ "${1:-}" == --help || "${1:-}" == -h ]]; then
    printf 'OK down [--crash]：先開 Drain，再檢查 active job，最後停止 unit\n'
    return 0
  fi
  local crash=0 opened=0
  while (($#)); do
    case "$1" in
      --crash) crash=1 ;;
      *) thala_ctl_usage "down 未知參數 $1" ;;
    esac
    shift
  done
  thala_ctl_down_drain "$crash"
  local timeout="${THALA_STOP_TIMEOUT_SECS:-120}" stop_deadline
  [[ "$timeout" =~ ^[0-9]+$ ]] || thala_ctl_timeout "停止 unit 逾時設定無效"
  stop_deadline=$((SECONDS + timeout))
  if (( crash )); then
    if ! thala_ctl_direct_systemctl_until kill -s KILL "$THALA_DIRECT_UNIT" >/dev/null 2>&1; then
      printf 'systemctl kill 失敗；繼續確認停止結果\n' >&2
    fi
  fi
  if ! thala_ctl_direct_systemctl_until stop "$THALA_DIRECT_UNIT" >/dev/null 2>&1 || ! thala_ctl_direct_wait_stopped; then
    if (( opened )); then thala_ctl_exec_raw drain --reopen --reason down >/dev/null || true; fi
    if (( crash )); then thala_ctl_timeout "將以 C8-C 語意處理執行中 job；停止 unit 失敗或逾時"; fi
    thala_ctl_timeout "停止 unit 失敗或逾時"
  fi
  if (( crash )); then thala_ctl_ok "將以 C8-C 語意處理執行中 job"; else thala_ctl_ok "unit=${THALA_DIRECT_UNIT} stopped"; fi
}
