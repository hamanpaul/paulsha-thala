#!/usr/bin/env python3
"""F-GHR1 container acceptance (requires rootful Docker; operator/CI runs it).

Usage: python3 docker/tests/m5_github.py CI_RELEASE_IMAGE [--self-test-mutation]
Host pins the ci-release image and syncs a temporary sentinel with --harness forge
(the existing command name, despite §11.1 saying github). Inside prepares only
temporary inputs; the shipped init/daemon/Core startup chain remains in use.
No real credentials, host HOME, GitHub responses or paid API calls are needed.
WP17 must add this entry point to docker/tests/m5.sh; WP18 runs acceptance.
"""

import argparse
import json
import os
from pathlib import Path
import re
import shutil
import signal
import sqlite3
import stat
import subprocess
import sys
import tempfile
import time
import uuid


FIXTURE = 's8_forge_token_readonly_delivered_to_forge_uid_only'
CONFIG = '/etc/thala/daemon.json'
PROBE = '/m5-github/m5_github.py'
TOKEN = '/run/thala-cred-src/forge/token'
JOB_HOME = '/claim/job-homes/f-ghr1@1'
POOLS = ('THALA_PLANNER_UIDS', 'THALA_BUILDER_UIDS', 'THALA_REVIEWER_UIDS',
         'THALA_CANDIDATE_TEST_UIDS')
READ_PROBE = '''
import errno, sys
try:
    with open(sys.argv[1], 'rb') as token:
        token.read()
except PermissionError as error:
    if error.errno != errno.EACCES:
        raise SystemExit(2)
    print('EACCES')
except OSError:
    raise SystemExit(2)
else:
    raise SystemExit(3)
'''


def require(condition, reason):
    if not condition:
        raise AssertionError(reason)


def read_uids(path):
    values = {}
    for raw in path.read_text().splitlines():
        line = raw.strip()
        if not line or line.startswith('#'):
            continue
        key, separator, value = line.partition('=')
        require(separator and key not in values, 'invalid or duplicate UID assignment')
        parts = value.split()
        require(parts and all(re.fullmatch(r'[0-9]+', item) for item in parts),
                'UID assignment is empty or nonnumeric')
        values[key] = [int(item) for item in parts]
        require(all(0 < uid < 2**31 for uid in values[key]), 'UID outside supported range')
    for key in ('THALA_CORE_UID', 'THALA_FORGE_UID', *POOLS):
        require(key in values, 'uids.env missing required key: ' + key)
        if key not in POOLS:
            require(len(values[key]) == 1, 'service UID must be a singleton: ' + key)
    flattened = [uid for group in values.values() for uid in group]
    require(len(set(flattened)) == len(flattened), 'uids.env contains duplicate UIDs')
    return values


def image_id(records):
    require(isinstance(records, list) and len(records) == 1, 'image inspect is incomplete')
    record = records[0]
    require(isinstance(record, dict), 'image inspect is incomplete')
    config = record.get('Config')
    require(isinstance(config, dict), 'image configuration is missing')
    labels = config.get('Labels') or {}
    require(isinstance(labels, dict), 'image labels are missing')
    require(labels.get('thala.flavor') == 'ci-release', 'F-GHR1 requires a ci-release image')
    digest = record.get('Id', '')
    require(isinstance(digest, str) and re.fullmatch(r'sha256:[0-9a-f]{64}', digest),
            'image inspect lacks a content ID')
    return digest


def scan_output(secret, *outputs):
    require(secret and all(secret not in output for output in outputs),
            'output_scan found sentinel disclosure (content suppressed)')


def check_denied(result):
    require(result.returncode == 0 and result.stdout == b'EACCES\n' and not result.stderr,
            'token open must fail with PermissionError/EACCES')


