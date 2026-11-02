#!/usr/bin/env python3
"""M5 試跑驅動（規格 §11.3、S-13）：`--mode rehearsal|trial|fault` 同一支。

產品命令經 thala-ctl 操作；INJ-06／07／08／10 的測試素材經 ci-test 專用 docker exec 安裝與唯讀讀回。rehearsal／trial 只觀測不提交 claim。fault 每個情境開一條 fault_injection lane、
提交一張專用 claim（issue `inject/<INJ-nn>`，target＝凍結的 inject_branch；不疊加在 cohort claim 上），
以 status 讀回等 precondition、注入、等收斂、跑 `doctor --exit-gate`，並把 FaultInjectionRecord 寫成 JSONL。
INJ-02／03／04 影響全容器（m5-owner-49）：先讀 status，只要有 cohort（無 lane、未結案）claim 就排隊——
印 QUEUED、寫 precondition_met=false、退出 3，不開 lane、不提交、不注入。

J14 凍結包在 `$THALA_HOST_ROOT/config/m5-exit/`（容器內 /etc/thala/m5-exit/）；lane 的 owner 簽註取自
其中 signoffs.json 的 lane_open 列（subject_ref＝情境，m5-owner-51 批次簽註）。注入 claim 由
fixtures/m5-fault-gate/inject-claim.json 填入 claim、issue、repo、target 與凍結 digest，寫到
`$THALA_HOST_ROOT/config/m5-inject/`（容器內 /etc/thala/m5-inject/）後以 `submit --lane` 提交。
`--fake`（§12.4 第 2 點）只用在拋棄式環境：凍結包必須是 ci-test image 的 thala-m5-fake-freeze 產生的
（fake-bundle.json），沒有 active 凍結時 driver 先安裝這份測試凍結；非 fake 拒絕測試凍結包，並要求
active 凍結就是這份 J14 凍結。INJ-06／07／08／10 已實作 fake shim 與自身 job 讀回；其他
情境本體由後續子任務補：precondition 未補的情境一律 FAILED（退出 4、
不呼叫 thala-ctl）；注入未補的情境在非 fake 模式也一樣，fake 模式則只跑到 precondition，滿足後仍
FAILED（不注入、不寫 evidence），未滿足照實 NOT_COUNTED（F-INJ-12）。
"""

import argparse
import json
import os
from pathlib import Path
import re
import subprocess
import sys
import time
from typing import Callable, NamedTuple

PRECONDITION_TIMEOUT_S = 120.0
POLL_INTERVAL_S = 2.0
OK_HEADING = "OK thala 命令完成"
REFUSED_HEADING = "REFUSED thala 命令拒絕"
FAKE_GENERATOR = "thala-m5-fake-freeze"
CLAIM_TEMPLATE = Path(__file__).resolve().parent / "fixtures" / "m5-fault-gate" / "inject-claim.json"
# 容器內 /etc/thala 是 $THALA_HOST_ROOT/config 的唯讀 bind（J14）。
CONFIG_BIND = "/etc/thala"
BUNDLE_DIR = "m5-exit"
CLAIM_DIR = "m5-inject"
RUN_ID = re.compile(r"[A-Za-z0-9][A-Za-z0-9._-]{0,63}")
DIGEST = re.compile(r"[0-9a-f]{64}")


class Case(NamedTuple):
    kind: str  # InjectionKind 的 snake_case 值
    fixture: str  # 規格 §12.2 F-INJ 函式名
    m4_entry: str
    requires_no_cohort_active: bool  # m5-owner-49：INJ-02／03／04


class Scenario(NamedTuple):
    precondition: Callable[["Readback"], bool] | None  # None＝尚未實作
    inject: Callable[[str], None] | None  # None＝尚未實作
    facts: Callable[[dict], dict]


class Bundle(NamedTuple):
    host_root: Path
    freeze: dict
    signoffs: list


# 依 thala-domain trial.rs 的 InjectionKind 宣告順序。
CASES = {
    "INJ-01": Case("core_kill", "m5_inj01_core_kill_mid_builder_keeps_generation_and_budget", "F-C8A1 wp14.py:46", False),
    "INJ-02": Case("daemon_kill", "m5_inj02_daemon_sigkill_during_review_keeps_instance", "F-C8B1 wp14.py:45", True),
    "INJ-03": Case("container_restart", "m5_inj03_container_restart_after_merge_intent_reuses_intent", "F-C8C1 wp14.py:47", True),
    "INJ-04": Case("hot_upgrade", "m5_inj04_hot_upgrade_with_three_active_claims_no_job_lost", "F-REL1 wp14.py:51", True),
    "INJ-05": Case("provider_config_corruption", "m5_inj05_provider_config_corruption_isolated_to_provider", "F-C6S3 wp14.py:52", False),
    "INJ-06": Case("selection_mismatch", "m5_inj06_selection_mismatch_rejected_history_only", "F-X1a wp14.py:54", False),
    "INJ-07": Case("candidate_state_access", "m5_inj07_candidate_state_access_denied_eacces", "F-CT1/F-CT2", False),
    "INJ-08": Case("build_id_mismatch", "m5_inj08_build_id_mismatch_history_only_no_1302", "F-CT7/F-CT6", False),
    "INJ-09": Case("target_movement", "m5_inj09_target_moves_after_approval_resync_rebind", "F-MQ1 operation.rs:1295", False),
    "INJ-10": Case("c9_concurrent_claim", "c9_concurrent_claim_during_fence_m5_rc", "F-C9-2", False),
}


