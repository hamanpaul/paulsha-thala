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
    thala_ctl_refused "CapEff 不等於六項 capability"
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
