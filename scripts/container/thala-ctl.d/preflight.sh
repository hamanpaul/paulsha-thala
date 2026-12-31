thala_ctl_preflight_check() {
  local probe api hidepid cap socks ack
  if [[ -n "${THALA_PREFLIGHT_PROBE:-}" ]]; then
    probe="$THALA_PREFLIGHT_PROBE"
  else
    thala_ctl_require THALA_IMAGE
    thala_ctl_run_args
    probe="$(docker run --rm -i "${THALA_CTL_RUN_ARGS[@]}" --entrypoint bash "$THALA_IMAGE" -s 2>&1 <<'PROBE'
set -eu
api=ok
probe_tcp() {
  python3 - "$1" "$2" <<'PY' || true
import socket, sys
host, port = sys.argv[1], int(sys.argv[2])
sock = socket.socket()
sock.settimeout(1)
try:
    sock.connect((host, port))
    print("open")
except Exception:
    print("closed")
finally:
    sock.close()
PY
}
gateway="$(awk '$2=="00000000" { print $3; exit }' /proc/net/route 2>/dev/null || true)"
if [[ -n "${gateway:-}" ]]; then
  gw_ip="$(python3 - "$gateway" <<'PY'
import socket, sys
print(socket.inet_ntoa(bytes.fromhex(sys.argv[1])[::-1]))
PY
)"
  for port in 2375 2376; do
    if [[ "$(probe_tcp "$gw_ip" "$port")" == open ]]; then api=reachable; fi
  done
fi
if getent hosts host.docker.internal >/dev/null 2>&1; then
  for port in 2375 2376; do
    if [[ "$(probe_tcp host.docker.internal "$port")" == open ]]; then api=reachable; fi
  done
fi
hidepid=0
if grep -E '(^| )proc( | ).*hidepid=' /proc/mounts >/dev/null 2>&1; then
  if ! grep -E 'hidepid=(0|off)' /proc/mounts >/dev/null 2>&1; then hidepid=1; fi
fi
cap="$(awk '/^CapEff:/ { print $2 }' /proc/self/status)"
socks=0
for sock in /var/run/docker.sock /run/docker.sock; do
  if [[ -e "$sock" ]]; then socks=1; fi
done
if find /run /var/run -name '*.sock' -print -quit 2>/dev/null | grep -q .; then socks=1; fi
printf 'api=%s\nhidepid=%s\ncap=%s\nsocks=%s\n' "$api" "$hidepid" "$cap" "$socks"
PROBE
)" || thala_ctl_failed "docker preflight 探測失敗"
  fi
  api="$(printf '%s\n' "$probe" | sed -n 's/^api=//p' | head -n 1)"
  hidepid="$(printf '%s\n' "$probe" | sed -n 's/^hidepid=//p' | head -n 1)"
  cap="$(printf '%s\n' "$probe" | sed -n 's/^cap=//p' | head -n 1)"
  socks="$(printf '%s\n' "$probe" | sed -n 's/^socks=//p' | head -n 1)"
  ack="$(thala_ctl_ack_docker_api)"
  if [[ "$api" == "reachable" && "$ack" != "true" ]]; then
    thala_ctl_refused "docker API 可連且未設定 docker_api_reachable_ack"
  fi
  if ! thala_ctl_cap_ok "$cap"; then
    thala_ctl_refused "容器的 capability 不符：CapEff=$cap"
  fi
  if [[ "$hidepid" != "0" ]]; then
    thala_ctl_refused "/proc 設了 hidepid"
  fi
  if [[ "$socks" != "0" ]]; then
    thala_ctl_refused "容器內有 sock"
  fi
}