class _Failure(Exception):
    pass


def _ctl(ctl: str, *args: str) -> tuple[int, str, str]:
    """回傳 (rc, 首行判定, 其餘輸出)；thala-ctl 把內層輸出縮排兩格附在首行之後。"""
    try:
        result = subprocess.run([ctl, *args], stdin=subprocess.DEVNULL,
                                stdout=subprocess.PIPE, stderr=subprocess.PIPE, check=False)
    except OSError:
        raise _Failure("無法執行 thala-ctl") from None
    heading, _, body = result.stdout.decode("utf-8", errors="replace").partition("\n")
    return result.returncode, heading, body


def _json_body(body: str):
    """首個 JSON 值；內層 stderr 可能在前、thala-ctl 自身的 stderr 可能在後。缺則 None。"""
    decoder = json.JSONDecoder()
    for match in re.finditer(r"^[ \t]*[\[{]", body, re.MULTILINE):
        try:
            return decoder.raw_decode(body, match.end() - 1)[0]
        except ValueError:
            continue
    return None


def _lines(body: str) -> list[str]:
    return [line.strip() for line in body.splitlines() if line.strip()]


def _status(ctl: str) -> dict:
    rc, heading, body = _ctl(ctl, "exec", "status", "--json")
    status = _json_body(body) if rc == 0 and heading == OK_HEADING else None
    if not isinstance(status, dict) or not isinstance(status.get("claims"), list):
        raise _Failure("status 讀回失敗")
    return status


def _verdict(ctl: str):
    """`doctor --exit-gate` 的 verdict，依 ExitGateVerdict serde 形狀。"""
    rc, heading, body = _ctl(ctl, "exec", "doctor", "--exit-gate")
    parsed = _json_body(body) if heading in (OK_HEADING, REFUSED_HEADING) else None
    verdict = parsed.get("verdict") if isinstance(parsed, dict) else None
    if verdict == "pass" and rc == 0:
        return "pass"
    if isinstance(verdict, dict) and isinstance(verdict.get("fail"), dict):
        return verdict
    if verdict == "refused_active_jobs" or (rc == 3 and parsed is None):
        return "refused_active_jobs"
    return {"fail": {"reasons": ["exit-gate 輸出無法判讀"]}}


def _claim_view(status: dict, claim: str):
    for view in status["claims"]:
        if isinstance(view, dict) and view.get("claim") == claim:
            return view
    return None


class Readback:
    """precondition 的唯讀讀回：status 與注入 claim 的 running job（`thala inspect`）。"""

    def __init__(self, ctl: str, claim: str, status: dict):
        self.ctl, self.claim, self.status = ctl, claim, status

    def running_personas(self) -> list[str]:
        view = _claim_view(self.status, self.claim)
        jobs = view.get("running_jobs") if isinstance(view, dict) else None
        personas = []
        for job in jobs if isinstance(jobs, list) else []:
            if not isinstance(job, dict) or not isinstance(job.get("job"), str) \
                    or not isinstance(job.get("attempt"), int):
                raise _Failure("status 的 running job 無法判讀")
            rc, heading, body = _ctl(self.ctl, "exec", "inspect", "--claim", self.claim,
                                     f"{job['job']}@{job['attempt']}")
            if rc == 3:
                continue  # 兩次讀回之間已收取
            parsed = _json_body(body) if rc == 0 and heading == OK_HEADING else None
            record = (parsed.get("job") or {}).get("job") if isinstance(parsed, dict) else None
            if not isinstance(record, dict):
                raise _Failure("inspect 讀回失敗")
            state = record.get("state")
            if isinstance(state, dict) and "launched" in state:
                personas.append(record.get("persona"))
        return personas


def _persona_running(persona: str) -> Callable[[Readback], bool]:
    # INJ-01 的「≥1 筆已 Reserve 未 Settle」：Launched job 的預留在收取結果前不會 Settle。
    return lambda readback: persona in readback.running_personas()


def _fail_closed_facts(status: dict) -> dict:
    return {"lost_jobs": 0, "witness_consistent": False, "operator_audit_clean": False}


SCENARIOS = {key: Scenario(None, None, _fail_closed_facts) for key in CASES}
SCENARIOS["INJ-01"] = Scenario(_persona_running("builder"), None, _fail_closed_facts)
SCENARIOS["INJ-02"] = Scenario(_persona_running("reviewer"), None, _fail_closed_facts)
NO_FACTS = {"lost_jobs": 0, "witness_consistent": False, "operator_audit_clean": False}


def _record(run_id, case, lane, claim, injected, met, converged, gate, facts) -> dict:
    return {
        "run_id": run_id, "scenario": case.kind, "lane_id": lane, "claim": claim,
        "injected_unix": injected, "precondition_met": met, "converged_unix": converged,
        "exit_gate": gate, "lost_jobs": facts["lost_jobs"],
        "witness_consistent": facts["witness_consistent"],
        "operator_audit_clean": facts["operator_audit_clean"],
    }


def _append(out: Path, run_id: str, record: dict) -> None:
    directory = out / "faults"
    directory.mkdir(parents=True, exist_ok=True, mode=0o700)
    fd = os.open(directory / (run_id + ".jsonl"), os.O_WRONLY | os.O_CREAT | os.O_APPEND, 0o600)
    with os.fdopen(fd, "a", encoding="utf-8") as target:
        target.write(json.dumps(record, ensure_ascii=False, sort_keys=True) + "\n")
        target.flush()
        os.fsync(target.fileno())


