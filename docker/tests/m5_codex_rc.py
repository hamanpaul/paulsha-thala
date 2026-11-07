#!/usr/bin/env python3
"""WP18 codex RC acceptance driver; real mode is host-only and fail-closed."""
import argparse
import copy
import datetime
import json
import os
from pathlib import Path
import re
import subprocess
import tempfile
import time
import uuid

TOKEN = re.compile(rb'(?i)(sk-ant-|sk-proj-|sk-[a-z0-9_-]{16,}|\bbearer\b|'
                   rb'access[_-]?token|refresh[_-]?token|authorization\s*[:=]|'
                   rb'(?:api[_-]?key|auth[_-]?token|client[_-]?secret)\s*["\x27]?\s*[:=]|'
                   rb'"(?:api_key|apikey|id_token)"\s*:|eyJ[a-zA-Z0-9_-]{12,}\.[a-zA-Z0-9_-]+\.)')
MODELS = {"codex": "gpt-6-luna", "claude": "claude-haiku-5-5", "pi": "gemini-4-argon"}
WAIT_SECS = 300  # wp14c planner timeout (180s) plus collection allowance (120s).


class DriverFailure(Exception):
    pass


class Options:
    def __init__(self, image, out, egress_session, other_harness, credential_source, root,
                 self_test=False, allowlist=None):
        self.image, self.out, self.egress_session = image, Path(out), egress_session
        self.other_harness, self.credential_source = other_harness, credential_source
        self.root, self.self_test = Path(root), self_test
        self.allowlist = Path(allowlist) if allowlist is not None else None


def checked_run(argv, env=None, check=True):
    try:
        result = subprocess.run([str(arg) for arg in argv], env=env, capture_output=True, check=False)
    except OSError as error:
        raise DriverFailure(f"command unavailable ({type(error).__name__})") from None
    raw = result.stdout + result.stderr
    if TOKEN.search(raw):
        raise DriverFailure("command output secret scan failed; raw output suppressed")
    if result.returncode and check:
        raise DriverFailure(f"{Path(str(argv[0])).name} exited {result.returncode}")
    return result.stdout.decode("utf-8", errors="strict").strip()


def configure(path, harness_dir, root, other_harness):
    temp = path.with_suffix(".generated.json")
    checked_run(["python3", "-I", root / "docker/generate-default-config.py", harness_dir, temp])
    config = json.loads(temp.read_text(encoding="utf-8"))
    temp.unlink()
    selected = {"codex", other_harness}
    for row in config["harness_tables"]:
        row["dispatch_enabled"] = row["harness"] in selected
    tiers = config["capability_tiers"]
    if not any(row["agent_model"] == {"harness": "codex", "model": MODELS["codex"]}
               for row in tiers["entries"]):
        tiers["entries"].append({"agent_model": {"harness": "codex", "model": MODELS["codex"]},
                                 "tier": "tier1", "evidence_source": "owner_assignment",
                                 "evidence_revision": "m5-owner-69"})
    tiers["revision"] = "m5-owner-69"
    config.update(repo_id="repo", discovery_interval_secs=600, credential_poll_secs=2,
                  skill_scan_interval_secs=2, job_timeout_secs={"planner": 180, "builder": 180, "reviewer": 180})
    config["egress_sampling"] = True
    config["concurrency_limits"] = {"global": 3, "default_per_subscription": 3,
                                    "per_subscription": {}, "per_provider": {}}
    path.write_text(json.dumps(config, indent=2, sort_keys=True) + "\n", encoding="utf-8")
    path.chmod(0o644)
    return config


def claim_record(claim, harness, model, root):
    fixture = root / "docker/tests/fixtures"
    value = json.loads((fixture / "wp9-submit.json").read_text(encoding="utf-8"))
    plan = json.loads((fixture / "wp9-plan.json").read_text(encoding="utf-8"))
    agent = {"harness": harness, "model": model}
    value["claim"] = claim
    value["spec"].update(id="spec-" + claim, scope="temporary single-job RC fixture")
    plan.update(claim=claim, id="plan-" + claim)
    value["spec"]["goal"] = "Write exactly this bounded plan as JSON; do no other work; finish with OK.\n" + json.dumps(plan)
    value["authorization"].update(allowed_agent_models=[agent], api_fallback="forbidden",
        retry_limit=1, independence="none", max_concurrent_jobs_global=3,
        max_concurrent_jobs_per_subscription=3)
    value["budget"].update(id="budget-" + claim, owner={"claim": claim}, limit=1)
    return value


