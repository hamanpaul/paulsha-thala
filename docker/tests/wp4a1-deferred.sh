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
active_watcher=""
state_volume="" git_volume="" claim_volume="" releases_volume=""
repo_volume=""

mark_passed() { passed+=("$1"); }
mark_deferred() {
  deferred+=("$1 ($2)")
  echo "DEFERRED($2): $1"
}

cleanup_runtime() {
  if [[ -n "$active_watcher" ]]; then
    docker rm -f "$active_watcher" >/dev/null 2>&1 || true
    active_watcher=""
  fi
  if [[ -n "$active_container" ]]; then
    docker rm -f "$active_container" >/dev/null 2>&1 || true
    active_container=""
  fi
}

cleanup() {
  local status=$?
  if (( status != 0 )) && [[ -n "$active_container" ]]; then
    dump_runtime_diagnostics "$active_container" || true
  fi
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
  repo_volume=""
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
  mkdir -p "$directory/skills/gen-0"
  : > "$directory/skills/gen-0/.complete"
  ln -sfn gen-0 "$directory/skills/current"
  docker run --rm --network none --entrypoint /bin/cat "$image" \
    /opt/thala/daemon.default.json > "$directory/daemon.json"
  python3 - "$directory/daemon.json" "$with_job" <<'PY'
import json
import pathlib
import sys

path = pathlib.Path(sys.argv[1])
config = json.loads(path.read_text())
# M4 容器回歸沿用 M4 的派工語意。M5 的預設設定在 codex 驗收（m5-owner-69）登記前會關掉 codex 派工，
# 容器部署還會啟用 reviewer tier 規則（m5-owner-63）；這兩項由 M5 套件（m5_codex_rc、m5_tier_selection）另外測。
# M4 fixture 以 codex fake 當 planner，所以這裡改回 M4 相容的 Disabled，並開啟 codex 派工。
config['reviewer_tier_rule'] = 'disabled'
for table in config.get('harness_tables', []):
    if table['harness'] == 'codex':
        table['dispatch_enabled'] = True
if sys.argv[2] == 'yes':
    config['tick_interval_ms'] = 250
    # Explicit immutable test shim: job environments stay on the production whitelist.
    # Free discovery must never consume the job scenario's long sleeps or child controls.
    shim = path.parent / 'wp8-codex'
    shim.write_text('''#!/bin/sh
printf 'wp8-codex shim: first=%s uid=%s\\n' "${1-}" "$(id -u)" >&2
unset THALA_FAKE_DEBUG THALA_FAKE_SCENARIO THALA_FAKE_CHILD_SETSID THALA_FAKE_DESCENDANT_READY
if [ "${1-}" = exec ]; then
  export THALA_FAKE_DEBUG=1
  export THALA_FAKE_SCENARIO=/claim/wp4a1-fixtures/scenario.json
  export THALA_FAKE_CHILD_SETSID=1
  export THALA_FAKE_DESCENDANT_READY="/dev/shm/wp4a1-child-${THALA_JOB}.pid"
fi
exec /opt/harness/bin/codex "$@"
''')
    shim.chmod(0o555)
    config['inherited_env']['THALA_CODEX_BIN'] = '/etc/thala/wp8-codex'
    config['harness_executables']['codex'] = '/etc/thala/wp8-codex'
config['repo_dir'] = '/repo'
path.write_text(json.dumps(config, indent=2, sort_keys=True) + '\n')
PY
}

# Empty sources are a valid LoggedOut observation. Fixtures that dispatch a fake Codex job
# explicitly provide a dummy source, exercising the real cache/grant path without real credentials.
prepare_job_credentials() {
  local directory="$1"
  mkdir -p "$directory/codex"
  chmod 0700 "$directory" "$directory/codex"
  printf '{"fixture":"wp8-fake-job-credential"}\n' > "$directory/codex/auth.json"
  chmod 0600 "$directory/codex/auth.json"
}

run_daemon_once() {
  local image="$1" runtime_id="$2" crash_point="${3:-}" config_directory="${4:-}"
  local extra_capability="${5:-}"
  local -a crash_args=() instance_args=() capability_args=()
  if [[ -n "$runtime_id" ]]; then instance_args=(--env "THALA_RUNTIME_INSTANCE_ID=$runtime_id"); fi
  if [[ -n "$extra_capability" ]]; then capability_args=(--cap-add "$extra_capability"); fi
  local -a repo_args=() config_args=()
  if [[ -n "$crash_point" ]]; then crash_args=(--env "THALA_CRASH_POINT=$crash_point"); fi
  if [[ -n "$repo_volume" ]]; then repo_args=(--mount "type=volume,src=$repo_volume,dst=/repo"); fi
  if [[ -n "$config_directory" ]]; then
    config_args=(--mount "type=bind,src=$config_directory,dst=/etc/thala,readonly" --env THALA_CONFIG=/etc/thala/daemon.json)
  else
    config_args=(--env THALA_CONFIG=/opt/thala/daemon.default.json)
  fi
  docker run --rm --network none --read-only \
    --security-opt=no-new-privileges --cap-drop=ALL \
    --cap-add=DAC_OVERRIDE --cap-add=SETUID --cap-add=SETGID \
    --cap-add=CHOWN --cap-add=FOWNER --cap-add=KILL \
    "${capability_args[@]}" \
    --tmpfs /run/thala:rw,nosuid,nodev,mode=0755 \
    --tmpfs /tmp:rw,nosuid,nodev,mode=1777 \
    --mount "type=volume,src=$state_volume,dst=/state" \
    --mount "type=volume,src=$git_volume,dst=/git" \
    --mount "type=volume,src=$claim_volume,dst=/claim" \
    --mount "type=volume,src=$releases_volume,dst=/releases" \
    "${repo_args[@]}" \
    "${config_args[@]}" \
    "${instance_args[@]}" \
    "${crash_args[@]}" \
    --entrypoint /opt/thala/bin/thala-daemon "$image"
}

volume_tree_digest() {
  local image="$1" volume="$2" mountpoint="$3"
  docker run --rm --network none --user 0 \
    --mount "type=volume,src=$volume,dst=$mountpoint,readonly" \
    --entrypoint python3 "$image" -c 'import hashlib,pathlib,sys
root=pathlib.Path(sys.argv[1]); digest=hashlib.sha256()
for path in sorted(root.rglob("*")):
    relative=path.relative_to(root).as_posix().encode()
    digest.update(len(relative).to_bytes(4,"big")); digest.update(relative)
    if path.is_file():
        data=path.read_bytes(); digest.update(len(data).to_bytes(8,"big")); digest.update(data)
    elif path.is_symlink(): digest.update(path.readlink().as_posix().encode())
print(digest.hexdigest())' "$mountpoint"
}

prepare_initialized_volumes() {
  # WP4a-2 owns bootstrap now: never pre-create markers or the database here.
  : "$1" "$2"
}

init_repo() {
  repo_volume="${git_volume}-repo"
  docker volume create "$repo_volume" >/dev/null
  volumes+=("$repo_volume")
  docker run --rm --network none --user 0 --mount "type=volume,src=$repo_volume,dst=/repo" \
    --entrypoint /bin/sh "$release_image" -ec \
    'chown -R 23003:23003 /repo
     runuser -u thala-core -- git -C /repo init -q
     runuser -u thala-core -- git -C /repo checkout -q -b main
     runuser -u thala-core -- git -C /repo config user.email thala@example.invalid
     runuser -u thala-core -- git -C /repo config user.name thala
     runuser -u thala-core -- sh -c "echo seed > /repo/README && git -C /repo add README && git -C /repo commit -q -m init"
     mkdir -p /repo/.git/logs
     chown -R 23003:23003 /repo/.git'
}

seed_claim_fixture() {
  local source_dir="$1"
  docker run --rm --network none --user 0 --mount "type=volume,src=$claim_volume,dst=/claim" \
    --mount "type=bind,src=$source_dir,dst=/fixture,readonly" \
    --entrypoint /bin/sh "$release_image" -ec \
    'mkdir -p /claim/wp4a1-fixtures; cp /fixture/* /claim/wp4a1-fixtures/; chmod 0644 /claim/wp4a1-fixtures/*'
}

