#!/usr/bin/env python3
"""F-T0-3 a..h: real CLI over independent T0 DB/Git snapshots (R23).

Only d performs direct SQL, deliberately bypassing the store's witness bump.
No report JSON is edited, no RC result is manufactured, and no daemon runs on
case snapshots. The live baseline uses Runtime + RuntimeAdapter + T0-06 evidence.
"""
from __future__ import annotations

import argparse
from collections import Counter
from datetime import datetime, timezone
import hashlib
import json
import os
from pathlib import Path
import re
import shutil
import sqlite3
import subprocess
import sys
import tarfile
import time
import traceback

HERE = Path(__file__).resolve().parent
FINAL_FILES = frozenset({"report.json", "report.md", "follow-up-issues.json", "manifest.json"})
SOURCE = "t0-simulated-blocker-counterexamples-not-t1-t2"
EXPECTED = {"a": {"a", "g"}, "b": {"b"}, "c": {"c"}, "d": {"d"},
            "e": {"e"}, "f": {"f", "l"}, "g": {"a", "g"}, "h": {"h"}}


class BlockerError(RuntimeError):
    pass


def save(path: Path, value: object) -> None:
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_text(json.dumps(value, ensure_ascii=False, sort_keys=True, indent=2) + "\n")


def read(path: Path):
    return json.loads(path.read_text())


def letters(lines: list[str]) -> set[str]:
    return {line[1] for line in lines}


def parse_refusal(result: subprocess.CompletedProcess) -> list[str]:
    text = result.stdout + "\n" + result.stderr
    if result.returncode != 3 or "REFUSED" not in text:
        raise BlockerError(f"not a formal REFUSED/3 response: {result.returncode}: {text}")
    lines = [line.strip() for line in text.splitlines() if re.match(r"^\([a-v]\) ", line.strip())]
    if not lines or len(lines) != len(set(lines)):
        raise BlockerError("missing or duplicate blocker messages")
    return lines


def no_final_files(out: Path) -> None:
    present = sorted(name for name in FINAL_FILES if os.path.lexists(out / name))
    if present:
        raise BlockerError("final artifacts unexpectedly exist: " + ",".join(present))


def compare_case(target: str, baseline: list[str], actual: list[str],
                 expected_messages: list[str], out: Path) -> dict:
    """Require exact letter delta AND exact message multiset; reject removed baseline messages."""
    no_final_files(out)
    expected = EXPECTED[target]
    if expected & letters(baseline):
        raise BlockerError("baseline already contains a target or necessary companion")
    if letters(actual) - letters(baseline) != expected:
        raise BlockerError(f"{target}: unexpected blocker delta: {actual}; baseline={baseline}")
    if Counter(actual) != Counter(baseline) + Counter(expected_messages):
        raise BlockerError(f"{target}: blocker message changed, missing or additional: {actual}; "
                           f"expected={baseline + expected_messages}")
    if letters(expected_messages) != expected:
        raise BlockerError("expected messages do not cover the R23 set")
    return {"target": target, "expected": sorted(expected), "messages": expected_messages,
            "baseline_messages": baseline, "actual_messages": actual,
            "final_files_absent": sorted(FINAL_FILES), "passed": True}


def safe_root(path: Path) -> Path:
    if path.is_symlink() or not re.fullmatch(r"thala-m5-t0-[A-Za-z0-9._-]+", path.name):
        raise BlockerError("snapshot root must be a real, explicitly named T0 run directory")
    resolved = path.resolve()
    if resolved != path.absolute() or any(p in resolved.parts for p in ("thala-host", ".thala-cred-src")):
        raise BlockerError("protected or aliased snapshot root")
    return resolved


def sql_read(db: Path, query: str, parameters=()) -> list:
    with sqlite3.connect(db.as_uri() + "?mode=ro", uri=True) as conn:
        return conn.execute(query, parameters).fetchall()


