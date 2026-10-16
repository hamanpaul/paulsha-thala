#!/usr/bin/env python3
"""WP12 container acceptance, §11.1 F-C9-9/10/20/21; execution owner: orchestrator/CI.

Default: print four DEFERRED records and exit 77 (zero accepted fixtures).
Enable: THALA_C9_CONTAINER_ACCEPTANCE=1 python3 <this-file> --ctl <candidate-thala-ctl>
  --installer <candidate-test-support-thala-installer> --legacy <candidate-thala-fake-legacy>
  --image <local-ci-release-image> --bundle <fixture-repo.bundle>

Requires Linux root, docker CLI, dockerd, Python3 in image, WP4b up/volume-key/seed-repo/
reload/health/exec, and the authority/embedded-smoke contracts in spec_gaps. The supplied
bundle is the fixture repository used by the fixed verify-only smoke. No real credentials.
A PRIVATE dockerd stores every volume/container in a tempdir; the normal Docker daemon
is only used to export the already-built image. No production volume is opened/deleted.
These bodies execute the candidate installer/CtlTarget, never the file target. Once enabled,
missing prerequisites, unsupported commands, early refusal or missing crash points FAIL.
"""
import argparse
import hashlib
import json
import os
from pathlib import Path
import shutil
import signal
import subprocess
import sys
import tempfile
import time

FIXTURES = {
    "F-C9-9": "c9_new_thala_intake_closed_until_smoke_passes",
    "F-C9-10": "c9_installer_container_install_steps_12_to_16",
    "F-C9-20": "c9_resume_after_kill_in_step_12_reaches_step_16",
    "F-C9-21": "c9_resume_after_kill_in_steps_13_to_15_smoke_idempotent",
}


def run(args, env, expected=0, timeout=1900):
    result = subprocess.run([str(a) for a in args], env=env, capture_output=True,
                            text=True, timeout=timeout)
    assert result.returncode == expected, (args, result.returncode, result.stdout, result.stderr)
    return result.stdout


