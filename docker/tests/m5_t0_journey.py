#!/usr/bin/env python3
"""Shared S-13 T0 journey: real product commands, explicitly fake external inputs.

The caller selects images; every container/volume operation uses Runtime's exact
run registry. This module never selects or touches a deployed runtime.
"""
from __future__ import annotations

from dataclasses import dataclass, replace
from datetime import datetime, timezone
import hashlib
import importlib
import json
import os
from pathlib import Path
import re
import shutil
import signal
import stat
import subprocess
import sys
import time
import traceback

from m5_t0_adapter import RuntimeAdapter
from m5_t0_blockers_core import host_preflight, read, save
from m5_t0_evidence import classify_approval_ops, configure_fixture_owner, finalize_evidence, verify_finalized
from m5_t0_report import complete_positive_baseline, run_snapshot_suite
from m5_t0_runtime import Runtime
from m5_t0_upgrade import T0_RC_FIXTURES, Upgrade, ctl_json, pin_images
from m5_t0_workload import COHORT_IDS, run_workload

HERE = Path(__file__).resolve().parent
REPO = HERE.parents[1]
SOURCE = "t0-simulated-journey-not-t1-t2"
REHEARSAL_BRANCH = "wt/m5-core/m5-t0-rehearsal-13"


class JourneyError(RuntimeError):
    pass


def _is_within(path: Path, root: Path) -> bool:
    try:
        path.relative_to(root)
        return True
    except ValueError:
        return False


def validate_output_path(output: Path, *, require_new: bool = False) -> Path:
    """Return canonical output path after rejecting protected HOME roots."""
    home = Path.home()
    protected = (home / "thala-host", home / ".thala-cred-src")
    # Check both the lexical absolute form and its resolved form. resolve(strict=False)
    # follows existing symlink ancestors even when the final output does not exist.
    lexical = Path(os.path.abspath(output.expanduser()))
    if require_new and (lexical.exists() or lexical.is_symlink()):
        raise JourneyError("--out 必須是本次新建且事先不存在的目錄：" + str(lexical))
    canonical = lexical.resolve(strict=False)
    if require_new and (canonical.exists() or canonical.is_symlink()):
        raise JourneyError("--out 必須是本次新建且事先不存在的目錄：" + str(canonical))
    protected_paths = set()
    for root in protected:
        protected_paths.add(Path(os.path.abspath(root)))
        protected_paths.add(root.resolve(strict=False))
    if any(_is_within(candidate, root) for candidate in (lexical, canonical)
           for root in protected_paths):
        raise JourneyError("--out 不得指向正式 host／認證目錄或其子路徑")
    return canonical


class _OutputFile:
    """Keep an exclusive output fd and validate its identity before every write."""

    def __init__(self, path: Path, directory_fd: int, directory_identity: tuple[int, int]):
        self.path = path
        self.directory_fd = directory_fd
        self.directory_identity = directory_identity
        flags = os.O_CREAT | os.O_EXCL | os.O_NOFOLLOW | os.O_WRONLY
        try:
            self.fd = os.open(path.name, flags, 0o600, dir_fd=directory_fd)
        except OSError as exc:
            raise JourneyError("無法安全建立 --out 輸出檔 " + path.name + ": " + str(exc)) from exc
        info = os.fstat(self.fd)
        if not stat.S_ISREG(info.st_mode) or info.st_nlink != 1:
            os.close(self.fd)
            raise JourneyError("--out 輸出檔必須是單一連結的一般檔案：" + path.name)
        self.identity = (info.st_dev, info.st_ino)

    def _verify(self) -> None:
        info = os.fstat(self.fd)
        try:
            named = os.stat(self.path.name, dir_fd=self.directory_fd, follow_symlinks=False)
            current_directory = os.stat(self.path.parent, follow_symlinks=False)
        except OSError as exc:
            raise JourneyError("--out 輸出檔路徑已變更：" + self.path.name) from exc
        if (not stat.S_ISREG(info.st_mode) or info.st_nlink != 1
                or (info.st_dev, info.st_ino) != self.identity
                or not stat.S_ISREG(named.st_mode)
                or (named.st_dev, named.st_ino) != self.identity
                or not stat.S_ISDIR(current_directory.st_mode)
                or (current_directory.st_dev, current_directory.st_ino) != self.directory_identity):
            raise JourneyError("--out 輸出檔身分或連結數已變更：" + self.path.name)

    def write(self, value: str, *, append: bool) -> None:
        self._verify()
        if append:
            os.lseek(self.fd, 0, os.SEEK_END)
        else:
            os.ftruncate(self.fd, 0)
            os.lseek(self.fd, 0, os.SEEK_SET)
        payload = value.encode("utf-8")
        while payload:
            count = os.write(self.fd, payload)
            payload = payload[count:]

    def close(self) -> None:
        if self.fd is not None:
            os.close(self.fd)
            self.fd = None


