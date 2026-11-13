#!/usr/bin/env python3
"""Host-only regressions for the T0 fixture-backed GitHub CLI."""

import json
import importlib.util
import os
from pathlib import Path
import subprocess
import tempfile
import unittest
from unittest import mock


ROOT = Path(__file__).resolve().parents[2]
FAKE_GH = ROOT / "docker/tests/fixtures/m5-t0/fake_gh.py"
FIXTURE = ROOT / "docker/tests/fixtures/m5-t0/gh-fixture.json"
REPOSITORY = "m5-t0/fixture"


class FakeGhRegressionTests(unittest.TestCase):
    def setUp(self):
        self.tmp = tempfile.TemporaryDirectory(prefix="m5-t0-fake-gh-")
        self.addCleanup(self.tmp.cleanup)
        self.run_id = "regression-01"
        self.scope = Path(self.tmp.name) / f"thala-m5-t0-{self.run_id}"
        self.scope.mkdir()
        self.log = self.scope / "calls.jsonl"
        self.bin = Path(self.tmp.name) / "bin"
        self.bin.mkdir()
        (self.bin / "gh").symlink_to(FAKE_GH)
        (self.bin / "gh-fixture.json").write_bytes(FIXTURE.read_bytes())
        self.env = {
            "PATH": os.pathsep.join((str(self.bin), os.environ.get("PATH", ""))),
            "THALA_FAKE_GH_LOG": str(self.log),
            "THALA_FAKE_GH_SCENARIO": f"m5-t0:{self.run_id}",
            "GH_TOKEN": "fixture-token-only",
        }

    def run_gh(self, *args, token=True):
        env = self.env.copy()
        if not token:
            env.pop("GH_TOKEN")
        return subprocess.run(
            ["gh", *args],
            check=False,
            capture_output=True,
            text=True,
            env=env,
        )

    def calls(self):
        return [json.loads(line) for line in self.log.read_text().splitlines()]

    def test_cohort_and_control_lists_are_fixture_backed(self):
        cohort = self.run_gh(
            "issue", "list", "--repo", REPOSITORY, "--label", "m5-cohort",
            "--state", "open", "--limit", "100", "--json", "number",
        )
        control = self.run_gh(
            "issue", "list", "--repo", REPOSITORY, "--label", "m5-control",
            "--state", "all", "--limit", "100", "--json", "number",
        )
        self.assertEqual(cohort.returncode, 0, cohort.stderr)
        self.assertEqual(json.loads(cohort.stdout), [{"number": 701}, {"number": 702}, {"number": 703}])
        self.assertEqual(control.returncode, 0, control.stderr)
        self.assertEqual(json.loads(control.stdout), [{"number": 801}])
        self.assertEqual([row["accepted"] for row in self.calls()], [True, True])

    def test_issue_get_returns_headers_and_fixture_body(self):
        result = self.run_gh("api", "-i", f"repos/{REPOSITORY}/issues/701")
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertTrue(result.stdout.startswith("HTTP/1.1 200 OK\n"))
        body = result.stdout.split("\n\n", 1)[1]
        self.assertEqual(json.loads(body)["number"], 701)
        self.assertTrue(self.calls()[0]["accepted"])

    def test_formal_worker_include_argv_returns_parser_complete_issue(self):
        # GhCli uses env_clear and forwards this exact test-support allowlist.
        formal_env = {
            key: self.env[key]
            for key in ("PATH", "GH_TOKEN", "THALA_FAKE_GH_SCENARIO", "THALA_FAKE_GH_LOG")
        }
        result = subprocess.run(
            ["gh", "api", "--include", f"repos/{REPOSITORY}/issues/701"],
            check=False, capture_output=True, text=True, env=formal_env,
        )
        self.assertEqual(result.returncode, 0, result.stderr)
        body = result.stdout.split("\n\n", 1)[1]
        issue = json.loads(body)
        self.assertEqual(issue["repository_url"], f"https://api.github.com/repos/{REPOSITORY}")
        self.assertEqual(issue["created_at"], "2026-01-02T03:04:05Z")
        self.assertEqual(issue["user"]["login"], "m5-t0-fixture")
        self.assertEqual(self.calls()[0]["argv"], ["api", "--include", f"repos/{REPOSITORY}/issues/701"])
        self.assertTrue(self.calls()[0]["accepted"])

    def test_commit_tip_supports_host_jq_shape(self):
        result = self.run_gh(
            "api", f"repos/{REPOSITORY}/commits/m5-trial", "--jq", ".sha"
        )
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(result.stdout.strip(), "0123456789abcdef0123456789abcdef01234567")

    def test_unknown_request_is_rejected_and_logged_without_environment(self):
        result = self.run_gh("issue", "create", "--repo", REPOSITORY)
        self.assertEqual(result.returncode, 70)
        self.assertEqual(len(self.calls()), 1)
        self.assertFalse(self.calls()[0]["accepted"])
        self.assertNotIn("fixture-token-only", self.log.read_text())
        self.assertNotIn("GH_TOKEN", self.log.read_text())

    def test_wrong_repository_and_missing_token_fail_closed(self):
        wrong_repo = self.run_gh(
            "issue", "list", "--repo", "example/other", "--label", "m5-cohort",
            "--state", "open", "--limit", "100", "--json", "number",
        )
        no_token = self.run_gh("api", "-i", f"repos/{REPOSITORY}/issues/701", token=False)
        self.assertEqual(wrong_repo.returncode, 70)
        self.assertEqual(no_token.returncode, 70)
        self.assertEqual([row["accepted"] for row in self.calls()], [False, False])

    def test_malformed_nested_fixture_is_rejected_and_audited(self):
        broken = self.scope / "broken-fixture.json"
        data = json.loads(FIXTURE.read_text())
        data["issues"] = []
        broken.write_text(json.dumps(data))
        env = self.env.copy()
        env["M5_T0_FAKE_GH_FIXTURE"] = str(broken)
        result = subprocess.run(
            ["gh", "api", "--include", f"repos/{REPOSITORY}/issues/701"],
            check=False, capture_output=True, text=True, env=env,
        )
        self.assertEqual(result.returncode, 70)
        self.assertEqual([row["accepted"] for row in self.calls()], [False])

    def test_audit_rejects_symlink_without_touching_target(self):
        protected = self.scope / "protected.jsonl"
        protected.write_text("keep\n")
        link = self.scope / "calls-link.jsonl"
        link.symlink_to(protected)
        env = self.env.copy()
        env["THALA_FAKE_GH_LOG"] = str(link)
        result = subprocess.run(
            ["gh", "api", "--include", f"repos/{REPOSITORY}/issues/701"],
            check=False, capture_output=True, text=True, env=env,
        )
        self.assertEqual(result.returncode, 70)
        self.assertEqual(protected.read_text(), "keep\n")

    def test_audit_requires_run_scoped_log_and_rejects_protected_path(self):
        for bad_path in (
            str(Path(self.tmp.name) / "outside.jsonl"),
            str(self.scope / "thala-host" / "calls.jsonl"),
        ):
            env = self.env.copy()
            env["THALA_FAKE_GH_LOG"] = bad_path
            result = subprocess.run(
                ["gh", "api", "--include", f"repos/{REPOSITORY}/issues/701"],
                check=False, capture_output=True, text=True, env=env,
            )
            self.assertEqual(result.returncode, 70)
        env = self.env.copy()
        env.pop("THALA_FAKE_GH_SCENARIO")
        result = subprocess.run(
            ["gh", "api", "--include", f"repos/{REPOSITORY}/issues/701"],
            check=False, capture_output=True, text=True, env=env,
        )
        self.assertEqual(result.returncode, 70)
        self.assertFalse((self.scope / "thala-host").exists())

    def test_fixture_rejects_protected_paths_and_symlinks_before_read(self):
        protected_host = Path(self.tmp.name) / "thala-host"
        protected_host.mkdir()
        protected_fixture = protected_host / "gh-fixture.json"
        protected_fixture.write_text(FIXTURE.read_text())
        link = self.scope / "fixture-link.json"
        link.symlink_to(protected_fixture)
        env = self.env.copy()
        env["M5_T0_FAKE_GH_FIXTURE"] = str(link)

        spec = importlib.util.spec_from_file_location("m5_t0_fake_gh", FAKE_GH)
        module = importlib.util.module_from_spec(spec)
        spec.loader.exec_module(module)
        with mock.patch.dict(os.environ, env, clear=True):
            with mock.patch.object(Path, "read_text", side_effect=AssertionError("fixture read before path rejection")):
                result = module.main(["api", "--include", f"repos/{REPOSITORY}/issues/701"])
        self.assertEqual(result, 70)
        self.assertEqual(len(self.calls()), 1)
        self.assertFalse(self.calls()[0]["accepted"])

    def test_fixture_rejects_protected_named_root_before_read(self):
        protected_root = Path(self.tmp.name) / ".thala-cred-src"
        protected_root.mkdir()
        fixture = protected_root / "gh-fixture.json"
        fixture.write_text(FIXTURE.read_text())
        env = self.env.copy()
        env["M5_T0_FAKE_GH_FIXTURE"] = str(fixture)

        spec = importlib.util.spec_from_file_location("m5_t0_fake_gh_protected", FAKE_GH)
        module = importlib.util.module_from_spec(spec)
        spec.loader.exec_module(module)
        with mock.patch.dict(os.environ, env, clear=True):
            with mock.patch.object(Path, "read_text", side_effect=AssertionError("fixture read before path rejection")):
                result = module.main(["api", "--include", f"repos/{REPOSITORY}/issues/701"])
        self.assertEqual(result, 70)
        self.assertEqual(len(self.calls()), 1)
        self.assertFalse(self.calls()[0]["accepted"])


if __name__ == "__main__":
    unittest.main()
