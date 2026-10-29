#!/usr/bin/env python3
"""WP17 離線回歸：只用暫存目錄與 PATH 前置的 fake thala-ctl／fake docker（不執行真 docker）。"""

import contextlib
import importlib.util
import io
import json
import os
from pathlib import Path
import re
import shutil
import signal
import sqlite3
import subprocess
import sys
import tempfile
import time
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
# Responses come from spec.json by verb or by fixture mode (the argument after
# `-c <source>`); a list answers successive calls and repeats its last entry.
FAKE_DOCKER = r'''#!/usr/bin/env python3
import json, os, pathlib, sys, time
STATE = pathlib.Path(@STATE@)
args = sys.argv[1:]
with (STATE / "calls.jsonl").open("a") as log:
    log.write(json.dumps({"argv": args, "home": os.environ.get("HOME")}) + "\n")
spec = json.loads((STATE / "spec.json").read_text())
def load(name, default):
    path = STATE / name
    return json.loads(path.read_text()) if path.exists() else default
def save(name, value):
    (STATE / name).write_text(json.dumps(value))
live = load("containers.json", {})
volumes = load("volumes.json", [])
def respond(key):
    entry = spec.get(key, {"rc": 0})
    if isinstance(entry, list):
        counts = load("counts.json", {})
        index = counts.get(key, 0)
        counts[key] = index + 1
        save("counts.json", counts)
        entry = entry[min(index, len(entry) - 1)]
    return entry
def finish(entry):
    time.sleep(entry.get("sleep", 0))
    sys.stdout.write(entry.get("stdout", ""))
    sys.stderr.write(entry.get("stderr", ""))
    sys.exit(entry.get("rc", 0))
def mode():
    return args[args.index("-c") + 2]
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
if args[:2] == ["volume", "create"] and len(args) == 3:
    entry = respond("volume_create")
    if entry.get("rc"):
        finish(entry)
    volumes.append(args[2])
    save("volumes.json", volumes)
    finish({"stdout": args[2] + "\n"})
if args[:2] == ["volume", "rm"] and len(args) == 3:
    entry = respond("volume_rm")
    if entry.get("rc"):
        finish(entry)
    if args[2] not in volumes:
        finish({"rc": 1, "stderr": "Error response from daemon: get " + args[2] + ": no such volume\n"})
    volumes.remove(args[2])
    save("volumes.json", volumes)
    finish({"stdout": args[2] + "\n"})
if args[:1] == ["run"]:
    name = args[args.index("--name") + 1]
    if "-d" in args:
        entry = respond("boot")
        if not entry.get("rc") or entry.get("leak"):
            live[name] = "running"
            save("containers.json", live)
        finish(entry if entry.get("rc") else dict(entry, stdout="f" * 64 + "\n"))
    entry = respond(mode())
    live[name] = "running"
    save("containers.json", live)
    time.sleep(entry.get("sleep", 0))
    sys.stdout.write(entry.get("stdout", ""))
    sys.stderr.write(entry.get("stderr", ""))
    if "--rm" in args and not entry.get("leak"):
        live.pop(name)
        save("containers.json", live)
    sys.exit(entry.get("rc", 0))
if args[:3] == ["exec", "--user", "0"]:
    if live.get(args[3]) != "running":
        finish({"rc": 1, "stderr": "Error response from daemon: container " + args[3] + " is not running\n"})
    finish(respond(mode()))
if args[:3] == ["stop", "-t", "55"] and len(args) == 4:
    entry = respond("stop")
    if not entry.get("rc") and args[3] in live:
        live[args[3]] = "stopped"
        save("containers.json", live)
    finish(entry)
if args[:1] == ["rm"] and len(args) == 2:
    entry = respond("rm")
    if entry.get("rc"):
        finish(entry)
    if args[1] not in live:
        finish({"rc": 1, "stderr": "Error response from daemon: No such container: " + args[1] + "\n"})
    live.pop(args[1])
    save("containers.json", live)
    finish({"stdout": args[1] + "\n"})
if args[:2] == ["rm", "-f"] and len(args) == 3:
    entry = respond("rm_f")
    if entry.get("rc"):
        finish(entry)
    if args[2] not in live:
        finish({"rc": 1, "stderr": "Error response from daemon: No such container: " + args[2] + "\n"})
    live.pop(args[2])
    save("containers.json", live)
    finish({"stdout": args[2] + "\n"})
if args[:3] == ["logs", "--tail", "120"]:
    finish({"stdout": "fake container log\n"})
sys.exit(97)
'''
INSIDE_OK = ("F-INJ-13 status_degraded=true doctor_marker=absent state_db=unchanged\n"
             "OK F-INJ-13 inside\n")


