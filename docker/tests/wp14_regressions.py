#!/usr/bin/env python3
"""Host regressions for false-green container evidence; no Docker or real HOME."""

import copy
import importlib.util
import json
import os
from pathlib import Path
import signal
import subprocess
import sqlite3
import tempfile
import threading
import time
import unittest
from contextlib import redirect_stderr, redirect_stdout
from io import StringIO
from types import SimpleNamespace
from unittest.mock import patch


def load_driver():
    path = Path(__file__).with_name('wp14.py')
    spec = importlib.util.spec_from_file_location('wp14', path)
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


def load_harness():
    path = Path(__file__).with_name('wp14_harness.py')
    spec = importlib.util.spec_from_file_location('wp14_harness', path)
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


class FlushLog(StringIO):
    """Record flush snapshots so a timeout diagnostic cannot stay buffered."""

    def __init__(self):
        super().__init__()
        self.snapshots = []

    def flush(self):
        self.snapshots.append(self.getvalue())
        super().flush()


def _kill_pidfile(path):
    try:
        pid = int(Path(path).read_text().strip())
    except (OSError, ValueError):
        return
    try:
        os.kill(pid, signal.SIGKILL)
    except OSError:
        pass


def _libtest_script(mode):
    return f'''#!/usr/bin/env python3
import os, sys, time
from pathlib import Path
pid_file = os.environ.get("WP14_PID_FILE")
if pid_file:
    Path(pid_file).write_text(str(os.getpid()))
sys.stderr.write("last stderr line\\n")
sys.stderr.flush()
sys.stdout.write("running 1 test\\n")
sys.stdout.write("test m3_uid_root_recovery ... ")
sys.stdout.flush()
mode = {mode!r}
if mode == "hang":
    time.sleep(8)
    sys.exit(9)
release = Path(os.environ["WP14_STREAM_RELEASE"])
deadline = time.time() + 8
while not release.exists():
    if time.time() > deadline:
        sys.exit(9)
    time.sleep(0.05)
sys.stdout.write("ok\\n")
log = Path(sys.argv[sys.argv.index("--logfile") + 1])
log.write_text("ok m3_uid_root_recovery\\n")
sys.stdout.write(
    "test result: ok. 1 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out;\\n")
sys.stdout.flush()
'''


def _suite_fixture(root, mode):
    executable = root / 'libtest'
    executable.write_text(_libtest_script(mode))
    executable.chmod(0o755)
    manifest = root / 'artifacts.json'
    manifest.write_text(json.dumps({'uid': str(executable)}))
    passwd = root / 'passwd'
    passwd.write_text('root:x:0:0::/:/bin/sh\nthala-core:x:23003:23003::/state:/bin/sh\n')
    pid_file = root / 'pid'
    release = root / 'release'

    def suite_path(path):
        if str(path) == '/wp14/artifacts.json':
            return manifest
        if str(path) == '/etc/passwd':
            return passwd
        return Path(path)

    def names(_exe, *filters, required=True):
        return [] if '--ignored' in filters else ['m3_uid_root_recovery']

    return executable, pid_file, release, suite_path, names