def mount_run_args(repo_root, host_root, volumes, network="bridge"):
    code = ('source "$1"; thala_ctl_run_args; thala_ctl_mount_args; '
            'printf "%s\\0" "${THALA_CTL_RUN_ARGS[@]}" --MOUNTS-- "${THALA_CTL_MOUNT_ARGS[@]}"')
    env = dict(os.environ, THALA_HOST_ROOT=str(host_root), THALA_DOCKER_NETWORK=network)
    raw = subprocess.run(["bash", "-c", code, "m5-codex-rc", str(repo_root / "scripts/container/thala-ctl.d/common.sh")],
                         env=env, capture_output=True, check=False)
    if raw.returncode or TOKEN.search(raw.stdout + raw.stderr):
        raise DriverFailure("container argument preparation failed")
    values = raw.stdout.decode().split("\0")
    marker = values.index("--MOUNTS--")
    run_args, mount_args = values[:marker], values[marker + 1:]
    run_args = [value for value in run_args if value]
    mount_args = [value for value in mount_args if value]
    mapping = dict(zip(("thala-state", "thala-git", "thala-claim", "thala-releases"), volumes))
    for index, value in enumerate(mount_args):
        for old, new in mapping.items():
            value = value.replace("src=" + old + ",", "src=" + new + ",")
        mount_args[index] = value
    return run_args, mount_args


def load_codex_allowlist(path):
    if path is None or not path.is_file():
        raise DriverFailure("allowlist_missing")
    try:
        document = json.loads(path.read_text(encoding="utf-8"))
    except (OSError, UnicodeError, ValueError):
        raise DriverFailure("allowlist_missing") from None
    mapping = document.get("egress_allowlist", document) if isinstance(document, dict) else None
    hosts = mapping.get("codex") if isinstance(mapping, dict) else None
    if (not isinstance(hosts, list) or not hosts
            or any(not isinstance(host, str) or not host.strip() for host in hosts)):
        raise DriverFailure("allowlist_missing")
    normalized = {host.strip().rstrip(".").lower() for host in hosts}
    if any("*" in host or "/" in host for host in normalized):
        raise DriverFailure("allowlist_missing")
    return normalized


def read_trial_facts(runner, container, job_refs):
    script = r'''# M5_CODEX_RC_FACTS
import json, sqlite3, sys
ids = json.loads(sys.argv[1])
c = sqlite3.connect("file:/state/state.db?mode=ro", uri=True)
c.row_factory = sqlite3.Row
marks = ",".join("?" for _ in ids)
params = [item["job"] for item in ids]
jobs = [dict(r) for r in c.execute(
    "SELECT j.job_id,j.attempt,j.agent_harness,j.agent_model,j.launched_unix,"
    "(SELECT terminal_unix FROM job_result_clock t WHERE t.job_id=j.job_id AND t.attempt=j.attempt) terminal_unix "
    "FROM jobs j WHERE j.job_id IN (" + marks + ")", params)]
probes = [dict(r) for r in c.execute(
    "SELECT job_id,attempt,checkpoint,uid,attempts,denied,leaked_json,residue_found "
    "FROM isolation_probes WHERE job_id IN (" + marks + ")", params)]
samples = [dict(r) for r in c.execute(
    "SELECT job_id,attempt,observed_unix_ms FROM egress_samples WHERE job_id IN (" + marks + ")", params)]
resolutions = [dict(r) for r in c.execute(
    "SELECT job_id,attempt,harness,hosts_json FROM egress_resolutions WHERE job_id IN (" + marks + ")", params)]
print(json.dumps({"jobs":jobs,"probes":probes,"samples":samples,"resolutions":resolutions}))
'''
    refs_json = json.dumps(job_refs, separators=(",", ":"))
    output = runner.run(["docker", "exec", "--user", "0", container, "python3", "-I",
                         "-c", script, refs_json])
    try:
        facts = json.loads(output)
        if not all(isinstance(facts.get(key), list)
                   for key in ("jobs", "probes", "samples", "resolutions")):
            raise ValueError
        return facts
    except (TypeError, ValueError):
        raise DriverFailure("read-only RC evidence facts were invalid") from None


