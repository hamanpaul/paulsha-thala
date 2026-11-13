"""Focused regressions for freeze, span identity, and acceptance cleanup contracts."""
from __future__ import annotations

import json
from pathlib import Path
import sqlite3
import sys
import unittest

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE))
from m5_t0_envelope import (EnvelopeError, _assert_gates, _gates_open, automatic_suspend_resume,
                            external_exhaustion_resume, gate_state_from_connection,
                            manual_suspend_resume)
from m5_t0_envelope_acceptance import (cleanup_acceptance,
                                       preserve_failure_evidence)

FREEZE = {
    "freeze_digest": "a" * 64,
    "schema_version": 1,
    "envelope": {"upper_limit": 100, "min_cohort_items": 3},
}


class FakePort:
    """Serve the same raw content_json and span rows read from the product store."""

    def __init__(self, *, actual_freeze: dict | None = None,
                 keep_original_span_open: bool = False):
        self.paused = False
        self.cause = ""
        self.resumed = False
        self.freeze_row = actual_freeze or json.loads(json.dumps(FREEZE))
        self.keep_original_span_open = keep_original_span_open
        self.history: list[dict] = []
        self.gates = sqlite3.connect(":memory:")
        self.gates.execute(
            "CREATE TABLE dispatch_gates (gate_id TEXT, reason TEXT, origin TEXT, "
            "detail TEXT, opened_seq INTEGER, closed_seq INTEGER)"
        )
        self.next_gate_id = 0

    def _close_envelope_gates(self):
        for reason in ("intake_closed", "drain"):
            self.next_gate_id += 1
            self.gates.execute(
                "INSERT INTO dispatch_gates VALUES (?, ?, 'trial_envelope', 'T0 pause', ?, NULL)",
                (f"g{self.next_gate_id}", reason, self.next_gate_id),
            )

    def _open_envelope_gates(self):
        self.gates.execute(
            "UPDATE dispatch_gates SET closed_seq = ? WHERE origin = 'trial_envelope' "
            "AND closed_seq IS NULL",
            (self.next_gate_id + 1,),
        )

    def _gate_state(self):
        return gate_state_from_connection(self.gates)

    def cli(self, *args, input_text=None):
        command = " ".join(args)
        if command == "trial freeze status":
            return f"freeze={self.freeze_row['freeze_digest']}\n"
        if command.startswith("trial envelope suspend"):
            self.paused, self.cause = True, "manual"
            self._close_envelope_gates()
            self.history.append({"span_id": "s1", "cause": "manual", "started_unix": 1,
                                 "ended_unix": None})
            return "OK span=s1 cause=manual intake=closed"
        if command.startswith("trial envelope status"):
            payload = json.loads(input_text)
            cause = payload[0].get("cause") if payload else None
            if cause in {"envelope_trial_usage", "external_exhaustion"} and not self.paused:
                self.paused, self.cause = True, cause
                self._close_envelope_gates()
                span_id = "s2" if cause == "envelope_trial_usage" else "s3"
                self.history.append({"span_id": span_id, "cause": cause, "started_unix": 2,
                                     "ended_unix": None})
                return f"condition=suspended active_span={span_id}:{cause}"
            return f"active_span=s1:{self.cause if self.paused else 'none'}"
        if command.startswith("trial envelope resume"):
            payload = json.loads(input_text)
            if payload and payload[0].get("cause") == "envelope_trial_usage":
                old = next(row for row in self.history if row["cause"] == "envelope_trial_usage")
                if self.keep_original_span_open:
                    # Reproduce the reviewed counterexample: old stays open, an
                    # ended sibling is added, leaving exactly one open span.
                    self.history.append({"span_id": "s4", "cause": self.cause,
                                         "started_unix": 3, "ended_unix": 4})
                    return "OK span=s2 ended intake=closed"
                old["ended_unix"] = 3
                self.history.append({"span_id": "s4", "cause": self.cause,
                                     "started_unix": 4, "ended_unix": None})
                return "OK span=s2 ended intake=closed"
            self.paused, self.cause, self.resumed = False, "", True
            self._open_envelope_gates()
            next(row for row in self.history if row["ended_unix"] is None)["ended_unix"] = 5
            return "OK span=s1 ended intake=open"
        raise AssertionError(command)

    def observe(self):
        return self._gate_state()

    def active_freeze(self) -> tuple[str, str]:
        # Raw product DB shape: measurement_freezes.freeze_digest/content_json.
        return self.freeze_row["freeze_digest"], json.dumps(
            self.freeze_row, sort_keys=True, separators=(",", ":"))

    def suspension_spans(self):
        return json.loads(json.dumps(self.history))


class DockerSqlPort:
    """走 `_docker` 讀回分支：在本機執行實際產生的查詢程式（SQLite 回傳 0/1 整數）。"""

    def __init__(self, rows: list[tuple]):
        import tempfile
        self._dir = tempfile.TemporaryDirectory()
        self.db = Path(self._dir.name) / "state.db"
        conn = sqlite3.connect(self.db)
        conn.execute("CREATE TABLE dispatch_gates (gate_id TEXT, reason TEXT, origin TEXT, "
                     "detail TEXT, opened_seq INTEGER, closed_seq INTEGER)")
        conn.executemany("INSERT INTO dispatch_gates VALUES (?, ?, ?, ?, ?, ?)", rows)
        conn.commit(); conn.close()
        self.runtime = type("R", (), {"name": "thala-m5-t0-regression-runtime"})()

    def _docker(self, *args):
        import subprocess, sys
        query = args[-1].replace("file:/state/state.db?mode=ro", f"file:{self.db}?mode=ro")
        return subprocess.run([sys.executable, "-I", "-c", query], check=True,
                              capture_output=True).stdout