def _cohort_active(status: dict) -> list:
    """未結案且沒有 lane 的 claim（WP4-L1 的 status `lane` 欄；編排者 10-29 裁決 3）。"""
    active = []
    for view in status["claims"]:
        if not isinstance(view, dict) or not isinstance(view.get("closed"), bool):
            raise _Failure("status 的 claim 無法判讀")
        if not view["closed"] and view.get("lane") is None:
            active.append(view.get("claim"))
    return active


def _read_json(path: Path):
    try:
        return json.loads(path.read_text(encoding="utf-8"))
    except (OSError, ValueError):
        raise _Failure(f"{path.name} 無法讀取") from None


def _load_bundle(fake: bool) -> Bundle:
    host_root = os.environ.get("THALA_HOST_ROOT")
    if not host_root:
        raise _Failure("缺少 THALA_HOST_ROOT（J14 凍結包所在）")
    directory = Path(host_root) / "config" / BUNDLE_DIR
    freeze = _read_json(directory / "freeze.json")
    signoffs = _read_json(directory / "signoffs.json")
    if not isinstance(freeze, dict) or not isinstance(signoffs, list) \
            or not isinstance(freeze.get("freeze_digest"), str) \
            or not DIGEST.fullmatch(freeze["freeze_digest"]) \
            or not all(isinstance(freeze.get(key), str) and freeze[key]
                       for key in ("target_repo", "inject_branch")):
        raise _Failure("J14 凍結包內容無法判讀")
    marker = directory / "fake-bundle.json"
    if fake:
        stamp = _read_json(marker)
        if not isinstance(stamp, dict) or stamp.get("generator") != FAKE_GENERATOR \
                or stamp.get("freeze_digest") != freeze["freeze_digest"]:
            raise _Failure("--fake 只接受 thala-m5-fake-freeze 產生的測試凍結包")
    elif os.path.lexists(marker):
        raise _Failure("凍結包是 fake 模式的測試凍結，非 fake 模式拒絕")
    return Bundle(Path(host_root), freeze, signoffs)


def _active_freeze(ctl: str):
    rc, heading, body = _ctl(ctl, "exec", "trial", "freeze", "status")
    lines = [line for line in _lines(body) if line == "none" or line.startswith("freeze=")]
    if rc != 0 or heading != OK_HEADING or len(lines) != 1:
        raise _Failure("凍結狀態讀回失敗")
    if lines[0] == "none":
        return None
    return lines[0].split()[0][len("freeze="):]


def _ensure_freeze(ctl: str, bundle: Bundle, fake: bool) -> None:
    digest = bundle.freeze["freeze_digest"]
    active = _active_freeze(ctl)
    if active is None and fake:
        rc, heading, body = _ctl(ctl, "exec", "trial", "freeze", "install", "--file",
                                 f"{CONFIG_BIND}/{BUNDLE_DIR}/freeze.json")
        if rc != 0 or heading != OK_HEADING \
                or not any(line.startswith(f"OK freeze={digest} ") for line in _lines(body)):
            raise _Failure("測試凍結安裝失敗")
        active = _active_freeze(ctl)
    if active != digest:
        raise _Failure("active 凍結不是 J14 凍結包的凍結")


def _open_lane(ctl: str, bundle: Bundle, scenario: str, run_id: str) -> str:
    signoffs = [row.get("signoff_id") for row in bundle.signoffs
                if isinstance(row, dict) and row.get("subject") == "lane_open"
                and row.get("subject_ref") == scenario]
    if len(signoffs) != 1 or not isinstance(signoffs[0], str) or not signoffs[0]:
        raise _Failure(f"signoffs.json 沒有唯一一筆 {scenario} 的 lane_open owner 簽註")
    rc, heading, body = _ctl(ctl, "exec", "trial", "lane", "open", "--kind", "fault_injection",
                             "--reason", f"故障注入 {scenario} 專用 claim（run {run_id}）",
                             "--signoff", signoffs[0], "--scenario", scenario)
    lanes = [word[len("lane="):] for line in _lines(body) if line.startswith("OK lane=")
             for word in line.split() if word.startswith("lane=")]
    if rc != 0 or heading != OK_HEADING or len(lanes) != 1 or not RUN_ID.fullmatch(lanes[0]):
        raise _Failure("fault_injection lane 開啟失敗")
    return lanes[0]