def _create_output_directory(path: Path) -> tuple[int, tuple[int, int]]:
    try:
        os.mkdir(path, 0o700)
        directory_fd = os.open(path, os.O_RDONLY | os.O_DIRECTORY | os.O_NOFOLLOW)
        os.fchmod(directory_fd, 0o700)
    except OSError as exc:
        raise JourneyError("--out 必須是本次新建且事先不存在的目錄：" + str(path)) from exc
    info = os.fstat(directory_fd)
    if not stat.S_ISDIR(info.st_mode):
        os.close(directory_fd)
        raise JourneyError("--out 必須是本次新建且事先不存在的目錄：" + str(path))
    return directory_fd, (info.st_dev, info.st_ino)


def verify_cleanup_gate(gate: dict) -> None:
    fields = ("orphan_worktrees", "residual_local_branches", "residual_temporary_refs",
              "candidate_refs_unaccounted", "active_jobs")
    if gate.get("verdict") != "pass" or any(
            type(gate.get("view", {}).get(key)) is not int or gate["view"][key] != 0
            for key in fields):
        raise JourneyError("J24 exit-gate 必須 pass，四個殘留數字與 active_jobs 皆為 0")


def verify_fault(records: list[dict]) -> dict:
    if len(records) != 1:
        raise JourneyError("J22 必須恰有一個 fault 場次")
    row = records[0]
    if (row.get("scenario") != "selection_mismatch" or not row.get("claim") or not row.get("lane_id")
            or row.get("precondition_met") is not True or row.get("exit_gate") != "pass"
            or type(row.get("injected_unix")) is not int or row["injected_unix"] <= 0
            or type(row.get("converged_unix")) is not int
            or row["converged_unix"] < row["injected_unix"]
            or row.get("lost_jobs") != 0 or row.get("witness_consistent") is not True
            or row.get("operator_audit_clean") is not True):
        raise JourneyError("J22 INJ-06 未實際注入或收斂證據不完整")
    return row


def verify_history(before: dict, after: dict) -> None:
    freezes = before.get("freezes", [])
    if (len(freezes) != 1 or freezes[0][1] != 1
            or after.get("freezes") != [[freezes[0][0], 0, freezes[0][2]]]
            or len(before.get("claims", [])) != 3
            or any(row[1] != "done" for row in before["claims"])
            or after.get("claims") != before["claims"]):
        raise JourneyError("J26 舊凍結內容／三個 cohort 歷史未完整保留，或凍結仍 active")


@dataclass(frozen=True)
class Config:
    run_id: str
    release: str
    test: str
    prod: str = ""
    source_tree: str | None = None
    rehearsal_branch: str = REHEARSAL_BRANCH
    parallel_window_secs: int = 1800
    smoke: bool = False
    upgrade_release: str = ""
    upgrade_test: str = ""
    upgrade_prod: str = ""
    output: Path = REPO / "target/m5-t0-13"

    def validate(self) -> None:
        if not re.fullmatch(r"[A-Za-z0-9]+(?:-[A-Za-z0-9]+)*", self.run_id) or len(self.run_id) > 55:
            raise JourneyError("run_id 必須為最長 55 字的英數／連字號，預留 sibling 後綴")
        if self.run_id.startswith("08-r24-20261113T190942Z"):
            raise JourneyError("拒絕保留中的 B-11 run namespace")
        if self.parallel_window_secs <= 0 or (not self.smoke and self.parallel_window_secs != 1800):
            raise JourneyError("正式窗口必須 1800 秒；短窗口須明示 --smoke")
        if self.smoke and self.parallel_window_secs >= 1800:
            raise JourneyError("--smoke 只接受短於 1800 秒的開發窗口")
        for image in (self.release, self.test):
            if not image or image.startswith("-"):
                raise JourneyError("必須指定 R／T images")
        validate_output_path(self.output)
        if "THALA_M5_RC_SCENARIO" in os.environ:
            raise JourneyError("正式子集拒絕繼承 THALA_M5_RC_SCENARIO（含空字串）")


class JourneyAdapter(RuntimeAdapter):
    def __init__(self, *args, **kwargs):
        super().__init__(*args, **kwargs)
        self.j2_readiness = None

    def initialize_j2_environment(self, **kwargs):
        self.j2_readiness = super().initialize_j2_environment(**kwargs)
        return self.j2_readiness

    def _docker(self, *args, input_bytes=None, timeout=60):
        if args[:6] == ("exec", "-i", "--user", "thala-core", self.runtime.name,
                        "/usr/local/libexec/thala-m5-fake-freeze"):
            templates = json.loads(input_bytes)
            mapping = templates["freeze"]["command_map"]
            # §6.4 / m5-owner-7 already specifies ManualRetry for envelope
            # operations. The product's §14.3e idle rule still checks store facts.
            # Release status is observation, like the R27 evidence commands.
            for command, kinds in (("exec trial envelope suspend", ["manual_retry"]),
                                   ("exec trial envelope resume", ["manual_retry"]),
                                   ("exec release status", [])):
                row = {"command": command, "flag_names": [], "kinds": kinds}
                existing = [entry for entry in mapping if entry["command"] == command]
                if existing and existing != [row]:
                    raise JourneyError("T0 journey command map 與既有映射衝突：" + command)
                if not existing:
                    mapping.append(row)
            save(self.runtime.run_root / "journey-freeze-input.json", templates)
            input_bytes = json.dumps(templates, ensure_ascii=False, sort_keys=True).encode()
        return super()._docker(*args, input_bytes=input_bytes, timeout=timeout)

    def cli(self, *command, **kwargs):
        if command[:3] == ("trial", "freeze", "install"):
            host_preflight(self, use_discovered_subscriptions=True)
        return super().cli(*command, **kwargs)

    def host(self, *command: str, input_text=None, timeout=180, check=True, env=None):
        self._verify()
        environment = dict(self.runtime.docker_env, **self.runtime.temporary_environment(),
                           PATH=self._guard_dir() + ":" + self.runtime.docker_env["PATH"])
        if env:
            environment.update(env)
        result = subprocess.run([self.thala_ctl, *command], input=input_text, text=True,
                                env=environment, cwd=self.runtime.run_root, capture_output=True,
                                timeout=timeout)
        with (self.runtime.run_root / "journey-commands.jsonl").open("a") as log:
            log.write(json.dumps({"argv": list(command), "returncode": result.returncode,
                                  "stdout": result.stdout, "stderr": result.stderr}) + "\n")
        if check and result.returncode:
            raise JourneyError(f"thala-ctl {command} 退出 {result.returncode}: "
                               + result.stdout + result.stderr)
        return result


