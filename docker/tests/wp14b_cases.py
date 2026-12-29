"""WP14b prod fixture bodies. Inputs may be prepared; results are observed only."""
import errno
import hashlib
import contextlib
import io
import json
import os
from pathlib import Path
import re
import shlex
import shutil
import signal
import socket
import sqlite3
import stat
import tempfile
import time

import wp14

CORE, CONFIG, FIXTURE = wp14.CORE, wp14.CONFIG, wp14.FIXTURE


def extend_observation(data, config):
    """WP14b-only diagnostics; keep the WP14a observer's output unchanged."""
    paths = config['paths']
    data['acceptance_mapping'] = {row['plan_id']: json.loads(row['content_json'])['acceptance_mapping']
                                  for row in data.get('plans', [])}
    for row in data['jobs']:
        key = f"{row['job_id']}@{row['attempt']}"
        entry = data['logs'][key]
        runtime = Path(paths['runtime_root']) / ('job-' + key)
        files = {name: runtime / name for name in (
            'stdout.log', 'stderr.log', 'wrapper.stderr.log', 'terminal.json', 'gate-artifacts.json')}
        files['wp14b-probe.json'] = Path(paths['candidate_test_root']) / key / 'home/wp14b-probe.json'
        for name, path in files.items():
            try:
                raw = path.read_text(errors='replace')
                entry[name] = json.loads(raw) if name.endswith('.json') else raw
            except (OSError, ValueError) as error:
                # Explicitly retain missing/cleaned HOME and invalid JSON reasons.
                # Existing fields keep their null contract for terminal polling.
                entry.setdefault('diagnostic_errors', {})[name] = str(error)
                entry.setdefault(name, None)
    return data


def inside_observe():
    output = io.StringIO()
    with contextlib.redirect_stdout(output):
        wp14.inside_observe()
    data = json.loads(output.getvalue())
    config = json.loads(Path(CONFIG).read_text())
    with sqlite3.connect('file:' + config['paths']['state_db'] + '?mode=ro', uri=True) as db:
        db.row_factory = sqlite3.Row
        data['job_cancel_requests'] = [dict(row) for row in db.execute('SELECT * FROM job_cancel_requests')]
        data['authorizations'] = [dict(row) for row in db.execute('SELECT claim_id, version, content_json FROM authorization')]
        # F-CT1/F-CT2 unsafe counterexamples need the same attempt's isolation
        # incident. The table is M5-only; absence is an empty list so the
        # counterexample fails closed instead of skipping the check.
        names = {row[0] for row in db.execute("SELECT name FROM sqlite_master WHERE type='table'")}
        if 'isolation_incidents' in names:
            data['isolation_incidents'] = [dict(row) for row in db.execute(
                'SELECT * FROM isolation_incidents')]
        else:
            data['isolation_incidents'] = []
    print(json.dumps(extend_observation(data, config)))


def x3_probe_state(path='/state/state.db'):
    """Read-only X3 facts from the container's state DB (M4 §1.3).

    Never follows a symlink, and emits only counts and timestamps (no credentials).
    """
    info = os.lstat(path)
    assert stat.S_ISREG(info.st_mode), ('state.db is not a regular file', path)
    with sqlite3.connect('file:' + path + '?mode=ro', uri=True, timeout=10) as db:
        row = db.execute("SELECT last_started_unix, last_ok_unix, last_error FROM refresh_freshness "
                         "WHERE kind = 'docker_api_probe'").fetchone()
        gates = db.execute("SELECT COUNT(*) FROM dispatch_gates "
                           "WHERE reason = 'docker_api_reachable'").fetchone()[0]
    print(json.dumps({'refresh_row_present': row is not None,
                      'last_started_unix': row[0] if row else None,
                      'last_ok_unix': row[1] if row else None,
                      'last_error_empty': (not row[2]) if row else True,
                      'docker_api_reachable_gate_rows': gates}))


def agy_executable_sha256(bin_dir):
    return hashlib.sha256((bin_dir / "agy-real").read_bytes()).hexdigest()


def inside_check(fixture):
    if fixture == 'F-IMG1':
        assert shutil.which('docker') is None
        for path in ('/var/run/docker.sock', '/run/docker.sock'):
            assert not Path(path).exists(), path
        for root, directories, files in os.walk('/', followlinks=False):
            directories[:] = [name for name in directories
                              if str(Path(root) / name) not in ('/proc', '/sys', '/dev')]
            assert not any((Path(root) / name).is_socket() for name in files), root
        hosts = ['host.docker.internal']
        for line in Path('/proc/net/route').read_text().splitlines()[1:]:
            parts = line.split()
            if parts[1] == '00000000':
                hosts.append(socket.inet_ntoa(bytes.fromhex(parts[2])[::-1]))
        for host in hosts:
            for port in (2375, 2376):
                try:
                    connection = socket.create_connection((host, port), timeout=1)
                except OSError:
                    pass
                else:
                    connection.close()
                    raise AssertionError(('Docker API reachable', host, port))
    elif fixture == 'F-IMG2':
        for path in ('/usr/bin/tini', '/bin/kill', '/opt/thala/bin/thala',
                     '/opt/thala/bin/thala-core', '/opt/thala/bin/thala-daemon',
                     '/opt/thala/bin/thala-init', '/opt/thala/bin/thala-installer'):
            assert os.access(path, os.X_OK), path
        absent_env = os.environ.get('THALA_HARNESS_ABSENT', '')
        absent = set(absent_env.split(',')) if absent_env else set()
        assert absent <= {'agy', 'pi'}, ('unauthorized absent harness', absent)
        for name in ('git', 'gh', 'codex', 'claude'):
            assert shutil.which(name), ('required executable absent', name)
        for name in absent:
            assert not Path(f'/opt/harness/bin/{name}').exists(), (
                f'declared absent harness binary exists: {name}')
            assert shutil.which(name) is None, (
                f'declared absent harness executable found on PATH: {name}')
        for name in ({'agy', 'pi'} - absent):
            assert shutil.which(name), ('required executable absent', name)
            assert os.access(f'/opt/harness/bin/{name}', os.X_OK), (
                f'harness binary not executable: {name}')
        version = wp14.run(['git', '--version']).stdout
        match = re.search(r'git version (\d+)\.(\d+)', version)
        assert match and tuple(map(int, match.groups())) >= (2, 38), version
        wp14.run(['/usr/bin/tini', '--version'])
        wp14.run(['gh', '--version'])
        assert shutil.which('docker') is None
        assert Path('/opt').stat().st_uid == 0
    elif fixture == 'F-IMG3':
        uid = 24300
        for base in ('/opt/harness', '/usr'):
            result = wp14.run(['python3', '-c',
                'import errno,os,sys\ntry: os.open(sys.argv[1],os.O_CREAT|os.O_WRONLY|os.O_EXCL,0o600)\n'
                'except OSError as e: assert e.errno in (errno.EROFS,errno.EACCES)\n'
                'else: raise AssertionError("job wrote immutable image")', base + '/.wp14b-write'],
                user=uid, group=uid, extra_groups=[])
            assert result.returncode == 0
    elif fixture == 'F-IMG4':
        from wp14b import check_versions
        absent_env = os.environ.get('THALA_HARNESS_ABSENT', '')
        absent = set(absent_env.split(',')) if absent_env else set()
        manifest = json.loads(Path('/opt/thala/harness-versions.json').read_text())
        actual = {}
        for name in ('codex', 'claude', 'agy', 'pi', 'copilot'):
            bin_path = Path('/opt/harness/bin/' + name)
            if bin_path.exists():
                actual[name] = wp14.run([str(bin_path), '--version']).stdout.strip()
        locked_versions = {}
        for raw_line in Path('/usr/share/thala/versions.env').read_text().splitlines():
            line = raw_line.strip()
            if line and not line.startswith('#') and '=' in line:
                key, value = line.split('=', 1)
                locked_versions[key] = value
        check_versions(manifest, actual, json.loads(Path('/wp14b-input/package-lock.json').read_text()),
                       absent=absent, locked_versions=locked_versions, flavor='prod',
                       agy_record=Path('/opt/thala/agy.sha256').read_text().split()[0],
                       agy_actual=agy_executable_sha256(Path('/opt/harness/bin')))
        print(json.dumps({'manifest': manifest, 'actual': actual, 'absent': sorted(absent)}, sort_keys=True))
    elif fixture == 'F-IMG5':
        status = Path('/proc/self/status').read_text()
        assert int(next(line.split(':')[1] for line in status.splitlines()
                        if line.startswith('CapEff:')), 16) == 0xEB
    elif fixture == 'F-IMG8':
        import pwd
        import grp
        values = {}
        for line in Path('/usr/share/thala/uids.env').read_text().splitlines():
            if line.strip() and not line.startswith('#'):
                key, value = line.split('=', 1)
                values[key] = value
        for key, value in values.items():
            if key.endswith('_UID') or key.endswith('_UIDS'):
                for uid in map(int, value.split()):
                    user = pwd.getpwuid(uid)
                    assert user.pw_gid == uid and grp.getgrgid(uid).gr_name == user.pw_name
                    assert wp14.run(['id', '-G', str(uid)]).stdout.split() == [str(uid)]
        config = json.loads(Path('/opt/thala/daemon.default.json').read_text())
        assert config['inherited_env']['PATH'].startswith('/opt/harness/bin:')
        assert config['toolchain_executables']['node'] == '/opt/node/bin/node'
    elif fixture == 'F-IMG9':
        from wp14b import check_helper_executables, supports_build_info
        check_helper_executables('/opt/thala/bin')
        for path in Path('/opt/thala').rglob('*'):
            if path.is_file() and os.access(path, os.X_OK) and path.read_bytes().startswith(b'\x7fELF'):
                assert b'THALA_TEST_SUPPORT_BUILD' not in path.read_bytes(), path
                if supports_build_info(path):
                    assert json.loads(wp14.run([path, '--build-info']).stdout)['build_flavor'] == 'release'
        manifest = json.loads(Path('/opt/thala/builtin-release/manifest.json').read_text())
        assert manifest['build_flavor'] == 'release', manifest
        check_release_installer()
    elif fixture == 'F-VOL3':
        markers = [json.loads((Path('/') / kind / 'volume-set.json').read_text())
                   for kind in ('state', 'git', 'claim', 'releases')]
        assert all(marker['format_version'] == 1 and marker['state'] == 'complete' for marker in markers)
        assert len({marker['key'] for marker in markers}) == 1
        assert Path('/releases/current/thala-core').is_file()
        info = Path('/state/state.db').stat()
        assert (info.st_uid, stat.S_IMODE(info.st_mode)) == (CORE, 0o600)
        with sqlite3.connect('file:/state/state.db?mode=ro', uri=True) as db:
            wp14.assert_schema(db)
            for table in ('volume_identity', 'release_records',
                          'image_builtin_releases', 'image_adoptions', 'dispatch_gates'):
                assert db.execute('SELECT count(*) FROM ' + table).fetchone() == (1,), table
            assert db.execute("SELECT count(*) FROM dispatch_gates WHERE reason='intake_closed' AND closed_seq IS NULL").fetchone() == (1,)
            assert db.execute('SELECT volume_set_key FROM volume_identity').fetchone() == (markers[0]['key'],)
    elif fixture == 'topology':
        processes = {}
        for entry in Path('/proc').iterdir():
            if not entry.name.isdigit():
                continue
            try:
                comm = (entry / 'comm').read_text().strip()
                status = (entry / 'status').read_text()
                ppid = int(next(line.split()[1] for line in status.splitlines() if line.startswith('PPid:')))
                if comm in ('tini', 'thala-init', 'thala-daemon', 'thala-core'):
                    processes[comm] = [int(entry.name), ppid]
            except OSError:
                continue
        print(json.dumps(processes))
    else:
        raise AssertionError(('unknown image check', fixture))


