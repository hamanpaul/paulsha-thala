#!/usr/bin/env python3
"""Create and safely clean up one disposable M5 T0 Docker runtime."""

from __future__ import annotations

import json
import os
from pathlib import Path
import re
import shutil
import subprocess
import tempfile
import time
import uuid
from typing import Sequence

PREFIX = "thala-m5-t0-"
TEST_IMAGE = "thala-ci-test:406c6ad"
FORMAL_CONTAINER = "thala-runtime"
FORMAL_VOLUMES = frozenset({"thala-state", "thala-git", "thala-claim", "thala-releases"})
VOLUME_KINDS = ("state", "git", "claim", "releases")
CAPABILITIES = ("--cap-add=DAC_OVERRIDE", "--cap-add=SETUID", "--cap-add=SETGID",
                "--cap-add=CHOWN", "--cap-add=FOWNER", "--cap-add=KILL")
RUN_ID = re.compile(r"[A-Za-z0-9][A-Za-z0-9._-]{0,63}\Z")
IMAGE_ID = re.compile(r"sha256:[0-9a-f]{64}\Z")
SOURCE_TREE = re.compile(r"[0-9a-f]{40}|[0-9a-f]{64}\Z")
READY_TIMEOUT_S = 180
OWNER_LABEL = "thala.m5-t0.owner"
RUN_LABEL = "thala.m5-t0.run"


class IsolationError(RuntimeError):
    """A Docker resource is outside this T0 run's verified ownership."""


def _resolved(path: str | Path) -> Path:
    return Path(path).expanduser().resolve(strict=False)


def _safe_run_id(run_id: str) -> str:
    if not isinstance(run_id, str) or RUN_ID.fullmatch(run_id) is None:
        raise IsolationError("run_id 格式不合法")
    return run_id


