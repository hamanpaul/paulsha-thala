#!/usr/bin/env python3
"""Owner-checked host adapter for the T0-04 workload."""
from __future__ import annotations

import json
import hashlib
import os
from pathlib import Path
import re
import shutil
import signal
import subprocess
import sys
import tempfile
import uuid
from typing import Any

from m5_t0_runtime import OWNER_LABEL, RUN_LABEL, Runtime

SATISFY_UNTIL_DONE_IDENTITY = "7e1db61018c74c95892c213e62816edf6f2329c973b5a987e9c6d797bd1130e6"
CROSS_VALIDATION_IDENTITY = "d12354a2c95d8f2110b01c6a9b52804cc1bfaa64136231d75848cf607da88847"


class AdapterError(RuntimeError):
    """A workload operation failed or failed an ownership check."""


def authorize_docker(runtime: Runtime, args: tuple[str, ...] | list[str]) -> None:
    """Parse actual Docker argv; unknown options and ambiguous targets fail closed.

    Both the in-process adapter and the generated host CLI guard use this parser.
    Image commands and resource creation are deliberately absent: only the exact
    seed-repo translation below may create a pre-registered pending helper.
    """
    def container(target: str) -> None:
        matches = [(name, cid) for name, cid in runtime.registered_containers.items()
                   if target in (name, cid)]
        if len(matches) != 1:
            raise AdapterError("Docker target 不是本 run 已登記的容器名稱或完整 ID")
        name, cid = matches[0]
        runtime._check_container_name(name)
        runtime._inspect_container_owned(name, cid)

    def volume(target: str) -> None:
        runtime._check_volume_name(target)
        runtime._inspect_volume_owned(target, runtime.registered_volumes[target])

    def options(argv: list[str], values: set[str], flags: set[str]) -> list[str]:
        index = 0
        while index < len(argv) and argv[index].startswith("-"):
            option, equal, value = argv[index].partition("=")
            if option in values:
                index += 1
                if not equal:
                    if index >= len(argv):
                        raise AdapterError("Docker option 缺少值")
                    value = argv[index]
                    index += 1
                if not value:
                    raise AdapterError("Docker option 空值")
            elif option in flags and not equal:
                index += 1
            else:
                raise AdapterError("Docker option 無法解析或不在白名單：" + option)
        return argv[index:]

    argv = list(args)
    if not argv or any(not isinstance(arg, str) or "\x00" in arg for arg in argv):
        raise AdapterError("Docker argv 無效")
    command, rest = argv[0], argv[1:]
    if command == "exec":
        rest = options(rest, {"--user", "-u", "--env", "-e", "--workdir", "-w"},
                       {"-i", "--interactive"})
        if len(rest) < 2:
            raise AdapterError("Docker exec 缺少目標或命令")
        container(rest[0])
        return
    if command == "inspect" and len(rest) == 3 and rest[:2] == ["--type", "container"]:
        container(rest[2])
        return
    if command in {"inspect", "logs"}:
        rest = options(rest, {"--format"} if command == "inspect" else {"--since", "--tail"}, set())
        if len(rest) != 1:
            raise AdapterError("Docker operation 必須只有一個明確目標")
        container(rest[0])
        return
    if command == "kill" and len(rest) == 3 and rest[0] in {"-s", "--signal"} and rest[1] == "HUP":
        container(rest[2])
        return
    if command == "volume" and rest[:1] == ["inspect"]:
        rest = options(rest[1:], {"--format"}, set())
        if len(rest) != 1:
            raise AdapterError("Docker volume inspect 必須只有一個明確目標")
        volume(rest[0])
        return
    if command == "cp" and len(rest) == 2:
        endpoints = 0
        for index, path in enumerate(rest):
            if ":" in path:
                target, _, location = path.partition(":")
                container(target)
                if not location.startswith("/") or ".." in Path(location).parts:
                    raise AdapterError("Docker cp 容器路徑無效")
                endpoints += 1
            else:
                resolved = Path(path).resolve()
                fixtures = Path(__file__).resolve().parent / "fixtures" / "m5-t0"
                if not resolved.is_relative_to(runtime.run_root.resolve()) and not (
                        index == 0 and resolved.is_relative_to(fixtures)):
                    raise AdapterError("Docker cp host 路徑超出本 run")
        if endpoints == 1:
            return
    raise AdapterError("Docker 命令目標不明或不在白名單")


def seed_create_argv(runtime: Runtime, args: list[str], helper: str, bundle: str) -> list[str]:
    """Translate only the exact offline seed-repo invocation, never extra mounts."""
    if (not helper.startswith(f"thala-m5-t0-{runtime.run_id}-seed-repo-")
            or ("container", helper) not in runtime.pending_creates):
        raise AdapterError("seed helper 未在建立前登記 pending")
    bundle_path = Path(bundle).resolve()
    if not bundle_path.is_relative_to(runtime.run_root.resolve()) or not bundle_path.is_file():
        raise AdapterError("seed bundle 超出本 run")
    # The host CLI uses the canonical volume as a logical alias. Match its full
    # invocation before translating, so no canonical name reaches Docker.
    expected = ["run", "--rm", "-i", "--entrypoint", "python3", "--network", "none",
                "--mount", "type=volume,src=thala-git,dst=/git",
                "--mount", f"type=bind,src={runtime.config_dir},dst=/etc/thala,readonly",
                "--mount", f"type=bind,src={bundle_path},dst=/bundle,readonly",
                runtime.image_ref, "-", "0", "1", str(bundle_path)]
    if args != expected:
        raise AdapterError("seed-repo argv／mount 不符合完整白名單")
    git_volume = runtime.volumes["git"]
    authorize_docker(runtime, ["volume", "inspect", git_volume])
    translated = ["create", "--name", helper, "--label", f"{RUN_LABEL}={runtime.run_id}",
                  "--label", f"{OWNER_LABEL}={runtime.owner_token}",
                  "--label", f"thala.m5-t0.resource={helper}", *expected[2:]]
    translated[translated.index("type=volume,src=thala-git,dst=/git")] = (
        f"type=volume,src={git_volume},dst=/git")
    translated[translated.index(runtime.image_ref)] = runtime.image_id
    return translated


def docker_guard_config(runtime: Runtime) -> dict:
    """Snapshot the registered resources for either generated Docker guard."""
    real_docker = shutil.which(runtime.docker)
    if not real_docker:
        raise AdapterError("找不到 Docker CLI")
    config = {key: getattr(runtime, key) for key in (
        "run_id", "owner_token", "image_id", "image_ref", "registered_containers",
        "registered_volumes", "volume_mountpoints", "docker_env")}
    config.update(docker=real_docker, temp_root=str(runtime.run_root.parent),
                  user_home=str(runtime.user_home),
                  fake_judgment_curl=str(runtime.fake_judgment_curl)
                  if runtime.fake_judgment_curl else None,
                  pending_creates=list(runtime.pending_creates.items()))
    return config


