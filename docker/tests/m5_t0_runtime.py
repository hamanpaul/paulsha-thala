#!/usr/bin/env python3
"""Disposable Docker runtime for the M5 T0 rehearsal.

Every mutating Docker call is scoped to resources registered by this Runtime.
The normal deployment names and host paths are denied explicitly.
"""

from __future__ import annotations

import json
import os
from pathlib import Path
import re
import subprocess
import tempfile
import time
from typing import Sequence

PREFIX = "thala-m5-t0-"
TEST_IMAGE = "thala-ci-test:406c6ad"
FORMAL_CONTAINER = "thala-runtime"
FORMAL_VOLUMES = frozenset({"thala-state", "thala-git", "thala-claim", "thala-releases"})
VOLUME_KINDS = ("state", "git", "claim", "releases")
CAPABILITIES = ("--cap-add=DAC_OVERRIDE", "--cap-add=SETUID", "--cap-add=SETGID",
                "--cap-add=CHOWN", "--cap-add=FOWNER", "--cap-add=KILL")
RUN_ID = re.compile(r"[A-Za-z0-9][A-Za-z0-9._-]{0,63}\Z")
READY_TIMEOUT_S = 180


class IsolationError(RuntimeError):
    """The requested resource or inspected runtime violates the T0 boundary."""


def _resolved(path: str | Path) -> Path:
    return Path(path).expanduser().resolve(strict=False)


def _safe_run_id(run_id: str) -> str:
    if not isinstance(run_id, str) or RUN_ID.fullmatch(run_id) is None:
        raise IsolationError("run_id 格式不合法")
    return run_id


