#!/usr/bin/env python3
"""M5 WP17 fault-gate container fixture for F-INJ-13 (spec §11.3 D-27, Q-B11 (a)).

host/inside split as in docker/tests/wp14.py; only the host invokes Docker.
The host pins the ci-release image by id and starts it through its normal
entrypoint (tini -> thala-init -> daemon -> Core, image-owned default config,
fake harness) on fresh temporary volumes. As in wp14, the first boot only
initializes the volumes; the container is stopped, a one-off container seeds
the managed repo that Core and doctor open, and the second boot waits for a
live Core. `pause` then makes Core absent: like wp14b_cases.pause_core it holds
the SQLite write lock and SIGSTOPs Core, and with it the daemon that hosts the
monitor, so neither is frozen inside a write. `inside` runs the product
`thala status --json` and `thala doctor --json` as the Core UID: both must exit
0, status must report degraded=true, doctor must return a DoctorView (it has no
marker field yet: doctor_marker=absent), and state.db mtime and PRAGMA
data_version must not change across either call. PASS is printed only after
every step succeeded; any missing docker, failed step, timeout or cleanup
failure is FAIL, and owned containers and volumes are always removed.
"""

from __future__ import annotations

import argparse
import contextlib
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
import uuid

FIXTURE_CASES = {
    "F-INJ-13": "m5_inj13_status_doctor_degrade_read_only_when_core_absent",
}
RELEASE_FLAVOR = "ci-release"
# Container layout of the image-owned default config (docker/generate-default-config.py).
CORE = 23003  # docker/uids.env THALA_CORE_UID
CONFIG = "/etc/thala/daemon.json"
THALA = "/opt/thala/bin/thala"
GIT = "/usr/bin/git"
STATE_DIR = Path("/state")
VOLUME_ROOT = Path("/")
VOLUMES = ("state", "git", "claim", "releases")
REPO = Path("/git/repo")
RELEASE_CORE = Path("/releases/current/thala-core")
FAKE_HARNESS = Path("/opt/harness/libexec/thala-fake-harness")
# The product CLI and git run as the Core UID (wp14.core); None keeps the caller.
CLI_USER: int | None = CORE
CLI_HOME = "/tmp"
CONTAINER_TIMEOUT_S = 120
CLEANUP_TIMEOUT_S = 60
STOP_GRACE_S = 55
READY_TIMEOUT_S = 180
READY_POLL_S = 1.0
CLI_TIMEOUT_S = 45
PAUSE_TIMEOUT_S = 10
NOT_READY = 3
# Same capability set as the production runtime (wp14.Runtime.start, M4 O-16).
CAPABILITIES = ("--cap-add=DAC_OVERRIDE", "--cap-add=SETUID", "--cap-add=SETGID",
                "--cap-add=CHOWN", "--cap-add=FOWNER", "--cap-add=KILL")
# Only these variables reach docker; HOME is a temporary directory (wp14.py).
DOCKER_ENVIRONMENT = ("PATH", "DOCKER_HOST", "DOCKER_CONTEXT", "XDG_RUNTIME_DIR")
IMAGE_ID = re.compile(r"sha256:[0-9a-f]{64}")
# Holds the write lock while Core and daemon stop (wp14b_cases.pause_core).
LOCK_HOLDER = r'''
import sqlite3, sys
connection = sqlite3.connect("file:" + sys.argv[1] + "?mode=rw", uri=True,
                             timeout=float(sys.argv[2]), isolation_level=None)
connection.execute("BEGIN IMMEDIATE")
print("LOCKED", flush=True)
sys.stdin.readline()
connection.execute("ROLLBACK")
connection.close()
'''


class _Failure(Exception):
    pass


def _ensure_case(case: str) -> str:
    if case not in FIXTURE_CASES:
        raise ValueError(f"unsupported case: {case}")
    return case


def _success(case: str, mode: str) -> str:
    return f"OK {case} {mode}"


def _not_implemented(case: str, mode: str) -> int:
    print(f"FAILED {case} not_implemented mode={mode}", flush=True)
    return 4


# --- container side (runs as root through docker exec / docker run) ---

def _as_core() -> dict:
    if CLI_USER is None:
        return {}
    return {"user": CLI_USER, "group": CLI_USER, "extra_groups": []}


