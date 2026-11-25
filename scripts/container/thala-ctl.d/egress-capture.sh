# M5 host 外連紀錄（規格 §9.3 第 1、5 點、SP5）。
# 由 WP8（m5-isolation-egress）交付。
# thala-ctl m5 egress-capture start|stop|status|transform。
# 事件轉換屬 WP8-11：將擷取工具文字輸出轉換為 EgressHostEventRecord JSONL。
# 不寫 payload，也不改容器 capability。

thala_ctl_egress_capture_help() {
  cat <<'EOF'
OK thala-ctl m5 egress-capture start|stop|status|transform|chain-resume
子命令：
  start      啟動 host 端 conntrack 與 tshark（TLS SNI／DNS）擷取
  stop       優雅終止外連擷取並確認無殘留程序
  status     查詢外連擷取狀態、活躍 session 與最近 60 秒事件/SNI 摘要
  transform  將 conntrack/tcpdump 文字輸出轉換為 EgressHostEventRecord JSONL
  chain-resume  升級／回滾封存舊 session 後，為新容器啟動新 session 並寫入串接紀錄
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
    transform)
      thala_ctl_egress_capture_transform "$@"
      ;;
    chain-resume)
      thala_ctl_egress_capture_chain_resume "$@"
      ;;
    "")
      thala_ctl_usage "egress-capture 需要 start|stop|status|transform|chain-resume"
      ;;
    *)
      thala_ctl_usage "未知 egress-capture 子命令：$sub"
      ;;
  esac
}

