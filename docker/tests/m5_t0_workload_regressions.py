#!/usr/bin/env python3
"""Focused contract regressions for T0-04 claim and report accounting."""
from __future__ import annotations

import importlib.util
import contextlib
import io
import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile
from types import SimpleNamespace
import unittest
from unittest import mock

HERE = Path(__file__).resolve().parent
SPEC = importlib.util.spec_from_file_location("m5_t0_workload", HERE / "m5_t0_workload.py")
workload = importlib.util.module_from_spec(SPEC)
assert SPEC.loader is not None
SPEC.loader.exec_module(workload)
HARNESS_SPEC = importlib.util.spec_from_file_location(
    "m5_t0_harness", HERE / "fixtures" / "m5-t0" / "harness.py")
harness = importlib.util.module_from_spec(HARNESS_SPEC)
assert HARNESS_SPEC.loader is not None
HARNESS_SPEC.loader.exec_module(harness)
RUNTIME_SPEC = importlib.util.spec_from_file_location("m5_t0_runtime", HERE / "m5_t0_runtime.py")
runtime_module = importlib.util.module_from_spec(RUNTIME_SPEC)
assert RUNTIME_SPEC.loader is not None
RUNTIME_SPEC.loader.exec_module(runtime_module)
sys.modules["m5_t0_runtime"] = runtime_module
ADAPTER_SPEC = importlib.util.spec_from_file_location("m5_t0_adapter", HERE / "m5_t0_adapter.py")
adapter_module = importlib.util.module_from_spec(ADAPTER_SPEC)
assert ADAPTER_SPEC.loader is not None
ADAPTER_SPEC.loader.exec_module(adapter_module)
ACCEPTANCE_SPEC = importlib.util.spec_from_file_location(
    "m5_t0_workload_acceptance", HERE / "m5_t0_workload_acceptance.py")
acceptance = importlib.util.module_from_spec(ACCEPTANCE_SPEC)
assert ACCEPTANCE_SPEC.loader is not None
ACCEPTANCE_SPEC.loader.exec_module(acceptance)


def positive_snapshot():
    ids = (*workload.COHORT_IDS, workload.COVERAGE_ID)
    return {
        "claims": [dict(claim_id=claim, root_claim_id=claim, closure_kind=None,
                         lane_kind="coverage" if claim == workload.COVERAGE_ID else None,
                         workflow_kind="cross_validation" if claim == workload.COVERAGE_ID else "satisfy_until_done")
                   for claim in ids],
        "jobs": ([dict(claim_id=claim, stage_id="build", state="terminal", terminal_collected=1,
                        persona="builder", result_outcome="completed")
                  for claim in workload.COHORT_IDS]
                 + [dict(claim_id=workload.COVERAGE_ID, stage_id="build", state="terminal",
                         terminal_collected=1, persona="builder", result_outcome="completed"),
                    dict(claim_id=workload.COVERAGE_ID, stage_id="review", state="terminal",
                         terminal_collected=1, persona="reviewer", result_outcome="completed")]
                 + [dict(claim_id=claim, stage_id=stage, state="terminal", terminal_collected=1)
                    for claim in workload.COHORT_IDS for stage in ("unit-gate", "integration-gate")]),
        "coverage_evidence": [dict(producer_kind="reviewer", persona="reviewer", verdict="pass",
                                    accepted=1, criteria_json='["AC-1"]')],
        "git_operations": [dict(claim_id=claim, kind="merge", result_kind="succeeded")
                           for claim in workload.COHORT_IDS],
        "cohort_report": {"claim_ids": list(workload.COHORT_IDS)},
    }


