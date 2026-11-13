#!/usr/bin/env python3
"""T0-08 J23 sibling upgrade adapter and B-11 evidence checks.

The journey owner supplies an already created Runtime with a J13/J14-installed
freeze. This module never imports the executable m5_t0_j13_j14.py as a library,
never seeds successful jobs, and never writes report or RC result files.

--install-probe runs J13/J14, real install/promote and a deliberately failed
post-promote step with real drain/rollback. It does not run formal B-11.
--check reports the remaining mount prerequisites. --self-test is offline only.
"""
from __future__ import annotations

import argparse
from dataclasses import dataclass
import hashlib
import importlib.util
import json
import os
from pathlib import Path
import re
import shutil
import subprocess
import sys
import tempfile
import time
from typing import Callable

ROOT = Path(__file__).resolve().parents[2]
HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE))
from m5_t0_runtime import Runtime, IsolationError, OWNER_LABEL, RUN_LABEL
from m5_t0_adapter import authorize_docker, docker_guard_config, docker_guard_runtime

SOURCE = "t0-fake-external-observations-not-t1-t2"
T0_RC_FIXTURES = ["F-SEC2", "m5_wp18_probe_sampler_smoke"]
TAGS = {"ci-release": "thala-ci-release:t0-08", "ci-test": "thala-ci-test:t0-08",
        "prod": "thala-rc:t0-08"}
TREE = re.compile(r"(?:[0-9a-f]{40}|[0-9a-f]{64})\Z")
DIGEST = re.compile(r"[0-9a-f]{64}\Z")


class Refused(RuntimeError):
    """A missing prerequisite, incompatible build or unsafe resource selection."""


def build_id(tree: str) -> str:
    if not TREE.fullmatch(tree):
        raise Refused("source tree 必須是 Git tree hex")
    return hashlib.sha256(json.dumps(["git-tree", tree], separators=(",", ":")).encode()).hexdigest()


def _pairs(pairs):
    result = {}
    for key, value in pairs:
        if key in result:
            raise Refused("JSON 含重複欄位")
        result[key] = value
    return result


def read_json(path: Path):
    if path.is_symlink() or not path.is_file():
        raise Refused("證據必須為一般檔")
    try:
        return json.loads(path.read_text(encoding="utf-8"), object_pairs_hook=_pairs)
    except (OSError, ValueError) as error:
        raise Refused("證據 JSON 無法讀取") from error


def verify_subset(path: Path, build: str, *, passed: bool) -> dict:
    value = read_json(path)
    if (not isinstance(value, dict) or set(value) != {"build", "passed"}
            or value["build"] != build or type(value["passed"]) is not bool
            or value["passed"] is not passed):
        raise Refused("rc-subset 必須嚴格為 {build, passed} 且符合本 build／結果")
    return value


def ctl_json(text: str) -> dict:
    try:
        value = json.loads(text[text.index("{"):], object_pairs_hook=_pairs)
        if not isinstance(value, dict):
            raise ValueError("not an object")
        return value
    except (ValueError, TypeError) as error:
        raise Refused("CLI JSON 無法讀取") from error


def verify_job(text: str, claim: str, job_ref: str) -> dict:
    view = ctl_json(text).get("job", {})
    job = view.get("job", {})
    ref = job.get("ref", {})
    actual = str(ref.get("job", "")) + "@" + str(ref.get("attempt", ""))
    if (job.get("claim") != claim or actual != job_ref or not job.get("last_runtime_envelope")
            or not view.get("results")):
        raise Refused("升級後真 job 缺少匹配的 claim／attempt／launch／result")
    return view


def verify_report(path: Path, build: str, claim: str) -> dict:
    report = read_json(path)
    if not isinstance(report, dict) or build not in report.get("rc_build_ids", []):
        raise Refused("report 缺少升級 build")
    groups = [group for group in report.get("build_cohorts", []) if group.get("build") == build]
    if len(groups) != 1 or groups[0].get("rc_subset_passed") is not True or not groups[0].get("items"):
        raise Refused("升級 build group 必須有 cohort item 且 rc_subset_passed=true")
    members = [item for item in report.get("items", [])
               if item.get("item") in groups[0]["items"] and claim in item.get("claims", [])]
    if len(members) != 1:
        raise Refused("升級後的真 claim 不在該 build cohort")
    return report


@dataclass(frozen=True)
class Images:
    tree: str
    release: str
    test: str
    prod: str

    @property
    def build(self) -> str:
        return build_id(self.tree)


def pin_images(runtime: Runtime, previous_build: str) -> Images:
    if not DIGEST.fullmatch(previous_build):
        raise Refused("缺少基準 build")
    records = {}
    for flavor, tag in TAGS.items():
        result = runtime._docker("image", "inspect", tag)
        record = runtime._json_one(runtime._require(result, "pin sibling image"), "pin sibling image")
        labels = record.get("Config", {}).get("Labels") or {}
        image = record.get("Id", "")
        tree = labels.get("org.opencontainers.image.revision", "")
        if (labels.get("thala.flavor") != flavor or not TREE.fullmatch(tree)
                or not re.fullmatch(r"sha256:[0-9a-f]{64}", image)):
            raise Refused("sibling image 缺少 flavor／source tree／ID")
        # Reject images that would create unregistered anonymous volumes in the export helper.
        if record.get("Config", {}).get("Volumes"):
            raise Refused("sibling image 宣告匿名 volume")
        records[flavor] = (image, tree)
    trees = {record[1] for record in records.values()}
    if len(trees) != 1:
        raise Refused("R′／T′／P′ 必須來自同一 source tree")
    tree = trees.pop()
    if build_id(tree) == previous_build:
        raise Refused("J23 必須使用真正不同 build")
    return Images(tree, *(records[flavor][0] for flavor in TAGS))


def formal_command(images: Images) -> list[str]:
    # Keep the official form: no --case F-RC4 and no scenario-file substitute.
    return ["bash", str(HERE / "m5.sh"), images.release, images.test,
            "--rc-subset", "--build", images.build]


def integration_blockers(inspect: dict, host_root: Path) -> list[str]:
    """R17 excludes F-EGR8; F-SEC2 still requires actual readonly binds."""
    blockers = []
    mounts = {mount.get("Destination"): mount for mount in inspect.get("Mounts", [])}
    for destination, source in (("/skills", host_root / "skills"),
                                ("/run/thala-cred-src", host_root / "creds")):
        mount = mounts.get(destination, {})
        if (mount.get("Type") != "bind" or mount.get("Source") != str(source)
                or mount.get("RW") is not False):
            blockers.append("Runtime 缺少 F-SEC2 必需唯讀 bind：" + destination)
    return blockers