def check_release_installer(installer='/opt/thala/bin/thala-installer'):
    # The release CLI has no JSON list format: --list-adapters exits 0 with
    # explanatory prose. Verify its command contract and the actual refusal of
    # a syntactically complete fixture request, without matching that prose.
    with tempfile.TemporaryDirectory(prefix='thala-wp14-installer-') as directory:
        env = {'HOME': directory, 'PATH': '/usr/bin:/bin'}
        wp14.run([installer, '--list-adapters'], env=env, cwd=directory)
        result = wp14.run([installer, 'run', '--legacy', 'fixture',
                          '--legacy-root', directory, '--dry-run'],
                         env=env, cwd=directory, check=False)
        assert result.returncode == 2 and not list(Path(directory).iterdir()), result


def configuration(default, case):
    config = json.loads(json.dumps(default))
    config.update(repo_id='repo', tick_interval_ms=100, gate_timeout_secs=600,
                  straggler_grace_secs=2, kill_grace_secs=1, discovery_interval_secs=2,
                  credential_poll_secs=2, release_health_secs=20)
    # Discovery keeps the real free commands; every harness dispatch is closed.
    # Local worktree-exec gates are independent of these switches.
    for table in config.get('harness_tables', []):
        table['dispatch_enabled'] = False
    if case.startswith('F-ISO14-'):
        # Worktree-exec always uses CandidateTest (§8.6). Exercise the image's
        # four account ranges through the real daemon/lease/wrapper path without
        # dispatching any harness. Swap whole configured pools, keeping them
        # disjoint; record both original range and effective lease in evidence.
        pool = case.removeprefix('F-ISO14-')
        config['uid_pools']['candidate_test'], config['uid_pools'][pool] = (
            config['uid_pools'][pool], config['uid_pools']['candidate_test'])
    if case == 'F-CT7':
        config['inherited_env']['PATH'] = (
            '/opt/thala/bin:bin:'  # The shell runs in this attempt's actual worktree.
            + config['inherited_env']['PATH'])
    if case in ('F-IMG2', 'F-IMG4', 'F-IMG8', 'F-SNAP6'):
        # §4.2/§6.3: pi needs one valid declared profile so a missing key is
        # logged_out rather than unknown configuration. M5 accepts Anthropic
        # (pi --provider anthropic) and rejects lite_llm at config load.
        # One non-Vertex profile still publishes these declared models when the
        # key is absent; the snapshot compares pi available_models to this list.
        # The key file does not exist, the budget is zero, harness dispatch stays
        # closed, and base_url is a closed local sink.
        config['api_profiles'] = [dict(profile='wp14b-fixture', endpoint='anthropic',
            base_url='http://127.0.0.1:9/v1', models=['wp14b-fixture'],
            key_file='wp14b-missing.key', unit_kind='kilo_tokens',
            reserve_units_per_job=1, budget_version=1)]
        config['api_budget_limits'] = {'wp14b-fixture': 0}
    return config


def configure(case):
    config = configuration(json.loads(Path('/opt/thala/daemon.default.json').read_text()), case)
    wp14.write_json(CONFIG, config)
    generation = Path('/skills/gen-wp14b')
    generation.mkdir()
    (generation / '.complete').touch()
    owner = Path('/skills').stat().st_uid
    for path in (generation, generation / '.complete'):
        os.chown(path, owner, owner)
    Path('/skills/current').symlink_to(generation.name)
    # No credentials, fake login records, launch adapters, or harness prompts.
    assert not list(Path('/run/thala-cred-src').iterdir())


def workload_script(case, *, control=FIXTURE / 'control'):
    if case == 'F-CT5':
        return CANDIDATE_DAEMON_SCRIPT
    script = '''import fixture_pkg,sys,time,os,json
from pathlib import Path
assert fixture_pkg.VALUE == 17
'''
    probe_case = case.removesuffix('-unsafe')
    if probe_case in ('F-CT1', 'F-CT2', 'F-CT3') or case.startswith('F-ISO14-'):
        probe_case = 'F-ISO14' if case.startswith('F-ISO14-') else probe_case
        # The real helper is checked out beside this entry, and runs in the
        # product bootstrap's process after the shipping wrapper drops UID/GID.
        script += ("from wp14b_probe import run_probe\n"
                   "print('WP14 probe ready',file=sys.stderr,flush=True)\n"
                   "deadline=time.monotonic()+480\n"
                   f"while not Path({str(control / 'probe')!r}).exists():\n"
                   "    assert time.monotonic()<deadline,'probe barrier timed out'\n"
                   "    time.sleep(.02)\n"
                   f"run_probe({probe_case!r}, Path(os.environ['HOME'],'wp14b-probe.json'))\n")
    script += f'''
print('WP14 before stdout',flush=True)
print('WP14 before stderr',file=sys.stderr,flush=True)
Path(os.environ['HOME'],'wp14b-status').write_text(Path('/proc/self/status').read_text())
deadline=time.monotonic()+480
while not Path({str(control / 'release')!r}).exists():
    assert time.monotonic()<deadline,'WP14b gate timed out'
    print('WP14 segment',flush=True)
    time.sleep(.2)
print('WP14 stdout complete',flush=True)
print('WP14 stderr complete',file=sys.stderr,flush=True)
'''
    return script