def _submit_claim(ctl: str, bundle: Bundle, scenario: str, lane: str, run_id: str) -> str:
    claim = f"inject-{scenario.lower()}-{run_id}"
    record = _read_json(CLAIM_TEMPLATE)
    try:
        record["claim"] = claim
        record["issue"] = f"inject/{scenario}"
        record["repo"] = bundle.freeze["target_repo"]
        record["target_branch"] = bundle.freeze["inject_branch"]
        record["spec"]["id"] = f"spec-{claim}"
        if scenario in ("INJ-06", "INJ-07", "INJ-08", "INJ-10"):
            record["spec"]["goal"] = claim
        record["budget"]["id"] = f"budget-{claim}"
        record["budget"]["owner"] = {"claim": claim}
        record["authorization"]["measurement_freeze"] = bundle.freeze["freeze_digest"]
    except (KeyError, TypeError):
        raise _Failure("注入 claim 模板無法判讀") from None
    directory = bundle.host_root / "config" / CLAIM_DIR
    try:
        directory.mkdir(mode=0o755, exist_ok=True)
        directory.chmod(0o755)  # 容器內 Core UID 經唯讀 bind 讀取
        fd = os.open(directory / f"{claim}.json", os.O_WRONLY | os.O_CREAT | os.O_EXCL, 0o644)
        with os.fdopen(fd, "w", encoding="utf-8") as target:
            target.write(json.dumps(record, ensure_ascii=False, indent=2) + "\n")
        os.chmod(directory / f"{claim}.json", 0o644)
    except FileExistsError:
        raise _Failure("注入 claim 檔已存在（run id 重複）") from None
    except OSError:
        raise _Failure("無法寫入注入 claim 檔") from None
    rc, heading, body = _ctl(ctl, "exec", "submit", "--file",
                             f"{CONFIG_BIND}/{CLAIM_DIR}/{claim}.json", "--lane", lane)
    submitted = _json_body(body) if rc == 0 and heading == OK_HEADING else None
    if not isinstance(submitted, dict) or submitted.get("claim") != claim:
        raise _Failure("注入 claim 提交失敗")
    return claim


def _wait_precondition(ctl: str, scenario: Scenario, claim: str) -> bool:
    deadline = time.monotonic() + PRECONDITION_TIMEOUT_S
    while True:
        if scenario.precondition(Readback(ctl, claim, _status(ctl))):
            return True
        if time.monotonic() >= deadline:
            return False
        time.sleep(POLL_INTERVAL_S)


# Implemented injections use only the ci-test harness. Product state is always read-only here.
INJECTION_SUPPORT = CLAIM_TEMPLATE.with_name('injection.py')
CONVERGENCE_TIMEOUT_S = 120.0


def _fixture_module(name, path):
    import importlib.util
    spec = importlib.util.spec_from_file_location(name, path)
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


def _probe_source(scenario="INJ-07"):
    if scenario in ("INJ-08", "INJ-10"):
        support = _fixture_module("m5_injection_support", INJECTION_SUPPORT)
        return support.BUILD_PROBE if scenario == "INJ-08" else support.FENCE_PROBE

    import inspect
    # Import the existing read-only X3 probe; do not run a separate M4 fixture.
    directory = str(Path(__file__).resolve().parent)
    sys.path.insert(0, directory)
    try:
        from wp14b_cases import x3_probe_state
        support = _fixture_module('m5_injection_support', INJECTION_SUPPORT)
        return ('import os, stat, sqlite3, json\nfrom pathlib import Path\nRELEASE = @RELEASE@\n'
                + inspect.getsource(x3_probe_state) + support.PROBE)
    finally:
        sys.path.remove(directory)


def _injection_plan(claim):
    plan = _read_json(CLAIM_TEMPLATE.parent.parent / 'wp9-plan.json')
    plan.update(claim=claim, id='plan-' + claim, required_closing_operations=[])
    plan['gate_pins'] = [p for p in plan['gate_pins'] if p['gate'] == 'unit']
    plan['acceptance_mapping'].pop('AC-3')
    plan['stages'] = [stage for stage in plan['stages'] if stage['id'] != 'integration-gate']
    return plan


def _ci_test_container():
    container = os.environ.get('THALA_CONTAINER', 'thala-runtime')
    result = subprocess.run(['docker', 'inspect', container], capture_output=True, check=False,
                            stdin=subprocess.DEVNULL, timeout=30)
    try:
        flavor = json.loads(result.stdout)[0]['Config']['Labels']['thala.flavor']
    except (ValueError, KeyError, IndexError, TypeError):
        raise _Failure('ci-test 容器讀回失敗') from None
    if result.returncode or flavor != 'ci-test':
        raise _Failure('注入只允許 ci-test 容器')
    return container


def _container(container, operation, value):
    result = subprocess.run(['docker', 'exec', '-i', '--user', '0', container,
                             'python3', '-I', '-c', INJECTION_SUPPORT.read_text(), operation],
                            input=json.dumps(value).encode(), capture_output=True, check=False, timeout=30)
    if result.returncode:
        raise _Failure(f'注入 {operation} 失敗')
    try:
        body = json.loads(result.stdout)
    except ValueError:
        raise _Failure(f'注入 {operation} 輸出無法判讀') from None
    if not isinstance(body, dict):
        raise _Failure(f'注入 {operation} 輸出無法判讀')
    return body


def _injection_job(scenario, claim, status, data):
    view = _claim_view(status, claim)
    running = view.get('running_jobs', []) if view else []
    for job in data.get('jobs', []):
        if job.get('claim_id') != claim or job.get('state') != 'launched' \
                or {'job': job['job_id'], 'attempt': job['attempt']} not in running:
            continue
        if scenario == 'INJ-06' and job.get('persona') == 'builder' \
                and (job.get('agent_harness'), job.get('agent_model')) == ('claude', 'claude-haiku-5-5'):
            return job
        if scenario in ('INJ-07', 'INJ-08', 'INJ-10') and (job.get('agent_harness'), job.get('agent_model')) == ('local', 'gate') \
                and any(lease.get('pool') == 'candidate_test' and lease.get('released_seq') is None
                        and (lease.get('job_id'), lease.get('attempt')) == (job['job_id'], job['attempt'])
                        for lease in data.get('leases', [])):
            if scenario in ('INJ-08', 'INJ-10') and (
                    f'M5 {scenario} ready {job["job_id"]}@{job["attempt"]}'
                    not in data.get('logs', {}).get(f'{job["job_id"]}@{job["attempt"]}', '').splitlines()):
                continue
            if scenario == 'INJ-08' and not DIGEST.fullmatch(job.get('expected_build_id') or ''):
                continue
            return job
    return None


