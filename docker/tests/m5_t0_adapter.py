#!/usr/bin/env python3
"""Owner-checked host adapter for the T0-04 workload."""
from __future__ import annotations

import json
import os
from pathlib import Path
import re
import shutil
import subprocess
import tempfile
from typing import Any

from m5_t0_runtime import OWNER_LABEL, RUN_LABEL, Runtime


class AdapterError(RuntimeError):
    """A workload operation failed or failed an ownership check."""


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


class RuntimeAdapter:
    def __init__(self, runtime: Runtime, *, thala_ctl: str | Path):
        self.runtime = runtime
        self.thala_ctl = str(Path(thala_ctl).resolve())
        self._scenario_ready = False
        self._docker_guard = runtime.run_root / "docker-guard"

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
        result = subprocess.run([self.runtime.docker, *args], env=self.runtime.docker_env,
                                input=input_bytes, stdout=subprocess.PIPE, stderr=subprocess.PIPE,
                                check=False, timeout=timeout)
        if result.returncode:
            detail = (result.stderr or result.stdout).decode("utf-8", "replace")[-1200:]
            raise AdapterError(f"Docker 操作失敗（{result.returncode}）：{detail}")
        return result.stdout

    def stage_json(self, container_path: str, value: dict) -> None:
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
        if args[0] != "reload" and args[0] not in {"admin", "intake", "report", "status", "submit", "trial"}:
            raise AdapterError("產品命令不在 T0-04 adapter allowlist")
        self._verify()
        env = dict(self.runtime.docker_env)
        env.update(self.runtime.temporary_environment())
        env["PATH"] = f"{self._guard_dir()}:{env.get('PATH', os.defpath)}"
        (self.runtime.host_root / "audit").mkdir(parents=True, exist_ok=True, mode=0o700)
        command = [self.thala_ctl, *args] if args[0] == "reload" else [self.thala_ctl, "exec", *args]
        result = subprocess.run(command, env=env,
                                input=input_text, stdout=subprocess.PIPE, stderr=subprocess.PIPE,
                                text=True, encoding="utf-8", errors="replace", check=False,
                                timeout=180)
        if result.returncode:
            raise AdapterError(f"thala-ctl {command[1:]} 失敗（{result.returncode}）："
                                f"{(result.stderr or result.stdout).strip()[-1600:]}")
        return result.stdout

    def _guard_dir(self) -> str:
        self._docker_guard.mkdir(parents=True, exist_ok=True, mode=0o700)
        real_docker = shutil.which(self.runtime.docker)
        if not real_docker:
            raise AdapterError("找不到 Docker CLI")
        guard = self._docker_guard / "docker"
        script = f'''#!/usr/bin/env python3
import json, subprocess, sys
real = {real_docker!r}
name = {self.runtime.name!r}
cid = {self.runtime.registered_containers[self.runtime.name]!r}
run_id = {self.runtime.run_id!r}
owner = {self.runtime.owner_token!r}
check = subprocess.run([real, "inspect", name], text=True, capture_output=True)
if check.returncode:
    raise SystemExit("T0 owner guard: container inspect failed")
try:
    row = json.loads(check.stdout)[0]
    labels = row.get("Config", {{}}).get("Labels") or {{}}
except (ValueError, IndexError, TypeError):
    raise SystemExit("T0 owner guard: invalid inspect")
if row.get("Id") != cid or row.get("Name", "").lstrip("/") != name or labels.get({OWNER_LABEL!r}) != owner or labels.get({RUN_LABEL!r}) != run_id:
    raise SystemExit("T0 owner guard: run／owner mismatch")
args = sys.argv[1:]
targets = [arg for arg in args if arg == name or arg.startswith(name + ":")]
if not targets:
    raise SystemExit("T0 owner guard: Docker operation has no exact runtime target")
raise SystemExit(subprocess.call([real, *args]))
'''
        guard.write_text(script, encoding="utf-8")
        guard.chmod(0o700)
        return str(self._docker_guard)

    def install_harness_scenario(self) -> None:
        """Install the fixture-controlled fake harness shim in the private claim volume."""
        fixture = Path(__file__).resolve().parent / "fixtures" / "m5-t0" / "harness.py"
        self._docker("exec", "--user", "0", self.runtime.name, "mkdir", "-p", "/claim/m5-t0/bin")
        self._docker("cp", str(fixture), f"{self.runtime.name}:/claim/m5-t0/harness.py")
        shim = '''#!/bin/sh
set -eu
name=${THALA_FAKE_AS:-claude}
prompt="${HOME:?}/m5-t0-prompt-$$.txt"
file="${HOME:?}/m5-t0-scenario-$$.json"
cat > "$prompt"
scenario="$(python3 -I /claim/m5-t0/harness.py "$name" < "$prompt")"
printf '%s\\n' "$scenario" > "$file"
export THALA_FAKE_AS="$name" THALA_FAKE_SCENARIO="$file"
exec /opt/harness/libexec/thala-fake-harness "$@" < "$prompt"
'''
        shim_file = self.runtime.host_root / "claude-shim"
        shim_file.write_text(shim, encoding="utf-8")
        self._docker("cp", str(shim_file), f"{self.runtime.name}:/claim/m5-t0/bin/claude")
        self._docker("exec", "--user", "0", self.runtime.name,
                     "chmod", "0555", "/claim/m5-t0/bin/claude")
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
        inherited = config.setdefault("inherited_env", {})
        inherited["THALA_FAKE_AS"] = "claude"
        inherited["THALA_FAKE_SCENARIO"] = "/claim/m5-t0/discovery.json"
        inherited["PATH"] = "/claim/m5-t0/bin:" + inherited.get("PATH", os.defpath)
        config.setdefault("harness_executables", {})["claude"] = "/claim/m5-t0/bin/claude"
        (self.runtime.config_dir / "daemon.json").write_text(
            json.dumps(config, ensure_ascii=False, sort_keys=True) + "\n", encoding="utf-8")
        self._scenario_ready = True

    def install_fake_freeze(self, *, source_tree: str, stamp: str) -> dict:
        """Build an isolated fixture repo, generate the signed fake bundle, and install J14."""
        if not re.fullmatch(r"[0-9a-f]{40}|[0-9a-f]{64}", source_tree):
            raise AdapterError("image source tree 格式無效")
        if not re.fullmatch(r"[0-9]{8}T[0-9]{6}Z", stamp):
            raise AdapterError("preflight stamp 格式無效")
        fixture_repo = self.runtime.run_root / "fixture-repo"
        fixture_repo.mkdir(mode=0o700)
        env = dict(os.environ, GIT_CONFIG_NOSYSTEM="1", GIT_CONFIG_GLOBAL=os.devnull,
                   GIT_AUTHOR_NAME="T0 fixture", GIT_AUTHOR_EMAIL="t0-fixture@example.invalid",
                   GIT_COMMITTER_NAME="T0 fixture", GIT_COMMITTER_EMAIL="t0-fixture@example.invalid")
        repo_root = Path(__file__).resolve().parents[2]
        history = subprocess.run(["git", "-C", str(repo_root), "log", "--all", "--format=%H %T"],
                                 env=env, stdout=subprocess.PIPE, stderr=subprocess.PIPE,
                                 check=False, text=True)
        base_commit = next((line.split()[0] for line in history.stdout.splitlines()
                            if len(line.split()) == 2 and line.split()[1] == source_tree), None)
        if history.returncode or not base_commit:
            raise AdapterError("host repository does not contain the image source tree")
        commands = [["git", "init", str(fixture_repo)]]
        for argv in commands:
            result = subprocess.run(argv, env=env, stdout=subprocess.PIPE, stderr=subprocess.PIPE, check=False)
            if result.returncode:
                raise AdapterError("無法以 image source tree 建立隔離 fixture repo")
        fetched = subprocess.run(["git", "-C", str(fixture_repo), "fetch", "--depth=1", str(repo_root), base_commit],
                                 env=env, stdout=subprocess.PIPE, stderr=subprocess.PIPE,
                                 check=False, text=True)
        if fetched.returncode:
            raise AdapterError("無法載入 image source tree 到隔離 fixture repo")
        commit = subprocess.run(["git", "-C", str(fixture_repo), "rev-parse", "FETCH_HEAD"], env=env,
                                stdout=subprocess.PIPE, stderr=subprocess.PIPE, check=False, text=True)
        if commit.returncode or not re.fullmatch(r"[0-9a-f]{40}\n?", commit.stdout):
            raise AdapterError("無法確認 fixture repo base commit")
        for branch in ("m5-trial", "m5-inject"):
            result = subprocess.run(["git", "-C", str(fixture_repo), "update-ref",
                                     f"refs/heads/{branch}", commit.stdout.strip()], env=env,
                                   stdout=subprocess.PIPE, stderr=subprocess.PIPE, check=False)
            if result.returncode:
                raise AdapterError(f"無法建立 fixture branch {branch}")
        (fixture_repo / ".git" / "HEAD").write_text("ref: refs/heads/m5-trial\n", encoding="ascii")
        self._docker("exec", "--user", "0", self.runtime.name, "test", "!", "-e", "/git/repo")
        self._docker("cp", str(fixture_repo), f"{self.runtime.name}:/git/repo")
        self._docker("exec", "--user", "0", self.runtime.name,
                     "chown", "-R", "thala-core:thala-core", "/git/repo")
        self._recreate_runtime_with_fixture_config()

        fixtures = Path(__file__).resolve().parent / "fixtures" / "m5-t0"
        templates = {
            "freeze": json.loads((fixtures / "freeze-template.json").read_text(encoding="utf-8")),
            "price_table": json.loads((fixtures / "price-table.json").read_text(encoding="utf-8")),
            "signoffs": json.loads((fixtures / "signoffs.json").read_text(encoding="utf-8")),
        }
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
                "base_commit": commit.stdout.strip(), "source_tree": source_tree}

    def _recreate_runtime_with_fixture_config(self) -> None:
        """Restart this registered runtime after fixture repo and config are in place."""
        if not self._scenario_ready:
            raise AdapterError("先安裝本 run fake harness 與 daemon config")
        for volume in self.runtime.volumes.values():
            self.runtime._check_volume_name(volume)
            self.runtime._inspect_volume_owned(volume, self.runtime.registered_volumes[volume])
        self.runtime.remove_container(self.runtime.name)
        args = ["run", "-d", "--name", self.runtime.name,
                "--label", f"{RUN_LABEL}={self.runtime.run_id}",
                "--label", f"{OWNER_LABEL}={self.runtime.owner_token}",
                "--label", "thala.flavor=ci-test", "--network", "none", "--read-only",
                "--cap-drop=ALL", "--cap-add=DAC_OVERRIDE", "--cap-add=SETUID",
                "--cap-add=SETGID", "--cap-add=CHOWN", "--cap-add=FOWNER", "--cap-add=KILL",
                "--security-opt=no-new-privileges", "--pids-limit", "4096",
                "--tmpfs", "/run/thala:rw,nosuid,nodev,mode=0755",
                "--tmpfs", "/tmp:rw,exec,nosuid,nodev,mode=1777"]
        for kind, name in self.runtime.volumes.items():
            args.extend(("--mount", f"type=volume,src={name},dst=/{kind}"))
        args.extend(("--mount", f"type=bind,src={self.runtime.config_dir},dst=/etc/thala,readonly",
                     "--env", "THALA_CONFIG=/etc/thala/daemon.json", self.runtime.image_id or ""))
        result = self.runtime._docker(*args, timeout=60)
        container_id = self.runtime._require(result, "以 fixture 設定重建 T0 runtime").strip()
        if not container_id:
            raise AdapterError("重建 runtime 未回報 container id")
        self.runtime.registered_containers[self.runtime.name] = container_id
        self.runtime.verify_runtime_inspect()
        self.runtime.initialize()

    def release_harness(self) -> None:
        if not self._scenario_ready:
            raise AdapterError("fake harness 尚未安裝")
        self._docker("exec", "--user", "0", self.runtime.name,
                     "touch", "/claim/m5-t0/release")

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
marks = ",".join("?" for _ in ids)
claims = [dict(row) for row in db.execute(
    f"SELECT c.claim_id,c.root_claim_id,c.closure_kind,w.kind AS workflow_kind,l.kind AS lane_kind "
    f"FROM claims c JOIN workflows w ON w.workflow_identity=c.workflow_identity "
    f"LEFT JOIN claim_lanes cl ON cl.claim_id=c.claim_id "
    f"LEFT JOIN measurement_lanes l ON l.lane_id=cl.lane_id WHERE c.claim_id IN ({marks})", ids)]
jobs = [dict(row) for row in db.execute(
    f"SELECT claim_id,job_id,attempt,persona,state,terminal_collected FROM jobs WHERE claim_id IN ({marks})", ids)]
operations = [dict(row) for row in db.execute(
    f"SELECT claim_id,kind,result_kind FROM git_operations WHERE claim_id IN ({marks})", ids)]
print(json.dumps({"claims":claims,"jobs":jobs,"git_operations":operations},sort_keys=True))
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
        return observed


__all__ = ["AdapterError", "RuntimeAdapter"]