class Journey:
    def __init__(self, config: Config, case: str):
        config.validate()
        self.config = replace(config, output=validate_output_path(config.output, require_new=True))
        self.case = case
        config = self.config
        self.result = {"source": SOURCE, "case": case, "run_id": config.run_id,
                       "passed": False, "formal_1800s_acceptance": not config.smoke,
                       "parallel_window_secs": config.parallel_window_secs,
                       "steps": [], "runs": []}
        self.result["driver_sha256"] = {name: hashlib.sha256((HERE / name).read_bytes()).hexdigest()
            for name in ("m5_t0.py", "m5_t0_journey.py", "m5_trial_driver.py", "m5_t0_workload.py",
                         "m5_t0_report.py", "m5_t0_upgrade.py", "m5_t0_envelope.py")}
        self.runtimes: list[Runtime] = []
        config.output.parent.mkdir(parents=True, exist_ok=True)
        self.output_directory_fd, output_directory_identity = _create_output_directory(config.output)
        self.progress = config.output / "progress.md"
        self.result_path = config.output / (config.run_id + ".json")
        self.progress_output = _OutputFile(self.progress, self.output_directory_fd,
                                           output_directory_identity)
        self.result_output = _OutputFile(self.result_path, self.output_directory_fd,
                                         output_directory_identity)

    def note(self, message: str) -> None:
        line = datetime.now(timezone.utc).isoformat() + " " + message
        print(line, flush=True)
        self.progress_output.write("\n- " + line + "\n", append=True)

    def step(self, name: str, action):
        self.note(self.case + " " + name)
        row = {"step": name, "started_unix": int(time.time()), "passed": False}
        self.result["steps"].append(row)
        try:
            value = action()
            if isinstance(value, dict) and value.get("passed") is False:
                raise JourneyError(name + " 回報 failed: " + json.dumps(value, ensure_ascii=False))
            summary = {"run_id": value.runtime.run_id} if isinstance(value, RuntimeAdapter) else value
            row.update(passed=True, result=summary)
            return value
        except BaseException:
            row["error"] = traceback.format_exc()
            raise
        finally:
            row["finished_unix"] = int(time.time())
            self.write_result()

    def write_result(self):
        self.result_output.write(json.dumps(self.result, ensure_ascii=False, sort_keys=True,
                                            indent=2) + "\n", append=False)

    def setup(self, *, sibling=False) -> JourneyAdapter:
        c = self.config
        r = Runtime(c.run_id + ("-j23" if sibling else ""), image=c.test,
                    expected_source_tree=c.source_tree)
        # Register the object before create: partial creates still own cleanup.
        self.runtimes.append(r)
        r.create()
        record = {"run_id": r.run_id, "run_root": str(r.run_root),
                                   "source_tree": r.source_tree, "image_id": r.image_id,
                                   "volumes": dict(r.volumes), "container": r.name}
        self.result["runs"].append(record)
        for flavor, image in (("ci-release", c.release), ("prod", c.prod)):
            if not image:
                continue
            raw = r._require(r._docker("image", "inspect", image), "pin T0 companion image")
            pinned = r._json_one(raw, "pin T0 companion image")
            labels = pinned.get("Config", {}).get("Labels") or {}
            if (labels.get("thala.flavor") != flavor
                    or labels.get("org.opencontainers.image.revision") != r.source_tree):
                raise JourneyError("R／T／P 必須為對應 flavor 且來自同一 source tree")
            record[flavor + "_image_id"] = pinned["Id"]
        a = JourneyAdapter(r, thala_ctl=REPO / "scripts/container/thala-ctl",
                           rehearsal_branch=c.rehearsal_branch)
        a.install_harness_scenario()
        configure_fixture_owner(a)
        installed = a.install_fake_freeze(source_tree=r.source_tree,
            stamp=datetime.now(timezone.utc).strftime("%Y%m%dT%H%M%SZ"),
            parallel_window_secs=c.parallel_window_secs, rc_subset_fixtures=T0_RC_FIXTURES)
        save(r.run_root / "setup.json", installed)
        return a

    def workload(self, a):
        result = run_workload(a, run_id=a.runtime.run_id, timeout_s=900,
                              parallel_window_secs=self.config.parallel_window_secs,
                              smoke=self.config.smoke)
        save(a.runtime.run_root / "workload.json", result)
        return {"claims": result["claims"], "parallel_window": result["parallel_window_certification"],
                "jobs": len(result["jobs"])}

    def manual_envelope(self, a, frozen):
        from m5_t0_envelope import manual_suspend_resume
        result = manual_suspend_resume(a, expected_envelope=frozen["envelope"],
                                       control_samples=[], expected_freeze=frozen)
        span = re.search(r"\bspan=([^\s]+) cause=manual", result["suspend"])
        resumed = re.search(r"\bspan=([^\s]+) ended signoff=(.+?) intake=open", result["resume"])
        if not span or not resumed or span[1] != resumed[1]:
            raise JourneyError("J18 無法將 manual resume 簽註綁定到同一 span")
        signoff = {"signoff_id": resumed[2], "subject": "manual_suspension", "subject_ref": span[1],
                   "note": SOURCE + "; manual suspend/resume",
                   "signed_date": datetime.now(timezone.utc).strftime("%Y-%m-%d")}
        path = a.runtime.config_dir / "m5-exit/signoffs.json"
        save(path, read(path) + [signoff])
        return result

    def watch(self, a):
        """Bound the official infinite watch; stop its entire process group after one sample."""
        r = a.runtime
        (r.run_root / "docs/m5-exit/control-group").mkdir(exist_ok=True)
        env = dict(r.docker_env, **r.temporary_environment(), T0_ROOT=str(r.run_root),
                   PATH=str(r.run_root / "preflight-bin") + ":" + r.docker_env["PATH"],
                   THALA_HOST_DISK_PATHS=str(r.run_root), THALA_TEST_FREE_BYTES=str(250 * 1024**3))
        log = r.run_root / "watch.stdout"
        with log.open("wb") as output:
            process = subprocess.Popen([a.thala_ctl, "m5", "watch"], cwd=r.run_root,
                env=env, stdin=subprocess.DEVNULL, stdout=output, stderr=subprocess.STDOUT,
                start_new_session=True)
            try:
                deadline = time.monotonic() + 120
                path = r.run_root / "docs/m5-exit/watch.jsonl"
                while not path.exists() or not path.stat().st_size:
                    if process.poll() is not None or time.monotonic() >= deadline:
                        raise JourneyError("J16 watch 未產生 JSONL，見 watch.stdout")
                    time.sleep(0.5)
                rows = [json.loads(line) for line in path.read_text().splitlines()]
                if not rows or any(not row.get("envelope") or not row.get("runtime")
                                   or not row.get("throttle") for row in rows):
                    raise JourneyError("J16 watch 缺少 envelope／runtime／throttle")
                return {"samples": len(rows), "path": str(path)}
            finally:
                if process.poll() is None:
                    os.killpg(process.pid, signal.SIGTERM)
                try:
                    process.wait(timeout=10)
                except subprocess.TimeoutExpired:
                    os.killpg(process.pid, signal.SIGKILL)
                    process.wait()
                    raise JourneyError("J16 watch 無法有界停止")

    def push_and_audit(self, a):
        r = a.runtime
        remote = "/claim/m5-t0/remote.git"
        a._docker("exec", "--user", "0", r.name, "mkdir", remote)
        a._docker("exec", "--user", "0", r.name, "chown", "thala-core:thala-core", remote)
        def git(*args):
            return a._docker("exec", "--user", "thala-core", r.name, "git", *args).decode().strip()
        git("init", "--bare", remote)
        git("-C", "/git/repo", "push", remote, "refs/heads/m5-trial:refs/heads/m5-trial")
        tip = git("--git-dir=" + remote, "rev-parse", "refs/heads/m5-trial")
        if tip != git("-C", "/git/repo", "rev-parse", "refs/heads/m5-trial"):
            raise JourneyError("J21 bare remote tip 不符")
        scenario = r.run_root / "gh-fixture.json"
        fixture = read(scenario)
        fixture["commits"]["m5-trial"] = tip
        save(scenario, fixture)
        env = dict(r.docker_env, GH_TOKEN="t0-fake-github-sentinel",
                   THALA_FAKE_GH_SCENARIO="m5-t0:" + r.run_id,
                   M5_T0_FAKE_GH_FIXTURE=str(scenario),
                   THALA_FAKE_GH_LOG=str(r.run_root / "gh-calls.jsonl"))
        reply = subprocess.run([sys.executable, str(HERE / "fixtures/m5-t0/fake_gh.py"),
                                "api", "repos/hamanpaul/paulsha-thala/commits/m5-trial", "--jq", ".sha"],
                               env=env, capture_output=True, text=True, timeout=30, check=True)
        if reply.stdout.strip() != tip:
            raise JourneyError("J21 fake gh 沒有讀到本 run remote tip")
        report = ctl_json(a.cli("report", "--cohort", "--format", "json", "--bypass-audit",
                                "--target-ref", "m5-trial"))
        if not isinstance(report.get("bypass"), dict) or "clean" not in report["bypass"]:
            raise JourneyError("J21 bypass audit 不為 Clean")
        save(r.run_root / "j21-report.json", report)
        return {"remote": remote, "tip": tip, "bypass": report["bypass"]}

    def throttle(self, a):
        output = a.cli("trial", "throttle", "status")
        rows = [dict(word.split("=", 1) for word in line.strip().split())
                for line in output.splitlines() if line.strip().startswith("provider=")]
        if ({row.get("provider") for row in rows} != {"anthropic", "copilot", "github", "google_vertex", "open_ai"}
                or len(rows) != 5 or any(row.get("condition") != "open"
                                       or row.get("consecutive_429") != "0" for row in rows)):
            raise JourneyError("J19 正向場次的 provider throttle 狀態不完整或非 open")
        save(a.runtime.run_root / "j19-throttle.json", {"stdout": output, "providers": rows})
        return {"providers": rows}

    def fault(self, a):
        r = a.runtime
        env = dict(r.docker_env, **r.temporary_environment(),
                   PATH=a._guard_dir() + ":" + r.docker_env["PATH"],
                   THALA_M5_T0_RUN_ID=r.run_id, THALA_M5_TEST_IMAGE=r.image_id)
        command = [sys.executable, str(HERE / "m5_trial_driver.py"), "--mode", "fault",
                   "--fake", "--scenario", "INJ-06", "--out", str(r.run_root),
                   "--run-id", r.run_id, "--thala-ctl", a.thala_ctl]
        result = subprocess.run(command, env=env, cwd=r.run_root, capture_output=True,
                                text=True, timeout=600)
        save(r.run_root / "j22-driver.json", {"argv": command, "returncode": result.returncode,
             "stdout": result.stdout, "stderr": result.stderr})
        if result.returncode:
            raise JourneyError("J22 fault driver 失敗：" + result.stdout + result.stderr)
        records = [json.loads(line) for line in (r.run_root / "faults" / (r.run_id + ".jsonl")).read_text().splitlines()]
        row = verify_fault(records)
        # The INJ-06 oracle keeps its history-only claim open. Close it through
        # the product CLI after its convergence record is durable, before J24.
        a.host("exec", "cancel", row["claim"], "--reason", "T0 INJ-06 convergence recorded")
        pending = a.cli("intervene", "unclassified")
        for line in pending.splitlines():
            if "\tcandidates=" not in line:
                continue
            if "command=exec cancel" not in line:
                raise JourneyError("J22 cleanup 含未知未分類 op")
            a.cli("intervene", "unclassified", "--classify", line.split("\t")[0].strip(),
                  "--as", "manual_retry", "--reason", "T0 INJ-06 recorded convergence cleanup")
        return row

    def classify_approvals(self, a):
        before = ctl_json(a.cli("report", "--cohort", "--format", "json"))
        save(a.runtime.run_root / "j17-unclassified-report.json", before)
        audit = before.get("operator_audit")
        pending_ids = audit.get("unclassified", {}).get("op_ids", []) if isinstance(audit, dict) else []
        if not pending_ids:
            raise JourneyError("J17 未讀到正式稽核的未分類 op")
        # Cohort output does not calculate the finalization lock. Exercise the
        # actual finalizer before classification; other missing evidence remains
        # visible here, while F-T0-3(c) proves the exact isolated blocker set.
        out = "/claim/m5-t0/j17-refused"
        refused = a.host("exec", "report", "--finalize", "--out", out, check=False)
        refusal = {"returncode": refused.returncode,
                   "stdout": refused.stdout, "stderr": refused.stderr, "out": out}
        save(a.runtime.run_root / "j17-refusal.json", refusal)
        lines = [line.strip() for line in (refused.stdout + "\n" + refused.stderr).splitlines()]
        blockers = [line for line in lines if line.startswith("(c) operator_audit=Unclassified")]
        if (refused.returncode != 3 or not any(line == "REFUSED" for line in lines)
                or len(blockers) != 1 or any(json.dumps(op) not in blockers[0] for op in pending_ids)):
            raise JourneyError("J17 正式 finalize 未以未分類 op 的 blocker (c) 拒絕")
        script = "import json,pathlib,sys; p=pathlib.Path(sys.argv[1]); print(json.dumps([n for n in " \
                 "('report.json','report.md','follow-up-issues.json','manifest.json') if (p/n).exists()]))"
        refusal["final_files"] = json.loads(a._docker("exec", "--user", "thala-core", a.runtime.name,
                                                     "python3", "-c", script, out))
        save(a.runtime.run_root / "j17-refusal.json", refusal)
        if refusal["final_files"]:
            raise JourneyError("J17 拒絕後仍產出定稿檔")
        signoffs = classify_approval_ops(a)
        if not signoffs:
            raise JourneyError("J17 沒有觀測到 workload 的未分類核准 op")
        path = a.runtime.config_dir / "m5-exit/signoffs.json"
        save(path, read(path) + signoffs)
        after = ctl_json(a.cli("report", "--cohort", "--format", "json"))
        save(a.runtime.run_root / "j17-classified-report.json", after)
        if after.get("operator_audit") != "clean":
            raise JourneyError("J17 正式分類後 operator audit 仍非 Clean")
        return {"classified": len(signoffs), "source": SOURCE}

    def main_counts(self, final):
        report = read(Path(final["finalize"]["out"]) / "report.json")
        claims = [claim for item in report["items"] for claim in item["claims"]]
        lanes = report["lanes"]
        if (report["denominator"] != 3 or len(claims) != 3 or set(claims) != set(COHORT_IDS)
                or len(lanes) != 2
                or {lane[0]["kind"]: lane[1] for lane in lanes} != {"coverage": 1, "fault_injection": 1}):
            raise JourneyError("主場次不是 3 cohort＋1 coverage＋1 fault，或 lane 混入分母")
        return {"denominator": 3, "lanes": lanes}

    def drain_gc(self, a):
        a.host("exec", "drain", "--reason", "operator", "--wait", "--timeout", "120")
        # Cancel closes the fault claim synchronously, while Core collects its
        # remaining Git cleanup on a later tick. Wait read-only for that receipt.
        deadline = time.monotonic() + 120
        while True:
            observed = a.host("exec", "doctor", "--exit-gate", check=False)
            if observed.returncode == 0:
                gate = ctl_json(observed.stdout)
                verify_cleanup_gate(gate)
                break
            if time.monotonic() >= deadline:
                raise JourneyError("J24 exit-gate 未在 drain 後收斂：" + observed.stdout + observed.stderr)
            time.sleep(1)
        gc = ctl_json(a.host("exec-root", "m5", "gc-readback").stdout)
        if gc.get("missing") != [] or set(gc.get("scenarios", {})) != {"reject", "squash_merge", "child_closed"}:
            raise JourneyError("J24 GC readback 不完整或物件遺失")
        save(a.runtime.run_root / "j24.json", {"gate": gate, "gc": gc})
        return {"gate": gate, "gc": gc}

    def supersede(self, a, final):
        r = a.runtime
        out = Path(final["finalize"]["out"])
        verify_finalized(out)
        hashes = {p.name: hashlib.sha256(p.read_bytes()).hexdigest() for p in out.iterdir() if p.is_file()}
        query = """import json,sqlite3
d=sqlite3.connect('file:/state/state.db?mode=ro',uri=True)
print(json.dumps({'freezes':[list(r) for r in d.execute('SELECT freeze_digest,active,content_json FROM measurement_freezes')],
'claims':[list(r) for r in d.execute("SELECT claim_id,closure_kind FROM claims WHERE claim_id IN ('m5-t0-cohort-1','m5-t0-cohort-2','m5-t0-cohort-3') ORDER BY claim_id")]}))
"""
        def history():
            return json.loads(a._docker("exec", "--user", "thala-core", r.name, "python3", "-c", query))
        before = history()
        response = a.cli("trial", "freeze", "supersede", "--reason", "T0 J26 after successful J25")
        after = history()
        verify_history(before, after)
        if any(hashlib.sha256((out / name).read_bytes()).hexdigest() != digest for name, digest in hashes.items()):
            raise JourneyError("J26 改動已保存的 J25 成品")
        result = {"before": before, "after": after, "supersede": response, "final_hashes": hashes}
        save(r.run_root / "j26-history.json", result)
        return result

    def upgrade(self):
        import m5_t0_upgrade as module
        c = self.config
        tags = {"ci-release": c.upgrade_release, "ci-test": c.upgrade_test, "prod": c.upgrade_prod}
        if not all(tags.values()):
            raise JourneyError("J23 必須明示不同 build 的 R′／T′／P′")
        a = self.step("J23 sibling J13/J14", lambda: self.setup(sibling=True))
        r = a.runtime
        # Image configuration is scoped to this sequential invocation; the
        # Upgrade implementation and all its validators remain the shared owner.
        previous_tags = module.TAGS
        module.TAGS = tags
        try:
            images = pin_images(r, read(r.config_dir / "m5-exit/freeze.json")["rc_build_id"])
            exit_dir = r.run_root / "upgrade-evidence/docs/m5-exit"
            exit_dir.mkdir(parents=True)
            upgrade = Upgrade(r, main_run_id=c.run_id, exit_dir=exit_dir)
            guard = r.run_root / "upgrade-bin"
            guard.mkdir()
            config = {"images": [images.release, images.test, images.prod], "guard": str(Path(a._guard_dir()) / "docker"),
                      "docker": shutil.which(r.docker), "env": r.docker_env}
            save(r.run_root / "upgrade-transport.json", config)
            (guard / "docker").write_text("""#!/usr/bin/env python3
import json,os,pathlib,subprocess,sys
root=pathlib.Path(os.environ['T0_ROOT']); info=json.loads((root/'upgrade-transport.json').read_text()); args=sys.argv[1:]
with (root/'upgrade-docker-calls.jsonl').open('a') as f: f.write(json.dumps(args)+'\\n')
command=info['docker'] if args[:2]==['image','inspect'] and args[-1] in info['images'] else info['guard']
sys.exit(subprocess.run([command,*args],env=info['env']).returncode)
""")
            (guard / "docker").chmod(0o700)
            upgrade.env.update(PATH=str(guard) + ":" + r.docker_env["PATH"], T0_ROOT=str(r.run_root))

            def after_promote(_):
                self.step("J23 upgraded workload", lambda: self.workload(a))
                snapshot = read(r.host_root / "last-observation.json")
                jobs = [row for row in snapshot["jobs"] if row["claim_id"] == COHORT_IDS[0]
                        and row["stage_id"] == "build" and row["state"] == "terminal"]
                if not jobs:
                    raise JourneyError("J23 升級後缺少真 builder job")
                job = jobs[0]
                return job["claim_id"], job["job_id"] + "@" + str(job["attempt"])

            def finalize(_):
                final = finalize_evidence(a, fixture_binary="/usr/local/libexec/thala-m5-t0-fixture",
                                          rc_subset_dir=exit_dir / "rc-subset")
                # RC diagnostics are retained outside the formal evidence
                # directory; its manifest must cover exactly its own files.
                details = exit_dir / "rc-subset-details"
                if details.exists():
                    details.rename(r.run_root / "upgrade-rc-subset-details")
                # Keep the callback contract's actual evidence directory. This
                # is a byte-for-byte export, never a manufactured report.
                shutil.copytree(Path(final["out"]), exit_dir, dirs_exist_ok=True)
                verify_finalized(exit_dir)
                return exit_dir / "report.json"

            return upgrade.run(after_promote=after_promote, finalize=finalize)
        finally:
            module.TAGS = previous_tags

    def full_pipeline(self):
        a = self.step("J13/J14 main", self.setup)
        frozen = read(a.runtime.config_dir / "m5-exit/freeze.json")
        a.cli("intake", "open")
        self.step("J18 manual suspend/resume", lambda: self.manual_envelope(a, frozen))
        self.step("J15/J20 three cohort + coverage", lambda: self.workload(a))
        self.step("J16 bounded watch", lambda: self.watch(a))
        self.step("J17 unclassified approvals", lambda: {"stdout": a.cli("intervene", "unclassified")})
        self.step("J17 classify/signoff", lambda: self.classify_approvals(a))
        self.step("J19 throttle", lambda: self.throttle(a))
        self.step("J21 local push/bypass", lambda: self.push_and_audit(a))
        self.step("J22 same-runtime INJ-06", lambda: self.fault(a))
        self.step("J24 drain/exit-gate/gc-readback", lambda: self.drain_gc(a))
        final = self.step("J25 positive finalization", lambda: complete_positive_baseline(a, release_image=self.config.release))
        self.step("J25 3+1+1 readback", lambda: self.main_counts(final))
        self.step("J26 supersede/history", lambda: self.supersede(a, final))
        self.step("J23 sibling upgrade/B-11", self.upgrade)

    def deterministic(self):
        a = self.step("J13/J14", self.setup)
        self.step("J15/J20 workload", lambda: self.workload(a))
        self.step("J25 positive baseline", lambda: complete_positive_baseline(a, release_image=self.config.release))
        self.step("F-T0-2 raw bytes twice", lambda: run_snapshot_suite(a))

    def blockers(self):
        a = self.step("J13/J14", self.setup)
        self.step("J15/J20 workload", lambda: self.workload(a))
        baseline = self.step("J25 positive baseline", lambda: complete_positive_baseline(a, release_image=self.config.release))
        try:
            evidence = importlib.import_module("m5_t0_blockers_evidence")
        except ModuleNotFoundError as error:
            raise JourneyError("T0-10 尚未合入；F-T0-3 i～v 未完成，禁止宣告通過") from error
        import m5_t0_blockers_core as core
        from m5_t0_report import snapshot_root as report_root
        r = a.runtime
        root = core.prepare_snapshot_root(a)

        def seed():
            # Both suites derive from the exact successful T0-12 baseline;
            # neither gets to reuse mutations made by the other suite.
            script = """import pathlib,shutil,sys
root=pathlib.Path(sys.argv[1])
for child in root.iterdir():
    if child.is_dir() and not child.is_symlink(): shutil.rmtree(child)
    else: child.unlink()
shutil.copytree(pathlib.Path(sys.argv[2])/'seed',root/'seed',symlinks=True)
"""
            a._docker("exec", "--user", "thala-core", r.name, "python3", "-c",
                      script, root, report_root(r), timeout=180)

        seed()
        first = self.step("F-T0-3 blockers a～h", lambda: core.run_snapshot_suite(a))
        if first["baseline"]["blockers"] or {row["target"] for row in first["cases"]} != set("abcdefgh"):
            raise JourneyError("F-T0-3 core 缺少成功正向基準或 a～h 反例")
        (r.run_root / "blockers").rename(r.run_root / "blockers-core")
        (r.run_root / "blockers.tar.gz").rename(r.run_root / "blockers-core.tar.gz")
        if core.validate_seed(r.run_root / "blockers-core/seed") != first["seed_sha256"]:
            raise JourneyError("core blocker host seed export 不一致，保留容器內 staging")
        script = """import pathlib,shutil,sys
root=pathlib.Path(sys.argv[1])
for child in root.iterdir():
    if child.is_dir() and not child.is_symlink(): shutil.rmtree(child)
    else: child.unlink()
"""
        a._docker("exec", "--user", "thala-core", r.name, "python3", "-c", script, root, timeout=180)
        second = self.step("F-T0-3 blockers i～v incl. RC", lambda: evidence.run_blockers_evidence(
            a, positive_baseline=baseline))
        if (second.get("full_i_to_v_acceptance") is not True or second.get("deferred")
                or {row["target"] for row in second["cases"]} != set("ijklmnopqrstuv")):
            raise JourneyError("F-T0-3 evidence 缺少 i～v、RC 反例或仍有 deferred")
        self.result["blocker_coverage"] = {"targets": list("abcdefghijklmnopqrstuv"),
            "core_cases": len(first["cases"]), "evidence_cases": len(second["cases"]),
            "baseline_finalized": True, "deferred": []}

    def envelope(self):
        from m5_t0_envelope import manual_suspend_resume, automatic_suspend_resume, simulated_over_limit_sample
        from m5_t0_envelope_acceptance import run_external_exhaustion_journey
        a = self.step("J13/J14", self.setup)
        frozen = read(a.runtime.config_dir / "m5-exit/freeze.json")
        a.cli("intake", "open")
        self.step("F-T0-4 manual", lambda: manual_suspend_resume(a,
            expected_envelope=frozen["envelope"], control_samples=[], expected_freeze=frozen))
        self.step("F-T0-4 forward workload", lambda: self.workload(a))
        self.step("F-T0-4 external exhaustion/recovery", lambda: run_external_exhaustion_journey(
            a, frozen, a.j2_readiness["skill_list_digest"]))
        self.step("F-T0-4 still over limit", lambda: automatic_suspend_resume(a,
            expected_envelope=frozen["envelope"], over_limit_samples=simulated_over_limit_sample(frozen),
            restored_samples=[], expected_freeze=frozen))

    def execute(self, action) -> dict:
        try:
            action(self)
            self.result["passed"] = True
        except BaseException:
            self.result["error"] = traceback.format_exc()
            self.note("FAIL " + self.result["error"])
        finally:
            owned_roots = []
            for r in reversed(self.runtimes):
                # create may reject an existing root: only actual owned resources
                # or our exclusive create marker grant evidence-write authority.
                owned = bool(r.registered_containers or r.registered_volumes or r.attempted_creates)
                try:
                    # Upgrade.recover may have already saved a complete snapshot.
                    # Preserve it, then save into a fresh directory: copytree cannot
                    # overwrite its readonly fake curl on a second capture.
                    previous = r.run_root / "failure-evidence"
                    if owned and previous.exists():
                        recovered = r.run_root / "failure-evidence-recovery"
                        if recovered.exists():
                            raise JourneyError("拒絕覆寫既存 recovery snapshot")
                        previous.rename(recovered)
                    snapshot_errors = r._save_failure_evidence() if owned else []
                except Exception:
                    snapshot_errors = [traceback.format_exc()]
                if snapshot_errors:
                    r.preserve_volumes_on_cleanup = True
                cleanup_errors = r.cleanup()
                row = {"run_id": r.run_id, "snapshot_errors": snapshot_errors,
                       "cleanup_errors": cleanup_errors, "remaining_containers": r.registered_containers,
                       "remaining_volumes": r.registered_volumes}
                self.result.setdefault("cleanup", []).append(row)
                if snapshot_errors or cleanup_errors or r.registered_containers or r.registered_volumes:
                    self.result["passed"] = False
                if owned:
                    owned_roots.append(r.run_root)
            self.result["evidence_index"] = []
            artifacts = ("setup.json", "journey-freeze-input.json", "host-preflight.json", "cli-readiness.json", "workload.json",
                "journey-commands.jsonl", "host-docker-calls.jsonl", "gh-calls.jsonl", "watch.stdout",
                "docs/m5-exit/watch.jsonl", "approval-classification.jsonl", "faults", "j21-report.json",
                "j17-unclassified-report.json", "j17-refusal.json", "j17-classified-report.json",
                "j22-driver.json", "j24.json", "j26-history.json", "final-evidence", "report-snapshot",
                "blockers-core", "blockers", "blockers-evidence", "upgrade-commands.jsonl", "upgrade-evidence",
                "upgrade-rc-subset-details", "rc-evidence", "rc-subset-command.json", "failure-evidence",
                "failure-evidence-recovery")
            for root in owned_roots:
                files = {}
                for name in artifacts:
                    path = root / name
                    if path.exists():
                        files[name] = {"path": str(path), "kind": "directory" if path.is_dir() else "file"}
                self.result["evidence_index"].append({"run_root": str(root), "artifacts": files})
            for root in owned_roots:
                save(root / "evidence-index.json", self.result["evidence_index"])
                save(root / "journey-result.json", self.result)
            self.write_result()
            self.note(self.case + " 完成 passed=" + str(self.result["passed"]))
            self.progress_output.close()
            self.result_output.close()
            os.close(self.output_directory_fd)
            self.output_directory_fd = None
        return self.result