start_runtime() {
  local name="$1" image="$2" config_dir="$3" credentials_dir="$4" network="${5:-none}"
  local control_dir="${6:-}" builtin_mode="${7:-image}" defer_entrypoint="${8:-no}" builtin_dir
  local process_probe="${9:-no}"
  local -a builtin_mount=()
  local -a process_probe_mount=()
  local -a repo_mount=()
  local -a control_mount=() entrypoint_args=() command_args=()
  local -a harness_args=()
  if [[ "$process_probe" == yes ]]; then
    local probe_path="${WP4A2_PROCESS_PROBE:?wp4a2.sh must build the production process-probe helper}"
    [[ -x "$probe_path" ]] || { echo "process probe is not executable: $probe_path" >&2; exit 1; }
    process_probe_mount=(--mount "type=bind,src=$probe_path,dst=/opt/wp4a2/process-probe,readonly")
  fi
  if [[ -f "$config_dir/wp8-codex" ]]; then
    # daemon resolves harness paths from its process environment at startup.
    harness_args=(--env THALA_CODEX_BIN=/etc/thala/wp8-codex)
  fi
  if [[ "$builtin_mode" == cutpoint ]]; then
    builtin_dir="${WP4A2_CUTPOINT_BUILTIN_DIR:?wp4a2.sh must prepare the cutpoint built-in release}"
  else
    builtin_dir=""
  fi
  if [[ -n "$builtin_dir" ]]; then
    builtin_mount=(--mount "type=bind,src=$builtin_dir,dst=/opt/thala/builtin-release,readonly"
      --mount "type=bind,src=$builtin_dir/thala-core,dst=/opt/thala/bin/thala-core,readonly")
  fi
  if [[ -n "$control_dir" ]]; then
    control_mount=(--mount "type=bind,src=$control_dir,dst=/run/wp4a2-control")
  fi
  if [[ "$defer_entrypoint" == yes ]]; then
    entrypoint_args=(--entrypoint /bin/sh)
    command_args=(-ec 'while [ ! -e /run/wp4a2-control/allow-start ]; do sleep 0.01; done; exec /usr/bin/tini -s -- /opt/thala/bin/thala-init')
  fi
  if [[ -n "$repo_volume" ]]; then
    repo_mount=(--mount "type=volume,src=$repo_volume,dst=/repo")
  fi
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
    "${repo_mount[@]}" \
    --mount "type=bind,src=$config_dir,dst=/etc/thala,readonly" \
    --mount "type=bind,src=$config_dir/skills,dst=/skills,readonly" \
    --mount "type=bind,src=$credentials_dir,dst=/run/thala-cred-src,readonly" \
    "${process_probe_mount[@]}" \
    "${builtin_mount[@]}" \
    "${control_mount[@]}" \
    "${entrypoint_args[@]}" \
    "${harness_args[@]}" \
    --env THALA_CONFIG=/etc/thala/daemon.json "$image" "${command_args[@]}" >/dev/null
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
  docker exec -u 0 "$name" python3 -c 'import json,sys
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

wait_for_host_file() {
  local path="$1" container="$2"
  for _ in $(seq 1 600); do
    [[ -e "$path" ]] && return 0
    if [[ -n "$container" ]] && [[ "$(docker inspect --format '{{.State.Running}}' "$container" 2>/dev/null || true)" != true ]]; then
      docker logs "$container" >&2 || true
      echo "$container exited before creating $path" >&2
      return 1
    fi
    sleep 0.05
  done
  [[ -z "$container" ]] || docker logs "$container" >&2 || true
  echo "timed out waiting for $path" >&2
  return 1
}

fvol4_assert_initializing() {
  docker run --rm --network none --user 0 \
    --mount "type=volume,src=$state_volume,dst=/state" \
    --mount "type=volume,src=$git_volume,dst=/git,readonly" \
    --mount "type=volume,src=$claim_volume,dst=/claim,readonly" \
    --mount "type=volume,src=$releases_volume,dst=/releases,readonly" \
    --entrypoint python3 "$test_image" -c 'import json,pathlib,sqlite3
roots=[pathlib.Path("/state"),pathlib.Path("/git"),pathlib.Path("/claim"),pathlib.Path("/releases")]
records=[json.loads((root/"volume-set.json").read_text()) for root in roots]
assert all(record["state"]=="initializing" for record in records), records
assert len({record["key"] for record in records})==1, records
db=pathlib.Path("/state/state.db")
if db.exists():
    connection=sqlite3.connect(f"file:{db}?mode=ro",uri=True)
    assert connection.execute("PRAGMA user_version").fetchone()[0]==0
    assert connection.execute("SELECT count(*) FROM sqlite_master WHERE type=\"table\"").fetchone()[0]==0
    connection.close()'
}

fvol4_assert_markers_initializing() {
  docker run --rm --network none --user 0 \
    --mount "type=volume,src=$state_volume,dst=/state,readonly" \
    --mount "type=volume,src=$git_volume,dst=/git,readonly" \
    --mount "type=volume,src=$claim_volume,dst=/claim,readonly" \
    --mount "type=volume,src=$releases_volume,dst=/releases,readonly" \
    --entrypoint python3 "$test_image" -c 'import json,pathlib
roots=[pathlib.Path("/state"),pathlib.Path("/git"),pathlib.Path("/claim"),pathlib.Path("/releases")]
records=[json.loads((root/"volume-set.json").read_text()) for root in roots]
assert all(record["state"]=="initializing" for record in records), records
assert len({record["key"] for record in records})==1, records'
}

fvol4_assert_core_committed() {
  local supplementary_count="${1:-0}"
  docker run --rm --network none --user 0 \
    --mount "type=volume,src=$state_volume,dst=/state" \
    --entrypoint python3 "$test_image" -c 'import json,pathlib,sqlite3,sys
db=sqlite3.connect("file:/state/state.db?mode=ro",uri=True)
try:
    target=json.loads(pathlib.Path("/opt/thala/builtin-release/manifest.json").read_text())["schema_version"]
    if type(target) is not int or target<5: raise ValueError("schema_version 無效")
except (OSError,ValueError,KeyError,TypeError) as error:
    print(f"無法取得 manifest 目標版本（{error}）；改檢查資料庫內部一致性")
    target=db.execute("SELECT MAX(version) FROM schema_compat").fetchone()[0]
assert type(target) is int and target>=5
assert db.execute("PRAGMA user_version").fetchone()[0]==target
assert db.execute("SELECT version,min_reader,min_writer FROM schema_compat ORDER BY version").fetchall()==[(v,v,v) for v in range(5,target+1)]
for table in ("dispatch_gates","volume_identity"):
    count=db.execute(f"SELECT count(*) FROM {table}").fetchone()[0]
    assert count==1,(table,count)
assert db.execute("SELECT count(*) FROM dispatch_gates WHERE reason=\"intake_closed\" AND closed_seq IS NULL").fetchone()[0]==1
for table in ("release_records","image_builtin_releases","image_adoptions"):
    count=db.execute(f"SELECT count(*) FROM {table}").fetchone()[0]
    assert count==int(sys.argv[1]),(table,count)
db.close()' "$supplementary_count"
}

fvol4_assert_complete() {
  local name="$1"
  docker exec -i -u 0 "$name" python3 - <<'PY'
import json
import pathlib
import sqlite3

roots = [pathlib.Path('/state'), pathlib.Path('/git'), pathlib.Path('/claim'), pathlib.Path('/releases')]
records = [json.loads((root / 'volume-set.json').read_text()) for root in roots]
assert all(record['state'] == 'complete' for record in records), records
assert len({record['key'] for record in records}) == 1, records
db = sqlite3.connect('/state/state.db')
try:
    target = json.loads(pathlib.Path('/opt/thala/builtin-release/manifest.json').read_text())['schema_version']
    if type(target) is not int or target < 5:
        raise ValueError('schema_version 無效')
except (OSError, ValueError, KeyError, TypeError) as error:
    print(f'無法取得 manifest 目標版本（{error}）；改檢查資料庫內部一致性')
    target = db.execute('SELECT MAX(version) FROM schema_compat').fetchone()[0]
assert type(target) is int and target >= 5
assert db.execute('PRAGMA user_version').fetchone()[0] == target
assert db.execute('SELECT version, min_reader, min_writer FROM schema_compat ORDER BY version').fetchall() == [(v, v, v) for v in range(5, target + 1)]
assert db.execute("SELECT count(*) FROM dispatch_gates WHERE reason='intake_closed' AND closed_seq IS NULL").fetchone()[0] == 1
assert db.execute('SELECT count(*) FROM volume_identity').fetchone()[0] == 1
for table in ('release_records', 'image_builtin_releases', 'image_adoptions'):
    assert db.execute(f'SELECT count(*) FROM {table}').fetchone()[0] == 1, table
db.close()
PY
}

docker_api_gate_is_open() {
  local name="$1"
  docker exec -u 0 "$name" python3 -c 'import sqlite3
db=sqlite3.connect("/state/state.db", timeout=5)
print("yes" if db.execute("SELECT 1 FROM dispatch_gates WHERE reason=? AND closed_seq IS NULL", ("docker_api_reachable",)).fetchone() else "no")' \
    2>/dev/null
}

ready_job_ref() {
  local name="$1" claim="$2"
  # A closed dispatch gate prevents job insertion. Observe the persisted ReadyJob
  # derivation (stage/attempt), then verify the actual launch after recovery.
  docker exec -u 0 "$name" python3 -c 'import json,sqlite3,sys
db=sqlite3.connect("/state/state.db", timeout=5)
row=db.execute("SELECT view_json FROM derived_views WHERE claim_id=?", (sys.argv[1],)).fetchone()
if row:
    view=json.loads(row[0]); rendered=view["rendered"]
    actions=rendered["actions"]; attempts=rendered["action_attempts"]
    ready=[(action.removeprefix("啟動 job "), attempt) for action,attempt in zip(actions,attempts)
           if action.startswith("啟動 job ") and isinstance(attempt,int) and attempt>0]
    if not view["closed"] and len(actions)==len(attempts) and len(ready)==1:
        print(f"{ready[0][0]}|{ready[0][1]}")' "$claim" 2>/dev/null || true
}

launched_job_ref() {
  local name="$1" claim="$2"
  docker exec -u 0 "$name" python3 -c 'import sqlite3,sys
db=sqlite3.connect("/state/state.db", timeout=5)
row=db.execute("SELECT job_id,attempt,pid,process_start_time FROM jobs WHERE claim_id=? AND is_current=1 AND state=\"launched\" AND launch_pending_seq IS NOT NULL AND runtime_instance_id IS NOT NULL AND pid IS NOT NULL AND process_start_time IS NOT NULL ORDER BY created_seq DESC LIMIT 1", (sys.argv[1],)).fetchone()
if row: print("|".join(map(str,row)))' "$claim" 2>/dev/null || true
}

collected_job_ref() {
  local name="$1" claim="$2"
  # Core may have made the next job current before this host polls again. Acceptance
  # concerns a durable, actually launched attempt, including §8.1's collection gate.
  docker exec -u 0 "$name" python3 -c 'import sqlite3,sys
db=sqlite3.connect("file:/state/state.db?mode=ro", uri=True, timeout=5)
row=db.execute("""SELECT j.job_id,j.attempt FROM jobs j
JOIN uid_leases l ON l.job_id=j.job_id AND l.attempt=j.attempt
JOIN process_tree_exits e ON e.job_id=j.job_id AND e.attempt=j.attempt
WHERE j.claim_id=? AND j.terminal_collected=1 AND l.processes_cleared_seq IS NOT NULL
AND j.pid IS NOT NULL AND j.process_start_time IS NOT NULL AND j.runtime_instance_id IS NOT NULL
ORDER BY j.created_seq LIMIT 1""", (sys.argv[1],)).fetchone()
if row: print(f"{row[0]}|{row[1]}")' "$claim"
}

dump_runtime_diagnostics() {
  local name="$1"
  echo "container acceptance failure: $name" >&2
  docker logs "$name" >&2 || true
  docker exec -i -u 0 "$name" python3 - <<'PY' >&2 || true
import json
import pathlib
import sqlite3

try:
    db = sqlite3.connect('file:/state/state.db?mode=ro', uri=True, timeout=5)
    db.row_factory = sqlite3.Row
    queries = {
        'claims': 'SELECT * FROM claims ORDER BY created_seq',
        'plans': 'SELECT * FROM plans ORDER BY created_seq',
        'derived_views': 'SELECT * FROM derived_views',
        'jobs': 'SELECT job_id,attempt,claim_id,stage_id,persona,state,is_current,terminal_collected,launch_pending_seq,pid,process_start_time,runtime_instance_id FROM jobs ORDER BY created_seq',
        'uid_leases': 'SELECT * FROM uid_leases ORDER BY leased_seq',
        'process_tree_exits': 'SELECT * FROM process_tree_exits',
        'job_results': 'SELECT job_id,attempt,outcome,failure_class,acceptance FROM job_results',
        'launch_refusals': 'SELECT * FROM launch_refusals',
        'dispatch_gates': 'SELECT * FROM dispatch_gates',
    }
    for table, query in queries.items():
        try:
            print(table + ': ' + json.dumps([dict(row) for row in db.execute(query)]))
        except sqlite3.Error as error:
            print(f'{table}: {error}')
    config = json.loads(pathlib.Path('/etc/thala/daemon.json').read_text())
    runtime_root = pathlib.Path(config['paths']['runtime_root'])
    for row in db.execute('SELECT job_id,attempt FROM jobs'):
        root = runtime_root / f'job-{row["job_id"]}@{row["attempt"]}'
        print(str(root) + ': ' + json.dumps({name: (root / name).is_file()
              for name in ('launch.json', 'runtime.json', 'terminal.json')}))
        for name in ('wrapper.stderr.log', 'stderr.log'):
            try:
                with (root / name).open('rb') as stream:
                    stream.seek(0, 2)
                    stream.seek(max(0, stream.tell() - 8192))
                    print(f'{root / name}: {stream.read().decode(errors="replace")}')
            except OSError as error:
                print(f'{root / name}: {error}')
except (OSError, ValueError, sqlite3.Error) as error:
    print(f'runtime diagnostics: {error}')
doctor = pathlib.Path('/state/daemon-doctor.json')
try:
    print('doctor: ' + doctor.read_text())
except OSError as error:
    print(f'doctor: {error}')
PY
}

launched_job_child_pid() {
  local name="$1" launch_ref="$2" job_id attempt
  IFS='|' read -r job_id attempt _ <<< "$launch_ref"
  [[ -n "$job_id" && -n "$attempt" ]] || return 0
  docker exec -u 0 "$name" cat "/dev/shm/wp4a1-child-${job_id}@${attempt}.pid" 2>/dev/null || true
}

assert_live_launch_process() {
  local name="$1" launch_ref="$2" job_id attempt pid start_time runtime_path
  IFS='|' read -r job_id attempt pid start_time <<< "$launch_ref"
  docker exec -i -u 0 "$name" python3 - "$job_id" "$attempt" "$pid" "$start_time" <<'PY'
import pathlib
import sys
import sqlite3
import json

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
assert actual_start == expected_start, (pid, actual_start, expected_start)
assert uid == 0, (pid, uid)
child_text = pathlib.Path(f'/dev/shm/wp4a1-child-{job_id}@{attempt}.pid').read_text().strip()
child = pathlib.Path('/proc') / child_text
child_status = child.joinpath('status').read_text().splitlines()
child_uid = int(next(line.split()[1] for line in child_status if line.startswith('Uid:')))
child_gid = int(next(line.split()[1] for line in child_status if line.startswith('Gid:')))
groups = next(line for line in child_status if line.startswith('Groups:'))
db = sqlite3.connect('/state/state.db')
persona = db.execute('SELECT persona FROM jobs WHERE job_id=? AND attempt=?', (job_id,int(attempt))).fetchone()[0]
pool_uids = {int(value) for value in values[f'THALA_{persona.upper()}_UIDS'].split()}
assert child_uid in pool_uids and child_uid != uid, (persona, child_uid, uid, pool_uids)
lease = db.execute('SELECT pool,uid,gid FROM uid_leases WHERE job_id=? AND attempt=? AND released_seq IS NULL', (job_id,int(attempt))).fetchone()
assert lease == (persona, child_uid, child_gid), (lease, persona, child_uid, child_gid)
config = json.loads(pathlib.Path('/etc/thala/daemon.json').read_text())
assert [child_uid, child_gid] in config['uid_pools'][persona], (lease, config['uid_pools'][persona])
launch = json.loads((pathlib.Path(config['paths']['runtime_root']) / f'job-{job_id}@{attempt}' / 'launch.json').read_text())
assert ('--thala-nonce=' + launch['nonce']).encode() in cmdline.split(b'\0'), 'wrapper nonce mismatch'
assert child_gid == child_uid, (child_gid, child_uid)
assert groups.split()[1:] == [], groups
ancestor = int(child_text)
seen = set()
while ancestor != int(pid) and ancestor > 1 and ancestor not in seen:
    seen.add(ancestor)
    ancestor_stat = (pathlib.Path('/proc') / str(ancestor) / 'stat').read_text()
    ancestor = int(ancestor_stat[ancestor_stat.rfind(')') + 2:].split()[1])
assert ancestor == int(pid), (child_text, pid, seen)
assert child.joinpath('cmdline').read_bytes(), f'/proc/{child_text}/cmdline is empty'
assert cmdline, f'/proc/{pid}/cmdline is empty'
print(f'launch record {job_id}@{attempt} wrapper {pid} is root; child {child_text} UID {child_uid}')
PY
  if [[ "${WP8_READY:-0}" == 1 ]]; then
    [[ -n "${WP4A2_PROCESS_PROBE:-}" ]] || { echo 'F-IMG10 process probe is unset' >&2; exit 1; }
    runtime_path="$(docker exec -u 0 "$name" python3 -c 'import json,pathlib,sys
config=json.loads(pathlib.Path("/etc/thala/daemon.json").read_text())
print(pathlib.Path(config["paths"]["runtime_root"]) / f"job-{sys.argv[1]}@{sys.argv[2]}" / "runtime.json")' "$job_id" "$attempt")"
    docker exec -u 0 "$name" /opt/wp4a2/process-probe "$pid" "$start_time" alive "$runtime_path"
  fi
}

wait_ready() {
  local name="$1" attempt running
  for attempt in $(seq 1 120); do
    if docker exec -u 0 "$name" test -s /state/daemon-ready.json >/dev/null 2>&1; then return 0; fi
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
  docker exec -u 0 "$1" python3 -c 'import pathlib
proc = pathlib.Path("/proc")
for entry in proc.iterdir():
    if not entry.name.isdigit(): continue
    try:
        argv = (entry / "cmdline").read_bytes().rstrip(b"\0").split(b"\0")
        # thala-init spawns daemon mode without arguments. job-wrapper and
        # --build-info use the same executable; forked measurements inherit argv.
        if argv != [b"/opt/thala/bin/thala-daemon"]: continue
        status = (entry / "status").read_text().splitlines()
        parent = int(next(line.split()[1] for line in status if line.startswith("PPid:")))
        if (proc / str(parent) / "comm").read_text().strip() != "thala-init": continue
    except (OSError, ValueError, StopIteration):
        continue
    print(entry.name)
    break'
}

process_snapshot() {
  docker exec -u 0 "$1" python3 -c 'import json, pathlib
items = {}
try:
    runtime = json.loads(pathlib.Path("/state/core-runtime.json").read_text())
except (OSError, ValueError):
    runtime = {}
# fork 到 exec 之間，子程序仍帶有 daemon 的命令列。就緒後只認登記的 PID。
try:
    daemon_pid = json.loads(pathlib.Path("/state/daemon-ready.json").read_text())["daemon_pid"]
except (OSError, ValueError, KeyError, TypeError):
    daemon_pid = None
for entry in pathlib.Path("/proc").iterdir():
    if not entry.name.isdigit(): continue
    try:
        status = (entry / "status").read_text().splitlines()
        ppid = int(next(line.split()[1] for line in status if line.startswith("PPid:")))
        cmd = (entry / "cmdline").read_bytes()
        comm = (entry / "comm").read_text().strip()
        fields = (entry / "stat").read_text().rsplit(")", 1)[1].split()
        start_time = int(fields[19])
    except (OSError, StopIteration, ValueError, IndexError):
        continue
    if comm == "thala-init": items["init"] = (int(entry.name), ppid)
    if (cmd.split(b"\0", 1)[0] == b"/opt/thala/bin/thala-daemon"
            and (daemon_pid is None or int(entry.name) == daemon_pid)):
        items["daemon"] = (int(entry.name), ppid)
    # Only the Core that owns core.lock publishes this identity. Ignore transient
    # docker exec --build-info/--init probes and accept the installed release path.
    if (int(entry.name) == runtime.get("pid") and start_time == runtime.get("process_start_time")
            and pathlib.Path(cmd.split(b"\0", 1)[0].decode()).name == "thala-core"):
        items["core"] = (int(entry.name), ppid)
init = items.get("init", (0, 0))
daemon = items.get("daemon", (0, 0))
core = items.get("core", (0, 0))
print(init[0], init[1], daemon[0], daemon[1], core[0], core[1], pathlib.Path("/proc/1/comm").read_text().strip())'
}

wait_core_topology() {
  local name="$1" snapshot init init_parent daemon daemon_parent core core_parent pid1
  for _ in $(seq 1 300); do
    snapshot="$(process_snapshot "$name")"
    read -r init init_parent daemon daemon_parent core core_parent pid1 <<<"$snapshot"
    if [[ "$init" =~ ^[1-9][0-9]*$ && "$daemon" =~ ^[1-9][0-9]*$ && "$core" =~ ^[1-9][0-9]*$ \
          && "$init_parent" == 1 && "$daemon_parent" == "$init" && "$core_parent" == "$daemon" && "$pid1" == tini ]]; then
      printf '%s\n' "$snapshot"
      return 0
    fi
    sleep 0.1
  done
  docker logs "$name" >&2 || true
  echo "F-INIT4 timed out waiting for the daemon child Core identity: $snapshot" >&2
  return 1
}

assert_core_identity() {
  # Without SYS_PTRACE, /proc/<Core UID pid>/exe can be unreadable even to root.
  # Match the published runtime identity and full launch path using readable proc files.
  docker exec -u 0 "$1" python3 -c 'import json,pathlib,sys
process=pathlib.Path("/proc")/sys.argv[1]
runtime=json.loads(pathlib.Path("/state/core-runtime.json").read_text())
fields=(process/"stat").read_text().rsplit(")",1)[1].split()
assert int(sys.argv[1])==runtime["pid"], runtime
assert int(fields[19])==runtime["process_start_time"], (fields,runtime)
assert int(fields[1])==int(sys.argv[2]), (fields,sys.argv[2])
assert (process/"comm").read_text().strip()=="thala-core"
assert (process/"cmdline").read_bytes().split(b"\0",1)[0]==b"/releases/current/thala-core"
assert pathlib.Path("/releases/current/thala-core").is_file()' "$2" "$3"
}

core_pid() {
  local init init_parent daemon daemon_parent core core_parent pid1
  read -r init init_parent daemon daemon_parent core core_parent pid1 <<<"$(process_snapshot "$1")"
  [[ "$core" =~ ^[1-9][0-9]*$ ]] || return 1
  printf '%s\n' "$core"
}

runtime_instance() {
  docker exec -i -u 0 "$1" python3 - "$2" <<'PY'
import hashlib, json, pathlib, socket, sqlite3, sys
ready = json.loads(pathlib.Path('/state/daemon-ready.json').read_text())
assert ready['daemon_pid'] == int(sys.argv[1]), ready
assert pathlib.Path('/proc', sys.argv[1], 'stat').exists(), ready
with socket.socket(socket.AF_UNIX, socket.SOCK_STREAM) as stream:
    stream.settimeout(5)
    stream.connect(ready['monitor_endpoint'])
    wire = json.loads(pathlib.Path('/opt/thala/builtin-release/manifest.json').read_text())['monitor_wire']
    stream.sendall(json.dumps({'protocol': wire, 'query': {'query': 'runtime_status'}}).encode() + b'\n')
    with stream.makefile('rb') as reply:
        status = json.loads(reply.readline())['runtime_status']
instance = status['runtime_instance_id']
assert instance and instance == ready['runtime_instance_id'], (status, ready)
with sqlite3.connect('file:/state/state.db?mode=ro', uri=True) as db:
    persisted = db.execute('SELECT runtime_instance_id,source,epoch FROM runtime_instances ORDER BY created_seq DESC LIMIT 1').fetchone()
epoch = pathlib.Path('/run/thala/instance-id').read_text().strip()
expected = 'ri-' + hashlib.sha256(json.dumps(['injected', epoch], separators=(',', ':')).encode()).hexdigest()[:16]
assert persisted == (instance, 'injected', epoch), (status, persisted, epoch)
assert instance == expected, (instance, expected)
print(instance)
PY
}

wait_runtime_instance() {
  local name="$1" pid="$2" instance
  for _ in $(seq 1 300); do
    if instance="$(runtime_instance "$name" "$pid" 2>/dev/null)"; then
      printf '%s\n' "$instance"
      return 0
    fi
    sleep 0.1
  done
  runtime_instance "$name" "$pid"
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
  local name="$1" wanted_state="$2" minimum_starts="$3" expected_restarts="${4:-}" attempt
  for attempt in $(seq 1 900); do
    if docker exec -u 0 "$name" python3 -c 'import json,sys
health=json.load(open("/run/thala/init-health.json"))
matches = (health["state"] == sys.argv[1] and health["daemon_starts"] >= int(sys.argv[2])
           and (not sys.argv[3] or health["window_restarts"] == int(sys.argv[3])))
raise SystemExit(0 if matches else 1)' \
      "$wanted_state" "$minimum_starts" "$expected_restarts" >/dev/null 2>&1; then return 0; fi
    sleep 0.1
  done
  echo "$name actual init-health.json:" >&2
  docker exec -u 0 "$name" cat /run/thala/init-health.json >&2 || true
  echo "$name last 50 thala-init/daemon log lines:" >&2
  docker logs --tail 50 "$name" >&2 || true
  echo "$name init-health.json did not reach state=$wanted_state daemon_starts>=$minimum_starts window_restarts=${expected_restarts:-any}" >&2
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
  # Container half of F-C8C3: the new PID namespace reuses a PID, then the
  # product's Unix process probe must classify the old runtime as ForeignProcess.
  process_probe="${WP4A2_PROCESS_PROBE:?wp4a2.sh must build the production process-probe helper}"
  [[ -x "$process_probe" ]] || { echo 'production process-probe helper was not built' >&2; exit 1; }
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
# 容器啟動時已消耗的 PID 數量不固定。先回收短命子程序，
# 讓新舊容器從相同位置分配真正的測試程序，仍由外層比對 PID 與啟動時間。
for _ in range(15):
    child = os.posix_spawn('/bin/sleep', ['sleep', '0'], {})
    os.waitpid(child, 0)
    if child >= 15:
        break
if mode == 'new':
    time.sleep(0.05)
pid = os.fork()
if pid == 0:
    if mode == 'old':
        os.setsid()
    os.execl('/bin/sleep', 'sleep', '600')
stat = pathlib.Path(f'/proc/{pid}/stat').read_text()
fields = stat[stat.rfind(')') + 2:].split()
identity = {'pid': pid, 'start_time': int(fields[19])}
if mode == 'old':
    record_path.write_text(json.dumps(identity, sort_keys=True) + '\n')
    print(f'F-C8C3 old process identity: {identity}', flush=True)
else:
    previous = json.loads(record_path.read_text())
    record_path.with_name('c8c3-process-new.json').write_text(json.dumps(identity, sort_keys=True) + '\n')
    print(f'F-C8C3 new process identity: {identity}', flush=True)
while True:
    signal.pause()
PY
  c8c3_old_container="thala-wp4a1-c8c3-old-$$"
  docker run -d --name "$c8c3_old_container" --read-only \
    --security-opt=no-new-privileges --cap-drop=ALL \
    --mount "type=volume,src=$claim_volume,dst=/claim" \
    --mount "type=bind,src=$c8c3_script,dst=/tmp/wp4a1-c8c3.py,readonly" \
    --entrypoint python3 "$release_image" /tmp/wp4a1-c8c3.py old >/dev/null
  active_container="thala-wp4a1-c8c3-old-$$"
  # Logs do not create a docker exec process that could race the child for its PID.
  wait_for_container_log "$active_container" 'F-C8C3 old process identity:'
  cleanup_runtime
  if docker container inspect "$c8c3_old_container" >/dev/null 2>&1; then
    echo 'F-C8C3 old job container still exists after forced removal' >&2
    exit 1
  fi
  read -r c8c3_old_pid c8c3_old_start <<<"$(docker run --rm --network none --user 0 --mount "type=volume,src=$claim_volume,dst=/claim,readonly" --entrypoint python3 "$release_image" -c 'import json,pathlib; record=json.loads(pathlib.Path("/claim/c8c3-process.json").read_text()); print(record["pid"],record["start_time"])')"
  # Container startup PIDs are not guaranteed to repeat on the first attempt.
  c8c3_reused=0
  for c8c3_attempt in $(seq 1 20); do
    docker run -d --name "thala-wp4a1-c8c3-new-$$" --read-only \
      --security-opt=no-new-privileges --cap-drop=ALL \
      --mount "type=volume,src=$claim_volume,dst=/claim" \
      --mount "type=bind,src=$c8c3_script,dst=/tmp/wp4a1-c8c3.py,readonly" \
      --mount "type=bind,src=$process_probe,dst=/tmp/wp4a2-process-probe,readonly" \
      --entrypoint python3 "$release_image" /tmp/wp4a1-c8c3.py new >/dev/null
    active_container="thala-wp4a1-c8c3-new-$$"
    wait_for_container_log "$active_container" 'F-C8C3 new process identity:'
    read -r c8c3_pid c8c3_start <<<"$(docker exec -u 0 "$active_container" python3 -c 'import json,pathlib; record=json.loads(pathlib.Path("/claim/c8c3-process-new.json").read_text()); print(record["pid"],record["start_time"])')"
    if [[ "$c8c3_pid" == "$c8c3_old_pid" && "$c8c3_start" != "$c8c3_old_start" ]]; then
      c8c3_reused=1
      break
    fi
    echo "F-C8C3 retry $c8c3_attempt/20: old=$c8c3_old_pid/$c8c3_old_start new=$c8c3_pid/$c8c3_start" >&2
    cleanup_runtime
  done
  (( c8c3_reused == 1 )) || {
    echo 'F-C8C3 did not observe PID reuse within 20 container recreations' >&2
    exit 1
  }
  docker exec -u 0 "$active_container" /tmp/wp4a2-process-probe "$c8c3_old_pid" "$c8c3_old_start"
  echo 'F-C8C3 old job container is absent; reused PID is ForeignProcess by the product process probe'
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
    discovery_result="$(docker exec -u 0 "$runtime_name" python3 -c 'import json,sqlite3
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

  read -r init_pid init_ppid daemon daemon_ppid core core_ppid pid1_comm <<<"$(wait_core_topology "$runtime_name")"
  [[ "$init_pid" =~ ^[1-9][0-9]*$ && "$daemon" =~ ^[1-9][0-9]*$ && "$core" =~ ^[1-9][0-9]*$ ]] || {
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
  assert_core_identity "$runtime_name" "$core" "$daemon"
  mark_passed F-INIT4
  instance_before="$(wait_runtime_instance "$runtime_name" "$daemon")"

  docker exec -u 0 "$runtime_name" /bin/kill -9 "$daemon"
  wait_new_daemon "$runtime_name" "$daemon"
  [[ "$(wait_runtime_instance "$runtime_name" "$(daemon_pid "$runtime_name")")" == "$instance_before" ]] || {
    echo 'F-C8B2 failed: first daemon restart changed the runtime instance id' >&2
    exit 1
  }
  for _ in $(seq 1 100); do
    orphan_ppid="$(docker exec -u 0 "$runtime_name" python3 -c "import pathlib; print(next(int(line.split()[1]) for line in pathlib.Path('/proc/$core/status').read_text().splitlines() if line.startswith('PPid:')))" 2>/dev/null || true)"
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
    docker exec -u 0 "$runtime_name" /bin/kill -9 "$old_pid"
    wait_new_daemon "$runtime_name" "$old_pid"
    [[ "$(wait_runtime_instance "$runtime_name" "$(daemon_pid "$runtime_name")")" == "$instance_before" ]] || {
      echo 'F-C8B2 failed: daemon restart changed the runtime instance id' >&2
      exit 1
    }
  done
  docker exec -u 0 "$runtime_name" rm -f /state/daemon-ready.json
  docker restart --time 60 "$runtime_name" >/dev/null
  wait_ready "$runtime_name"
  instance_after="$(wait_runtime_instance "$runtime_name" "$(daemon_pid "$runtime_name")")"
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
  # F-VOL1: an empty state volume must not be paired with a marked old claim volume.
  new_volumes wp4a2-vol1
  old_key="11111111111111111111111111111111"
  docker run --rm --network none --user 0 \
    --mount "type=volume,src=$claim_volume,dst=/claim" \
    --entrypoint python3 "$release_image" -c 'import json,pathlib,sys
path=pathlib.Path("/claim/volume-set.json")
path.write_text(json.dumps({"format_version":1,"key":sys.argv[1],"state":"complete","created_unix":1},sort_keys=True)+"\n")
path.chmod(0o644)' "$old_key"
  if fvol1_output="$(run_daemon_once "$release_image" ci-wp4a2-vol1 2>&1)"; then
    echo 'F-VOL1 expected a volume-set mismatch refusal' >&2
    exit 1
  fi
  [[ "$fvol1_output" == *'/state'* && "$fvol1_output" == *'/claim'* ]] || {
    printf '%s\n' "$fvol1_output" >&2
    echo 'F-VOL1 refusal did not identify both /state and /claim' >&2
    exit 1
  }
  docker run --rm --network none --user 0 --mount "type=volume,src=$state_volume,dst=/state" \
    --entrypoint /bin/sh "$release_image" -ec 'test ! -e /state/state.db'
  mark_passed F-VOL1

  # F-VOL3 and the complete F-INIT3 topology: real daemon, Core, and thala-init
  # start over genuinely fresh volumes and must finish bootstrap before ready.
  new_volumes wp4a2-vol3
  empty_credentials="$work_dir/wp4a2-vol3-credentials"
  config_dir="$work_dir/wp4a2-vol3-config"
  mkdir -p "$empty_credentials"
  prepare_config "$release_image" "$config_dir" no
  init_repo
  start_runtime "thala-wp4a2-vol3-$$" "$release_image" "$config_dir" "$empty_credentials"
  runtime_name="$active_container"
  wait_ready "$runtime_name"
  docker exec -i -u 0 "$runtime_name" python3 - <<'PY'
import json
import pathlib
import sqlite3
import stat

roots = [pathlib.Path('/state'), pathlib.Path('/git'), pathlib.Path('/claim'), pathlib.Path('/releases')]
records = [json.loads((root / 'volume-set.json').read_text()) for root in roots]
assert all(record['state'] == 'complete' for record in records), records
assert len({record['key'] for record in records}) == 1, records
config = json.loads(pathlib.Path('/etc/thala/daemon.json').read_text())
state_root = pathlib.Path(config['paths']['state_dir'])
for path in (state_root, state_root / 'backups'):
    metadata = path.stat()
    assert (metadata.st_uid, stat.S_IMODE(metadata.st_mode)) == (23003, 0o700), (path, metadata.st_uid, oct(stat.S_IMODE(metadata.st_mode)))
for name in ('runtime_root', 'worktree_root', 'isolation_root', 'job_home_root', 'skill_mount_root', 'skill_cache_root', 'candidate_test_root', 'job_tmp_root', 'attempt_objects_root', 'release_probe_root'):
    path = pathlib.Path(config['paths'][name])
    metadata = path.stat()
repo_dir = pathlib.Path(config.get('repo_dir', '/repo'))
git_worktrees = repo_dir / '.git' / 'worktrees'
metadata = git_worktrees.stat()
assert (metadata.st_uid, stat.S_IMODE(metadata.st_mode)) == (23003, 0o755), (git_worktrees, metadata.st_uid, oct(stat.S_IMODE(metadata.st_mode)))
db_path = pathlib.Path('/state/state.db')
mode = stat.S_IMODE(db_path.stat().st_mode)
assert (db_path.stat().st_uid, mode) == (23003, 0o600), (db_path.stat().st_uid, oct(mode))
db = sqlite3.connect(db_path)
try:
    target = json.loads(pathlib.Path('/opt/thala/builtin-release/manifest.json').read_text())['schema_version']
    if type(target) is not int or target < 5:
        raise ValueError('schema_version 無效')
except (OSError, ValueError, KeyError, TypeError) as error:
    print(f'無法取得 manifest 目標版本（{error}）；改檢查資料庫內部一致性')
    target = db.execute('SELECT MAX(version) FROM schema_compat').fetchone()[0]
assert type(target) is int and target >= 5
assert db.execute('PRAGMA user_version').fetchone()[0] == target
assert db.execute('SELECT version, min_reader, min_writer FROM schema_compat ORDER BY version').fetchall() == [(v, v, v) for v in range(5, target + 1)]
for table in ('dispatch_gates', 'volume_identity', 'release_records', 'image_builtin_releases', 'image_adoptions'):
    count = db.execute(f'SELECT count(*) FROM {table}').fetchone()[0]
    assert count == 1, (table, count)
assert db.execute("SELECT count(*) FROM dispatch_gates WHERE reason='intake_closed' AND closed_seq IS NULL").fetchone()[0] == 1
assert db.execute('SELECT count(*) FROM volume_identity').fetchone()[0] == 1
db.close()
print('F-VOL3: schema 5, identity, IntakeClosed, release seed, and Core UID ownership verified')
PY
  read -r init_pid init_ppid daemon daemon_ppid core core_ppid pid1_comm <<<"$(process_snapshot "$runtime_name")"
  [[ "$init_pid" =~ ^[0-9]+$ && "$daemon" =~ ^[0-9]+$ && "$core" =~ ^[0-9]+$ ]] || {
    echo "F-INIT3 topology missing process: init=$init_pid daemon=$daemon core=$core" >&2
    exit 1
  }
  [[ "$pid1_comm" == tini && "$init_ppid" == 1 && "$daemon_ppid" == "$init_pid" && "$core_ppid" == "$daemon" ]] || {
    echo "F-INIT3 topology mismatch: PID1=$pid1_comm init=$init_pid/$init_ppid daemon=$daemon/$daemon_ppid core=$core/$core_ppid" >&2
    exit 1
  }
  mark_passed 'F-INIT3 complete topology with DB initialization'
  mark_passed F-VOL3
  cleanup_runtime

  # §14.6 r7 (b): a complete set must refuse an empty replacement of any
  # non-state member. Startup must leave it empty and name it in doctor output.
  for member in git claim releases; do
    variable="${member}_volume"
    original="${!variable}"
    replacement="wp4a2-vol1-empty-${member}-$$"
    docker volume create "$replacement" >/dev/null
    volumes+=("$replacement")
    printf -v "$variable" '%s' "$replacement"
    if missing_member_output="$(run_daemon_once "$release_image" "ci-wp4a2-missing-$member" '' "$config_dir" 2>&1)"; then
      echo "F-VOL1 accepted an unmarked empty /$member member after completion" >&2
      exit 1
    fi
    [[ "$missing_member_output" == *"/$member 缺少 volume-set.json"* && "$missing_member_output" == *'volume adopt'* ]] || {
      printf '%s\n' "$missing_member_output" >&2
      exit 1
    }
    docker run --rm --network none --user 0 \
      --mount "type=volume,src=$state_volume,dst=/state,readonly" \
      --mount "type=volume,src=$replacement,dst=/$member,readonly" \
      --entrypoint python3 "$release_image" -c 'import json,pathlib,sys
member=sys.argv[1]
assert list(pathlib.Path("/"+member).iterdir())==[], member
doctor=json.loads(pathlib.Path("/state/daemon-doctor.json").read_text())
assert any("/"+member+" 缺少 volume-set.json" in item["detail"] and "volume adopt" in item["detail"] for item in doctor), doctor' "$member"
    printf -v "$variable" '%s' "$original"
  done
  mark_passed 'F-VOL1 complete set refuses each empty non-state replacement'

  # §5.2 step 2: preflight must replace stale doctor output in an existing safe
  # /state, for both a missing injected instance and an unexpected capability.
  for refusal in missing-instance extra-capability; do
    docker run --rm --network none --user 0 --mount "type=volume,src=$state_volume,dst=/state" \
      --entrypoint python3 "$release_image" -c 'import pathlib
pathlib.Path("/state/daemon-doctor.json").write_text("[{\"detail\":\"stale preflight diagnosis\"}]")'
    if [[ "$refusal" == missing-instance ]]; then
      expected_reason='THALA_RUNTIME_INSTANCE_ID was not injected by thala-init'
      instance='' extra_cap=''
    else
      expected_reason='container CapEff must equal the six required capabilities'
      instance='ci-wp4a2-preflight' extra_cap='NET_RAW'
    fi
    if preflight_output="$(run_daemon_once "$release_image" "$instance" '' "$config_dir" "$extra_cap" 2>&1)"; then
      echo "preflight unexpectedly accepted $refusal" >&2
      exit 1
    fi
    [[ "$preflight_output" == *"$expected_reason"* ]] || { printf '%s\n' "$preflight_output" >&2; exit 1; }
    docker run --rm --network none --user 0 --mount "type=volume,src=$state_volume,dst=/state,readonly" \
      --entrypoint python3 "$release_image" -c 'import json,pathlib,sys
entries=json.loads(pathlib.Path("/state/daemon-doctor.json").read_text())
assert any(sys.argv[1] in entry["detail"] for entry in entries), entries
assert all("stale preflight diagnosis" not in entry["detail"] for entry in entries), entries' "$expected_reason"
  done
  mark_passed 'container preflight updates doctor for missing instance and extra capability'

  # F-VOL1/F-VOL3 recovery: explicitly adopt an empty replacement releases volume,
  # then restart the real image. The same DB and initial gate must survive, while
  # the candidate image supplies current/thala-core again (no external release).
  releases_volume="wp4a2-vol3-adopt-releases-$$"
  docker volume create "$releases_volume" >/dev/null
  volumes+=("$releases_volume")
  adopt_authority_before="$(docker run --rm --network none --user 0 \
    --mount "type=volume,src=$state_volume,dst=/state" \
    --entrypoint python3 "$release_image" -c 'import json,pathlib,sqlite3
p=pathlib.Path("/state/state.db")
db=sqlite3.connect(f"file:{p}?mode=ro",uri=True)
print(json.dumps([p.stat().st_ino,db.execute("SELECT * FROM volume_identity").fetchall(),db.execute("SELECT * FROM dispatch_gates").fetchall(),[db.execute("SELECT count(*) FROM "+table).fetchone()[0] for table in ("release_records","image_builtin_releases","image_adoptions")]]))')"
  docker run --rm --network none --user 0 \
    --mount "type=volume,src=$state_volume,dst=/state" \
    --mount "type=volume,src=$git_volume,dst=/git" \
    --mount "type=volume,src=$claim_volume,dst=/claim" \
    --mount "type=volume,src=$releases_volume,dst=/releases" \
    --mount "type=bind,src=$config_dir,dst=/etc/thala,readonly" \
    --entrypoint /opt/thala/bin/thala "$release_image" --config /etc/thala/daemon.json volume adopt --discard releases
  docker run --rm --network none --user 0 \
    --mount "type=volume,src=$releases_volume,dst=/releases,readonly" \
    --entrypoint python3 "$release_image" -c 'import json,pathlib
root=pathlib.Path("/releases")
assert json.loads((root/"volume-set.json").read_text())["state"]=="initializing"
assert not (root/"current").exists()'
  start_runtime "thala-wp4a2-adopt-releases-$$" "$release_image" "$config_dir" "$empty_credentials"
  runtime_name="$active_container"
  wait_ready "$runtime_name"
  read -r init_pid init_ppid daemon daemon_ppid core core_ppid pid1_comm <<<"$(wait_core_topology "$runtime_name")"
  [[ "$pid1_comm" == tini && "$init_ppid" == 1 && "$daemon_ppid" == "$init_pid" && "$core_ppid" == "$daemon" ]] || {
    echo 'adopted releases did not restore the real daemon/Core topology' >&2
    exit 1
  }
  docker exec -u 0 "$runtime_name" python3 -c 'import hashlib,json,pathlib,sqlite3,sys
p=pathlib.Path("/state/state.db")
db=sqlite3.connect(f"file:{p}?mode=ro",uri=True)
after=[p.stat().st_ino,db.execute("SELECT * FROM volume_identity").fetchall(),db.execute("SELECT * FROM dispatch_gates").fetchall(),[db.execute("SELECT count(*) FROM "+table).fetchone()[0] for table in ("release_records","image_builtin_releases","image_adoptions")]]
assert json.loads(json.dumps(after))==json.loads(sys.argv[1]), (after,sys.argv[1])
for root in ("state","git","claim","releases"):
    assert json.loads(pathlib.Path("/",root,"volume-set.json").read_text())["state"]=="complete"
current=pathlib.Path("/releases/current/thala-core")
assert current.is_file()
assert hashlib.sha256(current.read_bytes()).digest()==hashlib.sha256(pathlib.Path("/opt/thala/bin/thala-core").read_bytes()).digest()
assert current.resolve(strict=True).parent.name.startswith("build-")' "$adopt_authority_before"
  assert_core_identity "$runtime_name" "$core" "$daemon"
  cleanup_runtime
  mark_passed 'F-VOL1/F-VOL3 empty releases adopt restores real Core and preserves DB'

  # F-VOL3's mismatched partial set: three complete peer markers cannot initialize
  # a fresh empty /state volume.
  new_volumes wp4a2-vol3-partial
  docker run --rm --network none --user 0 \
    --mount "type=volume,src=$git_volume,dst=/git" \
    --mount "type=volume,src=$claim_volume,dst=/claim" \
    --mount "type=volume,src=$releases_volume,dst=/releases" \
    --entrypoint python3 "$release_image" -c 'import json,pathlib
record={"format_version":1,"key":"22222222222222222222222222222222","state":"complete","created_unix":1}
for name in ("git","claim","releases"):
    path=pathlib.Path("/")/name/"volume-set.json"
    path.write_text(json.dumps(record,sort_keys=True)+"\n")
    path.chmod(0o644)'
  if partial_output="$(run_daemon_once "$release_image" ci-wp4a2-vol3-partial 2>&1)"; then
    echo 'F-VOL3 expected incomplete complete-marked volume set refusal' >&2
    exit 1
  fi
  [[ "$partial_output" == *'/state'* && "$partial_output" == *'/claim'* ]] || {
    printf '%s\n' "$partial_output" >&2
    echo 'F-VOL3 partial-volume refusal did not identify the missing and existing volume' >&2
    exit 1
  }
  docker run --rm --network none --user 0 --mount "type=volume,src=$state_volume,dst=/state" \
    --entrypoint /bin/sh "$release_image" -ec 'test ! -e /state/state.db'
  cleanup_runtime

  # F-VOL4(i): kill after initializing markers and before Core --init.
  new_volumes wp4a2-vol4-before-init
  empty_credentials="$work_dir/wp4a2-vol4-before-init-credentials"
  config_dir="$work_dir/wp4a2-vol4-before-init-config"
  control_dir="$work_dir/wp4a2-vol4-before-init-control"
  mkdir -p "$empty_credentials" "$control_dir"
  chmod 0777 "$control_dir"
  prepare_config "$test_image" "$config_dir" no
  init_repo
  runtime_name="thala-wp4a2-vol4-before-init-$$"
  start_runtime "$runtime_name" "$test_image" "$config_dir" "$empty_credentials" none "$control_dir" cutpoint
  active_container="$runtime_name"
  wait_for_host_file "$control_dir/core-init-started" "$runtime_name"
  fvol4_assert_initializing
  [[ ! -e "$control_dir/core-init-committed" ]] || { echo 'F-VOL4(i) Core unexpectedly committed before allow-core-init' >&2; exit 1; }
  docker rm -f "$runtime_name" >/dev/null
  active_container=""
  # r5(b): reproduce mkdir succeeding before chmod/chown on a marked directory.
  # Only root/container acceptance can prove root:root -> Core ownership recovery.
  docker run --rm --network none --user 0 --mount "type=volume,src=$state_volume,dst=/state" \
    --entrypoint python3 "$test_image" -c 'import json,os,pathlib,stat
root=pathlib.Path("/state")
backups=root/"backups"
backups.rmdir()
marker=root/".layout-initializing.json"
marker.write_text(json.dumps(["backups"])+"\n")
marker.chmod(0o600)
with marker.open("rb") as file: os.fsync(file.fileno())
backups.mkdir(mode=0o755)
backups.chmod(0o755)
assert (backups.stat().st_uid, stat.S_IMODE(backups.stat().st_mode)) == (0, 0o755)'
  touch "$control_dir/allow-core-init" "$control_dir/allow-core-return"
  start_runtime "thala-wp4a2-vol4-before-init-retry-$$" "$test_image" "$config_dir" "$empty_credentials" none "$control_dir" cutpoint
  runtime_name="$active_container"
  wait_ready "$runtime_name"
  fvol4_assert_complete "$runtime_name"
  docker exec -u 0 "$runtime_name" python3 -c 'import pathlib,stat
root=pathlib.Path("/state")
assert not (root/".layout-initializing.json").exists()
metadata=(root/"backups").stat()
assert (metadata.st_uid, metadata.st_gid, stat.S_IMODE(metadata.st_mode)) == (23003, 23003, 0o700)'
  cleanup_runtime

  # F-VOL4(ii): CoreInitBeforeCommit rolls back migration and seed in one transaction.
  new_volumes wp4a2-vol4-before-commit
  empty_credentials="$work_dir/wp4a2-vol4-before-commit-credentials"
  config_dir="$work_dir/wp4a2-vol4-before-commit-config"
  mkdir -p "$empty_credentials"
  prepare_config "$test_image" "$config_dir" no
  init_repo
  if fvol4_output="$(run_daemon_once "$test_image" ci-wp4a2-vol4 "core_init_before_commit" "$config_dir" 2>&1)"; then
    echo 'F-VOL4(ii) expected CoreInitBeforeCommit to abort the test-support Core' >&2
    exit 1
  fi
  [[ "$fvol4_output" == *'Core --init failed'* || "$fvol4_output" == *'Aborted'* ]] || {
    printf '%s\n' "$fvol4_output" >&2
    echo 'F-VOL4(ii) Core failed for a reason other than the test crash point' >&2
    exit 1
  }
  fvol4_assert_initializing
  start_runtime "thala-wp4a2-vol4-before-commit-retry-$$" "$test_image" "$config_dir" "$empty_credentials"
  runtime_name="$active_container"
  wait_ready "$runtime_name"
  fvol4_assert_complete "$runtime_name"
  cleanup_runtime

  # F-VOL4(iii): pause the wrapper after the Core transaction commits and before it returns.
  new_volumes wp4a2-vol4-after-core-commit
  empty_credentials="$work_dir/wp4a2-vol4-after-core-commit-credentials"
  config_dir="$work_dir/wp4a2-vol4-after-core-commit-config"
  control_dir="$work_dir/wp4a2-vol4-after-core-commit-control"
  mkdir -p "$empty_credentials" "$control_dir"
  chmod 0777 "$control_dir"
  touch "$control_dir/allow-core-init"
  prepare_config "$test_image" "$config_dir" no
  init_repo
  runtime_name="thala-wp4a2-vol4-after-core-commit-$$"
  start_runtime "$runtime_name" "$test_image" "$config_dir" "$empty_credentials" none "$control_dir" cutpoint
  active_container="$runtime_name"
  wait_for_host_file "$control_dir/core-init-committed" "$runtime_name"
  fvol4_assert_core_committed
  fvol4_assert_markers_initializing
  docker rm -f "$runtime_name" >/dev/null
  active_container=""
  touch "$control_dir/allow-core-return"
  # Resume with the image's real release instead of the earlier crash wrapper:
  # current must switch before supplementary records can name the new release.
  start_runtime "thala-wp4a2-vol4-after-core-commit-retry-$$" "$test_image" "$config_dir" "$empty_credentials"
  runtime_name="$active_container"
  wait_ready "$runtime_name"
  fvol4_assert_complete "$runtime_name"
  docker exec -u 0 "$runtime_name" python3 -c 'import hashlib,json,pathlib,sqlite3
manifest=json.loads(pathlib.Path("/opt/thala/builtin-release/manifest.json").read_text())
current=pathlib.Path("/releases/current").resolve()
assert current.name == "build-"+manifest["release"], current
assert hashlib.sha256((current/"thala-core").read_bytes()).hexdigest() == manifest["binary_sha256"]
db=sqlite3.connect("/state/state.db")
assert db.execute("SELECT release_id FROM image_adoptions ORDER BY adopted_seq DESC LIMIT 1").fetchone()[0] == manifest["release"]'
  cleanup_runtime

  # F-VOL4(iv): the candidate daemon pauses synchronously after supplementary
  # rows commit and before the first complete marker. Host polling cannot race past it.
  new_volumes wp4a2-vol4-after-supplement
  fixture_dir="$work_dir/wp4a2-vol4-after-supplement-fixtures"
  empty_credentials="$work_dir/wp4a2-vol4-after-supplement-credentials"
  config_dir="$work_dir/wp4a2-vol4-after-supplement-config"
  control_dir="$work_dir/wp4a2-vol4-after-supplement-control"
  mkdir -p "$fixture_dir" "$empty_credentials" "$control_dir"
  chmod 0777 "$control_dir"
  cp "$repo_root/docker/tests/fixtures/wp4a1-init2-submit.json" "$fixture_dir/submit.json"
  printf '{"paid_call":false,"spawn_descendant_secs":0,"spawn_descendant_levels":0,"sleep_secs":1}\n' > "$fixture_dir/scenario.json"
  prepare_config "$test_image" "$config_dir" no
  python3 - "$config_dir/daemon.json" <<'PYPAUSE'
import json, pathlib, sys
path = pathlib.Path(sys.argv[1])
config = json.loads(path.read_text())
config['inherited_env']['THALA_TEST_BOOTSTRAP_PAUSE_AFTER_SUPPLEMENT'] = '/run/wp4a2-control'
path.write_text(json.dumps(config) + '\n')
PYPAUSE
  init_repo
  runtime_name="thala-wp4a2-vol4-after-supplement-$$"
  start_runtime "$runtime_name" "$test_image" "$config_dir" "$empty_credentials" none "$control_dir"
  wait_for_host_file "$control_dir/after-supplement.paused" "$runtime_name"
  fvol4_assert_core_committed 1
  fvol4_assert_markers_initializing
  docker rm -f "$runtime_name" >/dev/null
  active_container=""
  docker run --rm --network none --user 0 \
    --mount "type=volume,src=$state_volume,dst=/state" \
    --mount "type=volume,src=$git_volume,dst=/git,readonly" \
    --mount "type=volume,src=$claim_volume,dst=/claim,readonly" \
    --mount "type=volume,src=$releases_volume,dst=/releases,readonly" \
    --entrypoint python3 "$test_image" -c 'import json,pathlib,sqlite3
roots=[pathlib.Path("/state"),pathlib.Path("/git"),pathlib.Path("/claim"),pathlib.Path("/releases")]
records=[json.loads((root/"volume-set.json").read_text()) for root in roots]
assert any(record["state"]!="complete" for record in records), records
db=sqlite3.connect("file:/state/state.db?mode=ro",uri=True)
for table in ("release_records","image_builtin_releases","image_adoptions"):
    assert db.execute(f"SELECT count(*) FROM {table}").fetchone()[0]==1, table
db.close()'
  touch "$control_dir/after-supplement.release"
  start_runtime "thala-wp4a2-vol4-after-supplement-retry-$$" "$test_image" "$config_dir" "$empty_credentials" none "$control_dir"
  runtime_name="$active_container"
  wait_ready "$runtime_name"
  fvol4_assert_complete "$runtime_name"
  seed_claim_fixture "$fixture_dir"
  if fvol4_submit_output="$(docker exec --user thala-core "$runtime_name" /opt/thala/bin/thala --config /etc/thala/daemon.json submit --file /claim/wp4a1-fixtures/submit.json 2>&1)"; then
    echo 'F-VOL4 expected non-smoke submit to remain blocked by IntakeClosed' >&2
    exit 1
  fi
  [[ "$fvol4_submit_output" == *'目前不收新 claim'* ]] || {
    printf '%s\n' "$fvol4_submit_output" >&2
    echo 'F-VOL4 submit was rejected for a reason other than IntakeClosed' >&2
    exit 1
  }
  mark_passed 'F-VOL4(i) restart before Core --init'
  mark_passed 'F-VOL4(ii) CoreInitBeforeCommit rollback and retry'
  mark_passed 'F-VOL4(iii) restart after Core commit before supplementary rows'
  mark_passed 'F-VOL4(iv) restart after supplementation before complete markers'
  mark_passed 'F-VOL4 non-smoke submit remains IntakeClosed'
  cleanup_runtime

  # F-VOL5: complete initialization, remove state.db, then verify startup
  # refuses without rebuilding the DB or changing /claim and /git bytes.
  new_volumes wp4a2-vol5
  config_dir="$work_dir/wp4a2-vol5-config"
  credentials_dir="$work_dir/wp4a2-vol5-credentials"
  mkdir -p "$credentials_dir"
  prepare_config "$release_image" "$config_dir" yes
  init_repo
  start_runtime "thala-wp4a2-vol5-$$" "$release_image" "$config_dir" "$credentials_dir"
  runtime_name="$active_container"
  wait_ready "$runtime_name"
  docker exec --user thala-core "$runtime_name" /opt/thala/bin/thala \
    --config /etc/thala/daemon.json intake open >/dev/null
  docker exec --user thala-core "$runtime_name" /opt/thala/bin/thala \
    --config /etc/thala/daemon.json refresh >/dev/null
  claim_before="$(volume_tree_digest "$release_image" "$claim_volume" /claim)"
  git_before="$(volume_tree_digest "$release_image" "$git_volume" /git)"
  repo_before="$(volume_tree_digest "$release_image" "$repo_volume" /repo)"
  docker stop --time 60 "$runtime_name" >/dev/null
  cleanup_runtime
  docker run --rm --network none --user 0 --mount "type=volume,src=$state_volume,dst=/state" \
    --entrypoint /bin/sh "$release_image" -ec 'rm -f /state/state.db /state/state.db-wal /state/state.db-shm'
  if fvol5_output="$(run_daemon_once "$release_image" ci-wp4a2-vol5 2>&1)"; then
    echo 'F-VOL5 expected complete-volume DB loss refusal' >&2
    exit 1
  fi
  [[ "$fvol5_output" == *'初始化已完成但 state.db 不存在'* && "$fvol5_output" == *'restore-backup'* ]] || {
    printf '%s\n' "$fvol5_output" >&2
    echo 'F-VOL5 refusal omitted the restore-backup recovery instruction' >&2
    exit 1
  }
  docker run --rm --network none --user 0 --mount "type=volume,src=$state_volume,dst=/state" \
    --entrypoint /bin/sh "$release_image" -ec 'test ! -e /state/state.db'
  [[ "$(volume_tree_digest "$release_image" "$claim_volume" /claim)" == "$claim_before" ]] || {
    echo 'F-VOL5 refusal changed /claim runtime or worktree bytes' >&2
    exit 1
  }
  [[ "$(volume_tree_digest "$release_image" "$git_volume" /git)" == "$git_before" ]] || {
    echo 'F-VOL5 refusal changed /git worktree bytes' >&2
    exit 1
  }
  [[ "$(volume_tree_digest "$release_image" "$repo_volume" /repo)" == "$repo_before" ]] || {
    echo 'F-VOL5 refusal changed the repository worktree bytes' >&2
    exit 1
  }
  mark_passed F-VOL5
  cleanup_runtime
  if [[ "${WP8_READY:-0}" == 1 ]]; then
    new_volumes wp4a2-vol5b
    fixture_dir="$work_dir/wp4a2-vol5b-fixtures"
    config_dir="$work_dir/wp4a2-vol5b-config"
    credentials_dir="$work_dir/wp4a2-vol5b-credentials"
    mkdir -p "$fixture_dir" "$credentials_dir"
    prepare_job_credentials "$credentials_dir"
    cp "$repo_root/docker/tests/fixtures/wp4a1-init2-submit.json" "$fixture_dir/submit.json"
    printf '{"paid_call":false,"spawn_descendant_secs":30,"spawn_descendant_levels":0,"sleep_secs":30}\n' > "$fixture_dir/scenario.json"
    prepare_config "$test_image" "$config_dir" yes
    init_repo
    start_runtime "thala-wp4a2-vol5b-$$" "$test_image" "$config_dir" "$credentials_dir"
    runtime_name="$active_container"
    wait_ready "$runtime_name"
    # Bootstrap the complete four-volume set before adding claim data. A nonempty
    # unmarked /claim is correctly refused as a potentially mismatched volume.
    seed_claim_fixture "$fixture_dir"
    docker exec --user thala-core "$runtime_name" /opt/thala/bin/thala \
      --config /etc/thala/daemon.json intake open >/dev/null
    docker exec --user thala-core "$runtime_name" /opt/thala/bin/thala \
      --config /etc/thala/daemon.json refresh >/dev/null
    docker exec --user thala-core "$runtime_name" /opt/thala/bin/thala \
      --config /etc/thala/daemon.json submit --file /claim/wp4a1-fixtures/submit.json >/dev/null
    collected_ref=""
    for _ in $(seq 1 180); do
      collected_ref="$(collected_job_ref "$runtime_name" wp4a1-init2 2>/dev/null || true)"
      [[ -n "$collected_ref" ]] && break
      sleep 1
    done
    [[ -n "$collected_ref" ]] || { echo 'F-VOL5(b) job was not collected' >&2; exit 1; }
    echo "F-VOL5(b) collected leased attempt with process exit and UID clearance: $collected_ref"
    docker stop --time 60 "$runtime_name" >/dev/null
    cleanup_runtime
    # Freeze the completed job artifacts before measuring the refusal baseline.
    claim_before="$(volume_tree_digest "$test_image" "$claim_volume" /claim)"
    git_before="$(volume_tree_digest "$test_image" "$git_volume" /git)"
    repo_before="$(volume_tree_digest "$test_image" "$repo_volume" /repo)"
    docker run --rm --network none --user 0 --mount "type=volume,src=$state_volume,dst=/state" \
      --entrypoint /bin/sh "$test_image" -ec 'rm -f /state/state.db /state/state.db-wal /state/state.db-shm'
    if fvol5_output="$(run_daemon_once "$test_image" ci-wp4a2-vol5b 2>&1)"; then
      echo 'F-VOL5(b) expected complete-volume DB loss refusal' >&2
      exit 1
    fi
    [[ "$fvol5_output" == *'初始化已完成但 state.db 不存在'* && "$fvol5_output" == *'restore-backup'* ]] || {
      printf '%s\n' "$fvol5_output" >&2
      echo 'F-VOL5(b) refusal omitted the restore-backup recovery instruction' >&2
      exit 1
    }
    docker run --rm --network none --user 0 --mount "type=volume,src=$state_volume,dst=/state" \
      --entrypoint /bin/sh "$test_image" -ec 'test ! -e /state/state.db && test ! -e /state/state.db-wal && test ! -e /state/state.db-shm'
    [[ "$(volume_tree_digest "$test_image" "$claim_volume" /claim)" == "$claim_before" ]] || {
      echo 'F-VOL5(b) refusal changed /claim bytes' >&2
      exit 1
    }
    [[ "$(volume_tree_digest "$test_image" "$git_volume" /git)" == "$git_before" ]] || {
      echo 'F-VOL5(b) refusal changed /git bytes' >&2
      exit 1
    }
    [[ "$(volume_tree_digest "$test_image" "$repo_volume" /repo)" == "$repo_before" ]] || {
      echo 'F-VOL5(b) refusal changed the repository bytes' >&2
      exit 1
    }
    mark_passed 'F-VOL5(b)'
    cleanup_runtime
  fi
else
  mark_deferred 'F-VOL1, F-VOL3, F-VOL4, F-VOL5, F-INIT3 complete topology' WP4a-2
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
  doctor_repo_args=()
  if [[ -n "$repo_volume" ]]; then doctor_repo_args=(--mount "type=volume,src=$repo_volume,dst=/repo"); fi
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
    "${doctor_repo_args[@]}" \
    --mount "type=bind,src=$doctor_config_dir,dst=/etc/thala,readonly" \
    --mount "type=bind,src=$doctor_config_dir/skills,dst=/skills,readonly" \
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
    docker exec -u 0 "$doctor_container" /bin/kill -9 "$current_core"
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

  docker exec -i -u 0 "$doctor_container" python3 - <<'PY'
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
  credentials_dir="$work_dir/wp4a1-init2-credentials"
  prepare_job_credentials "$credentials_dir"
  mkdir -p "$fixture_dir"
  cp "$repo_root/docker/tests/fixtures/wp4a1-init2-submit.json" "$fixture_dir/submit.json"
  printf '{"paid_call":false,"spawn_descendant_secs":420,"spawn_descendant_levels":1,"sleep_secs":420}\n' > "$fixture_dir/scenario.json"
  python3 -m json.tool "$fixture_dir/submit.json" >/dev/null
  prepare_config "$test_image" "$config_dir" yes
  prepare_initialized_volumes "$test_image" "$config_dir"
  init_repo
  start_runtime "thala-wp4a1-init2-$$" "$test_image" "$config_dir" "$credentials_dir" none "" image no yes
  runtime_name="$active_container"
  wait_ready "$runtime_name"
  seed_claim_fixture "$fixture_dir"
  instance_before="$(docker exec -u 0 "$runtime_name" cat /run/thala/instance-id)"
  docker exec --user thala-core "$runtime_name" /opt/thala/bin/thala \
    --config /etc/thala/daemon.json intake open >/dev/null
  docker exec --user thala-core "$runtime_name" /opt/thala/bin/thala \
    --config /etc/thala/daemon.json refresh >/dev/null
  docker exec --user thala-core "$runtime_name" /opt/thala/bin/thala \
    --config /etc/thala/daemon.json submit --file /claim/wp4a1-fixtures/submit.json >/dev/null

  child_pid=""
  for _ in $(seq 1 180); do
    initial_ref="$(launched_job_ref "$runtime_name" wp4a1-init2)"
    child_pid="$(launched_job_child_pid "$runtime_name" "$initial_ref")"
    if [[ "$child_pid" =~ ^[0-9]+$ ]]; then break; fi
    sleep 1
  done
  [[ "$child_pid" =~ ^[0-9]+$ ]] || {
    dump_runtime_diagnostics "$runtime_name" || true
    docker exec -i -u 0 "$runtime_name" python3 - <<'PY' >&2 || true
import json
import pathlib
import sqlite3

try:
    config = json.loads(pathlib.Path('/etc/thala/daemon.json').read_text())
    db = sqlite3.connect('file:/state/state.db?mode=ro', uri=True, timeout=5)
    row = db.execute(
        'SELECT job_id,attempt FROM jobs WHERE claim_id=? AND is_current=1 '
        'ORDER BY created_seq DESC LIMIT 1',
        ('wp4a1-init2',),
    ).fetchone()
    if row is None:
        print('F-INIT2 job runtime diagnostics: no current job row for wp4a1-init2')
    else:
        runtime_dir = pathlib.Path(config['paths']['runtime_root']) / f'job-{row[0]}@{row[1]}'
        print(f'F-INIT2 job runtime directory: {runtime_dir}')
        for name in ('stderr.log', 'wrapper.stderr.log'):
            path = runtime_dir / name
            try:
                contents = path.read_text(errors='replace')
                print(f'{name} (first 2000 characters):\n{contents[:2000]}')
            except OSError as error:
                print(f'{name}: {error}')
except (OSError, ValueError, sqlite3.Error, KeyError) as error:
    print(f'F-INIT2 job runtime diagnostics: {error}')

scenario = pathlib.Path('/claim/wp4a1-fixtures/scenario.json')
try:
    print(f'F-INIT2 scenario ({scenario}):\n{scenario.read_text(errors="replace")}')
except OSError as error:
    print(f'F-INIT2 scenario ({scenario}): {error}')
PY
    echo 'F-INIT2 could not launch the long fake Codex job descendant' >&2
    exit 1
  }
  python3 - "$child_pid" <<'PY'
import sys

assert int(sys.argv[1]) > 1
PY
  job_ref=""
  for _ in $(seq 1 60); do
    job_ref="$(docker exec -u 0 "$runtime_name" python3 -c 'import sqlite3
db=sqlite3.connect("/state/state.db", timeout=5)
row=db.execute("SELECT job_id,attempt FROM jobs WHERE claim_id=? AND is_current=1 ORDER BY created_seq DESC LIMIT 1", ("wp4a1-init2",)).fetchone()
if row: print(f"{row[0]}|{row[1]}")' 2>/dev/null || true)"
    [[ -n "$job_ref" ]] && break
    sleep 1
  done
  [[ -n "$job_ref" ]] || { echo 'F-INIT2 did not create a current job row' >&2; exit 1; }

  child_active() {
    docker exec -u 0 "$runtime_name" python3 -c 'import pathlib,sys
p=pathlib.Path("/proc")/sys.argv[1]
try:
    status=(p/"status").read_text()
    state=next(line.split()[1] for line in status.splitlines() if line.startswith("State:"))
    raise SystemExit(0 if state != "Z" else 1)
except OSError:
    raise SystemExit(1)' "$child_pid" >/dev/null 2>&1
  }
  child_active || { echo 'F-INIT2 descendant exited before supervisor restart' >&2; exit 1; }
  docker exec -i -u 0 "$runtime_name" python3 - "$child_pid" <<'PY'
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
  launch_ref="$(launched_job_ref "$runtime_name" wp4a1-init2)"
  [[ -n "$launch_ref" ]] || { echo 'F-C8B3 launched job has no wrapper pid' >&2; exit 1; }
  # The process port accepts a wrapper RuntimeRecord, not a fabricated envelope
  # for a setsid descendant. Verify the child's active UID lease as well as the
  # root wrapper identity, then inspect that job through the production port.
  assert_live_launch_process "$runtime_name" "$launch_ref"
  mark_passed F-C8B3

  for restart in $(seq 1 10); do
    old_pid="$(daemon_pid "$runtime_name")"
    [[ "$old_pid" =~ ^[1-9][0-9]*$ ]] || { echo 'F-INIT2 supervised daemon PID is absent' >&2; exit 1; }
    echo "F-INIT2 kill $restart/10: supervised daemon pid=$old_pid" >&2
    docker exec -u 0 "$runtime_name" cat /run/thala/init-health.json >&2
    docker exec -u 0 "$runtime_name" /bin/kill -9 "$old_pid"
    if (( restart < 10 )); then
      wait_new_daemon "$runtime_name" "$old_pid"
    else
      wait_health "$runtime_name" restarts_exhausted 10 9
    fi
  done
  child_active || { echo 'F-INIT2 setsid job died while the real daemon exhausted restarts' >&2; exit 1; }
  [[ "$(docker exec -u 0 "$runtime_name" cat /run/thala/instance-id)" == "$instance_before" ]] || {
    echo 'F-INIT2 runtime instance changed before SIGHUP recovery' >&2
    exit 1
  }
  docker kill --signal HUP "$runtime_name" >/dev/null
  wait_health "$runtime_name" running 11 0
  [[ "$(docker exec -u 0 "$runtime_name" cat /run/thala/instance-id)" == "$instance_before" ]] || {
    echo 'F-INIT2 runtime instance changed after exhausted-state SIGHUP' >&2
    exit 1
  }
  collected="$(docker exec -u 0 "$runtime_name" python3 -c 'import sqlite3,sys
job_id,attempt=sys.argv[1].split("|")
db=sqlite3.connect("/state/state.db", timeout=5)
print(db.execute("SELECT terminal_collected FROM jobs WHERE job_id=? AND attempt=?", (job_id,int(attempt))).fetchone()[0])' "$job_ref")"
  [[ "$collected" == 0 ]] || { echo 'F-INIT2 collected the job while its escaped child was alive' >&2; exit 1; }

  docker kill --signal HUP "$runtime_name" >/dev/null
  wait_health "$runtime_name" running 12 0
  child_active || { echo 'F-INIT2 setsid job died during normal daemon reload' >&2; exit 1; }
  [[ "$(docker exec -u 0 "$runtime_name" cat /run/thala/instance-id)" == "$instance_before" ]] || {
    echo 'F-INIT2 runtime instance changed during normal daemon reload' >&2
    exit 1
  }

  collected=0
  for _ in $(seq 1 900); do
    child_active || true
    collected="$(docker exec -u 0 "$runtime_name" python3 -c 'import sqlite3,sys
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
  prepare_job_credentials "$credentials_dir"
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
    json.dumps({'paid_call': False, 'spawn_descendant_secs': 420, 'spawn_descendant_levels': 1, 'sleep_secs': 420, 'git_actions': [['-c', 'alias.wp8-connect=!python3 /etc/thala/wp8-connect.py >/dev/null 2>&1 &', 'wp8-connect']]}) + '\n'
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
config['docker_probe_secs'] = 10
config['tick_interval_ms'] = 250
path.write_text(json.dumps(config, indent=2, sort_keys=True) + '\n')
PY
  prepare_initialized_volumes "$release_image" "$config_dir"
  init_repo
  bridge_gateway="$(docker_bridge_gateway)"
  cp "$repo_root/docker/tests/fixtures/wp8-connect.py" "$config_dir/wp8-connect.py"
  printf '%s\n' "$bridge_gateway" > "$config_dir/wp8-gateway"
  printf 'before\n' > "$config_dir/wp8-phase"
  start_runtime "thala-wp4a1-img10-$$" "$release_image" "$config_dir" "$credentials_dir" bridge "" image no yes
  runtime_name="$active_container"
  wait_ready "$runtime_name"
  seed_claim_fixture "$fixture_dir"
  [[ "$(docker_api_gate_is_open "$runtime_name")" == no ]] || {
    echo 'F-IMG10 DockerApiReachable was already open before the fake endpoint was started' >&2
    exit 1
  }
  docker exec --user thala-core "$runtime_name" /opt/thala/bin/thala \
    --config /etc/thala/daemon.json intake open >/dev/null
  docker exec --user thala-core "$runtime_name" /opt/thala/bin/thala \
    --config /etc/thala/daemon.json refresh >/dev/null
  docker exec --user thala-core "$runtime_name" /opt/thala/bin/thala \
    --config /etc/thala/daemon.json submit --file /claim/wp4a1-fixtures/wp4a1-img10-active.json >/dev/null

  active_ref=""
  child_pid=""
  for _ in $(seq 1 180); do
    active_ref="$(launched_job_ref "$runtime_name" wp4a1-img10-active)"
    child_pid="$(launched_job_child_pid "$runtime_name" "$active_ref")"
    if [[ -n "$active_ref" && "$child_pid" =~ ^[0-9]+$ ]]; then break; fi
    sleep 0.25
  done
  [[ -n "$active_ref" && "$child_pid" =~ ^[0-9]+$ ]] || {
    docker logs "$runtime_name" >&2 || true
    echo 'F-IMG10 could not start its long-running fake job before opening the endpoint' >&2
    exit 1
  }
  child_active() {
    docker exec -u 0 "$runtime_name" python3 -c 'import pathlib,sys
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

  probe_stamp() {
    docker exec -u 0 "$runtime_name" python3 -c 'import sqlite3
row=sqlite3.connect("/state/state.db").execute("SELECT last_started_unix FROM refresh_freshness WHERE kind=?", ("docker_api_probe",)).fetchone()
print(row[0] if row else 0)'
  }
  job_connected() {
    docker exec -i -u 0 "$runtime_name" python3 - "$active_ref" "$1" <<'PYJOB'
import json, pathlib, sqlite3, sys
job, attempt, _, _ = sys.argv[1].split('|')
config = json.loads(pathlib.Path('/etc/thala/daemon.json').read_text())
launch = json.loads((pathlib.Path(config['paths']['runtime_root']) / f'job-{job}@{attempt}' / 'launch.json').read_text())
lease = sqlite3.connect('/state/state.db').execute('SELECT uid FROM uid_leases WHERE job_id=? AND attempt=? AND released_seq IS NULL', (job,int(attempt))).fetchone()
try:
    records = [json.loads(line) for line in (pathlib.Path(launch['job_home']) / 'wp8-connections.jsonl').read_text().splitlines()]
except OSError:
    raise SystemExit(1)
assert lease is not None
raise SystemExit(0 if any(record['phase'] == sys.argv[2] and record['uid'] == lease[0] for record in records) else 1)
PYJOB
  }
  # Open the endpoint just after a completed probe so the first connection is proven before
  # the next detection, with no timing guess about the previous launch's probe schedule.
  previous_probe="$(probe_stamp)"
  for _ in $(seq 1 240); do
    [[ "$(probe_stamp)" != "$previous_probe" ]] && break
    sleep 0.1
  done
  [[ "$(probe_stamp)" != "$previous_probe" ]] || { echo 'F-IMG10 probe did not advance' >&2; exit 1; }
  start_docker_api_listener "$bridge_gateway" wp4a1-img10-api
  connected=0
  for _ in $(seq 1 50); do
    if job_connected before; then connected=1; break; fi
    sleep 0.05
  done
  [[ "$connected" == 1 && "$(docker_api_gate_is_open "$runtime_name")" == no ]] || {
    echo 'F-IMG10 existing job did not connect before Docker API detection' >&2; exit 1;
  }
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
  printf 'after\n' > "$config_dir/wp8-phase"
  connected=0
  for _ in $(seq 1 100); do
    if job_connected after; then connected=1; break; fi
    sleep 0.05
  done
  [[ "$connected" == 1 ]] || { echo 'F-IMG10 existing job lost network access at the gate' >&2; exit 1; }
  health_status=0
  docker exec --user thala-core "$runtime_name" /opt/thala/bin/thala --config /etc/thala/daemon.json health \
    > "$work_dir/wp8-img10-health.log" 2>&1 || health_status=$?
  [[ "$health_status" == 1 ]] || { cat "$work_dir/wp8-img10-health.log" >&2; echo "F-IMG10 health returned $health_status, expected 1" >&2; exit 1; }
  docker exec -i -u 0 "$runtime_name" python3 - <<'PYSECURITY'
import json, pathlib, sqlite3, time
entries=json.loads(pathlib.Path('/state/daemon-doctor.json').read_text())
entry=next(item for item in entries if item['kind']=='docker_api_reachable')
assert entry['detail'].startswith('error:'), entry
assert 'drain --wait' in entry['detail'] and 'down --crash' in entry['detail'], entry
row=sqlite3.connect('/state/state.db').execute("SELECT last_started_unix FROM refresh_freshness WHERE kind='docker_api_probe'").fetchone()
assert row is not None and 0 <= time.time()-row[0] <= 20, row
print('X3 未完成：取證期間 DockerApiReachable 已開啟，既有 job 在偵測前後仍可連線')
PYSECURITY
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
  IFS='|' read -r blocked_stage blocked_attempt <<< "$blocked_ready_ref"
  docker exec -i -u 0 "$runtime_name" python3 - wp4a1-img10-blocked <<'PY'
import json
import sqlite3
import sys

db = sqlite3.connect('/state/state.db', timeout=5)
rows = db.execute(
    'SELECT r.refusals_json FROM launch_refusals r JOIN jobs j USING(job_id,attempt) WHERE j.claim_id=?',
    (sys.argv[1],),
).fetchall()
assert all(json.loads(row[0]) == [] for row in rows), rows
assert db.execute('SELECT count(*) FROM jobs WHERE claim_id=?', (sys.argv[1],)).fetchone()[0] == 0
print('F-IMG10 waiting job has no recorded launch refusals')
PY
  [[ -z "$(launched_job_ref "$runtime_name" wp4a1-img10-blocked)" ]] || {
    echo 'F-IMG10 launched the second job before the DockerApiReachable recovery check' >&2
    exit 1
  }
  echo "F-IMG10 second claim derives ReadyJob with configured UID pools and two authorization slots: $blocked_ready_ref"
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
  sleep 10.2
  [[ "$(docker_api_gate_is_open "$runtime_name")" == yes ]] || {
    echo 'F-IMG10 closed DockerApiReachable after only one unavailable probe period' >&2
    exit 1
  }
  sleep 10.2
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
  IFS='|' read -r blocked_job_id launched_attempt _ <<< "$blocked_ref"
  [[ "$launched_attempt" == "$blocked_attempt" ]] || { echo 'F-IMG10 recovery changed the ReadyJob attempt' >&2; exit 1; }
  docker exec -i -u 0 "$runtime_name" python3 - "$blocked_job_id" "$blocked_attempt" "$blocked_stage" <<'PY'
import sqlite3,sys
db=sqlite3.connect('/state/state.db', timeout=5)
row=db.execute('SELECT stage_id FROM jobs WHERE job_id=? AND attempt=?',
               (sys.argv[1],int(sys.argv[2]))).fetchone()
assert row == (sys.argv[3],), row
PY
  blocked_child_pid=""
  for _ in $(seq 1 180); do
    blocked_child_pid="$(launched_job_child_pid "$runtime_name" "$blocked_ref")"
    [[ "$blocked_child_pid" =~ ^[0-9]+$ ]] && break
    sleep 0.25
  done
  [[ "$blocked_child_pid" =~ ^[0-9]+$ ]] || {
    dump_runtime_diagnostics "$runtime_name" || true
    echo 'F-IMG10 recovered wrapper did not start its own harness descendant' >&2
    exit 1
  }
  assert_live_launch_process "$runtime_name" "$blocked_ref"
  child_active || { echo 'F-IMG10 recovery affected the existing job process' >&2; exit 1; }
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
  docker exec -i -u 0 "$ack_runtime" python3 - <<'PY'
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
    copied="$(docker exec -u 0 "$runtime_name" python3 -c 'from pathlib import Path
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
    copied="$(docker exec -u 0 "$runtime_name" python3 -c 'from pathlib import Path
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

if [[ "${WP4B_READY:-0}" == 1 && "${WP4A2_READY:-0}" == 1 ]]; then
  # F-INIT6: health reports unhealthy on exhausted or no ready, degraded on drain gate
  new_volumes wp4a1-init6
  init6_config_dir="$work_dir/wp4a1-init6-config"
  init6_credentials_dir="$work_dir/wp4a1-init6-credentials"
  mkdir -p "$init6_credentials_dir"
  prepare_config "$release_image" "$init6_config_dir" no
  prepare_initialized_volumes "$release_image" "$init6_config_dir"
  init_repo
  start_runtime "thala-wp4a1-init6-$$" "$release_image" "$init6_config_dir" "$init6_credentials_dir"
  init6_runtime="$active_container"
  wait_ready "$init6_runtime"

  # Case 1: restarts_exhausted -> health exits 1
  init6_original="$(docker exec -u 0 "$init6_runtime" python3 -c 'import base64,pathlib; print(base64.b64encode(pathlib.Path("/run/thala/init-health.json").read_bytes()).decode())')"
  docker exec -u 0 "$init6_runtime" python3 -c 'import json,pathlib; p=pathlib.Path("/run/thala/init-health.json"); d=json.loads(p.read_text()); d["state"]="restarts_exhausted"; p.write_text(json.dumps(d))'
  init6_code=0
  docker exec "$init6_runtime" /opt/thala/bin/thala health >/dev/null 2>&1 || init6_code=$?
  [[ "$init6_code" == 1 ]] || { echo "F-INIT6 restarts_exhausted expected exit 1, got $init6_code" >&2; exit 1; }
  docker exec -u 0 "$init6_runtime" python3 -c 'import base64,pathlib,sys; pathlib.Path("/run/thala/init-health.json").write_bytes(base64.b64decode(sys.argv[1]))' "$init6_original"

  # Case 2: delayed ready -> health exits 1
  docker exec -u 0 "$init6_runtime" python3 -c 'import pathlib,os,time; p=pathlib.Path("/run/thala/instance-id"); os.utime(p,(time.time()-121,time.time()-121)); pathlib.Path("/state/daemon-ready.json").rename("/state/ready-held")'
  init6_code=0
  docker exec "$init6_runtime" /opt/thala/bin/thala health >/dev/null 2>&1 || init6_code=$?
  docker exec -u 0 "$init6_runtime" python3 -c 'import pathlib,os; pathlib.Path("/state/ready-held").rename("/state/daemon-ready.json"); os.utime("/run/thala/instance-id",None)'
  [[ "$init6_code" == 1 ]] || { echo "F-INIT6 delayed ready expected exit 1, got $init6_code" >&2; exit 1; }

  # Case 3: Drain gate -> health exits 2 (degraded)
  docker exec --user thala-core "$init6_runtime" sh -c 'if [ -f /etc/thala/daemon.json ]; then export THALA_CONFIG=/etc/thala/daemon.json; else export THALA_CONFIG=/opt/thala/daemon.default.json; fi; exec /opt/thala/bin/thala drain --reason operator' >/dev/null
  init6_code=0
  docker exec "$init6_runtime" /opt/thala/bin/thala health >/dev/null 2>&1 || init6_code=$?
  [[ "$init6_code" == 2 ]] || { echo "F-INIT6 drain gate expected exit 2, got $init6_code" >&2; exit 1; }
  docker exec --user thala-core "$init6_runtime" sh -c 'if [ -f /etc/thala/daemon.json ]; then export THALA_CONFIG=/etc/thala/daemon.json; else export THALA_CONFIG=/opt/thala/daemon.default.json; fi; exec /opt/thala/bin/thala drain --reopen' >/dev/null
  docker exec "$init6_runtime" /opt/thala/bin/thala health >/dev/null || { echo "F-INIT6 reopen drain failed" >&2; exit 1; }

  mark_passed F-INIT6
  cleanup_runtime

  # F-IMG7: preflight / daemon refusal on reachable Docker TCP unless acknowledged
  bridge_gateway="$(docker_bridge_gateway)"
  start_docker_api_listener "$bridge_gateway" wp4a1-img7-api

  # Case 1: Preflight check on host refuses with exit 3
  # M5: preflight is an ops-recorded host command (command map kinds=[]), so the ops hook
  # requires THALA_HOST_ROOT. Give it a throwaway host root; the refusal assertion is unchanged.
  img7_host_root="$work_dir/wp4a1-img7-host-root"
  mkdir -p "$img7_host_root"
  preflight_code=0
  THALA_HOST_ROOT="$img7_host_root" THALA_IMAGE="$release_image" THALA_DOCKER_NETWORK=bridge \
    bash "$repo_root/scripts/container/thala-ctl" preflight >/dev/null 2>&1 || preflight_code=$?
  [[ "$preflight_code" == 3 ]] || { echo "F-IMG7 preflight expected exit 3, got $preflight_code" >&2; exit 1; }

  # Case 2: Daemon refusal without ack
  img7_config_dir="$work_dir/wp4a1-img7-refuse-config"
  mkdir -p "$img7_config_dir"
  prepare_config "$release_image" "$img7_config_dir" no
  python3 - "$img7_config_dir/daemon.json" <<'PY'
import json, pathlib, sys
path = pathlib.Path(sys.argv[1])
config = json.loads(path.read_text())
config['docker_api_reachable_ack'] = False
path.write_text(json.dumps(config, indent=2, sort_keys=True) + '\n')
PY
  daemon_exit=0
  docker run --rm --network bridge --read-only \
    --security-opt=no-new-privileges --cap-drop=ALL \
    --cap-add=DAC_OVERRIDE --cap-add=SETUID --cap-add=SETGID \
    --cap-add=CHOWN --cap-add=FOWNER --cap-add=KILL \
    --tmpfs /run/thala:rw,nosuid,nodev,mode=0755 \
    --tmpfs /tmp:rw,nosuid,nodev,mode=1777 \
    --mount "type=bind,src=$img7_config_dir,dst=/etc/thala,readonly" \
    --env THALA_RUNTIME_INSTANCE_ID=wp4a1-img7-refusal \
    --entrypoint /opt/thala/bin/thala-daemon "$release_image" --config /etc/thala/daemon.json >/dev/null 2>&1 || daemon_exit=$?
  [[ "$daemon_exit" != 0 ]] || { echo "F-IMG7 daemon expected refusal, got 0" >&2; exit 1; }

  # Case 3: Daemon start with ack -> doctor error DockerApiReachable -> thala health exit 1
  new_volumes wp4a1-img7-ack
  img7_ack_config_dir="$work_dir/wp4a1-img7-ack-config"
  img7_ack_credentials_dir="$work_dir/wp4a1-img7-ack-credentials"
  mkdir -p "$img7_ack_credentials_dir"
  prepare_config "$release_image" "$img7_ack_config_dir" no
  python3 - "$img7_ack_config_dir/daemon.json" <<'PY'
import json, pathlib, sys
path = pathlib.Path(sys.argv[1])
config = json.loads(path.read_text())
config['docker_api_reachable_ack'] = True
config['docker_probe_secs'] = 1
config['tick_interval_ms'] = 250
path.write_text(json.dumps(config, indent=2, sort_keys=True) + '\n')
PY
  prepare_initialized_volumes "$release_image" "$img7_ack_config_dir"
  init_repo
  start_runtime "thala-wp4a1-img7-ack-$$" "$release_image" "$img7_ack_config_dir" "$img7_ack_credentials_dir" bridge
  img7_ack_runtime="$active_container"
  wait_ready "$img7_ack_runtime"
  wait_for_doctor_entries "$img7_ack_runtime" docker_api_reachable

  exit_code=0
  docker exec "$img7_ack_runtime" /opt/thala/bin/thala health >/dev/null 2>&1 || exit_code=$?
  [[ "$exit_code" == 1 ]] || { echo "F-IMG7 ack mode expected health exit 1, got $exit_code" >&2; exit 1; }

  mark_passed F-IMG7
  stop_docker_api_listener
  cleanup_runtime
else
  mark_deferred 'F-IMG7, F-INIT6' WP4b
fi
mark_deferred 'M3 container reruns' WP14

printf 'WP4a-1 deferred fixture summary: passed=%s deferred=%s\n' "${#passed[@]}" "${#deferred[@]}"
printf 'passed: %s\n' "${passed[*]:-(none)}"
printf 'deferred: %s\n' "${deferred[*]:-(none)}"

# Once WP8 is enabled these four fixtures are mandatory. A future branch or readiness
# regression must fail acceptance instead of quietly moving one back to DEFERRED.
if [[ "${WP8_READY:-0}" == 1 ]]; then
  for required in 'F-VOL5(b)' F-INIT2 F-C8B3 F-IMG10; do
    found=0
    for fixture in "${passed[@]}"; do
      if [[ "$fixture" == "$required" ]]; then found=1; break; fi
    done
    (( found == 1 )) || { echo "WP8 required container fixture did not pass: $required" >&2; exit 1; }
  done
fi