class EvidenceTests(unittest.TestCase):
    def test_run_timeout_keeps_partial_stdout_and_stderr(self):
        driver = load_driver()
        timeout = subprocess.TimeoutExpired(
            ['slow-command'], 3, output=b'partial stdout\n', stderr=b'partial stderr\n')
        with patch.object(driver.subprocess, 'run', side_effect=timeout):
            with self.assertRaises(AssertionError) as raised:
                driver.run(['slow-command'], timeout=3)
        self.assertIn('partial stdout', str(raised.exception))
        self.assertIn('partial stderr', str(raised.exception))

    def test_suite_outer_deadline_includes_libtest_and_diagnostic_margin(self):
        driver = load_driver()
        self.assertEqual(driver.LIBTEST_TIMEOUT_SECS, 1800)
        self.assertGreaterEqual(driver.SUITE_OUTER_MARGIN_SECS, 300)
        self.assertEqual(driver.SUITE_OUTER_TIMEOUT_SECS,
                         driver.LIBTEST_TIMEOUT_SECS + driver.SUITE_OUTER_MARGIN_SECS)
        self.assertGreater(driver.SUITE_OUTER_TIMEOUT_SECS, driver.LIBTEST_TIMEOUT_SECS)
        runner = object.__new__(driver.Driver)
        runner.suite = 'release-suite'
        calls = []
        runner.once = lambda *args, **kwargs: (
            calls.append(kwargs) or subprocess.CompletedProcess(args, 0, '', ''))
        with redirect_stdout(StringIO()):
            runner.suite_case('c5')
            runner.suite_case('uid', 'root')
        self.assertEqual([call['timeout'] for call in calls],
                         [driver.SUITE_OUTER_TIMEOUT_SECS, driver.SUITE_OUTER_TIMEOUT_SECS])
        self.assertTrue(all(call['stream'] for call in calls))

    def test_inside_suite_timeout_prints_running_test_and_process_snapshot(self):
        driver = load_driver()
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            _executable, pid_file, _release, suite_path, names = _suite_fixture(root, 'hang')
            output, errors = FlushLog(), StringIO()
            observed = {}
            original_run = driver.run

            def spy(args, **kwargs):
                observed['timeout'] = kwargs.get('timeout')
                observed['stream'] = kwargs.get('stream')
                return original_run(args, **kwargs)

            holder = {}

            def invoke():
                try:
                    driver.inside_suite('uid', 'ordinary')
                except AssertionError as raised:
                    holder['failure'] = str(raised)
                except BaseException as raised:
                    holder['failure'] = f'unexpected {type(raised).__name__}: {raised}'

            thread = threading.Thread(target=invoke)
            try:
                with patch.object(driver, 'Path', suite_path), \
                        patch.object(driver.os, 'getuid', return_value=40000), \
                        patch.object(driver, 'test_names', side_effect=names), \
                        patch.object(driver, 'proc_snapshot',
                                     return_value='pid=71 ppid=1 state=S comm=uid-test'), \
                        patch.object(driver, 'LIBTEST_TIMEOUT_SECS', 1), \
                        patch.dict(os.environ, {'WP14_PID_FILE': str(pid_file)}), \
                        patch.object(driver, 'run', spy), \
                        redirect_stdout(output), redirect_stderr(errors):
                    thread.start()
                    thread.join(12)
            finally:
                _kill_pidfile(pid_file)
                if thread.is_alive():
                    thread.join(2)
            self.assertFalse(thread.is_alive(), 'libtest deadline did not stop the suite')
            failure = holder.get('failure', '')
            self.assertNotIn('unexpected', failure)
            self.assertTrue(failure, 'timed out libtest unexpectedly passed')
            self.assertEqual(observed.get('timeout'), 1)
            self.assertTrue(observed.get('stream'))
            self.assertNotEqual(observed.get('timeout'), driver.SUITE_OUTER_TIMEOUT_SECS)
            progress = next((index for index, snap in enumerate(output.snapshots)
                             if 'WP14 libtest m3_uid_root_recovery' in snap
                             and 'WP14 timeout' not in snap), None)
            diagnosed = next((index for index, snap in enumerate(output.snapshots)
                              if 'WP14 timeout' in snap and 'pid=71' in snap), None)
            self.assertIsNotNone(progress, output.getvalue())
            self.assertIsNotNone(diagnosed, output.snapshots)
            self.assertLess(progress, diagnosed)
            self.assertIn('m3_uid_root_recovery', output.getvalue())
            self.assertIn('pid=71', output.getvalue())
            self.assertIn('partial stdout', failure)
            self.assertIn('last stderr line', failure)
            self.assertIn('running 1 test', failure)

    def test_inside_suite_forwards_libtest_names_before_process_exits(self):
        driver = load_driver()
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            _executable, pid_file, release, suite_path, names = _suite_fixture(root, 'release')
            output = FlushLog()
            holder = {}

            def invoke():
                try:
                    driver.inside_suite('uid', 'ordinary')
                except BaseException as raised:
                    holder['error'] = raised

            thread = threading.Thread(target=invoke)
            saw_progress = False
            try:
                with patch.object(driver, 'Path', suite_path), \
                        patch.object(driver.os, 'getuid', return_value=40000), \
                        patch.object(driver, 'test_names', side_effect=names), \
                        patch.dict(os.environ, {
                            'WP14_PID_FILE': str(pid_file),
                            'WP14_STREAM_RELEASE': str(release),
                        }), \
                        redirect_stdout(output), redirect_stderr(StringIO()):
                    thread.start()
                    deadline = time.monotonic() + 3
                    while (time.monotonic() < deadline
                           and 'WP14 libtest m3_uid_root_recovery' not in output.getvalue()):
                        time.sleep(0.05)
                    saw_progress = ('WP14 libtest m3_uid_root_recovery' in output.getvalue()
                                    and not release.exists())
                    release.write_text('go')
                    thread.join(8)
            finally:
                release.write_text('go')
                _kill_pidfile(pid_file)
                if thread.is_alive():
                    thread.join(3)
            self.assertTrue(saw_progress, output.getvalue())
            self.assertFalse(thread.is_alive(), 'suite did not finish after the libtest released')
            self.assertNotIn('error', holder, holder.get('error'))
            self.assertIn('WP14 verified test bodies uid: 1/1', output.getvalue())

    def test_stream_echoes_suite_diagnostics_before_child_exits(self):
        driver = load_driver()
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            script = root / 'child.py'
            release = root / 'release'
            script.write_text(
                'import os, sys, time\n'
                'from pathlib import Path\n'
                'print("WP14 timeout suite=uid selection=root '
                'last_running_test=m3_uid_root_recovery", flush=True)\n'
                'print("WP14 /proc process snapshot:\\npid=71 ppid=1 state=S comm=uid-test", flush=True)\n'
                'release = Path(os.environ["WP14_STREAM_RELEASE"])\n'
                'deadline = time.time() + 8\n'
                'while not release.exists():\n'
                '    if time.time() > deadline:\n'
                '        sys.exit(9)\n'
                '    time.sleep(0.05)\n'
                'print("done", flush=True)\n')
            output = FlushLog()
            holder = {}

            def invoke():
                try:
                    holder['result'] = driver.run(
                        ['python3', str(script)], stream=True, timeout=8,
                        env={'PATH': os.environ.get('PATH', '/usr/bin:/bin'),
                             'HOME': str(root),
                             'WP14_STREAM_RELEASE': str(release)})
                except BaseException as raised:
                    holder['error'] = raised

            thread = threading.Thread(target=invoke)
            saw_diagnostics = False
            try:
                with redirect_stdout(output):
                    thread.start()
                    deadline = time.monotonic() + 3
                    while time.monotonic() < deadline and 'pid=71' not in output.getvalue():
                        time.sleep(0.05)
                    text = output.getvalue()
                    saw_diagnostics = (
                        'WP14 timeout suite=uid selection=root '
                        'last_running_test=m3_uid_root_recovery' in text
                        and 'pid=71' in text and not release.exists())
                    release.write_text('go')
                    thread.join(8)
            finally:
                release.write_text('go')
                if thread.is_alive():
                    thread.join(3)
            self.assertTrue(saw_diagnostics, output.getvalue())
            self.assertFalse(thread.is_alive())
            self.assertNotIn('error', holder, holder.get('error'))
            self.assertEqual(holder['result'].returncode, 0)

    def test_f_c8c1_waits_for_next_attempt_on_new_runtime(self):
        driver = load_driver()
        before = dict(job_id='job-1', attempt=1, runtime_instance_id='old-runtime')
        attempts = [
            {**before, 'claim_id': 'wp14-main', 'stage_id': 'build', 'state': 'launched'},
            dict(job_id='job-1', attempt=2, runtime_instance_id='old-runtime',
                 claim_id='wp14-main', stage_id='build', state='launched', created_seq=3),
            dict(job_id='job-1', attempt=2, runtime_instance_id='new-runtime',
                 claim_id='wp14-main', stage_id='build', state='launched', created_seq=3),
        ]

        class FakeRuntime:
            def __init__(self, _driver, _case):
                self.name = 'fake-wp14'
                self.launch_reads = 0

            def submit(self):
                return before

            def observe(self):
                if self.launch_reads < 3:
                    return {'instance': 'old-runtime', 'counts': {'jobs': 1}}
                return {
                    'instance': 'new-runtime',
                    'counts': {'jobs': 1},
                    'process_tree_exits': [dict(job_id='job-1', attempt=1,
                                                reason='runtime_instance_changed', observed_seq=1)],
                    'uid_leases': [dict(job_id='job-1', attempt=1,
                                        processes_cleared_seq=2)],
                }

            def start(self):
                pass

            def launched(self):
                self.launch_reads += 1
                return attempts[min(self.launch_reads - 1, len(attempts) - 1)]

            def finish(self, _job):
                pass

            def diagnostics(self):
                pass

        fake_driver = SimpleNamespace(dock=lambda *_args, **_kwargs: None)
        with patch.object(driver, 'Runtime', FakeRuntime):
            driver.lifecycle(fake_driver, 'F-C8C1')

    def test_ct6_requires_shipped_wrapper_applied_core_result_and_measured_artifact(self):
        driver = load_driver()
        tree = 'a' * 40
        byte_sha = 'b' * 64
        actual = driver.hashlib.sha256(json.dumps(['git-tree', tree], separators=(',', ':')).encode()).hexdigest()
        digest = driver.hashlib.sha256(json.dumps(['raw', byte_sha], separators=(',', ':')).encode()).hexdigest()
        job = dict(job_id='gate', attempt=1, expected_build_id=actual)
        measurement = dict(path='target/debug/deps/candidate', sha256=byte_sha,
                           wrapper_sha256='shipped-daemon', shipped_sha256='shipped-daemon',
                           uid=24300, pid=42, wrapper_exe='/opt/thala/bin/thala-daemon')
        result = dict(job_id='gate', attempt=1, outcome='completed', acceptance='applied',
                      mismatch_json=None, binding_json=json.dumps(dict(actual_build=actual)))
        terminal = dict(exit_code=0, timed_out=False, build_location=dict(
            gate_build_succeeded=True, artifacts_verified=True, executed_artifacts=[dict(
                path=measurement['path'], digest=digest, unchanged_after_run=True)]))
        launch = dict(uid_gid=[24300, 24300], kind=dict(gate=dict(runner='cargo_test')))
        data = dict(job_results=[result], uid_leases=[dict(job_id='gate', attempt=1,
                    pool='candidate_test', uid=24300)], evidence=[dict(origin_job_id='gate',
                    origin_attempt=1, accepted=1, verdict='pass', subject_kind='candidate',
                    subject_id='candidate')], candidates=[dict(candidate_id='candidate',
                    tree_id=tree, accepted_seq=10)], logs={'gate@1': {
                        'launch.json': launch, 'terminal.json': terminal,
                        'stdout.log': 'WP14 candidate binary executed'}})
        driver.check_candidate_execution(data, job, measurement)
        for changed in ('acceptance', 'artifact', 'wrapper', 'marker', 'evidence', 'actual', 'uid'):
            bad, measured = copy.deepcopy(data), copy.deepcopy(measurement)
            if changed == 'acceptance': bad['job_results'][0]['acceptance'] = 'history_only'
            if changed == 'artifact': measured['sha256'] = 'c' * 64
            if changed == 'wrapper': measured['wrapper_sha256'] = 'test-support-daemon'
            if changed == 'marker': bad['logs']['gate@1']['stdout.log'] = ''
            if changed == 'evidence': bad['evidence'][0]['accepted'] = 0
            if changed == 'actual': bad['job_results'][0]['binding_json'] = '{"actual_build":null}'
            if changed == 'uid': measured['uid'] = 23003
            with self.subTest(changed=changed), self.assertRaises(AssertionError):
                driver.check_candidate_execution(bad, job, measured)

    def test_rel1_requires_target_build_path_and_approved_sha_by_core_uid(self):
        driver = load_driver()
        approved_sha = 'a' * 64
        expected_path = '/releases/build-1234567890abcdef/thala-core'
        core_exe = dict(path=expected_path, sha256=approved_sha, uid=driver.CORE)
        driver.check_rel1_core_execution(core_exe, expected_path, approved_sha)
        for changed in ('path', 'sha256', 'uid'):
            bad = copy.deepcopy(core_exe)
            if changed == 'path': bad['path'] = '/releases/wrong/thala-core'
            if changed == 'sha256': bad['sha256'] = 'b' * 64
            if changed == 'uid': bad['uid'] = 0
            with self.subTest(changed=changed), self.assertRaises(AssertionError):
                driver.check_rel1_core_execution(bad, expected_path, approved_sha)

    def finish_observation(self):
        job = dict(job_id='build-job', claim_id='wp14-main', stage_id='build', attempt=1,
                   generation=1, runtime_instance_id='instance', pid=41,
                   process_start_time=42, nonce='n', terminal_collected=1)
        result = dict(job_id='build-job', attempt=1, outcome='completed',
                      acceptance='applied', mismatch_json=None, result_seq=20)
        data = dict(jobs=[job], job_results=[result], paid=0, candidates=[dict(
            claim_id='wp14-main', accepted_job_id='build-job', accepted_attempt=1, accepted_seq=21)],
            derived_views=[dict(claim_id='wp14-main', facts_seq=22, view_json=json.dumps(dict(
                rendered=dict(actions=['請主 agent 核准 ship candidate wp14-main-ship']))))],
            **{'core-tick': {'tick_unix': 1}},
            logs={'build-job@1': {'terminal.json': {'exit_code': 0},
                                'stdout.log': 'WP14 before stdout\nWP14 stdout complete',
                                'stderr.log': 'WP14 before stderr\nWP14 stderr complete'}})
        return job, data

    def finish_runtime(self, data):
        driver = load_driver()
        runtime = object.__new__(driver.Runtime)
        runtime.case = 'F-C8A1'
        runtime.release_job = lambda: None
        def observe():
            data['core-tick']['tick_unix'] += 1
            return copy.deepcopy(data)
        runtime.observe = observe
        def poll(description, probe, **kwargs):
            value = probe()
            self.assertIsNotNone(value, description)
            return value
        runtime.wait_for = poll
        return runtime

    def test_c8_finish_requires_no_retry_through_a_later_core_tick(self):
        job, data = self.finish_observation()
        runtime = self.finish_runtime(data)
        runtime.finish(job)
        reads = 0
        observe = runtime.observe
        def delayed_retry():
            nonlocal reads
            reads += 1
            value = observe()
            if reads >= 3:
                value['jobs'].append({**job, 'attempt': 2})
            return value
        runtime.observe = delayed_retry
        with self.assertRaisesRegex(AssertionError, 'unexpected retry after collection'):
            runtime.finish(job)

    def test_c8_finish_accepts_next_stage_ready_while_upgrade_drain_holds_launch(self):
        job, data = self.finish_observation()
        data['derived_views'][0]['view_json'] = json.dumps(dict(rendered=dict(
            actions=['啟動 job unit-gate'])))
        self.finish_runtime(data).finish(job)

    def test_upgrade_waits_only_for_pending_worktree_handoff(self):
        driver = load_driver()
        job = dict(job_id='review', attempt=2, state='ready')
        data = dict(jobs=[job], worktrees=[])
        self.assertTrue(driver.worktrees_handed_off(data))
        data['worktrees'].extend([dict(job_id='review', attempt=1, deleted_seq=None),
                                   dict(job_id='review', attempt=2, deleted_seq=14)])
        self.assertTrue(driver.worktrees_handed_off(data))
        data['worktrees'].append(dict(job_id='review', attempt=2, deleted_seq=None))
        self.assertFalse(driver.worktrees_handed_off(data))
        job['state'] = 'launched'
        self.assertTrue(driver.worktrees_handed_off(data))

    def test_upgrade_stop_boundary_requires_applied_collection_without_retry(self):
        driver = load_driver()
        job, data = self.finish_observation()
        driver.check_upgrade_collection(data, job)
        for changed in ('uncollected', 'history_only', 'mismatch', 'retry'):
            bad = copy.deepcopy(data)
            if changed == 'uncollected': bad['jobs'][0]['terminal_collected'] = 0
            if changed == 'history_only': bad['job_results'][0]['acceptance'] = 'history_only'
            if changed == 'mismatch': bad['job_results'][0]['mismatch_json'] = '["build_id"]'
            if changed == 'retry': bad['jobs'].append({**job, 'attempt': 2})
            with self.subTest(changed=changed), self.assertRaises(AssertionError):
                driver.check_upgrade_collection(bad, job)

    def test_c8_finish_rejects_history_only_or_binding_mismatch(self):
        for field, value in (('acceptance', 'history_only'),
                             ('mismatch_json', '["build_id"]')):
            job, data = self.finish_observation()
            data['job_results'][0][field] = value
            with self.subTest(field=field), self.assertRaises(AssertionError):
                self.finish_runtime(data).finish(job)

    def test_c8_finish_waits_for_candidate_adoption_and_stage_progress(self):
        for missing in ('candidates', 'derived_views'):
            job, data = self.finish_observation()
            data[missing] = []
            with self.subTest(missing=missing), self.assertRaises(AssertionError):
                self.finish_runtime(data).finish(job)
        job, data = self.finish_observation()
        data['derived_views'][0]['view_json'] = json.dumps(dict(rendered=dict(actions=['啟動 job build'])))
        with self.assertRaises(AssertionError):
            self.finish_runtime(data).finish(job)

    def test_planning_must_be_adopted_once_before_fault_injection(self):
        driver = load_driver()
        job = dict(job_id='planning-job', claim_id='wp14-main', stage_id='planning',
                   attempt=1, terminal_collected=1)
        result = dict(job_id='planning-job', attempt=1, outcome='completed', acceptance='applied')
        plan = dict(claim_id='wp14-main', adopted_decision_id='core-plan-1')
        data = dict(jobs=[job], job_results=[result], plans=[plan],
                    **{'core.log': 'gate definition rejected'})
        driver.check_planning(data, 'wp14-main')
        for field, value in (('jobs', [job, {**job, 'attempt': 2}]),
                             ('job_results', [result, result]),
                             ('plans', [{**plan, 'adopted_decision_id': None}])):
            with self.subTest(field=field), self.assertRaisesRegex(AssertionError, 'gate definition rejected'):
                driver.check_planning({**data, field: value}, 'wp14-main')

    def test_wp14_ship_gate_declares_its_real_implementation_paths(self):
        gates = load_harness().gate_inputs(Path(__file__).parent / 'fixtures')
        self.assertTrue(gates['integration']['ship_required'])
        self.assertEqual(gates['integration']['implementation_paths'],
                         ['gate.py', 'wp9_candidate.py'])

    @unittest.skipUnless(os.name == 'posix', 'Unix binary ownership')
    def test_m3_artifacts_belong_to_the_ordinary_test_principal(self):
        driver = load_driver()
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            tests = root / 'tests'
            tests.mkdir()
            binaries = [tests / name for name in driver.TEST_TARGETS]
            for binary in binaries:
                binary.write_text('test artifact')
            (root / 'artifacts.json').write_text(json.dumps(
                {name: str(tests / name) for name in driver.TEST_TARGETS}))
            with patch.object(driver.os, 'chown') as chown:
                driver.own_test_artifacts(root)
            self.assertEqual([call.args for call in chown.call_args_list],
                             [(binary, 40000, 40000) for binary in binaries])

    def test_fake_jobs_report_skills_and_select_contract_payload_by_prompt_stage(self):
        harness = load_harness()
        source = Path(__file__).parent / 'fixtures'
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            for short in ('main', 'b', 'c', 'cancel'):
                submit, plan = harness.inputs(source, short)
                (root / (short + '-plan.json')).write_text(json.dumps(plan))
                self.assertEqual([model['harness'] for model in
                                  submit['authorization']['allowed_agent_models']],
                                 ['codex'] if short in ('main', 'cancel') else ['codex', 'claude'])
                self.assertEqual(submit['claim'], plan['claim'])
                self.assertEqual(plan['required_closing_operations'],
                                 ['create_candidate_ref', 'delete_branch'])
                for persona in ('planner', 'builder', 'reviewer'):
                    prompt = f'\n# Goal\nWP14_{short.upper()} execution\n# Stage\npersona: {persona}\nstage: test\n'
                    scenario = harness.scenario(prompt, 'claude' if persona == 'reviewer' else 'codex',
                                                root, 'F-C6S3')
                    self.assertTrue(scenario['skill_usage_reported'])
                    self.assertEqual(scenario['used_skills'], [])
                    if persona == 'planner':
                        self.assertEqual(scenario['payload'], plan)
                    if short == 'c' and persona == 'reviewer':
                        self.assertEqual(scenario['wait_for_release_file'],
                                         str(root / 'control/c6-release'))
                    if short == 'b' and persona == 'planner':
                        self.assertNotIn('wait_for_release_file', scenario)
                    if short == 'main' and persona == 'builder':
                        self.assertEqual(scenario['stderr'], 'config invalid\n')
                        self.assertEqual(scenario['exit_code'], 101)
            timeout = harness.scenario('\n# Goal\nWP14_MAIN execution\n# Stage\npersona: builder\nstage: build\n',
                                       'codex', root, 'F-C6S5')
            self.assertEqual(timeout['sleep_ms'], 3000)
            self.assertNotIn('wait_for_release_file', timeout)
            with self.assertRaisesRegex(AssertionError, 'WP14 goal'):
                harness.scenario('unknown input', 'codex', root, 'F-C8A1')

    def test_m3_ordinary_uses_non_pool_uid_and_root_only_runs_ignored(self):
        driver = load_driver()
        runner = object.__new__(driver.Driver)
        runner.suite = 'release-suite'
        calls = []
        runner.once = lambda *args, **kwargs: (
            calls.append((args, kwargs)) or subprocess.CompletedProcess(args, 0, '', ''))
        with redirect_stdout(StringIO()):
            runner.suite_case('c5')
            runner.suite_case('uid', 'root')
        self.assertEqual(calls[0][1]['user'], '40000:40000')
        self.assertEqual(calls[1][1]['user'], '0:0')

    def test_deployment_cgroup_visible_only_in_uid_root_with_sysfs_hidden(self):
        runner = object.__new__(load_driver().Driver)
        runner.prefix = 'thala-wp14-fixture'
        runner.suite = 'm3-suite'
        runner.containers = []
        calls = []
        runner.dock = lambda *args, **kwargs: calls.append(args)
        for suite, selection in [('uid', 'root'), ('uid', 'ordinary'), ('trust', 'root')]:
            runner.suite_case(suite, selection)
        self.assertEqual(len(calls), 3)
        for index, args in enumerate(calls):
            self.assertEqual('--cgroupns=host' in args, index == 0)
            self.assertEqual('/sys/fs/cgroup:ro,nosuid,nodev,noexec' in args, index == 0)
            self.assertEqual(args[args.index('--network') + 1], 'none')
            self.assertIn('--read-only', args)
            self.assertIn('--cap-drop=ALL', args)

    def test_uid_daemon_root_mounts_independent_blank_volumes(self):
        driver = load_driver()
        runner = object.__new__(driver.Driver)
        runner.prefix = 'thala-wp14-fixture'
        runner.suite = 'm3-suite'
        runner.volumes = []
        created = []
        calls = []

        def dock(*args, **_kwargs):
            created.append(args)
            return subprocess.CompletedProcess(args, 0, '', '')

        def once(*args, **kwargs):
            calls.append((args, kwargs))
            return subprocess.CompletedProcess(args, 0, '', '')

        runner.dock = dock
        runner.once = once
        with redirect_stdout(StringIO()):
            runner.suite_case('uid_daemon', 'root', image='m3-suite')
            runner.suite_case('uid', 'root')
            runner.suite_case('c5')

        label = 'thala-wp14-fixture-uid-daemon-root'
        kinds = ('state', 'git', 'claim', 'releases')
        self.assertEqual(created, [
            ('volume', 'create', '--label', 'thala.installer-run=' + label, label + '-' + kind)
            for kind in kinds])
        mounts = list(calls[0][1].get('mounts') or ())
        self.assertEqual(mounts, [
            item for kind in kinds
            for item in ('--mount', f'type=volume,src={label}-{kind},dst=/{kind}')])
        self.assertNotIn('volume-set.json', repr(created) + repr(mounts))
        self.assertEqual(runner.volumes, [label + '-' + kind for kind in kinds])
        self.assertEqual(calls[0][1]['user'], '0:0')
        self.assertEqual(calls[0][0][0], 'm3-suite')
        self.assertEqual(calls[0][0][-2:], ('uid_daemon', 'root'))
        self.assertEqual(list(calls[1][1].get('mounts') or ()), [])
        self.assertEqual(list(calls[2][1].get('mounts') or ()), [])
        self.assertEqual(calls[1][1]['user'], '0:0')
        self.assertEqual(calls[2][1]['user'], '40000:40000')
        self.assertEqual(len(created), 4)

    def _run_uid_daemon_root_suite(self, driver, volumes, events, readonly=False):
        manifest = volumes['/state'].parent / 'artifacts.json'
        manifest.write_text(json.dumps({'uid_daemon': '/image/uid-daemon-test'}))

        real_scratch = []
        original_directory = tempfile.TemporaryDirectory

        def suite_directory(*args, **kwargs):
            directory = original_directory(*args, **kwargs)
            real_scratch.append(Path(directory.name))
            return directory

        def mapped(path):
            text = os.fspath(path)
            # A real suite scratch directory may be beneath the gate's /claim
            # TMPDIR. Keep only those exact allocated trees outside the mock.
            actual = Path(text)
            if any(actual == root or root in actual.parents for root in real_scratch):
                return actual
            if text == '/wp14/artifacts.json':
                return manifest
            if text in volumes:
                return volumes[text]
            for root, dest in volumes.items():
                prefix = root + '/'
                if text.startswith(prefix):
                    return dest / text[len(prefix):]
            return Path(text)

        def fake_chown(path, uid, gid):
            events.append(('chown', os.fspath(path), uid, gid))

        def fake_run(args, **_kwargs):
            argv = [str(arg) for arg in args]
            if '--list' in argv:
                events.append(('run', 'list'))
                names = ('m5_iso4_daemon_loop_keeps_unlaunched_hold_until_cleanup_succeeds: test\n'
                         if '--ignored' in argv else
                         'ordinary_case: test\n'
                         'm5_iso4_daemon_loop_keeps_unlaunched_hold_until_cleanup_succeeds: test\n')
                return subprocess.CompletedProcess(argv, 0, names, '')
            events.append(('run', 'libtest'))
            self.assertIn('--ignored', argv)
            logfile = Path(argv[argv.index('--logfile') + 1])
            logfile.write_text(
                'ok m5_iso4_daemon_loop_keeps_unlaunched_hold_until_cleanup_succeeds\n')
            stdout = (
                'running 1 test\n'
                'test m5_iso4_daemon_loop_keeps_unlaunched_hold_until_cleanup_succeeds ... ok\n'
                '\ntest result: ok. 1 passed; 0 failed; 0 ignored; 0 measured; '
                '1 filtered out; finished in 0.01s\n')
            return subprocess.CompletedProcess(argv, 0, stdout, '')

        if readonly:
            for path in volumes.values():
                path.chmod(0o555)
        try:
            with patch.object(driver, 'Path', mapped), \
                    patch.object(driver.os, 'getuid', return_value=0), \
                    patch.object(driver.os, 'chown', fake_chown), \
                    patch.object(driver, 'run', fake_run), \
                    patch.object(driver.tempfile, 'TemporaryDirectory', suite_directory), \
                    redirect_stdout(StringIO()), redirect_stderr(StringIO()):
                driver.inside_suite('uid_daemon', 'root')
        finally:
            if readonly:
                for path in volumes.values():
                    path.chmod(0o755)

    def test_m5_uid_root_suite_keeps_real_scratch_when_tmpdir_overlaps_mapped_root(self):
        driver = load_driver()
        with tempfile.TemporaryDirectory() as directory:
            base = Path(directory)
            volumes = {}
            for name in ('state', 'git', 'claim', 'releases'):
                path = base / name
                path.mkdir()
                volumes['/' + name] = path
            job_tmp = base / 'job-tmp'
            job_tmp.mkdir()
            fake_tmp = base / 'mapped-job-tmp'
            fake_tmp.mkdir()
            # Model the real gate's /claim TMPDIR overlap without touching /claim.
            volumes[str(job_tmp)] = fake_tmp
            events = []
            with patch.object(tempfile, 'tempdir', str(job_tmp)):
                self._run_uid_daemon_root_suite(driver, volumes, events)
            self.assertIn(('run', 'libtest'), events)
            self.assertEqual(list(job_tmp.iterdir()), [])

    def test_uid_daemon_root_suite_prepares_blank_volumes_without_marker(self):
        driver = load_driver()
        with tempfile.TemporaryDirectory() as directory:
            base = Path(directory)
            volumes = {}
            for name in ('state', 'git', 'claim', 'releases'):
                path = base / name
                path.mkdir()
                volumes['/' + name] = path
            (volumes['/state'] / 'lost+found').mkdir()
            events = []
            self._run_uid_daemon_root_suite(driver, volumes, events)
            self.assertEqual(events[0], ('chown', str(volumes['/state']), 23003, 23003))
            self.assertIn(('run', 'libtest'), events)
            self.assertLess(events.index(events[0]), events.index(('run', 'libtest')))
            self.assertEqual(volumes['/state'].stat().st_mode & 0o777, 0o700)
            for path in volumes.values():
                self.assertFalse((path / 'volume-set.json').exists(), path)
                self.assertFalse((path / '.wp14-writability-probe').exists(), path)
            self.assertEqual({child.name for child in volumes['/state'].iterdir()}, {'lost+found'})

    def test_uid_daemon_root_suite_rejects_nonblank_or_read_only_volumes(self):
        driver = load_driver()
        with tempfile.TemporaryDirectory() as directory:
            base = Path(directory)
            volumes = {}
            for name in ('state', 'git', 'claim', 'releases'):
                path = base / name
                path.mkdir()
                volumes['/' + name] = path
            (volumes['/releases'] / 'current').mkdir()
            events = []
            with self.assertRaisesRegex(AssertionError, 'container volume is not blank'):
                self._run_uid_daemon_root_suite(driver, volumes, events)
            self.assertNotIn(('run', 'libtest'), events)
            self.assertFalse((volumes['/state'] / 'volume-set.json').exists())

        with tempfile.TemporaryDirectory() as directory:
            base = Path(directory)
            volumes = {('/' + name): (base / name) for name in ('state', 'git', 'claim', 'releases')}
            for path in volumes.values():
                path.mkdir()
            events = []
            with self.assertRaises(PermissionError):
                self._run_uid_daemon_root_suite(driver, volumes, events, readonly=True)
            self.assertNotIn(('run', 'libtest'), events)
            for path in volumes.values():
                self.assertFalse((path / 'volume-set.json').exists(), path)

    def test_lifecycle_boot_passes_harness_paths_to_daemon_process_environment(self):
        driver = load_driver()
        runtime = object.__new__(driver.Runtime)
        runtime.name, runtime.label, runtime.mounts = 'thala-wp14-probe', 'probe', []
        runtime.ready = lambda: None
        runner = object.__new__(driver.Driver)
        runner.release, runner.containers = 'thala-ci-release', []
        calls = []
        runner.dock = lambda *args: calls.append(args)
        runtime.driver = runner
        runtime.start()
        for harness in ('codex', 'claude'):
            self.assertIn('THALA_' + harness.upper() + '_BIN=/etc/thala/wp14-' + harness,
                          calls[0])

    def test_failed_lifecycle_probe_reports_contract_mismatch_and_streams(self):
        driver = load_driver()
        runtime = object.__new__(driver.Runtime)
        data = {'job_results': [{'failure_class': 'contract_violation',
                                'mismatch_json': '{"reason":"skills missing"}'}],
                'core.log': 'Core adoption failed', 'logs': {'job@1': {
                    'stderr.log': 'wrapper diagnostic'}}}
        runtime.observe = lambda: data
        with self.assertRaisesRegex(AssertionError, 'skills missing') as raised:
            runtime.wait_for('before injection', lambda: False, timeout=0)
        self.assertIn('Core adoption failed', str(raised.exception))
        self.assertIn('wrapper diagnostic', str(raised.exception))

    def test_uid_nested_helper_summary_is_checked_as_separate_known_invocation(self):
        driver = load_driver()
        parent = 's11_6_wrapper_logs_follow_core_readable_runtime_permissions'
        child = 'common::ci_wrapper_child_runs_wrapper'
        # Real libtest output: the child bypasses Rust's thread-local capture,
        # breaking the parent's pretty result line. Its logfile remains intact.
        output = (f'\nrunning 1 test\ntest {parent} ... \nrunning 1 test\n'
                  f'test {child} ... ok\n\n'
                  'test result: ok. 1 passed; 0 failed; 0 ignored; 0 measured; 50 filtered out;\n'
                  '\nok\n\n'
                  'test result: ok. 1 passed; 0 failed; 0 ignored; 0 measured; 50 filtered out;\n')
        log = 'ok ' + parent + '\n'
        driver.check_libtest_invocation([parent], output, log, 51, [(child,)])
        for bad_output, bad_log, children in (
                (output + output, log, [(child,)]),
                (output, log, []),
                (output.replace(child, 'unrelated'), log, [(child,)]),
                (output.replace('50 filtered', '49 filtered'), log, [(child,)]),
                (output, 'ok unrelated\n', [(child,)]),
                (output, log + log, [(child,)]),
                (output, '', [(child,)])):
            with self.subTest(output=bad_output, log=bad_log), self.assertRaises(AssertionError):
                driver.check_libtest_invocation([parent], bad_output, bad_log, 51, children)

    def test_c8_bootstrap_diagnostics_survive_missing_current_release(self):
        driver = load_driver()
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            for name in ('state', 'run/thala', 'opt/thala/builtin-release', 'claim/wp14/control'):
                (root / name).mkdir(parents=True)
            (root / 'run/thala/instance-id').write_text('bootstrap-instance')
            (root / 'opt/thala/builtin-release/manifest.json').write_text('{}')
            (root / 'claim/wp14/control/paid').write_text('0')
            with sqlite3.connect(root / 'state/state.db') as connection:
                for name in ('jobs', 'job_results', 'process_tree_exits', 'uid_leases',
                             'runtime_instances', 'release_records', 'release_promotions',
                             'image_adoptions', 'dispatch_gates', 'derived_views', 'evidence',
                             'claims', 'candidates', 'budget_ledger'):
                    connection.execute('CREATE TABLE ' + name + ' (id TEXT)')
            connect = sqlite3.connect
            def observed_path(path):
                return root / str(path).lstrip('/')
            def observed_connect(database, **kwargs):
                return connect(database.replace('file:/state/', 'file:' + str(root / 'state') + '/'),
                               **kwargs)
            output = StringIO()
            with patch.object(driver, 'Path', observed_path), \
                    patch.object(driver, 'FIXTURE', root / 'claim/wp14'), \
                    patch.object(driver.sqlite3, 'connect', observed_connect), redirect_stdout(output):
                driver.inside_observe()
            data = json.loads(output.getvalue())
            self.assertIsNone(data['current'])
            self.assertIsNone(data['daemon-ready'])
            self.assertEqual(data['instance'], 'bootstrap-instance')
            self.assertEqual(data['jobs'], [])

    def test_m3_staging_keeps_test_support_core_and_daemon_hooks(self):
        driver = load_driver()
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            compiled = root / 'target/debug'
            compiled.mkdir(parents=True)
            shipped = root / 'shipped'
            shipped.mkdir()
            records = []
            for name in driver.TEST_TARGETS:
                executable = compiled / (name + '-test')
                executable.write_text('test body')
                records.append(dict(reason='compiler-artifact', executable=str(executable),
                                    target=dict(name=name), profile=dict(test=True)))
            for name in ('thala', 'thala-core', 'thala-daemon', 'thala-installer',
                         'thala-fake-harness'):
                for path, flavor in ((compiled / name, 'test_support'),
                                     (shipped / name, 'release')):
                    path.write_text('#!/bin/sh\nprintf \'{"build_flavor":"' + flavor + '"}\\n\'\n')
                    path.chmod(0o755)
            (root / 'artifacts.jsonl').write_text(''.join(json.dumps(r) + '\n' for r in records))
            def staged_path(path):
                path = Path(path)
                if path.is_relative_to('/wp14'):
                    return root / path.relative_to('/wp14')
                if path == Path('/opt/thala/bin'):
                    return shipped
                return path
            remove_tree = driver.shutil.rmtree
            with patch.object(driver.os, 'chown'), patch.object(driver, 'Path', staged_path), \
                    patch.object(driver.shutil, 'rmtree', lambda path: remove_tree(staged_path(path))):
                driver.stage_artifacts()
            for name in ('thala-core', 'thala-daemon'):
                result = driver.run([compiled / name, '--build-info'])
                self.assertEqual(json.loads(result.stdout)['build_flavor'], 'test_support')
            # Release acceptance must still execute the shipped binaries.
            driver.use_shipped_binaries(root=root, shipped=shipped)
            for name in ('thala-core', 'thala-daemon'):
                result = driver.run([compiled / name, '--build-info'])
                self.assertEqual(json.loads(result.stdout)['build_flavor'], 'release')

    def test_m3_uid_invocations_validate_each_summary_and_have_writable_cwd_home(self):
        driver = load_driver()
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            executable = root / 'libtest'
            executable.write_text('''#!/usr/bin/python3
import os, pathlib, sys
ordinary = ['ordinary_body']
ignored = ['root_body', 'other_root_body']
selected = ignored if '--ignored' in sys.argv else ordinary
if '--list' in sys.argv:
    if '--ignored' not in sys.argv: selected = ordinary + ignored
    print(''.join(name + ': test\\n' for name in selected), end='')
else:
    pathlib.Path('cwd-probe').write_text('writable')
    pathlib.Path(os.environ['HOME'], 'home-probe').write_text('isolated')
    if '--skip' not in sys.argv and '--ignored' not in sys.argv: selected += ignored
    if '--logfile' in sys.argv:
        pathlib.Path(sys.argv[sys.argv.index('--logfile') + 1]).write_text(
            ''.join('ok ' + name + '\\n' for name in selected))
    print(''.join('test ' + name + ' ... ok\\n' for name in selected), end='')
    print(f'test result: ok. {len(selected)} passed; 0 failed; 0 ignored; 0 measured; {3 - len(selected)} filtered out;')
''')
            executable.chmod(0o755)
            manifest = root / 'artifacts.json'
            manifest.write_text(json.dumps({'uid': str(executable)}))
            passwd = root / 'passwd'
            passwd.write_text('root:x:0:0::/:/bin/sh\nthala-core:x:23003:23003::/state:/bin/sh\n')
            output = StringIO()
            home = root / 'home'
            home.mkdir()
            original = Path.cwd()
            def suite_path(path):
                if str(path) == '/wp14/artifacts.json':
                    return manifest
                return passwd if str(path) == '/etc/passwd' else Path(path)
            try:
                os.chdir(root)
                with redirect_stdout(output), patch.dict(os.environ, HOME=str(home)), \
                        patch.object(driver, 'Path', suite_path):
                    for selection in ('ordinary', 'root'):
                        with patch.object(driver.os, 'getuid', return_value=(
                                40000 if selection == 'ordinary' else 0), create=True):
                            driver.inside_suite('uid', selection)
            finally:
                os.chdir(original)
            self.assertEqual(output.getvalue().count('WP14 verified test bodies uid:'), 2)
            self.assertFalse((root / 'cwd-probe').exists())
            # Combined output is still invalid as evidence for a single invocation.
            with self.assertRaisesRegex(AssertionError, 'missing/duplicate'):
                driver.check_libtest(['ordinary_body', 'root_body', 'other_root_body'],
                                     output.getvalue())

    def test_missing_driver_is_not_acceptance(self):
        self.assertTrue(Path(__file__).with_name('wp14.py').is_file(),
                        'WP14 executable driver has not been implemented')

    def test_libtest_zero_filtered_ignored_and_missing_body_are_not_green(self):
        driver = load_driver()
        names = ['c5_model_identity', 'c5_unknown_identity']
        good = ('test c5_model_identity ... ok\ntest c5_unknown_identity ... ok\n'
                'test result: ok. 2 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out;\n')
        driver.check_libtest(names, good)
        for bad in (good.replace('2 passed', '0 passed'),
                    good.replace('0 ignored', '1 ignored'),
                    good.replace('c5_unknown_identity ... ok', 'unrelated ... ok'),
                    good.replace('... ok', '... FAILED', 1), good + good):
            with self.subTest(bad=bad), self.assertRaises(AssertionError):
                driver.check_libtest(names, bad)

    def test_daemon_core_hot_restart_cannot_change_job_identity(self):
        driver = load_driver()
        before = dict(job_id='j', attempt=1, generation=3, runtime_instance_id='old',
                      pid=41, process_start_time=42, nonce='n', collected=0)
        driver.same_job(before, before)
        for key in ('job_id', 'attempt', 'generation', 'runtime_instance_id',
                    'pid', 'process_start_time', 'nonce'):
            changed = copy.deepcopy(before)
            changed[key] = 'changed'
            with self.subTest(key=key), self.assertRaises(AssertionError):
                driver.same_job(before, changed)

    def test_recreate_requires_durable_absence_and_uid_clear_before_retry(self):
        driver = load_driver()
        before = dict(job_id='j', attempt=1, runtime_instance_id='old')
        after = dict(job_id='j', attempt=2, runtime_instance_id='new', created_seq=30)
        exit_row = dict(reason='runtime_instance_changed', observed_seq=20)
        lease = dict(processes_cleared_seq=21, released_seq=29)
        driver.confirm_retry(before, after, exit_row, lease)
        for bad_after, bad_exit, bad_lease in (
                ({**after, 'runtime_instance_id': 'old'}, exit_row, lease),
                ({**after, 'attempt': 3}, exit_row, lease),
                ({**after, 'created_seq': 19}, exit_row, lease),
                (after, {**exit_row, 'reason': 'tree_exited'}, lease),
                (after, exit_row, {**lease, 'processes_cleared_seq': None}),
                (after, exit_row, {**lease, 'processes_cleared_seq': 31})):
            with self.subTest(after=bad_after, lease=bad_lease), self.assertRaises(AssertionError):
                driver.confirm_retry(before, bad_after, bad_exit, bad_lease)


