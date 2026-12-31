#!/usr/bin/env python3
"""WP4b executable image fixtures. Run via wp4b.sh on an isolated CI dockerd.

Always enabled: F-IMG7, F-INIT6, F-CTL2/4/6, F-DOC7/9 gate/host halves.
WP8_READY=1: F-CTL1/5/7, F-DOC9 launch half, C9 fixed smoke to Done/intake.
No fixture inserts job/result/evidence/closure rows. SQL assertions are read-only.
Unavailable enabled prerequisites FAIL. Disabled launch halves are DEFERRED, exit 77.
"""
import json
import os
from pathlib import Path
import shutil
import subprocess
import sys
import tempfile
import shlex
import time

VOLUMES = ['thala-state', 'thala-git', 'thala-claim', 'thala-releases']
REPO = Path(__file__).resolve().parents[2]
CTL = REPO / 'scripts/container/thala-ctl'


def run(args, env=None, expected=0, data=None, timeout=150):
    result = subprocess.run(list(map(str, args)), env=env, input=data,
                            text=True, capture_output=True, timeout=timeout)
    if expected is not None:
        assert result.returncode == expected, (args, result.returncode, result.stdout, result.stderr)
    return result


def eventually(check, timeout=120):
    deadline = time.monotonic() + timeout
    last = None
    while time.monotonic() < deadline:
        try:
            value = check()
            if value:
                return value
            last = f"check returned {value!r}"
        except Exception as error:
            last = error
        time.sleep(.2)
    sys.stderr.write(f"\n[eventually timed out after {timeout}s: {last}]\n")
    raise AssertionError(('timed out', last))


