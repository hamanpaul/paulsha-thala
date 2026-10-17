#!/usr/bin/env bash
# WP4b container acceptance. Launch halves print 半邊：待 WP8 and are not asserted here.
set -euo pipefail

if (($# != 2)); then
  echo "usage: wp4b.sh CI_RELEASE_IMAGE CI_TEST_IMAGE" >&2
  exit 2
fi

release_image="$1"
test_image="$2"
script_dir="$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd)"
repo_root="$(cd -- "$script_dir/../.." && pwd)"
ctl="$repo_root/scripts/container/thala-ctl"
work_dir="$(mktemp -d)"
created_volumes=0
listener_pid=""

cleanup() {
  if [[ -n "$listener_pid" ]]; then
    kill "$listener_pid" >/dev/null 2>&1 || true
    wait "$listener_pid" >/dev/null 2>&1 || true
  fi
  if [[ "$created_volumes" == 1 ]]; then
    docker volume rm thala-state thala-git thala-claim thala-releases >/dev/null 2>&1 || true
  fi
  docker rm -f "wp4b-$$" >/dev/null 2>&1 || true
  rm -rf "$work_dir"
}
trap cleanup EXIT

command -v docker >/dev/null || { echo "docker is required" >&2; exit 2; }
docker info >/dev/null

check_flavor() {
  local image="$1" expected="$2" actual
  actual="$(docker image inspect --format '{{ index .Config.Labels "thala.flavor" }}' "$image")"
  [[ "$actual" == "$expected" ]] || {
    echo "$image has flavor $actual, expected $expected" >&2
    return 1
  }
}
check_flavor "$release_image" ci-release
check_flavor "$test_image" ci-test

for volume in thala-state thala-git thala-claim thala-releases; do
  if docker volume inspect "$volume" >/dev/null 2>&1; then
    echo "refusing to touch existing volume $volume" >&2
    exit 2
  fi
done

fail() { printf 'FAIL %s\n' "$*" >&2; exit 1; }

run_ctl() {
  local code=0
  ctl_out="$(bash "$ctl" "$@" 2>&1)" || code=$?
  ctl_code="$code"
}

host_root="$work_dir/host"
mkdir -p "$host_root/creds" "$host_root/skills" "$host_root/config"
export THALA_HOST_ROOT="$host_root"
export THALA_IMAGE="$release_image"
export THALA_CONTAINER="wp4b-absent"
export THALA_HOST_ROOT_FSTYPE=ext4
export THALA_HOST_DISK_CRITICAL_GIB=0
export THALA_HOST_DISK_HYSTERESIS_GIB=0
export THALA_HOST_DISK_PATHS="$work_dir"
unset THALA_PREFLIGHT_PROBE || true
unset THALA_HOST_ENV || true

# F-CTL2：--help 集合與用法錯。逾時、docker 失敗的其餘碼由 host fixture 覆蓋；此處補真實 docker logs。
run_ctl --help
[[ "$ctl_code" == 0 ]] || fail "help $ctl_code $ctl_out"
help_line="$(printf '%s\n' "$ctl_out" | sed -n 's/^子命令：//p')"
expected="build preflight up down restart reload init-reset exec exec-root health logs sync-creds sync-skills seed-repo volume-key disk-guard doctor replace restore-backup upgrade-image rollback-image"
[[ "$help_line" == "$expected" ]] || fail "help set: $help_line"
run_ctl nosuch
[[ "$ctl_code" == 2 && "$ctl_out" == FAILED* ]] || fail "unknown $ctl_code $ctl_out"
run_ctl logs
[[ "$ctl_code" == 4 && "$ctl_out" == FAILED* ]] || fail "logs $ctl_code $ctl_out"
printf 'PASS F-CTL2 help/usage/docker-logs\n'

# F-IMG7
run_ctl preflight
if [[ "$ctl_code" == 0 ]]; then
  python3 - <<'PY' &
import socket, sys
sock = socket.socket()
try:
    sock.bind(("0.0.0.0", 2375))
except OSError:
    sys.exit(3)
sock.listen(8)
sys.stdout.write("bound\n")
sys.stdout.flush()
while True:
    conn, _ = sock.accept()
    conn.close()
PY
  listener_pid=$!
  sleep 0.2
  if ! kill -0 "$listener_pid" 2>/dev/null; then
    fail "F-IMG7 could not bind 2375 and the image preflight did not already see docker API"
  fi
  run_ctl preflight
  [[ "$ctl_code" == 3 && "$ctl_out" == REFUSED* ]] || fail "reachable preflight $ctl_code $ctl_out"
  kill "$listener_pid" >/dev/null 2>&1 || true
  wait "$listener_pid" >/dev/null 2>&1 || true
  listener_pid=""
elif [[ "$ctl_code" == 3 && "$ctl_out" == *docker\ API* ]]; then
  :
else
  fail "initial preflight $ctl_code $ctl_out"
fi
printf '%s\n' '{"docker_api_reachable_ack":true}' > "$host_root/config/daemon.json"
if [[ -z "$listener_pid" ]]; then
  python3 - <<'PY' &
import socket
sock = socket.socket()
try:
    sock.bind(("0.0.0.0", 2375))
except OSError:
    raise SystemExit(0)
sock.listen(8)
while True:
    conn, _ = sock.accept()
    conn.close()
PY
  listener_pid=$!
  sleep 0.2
fi
run_ctl preflight
[[ "$ctl_code" == 0 && "$ctl_out" == OK* ]] || fail "acked preflight $ctl_code $ctl_out"
if [[ -n "$listener_pid" ]]; then
  kill "$listener_pid" >/dev/null 2>&1 || true
  wait "$listener_pid" >/dev/null 2>&1 || true
  listener_pid=""
fi
rm -f "$host_root/config/daemon.json"
printf 'PASS F-IMG7\n'
printf '半邊：待 WP8：F-IMG7 的 daemon 啟動與 doctor DockerApiReachable、thala health 退出 1\n'

# ci-test 與 9p 在建立 volume 之前拒絕。
export THALA_PREFLIGHT_PROBE=$'api=ok\nhidepid=0\ncap=eb\nsocks=0'
export THALA_IMAGE="$test_image"
run_ctl up --fresh
[[ "$ctl_code" == 3 && "$ctl_out" == REFUSED* ]] || fail "ci-test up $ctl_code $ctl_out"
docker volume inspect thala-state >/dev/null 2>&1 && fail "ci-test refusal created a volume"
export THALA_IMAGE="$release_image"
export THALA_HOST_ROOT_FSTYPE=9p
run_ctl up --fresh
[[ "$ctl_code" == 3 && "$ctl_out" == *9p* ]] || fail "9p up $ctl_code $ctl_out"
export THALA_HOST_ROOT_FSTYPE=ext4

# F-CTL4 拒絕路徑。成功重建容器並等到 healthy 要 launch，半邊待 WP8。
for volume in thala-state thala-git thala-claim thala-releases; do
  docker volume create --label thala.installer-run=R1 --label thala.wp4b=1 "$volume" >/dev/null
done
created_volumes=1
run_ctl up --resume-fresh --installer-run R2
[[ "$ctl_code" == 3 && "$ctl_out" == REFUSED* ]] || fail "label mismatch $ctl_code $ctl_out"
docker inspect "$THALA_CONTAINER" >/dev/null 2>&1 && fail "label mismatch started a container"
printf '%s\n' '{"key":"vol-key","state":"complete"}' > "$work_dir/volume-set.json"
docker run --rm --network none --entrypoint /bin/sh \
  --mount type=volume,src=thala-git,dst=/git \
  --mount "type=bind,src=$work_dir/volume-set.json,dst=/tmp/volume-set.json,readonly" \
  "$release_image" -c 'cp /tmp/volume-set.json /git/volume-set.json'
run_ctl up --resume-fresh --installer-run R1 --expect-volume-key wrong-key
[[ "$ctl_code" == 3 && "$ctl_out" == REFUSED* ]] || fail "volume key $ctl_code $ctl_out"
docker volume rm thala-state thala-git thala-claim thala-releases >/dev/null
for volume in thala-state thala-git thala-claim thala-releases; do
  docker volume create --label thala.wp4b=1 "$volume" >/dev/null
done
run_ctl up --resume-fresh --installer-run R1
[[ "$ctl_code" == 3 && "$ctl_out" == REFUSED* ]] || fail "unlabeled $ctl_code $ctl_out"
printf 'PASS F-CTL4 refusals\n'
printf '半邊：待 WP8：F-CTL4 沿用 volume 後重建容器並等到 healthy\n'

# volume 不存在。
docker volume rm thala-state thala-git thala-claim thala-releases >/dev/null
created_volumes=1
run_ctl volume-key
[[ "$ctl_code" == 4 && "$ctl_out" == FAILED* ]] || fail "volume-key $ctl_code $ctl_out"
printf 'PASS volume-key missing\n'

# F-DOC9 的 host 拒絕。gate 開閉與 launch 暫停要執行中的 daemon。
export THALA_HOST_DISK_CRITICAL_GIB=1000000
export THALA_HOST_DISK_HYSTERESIS_GIB=1
run_ctl disk-guard
[[ "$ctl_code" == 3 && "$ctl_out" == REFUSED* ]] || fail "disk-guard $ctl_code $ctl_out"
run_ctl up --fresh
[[ "$ctl_code" == 3 && "$ctl_out" == REFUSED* ]] || fail "up disk $ctl_code $ctl_out"
docker volume inspect thala-state >/dev/null 2>&1 && fail "low disk created a volume"
printf 'PASS F-DOC9 host refusal\n'
printf '半邊：待 WP8：F-DOC9 HostDiskLow 開閉與新 launch 暫停\n'
printf '半邊：待 WP8：F-CTL1、F-CTL5、F-CTL6、F-CTL7 的容器內 job、drain 與 credential_poll\n'
printf '半邊：待 WP8：F-INIT6 容器內 thala health；Linux 半邊在 cargo fixture\n'
printf '半邊：待 WP8：F-DOC7 執行中容器的 host 補充\n'
printf '半邊：待 WP13：F-DOC7 critical_pauses_launch=false\n'
printf 'PASS wp4b safe container cases\n'