class SourceBindingTests(unittest.TestCase):
    def setUp(self):
        self.work = tempfile.TemporaryDirectory(prefix='thala-wp14-source-')
        self.addCleanup(self.work.cleanup)
        self.root = Path(self.work.name)
        self.env = dict(PATH=os.environ['PATH'], HOME=str(self.root),
                        GIT_CONFIG_NOSYSTEM='1', GIT_CONFIG_GLOBAL=os.devnull)
        self.driver = load_driver()
        for args in (('init', '-q'), ('-c', 'user.name=Fixture', '-c',
                                     'user.email=fixture@example.invalid',
                                     'commit', '-q', '--allow-empty', '-m', 'fixture')):
            self.driver.run(['git', '-C', self.root, *args], env=self.env)
        self.tree = self.driver.run(['git', '-C', self.root, 'rev-parse', 'HEAD^{tree}'],
                                    env=self.env).stdout.strip()
        self.runner = object.__new__(self.driver.Driver)
        self.runner.root, self.runner.env = self.root, self.env
        self.runner.release_tag, self.runner.test_tag = 'thala-ci-release', 'thala-ci-test'
        self.labels = {tag: {'org.opencontainers.image.revision': self.tree}
                       for tag in (self.runner.release_tag, self.runner.test_tag)}
        self.runner.inspect_image = lambda tag, flavor: (tag, self.labels[tag])
        self.proof = dict(passwd='same', group='same', packages='same',
                          opt_layout={key: [0o755, 0, 0, ['file', key]]
                                      for key in ('node/bin/node', 'rust/bin/rustc')},
                          scripts='same', entrypoint='same')
        self.builds = {(tag, name): self.tree for tag in self.labels
                       for name in ('thala-core', 'thala-daemon')}
        self.calls = []

        def once(image, *args, **kwargs):
            self.calls.append((image, args))
            value = (dict(source_tree=self.builds[image, Path(args[0]).name])
                     if args[-1] == '--build-info' else self.proof)
            return SimpleNamespace(stdout=json.dumps(value))
        self.runner.once = once

    def test_runtime_base_mismatch_fails_before_building_derivative_images(self):
        driver, runner = self.driver, self.runner
        left = dict(passwd='uid1', group='gid1', packages='packages1',
                    opt_layout={'daemon.default.json': 'sha1',
                                'node/bin/node': [0o755, 0, 0, ['file', 'sha-node']],
                                'rust/cargo/bin/rustc': [0o755, 0, 0, ['file', 'sha-rustc']]},
                    scripts='scripts1', entrypoint='init1')
        right = copy.deepcopy(left)
        runner.once = lambda image, *args, **kwargs: SimpleNamespace(
            stdout=json.dumps(dict(source_tree=self.tree) if args[-1] == '--build-info'
                              else left if image == runner.release_tag else right))
        with redirect_stdout(StringIO()) as output:
            runner.verify_runtime_base()
        self.assertIn('PASS runtime-base', output.getvalue())
        for field in left:
            right = {**left, field: 'different'}
            with self.subTest(field=field), self.assertRaisesRegex(AssertionError, field):
                runner.verify_runtime_base()
        # Counter-examples: replacing rustc or node in ci-test must fail
        for tool in ('rust/cargo/bin/rustc', 'node/bin/node'):
            tampered = copy.deepcopy(left)
            tampered['opt_layout'][tool] = [0o755, 0, 0, ['file', 'tampered-sha']]
            with self.subTest(tampered_tool=tool), self.assertRaisesRegex(AssertionError, 'runtime-base mismatch'):
                driver.check_runtime_base_proof(left, tampered)
        for missing in ('node', 'rust'):
            missing_tool = copy.deepcopy(left)
            missing_tool['opt_layout'] = {k: v for k, v in missing_tool['opt_layout'].items()
                                          if not k.startswith(missing + '/')}
            with self.subTest(missing_toolchain=missing), self.assertRaisesRegex(AssertionError, f'missing {missing} toolchain'):
                driver.check_runtime_base_proof(missing_tool, missing_tool)
        right = {}
        with self.assertRaisesRegex(AssertionError, 'incomplete runtime-base proof'):
            runner.verify_runtime_base()

    def test_wp14_rejects_old_image_source_label_before_derivative_build(self):
        for tag in self.labels:
            with self.subTest(image=tag):
                self.labels[tag]['org.opencontainers.image.revision'] = 'f' * 40
                with self.assertRaisesRegex(AssertionError, 'source tree mismatch'):
                    self.runner.verify_runtime_base()
                self.labels[tag]['org.opencontainers.image.revision'] = self.tree

    def test_wp14_rejects_dirty_worktree_before_inspecting_images(self):
        (self.root / 'untracked-source.rs').write_text('// not the reviewed tree\n')
        self.runner.inspect_image = lambda *_: self.fail('dirty source reached image inspection')
        with self.assertRaisesRegex(AssertionError, 'clean worktree'):
            self.runner.verify_runtime_base()
        self.assertEqual(self.calls, [])

    def test_wp14_rejects_mislabeled_shipping_binary_source(self):
        for key in self.builds:
            with self.subTest(image_binary=key):
                self.builds[key] = 'e' * 40
                with self.assertRaisesRegex(AssertionError, 'build-info source tree mismatch'):
                    self.runner.verify_runtime_base()
                self.builds[key] = self.tree

    def test_wp14_test_compilation_uses_verified_source_tree(self):
        with redirect_stdout(StringIO()):
            self.runner.verify_runtime_base()
        self.assertEqual(self.runner.source_tree, self.tree)
        self.assertEqual({(image, Path(args[0]).name) for image, args in self.calls
                          if args[-1] == '--build-info'}, set(self.builds))
        # The compiler identity must still come from Git if labels are replaced
        # after verification. Intercept Docker at its unavailable build boundary.
        self.runner.labels = {'org.opencontainers.image.revision': 'f' * 40}
        for name in ('Cargo.toml', 'Cargo.lock', 'rust-toolchain.toml'):
            (self.root / name).write_text('fixture input')
        for name in ('crates', 'docs', 'scripts', 'docker', 'config'):
            (self.root / name).mkdir()
        (self.root / 'config/scheduling.json').write_text('fixture scheduling')
        (self.root / 'config/unrelated.json').write_text('unrelated')
        self.runner.work = self.root / 'build'
        self.runner.work.mkdir()
        self.runner.prefix, self.runner.images = 'thala-wp14-source', []

        def docker(*args, **kwargs):
            if args[0] == 'build':
                config = self.runner.work / 'source/config'
                self.assertEqual((config / 'scheduling.json').read_text(), 'fixture scheduling')
                self.assertFalse((config / 'unrelated.json').exists())
                recipe = (self.runner.work / 'suite.Dockerfile').read_text()
                self.assertIn('THALA_BUILD_SOURCE_TREE=' + self.tree + '\n', recipe)
                self.assertNotIn('THALA_BUILD_SOURCE_TREE=' + 'f' * 40, recipe)
                raise OSError('fixture build boundary')
        self.runner.dock = docker
        with self.assertRaisesRegex(OSError, 'fixture build boundary'):
            self.runner.build_images()