def validate_seed(source: Path) -> dict[str, str]:
    """All writable inputs must resolve inside a standalone snapshot, never through aliases."""
    if source.is_symlink() or not source.is_dir():
        raise BlockerError("seed must be a real directory")
    for relative in ("state.db", "daemon.json", "ops.jsonl", "cohort-claim.json", "original-price.json",
                     "repo/.git", "evidence/.git", "evidence/docs/m5-exit"):
        path = source / relative
        if not path.exists() or path.resolve() != path.absolute():
            raise BlockerError("seed contains missing or aliased input: " + relative)
    for repo in (source / "repo", source / "evidence"):
        if not (repo / ".git").is_dir() or (repo / ".git/objects/info/alternates").exists():
            raise BlockerError("seed requires independent Git repositories")
    out = source / "evidence/docs/m5-exit"
    for path in out.rglob("*"):
        if path.is_symlink():
            raise BlockerError("evidence input may not be a symlink")
    return {str(path.relative_to(source)): hashlib.sha256(path.read_bytes()).hexdigest()
            for path in [source / "state.db", source / "daemon.json", source / "ops.jsonl",
                         *sorted(path for path in out.rglob("*") if path.is_file())]}


class SnapshotCase:
    def __init__(self, root: Path, binary: str):
        self.root = root
        self.binary = binary
        self.out = root / "evidence/docs/m5-exit"
        self.db = root / "state.db"
        self.config = root / "daemon.json"
        self.env = {"PATH": os.environ.get("PATH", os.defpath), "HOME": str(root / "home"),
                    "THALA_CONFIG": str(self.config), "THALA_TEST_M5_EXIT_DIR": str(self.out),
                    "GIT_CONFIG_NOSYSTEM": "1", "GIT_CONFIG_GLOBAL": "/dev/null",
                    "GIT_AUTHOR_NAME": "T0 simulated owner", "GIT_COMMITTER_NAME": "T0 simulated owner",
                    "GIT_AUTHOR_EMAIL": "t0-owner@example.invalid",
                    "GIT_COMMITTER_EMAIL": "t0-owner@example.invalid"}
        (root / "home").mkdir(exist_ok=True)
        config = read(self.config)
        config["paths"]["state_db"] = str(self.db)
        config["repo_dir"] = str(root / "repo")
        save(self.config, config)

    def command(self, argv: list[str], *, stdin: str | None = None, check=True):
        result = subprocess.run(argv, input=stdin, env=self.env, cwd=self.root,
                                text=True, capture_output=True, timeout=180)
        with (self.root / "commands.jsonl").open("a") as log:
            log.write(json.dumps({"argv": argv, "returncode": result.returncode,
                                  "stdout": result.stdout, "stderr": result.stderr}) + "\n")
        if check and result.returncode:
            raise BlockerError(f"command failed: {argv}: {result.stderr}{result.stdout}")
        return result

    def cli(self, *args: str, stdin=None, check=True):
        return self.command([self.binary, *args], stdin=stdin, check=check)

    def finalize(self):
        return self.cli("report", "--finalize", "--out", str(self.out), "--signoffs",
                        str(self.out / "signoffs.json"), "--bypass-audit", "--target-ref", "m5-trial",
                        "--host-egress", str(self.out / "egress"), "--ops-stdin",
                        stdin=(self.root / "ops.jsonl").read_text(), check=False)

    def report(self) -> dict:
        args = ["report", "--cohort", "--format", "json", "--ops-stdin"]
        # For the cost oracle use the baseline's frozen price table, even in case f.
        price = self.root / "original-price.json"
        if price.exists():
            args += ["--price-table", str(price)]
        return json.loads(self.cli(*args, stdin=(self.root / "ops.jsonl").read_text()).stdout)

    def inject(self, target: str) -> list[str]:
        freeze = read(self.out / "freeze.json")
        if target in {"a", "g"}:
            claim = read(self.root / "cohort-claim.json")
            claim["claim"] = "m5-t0-blocker-open"
            claim["spec"]["id"] = "spec-m5-t0-blocker-open"
            claim["budget"]["id"] = "budget-m5-t0-blocker-open"
            claim["budget"]["owner"]["claim"] = claim["claim"]
            claim["issue"] = "4"
            claim["authorization"]["measurement_freeze"] = freeze["freeze_digest"]
            save(self.root / "open.json", claim)
            self.cli("submit", "--file", str(self.root / "open.json"))
            return ["(a) open_items=1", "(g) regression_unobserved=1"]
        if target == "b":
            # A legitimate new authorization version changes current membership; no SQL write.
            report = self.report()
            claim_id = report["items"][-1]["claims"][0]
            rows = sql_read(self.db, "SELECT version, content_json FROM authorization "
                            "WHERE claim_id=? ORDER BY version DESC LIMIT 1", (claim_id,))
            version, value = rows[0]
            authorization = json.loads(value)
            authorization.update(version=version + 1, measurement_freeze=None)
            save(self.root / "authorization.json", authorization)
            self.cli("submit", "--revise-authorization", claim_id,
                     "--file", str(self.root / "authorization.json"))
            return ["(b) closed_items=2 < 3"]
        if target == "c":
            ops = self.root / "ops.jsonl"
            lines = [json.loads(line) for line in ops.read_text().splitlines()]
            # A simulated event inside the actual active-claim window, with a valid hash chain.
            claim_id = self.report()["items"][0]["claims"][0]
            at = sql_read(self.db, "SELECT submitted_unix FROM claim_clock WHERE claim_id=?",
                          (claim_id,))[0][0] * 1000
            op_id = f"{at}-90009"
            payload = {"at_unix_ms": at, "claim": None, "command": "t0-unclassified",
                       "declared_purpose": None, "flag_names": [], "mutating": True,
                       "op_id": op_id, "prev_hash": lines[-1]["hash"]}
            canonical = json.dumps(payload, sort_keys=True, separators=(",", ":"), ensure_ascii=True)
            payload["hash"] = hashlib.sha256((payload["prev_hash"] + "\n" + canonical).encode()).hexdigest()
            with ops.open("a") as stream:
                stream.write(json.dumps(payload) + "\n")
            save(self.root / "simulated-op-source.json", {"source": SOURCE, "op_id": op_id})
            self.cli("ops", "receipt", "--op", op_id, "--head", payload["hash"])
            return [f'(c) operator_audit=Unclassified {{ op_ids: ["{op_id}"] }}']
        if target == "d":
            # EXPLICIT NEGATIVE ONLY: ordinary SQLite insert skips the store witness_bump.
            # runtime_instances is append-only, not a mutable-audit table; no trigger is disabled.
            statement = ("INSERT INTO runtime_instances(runtime_instance_id,source,epoch,created_unix,created_seq) "
                         "VALUES ('t0-negative-direct-sql','injected','t0-negative-direct-sql',0,0)")
            with sqlite3.connect(self.db) as conn:
                conn.execute(statement)
            save(self.root / "direct-sql-negative.json", {"source": SOURCE, "negative_only": True,
                                                        "sql": statement, "target_table": "runtime_instances"})
            return ["(d) witness_mismatches=1"]
        if target == "e":
            freeze["base_commit"] = "0" * 40
            save(self.out / "freeze.json", freeze)  # evidence copy only; installed freeze stays immutable
            return ["(e) FreezeDrift"]
        if target == "f":
            # normalized_cost increments once per usage record without a matching price.
            report = self.report()
            members = {claim for item in report["items"] for claim in item["claims"] + item["child_claims"]}
            jobs = set()
            for claim in members:
                jobs.update(sql_read(self.db, "SELECT j.job_id,j.attempt FROM jobs j JOIN job_usage u "
                                     "USING(job_id,attempt) WHERE j.claim_id=?", (claim,)))
            if not jobs:
                raise BlockerError("price counterexample requires actual cohort jobs")
            (self.out / "price-table.json").unlink()
            return [f"(f) unpriced_jobs={len(jobs)}", "(l) price_table_digest"]
        if target == "h":
            signoffs = read(self.out / "signoffs.json")
            issues = read(self.out / "issues.json")
            count = freeze["skip_cap"] + 1
            for issue in issues[-count:]:
                pair = issue["issue"]
                signoff = "so-t0-skip-" + pair["issue"]
                self.cli("trial", "issue", "skip", "--issue", pair["issue"], "--reason-kind", "duplicate",
                         "--evidence", "t0-simulated-duplicate", "--signoff", signoff,
                         "--reason", SOURCE)
                signoffs.append({"signoff_id": signoff, "subject": "issue_skip",
                                 "subject_ref": pair["repo"] + "#" + pair["issue"],
                                 "note": SOURCE, "signed_date": "2026-11-14"})
            save(self.out / "signoffs.json", signoffs)
            self.command(["git", "-C", str(self.root / "evidence"), "add", "docs/m5-exit/signoffs.json"])
            self.command(["git", "-C", str(self.root / "evidence"), "commit", "-m", "T0 fake skip signoffs"])
            return [f"(h) skips={count} > {freeze['skip_cap']}"]
        raise BlockerError("unsupported blocker")


