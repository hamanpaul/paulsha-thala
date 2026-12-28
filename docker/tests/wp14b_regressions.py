#!/usr/bin/env python3
"""F-X0a/F-IMG4: host-only fail-closed regressions; no Docker or credentials."""
import copy
import importlib.util
import pathlib
import unittest
import contextlib
import io
import json
import os
import select
import shutil
import sqlite3
import subprocess
import sys
import tempfile
from types import SimpleNamespace
from unittest.mock import patch

sys.path.insert(0, str(pathlib.Path(__file__).resolve().parent))

# Independently transcribed from m4-spec §12.3; do not derive the oracle from
# the driver's list, or deleting a required fixture could silently pass.
SPEC_PROD = ('F-INIT4', 'F-INIT5', 'F-IMG1', 'F-IMG2', 'F-IMG3', 'F-IMG4',
             'F-IMG5', 'F-IMG8', 'F-IMG9', 'F-C8A1', 'F-C8B1', 'F-C8B3',
             'F-C8C1', 'F-C8C2', 'F-VOL1', 'F-VOL3', 'F-REL1',
             'F-CT1', 'F-CT2', 'F-CT3', 'F-CT5', 'F-CT7',
             'F-ISO4', 'F-ISO12', 'F-ISO14', 'F-SNAP6')

# Container drain_discovery: a missing copilot/token source is a completed
# login_status observation, bound for one hour from observed_unix.
COPILOT_OBSERVED_UNIX = 1700000000
COPILOT_LOGIN_FAILURE_UNTIL = COPILOT_OBSERVED_UNIX + 3600


X3_OK_ROW = {'case': 'F-INIT4', 'image_id': 'prod-id', 'refresh_row_present': True,
             'last_started_unix': 1700000300, 'last_ok_unix': 1700000300,
             'last_error_empty': True, 'docker_api_reachable_gate_rows': 0}