class C6Tests(unittest.TestCase):
    def observation(self):
        jobs = [dict(job_id=claim + '-job', claim_id=claim, stage_id=stage,
                     attempt=1, terminal_collected=1, agent_harness=harness)
                for claim, stage, harness in (('wp14-main', 'build', 'codex'),
                                              ('wp14-b', 'unit-gate', 'local'),
                                              ('wp14-c', 'review', 'claude'))]
        results = [dict(job_id=job['job_id'], attempt=1, acceptance='applied',
                        outcome='failed' if index == 0 else 'completed',
                        failure_class='executor_config' if index == 0 else None)
                   for index, job in enumerate(jobs)]
        views = [dict(claim_id=claim, view_json=json.dumps(dict(
            closed=False, rendered=dict(actions=actions)))) for claim, actions in (
                ('wp14-main', ['目前受阻：job recovery 受阻',
                               '請主 agent 處理阻塞：job recovery 受阻']),
                ('wp14-b', ['等待 merge queue 輪次']),
                ('wp14-c', ['請主 agent 核准 ship candidate wp14-c-ship']))]
        return dict(jobs=jobs, job_results=results, derived_views=views, paid=0,
                    uid_leases=[dict(job_id='wp14-b-job', attempt=1, pool='candidate_test')])

    def check_observation(self, data, case='F-C6S3'):
        def poll_once(description, probe):
            result = probe()
            self.assertIsNotNone(result, description)
            return result
        runtime = SimpleNamespace(case=case, observe=lambda: data, wait_for=poll_once)
        load_driver().c6_finished(runtime)

    def test_executor_config_blocks_only_a_while_b_c_jobs_finish_without_claim_closure(self):
        self.check_observation(self.observation())

    def test_c6_rejects_incomplete_failed_or_unapplied_independent_jobs(self):
        for index in (1, 2):
            for field, value in (('terminal_collected', 0), ('outcome', 'failed'),
                                 ('acceptance', 'history_only')):
                data = self.observation()
                table = 'jobs' if field == 'terminal_collected' else 'job_results'
                data[table][index][field] = value
                with self.subTest(claim=index, field=field), self.assertRaises(AssertionError):
                    self.check_observation(data)

    def test_c6_requires_b_c_views_to_advance_without_a_block(self):
        for index in (1, 2):
            for actions in ([], ['等待執行中的 job'], ['目前受阻：job recovery 受阻'],
                            ['等待 merge queue 輪次', '目前受阻：沒有可用的 agent model']):
                data = self.observation()
                data['derived_views'][index]['view_json'] = json.dumps(
                    dict(closed=False, rendered=dict(actions=actions)))
                with self.subTest(claim=index, actions=actions), self.assertRaises(AssertionError):
                    self.check_observation(data)
            data = self.observation()
            del data['derived_views'][index]
            with self.subTest(claim=index, missing=True), self.assertRaises(AssertionError):
                self.check_observation(data)

    def test_c6_rejects_wrong_failure_class_model_block_or_executor_retry(self):
        data = self.observation()
        data['job_results'][0]['failure_class'] = 'timeout'
        with self.assertRaises(AssertionError):
            self.check_observation(data)
        data = self.observation()
        data['derived_views'][0]['view_json'] = json.dumps(dict(rendered=dict(actions=[
            '目前受阻：沒有可用的 agent model', '請主 agent 處理阻塞：沒有可用的 agent model'])))
        with self.assertRaises(AssertionError):
            self.check_observation(data)
        data = self.observation()
        data['jobs'].append({**data['jobs'][0], 'attempt': 2})
        with self.assertRaises(AssertionError):
            self.check_observation(data)

    def test_c6_timeout_keeps_the_same_independent_progress_requirement(self):
        data = self.observation()
        data['job_results'][0]['failure_class'] = 'timeout'
        self.check_observation(data, 'F-C6S5')


