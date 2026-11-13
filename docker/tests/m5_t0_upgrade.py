#!/usr/bin/env python3
"""T0-08 J23 sibling upgrade adapter and B-11 evidence checks.

The journey owner supplies an already created Runtime with a J13/J14-installed
freeze. This module never imports the executable m5_t0_j13_j14.py as a library,
never seeds successful jobs, and never writes report or RC result files.

Current integration blockers are reported by --check. They must be fixed by the
owning packages before run_upgrade can reach the formal subset. --self-test runs
only temporary-file/mocked-process regressions; it is not container acceptance.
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
import subprocess
import sys
import tempfile
import time
from typing import Callable

ROOT = Path(__file__).resolve().parents[2]
HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE))
from m5_t0_runtime import Runtime, IsolationError, OWNER_LABEL, RUN_LABEL

SOURCE = "t0-fake-external-observations-not-t1-t2"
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
    """Read actual ownership-package interfaces; do not silently change the frozen subset."""
    blockers = []
    mounts = {mount.get("Destination"): mount for mount in inspect.get("Mounts", [])}
    for destination, source in (("/skills", host_root / "skills"),
                                ("/run/thala-cred-src", host_root / "creds")):
        mount = mounts.get(destination, {})
        if (mount.get("Type") != "bind" or mount.get("Source") != str(source)
                or mount.get("RW") is not False):
            blockers.append("Runtime 缺少 F-SEC2 必需唯讀 bind：" + destination)
    spec = importlib.util.spec_from_file_location("m5_t0_08_fault_gate", HERE / "m5_fault_gate.py")
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    command, _ = module.rc_entry_command("F-SEC2", "release", "test", "prod")
    if command.count("--volume-map") != 4 or "--host-root" not in command:
        blockers.append("正式 F-SEC2 dispatcher 未提供四個 volume-map 與 host-root")
    # egress-capture.sh explicitly requires sudo -n, including a privilege probe.
    capture = (ROOT / "scripts/container/thala-ctl.d/egress-capture.sh").read_text()
    if re.search(r"\bsudo\s+-n\b", capture):
        blockers.append("F-EGR8 正式 capture 需要 sudo；T0 禁令尚無例外裁決")
    # The F-EGR8 entry also invokes the three-image F-ISO11 acceptance helper.
    # Its current docker run probes are unnamed; the T0 namespace change here
    # cannot authorize those resources in another package's file.
    image_checks = (ROOT / "crates/thala-daemon/tests/m5_dockerfile_lint.rs").read_text()
    start = image_checks.index("fn verify_real_container_images()")
    end = image_checks.index("\n#[test]", start)
    if '"--name"' not in image_checks[start:end]:
        blockers.append("F-EGR8 的 F-ISO11 image probes 尚未命名／登記 T0 資源")
    return blockers


class Upgrade:
    """Compose with the journey's J13/J14 and real workload/finalizer adapters.

    The caller owns Runtime.create/cleanup. On failure this adapter closes intake,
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
                        THALA_M5_EXIT_DIR=str(self.exit_dir), THALA_M5_T0_RUN_ID=runtime.run_id)
        # Do not turn an inherited scenario (even empty) into a formal run by dropping it.
        if "THALA_M5_RC_SCENARIO" in os.environ:
            raise Refused("執行前須確認 THALA_M5_RC_SCENARIO 未設定")

    def command(self, argv, *, timeout=180, check=True):
        result = subprocess.run([str(arg) for arg in argv], cwd=self.runtime.run_root,
                                env=self.env, stdin=subprocess.DEVNULL, capture_output=True,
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
            if (state.get("current") == release and state.get("schema_version") == schema
                    and (not healthy or state.get("promotion") == "healthy")):
                return state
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
        images = pin_images(runtime, previous.group(1))
        blockers = integration_blockers(runtime.inspect(), runtime.host_root)
        if blockers:
            raise Refused("；".join(blockers))
        # Until the prerequisite owners fix their interfaces, the guard above stops here.
        # In particular, no sudo command or partially scoped formal subset is executed.
        self.env["THALA_M5_PROD_IMAGE"] = images.prod
        promotion_attempted = False
        try:
            path, sha = self.stage_candidate(images)
            release = sha[:16]
            if release == before["current"]:
                raise Refused("candidate binary 與目前 release 相同")
            self.ctl("release", "install", "--from", path, "--expect-source-tree", images.tree)
            installed = self.status().get("installed", [])
            matches = [row for row in installed if row.get("release") == release and row.get("sha256") == sha]
            if len(matches) != 1 or matches[0].get("compatibility") != "hot_switch":
                raise Refused("J23 只接受相容且無 migration 的不同 binary")
            promotion_attempted = True
            self.ctl("release", "promote", "build-" + release, "--approve-sha256", sha)
            self.wait_release(release, before["schema_version"], healthy=True)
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
            errors = []
            try:
                self.ctl("intake", "close")
            except Exception as error:
                errors.append("停線未確認：" + str(error))
            if promotion_attempted:
                try:
                    self.ctl("release", "rollback")
                    self.wait_release(before["current"], before["schema_version"], healthy=False)
                except Exception as error:
                    errors.append("回滾未確認：" + str(error))
            errors.extend(runtime._save_failure_evidence())
            if errors:
                raise Refused(str(original) + "；" + "；".join(errors)) from original
            raise


def main(argv=None) -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--check", action="store_true", help="唯讀查核目前整合前置（不建立容器）")
    parser.add_argument("--self-test", action="store_true")
    args = parser.parse_args(argv)
    if args.self_test:
        return self_test()
    if not args.check:
        parser.error("使用 --check 或 --self-test；真場次由 journey owner 傳入已安裝 freeze 的 Runtime")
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
            freeze = "OK\nfreeze=fixture rc_build_id=" + "2" * 64 + " rc_subset_fixtures=F-SEC2"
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

        def test_subset_failure_closes_intake_rolls_back_and_never_runs_workload(self):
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
            self.assertIn(("intake", "close"), calls)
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
            self.assertIn(("intake", "close"), calls)
            self.assertNotIn(("release", "rollback"), calls)
            upgrade.runtime._save_failure_evidence.assert_called_once()

        def test_intake_failure_still_attempts_rollback(self):
            upgrade = self.adapter()
            freeze = upgrade.ctl.return_value
            def ctl(*args, **kwargs):
                if args[:2] == ("release", "promote"):
                    raise Refused("promote failed")
                if args[:2] == ("intake", "close"):
                    raise Refused("intake failed")
                return freeze
            upgrade.ctl.side_effect = ctl
            with patch(__name__ + ".pin_images", return_value=Images("1" * 40, "r", "t", "p")), \
                 patch(__name__ + ".integration_blockers", return_value=[]), \
                 self.assertRaisesRegex(Refused, "intake failed"):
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

        def test_prerequisites_fail_before_mutation(self):
            blockers = integration_blockers({"Mounts": []}, self.root / "host")
            self.assertTrue(any("/skills" in value for value in blockers))
            self.assertTrue(any("/run/thala-cred-src" in value for value in blockers))
            # Actual source blockers may disappear when their owning packages land.
            # Missing mounts alone must continue to reject an incomplete runtime.

    suite = unittest.defaultTestLoader.loadTestsFromTestCase(Regressions)
    return 0 if unittest.TextTestRunner(verbosity=2).run(suite).wasSuccessful() else 1


if __name__ == "__main__":
    raise SystemExit(main())