def _core_env() -> dict:
    return {"PATH": "/opt/thala/bin:/usr/bin:/bin", "HOME": CLI_HOME, "LANG": "C.UTF-8",
            "THALA_CONFIG": CONFIG, "GIT_CONFIG_NOSYSTEM": "1", "GIT_CONFIG_GLOBAL": "/dev/null"}


def _core_run(*args: str) -> subprocess.CompletedProcess:
    return subprocess.run(args, env=_core_env(), cwd="/", text=True, capture_output=True,
                          stdin=subprocess.DEVNULL, timeout=CLI_TIMEOUT_S, check=False, **_as_core())


def _thala(*args: str) -> subprocess.CompletedProcess:
    return _core_run(THALA, "--config", CONFIG, *args)


def _read_json(path: Path) -> dict:
    try:
        value = json.loads(path.read_text(encoding="utf-8"))
    except (OSError, ValueError):
        raise _Failure(f"{path.name} 無法讀取") from None
    if not isinstance(value, dict):
        raise _Failure(f"{path.name} 內容無法判讀")
    return value


def _process_state(name: str, pid: object) -> str:
    """/proc State letter of a live `name` process (argv[0] as Command::new spawns it)."""
    if not isinstance(pid, int) or isinstance(pid, bool) or pid <= 1:
        raise _Failure(f"{name} pid 無法判讀")
    try:
        argv0 = Path(f"/proc/{pid}/cmdline").read_bytes().split(b"\0")[0]
        status = Path(f"/proc/{pid}/status").read_text(encoding="utf-8")
    except OSError:
        raise _Failure(f"{name}（pid {pid}）不在") from None
    if os.path.basename(os.fsdecode(argv0)) != name:
        raise _Failure(f"pid {pid} 不是 {name}")
    state = re.search(r"^State:\s+(\S)", status, re.MULTILINE)
    if state is None or state[1] in ("Z", "X"):
        raise _Failure(f"{name}（pid {pid}）已結束")
    return state[1]


def _runtime_pids() -> dict:
    # Core first: pause stops Core before the daemon that hosts the monitor.
    return {"thala-core": _read_json(STATE_DIR / "core-runtime.json").get("pid"),
            "thala-daemon": _read_json(STATE_DIR / "daemon-ready.json").get("daemon_pid")}


def _live_runtime() -> dict:
    pids = _runtime_pids()
    for name, pid in pids.items():
        if _process_state(name, pid) == "T":
            raise _Failure(f"{name}（pid {pid}）已暫停")
    return pids


def _stopped_runtime() -> dict:
    pids = _runtime_pids()
    for name, pid in pids.items():
        if _process_state(name, pid) != "T":
            raise _Failure(f"{name}（pid {pid}）未暫停，Core 仍在")
    return pids


def _daemon_ready() -> None:
    ready = STATE_DIR / "daemon-ready.json"
    if not ready.is_file() or ready.stat().st_size == 0:
        raise _Failure("daemon-ready.json 尚未寫入")
    if not RELEASE_CORE.is_file() or not os.access(RELEASE_CORE, os.X_OK):
        raise _Failure("builtin release 尚未就位")
    health = _thala("health", "--quiet")
    if health.returncode:
        raise _Failure(f"thala health 退出碼 {health.returncode}")


def _probe(case: str, mode: str, check) -> int:
    case = _ensure_case(case)
    try:
        check()
    except (_Failure, OSError, subprocess.SubprocessError) as reason:
        print(f"WAIT {case} {mode} {reason}", flush=True)
        return NOT_READY
    print(_success(case, mode), flush=True)
    return 0


def init_ready(case: str = "F-INJ-13") -> int:
    """First boot: fresh volume initialization finished and the daemon is healthy."""
    return _probe(case, "init-ready", _daemon_ready)


def core_ready(case: str = "F-INJ-13") -> int:
    """Second boot: healthy daemon plus a live Core that has ticked since it started."""
    def check():
        _daemon_ready()
        _live_runtime()
        runtime = (STATE_DIR / "core-runtime.json").stat().st_mtime_ns
        tick = STATE_DIR / "core-tick.json"
        if not tick.is_file() or tick.stat().st_mtime_ns < runtime:
            raise _Failure("Core 尚未完成 tick")
    return _probe(case, "core-ready", check)