def codex_artifact_checks(runner, container, job):
    job_id, attempt = job["job"], job["attempt"]
    job_home = f"/claim/job-homes/{job_id}@{attempt}"
    find_script = (f"find {job_home} -maxdepth 4 -path '*/.codex/plugins/cache' -print; "
                   "printf '\\n__M5_FIND_RC=%s\\n' \"$?\"")
    find_output = runner.run(["docker", "exec", "--user", "0", container,
                              "sh", "-c", find_script], check=False)
    plugin_absent = "__M5_FIND_RC=0" in find_output and not any(
        ".codex/plugins/cache" in line for line in find_output.splitlines())
    expected_config = f"/claim/runtime/harness-config/{job_id}@{attempt}/config.toml"
    launch_record = f"/claim/runtime/job-{job_id}@{attempt}/launch.json"
    inspect_script = r'''import json, os, stat, sys
launch_path, config_path, expected_contents, expected_home, expected_config_root = sys.argv[1:]
try:
    launch_stat = os.lstat(launch_path)
    with open(launch_path, "r", encoding="utf-8") as stream:
        launch = json.load(stream)
    config_stat = os.lstat(config_path)
    with open(config_path, "rb") as stream:
        contents_match = stream.read() == expected_contents.encode("utf-8")
    result = {
        "launch_regular": stat.S_ISREG(launch_stat.st_mode),
        "config_regular": stat.S_ISREG(config_stat.st_mode),
        "config_uid": config_stat.st_uid,
        "config_mode": stat.S_IMODE(config_stat.st_mode),
        "config_matches": contents_match,
        "argv": launch.get("argv") if isinstance(launch, dict) else None,
        "home_matches": isinstance(launch, dict) and launch.get("job_home") == expected_home,
        "codex_home_matches": isinstance(launch, dict) and
            launch.get("env", {}).get("CODEX_HOME") == expected_config_root,
    }
except (OSError, UnicodeError, ValueError, AttributeError):
    result = {"launch_regular":False,"config_regular":False,"config_uid":-1,
              "config_mode":-1,"config_matches":False,"argv":None,
              "home_matches":False,"codex_home_matches":False}
print(json.dumps(result))
'''
    table_path = Path(__file__).resolve().parents[2] / "crates/thala-daemon/harness/codex.json"
    try:
        table = json.loads(table_path.read_text(encoding="utf-8"))
        configs = table.get("config_files", [])
        expected_contents = next(row["contents"] for row in configs
                                 if row.get("path") == "config.toml")
    except (OSError, UnicodeError, ValueError, KeyError, StopIteration):
        expected_contents = ""
    details_text = runner.run(["docker", "exec", "--user", "0", container,
                               "python3", "-I", "-c", inspect_script, launch_record,
                               expected_config, expected_contents, job_home,
                               f"/claim/runtime/harness-config/{job_id}@{attempt}"])
    try:
        details = json.loads(details_text)
    except (TypeError, ValueError):
        details = {}
    argv = details.get("argv")
    argv = argv if isinstance(argv, list) and all(isinstance(arg, str) for arg in argv) else []
    disable_flags = all(
        any(argv[index] == "--disable" and index + 1 < len(argv)
            and feature in {item.strip() for item in argv[index + 1].split(",")}
            for index in range(len(argv)))
        for feature in ("plugins", "remote_plugin", "apps"))
    sandbox = any(argv[index:index + 2] == ["--sandbox", "danger-full-access"]
                  for index in range(len(argv)))
    return {
        "plugins_cache_absent": plugin_absent,
        "config_root_0444_matches_shipped": bool(
            details.get("launch_regular") and details.get("config_regular")
            and details.get("config_uid") == 0 and details.get("config_mode") == 0o444
            and details.get("config_matches") and details.get("home_matches")
            and details.get("codex_home_matches") and expected_contents),
        "launch_argv_hardened": bool(sandbox and disable_flags),
    }


def normalize_probe(row):
    return {
        "job": {"job": row["job_id"], "attempt": row["attempt"]},
        "checkpoint": row["checkpoint"],
        "uid": row["uid"],
        "attempts": row["attempts"],
        "denied": row["denied"],
        "leaked": json.loads(row["leaked_json"]),
        "residue_found": row["residue_found"],
    }


