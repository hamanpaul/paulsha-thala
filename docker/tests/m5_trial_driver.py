#!/usr/bin/env python3
"""M5 試跑驅動（規格 §11.3、S-13）：`--mode rehearsal|trial|fault` 同一支。

只經 thala-ctl 操作。rehearsal／trial 只觀測不提交 claim。fault 每個情境開一條 fault_injection lane、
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
active 凍結就是這份 J14 凍結。情境本體由後續子任務補：precondition 未補的情境一律 FAILED（退出 4、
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


def _run_fault(args, ctl: str) -> int:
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