def _run_mode(case: str, mode: str, body) -> int:
    case = _ensure_case(case)
    try:
        details = body()
    except _Failure as failure:
        print(f"FAILED {case} {mode}: {failure}", flush=True)
        return 1
    except (OSError, ValueError, sqlite3.Error, subprocess.SubprocessError) as error:
        print(f"FAILED {case} {mode}: {type(error).__name__}: {error}", flush=True)
        return 1
    if details:
        print(f"{case} {details}", flush=True)
    print(_success(case, mode), flush=True)
    return 0


def _chown(path: Path) -> None:
    if CLI_USER is not None:
        os.chown(path, CLI_USER, CLI_USER)


def prepare(case: str = "F-INJ-13") -> int:
    """One-off container after the first boot: seed the managed repo (wp14.inside_prepare)."""
    def body():
        markers = [_read_json(VOLUME_ROOT / name / "volume-set.json") for name in VOLUMES]
        if not all(marker.get("format_version") == 1 and marker.get("state") == "complete"
                   for marker in markers) or len({marker.get("key") for marker in markers}) != 1:
            raise _Failure("volume 初始化未完成")
        if not RELEASE_CORE.is_file():
            raise _Failure("builtin release 尚未就位")
        if os.path.lexists(REPO):
            raise _Failure("受管 repo 已存在，volume 不是全新的")
        REPO.mkdir(mode=0o755)
        _chown(REPO)

        def git(*args):
            result = _core_run(GIT, "-C", str(REPO), *args)
            if result.returncode:
                raise _Failure(f"git {args[0]} 失敗：{result.stderr.strip()[-200:]}")

        git("init", "-q", "-b", "main")
        git("config", "user.name", "Thala fixture")
        git("config", "user.email", "fixture@example.invalid")
        (REPO / "input.txt").write_text("M5 F-INJ-13 fixture\n", encoding="utf-8")
        _chown(REPO / "input.txt")
        git("add", "input.txt")
        git("commit", "-q", "-m", "F-INJ-13 fixture input")
        for name in ("worktrees", "logs"):
            path = REPO / ".git" / name
            path.mkdir(exist_ok=True)
            _chown(path)
        return None
    return _run_mode(case, "prepare", body)


def _wait_stopped(pids: dict) -> None:
    deadline = time.monotonic() + PAUSE_TIMEOUT_S
    while any(_process_state(name, pid) != "T" for name, pid in pids.items()):
        if time.monotonic() >= deadline:
            raise _Failure("Core 或 daemon 未進入暫停狀態")
        time.sleep(0.01)


def pause(case: str = "F-INJ-13") -> int:
    """Make Core absent: SIGSTOP Core and its daemon while holding the write lock."""
    def body():
        pids = _live_runtime()
        holder = subprocess.Popen(
            [sys.executable, "-I", "-c", LOCK_HOLDER, str(STATE_DIR / "state.db"), str(PAUSE_TIMEOUT_S)],
            stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True,
            env={"PATH": "/usr/bin:/bin", "LANG": "C.UTF-8"}, cwd="/", **_as_core())
        try:
            if holder.stdout.readline() != "LOCKED\n":
                raise _Failure("無法取得 state.db 寫入鎖")
            stopped = []
            try:
                for pid in pids.values():
                    os.kill(pid, signal.SIGSTOP)
                    stopped.append(pid)
                _wait_stopped(pids)
            except BaseException:
                for pid in stopped:
                    with contextlib.suppress(OSError):
                        os.kill(pid, signal.SIGCONT)
                raise
        finally:
            try:
                holder.communicate("\n", timeout=PAUSE_TIMEOUT_S)
            except subprocess.TimeoutExpired:
                holder.kill()
                holder.communicate()
        if holder.returncode:
            raise _Failure("state.db 寫入鎖釋放失敗")
        return " ".join(f"paused {name}={pid}" for name, pid in pids.items())
    return _run_mode(case, "pause", body)


def _json_object(result: subprocess.CompletedProcess, command: str) -> dict:
    if result.returncode:
        raise _Failure(f"{command} 退出碼 {result.returncode}：{result.stderr.strip()[-200:]}")
    try:
        value = json.loads(result.stdout)
    except ValueError:
        raise _Failure(f"{command} 輸出不是 JSON") from None
    if not isinstance(value, dict):
        raise _Failure(f"{command} 輸出不是 JSON 物件")
    return value


