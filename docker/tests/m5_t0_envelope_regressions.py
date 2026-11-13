"""Focused regressions for freeze, span identity, and acceptance cleanup contracts."""
from __future__ import annotations

import json
import io
from pathlib import Path
import os
import sqlite3
import subprocess
import sys
import tempfile
import unittest
import shutil
from contextlib import redirect_stdout
from unittest.mock import patch

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE))
from m5_t0_envelope import (EnvelopeError, _assert_gates, _gates_open, automatic_suspend_resume,
                            external_exhaustion_resume, gate_state_from_connection,
                            manual_suspend_resume)
from m5_t0_envelope_acceptance import (cleanup_acceptance,
                                       claim_progress_advanced,
                                       preserve_failure_evidence,
                                       _probe_job_facts,
                                       _external_probe_claims)
import m5_t0_envelope_acceptance as envelope_acceptance
sys.path.insert(0, str(HERE / "fixtures" / "m5-t0"))
from harness import EXTERNAL_EXHAUSTION_GOAL, EXHAUSTION_RELEASE, RECOVERY_RELEASE, scenario

FREEZE = {
    "freeze_digest": "a" * 64,
    "schema_version": 1,
    "envelope": {"upper_limit": 100, "min_cohort_items": 3},
}


class RehearsalBaseScriptRegressionTests(unittest.TestCase):
    def test_custom_branch_and_image_tag_are_isolated_and_reported(self):
        source = HERE.parents[1]
        with tempfile.TemporaryDirectory(prefix="m5-t0-rehearsal-regression-") as raw:
            repo = Path(raw) / "repo"
            (repo / "docker/tests/fixtures/m5-t0/gates").mkdir(parents=True)
            (repo / "docker/tests").mkdir(parents=True, exist_ok=True)
            shutil.copy2(source / "docker/tests/m5_t0_rehearsal_base.sh",
                         repo / "docker/tests/m5_t0_rehearsal_base.sh")
            fixture_source = source / "docker/tests/fixtures/m5-t0"
            for name in ("unit.json", "integration.json"):
                shutil.copy2(fixture_source / "gates" / name,
                             repo / "docker/tests/fixtures/m5-t0/gates" / name)
            for name in ("gate.py", "m5_t0_candidate.py"):
                shutil.copy2(fixture_source / name,
                             repo / "docker/tests/fixtures/m5-t0" / name)
            env = dict(os.environ, GIT_AUTHOR_NAME="T0 Regression",
                       GIT_AUTHOR_EMAIL="t0-regression@example.invalid",
                       GIT_COMMITTER_NAME="T0 Regression",
                       GIT_COMMITTER_EMAIL="t0-regression@example.invalid")
            subprocess.run(["git", "init", "-b", "test-base", str(repo)], env=env,
                           check=True, capture_output=True)
            subprocess.run(["git", "-C", str(repo), "add", "docker/tests"], env=env,
                           check=True, capture_output=True)
            subprocess.run(["git", "-C", str(repo), "commit", "-m", "fixture base"],
                           env=env, check=True, capture_output=True)
            branch = "wt/m5-core/m5-t0-rehearsal-regression"
            image = "thala-ci-test:t0-rehearsal-regression"
            run = subprocess.run(["bash", "docker/tests/m5_t0_rehearsal_base.sh",
                                  "HEAD", branch, image], cwd=repo, env=env,
                                 text=True, capture_output=True, check=False)
            self.assertEqual(run.returncode, 0, run.stderr)
            self.assertIn(f"branch={branch}", run.stdout)
            self.assertIn(f"image_tag={image}", run.stdout)
            self.assertTrue(subprocess.run(
                ["git", "-C", str(repo), "show-ref", "--verify", "--quiet",
                 f"refs/heads/{branch}"], check=False).returncode == 0)
            self.assertFalse(subprocess.run(
                ["git", "-C", str(repo), "show-ref", "--verify", "--quiet",
                 "refs/heads/wt/m5-core/m5-t0-rehearsal-base"], check=False).returncode == 0)