def docker_guard_runtime(config: dict) -> Runtime:
    """Restore the shared registry and verify raw runtime ownership and mounts."""
    runtime = Runtime(config["run_id"], temp_root=config["temp_root"], docker=config["docker"],
                      env=config["docker_env"], user_home=config["user_home"], image=config["image_ref"])
    for key in ("owner_token", "image_id", "registered_containers", "registered_volumes",
                "volume_mountpoints"):
        setattr(runtime, key, config[key])
    runtime.pending_creates = {tuple(key): value for key, value in config["pending_creates"]}
    if config["fake_judgment_curl"]:
        runtime.fake_judgment_curl = Path(config["fake_judgment_curl"])
    runtime.verify_runtime_inspect()
    return runtime


def guard_main(config_path: str, args: list[str]) -> int:
    """Host CLI entry point using the same Runtime ownership and argv checks."""
    config = json.loads(Path(config_path).read_text(encoding="utf-8"))
    runtime = docker_guard_runtime(config)
    if args == ["volume", "inspect", "thala-git"] and config.get("seed_helper"):
        args = ["volume", "inspect", runtime.volumes["git"]]
    if args[:1] == ["run"]:
        created_args = seed_create_argv(runtime, args, config.get("seed_helper", ""),
                                        config.get("seed_bundle", ""))
        helper = config["seed_helper"]
        log = Path(config_path).with_name("seed-repo.jsonl")

        def journal(value: dict) -> None:
            with log.open("a", encoding="utf-8") as stream:
                stream.write(json.dumps(value, sort_keys=True) + "\n")
                stream.flush()
                os.fsync(stream.fileno())

        journal({"helper": helper, "state": "pending", "args": created_args})
        # Retain the container until the parent imports its exact-name recovery
        # into Runtime, saves helper logs/inspect, and removes it explicitly.
        created = runtime._docker(*created_args, timeout=60)
        if created.returncode:
            sys.stderr.write(created.stderr)
            return created.returncode
        runtime._register_created_container(helper, created.stdout.strip())
        record = runtime._inspect_container_owned(helper, runtime.registered_containers[helper])
        mounts = record.get("Mounts", [])
        expected = {("volume", runtime.volumes["git"], runtime.volume_mountpoints[runtime.volumes["git"]], "/git", True),
                    ("bind", None, str(runtime.config_dir), "/etc/thala", False),
                    ("bind", None, config["seed_bundle"], "/bundle", False)}
        actual = {(m.get("Type"), m.get("Name"), m.get("Source"),
                   m.get("Destination"), m.get("RW")) for m in mounts}
        if (len(mounts) != 3 or actual != expected or record.get("Image") != runtime.image_id
                or record.get("HostConfig", {}).get("NetworkMode") != "none"):
            raise AdapterError("seed helper 原始 inspect 的 image／mount／network 不符")
        journal({"helper": helper, "state": "created", "id": record["Id"]})
        return subprocess.call([runtime.docker, "start", "--attach", "--interactive", helper],
                               env=runtime.docker_env)
    authorize_docker(runtime, args)
    return subprocess.call([runtime.docker, *args], env=runtime.docker_env)


def _json_output(output: str, action: str) -> dict:
    start = output.find("{")
    if start < 0:
        raise AdapterError(f"{action} 缺少 JSON payload")
    try:
        value, _ = json.JSONDecoder().raw_decode(output[start:])
    except json.JSONDecodeError as error:
        raise AdapterError(f"{action} JSON payload 無效") from error
    if not isinstance(value, dict):
        raise AdapterError(f"{action} JSON payload 必須是 object")
    return value


def _skill_list_digest(entries: list[dict]) -> str:
    ordered_entries = sorted(entries, key=lambda entry: entry.get("name", ""))
    canonical_entries = json.dumps(ordered_entries, ensure_ascii=False, sort_keys=True,
                                   separators=(",", ":")).encode("utf-8")
    return hashlib.sha256(canonical_entries).hexdigest()


def _configure_fake_runtime(config: dict[str, Any]) -> dict[str, Any]:
    """Route both fake Claude models through the budgeted fake Anthropic profile."""
    profiles = config.get("api_profiles", [])
    anthropic = next((profile for profile in profiles
                      if profile.get("profile") == "anthropic"), None)
    if anthropic is None:
        raise AdapterError("fake runtime 缺少 Anthropic API profile")
    models = anthropic.setdefault("models", [])
    if "claude-sonnet-5-5" not in models:
        models.append("claude-sonnet-5-5")
    config["api_budget_limits"] = dict(config.get("api_budget_limits") or {})
    config["api_budget_limits"].setdefault("anthropic", 72000)
    config["api_budget_limits"]["google-vertex"] = 72000
    # First boot has already persisted the image's zero-budget Vertex v1.
    # Budgets are immutable/versioned: install a fresh configured version.
    for profile in profiles:
        if profile.get("profile") == "google-vertex":
            profile["budget_version"] = int(profile.get("budget_version", 1)) + 1
    config["egress_allowlist"] = {"claude": ["localhost"], "pi": ["localhost"]}
    config["price_table_path"] = "/etc/thala/m5-exit/price-table.json"
    # Coverage's pi reviewer starts before the 1800s cohort hold. Keep this
    # T0-only barrier from racing the image's 1800s reviewer timeout.
    config.setdefault("job_timeout_secs", {})["reviewer"] = 3600
    config["shadow_recording"] = True
    config["shadow_poll_secs"] = 1
    config["shadow_result_deadline_secs"] = 60
    for provider in config.get("judgment_providers", []):
        provider["monthly_cost_cap_micros"] = 10000000
        provider["max_calls_per_hour"] = 10000
        provider["max_attempts"] = 1
    for table in config.get("harness_tables", []):
        if table.get("harness") == "pi":
            table["dispatch_enabled"] = True
    return config