def inside(case: str = "F-INJ-13") -> int:
    """With Core absent, status/doctor must degrade to a direct read and write nothing."""
    def body():
        if not FAKE_HARNESS.is_file():
            raise _Failure("image 沒有 fake harness")
        pids = _stopped_runtime()
        state_db = STATE_DIR / "state.db"
        with contextlib.closing(sqlite3.connect(f"file:{state_db}?mode=ro", uri=True, timeout=5,
                                                isolation_level=None)) as observer:
            def unchanged(before, command):
                version = observer.execute("PRAGMA data_version").fetchone()[0]
                if version != before[0]:
                    raise _Failure(f"{command} 期間 state.db 有寫入（data_version 改變）")
                if state_db.stat().st_mtime_ns != before[1]:
                    raise _Failure(f"{command} 期間 state.db 的 mtime 改變")

            before = (observer.execute("PRAGMA data_version").fetchone()[0], state_db.stat().st_mtime_ns)
            status = _json_object(_thala("status", "--json"), "thala status --json")
            if status.get("degraded") is not True:
                raise _Failure("thala status --json 未標示 degraded=true")
            unchanged(before, "thala status")
            doctor = _json_object(_thala("doctor", "--json"), "thala doctor --json")
            if not isinstance(doctor.get("entries"), list):
                raise _Failure("thala doctor --json 未回傳 DoctorView")
            # DoctorView has no degradation marker field yet; when one appears it must be set.
            if "degraded" in doctor and doctor["degraded"] is not True:
                raise _Failure("thala doctor --json 的 degraded 標示不是 true")
            marker = "present" if "degraded" in doctor else "absent"
            unchanged(before, "thala doctor")
        if _stopped_runtime() != pids:
            raise _Failure("量測期間 Core 或 daemon 身分改變")
        return f"status_degraded=true doctor_marker={marker} state_db=unchanged"
    return _run_mode(case, "inside", body)


# --- host side ---

def _interrupt(*_):
    raise KeyboardInterrupt()


def _docker(docker: str, env: dict, *args: str, timeout: float | None = None):
    return subprocess.run([docker, *args], env=env, text=True,
                          timeout=CONTAINER_TIMEOUT_S if timeout is None else timeout,
                          capture_output=True, stdin=subprocess.DEVNULL, check=False)


def _pin_release(docker: str, env: dict, release: str) -> tuple[str, str]:
    # Same pin as m5.sh: the image must be ci-release; every run then uses the
    # inspected image id, never the mutable tag.
    result = _docker(docker, env, "image", "inspect", release)
    if result.returncode:
        print(result.stderr, end="", file=sys.stderr, flush=True)
        raise _Failure(f"release image 檢查失敗（退出碼 {result.returncode}）")
    try:
        record = json.loads(result.stdout)[0]
        image_id = record["Id"]
        flavor = ((record.get("Config") or {}).get("Labels") or {}).get("thala.flavor")
    except (ValueError, LookupError, TypeError, AttributeError):
        raise _Failure("release image 檢查輸出無法判讀") from None
    if not isinstance(image_id, str) or not IMAGE_ID.fullmatch(image_id):
        raise _Failure("release image id 無法判讀")
    if flavor != RELEASE_FLAVOR:
        raise _Failure(f"release image 的 thala.flavor 不是 {RELEASE_FLAVOR}")
    return image_id, flavor


