#!/usr/bin/env python3
"""F-GHR1 container acceptance (requires rootful Docker; operator/CI runs it).

Usage: python3 docker/tests/m5_github.py CI_RELEASE_IMAGE [--self-test-mutation]
Host pins the ci-release image and syncs a temporary sentinel with --harness forge
(the existing command name, despite §11.1 saying github). Inside prepares only
temporary inputs; the shipped init/daemon/Core startup chain remains in use.
The forge UID must read the token directly; then the real Core launches a real
job (WP14 fake-harness inputs, blocked on a release file) and the scan covers
that job's recorded launch env, its actual HOME and /proc/<pid>/environ of every
process of its process group that the job UID can inspect.
No real credentials, host HOME, GitHub responses or paid API calls are needed.
Owner of wiring this entry point into docker/tests/m5.sh: WP17 (this package does
not edit m5.sh). WP18 runs acceptance. Needs rootful Docker; skipped elsewhere.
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
FORBIDDEN_ENV = (b'GH_TOKEN', b'GITHUB_TOKEN', b'GH_ENTERPRISE_TOKEN')
FORGE_CASE = 'F-GHR1'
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
READ_OK_PROBE = '''
import sys
with open(sys.argv[1], 'rb') as token:
    raise SystemExit(0 if token.read() == sys.stdin.buffer.read() else 4)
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


def scan_job_processes(group, secret):
    """Scan /proc/<pid>/environ of every same-UID process in the job's process group."""
    group = os.getpgrp() if group == 'self' else int(group)
    scanned = 0
    for entry in os.listdir('/proc'):
        if not entry.isdigit():
            continue
        try:
            stat_text = Path('/proc', entry, 'stat').read_text()
            # Field 5 (pgrp) follows the parenthesized command name.
            if int(stat_text.rsplit(')', 1)[1].split()[2]) != group:
                continue
            # Other-UID processes (the Core-side wrapper) are not the job's own
            # environment and cannot be read without CAP_SYS_PTRACE.
            if Path('/proc', entry).stat().st_uid != os.geteuid():
                continue
            environ = Path('/proc', entry, 'environ').read_bytes()
        except (FileNotFoundError, ProcessLookupError):
            continue
        names = {item.split(b'=', 1)[0] for item in environ.split(b'\0') if item}
        require(not names.intersection(FORBIDDEN_ENV), 'job process environment contains a token variable')
        scan_output(secret, environ)
        scanned += 1
    require(scanned > 0, 'no inspectable job process found; environment scan incomplete')


def locate_job(secret):
    """Root-side: find the launched job and scan the LaunchRecord env Core wrote."""
    with sqlite3.connect('file:/state/state.db?mode=ro', uri=True, timeout=5) as connection:
        rows = connection.execute("SELECT job_id, attempt FROM jobs WHERE stage_id = 'build' "
                                  "AND state = 'launched' ORDER BY rowid DESC").fetchall()
    require(rows, 'no launched build job yet')
    directory = Path('/claim/runtime') / f'job-{rows[0][0]}@{rows[0][1]}'
    launch = json.loads((directory / 'launch.json').read_text())
    runtime = json.loads((directory / 'runtime.json').read_text())
    env = launch['env']
    require(not {name.encode() for name in env}.intersection(FORBIDDEN_ENV),
            'LaunchRecord.env contains a token variable')
    scan_output(secret, json.dumps(env).encode())
    uid, gid = launch['uid_gid']
    require(uid and Path(launch['job_home']).is_dir(), 'job HOME or job UID missing from launch record')
    print(json.dumps(dict(uid=uid, gid=gid, home=launch['job_home'],
                          group=runtime['envelope']['process_group_id'])))