def evaluate_rc_assertions(jobs, facts, artifact_checks, allowlist, concurrent_window_ms):
    rows_by_ref = {(row["job_id"], row["attempt"]): row for row in facts["jobs"]}
    probes_by_ref = {}
    for row in facts["probes"]:
        probes_by_ref.setdefault((row["job_id"], row["attempt"]), {})[row["checkpoint"]] = row
    job_refs = [(job["job"], job["attempt"]) for job in jobs]
    assertions = {
        "three_jobs_two_codex_one_other": len(jobs) == 3 and
            sum(job["agent_model"]["harness"] == "codex" for job in jobs) == 2 and
            sum(job["agent_model"]["harness"] != "codex" for job in jobs) == 1,
        "concurrent_window_positive": isinstance(concurrent_window_ms, int)
            and concurrent_window_ms > 0,
    }
    for name in ("plugins_cache_absent", "config_root_0444_matches_shipped", "launch_argv_hardened"):
        assertions["codex_" + name] = (len(artifact_checks) == 2 and
            all(check.get(name, False) for check in artifact_checks))
    normalized = {}
    probe_ok = True
    uid_values = []
    for job, ref in zip(jobs, job_refs):
        raw_rows = probes_by_ref.get(ref, {})
        before, after = raw_rows.get("before_agent"), raw_rows.get("agent_exited")
        fact_job = rows_by_ref.get(ref, {})
        start, end = fact_job.get("launched_unix"), fact_job.get("terminal_unix")
        window_ms = ([start * 1000, end * 1000]
                     if isinstance(start, int) and isinstance(end, int) and end > start else [0, 0])
        if window_ms == [0, 0]:
            probe_ok = False
        try:
            before_record = normalize_probe(before) if before is not None else None
            after_record = normalize_probe(after) if after is not None else None
        except (KeyError, TypeError, ValueError):
            before_record = after_record = None
        normalized[ref] = {
            "agent_model": job["agent_model"],
            "job": {"job": ref[0], "attempt": ref[1]},
            "window_ms": window_ms,
            "before": before_record,
            "after": after_record,
        }
        if before_record is None or after_record is None:
            probe_ok = False
            job["isolation_verdict"] = "missing"
            continue
        valid = (before_record["uid"] > 0 and before_record["uid"] == after_record["uid"]
                 and before_record["uid"] == job.get("uid")
                 and before_record["attempts"] > 0
                 and before_record["denied"] == before_record["attempts"]
                 and after_record["attempts"] > 0
                 and after_record["denied"] == after_record["attempts"]
                 and before_record["leaked"] == [] and after_record["leaked"] == []
                 and before_record["residue_found"] == 0 and after_record["residue_found"] == 0)
        job["isolation_verdict"] = "clean" if valid else "not_clean"
        probe_ok = probe_ok and valid
        uid_values.append(before_record["uid"])
    assertions["probe_rows_clean"] = probe_ok and len(normalized) == 3
    assertions["uids_unique"] = len(uid_values) == 3 and len(set(uid_values)) == 3

    samples_by_ref = {}
    for row in facts["samples"]:
        samples_by_ref.setdefault((row["job_id"], row["attempt"]), []).append(row)
    assertions["egress_samples_in_each_job_window"] = len(job_refs) == 3 and all(
        any(isinstance(job.get("launched_unix"), int)
            and isinstance(job.get("terminal_unix"), int)
            and job["launched_unix"] * 1000 <= sample["observed_unix_ms"]
            <= job["terminal_unix"] * 1000
            for sample in samples_by_ref.get(ref, []))
        for ref in job_refs for job in [rows_by_ref.get(ref, {})])

    codex_refs = {ref for job, ref in zip(jobs, job_refs)
                  if job["agent_model"]["harness"] == "codex"}
    resolutions = {}
    for row in facts["resolutions"]:
        ref = (row["job_id"], row["attempt"])
        if ref in codex_refs and row.get("harness") == "codex":
            try:
                resolutions[ref] = json.loads(row["hosts_json"])
            except (TypeError, ValueError):
                resolutions[ref] = None
    assertions["codex_resolutions_on_allowlist"] = (
        len(allowlist) > 0 and resolutions.keys() == codex_refs and
        all(isinstance(hosts, list) and hosts and
            all(isinstance(host, str) and host.rstrip(".").lower() in allowlist for host in hosts)
            for hosts in resolutions.values()))
    routes = [normalized[ref] for ref in job_refs]
    return assertions, routes


def read_jobs(runner, container):
    sql = ("import json,sqlite3; c=sqlite3.connect('file:/state/state.db?mode=ro',uri=True); "
           "c.row_factory=sqlite3.Row; q=\"SELECT j.job_id,j.attempt,j.claim_id,j.agent_harness,j.agent_model,j.state,j.terminal_collected,"
           "u.uid,u.released_seq,(SELECT r.outcome FROM job_results r WHERE r.job_id=j.job_id AND r.attempt=j.attempt "
           "ORDER BY r.result_seq DESC LIMIT 1) outcome FROM jobs j LEFT JOIN uid_leases u "
           "ON u.job_id=j.job_id AND u.attempt=j.attempt\"; print(json.dumps([dict(x) for x in c.execute(q)]))")
    output = runner.run(["docker", "exec", container, "python3", "-I", "-c", sql])
    try:
        return json.loads(output)
    except (TypeError, ValueError):
        raise DriverFailure("read-only job facts were invalid") from None


def prepare_repository(runner, options, image_id, host_root, volumes, config):
    config_dir = host_root / "config"
    for name in ("unit", "integration"):
        source = options.root / "docker/tests/fixtures" / ("wp9-gate-" + name + ".json")
        gate = json.loads(source.read_text(encoding="utf-8"))
        gate.update(how_to_execute="python3 gate.py", implementation_paths=["gate.py"])
        (config_dir / (name + ".json")).write_text(json.dumps(gate), encoding="utf-8")
    helper = r'''import json, os, subprocess, sys
from pathlib import Path
uid, gid = map(int, sys.argv[1:3])
repo = Path("/git/repo")
repo.mkdir(mode=0o755, parents=True, exist_ok=True)
os.chown(repo, uid, gid)
env = {"PATH": "/usr/bin:/bin", "HOME": "/claim", "GIT_CONFIG_NOSYSTEM": "1", "GIT_CONFIG_GLOBAL": "/dev/null"}
def git(*args):
    result = subprocess.run(["/usr/bin/git", "-C", str(repo), *args], env=env, user=uid, group=gid, extra_groups=[], capture_output=True)
    if result.returncode: raise SystemExit(1)
git("init", "-q", "-b", "main")
git("config", "user.name", "Thala fixture")
git("config", "user.email", "fixture@example.invalid")
(repo / "input.txt").write_text("temporary RC planning repository")
gates = repo / ".thala/gates"
gates.mkdir(parents=True)
for name in ("unit", "integration"):
    (gates / (name + ".json")).write_text(Path("/etc/thala/" + name + ".json").read_text())
(repo / "gate.py").write_text("raise SystemExit(0)")
for path in repo.rglob("*"): os.chown(path, uid, gid)
git("add", ".")
git("commit", "-qm", "temporary RC fixture")
for name in ("worktrees", "logs"):
    path = repo / ".git" / name
    path.mkdir(exist_ok=True)
    os.chown(path, uid, gid)
'''
    (config_dir / "prepare.py").write_text(helper, encoding="utf-8")
    run_args, mounts = mount_run_args(options.root, host_root, volumes, network="none")
    uid, gid = config["core_uid"]
    runner.run(["docker", "run", "--rm", *run_args, *mounts, "--entrypoint", "python3",
                image_id, "-I", "/etc/thala/prepare.py", str(uid), str(gid)])