class FakeDocker:
    """Temporary PATH-prepended docker; records argv, live containers and volumes."""

    def __init__(self, root: Path):
        self.bin = root / "bin"
        self.state = root / "docker-state"
        self.bin.mkdir()
        self.state.mkdir()
        docker = self.bin / "docker"
        docker.write_text(FAKE_DOCKER.replace("@STATE@", repr(str(self.state))), encoding="utf-8")
        docker.chmod(0o700)
        self.spec = {"image": {"id": IMAGE_ID, "flavor": "ci-release"},
                     "init-ready": {"stdout": "OK F-INJ-13 init-ready\n"},
                     "prepare": {"stdout": "OK F-INJ-13 prepare\n"},
                     "core-ready": {"stdout": "OK F-INJ-13 core-ready\n"},
                     "pause": {"stdout": "OK F-INJ-13 pause\n"},
                     "inside": {"stdout": INSIDE_OK}}

    def write_spec(self):
        (self.state / "spec.json").write_text(json.dumps(self.spec), encoding="utf-8")

    def reset(self):
        for name in ("calls.jsonl", "containers.json", "volumes.json", "counts.json"):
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
        return json.loads(path.read_text()) if path.exists() else {}

    def volumes(self):
        path = self.state / "volumes.json"
        return json.loads(path.read_text()) if path.exists() else []

    def steps(self):
        """Each docker call as a short step name; fixture modes by their mode argument."""
        names = []
        for argv in self.argv():
            if argv[:1] == ["exec"] or (argv[:1] == ["run"] and "-c" in argv):
                names.append(argv[argv.index("-c") + 2])
            elif argv[:2] == ["run", "-d"]:
                names.append("boot")
            elif argv[:2] in (["rm", "-f"], ["image", "inspect"], ["volume", "create"], ["volume", "rm"]):
                names.append(" ".join(argv[:2]))
            else:
                names.append(argv[0])
        return names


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


VOLUME_KINDS = ("state", "git", "claim", "releases")
FLOW = (["image inspect"] + ["volume create"] * 4
        + ["boot", "init-ready", "stop", "rm", "prepare", "boot", "core-ready", "pause", "inside"]
        + ["rm -f"] * 2 + ["volume rm"] * 4)
RUNTIME_FLAGS = (["--network", "none"], ["--read-only"], ["--cap-drop=ALL"],
                 ["--security-opt=no-new-privileges"], ["--cap-add=KILL"])


def has_flag(argv, flag):
    return any(argv[i:i + len(flag)] == flag for i in range(len(argv)))