def sibling_templates() -> dict:
    fixtures = HERE / "fixtures/m5-t0"
    templates = {key: read_json(fixtures / name) for key, name in (
        ("freeze", "freeze-template.json"), ("price_table", "price-table.json"),
        ("signoffs", "signoffs.json"))}
    # Override before the generator computes the digest; never edit an installed freeze.
    templates["freeze"]["rc_subset_fixtures"] = list(T0_RC_FIXTURES)
    return templates


class Upgrade:
    """Compose with the journey's J13/J14 and real workload/finalizer adapters.

    The caller owns Runtime.create/cleanup. On failure this adapter drains dispatch,
    rolls back if promotion was attempted, and preserves Runtime's R11 snapshots.
    The caller must still treat any cleanup error as FAIL.
    """

    def __init__(self, runtime: Runtime, *, main_run_id: str, exit_dir: Path):
        self.runtime = runtime
        if runtime.run_id == main_run_id:
            raise Refused("J23 必須使用獨立 sibling run")
        if not re.fullmatch(r"[A-Za-z0-9]+(?:-[A-Za-z0-9]+)*", runtime.run_id):
            raise Refused("sibling run id 必須符合 F-SEC2 的 run id 契約")
        runtime._check_host_root(runtime.host_root)
        runtime._check_container_name(runtime.name)
        for name in runtime.volumes.values():
            runtime._check_volume_name(name)
        self.exit_dir = Path(exit_dir).resolve()
        if not self.exit_dir.is_relative_to(runtime.run_root.resolve()):
            raise Refused("sibling evidence 必須放在本 run 暫存根")
        self.log = runtime.run_root / "upgrade-commands.jsonl"
        self.env = dict(runtime.docker_env, **runtime.temporary_environment(),
                        GIT_CONFIG_NOSYSTEM="1", GIT_CONFIG_GLOBAL="/dev/null",
                        XDG_CONFIG_HOME=str(runtime.home / ".config"),
                        XDG_CACHE_HOME=str(runtime.home / ".cache"), TMPDIR=str(runtime.run_root),
                        THALA_M5_EXIT_DIR=str(self.exit_dir), THALA_M5_T0_RUN_ID=runtime.run_id,
                        THALA_M5_T0_HOST_ROOT=str(runtime.host_root),
                        THALA_M5_T0_VOLUME_MAP=json.dumps({"thala-" + kind: name
                                                         for kind, name in runtime.volumes.items()}))
        # Do not turn an inherited scenario (even empty) into a formal run by dropping it.
        if "THALA_M5_RC_SCENARIO" in os.environ:
            raise Refused("執行前須確認 THALA_M5_RC_SCENARIO 未設定")

    def command(self, argv, *, timeout=180, check=True, stdin=None, env=None, cwd=None):
        result = subprocess.run([str(arg) for arg in argv], cwd=cwd or self.runtime.run_root,
                                env=env or self.env, input=stdin,
                                **({"stdin": subprocess.DEVNULL} if stdin is None else {}), capture_output=True,
                                text=True, timeout=timeout, check=False)
        with self.log.open("a", encoding="utf-8") as log:
            log.write(json.dumps({"argv": [str(arg) for arg in argv], "returncode": result.returncode,
                                  "stdout": result.stdout, "stderr": result.stderr}) + "\n")
        if check and result.returncode:
            raise Refused(f"命令退出 {result.returncode}，見 upgrade-commands.jsonl")
        return result

    def ctl(self, *args, check=True):
        self.runtime.verify_runtime_inspect()
        return self.command([ROOT / "scripts/container/thala-ctl", "exec", *args], check=check)

    def status(self) -> dict:
        text = self.ctl("release", "status").stdout
        # Host ctl has one OK line before the unchanged JSON body.
        return ctl_json(text)

    def wait_release(self, release: str, schema: int, *, healthy: bool, timeout=180) -> dict:
        deadline = time.monotonic() + timeout
        while True:
            state = self.status()
            settled = (state.get("promotion") == "healthy" if healthy else
                       state.get("promotion") in (None, "healthy", "rolled_back"))
            if (state.get("current") == release and state.get("schema_version") == schema
                    and settled):
                return state
            if healthy and state.get("promotion") == "rolled_back":
                raise Refused("新 Core 未通過健康判定，產品已自動回滾")
            if time.monotonic() >= deadline:
                raise Refused("release 未在時限內收斂")
            time.sleep(1)

    def stage_candidate(self, images: Images) -> tuple[str, str]:
        """Export the real R′ binary through a named, Runtime-registered helper."""
        runtime = self.runtime
        name = f"thala-m5-t0-{runtime.run_id}-upgrade-export"
        runtime._assert_absent("container", name)
        runtime._begin_create("container", name)
        try:
            result = runtime._docker("create", "--name", name,
                                     "--label", f"{RUN_LABEL}={runtime.run_id}",
                                     "--label", f"{OWNER_LABEL}={runtime.owner_token}",
                                     "--label", f"thala.m5-t0.resource={name}",
                                     "--network", "none", "--read-only", "--cap-drop=ALL",
                                     "--security-opt=no-new-privileges", "--entrypoint", "sleep",
                                     images.release, "infinity")
            runtime._require(result, "建立 candidate export helper")
            runtime._register_created_container(name, result.stdout.strip())
            host_binary = runtime.run_root / "sibling-thala-core"
            runtime._require(runtime._docker("cp", name + ":/opt/thala/bin/thala-core", str(host_binary),
                                             timeout=120), "匯出 R′ binary")
            digest = hashlib.sha256(host_binary.read_bytes()).hexdigest()
            destination = "/claim/t0-08-thala-core"
            runtime.verify_runtime_inspect()
            runtime._require(runtime._docker("cp", str(host_binary), runtime.name + ":" + destination,
                                             timeout=120), "複製 candidate 到 sibling claim volume")
            runtime._require(runtime._docker("exec", "--user", "0", runtime.name,
                                             "chmod", "0555", destination), "設定 candidate mode")
            return destination, digest
        finally:
            runtime._recover_created_resource("container", name)
            if name in runtime.registered_containers:
                runtime.remove_container(name)

    def install(self, images: Images, before: dict) -> tuple[str, str]:
        path, sha = self.stage_candidate(images)
        release = sha[:16]
        if release == before["current"]:
            raise Refused("candidate binary 與目前 release 相同")
        self.ctl("release", "install", "--from", path, "--expect-source-tree", images.tree)
        installed = self.status().get("installed", [])
        matches = [row for row in installed if row.get("release") == release and row.get("sha256") == sha]
        if len(matches) != 1 or matches[0].get("compatibility") != "hot_switch":
            raise Refused("J23 只接受相容且無 migration 的不同 binary")
        return release, sha

    def promote(self, release: str, sha: str, before: dict) -> dict:
        self.ctl("release", "promote", "build-" + release, "--approve-sha256", sha)
        return self.wait_release(release, before["schema_version"], healthy=True)

    def recover(self, before: dict, *, promotion_attempted: bool, observe: Callable | None = None) -> list[str]:
        errors = []
        try:
            self.ctl("drain", "--reason", "operator", "--wait", "--timeout", "30")
        except Exception as error:
            errors.append("停派未確認：" + str(error))
        if promotion_attempted:
            try:
                # An already completed automatic rollback may refuse a second
                # request. The read-back current/schema is authoritative.
                self.ctl("release", "rollback", check=False)
                self.wait_release(before["current"], before["schema_version"], healthy=False)
            except Exception as error:
                errors.append("回滾未確認：" + str(error))
            # A successful release rollback reopens its drain gates. This
            # failed sibling must remain stopped after rollback has settled.
            try:
                self.ctl("drain", "--reason", "operator", "--wait", "--timeout", "30")
            except Exception as error:
                errors.append("回滾後停派未確認：" + str(error))
        if observe is not None:
            try:
                observe()
            except Exception as error:
                errors.append("復原讀回未確認：" + str(error))
        capture_errors = self.runtime._save_failure_evidence()
        if capture_errors:
            self.runtime.preserve_volumes_on_cleanup = True
        errors.extend(capture_errors)
        return errors

    def run(self, *, after_promote: Callable, finalize: Callable) -> dict:
        """Callbacks run true workload and the true finalizer; neither may seed outcomes.

        after_promote(self) returns (claim_id, job@attempt) after a real cohort job.
        finalize(self) runs the normal finalizer and returns its report.json path.
        No PASS is returned unless the official subset and that report agree.
        """
        runtime = self.runtime
        before = self.status()
        if not before.get("current") or type(before.get("schema_version")) is not int:
            raise Refused("缺少可回滾的 baseline release／schema")
        freeze = self.ctl("trial", "freeze", "status").stdout
        previous = re.search(r"\brc_build_id=([0-9a-f]{64})\b", freeze)
        if previous is None:
            raise Refused("先以 T0-03 J13/J14 安裝 sibling freeze")
        if not freeze.rstrip().endswith("rc_subset_fixtures=" + ",".join(T0_RC_FIXTURES)):
            raise Refused("sibling freeze 必須在產生時採用 R17 T0 子集")
        images = pin_images(runtime, previous.group(1))
        blockers = integration_blockers(runtime.inspect(), runtime.host_root)
        if blockers:
            raise Refused("；".join(blockers))
        self.env["THALA_M5_PROD_IMAGE"] = images.prod
        promotion_attempted = False
        try:
            release, sha = self.install(images, before)
            promotion_attempted = True
            self.promote(release, sha, before)
            command = formal_command(images)
            result_path = self.exit_dir / "rc-subset" / (images.build + ".json")
            if result_path.exists() or result_path.is_symlink():
                raise Refused("拒絕沿用既有 rc-subset 結果")
            subset = self.command(command, timeout=14400, check=False)
            if subset.returncode:
                if subset.returncode == 4:
                    verify_subset(result_path, images.build, passed=False)
                raise Refused("正式 RC 子集失敗，停止場次並回滾")
            verify_subset(result_path, images.build, passed=True)
            claim, job = after_promote(self)
            inspected = self.ctl("inspect", "--claim", claim, job, "--json").stdout
            verify_job(inspected, claim, job)
            report_path = Path(finalize(self)).resolve()
            if report_path != self.exit_dir / "report.json":
                raise Refused("finalizer 必須輸出本 sibling 的 report.json")
            verify_report(report_path, images.build, claim)
            if self.ctl("trial", "freeze", "status").stdout != freeze:
                raise Refused("hot upgrade 改變了 installed freeze")
            return {"source": SOURCE, "passed": True, "build": images.build,
                    "previous_build": previous.group(1), "claim": claim, "job": job,
                    "report": str(report_path)}
        except BaseException as original:
            errors = self.recover(before, promotion_attempted=promotion_attempted)
            if errors:
                raise Refused(str(original) + "；" + "；".join(errors)) from original
            raise


