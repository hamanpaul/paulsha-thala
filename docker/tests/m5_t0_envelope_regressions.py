"""Focused contract regressions for the F-T0-4 envelope journey."""
from __future__ import annotations

import unittest

from m5_t0_envelope import (automatic_suspend_resume, external_exhaustion_resume,
                            manual_suspend_resume)


class FakePort:
    def __init__(self):
        self.paused = False
        self.cause = ""
        self.resumed = False
        self.digest = "a" * 64
        self.envelope = {"upper_limit": 100, "min_cohort_items": 3}
        self.history = []

    def cli(self, *args, input_text=None):
        command = " ".join(args)
        if command == "trial freeze status":
            return f"freeze={self.digest}\n"
        if command.startswith("trial envelope suspend"):
            self.paused, self.cause = True, "manual"
            self.history.append({"span_id": "s1", "cause": "manual", "ended_unix": None})
            return "OK span=s1 cause=manual intake=closed"
        if command.startswith("trial envelope status"):
            if input_text == '[{"cause":"envelope_trial_usage"}]' and not self.paused:
                self.paused, self.cause = True, "envelope_trial_usage"
                self.history.append({"span_id": "s2", "cause": self.cause, "ended_unix": None})
                return "condition=suspended active_span=s2:envelope_trial_usage"
            if input_text == '[{"cause":"external_exhaustion"}]' and not self.paused:
                self.paused, self.cause = True, "external_exhaustion"
                self.history.append({"span_id": "s3", "cause": self.cause, "ended_unix": None})
                return "condition=suspended active_span=s3:external_exhaustion"
            return f"active_span=s1:{self.cause if self.paused else 'none'}"
        if command.startswith("trial envelope resume"):
            if input_text == '[{"cause":"envelope_trial_usage"}]':
                self.history[-1]["ended_unix"] = 123
                self.history.append({"span_id": "s4", "cause": self.cause, "ended_unix": None})
                return "OK span=s2 ended intake=closed"
            self.paused, self.cause, self.resumed = False, "", True
            self.history[-1]["ended_unix"] = 123
            return "OK span=s1 ended intake=open"
        raise AssertionError(command)

    def observe(self):
        return {"intake_open": not self.paused, "dispatch_open": not self.paused}

    def suspension_spans(self):
        return list(self.history)


class EnvelopeRegressionTests(unittest.TestCase):
    def test_manual_pause_restores_previously_open_gates_and_preserves_freeze(self):
        port = FakePort()
        result = manual_suspend_resume(port, expected_envelope=port.envelope,
                                       control_samples=[{"over": True}])
        self.assertEqual(result["path"], "manual")
        self.assertTrue(port.resumed)
        self.assertEqual(port.envelope["upper_limit"], 100)

    def test_over_limit_resume_ends_old_span_and_continues_same_cause(self):
        port = FakePort()
        result = automatic_suspend_resume(port, expected_envelope=port.envelope,
                                          over_limit_samples=[{"cause": "envelope_trial_usage"}],
                                          restored_samples=[])
        self.assertEqual(result["path"], "automatic_over_limit_resume")
        self.assertFalse(port.resumed)
        self.assertEqual(result["continued_span_count"], 2)

    def test_external_exhaustion_recovers_with_restored_account_facts(self):
        port = FakePort()
        result = external_exhaustion_resume(
            port, expected_envelope=port.envelope,
            exhausted_samples=[{"cause": "external_exhaustion"}], restored_samples=[])
        self.assertEqual(result["path"], "external_exhaustion")
        self.assertTrue(port.resumed)


if __name__ == "__main__":
    unittest.main()