class FaultGateHostTests(unittest.TestCase):
    """F-INJ-13 host side: PASS only after the real-entrypoint flow ran `inside`."""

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
        self.module.READY_POLL_S = 0

    def run_host(self, env=None):
        self.docker.reset()
        self.docker.write_spec()
        stdout, stderr = io.StringIO(), io.StringIO()
        with contextlib.ExitStack() as stack:
            stack.enter_context(patch.dict(os.environ, env or self.env, clear=True))
            stack.enter_context(patch.object(tempfile, "tempdir", str(self.root)))
            stack.enter_context(contextlib.redirect_stdout(stdout))
            stack.enter_context(contextlib.redirect_stderr(stderr))
            rc = self.module.host("release:tag", "test:tag", "F-INJ-13")
        return rc, stdout.getvalue(), stderr.getvalue()

    def calls_for(self, step):
        return [argv for name, argv in zip(self.docker.steps(), self.docker.argv()) if name == step]

    def assert_failed(self, rc, stdout):
        self.assertNotEqual(rc, 0)
        self.assertIn("FAIL " + INJ13, stdout)
        self.assertNotIn("PASS", stdout)

    def assert_clean(self):
        self.assertEqual(self.docker.live(), {})
        self.assertEqual(self.docker.volumes(), [])

    def test_host_full_flow_passes_only_after_inside_success(self):
        rc, stdout, _ = self.run_host()
        self.assertEqual(rc, 0, stdout)
        self.assertIn("PASS " + INJ13, stdout)
        self.assertIn("doctor_marker=absent", stdout)
        self.assertEqual(self.docker.steps(), FLOW)
        self.assertEqual(self.docker.argv()[0][-1], "release:tag")
        source = FAULT_GATE.read_text(encoding="utf-8")
        boots = self.calls_for("boot")
        name = boots[0][boots[0].index("--name") + 1]
        volumes = [argv[2] for argv in self.calls_for("volume create")]
        self.assertEqual(len(set(volumes)), 4)
        mounts = [f"type=volume,src={volume},dst=/{kind}" for volume, kind in zip(volumes, VOLUME_KINDS)]
        for boot in boots:
            # Production entrypoint (tini -> thala-init -> daemon -> Core) on the
            # pinned image id with the image-owned default config.
            self.assertNotIn("--entrypoint", boot)
            self.assertNotIn("--user", boot)
            self.assertEqual(boot[-1], IMAGE_ID)
            self.assertEqual(boot[boot.index("--name") + 1], name)
            for flag in RUNTIME_FLAGS + (["--env", "THALA_CONFIG=/etc/thala/daemon.json"],):
                self.assertTrue(has_flag(boot, flag), flag)
            self.assertEqual([boot[i + 1] for i, arg in enumerate(boot) if arg == "--mount"], mounts)
        (prepare,) = self.calls_for("prepare")
        entrypoint = prepare.index("--entrypoint")
        self.assertEqual(prepare[:2], ["run", "--rm"])
        self.assertEqual(prepare[entrypoint:entrypoint + 3], ["--entrypoint", "python3", IMAGE_ID])
        self.assertEqual(prepare[entrypoint + 3:], ["-I", "-c", source, "prepare", "--case", "F-INJ-13"])
        self.assertTrue(has_flag(prepare, ["--user", "0"]))
        self.assertEqual([prepare[i + 1] for i, arg in enumerate(prepare) if arg == "--mount"], mounts)
        for mode in ("init-ready", "core-ready", "pause", "inside"):
            (call,) = self.calls_for(mode)
            self.assertEqual(call, ["exec", "--user", "0", name, "python3", "-I", "-c", source,
                                    mode, "--case", "F-INJ-13"])
        self.assertNotIn("release:tag", sum(self.docker.argv()[1:], []))
        prepare_name = prepare[prepare.index("--name") + 1]
        self.assertEqual(self.calls_for("rm -f"), [["rm", "-f", name], ["rm", "-f", prepare_name]])
        self.assertEqual([argv[2] for argv in self.calls_for("volume rm")], volumes)
        self.assert_clean()
        # docker gets an isolated, removed HOME instead of the caller's HOME.
        homes = {call["home"] for call in self.docker.calls()}
        self.assertEqual(len(homes), 1)
        (home,) = homes
        self.assertNotEqual(home, str(self.home))
        self.assertFalse(Path(home).exists())

    def test_host_polls_core_ready_until_core_is_live(self):
        self.docker.spec["core-ready"] = [{"rc": 3, "stdout": "WAIT F-INJ-13 core-ready Core 尚未啟動\n"},
                                          {"rc": 3}, {"stdout": "OK F-INJ-13 core-ready\n"}]
        rc, stdout, _ = self.run_host()
        self.assertEqual(rc, 0, stdout)
        self.assertEqual(len(self.calls_for("core-ready")), 3)
        self.assertEqual(self.docker.steps()[-7:-6], ["inside"])
        self.assert_clean()

    def test_host_ready_timeout_fails_before_injection_and_cleans_up(self):
        self.module.READY_TIMEOUT_S = 0.2
        self.module.READY_POLL_S = 0.05
        self.docker.spec["core-ready"] = {"rc": 3, "stdout": "WAIT F-INJ-13 core-ready Core 尚未啟動\n"}
        rc, stdout, stderr = self.run_host()
        self.assert_failed(rc, stdout)
        self.assertIn("core-ready", stdout)
        self.assertNotIn("pause", self.docker.steps())
        self.assertNotIn("inside", self.docker.steps())
        self.assertIn("logs", self.docker.steps())
        self.assertIn("fake container log", stderr)
        self.assert_clean()

    def test_host_probe_or_step_failure_stops_the_flow(self):
        # Each failing step: the later steps never run, and everything is removed.
        cases = (("init-ready", {"rc": 1, "stderr": "Traceback\n"}, "stop"),
                 ("init-ready", {"rc": 0, "stdout": ""}, "stop"),
                 ("stop", {"rc": 1, "stderr": "stop failed\n"}, "prepare"),
                 ("rm", {"rc": 1, "stderr": "rm failed\n"}, "prepare"),
                 ("prepare", {"rc": 1, "stdout": "FAILED F-INJ-13 prepare: volume 初始化未完成\n"}, "core-ready"),
                 ("prepare", {"rc": 0, "stdout": "OK F-INJ-13 inside\n"}, "core-ready"),
                 ("core-ready", {"rc": 2}, "pause"),
                 ("pause", {"rc": 1, "stdout": "FAILED F-INJ-13 pause: 無法取得 state.db 寫入鎖\n"}, "inside"),
                 ("pause", {"rc": 0, "stdout": "paused\n"}, "inside"))
        default = json.dumps(self.docker.spec)
        for step, response, never in cases:
            with self.subTest(step=step, response=response):
                self.docker.spec = json.loads(default)
                self.docker.spec[step] = response
                rc, stdout, _ = self.run_host()
                self.assert_failed(rc, stdout)
                self.assertNotIn(never, self.docker.steps())
                self.assertNotIn("inside", self.docker.steps())
                self.assert_clean()

    def test_host_inside_failure_fails_nonzero(self):
        self.docker.spec["inside"] = {"rc": 1, "stdout": "FAILED F-INJ-13 inside: status 未標示 degraded=true\n"}
        rc, stdout, stderr = self.run_host()
        self.assert_failed(rc, stdout)
        self.assertIn("degraded=true", stderr)
        self.assert_clean()

    def test_host_inside_exit_zero_without_exact_success_fails(self):
        for output in ("", "PASS F-INJ-13\n", "OK F-INJ-13 inside\n",
                       INSIDE_OK + "OK F-INJ-13 inside\n",
                       "doctor_marker=absent doctor_marker=present\nOK F-INJ-13 inside\n"):
            with self.subTest(output=output):
                self.docker.spec["inside"] = {"rc": 0, "stdout": output}
                rc, stdout, _ = self.run_host()
                self.assert_failed(rc, stdout)
                self.assert_clean()

    def test_host_without_docker_fails_nonzero(self):
        empty = self.root / "empty"
        empty.mkdir()
        rc, stdout, _ = self.run_host({"PATH": str(empty), "HOME": str(self.home)})
        self.assert_failed(rc, stdout)
        self.assertEqual(self.docker.calls(), [])

    def test_host_boot_failure_fails_and_leaves_nothing(self):
        self.docker.spec["boot"] = {"rc": 125, "leak": True,
                                    "stderr": "docker: Error response from daemon: failed to start\n"}
        rc, stdout, _ = self.run_host()
        self.assert_failed(rc, stdout)
        self.assertNotIn("init-ready", self.docker.steps())
        self.assertIn("rm -f", self.docker.steps())
        self.assert_clean()

    def test_host_volume_create_failure_never_starts_container(self):
        self.docker.spec["volume_create"] = [{"rc": 0}, {"rc": 1, "stderr": "volume create failed\n"}]
        rc, stdout, _ = self.run_host()
        self.assert_failed(rc, stdout)
        self.assertNotIn("boot", self.docker.steps())
        self.assert_clean()

    def test_host_timeout_fails_and_removes_container(self):
        self.module.CONTAINER_TIMEOUT_S = 0.5
        self.docker.spec["inside"] = {"rc": 0, "sleep": 30, "stdout": INSIDE_OK}
        rc, stdout, _ = self.run_host()
        self.assert_failed(rc, stdout)
        self.assertIn("逾時", stdout)
        self.assertEqual(self.docker.steps()[-6:], ["rm -f"] * 2 + ["volume rm"] * 4)
        self.assert_clean()

    def test_host_image_pin_failure_never_starts_container(self):
        for image in ({"rc": 1}, {"id": IMAGE_ID, "flavor": ""}, {"id": IMAGE_ID, "flavor": "prod"},
                      {"id": "--privileged", "flavor": "ci-release"}):
            with self.subTest(image=image):
                self.docker.spec["image"] = image
                rc, stdout, _ = self.run_host()
                self.assert_failed(rc, stdout)
                self.assertEqual(self.docker.steps(), ["image inspect"])

    def test_host_cleanup_failure_fails_even_after_inside_success(self):
        for key in ("rm_f", "volume_rm"):
            with self.subTest(key=key):
                self.docker.spec[key] = {"rc": 1, "stderr": "Error response from daemon: removal failed\n"}
                rc, stdout, _ = self.run_host()
                self.assert_failed(rc, stdout)
                self.assertIn("清理失敗", stdout)
                self.docker.spec.pop(key)

    def test_simulated_cli_modes_fail_not_implemented(self):
        # Former simulated status/doctor modes never report success: only the
        # product CLI inside the container may answer for F-INJ-13.
        for args in (["status", "--json"], ["doctor", "--json"]):
            with self.subTest(args=args):
                result = subprocess.run([sys.executable, "-I", str(FAULT_GATE), *args],
                                        env=self.env, capture_output=True, text=True, check=False)
                self.assertEqual(result.returncode, 4)
                self.assertIn("not_implemented", result.stdout)
                self.assertNotIn("PASS", result.stdout + result.stderr)
                self.assertNotIn("OK ", result.stdout + result.stderr)
                self.assertNotIn("degraded", result.stdout)