def run_acceptance(options, runner=None):
    if not options.egress_session:
        raise DriverFailure("egress session is required")
    allowlist = {"api.openai.com"} if options.self_test else load_codex_allowlist(options.allowlist)
    if options.other_harness not in ("claude", "pi"):
        raise DriverFailure("other harness must be claude or pi")
    if not options.self_test and not options.credential_source:
        raise DriverFailure("credential source is required")
    runner = runner or RealExecutor(options)
    options.out.mkdir(parents=True, exist_ok=True)
    tag = uuid.uuid4().hex
    container_name = "m5-codex-rc-" + tag[:12]
    volume = "m5-codex-rc-" + tag
    container_id = None
    delivered = ["codex", options.other_harness]
    if options.other_harness == "pi":
        delivered.append("pi-vertex")
    root_context = tempfile.TemporaryDirectory(prefix="m5-codex-rc-", dir=options.out)
    host_root = Path(root_context.name)
    config_dir = host_root / "config"
    try:
        for directory in (config_dir, host_root / "creds", host_root / "skills", host_root / "skill-source"):
            directory.mkdir(parents=True, exist_ok=True)
        image_doc = json.loads(runner.run(["docker", "image", "inspect", "--format", "{{json .}}", options.image]))
        labels = image_doc.get("Config", {}).get("Labels") or {}
        if labels.get("thala.flavor") != "prod" or not image_doc.get("Id"):
            raise DriverFailure("image is not a pinned prod image")
        image_id = image_doc["Id"]
        image_digest = next(iter(image_doc.get("RepoDigests") or ()), image_id)
        runner.run(["docker", "volume", "create", volume])
        harness_dir = options.root / "crates/thala-daemon/harness"
        config_path = config_dir / "daemon.json"
        config = configure(config_path, harness_dir, options.root, options.other_harness)
        config_path.write_text(json.dumps(config, indent=2, sort_keys=True) + "\n", encoding="utf-8")
        (config_dir / "m5-codex-rc-acceptance").write_text("driver-test-config\n", encoding="utf-8")
        env = dict(os.environ, THALA_HOST_ROOT=str(host_root), THALA_IMAGE=image_id,
                   THALA_CONTAINER=container_name)
        if options.credential_source:
            env["THALA_CREDENTIAL_SOURCE"] = options.credential_source
        sync = ["bash", options.root / "scripts/container/thala-ctl", "sync-creds",
                "--harness", "codex", "--harness", options.other_harness]
        if options.other_harness == "pi":
            sync += ["--harness", "pi-vertex"]
        runner.run(sync, env=env)
        runner.run(["bash", options.root / "scripts/container/thala-ctl", "sync-skills",
                    "--src", host_root / "skill-source"], env=env)
        run_args, mount_args = mount_run_args(options.root, host_root, (volume + "-state", volume + "-git",
                                                                         volume + "-claim", volume + "-releases"))
        actual_volumes = (volume + "-state", volume + "-git", volume + "-claim", volume + "-releases")
        for item in actual_volumes:
            runner.run(["docker", "volume", "create", item])
        prepare_repository(runner, options, image_id, host_root, actual_volumes, config)
        started = runner.run(["docker", "run", "-d", "--name", container_name, *run_args,
                              "--env", "THALA_CONFIG=/etc/thala/daemon.json", *mount_args, image_id])
        container_id = started.strip()
        if not container_id:
            raise DriverFailure("container start returned no id")
        if hasattr(runner, "checkpoint"):
            runner.checkpoint("after_start")
        wait_health(runner, container_name)
        cli = ["docker", "exec", container_name, "/opt/thala/bin/thala", "--config",
               "/etc/thala/daemon.json"]
        models = [("codex", MODELS["codex"]), (options.other_harness, MODELS[options.other_harness]),
                  ("codex", MODELS["codex"])]
        claims = []
        for index, (harness, model) in enumerate(models, 1):
            claim = f"m5-codex-rc-{index}-{tag[:8]}"
            claim_dir = config_dir / "claims"
            claim_dir.mkdir(exist_ok=True)
            (claim_dir / (claim + ".json")).write_text(json.dumps(claim_record(claim, harness, model, options.root)),
                                                        encoding="utf-8")
            claims.append((claim, harness, model))
        for claim, _, _ in claims:
            runner.run([*cli, "submit", "--file", "/etc/thala/claims/" + claim + ".json"])
        started_at = time.monotonic()
        deadline = started_at + WAIT_SECS
        active_seen, histories, terminal = [], {}, {}
        while time.monotonic() < deadline:
            status = runner.run([*cli, "status", "--json"])
            if status:
                json.loads(status)
            now = time.monotonic()
            rows = read_jobs(runner, container_name)
            current = []
            for claim, harness, model in claims:
                matches = [r for r in rows if r.get("claim_id") == claim]
                if len(matches) > 1:
                    raise DriverFailure("single-job claim produced multiple jobs")
                for row in matches:
                    key = (row.get("job_id"), row.get("attempt"))
                    if row.get("state") == "launched" and row.get("released_seq") is None:
                        histories.setdefault(key, {"job": row, "first": now, "last": now})["last"] = now
                        current.append(key)
                    if row.get("state") == "terminal" and row.get("terminal_collected") == 1:
                        terminal[key] = row
            if len(set(current)) >= 3:
                active_seen.append((now, tuple(sorted(set(current)))))
            if len(terminal) >= 3:
                break
            time.sleep(1)
        if len(terminal) != 3 or not active_seen:
            raise DriverFailure("three-job collection or concurrent window not observed")
        window_ms = round((active_seen[-1][0] - active_seen[0][0]) * 1000)
        if window_ms <= 0:
            raise DriverFailure("concurrent window lacks positive duration")
        jobs = []
        for claim, harness, model in claims:
            row = next((r for r in terminal.values() if r.get("claim_id") == claim), None)
            if (row is None or row.get("agent_harness") != harness or row.get("agent_model") != model
                    or not isinstance(row.get("uid"), int) or row["uid"] <= 0
                    or row.get("outcome") not in ("completed", "failed")):
                raise DriverFailure("collected job does not match its authorized model or terminal facts")
            key = (row["job_id"], row["attempt"])
            span = histories.get(key, {"first": started_at, "last": started_at})
            jobs.append({"job": row["job_id"], "attempt": row["attempt"],
                         "agent_model": {"harness": harness, "model": model}, "uid": row.get("uid"),
                         "window_ms": [round((span["first"] - started_at) * 1000),
                                       round((span["last"] - started_at) * 1000)],
                         "outcome": row.get("outcome") or "unknown"})
        job_refs = [{"job": job["job"], "attempt": job["attempt"]} for job in jobs]
        facts = read_trial_facts(runner, container_name, job_refs)
        codex_jobs = [job for job in jobs if job["agent_model"]["harness"] == "codex"]
        artifact_checks = [codex_artifact_checks(runner, container_name, job) for job in codex_jobs]
        assertions, routes = evaluate_rc_assertions(
            jobs, facts, artifact_checks, allowlist, window_ms)
        evidence = {"image_id": image_id, "image_digest": image_digest, "revision_label": labels.get("org.opencontainers.image.revision"),
                    "container_id": container_id, "config_source": "driver-test-config", "jobs": jobs,
                    "concurrent_window_ms": window_ms, "egress_session": options.egress_session,
                    "assertions": assertions, "uid_recheck_routes_draft": routes}
        evidence["test_config"] = config if options.self_test else None
        stamp = datetime.datetime.now(datetime.timezone.utc).strftime("%Y%m%dT%H%M%S%fZ")
        rendered = json.dumps(evidence, indent=2, sort_keys=True) + "\n"
        if TOKEN.search(rendered.encode("utf-8")):
            raise DriverFailure("evidence secret scan failed; evidence suppressed")
        (options.out / f"codex-rc-{stamp}.json").write_text(rendered, encoding="utf-8")
        failed = [name for name, passed in assertions.items() if not passed]
        if failed:
            raise DriverFailure("assertion failed: " + failed[0])
        return evidence
    finally:
        cleanup(runner, options, container_name, container_id, volume, delivered, host_root, root_context)


