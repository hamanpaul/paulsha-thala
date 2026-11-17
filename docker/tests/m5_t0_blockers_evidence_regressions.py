#!/usr/bin/env python3
"""T0-10: exact differential refusal, source isolation and same-run formal RC gates."""
import json
from pathlib import Path
import sqlite3
import subprocess
import tempfile
import unittest

import m5_t0_blockers_evidence as evidence
from m5_t0_blockers_core import BlockerError, FINAL_FILES


class EvidenceBlockerRegressions(unittest.TestCase):
    def setUp(self):
        self.tmp = tempfile.TemporaryDirectory(prefix="thala-m5-t0-10-")
        self.addCleanup(self.tmp.cleanup)
        self.out = Path(self.tmp.name)
        self.base = ["(r) last_build_rc_subset_not_passed"]

    def test_covers_each_i_to_v_and_explicit_companions(self):
        self.assertEqual({key[0] for key in evidence.EXPECTED}, set("ijklmnopqrstuv"))
        self.assertEqual(evidence.EXPECTED["j"], {"d", "j", "q", "s"})
        self.assertEqual(evidence.EXPECTED["k"], {"d", "k", "s"})
        self.assertEqual(evidence.EXPECTED["p"], {"o", "p"})
        self.assertEqual(evidence.EXPECTED["l-price"], {"f", "l"})
        self.assertEqual(evidence.EXPECTED["l-issues"], {"l", "u"})
        self.assertEqual(evidence.EXPECTED["s"], {"d", "s"})
        self.assertEqual(evidence.EXPECTED["v"], {"d", "v"})

    def test_exact_messages_for_every_case_reject_extra_removed_changed_and_duplicate(self):
        for key, expected in evidence.EXPECTED.items():
            baseline = [] if key.startswith("r") else self.base
            messages = [f"({letter}) fixture={key}" for letter in sorted(expected)]
            actual = baseline + messages
            with self.subTest(key=key):
                evidence.compare_case(key, baseline, actual, messages, self.out)
                bad = [actual + ["(a) unexpected"], actual + messages[:1],
                       actual[:-1] + [actual[-1] + " altered"]]
                if baseline:
                    bad.append(messages)
                for candidate in bad:
                    with self.assertRaises(BlockerError):
                        evidence.compare_case(key, baseline, candidate, messages, self.out)

    def test_companion_already_present_cannot_pass(self):
        with self.assertRaises(BlockerError):
            evidence.compare_case("p", self.base + ["(o) existing"],
                                  self.base + ["(o) existing", "(p) missing"],
                                  ["(o) existing", "(p) missing"], self.out)

    def test_all_four_artifacts_and_dangling_links_rejected(self):
        for name in FINAL_FILES:
            with self.subTest(name=name):
                path = self.out / name
                path.symlink_to("missing")
                with self.assertRaises(BlockerError):
                    evidence.compare_case("q-uid", self.base, self.base + ["(q) uid"],
                                          ["(q) uid"], self.out)
                path.unlink()

    def test_rc_cases_are_pending_without_a_successful_baseline(self):
        self.assertFalse(evidence.rc_ready(self.base, include_rc=False))
        with self.assertRaisesRegex(BlockerError, "T0-12"):
            evidence.rc_ready(self.base, include_rc=True)
        self.assertTrue(evidence.rc_ready([], include_rc=True))
        self.assertFalse(evidence.rc_ready([], include_rc=False))

    def test_unexpected_baseline_refused(self):
        for baseline in (["(c) dirty"], self.base + ["(f) unpriced"]):
            with self.subTest(baseline=baseline), self.assertRaises(BlockerError):
                evidence.rc_ready(baseline, include_rc=False)

    def test_snapshot_suite_requires_formal_success_before_any_rc_negative(self):
        import sys
        from types import SimpleNamespace
        from unittest import mock
        root = self.out / "thala-m5-t0-refused-baseline"
        out = root / "seed/evidence/docs/m5-exit"
        out.mkdir(parents=True)
        (out / "freeze.json").write_text(json.dumps({"regression_window_secs": 0}))
        baseline = SimpleNamespace(out=root / "baseline/evidence/docs/m5-exit",
            report=lambda: {"items": [{"outcome": "merged"}] * 3},
            finalize=lambda: subprocess.CompletedProcess([], 3, "", "REFUSED\n(r) last_build_rc_subset_not_passed\n"))
        with mock.patch.object(evidence, "validate_seed", return_value={"seed": "digest"}), \
             mock.patch.object(evidence, "EvidenceCase", return_value=baseline) as factory:
            with self.assertRaisesRegex(BlockerError, "T0-12"):
                evidence.snapshot_suite(root, sys.executable, include_rc=True)
        self.assertEqual(factory.call_count, 1)
        result = json.loads((root / "result.json").read_text())
        self.assertFalse(result["passed"])
        self.assertEqual(result["cases"], [])
        self.assertIn("T0-12", result["error"])

    def test_negative_sql_uses_foreign_keys_preserves_triggers_and_logs_inputs(self):
        root = self.out / "case"; root.mkdir()
        db = root / "state.db"
        with sqlite3.connect(db) as conn:
            conn.executescript("CREATE TABLE p(id PRIMARY KEY); CREATE TABLE c(id REFERENCES p(id));"
                               "CREATE TRIGGER c_keep BEFORE DELETE ON c BEGIN SELECT RAISE(ABORT,'keep'); END;")
        case = evidence.EvidenceCase.__new__(evidence.EvidenceCase)
        case.root = root; case.db = db
        with self.assertRaises(sqlite3.IntegrityError):
            case.negative_sql([("INSERT INTO c VALUES (?)", (1,))])
        self.assertIn("error", json.loads((root / "negative-sql.json").read_text()))
        with sqlite3.connect(db) as conn:
            self.assertEqual(conn.execute("SELECT count(*) FROM c").fetchone()[0], 0)
        with sqlite3.connect(db) as conn: conn.execute("INSERT INTO p VALUES (1)")
        case.negative_sql([("INSERT INTO c VALUES (?)", (1,))])
        saved = json.loads((root / "negative-sql.json").read_text())
        self.assertTrue(saved["negative_only"])
        self.assertEqual(saved["triggers_before"], saved["triggers_after"])
        self.assertEqual(saved["source"], evidence.SOURCE)

    def test_sandbox_defaults_are_package_specific_and_no_formal_window(self):
        args = evidence.parser().parse_args([])
        self.assertEqual(args.image, "thala-ci-test:t0-rehearsal-10")
        self.assertEqual(args.release_image, "thala-ci-release:t0-rehearsal-10")
        self.assertEqual(args.rehearsal_branch, "wt/m5-core/m5-t0-rehearsal-10")
        self.assertEqual(args.parallel_window_secs, 120)
        self.assertFalse(args.include_rc)

    def test_snapshot_namespace_does_not_collide_with_core_in_same_run(self):
        from types import SimpleNamespace
        from m5_t0_blockers_core import snapshot_root as core_root
        runtime = SimpleNamespace(run_id="same-run")
        self.assertNotEqual(evidence.snapshot_root(runtime), core_root(runtime))
        self.assertTrue(evidence.snapshot_root(runtime).endswith("-blockers-evidence"))

    def test_negative_sql_rejects_aliased_db_without_touching_target(self):
        root = self.out / "case"; root.mkdir()
        target = self.out / "other.db"
        with sqlite3.connect(target) as conn: conn.execute("CREATE TABLE t(x)")
        (root / "state.db").symlink_to(target)
        case = evidence.EvidenceCase.__new__(evidence.EvidenceCase)
        case.root = root; case.db = root / "state.db"
        with self.assertRaises(BlockerError):
            case.negative_sql([("INSERT INTO t VALUES (1)", ())])
        with sqlite3.connect(target) as conn:
            self.assertEqual(conn.execute("SELECT count(*) FROM t").fetchone()[0], 0)

    def test_product_draft_replaces_only_two_generated_summaries_and_retains_raw(self):
        root = self.out / "case"; (root / "egress").mkdir(parents=True)
        for relative in ("uid-recheck.json", "egress/summary.json"):
            (root / relative).write_text("old")
        raw = root / "egress/t0-raw.jsonl"; raw.write_text("source-marked-raw")
        case = evidence.EvidenceCase.__new__(evidence.EvidenceCase); case.out = root
        calls = []
        def cli(*args):
            self.assertFalse((root / "uid-recheck.json").exists())
            self.assertFalse((root / "egress/summary.json").exists())
            calls.append(args)
        case.cli = cli
        case.draft()
        self.assertEqual(calls, [("report", "--evidence-draft", "--out", str(root), "--host-egress", str(root / "egress"))])
        self.assertEqual(raw.read_text(), "source-marked-raw")

    def test_q_identity_mutations_leave_database_and_raw_evidence_unchanged(self):
        root = self.out / "case"; root.mkdir()
        (root / "freeze.json").write_text("{}")
        path = root / "uid-recheck.json"
        original = {"freeze": "fixed", "routes": [{"job": {"job": "real-job", "attempt": 2},
            "window_ms": [1000,2000], "before": {"uid": 40001}, "after": {"uid": 40001}}]}
        case = evidence.EvidenceCase.__new__(evidence.EvidenceCase); case.out = root
        for key in ("q-uid", "q-value", "q-window", "q-attempt"):
            path.write_text(json.dumps(original))
            self.assertEqual(case.inject(key), ["(q) F-ISO8 missing or inconsistent trial harness evidence"])
            if key == "q-uid": self.assertFalse(path.exists())
            else:
                changed = json.loads(path.read_text())
                self.assertNotEqual(changed, original)
                self.assertEqual(changed["freeze"], original["freeze"])

    def test_rc_mutation_uses_last_build_order_instead_of_filename_order(self):
        root = self.out / "case"; (root / "rc-subset").mkdir(parents=True)
        case = evidence.EvidenceCase.__new__(evidence.EvidenceCase)
        case.out = root; case.root = root
        case.report = lambda: {"build_cohorts": [{"build": "zzz-old"}, {"build": "aaa-new"}]}
        for build in ("zzz-old", "aaa-new"):
            (root / "rc-subset" / (build + ".json")).write_text(json.dumps({"build": build, "passed": True}))
        case.inject("r-false")
        self.assertTrue(json.loads((root / "rc-subset/zzz-old.json").read_text())["passed"])
        self.assertFalse(json.loads((root / "rc-subset/aaa-new.json").read_text())["passed"])

    def test_rc_mutation_requires_strict_passing_source_before_changing_it(self):
        root = self.out / "case"; (root / "rc-subset").mkdir(parents=True)
        case = evidence.EvidenceCase.__new__(evidence.EvidenceCase)
        case.out = root; case.root = root
        path = root / "rc-subset/abc.json"
        for value in ({"build": "abc", "passed": False}, {"build": "other", "passed": True},
                      {"build": "abc", "passed": True, "extra": 1}):
            original = json.dumps(value); path.write_text(original)
            with self.assertRaises(BlockerError): case.inject("r-missing")
            self.assertEqual(path.read_text(), original)

    def test_l_price_counts_real_cohort_usage_without_accepting_u(self):
        root = self.out / "case"; root.mkdir()
        (root / "freeze.json").write_text("{}")
        (root / "price-table.json").write_text(json.dumps({"revision": "baseline", "entries": [{"price": 9}]}))
        case = evidence.EvidenceCase.__new__(evidence.EvidenceCase)
        case.out = root; case.db = root / "state.db"
        case.report = lambda: {"items": [{"claims": ["root"], "child_claims": ["child"]}]}
        with sqlite3.connect(case.db) as conn:
            conn.executescript("CREATE TABLE jobs(job_id,attempt,claim_id); CREATE TABLE job_usage(job_id,attempt);"
                               "INSERT INTO jobs VALUES ('a',1,'root'),('b',1,'child'),('other',1,'lane');"
                               "INSERT INTO job_usage VALUES ('a',1),('b',1),('other',1);")
        messages = case.inject("l-price")
        self.assertEqual(messages, ["(f) unpriced_jobs=2", "(l) price_table_digest"])
        self.assertEqual(json.loads((root / "price-table.json").read_text())["entries"], [{"price": 9}])
        with self.assertRaises(BlockerError):
            evidence.compare_case("l-price", self.base, self.base + messages + ["(u) control samples missing"], messages, root)

    def test_l_issues_requires_u_but_no_unrelated_message(self):
        root = self.out / "case"; root.mkdir()
        for name in ("freeze.json", "issues.json"): (root / name).write_text("{}")
        case = evidence.EvidenceCase.__new__(evidence.EvidenceCase); case.out = root
        messages = case.inject("l-issues")
        self.assertEqual(messages, ["(l) issue_registry_digest", "(u) control samples missing"])
        evidence.compare_case("l-issues", self.base, self.base + messages, messages, root)
        with self.assertRaises(BlockerError):
            evidence.compare_case("l-issues", self.base, self.base + messages[:1], messages, root)

    def test_s_receipt_uses_valid_phantom_id_and_product_cli(self):
        root = self.out / "case"; root.mkdir(); (root / "freeze.json").write_text("{}")
        case = evidence.EvidenceCase.__new__(evidence.EvidenceCase); case.out = root
        calls = []; case.cli = lambda *args: calls.append(args)
        self.assertEqual(case.inject("s"), ["(d) witness_mismatches=1", "(s) OpsReceiptMismatch"])
        self.assertEqual(calls[0][:3], ("ops", "receipt", "--op"))
        self.assertRegex(calls[0][3], r"^[0-9]+-90010$")

    def test_retire_staging_requires_verified_export_before_deleting_only_registered_root(self):
        from types import SimpleNamespace
        from unittest import mock
        calls = []
        runtime = SimpleNamespace(run_id="reg", name="thala-m5-t0-reg-runtime")
        adapter = SimpleNamespace(runtime=runtime, _docker=lambda *a, **k: calls.append((a,k)))
        root = evidence.snapshot_root(runtime)
        result = {"seed_sha256": {"state.db": "expected"}}
        with mock.patch.object(evidence, "validate_seed", return_value=result["seed_sha256"]):
            evidence.retire_exported_staging(adapter, root, self.out, result)
        self.assertTrue(result["case_copies_removed_after_export"])
        self.assertEqual(len(calls), 1)
        self.assertEqual(calls[0][0][-1], root)
        self.assertIn(runtime.name, calls[0][0])
        self.assertIn("safe_root", calls[0][0][-2])

    def test_retire_staging_never_deletes_on_foreign_root_or_incomplete_export(self):
        from types import SimpleNamespace
        from unittest import mock
        calls = []
        adapter = SimpleNamespace(runtime=SimpleNamespace(run_id="reg"), _docker=lambda *a, **k: calls.append(a))
        with mock.patch.object(evidence, "validate_seed", return_value={"wrong": "digest"}):
            for root in ("/claim/foreign", evidence.snapshot_root(adapter.runtime)):
                with self.assertRaises(BlockerError):
                    evidence.retire_exported_staging(adapter, root, self.out, {"seed_sha256": {"expected": "digest"}})
        self.assertEqual(calls, [])

    def test_retire_real_contents_keeps_top_directory_under_unwritable_parent(self):
        import os
        import sys
        from types import SimpleNamespace
        from unittest import mock
        parent = self.out / "parent"; parent.mkdir()
        root = parent / "thala-m5-t0-retire"; root.mkdir()
        (root / "seed").mkdir(); (root / "seed/state.db").write_text("retained in export")
        (root / "dangling").symlink_to("absent")
        def execute(*args, **kwargs):
            return subprocess.run([sys.executable, "-c", args[-2], args[-1]], check=True,
                env=dict(os.environ, PYTHONPATH=str(evidence.HERE)))
        adapter = SimpleNamespace(runtime=SimpleNamespace(name="thala-m5-t0-reg-runtime"), _docker=execute)
        parent.chmod(0o555)
        try:
            with mock.patch.object(evidence, "snapshot_root", return_value=str(root)), \
                 mock.patch.object(evidence, "validate_seed", return_value={"seal": "ok"}):
                evidence.retire_exported_staging(adapter, str(root), self.out, {"seed_sha256": {"seal": "ok"}})
            self.assertTrue(root.is_dir())
            self.assertEqual(list(root.iterdir()), [])
            self.assertEqual(parent.stat().st_mode & 0o777, 0o555)
        finally:
            parent.chmod(0o755)

    def test_no_rc_pass_record_is_manufactured(self):
        root = self.out / "case"; root.mkdir()
        case = evidence.EvidenceCase.__new__(evidence.EvidenceCase)
        case.out = root; case.root = root
        for key in ("r-missing", "r-build", "r-false", "r-extra"):
            rc = root / "rc-subset"; rc.mkdir(exist_ok=True)
            path = rc / "abc.json"
            path.write_text(json.dumps({"build": "abc", "passed": True}))
            case.inject(key)
            if key == "r-missing": self.assertFalse(path.exists())
            else:
                value = json.loads(path.read_text())
                self.assertNotEqual(value, {"build": "abc", "passed": True})
                path.unlink()