class WorkloadRegressions(unittest.TestCase):
    def test_claim_inputs_have_three_satisfy_roots_and_non_satisfy_coverage(self):
        cohort, coverage = workload.claim_inputs()
        workload.validate_claim_inputs(cohort, coverage)
        self.assertEqual([claim["spec"]["goal"] for claim in cohort],
                         [f"T0 cohort claim {index}" for index in range(1, 4)])
        self.assertEqual(cohort[0]["spec"]["acceptance_criteria"][-1]["verification"],
                         {"machine_gate": {"gate": "integration"}})
        self.assertEqual([item["claim"] for item in cohort], list(workload.COHORT_IDS))
        self.assertEqual(len({item["spec"]["id"] for item in cohort}), 3)
        self.assertNotEqual(coverage["workflow"], "satisfy_until_done")
        self.assertGreaterEqual(coverage["budget"]["limit"], 300,
                                "coverage budget must reserve for the reviewer estimate")
        self.assertGreaterEqual(coverage["authorization"]["max_concurrent_jobs_global"], 2,
                                "coverage needs one workspace for its builder and one for reviewer")

    def test_positive_snapshot_requires_jobs_merges_and_excludes_coverage(self):
        workload.assert_workload_complete(positive_snapshot())

    def test_coverage_requires_builder_reviewer_success_and_accepted_ac_evidence(self):
        for mutation, message in (
            (lambda s: s["jobs"].remove(next(j for j in s["jobs"]
                                            if j.get("claim_id") == workload.COVERAGE_ID
                                            and j.get("persona") == "reviewer")), "reviewer job"),
            (lambda s: next(j for j in s["jobs"] if j.get("claim_id") == workload.COVERAGE_ID
                            and j.get("persona") == "builder").update(result_outcome="failed"), "builder job"),
            (lambda s: s.update(coverage_evidence=[]), "accepted reviewer pass evidence"),
            (lambda s: s["coverage_evidence"][0].update(criteria_json='["AC-2"]'), "AC-1"),
        ):
            snapshot = positive_snapshot()
            mutation(snapshot)
            with self.subTest(message=message), self.assertRaisesRegex(workload.WorkloadError, message):
                workload.assert_workload_complete(snapshot)

    def test_coverage_is_rejected_when_counted(self):
        snapshot = positive_snapshot()
        snapshot["cohort_report"]["claim_ids"].append(workload.COVERAGE_ID)
        with self.assertRaisesRegex(workload.WorkloadError, "coverage claim"):
            workload.assert_workload_complete(snapshot)

    def test_ready_ship_candidate_approval_uses_only_core_question_and_cli(self):
        calls = []

        class Port:
            def cli(self, *args):
                calls.append(args)
                return "approved"

        views = [{"claim_id": workload.COHORT_IDS[0],
                  "view_json": '{"questions":[{"final_approval":"digest"}]}'},
                 {"claim_id": workload.COHORT_IDS[1],
                  "view_json": '{"questions":[{"unrelated":"answer"}]}'},
                 {"claim_id": workload.COVERAGE_ID,
                  "view_json": '{"questions":[{"final_approval":"digest"}]}'}]
        approved = set()
        workload.approve_ready_ship_candidates(Port(), {"derived_views": views}, approved)
        workload.approve_ready_ship_candidates(Port(), {"derived_views": views}, approved)
        self.assertEqual(calls, [("decide", "--claim", workload.COHORT_IDS[0],
                                  "--question", "0", "--answer", "/claim/m5-t0/approve.json")])
        self.assertEqual(approved, {workload.COHORT_IDS[0]})

    def test_missing_merge_is_rejected(self):
        snapshot = positive_snapshot()
        snapshot["git_operations"] = snapshot["git_operations"][:-1]
        with self.assertRaisesRegex(workload.WorkloadError, "merge operation"):
            workload.assert_workload_complete(snapshot)

    def test_missing_formal_gate_job_is_rejected(self):
        snapshot = positive_snapshot()
        snapshot["jobs"] = [job for job in snapshot["jobs"]
                            if not (job.get("claim_id") == workload.COHORT_IDS[1]
                                    and job.get("stage_id") == "integration-gate")]
        with self.assertRaisesRegex(workload.WorkloadError, "正式 integration-gate gate job"):
            workload.assert_workload_complete(snapshot)

    def test_closed_root_breaks_shared_active_contract(self):
        snapshot = positive_snapshot()
        snapshot["claims"][0]["closure_kind"] = "done"
        with self.assertRaisesRegex(workload.WorkloadError, "共同保持 active"):
            workload.assert_shared_active(snapshot)

    def test_parallel_window_requires_all_three_real_builders(self):
        snapshot = positive_snapshot()
        snapshot["jobs"] = [dict(claim_id=claim, state="launched", persona="builder")
                            for claim in workload.COHORT_IDS]
        workload.assert_parallel_builders(snapshot)
        snapshot["jobs"].pop()
        with self.assertRaisesRegex(workload.WorkloadError, "1800 秒並行視窗"):
            workload.assert_parallel_builders(snapshot)

    def test_parallel_window_refreshes_control_report_before_ttl(self):
        now = [0.0]
        refreshed = []

        class Port:
            cli_args = []

            def observe(self):
                snapshot = positive_snapshot()
                snapshot["jobs"] = [dict(claim_id=claim, state="launched", persona="builder")
                                    for claim in workload.COHORT_IDS]
                return snapshot

            def record_empty_control_group(self):
                refreshed.append(now[0])
                return "recorded"

            def cli(self, *args):
                self.cli_args.append(args)
                return json.dumps([{"repo": "hamanpaul/paulsha-thala", "start_unix": 100,
                                    "end_unix": 1900, "claims": list(workload.COHORT_IDS),
                                    "min_concurrent_claims": 3, "isolation_violations": 0,
                                    "certified": True}])

        def advance(seconds):
            now[0] += seconds

        port = Port()
        with mock.patch.object(workload.time, "monotonic", side_effect=lambda: now[0]), \
                mock.patch.object(workload.time, "sleep", side_effect=advance):
            result = workload.hold_parallel_window(port, 1800, 300)
        self.assertEqual(refreshed, [600, 1200])
        self.assertEqual(port.cli_args, [])
        self.assertTrue(result["jobs"])
        certification = workload.certify_parallel_window(port, 1800)
        self.assertEqual(port.cli_args, [("trial", "parallel-window", "certify")])
        self.assertEqual(certification[0]["end_unix"] - certification[0]["start_unix"], 1800)

    def test_parallel_window_rejects_bad_formal_certification_and_short_acceptance(self):
        class Port:
            def observe(self):
                snapshot = positive_snapshot()
                snapshot["jobs"] = [dict(claim_id=claim, state="launched", persona="builder")
                                    for claim in workload.COHORT_IDS]
                return snapshot

            def record_empty_control_group(self):
                return "recorded"

            def cli(self, *args):
                return json.dumps([{"repo": "hamanpaul/paulsha-thala", "start_unix": 0,
                                    "end_unix": 1800, "claims": list(workload.COHORT_IDS),
                                    "min_concurrent_claims": 3, "isolation_violations": 1,
                                    "certified": False}])

        with mock.patch.object(workload.time, "monotonic", return_value=0):
            workload.hold_parallel_window(Port(), 0, 1)
        with self.assertRaisesRegex(workload.WorkloadError, "正式 parallel-window certification"):
            workload.certify_parallel_window(Port(), 1800)
        with self.assertRaisesRegex(workload.WorkloadError, "至少 1800 秒"):
            workload.run_workload(object(), run_id="short-window", parallel_window_secs=0)

    def test_parallel_window_rejects_negative_duration(self):
        with self.assertRaisesRegex(workload.WorkloadError, "不得為負值"):
            workload.hold_parallel_window(object(), -1, 1)

    def test_formal_certification_runs_after_harness_release_and_job_completion(self):
        launch = {"claims": [dict(claim_id=claim, root_claim_id=claim, closure_kind=None)
                             for claim in workload.COHORT_IDS],
                  "jobs": [dict(claim_id=claim, state="launched", persona="builder")
                           for claim in workload.COHORT_IDS],
                  "target_tip_ready": True, "derived_views": []}

        class Port:
            released = False
            certified_after_release = False
            jobs_complete = False

            def stage_json(self, _path, _value):
                return None

            def cli(self, *args, **_kwargs):
                if args == ("trial", "freeze", "status"):
                    return "OK freeze=" + "a" * 64
                if args[:3] == ("trial", "lane", "open"):
                    return "OK lane=t0-coverage"
                if args == ("trial", "parallel-window", "certify"):
                    self.certified_after_release = self.released and self.jobs_complete
                    self.asserted_completed = self.jobs_complete
                    return json.dumps([{"repo": "hamanpaul/paulsha-thala", "start_unix": 10,
                                        "end_unix": 1810, "claims": list(workload.COHORT_IDS),
                                        "min_concurrent_claims": 3, "isolation_violations": 0,
                                        "certified": True}])
                return "OK"

            def record_empty_control_group(self):
                return "recorded"

            def observe(self):
                if self.released:
                    self.jobs_complete = True
                    return positive_snapshot()
                return launch

            def release_harness(self):
                self.released = True

        port = Port()
        with mock.patch.object(workload, "hold_parallel_window", return_value=launch):
            result = workload.run_workload(port, run_id="ordering-regression")
        self.assertTrue(port.certified_after_release)
        self.assertTrue(port.asserted_completed)
        self.assertTrue(result["parallel_window_certification"][0]["certified"])

    def test_core_target_tip_snapshot_is_required_before_harness_release(self):
        with self.assertRaisesRegex(workload.WorkloadError, "target branch snapshot"):
            workload.assert_target_tip_ready({"target_tip_ready": False})
        workload.assert_target_tip_ready({"target_tip_ready": True})

    def test_no_eligible_agent_model_is_reported_as_a_dispatch_blocker(self):
        view = {"claim_id": workload.COHORT_IDS[0],
                "view_json": '{"questions":[{"resolve_blocked":{"retry_exhausted":"planning"}}]}' }
        with self.assertRaisesRegex(workload.WorkloadError, "planning 未能完成"):
            workload.assert_dispatchable({"derived_views": [view]})

    def test_fake_builder_waits_for_explicit_release_barrier_without_paid_calls(self):
        scenario = harness.scenario("claude", "persona: builder")
        self.assertIs(scenario["paid_call"], False)
        self.assertIs(scenario["claude_assistant_identity"], True)
        self.assertEqual(scenario["wait_for_release_file"], "/claim/m5-t0/release")
        self.assertGreaterEqual(scenario["wait_timeout_ms"], 1800 * 1000)
        self.assertIs(scenario["skill_usage_reported"], True)
        self.assertEqual(scenario["used_skills"], [])

    def test_planner_resolves_per_claim_plan_and_returns_it_as_fake_payload(self):
        prompt = "# Goal\nT0 cohort claim 2\n# Stage\npersona: planner\n"
        self.assertEqual(harness.plan_path_for_prompt(prompt),
                         "/claim/m5-t0/plans/m5-t0-cohort-2.json")
        with tempfile.NamedTemporaryFile(mode="w", encoding="utf-8") as fixture:
            import json
            json.dump({"claim": "m5-t0-cohort-2"}, fixture)
            fixture.flush()
            result = harness.scenario("claude", prompt, fixture.name)
        self.assertIs(result["paid_call"], False)
        self.assertEqual(result["payload"]["claim"], "m5-t0-cohort-2")
        self.assertIs(result["claude_assistant_identity"], True)
        self.assertIs(result["skill_usage_reported"], True)
        self.assertEqual(result["used_skills"], [])
        self.assertEqual(json.loads(result["stdout"])["usage"]["input_tokens"], 0)

    def test_harness_cli_accepts_the_shim_invocation_form(self):
        with contextlib.redirect_stdout(io.StringIO()) as output:
            result = harness.main(["claude"])
        self.assertEqual(result, 0)
        self.assertEqual(json.loads(output.getvalue())["paid_call"], False)

    def test_fake_reviewer_emits_the_claude_identity_signal(self):
        scenario = harness.scenario("claude", "persona: reviewer")
        self.assertIs(scenario["paid_call"], False)
        self.assertIs(scenario["claude_assistant_identity"], True)

    def test_fake_runtime_routes_sonnet_to_budgeted_fake_anthropic_profile(self):
        config = {"api_profiles": [{"profile": "anthropic", "models": ["claude-haiku-5-5"]}],
                  "api_budget_limits": {"anthropic": 72000}}
        configured = adapter_module._configure_fake_runtime(config)
        self.assertIn("claude-sonnet-5-5", configured["api_profiles"][0]["models"])
        self.assertEqual(configured["api_budget_limits"]["anthropic"], 72000)
        self.assertIs(configured, config)

    def test_coverage_builder_commits_a_distinct_candidate_after_cohort_merges(self):
        scenario = harness.scenario("claude", "# Goal\nT0 coverage lane smoke claim\npersona: builder")
        self.assertIs(scenario["paid_call"], False)
        self.assertIs(scenario["claude_assistant_identity"], True)
        self.assertEqual(scenario["write_file"], "m5-t0-coverage-result.txt")
        self.assertEqual(scenario["git_actions"][0], ["add", "m5-t0-coverage-result.txt"])

    def test_host_git_dir_override_cannot_redirect_fixture_ref_updates(self):
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary)
            run_root = root / "thala-m5-t0-git-env"
            run_root.mkdir()
            home = run_root / "home"
            home.mkdir()
            external = root / "external.git"
            external.mkdir()
            minimal_env = {"PATH": os.environ.get("PATH", os.defpath), "HOME": str(home),
                           "LANG": os.environ.get("LANG", "C.UTF-8")}
            repo_root = HERE.parents[1]
            source_tree = subprocess.run(
                ["git", "-C", str(repo_root), "rev-parse", "HEAD^{tree}"], env=minimal_env,
                stdout=subprocess.PIPE, stderr=subprocess.PIPE, check=True, text=True).stdout.strip()
            subprocess.run(["git", "init", "--bare", str(external)], env=minimal_env,
                           stdout=subprocess.PIPE, stderr=subprocess.PIPE, check=True)
            subprocess.run(["git", "--git-dir", str(external), "fetch", str(repo_root),
                            "HEAD:refs/heads/m5-trial"], env=minimal_env,
                           stdout=subprocess.PIPE, stderr=subprocess.PIPE, check=True)
            before = subprocess.run(["git", "--git-dir", str(external), "show-ref"], env=minimal_env,
                                    stdout=subprocess.PIPE, stderr=subprocess.PIPE, check=True, text=True).stdout
            runtime = SimpleNamespace(run_root=run_root, home=home, host_root=run_root / "host")
            adapter = adapter_module.RuntimeAdapter(runtime, thala_ctl="/unused")
            with mock.patch.dict(os.environ, {"GIT_DIR": str(external),
                                              "GIT_WORK_TREE": str(root)}):
                bundle, _ = adapter._fixture_repo_bundle(source_tree)
            after = subprocess.run(["git", "--git-dir", str(external), "show-ref"], env=minimal_env,
                                   stdout=subprocess.PIPE, stderr=subprocess.PIPE, check=True, text=True).stdout
            self.assertTrue(bundle.is_file())
            self.assertEqual(after, before)

    def test_snapshot_failure_preserves_volumes_and_cannot_report_cleanup_pass(self):
        class RuntimeStub:
            preserve_volumes_on_cleanup = False

            def cleanup(self):
                self.cleanup_called = True
                return []

        runtime = RuntimeStub()
        failures, status = acceptance.cleanup_with_evidence_policy(runtime, ["volume snapshot state 失敗"])
        self.assertEqual(failures, [])
        self.assertTrue(runtime.preserve_volumes_on_cleanup)
        self.assertTrue(runtime.cleanup_called)
        self.assertEqual(status, "failed")


if __name__ == "__main__":
    unittest.main()