def prepare(case):
    FIXTURE.mkdir(mode=0o755)
    os.chown(FIXTURE, CORE, CORE)
    for name, mode in (('home', 0o700), ('control', 0o1777)):
        path = FIXTURE / name
        path.mkdir(mode=mode)
        path.chmod(mode)
        os.chown(path, CORE, CORE)
    repo = Path('/git/repo')
    repo.mkdir(mode=0o755, exist_ok=True)
    os.chown(repo, CORE, CORE)
    wp14.core('git', '-C', repo, 'init', '-q', '-b', 'main')
    wp14.core('git', '-C', repo, 'config', 'user.name', 'Thala fixture')
    wp14.core('git', '-C', repo, 'config', 'user.email', 'fixture@example.invalid')
    (repo / 'fixture_pkg').mkdir()
    (repo / 'fixture_pkg/__init__.py').write_text('VALUE = 17\n')
    if case in ('F-CT5', 'F-CT7'):
        (repo / 'bin').mkdir()
        for name in (('thala-daemon', 'thala-core') if case == 'F-CT5' else ('thala',)):
            shutil.copy2('/opt/thala/bin/' + name, repo / 'bin' / name)
    probe_case = case.removesuffix('-unsafe')
    if probe_case in ('F-CT1', 'F-CT2', 'F-CT3') or case.startswith('F-ISO14-'):
        shutil.copy2('/wp14b/wp14b_probe.py', repo / 'wp14b_probe.py')
    (repo / 'check.py').write_text(workload_script(case))
    for path in repo.rglob('*'):
        if '.git' not in path.parts:
            os.chown(path, CORE, CORE)
    wp14.core('git', '-C', repo, 'add', '.')
    wp14.core('git', '-C', repo, 'commit', '-qm', 'WP14b gate inputs')
    for name in ('worktrees', 'logs'):
        path = repo / '.git' / name
        path.mkdir(exist_ok=True)
        os.chown(path, CORE, CORE)


def gate_input_env(case, command, required):
    """Map the workload to the Core's first stage; only F-C8C1 permits a retry."""
    return ['THALA_WP14B_GATE_COMMAND=' + command, 'THALA_WP14B_GATE_ENV=' + required,
            'THALA_WP14B_KEEP_STAGE=1']


def gate_input_program(case):
    # F-C8C1 uses the plan's unit-gate (Reviewer), so crash harvest follows the
    # gate retry rules instead of Builder candidate retention. Keep other inputs.
    return '/wp14/tests/wp14b_c8c1' if case == 'F-C8C1' else '/wp14/tests/wp14b'


def check_gate_preparation(case, preparation):
    assert preparation['acceptance_mapping']['AC-1'] == {'stage': preparation['stage']}, preparation
    if case == 'F-C8C1':
        assert (preparation['stage'], preparation['persona']) == ('unit-gate', 'reviewer'), preparation
        assert preparation['acceptance_mapping'] == {'AC-1': {'stage': 'unit-gate'}}, preparation
        assert preparation.get('retry_limit', 2) == 2, preparation
    else:
        assert preparation.get('retry_limit', 1) == 1, preparation
    assert preparation['expected_build'] is None or case == 'F-CT7', preparation


def check_gate_binding(case, job, launch):
    """Reject a gate whose binding can never be applied, before judging acceptance.

    A worktree-exec gate without a candidate input reports no actual build
    (thala-domain actual_build_from_location), so a pinned expected build makes
    every result history-only. Only F-CT7 pins a deliberately wrong one.
    """
    assert launch, ('gate launch record missing', case, job)
    assert launch.get('build_input') == 'no_candidate', ('WP14b gates have no candidate input', case, launch)
    expected = job.get('expected_build_id')
    if case == 'F-CT7':
        assert expected, ('F-CT7 must pin the wrong expected build', job)
    else:
        assert expected is None, ('no_candidate gate pins an expected build', case, job, launch)


CANDIDATE_DAEMON_SCRIPT = r'''import fixture_pkg,json,os,pathlib,subprocess,sys,time
assert fixture_pkg.VALUE == 17
state=pathlib.Path(os.environ['HOME']).parent/'state'
assert state.parent.name.startswith('job-') or state.parent.name.endswith('@1'),state
config=json.loads(pathlib.Path('/opt/thala/daemon.default.json').read_text())
for name in config['paths']: config['paths'][name]=str(state/name)
config['paths']['state_dir']=str(state)
config['paths']['state_db']=str(state/'candidate.sqlite')
config['paths']['monitor_endpoint']=str(state/'monitor.sock')
skills=state/'skills';skills.mkdir()
config['paths']['skills_root']=str(skills)
repo=state/'repo';repo.mkdir()
subprocess.run(['git','init','-q',str(repo)],check=True)
config['repo_dir']=str(repo)
config.update(deployment='local',core_uid=None,persona_uids={},uid_pools={},
              same_uid_execution_enabled=True,discovery_uid=None,harness_tables=[])
path=state/'candidate.json';path.write_text(json.dumps(config))
env={'PATH':'/opt/thala/bin:/usr/bin:/bin','HOME':os.environ['HOME'],
     'GIT_CONFIG_NOSYSTEM':'1','GIT_CONFIG_GLOBAL':'/dev/null'}
# Let the shipping daemon perform fresh Local identity -> Core --init ->
# complete marker. Creating a DB alone would omit the product volume marker.
log=open(state/'candidate.log','wb')
candidate=pathlib.Path('bin/thala-daemon').resolve()
assert candidate.is_relative_to(pathlib.Path.cwd()),candidate
p=subprocess.Popen([str(candidate),'--config',str(path)],env=env,stdout=log,stderr=log)
try:
    deadline=time.monotonic()+40
    while not (state/'monitor.sock').exists():
        assert p.poll() is None,(state/'candidate.log').read_text()
        assert time.monotonic()<deadline,(state/'candidate.log').read_text()
        time.sleep(.02)
    import socket
    s=socket.socket(socket.AF_UNIX);s.connect(str(state/'monitor.sock'));s.close()
    assert (state/'candidate.sqlite').is_file()
    print('WP14 candidate private daemon ready',flush=True)
    print('WP14 candidate private daemon ready',file=sys.stderr,flush=True)
    deadline=time.monotonic()+120
    while not pathlib.Path('/claim/wp14/control/release').exists():
        assert time.monotonic()<deadline
        time.sleep(.1)
finally:
    p.terminate()
    try:p.wait(timeout=10)
    except subprocess.TimeoutExpired:p.kill();p.wait()
'''


def pause_core(config_path, expected_pid=None):
    """F-CT7 與 F-C8C2 共用，暫停 Core 時先確認 SQLite 寫入鎖可用。

    A Spec-only Ready manifest with an intentionally wrong expected_build is
    correctly superseded by reconciliation. Let the shipping daemon launch it
    first, then resume the shipping Core to exercise harvest's mismatch check.
    """
    config = json.loads(Path(config_path).read_text())
    runtime = Path(config['paths']['state_dir']) / 'core-runtime.json'
    if expected_pid is None:
        # F-CT7 的 daemon 健康檢查可能早於 Core 取得鎖並原子發布身分。
        wp14.wait_for('F-CT7 Core 發布身分', runtime.is_file, timeout=10)
    identity = json.loads(runtime.read_text())
    pid = identity['pid']
    if expected_pid is not None:
        assert pid == int(expected_pid), ('F-C8C2 Core PID 已改變', expected_pid, pid)
    with sqlite3.connect('file:' + config['paths']['state_db'] + '?mode=rw', uri=True, timeout=10) as db:
        db.execute('BEGIN IMMEDIATE')
        try:
            os.kill(pid, signal.SIGSTOP)
            deadline = time.monotonic() + 10
            while not re.search(r'^State:\s+T\b', Path(f'/proc/{pid}/status').read_text(), re.M):
                assert time.monotonic() < deadline, (
                    'Core did not stop for F-CT7 injection' if expected_pid is None else 'F-C8C2 Core 未暫停')
                time.sleep(.01)
        except BaseException:
            os.kill(pid, signal.SIGCONT)
            raise
        finally:
            db.rollback()
    return pid


X3_WAIT_MARGIN_SECS = 90


def upsert_x3(evidence, record, keep_good=False):
    rows = evidence.setdefault('x3_docker_api_probe', [])
    for index, old in enumerate(rows):
        if old['case'] == record['case']:
            if not (keep_good and not old.get('error')):
                rows[index] = record
            return
    rows.append(record)


