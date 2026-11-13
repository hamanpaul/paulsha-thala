#!/usr/bin/env python3
"""Raw CLI and real Git regressions for T0-08 review findings."""
from __future__ import annotations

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

sys.path.insert(0, str(Path(__file__).resolve().parent))
import m5_t0_adapter as adapter_module
import m5_t0_workload_acceptance as acceptance

DEFAULT_BRANCH = "wt/m5-core/m5-t0-rehearsal-base"
PACKAGE_BRANCH = "wt/m5-core/m5-t0-rehearsal-08"


class AcceptanceOwnershipRegressions(unittest.TestCase):
    def test_duplicate_run_id_preserves_every_existing_file_with_formal_argv(self):
        for window in (1, 1800):
            with self.subTest(window=window), tempfile.TemporaryDirectory() as temporary:
                root = Path(temporary)
                run_root = root / "thala-m5-t0-review-duplicate"
                (run_root / "host").mkdir(parents=True)
                (run_root / "failure-evidence").mkdir()
                for relative, data in (
                        ("acceptance.json", b'{"status":"passed","prior_run":true}\n'),
                        ("acceptance.log", b"prior immutable log\n"),
                        ("host/input.json", b'{"input":"original"}\n'),
                        ("failure-evidence/run.json", b'{"owner":"prior"}\n')):
                    (run_root / relative).write_bytes(data)

                def snapshot():
                    return {str(path.relative_to(run_root)): (
                        path.stat().st_mode, path.stat().st_mtime_ns,
                        path.read_bytes() if path.is_file() else None)
                        for path in [run_root, *run_root.rglob("*")]}

                before = snapshot()
                # Use the real parser and Runtime.create rejection, without Docker.
                argv = [str(acceptance.HERE / "m5_t0_workload_acceptance.py"),
                        "--run-id", "review-duplicate", "--temp-root", str(root),
                        "--parallel-window-secs", str(window)]
                result_path = root / "output" / "acceptance.json"
                with mock.patch.object(sys, "argv", argv), \
                        mock.patch.object(acceptance, "RESULT", result_path), \
                        mock.patch.object(acceptance, "PROGRESS", root / "progress.md"), \
                        contextlib.redirect_stdout(io.StringIO()):
                    self.assertEqual(acceptance.main(), 1)
                self.assertEqual(snapshot(), before)
                output = result_path.with_name("smoke.json") if window == 1 else result_path
                result = json.loads(output.read_text())
                self.assertEqual(result["failure"]["type"], "IsolationError")
                self.assertIn("已存在", result["failure"]["message"])
                self.assertNotIn("failure_evidence", result)
                self.assertNotIn("run_result", result)


class RehearsalBranchRegressions(unittest.TestCase):
    def setUp(self):
        self.temporary = tempfile.TemporaryDirectory()
        self.addCleanup(self.temporary.cleanup)
        self.root = Path(self.temporary.name)
        self.source = self.root / "source"
        self.source.mkdir()
        self.home = self.root / "home"
        self.home.mkdir()
        self.env = {"PATH": os.environ.get("PATH", os.defpath), "HOME": str(self.home),
                    "LANG": "C.UTF-8", "GIT_CONFIG_NOSYSTEM": "1"}
        self.git("init", "-b", "main")
        self.commit("initial")
        self.initial_tree = self.git("rev-parse", "HEAD^{tree}")
        self.git("checkout", "-b", DEFAULT_BRANCH)
        self.default_commit = self.commit("shared gates")
        self.default_tree = self.git("rev-parse", "HEAD^{tree}")
        self.git("checkout", "-b", PACKAGE_BRANCH, "main")
        self.package_commit = self.commit("package gates")
        self.package_tree = self.git("rev-parse", "HEAD^{tree}")
        self.refs_before = self.git("show-ref")
        self.run_root = self.root / "thala-m5-t0-review-branch"
        self.run_root.mkdir()
        runtime = SimpleNamespace(run_root=self.run_root, home=self.home,
                                  host_root=self.run_root / "host")
        self.adapter = adapter_module.RuntimeAdapter(runtime, thala_ctl="/unused")

    def git(self, *args):
        return subprocess.run(["git", "-C", str(self.source), *args], env=self.env,
                              check=True, capture_output=True, text=True).stdout.strip()

    def commit(self, content):
        (self.source / "gates.txt").write_text(content + "\n")
        self.git("add", "gates.txt")
        self.git("-c", "user.name=T0 fixture", "-c", "user.email=t0@example.invalid",
                 "commit", "-m", content)
        return self.git("rev-parse", "HEAD")

    def bundle(self, tree, branch=None):
        env = dict(self.env)
        if branch is not None:
            env["THALA_T0_REHEARSAL_BRANCH"] = branch
        with mock.patch.dict(os.environ, env, clear=True), \
                mock.patch.object(adapter_module, "__file__",
                                  str(self.source / "docker/tests/m5_t0_adapter.py")):
            return self.adapter._fixture_repo_bundle(tree)

    def assert_refs_unchanged(self):
        self.assertEqual(self.git("show-ref"), self.refs_before)

    def test_package_rehearsal_branch_imports_real_bundle_without_changing_shared_ref(self):
        self.git("checkout", DEFAULT_BRANCH)
        bundle, base = self.bundle(self.package_tree, PACKAGE_BRANCH)
        self.assertEqual(base, self.package_commit)
        heads = self.git("bundle", "list-heads", str(bundle))
        self.assertIn(f"{base} refs/heads/m5-trial", heads)
        self.assertIn(f"{base} refs/heads/m5-inject", heads)
        self.assert_refs_unchanged()

    def test_unset_rehearsal_branch_uses_shared_default_with_package_head_present(self):
        bundle, base = self.bundle(self.default_tree)
        self.assertTrue(bundle.is_file())
        self.assertEqual(base, self.default_commit)
        self.assert_refs_unchanged()

    def test_image_tree_in_head_but_outside_selected_branch_history_is_refused(self):
        with self.assertRaisesRegex(adapter_module.AdapterError, "分支歷史不包含 image source tree"):
            self.bundle(self.package_tree, DEFAULT_BRANCH)
        self.assert_refs_unchanged()

    def test_missing_selected_branch_cannot_fall_back_to_head_or_shared_ref(self):
        with self.assertRaisesRegex(adapter_module.AdapterError, "無法匯入指定 rehearsal 分支"):
            self.bundle(self.package_tree, "wt/m5-core/m5-t0-rehearsal-missing")
        self.assert_refs_unchanged()

    def test_image_tree_in_selected_branch_ancestor_is_accepted(self):
        bundle, base = self.bundle(self.initial_tree, PACKAGE_BRANCH)
        self.assertTrue(bundle.is_file())
        self.assertEqual(base, self.git("rev-parse", "main"))
        self.assert_refs_unchanged()


if __name__ == "__main__":
    unittest.main()
