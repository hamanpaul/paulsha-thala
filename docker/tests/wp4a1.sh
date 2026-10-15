#!/usr/bin/env bash
set -euo pipefail

if (($# != 2)); then
  echo "usage: docker/tests/wp4a1.sh CI_RELEASE_IMAGE CI_TEST_IMAGE" >&2
  exit 2
fi
release_image="$1"
test_image="$2"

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
  printf 'WP4a-1 image: id=%s flavor=%s\n' "$image_id" "$flavor"
  if [[ -n "${GITHUB_STEP_SUMMARY:-}" ]]; then
    printf -- '- `%s`: `%s` (`%s`)\n' "$flavor" "$image_id" "$image" >> "$GITHUB_STEP_SUMMARY"
  fi
done

check_image() {
  local image="$1" expected_flavor="$2" cap_args=()
  cap_args=(--cap-drop=ALL --cap-add=DAC_OVERRIDE --cap-add=SETUID --cap-add=SETGID --cap-add=CHOWN --cap-add=FOWNER --cap-add=KILL)
  docker run --rm -i --read-only --security-opt=no-new-privileges \
    "${cap_args[@]}" --entrypoint python3 "$image" - "$expected_flavor" <<'PY'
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
root = pathlib.Path('/opt/thala')
expected_binary_flavor = 'release' if expected_flavor == 'ci-release' else 'test_support'
for name in ('thala-daemon', 'thala-core', 'thala'):
    binary = root / 'bin' / name
    assert binary.is_file() and os.access(binary, os.X_OK), f'missing {binary}'
    info = json.loads(subprocess.check_output([str(binary), '--build-info'], text=True))
    assert info['build_flavor'] == expected_binary_flavor, (name, info)
    assert info['source_tree'] not in ('', 'unknown'), (name, info)
    raw = binary.read_bytes()
    marker = b'THALA_TEST_SUPPORT_BUILD'
    assert (marker in raw) == (expected_flavor == 'ci-test'), name

default_config = json.loads(pathlib.Path('/opt/thala/daemon.default.json').read_text())
assert default_config['deployment'] == 'container'
assert default_config['inherited_env']['PATH'].startswith('/opt/harness/bin:')
assert default_config['toolchain_executables']['node'] == '/opt/node/bin/node'
assert shutil.which('codex') == '/opt/harness/bin/codex'
status = subprocess.run(['/opt/thala/bin/thala', 'status'], text=True, capture_output=True, check=False)
assert status.returncode == 4 and status.stderr.strip() == '資料庫操作失敗', (
    status.returncode, status.stdout, status.stderr
)

versions = json.loads(pathlib.Path('/opt/thala/harness-versions.json').read_text())
for name in ('codex', 'claude', 'agy', 'pi'):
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

# F-IMG1: try only documented Docker API endpoints on the default gateway and
# host.docker.internal; this check intentionally does not scan arbitrary ports.
targets = set()
route = pathlib.Path('/proc/net/route').read_text().splitlines()[1:]
for line in route:
    fields = line.split()
    if len(fields) >= 4 and fields[1] == '00000000' and int(fields[3], 16) & 1:
        gateway = bytes.fromhex(fields[2])
        targets.add(socket.inet_ntoa(gateway[::-1]))
try:
    targets.update(item[4][0] for item in socket.getaddrinfo('host.docker.internal', None, type=socket.SOCK_STREAM))
except socket.gaierror:
    pass
for host in targets:
    for port in (2375, 2376):
        sock = socket.socket()
        sock.settimeout(1)
        try:
            sock.connect((host, port))
        except OSError:
            pass
        else:
            raise AssertionError(f'Docker API reachable at {host}:{port}')
        finally:
            sock.close()

print(f'F-IMG1/3/5, F-IMG8 account/config half, F-IMG9 binary partial: PASS ({expected_flavor})')
PY
}

check_image "$release_image" ci-release
check_image "$test_image" ci-test

# F-ISO7: a lease UID can execute the shared toolchain without changing HOME.
toolchain_version="$(docker run --rm --read-only --user=24100:24100 \
  --env HOME=/nonexistent --entrypoint /opt/rust/cargo/bin/cargo \
  "$release_image" --version)"
[[ "$toolchain_version" == cargo\ * ]] || {
  echo "builder UID could not execute the image toolchain: $toolchain_version" >&2
  exit 1
}

# F-CRED5: a credential file owned by any image UID must block startup.
if credential_probe="$(docker run --rm --read-only \
  --tmpfs /run/thala-cred-src:rw,nosuid,nodev,mode=0755 \
  --cap-drop=ALL --cap-add=DAC_OVERRIDE --cap-add=SETUID --cap-add=SETGID \
  --cap-add=CHOWN --cap-add=FOWNER --cap-add=KILL \
  --env THALA_RUNTIME_INSTANCE_ID=ci-preflight \
  --entrypoint /bin/sh "$release_image" -ec \
  'printf x > /run/thala-cred-src/collision; chown 23003:23003 /run/thala-cred-src/collision; exec /opt/thala/bin/thala-daemon' 2>&1)"; then
  echo 'F-CRED5 expected startup refusal for an image-owned credential file' >&2
  exit 1
fi
[[ "$credential_probe" == *'credential source file owner UID 23003'* ]] || {
  echo "F-CRED5 failed for an unexpected reason: $credential_probe" >&2
  exit 1
}
echo 'F-ISO7 toolchain UID and F-CRED5 credential-owner checks: PASS (ci-release)'

echo 'F-IMG9 installer adapter assertion: deferred until thala-installer is delivered (WP12).'
echo 'WP4a-2 deferrals (§13.4): F-INIT2 container case, F-INIT4/5, F-C8B2/B3, and F-IMG8 discovery.'
echo 'WP8 deferral (§13.4): F-IMG10 launch/gate assertions; M3 container reruns follow §12.4 after their integration prerequisites land.'
echo 'Orchestrator/CI root acceptance still required for F-C8C3 and F-C8C5; Codex sandbox cannot run those fixtures.'