def snapshot_suite(root: Path, binary: str) -> dict:
    root = safe_root(root)
    source = root / "seed"
    executable = Path(shutil.which(binary) or binary).resolve(strict=True)
    result = {"source": SOURCE, "passed": False, "cases": [], "baseline": None,
              "driver_sha256": hashlib.sha256(Path(__file__).read_bytes()).hexdigest(),
              "binary_sha256": hashlib.sha256(executable.read_bytes()).hexdigest()}
    try:
        result["seed_sha256"] = validate_seed(source)
        for name in ("baseline", *EXPECTED):
            dest = root / name
            shutil.copytree(source, dest, symlinks=True)
            case = SnapshotCase(dest, binary)
            no_final_files(case.out)
            if name == "baseline":
                report = case.report()
                if (len(report["items"]) != 3 or any(i["outcome"] == "open" for i in report["items"])
                        or read(case.out / "freeze.json")["regression_window_secs"] != 0):
                    raise BlockerError("baseline must contain three closed items and the R6 zero window")
                finalized = case.finalize()
                if finalized.returncode == 0:
                    from m5_t0_evidence import verify_finalized
                    verify_finalized(case.out)
                    baseline = []
                else:
                    baseline = parse_refusal(finalized)
                    no_final_files(case.out)
                    if baseline != ["(r) last_build_rc_subset_not_passed"]:
                        raise BlockerError(f"baseline has unexpected unresolved blockers: {baseline}")
                result["baseline"] = {"blockers": baseline, "finalized": not baseline}
            else:
                try:
                    messages = case.inject(name)
                    actual = parse_refusal(case.finalize())
                    result["cases"].append(compare_case(name, baseline, actual, messages, case.out))
                except Exception:
                    # Cases share no writable state. Preserve all independent failures for one handoff.
                    result["cases"].append({"target": name, "passed": False,
                                            "error": traceback.format_exc()})
            save(root / "result.json", result)
        if validate_seed(source) != result["seed_sha256"]:
            raise BlockerError("source seed changed during counterexamples")
        result["passed"] = all(case["passed"] for case in result["cases"])
    except Exception:
        result["error"] = traceback.format_exc()
        raise
    finally:
        save(root / "result.json", result)
    return result


