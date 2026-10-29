#!/usr/bin/env python3
"""WP17 離線回歸：只用暫存目錄與 PATH 前置的 fake thala-ctl。"""

import contextlib
import importlib.util
import io
import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile
import unittest
from unittest.mock import patch


SCRIPT = Path(__file__).with_name("m5_gc_readback.py")
DOCTOR = ["exec", "doctor", "--exit-gate"]
DRAIN = ["exec", "drain", "status", "--json"]
READBACK = ["exec-root", "m5", "gc-readback"]
REPORT = (b'{ "scenarios": {"reject": [{"ref": "refs/thala/candidates/rejected/c1", '
          b'"tree": "' + b'a' * 40 + b'"}], "squash_merge": [], "child_closed": []}, "missing": [] }\n')


class GcReadbackTests(unittest.TestCase):
    def setUp(self):
        temporary = tempfile.TemporaryDirectory()
        self.addCleanup(temporary.cleanup)
        self.root = Path(temporary.name)
        self.out = self.root / "evidence"
        self.log = self.root / "calls.jsonl"
        self.responses = self.root / "responses.json"
        self.ctl = self.root / "thala-ctl"
        self.ctl.write_text("""#!/usr/bin/env python3
import json, os, sys
with open(os.environ['FAKE_CTL_LOG'], 'a') as target:
    target.write(json.dumps(sys.argv[1:]) + '\\n')
with open(os.environ['FAKE_CTL_RESPONSES']) as source:
    responses = json.load(source)
response = responses.get(' '.join(sys.argv[1:]))
if response is None:
    sys.exit(99)
sys.stdout.write(response['stdout'])
sys.stderr.write(response.get('stderr', ''))
sys.exit(response['rc'])
""", encoding="utf-8")
        self.ctl.chmod(0o700)
        home = self.root / "home"
        home.mkdir()
        self.env = {
            "PATH": str(self.root) + os.pathsep + os.defpath,
            "HOME": str(home),
            "FAKE_CTL_LOG": str(self.log),
            "FAKE_CTL_RESPONSES": str(self.responses),
        }
        self.answers = {
            " ".join(DOCTOR): self.ok({
                "view": {"orphan_worktrees": 0, "residual_local_branches": 0,
                         "residual_temporary_refs": 0, "candidate_refs_retained": 0,
                         "candidate_refs_unaccounted": 0, "active_jobs": 0},
                "verdict": "pass",
            }),
            " ".join(DRAIN): self.ok({
                "active_jobs": 0, "pending_git_operations": 0,
                "gates": [{"reason": "drain", "opened_seq": 1,
                           "closed_seq": None, "detail": "operator"}],
            }),
            " ".join(READBACK): {"rc": 0, "stdout": "OK thala 命令完成\n" + REPORT.decode()},
        }
        spec = importlib.util.spec_from_file_location("m5_gc_readback", SCRIPT)
        self.module = importlib.util.module_from_spec(spec)
        spec.loader.exec_module(self.module)

    @staticmethod
    def ok(body):
        return {"rc": 0, "stdout": "OK thala 命令完成\n" + json.dumps(body) + "\n"}

    def calls(self):
        if not self.log.exists():
            return []
        return [json.loads(line) for line in self.log.read_text().splitlines()]

    def run_driver(self, *, snapshot=False, args=None):
        self.responses.write_text(json.dumps(self.answers), encoding="utf-8")
        stdout, stderr = io.StringIO(), io.StringIO()
        # Only the missing managed-repo snapshot boundary is substituted. No new
        # command, flag or environment switch enables this in the host script.
        def take_snapshot(_ctl):
            with self.log.open("a") as target:
                target.write('["snapshot"]\n')

        with contextlib.ExitStack() as stack:
            stack.enter_context(patch.dict(os.environ, self.env, clear=True))
            stack.enter_context(contextlib.redirect_stdout(stdout))
            stack.enter_context(contextlib.redirect_stderr(stderr))
            if snapshot:
                stack.enter_context(patch.object(self.module, "_snapshot_managed_repo", take_snapshot, create=True))
            rc = self.module.main(args if args is not None else ["--out", str(self.out)])
        return rc, stdout.getvalue() + stderr.getvalue()

    def test_gc_readback_refused_with_active_jobs_offline(self):
        # Removing either host precheck must reach exec-root and fail this test.
        cases = [
            ("active job", DOCTOR, DRAIN, self.ok({
                "active_jobs": 1, "pending_git_operations": 0,
                "gates": [{"reason": "drain", "opened_seq": 1,
                           "closed_seq": None, "detail": "operator"}],
            })),
            ("exit-gate FAIL", None, DOCTOR, self.ok({"verdict": {"fail": {"reasons": ["residual"]}}})),
            ("exit-gate refused", None, DOCTOR, {"rc": 3, "stdout": "REFUSED thala 命令拒絕\n"}),
        ]
        for name, previous, command, answer in cases:
            with self.subTest(name=name):
                self.log.unlink(missing_ok=True)
                original = self.answers[" ".join(command)]
                self.answers[" ".join(command)] = answer
                rc, _ = self.run_driver(snapshot=True)
                self.answers[" ".join(command)] = original
                self.assertEqual(rc, 3)
                self.assertEqual(self.calls(), ([previous] if previous else []) + [command])
                self.assertFalse(self.out.exists())

    def test_gc_readback_requires_open_drain_and_no_pending_git(self):
        for status in (
            {"active_jobs": 0, "pending_git_operations": 0, "gates": []},
            {"active_jobs": 0, "pending_git_operations": 0, "gates": [
                {"reason": "drain", "opened_seq": 1, "closed_seq": 2, "detail": "done"}]},
            {"active_jobs": 0, "pending_git_operations": 1, "gates": [
                {"reason": "drain", "opened_seq": 1, "closed_seq": None, "detail": "operator"}]},
        ):
            with self.subTest(status=status):
                self.log.unlink(missing_ok=True)
                self.answers[" ".join(DRAIN)] = self.ok(status)
                rc, _ = self.run_driver(snapshot=True)
                self.assertEqual(rc, 3)
                self.assertEqual(self.calls(), [DOCTOR, DRAIN])

    def test_gc_readback_missing_repo_snapshot_refuses_before_exec_root(self):
        rc, output = self.run_driver()
        self.assertEqual(rc, 3)
        self.assertIn("缺受管 repo 快照入口", output)
        self.assertEqual(self.calls(), [DOCTOR, DRAIN])
        self.assertFalse(self.out.exists())

    def test_gc_readback_failed_snapshot_stops_before_exec_root(self):
        with patch.object(self.module, "_snapshot_managed_repo", side_effect=OSError("private-snapshot")):
            rc, output = self.run_driver()
        self.assertEqual(rc, 4)
        self.assertNotIn("private-snapshot", output)
        self.assertEqual(self.calls(), [DOCTOR, DRAIN])
        self.assertFalse(self.out.exists())

    def test_gc_readback_after_snapshot_saves_original_json_mode_0600(self):
        rc, _ = self.run_driver(snapshot=True, args=["--out", str(self.out), "--thala-ctl", str(self.ctl)])
        self.assertEqual(rc, 0)
        self.assertEqual(self.calls(), [DOCTOR, DRAIN, ["snapshot"], READBACK])
        files = list((self.out / "gc-readback").glob("*.json"))
        self.assertEqual(len(files), 1)
        self.assertRegex(files[0].name, r"^\d{8}T\d{12}Z\.json$")
        self.assertEqual(files[0].read_bytes(), REPORT)
        self.assertEqual(files[0].stat().st_mode & 0o777, 0o600)

    def test_gc_readback_command_failure_stops_and_hides_raw_output(self):
        for command, expected in ((DOCTOR, [DOCTOR]), (DRAIN, [DOCTOR, DRAIN]),
                                  (READBACK, [DOCTOR, DRAIN, ["snapshot"], READBACK])):
            with self.subTest(command=command):
                self.log.unlink(missing_ok=True)
                original = self.answers[" ".join(command)]
                self.answers[" ".join(command)] = {"rc": 4, "stdout": "private-output", "stderr": "private-error"}
                rc, output = self.run_driver(snapshot=True)
                self.answers[" ".join(command)] = original
                self.assertEqual(rc, 4)
                self.assertNotIn("private-", output)
                self.assertEqual(self.calls(), expected)
                self.assertFalse(self.out.exists())

    def test_gc_readback_invalid_or_sensitive_json_never_writes_evidence(self):
        sensitive = json.loads(REPORT)
        sensitive["scenarios"]["reject"][0]["ref"] = "refs/thala/candidates/claim/access_token-synthetic"
        personal = json.loads(REPORT)
        personal["scenarios"]["reject"][0]["ref"] = "refs/thala/candidates/" + "home" + "/example/private"
        for body in ('not json', '{"access_token":"synthetic"}',
                     json.dumps(sensitive), json.dumps(personal),
                     json.dumps({"path": str(Path("/") / "home" / "example" / "private")})):
            with self.subTest(body=body):
                self.answers[" ".join(READBACK)] = {"rc": 0, "stdout": "OK thala 命令完成\n" + body}
                rc, output = self.run_driver(snapshot=True)
                self.assertEqual(rc, 4)
                self.assertNotIn(body, output)
                self.assertFalse(self.out.exists())

    def test_gc_readback_usage_rejects_missing_out_repo_ref_and_abbreviations(self):
        for args in ([], ["--out", str(self.out), "--repo", "repo"],
                     ["--out", str(self.out), "--ref", "m5-inject"],
                     ["--out", str(self.out), "--thala", str(self.ctl)]):
            with self.subTest(args=args):
                result = subprocess.run([sys.executable, "-I", str(SCRIPT), *args],
                                        env=self.env, capture_output=True, check=False)
                self.assertEqual(result.returncode, 2)
                self.assertEqual(self.calls(), [])


if __name__ == "__main__":
    unittest.main()