def scan_home(home, secret):
    require(home.is_dir(), 'job HOME is missing or inaccessible')
    # Pattern goes over stdin, never argv. -l avoids emitting matching contents.
    result = subprocess.run(['grep', '-r', '-l', '-F', '-f', '-', str(home)],
                            input=secret + b'\n', capture_output=True, timeout=30)
    require(result.returncode == 1 and not result.stdout and not result.stderr,
            'job HOME contains sentinel or grep scan is incomplete')


def scan_environment(secret):
    require('GH_TOKEN' not in os.environ, 'job environment contains GH_TOKEN')
    scan_output(secret, os.fsencode(str(dict(os.environ))))


def inside(action):
    if action == 'home':
        scan_home(Path(os.environ['HOME']), sys.stdin.buffer.read())
        print('HOME_CLEAN')
        return
    if action == 'environment':
        scan_environment(sys.stdin.buffer.read())
        print('ENV_CLEAN')
        return
    require(os.geteuid() == 0, 'inside setup requires container root')
    uids = read_uids(Path('/usr/share/thala/uids.env'))
    core = uids['THALA_CORE_UID'][0]
    job = uids['THALA_BUILDER_UIDS'][0]
    if action == 'prepare':
        for binary in ('thala-init', 'thala-daemon', 'thala-core', 'thala'):
            result = subprocess.run(['/opt/thala/bin/' + binary, '--build-info'],
                                    capture_output=True, check=True, timeout=30)
            require(json.loads(result.stdout).get('build_flavor') == 'release',
                    'fixture requires shipped release binaries')
        token = Path(TOKEN)
        require(token.is_file() and not token.is_symlink(), 'synced token is not a regular file')
        require(stat.S_IMODE(token.stat().st_mode) == 0o600, 'synced token must have mode 0600')
        require(token.read_bytes() == sys.stdin.buffer.read(), 'sync-creds token mismatch')
        # As in WP14, credential source files must have an owner absent from
        # image accounts. A root host runner otherwise supplies UID 0, which
        # container preflight correctly rejects. Keep the synced bytes/mode.
        accounts = {int(line.split(':')[2]) for line in Path('/etc/passwd').read_text().splitlines()}
        if token.stat().st_uid in accounts:
            available = [uid for uid in range(65530, 65500, -1) if uid not in accounts]
            require(available, 'no foreign credential owner UID is available')
            owner = available[0]
            os.chown(token, owner, owner)
        config = json.loads(Path('/opt/thala/daemon.default.json').read_text())
        require(config['deployment'] == 'container' and config['core_uid'] == [core, core],
                'image Core UID or deployment differs from uids.env')
        require(config['forge_uid'] == [uids['THALA_FORGE_UID'][0]] * 2,
                'image forge UID differs from uids.env')
        for name, key in zip(('planner', 'builder', 'reviewer', 'candidate_test'), POOLS):
            require(config['uid_pools'][name] == [[uid, uid] for uid in uids[key]],
                    'image job UID pool differs from uids.env')
        require(config['paths']['job_home_root'] == '/claim/job-homes', 'unexpected job HOME root')
        require(config['paths']['credential_source_dir'] == '/run/thala-cred-src',
                'unexpected credential source root')
        config.update(repo_id='f-ghr1', tick_interval_ms=100)
        # Only this external temporary config enables forge. The CI gh stub is
        # unchanged and network=none prevents any real GitHub access.
        config['forge'] = dict(repo_slug='fixture/repo', token_file='forge/token',
                               hourly_request_limit=20, periodic_secs=3600)
        # This credential fixture writes only tiny temporary volumes. Production
        # disk watermarks would otherwise hold forge on a small CI filesystem.
        config['disk'].update(warn_bytes=10 * 1024**2, critical_bytes=1024**2)
        Path(CONFIG).write_text(json.dumps(config) + '\n')
        Path(CONFIG).chmod(0o644)
        skills = Path('/skills/gen-f-ghr1')
        skills.mkdir()
        (skills / '.complete').touch()
        skills_owner = Path('/skills').stat()
        os.chown(skills, skills_owner.st_uid, skills_owner.st_gid)
        os.chown(skills / '.complete', skills_owner.st_uid, skills_owner.st_gid)
        Path('/skills/current').symlink_to(skills.name)
        print(json.dumps(uids, sort_keys=True))
    elif action == 'ready':
        # A reserved request proves daemon's real forge path read the token;
        # the shipped exit-70 gh stub need not supply a GitHub response.
        with sqlite3.connect('file:/state/state.db?mode=ro', uri=True) as connection:
            count = connection.execute('SELECT COALESCE(SUM(requests), 0) FROM forge_api_windows').fetchone()[0]
        raise SystemExit(0 if count > 0 else 1)
    elif action == 'job-home':
        home = Path(JOB_HOME)
        home.mkdir(mode=0o700, parents=True)
        os.chown(home, job, job)
    elif action == 'mutation-prepare':
        root = Path(tempfile.mkdtemp(prefix='f-ghr1-mutation-', dir='/tmp'))
        root.chmod(0o755)
        shutil.copyfile(TOKEN, root / 'token')
        (root / 'token').chmod(0o600)
        home = root / 'job-home'
        home.mkdir(mode=0o700)
        os.chown(home, job, job)
        print(str(root))
    else:
        raise AssertionError('unknown inside action')


