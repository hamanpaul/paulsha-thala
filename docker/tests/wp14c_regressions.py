#!/usr/bin/env python3
"""WP14c host regressions: temporary synthetic inputs, no Docker/AI/credentials."""
import contextlib
import copy
import importlib.util
import io
import json
import os
from pathlib import Path
import tempfile
import unittest
import sys
import subprocess
from unittest.mock import patch

sys.path.insert(0, str(Path(__file__).resolve().parent))


class RealHarnessTests(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        path = Path(__file__).with_name('wp14c.py')
        cls.module = None
        if path.is_file():
            spec = importlib.util.spec_from_file_location('wp14c', path)
            cls.module = importlib.util.module_from_spec(spec)
            spec.loader.exec_module(cls.module)

    def driver(self):
        self.assertIsNotNone(self.module, 'WP14c real harness driver is missing')
        return self.module

    def test_x4_real_four_harness_discover_evidence_missing_credentials_deferred(self):
        m = self.driver()
        with tempfile.TemporaryDirectory() as directory:
            missing = m.credential_inventory(Path(directory))
            rows = []
            m.case(rows, 'F-X4a', missing, lambda: self.fail('must not run'))
            self.assertEqual(rows[0]['result'], 'DEFERRED')
            self.assertEqual(set(rows[0]['missing']),
                             {'.codex/auth.json', '.claude/.credentials.json', 'pi/key'})
            self.assertEqual(m.overall(rows, False), 'DEFERRED')

    def test_partial_credentials_only_defer_dependent_cases(self):
        m = self.driver()
        rows = []
        missing = {'codex': '.codex/auth.json', 'pi': 'pi/key'}
        m.case(rows, 'F-X1b', missing, lambda: self.fail('must not run'))
        m.case(rows, 'F-Q5', missing, lambda: {'job': 'claude-job'})
        self.assertEqual([r['result'] for r in rows], ['DEFERRED', 'PASS'])

    def test_executed_failure_never_becomes_deferred(self):
        m = self.driver()
        def fail():
            raise OSError('private-source-path-and-content')
        rows = []
        m.case(rows, 'F-X1b', {}, fail)
        self.assertEqual(rows[0]['result'], 'FAIL')
        self.assertEqual(m.overall(rows, False), 'FAIL')
        self.assertNotIn('private-source', json.dumps(rows))

    def test_token_scan_hit_fails_and_never_echoes_content(self):
        m = self.driver()
        for value in ('sk-ant-synthetic-value', 'Bearer synthetic',
                      '"access_token":"synthetic"', 'refresh_token=synthetic',
                      'Authorization: synthetic', 'sk-proj-abcdefghijklmnop',
                      'ANTHROPIC_AUTH_TOKEN=synthetic', 'api_key=synthetic'):
            with self.subTest(value=value):
                self.assertTrue(m.token_hit(value.encode()))
                self.assertEqual(m.overall([{'result': 'PASS'}], True), 'FAIL')
        self.assertFalse(m.token_hit(b'{"input_tokens":12,"output_tokens":2}'))

    def test_job_limit_refuses_seventh_before_submission_and_counts_attempts(self):
        m = self.driver()
        limit = m.JobLimit()
        for _ in range(6):
            limit.reserve()
        with self.assertRaises(m.Failure):
            limit.reserve()
        with self.assertRaises(m.Failure):
            limit.observe([{'job_id': 'same', 'attempt': i} for i in range(1, 8)])

    def test_final_output_suppresses_credential_paths_and_content(self):
        m = self.driver()
        output = io.StringIO()
        evidence = {'result': 'PASS', 'fixtures': [], 'errors': [],
                    'unexpected': '/private/credential-source secret-body'}
        with contextlib.redirect_stdout(output):
            status = m.emit(evidence, ['/private/credential-source'])
        self.assertEqual(status, 1)
        self.assertNotIn('/private/credential-source', output.getvalue())
        self.assertNotIn('secret-body', output.getvalue())
        self.assertEqual(output.getvalue().count('EVIDENCE '), 1)

    def test_image_tree_and_prod_flavor_are_required(self):
        m = self.driver()
        labels = {'thala.flavor': 'prod', 'thala.source-tree': 'a' * 40,
                  'thala.harness-absent': ''}
        # WP14b pins org.opencontainers.image.revision, not a tag or host hash fragment.
        labels['org.opencontainers.image.revision'] = 'a' * 40
        image = {'Id': 'sha256:' + 'b' * 64, 'Config': {
            'Labels': labels, 'Entrypoint': ['/usr/bin/tini', '-s', '--', '/opt/thala/bin/thala-init']}}
        m.check_image(image, 'a' * 40)
        for key, value in (('thala.flavor', 'ci-release'),
                           ('org.opencontainers.image.revision', 'c' * 40),
                           ('thala.harness-absent', 'pi')):
            bad = copy.deepcopy(image)
            bad['Config']['Labels'][key] = value
            with self.assertRaises((m.Failure, AssertionError)):
                m.check_image(bad, 'a' * 40)

    def planning(self):
        return {'job': {'job_id': 'j1', 'attempt': 1, 'stage_id': 'planning',
                        'persona': 'planner', 'agent_harness': 'codex',
                        'agent_model': 'gpt-6-luna', 'terminal_collected': 1},
                'result': {'outcome': 'completed', 'acceptance': 'applied',
                           'mismatch_json': '[]', 'used_skills_json': '[["baseline","d1"]]'},
                'launch': {'isolation': 'uid_separated', 'uid_gid': [23100, 23100],
                           'agent_model': {'harness': 'codex', 'model': 'gpt-6-luna'},
                           'skill_list_digest': 'list1', 'materialized_skills': [['baseline', 'd1']]},
                'runtime': {'isolation': 'uid_separated', 'launched_unix': 1700000000},
                'terminal': {'exit_code': 0, 'timed_out': False,
                             'observed_agent_model': {'harness': 'codex', 'model': 'gpt-6-luna'},
                             'skills_after': [['baseline', 'd1']],
                             'used_skills': [['baseline', 'd1']], 'skill_usage_reported': True},
                'pinned': {'body_digest': 'list1', 'entries': [
                    {'name': 'baseline', 'digest': 'd1', 'validation': 'valid'}]},
                'skill_reads': ['baseline'], 'core_uid': 23003,
                'lease_uid': 23100, 'adopted': True}

    def test_c5_container_real_codex_claude_observed_equals_selected(self):
        m = self.driver()
        m.check_planning(self.planning(), require_skills=True)
        for field, value in (('observed_agent_model', {'harness': 'codex', 'model': 'wrong'}),
                             ('skills_after', []), ('skill_usage_reported', False)):
            bad = self.planning()
            bad['terminal'][field] = value
            with self.assertRaises(m.Failure):
                m.check_planning(bad, require_skills=True)
        bad = self.planning()
        bad['launch']['uid_gid'] = [23003, 23003]
        with self.assertRaises(m.Failure):
            m.check_planning(bad, require_skills=True)

    def test_x5_real_quota_change_reflected_container_requires_both_windows(self):
        m = self.driver()
        events = [{'type': 'rate_limit_event', 'rate_limit_info': {'unifiedWindows': {
            'seven_day': {'utilization': .25, 'resetsAt': 2000000000},
            'five_hour': {'utilization': .5, 'resetsAt': 1900000000}}}}]
        quota = {'weekly_remaining_pct': 75, 'five_hour_exhausted': False,
                 'weekly_reset_unix': 2000000000, 'five_hour_reset_unix': 1900000000,
                 'weekly_observed_unix': 1700000001, 'five_hour_observed_unix': 1700000001}
        m.check_quota(events, quota, 1700000000)
        with self.assertRaises(m.Failure):
            m.check_quota([], quota, 1700000000)
        bad = dict(quota, weekly_remaining_pct=100)
        with self.assertRaises(m.Failure):
            m.check_quota(events, bad, 1700000000)

    def test_s9_6_container_new_skill_visible_real_job_requires_one_extra(self):
        m = self.driver()
        before = self.planning()
        after = copy.deepcopy(before)
        after['launch']['materialized_skills'].append(['probe', 'd2'])
        after['pinned']['entries'].append({'name': 'probe', 'digest': 'd2', 'validation': 'valid'})
        after['terminal']['skills_after'].append(['probe', 'd2'])
        after['launch']['skill_list_digest'] = after['pinned']['body_digest'] = 'list2'
        m.check_new_skill(before, after, 'probe')
        with self.assertRaises(m.Failure):
            m.check_new_skill(before, before, 'probe')

    def test_x7_real_pi_fallback_evidence_requires_native_usage_and_settle(self):
        m = self.driver()
        selected = {'harness': 'pi', 'model': 'claude-haiku-5-5'}
        data = {'selected': selected, 'usage': {
            'source': 'api_response', 'input_tokens': 20, 'output_tokens': 5,
            'cache_read_tokens': 0, 'cache_write_tokens': 0, 'settled_units': 1},
            'events': [{'type': 'message_end', 'message': {'role': 'assistant',
                'model': 'claude-haiku-5-5', 'usage': {
                    'input': 20, 'output': 5, 'cacheRead': 0, 'cacheWrite': 0, 'totalTokens': 25}}}],
            'trace': {'candidates': [selected], 'excluded': [], 'skipped': [
                {'subscription': h, 'decision': 'unavailable_doctor'} for h in ('codex', 'claude', 'agy')],
                'selected': selected, 'entered_api': True, 'api_budget_remaining': 200,
                'api_estimate': 200, 'refusal': None, 'reason': 'missing_plan'},
            'reservation': {'reservation_id': 'r1'},
            'ledger': [{'kind': 'reserve', 'reservation_id': 'r1', 'amount': 200},
                       {'kind': 'bind', 'reservation_id': 'r1', 'amount': 200},
                       {'kind': 'usage', 'reservation_id': 'r1', 'amount': 1},
                       {'kind': 'settle', 'reservation_id': 'r1', 'amount': 1}]}
        m.check_pi(data)
        for kind in ('reserve', 'bind', 'usage', 'settle'):
            bad = copy.deepcopy(data)
            bad['ledger'].append(next(r.copy() for r in bad['ledger'] if r['kind'] == kind))
            with self.assertRaises(m.Failure) as failure:
                m.check_pi(bad)
            self.assertIsInstance(failure.exception, m.DetailedFailure)
            details = failure.exception.details
            self.assertEqual(details['api_budget']['kind_counts'][kind], 2)
            self.assertEqual(details['api_budget']['kinds'], [r['kind'] for r in bad['ledger']])
            self.assertEqual(details['api_budget']['reservation'], {'reservation_id': 'r1'})
        for kind in ('reserve', 'bind', 'usage', 'settle'):
            bad = copy.deepcopy(data)
            bad['ledger'] = [r for r in bad['ledger'] if r['kind'] != kind]
            with self.assertRaises(m.Failure) as failure:
                m.check_pi(bad)
            self.assertIsInstance(failure.exception, m.DetailedFailure)
            counts = failure.exception.details['api_budget']['kind_counts']
            self.assertIn(kind, counts)
            self.assertEqual(counts[kind], 0)
        bad = copy.deepcopy(data)
        bad['usage']['settled_units'] = 2
        with self.assertRaises(m.Failure) as failure:
            m.check_pi(bad)
        self.assertIsInstance(failure.exception, m.DetailedFailure)
        configured = copy.deepcopy(data)
        configured['dispatch_enabled'] = {
            'codex': False, 'claude': False, 'agy': False, 'pi': True, 'copilot': False}
        configured['trace']['skipped'] = []
        m.check_pi(configured)
        configured['dispatch_enabled']['codex'] = True
        with self.assertRaises(m.Failure):
            m.check_pi(configured)
        for field, value in (('events', []), ('ledger', []), ('trace', {})):
            bad = copy.deepcopy(data)
            bad[field] = value
            with self.assertRaises(m.Failure):
                m.check_pi(bad)

    def test_x7_probe_keeps_unbound_reserve_and_release_by_reservation(self):
        import sqlite3
        import wp14c_probe as probe
        with tempfile.TemporaryDirectory() as directory:
            path = Path(directory) / 'state.db'
            with sqlite3.connect(path) as db:
                for statement in (
                    'CREATE TABLE snapshots (snapshot_id TEXT, kind TEXT, observed_seq INTEGER)',
                    'CREATE TABLE isolated_snapshots (snapshot_id TEXT)',
                    'CREATE TABLE jobs (job_id TEXT, attempt INTEGER, claim_id TEXT, agent_harness TEXT, skill_list_digest TEXT)',
                    'CREATE TABLE job_results (job_id TEXT, attempt INTEGER, outcome TEXT, acceptance TEXT, mismatch_json TEXT, used_skills_json TEXT, failure_class TEXT)',
                    'CREATE TABLE job_usage (job_id TEXT, attempt INTEGER)',
                    'CREATE TABLE uid_leases (job_id TEXT, attempt INTEGER, uid INTEGER)',
                    'CREATE TABLE plans (claim_id TEXT, adopted_decision_id TEXT)',
                    'CREATE TABLE job_api_reservations (job_id TEXT, attempt INTEGER, reservation_id TEXT, budget_id TEXT, profile TEXT)',
                    'CREATE TABLE job_selection_traces (job_id TEXT, attempt INTEGER, trace_json TEXT)',
                    'CREATE TABLE budget_ledger (job_id TEXT, attempt INTEGER, reservation_id TEXT, budget_id TEXT, kind TEXT, amount INTEGER)',
                ):
                    db.execute(statement)
                db.execute("INSERT INTO jobs VALUES ('j1', 1, 'c1', 'pi', 's1')")
                db.execute("INSERT INTO job_results VALUES ('j1', 1, 'completed', 'applied', '[]', '[]', NULL)")
                db.execute("INSERT INTO job_api_reservations VALUES ('j1', 1, 'r1', 'b1', 'anthropic')")
                for kind in ('estimate', 'reserve', 'bind', 'usage', 'settle', 'release'):
                    bound = kind in ('bind', 'usage', 'settle')
                    db.execute('INSERT INTO budget_ledger VALUES (?, ?, ?, ?, ?, ?)',
                               ('j1' if bound else None, 1 if bound else None, 'r1', 'b1', kind, 1))
                db.execute("INSERT INTO budget_ledger VALUES ('j1', 1, 'claim-reservation', 'claim-budget', 'settle', 1)")
            record = dict(self.planning()['launch'], **self.planning()['runtime'], **self.planning()['terminal'])
            real_connect = sqlite3.connect
            with patch.object(probe, 'scan', return_value={'scan_clean': True}), \
                    patch.object(probe, 'config', return_value={'paths': {'runtime_root': directory}, 'core_uid': [1000, 1000], 'harness_tables': []}), \
                    patch.object(probe.sqlite3, 'connect', side_effect=lambda *a, **kw: real_connect(path)), \
                    patch.object(probe, 'read_json', return_value=record):
                data = probe.observe()['records']['j1@1']['pi']
            self.assertEqual([r['kind'] for r in data['ledger']],
                             ['estimate', 'reserve', 'bind', 'usage', 'settle', 'release'])

    def test_codex_image_default_grants_job_home_write_access(self):
        root = Path(__file__).resolve().parents[2]
        with tempfile.TemporaryDirectory() as directory:
            output = Path(directory) / 'daemon.json'
            subprocess.run([sys.executable, str(root / 'docker/generate-default-config.py'),
                            str(root / 'crates/thala-daemon/harness'), str(output)], check=True)
            table = next(t for t in json.loads(output.read_text())['harness_tables'] if t['harness'] == 'codex')
            self.assertIn(['--add-dir', '{home}'], [table['launch_argv'][i:i+2] for i in range(len(table['launch_argv'])-1)])

    def test_subprocess_disclosure_is_captured_and_suppressed(self):
        m = self.driver()
        driver = m.Driver('prod', Path(__file__).resolve().parents[2], None)
        try:
            output = io.StringIO()
            with contextlib.redirect_stdout(output), contextlib.redirect_stderr(output):
                with self.assertRaises(m.Failure):
                    driver.run([sys.executable, '-c', 'print("sk-ant-synthetic-test-value")'])
            self.assertEqual(output.getvalue(), '')
            self.assertTrue(driver.leaked)
            # A previous hit must not prevent subsequent cleanup commands.
            self.assertEqual(driver.run([sys.executable, '-c', 'print("clean")']).returncode, 0)
        finally:
            driver.close()

    def test_driver_environment_never_inherits_host_credentials(self):
        m = self.driver()
        with patch.dict('os.environ', {'ANTHROPIC_AUTH_TOKEN': 'synthetic-private',
                        'THALA_HOST_ENV': '/synthetic/private-env',
                        'THALA_CREDENTIAL_SOURCE': '/synthetic/wrong-source'}):
            driver = m.Driver('prod', Path(__file__).resolve().parents[2], None)
        try:
            self.assertNotIn('ANTHROPIC_AUTH_TOKEN', driver.env)
            self.assertNotIn('THALA_HOST_ENV', driver.env)
            self.assertNotIn('THALA_CREDENTIAL_SOURCE', driver.env)
            driver.name = driver.prefix + '-runtime'
            with patch.object(driver, 'run') as run:
                driver.ctl('sync-creds', '--remove', 'claude')
            self.assertEqual(run.call_args.kwargs['env']['THALA_CONTAINER'], driver.name)
        finally:
            driver.close()

    def test_scan_full_output_including_token_split_across_blocks(self):
        m = self.driver()
        import wp14c_probe
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            (root / 'stdout.log').write_bytes(b'x' * 65534 + b'sk-ant-synthetic')
            self.assertFalse(wp14c_probe.scan_files([root]))
            (root / 'stdout.log').write_bytes(b'{"input_tokens":12}')
            self.assertTrue(wp14c_probe.scan_files([root]))

    def test_scan_vendor_static_excluded_from_pattern_but_not_value_match(self):
        self.driver()
        import wp14c_probe
        fake = [b'synthetic-credential-value-0001']
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            system = root / 'job-homes/j1@1/.codex/skills/.system/openai-docs'
            system.mkdir(parents=True)
            doc = system / 'guide.md'
            doc.write_text('send header authorization: <value> to the API\n')
            self.assertTrue(wp14c_probe.scan_files([root], cred_values=fake))
            # Real credential value inside .system is still a leak.
            doc.write_text('note ' + fake[0].decode() + ' end\n')
            self.assertFalse(wp14c_probe.scan_files([root], cred_values=fake))
            # Value split across read blocks is also caught.
            doc.write_bytes(b'x' * 65530 + fake[0])
            self.assertFalse(wp14c_probe.scan_files([root], cred_values=fake))
            doc.unlink()
            # Any other output file with the value is a leak.
            (root / 'stdout.log').write_text(fake[0].decode())
            self.assertFalse(wp14c_probe.scan_files([root], cred_values=fake))
            (root / 'stdout.log').write_text('clean')
            self.assertTrue(wp14c_probe.scan_files([root], cred_values=fake))

    def test_scan_token_pattern_still_flagged_outside_exact_vendor_prefix(self):
        self.driver()
        import wp14c_probe
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            for rel in ('job-homes/j1@1/out.md', 'job-homes/j1@1/.codex/skills/other/x.md',
                        'job-homes/j1@1/sub/.codex/skills/.system/x.md', 'x/job-homes/j1@1/.codex/skills/.system/x.md'):
                path = root / rel
                path.parent.mkdir(parents=True, exist_ok=True)
                path.write_text('authorization: abc\n')
                self.assertFalse(wp14c_probe.scan_files([root], cred_values=[]), rel)
                path.unlink()
            # Symlinked .system directory is never followed (scan stays inside the root).
            outside = root / 'outside'
            outside.mkdir()
            (outside / 'x.md').write_text('authorization: abc\n')
            home = root / 'job-homes/j2@1/.codex/skills'
            home.mkdir(parents=True)
            (home / '.system').symlink_to(outside)
            self.assertTrue(wp14c_probe.scan_files([root / 'job-homes'], cred_values=[]))

    def test_credential_values_use_secret_keys_for_unknown_json_and_full_text(self):
        self.driver()
        import wp14c_probe
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            (root / 'unknown.json').write_text(json.dumps({
                'access_token': 'unknown-access-secret-12345',
                'api_key_short': 'tiny',
                'nested': {'client_secret': 'unknown-client-secret-12345',
                           'apiKey': 'unknown-api-key-secret-12345',
                           'password': 'unknown-password-secret-12345',
                           'account_id': 'account-identifier-12345',
                           'expiresAt': '2030-01-01T00:00:00Z',
                           'resource_type': 'subscription-type-12345',
                           'token_id': 'token-identifier-12345',
                           'allowed_scope': 'scope-identifier-12345',
                           'tenant_uuid': 'uuid-identifier-12345'},
                'email': 'person@example.invalid'}))
            (root / 'key').write_text('plain-text-key-abcdef\n')
            values = wp14c_probe.credential_values([directory])
            self.assertTrue({b'unknown-access-secret-12345',
                             b'unknown-client-secret-12345',
                             b'unknown-api-key-secret-12345',
                             b'unknown-password-secret-12345',
                             b'plain-text-key-abcdef'} <= set(values))
            for non_secret in (b'account-identifier-12345', b'2030-01-01T00:00:00Z',
                               b'subscription-type-12345', b'token-identifier-12345',
                               b'scope-identifier-12345', b'uuid-identifier-12345',
                               b'person@example.invalid', b'tiny'):
                self.assertNotIn(non_secret, values)
            with patch.object(wp14c_probe, 'credential_values', return_value=values):
                scan_dir = root / 'scan'
                scan_dir.mkdir()
                (scan_dir / 'o.log').write_text('prefix plain-text-key-abcdef')
                out = wp14c_probe.scan_files([scan_dir])
            self.assertIs(out, False)
            self.assertEqual(json.dumps(out), 'false')

    def test_load_host_values_reads_only_first_whitelisted_regular_credential_files(self):
        m = self.driver()
        import wp14c_probe
        with tempfile.TemporaryDirectory() as directory:
            source = Path(directory)
            linked = source / 'linked-credential.json'
            linked.write_text(json.dumps({'access_token': 'symlink-target-secret-value-12345'}))
            codex_primary = source / '.codex' / 'auth.json'
            codex_primary.parent.mkdir()
            codex_primary.symlink_to(linked)
            codex_alternate = source / 'codex' / 'auth.json'
            codex_alternate.parent.mkdir()
            codex_alternate.write_text(json.dumps({'access_token': 'codex-alternate-secret-value-12345'}))
            claude_primary = source / '.claude' / '.credentials.json'
            claude_primary.parent.mkdir()
            claude_primary.write_text(json.dumps({'claudeAiOauth': {
                'accessToken': 'claude-primary-secret-value-12345'}}))
            pi_alternate = source / '.pi' / 'key'
            pi_alternate.parent.mkdir()
            pi_alternate.write_text('pi-alternate-secret-value-12345')

            ordinary_text = 'ordinary-root-file-content-12345'
            nested_secret = 'nested-unrelated-secret-value-12345'
            (source / 'notes.txt').write_text(ordinary_text)
            nested = source / 'unrelated' / 'nested.json'
            nested.parent.mkdir()
            nested.write_text(json.dumps({'access_token': nested_secret}))

            previous = list(m._HOST_VALUES)
            try:
                m._HOST_VALUES[:] = m.load_host_values(source)
                values = set(m._HOST_VALUES)
                self.assertIn(b'codex-alternate-secret-value-12345', values)
                self.assertIn(b'claude-primary-secret-value-12345', values)
                self.assertIn(b'pi-alternate-secret-value-12345', values)
                self.assertNotIn(b'symlink-target-secret-value-12345', values)
                self.assertNotIn(ordinary_text.encode(), values)
                self.assertNotIn(nested_secret.encode(), values)
                self.assertFalse(m.token_hit(ordinary_text.encode()))
                self.assertFalse(m.token_hit(nested_secret.encode()))
            finally:
                m._HOST_VALUES[:] = previous

    def test_load_host_values_fails_closed_when_whitelisted_file_cannot_be_read(self):
        m = self.driver()
        import wp14c_probe
        with tempfile.TemporaryDirectory() as directory:
            path = Path(directory) / '.codex' / 'auth.json'
            path.parent.mkdir()
            path.write_text('{"tokens":{"access_token":"synthetic-value"}}')
            with patch.object(wp14c_probe, '_file_values', side_effect=PermissionError()):
                with self.assertRaises(m.Failure) as raised:
                    m.load_host_values(Path(directory))
            self.assertEqual(str(raised.exception),
                             'codex credential value load failed (PermissionError)')

    def test_known_credential_json_ignores_account_metadata_but_scans_secret_values(self):
        self.driver()
        import wp14c_probe
        with tempfile.TemporaryDirectory() as directory:
            source = Path(directory)
            codex = source / '.codex' / 'auth.json'
            codex.parent.mkdir()
            codex_access = 'codex-access-secret-value-12345"tail'
            codex.write_text(json.dumps({
                'tokens': {
                    'access_token': codex_access,
                    'refresh_token': 'codex-refresh-secret-value-12345',
                    'id_token': 'codex-id-secret-value-12345',
                    'account_id': 'codex-account-identifier-12345',
                    'email': 'codex-person@example.invalid',
                    'expires_at': '2030-01-01T00:00:00Z'},
                'OPENAI_API_KEY': 'openai-api-secret-value-12345'}))
            claude = source / '.claude' / '.credentials.json'
            claude.parent.mkdir()
            claude.write_text(json.dumps({'claudeAiOauth': {
                'accessToken': 'claude-access-secret-value-12345',
                'refreshToken': 'claude-refresh-secret-value-12345',
                'apiKey': 'claude-extra-api-secret-value-12345',
                'accountId': 'claude-account-identifier-12345',
                'email': 'claude-person@example.invalid',
                'expiresAt': '2030-01-01T00:00:00Z',
                'tokenId': 'claude-token-identifier-12345',
                'scope': 'claude-scope-identifier-12345'}}))
            pi_key = source / 'pi' / 'key'
            pi_key.parent.mkdir()
            pi_key.write_text('pi-key-secret-material-12345')
            forge = source / '.config' / 'gh' / 'hosts.yml'
            forge.parent.mkdir(parents=True)
            forge.write_text('github.com:\n  oauth_token: forge-token-secret-material-12345\n')

            values = wp14c_probe.credential_values([source])
            value_set = set(values)
            expected = {
                codex_access.encode(),
                b'codex-refresh-secret-value-12345',
                b'codex-id-secret-value-12345',
                b'openai-api-secret-value-12345',
                b'claude-access-secret-value-12345',
                b'claude-refresh-secret-value-12345',
                b'claude-extra-api-secret-value-12345',
                b'pi-key-secret-material-12345',
                b'github.com:\n  oauth_token: forge-token-secret-material-12345',
            }
            self.assertTrue(expected <= value_set)
            for non_secret in (b'codex-account-identifier-12345',
                               b'codex-person@example.invalid', b'2030-01-01T00:00:00Z',
                               b'claude-account-identifier-12345',
                               b'claude-person@example.invalid',
                               b'claude-token-identifier-12345',
                               b'claude-scope-identifier-12345'):
                self.assertNotIn(non_secret, value_set)
            escaped = json.dumps(codex_access)[1:-1].encode()
            self.assertIn(escaped, value_set)

            output = source / 'output'
            output.mkdir()
            captured = output / 'capture.json'
            for metadata in (b'codex-account-identifier-12345',
                             b'codex-person@example.invalid',
                             b'2030-01-01T00:00:00Z'):
                captured.write_bytes(metadata)
                self.assertTrue(wp14c_probe.scan_files([output], cred_values=values))
            for secret in (codex_access.encode(),
                           b'claude-refresh-secret-value-12345',
                           b'pi-key-secret-material-12345'):
                captured.write_bytes(secret)
                self.assertFalse(wp14c_probe.scan_files([output], cred_values=values))

    def test_models_cache_pattern_exemption_is_exact_and_still_compares_values(self):
        self.driver()
        import wp14c_probe
        fake = [b'credential-value-should-still-match-12345']
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            exact = root / 'job-homes/j1@1/.codex/models_cache.json'
            exact.parent.mkdir(parents=True)
            exact.write_text('{"description":"authorization: static cache metadata"}')
            self.assertTrue(self.driver().token_hit(exact.read_bytes()))
            self.assertTrue(wp14c_probe.scan_files([root], cred_values=fake))
            exact.write_text(fake[0].decode())
            self.assertFalse(wp14c_probe.scan_files([root], cred_values=fake))

            exact.unlink()
            for relative in (
                'job-homes/j1@1/.codex/models_cache.json.bak',
                'job-homes/j1@1/child/.codex/models_cache.json',
                'nested/job-homes/j1@1/.codex/models_cache.json'):
                path = root / relative
                path.parent.mkdir(parents=True, exist_ok=True)
                path.write_text('{"description":"authorization: must remain scanned"}')
                self.assertTrue(self.driver().token_hit(path.read_bytes()))
                self.assertFalse(wp14c_probe.scan_files([root], cred_values=fake), relative)
                path.unlink()

    def test_x4_discover_requires_exact_five_harnesses_and_adapter_login_states(self):
        m = self.driver()
        names = ('codex', 'claude', 'agy', 'pi', 'copilot')
        config = {'harness_tables': [{'harness': h, 'models': [] if h == 'agy' else ['m'],
                    'skill_support': 'unknown', 'dispatch_enabled': h not in ('agy', 'copilot')}
                   for h in names],
                  'api_profiles': [{'models': ['m']}]}
        data = {'discovered': [{'harness': h, 'cli_present': True, 'version': '1.0',
            'available_models': [] if h == 'agy' else ['m'], 'skill_support': 'unknown',
            'login': 'unknown' if h in ('agy', 'copilot') else 'logged_in',
            'quota_readable': False} for h in names]}
        manifest = {h: '1.0' for h in names}
        m.check_discover(data, manifest, config)
        missing = copy.deepcopy(data)
        missing['discovered'].pop()
        with self.assertRaises(m.Failure):
            m.check_discover(missing, manifest, config)
        for field, value in (('version', '9.0'), ('cli_present', False), ('available_models', []),
                             ('login', 'logged_out'), ('quota_readable', True),
                             ('skill_support', 'unsupported')):
            bad = copy.deepcopy(data)
            bad['discovered'][0][field] = value
            with self.subTest(field=field), self.assertRaises(m.Failure):
                m.check_discover(bad, manifest, config)
        bad_copilot_login = copy.deepcopy(data)
        bad_copilot_login['discovered'][-1]['login'] = 'logged_in'
        with self.assertRaises(m.Failure):
            m.check_discover(bad_copilot_login, manifest, config)
        bad_dispatch = copy.deepcopy(config)
        bad_dispatch['harness_tables'][-1]['dispatch_enabled'] = True
        with self.assertRaises(m.Failure):
            m.check_discover(data, manifest, bad_dispatch)

        owner_disabled = copy.deepcopy(data)
        owner_disabled['discovered'][-1].update(
            unavailable_reason='owner_disabled', version=None, available_models=[], login='unknown')
        m.check_discover(owner_disabled, manifest, config)
        for field, value in (('login', 'logged_out'), ('available_models', ['m']),
                             ('cli_present', False), ('quota_readable', True)):
            bad = copy.deepcopy(owner_disabled)
            bad['discovered'][-1][field] = value
            with self.subTest(owner_disabled_field=field), self.assertRaises(m.Failure):
                m.check_discover(bad, manifest, config)

    def test_missing_all_credentials_emit_six_deferred_and_no_setup_or_jobs(self):
        m = self.driver()
        driver = m.Driver('prod', Path(__file__).resolve().parents[2], None)
        output = io.StringIO()
        with tempfile.TemporaryDirectory() as directory, \
                patch.dict('os.environ', {'THALA_WP14C_CRED_SOURCE': directory}), \
                patch.object(m, 'Driver', return_value=driver), \
                patch.object(driver, 'verify'), patch.object(driver, 'setup') as setup, \
                contextlib.redirect_stdout(output):
            status = m.host('prod')
        self.assertEqual(status, 0)
        setup.assert_not_called()
        evidence = json.loads(output.getvalue().split('EVIDENCE ')[1])
        self.assertEqual(evidence['result'], 'DEFERRED')
        self.assertEqual(evidence['jobs_submitted'], 0)
        self.assertEqual({r['fixture'] for r in evidence['fixtures']},
                         {'F-X4a', 'F-X1b', 'F-Q5', 'F-CRED7', 'F-X6a', 'F-B7'})
        self.assertTrue(all(r['result'] == 'DEFERRED' for r in evidence['fixtures']))
        self.assertNotIn('PASS ', output.getvalue())

    def test_job_is_reserved_only_when_actually_submitted(self):
        m = self.driver()
        driver = object.__new__(m.Driver)
        driver.records, driver.job_errors = {}, {}
        driver.jobs = m.JobLimit()
        driver.observe = lambda: {'discovered': [], 'skills': {}}
        driver.exec = lambda *args, **kwargs: self.fail('must not submit before snapshots are ready')
        driver.cli = driver.exec
        with patch.object(m, 'wait_for', side_effect=m.Failure('timeout: snapshot')):
            with self.assertRaises(m.Failure):
                driver.ensure_job('codex', 'codex')
        self.assertEqual(driver.jobs.submitted, 0)
        # The attempt marker stays, so a timeout never resubmits.
        with self.assertRaises(m.Failure):
            driver.ensure_job('codex', 'codex')
        self.assertEqual(driver.jobs.submitted, 0)

        sent = []
        driver = object.__new__(m.Driver)
        driver.records, driver.job_errors = {}, {}
        driver.jobs = m.JobLimit()
        driver.exec = lambda *args, **kwargs: sent.append('input')
        def cli(*args):
            sent.append('submit')
            raise m.Failure('stop after submit')
        driver.cli = cli
        with patch.object(m, 'wait_for', return_value=True):
            with self.assertRaises(m.Failure):
                driver.ensure_job('claude', 'claude')
        self.assertEqual(sent, ['input', 'submit'])
        self.assertEqual(driver.jobs.submitted, 1)

    def test_x5_real_credential_removal_container_enforces_thirty_seconds(self):
        m = self.driver()
        for elapsed, passes in ((2, True), (31, False)):
            with tempfile.TemporaryDirectory() as directory:
                delivered = Path(directory) / 'creds/claude/.credentials.json'
                delivered.parent.mkdir(parents=True)
                delivered.write_text('inert fixture')
                driver = object.__new__(m.Driver)
                driver.host_root = Path(directory)
                driver.observe = lambda: {'jobs': [], 'discovered': [
                    {'harness': 'claude', 'login': 'logged_in' if delivered.exists() else 'logged_out'}],
                    'quota': {'claude': {'credential_ok': delivered.exists()}}}
                def ctl(*args):
                    self.assertEqual(args, ('sync-creds', '--remove', 'claude'))
                    delivered.unlink()
                driver.ctl = ctl
                with patch.object(m.time, 'monotonic', side_effect=[0, 0, elapsed, elapsed, elapsed]):
                    if passes:
                        self.assertEqual(driver.remove_credential()['elapsed_secs'], 2)
                    else:
                        with self.assertRaises(m.Failure):
                            driver.remove_credential()

    def test_generated_submits_have_one_job_budgets_and_no_retry(self):
        self.driver()
        import wp14c_probe as probe
        with tempfile.TemporaryDirectory() as directory, \
                patch.object(probe, 'FIXTURE', Path(directory)), \
                patch.object(probe, 'config', return_value={'core_uid': [os.getuid(), os.getgid()]}), \
                patch.object(probe, 'observe', return_value={'scan_clean': True, 'skills': {'body_digest': 'd1'}}):
            for key, harness in (('codex', 'codex'), ('claude', 'claude'), ('probe', 'codex'), ('pi', 'pi')):
                probe.submit_input(key, harness)
                value = json.loads((Path(directory) / (key + '.json')).read_text())
                self.assertEqual(value['budget']['limit'], 1)
                self.assertEqual(value['authorization']['retry_limit'], 1)
                self.assertEqual(value['authorization']['max_concurrent_jobs_global'], 1)
                self.assertEqual([a['harness'] for a in value['authorization']['allowed_agent_models']], [harness])
                self.assertEqual(value['authorization']['api_fallback'],
                                 'allowed_after_subscriptions' if harness == 'pi' else 'forbidden')

    def test_submit_input_waits_for_snapshot_and_succeeds_when_it_appears(self):
        self.driver()
        import wp14c_probe as probe
        with tempfile.TemporaryDirectory() as directory, \
                patch.object(probe, 'FIXTURE', Path(directory)), \
                patch.object(probe, 'config', return_value={'core_uid': [os.getuid(), os.getgid()]}), \
                patch.object(probe, 'observe', side_effect=[
                    {'scan_clean': True, 'skills': {}},
                    {'scan_clean': True, 'skills': {}},
                    {'scan_clean': True, 'skills': {'body_digest': 'd-delayed'}}
                ]):
            probe.submit_input('codex', 'codex', timeout_secs=2)
            value = json.loads((Path(directory) / 'codex.json').read_text())
            goal = value['spec']['goal']
            self.assertIn('"skill_list_digest":"d-delayed"', goal)

    def test_submit_input_raises_key_error_when_snapshot_never_appears(self):
        self.driver()
        import wp14c_probe as probe
        with tempfile.TemporaryDirectory() as directory, \
                patch.object(probe, 'FIXTURE', Path(directory)), \
                patch.object(probe, 'config', return_value={'core_uid': [os.getuid(), os.getgid()]}), \
                patch.object(probe, 'observe', return_value={'scan_clean': True, 'skills': {}}):
            with self.assertRaises(KeyError) as cm:
                probe.submit_input('codex', 'codex', timeout_secs=0.01)
            self.assertEqual(cm.exception.args[0], 'body_digest')

    def test_probe_top_level_exception_diagnostics(self):
        import wp14c_probe as probe

        # 1. KeyError outputs missing key name
        stderr = io.StringIO()
        with contextlib.redirect_stderr(stderr), self.assertRaises(SystemExit):
            with patch.object(probe, 'submit_input', side_effect=KeyError('body_digest')):
                probe.main(['submit-input', 'codex', 'codex'])
        self.assertIn("FAIL WP14c container probe KeyError 'body_digest'", stderr.getvalue())

        # 2. IndexError outputs index
        stderr = io.StringIO()
        with contextlib.redirect_stderr(stderr), self.assertRaises(SystemExit):
            with patch.object(probe, 'submit_input', side_effect=IndexError(0)):
                probe.main(['submit-input', 'codex', 'codex'])
        self.assertIn("FAIL WP14c container probe IndexError '0'", stderr.getvalue())

        # 3. Secret token in exception is suppressed
        stderr = io.StringIO()
        with contextlib.redirect_stderr(stderr), self.assertRaises(SystemExit):
            with patch.object(probe, 'submit_input', side_effect=KeyError('sk-ant-secret-token')):
                probe.main(['submit-input', 'codex', 'codex'])
        self.assertIn("FAIL WP14c container probe KeyError", stderr.getvalue())
        self.assertNotIn("sk-ant-", stderr.getvalue())

        # 4. Non-key errors output exception type name only
        stderr = io.StringIO()
        with contextlib.redirect_stderr(stderr), self.assertRaises(SystemExit):
            probe.main(['unknown-action'])
        self.assertIn("FAIL WP14c container probe Failure", stderr.getvalue())

    def test_observe_skill_list_shape_and_empty_snapshot(self):
        import sqlite3
        import wp14c_probe as probe
        with tempfile.TemporaryDirectory() as directory:
            db_path = Path(directory) / 'state.db'
            with sqlite3.connect(db_path) as db:
                db.execute('CREATE TABLE snapshots (snapshot_id TEXT PRIMARY KEY, kind TEXT, observed_seq INTEGER, freshness_class TEXT, body_json TEXT, body_digest TEXT)')
                db.execute('CREATE TABLE isolated_snapshots (snapshot_id TEXT)')
                db.execute('CREATE TABLE jobs (job_id TEXT, attempt INTEGER, claim_id TEXT, agent_harness TEXT, agent_model TEXT, terminal_collected INTEGER, skill_list_digest TEXT)')
                db.execute('CREATE TABLE job_results (job_id TEXT, attempt INTEGER, outcome TEXT, acceptance TEXT, mismatch_json TEXT, used_skills_json TEXT, failure_class TEXT)')
                db.execute('CREATE TABLE job_usage (job_id TEXT, attempt INTEGER, source TEXT, input_tokens INTEGER, output_tokens INTEGER, cache_read_tokens INTEGER, cache_write_tokens INTEGER, settled_units INTEGER)')
                db.execute('CREATE TABLE uid_leases (job_id TEXT, attempt INTEGER, uid INTEGER)')
                db.execute('CREATE TABLE plans (claim_id TEXT, adopted_decision_id TEXT)')
                db.execute('CREATE TABLE job_api_reservations (job_id TEXT, attempt INTEGER, reservation_id TEXT)')
                db.execute('CREATE TABLE job_selection_traces (job_id TEXT, attempt INTEGER, trace_json TEXT)')
                db.execute('CREATE TABLE budget_ledger (job_id TEXT, attempt INTEGER, kind TEXT, reservation_id TEXT, amount INTEGER)')

            real_connect = sqlite3.connect
            with patch.object(probe, 'scan', return_value={'scan_clean': True}), \
                    patch.object(probe, 'config', return_value={'paths': {'runtime_root': directory}, 'core_uid': [1000, 1000], 'harness_tables': []}), \
                    patch.object(probe.sqlite3, 'connect', side_effect=lambda *a, **kw: real_connect(db_path)):
                # Case 1: No skill_list snapshot
                obs1 = probe.observe()
                self.assertEqual(obs1['skills'], {})

                # Case 2: skill_list snapshot with nested skill_list field
                with sqlite3.connect(db_path) as db:
                    db.execute("INSERT INTO snapshots VALUES ('s1', 'skill_list', 1, 'correctness', ?, 'd-nested')",
                               (json.dumps({'skill_list': {'entries': [{'name': 'sk1'}], 'scanned_seq': 1}}),))
                obs2 = probe.observe()
                self.assertEqual(obs2['skills']['body_digest'], 'd-nested')
                self.assertEqual(obs2['skills']['entries'], [{'name': 'sk1'}])

                # Case 3: skill_list snapshot with direct entries field
                with sqlite3.connect(db_path) as db:
                    db.execute("DELETE FROM snapshots")
                    db.execute("INSERT INTO snapshots VALUES ('s2', 'skill_list', 2, 'correctness', ?, 'd-direct')",
                               (json.dumps({'entries': [{'name': 'sk2'}], 'scanned_seq': 2}),))
                obs3 = probe.observe()
                self.assertEqual(obs3['skills']['body_digest'], 'd-direct')
                self.assertEqual(obs3['skills']['entries'], [{'name': 'sk2'}])

    def test_no_native_tool_text_in_output_projection(self):
        self.driver()
        import wp14c_probe as probe
        result = probe.native_events([{'type': 'assistant', 'message': {'content': 'private tool text'}},
            {'type': 'message_end', 'message': {'role': 'assistant', 'content': 'private answer text',
             'model': 'claude-haiku-5-5', 'usage': {'input': 1}}}])
        self.assertNotIn('private', json.dumps(result))

    def test_cleanup_removes_delivered_copies_when_docker_disappears(self):
        m = self.driver()
        driver = m.Driver('prod', Path(__file__).resolve().parents[2], None)
        (driver.host_root / 'creds' / 'synthetic').write_text('inert fixture')
        driver.containers.append(driver.prefix + '-gone')
        try:
            with patch.object(m.subprocess, 'run', side_effect=OSError('transport unavailable')):
                with self.assertRaises(Exception):
                    driver.close()
            self.assertFalse(driver.work.exists(), 'delivered credential copies survived cleanup failure')
        finally:
            if driver.work.exists():
                __import__('shutil').rmtree(driver.work)

    def test_docker_argv_mount_destinations_unique_with_self_mounts(self):
        m = self.driver()
        driver = m.Driver('prod', Path(__file__).resolve().parents[2], None)
        driver.image = 'sha256:' + '0' * 64
        try:
            # Simulate driver.setup mounts
            driver.mounts = [
                '--mount', 'type=volume,src=v-state,dst=/state',
                '--mount', 'type=volume,src=v-git,dst=/git',
                '--mount', 'type=volume,src=v-claim,dst=/claim',
                '--mount', 'type=volume,src=v-rel,dst=/releases',
                '--mount', f'type=bind,src={driver.host_root / "config"},dst=/etc/thala,readonly',
                '--mount', f'type=bind,src={driver.host_root / "skills"},dst=/skills,readonly',
                '--mount', f'type=bind,src={driver.host_root / "creds"},dst=/run/thala-cred-src,readonly',
                '--mount', f'type=bind,src={driver.root / "docker/tests"},dst=/wp14c,readonly',
            ]
            # When mounts=driver.mounts is passed (e.g. setup prepare or close scan)
            argv = driver.once_argv('python3', m.PROBE, 'prepare', mounts=driver.mounts)
            mount_specs = [argv[i + 1] for i in range(len(argv) - 1) if argv[i] == '--mount']
            dsts = [m.mount_dst(s) for s in mount_specs]
            self.assertEqual(len(dsts), len(set(dsts)), 'duplicate mount destination found in argv')
            self.assertEqual(dsts.count('/wp14c'), 1, '/wp14c destination must appear exactly once')
            self.assertIn('/state', dsts)
            self.assertIn('/wp14c', dsts)

            # When mounts=() is passed (e.g. verify inventory)
            argv_empty = driver.once_argv('python3', m.PROBE, 'inventory')
            specs_empty = [argv_empty[i + 1] for i in range(len(argv_empty) - 1) if argv_empty[i] == '--mount']
            dsts_empty = [m.mount_dst(s) for s in specs_empty]
            self.assertEqual(len(dsts_empty), len(set(dsts_empty)))
            self.assertEqual(dsts_empty, ['/wp14c'])

            # Redundant mounts with duplicate destinations are pruned
            duplicate_mounts = [
                '--mount', 'type=bind,src=/tmp/dir1,dst=/shared,readonly',
                '--mount', 'type=bind,src=/tmp/dir2,dst=/shared,readonly',
            ]
            combined = m.deduplicate_mounts(duplicate_mounts)
            self.assertEqual(combined, ['--mount', 'type=bind,src=/tmp/dir1,dst=/shared,readonly'])
        finally:
            with patch.object(m.subprocess, 'run', return_value=subprocess.CompletedProcess([], 0, b'', b'')):
                driver.close()

    def test_extract_subcommand_safeguards_all_arguments_and_paths(self):
        m = self.driver()
        cases = [
            (['docker', 'run', '--rm', '-d', '--name', 'private-name', 'private-image:tag'], 'docker run'),
            (['docker', 'volume', 'create', 'private-vol'], 'docker volume create'),
            (['docker', 'volume', 'rm', 'private-vol'], 'docker volume rm'),
            (['docker', 'image', 'inspect', 'private-img'], 'docker image inspect'),
            (['docker', 'exec', '--user', '0', 'cname', '/opt/thala/bin/thala', 'status'], 'docker exec'),
            (['docker', 'stop', '-t', '30', 'cname'], 'docker stop'),
            (['docker', 'logs', 'cname'], 'docker logs'),
            (['bash', '/opt/example/repo/scripts/container/thala-ctl', 'sync-skills', '--src', '/secret/path'], 'thala-ctl sync-skills'),
            (['bash', '/opt/example/repo/scripts/container/thala-ctl', 'sync-creds', '--harness', 'claude'], 'thala-ctl sync-creds'),
            (['bash', '/opt/example/repo/scripts/container/thala-ctl', '--version'], 'thala-ctl'),
            (['git', '-C', '/private/repo', 'status', '--porcelain'], 'git status'),
            (['git', '-C', '/private/repo', 'rev-parse', 'HEAD^{tree}'], 'git rev-parse'),
        ]
        for cmd, expected in cases:
            with self.subTest(cmd=cmd):
                self.assertEqual(m.extract_subcommand(cmd), expected)
                self.assertNotIn('private', m.extract_subcommand(cmd))
                self.assertNotIn('secret', m.extract_subcommand(cmd))

    def test_command_failure_diagnostics_has_step_subcmd_exit_code_without_raw_stderr(self):
        m = self.driver()
        driver = m.Driver('prod', Path(__file__).resolve().parents[2], None)
        driver.step = 'setup'
        try:
            # Raw stderr must never be attached to the failure message.
            stderr_lines = [f'line {i}' for i in range(1, 26)]
            stderr_lines.append('Duplicate mount point: /wp14c')
            fake_stderr = '\n'.join(stderr_lines).encode('utf-8')
            mock_proc = subprocess.CompletedProcess(
                args=['docker', 'run', '--rm', '--name', 'test'],
                returncode=125,
                stdout=b'',
                stderr=fake_stderr,
            )
            with patch.object(m.subprocess, 'run', return_value=mock_proc):
                with self.assertRaises(m.Failure) as cm:
                    driver.run(['docker', 'run', '--rm', '--name', 'test'])
                msg = str(cm.exception)
                self.assertIn('setup docker run exit code 125', msg)
                self.assertNotIn('Duplicate mount point', msg)
                self.assertNotIn('line 25', msg)
        finally:
            driver.close()

    def test_command_failure_token_hit_never_attaches_stderr(self):
        m = self.driver()
        driver = m.Driver('prod', Path(__file__).resolve().parents[2], None)
        driver.step = 'setup'
        try:
            mock_proc = subprocess.CompletedProcess(
                args=['docker', 'run', '--rm'],
                returncode=1,
                stdout=b'',
                stderr=b'Error: invalid auth with sk-ant-secret-value-never-echo',
            )
            with patch.object(m.subprocess, 'run', return_value=mock_proc):
                with self.assertRaises(m.Failure) as cm:
                    driver.run(['docker', 'run', '--rm'])
                msg = str(cm.exception)
                self.assertNotIn('sk-ant-', msg)
                self.assertNotIn('secret-value', msg)
                self.assertTrue(driver.leaked)
        finally:
            driver.close()

    def test_cleanup_failure_records_incomplete_items_in_evidence(self):
        m = self.driver()
        driver = m.Driver('prod', Path(__file__).resolve().parents[2], None)
        driver.containers.append('thala-wp14-fake-cont')
        driver.volumes.append('thala-wp14-fake-vol')
        try:
            # Simulate docker rm failing
            fail_proc = subprocess.CompletedProcess(
                args=['docker', 'rm', '-f', 'thala-wp14-fake-cont'],
                returncode=1,
                stdout=b'',
                stderr=b'Error: cannot remove container',
            )
            with patch.object(m.subprocess, 'run', return_value=fail_proc):
                with self.assertRaises(m.Failure):
                    driver.close()
            self.assertTrue(driver.cleanup_errors)
            self.assertTrue(any('container thala-wp14-fake-cont' in err for err in driver.cleanup_errors))
            self.assertTrue(any('volume thala-wp14-fake-vol' in err for err in driver.cleanup_errors))
        finally:
            if driver.work.exists():
                __import__('shutil').rmtree(driver.work)

    def test_host_cleanup_failure_evidence_records_items(self):
        m = self.driver()
        driver = m.Driver('prod', Path(__file__).resolve().parents[2], None)
        driver.containers.append('thala-wp14-fake-cont')
        output = io.StringIO()
        fail_proc = subprocess.CompletedProcess(
            args=['docker', 'rm', '-f', 'thala-wp14-fake-cont'],
            returncode=1,
            stdout=b'',
            stderr=b'Error: cannot remove container',
        )
        with patch.object(m, 'Driver', return_value=driver), \
                patch.object(driver, 'verify'), \
                patch.object(driver, 'setup'), \
                patch.object(m.subprocess, 'run', return_value=fail_proc), \
                contextlib.redirect_stdout(output):
            status = m.host('prod')
        self.assertEqual(status, 1)
        evidence = json.loads(output.getvalue().split('EVIDENCE ')[1])
        self.assertEqual(evidence['cleanup'], 'FAIL')
        self.assertTrue(evidence['cleanup_errors'])
        self.assertTrue(any('container thala-wp14-fake-cont' in item for item in evidence['cleanup_errors']))


    def test_codex_cache_tree_skips_pattern_scan_but_not_value_match(self):
        self.driver()
        import wp14c_probe
        fake = [b'synthetic-credential-value-0002']
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            cache = root / 'job-homes/j1@1/.codex/cache/codex_apps_tools/abc.json'
            cache.parent.mkdir(parents=True)
            cache.write_text('{"d":"Bearer x authorization: y api_key=z"}')
            self.assertTrue(wp14c_probe.scan_files([root], cred_values=fake))
            cache.write_text('note ' + fake[0].decode())
            clean, hits = wp14c_probe.scan_detail([root], cred_values=fake)
            self.assertFalse(clean)
            self.assertEqual([h['kind'] for h in hits], ['value'])
            cache.unlink()
            # Same text outside the exact cache prefix is still a pattern hit.
            for rel in ('job-homes/j1@1/cache/x.json', 'job-homes/j1@1/.codex/cachex/x.json',
                        'job-homes/j1@1/sub/.codex/cache/x.json'):
                path = root / rel
                path.parent.mkdir(parents=True, exist_ok=True)
                path.write_text('Bearer abc')
                self.assertFalse(wp14c_probe.scan_files([root], cred_values=[]), rel)
                path.unlink()

    def test_scan_hits_have_labels_only_and_redact_token_paths(self):
        self.driver()
        import wp14c_probe
        secret = 'ZZSECRETCONTENT9876'
        fake = [secret.encode()]
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory) / 'claim'
            root.mkdir()
            (root / 'a.log').write_text('Bearer ' + secret + ' authorization: x api_key=1')
            (root / 'b.log').write_text('value ' + secret)
            (root / 'sk-ant-abcdef.log').write_text('eyJabcdefghijkl.mno. "id_token": 1')
            clean, hits = wp14c_probe.scan_detail([root], cred_values=fake)
            self.assertFalse(clean)
            dumped = json.dumps(hits)
            self.assertNotIn(secret, dumped)
            self.assertNotIn('sk-ant-abcdef', dumped)
            by_path = {(h['path'], h['kind']): h['labels'] for h in hits}
            self.assertEqual(by_path[('claim/a.log', 'pattern')],
                             ['T04', 'T07', 'T08'])
            self.assertEqual(by_path[('claim/b.log', 'value')], [])
            self.assertIn(('<redacted-path>', 'pattern'), by_path)
            self.assertEqual(by_path[('<redacted-path>', 'pattern')], ['T09', 'T10'])
        with patch.object(wp14c_probe, 'scan_detail', return_value=(True, [])):
            self.assertEqual(wp14c_probe.scan(), {'scan_clean': True})

    def test_discovery_credential_grant_is_exact_during_live_scan(self):
        self.driver()
        import wp14c_probe
        secret = b'synthetic-discovery-token-12345'
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory) / 'claim'
            credential = root / 'tmp/discovery-3/.codex/auth.json'
            credential.parent.mkdir(parents=True)
            credential.write_bytes(b'{"access_token":"' + secret + b'"}')
            clean, hits = wp14c_probe.scan_detail([root], cred_values=[secret])
            self.assertTrue(clean)
            self.assertEqual(hits, [])

            other = credential.parent.parent / 'other.txt'
            other.write_bytes(b'access_token=' + secret)
            clean, hits = wp14c_probe.scan_detail([root], cred_values=[secret])
            self.assertFalse(clean)
            self.assertEqual({(hit['path'], hit['kind']) for hit in hits}, {
                ('claim/tmp/discovery-3/other.txt', 'pattern'),
                ('claim/tmp/discovery-3/other.txt', 'value'),
            })

            state = root.parent / 'state'
            state_credential = state / 'tmp/discovery-3/.codex/auth.json'
            state_credential.parent.mkdir(parents=True)
            state_credential.write_bytes(b'{"access_token":"' + secret + b'"}')
            clean, hits = wp14c_probe.scan_detail([state], cred_values=[secret])
            self.assertFalse(clean)
            self.assertEqual({hit['kind'] for hit in hits}, {'pattern', 'value'})

    def test_final_scan_rejects_residual_discovery_home(self):
        self.driver()
        import wp14c_probe
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory) / 'claim'
            discovery = root / 'tmp/discovery-3'
            discovery.mkdir(parents=True)
            clean, hits = wp14c_probe.scan_detail([root], cred_values=[], final=True)
            self.assertFalse(clean)
            self.assertEqual(hits, [{
                'path': 'claim/tmp/discovery-*', 'kind': 'path', 'labels': []}])

            discovery.rmdir()
            clean, hits = wp14c_probe.scan_detail([root], cred_values=[], final=True)
            self.assertTrue(clean)
            self.assertEqual(hits, [])

    def test_probe_scan_final_action_enables_final_scan(self):
        self.driver()
        import wp14c_probe
        output = io.StringIO()
        with patch.object(wp14c_probe, 'scan', return_value={'scan_clean': True}) as scan, \
                patch.object(wp14c_probe, 'credential_values', return_value=[]), \
                patch.object(wp14c_probe, 'load_seen_values', return_value=[]), \
                patch.object(wp14c_probe, 'job_home_values', return_value=[]), \
                contextlib.redirect_stdout(output):
            wp14c_probe.main(['scan-final'])
        scan.assert_called_once_with(final=True)
        self.assertEqual(json.loads(output.getvalue()), {'scan_clean': True})

    def test_evidence_has_output_scan_hits_only_on_failure(self):
        m = self.driver()
        hits = [{'path': 'claim/job-homes/j@1/out.md', 'kind': 'pattern', 'labels': ['T04']}]
        results = {}
        for leaked in (False, True):
            driver = m.Driver('prod', Path(__file__).resolve().parents[2], None)
            driver.scan_hits = list(hits)
            driver.leaked = leaked
            output = io.StringIO()
            with patch.object(m, 'Driver', return_value=driver), \
                    patch.object(driver, 'verify'), patch.object(driver, 'setup'), \
                    contextlib.redirect_stdout(output):
                m.host('prod')
            results[leaked] = json.loads(output.getvalue().split('EVIDENCE ')[1])
        self.assertEqual(results[False]['output_scan'], 'PASS')
        self.assertNotIn('output_scan_hits', results[False])
        self.assertEqual(results[True]['output_scan'], 'FAIL')
        self.assertEqual(results[True]['output_scan_hits'], hits)

    def test_note_scan_saves_hits_before_failure_and_caps(self):
        m = self.driver()
        driver = m.Driver('prod', Path(__file__).resolve().parents[2], None)
        data = {'scan_clean': False, 'scan_hits': [
            {'path': 'state/f%d' % i, 'kind': 'pattern', 'labels': ['T04']} for i in range(80)]
            + [{'path': 'claim/sk-ant-abcdefgh', 'kind': 'value', 'labels': []}]}
        driver.note_scan(data)
        driver.note_scan(data)
        self.assertTrue(driver.leaked)
        self.assertEqual(len(driver.scan_hits), 50)
        clean = m.Driver('prod', Path(__file__).resolve().parents[2], None)
        clean.note_scan({'scan_clean': True, 'scan_hits': data['scan_hits']})
        self.assertEqual(clean.scan_hits, [])
        for d in (driver, clean):
            __import__('shutil').rmtree(d.work, ignore_errors=True)


    def _scan_log(self, text, fake=(), name='stderr.log', home_files=None):
        import wp14c_probe
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory) / 'claim'
            log = root / 'runtime' / 'job-j1@1' / name
            log.parent.mkdir(parents=True)
            log.write_text(text)
            for rel, body in (home_files or {}).items():
                path = root / 'job-homes/j1@1' / rel
                path.parent.mkdir(parents=True, exist_ok=True)
                path.write_text(body)
            return wp14c_probe.scan_detail([root], cred_values=list(fake))

    def test_protocol_challenge_in_runtime_log_is_not_a_leak(self):
        self.driver()
        text = ('fatal: Transport channel closed, when \\"Bearer resource_metadata=\\"'
                'https://x.example/.well-known/oauth\\", realm=\\"mcp\\", error=\\"invalid_token\\"')
        for name in ('stderr.log', 'stdout.log'):
            clean, hits = self._scan_log(text, name=name)
            self.assertTrue(clean, hits)
        clean, hits = self._scan_log('WWW-Authenticate: Bearer realm="x"')
        self.assertTrue(clean, hits)

    def test_vendor_placeholder_sentence_is_not_a_leak(self):
        self.driver()
        text = ('Firecrawl credentials required: OAuth access token (Authorization: Bearer fco_...) '
                'or API key (set in env)')
        clean, hits = self._scan_log(text)
        self.assertTrue(clean, hits)
        for placeholder in ('fco_...', '...'):
            self.assertTrue(self._scan_log('use Authorization: Bearer ' + placeholder)[0])
        # Same wording outside runtime stdout/stderr, or without a placeholder, still leaks.
        import wp14c_probe
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory) / 'claim'
            (root / 'runtime/job-j1@1').mkdir(parents=True)
            (root / 'other.log').write_text(text)
            (root / 'runtime/job-j1@1/stderr.txt').write_text(text)
            clean, hits = wp14c_probe.scan_detail([root], cred_values=[])
            self.assertEqual(sorted(h['path'] for h in hits), ['claim/other.log', 'claim/runtime/job-j1@1/stderr.txt'])
        for bad in ('OAuth access token (Authorization: Bearer abc123)', 'access_token leaked',
                    'Authorization: Basic x', 'Bearer fco_...x', 'Bearer ...abcdef0123456789',
                    'Bearer resource_metadata=1 and Bearer abc', 'Bearer <token>'):
            self.assertFalse(self._scan_log(bad)[0], bad)

    def test_runtime_angle_brackets_cannot_hide_unseen_token_patterns(self):
        self.driver()
        for name in ('stdout.log', 'stderr.log'):
            clean, hits = self._scan_log(
                'Authorization: Bearer <sk-ant-synthetic-secret-0001>', name=name)
            self.assertFalse(clean)
            self.assertEqual(hits[0]['labels'], ['T01', 'T03', 'T04', 'T07'])
            self.assertNotIn('synthetic-secret', json.dumps(hits))

    def test_opaque_bearer_value_is_a_leak(self):
        self.driver()
        opaque = 'Q' * 40
        for text in ('Authorization: Bearer ' + opaque, 'Bearer ' + opaque,
                     'Bearer resource_metadata=1; Bearer ' + opaque):
            clean, hits = self._scan_log(text)
            self.assertFalse(clean, text)
            self.assertIn('T04', hits[0]['labels'])
            self.assertNotIn(opaque, json.dumps(hits))

    def test_refreshed_job_home_token_in_stderr_is_a_leak(self):
        self.driver()
        refreshed = 'refreshed-token-not-in-source-0001'
        home = {'.codex/auth.json': json.dumps({'tokens': {'access_token': refreshed, 'refresh_token': 'r' * 20,
                                                             'id_token': 'i' * 20}}),
                '.claude/.credentials.json': json.dumps({'claudeAiOauth': {'accessToken': 'claude-new-token-0002'}})}
        clean, hits = self._scan_log('request failed for ' + refreshed, home_files=home)
        self.assertFalse(clean)
        self.assertEqual([(h['kind'], h['path']) for h in hits], [('value', 'claim/runtime/job-j1@1/stderr.log')])
        self.assertNotIn(refreshed, json.dumps(hits))
        self.assertFalse(self._scan_log('retry for claude-new-token-0002', home_files=home)[0])
        self.assertTrue(self._scan_log('nothing here', home_files=home)[0])

    def test_codex_plugin_cache_skips_pattern_scan_but_not_value_scan(self):
        self.driver()
        import wp14c_probe
        fake = [b'synthetic-credential-value-0003']
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory) / 'claim'
            plugin = root / 'job-homes/j1@1/.codex/plugins/cache/openai-curated-remote/drive/SKILL.md'
            plugin.parent.mkdir(parents=True)
            plugin.write_text('Authorization: Bearer <token>; access_token refresh_token')
            self.assertTrue(wp14c_probe.scan_files([root], cred_values=fake))
            plugin.write_text('leak ' + fake[0].decode())
            clean, hits = wp14c_probe.scan_detail([root], cred_values=fake)
            self.assertFalse(clean)
            self.assertEqual([h['kind'] for h in hits], ['value'])
            plugin.unlink()
            other = root / 'job-homes/j1@1/.codex/plugins/other/SKILL.md'
            other.parent.mkdir(parents=True)
            other.write_text('Bearer abc')
            self.assertFalse(wp14c_probe.scan_files([root], cred_values=[]))

    def _all_label_hits(self):
        import wp14c_probe
        samples = ['sk-ant-x', 'sk-proj-x', 'sk-' + 'a' * 20, 'Bearer x', 'access_token', 'refresh-token',
                   'authorization: x', 'api_key=1', '"id_token": 1', 'eyJabcdefghijkl.mno.']
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory) / 'claim'
            root.mkdir()
            for index, text in enumerate(samples):
                (root / ('f%d.log' % index)).write_text(text)
            clean, hits = wp14c_probe.scan_detail([root], cred_values=[])
        self.assertFalse(clean)
        self.assertEqual(sorted({l for h in hits for l in h['labels']}), ['T%02d' % i for i in range(1, 11)])
        return hits

    def test_probe_scan_and_observe_json_with_hits_pass_token_hit(self):
        m = self.driver()
        import wp14c_probe
        hits = self._all_label_hits()
        with patch.object(wp14c_probe, 'scan_detail', return_value=(False, hits)):
            scanned = wp14c_probe.scan()
            observed = wp14c_probe.observe()
        for data in (scanned, observed):
            self.assertFalse(data['scan_clean'])
            self.assertFalse(m.token_hit(json.dumps(data).encode()))
            self.assertFalse(wp14c_probe.contract.token_hit(json.dumps(data).encode()))

    def test_probe_main_suppresses_accumulated_values_and_host_marks_output_leaked(self):
        m = self.driver()
        import wp14c_probe
        observed_value = b'synthetic-accumulated-secret-0004'
        observed = {'records': {'job': observed_value.decode()}}
        sources = (
            ('credential source', 'credential_values'),
            ('seen values', 'load_seen_values'),
            ('current job HOME', 'job_home_values'),
        )
        for source_name, provider in sources:
            with self.subTest(source=source_name):
                output = io.StringIO()
                providers = {
                    'credential_values': [],
                    'load_seen_values': [],
                    'job_home_values': [],
                }
                providers[provider] = [observed_value]
                with patch.object(wp14c_probe, 'observe', return_value=observed), \
                        patch.object(wp14c_probe, 'credential_values', return_value=providers['credential_values']), \
                        patch.object(wp14c_probe, 'load_seen_values', return_value=providers['load_seen_values']), \
                        patch.object(wp14c_probe, 'job_home_values', return_value=providers['job_home_values']), \
                        contextlib.redirect_stdout(output):
                    wp14c_probe.main(['observe'])

                rendered = output.getvalue()
                self.assertNotIn(observed_value.decode(), rendered)
                marker = json.loads(rendered)
                self.assertFalse(marker['scan_clean'])
                self.assertEqual(marker['scan_hits'], [{
                    'path': '<probe-output>', 'kind': 'value', 'labels': []}])
                driver = object.__new__(m.Driver)
                driver.leaked = False
                driver.scan_hits = []
                driver.note_scan(marker)
                self.assertTrue(driver.leaked)
                self.assertEqual(driver.scan_hits[0]['kind'], 'value')

    def test_probe_main_marks_output_scan_incomplete_when_value_read_fails(self):
        self.driver()
        import wp14c_probe
        observed_value = 'synthetic-observed-secret-0005'
        output = io.StringIO()
        with patch.object(wp14c_probe, 'observe', return_value={'value': observed_value}), \
                patch.object(wp14c_probe, 'credential_values', return_value=[]), \
                patch.object(wp14c_probe, 'load_seen_values',
                             side_effect=wp14c_probe.SeenValuesError('read:EACCES')), \
                patch.object(wp14c_probe, 'job_home_values', return_value=[]), \
                contextlib.redirect_stdout(output):
            wp14c_probe.main(['observe'])
        self.assertNotIn(observed_value, output.getvalue())
        marker = json.loads(output.getvalue())
        self.assertFalse(marker['scan_clean'])
        self.assertEqual(marker['scan_hits'], [{
            'path': '<probe-output>', 'kind': 'incomplete', 'labels': []}])

    def test_driver_run_and_cleanup_final_scan_not_suppressed_by_hit_labels(self):
        m = self.driver()
        hits = self._all_label_hits()
        payload = json.dumps({'scan_clean': False, 'scan_hits': hits}).encode()
        done = subprocess.CompletedProcess([], 0, payload, b'')
        driver = m.Driver('prod', Path(__file__).resolve().parents[2], None)
        try:
            driver.volumes = ['thala-wp14-test']
            driver.mounts = []
            driver.image = 'sha256:synthetic'
            with patch.object(m.subprocess, 'run', return_value=done):
                driver.close()
            self.assertEqual(driver.cleanup_errors, [])
            self.assertTrue(driver.scan_complete)
            self.assertTrue(driver.leaked)
            self.assertEqual({l for h in driver.scan_hits for l in h['labels']}, set(m.SCAN_LABELS) & {l for h in hits for l in h['labels']})
            self.assertFalse(any(m.token_hit(raw) for raw in driver.outputs))
        finally:
            __import__('shutil').rmtree(driver.work, ignore_errors=True)

    def test_evidence_with_output_scan_hits_passes_emit_without_exemption(self):
        m = self.driver()
        hits = [{'path': 'claim/x.log', 'kind': 'pattern', 'labels': sorted(m.SCAN_LABELS)}]
        evidence = {'result': 'FAIL', 'fixtures': [], 'output_scan': 'FAIL', 'output_scan_hits': hits}
        self.assertFalse(m.token_hit(json.dumps(evidence, sort_keys=True).encode()))
        output = io.StringIO()
        with contextlib.redirect_stdout(output):
            m.emit(evidence)
        text = output.getvalue()
        self.assertNotIn('suppressed', text)
        self.assertEqual(json.loads(text.split('EVIDENCE ')[1])['output_scan_hits'], hits)
        self.assertFalse(any(m.token_hit(label.encode()) for label in m.SCAN_LABELS))


    def test_node_compile_cache_skips_pattern_scan_but_not_value_match(self):
        self.driver()
        import wp14c_probe
        fake = [b'synthetic-credential-value-0003']
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory) / 'claim'
            cache = root / 'tmp/j-1@1/node-compile-cache/v22-x64/7742e546'
            cache.parent.mkdir(parents=True)
            cache.write_bytes(b'\x00Bearer refresh_token access_token authorization: x')
            self.assertTrue(wp14c_probe.scan_files([root], cred_values=fake))
            cache.write_bytes(b'junk ' + fake[0])
            clean, hits = wp14c_probe.scan_detail([root], cred_values=fake)
            self.assertFalse(clean)
            self.assertEqual([h['kind'] for h in hits], ['value'])
            cache.unlink()
            # Exact prefix only: other tmp locations and other names still hit.
            for rel in ('tmp/j-1@1/other/x', 'tmp/j-1@1/sub/node-compile-cache/x',
                        'tmp/node-compile-cache/x', 'job-homes/j1@1/tmp/j/node-compile-cache/x'):
                path = root / rel
                path.parent.mkdir(parents=True, exist_ok=True)
                path.write_text('Bearer abc')
                self.assertFalse(wp14c_probe.scan_files([root], cred_values=[]), rel)
                path.unlink()

    def _collection_db(self, directory, adopted):
        import sqlite3
        db = Path(directory) / 'state.db'
        with sqlite3.connect(db) as c:
            c.executescript(
                "CREATE TABLE jobs(job_id,attempt,claim_id,state,terminal_collected,is_current);"
                "CREATE TABLE job_results(job_id,attempt,result_seq,outcome,payload_json,failure_class,"
                "used_skills_json,acceptance,mismatch_json);"
                "CREATE TABLE plans(plan_id,revision,claim_id,adopted_decision_id);"
                "CREATE TABLE decisions(decision_id,claim_id,kind,created_seq);"
                "CREATE TABLE judgements(judgment_id,claim_id,point,outcome,ask_reason,created_seq);")
            c.execute("INSERT INTO jobs VALUES('j1',1,'wp14c-codex','terminal',1,1)")
            payload = {'id': 'plan-wp14c-codex', 'claim': 'wp14c-codex', 'revision': 2,
                       'tasks': 'SECRET PLAN BODY', 'extra_key': 1, 'another': 2}
            c.execute("INSERT INTO job_results VALUES('j1',1,1,'completed',?,NULL,'[]','applied','[]')",
                      (json.dumps(payload),))
            c.execute("INSERT INTO plans VALUES('plan-wp14c-codex',2,'wp14c-codex',?)",
                      ('d1' if adopted else None,))
            c.execute("INSERT INTO decisions VALUES('d1','wp14c-codex','plan_adopted',1)")
            c.execute("INSERT INTO judgements VALUES('x','wp14c-codex','failure_classification',"
                      "'ask_main_agent','not_qualified',1)")
        return db

    def test_collection_state_probe_is_safe_and_reports_plan_shape(self):
        self.driver()
        import wp14c_probe
        with tempfile.TemporaryDirectory() as directory:
            fixture = Path(directory) / 'codex.json'
            expected = {'id': 'plan-wp14c-codex', 'claim': 'wp14c-codex', 'revision': 2, 'tasks': 'SECRET PLAN BODY'}
            fixture.write_text(json.dumps({'spec': {'goal': 'do it\n' + json.dumps(expected)}}))
            state = wp14c_probe.collection_state(
                'wp14c-codex', self._collection_db(directory, False), fixture)
        job = state['jobs'][0]
        self.assertEqual((job['job_id'], job['attempt'], job['state'], job['terminal_collected']),
                         ('j1', 1, 'terminal', True))
        result = job['results'][0]
        self.assertEqual((result['outcome'], result['acceptance'], result['failure_class']),
                         ('completed', 'applied', None))
        self.assertEqual(result['payload_unknown_key_count'], 2)
        self.assertTrue(result['payload_claim_matches'])
        self.assertIn('claim', result['payload_keys_present'])
        self.assertIn('stages', result['payload_keys_missing'])
        self.assertTrue(result['payload_equals_expected']['tasks'])
        self.assertEqual(state['plans'], [{'plan_id': 'plan-wp14c-codex', 'revision': 2, 'adopted': False}])
        self.assertEqual(state['decisions'], ['plan_adopted'])
        self.assertEqual(state['judgements'][0]['ask_reason'], 'not_qualified')
        dumped = json.dumps(state)
        for forbidden in ('SECRET PLAN BODY', 'extra_key', 'another'):
            self.assertNotIn(forbidden, dumped)

    def test_collection_timeout_row_carries_redacted_collection_state(self):
        m = self.driver()
        state = {'claim': 'wp14c-codex', 'jobs': [{'job_id': 'j1'}], 'plans': []}
        doctor = [{'kind': 'job_undetermined', 'claim': 'wp14c-codex', 'job': None, 'detail': 'fine'},
                  {'kind': 'agent_unavailable', 'claim': None, 'job': {'job': 'j1', 'attempt': 1},
                   'detail': 'Bearer abcdef authorization: x'},
                  {'kind': 'disk_warn', 'claim': 'other', 'job': None, 'detail': 'unrelated'}]
        diag = m.collection_diagnostics(state, doctor)
        self.assertEqual([e['kind'] for e in diag['doctor']], ['job_undetermined', 'agent_unavailable'])
        self.assertEqual(diag['doctor'][1]['detail'], '<redacted>')
        self.assertFalse(m.token_hit(json.dumps(diag).encode()))
        rows = []
        def body():
            raise m.DetailedFailure('timeout: real planning collection codex', {'collection_state': {'codex': diag}})
        m.case(rows, 'F-X1b', {}, body)
        self.assertEqual(rows[0]['result'], 'FAIL')
        self.assertEqual(rows[0]['reason'], 'timeout: real planning collection codex')
        self.assertEqual(rows[0]['details']['collection_state']['codex']['claim'], 'wp14c-codex')

    def test_collection_wait_covers_planner_job_timeout_plus_margin(self):
        m = self.driver()
        self.assertEqual(m.PLANNER_JOB_TIMEOUT_SECS, 180)
        self.assertGreaterEqual(m.COLLECTION_WAIT_SECS, m.PLANNER_JOB_TIMEOUT_SECS + 60)
        self.assertLessEqual(m.COLLECTION_WAIT_SECS, 2 * m.PLANNER_JOB_TIMEOUT_SECS)

    def test_same_name_credential_files_outside_job_home_root_are_leaks(self):
        self.driver()
        import wp14c_probe
        fake = [b'synthetic-credential-value-r13a']
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory) / 'claim'
            for rel in ('worktrees/w1/pi/key', 'worktrees/w1/.codex/auth.json',
                        'job-homes/j1@1/sub/.claude/.credentials.json',
                        'runtime/job-j1@1/pi/workspace-id', 'nested/job-homes/j1@1/pi/key'):
                path = root / rel
                path.parent.mkdir(parents=True, exist_ok=True)
                path.write_text('x ' + fake[0].decode())
            clean, hits = wp14c_probe.scan_detail([root], cred_values=fake)
            self.assertFalse(clean)
            self.assertEqual(len(hits), 5)
            self.assertTrue(all(h['kind'] == 'value' for h in hits))
            # Pattern text at a non-grant same-name path is a pattern hit too.
            for rel in list((root).rglob('*')):
                if rel.is_file():
                    rel.write_text('Bearer abc')
            clean, hits = wp14c_probe.scan_detail([root], cred_values=[])
            self.assertEqual(len(hits), 5)
            # Exact grant locations (regular files) are the only exclusion.
            grant = Path(directory) / 'claim2/job-homes/j1@1'
            for rel in ('.codex/auth.json', '.claude/.credentials.json', 'pi/key', 'pi/workspace-id'):
                (grant / rel).parent.mkdir(parents=True, exist_ok=True)
                (grant / rel).write_text('Bearer abc ' + fake[0].decode())
            self.assertTrue(wp14c_probe.scan_files([Path(directory) / 'claim2'], cred_values=fake))
            # A symlink at a grant location is not followed.
            (grant / 'pi/key').unlink()
            (grant / 'pi/key').symlink_to(root / 'worktrees/w1/pi/key')
            self.assertTrue(wp14c_probe.scan_files([Path(directory) / 'claim2'], cred_values=fake))

    def test_opaque_credential_value_in_file_name_is_never_in_hit_paths(self):
        m = self.driver()
        import wp14c_probe
        opaque = 'opaquecredvalue-r13b-0001'
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory) / 'claim'
            (root / 'runtime').mkdir(parents=True)
            (root / 'runtime' / (opaque + '.log')).write_text('data ' + opaque)
            clean, hits = wp14c_probe.scan_detail([root], cred_values=[opaque.encode()])
        self.assertFalse(clean)
        self.assertEqual([(h['path'], h['kind']) for h in hits],
                         [('<redacted-path>', 'path'), ('<redacted-path>', 'value')])
        self.assertNotIn(opaque, json.dumps(hits))
        driver = m.Driver('prod', Path(__file__).resolve().parents[2], None)
        driver.note_scan({'scan_clean': False, 'scan_hits': hits})
        evidence = {'result': 'FAIL', 'fixtures': [], 'output_scan_hits': driver.scan_hits}
        output = io.StringIO()
        with contextlib.redirect_stdout(output):
            m.emit(evidence, sensitive_paths=(opaque,))
        self.assertNotIn(opaque, output.getvalue())
        self.assertIn('<redacted-path>', output.getvalue())
        # Host side: a leaking path is redacted even if the probe did not.
        driver.scan_hits = []
        driver.note_scan({'scan_clean': False, 'scan_hits': [
            {'path': 'claim/sk-ant-abcdefgh', 'kind': 'value', 'labels': []}]})
        self.assertEqual(driver.scan_hits[0]['path'], '<redacted-path>')
        __import__('shutil').rmtree(driver.work, ignore_errors=True)

    def test_refreshed_value_survives_job_home_deletion_via_seen_file(self):
        self.driver()
        import wp14c_probe
        import shutil
        refreshed = 'refreshed-after-home-delete-0003'
        home = {'.codex/auth.json': json.dumps({'tokens': {'access_token': refreshed,
                                                             'refresh_token': 'r' * 20, 'id_token': 'i' * 20}})}
        with tempfile.TemporaryDirectory() as directory:
            seen = Path(directory) / 'run/wp14c-seen-values'
            root = Path(directory) / 'claim'
            for rel, body in home.items():
                path = root / 'job-homes/j1@1' / rel
                path.parent.mkdir(parents=True)
                path.write_text(body)
            log = root / 'runtime/job-j1@1/stderr.log'
            log.parent.mkdir(parents=True)
            log.write_text('clean text')
            self.assertTrue(wp14c_probe.scan_detail([root], cred_values=[], seen_path=seen)[0])
            self.assertEqual(seen.stat().st_mode & 0o777, 0o600)
            self.assertIn(refreshed.encode().hex().encode(), seen.read_bytes())
            # HOME is revoked and deleted; the log later carries the refreshed value.
            shutil.rmtree(root / 'job-homes')
            log.write_text('failed with ' + refreshed)
            self.assertTrue(wp14c_probe.scan_detail([root], cred_values=[])[0])
            clean, hits = wp14c_probe.scan_detail([root], cred_values=[], seen_path=seen)
            self.assertFalse(clean)
            self.assertEqual([h['kind'] for h in hits], ['value'])
            self.assertNotIn(refreshed, json.dumps(hits))
            # A symlinked seen file is never written through.
            target = Path(directory) / 'target'
            target.write_text('')
            link = Path(directory) / 'link'
            link.symlink_to(target)
            with self.assertRaises(wp14c_probe.SeenValuesError):
                wp14c_probe.remember_values(link, [b'abcdefabcdefabcdef'])
            self.assertEqual(target.read_text(), '')

    def test_path_only_leaks_in_empty_files_and_directories_fail_and_are_redacted(self):
        m = self.driver()
        import wp14c_probe
        opaque = 'opaque-path-only-synthetic-001'
        for location in ('file', 'directory', 'ancestor'):
            for value, labels in ((opaque, []), ('sk-ant-synthetic-secret-0001', ['T01', 'T03'])):
                with self.subTest(location=location, labels=labels), tempfile.TemporaryDirectory() as directory:
                    root = Path(directory) / 'claim'
                    base = root / 'worktrees/w1'
                    base.mkdir(parents=True)
                    path = base / value
                    if location == 'file':
                        path.touch()
                    else:
                        path.mkdir()
                        if location == 'ancestor':
                            (path / 'empty').touch()
                    clean, hits = wp14c_probe.scan_detail([root], cred_values=[opaque.encode()])
                    self.assertFalse(clean)
                    self.assertEqual(hits, [{'path': '<redacted-path>', 'kind': 'path', 'labels': labels}])
                    driver = m.Driver('prod', Path(__file__).resolve().parents[2], None)
                    try:
                        driver.note_scan({'scan_clean': clean, 'scan_hits': hits})
                        self.assertTrue(driver.leaked)
                        self.assertEqual(driver.scan_hits, hits)
                        output = io.StringIO()
                        with contextlib.redirect_stdout(output):
                            status = m.emit({'result': 'FAIL', 'fixtures': [],
                                             'output_scan_hits': driver.scan_hits})
                        self.assertEqual(status, 1)
                        self.assertNotIn(value, output.getvalue())
                        self.assertFalse(m.token_hit(output.getvalue().encode()))
                    finally:
                        __import__('shutil').rmtree(driver.work)

    def test_seen_file_exemption_is_exact_and_state_volume_scan_stays_clean(self):
        self.driver()
        import wp14c_probe
        # This value also occurs in its own hex encoding: the accumulator must
        # be excluded, while every other file remains subject to value scanning.
        secret = b'3' * 24
        with tempfile.TemporaryDirectory() as directory:
            state, claim = (Path(directory) / name for name in ('state', 'claim'))
            state.mkdir()
            grant = claim / 'job-homes/j1@1/.codex/auth.json'
            grant.parent.mkdir(parents=True)
            grant.write_text(json.dumps({'tokens': {'access_token': secret.decode()}}))
            seen = state / '.wp14c-seen-values'
            clean, hits = wp14c_probe.scan_detail([state, claim], cred_values=[], seen_path=seen)
            self.assertTrue(clean, hits)
            self.assertEqual(seen.stat().st_mode & 0o777, 0o600)
            self.assertEqual(seen.stat().st_uid, os.geteuid())
            self.assertEqual(seen.read_bytes(), secret.hex().encode() + b'\n')
            for relative in ('.wp14c-seen-values-copy', 'nested/.wp14c-seen-values'):
                path = state / relative
                path.parent.mkdir(exist_ok=True)
                path.write_bytes(secret)
                clean, hits = wp14c_probe.scan_detail([state, claim], cred_values=[], seen_path=seen)
                self.assertFalse(clean)
                self.assertEqual(hits, [{'path': 'state/' + relative, 'kind': 'value', 'labels': []}])
                path.unlink()

    def test_close_fresh_process_retains_refreshed_values_across_pi_runtime_rebuild(self):
        m = self.driver()
        import wp14c_probe
        import shutil
        real_run = subprocess.run
        # Each invocation represents a separate container process. Map volumes
        # by the driver's real --mount argv; tmpfs belongs to the container name.
        child = ('import json, sys; from pathlib import Path; import wp14c_probe as p; '
                 'p.SEEN_VALUES=Path(sys.argv[3]); detail=p.scan_detail; '
                 'p.scan_detail=lambda roots, **kw: detail(sys.argv[1:3], cred_values=[], **kw); '
                 'print(json.dumps(p.scan(final=True)))')
        for rebuild in (False, True):
            with self.subTest(pi_rebuild=rebuild), tempfile.TemporaryDirectory() as directory:
                base = Path(directory)
                state, claim = (base / name for name in ('state', 'claim'))
                state.mkdir()
                refreshed = 'opaque-refreshed-synthetic-r14-001'
                grant = claim / 'job-homes/j1@1/pi/key'
                grant.parent.mkdir(parents=True)
                grant.write_text(refreshed)
                driver = m.Driver('prod', Path(__file__).resolve().parents[2], None)
                driver.name = driver.prefix + '-runtime'
                driver.image = 'sha256:synthetic'
                driver.running = True
                driver.containers = [driver.name]
                driver.volumes = [driver.prefix + '-state', driver.prefix + '-claim']
                volume_paths = dict(zip(driver.volumes, (state, claim)))
                driver.mounts = [arg for volume, target in zip(driver.volumes, ('/state', '/claim'))
                                 for arg in ('--mount', f'type=volume,src={volume},dst={target}')]
                driver.config = {'harness_tables': [{'harness': h, 'dispatch_enabled': h != 'pi'}
                                                   for h in ('codex', 'claude', 'agy', 'pi')]}

                def scan_process(name, mounts):
                    mapped = {}
                    for index, arg in enumerate(mounts[:-1]):
                        if arg == '--mount':
                            spec = dict(item.split('=', 1) for item in mounts[index + 1].split(',')
                                        if '=' in item)
                            if spec.get('type') == 'volume':
                                mapped[spec['dst']] = volume_paths[spec['src']]
                    seen_parts = wp14c_probe.SEEN_VALUES.parts
                    seen_root = mapped.get('/' + seen_parts[1], base / name / seen_parts[1])
                    seen = seen_root.joinpath(*seen_parts[2:])
                    return real_run([sys.executable, '-B', '-c', child, str(mapped['/state']),
                                     str(mapped['/claim']), str(seen)], cwd=Path(__file__).parent,
                                    capture_output=True, check=True)

                def docker_boundary(argv, **kwargs):
                    self.assertEqual(argv[0], 'docker')
                    if argv[1] == 'run' and '--rm' in argv:
                        self.assertEqual(argv[-2:], [m.PROBE, 'scan-final'])
                        return scan_process(argv[argv.index('--name') + 1], argv)
                    if argv[1] in ('stop', 'rm'):
                        shutil.rmtree(base / driver.name, ignore_errors=True)
                    return subprocess.CompletedProcess(argv, 0, b'', b'')

                try:
                    observed = json.loads(scan_process(driver.name, driver.mounts).stdout)
                    self.assertTrue(observed['scan_clean'], observed.get('scan_hits'))
                    shutil.rmtree(claim / 'job-homes')
                    with patch.object(m.subprocess, 'run', side_effect=docker_boundary), \
                            patch.object(m, 'wait_for', return_value=True), \
                            patch.object(driver, 'ensure_job', side_effect=m.Failure('stop before paid job')):
                        if rebuild:
                            with self.assertRaisesRegex(m.Failure, 'stop before paid job'):
                                driver.pi()
                        # Leak only after the final live observation, HOME removal
                        # and optional runtime replacement; close must still catch it.
                        log = claim / 'runtime/j1@1/stderr.log'
                        log.parent.mkdir(parents=True)
                        log.write_text(refreshed)
                        driver.close()
                    self.assertTrue(driver.scan_complete)
                    self.assertTrue(driver.leaked)
                    self.assertEqual(driver.scan_hits, [{'path': 'claim/runtime/j1@1/stderr.log',
                                                        'kind': 'value', 'labels': []}])
                    self.assertNotIn(refreshed, json.dumps(driver.scan_hits))
                    self.assertFalse(any(refreshed.encode() in raw for raw in driver.outputs))
                finally:
                    shutil.rmtree(driver.work, ignore_errors=True)

    def test_credential_inventory_accepts_both_source_layouts(self):
        m = self.driver()
        layouts = {
            'canonical': ('codex/auth.json', 'claude/.credentials.json', 'pi/key'),
            'dotted': ('.codex/auth.json', '.claude/.credentials.json', 'pi/key'),
            'mixed': ('.codex/auth.json', 'claude/.credentials.json', 'pi/key'),
        }
        for name, files in layouts.items():
            with tempfile.TemporaryDirectory() as directory:
                for rel in files:
                    (Path(directory) / rel).parent.mkdir(parents=True, exist_ok=True)
                    (Path(directory) / rel).write_text('x')
                self.assertEqual(m.credential_inventory(Path(directory)), {}, name)
        with tempfile.TemporaryDirectory() as directory:
            (Path(directory) / 'claude').mkdir()
            (Path(directory) / 'claude/.credentials.json').write_text('x')
            self.assertEqual(set(m.credential_inventory(Path(directory))), {'codex', 'pi'})

    def test_source_value_survives_source_removal_and_home_revocation(self):
        """F-CRED7 shape: value seen only in the source, source removed, log later shows it."""
        self.driver()
        import wp14c_probe
        opaque = b'opaque-source-only-synthetic-0007'
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory) / 'claim'
            log = root / 'runtime/job-j1@1/stderr.log'
            log.parent.mkdir(parents=True)
            log.write_text('clean text')
            seen = Path(directory) / 'state/.wp14c-seen-values'
            self.assertTrue(wp14c_probe.scan_detail([root], cred_values=[opaque], seen_path=seen)[0])
            # Source removed (cred_values now empty), no job HOME grant exists.
            log.write_text('failed with ' + opaque.decode())
            self.assertTrue(wp14c_probe.scan_detail([root], cred_values=[])[0])  # control: no memory
            clean, hits = wp14c_probe.scan_detail([root], cred_values=[], seen_path=seen)
            self.assertFalse(clean)
            self.assertEqual([h['kind'] for h in hits], ['value'])
            self.assertNotIn(opaque.decode(), json.dumps(hits))

    def test_seen_values_failures_make_scan_incomplete_with_error_class_only(self):
        self.driver()
        import errno
        import wp14c_probe
        opaque = b'opaque-enospc-synthetic-0008'
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory) / 'claim'
            root.mkdir()
            (root / 'a.log').write_text('clean')
            seen = Path(directory) / 'state/.wp14c-seen-values'
            # ENOSPC while writing the accumulator.
            with patch.object(wp14c_probe.os, 'write', side_effect=OSError(errno.ENOSPC, 'no space ' + opaque.decode())):
                clean, hits = wp14c_probe.scan_detail([root], cred_values=[opaque], seen_path=seen)
            self.assertFalse(clean)
            self.assertEqual(hits, [{'path': '<seen-values>', 'kind': 'incomplete', 'labels': [],
                                     'error': 'write:ENOSPC'}])
            self.assertNotIn(opaque.decode(), json.dumps(hits))
            # Short writes are completed, not truncated.
            seen.unlink(missing_ok=True)
            real_write = os.write
            with patch.object(wp14c_probe.os, 'write', side_effect=lambda fd, b: real_write(fd, bytes(b)[:3])):
                self.assertTrue(wp14c_probe.scan_detail([root], cred_values=[opaque], seen_path=seen)[0])
            self.assertEqual(seen.read_bytes(), opaque.hex().encode() + b'\n')
            # Existing accumulator unreadable (EACCES): incomplete, never the empty set.
            real_open = os.open
            def deny(path, flags, *args):
                if str(path) == str(seen):
                    raise OSError(errno.EACCES, 'denied')
                return real_open(path, flags, *args)
            with patch.object(wp14c_probe.os, 'open', side_effect=deny):
                clean, hits = wp14c_probe.scan_detail([root], cred_values=[], seen_path=seen)
            self.assertFalse(clean)
            self.assertEqual(hits[-1]['error'], 'read:EACCES')
            # Creation failure (EACCES on the directory) is also incomplete.
            with patch.object(wp14c_probe.Path, 'mkdir', side_effect=PermissionError(errno.EACCES, 'denied')):
                clean, hits = wp14c_probe.scan_detail([root], cred_values=[b'x' * 20],
                                                      seen_path=Path(directory) / 'other/.seen')
            self.assertFalse(clean)
            self.assertEqual(hits[-1]['error'], 'create:EACCES')
            # Malformed accumulator content is incomplete as well.
            seen.write_bytes(b'not-hex\n')
            self.assertFalse(wp14c_probe.scan_detail([root], cred_values=[], seen_path=seen)[0])
            # The driver keeps only the validated error class.
            m = self.driver()
            driver = m.Driver('prod', Path(__file__).resolve().parents[2], None)
            try:
                driver.note_scan({'scan_clean': False, 'scan_hits': [
                    {'path': '<seen-values>', 'kind': 'incomplete', 'labels': [], 'error': 'write:ENOSPC'},
                    {'path': '<seen-values>', 'kind': 'incomplete', 'labels': [], 'error': opaque.decode()}]})
                self.assertEqual([h['error'] for h in driver.scan_hits], ['write:ENOSPC', 'invalid'])
            finally:
                driver.close()

    def _source_with(self, directory, value):
        source = Path(directory) / 'src'
        (source / '.claude').mkdir(parents=True)
        (source / '.claude/.credentials.json').write_text(
            json.dumps({'claudeAiOauth': {'accessToken': value, 'refreshToken': 'r' * 20}}))
        return source

    def test_host_captured_success_output_with_opaque_value_is_leaked(self):
        m = self.driver()
        opaque = 'opaque-host-logs-synthetic-0009'
        with tempfile.TemporaryDirectory() as directory:
            driver = m.Driver('prod', Path(__file__).resolve().parents[2], self._source_with(directory, opaque))
            try:
                ok = subprocess.CompletedProcess(args=['docker', 'logs', 'x'], returncode=0,
                                                 stdout=('line ' + opaque).encode(), stderr=b'')
                with patch.object(m.subprocess, 'run', return_value=ok):
                    with self.assertRaises(m.Failure) as cm:
                        driver.run(['docker', 'logs', 'x'])
                self.assertTrue(driver.leaked)
                self.assertNotIn(opaque, str(cm.exception))
                # cleanup output is compared too
                driver.leaked = False
                driver.outputs.append(opaque.encode())
                driver.close()
                self.assertTrue(driver.leaked)
            finally:
                if driver.work.exists():
                    __import__('shutil').rmtree(driver.work)
                m._HOST_VALUES[:] = []

    def test_host_failure_stderr_with_opaque_value_never_reaches_evidence(self):
        m = self.driver()
        opaque = 'opaque-host-stderr-synthetic-0010'
        with tempfile.TemporaryDirectory() as directory:
            driver = m.Driver('prod', Path(__file__).resolve().parents[2], self._source_with(directory, opaque))
            try:
                bad = subprocess.CompletedProcess(args=['docker', 'x'], returncode=3, stdout=b'',
                                                  stderr=('boom ' + opaque).encode())
                with patch.object(m.subprocess, 'run', return_value=bad):
                    with self.assertRaises(m.Failure) as cm:
                        driver.run(['docker', 'x'])
                self.assertNotIn(opaque, str(cm.exception))
                # Even a value that reached evidence through another route is suppressed.
                out = io.StringIO()
                with contextlib.redirect_stdout(out):
                    status = m.emit({'result': 'PASS', 'fixtures': [], 'errors': ['x ' + opaque]})
                self.assertEqual(status, 1)
                self.assertNotIn(opaque, out.getvalue())
                self.assertIn('output disclosure suppressed', out.getvalue())
            finally:
                if driver.work.exists():
                    __import__('shutil').rmtree(driver.work)
                m._HOST_VALUES[:] = []


    def _closing_driver(self, m, directory, host_value):
        """Driver with one synthetic volume, ready for close() to run scan-final."""
        driver = m.Driver('prod', Path(__file__).resolve().parents[2], self._source_with(directory, host_value))
        driver.image = 'sha256:synthetic'
        driver.volumes = [driver.prefix + '-state']
        driver.mounts = ['--mount', f'type=volume,src={driver.volumes[0]},dst=/state']
        driver.running = False
        return driver

    def _final_scan_boundary(self, m, seen, credentials, homes=()):
        """docker boundary: the scan-final argv runs the real probe main on the delivered stdin."""
        import wp14c_probe
        calls = []

        def boundary(argv, **kwargs):
            if argv[1] == 'run' and argv[-2:] == [m.PROBE, 'scan-final']:
                calls.append((argv, kwargs.get('input')))
                out = io.StringIO()
                with patch.object(sys, 'stdin', io.TextIOWrapper(io.BytesIO(kwargs.get('input') or b''))), \
                        patch.object(wp14c_probe, 'SEEN_VALUES', seen), \
                        patch.object(wp14c_probe, 'scan', return_value={'scan_clean': True}), \
                        patch.object(wp14c_probe, 'credential_values', return_value=list(credentials)), \
                        patch.object(wp14c_probe, 'job_home_values', return_value=list(homes)), \
                        contextlib.redirect_stdout(out):
                    wp14c_probe.main(['scan-final'])
                return subprocess.CompletedProcess(argv, 0, out.getvalue().encode(), b'')
            return subprocess.CompletedProcess(argv, 0, b'', b'')

        return boundary, calls

    def _assert_scan_final_argv(self, m, calls):
        self.assertEqual(len(calls), 1)
        argv = calls[0][0]
        self.assertLess(argv.index('-i'), argv.index('--entrypoint'))
        self.assertEqual(argv[-2:], [m.PROBE, 'scan-final'])

    def _assert_no_value_disclosed(self, m, driver, values):
        out = io.StringIO()
        evidence = {'result': 'FAIL', 'fixtures': [], 'errors': [],
                    'output_scan_hits': driver.scan_hits}
        with contextlib.redirect_stdout(out):
            m.emit(evidence)
        for text in (out.getvalue(), json.dumps(driver.scan_hits), json.dumps(driver.evidence)):
            for value in values:
                self.assertNotIn(value, text)
                self.assertNotIn(value[:8], text)

    def test_close_scan_final_flags_refreshed_value_known_only_from_seen_file(self):
        m = self.driver()
        import wp14c_probe
        host_value = 'opaque-original-host-synthetic-a1'
        refreshed = 'opaque-refreshed-seen-synthetic-a2'
        with tempfile.TemporaryDirectory() as directory:
            seen = Path(directory) / 'state/.wp14c-seen-values'
            seen.parent.mkdir()
            seen.write_bytes(refreshed.encode().hex().encode() + b'\n')
            driver = self._closing_driver(m, directory, host_value)
            try:
                driver.outputs.extend([b'stdout line', b'', b'refreshed ' + refreshed.encode()])
                captured = b''.join(raw for raw in driver.outputs if raw)
                boundary, calls = self._final_scan_boundary(m, seen, [host_value.encode()])
                with patch.object(m.subprocess, 'run', side_effect=boundary):
                    driver.close()
                self._assert_scan_final_argv(m, calls)
                self.assertEqual(calls[0][1], captured)
                self.assertTrue(driver.scan_complete)
                self.assertTrue(driver.leaked)
                self.assertEqual(driver.scan_hits, [{'path': '<host-output>', 'kind': 'value', 'labels': []}])
                self._assert_no_value_disclosed(m, driver, [refreshed])
            finally:
                if driver.work.exists():
                    __import__('shutil').rmtree(driver.work)
                m._HOST_VALUES[:] = []

    def test_close_scan_final_clean_when_host_bytes_hold_no_known_value(self):
        m = self.driver()
        host_value = 'opaque-original-host-synthetic-b1'
        with tempfile.TemporaryDirectory() as directory:
            seen = Path(directory) / 'state/.wp14c-seen-values'
            seen.parent.mkdir()
            seen.write_bytes(b'opaque-unrelated-seen-synthetic-b2'.hex().encode() + b'\n')
            driver = self._closing_driver(m, directory, host_value)
            try:
                driver.outputs.extend([b'clean stdout', b'clean stderr'])
                captured = b''.join(driver.outputs)
                boundary, calls = self._final_scan_boundary(m, seen, [host_value.encode()])
                with patch.object(m.subprocess, 'run', side_effect=boundary):
                    driver.close()
                self._assert_scan_final_argv(m, calls)
                self.assertEqual(calls[0][1], captured)
                self.assertTrue(driver.scan_complete)
                self.assertFalse(driver.leaked)
                self.assertEqual(driver.scan_hits, [])
            finally:
                if driver.work.exists():
                    __import__('shutil').rmtree(driver.work)
                m._HOST_VALUES[:] = []

    def test_close_scan_final_host_bytes_over_limit_fail_closed_with_error_class_only(self):
        m = self.driver()
        import wp14c_probe
        host_value = 'opaque-original-host-synthetic-c1'
        self.assertEqual(wp14c_probe.contract.SCAN_FINAL_STDIN_MAX, m.SCAN_FINAL_STDIN_MAX)
        with tempfile.TemporaryDirectory() as directory:
            seen = Path(directory) / 'state/.wp14c-seen-values'
            seen.parent.mkdir()
            driver = self._closing_driver(m, directory, host_value)
            try:
                driver.outputs.append(b'x' * (m.SCAN_FINAL_STDIN_MAX + 1))
                boundary, calls = self._final_scan_boundary(m, seen, [host_value.encode()])
                with patch.object(m.subprocess, 'run', side_effect=boundary):
                    driver.close()
                self._assert_scan_final_argv(m, calls)
                self.assertTrue(driver.scan_complete)
                self.assertTrue(driver.leaked)
                self.assertEqual(driver.scan_hits, [{'path': '<host-output>', 'kind': 'incomplete',
                                                     'labels': [], 'error': 'read:stdin_limit'}])
                self._assert_no_value_disclosed(m, driver, [host_value])
            finally:
                if driver.work.exists():
                    __import__('shutil').rmtree(driver.work)
                m._HOST_VALUES[:] = []

    def test_close_scan_final_comparison_exception_is_incomplete_without_its_text(self):
        m = self.driver()
        import wp14c_probe
        host_value = 'opaque-original-host-synthetic-d1'
        detail = 'synthetic-compare-failure-' + host_value
        with tempfile.TemporaryDirectory() as directory:
            seen = Path(directory) / 'state/.wp14c-seen-values'
            seen.parent.mkdir()
            driver = self._closing_driver(m, directory, host_value)
            try:
                driver.outputs.append(b'some host output')
                boundary, calls = self._final_scan_boundary(m, seen, [host_value.encode()])
                with patch.object(wp14c_probe, 'host_output_hits', side_effect=RuntimeError(detail)), \
                        patch.object(m.subprocess, 'run', side_effect=boundary):
                    driver.close()
                self._assert_scan_final_argv(m, calls)
                self.assertTrue(driver.scan_complete)
                self.assertTrue(driver.leaked)
                self.assertEqual(driver.scan_hits, [{'path': '<host-output>', 'kind': 'incomplete',
                                                     'labels': [], 'error': 'read:RuntimeError'}])
                self.assertNotIn('synthetic-compare', json.dumps(driver.evidence))
                self._assert_no_value_disclosed(m, driver, [host_value, detail])
            finally:
                if driver.work.exists():
                    __import__('shutil').rmtree(driver.work)
                m._HOST_VALUES[:] = []

    def test_scan_final_stdin_reader_stops_at_limit_and_ignores_empty_stdin(self):
        m = self.driver()
        import io as _io
        import wp14c_probe
        self.assertEqual(wp14c_probe.read_host_output(_io.BytesIO(b'')), b'')
        self.assertEqual(wp14c_probe.read_host_output(_io.BytesIO(b'a' * m.SCAN_FINAL_STDIN_MAX)),
                         b'a' * m.SCAN_FINAL_STDIN_MAX)
        with self.assertRaises(wp14c_probe.HostOutputLimit):
            wp14c_probe.read_host_output(_io.BytesIO(b'a' * (m.SCAN_FINAL_STDIN_MAX + 1)))
        with tempfile.TemporaryDirectory() as directory:
            with patch.object(wp14c_probe, 'SEEN_VALUES', Path(directory) / 'seen'), \
                    patch.object(wp14c_probe, 'credential_values', return_value=[]), \
                    patch.object(wp14c_probe, 'job_home_values', return_value=[]):
                self.assertEqual(wp14c_probe.scan_host_output(io.TextIOWrapper(io.BytesIO(b''))), [])


if __name__ == '__main__':
    unittest.main()