def seed():
    """After the first real boot: git repo, WP14 fake-only plan/gate/submit inputs."""
    import wp14
    for name in ('state', 'git', 'claim', 'releases'):
        marker = json.loads((Path('/') / name / 'volume-set.json').read_text())
        require(marker['state'] == 'complete', 'volume set is not initialized')
    wp14.FIXTURE.mkdir(mode=0o755)
    os.chown(wp14.FIXTURE, wp14.CORE, wp14.CORE)
    home = wp14.FIXTURE / 'home'
    home.mkdir(mode=0o700)
    os.chown(home, wp14.CORE, wp14.CORE)
    control = wp14.FIXTURE / 'control'
    control.mkdir(mode=0o1777)
    control.chmod(0o1777)
    for name in ('paid', 'exec'):
        (control / name).write_text('0')
        (control / name).chmod(0o666)
    repo = Path('/git/repo')
    repo.mkdir(mode=0o755)
    os.chown(repo, wp14.CORE, wp14.CORE)
    wp14.core('/usr/bin/git', '-C', repo, 'init', '-q', '-b', 'main')
    wp14.core('/usr/bin/git', '-C', repo, 'config', 'user.name', 'Thala fixture')
    wp14.core('/usr/bin/git', '-C', repo, 'config', 'user.email', 'fixture@example.invalid')
    (repo / 'input.txt').write_text('F-GHR1 temporary fixture\n')
    os.chown(repo / 'input.txt', wp14.CORE, wp14.CORE)
    wp14.inside_repo_inputs(repo, FORGE_CASE)
    wp14.core('/usr/bin/git', '-C', repo, 'add', '.')
    wp14.core('/usr/bin/git', '-C', repo, 'commit', '-q', '-m', 'F-GHR1 fixture input')
    for name in ('worktrees', 'logs'):
        path = repo / '.git' / name
        path.mkdir(exist_ok=True)
        os.chown(path, wp14.CORE, wp14.CORE)
    shutil.copy2(wp14.FIXTURE / 'main-submit.json', wp14.FIXTURE / 'submit.json')