thala_ctl_preflight() {
  if [[ "${1:-}" == "--help" || "${1:-}" == "-h" ]]; then
    printf 'OK preflight：探測 docker API、hidepid、CapEff 與 sock\n'
    return 0
  fi
  if (($# > 0)); then
    thala_ctl_usage "preflight 不接受參數"
  fi
  thala_ctl_preflight_check
  thala_ctl_ok "api=ok hidepid=0 cap=eb socks=0"
}

# 主機探測只輸出資料；判定由呼叫端獨立處理。
thala_ctl_direct_preflight_probe() {
  python3 -I - "$THALA_DIRECT_CONFIG" "$THALA_DIRECT_RUN_DIR" <<'PY'
import json, os, pwd, shutil, socket, stat, sys
uid = os.geteuid()
try:
    name = pwd.getpwuid(uid).pw_name
    linger = 'yes' if os.path.exists('/var/lib/systemd/linger/' + name) else 'no'
except (KeyError, OSError):
    linger = 'no'
try:
    with open(f'/sys/fs/cgroup/user.slice/user-{uid}.slice/user@{uid}.service/cgroup.controllers') as f:
        controllers = ','.join(f.read().split()) or 'none'
except OSError:
    controllers = 'none'
parent = os.path.dirname(os.path.normpath(sys.argv[2]))
try:
    info = os.stat(parent)
    owner = 'yes' if info.st_uid == uid else 'no'
    mode = f'{stat.S_IMODE(info.st_mode):04o}'
except OSError:
    owner, mode = 'no', 'unknown'
try:
    with open(sys.argv[1], encoding='utf-8') as f:
        state = json.load(f)['paths']['state_dir']
    if not isinstance(state, str) or not os.path.isabs(state):
        state = ''
except (OSError, ValueError, KeyError, TypeError):
    state = ''
def unescape(value):
    import re
    return re.sub(r'\\([0-7]{3})', lambda m: chr(int(m.group(1), 8)), value)
def filesystem(path, exact=False):
    try:
        path = os.path.realpath(path) if path else ''
        matches = []
        with open('/proc/self/mountinfo', encoding='utf-8') as f:
            for line in f:
                left, right = line.rstrip().split(' - ', 1)
                mount = unescape(left.split()[4])
                if path and (path == mount or (not exact and path.startswith(mount.rstrip('/') + '/'))):
                    matches.append((len(mount), right.split()[0]))
        return max(matches)[1] if matches else 'unknown'
    except (OSError, ValueError, IndexError):
        return 'unknown'
tools = [name for name in ('git', 'python3', 'gcc') if not shutil.which(name)]
api = 'unreachable'
for family, address in [(socket.AF_UNIX, '/var/run/docker.sock'), (socket.AF_UNIX, '/run/docker.sock'), (socket.AF_INET, ('127.0.0.1', 2375)), (socket.AF_INET, ('127.0.0.1', 2376))]:
    try:
        with socket.socket(family, socket.SOCK_STREAM) as sock:
            sock.settimeout(1)
            sock.connect(address)
        api = 'reachable'
        break
    except OSError:
        pass
for key, value in [('euid', uid), ('linger', linger), ('controllers', controllers), ('run_fs', filesystem(parent, True)), ('run_owner', owner), ('run_mode', mode), ('tools', ','.join(tools) or 'ok'), ('state_fs', filesystem(state)), ('docker_api', api)]:
    print(f'{key}={value}')
PY
}

thala_ctl_direct_preflight_check() {
  if thala_ctl_is_shared; then
    [[ "$(id -u)" != 0 ]] || thala_ctl_refused "請用一般帳號執行"
    local THALA_IMAGE="${THALA_IMAGE:-$(thala_ctl_shared_image || true)}"
    thala_ctl_preflight_check
    return
  fi
  local probe euid linger controllers run_fs run_owner run_mode tools state_fs api ack
  probe="${THALA_PREFLIGHT_PROBE:-}"
  if [[ -z "$probe" ]]; then
    probe="$(thala_ctl_direct_preflight_probe)" || thala_ctl_refused "主機探測失敗"
  fi
  euid="$(printf '%s\n' "$probe" | sed -n 's/^euid=//p' | head -n 1)"
  linger="$(printf '%s\n' "$probe" | sed -n 's/^linger=//p' | head -n 1)"
  controllers="$(printf '%s\n' "$probe" | sed -n 's/^controllers=//p' | head -n 1)"
  run_fs="$(printf '%s\n' "$probe" | sed -n 's/^run_fs=//p' | head -n 1)"
  run_owner="$(printf '%s\n' "$probe" | sed -n 's/^run_owner=//p' | head -n 1)"
  run_mode="$(printf '%s\n' "$probe" | sed -n 's/^run_mode=//p' | head -n 1)"
  tools="$(printf '%s\n' "$probe" | sed -n 's/^tools=//p' | head -n 1)"
  state_fs="$(printf '%s\n' "$probe" | sed -n 's/^state_fs=//p' | head -n 1)"
  api="$(printf '%s\n' "$probe" | sed -n 's/^docker_api=//p' | head -n 1)"
  [[ "$euid" =~ ^[0-9]+$ && "$euid" != 0 ]] || thala_ctl_refused "有效 UID 必須非零"
  [[ "$linger" == yes ]] || thala_ctl_refused "linger 未啟用"
  [[ ",$controllers," == *,memory,* && ",$controllers," == *,pids,* ]] || thala_ctl_refused "controllers 缺少 memory 或 pids"
  [[ "$run_fs" == tmpfs ]] || thala_ctl_refused "run 上層不是 tmpfs"
  [[ "$run_owner" == yes ]] || thala_ctl_refused "run 上層非有效 UID 擁有"
  [[ "$run_mode" == 0700 ]] || thala_ctl_refused "run 上層權限不是 0700"
  [[ "$tools" == ok ]] || thala_ctl_refused "缺少工具：${tools:-unknown}"
  [[ -n "$state_fs" && "$state_fs" != unknown && "$state_fs" != 9p ]] || thala_ctl_refused "state 檔案系統為 9p 或無法判定"
  case "$api" in
    unreachable) THALA_CTL_DIRECT_DOCKER_API=unreachable ;;
    reachable) ack="$(thala_ctl_ack_docker_api)"; [[ "$ack" == true ]] || thala_ctl_refused "docker API 可連且未設定 docker_api_reachable_ack"; THALA_CTL_DIRECT_DOCKER_API=reachable-owner-accepted ;;
    *) thala_ctl_refused "docker API 探測結果無效" ;;
  esac
}

thala_ctl_direct_preflight() {
  if [[ "${1:-}" == --help || "${1:-}" == -h ]]; then
    printf 'OK preflight：探測直接部署的主機條件\n'
    return 0
  fi
  (($# == 0)) || thala_ctl_usage "preflight 不接受參數"
  thala_ctl_direct_preflight_check
  if thala_ctl_is_shared; then thala_ctl_ok "preflight deployment=container-shared cap=0 socks=0"; return; fi
  thala_ctl_ok "preflight deployment=direct linger=yes controllers=memory,pids run_parent=tmpfs:0700 tools=ok docker_api=$THALA_CTL_DIRECT_DOCKER_API"
}