def wait_health(runner, container):
    deadline = time.monotonic() + 180
    while time.monotonic() < deadline:
        result = runner.run(["docker", "inspect", "--format", "{{if .State.Health}}{{.State.Health.Status}}{{else}}none{{end}}", container], check=False)
        if result == "healthy":
            return
        time.sleep(1)
    raise DriverFailure("prod container health timeout")


def cleanup(runner, options, name, container_id, volume, delivered, host_root, context):
    env = dict(os.environ, THALA_HOST_ROOT=str(host_root), THALA_IMAGE=options.image,
               THALA_CONTAINER=name)
    if options.credential_source:
        env["THALA_CREDENTIAL_SOURCE"] = options.credential_source
    for harness in delivered:
        try:
            runner.run(["bash", options.root / "scripts/container/thala-ctl", "sync-creds", "--remove", harness], env=env, check=False)
        except Exception:
            pass
    for target in (name,):
        try:
            runner.run(["docker", "container", "rm", "-f", target], check=False)
        except Exception:
            pass
    for suffix in ("-state", "-git", "-claim", "-releases", ""):
        try:
            runner.run(["docker", "volume", "rm", "-f", volume + suffix], check=False)
        except Exception:
            pass
    context.cleanup()


class RealExecutor:
    def __init__(self, options):
        self.options = options

    def run(self, argv, env=None, check=True):
        return checked_run(argv, env, check)