class ExternalProbeClaimRegressionTests(unittest.TestCase):
    def test_probe_plans_reuse_pre_workload_skill_digest(self):
        class StageAdapter:
            def __init__(self):
                self.staged = {}

            def stage_json(self, path, value):
                self.staged[path] = value

            def _verify_j2_readiness(self):
                raise AssertionError("J2 readiness must not be rechecked after workload ref updates")

        adapter = StageAdapter()
        expected_digest = "b" * 64
        ids = _external_probe_claims(adapter, FREEZE, expected_digest)
        self.assertEqual(ids, ("m5-t0-external-exhaustion", "m5-t0-external-recovery"))
        claims = [value for path, value in adapter.staged.items()
                  if "/plans/" not in path and
                  (path.endswith("m5-t0-external-exhaustion.json")
                   or path.endswith("m5-t0-external-recovery.json"))]
        self.assertEqual([claim["issue"] for claim in claims], ["4", "5"])
        plans = [value for path, value in adapter.staged.items() if "/plans/" in path]
        self.assertEqual(len(plans), 2)
        self.assertEqual({plan["skill_list_digest"] for plan in plans}, {expected_digest})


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

    def test_external_exhaustion_harness_events_are_fake_and_barrier_ordered(self):
        exhausted = scenario("claude", f"persona: builder\n{EXTERNAL_EXHAUSTION_GOAL} exhaustion")
        recovery = scenario("claude", f"persona: builder\n{EXTERNAL_EXHAUSTION_GOAL} recovery")
        self.assertEqual(exhausted["wait_for_release_file"], EXHAUSTION_RELEASE)
        self.assertEqual(recovery["wait_for_release_file"], RECOVERY_RELEASE)
        self.assertIn('"t0_source":"t0-fake-account-quota-not-t1-t2"', exhausted["stdout"])
        events = [json.loads(line) for line in exhausted["stdout"].splitlines()]
        quota = next(row for row in events if row.get("type") == "rate_limit_event")
        self.assertEqual(quota["rate_limit_info"]["unifiedWindows"]["seven_day"]["utilization"], 1.0)
        exhausted_timestamp = quota["timestamp"]
        events = [json.loads(line) for line in recovery["stdout"].splitlines()]
        quota = next(row for row in events if row.get("type") == "rate_limit_event")
        self.assertEqual(quota["rate_limit_info"]["unifiedWindows"]["seven_day"]["utilization"], 0.0)
        self.assertEqual(quota["timestamp"], exhausted_timestamp + 1)
        self.assertIn('"t0_source":"t0-fake-account-quota-not-t1-t2"', recovery["stdout"])

    def test_external_exhaustion_can_resume_after_harvest_recovery_was_gated(self):
        port = FakePort()
        suspended = port.cli("trial", "envelope", "status", "--control-group-stdin",
                             input_text=json.dumps([{"cause": "external_exhaustion"}]))
        self.assertIn("condition=suspended", suspended)
        result = external_exhaustion_resume(
            port, expected_envelope=FREEZE["envelope"], expected_freeze=FREEZE,
            exhausted_samples=[], restored_samples=[], observed_status=suspended)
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
    def test_probe_job_query_embeds_the_requested_claim_ids_in_real_argv(self):
        class QueryAdapter:
            runtime = type("R", (), {"name": "thala-m5-t0-regression-runtime"})()

            def _docker(self, *argv):
                self.argv = argv
                return b"[]"

        adapter = QueryAdapter()
        self.assertEqual(_probe_job_facts(adapter, ("probe-a", "probe-b")), [])
        query = adapter.argv[-1]
        self.assertIn('claim_ids = ["probe-a", "probe-b"]', query)
        self.assertIn("FROM jobs WHERE claim_id IN", query)
        self.assertNotIn("__CLAIM_IDS__", query)

    def test_runtime_create_rejection_does_not_create_or_write_run_root(self):
        with tempfile.TemporaryDirectory(prefix="m5-t0-denied-create-") as raw:
            run_root = Path(raw) / "thala-m5-t0-denied-runtime"
            repo = Path(raw) / "repo"

            class DeniedRuntime:
                preserve_volumes_on_cleanup = False

                def __init__(self):
                    self.run_root = run_root
                    self.writes = 0

                def create(self):
                    raise RuntimeError("formal root collision")

                def _save_failure_evidence(self):
                    self.writes += 1
                    self.run_root.mkdir(parents=True)
                    (self.run_root / "failure-evidence.json").write_text("{}")
                    return []

                def cleanup(self):
                    raise AssertionError("unowned runtime must not be cleaned")

            runtime = DeniedRuntime()
            with (patch.object(envelope_acceptance, "source", repo),
                  patch.object(envelope_acceptance, "Runtime", return_value=runtime),
                  redirect_stdout(io.StringIO())):
                result_code = envelope_acceptance.main()
            self.assertEqual(result_code, 1)
            self.assertEqual(runtime.writes, 0)
            self.assertFalse(run_root.exists())
            result = json.loads((repo / "target/m5-t0-11/acceptance.json").read_text())
            self.assertEqual(result["error"], "formal root collision")

    def test_external_resume_without_claim_progress_is_rejected(self):
        before = [{"claim_id": "probe", "job_id": "job-1", "attempt": 1,
                   "stage_id": "build", "state": "ready", "launched_unix": None}]
        still_stalled = json.loads(json.dumps(before))
        self.assertFalse(claim_progress_advanced(before, still_stalled))

    def test_external_resume_with_unlaunched_ready_job_is_not_claim_progress(self):
        before = []
        after = [{"claim_id": "probe", "job_id": "job-1", "attempt": 1,
                  "stage_id": "build", "state": "ready", "launched_unix": None}]
        self.assertFalse(claim_progress_advanced(before, after))

    def test_external_resume_accepts_new_job_launch_as_claim_progress(self):
        before = [{"claim_id": "probe", "job_id": "job-1", "attempt": 1,
                   "stage_id": "build", "state": "ready", "launched_unix": None}]
        after = json.loads(json.dumps(before))
        after[0].update(state="launched", launched_unix=123)
        self.assertTrue(claim_progress_advanced(before, after))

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
