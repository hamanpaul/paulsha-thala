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

init_repo() {
  docker run --rm --network none --mount "type=volume,src=$git_volume,dst=/git" \
    --entrypoint /bin/sh "$release_image" -ec \
    'mkdir -p /git/repo; chown -R 23003:23003 /git/repo; runuser -u thala-core -- git -C /git/repo init -q'
}

seed_claim_fixture() {
  local source_dir="$1"
  docker run --rm --network none --mount "type=volume,src=$claim_volume,dst=/claim" \
    --mount "type=bind,src=$source_dir,dst=/fixture,readonly" \
    --entrypoint /bin/sh "$release_image" -ec \
    'mkdir -p /claim/wp4a1-fixtures; cp /fixture/* /claim/wp4a1-fixtures/; chmod 0644 /claim/wp4a1-fixtures/*'
}

start_runtime() {
  local name="$1" image="$2" config_dir="$3" credentials_dir="$4"
  cleanup_runtime
  active_container="$name"
  docker run -d --name "$name" --network none --read-only \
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

if [[ "${WP4A2_READY:-0}" == 1 ]]; then
  new_volumes wp4a1-image-init
  empty_credentials="$work_dir/wp4a1-empty-credentials"
  mkdir -p "$empty_credentials"
  config_dir="$work_dir/wp4a1-runtime-config"
  prepare_config "$release_image" "$config_dir" no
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

# Exercise the production daemon loop and doctor writer in a real ci-test
# image. The acknowledged Docker API entry must remain beside an unrelated
# Core restart warning across several non-probe ticks.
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
config['docker_probe_secs'] = 300
config['tick_interval_ms'] = 20
path.write_text(json.dumps(config, indent=2, sort_keys=True) + '\n')
PY
init_repo
doctor_container="thala-wp4a1-doctor-$$"
active_container="$doctor_container"
docker run -d --name "$doctor_container" --network none --read-only \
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

for restart in $(seq 1 10); do
  current_core=""
  for _ in $(seq 1 500); do
    current_core="$(core_pid "$doctor_container" 2>/dev/null || true)"
    [[ "$current_core" =~ ^[0-9]+$ ]] && break
    sleep 0.02
  done
  if [[ ! "$current_core" =~ ^[0-9]+$ ]]; then
    docker logs "$doctor_container" >&2 || true
    echo "doctor-loop fixture could not find Core for restart $restart" >&2
    exit 1
  fi
  docker exec "$doctor_container" /bin/kill -9 "$current_core"
  for _ in $(seq 1 100); do
    if ! docker exec "$doctor_container" test -d "/proc/$current_core"; then break; fi
    sleep 0.02
  done
done

docker exec "$doctor_container" python3 - <<'PY'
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
    kinds = {entry['kind'] for entry in entries}
    assert 'DockerApiReachable' in kinds, entries
    assert 'CoreRestartsExhausted' in kinds, entries
    mtimes.add(doctor.stat().st_mtime_ns)
    time.sleep(0.03)
assert len(mtimes) >= 3, f'doctor output did not persist across ticks: {mtimes}'
print('F-DOCTOR-MAIN-LOOP: DockerApiReachable and CoreRestartsExhausted persisted over multiple ticks')
PY
mark_passed F-DOCTOR-MAIN-LOOP
cleanup_runtime

if [[ "${WP4A2_READY:-0}" == 1 && "${WP3_READY:-0}" == 1 && "${WP8_READY:-0}" == 1 ]]; then
  new_volumes wp4a1-init2
  fixture_dir="$work_dir/wp4a1-init2-fixtures"
  config_dir="$work_dir/wp4a1-init2-config"
  mkdir -p "$fixture_dir"
  cp "$repo_root/docker/tests/fixtures/wp4a1-init2-submit.json" "$fixture_dir/submit.json"
  printf '{"paid_call":false,"spawn_descendant_secs":420,"spawn_descendant_levels":1}\n' > "$fixture_dir/scenario.json"
  python3 -m json.tool "$fixture_dir/submit.json" >/dev/null
  prepare_config "$test_image" "$config_dir" yes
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
  docker exec "$runtime_name" python3 - "$child_pid" <<'PY'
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

  for restart in $(seq 1 9); do
    old_pid="$(daemon_pid "$runtime_name")"
    docker exec "$runtime_name" /bin/kill -9 "$old_pid"
    if (( restart < 9 )); then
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
  mark_deferred F-INIT2 'WP4a-2 + WP3 + WP8'
  mark_deferred F-C8B3 WP8
fi

if [[ "${WP5_READY:-0}" == 1 && "${WP4A2_READY:-0}" == 1 ]]; then
  new_volumes wp4a1-cred6
  credentials_dir="$work_dir/wp4a1-credentials"
  config_dir="$work_dir/wp4a1-cred6-config"
  mkdir -p "$credentials_dir/codex"
  printf '{"fixture":"first-source"}\n' > "$credentials_dir/codex/auth.json"
  chmod 0600 "$credentials_dir/codex/auth.json"
  prepare_config "$release_image" "$config_dir" no
  init_repo
  start_runtime "thala-wp4a1-cred6-$$" "$release_image" "$config_dir" "$credentials_dir"
  runtime_name="$active_container"
  wait_ready "$runtime_name"
  for _ in $(seq 1 120); do
    copied="$(docker exec "$runtime_name" python3 -c 'from pathlib import Path
p=Path("/run/thala/cred/codex/auth.json")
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
p=Path("/run/thala/cred/codex/auth.json")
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
mark_deferred F-IMG9-adapter WP12
mark_deferred F-IMG10 WP8
mark_deferred 'F-C8C3, F-C8C5' 'orchestrator/CI root acceptance'
mark_deferred 'M3 container reruns' 'their §12.4 prerequisites'

printf 'WP4a-1 deferred fixture summary: passed=%s deferred=%s\n' "${#passed[@]}" "${#deferred[@]}"
printf 'passed: %s\n' "${passed[*]:-(none)}"
printf 'deferred: %s\n' "${deferred[*]:-(none)}"