# Fake product CLI for the container side: records argv and answers status,
# doctor and health from a spec; it can also write to or touch state.db, or
# resume a stopped process, to exercise each red branch of `inside`.
FAKE_THALA = r'''#!@PYTHON@
import json, os, pathlib, signal, sqlite3, sys
STATE = pathlib.Path(@STATE@)
args = sys.argv[1:]
with (STATE / "thala-calls.jsonl").open("a") as log:
    log.write(json.dumps({"argv": args, "config": os.environ.get("THALA_CONFIG"),
                          "home": os.environ.get("HOME")}) + "\n")
spec = json.loads((STATE / "thala-spec.json").read_text())
if args[:2] != ["--config", os.environ.get("THALA_CONFIG")]:
    sys.exit(96)
entry = spec[args[2]]
if entry.get("write"):
    with sqlite3.connect(entry["write"]) as db:
        db.execute("INSERT INTO facts VALUES (1)")
if entry.get("touch"):
    info = os.stat(entry["touch"])
    os.utime(entry["touch"], ns=(info.st_atime_ns, info.st_mtime_ns + 1_000_000_000))
if entry.get("resume"):
    os.kill(entry["resume"], signal.SIGCONT)
sys.stdout.write(entry.get("stdout", ""))
sys.exit(entry.get("rc", 0))
'''
STATUS_DEGRADED = json.dumps({"claims": [], "runtime": {}, "degraded": True})
DOCTOR_VIEW = json.dumps({"orphan_worktrees": 0, "residual_local_branches": 0, "temporary_refs": 0,
                          "candidate_refs": 0, "entries": []})


