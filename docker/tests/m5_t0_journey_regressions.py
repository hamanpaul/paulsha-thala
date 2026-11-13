#!/usr/bin/env python3
"""Offline integration guards; container acceptance remains a separate gate."""
import copy
from dataclasses import replace
import os
from pathlib import Path
import shutil
import subprocess
import sys
from tempfile import TemporaryDirectory
from types import SimpleNamespace
import unittest
from unittest.mock import Mock, patch

from m5_t0_journey import Config, Journey, JourneyError, verify_cleanup_gate, verify_fault, verify_history


class JourneyRegressions(unittest.TestCase):
    def test_snapshot_import_failure_preserves_original_error_without_result_json(self):
        import io
        import tarfile
        import m5_t0_report as report
        with TemporaryDirectory() as raw:
            root = Path(raw)
            archive = io.BytesIO()
            with tarfile.open(fileobj=archive, mode='w:gz'):
                pass
            runtime = SimpleNamespace(run_id='reg', name='thala-m5-t0-reg-runtime', run_root=root)
            adapter = SimpleNamespace(runtime=runtime, _docker=Mock(side_effect=[
                RuntimeError('No module named m5_t0_adapter'), archive.getvalue()]))
            result = report.run_snapshot_suite(adapter)
            self.assertFalse(result['passed'])
            self.assertIn('No module named m5_t0_adapter', result['execution_error'])
            self.assertIn('No module named m5_t0_adapter',
                          (root/'report-snapshot-execution-error.txt').read_text())

    def test_j13_fake_quota_uses_the_unique_discovered_subscription_for_harvest(self):
        from m5_t0_blockers_core import bind_discovered_subscriptions, BlockerError
        raw = {'source':'t0-fake-readiness', 'quotas':[{
            'agent_model':{'harness':'claude','model':'haiku'},
            'subscription':'t0-fake-claude','weekly_remaining_pct':100}]}
        native = [{'agent_model':{'harness':'claude','model':'haiku'}, 'subscription':'claude'}]
        result, bindings = bind_discovered_subscriptions(raw, native)
        self.assertEqual(result['quotas'][0]['subscription'], 'claude')
        self.assertEqual(raw['quotas'][0]['subscription'], 't0-fake-claude')
        self.assertEqual(result['quotas'][0]['weekly_remaining_pct'], 100)
        self.assertEqual(len(bindings), 1)
        for rows in ([], native + [dict(native[0], subscription='ambiguous')]):
            with self.assertRaises(BlockerError):
                bind_discovered_subscriptions(raw, rows)

    def test_positive_baseline_stages_a_complete_importable_snapshot_driver(self):
        import m5_t0_report as report
        with TemporaryDirectory(prefix='thala-m5-t0-import-reg-') as raw:
            root = Path(raw)
            modules = root / 'container-modules'
            modules.mkdir()
            (root / 'host/audit').mkdir(parents=True)
            (root / 'host/audit/ops.jsonl').write_text('')
            runtime = SimpleNamespace(run_root=root, host_root=root/'host',
                name='thala-m5-t0-import-reg-runtime', run_id='import-reg', source_tree='a'*40)
            def docker(*args, **kwargs):
                if args[0] == 'cp' and args[2].endswith('.py'):
                    shutil.copyfile(args[1], modules / Path(args[2]).name)
                return b''
            adapter = SimpleNamespace(runtime=runtime, _docker=docker)
            with patch.object(report, 'run_rc_subset', return_value=root/'rc-subset'), \
                 patch.object(report, 'finalize_evidence', return_value={'out':str(root/'final')}), \
                 patch.object(report, 'verify_finalized'):
                report.complete_positive_baseline(adapter, release_image='R')
            imported = subprocess.run([sys.executable, '-I', '-c',
                'import sys; sys.path.insert(0,sys.argv[1]); import m5_t0_report', str(modules)],
                capture_output=True, text=True, timeout=10)
            self.assertEqual(imported.returncode, 0, imported.stderr)

    def test_isolated_rehearsal_entry_reaches_shared_validation_without_docker(self):
        driver = Path(__file__).with_name('m5_trial_driver.py')
        with TemporaryDirectory() as raw:
            result = subprocess.run([sys.executable, '-I', str(driver), '--mode', 'rehearsal',
                '--fake', '--out', raw, '--smoke', '--parallel-window-secs', '1800'],
                capture_output=True, text=True,
                env={'PATH': os.environ.get('PATH', os.defpath)}, timeout=10)
        self.assertEqual(result.returncode, 3, result.stderr)
        self.assertIn('--smoke', result.stderr)

    def test_t0_fault_changes_only_fixture_transport_and_rejects_foreign_runtime(self):
        import m5_trial_driver as driver
        original = driver.INJECTION_SUPPORT.read_text()
        with patch.dict('os.environ', {}, clear=True):
            self.assertEqual(driver._injection_source(driver.INJECTION_SUPPORT), original)
        with patch.dict('os.environ', {'THALA_M5_T0_RUN_ID': '13-reg',
                'THALA_CONTAINER': 'thala-m5-t0-13-reg-runtime'}, clear=True):
            source = driver._injection_source(driver.INJECTION_SUPPORT)
            self.assertIn("assert wrapper == Path('/claim/m5-t0/bin/claude')", source)
            self.assertIn("scenario.update(model='claude-sonnet-5-5'", source)
            self.assertIn("wait_for_release_file=value['release']", source)
            compile(source, 't0-injection', 'exec')
        with patch.dict('os.environ', {'THALA_M5_T0_RUN_ID': '13-reg',
                'THALA_CONTAINER': 'thala-runtime'}, clear=True):
            with self.assertRaises(driver._Failure):
                driver._injection_source(driver.INJECTION_SUPPORT)

    def test_formal_window_and_short_smoke_are_separate_and_scenario_is_rejected(self):
        config = Config("13-reg", "R", "T")
        with patch.dict('os.environ', {}, clear=True):
            config.validate()
            replace(config, parallel_window_secs=120, smoke=True).validate()
            for broken in (replace(config, parallel_window_secs=120), replace(config, smoke=True),
                           replace(config, run_id="08-r24-20261113T190942Z-other")):
                with self.assertRaises(JourneyError):
                    broken.validate()
        with patch.dict('os.environ', {'THALA_M5_RC_SCENARIO': ''}, clear=True):
            with self.assertRaises(JourneyError):
                config.validate()

    def test_step_failure_stops_later_work_but_saves_and_cleans_owned_runtime(self):
        with TemporaryDirectory() as raw, patch.dict('os.environ', {}, clear=True):
            journey = Journey(Config("13-reg", "R", "T", output=Path(raw)), "F-T0-1")
            order = []
            runtime = SimpleNamespace(run_id="13-reg", run_root=Path(raw),
                registered_containers={"owned": "id"}, registered_volumes={}, attempted_creates={},
                _save_failure_evidence=Mock(side_effect=lambda: order.append("snapshot") or []))
            def cleanup():
                order.append("cleanup")
                runtime.registered_containers.clear()
                return []
            runtime.cleanup = cleanup
            journey.runtimes.append(runtime)
            def action(j):
                j.step("failure", lambda: (_ for _ in ()).throw(JourneyError("specific reason")))
                order.append("must not happen")
            result = journey.execute(action)
            self.assertFalse(result["passed"])
            self.assertEqual(order, ["snapshot", "cleanup"])
            self.assertIn("specific reason", result["error"])

    def test_cleanup_failure_cannot_be_reported_as_a_passing_case(self):
        with TemporaryDirectory() as raw, patch.dict('os.environ', {}, clear=True):
            journey = Journey(Config("13-reg", "R", "T", output=Path(raw)), "F-T0-2")
            runtime = SimpleNamespace(run_id="13-reg", run_root=Path(raw),
                registered_containers={}, registered_volumes={"owned-volume": "token"},
                attempted_creates={}, _save_failure_evidence=lambda: [],
                cleanup=lambda: ["owned-volume removal failed"])
            journey.runtimes.append(runtime)
            result = journey.execute(lambda j: None)
            self.assertFalse(result["passed"])
            self.assertIn("removal failed", result["cleanup"][0]["cleanup_errors"][0])

    def test_cleanup_gate_requires_all_four_counts_even_when_verdict_says_pass(self):
        gate = {"verdict": "pass", "view": dict(orphan_worktrees=0,
            residual_local_branches=0, residual_temporary_refs=0,
            candidate_refs_unaccounted=0, candidate_refs_retained=3, active_jobs=0)}
        verify_cleanup_gate(gate)
        for field in ("orphan_worktrees", "residual_local_branches",
                      "residual_temporary_refs", "candidate_refs_unaccounted", "active_jobs"):
            broken = copy.deepcopy(gate)
            broken["view"][field] = 1
            with self.subTest(field=field), self.assertRaises(JourneyError):
                verify_cleanup_gate(broken)

    def test_history_requires_same_freeze_content_and_closed_cohort_after_supersede(self):
        before = {"freezes": [["digest", 1, '{"fixture":true}']],
                  "claims": [["c1", "done"], ["c2", "done"], ["c3", "done"]]}
        after = copy.deepcopy(before)
        after["freezes"][0][1] = 0
        verify_history(before, after)
        for mutated in (dict(after, claims=after["claims"][:2]),
                        dict(after, freezes=[["digest", 0, '{}']]), before):
            with self.assertRaises(JourneyError):
                verify_history(before, mutated)

    def test_fault_record_must_prove_real_injection_and_all_convergence_facts(self):
        record = dict(scenario="selection_mismatch", claim="fault", lane_id="lane",
                      precondition_met=True, injected_unix=1, converged_unix=2,
                      exit_gate="pass", lost_jobs=0, witness_consistent=True,
                      operator_audit_clean=True)
        verify_fault([record])
        for field, value in (("precondition_met", False), ("converged_unix", None),
                             ("lost_jobs", 1), ("witness_consistent", False),
                             ("operator_audit_clean", False)):
            with self.subTest(field=field), self.assertRaises(JourneyError):
                verify_fault([dict(record, **{field: value})])


if __name__ == "__main__":
    unittest.main()
