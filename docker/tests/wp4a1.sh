#!/usr/bin/env bash
set -euo pipefail

if (($# != 2)); then
  echo "usage: docker/tests/wp4a1.sh CI_RELEASE_IMAGE CI_TEST_IMAGE" >&2
  exit 2
fi
release_image="$1"
test_image="$2"
fixture_tmp="$(mktemp -d)"
listener_pid=""
active_init_container=""
cleanup() {
  if [[ -n "$active_init_container" ]]; then
    docker rm -f "$active_init_container" >/dev/null 2>&1 || true
  fi
  if [[ -n "$listener_pid" ]]; then
    kill "$listener_pid" >/dev/null 2>&1 || true
    wait "$listener_pid" >/dev/null 2>&1 || true
  fi
  rm -rf "$fixture_tmp"
}
trap cleanup EXIT
repo_root="$(git rev-parse --show-toplevel)"
expected_source_tree=unknown
if [[ -z "$(git -C "$repo_root" status --porcelain --untracked-files=normal)" ]]; then
  expected_source_tree="$(git -C "$repo_root" rev-parse HEAD)"
fi

check_flavor() {
  local image="$1" expected="$2"
  local flavor
  flavor="$(docker image inspect --format '{{ index .Config.Labels "thala.flavor" }}' "$image")"
  [[ "$flavor" == "$expected" ]] || { echo "$image has flavor $flavor, expected $expected" >&2; return 1; }
}

check_flavor "$release_image" ci-release
check_flavor "$test_image" ci-test

check_entrypoint() {
  local image="$1"
  local entrypoint
  entrypoint="$(docker image inspect --format '{{json .Config.Entrypoint}}' "$image")"
  [[ "$entrypoint" == '["/usr/bin/tini","-s","--","/opt/thala/bin/thala-init"]' ]] || {
    echo "$image has unexpected entrypoint: $entrypoint" >&2
    return 1
  }
}

for image in "$release_image" "$test_image"; do
  check_entrypoint "$image"
  image_id="$(docker image inspect --format '{{.Id}}' "$image")"
  flavor="$(docker image inspect --format '{{ index .Config.Labels "thala.flavor" }}' "$image")"
  revision="$(docker image inspect --format '{{ index .Config.Labels "org.opencontainers.image.revision" }}' "$image")"
  [[ "$revision" == "$expected_source_tree" ]] || {
    echo "$image revision label is $revision, expected $expected_source_tree" >&2
    exit 1
  }
  printf 'WP4a-1 image: id=%s flavor=%s\n' "$image_id" "$flavor"
  if [[ -n "${GITHUB_STEP_SUMMARY:-}" ]]; then
    printf -- '- `%s`: `%s` (`%s`)\n' "$flavor" "$image_id" "$image" >> "$GITHUB_STEP_SUMMARY"
  fi
done

check_image() {
  local image="$1" expected_flavor="$2" cap_args=()
  cap_args=(--cap-drop=ALL --cap-add=DAC_OVERRIDE --cap-add=SETUID --cap-add=SETGID --cap-add=CHOWN --cap-add=FOWNER --cap-add=KILL)
  docker run --rm -i --read-only --security-opt=no-new-privileges \
    "${cap_args[@]}" --env "WP4A1_EXPECTED_SOURCE_TREE=$expected_source_tree" \
    --entrypoint python3 "$image" - "$expected_flavor" <<'PY'
import errno
import json
import os
import pathlib
import pwd
import grp
import re
import socket
import subprocess
import shutil
import sys

expected_flavor = sys.argv[1]
expected_source_tree = os.environ['WP4A1_EXPECTED_SOURCE_TREE']
root = pathlib.Path('/opt/thala')
expected_binary_flavor = 'release' if expected_flavor == 'ci-release' else 'test_support'
for name in ('thala-daemon', 'thala-core', 'thala'):
    binary = root / 'bin' / name
    assert binary.is_file() and os.access(binary, os.X_OK), f'missing {binary}'
    info = json.loads(subprocess.check_output([str(binary), '--build-info'], text=True))
    assert info['build_flavor'] == expected_binary_flavor, (name, info)
    assert info['source_tree'] == expected_source_tree, (name, info, expected_source_tree)
    raw = binary.read_bytes()
    marker = b'THALA_TEST_SUPPORT_BUILD'
    assert (marker in raw) == (expected_flavor == 'ci-test'), name

default_config = json.loads(pathlib.Path('/opt/thala/daemon.default.json').read_text())
assert default_config['deployment'] == 'container'
assert default_config['inherited_env']['PATH'].startswith('/opt/harness/bin:')
assert default_config['inherited_env']['RUSTUP_HOME'] == '/opt/rust/rustup'
assert 'CARGO_HOME' not in default_config['inherited_env']
assert 'THALA_CONFIG' not in os.environ
assert default_config['toolchain_executables']['node'] == '/opt/node/bin/node'
assert shutil.which('codex') == '/opt/harness/bin/codex'
status = subprocess.run(
    ['/opt/thala/bin/thala', 'status'],
    text=True,
    capture_output=True,
    check=False,
    env={'PATH': os.environ['PATH'], 'THALA_CONFIG': '/opt/thala/daemon.default.json'},
)
assert status.returncode == 4 and status.stderr.strip() == '資料庫操作失敗', (
    status.returncode, status.stdout, status.stderr
)

versions = json.loads(pathlib.Path('/opt/thala/harness-versions.json').read_text())
for name in ('codex', 'claude', 'agy', 'pi'):
    wrapper = pathlib.Path('/opt/harness/bin') / name
    assert wrapper.is_file() and not wrapper.is_symlink(), f'{name} wrapper is not a physical file'
    assert versions.get(name), f'missing recorded {name} version'
    reported = subprocess.check_output(['/opt/harness/bin/' + name, '--version'], text=True)
    assert versions[name] == reported.strip(), (name, versions[name], reported)

# F-IMG8 image-account half: every configured UID has a private same-numbered
# primary group and no supplementary groups. Discovery assertions belong to WP4a-2.
values = {}
for line in pathlib.Path('/usr/share/thala/uids.env').read_text().splitlines():
    line = line.strip()
    if not line or line.startswith('#'):
        continue
    key, value = line.split('=', 1)
    values[key] = value
accounts = [
    (int(values['THALA_CORE_UID']), 'thala-core'),
    (int(values['THALA_DISCOVERY_UID']), 'thala-discovery'),
    (int(values['THALA_FORGE_UID']), 'thala-forge'),
    (int(values['THALA_RELEASE_PROBE_UID']), 'thala-release-probe'),
]
for key, prefix in (
    ('THALA_PLANNER_UIDS', 'thala-planner'),
    ('THALA_BUILDER_UIDS', 'thala-builder'),
    ('THALA_REVIEWER_UIDS', 'thala-reviewer'),
    ('THALA_CANDIDATE_TEST_UIDS', 'thala-candidate-test'),
):
    accounts.extend((int(uid), f'{prefix}-{uid}') for uid in values[key].split())
for uid, name in accounts:
    passwd_entry = pwd.getpwuid(uid)
    assert passwd_entry.pw_name == name, (uid, name, passwd_entry.pw_name)
    assert passwd_entry.pw_gid == uid, (uid, passwd_entry)
    assert grp.getgrgid(uid).gr_name == name
    groups = subprocess.check_output(['id', '-G', str(uid)], text=True).split()
    assert groups == [str(uid)], (uid, groups)

def check_job_cannot_write(path, uid):
    child = os.fork()
    if child == 0:
        try:
            os.setgroups([])
            os.setgid(uid)
            os.setuid(uid)
            fd = os.open(path, os.O_WRONLY | os.O_CREAT | os.O_EXCL, 0o600)
        except OSError as error:
            os._exit(0 if error.errno in (errno.EROFS, errno.EACCES) else 1)
        else:
            os.close(fd)
            os.unlink(path)
            os._exit(2)
    _, wait_status = os.waitpid(child, 0)
    assert os.WIFEXITED(wait_status) and os.WEXITSTATUS(wait_status) == 0, (path, wait_status)

candidate_uid = int(values['THALA_CANDIDATE_TEST_UIDS'].split()[0])
check_job_cannot_write('/opt/harness/.wp4a1-job-write-probe', candidate_uid)
check_job_cannot_write('/usr/.wp4a1-job-write-probe', candidate_uid)

assert pathlib.Path('/usr/bin/tini').is_file()
assert pathlib.Path('/bin/kill').exists()
assert pathlib.Path('/opt').stat().st_uid == 0
git_version = subprocess.check_output(['git', '--version'], text=True)
match = re.search(r'git version (\d+)\.(\d+)', git_version)
assert match and tuple(map(int, match.groups())) >= (2, 38), git_version
assert shutil.which('docker') is None, 'docker CLI is present in the runtime image'
for path in ('/var/run/docker.sock', '/run/docker.sock'):
    assert not pathlib.Path(path).exists(), path
for root_path, directories, files in os.walk('/', topdown=True, followlinks=False):
    directories[:] = [name for name in directories if (pathlib.Path(root_path) / name).as_posix() not in ('/proc', '/sys', '/dev')]
    for name in files:
        path = pathlib.Path(root_path) / name
        if path.name.endswith('.sock') and path.is_socket():
            raise AssertionError(f'unexpected Unix socket in image: {path}')

status = pathlib.Path('/proc/self/status').read_text()
cap_eff = next(line.split(':', 1)[1].strip() for line in status.splitlines() if line.startswith('CapEff:'))
assert int(cap_eff, 16) == 0xEB, cap_eff
for directory in (root, pathlib.Path('/opt/harness'), pathlib.Path('/usr')):
    probe = directory / '.wp4a1-readonly-probe'
    try:
        fd = os.open(probe, os.O_WRONLY | os.O_CREAT | os.O_EXCL, 0o600)
    except OSError as error:
        assert error.errno in (errno.EROFS, errno.EACCES), (directory, error)
    else:
        os.close(fd)
        os.unlink(probe)
        raise AssertionError(f'{directory} is writable')

print(f'F-IMG3/5, F-IMG8 account/config half, wrapper/build-info image checks: PASS ({expected_flavor})')
PY
}

check_image "$release_image" ci-release
check_image "$test_image" ci-test

wait_for_log_count() {
  local container="$1" marker="$2" wanted="$3" attempt count
  for attempt in $(seq 1 80); do
    count="$(docker logs "$container" 2>&1 | grep -F -c "$marker" || true)"
    if (( count >= wanted )); then
      return 0
    fi
    sleep 0.1
  done
  docker logs "$container" >&2 || true
  echo "timed out waiting for $wanted '$marker' log lines from $container" >&2
  return 1
}

check_thala_init_harness_and_signals() {
  local image="$1" flavor="$2" empty_config="$fixture_tmp/empty-config-$flavor"
  local daemon_script="$fixture_tmp/fake-daemon-$flavor" name instance_before instance_after logs
  name="thala-wp4a1-init-${flavor}-$$"
  mkdir -p "$empty_config"
  cat > "$daemon_script" <<'SH'
#!/bin/sh
set -eu
[ "${THALA_CONFIG-}" = /opt/thala/daemon.default.json ] || exit 41
[ -n "${THALA_RUNTIME_INSTANCE_ID-}" ] || exit 42
trap 'echo WP4A1_DAEMON_TERM; exit 0' TERM
for variable in THALA_CODEX_VERSION THALA_CLAUDE_VERSION THALA_AGY_VERSION RUSTUP_HOME CARGO_HOME; do
  if printenv "$variable" >/dev/null 2>&1; then exit 43; fi
done
version="$(/opt/harness/bin/codex --version)"
[ "$version" = 'codex-cli 0.162.1' ] || exit 44
printf 'WP4A1_INIT_WRAPPER_OK %s %s\n' "$THALA_RUNTIME_INSTANCE_ID" "$version"
/bin/sleep 60 &
printf 'WP4A1_ORPHAN_PID=%s\n' "$!"
while /bin/sleep 0.1; do :; done
SH
  chmod 0555 "$daemon_script"
  docker run -d --name "$name" --read-only --security-opt=no-new-privileges \
    --cap-drop=ALL --cap-add=DAC_OVERRIDE --cap-add=SETUID --cap-add=SETGID \
    --cap-add=CHOWN --cap-add=FOWNER --cap-add=KILL \
    --tmpfs /run/thala:rw,nosuid,nodev,mode=0755 \
    --mount "type=bind,src=$daemon_script,dst=/opt/thala/bin/thala-daemon,readonly" \
    --mount "type=bind,src=$empty_config,dst=/etc/thala,readonly" \
    "$image" >/dev/null
  active_init_container="$name"
  wait_for_log_count "$name" WP4A1_INIT_WRAPPER_OK 1
  read -r init_pid daemon_pid daemon_ppid init_ppid tini_comm <<<"$(docker exec "$name" python3 - <<'PY'
import pathlib

processes = [entry for entry in pathlib.Path('/proc').iterdir() if entry.name.isdigit()]
init_pid = daemon_pid = daemon_ppid = init_ppid = None
for entry in processes:
    try:
        comm = (entry / 'comm').read_text().strip()
        status = (entry / 'status').read_text()
        ppid = next(int(line.split()[1]) for line in status.splitlines() if line.startswith('PPid:'))
        command = (entry / 'cmdline').read_bytes().replace(b'\0', b' ').decode(errors='replace')
    except (OSError, StopIteration):
        continue
    if comm == 'thala-init':
        init_pid, init_ppid = int(entry.name), ppid
    if comm not in ('tini', 'thala-init') and '/opt/thala/bin/thala-daemon' in command:
        daemon_pid, daemon_ppid = int(entry.name), ppid
print(init_pid, daemon_pid, daemon_ppid, init_ppid, pathlib.Path('/proc/1/comm').read_text().strip())
PY
  )"
  [[ "$init_pid" != 1 && "$daemon_pid" != 1 && "$daemon_ppid" == "$init_pid" && "$tini_comm" == tini ]] || {
    echo "$flavor daemon is not the direct child of thala-init under tini: init=$init_pid daemon=$daemon_pid ppid=$daemon_ppid init_ppid=$init_ppid pid1=$tini_comm" >&2
    return 1
  }
  [[ "$init_ppid" == 1 ]] || { echo "$flavor thala-init is not directly under tini: $init_ppid" >&2; return 1; }
  orphan_pid="$(docker logs "$name" 2>&1 | sed -n 's/^WP4A1_ORPHAN_PID=//p' | head -n1)"
  [[ "$orphan_pid" =~ ^[0-9]+$ ]] || { echo "$flavor fake daemon did not report its orphan PID" >&2; return 1; }
  docker exec "$name" /bin/kill -9 "$daemon_pid"
  wait_for_log_count "$name" WP4A1_INIT_WRAPPER_OK 2
  for _ in $(seq 1 50); do
    orphan_ppid="$(docker exec "$name" python3 -c "import pathlib; print(next(int(line.split()[1]) for line in pathlib.Path('/proc/$orphan_pid/status').read_text().splitlines() if line.startswith('PPid:')))" 2>/dev/null || true)"
    [[ "$orphan_ppid" == 1 ]] && break
    sleep 0.1
  done
  [[ "$orphan_ppid" == 1 ]] || {
    echo "$flavor orphan was not adopted by PID 1 (expected tini, observed PPID $orphan_ppid)" >&2
    return 1
  }
  echo "F-INIT4/5 process topology half passed with fake daemon: $flavor (real daemon acceptance waits for WP4a-2)"
  instance_before="$(docker exec "$name" cat /run/thala/instance-id)"
  [[ -n "$instance_before" ]] || { echo "$flavor init did not write instance-id" >&2; return 1; }

  # HUP asks init to stop and restart its child; the first later TERM still follows
  # the graceful stop path. Docker stop then verifies TERM forwarding from init.
  docker kill --signal HUP "$name" >/dev/null
  wait_for_log_count "$name" WP4A1_INIT_WRAPPER_OK 3
  docker kill --signal HUP "$name" >/dev/null
  wait_for_log_count "$name" WP4A1_INIT_WRAPPER_OK 4
  instance_after="$(docker exec "$name" cat /run/thala/instance-id)"
  [[ "$instance_after" == "$instance_before" ]] || {
    echo "$flavor runtime instance id changed across SIGHUP reload" >&2
    return 1
  }
  docker restart --time 5 "$name" >/dev/null
  wait_for_log_count "$name" WP4A1_INIT_WRAPPER_OK 5
  instance_after_restart="$(docker exec "$name" cat /run/thala/instance-id)"
  [[ "$instance_after_restart" != "$instance_before" ]] || {
    echo "$flavor runtime instance id did not change across container restart" >&2
    return 1
  }
  echo "F-C8B2 init instance half: unchanged across daemon restarts, changed across container restart ($flavor)"
  docker stop --time 5 "$name" >/dev/null
  logs="$(docker logs "$name" 2>&1)"
  [[ "$(grep -F -c WP4A1_DAEMON_TERM <<<"$logs" || true)" -ge 4 ]] || {
    echo "$flavor init did not forward stop signals through the daemon lifecycle: $logs" >&2
    return 1
  }
  docker rm "$name" >/dev/null
  active_init_container=""
}

check_thala_init_harness_and_signals "$release_image" ci-release
check_thala_init_harness_and_signals "$test_image" ci-test
echo 'F-INIT2 lifecycle half, env_clear wrapper, empty-config fallback, and signals: PASS (ci-release, ci-test)'

expect_preflight_refusal() {
  local expected="$1" rootfs_mode="$2" runtime_id_mode="$3"
  shift 3
  local read_only_args=(--read-only) runtime_args=(--env THALA_RUNTIME_INSTANCE_ID=ci-preflight)
  local output
  [[ "$rootfs_mode" == writable ]] && read_only_args=()
  [[ "$runtime_id_mode" == missing ]] && runtime_args=()
  if output="$(docker run --rm "${read_only_args[@]}" \
      --security-opt=no-new-privileges --cap-drop=ALL \
      --cap-add=DAC_OVERRIDE --cap-add=SETUID --cap-add=SETGID \
      --cap-add=CHOWN --cap-add=FOWNER --cap-add=KILL "$@" \
      --env THALA_CONFIG=/opt/thala/daemon.default.json "${runtime_args[@]}" \
      --entrypoint /opt/thala/bin/thala-daemon "$release_image" 2>&1)"; then
    echo "daemon preflight unexpectedly accepted case: $expected" >&2
    return 1
  fi
  [[ "$output" == *"$expected"* ]] || {
    echo "daemon preflight refused for the wrong reason; expected '$expected': $output" >&2
    return 1
  }
  echo "daemon preflight rejection: $expected"
}

# F-IMG1 is exercised through the daemon's actual preflight implementation,
# including CapEff and rootfs checks; Python only performs static image checks.
expect_preflight_refusal 'CapEff must equal the six required capabilities' readonly present --cap-add=SYS_ADMIN
expect_preflight_refusal 'container root filesystem is writable' writable present
expect_preflight_refusal 'THALA_RUNTIME_INSTANCE_ID was not injected by thala-init' readonly missing

listener_script="$fixture_tmp/docker-api-listener.py"
cat > "$listener_script" <<'PY'
import socket

server = socket.socket()
server.setsockopt(socket.SOL_SOCKET, socket.SO_REUSEADDR, 1)
server.bind(('0.0.0.0', 2375))
server.listen()
while True:
    client, _ = server.accept()
    client.close()
PY
python3 -u "$listener_script" >"$fixture_tmp/docker-api-listener.log" 2>&1 &
listener_pid=$!
for _ in $(seq 1 50); do
  if python3 -c 'import socket; s=socket.create_connection(("127.0.0.1", 2375), timeout=0.2); s.close()' >/dev/null 2>&1; then
    break
  fi
  sleep 0.1
done
if ! kill -0 "$listener_pid" 2>/dev/null; then
  cat "$fixture_tmp/docker-api-listener.log" >&2
  echo 'could not start the temporary host TCP 2375 listener for F-IMG1' >&2
  exit 1
fi
expect_preflight_refusal 'Docker API is reachable from this container' readonly present \
  --add-host host.docker.internal:host-gateway
kill "$listener_pid"
wait "$listener_pid" >/dev/null 2>&1 || true
listener_pid=""
echo 'F-IMG1 daemon preflight capability/rootfs/instance/API negative cases: PASS (ci-release)'

# F-ISO7: run cargo as a lease UID with the generated inherited environment,
# env_clear semantics, and a private writable CARGO_HOME.
docker run --rm -i --read-only --user=24100:24100 \
  --tmpfs /tmp/wp4a1-job:rw,nosuid,nodev,mode=0700,uid=24100,gid=24100 \
  --entrypoint python3 "$release_image" - <<'PY'
import json
import pathlib
import subprocess

config = json.loads(pathlib.Path('/opt/thala/daemon.default.json').read_text())
environment = dict(config['inherited_env'])
environment.update({
    'HOME': '/tmp/wp4a1-job/home',
    'CARGO_HOME': '/tmp/wp4a1-job/cargo',
})
pathlib.Path(environment['HOME']).mkdir()
pathlib.Path(environment['CARGO_HOME']).mkdir()
completed = subprocess.run(
    ['/opt/rust/cargo/bin/cargo', '--version'],
    env=environment,
    text=True,
    capture_output=True,
    check=False,
)
assert completed.returncode == 0, (completed.returncode, completed.stdout, completed.stderr)
assert completed.stdout.startswith('cargo '), completed.stdout
print(completed.stdout.strip())
PY

# F-CRED5: a credential file owned by any image UID must block startup.
if credential_probe="$(docker run --rm --read-only \
  --tmpfs /run/thala-cred-src:rw,nosuid,nodev,mode=0755 \
  --cap-drop=ALL --cap-add=DAC_OVERRIDE --cap-add=SETUID --cap-add=SETGID \
  --cap-add=CHOWN --cap-add=FOWNER --cap-add=KILL \
  --env THALA_RUNTIME_INSTANCE_ID=ci-preflight \
  --env THALA_CONFIG=/opt/thala/daemon.default.json \
  --entrypoint /bin/sh "$release_image" -ec \
  'printf x > /run/thala-cred-src/collision; chown 23003:23003 /run/thala-cred-src/collision; exec /opt/thala/bin/thala-daemon' 2>&1)"; then
  echo 'F-CRED5 expected startup refusal for an image-owned credential file' >&2
  exit 1
fi
[[ "$credential_probe" == *'credential source file owner UID 23003'* ]] || {
  echo "F-CRED5 failed for an unexpected reason: $credential_probe" >&2
  exit 1
}
echo 'F-ISO7 lease-UID Rustup environment and F-CRED5 credential-owner checks: PASS (ci-release)'

echo 'F-IMG9 installer adapter assertion: deferred until thala-installer is delivered (WP12).'
echo 'F-INIT1 supervisor restart-limit fixture runs in cargo test (starts=10, restarts=9 per §5.8).'
echo 'WP4a-2 deferrals (§13.4): F-INIT2 setsid-job container assertion, full F-INIT4/5 daemon cases, F-C8B2/B3 daemon cases, and F-IMG8 discovery.'
echo 'F-INIT3 real-daemon/job preservation and F-C8C3/C8C5 root/proc fixtures remain for orchestrator/CI acceptance after their daemon prerequisites.'
echo 'WP4b deferral: F-INIT6 thala health acceptance.'
echo 'WP8 deferral (§13.4): F-IMG10 launch/gate assertions; M3 container reruns follow §12.4 after their integration prerequisites land.'
echo 'Orchestrator/CI root acceptance still required for F-C8C3 and F-C8C5; Codex sandbox cannot run those fixtures.'
