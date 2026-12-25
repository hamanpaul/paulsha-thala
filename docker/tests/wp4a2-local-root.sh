#!/usr/bin/env bash
# F-VOL3 Local/root counterpart: run only by the orchestrator/CI with Docker.
set -euo pipefail
image="${1:?usage: wp4a2-local-root.sh CI_RELEASE_IMAGE}"
docker run --rm -i --network none --user 0 --read-only \
  --security-opt=no-new-privileges --cap-drop=ALL \
  --cap-add=DAC_OVERRIDE --cap-add=SETUID --cap-add=SETGID \
  --cap-add=CHOWN --cap-add=FOWNER --cap-add=KILL \
  --tmpfs /tmp:rw,exec,nosuid,nodev,mode=1777 \
  --entrypoint /bin/bash "$image" -s <<'SH'
set -euo pipefail
task_dir="$(mktemp -d /tmp/wp4a2-local.XXXXXX)"
chmod 0755 "$task_dir"
daemon_pid=''
cleanup() {
  if [[ -n "$daemon_pid" ]]; then kill "$daemon_pid" 2>/dev/null || true; wait "$daemon_pid" || true; fi
}
trap cleanup EXIT
for state_case in existing missing interrupted inaccessible; do
  case_dir="$task_dir/$state_case"
  mkdir -p "$case_dir/repo"
  chmod 0755 "$case_dir" "$case_dir/repo"
  chown 23003:23003 "$case_dir/repo"
  runuser -u thala-core -- git -C "$case_dir/repo" init -q
  mkdir -p "$case_dir/repo/.git/logs" "$case_dir/repo/.git/worktrees" "$case_dir/runtime"
  chmod 0755 "$case_dir/runtime"
  chown -R 23003:23003 "$case_dir/repo"
  if [[ "$state_case" != missing ]]; then
    if [[ "$state_case" == interrupted ]]; then
      # Durable snapshot of interruption after mkdir and before Core chown.
      printf '["state"]\n' > "$case_dir/.layout-initializing.json"
      chmod 0600 "$case_dir/.layout-initializing.json"
    fi
    mkdir "$case_dir/state"
    chmod 0700 "$case_dir/state"
    if [[ "$state_case" == existing ]]; then chown 23003:23003 "$case_dir/state"; fi
  fi
  python3 - "$case_dir" <<'PY'
import json, pathlib, sys
root = pathlib.Path(sys.argv[1])
config = json.loads(pathlib.Path('/opt/thala/daemon.default.json').read_text())
config['deployment'] = 'local'
config['repo_dir'] = str(root / 'repo')
config['paths']['state_dir'] = str(root / 'state')
config['paths']['state_db'] = str(root / 'state/state.db')
config['paths']['monitor_endpoint'] = str(root / 'state/monitor.sock')
for name, value in config['paths'].items():
    if isinstance(value, str) and value.startswith('/claim/'):
        config['paths'][name] = str(root / value.lstrip('/'))
config['paths']['runtime_root'] = str(root / 'runtime')
config['tick_interval_ms'] = 100
skills = root / 'skills'
skills.mkdir()
config['paths']['skills_root'] = str(skills)
(root / 'daemon.json').write_text(json.dumps(config))
PY
  /opt/thala/bin/thala-daemon --config "$case_dir/daemon.json" >"$case_dir/log" 2>&1 &
  daemon_pid="$!"
  if [[ "$state_case" == inaccessible ]]; then
    if wait "$daemon_pid"; then echo 'Local Core-inaccessible state unexpectedly accepted' >&2; exit 1; fi
    daemon_pid=''
    grep -q 'requires state directory' "$case_dir/log"
    test ! -e "$case_dir/state/state.db"
    continue
  fi
  ready=0
  for _ in $(seq 1 300); do
    if [[ -f "$case_dir/state/daemon-ready.json" ]]; then ready=1; break; fi
    if ! kill -0 "$daemon_pid" 2>/dev/null; then break; fi
    sleep 0.1
  done
  if (( ready != 1 )); then cat "$case_dir/log" >&2; exit 1; fi
  test ! -e "$case_dir/.layout-initializing.json"
  python3 - "$case_dir/state" <<'PY'
import json, pathlib, sqlite3, stat, subprocess, sys
root = pathlib.Path(sys.argv[1])
for path in (root, root / 'state.db'):
    metadata = path.stat()
    assert (metadata.st_uid, metadata.st_gid) == (23003, 23003), (path, metadata)
assert stat.S_IMODE((root / 'state.db').stat().st_mode) == 0o600
marker = json.loads((root / 'volume-set.json').read_text())
assert marker['state'] == 'complete'
db = sqlite3.connect(f'file:{root}/state.db?mode=ro', uri=True)
try:
    info = subprocess.run(['/opt/thala/bin/thala-daemon', '--build-info'], check=True,
                          capture_output=True, text=True)
    target = json.loads(info.stdout)['schema_contract']['migration_target']
    if type(target) is not int or target < 5:
        raise ValueError('invalid migration_target')
except (OSError, subprocess.SubprocessError, ValueError, KeyError, TypeError):
    target = db.execute('SELECT MAX(version) FROM schema_compat').fetchone()[0]
    print('無法取得 daemon 目標版本；改檢查資料庫內部一致性')
assert type(target) is int and target >= 5
assert db.execute('PRAGMA user_version').fetchone()[0] == target
assert db.execute('SELECT version, min_reader, min_writer FROM schema_compat ORDER BY version').fetchall() == [(v, v, v) for v in range(5, target + 1)]
assert db.execute('SELECT volume_set_key FROM volume_identity').fetchone()[0] == marker['key']
assert db.execute("SELECT count(*) FROM dispatch_gates WHERE reason='intake_closed' AND closed_seq IS NULL").fetchone()[0] == 1
db.close()
PY
  kill "$daemon_pid"
  wait "$daemon_pid"
  daemon_pid=''
done
echo 'PASS F-VOL3/F-VOL4 Local root initialization, mkdir-before-chown recovery and inaccessible-state refusal'
SH