class Acceptance:
    def __init__(self, release, test, directory):
        self.root = Path(directory)
        self.host = self.root / 'host'
        self.home = self.root / 'home'
        for name in ('creds', 'skills', 'config'):
            (self.host / name).mkdir(parents=True)
        self.home.mkdir()
        self.container = 'thala-wp4b-' + self.root.name
        self.network = self.container + '-net'
        self.listener = self.container + '-listener'
        self.owns_volumes = False
        self.owns_network = False
        self.env = {k: v for k, v in os.environ.items() if not k.startswith(('THALA_', 'BASH_FUNC_'))}
        self.env.update(HOME=str(self.home), DOCKER_CONFIG=str(self.home / '.docker'), GIT_CONFIG_NOSYSTEM='1', GIT_CONFIG_GLOBAL='/dev/null',
                        THALA_HOST_ROOT=str(self.host), THALA_IMAGE=release,
                        THALA_CONTAINER=self.container, THALA_HOST_ROOT_FSTYPE='ext4',
                        THALA_HOST_DISK_PATHS=str(self.root), THALA_HOST_DISK_CRITICAL_GIB='0',
                        THALA_HOST_DISK_HYSTERESIS_GIB='0', THALA_DOCKER_NETWORK=self.network)
        self.docker('info')
        self.images = {}
        for flavor, tag in [('ci-release', release), ('ci-test', test)]:
            info = json.loads(self.docker('image', 'inspect', tag).stdout)[0]
            assert info['Config']['Labels']['thala.flavor'] == flavor
            assert info['Config'].get('Healthcheck'), 'candidate image has no HEALTHCHECK'
            assert info['Config']['Healthcheck']['Interval'] == 30_000_000_000
            self.images[flavor] = info['Id']
            print('IMAGE', flavor, info['Id'], flush=True)
        self.env['THALA_IMAGE'] = self.images['ci-release']
        for volume in VOLUMES:
            assert self.docker('volume', 'inspect', volume, expected=None).returncode != 0, \
                'refusing to touch existing volume ' + volume
        self.docker('network', 'create', self.network)
        self.owns_network = True
        self.bundle = self.make_bundle()

    def docker(self, *args, **kwargs):
        return run(['docker', *args], env=self.env, **kwargs)

    def ctl(self, *args, expected=0, env=None):
        result = run(['bash', CTL, *args], env=env or self.env, expected=expected)
        assert result.stdout.splitlines()[0].split()[0] in ('OK', 'REFUSED', 'FAILED'), result
        return result.stdout

    def py(self, code, expected=0):
        return self.docker('exec', '-i', self.container, 'python3', '-', data=code, expected=expected).stdout

    def cli(self, *args, expected=0):
        return self.docker('exec', '--user', 'thala-core', self.container, 'sh', '-c',
                           'if [ -f /etc/thala/daemon.json ]; then export THALA_CONFIG=/etc/thala/daemon.json; '
                           'else export THALA_CONFIG=/opt/thala/daemon.default.json; fi; exec thala "$@"',
                           'fixture', *args, expected=expected).stdout

    def db(self, sql):
        return json.loads(self.py('import json,sqlite3\nc=sqlite3.connect("file:/state/state.db?mode=ro",uri=True)\n'
                                  'print(json.dumps(c.execute(' + repr(sql) + ').fetchall()))\n'))

    def gates(self):
        return self.db('SELECT reason, origin FROM dispatch_gates WHERE closed_seq IS NULL ORDER BY reason')

    def claim_diagnostics(self, claim):
        # Preserve the original failure even if part of the diagnostic is unavailable.
        claim_literal = "'" + claim.replace("'", "''") + "'"
        for table in ('claims', 'plans', 'derived_views', 'jobs', 'job_results', 'launch_refusals',
                      'worktrees', 'uid_leases', 'candidate_refs'):
            try:
                if table in ('job_results', 'launch_refusals', 'uid_leases'):
                    query = (f'SELECT * FROM {table} WHERE job_id IN '
                             f'(SELECT job_id FROM jobs WHERE claim_id={claim_literal})')
                else:
                    query = f'SELECT * FROM {table} WHERE claim_id={claim_literal}'
                print(table, self.db(query), file=sys.stderr)
            except Exception as error:
                print(table, error, file=sys.stderr)
        try:
            print('dispatch_gates', self.gates(), file=sys.stderr)
            print(self.py('import pathlib\nr=pathlib.Path("/claim/runtime")\n'
                          'for p in sorted(r.glob("job-*/*")):\n'
                          ' if p.name == "stdout.log":\n'
                          '  try:\n'
                          '   s=p.stat();print(p,"size",s.st_size,"uid",s.st_uid,"gid",s.st_gid,"mode",oct(s.st_mode & 0o777))\n'
                          '   with p.open("rb") as f: print(f.read(2048).decode(errors="replace"))\n'
                          '  except OSError as e: print(p,e)\n'
                          ' if p.name in ("stderr.log","wrapper.stderr.log","terminal.json"):\n'
                          '  try:\n'
                          '   with p.open("rb") as f:\n'
                          '    f.seek(0,2);f.seek(max(0,f.tell()-8192));print(p,f.read().decode(errors="replace"))\n'
                          '  except OSError as e: print(p,e)\n'), file=sys.stderr)
        except Exception as error:
            print('runtime diagnostics', error, file=sys.stderr)

    def snapshot_volumes(self):
        return sorted(self.docker('volume', 'ls', '-q').stdout.splitlines())

    def fresh(self, flavor='ci-release', label='R1'):
        self.env['THALA_IMAGE'] = self.images[flavor]
        if flavor == 'ci-test':
            self.env['THALA_CONTAINER_TEST_IMAGE'] = self.images[flavor]
        else:
            self.env.pop('THALA_CONTAINER_TEST_IMAGE', None)
        self.owns_volumes = True
        return self.ctl('up', '--fresh', '--installer-run', label)

    def clear(self):
        self.docker('rm', '-f', self.container, expected=None)
        if self.owns_volumes:
            self.docker('volume', 'rm', *VOLUMES)
            self.owns_volumes = False

    def cleanup(self):
        self.docker('rm', '-f', self.listener, expected=None)
        self.docker('rm', '-f', self.container, expected=None)
        self.docker('rm', '-f', f'{self.container}-probe-helper', expected=None)
        self.docker('volume', 'rm', '-f', f'{self.container}-disk-probe', expected=None)
        if self.owns_volumes:
            self.docker('volume', 'rm', *VOLUMES, expected=None)
        if self.owns_network:
            self.docker('network', 'rm', self.network, expected=None)

    def config(self):
        path = self.host / 'config/daemon.json'
        if not path.exists():
            path.write_text(self.docker('run', '--rm', '--network', 'none', '--entrypoint', 'cat',
                                       self.images['ci-release'], '/opt/thala/daemon.default.json').stdout)
        return path, json.loads(path.read_text())

    def reload_wait(self):
        starts = int(self.py('import json;print(json.load(open("/run/thala/init-health.json"))["daemon_starts"])'))
        self.ctl('reload')
        eventually(lambda: int(self.py('import json;print(json.load(open("/run/thala/init-health.json"))["daemon_starts"])')) > starts)
        eventually(lambda: self.cli('health', expected=None) == 'healthy\n')

    def make_bundle(self):
        source = self.root / 'repo-source'
        source.mkdir()
        def git(*args):
            return run(['git', '-C', source, *args], env=self.env).stdout.strip()
        git('init', '-q', '-b', 'main')
        (source / '.thala/gates').mkdir(parents=True)
        gate = json.loads((REPO / 'docker/tests/fixtures/wp9-gate-unit.json').read_text())
        gate.update(how_to_execute='smoke.py', required_environment='runner=worktree-exec\npackage=wp4b_smoke')
        (source / '.thala/gates/unit.json').write_text(json.dumps(gate))
        (source / 'wp4b_smoke.py').write_text('EXPECTED = "unchanged fixture"\n')
        (source / 'sentinel').write_text('unchanged fixture')
        (source / 'smoke.py').write_text('from pathlib import Path\nimport wp4b_smoke\nassert Path("sentinel").read_text() == wp4b_smoke.EXPECTED\n')
        git('add', '.')
        git('-c', 'user.name=fixture', '-c', 'user.email=fixture@example.invalid', 'commit', '-qm', 'fixture')
        # First ref intentionally differs from HEAD, exercising the bundle HEAD contract.
        git('branch', 'aaa')
        git('-c', 'user.name=fixture', '-c', 'user.email=fixture@example.invalid', 'commit', '--allow-empty', '-qm', 'HEAD')
        bundle = self.root / 'fixture.bundle'
        git('bundle', 'create', bundle, '--all')
        return bundle

    def ctl2_and_missing_volume(self):
        listed = self.ctl('--help').split('子命令：')[1].strip().split()
        expected = 'build preflight up down restart reload init-reset exec pause resume health logs sync-creds sync-skills seed-repo volume-key disk-guard doctor restore-backup exec-root replace upgrade-image rollback-image advance-target m5'.split()
        assert listed == expected
        for command in listed:
            self.ctl(command, '--help')
        self.ctl('nosuch', expected=2)
        self.ctl('exec-root', 'status', expected=3)
        self.ctl('logs', expected=4)
        self.ctl('exec', 'status', expected=4)  # Real docker exec exits 1, not 125.
        before = self.snapshot_volumes()
        self.ctl('volume-key', expected=4)
        assert self.snapshot_volumes() == before
        print('PASS F-CTL2 help/usage/refusal/real Docker exit 1; volume-key no side effects', flush=True)

    def img7(self):
        self.ctl('preflight')  # The actual bash probe must execute and exit.
        self.docker('run', '-d', '--name', self.listener, '--network', self.network,
                    '--network-alias', 'host.docker.internal', '--entrypoint', 'python3',
                    self.images['ci-release'], '-u', '-c',
                    'import socket\ns=socket.socket();s.bind(("0.0.0.0",2375));s.listen()\nprint("ready",flush=True)\n'
                    'while True:\n c,_=s.accept();c.close()')
        eventually(lambda: 'ready' in self.docker('logs', self.listener).stdout)
        self.ctl('preflight', expected=3)
        # The candidate daemon must also refuse, before touching any volume.
        path, cfg = self.config()
        cfg['docker_api_reachable_ack'] = False
        path.write_text(json.dumps(cfg))
        caps = ['--cap-add=' + cap for cap in ('DAC_OVERRIDE', 'SETUID', 'SETGID', 'CHOWN', 'FOWNER', 'KILL')]
        args = ['run', '--rm', '--network', self.network, '--read-only', '--cap-drop=ALL', *caps,
                '--security-opt', 'no-new-privileges', '--tmpfs', '/run/thala:rw,mode=0755',
                '--tmpfs', '/tmp:rw,exec,mode=1777', '-e', 'THALA_RUNTIME_INSTANCE_ID=wp4b-img7',
                '--mount', f'type=bind,src={path.parent},dst=/etc/thala,readonly',
                '--entrypoint', 'thala-daemon', self.images['ci-release'], '--config', '/etc/thala/daemon.json']
        result = self.docker(*args, expected=None)
        assert result.returncode != 0 and 'docker' in result.stderr.lower(), result
        cfg['docker_api_reachable_ack'] = True
        path.write_text(json.dumps(cfg))
        self.ctl('preflight')
        # Up must time out on genuinely unhealthy ack mode, while the daemon is running.
        env = dict(self.env, THALA_HEALTH_TIMEOUT_SECS='15')
        self.owns_volumes = True
        self.ctl('up', '--fresh', '--installer-run', 'IMG7', env=env, expected=5)
        eventually(lambda: self.docker('exec', self.container, 'test', '-S', '/state/monitor.sock', expected=None).returncode == 0)
        self.ctl('seed-repo', self.bundle)
        self.cli('health', expected=1)
        doctor = self.cli('doctor')
        assert 'docker' in doctor.lower() and ('reachable' in doctor.lower() or 'API' in doctor), doctor
        self.clear()
        self.docker('rm', '-f', self.listener)
        path.unlink()
        print('PASS F-IMG7 preflight + daemon refusal + ack doctor + health=1; F-CTL2 timeout=5', flush=True)

    def startup_seed_and_resume(self):
        self.fresh()
        assert not (self.host / 'config/daemon.json').exists()
        # The real daemon owns its private snapshot. Core must read it through
        # monitor Doctor, without changing the file's access permissions.
        doctor_stat = 'import json,os,stat; s=os.stat("/state/daemon-doctor.json"); print(json.dumps([s.st_uid,s.st_gid,stat.S_IMODE(s.st_mode)]))'
        before = json.loads(self.py(doctor_stat))
        assert before == [0, 0, 0o640], before
        self.docker('exec', '--user', 'thala-core', self.container,
                    'test', '-r', '/state/daemon-doctor.json', expected=1)
        self.ctl('exec', 'health')  # Image default fallback, including down/admin paths.
        assert json.loads(self.py(doctor_stat)) == before
        self.ctl('exec', 'admin', 'claims')
        self.ctl('seed-repo', self.bundle)
        self.ctl('exec-root', 'admin', 'init-layout', '--repair')
        self.reload_wait()
        ownership = json.loads(self.py('import json,os\np="/git/repo/.git"\nprint(json.dumps([os.stat(p).st_uid,os.stat(p+"/config").st_uid]))'))
        assert ownership == [23003, 23003], ownership
        assert self.docker('exec', self.container, 'test', '-d', '/git/fixture', expected=None).returncode != 0
        self.ctl('seed-repo', self.bundle, '--if-same')
        # A mismatching existing HEAD must not be accepted because it equals bundle's first ref.
        self.docker('exec', '--user', 'thala-core', self.container, 'git', '-C', '/git/repo', 'checkout', 'aaa')
        self.ctl('seed-repo', self.bundle, '--if-same', expected=3)
        self.docker('exec', '--user', 'thala-core', self.container, 'git', '-C', '/git/repo', 'checkout', 'main')
        key = self.ctl('volume-key')
        before = self.snapshot_volumes()
        self.ctl('up', '--resume-fresh', '--installer-run', 'R2', expected=3)
        self.ctl('up', '--resume-fresh', '--installer-run', 'R1', '--expect-volume-key', 'wrong', expected=3)
        assert before == self.snapshot_volumes()
        self.docker('rm', '-f', self.container)
        self.ctl('up', '--resume-fresh', '--installer-run', 'R1')
        assert self.ctl('volume-key') == key
        self.ctl('down')  # Real stop writes a name to stdout; verdict must still be first.
        self.ctl('up', '--resume-fresh', '--installer-run', 'R1')
        print('PASS F-CTL4 real up/seed/reload/ownership/resume + F-CTL2 stop stdout', flush=True)

    def health_and_mounts(self):
        healthcheck = json.loads(self.docker('inspect', self.container).stdout)[0]['Config']['Healthcheck']['Test'][-1]
        original = self.py('import base64,pathlib,json\np=pathlib.Path("/run/thala/init-health.json")\nprint(base64.b64encode(p.read_bytes()).decode())').strip()
        self.py('import json,pathlib\np=pathlib.Path("/run/thala/init-health.json");d=json.loads(p.read_text());d["state"]="restarts_exhausted";p.write_text(json.dumps(d))')
        self.cli('health', expected=1)
        self.docker('exec', self.container, 'sh', '-c', healthcheck, expected=1)
        self.py('import base64,pathlib\npathlib.Path("/run/thala/init-health.json").write_bytes(base64.b64decode(' + repr(original) + '))')
        self.py('import pathlib,os,time\np=pathlib.Path("/run/thala/instance-id");os.utime(p,(time.time()-121,time.time()-121));pathlib.Path("/state/daemon-ready.json").rename("/state/ready-held")')
        try:
            self.cli('health', expected=1)
        finally:
            self.py('import pathlib,os\npathlib.Path("/state/ready-held").rename("/state/daemon-ready.json");os.utime("/run/thala/instance-id",None)')
        self.cli('drain', '--reason', 'operator')
        self.cli('health', expected=2)
        self.docker('exec', self.container, 'sh', '-c', healthcheck)  # degraded maps to Docker healthy
        self.cli('drain', '--reopen')
        self.cli('health')
        (self.host / 'skills/gen-1').mkdir()
        (self.host / 'skills/gen-1/file').write_text('generation')
        (self.host / 'skills/gen-1/.complete').write_text('ok\n')
        (self.host / 'skills/current').symlink_to('gen-1')
        for command in ['echo changed > /skills/current/file', 'rm /skills/current', 'echo changed > /skills/gen-1/file']:
            result = self.docker('exec', self.container, 'sh', '-c', command, expected=None)
            assert result.returncode != 0, command
        assert (self.host / 'skills/gen-1/file').read_text() == 'generation'
        assert (self.host / 'skills/current').is_symlink()
        (self.host / 'skills/current').unlink()
        shutil.rmtree(self.host / 'skills/gen-1')
        print('PASS F-INIT6 health 0/1/2 + actual HEALTHCHECK mapping + read-only skills bind', flush=True)

    def credentials(self):
        source = self.root / 'credential-source/claude'
        source.mkdir(parents=True)
        env = dict(self.env, THALA_CREDENTIAL_SOURCE=str(source.parent))
        parent = self.host / 'creds'
        inode = parent.stat().st_ino
        seed_quota = (
            'import json,sqlite3,time,hashlib\n'
            'c=sqlite3.connect("/state/state.db")\n'
            'rows=c.execute("SELECT count(*) FROM snapshots WHERE kind=\'quota\' AND json_extract(body_json, \'$.quota.agent_model.harness\')=\'claude\'").fetchone()[0]\n'
            'if rows == 0:\n'
            '    now = int(time.time())\n'
            '    quota = {\n'
            '        "subscription": "claude",\n'
            '        "agent_model": {"harness": "claude", "model": "claude-haiku-5-5"},\n'
            '        "weekly_remaining_pct": None,\n'
            '        "five_hour_exhausted": False,\n'
            '        "rate_limited_retry_after_secs": None,\n'
            '        "credential_ok": False,\n'
            '        "cli_present": True,\n'
            '        "observed_unix": now,\n'
            '        "valid_until_unix": now + 3600,\n'
            '        "weekly_reset_unix": None,\n'
            '        "five_hour_reset_unix": None,\n'
            '        "weekly_observed_unix": None,\n'
            '        "five_hour_observed_unix": None\n'
            '    }\n'
            '    body = {"quota": quota}\n'
            '    body_json = json.dumps(body, separators=(",", ":"))\n'
            '    body_digest = hashlib.sha256(body_json.encode()).hexdigest()\n'
            '    seq = c.execute("SELECT coalesce(max(observed_seq), 0) + 1 FROM snapshots").fetchone()[0]\n'
            '    id_input = json.dumps(["quota", seq, body], separators=(",", ":"))\n'
            '    snapshot_id = hashlib.sha256(id_input.encode()).hexdigest()\n'
            '    c.execute("INSERT INTO snapshots(snapshot_id, kind, observed_seq, freshness_class, body_json, body_digest) VALUES (?, \'quota\', ?, \'resource_race\', ?, ?)", (snapshot_id, seq, body_json, body_digest))\n'
            '    c.commit()\n'
        )
        self.docker('exec', '-i', '-u', '0', self.container, 'python3', '-', data=seed_quota)

        def check_code(data_code):
            result = self.docker('exec', '-i', '-u', '0', self.container, 'python3', '-', data=data_code, expected=None)
            assert result.returncode == 0, f"code execution failed (exit {result.returncode}):\nSTDOUT:\n{result.stdout}\nSTDERR:\n{result.stderr}"
            return True

        for nonce in ['first', 'updated']:
            (source / '.credentials.json').write_text(json.dumps({'fixture': nonce}))
            self.ctl('sync-creds', '--harness', 'claude', env=env)
            code = ('import pathlib,json,sqlite3\n'
                    'assert json.loads(pathlib.Path("/run/thala/cred/.claude/.credentials.json").read_text())["fixture"]==' + repr(nonce) + '\n'
                    'c=sqlite3.connect("file:/state/state.db?mode=ro",uri=True)\n'
                    'rows=c.execute("SELECT body_json FROM snapshots WHERE kind=\'quota\' ORDER BY observed_seq DESC").fetchall()\n'
                    'record=next(json.loads(r[0])["quota"] for r in rows if json.loads(r[0])["quota"]["agent_model"]["harness"]=="claude")\n'
                    'assert record["credential_ok"]\n')
            eventually(lambda: check_code(code), timeout=45)
        self.ctl('sync-creds', '--remove', 'claude', env=env)
        code = ('import pathlib,json,sqlite3\nassert not pathlib.Path("/run/thala/cred/.claude/.credentials.json").exists()\n'
                'c=sqlite3.connect("file:/state/state.db?mode=ro",uri=True)\n'
                'rows=c.execute("SELECT body_json FROM snapshots WHERE kind=\'quota\' ORDER BY observed_seq DESC").fetchall()\n'
                'record=next(json.loads(r[0])["quota"] for r in rows if json.loads(r[0])["quota"]["agent_model"]["harness"]=="claude")\n'
                'assert not record["credential_ok"]\n')
        eventually(lambda: check_code(code), timeout=45)
        assert parent.stat().st_ino == inode
        # Counterexample: replacing the mounted parent pins the container to the old inode.
        old = self.host / 'creds-old'
        parent.rename(old)
        parent.mkdir()
        (parent / 'canary').write_text('new inode')
        assert parent.stat().st_ino != inode
        self.docker('exec', self.container, 'test', '-e', '/run/thala-cred-src/canary', expected=1)
        shutil.rmtree(parent)
        old.rename(parent)
        assert parent.stat().st_ino == inode
        print('PASS F-CTL6 update/removal -> credential cache/snapshot within polling; stable inode/counterexample', flush=True)

    def doctor_and_disk(self):
        output = self.ctl('doctor')
        assert 'TYPE' in output and 'avail=' in output and 'path=' in output
        self.cli('drain', '--reason', 'upgrade')
        low = dict(self.env, THALA_HOST_DISK_CRITICAL_GIB='1000000')
        self.ctl('disk-guard', env=low, expected=3)
        assert ['host_disk_low', 'host-disk'] in self.gates(), self.gates()
        self.ctl('up', '--fresh', env=low, expected=3)
        self.ctl('disk-guard')
        gates = self.gates()
        assert all(row[0] != 'host_disk_low' for row in gates) and ['drain', 'upgrade'] in gates, gates
        self.cli('drain', '--reopen')
        print('PASS F-DOC7 host complement; F-DOC9 actual HostDiskLow gate open/close preserves upgrade Drain', flush=True)

    def prepare_smoke(self, held=False):
        # Read-only fixture workload: planner, empty commit candidate, gate, review, local merge.
        # Final approval remains the normal CLI authority (no direct closure writes).
        plan = json.loads((REPO / 'docker/tests/fixtures/wp9-plan.json').read_text())
        # Preserve candidate-ref creation and branch cleanup from the source plan.
        # The built-in smoke permits one workspace: without the ref, cleanup must
        # retain the builder's output and review can never acquire that workspace.
        plan.update(id='installer-smoke-plan', claim='smoke-fixed')
        plan['stages'] = [stage for stage in plan['stages'] if stage['id'] != 'integration-gate']
        plan['gate_pins'] = [pin for pin in plan['gate_pins'] if pin['gate'] != 'integration']
        plan['acceptance_mapping'].pop('AC-3')
        scenario = {'paid_call': False, 'login_status': 'Logged in', 'claude_login_status': '{"loggedIn":true}',
                    'harness_from_executable': True, 'claude_assistant_identity': True,
                    'skill_usage_reported': True, 'used_skills': [],
                    'codex_quota_output': 'available', 'claude_quota_output': 'available',
                    'codex_rollout_models': ['gpt-6-luna'], 'codex_thread_id': 'wp4b-smoke',
                    'launch_sequence_state': '/claim/wp4b/fake/sequence',
                    'launch_sequence': [
                        {'status': 'success', 'payload': plan},
                        {'status': 'success', 'model': 'gpt-6-luna', 'payload': {},
                         'git_actions': [['commit', '--allow-empty', '-m', 'verify-only smoke']]},
                        {'status': 'success', 'model': 'claude-haiku-5-5', 'payload': {'findings': []}, 'git_actions': []}]}
        if held:
            scenario['launch_sequence'][1]['sleep_ms'] = 60000
        # Use a marker after clone/layout, then configure fake-only wrappers. Production code
        # still uses its normal environment whitelist and installed fake harness binary.
        path, cfg = self.config()
        # M4 容器回歸沿用 M4 的派工語意。M5 的預設設定在 codex 驗收（m5-owner-69）登記前會關掉 codex 派工，
        # 容器部署還會啟用 reviewer tier 規則（m5-owner-63）；這兩項由 M5 套件（m5_codex_rc、m5_tier_selection）另外測。
        # M4 fixture 以 codex fake 當 planner，所以這裡改回 M4 相容的 Disabled，並開啟 codex 派工。
        cfg['reviewer_tier_rule'] = 'disabled'
        for table in cfg.get('harness_tables', []):
            if table['harness'] == 'codex':
                table['dispatch_enabled'] = True
        cfg.update(repo_id='installer-smoke', tick_interval_ms=100, discovery_interval_secs=1,
                   credential_poll_secs=1, skill_scan_interval_secs=1, retention_secs=0)
        # Keep the stable skills bind valid after F-INIT6 removed its generation.
        skills = self.host / 'skills'
        generation = skills / 'gen-smoke'
        generation.mkdir(exist_ok=True)
        (generation / '.complete').write_text('ok\n')
        (skills / 'current').unlink(missing_ok=True)
        (skills / 'current').symlink_to(generation.name)
        for harness in ('codex', 'claude', 'agy'):
            cfg['harness_executables'][harness] = '/claim/wp4b/' + harness
        path.write_text(json.dumps(cfg))
        self.py('import pathlib,json,os\nr=pathlib.Path("/claim/wp4b");r.mkdir(exist_ok=True);r.chmod(0o755)\n'
                '(r/"fake").mkdir(exist_ok=True);(r/"fake").chmod(0o1777)\n'
                '(r/"fake/sequence").write_text("0");(r/"fake/sequence").chmod(0o666)\n'
                '(r/"scenario.json").write_text(' + repr(json.dumps(scenario)) + ');(r/"scenario.json").chmod(0o444)\n'
                'for name in ("codex","claude","agy"):\n'
                ' p=r/name;p.write_text("#!/bin/sh\\nexport THALA_FAKE_DEBUG=1\\nexport THALA_FAKE_SCENARIO=/claim/wp4b/scenario.json\\nexec /opt/harness/bin/"+name+" \\\"$@\\\"\\n");p.chmod(0o555)\n')
        for harness, file in [('codex', 'auth.json'), ('claude', '.credentials.json')]:
            destination = self.host / 'creds' / harness
            destination.mkdir(exist_ok=True)
            (destination / file).write_text('{"fixture":true}')
        # Startup resolves harness executables from the process environment, replacing
        # harness_executables in the config. Give thala-init the shim paths at container
        # creation so both discovery and launches use the scenario-aware fake binaries.
        self.docker('stop', '-t', '60', self.container)
        self.docker('rm', self.container)
        args = ['run', '-d', '--name', self.container, '--network', self.network,
                '--read-only', '--cap-drop=ALL', '--security-opt', 'no-new-privileges',
                '--tmpfs', '/run/thala:rw,mode=0755', '--tmpfs', '/tmp:rw,exec,mode=1777',
                '-e', 'THALA_CONFIG=/etc/thala/daemon.json',
                '--label', 'thala.installer-run=R1']
        args += ['--cap-add=' + cap for cap in ('DAC_OVERRIDE', 'SETUID', 'SETGID', 'CHOWN', 'FOWNER', 'KILL')]
        for harness in ('codex', 'claude', 'agy'):
            args += ['-e', 'THALA_' + harness.upper() + '_BIN=/claim/wp4b/' + harness]
        for name in VOLUMES:
            args += ['--mount', 'type=volume,src=' + name + ',dst=/' + name.removeprefix('thala-')]
        for source, target in [('config', '/etc/thala'), ('creds', '/run/thala-cred-src'), ('skills', '/skills')]:
            args += ['--mount', f'type=bind,src={self.host / source},dst={target},readonly']
        args += [self.env['THALA_IMAGE']]
        self.docker(*args)
        eventually(lambda: self.cli('health', expected=None) == 'healthy\n')

    def submit_smoke(self):
        # Health does not imply that discovery has finished. F-CTL6 removed the
        # Claude credential earlier; require the new generation and both free
        # login observations before dispatching the independent review workload.
        self.py('from pathlib import Path\n'
                'for source, cached in [("codex/auth.json", ".codex/auth.json"), '
                '("claude/.credentials.json", ".claude/.credentials.json")]:\n'
                ' a=Path("/run/thala-cred-src")/source;b=Path("/run/thala/cred")/cached\n'
                ' assert a.is_file() and b.is_file() and a.read_bytes()==b.read_bytes(), source\n')
        def credentials_ready():
            rows = self.db("SELECT body_json FROM snapshots WHERE kind='quota' ORDER BY observed_seq DESC")
            latest = {}
            for (body,) in rows:
                quota = json.loads(body)['quota']
                latest.setdefault(quota['agent_model']['harness'], quota)
            return all(latest.get(name, {}).get('credential_ok')
                       and latest[name]['cli_present'] for name in ('codex', 'claude'))
        eventually(credentials_ready, timeout=45)
        self.ctl('exec', 'submit', '--smoke', '--claim-id', 'smoke-fixed')

    def smoke_done(self):
        self.prepare_smoke()
        before_tree = self.docker('exec', '--user', 'thala-core', self.container,
                                  'git', '-C', '/git/repo', 'rev-parse', 'main^{tree}').stdout
        self.submit_smoke()
        approved = False
        def done():
            nonlocal approved
            rows = self.db("SELECT closure_kind FROM claims WHERE claim_id='smoke-fixed'")
            if rows and rows[0][0]:
                assert rows == [['done']], rows
                return True
            view = self.db("SELECT view_json FROM derived_views WHERE claim_id='smoke-fixed'")
            if view and not approved:
                for index, question in enumerate(json.loads(view[0][0])['questions']):
                    if isinstance(question, dict) and 'final_approval' in question:
                        self.py('from pathlib import Path\nPath("/tmp/approve.json").write_text(\'"approve"\')')
                        self.cli('decide', '--claim', 'smoke-fixed', '--question', str(index), '--answer', '/tmp/approve.json')
                        approved = True
            return False
        try:
            eventually(done, timeout=180)
        except Exception:
            self.claim_diagnostics('smoke-fixed')
            raise
        assert approved, 'the normal final approval authority must be exercised'
        assert ['intake_closed', 'installer'] in self.gates() or any(row[0] == 'intake_closed' for row in self.gates())
        assert self.db("SELECT count(*) FROM claims") == [[1]]
        assert self.db("SELECT count(*) FROM jobs WHERE agent_harness='pi'") == [[0]]
        # One workspace means the completed builder must be preserved and
        # reclaimed before the independently selected reviewer is dispatched.
        assert self.db("SELECT count(*) FROM candidate_refs r JOIN candidates c "
                       "ON c.candidate_id=r.candidate_id JOIN jobs j "
                       "ON j.job_id=c.accepted_job_id AND j.attempt=c.accepted_attempt "
                       "WHERE j.claim_id='smoke-fixed' AND j.stage_id='build'") == [[1]]
        assert self.db("SELECT count(*) FROM worktrees w JOIN jobs b "
                       "ON b.job_id=w.job_id AND b.attempt=w.attempt JOIN jobs r "
                       "ON r.claim_id=b.claim_id AND r.stage_id='review' "
                       "WHERE b.claim_id='smoke-fixed' AND b.stage_id='build' "
                       "AND w.deleted_seq < r.created_seq "
                       "AND (b.agent_harness != r.agent_harness OR b.agent_model != r.agent_model)") == [[1]]
        after_tree = self.docker('exec', '--user', 'thala-core', self.container,
                                 'git', '-C', '/git/repo', 'rev-parse', 'main^{tree}').stdout
        assert before_tree == after_tree, 'verify-only smoke modified repository content'
        self.ctl('exec', 'intake', 'open')
        assert not any(row[0] == 'intake_closed' for row in self.gates())
        print('PASS C9 fixed smoke submitted -> fake harness -> Done -> intake open (same tree)', flush=True)


    def unlabeled_refusals(self):
        env = dict(self.env, THALA_IMAGE=self.images['ci-test'])
        self.ctl('up', '--fresh', env=env, expected=3)
        env = dict(self.env, THALA_HOST_ROOT_FSTYPE='9p')
        self.ctl('up', '--fresh', env=env, expected=3)
        self.owns_volumes = True
        for name in VOLUMES:
            self.docker('volume', 'create', name)
        before = self.snapshot_volumes()
        self.ctl('up', '--resume-fresh', '--installer-run', 'R1', expected=3)
        assert self.snapshot_volumes() == before
        self.clear()
        print('PASS F-CTL4 unlabeled/ci-test/9p refusals do not create or delete volumes', flush=True)

    def disk_tmpfs(self):
        # Bounded tmpfs volume managed by docker daemon (no host root required).
        vol_name = f'{self.container}-disk-probe'
        helper = f'{self.container}-probe-helper'
        self.docker('volume', 'create', '--driver', 'local',
                    '--opt', 'type=tmpfs', '--opt', 'device=tmpfs',
                    '--opt', 'o=size=1400m,mode=1777', vol_name)
        try:
            self.docker('run', '-d', '--name', helper, '--entrypoint', 'sleep',
                        '-v', f'{vol_name}:/probe', self.images['ci-release'], '3600')
            info = json.loads(self.docker('volume', 'inspect', vol_name).stdout)[0]
            path = Path(info['Mountpoint'])
            env = dict(self.env, THALA_HOST_DISK_PATHS=str(path),
                       THALA_HOST_DISK_CRITICAL_GIB='1', THALA_HOST_DISK_HYSTERESIS_GIB='0.2')
            self.cli('drain', '--reason', 'upgrade')
            self.docker('exec', helper, 'python3', '-c',
                        'with open("/probe/fill", "wb") as f:\n'
                        '    chunk = b"x" * (1024 * 1024)\n'
                        '    for _ in range(450):\n'
                        '        f.write(chunk)\n')
            self.ctl('disk-guard', env=env, expected=3)
            env_vol = dict(env, THALA_HOST_DISK_PATHS=vol_name)
            self.ctl('disk-guard', env=env_vol, expected=3)
            assert ['host_disk_low', 'host-disk'] in self.gates()
            self.ctl('up', '--fresh', env=env, expected=3)
            self.docker('exec', helper, 'rm', '-f', '/probe/fill')
            self.ctl('disk-guard', env=env_vol)
            self.ctl('disk-guard', env=env)
            assert ['drain', 'upgrade'] in self.gates()
            assert not any(row[0] == 'host_disk_low' for row in self.gates())
            self.cli('drain', '--reopen')
        finally:
            self.docker('rm', '-f', helper, expected=None)
            self.docker('volume', 'rm', '-f', vol_name, expected=None)
        print('PASS F-DOC9 actual bounded tmpfs threshold + decimal hysteresis + gate ownership', flush=True)

    def doctor_volume(self):
        # WP13 owns container watermarks and critical_pauses_launch. This is a
        # runnable test body, enabled separately from the WP4b host complement.
        self.new_smoke_runtime(held=True)
        path, cfg = self.config()
        original = dict(cfg['disk'])
        cfg['disk'].update(warn_bytes=2**61, critical_bytes=2**60, critical_pauses_launch=False)
        path.write_text(json.dumps(cfg))
        self.reload_wait()
        eventually(lambda: 'disk_critical' in self.cli('doctor').lower())
        assert not any(row[0] == 'disk_critical' for row in self.gates())
        output = self.ctl('doctor')
        assert 'disk' in output.lower() and 'avail=' in output and 'TYPE' in output
        assert all(name in output for name in ('state', 'git', 'claim', 'releases')), output
        if os.environ.get('WP8_READY') == '1':
            self.submit_smoke()
            eventually(lambda: self.db("SELECT count(*) FROM jobs WHERE stage_id='build' AND state='launched'") == [[1]])
            assert not any(row[0] == 'disk_critical' for row in self.gates())
        cfg['disk'] = original
        path.write_text(json.dumps(cfg))
        print('PASS F-DOC7 WP13 volume watermarks/critical_pauses_launch=false', flush=True)

    def new_smoke_runtime(self, flavor='ci-release', held=False):
        self.clear()
        (self.host / 'config/daemon.json').unlink(missing_ok=True)
        self.fresh(flavor)
        self.ctl('seed-repo', self.bundle)
        self.prepare_smoke(held=held)

    def raw_daemon(self, pause):
        # Test hooks are deliberately not passed through thala-init's production env
        # whitelist. Use ci-test's real daemon entry for the two launch cut points.
        self.docker('stop', '-t', '60', self.container)
        self.docker('rm', self.container)
        args = ['run', '-d', '--name', self.container, '--network', self.network,
                '--read-only', '--cap-drop=ALL', '--security-opt', 'no-new-privileges',
                '--tmpfs', '/run/thala:rw,mode=0755', '--tmpfs', '/tmp:rw,exec,mode=1777',
                '-e', 'THALA_CONFIG=/etc/thala/daemon.json', '-e', 'THALA_RUNTIME_INSTANCE_ID=wp4b-race',
                '-e', 'THALA_TEST_PAUSE_AT=' + pause, '-e', 'THALA_TEST_PAUSE_DIR=/claim/wp4b/pause',
                '--label', 'thala.installer-run=R1']
        args += ['--cap-add=' + cap for cap in ('DAC_OVERRIDE', 'SETUID', 'SETGID', 'CHOWN', 'FOWNER', 'KILL')]
        for harness in ('codex', 'claude', 'agy'):
            args += ['-e', 'THALA_' + harness.upper() + '_BIN=/claim/wp4b/' + harness]
        for name in VOLUMES:
            args += ['--mount', 'type=volume,src=' + name + ',dst=/' + name.removeprefix('thala-')]
        for source, target in [('config', '/etc/thala'), ('creds', '/run/thala-cred-src'), ('skills', '/skills')]:
            args += ['--mount', f'type=bind,src={self.host / source},dst={target},readonly']
        args += ['--entrypoint', 'thala-daemon', self.images['ci-test']]
        self.docker(*args)
        eventually(lambda: self.docker('exec', self.container, 'test', '-S', '/state/monitor.sock', expected=None).returncode == 0)

    def paused(self, point):
        eventually(lambda: self.docker('exec', self.container, 'test', '-f', '/claim/wp4b/pause/' + point + '.paused', expected=None).returncode == 0)

    def release_pause(self, point):
        self.docker('exec', self.container, 'touch', '/claim/wp4b/pause/' + point + '.release')

    def down_shim(self, point, fail_stop=False):
        # Interpose only the host Docker call; the underlying daemon, drain CLI,
        # launch precheck, begin_launch transaction and jobs are all the candidate.
        directory = self.root / ('shim-' + point + str(time.monotonic_ns()))
        directory.mkdir()
        real = shutil.which('docker')
        assert real
        script = directory / 'docker'
        script.write_text('#!/usr/bin/env bash\nset -u\n'
            'real=' + shlex.quote(real) + '\npoint=' + shlex.quote(point) + '\nroot=' + shlex.quote(str(directory)) + '\n'
            'if [[ "$1" == stop ]]; then\n'
            + ('  echo "injected stop failure" >&2; exit 1\n' if fail_stop else '')
            + '  if [[ "$point" == before-stop ]]; then : > "$root/paused"; while [[ ! -e "$root/release" ]]; do sleep .01; done; fi\nfi\n'
            '"$real" "$@"; status=$?\n'
            'if [[ "$point" == after-gate && "$*" == *"thala drain --reason down"* ]]; then\n'
            '  : > "$root/paused"; while [[ ! -e "$root/release" ]]; do sleep .01; done\nfi\nexit "$status"\n')
        script.chmod(0o755)
        env = dict(self.env, PATH=str(directory) + ':' + self.env['PATH'])
        return directory, env

    def launch_cases(self):
        # F-CTL1: actual live builder; refusal restores only origin=down.
        self.new_smoke_runtime(held=True)
        self.submit_smoke()
        eventually(lambda: self.db("SELECT count(*) FROM jobs WHERE stage_id='build' AND state='launched'") == [[1]])
        self.ctl('down', expected=3)
        assert ['drain', 'down'] not in self.gates()
        assert self.docker('inspect', '--format', '{{.State.Running}}', self.container).stdout.strip() == 'true'
        self.cli('drain', '--reason', 'upgrade')
        self.ctl('down', expected=3)
        assert ['drain', 'upgrade'] in self.gates()
        out = self.ctl('down', '--crash')
        assert 'C8-C' in out.splitlines()[0]
        assert self.docker('inspect', '--format', '{{.State.Running}}', self.container).stdout.strip() == 'false'
        print('PASS F-CTL1 actual active job/refusal/upgrade gate/crash', flush=True)

        # F-CTL5(a)(b) and F-CTL7(a): the existing crash point is after the
        # daemon's gate precheck and initial may_launch precheck. Its later
        # refreshed launch_recheck does not read dispatch_gates; reverting the
        # begin_launch transaction's gate read therefore makes this case fail.
        # No forged Ready/results are inserted: Core dispatches the planning job.
        for point in ('after-gate', 'before-stop'):
            self.new_smoke_runtime('ci-test')
            self.raw_daemon('launch_after_skills_materialized')
            self.submit_smoke()
            self.paused('launch_after_skills_materialized')
            before = self.db('SELECT job_id,attempt FROM jobs ORDER BY job_id,attempt')
            assert len(before) == 1
            pending = self.db('SELECT launch_pending_seq,state FROM jobs')
            assert pending == [[None, 'ready']], pending
            directory, env = self.down_shim(point)
            child = subprocess.Popen(['bash', str(CTL), 'down'], env=env, text=True,
                                     stdout=subprocess.PIPE, stderr=subprocess.PIPE)
            try:
                eventually(lambda: (directory / 'paused').exists(), timeout=15)
                assert ['drain', 'down'] in self.gates()
                leases = self.db('SELECT count(*) FROM uid_leases')
                self.release_pause('launch_after_skills_materialized')
                # Allow several real launch cycles while down is held by the host shim.
                time.sleep(1)
                assert self.db('SELECT launch_pending_seq,state FROM jobs') == [[None, 'ready']]
                assert self.db('SELECT count(*) FROM uid_leases') == leases
                assert self.db("SELECT count(*) FROM jobs WHERE state='launched'") == [[0]]
                (directory / 'release').touch()
                stdout, stderr = child.communicate(timeout=80)
                assert child.returncode == 0 and stdout.startswith('OK'), (stdout, stderr)
            finally:
                (directory / 'release').touch()
                if child.poll() is None:
                    child.kill(); child.communicate()
            # A new container runtime closes the down gate; Ready is then dispatched.
            old = 'wp4b-race'
            self.docker('rm', self.container)
            self.ctl('up', '--resume-fresh', '--installer-run', 'R1')
            eventually(lambda: ['drain', 'down'] not in self.gates())
            current = self.db('SELECT runtime_instance_id FROM runtime_instances ORDER BY created_seq DESC LIMIT 1')
            assert current != [[old]], current
            eventually(lambda: self.db("SELECT count(*) FROM jobs WHERE state IN ('launched','terminal')") != [[0]])
            print('PASS F-CTL5 ' + point + ' / F-CTL7(a) begin_launch rejects stale precheck; new runtime resumes Ready', flush=True)

        # F-CTL7(b): launch_pending is committed before spawn; drain counts it.
        self.new_smoke_runtime('ci-test')
        self.raw_daemon('launch_after_launch_pending_recorded')
        self.submit_smoke()
        self.paused('launch_after_launch_pending_recorded')
        assert self.db('SELECT count(*) FROM jobs WHERE launch_pending_seq IS NOT NULL') == [[1]]
        job, attempt = self.db('SELECT job_id,attempt FROM jobs WHERE launch_pending_seq IS NOT NULL')[0]
        self.ctl('down', expected=3)
        assert ['drain', 'down'] not in self.gates()
        self.release_pause('launch_after_launch_pending_recorded')
        eventually(lambda: self.db(f"SELECT terminal_collected FROM jobs WHERE job_id='{job}' AND attempt={attempt}") == [[1]])
        assert self.db(f"SELECT outcome FROM job_results WHERE job_id='{job}' AND attempt={attempt}") == [['completed']]
        print('PASS F-CTL7(b) pending counted active, refusal restores gate, collected exactly once', flush=True)

        # F-CTL5 stop error restores a gate opened by this call; same-runtime
        # daemon reload leaves an existing down gate in place.
        self.new_smoke_runtime(held=True)
        directory, env = self.down_shim('none', fail_stop=True)
        self.ctl('down', env=env, expected=4)
        assert ['drain', 'down'] not in self.gates()
        self.submit_smoke()
        eventually(lambda: self.db("SELECT count(*) FROM jobs WHERE stage_id='build' AND state='launched'") == [[1]])
        self.cli('drain', '--reason', 'down')
        instance = self.db('SELECT runtime_instance_id FROM runtime_instances ORDER BY created_seq DESC LIMIT 1')
        starts = int(self.py('import json;print(json.load(open("/run/thala/init-health.json"))["daemon_starts"])'))
        self.ctl('init-reset')
        eventually(lambda: int(self.py('import json;print(json.load(open("/run/thala/init-health.json"))["daemon_starts"])')) > starts)
        assert self.db('SELECT runtime_instance_id FROM runtime_instances ORDER BY created_seq DESC LIMIT 1') == instance
        assert ['drain', 'down'] in self.gates()
        self.cli('drain', '--reopen', '--reason', 'down')
        assert self.db("SELECT count(*) FROM jobs WHERE stage_id='build' AND state='launched'") == [[1]]
        print('PASS F-CTL5 stop failure recovery + same-runtime init-reset preserves down gate', flush=True)

        # F-DOC9 launch half: HostDiskLow holds Ready, then only its own gate reopens.
        self.new_smoke_runtime()
        low = dict(self.env, THALA_HOST_DISK_CRITICAL_GIB='1000000')
        self.ctl('disk-guard', env=low, expected=3)
        self.submit_smoke()
        time.sleep(1)
        assert self.db('SELECT count(*) FROM jobs') == [[0]], 'gate must prevent dispatch'
        self.ctl('disk-guard')
        eventually(lambda: self.db('SELECT count(*) FROM jobs') != [[0]])
        print('PASS F-DOC9 launch held and resumed after HostDiskLow closes', flush=True)