def inside(action, group=None):
    if action == 'home':
        scan_home(Path(os.environ['HOME']), sys.stdin.buffer.read())
        print('HOME_CLEAN')
        return
    if action == 'job-scan':
        secret = sys.stdin.buffer.read()
        scan_home(Path(os.environ['HOME']), secret)
        scan_job_processes(group, secret)
        print('JOB_CLEAN')
        return
    if action == 'locate':
        locate_job(sys.stdin.buffer.read())
        return
    if action == 'seed':
        seed()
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
        import wp14
        # Same fake shims and fake codex/claude credentials as WP14, so Core can
        # launch a real (fake-harness) job; forge settings are layered on below.
        wp14.inside_configure(FORGE_CASE)
        config = json.loads(Path(CONFIG).read_text())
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
        config.update(repo_id='repo', tick_interval_ms=100)
        # Only this external temporary config enables forge. The CI gh stub is
        # unchanged and network=none prevents any real GitHub access.
        config['forge'] = dict(repo_slug='fixture/repo', token_file='forge/token',
                               hourly_request_limit=20, periodic_secs=3600)
        # This credential fixture writes only tiny temporary volumes. Production
        # disk watermarks would otherwise hold forge on a small CI filesystem.
        config['disk'].update(warn_bytes=10 * 1024**2, critical_bytes=1024**2)
        Path(CONFIG).write_text(json.dumps(config) + '\n')
        Path(CONFIG).chmod(0o644)
        print(json.dumps(uids, sort_keys=True))
    elif action == 'ready':
        # A reserved request proves daemon's real forge path read the token;
        # the shipped exit-70 gh stub need not supply a GitHub response.
        with sqlite3.connect('file:/state/state.db?mode=ro', uri=True) as connection:
            count = connection.execute('SELECT COALESCE(SUM(requests), 0) FROM forge_api_windows').fetchone()[0]
        raise SystemExit(0 if count > 0 else 1)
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

    def job_scan(self, uid, home, group, **kwargs):
        return self.exec(uid, 'python3', PROBE, '--inside', 'job-scan', '--group', str(group),
                         home=home, input=self.secret, **kwargs)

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
        # Process-environment mutation: a job-UID process whose own environment
        # carries GH_TOKEN must fail the same scan used on the real job.
        result = self.dock('exec', '-i', '--user', f'{job}:{job}', '--env', 'HOME=' + root + '/job-home',
                           '--env', 'GH_TOKEN=mutation', self.name, 'python3', PROBE, '--inside',
                           'job-scan', '--group', 'self', input=self.secret, check=False)
        require(result.returncode == 1 and b'token variable' in result.stderr,
                'job environment GH_TOKEN mutation escaped the scan assertion')
        self.exec(0, 'rm', '-rf', '--', root)
        print('MUTATION F-GHR1 rejected=0644,job-home-copy,job-env-token', flush=True)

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
            # The wp14 fake-harness shims call this helper from /etc/thala.
            shutil.copy2(root / 'docker/tests/wp14_harness.py', host_root / 'config/wp14-harness.py')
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
                       '--mount', f'type=bind,src={root / "docker/tests"},dst=/m5-github,readonly',
                       '--mount', f'type=bind,src={root / "docker"},dst=/wp14/source/docker,readonly']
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

            def start():
                driver.dock('run', '-d', '--name', driver.name, *common, *runtime_mounts,
                            '--env', 'THALA_CONFIG=' + CONFIG,
                            '--env', 'THALA_CODEX_BIN=/etc/thala/wp14-codex',
                            '--env', 'THALA_CLAUDE_BIN=/etc/thala/wp14-claude', pinned)

            core, job = uids['THALA_CORE_UID'][0], uids['THALA_BUILDER_UIDS'][0]
            forge = uids['THALA_FORGE_UID'][0]

            def wait_for(description, probe, seconds=120):
                deadline = time.monotonic() + seconds
                while True:
                    value = probe()
                    if value:
                        return value
                    require(time.monotonic() < deadline, 'timed out: ' + description)
                    time.sleep(0.2)

            # First boot on empty volumes (init chain), then seed the repo/inputs
            # as WP14 does and boot again so Core can launch a real job.
            start()
            wait_for('daemon forge path reserved a request', lambda: not driver.exec(
                0, 'python3', PROBE, '--inside', 'ready', check=False).returncode, 60)
            driver.dock('stop', '-t', '55', driver.name)
            driver.dock('rm', driver.name)
            driver.dock('run', '--rm', '--name', setup, *common, *runtime_mounts,
                        '--entrypoint', 'python3', pinned, PROBE, '--inside', 'seed')
            start()
            # The forge UID must read the token directly (not only inferred from
            # the daemon's reserved request); Core and job UIDs must be denied.
            result = driver.exec(forge, 'python3', '-c', READ_OK_PROBE, TOKEN, input=secret)
            require(not result.stdout and not result.stderr, 'forge token read printed output')
            for uid in (core, job):
                check_denied(driver.exec(uid, 'python3', '-c', READ_PROBE, TOKEN))

            def quota_ready():
                data = json.loads(driver.exec(0, 'python3', '/m5-github/wp14.py', 'observe').stdout)
                return data['credential_cache_ready'] and all(
                    data['quota'].get(name, {}).get('credential_ok')
                    and data['quota'][name]['cli_present'] for name in ('codex', 'claude'))
            wait_for('fake credentials cached and harnesses discovered', quota_ready, 60)
            cli = ('/opt/thala/bin/thala', '--config', CONFIG)
            driver.exec(core, *cli, 'intake', 'open')
            driver.exec(core, *cli, 'submit', '--file', '/claim/wp14/submit.json')

            def located():
                result = driver.exec(0, 'python3', PROBE, '--inside', 'locate', input=secret,
                                     check=False)
                return json.loads(result.stdout) if result.returncode == 0 else None
            launched = wait_for('Core launched a real build job', located, 120)
            # Scan the real job: its actual HOME and every inspectable process in
            # its process group, as the job UID. The job is held by the fake
            # harness release file, so these processes are alive here.
            result = driver.job_scan(launched['uid'], launched['home'], launched['group'])
            require(result.stdout == b'JOB_CLEAN\n' and not result.stderr,
                    'real job HOME/process environment scan did not complete')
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
    parser.add_argument('--inside', choices=('prepare', 'ready', 'home', 'job-scan', 'locate', 'seed',
                                            'mutation-prepare'), help=argparse.SUPPRESS)
    parser.add_argument('--group', help=argparse.SUPPRESS)
    args = parser.parse_args()
    try:
        if args.inside:
            inside(args.inside, args.group)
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