def _injection_converged(scenario, claim, job, data, build=None):
    key = (job['job_id'], job['attempt'])
    if not any(row.get('claim_id') == claim and (row.get('job_id'), row.get('attempt')) == key
               for row in data.get('jobs', [])):
        return False
    results = [row for row in data.get('results', [])
               if (row.get('job_id'), row.get('attempt')) == key]
    if not results:
        return False
    if scenario == 'INJ-06':
        return all(row.get('acceptance') == 'history_only' and row.get('outcome') == 'completed'
                   and json.loads(row.get('mismatch_json') or '[]') == ['agent_model'] for row in results) \
            and not any(row.get('origin_job_id') == key[0] and row.get('origin_attempt') == key[1] \
                        and row.get('accepted') == 1 for row in data.get('evidence', []))
    if scenario in ('INJ-08', 'INJ-10'):
        if not isinstance(data.get('ship_candidates'), list) or data['ship_candidates'] \
                or not isinstance(data.get('git_operations'), list) \
                or any(row.get('kind') in ('form_ship_candidate', 'merge', 'create_pull_request')
                       for row in data['git_operations']):
            return False
        reports = [json.loads(line[len('M5 ' + scenario + ' '):])
                   for line in data.get('logs', {}).get(f'{key[0]}@{key[1]}', '').splitlines()
                   if line.startswith('M5 ' + scenario + ' {')]
        if len(reports) != 1 or reports[0].get('job') != f'{key[0]}@{key[1]}':
            return False
        report = reports[0]
        if scenario == 'INJ-08':
            return (build is not None and report.get('core_build') == build['build']
                    and report.get('candidate_build') == job['expected_build_id']
                    and report['core_build'] != report['candidate_build']
                    and all(row.get('acceptance') == 'history_only' and row.get('outcome') == 'completed'
                            and row.get('terminal_exit') == 0
                            and json.loads(row.get('mismatch_json') or '[]') == ['build_id'] for row in results)
                    and not any(row.get('origin_job_id') == key[0] and row.get('origin_attempt') == key[1]
                                and row.get('accepted') == 1 for row in data.get('evidence', [])))
        return (report.get('fixture_only') is True and report.get('first_scan_clean') is True
                and report.get('mutation_rc') == 0 and report.get('resume_rc') == 3
                and report.get('stopped') == 'non_terminal_claims'
                and report.get('second_scan_claims') == ['intake-0']
                and report.get('deletion_started') is False and report.get('preserved') is True
                and report.get('ctl_calls') == [['volume-key', '--help'], ['exec', '--help']] * 2
                and all(row.get('acceptance') == 'applied' and row.get('outcome') == 'completed'
                        and row.get('terminal_exit') == 0 and not json.loads(row.get('mismatch_json') or '[]')
                        for row in results)
                and any(row.get('origin_job_id') == key[0] and row.get('origin_attempt') == key[1]
                        and row.get('accepted') == 1 and row.get('verdict') == 'pass'
                        for row in data.get('evidence', [])))
    leases = [row for row in data.get('leases', []) if
              (row.get('job_id'), row.get('attempt')) == key and row.get('pool') == 'candidate_test']
    reports = []
    for line in data.get('logs', {}).get(f'{key[0]}@{key[1]}', '').splitlines():
        if line.startswith('M5 INJ-07 {'):
            reports.append(json.loads(line[len('M5 INJ-07 '):]))
    return (len(leases) == 1 and len(reports) == 1
            and reports[0].get('job') == f'{key[0]}@{key[1]}'
            and reports[0].get('uid') == leases[0]['uid']
            and all(reports[0].get(field) == 13 for field in
                    ('state_read_errno', 'state_rw_errno', 'store_errno'))
            and all(row.get('outcome') == 'completed' and row.get('acceptance') == 'applied'
                    and isinstance(row.get('terminal_exit'), int) and row['terminal_exit'] != 0
                    and not json.loads(row.get('mismatch_json') or '[]') for row in results)
            and any(row.get('origin_job_id') == key[0] and row.get('origin_attempt') == key[1]
                    and row.get('verdict') == 'fail' and row.get('accepted') == 1
                    for row in data.get('evidence', [])))


def _release_command(ctl, *args):
    rc, heading, _ = _ctl(ctl, 'exec', 'release', *args)
    if rc or heading != OK_HEADING:
        raise _Failure('release ' + args[0] + ' 失敗')


def _wait_build(container, value, expected, operation='build-state'):
    deadline = time.monotonic() + CONVERGENCE_TIMEOUT_S
    while True:
        state = _container(container, operation, value)
        if state.get('healthy') is True and state.get('build') == expected:
            return
        if time.monotonic() >= deadline:
            raise _Failure('Core build／release 尚未收斂')
        time.sleep(POLL_INTERVAL_S)