@unittest.skipUnless(os.name == 'posix', 'host thala-ctl requires bash on Linux')
class ConsumerMountTests(unittest.TestCase):
    def test_mount_and_up_directory_safety(self):
        root = Path(__file__).resolve().parents[2]
        with tempfile.TemporaryDirectory(prefix="thala-consumer-") as directory:
            host = Path(directory) / "host"
            host.mkdir()
            script = r'''set -eu
source "$REPO/scripts/container/thala-ctl.d/common.sh"
source "$REPO/scripts/container/thala-ctl.d/up.sh"
thala_ctl_preflight_check() { :; }
thala_ctl_disk_guard_check() { :; }
thala_ctl_refuse_9p() { :; }
thala_ctl_refuse_test_image() { :; }
thala_ctl_volumes() { :; }
thala_ctl_wait_healthy() { :; }
thala_ctl_read_volume_key() { printf 'key\ncomplete\n'; }
docker() { if [[ "$1" == inspect ]]; then return 1; fi; return 0; }
thala_ctl_mount_args
printf '%s\n' "${THALA_CTL_MOUNT_ARGS[@]}"
thala_ctl_up_body --fresh --installer-run fixture
'''
            env = {"PATH": os.environ["PATH"], "REPO": str(root),
                   "THALA_HOST_ROOT": str(host), "THALA_IMAGE": "fixture",
                   "THALA_CONTAINER": "fixture"}
            result = subprocess.run(["bash", "-c", script], env=env, text=True, capture_output=True)
            self.assertEqual(result.returncode, 0, result.stderr)
            self.assertIn(f"type=bind,src={host}/monitor-consumer,dst=/run/thala-consumer", result.stdout.splitlines())
            self.assertEqual((host / "monitor-consumer").stat().st_mode & 0o777, 0o755)
            (host / "monitor-consumer").rmdir()
            (host / "monitor-consumer").symlink_to(host / "skills", target_is_directory=True)
            result = subprocess.run(["bash", "-c", script], env=env, text=True, capture_output=True)
            self.assertNotEqual(result.returncode, 0)
            self.assertIn("symlink", result.stdout + result.stderr)


