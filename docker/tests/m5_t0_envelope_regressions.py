"""Focused contract regressions for the F-T0-4 envelope journey."""
from __future__ import annotations

import unittest

from m5_t0_envelope import automatic_suspend_resume, manual_suspend_resume


class FakePort:
    def __init__(self):
        self.paused = False
        self.cause = ""
        self.resumed = False
        self.digest = "a" * 64
        self.envelope = {"upper_limit": 100, "min_cohort_items": 3}

    def cli(self, *args, input_text=None):
        command = " ".join(args)
        if command == "trial freeze status":
            return f"freeze={self.digest}\n"
        if command.startswith("trial envelope suspend"):
            self.paused, self.cause = True, "manual"
            return "OK span=s1 cause=manual intake=closed"
        if command.startswith("trial envelope status"):
            if input_text == '[{"over":true}]' and not self.paused:
                self.paused, self.cause = True, "envelope_trial_usage"
                return "condition=suspended active_span=s2:envelope_trial_usage"
            return f"active_span=s1:{self.cause if self.paused else 'none'}"
        if command.startswith("trial envelope resume"):
            if input_text == '[{"over":true}]':
                raise RuntimeError("thala-ctl exec 失敗（3）：REFUSED：包絡仍超限")
            self.paused, self.cause, self.resumed = False, "", True
            return "OK span=s1 ended intake=open"
        raise AssertionError(command)

    def observe(self):
        return {"intake_open": not self.paused, "dispatch_open": not self.paused}


class EnvelopeRegressionTests(unittest.TestCase):
    def test_manual_pause_requires_restored_quota_and_preserves_freeze(self):
        port = FakePort()
        result = manual_suspend_resume(port, expected_envelope=port.envelope,
                                       control_samples=[{"over": True}])
        self.assertEqual(result["path"], "manual")
        self.assertTrue(port.resumed)
        self.assertEqual(port.envelope["upper_limit"], 100)

    def test_automatic_pause_requires_restored_quota_and_preserves_freeze(self):
        port = FakePort()
        result = automatic_suspend_resume(port, expected_envelope=port.envelope,
                                          over_limit_samples=[{"over": True}],
                                          restored_samples=[])
        self.assertEqual(result["path"], "automatic")
        self.assertTrue(port.resumed)

    def test_automatic_pause_refuses_to_resume_if_condition_remains(self):
        class BrokenPort(FakePort):
            def cli(self, *args, input_text=None):
                if (len(args) > 2 and args[0:2] == ("trial", "envelope")
                        and args[2] == "resume" and input_text == '[{"over":true}]'):
                    raise RuntimeError("resume unexpectedly accepted")
                return super().cli(*args, input_text=input_text)

        result = automatic_suspend_resume(BrokenPort(), expected_envelope=FakePort().envelope,
                                          over_limit_samples=[{"over": True}],
                                          restored_samples=[])
        self.assertFalse(result["resume_refused"])


if __name__ == "__main__":
    unittest.main()