def docker_transport_main(config_path: str, args: list[str]) -> int:
    """Use the adapter guard before dispatching or supplying fake host facts."""
    runtime = docker_guard_runtime(read_json(Path(config_path)))
    root = runtime.run_root
    with (root / "host-docker-calls.jsonl").open("a", encoding="utf-8") as log:
        log.write(json.dumps(args) + "\n")
    # The preflight's host-wide count is a fake external observation. Accept
    # only its exact query; it never reaches Docker or enumerates other runs.
    if args == ["ps", "--filter", "status=running", "--format", "{{.Names}}"]:
        print(runtime.name)
        return 0
    if args[:2] == ["image", "inspect"]:
        # This read-only exception has one pinned image ID, never arbitrary
        # targets/options. Resource creation remains outside the allowlist.
        rest = args[2:]
        if not (rest == [runtime.image_id] or
                (len(rest) == 3 and rest[0] == "--format" and rest[1]
                 and "\x00" not in rest[1] and rest[2] == runtime.image_id)):
            raise Refused("image inspect 必須只有本 run 的 pinned image")
    else:
        authorize_docker(runtime, args)
    if args[:1] == ["exec"]:
        if "# WP18_JUDGMENT_HOST_FACTS" in " ".join(args):
            raw = read_json(root / "raw.json")["host_observations"]
            print(json.dumps({key: raw[key] for key in (
                "judgment_endpoint_strict", "judgment_uid_present",
                "judgment_proxy_uid_present", "judgment_proxy_running")}))
            return 0
        if "trial preflight --format json" in " ".join(args):
            text = sys.stdin.read()
            (root / "host-facts.json").write_text(text, encoding="utf-8")
            return subprocess.run([runtime.docker, *args], input=text, text=True,
                                  env=runtime.docker_env).returncode
    return subprocess.run([runtime.docker, *args], env=runtime.docker_env).returncode


def write_docker_transport(runtime: Runtime, bin_dir: Path) -> Path:
    """Generate the sibling's transport with the same registry as T0-04."""
    config_path = runtime.run_root / "transport.json"
    config_path.write_text(json.dumps(docker_guard_config(runtime)), encoding="utf-8")
    script = f'''#!/usr/bin/env python3
import sys
sys.path.insert(0, {str(HERE)!r})
from m5_t0_upgrade import docker_transport_main
try:
    raise SystemExit(docker_transport_main({str(config_path)!r}, sys.argv[1:]))
except (OSError, RuntimeError, ValueError) as error:
    raise SystemExit("T0 owner guard: " + str(error))
'''
    guard = bin_dir / "docker"
    guard.write_text(script, encoding="utf-8")
    guard.chmod(0o700)
    return guard