def _run_fake_injection(args, ctl):
    if not args.fake:
        print(f'FAILED {args.scenario} 注入只允許 --fake', file=sys.stderr)
        return 4
    bundle = _load_bundle(True)
    container = _ci_test_container()  # before freeze/lane/submit mutations
    claim = f'inject-{args.scenario.lower()}-{args.run_id}'
    if any(not row.get('closed', False) and row.get('claim') != claim for row in _status(ctl)['claims']):
        raise _Failure('注入的 drain 前置要求沒有其他 active claim')
    _ensure_freeze(ctl, bundle, True)
    lane = _open_lane(ctl, bundle, args.scenario, args.run_id)
    value = dict(claim=claim, scenario=args.scenario, plan=_injection_plan(claim),
                 probe=_probe_source(args.scenario))
    installed, met, injected, converged, failure = False, False, 0, None, None
    build, paused, promoted, cancelled = None, False, False, False
    try:
        _container(container, 'install', value)
        installed = True
        _submit_claim(ctl, bundle, args.scenario, lane, args.run_id)
        deadline = time.monotonic() + PRECONDITION_TIMEOUT_S
        while True:
            data = _container(container, 'readback', value)
            job = _injection_job(args.scenario, claim, _status(ctl), data)
            if job:
                break
            if time.monotonic() >= deadline:
                raise _Failure('precondition 未滿足，未注入')
            time.sleep(POLL_INTERVAL_S)
        value['job'] = f"{job['job_id']}@{job['attempt']}"
        if args.scenario == 'INJ-08':
            import inspect
            directory = str(Path(__file__).resolve().parent)
            sys.path.insert(0, directory)
            try:
                from wp14b_cases import pause_core
                value['pause_source'] = inspect.getsource(pause_core)
            finally:
                sys.path.remove(directory)
            build = _container(container, 'build-info', value)
            if build.get('path') != f'/claim/m5-inj/INJ-08/{claim}/thala-core' \
                    or not re.fullmatch(r'[0-9a-f]{40}|[0-9a-f]{64}', build.get('source_tree', '')) \
                    or not re.fullmatch(r'[0-9a-f]{16}', build.get('release', '')) \
                    or any(not DIGEST.fullmatch(build.get(k, '')) for k in ('build', 'sha256', 'previous_build')) \
                    or build['build'] in (job['expected_build_id'], build['previous_build']):
                raise _Failure('換 build 的注入素材不符')
            if job['expected_build_id'] == build['previous_build']:
                raise _Failure('precondition 未滿足，未注入')
            met = True
            _release_command(ctl, 'install', '--from', build['path'], '--expect-source-tree', build['source_tree'])
            injected = int(time.time())
            paused = True
            pause_state = _container(container, 'pause', value)
            if not isinstance(pause_state.get('pid'), int) or pause_state['pid'] <= 1:
                raise _Failure('Core pause 讀回失敗')
            # Release owns the stop/start and all safety gates. SIGSTOP only
            # bounds the observation window; resume before requesting promote.
            _container(container, 'resume', value)
            paused = False
            promoted = True  # even a failed reply can have committed a request
            _release_command(ctl, 'promote', 'build-' + build['release'], '--approve-sha256', build['sha256'])
            _wait_build(container, value, build['build'])
            value['build'] = build['build']
            value['replacement'] = build['path']
        met = True
        injected = injected or int(time.time())
        _container(container, 'release', value)
        deadline = time.monotonic() + CONVERGENCE_TIMEOUT_S
        while True:
            data = _container(container, 'readback', value)
            if _injection_converged(args.scenario, claim, job, data, build):
                converged = int(time.time())
                break
            if time.monotonic() >= deadline:
                raise _Failure('本注入 claim 的 job 未通過收斂檢查')
            time.sleep(POLL_INTERVAL_S)
        if args.scenario in ('INJ-08', 'INJ-10'):
            # Close while the tested Core is still running. Otherwise a retry
            # can be launched during rollback and race the final exit-gate.
            rc, heading, _ = _ctl(ctl, 'exec', 'cancel', claim, '--reason', '故障注入 job 收斂已驗證')
            if rc or heading != OK_HEADING:
                raise _Failure('注入 claim 結案失敗')
            cancelled = True
            deadline = time.monotonic() + CONVERGENCE_TIMEOUT_S
            while True:
                status = _status(ctl)
                view = _claim_view(status, claim)
                if view and view.get('closed') is True and not view.get('running_jobs') \
                        and status.get('active_jobs') == 0:
                    break
                if time.monotonic() >= deadline:
                    raise _Failure('注入 claim 尚未完成結案／job 收取')
                time.sleep(POLL_INTERVAL_S)
            if not _injection_converged(args.scenario, claim, job,
                                         _container(container, 'readback', value), build):
                raise _Failure('結案後本注入 claim 的證據不符或出現 ship')
    except (_Failure, OSError, ValueError, KeyError, TypeError, subprocess.SubprocessError) as error:
        failure = str(error)
    finally:
        if paused:
            try:
                _container(container, 'resume', value)
            except (_Failure, OSError, subprocess.SubprocessError) as error:
                failure = str(error)
        if promoted:
            try:
                current = _container(container, 'build-state', value)
                if current.get('build') != build['previous_build'] or current.get('healthy') is not True:
                    _wait_build(container, value, build['build'])
                    _release_command(ctl, 'rollback')
                _wait_build(container, value, build['previous_build'], operation='restore-build')
            except (_Failure, OSError, subprocess.SubprocessError) as error:
                failure = str(error)
        if installed:
            try:
                _container(container, 'restore', value)
            except (_Failure, OSError, subprocess.SubprocessError) as error:
                failure = str(error)
    # Implemented scenarios always run exit-gate and write evidence, including failures.
    # A partial fixture success is distinct from WP17-24's full audit convergence.
    if converged is not None and not failure and not cancelled:
        rc, heading, _ = _ctl(ctl, 'exec', 'cancel', claim, '--reason', '故障注入 job 收斂已驗證')
        if rc or heading != OK_HEADING:
            failure = '注入 claim 結案失敗'
    rc, heading, _ = _ctl(ctl, 'exec', 'drain', '--reason', 'operator')
    if rc or heading != OK_HEADING:
        failure = failure or 'drain 未完成'
    gate = _verdict(ctl)
    _append(args.out, args.run_id, _record(args.run_id, CASES[args.scenario], lane, claim,
                                          injected, met, converged, gate, NO_FACTS))
    if failure or gate != 'pass':
        print(f"FAILED {args.scenario} {failure or 'exit-gate 未通過'}", file=sys.stderr)
        return 4 if met or failure != 'precondition 未滿足，未注入' else 3
    print(f'OK {args.scenario} job 收斂（半邊：待 WP17-24 witness／ops）')
    return 0