def main():
    if len(sys.argv) != 3:
        raise SystemExit('usage: wp4b-container.py CI_RELEASE_IMAGE CI_TEST_IMAGE')
    with tempfile.TemporaryDirectory(prefix='wp4b-') as directory:
        suite = None
        try:
            suite = Acceptance.__new__(Acceptance)
            suite.__init__(sys.argv[1], sys.argv[2], directory)
            deferred = False
            suite.ctl2_and_missing_volume()
            suite.unlabeled_refusals()
            suite.img7()
            suite.startup_seed_and_resume()
            suite.health_and_mounts()
            suite.credentials()
            suite.doctor_and_disk()
            suite.disk_tmpfs()
            if os.environ.get('WP8_READY') == '1':
                suite.smoke_done()
                suite.launch_cases()
            else:
                for name in ('F-CTL1', 'F-CTL5', 'F-CTL7', 'F-DOC9 launch', 'C9 smoke Done'):
                    print('DEFERRED', name, 'requires WP8_READY=1; not accepted', flush=True)
                deferred = True
            if os.environ.get('WP13_READY') == '1':
                suite.doctor_volume()
            else:
                print('DEFERRED F-DOC7 volume/critical_pauses_launch=false requires WP13_READY=1; not accepted', flush=True)
                deferred = True
            if deferred:
                return 77
            print('PASS WP4b all enabled container cases', flush=True)
            return 0
        except BaseException:
            if suite is not None:
                print(suite.docker('logs', suite.container, expected=None).stderr, file=sys.stderr)
            raise
        finally:
            if suite is not None:
                suite.cleanup()


if __name__ == '__main__':
    raise SystemExit(main())