def bind_discovered_subscriptions(raw: dict, quotas: list[dict]) -> tuple[dict, list[dict]]:
    """Bind fake external quota values to the run's existing logical account IDs.

    A second same-model subscription would make harvest refuse quota attribution.
    No job results or quota values change; ambiguity remains an explicit failure.
    """
    result = json.loads(json.dumps(raw))
    bindings = []
    for row in result["quotas"]:
        ids = {q["subscription"] for q in quotas if q.get("agent_model") == row["agent_model"]}
        if len(ids) != 1:
            raise BlockerError("J13 quota 必須綁定本 run 唯一已發現的 subscription")
        identity = ids.pop()
        bindings.append({"agent_model": row["agent_model"], "from": row["subscription"], "to": identity})
        row["subscription"] = identity
    return result, bindings


def host_preflight(adapter, *, use_discovered_subscriptions=False) -> None:
    """R3: same fake observations/guarded transport as T0-03; product computes readiness."""
    r = adapter.runtime
    fixture = "/usr/local/libexec/thala-m5-t0-fixture"

    def dex(args, data=None):
        return adapter._docker("exec", "-i", "--user", "thala-core", "-e",
                               "THALA_CONFIG=/etc/thala/daemon.json", r.name, *args, input_bytes=data)

    bundle = r.config_dir / "m5-exit"
    exit_dir = r.run_root / "docs/m5-exit"
    shutil.copytree(bundle, exit_dir)
    temporary = "/tmp/thala-m5-t0-" + r.run_id
    dex(["mkdir", "-p", temporary])
    dex(["cp", "/etc/thala/daemon.json", temporary + "/daemon.json"])
    # J2 discovery has already started. Sample fresh readiness after its first harvest.
    time.sleep(6)
    raw = json.loads(dex([fixture, "material", "--run-root", temporary,
                          "--config", temporary + "/daemon.json"]))
    save(r.run_root / "readiness-raw.json", raw)
    if use_discovered_subscriptions:
        query = """import json,sqlite3
d=sqlite3.connect('file:/state/state.db?mode=ro',uri=True)
print(json.dumps([json.loads(r[0])['quota'] for r in d.execute("SELECT body_json FROM snapshots WHERE kind='quota'")]))
"""
        quotas = json.loads(dex(["python3", "-c", query]))
        raw, bindings = bind_discovered_subscriptions(raw, quotas)
        save(r.run_root / "readiness-subscription-bindings.json", bindings)
        save(r.run_root / "readiness-bound-input.json", raw)
    mount = next(m["Source"] for m in r.inspect()["Mounts"] if m["Destination"] == "/state")
    seeded = json.loads(dex([fixture, "seed-readiness", "--db", "/state/state.db",
                             "--state-mountpoint", mount], json.dumps(raw).encode()))
    save(r.run_root / "readiness-seeded.json", seeded)
    obs = raw["host_observations"]
    for name, sentinel in [("jev/key", "t0-fake-jev-sentinel"),
                           ("pi/vertex-key", "AIza" + "T0FakeVertexSentinelForOfflineOnly000")]:
        path = r.host_root / "creds" / name
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_text(sentinel)
        path.chmod(0o600)
    audit = r.host_root / "audit"
    (audit / "egress").mkdir(parents=True, exist_ok=True)
    save(audit / "disk-guard.json", obs["disk_guard_record"])
    (audit / "egress/none.jsonl").write_text("".join(json.dumps(e) + "\n" for e in obs["egress_events"]))
    save(r.home / "prj_pri/thala-model-eval/v1/p90.json",
         {key: obs[key] for key in ("jobs_per_item_p90", "tokens_per_job_p90")})
    fixtures = HERE / "fixtures/m5-t0"
    gh = read(fixtures / "gh-fixture.json")
    gh["commits"]["m5-trial"] = read(bundle / "freeze.json")["base_commit"]
    save(r.run_root / "gh-fixture.json", gh)
    bin_dir = r.run_root / "preflight-bin"
    bin_dir.mkdir()
    shutil.copyfile(fixtures / "fake_gh.py", bin_dir / "gh")
    (bin_dir / "crontab").write_text('#!/bin/sh\nprintf "%s\\n" "*/5 * * * * THALA_HOST_ROOT=$THALA_HOST_ROOT thala-ctl disk-guard"\n')
    save(r.run_root / "preflight-transport.json", {"guard": str(Path(adapter._guard_dir()) / "docker"),
         "docker": shutil.which(r.docker), "env": r.docker_env, "name": r.name, "image": r.image_ref})
    (bin_dir / "docker").write_text('''#!/usr/bin/env python3
import json,os,pathlib,subprocess,sys
root=pathlib.Path(os.environ['T0_ROOT'])
info=json.loads((root/'preflight-transport.json').read_text()); args=sys.argv[1:]
with (root/'host-docker-calls.jsonl').open('a') as log: log.write(json.dumps(args)+'\\n')
if args[:1]==['exec']:
    if info['name'] not in args: raise SystemExit('foreign container refused')
    if '# WP18_JUDGMENT_HOST_FACTS' in ' '.join(args):
        raw=json.loads((root/'readiness-raw.json').read_text())['host_observations']
        print(json.dumps({k:raw[k] for k in ('judgment_endpoint_strict','judgment_uid_present','judgment_proxy_uid_present','judgment_proxy_running')})); sys.exit(0)
    if 'trial preflight --format json' in ' '.join(args):
        text=sys.stdin.read(); (root/'host-facts.json').write_text(text)
        sys.exit(subprocess.run([info['guard'],*args],input=text,text=True,env=info['env']).returncode)
elif args[:1]==['ps']: print(info['name']); sys.exit(0)
elif args[:2]==['image','inspect'] and args[-1]==info['image']:
    sys.exit(subprocess.run([info['docker'],*args],env=info['env']).returncode)
else: raise SystemExit('unexpected docker operation refused')
sys.exit(subprocess.run([info['guard'],*args],env=info['env']).returncode)
''')
    for path in bin_dir.iterdir():
        path.chmod(0o755)
    env = dict(r.docker_env, **r.temporary_environment(), PATH=str(bin_dir) + ":" + r.docker_env["PATH"],
               THALA_IMAGE=r.image_ref, THALA_HOST_DISK_PATHS=str(r.run_root),
               THALA_TEST_FREE_BYTES=str(obs["disk_available_bytes"]), T0_ROOT=str(r.run_root),
               GH_TOKEN="t0-fake-github-sentinel", THALA_FAKE_GH_SCENARIO="m5-t0:" + r.run_id,
               THALA_FAKE_GH_LOG=str(r.run_root / "gh-calls.jsonl"),
               M5_T0_FAKE_GH_FIXTURE=str(r.run_root / "gh-fixture.json"))
    response = subprocess.run([adapter.thala_ctl, "m5", "preflight"], env=env,
                              cwd=r.run_root, capture_output=True, text=True, timeout=180)
    save(r.run_root / "host-preflight.json", {"returncode": response.returncode,
         "stdout": response.stdout, "stderr": response.stderr, "source": SOURCE})
    if response.returncode:
        raise BlockerError("formal host preflight failed: " + response.stdout + response.stderr)
    cli = json.loads(dex(["thala", "trial", "preflight", "--format", "json"],
                         (r.run_root / "host-facts.json").read_bytes()))
    save(r.run_root / "cli-readiness.json", cli)
    if not cli["ready"] or len(cli["checks"]) != 18 or any(c[1] == "fail" for c in cli["checks"]):
        raise BlockerError("formal CLI preflight is not ready")