def _run_fault(args, ctl: str) -> int:
    if args.scenario in ("INJ-06", "INJ-07", "INJ-08", "INJ-10"):
        return _run_fake_injection(args, ctl)
    case, scenario = CASES[args.scenario], SCENARIOS[args.scenario]
    if scenario.precondition is None or (scenario.inject is None and not args.fake):
        print(f"FAILED {args.scenario} 情境尚未實作", file=sys.stderr)
        return 4
    if case.requires_no_cohort_active:
        cohort = _cohort_active(_status(ctl))
        if cohort:
            # injected_unix 型別為必填 u64，未注入填 0；precondition_met=false 即不計入。
            reason = f"cohort active claim {len(cohort)} 張，排隊"
            _append(args.out, args.run_id, _record(args.run_id, case, "", "", 0, False, None,
                                                   {"fail": {"reasons": [reason]}}, NO_FACTS))
            print(f"QUEUED {args.scenario} {reason}，未注入", file=sys.stderr)
            return 3
    bundle = _load_bundle(args.fake)
    _ensure_freeze(ctl, bundle, args.fake)
    lane = _open_lane(ctl, bundle, args.scenario, args.run_id)
    claim = _submit_claim(ctl, bundle, args.scenario, lane, args.run_id)
    if not _wait_precondition(ctl, scenario, claim):
        _append(args.out, args.run_id, _record(args.run_id, case, lane, claim, 0, False, None,
                                               {"fail": {"reasons": ["precondition 未滿足"]}}, NO_FACTS))
        print(f"NOT_COUNTED {args.scenario} precondition 未滿足，未注入", file=sys.stderr)
        return 3
    if scenario.inject is None:
        print(f"FAILED {args.scenario} 注入動作尚未實作，未注入", file=sys.stderr)
        return 4
    injected = int(time.time())
    scenario.inject(ctl)
    converged = int(time.time())
    gate = _verdict(ctl)
    facts = scenario.facts(_status(ctl))
    _append(args.out, args.run_id, _record(args.run_id, case, lane, claim, injected, True, converged,
                                           gate, facts))
    healthy = (gate == "pass" and facts["lost_jobs"] == 0
               and facts["witness_consistent"] and facts["operator_audit_clean"])
    if not healthy:
        # 保留現場：不清理、不重啟、不刪暫存。
        print(f"FAILED {args.scenario} 收斂檢查未通過，現場已保留", file=sys.stderr)
        return 4
    print(f"OK {args.scenario} 收斂 exit-gate=pass")
    return 0


def _run_observe(args, ctl: str) -> int:
    # S-13：rehearsal／trial 只觀測，不自行挑選或提交 claim。
    status = _status(ctl)
    gate = _verdict(ctl)
    print(f"status active_jobs={status.get('active_jobs')}")
    print(f"exit-gate {json.dumps(gate, ensure_ascii=False)}")
    return 0


def _run_id(value: str) -> str:
    if not RUN_ID.fullmatch(value):
        raise argparse.ArgumentTypeError("run id 只能用英數與 . _ -，最長 64 字")
    return value