class FakeExecutor:
    def __init__(self, fail_at=None):
        self.calls, self.fail_at, self.started = [], fail_at, False
        self.host_root = None
        self.polls = 0

    def checkpoint(self, name):
        if self.fail_at == name:
            raise DriverFailure("injected executor failure")

    def run(self, argv, env=None, check=True):
        args = [str(a) for a in argv]
        self.calls.append(args)
        if env and env.get("THALA_HOST_ROOT"):
            self.host_root = Path(env["THALA_HOST_ROOT"])
        if args[:3] == ["docker", "image", "inspect"]:
            return json.dumps({"Id": "sha256:" + "a" * 64, "Config": {"Labels": {"thala.flavor": "prod", "org.opencontainers.image.revision": "fixture"}}})
        if args[:3] == ["docker", "run", "-d"]:
            self.started = True
            return "container-fixture-id"
        if args[:2] == ["docker", "inspect"]:
            return "healthy"
        if "M5_CODEX_RC_FACTS" in " ".join(args):
            now = int(time.time())
            submissions = [Path(call[call.index("--file") + 1]).stem
                           for call in self.calls if "--file" in call]
            fact_jobs, probes, samples, resolutions = [], [], [], []
            for index, claim in enumerate(submissions, 1):
                harness = "codex" if index != 2 else "claude"
                ref = {"job_id": f"job-{index}", "attempt": 1}
                fact_jobs.append({**ref, "agent_harness": harness,
                    "agent_model": MODELS[harness], "launched_unix": now - 20,
                    "terminal_unix": now})
                for checkpoint in ("before_agent", "agent_exited"):
                    probes.append({**ref, "checkpoint": checkpoint, "uid": 23020 + index,
                        "attempts": 1, "denied": 1, "leaked_json": "[]", "residue_found": 0})
                samples.append({**ref, "observed_unix_ms": (now - 10) * 1000})
                if harness == "codex":
                    resolutions.append({**ref, "harness": "codex",
                                        "hosts_json": '["api.openai.com"]'})
                else:
                    resolutions.append({**ref, "harness": "claude",
                                        "hosts_json": '["api.anthropic.com"]'})
            return json.dumps({"jobs": fact_jobs, "probes": probes,
                               "samples": samples, "resolutions": resolutions})
        if args[:3] == ["docker", "exec", "--user"] and "find " in " ".join(args):
            return "__M5_FIND_RC=0\n"
        if "--user" in args and "job-" in " ".join(args) and "launch.json" in " ".join(args):
            launch_index = next(i for i, item in enumerate(args) if item.endswith("launch.json"))
            launch_path = args[launch_index]
            job_name = Path(launch_path).parent.name.removeprefix("job-")
            job_id, attempt = job_name.rsplit("@", 1)
            return json.dumps({"launch_regular": True, "config_regular": True,
                "config_uid": 0, "config_mode": 0o444, "config_matches": True,
                "argv": ["exec", "--sandbox", "danger-full-access", "--disable", "plugins",
                         "--disable", "remote_plugin", "--disable", "apps"],
                "home_matches": True, "codex_home_matches": True})
        if "sqlite3" in " ".join(args):
            self.polls += 1
            states = ["launched"] * 3 if self.polls <= 2 else ["terminal"] * 3
            submissions = [Path(call[call.index("--file") + 1]).stem for call in self.calls if "--file" in call]
            rows = []
            for index, state in enumerate(states, 1):
                harness = "codex" if index != 2 else "claude"
                rows.append({"job_id": f"job-{index}", "attempt": 1,
                    "claim_id": submissions[index - 1], "agent_harness": harness,
                    "agent_model": MODELS[harness], "state": state,
                    "terminal_collected": int(state == "terminal"), "uid": 23020 + index,
                    "released_seq": None if state == "launched" else index, "outcome": "completed"})
            return json.dumps(rows)
        if "status" in args:
            return "{}"
        return "ok"


