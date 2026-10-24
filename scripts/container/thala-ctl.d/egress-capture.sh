# M5 host 外連紀錄（規格 §9.3 第 1、5 點、SP5）。
# 由 WP8（m5-isolation-egress）交付。
# thala-ctl m5 egress-capture start|stop|status。
# 事件轉換屬 WP8-11；這裡只把擷取行程的 stdout 附加到 session jsonl。
# 不寫 payload（tcpdump 不用 -w／-A／-X），也不改容器 capability。

thala_ctl_egress_capture_help() {
  cat <<'EOF'
OK thala-ctl m5 egress-capture start|stop|status
子命令：
  start   啟動 host 端 conntrack 與 tcpdump 封包擷取
  stop    優雅終止外連擷取並確認無殘留程序
  status  查詢外連擷取狀態、活躍 session 與最近 60 秒事件/SNI 摘要
EOF
}

thala_ctl_egress_capture() {
  local sub="${1:-}"
  shift || true

  case "$sub" in
    help|-h|--help)
      thala_ctl_egress_capture_help
      return 0
      ;;
    start)
      thala_ctl_egress_capture_start "$@"
      ;;
    stop)
      thala_ctl_egress_capture_stop "$@"
      ;;
    status)
      thala_ctl_egress_capture_status "$@"
      ;;
    "")
      thala_ctl_usage "egress-capture 需要 start|stop|status"
      ;;
    *)
      thala_ctl_usage "未知 egress-capture 子命令：$sub"
      ;;
  esac
}

# root 擷取行程對一般使用者 kill -0 會 EPERM；用 /proc 判斷是否還在。
thala_ctl_egress_pid_alive() {
  local pid="$1"
  [[ "$pid" =~ ^[1-9][0-9]*$ ]] || return 1
  [[ -d "/proc/$pid" ]]
}

thala_ctl_egress_capture_signal() {
  local sig="$1" pid="$2"
  [[ "$pid" =~ ^[1-9][0-9]*$ ]] || return 0
  # setsid 之後 pid 就是程序群組。sudo -n 避免停在密碼提示。
  sudo -n kill "-$sig" -- "-$pid" 2>/dev/null \
    || sudo -n kill "-$sig" -- "$pid" 2>/dev/null \
    || true
}