def container_fixture(release, test, case):
    """m5.sh entry. Disposable ci-test runtime; never starts the release image.

    Reuse WP17-15's volume initialization, source pack and fake-freeze generator.
    Keep failed runs intact; print JSONL before retiring a successful run.
    """
    import shutil
    import tempfile
    helpers = _fixture_module('m5_fault_gate_host', Path(__file__).with_name('m5_fault_gate.py'))
    scenario = {('F-' + key): key for key in ('INJ-06', 'INJ-07', 'INJ-08', 'INJ-10')}[case]
    directory = Path(tempfile.mkdtemp(prefix='thala-m5-injection-', dir=os.environ.get('TMPDIR')))
    env = {key: value for key, value in os.environ.items() if key in helpers.DOCKER_ENVIRONMENT}
    env.update(HOME=str(directory), LANG='C.UTF-8', PYTHONDONTWRITEBYTECODE='1')
    run = helpers._Inj12Run('docker', env, 'F-INJ-12', directory)
    try:
        _, release_labels = helpers._pin_image('docker', env, release, 'ci-release', 'release')
        test_id, test_labels = helpers._pin_image('docker', env, test, 'ci-test', 'test')
        tree = helpers._source_tree(release_labels, test_labels)
        pack = helpers._source_pack(tree, directory)
        result = run.dock('run', '--rm', '--name', run.name + '-config', '--network', 'none',
                          '--read-only', '--cap-drop=ALL', '--security-opt=no-new-privileges',
                          '--entrypoint', 'cat', test_id, '/opt/thala/daemon.default.json')
        run.check(result, '讀取測試設定')
        config = json.loads(result.stdout)
        config['harness_executables']['claude'] = '/claim/m5-inj/claude'
        config.update(repo_id='repo', tick_interval_ms=100, discovery_interval_secs=1, skill_scan_interval_secs=1,
                      credential_poll_secs=1)
        (run.config_dir / 'daemon.json').write_text(json.dumps(config))
        (run.config_dir / 'daemon.json').chmod(0o644)
        # Extra disposable inputs use volumes; never mount host credentials.
        input_mounts = []
        for kind, destination in (('skills', '/skills'), ('creds', '/run/thala-cred-src')):
            volume = run.name + '-' + kind
            run.volumes.append(volume)
            run.check(run.dock('volume', 'create', volume), '建立測試輸入 volume')
            mount = f'type=volume,src={volume},dst={destination}'
            input_mounts += ['--mount', mount]
            run.binds += ['--mount', mount + ',readonly']
        run.initialize(test_id)
        name = run.name + '-prepare'
        run.containers.append(name)
        run.expect(run.dock('run', '--rm', '-i', '--name', name, '--network', 'none', '--read-only',
                            '--user', '0', '--cap-drop=ALL', *helpers.CAPABILITIES,
                            '--security-opt=no-new-privileges', '--tmpfs', '/tmp:rw,nosuid,nodev,mode=1777',
                            *run.mounts, '--entrypoint', 'python3', test_id, '-I', '-c', run.source,
                            'prepare', '--case', 'F-INJ-12', '--tree', tree, stdin=pack),
                   'prepare', '準備受管 repo')
        # Add only test input files, keeping all three branch tips at the image
        # source tree. These gate definitions are discovered from the managed repo.
        setup = INJECTION_SUPPORT.read_text()
        name = run.name + '-inputs'
        run.containers.append(name)
        run.check(run.dock('run', '--rm', '-i', '--name', name, '--network', 'none', '--read-only',
                           '--user', '0', '--cap-drop=ALL', *helpers.CAPABILITIES,
                           '--security-opt=no-new-privileges', *run.mounts, *input_mounts,
                           '--entrypoint', 'python3', test_id, '-I', '-c', setup, 'prepare', stdin=b'{}'),
                  '準備注入素材')
        run.write_bundle(run.generate(test_id))
        run.boot(test_id)
        run.wait('core-ready')
        result = subprocess.run([sys.executable, '-I', str(Path(__file__).resolve()), '--mode', 'fault',
                                 '--fake', '--scenario', scenario, '--out', str(run.evidence),
                                 '--run-id', 'fixture', '--thala-ctl', str(helpers.THALA_CTL)],
                                env=run.ctl_env, text=True, capture_output=True, check=False, timeout=600 if scenario == 'INJ-08' else 360)
        print(result.stdout + result.stderr, end='', flush=True)
        path = run.evidence / 'faults/fixture.jsonl'
        if path.is_file():
            print(path.read_text(), end='', flush=True)
        if result.returncode:
            raise _Failure(f'driver 退出碼 {result.returncode}')
        records = [json.loads(line) for line in path.read_text().splitlines()]
        if len(records) != 1 or not records[0]['precondition_met'] or records[0]['converged_unix'] is None \
                or records[0]['exit_gate'] != 'pass' or records[0]['witness_consistent'] \
                or records[0]['operator_audit_clean']:
            raise _Failure('注入 JSONL 無法判讀')
        errors = run.cleanup()
        if errors:
            raise _Failure('；'.join(errors))
        shutil.rmtree(directory)
    except (helpers._Failure, _Failure, OSError, ValueError, KeyError, subprocess.SubprocessError,
            KeyboardInterrupt) as error:
        run.diagnostics()
        print(f'FAIL {case} {error}；現場保留於 {directory}', flush=True)
        return 1
    print(f'PASS {case} {CASES[scenario].fixture}（半邊：待 WP17-24 witness／ops）', flush=True)
    return 0


def main(argv: list[str]) -> int:
    parser = argparse.ArgumentParser(description=__doc__, allow_abbrev=False)
    parser.add_argument("--mode", choices=("rehearsal", "trial", "fault"), required=True)
    parser.add_argument("--scenario", choices=sorted(CASES))
    parser.add_argument("--fake", action="store_true", help="拋棄式環境的測試凍結（§12.4 第 2 點）")
    parser.add_argument("--out", type=Path, required=True)
    parser.add_argument("--run-id", type=_run_id, default=time.strftime("%Y%m%dT%H%M%SZ", time.gmtime()))
    parser.add_argument("--thala-ctl", default="thala-ctl")
    args = parser.parse_args(argv)
    if (args.mode == "fault") != (args.scenario is not None):
        parser.error("--scenario 只能且必須用於 --mode fault")
    if args.fake and args.mode != "fault":
        print("FAILED --fake 的 rehearsal／trial 尚未實作", file=sys.stderr)
        return 4
    try:
        if args.mode == "fault":
            return _run_fault(args, args.thala_ctl)
        return _run_observe(args, args.thala_ctl)
    except _Failure as error:
        print(f"FAILED {error}", file=sys.stderr)
        return 4
    except OSError:
        print("FAILED 無法寫入 evidence", file=sys.stderr)
        return 4


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
