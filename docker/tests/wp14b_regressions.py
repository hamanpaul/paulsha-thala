#!/usr/bin/env python3
"""F-X0a/F-IMG4: host-only fail-closed regressions; no Docker or credentials."""
import copy
import importlib.util
import pathlib
import unittest
import contextlib
import io
import json
import tempfile
from types import SimpleNamespace
from unittest.mock import patch

# Independently transcribed from m4-spec §12.3; do not derive the oracle from
# the driver's list, or deleting a required fixture could silently pass.
SPEC_PROD = ('F-INIT4', 'F-INIT5', 'F-IMG1', 'F-IMG2', 'F-IMG3', 'F-IMG4',
             'F-IMG5', 'F-IMG8', 'F-IMG9', 'F-C8A1', 'F-C8B1', 'F-C8B3',
             'F-C8C1', 'F-C8C2', 'F-VOL1', 'F-VOL3', 'F-REL1',
             'F-CT1', 'F-CT2', 'F-CT3', 'F-CT5', 'F-CT7',
             'F-ISO4', 'F-ISO12', 'F-ISO14', 'F-SNAP6')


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
                           'fixtures': [], 'errors': []}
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
            {'harness': 'agy', 'cli_present': False, 'version': None},
            {'harness': 'pi', 'cli_present': False, 'version': None}]}
        wp14b_cases.check_image_discovery(body, 'agy,pi')
        bad = copy.deepcopy(body)
        bad['discovered'][2] = dict(body['discovered'][0])
        with self.assertRaises(AssertionError):
            wp14b_cases.check_image_discovery(bad, 'agy,pi')
        bad = copy.deepcopy(body)
        bad['discovered'][2]['cli_present'] = True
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

    def test_img4_rejects_manifest_and_lockfile_drift(self):
        driver = self.driver()
        root = pathlib.Path(__file__).resolve().parents[2]
        import json
        lock = json.loads((root / 'docker/harness/package-lock.json').read_text())
        manifest = {'codex': 'codex-cli 0.162.1', 'claude': '2.1.300 (Claude Code)',
                    'agy': 'agy 1.3.5', 'pi': 'pi 0.1.0'}
        driver.check_versions(manifest, dict(manifest), lock)
        wrong = dict(manifest, codex='codex-cli 0.162.10')
        with self.assertRaises(AssertionError):
            driver.check_versions(wrong, wrong, lock)
        with self.assertRaises(AssertionError):
            driver.check_versions(manifest, dict(manifest, pi='pi 0.2.0'), lock)
        changed = copy.deepcopy(lock)
        changed['packages']['node_modules/@openai/codex-linux-x64']['version'] = '0.162.2-linux-x64'
        with self.assertRaises(AssertionError):
            driver.check_versions(manifest, manifest, changed)

    def test_c8b1_cancel_collection_uses_existing_failed_outcome_contract(self):
        driver = self.driver()
        self.assertTrue(hasattr(driver, 'check_cancel_collection'), 'cancel collection oracle missing')
        driver.check_cancel_collection([{'outcome': 'failed'}], [('claim_rejected',)])
        for results, requests in (([], [('claim_rejected',)]),
                                  ([{'outcome': 'completed'}], [('claim_rejected',)]),
                                  ([{'outcome': 'failed'}], [])):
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

    def test_build_sh_rejects_partial_vendor_sources(self):
        import os
        import subprocess
        root = pathlib.Path(__file__).resolve().parents[2]
        base_env = dict(os.environ, PATH='/usr/bin:/bin')
        for bad_env, expected_msg in (
            ({'THALA_AGY_URL': 'https://example.invalid/agy', 'THALA_AGY_SHA256': '',
              'THALA_PI_URL': '', 'THALA_PI_SHA256': ''},
             'prod requires both THALA_AGY_URL and THALA_AGY_SHA256, or neither'),
            ({'THALA_AGY_URL': '', 'THALA_AGY_SHA256': 'a' * 64,
              'THALA_PI_URL': '', 'THALA_PI_SHA256': ''},
             'prod requires both THALA_AGY_URL and THALA_AGY_SHA256, or neither'),
            ({'THALA_AGY_URL': '', 'THALA_AGY_SHA256': '',
              'THALA_PI_URL': 'https://example.invalid/pi', 'THALA_PI_SHA256': ''},
             'prod requires both THALA_PI_URL and THALA_PI_SHA256, or neither'),
            ({'THALA_AGY_URL': '', 'THALA_AGY_SHA256': '',
              'THALA_PI_URL': '', 'THALA_PI_SHA256': 'b' * 64},
             'prod requires both THALA_PI_URL and THALA_PI_SHA256, or neither'),
        ):
            env = dict(base_env, **bad_env)
            result = subprocess.run(
                ['bash', str(root / 'docker/build.sh'), '--target', 'prod', '--tag', 'thala-test:reject'],
                capture_output=True, text=True, env=env, cwd=str(root)
            )
            self.assertEqual(result.returncode, 1, f"expected exit 1 for {bad_env}, got {result.returncode}")
            self.assertIn(expected_msg, result.stderr)

    def test_check_versions_absent_label_matches_manifest_and_actual_binaries(self):
        driver = self.driver()
        root = pathlib.Path(__file__).resolve().parents[2]
        import json
        lock = json.loads((root / 'docker/harness/package-lock.json').read_text())
        base_manifest = {'codex': 'codex-cli 0.162.1', 'claude': '2.1.300 (Claude Code)'}

        # 1. When absent is 'agy,pi', manifest and actual must have only codex & claude
        driver.check_versions(base_manifest, dict(base_manifest), lock, absent='agy,pi')

        # 2. If manifest contains agy but label declares agy absent -> FAIL (declared absent but exists)
        manifest_with_agy = dict(base_manifest, agy='agy 1.3.5')
        with self.assertRaises(AssertionError):
            driver.check_versions(manifest_with_agy, dict(base_manifest), lock, absent='agy,pi')

        # 3. If actual contains agy but label declares agy absent -> FAIL (declared absent but exists)
        with self.assertRaises(AssertionError):
            driver.check_versions(base_manifest, manifest_with_agy, lock, absent='agy,pi')

        # 4. If label does not declare absent (absent=''), but manifest misses agy & pi -> FAIL (drift)
        with self.assertRaises(AssertionError):
            driver.check_versions(base_manifest, dict(base_manifest), lock, absent='')

        # 5. Unauthorized absent harness (e.g. codex cannot be absent) -> FAIL
        with self.assertRaises(AssertionError):
            driver.check_versions(base_manifest, dict(base_manifest), lock, absent='codex')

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
        ]
        versions = {'codex': 'codex-cli 0.162.1', 'claude': '2.1.300 (Claude Code)'}
        profiles = [{'models': ['wp14b-fixture']}]

        # Honest discovery: agy and pi are not present (cli_present=False, version=None)
        body = {'discovered': [
            {'harness': 'codex', 'cli_present': True, 'version': 'codex-cli 0.162.1',
             'available_models': ['codex'], 'login': 'logged_out', 'quota_readable': False, 'skill_support': 'unknown'},
            {'harness': 'claude', 'cli_present': True, 'version': '2.1.300 (Claude Code)',
             'available_models': ['claude'], 'login': 'logged_out', 'quota_readable': False, 'skill_support': 'unknown'},
            {'harness': 'agy', 'cli_present': False, 'version': None,
             'available_models': ['agy'], 'login': 'unknown', 'quota_readable': False, 'skill_support': 'unknown'},
            {'harness': 'pi', 'cli_present': False, 'version': None,
             'available_models': ['wp14b-fixture'], 'login': 'logged_out', 'quota_readable': False, 'skill_support': 'unknown'},
        ]}
        wp14b_cases.check_snapshot(body, tables, versions, profiles, absent='agy,pi')

        # Dishonest discovery: declared absent but cli_present=True -> FAIL
        dishonest = copy.deepcopy(body)
        dishonest['discovered'][2]['cli_present'] = True
        dishonest['discovered'][2]['version'] = 'agy 1.3.5'
        with self.assertRaises(AssertionError):
            wp14b_cases.check_snapshot(dishonest, tables, versions, profiles, absent='agy,pi')

        # Missing required harness (codex not present) -> FAIL
        missing_codex = copy.deepcopy(body)
        missing_codex['discovered'][0]['cli_present'] = False
        with self.assertRaises(AssertionError):
            wp14b_cases.check_snapshot(missing_codex, tables, versions, profiles, absent='agy,pi')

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
            for name, ver in (('codex', 'codex-cli 0.162.1'), ('claude', '2.1.300 (Claude Code)')):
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
            self.assertEqual(set(data.keys()), {'codex', 'claude'})
            self.assertNotIn('agy', data)
            self.assertNotIn('pi', data)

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



if __name__ == '__main__':
    unittest.main()