# Receipt is host evidence only; no DB or wire changes.
thala_ctl_egress_integrity() {
  local action="$1" jsonl="$2" id="" addr="" active=""
  shift 2
  # R101-F15：即時身分檢查（會寫回收據）只屬於 .state 指向的 active session。已封存的 session（含串接
  # 後的舊 session）一律用不改寫收據的 verify，否則新容器身分會把它永久標成 identity changed。
  if [[ -f "${jsonl%/*}/.state" ]]; then
    active="$(grep -E '^session=' "${jsonl%/*}/.state" | head -n 1 | cut -d= -f2- || true)"
  fi
  if [[ "$action" == check && ( -z "$active" || "$active" != "$(basename -- "$jsonl" .jsonl)" ) ]]; then
    python3 "$(dirname "${BASH_SOURCE[0]}")/capture-integrity.py" verify "$jsonl"
    return $?
  fi
  id="$(docker inspect --format '{{.Id}}' "$THALA_CONTAINER" 2>/dev/null)" || id=unavailable
  addr="$(thala_ctl_egress_capture_container_addr)" || addr=unavailable
  python3 "$(dirname "${BASH_SOURCE[0]}")/capture-integrity.py" "$action" "$jsonl" "$id" "$addr" "$@"
}

# root 擷取行程對一般使用者 kill -0 會 EPERM；用 /proc 判斷是否還在。
thala_ctl_egress_pid_alive() {
  local pid="$1" stat=""
  [[ "$pid" =~ ^[1-9][0-9]*$ ]] || return 1
  IFS= read -r stat 2>/dev/null <"/proc/$pid/stat" || return 1
  stat="${stat##*) }"
  [[ "$stat" != Z\ * && "$stat" != X\ * ]]
}

# 兩個來源都是必要證據。沿用既有 stderr 保存失效紀錄，不增加事件或 stdin 契約。
# 已停止的 session 沒有 .state，仍必須保留兩份空 stderr 才能用於判定。
thala_ctl_egress_capture_complete() {
  local jsonl="$1" session="$2" state_file="${1%/*}/.state"
  local active="" pids="" index source stderr incomplete=0
  local -a capture_pids=()
  if [[ -f "$state_file" ]]; then
    active="$(grep -E '^session=' "$state_file" | head -n 1 | cut -d= -f2- || true)"
    if [[ "$active" == "$session" ]]; then
      # IPv6 在 session 期間才出現也必須留下失效紀錄，stop 後仍判 NoHostEvidence。
      if [[ ! -f "$jsonl.docker0.stderr" ]] \
          || ! thala_ctl_egress_capture_ipv4_only 2>>"$jsonl.docker0.stderr"; then
        incomplete=1
      fi
      pids="$(grep -E '^pids=' "$state_file" | head -n 1 | cut -d= -f2- || true)"
      read -r -a capture_pids <<<"$pids"
      for index in 0 1; do
        source=conntrack
        [[ "$index" -eq 0 ]] || source=docker0
        if ! thala_ctl_egress_pid_alive "${capture_pids[$index]:-}"; then
          printf 'capture pipeline is not running\n' >>"$jsonl.$source.stderr" || return 1
          incomplete=1
        fi
      done
      if [[ "${#capture_pids[@]}" -ne 2 ]]; then
        printf 'capture pipeline PID list is incomplete\n' >>"$jsonl.conntrack.stderr" || return 1
        incomplete=1
      fi
    fi
  fi
  for source in conntrack docker0; do
    stderr="$jsonl.$source.stderr"
    [[ -f "$stderr" && -r "$stderr" && ! -s "$stderr" ]] || incomplete=1
    [[ ! -e "$stderr.pending" ]] || incomplete=1
  done
  thala_ctl_egress_integrity check "$jsonl" || incomplete=1
  [[ "$incomplete" -eq 0 ]]
}

thala_ctl_egress_capture_signal() {
  local sig="$1" pid="$2"
  [[ "$pid" =~ ^[1-9][0-9]*$ ]] || return 0
  # setsid 之後 pid 就是程序群組。sudo -n 避免停在密碼提示。
  sudo -n kill "-$sig" -- "-$pid" 2>/dev/null \
    || sudo -n kill "-$sig" -- "$pid" 2>/dev/null \
    || true
}

# finding #10 owner 裁決：目前只擷取 IPv4；任一網路可見 IPv6 目標時拒絕部分證據。
# 沿用 stderr 完整性契約，不新增 session／事件欄位；無法確認也不得當作沒有 IPv6。
thala_ctl_egress_capture_ipv4_only() {
  local addr6=""
  if ! addr6="$(docker inspect --format '{{range .NetworkSettings.Networks}}{{.GlobalIPv6Address}}{{end}}' "$THALA_CONTAINER" 2>/dev/null)"; then
    printf '無法確認目標容器 IPv6 位址，拒絕不完整擷取\n' >&2
    return 1
  fi
  if [[ -n "$addr6" ]]; then
    printf '目標容器可見 IPv6 位址，拒絕僅 IPv4 的不完整擷取\n' >&2
    return 1
  fi
}

# 目標容器在 docker0（bridge）上的 IPv4 位址。擷取範圍只限這個來源（§9.3(1)）：
# 容器未執行、未接在 bridge、或位址不是 IPv4 → 失敗，不退回全機擷取。
thala_ctl_egress_capture_container_addr() {
  local running="" addr=""
  running="$(docker inspect --format '{{.State.Running}}' "$THALA_CONTAINER" 2>/dev/null || true)"
  if [[ "$running" != true ]]; then
    printf '目標容器未執行或不存在：%s\n' "$THALA_CONTAINER" >&2
    return 1
  fi
  thala_ctl_egress_capture_ipv4_only || return 1
  addr="$(docker inspect --format '{{with index .NetworkSettings.Networks "bridge"}}{{.IPAddress}}{{end}}' "$THALA_CONTAINER" 2>/dev/null || true)"
  if ! python3 -c 'import ipaddress, sys; ipaddress.IPv4Address(sys.argv[1])' "$addr" >/dev/null 2>&1; then
    printf '目標容器未接在 docker0（bridge）或沒有 IPv4 位址：%s\n' "$THALA_CONTAINER" >&2
    return 1
  fi
  printf '%s\n' "$addr"
}

thala_ctl_egress_capture_check_tools() {
  local -a missing=()
  if ! command -v docker >/dev/null 2>&1; then
    missing+=("docker (Docker CLI)")
  fi
  if ! command -v conntrack >/dev/null 2>&1; then
    missing+=("conntrack (conntrack-tools)")
  fi
  if ! command -v tshark >/dev/null 2>&1; then
    missing+=("tshark (Wireshark)")
  fi
  if ! command -v python3 >/dev/null 2>&1; then
    missing+=("python3")
  fi
  if ! command -v setsid >/dev/null 2>&1; then
    missing+=("setsid (util-linux)")
  fi
  if ! sudo -n true >/dev/null 2>&1; then
    missing+=("sudo")
  fi

  if ((${#missing[@]} > 0)); then
    printf '缺少必要外連擷取工具或權限：%s\n' "${missing[*]}" >&2
    printf '提示：請在 host 安裝 conntrack tshark python3 並確認免密 sudo（sudo -n true）\n' >&2
    thala_ctl_failed "缺少必要工具或 sudo 權限"
  fi
}

# 啟動失敗時清掉已拉起的行程與尚未交付的 jsonl。
# conntrack 1.4.8 的 --buffer-size 設到的不是接收事件的那個 netlink socket（M5 v8 實測：事件 socket 仍是
# net.core.rmem_default，約 208 KB，數百筆事件就滿；溢位即 ENOBUFS、整段證據無效）。socket 的接收緩衝
# 在建立當下取 rmem_default，所以 start 以全主機鎖暫時調高它、啟動 conntrack、確認它的 netlink socket
# 已建立後立即還原。這個函式判斷是否已有 NETLINK_NETFILTER socket 屬於 $1 的後代行程。
thala_ctl_egress_netfilter_socket_owned() {
  local ancestor="$1" portid pid depth
  while read -r portid; do
    pid="$portid"
    depth=0
    while [[ "$pid" =~ ^[0-9]+$ && "$pid" -gt 1 && "$depth" -lt 8 ]]; do
      [[ "$pid" == "$ancestor" ]] && return 0
      pid="$(sed -n 's/^.*) [A-Za-z] \([0-9][0-9]*\) .*$/\1/p' "/proc/$pid/stat" 2>/dev/null || true)"
      depth=$((depth + 1))
    done
  done < <(awk '$2 == 12 && $3 ~ /^[0-9]+$/ { print $3 }' /proc/net/netlink 2>/dev/null || true)
  return 1
}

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

# 正式 start 的串流轉換器。conntrack 必須有 -o timestamp；tshark 只輸出白名單欄位，
# 不依賴 tcpdump 摘要猜測 SNI、不以轉換時鐘補事件時間，也不等 EOF 才交付證據。
# conntrack 列恆為無名（sni／dns_qname 皆 null）、ClientHello／DNS 另列一筆；每條 flow 以 NEW
# 作起點，已有 NEW 的 DESTROY 不輸出，避免以 TCP TIME_WAIT 清理時間重新計入工作時窗。
# 擷取期間沒有對應 NEW 時保留 DESTROY 作為首次可見事件。同五元組的名稱關聯在判定端完成
# （thala-daemon trial_sampler::join_connection_names，finding #4）。
# argv: session source container_addr。只保留來源位址等於目標容器的列（finding #5）：
# host、其他容器與 dockerd 的流量在這裡丟棄，不進入 JSONL。
thala_ctl_egress_capture_decode() {
  trap "" TERM INT
  local py_script
  read -r -d '' py_script <<'PY' || true
import ipaddress, json, os, re, signal, sys
# Keep decoding until source EOF; stopping the source must not truncate buffered JSONL.
signal.signal(signal.SIGTERM, signal.SIG_IGN)
signal.signal(signal.SIGINT, signal.SIG_IGN)
from decimal import Decimal

session, source, target_text = sys.argv[1:4]
target = ipaddress.IPv4Address(target_text)
active_conntrack_flows = set()

def is_target(ip):
    try:
        return ipaddress.ip_address(ip) == target
    except ValueError:
        return False

def address(ip, port):
    ip = str(ipaddress.ip_address(ip))
    port = int(port)
    if not 0 <= port <= 65535:
        raise ValueError("invalid capture port")
    return f"[{ip}]:{port}" if ":" in ip else f"{ip}:{port}"

for line in sys.stdin:
    sni = qname = None
    if source == "conntrack":
        flow = re.search(r'\[(NEW|DESTROY)\]\s+(tcp|udp)\b.*?\bsrc=(\S+)\s+dst=(\S+)\s+sport=(\d+)\s+dport=(\d+)', line)
        if not flow:
            continue  # conntrack also reports protocols without TCP/UDP ports.
        stamp = re.match(r'^\s*\[(\d+\.\d+)\]', line)
        if not stamp:
            raise ValueError("conntrack event has no original timestamp")
        timestamp = stamp.group(1)
        event_type, proto, src, dst, sport, dport = flow.groups()
    else:
        # https://www.wireshark.org/docs/man-pages/tshark.html (-T fields, -e, -E)
        fields = line.rstrip("\r\n").split("\t")
        if len(fields) != 11:
            raise ValueError("invalid tshark capture fields")
        timestamp, src4, src6, tcp_src, udp_src, dst4, dst6, tcp_dst, udp_dst, sni, qname = fields
        src, dst = src4 or src6, dst4 or dst6
        proto, sport, dport = ("tcp", tcp_src, tcp_dst) if tcp_src else ("udp", udp_src, udp_dst)
        sni, qname = sni.rstrip(".") or None, qname.rstrip(".") or None
    if not is_target(src):
        continue
    if source == "conntrack":
        flow_key = (proto, address(src, sport), address(dst, dport))
        if event_type == "NEW":
            if flow_key in active_conntrack_flows:
                continue
            active_conntrack_flows.add(flow_key)
        elif flow_key in active_conntrack_flows:
            active_conntrack_flows.remove(flow_key)
            continue
    if not re.fullmatch(r'\d+(?:\.\d+)?', timestamp):
        raise ValueError("capture event has no original timestamp")
    observed = int(Decimal(timestamp) * 1000)
    record = dict(observed_unix_ms=observed, container_addr=address(src, sport),
                  remote_addr=address(dst, dport), proto=proto, sni=sni,
                  dns_qname=qname, session=session)
    # One O_APPEND write per line: concurrent sources cannot interleave JSON fragments.
    os.write(1, (json.dumps(record, ensure_ascii=True) + "\n").encode("ascii"))
PY
  python3 -u -c "$py_script" "$1" "$2" "$3"
}

# 在新 session 啟動一條擷取管線並印出 pid；stderr 永不進 jsonl。
# 只丟棄格式完全相符的已知資訊行，其餘 stderr 位元組原樣輸出。
thala_ctl_egress_capture_filter_stderr() {
  python3 -c '
import os, re, select, sys, time

root_warning = (b"Running as user " + bytes([34]) + b"root" + bytes([34])
                + b" and group " + bytes([34]) + b"root" + bytes([34])
                + b". This could be dangerous.")
capture_line = b"Capturing on " + bytes([39]) + b"docker0" + bytes([39])
conntrack_prefix = b"conntrack v1.4.8 (conntrack-tools): "
conntrack_suffix = b" flow events have been shown."
# tshark 啟動時會列舉 extcap 擴充介面；主機上有 adb（Android 模擬器或裝置）時，androiddump 等輔助程式會在
# stderr 印一行自己的警告。這些輔助程式與 docker0 的擷取無關，警告行列為已知資訊行；錯誤等級仍視為無效。
extcap_prefix = b" ** ("
extcap_notice = re.compile(
    rb" \*\* \((androiddump|ciscodump|dpauxmon|randpktdump|sdjournal|sshdump|udpdump|wifidump):[0-9]+\) "
    rb"[0-9]{2}:[0-9]{2}:[0-9]{2}\.[0-9]+ \[\1 WARNING\] [\x20-\x7e]*")
fixed_benign_lines = (root_warning, capture_line)
timeout = 1.0
pending_path = sys.argv[1]
buffer = bytearray()
pending_since = None

def benign(line):
    return (line in fixed_benign_lines
            or extcap_notice.fullmatch(line) is not None
            or (line.startswith(conntrack_prefix)
                and re.fullmatch(rb"[0-9]+" + re.escape(conntrack_suffix),
                                 line[len(conntrack_prefix):]) is not None))

def possible_prefix(line):
    if any(candidate.startswith(line) for candidate in fixed_benign_lines):
        return True
    if conntrack_prefix.startswith(line):
        return True
    if extcap_prefix.startswith(line) or line.startswith(extcap_prefix):
        return True
    if line.startswith(conntrack_prefix):
        tail = line[len(conntrack_prefix):]
        if tail.isdigit() or tail == b"":
            return True
        if not tail[:1].isdigit():
            return False
        digits = tail[:len(tail) - len(tail.lstrip(b"0123456789"))]
        rest = tail[len(digits):]
        return conntrack_suffix.startswith(rest)
    return False

def mark_pending():
    global pending_since
    if pending_since is None:
        fd = os.open(pending_path, os.O_WRONLY | os.O_CREAT | os.O_TRUNC, 0o600)
        os.close(fd)
        pending_since = time.monotonic()

def clear_pending():
    global pending_since
    if pending_since is not None:
        try:
            os.unlink(pending_path)
        except FileNotFoundError:
            pass
        pending_since = None

def flush_buffer():
    if buffer:
        sys.stdout.buffer.write(buffer)
        sys.stdout.buffer.flush()
        buffer.clear()
    clear_pending()

def process_line(line):
    if not benign(line):
        sys.stdout.buffer.write(line + b"\n")
        sys.stdout.buffer.flush()

while True:
    wait = None if pending_since is None else max(0, timeout - (time.monotonic() - pending_since))
    ready, _, _ = select.select([sys.stdin.buffer], [], [], wait)
    chunk = os.read(sys.stdin.fileno(), 4096) if ready else b""
    if ready and not chunk:
        if buffer:
            if not benign(bytes(buffer)):
                flush_buffer()
            else:
                buffer.clear()
                clear_pending()
        break
    buffer.extend(chunk)
    while True:
        try:
            end = buffer.index(10)
        except ValueError:
            break
        line = bytes(buffer[:end])
        del buffer[:end + 1]
        process_line(line)
        clear_pending()
    if buffer:
        if not possible_prefix(bytes(buffer)):
            flush_buffer()
        else:
            mark_pending()
    if pending_since is not None and time.monotonic() - pending_since >= timeout:
        flush_buffer()
' "$1"
}

# 父 setsid 立刻結束，所以 thala-ctl 的命令替換不會等擷取結束。
thala_ctl_egress_capture_spawn() {
  local jsonl="$1" token="$2" session="$3" source="$4" container="$5"
  shift 5
  local pid_file="$jsonl.$token.pid" pid="" i=0
  rm -f -- "$pid_file"
  (umask 077; : >"$jsonl.$token.stderr") || return 1
  export -f thala_ctl_egress_capture_decode thala_ctl_egress_capture_filter_stderr
  if ! setsid -f bash -c '
    set -o pipefail
    pid_file="$1"; jsonl="$2"; token="$3"; session="$4"; source="$5"; container="$6"; shift 6
    stderr_fifo="$jsonl.$token.stderr.fifo"
    exec 2>>"$jsonl.$token.stderr"
    python3 -c '\''import os, sys; os.mkfifo(sys.argv[1])'\'' "$stderr_fifo"
    stop_capture() {
      trap "" TERM INT
      local pipeline_status=0 filter_status=0
      wait "$pipeline_pid" || pipeline_status=$?
      wait "$filter_pid" || filter_status=$?
      if [[ "$pipeline_status" -eq 0 && "$filter_status" -eq 0 ]]; then
        printf "complete\n" >"$jsonl.$token.drained"
      else
        printf "capture drain unproven\n" >&2
      fi
      rm -f -- "$stderr_fifo"
      exit 0
    }
    trap stop_capture TERM INT
    (trap "" TERM INT; thala_ctl_egress_capture_filter_stderr "$jsonl.$token.stderr.pending" <"$stderr_fifo" >>"$jsonl.$token.stderr") &
    filter_pid=$!
    printf "%s\n" "$$" >"$pid_file"
    "$@" </dev/null 2>"$stderr_fifo" | thala_ctl_egress_capture_decode "$session" "$source" "$container" >>"$jsonl" &
    pipeline_pid=$!
    wait "$pipeline_pid"
    status=$?
    wait "$filter_pid"
    rm -f -- "$stderr_fifo"
    # 正常 stop 經 TERM/INT trap 收尾；自行結束（即使 rc=0）代表擷取已中斷。
    printf "capture pipeline exited unexpectedly (status=%s)\n" "$status" >&2
    exit "$status"
    ' _ "$pid_file" "$jsonl" "$token" "$session" "$source" "$container" "$@" \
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
    local existing_session=""
    existing_session="$(grep -E '^session=' "$state_file" | head -n 1 | cut -d= -f2- || true)"
    if thala_ctl_egress_capture_complete "$egress_dir/$existing_session.jsonl" "$existing_session"; then
      thala_ctl_ok "egress-capture 已在執行中 session=${existing_session}"
      return 0
    fi
    thala_ctl_failed "egress-capture session=${existing_session} 不完整；請先 stop 再 start"
  fi

  local count="" seq session
  count="$(find "$egress_dir" -maxdepth 1 -name '*.jsonl' 2>/dev/null | wc -l || true)"
  count="${count//[[:space:]]/}"
  seq=$((${count:-0} + 1))
  printf -v session '%s-%04d' "$(date -u +%Y%m%d%H%M%S)" "$seq"

  # 先凍結目標容器位址；解析失敗時尚未建立 session、jsonl 或任何擷取行程。
  local container_addr=""
  container_addr="$(thala_ctl_egress_capture_container_addr)" \
    || thala_ctl_failed "無法解析目標容器位址，拒絕擷取全機流量"

  local jsonl_file="$egress_dir/${session}.jsonl"
  : >"$jsonl_file"
  chmod 0600 -- "$jsonl_file" || thala_ctl_failed "無法設定外連紀錄權限"

  local conntrack_ver="" tshark_ver="" kernel_ver=""
  conntrack_ver="$(conntrack --version 2>&1 | head -n 1 || true)"
  tshark_ver="$(tshark --version 2>&1 | head -n 1 || true)"
  kernel_ver="$(uname -r 2>/dev/null || true)"

  # TLS 需完整 TCP stream 才能重組跨封包的 ClientHello；僅輸出 ClientHello／DNS 查詢欄位。
  # -n 禁止擷取工具自身發 DNS，-l 與 python -u 保證 live 交付，不寫 pcap 或 payload。
  # 來源限定目標容器（finding #5）：docker0 只收目標容器發出的 TLS ClientHello 與 DNS 查詢。
  # 不擷取 eth0：dockerd 上游 DNS 的來源是 host，無法歸到目標容器，也不得成為它的證據。
  local docker0_bpf="host ${container_addr} and (tcp port 443 or tcp port 53 or udp port 53)"
  local -a fields=(-Q -n -l -Y 'tls.handshake.type == 1 or dns.flags.response == 0'
    -T fields -E separator=/t -E occurrence=f
    -e frame.time_epoch -e ip.src -e ipv6.src -e tcp.srcport -e udp.srcport
    -e ip.dst -e ipv6.dst -e tcp.dstport -e udp.dstport
    -e tls.handshake.extensions_server_name -e dns.qry.name)
  local -a started_pids=()
  local pid=""

  # conntrack 只輸出原始方向來源為目標容器的 flow（解碼端本來就只保留這些）：全主機事件經 python 解碼會
  # 形成背壓，conntrack 來不及讀 netlink，緩衝溢位（ENOBUFS）即遺失事件、整段證據無效（M5 T1 v7 實測）。
  # 事件 socket 的緩衝另以「啟動瞬間暫時調高 net.core.rmem_default」加大（見上方函式說明）。
  local rmem_target=67108864 rmem_old="" rmem_raised=0 rmem_wait=0 rmem_lock_fd=""
  exec {rmem_lock_fd}>/tmp/thala-egress-rmem.lock
  flock "$rmem_lock_fd"
  rmem_old="$(sysctl -n net.core.rmem_default 2>/dev/null || true)"
  if [[ ! "$rmem_old" =~ ^[0-9]+$ ]]; then
    exec {rmem_lock_fd}>&-
    thala_ctl_egress_capture_abort "$jsonl_file"
    thala_ctl_failed "無法讀取 net.core.rmem_default；無法保證 conntrack 事件緩衝，拒絕啟動擷取"
  fi
  if ((rmem_old < rmem_target)); then
    if ! sudo -n sysctl -q -w "net.core.rmem_default=$rmem_target" >/dev/null 2>&1; then
      exec {rmem_lock_fd}>&-
      thala_ctl_egress_capture_abort "$jsonl_file"
      thala_ctl_failed "無法調高 net.core.rmem_default（conntrack 事件緩衝）；拒絕啟動擷取"
    fi
    rmem_raised=1
  fi
  thala_ctl_egress_capture_restore_rmem() {
    ((rmem_raised == 0)) || sudo -n sysctl -q -w "net.core.rmem_default=$rmem_old" >/dev/null 2>&1
  }

  if ! pid="$(thala_ctl_egress_capture_spawn "$jsonl_file" conntrack "$session" conntrack "$container_addr" \
    sudo -n conntrack -E -e NEW,DESTROY -o timestamp --orig-src "$container_addr")"; then
    thala_ctl_egress_capture_restore_rmem || printf '無法還原 net.core.rmem_default=%s，請手動還原\n' "$rmem_old" >&2
    exec {rmem_lock_fd}>&-
    thala_ctl_egress_capture_abort "$jsonl_file" "${started_pids[@]}"
    thala_ctl_failed "無法啟動 conntrack 擷取"
  fi
  started_pids+=("$pid")
  # 等 conntrack 的 netlink socket 出現（最多 5 秒）；事件 socket 緊接在第一個 socket 之後建立。
  while ((rmem_wait < 50)) && ! thala_ctl_egress_netfilter_socket_owned "$pid"; do
    sleep 0.1
    rmem_wait=$((rmem_wait + 1))
  done
  sleep 0.2
  if ! thala_ctl_egress_capture_restore_rmem; then
    exec {rmem_lock_fd}>&-
    thala_ctl_egress_capture_abort "$jsonl_file" "${started_pids[@]}"
    thala_ctl_failed "無法還原 net.core.rmem_default=$rmem_old；請手動執行 sudo sysctl -w net.core.rmem_default=$rmem_old"
  fi
  exec {rmem_lock_fd}>&-
  if ((rmem_wait >= 50)); then
    thala_ctl_egress_capture_abort "$jsonl_file" "${started_pids[@]}"
    thala_ctl_failed "conntrack 未在 5 秒內建立 netlink socket；無法保證事件緩衝，拒絕啟動擷取"
  fi

  if ! pid="$(thala_ctl_egress_capture_spawn "$jsonl_file" docker0 "$session" tshark "$container_addr" \
    sudo -n tshark -i docker0 -f "$docker0_bpf" "${fields[@]}")"; then
    thala_ctl_egress_capture_abort "$jsonl_file" "${started_pids[@]}"
    thala_ctl_failed "無法啟動 docker0 擷取"
  fi
  started_pids+=("$pid")

  local state_tmp="$egress_dir/.state.new"
  {
    printf 'version: %s; %s; Linux %s\n' \
      "${conntrack_ver:-conntrack unknown}" \
      "${tshark_ver:-tshark unknown}" \
      "${kernel_ver:-unknown}"
    printf 'session=%s\n' "$session"
    printf 'container_addr=%s\n' "$container_addr"
    printf 'pids=%s\n' "${started_pids[*]}"
    printf 'started_unix=%s\n' "$(date +%s)"
  } >"$state_tmp"
  chmod 0600 -- "$state_tmp" || {
    rm -f -- "$state_tmp"
    thala_ctl_egress_capture_abort "$jsonl_file" "${started_pids[@]}"
    thala_ctl_failed "無法設定外連紀錄權限"
  }
  mv -f -- "$state_tmp" "$state_file"
  thala_ctl_egress_integrity start "$jsonl_file" "${started_pids[@]}" || {
    thala_ctl_egress_capture_abort "$jsonl_file" "${started_pids[@]}"
    thala_ctl_failed "無法保存擷取身分；拒絕不完整 session"
  }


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

  # 在送出預期的終止訊號前保存失效狀態，不能因移除 .state 而把部分證據當完整。
  thala_ctl_egress_capture_complete "$egress_dir/$session.jsonl" "$session" || true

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
      # Persist before KILL: even a surviving stale drain marker cannot certify this stop.
      printf 'capture required KILL\n' >>"$egress_dir/$session.jsonl.conntrack.stderr"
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

  thala_ctl_egress_integrity seal "$egress_dir/$session.jsonl" || true
  rm -f -- "$state_file"
  thala_ctl_ok "egress-capture 已停止 session=${session:-none}"
}

thala_ctl_egress_capture_status() {
  thala_ctl_require THALA_HOST_ROOT

  local egress_dir="$THALA_HOST_ROOT/audit/egress"
  local state_file="$egress_dir/.state"
  local session="none" running=false

  if [[ -f "$state_file" ]]; then
    session="$(grep -E '^session=' "$state_file" | head -n 1 | cut -d= -f2- || true)"
    [[ -n "$session" ]] || session="none"
    if thala_ctl_egress_capture_complete "$egress_dir/$session.jsonl" "$session"; then
      running=true
    fi
  fi

  local jsonl_file="$egress_dir/${session}.jsonl"
  local events_last_60s=0 sni_last_60s=0
  local egress_json='{"egress_capture_conntrack_observed_unix_ms":null,"egress_capture_sni_summary_observed_unix_ms":null}'
  if [[ -f "$jsonl_file" && -s "$jsonl_file" ]]; then
    if ! command -v python3 >/dev/null 2>&1; then
      printf '缺少 python3，無法統計最近 60 秒外連事件\n' >&2
      thala_ctl_failed "缺少 python3"
    fi
    read -r events_last_60s sni_last_60s egress_json < <(python3 - "$jsonl_file" <<'PY'
import sys, json, time

jsonl_path = sys.argv[1]
now_ms = int(time.time() * 1000)
threshold_ms = now_ms - 60000
total_events = 0
total_sni = 0
conntrack_observed = None
sni_observed = None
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
            observed = int(observed)
            if observed < 0:
                continue
            sni = rec.get("sni")
            qname = rec.get("dns_qname")
            if not isinstance(sni, str) or not sni:
                if not isinstance(qname, str) or not qname:
                    if conntrack_observed is None or observed > conntrack_observed:
                        conntrack_observed = observed
            elif sni_observed is None or observed > sni_observed:
                sni_observed = observed
            if observed < threshold_ms:
                continue
            total_events += 1
            if isinstance(sni, str) and sni:
                total_sni += 1
except Exception:
    pass
egress = {
    "egress_capture_conntrack_observed_unix_ms": conntrack_observed,
    "egress_capture_sni_summary_observed_unix_ms": sni_observed,
}
print(f"{total_events} {total_sni} {json.dumps(egress, separators=(',', ':'))}")
PY
)
  fi

  thala_ctl_ok "session=${session} running=${running} events_last_60s=${events_last_60s:-0} sni_last_60s=${sni_last_60s:-0}"
  printf '%s\n' "$egress_json"
}

thala_ctl_egress_capture_transform() {
  local session="default" input_path="-"
  while (($# > 0)); do
    case "$1" in
      --session=*)
        session="${1#--session=}"
        shift
        ;;
      --session)
        session="${2:-default}"
        shift 2 || true
        ;;
      *)
        if [[ "$session" == "default" && "$1" =~ ^[0-9]{14}-[0-9]{4}$ ]]; then
          session="$1"
        elif [[ "$input_path" == "-" ]]; then
          input_path="$1"
        fi
        shift
        ;;
    esac
  done

  if [[ "$session" == "default" && -n "${THALA_HOST_ROOT:-}" ]]; then
    local state_file="$THALA_HOST_ROOT/audit/egress/.state"
    if [[ -f "$state_file" ]]; then
      local active_session
      active_session="$(grep -E '^session=' "$state_file" | head -n 1 | cut -d= -f2- || true)"
      if [[ -n "$active_session" ]]; then
        session="$active_session"
      fi
    fi
  fi

  if [[ "$input_path" != "-" && ! -f "$input_path" ]]; then
    printf '找不到外連擷取原始檔：%s\n' "$input_path" >&2
    thala_ctl_failed "外連原始檔不存在"
  fi

  if ! command -v python3 >/dev/null 2>&1; then
    printf '缺少 python3，無法執行外連事件轉換\n' >&2
    thala_ctl_failed "缺少 python3"
  fi

  local py_script
  read -r -d '' py_script <<'PY' || true
import sys, re, json

session = sys.argv[1] if len(sys.argv) > 1 else "default"
input_path = sys.argv[2] if len(sys.argv) > 2 else "-"

if input_path == "-" or not input_path:
    handle = sys.stdin
else:
    try:
        handle = open(input_path, "r", encoding="utf-8", errors="replace")
    except Exception as e:
        sys.stderr.write(f"無法讀取輸入檔: {e}\n")
        sys.exit(1)

def parse_ts(line):
    m = re.match(r'^\s*\[?(\d+(?:\.\d+)?|\d{4}-\d{2}-\d{2}[T ]\d{2}:\d{2}:\d{2}(?:\.\d+)?Z?|\d{2}:\d{2}:\d{2}(?:\.\d+)?)\]?\s*', line)
    if not m:
        return None, line
    raw = m.group(1)
    rest = line[m.end():]
    try:
        if '-' in raw and 'T' in raw:
            from datetime import datetime
            dt = datetime.fromisoformat(raw.replace('Z', '+00:00'))
            return int(dt.timestamp() * 1000), rest
        val = float(raw)
        if val < 10000000000:
            return int(val * 1000), rest
        elif val > 10000000000000:
            return int(val / 1000), rest
        return int(val), rest
    except Exception:
        return None, rest

def require_ts(ts_ms):
    if ts_ms is None:
        sys.stderr.write("外連事件缺少有效的原始時間戳\n")
        sys.exit(1)

def format_addr(ip, port):
    if ":" in ip and not (ip.startswith("[") and ip.endswith("]")):
        return f"[{ip}]:{port}"
    return f"{ip}:{port}"

active_flows = {}
completed_flows = []
dns_records = []
pending_snis = {}
last_tcp_key = None

for line in handle:
    line_clean = line.strip()
    if not line_clean:
        continue
    ts_ms, rest = parse_ts(line_clean)

    # 1. DNS 查詢
    dns_m = re.search(
        r'IP[6]?\s+([0-9a-fA-F:.]+)\.([0-9]+)\s+>\s+([0-9a-fA-F:.]+)\.([0-9]+):\s+.*?(\d+\+?\s+)?(?:A|AAAA|HTTPS|TXT|MX|CNAME|PTR|SRV)\?\s+([a-zA-Z0-9_.-]+)',
        rest
    )
    if dns_m:
        require_ts(ts_ms)
        src_ip, sport, dst_ip, dport = dns_m.group(1), dns_m.group(2), dns_m.group(3), dns_m.group(4)
        qname = dns_m.group(6).rstrip('.')
        dns_records.append({
            "observed_unix_ms": ts_ms,
            "container_addr": format_addr(src_ip, sport),
            "remote_addr": format_addr(dst_ip, dport),
            "proto": "udp",
            "sni": None,
            "dns_qname": qname,
            "session": session,
        })
        continue

    # 2. ClientHello / SNI
    sni_m = re.search(r'(?:Server Name|server_name|SNI)[:=\s]+([a-zA-Z0-9_.-]+)', rest, re.IGNORECASE)
    ip_m = re.search(r'IP[6]?\s+([0-9a-fA-F:.]+)\.([0-9]+)\s+>\s+([0-9a-fA-F:.]+)\.([0-9]+)', rest)
    if ip_m and "53" not in (ip_m.group(2), ip_m.group(4)):
        require_ts(ts_ms)
        src_ip, sport, dst_ip, dport = ip_m.group(1), ip_m.group(2), ip_m.group(3), ip_m.group(4)
        last_tcp_key = ("tcp", format_addr(src_ip, sport), format_addr(dst_ip, dport))

    if sni_m:
        # 無時間戳的 SNI 附加行只補前一個封包的名稱，不建立事件或補時間。
        sni_val = sni_m.group(1).rstrip('.')
        key = last_tcp_key
        if key:
            if key in active_flows:
                active_flows[key]["sni"] = sni_val
            else:
                pending_snis[key] = sni_val

    # 3. conntrack NEW / DESTROY
    ct_m = re.search(
        r'\[(NEW|DESTROY|UPDATE)\]\s+([a-zA-Z0-9]+)?.*?\bsrc=([0-9a-fA-F:.]+)\s+dst=([0-9a-fA-F:.]+)\s+sport=(\d+)\s+dport=(\d+)',
        rest
    )
    if ct_m:
        require_ts(ts_ms)
        ev_type = ct_m.group(1)
        p_cand = (ct_m.group(2) or "").lower()
        if p_cand in ("tcp", "udp"):
            proto = p_cand
        else:
            proto = "udp" if "udp" in rest.lower() else "tcp"
        src_ip, dst_ip, sport, dport = ct_m.group(3), ct_m.group(4), ct_m.group(5), ct_m.group(6)
        c_addr = format_addr(src_ip, sport)
        r_addr = format_addr(dst_ip, dport)
        key = (proto, c_addr, r_addr)

        if ev_type == "NEW":
            if key in active_flows:
                prev = active_flows[key]
                if prev.get("has_destroy") or (ts_ms - prev["observed_unix_ms"] > 1000):
                    completed_flows.append(active_flows.pop(key))
            flow = active_flows.get(key)
            if not flow:
                flow = {
                    "observed_unix_ms": ts_ms,
                    "container_addr": c_addr,
                    "remote_addr": r_addr,
                    "proto": proto,
                    "sni": pending_snis.get(key),
                    "dns_qname": None,
                    "session": session,
                    "has_new": True,
                    "has_destroy": False,
                }
                active_flows[key] = flow
            else:
                flow["has_new"] = True
                if flow["sni"] is None and key in pending_snis:
                    flow["sni"] = pending_snis[key]
        elif ev_type == "DESTROY":
            if key in active_flows:
                active_flows[key]["has_destroy"] = True
            else:
                flow = {
                    "observed_unix_ms": ts_ms,
                    "container_addr": c_addr,
                    "remote_addr": r_addr,
                    "proto": proto,
                    "sni": pending_snis.get(key),
                    "dns_qname": None,
                    "session": session,
                    "has_new": False,
                    "has_destroy": True,
                }
                active_flows[key] = flow

all_records = list(completed_flows) + list(active_flows.values()) + dns_records
all_records.sort(key=lambda r: r["observed_unix_ms"])

for r in all_records:
    out = {
        "observed_unix_ms": r["observed_unix_ms"],
        "container_addr": r["container_addr"],
        "remote_addr": r["remote_addr"],
        "proto": r["proto"],
        "sni": r["sni"],
        "dns_qname": r["dns_qname"],
        "session": r["session"],
    }
    print(json.dumps(out))
PY
  python3 -c "$py_script" "$session" "$input_path"
}

# 判定入口：host 只讀指定 session 的 JSONL；證據經 stdin 交付，不新增容器掛載。
thala_ctl_egress_verdict() {
  if [[ "${1:-}" == --help || "${1:-}" == -h ]]; then
    thala_ctl_ok 'm5 egress-verdict --session <id>：讀取 host 紀錄並在容器內判定'
    return 0
  fi
  [[ $# -eq 2 && "${1:-}" == --session ]] || thala_ctl_usage 'egress-verdict 需要 --session <id>'
  local session="$2" input out='' status=0 complete=true chain_session
  local -a chain_sessions=()
  [[ "$session" =~ ^[a-zA-Z0-9][a-zA-Z0-9._-]{0,127}$ ]] || thala_ctl_usage 'session 格式不安全'
  thala_ctl_require THALA_HOST_ROOT
  # R101-F15：沿串接紀錄（<session>.jsonl.chain.json）往回找出同一凍結的所有 session（新到舊）。
  # 沒有串接紀錄時只有 <session> 自己，請求形狀與舊版完全相同。
  mapfile -t chain_sessions < <(python3 - "$THALA_HOST_ROOT/audit/egress" "$session" <<'PY'
import json, re, sys
from pathlib import Path
directory, session = Path(sys.argv[1]), sys.argv[2]
seen = []
while True:
    if session in seen or len(seen) > 32 or not re.fullmatch(r'[a-zA-Z0-9][a-zA-Z0-9._-]{0,127}', session):
        print('!')
        break
    seen.append(session)
    print(session)
    link = directory / f'{session}.jsonl.chain.json'
    if not link.is_file():
        break
    try:
        session = json.loads(link.read_text())['previous_session']
    except (OSError, ValueError, KeyError, TypeError):
        print('!')
        break
PY
)
  for chain_session in "${chain_sessions[@]}"; do
    [[ "$chain_session" != '!' ]] || { complete=false; continue; }
    thala_ctl_egress_capture_complete "$THALA_HOST_ROOT/audit/egress/$chain_session.jsonl" "$chain_session" || complete=false
  done
  input="$(python3 - "$THALA_HOST_ROOT/audit/egress" "$complete" "${chain_sessions[@]}" <<'PY'
import json, sys
from pathlib import Path
directory, complete, names = Path(sys.argv[1]), sys.argv[2] == 'true', sys.argv[3:]
session = names[0]
try:
    def load(name):
        path = directory / f'{name}.jsonl'
        try:
            text = path.read_text()
        except FileNotFoundError:
            text = ''
        events = [json.loads(line) for line in text.splitlines() if line.strip()]
        if any(not isinstance(event, dict) or event.get('session') != name for event in events):
            raise ValueError('session mismatch')
        part = {'session': name, 'events': events}
        if complete:
            part['integrity'] = json.loads(Path(str(path) + '.integrity.json').read_text())
            link = Path(str(path) + '.chain.json')
            if link.is_file():
                part['link'] = json.loads(link.read_text())
        return part
    parts = [load(name) for name in reversed(names) if name != '!']
    last = parts[-1]
    # 部分事件仍留在 host 供稽核；判定端收到空集合，既有契約即記 NoHostEvidence。
    if not complete:
        payload = {'session': session, 'events': [], 'integrity': None}
    else:
        payload = {'session': session, 'events': last['events'], 'integrity': last['integrity']}
        if 'link' in last:
            payload['link'] = last['link']
        if len(parts) > 1:
            payload['previous'] = [{k: v for k, v in part.items()} for part in parts[:-1]]
    print(json.dumps(payload))
except (OSError, UnicodeError, ValueError) as error:
    print('host egress evidence unreadable: ' + str(error), file=sys.stderr)
    sys.exit(4)
PY
)" || thala_ctl_failed 'host 外連證據無法讀取或 JSON 格式錯誤'
  # common.sh 的 exec helper 未開 -i；此入口只增加 stdin，沿用相同退出收據。
  out="$(docker exec -i --user thala-core "$THALA_CONTAINER" sh -c '
    if [ -f /etc/thala/daemon.json ]; then
      THALA_CONFIG=/etc/thala/daemon.json
    else
      THALA_CONFIG=/opt/thala/daemon.default.json
    fi
    export THALA_CONFIG
    "$@"
    status=$?
    case "$status" in 0|1|2|3|4|5) exit $((100 + status));; *) exit 106;; esac
  ' thala-ctl thala trial egress-verdict <<<"$input" 2>&1)" || status=$?
  if (( status >= 100 && status <= 105 )); then
    status=$((status - 100))
  else
    status=4
  fi
  case "$status" in
    0) printf 'OK 外連判定完成\n%s\n' "$out" ;;
    3) printf 'REFUSED 外連判定非 Clean\n%s\n' "$out" ;;
    *) printf 'FAILED 外連判定失敗\n%s\n' "$out" ;;
  esac
  return "$status"
}

# ---------------------------------------------------------------------------
# R101-F15：升級／回滾期間串接 capture session（規格 §5.7、§9.3）。
# 排空後、替換容器前正常停止舊 session（不標 invalid）並留下 .chain-pending.json；新容器 doctor 與
# rc-subset 都通過後，為新容器身分啟動新 session 並寫 <session>.jsonl.chain.json。串接紀錄只宣告接續；
# 空檔是否可信由 daemon 讀證據時以 DB 重新證明（Drain 一直開著、沒有 job 區間重疊）。
# 成功前一律保持 Drain：這些函式只印 REFUSED／FAILED 與下一步，不解除任何閘門。
# ---------------------------------------------------------------------------
thala_ctl_egress_chain_dir() { printf '%s\n' "$THALA_HOST_ROOT/audit/egress"; }

# 以全部 job 區間與 Drain 開啟狀態判斷「已排空」：Drain 生效且 active_jobs＝0，成功時印出狀態 JSON。
thala_ctl_egress_chain_drain_status() {
  local ctl="$1" text=""
  text="$("$ctl" exec drain status --json 2>/dev/null)" || return 1
  python3 -c '
import json, sys
text = sys.argv[1]
status = json.loads(text[text.index("{"):])
gates = status.get("gates", [])
ok = (isinstance(status.get("active_jobs"), int) and status["active_jobs"] == 0
      and any(g.get("reason") == "drain" and g.get("closed_seq") is None for g in gates))
print(json.dumps(status, sort_keys=True) if ok else "", end="")
sys.exit(0 if ok else 1)' "$text"
}

# 停止任何東西之前的檢查：session 仍完整、已排空。通過才可進入備份與封存。
thala_ctl_egress_chain_precheck() {
  local ctl="$1" session="$2"
  thala_ctl_egress_capture_complete "$(thala_ctl_egress_chain_dir)/$session.jsonl" "$session" || {
    thala_ctl_image_result 3 "capture session=$session 已不完整，未停止容器；凍結的外連證據無法定稿。下一步：thala-ctl m5 egress-capture status 查原因，無法修復時須作廢凍結（trial freeze supersede）"
    return 3
  }
  thala_ctl_egress_chain_drain_status "$ctl" >/dev/null || {
    thala_ctl_image_result 3 "未證明排空（Drain 未生效或仍有 active job）；未停止容器、未封存 capture。下一步：thala-ctl exec drain status --json 確認；凍結期間須待 active_jobs=0 才能升級／回滾，不接受帶著執行中 job 的 --force"
    return 3
  }
}

# 排空且容器仍執行中時：正常停止並封存舊 session，寫待接續標記。
thala_ctl_egress_chain_seal() {
  local ctl="$1" reason="$2" dir session status output
  dir="$(thala_ctl_egress_chain_dir)"
  session="$(grep -E '^session=' "$dir/.state" | head -n 1 | cut -d= -f2- || true)"
  [[ -n "$session" ]] || { thala_ctl_image_result 3 '找不到 active capture session；未停止容器'; return 3; }
  status="$(thala_ctl_egress_chain_drain_status "$ctl")" || {
    thala_ctl_image_result 3 '封存前未證明排空；未停止容器、未封存 capture，Drain 保持關閉'
    return 3
  }
  # terminal_unix 只有秒精度：確保 session 的結束時間晚於最後一個 job 終態的整個那一秒。
  sleep 1
  output="$(thala_ctl_egress_capture_stop 2>&1)" || {
    thala_ctl_image_result 4 "正常停止外連擷取失敗；Drain 保持關閉。下一步：thala-ctl m5 egress-capture status 查看後重試" "$output"
    return 4
  }
  if [[ -f "$dir/.state" ]] || ! thala_ctl_egress_integrity check "$dir/$session.jsonl"; then
    thala_ctl_image_result 4 "舊 session=$session 封存後驗證未通過（已標記 invalid）；Drain 保持關閉，這個凍結的外連證據無法定稿，須作廢（trial freeze supersede）" "$output"
    return 4
  fi
  THALA_CHAIN_DRAIN="$status" python3 "$(dirname "${BASH_SOURCE[0]}")/capture-chain.py" pending "$dir" "$session" "$reason" || {
    thala_ctl_image_result 4 "舊 session=$session 已封存但無法寫入待接續標記；Drain 保持關閉。下一步：不要重啟 capture，回報 owner"
    return 4
  }
  thala_ctl_ok "capture session=$session 已正常封存，待新容器就緒後以 thala-ctl m5 egress-capture chain-resume 接續"
}

# 新容器就緒後：啟動新 session、寫串接紀錄、確認完整。任何失敗都保持 Drain。
thala_ctl_egress_chain_resume() {
  local ctl="$1" dir session status output
  dir="$(thala_ctl_egress_chain_dir)"
  [[ -f "$dir/.chain-pending.json" ]] || {
    thala_ctl_image_result 3 '沒有待接續的 capture（缺 .chain-pending.json）'
    return 3
  }
  status="$(thala_ctl_egress_chain_drain_status "$ctl")" || {
    thala_ctl_image_result 3 "Drain 未生效或仍有 active job，無法證明空檔已排空；不啟動新 session。下一步：thala-ctl exec drain status --json；Drain 已被解除者，這個凍結的外連證據無法接續，須作廢（trial freeze supersede）"
    return 3
  }
  if [[ ! -f "$dir/.state" ]]; then
    output="$(thala_ctl_egress_capture_start 2>&1)" || {
      thala_ctl_image_result 4 "新容器的 capture session 啟動失敗；Drain 保持關閉。下一步：修正後執行 thala-ctl m5 egress-capture chain-resume" "$output"
      return 4
    }
  fi
  session="$(grep -E '^session=' "$dir/.state" | head -n 1 | cut -d= -f2- || true)"
  [[ -n "$session" ]] || {
    thala_ctl_image_result 4 "新 session 沒有 .state；Drain 保持關閉。下一步：thala-ctl m5 egress-capture chain-resume"
    return 4
  }
  THALA_CHAIN_DRAIN="$status" python3 "$(dirname "${BASH_SOURCE[0]}")/capture-chain.py" link "$dir" "$session" || {
    thala_ctl_image_result 4 "新 session=$session 已啟動但串接紀錄寫入失敗；Drain 保持關閉。下一步：thala-ctl m5 egress-capture chain-resume（冪等）"
    return 4
  }
  thala_ctl_egress_capture_complete "$dir/$session.jsonl" "$session" || {
    thala_ctl_image_result 3 "新 session=$session 不完整；Drain 保持關閉。下一步：thala-ctl m5 egress-capture status"
    return 3
  }
  # 排空證明把 Drain 的解除時間取為該秒最早時刻：讓解除一定落在新 session 開始的那一秒之後。
  sleep 1
  # 後續步驟與 Drain 歸屬以 host 操作紀錄為準（audit/image-op-pending.json）；沒有紀錄時不替人決定。
  # 更新紀錄與給出 reopen 指引之前，先核對紀錄屬於「現在這個」容器與 capture session，且 owned 的
  # 就是目前開著的那一道 Drain；任何一項不符都保持 Drain，不給 owned 的 reopen 指引。
  local guide='Drain 仍關閉：確認 Drain 來源後再由其建立者解除' running_id=""
  if [[ -f "$(thala_ctl_image_op_file)" ]]; then
    running_id="$(docker inspect --format '{{.Id}}' "$THALA_CONTAINER" 2>/dev/null || true)"
    if thala_ctl_image_op bind-check "$running_id" "$dir" >/dev/null 2>&1; then
      thala_ctl_image_op set new_session "$session" >/dev/null 2>&1 || true
      case "$(thala_ctl_image_op get operation 2>/dev/null):$(thala_ctl_image_op get owned_drain 2>/dev/null)" in
        upgrade-image:true)
          if thala_ctl_image_op drain-matches "$status" >/dev/null 2>&1; then
            guide='Drain 由本次升級建立，仍關閉：thala-ctl exec doctor --strict 通過後 thala-ctl exec drain --reopen'
          else
            guide='操作紀錄的 Drain 已不是目前開著的那一道（可能已被解除、由別的操作重建）：保持 Drain，不給 reopen 指引；先確認目前 Drain 的來源'
          fi;;
        upgrade-image:*) guide='Drain 不是本次升級建立，保持 Drain；由其建立者解除';;
        rollback-image:*) guide='Drain 仍關閉：重跑 thala-ctl rollback-image <image>（冪等，會核對紀錄後完成保留容器清除與 Drain 解除）';;
      esac
    else
      guide='操作紀錄與目前的容器或 capture session 不符：保持 Drain，不給 reopen 指引，紀錄不更新；先確認目前容器與 Drain 的來源'
    fi
  fi
  thala_ctl_ok "capture 已串接 session=$session；$guide"
}

thala_ctl_egress_capture_chain_resume() {
  thala_ctl_require THALA_HOST_ROOT
  local output rc=0
  output="$(thala_ctl_egress_chain_resume "${THALA_CTL:-$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)/thala-ctl}" 2>&1)" || rc=$?
  printf '%s\n' "$output"
  return "$rc"
}
