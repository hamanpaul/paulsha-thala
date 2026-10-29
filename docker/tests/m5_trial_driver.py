#!/usr/bin/env python3
"""M5 試跑驅動（規格 §11.3、S-13）：`--mode rehearsal|trial|fault` 同一支。

只經 thala-ctl 操作。rehearsal／trial 只觀測不提交 claim；fault 依情境表等 precondition、
注入、等收斂、跑 `doctor --exit-gate`，並把 FaultInjectionRecord 寫成 JSONL。
情境本體（precondition／inject／facts）由後續子任務補；未補的情境與 `--fake` 離線模式
尚未實作，一律 FAILED（退出 4），不呼叫 thala-ctl、不寫 evidence、不當 PASS 或 NOT_COUNTED。
"""

import argparse
import json
import os
from pathlib import Path
import subprocess
import sys
import time
from typing import Callable, NamedTuple

PRECONDITION_TIMEOUT_S = 120.0
POLL_INTERVAL_S = 2.0
LANE_ID = "fault_injection"


class Case(NamedTuple):
    kind: str  # InjectionKind 的 snake_case 值
    fixture: str  # 規格 §12.2 F-INJ 函式名
    m4_entry: str
    requires_no_cohort_active: bool  # m5-owner-49：INJ-02／03／04


class Scenario(NamedTuple):
    precondition: Callable[[dict], bool]
    inject: Callable[[str], None]
    facts: Callable[[dict], dict]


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


def _never(status: dict) -> bool:
    return False


def _not_implemented(ctl: str) -> None:
    raise RuntimeError("情境尚未實作")


def _fail_closed_facts(status: dict) -> dict:
    return {"lost_jobs": 0, "witness_consistent": False, "operator_audit_clean": False}


SCENARIOS = {key: Scenario(_never, _not_implemented, _fail_closed_facts) for key in CASES}


class _CtlError(Exception):
    pass


def _ctl(ctl: str, *args: str) -> tuple[int, dict]:
    """回傳 (rc, body)；body 為 `OK thala 命令完成` 後的 JSON，缺則為空 dict。"""
    try:
        result = subprocess.run([ctl, *args], stdin=subprocess.DEVNULL,
                                stdout=subprocess.PIPE, stderr=subprocess.PIPE, check=False)
    except OSError:
        raise _CtlError("無法執行 thala-ctl") from None
    heading, _, raw = result.stdout.partition(b"\n")
    body: dict = {}
    if heading == "OK thala 命令完成".encode():
        try:
            parsed = json.loads(raw)
            body = parsed if isinstance(parsed, dict) else {}
        except (ValueError, UnicodeError):
            body = {}
    return result.returncode, body


def _status(ctl: str) -> dict:
    rc, body = _ctl(ctl, "exec", "status", "--json")
    if rc != 0:
        raise _CtlError("status 讀回失敗")
    return body


def _verdict(ctl: str):
    """`doctor --exit-gate` 的 verdict，依 ExitGateVerdict serde 形狀。"""
    rc, body = _ctl(ctl, "exec", "doctor", "--exit-gate")
    verdict = body.get("verdict")
    if verdict == "pass" and rc == 0:
        return "pass"
    if isinstance(verdict, dict) and isinstance(verdict.get("fail"), dict):
        return verdict
    if verdict == "refused_active_jobs" or (rc == 3 and not body):
        return "refused_active_jobs"
    return {"fail": {"reasons": ["exit-gate 輸出無法判讀"]}}


def _record(run_id, case, claim, injected, met, converged, gate, facts) -> dict:
    return {
        "run_id": run_id, "scenario": case.kind, "lane_id": LANE_ID, "claim": claim,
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


def _wait_precondition(ctl: str, scenario: Scenario) -> bool:
    deadline = time.monotonic() + PRECONDITION_TIMEOUT_S
    while True:
        if scenario.precondition(_status(ctl)):
            return True
        if time.monotonic() >= deadline:
            return False
        time.sleep(POLL_INTERVAL_S)


def _run_fault(args, ctl: str) -> int:
    case, scenario = CASES[args.scenario], SCENARIOS[args.scenario]
    if scenario.inject is _not_implemented:
        print(f"FAILED {args.scenario} 情境尚未實作", file=sys.stderr)
        return 4
    no_facts = {"lost_jobs": 0, "witness_consistent": False, "operator_audit_clean": False}
    if not _wait_precondition(ctl, scenario):
        # injected_unix 型別為必填 u64，未注入填 0；precondition_met=false 即不計入。
        _append(args.out, args.run_id, _record(args.run_id, case, "", 0, False, None,
                                               {"fail": {"reasons": ["precondition 未滿足"]}}, no_facts))
        print(f"NOT_COUNTED {args.scenario} precondition 未滿足，未注入", file=sys.stderr)
        return 3
    injected = int(time.time())
    scenario.inject(ctl)
    converged = int(time.time())
    gate = _verdict(ctl)
    facts = scenario.facts(_status(ctl))
    _append(args.out, args.run_id, _record(args.run_id, case, "", injected, True, converged, gate, facts))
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


def main(argv: list[str]) -> int:
    parser = argparse.ArgumentParser(description=__doc__, allow_abbrev=False)
    parser.add_argument("--mode", choices=("rehearsal", "trial", "fault"), required=True)
    parser.add_argument("--scenario", choices=sorted(CASES))
    parser.add_argument("--fake", action="store_true", help="離線 fake 模式（§12.4 第 2 點）")
    parser.add_argument("--out", type=Path, required=True)
    parser.add_argument("--run-id", default=time.strftime("%Y%m%dT%H%M%SZ", time.gmtime()))
    parser.add_argument("--thala-ctl", default="thala-ctl")
    args = parser.parse_args(argv)
    if (args.mode == "fault") != (args.scenario is not None):
        parser.error("--scenario 只能且必須用於 --mode fault")
    if args.fake:
        print("FAILED --fake 離線模式尚未實作", file=sys.stderr)
        return 4
    try:
        if args.mode == "fault":
            return _run_fault(args, args.thala_ctl)
        return _run_observe(args, args.thala_ctl)
    except _CtlError as error:
        print(f"FAILED {error}", file=sys.stderr)
        return 4
    except OSError:
        print("FAILED 無法寫入 evidence", file=sys.stderr)
        return 4


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