def snapshot_root(runtime) -> str:
    return "/claim/m5-t0/thala-m5-t0-" + runtime.run_id + "-blockers"


def prepare_snapshot_root(adapter) -> str:
    """Allocate only this run's directory; never widen the staging parent permissions."""
    root = snapshot_root(adapter.runtime)
    adapter._docker("exec", "--user", "0", adapter.runtime.name, "mkdir", root)
    adapter._docker("exec", "--user", "0", adapter.runtime.name, "chown",
                    "thala-core:thala-core", root)
    return root


def run_snapshot_suite(adapter) -> dict:
    """Keep the suite on the registered claim volume; export even on CLI failure.

    Docker cp does not reliably expose tmpfs contents. Read the archive from the
    running container's mount namespace and keep it before extracting anything.
    """
    runtime = adapter.runtime
    root = snapshot_root(runtime)
    execution_error = None
    try:
        adapter._docker("exec", "--user", "thala-core", runtime.name, "python3",
                        "/claim/m5-t0/m5_t0_blockers_core.py", "--snapshot-suite", root,
                        timeout=900)
    except Exception:
        execution_error = traceback.format_exc()
        (runtime.run_root / "snapshot-execution-error.txt").write_text(execution_error)
    finally:
        data = adapter._docker("exec", "--user", "thala-core", runtime.name,
                               "tar", "-czf", "-", "-C", root, ".", timeout=180)
        archive_path = runtime.run_root / "blockers.tar.gz"
        archive_path.write_bytes(data)
        destination = runtime.run_root / "blockers"
        destination.mkdir()
        with tarfile.open(archive_path, "r:gz") as archive:
            archive.extractall(destination, filter="data")
    result = read(destination / "result.json")
    if execution_error:
        result["execution_error"] = execution_error
        result["passed"] = False
    return result