class UnifiedEntryRegressions(unittest.TestCase):
    def setUp(self):
        from types import SimpleNamespace
        from unittest import mock
        import m5_t0_evidence
        import m5_t0_report
        self.tmp = tempfile.TemporaryDirectory(prefix="thala-m5-t0-10-entry-")
        self.addCleanup(self.tmp.cleanup)
        self.calls = []
        runtime = SimpleNamespace(run_id="entry", name="thala-m5-t0-entry-runtime",
                                  run_root=Path(self.tmp.name))
        self.adapter = SimpleNamespace(runtime=runtime,
            _docker=lambda *a, **k: self.calls.append((a, k)))
        self.baseline = {"snapshot_root": m5_t0_report.snapshot_root(runtime)}
        self.guard = mock.patch.object(m5_t0_evidence, "require_run").start()
        self.prepare = mock.patch.object(evidence, "prepare_snapshot_root", return_value="registered-root").start()
        self.positive = mock.patch.object(m5_t0_report, "complete_positive_baseline", return_value=self.baseline).start()
        self.suite = mock.patch.object(evidence, "run_snapshot_suite", return_value={
            "passed": True, "full_i_to_v_acceptance": True}).start()
        self.addCleanup(mock.patch.stopall)

    def test_entry_generates_same_run_formal_baseline_and_enables_all_r_cases(self):
        result = evidence.run_blockers_evidence(self.adapter, release_image="ci-release-id")
        self.guard.assert_called_once_with(self.adapter)
        self.positive.assert_called_once_with(self.adapter, release_image="ci-release-id")
        self.suite.assert_called_once_with(self.adapter, include_rc=True)
        self.assertTrue(result["passed"])
        self.assertEqual(result["positive_baseline"], self.baseline)
        script_call = self.calls[-1][0]
        self.assertEqual(script_call[-2:], (self.baseline["snapshot_root"], "registered-root"))
        self.assertIn("validate_seed(source/'seed')", script_call[-3])
        self.assertIn("no_final_files(source/'seed/evidence/docs/m5-exit')", script_call[-3])

    def test_entry_reuses_t0_12_baseline_without_rerunning_formal_rc(self):
        result = evidence.run_blockers_evidence(self.adapter, positive_baseline=self.baseline)
        self.positive.assert_not_called()
        self.suite.assert_called_once_with(self.adapter, include_rc=True)
        self.assertTrue(result["passed"])

    def test_missing_conflicting_or_foreign_baselines_refused_before_staging(self):
        for kwargs in ({}, {"positive_baseline": self.baseline, "release_image": "img"},
                       {"positive_baseline": {"snapshot_root": "/claim/another-run"}}):
            with self.subTest(kwargs=kwargs), self.assertRaises(BlockerError):
                evidence.run_blockers_evidence(self.adapter, **kwargs)
        self.prepare.assert_not_called()
        self.suite.assert_not_called()
        self.assertEqual(self.calls, [])

    def test_formal_baseline_failure_never_runs_counterexamples(self):
        self.positive.side_effect = RuntimeError("formal RC failed")
        with self.assertRaisesRegex(RuntimeError, "formal RC failed"):
            evidence.run_blockers_evidence(self.adapter, release_image="img")
        self.prepare.assert_not_called()
        self.suite.assert_not_called()

    def test_partial_suite_cannot_be_reported_as_complete(self):
        self.suite.return_value = {"passed": True, "full_i_to_v_acceptance": False}
        result = evidence.run_blockers_evidence(self.adapter, positive_baseline=self.baseline)
        self.assertFalse(result["passed"])


