#!/usr/bin/env python3
"""Host-only checks of acceptance-driver behavior; no Docker or root required."""
import contextlib
import hashlib
import io
import json
import os
from pathlib import Path
import subprocess
import tempfile
import unittest
from unittest.mock import patch

SCRIPT = Path(__file__).with_name('wp4a1-deferred.sh').read_text()


class DriverTests(unittest.TestCase):
    def test_c9_image_config_supplies_worktree_exec_python(self):
        repo = Path(__file__).resolve().parents[2]
        with tempfile.TemporaryDirectory() as directory:
            output = Path(directory) / 'daemon.json'
            subprocess.run(['python3', repo / 'docker/generate-default-config.py',
                            repo / 'crates/thala-daemon/harness', output], check=True, capture_output=True)
            config = json.loads(output.read_text())
            python = config['toolchain_executables'].get('python3')
            self.assertIsNotNone(python, 'WorktreeExec refuses the shipped config with exit 101')
            self.assertTrue(Path(python).is_absolute())
            result = subprocess.run([python, '-B', '-c', 'print("candidate gate executable")'],
                                    env={'HOME': directory, 'PATH': '/usr/bin:/bin'},
                                    capture_output=True, text=True, timeout=5)
            self.assertEqual(result.returncode, 0, result.stderr)
            self.assertEqual(result.stdout.strip(), 'candidate gate executable')

    def test_f_img10_observes_ready_derivation_before_dispatch_creates_a_job(self):
        import sqlite3
        helper = 'ready_job_ref() {' + SCRIPT.split('ready_job_ref() {', 1)[1].split(
            '\nlaunched_job_ref()', 1)[0]
        with tempfile.TemporaryDirectory() as directory:
            db_path = Path(directory) / 'state.db'
            with sqlite3.connect(db_path) as db:
                db.executescript('CREATE TABLE derived_views(claim_id,view_json);'
                                 'CREATE TABLE jobs(job_id,attempt,claim_id,is_current,state,'
                                 'launch_pending_seq,runtime_instance_id,pid,created_seq);')
                # dispatch_ready checks the gate before inserting a job. A genuine
                # ReadyJob is still visible in the persisted derivation.
                view = {'closed': False, 'rendered': {'actions': ['啟動 job planning'],
                                                    'action_attempts': [1]}}
                db.execute('INSERT INTO derived_views VALUES(?,?)', ('waiting', json.dumps(view)))
            source = helper.replace('/state/state.db', str(db_path))
            program = 'docker() { shift 4; "$@"; }\n' + source + '\nready_job_ref container waiting\n'
            result = subprocess.run(['bash', '-ec', program], text=True, capture_output=True, timeout=2)
            self.assertEqual(result.returncode, 0, result.stderr)
            self.assertEqual(result.stdout.strip(), 'planning|1')
            for rendered in [
                    {'actions': ['等待 job planning'], 'action_attempts': [None]},
                    {'actions': ['啟動 job planning'], 'action_attempts': []},
                    {'actions': ['啟動 job planning'], 'action_attempts': [None]}]:
                with sqlite3.connect(db_path) as db:
                    db.execute('UPDATE derived_views SET view_json=?',
                               (json.dumps({'closed': False, 'rendered': rendered}),))
                result = subprocess.run(['bash', '-ec', program], text=True, capture_output=True, timeout=2)
                self.assertEqual(result.stdout.strip(), '', 'non-Ready derivation accepted')

    @unittest.skipUnless('WP8_FAKE_HARNESS' in os.environ, '需要 cargo 建置的 WP8_FAKE_HARNESS')
    def test_wp4b_smoke_shims_deliver_scenario_and_preserve_argv(self):
        import importlib.util
        import shutil
        spec = importlib.util.spec_from_file_location(
            'wp4b_fixture', Path(__file__).with_name('wp4b-container.py'))
        module = importlib.util.module_from_spec(spec)
        spec.loader.exec_module(module)
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            fake = root / 'bin'
            fake.mkdir()
            for name in ('codex', 'claude', 'agy'):
                shutil.copy(os.environ['WP8_FAKE_HARNESS'], fake / name)
            suite = module.Acceptance.__new__(module.Acceptance)
            suite.host = root / 'host'
            for name in ('skills', 'creds', 'config'):
                (suite.host / name).mkdir(parents=True)
            config = suite.host / 'config/daemon.json'
            config.write_text('{"harness_executables":{}}')
            suite.config = lambda: (config, json.loads(config.read_text()))
            suite.reload_wait = lambda: None
            fixture = root / 'fixture'
            suite.container = 'fixture-container'
            suite.network = 'fixture-network'
            suite.env = {'THALA_IMAGE': 'fixture-release'}
            suite.cli = lambda *args, **kwargs: 'healthy\n'
            environment = {}

            def docker_boundary(*args):
                if args[0] == 'run':
                    for index, value in enumerate(args[:-1]):
                        if value in ('-e', '--env'):
                            key, contents = args[index + 1].split('=', 1)
                            environment[key] = contents.replace('/claim/wp4b', str(fixture))

            suite.docker = docker_boundary

            def local_container_python(code):
                # Relocate only container paths; execute the driver's real generated code.
                code = code.replace('/claim/wp4b', str(fixture))
                code = code.replace('/opt/harness/bin', str(fake))
                exec(compile(code, 'prepare-smoke', 'exec'), {})

            suite.py = local_container_python
            suite.prepare_smoke()
            for harness in ('codex', 'claude', 'agy'):
                self.assertEqual(environment['THALA_' + harness.upper() + '_BIN'],
                                 str(fixture / harness))
            home = root / 'job-home'
            home.mkdir()
            argv_log = root / 'argv.jsonl'
            env = {'PATH': str(fake) + ':/usr/bin:/bin', 'HOME': str(home), 'THALA_JOB': 'fixture@1',
                   'THALA_FAKE_ARGV_LOG': str(argv_log)}
            # Daemon startup resolves from executable_env or PATH, overriding the
            # config's harness_executables. A reload cannot change its inherited env.
            executable = environment.get('THALA_CODEX_BIN', shutil.which('codex', path=env['PATH']))
            version = subprocess.run([executable, '--version'], env=env,
                                     text=True, capture_output=True, timeout=5)
            self.assertEqual(version.returncode, 0, version.stderr)
            self.assertEqual((fixture / 'fake/sequence').read_text(), '0')
            args = ['exec', '-m', 'gpt-6-luna', 'prompt with spaces']
            result = subprocess.run([executable, *args], env=env,
                                    text=True, capture_output=True, timeout=5)
            self.assertEqual(result.returncode, 0, result.stderr)
            self.assertIn('THALA_FAKE_SCENARIO=present', result.stderr)
            records = [json.loads(line) for line in argv_log.read_text().splitlines()]
            self.assertEqual(records[-1]['argv'], args)
            self.assertIn('"thread_id":"wp4b-smoke"', result.stdout)
            payload = json.loads((home / 'payload.json').read_text())
            self.assertEqual(payload['id'], 'installer-smoke-plan')
            # C9 has one workspace slot. A completed builder cannot release it
            # until Core preserves its output through a candidate ref. Clearing
            # these operations deadlocks review behind the retained worktree.
            self.assertIn('create_candidate_ref', payload['required_closing_operations'])
            self.assertIn('delete_branch', payload['required_closing_operations'])
            self.assertTrue(payload['skill_usage_reported'], 'shipped tables require a usage report')
            self.assertEqual((fixture / 'fake/sequence').read_text(), '1')
            repo = root / 'repo'
            repo.mkdir()
            env.update(GIT_CONFIG_NOSYSTEM='1', GIT_CONFIG_GLOBAL='/dev/null')
            for args in (['init', '-q', '-b', 'main'], ['config', 'user.name', 'fixture'],
                         ['config', 'user.email', 'fixture@example.invalid'],
                         ['commit', '--allow-empty', '-qm', 'initial']):
                subprocess.run(['git', '-C', repo, *args], env=env, check=True,
                               capture_output=True, timeout=5)
            builder = subprocess.run([executable, 'exec', '-m', 'gpt-6-luna'], env=env,
                                     cwd=repo, text=True, capture_output=True, timeout=5)
            self.assertEqual(builder.returncode, 0, builder.stderr)
            self.assertEqual((fixture / 'fake/sequence').read_text(), '2')
            self.assertEqual(subprocess.check_output(
                ['git', '-C', repo, 'rev-list', '--count', 'HEAD'], env=env, text=True).strip(), '2')
            reviewer = subprocess.run([environment['THALA_CLAUDE_BIN'], '-p', '--model', 'claude-haiku-5-5'],
                                      env=env, cwd=repo, text=True, capture_output=True, timeout=5)
            self.assertEqual(reviewer.returncode, 0, reviewer.stderr)
            payload = json.loads((home / 'payload.json').read_text())
            self.assertEqual(payload['findings'], [])
            self.assertEqual(payload['observed_agent_model'],
                             {'harness': 'claude', 'model': 'claude-haiku-5-5'})
            self.assertTrue(payload['skill_usage_reported'])
            self.assertIn('"type":"assistant"', reviewer.stdout)
            self.assertEqual((fixture / 'fake/sequence').read_text(), '3')

    def test_wp8_counts_summary_without_accepting_missing_failed_or_ignored_tests(self):
        script = Path(__file__).with_name('wp8.sh').read_text()
        check = script.split('\n    cat /tmp/wp8.log\n', 1)[1].split("\n  '\n", 1)[0]
        diagnostics = ''.join(f'test m4_wp8::fixture_{n} ... diagnostic interleaved\nok\n'
                              for n in range(21))
        for summary, accepted in [
                ('test result: ok. 21 passed; 0 failed; 0 ignored; 0 measured; 9 filtered out;', True),
                ('test result: ok. 20 passed; 0 failed; 0 ignored; 0 measured; 9 filtered out;', False),
                ('test result: FAILED. 20 passed; 1 failed; 0 ignored; 0 measured; 9 filtered out;', False),
                ('test result: ok. 20 passed; 0 failed; 1 ignored; 0 measured; 9 filtered out;', False),
                ('test result: ok. 21 passed; 0 failed; 0 ignored; 0 measured; 9 filtered out;\n'
                 'test result: ok. 21 passed; 0 failed; 0 ignored; 0 measured; 9 filtered out;', False),
                ('', False)]:
            with self.subTest(summary=summary), tempfile.TemporaryDirectory() as directory:
                log = Path(directory) / 'wp8.log'
                log.write_text(diagnostics + '\n' + summary + '\n')
                result = subprocess.run(['bash', '-ec', 'expected=21\n' + check.replace('/tmp/wp8.log', str(log))],
                                        text=True, capture_output=True, timeout=2)
                self.assertEqual(result.returncode == 0, accepted, result.stdout + result.stderr)

    def test_f_init2_daemon_pid_excludes_wrappers_and_orphaned_measurements(self):
        helper = 'daemon_pid() {' + SCRIPT.split('daemon_pid() {', 1)[1].split(
            '\nprocess_snapshot()', 1)[0]
        for live_daemon, decoy in ((live, index) for live in (True, False) for index in range(4)):
            with self.subTest(live_daemon=live_daemon, decoy=decoy), tempfile.TemporaryDirectory() as directory:
                proc = Path(directory) / 'proc'
                # job-wrapper shares argv[0] with the daemon; forked measurements even
                # share the whole argv. After SIGKILL both can outlive the supervised PID.
                decoys = [
                    (9, 1, 'thala-daemon', ['/opt/thala/bin/thala-daemon', 'job-wrapper']),
                    (10, 7, 'thala-daemon', ['/opt/thala/bin/thala-daemon', '--build-info']),
                    (11, 1, 'thala-daemon', ['/opt/thala/bin/thala-daemon']),
                    (12, 7, 'thala-daemon', ['/opt/thala/bin/thala-daemon', 'job-wrapper']),
                ]
                processes = [
                    (1, 0, 'tini', ['/usr/bin/tini']),
                    (7, 1, 'thala-init', ['/opt/thala/bin/thala-init']),
                    decoys[decoy],
                ]
                if live_daemon:
                    processes.append((20, 7, 'thala-daemon', ['/opt/thala/bin/thala-daemon']))
                for pid, parent, comm, argv in processes:
                    entry = proc / str(pid)
                    entry.mkdir(parents=True)
                    (entry / 'status').write_text(f'State:\tS (sleeping)\nPPid:\t{parent}\nUid:\t0\t0\t0\t0\n')
                    (entry / 'comm').write_text(comm + '\n')
                    (entry / 'cmdline').write_bytes(b'\0'.join(arg.encode() for arg in argv) + b'\0')
                actual = helper.replace('pathlib.Path("/proc")', f'pathlib.Path({json.dumps(str(proc))})')
                program = '''set -eu
docker() { shift 4; "$@"; }
''' + actual + '\ndaemon_pid container\n'
                result = subprocess.run(['bash', '-c', program], text=True, capture_output=True, timeout=2)
                self.assertEqual(result.returncode, 0, result.stderr)
                self.assertEqual(result.stdout.strip(), '20' if live_daemon else '')

    def test_f_init2_wait_health_requires_reset_counters_and_dumps_timeout_evidence(self):
        helper = 'wait_health() {' + SCRIPT.split('wait_health() {', 1)[1].split('\n}\n', 1)[0] + '\n}\n'
        for state, starts, restarts, accepted in [
                ('backoff', 10, 9, False), ('running', 11, 9, False),
                ('running', 11, 0, True), ('running', 10, 0, False)]:
            with self.subTest(state=state, starts=starts, restarts=restarts), tempfile.TemporaryDirectory() as directory:
                health = Path(directory) / 'init-health.json'
                contents = json.dumps({'state': state, 'daemon_starts': starts,
                                       'window_restarts': restarts, 'last_exit': 'signal 9'}) + '\n'
                health.write_text(contents)
                actual = helper.replace('/run/thala/init-health.json', str(health))
                program = '''set -eu
seq() { echo 1; }
sleep() { :; }
docker() {
  if [[ "$1" == exec ]]; then shift 4; "$@";
  elif [[ "$1" == logs ]]; then
    # Docker owns the --tail option at this external boundary.
    if [[ "$2" == --tail && "$3" == 50 ]]; then first=21; else first=1; fi
    for ((line=first; line<=70; line++)); do echo "init-log-$line"; done
  else return 2; fi
}
''' + actual + '\nwait_health container running 11 0\n'
                result = subprocess.run(['bash', '-c', program], text=True, capture_output=True, timeout=2)
                if accepted:
                    self.assertEqual(result.returncode, 0, result.stderr)
                    self.assertEqual(result.stdout + result.stderr, '')
                else:
                    self.assertNotEqual(result.returncode, 0, 'accepted health before SIGHUP reset or restart')
                    self.assertIn(contents, result.stderr, 'missing actual init-health.json')
                    self.assertIn('init-log-21\n', result.stderr)
                    self.assertIn('init-log-70\n', result.stderr)
                    self.assertNotIn('init-log-20\n', result.stderr)
                    self.assertIn('window_restarts=0', result.stderr)

    def test_f_img10_keeps_all_configured_uid_pools(self):
        marker = "config['docker_api_reachable_ack'] = False"
        source = ("import json,pathlib,sys\npath = pathlib.Path(sys.argv[1])\n"
                  "config = json.loads(path.read_text())\n" + marker
                  + SCRIPT.split(marker, 1)[1].split("\nPY\n", 1)[0])
        pools = {'planner': [[24000, 24000]], 'builder': [[24100, 24100], [24101, 24101]],
                 'reviewer': [[24200, 24200]], 'candidate_test': [[24300, 24300]]}
        with tempfile.TemporaryDirectory() as directory:
            config = Path(directory) / 'daemon.json'
            config.write_text(json.dumps({'uid_pools': pools}))
            result = subprocess.run(['python3', '-c', source, str(config)],
                                    text=True, capture_output=True, timeout=2)
            self.assertEqual(result.returncode, 0, result.stderr)
            self.assertEqual(json.loads(config.read_text())['uid_pools'], pools)

    def test_f_img10_checks_the_launched_jobs_pool_instead_of_builder_only(self):
        import sqlite3
        source = SCRIPT.split('assert_live_launch_process() {', 1)[1].split(
            "<<'PY'\n", 1)[1].split('\nPY\n', 1)[0]
        for persona, uid, lease_uid, parent, accepted in [
                ('planner', 24000, 24000, 42, True), ('builder', 24100, 24100, 42, True),
                ('planner', 24001, 24001, 42, True),
                ('reviewer', 24200, 24200, 42, True), ('planner', 24100, 24100, 42, False),
                ('planner', 24000, 24001, 42, False), ('planner', 24000, 24000, 1, False)]:
            with self.subTest(persona=persona, uid=uid, lease_uid=lease_uid, parent=parent), tempfile.TemporaryDirectory() as directory:
                root = Path(directory)
                for pid, user in [(42, 0), (43, uid)]:
                    process = root / 'proc' / str(pid)
                    process.mkdir(parents=True)
                    (process / 'stat').write_text(f'{pid} (fixture) ' + ' '.join(
                        ['S', str(parent if pid == 43 else 0)] + ['0'] * 17 + ['100']))
                    (process / 'status').write_text(f'Uid:\t{user}\nGid:\t{user}\nGroups:\t\n')
                    (process / 'cmdline').write_bytes(b'fixture\0--thala-nonce=nonce\0')
                (root / 'wp4a1-child-job@1.pid').write_text('43')
                # A concurrent launch must never be mistaken for this job's child.
                (root / 'wp4a1-child.pid').write_text('99')
                (root / 'uids.env').write_text('THALA_PLANNER_UIDS=24000 24001\nTHALA_BUILDER_UIDS=24100\nTHALA_REVIEWER_UIDS=24200\nTHALA_CANDIDATE_TEST_UIDS=24300\n')
                with sqlite3.connect(root / 'state.db') as db:
                    db.executescript('CREATE TABLE jobs(job_id,attempt,persona);'
                                     'CREATE TABLE uid_leases(job_id,attempt,pool,uid,gid,released_seq);')
                    db.execute('INSERT INTO jobs VALUES(?,?,?)', ('job', 1, persona))
                    db.execute('INSERT INTO uid_leases VALUES(?,?,?,?,?,NULL)', ('job', 1, persona, lease_uid, lease_uid))
                (root / 'daemon.json').write_text(json.dumps({
                    'paths': {'runtime_root': directory},
                    'uid_pools': {'planner': [[24000, 24000], [24001, 24001]],
                                  'builder': [[24100, 24100]], 'reviewer': [[24200, 24200]]}}))
                runtime = root / 'job-job@1'
                runtime.mkdir()
                (runtime / 'launch.json').write_text(json.dumps({'nonce': 'nonce'}))
                actual_source = source.replace("pathlib.Path('/proc')", f'pathlib.Path({str(root / "proc")!r})')
                actual_source = actual_source.replace('/dev/shm/', directory + '/')
                for old, new in [('/usr/share/thala/uids.env', 'uids.env'),
                                 ('/state/state.db', 'state.db'), ('/etc/thala/daemon.json', 'daemon.json')]:
                    actual_source = actual_source.replace(old, str(root / new))
                result = subprocess.run(['python3', '-c', actual_source, 'job', '1', '42', '100'],
                                        text=True, capture_output=True, timeout=2)
                if accepted:
                    self.assertEqual(result.returncode, 0, result.stderr)
                else:
                    self.assertNotEqual(result.returncode, 0, 'wrong persona pool was accepted')

    def test_wp8_entrypoint_runs_the_deferred_container_acceptance_driver(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            # Docker/build are external boundaries here; the WP8 entrypoint itself runs.
            commands = {
                'docker': '''#!/bin/sh
if [ "$1" = inspect ]; then
  case "$*" in *release) echo ci-release;; *test) echo ci-test;; esac
fi
''',
                'cargo': '''#!/usr/bin/env python3
import json, os
print(json.dumps({'reason':'compiler-artifact','target':{'name':'uid'},
                  'executable':os.environ['CARGO_TARGET_DIR']+'/uid'}))
''',
                'bash': '''#!/bin/sh
printf '%s\\n' "$@" > "$CAPTURE"
exit "${CARRYOVER_STATUS:-0}"
''',
            }
            for name, source in commands.items():
                (root / name).write_text(source)
                (root / name).chmod(0o755)
            entry = Path(__file__).with_name('wp8.sh').resolve()
            result = subprocess.run(['/bin/bash', str(entry), 'release', 'test'],
                env={**os.environ, 'PATH': str(root) + os.pathsep + os.environ['PATH'],
                     'CAPTURE': str(root / 'carryover')}, text=True, capture_output=True, timeout=5)
            self.assertEqual(result.returncode, 0, result.stderr)
            self.assertTrue((root / 'carryover').exists(),
                            'WP8 exited successfully without running F-INIT2/F-C8B3/F-IMG10/F-VOL5(b)')
            self.assertEqual((root / 'carryover').read_text().splitlines(),
                             [str(entry.with_name('wp4a2.sh')), 'release', 'test'])
            failed = subprocess.run(['/bin/bash', str(entry), 'release', 'test'],
                env={**os.environ, 'PATH': str(root) + os.pathsep + os.environ['PATH'],
                     'CAPTURE': str(root / 'carryover'), 'CARRYOVER_STATUS': '7'},
                text=True, capture_output=True, timeout=5)
            self.assertEqual(failed.returncode, 7, 'WP8 swallowed a container acceptance failure')

    def test_wp8_enabled_summary_requires_each_container_fixture(self):
        guard = 'if [[ "${WP8_READY:-0}" == 1 ]]; then' + SCRIPT.rsplit(
            '\nif [[ "${WP8_READY:-0}" == 1 ]]; then', 1)[1]
        required = ['F-VOL5(b)', 'F-INIT2', 'F-C8B3', 'F-IMG10']
        for missing in [None, *required]:
            with self.subTest(missing=missing):
                passed = ' '.join("'" + name + "'" for name in required if name != missing)
                result = subprocess.run(['bash', '-c', 'set -eu\npassed=(' + passed + ')\n' + guard],
                    env={**os.environ, 'WP8_READY': '1'}, text=True, capture_output=True, timeout=2)
                if missing is None:
                    self.assertEqual(result.returncode, 0, result.stderr)
                else:
                    self.assertNotEqual(result.returncode, 0)
                    self.assertIn(missing, result.stderr)

    def test_failed_driver_prints_runtime_diagnostics_before_cleanup(self):
        import sqlite3
        cleanup = 'cleanup() {' + SCRIPT.split('cleanup() {', 1)[1].split('\ntrap cleanup EXIT', 1)[0]
        dump = 'dump_runtime_diagnostics() {' + SCRIPT.split(
            'dump_runtime_diagnostics() {', 1)[1].split('\nassert_live_launch_process()', 1)[0]
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            with sqlite3.connect(root / 'state.db') as db:
                db.executescript('''CREATE TABLE jobs(job_id,attempt,claim_id,stage_id,persona,state,
                    is_current,terminal_collected,launch_pending_seq,pid,process_start_time,
                    runtime_instance_id,created_seq,input_manifest_json);
                    INSERT INTO jobs VALUES('stuck',1,'claim','build','builder','launched',1,0,1,
                        42,100,'instance',1,'CREDENTIAL_CANARY');
                    CREATE TABLE uid_leases(job_id,attempt,uid,processes_cleared_seq,leased_seq);
                    INSERT INTO uid_leases VALUES('stuck',1,24100,NULL,1);''')
            (root / 'daemon.json').write_text(json.dumps({'paths': {'runtime_root': directory}}))
            (root / 'daemon-doctor.json').write_text('[{"kind":"uid_lease_held"}]')
            runtime = root / 'job-stuck@1'
            runtime.mkdir()
            (runtime / 'launch.json').write_text('CREDENTIAL_CANARY')
            docker = root / 'docker'
            docker.write_text('''#!/usr/bin/env python3
import os, sys
from pathlib import Path
if sys.argv[1] == 'logs':
    print('daemon failure evidence')
elif sys.argv[1] == 'exec':
    code = sys.stdin.read()
    for name, prefix in [('state.db','/state/'),('daemon.json','/etc/thala/'),('daemon-doctor.json','/state/')]:
        code = code.replace(prefix + name, str(Path(os.environ['FIXTURE_ROOT']) / name))
    exec(compile(code, 'runtime-diagnostics', 'exec'))
''')
            docker.chmod(0o755)
            program = '''set -eu
active_container=runtime
volumes=()
stop_docker_api_listener() { :; }
cleanup_runtime() { touch "$FIXTURE_ROOT/cleaned"; }
''' + cleanup + '\n' + dump + '\ntrap cleanup EXIT\nfalse\n'
            result = subprocess.run(['bash', '-c', program],
                env={**os.environ, 'PATH': str(root) + os.pathsep + os.environ['PATH'],
                     'FIXTURE_ROOT': directory}, text=True, capture_output=True, timeout=5)
            self.assertEqual(result.returncode, 1, result.stderr)
            for evidence in ('daemon failure evidence', '"job_id": "stuck"', '"uid": 24100',
                             '"processes_cleared_seq": null', '"kind":"uid_lease_held"',
                             '"launch.json": true', '"terminal.json": false'):
                self.assertIn(evidence, result.stderr)
            self.assertNotIn('CREDENTIAL_CANARY', result.stdout + result.stderr)
            self.assertTrue((root / 'cleaned').exists())

    def test_f_vol5b_requires_a_collected_launched_attempt_with_uid_clearance(self):
        import sqlite3
        # Run the real driver's wait against a real SQLite history. Core may already have
        # superseded the collected attempt before the host's next polling interval.
        branch = '    new_volumes wp4a2-vol5b' + SCRIPT.split(
            '    new_volumes wp4a2-vol5b', 1)[1].split(
            '    docker stop --time 60 "$runtime_name"', 1)[0]
        helper = ''
        if '\ncollected_job_ref() {' in SCRIPT:
            helper = 'collected_job_ref() {' + SCRIPT.split(
                '\ncollected_job_ref() {', 1)[1].split('\n}\n', 1)[0] + '\n}\n'
        for case in ('advanced', 'uncleared', 'no_exit', 'not_launched', 'other_claim'):
            with self.subTest(case=case), tempfile.TemporaryDirectory() as directory:
                root = Path(directory)
                with sqlite3.connect(root / 'state.db') as db:
                    db.executescript('''
                        CREATE TABLE jobs(job_id TEXT, attempt INTEGER, claim_id TEXT,
                            state TEXT, is_current INTEGER, terminal_collected INTEGER,
                            created_seq INTEGER, pid INTEGER, process_start_time INTEGER,
                            runtime_instance_id TEXT);
                        CREATE TABLE uid_leases(job_id TEXT, attempt INTEGER,
                            uid INTEGER, gid INTEGER, processes_cleared_seq INTEGER);
                        CREATE TABLE process_tree_exits(job_id TEXT, attempt INTEGER);
                        INSERT INTO jobs VALUES('first',1,'wp4a1-init2','terminal',0,1,1,42,100,'instance');
                        INSERT INTO jobs VALUES('next',2,'wp4a1-init2','ready',1,0,2,NULL,NULL,NULL);
                        INSERT INTO uid_leases VALUES('first',1,24100,24100,10);
                        INSERT INTO process_tree_exits VALUES('first',1);
                    ''')
                    if case == 'uncleared':
                        db.execute('UPDATE uid_leases SET processes_cleared_seq=NULL')
                    elif case == 'no_exit':
                        db.execute('DELETE FROM process_tree_exits')
                    elif case == 'not_launched':
                        db.execute('UPDATE jobs SET pid=NULL,process_start_time=NULL,runtime_instance_id=NULL')
                    elif case == 'other_claim':
                        db.execute("UPDATE jobs SET claim_id='unrelated'")
                program = r'''set -eu
test_image=test release_image=release
new_volumes() { :; }
prepare_job_credentials() { :; }
prepare_config() { :; }
init_repo() { :; }
start_runtime() { active_container=runtime; }
wait_ready() { :; }
seed_claim_fixture() { :; }
dump_runtime_diagnostics() { echo 'diagnostics requested' >&2; }
sleep() { :; }
seq() { echo 1; }
docker() {
  if [[ "$1" == exec && "$*" == *'python3 -c'* ]]; then
    shift 4
    [[ "$1" == python3 && "$2" == -c ]]
    code="${3//\/state\/state.db/$FIXTURE_DB}"
    python3 -c "$code" "${@:4}"
  fi
}
''' + helper + branch
                result = subprocess.run(['bash', '-c', program], text=True, capture_output=True,
                    env={**os.environ, 'work_dir': directory, 'FIXTURE_DB': str(root / 'state.db'),
                         'repo_root': str(Path(__file__).resolve().parents[2])}, timeout=5)
                if case == 'advanced':
                    self.assertEqual(result.returncode, 0, result.stderr)
                    self.assertIn('first|1', result.stdout)
                else:
                    self.assertNotEqual(result.returncode, 0, result.stdout)
                    self.assertIn('job was not collected', result.stderr)

    def test_wp8_job_scenario_never_reaches_free_discovery_commands(self):
        prepare = 'prepare_config() {' + SCRIPT.split('prepare_config() {', 1)[1].split('\nrun_daemon_once()', 1)[0]
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            program = '''set -eu
docker() { printf '{"inherited_env":{},"harness_executables":{}}'; }
''' + prepare + '\nprepare_config release "$CONFIG" yes\n'
            result = subprocess.run(['bash', '-c', program], text=True, capture_output=True,
                                    env={**os.environ, 'CONFIG': directory})
            self.assertEqual(result.returncode, 0, result.stderr)
            config = json.loads((root / 'daemon.json').read_text())
            self.assertFalse(any(key.startswith('THALA_FAKE_') for key in config['inherited_env']))
            probe = root / 'probe'
            probe.write_text('''#!/usr/bin/env python3
import json, os, sys
from pathlib import Path
keys = ('THALA_FAKE_SCENARIO', 'THALA_FAKE_CHILD_SETSID', 'THALA_FAKE_DESCENDANT_READY')
if 'THALA_FAKE_DESCENDANT_READY' in os.environ:
    Path(os.environ['THALA_FAKE_DESCENDANT_READY']).write_text(os.environ['THALA_JOB'])
print(json.dumps({key: os.environ[key] for key in keys if key in os.environ}))
''')
            probe.chmod(0o755)
            shim = root / 'wp8-codex'
            shim.chmod(0o755)
            shim.write_text(shim.read_text().replace('/opt/harness/bin/codex', str(probe)).replace(
                '/dev/shm/', directory + '/'))
            # Even an ambient stale job scenario must not infect free probes.
            environment = {**os.environ, 'THALA_FAKE_SCENARIO': 'sleep-420.json',
                           'THALA_FAKE_CHILD_SETSID': '1', 'THALA_FAKE_DESCENDANT_READY': 'wrong-pid',
                           'THALA_JOB': 'first@1'}
            for argv in (['--version'], ['login', 'status']):
                observed = subprocess.run([str(shim), *argv], env=environment, text=True,
                                          capture_output=True, check=True, timeout=2)
                self.assertEqual(json.loads(observed.stdout), {})
            launched = subprocess.run([str(shim), 'exec', '--json'], env=environment,
                                      text=True, capture_output=True, check=True, timeout=2)
            self.assertEqual(json.loads(launched.stdout), {
                'THALA_FAKE_SCENARIO': '/claim/wp4a1-fixtures/scenario.json',
                'THALA_FAKE_CHILD_SETSID': '1',
                'THALA_FAKE_DESCENDANT_READY': str(root / 'wp4a1-child-first@1.pid')})
            first_marker = root / 'wp4a1-child-first@1.pid'
            first_marker.chmod(0o444)
            environment['THALA_JOB'] = 'second@2'
            second = subprocess.run([str(shim), 'exec', '--json'], env=environment,
                                    text=True, capture_output=True, timeout=2)
            self.assertEqual(second.returncode, 0, second.stderr)
            self.assertEqual(first_marker.read_text(), 'first@1')
            self.assertEqual((root / 'wp4a1-child-second@2.pid').read_text(), 'second@2')

    def test_wp8_start_runtime_selects_the_job_shim_in_daemon_environment(self):
        start = 'start_runtime() {' + SCRIPT.split('start_runtime() {', 1)[1].split('\ndocker_bridge_gateway()', 1)[0]
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            (root / 'wp8-codex').write_text('#!/bin/sh\n')
            program = '''set -eu
state_volume=state git_volume=git claim_volume=claim releases_volume=releases repo_volume=''
cleanup_runtime() { :; }
docker() { printf '%s\\n' "$@" > "$CAPTURE"; }
''' + start + '\nstart_runtime runtime release "$CONFIG" /credentials\n'
            result = subprocess.run(['bash', '-c', program], text=True, capture_output=True,
                                    env={**os.environ, 'CONFIG': directory, 'CAPTURE': str(root / 'argv')})
            self.assertEqual(result.returncode, 0, result.stderr)
            arguments = (root / 'argv').read_text().splitlines()
            self.assertIn('THALA_CODEX_BIN=/etc/thala/wp8-codex', arguments)

    def test_f_vol3_adopt_verifier_accepts_preserved_db_and_rejects_changed_identity(self):
        import sqlite3
        source = 'import hashlib,json,pathlib,sqlite3,sys\n' + SCRIPT.split(
            "python3 -c 'import hashlib,json,pathlib,sqlite3,sys\n", 1
        )[1].split('\' "$adopt_authority_before"', 1)[0]
        for changed in (False, True):
            with self.subTest(changed=changed), tempfile.TemporaryDirectory() as directory:
                root = Path(directory)
                key = '00112233445566778899aabbccddeeff'
                for name in ('state', 'git', 'claim', 'releases'):
                    (root / name).mkdir()
                    (root / name / 'volume-set.json').write_text(json.dumps(
                        {'format_version': 1, 'key': key, 'state': 'complete', 'created_unix': 10}))
                database = root / 'state/state.db'
                with sqlite3.connect(database) as db:
                    db.executescript('''CREATE TABLE volume_identity(singleton INTEGER, volume_set_key TEXT, created_unix INTEGER);
                        CREATE TABLE dispatch_gates(gate_id TEXT);
                        INSERT INTO dispatch_gates VALUES('intake_closed:1');''')
                    db.execute('INSERT INTO volume_identity VALUES (1, ?, ?)', (key, 11 if changed else 10))
                    for table in ('release_records', 'image_builtin_releases', 'image_adoptions'):
                        db.executescript(f'CREATE TABLE {table}(id INTEGER); INSERT INTO {table} VALUES(1);')
                before = [database.stat().st_ino, [[1, key, 10]], [['intake_closed:1']], [1, 1, 1]]
                binary = root / 'releases/build-test/thala-core'
                binary.parent.mkdir()
                binary.write_bytes(b'candidate Core')
                (root / 'releases/current').symlink_to('build-test')
                builtin = root / 'opt/thala/bin/thala-core'
                builtin.parent.mkdir(parents=True)
                builtin.write_bytes(b'candidate Core')
                source_at = source.replace('pathlib.Path("/",root,', f'pathlib.Path("{root}",root,')
                for prefix in ('/state/', '/releases/', '/opt/'):
                    source_at = source_at.replace(prefix, directory + prefix)
                with patch('sys.argv', ['verifier', json.dumps(before)]):
                    if changed:
                        with self.assertRaises(AssertionError):
                            exec(compile(source_at, 'adopt-db-verifier', 'exec'), {})
                    else:
                        exec(compile(source_at, 'adopt-db-verifier', 'exec'), {})

    def test_f_init4_checks_core_identity_without_ptrace_exe_access(self):
        function = 'assert_core_identity() {' + SCRIPT.split('assert_core_identity() {', 1)[1].split('\ncore_pid()', 1)[0]
        for mismatch in (None, 'executable', 'parent', 'start_time'):
            with self.subTest(mismatch=mismatch), tempfile.TemporaryDirectory() as directory:
                root = Path(directory)
                binary = root / 'releases/build-test/thala-core'
                binary.parent.mkdir(parents=True)
                binary.write_text('candidate Core')
                (root / 'releases/current').symlink_to('build-test')
                process = root / 'proc/62'
                process.mkdir(parents=True)
                # exe is unavailable even to root without SYS_PTRACE across UIDs.
                # Only stat/comm/cmdline are part of the container's readable contract.
                executable = '/opt/thala/bin/thala-core' if mismatch == 'executable' else '/releases/current/thala-core'
                (process / 'cmdline').write_bytes(executable.encode() + b'\0--config\0test\0')
                (process / 'comm').write_text('thala-core\n')
                fields = ['S', '99' if mismatch == 'parent' else '8'] + ['0'] * 17 + ['901' if mismatch == 'start_time' else '900']
                (process / 'stat').write_text('62 (thala-core) ' + ' '.join(fields))
                state = root / 'state'
                state.mkdir()
                (state / 'core-runtime.json').write_text(json.dumps({'pid': 62, 'process_start_time': 900}))
                function_at = function.replace('Path("/proc")', f'Path("{root / "proc"}")').replace(
                    '/state/', str(state) + '/').replace('pathlib.Path("/releases/current/thala-core")',
                    f'pathlib.Path("{binary}")')
                program = '''set -eu
runtime_name=container core=62 daemon=8
docker() {
  [[ "$1" == exec ]]; shift
  if [[ ("$1" != --user && "$1" != -u) || "$2" != 0 ]]; then
    echo 'PermissionError: /proc/62/exe (cross-UID read requires root)' >&2
    return 1
  fi
  shift 3
  "$@"
}
''' + function_at + '\nassert_core_identity "$runtime_name" "$core" "$daemon"\n'
                result = subprocess.run(['bash', '-c', program], text=True, capture_output=True)
                if mismatch is None:
                    self.assertEqual(result.returncode, 0, result.stderr)
                else:
                    self.assertNotEqual(result.returncode, 0)
                    self.assertIn('AssertionError', result.stderr)

    def test_f_vol5_uses_release_for_initialization_and_refusal(self):
        branch = SCRIPT.split('  # F-VOL5: complete initialization, remove state.db', 1)[1]
        branch = branch.split('  mark_passed F-VOL5', 1)[0]
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            program = r'''set -eu
release_image=candidate-release test_image=wrong-test-support
state_volume=state git_volume=git claim_volume=claim releases_volume=releases repo_volume=repo
new_volumes() { :; }
prepare_config() { printf 'config %s\n' "$1" >> "$CAPTURE"; }
init_repo() { :; }
start_runtime() { active_container="$1"; printf 'start %s\n' "$2" >> "$CAPTURE"; }
wait_ready() { :; }
cleanup_runtime() { :; }
volume_tree_digest() { printf 'digest %s\n' "$1" >> "$CAPTURE"; echo unchanged; }
run_daemon_once() { printf 'refuse %s\n' "$1" >> "$CAPTURE"; echo '初始化已完成但 state.db 不存在 restore-backup'; return 1; }
docker() { printf 'docker %s\n' "$*" >> "$CAPTURE"; }
''' + '\n# F-VOL5: complete initialization, remove state.db' + branch
            result = subprocess.run(['bash', '-c', program], text=True, capture_output=True,
                env={**os.environ, 'work_dir': directory, 'repo_root': str(Path(__file__).resolve().parents[2]),
                     'CAPTURE': str(root / 'calls')})
            self.assertEqual(result.returncode, 0, result.stderr)
            calls = (root / 'calls').read_text()
            self.assertNotIn('wrong-test-support', calls)
            self.assertEqual(calls.count('start candidate-release'), 1)
            self.assertIn('refuse candidate-release', calls)

    def test_f_init4_config_supplies_a_readonly_skill_generation(self):
        prepare = 'prepare_config() {' + SCRIPT.split('prepare_config() {', 1)[1].split('\nrun_daemon_once()', 1)[0]
        start = 'start_runtime() {' + SCRIPT.split('start_runtime() {', 1)[1].split('\ndocker_bridge_gateway()', 1)[0]
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            program = r'''set -eu
state_volume=state git_volume=git claim_volume=claim releases_volume=releases repo_volume=''
cleanup_runtime() { :; }
docker() {
  if [[ "$*" == *'/bin/cat'* ]]; then echo '{}';
  else printf '%s\n' "$@" > "$CAPTURE"; fi
}
''' + prepare + start + '\nprepare_config release "$CONFIG" no\nstart_runtime runtime release "$CONFIG" /credentials\n'
            result = subprocess.run(['bash', '-c', program], text=True, capture_output=True,
                env={**os.environ, 'CONFIG': directory, 'CAPTURE': str(root / 'argv')})
            self.assertEqual(result.returncode, 0, result.stderr)
            arguments = (root / 'argv').read_text().splitlines()
            self.assertIn(f'type=bind,src={directory}/skills,dst=/skills,readonly', arguments)
            self.assertTrue((root / 'skills/current/.complete').is_file())
            self.assertTrue((root / 'skills/current').is_symlink())

    def test_f_c8c3_recreates_until_pid_reuse_then_calls_product_probe(self):
        branch = '  c8c3_old_container=' + SCRIPT.split('  c8c3_old_container=', 1)[1].split("  mark_passed 'F-C8C3 container half'", 1)[0]
        for reuse in (True, False):
            with self.subTest(reuse=reuse), tempfile.TemporaryDirectory() as directory:
                root = Path(directory)
                program = r'''set -eu
release_image=release claim_volume=claim c8c3_script=/fixture process_probe=/probe
active_container=''
cleanup_runtime() { active_container=''; }
wait_for_container_log() { :; }
sleep() { :; }
docker() {
  if [[ "$*" == 'container inspect '* ]]; then return 1; fi
  if [[ "$*" == *'run -d --name thala-wp4a1-c8c3-new-'* ]]; then
    count=$(cat "$COUNT" 2>/dev/null || echo 0)
    echo "$((count + 1))" > "$COUNT"
  elif [[ "$*" == *'c8c3-process-new.json'* ]]; then
    count=$(cat "$COUNT")
    if [[ "$REUSE" == yes && "$count" -ge 3 ]]; then echo '8 200'; else echo '7 200'; fi
  elif [[ "$*" == *'c8c3-process.json'* ]]; then echo '8 100'
  elif [[ "$*" == *'/tmp/wp4a2-process-probe'* && "$1" == exec ]]; then
    printf '%s\n' "$@" > "$PROBE"
  fi
}
''' + branch
                result = subprocess.run(['bash', '-c', program], text=True, capture_output=True,
                    env={**os.environ, 'COUNT': str(root / 'count'), 'PROBE': str(root / 'probe'),
                         'REUSE': 'yes' if reuse else 'no'})
                if reuse:
                    self.assertEqual(result.returncode, 0, result.stderr)
                    self.assertEqual((root / 'count').read_text().strip(), '3')
                    self.assertEqual((root / 'probe').read_text().splitlines()[-2:], ['8', '100'])
                else:
                    self.assertNotEqual(result.returncode, 0)
                    self.assertEqual((root / 'count').read_text().strip(), '20')
                    self.assertFalse((root / 'probe').exists())

    def test_f_c8c3_mismatched_pid_is_recorded_for_bounded_container_retry(self):
        source = SCRIPT.split('cat > "$c8c3_script" <<\'PY\'\n', 1)[1].split('\nPY', 1)[0]
        with tempfile.TemporaryDirectory() as directory:
            source = source.replace("'/claim/", "'" + directory + '/')
            previous = {'pid': os.getpid() + 1, 'start_time': 0}
            old = Path(directory) / 'c8c3-process.json'
            old.write_text(json.dumps(previous))
            with patch('sys.argv', ['fixture', 'new']), patch('os.fork', return_value=os.getpid()), \
                    patch('signal.pause', side_effect=SystemExit), contextlib.redirect_stdout(io.StringIO()):
                with self.assertRaises(SystemExit):
                    exec(compile(source, 'c8c3-fixture', 'exec'), {})
            self.assertEqual(json.loads(old.read_text()), previous)
            self.assertEqual(json.loads((Path(directory) / 'c8c3-process-new.json').read_text())['pid'], os.getpid())

    def test_f_vol3_injected_tree_produces_installable_build_id(self):
        dockerfile = Path(__file__).resolve().parents[1] / 'Dockerfile'
        generator = dockerfile.read_text().split("cat > /usr/local/libexec/thala-builtin-release.py <<'PY'\n", 1)[1].split('\nPY', 1)[0]
        for revision in ('1234567890abcdef1234567890abcdef12345678', 'ab' * 32):
            with self.subTest(revision=revision), tempfile.TemporaryDirectory() as directory:
                root = Path(directory)
                (root / 'bin').mkdir()
                binary = root / 'bin/thala-core'
                binary.write_text('#!/bin/sh\nif [ "$1" = --release-manifest ]; then printf \'%s\\n\' \'{"schema_version":6,"daemon_protocol":1,"monitor_wire":3,"envelope_format":1,"terminal_contract":1,"stage_contract":1}\'; exit 0; fi\nprintf \'%s\\n\' \'{\"build_flavor\":\"release\",\"source_tree\":\"' + revision + '\"}\'\n')
                binary.chmod(0o555)
                daemon = root / 'bin/thala-daemon'
                daemon.write_text('#!/bin/sh\nprintf \'%s\\n\' \'{"schema_contract":{"range":{"readable_min":5,"readable_max":6,"writable_min":5,"writable_max":6,"migrates_to":null},"migration_target":6}}\'\n')
                daemon.chmod(0o555)
                (root / 'harness-versions.json').write_text('{}')
                with patch('sys.argv', ['generator', directory]):
                    exec(compile(generator, 'image-metadata-generator', 'exec'), {})
                manifest = json.loads((root / 'builtin-release/manifest.json').read_text())
                expected = hashlib.sha256(json.dumps(['git-tree', revision], separators=(',', ':')).encode()).hexdigest()
                self.assertEqual(manifest['source_tree'], expected)
                for path in (root / 'builtin-release').iterdir():
                    path.chmod(0o644)
                (root / 'builtin-release').chmod(0o755)

    def test_f_vol3_build_entry_injects_tree_only_for_clean_worktree(self):
        import runpy
        fixture = runpy.run_path(str(Path(__file__).with_name('image_contract_regressions.py')))
        for dirty, target in ((False, 'ci-release'), (True, 'ci-test'), (True, 'prod')):
            with self.subTest(dirty=dirty, target=target), tempfile.TemporaryDirectory() as directory:
                root = Path(directory)
                repo, env = fixture['prepare_build_fixture'](root)
                (root / 'info').write_text(json.dumps(fixture['build_info']()))
                if target == 'prod':
                    # 讓正式建置走到工作目錄檢查，避免因缺少 agy 提早失敗。
                    agy = root / 'agy'
                    agy.write_text('fixture')
                    env['THALA_AGY_FILE'] = str(agy)
                commands = '''git() {
  case "$*" in
    *status*) printf '%s' "$DIRTY" ;;
    *'HEAD^{tree}'*) printf '%s\\n' "1234567890abcdef1234567890abcdef12345678" ;;
    *) printf '%s\\n' "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa" ;;
  esac
}
export -f git
bash "$BUILD" --target "$TARGET" --tag candidate
'''
                result = subprocess.run(['bash', '-c', commands], text=True, capture_output=True,
                    env=dict(env, DIRTY=' M file' if dirty else '',
                             BUILD=str(repo / 'docker/build.sh'), TARGET=target))
                calls = root / 'calls'
                if dirty and target == 'prod':
                    self.assertNotEqual(result.returncode, 0)
                    self.assertFalse(calls.exists())
                else:
                    self.assertEqual(result.returncode, 0, result.stderr)
                    source = 'unknown' if dirty else '1234567890abcdef1234567890abcdef12345678'
                    builds = [args for args in map(json.loads, calls.read_text().splitlines())
                              if args[0] == 'build']
                    self.assertEqual(len(builds), 2)
                    for args in builds:
                        self.assertIn('THALA_BUILD_SOURCE_TREE=' + source, args)

    def test_f_init4_snapshot_selects_core_runtime_instead_of_docker_exec_probe(self):
        function = SCRIPT.split('process_snapshot() {', 1)[1].split('\ncore_pid()', 1)[0]
        for executable in ('/opt/thala/bin/thala-core', '/releases/current/thala-core'):
            with self.subTest(executable=executable), tempfile.TemporaryDirectory() as directory:
                root = Path(directory)
                proc = root / 'proc'

                def process(pid, ppid, comm, command):
                    entry = proc / str(pid)
                    entry.mkdir(parents=True, exist_ok=True)
                    (entry / 'status').write_text(f'PPid:\t{ppid}\n')
                    (entry / 'comm').write_text(comm + '\n')
                    (entry / 'cmdline').write_bytes(command.encode() + b'\0--config\0test\0')
                    (entry / 'stat').write_text(f'{pid} ({comm}) ' + ' '.join(['S'] + ['0'] * 18 + ['900']))

                process(1, 0, 'tini', '/usr/bin/tini')
                process(7, 1, 'thala-init', '/opt/thala/bin/thala-init')
                process(8, 7, 'thala-daemon', '/opt/thala/bin/thala-daemon')
                process(9, 8, 'thala-core', executable)
                process(10, 0, 'thala-core', '/opt/thala/bin/thala-core')
                runtime = root / 'core-runtime.json'
                runtime.write_text(json.dumps({'pid': 9, 'process_start_time': 900}))
                ready = root / 'daemon-ready.json'
                function_at = (function.replace('/proc', str(proc))
                               .replace('/state/core-runtime.json', str(runtime))
                               .replace('/state/daemon-ready.json', str(ready)))
                program = 'set -eu\ndocker() { [[ "$1" == exec ]]; shift; if [[ "$1" == -u || "$1" == --user ]]; then shift 2; fi; shift; "$@"; }\nprocess_snapshot() {' + function_at + '\nprocess_snapshot container\n'

                def snapshot():
                    return subprocess.run(['bash', '-c', program], check=True, text=True,
                                          capture_output=True).stdout.strip()

                self.assertEqual(snapshot(), '7 1 8 7 9 8 tini')

                # 交換 daemon 和子程序的 PID，涵蓋不同行程列舉順序。
                for daemon, child in ((8, 11), (11, 8)):
                    ready.write_text(json.dumps({'daemon_pid': daemon}))
                    process(9, daemon, 'thala-core', executable)
                    process(daemon, 7, 'thala-daemon', '/opt/thala/bin/thala-daemon')
                    process(child, daemon, 'thala-daemon', '/opt/thala/bin/thala-daemon')
                    self.assertEqual(snapshot(), f'7 1 {daemon} 7 9 {daemon} tini')

                # 就緒檔案中的 PID 也必須對應正確執行路徑。
                process(11, 7, 'thala-daemon', '/tmp/thala-daemon')
                self.assertEqual(snapshot(), '7 1 0 0 9 11 tini')

    def test_f_init4_waits_for_core_identity_after_daemon_ready(self):
        branch = SCRIPT.split('  read -r init_pid init_ppid daemon daemon_ppid core core_ppid pid1_comm', 1)[1]
        branch = 'read -r init_pid init_ppid daemon daemon_ppid core core_ppid pid1_comm' + branch.split('  mark_passed F-INIT4', 1)[0]
        helpers = ''
        if 'wait_core_topology() {' in SCRIPT:
            helpers = 'wait_core_topology() {' + SCRIPT.split('wait_core_topology() {', 1)[1].split('\ncore_pid()', 1)[0]
        with tempfile.TemporaryDirectory() as directory:
            program = '''set -eu
runtime_name=container
sleep() { :; }
docker() { :; }
process_snapshot() {
  if [[ -e "$COUNT" ]]; then echo '7 1 8 7 9 8 tini';
  else touch "$COUNT"; echo '7 1 8 7 0 0 tini'; fi
}
''' + helpers + '\n' + branch
            result = subprocess.run(['bash', '-c', program], text=True, capture_output=True,
                                    env={**os.environ, 'COUNT': str(Path(directory) / 'sampled')})
            self.assertEqual(result.returncode, 0, result.stderr)

    def test_f_c8b2_checks_runtime_status_ready_and_persisted_identity(self):
        # Exercise the verifier with a real temporary DB and controlled monitor replies.
        source = SCRIPT.split("runtime_instance() {", 1)[1].split("<<'PY'\n", 1)[1].split('\nPY', 1)[0]
        import sqlite3
        from unittest.mock import MagicMock
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            epoch = 'ci-' + 'a' * 32
            instance = 'ri-' + hashlib.sha256(json.dumps(['injected', epoch], separators=(',', ':')).encode()).hexdigest()[:16]
            (root / 'instance-id').write_text(epoch)
            ready = {'daemon_pid': os.getpid(), 'runtime_instance_id': instance, 'monitor_endpoint': '/unused'}
            (root / 'daemon-ready.json').write_text(json.dumps(ready))
            db = sqlite3.connect(root / 'state.db')
            db.execute('CREATE TABLE runtime_instances(runtime_instance_id TEXT, source TEXT, epoch TEXT, created_seq INTEGER)')
            db.execute('INSERT INTO runtime_instances VALUES(?, ?, ?, 1)', (instance, 'injected', epoch))
            db.commit()
            db.close()
            (root / 'manifest.json').write_text(json.dumps({'monitor_wire': 41}))
            source = (source.replace('/state/', directory + '/').replace('/run/thala/', directory + '/')
                      .replace('/opt/thala/builtin-release/', directory + '/'))
            for runtime in (instance, 'ri-ignored-injection'):
                with self.subTest(runtime=runtime):
                    reply = json.dumps({'runtime_status': {'runtime_instance_id': runtime}}).encode() + b'\n'
                    stream = MagicMock()
                    stream.__enter__.return_value = stream
                    stream.makefile.return_value.__enter__.return_value.readline.return_value = reply
                    with patch('socket.socket', return_value=stream), patch('sys.argv', ['verifier', str(os.getpid())]), contextlib.redirect_stdout(io.StringIO()) as output:
                        if runtime == instance:
                            exec(compile(source, 'runtime-instance-verifier', 'exec'), {})
                            self.assertEqual(output.getvalue().strip(), instance)
                            sent = stream.sendall.call_args.args[0]
                            self.assertEqual(json.loads(sent), {'protocol': 41, 'query': {'query': 'runtime_status'}})
                        else:
                            with self.assertRaises(AssertionError):
                                exec(compile(source, 'runtime-instance-verifier', 'exec'), {})

    def test_f_doctor_main_loop_reaches_container_start_without_builtin_override(self):
        branch = SCRIPT.split('  # This live daemon case needs the Core-owned database', 1)[1]
        branch = branch.split('  wait_ready "$doctor_container"', 1)[0]
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            config = root / 'wp4a1-doctor-config'
            config.mkdir()
            (config / 'daemon.json').write_text('{}')
            program = '''set -eu
test_image=candidate release_image=release repo_volume=''
state_volume=state git_volume=git claim_volume=claim releases_volume=releases
new_volumes() { :; }
prepare_config() { :; }
prepare_initialized_volumes() { :; }
init_repo() { :; }
docker_bridge_gateway() { echo gateway; }
start_docker_api_listener() { :; }
docker() { printf '%s\\n' "$@" > "$CAPTURE"; exit 73; }
''' + '\n# This live daemon case needs the Core-owned database' + branch
            result = subprocess.run(['bash', '-c', program], text=True, capture_output=True,
                                    env={**os.environ, 'work_dir': directory, 'CAPTURE': str(root / 'argv')})
            self.assertEqual(result.returncode, 73, result.stderr)
            arguments = (root / 'argv').read_text().splitlines()
            self.assertEqual(arguments[:2], ['run', '-d'])
            self.assertIn('candidate', arguments)
            self.assertFalse(any('dst=/opt/thala/builtin-release' in arg for arg in arguments))

    def test_f_c8c3_helper_build_uses_image_with_empty_host_cargo_cache(self):
        entry = Path(__file__).with_name('wp4a2.sh').read_text()
        build = 'helper_target=' + entry.split('helper_target=', 1)[1].split('export WP4A2_READY', 1)[0]
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            program = '''set -eu
cargo() { echo 'host cargo must not run' >&2; return 99; }
docker() {
  printf '%s\\n' "$@" > "$CAPTURE"
  mkdir -p "$work_dir/process-probe-target"
  printf '#!/bin/sh\\nexit 0\\n' > "$work_dir/process-probe-target/wp4a2-process-probe"
  chmod +x "$work_dir/process-probe-target/wp4a2-process-probe"
}
''' + build
            result = subprocess.run(['bash', '-c', program], text=True, capture_output=True,
                                    env={**os.environ, 'work_dir': directory, 'repo_root': str(Path(__file__).resolve().parents[2]),
                                         'release_image': 'candidate', 'CARGO_HOME': str(root / 'empty-cargo'), 'CAPTURE': str(root / 'argv')})
            self.assertEqual(result.returncode, 0, result.stderr)
            arguments = (root / 'argv').read_text().splitlines()
            self.assertIn('candidate', arguments)
            self.assertIn('--network', arguments)
            self.assertIn('none', arguments)

    def test_f_vol3_image_metadata_matches_core(self):
        dockerfile = Path(__file__).resolve().parents[1] / 'Dockerfile'
        generator = dockerfile.read_text().split("cat > /usr/local/libexec/thala-builtin-release.py <<'PY'\n", 1)[1].split('\nPY', 1)[0]
        for flavor in ('release', 'test_support'):
            with self.subTest(flavor=flavor), tempfile.TemporaryDirectory() as directory:
                root = Path(directory)
                (root / 'bin').mkdir()
                binary = root / 'bin/thala-core'
                binary.write_text('#!/bin/sh\nif [ "$1" = --release-manifest ]; then printf \'%s\\n\' \'{"schema_version":6,"daemon_protocol":1,"monitor_wire":3,"envelope_format":1,"terminal_contract":1,"stage_contract":1}\'; exit 0; fi\nprintf \'%s\\n\' \'{"build_flavor":"' + flavor + '","source_tree":"unknown"}\'\n')
                binary.chmod(0o555)
                daemon = root / 'bin/thala-daemon'
                daemon.write_text('#!/bin/sh\nprintf \'%s\\n\' \'{"schema_contract":{"range":{"readable_min":5,"readable_max":6,"writable_min":5,"writable_max":6,"migrates_to":null},"migration_target":6}}\'\n')
                daemon.chmod(0o555)
                (root / 'harness-versions.json').write_text('{}')
                with patch('sys.argv', ['generator', directory]):
                    exec(compile(generator, 'image-metadata-generator', 'exec'), {})
                manifest = json.loads((root / 'builtin-release/manifest.json').read_text())
                self.assertEqual(manifest['binary_sha256'], hashlib.sha256(binary.read_bytes()).hexdigest())
                self.assertIsNone(manifest['source_tree'])
                self.assertEqual(manifest['daemon_protocol'], 1)
                self.assertEqual(manifest['monitor_wire'], 3)
                self.assertEqual(manifest['build_flavor'], flavor)
                self.assertRegex((root / 'builtin-release/image-build-id').read_text(), r'^[0-9a-f]{64}\n$')
                # Builtin contains metadata only; the product must use bin/thala-core.
                self.assertFalse((root / 'builtin-release/thala-core').exists())
                for path in (root / 'builtin-release').iterdir():
                    path.chmod(0o644)
                (root / 'builtin-release').chmod(0o755)

    def test_f_vol4_control_directory_has_one_mount(self):
        function = SCRIPT.split('start_runtime() {', 1)[1].split('\ndocker_bridge_gateway()', 1)[0]
        with tempfile.TemporaryDirectory() as directory:
            capture = Path(directory) / 'argv'
            program = '''set -eu
release_image=release test_image=test repo_volume=''
state_volume=state git_volume=git claim_volume=claim releases_volume=releases
cleanup_runtime() { :; }
docker() { printf '%s\\n' "$@" > "$CAPTURE"; }
start_runtime() {''' + function + '\nstart_runtime runtime release /config /credentials none /control\n'
            subprocess.run(['bash', '-c', program], check=True,
                           env={**os.environ, 'CAPTURE': str(capture)})
            arguments = capture.read_text().splitlines()
            mounts = [value for value in arguments if
                      'dst=/run/wp4a2-control' in value or value.startswith('/run/wp4a2-control:')]
            self.assertEqual(len(mounts), 1, mounts)

    def test_f_c8c3_new_identity_is_saved_separately(self):
        source = SCRIPT.split('cat > "$c8c3_script" <<\'PY\'\n', 1)[1].split('\nPY', 1)[0]
        with tempfile.TemporaryDirectory() as directory:
            source = source.replace("'/claim/", "'" + directory + '/')
            # Keep /proc real; only the persisted volume path is relocated into a tempdir.
            previous = {'pid': os.getpid(), 'start_time': 0}
            old_path = Path(directory) / 'c8c3-process.json'
            old_path.write_text(json.dumps(previous))
            with patch('sys.argv', ['fixture', 'new']), patch('os.fork', return_value=os.getpid()), \
                    patch('signal.pause', side_effect=SystemExit), contextlib.redirect_stdout(io.StringIO()):
                with self.assertRaises(SystemExit):
                    exec(compile(source, 'c8c3-fixture', 'exec'), {})
            self.assertEqual(json.loads(old_path.read_text()), previous)
            new_path = Path(directory) / 'c8c3-process-new.json'
            self.assertTrue(new_path.is_file(), 'new process identity was never persisted')
            actual = json.loads(new_path.read_text())
            self.assertEqual(actual['pid'], previous['pid'])
            self.assertGreater(actual['start_time'], previous['start_time'])


if __name__ == '__main__':
    unittest.main()
