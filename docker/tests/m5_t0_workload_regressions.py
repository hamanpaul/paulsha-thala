#!/usr/bin/env python3
"""Focused contract regressions for T0-04 claim and report accounting."""
from __future__ import annotations

import importlib.util
from pathlib import Path
import unittest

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
        "jobs": [dict(claim_id=claim, state="terminal", terminal_collected=1) for claim in ids],
        "git_operations": [dict(claim_id=claim, kind="merge", result_kind="succeeded")
                           for claim in workload.COHORT_IDS],
        "cohort_report": {"claim_ids": list(workload.COHORT_IDS)},
    }


class WorkloadRegressions(unittest.TestCase):
    def test_claim_inputs_have_three_satisfy_roots_and_non_satisfy_coverage(self):
        cohort, coverage = workload.claim_inputs()
        workload.validate_claim_inputs(cohort, coverage)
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

    def test_missing_merge_is_rejected(self):
        snapshot = positive_snapshot()
        snapshot["git_operations"] = snapshot["git_operations"][:-1]
        with self.assertRaisesRegex(workload.WorkloadError, "merge operation"):
            workload.assert_workload_complete(snapshot)

    def test_closed_root_breaks_shared_active_contract(self):
        snapshot = positive_snapshot()
        snapshot["claims"][0]["closure_kind"] = "done"
        with self.assertRaisesRegex(workload.WorkloadError, "共同保持 active"):
            workload.assert_shared_active(snapshot)

    def test_fake_builder_waits_for_explicit_release_barrier_without_paid_calls(self):
        scenario = harness.scenario("claude", "persona: builder")
        self.assertIs(scenario["paid_call"], False)
        self.assertEqual(scenario["wait_for_release_file"], "/claim/m5-t0/release")


if __name__ == "__main__":
    unittest.main()
