#!/usr/bin/env python3
"""F-X0a/F-IMG4: host-only fail-closed regressions; no Docker or credentials."""
import copy
import importlib.util
import pathlib
import unittest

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
            'thala.flavor': 'prod', 'org.opencontainers.image.revision': 'b' * 40}}}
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


if __name__ == '__main__':
    unittest.main()