class DockerBranchGateRegressionTests(unittest.TestCase):
    def test_docker_branch_all_open_is_open(self):
        port = DockerSqlPort([])
        self.assertTrue(_gates_open(port))
        _assert_gates(port, open_=True)

    def test_docker_branch_paired_trial_envelope_close_is_closed(self):
        port = DockerSqlPort([("g1", "intake_closed", "trial_envelope", "T0 pause", 1, None),
                              ("g2", "drain", "trial_envelope", "T0 pause", 2, None)])
        self.assertFalse(_gates_open(port))
        _assert_gates(port, open_=False)

    def test_docker_branch_intake_without_drain_is_rejected(self):
        port = DockerSqlPort([("g1", "intake_closed", "trial_envelope", "T0 pause", 1, None)])
        with self.assertRaisesRegex(EnvelopeError, "同時關閉 IntakeClosed 與 Drain"):
            _assert_gates(port, open_=False)


class EnvelopeRegressionTests(unittest.TestCase):
    def test_trial_envelope_intake_without_drain_is_rejected_by_raw_sql_readback(self):
        port = FakePort()
        port.gates.execute(
            "INSERT INTO dispatch_gates VALUES ('g1', 'intake_closed', 'trial_envelope', "
            "'T0 pause', 1, NULL)"
        )
        with self.assertRaisesRegex(EnvelopeError, "同時關閉 IntakeClosed 與 Drain"):
            _assert_gates(port, open_=False)

    def test_manual_pause_restores_gates_and_preserves_raw_active_freeze(self):
        port = FakePort()
        result = manual_suspend_resume(port, expected_envelope=FREEZE["envelope"],
                                       expected_freeze=FREEZE, control_samples=[])
        self.assertEqual(result["path"], "manual")
        self.assertTrue(port.resumed)
        self.assertEqual(result["envelope"], FREEZE["envelope"])

    def test_active_freeze_upper_limit_mutation_with_unchanged_digest_is_rejected(self):
        # Original persisted content_json is changed while the status digest is
        # misleadingly preserved, reproducing the prior self-comparison hole.
        changed = json.loads(json.dumps(FREEZE))
        changed["envelope"]["upper_limit"] = 999
        port = FakePort(actual_freeze=changed)
        with self.assertRaisesRegex(EnvelopeError, "active freeze"):
            manual_suspend_resume(port, expected_envelope=FREEZE["envelope"],
                                  expected_freeze=FREEZE, control_samples=[])

    def test_over_limit_resume_requires_original_span_ended_and_new_span_open(self):
        port = FakePort()
        result = automatic_suspend_resume(
            port, expected_envelope=FREEZE["envelope"], expected_freeze=FREEZE,
            over_limit_samples=[{"cause": "envelope_trial_usage"}], restored_samples=[])
        self.assertEqual(result["original_span_id"], "s2")
        self.assertEqual(result["continued_span_id"], "s4")
        self.assertNotEqual(result["original_span_id"], result["continued_span_id"])

    def test_open_original_span_plus_ended_sibling_is_rejected(self):
        # Raw span rows reproduce the previous false positive: >=2 same-cause
        # rows and exactly one open row, but the original ID is still open.
        port = FakePort(keep_original_span_open=True)
        with self.assertRaisesRegex(EnvelopeError, "已結束舊 span"):
            automatic_suspend_resume(
                port, expected_envelope=FREEZE["envelope"], expected_freeze=FREEZE,
                over_limit_samples=[{"cause": "envelope_trial_usage"}], restored_samples=[])

    def test_external_exhaustion_resume_uses_restored_external_facts(self):
        port = FakePort()
        result = external_exhaustion_resume(
            port, expected_envelope=FREEZE["envelope"], expected_freeze=FREEZE,
            exhausted_samples=[{"cause": "external_exhaustion"}], restored_samples=[])
        self.assertEqual(result["path"], "external_exhaustion")
        self.assertTrue(port.resumed)


class CleanupRuntime:
    def __init__(self):
        self.preserve_volumes_on_cleanup = False
        self.cleanup_calls = []

    def _save_failure_evidence(self):
        return ["state volume snapshot failed"]

    def cleanup(self, *args, **kwargs):
        self.cleanup_calls.append((args, kwargs))
        return ["state volume preserved"] if self.preserve_volumes_on_cleanup else []


class AcceptanceCleanupRegressionTests(unittest.TestCase):
    def test_failure_evidence_error_preserves_volumes_through_acceptance_finally(self):
        runtime = CleanupRuntime()
        result = {"passed": False}
        preserve_failure_evidence(runtime, result)
        cleanup_acceptance(runtime, result)
        self.assertEqual(result["failure_evidence_errors"], ["state volume snapshot failed"])
        self.assertEqual(runtime.cleanup_calls, [((), {})])
        self.assertEqual(result["cleanup"], ["state volume preserved"])
        self.assertFalse(result["cleanup_ok"])
        self.assertFalse(result["passed"])


if __name__ == "__main__":
    unittest.main()