def prepare_sibling(upgrade: Upgrade) -> dict:
    """T0-03's J13/J14 protocol, with this sibling's R17 generator input.

    Only external readiness observations are fake. The host preflight, container
    preflight, freeze digest and install all use their normal product entries.
    """
    r = upgrade.runtime
    command = upgrade.command

    def save(name, value):
        (r.run_root / name).write_text(json.dumps(value, ensure_ascii=False, indent=2) + "\n")

    def dex(args, *, stdin=None, user="thala-core", check=True):
        r.verify_runtime_inspect()
        return command([r.docker, "exec", "-i", "--user", user,
                        "-e", "THALA_CONTAINER=" + r.name,
                        "-e", "THALA_CONFIG=/etc/thala/daemon.json", r.name, *args], stdin=stdin, check=check)

    inspected = r.inspect()
    save("runtime-inspect.json", inspected)
    mountpoint = next(m["Source"] for m in inspected["Mounts"] if m.get("Destination") == "/state")
    config = json.loads(dex(["cat", "/opt/thala/daemon.default.json"], user="0").stdout)
    config["judgment_providers"][0]["monthly_cost_cap_micros"] = "unlimited"
    (r.config_dir / "daemon.json").write_text(json.dumps(config))
    (r.config_dir / "daemon.json").chmod(0o644)
    repo = r.run_root / "repo"
    repo.mkdir()
    archive = r.run_root / "source.tar"
    with archive.open("wb") as output:
        subprocess.run(["git", "archive", r.source_tree], cwd=ROOT,
                       env=upgrade.env, stdout=output, check=True)
    command(["tar", "-xf", archive, "-C", repo])
    git_env = dict(upgrade.env, GIT_AUTHOR_NAME="T0 fixture", GIT_COMMITTER_NAME="T0 fixture",
                   GIT_AUTHOR_EMAIL="fixture@example.invalid", GIT_COMMITTER_EMAIL="fixture@example.invalid")

    def git(*args):
        return command(["git", "-C", repo, *args], env=git_env).stdout.strip()

    git("init", "-q", "-b", "main")
    git("add", ".")
    git("commit", "-qm", "T0 sibling fixture base")
    if git("rev-parse", "HEAD^{tree}") != r.source_tree:
        raise Refused("fixture repo tree 與 baseline image 不符")
    git("checkout", "-qb", "flaky")
    git("commit", "--allow-empty", "-qm", "T0 fake flaky prerequisite")
    git("checkout", "-q", "main")
    git("merge", "--no-ff", "-qm", "Merge m5-flaky-carryover WP-F", "flaky")
    tip = git("rev-parse", "HEAD")
    for branch in ("m5-trial", "m5-inject"):
        git("branch", branch, tip)
    # A freshly initialized fixture has no worktrees directory. The daemon's
    # normal root_git_layout_valid check requires this owned, non-writable Git
    # metadata before it can choose uid_separated rather than observe mode.
    (repo / ".git/worktrees").mkdir(mode=0o755)
    dex(["test", "-d", "/git"], user="0")
    command([r.docker, "cp", repo, r.name + ":/git/"])
    dex(["chown", "-R", "thala-core:thala-core", "/git/repo"], user="0")
    command([ROOT / "scripts/container/thala-ctl", "reload"])
    r.initialize()
    deadline = time.monotonic() + 60
    while True:
        status = dex(["cat", "/state/daemon-ready.json"], user="0", check=False)
        ready_runtime = json.loads(status.stdout) if status.returncode == 0 else {}
        if ready_runtime.get("isolation") == "uid_separated":
            save("daemon-readiness.json", ready_runtime)
            break
        if time.monotonic() >= deadline:
            raise Refused("fixture Git 初始化後 daemon 仍不是 uid_separated")
        time.sleep(1)
    templates = sibling_templates()
    save("generator-input.json", templates)
    bundle = json.loads(dex(["/usr/local/libexec/thala-m5-fake-freeze", "--repo-dir", "/git/repo",
                             "--config", "/etc/thala/daemon.json", "--preflight-stamp", "20000101T000000Z"],
                            stdin=json.dumps(templates)).stdout)
    if bundle["freeze.json"]["rc_subset_fixtures"] != T0_RC_FIXTURES:
        raise Refused("generator 沒有保留 R17 子集")
    bind = r.config_dir / "m5-exit"
    bind.mkdir()
    upgrade.exit_dir.mkdir(parents=True)
    for name, body in bundle.items():
        for folder in (upgrade.exit_dir, bind):
            (folder / name).write_text(json.dumps(body))
    fixture_root = "/tmp/thala-m5-t0-" + r.run_id
    dex(["mkdir", "-p", fixture_root])
    dex(["cp", "/etc/thala/daemon.json", fixture_root + "/daemon.json"])
    fixture = "/usr/local/libexec/thala-m5-t0-fixture"
    raw = json.loads(dex([fixture, "material", "--run-root", fixture_root,
                          "--config", fixture_root + "/daemon.json"]).stdout)
    save("raw.json", raw)
    db_args = ["--db", "/state/state.db", "--state-mountpoint", mountpoint]
    seeded = json.loads(dex([fixture, "seed-readiness", *db_args], stdin=json.dumps(raw)).stdout)
    if seeded["freezes"] or seeded["witness_findings"]:
        raise Refused("readiness seed 污染 freeze／witness")
    save("readiness-seed.json", seeded)
    obs = raw["host_observations"]
    for name, sentinel in (("jev/key", "t0-fake-jev-sentinel"),
                           ("pi/vertex-key", "AIza" + "T0FakeVertexSentinelForOfflineOnly000")):
        path = r.host_root / "creds" / name
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_text(sentinel)
        path.chmod(0o600)
    egress = r.host_root / "audit/egress"
    egress.mkdir(parents=True)
    (r.host_root / "audit/disk-guard.json").write_text(json.dumps(obs["disk_guard_record"]))
    (egress / "none.jsonl").write_text("".join(json.dumps(e) + "\n" for e in obs["egress_events"]))
    p90 = r.home / "prj_pri/thala-model-eval/v1/p90.json"
    p90.parent.mkdir(parents=True)
    p90.write_text(json.dumps({k: obs[k] for k in ("jobs_per_item_p90", "tokens_per_job_p90")}))
    gh = read_json(HERE / "fixtures/m5-t0/gh-fixture.json")
    gh["commits"]["m5-trial"] = tip
    save("gh-fixture.json", gh)
    bin_dir = r.run_root / "bin"
    bin_dir.mkdir()
    shutil.copyfile(HERE / "fixtures/m5-t0/fake_gh.py", bin_dir / "gh")
    (bin_dir / "crontab").write_text('#!/bin/sh\nprintf "%s\\n" "*/5 * * * * THALA_HOST_ROOT=$THALA_HOST_ROOT thala-ctl disk-guard"\n')
    write_docker_transport(r, bin_dir)
    for path in bin_dir.iterdir():
        path.chmod(0o755)
    host_env = dict(upgrade.env, PATH=str(bin_dir) + ":" + r.docker_env["PATH"],
                    THALA_IMAGE=r.image_id, THALA_HOST_DISK_PATHS=str(r.run_root),
                    THALA_TEST_FREE_BYTES=str(obs["disk_available_bytes"]), T0_ROOT=str(r.run_root),
                    GH_TOKEN="t0-fake-github-sentinel", THALA_FAKE_GH_SCENARIO="m5-t0:" + r.run_id,
                    THALA_FAKE_GH_LOG=str(r.run_root / "gh-calls.jsonl"),
                    M5_T0_FAKE_GH_FIXTURE=str(r.run_root / "gh-fixture.json"))
    command([ROOT / "scripts/container/thala-ctl", "m5", "preflight"], env=host_env)
    latest = sorted(upgrade.exit_dir.glob("preflight-*.json"))[-1]
    ready = read_json(latest)
    cli = json.loads(dex(["thala", "trial", "preflight", "--format", "json"],
                         stdin=(r.run_root / "host-facts.json").read_text()).stdout)
    if (not ready["ready"] or not cli["ready"] or len(ready["checks"]) != 18
            or latest.read_bytes() != (bind / latest.name).read_bytes()):
        raise Refused("J13 host／container preflight 未通過或證據不同")
    save("cli-readiness.json", cli)
    upgrade.ctl("trial", "freeze", "install", "--file", "/etc/thala/m5-exit/freeze.json")
    readback = json.loads(dex([fixture, "readback", *db_args]).stdout)
    save("j14-readback.json", readback)
    if (len(readback["freezes"]) != 1 or readback["witness_findings"]
            or readback["freezes"][0][0]["freeze_digest"] != bundle["freeze.json"]["freeze_digest"]):
        raise Refused("J14 freeze digest／witness 讀回不符")
    return bundle["freeze.json"]