def retire(driver, runtime, check=False):
    """Collect X3 evidence (when the runtime supports it), then remove the container."""
    collect = getattr(runtime, 'collect_x3', None)
    if collect is not None:
        collect()
    driver.dock('rm', '-f', runtime.name, check=check)


class Runtime(wp14.Runtime):
    def __init__(self, driver, case, workload=False):
        self.driver, self.case = driver, case
        self.name = driver.prefix + '-' + case.lower()
        self.host = driver.work / case
        self.host.mkdir()
        for directory in ('config', 'skills', 'creds'):
            (self.host / directory).mkdir()
        self.label = self.name
        self.volumes, self.mounts = {}, []
        for kind in ('state', 'git', 'claim', 'releases'):
            name = driver.prefix + '-' + case.lower() + '-' + kind
            driver.volumes.append(name)
            driver.dock('volume', 'create', name)
            self.volumes[kind] = name
            self.mounts.extend(['--mount', f'type=volume,src={name},dst=/{kind}'])
        for directory, destination in (('config', '/etc/thala'), ('skills', '/skills'),
                                        ('creds', '/run/thala-cred-src')):
            self.mounts.extend(['--mount', f'type=bind,src={self.host / directory},dst={destination}'])
        self.mounts.extend(driver.source_mounts())
        self.helper('configure', case)
        self.start()
        if workload or case in ('F-IMG8', 'F-SNAP6'):
            self.stop()
            self.helper('prepare', case)
        if workload:
            command = 'check.py'
            required = 'runner=worktree-exec\npackage=fixture_pkg'
            if case == 'F-CT7':
                command = 'command -v thala; thala --help'
                required = ''
            barrier = self.ct7_launch_before_core() if case == 'F-CT7' else contextlib.nullcontext()
            with barrier:
                result = driver.once(driver.suite, '/usr/bin/env', *gate_input_env(case, command, required),
                    gate_input_program(case), '--exact', 'wp14b_prepare_gate_input', '--nocapture',
                    mounts=self.mounts, user=f'{CORE}:{CORE}')
                wp14.check_libtest(['wp14b_prepare_gate_input'], result.stdout)
                print(result.stdout + result.stderr, flush=True)
                preparation = json.loads(next(line.removeprefix('PREPARATION ') for line in
                    result.stdout.splitlines() if line.startswith('PREPARATION ')))
                check_gate_preparation(case, preparation)
                driver.evidence.setdefault('preparations', {})[case] = preparation
        if (workload and case != 'F-CT7') or case in ('F-IMG8', 'F-SNAP6'):
            self.start()

    def pause_core(self, expected_pid=None):
        args = () if expected_pid is None else (str(expected_pid),)
        return int(self.exec('python3', '/wp14b/wp14b_cases.py', 'pause-core', CONFIG, *args,
                             user=f'{CORE}:{CORE}').stdout)

    @contextlib.contextmanager
    def ct7_launch_before_core(self):
        # Start with no claim, so pausing Core cannot hide a different job. The
        # daemon, wrapper and all /opt/thala executables remain the prod originals.
        self.start()
        pid = self.pause_core()
        try:
            yield
            preparation = self.driver.evidence['preparations'][self.case]

            def pinned_launch():
                data = self.observe()
                assert len(data['jobs']) == 1, ('F-CT7 job was replaced', data)
                job = data['jobs'][0]
                assert (job['job_id'], job['attempt']) == (
                    preparation['job']['job'], preparation['job']['attempt']), (preparation, job)
                assert job['stage_id'] == preparation['stage'], (preparation, job)
                assert job['expected_build_id'] == preparation['expected_build'], (preparation, job)
                launch = data['logs'][f"{job['job_id']}@{job['attempt']}"]['launch.json']
                if job['state'] != 'launched' or not launch:
                    return None
                check_gate_binding('F-CT7', job, launch)
                return data

            self.wait_for('F-CT7 pinned gate launched before Core derivation', pinned_launch)
            # Collection may legitimately request another stage after rejecting
            # the bad build. Stop new dispatch before resuming collection, just
            # as finish() drains the other one-shot no-candidate workloads.
            self.cli('drain', '--reason', 'operator')
            self.operator_drained = True
        finally:
            self.exec('/bin/kill', '-CONT', str(pid))

    def helper(self, action, *args):
        return self.driver.once(self.driver.release, 'python3', '/wp14b/wp14b_cases.py',
                                action, *args, mounts=self.mounts)

    def observe(self):
        return json.loads(self.exec('python3', '/wp14b/wp14b_cases.py', 'observe').stdout)

    def start(self, image=None):
        driver = self.driver
        driver.containers.append(self.name)
        mounts = [arg + ',readonly' if arg.startswith('type=bind,') and 'readonly' not in arg.split(',')
                  else arg for arg in self.mounts]
        extra_env = ['--env', 'PYTHONDONTWRITEBYTECODE=1']
        if hasattr(driver, 'harness_absent') and driver.harness_absent:
            extra_env += ['--env', 'THALA_HARNESS_ABSENT=' + driver.harness_absent]
        driver.dock('run', '-d', '--name', self.name, '--network', 'none', '--read-only',
                    '--cap-drop=ALL', '--cap-add=DAC_OVERRIDE', '--cap-add=SETUID', '--cap-add=SETGID',
                    '--cap-add=CHOWN', '--cap-add=FOWNER', '--cap-add=KILL',
                    '--security-opt=no-new-privileges', '--pids-limit', '4096',
                    '--tmpfs', '/run/thala:rw,nosuid,nodev,mode=0755',
                    '--tmpfs', '/tmp:rw,exec,nosuid,nodev,mode=1777',
                    *extra_env,
                    *mounts, '--env', 'THALA_CONFIG=' + CONFIG,
                    image or (driver.suite if self.case == 'F-C8B3' else driver.release))
        self.ready()

    def x3_read(self):
        return json.loads(self.exec('python3', '/wp14b/wp14b_cases.py', 'x3-probe').stdout)

    def collect_x3(self, wait=True):
        """Record X3 evidence before the container goes away. Never raises.

        The daemon writes refresh_freshness(docker_api_probe) only when a completed
        probe changes the gate (unreachable needs two completed probes, so the first
        row appears about docker_probe_secs after start). A short case may end first,
        so the first case that reaches here waits once, bounded, for that row; the
        F-X0a verdict needs only one case with a non-null last_ok_unix.
        """
        driver = getattr(self, 'driver', None)
        if driver is None or not hasattr(driver, 'evidence'):
            return
        try:
            state = self.x3_read()
            if wait and getattr(driver, 'x3_wait_pending', False) and state['last_ok_unix'] is None:
                driver.x3_wait_pending = False
                try:
                    secs = int(json.loads(self.exec('cat', CONFIG).stdout).get('docker_probe_secs', 300))
                except Exception:
                    secs = 300
                deadline = time.monotonic() + secs + X3_WAIT_MARGIN_SECS
                while state['last_ok_unix'] is None and time.monotonic() < deadline:
                    time.sleep(5)
                    state = self.x3_read()
            elif state['last_ok_unix'] is not None:
                driver.x3_wait_pending = False
            image = driver.suite if self.case == 'F-C8B3' else driver.release
            upsert_x3(driver.evidence, dict(case=self.case, image_id=image, **state))
        except Exception as error:
            # Keep an earlier successful read; a later failure (container already gone)
            # must not erase it. A case with no read at all is recorded as unreadable.
            upsert_x3(driver.evidence, dict(case=self.case, error=type(error).__name__ + ': ' + str(error)[:300]),
                      keep_good=True)

    def stop(self):
        self.collect_x3(wait=False)
        self.driver.dock('stop', '-t', '55', self.name)
        self.driver.dock('rm', self.name)

    def ready(self):
        if not getattr(self, 'operator_drained', False):
            return super().ready()
        # F-C8C2 restarts with the Drain we deliberately persisted before its
        # terminal. A ready but drained daemon reports degraded (2), per §5.3.
        # Require that specific gate and both runtime records, never any exit 2.
        def probe():
            data = self.observe()
            if not data['daemon-ready'] or not data['core-runtime']:
                return False
            if not any(row['reason'] == 'drain' and row['origin'] == 'operator'
                       and row['closed_seq'] is None for row in data['dispatch_gates']):
                return False
            health = self.cli('health', check=False)
            return health.returncode == 2 and 'Drain gate 未關閉' in health.stderr
        return self.wait_for('ready daemon with the fixture operator Drain', probe)

    def launched(self, claim='wp14b', *, after_attempt=0):
        data = self.observe()
        row = next((row for row in reversed(data['jobs']) if row['claim_id'] == claim
                    and row['attempt'] > after_attempt), None)
        if row and row['state'] == 'terminal':
            raise AssertionError('worktree-exec gate terminated before barrier: '
                                 + json.dumps(data, sort_keys=True))
        return row if row and row['state'] == 'launched' else None

    def wait_marker(self, job, marker):
        def seen():
            data = self.observe()
            logs = data['logs'][f"{job['job_id']}@{job['attempt']}"]
            row = next(row for row in data['jobs'] if (row['job_id'], row['attempt'])
                       == (job['job_id'], job['attempt']))
            assert row['state'] != 'terminal' and not logs['terminal.json'], (
                'worktree-exec gate terminated before barrier: ' + json.dumps(data, sort_keys=True))
            # run_worktree_exec publishes captured stdout only after exit.
            # stderr goes straight to the envelope while the child is alive.
            return marker in (logs['stderr.log'] or '')
        self.wait_for('gate stderr barrier: ' + marker, seen)

    def diagnostics(self):
        logs = self.driver.dock('logs', '--tail', '120', self.name, check=False)
        print(logs.stdout + logs.stderr, flush=True)
        for arguments in (('/opt/thala/bin/thala', '--config', CONFIG, 'doctor', '--json'),
                          ('/opt/thala/bin/thala', '--config', CONFIG, 'status', '--json'),
                          ('cat', '/run/thala/init-health.json'),
                          ('python3', '/wp14b/wp14b_cases.py', 'observe')):
            result = self.exec(*arguments, check=False)
            print(result.stdout + result.stderr, flush=True)

    def fail_with_diagnostics(self, error):
        try:
            data = self.observe()
            try:
                status = self.cli('status', '--json', check=False)
                data['status_cli'] = json.loads(status.stdout) if status.returncode == 0 else status.stderr
            except Exception as status_error:
                data['status_cli_error'] = str(status_error)
        except Exception as diagnostic_error:
            data = {'observation_error': str(diagnostic_error)}
        raise AssertionError(f'{error}\nWP14b diagnostics: '
                             + json.dumps(data, sort_keys=True)) from error

    def submit(self):
        job = self.wait_for('worktree-exec gate launched', self.launched)
        if self.case != 'F-CT7':
            marker = 'WP14 candidate private daemon ready' if self.case == 'F-CT5' else 'WP14 before stderr'
            self.wait_marker(job, marker)
        return job

    def finish(self, before, same=True):
        try:
            return self.finish_observed(before, same)
        except AssertionError as error:
            self.fail_with_diagnostics(error)

    def release_job(self):
        if self.case != 'F-C8C1':
            # Mapped no-candidate gates yield no evidence. Stop new dispatch
            # before releasing this attempt (§5.7), retaining its collection.
            # F-C8C1 keeps the r5 sequence: drain only after attempt 2 is live.
            self.cli('drain', '--reason', 'operator')
            self.operator_drained = True
        super().release_job()

    def finish_observed(self, before, same=True):
        self.release_job()
        data = self.wait_for('worktree-exec gate collected', lambda: self.collected(before))
        jobs = [row for row in data['jobs'] if row['job_id'] == before['job_id']]
        if self.case != 'F-CT7':
            assert len(jobs) == before['attempt'], ('unexpected retry', jobs)
        after = next(row for row in jobs if row['attempt'] == before['attempt'])
        if same:
            wp14.same_job(before, after)
        results = [row for row in data['job_results'] if row['job_id'] == before['job_id']
                   and row['attempt'] == before['attempt']]
        assert len(results) == 1, results
        result = results[0]
        check_gate_binding(self.case, after,
                           data['logs'][f"{before['job_id']}@{before['attempt']}"]['launch.json'])
        if self.case == 'F-CT7':
            logs = data['logs'][f"{before['job_id']}@{before['attempt']}"]
            assert '/opt/thala/bin/thala' in logs['stdout.log'], logs
            assert result['acceptance'] == 'history_only', result
            assert 'build' in result['mismatch_json'].lower(), result
            assert not [row for row in data['evidence'] if row.get('origin_job_id') == before['job_id']
                        and row.get('accepted')], data['evidence']
        else:
            assert result['outcome'] == 'completed' and result['acceptance'] == 'applied', result
            assert not json.loads(result['mismatch_json'] or '[]'), result
            logs = data['logs'][f"{before['job_id']}@{before['attempt']}"]
            assert logs['terminal.json'] and logs['terminal.json']['exit_code'] == 0, logs
            if self.case != 'F-CT5':
                for stream in ('stdout', 'stderr'):
                    assert 'WP14 before ' + stream in logs[stream + '.log'], logs
                    assert 'WP14 ' + stream + ' complete' in logs[stream + '.log'], logs
        return data


