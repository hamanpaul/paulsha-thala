#!/usr/bin/env python3
"""Offline integration guards; container acceptance remains a separate gate."""
import copy
import unittest

from m5_t0_journey import JourneyError, verify_cleanup_gate, verify_fault, verify_history


class JourneyRegressions(unittest.TestCase):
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