class Runtime:
    """One ci-test container and its four private data volumes."""

    def __init__(self, run_id: str, *, temp_root: str | Path | None = None,
                 docker: str = "docker", user_home: str | Path | None = None,
                 env: dict[str, str] | None = None, image: str = TEST_IMAGE,
                 expected_source_tree: str | None = None,
                 ready_timeout_s: int = READY_TIMEOUT_S):
        self.run_id = _safe_run_id(run_id)
        if not isinstance(image, str) or not image or image.startswith("-"):
            raise IsolationError("T0 image 參照不合法")
        if expected_source_tree is not None and SOURCE_TREE.fullmatch(expected_source_tree) is None:
            raise IsolationError("預期 source tree 格式不合法")
        self.image_ref = image
        self.fake_judgment_curl: Path | None = None
        self.image_id: str | None = None
        self.source_tree: str | None = None
        self.docker = docker
        base = Path(temp_root) if temp_root is not None else Path(tempfile.gettempdir())
        self.run_root = _resolved(base / f"{PREFIX}{self.run_id}")
        self.host_root = self.run_root / "host"
        self.home = self.run_root / "home"
        self.config_dir = self.host_root / "config"
        self.skills_dir = self.host_root / "skills"
        self.creds_dir = self.host_root / "creds"
        self.name = f"{PREFIX}{self.run_id}-runtime"
        self.volumes = {kind: f"{PREFIX}{self.run_id}-{kind}" for kind in VOLUME_KINDS}
        self.volume_mountpoints: dict[str, str] = {}
        self.owner_token = uuid.uuid4().hex
        self.expected_source_tree = expected_source_tree
        self.registered_containers: dict[str, str] = {}
        self.registered_volumes: dict[str, str] = {}
        self.pending_creates: dict[tuple[str, str], str] = {}
        self.attempted_creates: dict[tuple[str, str], str] = {}
        self.unresolved_creates: dict[tuple[str, str], str] = {}
        self.preserve_volumes_on_cleanup = False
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

    def _docker(self, *args: str, timeout: int = 30, text: bool = True) -> subprocess.CompletedProcess:
        return subprocess.run([self.docker, *args], env=self.docker_env,
                              stdin=subprocess.DEVNULL, stdout=subprocess.PIPE,
                              stderr=subprocess.PIPE, check=False, timeout=timeout,
                              text=text, encoding="utf-8" if text else None,
                              errors="replace" if text else None)

    def _require(self, result: subprocess.CompletedProcess, action: str) -> str:
        if result.returncode:
            detail = (result.stderr or result.stdout).strip()[-1200:]
            raise RuntimeError(f"{action}失敗（退出碼 {result.returncode}）：{detail}")
        return result.stdout

    @staticmethod
    def _json_one(raw: str, action: str) -> dict:
        try:
            rows = json.loads(raw)
            if not isinstance(rows, list) or len(rows) != 1 or not isinstance(rows[0], dict):
                raise ValueError("expected one object")
            return rows[0]
        except (TypeError, ValueError, json.JSONDecodeError) as error:
            raise IsolationError(f"{action} 回傳格式無效") from error

    def _assert_absent(self, kind: str, name: str) -> None:
        args = ("inspect", name) if kind == "container" else ("volume", "inspect", name)
        result = self._docker(*args)
        if result.returncode == 0:
            raise IsolationError(f"拒絕沿用既有 {kind}：{name}")
        if "no such" not in result.stderr.lower() and "not found" not in result.stderr.lower():
            raise RuntimeError(f"無法確認 {kind} 不存在：{name}")

    def _pin_image(self) -> None:
        raw = self._require(self._docker("image", "inspect", self.image_ref), "inspect T0 image")
        record = self._json_one(raw, "inspect T0 image")
        labels = record.get("Config", {}).get("Labels") or {}
        image_id = record.get("Id")
        source_tree = labels.get("org.opencontainers.image.revision")
        if (not isinstance(image_id, str) or IMAGE_ID.fullmatch(image_id) is None
                or labels.get("thala.flavor") != "ci-test"
                or not isinstance(source_tree, str) or SOURCE_TREE.fullmatch(source_tree) is None):
            raise IsolationError("T0 image 缺少有效 image ID、ci-test flavor 或 source tree")
        if self.expected_source_tree and source_tree != self.expected_source_tree:
            raise IsolationError("T0 image source tree 與指定值不符")
        self.image_id = image_id
        self.source_tree = source_tree

    def _inspect_volume_owned(self, name: str, volume_id: str) -> None:
        raw = self._require(self._docker("volume", "inspect", name), f"inspect volume {name}")
        record = self._json_one(raw, f"inspect volume {name}")
        labels = record.get("Labels") or {}
        mountpoint = record.get("Mountpoint")
        if (record.get("Name") != name or labels.get(RUN_LABEL) != self.run_id
                or labels.get(OWNER_LABEL) != self.owner_token
                or labels.get("thala.m5-t0.resource") != name
                or not isinstance(mountpoint, str) or not Path(mountpoint).is_absolute()
                or volume_id != self.owner_token):
            raise IsolationError(f"volume 所有權驗證失敗：{name}")
        self.volume_mountpoints[name] = str(_resolved(mountpoint))

    def _begin_create(self, kind: str, name: str) -> None:
        """Track every attempted resource name before Docker can create it."""
        self.pending_creates[(kind, name)] = "create 結果待確認"
        self.attempted_creates[(kind, name)] = "create 曾嘗試"

    def _recover_created_resource(self, kind: str, name: str) -> bool:
        """Register a pending resource only after validating its original inspect JSON."""
        key = (kind, name)
        for attempt in range(2):
            try:
                args = ("volume", "inspect", name) if kind == "volume" else ("inspect", name)
                result = self._docker(*args)
            except (OSError, subprocess.SubprocessError) as error:
                detail = str(error)
                if attempt == 0:
                    continue
                self.unresolved_creates[key] = detail
                raise RuntimeError(f"無法確認 {kind} create 結果：{name}：{detail}") from error
            if result.returncode:
                detail = (result.stderr or result.stdout).strip()
                if "no such" in detail.lower() or "not found" in detail.lower():
                    self.unresolved_creates.pop(key, None)
                    return False
                if attempt == 0:
                    continue
                self.unresolved_creates[key] = detail or "inspect 結果不明"
                raise RuntimeError(f"無法確認 {kind} create 結果：{name}：{detail}")
            try:
                record = self._json_one(result.stdout, f"recover {kind} {name}")
                if kind == "volume":
                    labels = record.get("Labels") or {}
                    mountpoint = record.get("Mountpoint")
                    if (record.get("Name") != name or labels.get(RUN_LABEL) != self.run_id
                            or labels.get(OWNER_LABEL) != self.owner_token
                            or labels.get("thala.m5-t0.resource") != name
                            or not isinstance(mountpoint, str) or not Path(mountpoint).is_absolute()):
                        raise IsolationError(f"volume 所有權驗證失敗：{name}")
                    self.volume_mountpoints[name] = str(_resolved(mountpoint))
                    self.registered_volumes[name] = self.owner_token
                elif kind == "container":
                    labels = record.get("Config", {}).get("Labels") or {}
                    container_id = record.get("Id")
                    if (not isinstance(container_id, str) or not container_id
                            or record.get("Name", "").lstrip("/") != name
                            or labels.get(RUN_LABEL) != self.run_id
                            or labels.get(OWNER_LABEL) != self.owner_token
                            or labels.get("thala.m5-t0.resource") != name):
                        raise IsolationError(f"container 所有權驗證失敗：{name}")
                    self.registered_containers[name] = container_id
                else:
                    raise ValueError(f"unsupported Docker resource kind: {kind}")
                self.pending_creates.pop(key, None)
                self.attempted_creates.pop(key, None)
                self.unresolved_creates.pop(key, None)
                return True
            except (IsolationError, TypeError, ValueError) as error:
                self.unresolved_creates[key] = str(error)
                raise RuntimeError(f"無法安全回收 {kind} create：{name}：{error}") from error
        return False

    def _inspect_container_owned(self, name: str, container_id: str) -> dict:
        raw = self._require(self._docker("inspect", name), f"inspect container {name}")
        record = self._json_one(raw, f"inspect container {name}")
        labels = record.get("Config", {}).get("Labels") or {}
        if (record.get("Id") != container_id or record.get("Name", "").lstrip("/") != name
                or labels.get(RUN_LABEL) != self.run_id
                or labels.get(OWNER_LABEL) != self.owner_token):
            raise IsolationError(f"container 所有權驗證失敗：{name}")
        return record

    def _register_created_container(self, name: str, container_id: str) -> None:
        """Register only after the raw inspect proves this run owns the container."""
        self._begin_create("container", name)
        if not self._recover_created_resource("container", name):
            raise IsolationError(f"找不到待登記的 container：{name}")
        if self.registered_containers[name] != container_id:
            self.unresolved_creates[("container", name)] = "create 回傳 ID 與 inspect ID 不一致"
            self.registered_containers.pop(name, None)
            raise IsolationError(f"container ID 驗證失敗：{name}")

    def _recover_created_container(self, name: str) -> None:
        """Recover a create whose client result was lost, without adopting foreign state."""
        self._begin_create("container", name)
        self._recover_created_resource("container", name)

    def create(self) -> None:
        """Create only absent resources, verify the raw runtime inspect, then initialize."""
        self._check_host_root(self.host_root)
        if self.run_root.exists():
            raise IsolationError(f"T0 暫存目錄已存在，拒絕沿用：{self.run_root}")
        self._pin_image()
        self._assert_absent("container", self.name)
        for name in self.volumes.values():
            self._assert_absent("volume", name)
        self.run_root.mkdir(parents=True, mode=0o700, exist_ok=False)
        self.host_root.mkdir(mode=0o700)
        self.config_dir.mkdir(mode=0o755)
        self.skills_dir.mkdir(mode=0o755)
        self.creds_dir.mkdir(mode=0o755)
        self.home.mkdir(mode=0o700)
        (self.run_root / "docker-config").mkdir(mode=0o700)
        try:
            for kind, name in self.volumes.items():
                self._begin_create("volume", name)
                try:
                    created = self._docker("volume", "create", "--label", f"{RUN_LABEL}={self.run_id}",
                                           "--label", f"{OWNER_LABEL}={self.owner_token}",
                                           "--label", f"thala.m5-t0.resource={name}", name)
                except (OSError, subprocess.SubprocessError):
                    self._recover_created_resource("volume", name)
                    raise
                if created.returncode:
                    self._recover_created_resource("volume", name)
                    self._require(created, f"建立 {kind} volume")
                try:
                    if not self._recover_created_resource("volume", name):
                        raise IsolationError(f"volume create 後不存在：{name}")
                except IsolationError:
                    raise
            argv = ["create", "--name", self.name,
                    "--label", f"{RUN_LABEL}={self.run_id}",
                    "--label", f"{OWNER_LABEL}={self.owner_token}",
                    "--label", f"thala.m5-t0.resource={self.name}",
                    "--label", "thala.flavor=ci-test", "--network", "none", "--read-only",
                    "--cap-drop=ALL", *CAPABILITIES, "--security-opt=no-new-privileges",
                    "--pids-limit", "4096", "--tmpfs", "/run/thala:rw,nosuid,nodev,mode=0755",
                    "--tmpfs", "/tmp:rw,exec,nosuid,nodev,mode=1777"]
            for kind, name in self.volumes.items():
                argv.extend(("--mount", f"type=volume,src={name},dst=/{kind}"))
            for path, destination in ((self.config_dir, "/etc/thala"),
                                      (self.skills_dir, "/skills"),
                                      (self.creds_dir, "/run/thala-cred-src")):
                argv.extend(("--mount", f"type=bind,src={path},dst={destination},readonly"))
            argv.extend(("--env", "THALA_CONFIG=/opt/thala/daemon.default.json", self.image_id or ""))
            try:
                self._begin_create("container", self.name)
                created = self._docker(*argv, timeout=60)
            except (OSError, subprocess.SubprocessError):
                self._recover_created_container(self.name)
                raise
            if created.returncode:
                self._recover_created_container(self.name)
                self._require(created, "建立 T0 runtime")
            container_id = created.stdout.strip()
            if not container_id:
                self._recover_created_container(self.name)
                if self.name not in self.registered_containers:
                    raise IsolationError("Docker 未回報可驗證的新建容器 ID")
                container_id = self.registered_containers[self.name]
            self._register_created_container(self.name, container_id)
            self._require(self._docker("start", container_id, timeout=60), "啟動 T0 runtime")
            self.verify_runtime_inspect()
            self.initialize()
        except BaseException as error:
            evidence_error = self._save_failure_evidence()
            self.preserve_volumes_on_cleanup = bool(evidence_error)
            failures = self.cleanup()
            details = list(evidence_error or [])
            details.extend(failures)
            if details:
                raise RuntimeError(f"{error}；{'；'.join(details)}") from error
            raise

    def verify_runtime_inspect(self) -> dict:
        self._check_container_name(self.name)
        record = self._inspect_container_owned(self.name, self.registered_containers[self.name])
        labels = record.get("Config", {}).get("Labels") or {}
        actual_mounts = record.get("Mounts", [])
        volume_mounts = {(mount.get("Name"), str(_resolved(mount.get("Source", "/invalid"))),
                          mount.get("Destination"), bool(mount.get("RW")))
                         for mount in actual_mounts if mount.get("Type") == "volume"
                         and isinstance(mount.get("Source"), str) and mount["Source"]}
        bind_mounts = {(mount.get("Source"), mount.get("Destination"), bool(mount.get("RW")))
                       for mount in actual_mounts if mount.get("Type") == "bind"}
        expected_volumes = {(self.volumes[kind], self.volume_mountpoints[self.volumes[kind]],
                             f"/{kind}", True) for kind in VOLUME_KINDS}
        expected_binds = {(str(self.config_dir), "/etc/thala", False),
                          (str(self.skills_dir), "/skills", False),
                          (str(self.creds_dir), "/run/thala-cred-src", False)}
        host_config = record.get("HostConfig", {})
        config = record.get("Config", {})
        if (labels.get("thala.flavor") != "ci-test"
                or config.get("Image") != self.image_id
                or record.get("Image") != self.image_id
                or host_config.get("NetworkMode") != "none"
                or len(actual_mounts) != len(expected_volumes) + len(expected_binds)
                or volume_mounts != expected_volumes or bind_mounts != expected_binds):
            raise IsolationError("inspect runtime 的實際 image／network／mount 不符合 T0 契約：" +
                                 json.dumps({"flavor": labels.get("thala.flavor"),
                                             "image": record.get("Image"), "expected_image": self.image_id,
                                             "network": host_config.get("NetworkMode"),
                                             "mounts": actual_mounts}, ensure_ascii=False))
        return record

    def inspect(self) -> dict:
        """Compatibility alias used by callers; validates unmodified Docker inspect JSON."""
        return self.verify_runtime_inspect()

    def initialize(self) -> None:
        self._check_container_name(self.name)
        deadline = time.monotonic() + self.ready_timeout_s
        while True:
            result = self._docker("exec", "--user", "0", "--env",
                                  "THALA_CONFIG=/opt/thala/daemon.default.json", self.name,
                                  "thala", "health", "--quiet", timeout=20)
            if result.returncode == 0:
                return
            state = self._docker("inspect", "--format", "{{.State.Running}}", self.name)
            if state.returncode or state.stdout.strip() != "true":
                raise RuntimeError("thala-init 未能保持 runtime 執行")
            if time.monotonic() >= deadline:
                raise TimeoutError("T0 runtime 初始化健康檢查逾時")
            time.sleep(1)

    def recreate_runtime(self, *, extra_env: Sequence[tuple[str, str]] = (),
                         fake_judgment_curl: Path | None = None) -> None:
        """Replace the owned runtime through the same pending-create safeguards."""
        self._check_host_root(self.host_root)
        if not self.image_id:
            self._pin_image()
        for name in self.volumes.values():
            self._check_volume_name(name)
            self._inspect_volume_owned(name, self.registered_volumes[name])
        if fake_judgment_curl is not None:
            curl = _resolved(fake_judgment_curl)
            if (not curl.is_relative_to(self.host_root) or not curl.is_file()
                    or Path(fake_judgment_curl).is_symlink() or not os.access(curl, os.X_OK)):
                raise IsolationError("fake JEV curl 必須是本 run host root 下的 executable")
            self.fake_judgment_curl = curl
        allowed_env = {"THALA_CONFIG", "THALA_CLAUDE_BIN", "THALA_PI_BIN"}
        if (any(not isinstance(pair, tuple) or len(pair) != 2 for pair in extra_env)
                or any(key not in allowed_env or not value or "\n" in value or "\x00" in value
                       for key, value in extra_env)):
            raise IsolationError("runtime recreate environment 不符合 T0 allowlist")
        if self.name in self.registered_containers:
            self.remove_container(self.name)
        elif ("container", self.name) in self.pending_creates or ("container", self.name) in self.unresolved_creates:
            raise IsolationError("runtime create 尚未完成所有權回查")

        argv = ["create", "--name", self.name,
                "--label", f"{RUN_LABEL}={self.run_id}",
                "--label", f"{OWNER_LABEL}={self.owner_token}",
                "--label", f"thala.m5-t0.resource={self.name}",
                "--label", "thala.flavor=ci-test", "--network", "none", "--read-only",
                "--cap-drop=ALL", *CAPABILITIES, "--security-opt=no-new-privileges",
                "--pids-limit", "4096", "--tmpfs", "/run/thala:rw,nosuid,nodev,mode=0755",
                "--tmpfs", "/tmp:rw,exec,nosuid,nodev,mode=1777"]
        for kind, name in self.volumes.items():
            argv.extend(("--mount", f"type=volume,src={name},dst=/{kind}"))
        for path, destination in ((self.config_dir, "/etc/thala"),
                                  (self.skills_dir, "/skills"),
                                  (self.creds_dir, "/run/thala-cred-src")):
            argv.extend(("--mount", f"type=bind,src={path},dst={destination},readonly"))
        argv.extend(arg for key, value in extra_env for arg in ("--env", f"{key}={value}"))
        argv.append(self.image_id or "")
        try:
            self._begin_create("container", self.name)
            try:
                created = self._docker(*argv, timeout=60)
            except (OSError, subprocess.SubprocessError):
                self._recover_created_container(self.name)
                raise
            if created.returncode:
                self._recover_created_container(self.name)
                self._require(created, "重建 T0 runtime")
            container_id = created.stdout.strip()
            if not container_id:
                self._recover_created_container(self.name)
                container_id = self.registered_containers.get(self.name, "")
            self._register_created_container(self.name, container_id)
            if self.fake_judgment_curl is not None:
                # R24: the adapter prepares this directory in the private claim
                # volume. The rehearsal image resolves curl here via its PATH.
                self._check_container_name(self.name)
                self._inspect_container_owned(self.name, container_id)
                self._require(self._docker("cp", str(self.fake_judgment_curl),
                                          f"{self.name}:/claim/m5-t0/bin/curl"), "安裝 T0 fake curl")
            self._require(self._docker("start", container_id, timeout=60), "啟動重建的 T0 runtime")
            self.verify_runtime_inspect()
            self.initialize()
        except BaseException as error:
            evidence_errors = self._save_failure_evidence()
            self.preserve_volumes_on_cleanup = bool(evidence_errors)
            cleanup_errors = self.cleanup()
            details = [*evidence_errors, *cleanup_errors]
            if details:
                raise RuntimeError(f"{error}；{'；'.join(details)}") from error
            raise

    def remove_container(self, name: str) -> None:
        self._check_container_name(name)
        container_id = self.registered_containers[name]
        self._inspect_container_owned(name, container_id)
        self._require(self._docker("rm", "-f", container_id), "移除已登記容器")
        self.registered_containers.pop(name)

    def remove_volume(self, name: str) -> None:
        self._check_volume_name(name)
        token = self.registered_volumes[name]
        self._inspect_volume_owned(name, token)
        self._require(self._docker("volume", "rm", name), "移除已登記 volume")
        self.registered_volumes.pop(name)

    def _snapshot_volume(self, name: str, kind: str, evidence: Path) -> list[str]:
        """Snapshot a verified volume through one named, owned helper container."""
        errors: list[str] = []
        helper = f"{PREFIX}{self.run_id}-snapshot-{kind}"
        try:
            self._check_volume_name(name)
            self._inspect_volume_owned(name, self.registered_volumes[name])
            self._assert_absent("container", helper)
            args = ["create", "--name", helper,
                    "--label", f"{RUN_LABEL}={self.run_id}",
                    "--label", f"{OWNER_LABEL}={self.owner_token}",
                    "--label", f"thala.m5-t0.resource={helper}",
                    "--network", "none", "--read-only",
                    "--mount", f"type=volume,src={name},dst=/snapshot,readonly",
                    "--entrypoint", "tar", self.image_id or "", "-C", "/snapshot", "-cf", "-", "."]
            try:
                self._begin_create("container", helper)
                created = self._docker(*args, timeout=60)
            except (OSError, subprocess.SubprocessError):
                self._recover_created_container(helper)
                raise
            if created.returncode:
                self._recover_created_container(helper)
                self._require(created, f"建立 volume snapshot helper {kind}")
            helper_id = created.stdout.strip()
            if not helper_id:
                self._recover_created_container(helper)
                if helper not in self.registered_containers:
                    raise IsolationError(f"snapshot helper 缺少可驗證 ID：{kind}")
                helper_id = self.registered_containers[helper]
            self._register_created_container(helper, helper_id)
            helper_record = self._inspect_container_owned(helper, helper_id)
            mounts = helper_record.get("Mounts", [])
            self._inspect_volume_owned(name, self.registered_volumes[name])
            if (len(mounts) != 1 or mounts[0].get("Type") != "volume"
                    or mounts[0].get("Name") != name or mounts[0].get("Destination") != "/snapshot"
                    or bool(mounts[0].get("RW"))):
                raise IsolationError(f"snapshot helper mount 不符合預期：{kind}")
            snapshot = self._docker("start", "--attach", helper_id, timeout=60, text=False)
            if snapshot.returncode:
                detail = (snapshot.stderr or snapshot.stdout).decode("utf-8", errors="replace").strip()[-1200:]
                raise RuntimeError(f"擷取 volume snapshot {kind} 失敗（退出碼 {snapshot.returncode}）：{detail}")
            (evidence / f"{kind}.tar").write_bytes(snapshot.stdout)
        except (OSError, subprocess.SubprocessError, RuntimeError) as error:
            errors.append(f"volume snapshot {kind} 失敗：{error}")
        finally:
            if helper in self.registered_containers:
                try:
                    self.remove_container(helper)
                except (IsolationError, OSError, subprocess.SubprocessError, RuntimeError) as error:
                    errors.append(f"snapshot helper 清理失敗：{kind}：{error}")
        return errors

    def _reconcile_attempted_creates(self) -> list[str]:
        """Reinspect every attempted name with bounded retries before evidence or deletion."""
        errors: list[str] = []
        for kind, name in sorted(tuple(self.attempted_creates)):
            key = (kind, name)
            confirmed_absent = False
            saw_uncertainty = False
            for attempt in range(3):
                try:
                    found = self._recover_created_resource(kind, name)
                except (OSError, subprocess.SubprocessError, RuntimeError) as error:
                    saw_uncertainty = True
                    self.unresolved_creates[key] = str(error)
                    if attempt < 2:
                        time.sleep(0.02)
                        continue
                    errors.append(f"{kind} 清理未完成：{name}：無法確認所有權（{error}）")
                    break
                if found:
                    confirmed_absent = False
                    break
                confirmed_absent = True
                if attempt < 2:
                    time.sleep(0.02)
            else:
                if confirmed_absent and not saw_uncertainty:
                    self.attempted_creates.pop(key, None)
                    self.pending_creates.pop(key, None)
                    self.unresolved_creates.pop(key, None)
                elif saw_uncertainty:
                    errors.append(f"{kind} 清理未完成：{name}：有界 inspect 後仍無法確認資源狀態")
        return errors

    def _stop_runtime_for_snapshot(self) -> list[str]:
        """Stop the owned runtime so SQLite DB/WAL are quiescent before volume snapshots (R11)."""
        container_id = self.registered_containers.get(self.name)
        if not container_id:
            return []
        try:
            self._inspect_container_owned(self.name, container_id)
            result = self._docker("stop", "--time", "20", container_id, timeout=60)
            if result.returncode:
                raise RuntimeError(f"退出碼 {result.returncode}: {(result.stderr or result.stdout).strip()}")
            state = self._docker("inspect", "--format", "{{.State.Running}}", container_id)
            if state.returncode or state.stdout.strip() != "false":
                raise RuntimeError("停止後 runtime 仍在執行或狀態無法確認")
        except (IsolationError, OSError, subprocess.SubprocessError, RuntimeError) as error:
            return [f"停止 runtime 以取得一致 snapshot 失敗，volume 保留：{error}"]
        return []

    def _save_failure_evidence(self) -> list[str]:
        """Preserve logs, inspect, inputs and volume snapshots before exception cleanup."""
        evidence = self.run_root / "failure-evidence"
        errors: list[str] = self._reconcile_attempted_creates()
        try:
            evidence.mkdir(parents=True, exist_ok=True, mode=0o700)
            if self.host_root.exists():
                shutil.copytree(self.host_root, evidence / "host-root", dirs_exist_ok=True)
            (evidence / "run.json").write_text(json.dumps({
                "run_id": self.run_id, "image_ref": self.image_ref,
                "image_id": self.image_id, "source_tree": self.source_tree,
                "container_id": self.registered_containers.get(self.name),
                "volumes": self.registered_volumes,
            }, sort_keys=True, indent=2) + "\n", encoding="utf-8")
            if self.name in self.registered_containers:
                for command, filename in ((("logs", self.registered_containers[self.name]), "runtime.log"),
                                          (("inspect", self.registered_containers[self.name]), "runtime-inspect.json")):
                    try:
                        self._inspect_container_owned(self.name, self.registered_containers[self.name])
                        result = self._docker(*command)
                        if result.returncode:
                            raise RuntimeError(f"退出碼 {result.returncode}: {(result.stderr or result.stdout).strip()}")
                        (evidence / filename).write_text(result.stdout + result.stderr, encoding="utf-8")
                    except (OSError, subprocess.SubprocessError, RuntimeError) as error:
                        errors.append(f"保存 {filename} 失敗：{error}")
            stop_errors = self._stop_runtime_for_snapshot() if self.image_id else []
            if stop_errors:
                # SQLite DB／WAL 仍可能在寫入：不做不一致的 snapshot，原 volume 一律保留並回報。
                errors.extend(stop_errors)
            if self.image_id and not stop_errors:
                for name in self.registered_volumes:
                    kind = name.rsplit("-", 1)[-1]
                    errors.extend(self._snapshot_volume(name, kind, evidence))
        except (OSError, subprocess.SubprocessError, RuntimeError) as error:
            errors.append(f"失敗現場保存失敗：{error}")
        return errors

    def cleanup(self, *, preserve_volumes: bool | None = None) -> list[str]:
        """Reconcile every attempted name, then delete only inspected owned resources."""
        if preserve_volumes is None:
            preserve_volumes = self.preserve_volumes_on_cleanup
        errors: list[str] = self._reconcile_attempted_creates()
        for name in sorted(tuple(self.registered_containers)):
            try:
                self.remove_container(name)
            except (IsolationError, OSError, subprocess.SubprocessError, RuntimeError):
                errors.append(f"容器清理失敗：{name}")
        if preserve_volumes:
            reason = ("因失敗現場保存失敗而保留" if self.preserve_volumes_on_cleanup
                      else "依呼叫端要求保留")
            errors.extend(f"volume {reason}：{name}"
                          for name in sorted(self.registered_volumes))
        else:
            for name in sorted(tuple(self.registered_volumes)):
                try:
                    self.remove_volume(name)
                except (IsolationError, OSError, subprocess.SubprocessError, RuntimeError):
                    errors.append(f"volume 清理失敗：{name}")
        errors.extend(f"{kind} 清理未完成：{name}：所有權無法確認（{detail}）"
                      for (kind, name), detail in sorted(self.unresolved_creates.items()))
        for (kind, name), detail in sorted(self.pending_creates.items()):
            if (kind, name) not in self.unresolved_creates:
                errors.append(f"{kind} 清理未完成：{name}：create 結果未確認（{detail}）")
        return errors

    def temporary_environment(self) -> dict[str, str]:
        self._check_host_root(self.host_root)
        return {"HOME": str(self.home), "THALA_HOST_ROOT": str(self.host_root),
                "THALA_CONTAINER": self.name}


def main(argv: Sequence[str] | None = None) -> int:
    import argparse

    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--run-id", required=True)
    parser.add_argument("--temp-root", default=None)
    parser.add_argument("--image", default=TEST_IMAGE)
    parser.add_argument("--source-tree", default=None)
    parser.add_argument("--keep", action="store_true", help="保留本 run 資源供後續 T0 場次使用")
    args = parser.parse_args(argv)
    runtime = Runtime(args.run_id, temp_root=args.temp_root, image=args.image,
                      expected_source_tree=args.source_tree)
    try:
        runtime.create()
        print(f"PASS F-T0-1 runtime={runtime.name} image_id={runtime.image_id} "
              f"source_tree={runtime.source_tree}")
        if args.keep:
            print(json.dumps({"run_root": str(runtime.run_root), "host_root": str(runtime.host_root),
                              "home": str(runtime.home), "container": runtime.name,
                              "volumes": runtime.volumes, "image_id": runtime.image_id,
                              "source_tree": runtime.source_tree}, sort_keys=True))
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