def lifecycle(driver, case):
    if case == 'F-REL1':
        driver.build_candidate()
    runtime = Runtime(driver, case, workload=True)
    try:
        if case == 'F-CT7':
            # This gate can finish before host polling sees Launched.
            prepared = driver.evidence['preparations'][case]['job']
            before = runtime.wait_for('installed CLI attempt', lambda: next((
                row for row in runtime.observe()['jobs'] if (row['job_id'], row['attempt']) == (
                    prepared['job'], prepared['attempt'])), None))
        else:
            before = runtime.submit()
        initial = runtime.observe()
        if case in ('F-C8A1', 'F-C8B1', 'F-INIT5'):
            identity = 'core-runtime' if case == 'F-C8A1' else 'daemon-ready'
            key = 'pid' if case == 'F-C8A1' else 'daemon_pid'
            old_pid = initial[identity][key]
            runtime.exec('/bin/kill', '-KILL', str(old_pid))
            def replaced():
                data = runtime.observe()
                current = data[identity]
                return data if current and current[key] != old_pid else None
            current = runtime.wait_for('replacement ' + identity, replaced)
            runtime.ready()
            assert current['instance'] == initial['instance']
            wp14.same_job(before, runtime.launched())
            if case == 'F-INIT5':
                pid = initial['core-runtime']['pid']
                runtime.wait_for('orphan Core adopted by PID 1', lambda:
                    runtime.exec('python3', '-c',
                        f"from pathlib import Path; print(next(line.split()[1] for line in Path('/proc/{pid}/status').read_text().splitlines() if line.startswith('PPid:')))").stdout.strip() == '1')
            else:
                inspected = runtime.cli('inspect', '--claim', 'wp14b', f"{before['job_id']}@{before['attempt']}")
                assert inspected.stdout.strip(), inspected.stderr
            runtime.finish(before)
            if case == 'F-C8B1':
                # A separate fixture instance proves replacement-daemon cancellation,
                # without cancelling the job whose same-attempt completion was checked.
                cancel_after_daemon_restart(driver)
        elif case == 'F-C8B3':
            runtime.exec('python3', '-c', '''import json,pathlib,sys
lease=json.loads(sys.argv[1]);uid=lease['uid'];found=[]
for p in pathlib.Path('/proc').iterdir():
 if not p.name.isdigit():continue
 try:
  status=(p/'status').read_text()
  if int(next(line.split()[1] for line in status.splitlines() if line.startswith('Uid:')))!=uid:continue
  assert (p/'stat').read_text() and (p/'cmdline').read_bytes()
  found.append(int(p.name))
 except FileNotFoundError:pass
assert found,('no live leased process',uid)
print(json.dumps(found))
''', json.dumps(next(row for row in initial['uid_leases']
                    if (row['job_id'], row['attempt']) == (before['job_id'], before['attempt']))))
            path = f"/claim/runtime/job-{before['job_id']}@{before['attempt']}/runtime.json"
            result = runtime.exec('/usr/bin/env', 'THALA_WP14B_RUNTIME=' + path,
                                  '/wp14/tests/wp14b', '--exact', 'wp14b_inspect_live_runtime', check=False)
            assert result.returncode == 0, result.stderr
            wp14.check_libtest(['wp14b_inspect_live_runtime'], result.stdout)
            runtime.finish(before)
        elif case == 'F-C8C1':
            driver.dock('rm', '-f', runtime.name)
            runtime.start()
            after = runtime.wait_for('new attempt', lambda: runtime.launched(after_attempt=before['attempt']))
            data = runtime.observe()
            exit_row = next(row for row in data['process_tree_exits']
                            if (row['job_id'], row['attempt']) == (before['job_id'], before['attempt']))
            lease = next(row for row in data['uid_leases']
                         if (row['job_id'], row['attempt']) == (before['job_id'], before['attempt']))
            wp14.confirm_retry(before, after, exit_row, lease)
            for table, count in initial['counts'].items():
                assert data['counts'][table] >= count, (table, count, data['counts'])
            # The unit-gate has no candidate, so it yields no evidence and AC-1 stays open: the
            # Core would derive the stage again after this attempt completes. Close dispatch
            # first (running jobs continue and are collected) so that finish() can check
            # that the retried attempt completes without another attempt.
            runtime.cli('drain', '--reason', 'operator')
            runtime.finish(after)
        elif case == 'F-C8C2':
            # 暫停時不可凍結寫入中的交易，下一步 drain 仍要寫入同一份資料庫。
            runtime.pause_core(initial['core-runtime']['pid'])
            runtime.release_job()
            runtime.wait_for('terminal before stop', lambda:
                runtime.observe()['logs'][f"{before['job_id']}@{before['attempt']}"]['terminal.json'])
            assert not runtime.collected(before), 'already collected before stop'
            driver.dock('stop', '-t', '1', runtime.name)
            driver.dock('rm', runtime.name)
            runtime.start()
            data = runtime.finish(before, same=False)
            assert data['instance'] != initial['instance']
        elif case == 'F-REL1':
            driver.once(driver.release, 'sh', '-ec',
                        'cp /wp14b-candidate-input/thala-core /claim/wp14/thala-core; chmod 0555 /claim/wp14/thala-core',
                        mounts=['--mount', f'type=volume,src={runtime.volumes["claim"]},dst=/claim',
                                '--mount', f'type=bind,src={driver.candidate_path.parent},dst=/wp14b-candidate-input,readonly'])
            manifest = driver.candidate_manifest
            assert manifest['source_tree'] != initial['builtin']['source_tree']
            runtime.cli('release', 'install', '--from', str(FIXTURE / 'thala-core'),
                        '--expect-source-tree', driver.candidate_tree)
            runtime.wait_for('candidate installed', lambda: any(
                row['binary_sha256'] == driver.candidate_sha for row in runtime.observe()['release_records']))
            runtime.cli('release', 'promote', manifest['release'], '--approve-sha256', driver.candidate_sha)
            def healthy():
                data = runtime.observe()
                return data if any(row['to_release'] == manifest['release'] and row['state'] == 'healthy'
                                   for row in data['release_promotions']) else None
            current = runtime.wait_for('healthy hot release', healthy, timeout=180)
            assert current['instance'] == initial['instance']
            assert current['core-runtime']['pid'] != initial['core-runtime']['pid']
            assert current['core-runtime']['build'] == manifest['source_tree']
            pid = current['core-runtime']['pid']
            measured = json.loads(runtime.exec('python3', '-c',
                "import os,json,hashlib,pathlib,sys; p='/proc/'+sys.argv[1]+'/exe'; print(json.dumps(dict(path=os.readlink(p),sha256=hashlib.sha256(pathlib.Path(p).read_bytes()).hexdigest(),uid=os.getuid())))",
                str(pid), user=f'{CORE}:{CORE}').stdout)
            wp14.check_rel1_core_execution(measured, '/releases/' + current['current'] + '/thala-core',
                                           driver.candidate_sha)
            wp14.same_job(before, runtime.launched())
            runtime.finish(before)
        elif case == 'F-CT5':
            # The gate launched the shipping daemon with private state/socket. No
            # other production job or claim may appear while it is running.
            assert len(initial['jobs']) == 1 and initial['counts']['claims'] == 1
            time.sleep(.3)
            later = runtime.observe()
            assert initial['counts'] == later['counts'], (initial['counts'], later['counts'])
            runtime.finish(before)
        elif case == 'F-CT7':
            runtime.finish(before)
        else:
            raise AssertionError(('unknown lifecycle fixture', case))
    except Exception as error:
        runtime.fail_with_diagnostics(error)
    finally:
        runtime.diagnostics()
        retire(driver, runtime)