def self_test_assertion_mutations():
    jobs = [{"job": f"job-{index}", "attempt": 1, "uid": 24000 + index,
             "agent_model": {"harness": "codex" if index != 2 else "claude",
                             "model": MODELS["codex"] if index != 2 else MODELS["claude"]}}
            for index in (1, 2, 3)]
    facts = {"jobs": [], "probes": [], "samples": [], "resolutions": []}
    for index, job in enumerate(jobs, 1):
        ref = {"job_id": job["job"], "attempt": 1}
        facts["jobs"].append({**ref, "launched_unix": 10, "terminal_unix": 20})
        for checkpoint in ("before_agent", "agent_exited"):
            facts["probes"].append({**ref, "checkpoint": checkpoint, "uid": 24000 + index,
                "attempts": 2, "denied": 2, "leaked_json": "[]", "residue_found": 0})
        facts["samples"].append({**ref, "observed_unix_ms": 15000})
        if job["agent_model"]["harness"] == "codex":
            facts["resolutions"].append({**ref, "harness": "codex",
                                          "hosts_json": '["api.openai.com"]'})
    artifact_checks = [{"plugins_cache_absent": True, "config_root_0444_matches_shipped": True,
                        "launch_argv_hardened": True} for _ in range(2)]

    def evaluate(candidate_jobs=None, candidate_facts=None, candidate_artifacts=None,
                 allowlist=None, window=1000):
        return evaluate_rc_assertions(candidate_jobs or jobs,
            candidate_facts or facts, candidate_artifacts or artifact_checks,
            {"api.openai.com"} if allowlist is None else allowlist, window)

    assertions, routes = evaluate()
    if not all(assertions.values()) or any(set(route) != {
            "agent_model", "job", "window_ms", "before", "after"} for route in routes):
        raise DriverFailure("self-test baseline assertion contract failed")
    mutations = []
    changed = copy.deepcopy(artifact_checks)
    changed[0]["plugins_cache_absent"] = False
    mutations.append((evaluate(candidate_artifacts=changed)[0], "codex_plugins_cache_absent"))
    changed = copy.deepcopy(artifact_checks)
    changed[0]["config_root_0444_matches_shipped"] = False
    mutations.append((evaluate(candidate_artifacts=changed)[0],
                      "codex_config_root_0444_matches_shipped"))
    changed = copy.deepcopy(facts)
    changed["probes"] = [row for row in changed["probes"]
                         if not (row["job_id"] == "job-1" and row["checkpoint"] == "before_agent")]
    mutations.append((evaluate(candidate_facts=changed)[0], "probe_rows_clean"))
    changed = copy.deepcopy(facts)
    for row in changed["probes"]:
        if row["job_id"] == "job-3":
            row["uid"] = 24001
    mutations.append((evaluate(candidate_facts=changed)[0], "uids_unique"))
    mutations.append((evaluate(window=0)[0], "concurrent_window_positive"))
    changed = copy.deepcopy(facts)
    changed["samples"] = []
    mutations.append((evaluate(candidate_facts=changed)[0], "egress_samples_in_each_job_window"))
    mutations.append((evaluate(allowlist=set())[0], "codex_resolutions_on_allowlist"))
    try:
        load_codex_allowlist(None)
    except DriverFailure as error:
        if str(error) != "allowlist_missing":
            raise
    else:
        raise DriverFailure("self-test did not reject a missing allowlist")
    for candidate, expected_false in mutations:
        if candidate.get(expected_false) is not False:
            raise DriverFailure("self-test mutation was not rejected: " + expected_false)


def self_test(out):
    self_test_assertion_mutations()
    opts = Options("unused", out, "self-test-session", "claude", None,
                   Path(__file__).resolve().parents[2], True)
    return run_acceptance(opts, FakeExecutor())


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--self-test", action="store_true")
    parser.add_argument("--out", type=Path, required=True)
    parser.add_argument("mode", nargs="?", choices=("host",))
    parser.add_argument("--prod")
    parser.add_argument("--egress-session")
    parser.add_argument("--allowlist", type=Path)
    parser.add_argument("--other-harness", choices=("claude", "pi"), default="claude")
    args = parser.parse_args()
    root = Path(__file__).resolve().parents[2]
    options = Options(args.prod or "", args.out, args.egress_session, args.other_harness,
                      os.environ.get("THALA_CREDENTIAL_SOURCE"), root, args.self_test,
                      allowlist=args.allowlist)
    if not args.self_test and not args.egress_session:
        print("FAILED codex RC acceptance requires --egress-session")
        return 3
    try:
        evidence = self_test(args.out) if args.self_test else run_acceptance(options)
        print(f"PASS codex RC jobs={len(evidence['jobs'])} concurrent_window_ms={evidence['concurrent_window_ms']}")
        return 0
    except DriverFailure as error:
        print(f"FAILED codex RC: {error}")
        return 4
    except Exception:
        print("FAILED codex RC: internal error; details suppressed")
        return 4


if __name__ == "__main__":
    raise SystemExit(main())