def live_run(args) -> dict:
    from m5_t0_runtime import Runtime
    from m5_t0_adapter import RuntimeAdapter
    from m5_t0_workload import run_workload
    from m5_t0_evidence import configure_fixture_owner, finalize_evidence

    repo = HERE.parents[1]
    progress = repo / "target/m5-t0-09/progress.md"
    progress.parent.mkdir(parents=True, exist_ok=True)

    def note(message):
        line = datetime.now(timezone.utc).isoformat() + " " + message
        print(line, flush=True)
        with progress.open("a") as stream:
            stream.write("\n- " + line + "\n")

    class PreflightAdapter(RuntimeAdapter):
        def cli(self, *command, **kwargs):
            if command[:3] == ("trial", "freeze", "install"):
                host_preflight(self)
            return super().cli(*command, **kwargs)

    r = Runtime(args.run_id, image=args.image, expected_source_tree=args.source_tree)
    a = PreflightAdapter(r, thala_ctl=repo / "scripts/container/thala-ctl",
                         rehearsal_branch=args.rehearsal_branch)
    result = {"source": SOURCE, "run_id": args.run_id, "passed": False,
              "formal_1800s_acceptance": False, "parallel_window_secs": args.parallel_window_secs}
    created = False
    try:
        note("建立本 run runtime")
        r.create()
        created = True
        result.update(run_root=str(r.run_root), image_id=r.image_id, source_tree=r.source_tree)
        a.install_harness_scenario()
        configure_fixture_owner(a)
        result["setup"] = a.install_fake_freeze(source_tree=r.source_tree,
            stamp=datetime.now(timezone.utc).strftime("%Y%m%dT%H%M%SZ"),
            parallel_window_secs=args.parallel_window_secs)
        note("正式 host/CLI J13 與 J14 通過，開始短窗口 workload")
        workload = run_workload(a, run_id=r.run_id, timeout_s=600,
                                parallel_window_secs=args.parallel_window_secs, smoke=True)
        save(r.run_root / "workload.json", workload)
        note("workload 完成，呼叫 T0-06 finalize_evidence")
        try:
            result["finalize"] = finalize_evidence(a, fixture_binary="/usr/local/libexec/thala-m5-t0-fixture")
        except Exception as error:
            # Only the strict offline baseline oracle below can accept this refusal.
            result["initial_finalize_error"] = str(error)
            if "REFUSED" not in str(error) or "(r) last_build_rc_subset_not_passed" not in str(error):
                raise
        container_root = prepare_snapshot_root(a)
        result["container_snapshot_root"] = container_root
        # Copy the driver into the verified T0 container; no product executable is replaced.
        for filename in ("m5_t0_blockers_core.py", "m5_t0_evidence.py"):
            staged = r.run_root / filename
            shutil.copyfile(HERE / filename, staged)
            a._docker("cp", str(staged), r.name + ":/claim/m5-t0/" + filename)
        staged_claim = r.run_root / "blocker-cohort-claim.json"
        shutil.copyfile(HERE / "fixtures/m5-t0/cohort-claim.json", staged_claim)
        a._docker("cp", str(staged_claim),
                  r.name + ":/claim/m5-t0/blocker-cohort-claim.json")
        ops = r.host_root / "audit/ops.jsonl"
        a._docker("cp", str(ops), r.name + ":/claim/m5-t0/blocker-ops.jsonl")
        a._docker("exec", "--user", "0", r.name, "chown", "thala-core:thala-core",
                  "/claim/m5-t0/blocker-ops.jsonl")
        script = '''import pathlib,shutil,sqlite3,sys
root=pathlib.Path(sys.argv[1]); seed=root/'seed'; seed.mkdir()
with sqlite3.connect('file:/state/state.db?mode=ro',uri=True) as source, sqlite3.connect(seed/'state.db') as dest:
    source.backup(dest)
shutil.copytree('/git/repo',seed/'repo',symlinks=True)
shutil.copytree('/claim/m5-t0/evidence-checkout',seed/'evidence',symlinks=True)
for src,name in [('/etc/thala/daemon.json','daemon.json'),('/claim/m5-t0/blocker-cohort-claim.json','cohort-claim.json'),('/claim/m5-t0/blocker-ops.jsonl','ops.jsonl')]: shutil.copyfile(src,seed/name)
shutil.copyfile(seed/'evidence/docs/m5-exit/price-table.json',seed/'original-price.json')
# A successfully finalized baseline is preserved separately; case inputs have no final artifacts.
for name in ('report.json','report.md','follow-up-issues.json','manifest.json'):
    p=seed/'evidence/docs/m5-exit'/name
    if p.exists():
        (root/'prior-final').mkdir(exist_ok=True); shutil.move(p,root/'prior-final'/name)
'''
        a._docker("exec", "--user", "thala-core", r.name, "python3", "-c", script, container_root)
        note("DB/Git snapshot 已保存；依序執行 baseline 與 a～h 正式 CLI")
        result["suite"] = run_snapshot_suite(a)
        result["passed"] = result["suite"]["passed"]
    except Exception:
        result["error"] = traceback.format_exc()
        note("FAIL：" + result["error"])
    finally:
        # R11：只有本次 create() 成功、取得 run_root 所有權後才保存現場；保存失敗時保留 volume 並判 FAIL。
        result["snapshot_errors"] = r._save_failure_evidence() if created else []
        if result["snapshot_errors"]:
            r.preserve_volumes_on_cleanup = True
        result["cleanup_errors"] = r.cleanup()
        if result["snapshot_errors"] or result["cleanup_errors"] or not created:
            result["passed"] = False
        save(repo / "target/m5-t0-09/acceptance.json", result)
        if created and r.run_root.exists():
            save(r.run_root / "acceptance.json", result)
        note(f"完成：passed={result['passed']}；snapshot={result['snapshot_errors']}；cleanup={result['cleanup_errors']}")
    return result


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--snapshot-suite", type=Path)
    parser.add_argument("--binary", default="thala")
    parser.add_argument("--run-id")
    parser.add_argument("--image", default="thala-ci-test:t0-rehearsal-09")
    parser.add_argument("--source-tree")
    parser.add_argument("--rehearsal-branch", default="wt/m5-core/m5-t0-rehearsal-09")
    parser.add_argument("--parallel-window-secs", type=int, default=120)
    args = parser.parse_args()
    if args.snapshot_suite:
        result = snapshot_suite(args.snapshot_suite, args.binary)
    else:
        if not args.run_id or not args.source_tree or not 1 <= args.parallel_window_secs < 1800:
            parser.error("live smoke requires --run-id, --source-tree and a window in 1..1799")
        result = live_run(args)
    return 0 if result["passed"] else 1


if __name__ == "__main__":
    raise SystemExit(main())
