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


def positive_snapshot(active=False):
    ids = (*workload.COHORT_IDS, workload.COVERAGE_ID)
    snapshot = {
        "claims": [dict(claim_id=claim, root_claim_id=claim, closure_kind=None if active and claim != workload.COVERAGE_ID else "done",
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

    snapshot["gate_evidence"] = []
    snapshot["ship_candidates"] = []
    for claim in workload.COHORT_IDS:
        candidate, ship = "candidate-" + claim, "ship-" + claim
        snapshot["ship_candidates"].append(dict(claim_id=claim, ship_candidate_id=ship,
                                                 source_candidate_id=candidate))
        next(op for op in snapshot["git_operations"] if op["claim_id"] == claim)["ship_candidate_id"] = ship
        for stage, kind, subject, criterion in (
                ("unit-gate", "candidate", candidate, "AC-1"),
                ("integration-gate", "ship_candidate", ship, "AC-3")):
            job = next(j for j in snapshot["jobs"] if j["claim_id"] == claim and j["stage_id"] == stage)
            job.update(job_id=claim + stage, attempt=1, result_outcome="completed", terminal_exit=0,
                       input_manifest_json=json.dumps({"candidate_input": candidate,
                           "ship_candidate_input": ship if kind == "ship_candidate" else None}))
            snapshot["gate_evidence"].append(dict(claim_id=claim, producer_kind="gate",
                gate_identity="identity-" + stage, verdict="pass", accepted=1,
                criteria_json=json.dumps([criterion]), subject_kind=kind, subject_id=subject,
                origin_job_id=job["job_id"], origin_attempt=1))
    return snapshot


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
            (lambda s: next(c for c in s["claims"] if c["claim_id"] == workload.COVERAGE_ID)
             .update(closure_kind=None), "coverage 尚未達到 done closure"),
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
                                  "--question", "0", "--answer", "/claim/m5-t0/approve.json"),
                                 ("decide", "--claim", workload.COVERAGE_ID,
                                  "--question", "0", "--answer", "/claim/m5-t0/approve.json")])
        self.assertEqual(approved, {workload.COHORT_IDS[0], workload.COVERAGE_ID})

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

    def test_all_failed_gates_cannot_pass_closed_merged_snapshot(self):
        snapshot = positive_snapshot()
        for job in snapshot["jobs"]:
            if job["stage_id"] in ("unit-gate", "integration-gate"):
                job.update(result_outcome="failed", terminal_exit=1)
        with self.assertRaisesRegex(workload.WorkloadError, "unit-gate"):
            workload.assert_workload_complete(snapshot)

    def test_each_gate_requires_success_and_exact_accepted_pass_evidence(self):
        for claim in workload.COHORT_IDS:
            for stage in ("unit-gate", "integration-gate"):
                for key, value in (("result_outcome", "failed"), ("terminal_exit", 1),
                                   ("terminal_exit", None), ("terminal_collected", 0),
                                   ("input_manifest_json", "{}"), ("input_manifest_json", "invalid")):
                    snapshot = positive_snapshot()
                    job = next(j for j in snapshot["jobs"] if j["claim_id"] == claim and j["stage_id"] == stage)
                    job[key] = value
                    with self.subTest(claim=claim, stage=stage, key=key), self.assertRaisesRegex(workload.WorkloadError, stage):
                        workload.assert_successful_gates(snapshot)
                for key, value in (("accepted", 0), ("verdict", "fail"),
                                   ("origin_job_id", "other-job"), ("origin_attempt", 2),
                                   ("subject_id", "other-candidate"), ("subject_kind", "spec"),
                                   ("claim_id", "other-claim"), ("producer_kind", "reviewer"),
                                   ("gate_identity", None), ("criteria_json", "[]"),
                                   ("criteria_json", '"AC-1 AC-3"'), ("criteria_json", "invalid")):
                    snapshot = positive_snapshot()
                    row = next(e for e in snapshot["gate_evidence"] if e["claim_id"] == claim
                               and e["origin_job_id"] == claim + stage)
                    row[key] = value
                    with self.subTest(claim=claim, stage=stage, key=key), self.assertRaisesRegex(workload.WorkloadError, stage):
                        workload.assert_successful_gates(snapshot)

    def test_gate_pass_on_unmerged_candidate_or_ship_is_rejected(self):
        for stage, field, kind in (("unit-gate", "candidate_input", "candidate"),
                                    ("integration-gate", "ship_candidate_input", "ship_candidate")):
            snapshot = positive_snapshot()
            claim = workload.COHORT_IDS[0]
            job = next(j for j in snapshot["jobs"] if j["claim_id"] == claim and j["stage_id"] == stage)
            job["input_manifest_json"] = json.dumps({field: "other-subject"})
            row = next(e for e in snapshot["gate_evidence"] if e["origin_job_id"] == job["job_id"])
            row.update(subject_kind=kind, subject_id="other-subject")
            with self.subTest(stage=stage), self.assertRaisesRegex(workload.WorkloadError, stage):
                workload.assert_workload_complete(snapshot)

    def test_unit_and_integration_pass_must_describe_the_same_merged_ship(self):
        snapshot = positive_snapshot()
        claim = workload.COHORT_IDS[0]
        snapshot["ship_candidates"].append(dict(claim_id=claim, ship_candidate_id="other-ship",
                                                 source_candidate_id="other-candidate"))
        snapshot["git_operations"].append(dict(claim_id=claim, kind="merge", result_kind="succeeded",
                                                ship_candidate_id="other-ship"))
        job = next(j for j in snapshot["jobs"] if j["claim_id"] == claim and j["stage_id"] == "integration-gate")
        job["input_manifest_json"] = '{"ship_candidate_input":"other-ship"}'
        next(e for e in snapshot["gate_evidence"] if e["origin_job_id"] == job["job_id"])["subject_id"] = "other-ship"
        with self.assertRaisesRegex(workload.WorkloadError, "integration-gate"):
            workload.assert_workload_complete(snapshot)

    def test_closed_root_breaks_shared_active_contract(self):
        snapshot = positive_snapshot()
        snapshot["claims"][0]["closure_kind"] = "done"
        with self.assertRaisesRegex(workload.WorkloadError, "共同保持 active"):
            workload.assert_shared_active(snapshot)

    def test_parallel_window_requires_all_three_real_builders(self):
        snapshot = positive_snapshot(active=True)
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
                snapshot = positive_snapshot(active=True)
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
                snapshot = positive_snapshot(active=True)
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
                    snapshot = positive_snapshot()
                    snapshot["shadow"] = {"inputs": 1, "results": 1}
                    return snapshot
                return launch

            def release_harness(self):
                self.released = True

            def release_model_window(self):
                pass

        port = Port()
        with mock.patch.object(workload, "hold_parallel_window", return_value=launch), \
                mock.patch.object(workload, "hold_model_window", return_value={}), \
                mock.patch.object(workload, "assert_r20_complete"), \
                mock.patch.object(workload, "certify_model_window", return_value={}):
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
        self.assertEqual(configured["job_timeout_secs"]["reviewer"], 3600)
        self.assertIs(configured, config)

    def test_fake_vertex_uses_fresh_version_after_zero_budget_bootstrap(self):
        config = {"api_profiles": [{"profile": "anthropic", "models": []},
                                   {"profile": "google-vertex", "models": ["gemini-4-argon"],
                                    "budget_version": 1}],
                  "api_budget_limits": {"google-vertex": 0}}
        configured = adapter_module._configure_fake_runtime(config)
        vertex = next(p for p in configured["api_profiles"] if p["profile"] == "google-vertex")
        self.assertEqual(vertex["budget_version"], 2)
        self.assertEqual(configured["api_budget_limits"]["google-vertex"], 72000)

    def test_coverage_builder_commits_a_distinct_candidate_after_cohort_merges(self):
        scenario = harness.scenario("claude", "# Goal\nT0 coverage lane smoke claim\npersona: builder")
        self.assertIs(scenario["paid_call"], False)
        self.assertIs(scenario["claude_assistant_identity"], True)
        self.assertEqual(scenario["write_file"], "m5-t0-coverage-result.txt")
        self.assertEqual(scenario["git_actions"][0], ["add", "m5-t0-coverage-result.txt"])

    def test_host_git_dir_override_cannot_redirect_fixture_ref_updates(self):
        for checkout_branch in ("wt/m5-core/m5-t0-11", "wt/m5-core/m5-t0"):
            with self.subTest(checkout_branch=checkout_branch), tempfile.TemporaryDirectory() as temporary:
                root = Path(temporary)
                run_root = root / "thala-m5-t0-git-env"
                run_root.mkdir()
                home = run_root / "home"
                home.mkdir()
                minimal_env = {"PATH": os.environ.get("PATH", os.defpath), "HOME": str(home),
                               "LANG": os.environ.get("LANG", "C.UTF-8")}

                def git(repo, *args):
                    return subprocess.run(["git", "-C", str(repo), *args], env=minimal_env,
                                          stdout=subprocess.PIPE, stderr=subprocess.PIPE,
                                          check=True, text=True).stdout.strip()

                # Build the source history locally: neither the checkout's branch
                # nor any shared repository refs participate in this regression.
                source_repo = root / "source"
                source_repo.mkdir()
                git(source_repo, "init", "-b", checkout_branch)
                (source_repo / "fixture.txt").write_text("T0 Git environment isolation fixture\n")
                git(source_repo, "add", "fixture.txt")
                git(source_repo, "-c", "user.name=T0 fixture", "-c",
                    "user.email=fixture@example.invalid", "commit", "-m", "T0 fixture")
                rehearsal_branch = "wt/m5-core/m5-t0-rehearsal-git-env"
                git(source_repo, "branch", rehearsal_branch)
                source_tree = git(source_repo, "rev-parse", "HEAD^{tree}")
                source_refs = git(source_repo, "show-ref")
                external = root / "external.git"
                external.mkdir()
                git(external, "init", "--bare")
                git(external, "fetch", str(source_repo), "HEAD:refs/heads/m5-trial")
                before = git(external, "show-ref")
                runtime = SimpleNamespace(run_root=run_root, home=home, host_root=run_root / "host")
                adapter = adapter_module.RuntimeAdapter(runtime, thala_ctl="/unused")
                source_file = source_repo / "docker/tests/m5_t0_adapter.py"
                with mock.patch.object(adapter_module, "__file__", str(source_file)), \
                     mock.patch.dict(os.environ, {"GIT_DIR": str(external),
                                                  "GIT_WORK_TREE": str(root),
                                                  "THALA_T0_REHEARSAL_BRANCH": rehearsal_branch}):
                    bundle, base = adapter._fixture_repo_bundle(source_tree)
                self.assertTrue(bundle.is_file())
                self.assertEqual(base, git(source_repo, "rev-parse", "HEAD"))
                heads = git(run_root / "fixture-repo", "bundle", "list-heads", str(bundle))
                self.assertEqual({line.split()[1] for line in heads.splitlines()},
                                 {"HEAD", "refs/heads/m5-trial", "refs/heads/m5-inject"})
                self.assertEqual(git(external, "show-ref"), before)
                self.assertEqual(git(source_repo, "show-ref"), source_refs)
                self.assertEqual(git(source_repo, "branch", "--show-current"), checkout_branch)

    def test_coverage_authorization_and_plan_require_formal_candidate_ref(self):
        _, coverage = workload.claim_inputs()
        self.assertEqual(set(coverage["authorization"]["allowed_git_operations"]),
                         {"create_candidate_ref", "form_ship_candidate", "merge", "delete_branch"})
        self.assertEqual(coverage["authorization"]["api_fallback"], "allowed_after_subscriptions")
        self.assertIn({"harness": "pi", "model": "gemini-4-argon"},
                      coverage["authorization"]["allowed_agent_models"])
        with tempfile.TemporaryDirectory() as root:
            runtime = SimpleNamespace(host_root=Path(root), run_root=Path(root), name="thala-m5-t0-plan-test-runtime")
            adapter = adapter_module.RuntimeAdapter(runtime, thala_ctl="/unused")
            with mock.patch.object(adapter, "_docker"):
                adapter._install_workload_plans("a" * 64)
            plan = json.loads((Path(root) / "plans/m5-t0-coverage.json").read_text())
            self.assertEqual(set(plan["required_closing_operations"]),
                             {"create_candidate_ref", "delete_branch"})

    def test_model_window_requires_pi_sonnet_and_distinct_uid(self):
        jobs = [dict(job_id=str(i), attempt=1, uid=24000+i, state="launched", stage_id="review",
                     agent_harness=h, agent_model=m) for i, (h, m) in enumerate([
                     ("claude", "claude-haiku-5-5"), ("pi", "gemini-4-argon"),
                     ("claude", "claude-sonnet-5-5")])]
        self.assertEqual(len(workload.model_window_jobs({"jobs": jobs})), 3)
        gate = {**jobs[-1], "job_id": "unit-gate", "uid": 24300, "stage_id": "unit-gate"}
        self.assertEqual(len(workload.model_window_jobs({"jobs": jobs + [gate]})), 3)
        with self.assertRaisesRegex(workload.WorkloadError, "Sonnet"):
            workload.model_window_jobs({"jobs": jobs[:2]})
        jobs[-1]["uid"] = jobs[0]["uid"]
        with self.assertRaisesRegex(workload.WorkloadError, "UID"):
            workload.model_window_jobs({"jobs": jobs})

    def test_model_window_checks_terminal_job_attempt_uid_and_clock(self):
        job = dict(job_id="q-job", attempt=1, uid=24100, launched_unix=10, terminal_unix=30)
        window = {"start_unix": 15, "end_unix": 20, "jobs": [job.copy()]}
        self.assertEqual(workload.certify_model_window({"jobs": [job]}, window), window)
        for field, value in (("uid", 24200), ("attempt", 2), ("launched_unix", 16),
                             ("terminal_unix", 19), ("terminal_unix", None)):
            mutated = {**job, field: value}
            with self.subTest(field=field), self.assertRaisesRegex(workload.WorkloadError, "產品時間窗"):
                workload.certify_model_window({"jobs": [mutated]}, window)

    def test_pi_and_last_cohort_use_final_release_barrier(self):
        pi = harness.scenario("pi", "persona: reviewer")
        self.assertIs(pi["skill_usage_reported"], False)
        last = harness.scenario("claude", "T0 cohort claim 3\npersona: builder")
        sonnet = harness.scenario("claude", "T0 cohort claim 1\npersona: reviewer")
        for value in (pi, last, sonnet):
            self.assertEqual(value["wait_for_release_file"], "/claim/m5-t0/release-final")
            self.assertIs(value["paid_call"], False)

    def test_r20_oracle_requires_real_pi_hosts_and_converged_shadow(self):
        pi = dict(job_id="pi-job", attempt=1, claim_id=workload.COVERAGE_ID,
                  agent_harness="pi", agent_model="gemini-4-argon", state="terminal",
                  terminal_collected=1, result_outcome="completed", launched_unix=10)
        snapshot = {"jobs": [pi], "egress_resolutions": [
            dict(job_id="pi-job", attempt=1, hosts_json='["localhost"]')],
            "shadow": {"inputs": 2, "results": 2, "pending": 0}}
        workload.assert_r20_complete(snapshot)
        for key, value, message in (("egress_resolutions", [], "hosts"),
                                    ("shadow", {"inputs": 2, "results": 1, "pending": 1}, "尚未收斂"),
                                    ("jobs", [{**pi, "result_outcome": "failed"}], "pi argon")):
            with self.subTest(key=key), self.assertRaisesRegex(workload.WorkloadError, message):
                workload.assert_r20_complete({**snapshot, key: value})

    def test_fake_jev_runs_formal_unavailable_transport_without_echoing_stdin_key(self):
        spec = importlib.util.spec_from_file_location("fake_jev", HERE / "fixtures/m5-t0/fake_jev_curl.py")
        provider = importlib.util.module_from_spec(spec)
        spec.loader.exec_module(provider)
        args = ["curl", "--proxy", "http://127.0.0.1:39443", "--data-binary",
                "@/run/thala/judgment/test-1.json", "https://api.typesafe.ai/v1/systemone"]
        request = '{"model":"jev-latest","questions":{"size":{"type":"score"}}}'
        stream = SimpleNamespace(buffer=io.BytesIO(b"synthetic-key-not-for-output"))
        with mock.patch.object(provider.os, "getuid", return_value=23013), \
                mock.patch.object(provider.sys, "argv", args), \
                mock.patch.object(provider.sys, "stdin", stream), \
                mock.patch.object(provider.Path, "read_text", return_value=request), \
                contextlib.redirect_stdout(io.StringIO()) as output:
            self.assertEqual(provider.main(), 0)
        self.assertIn("- 0 503", output.getvalue())
        self.assertNotIn("synthetic-key-not-for-output", output.getvalue())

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