class X3ProbeEvidenceTests(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        sys.path.insert(0, str(pathlib.Path(__file__).parent))
        import wp14b, wp14b_cases
        cls.wp14b, cls.cases = wp14b, wp14b_cases

    def row(self, **changes):
        return dict(X3_OK_ROW, **changes)

    def test_probe_succeeded_and_no_gate_passes_even_if_other_cases_never_probed(self):
        short = self.row(case='F-IMG1', last_started_unix=None, last_ok_unix=None,
                         refresh_row_present=False)
        self.wp14b.check_x3_probe([short, self.row()])

    def test_gate_ever_opened_fails_even_when_closed_again(self):
        with self.assertRaisesRegex(AssertionError, 'gate rows'):
            self.wp14b.check_x3_probe([self.row(), self.row(case='F-CT1', docker_api_reachable_gate_rows=1)])

    def test_probe_never_succeeded_fails(self):
        with self.assertRaisesRegex(AssertionError, 'never succeeded'):
            self.wp14b.check_x3_probe([self.row(last_ok_unix=None)])

    def test_missing_or_unreadable_evidence_fails_closed(self):
        with self.assertRaisesRegex(AssertionError, 'missing'):
            self.wp14b.check_x3_probe([])
        with self.assertRaisesRegex(AssertionError, 'unreadable'):
            self.wp14b.check_x3_probe([self.row(), {'case': 'F-VOL1', 'error': 'gone'}])

    def test_host_reports_x3_failure_as_f_x0a_fail_with_reason(self):
        helper = ProdRerunTests('test_x0_success_requires_complete_results_and_cleanup')
        helper.setUpClass()
        for rows, reason in (([], 'missing'), ([X3_OK_ROW | {'docker_api_reachable_gate_rows': 2}], 'gate rows'),
                             ([X3_OK_ROW | {'last_ok_unix': None}], 'never succeeded')):
            driver = helper.host_driver()
            driver.evidence['x3_docker_api_probe'] = rows
            status, evidence, output = helper.run_host(driver, lambda *_: None)
            self.assertEqual(status, 1)
            self.assertEqual(evidence['result'], 'FAIL')
            self.assertNotIn('PASS F-X0a', output)
            self.assertIn(reason, ' '.join(evidence['errors']))
            self.assertEqual(evidence['x3_docker_api_probe'], rows)

    def test_in_container_reader_counts_closed_gate_rows_and_rejects_symlink(self):
        with tempfile.TemporaryDirectory() as directory:
            path = pathlib.Path(directory) / 'state.db'
            db = sqlite3.connect(path)
            db.executescript('''CREATE TABLE refresh_freshness(kind TEXT PRIMARY KEY, last_started_unix INTEGER,
                last_ok_unix INTEGER, last_error TEXT);
                CREATE TABLE dispatch_gates(gate_id TEXT, reason TEXT, origin TEXT, detail TEXT,
                opened_seq INTEGER, closed_seq INTEGER);
                INSERT INTO dispatch_gates VALUES('a','drain','operator','',1,NULL);''')
            db.commit()

            def read(target=path):
                out = io.StringIO()
                with contextlib.redirect_stdout(out):
                    self.cases.x3_probe_state(str(target))
                return json.loads(out.getvalue())
            self.assertEqual(read(), {'refresh_row_present': False, 'last_started_unix': None,
                                      'last_ok_unix': None, 'last_error_empty': True,
                                      'docker_api_reachable_gate_rows': 0})
            db.executescript('''INSERT INTO refresh_freshness VALUES('docker_api_probe',5,5,NULL);
                INSERT INTO dispatch_gates VALUES('b','docker_api_reachable','daemon','',2,3);''')
            db.commit()
            got = read()
            self.assertEqual((got['last_started_unix'], got['last_ok_unix'], got['last_error_empty'],
                              got['docker_api_reachable_gate_rows']), (5, 5, True, 1))
            link = pathlib.Path(directory) / 'link.db'
            link.symlink_to(path)
            with self.assertRaises(AssertionError):
                read(link)
            db.close()

    def fake_runtime(self, states, case='F-INIT4'):
        cases = self.cases
        driver = SimpleNamespace(evidence={'x3_docker_api_probe': []}, release='prod-id',
                                 suite='suite-id', x3_wait_pending=True)
        runtime = object.__new__(cases.Runtime)
        runtime.driver, runtime.case = driver, case
        queue = list(states)

        def read():
            item = queue.pop(0) if len(queue) > 1 else queue[0]
            if isinstance(item, Exception):
                raise item
            return dict(item)
        runtime.x3_read = read
        runtime.exec = lambda *a, **k: SimpleNamespace(stdout='{"docker_probe_secs": 300}')
        return runtime, driver

    def test_collect_waits_once_for_first_probe_then_records_it(self):
        none = {'refresh_row_present': False, 'last_started_unix': None, 'last_ok_unix': None,
                'last_error_empty': True, 'docker_api_reachable_gate_rows': 0}
        done = dict(none, refresh_row_present=True, last_started_unix=9, last_ok_unix=9)
        runtime, driver = self.fake_runtime([none, none, done])
        with patch.object(self.cases.time, 'sleep') as sleep:
            runtime.collect_x3()
        self.assertEqual(sleep.call_count, 2)
        self.assertEqual(driver.evidence['x3_docker_api_probe'][0]['last_ok_unix'], 9)
        self.assertEqual(driver.evidence['x3_docker_api_probe'][0]['image_id'], 'prod-id')
        self.assertFalse(driver.x3_wait_pending)

    def test_wait_is_bounded_and_not_repeated(self):
        none = {'refresh_row_present': False, 'last_started_unix': None, 'last_ok_unix': None,
                'last_error_empty': True, 'docker_api_reachable_gate_rows': 0}
        runtime, driver = self.fake_runtime([none])
        clock = iter([0, 1, 10 ** 6, 10 ** 6])
        with patch.object(self.cases.time, 'sleep'), \
                patch.object(self.cases.time, 'monotonic', side_effect=lambda: next(clock)):
            runtime.collect_x3()
        self.assertIsNone(driver.evidence['x3_docker_api_probe'][0]['last_ok_unix'])
        with patch.object(self.cases.time, 'sleep') as sleep:
            runtime.case = 'F-CT1'
            runtime.collect_x3()
        sleep.assert_not_called()

    def test_later_read_failure_keeps_earlier_good_record(self):
        good = {'refresh_row_present': True, 'last_started_unix': 1, 'last_ok_unix': 1,
                'last_error_empty': True, 'docker_api_reachable_gate_rows': 0}
        runtime, driver = self.fake_runtime([good])
        runtime.collect_x3()
        runtime.x3_read = lambda: (_ for _ in ()).throw(RuntimeError('container gone'))
        runtime.collect_x3(wait=False)
        rows = driver.evidence['x3_docker_api_probe']
        self.assertEqual(len(rows), 1)
        self.assertNotIn('error', rows[0])
        runtime.case = 'F-VOL1'
        runtime.collect_x3(wait=False)
        self.assertIn('container gone', driver.evidence['x3_docker_api_probe'][1]['error'])


class ProdRerunTests(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        path = pathlib.Path(__file__).with_name('wp14b.py')
        cls.module = None
        if path.exists():
            spec = importlib.util.spec_from_file_location('wp14b', path)
            cls.module = importlib.util.module_from_spec(spec)
            spec.loader.exec_module(cls.module)

    def driver(self):
        self.assertIsNotNone(self.module, 'F-X0a prod driver is missing')
        return self.module

    def host_driver(self):
        driver = object.__new__(self.driver().Driver)
        driver.release = 'prod-id'
        driver.suite = 'suite-id'
        driver.evidence = {'prod': {'image_id': 'prod-id'}, 'ci_release': {},
                           'fixtures': [], 'errors': [],
                           'x3_docker_api_probe': [X3_OK_ROW]}
        driver.verify_inputs = lambda: None
        driver.build_images = lambda: None
        driver.root_test = lambda name: None
        driver.close = lambda: None
        return driver

    def run_host(self, driver, execute):
        output = io.StringIO()
        with patch.object(self.driver(), 'Driver', return_value=driver), \
                patch.object(self.driver(), 'execute_fixture', side_effect=execute), \
                contextlib.redirect_stdout(output):
            status = self.driver().host('prod', 'release')
        evidence = json.loads(next(line.removeprefix('EVIDENCE ') for line in
                                   output.getvalue().splitlines() if line.startswith('EVIDENCE ')))
        return status, evidence, output.getvalue()

    def test_x0_type_error_same_job_never_reports_pass(self):
        import wp14
        driver = self.host_driver()
        before = dict(job_id='gate', attempt=1, generation=1, runtime_instance_id='r',
                      pid=17, process_start_time=19, nonce='n')
        status, evidence, output = self.run_host(driver, lambda *_: wp14.same_job(before, None))
        self.assertEqual(status, 1)
        self.assertEqual(evidence['result'], 'FAIL')
        self.assertNotIn('PASS F-X0a', output)
        self.assertTrue(evidence['errors'])
        self.assertEqual(len(evidence['fixtures']), 26)
        self.assertTrue(any(row['result'] == 'FAIL' for row in evidence['fixtures']))

    def test_x0_unexpected_prerequisite_and_cleanup_exceptions_emit_failed_evidence(self):
        for phase in ('verify_inputs', 'close'):
            driver = self.host_driver()
            def broken():
                raise TypeError('unexpected ' + phase)
            setattr(driver, phase, broken)
            with self.subTest(phase=phase):
                status, evidence, output = self.run_host(driver, lambda *_: None)
                self.assertEqual(status, 1)
                self.assertEqual(evidence['result'], 'FAIL')
                self.assertTrue(evidence['errors'])
                self.assertNotIn('PASS F-X0a', output)

    def test_x0_success_requires_complete_results_and_cleanup(self):
        status, evidence, output = self.run_host(self.host_driver(), lambda *_: None)
        self.assertEqual(status, 0)
        self.assertEqual(evidence['result'], 'PASS')
        self.assertIn('PASS F-X0a', output)
        self.driver().check_results(evidence['fixtures'])

    def test_img_docker_mounts_are_readonly_directories_and_disable_bytecode(self):
        import wp14b_cases
        driver = self.host_driver()
        driver.root = pathlib.Path(__file__).resolve().parents[2]
        driver.prefix = 'thala-wp14-regression'
        driver.containers = []
        calls = []
        driver.dock = lambda *args, **kw: (calls.append(args) or SimpleNamespace(stdout=''))
        with patch.object(wp14b_cases, 'discover_image'):
            wp14b_cases.execute_fixture(driver, 'F-IMG4')
        args = calls[0]
        self.assertIn('PYTHONDONTWRITEBYTECODE=1', args)
        for index, value in enumerate(args):
            if value == '--mount':
                mount = dict(part.split('=', 1) for part in args[index + 1].split(',') if '=' in part)
                if mount['type'] == 'bind':
                    self.assertTrue(pathlib.Path(mount['src']).is_dir(), args)
                    self.assertIn('readonly', args[index + 1].split(','))

    def test_ct_prod_fixtures_are_executed_on_real_runtime(self):
        # Routing a real-resource fixture to uid's self-built layout must fail.
        import wp14b_cases
        for name in ('F-CT1', 'F-CT2', 'F-CT3', 'F-ISO14'):
            with self.subTest(fixture=name):
                self.assertNotIn(name, self.driver().ROOT_TESTS)
                with patch.object(wp14b_cases, 'Runtime', side_effect=RuntimeError('prod runtime reached')):
                    with self.assertRaisesRegex(RuntimeError, 'prod runtime reached'):
                        wp14b_cases.execute_fixture(self.host_driver(), name)

    def test_ct_permission_probe_rejects_readable_real_resource(self):
        # The same probe used inside the leased gate must reject an accessible DB.
        import wp14b_probe
        with tempfile.TemporaryDirectory() as directory:
            database = pathlib.Path(directory) / 'state.db'
            database.write_bytes(b'production state')
            with self.assertRaisesRegex(AssertionError, 'state'):
                wp14b_probe.probe('F-CT1', state_db=database)

    def test_ct_permission_probe_rejects_connectable_real_socket(self):
        import wp14b_probe
        # Transport is the only substitute: pure host regressions also run in
        # sandboxes that forbid socket(). The real probe must reject a successful
        # connect, and must not confuse a missing endpoint with access denial.
        with patch.object(wp14b_probe.socket, 'socket') as transport:
            connection = transport.return_value.__enter__.return_value
            connection.connect.return_value = None
            with self.assertRaisesRegex(AssertionError, 'socket'):
                wp14b_probe.probe('F-CT2')
            connection.connect.side_effect = FileNotFoundError(2, 'missing')
            with self.assertRaises(AssertionError):
                wp14b_probe.probe('F-CT2')
            connection.connect.side_effect = PermissionError(13, 'denied')
            self.assertEqual(wp14b_probe.probe('F-CT2')['socket_errno'], 13)

    def test_iso14_rejects_shared_groups_and_wrong_primary_gid(self):
        import wp14b_probe
        valid = 'Uid:\t24300\t24300\t24300\t24300\nGid:\t24300\t24300\t24300\t24300\nGroups:\t\n'
        wp14b_probe.check_groups(valid, 24300)
        for bad in (valid.replace('Groups:\t', 'Groups:\t23003'),
                    valid.replace('Gid:\t24300', 'Gid:\t23003')):
            with self.assertRaises(AssertionError):
                wp14b_probe.check_groups(bad, 24300)

    def test_img_discovery_requires_each_absent_harness_record(self):
        import wp14b_cases
        self.assertTrue(hasattr(wp14b_cases, 'check_image_discovery'), 'image discovery oracle missing')
        body = {'discovered': [
            {'harness': 'codex', 'cli_present': True, 'version': 'codex-cli 0.162.1'},
            {'harness': 'claude', 'cli_present': True, 'version': '2.1.300'},
            {'harness': 'copilot', 'cli_present': True, 'version': "GitHub Copilot CLI 1.0.92.\nRun 'copilot update' to check for updates.",
             'login': 'logged_out', 'signals': ['cli_version', 'login_status'],
             'observed_unix': COPILOT_OBSERVED_UNIX,
             'login_failure_valid_until_unix': COPILOT_LOGIN_FAILURE_UNTIL},
            {'harness': 'agy', 'cli_present': False, 'version': None, 'signals': ['cli_version']},
            {'harness': 'pi', 'cli_present': False, 'version': None, 'signals': ['cli_version']}]}
        wp14b_cases.check_image_discovery(body, 'agy,pi')
        bad = copy.deepcopy(body)
        bad['discovered'][2] = dict(body['discovered'][0])
        with self.assertRaises(AssertionError):
            wp14b_cases.check_image_discovery(bad, 'agy,pi')
        bad = copy.deepcopy(body)
        bad['discovered'][3]['cli_present'] = True
        with self.assertRaises(AssertionError):
            wp14b_cases.check_image_discovery(bad, 'agy,pi')

    def test_runtime_sources_stay_readonly_and_disable_bytecode(self):
        import wp14b_cases
        driver = self.host_driver()
        driver.prefix = 'thala-wp14-regression'
        driver.root = pathlib.Path(__file__).resolve().parents[2]
        driver.containers = []
        calls = []
        driver.dock = lambda *args, **kwargs: calls.append(args)
        runtime = object.__new__(wp14b_cases.Runtime)
        runtime.driver, runtime.case, runtime.name = driver, 'F-CT1', 'thala-wp14-regression-ct1'
        runtime.mounts = driver.source_mounts()
        runtime.ready = lambda: None
        runtime.start()
        args = calls[0]
        self.assertIn('PYTHONDONTWRITEBYTECODE=1', args)
        for index, arg in enumerate(args):
            if arg == '--mount':
                self.assertEqual(args[index + 1].split(',').count('readonly'), 1)

    def test_ct_permission_probe_rejects_writable_release(self):
        import wp14b_probe
        with tempfile.TemporaryDirectory() as directory:
            releases = pathlib.Path(directory)
            build = releases / 'build-prod'
            build.mkdir()
            (build / 'thala-core').write_bytes(b'production core')
            (releases / 'current').symlink_to(build.name)
            with self.assertRaisesRegex(AssertionError, 'release'):
                wp14b_probe.probe('F-CT3', releases=releases)

    def test_x0_sha256_mismatch_fails_for_every_shipping_path(self):
        driver = self.driver()
        prod = {'/opt/thala/bin/thala': 'a' * 64,
                '/opt/thala/builtin-release/thala-core': 'b' * 64}
        driver.check_sha256(prod, dict(prod))
        for path in prod:
            changed = dict(prod, **{path: 'c' * 64})
            with self.subTest(path=path), self.assertRaises(AssertionError):
                driver.check_sha256(prod, changed)
        with self.assertRaises(AssertionError):
            driver.check_sha256(prod, {'/opt/thala/bin/thala': 'a' * 64})
        with self.assertRaises(AssertionError):
            driver.check_sha256({}, {})

    def test_x0_non_prod_flavor_fails_even_with_matching_revision(self):
        driver = self.driver()
        record = {'Id': 'sha256:' + 'a' * 64, 'Config': {'Labels': {
            'thala.flavor': 'prod', 'org.opencontainers.image.revision': 'b' * 40,
            'thala.harness-absent': ''}}}
        driver.check_image(record, 'prod', 'b' * 40)
        for flavor in ('ci-release', 'ci-test', '', None):
            changed = copy.deepcopy(record)
            changed['Config']['Labels']['thala.flavor'] = flavor
            with self.subTest(flavor=flavor), self.assertRaises(AssertionError):
                driver.check_image(changed, 'prod', 'b' * 40)
        with self.assertRaises(AssertionError):
            driver.check_image(record, 'prod', 'c' * 40)

    def test_x0_required_fixture_cannot_be_deferred_missing_or_duplicated(self):
        driver = self.driver()
        rows = [{'fixture': name, 'result': 'PASS', 'image_id': 'prod-id',
                 'flavor': 'prod'} for name in SPEC_PROD]
        driver.check_results(rows)
        for name in SPEC_PROD:
            changed = copy.deepcopy(rows)
            next(row for row in changed if row['fixture'] == name)['result'] = 'DEFERRED'
            with self.subTest(fixture=name), self.assertRaises(AssertionError):
                driver.check_results(changed)
        for bad in (rows[:-1], rows + rows[:1]):
            with self.assertRaises(AssertionError):
                driver.check_results(bad)
        changed = copy.deepcopy(rows)
        changed[0]['flavor'] = 'ci-test'
        with self.assertRaises(AssertionError):
            driver.check_results(changed)

    def test_img4_hashes_actual_agy_executable(self):
        import hashlib
        import wp14b_cases
        with tempfile.TemporaryDirectory() as directory:
            bin_dir = pathlib.Path(directory)
            (bin_dir / 'agy').write_bytes(b'wrapper')
            (bin_dir / 'agy-real').write_bytes(b'executable')
            self.assertEqual(wp14b_cases.agy_executable_sha256(bin_dir),
                             hashlib.sha256(b'executable').hexdigest())
            (bin_dir / 'agy-real').unlink()
            with self.assertRaises(FileNotFoundError):
                wp14b_cases.agy_executable_sha256(bin_dir)

    def test_prod_versions_accept_new_release_and_verify_agy_digest(self):
        driver = self.driver()
        manifest = {name: name + ' 9.8.7' for name in ('codex', 'claude', 'agy', 'pi', 'copilot')}
        digest = 'a' * 64
        driver.check_versions(manifest, dict(manifest), {}, flavor='prod',
                              agy_record=digest, agy_actual=digest)
        with self.assertRaises(AssertionError):
            driver.check_versions(manifest, dict(manifest, agy='agy 9.8.8'), {}, flavor='prod',
                                  agy_record=digest, agy_actual=digest)
        with self.assertRaises(AssertionError):
            driver.check_versions(manifest, dict(manifest), {}, flavor='prod',
                                  agy_record=digest, agy_actual='b' * 64)

    def test_img4_rejects_manifest_and_lockfile_drift(self):
        driver = self.driver()
        root = pathlib.Path(__file__).resolve().parents[2]
        import json
        lock = json.loads((root / 'docker/harness/package-lock.json').read_text())
        manifest = {'codex': 'codex-cli 0.162.1', 'claude': '2.1.300 (Claude Code)',
                    'agy': 'agy 1.3.5', 'pi': 'pi 0.1.0', 'copilot': "GitHub Copilot CLI 1.0.92.\nRun 'copilot update' to check for updates."}
        locked_versions = {'COPILOT_VERSION': '1.0.92'}
        driver.check_versions(manifest, dict(manifest), lock, locked_versions=locked_versions)
        wrong = dict(manifest, codex='codex-cli 0.162.10')
        with self.assertRaises(AssertionError):
            driver.check_versions(wrong, wrong, lock, locked_versions=locked_versions)
        with self.assertRaises(AssertionError):
            driver.check_versions(manifest, dict(manifest, pi='pi 0.2.0'), lock,
                                  locked_versions=locked_versions)
        with self.assertRaises(AssertionError):
            driver.check_versions(manifest, dict(manifest, copilot='copilot 1.0.93'), lock,
                                  locked_versions=locked_versions)
        changed = copy.deepcopy(lock)
        changed['packages']['node_modules/@openai/codex-linux-x64']['version'] = '0.162.2-linux-x64'
        with self.assertRaises(AssertionError):
            driver.check_versions(manifest, manifest, changed, locked_versions=locked_versions)

    def test_img9_inventory_hashes_helpers_without_build_info_calls(self):
        import hashlib
        driver = self.driver()
        paths = []
        contents = {}
        with tempfile.TemporaryDirectory() as directory:
            root = pathlib.Path(directory)
            for name in ('thala-core', 'thala-isolation-probe', 'thala-judgment-proxy'):
                path = root / name
                contents[path] = b'\x7fELF' + name.encode()
                path.write_bytes(contents[path])
                path.chmod(0o555)
                paths.append(path)
            calls = []

            def run(args):
                calls.append([str(arg) for arg in args])
                return SimpleNamespace(stdout=json.dumps({'build_flavor': 'release'}))

            with patch.object(driver.wp14, 'run', side_effect=run):
                hashes, builds = driver.inventory_elf(paths)
            expected = {str(path): hashlib.sha256(contents[path]).hexdigest() for path in paths}
            self.assertEqual(hashes, expected)
            self.assertEqual(set(builds), {str(paths[0])})
            self.assertEqual(calls, [[str(paths[0]), '--build-info']])
            driver.check_helper_executables(root)
            paths[1].chmod(0o755)
            with self.assertRaises(AssertionError):
                driver.check_helper_executables(root)
            paths[1].chmod(0o555)
            paths[2].unlink()
            with self.assertRaises(AssertionError):
                driver.check_helper_executables(root)
        driver.check_sha256(hashes, dict(hashes))
        with self.assertRaises(AssertionError):
            driver.check_sha256(hashes, {key: value for key, value in hashes.items()
                                          if key != str(paths[1])})

    def test_c8b1_cancel_collection_uses_existing_history_only_outcome_contract(self):
        driver = self.driver()
        self.assertTrue(hasattr(driver, 'check_cancel_collection'), 'cancel collection oracle missing')
        driver.check_cancel_collection([{'outcome': 'failed', 'acceptance': 'history_only'}], [('claim_rejected',)])
        for results, requests in (([], [('claim_rejected',)]),
                                  ([{'outcome': 'completed'}], [('claim_rejected',)]),
                                  ([{'outcome': 'failed', 'acceptance': 'history_only'}], [])):
            with self.assertRaises(AssertionError):
                driver.check_cancel_collection(results, requests)

    def test_snap6_missing_credentials_use_valid_profile_without_harness_dispatch(self):
        self.driver()
        import wp14b_cases
        self.assertTrue(hasattr(wp14b_cases, 'configuration'), 'prod fixture configuration missing')
        default = {'harness_tables': [{'harness': 'codex', 'dispatch_enabled': True}],
                   'inherited_env': {'PATH': '/opt/harness/bin:/usr/bin'}, 'api_profiles': []}
        config = wp14b_cases.configuration(default, 'F-SNAP6')
        self.assertFalse(config['harness_tables'][0]['dispatch_enabled'])
        self.assertTrue(default['harness_tables'][0]['dispatch_enabled'])
        self.assertEqual(config['api_profiles'][0]['base_url'], 'http://127.0.0.1:9/v1')
        self.assertEqual(config['api_profiles'][0]['key_file'], 'wp14b-missing.key')
        self.assertEqual(config['api_budget_limits'], {'wp14b-fixture': 0})

    def test_img_discovery_profiles_use_m5_anthropic_and_match_snapshot(self):
        # F-IMG2/4/8 and F-SNAP6 share configuration(). M5 rejects lite_llm at
        # DaemonConfig::validate, so the declared profile must be Anthropic.
        # A single non-Vertex profile still publishes its models when the key is
        # absent; check_snapshot compares pi available_models to that same list.
        import wp14b_cases
        default = {'harness_tables': [{'harness': 'codex', 'dispatch_enabled': True}],
                   'inherited_env': {'PATH': '/usr/bin:/bin'},
                   'api_profiles': [{'profile': 'anthropic', 'endpoint': 'anthropic',
                                     'models': ['claude-haiku-5-5']}]}
        tables = [
            {'harness': 'codex', 'models': ['codex'], 'skill_support': 'unknown',
             'dispatch_enabled': False},
            {'harness': 'claude', 'models': ['claude'], 'skill_support': 'unknown',
             'dispatch_enabled': False},
            {'harness': 'agy', 'models': ['agy'], 'skill_support': 'unknown',
             'dispatch_enabled': False},
            {'harness': 'pi', 'models': ['harness-table-model'], 'skill_support': 'unknown',
             'dispatch_enabled': False},
            {'harness': 'copilot', 'models': ['copilot'], 'skill_support': 'unknown',
             'dispatch_enabled': False},
        ]
        versions = {'codex': 'codex-cli 0.162.1', 'claude': '2.1.300 (Claude Code)',
                    'agy': 'agy 1.3.5', 'pi': '1.3.0',
                    'copilot': "GitHub Copilot CLI 1.0.92.\nRun 'copilot update' to check for updates."}
        for case in ('F-IMG2', 'F-IMG4', 'F-IMG8', 'F-SNAP6'):
            with self.subTest(case=case):
                config = wp14b_cases.configuration(json.loads(json.dumps(default)), case)
                self.assertEqual(len(config['api_profiles']), 1, config['api_profiles'])
                profile = config['api_profiles'][0]
                self.assertEqual(profile['endpoint'], 'anthropic', profile)
                self.assertNotIn('lite_llm', json.dumps(config))
                self.assertEqual(profile['profile'], 'wp14b-fixture')
                self.assertEqual(profile['models'], ['wp14b-fixture'])
                self.assertNotEqual(profile['models'], tables[3]['models'])
                self.assertEqual(profile['base_url'], 'http://127.0.0.1:9/v1')
                self.assertNotIn('api.anthropic.com', profile['base_url'])
                self.assertEqual(profile['key_file'], 'wp14b-missing.key')
                self.assertEqual(profile['unit_kind'], 'kilo_tokens')
                self.assertGreater(profile['reserve_units_per_job'], 0)
                self.assertGreater(profile['budget_version'], 0)
                self.assertEqual(config['api_budget_limits'], {profile['profile']: 0})
                self.assertTrue(all(not row['dispatch_enabled'] for row in config['harness_tables']))
                self.assertTrue(default['harness_tables'][0]['dispatch_enabled'])
                body = {'discovered': [
                    {'harness': 'codex', 'cli_present': True, 'version': versions['codex'],
                     'available_models': ['codex'], 'login': 'logged_out',
                     'quota_readable': False, 'skill_support': 'unknown'},
                    {'harness': 'claude', 'cli_present': True, 'version': versions['claude'],
                     'available_models': ['claude'], 'login': 'logged_out',
                     'quota_readable': False, 'skill_support': 'unknown'},
                    {'harness': 'agy', 'cli_present': True, 'version': versions['agy'],
                     'available_models': ['agy'], 'login': 'unknown',
                     'quota_readable': False, 'skill_support': 'unknown'},
                    {'harness': 'pi', 'cli_present': True, 'version': versions['pi'],
                     'available_models': list(profile['models']), 'login': 'logged_out',
                     'quota_readable': False, 'skill_support': 'unknown'},
                    {'harness': 'copilot', 'cli_present': True, 'version': versions['copilot'],
                     'available_models': ['copilot'], 'login': 'logged_out',
                     'signals': ['cli_version', 'login_status'],
                     'observed_unix': COPILOT_OBSERVED_UNIX,
                     'login_failure_valid_until_unix': COPILOT_LOGIN_FAILURE_UNTIL,
                     'quota_readable': False, 'skill_support': 'unknown'},
                ]}
                wp14b_cases.check_snapshot(body, tables, versions, config['api_profiles'])
                drifted = copy.deepcopy(body)
                next(row for row in drifted['discovered'] if row['harness'] == 'pi'
                     )['available_models'] = list(tables[3]['models'])
                with self.assertRaises(AssertionError):
                    wp14b_cases.check_snapshot(drifted, tables, versions, config['api_profiles'])
        kept = wp14b_cases.configuration(json.loads(json.dumps(default)), 'F-IMG1')
        self.assertEqual(kept['api_profiles'], default['api_profiles'])

    def test_build_sh_rejects_partial_vendor_sources(self):
        import os
        import subprocess
        root = pathlib.Path(__file__).resolve().parents[2]
        test_home = tempfile.TemporaryDirectory()
        self.addCleanup(test_home.cleanup)
        base_env = dict(os.environ, PATH='/usr/bin:/bin', HOME=test_home.name,
                        XDG_CONFIG_HOME=test_home.name)
        env = dict(base_env, THALA_AGY_FILE='')
        result = subprocess.run(
            ['bash', str(root / 'docker/build.sh'), '--target', 'prod', '--tag', 'thala-test:reject'],
            capture_output=True, text=True, env=env, cwd=str(root))
        self.assertEqual(result.returncode, 2)
        self.assertIn('THALA_AGY_FILE is required', result.stderr)
        # m4-wp14-vendor-rulings: pi is installed from docker/harness/package-lock.json;
        # the retired URL inputs are refused outright instead of meaning "absent".
        for bad_env in ({'THALA_PI_URL': 'https://example.invalid/pi', 'THALA_PI_SHA256': ''},
                        {'THALA_PI_URL': '', 'THALA_PI_SHA256': 'b' * 64}):
            env = dict(base_env, THALA_AGY_URL='', THALA_AGY_SHA256='', **bad_env)
            result = subprocess.run(
                ['bash', str(root / 'docker/build.sh'), '--target', 'prod', '--tag', 'thala-test:reject'],
                capture_output=True, text=True, env=env, cwd=str(root)
            )
            self.assertEqual(result.returncode, 2, f"expected exit 2 for {bad_env}, got {result.returncode}")
            self.assertIn('THALA_PI_URL/THALA_PI_SHA256 are retired', result.stderr)

    def test_check_versions_absent_label_matches_manifest_and_actual_binaries(self):
        driver = self.driver()
        root = pathlib.Path(__file__).resolve().parents[2]
        import json
        lock = json.loads((root / 'docker/harness/package-lock.json').read_text())
        base_manifest = {'codex': 'codex-cli 0.162.1', 'claude': '2.1.300 (Claude Code)',
                         'copilot': "GitHub Copilot CLI 1.0.92.\nRun 'copilot update' to check for updates."}
        locked_versions = {'COPILOT_VERSION': '1.0.92'}

        # 缺少 agy、pi 時，copilot 仍必須出現在精確 manifest 與 binary 集合。
        driver.check_versions(base_manifest, dict(base_manifest), lock, absent='agy,pi',
                              locked_versions=locked_versions)

        # 2. If manifest contains agy but label declares agy absent -> FAIL (declared absent but exists)
        manifest_with_agy = dict(base_manifest, agy='agy 1.3.5')
        with self.assertRaises(AssertionError):
            driver.check_versions(manifest_with_agy, dict(base_manifest), lock, absent='agy,pi',
                                  locked_versions=locked_versions)

        # 3. If actual contains agy but label declares agy absent -> FAIL (declared absent but exists)
        with self.assertRaises(AssertionError):
            driver.check_versions(base_manifest, manifest_with_agy, lock, absent='agy,pi',
                                  locked_versions=locked_versions)

        # 4. If label does not declare absent (absent=''), but manifest misses agy & pi -> FAIL (drift)
        with self.assertRaises(AssertionError):
            driver.check_versions(base_manifest, dict(base_manifest), lock, absent='',
                                  locked_versions=locked_versions)

        # 5. Unauthorized absent harness (e.g. codex cannot be absent) -> FAIL
        with self.assertRaises(AssertionError):
            driver.check_versions(base_manifest, dict(base_manifest), lock, absent='codex',
                                  locked_versions=locked_versions)

    def test_check_image_verifies_harness_absent_label(self):
        driver = self.driver()
        record = {'Id': 'sha256:' + 'a' * 64, 'Config': {'Labels': {
            'thala.flavor': 'prod', 'org.opencontainers.image.revision': 'b' * 40,
            'thala.harness-absent': 'agy,pi'}}}
        driver.check_image(record, 'prod', 'b' * 40)

        # Missing thala.harness-absent label on prod -> FAIL
        no_label = copy.deepcopy(record)
        del no_label['Config']['Labels']['thala.harness-absent']
        with self.assertRaises(AssertionError):
            driver.check_image(no_label, 'prod', 'b' * 40)

        # Unauthorized absent harness -> FAIL
        bad_absent = copy.deepcopy(record)
        bad_absent['Config']['Labels']['thala.harness-absent'] = 'codex'
        with self.assertRaises(AssertionError):
            driver.check_image(bad_absent, 'prod', 'b' * 40)

    def test_check_snapshot_verifies_absent_harness_reported_honestly(self):
        import wp14b_cases
        tables = [
            {'harness': 'codex', 'models': ['codex'], 'skill_support': 'unknown'},
            {'harness': 'claude', 'models': ['claude'], 'skill_support': 'unknown'},
            {'harness': 'agy', 'models': ['agy'], 'skill_support': 'unknown'},
            {'harness': 'pi', 'models': ['pi'], 'skill_support': 'unknown'},
            {'harness': 'copilot', 'models': ['copilot'], 'skill_support': 'unknown',
             'dispatch_enabled': False},
        ]
        versions = {'codex': 'codex-cli 0.162.1', 'claude': '2.1.300 (Claude Code)',
                    'copilot': "GitHub Copilot CLI 1.0.92.\nRun 'copilot update' to check for updates."}
        profiles = [{'models': ['wp14b-fixture']}]

        # Honest discovery: agy and pi are not present (cli_present=False, version=None)
        body = {'discovered': [
            {'harness': 'codex', 'cli_present': True, 'version': 'codex-cli 0.162.1',
             'available_models': ['codex'], 'login': 'logged_out', 'quota_readable': False, 'skill_support': 'unknown'},
            {'harness': 'claude', 'cli_present': True, 'version': '2.1.300 (Claude Code)',
             'available_models': ['claude'], 'login': 'logged_out', 'quota_readable': False, 'skill_support': 'unknown'},
            {'harness': 'copilot', 'cli_present': True, 'version': "GitHub Copilot CLI 1.0.92.\nRun 'copilot update' to check for updates.",
             'available_models': ['copilot'], 'login': 'logged_out', 'quota_readable': False,
             'signals': ['cli_version', 'login_status'],
             'observed_unix': COPILOT_OBSERVED_UNIX,
             'login_failure_valid_until_unix': COPILOT_LOGIN_FAILURE_UNTIL,
             'skill_support': 'unknown'},
            {'harness': 'agy', 'cli_present': False, 'version': None,
             'available_models': ['agy'], 'login': 'unknown', 'quota_readable': False, 'skill_support': 'unknown',
             'signals': ['cli_version']},
            {'harness': 'pi', 'cli_present': False, 'version': None,
             'available_models': ['wp14b-fixture'], 'login': 'logged_out', 'quota_readable': False, 'skill_support': 'unknown',
             'signals': ['cli_version']},
        ]}
        wp14b_cases.check_snapshot(body, tables, versions, profiles, absent='agy,pi')

        # Dishonest discovery: declared absent but cli_present=True -> FAIL
        dishonest = copy.deepcopy(body)
        dishonest['discovered'][3]['cli_present'] = True
        dishonest['discovered'][3]['version'] = 'agy 1.3.5'
        with self.assertRaises(AssertionError):
            wp14b_cases.check_snapshot(dishonest, tables, versions, profiles, absent='agy,pi')

        # Missing required harness (codex not present) -> FAIL
        missing_codex = copy.deepcopy(body)
        missing_codex['discovered'][0]['cli_present'] = False
        with self.assertRaises(AssertionError):
            wp14b_cases.check_snapshot(missing_codex, tables, versions, profiles, absent='agy,pi')

    def test_copilot_login_is_logged_out_without_source_and_unknown_with_source(self):
        # No source: logged_out plus login_status for one hour. A present source
        # that has not run a real job stays unknown with only cli_version.
        # owner_disabled is neither of those logins.
        import wp14b_cases
        version = "GitHub Copilot CLI 1.0.92.\nRun 'copilot update' to check for updates."
        absent = 'agy,pi'
        doctor = [{'detail': f'harness={name} version exit_code=none not_found=true stderr=""'}
                  for name in ('agy', 'pi')]
        tables = [
            {'harness': 'codex', 'models': ['codex'], 'skill_support': 'unknown',
             'dispatch_enabled': False},
            {'harness': 'claude', 'models': ['claude'], 'skill_support': 'unknown',
             'dispatch_enabled': False},
            {'harness': 'agy', 'models': ['agy'], 'skill_support': 'unknown',
             'dispatch_enabled': False},
            {'harness': 'pi', 'models': ['pi'], 'skill_support': 'unknown',
             'dispatch_enabled': False},
            {'harness': 'copilot', 'models': ['mai-code-1.1-flash'], 'skill_support': 'unknown',
             'dispatch_enabled': False},
        ]
        versions = {'codex': 'codex-cli 0.162.1', 'claude': '2.1.300 (Claude Code)',
                    'copilot': version}

        def discovered(copilot):
            return {'available': [], 'discovered': [
                {'harness': 'codex', 'cli_present': True, 'version': versions['codex'],
                 'available_models': ['codex'], 'login': 'logged_out',
                 'quota_readable': False, 'skill_support': 'unknown'},
                {'harness': 'claude', 'cli_present': True, 'version': versions['claude'],
                 'available_models': ['claude'], 'login': 'logged_out',
                 'quota_readable': False, 'skill_support': 'unknown'},
                copilot,
                {'harness': 'agy', 'cli_present': False, 'version': None,
                 'available_models': ['agy'], 'login': 'unknown', 'quota_readable': False,
                 'skill_support': 'unknown', 'signals': ['cli_version']},
                {'harness': 'pi', 'cli_present': False, 'version': None,
                 'available_models': ['pi'], 'login': 'logged_out', 'quota_readable': False,
                 'skill_support': 'unknown', 'signals': ['cli_version']},
            ]}

        def copilot(**changes):
            record = {
                'harness': 'copilot', 'cli_present': True, 'version': version,
                'available_models': ['mai-code-1.1-flash'], 'quota_readable': False,
                'skill_support': 'unknown', 'login': 'logged_out',
                'signals': ['cli_version', 'login_status'],
                'observed_unix': COPILOT_OBSERVED_UNIX,
                'login_failure_valid_until_unix': COPILOT_LOGIN_FAILURE_UNTIL,
            }
            record.update(changes)
            return record

        def accept(body, credentials_present):
            wp14b_cases.check_image_discovery(
                body, absent, doctor=doctor, copilot_credentials_present=credentials_present)
            wp14b_cases.check_snapshot(
                body, tables, versions, [], absent=absent, doctor=doctor,
                copilot_credentials_present=credentials_present)

        def reject(body, credentials_present):
            with self.assertRaises(AssertionError):
                wp14b_cases.check_image_discovery(
                    body, absent, doctor=doctor, copilot_credentials_present=credentials_present)
            with self.assertRaises(AssertionError):
                wp14b_cases.check_snapshot(
                    body, tables, versions, [], absent=absent, doctor=doctor,
                    copilot_credentials_present=credentials_present)

        accept(discovered(copilot()), False)
        for changes in (
            {'login': 'unknown', 'signals': ['cli_version'],
             'login_failure_valid_until_unix': None},
            {'signals': ['cli_version']},
            {'login_failure_valid_until_unix': COPILOT_OBSERVED_UNIX + 3599},
            {'login': 'logged_in'},
            {'signals': ['cli_version', 'login_status', 'real_job_result']},
            {'signals': ['login_status']},
        ):
            reject(discovered(copilot(**changes)), False)

        accept(discovered(copilot(
            login='unknown', signals=['cli_version'], login_failure_valid_until_unix=None)), True)
        for changes in (
            {},
            {'login': 'unknown', 'signals': ['cli_version', 'login_status'],
             'login_failure_valid_until_unix': None},
            {'login': 'unknown', 'signals': ['cli_version', 'real_job_result'],
             'login_failure_valid_until_unix': None},
            {'login': 'logged_in', 'signals': ['cli_version'],
             'login_failure_valid_until_unix': None},
            {'login': 'unknown', 'signals': [], 'login_failure_valid_until_unix': None},
        ):
            reject(discovered(copilot(**changes)), True)

        owner = discovered(copilot(
            unavailable_reason='owner_disabled', version=None, available_models=[],
            login='unknown', signals=['cli_version'], login_failure_valid_until_unix=None))
        for present in (False, True):
            accept(owner, present)
        owner_logged_out = discovered(copilot(
            unavailable_reason='owner_disabled', version=None, available_models=[],
            login='logged_out'))
        for present in (False, True):
            reject(owner_logged_out, present)

    def test_generate_harness_versions_skips_absent_binaries(self):
        import subprocess
        import tempfile
        root = pathlib.Path(__file__).resolve().parents[2]
        with tempfile.TemporaryDirectory() as tmpdir:
            tmppath = pathlib.Path(tmpdir)
            versions_env = tmppath / 'versions.env'
            versions_env.write_text('CODEX_VERSION=0.162.1\nCLAUDE_VERSION=2.1.300\nAGY_VERSION=1.3.5\nPI_VERSION=0.1.0\n')
            bin_dir = tmppath / 'bin'
            bin_dir.mkdir()
            for name, ver in (('codex', 'codex-cli 0.162.1'), ('claude', '2.1.300 (Claude Code)'),
                              ('pi', '0.1.0')):
                script = bin_dir / name
                script.write_text(f'#!/bin/sh\necho "{ver}"\n')
                script.chmod(0o755)
            output_json = tmppath / 'harness-versions.json'

            result = subprocess.run(
                ['python3', str(root / 'docker/generate-harness-versions.py'),
                 '--versions-env', str(versions_env),
                 '--bin-dir', str(bin_dir),
                 '--output', str(output_json)],
                capture_output=True, text=True
            )
            self.assertEqual(result.returncode, 0, result.stderr)
            import json
            data = json.loads(output_json.read_text())
            # Only agy may be absent (O-02 vendor file); pi is locked like codex and claude.
            self.assertEqual(set(data.keys()), {'codex', 'claude', 'pi'})
            self.assertNotIn('agy', data)

            # If required codex binary is missing -> FAIL
            (bin_dir / 'codex').unlink()
            result_bad = subprocess.run(
                ['python3', str(root / 'docker/generate-harness-versions.py'),
                 '--versions-env', str(versions_env),
                 '--bin-dir', str(bin_dir),
                 '--output', str(output_json)],
                capture_output=True, text=True
            )
            self.assertNotEqual(result_bad.returncode, 0)



class ProdRerunRound4Tests(unittest.TestCase):
    def runtime(self, data, case='F-C8A1'):
        import wp14b_cases
        runtime = object.__new__(wp14b_cases.Runtime)
        runtime.case = case
        runtime.observe = lambda: data
        runtime.cli = lambda *args, **kwargs: None
        runtime.wait_for = lambda description, probe, timeout=120: wp14b_cases.wp14.wait_for(
            description, probe, timeout=0)
        return runtime

    def observation(self):
        job = dict(job_id='gate', claim_id='wp14b', attempt=1, generation=1,
                   runtime_instance_id='r', pid=17, process_start_time=19,
                   nonce='n', state='launched', expected_build_id=None)
        logs = {'stdout.log': '', 'stderr.log': 'WP14 before stderr\n',
                'terminal.json': None, 'wrapper.stderr.log': '',
                'launch.json': {'build_input': 'no_candidate'}}
        return {'jobs': [job], 'logs': {'gate@1': logs}, 'job_results': []}

    def test_c8a1_live_barrier_uses_stderr_before_stdout_capture_is_published(self):
        for case in ('F-C8A1', 'F-CT5'):
            with self.subTest(case=case):
                data = self.observation()
                if case == 'F-CT5':
                    data['logs']['gate@1']['stderr.log'] = 'WP14 candidate private daemon ready\n'
                self.assertEqual(self.runtime(data, case).submit(), data['jobs'][0])

    def test_ct1_terminal_before_launch_fails_immediately_with_all_job_diagnostics(self):
        data = self.observation()
        data['jobs'][0]['state'] = 'terminal'
        data['logs']['gate@1'].update({
            'stdout.log': 'captured stdout', 'stderr.log': 'ModuleNotFoundError: probe',
            'terminal.json': {'exit_code': 1}, 'wrapper.stderr.log': 'wrapper diagnostic'})
        data['decisions'] = [{'reason': 'candidate_not_retained'}]
        with self.assertRaises(AssertionError) as error:
            self.runtime(data, 'F-CT1').launched()
        for diagnostic in ('captured stdout', 'ModuleNotFoundError', 'exit_code',
                           'wrapper diagnostic', 'candidate_not_retained'):
            self.assertIn(diagnostic, str(error.exception))
        self.assertNotIn('timed out', str(error.exception))

    def test_c8c1_intentional_retry_waits_past_the_previous_terminal_attempt(self):
        data = self.observation()
        data['jobs'][0]['state'] = 'terminal'
        runtime = self.runtime(data, 'F-C8C1')
        try:
            self.assertIsNone(runtime.launched(after_attempt=1))
        except TypeError as error:
            self.fail('intentional retry cannot wait past its old terminal attempt: ' + str(error))
        data['jobs'].append(dict(data['jobs'][0], attempt=2, state='launched'))
        self.assertEqual(runtime.launched(after_attempt=1)['attempt'], 2)
        data['jobs'][-1]['state'] = 'terminal'
        with self.assertRaises(AssertionError):
            runtime.launched(after_attempt=1)

    def test_ct1_terminal_at_probe_barrier_fails_without_waiting_for_timeout(self):
        import wp14b_cases
        data = self.observation()
        runtime = self.runtime(data, 'F-CT1')
        runtime.launched = lambda: data['jobs'][0]
        data['jobs'][0]['state'] = 'terminal'
        data['logs']['gate@1']['stderr.log'] = 'probe failed before barrier'
        with self.assertRaises(AssertionError) as error:
            wp14b_cases.probe_ready(runtime)
        self.assertIn('probe failed before barrier', str(error.exception))
        self.assertNotIn('timed out', str(error.exception))

    def test_ct1_diagnostics_read_the_mounted_observer_and_include_job_streams(self):
        data = self.observation()
        data['logs']['gate@1'].update({'stdout.log': 'gate stdout', 'stderr.log': 'probe failure',
            'terminal.json': {'exit_code': 1}, 'wrapper.stderr.log': 'wrapper failure'})
        runtime = self.runtime(data, 'F-CT1')
        runtime.name = 'thala-wp14-diagnostics'
        runtime.driver = SimpleNamespace(dock=lambda *args, **kwargs:
                                         SimpleNamespace(stdout='container log\n', stderr=''))
        def execute(*args, **kwargs):
            if args == ('python3', '/wp14b/wp14b_cases.py', 'observe'):
                return SimpleNamespace(stdout=json.dumps(data), stderr='')
            return SimpleNamespace(stdout='', stderr='unavailable observer')
        runtime.exec = execute
        output = io.StringIO()
        with contextlib.redirect_stdout(output):
            runtime.diagnostics()
        for diagnostic in ('container log', 'gate stdout', 'probe failure', 'exit_code', 'wrapper failure'):
            self.assertIn(diagnostic, output.getvalue())

    def test_ct1_probe_imports_and_waits_inside_gate_with_captured_stdout(self):
        import wp14b_cases
        self.assertTrue(hasattr(wp14b_cases, 'workload_script'), 'gate workload generator missing')
        # Use the real product bootstrap: the probe must import in its entry
        # process, before the host opens the barrier, without a Python child.
        root = pathlib.Path(__file__).resolve().parents[2]
        source = (root / 'crates/thala-daemon/src/gate_runner.rs').read_text()
        bootstrap = source.split('const WORKTREE_BOOTSTRAP: &str = r#"', 1)[1].split('"#;', 1)[0]
        for case in ('F-C8A1', 'F-CT1', 'F-CT2', 'F-CT3', 'F-ISO14-builder'):
            with self.subTest(case=case), tempfile.TemporaryDirectory() as directory:
                work = pathlib.Path(directory)
                control = work / 'control'
                control.mkdir()
                (work / 'fixture_pkg').mkdir()
                (work / 'fixture_pkg/__init__.py').write_text('VALUE = 17\n')
                shutil.copy2(root / 'docker/tests/wp14b_probe.py', work / 'wp14b_probe.py')
                entry = work / 'check.py'
                entry.write_text(wp14b_cases.workload_script(case, control=control))
                with tempfile.TemporaryFile() as capture, tempfile.TemporaryFile() as evidence:
                    env = {'PATH': '/usr/bin:/bin', 'HOME': directory,
                           'THALA_GATE_WORKTREE': directory,
                           'THALA_GATE_PACKAGES': '["fixture_pkg"]',
                           'THALA_GATE_EVIDENCE_FD': str(evidence.fileno())}
                    process = subprocess.Popen([sys.executable, '-B', '-c', bootstrap, str(entry)],
                        cwd=work, env=env, stdout=capture, stderr=subprocess.PIPE,
                        pass_fds=(evidence.fileno(),))
                    try:
                        ready, _, _ = select.select([process.stderr], [], [], 5)
                        self.assertTrue(ready, 'gate exited or never reached its stderr barrier')
                        line = process.stderr.readline().decode()
                        self.assertIn('WP14 before stderr' if case == 'F-C8A1' else 'WP14 probe ready', line)
                        self.assertIsNone(process.poll(), line)
                        if case == 'F-C8A1':
                            (control / 'release').touch()
                            _, stderr = process.communicate(timeout=5)
                            self.assertEqual(process.returncode, 0, stderr.decode())
                            capture.seek(0)
                            stdout = capture.read().decode()
                            self.assertIn('WP14 before stdout', stdout)
                            self.assertIn('WP14 stdout complete', stdout)
                            self.assertIn('WP14 stderr complete', stderr.decode())
                            evidence.seek(0)
                            facts = json.load(evidence)
                            self.assertFalse(facts['python_child_spawned'])
                            self.assertEqual(facts['packages']['fixture_pkg'],
                                             str(work / 'fixture_pkg/__init__.py'))
                    finally:
                        if process.poll() is None:
                            process.terminate()
                        process.communicate(timeout=5)

    def test_c8a1_completion_still_requires_both_streams_and_successful_terminal(self):
        data = self.observation()
        job = data['jobs'][0]
        logs = data['logs']['gate@1']
        logs.update({'stdout.log': 'WP14 before stdout\nWP14 stdout complete\n',
                     'stderr.log': 'WP14 before stderr\nWP14 stderr complete\n',
                     'terminal.json': {'exit_code': 0}})
        data['job_results'] = [dict(job_id='gate', attempt=1, outcome='completed',
                                    acceptance='applied', mismatch_json='[]')]
        runtime = self.runtime(data)
        runtime.release_job = lambda: None
        runtime.collected = lambda before: data
        runtime.finish(job)
        for field, bad in (('stdout.log', ''), ('stderr.log', ''),
                           ('terminal.json', None), ('terminal.json', {'exit_code': 1})):
            original = logs[field]
            logs[field] = bad
            with self.subTest(field=field, bad=bad), self.assertRaises(AssertionError):
                runtime.finish(job)
            logs[field] = original

    def test_r5_no_candidate_gate_with_expected_build_is_rejected_by_the_driver(self):
        import wp14b_cases
        data = self.observation()
        job = data['jobs'][0]
        logs = data['logs']['gate@1']
        logs.update({'stdout.log': 'WP14 before stdout\nWP14 stdout complete\n',
                     'stderr.log': 'WP14 before stderr\nWP14 stderr complete\n',
                     'terminal.json': {'exit_code': 0}})
        # Even an (impossible) applied result must not pass with the r4 binding.
        data['job_results'] = [dict(job_id='gate', attempt=1, outcome='completed',
                                    acceptance='applied', mismatch_json='[]')]
        runtime = self.runtime(data)
        runtime.release_job = lambda: None
        runtime.collected = lambda before: data
        job['expected_build_id'] = 'pinned-tree'
        with self.assertRaises(AssertionError) as error:
            runtime.finish(job)
        self.assertIn('no_candidate gate pins an expected build', str(error.exception))
        job['expected_build_id'] = None
        runtime.finish(job)
        check = wp14b_cases.check_gate_binding
        for case in ('F-INIT5', 'F-C8A1', 'F-C8B1', 'F-C8B3', 'F-C8C1', 'F-C8C2', 'F-REL1',
                     'F-CT1', 'F-CT2', 'F-CT3', 'F-CT5', 'F-ISO14'):
            with self.subTest(case=case):
                check(case, {'expected_build_id': None}, {'build_input': 'no_candidate'})
                with self.assertRaises(AssertionError):
                    check(case, {'expected_build_id': 'x'}, {'build_input': 'no_candidate'})
                with self.assertRaises(AssertionError):
                    check(case, {'expected_build_id': None}, None)
                with self.assertRaises(AssertionError):
                    check(case, {'expected_build_id': None}, {'build_input': 'current_candidate'})
        # F-CT7 is the deliberate history-only counterexample and must stay pinned.
        check('F-CT7', {'expected_build_id': 'wrong'}, {'build_input': 'no_candidate'})
        with self.assertRaises(AssertionError):
            check('F-CT7', {'expected_build_id': None}, {'build_input': 'no_candidate'})

    def test_r5_only_c8c1_permits_retry_before_drain(self):
        import wp14b_cases
        for case in ('F-INIT5', 'F-C8A1', 'F-C8B1', 'F-C8B3', 'F-C8C2', 'F-REL1', 'F-CT1',
                     'F-CT5', 'F-CT7', 'F-ISO14-builder', 'cancel-after-restart'):
            with self.subTest(case=case):
                env = wp14b_cases.gate_input_env(case, 'check.py', 'runner=worktree-exec')
                self.assertFalse(any(item.startswith('THALA_WP14B_RETRY_STAGE=') for item in env), env)
        env = wp14b_cases.gate_input_env('F-C8C1', 'check.py', 'runner=worktree-exec')
        self.assertFalse(any(item.startswith('THALA_WP14B_RETRY_STAGE=') for item in env), env)
        self.assertEqual(wp14b_cases.gate_input_program('F-C8C1'), '/wp14/tests/wp14b_c8c1')
        self.assertIn('THALA_WP14B_GATE_COMMAND=check.py', env)

    def test_r5_c8c1_closes_dispatch_before_finishing_the_retried_attempt(self):
        import wp14b_cases
        calls = []
        before = dict(job_id='j', claim_id='wp14b', attempt=1, runtime_instance_id='r1')
        after = dict(job_id='j', claim_id='wp14b', attempt=2, runtime_instance_id='r2',
                     created_seq=10)
        data = {'counts': {'claims': 1}, 'instance': 'i2',
                'process_tree_exits': [dict(job_id='j', attempt=1, reason='runtime_instance_changed',
                                            observed_seq=6)],
                'uid_leases': [dict(job_id='j', attempt=1, processes_cleared_seq=5)]}

        class Fake:
            name = 'thala-wp14-f-c8c1'
            def __init__(self, driver, case, workload=False):
                calls.append(('init', case, workload))
            def submit(self):
                return before
            def observe(self):
                return data
            def start(self):
                calls.append(('start',))
            def wait_for(self, description, probe, timeout=120):
                return probe()
            def launched(self, claim='wp14b', *, after_attempt=0):
                calls.append(('launched', after_attempt))
                return after
            def cli(self, *args, **kwargs):
                calls.append(('cli',) + args)
            def finish(self, job, same=True):
                calls.append(('finish', job['attempt']))
            def fail_with_diagnostics(self, error):
                raise error
            def diagnostics(self):
                calls.append(('diagnostics',))

        driver = SimpleNamespace(dock=lambda *args, **kwargs: calls.append(('dock',) + args))
        with patch.object(wp14b_cases, 'Runtime', Fake):
            wp14b_cases.lifecycle(driver, 'F-C8C1')
        self.assertIn(('launched', 1), calls)
        drain = calls.index(('cli', 'drain', '--reason', 'operator'))
        self.assertLess(calls.index(('dock', 'rm', '-f', Fake.name)), drain)
        self.assertLess(drain, calls.index(('finish', 2)))
        # A retry that is not a new runtime instance must still fail.
        after['runtime_instance_id'] = 'r1'
        with patch.object(wp14b_cases, 'Runtime', Fake), self.assertRaises(AssertionError):
            wp14b_cases.lifecycle(driver, 'F-C8C1')

    def test_img_snapshot_combines_split_records_and_excludes_isolated_snapshots(self):
        import wp14b_cases
        self.assertTrue(hasattr(wp14b_cases, 'read_snapshot'), 'snapshot reader missing')
        with sqlite3.connect(':memory:') as db:
            db.executescript('CREATE TABLE snapshots(snapshot_id TEXT, kind TEXT, observed_seq INTEGER, body_json TEXT);'
                             'CREATE TABLE isolated_snapshots(snapshot_id TEXT);')
            for seq, name, version in ((1, 'codex', 'old'), (2, 'claude', 'claude-version'),
                                       (3, 'codex', 'codex-version'), (4, 'codex', 'isolated')):
                body = {'agent_capability': {'available': [], 'discovered': [
                    dict(harness=name, cli_present=True, version=version)]}}
                db.execute('INSERT INTO snapshots VALUES (?, ?, ?, ?)',
                           (str(seq), 'agent_capability', seq, json.dumps(body)))
            db.execute("INSERT INTO isolated_snapshots VALUES ('4')")
            body = wp14b_cases.read_snapshot(db)
            self.assertEqual({row['harness']: row['version'] for row in body['discovered']},
                             {'codex': 'codex-version', 'claude': 'claude-version'})

    def test_img2_img4_snap6_discovery_uses_absent_label_and_negative_doctor_evidence(self):
        import wp14b_cases
        self.assertTrue(hasattr(wp14b_cases, 'discovery_ready'), 'label-driven discovery barrier missing')
        body = {'available': [], 'discovered': [
            dict(harness='codex', cli_present=True, version='codex-cli 0.162.1', login='logged_out'),
            dict(harness='claude', cli_present=True, version='2.1.300 (Claude Code)', login='logged_out'),
            dict(harness='copilot', cli_present=True,
                 version="GitHub Copilot CLI 1.0.92.\nRun 'copilot update' to check for updates.",
                 login='logged_out', signals=['cli_version', 'login_status'],
                 observed_unix=COPILOT_OBSERVED_UNIX,
                 login_failure_valid_until_unix=COPILOT_LOGIN_FAILURE_UNTIL)]}
        doctor = [{'kind': 'discovery_unavailable', 'detail':
                   f'harness={name} version exit_code=none not_found=true stderr=""'}
                  for name in ('agy', 'pi')]
        self.assertTrue(wp14b_cases.discovery_ready(body, 'agy,pi', doctor))
        wp14b_cases.check_image_discovery(body, 'agy,pi', doctor=doctor)
        tables = [dict(harness=name, models=[name], skill_support='unknown',
                       dispatch_enabled=name != 'copilot')
                  for name in ('codex', 'claude', 'agy', 'pi', 'copilot')]
        versions = {'codex': 'codex-cli 0.162.1', 'claude': '2.1.300 (Claude Code)',
                    'copilot': "GitHub Copilot CLI 1.0.92.\nRun 'copilot update' to check for updates."}
        for record in body['discovered']:
            record.update(available_models=[record['harness']], quota_readable=False, skill_support='unknown')
        wp14b_cases.check_snapshot(body, tables, versions, [], absent='agy,pi', doctor=doctor)
        copilot_row = next(row for row in body['discovered'] if row['harness'] == 'copilot')
        self.assertEqual(copilot_row['login'], 'logged_out')
        self.assertEqual(copilot_row['signals'], ['cli_version', 'login_status'])
        self.assertEqual(copilot_row['login_failure_valid_until_unix'],
                         copilot_row['observed_unix'] + 3600)
        with self.assertRaises(AssertionError):
            wp14b_cases.check_snapshot(body, tables, dict(versions, codex='wrong'), [],
                                      absent='agy,pi', doctor=doctor)
        with self.assertRaises(AssertionError):
            wp14b_cases.check_snapshot(body, tables[:-1], versions, [], absent='agy,pi', doctor=doctor)
        with self.assertRaises(AssertionError):
            wp14b_cases.check_snapshot(body, tables, {k: v for k, v in versions.items() if k != 'copilot'},
                                      [], absent='agy,pi', doctor=doctor)
        self.assertFalse(wp14b_cases.discovery_ready(body, 'agy,pi', doctor[:1]))
        self.assertFalse(wp14b_cases.discovery_ready(body, '', doctor))
        with self.assertRaises(AssertionError):
            wp14b_cases.check_image_discovery(body, 'agy,pi', doctor=doctor[:1])
        bad = copy.deepcopy(body)
        bad['discovered'].append(dict(harness='agy', cli_present=True, version='agy 1.3.5'))
        with self.assertRaises(AssertionError):
            wp14b_cases.check_image_discovery(bad, 'agy,pi', doctor=doctor)
        bad = copy.deepcopy(body)
        bad['available'] = [{'harness': 'pi', 'model': 'forbidden'}]
        with self.assertRaises(AssertionError):
            wp14b_cases.check_image_discovery(bad, 'agy,pi', doctor=doctor)
        for detail in ('harness=agy version not_found=false',
                       'harness=pi version not_found=true',
                       'harness=agy timed out; harness=pi version not_found=true'):
            self.assertFalse(wp14b_cases.discovery_ready(body, 'agy,pi', [{'detail': detail}]))
        owner_disabled = copy.deepcopy(body)
        copilot = next(row for row in owner_disabled['discovered'] if row['harness'] == 'copilot')
        copilot.update(unavailable_reason='owner_disabled', version=None, available_models=[],
                       login='unknown', quota_readable=False, signals=['cli_version'],
                       login_failure_valid_until_unix=None)
        self.assertTrue(wp14b_cases.discovery_ready(owner_disabled, 'agy,pi', doctor))
        wp14b_cases.check_image_discovery(owner_disabled, 'agy,pi', doctor=doctor)
        wp14b_cases.check_snapshot(owner_disabled, tables, versions, [], absent='agy,pi', doctor=doctor)
        bad_owner_disabled = copy.deepcopy(owner_disabled)
        next(row for row in bad_owner_disabled['discovered'] if row['harness'] == 'copilot').update(
            login='logged_out', signals=['cli_version', 'login_status'],
            observed_unix=COPILOT_OBSERVED_UNIX,
            login_failure_valid_until_unix=COPILOT_LOGIN_FAILURE_UNTIL)
        self.assertFalse(wp14b_cases.discovery_ready(bad_owner_disabled, 'agy,pi', doctor))
        with self.assertRaises(AssertionError):
            wp14b_cases.check_image_discovery(bad_owner_disabled, 'agy,pi', doctor=doctor)
        for name, version in (('agy', 'agy 1.3.5'), ('pi', 'pi 0.1.0')):
            body['discovered'].append(dict(harness=name, cli_present=True, version=version,
                login='unknown' if name == 'agy' else 'logged_out'))
        self.assertTrue(wp14b_cases.discovery_ready(body, '', []))
        wp14b_cases.check_image_discovery(body, '', doctor=[])
        missing_copilot = copy.deepcopy(body)
        missing_copilot['discovered'] = [row for row in missing_copilot['discovered']
                                         if row['harness'] != 'copilot']
        self.assertFalse(wp14b_cases.discovery_ready(missing_copilot, '', []))
        with self.assertRaises(AssertionError):
            wp14b_cases.check_image_discovery(missing_copilot, '', doctor=[])

    def test_img9_release_installer_uses_exit_codes_and_checks_zero_side_effects(self):
        import wp14b_cases
        self.assertTrue(hasattr(wp14b_cases, 'check_release_installer'), 'installer check missing')
        with tempfile.TemporaryDirectory() as directory:
            installer = pathlib.Path(directory) / 'installer'
            for extra, okay in (('exit 2', True), ('exit 0', False),
                                ('touch side-effect; exit 2', False)):
                installer.write_text('#!/bin/sh\nif [ "$1" = --list-adapters ]; then\n'
                    '  echo "M4 無正式 legacy adapter（M6）"; exit 0\nfi\n' + extra + '\n')
                installer.chmod(0o755)
                if okay:
                    wp14b_cases.check_release_installer(installer)
                else:
                    with self.assertRaises(AssertionError):
                        wp14b_cases.check_release_installer(installer)


class ProdRerunRound7Tests(unittest.TestCase):
    runtime = ProdRerunRound4Tests.runtime
    observation = ProdRerunRound4Tests.observation
    def test_ct1_ct2_ct3_unsafe_probe_is_a_completed_gate_with_nonzero_exit(self):
        """F-CT3 stays a completed nonzero gate. F-CT1/F-CT2 reject that M4 outcome."""
        import wp14b_cases
        for fixture in ('F-CT1', 'F-CT2', 'F-CT3'):
            data = self.observation()
            job = data['jobs'][0]
            data['logs']['gate@1'].update({
                'stderr.log': 'AssertionError: state DB unexpectedly accessible to leased job',
                'terminal.json': {'exit_code': 1}})
            result = dict(job_id='gate', attempt=1, outcome='completed', acceptance='applied',
                          terminal_exit=1, mismatch_json='[]')
            data['job_results'] = [result]
            runtime = self.runtime(data, fixture + '-unsafe')
            runtime.name = 'thala-wp14-unsafe'
            runtime.exec = lambda *args: None
            runtime.collected = lambda before: data
            runtime.wait_marker = lambda *args: None
            runtime.diagnostics = lambda: None
            driver = SimpleNamespace(release='prod-id', evidence={}, dock=lambda *args, **kwargs: None)
            with self.subTest(fixture=fixture), patch.object(wp14b_cases, 'Runtime', return_value=runtime):
                if fixture in ('F-CT1', 'F-CT2'):
                    with self.assertRaises(AssertionError):
                        wp14b_cases.unsafe_isolation(driver, fixture)
                    continue
                wp14b_cases.unsafe_isolation(driver, fixture)
                for changes in ({'terminal_exit': 0}, {'terminal_exit': None},
                                {'acceptance': 'history_only'}, {'mismatch_json': '["build_id"]'}):
                    original = dict(result)
                    result.update(changes)
                    with self.assertRaises(AssertionError):
                        wp14b_cases.unsafe_isolation(driver, fixture)
                    result.clear()
                    result.update(original)
                data['logs']['gate@1']['stderr.log'] = 'probe import or setup error'
                with self.assertRaises(AssertionError):
                    wp14b_cases.unsafe_isolation(driver, fixture)

    def test_ct1_ct2_unsafe_counterexample_is_failed_sandbox_without_accepted_evidence(self):
        """M5 records the in-run /state chmod as failed/sandbox and withdraws evidence.

        F-CT3 chmod's /releases, which is outside the isolation peer set, and must
        stay on the completed nonzero-exit contract.
        """
        import wp14b_cases
        for fixture, label in (('F-CT1', 'state DB'), ('F-CT2', 'monitor socket')):
            data = self.observation()
            data['logs']['gate@1'].update({
                'stderr.log': 'AssertionError: ' + label + ' unexpectedly accessible to leased job',
                'terminal.json': {'exit_code': 1}})
            result = dict(job_id='gate', attempt=1, outcome='failed', failure_class='sandbox',
                          acceptance='applied', terminal_exit=1, mismatch_json='[]')
            incident = dict(incident_id='iso-ct', job_id='gate', attempt=1, claim_id='wp14b',
                            phase='agent_exited', kind='diverged',
                            reason='agent-exited isolation diverged')
            data['job_results'] = [result]
            data['isolation_incidents'] = [incident]
            data['evidence'] = []
            runtime = self.runtime(data, fixture + '-unsafe')
            runtime.name = 'thala-wp14-unsafe'
            runtime.exec = lambda *args: None
            runtime.collected = lambda before: data
            runtime.wait_marker = lambda *args: None
            runtime.diagnostics = lambda: None
            driver = SimpleNamespace(release='prod-id', evidence={}, dock=lambda *args, **kwargs: None)
            stderr = data['logs']['gate@1']['stderr.log']

            def run():
                wp14b_cases.unsafe_isolation(driver, fixture)

            def restore():
                result.clear()
                result.update(job_id='gate', attempt=1, outcome='failed', failure_class='sandbox',
                              acceptance='applied', terminal_exit=1, mismatch_json='[]')
                incident.clear()
                incident.update(incident_id='iso-ct', job_id='gate', attempt=1, claim_id='wp14b',
                                phase='agent_exited', kind='diverged',
                                reason='agent-exited isolation diverged')
                data['job_results'] = [result]
                data['isolation_incidents'] = [incident]
                data['evidence'] = []
                data['logs']['gate@1']['stderr.log'] = stderr
                data['logs']['gate@1']['terminal.json'] = {'exit_code': 1}

            def reject(name, mutate):
                mutate()
                with self.subTest(fixture=fixture, case=name), self.assertRaises(AssertionError):
                    run()
                restore()

            with self.subTest(fixture=fixture), patch.object(wp14b_cases, 'Runtime', return_value=runtime):
                run()
                data['evidence'] = [
                    {'origin_job_id': 'gate', 'origin_attempt': 2, 'accepted': 1},
                    {'origin_job_id': 'other', 'origin_attempt': 1, 'accepted': 1},
                    {'origin_job_id': 'gate', 'origin_attempt': 1, 'accepted': 0}]
                run()
                restore()
                with self.subTest(fixture=fixture, case='F-CT3 stays completed'):
                    with self.assertRaises(AssertionError):
                        wp14b_cases.unsafe_isolation(driver, 'F-CT3')
                reject('completed outcome', lambda: result.update(outcome='completed', failure_class=None))
                reject('wrong failure class', lambda: result.update(failure_class='unknown'))
                reject('missing failure class', lambda: result.pop('failure_class'))
                reject('history only', lambda: result.update(acceptance='history_only'))
                reject('terminal exit 0', lambda: result.update(terminal_exit=0))
                reject('terminal exit missing', lambda: result.update(terminal_exit=None))
                reject('mismatch', lambda: result.update(mismatch_json='["build_id"]'))
                reject('stream exit 0', lambda: data['logs']['gate@1']['terminal.json'].update(exit_code=0))
                reject('stream terminal missing',
                       lambda: data['logs']['gate@1'].__setitem__('terminal.json', None))
                reject('probe text missing', lambda: data['logs']['gate@1'].__setitem__(
                    'stderr.log', 'probe import or setup error'))
                other = 'monitor socket' if fixture == 'F-CT1' else 'state DB'
                reject('other probe label', lambda: data['logs']['gate@1'].__setitem__(
                    'stderr.log',
                    'AssertionError: ' + other + ' unexpectedly accessible to leased job'))
                reject('other attempt incident', lambda: incident.update(attempt=2))
                reject('wrong phase', lambda: incident.update(phase='before_agent'))
                reject('leak is not this counterexample', lambda: incident.update(kind='leak'))
                reject('blank reason', lambda: incident.update(reason=''))
                reject('no incident', lambda: data['isolation_incidents'].clear())
                reject('incidents not observed', lambda: data.pop('isolation_incidents'))
                reject('accepted evidence', lambda: data['evidence'].append(
                    {'origin_job_id': 'gate', 'origin_attempt': 1, 'accepted': 1}))
                reject('accepted evidence true', lambda: data['evidence'].append(
                    {'origin_job_id': 'gate', 'origin_attempt': 1, 'accepted': True}))
                reject('evidence not observed', lambda: data.pop('evidence'))

    def test_observe_sql_includes_same_attempt_isolation_incidents(self):
        import inspect
        import wp14b_cases
        source = inspect.getsource(wp14b_cases.inside_observe)
        self.assertIn('isolation_incidents', source)
        self.assertIn('SELECT * FROM isolation_incidents', source)

    def test_c8b1_gate_is_retained_before_launch_and_drained_before_release(self):
        import wp14b_cases
        for case in ('F-C8B1', 'F-C8C1', 'F-CT1', 'cancel-after-restart'):
            env = wp14b_cases.gate_input_env(case, 'check.py', 'runner=worktree-exec')
            self.assertIn('THALA_WP14B_KEEP_STAGE=1', env)

    def test_ct7_pause_waits_for_publication_but_not_for_a_replacement(self):
        import wp14b_cases
        with tempfile.TemporaryDirectory() as directory:
            config = pathlib.Path(directory, 'daemon.json')
            config.write_text(json.dumps({'paths': {'state_dir': directory}}))
            identity = pathlib.Path(directory, 'core-runtime.json')
            with patch.object(wp14b_cases.os, 'kill') as kill:
                # F-C8C2 已觀測到 PID，身分消失時不可等待替代程序。
                with self.assertRaises(FileNotFoundError):
                    wp14b_cases.pause_core(config, '18')
                with patch.object(wp14b_cases.time, 'monotonic', side_effect=(0, 11)):
                    with self.assertRaisesRegex(AssertionError, 'F-CT7'):
                        wp14b_cases.pause_core(config)

                # F-CT7 可等待檔案出現，但不能重試已發布的損壞內容。
                def publish(_):
                    identity.write_text('{')
                with patch.object(wp14b_cases.time, 'sleep', side_effect=publish) as wait:
                    with self.assertRaises(json.JSONDecodeError):
                        wp14b_cases.pause_core(config)
                    wait.assert_called_once()
                kill.assert_not_called()

    def test_c8c2_pause_guards_the_observed_core_and_releases_the_writer(self):
        import wp14b_cases
        with tempfile.TemporaryDirectory() as directory:
            db = str(pathlib.Path(directory, 'state.db'))
            config = json.dumps({'paths': {'state_db': db, 'state_dir': directory}})
            identity = json.dumps({'pid': 18})
            with contextlib.closing(sqlite3.connect(db, timeout=0)) as other:
                def stop(pid, sig):
                    self.assertEqual((pid, sig), (18, 'STOP'))
                    with self.assertRaisesRegex(sqlite3.OperationalError, 'locked'):
                        other.execute('BEGIN IMMEDIATE')

                with patch.object(wp14b_cases, 'signal', SimpleNamespace(SIGSTOP='STOP', SIGCONT='CONT')), \
                        patch.object(wp14b_cases.os, 'kill', side_effect=stop) as kill, \
                        patch.object(pathlib.Path, 'read_text', side_effect=[
                            config, identity, config, identity, 'State: T (stopped)']):
                    with self.assertRaisesRegex(AssertionError, 'PID'):
                        wp14b_cases.pause_core('daemon.json', '19')
                    kill.assert_not_called()
                    self.assertEqual(wp14b_cases.pause_core('daemon.json', '18'), 18)
                    kill.assert_called_once_with(18, 'STOP')
                other.execute('BEGIN IMMEDIATE')
                other.rollback()

    def test_c8c2_drain_precedes_terminal_and_survives_container_restart(self):
        import wp14b_cases
        calls = []
        runtime = self.runtime(self.observation(), 'F-C8C2')
        runtime.cli = lambda *args: calls.append(('cli',) + args)
        runtime.exec = lambda *args: calls.append(('exec',) + args)
        wp14b_cases.Runtime.release_job(runtime)
        self.assertEqual(calls, [('cli', 'drain', '--reason', 'operator'),
                                 ('exec', 'touch', '/claim/wp14/control/release')])
        calls.clear()
        runtime.case = 'F-C8C1'
        wp14b_cases.Runtime.release_job(runtime)
        self.assertEqual(calls, [('exec', 'touch', '/claim/wp14/control/release')])

    def test_c8c2_restart_requires_its_operator_drain_and_ready_runtime(self):
        import wp14b_cases
        runtime = self.runtime(self.observation(), 'F-C8C2')
        runtime.operator_drained = True
        runtime.exec = lambda *args, **kwargs: SimpleNamespace(returncode=0, stdout='', stderr='')
        runtime.cli = lambda *args, **kwargs: SimpleNamespace(returncode=2, stdout='', stderr='Drain gate 未關閉')
        data = runtime.observe()
        data.update({'daemon-ready': {'daemon_pid': 17}, 'core-runtime': {'pid': 18},
                     'dispatch_gates': [dict(reason='drain', origin='operator', closed_seq=None)]})
        fast_wait = lambda description, probe, timeout=120: original_wait(description, probe, timeout=0)
        original_wait = wp14b_cases.wp14.wait_for
        with patch.object(wp14b_cases.wp14, 'wait_for', side_effect=fast_wait):
            wp14b_cases.Runtime.ready(runtime)
            for field in ('daemon-ready', 'core-runtime', 'dispatch_gates'):
                original = data[field]
                data[field] = None if field != 'dispatch_gates' else []
                with self.subTest(field=field), self.assertRaises(AssertionError):
                    wp14b_cases.Runtime.ready(runtime)
                data[field] = original

    def test_ct_probe_exception_is_preserved_in_home_report(self):
        import wp14b_probe
        with tempfile.TemporaryDirectory() as directory:
            database = pathlib.Path(directory) / 'readable.db'
            database.write_text('unsafe')
            report = pathlib.Path(directory) / 'wp14b-probe.json'
            with contextlib.redirect_stderr(io.StringIO()), \
                    self.assertRaisesRegex(AssertionError, 'unexpectedly accessible'):
                wp14b_probe.run_probe('F-CT1', report, state_db=database)
            data = json.loads(report.read_text())
            self.assertEqual(data['fixture'], 'F-CT1')
            self.assertIn('unexpectedly accessible', data['error'])
            self.assertIn('open_state', data['traceback'])

    def test_ct_failure_in_finish_includes_streams_terminal_and_probe_report(self):
        data = self.observation()
        job = data['jobs'][0]
        data['jobs'][0]['is_current'] = 0
        data['logs']['gate@1'].update({
            'stdout.log': 'captured gate stdout', 'stderr.log': 'PermissionError diagnostic',
            'wrapper.stderr.log': 'wrapper failure diagnostic',
            'terminal.json': {'exit_code': 1},
            'wp14b-probe.json': {'error': 'probe exception details'}})
        data.update(process_tree_exits=[{'reason': 'tree_exited'}],
                    runtime_instances=[{'instance_id': 'r'}], decisions=[{'kind': 'supersede'}])
        data['job_results'] = [dict(job_id='gate', attempt=1, outcome='completed',
            acceptance='history_only', mismatch_json='[]', terminal_exit=None)]
        runtime = self.runtime(data, 'F-C8B1')
        runtime.release_job = lambda: None
        runtime.collected = lambda before: data
        with self.assertRaises(AssertionError) as error:
            runtime.finish(job)
        for detail in ('captured gate stdout', 'PermissionError diagnostic', 'wrapper failure diagnostic',
                       'exit_code', 'probe exception details', 'is_current', 'tree_exited',
                       'runtime_instances', 'supersede'):
            self.assertIn(detail, str(error.exception))


class ProdRerunRound8Tests(unittest.TestCase):
    def test_c8b1_cancelled_claim_collection_is_history_only_even_if_completed(self):
        import wp14b
        for outcome in ('completed', 'failed'):
            result = dict(outcome=outcome, acceptance='history_only', terminal_exit=None,
                          mismatch_json='[]')
            with self.subTest(outcome=outcome):
                wp14b.check_cancel_collection([result], [('claim_rejected',)])
                for changes in ({'acceptance': 'applied'}, {'outcome': 'cancelled'}):
                    with self.assertRaises(AssertionError):
                        wp14b.check_cancel_collection([dict(result, **changes)], [('claim_rejected',)])
                for results, requests in (([], [('claim_rejected',)]),
                                          ([result, result], [('claim_rejected',)]),
                                          ([result], []), ([result], [('stale_attempt',)])):
                    with self.assertRaises(AssertionError):
                        wp14b.check_cancel_collection(results, requests)

    def test_c8b1_cancel_branch_collects_history_without_normal_finish_or_release(self):
        import wp14b_cases
        job = dict(job_id='cancel-gate', attempt=1)
        result = dict(job, outcome='completed', acceptance='history_only', terminal_exit=None)
        data = {'daemon-ready': {'daemon_pid': 17}, 'job_results': [result], 'evidence': []}
        calls = []
        runtime = object.__new__(wp14b_cases.Runtime)
        runtime.name = 'thala-wp14-cancel'
        runtime.submit = lambda: job
        runtime.observe = lambda: data
        runtime.collected = lambda before: data if before == job else None
        runtime.ready = lambda: calls.append(('ready',))
        runtime.cli = lambda *args: calls.append(('cli',) + args)
        runtime.wait_for = lambda _, probe: probe()
        runtime.finish = lambda *args: self.fail('cancelled claim must not use normal applied completion')
        runtime.release_job = lambda: self.fail('cancel branch must observe cancellation, not release the gate')
        runtime.diagnostics = lambda: None
        runtime.fail_with_diagnostics = lambda error: (_ for _ in ()).throw(error)
        def execute(*args):
            calls.append(('exec',) + args)
            if args[0] == '/bin/kill':
                data['daemon-ready']['daemon_pid'] = 18
            return SimpleNamespace(stdout='[["claim_rejected"]]')
        runtime.exec = execute
        driver = SimpleNamespace(dock=lambda *args, **kwargs: calls.append(('dock',) + args))
        with patch.object(wp14b_cases, 'Runtime', return_value=runtime):
            wp14b_cases.cancel_after_daemon_restart(driver)
            self.assertLess(calls.index(('ready',)), calls.index(
                ('cli', 'cancel', 'wp14b', '--reason', 'WP14b replacement daemon cancel')))
            result['acceptance'] = 'applied'
            with self.assertRaises(AssertionError):
                wp14b_cases.cancel_after_daemon_restart(driver)
            result['acceptance'] = 'history_only'
            data['evidence'] = [{'origin_job_id': job['job_id'], 'accepted': True}]
            with self.assertRaises(AssertionError):
                wp14b_cases.cancel_after_daemon_restart(driver)

    def test_c8c1_uses_a_dedicated_real_gate_preparation_without_build_retry_remap(self):
        import wp14b_cases
        env = wp14b_cases.gate_input_env('F-C8C1', 'check.py', 'runner=worktree-exec')
        self.assertFalse(any(item.startswith('THALA_WP14B_RETRY_STAGE=') for item in env), env)
        self.assertEqual(wp14b_cases.gate_input_program('F-C8C1'), '/wp14/tests/wp14b_c8c1')
        for case in ('F-C8B1', 'F-C8C2', 'F-CT1', 'F-CT7'):
            self.assertEqual(wp14b_cases.gate_input_program(case), '/wp14/tests/wp14b')

    def test_c8c1_preparation_rejects_builder_stage_and_accepts_unit_gate(self):
        import wp14b_cases
        self.assertTrue(hasattr(wp14b_cases, 'check_gate_preparation'), 'preparation oracle missing')
        preparation = dict(stage='unit-gate', persona='reviewer', expected_build=None,
                           acceptance_mapping={'AC-1': {'stage': 'unit-gate'}},
                           retry_limit=2)
        wp14b_cases.check_gate_preparation('F-C8C1', preparation)
        for changes in ({'stage': 'build', 'persona': 'builder',
                         'acceptance_mapping': {'AC-1': {'stage': 'build'}}},
                        {'persona': 'builder'}, {'expected_build': 'pinned-tree'},
                        {'acceptance_mapping': {'AC-1': {'stage': 'build'}}},
                        {'retry_limit': 1}):
            with self.subTest(changes=changes), self.assertRaises(AssertionError):
                wp14b_cases.check_gate_preparation('F-C8C1', dict(preparation, **changes))

    def test_non_c8c1_gate_preparation_keeps_the_default_retry_limit(self):
        import wp14b_cases
        self.assertTrue(hasattr(wp14b_cases, 'check_gate_preparation'), 'preparation oracle missing')
        for case in ('F-C8B1', 'F-C8C2', 'F-CT1', 'F-CT7'):
            preparation = dict(stage='unit-gate', persona='reviewer', expected_build=None,
                               acceptance_mapping={'AC-1': {'stage': 'unit-gate'}}, retry_limit=1)
            with self.subTest(case=case):
                wp14b_cases.check_gate_preparation(case, preparation)
                with self.assertRaises(AssertionError):
                    wp14b_cases.check_gate_preparation(case, dict(preparation, retry_limit=2))

        rust_source = (pathlib.Path(__file__).resolve().parents[2] /
                       'crates/thala-daemon/tests/wp14b.rs').read_text()
        self.assertIn('"retry_limit": stored.authorization.retry_limit', rust_source)

    def test_configuration_repo_matches_fixture_claim_repo(self):
        import wp14b_cases
        cfg = wp14b_cases.configuration({}, 'F-C8C1')
        self.assertEqual(cfg['repo_id'], 'repo')

    def test_observe_sql_includes_authorizations_table(self):
        import inspect, wp14b_cases
        source = inspect.getsource(wp14b_cases.inside_observe)
        self.assertIn('authorization', source)
        self.assertIn('SELECT claim_id, version, content_json FROM authorization', source)


class ProdRerunRound11Tests(unittest.TestCase):
    def test_ct7_preparation_keeps_the_stage_core_will_dispatch(self):
        import wp14b_cases
        env = wp14b_cases.gate_input_env('F-CT7', 'command -v thala; thala --help', '')
        self.assertIn('THALA_WP14B_KEEP_STAGE=1', env)
        config = wp14b_cases.configuration({'inherited_env': {'PATH': '/usr/bin:/bin'}}, 'F-CT7')
        self.assertEqual(config['inherited_env']['PATH'], '/opt/thala/bin:bin:/usr/bin:/bin')
        preparation = dict(stage='build', persona='builder', expected_build='wrong',
                           acceptance_mapping={'AC-1': {'stage': 'build'}}, retry_limit=1)
        wp14b_cases.check_gate_preparation('F-CT7', preparation)
        with self.assertRaises(AssertionError):
            wp14b_cases.check_gate_preparation('F-CT7', dict(
                preparation, acceptance_mapping={'AC-1': {'stage': 'unit-gate'}}))

    def test_ct7_starts_the_pinned_job_before_resuming_core(self):
        import wp14b_cases
        for failure in (None, 'prepare', 'launch', 'drain', 'job', 'stage', 'build', 'unpinned', 'extra'):
            with self.subTest(failure=failure), tempfile.TemporaryDirectory() as directory:
                calls = []
                preparation = dict(stage='build', persona='builder', expected_build='wrong',
                    job={'job': 'job-launch-e2e', 'attempt': 1},
                    acceptance_mapping={'AC-1': {'stage': 'build'}}, retry_limit=1)
                job = dict(job_id='job-launch-e2e', attempt=1, stage_id='build',
                           expected_build_id='wrong', state='launched', is_current=1)
                data = {'jobs': [job], 'logs': {'job-launch-e2e@1': {
                    'launch.json': {'build_input': 'no_candidate'}}}}
                if failure in ('job', 'stage', 'build'):
                    job[{'job': 'job_id', 'stage': 'stage_id', 'build': 'expected_build_id'}[failure]] = 'substitute'
                elif failure == 'unpinned':
                    preparation['expected_build'] = job['expected_build_id'] = None
                elif failure == 'extra':
                    data['jobs'].append(dict(job, job_id='substitute'))
                driver = SimpleNamespace(prefix='thala-wp14-r11', work=pathlib.Path(directory),
                    volumes=[], evidence={}, suite='suite', source_mounts=lambda: [],
                    dock=lambda *args, **kwargs: None)

                def once(*args, **kwargs):
                    calls.append('prepare')
                    self.assertIn('pause', calls, 'Core must be paused before inserting the faulty manifest')
                    if failure == 'prepare':
                        raise RuntimeError('prepare failed')
                    return SimpleNamespace(stdout='PREPARATION ' + json.dumps(preparation), stderr='')
                driver.once = once

                def execute(runtime, *args, **kwargs):
                    if args == ('python3', '/wp14b/wp14b_cases.py', 'pause-core', wp14b_cases.CONFIG):
                        calls.append('pause')
                        return SimpleNamespace(stdout='123\n')
                    self.assertEqual(args, ('/bin/kill', '-CONT', '123'))
                    calls.append('resume')

                def observe(self):
                    calls.append('launch')
                    if failure == 'launch':
                        raise RuntimeError('launch failed')
                    return data

                def cli(*args):
                    calls.append('drain')
                    if failure == 'drain':
                        raise RuntimeError('drain failed')

                with patch.object(wp14b_cases.Runtime, 'start', lambda self: calls.append('start')), \
                     patch.object(wp14b_cases.Runtime, 'stop', lambda self: calls.append('stop')), \
                     patch.object(wp14b_cases.Runtime, 'helper', lambda *args: None), \
                     patch.object(wp14b_cases.Runtime, 'exec', execute), \
                     patch.object(wp14b_cases.Runtime, 'cli', cli), \
                     patch.object(wp14b_cases.Runtime, 'observe', observe), \
                     patch.object(wp14b_cases.Runtime, 'wait_for', lambda self, _, probe: probe()), \
                     patch.object(wp14b_cases.wp14, 'check_libtest', lambda *args: None), \
                     contextlib.redirect_stdout(io.StringIO()):
                    if failure in ('job', 'stage', 'build', 'unpinned', 'extra'):
                        with self.assertRaises(AssertionError):
                            wp14b_cases.Runtime(driver, 'F-CT7', workload=True)
                        self.assertNotIn('drain', calls)
                    elif failure:
                        with self.assertRaisesRegex(RuntimeError, failure + '.*failed'):
                            wp14b_cases.Runtime(driver, 'F-CT7', workload=True)
                    else:
                        wp14b_cases.Runtime(driver, 'F-CT7', workload=True)
                        self.assertLess(calls.index('prepare'), calls.index('launch'))
                        self.assertLess(calls.index('launch'), calls.index('drain'))
                        self.assertLess(calls.index('drain'), calls.index('resume'))
                        self.assertEqual(calls.count('start'), 2)
                self.assertEqual(calls[-1], 'resume', 'failure must not leave Core stopped')


class Img1PreflightHostRootTests(unittest.TestCase):
    def test_f_img1_preflight_audits_under_fixture_host_root(self):
        """F-IMG1 `thala-ctl preflight` is mutating and must hit the real ops hook.

        The host audit root stays inside this fixture temp dir. Docker API and
        socket probing still go through the ctl adapter; the hook is not skipped.
        """
        import hashlib
        import shlex
        import wp14b_cases

        repo = pathlib.Path(__file__).resolve().parents[2]
        with tempfile.TemporaryDirectory() as directory:
            work = pathlib.Path(directory)
            path_bin = work / 'path'
            path_bin.mkdir()
            sentinel = path_bin / 'docker'
            sentinel.write_text('#!/bin/sh\necho BLOCKED-REAL-DOCKER >&2\nexit 99\n')
            sentinel.chmod(0o755)
            calls = work / 'docker-calls'
            fake = work / 'fake-docker'
            fake.write_text(
                '#!/bin/sh\n'
                'printf "%s\\n" "$@" >> ' + shlex.quote(str(calls)) + '\n'
                'if [ "$1" = run ]; then\n'
                '  printf "api=ok\\nhidepid=0\\ncap=eb\\nsocks=0\\n"\n'
                '  exit 0\n'
                'fi\n'
                'exit 1\n')
            fake.chmod(0o755)
            driver = SimpleNamespace(
                work=work, root=repo, release='img1-preflight-fixture',
                docker=str(fake), prefix='wp14b-img1',
                env={'PATH': str(path_bin) + os.pathsep + os.defpath,
                     'HOME': str(work), 'LANG': 'C.UTF-8',
                     'PYTHONDONTWRITEBYTECODE': '1'})
            wp14b_cases.preflight(driver)

            host = work / 'host'
            audit = host / 'audit' / 'ops.jsonl'
            self.assertTrue(host.is_dir() and not host.is_symlink())
            self.assertEqual(host.resolve().parent, work.resolve())
            ambient = os.environ.get('THALA_HOST_ROOT')
            if ambient:
                self.assertNotEqual(pathlib.Path(ambient).resolve(), host.resolve())
            self.assertTrue(audit.is_file() and not audit.is_symlink())
            self.assertEqual(audit.stat().st_mode & 0o777, 0o600)
            text = audit.read_text()
            self.assertNotIn('img1-preflight-fixture', text)
            rows = [json.loads(line) for line in text.splitlines() if line.strip()]
            self.assertEqual(len(rows), 1, rows)
            row = rows[0]
            self.assertEqual(row['command'], 'preflight')
            self.assertIs(row['mutating'], True)
            self.assertEqual(row['prev_hash'], '0' * 64)
            payload = {key: value for key, value in row.items() if key != 'hash'}
            body = json.dumps(payload, separators=(',', ':'), sort_keys=True)
            digest = hashlib.sha256((row['prev_hash'] + '\n' + body).encode()).hexdigest()
            self.assertEqual(row['hash'], digest)

            trace_path = work / 'ctl' / 'docker-trace.jsonl'
            trace = [json.loads(line) for line in trace_path.read_text().splitlines()]
            self.assertTrue(trace and trace[0][0] == 'run', trace)
            self.assertIn('img1-preflight-fixture', trace[0])
            network = trace[0].index('--network')
            self.assertEqual(trace[0][network + 1], 'none')
            recorded = calls.read_text().splitlines()
            self.assertIn('run', recorded)
            self.assertNotIn('BLOCKED-REAL-DOCKER', recorded)


if __name__ == '__main__':
    unittest.main()