class LiveRunFinalizationRegressions(unittest.TestCase):
    """R11：live_run 收尾只在 create() 成功後保存現場；保存失敗必須保留 volume 並判 FAIL。"""

    def _run(self, *, create_error=None, setup_error=None, evidence_errors=()):
        import sys, types
        from unittest import mock
        import m5_t0_blockers_evidence as core
        temp = tempfile.TemporaryDirectory(); self.addCleanup(temp.cleanup)
        tmp = Path(temp.name); run_root = tmp / "run-root"
        events = []

        class FakeRuntime:
            def __init__(self, *args, **kwargs):
                self.run_root = run_root; self.name = "thala-m5-t0-reg-runtime"
                self.image_id = "sha256:x"; self.source_tree = "t"; self.preserve_volumes_on_cleanup = False
            def create(self):
                if create_error: raise create_error
                run_root.mkdir(parents=True); events.append("create")
            def _save_failure_evidence(self):
                events.append("save_evidence"); return list(evidence_errors)
            def cleanup(self):
                events.append(("cleanup", self.preserve_volumes_on_cleanup)); return []

        class FakeAdapter:
            def __init__(self, *args, **kwargs): pass
            def install_harness_scenario(self):
                if setup_error: raise setup_error

        saved = []
        fake_runtime = types.SimpleNamespace(Runtime=FakeRuntime)
        fake_adapter = types.SimpleNamespace(RuntimeAdapter=FakeAdapter)
        fake_workload = types.SimpleNamespace(run_workload=lambda *a, **k: None)
        fake_upgrade = types.SimpleNamespace(T0_RC_FIXTURES=["F-SEC2", "m5_wp18_probe_sampler_smoke"])
        fake_evidence = types.SimpleNamespace(configure_fixture_owner=lambda a: None,
                                              finalize_evidence=lambda *a, **k: None)
        args = types.SimpleNamespace(run_id="reg", image="img", source_tree=None,
                                     rehearsal_branch=None, parallel_window_secs=10)
        with mock.patch.dict(sys.modules, {"m5_t0_runtime": fake_runtime, "m5_t0_adapter": fake_adapter,
                                           "m5_t0_workload": fake_workload, "m5_t0_evidence": fake_evidence,
                                           "m5_t0_upgrade": fake_upgrade}), \
             mock.patch.object(core, "HERE", tmp / "docker" / "tests" / "x.py"), \
             mock.patch.object(core, "save", lambda path, value: saved.append(Path(path))):
            result = core.live_run(args)
        return result, events, saved, run_root

    def test_create_refused_never_writes_evidence_into_run_root(self):
        result, events, saved, run_root = self._run(create_error=RuntimeError("isolation refused"))
        self.assertNotIn("save_evidence", events)
        self.assertFalse(any(path.is_relative_to(run_root) for path in saved), saved)
        self.assertFalse(result["passed"])

    def test_evidence_save_failure_preserves_volumes_and_fails(self):
        result, events, saved, run_root = self._run(setup_error=RuntimeError("setup boom"),
                                                    evidence_errors=["state snapshot failed"])
        self.assertIn("save_evidence", events)
        self.assertIn(("cleanup", True), events)
        self.assertFalse(result["passed"])


if __name__ == "__main__":
    unittest.main()