def install_probe(args) -> int:
    """Partial acceptance only: formal B-11 and a build cohort remain required."""
    if "THALA_M5_RC_SCENARIO" in os.environ:
        raise Refused("執行前須確認 THALA_M5_RC_SCENARIO 未設定")
    runtime = Runtime(args.run_id, temp_root=args.temp_root, image=args.baseline_image)
    result = {"source": SOURCE, "scope": "J13-J14-install-promote-failure-rollback-only",
              "passed": False, "formal_b11_executed": False, "run_id": runtime.run_id}
    artifact = ROOT / "target/m5-t0-08" / (args.run_id + ".json")
    artifact.parent.mkdir(parents=True, exist_ok=True)
    upgrade = None
    before = None
    promotion_attempted = False
    recovered = False
    created = False
    try:
        runtime.create()
        created = True
        upgrade = Upgrade(runtime, main_run_id=args.main_run_id,
                          exit_dir=runtime.run_root / "docs/m5-exit")
        result["run_root"] = str(runtime.run_root)
        freeze = prepare_sibling(upgrade)
        before = upgrade.status()
        result["before"] = before
        images = pin_images(runtime, freeze["rc_build_id"])
        result["images"] = {"tree": images.tree, "release": images.release,
                            "test": images.test, "prod": images.prod}
        release, sha = upgrade.install(images, before)
        result["installed"] = upgrade.status()
        promotion_attempted = True
        result["promoted"] = upgrade.promote(release, sha, before)
        result["build"] = images.build
        result["freeze_digest"] = freeze["freeze_digest"]
        # Deliberate downstream failure, not a forged RC-subset result. Record
        # stopped dispatch and rollback status before the R11 snapshot stops Core.
        result["injected_failure"] = "T0 post-promote downstream step refused"
        def observe_recovery():
            result["drain_status"] = ctl_json(upgrade.ctl("drain", "status", "--json").stdout)
            if not any(g["reason"] == "drain" and g.get("closed_seq") is None
                       for g in result["drain_status"]["gates"]):
                raise Refused("失敗後 Drain gate 未關閉派工")
            result["rolled_back"] = upgrade.status()
            result["freeze_after"] = upgrade.ctl("trial", "freeze", "status").stdout
            if freeze["freeze_digest"] not in result["freeze_after"]:
                raise Refused("回滾後 installed freeze 不同")
            result["remaining_b11_blockers"] = integration_blockers(runtime.inspect(), runtime.host_root)
        errors = upgrade.recover(before, promotion_attempted=True, observe=observe_recovery)
        recovered = True
        result["recovery_errors"] = errors
        if errors:
            raise Refused("；".join(errors))
        result["passed"] = True
    except BaseException as error:
        result["error"] = str(error)
        if recovered:
            pass  # recover already captured the stopped runtime and any errors.
        elif upgrade is not None and before is not None:
            result["recovery_errors"] = upgrade.recover(before, promotion_attempted=promotion_attempted)
        elif created:
            result["failure_capture_errors"] = runtime._save_failure_evidence()
            if result["failure_capture_errors"]:
                runtime.preserve_volumes_on_cleanup = True
    finally:
        result["cleanup_errors"] = runtime.cleanup()
        result["registered_containers_remaining"] = runtime.registered_containers
        result["registered_volumes_remaining"] = runtime.registered_volumes
        if result["cleanup_errors"] or runtime.registered_containers or runtime.registered_volumes:
            result["passed"] = False
        artifact.write_text(json.dumps(result, ensure_ascii=False, indent=2) + "\n")
        print(json.dumps(result, ensure_ascii=False, indent=2))
    return 0 if result["passed"] else 1