class Acceptance:
    def __init__(self, args, root, env):
        self.args, self.root, self.env = args, root, env
        self.index = 0

    def docker(self, *args):
        return run(["docker", *args], self.env)

    def case(self):
        self.index += 1
        root = self.root / str(self.index)
        root.mkdir()
        host, state, legacy = root / "host", root / "installer", root / "legacy"
        state.mkdir()
        host.mkdir()
        shutil.copyfile(self.args.bundle, state / "fixture.bundle")
        container = f"thala-c9-{self.index}"
        env = dict(self.env, THALA_HOST_ROOT=str(host), THALA_INSTALLER_STATE=str(state),
                   THALA_CTL=str(self.args.ctl), THALA_CONTAINER=container, THALA_IMAGE=self.args.image)
        run([self.args.legacy, "--root", legacy, "init"], env)
        return root, state, legacy, container, env

    def install(self, case, point=None, recover=False, reply_window=False):
        root, state, legacy, _, env = case
        env = dict(env)
        if point:
            env["THALA_INSTALLER_KILL_POINT"] = point
        if reply_window:
            # Kill AFTER the real thala submit commits, BEFORE its reply reaches CtlTarget.
            wrapper = root / "ctl-reply-window.py"
            wrapper.write_text('''#!/usr/bin/env python3
import os, signal, subprocess, sys
p = subprocess.run([os.environ["THALA_C9_REAL_CTL"], *sys.argv[1:]], capture_output=True)
if sys.argv[1:3] == ["exec", "submit"] and p.returncode == 0:
    os.kill(os.getppid(), signal.SIGKILL)
sys.stdout.buffer.write(p.stdout)
sys.stderr.buffer.write(p.stderr)
sys.exit(p.returncode)
''')
            wrapper.chmod(0o700)
            env.update(THALA_CTL=str(wrapper), THALA_C9_REAL_CTL=str(self.args.ctl))
        cmd = [self.args.installer]
        cmd += ["resume", "--recover"] if recover else ["run", "--legacy", "fixture"]
        result = subprocess.run([str(a) for a in [*cmd, "--legacy-root", legacy]],
                                env=env, cwd=root, capture_output=True, text=True, timeout=2000)
        if point or reply_window:
            assert result.returncode in (-signal.SIGABRT, -signal.SIGKILL), result.stderr + result.stdout
        else:
            assert result.returncode == 0, result.stderr + result.stdout
        return json.loads((state / "journal.json").read_text())

    def db(self, case):
        # Query actual authority and inode through a read-only connection, not status/derived_views.
        code = '''import json, os, sqlite3
c = sqlite3.connect("file:/state/state.db?mode=ro", uri=True)
s = os.stat("/state/state.db")
print(json.dumps({"claims":c.execute("SELECT claim_id, closure_kind FROM claims ORDER BY claim_id").fetchall(),
"closed":c.execute("SELECT count(*) FROM dispatch_gates WHERE reason='intake_closed' AND closed_seq IS NULL").fetchone()[0],
"seq":c.execute("SELECT next FROM sequence WHERE name='facts'").fetchone()[0],
"inode":[s.st_dev,s.st_ino], "key":c.execute("SELECT volume_set_key FROM volume_identity").fetchone()[0]}))'''
        return json.loads(self.docker("exec", "--user", "thala-core", case[3], "python3", "-c", code))

    def finished(self, case, journal):
        progress = journal["install_progress"]
        assert journal["step"] == "release_lock" and journal["stopped"] is None
        assert progress["smoke_submitted"] and progress["smoke_done"]
        db = self.db(case)
        assert db["claims"] == [[progress["smoke_claim"], "done"]], db
        assert db["closed"] == 0, db
        assert db["key"] == progress["volume_set_key"]
        run([self.args.ctl, "health"], case[4])
        return db

    def clear(self, case):
        # This daemon belongs solely to this tempdir; these names cannot be production volumes.
        for name in self.docker("ps", "-aq").split():
            self.docker("rm", "-f", name)
        for name in self.docker("volume", "ls", "-q").split():
            self.docker("volume", "rm", name)

    def reject_submit(self, case, smoke):
        claim = "admission-probe"
        # A valid SubmitRecord; rejection must be intake policy (3), not parser/input failure (2).
        record = {"claim": claim, "issue": None, "repo": "repo", "target_branch": "main",
                  "workflow": "satisfy_until_done", "spec": {
                      "id": "spec-probe", "version": 1, "goal": "verify fixture", "scope": "fixture",
                      "non_goals": [], "constraints": [], "derived_from": None,
                      "acceptance_criteria": [{"id": "AC-1", "statement": "unit passes",
                                               "verification": {"machine_gate": {"gate": "unit"}}, "gherkin": []}],
                      "jev_fields": {"task_class": None, "sizing_inputs": None, "uncertainty": None,
                                     "candidate_context": None, "agent_model_context": []}},
                  "authorization": {"version": 1, "allowed_agent_models": [], "retry_limit": 0,
                                    "adversarial_review_limit": 0, "allowed_git_operations": [],
                                    "api_fallback": "forbidden", "auto_adopt_judgment": {},
                                    "independence": "none", "max_concurrent_jobs_global": 1,
                                    "max_concurrent_jobs_per_subscription": 1,
                                    "cancel_running_on_tighten": False, "require_plan_review_on_risk": False,
                                    "blocked_ask_after_secs": None},
                  "budget": {"id": "probe-budget", "scope": "claim", "owner": {"claim": claim}, "limit": 100}}
        cfg = json.loads(self.docker("exec", case[3], "cat", "/etc/thala/daemon.json"))
        record["repo"] = cfg.get("repo_id") or "repo"
        source = case[0] / "probe.json"
        source.write_text(json.dumps(record))
        source.chmod(0o644)
        # Test-only copy; the product installer does not depend on this input path.
        self.docker("cp", str(source), f"{case[3]}:/tmp/probe.json")
        cmd = [self.args.ctl, "exec", "submit", "--file", "/tmp/probe.json"]
        if smoke:
            cmd.append("--smoke")
        out = subprocess.run([str(x) for x in cmd], env=case[4], capture_output=True, text=True, timeout=30)
        assert out.returncode == 3 and any(message in out.stderr + out.stdout for message in ("IntakeClosed", "目前不收新 claim")), out

    def c9_new_thala_intake_closed_until_smoke_passes(self):
        case = self.case()
        self.install(case, "12c_before_health")
        before = self.db(case)
        assert before["closed"] > 0 and before["claims"] == []
        self.reject_submit(case, False)
        self.install(case, "15_after_submit_before_journal", recover=True)
        assert len(self.db(case)["claims"]) == 1
        self.reject_submit(case, False)
        self.reject_submit(case, True)
        self.finished(case, self.install(case, recover=True))
        self.clear(case)

    def c9_installer_container_install_steps_12_to_16(self):
        case = self.case()
        self.finished(case, self.install(case))
        self.clear(case)

    def legacy_digest(self, case):
        return [(str(p.relative_to(case[2])), hashlib.sha256(p.read_bytes()).hexdigest())
                for p in sorted(case[2].rglob("*")) if p.is_file()]

    def c9_resume_after_kill_in_step_12_reaches_step_16(self):
        for point in ("12a_after_start_before_journal", "12b_after_seed", "12c_before_health"):
            case = self.case()
            journal = self.install(case, point)
            assert journal["step"] == "install_thala"
            before, legacy = self.db(case), self.legacy_digest(case)
            assert before["claims"] == [] and before["closed"] > 0
            after = self.finished(case, self.install(case, recover=True))
            assert after["key"] == before["key"] and after["inode"] == before["inode"]
            assert self.legacy_digest(case) == legacy, "recovery touched verified-absent legacy"
            self.clear(case)

    def c9_resume_after_kill_in_steps_13_to_15_smoke_idempotent(self):
        for point in ("13_after_initialize", "15_after_claim_id", "reply_window",
                      "15_after_submit_before_journal", "15_after_done_before_journal"):
            case = self.case()
            journal = self.install(case, None if point == "reply_window" else point,
                                   reply_window=point == "reply_window")
            before, legacy = self.db(case), self.legacy_digest(case)
            after_journal = self.install(case, recover=True)
            after = self.finished(case, after_journal)
            progress = journal["install_progress"]
            if progress["smoke_claim"] is not None:
                assert after_journal["install_progress"]["smoke_claim"] == progress["smoke_claim"]
            assert after["key"] == before["key"] and after["inode"] == before["inode"]
            assert after["seq"] >= before["seq"] and self.legacy_digest(case) == legacy
            if before["claims"]:
                assert [r[0] for r in before["claims"]] == [r[0] for r in after["claims"]]
            self.clear(case)