@unittest.skipUnless(os.name == 'posix', 'host thala-ctl requires bash on Linux')
class UpgradeTests(unittest.TestCase):
    # Removing --resume-fresh (or the original installer label) breaks a real
    # thala-ctl up parser after the old container has already been removed.
    def run_upgrade(self, fail_doctor=False, bad_labels=False, freeze='unknown', normalize_fail=False):
        root = Path(__file__).resolve().parents[2]
        with tempfile.TemporaryDirectory(prefix='thala-wp14-upgrade-') as directory:
            work = Path(directory)
            trace = work / 'trace'
            ctl = work / 'ctl'
            ctl.write_text('''#!/usr/bin/env bash
set -eu
printf '%s\\n' "$*" >> "$TRACE"
case "$1" in
up)
  shift
  source "$REPO/scripts/container/thala-ctl.d/up.sh"
  thala_ctl_usage() { echo "FAILED $*"; exit 2; }
  thala_ctl_require() { :; }
  thala_ctl_preflight_check() { :; }
  thala_ctl_disk_guard_check() { :; }
  thala_ctl_refuse_9p() { :; }
  thala_ctl_refuse_test_image() { :; }
  thala_ctl_volumes() { :; }
  thala_ctl_stable_dir() { mkdir -p "$1"; }
  thala_ctl_run_args() { THALA_CTL_RUN_ARGS=(); }
  thala_ctl_mount_args() { THALA_CTL_MOUNT_ARGS=(); }
  thala_ctl_wait_healthy() { :; }
  thala_ctl_read_volume_key() { printf 'key\\ncomplete\\n'; }
  thala_ctl_ok() { echo "OK $*"; }
  thala_ctl_up "$@";;
exec)
  if [[ "$*" == *'doctor --strict'* && "$FAIL_DOCTOR" == 1 ]]; then
    echo 'FAILED doctor'; exit 3
  fi
  if [[ "$*" == *'doctor --json'* ]]; then
    echo '{"entries":[{"kind":"release_rolled_back","detail":"Core health timeout or build mismatch"}]}'; exit 0
  fi
  if [[ "$*" == *'trial freeze status'* ]]; then
    count=$(cat "$TRACE.freeze-queries" 2>/dev/null || echo 0); echo $((count + 1)) > "$TRACE.freeze-queries"
    mode="$FREEZE_STATUS"
    case "$mode" in
      none-then-active) if [[ "$count" -eq 0 ]]; then mode=none; else mode=active; fi;;
      none-then-fail) if [[ "$count" -eq 0 ]]; then mode=none; else mode=fail; fi;;
    esac
    case "$mode" in
      none) echo 'OK thala 命令完成'; echo '  none'; exit 0;;
      fail) echo 'FAILED thala 命令失敗'; exit 3;;
      unknown) echo OK; exit 0;;
      *) echo 'OK thala 命令完成'; echo '  freeze=abc rc_build_id=def rc_subset_fixtures=F-SEC2'; exit 0;;
    esac
  fi
  if [[ "$*" == *'drain --reason upgrade'* ]]; then echo 'opened=true'; fi
  echo OK;;
*) echo OK;;
esac
''')
            ctl.chmod(0o755)
            docker = work / 'docker'
            docker.write_text('''#!/usr/bin/env bash
set -eu
printf 'docker %s\\n' "$*" >> "$TRACE"
case "$1" in
image)
  if [[ "$*" == *thala.control-evidence* && "$BAD_LABELS" != 1 ]]; then echo m5-control-2; exit 0; fi
  if [[ "$BAD_LABELS" == 1 ]]; then echo '{}'; else
    echo '{"org.opencontainers.image.revision":"0123456789012345678901234567890123456789","thala.daemon-protocol":"1","thala.schema-range":"5..=5","thala.monitor-wire":"2","thala.flavor":"ci-release"}'
  fi;;
run) if [[ "$*" == *'--entrypoint /opt/thala/bin/thala-daemon'* && "$*" == *--build-info* ]]; then echo '{"daemon_protocol":1,"monitor_wire":2,"schema_contract":{"range":{"readable_min":5,"readable_max":5,"writable_min":5,"writable_max":5},"migration_target":5}}'; else echo '{"codex":"fixture-1","claude":"fixture-1"}'; fi;;
exec)
  if [[ "$*" == *' thala-normalize '* && "$NORMALIZE_FAIL" == 1 ]]; then echo 'cannot read or correct 1 shared object(s)'; exit 1; fi;;
inspect)
  [[ "$*" == *--format* ]] || exit 1
  if [[ "$*" == *installer-run* ]]; then echo wp14-owner; else echo thala-ci-old; fi;;
*) :;;
esac
''')
            docker.chmod(0o755)
            result = subprocess.run(
                ['bash', str(root / 'scripts/container/thala-ctl.d/upgrade-image.sh'),
                 'thala-ci-new'], capture_output=True, text=True,
                env={'PATH': f'{work}:/usr/bin:/bin', 'HOME': str(work),
                     'THALA_CTL': str(ctl), 'THALA_HOST_ROOT': str(work / 'host'),
                     'THALA_CONTAINER': 'thala-wp14-upgrade', 'REPO': str(root),
                     'TRACE': str(trace), 'FAIL_DOCTOR': str(int(fail_doctor)),
                     'BAD_LABELS': str(int(bad_labels)), 'FREEZE_STATUS': freeze,
                     'NORMALIZE_FAIL': str(int(normalize_fail))})
            return result, trace.read_text().splitlines()

    def test_s17c_10_image_upgrade_full_flow_reuses_label_and_checks_doctor(self):
        result, trace = self.run_upgrade()
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
        self.assertIn('up --resume-fresh --installer-run wp14-owner', trace)
        self.assertIn('exec doctor --strict', trace)
        self.assertIn('exec drain --reopen', trace)
        self.assertLess(trace.index('exec drain --reason upgrade --wait --timeout 120'),
                        next(i for i, value in enumerate(trace) if value.startswith('docker stop ')))

    def test_s17c_10_image_upgrade_doctor_failure_reports_errors_without_reopen(self):
        # Gate persistence after real Healthy promotion is checked in wp14_upgrade.rs.
        # This shell boundary test checks script sequencing and diagnostics only.
        result, trace = self.run_upgrade(fail_doctor=True)
        self.assertNotEqual(result.returncode, 0, result.stdout)
        self.assertIn('exec doctor --strict', trace)
        self.assertNotIn('exec drain --reopen', trace)
        self.assertIn('release_rolled_back', result.stderr)
        self.assertIn('Core health timeout or build mismatch', result.stderr)

    def test_m5_v8_image_upgrade_skips_rc_subset_only_without_active_freeze(self):
        # 明確沒有 active 凍結（M4 的一般升級，F-DR4）：略過 rc-subset，升級照常完成並解除 Drain。
        result, trace = self.run_upgrade(freeze='none')
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
        self.assertNotIn('m5 rc-subset', trace)
        self.assertIn('exec drain --reopen', trace)
        self.assertIn('略過 rc-subset', result.stderr)
        # 輸出無法判讀（不是 none）：照舊必跑 rc-subset，不得當成沒有凍結。
        result, trace = self.run_upgrade(freeze='unknown')
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
        self.assertIn('m5 rc-subset', trace)
        self.assertLess(trace.index('exec doctor --strict'), trace.index('m5 rc-subset'))

    def test_m5_v8_image_upgrade_requeries_freeze_after_doctor(self):
        # 替換前查到 none、排空期間凍結被安裝：doctor 後重新查到 active，必須跑 rc-subset。
        result, trace = self.run_upgrade(freeze='none-then-active')
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
        self.assertIn('m5 rc-subset', trace)
        self.assertLess(trace.index('exec doctor --strict'), trace.index('m5 rc-subset'))
        self.assertNotIn('略過 rc-subset', result.stderr)
        # 重新查詢失敗：不得當成沒有凍結，保留 Drain。
        result, trace = self.run_upgrade(freeze='none-then-fail')
        self.assertNotEqual(result.returncode, 0, result.stdout)
        self.assertIn('無法確認試跑凍結狀態', result.stdout)
        self.assertNotIn('m5 rc-subset', trace)
        self.assertNotIn('exec drain --reopen', trace)

    def test_m5_v8_image_upgrade_normalizes_shared_object_modes_before_stop(self):
        # gc-readback 留下的 pack／info 檔權限會讓新容器的 daemon 拒絕啟動；停止舊容器前必須先正規化。
        # repo 路徑由容器內的 daemon 設定決定（THALA_CONFIG）；腳本經 stdin 寫入容器暫存檔，核對 SHA-256 後才執行。
        result, trace = self.run_upgrade()
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
        normalize = next(i for i, value in enumerate(trace)
                         if value.startswith('docker exec -i --user thala-core ') and ' thala-normalize ' in value)
        stop = next(i for i, value in enumerate(trace) if value.startswith('docker stop '))
        self.assertLess(normalize, stop)
        self.assertIn(' -e THALA_CONFIG=/etc/thala/daemon.json ', trace[normalize])
        self.assertIn('sha256sum -c --status', trace[normalize])
        self.assertRegex(trace[normalize], r' thala-normalize [0-9a-f]{64}$')
        # 正規化失敗：不得停止容器。
        result, trace = self.run_upgrade(normalize_fail=True)
        self.assertNotEqual(result.returncode, 0, result.stdout)
        self.assertIn('無法正規化受管 repo 的共用物件權限', result.stdout)
        self.assertIn('cannot read or correct 1 shared object(s)', result.stdout)
        self.assertFalse(any(value.startswith('docker stop ') for value in trace), trace)

    def test_m5_v8_image_upgrade_refuses_before_stop_when_freeze_status_fails(self):
        result, trace = self.run_upgrade(freeze='fail')
        self.assertNotEqual(result.returncode, 0, result.stdout)
        self.assertIn('無法核對凍結狀態', result.stdout)
        self.assertFalse(any(value.startswith('docker stop ') for value in trace), trace)
        self.assertNotIn('m5 rc-subset', trace)

    def test_s17c_10_image_upgrade_rejects_missing_contract_labels_before_stop(self):
        result, trace = self.run_upgrade(bad_labels=True)
        self.assertNotEqual(result.returncode, 0, result.stdout)
        self.assertFalse(any(value.startswith('docker stop ') for value in trace), trace)


if __name__ == '__main__':
    unittest.main()
