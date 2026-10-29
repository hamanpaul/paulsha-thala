#!/usr/bin/env python3
"""M5 WP17 fault-gate container fixture for the Core-absent degradation case.

This file mirrors the host/inside split used by docker/tests/wp14.py. The host
side pins the release image, runs this file's `inside` mode in a one-off
container whose image entrypoint (tini -> thala-init -> Core) never starts, and
reports PASS only when that container exits 0 with the inside success line.
Any missing docker, start failure, timeout or cleanup failure is FAIL.

The inside check (product `status`/`doctor` degrading to a read-only SQLite
direct read and marking it while Core is absent) is not implemented yet, so
`inside` and the former simulated `status`/`doctor` modes always FAIL.
Unimplemented never counts as PASS (spec §12).
"""

from __future__ import annotations

import argparse
import json
import os
from pathlib import Path
import re
import shutil
import signal
import subprocess
import sys
import tempfile
import uuid

FIXTURE_CASES = {
    "F-INJ-13": "m5_inj13_status_doctor_degrade_read_only_when_core_absent",
}
DEFAULT_STATE_DB = "/state/state.db"
CONTAINER_TIMEOUT_S = 120
CLEANUP_TIMEOUT_S = 60
# Only these variables reach docker; HOME is a temporary directory (wp14.py).
DOCKER_ENVIRONMENT = ("PATH", "DOCKER_HOST", "DOCKER_CONTEXT", "XDG_RUNTIME_DIR")
IMAGE_ID = re.compile(r"sha256:[0-9a-f]{64}")


class _Failure(Exception):
    pass


def _ensure_case(case: str) -> str:
    if case not in FIXTURE_CASES:
        raise ValueError(f"unsupported case: {case}")
    return case


def _inside_success(case: str) -> str:
    return f"OK {case} inside"


def _not_implemented(case: str, mode: str) -> int:
    print(f"FAILED {case} not_implemented mode={mode}", flush=True)
    return 4


def inside(case: str = "F-INJ-13") -> int:
    """Container side of F-INJ-13; the product check is not implemented yet."""
    return _not_implemented(_ensure_case(case), "inside")


def _interrupt(*_):
    raise KeyboardInterrupt()


def _docker(docker: str, env: dict, *args: str, timeout: float | None = None):
    return subprocess.run([docker, *args], env=env, text=True,
                          timeout=CONTAINER_TIMEOUT_S if timeout is None else timeout,
                          capture_output=True, stdin=subprocess.DEVNULL, check=False)


def _pin_release(docker: str, env: dict, release: str) -> tuple[str, str]:
    # Same pin as m5.sh: the image must carry a thala.flavor label; the run then
    # uses the inspected image id, never the mutable tag.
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
    if not isinstance(flavor, str) or not flavor:
        raise _Failure("release image 缺少 thala.flavor label")
    return image_id, flavor


def _run_inside(docker: str, env: dict, name: str, image_id: str, case: str) -> None:
    # One-off container (thala-ctl restore-backup pattern: Core UID, no network,
    # read-only root). Overriding the entrypoint keeps thala-init and Core absent.
    source = Path(__file__).read_text(encoding="utf-8")
    result = _docker(docker, env, "run", "--rm", "--name", name, "--network", "none",
                     "--read-only", "--user", "thala-core", "--cap-drop=ALL",
                     "--security-opt=no-new-privileges", "--entrypoint", "python3",
                     image_id, "-I", "-c", source, "inside", "--case", case)
    print(result.stdout + result.stderr, end="", file=sys.stderr, flush=True)
    if result.returncode:
        raise _Failure(f"容器內 inside 失敗（退出碼 {result.returncode}）")
    if result.stdout.splitlines().count(_inside_success(case)) != 1:
        raise _Failure("容器內 inside 未回報成功")


def _remove(docker: str, env: dict, name: str) -> str | None:
    try:
        result = _docker(docker, env, "rm", "-f", name, timeout=CLEANUP_TIMEOUT_S)
    except (OSError, subprocess.SubprocessError):
        return "容器清理失敗"
    if result.returncode and "No such container" not in result.stderr:
        print(result.stderr, end="", file=sys.stderr, flush=True)
        return "容器清理失敗"
    return None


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
    name = f"thala-m5-{case.lower()}-{uuid.uuid4().hex[:12]}"
    failures = []
    started = False
    # KeyboardInterrupt (and SIGTERM) still remove the container (wp14.py).
    previous = signal.signal(signal.SIGTERM, _interrupt)
    try:
        image_id, flavor = _pin_release(docker, env, release)
        started = True
        _run_inside(docker, env, name, image_id, case)
    except _Failure as failure:
        failures.append(str(failure))
    except subprocess.TimeoutExpired:
        failures.append(f"容器逾時（{CONTAINER_TIMEOUT_S} 秒）")
    except (OSError, subprocess.SubprocessError):
        failures.append("無法執行 docker 或讀取 fixture")
    finally:
        try:
            if started:
                cleanup = _remove(docker, env, name)
                if cleanup:
                    failures.append(cleanup)
        finally:
            signal.signal(signal.SIGTERM, previous)
            shutil.rmtree(work, ignore_errors=True)
    if failures:
        print(f"FAIL {label}: {'；'.join(failures)}", flush=True)
        return 1
    print(f"PASS {label} image_id={image_id} flavor={flavor} test={test}", flush=True)
    return 0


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

    inside_parser = subparsers.add_parser("inside", help="inside-container check (not implemented)")
    inside_parser.add_argument("--case", default="F-INJ-13")
    inside_parser.add_argument("--state-db", default=os.environ.get("THALA_STATE_DB", DEFAULT_STATE_DB))

    status_parser = subparsers.add_parser("status", help="degraded status check (not implemented)")
    status_parser.add_argument("--json", action="store_true")
    status_parser.add_argument("--state-db", default=os.environ.get("THALA_STATE_DB", DEFAULT_STATE_DB))

    doctor_parser = subparsers.add_parser("doctor", help="degraded doctor check (not implemented)")
    doctor_parser.add_argument("--json", action="store_true")
    doctor_parser.add_argument("--state-db", default=os.environ.get("THALA_STATE_DB", DEFAULT_STATE_DB))

    args = parser.parse_args(argv)
    if args.mode == "host":
        return host(args.release, args.test, args.case)
    if args.mode == "inside":
        return inside(args.case)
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