def main(argv=None) -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    modes = parser.add_mutually_exclusive_group(required=True)
    modes.add_argument("--check", action="store_true", help="唯讀查核目前整合前置（不建立容器）")
    modes.add_argument("--self-test", action="store_true")
    modes.add_argument("--install-probe", action="store_true")
    parser.add_argument("--run-id")
    parser.add_argument("--main-run-id", default="main")
    parser.add_argument("--temp-root", type=Path)
    parser.add_argument("--baseline-image", default="thala-ci-test:t0-03")
    args = parser.parse_args(argv)
    if args.self_test:
        return self_test()
    if args.install_probe:
        if not args.run_id or args.temp_root is None:
            parser.error("--install-probe 需要 --run-id 與 HOME 外的隔離 --temp-root")
        if (not re.fullmatch(r"[A-Za-z0-9]+(?:-[A-Za-z0-9]+)*", args.run_id)
                or args.run_id == args.main_run_id):
            parser.error("需要獨立且僅含英數與連字號的 sibling run_id")
        if "THALA_M5_RC_SCENARIO" in os.environ:
            parser.error("THALA_M5_RC_SCENARIO 必須完全未設定")
        return install_probe(args)
    # Inspect the Runtime contract without running create or any Docker operation.
    missing = integration_blockers({"Mounts": []}, Path("/tmp/thala-m5-t0-08-check/host"))
    print(json.dumps({"source": SOURCE, "scope": "interface-check-only; no container inspected",
                      "passed": not missing, "blockers": missing}, ensure_ascii=False, indent=2))
    return 3 if missing else 0


