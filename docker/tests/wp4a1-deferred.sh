#!/usr/bin/env bash
set -euo pipefail

if (($# != 3)); then
  echo "usage: wp4a1-deferred.sh CI_RELEASE_IMAGE CI_TEST_IMAGE WORK_DIR" >&2
  exit 2
fi

release_image="$1"
test_image="$2"
work_dir="$3"
script_dir="$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd)"
repo_root="$(cd -- "$script_dir/../.." && pwd)"
declare -a passed=() deferred=() volumes=()
active_container=""
state_volume="" git_volume="" claim_volume="" releases_volume=""

mark_passed() { passed+=("$1"); }
mark_deferred() {
  deferred+=("$1 ($2)")
  echo "DEFERRED($2): $1"
}

cleanup_runtime() {
  if [[ -n "$active_container" ]]; then
    docker rm -f "$active_container" >/dev/null 2>&1 || true
    active_container=""
  fi
}

cleanup() {
  stop_docker_api_listener
  cleanup_runtime
  if ((${#volumes[@]})); then docker volume rm "${volumes[@]}" >/dev/null 2>&1 || true; fi
}
trap cleanup EXIT

new_volumes() {
  local prefix="$1" suffix name
  cleanup_runtime
  if ((${#volumes[@]})); then docker volume rm "${volumes[@]}" >/dev/null; fi
  volumes=()
  for suffix in state git claim releases; do
    name="${prefix}-${suffix}-$$"
    docker volume create "$name" >/dev/null
    volumes+=("$name")
  done
  state_volume="${prefix}-state-$$"
  git_volume="${prefix}-git-$$"
  claim_volume="${prefix}-claim-$$"
  releases_volume="${prefix}-releases-$$"
}

prepare_config() {
  local image="$1" directory="$2" with_job="$3"
  mkdir -p "$directory"
  docker run --rm --network none --entrypoint /bin/cat "$image" \
    /opt/thala/daemon.default.json > "$directory/daemon.json"
  python3 - "$directory/daemon.json" "$with_job" <<'PY'
import json
import pathlib
import sys

path = pathlib.Path(sys.argv[1])
config = json.loads(path.read_text())
if sys.argv[2] == 'yes':
    config['tick_interval_ms'] = 250
    config['inherited_env'].update({
        'THALA_FAKE_SCENARIO': '/claim/wp4a1-fixtures/scenario.json',
        'THALA_FAKE_CHILD_SETSID': '1',
        'THALA_FAKE_DESCENDANT_READY': '/dev/shm/wp4a1-child.pid',
    })
path.write_text(json.dumps(config, indent=2, sort_keys=True) + '\n')
PY
}

prepare_initialized_volumes() {
  local image="$1" config_dir="$2" created_unix
  fixture_volume_set_key="$(python3 -c 'import secrets; print(secrets.token_hex(16))')"
  created_unix="$(date +%s)"
  docker run --rm -i --network none \
    --mount "type=volume,src=$state_volume,dst=/state" \
    --mount "type=volume,src=$git_volume,dst=/git" \
    --mount "type=volume,src=$claim_volume,dst=/claim" \
    --mount "type=volume,src=$releases_volume,dst=/releases" \
    --env "THALA_FIXTURE_VOLUME_SET_KEY=$fixture_volume_set_key" \
    --env "THALA_FIXTURE_CREATED_UNIX=$created_unix" \
    --entrypoint python3 "$image" - <<'PY'
import json
import os
from pathlib import Path

record = {
    "key": os.environ["THALA_FIXTURE_VOLUME_SET_KEY"],
    "state": "initializing",
    "created_unix": int(os.environ["THALA_FIXTURE_CREATED_UNIX"]),
}
for name in ("state", "git", "claim", "releases"):
    root = Path("/") / name
    root.mkdir(parents=True, exist_ok=True)
    if name == "state":
        os.chown(root, 23003, 23003)
        root.chmod(0o700)
    else:
        os.chown(root, 0, 0)
        root.chmod(0o755)
    path = root / "volume-set.json"
    temporary = root / "volume-set.json.tmp"
    temporary.write_text(json.dumps(record, sort_keys=True) + "\n")
    temporary.chmod(0o600 if name == "state" else 0o644)
    if name == "state":
        os.chown(temporary, 23003, 23003)
    os.replace(temporary, path)
PY
  docker run --rm --network none --user 23003:23003 \
    --mount "type=volume,src=$state_volume,dst=/state" \
    --mount "type=bind,src=$config_dir,dst=/etc/thala,readonly" \
    --env THALA_CONFIG=/etc/thala/daemon.json \
    --entrypoint /opt/thala/bin/thala-core "$image" \
    --init --volume-set-key "$fixture_volume_set_key"
}

init_repo() {
  docker run --rm --network none --mount "type=volume,src=$git_volume,dst=/git" \
    --entrypoint /bin/sh "$release_image" -ec \
    'mkdir -p /git/repo; chown -R 23003:23003 /git/repo; runuser -u thala-core -- sh -ec "git -C /git/repo init -q; mkdir -p /git/repo/.git/worktrees /git/repo/.git/logs"'
}

seed_claim_fixture() {
  local source_dir="$1"
  docker run --rm --network none --mount "type=volume,src=$claim_volume,dst=/claim" \
    --mount "type=bind,src=$source_dir,dst=/fixture,readonly" \
    --entrypoint /bin/sh "$release_image" -ec \
    'mkdir -p /claim/wp4a1-fixtures; cp /fixture/* /claim/wp4a1-fixtures/; chmod 0644 /claim/wp4a1-fixtures/*'
}

start_runtime() {
  local name="$1" image="$2" config_dir="$3" credentials_dir="$4" network="${5:-none}"
  cleanup_runtime
  active_container="$name"
  docker run -d --name "$name" --network "$network" --read-only \
    --security-opt=no-new-privileges --cap-drop=ALL \
    --cap-add=DAC_OVERRIDE --cap-add=SETUID --cap-add=SETGID \
    --cap-add=CHOWN --cap-add=FOWNER --cap-add=KILL \
    --tmpfs /run/thala:rw,nosuid,nodev,mode=0755 \
    --tmpfs /tmp:rw,nosuid,nodev,mode=1777 \
    --mount "type=volume,src=$state_volume,dst=/state" \
    --mount "type=volume,src=$git_volume,dst=/git" \
    --mount "type=volume,src=$claim_volume,dst=/claim" \
    --mount "type=volume,src=$releases_volume,dst=/releases" \
    --mount "type=bind,src=$config_dir,dst=/etc/thala,readonly" \
    --mount "type=bind,src=$credentials_dir,dst=/run/thala-cred-src,readonly" \
    --env THALA_CONFIG=/etc/thala/daemon.json "$image" >/dev/null
}

docker_bridge_gateway() {
  docker network inspect bridge --format '{{(index .IPAM.Config 0).Gateway}}'
}

start_docker_api_listener() {
  local gateway="$1" name="$2"
  local ready_file="$work_dir/$name.ready" log_file="$work_dir/$name.log"
  docker_api_listener_connections_file="$work_dir/$name.connections"
  rm -f "$ready_file" "$log_file" "$docker_api_listener_connections_file"
  python3 -u - "$gateway" "$ready_file" "$docker_api_listener_connections_file" >"$log_file" 2>&1 <<'PY' &
import pathlib
import socket
import sys

gateway, ready_file, connections_file = sys.argv[1:]
server = socket.socket(socket.AF_INET, socket.SOCK_STREAM)
server.setsockopt(socket.SOL_SOCKET, socket.SO_REUSEADDR, 1)
server.bind((gateway, 2375))
server.listen(32)
pathlib.Path(ready_file).write_text("ready\n")
while True:
    connection, _ = server.accept()
    with open(connections_file, 'a') as output:
        output.write('connected\n')
    connection.close()
PY
  docker_api_listener_pid=$!
  for _ in $(seq 1 100); do
    [[ -s "$ready_file" ]] && return 0
    if ! kill -0 "$docker_api_listener_pid" 2>/dev/null; then
      cat "$log_file" >&2 || true
      echo "could not open fake Docker API endpoint at $gateway:2375" >&2
      return 1
    fi
    sleep 0.05
  done
  cat "$log_file" >&2 || true
  echo "timed out opening fake Docker API endpoint at $gateway:2375" >&2
  return 1
}

stop_docker_api_listener() {
  if [[ -n "${docker_api_listener_pid:-}" ]]; then
    kill "$docker_api_listener_pid" 2>/dev/null || true
    wait "$docker_api_listener_pid" 2>/dev/null || true
    docker_api_listener_pid=""
  fi
}

docker_api_listener_connection_count() {
  if [[ -s "${docker_api_listener_connections_file:-}" ]]; then
    wc -l < "$docker_api_listener_connections_file"
  else
    printf '0\n'
  fi
}

doctor_has_entry() {
  local name="$1" kind="$2"
  docker exec "$name" python3 -c 'import json,sys
entries=json.load(open("/state/daemon-doctor.json"))
raise SystemExit(0 if any(entry["kind"] == sys.argv[1] for entry in entries) else 1)' "$kind" \
    >/dev/null 2>&1
}

wait_for_doctor_entries() {
  local name="$1" attempt kind complete
  shift
  for attempt in $(seq 1 600); do
    complete=1
    for kind in "$@"; do
      if ! doctor_has_entry "$name" "$kind"; then
        complete=0
        break
      fi
    done
    (( complete == 1 )) && return 0
    sleep 0.05
  done
  docker logs "$name" >&2 || true
  echo "$name doctor output did not contain: $*" >&2
  return 1
}

wait_for_container_log() {
  local name="$1" pattern="$2"
  for _ in $(seq 1 300); do
    if docker logs "$name" 2>&1 | grep -Fq -- "$pattern"; then return 0; fi
    sleep 0.1
  done
  docker logs "$name" >&2 || true
  echo "$name logs did not contain: $pattern" >&2
  return 1
}

docker_api_gate_is_open() {
  local name="$1"
  docker exec --user thala-core "$name" python3 -c 'import sqlite3
db=sqlite3.connect("/state/state.db", timeout=5)
print("yes" if db.execute("SELECT 1 FROM dispatch_gates WHERE reason=? AND closed_seq IS NULL", ("docker_api_reachable",)).fetchone() else "no")' \
    2>/dev/null
}

ready_job_ref() {
  local name="$1" claim="$2"
  docker exec --user thala-core "$name" python3 -c 'import sqlite3,sys
db=sqlite3.connect("/state/state.db", timeout=5)
row=db.execute("SELECT job_id,attempt FROM jobs WHERE claim_id=? AND is_current=1 AND state=\"ready\" AND launch_pending_seq IS NULL AND runtime_instance_id IS NULL AND pid IS NULL ORDER BY created_seq DESC LIMIT 1", (sys.argv[1],)).fetchone()
if row: print(f"{row[0]}|{row[1]}")' "$claim" 2>/dev/null || true
}

launched_job_ref() {
  local name="$1" claim="$2"
  docker exec --user thala-core "$name" python3 -c 'import sqlite3,sys
db=sqlite3.connect("/state/state.db", timeout=5)
row=db.execute("SELECT job_id,attempt,pid,process_start_time FROM jobs WHERE claim_id=? AND is_current=1 AND state=\"launched\" AND launch_pending_seq IS NOT NULL AND runtime_instance_id IS NOT NULL AND pid IS NOT NULL AND process_start_time IS NOT NULL ORDER BY created_seq DESC LIMIT 1", (sys.argv[1],)).fetchone()
if row: print("|".join(map(str,row)))' "$claim" 2>/dev/null || true
}

assert_live_launch_process() {
  local name="$1" launch_ref="$2" job_id attempt pid start_time
  IFS='|' read -r job_id attempt pid start_time <<< "$launch_ref"
  docker exec -i "$name" python3 - "$job_id" "$attempt" "$pid" "$start_time" <<'PY'
import pathlib
import sys

job_id, attempt, pid, expected_start = sys.argv[1:]
process = pathlib.Path('/proc') / pid
stat = process.joinpath('stat').read_text()
fields = stat[stat.rfind(')') + 2:].split()
actual_start = fields[19]
status = process.joinpath('status').read_text().splitlines()
uid = int(next(line.split()[1] for line in status if line.startswith('Uid:')))
cmdline = process.joinpath('cmdline').read_bytes()
values = {}
for line in pathlib.Path('/usr/share/thala/uids.env').read_text().splitlines():
    line = line.strip()
    if line and not line.startswith('#'):
        key, value = line.split('=', 1)
        values[key] = value
builder_uids = {int(value) for value in values['THALA_BUILDER_UIDS'].split()}
assert actual_start == expected_start, (pid, actual_start, expected_start)
assert uid in builder_uids, (uid, builder_uids)
assert cmdline, f'/proc/{pid}/cmdline is empty'
print(f'launch record {job_id}@{attempt} has live PID {pid} with start time {actual_start} and builder UID {uid}')
PY
}

wait_ready() {
  local name="$1" attempt running
  for attempt in $(seq 1 120); do
    if docker exec "$name" test -s /state/daemon-ready.json >/dev/null 2>&1; then return 0; fi
    running="$(docker inspect --format '{{.State.Running}}' "$name" 2>/dev/null || true)"
    if [[ "$running" != true ]]; then
      docker logs "$name" >&2 || true
      echo "$name exited before daemon-ready.json was written" >&2
      return 1
    fi
    sleep 1
  done
  docker logs "$name" >&2 || true
  echo "timed out waiting for $name daemon-ready.json" >&2
  return 1
}

daemon_pid() {
  docker exec "$1" python3 -c 'import pathlib
for entry in pathlib.Path("/proc").iterdir():
    if not entry.name.isdigit(): continue
    try:
        cmd = (entry / "cmdline").read_bytes()
    except OSError:
        continue
    if cmd.split(b"\0", 1)[0] == b"/opt/thala/bin/thala-daemon":
        print(entry.name)
        break'
}

process_snapshot() {
  docker exec "$1" python3 -c 'import pathlib
items = {}
for entry in pathlib.Path("/proc").iterdir():
    if not entry.name.isdigit(): continue
    try:
        status = (entry / "status").read_text().splitlines()
        ppid = int(next(line.split()[1] for line in status if line.startswith("PPid:")))
        cmd = (entry / "cmdline").read_bytes()
        comm = (entry / "comm").read_text().strip()
    except (OSError, StopIteration, ValueError):
        continue
    if comm == "thala-init": items["init"] = (int(entry.name), ppid)
    if cmd.split(b"\0", 1)[0] == b"/opt/thala/bin/thala-daemon": items["daemon"] = (int(entry.name), ppid)
    if cmd.split(b"\0", 1)[0] == b"/opt/thala/bin/thala-core": items["core"] = (int(entry.name), ppid)
init = items.get("init", (0, 0))
daemon = items.get("daemon", (0, 0))
core = items.get("core", (0, 0))
print(init[0], init[1], daemon[0], daemon[1], core[0], core[1], pathlib.Path("/proc/1/comm").read_text().strip())'
}

core_pid() {
  docker exec "$1" python3 -c 'import pathlib
for entry in pathlib.Path("/proc").iterdir():
    if not entry.name.isdigit(): continue
    try:
        cmd = (entry / "cmdline").read_bytes()
    except OSError:
        continue
    if cmd.split(b"\0", 1)[0] == b"/opt/thala/bin/thala-core":
        print(entry.name)
        break'
}

wait_new_daemon() {
  local name="$1" old_pid="$2" attempt current
  for attempt in $(seq 1 900); do
    current="$(daemon_pid "$name" 2>/dev/null || true)"
    if [[ "$current" =~ ^[0-9]+$ && "$current" != "$old_pid" ]]; then return 0; fi
    sleep 0.1
  done
  docker logs "$name" >&2 || true
  echo "$name daemon did not restart after pid $old_pid" >&2
  return 1
}

wait_health() {
  local name="$1" wanted_state="$2" minimum_starts="$3" attempt
  for attempt in $(seq 1 900); do
    if docker exec "$name" python3 -c 'import json,sys
health=json.load(open("/run/thala/init-health.json"))
raise SystemExit(0 if health["state"] == sys.argv[1] and health["daemon_starts"] >= int(sys.argv[2]) else 1)' \
      "$wanted_state" "$minimum_starts" >/dev/null 2>&1; then return 0; fi
    sleep 0.1
  done
  docker logs "$name" >&2 || true
  echo "$name init-health.json did not reach state=$wanted_state daemon_starts>=$minimum_starts" >&2
  return 1
}

# F-C8C5: SYS_ADMIN and SETPCAP exist only long enough to remount proc and
# remove both capabilities from the bounding and inheritable sets.
c8c5_name="thala-wp4a1-c8c5-$$"
c8c5_script="$work_dir/wp4a1-c8c5-entrypoint.sh"
cat > "$c8c5_script" <<'SH'
#!/bin/sh
set -eu
if ! mount -o remount,hidepid=2 /proc 2>/tmp/c8c5-remount.err; then
  echo 'F-C8C5 prerequisite failure: unable to remount /proc with hidepid=2'
  grep ' /proc ' /proc/mounts || true
  cat /tmp/c8c5-remount.err || true
  exit 79
fi
proc_mount="$(grep ' /proc ' /proc/mounts | head -n 1)"
proc_options="$(awk '$2 == "/proc" { print $4; exit }' /proc/mounts)"
case ",$proc_options," in
  *,hidepid=2,*|*,hidepid=invisible,*) ;;
  *)
    echo "F-C8C5 prerequisite failure: /proc mount options lack hidepid=2 or hidepid=invisible: $proc_options"
    printf '%s\n' "$proc_mount"
    exit 79
    ;;
esac
printf 'F-C8C5 remounted /proc: %s\n' "$proc_mount"
/usr/bin/setpriv --bounding-set=-sys_admin,-setpcap --inh-caps=-sys_admin,-setpcap -- \
  /bin/sh -c 'grep "^CapBnd:" /proc/self/status; exec /usr/bin/tini -s -- /opt/thala/bin/thala-init'
SH
active_container="$c8c5_name"
if ! docker run -d --name "$c8c5_name" --read-only \
  --security-opt=no-new-privileges --security-opt apparmor=unconfined --cap-drop=ALL \
  --cap-add=DAC_OVERRIDE --cap-add=SETUID --cap-add=SETGID \
  --cap-add=CHOWN --cap-add=FOWNER --cap-add=KILL \
  --cap-add=SYS_ADMIN --cap-add=SETPCAP \
  --tmpfs /run/thala:rw,nosuid,nodev,mode=0755 \
  --tmpfs /tmp:rw,nosuid,nodev,mode=1777 \
  --mount "type=bind,src=$c8c5_script,dst=/tmp/wp4a1-c8c5-entrypoint.sh,readonly" \
  --entrypoint /bin/sh "$release_image" /tmp/wp4a1-c8c5-entrypoint.sh >/dev/null; then
  echo 'F-C8C5 could not start the dedicated SYS_ADMIN fixture container' >&2
  exit 1
fi
c8c5_complete=0
for _ in $(seq 1 300); do
  c8c5_logs="$(docker logs "$c8c5_name" 2>&1 || true)"
  if grep -Fq 'F-C8C5 prerequisite failure:' <<< "$c8c5_logs"; then
    printf '%s\n' "$c8c5_logs" >&2
    echo 'F-C8C5 failed: fixture environment did not permit the required proc remount' >&2
    exit 1
  fi
  if grep -Fq 'container preflight failed:' <<< "$c8c5_logs"; then
    if ! grep -Fq '容器 /proc 不可讀' <<< "$c8c5_logs"; then
      printf '%s\n' "$c8c5_logs" >&2
      echo 'F-C8C5 daemon refused for a reason other than unreadable /proc' >&2
      exit 1
    fi
    if ! grep -Fq 'F-C8C5 remounted /proc:' <<< "$c8c5_logs"; then
      printf '%s\n' "$c8c5_logs" >&2
      echo 'F-C8C5 daemon check ran without evidence of the hidepid=2 remount' >&2
      exit 1
    fi
    c8c5_complete=1
    break
  fi
  if [[ "$(docker inspect --format '{{.State.Running}}' "$c8c5_name" 2>/dev/null || true)" != true ]]; then
    printf '%s\n' "$c8c5_logs" >&2
    echo 'F-C8C5 fixture container exited before daemon preflight recorded its refusal' >&2
    exit 1
  fi
  sleep 0.1
done
if (( c8c5_complete != 1 )); then
  docker logs "$c8c5_name" >&2 || true
  echo 'F-C8C5 timed out waiting for daemon to refuse unreadable /proc' >&2
  exit 1
fi
mark_passed F-C8C5
cleanup_runtime

if [[ "${WP4A2_READY:-0}" == 1 ]]; then
  # Container half of F-C8C3: recreate a fresh PID namespace and force its
  # first child to reuse PID 2 while preserving the old process identity.
  new_volumes wp4a1-c8c3
  c8c3_script="$work_dir/wp4a1-c8c3.py"
  cat > "$c8c3_script" <<'PY'
import json
import os
import pathlib
import signal
import sys
import time

mode = sys.argv[1]
record_path = pathlib.Path('/claim/c8c3-process.json')
if mode == 'new':
    time.sleep(0.05)
pid = os.fork()
if pid == 0:
    os.execl('/bin/sleep', 'sleep', '600')
stat = pathlib.Path(f'/proc/{pid}/stat').read_text()
fields = stat[stat.rfind(')') + 2:].split()
identity = {'pid': pid, 'start_time': int(fields[19])}
if mode == 'old':
    record_path.write_text(json.dumps(identity, sort_keys=True) + '\n')
    print(f'F-C8C3 old process identity: {identity}', flush=True)
else:
    previous = json.loads(record_path.read_text())
    assert identity['pid'] == previous['pid'] == 2, (previous, identity)
    assert identity['start_time'] != previous['start_time'], (previous, identity)
    print(f'F-C8C3 reused PID {identity["pid"]} with a new process start time', flush=True)
while True:
    signal.pause()
PY
  docker run -d --name "thala-wp4a1-c8c3-old-$$" --read-only \
    --security-opt=no-new-privileges --cap-drop=ALL \
    --mount "type=volume,src=$claim_volume,dst=/claim" \
    --mount "type=bind,src=$c8c3_script,dst=/tmp/wp4a1-c8c3.py,readonly" \
    --entrypoint python3 "$release_image" /tmp/wp4a1-c8c3.py old >/dev/null
  active_container="thala-wp4a1-c8c3-old-$$"
  for _ in $(seq 1 100); do
    if docker exec "$active_container" test -s /claim/c8c3-process.json >/dev/null 2>&1; then break; fi
    sleep 0.05
  done
  docker exec "$active_container" test -s /claim/c8c3-process.json || {
    docker logs "$active_container" >&2 || true
    echo 'F-C8C3 old container did not record the child process identity' >&2
    exit 1
  }
  cleanup_runtime
  docker run -d --name "thala-wp4a1-c8c3-new-$$" --read-only \
    --security-opt=no-new-privileges --cap-drop=ALL \
    --mount "type=volume,src=$claim_volume,dst=/claim" \
    --mount "type=bind,src=$c8c3_script,dst=/tmp/wp4a1-c8c3.py,readonly" \
    --entrypoint python3 "$release_image" /tmp/wp4a1-c8c3.py new >/dev/null
  active_container="thala-wp4a1-c8c3-new-$$"
  wait_for_container_log "$active_container" 'F-C8C3 reused PID 2 with a new process start time'
  mark_passed 'F-C8C3 container half'
  cleanup_runtime
else
  mark_deferred 'F-C8C3 container half' WP4a-2
fi

if [[ "${WP4A2_READY:-0}" == 1 ]]; then
  new_volumes wp4a1-image-init
  empty_credentials="$work_dir/wp4a1-empty-credentials"
  mkdir -p "$empty_credentials"
  config_dir="$work_dir/wp4a1-runtime-config"
  prepare_config "$release_image" "$config_dir" no
  prepare_initialized_volumes "$release_image" "$config_dir"
  init_repo
  start_runtime "thala-wp4a1-real-$$" "$release_image" "$config_dir" "$empty_credentials"
  runtime_name="$active_container"
  wait_ready "$runtime_name"

  discovery_result=""
  for _ in $(seq 1 120); do
    discovery_result="$(docker exec --user thala-core "$runtime_name" python3 -c 'import json,sqlite3
db=sqlite3.connect("/state/state.db", timeout=5)
rows=db.execute("SELECT body_json FROM snapshots WHERE kind=\"agent_capability\" ORDER BY observed_seq DESC").fetchall()
for (body,) in rows:
    snapshot=json.loads(body).get("agent_capability", {})
    for record in snapshot.get("discovered", []):
        if record.get("harness") == "codex" and record.get("cli_present") is True:
            print("codex-cli-present")
            raise SystemExit(0)
raise SystemExit(1)' 2>/dev/null || true)"
    [[ "$discovery_result" == codex-cli-present ]] && break
    sleep 1
  done
  [[ "$discovery_result" == codex-cli-present ]] || {
    docker logs "$runtime_name" >&2 || true
    echo 'F-IMG8 formal daemon discovery did not persist codex cli_present=true' >&2
    exit 1
  }
  mark_passed F-IMG8

  read -r init_pid init_ppid daemon daemon_ppid core core_ppid pid1_comm <<<"$(process_snapshot "$runtime_name")"
  [[ "$init_pid" =~ ^[0-9]+$ && "$daemon" =~ ^[0-9]+$ && "$core" =~ ^[0-9]+$ ]] || {
    echo "real daemon topology is incomplete: init=$init_pid daemon=$daemon core=$core" >&2
    exit 1
  }
  [[ "$init_pid" != 1 && "$init_ppid" == 1 && "$pid1_comm" == tini ]] || {
    echo "F-INIT4 failed: init=$init_pid init_ppid=$init_ppid pid1=$pid1_comm" >&2
    exit 1
  }
  [[ "$daemon_ppid" == "$init_pid" && "$core_ppid" == "$daemon" ]] || {
    echo "F-INIT4 failed: daemon ppid=$daemon_ppid init=$init_pid; Core ppid=$core_ppid daemon=$daemon" >&2
    exit 1
  }
  mark_passed F-INIT4
  instance_before="$(docker exec "$runtime_name" cat /run/thala/instance-id)"

  docker exec "$runtime_name" /bin/kill -9 "$daemon"
  wait_new_daemon "$runtime_name" "$daemon"
  for _ in $(seq 1 100); do
    orphan_ppid="$(docker exec "$runtime_name" python3 -c "import pathlib; print(next(int(line.split()[1]) for line in pathlib.Path('/proc/$core/status').read_text().splitlines() if line.startswith('PPid:')))" 2>/dev/null || true)"
    [[ "$orphan_ppid" == 1 ]] && break
    sleep 0.1
  done
  [[ "$orphan_ppid" == 1 ]] || {
    echo "F-INIT5 failed: daemon child Core pid $core was adopted by $orphan_ppid instead of PID 1" >&2
    exit 1
  }
  mark_passed F-INIT5

  for _ in 1 2; do
    old_pid="$(daemon_pid "$runtime_name")"
    docker exec "$runtime_name" /bin/kill -9 "$old_pid"
    wait_new_daemon "$runtime_name" "$old_pid"
    [[ "$(docker exec "$runtime_name" cat /run/thala/instance-id)" == "$instance_before" ]] || {
      echo 'F-C8B2 failed: daemon restart changed the runtime instance id' >&2
      exit 1
    }
  done
  docker exec "$runtime_name" rm -f /state/daemon-ready.json
  docker restart --time 60 "$runtime_name" >/dev/null
  wait_ready "$runtime_name"
  instance_after="$(docker exec "$runtime_name" cat /run/thala/instance-id)"
  [[ "$instance_after" != "$instance_before" ]] || {
    echo 'F-C8B2 failed: container restart preserved the runtime instance id' >&2
    exit 1
  }
  mark_passed F-C8B2
  cleanup_runtime
else
  mark_deferred 'F-IMG8 discovery, F-INIT4/5 real daemon, F-C8B2 real daemon' WP4a-2
fi

if [[ "${WP4A2_READY:-0}" == 1 ]]; then
  # This live daemon case needs the Core-owned database and root layout from WP4a-2.
  new_volumes wp4a1-doctor-loop
  empty_credentials="$work_dir/wp4a1-doctor-credentials"
  mkdir -p "$empty_credentials"
  doctor_config_dir="$work_dir/wp4a1-doctor-config"
  prepare_config "$test_image" "$doctor_config_dir" no
  python3 - "$doctor_config_dir/daemon.json" <<'PY'
import json
import pathlib
import sys

path = pathlib.Path(sys.argv[1])
config = json.loads(path.read_text())
config['docker_api_reachable_ack'] = True
config['docker_probe_secs'] = 1
config['tick_interval_ms'] = 20
path.write_text(json.dumps(config, indent=2, sort_keys=True) + '\n')
PY
  prepare_initialized_volumes "$test_image" "$doctor_config_dir"
  init_repo
  bridge_gateway="$(docker_bridge_gateway)"
  start_docker_api_listener "$bridge_gateway" wp4a1-doctor-api
  doctor_container="thala-wp4a1-doctor-$$"
  active_container="$doctor_container"
  docker run -d --name "$doctor_container" --network bridge --read-only \
    --security-opt=no-new-privileges --cap-drop=ALL \
    --cap-add=DAC_OVERRIDE --cap-add=SETUID --cap-add=SETGID \
    --cap-add=CHOWN --cap-add=FOWNER --cap-add=KILL \
    --tmpfs /run/thala:rw,nosuid,nodev,mode=0755 \
    --tmpfs /tmp:rw,nosuid,nodev,mode=1777 \
    --mount "type=volume,src=$state_volume,dst=/state" \
    --mount "type=volume,src=$git_volume,dst=/git" \
    --mount "type=volume,src=$claim_volume,dst=/claim" \
    --mount "type=volume,src=$releases_volume,dst=/releases" \
    --mount "type=bind,src=$doctor_config_dir,dst=/etc/thala,readonly" \
    --mount "type=bind,src=$empty_credentials,dst=/run/thala-cred-src,readonly" \
    --env THALA_CONFIG=/etc/thala/daemon.json \
    --env THALA_RUNTIME_INSTANCE_ID=ci-wp4a1-doctor-loop \
    --env THALA_TEST_CORE_RESTART_WINDOW_MS=600000 \
    --env THALA_TEST_CORE_RESTART_INITIAL_BACKOFF_MS=1 \
    --env THALA_TEST_CORE_RESTART_MAX_BACKOFF_MS=1 \
    --env THALA_TEST_DAEMON_TICK_INTERVAL_MS=20 \
    --entrypoint /opt/thala/bin/thala-daemon "$test_image" >/dev/null
  wait_ready "$doctor_container"
  wait_for_doctor_entries "$doctor_container" docker_api_reachable
  wait_for_container_log "$doctor_container" 'Docker API is reachable and explicitly acknowledged'

  exhausted=0
  for restart in $(seq 1 20); do
    current_core="$(core_pid "$doctor_container" 2>/dev/null || true)"
    if [[ ! "$current_core" =~ ^[0-9]+$ ]]; then
      docker logs "$doctor_container" >&2 || true
      echo "doctor-loop fixture could not find Core for restart $restart" >&2
      exit 1
    fi
    docker exec "$doctor_container" /bin/kill -9 "$current_core"
    for _ in $(seq 1 500); do
      if doctor_has_entry "$doctor_container" core_restarts_exhausted; then
        exhausted=1
        break
      fi
      next_core="$(core_pid "$doctor_container" 2>/dev/null || true)"
      if [[ "$next_core" =~ ^[0-9]+$ && "$next_core" != "$current_core" ]]; then
        break
      fi
      sleep 0.02
    done
    (( exhausted == 1 )) && break
  done
  (( exhausted == 1 )) || {
    docker logs "$doctor_container" >&2 || true
    echo 'doctor-loop fixture did not reach core_restarts_exhausted' >&2
    exit 1
  }

  docker exec -i "$doctor_container" python3 - <<'PY'
import json
import pathlib
import time

doctor = pathlib.Path('/state/daemon-doctor.json')
deadline = time.monotonic() + 30
mtimes = set()
while time.monotonic() < deadline and len(mtimes) < 3:
    try:
        entries = json.loads(doctor.read_text())
    except (OSError, json.JSONDecodeError):
        time.sleep(0.02)
        continue
    by_kind = {entry['kind']: entry for entry in entries}
    assert 'docker_api_reachable' in by_kind, entries
    assert by_kind['docker_api_reachable']['detail'].startswith('error:'), entries
    assert 'core_restarts_exhausted' in by_kind, entries
    mtimes.add(doctor.stat().st_mtime_ns)
    time.sleep(0.03)
assert len(mtimes) >= 3, f'doctor output did not update across ticks: {mtimes}'
print('F-DOCTOR-MAIN-LOOP: docker_api_reachable and core_restarts_exhausted persisted across three updates')
PY
  mark_passed F-DOCTOR-MAIN-LOOP
  stop_docker_api_listener
  cleanup_runtime
else
  mark_deferred F-DOCTOR-MAIN-LOOP WP4a-2
fi

if [[ "${WP8_READY:-0}" == 1 ]]; then
  new_volumes wp4a1-init2
  fixture_dir="$work_dir/wp4a1-init2-fixtures"
  config_dir="$work_dir/wp4a1-init2-config"
  mkdir -p "$fixture_dir"
  cp "$repo_root/docker/tests/fixtures/wp4a1-init2-submit.json" "$fixture_dir/submit.json"
  printf '{"paid_call":false,"spawn_descendant_secs":420,"spawn_descendant_levels":1,"sleep_secs":420}\n' > "$fixture_dir/scenario.json"
  python3 -m json.tool "$fixture_dir/submit.json" >/dev/null
  prepare_config "$test_image" "$config_dir" yes
  prepare_initialized_volumes "$test_image" "$config_dir"
  init_repo
  seed_claim_fixture "$fixture_dir"
  start_runtime "thala-wp4a1-init2-$$" "$test_image" "$config_dir" "$empty_credentials"
  runtime_name="$active_container"
  wait_ready "$runtime_name"
  instance_before="$(docker exec "$runtime_name" cat /run/thala/instance-id)"
  docker exec --user thala-core "$runtime_name" /opt/thala/bin/thala \
    --config /etc/thala/daemon.json intake open >/dev/null
  docker exec --user thala-core "$runtime_name" /opt/thala/bin/thala \
    --config /etc/thala/daemon.json submit --file /claim/wp4a1-fixtures/submit.json >/dev/null

  child_pid=""
  for _ in $(seq 1 180); do
    child_pid="$(docker exec "$runtime_name" cat /dev/shm/wp4a1-child.pid 2>/dev/null || true)"
    if [[ "$child_pid" =~ ^[0-9]+$ ]]; then break; fi
    sleep 1
  done
  [[ "$child_pid" =~ ^[0-9]+$ ]] || {
    docker logs "$runtime_name" >&2 || true
    echo 'F-INIT2 could not launch the long fake Codex job descendant' >&2
    exit 1
  }
  python3 - "$child_pid" <<'PY'
import sys

assert int(sys.argv[1]) > 1
PY
  job_ref=""
  for _ in $(seq 1 60); do
    job_ref="$(docker exec --user thala-core "$runtime_name" python3 -c 'import sqlite3
db=sqlite3.connect("/state/state.db", timeout=5)
row=db.execute("SELECT job_id,attempt FROM jobs WHERE claim_id=? AND is_current=1 ORDER BY created_seq DESC LIMIT 1", ("wp4a1-init2",)).fetchone()
if row: print(f"{row[0]}|{row[1]}")' 2>/dev/null || true)"
    [[ -n "$job_ref" ]] && break
    sleep 1
  done
  [[ -n "$job_ref" ]] || { echo 'F-INIT2 did not create a current job row' >&2; exit 1; }

  child_active() {
    docker exec "$runtime_name" python3 -c 'import pathlib,sys
p=pathlib.Path("/proc")/sys.argv[1]
try:
    status=(p/"status").read_text()
    state=next(line.split()[1] for line in status.splitlines() if line.startswith("State:"))
    raise SystemExit(0 if state != "Z" else 1)
except OSError:
    raise SystemExit(1)' "$child_pid" >/dev/null 2>&1
  }
  child_active || { echo 'F-INIT2 descendant exited before supervisor restart' >&2; exit 1; }
  docker exec -i "$runtime_name" python3 - "$child_pid" <<'PY'
import pathlib
import sys

pid = int(sys.argv[1])
process = pathlib.Path('/proc') / str(pid)
stat = process.joinpath('stat').read_text().split()
status = process.joinpath('status').read_text().splitlines()
uid_line = next(line for line in status if line.startswith('Uid:'))
uid = int(uid_line.split()[1])
cmdline = process.joinpath('cmdline').read_bytes()
values = {}
for line in pathlib.Path('/usr/share/thala/uids.env').read_text().splitlines():
    line = line.strip()
    if line and not line.startswith('#'):
        key, value = line.split('=', 1)
        values[key] = value
lease_uids = set()
for key in ('THALA_PLANNER_UIDS', 'THALA_BUILDER_UIDS', 'THALA_REVIEWER_UIDS', 'THALA_CANDIDATE_TEST_UIDS'):
    lease_uids.update(int(value) for value in values[key].split())
assert int(stat[0]) == pid, stat
assert uid in lease_uids, (uid, lease_uids)
assert cmdline, f'/proc/{pid}/cmdline is empty'
print(f'leased UID {uid}: stat/status/cmdline readable')
PY
  mark_passed F-C8B3

  for restart in $(seq 1 10); do
    old_pid="$(daemon_pid "$runtime_name")"
    docker exec "$runtime_name" /bin/kill -9 "$old_pid"
    if (( restart < 10 )); then
      wait_new_daemon "$runtime_name" "$old_pid"
    else
      wait_health "$runtime_name" restarts_exhausted 10
    fi
  done
  child_active || { echo 'F-INIT2 setsid job died while the real daemon exhausted restarts' >&2; exit 1; }
  [[ "$(docker exec "$runtime_name" cat /run/thala/instance-id)" == "$instance_before" ]] || {
    echo 'F-INIT2 runtime instance changed before SIGHUP recovery' >&2
    exit 1
  }
  docker kill --signal HUP "$runtime_name" >/dev/null
  wait_health "$runtime_name" running 11
  [[ "$(docker exec "$runtime_name" cat /run/thala/instance-id)" == "$instance_before" ]] || {
    echo 'F-INIT2 runtime instance changed after exhausted-state SIGHUP' >&2
    exit 1
  }
  collected="$(docker exec --user thala-core "$runtime_name" python3 -c 'import sqlite3,sys
job_id,attempt=sys.argv[1].split("|")
db=sqlite3.connect("/state/state.db", timeout=5)
print(db.execute("SELECT terminal_collected FROM jobs WHERE job_id=? AND attempt=?", (job_id,int(attempt))).fetchone()[0])' "$job_ref")"
  [[ "$collected" == 0 ]] || { echo 'F-INIT2 collected the job while its escaped child was alive' >&2; exit 1; }

  docker kill --signal HUP "$runtime_name" >/dev/null
  wait_health "$runtime_name" running 12
  child_active || { echo 'F-INIT2 setsid job died during normal daemon reload' >&2; exit 1; }
  [[ "$(docker exec "$runtime_name" cat /run/thala/instance-id)" == "$instance_before" ]] || {
    echo 'F-INIT2 runtime instance changed during normal daemon reload' >&2
    exit 1
  }

  collected=0
  for _ in $(seq 1 900); do
    child_active || true
    collected="$(docker exec --user thala-core "$runtime_name" python3 -c 'import sqlite3,sys
job_id,attempt=sys.argv[1].split("|")
db=sqlite3.connect("/state/state.db", timeout=5)
row=db.execute("SELECT terminal_collected FROM jobs WHERE job_id=? AND attempt=?", (job_id,int(attempt))).fetchone()
print(row[0] if row else "missing")' "$job_ref" 2>/dev/null || true)"
    [[ "$collected" == 1 ]] && break
    sleep 1
  done
  [[ "$collected" == 1 ]] || { echo 'F-INIT2 did not collect the job after the setsid descendant exited' >&2; exit 1; }
  mark_passed F-INIT2
  cleanup_runtime
else
  mark_deferred F-INIT2 WP8
  mark_deferred F-C8B3 WP8
fi

if [[ "${WP4A2_READY:-0}" == 1 && "${WP3_READY:-0}" == 1 && "${WP8_READY:-0}" == 1 ]]; then
  new_volumes wp4a1-img10
  fixture_dir="$work_dir/wp4a1-img10-fixtures"
  config_dir="$work_dir/wp4a1-img10-config"
  credentials_dir="$work_dir/wp4a1-img10-credentials"
  mkdir -p "$fixture_dir" "$credentials_dir"
  python3 - "$repo_root/docker/tests/fixtures/wp4a1-init2-submit.json" "$fixture_dir" <<'PY'
import json
import pathlib
import sys

source = json.loads(pathlib.Path(sys.argv[1]).read_text())
destination = pathlib.Path(sys.argv[2])
for claim in ('wp4a1-img10-active', 'wp4a1-img10-blocked'):
    item = json.loads(json.dumps(source))
    item['claim'] = claim
    item['spec']['id'] = f'spec-{claim}'
    item['budget']['id'] = f'budget-{claim}'
    item['budget']['owner']['claim'] = claim
    item['authorization']['max_concurrent_jobs_global'] = 2
    item['authorization']['max_concurrent_jobs_per_subscription'] = 2
    (destination / f'{claim}.json').write_text(json.dumps(item, indent=2) + '\n')
(destination / 'scenario.json').write_text(
    json.dumps({'paid_call': False, 'spawn_descendant_secs': 420, 'spawn_descendant_levels': 1, 'sleep_secs': 420}) + '\n'
)
PY
  prepare_config "$release_image" "$config_dir" yes
  python3 - "$config_dir/daemon.json" <<'PY'
import json
import pathlib
import sys

path = pathlib.Path(sys.argv[1])
config = json.loads(path.read_text())
config['docker_api_reachable_ack'] = False
config['docker_probe_secs'] = 5
config['tick_interval_ms'] = 250
config['uid_pools'] = {'builder': [[24100, 24100], [24101, 24101]]}
path.write_text(json.dumps(config, indent=2, sort_keys=True) + '\n')
PY
  prepare_initialized_volumes "$release_image" "$config_dir"
  init_repo
  seed_claim_fixture "$fixture_dir"
  bridge_gateway="$(docker_bridge_gateway)"
  start_runtime "thala-wp4a1-img10-$$" "$release_image" "$config_dir" "$credentials_dir" bridge
  runtime_name="$active_container"
  wait_ready "$runtime_name"
  [[ "$(docker_api_gate_is_open "$runtime_name")" == no ]] || {
    echo 'F-IMG10 DockerApiReachable was already open before the fake endpoint was started' >&2
    exit 1
  }
  docker exec --user thala-core "$runtime_name" /opt/thala/bin/thala \
    --config /etc/thala/daemon.json intake open >/dev/null
  docker exec --user thala-core "$runtime_name" /opt/thala/bin/thala \
    --config /etc/thala/daemon.json submit --file /claim/wp4a1-fixtures/wp4a1-img10-active.json >/dev/null

  active_ref=""
  child_pid=""
  for _ in $(seq 1 180); do
    active_ref="$(launched_job_ref "$runtime_name" wp4a1-img10-active)"
    child_pid="$(docker exec "$runtime_name" cat /dev/shm/wp4a1-child.pid 2>/dev/null || true)"
    if [[ -n "$active_ref" && "$child_pid" =~ ^[0-9]+$ ]]; then break; fi
    sleep 0.25
  done
  [[ -n "$active_ref" && "$child_pid" =~ ^[0-9]+$ ]] || {
    docker logs "$runtime_name" >&2 || true
    echo 'F-IMG10 could not start its long-running fake job before opening the endpoint' >&2
    exit 1
  }
  child_active() {
    docker exec "$runtime_name" python3 -c 'import pathlib,sys
p=pathlib.Path("/proc")/sys.argv[1]
try:
    status=(p/"status").read_text()
    state=next(line.split()[1] for line in status.splitlines() if line.startswith("State:"))
    raise SystemExit(0 if state != "Z" else 1)
except OSError:
    raise SystemExit(1)' "$child_pid" >/dev/null 2>&1
  }
  child_active || { echo 'F-IMG10 initial fake job exited before the Docker API probe' >&2; exit 1; }
  assert_live_launch_process "$runtime_name" "$active_ref"

  start_docker_api_listener "$bridge_gateway" wp4a1-img10-api
  gate_state=no
  for _ in $(seq 1 300); do
    gate_state="$(docker_api_gate_is_open "$runtime_name" || true)"
    [[ "$gate_state" == yes ]] && break
    sleep 0.1
  done
  [[ "$gate_state" == yes ]] || {
    docker logs "$runtime_name" >&2 || true
    echo 'F-IMG10 reachable fake endpoint did not open DockerApiReachable' >&2
    exit 1
  }
  wait_for_doctor_entries "$runtime_name" docker_api_reachable
  [[ "$(launched_job_ref "$runtime_name" wp4a1-img10-active)" == "$active_ref" ]] || {
    echo 'F-IMG10 existing launch record changed while DockerApiReachable was open' >&2
    exit 1
  }
  child_active || { echo 'F-IMG10 existing job process was killed when the gate opened' >&2; exit 1; }

  docker exec --user thala-core "$runtime_name" /opt/thala/bin/thala \
    --config /etc/thala/daemon.json submit --file /claim/wp4a1-fixtures/wp4a1-img10-blocked.json >/dev/null
  blocked_ready_ref=""
  for _ in $(seq 1 180); do
    blocked_ready_ref="$(ready_job_ref "$runtime_name" wp4a1-img10-blocked)"
    [[ -n "$blocked_ready_ref" ]] && break
    sleep 0.25
  done
  [[ -n "$blocked_ready_ref" ]] || {
    docker logs "$runtime_name" >&2 || true
    echo 'F-IMG10 second claim did not become Ready before checking the DockerApiReachable gate' >&2
    exit 1
  }
  IFS='|' read -r blocked_job_id blocked_attempt <<< "$blocked_ready_ref"
  docker exec --user thala-core -i "$runtime_name" python3 - "$blocked_job_id" "$blocked_attempt" <<'PY'
import json
import sqlite3
import sys

db = sqlite3.connect('/state/state.db', timeout=5)
row = db.execute(
    'SELECT refusals_json FROM launch_refusals WHERE job_id=? AND attempt=?',
    (sys.argv[1], int(sys.argv[2])),
).fetchone()
assert row is None or json.loads(row[0]) == [], row
print('F-IMG10 waiting job has no recorded launch refusals')
PY
  [[ -z "$(launched_job_ref "$runtime_name" wp4a1-img10-blocked)" ]] || {
    echo 'F-IMG10 launched the second job before the DockerApiReachable recovery check' >&2
    exit 1
  }
  echo "F-IMG10 second job is Ready with two configured builder UIDs and two authorization slots: $blocked_ready_ref"
  for _ in $(seq 1 2); do
    sleep 5.1
    [[ "$(docker_api_gate_is_open "$runtime_name")" == yes ]] || {
      echo 'F-IMG10 gate closed while the fake endpoint remained reachable' >&2
      exit 1
    }
    [[ "$(ready_job_ref "$runtime_name" wp4a1-img10-blocked)" == "$blocked_ready_ref" ]] || {
      echo 'F-IMG10 second job stopped being Ready while DockerApiReachable was open' >&2
      exit 1
    }
    [[ -z "$(launched_job_ref "$runtime_name" wp4a1-img10-blocked)" ]] || {
      echo 'F-IMG10 launched a new job while DockerApiReachable was open' >&2
      exit 1
    }
    [[ "$(launched_job_ref "$runtime_name" wp4a1-img10-active)" == "$active_ref" ]] || {
      echo 'F-IMG10 changed the existing launch record while a new launch was blocked' >&2
      exit 1
    }
    child_active || { echo 'F-IMG10 gate opening killed the existing job process' >&2; exit 1; }
  done

  last_successful_probe_count="$(docker_api_listener_connection_count)"
  for _ in $(seq 1 120); do
    current_probe_count="$(docker_api_listener_connection_count)"
    (( current_probe_count > last_successful_probe_count )) && break
    sleep 0.1
  done
  (( current_probe_count > last_successful_probe_count )) || {
    echo 'F-IMG10 did not observe a successful endpoint probe before closing it' >&2
    exit 1
  }
  sleep 0.5
  stop_docker_api_listener
  sleep 5.2
  [[ "$(docker_api_gate_is_open "$runtime_name")" == yes ]] || {
    echo 'F-IMG10 closed DockerApiReachable after only one unavailable probe period' >&2
    exit 1
  }
  sleep 5.2
  gate_state="$(docker_api_gate_is_open "$runtime_name")"
  [[ "$gate_state" == no ]] || {
    echo 'F-IMG10 did not close DockerApiReachable after two unavailable probe periods' >&2
    exit 1
  }
  [[ "$(launched_job_ref "$runtime_name" wp4a1-img10-active)" == "$active_ref" ]] || {
    echo 'F-IMG10 existing launch record changed while the endpoint was removed' >&2
    exit 1
  }
  child_active || { echo 'F-IMG10 existing job did not survive endpoint removal' >&2; exit 1; }
  blocked_ref=""
  for _ in $(seq 1 180); do
    blocked_ref="$(launched_job_ref "$runtime_name" wp4a1-img10-blocked)"
    [[ -n "$blocked_ref" ]] && break
    sleep 0.25
  done
  [[ -n "$blocked_ref" ]] || {
    docker logs "$runtime_name" >&2 || true
    echo 'F-IMG10 did not launch the waiting job after two unavailable probe periods' >&2
    exit 1
  }
  assert_live_launch_process "$runtime_name" "$blocked_ref"
  echo "F-IMG10 recovered launch record and live process: $blocked_ref"
  cleanup_runtime

  # An explicit owner acknowledgement leaves the persistent launch gate closed,
  # while the live Docker API warning remains visible to doctor.
  new_volumes wp4a1-img10-ack
  ack_config_dir="$work_dir/wp4a1-img10-ack-config"
  ack_credentials_dir="$work_dir/wp4a1-img10-ack-credentials"
  mkdir -p "$ack_credentials_dir"
  prepare_config "$release_image" "$ack_config_dir" no
  python3 - "$ack_config_dir/daemon.json" <<'PY'
import json
import pathlib
import sys

path = pathlib.Path(sys.argv[1])
config = json.loads(path.read_text())
config['docker_api_reachable_ack'] = True
config['docker_probe_secs'] = 1
config['tick_interval_ms'] = 250
path.write_text(json.dumps(config, indent=2, sort_keys=True) + '\n')
PY
  prepare_initialized_volumes "$release_image" "$ack_config_dir"
  init_repo
  start_docker_api_listener "$bridge_gateway" wp4a1-img10-ack-api
  start_runtime "thala-wp4a1-img10-ack-$$" "$release_image" "$ack_config_dir" "$ack_credentials_dir" bridge
  ack_runtime="$active_container"
  wait_ready "$ack_runtime"
  wait_for_doctor_entries "$ack_runtime" docker_api_reachable
  wait_for_container_log "$ack_runtime" 'Docker API is reachable and explicitly acknowledged'
  docker exec -i "$ack_runtime" python3 - <<'PY'
import json
from pathlib import Path

entries = json.loads(Path('/state/daemon-doctor.json').read_text())
entry = next(item for item in entries if item['kind'] == 'docker_api_reachable')
assert 'explicitly acknowledged' in entry['detail'], entry
PY
  for _ in $(seq 1 3); do
    [[ "$(docker_api_gate_is_open "$ack_runtime")" == no ]] || {
      echo 'F-IMG10 docker_api_reachable_ack opened the dispatch gate' >&2
      exit 1
    }
    sleep 1
  done
  mark_passed F-IMG10
  stop_docker_api_listener
  cleanup_runtime
else
  mark_deferred F-IMG10 'WP4a-2 + WP3 + WP8'
fi

if [[ "${WP5_READY:-0}" == 1 && "${WP4A2_READY:-0}" == 1 ]]; then
  new_volumes wp4a1-cred6
  credentials_dir="$work_dir/wp4a1-credentials"
  config_dir="$work_dir/wp4a1-cred6-config"
  mkdir -p "$credentials_dir/codex"
  printf '{"fixture":"first-source"}\n' > "$credentials_dir/codex/auth.json"
  chmod 0600 "$credentials_dir/codex/auth.json"
  prepare_config "$release_image" "$config_dir" no
  prepare_initialized_volumes "$release_image" "$config_dir"
  init_repo
  start_runtime "thala-wp4a1-cred6-$$" "$release_image" "$config_dir" "$credentials_dir"
  runtime_name="$active_container"
  wait_ready "$runtime_name"
  for _ in $(seq 1 120); do
    copied="$(docker exec "$runtime_name" python3 -c 'from pathlib import Path
p=Path("/run/thala/cred/.codex/auth.json")
print(p.read_text() if p.is_file() else "")' 2>/dev/null || true)"
    [[ "$copied" == '{"fixture":"first-source"}' ]] && break
    sleep 1
  done
  [[ "$copied" == '{"fixture":"first-source"}' ]] || {
    echo 'F-CRED6 first daemon did not materialize the source credential cache' >&2
    exit 1
  }
  printf '{"fixture":"updated-source"}\n' > "$credentials_dir/codex/auth.json"
  docker restart --time 60 "$runtime_name" >/dev/null
  wait_ready "$runtime_name"
  for _ in $(seq 1 120); do
    copied="$(docker exec "$runtime_name" python3 -c 'from pathlib import Path
p=Path("/run/thala/cred/.codex/auth.json")
print(p.read_text() if p.is_file() else "")' 2>/dev/null || true)"
    [[ "$copied" == '{"fixture":"updated-source"}' ]] && break
    sleep 1
  done
  [[ "$copied" == '{"fixture":"updated-source"}' ]] || {
    echo 'F-CRED6 restarted container did not rebuild cache from the current source' >&2
    exit 1
  }
  mark_passed F-CRED6
  cleanup_runtime
else
  mark_deferred F-CRED6 WP5
fi

mark_deferred 'F-IMG7, F-INIT6' WP4b
mark_deferred 'M3 container reruns' WP14

printf 'WP4a-1 deferred fixture summary: passed=%s deferred=%s\n' "${#passed[@]}" "${#deferred[@]}"
printf 'passed: %s\n' "${passed[*]:-(none)}"
printf 'deferred: %s\n' "${deferred[*]:-(none)}"