class Runtime:
    """One isolated ci-test container and its four registered data volumes."""

    def __init__(self, run_id: str, *, temp_root: str | Path | None = None,
                 docker: str = "docker", user_home: str | Path | None = None,
                 env: dict[str, str] | None = None, image: str = TEST_IMAGE,
                 ready_timeout_s: int = READY_TIMEOUT_S):
        self.run_id = _safe_run_id(run_id)
        if image != TEST_IMAGE:
            raise IsolationError(f"T0 runtime 只接受 {TEST_IMAGE}")
        self.image = image
        self.docker = docker
        base = Path(temp_root) if temp_root is not None else Path(tempfile.gettempdir())
        self.run_root = _resolved(base / f"{PREFIX}{self.run_id}")
        self.host_root = self.run_root / "host"
        self.home = self.run_root / "home"
        self.config_dir = self.host_root / "config"
        self.name = f"{PREFIX}{self.run_id}-runtime"
        self.volumes = {kind: f"{PREFIX}{self.run_id}-{kind}" for kind in VOLUME_KINDS}
        self.registered_containers: set[str] = set()
        self.registered_volumes: set[str] = set()
        self.user_home = _resolved(user_home or os.environ.get("HOME", str(Path.home())))
        self.protected_host_roots = {
            _resolved(self.user_home / "thala-host"),
            _resolved(self.user_home / ".thala-cred-src"),
        }
        source_env = env if env is not None else os.environ
        self.docker_env = {key: source_env[key] for key in
                           ("PATH", "DOCKER_HOST", "DOCKER_CONTEXT", "XDG_RUNTIME_DIR")
                           if source_env.get(key)}
        self.docker_env["HOME"] = str(self.home)
        self.docker_env["DOCKER_CONFIG"] = str(self.run_root / "docker-config")
        self.ready_timeout_s = ready_timeout_s

    def _check_host_root(self, path: str | Path) -> Path:
        candidate = _resolved(path)
        if (candidate in self.protected_host_roots
                or any(candidate.is_relative_to(root) for root in self.protected_host_roots)):
            raise IsolationError("正式 host root 不允許用於 T0")
        if candidate.is_relative_to(self.user_home):
            raise IsolationError("T0 暫存目錄不得位於使用者 HOME")
        if candidate != self.host_root or not candidate.is_relative_to(self.run_root):
            raise IsolationError("host root 必須位於本 run 的暫存目錄")
        return candidate

    def _check_container_name(self, name: str) -> None:
        if name == FORMAL_CONTAINER:
            raise IsolationError("拒絕操作正式容器 thala-runtime")
        if not name.startswith(f"{PREFIX}{self.run_id}-"):
            raise IsolationError("容器不屬於本 run 的資源命名空間")
        if name not in self.registered_containers:
            raise IsolationError("拒絕操作未登記的容器")

    def _check_volume_name(self, name: str) -> None:
        if name in FORMAL_VOLUMES:
            raise IsolationError("拒絕操作正式部署 volume")
        if not name.startswith(f"{PREFIX}{self.run_id}-"):
            raise IsolationError("volume 不屬於本 run 的資源命名空間")
        if name not in self.registered_volumes:
            raise IsolationError("拒絕操作未登記的 volume")

    def _docker(self, *args: str, timeout: int = 30) -> subprocess.CompletedProcess:
        return subprocess.run([self.docker, *args], env=self.docker_env,
                              stdin=subprocess.DEVNULL, stdout=subprocess.PIPE,
                              stderr=subprocess.PIPE, check=False, timeout=timeout,
                              text=True, encoding="utf-8", errors="replace")

    def _require(self, result: subprocess.CompletedProcess, action: str) -> str:
        if result.returncode:
            detail = (result.stderr or result.stdout).strip()[-1200:]
            raise RuntimeError(f"{action}失敗（退出碼 {result.returncode}）：{detail}")
        return result.stdout

    def create(self) -> None:
        """Create isolated host directories, volumes, container, then verify inspect."""
        self._check_host_root(self.host_root)
        self.host_root.mkdir(parents=True, mode=0o700, exist_ok=False)
        self.config_dir.mkdir(mode=0o700)
        self.home.mkdir(mode=0o700)
        (self.run_root / "docker-config").mkdir(mode=0o700)
        try:
            for kind, name in self.volumes.items():
                self.registered_volumes.add(name)
                self._require(self._docker("volume", "create", "--label",
                                           f"thala.m5-t0.run={self.run_id}", name),
                              f"建立 {kind} volume")
            self.registered_containers.add(self.name)
            argv = ["run", "-d", "--name", self.name,
                    "--label", f"thala.m5-t0.run={self.run_id}",
                    "--label", "thala.flavor=ci-test", "--network", "none", "--read-only",
                    "--cap-drop=ALL", *CAPABILITIES, "--security-opt=no-new-privileges",
                    "--pids-limit", "4096", "--tmpfs", "/run/thala:rw,nosuid,nodev,mode=0755",
                    "--tmpfs", "/tmp:rw,exec,nosuid,nodev,mode=1777"]
            for kind, name in self.volumes.items():
                argv.extend(("--mount", f"type=volume,src={name},dst=/{kind}"))
            argv.append(self.image)
            self._require(self._docker(*argv, timeout=60), "啟動 T0 runtime")
            self.inspect()
            self.initialize()
        except BaseException as error:
            failures = self.cleanup()
            if failures:
                raise RuntimeError(f"{error}；例外清理未完成：{'；'.join(failures)}") from error
            raise

    def inspect(self) -> dict:
        self._check_container_name(self.name)
        raw = self._require(self._docker("inspect", self.name), "inspect runtime")
        try:
            rows = json.loads(raw)
            if not isinstance(rows, list) or len(rows) != 1 or not isinstance(rows[0], dict):
                raise ValueError("inspect shape")
            record = rows[0]
            labels = record["Config"]["Labels"] or {}
            actual_mounts = {(m["Type"], m.get("Name"), m["Destination"])
                             for m in record["Mounts"]}
            expected_mounts = {("volume", self.volumes[kind], f"/{kind}")
                               for kind in VOLUME_KINDS}
            if (record["Name"].lstrip("/") != self.name
                    or labels.get("thala.m5-t0.run") != self.run_id
                    or labels.get("thala.flavor") != "ci-test"
                    or record["Config"].get("Image") != self.image
                    or record["HostConfig"].get("NetworkMode") != "none"
                    or actual_mounts != expected_mounts):
                raise IsolationError("inspect runtime 資源／image／network／mount 不符合 T0 契約")
            return record
        except (KeyError, TypeError, ValueError, json.JSONDecodeError) as error:
            raise IsolationError("inspect runtime 回傳格式無效") from error

    def initialize(self) -> None:
        """Wait for the image's real thala-init path to make the daemon healthy."""
        self._check_container_name(self.name)
        deadline = time.monotonic() + self.ready_timeout_s
        while True:
            result = self._docker("exec", "--user", "0", self.name,
                                  "thala", "health", "--quiet", timeout=20)
            if result.returncode == 0:
                return
            state = self._docker("inspect", "--format", "{{.State.Running}}", self.name)
            if state.returncode or state.stdout.strip() != "true":
                raise RuntimeError("thala-init 未能保持 runtime 執行")
            if time.monotonic() >= deadline:
                raise TimeoutError("T0 runtime 初始化健康檢查逾時")
            time.sleep(1)

    def remove_container(self, name: str) -> None:
        self._check_container_name(name)
        self._require(self._docker("rm", "-f", name, timeout=60), "移除已登記容器")
        self.registered_containers.remove(name)

    def remove_volume(self, name: str) -> None:
        self._check_volume_name(name)
        self._require(self._docker("volume", "rm", name, timeout=60), "移除已登記 volume")
        self.registered_volumes.remove(name)

    def cleanup(self) -> list[str]:
        """Remove only registered resources, one at a time; never prune by prefix."""
        errors: list[str] = []
        for name in sorted(tuple(self.registered_containers)):
            try:
                self.remove_container(name)
            except (IsolationError, OSError, subprocess.SubprocessError, RuntimeError):
                errors.append(f"容器清理失敗：{name}")
        for name in sorted(tuple(self.registered_volumes)):
            try:
                self.remove_volume(name)
            except (IsolationError, OSError, subprocess.SubprocessError, RuntimeError):
                errors.append(f"volume 清理失敗：{name}")
        return errors

    def temporary_environment(self) -> dict[str, str]:
        """Return only the T0 host paths and isolated HOME for child processes."""
        self._check_host_root(self.host_root)
        return {"HOME": str(self.home), "THALA_HOST_ROOT": str(self.host_root),
                "THALA_CONTAINER": self.name}


def main(argv: Sequence[str] | None = None) -> int:
    import argparse

    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--run-id", required=True)
    parser.add_argument("--temp-root", default=None)
    parser.add_argument("--keep", action="store_true", help="保留本 run 資源供後續 T0 場次使用")
    args = parser.parse_args(argv)
    runtime = Runtime(args.run_id, temp_root=args.temp_root)
    try:
        runtime.create()
        print(f"PASS F-T0-1 runtime={runtime.name} image={runtime.image}")
        if args.keep:
            print(json.dumps({"run_root": str(runtime.run_root),
                              "host_root": str(runtime.host_root),
                              "home": str(runtime.home),
                              "container": runtime.name,
                              "volumes": runtime.volumes}, sort_keys=True))
            return 0
    except Exception as error:
        print(f"FAIL F-T0-1 {error}", file=os.sys.stderr)
        return 1
    finally:
        if not args.keep:
            failures = runtime.cleanup()
            if failures:
                print("FAIL F-T0-1 " + "; ".join(failures), file=os.sys.stderr)
                return 1
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
