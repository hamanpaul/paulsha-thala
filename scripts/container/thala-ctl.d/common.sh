# thala-ctl 共用函式。子命令檔只定義 thala_ctl_<命令>，由入口 source。
thala_ctl_ok() { printf 'OK %s\n' "$*"; }
thala_ctl_refused() { printf 'REFUSED %s\n' "$*"; exit 3; }
thala_ctl_failed() { printf 'FAILED %s\n' "$*"; exit 4; }
thala_ctl_timeout() { printf 'FAILED %s\n' "$*"; exit 5; }
thala_ctl_usage() { printf 'FAILED %s\n' "$*"; exit 2; }

thala_ctl_load_env() {
  if [[ -n "${THALA_HOST_ENV:-}" ]]; then
    set -a
    # shellcheck disable=SC1090
    . "$THALA_HOST_ENV"
    set +a
  fi
  : "${THALA_CONTAINER:=thala-runtime}"
}

thala_ctl_require() {
  local name="$1"
  if [[ -z "${!name:-}" ]]; then
    thala_ctl_usage "缺少 ${name}"
  fi
}

thala_ctl_volumes() {
  printf '%s\n' thala-state thala-git thala-claim thala-releases
}

thala_ctl_run_args() {
  local pids="${THALA_PIDS_LIMIT:-4096}"
  THALA_CTL_RUN_ARGS=(
    --read-only
    --tmpfs /run/thala:rw,nosuid,nodev,mode=1777
    --tmpfs /tmp:rw,nosuid,nodev,exec,mode=1777
    --cap-drop=ALL
    --cap-add=DAC_OVERRIDE
    --cap-add=SETUID
    --cap-add=SETGID
    --cap-add=CHOWN
    --cap-add=FOWNER
    --cap-add=KILL
    --security-opt no-new-privileges
    --pids-limit "$pids"
    --restart unless-stopped
    --log-driver json-file
    --log-opt max-size=50m
    --log-opt max-file=5
  )
  if [[ -n "${THALA_MEMORY:-}" ]]; then
    THALA_CTL_RUN_ARGS+=(--memory "$THALA_MEMORY")
  fi
  if [[ -n "${THALA_DOCKER_NETWORK:-}" ]]; then
    THALA_CTL_RUN_ARGS+=(--network "$THALA_DOCKER_NETWORK")
  fi
}

thala_ctl_mount_args() {
  thala_ctl_require THALA_HOST_ROOT
  THALA_CTL_MOUNT_ARGS=(
    --mount "type=volume,src=thala-state,dst=/state"
    --mount "type=volume,src=thala-git,dst=/git"
    --mount "type=volume,src=thala-claim,dst=/claim"
    --mount "type=volume,src=thala-releases,dst=/releases"
    --mount "type=bind,src=${THALA_HOST_ROOT}/skills,dst=/skills"
    --mount "type=bind,src=${THALA_HOST_ROOT}/creds,dst=/run/thala-cred-src,readonly"
    --mount "type=bind,src=${THALA_HOST_ROOT}/config,dst=/etc/thala,readonly"
  )
}

thala_ctl_container_running() {
  local state
  state="$(docker inspect --format '{{.State.Running}}' "$THALA_CONTAINER" 2>/dev/null || true)"
  [[ "$state" == "true" ]]
}

thala_ctl_exec_raw() {
  thala_ctl_require THALA_CONTAINER
  docker exec --user thala-core -e THALA_CONFIG=/etc/thala/daemon.json "$THALA_CONTAINER" thala "$@"
}

# 容器內退出碼 1、2、3、5 原樣傳出；docker 自身失敗（>=125）才是 4。成功時 stdout 以 OK 起行。
thala_ctl_exec_mapped() {
  local out="" status=0
  out="$(thala_ctl_exec_raw "$@")" || status=$?
  if (( status >= 125 )); then
    printf 'FAILED docker exec 失敗\n'
    return 4
  fi
  case "$status" in
    0) printf 'OK\n%s\n' "$out" ;;
    3) printf 'REFUSED\n%s\n' "$out" ;;
    5) printf 'FAILED\n%s\n' "$out" ;;
    *) printf 'FAILED\n%s\n' "$out" ;;
  esac
  return "$status"
}

if ! declare -F thala_disk_free_bytes >/dev/null 2>&1; then
  thala_disk_free_bytes() {
    df -B1 --output=avail "$1" | awk 'NR==2 { print $1 }'
  }
fi

thala_ctl_gib_bytes() {
  local gib="$1"
  echo $((gib * 1024 * 1024 * 1024))
}

thala_ctl_disk_paths() {
  if [[ -n "${THALA_HOST_DISK_PATHS:-}" ]]; then
    # shellcheck disable=SC2086
    printf '%s\n' $THALA_HOST_DISK_PATHS
    return 0
  fi
  findmnt -n -t 9p -o TARGET 2>/dev/null || true
  docker info --format '{{.DockerRootDir}}' 2>/dev/null || true
}

thala_ctl_ack_docker_api() {
  local config="${THALA_HOST_ROOT:-}/config/daemon.json"
  [[ -f "$config" ]] || { printf 'false\n'; return 0; }
  python3 - "$config" <<'PY'
import json, sys
try:
    data = json.load(open(sys.argv[1], encoding="utf-8"))
except Exception:
    print("false")
    raise SystemExit
print("true" if data.get("docker_api_reachable_ack") is True else "false")
PY
}

thala_ctl_cap_ok() {
  local cap="${1:-}"
  cap="$(printf '%s' "$cap" | tr 'A-F' 'a-f' | sed 's/^0x//; s/^0*//')"
  [[ "${cap:-0}" == "eb" ]]
}
