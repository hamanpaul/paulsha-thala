#!/usr/bin/env python3
"""WP17 離線回歸：只用暫存目錄與 PATH 前置的 fake thala-ctl／fake docker（不執行真 docker）。"""

import contextlib
import importlib.util
import io
import json
import os
from pathlib import Path
import re
import sqlite3
import subprocess
import sys
import tempfile
import unittest
from unittest.mock import patch


SCRIPT = Path(__file__).with_name("m5_gc_readback.py")
DRIVER = Path(__file__).with_name("m5_trial_driver.py")
FAULT_GATE = Path(__file__).with_name("m5_fault_gate.py")
M5_SH = Path(__file__).with_name("m5.sh")
IMAGE_ID = "sha256:" + "a" * 64
INJ13 = "F-INJ-13 m5_inj13_status_doctor_degrade_read_only_when_core_absent"
# Fake docker: state lives in a directory baked in at generation time, because
# the host passes docker only a filtered environment (wp14.py convention).
FAKE_DOCKER = r'''#!/usr/bin/env python3
import json, os, pathlib, sys, time
STATE = pathlib.Path(@STATE@)
args = sys.argv[1:]
with (STATE / "calls.jsonl").open("a") as log:
    log.write(json.dumps({"argv": args, "home": os.environ.get("HOME")}) + "\n")
spec = json.loads((STATE / "spec.json").read_text())
live_path = STATE / "containers.json"
live = json.loads(live_path.read_text()) if live_path.exists() else []
def save():
    live_path.write_text(json.dumps(live))
if args[:2] == ["image", "inspect"]:
    image = spec["image"]
    if image.get("rc"):
        sys.stderr.write("Error: No such image\n")
        sys.exit(image["rc"])
    if "--format" in args:
        template = args[args.index("--format") + 1]
        if "thala.flavor" in template:
            print(image["flavor"])
        elif template == "{{.Id}}":
            print(image["id"])
        else:
            sys.exit(98)
    else:
        print(json.dumps([{"Id": image["id"], "Config": {"Labels": {"thala.flavor": image["flavor"]}}}]))
    sys.exit(0)
if args[:1] == ["run"]:
    run = spec["run"]
    name = args[args.index("--name") + 1]
    live.append(name)
    save()
    time.sleep(run.get("sleep", 0))
    sys.stdout.write(run.get("stdout", ""))
    sys.stderr.write(run.get("stderr", ""))
    if "--rm" in args and not run.get("leak"):
        live.remove(name)
        save()
    sys.exit(run["rc"])
if args[:2] == ["rm", "-f"] and len(args) == 3:
    remove = spec.get("rm", {})
    if remove.get("rc"):
        sys.stderr.write(remove.get("stderr", "rm failed\n"))
        sys.exit(remove["rc"])
    if args[2] in live:
        live.remove(args[2])
        save()
        print(args[2])
        sys.exit(0)
    sys.stderr.write("Error response from daemon: No such container: " + args[2] + "\n")
    sys.exit(1)
sys.exit(97)
'''


class FakeDocker:
    """Temporary PATH-prepended docker; records argv and simulated live containers."""

    def __init__(self, root: Path):
        self.bin = root / "bin"
        self.state = root / "docker-state"
        self.bin.mkdir()
        self.state.mkdir()
        docker = self.bin / "docker"
        docker.write_text(FAKE_DOCKER.replace("@STATE@", repr(str(self.state))), encoding="utf-8")
        docker.chmod(0o700)
        self.spec = {"image": {"id": IMAGE_ID, "flavor": "ci-release"},
                     "run": {"rc": 0, "stdout": "OK F-INJ-13 inside\n"}}

    def write_spec(self):
        (self.state / "spec.json").write_text(json.dumps(self.spec), encoding="utf-8")

    def reset(self):
        for name in ("calls.jsonl", "containers.json"):
            (self.state / name).unlink(missing_ok=True)

    def calls(self):
        path = self.state / "calls.jsonl"
        if not path.exists():
            return []
        return [json.loads(line) for line in path.read_text().splitlines()]

    def argv(self):
        return [call["argv"] for call in self.calls()]

    def live(self):
        path = self.state / "containers.json"
        return json.loads(path.read_text()) if path.exists() else []
STATUS = ["exec", "status", "--json"]
RECORD_KEYS = {"run_id", "scenario", "lane_id", "claim", "injected_unix", "precondition_met",
               "converged_unix", "exit_gate", "lost_jobs", "witness_consistent", "operator_audit_clean"}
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


