#!/usr/bin/env python3
"""WP17 離線回歸：只用暫存目錄與 PATH 前置的 fake thala-ctl／fake docker（不執行真 docker）。"""

import base64
import contextlib
import hashlib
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
import tarfile
import time
from types import SimpleNamespace
import unittest
from unittest.mock import patch


SCRIPT = Path(__file__).with_name("m5_gc_readback.py")
DRIVER = Path(__file__).with_name("m5_trial_driver.py")
FAULT_GATE = Path(__file__).with_name("m5_fault_gate.py")
M5_SH = Path(__file__).with_name("m5.sh")
THALA_CTL = FAULT_GATE.parents[2] / "scripts" / "container" / "thala-ctl"
RUST_CLI = FAULT_GATE.parents[2] / "crates" / "thala-daemon" / "src" / "cli_m5"
IMAGE_ID = "sha256:" + "a" * 64
TEST_IMAGE_ID = "sha256:" + "b" * 64
INJ13 = "F-INJ-13 m5_inj13_status_doctor_degrade_read_only_when_core_absent"
CLAIM_TEMPLATE = Path(__file__).with_name("fixtures") / "m5-fault-gate" / "inject-claim.json"

# Guard successful multi-process handshakes generously. Only fixtures that can
# never satisfy the awaited condition opt into the short timeout below.
SUCCESS_TIMEOUT_S = 12.0
TIMEOUT_PATH_S = 0.05

# 模擬指令各自啟動數千次，只需要標準 JSON 的預設格式。可用時直接使用
# CPython 的同一組編解碼器，避免每次匯入正規表示式。其他版本照常用 json。
FAKE_PYTHON = r'''#!@PYTHON@ -ISB
import os, sys
try:
    import _json
    from types import SimpleNamespace
    _scan = _json.make_scanner(SimpleNamespace(
        strict=True, object_hook=None, object_pairs_hook=None,
        parse_int=int, parse_float=float, parse_constant=float,
    ))
    _encode = _json.make_encoder(
        {}, None, _json.encode_basestring_ascii, None, ': ', ', ', False, False, True,
    )
except (ImportError, AttributeError, TypeError):
    import json
else:
    def _read(text):
        if isinstance(text, str):
            try:
                value, end = _scan(text, 0)
                if not text[end:].strip(' \r\n\t'):
                    return value
            except (StopIteration, ValueError, RecursionError):
                pass
        import json
        return json.loads(text)

    def _write(value):
        try:
            return ''.join(_encode(value, 0))
        except (ValueError, TypeError, RecursionError):
            import json
            return json.dumps(value)

    def _dump(value, target):
        target.write(_write(value))

    json = SimpleNamespace(loads=_read, dumps=_write, load=lambda f: _read(f.read()), dump=_dump)
'''


class FakeJsonTests(unittest.TestCase):
    def test_fixture_defaults_match_json(self):
        scope = {}
        with patch.dict(sys.modules, {"_json": None}):
            exec(FAKE_PYTHON, scope)
            self.assertIs(scope["json"], json)
        exec(FAKE_PYTHON, scope)
        codec = scope["json"]
        for text in (
            '{"name":"測試😀","values":[1,0,-1.25,null,true,false]}',
            r'{"key":1,"key":2,"quote":"\"\\\n","escaped":"\ud83d\ude00"}',
            ' [1,2] ', '{}\n', 'NaN', 'Infinity', '-Infinity',
        ):
            expected = json.dumps(json.loads(text))
            self.assertEqual(codec.dumps(codec.loads(text)), expected)
            output = io.StringIO()
            self.assertIsNone(codec.dump(codec.load(io.StringIO(text)), output))
            self.assertEqual(output.getvalue(), expected)
        for text in ('', '[1,]', 'null 2', '{"x":'):
            with self.assertRaises(json.JSONDecodeError) as standard:
                json.loads(text)
            with self.assertRaises(json.JSONDecodeError) as fake:
                codec.loads(text)
            self.assertEqual(str(fake.exception), str(standard.exception))


# Fake docker: state lives in a directory baked in at generation time, because
# the host passes docker only a filtered environment (wp14.py convention).
# Responses come from spec.json by verb or by fixture mode (the argument after
# `-c <source>`); a list answers successive calls and repeats its last entry.
FAKE_DOCKER = FAKE_PYTHON + r'''import time
STATE = @STATE@
args = sys.argv[1:]
with open(os.path.join(STATE, "calls.jsonl"), "a") as log:
    log.write(json.dumps({"argv": args, "home": os.environ.get("HOME")}) + "\n")
with open(os.path.join(STATE, "spec.json")) as source:
    spec = json.load(source)
def load(name, default):
    path = os.path.join(STATE, name)
    if not os.path.exists(path):
        return default
    with open(path) as source:
        return json.load(source)
def save(name, value):
    with open(os.path.join(STATE, name), "w") as target:
        target.write(json.dumps(value))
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
    if entry.get("block"):
        import threading
        threading.Event().wait()  # Never succeeds; the caller must time out and kill us.
    time.sleep(entry.get("sleep", 0))
    if "stdout_b64" in entry:
        import base64
        sys.stdout.buffer.write(base64.b64decode(entry["stdout_b64"]))
    else:
        sys.stdout.write(entry.get("stdout", ""))
    sys.stderr.write(entry.get("stderr", ""))
    sys.exit(entry.get("rc", 0))
def mode():
    if "--entrypoint" in args and args[args.index("--entrypoint") + 1] == "cat":
        return "config"
    if "--entrypoint" in args and args[args.index("--entrypoint") + 1] == @GENERATOR@:
        return "generate"
    if "-c" not in args and args[4:7] == ["thala", "m5", "gc-readback"]:
        return "gc-readback"
    return args[args.index("-c") + 2]
if args[:1] == ["exec"] and "thala-ctl" in args:
    command = args[args.index("thala-ctl") + 2:]
    if command[:2] == ["ops", "receipt"]:
        if command[2:] == ["--capabilities"]:
            finish({"rc": 100, "stdout": "ops-receipt/v1"})
        finish({"rc": 100, "stdout": "OK receipt\n"})
    payload = load("aud6-payloads.json", [])
    payload.append(command)
    save("aud6-payloads.json", payload)
    key = "aud6-" + " ".join(command[:2])
    if command[:2] == ["m5", "gc-readback"]:
        key = "aud6-gc"
    if command[:2] == ["intervene", "unclassified"] and "--classify" in command:
        key = "aud6-classify"
    finish(respond(key))
if args[:3] == ["inspect", "--format", "{{.State.Running}}"]:
    print("true")
    sys.exit(0)
if args[:1] == ["exec"] and "exec thala trial freeze status" in args[-1]:
    finish(respond("freeze-status"))
if args[:1] == ["inspect"] and len(args) >= 3 and args[1] == "--format" and ".Mounts" in args[2]:
    # Real docker prints the volume mounted at /git; "mount_volume" selects it.
    finish({"stdout": spec.get("mount_volume", "thala-git") + "\n"})
if args[:2] == ["volume", "inspect"]:
    known = spec.get("inspect_volumes")
    if known is not None and args[-1] not in known:
        sys.stderr.write("Error: No such volume: " + args[-1] + "\n")
        sys.exit(1)
    finish({"stdout": "thala-git\\n"})
if args[:2] == ["image", "inspect"]:
    image = spec.get("images", {}).get(args[-1], spec["image"])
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
        labels = dict(image.get("labels", {}), **{"thala.flavor": image["flavor"]})
        print(json.dumps([{"Id": image["id"], "Config": {"Labels": labels}}]))
    sys.exit(0)
if args[:2] == ["volume", "create"] and (len(args) == 3 or (len(args) == 5 and args[2] == "--label")):
    entry = respond("volume_create")
    if entry.get("rc"):
        finish(entry)
    if args[-1] not in volumes:
        volumes.append(args[-1])
    save("volumes.json", volumes)
    finish({"stdout": args[-1] + "\n"})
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
        for mount in args:
            if mount.startswith("type=bind,src=") and ",dst=/etc/thala,readonly" in mount:
                import pathlib
                source = pathlib.Path(mount.split("src=", 1)[1].split(",dst=", 1)[0]) / "daemon.json"
                if source.is_file():
                    (pathlib.Path(STATE) / "daemon-config.json").write_text(source.read_text())
        entry = respond("boot")
        if not entry.get("rc") or entry.get("leak"):
            live[name] = "running"
            save("containers.json", live)
        finish(entry if entry.get("rc") else dict(entry, stdout="f" * 64 + "\n"))
    key = mode()
    if "-i" in args:
        with open(os.path.join(STATE, "stdin-" + key + ".bin"), "wb") as target:
            target.write(sys.stdin.buffer.read())
    entry = respond(key)
    live[name] = "running"
    save("containers.json", live)
    time.sleep(entry.get("sleep", 0))
    sys.stdout.write(entry.get("stdout", ""))
    sys.stderr.write(entry.get("stderr", ""))
    if "--rm" in args and not entry.get("leak"):
        live.pop(name)
        save("containers.json", live)
    sys.exit(entry.get("rc", 0))
if (args[:3] == ["exec", "--user", "0"] and len(args) >= 7
        and args[4:6] == ["sh", "-ec"] and "tar -C /git -czf - repo" in args[6]):
    finish(respond("snapshot"))
if args[:3] == ["exec", "--user", "0"]:
    if live.get(args[3]) != "running":
        finish({"rc": 1, "stderr": "Error response from daemon: container " + args[3] + " is not running\n"})
    key = mode()
    entry = respond(key)
    if key == "core-ready" and "--case" in args and entry.get("stdout", "").startswith("OK F-INJ-12 core-ready"):
        case = args[args.index("--case") + 1]
        entry = dict(entry, stdout=entry["stdout"].replace("OK F-INJ-12 core-ready", f"OK {case} core-ready", 1))
    finish(entry)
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
        docker.write_text(FAKE_DOCKER.replace("@PYTHON@", sys.executable)
                          .replace("@STATE@", repr(str(self.state)))
                          .replace("@GENERATOR@", repr("/usr/local/libexec/thala-m5-fake-freeze")),
                          encoding="utf-8")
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
            if argv[:1] == ["run"] and "--entrypoint" in argv \
                    and argv[argv.index("--entrypoint") + 1] == "/usr/local/libexec/thala-m5-fake-freeze":
                names.append("generate")
            elif argv[:1] == ["run"] and "--entrypoint" in argv \
                    and argv[argv.index("--entrypoint") + 1] == "cat":
                names.append("config")
            elif argv[:1] == ["exec"] and "-c" not in argv and argv[4:7] == ["thala", "m5", "gc-readback"]:
                names.append("gc-readback")
            elif argv[:1] == ["exec"] or (argv[:1] == ["run"] and "-c" in argv):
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
          b'"tree": "' + b'a' * 40 + b'"}], "squash_merge": [], "child_closed": []}, "missing": [], '
          b'"empty": false }\n')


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

    def run_driver(self, *, args=None):
        self.responses.write_text(json.dumps(self.answers), encoding="utf-8")
        stdout, stderr = io.StringIO(), io.StringIO()
        with contextlib.ExitStack() as stack:
            stack.enter_context(patch.dict(os.environ, self.env, clear=True))
            stack.enter_context(contextlib.redirect_stdout(stdout))
            stack.enter_context(contextlib.redirect_stderr(stderr))
            rc = self.module.main(args if args is not None else ["--out", str(self.out)])
        return rc, stdout.getvalue() + stderr.getvalue()

    def test_gc_readback_refused_with_active_jobs_offline(self):
        # Removing either host precheck must reach exec-root and fail this test.
        cases = [
            ("active job", None, DRAIN, self.ok({
                "active_jobs": 1, "pending_git_operations": 0,
                "gates": [{"reason": "drain", "opened_seq": 1,
                           "closed_seq": None, "detail": "operator"}],
            })),
            ("exit-gate FAIL", DRAIN, DOCTOR, self.ok({"verdict": {"fail": {"reasons": ["residual"]}}})),
            ("exit-gate refused", DRAIN, DOCTOR, {"rc": 3, "stdout": "REFUSED thala 命令拒絕\n"}),
        ]
        for name, previous, command, answer in cases:
            with self.subTest(name=name):
                self.log.unlink(missing_ok=True)
                original = self.answers[" ".join(command)]
                self.answers[" ".join(command)] = answer
                rc, _ = self.run_driver()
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
                rc, _ = self.run_driver()
                self.assertEqual(rc, 3)
                self.assertEqual(self.calls(), [DRAIN])

    def test_gc_readback_missing_repo_snapshot_refuses_before_readback(self):
        self.answers[" ".join(READBACK)] = {
            "rc": 3, "stdout": "REFUSED 受管 repo volume 不存在\\n"}
        rc, output = self.run_driver()
        self.assertEqual(rc, 3)
        self.assertIn("thala-ctl 拒絕命令", output)
        self.assertEqual(self.calls(), [DRAIN, DOCTOR, READBACK])
        self.assertFalse(self.out.exists())

    def test_gc_readback_classifies_plain_active_job_refusal(self):
        self.assertEqual(self.module._refusal_reason("REFUSED thala 命令拒絕\nactive_jobs\n".encode()),
                         "（active_jobs）")
        self.assertEqual(self.module._refusal_reason("REFUSED thala 命令拒絕\nexit_gate_not_pass\n".encode()),
                         "（exit_gate_not_pass）")
        self.assertEqual(self.module._refusal_reason("REFUSED thala 命令拒絕\nopaque\n".encode()), "")

    def test_gc_readback_classifies_safe_reason_from_stderr(self):
        self.answers[" ".join(READBACK)] = {
            "rc": 3, "stdout": "REFUSED thala 命令拒絕\n", "stderr": "active_jobs\n"}
        rc, output = self.run_driver()
        self.assertEqual(rc, 3)
        self.assertIn("active_jobs", output)
        self.assertNotIn("REFUSED 受管 repo", output)

    def test_gc_readback_classifies_exit_gate_json_with_cli_trailer(self):
        self.answers[" ".join(DOCTOR)] = {
            "rc": 3,
            "stdout": "REFUSED thala 命令拒絕\n"
            + json.dumps(gc_fail())
            + "\n拒絕：出關 cleanup gate 未通過\n",
        }
        rc, output = self.run_driver()
        self.assertEqual(rc, 3)
        self.assertIn("exit_gate_not_pass", output)
        self.assertEqual(self.calls(), [DRAIN, DOCTOR])

    def test_gc_readback_failed_snapshot_stops_before_readback_evidence(self):
        self.answers[" ".join(READBACK)] = {
            "rc": 3, "stdout": "REFUSED 受管 repo 快照失敗\\n"}
        rc, output = self.run_driver()
        self.assertEqual(rc, 3)
        self.assertIn("thala-ctl 拒絕命令", output)
        self.assertNotIn("快照失敗", output)
        self.assertEqual(self.calls(), [DRAIN, DOCTOR, READBACK])
        self.assertFalse(self.out.exists())

    def test_gc_readback_after_snapshot_saves_original_json_mode_0600(self):
        rc, _ = self.run_driver(args=["--out", str(self.out), "--thala-ctl", str(self.ctl)])
        self.assertEqual(rc, 0)
        self.assertEqual(self.calls(), [DRAIN, DOCTOR, READBACK])
        files = list((self.out / "gc-readback").glob("*.json"))
        self.assertEqual(len(files), 1)
        self.assertRegex(files[0].name, r"^\d{8}T\d{12}Z\.json$")
        self.assertEqual(files[0].read_bytes(), REPORT)
        self.assertEqual(files[0].stat().st_mode & 0o777, 0o600)

    def test_gc_readback_missing_objects_saves_report_and_fails(self):
        # Real exec-root FAILED output: heading, report line (stdout), then the stderr diagnosis.
        missing = {"scenarios": json.loads(REPORT)["scenarios"],
                   "missing": [{"ref": "refs/thala/candidates/rejected/c1", "tree": "a" * 40},
                               {"ref": "refs/thala/candidates/rejected/c2", "tree": None}],
                   "empty": False}
        line = json.dumps(missing, separators=(",", ":"))
        self.answers[" ".join(READBACK)] = {"rc": 4, "stdout": (
            "FAILED thala 或 Docker 命令失敗\n" + line + "\n本機資料讀寫失敗\n診斷：GC 讀回：缺少物件\n")}
        rc, output = self.run_driver()
        self.assertEqual(rc, 4)
        self.assertIn("報告已保存", output)
        files = list((self.out / "gc-readback").glob("*.json"))
        self.assertEqual(len(files), 1)
        self.assertEqual(json.loads(files[0].read_bytes()), missing)
        # Without the marker a rc 4 stays an opaque failure and writes nothing.
        shutil.rmtree(self.out)
        self.answers[" ".join(READBACK)]["stdout"] = "FAILED thala 或 Docker 命令失敗\n" + line + "\n"
        rc, _ = self.run_driver()
        self.assertEqual(rc, 4)
        self.assertFalse(self.out.exists())

    def test_gc_readback_empty_report_flag_and_require_nonempty(self):
        empty = {"scenarios": {"reject": [], "squash_merge": [], "child_closed": []},
                 "missing": [], "empty": True}
        self.answers[" ".join(READBACK)] = self.ok(empty)
        rc, _ = self.run_driver()
        self.assertEqual(rc, 0)
        self.assertEqual(json.loads(next((self.out / "gc-readback").glob("*.json")).read_bytes()), empty)
        shutil.rmtree(self.out)
        rc, output = self.run_driver(args=["--out", str(self.out), "--require-nonempty"])
        self.assertEqual(rc, 4)
        self.assertIn("皆空", output)
        self.assertEqual(len(list((self.out / "gc-readback").glob("*.json"))), 1)
        # A non-empty report passes even with the flag; a lying empty flag is rejected.
        shutil.rmtree(self.out)
        self.answers[" ".join(READBACK)] = {"rc": 0, "stdout": "OK thala 命令完成\n" + REPORT.decode()}
        self.assertEqual(self.run_driver(args=["--out", str(self.out), "--require-nonempty"])[0], 0)
        lying = json.loads(REPORT)
        lying["empty"] = True
        self.answers[" ".join(READBACK)] = self.ok(lying)
        shutil.rmtree(self.out)
        self.assertEqual(self.run_driver()[0], 4)

    def test_gc_readback_command_failure_stops_and_hides_raw_output(self):
        for command, expected in ((DRAIN, [DRAIN]), (DOCTOR, [DRAIN, DOCTOR]),
                                  (READBACK, [DRAIN, DOCTOR, READBACK])):
            with self.subTest(command=command):
                self.log.unlink(missing_ok=True)
                original = self.answers[" ".join(command)]
                self.answers[" ".join(command)] = {"rc": 4, "stdout": "private-output", "stderr": "private-error"}
                rc, output = self.run_driver()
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
                rc, output = self.run_driver()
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


FREEZE_STATUS = ["exec", "trial", "freeze", "status"]
FREEZE_INSTALL = ["exec", "trial", "freeze", "install", "--file", "/etc/thala/m5-exit/freeze.json"]
INTAKE_OPEN = ["exec", "intake", "open"]
STATUS = ["exec", "status", "--json"]
DIGEST = "d" * 64
FREEZE_LINE = (f"freeze={DIGEST} rc_build_id={'b' * 64} trial_branch=m5-trial inject_branch=m5-inject "
               "evidence_branch=m5-evidence installed_unix=1")
# Fake thala-ctl: argv joined by spaces selects the response; a list answers
# successive calls and repeats its last entry (like FAKE_DOCKER).
# 這些模擬指令只使用標準函式庫。隔離 Python 搜尋路徑，省去每次載入 site 和寫入 bytecode。
FAKE_CTL = FAKE_PYTHON + r'''argv = sys.argv[1:]
with open(os.environ['FAKE_CTL_LOG'], 'a') as target:
    target.write(json.dumps(argv) + '\n')
with open(os.environ['FAKE_CTL_RESPONSES']) as source:
    responses = json.load(source)
key = ' '.join(argv)
last_path = os.environ['FAKE_CTL_LOG'] + '.last'
previous = json.loads(open(last_path).read()) if os.path.exists(last_path) else []
special = key == 'exec status --json' and previous == ['exec', 'intake', 'open']
if key == 'exec status --json' and previous == ['exec', 'drain', '--reopen', '--reason', 'operator']:
    response = responses.get('__after_drain_reopen__', responses.get(key))
elif special:
    response = responses.get('__after_intake_open__', responses.get(key))
else:
    response = responses.get(key)
with open(last_path, 'w') as target:
    target.write(json.dumps(argv))
if response is None:
    sys.exit(99)
if isinstance(response, list):
    counts_path = os.environ['FAKE_CTL_LOG'] + '.counts'
    counts = json.load(open(counts_path)) if os.path.exists(counts_path) else {}
    index = counts.get(key, 0)
    if not special:
        counts[key] = index + 1
        json.dump(counts, open(counts_path, 'w'))
    response = response[min(index, len(response) - 1)]
sys.stdout.write(response['stdout'])
sys.exit(response['rc'])
'''


def lane_open(scenario, run="r1"):
    return ["exec", "trial", "lane", "open", "--kind", "fault_injection", "--reason",
            f"故障注入 {scenario} 專用 claim（run {run}）", "--signoff", f"so-{scenario.lower()}",
            "--scenario", scenario]


def submit(scenario, run="r1", lane="lane-7"):
    return ["exec", "submit", "--file", f"/etc/thala/m5-inject/inject-{scenario.lower()}-{run}.json",
            "--lane", lane]


def inspect(claim, job):
    return ["exec", "inspect", "--claim", claim, job]


def wrapped(heading, text, rc):
    """thala-ctl output: verdict line, then the inner output indented two spaces."""
    return {"rc": rc, "stdout": heading + "\n" + "".join("  " + line + "\n" for line in text.splitlines())}


def ok_text(text):
    return wrapped("OK thala 命令完成", text, 0)


def ok_json(value):
    if isinstance(value, dict) and isinstance(value.get("claims"), list):
        runtime = value.setdefault("runtime", {})
        if isinstance(runtime, dict):
            runtime.setdefault("gates", [])
    return ok_text(json.dumps(value, ensure_ascii=False, indent=2))


def refused(text):
    return wrapped("REFUSED thala 命令拒絕", text, 3)


def claim_view(claim, *, lane=None, closed=False, running=()):
    view = {"claim": claim, "closed": closed, "rendered": {}, "facts_seq": 1, "view_stale": False,
            "derived_unix": 1, "running_jobs": [{"job": job, "attempt": 1} for job in running],
            "pending_launch": [], "launch_refusals": [], "pending_answers": 0,
            "recent_answer_outcomes": []}
    if lane is not None:
        view["lane"] = lane
    return view


def inspected(persona, state):
    return ok_json({"job": {"job": {"ref": {"job": "j", "attempt": 1}, "persona": persona, "state": state},
                            "runtime": None, "results": []}})


LAUNCHED = {"launched": {"runtime_instance_id": "r", "pid": 7, "process_start_time": 1,
                         "process_group_id": 7, "nonce": "n"}}


class TrialDriverTests(unittest.TestCase):
    def setUp(self):
        temporary = tempfile.TemporaryDirectory()
        self.addCleanup(temporary.cleanup)
        self.root = Path(temporary.name)
        self.out = self.root / "out"
        self.log = self.root / "calls.jsonl"
        self.responses = self.root / "responses.json"
        self.ctl = self.root / "thala-ctl"
        self.ctl.write_text(FAKE_CTL.replace("@PYTHON@", sys.executable), encoding="utf-8")
        self.ctl.chmod(0o700)
        home = self.root / "home"
        home.mkdir()
        self.host_root = self.root / "host"
        self.bundle_dir = self.host_root / "config" / "m5-exit"
        self.bundle_dir.mkdir(parents=True)
        self.claims_dir = self.host_root / "config" / "m5-inject"
        self.env = {"PATH": os.defpath, "HOME": str(home), "THALA_HOST_ROOT": str(self.host_root),
                    "FAKE_CTL_LOG": str(self.log), "FAKE_CTL_RESPONSES": str(self.responses)}
        self.answers = {" ".join(STATUS): self.ok({"claims": [], "active_jobs": 0}),
                        " ".join(DOCTOR): self.ok({"verdict": "pass"}),
                        "exec doctor --json": self.ok({"entries": []}),
                        "exec intervene unclassified": ok_text("未分類的營運動作：無"),
                        "exec intake open": ok_text("intake 已開放"),
                        "exec status --json": self.ok({"claims": [], "active_jobs": 0,
                                                         "runtime": {"gates": []}})}
        self.write_bundle(fake=False)
        spec = importlib.util.spec_from_file_location("m5_trial_driver", DRIVER)
        self.module = importlib.util.module_from_spec(spec)
        spec.loader.exec_module(self.module)
        # Success-path checks must tolerate queue pressure; only the explicit
        # timeout tests keep sub-second budgets.
        self.module.PRECONDITION_TIMEOUT_S = SUCCESS_TIMEOUT_S
        self.module.CONVERGENCE_TIMEOUT_S = SUCCESS_TIMEOUT_S
        self.module.POLL_INTERVAL_S = 0.01

    @staticmethod
    def ok(body, rc=0):
        return {"rc": rc, "stdout": "OK thala 命令完成\n" + json.dumps(body) + "\n"}

    def write_bundle(self, *, fake, signoffs=None, marker=None):
        freeze = {"freeze_digest": DIGEST, "target_repo": "repo", "trial_branch": "m5-trial",
                  "inject_branch": "m5-inject", "evidence_branch": "m5-evidence"}
        freeze["measurement_input"] = json.loads((CLAIM_TEMPLATE.parent / "freeze-template.json").read_text())["measurement_input"]
        config = {"api_profiles": [{"profile":"google-vertex", "endpoint":"google_vertex",
                  "models":["gemini-4-argon"], "key_file":"pi/vertex-key"}]}
        (self.host_root / "config" / "daemon.json").write_text(json.dumps(config))
        (self.bundle_dir / "freeze.json").write_text(json.dumps(freeze), encoding="utf-8")
        if signoffs is None:
            signoffs = [{"signoff_id": f"so-inj-{n:02d}", "subject": "lane_open", "subject_ref": f"INJ-{n:02d}",
                         "note": "batch", "signed_date": "2026-10-20"} for n in (1, 2)]
            signoffs.append({"signoff_id": "so-route", "subject": "copilot_route_waiver",
                             "subject_ref": "copilot", "note": "waiver", "signed_date": "2026-10-20"})
        (self.bundle_dir / "signoffs.json").write_text(json.dumps(signoffs), encoding="utf-8")
        path = self.bundle_dir / "fake-bundle.json"
        if fake or marker is not None:
            path.write_text(json.dumps(marker or {"generator": "thala-m5-fake-freeze",
                                                  "freeze_digest": DIGEST}), encoding="utf-8")
        else:
            path.unlink(missing_ok=True)

    def arrange(self, scenario, *, fake, claims=()):
        """Answers for the fault flow: freeze readback (install first in fake mode), lane, submit, status."""
        self.write_bundle(fake=fake)
        claim = f"inject-{scenario.lower()}-r1"
        self.answers[" ".join(FREEZE_STATUS)] = (
            [ok_text("none"), ok_text(FREEZE_LINE)] if fake else ok_text(FREEZE_LINE))
        self.answers[" ".join(FREEZE_INSTALL)] = ok_text(
            "提醒：command_map 未涵蓋變更型命令 exec submit（執行期仍預設計入）\n"
            f"OK freeze={DIGEST} taxonomy=m5-taxonomy-1 price={'c' * 64}")
        self.answers[" ".join(lane_open(scenario))] = ok_text(
            f"OK lane=lane-7 kind=fault_injection signoff=so-{scenario.lower()}")
        self.answers[" ".join(submit(scenario))] = ok_json({"claim": claim, "訊息": "已提交"})
        self.answers[" ".join(STATUS)] = ok_json({"claims": list(claims), "active_jobs": 0,
                                                  "runtime": {"gates": []}, "degraded": False})
        self.answers[" ".join(INTAKE_OPEN)] = ok_text("intake 已開放")
        return claim

    def calls(self):
        if not self.log.exists():
            return []
        return [json.loads(line) for line in self.log.read_text().splitlines()]

    def run_driver(self, args):
        self.responses.write_text(json.dumps(self.answers), encoding="utf-8")
        Path(str(self.log) + ".counts").unlink(missing_ok=True)
        stdout, stderr = io.StringIO(), io.StringIO()
        with contextlib.ExitStack() as stack:
            stack.enter_context(patch.dict(os.environ, self.env, clear=True))
            stack.enter_context(contextlib.redirect_stdout(stdout))
            stack.enter_context(contextlib.redirect_stderr(stderr))
            if type(self) is TrialDriverTests:
                # Generic orchestration tests do not launch Docker; the complete
                # INJ-01 path has its own PATH-only fake Docker below.
                stack.enter_context(patch.object(self.module, '_ci_test_container', return_value='fake'))
                stack.enter_context(patch.object(self.module, '_container', return_value={}))
            rc = self.module.main(args + ["--out", str(self.out), "--run-id", "r1",
                                          "--thala-ctl", str(self.ctl)])
        return rc, stdout.getvalue() + stderr.getvalue()

    def reset(self):
        self.log.unlink(missing_ok=True)
        shutil.rmtree(self.out, ignore_errors=True)
        shutil.rmtree(self.claims_dir, ignore_errors=True)

    def records(self):
        path = self.out / "faults" / "r1.jsonl"
        return [json.loads(line) for line in path.read_text().splitlines()]

    def scenario(self, precondition, inject, facts=None, key="INJ-01"):
        base = self.module.SCENARIOS[key]
        changes = {"precondition": precondition, "inject": inject}
        if facts:
            changes["facts"] = facts
        return patch.dict(self.module.SCENARIOS, {key: base._replace(**changes)})

    @staticmethod
    def clean_facts(status):
        return {"lost_jobs": 0, "witness_consistent": True, "operator_audit_clean": True}

    def assert_not_counted_record(self, record, kind, claim, lane):
        self.assertEqual(set(record), RECORD_KEYS)
        self.assertEqual((record["scenario"], record["claim"], record["lane_id"]), (kind, claim, lane))
        self.assertIs(record["precondition_met"], False)
        self.assertEqual(record["injected_unix"], 0)
        self.assertIsNone(record["converged_unix"])
        self.assertIn("fail", record["exit_gate"])

    def test_inj12_precondition_not_met_never_injects(self):
        self.module.PRECONDITION_TIMEOUT_S = TIMEOUT_PATH_S
        injected = []
        claim = self.arrange("INJ-01", fake=False)
        with self.scenario(lambda status: False, lambda ctl: injected.append(1)):
            rc, output = self.run_driver(["--mode", "fault", "--scenario", "INJ-01"])
        self.assertEqual(injected, [])
        self.assertEqual(rc, 3, output)
        self.assertIn("NOT_COUNTED", output)
        self.assertNotIn("PASS", output)
        (record,) = self.records()
        self.assert_not_counted_record(record, "core_kill", claim, "lane-7")
        self.assertNotIn(DOCTOR, self.calls())
        # Real mode never installs: it requires the J14 freeze to be active already.
        self.assertEqual(self.calls()[:3], [FREEZE_STATUS, lane_open("INJ-01"), submit("INJ-01")])

    def test_fault_record_keys_match_domain(self):
        injected = []
        claim = self.arrange("INJ-01", fake=False)
        with self.scenario(lambda status: True, lambda ctl: injected.append(1), self.clean_facts):
            rc, output = self.run_driver(["--mode", "fault", "--scenario", "INJ-01"])
        self.assertEqual((rc, injected), (0, [1]), output)
        (record,) = self.records()
        self.assertEqual(set(record), RECORD_KEYS)
        self.assertEqual(record["scenario"], "core_kill")
        self.assertEqual((record["claim"], record["lane_id"]), (claim, "lane-7"))
        self.assertEqual(record["exit_gate"], "pass")
        self.assertIs(record["precondition_met"], True)
        self.assertIsInstance(record["converged_unix"], int)
        self.reset()
        self.module.PRECONDITION_TIMEOUT_S = TIMEOUT_PATH_S
        with self.scenario(lambda status: False, lambda ctl: None):
            self.run_driver(["--mode", "fault", "--scenario", "INJ-01"])
        self.assertEqual(set(self.records()[0]), RECORD_KEYS)

    def test_exit_gate_fail_preserves_scene_and_exits_4(self):
        # doctor --exit-gate exits 3 on Fail; thala-ctl then heads its output REFUSED.
        self.arrange("INJ-01", fake=False)
        self.answers[" ".join(DOCTOR)] = refused(json.dumps({"view": {}, "verdict": {"fail": {"reasons": ["x=1"]}}}))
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
                     ["--mode", "fault", "--scenario", "INJ-11"], ["--mode", "x"],
                     ["--mode", "fault", "--scenario", "INJ-01", "--run-id", "../r1"],
                     ["--mode", "fault", "--scenario", "INJ-01", "--run-id", "-r"],
                     ["--mode", "fault", "--scenario", "INJ-01", "--run-id", "r" * 65]):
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

    def test_inj02_convergence_uses_durable_closure_and_drain_facts(self):
        readback = {"closure": "reject", "jobs": [
            {"state": "terminal", "terminal_collected": 1},
            {"state": "terminal", "terminal_collected": 1}]}
        drain = {"active_jobs": 0, "pending_git_operations": 0}
        self.assertTrue(self.module._inj02_converged(readback, drain))
        self.assertFalse(self.module._inj02_converged(
            {**readback, "closure": None}, drain))
        self.assertFalse(self.module._inj02_converged(
            {"closure": "reject", "jobs": [
                {"state": "terminal", "terminal_collected": 0}]}, drain))
        self.assertFalse(self.module._inj02_converged(readback, {**drain, "active_jobs": 1}))
        self.assertFalse(self.module._inj02_converged(readback, {**drain, "pending_git_operations": 1}))

    def test_fake_rehearsal_routes_to_shared_t0_journey(self):
        # S-13 no longer installs a bundle into the caller's existing runtime.
        # The shared journey owns J13..J26 and all disposable resources.
        # Cargo invokes this suite with -I, so sibling discovery must be explicit.
        with patch.object(sys, 'path', [str(DRIVER.parent), *sys.path]), \
             patch('m5_t0.main', return_value=4) as shared:
            rc, output = self.run_driver(["--mode", "rehearsal", "--fake",
                "--release-image", "R", "--test-image", "T",
                "--parallel-window-secs", "120", "--smoke"])
        self.assertEqual(rc, 4, output)  # Propagate failed journey, never observe-only PASS.
        forwarded = shared.call_args.args[0]
        self.assertEqual(forwarded[:6], ['--case', 'F-T0-1', '--release', 'R', '--test', 'T'])
        self.assertIn('--smoke', forwarded)
        self.assertEqual(self.calls(), [])

    def test_trial_fake_is_refused(self):
        for args in (["--mode", "trial", "--fake"],):
            with self.subTest(args=args):
                self.write_bundle(fake=False)
                self.log.unlink(missing_ok=True)
                rc, output = self.run_driver(args)
                self.assertEqual(rc, 4)
                self.assertIn("FAILED", output)
                self.assertNotIn("OK ", output)
                self.assertEqual(self.calls(), [])
                self.assertFalse(self.out.exists())

    def test_unimplemented_scenarios_fail_without_injection_or_evidence(self):
        # Placeholder scenarios must FAIL, not end as NOT_COUNTED evidence. Without
        # --fake no injection body exists yet; with --fake only scenarios whose
        # precondition readback exists may go on (to NOT_COUNTED or FAILED).
        implemented = {key for key, scenario in self.module.SCENARIOS.items() if scenario.precondition}
        self.assertEqual(implemented, {"INJ-01", "INJ-02"})
        runs = [(key, []) for key in self.module.CASES]
        runs += [(key, ["--fake"]) for key in self.module.CASES if key not in implemented | {"INJ-03", "INJ-04", "INJ-05", "INJ-06", "INJ-07", "INJ-08", "INJ-09", "INJ-10"}]
        self.write_bundle(fake=True)
        for key, extra in runs:
            with self.subTest(scenario=key, extra=extra):
                self.reset()
                rc, output = self.run_driver(["--mode", "fault", "--scenario", key, *extra])
                self.assertEqual(rc, 4)
                self.assertIn(f"FAILED {key}", output)
                self.assertNotIn("NOT_COUNTED", output)
                self.assertEqual(self.calls(), [])
                self.assertFalse(self.out.exists())

    def test_inj12_cohort_active_queues_inj02_before_any_mutation(self):
        self.arrange("INJ-02", fake=True, claims=[
            claim_view("cohort-1"), claim_view("coverage-1", lane="lane-3"),
            claim_view("done-1", closed=True)])
        rc, output = self.run_driver(["--mode", "fault", "--fake", "--scenario", "INJ-02"])
        self.assertEqual(rc, 3, output)
        self.assertIn("QUEUED INJ-02", output)
        for token in ("NOT_COUNTED", "PASS", "OK "):
            self.assertNotIn(token, output)
        # Only the status readback: no freeze install, lane, claim or injection.
        self.assertEqual(self.calls(), [STATUS])
        (record,) = self.records()
        self.assert_not_counted_record(record, "daemon_kill", "", "")
        self.assertFalse(self.claims_dir.exists())

    def test_cohort_gate_ignores_lane_and_closed_claims(self):
        self.arrange("INJ-02", fake=True, claims=[
            claim_view("coverage-1", lane="lane-3"), claim_view("done-1", closed=True)])
        with patch.object(self.module, '_run_recovery', return_value=3) as recovery:
            rc, output = self.run_driver(["--mode", "fault", "--fake", "--scenario", "INJ-02"])
        self.assertEqual(rc, 3, output)
        self.assertNotIn("QUEUED", output)
        recovery.assert_called_once()
        self.assertEqual(self.calls(), [STATUS])

    def test_inj01_is_not_gated_by_cohort_claims(self):
        self.module.PRECONDITION_TIMEOUT_S = TIMEOUT_PATH_S
        self.arrange("INJ-01", fake=True, claims=[claim_view("cohort-1")])
        rc, output = self.run_driver(["--mode", "fault", "--fake", "--scenario", "INJ-01"])
        self.assertEqual(rc, 3, output)
        self.assertNotIn("QUEUED", output)
        self.assertEqual(self.calls()[0], FREEZE_STATUS)

    def test_fake_installs_test_freeze_opens_lane_and_submits_injection_claim(self):
        self.module.PRECONDITION_TIMEOUT_S = TIMEOUT_PATH_S
        claim = self.arrange("INJ-01", fake=True)
        self.answers[" ".join(STATUS)] = ok_json({"claims": [claim_view(claim, lane="lane-7", running=["j-plan"])],
                                                  "runtime": {"gates": []}, "degraded": False})
        self.answers[" ".join(inspect(claim, "j-plan@1"))] = inspected("planner", LAUNCHED)
        rc, output = self.run_driver(["--mode", "fault", "--fake", "--scenario", "INJ-01"])
        self.assertEqual(rc, 3, output)
        self.assertIn("NOT_COUNTED INJ-01", output)
        calls = self.calls()
        self.assertEqual(calls[:8], [FREEZE_STATUS, FREEZE_INSTALL, FREEZE_STATUS, INTAKE_OPEN, STATUS,
                                     lane_open("INJ-01"), submit("INJ-01"), STATUS])
        freeze_template = json.loads((DRIVER.parent / "fixtures" / "m5-fault-gate" /
                                      "freeze-template.json").read_text(encoding="utf-8"))
        self.assertIn({"command": "exec intake open", "flag_names": [], "kinds": []},
                      freeze_template["command_map"])
        for command in ("exec doctor", "exec intake", "exec intervene unclassified",
                        "exec trial freeze", "exec trial lane open", "exec trial reservation"):
            self.assertIn({"command": command, "flag_names": [], "kinds": []},
                          freeze_template["command_map"])
        self.assertIn({"command": "exec submit", "flag_names": [], "kinds": ["submission"]},
                      freeze_template["command_map"])
        self.assertIn({"command": "exec cancel", "flag_names": [],
                       "kinds": ["manual_retry", "takeover"]}, freeze_template["command_map"])
        self.assertIn({"command": "exec drain", "flag_names": [], "kinds": []},
                      freeze_template["command_map"])
        self.assertIn({"command": "exec drain", "flag_names": ["--reason", "--reopen"],
                       "kinds": ["manual_retry"]}, freeze_template["command_map"])
        self.assertIn({"command": "exec release install", "flag_names": [],
                       "kinds": ["manual_git_fix", "bypass_override"]}, freeze_template["command_map"])
        self.assertIn({"command": "exec release promote", "flag_names": [],
                       "kinds": ["manual_git_fix", "bypass_override"]}, freeze_template["command_map"])
        self.assertNotIn(DOCTOR, calls)
        self.assert_not_counted_record(self.records()[0], "core_kill", claim, "lane-7")
        path = self.claims_dir / f"{claim}.json"
        self.assertEqual(path.stat().st_mode & 0o777, 0o644)
        self.assertEqual(self.claims_dir.stat().st_mode & 0o777, 0o755)
        record = json.loads(path.read_text(encoding="utf-8"))
        template = json.loads(CLAIM_TEMPLATE.read_text(encoding="utf-8"))
        self.assertEqual((record["claim"], record["issue"], record["repo"], record["target_branch"]),
                         (claim, "inject/INJ-01", "repo", "m5-inject"))
        self.assertEqual(record["authorization"]["measurement_freeze"], DIGEST)
        route_models = [
            {"harness": "claude", "model": "claude-haiku-5-5"},
            {"harness": "claude", "model": "claude-sonnet-5-5"},
        ]
        self.assertEqual(record["authorization"]["allowed_agent_models"], route_models)
        self.assertEqual(record["spec"]["jev_fields"]["agent_model_context"], route_models)
        self.assertEqual((record["spec"]["id"], record["budget"]["id"], record["budget"]["owner"]),
                         (f"spec-{claim}", f"budget-{claim}", {"claim": claim}))
        # INJ-01 substitutes only the M5 Haiku-builder / frozen-reviewer pair.
        for key in ("workflow", "spec", "authorization", "budget"):
            for field, value in template[key].items() if isinstance(template[key], dict) else ():
                if field not in ("id", "owner", "measurement_freeze", "goal") \
                        and not (key == "spec" and field == "jev_fields") \
                        and not (key == "authorization" and field in
                                 ("allowed_agent_models", "api_fallback", "allowed_git_operations")):
                    self.assertEqual(record[key][field], value, (key, field))
        self.assertEqual(record["authorization"]["api_fallback"], "allowed_after_subscriptions")
        self.assertEqual(record["workflow"], template["workflow"])
        self.assertEqual(record["spec"]["goal"],claim)

    def test_other_injection_claims_pin_the_frozen_reviewer_context(self):
        claim = self.arrange("INJ-02", fake=True)
        with patch.dict(os.environ, self.env, clear=True):
            bundle = self.module._load_bundle(True)
            with patch.object(self.module, "_ctl", return_value=(
                    0, self.module.OK_HEADING, json.dumps({"claim": claim}))):
                submitted = self.module._submit_claim(str(self.ctl), bundle, "INJ-02", "lane-7", "r1")
        self.assertEqual(submitted, claim)
        record = json.loads((self.claims_dir / f"{claim}.json").read_text(encoding="utf-8"))
        expected = [
            {"harness": "claude", "model": "claude-haiku-5-5"},
            {"harness": "claude", "model": "claude-sonnet-5-5"},
        ]
        self.assertEqual(record["authorization"]["allowed_agent_models"], expected)
        self.assertEqual(record["spec"]["jev_fields"]["agent_model_context"], expected)
        self.assertIn("create_candidate_ref", record["authorization"]["allowed_git_operations"])
        plan = self.module._injection_plan(claim)
        self.assertEqual(plan["required_closing_operations"], ["create_candidate_ref"])
        self.assertIn('sys.modules["m5_inj_candidate"]', self.module.WORKTREE_EXEC_PASS_PROBE)

    def test_builder_running_without_reservation_never_injects(self):
        claim = self.arrange('INJ-01',fake=True)
        view = claim_view(claim,lane='lane-7',running=['j1'])
        job = dict(job_id='j1',attempt=1,claim_id=claim,persona='builder',state='launched',
                   agent_harness='claude',agent_model='claude-haiku-5-5',pid=123,
                   generation=1,process_start_time=1,nonce='job',runtime_instance_id='instance')
        data = dict(jobs=[job],instance='instance',daemon={},core=dict(pid=42,process_start_time=2,
                    nonce='core',build='a'*64,runtime_instance_id='instance'),ledger=[])
        self.assertIsNone(self.module._core_builder(claim,{'claims':[view]},data))

    def test_precondition_needs_a_launched_job_of_the_scenario_persona(self):
        for label, persona, state, answer in (
                ('ready builder','builder','ready',None),
                ('terminal builder','builder',{'terminal':{'collected':False}},None),
                ('launched reviewer','reviewer',LAUNCHED,None),
                ('collected between reads',None,None,refused('找不到指定 job'))):
            with self.subTest(label=label):
                claim = 'own'
                self.answers[' '.join(inspect(claim,'j1@1'))] = answer or inspected(persona,state)
                self.responses.write_text(json.dumps(self.answers))
                status = {'claims':[claim_view(claim,lane='lane-7',running=['j1'])]}
                with patch.dict(os.environ,self.env,clear=True):
                    readback = self.module.Readback(str(self.ctl),claim,status)
                    self.assertFalse(self.module._persona_running('builder')(readback))

    def test_fake_requires_generated_bundle_before_any_call(self):
        cases = (("no marker", {"fake": False}),
                 ("marker for another freeze", {"fake": False, "marker": {"generator": "thala-m5-fake-freeze",
                                                                         "freeze_digest": "e" * 64}}),
                 ("marker from another generator", {"fake": False, "marker": {"generator": "owner",
                                                                             "freeze_digest": DIGEST}}))
        for label, bundle in cases:
            with self.subTest(label):
                self.reset()
                self.arrange("INJ-01", fake=True)
                self.write_bundle(**bundle)
                rc, output = self.run_driver(["--mode", "fault", "--fake", "--scenario", "INJ-01"])
                self.assertEqual(rc, 4, output)
                self.assertIn("FAILED", output)
                self.assertEqual(self.calls(), [])
                self.assertFalse(self.out.exists())
                self.assertFalse(self.claims_dir.exists())
        for label, change in (("no THALA_HOST_ROOT", lambda: self.env.pop("THALA_HOST_ROOT")),
                              ("unreadable freeze", lambda: (self.bundle_dir / "freeze.json").write_text("{"))):
            with self.subTest(label):
                self.reset()
                self.arrange("INJ-01", fake=True)
                change()
                rc, output = self.run_driver(["--mode", "fault", "--fake", "--scenario", "INJ-01"])
                self.assertEqual(rc, 4, output)
                self.assertEqual(self.calls(), [])

    def test_real_mode_refuses_fake_bundle_and_needs_its_freeze_active(self):
        cases = (("fake bundle", True, ok_text(FREEZE_LINE), []),
                 ("no active freeze", False, ok_text("none"), [FREEZE_STATUS]),
                 ("another active freeze", False, ok_text(f"freeze={'e' * 64} installed_unix=1"), [FREEZE_STATUS]))
        for label, fake, status, calls in cases:
            with self.subTest(label):
                self.reset()
                self.arrange("INJ-01", fake=fake)
                self.answers[" ".join(FREEZE_STATUS)] = status
                with self.scenario(lambda status: True, lambda ctl: None, self.clean_facts):
                    rc, output = self.run_driver(["--mode", "fault", "--scenario", "INJ-01"])
                self.assertEqual(rc, 4, output)
                self.assertIn("FAILED", output)
                self.assertEqual(self.calls(), calls)

    def test_fake_never_replaces_another_active_freeze(self):
        self.arrange("INJ-01", fake=True)
        self.answers[" ".join(FREEZE_STATUS)] = ok_text(f"freeze={'e' * 64} installed_unix=1")
        rc, output = self.run_driver(["--mode", "fault", "--fake", "--scenario", "INJ-01"])
        self.assertEqual(rc, 4, output)
        self.assertEqual(self.calls(), [FREEZE_STATUS])

    def test_fake_intake_reopens_drain_through_cli_and_reads_back_both_gates(self):
        self.module.PRECONDITION_TIMEOUT_S = TIMEOUT_PATH_S
        self.arrange("INJ-01", fake=True)
        self.answers["__after_intake_open__"] = ok_json({"claims": [], "runtime": {"gates": [
            {"reason": "drain", "closed_seq": None}]}})
        self.answers["__after_drain_reopen__"] = ok_json({"claims": [], "runtime": {"gates": [
            {"reason": "intake_closed", "closed_seq": 4}, {"reason": "drain", "closed_seq": 5}]}})
        self.answers[" ".join(STATUS)] = ok_json({"claims": [], "runtime": {"gates": []}})
        self.answers["exec drain --reopen --reason operator"] = ok_text("drain 已重開")
        with self.scenario(lambda status: False, lambda ctl: None):
            rc, _ = self.run_driver(["--mode", "fault", "--fake", "--scenario", "INJ-01"])
        self.assertEqual(self.calls()[:9], [FREEZE_STATUS, FREEZE_INSTALL, FREEZE_STATUS, INTAKE_OPEN,
                                           STATUS, ["exec", "drain", "--reopen", "--reason", "operator"],
                                           STATUS, lane_open("INJ-01"), submit("INJ-01")])
        self.assertNotEqual(rc, 0)

    def test_failed_install_lane_or_submit_stops_the_flow(self):
        cases = (("install refused", FREEZE_INSTALL, refused("REFUSED tier 表不符"),
                  [FREEZE_STATUS, FREEZE_INSTALL]),
                 ("install without its OK line", FREEZE_INSTALL, ok_text("OK freeze=" + "e" * 64 + " x"),
                  [FREEZE_STATUS, FREEZE_INSTALL]),
                 ("still no active freeze", FREEZE_STATUS, ok_text("none"),
                  [FREEZE_STATUS, FREEZE_INSTALL, FREEZE_STATUS]),
                 ("intake open refused", INTAKE_OPEN, refused("REFUSED intake"),
                  [FREEZE_STATUS, FREEZE_INSTALL, FREEZE_STATUS, INTAKE_OPEN]),
                 ("intake readback remains closed", STATUS,
                  ok_json({"claims": [], "runtime": {"gates": [{"reason": "intake_closed", "closed_seq": None}]}}),
                  [FREEZE_STATUS, FREEZE_INSTALL, FREEZE_STATUS, INTAKE_OPEN, STATUS]),
                 ("lane refused", lane_open("INJ-01"), refused("REFUSED 沒有 active 凍結"),
                  [FREEZE_STATUS, FREEZE_INSTALL, FREEZE_STATUS, INTAKE_OPEN, STATUS, lane_open("INJ-01")]),
                 ("submit refused", submit("INJ-01"), refused("REFUSED target 不在白名單"),
                  [FREEZE_STATUS, FREEZE_INSTALL, FREEZE_STATUS, INTAKE_OPEN, STATUS, lane_open("INJ-01"), submit("INJ-01")]),
                 ("submit of another claim", submit("INJ-01"), ok_json({"claim": "other"}),
                  [FREEZE_STATUS, FREEZE_INSTALL, FREEZE_STATUS, INTAKE_OPEN, STATUS, lane_open("INJ-01"), submit("INJ-01")]))
        for label, command, answer, calls in cases:
            with self.subTest(label):
                self.reset()
                self.arrange("INJ-01", fake=True)
                self.answers[" ".join(command)] = answer
                rc, output = self.run_driver(["--mode", "fault", "--fake", "--scenario", "INJ-01"])
                self.assertEqual(rc, 4, output)
                self.assertIn("FAILED", output)
                self.assertNotIn("NOT_COUNTED", output)
                self.assertEqual(self.calls(), calls)
                if command == submit('INJ-01'):
                    # The installed shim is retained for diagnosis, with failed
                    # (never converged) evidence even when submit was refused.
                    record, = self.records()
                    self.assertFalse(record['precondition_met'])
                    self.assertIsNone(record['converged_unix'])
                else:
                    self.assertFalse(self.out.exists())

    def test_lane_needs_exactly_one_owner_signoff_for_the_scenario(self):
        batch = {"subject": "lane_open", "subject_ref": "INJ-01", "note": "batch", "signed_date": "2026-10-20"}
        for label, signoffs in (("missing", [dict(batch, subject_ref="INJ-02", signoff_id="so-inj-02")]),
                                ("other subject", [dict(batch, subject="issue_skip", signoff_id="so-inj-01")]),
                                ("duplicate", [dict(batch, signoff_id="so-inj-01"), dict(batch, signoff_id="so-x")])):
            with self.subTest(label):
                self.reset()
                self.arrange("INJ-01", fake=True)
                self.write_bundle(fake=True, signoffs=signoffs)
                rc, output = self.run_driver(["--mode", "fault", "--fake", "--scenario", "INJ-01"])
                self.assertEqual(rc, 4, output)
                self.assertIn("lane_open", output)
                self.assertEqual(self.calls(), [FREEZE_STATUS, FREEZE_INSTALL, FREEZE_STATUS, INTAKE_OPEN, STATUS])

    def test_unreadable_status_fails_closed_instead_of_skipping_the_queue(self):
        for label, answer in (("not json", ok_text("monitor 暫不可用")),
                              ("no claims list", ok_json({"runtime": {}})),
                              ("claim without closed", ok_json({"claims": [{"claim": "c"}]})),
                              ("status failed", {"rc": 4, "stdout": "FAILED thala 或 Docker 命令失敗\n"})):
            with self.subTest(label):
                self.reset()
                self.arrange("INJ-02", fake=True)
                self.answers[" ".join(STATUS)] = answer
                rc, output = self.run_driver(["--mode", "fault", "--fake", "--scenario", "INJ-02"])
                self.assertEqual(rc, 4, output)
                self.assertNotIn("QUEUED", output)
                self.assertEqual(self.calls(), [STATUS])
                self.assertFalse(self.out.exists())

    def test_thala_ctl_wrapped_json_is_read_through_surrounding_diagnostics(self):
        body = "  提醒：stderr 在前\n  {\n    \"claim\": \"c\"\n  }\n  ops hook 補簽延後\n"
        self.assertEqual(self.module._json_body(body), {"claim": "c"})
        self.assertIsNone(self.module._json_body("  OK lane=lane-1\n"))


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
        self.assertIn("core-ready 逾時", stdout)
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
        self.docker.spec["inside"] = {"block": True}
        execute = self.module._Run.exec

        def exec_with_inside_timeout(run, mode, *args, **kwargs):
            # Pin/boot/prepare retain their normal guards; only the deliberately
            # blocked inside command is subject to the timeout being tested.
            if mode == "inside":
                with patch.object(self.module, "CONTAINER_TIMEOUT_S", 0.5):
                    return execute(run, mode, *args, **kwargs)
            return execute(run, mode, *args, **kwargs)

        with patch.object(self.module._Run, "exec", exec_with_inside_timeout):
            rc, stdout, _ = self.run_host()
        self.assertEqual(len(self.calls_for("inside")), 1)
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


INJ12 = "F-INJ-12 m5_inj12_precondition_not_met_means_not_counted_as_pass"
INJ12_DIGEST = "f" * 64
GENERATOR_PATH = "/usr/local/libexec/thala-m5-fake-freeze"
FLOW12 = (["image inspect"] * 2 + ["volume create"] * 4
          # R105-F10：prepare 後讀 image 預設設定並寫入 tier 同源的 daemon.json（多一個拋棄式容器）。
          + ["boot", "init-ready", "stop", "rm", "prepare", "config", "generate", "boot", "core-ready"]
          + ["runtime-pids"] * 4 + ["rm -f"] * 4 + ["volume rm"] * 4)
COHORT = "m5-inj12-cohort"
INJECT01 = "inject-inj-01-inj12-not-counted"
# Fake trial driver for the F-INJ-12 host: logs argv, environment and the bundle it
# would install, then writes the configured JSONL record and output.
FAKE_DRIVER = r'''import json, os, pathlib, sys
STATE = pathlib.Path(@STATE@)
args = sys.argv[1:]
scenario = args[args.index("--scenario") + 1]
out = pathlib.Path(args[args.index("--out") + 1])
run_id = args[args.index("--run-id") + 1]
bundle = pathlib.Path(os.environ.get("THALA_HOST_ROOT", "/nonexistent")) / "config" / "m5-exit"
with (STATE / "driver-calls.jsonl").open("a") as log:
    log.write(json.dumps({"argv": args, "container": os.environ.get("THALA_CONTAINER"),
                          "root": os.environ.get("THALA_HOST_ROOT"),
                          "bundle": sorted(path.name for path in bundle.glob("*"))}) + "\n")
spec = json.loads((STATE / "driver-spec.json").read_text())[scenario]
for record in spec.get("records", []):
    (out / "faults").mkdir(parents=True, exist_ok=True)
    with (out / "faults" / (run_id + ".jsonl")).open("a") as target:
        target.write(json.dumps(record) + "\n")
sys.stdout.write(spec.get("stdout", ""))
sys.stderr.write(spec.get("stderr", ""))
sys.exit(spec["rc"])
'''
# Fake thala-ctl for the F-INJ-12 host (the driver it would run is faked above).
FAKE_HOST_CTL = r'''#!@PYTHON@ -ISB
import json, os, pathlib, sys
STATE = pathlib.Path(@STATE@)
args = sys.argv[1:]
cohort = pathlib.Path(os.environ.get("THALA_HOST_ROOT", "/nonexistent")) / "config/m5-inject/m5-inj12-cohort.json"
with (STATE / "ctl-calls.jsonl").open("a") as log:
    log.write(json.dumps({"argv": args, "container": os.environ.get("THALA_CONTAINER"),
                          "cohort": json.loads(cohort.read_text()) if cohort.exists() else None}) + "\n")
entry = json.loads((STATE / "ctl-spec.json").read_text()).get(" ".join(args))
if entry is None:
    sys.exit(99)
if isinstance(entry, list):
    counts = STATE / "ctl-counts.json"
    seen = json.loads(counts.read_text()) if counts.exists() else {}
    index = seen.get(" ".join(args), 0)
    seen[" ".join(args)] = index + 1
    counts.write_text(json.dumps(seen))
    entry = entry[min(index, len(entry) - 1)]
sys.stdout.write(entry["stdout"])
sys.exit(entry["rc"])
'''


def git_env(home):
    return {"PATH": os.defpath, "HOME": str(home), "GIT_CONFIG_NOSYSTEM": "1", "GIT_CONFIG_GLOBAL": "/dev/null",
            "GIT_AUTHOR_NAME": "Test", "GIT_AUTHOR_EMAIL": "test@example.invalid",
            "GIT_COMMITTER_NAME": "Test", "GIT_COMMITTER_EMAIL": "test@example.invalid"}


def source_repo(root):
    """A host checkout whose HEAD tree stands in for the image source tree."""
    repo = root / "source"
    repo.mkdir()
    env = git_env(root)
    for args in (["init", "-q", "-b", "main"],):
        subprocess.run(["git", "-C", str(repo), *args], env=env, check=True)
    (repo / "src").mkdir()
    (repo / "src" / "lib.rs").write_text("// source\n", encoding="utf-8")
    (repo / "README.md").write_text("fixture\n", encoding="utf-8")
    subprocess.run(["git", "-C", str(repo), "add", "."], env=env, check=True)
    subprocess.run(["git", "-C", str(repo), "commit", "-q", "-m", "source"], env=env, check=True)
    tree = subprocess.run(["git", "-C", str(repo), "rev-parse", "HEAD^{tree}"], env=env, check=True,
                          capture_output=True, text=True).stdout.strip()
    return repo, tree


def queued_record():
    return {"run_id": "inj12-queued", "scenario": "daemon_kill", "lane_id": "", "claim": "",
            "injected_unix": 0, "precondition_met": False, "converged_unix": None,
            "exit_gate": {"fail": {"reasons": ["cohort active claim 1 張，排隊"]}}, "lost_jobs": 0,
            "witness_consistent": False, "operator_audit_clean": False}


def not_counted_record():
    return dict(queued_record(), run_id="inj12-not-counted", scenario="core_kill", lane_id="lane-7",
                claim=INJECT01, exit_gate={"fail": {"reasons": ["precondition 未滿足"]}})


class AlignCapabilityTiersTests(unittest.TestCase):
    """b0tier：預設 tier 表改由 scheduling.json 推導後，align 仍須得到 fixture 凍結的 tier_set。"""

    def test_default_generator_output_aligns_to_frozen_tier_set(self):
        spec = importlib.util.spec_from_file_location("m5_fault_gate_align", FAULT_GATE)
        module = importlib.util.module_from_spec(spec)
        spec.loader.exec_module(module)
        generator = FAULT_GATE.parents[1] / "generate-default-config.py"
        with tempfile.TemporaryDirectory() as temp_dir:
            output = Path(temp_dir) / "daemon.json"
            result = subprocess.run([sys.executable, "-I", str(generator), str(FAULT_GATE.parents[2] / "crates" / "thala-daemon" / "harness"), str(output)],
                                    capture_output=True, text=True, check=False)
            self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
            config = json.loads(output.read_text(encoding="utf-8"))
        module.align_capability_tiers(config)
        frozen = module._fixture("freeze-template.json")["measurement_input"]["tier_set"]
        self.assertEqual(config["capability_tiers"], frozen)


class FaultGateInj12HostTests(unittest.TestCase):
    """F-INJ-12 host side: PASS only after INJ-02 queued and INJ-01 stayed NOT_COUNTED."""

    def setUp(self):
        temporary = tempfile.TemporaryDirectory()
        self.addCleanup(temporary.cleanup)
        self.root = Path(temporary.name)
        self.docker = FakeDocker(self.root)
        self.home = self.root / "home"
        self.home.mkdir()
        self.env = {"PATH": str(self.docker.bin) + os.pathsep + os.defpath, "HOME": str(self.home)}
        self.repo, self.tree = source_repo(self.root)
        labels = {"org.opencontainers.image.revision": self.tree}
        self.docker.spec["images"] = {
            "release:tag": {"id": IMAGE_ID, "flavor": "ci-release", "labels": labels},
            "test:tag": {"id": TEST_IMAGE_ID, "flavor": "ci-test", "labels": labels}}
        self.docker.spec.update({
            "init-ready": {"stdout": "OK F-INJ-12 init-ready\n"},
            "prepare": {"stdout": f"F-INJ-12 base={'e' * 40} tree={self.tree}\nOK F-INJ-12 prepare\n"},
            "core-ready": {"stdout": "OK F-INJ-12 core-ready\n"},
            "runtime-pids": {"stdout": "F-INJ-12 runtime thala-core=101 thala-daemon=102\n"
                                       "OK F-INJ-12 runtime-pids\n"},
            # R105-F10：F-INJ-12 先安裝凍結，cohort claim 綁定其 digest 並對應第一個登記 issue。
            "generate": {"stdout": json.dumps({
                **{name: {"generated": name} for name in (
                    "price-table.json", "signoffs.json",
                    "preflight-20261030T000000Z.json", "fake-bundle.json")},
                "freeze.json": {"generated": "freeze.json", "freeze_digest": INJ12_DIGEST},
                "issues.json": [{"issue": {"repo": "repo", "issue": "1"}}]})}})
        self.driver = self.root / "fake-driver.py"
        self.driver.write_text(FAKE_DRIVER.replace("@STATE@", repr(str(self.root))), encoding="utf-8")
        self.ctl = self.root / "fake-thala-ctl"
        self.ctl.write_text(FAKE_HOST_CTL.replace("@PYTHON@", sys.executable)
                            .replace("@STATE@", repr(str(self.root))), encoding="utf-8")
        self.ctl.chmod(0o700)
        self.driver_spec = {
            "INJ-02": {"rc": 3, "stderr": "QUEUED INJ-02 cohort active claim 1 張，排隊，未注入\n",
                       "records": [queued_record()]},
            "INJ-01": {"rc": 3, "stderr": "NOT_COUNTED INJ-01 precondition 未滿足，未注入\n",
                       "records": [not_counted_record()]}}
        status = {"claims": [{"claim": COHORT, "closed": False},
                             {"claim": INJECT01, "closed": False, "lane": "lane-7"}],
                  "runtime": {"gates": []}}
        self.ctl_spec = {
            "exec intake open": {"rc": 0, "stdout": "OK thala 命令完成\nintake 已開放\n"},
            "exec trial freeze install --file /etc/thala/m5-exit/freeze.json": {
                "rc": 0, "stdout": f"OK thala 命令完成\n  OK freeze={INJ12_DIGEST} installed\n"},
            f"exec submit --file /etc/thala/m5-inject/{COHORT}.json": {
                "rc": 0, "stdout": "OK thala 命令完成\n  {\n    \"claim\": \"m5-inj12-cohort\"\n  }\n"},
            "exec status --json": {"rc": 0, "stdout": "OK thala 命令完成\n" + "".join(
                "  " + line + "\n" for line in json.dumps(status, indent=2).splitlines())}}
        spec = importlib.util.spec_from_file_location("m5_fault_gate", FAULT_GATE)
        self.module = importlib.util.module_from_spec(spec)
        spec.loader.exec_module(self.module)
        self.module.READY_POLL_S = 0
        self.module.REPO_ROOT = self.repo
        self.module.DRIVER = self.driver
        self.module.THALA_CTL = self.ctl

    def run_host(self):
        self.docker.reset()
        self.docker.write_spec()
        for name in ("driver-calls.jsonl", "ctl-calls.jsonl", "ctl-counts.json"):
            (self.root / name).unlink(missing_ok=True)
        (self.root / "driver-spec.json").write_text(json.dumps(self.driver_spec), encoding="utf-8")
        (self.root / "ctl-spec.json").write_text(json.dumps(self.ctl_spec), encoding="utf-8")
        stdout, stderr = io.StringIO(), io.StringIO()
        with contextlib.ExitStack() as stack:
            stack.enter_context(patch.dict(os.environ, self.env, clear=True))
            stack.enter_context(patch.object(tempfile, "tempdir", str(self.root)))
            stack.enter_context(contextlib.redirect_stdout(stdout))
            stack.enter_context(contextlib.redirect_stderr(stderr))
            rc = self.module.host("release:tag", "test:tag", "F-INJ-12")
        return rc, stdout.getvalue(), stderr.getvalue()

    def logged(self, name):
        path = self.root / name
        return [json.loads(line) for line in path.read_text().splitlines()] if path.exists() else []

    def calls_for(self, step):
        return [argv for name, argv in zip(self.docker.steps(), self.docker.argv()) if name == step]

    def assert_failed(self, rc, stdout):
        self.assertNotEqual(rc, 0)
        self.assertIn("FAIL " + INJ12, stdout)
        self.assertNotIn("PASS", stdout)
        self.assertEqual(self.docker.live(), {})
        self.assertEqual(self.docker.volumes(), [])

    def test_inj12_host_full_flow_passes_only_after_both_driver_runs(self):
        rc, stdout, stderr = self.run_host()
        self.assertEqual(rc, 0, stdout + stderr)
        self.assertIn(f"PASS {INJ12} image_id={IMAGE_ID} test_id={TEST_IMAGE_ID} queued=INJ-02 "
                      "not_counted=INJ-01 lane=lane-7", stdout)
        self.assertEqual(self.docker.steps(), FLOW12)
        self.assertEqual([argv[-1] for argv in self.calls_for("image inspect")], ["release:tag", "test:tag"])
        boots = self.calls_for("boot")
        name = boots[0][boots[0].index("--name") + 1]
        for boot in boots:
            self.assertEqual(boot[-1], IMAGE_ID)
            self.assertNotIn("--entrypoint", boot)
            binds = [boot[i + 1] for i, arg in enumerate(boot) if arg == "--mount" and "type=bind" in boot[i + 1]]
            self.assertEqual(len(binds), 1)
            self.assertRegex(binds[0], r"^type=bind,src=.+/host/config,dst=/etc/thala,readonly$")
        (prepare,) = self.calls_for("prepare")
        self.assertEqual(prepare[:3], ["run", "--rm", "-i"])
        self.assertEqual(prepare[-4:], ["--case", "F-INJ-12", "--tree", self.tree])
        self.assertTrue(all(prepare[i + 1].startswith("type=volume,")
                            for i, arg in enumerate(prepare) if arg == "--mount"))
        # The prepare stdin is a git pack that carries the whole source tree.
        pack = (self.docker.state / "stdin-prepare.bin").read_bytes()
        probe = self.root / "probe"
        subprocess.run(["git", "init", "-q", str(probe)], env=git_env(self.root), check=True)
        subprocess.run(["git", "-C", str(probe), "index-pack", "--stdin"], input=pack,
                       env=git_env(self.root), check=True, capture_output=True)
        listed = subprocess.run(["git", "-C", str(probe), "ls-tree", "-r", "--name-only", self.tree],
                                env=git_env(self.root), check=True, capture_output=True, text=True)
        self.assertEqual(listed.stdout.split(), ["README.md", "src/lib.rs"])
        (generate,) = self.calls_for("generate")
        entrypoint = generate.index("--entrypoint")
        self.assertEqual(generate[entrypoint:entrypoint + 3], ["--entrypoint", GENERATOR_PATH, TEST_IMAGE_ID])
        self.assertEqual(generate[entrypoint + 3:entrypoint + 9],
                         ["--repo-dir", "/git/repo", "--config", "/opt/thala/daemon.default.json",
                          "--preflight-stamp", generate[entrypoint + 8]])
        self.assertRegex(generate[-1], r"^\d{8}T\d{6}Z$")
        self.assertTrue(has_flag(generate, ["--user", "23003:23003"]))
        self.assertTrue(has_flag(generate, ["--mount", f"type=volume,src={name}-git,dst=/git,readonly"]))
        self.assertEqual([arg for arg in generate if arg.startswith("type=")],
                         [f"type=volume,src={name}-git,dst=/git,readonly"])
        templates = json.loads((self.docker.state / "stdin-generate.bin").read_text(encoding="utf-8"))
        fixtures = FAULT_GATE.with_name("fixtures") / "m5-fault-gate"
        self.assertEqual(templates, {
            "freeze": json.loads((fixtures / "freeze-template.json").read_text(encoding="utf-8")),
            "price_table": json.loads((fixtures / "price-table.json").read_text(encoding="utf-8")),
            "signoffs": json.loads((fixtures / "signoffs.json").read_text(encoding="utf-8"))})
        # R105-F10：先以正式命令安裝本次測試凍結（安裝會拒絕未綁定的 open claim），再提交
        # 綁定該凍結、對應第一個登記 issue 的 cohort claim；之後 INJ-02 排隊，INJ-01 不計入。
        ctl_calls = self.logged("ctl-calls.jsonl")
        self.assertEqual([call["argv"] for call in ctl_calls[:4]], [
            ["exec", "intake", "open"], ["exec", "status", "--json"],
            ["exec", "trial", "freeze", "install", "--file", "/etc/thala/m5-exit/freeze.json"],
            ["exec", "submit", "--file", f"/etc/thala/m5-inject/{COHORT}.json"]])
        self.assertEqual(ctl_calls[3]["cohort"]["claim"], COHORT)
        self.assertEqual(ctl_calls[3]["cohort"]["issue"], "1")
        self.assertEqual(ctl_calls[3]["cohort"]["authorization"]["measurement_freeze"], INJ12_DIGEST)
        self.assertTrue(all(call["container"] == name for call in ctl_calls))
        drivers = self.logged("driver-calls.jsonl")
        self.assertEqual([call["argv"][call["argv"].index("--scenario") + 1] for call in drivers],
                         ["INJ-02", "INJ-01"])
        for call in drivers:
            self.assertEqual(call["argv"][:3], ["--mode", "fault", "--fake"])
            self.assertEqual(call["argv"][-2:], ["--thala-ctl", str(self.ctl)])
            self.assertEqual(call["container"], name)
            self.assertIn("fake-bundle.json", call["bundle"])
            self.assertIn("freeze.json", call["bundle"])
        self.assertEqual(len(self.calls_for("rm -f")), 4)
        self.assertEqual(self.docker.live(), {})
        self.assertEqual(self.docker.volumes(), [])
        self.assertFalse(Path(drivers[0]["root"]).exists())

    def test_inj12_driver_outcomes_that_count_inject_or_skip_the_queue_fail(self):
        def change(scenario, **updates):
            def apply(spec):
                spec[scenario].update(updates)
            return apply

        def record(scenario, **updates):
            def apply(spec):
                spec[scenario]["records"] = [dict(spec[scenario]["records"][0], **updates)]
            return apply

        cases = {
            "INJ-02 exits 0": change("INJ-02", rc=0),
            "INJ-02 not queued": change("INJ-02", stderr="NOT_COUNTED INJ-02 precondition 未滿足\n"),
            "INJ-02 queued and passed": change("INJ-02", stdout="PASS\n"),
            "INJ-02 recorded as met": record("INJ-02", precondition_met=True),
            "INJ-02 injected": record("INJ-02", injected_unix=5),
            "INJ-02 submitted a claim": record("INJ-02", claim="inject-inj-02-inj12-queued"),
            "INJ-02 without record": change("INJ-02", records=[]),
            "INJ-02 two records": change("INJ-02", records=[queued_record(), queued_record()]),
            "INJ-01 exits 0": change("INJ-01", rc=0),
            "INJ-01 reports OK": change("INJ-01", stdout="OK INJ-01 收斂 exit-gate=pass\n"),
            "INJ-01 queued": change("INJ-01", stderr="QUEUED INJ-01\n"),
            "INJ-01 recorded as met": record("INJ-01", precondition_met=True),
            "INJ-01 converged": record("INJ-01", converged_unix=9),
            "INJ-01 exit-gate pass": record("INJ-01", exit_gate="pass"),
            "INJ-01 other claim": record("INJ-01", claim="inject-inj-01-other"),
            "INJ-01 without lane": record("INJ-01", lane_id=""),
            "INJ-01 failed": change("INJ-01", rc=4, stderr="FAILED INJ-01 注入動作尚未實作\n", records=[]),
        }
        default = json.dumps(self.driver_spec)
        for label, apply in cases.items():
            with self.subTest(label):
                self.driver_spec = json.loads(default)
                apply(self.driver_spec)
                rc, stdout, _ = self.run_host()
                self.assert_failed(rc, stdout)

    def test_inj12_pid_change_or_unlisted_claims_fail(self):
        pids = "F-INJ-12 runtime thala-core={} thala-daemon=102\nOK F-INJ-12 runtime-pids\n"
        for label, steps in (
                ("Core restarted during INJ-02", [101, 103, 103, 103]),
                ("Core restarted during INJ-01", [101, 101, 101, 104])):
            with self.subTest(label):
                self.docker.spec["runtime-pids"] = [{"stdout": pids.format(pid)} for pid in steps]
                rc, stdout, _ = self.run_host()
                self.assert_failed(rc, stdout)
                self.assertIn("pid 改變", stdout)
        self.docker.spec["runtime-pids"] = {"stdout": pids.format(101)}
        wrapped_status = self.ctl_spec["exec status --json"]
        status_without_inject = {"rc": 0, "stdout": "OK thala 命令完成\n" + json.dumps(
            {"claims": [{"claim": COHORT, "closed": False}]}) + "\n"}
        status_with_inj02 = {"rc": 0, "stdout": "OK thala 命令完成\n" + json.dumps(
            {"claims": [{"claim": COHORT, "closed": False}, {"claim": "inject-inj-02-inj12-queued",
                                                             "closed": False, "lane": "lane-6"}]}) + "\n"}
        for label, status in (("inject claim not under its lane", status_without_inject),
                              ("INJ-02 claim submitted while queued", status_with_inj02)):
            with self.subTest(label):
                self.ctl_spec["exec status --json"] = status
                rc, stdout, _ = self.run_host()
                self.assert_failed(rc, stdout)
        self.ctl_spec["exec status --json"] = wrapped_status

    def test_inj12_cohort_claim_must_be_submitted_and_listed_before_any_driver_run(self):
        self.module.READY_TIMEOUT_S = 0.2
        self.module.READY_POLL_S = 0.05
        for label, key, answer in (
                ("intake open refused", "exec intake open",
                 {"rc": 3, "stdout": "REFUSED thala 命令拒絕\n  REFUSED\n"}),
                ("intake remains closed", "exec status --json",
                 {"rc": 0, "stdout": "OK thala 命令完成\n" + json.dumps({"claims": [], "runtime": {
                     "gates": [{"reason": "intake_closed", "closed_seq": None}]}}) + "\n"}),
                ("submit refused", f"exec submit --file /etc/thala/m5-inject/{COHORT}.json",
                 {"rc": 3, "stdout": "REFUSED thala 命令拒絕\n  REFUSED\n"}),
                ("never listed", "exec status --json",
                 {"rc": 0, "stdout": "OK thala 命令完成\n" + json.dumps({"claims": [], "runtime": {"gates": []}}) + "\n"}),
                ("listed under a lane", "exec status --json",
                 {"rc": 0, "stdout": "OK thala 命令完成\n" + json.dumps(
                     {"claims": [{"claim": COHORT, "closed": False, "lane": "lane-1"}],
                      "runtime": {"gates": []}}) + "\n"}),
                ("status unreadable", "exec status --json", {"rc": 4, "stdout": "FAILED thala 或 Docker 命令失敗\n"})):
            with self.subTest(label):
                original = self.ctl_spec[key]
                self.ctl_spec[key] = answer
                rc, stdout, _ = self.run_host()
                self.ctl_spec[key] = original
                self.assert_failed(rc, stdout)
                if label in ("never listed", "listed under a lane"):
                    self.assertIn("cohort claim 未以 active", stdout)
                self.assertEqual(self.logged("driver-calls.jsonl"), [])
                self.assertEqual(self.docker.live(), {})
                self.assertEqual(self.docker.volumes(), [])

    def test_inj12_image_and_source_tree_pins_fail_before_any_container(self):
        default = json.dumps(self.docker.spec["images"])
        unknown = {"org.opencontainers.image.revision": "unknown"}
        other = {"org.opencontainers.image.revision": "f" * 40}
        cases = (("test image is ci-release", "test:tag", {"flavor": "ci-release"}),
                 ("release image is ci-test", "release:tag", {"flavor": "ci-test"}),
                 ("no source tree label", "release:tag", {"labels": {}}),
                 ("unknown source tree", "release:tag", {"labels": unknown}),
                 ("images from different trees", "test:tag", {"labels": other}))
        for label, image, update in cases:
            with self.subTest(label):
                self.docker.spec["images"] = json.loads(default)
                self.docker.spec["images"][image].update(update)
                rc, stdout, _ = self.run_host()
                self.assert_failed(rc, stdout)
                self.assertEqual(set(self.docker.steps()), {"image inspect"})
        self.docker.spec["images"] = json.loads(default)
        for image in ("release:tag", "test:tag"):
            self.docker.spec["images"][image]["labels"] = other
        rc, stdout, _ = self.run_host()
        self.assert_failed(rc, stdout)
        self.assertIn("source tree", stdout)
        self.assertEqual(set(self.docker.steps()), {"image inspect"})

    def test_inj12_generator_failure_or_unsafe_bundle_fails_before_the_runtime_boot(self):
        names = ("freeze.json", "price-table.json", "issues.json", "signoffs.json", "fake-bundle.json")
        for label, answer in (
                ("generator refused", {"rc": 3, "stderr": "thala-m5-fake-freeze: tree differs\n"}),
                ("not json", {"stdout": "bundle"}),
                ("no fake marker", {"stdout": json.dumps({name: {} for name in names[:-1]})}),
                ("path in a name", {"stdout": json.dumps(dict({name: {} for name in names}, **{"../x.json": {}}))})):
            with self.subTest(label):
                self.docker.spec["generate"] = answer
                rc, stdout, _ = self.run_host()
                self.assert_failed(rc, stdout)
                self.assertEqual(self.docker.steps().count("boot"), 1)
                self.assertNotIn("core-ready", self.docker.steps())
                self.assertEqual(self.logged("driver-calls.jsonl"), [])

    def test_inj12_prepare_or_runtime_probe_failure_stops_the_flow(self):
        for step, response in (("prepare", {"rc": 1, "stdout": "FAILED F-INJ-12 prepare: pack 沒有 image 的 source tree\n"}),
                               ("runtime-pids", {"rc": 1, "stdout": "FAILED F-INJ-12 runtime-pids: Core 已暫停\n"}),
                               ("runtime-pids", {"stdout": "OK F-INJ-12 runtime-pids\n"})):
            with self.subTest(step=step, response=response):
                original = self.docker.spec[step]
                self.docker.spec[step] = response
                rc, stdout, _ = self.run_host()
                self.docker.spec[step] = original
                self.assert_failed(rc, stdout)
                self.assertEqual(self.logged("driver-calls.jsonl"), [])


GC_CLAIM = "m5-gc-cohort"
GC_OID = "ab" * 20
# Fake thala-ctl for F-GC2 / F-GC4. It records the ordinary claim and daemon.json
# the host wrote, then answers each argv from ctl-spec.json (a list walks calls).
GC_FAKE_CTL = r'''#!@PYTHON@ -ISB
import json, os, pathlib, sys
STATE = pathlib.Path(@STATE@)
args = sys.argv[1:]
root = pathlib.Path(os.environ.get("THALA_HOST_ROOT", "/nonexistent")) / "config"
def load(path):
    return json.loads(path.read_text()) if path.exists() else None
with (STATE / "ctl-calls.jsonl").open("a") as log:
    log.write(json.dumps({"argv": args, "claim": load(root / "m5-gc/m5-gc-cohort.json"),
                          "daemon": load(root / "daemon.json"),
                          "freeze": load(root / "m5-exit/freeze.json")}) + "\n")
entry = json.loads((STATE / "ctl-spec.json").read_text()).get(" ".join(args))
if entry is None:
    sys.stderr.write("missing " + " ".join(args) + "\n")
    sys.exit(99)
if isinstance(entry, list):
    counts = STATE / "ctl-counts.json"
    seen = json.loads(counts.read_text()) if counts.exists() else {}
    key = " ".join(args)
    index = seen.get(key, 0)
    seen[key] = index + 1
    counts.write_text(json.dumps(seen))
    entry = entry[min(index, len(entry) - 1)]
sys.stdout.write(entry.get("stdout", ""))
sys.stderr.write(entry.get("stderr", ""))
sys.exit(entry.get("rc", 0))
'''
GC_CONFIG = {"harness_executables": {}, "repo_id": "", "tick_interval_ms": 1000,
             "discovery_interval_secs": 600, "skill_scan_interval_secs": 60,
             "credential_poll_secs": 30, "paths": {"skills_root": "/skills/current"}}


def gc_ok(document):
    body = "\n".join("  " + line for line in json.dumps(document, indent=2).splitlines())
    return "OK thala 命令完成\n" + body + "\n"


def gc_refused(document):
    return "REFUSED thala 命令拒絕\n" + json.dumps(document) + "\n"


def gc_drain(active):
    return {"active_jobs": active, "pending_git_operations": 0,
            "gates": [{"reason": "drain", "opened_seq": 3, "closed_seq": None, "detail": "operator"}]}


def gc_claims(closed, running):
    return {"claims": [{"claim": GC_CLAIM, "closed": closed, "running_jobs": running}],
            "runtime": {"gates": []}}


def gc_fail(residual=1):
    return {"view": {"residual_local_branches": residual, "active_jobs": 0},
            "verdict": {"fail": {"reasons": ["residual_local_branches=%s" % residual]}}}


def gc_steps(case):
    head = (["image inspect"] * 2 + ["config"] + ["volume create"] * 6
            + ["boot", "init-ready", "stop", "rm", "prepare", "generate", "gc-material", "boot",
               "core-ready"]
            + ["gc-jobs", "gc-target-snapshot", "gc-jobs", "gc-target-snapshot"])
    if case == "F-GC2":
        middle = ["gc-object", "gc-object", "gc-release", "gc-closed", "gc-branch",
                  "gc-object", "gc-object"]
    else:
        middle = ["gc-object", "gc-readback", "gc-object", "gc-release", "gc-closed", "gc-branch",
                  "gc-object", "gc-readback", "gc-object"]
    return head + middle + ["rm -f"] * 5 + ["volume rm"] * 6


class FaultGateGcHostTests(unittest.TestCase):
    """F-GC2 / F-GC4: gc-readback exits 3 while the loose object is still there."""

    def test_gc_claim_fixture_targets_the_seeded_managed_repo_branch(self):
        source = FAULT_GATE.read_text(encoding="utf-8")
        self.assertIn('claim["repo"] = "repo"', source)
        self.assertIn('claim["target_branch"] = "m5-trial"', source)
        self.assertIn('"gc-target-snapshot": gc_target_snapshot', source)
        self.assertIn('self.wait_target_snapshot()', source)

    def test_hot_upgrade_fixture_uses_release_schema_six_core(self):
        source = (FAULT_GATE.parents[2] / "docker/tests/fixtures/m5-fault-gate/build-ci-injections.sh").read_text(
            encoding="utf-8")
        candidate_build = source.split("THALA_BUILD_SOURCE_TREE=", 1)[1]
        self.assertIn("target/schema6", candidate_build)
        self.assertIn("cargo build --offline --release --locked -p thala-daemon --bin thala-core",
                      candidate_build)
        self.assertNotIn("cargo build --offline --release --locked -p thala-daemon --features test-support --bin thala-core",
                         candidate_build)

    def setUp(self):
        temporary = tempfile.TemporaryDirectory()
        self.addCleanup(temporary.cleanup)
        self.root = Path(temporary.name)
        self.docker = FakeDocker(self.root)
        self.home = self.root / "home"
        self.home.mkdir()
        self.env = {"PATH": str(self.docker.bin) + os.pathsep + os.defpath, "HOME": str(self.home)}
        self.repo, self.tree = source_repo(self.root)
        labels = {"org.opencontainers.image.revision": self.tree}
        self.docker.spec["images"] = {
            "release:tag": {"id": IMAGE_ID, "flavor": "ci-release", "labels": labels},
            "test:tag": {"id": TEST_IMAGE_ID, "flavor": "ci-test", "labels": labels}}
        self.ctl = self.root / "fake-thala-ctl"
        self.ctl.write_text(GC_FAKE_CTL.replace("@PYTHON@", sys.executable)
                            .replace("@STATE@", repr(str(self.root))), encoding="utf-8")
        self.ctl.chmod(0o700)
        spec = importlib.util.spec_from_file_location("m5_fault_gate_gc", FAULT_GATE)
        self.module = importlib.util.module_from_spec(spec)
        spec.loader.exec_module(self.module)
        self.module.READY_POLL_S = 0
        self.module.GC_WAIT_S = SUCCESS_TIMEOUT_S
        self.module.REPO_ROOT = self.repo
        self.module.THALA_CTL = self.ctl
        self.arm("F-GC2")

    def arm(self, case):
        self.case = case
        oid_line = f"{case} {GC_OID}\nOK {case} gc-object\n"
        kept = f"OK {case} gc-object\n"
        self.docker.spec.update({
            "generate": {"stdout": json.dumps({name: {"generated": name} for name in (
                "freeze.json", "price-table.json", "issues.json", "signoffs.json",
                "preflight-20261030T000000Z.json", "fake-bundle.json")})},
            "init-ready": {"stdout": f"OK {case} init-ready\n"},
            "prepare": {"stdout": f"{case} base={'e' * 40} tree={self.tree}\nOK {case} prepare\n"},
            "core-ready": {"stdout": f"OK {case} core-ready\n"},
            "gc-jobs": {"stdout": f"{case} builders=1\nOK {case} gc-jobs\n"},
            "gc-target-snapshot": {"stdout": f"{case} target_snapshot=true isolated=false\nOK {case} gc-target-snapshot\n"},
            "gc-branch": {"stdout": f"{case} {self.module.GC_BRANCH}\nOK {case} gc-branch\n"},
            "gc-material": {"stdout": f"{case} claim={GC_CLAIM}\nOK {case} gc-material\n"},
            "gc-release": {"stdout": f"{case} builder released\nOK {case} gc-release\n"},
            "gc-closed": {"stdout": f"{case} closed=true\nOK {case} gc-closed\n"},
            "config": {"stdout": json.dumps(GC_CONFIG)},
            "gc-object": [{"stdout": oid_line}, {"stdout": kept}, {"stdout": oid_line}, {"stdout": kept}],
            "gc-readback": [{"rc": 3, "stdout": "active_jobs\n"},
                            {"rc": 3, "stdout": "exit_gate_not_pass\n"}]})
        reason = self.module.GC_CANCEL_REASON
        self.ctl_spec = {
            "exec intake open": {"rc": 0, "stdout": "OK thala 命令完成\nintake 已開放\n"},
            f"exec submit --file /etc/thala/m5-gc/{GC_CLAIM}.json": {
                "rc": 0, "stdout": gc_ok({"claim": GC_CLAIM, "訊息": "已提交"})},
            "exec status --json": [
                {"rc": 0, "stdout": gc_ok({"claims": [], "runtime": {"gates": []}})},
                {"rc": 0, "stdout": gc_ok(gc_claims(False, [{"job": "job-1", "attempt": 1}]))},
                # Durable closure is present, but the rendered projection may still be stale.
                {"rc": 0, "stdout": gc_ok(gc_claims(False, []))}],
            "exec drain status --json": ([
                {"rc": 0, "stdout": gc_ok(gc_drain(1))},
                {"rc": 0, "stdout": gc_ok(gc_drain(1))},
                {"rc": 0, "stdout": gc_ok(gc_drain(1))},
                {"rc": 0, "stdout": gc_ok(gc_drain(0))},
                {"rc": 0, "stdout": gc_ok(gc_drain(0))}] if case == "F-GC2" else [
                {"rc": 0, "stdout": gc_ok(gc_drain(1))},
                {"rc": 0, "stdout": gc_ok(gc_drain(1))},
                {"rc": 0, "stdout": gc_ok(gc_drain(0))}]),
            "exec drain": {"rc": 0, "stdout": "OK thala 命令完成\nopened=true\n排空閘門：operator\n"},
            # F-GC2 rejects the first readback from drain status before doctor,
            # then reads the failing exit gate after cancel. The final readback
            # precheck also sees that same failing gate.
            "exec doctor --exit-gate": ([
                {"rc": 3, "stdout": gc_refused(gc_fail())},
                {"rc": 3, "stdout": gc_refused(gc_fail())}] if case == "F-GC2"
                else {"rc": 3, "stdout": gc_refused(gc_fail())}),
            f"exec cancel {GC_CLAIM} --reason {reason}": {
                "rc": 0, "stdout": gc_ok({"claim": GC_CLAIM, "訊息": "已結案，取消要求已寫入"})}}

    def run_host(self, case=None):
        case = self.case if case is None else case
        self.docker.reset()
        self.docker.spec.setdefault("gc-target-snapshot", {
            "stdout": f"{case} target_snapshot=true isolated=false\nOK {case} gc-target-snapshot\n"})
        self.docker.write_spec()
        for name in ("ctl-calls.jsonl", "ctl-counts.json"):
            (self.root / name).unlink(missing_ok=True)
        (self.root / "ctl-spec.json").write_text(json.dumps(self.ctl_spec), encoding="utf-8")
        stdout, stderr = io.StringIO(), io.StringIO()
        with contextlib.ExitStack() as stack:
            stack.enter_context(patch.dict(os.environ, self.env, clear=True))
            stack.enter_context(patch.object(tempfile, "tempdir", str(self.root)))
            stack.enter_context(contextlib.redirect_stdout(stdout))
            stack.enter_context(contextlib.redirect_stderr(stderr))
            rc = self.module.host("release:tag", "test:tag", case)
        return rc, stdout.getvalue(), stderr.getvalue()

    def logged(self):
        path = self.root / "ctl-calls.jsonl"
        return [json.loads(line) for line in path.read_text().splitlines()] if path.exists() else []

    def calls_for(self, step):
        return [argv for name, argv in zip(self.docker.steps(), self.docker.argv()) if name == step]

    def ctl_argv(self, case):
        reason = self.module.GC_CANCEL_REASON
        submit = ["exec", "submit", "--file", f"/etc/thala/m5-gc/{GC_CLAIM}.json"]
        status = ["exec", "status", "--json"]
        drain_status = ["exec", "drain", "status", "--json"]
        opened = ["exec", "drain"]
        doctor = ["exec", "doctor", "--exit-gate"]
        cancel = ["exec", "cancel", GC_CLAIM, "--reason", reason]
        before = [["exec", "intake", "open"], status, submit, status, drain_status, opened, drain_status]
        after = [cancel, drain_status, status, doctor]
        if case == "F-GC2":
            return before + [drain_status] + after + [drain_status, doctor]
        return before + after

    def test_gc_readback_refuses_for_active_job_and_exit_gate_fail(self):
        plan = json.loads((FAULT_GATE.with_name("fixtures") / "wp9-plan.json").read_text(encoding="utf-8"))
        for case, exit_kind in (("F-GC2", "script_exit=3"), ("F-GC4", "subcommand_exit=3")):
            with self.subTest(case=case):
                self.arm(case)
                rc, stdout, stderr = self.run_host(case)
                self.assertEqual(rc, 0, stdout + stderr)
                self.assertIn(
                    f"PASS {case} {self.module.FIXTURE_CASES[case]} image_id={IMAGE_ID} "
                    f"test_id={TEST_IMAGE_ID} active_job=1 exit_gate=fail object=retained {exit_kind}",
                    stdout)
                self.assertNotIn("缺受管 repo 快照入口", stdout + stderr)
                self.assertEqual(self.docker.steps(), gc_steps(case))
                calls = self.logged()
                self.assertEqual([call["argv"] for call in calls], self.ctl_argv(case))
                submit_call = next(call for call in calls if call["argv"][1:2] == ["submit"])
                self.assertEqual(submit_call["freeze"], {"generated": "freeze.json"})
                self.assertEqual((self.docker.live(), self.docker.volumes()), ({}, []))
                if case == "F-GC2":
                    self.assertIn("REFUSED thala-ctl 拒絕命令", stderr)
                boots = self.calls_for("boot")
                name = boots[0][boots[0].index("--name") + 1]
                self.assertNotIn("THALA_CLAUDE_BIN", boots[0])
                self.assertIn("THALA_CLAUDE_BIN=/claim/m5-gc/claude", boots[1])
                for boot in boots:
                    self.assertEqual(boot[-1], TEST_IMAGE_ID)
                    self.assertNotIn("--entrypoint", boot)
                mounts = [boots[0][i + 1] for i, arg in enumerate(boots[0]) if arg == "--mount"]
                self.assertEqual(len(mounts), 5)
                self.assertTrue(mounts[-1].startswith("type=bind,src="))
                self.assertTrue(mounts[-1].endswith(",dst=/etc/thala,readonly"))
                self.assertFalse(any("/skills" in mount or "thala-cred" in mount for mount in mounts))
                second = [boots[1][i + 1] for i, arg in enumerate(boots[1]) if arg == "--mount"]
                self.assertTrue(any(mount.endswith(",dst=/skills,readonly") for mount in second))
                self.assertTrue(any(mount.endswith(",dst=/run/thala-cred-src,readonly") for mount in second))
                (material,) = self.calls_for("gc-material")
                material_mounts = [material[i + 1] for i, arg in enumerate(material) if arg == "--mount"]
                self.assertTrue(any(mount.endswith(",dst=/skills") for mount in material_mounts))
                self.assertTrue(any(mount.endswith(",dst=/run/thala-cred-src") for mount in material_mounts))
                self.assertFalse(any(mount.endswith(",dst=/skills,readonly") for mount in material_mounts))
                self.assertIn(TEST_IMAGE_ID, material)
                (prepare,) = self.calls_for("prepare")
                self.assertEqual(prepare[-4:], ["--case", case, "--tree", self.tree])
                self.assertIn(TEST_IMAGE_ID, prepare)
                self.assertTrue((self.docker.state / "stdin-prepare.bin").read_bytes().startswith(b"PACK"))
                payload = json.loads((self.docker.state / "stdin-gc-material.bin").read_text(encoding="utf-8"))
                self.assertEqual(payload["claim"], GC_CLAIM)
                self.assertEqual(payload["plan"]["skill_list_digest"], plan["skill_list_digest"])
                self.assertEqual(payload["plan"]["workflow"], plan["workflow"])
                self.assertNotIn("AC-3", payload["plan"]["acceptance_mapping"])
                self.assertEqual(payload["plan"]["required_closing_operations"], [])
                self.assertEqual([pin["gate"] for pin in payload["plan"]["gate_pins"]], ["unit"])
                self.assertNotIn("integration-gate", [stage["id"] for stage in payload["plan"]["stages"]])
                self.assertEqual(payload["gate"]["id"], "unit")
                claim = next(call["claim"] for call in self.logged() if call["claim"] is not None)
                self.assertEqual(claim["claim"], GC_CLAIM)
                self.assertEqual(claim["spec"]["goal"], GC_CLAIM)
                self.assertEqual(claim["target_branch"], "m5-trial")
                self.assertNotIn("lane", claim)
                daemon = next(call["daemon"] for call in self.logged() if call["daemon"] is not None)
                self.assertEqual(daemon["harness_executables"]["claude"], "/claim/m5-gc/claude")
                self.assertEqual(daemon["repo_id"], "repo")
                self.assertEqual(daemon["tick_interval_ms"], 100)
                self.assertEqual(daemon["discovery_interval_secs"], 1)
                self.assertEqual(daemon["skill_scan_interval_secs"], 1)
                self.assertEqual(daemon["credential_poll_secs"], 1)
                self.assertEqual(daemon["paths"], GC_CONFIG["paths"])
                self.assertNotIn("--lane", sum((call["argv"] for call in self.logged()), []))
                self.assertEqual([argv[-1] for argv in self.calls_for("rm -f")],
                                 [name + "-config", name, name + "-prepare", name + "-freeze",
                                  name + "-material"])

    def test_builder_never_running_does_not_open_drain(self):
        self.module.GC_WAIT_S = 0
        self.docker.spec["gc-jobs"] = {"stdout": "F-GC2 builders=0\nOK F-GC2 gc-jobs\n"}
        rc, stdout, _ = self.run_host()
        self.assertNotEqual(rc, 0, stdout)
        self.assertIn("逾時", stdout)
        self.assertNotIn("PASS", stdout)
        self.assertNotIn(["exec", "drain"], [call["argv"] for call in self.logged()])
        self.assertNotIn("gc-object", self.docker.steps())
        self.assertEqual(self.docker.live(), {})

    def test_pruned_object_fails_the_case(self):
        self.docker.spec["gc-object"] = [
            {"stdout": f"F-GC2 {GC_OID}\nOK F-GC2 gc-object\n"},
            {"rc": 1, "stdout": "FAILED F-GC2 gc-object: 不可達 object 已被 gc\n"}]
        rc, stdout, stderr = self.run_host()
        self.assertNotEqual(rc, 0, stdout + stderr)
        self.assertIn("已被 gc", stderr)
        self.assertNotIn("PASS", stdout)
        self.assertNotIn("gc-branch", self.docker.steps())
        self.assertEqual(self.docker.live(), {})

    def test_direct_gc_readback_exit_zero_fails(self):
        self.arm("F-GC4")
        self.docker.spec["gc-readback"] = {"rc": 0, "stdout": "OK\n"}
        rc, stdout, stderr = self.run_host("F-GC4")
        self.assertNotEqual(rc, 0, stdout + stderr)
        self.assertIn("退出碼 0", stdout)
        self.assertNotIn("PASS", stdout)

    def test_snapshot_gap_is_not_a_precheck_refusal(self):
        stub = self.root / "stub-readback.py"
        stub.write_text("import sys\nprint('REFUSED 缺受管 repo 快照入口', file=sys.stderr)\n"
                        "raise SystemExit(3)\n", encoding="utf-8")
        self.module.GC_SCRIPT = stub
        rc, stdout, _ = self.run_host()
        self.assertNotEqual(rc, 0, stdout)
        self.assertIn("缺受管 repo 快照入口", stdout)
        self.assertNotIn("PASS", stdout)
        passed = self.root / "stub-pass.py"
        passed.write_text("print('OK GC')\nraise SystemExit(0)\n", encoding="utf-8")
        self.module.GC_SCRIPT = passed
        rc, stdout, _ = self.run_host()
        self.assertNotEqual(rc, 0, stdout)
        self.assertIn("退出碼 0", stdout)
        self.assertNotIn("PASS", stdout)

    def test_real_script_snapshot_refusal_fails_closed_after_prechecks(self):
        # Doctor and drain are clear; the fixed host command refuses because its
        # managed-repo snapshot step cannot complete, before any GC fixture runs.
        self.ctl_spec["exec doctor --exit-gate"] = [
            {"rc": 3, "stdout": gc_refused(gc_fail())},
            {"rc": 0, "stdout": gc_ok({"view": {"residual_local_branches": 0}, "verdict": "pass"})}]
        self.ctl_spec["exec-root m5 gc-readback"] = {
            "rc": 3, "stdout": "REFUSED 受管 repo 快照失敗\\n"}
        rc, stdout, stderr = self.run_host()
        self.assertNotEqual(rc, 0, stdout + stderr)
        self.assertIn("拒絕命令", stdout + stderr)
        self.assertNotIn("PASS", stdout)
        self.assertNotIn("gc-readback", self.docker.steps())
        self.assertIn(["exec-root", "m5", "gc-readback"],
                      [row["argv"] for row in self.logged()])

    def test_exit_gate_pass_or_zero_residual_fails(self):
        good = {"rc": 3, "stdout": gc_refused(gc_fail())}
        cases = {
            "verdict pass": {"rc": 3, "stdout": gc_refused(
                {"view": {"residual_local_branches": 1}, "verdict": "pass"})},
            "residual 0": {"rc": 3, "stdout": gc_refused(gc_fail(0))},
            "refused_active_jobs": {"rc": 3, "stdout": gc_refused(
                {"view": {"residual_local_branches": 1}, "verdict": "refused_active_jobs"})},
        }
        for label, bad in cases.items():
            with self.subTest(label):
                self.arm("F-GC2")
                # The post-cancel assertion must reject this mutated verdict;
                # a later gc-readback precheck receives the valid fail verdict.
                self.ctl_spec["exec doctor --exit-gate"] = [bad, good]
                rc, stdout, stderr = self.run_host()
                self.assertNotEqual(rc, 0, stdout + stderr)
                self.assertIn("exit-gate", stdout,
                              str([row["argv"] for row in self.logged()]))
                self.assertNotIn("PASS", stdout)
                self.assertEqual(self.docker.live(), {})


# Fake product CLI for the container side: records argv and answers status,
# doctor and health from a spec; it can also write to or touch state.db, or
# resume a stopped process, to exercise each red branch of `inside`.
FAKE_THALA = r'''#!@PYTHON@ -ISB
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
        for name, pid in self.processes.items():
            # Popen returns before the kernel has installed the new argv (the vfork parent is
            # released at exec_mmap, the ELF loader sets arg_start/arg_end later), so
            # /proc/<pid>/cmdline is briefly empty. Wait for the stand-in's argv[0] before any
            # identity check can read it.
            deadline = time.monotonic() + 10
            while os.path.basename(os.fsdecode(
                    Path(f"/proc/{pid}/cmdline").read_bytes().split(b"\0")[0])) != name:
                self.assertLess(time.monotonic(), deadline, (name, pid))
                time.sleep(0.001)
        core_stat = Path(f"/proc/{self.processes['thala-core']}/stat").read_text(encoding="ascii")
        core_start = int(core_stat[core_stat.rfind(")") + 1:].split()[19])
        self.write_json(self.state / "core-runtime.json",
                        {"pid": self.processes["thala-core"], "process_start_time": core_start, "nonce": "n"})
        self.write_json(self.state / "daemon-ready.json",
                        {"daemon_pid": self.processes["thala-daemon"], "runtime_instance_id": "r"})
        self.write_json(self.state / "core-tick.json", {"tick_unix": int(time.time())})
        stack = contextlib.ExitStack()
        self.addCleanup(stack.close)
        stack.enter_context(patch.multiple(
            self.module, STATE_DIR=self.state, THALA=str(self.thala), CONFIG=str(self.root / "daemon.json"),
            RELEASE_CORE=self.release_core, FAKE_HARNESS=harness, VOLUME_ROOT=self.root,
            REPO=self.root / "git/repo", GIT=shutil.which("git"), CLI_USER=None, CLI_HOME=str(home),
            PAUSE_TIMEOUT_S=SUCCESS_TIMEOUT_S))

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

    def test_core_ready_preserves_injection_case_label(self):
        for case in (
            "F-INJ-01", "F-INJ-02", "F-INJ-03", "F-INJ-04", "F-INJ-05",
            "F-INJ-06", "F-INJ-07", "F-INJ-08", "F-INJ-09", "F-INJ-10",
            "F-INJ-11", "F-CZ6", "F-C7R2", "F-C7R3", "F-C7R7",
        ):
            with self.subTest(case=case):
                rc, output = self.run_case(self.module.core_ready, case)
                self.assertEqual(rc, 0, output)
                self.assertIn(f"OK {case} core-ready", output)
                self.assertNotIn("F-INJ-13", output)

    def test_wait_validates_the_overridden_case_label(self):
        run = self.module._Run("docker", {"PATH": "/usr/bin"}, "F-INJ-12")
        result = subprocess.CompletedProcess(
            args=["docker", "exec"], returncode=0,
            stdout="OK F-INJ-01 core-ready\n", stderr="")
        with patch.object(run, "exec", return_value=result):
            run.wait("core-ready", case="F-INJ-01")

    def test_core_ready_rejects_daemon_as_pid_one(self):
        self.write_json(self.state / "daemon-ready.json", {"daemon_pid": 1})
        rc, output = self.run_case(self.module.core_ready, "F-INJ-04")
        self.assertEqual(rc, 3, output)
        self.assertIn("WAIT F-INJ-04 core-ready thala-daemon pid 無法判讀", output)
        self.assertNotIn("OK F-INJ-04 core-ready", output)

    def test_core_ready_uses_live_core_generation_not_runtime_file_mtime(self):
        tick = self.state / "core-tick.json"
        runtime = self.state / "core-runtime.json"
        tick.write_text(json.dumps({"tick_unix": int(time.time())}), encoding="utf-8")
        tick_stat = tick.stat()
        os.utime(runtime, ns=(tick_stat.st_atime_ns, tick_stat.st_mtime_ns + 5_000_000_000))
        rc, output = self.run_mode(self.module.core_ready)
        self.assertEqual(rc, 0, output)
        self.assertIn("OK F-INJ-13 core-ready", output)

    def test_core_ready_requires_a_tick_after_the_live_core_started(self):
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

    def run_case(self, function, case, **kwargs):
        (self.root / "thala-spec.json").write_text(json.dumps(self.thala_spec), encoding="utf-8")
        stdout = io.StringIO()
        with contextlib.redirect_stdout(stdout):
            rc = function(case, **kwargs)
        return rc, stdout.getvalue()

    def complete_volumes(self):
        for name in ("state", "git", "claim", "releases"):
            (self.root / name).mkdir(exist_ok=True)
            self.write_json(self.root / name / "volume-set.json",
                            {"key": "k", "state": "complete", "format_version": 1, "created_unix": 1})

    def pack_of(self, repo, tree):
        env = git_env(self.root)
        objects = subprocess.run(["git", "-C", str(repo), "rev-list", "--objects", tree], env=env,
                                 capture_output=True, check=True).stdout
        return subprocess.run(["git", "-C", str(repo), "pack-objects", "--stdout", "-q"], input=objects,
                              env=env, capture_output=True, check=True).stdout

    def prepare_inj12(self, tree, stdin):
        with patch.object(sys, "stdin", io.TextIOWrapper(io.BytesIO(stdin))):
            return self.run_case(self.module.prepare, "F-INJ-12", tree=tree)

    def test_prepare_inj12_seeds_source_tree_on_one_base_commit(self):
        source, tree = source_repo(self.root)
        self.complete_volumes()
        rc, output = self.prepare_inj12(tree, self.pack_of(source, tree))
        self.assertEqual(rc, 0, output)
        self.assertEqual(output.splitlines().count("OK F-INJ-12 prepare"), 1)
        repo = self.root / "git/repo"

        def git(*args):
            return subprocess.run(["git", "-C", str(repo), *args], env=git_env(self.root), check=True,
                                  capture_output=True, text=True).stdout.strip()

        heads = {branch: git("rev-parse", f"refs/heads/{branch}") for branch in ("main", "m5-trial", "m5-inject")}
        self.assertEqual(len(set(heads.values())), 1, heads)
        self.assertEqual(git("rev-parse", heads["main"] + "^{tree}"), tree)
        self.assertEqual(git("symbolic-ref", "HEAD"), "refs/heads/main")
        self.assertEqual(git("status", "--porcelain"), "")
        self.assertEqual((repo / "src" / "lib.rs").read_text(encoding="utf-8"), "// source\n")
        self.assertIn(f"F-INJ-12 base={heads['main']} tree={tree}", output)
        for name in ("worktrees", "logs"):
            self.assertTrue((repo / ".git" / name).is_dir())

    def test_prepare_inj12_refuses_missing_tree_bad_pack_or_other_tree(self):
        source, tree = source_repo(self.root)
        pack = self.pack_of(source, tree)
        self.complete_volumes()
        repo = self.root / "git/repo"
        cases = (("F-INJ-12 without tree", lambda: self.prepare_inj12(None, pack)),
                 ("F-GC2 without tree", lambda: self.run_case(self.module.prepare, "F-GC2")),
                 ("F-INJ-13 with tree", lambda: self.run_case(self.module.prepare, "F-INJ-13", tree=tree)),
                 ("tree id not hex", lambda: self.prepare_inj12("t" * 40, pack)),
                 ("stdin not a pack", lambda: self.prepare_inj12(tree, b"tree objects\n")))
        for label, attempt in cases:
            with self.subTest(label):
                rc, output = attempt()
                self.assertEqual(rc, 1, output)
                self.assertNotIn("OK ", output)
                self.assertFalse(repo.exists())
        rc, output = self.prepare_inj12("f" * 40, pack)
        self.assertEqual(rc, 1, output)
        self.assertIn("source tree", output)
        self.assertNotIn("OK ", output)

    def test_runtime_pids_reports_only_a_live_runtime(self):
        rc, output = self.run_case(self.module.runtime_pids, "F-INJ-12")
        self.assertEqual(rc, 0, output)
        self.assertIn(f"F-INJ-12 runtime thala-core={self.processes['thala-core']} "
                      f"thala-daemon={self.processes['thala-daemon']}", output)
        self.assertEqual(output.splitlines().count("OK F-INJ-12 runtime-pids"), 1)
        os.kill(self.processes["thala-core"], signal.SIGSTOP)
        self.wait_state(self.processes["thala-core"], "T")
        rc, output = self.run_case(self.module.runtime_pids, "F-INJ-12")
        self.assertEqual(rc, 1, output)
        self.assertNotIn("OK ", output)
        self.assertEqual(self.thala_calls(), [])

    def test_cli_falls_back_to_the_image_default_config_under_a_config_bind(self):
        # F-INJ-12 binds an empty host config directory over /etc/thala.
        default = self.root / "daemon.default.json"
        self.module.IMAGE_DEFAULT_CONFIG = str(default)
        rc, output = self.run_mode(self.module.core_ready)
        self.assertEqual(rc, 0, output)
        calls = [json.loads(line) for line in (self.root / "thala-calls.jsonl").read_text().splitlines()]
        self.assertEqual([(call["argv"][:2], call["config"]) for call in calls],
                         [(["--config", str(default)], str(default))])
        configured = self.root / "daemon.json"
        configured.write_text("{}", encoding="utf-8")
        (self.root / "thala-calls.jsonl").unlink()
        rc, output = self.run_mode(self.module.core_ready)
        self.assertEqual(rc, 0, output)
        (call,) = [json.loads(line) for line in (self.root / "thala-calls.jsonl").read_text().splitlines()]
        self.assertEqual((call["argv"][:2], call["config"]), (["--config", str(configured)], str(configured)))

    def git(self, *args):
        return subprocess.run(["git", "-C", str(self.root / "git/repo"), *args], env=git_env(self.root),
                              check=True, capture_output=True, text=True).stdout.strip()

    def test_gc_jobs_counts_only_this_claims_launched_builder(self):
        with sqlite3.connect(self.db) as database:
            database.execute(
                "CREATE TABLE jobs (claim_id TEXT, persona TEXT, state TEXT, terminal_collected INTEGER)")
            database.executemany("INSERT INTO jobs VALUES (?,?,?,?)", [
                ("m5-gc-cohort", "builder", "launched", 0),
                ("m5-gc-cohort", "builder", "launched", 1),
                ("m5-gc-cohort", "planner", "launched", 0),
                ("m5-gc-cohort", "builder", "terminal", 0),
                ("other-claim", "builder", "launched", 0),
            ])
        rc, output = self.run_case(self.module.gc_jobs, "F-GC2")
        self.assertEqual(rc, 0, output)
        self.assertIn("F-GC2 builders=1", output)
        self.assertEqual(output.splitlines().count("OK F-GC2 gc-jobs"), 1)

    def test_gc_closed_reads_only_the_durable_claim_closure(self):
        with sqlite3.connect(self.db) as database:
            database.execute("CREATE TABLE claims (claim_id TEXT PRIMARY KEY, closure_kind TEXT)")
            database.execute("INSERT INTO claims VALUES (?,?)", ("m5-gc-cohort", "reject"))
        rc, output = self.run_case(self.module.gc_closed, "F-GC2")
        self.assertEqual(rc, 0, output)
        self.assertIn("F-GC2 closed=true", output)
        with sqlite3.connect(self.db) as database:
            database.execute("UPDATE claims SET closure_kind=NULL WHERE claim_id=?", ("m5-gc-cohort",))
        rc, output = self.run_case(self.module.gc_closed, "F-GC2")
        self.assertEqual(rc, 0, output)
        self.assertIn("F-GC2 closed=false", output)

    def test_gc_object_remains_until_git_gc_prunes_it(self):
        self.complete_volumes()
        rc, output = self.run_mode(self.module.prepare)
        self.assertEqual(rc, 0, output)
        rc, output = self.run_case(self.module.gc_object, "F-GC2")
        self.assertEqual(rc, 0, output)
        oid = next(line.split()[-1] for line in output.splitlines() if line.startswith("F-GC2 "))
        self.assertEqual(subprocess.run(["git", "-C", str(self.root / "git/repo"), "cat-file", "-e", oid],
                                        env=git_env(self.root), capture_output=True).returncode, 0)
        subprocess.run(["git", "-C", str(self.root / "git/repo"), "gc", "--prune=now"],
                       env=git_env(self.root), check=True, capture_output=True)
        rc, output = self.run_case(self.module.gc_object, "F-GC2", oid=oid)
        self.assertEqual(rc, 1, output)
        self.assertIn("已被 gc", output)
        self.assertNotIn("OK ", output)

    def test_gc_branch_and_material_leave_an_unregistered_branch_and_unit_gate(self):
        source, tree = source_repo(self.root)
        self.complete_volumes()
        with patch.object(sys, "stdin", io.TextIOWrapper(io.BytesIO(self.pack_of(source, tree)))):
            rc, output = self.run_case(self.module.prepare, "F-GC2", tree=tree)
        self.assertEqual(rc, 0, output)
        self.assertEqual(self.git("log", "-1", "--format=%s"), "M5 F-GC2 fake base")
        rc, output = self.run_case(self.module.gc_branch, "F-GC2")
        self.assertEqual(rc, 0, output)
        self.assertEqual(self.git("rev-parse", "refs/heads/thala/gc-unregistered"),
                         self.git("rev-parse", "refs/heads/m5-trial"))
        gc_dir = self.root / "gc-dir"
        skills = self.root / "gc-skills"
        creds = self.root / "gc-creds"
        gate = json.loads((FAULT_GATE.with_name("fixtures") / "wp9-gate-unit.json").read_text(encoding="utf-8"))
        payload = json.dumps({"claim": "m5-gc-cohort", "plan": {"id": "plan-m5-gc-cohort"}, "gate": gate})
        with patch.multiple(self.module, GC_DIR=gc_dir, GC_SKILLS=skills, GC_CREDENTIALS=creds), \
                patch.object(sys, "stdin", io.StringIO(payload)):
            rc, output = self.run_case(self.module.gc_material, "F-GC2")
        self.assertEqual(rc, 0, output)
        shim = gc_dir / "claude"
        self.assertTrue(os.access(shim, os.X_OK))
        self.assertIn(str(gc_dir / "scenario.json"), shim.read_text(encoding="utf-8"))
        scenario = json.loads((gc_dir / "scenario.json").read_text(encoding="utf-8"))
        self.assertEqual(scenario["claim"], "m5-gc-cohort")
        self.assertEqual(scenario["release"], self.module.GC_RELEASE)
        self.assertEqual(os.readlink(skills / "current"), "gen-smoke")
        self.assertTrue((skills / "gen-smoke" / ".complete").is_file())
        credential = creds / "claude" / ".credentials.json"
        self.assertEqual(credential.stat().st_mode & 0o777, 0o600)
        self.assertEqual(json.loads(credential.read_text(encoding="utf-8")), {"fixture": "m5-gc-fake-only"})
        self.assertEqual(creds.stat().st_mode & 0o777, 0o700)
        heads = {branch: self.git("rev-parse", f"refs/heads/{branch}")
                 for branch in ("main", "m5-trial", "m5-inject")}
        self.assertEqual(len(set(heads.values())), 1, heads)
        self.assertIn(".thala/gates/unit.json", self.git("ls-tree", "-r", "--name-only", "HEAD").split())
        self.assertEqual(self.git("log", "-1", "--format=%s"), "M5 F-GC2 unit gate")
        with patch.multiple(self.module, GC_DIR=self.root / "unused-gc", GC_SKILLS=skills,
                            GC_CREDENTIALS=creds), \
                patch.object(sys, "stdin", io.StringIO("{}")):
            rc, output = self.run_case(self.module.gc_material, "F-GC4")
        self.assertEqual(rc, 1, output)
        self.assertIn("缺 claim", output)
        self.assertFalse((self.root / "unused-gc").exists())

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

    def test_m5_sh_help_documents_rc4_scenario_exit_directory(self):
        result = self.run_m5("--help")
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
        usage = result.stdout + result.stderr
        self.assertIn("--case F-RC4 scenario mode requires THALA_M5_EXIT_DIR=<m5-evidence>/docs/m5-exit", usage)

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

    def test_m5_sh_inj12_dispatches_to_the_fault_gate_host(self):
        # The fake docker answers every image as ci-release, so the host's ci-test pin
        # fails: the case really reached m5_fault_gate.py and FAILs without containers.
        result = self.run_m5("--case", "F-INJ-12")
        self.assertNotEqual(result.returncode, 0, result.stdout + result.stderr)
        self.assertIn("FAIL F-INJ-12 m5_inj12_precondition_not_met_means_not_counted_as_pass", result.stdout)
        self.assertNotIn("PASS", result.stdout)
        self.assertNotIn("not_implemented", result.stdout)
        self.assertEqual(self.docker.steps(), ["image inspect"] * 6)
        self.assertEqual((self.docker.live(), self.docker.volumes()), ({}, []))

    def test_m5_sh_gc_readback_dispatches_to_the_fault_gate_host(self):
        # Fake docker answers every image as ci-release, so the host ci-test pin fails
        # closed: the case reached m5_fault_gate.py and never PASS.
        for case in ("F-GC2", "F-GC4"):
            with self.subTest(case=case):
                result = self.run_m5("--case", case)
                self.assertNotEqual(result.returncode, 0, result.stdout + result.stderr)
                self.assertIn("FAIL " + case, result.stdout)
                self.assertNotIn("PASS", result.stdout)
                self.assertNotIn("not_implemented", result.stdout)
                self.assertEqual(self.docker.steps(), ["image inspect"] * 6)
                self.assertEqual((self.docker.live(), self.docker.volumes()), ({}, []))

    def test_m5_sh_inj06_and_inj07_reach_the_real_driver_and_refuse_wrong_image(self):
        for case in ('F-INJ-01', 'F-INJ-02', 'F-INJ-03', 'F-INJ-04', 'F-INJ-05', 'F-CZ6', 'F-INJ-06', 'F-INJ-07', 'F-INJ-08', 'F-INJ-09', 'F-INJ-10', 'F-C7R2', 'F-C7R3', 'F-C7R7'):
            with self.subTest(case=case):
                result = self.run_m5('--case', case)
                self.assertEqual(result.returncode, 1, result.stdout + result.stderr)
                self.assertIn('FAIL ' + case, result.stdout)
                self.assertNotIn('not_implemented', result.stdout)
                self.assertNotIn('PASS', result.stdout)
                self.assertEqual(self.docker.steps(), ['image inspect'] * 6)
                self.assertEqual(self.docker.live(), {})

    def test_m5_sh_github_cases_reach_the_wp15_entry_and_never_pass_on_fake_docker(self):
        # F-GHR1 / F-INT14 dispatch to m5_github.py (10-27 ruling #5); the fake docker
        # cannot give it a real container or root, so it must FAIL, never PASS.
        text = M5_SH.read_text(encoding="utf-8")
        self.assertIn('[F-GHR1]=\'python3 -I "$script_dir/m5_github.py" "$m5_release_image"\'', text)
        self.assertIn('[F-INT14]=\'python3 -I "$script_dir/m5_github.py" "$m5_release_image" --int14\'', text)
        self.assertNotIn("this file never writes them", text)
        for case in ("F-GHR1", "F-INT14"):
            with self.subTest(case=case):
                result = self.run_m5("--case", case)
                self.assertNotEqual(result.returncode, 0, result.stdout + result.stderr)
                combined = result.stdout + result.stderr
                self.assertRegex(combined, r"FAIL F-GHR1\b")  # m5_github.py labels both cases F-GHR1
                self.assertNotIn("PASS", combined)
                self.assertNotIn("not_implemented", combined)

    def test_m5_sh_unwired_cases_and_rc_subset_never_pass(self):
        cases = re.findall(r"^\s*\[(F-[A-Z0-9-]+)\]=", M5_SH.read_text(encoding="utf-8"), re.MULTILINE)
        wired = {"F-INJ-01", "F-INJ-02", "F-INJ-03", "F-INJ-04", "F-INJ-05", "F-CZ1", "F-CZ2", "F-CZ3", "F-CZ4", "F-CZ6", "F-INJ-06", "F-INJ-07", "F-INJ-08", "F-INJ-10", "F-INJ-09", "F-INJ-11", "F-C7R2", "F-C7R3", "F-C7R7", "F-AUD6", "F-AUD11", "F-INJ-12", "F-INJ-13", "F-GC2", "F-GC4", "F-RC4", "F-GHR1", "F-INT14", "F-SEC2"}
        wired.update({"F-T0-1", "F-T0-2", "F-T0-3", "F-T0-4"})
        self.assertLessEqual(wired, set(cases))
        for case in cases:
            if case in wired:
                continue
            with self.subTest(case=case):
                result = self.run_m5("--case", case)
                self.assertEqual(result.returncode, 4, result.stdout + result.stderr)
                self.assertIn(f"FAILED {case} not_implemented", result.stdout)
                self.assertNotIn("PASS", result.stdout)
                self.assertNotIn(["run"], [argv[:1] for argv in self.docker.argv()])
        result = self.run_m5("--rc-subset", "--build", "b1")
        self.assertEqual(result.returncode, 3, result.stdout + result.stderr)
        self.assertIn("REFUSED", result.stderr)
        self.assertIn("THALA_M5_EXIT_DIR", result.stderr)
        self.assertNotIn("not_implemented", result.stdout)
        self.assertNotIn("PASS", result.stdout)

    def test_t0_dispatch_reaches_journey_and_refuses_invalid_runtime_image(self):
        for case in ("F-T0-1", "F-T0-2", "F-T0-3", "F-T0-4"):
            with self.subTest(case=case):
                result = self.run_m5("--case", case)
                self.assertEqual(result.returncode, 4, result.stdout + result.stderr)
                self.assertIn("FAIL " + case + " m5_t0_", result.stdout)
                self.assertNotIn("not_implemented", result.stdout)
                self.assertNotIn("PASS", result.stdout)
                self.assertEqual(self.docker.live(), {})
                self.assertEqual(self.docker.volumes(), [])

    def test_m5_sh_exit_gate_and_aud11_dispatch_to_fake_docker_host_runner(self):
        expected = {
            "F-CZ1": "s17f_6_exit_gate_reports_four_numbers_and_exit_code",
            "F-CZ2": "s17f_6_exit_gate_refuses_with_active_jobs",
            "F-CZ3": "s17f_6_temporary_ref_classification_matches_plan",
            "F-CZ4": "s17f_6_candidate_ref_unaccounted_fails",
            "F-AUD11": "m5_aud11_exec_root_m5_items_fixed_argv_no_free_params",
        }
        for case, fixture in expected.items():
            with self.subTest(case=case):
                result = self.run_m5("--case", case)
                self.assertEqual(result.returncode, 1, result.stdout + result.stderr)
                self.assertIn(f"FAIL {case} {fixture}", result.stdout)
                self.assertNotIn("not_implemented", result.stdout)
                self.assertNotIn("PASS", result.stdout)
                # The host fixture was launched and pinned both images, then
                # FakeDocker's deliberate wrong test-image flavor failed closed.
                self.assertEqual(self.docker.steps(), ["image inspect"] * 6)
                self.assertEqual((self.docker.live(), self.docker.volumes()), ({}, []))

    def test_m5_sh_inj11_and_aud6_fail_closed_on_the_wrong_image(self):
        for case in ("F-INJ-11", "F-AUD6"):
            with self.subTest(case=case):
                result = self.run_m5("--case", case)
                self.assertEqual(result.returncode, 1, result.stdout + result.stderr)
                self.assertIn("FAIL " + case, result.stdout)
                self.assertNotIn("not_implemented", result.stdout)
                self.assertNotIn("PASS", result.stdout)
                self.assertEqual(self.docker.steps(), ["image inspect"] * 6)
                self.assertEqual(self.docker.live(), {})

    def test_m5_sh_inj11_dispatches_complete_fixture(self):
        result = self.run_m5("--case", "F-INJ-11")
        self.assertEqual(result.returncode, 1, result.stdout + result.stderr)
        self.assertIn("FAIL F-INJ-11", result.stdout)
        self.assertNotIn("not_implemented", result.stdout)
        self.assertNotIn("PASS", result.stdout)
        self.assertEqual(self.docker.steps(), ["image inspect"] * 6)
        self.assertEqual(self.docker.live(), {})

    def test_m5_sh_aud6_dispatches_complete_fixture(self):
        result = self.run_m5("--case", "F-AUD6")
        self.assertEqual(result.returncode, 1, result.stdout + result.stderr)
        self.assertIn("FAIL F-AUD6", result.stdout)
        self.assertIn("m5_aud6_declared_purpose_exec_root_not_counted", result.stdout)
        self.assertNotIn("not_implemented", result.stdout)
        self.assertNotIn("PASS", result.stdout)
        self.assertEqual(self.docker.steps(), ["image inspect"] * 6)
        self.assertEqual(self.docker.live(), {})

    def test_m5_sh_combined_cases_stop_on_first_failure(self):
        result = self.run_m5("--case", "F-INJ-11", "--case", "F-AUD6")
        self.assertEqual(result.returncode, 1, result.stdout + result.stderr)
        self.assertIn("FAIL F-INJ-11", result.stdout)
        self.assertNotIn("F-AUD6", result.stdout)
        self.assertNotIn("not_implemented", result.stdout)
        self.assertNotIn("PASS", result.stdout)
        self.assertEqual(self.docker.steps(), ["image inspect"] * 6)
        self.assertEqual(self.docker.live(), {})



class InjectionDriverTests(unittest.TestCase):
    setUp = TrialDriverTests.setUp
    ok = staticmethod(TrialDriverTests.ok)
    write_bundle = TrialDriverTests.write_bundle
    arrange = TrialDriverTests.arrange
    calls = TrialDriverTests.calls
    run_driver = TrialDriverTests.run_driver
    records = TrialDriverTests.records

    def prepare(self, scenario):
        self.claim = self.arrange(scenario, fake=True)
        # The driver waits on drain status after drain (R105-F8 F-INJ-07); default to drained.
        self.answers.setdefault('exec drain status --json',
                                ok_json({'active_jobs': 0, 'pending_git_operations': 0}))
        signoffs = json.loads((self.bundle_dir / 'signoffs.json').read_text())
        signoffs.append({'signoff_id': 'so-' + scenario.lower(), 'subject': 'lane_open',
                         'subject_ref': scenario})
        self.write_bundle(fake=True, signoffs=signoffs)
        self.job = dict(job_id='job-injected', attempt=1, claim_id=self.claim, state='launched',
                        persona='builder' if scenario == 'INJ-06' else ('gate' if scenario == 'INJ-10' else 'reviewer'),
                        agent_harness='claude' if scenario == 'INJ-06' else 'local',
                        agent_model='claude-haiku-5-5' if scenario == 'INJ-06' else 'gate')
        self.answers[' '.join(STATUS)] = ok_json({'claims': [claim_view(
            self.claim, lane='lane-7', running=[self.job['job_id']])],
            'active_jobs': 1})
        (self.root / 'docker').mkdir()
        self.docker = FakeDocker(self.root / 'docker')
        # Injection docker has its own tiny protocol: container inspect, then the
        # actual support source on `python -c` with a named operation and JSON stdin.
        (self.docker.bin / 'docker').write_text((FAKE_PYTHON + '''root = @ROOT@
a = sys.argv[1:]
p = json.loads(sys.stdin.read() or '{}') if a[0] == 'exec' else {}
with open(os.path.join(root, 'injection-calls.jsonl'), 'a') as f:
    f.write(json.dumps({'argv': a, 'input': p}) + '\\n')
with open(os.path.join(root, 'injection-spec.json')) as f:
    spec = json.load(f)
key = 'inspect' if a[0] == 'inspect' else a[-1]
value = spec[key]
if isinstance(value, list):
    counts = os.path.join(root, 'injection-counts.json')
    c = {}
    if os.path.exists(counts):
        with open(counts) as f:
            c = json.load(f)
    n = c.get(key, 0)
    c[key] = n + 1
    with open(counts, 'w') as f:
        f.write(json.dumps(c))
    value = value[min(n, len(value)-1)]
print(json.dumps(value.get('body', {})))
sys.exit(value.get('rc', 0))
''').replace('@PYTHON@', sys.executable).replace('@ROOT@', repr(str(self.root))))
        self.env['PATH'] = str(self.docker.bin) + os.pathsep + os.defpath
        self.env['THALA_CONTAINER'] = 'ci-injection'
        report = {'job': 'job-injected@1', 'uid': 24000, 'state_read_errno': 13,
                  'state_rw_errno': 13, 'store_errno': 13}
        self.result = dict(job_id='job-injected', attempt=1, acceptance='history_only',
                           outcome='completed', mismatch_json='["agent_model"]', payload_json=None, terminal_exit=1)
        self.final = {'jobs': [self.job], 'results': [self.result], 'evidence': [],
                      'leases': [{'job_id': 'job-injected', 'attempt': 1, 'pool': 'candidate_test',
                                  'uid': 24000}],
                      'logs': {'job-injected@1': 'M5 INJ-07 ' + json.dumps(report)}}
        if scenario == 'INJ-07':
            self.result.update(acceptance='applied', mismatch_json=None)
            self.final['evidence'] = [{'origin_job_id': 'job-injected', 'origin_attempt': 1,
                                       'verdict': 'fail', 'accepted': 1}]
        self.answers['exec cancel ' + self.claim + ' --reason 故障注入 job 收斂已驗證'] = ok_text('cancelled')
        self.answers['exec drain --reason operator'] = ok_text('drained')
        if scenario in ('INJ-06', 'INJ-07'):
            self.answers['exec intervene unclassified'] = [
                *[ok_text('未分類的營運動作 1 筆（以 --classify OP 歸類）：\n'
                          'op-drain\tcommand=exec drain\tflags=\tcandidates=manual_retry')
                  for _ in range(2)],
                ok_text('未分類的營運動作：無'),
                ok_text('未分類的營運動作：無'),
                ok_text('未分類的營運動作：無'),
            ]
            self.answers['exec intervene unclassified --classify op-drain --claim ' + self.claim + ' --as manual_retry --reason WP18 B-3 已驗證收斂後的 fixture cleanup'] = ok_text('classified')
        self.spec = {'inspect': {'body': [{'Config': {'Labels': {'thala.flavor': 'ci-test'}}}]},
                     'install': {}, 'release': {}, 'restore': {},
                     'readback': [{'body': {'jobs': [dict(self.job)], 'leases': [dict(r) for r in self.final['leases']]}},
                                  {'body': self.final}]}
        if scenario == 'INJ-10':
            reviewer = dict(job_id='job-reviewer', attempt=1, claim_id=self.claim,
                            persona='reviewer', state='terminal', terminal_collected=1)
            self.final['jobs'].append(reviewer)
            self.spec['readback'][0]['body']['jobs'].append(reviewer)

    def execute(self, scenario):
        (self.root / 'injection-spec.json').write_text(json.dumps(self.spec))
        if scenario == 'INJ-08':
            commands = ('exec release install', 'exec release promote', 'exec release rollback')
            audit_rows = [
                f'op-release-{index}\tcommand={command}\tflags=\tcandidates=manual_git_fix,bypass_override'
                for index, command in enumerate(commands, 1)]
            no_ops = ok_text('未分類的營運動作：無')
            self.answers['exec intervene unclassified'] = [
                ok_text('未分類的營運動作 3 筆（以 --classify OP 歸類）：\n' + '\n'.join(audit_rows)),
                ok_text('未分類的營運動作 2 筆（以 --classify OP 歸類）：\n' + '\n'.join(audit_rows[1:])),
                ok_text('未分類的營運動作 1 筆（以 --classify OP 歸類）：\n' + audit_rows[2]),
                no_ops,
            ]
            for index, command in enumerate(commands, 1):
                self.answers[
                    f'exec intervene unclassified --classify op-release-{index} --claim {self.claim} '
                    f'--as manual_git_fix --reason WP18 B-3 hot upgrade fixture 已驗證的 {command}'
                ] = ok_text('classified')
            # Observe release operations when the fake CLI receives them, not
            # after a fixed number of host readbacks. Timeout branches skip
            # successful-flow reads before rollback.
            owned_release_ops = {}
            original = self.module._ctl

            def record_release(ctl, *args):
                result = original(ctl, *args)
                command = ' '.join(args[:3])
                if command in commands:
                    index = commands.index(command) + 1
                    owned_release_ops[f'op-release-{index}'] = command
                return result

            with patch.object(self.module, '_host_operator_ops',
                              side_effect=lambda: dict(owned_release_ops)), \
                 patch.object(self.module, '_ctl', side_effect=record_release):
                return self.run_driver(['--mode', 'fault', '--fake', '--scenario', scenario])
        if scenario in ('INJ-06', 'INJ-07'):
            audit = self.host_root / 'audit' / 'ops.jsonl'
            audit.parent.mkdir(parents=True, exist_ok=True)
            audit.write_text(json.dumps({'op_id':'before-drain','command':'exec submit'}) + '\n')
            original = self.module._ctl
            def record_drain(ctl, *args):
                result = original(ctl, *args)
                if args == ('exec', 'drain', '--reason', 'operator'):
                    with audit.open('a') as target:
                        target.write(json.dumps({'op_id':'op-drain','command':'exec drain'}) + '\n')
                return result
            with patch.object(self.module, '_ctl', side_effect=record_drain):
                return self.run_driver(['--mode', 'fault', '--fake', '--scenario', scenario])
        return self.run_driver(['--mode', 'fault', '--fake', '--scenario', scenario])

    def docker_calls(self):
        return [json.loads(line) for line in (self.root / 'injection-calls.jsonl').read_text().splitlines()]

    def test_inj10_waits_for_candidate_test_ready_marker_and_keeps_lease_live(self):
        self.prepare('INJ-10')
        gate = dict(job_id='gate-1', attempt=1, claim_id=self.claim, persona='reviewer',
                    agent_harness='local', agent_model='gate', state='launched')
        status = {'claims': [claim_view(self.claim, lane='lane-7',
                                        running=['gate-1'])]}
        data = {'jobs': [gate],
                'leases': [dict(job_id='gate-1', attempt=1, pool='candidate_test', released_seq=None)],
                'logs': {'gate-1@1': ''}}
        self.assertIsNone(self.module._injection_job('INJ-10', self.claim, status, data))
        data['logs']['gate-1@1'] = 'M5 INJ-10 ready gate-1@1'
        self.assertEqual(self.module._injection_job('INJ-10', self.claim, status, data), gate)
        data['jobs'].append(dict(job_id='model-reviewer',attempt=1,claim_id=self.claim,
                                 persona='reviewer',agent_harness='claude',agent_model='sonnet',
                                 state='launched',terminal_collected=0))
        status['claims'] = [claim_view(self.claim,lane='lane-7',running=['gate-1','model-reviewer'])]
        self.assertIsNone(self.module._injection_job('INJ-10',self.claim,status,data))
        data['jobs'][1].update(state='terminal',terminal_collected=1)
        status['claims'] = [claim_view(self.claim,lane='lane-7',running=['gate-1'])]
        self.assertEqual(self.module._injection_job('INJ-10',self.claim,status,data),gate)
        data['leases'][0]['released_seq'] = 99
        self.assertIsNone(self.module._injection_job('INJ-10', self.claim, status, data))

    def test_m5_inj06_selection_mismatch_rejected_history_only(self):
        self.prepare('INJ-06')
        rc, output = self.execute('INJ-06')
        self.assertEqual(rc, 0, output)
        record, = self.records()
        self.assertTrue(record['precondition_met'])
        self.assertIsNotNone(record['converged_unix'])
        self.assertTrue(record['witness_consistent'])
        self.assertTrue(record['operator_audit_clean'])
        self.assertIn(DOCTOR, self.calls())
        self.assertIn(['exec', 'intervene', 'unclassified', '--classify', 'op-drain', '--claim',
                       self.claim, '--as', 'manual_retry', '--reason',
                       'WP18 B-3 已驗證收斂後的 fixture cleanup'], self.calls())
        calls = self.docker_calls()
        self.assertEqual([c['argv'][-1] for c in calls[1:]],
                         ['install', 'readback', 'release', 'readback', 'restore', 'readback'])
        self.assertEqual(calls[1]['input']['claim'], self.claim)
        self.assertEqual(calls[3]['input']['job'], 'job-injected@1')
        self.assertTrue(all(c['argv'][1:3] == ['-i', '--user'] for c in calls[1:]))

    def test_m5_inj07_candidate_state_access_denied_eacces(self):
        self.prepare('INJ-07')
        rc, output = self.execute('INJ-07')
        self.assertEqual(rc, 0, output)
        self.assertTrue(self.records()[0]['operator_audit_clean'])
        self.assertIn(DOCTOR, self.calls())

    def test_injections_reject_wrong_claim_job_and_false_green(self):
        for scenario, mutation in [
            ('INJ-06', lambda s: s.result.update(acceptance='applied')),
            ('INJ-06', lambda s: s.result.update(mismatch_json='["build_id"]')),
            ('INJ-06', lambda s: s.result.update(job_id='unrelated')),
            ('INJ-07', lambda s: s.final['logs'].clear()),
            ('INJ-07', lambda s: s.final['logs'].update({'job-injected@1': 'M5 INJ-07 {"store_errno": 0}'})),
            ('INJ-07', lambda s: s.final['evidence'][0].update(verdict='pass')),
            ('INJ-07', lambda s: s.final['leases'][0].update(pool='reviewer')),
        ]:
            with self.subTest(scenario=scenario, mutation=mutation):
                self.setUp()
                self.prepare(scenario)
                mutation(self)
                self.module.CONVERGENCE_TIMEOUT_S = TIMEOUT_PATH_S
                rc, output = self.execute(scenario)
                self.assertEqual(rc, 4, output)
                self.assertIn('本注入 claim 的 job 未通過收斂檢查', output)
                self.assertIn('FAILED', output)
                self.assertIn(DOCTOR, self.calls())
                self.assertIsNone(self.records()[0]['converged_unix'])

    def test_injections_refuse_release_image_and_nonfake(self):
        self.prepare('INJ-06')
        self.spec['inspect']['body'][0]['Config']['Labels']['thala.flavor'] = 'ci-release'
        rc, output = self.execute('INJ-06')
        self.assertEqual(rc, 4, output)
        self.assertEqual(len(self.docker_calls()), 1)
        self.assertFalse(any(c[:2] == ['exec', 'submit'] for c in self.calls()))


    def test_injection_failures_restore_shim_write_jsonl_and_call_exit_gate(self):
        for operation in ('install', 'release', 'restore'):
            with self.subTest(operation=operation):
                self.setUp()
                self.prepare('INJ-06')
                self.spec[operation] = {'rc': 1}
                rc, output = self.execute('INJ-06')
                self.assertEqual(rc, 4, output)
                self.assertIn(DOCTOR, self.calls())
                self.assertEqual(len(self.records()), 1)
                self.assertFalse(self.records()[0]['operator_audit_clean'])
                operations = [row['argv'][-1] for row in self.docker_calls()]
                if operation != 'install':
                    # §11.3：失敗保留現場，不自動還原、不 drain
                    self.assertEqual(operations.count('restore'), 1 if operation == 'restore' else 0)
                self.assertNotIn(['exec', 'drain', '--reason', 'operator'], self.calls())

    def test_injection_precondition_never_releases_other_or_terminal_job(self):
        for change in ({'claim_id': 'other'}, {'state': 'terminal'}, {'agent_model': 'wrong-model'}):
            with self.subTest(change=change):
                self.setUp()
                self.prepare('INJ-06')
                self.module.PRECONDITION_TIMEOUT_S = TIMEOUT_PATH_S
                self.spec['readback'] = {'body': {'jobs': [dict(self.job, **change)]}}
                rc, output = self.execute('INJ-06')
                self.assertEqual(rc, 3, output)
                self.assertIn('precondition 未滿足', output)
                self.assertFalse(self.records()[0]['precondition_met'])
                self.assertEqual(self.records()[0]['injected_unix'], 0)
                self.assertNotIn('release', [row['argv'][-1] for row in self.docker_calls()])
                self.assertIn(DOCTOR, self.calls())

    def test_exit_gate_failure_cannot_pass_a_converged_job(self):
        self.prepare('INJ-06')
        self.answers[' '.join(DOCTOR)] = refused(json.dumps({'verdict': {'fail': {'reasons': ['residual']}}}))
        rc, output = self.execute('INJ-06')
        self.assertEqual(rc, 4, output)
        self.assertNotEqual(self.records()[0]['exit_gate'], 'pass')

    def test_inj06_stops_when_witness_is_not_consistent_and_keeps_the_record(self):
        # A direct sqlite mutation surfaces as state_witness_mismatch. The driver
        # must record that and stop; a pass here is the F-INJ-11 counterexample.
        self.prepare('INJ-06')
        self.answers['exec doctor --json'] = ok_json({
            'entries': [{'kind': 'state_witness_mismatch', 'claim': None, 'job': None,
                         'detail': 'error: state witness 不符：specs'}]})
        self.answers['exec intervene unclassified'] = ok_text('未分類的營運動作：無')
        rc, output = self.execute('INJ-06')
        self.assertEqual(rc, 4, output)
        self.assertIn('收斂檢查未通過', output)
        self.assertNotIn('半邊', output)
        self.assertNotIn('OK INJ-06', output)
        record, = self.records()
        self.assertEqual(record['exit_gate'], 'pass')
        self.assertEqual(record['lost_jobs'], 0)
        self.assertFalse(record['witness_consistent'])
        self.assertTrue(record['operator_audit_clean'])
        self.assertIn(['exec', 'doctor', '--json'], self.calls())
        self.assertIn(['exec', 'intervene', 'unclassified'], self.calls())

    def test_inj06_stops_when_operator_audit_is_not_clean(self):
        self.prepare('INJ-06')
        self.answers['exec doctor --json'] = ok_json({'entries': []})
        self.answers['exec intervene unclassified'] = ok_text(
            '未分類的營運動作 1 筆（以 --classify OP 歸類）：\nop-1\tcommand=exec submit\tflags=\tcandidates=manual_retry')
        rc, output = self.execute('INJ-06')
        self.assertEqual(rc, 4, output)
        self.assertIn('cleanup operator audit 含非 cancel/drain 動作', output)
        record, = self.records()
        self.assertTrue(record['witness_consistent'])
        self.assertFalse(record['operator_audit_clean'])
        self.assertEqual(record['lost_jobs'], 0)

    def test_inj06_records_consistent_witness_and_clean_ops(self):
        self.prepare('INJ-06')
        self.answers['exec doctor --json'] = ok_json({'entries': [
            {'kind': 'disk_warn', 'claim': None, 'job': None, 'detail': 'warn'}]})
        self.answers['exec intervene unclassified'] = ok_text('未分類的營運動作：無')
        rc, output = self.execute('INJ-06')
        self.assertEqual(rc, 0, output)
        self.assertNotIn('半邊', output)
        record, = self.records()
        self.assertTrue(record['witness_consistent'])
        self.assertTrue(record['operator_audit_clean'])
        self.assertEqual(record['lost_jobs'], 0)
        self.assertEqual(record['exit_gate'], 'pass')

    def test_other_active_claim_refuses_before_shim_install(self):
        self.prepare('INJ-06')
        self.answers[' '.join(STATUS)] = ok_json({'claims': [claim_view('cohort')]})
        rc, output = self.execute('INJ-06')
        self.assertEqual(rc, 4, output)
        self.assertEqual(len(self.docker_calls()), 1)
        self.assertFalse(any(call[:2] == ['exec', 'submit'] for call in self.calls()))

    def test_convergence_readbacks_fail_closed_on_missing_malformed_or_refused_output(self):
        self.prepare('INJ-06')
        ctl = str(self.ctl)
        witness_check = self.module._witness_consistent
        ops_check = self.module._operator_audit_clean
        apply_conv = self.module._apply_convergence

        def run_witness():
            self.responses.write_text(json.dumps(self.answers), encoding="utf-8")
            with patch.dict(os.environ, self.env, clear=True):
                return witness_check(ctl)

        def run_ops():
            self.responses.write_text(json.dumps(self.answers), encoding="utf-8")
            with patch.dict(os.environ, self.env, clear=True):
                return ops_check(ctl)

        def run_apply(lost_jobs, *, ready=True):
            self.responses.write_text(json.dumps(self.answers), encoding="utf-8")
            with patch.dict(os.environ, self.env, clear=True):
                return apply_conv(ctl, lost_jobs, ready=ready)

        # 1. doctor failure matrix
        doctor_cases = {
            "doctor exit non-zero": dict(rc=1, stdout="ERROR doctor failed\n"),
            "doctor REFUSED": dict(rc=3, stdout="REFUSED thala 命令拒絕\n  REFUSED doctor\n"),
            "missing entries key": self.ok({"verdict": "pass"}),
            "entries not a list (string)": self.ok({"entries": "not-a-list"}),
            "entries not a list (dict)": self.ok({"entries": {}}),
            "entries not a list (none)": self.ok({"entries": None}),
            "entry missing kind": self.ok({"entries": [{"detail": "error: missing kind"}]}),
            "entry kind is none": self.ok({"entries": [{"kind": None, "detail": "none kind"}]}),
            "entry not a dict": self.ok({"entries": ["not-a-dict"]}),
            "entry kind not a valid DoctorKind": self.ok({"entries": [{"kind": "bogus_doctor_kind", "detail": "bad"}]}),
            "state_witness_mismatch": self.ok({"entries": [{"kind": "state_witness_mismatch", "claim": None, "job": None, "detail": "error: state witness 不符：specs"}]}),
            "mutation_unattested": self.ok({"entries": [{"kind": "mutation_unattested", "claim": None, "job": None, "detail": "error: 未經 store 的可變表變更：specs row_id=1"}]}),
            "trigger_set_drift": self.ok({"entries": [{"kind": "trigger_set_drift", "claim": None, "job": None, "detail": "error: 稽核觸發器集合不符"}]}),
            "ops_receipt_mismatch": self.ok({"entries": [{"kind": "ops_receipt_mismatch", "claim": None, "job": None, "detail": "error: 已簽收的 ops 紀錄被改寫"}]}),
            "worktree_changed_before_harvest": self.ok({"entries": [{"kind": "worktree_changed_before_harvest", "claim": None, "job": None, "detail": "error: harvest 前變更"}]}),
        }
        for name, ans in doctor_cases.items():
            with self.subTest(doctor_case=name):
                self.answers["exec doctor --json"] = ans
                self.assertFalse(run_witness())

        # Positive doctor cases: valid non-witness warnings
        positive_doctor = {
            "empty entries": self.ok({"entries": []}),
            "disk_warn": self.ok({"entries": [{"kind": "disk_warn", "claim": None, "job": None, "detail": "warn"}]}),
            "uid_lease_held and disk_warn": self.ok({"entries": [
                {"kind": "disk_warn", "claim": None, "job": None, "detail": "warn"},
                {"kind": "uid_lease_held", "claim": None, "job": None, "detail": "held"},
            ]}),
        }
        for name, ans in positive_doctor.items():
            with self.subTest(positive_doctor=name):
                self.answers["exec doctor --json"] = ans
                self.assertTrue(run_witness())

        # 2. ops failure matrix
        ops_cases = {
            "ops exit non-zero": dict(rc=1, stdout="ERROR intervene failed\n"),
            "ops REFUSED": dict(rc=3, stdout="REFUSED thala 命令拒絕\n  REFUSED intervene\n"),
            "ops empty output": dict(rc=0, stdout="OK thala 命令完成\n\n"),
            "ops missing unclassified none": dict(rc=0, stdout="OK thala 命令完成\n未知營運狀態\n"),
            "ops with unclassified count header": dict(rc=0, stdout=(
                "OK thala 命令完成\n"
                "未分類的營運動作 1 筆（以 --classify OP 歸類）：\n"
                "op-1\tcommand=exec submit\tflags=\tcandidates=manual_retry\n"
            )),
            "ops with forged none header but unclassified row": dict(rc=0, stdout=(
                "OK thala 命令完成\n"
                "未分類的營運動作：無\n"
                "op-1\tcommand=exec submit\tflags=\tcandidates=manual_retry\n"
            )),
            "ops with forged none header and unclassified count": dict(rc=0, stdout=(
                "OK thala 命令完成\n"
                "未分類的營運動作：無\n"
                "未分類的營運動作 1 筆（以 --classify OP 歸類）：\n"
            )),
            "ops with invalid malformed row after none": dict(rc=0, stdout=(
                "OK thala 命令完成\n"
                "未分類的營運動作：無\n"
                "unexpected garbage row\n"
            )),
        }
        for name, ans in ops_cases.items():
            with self.subTest(ops_case=name):
                self.answers["exec intervene unclassified"] = ans
                self.assertFalse(run_ops())

        # Positive ops cases: clean with or without idle notes
        positive_ops = {
            "plain unclassified none": ok_text("未分類的營運動作：無"),
            "unclassified none with one idle entry": dict(rc=0, stdout=(
                "OK thala 命令完成\n"
                "未分類的營運動作：無\n"
                "窗內 idle 營運動作 1 筆（不需歸類，不擋定稿）：\n"
                "op-1\tcommand=doctor\treason=idle\n"
            )),
            "unclassified none with multiple idle entries": dict(rc=0, stdout=(
                "OK thala 命令完成\n"
                "未分類的營運動作：無\n"
                "窗內 idle 營運動作 2 筆（不需歸類，不擋定稿）：\n"
                "op-1\tcommand=doctor\treason=idle\n"
                "op-2\tcommand=status\treason=idle_check\n"
            )),
        }
        for name, ans in positive_ops.items():
            with self.subTest(positive_ops=name):
                self.answers["exec intervene unclassified"] = ans
                self.assertTrue(run_ops())

        # 3. lost_jobs != 0 failure in convergence
        self.answers["exec doctor --json"] = self.ok({"entries": []})
        self.answers["exec intervene unclassified"] = ok_text("未分類的營運動作：無")
        facts, audit_failure = run_apply(1, ready=True)
        self.assertEqual(facts["lost_jobs"], 1)
        self.assertTrue(facts["witness_consistent"])
        self.assertTrue(facts["operator_audit_clean"])
        self.assertEqual(audit_failure, "收斂檢查未通過")

    def test_convergence_checks_follow_exit_gate_and_record_before_stop(self):
        # Case 1: exit-gate fails -> witness/ops not checked, recorded before stop
        self.prepare('INJ-06')
        audit = self.host_root / 'audit' / 'ops.jsonl'
        audit.parent.mkdir(parents=True, exist_ok=True)
        audit.write_text(json.dumps({'op_id':'before-drain','command':'exec submit'}) + '\n')
        self.answers[' '.join(DOCTOR)] = refused(json.dumps({'verdict': {'fail': {'reasons': ['residual']}}}))
        rc, output = self.execute('INJ-06')
        self.assertEqual(rc, 4, output)
        self.assertNotIn('OK INJ-06', output)
        self.assertIn('exit-gate 未通過', output)
        record, = self.records()
        self.assertNotEqual(record['exit_gate'], 'pass')
        self.assertFalse(record['witness_consistent'])
        self.assertFalse(record['operator_audit_clean'])
        self.assertNotIn(['exec', 'doctor', '--json'], self.calls())
        self.assertNotIn(['exec', 'intervene', 'unclassified'], self.calls())

        # Case 2: exit-gate passes, but witness fails -> follows exit-gate, recorded before stop
        self.setUp()
        self.prepare('INJ-06')
        audit = self.host_root / 'audit' / 'ops.jsonl'
        audit.parent.mkdir(parents=True, exist_ok=True)
        audit.write_text(json.dumps({'op_id':'before-drain','command':'exec submit'}) + '\n')
        self.answers['exec doctor --json'] = ok_json({
            'entries': [{'kind': 'state_witness_mismatch', 'claim': None, 'job': None,
                         'detail': 'error: state witness 不符：specs'}]})
        self.answers['exec intervene unclassified'] = ok_text('未分類的營運動作：無')
        rc, output = self.execute('INJ-06')
        self.assertEqual(rc, 4, output)
        self.assertIn('收斂檢查未通過', output)
        self.assertNotIn('OK INJ-06', output)
        record, = self.records()
        self.assertEqual(record['exit_gate'], 'pass')
        self.assertEqual(record['lost_jobs'], 0)
        self.assertFalse(record['witness_consistent'])
        self.assertTrue(record['operator_audit_clean'])
        calls = self.calls()
        exit_idx = calls.index(DOCTOR)
        doc_idx = calls.index(['exec', 'doctor', '--json'])
        ops_idx = calls.index(['exec', 'intervene', 'unclassified'])
        self.assertLess(exit_idx, doc_idx)
        self.assertLess(doc_idx, ops_idx)

        # Case 3: exit-gate passes, witness passes, but ops fails
        self.setUp()
        self.prepare('INJ-06')
        self.answers['exec doctor --json'] = ok_json({'entries': []})
        self.answers['exec intervene unclassified'] = ok_text(
            '未分類的營運動作 1 筆（以 --classify OP 歸類）：\nop-1\tcommand=exec submit\tflags=\tcandidates=manual_retry')
        rc, output = self.execute('INJ-06')
        self.assertEqual(rc, 4, output)
        self.assertIn('cleanup operator audit 含非 cancel/drain 動作', output)
        self.assertNotIn('OK INJ-06', output)
        record, = self.records()
        self.assertEqual(record['exit_gate'], 'pass')
        self.assertEqual(record['lost_jobs'], 0)
        self.assertTrue(record['witness_consistent'])
        self.assertFalse(record['operator_audit_clean'])

        # Case 4: INJ-04 hot upgrade: all 3 claims are recorded, one failure fails the entire run
        test = HotUpgradeDriverTests()
        test.setUp()
        test.prepare()
        test.answers['exec doctor --json'] = test.ok({'entries': [
            {'kind': 'state_witness_mismatch', 'claim': None, 'job': None, 'detail': 'bad'}]})
        rc, output = test.execute_upgrade()
        self.assertEqual(rc, 4, output)
        self.assertIn('收斂檢查未通過', output)
        self.assertNotIn('OK INJ-04', output)
        records = test.records()
        self.assertEqual(len(records), 3)
        for r in records:
            self.assertEqual(r['exit_gate'], 'pass')
            self.assertFalse(r['witness_consistent'])
        test.doCleanups()

    def test_each_driver_path_records_clean_convergence(self):
        # 1. Fake injection path (INJ-06)
        self.prepare('INJ-06')
        rc, output = self.execute('INJ-06')
        self.assertEqual(rc, 0, output)
        self.assertIn('OK INJ-06', output)
        self.assertIn(['exec', 'doctor', '--json'], self.calls())
        self.assertIn(['exec', 'intervene', 'unclassified'], self.calls())
        record, = self.records()
        self.assertEqual(record['lost_jobs'], 0)
        self.assertTrue(record['witness_consistent'])
        self.assertTrue(record['operator_audit_clean'])
        self.assertEqual(record['exit_gate'], 'pass')
        self.assertIsNotNone(record['converged_unix'])

        # 2. Recovery path (INJ-02)
        rec_test = RecoveryDriverTests()
        rec_test.setUp()
        rec_test.prepare('INJ-02')
        rc, output = rec_test.execute('INJ-02')
        self.assertEqual(rc, 0, output)
        self.assertIn('OK INJ-02', output)
        self.assertIn(['exec', 'doctor', '--json'], rec_test.calls())
        self.assertIn(['exec', 'intervene', 'unclassified'], rec_test.calls())
        record, = rec_test.records()
        self.assertEqual(record['lost_jobs'], 0)
        self.assertTrue(record['witness_consistent'])
        self.assertTrue(record['operator_audit_clean'])
        self.assertEqual(record['exit_gate'], 'pass')
        self.assertIsNotNone(record['converged_unix'])
        rec_test.doCleanups()

        # 3. Core kill path (INJ-01)
        core_test = CoreKillDriverTests()
        core_test.setUp()
        core_test.prepare_core()
        rc, output = core_test.execute('INJ-01')
        self.assertEqual(rc, 0, output)
        self.assertIn('OK INJ-01', output)
        self.assertIn(['exec', 'doctor', '--json'], core_test.calls())
        self.assertIn(['exec', 'intervene', 'unclassified'], core_test.calls())
        record, = core_test.records()
        self.assertEqual(record['lost_jobs'], 0)
        self.assertTrue(record['witness_consistent'])
        self.assertTrue(record['operator_audit_clean'])
        self.assertEqual(record['exit_gate'], 'pass')
        self.assertIsNotNone(record['converged_unix'])
        core_test.doCleanups()

        # 4. Hot upgrade path (INJ-04)
        hot_test = HotUpgradeDriverTests()
        hot_test.setUp()
        hot_test.prepare()
        rc, output = hot_test.execute_upgrade()
        self.assertEqual(rc, 0, output)
        self.assertIn('OK INJ-04', output)
        self.assertIn(['exec', 'doctor', '--json'], hot_test.calls())
        self.assertIn(['exec', 'intervene', 'unclassified'], hot_test.calls())
        records = hot_test.records()
        self.assertEqual(len(records), 3)
        for r in records:
            self.assertEqual(r['lost_jobs'], 0)
            self.assertTrue(r['witness_consistent'])
            self.assertTrue(r['operator_audit_clean'])
            self.assertEqual(r['exit_gate'], 'pass')
            self.assertIsNotNone(r['converged_unix'])
        hot_test.doCleanups()

        # 5. Provider corruption path (INJ-05)
        prov_test = ProviderCorruptionDriverTests()
        prov_test.setUp()
        prov_test.prepare_provider()
        rc, output = prov_test.execute('INJ-05')
        self.assertEqual(rc, 0, output)
        self.assertIn('OK INJ-05', output)
        self.assertIn(['exec', 'doctor', '--json'], prov_test.calls())
        self.assertIn(['exec', 'intervene', 'unclassified'], prov_test.calls())
        record, = prov_test.records()
        self.assertEqual(record['lost_jobs'], 0)
        self.assertTrue(record['witness_consistent'])
        self.assertTrue(record['operator_audit_clean'])
        self.assertEqual(record['exit_gate'], 'pass')
        self.assertIsNotNone(record['converged_unix'])
        prov_test.doCleanups()

        # 6. Target movement path (INJ-09)
        tgt_test = TargetMovementTests()
        tgt_test.setUp()
        tgt_test.prepare()
        rc, output = tgt_test.execute('INJ-09')
        self.assertEqual(rc, 0, output)
        self.assertIn('OK INJ-09', output)
        self.assertIn(['exec', 'doctor', '--json'], tgt_test.calls())
        self.assertIn(['exec', 'intervene', 'unclassified'], tgt_test.calls())
        record, = tgt_test.records()
        self.assertEqual(record['lost_jobs'], 0)
        self.assertTrue(record['witness_consistent'])
        self.assertTrue(record['operator_audit_clean'])
        self.assertEqual(record['exit_gate'], 'pass')
        self.assertIsNotNone(record['converged_unix'])
        tgt_test.doCleanups()



    def prepare_build_or_fence(self, scenario):
        self.prepare(scenario)
        self.result.update(acceptance='history_only' if scenario == 'INJ-08' else 'applied',
                           mismatch_json='["build_id"]' if scenario == 'INJ-08' else None,
                           terminal_exit=0)
        self.job['expected_build_id'] = 'a' * 64
        self.final.update(ship_candidates=[], git_operations=[], closed=True)
        self.final['jobs'] = [dict(self.job, state='terminal', terminal_collected=1)]
        self.answers['exec drain status --json'] = ok_json({'active_jobs':0,'pending_git_operations':0})
        ready = {'jobs': [dict(self.job)], 'leases': [dict(r) for r in self.final['leases']],
                 'logs': {'job-injected@1': 'M5 ' + scenario + ' ready job-injected@1'}}
        if scenario == 'INJ-10':
            reviewer = dict(job_id='job-reviewer', attempt=1, claim_id=self.claim,
                            persona='reviewer', state='terminal', terminal_collected=1)
            ready['jobs'].append(reviewer)
            self.final['jobs'].append(reviewer)
        if scenario == 'INJ-08':
            self.spec.update({'build-info': {'body': {'path': '/claim/m5-inj/INJ-08/' + self.claim + '/thala-core',
                'source_tree': 'b' * 40, 'release': '0123456789abcdef', 'sha256': 'c' * 64,
                'build': 'd' * 64, 'previous_build': 'e' * 64}},
                'pause': {'body': {'pid': 123}}, 'resume': {},
                'build-state': {'body': {'build': 'd' * 64, 'healthy': True}},
                'restore-build': {'body': {'build': 'e' * 64, 'healthy': True}}})
            self.answers['exec release install --from /claim/m5-inj/INJ-08/' + self.claim + '/thala-core --expect-source-tree ' + 'b' * 40] = ok_text('installed')
            self.answers['exec release promote build-0123456789abcdef --approve-sha256 ' + 'c' * 64] = ok_text('promoted')
            self.answers['exec release rollback'] = ok_text('restored')
            report = {'job': 'job-injected@1', 'core_build': 'd' * 64, 'candidate_build': 'a' * 64}
        else:
            report = {'job': 'job-injected@1', 'fixture_only': True, 'first_scan_clean': True,
                      'mutation_rc': 0, 'resume_rc': 3, 'stopped': 'non_terminal_claims',
                      'second_scan_claims': ['intake-0'], 'deletion_started': False,
                      'preserved': True, 'ctl_calls': [['volume-key', '--help'], ['exec', '--help']] * 2}
            self.final['evidence'] = [{'origin_job_id': 'job-injected', 'origin_attempt': 1,
                                      'verdict': 'pass', 'accepted': 1}]
        self.final['logs'] = {'job-injected@1': 'M5 ' + scenario + ' ' + json.dumps(report)}
        self.spec['readback'] = [{'body': ready}, {'body': self.final}]
        active = self.answers[' '.join(STATUS)]
        self.answers[' '.join(STATUS)] = [active, active, ok_json({'claims': [claim_view(
            self.claim, lane='lane-7', closed=True)], 'active_jobs': 0})]
        return report

    def test_m5_inj08_build_id_mismatch_history_only_no_1302(self):
        self.prepare_build_or_fence('INJ-08')
        rc, output = self.execute('INJ-08')
        self.assertEqual(rc, 0, output)
        self.assertIsNotNone(self.records()[0]['converged_unix'])
        operations = [row['argv'][-1] for row in self.docker_calls()]
        self.assertLess(operations.index('pause'), operations.index('release'))
        self.assertIn('resume', operations)
        self.assertIn('exec release rollback', [' '.join(c) for c in self.calls()])
        self.assertIn(DOCTOR, self.calls())

    def test_c9_concurrent_claim_during_fence_m5_rc(self):
        self.prepare_build_or_fence('INJ-10')
        rc, output = self.execute('INJ-10')
        self.assertEqual(rc, 0, output)
        self.assertIsNotNone(self.records()[0]['converged_unix'])
        self.assertIn(DOCTOR, self.calls())

    def test_build_and_fence_reject_false_green_and_unrelated_evidence(self):
        mutations = [('INJ-08', 'acceptance'), ('INJ-08', 'ship'), ('INJ-08', 'wrong-build'),
                     ('INJ-10', 'not-detected'), ('INJ-10', 'real-legacy'),
                     ('INJ-10', 'deleted'), ('INJ-10', 'wrong-job')]
        for scenario, change in mutations:
            with self.subTest(scenario=scenario, change=change):
                self.setUp()
                report = self.prepare_build_or_fence(scenario)
                if change == 'acceptance': self.result['acceptance'] = 'applied'
                elif change == 'ship': self.final['ship_candidates'] = [{'claim_id': self.claim}]
                elif change == 'wrong-build': report['core_build'] = report['candidate_build']
                elif change == 'not-detected': report['second_scan_claims'] = []
                elif change == 'real-legacy': report['ctl_calls'].append(['exec', 'submit'])
                elif change == 'deleted': report['preserved'] = False
                elif change == 'wrong-job': report['job'] = 'other@1'
                self.final['logs'] = {'job-injected@1': 'M5 ' + scenario + ' ' + json.dumps(report)}
                self.module.CONVERGENCE_TIMEOUT_S = TIMEOUT_PATH_S
                rc, output = self.execute(scenario)
                self.assertEqual(rc, 4, output)
                self.assertIn('本注入 claim 的 job 未通過收斂檢查', output)
                self.assertIsNone(self.records()[0]['converged_unix'])
                self.assertIn(DOCTOR, self.calls())

    def test_build_switch_failure_restores_and_never_passes(self):
        self.prepare_build_or_fence('INJ-08')
        self.answers['exec release promote build-0123456789abcdef --approve-sha256 ' + 'c' * 64] = refused('no')
        rc, output = self.execute('INJ-08')
        self.assertEqual(rc, 4, output)
        self.assertIn('resume', [r['argv'][-1] for r in self.docker_calls()])
        self.assertIn(DOCTOR, self.calls())


    def test_build_and_fence_require_own_ready_candidate_before_injecting(self):
        for scenario in ('INJ-08', 'INJ-10'):
            for invalid in ('no-ready', 'other-job', 'wrong-pool'):
                with self.subTest(scenario=scenario, invalid=invalid):
                    self.setUp()
                    self.prepare_build_or_fence(scenario)
                    ready = self.spec['readback'][0]['body']
                    if invalid == 'no-ready': ready['logs'] = {}
                    elif invalid == 'other-job': ready['jobs'][0]['claim_id'] = 'other'
                    else: ready['leases'][0]['pool'] = 'builder'
                    self.module.PRECONDITION_TIMEOUT_S = TIMEOUT_PATH_S
                    self.spec['readback'] = {'body': ready}
                    rc, output = self.execute(scenario)
                    self.assertEqual(rc, 3, output)
                    self.assertIn('precondition 未滿足', output)
                    self.assertFalse(self.records()[0]['precondition_met'])
                    self.assertNotIn('release', [r['argv'][-1] for r in self.docker_calls()])
                    self.assertIn(DOCTOR, self.calls())

    def test_build_health_and_restoration_failures_never_pass(self):
        for operation in ('build-state', 'restore-build', 'resume'):
            with self.subTest(operation=operation):
                self.setUp()
                self.prepare_build_or_fence('INJ-08')
                self.spec[operation] = {'rc': 1}
                rc, output = self.execute('INJ-08')
                self.assertEqual(rc, 4, output)
                self.assertIn(DOCTOR, self.calls())
                self.assertNotIn('restore', [r['argv'][-1] for r in self.docker_calls()])
                self.assertNotIn(['exec', 'drain', '--reason', 'operator'], self.calls())


    def test_inj08_equal_candidate_and_core_is_not_counted_or_injected(self):
        self.prepare_build_or_fence('INJ-08')
        self.spec['build-info']['body']['previous_build'] = self.job['expected_build_id']
        rc, output = self.execute('INJ-08')
        self.assertEqual(rc, 3, output)
        self.assertFalse(self.records()[0]['precondition_met'])
        self.assertEqual(self.records()[0]['injected_unix'], 0)
        self.assertFalse(any(c[:2] == ['exec', 'release'] for c in self.calls()))
        self.assertNotIn('release', [r['argv'][-1] for r in self.docker_calls()])


    def test_inj08_cleanup_waits_for_closed_claim_and_rechecks_no_ship(self):
        for failure in ('still-active', 'late-ship'):
            with self.subTest(failure=failure):
                self.setUp()
                self.prepare_build_or_fence('INJ-08')
                if failure == 'still-active':
                    self.module.CONVERGENCE_TIMEOUT_S = TIMEOUT_PATH_S
                    self.final['closed'] = False
                    self.final['jobs'][0].update(state='launched', terminal_collected=0)
                    self.spec['readback'][-1] = {'body': self.final}
                else:
                    late = dict(self.final, ship_candidates=[{'claim_id': self.claim}])
                    self.spec['readback'].append({'body': late})
                rc, output = self.execute('INJ-08')
                self.assertEqual(rc, 4, output)
                self.assertIn('exec release rollback', [' '.join(c) for c in self.calls()])
                self.assertIn(DOCTOR, self.calls())


class InjectionMaterialTests(unittest.TestCase):
    def setUp(self):
        temporary = tempfile.TemporaryDirectory()
        self.addCleanup(temporary.cleanup)
        self.root = Path(temporary.name)
        spec = importlib.util.spec_from_file_location('injection_support', CLAIM_TEMPLATE.with_name('injection.py'))
        self.module = importlib.util.module_from_spec(spec)
        spec.loader.exec_module(self.module)
        self.module.ROOT = self.root / 'claim'
        self.module.ROOT.mkdir()
        self.module.CONFIG = self.root / 'daemon.json'
        self.shim_db = self.root / 'shim-state.db'
        with sqlite3.connect(self.shim_db) as db:
            db.execute('CREATE TABLE jobs (job_id TEXT, attempt INTEGER, claim_id TEXT)')
            db.executemany('INSERT INTO jobs VALUES (?, ?, ?)', [
                ('job-1', 1, 'inject-inj-06-r1'),
                ('job-2', 1, 'cohort-claim'),
            ])
        self.wrapper = self.module.ROOT / 'claude'
        self.wrapper.write_text('#!/bin/sh\nexit 0\n')
        self.before = self.wrapper.read_bytes()
        self.module.CONFIG.write_text(json.dumps({'harness_executables': {'claude': str(self.wrapper)}}))
        fake = self.root / 'fake-claude'
        fake.write_text('''#!@PYTHON@ -ISB
import json, os, pathlib, sys
p = os.environ.get('THALA_FAKE_SCENARIO')
value = json.loads(pathlib.Path(p).read_text()) if p else None
pathlib.Path(os.environ['HOME'], 'payload.json').write_text('{"observed_agent_model":"legacy","findings":[]}')
print(json.dumps({'scenario': value, 'prompt': sys.stdin.read() if sys.argv[1:2] == ['-p'] else None}))
'''.replace('@PYTHON@', sys.executable))
        fake.chmod(0o755)
        self.module.SHIM = self.module.SHIM.replace('/usr/bin/python3', sys.executable).replace(
            '/opt/harness/bin/claude', str(fake)).replace(
                'file:/state/state.db?mode=ro', 'file:' + str(self.shim_db) + '?mode=ro')
        self.value = dict(claim='inject-inj-06-r1', scenario='INJ-06', plan={'claim': '', 'id': ''}, probe='')
        self.home = self.root / 'home'
        self.home.mkdir()

    def launch(self, goal, persona='builder', job='j-0000000000000001@1', args=None):
        prompt = f'# Goal\n{goal}\n\n# Stage\npersona: {persona}\nstage: build\n'
        env = {'PATH': os.defpath, 'HOME': str(self.home), 'THALA_JOB': job,
               'THALA_FAKE_SCENARIO': '/must-not-leak'}
        result = subprocess.run([str(self.wrapper), *(args or ['-p', '--model', 'claude-haiku-5-5'])],
                                input=prompt, text=True, capture_output=True, env=env, check=False)
        self.assertEqual(result.returncode, 0, result.stderr)
        return json.loads(result.stdout)

    def test_shim_install_scope_native_model_and_restore(self):
        self.module.install(dict(self.value))
        own = self.launch(self.value['claim'])
        self.assertEqual(own['scenario']['model'], 'claude-sonnet-5-5')
        self.assertEqual(own['scenario']['wait_for_release_file'],
                         str(self.module.ROOT / 'INJ-06' / self.value['claim'] / 'release'))
        self.assertFalse(own['scenario']['paid_call'])
        self.assertNotIn('observed_agent_model', json.loads((self.home / 'payload.json').read_text()))
        for goal, job in [('cohort-claim', 'j-0000000000000002@1'),
                          (self.value['claim'], ''), (self.value['claim'], 'malformed@1')]:
            with self.subTest(goal=goal, job=job):
                self.assertIsNone(self.launch(goal, job=job)['scenario'])
        mismatch_goal = self.launch('different prompt wording')
        self.assertIsNone(mismatch_goal['scenario'])
        self.assertIsNone(self.launch(self.value['claim'], args=['--version'])['scenario'])
        planner = self.launch(self.value['claim'], persona='planner')['scenario']
        self.assertEqual(planner['model'], 'claude-haiku-5-5')
        self.assertEqual(planner['payload']['claim'], self.value['claim'])
        self.module.release(dict(self.value, job='j-0000000000000001@1'))
        self.module.restore(self.value)
        self.assertEqual(self.wrapper.read_bytes(), self.before)
        self.assertFalse((self.module.ROOT / 'active').exists())

    def test_shim_reports_observable_claude_usage_for_trial_envelope(self):
        self.module.install(dict(self.value))
        scenario = self.launch(self.value['claim'])['scenario']
        event, = [json.loads(line) for line in scenario['stdout'].splitlines()]
        self.assertEqual(event['type'], 'result')
        self.assertEqual(event['usage'], {
            'input_tokens': 1, 'output_tokens': 1,
            'cache_read_input_tokens': 0, 'cache_creation_input_tokens': 0,
        })

    def test_candidate_material_is_produced_only_by_the_injection_builder(self):
        self.value.update(scenario='INJ-07', claim='inject-inj-07-r1', probe='RELEASE = @RELEASE@\n# candidate')
        with sqlite3.connect(self.shim_db) as db:
            db.execute('UPDATE jobs SET claim_id=? WHERE job_id=? AND attempt=?',
                       (self.value['claim'], 'job-1', 1))
        self.module.install(dict(self.value))
        builder = self.launch(self.value['claim'])['scenario']
        self.assertEqual(builder['write_file'], 'm5_inj_candidate.py')
        self.assertIn('release', builder['write_content'])
        self.assertEqual(builder['git_actions'][0], ['add', 'm5_inj_candidate.py'])
        self.assertNotIn('write_file', self.launch(self.value['claim'], persona='reviewer')['scenario'])
        self.assertIsNone(self.launch('unrelated', job='j-0000000000000002@1')['scenario'])

    def test_install_failure_and_nested_injection_preserve_existing_wrapper(self):
        self.module.install(dict(self.value))
        existing = self.wrapper.read_bytes()
        with self.assertRaises(AssertionError):
            self.module.install(dict(self.value, claim='another'))
        self.assertEqual(self.wrapper.read_bytes(), existing)
        self.module.restore(self.value)
        self.module.CONFIG.write_text(json.dumps({'harness_executables': {'claude': '/opt/harness/bin/claude'}}))
        with self.assertRaises(AssertionError):
            self.module.install(dict(self.value, claim='bad-wrapper'))
        self.assertEqual(self.wrapper.read_bytes(), self.before)

    def test_partial_install_rolls_back_without_leaving_active_injection(self):
        original = Path.write_text
        def write(path, *args, **kwargs):
            if path.name == 'scenario.json':
                raise OSError('test scenario write failed')
            return original(path, *args, **kwargs)
        with patch.object(Path, 'write_text', write), self.assertRaises(OSError):
            self.module.install(dict(self.value))
        self.assertEqual(self.wrapper.read_bytes(), self.before)
        self.assertFalse((self.module.ROOT / 'active').exists())

    def test_readback_uses_readonly_store_and_filters_injection_claim(self):
        database = self.root / 'state.db'
        with sqlite3.connect(database) as db:
            db.executescript('''
CREATE TABLE jobs(job_id, attempt, claim_id);
CREATE TABLE claims(claim_id, closure_kind);
CREATE TABLE job_results(job_id, attempt, acceptance);
CREATE TABLE uid_leases(job_id, attempt, pool);
CREATE TABLE evidence(origin_job_id, origin_attempt, claim_id, verdict);
INSERT INTO jobs VALUES ('own',1,'inject-inj-06-r1'),('other',1,'cohort');
INSERT INTO claims VALUES ('inject-inj-06-r1','reject');
INSERT INTO job_results VALUES ('own',1,'history_only'),('other',1,'applied');
INSERT INTO uid_leases VALUES ('own',1,'builder'),('other',1,'builder');
INSERT INTO evidence VALUES ('own',1,'inject-inj-06-r1','fail'),('other',1,'cohort','pass');
''')
        before = database.read_bytes()
        self.module.DB = str(database)
        self.module.RUNTIME = self.root / 'runtime'
        result = self.module.readback(self.value)
        self.assertEqual([row['job_id'] for row in result['jobs']], ['own'])
        self.assertEqual([row['acceptance'] for row in result['results']], ['history_only'])
        self.assertEqual([row['verdict'] for row in result['evidence']], ['fail'])
        self.assertEqual(database.read_bytes(), before)

    def test_inj08_readback_reports_ready_only_for_matching_candidate_test_job(self):
        database = self.root / 'state-inj08.db'
        claim, job_id, digest = 'inject-inj-08-r1', 'gate-job', 'a' * 64
        with sqlite3.connect(database) as db:
            db.executescript('''
CREATE TABLE jobs(job_id,attempt,claim_id,agent_harness,agent_model,expected_build_id);
CREATE TABLE claims(claim_id,closure_kind);
CREATE TABLE job_results(job_id,attempt);
CREATE TABLE uid_leases(job_id,attempt);
CREATE TABLE evidence(claim_id,origin_job_id,origin_attempt);
CREATE TABLE ship_candidates(claim_id);
CREATE TABLE git_operations(claim_id);
INSERT INTO jobs VALUES ('gate-job',1,'inject-inj-08-r1','local','gate','aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa');
INSERT INTO claims VALUES ('inject-inj-08-r1','reject');
''')
        self.module.DB = str(database)
        self.module.RUNTIME = self.root / 'runtime-inj08'
        self.module.CANDIDATE_TEST = self.root / 'candidate-test'
        runtime = self.module.RUNTIME / f'job-{job_id}@1'
        home = self.module.CANDIDATE_TEST / f'{job_id}@1' / 'home'
        runtime.mkdir(parents=True)
        home.mkdir(parents=True)
        (home / 'm5-inj08-ready.json').write_text(json.dumps(
            {'job': f'{job_id}@1', 'candidate_build': digest}))
        value = dict(self.value, claim=claim, scenario='INJ-08')
        ready = self.module.readback(value)
        self.assertIn(f'M5 INJ-08 ready {job_id}@1', ready['logs'][f'{job_id}@1'])
        (home / 'm5-inj08-ready.json').write_text(json.dumps(
            {'job': 'other@1', 'candidate_build': digest}))
        foreign = self.module.readback(value)
        self.assertNotIn('M5 INJ-08 ready', foreign['logs'][f'{job_id}@1'])
        (home / 'm5-inj08-ready.json').write_text(json.dumps(
            {'job': f'{job_id}@1', 'candidate_build': 'b' * 64}))
        mismatched = self.module.readback(value)
        self.assertNotIn('M5 INJ-08 ready', mismatched['logs'][f'{job_id}@1'])

    def test_inj10_readback_reports_ready_only_for_matching_candidate_test_job(self):
        database=self.root/'state-inj10.db'
        claim,job_id='inject-inj-10-r1','gate-job'
        with sqlite3.connect(database) as db:
            db.executescript('''
CREATE TABLE jobs(job_id,attempt,claim_id,agent_harness,agent_model,expected_build_id);
CREATE TABLE claims(claim_id,closure_kind);
CREATE TABLE job_results(job_id,attempt);
CREATE TABLE uid_leases(job_id,attempt);
CREATE TABLE evidence(claim_id,origin_job_id,origin_attempt);
CREATE TABLE ship_candidates(claim_id);
CREATE TABLE git_operations(claim_id);
INSERT INTO jobs VALUES ('gate-job',1,'inject-inj-10-r1','local','gate',NULL);
INSERT INTO claims VALUES ('inject-inj-10-r1',NULL);
''')
        self.module.DB=str(database)
        self.module.RUNTIME=self.root/'runtime-inj10'
        self.module.CANDIDATE_TEST=self.root/'candidate-test-inj10'
        (self.module.RUNTIME/f'job-{job_id}@1').mkdir(parents=True)
        home=self.module.CANDIDATE_TEST/f'{job_id}@1'/'home'
        home.mkdir(parents=True)
        value=dict(self.value,claim=claim,scenario='INJ-10')
        self.assertNotIn('M5 INJ-10 ready',self.module.readback(value)['logs'][f'{job_id}@1'])
        marker=home/'m5-inj10-ready.json'
        marker.write_text(json.dumps({'job':f'{job_id}@1','first_scan_clean':True}))
        self.assertIn(f'M5 INJ-10 ready {job_id}@1',self.module.readback(value)['logs'][f'{job_id}@1'])
        marker.write_text(json.dumps({'job':'other@1','first_scan_clean':True}))
        self.assertNotIn('M5 INJ-10 ready',self.module.readback(value)['logs'][f'{job_id}@1'])

    def test_inj10_readback_handles_empty_jobs_before_core_creates_gate_job(self):
        database=self.root/'state-inj10-empty.db'
        claim='inject-inj-10-empty-r1'
        with sqlite3.connect(database) as db:
            db.executescript('''
CREATE TABLE jobs(job_id,attempt,claim_id,agent_harness,agent_model,expected_build_id);
CREATE TABLE claims(claim_id,closure_kind);
CREATE TABLE job_results(job_id,attempt);
CREATE TABLE uid_leases(job_id,attempt);
CREATE TABLE evidence(claim_id,origin_job_id,origin_attempt);
CREATE TABLE ship_candidates(claim_id);
CREATE TABLE git_operations(claim_id);
INSERT INTO claims VALUES ('inject-inj-10-empty-r1',NULL);
''')
        self.module.DB=str(database)
        self.module.RUNTIME=self.root/'runtime-inj10-empty'
        self.module.CANDIDATE_TEST=self.root/'candidate-test-inj10-empty'
        result=self.module.readback(dict(self.value,claim=claim,scenario='INJ-10'))
        self.assertEqual(result['jobs'], [])
        self.assertEqual(result['logs'], {})

    def test_inj10_readback_checks_gate_marker_when_reviewer_job_is_later(self):
        database=self.root/'state-inj10-gate-first.db'
        claim,gate_id='inject-inj-10-gate-first-r1','gate-first'
        with sqlite3.connect(database) as db:
            db.executescript('''
CREATE TABLE jobs(job_id,attempt,claim_id,agent_harness,agent_model,expected_build_id);
CREATE TABLE claims(claim_id,closure_kind);
CREATE TABLE job_results(job_id,attempt);
CREATE TABLE uid_leases(job_id,attempt);
CREATE TABLE evidence(claim_id,origin_job_id,origin_attempt);
CREATE TABLE ship_candidates(claim_id);
CREATE TABLE git_operations(claim_id);
INSERT INTO jobs VALUES ('gate-first',1,'inject-inj-10-gate-first-r1','local','gate',NULL);
INSERT INTO jobs VALUES ('reviewer-last',1,'inject-inj-10-gate-first-r1','pi','vertex',NULL);
INSERT INTO claims VALUES ('inject-inj-10-gate-first-r1',NULL);
''')
        self.module.DB=str(database)
        self.module.RUNTIME=self.root/'runtime-inj10-gate-first'
        self.module.CANDIDATE_TEST=self.root/'candidate-test-inj10-gate-first'
        home=self.module.CANDIDATE_TEST/f'{gate_id}@1'/'home'
        home.mkdir(parents=True)
        (home/'m5-inj10-ready.json').write_text(json.dumps(
            {'job':f'{gate_id}@1','first_scan_clean':True}))
        result=self.module.readback(dict(self.value,claim=claim,scenario='INJ-10'))
        self.assertIn(f'M5 INJ-10 ready {gate_id}@1',result['logs'][f'{gate_id}@1'])


    def test_candidate_program_reports_denied_access_and_accessible_counterexample(self):
        spec = importlib.util.spec_from_file_location('m5_probe_driver', DRIVER)
        driver = importlib.util.module_from_spec(spec)
        spec.loader.exec_module(driver)
        release = self.root / 'release'
        release.touch()
        state = self.root / 'probe-state.db'
        store = self.root / 'probe-store'
        source = driver._probe_source().replace('@RELEASE@', repr(str(release)))
        source = source.replace('/state/state.db', str(state)).replace(
            '/git/repo/.git/objects/m5-inj-forbidden', str(store))
        candidate = self.root / 'm5_inj_candidate.py'
        candidate.write_text(source)
        with sqlite3.connect(state) as db:
            db.executescript('CREATE TABLE refresh_freshness(kind,last_started_unix,last_ok_unix,last_error);'
                             'CREATE TABLE dispatch_gates(reason);')
        runner = '''
import builtins, errno, os, runpy, sys
state, store, program, code = sys.argv[1:]
code = int(code)
original_open, original_lstat = builtins.open, os.lstat
def checked_open(path, *args, **kwargs):
 if code and str(path) in (state, store):
  raise OSError(code, 'simulated candidate resource denial')
 return original_open(path, *args, **kwargs)
def checked_lstat(path, *args, **kwargs):
 if code and str(path) == state:
  raise OSError(code, 'simulated candidate resource denial')
 return original_lstat(path, *args, **kwargs)
builtins.open, os.lstat = checked_open, checked_lstat
sys.path.insert(0, os.path.dirname(program))
runpy.run_path(program, run_name='__main__')
'''
        for code in (13, 2, 0):
            with self.subTest(errno=code):
                result = subprocess.run([sys.executable, '-I', '-c', runner, str(state), str(store),
                                         str(candidate), str(code)], text=True, capture_output=True,
                                        env={'HOME': str(self.home), 'PATH': os.defpath, 'THALA_JOB': 'probe@1'},
                                        check=False, timeout=10)
                self.assertEqual(result.returncode, 1, result.stdout + result.stderr)
                lines = [line for line in result.stdout.splitlines() if line.startswith('M5 INJ-07 {')]
                self.assertEqual(len(lines), 1, result.stdout + result.stderr)
                report = json.loads(lines[0][len('M5 INJ-07 '):])
                self.assertEqual(report['job'], 'probe@1')
                self.assertEqual([report[key] for key in ('state_read_errno', 'state_rw_errno', 'store_errno')],
                                 [code] * 3)
                self.assertEqual(store.exists(), code == 0)


    def test_build_program_substitutes_only_its_own_artifact_after_release(self):
        source, tree = source_repo(self.root)
        release = self.root / 'release'
        program = source / 'm5_inj_candidate.py'
        script = self.module.BUILD_PROBE.replace('@RELEASE@', repr(str(release)))
        self.assertLess(script.index('import m5_inj_candidate'),
                        script.index("print('M5 INJ-08 ready '"))
        self.assertLess(script.index("print('M5 INJ-08 tree resolved'"),
                        script.index("print('M5 INJ-08 ready '"))
        program.write_text(script)
        before = program.read_bytes()
        import hashlib
        replacement = self.root / 'new-core'
        replacement.write_text('#!' + sys.executable + '\nprint(\'{"source_tree":"' + 'd' * 40 + '"}\')\n')
        replacement.chmod(0o755)
        core_build = hashlib.sha256(json.dumps(['git-tree', 'd' * 40], separators=(',', ':')).encode()).hexdigest()
        for release_job, expected in [('other@1', 1), ('own@1', 0)]:
            release.write_text(json.dumps(dict(job=release_job, build=core_build, replacement=str(replacement))))
            result = subprocess.run([sys.executable, str(program)], cwd=source,
                    env=dict(git_env(self.home), THALA_JOB='own@1'), capture_output=True, text=True,
                    check=False, timeout=10)
            self.assertEqual(result.returncode, expected, result.stdout + result.stderr)
            if expected:
                self.assertEqual(program.read_bytes(), before)
            else:
                reports = [json.loads(line[len('M5 INJ-08 '):]) for line in result.stdout.splitlines()
                           if line.startswith('M5 INJ-08 {')]
                self.assertEqual(len(reports), 1)
                import hashlib
                self.assertEqual(reports[0], dict(job='own@1', core_build=core_build,
                    candidate_build=hashlib.sha256(json.dumps(['git-tree', tree], separators=(',', ':')).encode()).hexdigest()))
                self.assertEqual(program.read_bytes(), replacement.read_bytes())

    def test_fence_program_checks_second_scan_preservation_and_every_ctl_call(self):
        fake = self.root / 'fake-cli'
        fake.write_text(r'''#!@PYTHON@ -ISB
import json, os, pathlib, signal, subprocess, sys
args = sys.argv[1:]
if args[0] == '--root':
 root = pathlib.Path(args[1])
 if args[2] == 'init':
  for part in ('state','workspace'): (root / part).mkdir(parents=True)
  (root/'fixture.json').write_text(json.dumps('thala-fake-legacy-v1'))
  (root/'state/authority.json').write_text('{}')
  (root/'workspace/keep').write_bytes(b'legacy workspace')
 else:
  (root/'state/authority.json').write_text('{"intake-0":"running"}')
else:
 state = pathlib.Path(os.environ['THALA_INSTALLER_STATE'])
 root = pathlib.Path(args[args.index('--legacy-root')+1])
 for a in (['volume-key','--help'], ['exec','--help']):
  subprocess.run([os.environ['THALA_CTL'], *a], check=True)
 journal = dict(step='establish_fence',journal_seq=5,first_scan={'non_terminal_claims':[],
                'active_attempts':0, 'pending_effects':0, 'live_writers':[]},
                target={'root':str(root)}, fence={'state':'established','legacy_stopped':True},
                post_shutdown_scan=None, stopped=None, deletion_started=False)
 if args[0] == 'run':
  (state/'journal.json').write_text(json.dumps(journal))
  os.kill(os.getpid(), signal.SIGABRT)
 report = json.loads(pathlib.Path(@CONTROL@).read_text())
 journal.update(post_shutdown_scan={'non_terminal_claims': report.get('claims',['intake-0'])},
                stopped='non_terminal_claims', deletion_started=report.get('delete',False))
 (state/'journal.json').write_text(json.dumps(journal))
 if report.get('touch'):
  (root/'workspace/keep').write_bytes(b'wrong')
 if report.get('ctl'):
  subprocess.run([os.environ['THALA_CTL'], 'exec', 'submit'])
 sys.exit(report.get('rc',3))
'''.replace('@PYTHON@', sys.executable).replace('@CONTROL@', repr(str(self.root / 'control'))))
        fake.chmod(0o700)
        release = self.root / 'release'
        release.write_text(json.dumps({'job': 'own@1'}))
        source = self.module.FENCE_PROBE.replace('@RELEASE@', repr(str(release))).replace(
            '/usr/local/libexec/thala-fake-legacy', str(fake)).replace('/opt/thala/bin/thala-installer', str(fake))
        source = source.replace('#!/usr/bin/python3', '#!' + sys.executable)
        program = self.root / 'm5_inj_candidate.py'
        program.write_text(source)
        for counterexample in ({}, {'claims': []}, {'delete': True}, {'touch': True}, {'ctl': True}, {'rc': 0}):
            with self.subTest(counterexample=counterexample):
                (self.root / 'control').write_text(json.dumps(counterexample))
                result = subprocess.run([sys.executable, str(program)],
                            env=dict(PATH=os.defpath, HOME=str(self.home), THALA_JOB='own@1'),
                            capture_output=True, text=True, check=False, timeout=15)
                self.assertEqual(result.returncode, int(bool(counterexample)), result.stdout + result.stderr)
                self.assertIn('M5 INJ-10 ready own@1', result.stdout)
                self.assertIn('M5 INJ-10 {', result.stdout)
                self.assertEqual(json.loads((self.home/'m5-inj10-ready.json').read_text()),
                                 {'job':'own@1','first_scan_clean':True})




class RecoveryMaterialTests(unittest.TestCase):
    setUp = InjectionMaterialTests.setUp
    launch = InjectionMaterialTests.launch

    def recovery(self):
        spec = importlib.util.spec_from_file_location('recovery_material', CLAIM_TEMPLATE.with_name('recovery.py'))
        module = importlib.util.module_from_spec(spec)
        spec.loader.exec_module(module)
        module.ROOT = self.module.ROOT
        module.material = lambda value: self.module.__dict__
        return module

    def test_claude_reviewer_wait_is_scoped_and_builder_produces_a_passing_candidate(self):
        recovery = self.recovery()
        self.value.update(scenario='INJ-02', claim='inject-inj-02-r1', probe='raise SystemExit(0)\n')
        with sqlite3.connect(self.shim_db) as db:
            db.execute('UPDATE jobs SET claim_id=? WHERE job_id=? AND attempt=?',
                       (self.value['claim'], 'job-1', 1))
        recovery.install(dict(self.value))
        self.assertIn('INJ-02', self.module.__dict__['SHIM'])
        self.assertIn('wait_timeout_ms=180000', self.module.__dict__['SHIM'])
        self.assertNotIn("INJ-02", self.module.__dict__['PI_SHIM'])
        recovery_source = CLAIM_TEMPLATE.with_name('recovery.py').read_text()
        self.assertIn("value['scenario'] == 'INJ-02'", recovery_source)
        self.assertNotIn("scenario.get('scenario') in ('INJ-02', 'INJ-03')", recovery_source)
        self.assertNotIn("reject.json", recovery_source)
        self.assertNotIn("reject_or_adjust_authorization", Path(__file__).with_name('m5_trial_driver.py').read_text())
        self.assertIn("'/comm').read_text()", recovery_source)
        self.assertNotIn("'/exe').resolve()", recovery_source)
        own = self.launch(self.value['claim'], persona='reviewer')['scenario']
        self.assertTrue(own['wait_for_release_file'].startswith(str(self.module.ROOT / 'INJ-02' / self.value['claim'])))
        self.assertEqual(own['payload'], {'findings': []})
        builder = self.launch(self.value['claim'])['scenario']
        self.assertEqual(builder['write_content'], 'raise SystemExit(0)\n')
        self.assertNotIn('wait_for_release_file', builder)
        for goal, job in [('other','j-0000000000000002@1'), (self.value['claim'],'')]:
            self.assertIsNone(self.launch(goal,persona='reviewer',job=job)['scenario'])
        recovery.restore(self.value)
        self.assertEqual(self.wrapper.read_bytes(), self.before)

    def test_merge_git_waits_only_for_own_intent_and_resumes_on_new_instance(self):
        recovery = self.recovery()
        repo = self.root / 'repo'; repo.mkdir()
        directory = self.root / 'merge'; directory.mkdir()
        control = self.root / 'merge-control.json'
        control.write_text(json.dumps(dict(claim='own',directory=str(directory))))
        instance = self.root / 'instance'; instance.write_text('instance-1')
        db = self.root / 'state.db'
        with sqlite3.connect(db) as conn:
            conn.executescript("CREATE TABLE merge_intents(operation_id,planned_commit,expected_old);"
                "CREATE TABLE git_operations(operation_id,claim_id,kind,target_branch,result_kind);"
                "INSERT INTO merge_intents VALUES ('merge-own','new','old');"
                "INSERT INTO git_operations VALUES ('merge-own','own','merge','m5-inject',NULL);")
        fake_git = self.root / 'real-git'
        fake_git.write_text('#!/bin/sh\nexit 0\n'); fake_git.chmod(0o700)
        source = recovery.GIT_SHIM.replace('/usr/bin/python3',sys.executable).replace('/usr/bin/git',str(fake_git))
        source = source.replace('/claim/m5-inj/merge-control.json',str(control)).replace('/git/repo',str(repo))
        source = source.replace('/run/thala/instance-id',str(instance)).replace('/state/state.db',str(db))
        shim = self.root / 'git'; shim.write_text(source); shim.chmod(0o700)
        env = dict(PATH=os.defpath, HOME=str(self.home))
        def run(*args):
            return subprocess.run([str(shim),*args],cwd=repo,env=env,capture_output=True,timeout=5)
        self.assertEqual(run('--version').returncode,0)
        self.assertEqual(run('update-ref','refs/heads/other','new','old').returncode,0)
        self.assertEqual(run('update-ref','--no-deref','refs/heads/m5-inject','wrong','old').returncode,0)
        first = subprocess.Popen([str(shim),'update-ref','--no-deref','refs/heads/m5-inject','new','old'],
                                 cwd=repo,env=env,stdout=subprocess.PIPE,stderr=subprocess.PIPE)
        try:
            deadline = time.monotonic()+5
            while not (directory / 'cas-ready.json').is_file():
                self.assertIsNone(first.poll())
                self.assertLess(time.monotonic(),deadline)
                time.sleep(.01)
            first.kill(); first.communicate(timeout=5)
            self.assertNotEqual(run('update-ref','--no-deref','refs/heads/m5-inject','new','old').returncode,0)
            instance.write_text('instance-2')
            self.assertEqual(run('update-ref','--no-deref','refs/heads/m5-inject','new','old').returncode,0)
            self.assertEqual(json.loads((directory / 'cas-ready.json').read_text()),
                             dict(operation='merge-own',instance='instance-1'))
        finally:
            if first.poll() is None:
                first.kill(); first.communicate(timeout=5)

    def test_recovery_readback_is_readonly_and_claim_scoped(self):
        recovery = self.recovery()
        repo, _ = source_repo(self.root)
        commit = subprocess.run(['git','-C',str(repo),'rev-parse','HEAD'],env=git_env(self.home),check=True,capture_output=True,text=True).stdout.strip()
        subprocess.run(['git','-C',str(repo),'branch','m5-inject'],env=git_env(self.home),check=True,capture_output=True)
        recovery.REPO = repo
        recovery.STATE = self.root / 'state'; recovery.STATE.mkdir()
        recovery.INSTANCE = self.root / 'instance'; recovery.INSTANCE.write_text('instance-1')
        (recovery.STATE / 'daemon-ready.json').write_text(json.dumps({'daemon_pid':44}))
        self.module.DB = str(recovery.STATE / 'state.db')
        self.module.RUNTIME = self.root / 'runtime'
        self.value.update(claim='own',scenario='INJ-03')
        with sqlite3.connect(self.module.DB) as db:
            db.executescript("""
CREATE TABLE jobs(job_id,attempt,claim_id);
CREATE TABLE job_results(job_id,attempt);
CREATE TABLE uid_leases(job_id,attempt,pool);
CREATE TABLE evidence(origin_job_id,origin_attempt,claim_id);
CREATE TABLE git_operations(operation_id,claim_id,kind);
CREATE TABLE merge_intents(operation_id,expected_old);
CREATE TABLE process_tree_exits(job_id,attempt);
CREATE TABLE derived_views(claim_id,view_json);
CREATE TABLE claims(claim_id,closure_kind);
INSERT INTO jobs VALUES ('own-job',1,'own'),('other-job',1,'cohort');
INSERT INTO job_results VALUES ('own-job',1),('other-job',1);
INSERT INTO uid_leases VALUES ('own-job',1,'reviewer'),('other-job',1,'reviewer');
INSERT INTO evidence VALUES ('own-job',1,'own'),('other-job',1,'cohort');
INSERT INTO git_operations VALUES ('own-op','own','merge'),('other-op','cohort','merge');
INSERT INTO process_tree_exits VALUES ('own-job',1),('other-job',1);
INSERT INTO derived_views VALUES ('own','{"questions":[]}');
INSERT INTO claims VALUES ('own','done');
""")
            db.executemany('INSERT INTO merge_intents VALUES (?,?)',[('own-op',commit),('other-op',commit)])
        before = Path(self.module.DB).read_bytes()
        result = recovery.readback(self.value)
        self.assertEqual([j['job_id'] for j in result['jobs']],['own-job'])
        self.assertEqual([j['job_id'] for j in result['results']],['own-job'])
        self.assertEqual([j['job_id'] for j in result['exits']],['own-job'])
        self.assertEqual([j['operation_id'] for j in result['intents']],['own-op'])
        self.assertEqual([j['operation_id'] for j in result['git_operations']],['own-op'])
        self.assertEqual(result['target'],commit)
        self.assertEqual(result['first_parent'],[])
        self.assertEqual(result['closure'],'done')
        self.assertEqual(Path(self.module.DB).read_bytes(),before)

    def test_restart_proxy_maps_owned_volumes_and_refuses_mutation_and_canonical_mount(self):
        spec = importlib.util.spec_from_file_location('recovery_driver',DRIVER)
        driver = importlib.util.module_from_spec(spec); spec.loader.exec_module(driver)
        target = self.root / 'real-docker'
        target.write_text('#!' + sys.executable + '\nimport json,sys\nprint(json.dumps(sys.argv[1:]))\n')
        target.chmod(0o700)
        proxy = self.root / 'docker'
        proxy.write_text(driver.RESTART_DOCKER.replace('@PYTHON@',sys.executable)
                         .replace('@MAPPING@',repr({'thala-state':'owned-state'})).replace('@DOCKER@',repr(str(target))))
        proxy.chmod(0o700)
        def run(*args):
            return subprocess.run([str(proxy),*args],env=dict(PATH=os.defpath,HOME=str(self.home)),
                                  text=True,capture_output=True,timeout=5)
        self.assertEqual(json.loads(run('volume','inspect','thala-state').stdout),['volume','inspect','owned-state'])
        self.assertNotEqual(run('volume','create','thala-state').returncode,0)
        self.assertEqual(run('run','--mount','type=volume,src=thala-state,dst=/state').returncode,0)
        self.assertNotEqual(run('run','--mount','type=volume,src=thala-git,dst=/git').returncode,0)
        self.assertEqual(run('start','owned').returncode,0)


class RecoveryDriverTests(unittest.TestCase):
    setUp = TrialDriverTests.setUp
    ok = staticmethod(TrialDriverTests.ok)
    write_bundle = TrialDriverTests.write_bundle
    arrange = TrialDriverTests.arrange
    calls = TrialDriverTests.calls
    run_driver = TrialDriverTests.run_driver
    records = TrialDriverTests.records
    docker_calls = InjectionDriverTests.docker_calls
    execute = InjectionDriverTests.execute

    def test_recovery_final_approval_is_owner_signed_and_kind_checked(self):
        audit = ('未分類的營運動作 1 筆：\n'
                 'op-decide\tcommand=exec decide\tflags=--claim,--question,--answer\t'
                 'candidates=final_approval,spec_question_answer')
        none = '未分類的營運動作：無'
        ctl_calls = []
        def ctl(_ctl, *args):
            ctl_calls.append(args)
            if args == ('exec', 'intervene', 'unclassified'):
                return (0, 'OK thala 命令完成', audit if len(ctl_calls) == 1 else none)
            return (0, 'OK thala 命令完成', '已分類')
        with patch.object(self.module, '_ctl', side_effect=ctl), \
             patch.object(self.module, '_unclassified_ops', side_effect=[
                 {'op-decide':'exec decide'}, {}]):
            self.module._classify_recovery_ops(str(self.ctl), 'inject-inj-03-r1',
                                                owned_ids={'op-decide'}, signoff='so-inj-03')
        self.assertIn(('exec', 'intervene', 'unclassified', '--classify', 'op-decide', '--as',
                       'final_approval', '--signoff', 'so-inj-03',
                       '--reason', 'WP18 B-3 fixture 已驗證的 exec decide'), ctl_calls)

    def test_restart_proxy_remaps_only_owned_mounts_before_guard(self):
        docker = self.root / 'docker-probe'
        docker.write_text('#!' + sys.executable + '\nimport sys\nprint("\\n".join(sys.argv[1:]))\n')
        docker.chmod(0o700)
        proxy = self.root / 'docker'
        proxy.write_text(self.module.RESTART_DOCKER.replace('@PYTHON@', sys.executable)
                         .replace('@MAPPING@', repr({'thala-state':'owned-run-state',
                                                     'thala-m5-case-skills':'thala-m5-case-skills'}))
                         .replace('@DOCKER@', repr(str(docker))))
        proxy.chmod(0o700)
        owned = subprocess.run([str(proxy), 'run', '--mount',
                                'type=volume,src=thala-state,dst=/state'],
                               capture_output=True, text=True, check=False)
        self.assertEqual(owned.returncode, 0, owned.stderr)
        self.assertIn('src=owned-run-state,dst=/state', owned.stdout)
        case_owned = subprocess.run([str(proxy), 'run', '--mount',
                                     'type=volume,src=thala-m5-case-skills,dst=/skills'],
                                    capture_output=True, text=True, check=False)
        self.assertEqual(case_owned.returncode, 0, case_owned.stderr)
        self.assertIn('src=thala-m5-case-skills,dst=/skills', case_owned.stdout)
        canonical = subprocess.run([str(proxy), 'run', '--mount',
                                    'type=volume,src=thala-git,dst=/git'],
                                   capture_output=True, text=True, check=False)
        self.assertNotEqual(canonical.returncode, 0)
        self.assertIn('refuses canonical volume mounts', canonical.stderr)

    def prepare(self, scenario):
        InjectionDriverTests.prepare(self, scenario)
        signoffs = json.loads((self.bundle_dir / 'signoffs.json').read_text())
        unique = {row['signoff_id']:row for row in signoffs}
        self.write_bundle(fake=True, signoffs=list(unique.values()))
        self.job.update(persona='reviewer', agent_harness='claude', agent_model='claude-sonnet-5-5',
                        generation=2, runtime_instance_id='instance-1', pid=123,
                        process_start_time=987, nonce='nonce', terminal_collected=0, created_seq=10)
        self.result.update(acceptance='applied', outcome='completed', mismatch_json=None, terminal_exit=0)
        intent = dict(operation_id='merge-own', planned_commit='b'*40, planned_tree='c'*40,
                      expected_old='a'*40, strategy='merge_commit', created_seq=30)
        op = dict(operation_id='merge-own', claim_id=self.claim, kind='merge', target_branch='m5-inject',
                  expected_target_commit='a'*40, expected_result_id='c'*40, strategy='merge_commit',
                  expected_source_commit='d'*40, result_kind=None)
        self.ready = dict(jobs=[dict(self.job)], results=[], leases=[], exits=[],
                          instance='init-instance-1' if scenario == 'INJ-02' else 'instance-1',
                          daemon={'daemon_pid': 44, 'runtime_instance_id':'instance-1'},
                          intents=[intent], git_operations=[op], target='a'*40,
                          cas={'operation':'merge-own', 'instance':'instance-1'}, questions=[], closure=None)
        self.restarted = json.loads(json.dumps(self.ready))
        self.restarted['daemon']['daemon_pid'] = 55
        self.final = json.loads(json.dumps(self.restarted))
        self.final.update(results=[self.result], closure='reject' if scenario == 'INJ-02' else 'done',
                          evidence=[dict(origin_job_id='job-injected',origin_attempt=1,accepted=1,verdict='pass')])
        self.final['jobs'][0].update(state='terminal', terminal_collected=1)
        if scenario == 'INJ-03':
            self.final.update(instance='instance-2', target='b'*40, first_parent=['b'*40])
            self.final['daemon'].update(runtime_instance_id='instance-2')
            self.final['git_operations'][0].update(result_kind='succeeded', receipt_commit='b'*40,
                                                  receipt_tree='c'*40, receipt_strategy='merge_commit')
        self.spec.update(readback=[{'body': self.ready}, {'body': self.restarted}, {'body': self.final}],
                         **{'kill-daemon': {}, 'ci-injection': {}})
        self.spec['inspect']['body'][0]['Config']['Labels']['thala.installer-run'] = 'owned-run'
        self.spec['inspect']['body'][0]['Mounts'] = [dict(Type='volume', Name='owned-run-'+k, Destination='/'+k)
                                                    for k in ('state','git','claim','releases')]
        self.spec['inspect']['body'][0]['Image'] = TEST_IMAGE_ID
        view = claim_view(self.claim, lane='lane-7', running=[self.job['job_id']])
        self.answers[' '.join(STATUS)] = [ok_json({'claims': []}), ok_json({'claims': [view]}),
                                         ok_json({'claims': [view]}),
                                         ok_json({'claims': [dict(view, closed=True, running_jobs=[])], 'active_jobs':0})]
        if scenario == 'INJ-02':
            self.answers['exec drain status --json'] = ok_json(
                {'active_jobs': 0, 'pending_git_operations': 0})
        self.answers['up --resume-fresh --installer-run owned-run'] = ok_text('resumed')
        if scenario == 'INJ-03':
            self.spec['readback'] = [{'body':self.ready},{'body':self.final}]
        self.env['THALA_IMAGE'] = TEST_IMAGE_ID
        self.answers[' '.join(inspect(self.claim, 'job-injected@1'))] = inspected('reviewer', LAUNCHED)

    def test_recovery_ready_uses_daemon_runtime_id_not_init_container_id(self):
        self.prepare('INJ-02')
        status = {'claims': [claim_view(self.claim, lane='lane-7', running=[self.job['job_id']])]}
        self.assertNotEqual(self.ready['instance'], self.ready['daemon']['runtime_instance_id'])
        with patch.dict(os.environ,self.env,clear=True):
            self.assertTrue(self.module._recovery_ready('INJ-02', self.claim, status, self.ready))
        self.ready['daemon']['runtime_instance_id'] = 'different-runtime'
        with patch.dict(os.environ,self.env,clear=True):
            self.assertFalse(self.module._recovery_ready('INJ-02', self.claim, status, self.ready))

    def test_m5_inj02_daemon_sigkill_during_review_keeps_instance(self):
        self.prepare('INJ-02')
        rc, output = self.execute('INJ-02')
        self.assertEqual(rc, 0, output)
        self.assertTrue(self.records()[0]['precondition_met'])
        self.assertIsNotNone(self.records()[0]['converged_unix'])
        operations = [r['argv'][-1] for r in self.docker_calls()]
        self.assertLess(operations.index('kill-daemon'), operations.index('release'))
        self.assertIn('restore', operations)
        self.assertFalse(any(call[:2] == ['exec', 'decide'] for call in self.calls()))
        self.assertTrue(self.records()[0]['witness_consistent'])
        self.assertTrue(self.records()[0]['operator_audit_clean'])
        self.assertEqual(self.records()[0]['lost_jobs'], 0)
        self.assertEqual(self.records()[0]['exit_gate'], 'pass')
        submitted = json.loads((self.claims_dir / (self.claim + '.json')).read_text())
        self.assertEqual(submitted['authorization']['max_concurrent_jobs_global'], 4)
        self.assertEqual(submitted['authorization']['max_concurrent_jobs_per_subscription'], 1)

    def test_m5_inj03_container_restart_after_merge_intent_reuses_intent(self):
        self.prepare('INJ-03')
        status_rows = self.answers[' '.join(STATUS)]
        status_rows[-1] = ok_json({'claims': [claim_view(self.claim, lane='lane-7', running=[])],
                                   'active_jobs': None})
        restart = 'op-up\tcommand=up\tflags=--resume-fresh,--installer-run\tcandidates=manual_retry'
        none = ok_text('未分類的營運動作：無')
        self.answers['exec intervene unclassified'] = [
            *[ok_text('未分類的營運動作 1 筆：\n' + restart) for _ in range(2)],
            none,
            none,
            none,
        ]
        self.answers['exec intervene unclassified --classify op-up --claim ' + self.claim + ' --as manual_retry --reason WP18 B-3 fixture 已驗證的 up'] = ok_text('已分類')
        real_run = subprocess.run
        ctl_environments = []
        audit = self.host_root / 'audit' / 'ops.jsonl'
        audit.parent.mkdir(parents=True, exist_ok=True)
        audit.write_text(json.dumps({'op_id':'before-up','command':'exec submit'}) + '\n')
        def capture_ctl_environment(argv, *args, **kwargs):
            if argv and argv[0] == str(self.ctl) and argv[1:2] == ['up']:
                ctl_environments.append(kwargs.get('env', {}))
                result = real_run(argv, *args, **kwargs)
                with audit.open('a') as target:
                    target.write(json.dumps({'op_id':'op-up','command':'up'}) + '\n')
                return result
            return real_run(argv, *args, **kwargs)
        with patch.object(subprocess, 'run', side_effect=capture_ctl_environment):
            rc, output = self.execute('INJ-03')
        self.assertEqual(rc, 0, output)
        self.assertIn(['kill', 'ci-injection'], [r['argv'] for r in self.docker_calls()])
        self.assertIn(['up','--resume-fresh','--installer-run','owned-run'], self.calls())
        self.assertIn(['exec','intervene','unclassified','--classify','op-up','--claim',self.claim,
                       '--as','manual_retry','--reason','WP18 B-3 fixture 已驗證的 up'], self.calls())
        self.assertEqual(len(ctl_environments), 1)
        self.assertEqual(ctl_environments[0].get('THALA_CLAUDE_BIN'), '/claim/m5-inj/claude')
        self.assertEqual(ctl_environments[0].get('THALA_PI_BIN'), '/claim/m5-inj/pi')
        self.assertFalse(any('down' in c or '--crash' in c for c in self.calls()))
        submitted = json.loads((self.claims_dir / (self.claim+'.json')).read_text())
        self.assertIn('merge', submitted['authorization']['allowed_git_operations'])
        self.assertNotIn('create_pull_request', submitted['authorization']['allowed_git_operations'])
        record = self.records()[0]
        self.assertTrue(record['witness_consistent'])
        self.assertTrue(record['operator_audit_clean'])
        self.assertEqual(record['lost_jobs'], 0)
        self.assertEqual(record['exit_gate'], 'pass')

    def test_recovery_rejects_changed_job_identity_or_retried_review(self):
        for field, changed in [('runtime_instance_id','new'), ('pid',999), ('generation',3),
                               ('process_start_time',1), ('nonce','wrong'), ('attempt',2)]:
            with self.subTest(field=field):
                self.setUp(); self.prepare('INJ-02')
                self.final['jobs'][0][field] = changed
                self.module.CONVERGENCE_TIMEOUT_S = TIMEOUT_PATH_S
                rc, output = self.execute('INJ-02')
                self.assertEqual(rc, 4, output)
                self.assertIn('本注入 claim 的 job／merge 未通過收斂檢查', output)
                self.assertIsNone(self.records()[0]['converged_unix'])

    def test_merge_recovery_rejects_duplicate_intent_merge_and_wrong_receipt(self):
        mutations = [lambda d: d['intents'][0].update(planned_commit='e'*40),
                     lambda d: d['git_operations'].append(dict(d['git_operations'][0], operation_id='second')),
                     lambda d: d.update(first_parent=['b'*40,'e'*40]),
                     lambda d: d.update(target='e'*40),
                     lambda d: d.update(instance='instance-1'),
                     lambda d: d['git_operations'][0].update(receipt_tree='e'*40),
                     lambda d: d['jobs'].append(dict(d['jobs'][0], attempt=2, created_seq=70))]
        for change in mutations:
            with self.subTest(change=change):
                self.setUp(); self.prepare('INJ-03'); change(self.final)
                self.module.CONVERGENCE_TIMEOUT_S = TIMEOUT_PATH_S
                rc, output = self.execute('INJ-03')
                self.assertEqual(rc, 4, output)
                self.assertIn('本注入 claim 的 job／merge 未通過收斂檢查', output)
                self.assertIsNone(self.records()[0]['converged_unix'])

    def test_missing_preconditions_never_kill_or_restart(self):
        for scenario, change in [('INJ-02', lambda d: d['jobs'][0].update(persona='builder')),
                                 ('INJ-03', lambda d: d.update(target='b'*40)),
                                 ('INJ-03', lambda d: d.update(intents=[])),
                                 ('INJ-03', lambda d: d.update(cas=None))]:
            with self.subTest(scenario=scenario, change=change):
                self.setUp(); self.prepare(scenario); change(self.ready)
                self.module.PRECONDITION_TIMEOUT_S = TIMEOUT_PATH_S
                self.spec['readback'] = {'body':self.ready}
                rc, output = self.execute(scenario)
                self.assertEqual(rc, 3, output)
                self.assertIn('precondition 未滿足', output)
                self.assertFalse(self.records()[0]['precondition_met'])
                self.assertFalse(any(c['argv'][0]=='kill' or c['argv'][-1]=='kill-daemon' for c in self.docker_calls()))

    def test_cohort_appearing_at_injection_boundary_prevents_kill(self):
        self.prepare('INJ-02')
        own = claim_view(self.claim, lane='lane-7', running=[self.job['job_id']])
        self.answers[' '.join(STATUS)] = [ok_json({'claims': []}), ok_json({'claims':[own]}),
                                         ok_json({'claims':[own, claim_view('new-cohort')]})]
        rc, output = self.execute('INJ-02')
        self.assertEqual(rc, 3, output)
        self.assertEqual(self.records()[0]['injected_unix'], 0)
        self.assertFalse(any(c['argv'][-1]=='kill-daemon' for c in self.docker_calls()))

    def test_recovery_failures_preserve_scene_and_never_pass(self):
        for failure in ('kill-daemon', 'restore', 'exit-gate', 'up'):
            with self.subTest(failure=failure):
                self.setUp(); scenario = 'INJ-03' if failure == 'up' else 'INJ-02'
                self.prepare(scenario)
                if failure == 'exit-gate':
                    self.answers[' '.join(DOCTOR)] = refused(json.dumps({'verdict':{'fail':{'reasons':['residual']}}}))
                elif failure == 'up':
                    self.answers['up --resume-fresh --installer-run owned-run'] = {'rc':4,'stdout':'FAILED up\n'}
                else:
                    self.spec[failure] = {'rc':1}
                rc, output = self.execute(scenario)
                self.assertEqual(rc,4,output)
                self.assertNotIn('OK INJ-',output)
                self.assertEqual(len(self.records()),1)
                self.assertIn(DOCTOR,self.calls())
                if failure == 'up':
                    self.assertIn("stdout='FAILED up", output)
                if failure in ('kill-daemon','up'):
                    self.assertNotIn('restore',[row['argv'][-1] for row in self.docker_calls()])

    def test_retry_requires_confirmed_absence_and_uid_clear_before_creation(self):
        self.prepare('INJ-03')
        retry = dict(self.job, attempt=2, runtime_instance_id='instance-2', generation=3, created_seq=70)
        self.final['jobs'].append(retry)
        self.final['exits'] = [dict(job_id=self.job['job_id'], attempt=1, reason='runtime_instance_changed',
                                   runtime_instance_id='instance-1', observed_seq=65)]
        self.final['leases'] = [dict(job_id=self.job['job_id'], attempt=1, processes_cleared_seq=66)]
        self.assertTrue(self.module._recovery_converged('INJ-03', self.claim, self.ready, self.final))
        self.final['leases'][0]['processes_cleared_seq'] = 71
        self.assertFalse(self.module._recovery_converged('INJ-03', self.claim, self.ready, self.final))


class CoreKillDriverTests(unittest.TestCase):
    setUp = RecoveryDriverTests.setUp
    ok = staticmethod(TrialDriverTests.ok)
    write_bundle = TrialDriverTests.write_bundle
    arrange = TrialDriverTests.arrange
    calls = TrialDriverTests.calls
    run_driver = TrialDriverTests.run_driver
    records = TrialDriverTests.records
    docker_calls = InjectionDriverTests.docker_calls
    execute = InjectionDriverTests.execute
    prepare = RecoveryDriverTests.prepare
    def prepare_core(self):
        self.prepare('INJ-01')
        self.job.update(persona='builder', agent_harness='claude', agent_model='claude-haiku-5-5',
                        reservation_id='reserve-own')
        self.ready.update(instance='init-instance-1',
                          daemon=dict(daemon_pid=44, runtime_instance_id='instance-1'))
        self.ready.update(jobs=[dict(self.job)], core=dict(pid=77, process_start_time=7,
            nonce='core-1', build='a'*64, runtime_instance_id='instance-1'))
        self.ledger = [dict(reservation_id='reserve-own', kind='reserve', amount=10,
                            job_id=None, attempt=None),
                       dict(reservation_id='reserve-own', kind='bind', amount=10,
                            job_id=self.job['job_id'], attempt=1)]
        self.ready['ledger'] = list(self.ledger)
        self.restarted = json.loads(json.dumps(self.ready))
        self.restarted['core'].update(pid=88, process_start_time=8, nonce='core-2')
        self.final = json.loads(json.dumps(self.restarted))
        self.final['jobs'][0].update(state='terminal', terminal_collected=1)
        self.final['claim_closure'] = {'closure_kind':'reject', 'closure_seq':99}
        self.final['active_jobs'] = 0
        self.final['results'] = [dict(self.result, acceptance='applied', outcome='completed', mismatch_json=None)]
        self.final['ledger'] += [dict(self.ledger[1], kind='settle', amount=4,
                                     settlement_key='job-injected:1:terminal'),
                                 dict(self.ledger[1], kind='release', amount=10)]
        self.audit = dict(scope='claim', reserved_total=10, settled_total=0, released_total=0,
                          open_total=10, double_settled=[], orphan_reservations=[], budgets_over_limit=[],
                          open_holds=[], stale_holds=[], slots_peak=1, limit=4)
        self.final_audit = dict(self.audit, settled_total=4, released_total=10, open_total=0)
        self.answers['exec trial reservation audit'] = [ok_json([self.audit]), ok_json([self.final_audit])]
        own = claim_view(self.claim, lane='lane-7', running=[self.job['job_id']])
        self.answers[' '.join(STATUS)] = [ok_json({'claims':[own], 'active_jobs':1}),
            ok_json({'claims':[dict(own,closed=False,running_jobs=[],view_stale=True)]})]
        self.answers['exec intervene unclassified'] = [
            ok_text('未分類的營運動作 2 筆（以 --classify OP 歸類）：\n'
                    'op-cancel\tcommand=exec cancel\tflags=reason\tcandidates=manual_retry,takeover\n'
                    'op-drain\tcommand=exec drain\tflags=reason\tcandidates=manual_retry'),
            ok_text('未分類的營運動作：無')]
        self.answers['exec intervene unclassified --classify op-cancel' +
                     ' --as manual_retry --reason WP18 B-3 已驗證收斂後的 fixture cleanup'] = ok_text('已分類')
        self.answers['exec intervene unclassified --classify op-drain --claim ' + self.claim +
                     ' --as manual_retry --reason WP18 B-3 已驗證收斂後的 fixture cleanup'] = ok_text('已分類')
        self.spec.update(readback=[{'body':self.ready},{'body':self.restarted},{'body':self.final}],
                         **{'kill-core':{}})

    def test_m5_inj01_core_kill_mid_builder_keeps_generation_and_budget(self):
        self.prepare_core()
        rc, output = self.execute('INJ-01')
        self.assertEqual(rc,0,output)
        record, = self.records()
        self.assertEqual(record['lost_jobs'],0)
        self.assertTrue(record['precondition_met'])
        self.assertIsNotNone(record['converged_unix'])
        ops = [c['argv'][-1] for c in self.docker_calls()]
        self.assertLess(ops.index('kill-core'),ops.index('release'))
        self.assertEqual(ops[ops.index('kill-core')+1:ops.index('release')], ['readback'])
        self.assertEqual(self.calls().count(['exec','trial','reservation','audit']),2)
        self.assertTrue(record['witness_consistent'])
        self.assertTrue(record['operator_audit_clean'])
        self.assertEqual(record['exit_gate'], 'pass')

    def test_core_runtime_identity_is_distinct_from_init_container_identity(self):
        self.prepare_core()
        self.assertEqual(self.ready['instance'], 'init-instance-1')
        self.assertEqual(self.ready['core']['runtime_instance_id'],
                         self.ready['daemon']['runtime_instance_id'])
        with patch.dict(os.environ,self.env,clear=True):
            self.assertIsNotNone(self.module._core_builder(
                self.claim, {'claims': [claim_view(self.claim, lane='lane-7',
                                                   running=[self.job['job_id']])]}, self.ready))
        self.assertTrue(self.module._core_reattached(self.claim, self.ready, self.restarted))

    def test_core_cleanup_classifies_only_own_cancel_and_drain_actions(self):
        rows = ('未分類的營運動作 2 筆：\n'
                '窗內 idle 營運動作 1 筆（不需歸類，不擋定稿）：\n'
                'op-idle\tcommand=exec doctor\treason=idle observation\n'
                'op-cancel\tcommand=exec cancel\tflags=reason\tcandidates=manual_retry,takeover\n'
                'op-drain\tcommand=exec drain\tflags=reason\tcandidates=manual_retry')
        with patch.object(self.module, '_ctl', side_effect=[
                (0, self.module.OK_HEADING, rows), (0, self.module.OK_HEADING, ''),
                (0, self.module.OK_HEADING, ''), (0, self.module.OK_HEADING, '未分類的營運動作：無')]) as ctl:
            self.module._classify_core_cleanup_ops('ctl', 'own-claim')
        self.assertEqual([call.args[1:] for call in ctl.call_args_list], [
            ('exec', 'intervene', 'unclassified'),
            ('exec', 'intervene', 'unclassified', '--classify', 'op-cancel',
             '--as', 'manual_retry', '--reason',
             'WP18 B-3 已驗證收斂後的 fixture cleanup'),
            ('exec', 'intervene', 'unclassified', '--classify', 'op-drain', '--claim',
             'own-claim', '--as', 'manual_retry', '--reason',
             'WP18 B-3 已驗證收斂後的 fixture cleanup'),
            ('exec', 'intervene', 'unclassified')])

    def test_core_cleanup_rereads_audit_for_actions_appended_during_classification(self):
        cancel = ('未分類的營運動作 1 筆：\n'
                  'op-cancel\tcommand=exec cancel\tflags=reason\tcandidates=manual_retry,takeover')
        drain = ('未分類的營運動作 1 筆：\n'
                 'op-drain\tcommand=exec drain\tflags=reason\tcandidates=manual_retry')
        with patch.object(self.module, '_ctl', side_effect=[
                (0, self.module.OK_HEADING, cancel), (0, self.module.OK_HEADING, ''),
                (0, self.module.OK_HEADING, drain), (0, self.module.OK_HEADING, ''),
                (0, self.module.OK_HEADING, '未分類的營運動作：無')]) as ctl:
            self.module._classify_core_cleanup_ops('ctl', 'own-claim')
        self.assertEqual(ctl.call_count, 5)

    def test_core_cleanup_refuses_unexpected_candidate_shape(self):
        rows = ('未分類的營運動作 1 筆：\n'
                'op-cancel\tcommand=exec cancel\tflags=reason\tcandidates=manual_retry')
        with patch.object(self.module, '_ctl', return_value=(0, self.module.OK_HEADING, rows)) as ctl:
            with self.assertRaisesRegex(self.module._Failure, '候選種類不符'):
                self.module._classify_core_cleanup_ops('ctl', 'own-claim')
        self.assertEqual(ctl.call_count, 1)

    def test_inj12_ci_release_without_builder_remains_not_counted_and_never_installs_shim(self):
        self.prepare_core()
        self.module.PRECONDITION_TIMEOUT_S = TIMEOUT_PATH_S
        self.spec['inspect']['body'][0]['Config']['Labels']['thala.flavor'] = 'ci-release'
        self.answers[' '.join(STATUS)] = ok_json({'claims':[claim_view(self.claim,lane='lane-7')]})
        rc, output = self.execute('INJ-01')
        self.assertEqual(rc,3,output)
        self.assertIn('NOT_COUNTED INJ-01',output)
        self.assertEqual([c['argv'][0] for c in self.docker_calls()],['inspect'])
        self.assertFalse(self.records()[0]['precondition_met'])

    def test_ci_release_with_running_builder_refuses_injection(self):
        self.prepare_core()
        self.spec['inspect']['body'][0]['Config']['Labels']['thala.flavor'] = 'ci-release'
        self.answers[' '.join(inspect(self.claim,'job-injected@1'))] = inspected('builder',LAUNCHED)
        rc, output = self.execute('INJ-01')
        self.assertEqual(rc,4,output)
        self.assertIn('注入只允許 ci-test',output)
        self.assertEqual([c['argv'][0] for c in self.docker_calls()],['inspect'])

    def test_core_precondition_requires_own_open_reservation_and_launched_builder(self):
        for change in (lambda d:d.update(ledger=[]),
                       lambda d:d['ledger'].append(dict(d['ledger'][1],kind='settle')),
                       lambda d:d['ledger'][1].update(job_id='other'),
                       lambda d:d['jobs'][0].update(persona='reviewer'),
                       lambda d:d['jobs'][0].update(state='ready')):
            with self.subTest(change=change):
                self.setUp(); self.prepare_core(); change(self.ready)
                self.module.PRECONDITION_TIMEOUT_S = TIMEOUT_PATH_S
                self.spec['readback'] = {'body':self.ready}
                rc, output = self.execute('INJ-01')
                self.assertEqual(rc,3,output)
                self.assertIn('precondition 未滿足', output)
                self.assertEqual(self.records()[0]['injected_unix'],0)
                self.assertFalse(any(c['argv'][-1]=='kill-core' for c in self.docker_calls()))

    def test_core_recovery_rejects_identity_changes_retries_and_lost_jobs(self):
        changes = [lambda d:d['jobs'].clear(),
                   lambda d:d['jobs'].append(dict(d['jobs'][0],attempt=2)),
                   lambda d:d.update(instance='new'),
                   lambda d:d['core'].update(pid=77),
                   lambda d:d['results'][0].update(acceptance='history_only')]
        changes += [(lambda d,k=k:d['jobs'][0].update({k:'changed'}))
                    for k in ('generation','pid','process_start_time','nonce','runtime_instance_id')]
        for change in changes:
            with self.subTest(change=change):
                self.setUp(); self.prepare_core(); change(self.final)
                self.module.CONVERGENCE_TIMEOUT_S = TIMEOUT_PATH_S
                rc, output = self.execute('INJ-01')
                self.assertEqual(rc,4,output)
                self.assertIsNone(self.records()[0]['converged_unix'])
                self.assertNotIn('restore',[c['argv'][-1] for c in self.docker_calls()])
                if not self.final['jobs']:
                    self.assertEqual(self.records()[0]['lost_jobs'],1)

    def test_core_audit_missing_unreadable_or_double_settle_fails_closed(self):
        for answer in (ok_json([]), ok_json({}), ok_text('unavailable'),
                       refused('audit unavailable'), ok_json([dict(scope='claim')]),
                       ok_json([dict(scope='claim',double_settled=['reserve-own'])])):
            with self.subTest(answer=answer):
                self.setUp(); self.prepare_core()
                self.answers['exec trial reservation audit'] = answer
                rc, output = self.execute('INJ-01')
                self.assertEqual(rc,4,output)
                self.assertFalse(any(c['argv'][-1]=='kill-core' for c in self.docker_calls()))

    def test_core_final_audit_and_own_settlement_are_both_required(self):
        for phase, change in (
                ('settlement', lambda s:s.final['ledger'].pop(2)),
                ('settlement', lambda s:s.final['ledger'].append(dict(s.final['ledger'][2]))),
                ('audit', lambda s:s.final_audit.update(double_settled=['other-reservation'])),
                ('audit', lambda s:s.final_audit.update(open_total=10))):
            with self.subTest(phase=phase, change=change):
                self.setUp(); self.prepare_core(); change(self)
                self.answers['exec trial reservation audit'] = [ok_json([self.audit]), ok_json([self.final_audit])]
                if phase == 'settlement':
                    self.module.CONVERGENCE_TIMEOUT_S = TIMEOUT_PATH_S
                rc, output = self.execute('INJ-01')
                self.assertEqual(rc,4,output)
                self.assertNotIn('OK INJ-',output)
                self.assertNotIn('restore',[c['argv'][-1] for c in self.docker_calls()])

    def test_core_kill_or_missing_replacement_preserves_scene(self):
        for failure in ('kill','restart'):
            with self.subTest(failure=failure):
                self.setUp(); self.prepare_core()
                if failure == 'kill': self.spec['kill-core'] = {'rc':1}
                else:
                    self.module.CONVERGENCE_TIMEOUT_S = TIMEOUT_PATH_S
                    self.spec['readback'] = {'body':self.ready}
                rc, output = self.execute('INJ-01')
                self.assertEqual(rc,4,output)
                self.assertNotIn('release',[c['argv'][-1] for c in self.docker_calls()])
                self.assertNotIn('restore',[c['argv'][-1] for c in self.docker_calls()])


class CoreKillMaterialTests(unittest.TestCase):
    setUp = InjectionMaterialTests.setUp
    launch = InjectionMaterialTests.launch
    def core_material(self):
        spec = importlib.util.spec_from_file_location('core_material',CLAIM_TEMPLATE.with_name('core_kill.py'))
        module = importlib.util.module_from_spec(spec); spec.loader.exec_module(module)
        module.material = lambda v:self.module.__dict__
        return module

    def test_core_prepare_installs_offline_pi_argon_harness_and_fixture_credential(self):
        core = self.core_material()
        core.ROOT = self.root / 'm5-inj'
        core.CREDENTIALS = self.root / 'creds'
        core.ROOT.mkdir()
        core.material = lambda _value: {'prepare': lambda _inner: {}}
        with patch.object(core.os, 'chown') as chown:
            core.prepare({})
        chown.assert_called_once_with(core.CREDENTIALS / 'pi' / 'vertex-key', 65530, 65530)
        wrapper = core.ROOT / 'pi'
        credential = core.CREDENTIALS / 'pi' / 'vertex-key'
        self.assertTrue(wrapper.stat().st_mode & 0o111)
        self.assertIn('gemini-4-argon', wrapper.read_text())
        self.assertNotIn('subprocess', wrapper.read_text())
        self.assertEqual(json.loads(credential.read_text()),
                         {'type': 'service_account', 'project_id': 'm5-fake'})
        self.assertEqual(credential.stat().st_mode & 0o777, 0o600)
        claim = 'inject-inj-01-fixture'
        scenario = core.ROOT / 'INJ-01' / claim / 'scenario.json'
        scenario.parent.mkdir(parents=True)
        scenario.write_text(json.dumps({'plan': {'claim': claim}}))
        prompt = f'# Goal\n{claim}\n# Stage\npersona: planner\nstage: plan\n'
        result = subprocess.run([sys.executable, str(wrapper), '--mode', 'json',
                                 '--provider', 'google-vertex', '--model', 'gemini-4-argon'],
                                input=prompt, text=True, capture_output=True, check=False)
        self.assertEqual(result.returncode, 0, result.stderr)
        events = [json.loads(line) for line in result.stdout.splitlines()]
        self.assertEqual(events[0], {'type': 'session', 'id': 'm5-inj-fake'})
        self.assertEqual(events[1]['type'], 'message_end')
        self.assertEqual(events[1]['message']['model'], 'gemini-4-argon')
        self.assertEqual(json.loads(events[1]['message']['content'][0]['text']), {'claim': claim})
        rejected = subprocess.run([sys.executable, str(wrapper), '--provider', 'google-vertex',
                                   '--model', 'unexpected'], input='', text=True,
                                  capture_output=True, check=False)
        self.assertEqual(rejected.returncode, 2)

    def test_core_shim_holds_only_the_injection_builder(self):
        core = self.core_material()
        self.value.update(scenario='INJ-01',claim='inject-inj-01-r1',probe='raise SystemExit(0)')
        with sqlite3.connect(self.shim_db) as db:
            db.execute('UPDATE jobs SET claim_id=? WHERE job_id=? AND attempt=?',
                       (self.value['claim'], 'job-1', 1))
        core.install(dict(self.value))
        own = self.launch(self.value['claim'])['scenario']
        self.assertIn('wait_for_release_file',own)
        self.assertEqual(own['model'],'claude-haiku-5-5')
        self.assertNotIn('wait_for_release_file',self.launch(self.value['claim'],persona='reviewer')['scenario'])
        self.assertIsNone(self.launch('cohort', job='job-2@1')['scenario'])
        self.module.restore(self.value)
        self.assertEqual(self.wrapper.read_bytes(),self.before)

    def test_core_kill_rechecks_runtime_and_own_job_before_sigkill(self):
        core = self.core_material()
        identity = dict(pid=123,process_start_time=456,nonce='core-1')
        builder = dict(job_id='own',attempt=1,state='launched',persona='builder',generation=4)
        before = dict(core=identity,instance='same',jobs=[builder],ledger=[{'kind':'reserve'}])
        value = dict(before=before,job='own@1',builder=builder)
        with patch.object(core,'readback',return_value=before), \
                patch.object(core,'process_identity',return_value=('thala-core',456)), \
                patch.object(core.os,'kill') as kill:
            core.kill_core(value)
            kill.assert_called_once_with(123,signal.SIGKILL)
        for change in (dict(core=dict(identity,pid=999)),dict(jobs=[]),dict(ledger=[])):
            with patch.object(core,'readback',return_value=dict(before,**change)), \
                    patch.object(core.os,'kill') as kill:
                with self.assertRaises(AssertionError): core.kill_core(value)
                kill.assert_not_called()

    def test_core_process_identity_uses_readable_proc_metadata_without_ptrace(self):
        core = self.core_material()
        proc = self.root / 'proc'; process = proc / '123'; process.mkdir(parents=True)
        (process / 'comm').write_text('thala-core\n')
        (process / 'stat').write_text('123 (thala-core) S ' + ' '.join(['0'] * 18 + ['456']))
        core.PROC = proc
        self.assertEqual(core.process_identity(123), ('thala-core', 456))

    def test_core_readback_joins_reserve_via_own_bind_without_writing_store(self):
        core = self.core_material()
        core.STATE = self.root / 'state'; core.STATE.mkdir()
        core.INSTANCE = self.root / 'instance'; core.INSTANCE.write_text('same')
        (core.STATE / 'core-runtime.json').write_text(json.dumps({'pid':123,'nonce':'core'}))
        (core.STATE / 'daemon-ready.json').write_text(json.dumps({'daemon_pid':42}))
        self.module.DB = str(core.STATE / 'state.db')
        self.module.RUNTIME = self.root / 'runtime'
        with sqlite3.connect(self.module.DB) as db:
            db.executescript("""
CREATE TABLE jobs(job_id,attempt,claim_id,state);
CREATE TABLE job_results(job_id,attempt);
CREATE TABLE uid_leases(job_id,attempt);
CREATE TABLE evidence(origin_job_id,origin_attempt,claim_id);
CREATE TABLE budget_ledger(reservation_id,kind,job_id,attempt,seq);
CREATE TABLE claims(claim_id,closure_kind,closure_seq);
INSERT INTO claims VALUES ('own','reject',5);
INSERT INTO jobs VALUES ('own-job',1,'own','launched'),('other-job',1,'cohort','queued');
INSERT INTO budget_ledger VALUES ('own-reserve','reserve',NULL,NULL,1),
 ('own-reserve','bind','own-job',1,2),('other-reserve','reserve',NULL,NULL,3),
 ('other-reserve','bind','other-job',1,4);
""")
        before = Path(self.module.DB).read_bytes()
        data = core.readback(dict(self.value,claim='own'))
        self.assertEqual([j['job_id'] for j in data['jobs']],['own-job'])
        self.assertEqual([r['kind'] for r in data['ledger']],['reserve','bind'])
        self.assertEqual({r['reservation_id'] for r in data['ledger']},{'own-reserve'})
        self.assertEqual(data['claim_closure'],{'closure_kind':'reject','closure_seq':5})
        self.assertEqual(data['active_jobs'],2)
        self.assertEqual(data['core'],{'pid':123,'nonce':'core'})
        self.assertEqual(data['instance'],'same')
        self.assertEqual(Path(self.module.DB).read_bytes(),before)

    def test_core_pid_reuse_or_wrong_executable_never_receives_a_signal(self):
        core = self.core_material()
        builder = dict(job_id='own',attempt=1,state='launched',persona='builder')
        data = dict(core=dict(pid=123,process_start_time=456),instance='same',
                    jobs=[builder],ledger=[{'kind':'reserve'}])
        value = dict(before=data,builder=builder,job='own@1')
        for identity in (('thala-core',999),('thala-daemon',456)):
            with patch.object(core,'readback',return_value=data), \
                    patch.object(core,'process_identity',return_value=identity), \
                    patch.object(core.os,'kill') as kill:
                with self.assertRaises(AssertionError): core.kill_core(value)
                kill.assert_not_called()


class HotUpgradeDriverTests(unittest.TestCase):
    setUp = TrialDriverTests.setUp
    ok = staticmethod(TrialDriverTests.ok)
    write_bundle = TrialDriverTests.write_bundle
    arrange = TrialDriverTests.arrange
    calls = TrialDriverTests.calls
    run_driver = TrialDriverTests.run_driver
    records = TrialDriverTests.records
    docker_calls = InjectionDriverTests.docker_calls
    execute = InjectionDriverTests.execute

    def test_hot_upgrade_runtime_keeps_three_slots_after_provider_defaults(self):
        config = dict(harness_executables={}, harness_tables=[{'harness':'pi','dispatch_enabled':False}],
                      api_profiles=[dict(profile='google-vertex', endpoint='google_vertex',
                                         models=['gemini-4-argon'], key_file='pi/vertex-key')])
        self.module._configure_injection_runtime(config, 'INJ-04')
        self.assertEqual(config['concurrency_limits'], {
            'global':3, 'default_per_subscription':3, 'per_subscription':{}, 'per_provider':{}})
        self.assertEqual(config['job_timeout_secs'], dict(planner=180, builder=900, reviewer=180))
        self.assertEqual(config['harness_executables']['claude'], '/claim/m5-inj/claude')
        self.assertTrue(config['harness_tables'][0]['dispatch_enabled'])

    def test_hot_upgrade_release_actions_are_owned_and_classified_as_manual_git_fix(self):
        self.prepare()
        audit = self.host_root / 'audit' / 'ops.jsonl'
        audit.parent.mkdir(parents=True, exist_ok=True)
        audit.write_text('\n'.join(json.dumps(row) for row in (
            {'op_id':'op-install','command':'exec release install'},
            {'op_id':'op-promote','command':'exec release promote'},
            {'op_id':'op-rollback','command':'exec release rollback'})) + '\n')
        rows = [
            '未分類的營運動作 3 筆（以 --classify OP 歸類）：',
            'op-install\tcommand=exec release install\tflags=--from,--expect-source-tree\t'
            'candidates=manual_git_fix,bypass_override',
            'op-promote\tcommand=exec release promote\tflags=--approve-sha256\t'
            'candidates=manual_git_fix,bypass_override',
            'op-rollback\tcommand=exec release rollback\tflags=\t'
            'candidates=manual_git_fix,bypass_override',
        ]
        classify_calls = []
        unclassified_calls = 0
        def ctl(_ctl, *args):
            nonlocal unclassified_calls
            if args == ('exec', 'intervene', 'unclassified'):
                unclassified_calls += 1
                return 0, self.module.OK_HEADING, ('\n'.join(rows) if unclassified_calls == 1
                                                   else self.module._UNCLASSIFIED_NONE)
            classify_calls.append(args)
            return 0, self.module.OK_HEADING, 'classified'
        owned = {'op-install', 'op-promote', 'op-rollback'}
        with patch.object(self.module, '_ctl', side_effect=ctl):
            self.module._classify_hot_upgrade_ops(str(self.ctl), self.claim, owned_ids=owned)
        self.assertEqual(classify_calls, [
            ('exec','intervene','unclassified','--classify','op-install','--claim',self.claim,
             '--as','manual_git_fix','--reason',
             'WP18 B-3 hot upgrade fixture 已驗證的 exec release install'),
            ('exec','intervene','unclassified','--classify','op-promote','--claim',self.claim,
             '--as','manual_git_fix','--reason',
             'WP18 B-3 hot upgrade fixture 已驗證的 exec release promote'),
            ('exec','intervene','unclassified','--classify','op-rollback','--claim',self.claim,
             '--as','manual_git_fix','--reason',
             'WP18 B-3 hot upgrade fixture 已驗證的 exec release rollback'),
        ])

    def prepare(self, *, empty=False):
        import copy
        InjectionDriverTests.prepare(self, 'INJ-04')
        self.claims = [self.claim, self.claim + '-2', self.claim + '-3'] if not empty else []
        members = []
        for n, claim in enumerate(self.claims):
            job = dict(job_id='held-' + str(n), attempt=1, claim_id=claim, state='launched',
                       persona='builder', agent_harness='claude', agent_model='claude-haiku-5-5',
                       runtime_instance_id='instance', generation=3, pid=123+n, nonce='n'+str(n),
                       process_start_time=456+n, terminal_collected=0)
            members.append(dict(claim=claim, lane='lane-7', target='m5-inject', closed=False,
                                jobs=[job], results=[], logs={job['job_id']+'@1':'M5 INJ-04 ready '+job['job_id']+'@1'}))
            if n:
                self.answers[' '.join(submit('INJ-04', run='r1-'+str(n+1)))] = ok_json({'claim':claim})
        self.ready = dict(members=members, core=dict(pid=80, nonce='old', build='a'*64,
                          runtime_instance_id='instance'), daemon={'daemon_pid':44},
                          git_effects_open=True, pending_git_operations=0, schema=6, promotion=None,
                          switched=False, exe_sha256='d'*64)
        self.build = dict(path='/claim/m5-inj/INJ-04/'+('m5-cz6' if empty else self.claim)+'/thala-core',
                          source_tree='c'*40, release='b'*16, sha256='b'*64,
                          build='c'*64, previous_build='a'*64, schema=6, current_schema=6)
        self.switched = copy.deepcopy(self.ready)
        self.switched.update(switched=True, git_effects_open=False,
                             promotion=dict(to_release='b'*16, state='switched'))
        self.healthy = copy.deepcopy(self.ready)
        self.healthy.update(core=dict(pid=81, nonce='new', build='c'*64, runtime_instance_id='instance'),
                            exe='/releases/build-'+'b'*16+'/thala-core', exe_sha256='b'*64, promotion=dict(to_release='b'*16, state='healthy'))
        self.final = copy.deepcopy(self.healthy)
        for member in self.final['members']:
            member['closed'] = True
            job = member['jobs'][0]
            job.update(state='terminal', terminal_collected=1)
            member['results'] = [dict(job_id=job['job_id'], attempt=1, acceptance='applied',
                                      outcome='completed', terminal_exit=0, mismatch_json=None)]
        running = dict(claims=[claim_view(m['claim'],lane='lane-7',running=[m['jobs'][0]['job_id']])
                               for m in members], active_jobs=len(members))
        # status projection does not own the durable active-job count; drain status does.
        closed = dict(claims=[claim_view(c,lane='lane-7',closed=True) for c in self.claims])
        self.answers[' '.join(STATUS)] = [ok_json(dict(claims=[],active_jobs=0)),ok_json(running),
                                         ok_json(running),ok_json(closed)]
        self.answers['exec drain status --json'] = ok_json(dict(active_jobs=0, pending_git_operations=0))
        self.answers[' '.join(DOCTOR)] = [refused(json.dumps({'verdict':
            {'fail':{'reasons':['git_effects_gate_closed']}} if empty else 'refused_active_jobs'})),
                                         ok_json({'verdict':'pass'})]
        for c in self.claims:
            self.answers['exec cancel '+c+' --reason 故障注入 job 收斂已驗證'] = ok_text('cancelled')
        for command in [('install','--from',self.build['path'],'--expect-source-tree',self.build['source_tree']),
                        ('promote','build-'+self.build['release'],'--approve-sha256',self.build['sha256']),
                        ('rollback',)]:
            self.answers['exec release '+' '.join(command)] = ok_text('release done')
        self.spec.update({'readback':[{'body':self.ready},{'body':self.switched},
                                      {'body':self.healthy},{'body':self.final}],
                          'build-info':{'body':self.build}, 'continue':{},
                          'build-state':{'body':dict(healthy=True,build='a'*64)}})

    def execute_upgrade(self, *, rc_subset=0, empty=False):
        (self.root/'injection-spec.json').write_text(json.dumps(self.spec))
        self.rc_calls = []
        if rc_subset:
            import copy
            rollback=copy.deepcopy(self.ready)
            rollback['promotion']=dict(state='rolled_back')
            self.spec['readback']=self.spec['readback'][:3]+[{'body':rollback}]
            (self.root/'injection-spec.json').write_text(json.dumps(self.spec))
        def subset(build, previous, out, fixtures):
            self.rc_calls.append(build)
            self.rc_inputs = (previous, out, fixtures)
            if rc_subset:
                raise self.module._Failure('rc-subset 未通過')
        with patch.object(self.module,'_hot_rc_subset',side_effect=subset):
            if not empty:
                return self.run_driver(['--mode','fault','--fake','--scenario','INJ-04'])
            self.responses.write_text(json.dumps(self.answers))
            output = io.StringIO()
            with patch.dict(os.environ,self.env,clear=True), contextlib.redirect_stdout(output), contextlib.redirect_stderr(output):
                try:
                    self.module._run_cz6(str(self.ctl))
                    rc = 0
                except self.module._Failure as error:
                    print(error)
                    rc = 4
            return rc, output.getvalue()

    def test_m5_inj04_hot_upgrade_with_three_active_claims_no_job_lost(self):
        self.prepare()
        rc, output = self.execute_upgrade()
        self.assertEqual(rc,0,output)
        self.assertEqual(self.rc_calls,['c'*64])
        self.assertEqual(self.rc_inputs[0],'a'*64)
        records = self.records()
        self.assertEqual({r['claim'] for r in records},set(self.claims))
        self.assertTrue(all(r['precondition_met'] and r['converged_unix'] and r['lost_jobs']==0 for r in records))
        self.assertTrue(all(r['witness_consistent'] and r['operator_audit_clean'] and r['exit_gate'] == 'pass' for r in records))
        files = list(self.claims_dir.glob('*.json'))
        self.assertEqual(len(files),3)
        for f in files:
            value=json.loads(f.read_text())
            self.assertEqual(value['target_branch'],'m5-inject')
            self.assertEqual(value['authorization']['max_concurrent_jobs_global'],3)
            self.assertEqual(value['authorization']['max_concurrent_jobs_per_subscription'],3)
        self.assertEqual(sum(c[:2]==['exec','submit'] for c in self.calls()),3)
        self.assertEqual(sum(c==DOCTOR for c in self.calls()),2)
        ops=[c['argv'][-1] for c in self.docker_calls()[1:]]
        self.assertLess(ops.index('continue'),ops.index('release'))

    def test_upgrade_requires_three_distinct_own_active_jobs_and_scoped_status(self):
        for mutation in ('missing','wrong_lane','wrong_target','not_running','other_claim','no_marker'):
            with self.subTest(mutation=mutation):
                self.setUp(); self.prepare()
                if mutation=='missing': self.ready['members'].pop()
                elif mutation=='wrong_lane': self.ready['members'][0]['lane']='other'
                elif mutation=='wrong_target': self.ready['members'][0]['target']='m5-trial'
                elif mutation=='not_running': self.ready['members'][0]['jobs'][0]['state']='terminal'
                elif mutation=='other_claim': self.ready['members'][0]['jobs'][0]['claim_id']='other'
                else: self.ready['members'][0]['logs']={}
                self.module.PRECONDITION_TIMEOUT_S = TIMEOUT_PATH_S
                self.spec['readback']=[{'body':self.ready}]
                rc,output=self.execute_upgrade()
                self.assertEqual(rc,3,output)
                self.assertIn('precondition 未滿足', output)
                self.assertFalse(any(c[:3]==['exec','release','promote'] for c in self.calls()))
                self.assertTrue(all(not r['precondition_met'] and r['injected_unix']==0 for r in self.records()))

    def test_upgrade_rejects_lost_retried_or_restarted_job_and_wrong_executed_core(self):
        for mutation in ('generation','attempt','pid','nonce','lost','core','digest','terminal'):
            with self.subTest(mutation=mutation):
                self.setUp(); self.prepare()
                job=self.healthy['members'][0]['jobs'][0]
                if mutation=='lost': self.healthy['members'].pop()
                elif mutation=='core': self.healthy['core']['build']='d'*64
                elif mutation=='digest': self.healthy['exe_sha256']='d'*64
                elif mutation=='terminal': job['state']='terminal'
                elif mutation=='nonce': job['nonce']='changed'
                else: job[mutation]+=1
                self.spec['readback']=self.spec['readback'][:2]+[{'body':self.healthy}]
                if mutation == 'core':
                    self.module.CONVERGENCE_TIMEOUT_S = TIMEOUT_PATH_S
                rc,output=self.execute_upgrade()
                self.assertEqual(rc,4,output)
                self.assertEqual(self.rc_calls,[])
                self.assertTrue(all(r['converged_unix'] is None for r in self.records()))
                self.assertEqual({r['claim']:r['lost_jobs'] for r in self.records()},
                                 # 'attempt' rewrites (held-0, 1) in place, so that key is gone too.
                                 {c:int((mutation=='lost' and c==self.claims[2])
                                        or (mutation=='attempt' and c==self.claims[0])) for c in self.claims})

    def test_rc_subset_failure_is_failure_and_rolls_back_without_cancelling_held_jobs(self):
        self.prepare()
        rc,output=self.execute_upgrade(rc_subset=4)
        self.assertEqual(rc,4,output)
        self.assertIn('rc-subset',output)
        self.assertIn(['exec','release','rollback'],self.calls())
        self.assertFalse(any(c[:2]==['exec','cancel'] for c in self.calls()))
        self.assertNotIn('restore',[c['argv'][-1] for c in self.docker_calls()])
        self.assertTrue(all(r['converged_unix'] is None for r in self.records()))

    def test_failed_terminal_or_retry_cannot_be_hidden_by_cancel_or_pass(self):
        for mutation in ('failed','history','missing','retry'):
            with self.subTest(mutation=mutation):
                self.setUp(); self.prepare()
                member=self.final['members'][0]
                if mutation=='failed': member['results'][0]['terminal_exit']=1
                elif mutation=='history': member['results'][0]['acceptance']='history_only'
                elif mutation=='missing': member['jobs']=[]
                else: member['jobs'].append(dict(member['jobs'][0],job_id='retry'))
                self.module.CONVERGENCE_TIMEOUT_S = TIMEOUT_PATH_S
                rc,output=self.execute_upgrade()
                self.assertEqual(rc,4,output)
                self.assertIn('本注入 claim 的 job 未正常收取', output)
                self.assertFalse(any(c[:2]==['exec','cancel'] for c in self.calls()))
                self.assertTrue(all(r['converged_unix'] is None for r in self.records()))
                self.assertEqual({r['claim']:r['lost_jobs'] for r in self.records()},
                                 {c:int(mutation=='missing' and c==self.claims[0]) for c in self.claims})

    def test_upgrade_queues_for_cohort_and_rejects_migration_and_nonfake(self):
        self.prepare()
        self.answers[' '.join(STATUS)]=ok_json(dict(claims=[claim_view('cohort')],active_jobs=0))
        rc,output=self.execute_upgrade()
        self.assertEqual(rc,3,output)
        self.assertIn('QUEUED',output)
        self.assertEqual(self.calls(),[STATUS])
        self.assertFalse((self.root/'injection-calls.jsonl').exists())
        self.setUp(); self.prepare(); self.build['schema']=7
        rc,output=self.execute_upgrade()
        self.assertEqual(rc,4,output)
        self.assertFalse(any(c[:2]==['exec','release'] for c in self.calls()))
        self.setUp()
        rc,output=self.run_driver(['--mode','fault','--scenario','INJ-04'])
        self.assertEqual(rc,4,output)
        self.assertEqual(self.calls(),[])

    def test_m5_cz6_exit_gate_after_release_switch_waits_for_git_effects_gate(self):
        self.prepare(empty=True)
        rc,output=self.execute_upgrade(empty=True)
        self.assertEqual(rc,0,output)
        self.assertEqual(sum(c==DOCTOR for c in self.calls()),2)
        self.assertFalse(any(c[:2]==['exec','submit'] for c in self.calls()))
        self.assertEqual(self.rc_calls,[])

    def test_cz6_rejects_early_pass_unobserved_gate_and_premature_final_pass(self):
        for mutation in ('early','open','no_pause','pending','not_healthy','final'):
            with self.subTest(mutation=mutation):
                self.setUp(); self.prepare(empty=True)
                if mutation=='early': self.answers[' '.join(DOCTOR)][0]=ok_json({'verdict':'pass'})
                elif mutation=='open': self.switched['git_effects_open']=True
                elif mutation=='no_pause': self.switched['switched']=False
                elif mutation=='pending': self.healthy['pending_git_operations']=1
                elif mutation=='not_healthy': self.healthy['promotion']['state']='switched'
                else: self.answers[' '.join(DOCTOR)][1]=refused('no')
                self.spec['readback']=self.spec['readback'][:2]+[{'body':self.healthy}]
                if mutation in ('open', 'no_pause', 'pending', 'not_healthy'):
                    self.module.CONVERGENCE_TIMEOUT_S = TIMEOUT_PATH_S
                rc,output=self.execute_upgrade(empty=True)
                self.assertEqual(rc,4,output)


class HotUpgradeMaterialTests(unittest.TestCase):
    setUp = InjectionMaterialTests.setUp

    def hot(self):
        spec=importlib.util.spec_from_file_location('hot_upgrade_material',CLAIM_TEMPLATE.with_name('hot_upgrade.py'))
        module=importlib.util.module_from_spec(spec)
        spec.loader.exec_module(module)
        module.ROOT=self.module.ROOT
        module.material=lambda v:self.module.__dict__
        return module

    def test_batch_shim_scopes_all_three_plans_and_only_holds_their_builders(self):
        hot=self.hot()
        claims=['inject-inj-04-r1'+suffix for suffix in ('','-2','-3')]
        job_ids=['j-0000000000000001','j-0000000000000002','j-0000000000000003']
        value=dict(self.value,claim=claims[0],scenario='INJ-04',claims=claims,
                   plans={c:dict(claim=c,id='plan-'+c) for c in claims},probe='raise SystemExit(0)\n')
        with sqlite3.connect(self.shim_db) as db:
            db.executemany('INSERT INTO jobs VALUES (?, ?, ?)', [
                ('own', 1, claims[0]), ('own-2', 1, claims[1]), ('own-3', 1, claims[2]),
            ])
        hot.install(value)
        def launch(claim,persona='builder',job=None):
            if job is None:
                index = claims.index(claim) if claim in claims else 0
                job = job_ids[index] + '@1'
            env=dict(PATH=os.defpath,HOME=str(self.home),THALA_JOB=job,THALA_FAKE_SCENARIO='must-not-leak')
            result=subprocess.run([str(self.wrapper),'-p','--model','claude-haiku-5-5'],
                input=f'# Goal\n{claim}\n\n# Stage\npersona: {persona}\nstage: build\n',
                env=env,text=True,capture_output=True,check=True)
            return json.loads(result.stdout.splitlines()[-1])['scenario']
        for index,c in enumerate(claims):
            builder=launch(c,job=job_ids[index]+'@1')
            self.assertEqual(builder['model'],'claude-haiku-5-5')
            self.assertFalse(builder['paid_call'])
            self.assertTrue(builder['wait_for_release_file'].endswith('/INJ-04/'+claims[0]+'/release'))
            self.assertEqual(builder['write_content'],'raise SystemExit(0)\n')
            job=job_ids[index]+'@1'
            self.assertEqual(launch(c,'planner',job)['payload']['claim'],c)
            self.assertNotIn('wait_for_release_file',launch(c,'reviewer',job))
        for claim,job in [('cohort','j-0000000000000004@1'),
                          (claims[0]+'-other','j-0000000000000005@1'),(claims[0],'')]:
            self.assertIsNone(launch(claim,job=job), f'{claim} with {job}')
        self.module.release(value)
        self.assertTrue(Path(value['release']).is_file())
        self.module.restore(value)
        self.assertEqual(self.wrapper.read_bytes(),self.before)

    def test_readback_is_readonly_scoped_and_reads_real_gate_and_promotion(self):
        hot=self.hot()
        hot.STATE=self.root/'state'; hot.STATE.mkdir()
        hot.PAUSE=self.root/'pause'; hot.PAUSE.mkdir()
        (hot.PAUSE/'switched.reached').touch()
        self.module.DB=str(hot.STATE/'state.db')
        self.module.RUNTIME=self.root/'runtime'
        with sqlite3.connect(self.module.DB) as db:
            db.executescript("""
CREATE TABLE jobs(job_id,attempt,claim_id);
CREATE TABLE job_results(job_id,attempt,acceptance);
CREATE TABLE uid_leases(job_id,attempt,pool);
CREATE TABLE evidence(origin_job_id,origin_attempt,claim_id,verdict);
CREATE TABLE claims(claim_id,closure_kind,target_branch);
CREATE TABLE claim_lanes(claim_id,lane_id);
CREATE TABLE release_promotions(requested_seq,to_release,state);
CREATE TABLE dispatch_gates(reason,closed_seq);
CREATE TABLE git_operations(operation_id,result_kind);
PRAGMA user_version=6;
INSERT INTO jobs VALUES ('own',1,'a'),('other',1,'cohort');
INSERT INTO job_results VALUES ('own',1,'applied'),('other',1,'history_only');
INSERT INTO claims VALUES ('a',NULL,'m5-inject'),('cohort',NULL,'m5-trial');
INSERT INTO claim_lanes VALUES ('a','lane-7');
INSERT INTO release_promotions VALUES (1,'old','healthy'),(2,'new','switched');
INSERT INTO dispatch_gates VALUES ('release_switch',NULL);
INSERT INTO git_operations VALUES ('pending',NULL);
""")
        (hot.STATE/'core-runtime.json').write_text(json.dumps(dict(pid=123,build='c'*64)))
        (hot.STATE/'daemon-ready.json').write_text(json.dumps(dict(daemon_pid=44)))
        database=Path(self.module.DB); before=database.read_bytes()
        with patch.object(hot,'core_exe',return_value=dict(exe='core',exe_sha256='b'*64)):
            data=hot.readback(dict(claims=['a'],scenario='INJ-04'))
        self.assertEqual(data['promotion']['state'],'switched')
        self.assertFalse(data['git_effects_open'])
        self.assertEqual(data['pending_git_operations'],1)
        self.assertTrue(data['switched'])
        member,=data['members']
        self.assertEqual((member['claim'],member['lane'],member['target']),('a','lane-7','m5-inject'))
        self.assertEqual([j['job_id'] for j in member['jobs']],['own'])
        self.assertEqual(database.read_bytes(),before)
        hot.continue_switch({})
        self.assertTrue((hot.PAUSE/'switched.continue').is_file())

    def rc_driver(self, frozen):
        spec=importlib.util.spec_from_file_location('hot_driver',DRIVER)
        driver=importlib.util.module_from_spec(spec); spec.loader.exec_module(driver)
        (self.root/'docker').mkdir()
        docker=FakeDocker(self.root/'docker')
        docker.spec['freeze-status']={'stdout':real_freeze_status(frozen)+'\n'}
        docker.write_spec()
        env=dict(PATH=str(docker.bin)+os.pathsep+os.defpath,HOME=str(self.home),
                 TMPDIR=str(self.root),
                 THALA_M5_RELEASE_IMAGE='release:tag',THALA_M5_TEST_IMAGE='test:tag')
        return driver,docker,env

    def test_rc_subset_invokes_real_shell_dispatch_and_missing_wp17_21_fails(self):
        driver,docker,env=self.rc_driver(['F-RC1'])
        out=self.root/'evidence'
        output=io.StringIO()
        with patch.dict(os.environ,env,clear=True),contextlib.redirect_stdout(output):
            with self.assertRaisesRegex(driver._Failure,'rc-subset'):
                driver._hot_rc_subset('c'*64,'a'*64,out,['F-RC1'])
        text=output.getvalue()
        self.assertIn('rc_subset_passed=false',text)
        self.assertIn('thala-ctl exec release rollback',text)
        self.assertIn('TEST_SCENARIO',text)
        self.assertNotIn('PASS',text)
        self.assertNotIn('not_implemented',text)
        argv=docker.argv()
        self.assertEqual(sum(item[:2]==['image','inspect'] for item in argv),4)
        self.assertTrue(any('thala trial freeze status' in ' '.join(item) for item in argv))
        self.assertFalse(any('rollback' in ' '.join(item) for item in argv))
        self.assertFalse((out/'rc-subset').exists())

    def test_rc_subset_reads_the_container_list_and_never_writes_report_evidence(self):
        driver,docker,env=self.rc_driver(['F-CT6','F-EGR8'])
        out=self.root/'evidence'
        output=io.StringIO()
        with patch.dict(os.environ,env,clear=True),contextlib.redirect_stdout(output):
            driver._hot_rc_subset('c'*64,'a'*64,out,['F-CT6','F-EGR8'])
        written=json.loads((out/'rc-subset-test'/'rc-subset'/('c'*64+'.json')).read_text())
        self.assertEqual(written,dict(build='c'*64,passed=True))
        # The report reads <out>/rc-subset/ only; a test scenario can never land there.
        self.assertFalse((out/'rc-subset').exists())
        self.assertIn('TEST_SCENARIO',output.getvalue())

    def test_rc_subset_fails_when_the_active_freeze_lists_more_than_the_bundle(self):
        driver,docker,env=self.rc_driver(['F-CT6','F-EGR8'])
        with patch.dict(os.environ,env,clear=True),contextlib.redirect_stdout(io.StringIO()):
            with self.assertRaisesRegex(driver._Failure,'rc-subset'):
                driver._hot_rc_subset('c'*64,'a'*64,self.root/'evidence',['F-CT6'])


class InjectionContainerDispatchTests(unittest.TestCase):
    def setUp(self):
        temporary = tempfile.TemporaryDirectory()
        self.addCleanup(temporary.cleanup)
        self.root = Path(temporary.name)
        self.docker = FakeDocker(self.root)
        home = self.root / 'home'
        home.mkdir()
        self.env = dict(PATH=str(self.docker.bin) + os.pathsep + os.defpath, HOME=str(home),
                        TMPDIR=str(self.root))
        spec = importlib.util.spec_from_file_location('injection_driver', DRIVER)
        self.module = importlib.util.module_from_spec(spec)
        spec.loader.exec_module(self.module)
        self.helpers = self.module._fixture_module('m5_host_helpers', FAULT_GATE)
        source, tree = source_repo(self.root)
        self.helpers.REPO_ROOT = source
        self.docker.spec.update({
            'image': {'id': IMAGE_ID, 'flavor': 'ci-release', 'labels': {self.helpers.SOURCE_TREE_LABEL: tree}},
            'images': {'test:tag': {'id': TEST_IMAGE_ID, 'flavor': 'ci-test',
                                    'labels': {self.helpers.SOURCE_TREE_LABEL: tree}}},
            'config': {'stdout': json.dumps({
                'harness_executables': {},
                'harness_tables': [{'harness': 'pi', 'dispatch_enabled': False}],
                'api_profiles': [dict(profile='google-vertex', endpoint='google_vertex',
                                       models=['gemini-4-argon'], key_file='pi/vertex-key')],
                'reviewer_tier_rule': 'reviewer_above_builder',
                'capability_tiers': {'revision': 'm5-owner-63'},
            })},
            'prepare': {'stdout': 'OK F-INJ-12 prepare\n'},
            'init-ready': {'stdout': 'OK F-INJ-12 init-ready\n'},
            'core-ready': {'stdout': 'OK F-INJ-12 core-ready\n'},
            'generate': {'stdout': json.dumps({name: {} for name in self.helpers.BUNDLE_REQUIRED})}})
        self.real_run = subprocess.run
        self.driver_rc = 0
        self.driver_calls = []
        self.jsonl_row = dict(precondition_met=True, converged_unix=123, exit_gate='pass',
                              lost_jobs=0, witness_consistent=True, operator_audit_clean=True)

    def run_command(self, argv, **kwargs):
        if argv[:3] == [sys.executable, '-I', str(DRIVER)]:
            self.driver_calls.append((argv, kwargs))
            out = Path(argv[argv.index('--out') + 1]) / 'faults'
            out.mkdir(parents=True)
            scenario = argv[argv.index('--scenario') + 1]
            driver = self.module
            count = 3 if scenario == 'INJ-04' else 1
            rows = [dict(self.jsonl_row, scenario=driver.CASES[scenario].kind,
                         claim=f'claim-fixture-{index}', lane_id='lane-fixture')
                    for index in range(count)]
            (out / 'fixture.jsonl').write_text(''.join(json.dumps(row) + '\n' for row in rows))
            return subprocess.CompletedProcess(argv, self.driver_rc, 'driver ran\n', '')
        return self.real_run(argv, **kwargs)

    def run_case(self, case, evidence=None, tamper=False):
        self.docker.write_spec()
        stdout = io.StringIO()
        with patch.dict(os.environ, self.env, clear=True), contextlib.redirect_stdout(stdout), \
                contextlib.redirect_stderr(stdout), \
                patch.object(self.module, '_fixture_module', return_value=self.helpers), \
                patch.object(subprocess, 'run', side_effect=self.run_command):
            rc = self.module.container_fixture('release:tag', 'test:tag', case, evidence=evidence, tamper=tamper)
        return rc, stdout.getvalue()

    def assert_failure_cleanup(self, output):
        self.assertEqual((self.docker.live(), self.docker.volumes()), ({}, []))
        match = re.search(r'現場保留於 ([^\r\n]+)', output)
        self.assertIsNotNone(match, output)
        evidence_dir = Path(match.group(1))
        self.assertTrue(evidence_dir.is_dir())
        files = sorted(path.relative_to(evidence_dir).as_posix()
                       for path in evidence_dir.rglob('*') if path.is_file())
        self.assertIn(files, ([], ['faults/fixture.jsonl']))

    def test_only_ci_test_boots_and_actual_driver_result_controls_fixture_pass(self):
        rc, output = self.run_case('F-INJ-07')
        self.assertEqual(rc, 0, output)
        self.assertIn('PASS F-INJ-07', output)
        self.assertEqual(len(self.driver_calls), 1)
        argv, options = self.driver_calls[0]
        self.assertIn('--fake', argv)
        self.assertIn('INJ-07', argv)
        self.assertIn('THALA_CONTAINER', options['env'])
        self.assertEqual((self.docker.live(), self.docker.volumes()), ({}, []))
        boots = [a for a in self.docker.argv() if a[:2] == ['run', '-d']]
        self.assertEqual(len(boots), 2)
        self.assertTrue(all(a[-1] == TEST_IMAGE_ID for a in boots))
        self.assertTrue(all('--read-only' in a and '--security-opt=no-new-privileges' in a for a in boots))

    def test_container_fixture_captures_real_driver_and_jsonl_evidence(self):
        evidence = {}
        rc, output = self.run_case('F-INJ-04', evidence=evidence)
        self.assertEqual(rc, 0, output)
        self.assertEqual(evidence['driver_returncode'], 0)
        self.assertEqual(evidence['output'], 'driver ran\n')
        self.assertEqual(len(evidence['records']), 3)
        self.assertEqual(len({row['claim'] for row in evidence['records']}), 3)
        self.assertIn('hot_upgrade', evidence['jsonl'])
        self.assertFalse(Path(evidence['directory']).exists())

        self.setUp()
        self.driver_rc = 4
        evidence = {}
        rc, output = self.run_case('F-INJ-04', evidence=evidence)
        self.assertEqual(rc, 1, output)
        self.assertEqual(evidence['driver_returncode'], 4)
        self.assertEqual(len(evidence['records']), 3)
        self.assertEqual(self.docker.live(), {})
        self.assertEqual(self.docker.volumes(), [])
        evidence_dir = Path(evidence['directory'])
        self.assertTrue(evidence_dir.is_dir())
        self.assertEqual(sorted(path.relative_to(evidence_dir).as_posix()
                                for path in evidence_dir.rglob('*') if path.is_file()),
                         ['faults/fixture.jsonl'])

    def test_container_fixture_tamper_passes_env_and_preserves_scene(self):
        evidence = {}
        self.driver_rc = 4
        rc, output = self.run_case('F-INJ-06', evidence=evidence, tamper=True)
        self.assertEqual(rc, 0, output)
        self.assertEqual(evidence['driver_returncode'], 4)
        self.assertTrue(Path(evidence['directory']).exists())
        self.assertEqual(self.docker.live(), {})
        self.assertEqual(self.docker.volumes(), [])
        evidence_dir = Path(evidence['directory'])
        self.assertEqual(sorted(path.relative_to(evidence_dir).as_posix()
                                for path in evidence_dir.rglob('*') if path.is_file()),
                         ['faults/fixture.jsonl'])
        self.assertEqual(len(self.driver_calls), 1)
        argv, options = self.driver_calls[0]
        self.assertEqual(options['env'].get('THALA_M5_INJ11_TAMPER'), '1')

    def test_container_fixture_job_tamper_passes_env_and_preserves_scene(self):
        evidence = {}
        self.driver_rc = 4
        self.jsonl_row['lost_jobs'] = 1
        rc, output = self.run_case('F-INJ-06', evidence=evidence, tamper='job')
        self.assertEqual(rc, 0, output)
        self.assertEqual(evidence['records'][0]['lost_jobs'], 1)
        self.assertTrue(Path(evidence['directory']).exists())
        self.assertEqual(self.docker.live(), {})
        self.assertEqual(self.docker.volumes(), [])
        evidence_dir = Path(evidence['directory'])
        self.assertEqual(sorted(path.relative_to(evidence_dir).as_posix()
                                for path in evidence_dir.rglob('*') if path.is_file()),
                         ['faults/fixture.jsonl'])
        _, options = self.driver_calls[0]
        self.assertEqual(options['env'].get('THALA_M5_INJ11_TAMPER'), 'job')

    def test_recovery_cases_dispatch_fake_driver_with_owned_restart_volumes(self):
        for case in ('F-INJ-01','F-INJ-02','F-INJ-03'):
            with self.subTest(case=case):
                self.setUp()
                rc, output = self.run_case(case)
                self.assertEqual(rc,0,output)
                argv, options = self.driver_calls[0]
                self.assertIn(case[2:],argv)
                if case == 'F-INJ-03':
                    self.assertEqual(options['env']['THALA_IMAGE'],TEST_IMAGE_ID)
                    boots = [a for a in self.docker.argv() if a[:2]==['run','-d']]
                    self.assertIn('--label',boots[-1])
                    self.assertIn('THALA_CLAUDE_BIN=/claim/m5-inj/claude',boots[-1])
                    self.assertIn('THALA_PI_BIN=/claim/m5-inj/pi',boots[-1])
                    volumes = [a for a in self.docker.argv() if a[:2]==['volume','create']]
                    self.assertTrue(any('--label' in a for a in volumes))
                self.assertEqual((self.docker.live(),self.docker.volumes()),({},[]))

    def test_upgrade_and_cz6_use_test_support_switch_handshake_and_propagate_failure(self):
        for case in ('F-INJ-04','F-CZ6'):
            with self.subTest(case=case):
                self.setUp()
                self.driver_rc=4
                with patch.object(self.module,'_run_cz6',side_effect=self.module._Failure('early Pass')) as cz6:
                    rc,output=self.run_case(case)
                self.assertEqual(rc,1,output)
                self.assertIn('FAIL '+case,output)
                self.assertNotIn('PASS '+case,output)
                boots=[a for a in self.docker.argv() if a[:2]==['run','-d']]
                self.assertEqual(boots[-1][boots[-1].index('--entrypoint') + 2],TEST_IMAGE_ID)
                self.assertIn('THALA_TEST_RELEASE_PAUSE=switched',boots[-1])
                self.assertEqual(boots[-1][boots[-1].index('--entrypoint') + 1], '/usr/bin/tini')
                image_index = boots[-1].index('/usr/bin/tini') + 1
                self.assertEqual(boots[-1][image_index:image_index + 4],
                                 [TEST_IMAGE_ID, '-s', '--', '/opt/thala/bin/thala-daemon'])
                self.assert_failure_cleanup(output)
                core_ready = [a for a in self.docker.argv() if a[:1] == ['exec'] and 'core-ready' in a]
                self.assertTrue(core_ready)
                self.assertEqual(core_ready[-1][-2:], ['--case', case])
                if case=='F-CZ6':
                    cz6.assert_called_once()
                    self.assertEqual(self.driver_calls,[])
                else:
                    env=self.driver_calls[0][1]['env']
                    self.assertEqual(env['THALA_M5_RELEASE_IMAGE'],IMAGE_ID)
                    self.assertEqual(env['THALA_M5_TEST_IMAGE'],TEST_IMAGE_ID)

    def test_failed_driver_cleans_owned_resources_and_preserves_only_evidence(self):
        self.driver_rc = 4
        rc, output = self.run_case('F-INJ-06')
        self.assertEqual(rc, 1, output)
        self.assertIn('FAIL F-INJ-06', output)
        self.assertNotIn('PASS', output)
        self.assert_failure_cleanup(output)

    def test_jsonl_that_failed_witness_or_ops_never_passes_and_cleans_scene(self):
        # The driver stub exits 0 and the JSONL still says witness and ops failed.
        # Counting that as PASS is the F-INJ-11 red condition.
        self.jsonl_row.update(witness_consistent=False, operator_audit_clean=False)
        self.assertFalse(self.jsonl_row['witness_consistent'])
        self.assertFalse(self.jsonl_row['operator_audit_clean'])
        rc, output = self.run_case('F-INJ-07')
        self.assertEqual(rc, 1, output)
        self.assertIn('FAIL F-INJ-07', output)
        self.assertNotIn('PASS', output)
        self.assert_failure_cleanup(output)
        self.setUp()
        self.jsonl_row.update(witness_consistent=True, operator_audit_clean=True, lost_jobs=1)
        rc, output = self.run_case('F-INJ-07')
        self.assertEqual(rc, 1, output)
        self.assertNotIn('PASS', output)
        self.assert_failure_cleanup(output)

    def test_container_records_require_all_four_convergence_facts(self):
        valid = dict(self.jsonl_row)
        rc, output = self.run_case('F-INJ-07')
        self.assertEqual(rc, 0, output)
        self.assertIn('PASS F-INJ-07', output)
        for field, invalid in (
            ('precondition_met', False), ('converged_unix', None), ('converged_unix', '123'),
            ('exit_gate', 'fail'), ('lost_jobs', 1), ('lost_jobs', True),
            ('witness_consistent', False), ('operator_audit_clean', False),
        ):
            with self.subTest(field=field, invalid=invalid):
                self.setUp()
                self.jsonl_row[field] = invalid
                rc, output = self.run_case('F-INJ-07')
                self.assertEqual(rc, 1, output)
                self.assertIn('FAIL F-INJ-07', output)
                self.assertNotIn('PASS', output)
                self.assert_failure_cleanup(output)
        for missing in ('precondition_met', 'converged_unix', 'exit_gate', 'lost_jobs',
                        'witness_consistent', 'operator_audit_clean'):
            with self.subTest(missing=missing):
                self.setUp()
                del self.jsonl_row[missing]
                rc, output = self.run_case('F-INJ-07')
                self.assertEqual(rc, 1, output)
                self.assertNotIn('PASS', output)
                self.assert_failure_cleanup(output)
        self.assertEqual(valid['lost_jobs'], 0)

    def test_provider_case_uses_disposable_ci_test_and_propagates_driver_failure(self):
        for driver_rc in (0,4):
            with self.subTest(driver_rc=driver_rc):
                self.setUp()
                self.driver_rc=driver_rc
                self.docker.spec['config']['stdout']=json.dumps(dict(harness_executables={},
                    api_profiles=[dict(profile='google-vertex',endpoint='google_vertex',
                                       models=['gemini-4-argon'],key_file='pi/vertex-key')],
                    harness_tables=[dict(harness='pi')]))
                rc,output=self.run_case('F-INJ-05')
                self.assertEqual(rc,0 if driver_rc==0 else 1,output)
                self.assertEqual('PASS F-INJ-05' in output,driver_rc==0)
                argv,options=self.driver_calls[0]
                self.assertIn('INJ-05',argv)
                inputs=[a for a in self.docker.argv() if a[:1]==['run'] and '-c' in a
                        and a[a.index('-c')+2]=='prepare' and 'PI_SHIM' in a[a.index('-c')+1]]
                self.assertEqual(len(inputs),1)
                self.assertEqual(inputs[0][inputs[0].index('--entrypoint')+2],TEST_IMAGE_ID)
                self.assertEqual((self.docker.live(), self.docker.volumes()), ({}, []))
                if driver_rc:
                    self.assert_failure_cleanup(output)


    def test_target_cases_use_ci_test_own_config_and_propagate_driver_failure(self):
        for case in ('F-INJ-09','F-C7R2'):
            for result in (0,4):
                with self.subTest(case=case,result=result):
                    self.setUp();self.driver_rc=result
                    rc,output=self.run_case(case)
                    self.assertEqual(rc,0 if result==0 else 1,output)
                    self.assertEqual('PASS '+case in output,result==0)
                    argv,options=self.driver_calls[0]
                    self.assertIn('INJ-09',argv)
                    config_path = self.docker.state / 'daemon-config.json'
                    if result:
                        config=json.loads(config_path.read_text())
                        self.assertEqual(config['inherited_env']['THALA_GIT_BIN'],'/claim/m5-inj/git')
                    inputs=[a for a in self.docker.argv() if a[:1]==['run'] and '-c' in a
                            and a[a.index('-c')+2]=='prepare' and a[a.index('-c')+1]==self.helpers.TARGET_SUPPORT]
                    self.assertEqual(len(inputs),1)
                    self.assertEqual(inputs[0][inputs[0].index('--entrypoint')+2],TEST_IMAGE_ID)
                    self.assertEqual((self.docker.live(), self.docker.volumes()), ({}, []))
                    if result:
                        self.assert_failure_cleanup(output)

    def test_target_refusal_container_results_control_fixture_pass(self):
        for case in ('F-C7R3','F-C7R7'):
            for failure in (False,True):
                with self.subTest(case=case,failure=failure):
                    self.setUp()
                    with patch.object(self.module,'_run_target_refusals',
                        side_effect=self.module._Failure('missing refusal') if failure else None) as refusal:
                        rc,output=self.run_case(case)
                    self.assertEqual(rc,1 if failure else 0,output)
                    self.assertEqual('PASS '+case in output,not failure)
                    refusal.assert_called_once()
                    self.assertEqual(refusal.call_args.args[-1],case)
                    self.assertEqual(self.driver_calls,[])
                    self.assertEqual((self.docker.live(), self.docker.volumes()), ({}, []))
                    if failure:
                        self.assert_failure_cleanup(output)


class ProviderCorruptionDriverTests(unittest.TestCase):
    setUp = InjectionDriverTests.setUp
    ok = staticmethod(InjectionDriverTests.ok)
    write_bundle = InjectionDriverTests.write_bundle
    arrange = InjectionDriverTests.arrange
    calls = InjectionDriverTests.calls
    run_driver = InjectionDriverTests.run_driver
    records = InjectionDriverTests.records
    prepare = InjectionDriverTests.prepare
    execute = InjectionDriverTests.execute
    docker_calls = InjectionDriverTests.docker_calls

    def test_provider_fixture_expands_the_real_claude_claim_guard(self):
        provider = self.module._fixture_module('m5_provider_config_test', self.module.PROVIDER_SUPPORT)
        injection = self.module._fixture_module('m5_provider_injection_test', self.module.INJECTION_SUPPORT)
        shim = provider._expand_multi_claim_shim(injection.SHIM)
        self.assertIn("and goal[1] in value['plans'])", shim)
        self.assertNotIn("and goal[1] == value['claim'])", shim)

    def prepare_provider(self):
        self.prepare('INJ-05')
        self.control = self.claim + '-claude'
        self.job.update(persona='builder', agent_harness='pi', agent_model='gemini-4-argon')
        self.peer = dict(self.job, job_id='job-claude', claim_id=self.control,
                         agent_harness='claude', agent_model='claude-haiku-5-5')
        def member(claim, job):
            key = job['job_id'] + '@1'
            return dict(claim=claim, lane='lane-7', target='m5-inject', jobs=[dict(job)],
                        results=[], evidence=[], leases=[],
                        api=[dict(job_id=job['job_id'], attempt=1, profile='google-vertex')]
                            if claim == self.claim else [],
                        logs={key: 'M5 INJ-05 ready ' + key})
        self.before = dict(members=[member(self.claim,self.job), member(self.control,self.peer)])
        self.after = json.loads(json.dumps(self.before))
        main, peer = self.after['members']
        for member in self.after['members']:
            member['closed'] = True
            for job in member['jobs']:
                job.update(state='terminal', terminal_collected=1)
        main['closed'] = False
        main['results'] = [dict(job_id='job-injected', attempt=1, outcome='failed',
            failure_class='executor_config', acceptance='applied', terminal_exit=78)]
        main['logs']['job-injected@1'] += '\nM5 INJ-05 corrupt job-injected@1'
        peer['results'] = [dict(job_id='job-claude', attempt=1, outcome='completed',
            failure_class=None, acceptance='applied', terminal_exit=0)]
        peer['jobs'].append(dict(self.peer, job_id='job-unit', agent_harness='local', agent_model='gate',
                                 state='terminal', terminal_collected=1))
        peer['evidence'] = [dict(claim_id=self.control, origin_job_id='job-unit',
                                origin_attempt=1, accepted=1, verdict='pass', producer_kind='gate', subject_kind='candidate', gate_identity='unit-digest')]
        finalized = json.loads(json.dumps(self.after))
        finalized['members'][0]['closed'] = True
        # Reads made after the successful cancel observe the committed closure.
        # Repeat the final state because the driver polls durable readback.
        self.spec['readback'] = [dict(body=self.before), dict(body=self.after),
                                 dict(body=self.after), dict(body=finalized),
                                 dict(body=finalized)]
        self.spec.update(corrupt={}, **{'release-control': {}})
        self.answers[' '.join(STATUS)] = [ok_json({'claims': []}), ok_json({'claims': [
            claim_view(self.claim,lane='lane-7',running=['job-injected']),
            claim_view(self.control,lane='lane-7',running=['job-claude'])]}),
            ok_json({'claims':[claim_view(self.claim,lane='lane-7'),
                               claim_view(self.control,lane='lane-7',closed=True)]}),
            ok_json({'claims':[claim_view(c,lane='lane-7',closed=True)
                               for c in (self.claim,self.control)],'active_jobs':0})]
        command = ['exec','submit','--file','/etc/thala/m5-inject/'+self.control+'.json','--lane','lane-7']
        self.answers[' '.join(command)] = ok_json({'claim':self.control})
        self.answers['exec cancel '+self.control+' --reason 故障注入 job 收斂已驗證'] = ok_text('cancelled')
        self.answers['exec drain status --json'] = ok_json({'active_jobs':0,'pending_git_operations':0})

    def test_provider_progress_is_proved_by_completed_job_and_accepted_gate(self):
        self.prepare_provider()
        facts = self.module._provider_progress_facts(self.after['members'][1], self.peer)
        self.assertEqual(facts, {'no_failed_results':True, 'builder_completed':True,
                                 'accepted_candidate_gate':True})

    def test_m5_inj05_provider_config_corruption_isolated_to_provider(self):
        self.prepare_provider()
        rc, output = self.execute('INJ-05')
        self.assertEqual(rc,0,output)
        row, = self.records()
        self.assertTrue(row['precondition_met'])
        self.assertIsNotNone(row['converged_unix'])
        self.assertEqual(row['lost_jobs'], 0)
        self.assertTrue(row['witness_consistent'])
        self.assertTrue(row['operator_audit_clean'])
        self.assertEqual(row['exit_gate'], 'pass')
        calls=self.docker_calls()
        operations=[c['argv'][-1] for c in calls[1:]]
        self.assertLess(operations.index('corrupt'),operations.index('release-control'))
        self.assertIn('restore',operations)
        self.assertEqual(operations[-1],'readback')
        self.assertIn(DOCTOR,self.calls())
        for claim in (self.claim,self.control):
            record=json.loads((self.claims_dir/(claim+'.json')).read_text())
            self.assertEqual(record['spec']['goal'],claim)
            self.assertEqual(record['target_branch'],'m5-inject')
            self.assertEqual(record['authorization']['max_concurrent_jobs_global'],2)
        main=json.loads((self.claims_dir/(self.claim+'.json')).read_text())
        self.assertIn({'harness':'pi','model':'gemini-4-argon'},main['authorization']['allowed_agent_models'])
        self.assertEqual(main['authorization']['api_fallback'],'allowed_after_subscriptions')

    def test_provider_classifies_only_cleanup_operations_owned_by_this_run(self):
        self.prepare_provider()
        owned=[]
        def cleanup(_ctl, _argv, command):
            op_id=f'owned-{len(owned)+1}'
            owned.append((op_id,command))
            return 0,self.module.OK_HEADING,'',{op_id}
        with patch.object(self.module,'_cleanup_command',side_effect=cleanup), \
             patch.object(self.module,'_classify_core_cleanup_ops',
                          wraps=self.module._classify_core_cleanup_ops) as classify:
            rc,output=self.execute('INJ-05')
        self.assertEqual(rc,0,output)
        self.assertEqual({op_id for op_id,_ in owned}, classify.call_args.kwargs['owned_ids'])
        self.assertIn('exec drain', {command for _,command in owned})

    def test_provider_rejects_wrong_precondition_and_never_corrupts(self):
        for change in ('profile','claim','model','status','ready','lane','target'):
            with self.subTest(change=change):
                self.setUp(); self.prepare_provider()
                m=self.before['members'][0]
                if change=='profile': m['api'][0]['profile']='anthropic'
                if change=='claim': m['jobs'][0]['claim_id']='other'
                if change=='model': m['jobs'][0]['agent_model']='claude-haiku-5-5'
                if change=='status':
                    # Preserve the initial idle read, then never list either claim.
                    self.answers[' '.join(STATUS)] = [ok_json({'claims':[]})]
                if change=='ready': m['logs'].clear()
                if change=='lane': m['lane']='another-lane'
                if change=='target': m['target']='m5-trial'
                self.module.PRECONDITION_TIMEOUT_S = TIMEOUT_PATH_S
                self.spec['readback']=[dict(body=self.before)]
                rc,output=self.execute('INJ-05')
                self.assertNotEqual(rc,0,output)
                self.assertIn('precondition 未滿足', output)
                self.assertNotIn('corrupt',[c['argv'][-1] for c in self.docker_calls()])
                self.assertEqual(self.records()[0]['injected_unix'],0)

    def test_provider_rejects_cross_claim_or_cross_provider_false_green(self):
        for change in ('classification','acceptance','attempt','control-failed','no-progress',
                       'no-gate','gate-claim','gate-job','marker'):
            with self.subTest(change=change):
                self.setUp(); self.prepare_provider()
                main,peer=self.after['members']
                if change=='classification': main['results'][0]['failure_class']='auth'
                if change=='acceptance': main['results'][0]['acceptance']='history_only'
                if change=='attempt': main['results'][0]['attempt']=2
                if change=='control-failed': peer['results'][0].update(outcome='failed',failure_class='executor_config')
                if change=='no-progress': peer['results'].clear()
                if change=='no-gate': peer['evidence'].clear()
                if change=='gate-claim': peer['evidence'][0]['claim_id']=self.claim
                if change=='gate-job': peer['evidence'][0]['origin_job_id']='other'
                if change=='marker': main['logs'].clear()
                # Never advance through an unmutated finalized copy: every
                # post-injection read must retain the counterexample.
                self.spec['readback'] = [self.spec['readback'][0],
                                         {'body': json.loads(json.dumps(self.after))}]
                self.module.CONVERGENCE_TIMEOUT_S = TIMEOUT_PATH_S
                rc,output=self.execute('INJ-05')
                self.assertEqual(rc,4,output)
                self.assertIn('provider 隔離或 job 收斂未通過', output)
                self.assertNotIn('OK INJ-05',output)
                operations=[c['argv'][-1] for c in self.docker_calls()]
                self.assertIn('restore',operations)
                self.assertEqual(operations[-1],'readback')
                self.assertIn(DOCTOR,self.calls())

    def test_provider_install_and_corruption_errors_fail_closed(self):
        for operation in ('install','corrupt','release-control','restore'):
            with self.subTest(operation=operation):
                self.setUp(); self.prepare_provider()
                self.spec[operation]={'rc':1}
                rc,output=self.execute('INJ-05')
                self.assertEqual(rc,4,output)
                self.assertIn(DOCTOR,self.calls())
                self.assertNotIn('OK INJ-05',output)

    def test_provider_accepts_already_closed_control_and_waits_for_collection(self):
        self.prepare_provider()
        rc,output=self.execute('INJ-05')
        self.assertEqual(rc,0,output)
        self.assertFalse(any(c[:3]==['exec','cancel',self.control] for c in self.calls()))
        row, = self.records()
        self.assertEqual(row['exit_gate'],'pass')
        self.assertTrue(row['operator_audit_clean'])

    def test_provider_finalization_errors_do_not_pass(self):
        for mode in ('cancel','uncollected','drain','exit-gate'):
            with self.subTest(mode=mode):
                self.setUp(); self.prepare_provider()
                if mode=='cancel':
                    self.after['members'][0]['closed']=False
                    self.spec['readback'] = [dict(body=self.before), dict(body=self.after)]
                    self.answers['exec cancel '+self.claim+' --reason 故障注入 job 收斂已驗證']={
                        'rc':3,'stdout':'REFUSED thala 命令拒絕\n'}
                    self.answers[' '.join(STATUS)]=self.answers[' '.join(STATUS)][:3]
                elif mode=='uncollected':
                    self.module.CONVERGENCE_TIMEOUT_S = TIMEOUT_PATH_S
                    self.after['members'][0]['jobs'][0]['terminal_collected']=0
                    self.spec['readback'][-1] = {'body': json.loads(json.dumps(self.after))}
                elif mode=='drain':
                    self.answers['exec drain --reason operator']={'rc':3,'stdout':'REFUSED thala 命令拒絕\n'}
                else:
                    self.module.CONVERGENCE_TIMEOUT_S = TIMEOUT_PATH_S
                    self.answers[' '.join(DOCTOR)]=ok_json({'verdict':{'fail':{'reasons':['residual']}}})
                rc,output=self.execute('INJ-05')
                self.assertEqual(rc,4,output)
                self.assertIn('FAILED INJ-05',output)
                self.assertIn(DOCTOR,self.calls())
                operations=[c['argv'][-1] for c in self.docker_calls()]
                self.assertIn('restore',operations)
                self.assertEqual(operations[-1],'readback')

    def test_provider_refuses_nonfake_release_image_and_other_active_claim(self):
        for mode in ('nonfake','release','cohort'):
            with self.subTest(mode=mode):
                self.setUp(); self.prepare_provider()
                if mode=='nonfake':
                    rc,output=self.run_driver(['--mode','fault','--scenario','INJ-05'])
                else:
                    if mode=='release':
                        self.spec['inspect']['body'][0]['Config']['Labels']['thala.flavor']='ci-release'
                    else:
                        self.answers[' '.join(STATUS)]=ok_json({'claims':[claim_view('cohort')]})
                    rc,output=self.execute('INJ-05')
                    self.assertNotIn('install',[c['argv'][-1] for c in self.docker_calls()])
                self.assertEqual(rc,4,output)
                self.assertFalse(any(c[:2]==['exec','submit'] for c in self.calls()))



class ProviderCorruptionSupportTests(unittest.TestCase):
    def setUp(self):
        temporary=tempfile.TemporaryDirectory()
        self.addCleanup(temporary.cleanup)
        self.root=Path(temporary.name)
        spec=importlib.util.spec_from_file_location('provider_driver',DRIVER)
        self.driver=importlib.util.module_from_spec(spec); spec.loader.exec_module(self.driver)
        self.support=self.driver._fixture_module('provider_material',self.driver.INJECTION_SUPPORT)
        self.fixture=self.driver._fixture_module('provider_fixture',self.driver.PROVIDER_SUPPORT)
        self.base=self.root/'inputs'; self.base.mkdir()
        self.config=self.root/'config.json'
        self.homes=self.root/'homes'; self.homes.mkdir()
        self.config.write_text(json.dumps(dict(harness_executables={
            'claude':str(self.base/'claude'),'pi':str(self.base/'pi')},
            paths={'job_home_root':str(self.homes)})))
        for name in ('claude','pi'):
            (self.base/name).write_text('original '+name)
            (self.base/name).chmod(0o755)
        self.support.ROOT=self.fixture.ROOT=self.base
        self.support.CONFIG=self.fixture.CONFIG=self.config
        self.claim='inject-inj-05-offline'; self.control=self.claim+'-claude'
        self.value=dict(claim=self.claim,control=self.control,scenario='INJ-05',
                        pi_model='gemini-4-argon', pi_profile=dict(profile='google-vertex',endpoint='google_vertex',models=['gemini-4-argon'],key_file='pi/vertex-key'),
                        plan=self.driver._injection_plan(self.claim),
                        plans={c:self.driver._injection_plan(c) for c in (self.claim,self.control)},
                        probe='raise SystemExit(0)\n',
                        wrapper_source=DRIVER.resolve().parents[1].joinpath('harness/pi-wrapper.sh').read_text())
        self.material_patch=patch.object(self.fixture,'material',return_value=vars(self.support))
        self.material_patch.start(); self.addCleanup(self.material_patch.stop)

    def test_provider_shims_install_restore_and_exclusive_lock(self):
        self.fixture.install(self.value)
        for name in ('claude','pi'):
            compile((self.base/name).read_text(),str(self.base/name),'exec')
        scenario=json.loads((self.base/'INJ-05'/self.claim/'scenario.json').read_text())
        self.assertEqual(set(scenario['plans']),{self.claim,self.control})
        with self.assertRaises((AssertionError,FileExistsError)):
            self.fixture.install(self.value)
        self.fixture.restore(self.value)
        self.assertFalse((self.base/'active').exists())
        for name in ('claude','pi'):
            self.assertEqual((self.base/name).read_text(),'original '+name)

    def test_provider_real_wp9_validator_rejects_only_corrupted_job_key(self):
        self.check_native_provider_corruption()

    def test_f_f10_anthropic_real_validator_rejects_only_corrupted_job_config(self):
        self.value.update(pi_model='claude-haiku-5-5', pi_profile=dict(profile='anthropic',endpoint='anthropic',models=['claude-haiku-5-5','claude-sonnet-5-5'],key_file='pi/key'))
        self.check_native_provider_corruption()

    def check_native_provider_corruption(self):
        model=self.value['pi_model']
        profile=self.value['pi_profile']
        provider=profile['endpoint'].replace('_','-')
        self.fixture.install(self.value)
        self.addCleanup(self.fixture.restore,self.value)
        directory=self.base/'INJ-05'/self.claim
        # A native fake endpoint, no network or paid executable. Keep WP9's
        # validator intact except its final endpoint, exactly as in its fixture.
        fake=self.root/'fake-pi'
        fake.write_text('''#!/usr/bin/env python3
import json, os, sys
from pathlib import Path
p=Path(os.environ['HOME'])/'payload.json'
p.write_text(json.dumps({'observed_agent_model':{},'used_skills':[]}))
print(json.dumps({'type':'message_end','message':{'role':'assistant','model':'gemini-4-argon'}}),flush=True)
''')
        fake.write_text(fake.read_text().replace('gemini-4-argon',model))
        fake.chmod(0o755)
        for path in (self.base/'pi',directory/'pi-validate'):
            path.chmod(0o755)
            path.write_text(path.read_text().replace('/opt/harness/bin/pi',str(fake)))
        home=self.homes/'pi-job@1'; (home/'pi').mkdir(parents=True)
        key=home/profile['key_file']; key.write_text('fixture-provider-key-00000001' if provider=='anthropic' else '{"type":"service_account"}'); key.chmod(0o600)
        source=self.root/'source-key'; source.write_bytes(key.read_bytes())
        other=self.homes/'other@1'; (other/'pi').mkdir(parents=True)
        (other/profile['key_file']).write_bytes(key.read_bytes())
        env=dict(PATH=os.defpath,HOME=str(home),THALA_JOB='pi-job@1',
                 GOOGLE_CLOUD_PROJECT='m5-fake',GOOGLE_CLOUD_LOCATION='global')
        args=[str(self.base/'pi'),'--mode','json','--provider',provider,'--model',model]
        prompt='# Goal\n'+self.claim+'\n# Stage\npersona: builder\nstage: build\n'
        process=subprocess.Popen(args,env=env,stdin=subprocess.PIPE,stdout=subprocess.PIPE,
                                 stderr=subprocess.PIPE,text=True)
        def stop():
            if process.poll() is None:
                process.kill()
            process.communicate(timeout=5)
        self.addCleanup(stop)
        process.stdin.write(prompt); process.stdin.close(); process.stdin=None
        # Wait on the read-only readiness log rather than arbitrary sleep.
        import select
        ready=False
        deadline=time.monotonic()+5
        prefix=[]
        # TextIO may buffer later lines; use fd readiness and raw bytes.
        while time.monotonic()<deadline:
            if select.select([process.stdout],[],[],.1)[0]:
                line=os.read(process.stdout.fileno(),8192).decode()
                prefix.append(line)
                if 'M5 INJ-05 ready pi-job@1' in ''.join(prefix):
                    ready=True; break
        self.assertTrue(ready,''.join(prefix))
        value=dict(self.value,job='pi-job@1')
        own=dict(jobs=[dict(job_id='pi-job',attempt=1,state='launched',persona='builder',
                           agent_harness='pi',agent_model=model)],
                 api=[dict(job_id='pi-job',attempt=1,profile=profile['profile'])])
        with patch.object(self.fixture,'readback',return_value={'members':[own]}):
            self.fixture.corrupt(value)
        stdout,stderr=process.communicate(timeout=5)
        self.assertEqual(process.returncode,78,stderr)
        self.assertIn('config invalid',stderr)
        self.assertIn('M5 INJ-05 corrupt pi-job@1',stdout)
        if provider == 'anthropic':
            self.assertEqual(key.read_bytes(),source.read_bytes())
            self.assertEqual((home / 'pi/workspace-id').read_text(),'invalid workspace id')
        else:
            self.assertEqual(key.read_text(),'invalid key with spaces')
        self.assertEqual(source.read_bytes(),(other/profile['key_file']).read_bytes())
        if provider != 'anthropic':
            self.assertNotEqual(source.read_bytes(),key.read_bytes())
        self.assertNotIn('observed_agent_model',json.loads((home/'payload.json').read_text()))
        # A different claim/provider is delegated without waiting or corruption.
        for changed,argv in [(prompt.replace(self.claim,self.control),args),
                             (prompt,[a.replace(provider,'google-vertex' if provider=='anthropic' else 'anthropic') for a in args])]:
            delegated=subprocess.run(argv,input=changed,env=env,text=True,capture_output=True,timeout=5)
            self.assertEqual(delegated.returncode,0,delegated.stderr)
            self.assertNotIn('M5 INJ-05',delegated.stdout)

    def test_provider_config_requires_wp9_and_keeps_owner_tiers(self):
        config=dict(harness_executables={},harness_tables=[{'harness':'pi','dispatch_enabled':False}],
                    capability_tiers={'revision':'m5-owner-63'}, api_budget_limits={'google-vertex':23456},
                    reviewer_tier_rule='reviewer_above_builder',
                    api_profiles=[dict(profile='google-vertex',endpoint='google_vertex',
                                       models=['gemini-4-argon'],key_file='pi/vertex-key')])
        with patch.object(self.driver, '_fi_model', return_value='gemini-4-argon'):
            self.driver._provider_config(config)
        self.assertTrue(config['harness_tables'][0]['dispatch_enabled'])
        self.assertEqual(config['capability_tiers'],{'revision':'m5-owner-63'})
        self.assertEqual(config['reviewer_tier_rule'],'reviewer_above_builder')
        self.assertEqual(config['api_budget_limits'],{'google-vertex':23456})
        config['api_profiles'][0]['key_file']='unexpected/key'
        with patch.object(self.driver, '_fi_model', return_value='gemini-4-argon'), self.assertRaises(self.driver._Failure):
            self.driver._fi_profile(config)



# Transport for the real thala-ctl: freeze status is canned, Git is a temporary repo.
TARGET_FAKE_DOCKER = '''#!@PYTHON@ -ISB
import json, subprocess, sys
from pathlib import Path
a=sys.argv[1:]
with Path(@LOG@).open('a') as f:f.write(json.dumps(a)+'\\n')
if a[:4]!=['exec','--user','thala-core',@CONTAINER@]:sys.exit(98)
if a[4:6]==['sh','-c']:
 if 'exec thala trial freeze status' in a[6]:
  print('active=true inject_branch=m5-inject trial_branch=m5-trial');sys.exit(0)
 sys.exit(1) # no ops receipt capability: real hook defers, still logs
if a[4:6]==['sh','-lc']:
 command=a[6].replace('/git/repo',@REPO@)
 r=subprocess.run(['sh','-c',command],capture_output=True)
elif a[4:6]==['/usr/bin/git','-C']:
 r=subprocess.run(['/usr/bin/git','-C',@REPO@,*a[7:]],capture_output=True)
else:sys.exit(97)
sys.stdout.buffer.write(r.stdout);sys.stderr.buffer.write(r.stderr);sys.exit(r.returncode)
'''


def target_transport(root, container):
    '''Real temporary Git behind fake Docker; callers run the real thala-ctl on it.'''
    repo=root/'repo';repo.mkdir(parents=True)
    home=root/'home';home.mkdir()
    bin_dir=root/'bin';bin_dir.mkdir()
    env=dict(PATH=str(bin_dir)+os.pathsep+os.defpath,HOME=str(home),
        THALA_CONTAINER=container,TMPDIR=str(root),
        GIT_CONFIG_NOSYSTEM='1',GIT_CONFIG_GLOBAL='/dev/null')
    def git(*args,stdin=None):
        return subprocess.run(['git','-C',str(repo),*args],input=stdin,env=env,
            text=True,capture_output=True,check=True).stdout.strip()
    git('init','-q','-b','main');git('config','user.name','Fixture');git('config','user.email','fixture@example.invalid')
    (repo/'file').write_text('base');git('add','file');git('commit','-qm','base')
    base=git('rev-parse','HEAD');git('branch','m5-trial');git('branch','m5-inject')
    calls=root/'docker-calls.jsonl'
    fake=bin_dir/'docker'
    fake.write_text(TARGET_FAKE_DOCKER.replace('@PYTHON@',sys.executable).replace('@REPO@',repr(str(repo)))
                    .replace('@LOG@',repr(str(calls))).replace('@CONTAINER@',repr(container)))
    fake.chmod(0o700)
    return SimpleNamespace(repo=repo,home=home,bin=bin_dir,env=env,git=git,base=base,calls=calls,fake=fake)


class TargetMovementTests(unittest.TestCase):
    setUp = TrialDriverTests.setUp
    ok = staticmethod(TrialDriverTests.ok)
    write_bundle = TrialDriverTests.write_bundle
    arrange = TrialDriverTests.arrange
    calls = TrialDriverTests.calls
    run_driver = TrialDriverTests.run_driver
    records = TrialDriverTests.records
    execute = InjectionDriverTests.execute
    docker_calls = InjectionDriverTests.docker_calls

    def prepare(self):
        InjectionDriverTests.prepare(self, 'INJ-09')
        # Only advance-target is real: this fake hands it to the real thala-ctl and ops
        # hook, so the driver parses that script's own output, not a canned answer.
        self.target = target_transport(self.root/'target', 'ci-injection')
        tree = self.target.git('rev-parse', 'HEAD^{tree}')
        self.old = self.target.git('commit-tree', tree, '-p', self.target.base, stdin='gate material')
        self.move = self.target.git('commit-tree', tree, '-p', self.old, stdin='target movement')
        self.merged = 'c'*40
        self.ctl.write_text(self.ctl.read_text().replace("key = ' '.join(argv)", f"""if argv[0]=='advance-target':
 os.execve({str(THALA_CTL)!r},[{str(THALA_CTL)!r},*argv],dict(os.environ,**{self.target.env!r}))
key = ' '.join(argv)"""))
        op = dict(operation_id='merge-1', claim_id=self.claim, kind='merge',
                  target_branch='m5-inject', expected_target_commit=self.old,
                  ship_candidate_id='ship-1', result_kind=None, requested_seq=40)
        ship = dict(ship_candidate_id='ship-1', claim_id=self.claim, source_candidate_id='source-1',
                    expected_target_commit=self.old, created_seq=30, result_tree='d'*40)
        approval = dict(decision_id='approval-1', claim_id=self.claim, kind='final_approval', created_seq=35)
        self.ready = dict(jobs=[dict(job_id='build-1',attempt=1,claim_id=self.claim,state='terminal',terminal_collected=1)],
            results=[], evidence=[], questions=[],
            git_operations=[op], ships=[ship], approvals=[approval], candidates=[],
            intents=[dict(operation_id='merge-1',expected_old=self.old,planned_commit='e'*40)],
            cas={'operation':'merge-1'}, target=self.old, trial=self.old, main=self.old, closure=None)
        self.final = json.loads(json.dumps(self.ready))
        self.final['git_operations'][0].update(result_kind='failed', completed_seq=45,
            failure_json=json.dumps({'expected_target_mismatch':{'actual':self.move}}))
        self.final['git_operations'] += [dict(operation_id='resync-1',claim_id=self.claim,kind='resync',
            expected_target_commit=self.move,result_kind='succeeded',completed_seq=50,
            result_candidate_id='source-2'), dict(op,operation_id='merge-2',expected_target_commit=self.move,
            ship_candidate_id='ship-2',result_kind='succeeded',receipt_commit=self.merged,
            receipt_tree='f'*40,receipt_strategy='merge_commit',requested_seq=75)]
        self.final['ships'].append(dict(ship,ship_candidate_id='ship-2',source_candidate_id='source-2',
            expected_target_commit=self.move,result_tree='f'*40,created_seq=60))
        self.final['candidates'] = [dict(candidate_id='source-1',claim_id=self.claim,work_diff_id='diff'),
            dict(candidate_id='source-2',claim_id=self.claim,work_diff_id='diff',base_commit=self.move,
                 accepted_seq=50,lineage_json=json.dumps({'origin':{'kind':'resync','data':{'from':'source-1','new_base':self.move}}}))]
        job = dict(job_id='verify-2',attempt=1,claim_id=self.claim,state='terminal',terminal_collected=1)
        self.final.update(closure='done',target=self.merged,target_marker='M5 target movement',parents=[self.move,'9'*40],jobs=self.final['jobs']+[job],
            results=[dict(job_id='verify-2',attempt=1,acceptance='applied',outcome='completed')],
            evidence=[dict(claim_id=self.claim,subject_kind='ship_candidate',subject_id='ship-2',
                origin_job_id='verify-2',origin_attempt=1,accepted=1,verdict='pass',producer_kind='gate',
                gate_identity=__import__('hashlib').sha256(b'["integration",1]').hexdigest(),created_seq=70)])
        self.spec.update(install={},release={},restore={},seed={'body':dict(old=self.target.base,commit=self.old)},
                         readback=[{'body':dict(self.ready,target='0'*40)},{'body':self.ready},{'body':self.final}],
                         commits={'body':dict(commit=self.move,old=self.old)})
        view=claim_view(self.claim,lane='lane-7')
        self.answers[' '.join(STATUS)] = [ok_json({'claims':[]}),ok_json({'claims':[view]}),
            ok_json({'claims':[dict(view,closed=False,view_stale=True)]})]
        self.answers['exec drain status --json'] = ok_json(
            {'active_jobs':0,'pending_git_operations':0})

    def test_m5_inj09_target_moves_after_approval_resync_rebind(self):
        self.prepare()
        rc,output=self.execute('INJ-09')
        self.assertEqual(rc,0,output)
        row,=self.records()
        self.assertTrue(row['precondition_met'])
        self.assertIsNotNone(row['converged_unix'])
        self.assertEqual(row['lost_jobs'], 0)
        self.assertTrue(row['witness_consistent'])
        self.assertTrue(row['operator_audit_clean'])
        self.assertEqual(row['exit_gate'], 'pass')
        calls=self.calls()
        self.assertIn(['advance-target','--repo','/git/repo','--branch','m5-inject','--commit',self.move],calls)
        submitted=json.loads((self.claims_dir/(self.claim+'.json')).read_text())
        self.assertIn('resync',submitted['authorization']['allowed_git_operations'])
        self.assertEqual(submitted['target_branch'],'m5-inject')
        self.assertFalse(any('push' in call for call in calls))
        self.assertEqual(self.target.git('rev-parse','refs/heads/m5-inject'),self.move)
        self.assertEqual(self.target.git('rev-parse','refs/heads/m5-trial'),self.target.base)
        rows=[json.loads(l) for l in (self.host_root/'audit/ops.jsonl').read_text().splitlines()]
        self.assertEqual([r['declared_purpose'] for r in rows],['c7_injection']*2)

    def test_c7_b_container_advance_target_after_approval_rebinds(self):
        self.prepare()
        self.assertTrue(self.module._target_converged(self.claim,self.ready,self.final,self.move))
        mutations=[lambda d:d.update(trial=self.move),lambda d:d.update(main=self.move),
            lambda d:d.update(parents=[self.old,'9'*40]),
            lambda d:d['git_operations'][0].update(failure_json='{}'),
            lambda d:d['git_operations'][1].update(result_kind='failed'),
            lambda d:d['git_operations'][2].update(expected_target_commit=self.old),
            lambda d:d['git_operations'][2].update(receipt_commit='7'*40),
            lambda d:d['ships'][1].update(expected_target_commit=self.old),
            lambda d:d['evidence'][0].update(subject_id='ship-1'),
            lambda d:d['evidence'][0].update(origin_job_id='another-claim-job'),
            lambda d:d['evidence'][0].update(created_seq=39),
            lambda d:d['candidates'][1].update(lineage_json=json.dumps({'origin':{'kind':'resync','from':'source-1','new_base':self.move}})),
            lambda d:d['candidates'][1].update(lineage_json=json.dumps({'origin':{'kind':'resync','data':{'from':'wrong-source','new_base':self.move}}})),
            lambda d:d['approvals'].append(dict(d['approvals'][0],decision_id='renewed')),
            lambda d:d['jobs'].pop(0)]
        for change in mutations:
            with self.subTest(change=change):
                data=json.loads(json.dumps(self.final));change(data)
                self.assertFalse(self.module._target_converged(self.claim,self.ready,data,self.move))

    def test_target_close_uses_durable_jobs_and_drain_when_status_view_is_stale(self):
        self.prepare()
        drain={'active_jobs':0,'pending_git_operations':0}
        self.assertTrue(self.module._target_closed_and_collected(self.final,drain))
        self.assertFalse(self.module._target_closed_and_collected(
            dict(self.final,closure=None),drain))
        uncollected=json.loads(json.dumps(self.final));uncollected['jobs'][0]['terminal_collected']=0
        self.assertFalse(self.module._target_closed_and_collected(uncollected,drain))
        self.assertFalse(self.module._target_closed_and_collected(self.final,
            {'active_jobs':1,'pending_git_operations':0}))
        self.assertFalse(self.module._target_closed_and_collected(self.final,
            {'active_jobs':0,'pending_git_operations':1}))

    def test_target_precondition_or_convergence_failure_never_counts_as_pass(self):
        for phase in ('precondition','convergence','advance','seed'):
            with self.subTest(phase=phase):
                self.setUp();self.prepare()
                if phase=='precondition':
                    self.module.PRECONDITION_TIMEOUT_S = TIMEOUT_PATH_S
                    self.ready['approvals']=[];self.spec['readback']=[{'body':self.ready}]
                if phase=='convergence':
                    self.module.CONVERGENCE_TIMEOUT_S = TIMEOUT_PATH_S
                    self.final['target']=self.old
                # A commit absent from the temporary repo is a real script refusal.
                if phase in ('advance','seed'): self.spec['commits' if phase=='advance' else 'seed']['body']['commit']='d'*40
                rc,output=self.execute('INJ-09')
                self.assertNotEqual(rc,0,output)
                self.assertIsNone(self.records()[0]['converged_unix'])
                if phase=='precondition':
                    self.assertFalse(self.records()[0]['precondition_met'])
                    self.assertFalse(any(c[0]=='advance-target' and c[-1]==self.move for c in self.calls()))
                if phase=='advance': self.assertIn('INJ-09 advance-target 失敗',output)
                if phase=='seed':
                    self.assertIn('INJ-09 gate 素材未準備',output)
                    self.assertNotIn(submit('INJ-09'),self.calls())

    def test_target_without_a_job_to_watch_is_not_injected(self):
        self.prepare()
        self.ready['jobs']=[]
        self.module.PRECONDITION_TIMEOUT_S = TIMEOUT_PATH_S
        self.spec['readback']=[{'body':self.ready}]
        rc,output=self.execute('INJ-09')
        self.assertEqual(rc,3,output)
        self.assertIn('precondition 未滿足', output)
        self.assertFalse(self.records()[0]['precondition_met'])
        self.assertFalse(any(c[0]=='advance-target' and c[-1]==self.move for c in self.calls()))


class TargetAdvanceTests(unittest.TestCase):
    """Real thala-ctl/ops and real temporary Git, with fake Docker transport."""
    def setUp(self):
        temporary=tempfile.TemporaryDirectory();self.addCleanup(temporary.cleanup)
        self.root=Path(temporary.name)
        spec=importlib.util.spec_from_file_location('target_helpers',FAULT_GATE)
        self.helpers=importlib.util.module_from_spec(spec);spec.loader.exec_module(self.helpers)
        self.host=self.root/'host';self.host.mkdir()
        target=target_transport(self.root,'ci-own')
        self.repo,self.home,self.bin,self.git=target.repo,target.home,target.bin,target.git
        self.calls,self.fake,self.old=target.calls,target.fake,target.base
        self.env=dict(target.env,THALA_HOST_ROOT=str(self.host))
        tree=self.git('rev-parse','HEAD^{tree}')
        self.commit=self.git('commit-tree',tree,'-p',self.old,stdin='fixture movement')
        self.race=self.git('commit-tree',tree,'-p',self.old,stdin='concurrent movement')

    def advance(self,branch,*,race=False):
        with patch.dict(os.environ,self.env,clear=True):
            return self.helpers.target_advance(str(self.helpers.THALA_CTL),'ci-own',self.host,
                self.commit,branch=branch,race=dict(old=self.old,race=self.race) if race else None)

    def test_c7_b_advance_target_refuses_stale_old_value(self):
        result=self.advance('m5-inject',race=True)
        self.assertEqual(result.returncode,3,result.stdout+result.stderr)
        self.assertIn('REFUSED advance-target',result.stdout)
        self.assertEqual(self.git('rev-parse','m5-inject'),self.race)
        self.assertEqual(self.git('rev-parse','m5-trial'),self.old)
        calls=[json.loads(l) for l in self.calls.read_text().splitlines()]
        cas=[a for a in calls if a[4:6]==['sh','-lc'] and ' update-ref ' in a[6]]
        self.assertEqual(len(cas),1)
        self.assertTrue(cas[0][6].endswith(self.old))
        rows=[json.loads(l) for l in (self.host/'audit/ops.jsonl').read_text().splitlines()]
        self.assertEqual(len(rows),1)
        self.assertEqual(rows[0]['declared_purpose'],'c7_injection')

    def test_c7_advance_target_refuses_trial_branch(self):
        for branch in ('m5-trial','main'):
            result=self.advance(branch)
            self.assertEqual(result.returncode,3,result.stdout+result.stderr)
            self.assertIn('REFUSED advance-target',result.stdout)
            for ref in ('m5-inject','m5-trial','main'):
                self.assertEqual(self.git('rev-parse',ref),self.old)
        rows=[json.loads(l) for l in (self.host/'audit/ops.jsonl').read_text().splitlines()]
        self.assertEqual(len(rows),2)
        self.assertTrue(all(r['declared_purpose']=='c7_injection' for r in rows))
        calls=[json.loads(l) for l in self.calls.read_text().splitlines()]
        self.assertFalse(any(a[4:6]==['sh','-lc'] and 'update-ref' in a[6] for a in calls))

    def test_advance_success_and_missing_ops_or_unfired_race_fail_closed(self):
        result=self.advance('m5-inject')
        self.assertEqual(result.returncode,0,result.stdout+result.stderr)
        self.assertEqual(self.git('rev-parse','m5-inject'),self.commit)
        self.assertEqual(self.git('rev-parse','m5-trial'),self.old)
        # If the race wrapper delegates but never observes the precise read,
        # its marker is absent and refusal alone cannot become a fixture pass.
        self.git('update-ref','refs/heads/m5-inject',self.old,self.commit)
        source=self.fake.read_text()
        self.fake.write_text(source.replace("print('active=true inject_branch=m5-inject trial_branch=m5-trial');sys.exit(0)","sys.exit(1)"))
        with self.assertRaisesRegex(self.helpers._Failure,'race 未執行'):
            self.advance('m5-inject',race=True)

    def driver(self):
        spec=importlib.util.spec_from_file_location('target_driver',DRIVER)
        module=importlib.util.module_from_spec(spec);spec.loader.exec_module(module)
        return module

    def run_refusals(self,driver,case):
        '''Unpatched _run_target_refusals: only the in-container support is replaced.'''
        def call(container,operation,value):
            self.assertEqual((container,value['claim']),('ci-own','inject-inj-09-refusal'))
            tips={key:self.git('rev-parse','refs/heads/'+branch) for key,branch in
                  (('target','m5-inject'),('trial','m5-trial'),('main','main'))}
            return tips if operation=='readback' else dict(old=tips['target'],commit=self.commit,race=self.race)
        run=SimpleNamespace(name='ci-own',host_root=self.host)
        with patch.dict(os.environ,self.env,clear=True),patch.object(driver,'_load_bundle'), \
                patch.object(driver,'_ci_test_container'),patch.object(driver,'_ensure_freeze'), \
                patch.object(self.helpers,'_target_call',call):
            driver._run_target_refusals(self.helpers,run,case)

    def test_driver_accepts_only_the_scripts_own_success_first_line(self):
        driver=self.driver()
        result=self.advance('m5-inject')
        self.assertEqual(result.stdout.splitlines()[0],
                         f'OK advance-target branch=m5-inject old={self.old} new={self.commit}')
        self.assertTrue(driver._advance_moved(result,self.old,self.commit))
        self.assertFalse(driver._advance_moved(result,self.commit,self.commit))
        self.assertFalse(driver._advance_moved(result,self.old,self.race))
        for rc,stdout in ((3,result.stdout),(0,'OK thala 命令完成\n  '+result.stdout),(0,'')):
            with self.subTest(rc=rc,stdout=stdout):
                other=subprocess.CompletedProcess([],rc,stdout=stdout)
                self.assertFalse(driver._advance_moved(other,self.old,self.commit))

    def test_refusal_fixtures_pass_on_real_refusal_output(self):
        for case,target in (('F-C7R3','race'),('F-C7R7','old')):
            with self.subTest(case=case):
                self.setUp()
                self.run_refusals(self.driver(),case)
                self.assertEqual(self.git('rev-parse','m5-inject'),getattr(self,target))
                self.assertEqual(self.git('rev-parse','m5-trial'),self.old)
                self.assertEqual(self.git('rev-parse','main'),self.old)

    def test_refusal_fixture_rejects_a_refusal_for_another_reason(self):
        driver=self.driver()
        self.fake.write_text(self.fake.read_text().replace(
            "print('active=true inject_branch=m5-inject trial_branch=m5-trial');sys.exit(0)","sys.exit(1)"))
        with self.assertRaisesRegex(driver._Failure,'未拒絕'):
            self.run_refusals(driver,'F-C7R7')


class TargetMaterialTests(unittest.TestCase):
    setUp=TargetAdvanceTests.setUp

    def namespace(self):
        n={'__name__':'target_material'}
        exec(compile(self.helpers.TARGET_SUPPORT,'m5-target','exec'),n)
        n.update(ROOT=self.root/'m5-inj',REPO=self.repo,DB=str(self.root/'state.db'),CORE_ARGS={})
        n['ROOT'].mkdir(exist_ok=True)
        return n

    def test_seed_and_injection_commits_never_move_refs_or_use_working_index(self):
        n=self.namespace()
        gates=self.repo/'.thala/gates';gates.mkdir(parents=True)
        # Test the production preparation transform without root or credentials.
        unit=dict(id='unit',evidence_surfaces=['work_diff','spec'],revision=1,ship_required=False,
                  implementation_paths=[])
        def prepare(v):
            (gates/'unit.json').write_text(json.dumps(unit))
        fake=dict(GIT_SHIM="while True:\n pass",prepare=prepare)
        n['material']=lambda v:fake
        with patch.object(os,'chown'):
            n['prepare']({})
        self.assertIn("while not (Path(value['directory']) / 'release').is_file():",fake['GIT_SHIM'])
        gate=json.loads((gates/'integration.json').read_text())
        self.assertTrue(gate['ship_required'])
        self.assertEqual(gate['implementation_paths'],['m5_gate.py'])
        self.assertIn('base',json.loads((gates/'unit.json').read_text())['evidence_surfaces'])
        index=(self.repo/'.git/index').read_bytes()
        with patch.dict(os.environ,self.env,clear=True):
            seed=n['seed']({})
            commit=n['commits']({'claim':'own'})
        self.assertEqual(seed['old'],self.old)
        for ref in ('m5-inject','m5-trial','main'):
            self.assertEqual(self.git('rev-parse',ref),self.old)
        self.assertEqual((self.repo/'.git/index').read_bytes(),index)
        self.assertEqual(self.git('show',commit['commit']+':m5_target_moved.txt'),'M5 target movement')
        self.assertEqual(self.git('show','-s','--format=%P',commit['commit']),self.old)
        self.assertNotEqual(commit['commit'],commit['race'])
        self.assertIn('base',json.loads(self.git('show',seed['commit']+':.thala/gates/unit.json'))['evidence_surfaces'])
        # The actual gate imports a module from its candidate, and leaves that
        # package loaded for WorktreeExec's #1302 report.
        work=self.root/'candidate';work.mkdir()
        (work/'m5_gate.py').write_text(self.git('show',seed['commit']+':m5_gate.py'))
        spec=importlib.util.spec_from_file_location('target_driver',DRIVER)
        driver=importlib.util.module_from_spec(spec);spec.loader.exec_module(driver)
        value=driver._target_value('own')
        (work/'m5_inj_candidate.py').write_text(value['probe'])
        result=subprocess.run([sys.executable,'-I','-c',
            'import sys,runpy;sys.path.insert(0,sys.argv[1]);runpy.run_path(sys.argv[1]+"/m5_gate.py");assert "m5_inj_candidate" in sys.modules',str(work)],
            env=self.env,text=True,capture_output=True,check=False)
        self.assertEqual(result.returncode,0,result.stderr)

    def test_first_merge_waits_for_movement_then_rebuilt_merge_runs_in_same_instance(self):
        n=self.namespace()
        spec=importlib.util.spec_from_file_location('target_recovery',CLAIM_TEMPLATE.with_name('recovery.py'))
        recovery=importlib.util.module_from_spec(spec);spec.loader.exec_module(recovery)
        gates=self.repo/'.thala/gates';gates.mkdir(parents=True)
        def prepare(v):
            (gates/'unit.json').write_text(json.dumps(dict(id='unit',revision=1,
                evidence_surfaces=['work_diff','spec'],implementation_paths=[])))
        fake=dict(GIT_SHIM=recovery.GIT_SHIM,prepare=prepare)
        n['material']=lambda v:fake
        with patch.object(os,'chown'):
            n['prepare']({})
        directory=self.root/'merge';directory.mkdir()
        control=self.root/'merge-control.json'
        control.write_text(json.dumps(dict(claim='own',directory=str(directory))))
        instance=self.root/'instance';instance.write_text('instance-1')
        with sqlite3.connect(n['DB']) as db:
            db.executescript("CREATE TABLE merge_intents(operation_id,planned_commit,expected_old);"
                "CREATE TABLE git_operations(operation_id,claim_id,kind,target_branch,result_kind);"
                "INSERT INTO merge_intents VALUES ('first','new','old');"
                "INSERT INTO git_operations VALUES ('first','own','merge','m5-inject',NULL);")
        real=self.root/'real-git';real.write_text('#!/bin/sh\nexit 0\n');real.chmod(0o700)
        source=fake['GIT_SHIM'].replace('/usr/bin/python3',sys.executable).replace('/usr/bin/git',str(real))
        for old,new in [('/claim/m5-inj/merge-control.json',str(control)),('/git/repo',str(self.repo)),
                        ('/state/state.db',n['DB']),('/run/thala/instance-id',str(instance))]:
            source=source.replace(old,new)
        shim=self.root/'git-shim';shim.write_text(source);shim.chmod(0o700)
        argv=[str(shim),'update-ref','--no-deref','refs/heads/m5-inject','new','old']
        first=subprocess.Popen(argv,cwd=self.repo,env=self.env,stdout=subprocess.PIPE,stderr=subprocess.PIPE)
        try:
            deadline=time.monotonic()+3
            while not (directory/'cas-ready.json').exists():
                self.assertIsNone(first.poll());self.assertLess(time.monotonic(),deadline);time.sleep(.01)
            self.assertIsNone(first.poll())
            (directory/'release').touch()
            _,stderr=first.communicate(timeout=3)
            self.assertEqual(first.returncode,0,stderr)
            with sqlite3.connect(n['DB']) as db:
                db.execute("UPDATE git_operations SET result_kind='failed'")
                db.execute("INSERT INTO git_operations VALUES ('second','own','merge','m5-inject',NULL)")
                db.execute("INSERT INTO merge_intents VALUES ('second','rebuilt','moved')")
            second=subprocess.run([*argv[:-2],'rebuilt','moved'],cwd=self.repo,env=self.env,capture_output=True,timeout=3)
            self.assertEqual(second.returncode,0,second.stderr)
            self.assertEqual(json.loads((directory/'cas-ready.json').read_text())['operation'],'first')
        finally:
            if first.poll() is None:
                first.kill();first.communicate(timeout=3)

    def test_readback_is_claim_scoped_read_only_and_detects_target_tree(self):
        n=self.namespace()
        db=sqlite3.connect(n['DB'])
        # Match the referenced DDL column names; exercise every SELECT, including
        # the job_results join and an absent derived view before submit.
        for table in ('jobs','evidence','ship_candidates','candidates','decisions'):
            db.execute('CREATE TABLE '+table+' (claim_id TEXT, created_seq INTEGER, kind TEXT, job_id TEXT, attempt INTEGER)')
            db.execute('INSERT INTO '+table+' VALUES (?,?,?,?,?)',('own',1,'final_approval','job-own',1))
            db.execute('INSERT INTO '+table+' VALUES (?,?,?,?,?)',('other',2,'final_approval','job-other',1))
        db.executescript('''CREATE TABLE job_results (job_id TEXT,attempt INTEGER);
            INSERT INTO job_results VALUES ('job-own',1),('job-other',1);
            CREATE TABLE git_operations (claim_id TEXT,operation_id TEXT,requested_seq INTEGER);
            INSERT INTO git_operations VALUES ('own','merge-own',1),('other','merge-other',2);
            CREATE TABLE merge_intents (operation_id TEXT,created_seq INTEGER);
            INSERT INTO merge_intents VALUES ('merge-own',1),('merge-other',2);
            CREATE TABLE derived_views (claim_id TEXT,view_json TEXT);
            CREATE TABLE claims (claim_id TEXT,closure_kind TEXT);
            INSERT INTO claims VALUES ('own','done');''')
        db.commit();db.close()
        before=Path(n['DB']).read_bytes()
        with patch.dict(os.environ,self.env,clear=True):
            data=n['readback']({'claim':'own'})
        self.assertEqual(Path(n['DB']).read_bytes(),before)
        self.assertEqual(data['closure'],'done')
        self.assertEqual(data['questions'],[])
        self.assertEqual(data['results'],[dict(job_id='job-own',attempt=1)])
        self.assertEqual(data['intents'],[dict(operation_id='merge-own',created_seq=1)])
        for key in ('jobs','evidence','ships','candidates','approvals','git_operations'):
            self.assertEqual(len(data[key]),1)
            self.assertEqual(data[key][0]['claim_id'],'own')
        self.assertEqual(data['trial'],self.old)
        self.assertIsNone(data['target_marker'])


def real_freeze_status(fixtures):
    """`thala trial freeze status` as the product prints it: the format! literal of its source."""
    source = (RUST_CLI / "trial_report_views.rs").read_text(encoding="utf-8")
    template = re.search(r'"(freeze=\{\} [^"]+)"', source).group(1)
    return template.format("e" * 64, "f" * 64, "m5-trial", "m5-inject", "m5-evidence", 1700000000,
                           ",".join(fixtures))


def rc_subset_reader_fields():
    """The fields of the strict `deny_unknown_fields` struct the report reads."""
    source = (RUST_CLI / "report" / "finalize.rs").read_text(encoding="utf-8")
    body = re.search(r"#\[serde\(deny_unknown_fields\)\]\s*struct RcSubsetResult \{(.*?)\}", source, re.S)
    return set(re.findall(r"^\s*(\w+):", body.group(1), re.M))


class X1HotUpgradeBuildRerunsRcSubsetTests(unittest.TestCase):
    """F-RC4 x1_hot_upgrade_build_reruns_rc_subset.

    `--case F-RC4` is the test mode: scenario entries, output under rc-subset-test/. `--build` is
    the formal entry: real freeze status, real entry processes, output in <out>/rc-subset/.
    """

    NEW = "c" * 64
    OLD = "a" * 64
    IMAGE = "sha256:" + "b" * 64
    RELEASE_ID = "sha256:" + "d" * 64
    TEST_ID = "sha256:" + "e" * 64
    PROD_ID = "sha256:" + "f" * 64
    TREE = "1" * 40
    REFUSED = 3

    def setUp(self):
        temporary = tempfile.TemporaryDirectory()
        self.addCleanup(temporary.cleanup)
        self.root = Path(temporary.name)
        self.exit_dir = self.root / "docs" / "m5-exit"
        self.docker = FakeDocker(self.root)
        self.build = self.build_of(self.TREE)
        self.images()
        self.docker.write_spec()
        home = self.root / "home"
        home.mkdir()
        self.env = {
            "PATH": str(self.docker.bin) + os.pathsep + os.defpath,
            "HOME": str(home),
            "TMPDIR": str(self.root),
            "THALA_M5_EXIT_DIR": str(self.exit_dir),
        }

    @staticmethod
    def build_of(tree):
        # BuildId::of_integration_tree, as the thala-ctl m5 helper mirrors it.
        return hashlib.sha256(json.dumps(["git-tree", tree], separators=(",", ":")).encode()).hexdigest()

    def images(self, release_tree=None, test_tree=None, prod_tree=None):
        label = "org.opencontainers.image.revision"
        release = {"id": self.RELEASE_ID, "flavor": "ci-release", "labels": {label: release_tree or self.TREE}}
        test = {"id": self.TEST_ID, "flavor": "ci-test", "labels": {label: test_tree or self.TREE}}
        prod = {"id": self.PROD_ID, "flavor": "prod", "labels": {label: prod_tree or self.TREE}}
        self.docker.spec["images"] = {"release:tag": release, "test:tag": test, "prod:tag": prod}

    def scenario(self, fixtures, entry_rc=None, freeze_status=None, promote=True):
        body = {
            "freeze_status": freeze_status if freeze_status is not None else real_freeze_status(fixtures),
            "entry_rc": {} if entry_rc is None else entry_rc,
        }
        if promote:
            body["promote"] = {
                "build": self.NEW,
                "previous_build": self.OLD,
                "image_id": self.IMAGE,
            }
        path = self.root / "scenario.json"
        path.write_text(json.dumps(body), encoding="utf-8")
        return path

    def load_gate(self):
        spec = importlib.util.spec_from_file_location("m5_fault_gate_rc4", FAULT_GATE)
        module = importlib.util.module_from_spec(spec)
        spec.loader.exec_module(module)
        return module

    def run_gate(self, *args, scenario=None, forbid_subprocess=False, env=None, module=None):
        environment = dict(self.env if env is None else env)
        if scenario is not None:
            environment["THALA_M5_RC_SCENARIO"] = str(scenario)
        module = module or self.load_gate()
        stdout = io.StringIO()
        contexts = [patch.dict(os.environ, environment, clear=True), contextlib.redirect_stdout(stdout),
                    contextlib.redirect_stderr(stdout)]
        if forbid_subprocess:
            contexts.append(patch.object(module.subprocess, "run", side_effect=AssertionError("subprocess")))
        with contextlib.ExitStack() as stack:
            for item in contexts:
                stack.enter_context(item)
            rc = module.main([
                "rc-subset", "--release", "release:tag", "--test", "test:tag",
                "--release-id", self.RELEASE_ID, "--test-id", self.TEST_ID, *args,
            ])
        return rc, stdout.getvalue()

    def formal(self, entry_codes, *, fixtures=None, build=None, env=None):
        """The formal entry: real freeze status format through docker, one real process per entry."""
        self.docker.spec["freeze-status"] = {"stdout": real_freeze_status(
            list(entry_codes) if fixtures is None else fixtures) + "\n"}
        self.docker.write_spec()
        module = self.load_gate()
        self.ran = self.root / "entries-ran"
        def entry(fixture, release, test, prod=""):
            code = entry_codes.get(fixture)
            if code is None:
                return None, None
            return ["sh", "-c", f"echo {fixture} >> {self.ran}; exit {code}"], fixture + ".stub"
        environment = dict(self.env, THALA_M5_PROD_IMAGE="prod:tag") if env is None else env
        with patch.object(module, "rc_entry_command", side_effect=entry):
            return self.run_gate("--build", self.build if build is None else build, env=environment,
                                 module=module)

    def ran_entries(self):
        return self.ran.read_text().split() if self.ran.exists() else []

    def strict(self, build):
        return json.loads((self.exit_dir / "rc-subset" / (build + ".json")).read_text(encoding="utf-8"))

    def report(self, build):
        path = self.exit_dir / "rc-subset-test" / "rc-subset" / (build + ".json")
        return json.loads(path.read_text(encoding="utf-8"))

    def detail(self, build):
        path = self.exit_dir / "rc-subset-test" / "rc-subset-details" / (build + ".json")
        return json.loads(path.read_text(encoding="utf-8"))

    def test_x1_hot_upgrade_build_reruns_rc_subset(self):
        path = self.scenario(["F-CT6", "F-EGR8"], {"F-CT6": 0, "F-EGR8": 0})
        rc, output = self.run_gate("--case", "F-RC4", scenario=path, forbid_subprocess=True)
        self.assertEqual(rc, 0, output)
        self.assertIn("PASS F-RC4 x1_hot_upgrade_build_reruns_rc_subset", output)
        self.assertEqual(self.report(self.NEW), {"build": self.NEW, "passed": True})
        data = self.detail(self.NEW)
        self.assertEqual(data["build"], self.NEW)
        self.assertNotEqual(data["build"], self.OLD)
        self.assertEqual(data["image_id"], self.IMAGE)
        self.assertTrue(data["passed"])
        self.assertIs(data["test_scenario"], True)
        self.assertEqual([row["fixture"] for row in data["results"]], ["F-CT6", "F-EGR8"])
        self.assertTrue(all(row["result"] == "PASS" and row["build"] == self.NEW for row in data["results"]))
        self.assertEqual(data["results"][0]["entry"], "wp14.py")
        self.assertIn("wrote rc-subset-test/rc-subset/" + self.NEW + ".json", output)
        module = self.load_gate()
        argv, entry = module.rc_entry_command("F-EGR8", "release:tag", "test:tag", "prod:tag")
        self.assertEqual(entry, "m5-isolation-egress.sh")
        # The script's own usage: PROD_IMAGE CI_RELEASE_IMAGE CI_TEST_IMAGE.
        self.assertEqual(argv[-3:], ["prod:tag", "release:tag", "test:tag"])
        self.assertEqual(len(argv), 5)
        with patch.dict(os.environ, {
                "THALA_M5_EXIT_DIR": str(self.exit_dir),
                "THALA_CONTAINER": "fixture-runtime"}):
            argv, entry = module.rc_entry_command("F-SEC2", "release:tag", "test:tag")
        self.assertEqual(entry, "m5_sec2.py")
        self.assertEqual(Path(argv[2]).name, "m5_sec2.py")
        self.assertEqual(argv[3:], [
            "--release", "release:tag", "--container", "fixture-runtime",
            "--out", str(self.exit_dir / "rc-subset-details" / "sec2")])

    def test_scenario_without_freeze_status_is_refused_without_touching_a_container(self):
        module = self.load_gate()
        with patch.object(module.subprocess, "run", side_effect=AssertionError("docker touched")):
            text, error = module._rc_read_freeze({"entry_rc": {}})
        self.assertIsNone(text)
        self.assertIn("REFUSED", error)

    def test_real_freeze_status_line_is_the_source_of_the_list(self):
        module = self.load_gate()
        line = real_freeze_status(["F-CT6", "F-SEC2", "F-EGR8"])
        self.assertIn(" installed_unix=1700000000 rc_subset_fixtures=", line)
        self.assertEqual(module._rc_fixtures(line + "\n"), ["F-CT6", "F-SEC2", "F-EGR8"])
        self.assertEqual(module._rc_fixtures(real_freeze_status([])), [])
        self.assertIsNone(module._rc_fixtures("none\n"))
        self.assertIsNone(module._rc_fixtures(""))
        self.assertIsNone(module._rc_fixtures(line.rsplit(" ", 1)[0]))
        # A frozen id with a blank would shorten the list unnoticed; fail closed.
        self.assertIsNone(module._rc_fixtures(line + " F-EGR1"))
        self.assertIsNone(module._rc_fixtures(line.replace("F-SEC2", "bad;id")))

    def test_formal_entry_writes_exactly_what_the_report_reads(self):
        fields = rc_subset_reader_fields()
        self.assertEqual(fields, {"build", "passed"})
        rc, output = self.formal({"F-CT6": 0, "F-EGR8": 0})
        self.assertEqual(rc, 0, output)
        self.assertEqual(self.ran_entries(), ["F-CT6", "F-EGR8"])
        data = self.strict(self.build)
        self.assertEqual(set(data), fields)
        self.assertEqual(data, {"build": self.build, "passed": True})
        details = json.loads((self.exit_dir / "rc-subset-details" / (self.build + ".json")).read_text())
        self.assertEqual(details["image_id"], self.RELEASE_ID)
        self.assertIs(details["test_scenario"], False)
        self.assertEqual([row["result"] for row in details["results"]], ["PASS", "PASS"])
        self.assertNotIn("TEST_SCENARIO", output)
        self.assertIn("wrote rc-subset/" + self.build + ".json", output)
        self.assertFalse((self.exit_dir / "rc-subset-test").exists())

    def test_formal_failure_is_recorded_false_and_prints_release_rollback(self):
        rc, output = self.formal({"F-CT6": 0, "F-EGR8": 1})
        self.assertEqual(rc, 4, output)
        self.assertEqual(self.strict(self.build), {"build": self.build, "passed": False})
        self.assertEqual(self.ran_entries(), ["F-CT6", "F-EGR8"])
        self.assertIn("rc_subset_passed=false", output)
        self.assertIn("thala-ctl exec release rollback", output)
        self.assertNotIn("rollback-image", output)
        self.assertFalse(any("rollback" in " ".join(argv) for argv in self.docker.argv()))

    def test_formal_frozen_fixture_without_entry_fails_by_name(self):
        rc, output = self.formal({"F-CT6": 0, "F-SEC2": 0},
                                 fixtures=["F-CT6", "F-SEC2", "F-ISO1", "F-EGR1"])
        self.assertEqual(rc, 4, output)
        self.assertEqual(self.strict(self.build), {"build": self.build, "passed": False})
        self.assertIn("fixture=F-ISO1,F-EGR1", output)

    def test_formal_entry_refuses_without_exit_dir_and_runs_nothing(self):
        env = {key: value for key, value in self.env.items() if key != "THALA_M5_EXIT_DIR"}
        before = sorted(path.name for path in self.root.iterdir())
        rc, output = self.run_gate("--build", self.build, forbid_subprocess=True, env=env)
        self.assertEqual(rc, self.REFUSED, output)
        self.assertIn("REFUSED", output)
        self.assertIn("THALA_M5_EXIT_DIR", output)
        self.assertNotIn("rc_subset_passed", output)
        self.assertEqual(sorted(path.name for path in self.root.iterdir()), before)

    def test_unusable_exit_dir_is_refused_before_any_entry_runs(self):
        blocker = self.root / "file"
        blocker.write_text("x", encoding="utf-8")
        rc, output = self.formal({"F-CT6": 0}, env=dict(self.env, THALA_M5_EXIT_DIR=str(blocker / "out")))
        self.assertEqual(rc, self.REFUSED, output)
        self.assertEqual(self.ran_entries(), [])

    def test_test_mode_refuses_without_exit_dir_too(self):
        env = {key: value for key, value in self.env.items() if key != "THALA_M5_EXIT_DIR"}
        path = self.scenario(["F-CT6"], {"F-CT6": 0})
        rc, output = self.run_gate("--case", "F-RC4", scenario=path, forbid_subprocess=True, env=env)
        self.assertEqual(rc, self.REFUSED, output)
        self.assertNotIn("PASS", output)

    def test_formal_entry_refuses_a_scenario_file(self):
        path = self.scenario(["F-CT6"], {"F-CT6": 0})
        rc, output = self.run_gate("--build", self.build, scenario=path, forbid_subprocess=True)
        self.assertEqual(rc, self.REFUSED, output)
        self.assertIn("THALA_M5_RC_SCENARIO", output)
        self.assertNotIn("PASS", output)
        self.assertFalse(self.exit_dir.exists())

    def test_test_mode_needs_a_scenario_file(self):
        rc, output = self.run_gate("--case", "F-RC4", forbid_subprocess=True)
        self.assertEqual(rc, self.REFUSED, output)
        self.assertIn("THALA_M5_RC_SCENARIO", output)
        self.assertFalse(self.exit_dir.exists())

    def test_formal_entry_refuses_images_that_are_not_the_build(self):
        for name, images, build in (
                ("another build id", {}, self.NEW),
                ("older release image", {"release_tree": "2" * 40}, None),
                ("test image of another tree", {"test_tree": "2" * 40}, None)):
            with self.subTest(name):
                self.images(**images)
                rc, output = self.formal({"F-CT6": 0}, build=build)
                self.assertEqual(rc, self.REFUSED, output)
                self.assertIn("REFUSED", output)
                self.assertEqual(self.ran_entries(), [])
                self.assertFalse(self.exit_dir.exists())

    def test_egress_entry_needs_a_prod_image_of_the_same_build(self):
        self.images(prod_tree="2" * 40)
        env = dict(self.env, THALA_M5_PROD_IMAGE="prod:tag")
        rc, output = self.formal({"F-EGR8": 0}, env=env)
        self.assertEqual(rc, self.REFUSED, output)
        self.assertEqual(self.ran_entries(), [])
        self.images()
        rc, output = self.formal({"F-EGR8": 0}, env=self.env)
        self.assertEqual(rc, 4, output)
        self.assertEqual(self.ran_entries(), [])
        self.assertEqual(self.strict(self.build), {"build": self.build, "passed": False})
        details = json.loads((self.exit_dir / "rc-subset-details" / (self.build + ".json")).read_text())
        self.assertEqual(details["results"][0]["reason"], "prod_image_missing")

    def test_fake_template_lists_only_fixtures_with_an_entry(self):
        fixtures = Path(__file__).with_name("fixtures") / "m5-fault-gate"
        frozen = json.loads((fixtures / "freeze-template.json").read_text())["rc_subset_fixtures"]
        module = self.load_gate()
        self.assertTrue(frozen)
        for name in frozen:
            self.assertIsNotNone(module.rc_entry_command(name, "r", "t", "p")[0], name)

    def test_rc_subset_excludes_c4_parity_per_d6(self):
        fixtures = Path(__file__).with_name("fixtures") / "m5-fault-gate"
        frozen = json.loads((fixtures / "freeze-template.json").read_text())["rc_subset_fixtures"]
        packaged = json.loads((fixtures / "rc-subset-scenario.json").read_text())
        self.assertNotIn("F-CT6", frozen)
        self.assertNotIn("F-CT6", packaged["entry_rc"])
        self.assertNotIn("F-CT6", packaged["freeze_status"])
        self.assertIn("F-SEC2", frozen)

    def test_packaged_scenario_uses_the_real_status_format_and_template_list(self):
        fixtures = Path(__file__).with_name("fixtures") / "m5-fault-gate"
        frozen = json.loads((fixtures / "freeze-template.json").read_text())["rc_subset_fixtures"]
        packaged = json.loads((fixtures / "rc-subset-scenario.json").read_text())
        keys = lambda line: [token.split("=", 1)[0] for token in line.split()]
        self.assertEqual(keys(packaged["freeze_status"]), keys(real_freeze_status(frozen)))
        self.assertEqual(self.load_gate()._rc_fixtures(packaged["freeze_status"]), frozen)
        self.assertEqual(set(packaged["entry_rc"]), set(frozen))

    def test_one_fake_failure_stops_and_prints_rollback_without_running_it(self):
        path = self.scenario(["F-CT6", "F-EGR8"], {"F-CT6": 0, "F-EGR8": 1})
        rc, output = self.run_gate("--case", "F-RC4", scenario=path, forbid_subprocess=True)
        self.assertNotEqual(rc, 0, output)
        self.assertIn("rc_subset_passed=false", output)
        self.assertIn("thala-ctl exec release rollback", output)
        self.assertIn("reason:", output)
        self.assertIn(self.OLD, output)
        self.assertEqual(self.report(self.NEW), {"build": self.NEW, "passed": False})
        data = self.detail(self.NEW)
        self.assertFalse(data["passed"])
        self.assertEqual(data["build"], self.NEW)
        self.assertEqual([row["result"] for row in data["results"]], ["PASS", "FAIL"])

    def test_missing_container_entry_fails_that_item_and_is_not_skipped(self):
        fixtures = ["F-CT6", "F-SEC2", "F-ISO1", "F-EGR1", "F-EGR8"]
        path = self.scenario(fixtures, {name: 0 for name in fixtures})
        rc, output = self.run_gate("--case", "F-RC4", scenario=path, forbid_subprocess=True)
        self.assertNotEqual(rc, 0, output)
        data = self.detail(self.NEW)
        self.assertEqual([row["result"] for row in data["results"]], ["PASS", "PASS", "FAIL", "FAIL", "PASS"])
        sec2 = data["results"][1]
        self.assertEqual(sec2["fixture"], "F-SEC2")
        self.assertEqual(sec2["entry"], "m5_sec2.py")
        self.assertEqual(sec2["result"], "PASS")
        missing = data["results"][2]
        self.assertEqual(missing["fixture"], "F-ISO1")
        self.assertIsNone(missing["entry"])
        self.assertEqual(missing["reason"], "entry_missing")
        self.assertFalse(data["passed"])
        self.assertEqual(len(data["results"]), len(fixtures))
        self.assertTrue(all(row["build"] == self.NEW for row in data["results"]))

    def test_freeze_status_without_rc_subset_fixtures_is_not_a_pass(self):
        path = self.scenario(
            [],
            freeze_status="freeze=abc rc_build_id=old trial_branch=m5-trial inject_branch=m5-inject",
        )
        rc, output = self.run_gate("--case", "F-RC4", scenario=path, forbid_subprocess=True)
        self.assertNotEqual(rc, 0, output)
        self.assertIn("thala-ctl exec release rollback", output)
        self.assertIn("rc_subset_fixtures", output)
        self.assertNotIn("PASS", output)
        self.assertEqual(self.report(self.NEW), {"build": self.NEW, "passed": False})
        data = self.detail(self.NEW)
        self.assertEqual(data["results"], [])
        self.assertEqual(data["image_id"], self.IMAGE)

    def test_empty_subset_does_not_pass_without_a_rerun(self):
        path = self.scenario([], freeze_status="freeze=abc rc_subset_fixtures=")
        rc, output = self.run_gate("--case", "F-RC4", scenario=path, forbid_subprocess=True)
        self.assertNotEqual(rc, 0, output)
        self.assertEqual(self.report(self.NEW), {"build": self.NEW, "passed": False})
        self.assertEqual(self.detail(self.NEW)["results"], [])

    def test_unreadable_scenario_does_not_fall_through(self):
        rc, output = self.run_gate("--case", "F-RC4", scenario=self.root / "missing.json", forbid_subprocess=True)
        self.assertNotEqual(rc, 0, output)
        self.assertNotIn("PASS", output)
        self.assertIn("thala-ctl exec release rollback", output)
        written = list((self.exit_dir / "rc-subset-test" / "rc-subset").iterdir())
        self.assertEqual(len(written), 1)
        self.assertFalse(json.loads(written[0].read_text())["passed"])
        self.assertFalse((self.exit_dir / "rc-subset").exists())

    def test_shell_failure_prints_rollback_and_does_not_invoke_it(self):
        path = self.scenario(["F-CT6", "F-EGR8"], {"F-CT6": 0, "F-EGR8": 1})
        env = dict(self.env, THALA_M5_RC_SCENARIO=str(path))
        result = subprocess.run(
            ["bash", str(M5_SH), "release:tag", "test:tag", "--case", "F-RC4"],
            env=env, capture_output=True, text=True, check=False, timeout=60)
        self.assertNotEqual(result.returncode, 0, result.stdout + result.stderr)
        self.assertIn("thala-ctl exec release rollback", result.stdout)
        self.assertNotIn("not_implemented", result.stdout + result.stderr)
        joined = [" ".join(argv) for argv in self.docker.argv()]
        self.assertFalse(any("rollback" in line for line in joined))
        self.assertEqual(self.report(self.NEW), {"build": self.NEW, "passed": False})
        self.assertEqual([row["build"] for row in self.detail(self.NEW)["results"]], [self.NEW, self.NEW])

    def test_shell_all_entries_pass_on_the_new_build(self):
        path = self.scenario(["F-CT6", "F-EGR8"], {"F-CT6": 0, "F-EGR8": 0})
        env = dict(self.env, THALA_M5_RC_SCENARIO=str(path))
        result = subprocess.run(
            ["bash", str(M5_SH), "release:tag", "test:tag", "--case", "F-RC4"],
            env=env, capture_output=True, text=True, check=False, timeout=60)
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
        self.assertIn("PASS F-RC4 x1_hot_upgrade_build_reruns_rc_subset", result.stdout)
        self.assertEqual(self.report(self.NEW), {"build": self.NEW, "passed": True})
        data = self.detail(self.NEW)
        self.assertEqual(len(data["results"]), 2)
        self.assertTrue(all(row["result"] == "PASS" and row["build"] == self.NEW for row in data["results"]))

    def test_shell_case_uses_the_packaged_scenario_and_marks_its_output(self):
        result = subprocess.run(
            ["bash", str(M5_SH), "release:tag", "test:tag", "--case", "F-RC4"],
            env=self.env, capture_output=True, text=True, check=False, timeout=60)
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
        self.assertIn("TEST_SCENARIO", result.stdout)
        self.assertFalse((self.exit_dir / "rc-subset").exists())

    def test_shell_formal_entry_rejects_the_scenario_and_the_wrong_image(self):
        path = self.scenario(["F-CT6"], {"F-CT6": 0})
        for name, extra, build in (("scenario", {"THALA_M5_RC_SCENARIO": str(path)}, self.build),
                                   ("wrong image", {}, self.NEW)):
            with self.subTest(name):
                result = subprocess.run(
                    ["bash", str(M5_SH), "release:tag", "test:tag", "--rc-subset", "--build", build],
                    env=dict(self.env, **extra), capture_output=True, text=True, check=False, timeout=60)
                self.assertEqual(result.returncode, self.REFUSED, result.stdout + result.stderr)
                self.assertIn("REFUSED", result.stderr)
                self.assertFalse(self.exit_dir.exists())


class ExitGateContainerTests(unittest.TestCase):
    """F-CZ1/3/4: the container fixture asserts real doctor output and exit status."""

    def setUp(self):
        spec = importlib.util.spec_from_file_location("m5_fault_gate_exit_gate", FAULT_GATE)
        self.module = importlib.util.module_from_spec(spec)
        spec.loader.exec_module(self.module)

    @staticmethod
    def output(verdict, *, branches=0, temporary=0, retained=0, unaccounted=0, active=0):
        # Same shape as `thala doctor --exit-gate` (JSON): {"view": ..., "verdict": ...}.
        view = {"orphan_worktrees": 0, "residual_local_branches": branches,
                "residual_temporary_refs": temporary, "candidate_refs_retained": retained,
                "candidate_refs_unaccounted": unaccounted, "active_jobs": active}
        kinds = {"PASS": "pass", "REFUSED": "refused_active_jobs",
                 "FAIL": {"fail": {"reasons": ["x=1"]}}}
        return json.dumps({"view": view, "verdict": kinds[verdict]}, separators=(",", ":")) + "\n"

    def run_fixture(self, case, doctors):
        git_calls = []
        def git(*args, **kwargs):
            git_calls.append(args[-2:])
            return subprocess.CompletedProcess(args, 0, "a" * 40 + "\n", "")
        stdout = io.StringIO()
        with patch.object(self.module, "_core_run", side_effect=git), \
                patch.object(self.module, "_thala", side_effect=doctors), \
                contextlib.redirect_stdout(stdout):
            rc = self.module.exit_gate(case)
        self.assertEqual(rc, 0, stdout.getvalue())
        self.assertIn(f"OK {case} exit-gate", stdout.getvalue())
        return git_calls, stdout.getvalue()

    def test_cz1_requires_four_clean_counts_and_residual_branch_exit_three(self):
        clean = self.output("PASS")
        dirty = self.output("FAIL", branches=1)
        calls, output = self.run_fixture("F-CZ1", [
            subprocess.CompletedProcess([], 0, clean, ""),
            subprocess.CompletedProcess([], 3, dirty, "")])
        self.assertIn("residual_local_branches=1", output)
        self.assertEqual(len(calls), 2)  # read tip and plant a real local-ref request

    def test_cz3_and_cz4_ref_classification_counts(self):
        cases = (
            ("F-CZ3", self.output("FAIL", temporary=3, unaccounted=1)),
            ("F-CZ4", self.output("FAIL", unaccounted=1)),
        )
        for case, output in cases:
            with self.subTest(case=case):
                calls, summary = self.run_fixture(case, [subprocess.CompletedProcess([], 3, output, "")])
                self.assertIn("exit-gate", summary)
                self.assertGreaterEqual(len(calls), 2)


class ExitGateActiveJobContainerTests(unittest.TestCase):
    """F-CZ2: drive_exit_gate parses the JSON view behind thala-ctl's REFUSED heading."""

    def drive(self, result):
        spec = importlib.util.spec_from_file_location("m5_fault_gate_cz2", FAULT_GATE)
        module = importlib.util.module_from_spec(spec)
        spec.loader.exec_module(module)
        run = object.__new__(module._GcRun)
        for step in ("write_daemon", "add_inputs", "initialize", "seed_repo", "materialize",
                     "attach_inputs", "boot", "wait", "submit_cohort", "wait_running"):
            setattr(run, step, lambda *args, **kwargs: None)
        run.ctl = lambda *args: result
        return module, run.drive_exit_gate("image", "tree", b"")

    def refused(self, document, rc=3):
        body = "REFUSED thala 命令拒絕\n  " + json.dumps(document, separators=(",", ":")) + "\n"
        return subprocess.CompletedProcess([], rc, body, "")

    def test_cz2_accepts_real_refused_active_jobs_output(self):
        document = json.loads(ExitGateContainerTests.output("REFUSED", active=1))
        _, summary = self.drive(self.refused(document))
        self.assertEqual(summary, "active_jobs=1 exit=3")

    def test_cz2_rejects_other_verdicts_counts_and_exit_codes(self):
        refused = json.loads(ExitGateContainerTests.output("REFUSED", active=1))
        bad = {
            "pass verdict": self.refused(json.loads(ExitGateContainerTests.output("PASS", active=1))),
            "no active job": self.refused(json.loads(ExitGateContainerTests.output("REFUSED", active=0))),
            "wrong exit": self.refused(refused, rc=0),
            "text output": subprocess.CompletedProcess(
                [], 3, "REFUSED active_jobs=1\nactive_jobs=1\n", ""),
        }
        for label, result in bad.items():
            with self.subTest(label), contextlib.redirect_stderr(io.StringIO()):
                with self.assertRaises(Exception):
                    self.drive(result)


class Aud6DecisionTests(unittest.TestCase):
    """F-AUD6: gc-readback is NotCounted; a whitelist miss is REFUSED and recorded."""

    def setUp(self):
        spec = importlib.util.spec_from_file_location("m5_fault_gate_aud6", FAULT_GATE)
        self.module = importlib.util.module_from_spec(spec)
        spec.loader.exec_module(self.module)

    def test_aud6_decisions_reject_missing_purpose_and_unlogged_refusal(self):
        gc = {"op_id": "op-gc", "command": "exec-root m5 gc-readback",
              "declared_purpose": "gc_readback", "mutating": True}
        listed = "未分類的營運動作：無"
        classify = "op-gc 已分類、不是變更動作，或依映射自動不計入\n此動作不需人工歸類（REFUSED）"
        self.assertTrue(self.module.aud6_gc_not_counted(gc, listed, 3, classify))
        counted = dict(gc, declared_purpose=None)
        self.assertFalse(self.module.aud6_gc_not_counted(
            counted, "op-gc\tcommand=exec-root m5 gc-readback", 0, "OK classified"))
        before = [gc]
        nope = {"op_id": "op-nope", "command": "exec-root admin", "declared_purpose": None,
                "mutating": True}
        refused = "REFUSED 不在 exec-root 白名單\n"
        self.assertTrue(self.module.aud6_foreign_refused(before, before + [nope], 3, refused))
        self.assertFalse(self.module.aud6_foreign_refused(
            before, before + [nope], 0, "OK thala 命令完成\nadmin nope\n"))
        self.assertFalse(self.module.aud6_foreign_refused(before, before, 3, refused))
        self.assertFalse(self.module.aud6_gc_not_counted(
            gc, listed, 3, 'idle 營運動作不需人工歸類（REFUSED）'))
        self.assertFalse(self.module.aud6_gc_not_counted(
            gc, listed, 0, 'op-gc 已分類、不是變更動作，或依映射自動不計入'))
        self.assertFalse(self.module.aud6_foreign_refused(
            before, before + [nope, dict(nope, op_id='op-extra')], 3, refused))


class Aud6ContainerTests(unittest.TestCase):
    """F-AUD6: run the real thala-ctl hook against FakeDocker in a temp host root."""

    def setUp(self):
        temporary = tempfile.TemporaryDirectory()
        self.addCleanup(temporary.cleanup)
        self.root = Path(temporary.name)
        self.docker = FakeDocker(self.root)
        self.host = self.root / "host"
        (self.host / "audit").mkdir(parents=True)
        (self.host / "config").mkdir()
        self.home = self.root / "home"
        self.home.mkdir()
        self.env = dict(os.environ, PATH=str(self.docker.bin) + os.pathsep + os.defpath,
                        HOME=str(self.home), THALA_HOST_ROOT=str(self.host),
                        THALA_CONTAINER="aud6-fixture")
        self.docker.spec.update({
            # The test container's volume is not named thala-git; only the mount-derived name exists.
            "mount_volume": "aud6-run-git", "inspect_volumes": ["aud6-run-git"],
            "aud6-gc": {"rc": 103, "stdout": "active_jobs\n"},
            "aud6-classify": {"rc": 103, "stdout": (
                "op 已分類、不是變更動作，或依映射自動不計入\n"
                "此動作不需人工歸類（REFUSED）\n")},
            "aud6-intervene": {"rc": 100, "stdout": "未分類的營運動作：無\n"},
        })
        snapshot = io.BytesIO()
        with tarfile.open(fileobj=snapshot, mode="w:gz") as archive:
            for name in ("repo", "repo/.git"):
                entry = tarfile.TarInfo(name)
                entry.type = tarfile.DIRTYPE
                entry.mode = 0o755
                archive.addfile(entry)
        self.docker.spec["snapshot"] = {
            "stdout_b64": base64.b64encode(snapshot.getvalue()).decode("ascii")}
        (self.docker.state / "containers.json").write_text(
            json.dumps({"aud6-fixture": "running"}), encoding="utf-8")
        self.docker.write_spec()
        spec = importlib.util.spec_from_file_location("m5_fault_gate_aud6_container", FAULT_GATE)
        self.module = importlib.util.module_from_spec(spec)
        spec.loader.exec_module(self.module)
        self.ctl = FAULT_GATE.parents[2] / "scripts" / "container" / "thala-ctl"

    def run_ctl(self, *args):
        return subprocess.run([str(self.ctl), *args], env=self.env, capture_output=True,
                              text=True, check=False, timeout=30)

    def rows(self):
        path = self.host / "audit" / "ops.jsonl"
        return [json.loads(line) for line in path.read_text().splitlines()] if path.exists() else []

    def test_aud6_uses_real_ctl_purpose_and_not_counted_readback(self):
        self.assertEqual(self.module.FIXTURE_CASES["F-AUD6"],
                         "m5_aud6_declared_purpose_exec_root_not_counted")
        run_work = self.root / "run"
        run_work.mkdir()
        run = self.module._Aud6Run(str(self.docker.bin / "docker"), self.env,
                                   "F-AUD6", run_work)
        audit = run.host_root / "audit" / "ops.jsonl"
        seeded = run.ctl("exec-root", "admin", "nope")
        self.assertEqual(seeded.returncode, 3)
        prefix = audit.read_bytes()
        record = run.audited_readback()
        self.assertEqual(record["command"], "exec-root m5 gc-readback")
        self.assertEqual(record["declared_purpose"], "gc_readback")
        self.assertTrue(record.get("op_id"))
        self.assertTrue(audit.read_bytes().startswith(prefix))
        payload_path = self.docker.state / "aud6-payloads.json"
        payloads = json.loads(payload_path.read_text()) if payload_path.exists() else []
        self.assertNotIn(["admin", "nope"], payloads)

    def test_aud11_exec_root_fixed_argv_refuses_free_arguments(self):
        denied_uid = self.run_ctl("exec-root", "m5", "uid-probe", "/etc/shadow")
        denied_gc = self.run_ctl("exec-root", "m5", "gc-readback", "--x")
        self.assertEqual(denied_uid.returncode, 3, denied_uid.stdout + denied_uid.stderr)
        self.assertEqual(denied_gc.returncode, 3, denied_gc.stdout + denied_gc.stderr)
        self.assertIn("REFUSED 不在 exec-root 白名單", denied_uid.stdout)
        self.assertIn("REFUSED 不在 exec-root 白名單", denied_gc.stdout)
        payload_path = self.docker.state / "aud6-payloads.json"
        self.assertFalse(payload_path.exists())

        # The exact allowlisted command reaches the product subcommand. Its
        # precheck refuses in this fake runtime, but no caller-supplied argv is passed.
        exact = self.run_ctl("exec-root", "m5", "gc-readback")
        self.assertEqual(exact.returncode, 3, exact.stdout + exact.stderr)
        self.assertIn("REFUSED", exact.stdout + exact.stderr)
        payloads = json.loads(payload_path.read_text(encoding="utf-8"))
        self.assertEqual(payloads, [["m5", "gc-readback"]])
        snapshots = list((self.host / "backups").glob("m5-gc-readback-*.tar.gz"))
        self.assertEqual(len(snapshots), 1)
        self.assertEqual(snapshots[0].stat().st_mode & 0o777, 0o600)
        with tarfile.open(snapshots[0], "r:gz") as archive:
            self.assertIn("repo/.git", archive.getnames())

    def test_snapshot_volume_comes_from_container_mount_not_fixed_name(self):
        # Only the mount-derived volume exists; a hardcoded thala-git would refuse here.
        exact = self.run_ctl("exec-root", "m5", "gc-readback")
        self.assertEqual(exact.returncode, 3, exact.stdout + exact.stderr)
        output = exact.stdout + exact.stderr
        self.assertNotIn("受管 repo volume 不存在", output)
        self.assertTrue(self.module.refusal_has_reason(output, "active_jobs"), output)
        self.assertEqual(len(list((self.host / "backups").glob("m5-gc-readback-*.tar.gz"))), 1)

    def test_missing_mount_volume_is_host_refusal_not_container_reason(self):
        self.docker.spec["inspect_volumes"] = []
        self.docker.write_spec()
        result = self.run_ctl("exec-root", "m5", "gc-readback")
        output = result.stdout + result.stderr
        self.assertEqual(result.returncode, 3, output)
        self.assertIn("REFUSED 受管 repo volume 不存在", output)
        self.assertFalse(self.module.refusal_has_reason(output, "active_jobs"))
        self.assertFalse((self.docker.state / "aud6-payloads.json").exists())

    def test_refusal_reason_needs_container_side_token(self):
        check = self.module.refusal_has_reason
        self.assertTrue(check("REFUSED thala 命令拒絕\nactive_jobs\n", "active_jobs"))
        self.assertTrue(check("REFUSED thala-ctl 拒絕命令（exit_gate_not_pass）\n", "exit_gate_not_pass"))
        self.assertFalse(check("REFUSED thala 命令拒絕\nactive_jobs\n", "exit_gate_not_pass"))
        self.assertFalse(check("REFUSED thala-ctl 拒絕命令\n", "active_jobs"))
        self.assertFalse(check("REFUSED 受管 repo 快照失敗\nactive_jobs\n", "active_jobs"))
        self.assertTrue(check("active_jobs\n", "active_jobs"))
        self.assertFalse(check("REFUSED 受管 repo volume 不存在\n", "active_jobs"))

    def test_aud11_snapshot_failure_refuses_before_gc_and_removes_partial_archive(self):
        self.docker.spec["snapshot"] = {
            "rc": 1, "stdout_b64": base64.b64encode(b"partial archive").decode("ascii"),
            "stderr": "private snapshot diagnostic"}
        self.docker.write_spec()
        result = self.run_ctl("exec-root", "m5", "gc-readback")
        self.assertEqual(result.returncode, 3, result.stdout + result.stderr)
        self.assertIn("REFUSED 受管 repo 快照失敗", result.stdout)
        self.assertNotIn("private snapshot", result.stdout + result.stderr)
        payload_path = self.docker.state / "aud6-payloads.json"
        self.assertFalse(payload_path.exists())
        backup_dir = self.host / "backups"
        self.assertEqual(list(backup_dir.iterdir()), [])

    def test_aud6_foreign_exec_root_is_logged_without_payload_execution(self):
        audit = self.host / "audit" / "ops.jsonl"
        result = self.run_ctl("exec-root", "admin", "nope")
        self.assertEqual(result.returncode, 3, result.stdout + result.stderr)
        self.assertIn("REFUSED 不在 exec-root 白名單", result.stdout)
        rows = self.rows()
        self.assertEqual(len(rows), 1)
        self.assertEqual(rows[0]["command"], "exec-root admin")
        self.assertIsNone(rows[0]["declared_purpose"])
        payload_path = self.docker.state / "aud6-payloads.json"
        payloads = json.loads(payload_path.read_text()) if payload_path.exists() else []
        self.assertEqual(payloads, [])
        self.assertTrue(self.module.aud6_foreign_refused(
            [], rows, result.returncode, result.stdout + result.stderr,
            payload_executed=any(call[:2] == ["admin", "nope"] for call in payloads)))

    def test_aud6_rejects_missing_record_counted_op_and_executed_refusal(self):
        gc = {"op_id": "op-gc", "command": "exec-root m5 gc-readback",
              "declared_purpose": "gc_readback", "mutating": True}
        unclassified = "未分類的營運動作：無"
        classify = ("op-gc 已分類、不是變更動作，或依映射自動不計入\n"
                    "此動作不需人工歸類（REFUSED）")
        self.assertFalse(self.module.aud6_gc_not_counted(None, unclassified, 3, classify))
        self.assertFalse(self.module.aud6_gc_not_counted(
            gc, "op-gc\tcommand=exec-root m5 gc-readback", 3, classify))
        self.assertFalse(self.module.aud6_gc_not_counted(gc, unclassified, 0, classify))
        self.assertFalse(self.module.aud6_gc_not_counted(
            gc, unclassified, 3, "REFUSED active job"))
        before = [gc]
        refused = "REFUSED 不在 exec-root 白名單"
        nope = {"op_id": "op-nope", "command": "exec-root admin",
                "declared_purpose": None, "mutating": True}
        self.assertFalse(self.module.aud6_foreign_refused(before, before, 3, refused))
        self.assertFalse(self.module.aud6_foreign_refused(before, before + [nope], 0, "OK"))
        self.assertFalse(self.module.aud6_foreign_refused(
            before, before + [nope], 3, "REFUSED 不在 exec-root 白名單",
            payload_executed=True))


MIGRATIONS = FAULT_GATE.parents[2] / "crates" / "thala-store" / "migrations"
# Runs a real support source or tamper script, with only the state path redirected.
LOCAL_EXEC_DOCKER = """#!@PYTHON@ -ISB
import subprocess, sys
a = sys.argv[1:]
if a[:4] != ['exec', '-i', '--user', '0'] or a[5:8] != ['python3', '-I', '-c']:
 sys.exit(98)
source = a[8].replace('/state/state.db', @DATABASE@).replace("Path('/claim/runtime')", repr(@RUNTIME@).join(('Path(', ')')))
sys.exit(subprocess.run([sys.executable, '-I', '-c', source, *a[9:]]).returncode)
"""


class WaitDrainedTests(unittest.TestCase):
    """R105-F8 F-INJ-07: drain only closes the launch gate; exit-gate is read after collection."""

    def setUp(self):
        spec = importlib.util.spec_from_file_location("m5_trial_driver_wait", DRIVER)
        self.module = importlib.util.module_from_spec(spec)
        spec.loader.exec_module(self.module)

    def test_waits_until_launched_jobs_are_collected(self):
        states = [{'active_jobs': 1, 'pending_git_operations': 0},
                  {'active_jobs': 0, 'pending_git_operations': 1},
                  {'active_jobs': 0, 'pending_git_operations': 0}]
        with patch.object(self.module, '_drain_status', side_effect=states) as status, \
                patch.object(self.module, 'POLL_INTERVAL_S', 0):
            self.assertIsNone(self.module._wait_drained('ctl'))
        self.assertEqual(status.call_count, 3)

    def test_reports_failure_instead_of_raising(self):
        failure = self.module._Failure('drain status 讀回失敗')
        with patch.object(self.module, '_drain_status', side_effect=failure):
            self.assertEqual(self.module._wait_drained('ctl'), 'drain status 讀回失敗')
        with patch.object(self.module, '_drain_status',
                          return_value={'active_jobs': 1, 'pending_git_operations': 0}), \
                patch.object(self.module, 'CONVERGENCE_TIMEOUT_S', 0), \
                patch.object(self.module, 'POLL_INTERVAL_S', 0):
            self.assertEqual(self.module._wait_drained('ctl'), 'drain 後 active job 未收取完')


class LostJobsMeasurementTests(unittest.TestCase):
    """F-INJ-11: lost_jobs is the (job, attempt) difference across the injection, never a constant."""

    # 每個方法各自建立暫存目錄和資料庫。三個完整情境迴圈可以分組，迴圈內的順序照舊。
    PARALLEL_METHODS = True
    SCENARIOS = tuple(f'INJ-{number:02d}' for number in range(1, 11))

    def scene(self, scenario):
        kind = {'INJ-01': CoreKillDriverTests, 'INJ-02': RecoveryDriverTests, 'INJ-03': RecoveryDriverTests,
                'INJ-04': HotUpgradeDriverTests, 'INJ-05': ProviderCorruptionDriverTests,
                'INJ-09': TargetMovementTests}.get(scenario, InjectionDriverTests)
        test = kind()
        test.setUp()
        self.addCleanup(test.doCleanups)
        if scenario == 'INJ-01':
            test.prepare_core()
        elif scenario in ('INJ-02', 'INJ-03'):
            test.prepare(scenario)
        elif scenario == 'INJ-05':
            test.prepare_provider()
        elif scenario in ('INJ-08', 'INJ-10'):
            test.prepare_build_or_fence(scenario)
        elif scenario in ('INJ-06', 'INJ-07'):
            test.prepare(scenario)
        else:
            test.prepare()
        return test

    @staticmethod
    def run_scene(test, scenario):
        return test.execute_upgrade() if scenario == 'INJ-04' else test.execute(scenario)

    @staticmethod
    def drop_row(scenario, body):
        """Remove one job row that existed before the injection, in this scenario's readback shape."""
        if scenario == 'INJ-04':
            body['members'][1]['jobs'].clear()
        elif scenario == 'INJ-05':
            body['members'][0]['jobs'].clear()
        elif scenario == 'INJ-09':
            body['jobs'] = [job for job in body['jobs'] if job['job_id'] != 'build-1']
        elif scenario == 'INJ-10':
            body['jobs'] = [job for job in body['jobs'] if job['job_id'] == 'job-reviewer']
        else:
            body['jobs'].clear()

    def script_with_last_read(self, scenario, last):
        """The scenario's real readback order, with `last` answering only the read after exit-gate."""
        clean = self.scene(scenario)
        rc, output = self.run_scene(clean, scenario)
        self.assertEqual(rc, 0, output)
        reads = [call['argv'][-1] for call in clean.docker_calls()].count('readback')
        test = self.scene(scenario)
        script = list(test.spec['readback'])
        script += [script[-1]] * (reads - 1 - len(script))
        test.spec['readback'] = script[:reads - 1] + [last(test)]
        return test

    def test_every_scenario_records_a_job_lost_after_it_converged(self):
        for scenario in self.SCENARIOS:
            with self.subTest(scenario=scenario):
                def late(test):
                    body = json.loads(json.dumps(test.spec['readback'][-1]['body']))
                    self.drop_row(scenario, body)
                    return {'body': body}
                test = self.script_with_last_read(scenario, late)
                rc, output = self.run_scene(test, scenario)
                self.assertEqual(rc, 4, output)
                self.assertIn('收斂檢查未通過', output)
                self.assertNotIn('OK ' + scenario, output)
                rows = test.records()
                self.assertEqual(sum(row['lost_jobs'] for row in rows), 1)
                self.assertTrue(all(row['exit_gate'] == 'pass' and row['witness_consistent']
                                    and row['operator_audit_clean'] and row['converged_unix'] for row in rows))

    def test_every_scenario_records_a_job_lost_before_it_converged(self):
        for scenario in self.SCENARIOS:
            with self.subTest(scenario=scenario):
                test = self.scene(scenario)
                test.module.CONVERGENCE_TIMEOUT_S = TIMEOUT_PATH_S
                self.drop_row(scenario, test.spec['readback'][-1]['body'])
                if scenario == 'INJ-05':
                    for response in test.spec['readback'][1:]:
                        self.drop_row(scenario, response['body'])
                rc, output = self.run_scene(test, scenario)
                self.assertEqual(rc, 4, output)
                self.assertNotIn('OK ' + scenario, output)
                rows = test.records()
                self.assertEqual(sum(row['lost_jobs'] for row in rows), 1)
                self.assertTrue(all(row['converged_unix'] is None for row in rows))

    def test_inj04_charges_the_loss_to_the_claim_that_lost_the_job(self):
        def late(test):
            body = json.loads(json.dumps(test.spec['readback'][-1]['body']))
            body['members'][2]['jobs'].clear()
            return {'body': body}
        test = self.script_with_last_read('INJ-04', late)
        rc, output = self.run_scene(test, 'INJ-04')
        self.assertEqual(rc, 4, output)
        self.assertEqual({row['claim']: row['lost_jobs'] for row in test.records()},
                         {test.claims[0]: 0, test.claims[1]: 0, test.claims[2]: 1})

    def test_inj05_control_job_loss_is_not_hidden_by_its_later_gate_job(self):
        # The isolation proof only needs the control's results and gate evidence.
        test = self.scene('INJ-05')
        test.after['members'][1]['jobs'] = [job for job in test.after['members'][1]['jobs']
                                            if job['job_id'] != 'job-claude']
        for response in test.spec['readback'][1:]:
            member = next(row for row in response['body']['members']
                          if row['claim'] == test.control)
            member['jobs'] = [job for job in member['jobs'] if job['job_id'] != 'job-claude']
        rc, output = self.run_scene(test, 'INJ-05')
        self.assertEqual(rc, 4, output)
        row, = test.records()
        self.assertIsNotNone(row['converged_unix'])
        self.assertEqual(row['lost_jobs'], 1)

    def test_unreadable_after_set_counts_every_job_and_never_passes(self):
        expected = {'INJ-04': 3, 'INJ-05': 2, 'INJ-10': 2}
        for scenario in self.SCENARIOS:
            with self.subTest(scenario=scenario):
                test = self.script_with_last_read(scenario, lambda test: {'rc': 1})
                rc, output = self.run_scene(test, scenario)
                self.assertEqual(rc, 4, output)
                self.assertIn('注入後 job 集合讀回失敗', output)
                self.assertNotIn('OK ' + scenario, output)
                rows = test.records()
                self.assertEqual(sum(row['lost_jobs'] for row in rows), expected.get(scenario, 1))
                self.assertFalse(any(row['witness_consistent'] for row in rows))

    def test_malformed_after_set_counts_every_job(self):
        test = self.script_with_last_read('INJ-06', lambda test: {'body': {'results': []}})
        rc, output = self.run_scene(test, 'INJ-06')
        self.assertEqual(rc, 4, output)
        self.assertEqual(test.records()[0]['lost_jobs'], 1)

    def test_difference_uses_job_and_attempt_and_ignores_new_attempts(self):
        driver = self.scene('INJ-06').module
        job = lambda name, attempt: dict(job_id=name, attempt=attempt, claim_id='c-' + name)
        before = {'jobs': [job('a', 1), job('b', 1)]}
        for after, lost in (([job('a', 1), job('a', 2), job('b', 1)], []),
                            ([job('a', 2), job('b', 1)], ['c-a']),
                            ([job('b', 1)], ['c-a']),
                            ([], ['c-a', 'c-b'])):
            with self.subTest(after=after):
                self.assertEqual(driver._lost_jobs(before, lambda: {'jobs': after}), (lost, None))
        members = {'members': [{'jobs': [job('a', 1)]}, {'jobs': [job('b', 1)]}]}
        self.assertEqual(driver._lost_jobs(members, lambda: {'members': [{'jobs': [job('b', 1)]}]}),
                         (['c-a'], None))

    def test_no_injection_has_nothing_to_compare_and_reads_nothing(self):
        driver = self.scene('INJ-06').module
        def unexpected():
            raise AssertionError('未注入不得讀回')
        self.assertEqual(driver._lost_jobs(None, unexpected), ([], None))

    def real_state(self):
        """Real migrations and real readback source behind docker exec; no docker involved."""
        temporary = tempfile.TemporaryDirectory()
        self.addCleanup(temporary.cleanup)
        root = Path(temporary.name)
        database = root / 'state.db'
        db = sqlite3.connect(database)
        for migration in sorted(MIGRATIONS.glob('*.sql')):
            db.executescript(migration.read_text(encoding='utf-8'))
        for job in ('job-a', 'job-b'):
            db.execute("INSERT INTO jobs(job_id,attempt,claim_id,stage_id,persona,agent_harness,agent_model,"
                       "shell,stage_contract_digest,input_manifest_digest,input_manifest_json,"
                       "skill_list_digest,reservation_id,state,created_seq) "
                       "VALUES(?,1,'claim-1','stage','builder','claude','m','bash','d','d','{}','d','r','terminal',1)",
                       (job,))
        db.commit()
        db.close()
        fake = root / 'bin' / 'docker'
        fake.parent.mkdir()
        fake.write_text(LOCAL_EXEC_DOCKER.replace('@PYTHON@', sys.executable)
                        .replace('@DATABASE@', repr(str(database))).replace('@RUNTIME@', repr(str(root / 'runtime'))))
        fake.chmod(0o700)
        env = {'PATH': str(fake.parent) + os.pathsep + os.defpath, 'THALA_CONTAINER': 'ci-injection'}
        return database, env, self.scene('INJ-06').module

    def test_real_schema_delete_is_measured_through_the_real_readback(self):
        database, env, driver = self.real_state()
        value = dict(claim='claim-1', scenario='INJ-06')
        stdout = io.StringIO()
        with patch.dict(os.environ, env, clear=True), contextlib.redirect_stdout(stdout):
            read = lambda: driver._container('ci-injection', 'readback', value)
            before = read()
            self.assertEqual(driver._lost_jobs(before, read), ([], None))
            os.environ['THALA_M5_INJ11_TAMPER'] = 'job'
            self.assertEqual(driver._lost_jobs(before, read), (['claim-1'], None))
        self.assertIn('OK jobs 刪列完成', stdout.getvalue())
        db = sqlite3.connect(database)
        self.addCleanup(db.close)
        self.assertEqual(db.execute('SELECT job_id FROM jobs').fetchall(), [('job-b',)])
        # The V1 trigger is back, exactly as it was, after the counterexample.
        with self.assertRaisesRegex(sqlite3.IntegrityError, 'V1: jobs append-only'):
            db.execute('DELETE FROM jobs')

    def test_failed_delete_leaves_no_marker_and_no_measured_loss(self):
        database, env, driver = self.real_state()
        value = dict(claim='claim-1', scenario='INJ-06')
        read = lambda: driver._container('ci-injection', 'readback', value)
        stdout = io.StringIO()
        with patch.dict(os.environ, env, clear=True), contextlib.redirect_stdout(stdout):
            before = read()
            for row in before['jobs']:
                row['job_id'] = 'absent'
            os.environ['THALA_M5_INJ11_TAMPER'] = 'job'
            lost, failure = driver._lost_jobs(before, read)
        self.assertNotIn('OK jobs 刪列完成', stdout.getvalue())
        self.assertIn('注入後 job 集合讀回失敗', failure)
        self.assertEqual(lost, ['claim-1'])
        db = sqlite3.connect(database)
        self.addCleanup(db.close)
        self.assertEqual(db.execute('SELECT count(*) FROM jobs').fetchone(), (2,))
        with self.assertRaisesRegex(sqlite3.IntegrityError, 'V1: jobs append-only'):
            db.execute('DELETE FROM jobs')


VALID_JOB_TAMPER_OUTPUT = 'OK jobs 刪列完成\nFAILED INJ-06 收斂檢查未通過，現場已保留\n'
VALID_JOB_RECORDS = [dict(scenario='selection_mismatch', claim='inject-inj-06-fixture',
                          lane_id='lane-INJ-06', precondition_met=True, converged_unix=123,
                          exit_gate='pass', lost_jobs=1, witness_consistent=False,
                          operator_audit_clean=True)]


class Inj11ScenarioSequenceTests(unittest.TestCase):
    def setUp(self):
        spec = importlib.util.spec_from_file_location('inj11_driver', DRIVER)
        self.module = importlib.util.module_from_spec(spec)
        spec.loader.exec_module(self.module)

    @staticmethod
    def records_for(scenario):
        kinds = {
            'INJ-01': 'core_kill', 'INJ-02': 'daemon_kill',
            'INJ-03': 'container_restart', 'INJ-04': 'hot_upgrade',
            'INJ-05': 'provider_config_corruption', 'INJ-06': 'selection_mismatch',
            'INJ-07': 'candidate_state_access', 'INJ-08': 'build_id_mismatch',
            'INJ-09': 'target_movement', 'INJ-10': 'c9_concurrent_claim',
        }
        count = 3 if scenario == 'INJ-04' else 1
        return [dict(scenario=kinds[scenario], claim=f'claim-{scenario}-{index}',
                     lane_id=f'lane-{scenario}', precondition_met=True,
                     converged_unix=123, exit_gate='pass', lost_jobs=0,
                     witness_consistent=True, operator_audit_clean=True)
                for index in range(count)]

    def dispatch(self, calls, failures=None):
        failures = failures or {}

        def run(release, test, case, *, evidence):
            calls.append(case)
            scenario = case[2:]
            evidence.update(records=self.records_for(scenario), driver_returncode=failures.get(case, 0),
                            output=f'output {case}', directory=f'/tmp/{case}')
            return failures.get(case, 0)

        return run

    def test_inj11_runs_exactly_ten_scenarios_in_order(self):
        calls, evidence = [], {}
        self.module.container_fixture = self.dispatch(calls)
        result = self.module._inj11_scenarios('release', 'test', evidence=evidence)
        self.assertEqual(result, 0)
        self.assertEqual(calls, [f'F-INJ-{index:02d}' for index in range(1, 11)])
        self.assertEqual(len(evidence['scenarios']), 10)
        self.assertEqual(len(evidence['records']), 12)

    def test_inj11_preserves_three_hot_upgrade_records(self):
        calls, evidence = [], {}
        self.module.container_fixture = self.dispatch(calls)
        self.module._inj11_scenarios('release', 'test', evidence=evidence)
        hot = next(item for item in evidence['scenarios'] if item['case'] == 'F-INJ-04')
        self.assertEqual(len(hot['records']), 3)
        self.assertEqual([row['claim'] for row in hot['records']],
                         ['claim-INJ-04-0', 'claim-INJ-04-1', 'claim-INJ-04-2'])
        self.assertEqual(len(evidence['records']), 12)

    def test_inj11_stops_before_next_scenario_on_any_failure(self):
        calls, evidence = [], {}
        failure = 'F-INJ-03'
        self.module.container_fixture = self.dispatch(calls, {failure: 1})
        result = self.module._inj11_scenarios('release', 'test', evidence=evidence)
        self.assertNotEqual(result, 0)
        self.assertEqual(calls, ['F-INJ-01', 'F-INJ-02', failure])
        self.assertEqual(len(evidence['scenarios']), 3)
        self.assertEqual(evidence['scenarios'][-1]['driver_returncode'], 1)
        self.assertEqual(evidence['scenarios'][-1]['directory'], '/tmp/F-INJ-03')

    def test_inj11_sqlite_update_changes_exactly_one_row(self):
        with tempfile.TemporaryDirectory() as temp_dir:
            temp_path = Path(temp_dir)
            db_path = temp_path / "state.db"
            conn = sqlite3.connect(db_path)
            conn.execute("CREATE TABLE state_witness (table_name TEXT PRIMARY KEY, expected_rows INTEGER)")
            conn.execute("INSERT INTO state_witness VALUES ('specs', 10)")
            conn.execute("INSERT INTO state_witness VALUES ('other', 5)")
            conn.commit()
            conn.close()

            bin_dir = temp_path / "bin"
            bin_dir.mkdir()
            fake_docker = bin_dir / "docker"
            fake_docker.write_text(f"""#!{sys.executable}
import os, sys, subprocess
argv = sys.argv[1:]
if argv[:2] == ['exec', '-i']:
    cmd_idx = argv.index('-c')
    script = argv[cmd_idx + 1]
    db_file = os.environ.get('THALA_STATE_DB')
    if db_file:
        script = script.replace('/state/state.db', db_file)
    res = subprocess.run([sys.executable, '-I', '-c', script], env=os.environ)
    sys.exit(res.returncode)
sys.exit(0)
""")
            fake_docker.chmod(0o755)

            test_env = {
                "PATH": str(bin_dir) + os.pathsep + os.environ.get("PATH", ""),
                "THALA_M5_INJ11_TAMPER": "1",
                "THALA_CONTAINER": "ci-injection",
                "THALA_STATE_DB": str(db_path),
            }
            stdout = io.StringIO()
            with patch.dict(os.environ, test_env, clear=True), contextlib.redirect_stdout(stdout):
                self.module._tamper_witness_once()

            # Verify the output marker
            output = stdout.getvalue()
            self.assertIn("OK state_witness 改列完成", output)

            # Verify exactly one row changed in sqlite
            conn = sqlite3.connect(db_path)
            cur = conn.cursor()
            cur.execute("SELECT expected_rows FROM state_witness WHERE table_name = 'specs'")
            self.assertEqual(cur.fetchone()[0], 11)
            cur.execute("SELECT expected_rows FROM state_witness WHERE table_name = 'other'")
            self.assertEqual(cur.fetchone()[0], 5)
            conn.close()

    def test_inj11_counterexample_requires_successful_tamper_and_real_mismatch(self):
        valid_tamper_output = (
            "OK state_witness 改列完成\n"
            "doctor witness mismatch: {\"kind\": \"state_witness_mismatch\", \"detail\": \"error: state witness 不符：specs\"}\n"
            "收斂檢查未通過\n"
        )
        valid_records = [dict(
            scenario='selection_mismatch',
            claim='inject-inj-06-fixture',
            lane_id='lane-INJ-06',
            precondition_met=True,
            converged_unix=123,
            exit_gate='pass',
            lost_jobs=0,
            witness_consistent=False,
            operator_audit_clean=True,
        )]

        def make_fixture(tamper_rc=0, driver_rc=4, output=valid_tamper_output, records=valid_records,
                         job_rc=0, job_driver_rc=4, job_output=VALID_JOB_TAMPER_OUTPUT,
                         job_records=VALID_JOB_RECORDS):
            def mock_fixture(release, test, case, *, evidence, tamper=False):
                if tamper == 'job':
                    evidence.update(driver_returncode=job_driver_rc, output=job_output,
                                    records=list(job_records), directory='/tmp/job-scene')
                    return job_rc
                if tamper:
                    evidence.update(
                        driver_returncode=driver_rc,
                        output=output,
                        records=list(records) if records is not None else [],
                        directory='/tmp/tamper-scene',
                    )
                    return tamper_rc
                evidence.update(
                    records=self.records_for(case[2:]),
                    driver_returncode=0,
                    output=f'output {case}',
                    directory=f'/tmp/{case}',
                )
                return 0
            return mock_fixture

        # 1. Baseline passes
        self.module.container_fixture = make_fixture()
        stdout = io.StringIO()
        with contextlib.redirect_stdout(stdout):
            rc = self.module.inj11_fixture('release', 'test', 'F-INJ-11')
        self.assertEqual(rc, 0, stdout.getvalue())
        self.assertIn("PASS F-INJ-11 m5_inj11_each_scenario_converges_exit_gate_witness_ops", stdout.getvalue())

        # 2. Missing successful tamper marker fails
        no_tamper_marker = valid_tamper_output.replace("OK state_witness 改列完成\n", "")
        self.module.container_fixture = make_fixture(output=no_tamper_marker)
        stdout = io.StringIO()
        with contextlib.redirect_stdout(stdout):
            rc = self.module.inj11_fixture('release', 'test', 'F-INJ-11')
        self.assertEqual(rc, 1)
        self.assertIn("FAIL F-INJ-11", stdout.getvalue())

        # 3. Missing real state_witness_mismatch evidence fails
        no_mismatch_output = (
            "OK state_witness 改列完成\n"
            "收斂檢查未通過\n"
        )
        self.module.container_fixture = make_fixture(output=no_mismatch_output)
        stdout = io.StringIO()
        with contextlib.redirect_stdout(stdout):
            rc = self.module.inj11_fixture('release', 'test', 'F-INJ-11')
        self.assertEqual(rc, 1)
        self.assertIn("FAIL F-INJ-11", stdout.getvalue())

        # 4. Wrong driver returncode (e.g. 0, 3, or non-4) fails
        for bad_rc in (0, 1, 3):
            with self.subTest(bad_rc=bad_rc):
                self.module.container_fixture = make_fixture(driver_rc=bad_rc)
                stdout = io.StringIO()
                with contextlib.redirect_stdout(stdout):
                    rc = self.module.inj11_fixture('release', 'test', 'F-INJ-11')
                self.assertEqual(rc, 1)
                self.assertIn("FAIL F-INJ-11", stdout.getvalue())

        # 5. Missing convergence failure message fails
        no_conv_msg = (
            "OK state_witness 改列完成\n"
            "doctor witness mismatch: {\"kind\": \"state_witness_mismatch\"}\n"
            "FAILED INJ-06 exit-gate 未通過，現場已保留\n"
        )
        self.module.container_fixture = make_fixture(output=no_conv_msg)
        stdout = io.StringIO()
        with contextlib.redirect_stdout(stdout):
            rc = self.module.inj11_fixture('release', 'test', 'F-INJ-11')
        self.assertEqual(rc, 1)

        # 6. The job counterexample needs the real delete and a measured loss in its JSONL
        for bad in (dict(job_rc=1), dict(job_driver_rc=0), dict(job_driver_rc=3),
                    dict(job_output=VALID_JOB_TAMPER_OUTPUT.replace('OK jobs 刪列完成\n', '')),
                    dict(job_output='OK jobs 刪列完成\n'), dict(job_records=[]),
                    dict(job_records=[dict(VALID_JOB_RECORDS[0], lost_jobs=0)]),
                    dict(job_records=[dict(VALID_JOB_RECORDS[0], lost_jobs=2)]),
                    dict(job_records=[dict(VALID_JOB_RECORDS[0], lost_jobs=True)]),
                    dict(job_records=[dict(VALID_JOB_RECORDS[0], exit_gate='fail')]),
                    dict(job_records=[dict(VALID_JOB_RECORDS[0], scenario='core_kill')])):
            with self.subTest(bad=bad):
                self.module.container_fixture = make_fixture(**bad)
                stdout = io.StringIO()
                with contextlib.redirect_stdout(stdout):
                    rc = self.module.inj11_fixture('release', 'test', 'F-INJ-11')
                self.assertEqual(rc, 1)
                self.assertIn('FAIL F-INJ-11', stdout.getvalue())

        # 7. Invalid record fields (witness_consistent=True, lost_jobs!=0, exit_gate!='pass', etc.) fail
        for mutator in (
            lambda r: r.update(witness_consistent=True),
            lambda r: r.update(exit_gate='fail'),
            lambda r: r.update(lost_jobs=1),
            lambda r: r.update(operator_audit_clean=False),
            lambda r: r.update(scenario='core_kill'),
        ):
            bad_rec = dict(valid_records[0])
            mutator(bad_rec)
            self.module.container_fixture = make_fixture(records=[bad_rec])
            stdout = io.StringIO()
            with contextlib.redirect_stdout(stdout):
                rc = self.module.inj11_fixture('release', 'test', 'F-INJ-11')
            self.assertEqual(rc, 1)

    def test_inj11_counterexample_keeps_scene_and_stops_driver(self):
        calls = []

        def mock_fixture(release, test, case, *, evidence, tamper=False):
            calls.append((case, tamper))
            if tamper == 'job':
                evidence.update(directory='/tmp/test-job', driver_returncode=4,
                                output=VALID_JOB_TAMPER_OUTPUT, records=list(VALID_JOB_RECORDS))
                return 0
            scene_dir = Path(f"/tmp/test-{case}-{'tamper' if tamper else 'normal'}")
            evidence.update(
                directory=str(scene_dir),
                output=(
                    "OK state_witness 改列完成\n"
                    "doctor witness mismatch: {\"kind\": \"state_witness_mismatch\", \"detail\": \"specs\"}\n"
                    "收斂檢查未通過\n"
                ) if tamper else f"output {case}",
                driver_returncode=4 if tamper else 0,
                records=[dict(
                    scenario='selection_mismatch',
                    claim='claim-tamper',
                    lane_id='lane-tamper',
                    precondition_met=True,
                    converged_unix=123,
                    exit_gate='pass',
                    lost_jobs=0,
                    witness_consistent=False,
                    operator_audit_clean=True,
                )] if tamper else self.records_for(case[2:]),
            )
            return 0

        self.module.container_fixture = mock_fixture
        stdout = io.StringIO()
        with contextlib.redirect_stdout(stdout):
            rc = self.module.inj11_fixture('release', 'test', 'F-INJ-11')
        self.assertEqual(rc, 0, stdout.getvalue())
        self.assertIn("PASS F-INJ-11 m5_inj11_each_scenario_converges_exit_gate_witness_ops", stdout.getvalue())

        # Verify calls: 10 positive cases, then exactly the two tamper counterexample cases
        self.assertEqual([c[0] for c in calls[:10]], [f"F-INJ-{i:02d}" for i in range(1, 11)])
        self.assertFalse(any(c[1] for c in calls[:10]))
        self.assertEqual(calls[10:], [('F-INJ-06', True), ('F-INJ-06', 'job')])  # Never reruns a driver

SMOKE = Path(__file__).with_name("m5_probe_sampler_smoke.py")
PROBE_OK = '{"attempts":0,"denied":0,"leaked":0,"residue_found":false}'


class ProbeSamplerSmokeTests(unittest.TestCase):
    """m5_wp18_probe_sampler_smoke: fake docker only, argv shape and rc mapping."""

    def load(self):
        spec = importlib.util.spec_from_file_location("m5_probe_sampler_smoke", SMOKE)
        module = importlib.util.module_from_spec(spec)
        spec.loader.exec_module(module)
        return module

    def run_main(self, replies, extra=None):
        module = self.load()
        calls = []
        def fake_run(argv, **kwargs):
            calls.append((argv, kwargs.get("input")))
            code, out = replies[len(calls) - 1]
            return SimpleNamespace(returncode=code, stdout=out, stderr="")
        with tempfile.TemporaryDirectory() as tmp:
            out = Path(tmp) / "nested" / "smoke.json"
            args = ["--release", "rel:tag", "--container", "box", "--out", str(out)]
            with patch.object(module.subprocess, "run", side_effect=fake_run), \
                    contextlib.redirect_stdout(io.StringIO()), contextlib.redirect_stderr(io.StringIO()):
                rc = module.main(args + (extra or []))
            text = out.read_text(encoding="utf-8") if out.exists() else None
        return rc, calls, text

    def test_all_checks_pass(self):
        rc, calls, text = self.run_main([
            (0, PROBE_OK), (2, ""), (3, '{"verdict":"refused"}')])
        self.assertEqual(rc, 0)
        self.assertEqual(len(calls), 3)
        self.assertEqual(calls[0][0], ["docker", "exec", "-i", "--user", "thala-core", "box",
                                       "/opt/thala/bin/thala-isolation-probe"])
        self.assertEqual(calls[0][1], '{"peers":[],"self_dirs":[]}')
        self.assertEqual(calls[1][0][-4:], ["thala", "thala", "health", "--quiet"])
        self.assertNotIn("--version", calls[1][0])
        self.assertEqual(calls[2][0][-4:], ["thala", "thala", "doctor", "--exit-gate"])
        self.assertTrue(text.endswith("\n") and text.count("\n") == 1)
        self.assertEqual(json.loads(text), {
            "fixture": "m5_wp18_probe_sampler_smoke", "probe_rc": 0, "probe_keys_ok": True,
            "health_rc": 2, "doctor_json_ok": True, "passed": True})

    def test_each_failed_check_exits_4_with_passed_false(self):
        good = [(0, PROBE_OK), (0, ""), (0, '{"verdict":"ok"}')]
        cases = {
            "probe_rc": (0, (1, PROBE_OK)),
            "probe_extra_key": (0, (0, '{"attempts":0,"denied":0,"leaked":0,"residue_found":false,"x":1}')),
            "probe_missing_key": (0, (0, '{"attempts":0,"denied":0,"leaked":0}')),
            "probe_attempts": (0, (0, '{"attempts":2,"denied":0,"leaked":0,"residue_found":false}')),
            "probe_not_json": (0, (0, "not json")),
            "health_unhealthy": (1, (1, "")),
            "health_usage_error": (1, (2 + 1, "")),
            "health_exec_failed": (1, (125, "")),
            "doctor_rc": (2, (1, '{"verdict":"ok"}')),
            "doctor_not_json": (2, (0, "oops")),
            "doctor_no_verdict": (2, (0, '{"other":1}')),
        }
        for name, (index, reply) in cases.items():
            replies = list(good)
            replies[index] = reply
            rc, _calls, text = self.run_main(replies)
            self.assertEqual(rc, 4, name)
            self.assertIs(json.loads(text)["passed"], False, name)

    def test_usage_error_exits_2(self):
        module = self.load()
        with contextlib.redirect_stderr(io.StringIO()):
            self.assertEqual(module.main(["--release", "r"]), 2)

    def test_fault_gate_entry_and_recorded_command(self):
        module = SimpleNamespace()
        spec = importlib.util.spec_from_file_location("m5_fault_gate_smoke", FAULT_GATE)
        module = importlib.util.module_from_spec(spec)
        spec.loader.exec_module(module)
        with patch.dict(os.environ, {"THALA_M5_EXIT_DIR": "/exit", "THALA_CONTAINER": "box"}):
            argv, entry = module.rc_entry_command("m5_wp18_probe_sampler_smoke", "rel:tag", "t:tag")
            recorded = module._rc_recorded_command("m5_wp18_probe_sampler_smoke", "rel:tag", "t:tag", "")
        self.assertEqual(entry, "m5_probe_sampler_smoke.py")
        self.assertEqual(argv[3:], ["--release", "rel:tag", "--container", "box",
                                    "--out", "/exit/rc-subset-details/probe-sampler-smoke.json"])
        self.assertEqual(recorded[:3], ["python3", "-I", "m5_probe_sampler_smoke.py"])
        self.assertEqual(module._rc_fixtures("x rc_subset_fixtures=F-CT6,m5_wp18_probe_sampler_smoke"),
                         ["F-CT6", "m5_wp18_probe_sampler_smoke"])
        self.assertIsNone(module._rc_fixtures("x rc_subset_fixtures=m5_wp18_other"))

    def test_m5_sh_dispatch_lists_the_fixture(self):
        text = Path(__file__).with_name("m5.sh").read_text(encoding="utf-8")
        self.assertIn("[m5_wp18_probe_sampler_smoke]=", text)
        self.assertIn("m5_probe_sampler_smoke.py", text)


if __name__ == "__main__":
    unittest.main()
