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
# 與 thala-ctl m5 egress-capture／egress-verdict 相同的 session 形狀。
SESSION = re.compile(r"[a-zA-Z0-9][a-zA-Z0-9._-]{0,127}")
BRIDGE_ADDRESS_FORMAT = '{{with index .NetworkSettings.Networks "bridge"}}{{.IPAddress}}{{end}}'
# 沿用擷取完整性契約（兩條管線存活、stderr 皆空），不經 thala-ctl 主入口的 ops hook。
CAPTURE_COMPLETE = ('source "$1"; source "$2"; '
                    'if thala_ctl_egress_capture_complete "$3" "$4"; '
                    'then printf "__M5_CAPTURE=complete\\n"; '
                    'else printf "__M5_CAPTURE=incomplete\\n"; fi')


class DriverFailure(Exception):
    pass


class Options:
    def __init__(self, image, out, egress_session, other_harness, credential_source, root,
                 self_test=False, allowlist=None, egress_root=None, egress_wait_secs=180,
                 egress_poll_secs=1):
        self.image, self.out, self.egress_session = image, Path(out), egress_session
        self.other_harness, self.credential_source = other_harness, credential_source
        self.root, self.self_test = Path(root), self_test
        self.allowlist = Path(allowlist) if allowlist is not None else None
        # `thala-ctl m5 egress-capture` 的 host root（其下 audit/egress/<session>.jsonl）。
        self.egress_root = Path(egress_root) if egress_root else None
        # 容器起來後等待操作者對它開 capture 的上限與輪詢間隔（秒）。
        self.egress_wait_secs, self.egress_poll_secs = egress_wait_secs, egress_poll_secs


def checked_run(argv, env=None, check=True, input=None):
    try:
        result = subprocess.run([str(arg) for arg in argv], env=env, capture_output=True,
                                check=False, input=input)
    except OSError as error:
        raise DriverFailure(f"command unavailable ({type(error).__name__})") from None
    raw = result.stdout + result.stderr
    if TOKEN.search(raw):
        raise DriverFailure("command output secret scan failed; raw output suppressed")
    if result.returncode and check:
        raise DriverFailure(f"{Path(str(argv[0])).name} exited {result.returncode}")
    return result.stdout.decode("utf-8", errors="strict").strip()