def process_state(pid):
    match = re.search(r"^State:\s+(\S)", Path(f"/proc/{pid}/status").read_text(), re.MULTILINE)
    return match[1]


class FaultGateContainerTests(unittest.TestCase):
    """Container-side modes against temporary paths, fake processes and a fake `thala`."""

    def setUp(self):
        temporary = tempfile.TemporaryDirectory()
        self.addCleanup(temporary.cleanup)
        self.root = Path(temporary.name)
        spec = importlib.util.spec_from_file_location("m5_fault_gate", FAULT_GATE)
        self.module = importlib.util.module_from_spec(spec)
        spec.loader.exec_module(self.module)
        self.state = self.root / "state"
        self.state.mkdir()
        self.db = self.state / "state.db"
        # WAL like the product's state.db; an open connection (as daemon and Core
        # keep) holds the WAL, so a commit moves data_version but not the mtime.
        keeper = sqlite3.connect(self.db)
        self.addCleanup(keeper.close)
        keeper.execute("PRAGMA journal_mode=WAL")
        keeper.execute("CREATE TABLE facts (value INTEGER)")
        keeper.commit()
        bin_dir = self.root / "bin"
        bin_dir.mkdir()
        self.thala = bin_dir / "thala"
        self.thala.write_text(FAKE_THALA.replace("@PYTHON@", sys.executable)
                              .replace("@STATE@", repr(str(self.root))), encoding="utf-8")
        self.thala.chmod(0o700)
        self.release_core = self.root / "releases/current/thala-core"
        self.release_core.parent.mkdir(parents=True)
        self.release_core.write_text("#!/bin/sh\n")
        self.release_core.chmod(0o755)
        harness = self.root / "harness/thala-fake-harness"
        harness.parent.mkdir()
        harness.write_text("fake\n")
        home = self.root / "home"
        home.mkdir()
        self.thala_spec = {"status": {"stdout": STATUS_DEGRADED}, "doctor": {"stdout": DOCTOR_VIEW},
                           "health": {"rc": 0}}
        self.processes = {}
        for name in ("thala-core", "thala-daemon"):
            # argv[0] names the product process, as Command::new(path) does.
            link = bin_dir / name
            link.symlink_to(sys.executable)
            process = subprocess.Popen([str(link), "-I", "-c", "import time; time.sleep(600)"],
                                       stdin=subprocess.DEVNULL)
            self.addCleanup(process.wait)
            self.addCleanup(process.kill)
            self.processes[name] = process.pid
        self.write_json(self.state / "core-runtime.json",
                        {"pid": self.processes["thala-core"], "process_start_time": 1, "nonce": "n"})
        self.write_json(self.state / "daemon-ready.json",
                        {"daemon_pid": self.processes["thala-daemon"], "runtime_instance_id": "r"})
        (self.state / "core-tick.json").write_text("{}")
        stack = contextlib.ExitStack()
        self.addCleanup(stack.close)
        stack.enter_context(patch.multiple(
            self.module, STATE_DIR=self.state, THALA=str(self.thala), CONFIG=str(self.root / "daemon.json"),
            RELEASE_CORE=self.release_core, FAKE_HARNESS=harness, VOLUME_ROOT=self.root,
            REPO=self.root / "git/repo", GIT=shutil.which("git"), CLI_USER=None, CLI_HOME=str(home),
            PAUSE_TIMEOUT_S=2))

    @staticmethod
    def write_json(path, value):
        path.write_text(json.dumps(value), encoding="utf-8")

    def run_mode(self, function):
        (self.root / "thala-spec.json").write_text(json.dumps(self.thala_spec), encoding="utf-8")
        stdout = io.StringIO()
        with contextlib.redirect_stdout(stdout):
            rc = function("F-INJ-13")
        return rc, stdout.getvalue()

    def thala_calls(self):
        path = self.root / "thala-calls.jsonl"
        return [json.loads(line)["argv"][2:] for line in path.read_text().splitlines()] if path.exists() else []

    def wait_state(self, pid, expected):
        deadline = time.monotonic() + 10
        while process_state(pid) != expected:
            self.assertLess(time.monotonic(), deadline, (pid, expected))
            time.sleep(0.01)

    def stop_runtime(self):
        for pid in self.processes.values():
            os.kill(pid, signal.SIGSTOP)
            self.wait_state(pid, "T")

    def data_version(self, connection):
        return connection.execute("PRAGMA data_version").fetchone()[0]

    def test_pause_stops_core_and_daemon_without_writing(self):
        with contextlib.closing(sqlite3.connect(f"file:{self.db}?mode=ro", uri=True)) as observer:
            before = self.data_version(observer), self.db.stat().st_mtime_ns
            rc, output = self.run_mode(self.module.pause)
            self.assertEqual(rc, 0, output)
            self.assertEqual(output.splitlines().count("OK F-INJ-13 pause"), 1)
            self.assertEqual((self.data_version(observer), self.db.stat().st_mtime_ns), before)
        for pid in self.processes.values():
            self.assertEqual(process_state(pid), "T")
        self.assertEqual(self.thala_calls(), [])

    def test_pause_refuses_unidentified_or_already_stopped_runtime(self):
        self.write_json(self.state / "core-runtime.json", {"pid": os.getpid()})
        rc, output = self.run_mode(self.module.pause)
        self.assertEqual(rc, 1)
        self.assertIn("FAILED F-INJ-13 pause", output)
        self.assertNotIn("OK ", output)
        for pid in self.processes.values():
            self.assertNotEqual(process_state(pid), "T")
        self.write_json(self.state / "core-runtime.json", {"pid": self.processes["thala-core"]})
        os.kill(self.processes["thala-core"], signal.SIGSTOP)
        self.wait_state(self.processes["thala-core"], "T")
        rc, output = self.run_mode(self.module.pause)
        self.assertEqual(rc, 1, output)
        self.assertNotEqual(process_state(self.processes["thala-daemon"]), "T")

    def test_pause_without_write_lock_never_stops_runtime(self):
        self.module.PAUSE_TIMEOUT_S = 0.3
        with contextlib.closing(sqlite3.connect(self.db, isolation_level=None)) as writer:
            writer.execute("BEGIN IMMEDIATE")
            rc, output = self.run_mode(self.module.pause)
            writer.execute("ROLLBACK")
        self.assertEqual(rc, 1, output)
        self.assertIn("寫入鎖", output)
        for pid in self.processes.values():
            self.assertNotEqual(process_state(pid), "T")

    def test_inside_degraded_read_only_status_and_doctor_pass(self):
        self.stop_runtime()
        rc, output = self.run_mode(self.module.inside)
        self.assertEqual(rc, 0, output)
        self.assertEqual(output.splitlines().count("OK F-INJ-13 inside"), 1)
        self.assertIn("status_degraded=true", output)
        self.assertIn("doctor_marker=absent", output)
        self.assertEqual(self.thala_calls(), [["status", "--json"], ["doctor", "--json"]])

    def test_inside_doctor_marker_when_present_must_be_true(self):
        self.stop_runtime()
        doctor = json.loads(DOCTOR_VIEW)
        self.thala_spec["doctor"] = {"stdout": json.dumps(dict(doctor, degraded=True))}
        rc, output = self.run_mode(self.module.inside)
        self.assertEqual(rc, 0, output)
        self.assertIn("doctor_marker=present", output)
        self.thala_spec["doctor"] = {"stdout": json.dumps(dict(doctor, degraded=False))}
        rc, output = self.run_mode(self.module.inside)
        self.assertEqual(rc, 1, output)
        self.assertNotIn("OK ", output)

    def test_inside_red_branches(self):
        self.stop_runtime()
        not_degraded = json.dumps({"claims": [], "runtime": {}, "degraded": False})
        cases = {
            "status degraded=false": {"status": {"stdout": not_degraded}},
            "status degraded string": {"status": {"stdout": json.dumps({"degraded": "true"})}},
            "status exit nonzero": {"status": {"rc": 4, "stdout": STATUS_DEGRADED}},
            "status not json": {"status": {"stdout": "monitor 暫不可用"}},
            "doctor exit nonzero": {"doctor": {"rc": 1, "stdout": DOCTOR_VIEW}},
            "doctor not a DoctorView": {"doctor": {"stdout": json.dumps({"verdict": "pass"})}},
            "status writes": {"status": {"stdout": STATUS_DEGRADED, "write": str(self.db)}},
            "doctor writes": {"doctor": {"stdout": DOCTOR_VIEW, "write": str(self.db)}},
            "doctor touches state.db": {"doctor": {"stdout": DOCTOR_VIEW, "touch": str(self.db)}},
            "Core resumes": {"doctor": {"stdout": DOCTOR_VIEW, "resume": self.processes["thala-core"]}},
        }
        default = json.dumps(self.thala_spec)
        for label, change in cases.items():
            with self.subTest(label):
                self.stop_runtime()
                self.thala_spec = dict(json.loads(default), **change)
                rc, output = self.run_mode(self.module.inside)
                self.assertEqual(rc, 1, output)
                self.assertIn("FAILED F-INJ-13 inside", output)
                self.assertNotIn("OK ", output)

    def test_inside_requires_stopped_runtime_and_fake_harness_before_any_cli(self):
        rc, output = self.run_mode(self.module.inside)
        self.assertEqual(rc, 1, output)
        self.assertNotIn("OK ", output)
        self.stop_runtime()
        self.write_json(self.state / "daemon-ready.json", {"daemon_pid": os.getpid()})
        rc, output = self.run_mode(self.module.inside)
        self.assertEqual(rc, 1, output)
        self.write_json(self.state / "daemon-ready.json", {"daemon_pid": self.processes["thala-daemon"]})
        self.module.FAKE_HARNESS = self.root / "missing"
        rc, output = self.run_mode(self.module.inside)
        self.assertEqual(rc, 1, output)
        self.assertEqual(self.thala_calls(), [])

    def test_ready_probes(self):
        rc, output = self.run_mode(self.module.core_ready)
        self.assertEqual(rc, 0, output)
        self.assertEqual(output.splitlines().count("OK F-INJ-13 core-ready"), 1)
        self.assertEqual(self.thala_calls(), [["health", "--quiet"]])
        rc, output = self.run_mode(self.module.init_ready)
        self.assertEqual(rc, 0, output)
        self.assertIn("OK F-INJ-13 init-ready", output)
        not_ready = (
            ("health degraded", lambda: self.thala_spec.update(health={"rc": 2})),
            ("no daemon-ready", lambda: (self.state / "daemon-ready.json").write_text("")),
            ("release not seeded", lambda: self.release_core.unlink()),
        )
        for label, change in not_ready:
            with self.subTest(label):
                change()
                for probe in (self.module.init_ready, self.module.core_ready):
                    rc, output = self.run_mode(probe)
                    self.assertEqual(rc, 3, output)
                    self.assertNotIn("OK ", output)

    def test_core_ready_requires_live_core_and_a_later_tick(self):
        tick = self.state / "core-tick.json"
        runtime = self.state / "core-runtime.json"
        os.utime(tick, ns=(1, runtime.stat().st_mtime_ns - 1_000_000_000))
        rc, output = self.run_mode(self.module.core_ready)
        self.assertEqual(rc, 3, output)
        tick.unlink()
        rc, _ = self.run_mode(self.module.core_ready)
        self.assertEqual(rc, 3)
        tick.write_text("{}")
        os.kill(self.processes["thala-core"], signal.SIGSTOP)
        self.wait_state(self.processes["thala-core"], "T")
        rc, _ = self.run_mode(self.module.core_ready)
        self.assertEqual(rc, 3)
        self.write_json(runtime, {"pid": os.getpid()})
        rc, _ = self.run_mode(self.module.core_ready)
        self.assertEqual(rc, 3)

    def test_prepare_seeds_managed_repo_only_after_complete_volume_init(self):
        def markers(state):
            for name in ("state", "git", "claim", "releases"):
                (self.root / name).mkdir(exist_ok=True)
                self.write_json(self.root / name / "volume-set.json",
                                {"key": "k", "state": state, "format_version": 1, "created_unix": 1})
        repo = self.root / "git/repo"
        markers("initializing")
        rc, output = self.run_mode(self.module.prepare)
        self.assertEqual(rc, 1, output)
        self.assertFalse(repo.exists())
        markers("complete")
        rc, output = self.run_mode(self.module.prepare)
        self.assertEqual(rc, 0, output)
        self.assertEqual(output.splitlines().count("OK F-INJ-13 prepare"), 1)
        head = subprocess.run(["git", "-C", str(repo), "rev-parse", "--verify", "main"],
                              capture_output=True, text=True, check=False,
                              env={"PATH": os.defpath, "GIT_CONFIG_NOSYSTEM": "1", "GIT_CONFIG_GLOBAL": "/dev/null"})
        self.assertEqual(head.returncode, 0, head.stderr)
        for name in ("worktrees", "logs"):
            self.assertTrue((repo / ".git" / name).is_dir())
        rc, output = self.run_mode(self.module.prepare)
        self.assertEqual(rc, 1, output)
        self.assertNotIn("OK ", output)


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
        # m5.sh pins both images first; then the host runs the whole flow.
        self.assertEqual(self.docker.steps(), ["image inspect"] * 4 + FLOW)
        self.assertEqual((self.docker.live(), self.docker.volumes()), ({}, []))
        self.docker.spec["inside"] = {"rc": 1, "stdout": "FAILED F-INJ-13 inside: status 未標示 degraded=true\n"}
        result = self.run_m5("--case", "F-INJ-13")
        self.assertNotEqual(result.returncode, 0)
        self.assertNotIn("PASS", result.stdout)
        self.assertIn("FAIL " + INJ13, result.stdout)
        self.assertEqual((self.docker.live(), self.docker.volumes()), ({}, []))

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