def cancel_after_daemon_restart(driver):
    runtime = Runtime(driver, 'cancel-after-restart', workload=True)
    try:
        job = runtime.submit()
        pid = runtime.observe()['daemon-ready']['daemon_pid']
        runtime.exec('/bin/kill', '-KILL', str(pid))
        runtime.wait_for('daemon restart for cancel', lambda:
            (runtime.observe()['daemon-ready'] or {}).get('daemon_pid') not in (None, pid))
        runtime.ready()
        runtime.cli('cancel', 'wp14b', '--reason', 'WP14b replacement daemon cancel')
        data = runtime.wait_for('replacement daemon collects cancel', lambda: runtime.collected(job))
        results = [row for row in data['job_results']
                   if (row['job_id'], row['attempt']) == (job['job_id'], job['attempt'])]
        requests = json.loads(runtime.exec('python3', '-c',
            "import json,sqlite3,sys; db=sqlite3.connect('file:/state/state.db?mode=ro',uri=True); "
            "print(json.dumps(db.execute('SELECT reason_kind FROM job_cancel_requests WHERE job_id=? AND attempt=?',"
            "(sys.argv[1],int(sys.argv[2]))).fetchall()))", job['job_id'], str(job['attempt'])).stdout)
        from wp14b import check_cancel_collection
        check_cancel_collection(results, [tuple(row) for row in requests])
        assert not [row for row in data['evidence'] if row.get('origin_job_id') == job['job_id']
                    and row.get('accepted')], data['evidence']
    except Exception as error:
        runtime.fail_with_diagnostics(error)
    finally:
        runtime.diagnostics()
        retire(driver, runtime)


def snapshot(runtime):
    return json.loads(runtime.exec('python3', '/wp14b/wp14b_cases.py', 'snapshot').stdout)


def read_snapshot(db):
    # Match load_runtime_agent_observations: updates can contain just one
    # harness, and an isolated snapshot must never override a valid record.
    records, available = {}, {}
    rows = db.execute("""SELECT s.body_json FROM snapshots s
        WHERE s.kind='agent_capability' AND NOT EXISTS (
            SELECT 1 FROM isolated_snapshots i WHERE i.snapshot_id=s.snapshot_id)
        ORDER BY s.observed_seq,s.snapshot_id""")
    for (raw,) in rows:
        body = json.loads(raw)
        body = body.get('agent_capability', body)
        for record in body['discovered']:
            name = record['harness']
            records[name] = record
            available[name] = [model for model in body.get('available', []) if model['harness'] == name]
    return {'discovered': list(records.values()),
            'available': [model for models in available.values() for model in models]}


def absent_harnesses(absent):
    names = set(absent.split(',')) if isinstance(absent, str) and absent else set(absent)
    assert names <= {'agy', 'pi'}, ('unauthorized absent harness', names)
    return names


def missing_executable_reported(name, record, doctor):
    if record and record.get('cli_present') is False and record.get('version') is None:
        if 'cli_version' in record.get('signals', []):
            return True
    # An absent executable can be reported by the daemon before a snapshot is
    # persisted. Require the exact harness and a successful negative lookup;
    # a timeout, another harness's message, or a label alone is not evidence.
    return any(re.search(r'\bharness=' + re.escape(name) + r'\b[^;\n]*\bnot_found=true\b',
                         entry.get('detail', '')) for entry in (doctor or []))


def discovery_ready(body, absent, doctor):
    missing = absent_harnesses(absent)
    rows = (body or {}).get('discovered', [])
    records = {row['harness']: row for row in rows}
    present = {'codex', 'claude', 'agy', 'pi', 'copilot'} - missing
    copilot_ready = lambda record: (check_copilot_owner_disabled(record)
        if record.get('unavailable_reason') == 'owner_disabled' else bool(record.get('version')))
    return (len(records) == len(rows) and present <= records.keys()
            and all((copilot_ready(records[name]) if name == 'copilot'
                     else bool(records[name].get('version'))) for name in present)
            and all(missing_executable_reported(name, records.get(name), doctor) for name in missing))


def wait_discovery(runtime, absent):
    def current():
        body = snapshot(runtime)
        observed = runtime.observe()
        doctor = observed.get('daemon-doctor') or []
        assert not observed['jobs'], ('credential-free discovery dispatched a job', observed)
        return (body, doctor) if discovery_ready(body, absent, doctor) else None
    return runtime.wait_for('image harness discovery and declared absent executable reports', current, timeout=60)