class Driver:
    def __init__(self, root, work, secret):
        self.root, self.work, self.secret = root, work, secret
        self.prefix = 'thala-f-ghr1-' + uuid.uuid4().hex[:12]
        self.containers, self.volumes = [], []
        self.name = self.prefix + '-runtime'
        self.env = {key: value for key, value in os.environ.items() if key in
                    ('PATH', 'DOCKER_HOST', 'DOCKER_CONTEXT', 'XDG_RUNTIME_DIR')}
        self.env.update(HOME=str(work), DOCKER_CONFIG=str(work / 'docker'),
                        LANG='C.UTF-8', PYTHONDONTWRITEBYTECODE='1',
                        THALA_HOST_DISK_PATHS=str(work), THALA_HOST_DISK_CRITICAL_GIB='1',
                        THALA_HOST_DISK_HYSTERESIS_GIB='0')

    def run(self, args, label, *, check=True, **kwargs):
        result = subprocess.run([str(arg) for arg in args], env=self.env,
                                capture_output=True, timeout=60, **kwargs)
        scan_output(self.secret, result.stdout, result.stderr)
        require(not check or result.returncode == 0,
                f'{label} exit code {result.returncode} (output suppressed)')
        return result

    def dock(self, *args, check=True, **kwargs):
        return self.run(['docker', *args], 'docker ' + args[0], check=check, **kwargs)

    def exec(self, uid, *args, home=None, **kwargs):
        environment = ['--env', 'HOME=' + home] if home else []
        return self.dock('exec', '-i', '--user', f'{uid}:{uid}', *environment,
                         self.name, *args, **kwargs)

    def probe_home(self, uid, home):
        result = self.exec(uid, 'python3', PROBE, '--inside', 'home', home=home,
                           input=self.secret)
        require(result.stdout == b'HOME_CLEAN\n' and not result.stderr,
                'job HOME scan did not complete')

    def mutations(self, core, job):
        result = self.exec(0, 'python3', PROBE, '--inside', 'mutation-prepare')
        root = result.stdout.decode().strip()
        require(re.fullmatch(r'/tmp/f-ghr1-mutation-[a-z0-9_]+', root),
                'invalid mutation temporary path')
        # Parents are traversable in this separate copy so chmod 0644 really
        # makes open succeed; source-directory 0700 cannot mask the mutation.
        for uid in (core, job):
            check_denied(self.exec(uid, 'python3', '-c', READ_PROBE, root + '/token'))
        self.probe_home(job, root + '/job-home')
        self.exec(0, 'chmod', '0644', root + '/token')
        for uid in (core, job):
            result = self.exec(uid, 'python3', '-c', READ_PROBE, root + '/token', check=False)
            require(result.returncode == 3, '0644 mutation did not make token readable')
            try:
                check_denied(result)
            except AssertionError:
                continue
            raise AssertionError('0644 mutation escaped the permission assertion')
        self.exec(0, 'python3', '-c',
                  "import pathlib, sys; pathlib.Path(sys.argv[1]).write_bytes(sys.stdin.buffer.read())",
                  root + '/job-home/.copied-token', input=self.secret)
        self.exec(0, 'chown', f'{job}:{job}', root + '/job-home/.copied-token')
        result = self.exec(job, 'python3', PROBE, '--inside', 'home',
                           home=root + '/job-home', input=self.secret, check=False)
        require(result.returncode == 1 and b'job HOME contains sentinel' in result.stderr,
                'job HOME copy mutation escaped the scan assertion')
        self.exec(0, 'rm', '-rf', '--', root)
        print('MUTATION F-GHR1 rejected=0644,job-home-copy', flush=True)

    def close(self):
        errors = []
        for kind, names in (('container', self.containers), ('volume', self.volumes)):
            for name in reversed(names):
                try:
                    args = ('rm', '-f', name) if kind == 'container' else ('volume', 'rm', name)
                    result = self.dock(*args, check=False)
                    absent = b'no such container' if kind == 'container' else b'no such volume'
                    if result.returncode and absent not in result.stderr.lower():
                        errors.append(kind)
                except (AssertionError, OSError, subprocess.SubprocessError):
                    errors.append(kind)
        require(not errors, 'owned Docker resource cleanup failed')