thala_ctl_egress_capture_check_tools() {
  local -a missing=()
  if ! command -v conntrack >/dev/null 2>&1; then
    missing+=("conntrack (conntrack-tools)")
  fi
  if ! command -v tcpdump >/dev/null 2>&1; then
    missing+=("tcpdump")
  fi
  if ! command -v setsid >/dev/null 2>&1; then
    missing+=("setsid (util-linux)")
  fi
  if ! sudo -n true >/dev/null 2>&1; then
    missing+=("sudo")
  fi

  if ((${#missing[@]} > 0)); then
    printf '缺少必要外連擷取工具或權限：%s\n' "${missing[*]}" >&2
    printf '提示：請在 host 執行 apt install conntrack tcpdump 並確認免密 sudo（sudo -n true）\n' >&2
    thala_ctl_failed "缺少必要工具或 sudo 權限"
  fi
}

# 啟動失敗時清掉已拉起的行程與尚未交付的 jsonl。
thala_ctl_egress_capture_abort() {
  local jsonl="$1"
  shift
  local pid
  for pid in "$@"; do
    thala_ctl_egress_capture_signal TERM "$pid"
    thala_ctl_egress_capture_signal KILL "$pid"
  done
  rm -f -- "$jsonl"
}

# 在新 session 啟動一條擷取並印出 pid。標準輸入接 /dev/null，輸出只附加到 jsonl。
# 父 setsid 立刻結束，所以 thala-ctl 的命令替換不會等擷取結束。
thala_ctl_egress_capture_spawn() {
  local jsonl="$1" token="$2"
  shift 2
  local pid_file="$jsonl.$token.pid" pid="" i=0
  rm -f -- "$pid_file"
  if ! THALA_EGRESS_JSONL="$jsonl" setsid -f bash -c \
    'printf "%s\n" "$$" >"$1"; shift; exec "$@" >>"$THALA_EGRESS_JSONL" 2>&1 </dev/null' \
    _ "$pid_file" "$@" \
    </dev/null >/dev/null 2>&1; then
    rm -f -- "$pid_file"
    return 1
  fi
  while ((i < 50)); do
    if [[ -s "$pid_file" ]]; then
      pid="$(<"$pid_file")"
      pid="${pid//[[:space:]]/}"
      break
    fi
    sleep 0.05
    i=$((i + 1))
  done
  rm -f -- "$pid_file"
  if [[ ! "$pid" =~ ^[1-9][0-9]*$ ]] || [[ ! -d "/proc/$pid" ]]; then
    return 1
  fi
  printf '%s\n' "$pid"
}

thala_ctl_egress_capture_start() {
  thala_ctl_require THALA_HOST_ROOT
  thala_ctl_egress_capture_check_tools

  local egress_dir="$THALA_HOST_ROOT/audit/egress"
  local state_file="$egress_dir/.state"
  mkdir -p -- "$egress_dir"

  if [[ -f "$state_file" ]]; then
    local existing_session="" existing_pids="" pid any=0
    existing_session="$(grep -E '^session=' "$state_file" | head -n 1 | cut -d= -f2- || true)"
    existing_pids="$(grep -E '^pids=' "$state_file" | head -n 1 | cut -d= -f2- || true)"
    for pid in $existing_pids; do
      if thala_ctl_egress_pid_alive "$pid"; then
        any=1
        break
      fi
    done
    if [[ "$any" -eq 1 ]]; then
      thala_ctl_ok "egress-capture 已在執行中 session=${existing_session}"
      return 0
    fi
    rm -f -- "$state_file"
  fi

  local count="" seq session
  count="$(find "$egress_dir" -maxdepth 1 -name '*.jsonl' 2>/dev/null | wc -l || true)"
  count="${count//[[:space:]]/}"
  seq=$((${count:-0} + 1))
  printf -v session '%s-%04d' "$(date -u +%Y%m%d%H%M%S)" "$seq"

  local jsonl_file="$egress_dir/${session}.jsonl"
  : >"$jsonl_file"
  chmod 0600 -- "$jsonl_file" || thala_ctl_failed "無法設定外連紀錄權限"

  local conntrack_ver="" tcpdump_ver="" kernel_ver=""
  conntrack_ver="$(conntrack --version 2>&1 | head -n 1 || true)"
  tcpdump_ver="$(tcpdump --version 2>&1 | head -n 1 || true)"
  kernel_ver="$(uname -r 2>/dev/null || true)"

  # docker0：只要 TLS ClientHello（0x16 / 0x01）與 TCP／UDP 53。eth0：dockerd 上游 DNS。
  local docker0_bpf='(tcp port 443 and tcp[((tcp[12] & 0xf0) >> 2)] = 0x16 and tcp[((tcp[12] & 0xf0) >> 2) + 5] = 0x01) or tcp port 53 or udp port 53'
  local eth0_bpf='port 53'
  local -a started_pids=()
  local pid=""

  if ! pid="$(thala_ctl_egress_capture_spawn "$jsonl_file" conntrack \
    sudo -n conntrack -E -e NEW,DESTROY)"; then
    thala_ctl_egress_capture_abort "$jsonl_file" "${started_pids[@]}"
    thala_ctl_failed "無法啟動 conntrack 擷取"
  fi
  started_pids+=("$pid")

  if ! pid="$(thala_ctl_egress_capture_spawn "$jsonl_file" docker0 \
    sudo -n tcpdump -l -n -i docker0 "$docker0_bpf")"; then
    thala_ctl_egress_capture_abort "$jsonl_file" "${started_pids[@]}"
    thala_ctl_failed "無法啟動 docker0 擷取"
  fi
  started_pids+=("$pid")

  if ! pid="$(thala_ctl_egress_capture_spawn "$jsonl_file" eth0 \
    sudo -n tcpdump -l -n -i eth0 "$eth0_bpf")"; then
    thala_ctl_egress_capture_abort "$jsonl_file" "${started_pids[@]}"
    thala_ctl_failed "無法啟動 eth0 擷取"
  fi
  started_pids+=("$pid")

  local state_tmp="$egress_dir/.state.new"
  {
    printf 'version: %s; %s; Linux %s\n' \
      "${conntrack_ver:-conntrack unknown}" \
      "${tcpdump_ver:-tcpdump unknown}" \
      "${kernel_ver:-unknown}"
    printf 'session=%s\n' "$session"
    printf 'pids=%s\n' "${started_pids[*]}"
    printf 'started_unix=%s\n' "$(date +%s)"
  } >"$state_tmp"
  chmod 0600 -- "$state_tmp" || {
    rm -f -- "$state_tmp"
    thala_ctl_egress_capture_abort "$jsonl_file" "${started_pids[@]}"
    thala_ctl_failed "無法設定外連紀錄權限"
  }
  mv -f -- "$state_tmp" "$state_file"

  thala_ctl_ok "egress-capture 已啟動 session=${session}"
}

thala_ctl_egress_capture_stop() {
  thala_ctl_require THALA_HOST_ROOT

  local egress_dir="$THALA_HOST_ROOT/audit/egress"
  local state_file="$egress_dir/.state"
  if [[ ! -f "$state_file" ]]; then
    thala_ctl_ok "egress-capture 未在執行中"
    return 0
  fi

  local session="" pids="" pid i=0 alive=0
  session="$(grep -E '^session=' "$state_file" | head -n 1 | cut -d= -f2- || true)"
  pids="$(grep -E '^pids=' "$state_file" | head -n 1 | cut -d= -f2- || true)"

  for pid in $pids; do
    thala_ctl_egress_capture_signal TERM "$pid"
  done

  while ((i < 30)); do
    alive=0
    for pid in $pids; do
      if thala_ctl_egress_pid_alive "$pid"; then
        alive=1
        break
      fi
    done
    [[ "$alive" -eq 0 ]] && break
    sleep 0.1
    i=$((i + 1))
  done

  for pid in $pids; do
    if thala_ctl_egress_pid_alive "$pid"; then
      thala_ctl_egress_capture_signal KILL "$pid"
    fi
  done
  sleep 0.1
  for pid in $pids; do
    if thala_ctl_egress_pid_alive "$pid"; then
      printf '外連擷取程序停止後仍在執行：%s\n' "$pid" >&2
      thala_ctl_failed "外連擷取程序停止後仍有殘留"
    fi
  done

  rm -f -- "$state_file"
  thala_ctl_ok "egress-capture 已停止 session=${session:-none}"
}

thala_ctl_egress_capture_status() {
  thala_ctl_require THALA_HOST_ROOT

  local egress_dir="$THALA_HOST_ROOT/audit/egress"
  local state_file="$egress_dir/.state"
  local session="none" running=false pids="" pid

  if [[ -f "$state_file" ]]; then
    session="$(grep -E '^session=' "$state_file" | head -n 1 | cut -d= -f2- || true)"
    pids="$(grep -E '^pids=' "$state_file" | head -n 1 | cut -d= -f2- || true)"
    [[ -n "$session" ]] || session="none"
    for pid in $pids; do
      if thala_ctl_egress_pid_alive "$pid"; then
        running=true
        break
      fi
    done
  fi

  local jsonl_file="$egress_dir/${session}.jsonl"
  local events_last_60s=0 sni_last_60s=0
  if [[ -f "$jsonl_file" && -s "$jsonl_file" ]]; then
    if ! command -v python3 >/dev/null 2>&1; then
      printf '缺少 python3，無法統計最近 60 秒外連事件\n' >&2
      thala_ctl_failed "缺少 python3"
    fi
    read -r events_last_60s sni_last_60s < <(python3 - "$jsonl_file" <<'PY'
import sys, json, time

jsonl_path = sys.argv[1]
now_ms = int(time.time() * 1000)
threshold_ms = now_ms - 60000
total_events = 0
total_sni = 0
try:
    with open(jsonl_path, "r", encoding="utf-8") as handle:
        for line in handle:
            line = line.strip()
            if not line:
                continue
            try:
                rec = json.loads(line)
            except Exception:
                continue
            if not isinstance(rec, dict):
                continue
            observed = rec.get("observed_unix_ms")
            if isinstance(observed, bool) or not isinstance(observed, (int, float)):
                continue
            if observed < threshold_ms:
                continue
            total_events += 1
            sni = rec.get("sni")
            if isinstance(sni, str) and sni:
                total_sni += 1
except Exception:
    pass
print(f"{total_events} {total_sni}")
PY
)
  fi

  thala_ctl_ok "session=${session} running=${running} events_last_60s=${events_last_60s:-0} sni_last_60s=${sni_last_60s:-0}"
}