class _Run:
    """Owned containers and volumes of one host run; cleanup removes all of them."""

    def __init__(self, docker: str, env: dict, case: str):
        self.docker, self.env, self.case = docker, env, case
        self.name = f"thala-m5-{case.lower()}-{uuid.uuid4().hex[:12]}"
        self.source = Path(__file__).read_text(encoding="utf-8")
        self.containers: list[str] = []
        self.volumes: list[str] = []
        self.mounts: list[str] = []

    def dock(self, *args: str) -> subprocess.CompletedProcess:
        return _docker(self.docker, self.env, *args)

    @staticmethod
    def check(result: subprocess.CompletedProcess, step: str) -> None:
        if result.returncode:
            print(result.stdout + result.stderr, end="", file=sys.stderr, flush=True)
            raise _Failure(f"{step}失敗（退出碼 {result.returncode}）")

    def expect(self, result: subprocess.CompletedProcess, mode: str, step: str) -> None:
        print(result.stdout + result.stderr, end="", file=sys.stderr, flush=True)
        if result.returncode:
            raise _Failure(f"{step}失敗（退出碼 {result.returncode}）")
        if result.stdout.splitlines().count(_success(self.case, mode)) != 1:
            raise _Failure(f"{step}未回報成功")

    def exec(self, mode: str) -> subprocess.CompletedProcess:
        return self.dock("exec", "--user", "0", self.name, "python3", "-I", "-c", self.source,
                         mode, "--case", self.case)

    def boot(self, image_id: str) -> None:
        # Production entrypoint and default config; only the volumes are temporary.
        self.containers.append(self.name)
        self.check(self.dock("run", "-d", "--name", self.name, "--network", "none", "--read-only",
                             "--cap-drop=ALL", *CAPABILITIES, "--security-opt=no-new-privileges",
                             "--pids-limit", "4096", "--tmpfs", "/run/thala:rw,nosuid,nodev,mode=0755",
                             "--tmpfs", "/tmp:rw,exec,nosuid,nodev,mode=1777", *self.mounts,
                             "--env", "THALA_CONFIG=" + CONFIG, image_id),
                   "以 image 入口啟動容器")

    def wait(self, mode: str) -> None:
        deadline = time.monotonic() + READY_TIMEOUT_S
        while True:
            result = self.exec(mode)
            if result.returncode != NOT_READY:
                self.expect(result, mode, f"{mode} 探測")
                return
            if time.monotonic() >= deadline:
                print(result.stdout + result.stderr, end="", file=sys.stderr, flush=True)
                raise _Failure(f"{mode} 逾時（{READY_TIMEOUT_S} 秒）")
            time.sleep(READY_POLL_S)

    def drive(self, image_id: str) -> str:
        for kind in VOLUMES:
            volume = f"{self.name}-{kind}"
            self.volumes.append(volume)
            self.check(self.dock("volume", "create", volume), "建立暫存 volume")
            self.mounts += ["--mount", f"type=volume,src={volume},dst=/{kind}"]
        # First boot on empty volumes: the product performs fresh initialization.
        self.boot(image_id)
        self.wait("init-ready")
        self.check(self.dock("stop", "-t", str(STOP_GRACE_S), self.name), "停止初始化容器")
        self.check(self.dock("rm", self.name), "移除初始化容器")
        prepare_name = self.name + "-prepare"
        self.containers.append(prepare_name)
        self.expect(self.dock("run", "--rm", "--name", prepare_name, "--network", "none", "--read-only",
                              "--user", "0", "--cap-drop=ALL", *CAPABILITIES,
                              "--security-opt=no-new-privileges",
                              "--tmpfs", "/tmp:rw,nosuid,nodev,mode=1777", *self.mounts,
                              "--entrypoint", "python3", image_id, "-I", "-c", self.source,
                              "prepare", "--case", self.case),
                    "prepare", "準備受管 repo")
        self.boot(image_id)
        self.wait("core-ready")
        self.expect(self.exec("pause"), "pause", "暫停 Core")
        result = self.exec("inside")
        self.expect(result, "inside", "容器內 inside")
        markers = re.findall(r"\bdoctor_marker=(\S+)", result.stdout)
        if len(markers) != 1 or markers[0] not in ("absent", "present"):
            raise _Failure("容器內 inside 未回報 doctor_marker")
        return markers[0]

    def diagnostics(self) -> None:
        if self.name not in self.containers:
            return
        with contextlib.suppress(OSError, subprocess.SubprocessError):
            result = _docker(self.docker, self.env, "logs", "--tail", "120", self.name,
                             timeout=CLEANUP_TIMEOUT_S)
            print(result.stdout + result.stderr, end="", file=sys.stderr, flush=True)

    def cleanup(self) -> list[str]:
        errors = []
        for name in dict.fromkeys(self.containers):
            try:
                result = _docker(self.docker, self.env, "rm", "-f", name, timeout=CLEANUP_TIMEOUT_S)
            except (OSError, subprocess.SubprocessError):
                errors.append("容器清理失敗")
                continue
            if result.returncode and "No such container" not in result.stderr:
                print(result.stderr, end="", file=sys.stderr, flush=True)
                errors.append("容器清理失敗")
        for volume in self.volumes:
            try:
                result = _docker(self.docker, self.env, "volume", "rm", volume, timeout=CLEANUP_TIMEOUT_S)
            except (OSError, subprocess.SubprocessError):
                errors.append("volume 清理失敗")
                continue
            if result.returncode and "no such volume" not in result.stderr.lower():
                print(result.stderr, end="", file=sys.stderr, flush=True)
                errors.append("volume 清理失敗")
        return errors