class TrialDriverTests(unittest.TestCase):
    def setUp(self):
        temporary = tempfile.TemporaryDirectory()
        self.addCleanup(temporary.cleanup)
        self.root = Path(temporary.name)
        self.out = self.root / "out"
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
sys.exit(response['rc'])
""", encoding="utf-8")
        self.ctl.chmod(0o700)
        home = self.root / "home"
        home.mkdir()
        self.env = {"PATH": os.defpath, "HOME": str(home),
                    "FAKE_CTL_LOG": str(self.log), "FAKE_CTL_RESPONSES": str(self.responses)}
        self.answers = {" ".join(STATUS): self.ok({"active_jobs": 0}),
                        " ".join(DOCTOR): self.ok({"verdict": "pass"})}
        spec = importlib.util.spec_from_file_location("m5_trial_driver", DRIVER)
        self.module = importlib.util.module_from_spec(spec)
        spec.loader.exec_module(self.module)
        self.module.PRECONDITION_TIMEOUT_S = 0.05
        self.module.POLL_INTERVAL_S = 0.01

    @staticmethod
    def ok(body, rc=0):
        return {"rc": rc, "stdout": "OK thala 命令完成\n" + json.dumps(body) + "\n"}

    def calls(self):
        if not self.log.exists():
            return []
        return [json.loads(line) for line in self.log.read_text().splitlines()]

    def run_driver(self, args):
        self.responses.write_text(json.dumps(self.answers), encoding="utf-8")
        stdout, stderr = io.StringIO(), io.StringIO()
        with contextlib.ExitStack() as stack:
            stack.enter_context(patch.dict(os.environ, self.env, clear=True))
            stack.enter_context(contextlib.redirect_stdout(stdout))
            stack.enter_context(contextlib.redirect_stderr(stderr))
            rc = self.module.main(args + ["--out", str(self.out), "--run-id", "r1",
                                          "--thala-ctl", str(self.ctl)])
        return rc, stdout.getvalue() + stderr.getvalue()

    def records(self):
        path = self.out / "faults" / "r1.jsonl"
        return [json.loads(line) for line in path.read_text().splitlines()]

    def scenario(self, precondition, inject, facts=None):
        base = self.module.SCENARIOS["INJ-01"]
        changes = {"precondition": precondition, "inject": inject}
        if facts:
            changes["facts"] = facts
        return patch.dict(self.module.SCENARIOS, {"INJ-01": base._replace(**changes)})

    @staticmethod
    def clean_facts(status):
        return {"lost_jobs": 0, "witness_consistent": True, "operator_audit_clean": True}

    def test_inj12_precondition_not_met_never_injects(self):
        injected = []
        with self.scenario(lambda status: False, lambda ctl: injected.append(1)):
            rc, output = self.run_driver(["--mode", "fault", "--scenario", "INJ-01"])
        self.assertEqual(injected, [])
        self.assertEqual(rc, 3)
        self.assertIn("NOT_COUNTED", output)
        self.assertNotIn("PASS", output)
        (record,) = self.records()
        self.assertIs(record["precondition_met"], False)
        self.assertIsNone(record["converged_unix"])
        self.assertNotIn(DOCTOR, self.calls())

    def test_fault_record_keys_match_domain(self):
        injected = []
        with self.scenario(lambda status: True, lambda ctl: injected.append(1), self.clean_facts):
            rc, _ = self.run_driver(["--mode", "fault", "--scenario", "INJ-01"])
        self.assertEqual((rc, injected), (0, [1]))
        (record,) = self.records()
        self.assertEqual(set(record), RECORD_KEYS)
        self.assertEqual(record["scenario"], "core_kill")
        self.assertEqual(record["exit_gate"], "pass")
        self.assertIsInstance(record["converged_unix"], int)
        self.out.joinpath("faults", "r1.jsonl").unlink()
        with self.scenario(lambda status: False, lambda ctl: None):
            self.run_driver(["--mode", "fault", "--scenario", "INJ-01"])
        self.assertEqual(set(self.records()[0]), RECORD_KEYS)

    def test_exit_gate_fail_preserves_scene_and_exits_4(self):
        self.answers[" ".join(DOCTOR)] = self.ok({"verdict": {"fail": {"reasons": ["x=1"]}}}, rc=3)
        with self.scenario(lambda status: True, lambda ctl: None, self.clean_facts):
            rc, output = self.run_driver(["--mode", "fault", "--scenario", "INJ-01"])
        self.assertEqual(rc, 4)
        self.assertNotIn("PASS", output)
        (record,) = self.records()
        self.assertEqual(record["exit_gate"], {"fail": {"reasons": ["x=1"]}})

    def test_trial_mode_never_submits(self):
        for mode in ("trial", "rehearsal"):
            with self.subTest(mode=mode):
                self.log.unlink(missing_ok=True)
                rc, _ = self.run_driver(["--mode", mode])
                self.assertEqual(rc, 0)
                self.assertEqual(self.calls(), [STATUS, DOCTOR])

    def test_usage_errors(self):
        for args in ([], ["--mode", "fault"], ["--mode", "trial", "--scenario", "INJ-01"],
                     ["--mode", "fault", "--scenario", "INJ-11"], ["--mode", "x"]):
            with self.subTest(args=args):
                result = subprocess.run([sys.executable, "-I", str(DRIVER), *args, "--out", str(self.out)],
                                        env=self.env, capture_output=True, check=False)
                self.assertEqual(result.returncode, 2)
                self.assertFalse(self.out.exists())

    def test_cases_table_matches_spec(self):
        cases = self.module.CASES
        self.assertEqual(list(cases), [f"INJ-{n:02d}" for n in range(1, 11)])
        self.assertEqual(cases["INJ-01"].kind, "core_kill")
        self.assertEqual(cases["INJ-10"].kind, "c9_concurrent_claim")
        self.assertEqual(cases["INJ-10"].fixture, "c9_concurrent_claim_during_fence_m5_rc")
        self.assertEqual({k for k, v in cases.items() if v.requires_no_cohort_active},
                         {"INJ-02", "INJ-03", "INJ-04"})

    def test_fake_mode_not_implemented_fails_before_any_call(self):
        # --fake used to be accepted and ignored: trial/rehearsal returned 0 after
        # calling the real thala-ctl path.
        for args in (["--mode", "trial", "--fake"], ["--mode", "rehearsal", "--fake"],
                     ["--mode", "fault", "--scenario", "INJ-01", "--fake"]):
            with self.subTest(args=args):
                self.log.unlink(missing_ok=True)
                rc, output = self.run_driver(args)
                self.assertEqual(rc, 4)
                self.assertIn("FAILED", output)
                self.assertNotIn("OK ", output)
                self.assertEqual(self.calls(), [])
                self.assertFalse(self.out.exists())

    def test_unimplemented_scenarios_fail_without_injection_or_evidence(self):
        # Placeholder scenarios must FAIL, not end as NOT_COUNTED evidence.
        for key in self.module.CASES:
            with self.subTest(scenario=key):
                self.log.unlink(missing_ok=True)
                rc, output = self.run_driver(["--mode", "fault", "--scenario", key])
                self.assertEqual(rc, 4)
                self.assertIn(f"FAILED {key}", output)
                self.assertNotIn("NOT_COUNTED", output)
                self.assertEqual(self.calls(), [])
                self.assertFalse(self.out.exists())


class FaultGateHostTests(unittest.TestCase):
    """F-INJ-13 host side: PASS only after the container really ran `inside`."""

    def setUp(self):
        temporary = tempfile.TemporaryDirectory()
        self.addCleanup(temporary.cleanup)
        self.root = Path(temporary.name)
        self.docker = FakeDocker(self.root)
        self.home = self.root / "home"
        self.home.mkdir()
        self.env = {"PATH": str(self.docker.bin) + os.pathsep + os.defpath, "HOME": str(self.home)}
        spec = importlib.util.spec_from_file_location("m5_fault_gate", FAULT_GATE)
        self.module = importlib.util.module_from_spec(spec)
        spec.loader.exec_module(self.module)

    def run_host(self, env=None):
        self.docker.write_spec()
        stdout, stderr = io.StringIO(), io.StringIO()
        with contextlib.ExitStack() as stack:
            stack.enter_context(patch.dict(os.environ, env or self.env, clear=True))
            stack.enter_context(patch.object(tempfile, "tempdir", str(self.root)))
            stack.enter_context(contextlib.redirect_stdout(stdout))
            stack.enter_context(contextlib.redirect_stderr(stderr))
            rc = self.module.host("release:tag", "test:tag", "F-INJ-13")
        return rc, stdout.getvalue(), stderr.getvalue()

    def run_argv(self):
        (run,) = [argv for argv in self.docker.argv() if argv[:1] == ["run"]]
        return run

    def assert_failed(self, rc, stdout):
        self.assertNotEqual(rc, 0)
        self.assertIn("FAIL " + INJ13, stdout)
        self.assertNotIn("PASS", stdout)

    def test_host_inside_success_passes_after_container_run(self):
        rc, stdout, _ = self.run_host()
        self.assertEqual(rc, 0)
        self.assertIn("PASS " + INJ13, stdout)
        self.assertEqual([argv[:2] for argv in self.docker.argv()],
                         [["image", "inspect"], ["run", "--rm"], ["rm", "-f"]])
        self.assertEqual(self.docker.argv()[0][-1], "release:tag")
        run = self.run_argv()
        # Core is absent: the image entrypoint (tini → thala-init → Core) never runs.
        entrypoint = run.index("--entrypoint")
        self.assertEqual(run[entrypoint + 1], "python3")
        self.assertNotIn("thala-init", " ".join(run[:entrypoint + 2]))
        # The pinned image id runs, never the mutable tag.
        self.assertEqual(run[entrypoint + 2], IMAGE_ID)
        self.assertNotIn("release:tag", run)
        for flag in (["--network", "none"], ["--read-only"], ["--user", "thala-core"]):
            self.assertTrue(any(run[i:i + len(flag)] == flag for i in range(len(run))), flag)
        self.assertEqual(run[entrypoint + 3:entrypoint + 5], ["-I", "-c"])
        self.assertEqual(run[entrypoint + 5], FAULT_GATE.read_text(encoding="utf-8"))
        self.assertEqual(run[entrypoint + 6:], ["inside", "--case", "F-INJ-13"])
        self.assertEqual(self.docker.argv()[2], ["rm", "-f", run[run.index("--name") + 1]])
        self.assertEqual(self.docker.live(), [])
        # docker gets an isolated, removed HOME instead of the caller's HOME.
        homes = {call["home"] for call in self.docker.calls()}
        self.assertEqual(len(homes), 1)
        (home,) = homes
        self.assertNotEqual(home, str(self.home))
        self.assertFalse(Path(home).exists())

    def test_host_inside_failure_fails_nonzero(self):
        self.docker.spec["run"] = {"rc": 4, "stdout": "FAILED F-INJ-13 not_implemented mode=inside\n"}
        rc, stdout, stderr = self.run_host()
        self.assert_failed(rc, stdout)
        self.assertIn("not_implemented", stderr)
        self.assertEqual(self.docker.live(), [])

    def test_host_inside_exit_zero_without_success_line_fails(self):
        for output in ("", "PASS F-INJ-13\n", "OK F-INJ-13 inside\nOK F-INJ-13 inside\n"):
            with self.subTest(output=output):
                self.docker.reset()
                self.docker.spec["run"] = {"rc": 0, "stdout": output}
                rc, stdout, _ = self.run_host()
                self.assert_failed(rc, stdout)

    def test_host_without_docker_fails_nonzero(self):
        empty = self.root / "empty"
        empty.mkdir()
        rc, stdout, _ = self.run_host({"PATH": str(empty), "HOME": str(self.home)})
        self.assert_failed(rc, stdout)
        self.assertEqual(self.docker.calls(), [])

    def test_host_start_failure_fails_and_leaves_no_container(self):
        self.docker.spec["run"] = {"rc": 125, "leak": True,
                                   "stderr": "docker: Error response from daemon: failed to start\n"}
        rc, stdout, _ = self.run_host()
        self.assert_failed(rc, stdout)
        name = self.run_argv()[self.run_argv().index("--name") + 1]
        self.assertEqual(self.docker.argv()[-1], ["rm", "-f", name])
        self.assertEqual(self.docker.live(), [])

    def test_host_timeout_fails_and_removes_container(self):
        self.module.CONTAINER_TIMEOUT_S = 0.5
        self.docker.spec["run"] = {"rc": 0, "sleep": 30, "stdout": "OK F-INJ-13 inside\n"}
        rc, stdout, _ = self.run_host()
        self.assert_failed(rc, stdout)
        self.assertEqual(self.docker.argv()[-1][:2], ["rm", "-f"])
        self.assertEqual(self.docker.live(), [])

    def test_host_image_pin_failure_never_starts_container(self):
        for image in ({"rc": 1}, {"id": IMAGE_ID, "flavor": ""}, {"id": "--privileged", "flavor": "ci-release"}):
            with self.subTest(image=image):
                self.docker.reset()
                self.docker.spec["image"] = image
                rc, stdout, _ = self.run_host()
                self.assert_failed(rc, stdout)
                self.assertEqual([argv[:2] for argv in self.docker.argv()], [["image", "inspect"]])

    def test_host_cleanup_failure_fails_even_after_inside_success(self):
        self.docker.spec["run"] = {"rc": 0, "leak": True, "stdout": "OK F-INJ-13 inside\n"}
        self.docker.spec["rm"] = {"rc": 1, "stderr": "Error response from daemon: removal failed\n"}
        rc, stdout, _ = self.run_host()
        self.assert_failed(rc, stdout)

    def test_inside_and_simulated_cli_modes_fail_not_implemented(self):
        # Even with a readable state db, no mode may report success without the
        # real product status/doctor check.
        state_db = self.root / "state.db"
        with contextlib.closing(sqlite3.connect(state_db)) as connection:
            connection.execute("CREATE TABLE claims (id TEXT)")
            connection.commit()
        for args in (["inside", "--case", "F-INJ-13", "--state-db", str(state_db)],
                     ["status", "--json", "--state-db", str(state_db)],
                     ["doctor", "--json", "--state-db", str(state_db)]):
            with self.subTest(args=args):
                result = subprocess.run([sys.executable, "-I", str(FAULT_GATE), *args],
                                        env=self.env, capture_output=True, text=True, check=False)
                self.assertEqual(result.returncode, 4)
                self.assertIn("not_implemented", result.stdout)
                self.assertNotIn("PASS", result.stdout + result.stderr)
                self.assertNotIn("OK ", result.stdout + result.stderr)
                self.assertNotIn("degraded", result.stdout)


class M5ShDispatchTests(unittest.TestCase):
    """docker/tests/m5.sh: every dispatch entry either really runs or FAILs."""

    def setUp(self):
        temporary = tempfile.TemporaryDirectory()
        self.addCleanup(temporary.cleanup)
        self.root = Path(temporary.name)
        self.docker = FakeDocker(self.root)
        home = self.root / "home"
        home.mkdir()
        self.env = {"PATH": str(self.docker.bin) + os.pathsep + os.defpath, "HOME": str(home),
                    "TMPDIR": str(self.root)}

    def run_m5(self, *args):
        self.docker.reset()
        self.docker.write_spec()
        return subprocess.run(["bash", str(M5_SH), "release:tag", "test:tag", *args], env=self.env,
                              capture_output=True, text=True, check=False, timeout=120)

    def test_m5_sh_inj13_passes_only_after_inside_success(self):
        result = self.run_m5("--case", "F-INJ-13")
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
        self.assertIn("PASS " + INJ13, result.stdout)
        self.assertIn(["run", "--rm"], [argv[:2] for argv in self.docker.argv()])
        self.assertEqual(self.docker.live(), [])
        self.docker.spec["run"] = {"rc": 4, "stdout": "FAILED F-INJ-13 not_implemented mode=inside\n"}
        result = self.run_m5("--case", "F-INJ-13")
        self.assertNotEqual(result.returncode, 0)
        self.assertNotIn("PASS", result.stdout)
        self.assertIn("FAIL " + INJ13, result.stdout)
        self.assertEqual(self.docker.live(), [])

    def test_m5_sh_unwired_cases_and_rc_subset_never_pass(self):
        cases = re.findall(r"^\s*\[(F-[A-Z0-9-]+)\]=", M5_SH.read_text(encoding="utf-8"), re.MULTILINE)
        self.assertIn("F-INJ-13", cases)
        for case in cases:
            if case == "F-INJ-13":
                continue
            with self.subTest(case=case):
                result = self.run_m5("--case", case)
                self.assertEqual(result.returncode, 4, result.stdout + result.stderr)
                self.assertIn(f"FAILED {case} not_implemented", result.stdout)
                self.assertNotIn("PASS", result.stdout)
                self.assertNotIn(["run"], [argv[:1] for argv in self.docker.argv()])
        result = self.run_m5("--rc-subset", "--build", "b1")
        self.assertEqual(result.returncode, 4)
        self.assertIn("FAILED rc-subset not_implemented", result.stdout)
        self.assertNotIn("PASS", result.stdout)


if __name__ == "__main__":
    unittest.main()