class RuntimeAdapter:
    def __init__(self, runtime: Runtime, *, thala_ctl: str | Path,
                 rehearsal_branch: str = "wt/m5-core/m5-t0-rehearsal-base"):
        if not re.fullmatch(r"wt/m5-core/m5-t0-rehearsal(?:-base)?(?:-[a-z0-9-]+)?", rehearsal_branch):
            raise AdapterError("rehearsal branch 必須為 T0 專用分支")
        self.rehearsal_branch = rehearsal_branch
        self.runtime = runtime
        self.thala_ctl = str(Path(thala_ctl).resolve())
        self._scenario_ready = False
        self._docker_guard = runtime.run_root / "docker-guard"
        self._fixture_config_file = runtime.host_root / "daemon-fixture.json"

    def _verify(self) -> dict[str, Any]:
        self.runtime._check_container_name(self.runtime.name)
        container_id = self.runtime.registered_containers.get(self.runtime.name)
        if not container_id:
            raise AdapterError("runtime 尚未由本 run 登記")
        record = self.runtime._inspect_container_owned(self.runtime.name, container_id)
        labels = record.get("Config", {}).get("Labels") or {}
        if labels.get(RUN_LABEL) != self.runtime.run_id or labels.get(OWNER_LABEL) != self.runtime.owner_token:
            raise AdapterError("runtime run／owner label 驗證失敗")
        self.runtime.verify_runtime_inspect()
        return record

    def _docker(self, *args: str, input_bytes: bytes | None = None, timeout: int = 60) -> bytes:
        self._verify()
        authorize_docker(self.runtime, args)
        result = subprocess.run([self.runtime.docker, *args], env=self.runtime.docker_env,
                                input=input_bytes, stdout=subprocess.PIPE, stderr=subprocess.PIPE,
                                check=False, timeout=timeout)
        if result.returncode:
            detail = (result.stderr or result.stdout).decode("utf-8", "replace")[-1200:]
            raise AdapterError(f"Docker 操作失敗（{result.returncode}）：{detail}")
        return result.stdout

    def stage_json(self, container_path: str, value: object) -> None:
        if not container_path.startswith("/claim/m5-t0/") or ".." in Path(container_path).parts:
            raise AdapterError("claim staging 路徑超出本 run fixture")
        name = Path(container_path).name
        if not re.fullmatch(r"[A-Za-z0-9._-]+\.json", name):
            raise AdapterError("claim staging 檔名不合法")
        host_file = self.runtime.host_root / f"stage-{name}"
        host_file.write_text(json.dumps(value, ensure_ascii=False, sort_keys=True) + "\n", encoding="utf-8")
        self._docker("exec", "--user", "0", self.runtime.name, "mkdir", "-p", "/claim/m5-t0")
        self._docker("cp", str(host_file), f"{self.runtime.name}:{container_path}")

    def cli(self, *args: str, input_text: str | None = None) -> str:
        if not args:
            raise AdapterError("產品命令不可為空")
        if args[0] == "intervene" and args[1:2] != ("unclassified",):
            raise AdapterError("T0 evidence 僅允許 intervene unclassified")
        if args[0] not in {"intervene", "reload", "seed-repo", "sync-skills", "admin", "intake", "report", "status", "submit", "decide", "trial"}:
            raise AdapterError("產品命令不在 T0-04 adapter allowlist")
        self._verify()
        env = dict(self.runtime.docker_env)
        env.update(self.runtime.temporary_environment())
        helper = None
        bundle = None
        if args[0] == "seed-repo":
            if len(args) != 2:
                raise AdapterError("T0 seed-repo 只接受本 run bundle")
            bundle = str(Path(args[1]).resolve())
            if not Path(bundle).is_relative_to(self.runtime.run_root) or not Path(bundle).is_file():
                raise AdapterError("T0 seed bundle 超出本 run")
            helper = f"thala-m5-t0-{self.runtime.run_id}-seed-repo-{uuid.uuid4().hex}"
            self.runtime._assert_absent("container", helper)
            self.runtime._begin_create("container", helper)
        try:
            env["PATH"] = f"{self._guard_dir(seed_helper=helper, seed_bundle=bundle)}:{env.get('PATH', os.defpath)}"
            (self.runtime.host_root / "audit").mkdir(parents=True, exist_ok=True, mode=0o700)
            command = ([self.thala_ctl, *args] if args[0] in {"reload", "seed-repo", "sync-skills"}
                       else [self.thala_ctl, "exec", *args])
            if args[0] == "seed-repo":
                env["THALA_IMAGE"] = self.runtime.image_ref
            # Kill the whole host CLI/guard process group on timeout, then
            # recover the pending exact name. No child may create it later.
            with subprocess.Popen(command, env=env, stdin=subprocess.PIPE,
                                  stdout=subprocess.PIPE, stderr=subprocess.PIPE,
                                  text=True, encoding="utf-8", errors="replace",
                                  start_new_session=True) as process:
                try:
                    stdout, stderr = process.communicate(input_text, timeout=180)
                except BaseException:
                    try:
                        os.killpg(process.pid, signal.SIGKILL)
                    except ProcessLookupError:
                        pass
                    process.communicate()
                    raise
                result = subprocess.CompletedProcess(command, process.returncode, stdout, stderr)
        finally:
            if helper:
                self._recover_seed_helper(helper)
        if result.returncode:
            raise AdapterError(f"thala-ctl {command[1:]} 失敗（{result.returncode}）："
                                f"{(result.stderr or result.stdout).strip()[-1600:]}")
        return result.stdout

    def record_empty_control_group(self) -> str:
        """Use the existing M5 stdin helper and owner-guarded Docker path for a zero-sample T0 report."""
        self._verify()
        helper = Path(__file__).resolve().parents[2] / "scripts" / "container" / "thala-ctl.d" / "m5.sh"
        script = (
            '. "$1"; thala_ctl_m5_exec_stdin "$2" trial envelope status --control-group-stdin; '
            'status=$?; printf "%s\\n" "$THALA_M5_EXEC_OUT"; exit "$status"'
        )
        env = dict(self.runtime.docker_env)
        env.update(self.runtime.temporary_environment())
        env["PATH"] = f"{self._guard_dir()}:{env.get('PATH', os.defpath)}"
        result = subprocess.run(["bash", "-c", script, "m5-t0-envelope", str(helper), "[]"],
                                env=env, stdout=subprocess.PIPE, stderr=subprocess.PIPE,
                                check=False, text=True, encoding="utf-8", errors="replace",
                                timeout=180)
        if result.returncode:
            raise AdapterError("T0 control-group stdin report 失敗：" +
                               (result.stderr or result.stdout).strip()[-1200:])
        return result.stdout

    def _guard_dir(self, *, seed_helper: str | None = None, seed_bundle: str | None = None) -> str:
        self._docker_guard.mkdir(parents=True, exist_ok=True, mode=0o700)
        config = docker_guard_config(self.runtime)
        config.update(seed_helper=seed_helper, seed_bundle=seed_bundle)
        config_path = self._docker_guard / "config.json"
        config_path.write_text(json.dumps(config, sort_keys=True) + "\n", encoding="utf-8")
        script = f'''#!/usr/bin/env python3
import sys
sys.path.insert(0, {str(Path(__file__).resolve().parent)!r})
from m5_t0_adapter import guard_main
try:
    raise SystemExit(guard_main({str(config_path)!r}, sys.argv[1:]))
except (OSError, RuntimeError, ValueError) as error:
    raise SystemExit("T0 owner guard: " + str(error))
'''
        guard = self._docker_guard / "docker"
        guard.write_text(script, encoding="utf-8")
        guard.chmod(0o700)
        return str(self._docker_guard)

    def _recover_seed_helper(self, helper: str) -> None:
        """Resolve even a lost create reply before Runtime snapshots/cleanup."""
        self.runtime._recover_created_resource("container", helper)
        if helper not in self.runtime.registered_containers:
            return
        container_id = self.runtime.registered_containers[helper]
        record = self.runtime._inspect_container_owned(helper, container_id)
        evidence = self.runtime.host_root / "seed-helper-evidence"
        evidence.mkdir(exist_ok=True, mode=0o700)
        (evidence / f"{helper}-inspect.json").write_text(
            json.dumps(record, sort_keys=True) + "\n", encoding="utf-8")
        logs = self.runtime._docker("logs", container_id)
        self.runtime._require(logs, "保存 seed helper logs")
        (evidence / f"{helper}.log").write_text(logs.stdout + logs.stderr, encoding="utf-8")
        # A recovered helper stays registered if saving evidence or removal
        # fails, so Runtime's failure snapshot/cleanup still sees it.
        self.runtime.remove_container(helper)

    def install_harness_scenario(self) -> None:
        """Install the fixture-controlled fake harness shim in the private claim volume."""
        fixture = Path(__file__).resolve().parent / "fixtures" / "m5-t0" / "harness.py"
        self._docker("exec", "--user", "0", self.runtime.name, "mkdir", "-p", "/claim/m5-t0/bin")
        self._docker("cp", str(fixture), f"{self.runtime.name}:/claim/m5-t0/harness.py")
        shim = '''#!/bin/sh
set -eu
case "${1:-}" in
  --version|version|auth|login|usage|quota)
    export THALA_FAKE_AS="${THALA_FAKE_AS:-claude}" THALA_FAKE_SCENARIO=/claim/m5-t0/discovery.json
    exec /opt/harness/libexec/thala-fake-harness "$@"
    ;;
esac
name=${THALA_FAKE_AS:-claude}
prompt="${HOME:?}/m5-t0-prompt-$$.txt"
file="${HOME:?}/m5-t0-scenario-$$.json"
cat > "$prompt"
scenario="$(python3 -I /claim/m5-t0/harness.py "$name" < "$prompt")"
printf '%s\\n' "$scenario" > "$file"
export THALA_FAKE_AS="$name" THALA_FAKE_SCENARIO="$file"
if /opt/harness/libexec/thala-fake-harness "$@" < "$prompt"; then
  status=0
else
  status=$?
fi
python3 -I -c 'import json,os,pathlib; p=pathlib.Path(os.environ["HOME"])/"payload.json"; d=json.loads(p.read_text()) if p.exists() else None; d.pop("observed_agent_model",None) if isinstance(d,dict) else None; p.write_text(json.dumps(d,separators=(",",":"))) if isinstance(d,dict) else None'
exit "$status"
'''
        shim_file = self.runtime.host_root / "claude-shim"
        shim_file.write_text(shim, encoding="utf-8")
        self._docker("cp", str(shim_file), f"{self.runtime.name}:/claim/m5-t0/bin/claude")
        self._docker("exec", "--user", "0", self.runtime.name,
                     "chmod", "0555", "/claim/m5-t0/bin/claude")
        pi_shim = self.runtime.host_root / "pi-shim"
        pi_shim.write_text(shim.replace("set -eu\n", "set -eu\nexport THALA_FAKE_AS=pi\n", 1), encoding="utf-8")
        self._docker("cp", str(pi_shim), f"{self.runtime.name}:/claim/m5-t0/bin/pi")
        self._docker("exec", "--user", "0", self.runtime.name,
                     "chmod", "0555", "/claim/m5-t0/bin/pi")
        self._docker("exec", "--user", "0", self.runtime.name,
                     "mkdir", "-p", "/claim/m5-t0/credentials/claude")
        credential_file = self.runtime.creds_dir / "claude" / ".credentials.json"
        credential_file.parent.mkdir(parents=True, exist_ok=True)
        credential_file.write_text('{"t0_fixture":true}\n', encoding="utf-8")
        self._docker("cp", str(credential_file),
                     f"{self.runtime.name}:/claim/m5-t0/credentials/claude/.credentials.json")
        self._docker("exec", "--user", "0", self.runtime.name,
                     "chmod", "0444", "/claim/m5-t0/credentials/claude/.credentials.json")
        # These are authored fake values, never read from the user's auth stores.
        creds = self.runtime.host_root / "creds"
        for relative, content in (("pi/key", "t0-fake-anthropic-key"),
                                  ("pi/vertex-key", "t0-fake-vertex-key"),
                                  ("jev/key", "t0-fake-judgment-key-123456")):
            path = creds / relative
            path.parent.mkdir(parents=True, exist_ok=True)
            path.write_text(content + "\n", encoding="utf-8")
        for name in ("pi", "jev"):
            self._docker("cp", str(creds / name), f"{self.runtime.name}:/claim/m5-t0/credentials")
        self._docker("exec", "--user", "0", self.runtime.name,
                     "chmod", "-R", "a+rX", "/claim/m5-t0/credentials")
        fake_curl = self.runtime.host_root / "fake-jev-curl.py"
        shutil.copyfile(fixture.parent / "fake_jev_curl.py", fake_curl)
        fake_curl.chmod(0o555)
        discovery = {
            "paid_call": False, "login_status": "Logged in",
            "claude_login_status": "{\"loggedIn\":true}",
            "harness_from_executable": True, "claude_assistant_identity": True,
            "skill_usage_reported": True, "used_skills": [], "claude_quota_output": "available",
        }
        discovery_file = self.runtime.host_root / "discovery.json"
        discovery_file.write_text(json.dumps(discovery, sort_keys=True) + "\n", encoding="utf-8")
        self._docker("cp", str(discovery_file), f"{self.runtime.name}:/claim/m5-t0/discovery.json")
        raw_config = self._docker("exec", "--user", "0", self.runtime.name,
                                  "cat", "/opt/thala/daemon.default.json")
        try:
            config = json.loads(raw_config)
        except json.JSONDecodeError as error:
            raise AdapterError("image default daemon config 無效") from error
        config = _configure_fake_runtime(config)
        config["repo_id"] = "hamanpaul/paulsha-thala"
        config.setdefault("paths", {})["skills_root"] = "/skills/current"
        config["paths"]["credential_source_dir"] = "/run/thala-cred-src"
        config["paths"]["credential_source_home"] = "/run/thala-cred-src"
        inherited = config.setdefault("inherited_env", {})
        inherited.pop("THALA_FAKE_AS", None)
        inherited["THALA_FAKE_SCENARIO"] = "/claim/m5-t0/discovery.json"
        inherited["PATH"] = "/claim/m5-t0/bin:" + inherited.get("PATH", os.defpath)
        config.setdefault("harness_executables", {})["claude"] = "/claim/m5-t0/bin/claude"
        config["harness_executables"]["pi"] = "/claim/m5-t0/bin/pi"
        (self.runtime.config_dir / "daemon.json").write_text(
            json.dumps(config, ensure_ascii=False, sort_keys=True) + "\n", encoding="utf-8")
        self._fixture_config_file.write_text(
            json.dumps(config, ensure_ascii=False, sort_keys=True) + "\n", encoding="utf-8")
        self._scenario_ready = True

    def _fixture_repo_bundle(self, source_tree: str) -> tuple[Path, str]:
        """Create offline m5-trial/m5-inject refs and a seed-repo bundle."""
        if not re.fullmatch(r"[0-9a-f]{40}|[0-9a-f]{64}", source_tree):
            raise AdapterError("image source tree 格式無效")
        git_env = {"PATH": os.environ.get("PATH", os.defpath),
                   "HOME": str(self.runtime.home), "LANG": os.environ.get("LANG", "C.UTF-8")}
        repo_root = Path(__file__).resolve().parents[2]

        def git(cwd: Path, *args: str) -> subprocess.CompletedProcess:
            cwd = cwd.resolve()
            if not cwd.is_relative_to(self.runtime.run_root.resolve()):
                raise AdapterError("T0 git 工作目錄超出本 run 暫存根")
            probe = subprocess.run(["git", "-C", str(cwd), "rev-parse", "--absolute-git-dir"],
                                   env=git_env, cwd=cwd, stdout=subprocess.PIPE,
                                   stderr=subprocess.PIPE, check=False, text=True)
            if probe.returncode:
                raise AdapterError("無法確認 T0 git-dir")
            git_dir = Path(probe.stdout.strip()).resolve()
            if not git_dir.is_relative_to(self.runtime.run_root.resolve()):
                raise AdapterError("拒絕操作本 run 暫存根外的 git-dir")
            return subprocess.run(["git", "-C", str(cwd), *args], env=git_env, cwd=cwd,
                                  stdout=subprocess.PIPE, stderr=subprocess.PIPE, check=False,
                                  text=True)

        # Copy only reachable source history into this run before resolving
        # the image tree. All ref writes then target repositories under run_root.
        source_repo = self.runtime.run_root / "source-snapshot.git"
        source_repo.mkdir(mode=0o700)
        initialized = subprocess.run(["git", "init", "--bare", str(source_repo)], env=git_env,
                                     cwd=self.runtime.run_root, stdout=subprocess.PIPE,
                                     stderr=subprocess.PIPE, check=False, text=True)
        if initialized.returncode:
            raise AdapterError("無法建立本 run 的來源 repo snapshot")
        probe = subprocess.run(["git", "-C", str(source_repo), "rev-parse", "--absolute-git-dir"],
                              env=git_env, cwd=source_repo, stdout=subprocess.PIPE,
                              stderr=subprocess.PIPE, check=False, text=True)
        if (probe.returncode or not Path(probe.stdout.strip()).resolve().is_relative_to(
                self.runtime.run_root.resolve())):
            raise AdapterError("來源 snapshot git-dir 未位於本 run")
        # 建構參數明確指定時優先（T0-09）；否則讀 THALA_T0_REHEARSAL_BRANCH，再退回共用預設（T0-08）。
        default_branch = "wt/m5-core/m5-t0-rehearsal-base"
        rehearsal_branch = (self.rehearsal_branch if self.rehearsal_branch != default_branch
                            else os.environ.get("THALA_T0_REHEARSAL_BRANCH", default_branch))
        if not re.fullmatch(r"wt/m5-core/m5-t0-rehearsal-[A-Za-z0-9._-]+", rehearsal_branch):
            raise AdapterError("T0 rehearsal branch 不符合專用隔離命名")
        rehearsal_ref = "refs/heads/" + rehearsal_branch
        valid = git(source_repo, "check-ref-format", rehearsal_ref)
        if not rehearsal_branch or valid.returncode:
            raise AdapterError("THALA_T0_REHEARSAL_BRANCH 分支格式無效")
        fetched = git(source_repo, "fetch", "--no-tags", str(repo_root),
                      rehearsal_ref + ":refs/heads/rehearsal")
        if fetched.returncode:
            raise AdapterError(f"無法匯入指定 rehearsal 分支：{rehearsal_branch}")
        history = git(source_repo, "log", "refs/heads/rehearsal", "--format=%H %T")
        base_commit = next((line.split()[0] for line in history.stdout.splitlines()
                            if len(line.split()) == 2 and line.split()[1] == source_tree), None)
        if history.returncode or not base_commit:
            raise AdapterError("指定 rehearsal 分支歷史不包含 image source tree")
        fixture_repo = self.runtime.run_root / "fixture-repo"
        fixture_repo.mkdir(mode=0o700)
        initialized = subprocess.run(["git", "init", str(fixture_repo)], env=git_env,
                                     cwd=self.runtime.run_root, stdout=subprocess.PIPE,
                                     stderr=subprocess.PIPE, check=False, text=True)
        if initialized.returncode:
            raise AdapterError("無法初始化本 run fixture repo")
        fetched = git(fixture_repo, "fetch", str(source_repo), base_commit)
        if fetched.returncode:
            raise AdapterError("無法以 image source tree 建立隔離 fixture repo")
        commit = git(fixture_repo, "rev-parse", "FETCH_HEAD")
        if commit.returncode or not re.fullmatch(r"[0-9a-f]{40}\n?", commit.stdout):
            raise AdapterError("無法確認 fixture repo base commit")
        fixture_base = commit.stdout.strip()
        for branch in ("m5-trial", "m5-inject"):
            result = git(fixture_repo, "update-ref", f"refs/heads/{branch}", fixture_base)
            if result.returncode:
                raise AdapterError(f"無法建立 fixture branch {branch}")
        (fixture_repo / ".git" / "HEAD").write_text("ref: refs/heads/m5-trial\n", encoding="ascii")
        bundle = self.runtime.run_root / "fixture-repo.bundle"
        result = git(fixture_repo, "bundle", "create", str(bundle), "HEAD", "m5-trial", "m5-inject")
        if result.returncode:
            raise AdapterError("無法建立離線 fixture repo bundle")
        heads = git(fixture_repo, "bundle", "list-heads", str(bundle))
        refs = {line.split()[-1] for line in heads.stdout.splitlines() if line.split()}
        if heads.returncode or not {"HEAD", "refs/heads/m5-trial", "refs/heads/m5-inject"}.issubset(refs):
            raise AdapterError("fixture bundle 缺少 HEAD 或受管 branches")
        return bundle, fixture_base

    def initialize_j2_environment(self, *, source_tree: str) -> dict:
        """Seed the managed repo and install a complete local skill generation."""
        if not self._scenario_ready:
            raise AdapterError("先安裝本 run fake harness 與 daemon config")
        bundle, base_commit = self._fixture_repo_bundle(source_tree)
        seed = self.cli("seed-repo", str(bundle))
        if "repo=" not in seed or "CLONED" not in seed:
            raise AdapterError("正式 seed-repo 未回報新建受管 repo")
        self.cli("reload")
        local_trial = self._docker("exec", "--user", "thala-core", self.runtime.name,
                                   "git", "-c", "safe.directory=/git/repo", "-C", "/git/repo",
                                   "for-each-ref", "--format=%(refname:short)", "refs/heads/m5-trial")
        if not local_trial.strip():
            self._docker("exec", "--user", "thala-core", self.runtime.name,
                         "git", "-c", "safe.directory=/git/repo", "-C", "/git/repo",
                         "branch", "m5-trial", "refs/remotes/origin/m5-trial")

        skill_source = self.runtime.host_root / "skill-source"
        skill_dir = skill_source / "m5-t0-fixture"
        skill_dir.mkdir(parents=True, mode=0o700)
        (skill_dir / "SKILL.md").write_text(
            "---\nname: m5-t0-fixture\ndescription: Offline T0 fixture skill.\n---\n\n"
            "Use this local fixture skill only for the isolated T0 rehearsal.\n",
            encoding="utf-8")
        sync = self.cli("sync-skills", "--src", str(skill_source))
        if "generation=gen-" not in sync:
            raise AdapterError("正式 sync-skills 未回報 generation")
        self._docker("exec", "--user", "0", self.runtime.name,
                     "mkdir", "-p", "/claim/m5-t0")
        self._docker("cp", str(self.runtime.host_root / "skills"),
                     f"{self.runtime.name}:/claim/m5-t0")
        for path in self.runtime.skills_dir.rglob("*"):
            if not path.is_symlink():
                path.chmod(0o755 if path.is_dir() else 0o644)

        self._recreate_runtime_with_fixture_config()
        reload = self.cli("reload")
        if "OK reload" not in reload:
            raise AdapterError("正式 reload 未確認")
        readiness = self._verify_j2_readiness()
        plans = self._install_workload_plans(readiness["skill_list_digest"])
        return {"base_commit": base_commit, "seed_repo": seed, "sync_skills": sync,
                "reload": reload, "plans": plans, **readiness}

    def _verify_j2_readiness(self) -> dict:
        """Read back Core's skill snapshot and the actual managed branch refs."""
        query = r'''import json, sqlite3
db = sqlite3.connect("file:/state/state.db?mode=ro", uri=True)
db.row_factory = sqlite3.Row
rows = [dict(row) for row in db.execute(
    "SELECT snapshot_id,kind,body_json,body_digest FROM snapshots WHERE kind='skill_list' ORDER BY observed_seq DESC LIMIT 1")]
print(json.dumps({"rows":rows}, sort_keys=True))
'''
        snapshots = _json_output(self._docker("exec", "--user", "0", self.runtime.name,
                                               "python3", "-I", "-c", query).decode("utf-8"),
                                 "Core skill generation readback")
        rows = snapshots.get("rows", [])
        if len(rows) != 1:
            raise AdapterError("Core 尚未回報完整 skill generation snapshot")
        body = json.loads(rows[0].get("body_json", "{}"))
        skill_list = body.get("skill_list") if isinstance(body, dict) else None
        entries = skill_list.get("entries") if isinstance(skill_list, dict) else None
        if not isinstance(entries, list) or not any(
                entry.get("name") == "m5-t0-fixture" and entry.get("validation") == "valid"
                for entry in entries if isinstance(entry, dict)):
            raise AdapterError("Core skill snapshot 未包含有效的 T0 fixture skill")
        branch_output = self._docker("exec", "--user", "thala-core", self.runtime.name,
                                     "git", "-c", "safe.directory=/git/repo", "-C", "/git/repo",
                                     "for-each-ref", "--format=%(refname:short) %(objectname)",
                                     "refs/heads/m5-trial", "refs/heads/m5-inject").decode("utf-8")
        branches = {line.split()[0]: line.split()[1] for line in branch_output.splitlines()
                    if len(line.split()) == 2}
        if set(branches) != {"m5-trial", "m5-inject"} or len(set(branches.values())) != 1:
            raise AdapterError("受管 repo branches 不存在或未共用 fixture base tip")
        self._docker("exec", "--user", "0", self.runtime.name,
                     "test", "-f", "/skills/current/.complete")
        list_digest = _skill_list_digest(entries)
        return {"skill_snapshot_id": rows[0]["snapshot_id"], "branch_tips": branches,
                "skill_generation_complete": True, "skill_list_digest": list_digest}

    def _install_workload_plans(self, skill_list_digest: str) -> list[str]:
        """Stage valid fake planner responses bound to Core's current workflow and skill snapshot."""
        template_path = Path(__file__).resolve().parent / "fixtures" / "wp9-plan.json"
        template = json.loads(template_path.read_text(encoding="utf-8"))
        plan_dir = self.runtime.host_root / "plans"
        plan_dir.mkdir(mode=0o700)
        names = []
        for claim_id in ("m5-t0-cohort-1", "m5-t0-cohort-2", "m5-t0-cohort-3"):
            plan = json.loads(json.dumps(template))
            plan.update(claim=claim_id, id=f"plan-{claim_id}",
                        workflow=SATISFY_UNTIL_DONE_IDENTITY,
                        skill_list_digest=skill_list_digest)
            plan["acceptance_mapping"]["AC-3"] = {"stage": "integration-gate"}
            path = plan_dir / f"{claim_id}.json"
            path.write_text(json.dumps(plan, ensure_ascii=False, sort_keys=True) + "\n", encoding="utf-8")
            names.append(path.name)

        coverage = json.loads(json.dumps(template))
        coverage.update(claim="m5-t0-coverage", id="plan-m5-t0-coverage",
                        workflow=CROSS_VALIDATION_IDENTITY, skill_list_digest=skill_list_digest,
                        acceptance_mapping={"AC-1": {"stage": "review"}}, gate_pins=[],
                        required_closing_operations=["create_candidate_ref", "delete_branch"])
        coverage["stages"] = [
            {"id": "build", "inputs": ["spec"], "outputs": ["candidate"],
             "persona": "builder", "required_skill_digests": []},
            {"id": "review", "inputs": ["current_candidate"], "outputs": ["review"],
             "persona": "reviewer", "required_skill_digests": []},
        ]
        coverage_path = plan_dir / "m5-t0-coverage.json"
        coverage_path.write_text(json.dumps(coverage, ensure_ascii=False, sort_keys=True) + "\n",
                                 encoding="utf-8")
        names.append(coverage_path.name)
        self._docker("exec", "--user", "0", self.runtime.name,
                     "mkdir", "-p", "/claim/m5-t0/plans")
        self._docker("cp", str(plan_dir), f"{self.runtime.name}:/claim/m5-t0")
        self._docker("exec", "--user", "0", self.runtime.name,
                     "chmod", "-R", "a+rX", "/claim/m5-t0/plans")
        return names

    def install_fake_freeze(self, *, source_tree: str, stamp: str, parallel_window_secs: int = 1800,
                            rc_subset_fixtures: list[str] | None = None) -> dict:
        """Build an isolated fixture repo, generate the signed fake bundle, and install J14."""
        if not re.fullmatch(r"[0-9]{8}T[0-9]{6}Z", stamp):
            raise AdapterError("preflight stamp 格式無效")
        if rc_subset_fixtures is not None and (
                not rc_subset_fixtures or len(set(rc_subset_fixtures)) != len(rc_subset_fixtures)
                or any(not re.fullmatch(r"[A-Za-z0-9_-]+", item) for item in rc_subset_fixtures)):
            raise AdapterError("RC subset fixture 集合無效")
        j2 = self.initialize_j2_environment(source_tree=source_tree)

        fixtures = Path(__file__).resolve().parent / "fixtures" / "m5-t0"
        templates = {
            "freeze": json.loads((fixtures / "freeze-template.json").read_text(encoding="utf-8")),
            "price_table": json.loads((fixtures / "price-table.json").read_text(encoding="utf-8")),
            "signoffs": json.loads((fixtures / "signoffs.json").read_text(encoding="utf-8")),
        }
        if parallel_window_secs <= 0:
            raise AdapterError("parallel window 必須為正值")
        templates["freeze"]["parallel_window_secs"] = parallel_window_secs
        if rc_subset_fixtures is not None:
            # R17: override generator input, before digest calculation and J14.
            templates["freeze"]["rc_subset_fixtures"] = list(rc_subset_fixtures)
        templates["price_table"]["entries"].append({
            "agent_model": {"harness": "jev", "model": "jev-latest"},
            "input_micros_per_mtok": 1, "output_micros_per_mtok": 1,
            "cache_read_micros_per_mtok": 1, "cache_write_micros_per_mtok": 1,
            "per_request_micros": None,
        })
        gates = self._verify_fixture_gates(j2["base_commit"])
        template_bytes = json.dumps(templates, ensure_ascii=False, sort_keys=True).encode()
        generated_raw = self._docker(
            "exec", "-i", "--user", "thala-core", self.runtime.name,
            "/usr/local/libexec/thala-m5-fake-freeze", "--repo-dir", "/git/repo",
            "--config", "/etc/thala/daemon.json", "--preflight-stamp", stamp,
            input_bytes=template_bytes)
        try:
            generated = json.loads(generated_raw)
        except json.JSONDecodeError as error:
            raise AdapterError("fake-freeze generator 輸出無效") from error
        if set(generated) != {"freeze.json", "price-table.json", "issues.json", "signoffs.json",
                             f"preflight-{stamp}.json", "fake-bundle.json"}:
            raise AdapterError("fake-freeze generator 輸出檔案集合不符")
        evidence_dir = self.runtime.config_dir / "m5-exit"
        evidence_dir.mkdir(parents=True, exist_ok=True, mode=0o755)
        for filename, value in generated.items():
            path = evidence_dir / filename
            path.write_text(json.dumps(value, ensure_ascii=False, sort_keys=True, indent=2) + "\n",
                            encoding="utf-8")
        self.cli("trial", "freeze", "install", "--file", "/etc/thala/m5-exit/freeze.json")
        status = self.cli("trial", "freeze", "status")
        if "freeze=" not in status:
            raise AdapterError("freeze install 後沒有讀回有效 freeze")
        return {"freeze_status": status, "files": sorted(generated),
                "base_commit": j2["base_commit"], "source_tree": source_tree,
                "gates": gates, "j2": j2}

    def _verify_fixture_gates(self, base_commit: str) -> dict:
        """Read the immutable seed commit; never patch the repo after J14."""
        fixture_dir = Path(__file__).resolve().parent / "fixtures" / "m5-t0"
        for source, target in (("gates/unit.json", ".thala/gates/unit.json"),
                               ("gates/integration.json", ".thala/gates/integration.json"),
                               ("gate.py", "gate.py"), ("m5_t0_candidate.py", "m5_t0_candidate.py")):
            actual = self._docker("exec", "--user", "thala-core", self.runtime.name,
                                  "git", "-c", "safe.directory=/git/repo", "-C", "/git/repo",
                                  "show", f"{base_commit}:{target}")
            if actual != (fixture_dir / source).read_bytes():
                raise AdapterError("rehearsal base gate fixture 與目前 fixture 不符")
        return {"commit": base_commit, "branch": "m5-trial", "gates": ["unit", "integration"],
                "seeded_before_freeze": True}

    def _recreate_runtime_with_fixture_config(self) -> None:
        """Restart this registered runtime after fixture repo and config are in place."""
        if not self._scenario_ready:
            raise AdapterError("先安裝本 run fake harness 與 daemon config")
        for volume in self.runtime.volumes.values():
            self.runtime._check_volume_name(volume)
            self.runtime._inspect_volume_owned(volume, self.runtime.registered_volumes[volume])
        if not self._fixture_config_file.is_file():
            raise AdapterError("重建 runtime 前缺少本 run fake harness 設定")
        shutil.copyfile(self._fixture_config_file, self.runtime.config_dir / "daemon.json")
        self.runtime.recreate_runtime(fake_judgment_curl=self.runtime.host_root / "fake-jev-curl.py", extra_env=(
            ("THALA_CONFIG", "/etc/thala/daemon.json"),
            ("THALA_CLAUDE_BIN", "/claim/m5-t0/bin/claude"),
            ("THALA_PI_BIN", "/claim/m5-t0/bin/pi"),
        ))
        curl_target = self._docker("exec", "--user", "0", self.runtime.name,
                                   "readlink", "/usr/local/bin/curl").decode("utf-8").strip()
        if curl_target != "/claim/m5-t0/bin/curl":
            raise AdapterError("rehearsal image 缺少 R24 claim curl 接線")

    def release_harness(self) -> None:
        if not self._scenario_ready:
            raise AdapterError("fake harness 尚未安裝")
        self._docker("exec", "--user", "0", self.runtime.name,
                     "touch", "/claim/m5-t0/release")

    def release_model_window(self) -> None:
        self._docker("exec", "--user", "0", self.runtime.name,
                     "touch", "/claim/m5-t0/release-final")

    def observe(self) -> dict:
        """Read product status, per-claim status and cohort report; never writes state."""
        self._verify()
        claim_ids = ("m5-t0-cohort-1", "m5-t0-cohort-2", "m5-t0-cohort-3", "m5-t0-coverage")
        # Keep the public CLI status path exercised for each root, then use a
        # read-only SQLite connection for exact terminal/job/operation facts.
        for claim_id in claim_ids:
            self.cli("status", "--claim", claim_id, "--json")
        query = r'''import json, sqlite3
ids = ("m5-t0-cohort-1", "m5-t0-cohort-2", "m5-t0-cohort-3", "m5-t0-coverage")
db = sqlite3.connect("file:/state/state.db?mode=ro", uri=True)
db.row_factory = sqlite3.Row
db.execute("BEGIN")
marks = ",".join("?" for _ in ids)
claims = [dict(row) for row in db.execute(
    f"SELECT c.claim_id,c.root_claim_id,c.closure_kind,w.kind AS workflow_kind,l.kind AS lane_kind "
    f"FROM claims c JOIN workflows w ON w.workflow_identity=c.workflow_identity "
    f"LEFT JOIN claim_lanes cl ON cl.claim_id=c.claim_id "
    f"LEFT JOIN measurement_lanes l ON l.lane_id=cl.lane_id WHERE c.claim_id IN ({marks})", ids)]
jobs = [dict(row) for row in db.execute(
    f"SELECT j.claim_id,j.job_id,j.attempt,j.stage_id,j.persona,j.state,j.terminal_collected, "
    f"j.agent_harness,j.agent_model,j.launched_unix,j.input_manifest_json, "
    f"(SELECT uid FROM uid_leases u WHERE u.job_id=j.job_id AND u.attempt=j.attempt ORDER BY leased_seq DESC LIMIT 1) AS uid, "
    f"(SELECT terminal_unix FROM job_result_clock k WHERE k.job_id=j.job_id AND k.attempt=j.attempt) AS terminal_unix, "
    f"(SELECT r.outcome FROM job_results r WHERE r.job_id=j.job_id AND r.attempt=j.attempt "
    f"AND r.acceptance='applied' ORDER BY r.result_seq DESC LIMIT 1) AS result_outcome "
    f", (SELECT r.terminal_exit FROM job_results r WHERE r.job_id=j.job_id AND r.attempt=j.attempt "
    f"AND r.acceptance='applied' ORDER BY r.result_seq DESC LIMIT 1) AS terminal_exit "
    f"FROM jobs j WHERE j.claim_id IN ({marks})", ids)]
coverage_evidence = [dict(row) for row in db.execute(
    "SELECT e.claim_id,e.producer_kind,e.verdict,e.accepted,e.criteria_json,j.persona,j.stage_id "
    "FROM evidence e JOIN jobs j ON j.job_id=e.origin_job_id AND j.attempt=e.origin_attempt "
    "WHERE e.claim_id=?", ("m5-t0-coverage",))]
operations = [dict(row) for row in db.execute(
    f"SELECT claim_id,kind,result_kind,ship_candidate_id FROM git_operations WHERE claim_id IN ({marks})", ids)]
gate_evidence = [dict(row) for row in db.execute(
    f"SELECT claim_id,producer_kind,gate_identity,verdict,accepted,criteria_json,subject_kind,subject_id,"
    f"origin_job_id,origin_attempt FROM evidence WHERE producer_kind='gate' AND claim_id IN ({marks})", ids)]
ships = [dict(row) for row in db.execute(
    f"SELECT claim_id,ship_candidate_id,source_candidate_id FROM ship_candidates WHERE claim_id IN ({marks})", ids)]
tips = [dict(row) for row in db.execute(
    "SELECT body_json FROM snapshots WHERE kind='git_target_tip'")]
views = [dict(row) for row in db.execute(
    f"SELECT claim_id,view_json FROM derived_views WHERE claim_id IN ({marks})", ids)]
egress = [dict(row) for row in db.execute("SELECT job_id,attempt,harness,hosts_json,ips_json FROM egress_resolutions")]
shadow = {"inputs": db.execute("SELECT count(*) FROM judgment_shadow_inputs").fetchone()[0],
          "results": db.execute("SELECT count(*) FROM judgment_shadow_results").fetchone()[0],
          "pending": db.execute("SELECT count(*) FROM judgment_shadow_inputs i WHERE NOT EXISTS "
                                "(SELECT 1 FROM judgment_shadow_results r WHERE r.shadow_id=i.shadow_id)").fetchone()[0],
          "outcomes": [dict(row) for row in db.execute("SELECT outcome,count(*) AS count FROM judgment_provider_calls GROUP BY outcome")]}
print(json.dumps({"claims":claims,"jobs":jobs,"git_operations":operations,"egress_resolutions":egress,"shadow":shadow,
                  "coverage_evidence":coverage_evidence,
                  "gate_evidence":gate_evidence,"ship_candidates":ships,
                  "target_tip_snapshots":tips,"derived_views":views},sort_keys=True))
'''
        observed = _json_output(self._docker("exec", "--user", "0", self.runtime.name,
                                             "python3", "-I", "-c", query).decode("utf-8"),
                                "read-only store observation")
        report_raw = self.cli("report", "--cohort", "--format", "json")
        report = _json_output(report_raw, "cohort report")
        items = report.get("items")
        counted = [claim for item in items if isinstance(item, dict)
                   for claim in item.get("claims", []) if isinstance(claim, str)] if isinstance(items, list) else None
        observed["cohort_report"] = {"claim_ids": counted} if counted is not None else {}
        tips = observed.pop("target_tip_snapshots", [])
        observed["derived_views"] = observed.get("derived_views", [])
        observed["target_tip_ready"] = any(
            (body := json.loads(row.get("body_json", "{}"))).get("git_target_tip", {}).get("repo")
            == "hamanpaul/paulsha-thala"
            and body["git_target_tip"].get("branch") == "m5-trial"
            for row in tips if isinstance(row, dict))
        (self.runtime.host_root / "last-observation.json").write_text(
            json.dumps(observed, ensure_ascii=False, sort_keys=True, indent=2) + "\n", encoding="utf-8")
        return observed


__all__ = ["AdapterError", "RuntimeAdapter"]