def host(release: str, test: str, case: str = "F-INJ-13") -> int:
    """Host-side driver: PASS only after the container really ran `inside`."""
    case = _ensure_case(case)
    if not release or not test:
        raise ValueError("host fixture requires both release and test image identifiers")
    label = f"{case} {FIXTURE_CASES[case]}"
    docker = shutil.which("docker")
    if docker is None:
        print(f"FAIL {label}: 找不到 docker", flush=True)
        return 1
    work = Path(tempfile.mkdtemp(prefix="thala-m5-"))
    env = {key: value for key, value in os.environ.items() if key in DOCKER_ENVIRONMENT}
    env.update(HOME=str(work), LANG="C.UTF-8", PYTHONDONTWRITEBYTECODE="1")
    run = _Run(docker, env, case)
    failures = []
    # KeyboardInterrupt (and SIGTERM) still remove the owned resources (wp14.py).
    previous = signal.signal(signal.SIGTERM, _interrupt)
    try:
        image_id, flavor = _pin_release(docker, env, release)
        marker = run.drive(image_id)
    except _Failure as failure:
        failures.append(str(failure))
    except subprocess.TimeoutExpired as error:
        failures.append(f"docker 命令逾時（{error.timeout} 秒）")
    except (OSError, subprocess.SubprocessError):
        failures.append("無法執行 docker 或讀取 fixture")
    finally:
        try:
            if failures:
                run.diagnostics()
            failures.extend(run.cleanup())
        finally:
            signal.signal(signal.SIGTERM, previous)
            shutil.rmtree(work, ignore_errors=True)
    if failures:
        print(f"FAIL {label}: {'；'.join(failures)}", flush=True)
        return 1
    print(f"PASS {label} image_id={image_id} flavor={flavor} test={test} doctor_marker={marker}",
          flush=True)
    return 0


CONTAINER_MODES = {"init-ready": init_ready, "prepare": prepare, "core-ready": core_ready,
                   "pause": pause, "inside": inside}


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(
        description=__doc__,
        allow_abbrev=False,
    )
    subparsers = parser.add_subparsers(dest="mode")

    host_parser = subparsers.add_parser("host", help="host-side case driver")
    host_parser.add_argument("release")
    host_parser.add_argument("test")
    host_parser.add_argument("--case", default="F-INJ-13")

    for mode in CONTAINER_MODES:
        container_parser = subparsers.add_parser(mode, help="container-side step (root in the container)")
        container_parser.add_argument("--case", default="F-INJ-13")

    status_parser = subparsers.add_parser("status", help="degraded status check (not implemented)")
    status_parser.add_argument("--json", action="store_true")
    status_parser.add_argument("--state-db", default=os.environ.get("THALA_STATE_DB", str(STATE_DIR / "state.db")))

    doctor_parser = subparsers.add_parser("doctor", help="degraded doctor check (not implemented)")
    doctor_parser.add_argument("--json", action="store_true")
    doctor_parser.add_argument("--state-db", default=os.environ.get("THALA_STATE_DB", str(STATE_DIR / "state.db")))

    args = parser.parse_args(argv)
    if args.mode == "host":
        return host(args.release, args.test, args.case)
    if args.mode in CONTAINER_MODES:
        return CONTAINER_MODES[args.mode](args.case)
    if args.mode in ("status", "doctor"):
        return _not_implemented("F-INJ-13", args.mode)

    parser.print_help(file=sys.stderr)
    return 2


if __name__ == "__main__":
    try:
        raise SystemExit(main())
    except ValueError as error:
        print(f"FAILED {error}", file=sys.stderr)
        raise SystemExit(2)
    except OSError as error:
        print(f"FAILED {error}", file=sys.stderr)
        raise SystemExit(4)