def s8_forge_token_readonly_delivered_to_forge_uid_only(image, self_test_mutation=False):
    root = Path(__file__).resolve().parents[2]
    uids = read_uids(root / 'docker/uids.env')
    require(shutil.which('docker'), 'Docker is required (rootful daemon with UID switching)')
    require(image and not image.startswith('-'), 'CI_RELEASE_IMAGE is required')
    secret = ('f-ghr1-sentinel-' + uuid.uuid4().hex).encode()
    with tempfile.TemporaryDirectory(prefix='thala-f-ghr1-') as folder:
        work = Path(folder)
        driver = Driver(root, work, secret)
        previous = signal.signal(signal.SIGTERM, lambda *_: sys.exit(1))
        try:
            pinned = image_id(json.loads(driver.dock('image', 'inspect', image).stdout))
            print(f'IMAGE F-GHR1 image_id={pinned} flavor=ci-release', flush=True)
            host_root, source = work / 'host', work / 'source'
            for path in (host_root / 'config', host_root / 'skills', source / 'forge'):
                path.mkdir(parents=True)
            (source / 'forge/token').write_bytes(secret)
            (source / 'forge/token').chmod(0o600)
            driver.env.update(THALA_HOST_ROOT=str(host_root), THALA_CREDENTIAL_SOURCE=str(source),
                              THALA_CONTAINER=driver.name)
            driver.run([root / 'scripts/container/thala-ctl', 'sync-creds', '--harness', 'forge'],
                       'sync-creds --harness forge')
            require((host_root / 'creds/forge/token').read_bytes() == secret,
                    'sync-creds did not deliver sentinel')
            mounts = []
            for kind in ('state', 'git', 'claim', 'releases'):
                volume = driver.prefix + '-' + kind
                driver.volumes.append(volume)
                driver.dock('volume', 'create', volume)
                mounts += ['--mount', f'type=volume,src={volume},dst=/{kind}']
            common = ['--network', 'none', '--read-only', '--security-opt=no-new-privileges',
                      '--cap-drop=ALL']
            for capability in ('DAC_OVERRIDE', 'SETUID', 'SETGID', 'CHOWN', 'FOWNER', 'KILL'):
                common += ['--cap-add=' + capability]
            common += ['--tmpfs', '/tmp:rw,nosuid,nodev,mode=1777',
                       '--tmpfs', '/run/thala:rw,nosuid,nodev,mode=0755', *mounts,
                       '--mount', f'type=bind,src={root / "docker/tests"},dst=/m5-github,readonly']
            binds = [('config', '/etc/thala'), ('skills', '/skills'),
                     ('creds', '/run/thala-cred-src')]
            prepare_mounts = [item for name, dest in binds for item in
                              ('--mount', f'type=bind,src={host_root / name},dst={dest}')]
            setup = driver.prefix + '-prepare'
            driver.containers.append(setup)
            result = driver.dock('run', '--rm', '-i', '--name', setup, *common, *prepare_mounts,
                                 '--entrypoint', 'python3', pinned, PROBE, '--inside', 'prepare',
                                 input=secret)
            require(json.loads(result.stdout) == uids, 'host/image uids.env mismatch')
            runtime_mounts = [item for name, dest in binds for item in
                              ('--mount', f'type=bind,src={host_root / name},dst={dest},readonly')]
            driver.containers.append(driver.name)
            driver.dock('run', '-d', '--name', driver.name, *common, *runtime_mounts,
                         '--env', 'THALA_CONFIG=' + CONFIG, pinned)
            core, job = uids['THALA_CORE_UID'][0], uids['THALA_BUILDER_UIDS'][0]
            deadline = time.monotonic() + 60
            while driver.exec(0, 'python3', PROBE, '--inside', 'ready', check=False).returncode:
                require(time.monotonic() < deadline, 'daemon forge path never reserved a request')
                time.sleep(0.2)
            driver.exec(0, 'python3', PROBE, '--inside', 'job-home')
            # Probe one actual pool UID using a private temporary HOME. This is
            # a credential boundary check, not a scheduled claim/job campaign.
            for uid in (core, job):
                check_denied(driver.exec(uid, 'python3', '-c', READ_PROBE, TOKEN))
            driver.probe_home(job, JOB_HOME)
            result = driver.exec(job, 'python3', PROBE, '--inside', 'environment',
                                 home=JOB_HOME, input=secret)
            require(result.stdout == b'ENV_CLEAN\n' and not result.stderr,
                    'job environment scan did not complete')
            if self_test_mutation:
                driver.mutations(core, job)
            # Scan both streams before inspecting status; never print raw
            # diagnostics even on failure (WP14c output_scan/F-SEC1 convention).
            doctor = driver.exec(core, '/opt/thala/bin/thala', '--config', CONFIG,
                                  'doctor', '--json', check=False)
            require(doctor.returncode == 0, 'thala doctor failed; output scan incomplete')
            json.loads(doctor.stdout)
            driver.dock('stop', '-t', '30', driver.name)
            driver.dock('logs', driver.name)
            print('output_scan=PASS sources=container-logs,thala-doctor', flush=True)
        finally:
            try:
                driver.close()
            finally:
                signal.signal(signal.SIGTERM, previous)
    print(f'PASS F-GHR1 {FIXTURE}', flush=True)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('image', nargs='?', metavar='CI_RELEASE_IMAGE')
    parser.add_argument('--self-test-mutation', action='store_true',
                        help='require 0644 and job HOME copy mutations to be rejected in temporary copies')
    parser.add_argument('--inside', choices=('prepare', 'ready', 'job-home', 'home', 'environment',
                                            'mutation-prepare'), help=argparse.SUPPRESS)
    args = parser.parse_args()
    try:
        if args.inside:
            inside(args.inside)
        else:
            require(args.image, 'CI_RELEASE_IMAGE is required')
            s8_forge_token_readonly_delivered_to_forge_uid_only(args.image, args.self_test_mutation)
    except (AssertionError, OSError, ValueError, sqlite3.Error, subprocess.SubprocessError) as error:
        # No captured output, argv, environment or credential values in errors.
        print(f'FAIL F-GHR1 {error}', file=sys.stderr, flush=True)
        return 1
    return 0


if __name__ == '__main__':
    sys.exit(main())
