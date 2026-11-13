#!/usr/bin/env python3
"""Focused contract regressions for T0-04 claim and report accounting."""
from __future__ import annotations

import importlib.util
import contextlib
import io
import json
from pathlib import Path
import tempfile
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


def positive_snapshot():
    ids = (*workload.COHORT_IDS, workload.COVERAGE_ID)
    return {
        "claims": [dict(claim_id=claim, root_claim_id=claim, closure_kind=None,
                         lane_kind="coverage" if claim == workload.COVERAGE_ID else None,
                         workflow_kind="cross_validation" if claim == workload.COVERAGE_ID else "satisfy_until_done")
                   for claim in ids],
        "jobs": ([dict(claim_id=claim, stage_id="build", state="terminal", terminal_collected=1)
                  for claim in ids]
                 + [dict(claim_id=claim, stage_id=stage, state="terminal", terminal_collected=1)
                    for claim in workload.COHORT_IDS for stage in ("unit-gate", "integration-gate")]),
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

    def test_positive_snapshot_requires_jobs_merges_and_excludes_coverage(self):
        workload.assert_workload_complete(positive_snapshot())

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
            def observe(self):
                snapshot = positive_snapshot()
                snapshot["jobs"] = [dict(claim_id=claim, state="launched", persona="builder")
                                    for claim in workload.COHORT_IDS]
                return snapshot

            def record_empty_control_group(self):
                refreshed.append(now[0])
                return "recorded"

        def advance(seconds):
            now[0] += seconds

        with mock.patch.object(workload.time, "monotonic", side_effect=lambda: now[0]), \
                mock.patch.object(workload.time, "sleep", side_effect=advance):
            workload.hold_parallel_window(Port(), 1800, 300)
        self.assertEqual(refreshed, [600, 1200])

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

    def test_coverage_builder_commits_a_distinct_candidate_after_cohort_merges(self):
        scenario = harness.scenario("claude", "# Goal\nT0 coverage lane smoke claim\npersona: builder")
        self.assertIs(scenario["paid_call"], False)
        self.assertIs(scenario["claude_assistant_identity"], True)
        self.assertEqual(scenario["write_file"], "m5-t0-coverage-result.txt")
        self.assertEqual(scenario["git_actions"][0], ["add", "m5-t0-coverage-result.txt"])


if __name__ == "__main__":
    unittest.main()