def main():
    if os.environ.get("THALA_C9_CONTAINER_ACCEPTANCE") != "1":
        for key, name in FIXTURES.items():
            print(f"DEFERRED {key} {name}: 半邊：待 WP4b、權威 claims/done 與固定 smoke 輸入契約")
        return 77
    parser = argparse.ArgumentParser(description=__doc__)
    for name in ("ctl", "installer", "legacy", "bundle"):
        parser.add_argument("--" + name, type=lambda x: Path(x).resolve(), required=True)
    parser.add_argument("--image", required=True)
    args = parser.parse_args()
    import resource
    resource.setrlimit(resource.RLIMIT_CORE, (0, 0))
    assert sys.platform == "linux" and os.geteuid() == 0, "requires orchestrator/CI Linux root"
    assert shutil.which("docker") and shutil.which("dockerd"), "docker and dockerd required"
    with tempfile.TemporaryDirectory(prefix="thala-c9-container-") as tmp:
        root = Path(tmp)
        env = {key: os.environ[key] for key in ("PATH", "DOCKER_HOST", "TMPDIR", "LANG", "LC_ALL") if key in os.environ}
        env.update(HOME=tmp, USERPROFILE=tmp, DOCKER_CONFIG=str(root / "docker-config"))
        info = json.loads(run([args.installer, "--build-info"], env))
        assert info["build_flavor"] == "test_support"
        labels = json.loads(run(["docker", "image", "inspect", args.image], env))[0]["Config"]["Labels"]
        assert labels["thala.flavor"] == "ci-release", labels
        archive = root / "image.tar"
        run(["docker", "save", "-o", archive, args.image], env, timeout=600)
        private = dict(env, DOCKER_HOST=f"unix://{root}/docker.sock")
        with (root / "dockerd.log").open("w") as log:
            daemon = subprocess.Popen(["dockerd", "--host", private["DOCKER_HOST"], "--data-root", str(root / "data"),
                                       "--exec-root", str(root / "exec"), "--pidfile", str(root / "dockerd.pid"),
                                       "--bridge=none", "--iptables=false", "--ip6tables=false", "--storage-driver=vfs"],
                                      env=private, stdout=log, stderr=log, start_new_session=True)
            try:
                deadline = time.monotonic() + 30
                while subprocess.run(["docker", "info"], env=private, capture_output=True).returncode:
                    assert daemon.poll() is None and time.monotonic() < deadline, (root / "dockerd.log").read_text()
                    time.sleep(.2)
                run(["docker", "load", "-i", archive], private, timeout=600)
                acceptance = Acceptance(args, root, private)
                for key, name in FIXTURES.items():
                    getattr(acceptance, name)()
                    print(f"PASS {key} {name}", flush=True)
            finally:
                if daemon.poll() is None:
                    os.killpg(daemon.pid, signal.SIGTERM)
                    try:
                        daemon.wait(timeout=30)
                    except subprocess.TimeoutExpired:
                        os.killpg(daemon.pid, signal.SIGKILL)
                        daemon.wait()
    return 0


if __name__ == "__main__":
    sys.exit(main())
