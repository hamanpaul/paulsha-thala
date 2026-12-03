#!/usr/bin/env python3
"""R23 exact-delta and snapshot safety regressions; live CLI coverage is the driver."""
from pathlib import Path
import subprocess
import tempfile
import unittest

from m5_t0_blockers_core import (BlockerError, EXPECTED, FINAL_FILES, compare_case,
                                 no_final_files, parse_refusal, safe_root, validate_seed, run_snapshot_suite, prepare_snapshot_root)


class BlockerRegressions(unittest.TestCase):
    def test_snapshot_directory_ownership_changes_only_the_new_run_child(self):
        from types import SimpleNamespace
        from unittest.mock import Mock, call
        runtime = SimpleNamespace(run_id="archive-test", name="thala-m5-t0-archive-test-runtime")
        adapter = SimpleNamespace(runtime=runtime, _docker=Mock())
        root = prepare_snapshot_root(adapter)
        self.assertEqual(root, "/claim/m5-t0/thala-m5-t0-archive-test-blockers")
        self.assertEqual(adapter._docker.call_args_list, [
            call("exec", "--user", "0", runtime.name, "mkdir", root),
            call("exec", "--user", "0", runtime.name, "chown", "thala-core:thala-core", root)])
        adapter._docker.reset_mock(side_effect=True)
        adapter._docker.side_effect = RuntimeError("already exists")
        with self.assertRaisesRegex(RuntimeError, "already exists"):
            prepare_snapshot_root(adapter)
        self.assertEqual(adapter._docker.call_count, 1)

    def test_snapshot_suite_failure_preserves_archive_result_and_original_error(self):
        import io
        import json
        import tarfile
        from types import SimpleNamespace
        from unittest.mock import Mock
        result = {"passed": False, "error": "original baseline failure", "cases": []}
        data = json.dumps(result).encode()
        buffer = io.BytesIO()
        with tarfile.open(fileobj=buffer, mode="w:gz") as archive:
            entry = tarfile.TarInfo("result.json")
            entry.size = len(data)
            archive.addfile(entry, io.BytesIO(data))
        runtime = SimpleNamespace(run_id="archive-test", name="thala-m5-t0-archive-test-runtime",
                                  run_root=self.out)
        adapter = SimpleNamespace(runtime=runtime, _docker=Mock(side_effect=[
            RuntimeError("suite execution failed"), buffer.getvalue()]))
        actual = run_snapshot_suite(adapter)
        self.assertEqual(actual["error"], "original baseline failure")
        self.assertIn("suite execution failed", actual["execution_error"])
        self.assertFalse(actual["passed"])
        self.assertEqual(json.loads((self.out / "blockers/result.json").read_text()), result)
        self.assertEqual((self.out / "blockers.tar.gz").read_bytes(), buffer.getvalue())

    def test_snapshot_archive_failure_is_not_success(self):
        from types import SimpleNamespace
        from unittest.mock import Mock
        adapter = SimpleNamespace(runtime=SimpleNamespace(run_id="archive-test",
            name="thala-m5-t0-archive-test-runtime", run_root=self.out),
            _docker=Mock(side_effect=[b"", RuntimeError("archive unavailable")]))
        with self.assertRaisesRegex(RuntimeError, "archive unavailable"):
            run_snapshot_suite(adapter)

    def test_r27_freeze_maps_only_evidence_commands_and_preserves_approvals(self):
        import json
        freeze = json.loads((Path(__file__).parent / "fixtures/m5-t0/freeze-template.json").read_text())
        rows = freeze["command_map"]
        self.assertEqual([row for row in rows if row["command"] == "exec report"],
                         [{"command": "exec report", "flag_names": [flag], "kinds": []}
                          for flag in ("--cohort", "--finalize", "--evidence-draft")])
        self.assertIn({"command": "exec trial parallel-window", "flag_names": [], "kinds": []}, rows)
        self.assertFalse(any(row["command"] in {"exec decide", "t0-unclassified"} for row in rows))

    def setUp(self):
        self.temp = tempfile.TemporaryDirectory(prefix="thala-m5-t0-core-")
        self.addCleanup(self.temp.cleanup)
        self.out = Path(self.temp.name)
        self.base = ["(r) last_build_rc_subset_not_passed"]

    def test_r23_open_and_unobserved_require_both_messages(self):
        messages = ["(a) open_items=1", "(g) regression_unobserved=1"]
        for target in ("a", "g"):
            with self.subTest(target=target):
                self.assertTrue(compare_case(target, self.base, self.base + messages,
                                             messages, self.out)["passed"])
                with self.assertRaises(BlockerError):
                    compare_case(target, self.base, self.base + messages[:1], messages, self.out)

    def test_each_core_target_has_explicit_exact_expected_set(self):
        self.assertEqual(EXPECTED, {"a": {"a", "g"}, "b": {"b"}, "c": {"c"},
                         "d": {"d"}, "e": {"e"}, "f": {"f", "l"}, "g": {"a", "g"}, "h": {"h"}})

    def test_price_missing_requires_f_and_l_without_allowing_u(self):
        messages = ["(f) unpriced_jobs=12", "(l) price_table_digest"]
        compare_case("f", self.base, self.base + messages, messages, self.out)
        with self.assertRaises(BlockerError):
            compare_case("f", self.base, self.base + messages + ["(u) control samples missing"], messages, self.out)

    def test_target_already_in_baseline_cannot_pass(self):
        with self.assertRaises(BlockerError):
            compare_case("e", ["(e) FreezeDrift"], ["(e) FreezeDrift"], ["(e) FreezeDrift"], self.out)

    def test_companion_already_in_baseline_cannot_pass(self):
        with self.assertRaises(BlockerError):
            compare_case("a", ["(g) regression_unobserved=1"],
                         ["(a) open_items=1", "(g) regression_unobserved=1"],
                         ["(a) open_items=1", "(g) regression_unobserved=1"], self.out)

    def test_removed_baseline_blocker_rejected_even_when_delta_matches(self):
        with self.assertRaises(BlockerError):
            compare_case("e", self.base, ["(e) FreezeDrift"], ["(e) FreezeDrift"], self.out)

    def test_changed_baseline_message_rejected_even_when_letters_match(self):
        with self.assertRaises(BlockerError):
            compare_case("e", self.base, ["(r) different", "(e) FreezeDrift"], ["(e) FreezeDrift"], self.out)

    def test_wrong_target_count_rejected_even_when_letter_matches(self):
        with self.assertRaises(BlockerError):
            compare_case("d", self.base, self.base + ["(d) witness_mismatches=2"],
                         ["(d) witness_mismatches=1"], self.out)

    def test_duplicate_message_rejected(self):
        with self.assertRaises(BlockerError):
            compare_case("e", self.base, self.base + ["(e) FreezeDrift"] * 2, ["(e) FreezeDrift"], self.out)

    def test_all_four_outputs_individually_rejected_including_dangling_symlink(self):
        for name in FINAL_FILES:
            with self.subTest(name=name):
                path = self.out / name
                path.symlink_to("missing-artifact")
                with self.assertRaises(BlockerError):
                    no_final_files(self.out)
                path.unlink()

    def test_only_product_refused_exit_three_is_accepted(self):
        for code, text in [(0, "REFUSED\n(e) FreezeDrift"), (4, "REFUSED\n(e) FreezeDrift"),
                           (3, "(e) FreezeDrift"), (3, "REFUSED: no freeze"),
                           (3, "REFUSED\n(e) FreezeDrift\n(e) FreezeDrift")]:
            with self.subTest(code=code, text=text), self.assertRaises(BlockerError):
                parse_refusal(subprocess.CompletedProcess([], code, "", text))
        self.assertEqual(parse_refusal(subprocess.CompletedProcess([], 3, "", "thala: REFUSED\n(e) FreezeDrift\n")),
                         ["(e) FreezeDrift"])

    def test_snapshot_root_rejects_aliases_and_protected_ancestry(self):
        self.assertEqual(safe_root(self.out), self.out)
        alias = self.out / "thala-m5-t0-alias"
        alias.symlink_to(self.out, target_is_directory=True)
        for path in (alias, self.out / "thala-host/thala-m5-t0-child", self.out / "other"):
            with self.subTest(path=path), self.assertRaises(BlockerError):
                safe_root(path)

    def test_missing_or_aliased_seed_rejected_before_case_copy(self):
        seed = self.out / "seed"
        seed.symlink_to(self.out, target_is_directory=True)
        with self.assertRaises(BlockerError):
            validate_seed(seed)
        seed.unlink()
        seed.mkdir()
        with self.assertRaises(BlockerError):
            validate_seed(seed)

    def test_adapter_rehearsal_branch_is_explicit_and_restricted(self):
        from types import SimpleNamespace
        from m5_t0_adapter import RuntimeAdapter, AdapterError
        runtime = SimpleNamespace(run_root=self.out, host_root=self.out / "host")
        adapter = RuntimeAdapter(runtime, thala_ctl="/bin/true",
                                 rehearsal_branch="wt/m5-core/m5-t0-rehearsal-09")
        self.assertEqual(adapter.rehearsal_branch, "wt/m5-core/m5-t0-rehearsal-09")
        for branch in ("main", "feature/m5-core", "wt/m5-core/m5-t0-rehearsal-base-../main"):
            with self.subTest(branch=branch), self.assertRaises(AdapterError):
                RuntimeAdapter(runtime, thala_ctl="/bin/true", rehearsal_branch=branch)

    def test_rehearsal_tag_and_branch_refuse_unsafe_values_before_git_mutation(self):
        import os
        script = Path(__file__).with_name("m5_t0_rehearsal_base.sh")
        for variable, value in (("THALA_T0_IMAGE_TAG", "production:latest"),
                                ("THALA_T0_REHEARSAL_BRANCH", "main")):
            env = dict(os.environ, **{variable: value})
            result = subprocess.run(["bash", str(script)], env=env, capture_output=True, text=True)
            self.assertEqual(result.returncode, 2, result.stderr)



class LiveRunFinalizationRegressions(unittest.TestCase):
    """R11：live_run 收尾只在 create() 成功後保存現場；保存失敗必須保留 volume 並判 FAIL。"""

    def _run(self, *, create_error=None, setup_error=None, evidence_errors=()):
        import sys, types
        from unittest import mock
        import m5_t0_blockers_core as core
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
        fake_evidence = types.SimpleNamespace(configure_fixture_owner=lambda a: None,
                                              finalize_evidence=lambda *a, **k: None)
        args = types.SimpleNamespace(run_id="reg", image="img", source_tree=None,
                                     rehearsal_branch=None, parallel_window_secs=10)
        with mock.patch.dict(sys.modules, {"m5_t0_runtime": fake_runtime, "m5_t0_adapter": fake_adapter,
                                           "m5_t0_workload": fake_workload, "m5_t0_evidence": fake_evidence}), \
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