def configure(path, harness_dir, root, other_harness, allowlist):
    load_codex_allowlist(allowlist, other_harness)
    temp = path.with_suffix(".generated.json")
    checked_run(["python3", "-I", root / "docker/generate-default-config.py", harness_dir, temp,
                 "--egress-allowlist", allowlist])
    config = json.loads(temp.read_text(encoding="utf-8"))
    temp.unlink()
    selected = {"codex", other_harness}
    for row in config["harness_tables"]:
        row["dispatch_enabled"] = row["harness"] in selected
    tiers = config["capability_tiers"]
    # codex RC 驗收固定以 luna＝tier1、m5-owner-69 為準；預設 tier 由策略推導，故一律覆寫該條目。
    codex_luna = {"harness": "codex", "model": MODELS["codex"]}
    tiers["entries"] = [row for row in tiers["entries"] if row["agent_model"] != codex_luna]
    tiers["entries"].append({"agent_model": codex_luna, "tier": "tier1",
                             "evidence_source": "owner_assignment",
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


def load_codex_allowlist(path, other_harness=None):
    if path is None or not path.is_file():
        raise DriverFailure("allowlist_missing")
    try:
        document = json.loads(path.read_text(encoding="utf-8"))
    except (OSError, UnicodeError, ValueError):
        raise DriverFailure("allowlist_missing") from None
    mapping = document.get("egress_allowlist", document) if isinstance(document, dict) else None
    hosts = mapping.get("codex") if isinstance(mapping, dict) else None
    other_hosts = mapping.get(other_harness) if isinstance(mapping, dict) and other_harness else []
    if (not isinstance(hosts, list) or not hosts
            or any(not isinstance(host, str) or not host.strip() for host in hosts)
            or not isinstance(other_hosts, list) or not other_hosts
            or any(not isinstance(host, str) or not host.strip() for host in other_hosts)):
        raise DriverFailure("allowlist_missing")
    normalized = {host.strip().rstrip(".").lower() for host in hosts}
    if any("*" in host or "/" in host for host in normalized):
        raise DriverFailure("allowlist_missing")
    return normalized


CODEX_SHIPPED_BIN = "/opt/harness/bin/codex"


def codex_launch_argv_matches_shipped(argv, job_home, config, canonical):
    """比對 launch.json argv：argv[0] 須為容器內 `readlink -f` 之 canonical 絕對路徑
    （daemon 以 canonicalize 存入，不以 basename 判斷），argv[1:] 須等於
    驅動器自己產生之 driver-test-config（容器視圖）codex 列的 launch_argv 展開。"""
    try:
        rows = [row for row in config["harness_tables"] if row.get("harness") == "codex"]
        if len(rows) != 1 or not argv:
            return False
        template = rows[0]["launch_argv"]
        if not isinstance(template, list) or not all(isinstance(arg, str) for arg in template):
            return False
        executable = argv[0]
        if (not isinstance(executable, str) or not executable.startswith("/")
                or not isinstance(canonical, str) or not canonical.startswith("/")
                or executable != canonical):
            return False
        expected = [arg.replace("{model}", MODELS["codex"]).replace("{home}", job_home)
                    for arg in template]
        return argv[1:] == expected
    except (KeyError, TypeError, AttributeError):
        return False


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


def codex_artifact_checks(runner, container, job, config):
    job_id, attempt = job["job"], job["attempt"]
    job_home = f"/claim/job-homes/{job_id}@{attempt}"
    find_script = (f"find {job_home} -maxdepth 4 -path '*/.codex/plugins/cache' -print; "
                   "printf '\\n__M5_FIND_RC=%s\\n' \"$?\"")
    find_output = runner.run(["docker", "exec", "--user", "0", container,
                              "sh", "-c", find_script], check=False)
    plugin_absent = "__M5_FIND_RC=0" in find_output and not any(
        ".codex/plugins/cache" in line for line in find_output.splitlines())
    canonical = runner.run(["docker", "exec", container, "readlink", "-f",
                            CODEX_SHIPPED_BIN], check=False).strip()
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
    return {
        "plugins_cache_absent": plugin_absent,
        "config_root_0444_matches_shipped": bool(
            details.get("launch_regular") and details.get("config_regular")
            and details.get("config_uid") == 0 and details.get("config_mode") == 0o444
            and details.get("config_matches") and details.get("home_matches")
            and details.get("codex_home_matches") and expected_contents),
        "launch_argv_matches_shipped": codex_launch_argv_matches_shipped(argv, job_home, config, canonical),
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
    for name in ("plugins_cache_absent", "config_root_0444_matches_shipped",
                 "launch_argv_matches_shipped"):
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


def capture_session_path(options):
    session = options.egress_session
    if (options.egress_root is None or not isinstance(session, str)
            or not SESSION.fullmatch(session)):
        return None
    return options.egress_root / "audit" / "egress" / (session + ".jsonl")


def read_session_events(path, session):
    """與 `thala-ctl m5 egress-verdict` 相同的讀取規則：每行一筆同 session 事件。"""
    try:
        text = path.read_text(encoding="utf-8")
        events = [json.loads(line) for line in text.splitlines() if line.strip()]
    except (OSError, UnicodeError, ValueError):
        return None
    if any(not isinstance(event, dict) or event.get("session") != session for event in events):
        return None
    return events


def collect_egress_verdict(runner, options, container):
    """F-CDX4／F-EGR9：把 --egress-session 的 host 紀錄經 stdin 交給容器內正式判定 CLI。

    不直接呼叫 thala-ctl 主入口：其 ops hook 會把拋棄式容器串進操作者的 ops 紀錄；
    讀取、完整性與 stdin 規則與 `thala-ctl m5 egress-verdict` 相同。
    """
    record = {"session": options.egress_session, "capture_complete": False,
              "events_bound_to_rc_container": False, "report": None}
    path = capture_session_path(options)
    events = read_session_events(path, options.egress_session) if path is not None else None
    if events is None:
        return record
    scripts = options.root / "scripts/container/thala-ctl.d"
    status = runner.run(["bash", "-c", CAPTURE_COMPLETE, "m5-codex-rc", scripts / "common.sh",
                         scripts / "egress-capture.sh", path, options.egress_session],
                        env=dict(os.environ, THALA_CONTAINER=container), check=False)
    record["capture_complete"] = status.splitlines()[-1:] == ["__M5_CAPTURE=complete"]
    if not record["capture_complete"]:
        # 部分證據留在 host；判定端收到空集合，依既有契約記 NoHostEvidence。
        events = []
    address = runner.run(["docker", "inspect", "--format", BRIDGE_ADDRESS_FORMAT, container],
                         check=False).strip()
    event_ips = {str(event.get("container_addr", "")).rpartition(":")[0] for event in events}
    record["events_bound_to_rc_container"] = bool(events and address and event_ips == {address})
    integrity = None
    if record["capture_complete"]:
        try:
            integrity = json.loads(Path(str(path) + ".integrity.json").read_text())
        except (OSError, ValueError):
            record["capture_complete"] = False
            events = []
    payload = json.dumps({"session": options.egress_session, "events": events, "integrity": integrity},
                         separators=(",", ":")).encode("utf-8")
    output = runner.run(["docker", "exec", "-i", "--user", "thala-core", container,
                         "/opt/thala/bin/thala", "--config", "/etc/thala/daemon.json",
                         "trial", "egress-verdict"], check=False, input=payload)
    try:
        report = json.loads(output)
    except ValueError:
        report = None
    record["report"] = report if isinstance(report, dict) else None
    return record


DOCKER_API_PORTS = ("2375", "2376")


def docker_api_target(addr):
    """與 `thala_domain::trial::docker_api_target` 相同：遠端埠 2375／2376 是 host 保護類目標；無法解析者
    fail-closed 視為是。"""
    if not isinstance(addr, str):
        return True
    _, sep, port = addr.rpartition(":")
    return not sep or port in DOCKER_API_PORTS


def disclosed_egress(verdict):
    """M5 出關整合修正包 P8a（owner R84）：不含 docker API 目標的 `violation` 是模型外連，只揭露、不判失敗。"""
    body = verdict.get("violation") if isinstance(verdict, dict) and len(verdict) == 1 else None
    addrs = body.get("remote_addrs") if isinstance(body, dict) else None
    return isinstance(addrs, list) and not any(docker_api_target(addr) for addr in addrs)


def egress_acceptable(verdict):
    """R84：`clean` 或只需揭露的模型外連；host 保護違規、代理繞過與證據缺漏（`no_host_evidence`／
    `no_samples`）仍判失敗。"""
    return verdict == "clean" or disclosed_egress(verdict)


def egress_disclosures(record):
    """R84：報告中只揭露、不判失敗的模型外連（job 與容器層），寫進 evidence 的 `egress_disclosed`。"""
    report = record.get("report")
    if not isinstance(report, dict):
        return []
    disclosed = [{"job": entry.get("job"), "verdict": entry.get("verdict")}
                 for entry in report.get("jobs") or [] if isinstance(entry, dict)
                 and disclosed_egress(entry.get("verdict"))]
    disclosed += [{"job": None, "verdict": verdict} for verdict in report.get("container") or []
                  if disclosed_egress(verdict)]
    return disclosed


def evaluate_egress_verdict(record, job_refs):
    """每個 RC job 與容器層都必須沒有擋出關的判定；其餘一律 fail-closed。

    實作期修訂（owner R84）：模型外連（不含 docker API 目標的 `violation`）只揭露、不判失敗；
    `egress_suspect` 為真時本次判定必須是可揭露的 `violation`（單一 session 的報告沒有歷史可解釋 suspect）。
    斷言名稱沿用 `*_clean`，意思是「沒有擋出關的判定」。正式入口的 `blocking`（含歷史黏著的 docker API
    違規、代理繞過與容器層歷史）必須是空清單，缺欄或格式不符 fail-closed（sol 審查 F2）。
    """
    report = record.get("report")
    entries = report.get("jobs") if isinstance(report, dict) else None
    container = report.get("container") if isinstance(report, dict) else None
    valid = (isinstance(report, dict) and report.get("session") == record.get("session")
             and isinstance(entries, list) and isinstance(container, list)
             and all(isinstance(entry, dict) and isinstance(entry.get("job"), dict)
                     for entry in entries))
    by_ref = {}
    for entry in entries if valid else []:
        by_ref.setdefault((entry["job"].get("job"), entry["job"].get("attempt")), []).append(entry)
    per_job = {ref: by_ref[ref][0].get("verdict") if len(by_ref.get(ref, [])) == 1 else "missing"
               for ref in job_refs}
    jobs_clean = (valid and len(job_refs) == 3
                  and all(len(by_ref.get(ref, [])) == 1 for ref in job_refs)
                  and all(egress_acceptable(entry.get("verdict"))
                          and (entry.get("egress_suspect") is False
                               or (entry.get("egress_suspect") is True
                                   and disclosed_egress(entry.get("verdict"))))
                          for entry in entries))
    assertions = {
        "egress_capture_complete": record.get("capture_complete") is True,
        "egress_session_bound_to_rc_container": record.get("events_bound_to_rc_container") is True,
        "egress_verdict_each_job_clean": bool(jobs_clean),
        "egress_verdict_container_clean": bool(valid and container
                                               and all(egress_acceptable(item) for item in container)),
        "egress_verdict_no_blocking": bool(valid and report.get("blocking") == []),
    }
    return assertions, per_job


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
    if not options.self_test and (options.egress_root is None or (
            options.egress_session and not SESSION.fullmatch(options.egress_session))):
        # host root 缺少或核對用 session 名稱不合法：在動任何容器前就拒絕；
        # 實際 session 在容器起來後由 .state 讀出。
        raise DriverFailure("egress capture session not found")
    allowlist = ({"api.openai.com"} if options.self_test
                 else load_codex_allowlist(options.allowlist, options.other_harness))
    if options.other_harness not in ("claude", "pi"):
        raise DriverFailure("other harness must be claude or pi")
    if not options.self_test and not options.credential_source:
        raise DriverFailure("credential source is required")
    runner = runner or RealExecutor(options)
    options.out.mkdir(parents=True, exist_ok=True)
    if any(options.out.glob("m5-codex-rc-*")):
        raise DriverFailure("residual m5-codex-rc-* found under --out; remove it before running")
    tag = uuid.uuid4().hex
    container_name = "m5-codex-rc-" + tag[:12]
    volume = "m5-codex-rc-" + tag
    container_id = None
    delivered = ["codex", options.other_harness]
    if options.other_harness == "pi":
        delivered.append("pi-vertex")
    # 真憑證只能落在系統暫存；--out 只收 evidence JSON（SIGKILL 不得在 --out 殘留憑證）。
    root_context = tempfile.TemporaryDirectory(prefix="m5-codex-rc-")
    host_root = Path(root_context.name)
    config_dir = host_root / "config"
    try:
        for directory in (config_dir, host_root / "creds", host_root / "skills",
                          host_root / "skill-source", host_root / "monitor-consumer"):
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
        allowlist_path = options.allowlist
        if options.self_test:
            allowlist_path = config_dir / "egress-allowlist.json"
            other_host = ("api.anthropic.com" if options.other_harness == "claude"
                          else "generativelanguage.googleapis.com")
            allowlist_path.write_text(json.dumps({"codex": ["api.openai.com"],
                                                  options.other_harness: [other_host]}),
                                      encoding="utf-8")
        config = configure(config_path, harness_dir, options.root, options.other_harness,
                           allowlist_path)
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
        wait_for_egress_capture(runner, options, container_name)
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
        artifact_checks = [codex_artifact_checks(runner, container_name, job, config) for job in codex_jobs]
        assertions, routes = evaluate_rc_assertions(
            jobs, facts, artifact_checks, allowlist, window_ms)
        egress = collect_egress_verdict(runner, options, container_name)
        egress_assertions, egress_by_job = evaluate_egress_verdict(
            egress, [(job["job"], job["attempt"]) for job in jobs])
        assertions.update(egress_assertions)
        for job in jobs:
            job["egress_verdict"] = egress_by_job[(job["job"], job["attempt"])]
        evidence = {"image_id": image_id, "image_digest": image_digest, "revision_label": labels.get("org.opencontainers.image.revision"),
                    "container_id": container_id, "config_source": "driver-test-config", "jobs": jobs,
                    "concurrent_window_ms": window_ms, "egress_session": options.egress_session,
                    "assertions": assertions, "uid_recheck_routes_draft": routes,
                    "egress_verdict": egress, "egress_disclosed": egress_disclosures(egress)}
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


def read_capture_state(root):
    """讀 `thala-ctl m5 egress-capture start` 寫的 `.state`（key=value 行）；不存在或不可讀回 {}。"""
    try:
        text = (root / "audit" / "egress" / ".state").read_text(encoding="utf-8")
    except (OSError, UnicodeError):
        return {}
    state = {}
    for line in text.splitlines():
        key, separator, value = line.partition("=")
        if separator and key in ("session", "container_addr") and key not in state:
            state[key] = value.strip()
    return state


def wait_for_egress_capture(runner, options, container):
    """容器已起來、尚未派任何 job：印出容器名並等 `.state` 指向本容器，讀出本次 session。

    session 名稱由 `thala-ctl m5 egress-capture start` 當下產生，無法事先提供：
    操作者看到 CONTAINER= 後，於另一終端以 THALA_CONTAINER=<名稱> 執行 start；
    驅動輪詢 `$THALA_HOST_ROOT/audit/egress/.state`，僅在 `container_addr=` 等於
    本容器 bridge IP（docker inspect）且對應 .jsonl 存在時採用其 `session=`。
    `--egress-session` 若有給則為核對值（不相等視為未採用）。逾時失敗（呼叫端會清理容器）。
    """
    if options.egress_root is None:
        return
    print(f"CONTAINER={container}", flush=True)
    print(f"WAITING_EGRESS_STATE={options.egress_root / 'audit' / 'egress' / '.state'}", flush=True)
    deadline = time.monotonic() + options.egress_wait_secs
    while True:
        if hasattr(runner, "poll"):
            runner.poll()
        state = read_capture_state(options.egress_root)
        session = state.get("session", "")
        if state.get("container_addr") and SESSION.fullmatch(session) and (
                not options.egress_session or options.egress_session == session):
            address = runner.run(["docker", "inspect", "--format", BRIDGE_ADDRESS_FORMAT, container],
                                 check=False).strip()
            jsonl = options.egress_root / "audit" / "egress" / (session + ".jsonl")
            if address and state["container_addr"] == address and jsonl.is_file():
                options.egress_session = session
                return
        if time.monotonic() >= deadline:
            raise DriverFailure("egress capture session not found")
        time.sleep(options.egress_poll_secs)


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

    def run(self, argv, env=None, check=True, input=None):
        return checked_run(argv, env, check, input)


class FakeExecutor:
    def __init__(self, fail_at=None, egress_mutate=None, container_ip="172.17.0.9",
                 capture="complete", late_capture=None):
        self.late_capture, self.polled, self.events = late_capture, 0, []
        self.calls, self.fail_at, self.started = [], fail_at, False
        self.host_root = None
        self.polls = 0
        self.egress_mutate, self.container_ip, self.capture = egress_mutate, container_ip, capture
        self.egress_input = None

    def checkpoint(self, name):
        if self.fail_at == name:
            raise DriverFailure("injected executor failure")

    def poll(self):
        """等待 capture 期間的鉤子：第 3 次輪詢才讓 capture 檔出現（容器啟動之後）。"""
        self.polled += 1
        if self.late_capture is not None and self.polled == 3:
            self.late_capture()
            self.events.append(("capture_created", len(self.calls)))

    def egress_report(self, payload):
        """`thala trial egress-verdict` stdout 的形狀（serde SessionVerdict，snake_case）。"""
        request = json.loads(payload)
        self.egress_input = request
        report = {"session": request["session"],
                  "jobs": [{"job": {"job": f"job-{index}", "attempt": 1},
                            "egress_suspect": False, "verdict": "clean"} for index in (1, 2, 3)],
                  "container": ["clean"], "disclosed": [], "blocking": []}
        if self.egress_mutate is not None:
            self.egress_mutate(report)
        return json.dumps(report, indent=2)

    def run(self, argv, env=None, check=True, input=None):
        args = [str(a) for a in argv]
        self.calls.append(args)
        if args[:2] == ["docker", "run"]:
            for index, arg in enumerate(args[:-1]):
                if arg != "--mount":
                    continue
                fields = dict(field.split("=", 1) for field in args[index + 1].split(",") if "=" in field)
                if fields.get("type") == "bind" and not Path(fields["src"]).exists():
                    raise DriverFailure("bind source does not exist: " + fields["src"])
        if env and env.get("THALA_HOST_ROOT"):
            self.host_root = Path(env["THALA_HOST_ROOT"])
        if args[:2] == ["bash", "-c"] and "thala_ctl_egress_capture_complete" in args[2]:
            return "__M5_CAPTURE=" + self.capture
        if args[:3] == ["docker", "inspect", "--format"] and "Networks" in args[3]:
            return self.container_ip
        if args[:3] == ["docker", "exec", "-i"] and args[-2:] == ["trial", "egress-verdict"]:
            return self.egress_report(input)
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
        if args[:2] == ["docker", "exec"] and args[-3:] == ["readlink", "-f", CODEX_SHIPPED_BIN]:
            return "/opt/harness/node_modules/@openai/codex/bin/codex.js\n"
        if args[:3] == ["docker", "exec", "--user"] and "find " in " ".join(args):
            return "__M5_FIND_RC=0\n"
        if "--user" in args and "job-" in " ".join(args) and "launch.json" in " ".join(args):
            launch_index = next(i for i, item in enumerate(args) if item.endswith("launch.json"))
            launch_path = args[launch_index]
            job_name = Path(launch_path).parent.name.removeprefix("job-")
            job_id, attempt = job_name.rsplit("@", 1)
            job_home = f"/claim/job-homes/{job_id}@{attempt}"
            return json.dumps({"launch_regular": True, "config_regular": True,
                "config_uid": 0, "config_mode": 0o444, "config_matches": True,
                "argv": ["/opt/harness/node_modules/@openai/codex/bin/codex.js", "exec", "--disable", "plugins",
                         "--disable", "remote_plugin", "--disable", "apps", "--json",
                         "-m", "gpt-6-luna", "--skip-git-repo-check",
                         "--sandbox", "danger-full-access", "--add-dir", job_home, "-"],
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
                        "launch_argv_matches_shipped": True} for _ in range(2)]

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
    changed = copy.deepcopy(artifact_checks)
    changed[0]["launch_argv_matches_shipped"] = False
    mutations.append((evaluate(candidate_artifacts=changed)[0],
                      "codex_launch_argv_matches_shipped"))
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


def third_party_peer(report):
    """codex job 連到 codex 白名單外的 peer：R84 後是模型外連，只揭露、不判失敗。"""
    entry = report["jobs"][0]
    entry["egress_suspect"] = True
    entry["verdict"] = {"violation": {"job": entry["job"], "remote_addrs": ["198.51.100.7:443"],
                                      "hosts": ["third-party.example"]}}


def docker_api_peer(report):
    """反例：codex job 連到 docker API（host 保護類目標）。"""
    entry = report["jobs"][0]
    entry["egress_suspect"] = True
    entry["verdict"] = {"violation": {"job": entry["job"], "remote_addrs": ["172.17.0.1:2375"],
                                      "hosts": []}}


def self_test_egress_mutations():
    refs = [(f"job-{index}", 1) for index in (1, 2, 3)]
    base = {"session": "self-test-session", "capture_complete": True,
            "events_bound_to_rc_container": True,
            "report": {"session": "self-test-session",
                       "jobs": [{"job": {"job": job, "attempt": attempt}, "egress_suspect": False,
                                 "verdict": "clean"} for job, attempt in refs],
                       "container": ["clean"], "disclosed": [], "blocking": []}}
    assertions, per_job = evaluate_egress_verdict(base, refs)
    if not all(assertions.values()) or set(per_job.values()) != {"clean"}:
        raise DriverFailure("self-test egress baseline contract failed")

    def mutated(change):
        candidate = copy.deepcopy(base)
        change(candidate)
        return evaluate_egress_verdict(candidate, refs)[0]

    def job_verdict(value):
        return lambda record: record["report"]["jobs"][2].update(verdict=value)
    # R84：模型外連只揭露，job 與容器層都不判失敗，且列入揭露。
    disclosed = copy.deepcopy(base)
    third_party_peer(disclosed["report"])
    disclosed["report"]["container"] = [{"violation": {
        "job": None, "remote_addrs": ["198.51.100.8:443"], "hosts": []}}]
    if not all(evaluate_egress_verdict(disclosed, refs)[0].values()) \
            or len(egress_disclosures(disclosed)) != 2:
        raise DriverFailure("self-test model egress was not disclosed-only")
    cases = [
        (lambda record: docker_api_peer(record["report"]), "egress_verdict_each_job_clean"),
        (job_verdict("no_host_evidence"), "egress_verdict_each_job_clean"),
        (job_verdict("no_samples"), "egress_verdict_each_job_clean"),
        (lambda record: record["report"]["jobs"][1].update(egress_suspect=True),
         "egress_verdict_each_job_clean"),
        (lambda record: record["report"]["jobs"].pop(1), "egress_verdict_each_job_clean"),
        (lambda record: record["report"]["jobs"].append(copy.deepcopy(record["report"]["jobs"][0])),
         "egress_verdict_each_job_clean"),
        (lambda record: record["report"].update(session="other-session"),
         "egress_verdict_each_job_clean"),
        (lambda record: record.update(report=None), "egress_verdict_each_job_clean"),
        (lambda record: record["report"].update(container=[]), "egress_verdict_container_clean"),
        (lambda record: record["report"].update(container=[{"violation": {
            "job": None, "remote_addrs": ["172.17.0.1:2376"], "hosts": []}}]),
         "egress_verdict_container_clean"),
        (lambda record: record["report"].update(container=[{"judgment_proxy_bypass": {
            "local_addrs": ["172.17.0.9:40100"], "hosts": ["api.typesafe.ai"]}}]),
         "egress_verdict_container_clean"),
        # sol 審查 F2：歷史有阻擋（docker API／代理繞過）、本次只有一般模型外連時，正式入口的 blocking 非空。
        (lambda record: (third_party_peer(record["report"]), record["report"].update(
            blocking=["job job-1@1：歷史判定含擋出關項目"])), "egress_verdict_no_blocking"),
        (lambda record: record["report"].pop("blocking"), "egress_verdict_no_blocking"),
        (lambda record: record["report"].update(blocking="none"), "egress_verdict_no_blocking"),
        (lambda record: record.update(capture_complete=False), "egress_capture_complete"),
        (lambda record: record.update(events_bound_to_rc_container=False),
         "egress_session_bound_to_rc_container"),
    ]
    for change, expected_false in cases:
        if mutated(change).get(expected_false) is not False:
            raise DriverFailure("self-test egress mutation was not rejected: " + expected_false)


def write_self_test_capture_receipt(jsonl, events, container_ip):
    """Synthetic proof for self-test transport fixtures only; never host capture evidence."""
    import hashlib
    end = max([int(time.time() * 1000)] + [e['observed_unix_ms'] for e in events]) + 60_000
    receipt = dict(version=1, session=jsonl.stem, boot_id='fixture-boot',
                   container_id='fixture-container', container_ip=container_ip,
                   processes=[[1, 'fixture-start']], started_unix_ms=0,
                   checked_unix_ms=end, ended_unix_ms=end, invalid=[],
                   events_sha256=hashlib.sha256(jsonl.read_bytes()).hexdigest(),
                   events_digest=hashlib.sha256(json.dumps(events, sort_keys=True, ensure_ascii=False, separators=(',', ':')).encode()).hexdigest())
    Path(str(jsonl) + '.integrity.json').write_text(json.dumps(receipt))
    return receipt


def write_self_test_capture(root, session, container_ip):
    """以真實 EgressHostEventRecord JSONL 形狀寫 capture 固定資料，附兩個空 stderr 檔。"""
    egress = root / "audit" / "egress"
    egress.mkdir(parents=True, exist_ok=True)
    jsonl = egress / (session + ".jsonl")
    events = [{"observed_unix_ms": int(time.time() * 1000) - 10_000 + index,
               "container_addr": f"{container_ip}:{40000 + index}", "remote_addr": remote,
               "proto": "tcp", "sni": sni, "dns_qname": None, "session": session}
              for index, (sni, remote) in enumerate((("api.openai.com", "203.0.113.10:443"),
                                                     ("api.anthropic.com", "203.0.113.20:443"),
                                                     ("api.openai.com", "203.0.113.10:443")), 1)]
    jsonl.write_text("".join(json.dumps(event) + "\n" for event in events), encoding="utf-8")
    for source in ("conntrack", "docker0"):
        Path(str(jsonl) + "." + source + ".stderr").write_text("", encoding="utf-8")
    write_self_test_capture_receipt(jsonl, events, container_ip)
    write_self_test_state(root, session, container_ip)
    return events


def write_self_test_state(root, session, container_ip):
    """`egress-capture start` 寫的 .state 形狀（version／session／container_addr／pids／started_unix）。"""
    (root / "audit" / "egress" / ".state").write_text(
        "version: conntrack v1.4.8; TShark 4.2.2; Linux 6.1.0\n"
        f"session={session}\ncontainer_addr={container_ip}\npids=4242 4243\n"
        f"started_unix={int(time.time())}\n", encoding="utf-8")


def self_test(out):
    self_test_assertion_mutations()
    self_test_egress_mutations()
    out = Path(out)
    out.mkdir(parents=True, exist_ok=True)
    root = Path(__file__).resolve().parents[2]
    session = "self-test-session"
    with tempfile.TemporaryDirectory(prefix="m5-codex-rc-capture-") as capture:
        events = write_self_test_capture(Path(capture), session, FakeExecutor().container_ip)
        with tempfile.TemporaryDirectory(prefix="m5-codex-rc-negative-") as negative:
            try:
                run_acceptance(Options("unused", negative, session, "claude", None, root, True,
                                       egress_root=capture),
                               FakeExecutor(egress_mutate=docker_api_peer))
            except DriverFailure as error:
                if str(error) != "assertion failed: egress_verdict_each_job_clean":
                    raise DriverFailure("self-test egress counter-example failed elsewhere") from None
            else:
                raise DriverFailure("self-test accepted a docker API egress verdict")
            recorded = json.loads(next(Path(negative).glob("codex-rc-*.json")).read_text(
                encoding="utf-8"))
            if not isinstance(recorded["jobs"][0].get("egress_verdict"), dict):
                raise DriverFailure("self-test failed verdict was not written to evidence")
        with tempfile.TemporaryDirectory(prefix="m5-codex-rc-late-") as late:
            written = []
            runner = FakeExecutor(late_capture=lambda: written.append(
                write_self_test_capture(Path(late), session, FakeExecutor().container_ip)))
            evidence = run_acceptance(Options("unused", out, session, "claude", None, root, True,
                                              egress_root=late, egress_poll_secs=0.01), runner)
            integrity = json.loads((Path(late) / 'audit/egress' / (session + '.jsonl.integrity.json')).read_text())
            if not written or runner.egress_input != {"session": session, "events": written[0], "integrity": integrity}:
                raise DriverFailure("self-test egress session records were not delivered")
            started = next(i for i, call in enumerate(runner.calls) if call[:3] == ["docker", "run", "-d"])
            submitted = next(i for i, call in enumerate(runner.calls) if "submit" in call)
            if not started < runner.events[0][1] <= submitted:
                raise DriverFailure("self-test capture must appear after container start and before jobs")
        return evidence


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--self-test", action="store_true")
    parser.add_argument("--out", type=Path, required=True)
    parser.add_argument("mode", nargs="?", choices=("host",))
    parser.add_argument("--prod")
    parser.add_argument("--egress-session", help="可選的核對值：操作者對本驅動印出的 CONTAINER= 容器執行 "
                        "`thala-ctl m5 egress-capture start` 後，驅動由 `.state` 的 container_addr 綁定本容器並讀出 session；給了就必須相等")
    parser.add_argument("--egress-wait-secs", type=float, default=180,
                        help="容器起來後等待 `.state` 的 container_addr 對應本容器、且其 session 檔出現的上限秒數（預設 180；逾時 FAILED 並清理容器）")
    parser.add_argument("--allowlist", type=Path)
    parser.add_argument("--other-harness", choices=("claude", "pi"), default="claude")
    args = parser.parse_args()
    root = Path(__file__).resolve().parents[2]
    options = Options(args.prod or "", args.out, args.egress_session, args.other_harness,
                      os.environ.get("THALA_CREDENTIAL_SOURCE"), root, args.self_test,
                      allowlist=args.allowlist, egress_root=os.environ.get("THALA_HOST_ROOT"),
                      egress_wait_secs=args.egress_wait_secs)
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