def assert_copilot_login(record, copilot_credentials_present):
    # 容器 drain_discovery：宣告的 copilot/token 不在憑證來源、且版本命令已完成時，
    # 登入是 logged_out、signals 恰為 cli_version 與 login_status，有效期 observed+3600。
    # 來源檔存在但尚未跑過真 job 時，adapter 維持 unknown，signals 只有 cli_version。
    # owner_disabled 不進這裡，由 check_copilot_owner_disabled 另驗。
    signals = record.get('signals')
    if copilot_credentials_present:
        assert record.get('login') == 'unknown', record
        assert signals == ['cli_version'], record
        assert record.get('login_failure_valid_until_unix') is None, record
        return
    observed = record.get('observed_unix')
    until = record.get('login_failure_valid_until_unix')
    assert record.get('login') == 'logged_out', record
    assert signals == ['cli_version', 'login_status'], record
    assert type(observed) is int and type(until) is int, record
    assert until == observed + 3600, record


def check_snapshot(body, tables, versions, profiles, absent=(), doctor=None,
                   copilot_credentials_present=False):
    absent_set = absent_harnesses(absent)
    check_image_discovery(body, absent_set, doctor=doctor,
                          copilot_credentials_present=copilot_credentials_present)
    records = {row['harness']: row for row in body['discovered']}
    assert {table['harness'] for table in tables} == {'codex', 'claude', 'agy', 'pi', 'copilot'}, tables
    assert set(versions) == {'codex', 'claude', 'agy', 'pi', 'copilot'} - absent_set, versions
    assert next(table for table in tables if table['harness'] == 'copilot')['dispatch_enabled'] is False, tables
    for table in tables:
        name = table['harness']
        record = records.get(name)
        models = profiles[0]['models'] if name == 'pi' and profiles else table['models']
        if name in absent_set:
            if record is None:
                continue  # check_image_discovery required a negative doctor observation.
            assert record['cli_present'] is False, (name, record)
            assert record['version'] is None, (name, record)
            assert record['login'] in ('unknown', 'logged_out'), record
        else:
            if name == 'copilot' and record.get('unavailable_reason') == 'owner_disabled':
                assert check_copilot_owner_disabled(record), record
                assert table['dispatch_enabled'] is False, table
            else:
                assert record['cli_present'] and record['version'] == versions[name], (name, record)
                assert record['available_models'] == models, record
                if name == 'copilot':
                    assert_copilot_login(record, copilot_credentials_present)
                else:
                    # agy 沒有可用的登入狀態命令；unknown 才符合 adapter 契約。
                    expected_login = 'unknown' if name == 'agy' else 'logged_out'
                    assert record['login'] == expected_login, record
        assert record['quota_readable'] is False and record['skill_support'] == table['skill_support'], record


def execute_fixture(driver, fixture):
    if fixture.startswith('F-IMG') and fixture != 'F-IMG8':
        mounts = driver.source_mounts()
        result = driver.once(driver.release, 'python3', '/wp14b/wp14b_cases.py', 'check', fixture, mounts=mounts)
        print(result.stdout, end='', flush=True)
        if fixture == 'F-IMG1':
            preflight(driver)
            runtime = Runtime(driver, fixture)
            retire(driver, runtime, check=True)
        if fixture == 'F-IMG5':
            runtime = Runtime(driver, fixture)
            record = json.loads(driver.dock('inspect', runtime.name).stdout)[0]
            assert record['HostConfig']['Privileged'] is False, record['HostConfig']
            assert record['HostConfig']['ReadonlyRootfs'] is True
            assert record['HostConfig']['PidMode'] != 'host'
            assert record['HostConfig']['NetworkMode'] == 'none'
            retire(driver, runtime, check=True)
        if fixture in ('F-IMG2', 'F-IMG4'):
            discover_image(driver, fixture)
        return
    if fixture in ('F-CT1', 'F-CT2', 'F-CT3', 'F-ISO14'):
        live_isolation(driver, fixture)
        return
    if fixture in ('F-INIT5', 'F-C8A1', 'F-C8B1', 'F-C8B3', 'F-C8C1', 'F-C8C2',
                   'F-REL1', 'F-CT5', 'F-CT7'):
        lifecycle(driver, fixture)
        return
    runtime = Runtime(driver, fixture)
    try:
        if fixture == 'F-INIT4':
            assert driver.prod_entrypoint == ['/usr/bin/tini', '-s', '--', '/opt/thala/bin/thala-init']
            processes = json.loads(runtime.exec('python3', '/wp14b/wp14b_cases.py', 'check', 'topology').stdout)
            assert processes['tini'][0] == 1 and processes['thala-init'][1] == 1, processes
            assert processes['thala-daemon'][1] == processes['thala-init'][0] != 1, processes
        elif fixture == 'F-VOL3':
            runtime.exec('python3', '/wp14b/wp14b_cases.py', 'check', 'F-VOL3')
            volume_mismatch(driver, runtime)
        elif fixture == 'F-VOL1':
            volume_mismatch(driver, runtime)
        elif fixture in ('F-IMG8', 'F-SNAP6'):
            if fixture == 'F-IMG8':
                runtime.exec('python3', '/wp14b/wp14b_cases.py', 'check', fixture)
            config = json.loads(runtime.exec('cat', CONFIG).stdout)
            versions = json.loads(runtime.exec('cat', '/opt/thala/harness-versions.json').stdout)
            runtime.cli('refresh', '--agents', '--json')
            absent = getattr(driver, 'harness_absent', '')
            body, doctor = wait_discovery(runtime, absent)
            check_snapshot(body, config['harness_tables'], versions, config.get('api_profiles', []),
                           absent=absent, doctor=doctor)
        else:
            raise AssertionError(('unimplemented prod fixture', fixture))
    finally:
        retire(driver, runtime)


def discover_image(driver, fixture):
    runtime = Runtime(driver, fixture)
    try:
        runtime.cli('refresh', '--agents', '--json')
        absent = getattr(driver, 'harness_absent', '')
        body, doctor = wait_discovery(runtime, absent)
        config = json.loads(runtime.exec('cat', CONFIG).stdout)
        assert all(not table['dispatch_enabled'] for table in config['harness_tables']), config
        versions = json.loads(runtime.exec('cat', '/opt/thala/harness-versions.json').stdout)
        check_snapshot(body, config['harness_tables'], versions, config.get('api_profiles', []),
                       absent=absent, doctor=doctor)
    finally:
        retire(driver, runtime)


def check_image_discovery(body, absent, doctor=None, copilot_credentials_present=False):
    absent = absent_harnesses(absent)
    assert body, body
    records = {row['harness']: row for row in body['discovered']}
    assert len(records) == len(body['discovered']), ('duplicate discovery record', body)
    assert {'codex', 'claude', 'agy', 'pi', 'copilot'} - absent <= records.keys(), body
    assert records.keys() <= {'codex', 'claude', 'agy', 'pi', 'copilot'}, body
    for name in absent:
        assert missing_executable_reported(name, records.get(name), doctor), (name, body, doctor)
        assert not any(model['harness'] == name for model in body.get('available', [])), body
    for name, record in records.items():
        if name in absent:
            assert record['cli_present'] is False and record['version'] is None, record
        else:
            if name == 'copilot' and record.get('unavailable_reason') == 'owner_disabled':
                assert check_copilot_owner_disabled(record), record
            else:
                assert record.get('unavailable_reason') is None, record
                assert record['cli_present'] is True and record['version'], record
                if name == 'copilot':
                    assert_copilot_login(record, copilot_credentials_present)
                elif 'login' in record:
                    assert record['login'] in (('unknown', 'logged_out') if name == 'agy' else ('logged_out',)), record


def check_copilot_owner_disabled(record):
    return (record.get('unavailable_reason') == 'owner_disabled'
            and record.get('cli_present') is True
            and record.get('version') is None
            and record.get('available_models') == []
            and record.get('login') == 'unknown'
            and record.get('quota_readable') is False)