def self_test() -> int:
    import unittest
    from unittest.mock import Mock, patch

    class Regressions(unittest.TestCase):
        def setUp(self):
            self.temp = tempfile.TemporaryDirectory(prefix="thala-m5-t0-08-regression-")
            self.addCleanup(self.temp.cleanup)
            self.root = Path(self.temp.name)
            self.path = self.root / "result.json"
            self.build = build_id("1" * 40)

        def write(self, value):
            self.path.write_text(json.dumps(value))
            return self.path

        def test_two_key_contract(self):
            self.write({"build": self.build, "passed": True})
            verify_subset(self.path, self.build, passed=True)
            self.write({"build": self.build, "passed": False})
            verify_subset(self.path, self.build, passed=False)

        def test_tampered_rc_evidence_refused(self):
            for value in ({"build": self.build, "passed": 1},
                          {"build": self.build, "passed": "true"},
                          {"build": self.build, "passed": True, "scenario": False},
                          {"build": "2" * 64, "passed": True}, [], {},
                          {"build": self.build, "passed": False}):
                with self.subTest(value=value), self.assertRaises(Refused):
                    verify_subset(self.write(value), self.build, passed=True)

        def test_duplicate_keys_refused(self):
            self.path.write_text('{"build":"' + self.build + '","passed":false,"passed":true}')
            with self.assertRaises(Refused):
                verify_subset(self.path, self.build, passed=True)

        def test_missing_symlink_malformed_evidence_refused(self):
            with self.assertRaises(Refused):
                verify_subset(self.path, self.build, passed=True)
            self.path.write_text('{')
            with self.assertRaises(Refused):
                verify_subset(self.path, self.build, passed=True)
            link = self.root / "link"
            link.symlink_to(self.path)
            with self.assertRaises(Refused):
                verify_subset(link, self.build, passed=True)

        def report(self):
            item = {"repo": "fixture/repo", "issue": 1}
            return {"rc_build_ids": [self.build],
                    "build_cohorts": [{"build": self.build, "rc_subset_passed": True, "items": [item]}],
                    "items": [{"item": item, "claims": ["real-claim"]}]}

        def test_report_requires_cohort_on_that_build(self):
            report = self.report()
            verify_report(self.write(report), self.build, "real-claim")
            for change in ("no-group", "empty-group", "false-subset", "wrong-claim", "wrong-build"):
                report = self.report()
                if change == "no-group": report["build_cohorts"] = []
                if change == "empty-group": report["build_cohorts"][0]["items"] = []
                if change == "false-subset": report["build_cohorts"][0]["rc_subset_passed"] = False
                if change == "wrong-claim": report["items"][0]["claims"] = ["other"]
                if change == "wrong-build": report["rc_build_ids"] = []
                with self.subTest(change=change), self.assertRaises(Refused):
                    verify_report(self.write(report), self.build, "real-claim")

        def test_formal_entry_not_scenario(self):
            images = Images("1" * 40, "release-id", "test-id", "prod-id")
            command = formal_command(images)
            self.assertEqual(command[-3:], ["--rc-subset", "--build", self.build])
            self.assertNotIn("--case", command)

        def test_r17_override_is_before_generator_and_shared_template_unchanged(self):
            path = HERE / "fixtures/m5-t0/freeze-template.json"
            original = path.read_bytes()
            templates = sibling_templates()
            self.assertEqual(templates["freeze"]["rc_subset_fixtures"], T0_RC_FIXTURES)
            self.assertNotIn("F-EGR8", templates["freeze"]["rc_subset_fixtures"])
            self.assertEqual(path.read_bytes(), original)

        def test_wrong_frozen_subset_refused_before_install(self):
            upgrade = self.adapter()
            upgrade.ctl.return_value.stdout = upgrade.ctl.return_value.stdout.replace(
                ",".join(T0_RC_FIXTURES), "F-SEC2,F-EGR8")
            with self.assertRaisesRegex(Refused, "R17"):
                upgrade.run(after_promote=Mock(), finalize=Mock())
            upgrade.stage_candidate.assert_not_called()

        def test_automatic_rollback_cannot_pass_health_wait(self):
            upgrade = self.adapter()
            upgrade.status = Mock(return_value={"current": "b" * 16, "schema_version": 6,
                                                "promotion": "rolled_back"})
            with self.assertRaisesRegex(Refused, "自動回滾"):
                Upgrade.wait_release(upgrade, "a" * 16, 6, healthy=True)
            upgrade.status.assert_called_once()

        def test_rollback_wait_does_not_accept_a_transient_switch(self):
            upgrade = self.adapter()
            state = {"current": "b" * 16, "schema_version": 6, "promotion": "switched"}
            upgrade.status = Mock(side_effect=[state, dict(state, promotion="healthy")])
            with patch(__name__ + ".time.sleep"):
                settled = Upgrade.wait_release(upgrade, "b" * 16, 6, healthy=False)
            self.assertEqual(settled["promotion"], "healthy")
            self.assertEqual(upgrade.status.call_count, 2)

        def test_recovery_drains_again_after_rollback_settles(self):
            upgrade = self.adapter()
            errors = upgrade.recover({"current": "b" * 16, "schema_version": 6},
                                     promotion_attempted=True)
            self.assertEqual(errors, [])
            calls = [call.args for call in upgrade.ctl.call_args_list]
            drain = ("drain", "--reason", "operator", "--wait", "--timeout", "30")
            self.assertEqual(calls, [drain, ("release", "rollback"), drain])

        def test_create_refusal_never_snapshots_a_foreign_directory(self):
            runtime = Mock(run_id="08-foreign", registered_containers={}, registered_volumes={})
            runtime.create.side_effect = IsolationError("existing foreign root")
            runtime.cleanup.return_value = []
            args = argparse.Namespace(run_id=runtime.run_id, temp_root=self.root,
                                      baseline_image="baseline", main_run_id="main")
            with patch(__name__ + ".Runtime", return_value=runtime), \
                 patch(__name__ + ".ROOT", self.root), patch("builtins.print"), \
                 patch.dict(os.environ, {}, clear=True):
                self.assertEqual(install_probe(args), 1)
            runtime._save_failure_evidence.assert_not_called()

        def test_pin_rejects_same_build_and_mixed_trees(self):
            runtime = Runtime("08-test", temp_root=self.root, user_home=self.root / "user")
            def inspect(*args):
                flavor = next(key for key, value in TAGS.items() if value == args[-1])
                record = {"Id": "sha256:" + "a" * 64,
                          "Config": {"Labels": {"thala.flavor": flavor,
                          "org.opencontainers.image.revision": "1" * 40}}}
                return subprocess.CompletedProcess(args, 0, json.dumps([record]), "")
            with patch.object(runtime, "_docker", side_effect=inspect):
                images = pin_images(runtime, "2" * 64)
                self.assertEqual(images.build, self.build)
                with self.assertRaises(Refused):
                    pin_images(runtime, self.build)
            count = 0
            def mixed(*args):
                nonlocal count
                value = inspect(*args)
                count += 1
                if count == 2:
                    value.stdout = value.stdout.replace("1" * 40, "2" * 40)
                return value
            with patch.object(runtime, "_docker", side_effect=mixed), self.assertRaises(Refused):
                pin_images(runtime, "3" * 64)

        def test_upgrade_cannot_attach_main_or_unregistered_runtime(self):
            runtime = Runtime("08-test", temp_root=self.root, user_home=self.root / "user")
            with self.assertRaises(Refused):
                Upgrade(runtime, main_run_id="08-test", exit_dir=runtime.run_root / "docs/m5-exit")
            with self.assertRaises(IsolationError):
                Upgrade(runtime, main_run_id="main", exit_dir=runtime.run_root / "docs/m5-exit")

        def job_text(self):
            return "OK\n" + json.dumps({"job": {"job": {"claim": "real-claim",
                "ref": {"job": "job-1", "attempt": 1}, "last_runtime_envelope": {"nonce": "fixture"}},
                "results": [{"outcome": "completed"}]}})

        def test_job_readback_cannot_be_empty_or_other_claim(self):
            verify_job(self.job_text(), "real-claim", "job-1@1")
            for text, claim, ref in (("OK", "real-claim", "job-1@1"),
                                     (self.job_text(), "other", "job-1@1"),
                                     (self.job_text(), "real-claim", "job-1@2")):
                with self.subTest(claim=claim, ref=ref), self.assertRaises(Refused):
                    verify_job(text, claim, ref)

        def adapter(self):
            runtime = Runtime("08-sibling", temp_root=self.root, user_home=self.root / "user")
            runtime.run_root.mkdir()
            runtime.registered_containers[runtime.name] = "owned-container-id"
            runtime.registered_volumes = {name: runtime.owner_token for name in runtime.volumes.values()}
            runtime.verify_runtime_inspect = Mock(return_value={"Mounts": []})
            runtime.inspect = runtime.verify_runtime_inspect
            runtime._save_failure_evidence = Mock(return_value=[])
            with patch.dict(os.environ, {}, clear=True):
                upgrade = Upgrade(runtime, main_run_id="main", exit_dir=runtime.run_root / "docs/m5-exit")
            upgrade.exit_dir.mkdir(parents=True)
            freeze = "OK\nfreeze=fixture rc_build_id=" + "2" * 64 + " rc_subset_fixtures=" + ",".join(T0_RC_FIXTURES)
            upgrade.ctl = Mock(return_value=subprocess.CompletedProcess([], 0, freeze, ""))
            baseline = {"current": "b" * 16, "schema_version": 6}
            installed = dict(baseline, installed=[{"release": "a" * 16, "sha256": "a" * 64,
                                                 "compatibility": "hot_switch"}])
            upgrade.status = Mock(side_effect=[baseline, installed])
            upgrade.stage_candidate = Mock(return_value=("/claim/t0-08-thala-core", "a" * 64))
            upgrade.wait_release = Mock(return_value={})
            return upgrade

        def test_inherited_scenario_even_empty_refused(self):
            upgrade = self.adapter()
            with patch.dict(os.environ, {"THALA_M5_RC_SCENARIO": ""}), self.assertRaises(Refused):
                Upgrade(upgrade.runtime, main_run_id="main", exit_dir=upgrade.exit_dir)

        def test_prerequisite_blocker_cannot_install_or_promote(self):
            upgrade = self.adapter()
            with patch(__name__ + ".pin_images", return_value=Images("1" * 40, "r", "t", "p")), \
                 patch(__name__ + ".integration_blockers", return_value=["pending interface"]), \
                 self.assertRaisesRegex(Refused, "pending interface"):
                upgrade.run(after_promote=Mock(), finalize=Mock())
            upgrade.stage_candidate.assert_not_called()
            self.assertEqual(upgrade.ctl.call_args_list[0].args, ("trial", "freeze", "status"))
            self.assertEqual(upgrade.ctl.call_count, 1)

        def test_subset_failure_drains_rolls_back_and_never_runs_workload(self):
            upgrade = self.adapter()
            results = upgrade.exit_dir / "rc-subset"
            results.mkdir()
            images = Images("1" * 40, "r", "t", "p")
            # The mocked formal command writes the same failing two-key file as the product.
            def failure(*args, **kwargs):
                (results / (images.build + ".json")).write_text(json.dumps({"build": images.build, "passed": False}))
                return subprocess.CompletedProcess(args, 4, "rc_subset_passed=false", "")
            upgrade.command = Mock(side_effect=failure)
            after, finalize = Mock(), Mock()
            with patch(__name__ + ".pin_images", return_value=images), \
                 patch(__name__ + ".integration_blockers", return_value=[]), self.assertRaises(Refused):
                upgrade.run(after_promote=after, finalize=finalize)
            calls = [call.args for call in upgrade.ctl.call_args_list]
            self.assertIn(("drain", "--reason", "operator", "--wait", "--timeout", "30"), calls)
            self.assertIn(("release", "rollback"), calls)
            self.assertEqual(upgrade.wait_release.call_args.args[:2], ("b" * 16, 6))
            after.assert_not_called()
            finalize.assert_not_called()
            upgrade.runtime._save_failure_evidence.assert_called_once()

        def test_install_failure_stops_without_rollback(self):
            upgrade = self.adapter()
            freeze = upgrade.ctl.return_value
            def ctl(*args, **kwargs):
                if args[:2] == ("release", "install"):
                    raise Refused("install failed")
                return freeze
            upgrade.ctl.side_effect = ctl
            with patch(__name__ + ".pin_images", return_value=Images("1" * 40, "r", "t", "p")), \
                 patch(__name__ + ".integration_blockers", return_value=[]), self.assertRaises(Refused):
                upgrade.run(after_promote=Mock(), finalize=Mock())
            calls = [call.args for call in upgrade.ctl.call_args_list]
            self.assertIn(("drain", "--reason", "operator", "--wait", "--timeout", "30"), calls)
            self.assertNotIn(("release", "rollback"), calls)
            upgrade.runtime._save_failure_evidence.assert_called_once()

        def test_drain_failure_still_attempts_rollback(self):
            upgrade = self.adapter()
            freeze = upgrade.ctl.return_value
            def ctl(*args, **kwargs):
                if args[:2] == ("release", "promote"):
                    raise Refused("promote failed")
                if args[:1] == ("drain",):
                    raise Refused("drain failed")
                return freeze
            upgrade.ctl.side_effect = ctl
            with patch(__name__ + ".pin_images", return_value=Images("1" * 40, "r", "t", "p")), \
                 patch(__name__ + ".integration_blockers", return_value=[]), \
                 self.assertRaisesRegex(Refused, "drain failed"):
                upgrade.run(after_promote=Mock(), finalize=Mock())
            self.assertIn(("release", "rollback"), [call.args for call in upgrade.ctl.call_args_list])
            upgrade.runtime._save_failure_evidence.assert_called_once()

        def test_cleanup_and_rollback_failure_cannot_be_success(self):
            upgrade = self.adapter()
            freeze = upgrade.ctl.return_value
            def ctl(*args, **kwargs):
                if args[:2] == ("release", "promote"): raise Refused("promote failed")
                if args[:2] == ("release", "rollback"): raise Refused("rollback failed")
                return freeze
            upgrade.ctl.side_effect = ctl
            upgrade.runtime._save_failure_evidence.return_value = ["snapshot failed"]
            with patch(__name__ + ".pin_images", return_value=Images("1" * 40, "r", "t", "p")), \
                 patch(__name__ + ".integration_blockers", return_value=[]), \
                 self.assertRaisesRegex(Refused, "rollback failed.*snapshot failed"):
                upgrade.run(after_promote=Mock(), finalize=Mock())
            self.assertTrue(upgrade.runtime.preserve_volumes_on_cleanup)

        def test_prerequisites_fail_before_mutation(self):
            blockers = integration_blockers({"Mounts": []}, self.root / "host")
            self.assertTrue(any("/skills" in value for value in blockers))
            self.assertTrue(any("/run/thala-cred-src" in value for value in blockers))
            # Actual source blockers may disappear when their owning packages land.
            # Missing mounts alone must continue to reject an incomplete runtime.

        def gate(self):
            spec = importlib.util.spec_from_file_location("t0_rc_gate", HERE / "m5_fault_gate.py")
            module = importlib.util.module_from_spec(spec)
            spec.loader.exec_module(module)
            return module

        def mapping_env(self):
            run = "08-dispatch"
            return {"THALA_CONTAINER": f"thala-m5-t0-{run}-runtime",
                    "THALA_M5_EXIT_DIR": str(self.root / "docs/m5-exit"),
                    "THALA_M5_T0_HOST_ROOT": str(self.root / f"thala-m5-t0-{run}/host"),
                    "THALA_M5_T0_VOLUME_MAP": json.dumps({
                        "thala-" + kind: f"thala-m5-t0-{run}-{kind}"
                        for kind in ("state", "git", "claim", "releases")})}

        def test_t0_dispatch_has_explicit_maps_and_matching_record(self):
            gate = self.gate()
            env = self.mapping_env()
            with patch.dict(os.environ, env, clear=True):
                argv, entry = gate.rc_entry_command("F-SEC2", "r", "t", "p")
                recorded = gate._rc_recorded_command("F-SEC2", "r", "t", "p")
            self.assertEqual(entry, "m5_sec2.py")
            self.assertEqual(argv.count("--volume-map"), 4)
            self.assertEqual(argv[argv.index("--host-root") + 1], env["THALA_M5_T0_HOST_ROOT"])
            self.assertEqual(recorded, ["python3", "-I", "m5_sec2.py", *argv[3:]])
            for canonical, scoped in json.loads(env["THALA_M5_T0_VOLUME_MAP"]).items():
                self.assertIn(canonical + "=" + scoped, argv)

        def test_t0_dispatch_missing_or_foreign_mapping_never_falls_back(self):
            gate = self.gate()
            base = self.mapping_env()
            cases = []
            for key in ("THALA_M5_T0_VOLUME_MAP", "THALA_M5_T0_HOST_ROOT"):
                env = dict(base)
                del env[key]
                cases.append(env)
            for value in ("{", "[]", "{}", json.dumps({"thala-state": "thala-state"}),
                          base["THALA_M5_T0_VOLUME_MAP"].replace("08-dispatch-state", "foreign-state")):
                cases.append(dict(base, THALA_M5_T0_VOLUME_MAP=value))
            cases.append(dict(base, THALA_M5_T0_HOST_ROOT="relative/host"))
            cases.append(dict(base, THALA_M5_T0_HOST_ROOT=str(self.root / "foreign/host")))
            cases.append(dict(base, THALA_CONTAINER="thala-m5-t0-08-dispatch-helper"))
            for env in cases:
                with self.subTest(env=env), patch.dict(os.environ, env, clear=True):
                    self.assertEqual(gate.rc_entry_command("F-SEC2", "r", "t"), (None, None))
                    self.assertIsNone(gate._rc_recorded_command("F-SEC2", "r", "t", "p"))

        def test_formal_dispatch_ignores_t0_overrides(self):
            gate = self.gate()
            env = dict(self.mapping_env(), THALA_CONTAINER="thala-runtime")
            with patch.dict(os.environ, env, clear=True):
                argv, _ = gate.rc_entry_command("F-SEC2", "r", "t")
                recorded = gate._rc_recorded_command("F-SEC2", "r", "t", "p")
            self.assertEqual(argv[3:], ["--release", "r", "--container", "thala-runtime",
                                      "--out", str(self.root / "docs/m5-exit/rc-subset-details/sec2")])
            self.assertEqual(recorded, ["python3", "-I", "m5_sec2.py", *argv[3:]])

    suite = unittest.defaultTestLoader.loadTestsFromTestCase(Regressions)
    return 0 if unittest.TextTestRunner(verbosity=2).run(suite).wasSuccessful() else 1


if __name__ == "__main__":
    raise SystemExit(main())