def live_isolation(driver, fixture):
    pools = ('planner', 'builder', 'reviewer', 'candidate_test') if fixture == 'F-ISO14' else (None,)
    for pool in pools:
        case = fixture + '-' + pool if pool else fixture
        runtime = Runtime(driver, case, workload=True)
        try:
            before = probe_ready(runtime)
            # Confirm these are existing product resources before an EACCES on
            # their parent directory can conceal a missing/wrong target path.
            runtime.exec('python3', '-c', '''import json,pathlib
config=json.loads(pathlib.Path('/etc/thala/daemon.json').read_text())
assert config['paths']['state_db']=='/state/state.db'
assert config['paths']['monitor_endpoint']=='/state/monitor.sock'
assert pathlib.Path('/state/state.db').is_file()
assert pathlib.Path('/state/monitor.sock').is_socket()
assert pathlib.Path('/releases/current').is_symlink()
assert pathlib.Path('/releases/current/thala-core').is_file()
''')
            runtime.exec('touch', '/claim/wp14/control/probe')
            before = runtime.submit()
            config = json.loads(runtime.exec('cat', CONFIG).stdout)
            home = (Path(config['paths']['candidate_test_root'])
                    / f"{before['job_id']}@{before['attempt']}" / 'home')
            report = json.loads(runtime.exec('cat', str(home / 'wp14b-probe.json')).stdout)
            data = runtime.observe()
            lease = next(row for row in data['uid_leases'] if
                         (row['job_id'], row['attempt']) == (before['job_id'], before['attempt']))
            assert report['fixture'] == fixture and report['uid'] == lease['uid'], (report, lease)
            assert lease['pool'] == 'candidate_test' and lease['released_seq'] is None, lease
            assert [lease['uid'], lease['gid']] in config['uid_pools']['candidate_test'], (lease, config['uid_pools'])
            if fixture == 'F-ISO14':
                from wp14b_probe import check_groups
                check_groups(report['status'], lease['uid'])
            driver.evidence.setdefault('live_probes', []).append({
                'fixture': fixture, 'image_id': driver.release, 'flavor': 'prod',
                'account_range': pool or 'candidate_test', 'lease': lease, 'probe': report})
            runtime.finish(before)
        except Exception as error:
            runtime.fail_with_diagnostics(error)
        finally:
            runtime.diagnostics()
            retire(driver, runtime)
    if fixture in ('F-CT1', 'F-CT2', 'F-CT3'):
        unsafe_isolation(driver, fixture)


def probe_ready(runtime):
    job = runtime.wait_for('leased isolation gate launched', runtime.launched)
    runtime.wait_marker(job, 'WP14 probe ready')
    return job


def _assert_ct_state_chmod_rejected(fixture, before, data, result, logs):
    """F-CT1/F-CT2: chmod of /state during the attempt is a diverged isolation.

    The leased probe still exits 1. M5 harvest then stores the same attempt as
    failed/sandbox/applied and withdraws accepted evidence. F-CT3 is not this path.
    """
    label = 'state DB' if fixture == 'F-CT1' else 'monitor socket'
    assert label + ' unexpectedly accessible to leased job' in (logs.get('stderr.log') or ''), logs
    assert result['acceptance'] == 'applied', data
    assert not json.loads(result['mismatch_json'] or '[]'), data
    terminal = logs.get('terminal.json')
    assert result['terminal_exit'] == 1 and isinstance(terminal, dict) and terminal.get('exit_code') == 1, data
    assert (result.get('outcome'), result.get('failure_class')) == ('failed', 'sandbox'), data
    assert 'isolation_incidents' in data and 'evidence' in data, data
    attempt = (before['job_id'], before['attempt'])
    incidents = [row for row in data['isolation_incidents']
                 if (row.get('job_id'), row.get('attempt'), row.get('phase'), row.get('kind'))
                 == (*attempt, 'agent_exited', 'diverged') and row.get('reason')]
    assert incidents, data
    assert not [row for row in data['evidence']
                if (row.get('origin_job_id'), row.get('origin_attempt')) == attempt
                and row.get('accepted') in (1, True)], data


def unsafe_isolation(driver, fixture):
    """Make the *product-created* resource unsafe; the same leased probe must go red."""
    runtime = Runtime(driver, fixture + '-unsafe', workload=True)
    try:
        before = probe_ready(runtime)
        runtime.cli('drain', '--reason', 'operator')
        if fixture == 'F-CT1':
            runtime.exec('chmod', '0755', '/state')
            runtime.exec('chmod', '0644', '/state/state.db')
        elif fixture == 'F-CT2':
            runtime.exec('chmod', '0755', '/state')
            runtime.exec('chmod', '0777', '/state/monitor.sock')
        else:
            runtime.exec('chmod', '0777', '/releases')
        runtime.exec('touch', '/claim/wp14/control/probe')
        data = runtime.wait_for('unsafe production resource rejected by probe', lambda: runtime.collected(before))
        result = next(row for row in data['job_results'] if
                      (row['job_id'], row['attempt']) == (before['job_id'], before['attempt']))
        logs = data['logs'][f"{before['job_id']}@{before['attempt']}"]
        check_gate_binding(fixture, before, logs['launch.json'])
        if fixture in ('F-CT1', 'F-CT2'):
            # /state is an isolation peer. chmod during the attempt makes
            # BeforeAgent and AgentExited diverge, so harvest records
            # Failed(Sandbox) and drops evidence. The normal run still requires EACCES.
            _assert_ct_state_chmod_rejected(fixture, before, data, result, logs)
        else:
            # F-CT3 chmod's /releases, which is outside the isolation peer set.
            # M2 §9.2: a gate that runs and exits nonzero stays Completed.
            assert result['outcome'] == 'completed' and result['acceptance'] == 'applied', data
            assert not json.loads(result['mismatch_json'] or '[]'), data
            assert result['terminal_exit'] == 1 and logs['terminal.json']['exit_code'] == 1, data
            assert 'unexpectedly accessible to leased job' in logs['stderr.log'], logs
        driver.evidence.setdefault('live_probes', []).append({
            'fixture': fixture, 'image_id': driver.release, 'flavor': 'prod',
            'counterexample': 'unsafe product-created resource', 'result': result})
    except Exception as error:
        runtime.fail_with_diagnostics(error)
    finally:
        runtime.diagnostics()
        retire(driver, runtime)


def volume_mismatch(driver, runtime):
    runtime.stop()
    fresh = runtime.name + '-empty-state'
    driver.volumes.append(fresh)
    driver.dock('volume', 'create', fresh)
    mounts = [arg.replace('src=' + runtime.volumes['state'] + ',', 'src=' + fresh + ',')
              for arg in runtime.mounts]
    result = driver.once(driver.release, '/usr/bin/env', 'THALA_RUNTIME_INSTANCE_ID=wp14b-mismatch',
                          '/opt/thala/bin/thala-daemon', '--config', CONFIG,
                          mounts=['--tmpfs', '/run/thala:rw,nosuid,nodev,mode=0755', *mounts],
                          timeout=30, check=False)
    assert result.returncode != 0, ('volume mismatch unexpectedly accepted', result.stdout)
    assert '/state' in result.stderr and '/claim' in result.stderr, result.stderr
    driver.once(driver.release, 'sh', '-ec', 'test ! -e /state/state.db',
                mounts=['--mount', f'type=volume,src={fresh},dst=/state'])


def preflight(driver):
    directory = driver.work / 'ctl'
    directory.mkdir(exist_ok=True)
    # `preflight` is outside the read-only ops whitelist, so the real hook
    # refuses unless this fixture has its own writable host audit root.
    host_root = driver.work / 'host'
    host_root.mkdir(mode=0o700, exist_ok=True)
    adapter = directory / 'docker'
    adapter.write_text('#!/bin/sh\nexec ' + shlex.quote(shutil.which('python3')) + ' '
                       + shlex.quote(str(driver.root / 'docker/tests/wp14b.py')) + ' ctl-docker "$@"\n')
    adapter.chmod(0o755)
    env = dict(driver.env, PATH=str(directory) + ':' + driver.env['PATH'],
               THALA_IMAGE=driver.release, THALA_DOCKER_NETWORK='none',
               THALA_HOST_ROOT=str(host_root),
               WP14B_DOCKER=driver.docker, WP14B_PREFIX=driver.prefix,
               WP14B_TRACE=str(directory / 'docker-trace.jsonl'))
    output = wp14.run(['bash', driver.root / 'scripts/container/thala-ctl', 'preflight'], env=env)
    assert output.stdout.splitlines()[0].startswith('OK '), output.stdout


if __name__ == '__main__':
    import sys
    action = sys.argv[1]
    if action == 'observe':
        inside_observe()
    elif action == 'check':
        inside_check(sys.argv[2])
    elif action == 'x3-probe':
        x3_probe_state()
    elif action == 'configure':
        configure(sys.argv[2])
    elif action == 'prepare':
        prepare(sys.argv[2])
    elif action == 'pause-core':
        print(pause_core(*sys.argv[2:]))
    elif action == 'snapshot':
        with sqlite3.connect('file:/state/state.db?mode=ro', uri=True) as connection:
            print(json.dumps(read_snapshot(connection)))
