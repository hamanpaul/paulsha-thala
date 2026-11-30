#!/usr/bin/env python3
"""M5 試跑驅動（規格 §11.3、S-13）：`--mode rehearsal|trial|fault` 同一支。

產品命令經 thala-ctl 操作；INJ-01／02／03／04／05／06／07／08／09／10 的測試素材經 ci-test 專用 docker exec 安裝與唯讀讀回。rehearsal --fake 共用 T0 完整旅程；trial 只觀測不提交 claim。fault 每個情境開一條 fault_injection lane、
提交專用 claim（INJ-04 三張，INJ-05 另加 Claude 對照 claim，其餘一張；issue `inject/<INJ-nn>`，target＝凍結的 inject_branch；不疊加在 cohort claim 上），
以 status 讀回等 precondition、注入、等收斂、跑 `doctor --exit-gate`，再讀
`doctor --json` 的 witness 與 `intervene unclassified` 的 ops 稽核，並把 FaultInjectionRecord 寫成 JSONL。
exit-gate 為 pass、丟 job 為 0、witness 為 Consistent、ops 為 Clean 四項都成立才算收斂；任一不符就寫 JSONL 後停止並保留現場。
INJ-02／03／04 影響全容器（m5-owner-49）：先讀 status，只要有 cohort（無 lane、未結案）claim 就排隊——
印 QUEUED、寫 precondition_met=false、退出 3，不開 lane、不提交、不注入。

J14 凍結包在 `$THALA_HOST_ROOT/config/m5-exit/`（容器內 /etc/thala/m5-exit/）；lane 的 owner 簽註取自
其中 signoffs.json 的 lane_open 列（subject_ref＝情境，m5-owner-51 批次簽註）。注入 claim 由
fixtures/m5-fault-gate/inject-claim.json 填入 claim、issue、repo、target 與凍結 digest，寫到
`$THALA_HOST_ROOT/config/m5-inject/`（容器內 /etc/thala/m5-inject/）後以 `submit --lane` 提交。
`--fake`（§12.4 第 2 點）只用在拋棄式環境：rehearsal 與 fault 的凍結包必須是 ci-test image 的 thala-m5-fake-freeze 產生的
（fake-bundle.json），沒有 active 凍結時 driver 先安裝這份測試凍結；非 fake 拒絕測試凍結包，並要求
active 凍結就是這份 J14 凍結。trial 模式拒絕 `--fake`。INJ-01／02／03／04／05／06／07／08／09／10 已實作 fake shim 與自身 job 讀回；其他
情境本體由後續子任務補：precondition 未補的情境一律 FAILED（退出 4、
不呼叫 thala-ctl）；注入未補的情境在非 fake 模式也一樣，fake 模式則只跑到 precondition，滿足後仍
FAILED（不注入、不寫 evidence），未滿足照實 NOT_COUNTED（F-INJ-12）。
"""

import argparse
import hashlib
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
    measurement_input: dict | None = None
    manifest: dict | None = None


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


def _wait_drained(ctl: str):
    """Drain only closes the launch gate; wait until launched jobs are collected."""
    deadline = time.monotonic() + CONVERGENCE_TIMEOUT_S
    while True:
        try:
            status = _drain_status(ctl)
        except _Failure as error:
            return str(error)
        if status['active_jobs'] == 0 and status['pending_git_operations'] == 0:
            return None
        if time.monotonic() >= deadline:
            return 'drain 後 active job 未收取完'
        time.sleep(POLL_INTERVAL_S)


def _drain_status(ctl: str) -> dict:
    """Read the drain contract, which owns the durable active-job count."""
    rc, heading, body = _ctl(ctl, "exec", "drain", "status", "--json")
    status = _json_body(body) if rc == 0 and heading == OK_HEADING else None
    if (not isinstance(status, dict) or type(status.get("active_jobs")) is not int
            or type(status.get("pending_git_operations")) is not int):
        raise _Failure("drain status 讀回失敗")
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
        print("exit-gate refused_active_jobs " + json.dumps(parsed, ensure_ascii=False), file=sys.stderr)
        return "refused_active_jobs"
    return {"fail": {"reasons": ["exit-gate 輸出無法判讀"]}}


# 判定形狀依唯讀的 cli.rs::store_doctor_entries（§6.6、§4.13）與 projection.rs 的 DoctorKind。
VALID_DOCTOR_KINDS = frozenset({
    "skill_invalid",
    "agent_unavailable",
    "worktree_kept",
    "worktree_isolated",
    "worktree_cleanup_failed",
    "worktree_add_failed",
    "local_branch_residual",
    "temporary_ref_residual",
    "candidate_ref_count",
    "uid_separation_unavailable",
    "credential_not_copied",
    "shared_artifact_dir",
    "job_undetermined",
    "core_restarts_exhausted",
    "tick_slow",
    "snapshot_isolated",
    "disk_warn",
    "disk_critical",
    "uid_pool_exhausted",
    "uid_lease_held",
    "credential_source_missing",
    "credential_revoke_failed",
    "release_incompatible",
    "release_rolled_back",
    "forge_budget_exhausted",
    "forge_degraded",
    "retention_failed",
    "thala_ref_residual",
    "skill_generation_incomplete",
    "credential_refreshed_in_attempt",
    "docker_api_reachable",
    "api_budget_exhausted",
    "storage_fault",
    "object_import_rejected",
    "shadow_write_failed",
    "tier_set_rejected",
    "tier_unresolved",
    "harness_config_write_failed",
    "break_glass_recorded",
    "state_witness_mismatch",
    "trial_suspended",
    "isolation_leak",
    "unexpected_egress",
    "probe_result_rejected",
    "mutation_unattested",
    "trigger_set_drift",
    "worktree_changed_before_harvest",
    "ops_receipt_mismatch",
    "follow_up_issue_unverified",
    "child_claim_refused",
    "judgment_provider_degraded",
    "child_hold_pending",
    "judgment_proxy_refused",
    "shadow_payload_refused",
})
# doctor 會略過 Consistent。這些 kind 代表 witness 不是 Consistent（含 doctor 另補的 ops 簽收不符）。
WITNESS_BLOCKING = frozenset({
    "state_witness_mismatch",
    "mutation_unattested",
    "trigger_set_drift",
    "ops_receipt_mismatch",
    "worktree_changed_before_harvest",
})
# 判定形狀依唯讀的 intervene.rs::format_unclassified（§6.4）。
_UNCLASSIFIED_NONE = "未分類的營運動作：無"
_IDLE_HEADER = re.compile(r"^窗內 idle 營運動作 \d+ 筆（不需歸類，不擋定稿）：$")
_IDLE_ROW = re.compile(r"^[^\t\r\n]+\tcommand=[^\t\r\n]*\treason=.+$")


def _tamper_witness_once() -> None:
    """F-INJ-11 反例：只在 fixture 設定時，於 witness 讀回前直連 sqlite 改一列。不是 CLI 旗標。"""
    if os.environ.get("THALA_M5_INJ11_TAMPER") != "1" or getattr(_tamper_witness_once, "done", False):
        return
    _tamper_witness_once.done = True
    container = os.environ.get("THALA_CONTAINER", "")
    if not re.fullmatch(r"[A-Za-z0-9][A-Za-z0-9_.-]{0,80}", container):
        raise _Failure("witness 直連改列缺少容器")
    script = (
        "import os, sqlite3\n"
        "db_path = os.environ.get('THALA_STATE_DB', '/state/state.db')\n"
        "db = sqlite3.connect(db_path)\n"
        "cur = db.execute(\"UPDATE state_witness SET expected_rows = expected_rows + 1 "
        "WHERE table_name = 'specs'\")\n"
        "if cur.rowcount != 1:\n"
        "    raise SystemExit(2)\n"
        "db.commit()\n"
    )
    try:
        result = subprocess.run(
            ["docker", "exec", "-i", "--user", "0", container, "python3", "-I", "-c", script],
            stdin=subprocess.DEVNULL, capture_output=True, check=False, timeout=30)
    except (OSError, subprocess.SubprocessError):
        raise _Failure("witness 直連改列失敗") from None
    if result.returncode:
        raise _Failure("witness 直連改列失敗")
    print("OK state_witness 改列完成", flush=True)


def _witness_consistent(ctl: str) -> bool:
    """`thala doctor --json` 沒有 witness 不符項目才是 Consistent。缺合法 kind 或讀不了都 fail-closed。"""
    _tamper_witness_once()
    rc, heading, body = _ctl(ctl, "exec", "doctor", "--json")
    parsed = _json_body(body) if rc == 0 and heading == OK_HEADING else None
    entries = parsed.get("entries") if isinstance(parsed, dict) else None
    if not isinstance(entries, list):
        print('doctor witness readback rejected ' + json.dumps(
            {'rc': rc, 'heading_ok': heading == OK_HEADING,
             'json_object': isinstance(parsed, dict), 'entries_list': False}, sort_keys=True), flush=True)
        return False
    for entry in entries:
        if not isinstance(entry, dict):
            return False
        kind = entry.get("kind")
        if kind not in VALID_DOCTOR_KINDS or kind in WITNESS_BLOCKING:
            print('doctor witness entry rejected ' + json.dumps(
                {'kind': kind if isinstance(kind, str) else None,
                 'known_kind': kind in VALID_DOCTOR_KINDS,
                 'blocking': kind in WITNESS_BLOCKING}, sort_keys=True), flush=True)
            return False
    return True


def _operator_audit_clean(ctl: str) -> bool:
    """`intervene unclassified` 印出沒有未分類動作才是 Clean。拒絕、缺檔、未分類列或不合法輸出都 fail-closed。"""
    rc, heading, body = _ctl(ctl, "exec", "intervene", "unclassified")
    if rc != 0 or heading != OK_HEADING:
        print('operator audit rejected ' + json.dumps(
            {'rc': rc, 'heading_ok': heading == OK_HEADING}, sort_keys=True), flush=True)
        return False
    lines = _lines(body)
    if not lines or lines[0] != _UNCLASSIFIED_NONE:
        commands = sorted({match.group(1)[:80] for line in lines[1:]
                           if (match := re.search(r'\tcommand=([^\t]+)', line))})
        operations = [{'op_id': line.split('\t', 1)[0],
                       'command': (re.search(r'\tcommand=([^\t]+)', line).group(1)[:80]
                                   if re.search(r'\tcommand=([^\t]+)', line) else None),
                       'flags': (re.search(r'\tflags=([^\t]+)', line).group(1)[:120]
                                 if re.search(r'\tflags=([^\t]+)', line) else None),
                       'candidates': (re.search(r'\tcandidates=([^\t]+)', line).group(1)[:120]
                                      if re.search(r'\tcandidates=([^\t]+)', line) else None)}
                      for line in lines[1:]]
        count = re.match(r'^未分類的營運動作 (\d+) 筆', lines[0]) if lines else None
        print('operator audit shape ' + json.dumps(
            {'line_count': len(lines), 'none_header': bool(lines and lines[0] == _UNCLASSIFIED_NONE),
             'unclassified_count': int(count.group(1)) if count else None,
             'commands': commands, 'operations': operations},
            sort_keys=True), flush=True)
        return False
    if len(lines) == 1:
        return True
    if not _IDLE_HEADER.match(lines[1]):
        print('operator audit shape ' + json.dumps(
            {'line_count': len(lines), 'idle_header': False}, sort_keys=True), flush=True)
        return False
    if len(lines) == 2:
        print('operator audit shape ' + json.dumps(
            {'line_count': len(lines), 'idle_header': True, 'rows_present': False},
            sort_keys=True), flush=True)
        return False
    for line in lines[2:]:
        if not _IDLE_ROW.match(line) or "candidates=" in line:
            print('operator audit shape ' + json.dumps(
                {'line_count': len(lines), 'idle_header': True, 'rows_well_formed': False,
                 'candidate_field': 'candidates=' in line}, sort_keys=True), flush=True)
            return False
    return True


def _unclassified_ops(ctl: str) -> dict[str, str]:
    rc, heading, body = _ctl(ctl, 'exec', 'intervene', 'unclassified')
    lines = _lines(body) if rc == 0 and heading == OK_HEADING else []
    if not lines or lines[0] == _UNCLASSIFIED_NONE:
        return {}
    result = {}
    for line in lines[1:]:
        fields = dict(part.split('=', 1) for part in line.split('\t')[1:] if '=' in part)
        if fields.get('command'):
            result[line.split('\t', 1)[0]] = fields['command']
    return result


def _host_operator_ops() -> dict[str, str] | None:
    """Read only op identities from this run's host audit log, without running its audit CLI."""
    host_root = os.environ.get('THALA_HOST_ROOT')
    path = Path(host_root) / 'audit' / 'ops.jsonl' if host_root else None
    if path is None or not path.is_file():
        return None
    result = {}
    try:
        for line in path.read_text(encoding='utf-8').splitlines():
            row = json.loads(line)
            if not isinstance(row, dict) or not isinstance(row.get('op_id'), str) \
                    or not isinstance(row.get('command'), str):
                raise ValueError('malformed operator action')
            result[row['op_id']] = row['command']
    except (OSError, UnicodeError, json.JSONDecodeError, ValueError) as error:
        raise _Failure('host operator action log 無法唯讀解析：' + str(error)) from None
    return result


def _cleanup_command(ctl: str, args: list[str], command: str):
    """Run one fixture-owned cleanup operation and return only its new audit op ids."""
    before = _host_operator_ops()
    if before is None:
        before = _unclassified_ops(ctl)
    rc, heading, body = _ctl(ctl, *args)
    after = _host_operator_ops()
    if after is None:
        after = _unclassified_ops(ctl)
    owned = {op_id for op_id, actual in after.items()
             if actual == command and op_id not in before}
    print('cleanup action ids ' + json.dumps({
        'command': command, 'before': sorted(before), 'after': sorted(after),
        'owned': sorted(owned)}, sort_keys=True), flush=True)
    return rc, heading, body, owned


def _classify_core_cleanup_ops(ctl: str, claim: str, *, drain_claim: bool = True,
                              owned_ids: set[str] | None = None) -> None:
    """Classify this fixture's own cancel/drain actions; all other actions remain fail-closed."""
    expected = {'exec cancel': {'manual_retry', 'takeover'},
                'exec drain': {'manual_retry'}}
    # Cancel/drain and their classifications each append durable operator actions. Re-read
    # after each batch so actions appended during classification cannot escape the audit.
    for _ in range(4):
        rc, heading, body = _ctl(ctl, "exec", "intervene", "unclassified")
        lines = _lines(body) if rc == 0 and heading == OK_HEADING else []
        if not lines:
            raise _Failure('cleanup operator audit 讀回失敗')
        if lines[0] == _UNCLASSIFIED_NONE:
            return
        found = False
        for line in lines[1:]:
            if _IDLE_HEADER.fullmatch(line) or _IDLE_ROW.fullmatch(line):
                continue
            fields = {}
            parts = line.split('\t')
            for part in parts[1:]:
                if '=' in part:
                    key, value = part.split('=', 1)
                    fields[key] = value
            command = fields.get('command')
            if command not in expected:
                raise _Failure('cleanup operator audit 含非 cancel/drain 動作：' + json.dumps(
                    {'op_id': parts[0], 'command': command,
                     'candidates': fields.get('candidates')}, ensure_ascii=False, sort_keys=True))
            op_id = parts[0]
            if owned_ids is not None and op_id not in owned_ids:
                raise _Failure('cleanup operator audit 含非本 fixture 所有的動作')
            found = True
            candidates = set(filter(None, fields.get('candidates', '').split(',')))
            candidate_shape_ok = ('manual_retry' in candidates and
                                  (command != 'exec cancel' or candidates == expected[command]))
            if not re.fullmatch(r'[A-Za-z0-9][A-Za-z0-9._:-]{0,127}', op_id) or not candidate_shape_ok:
                raise _Failure('cleanup operator audit 的命令或候選種類不符：' +
                              json.dumps({'command': command, 'candidates': sorted(candidates)},
                                         ensure_ascii=False, sort_keys=True))
            classify_args = ['exec', 'intervene', 'unclassified', '--classify', op_id]
            if command == 'exec drain' and drain_claim:
                classify_args += ['--claim', claim]
            classify_args += ['--as', 'manual_retry',
                              '--reason', 'WP18 B-3 已驗證收斂後的 fixture cleanup']
            before_classify = _unclassified_ops(ctl) if owned_ids is not None else {}
            code, result_heading, result_body = _ctl(ctl, *classify_args)
            if code or result_heading != OK_HEADING:
                raise _Failure(f'cleanup operator action {command} 分類失敗：' + json.dumps(
                    {'rc': code, 'heading': result_heading,
                     'op_id': op_id, 'candidates': sorted(candidates),
                     'output': result_body[:800]}, ensure_ascii=False, sort_keys=True))
            if owned_ids is not None:
                after_classify = _unclassified_ops(ctl)
                owned_ids.update(op_id for op_id, action in after_classify.items()
                                 if action in expected and op_id not in before_classify)
        if not found:
            if owned_ids is not None:
                return
            raise _Failure('cleanup operator audit 含非 cancel/drain 動作')
    raise _Failure('cleanup operator audit 在四輪分類後仍未收斂')


def _classify_hot_upgrade_ops(ctl: str, claim: str, *, owned_ids: set[str]) -> None:
    """Classify this fixture's release install/promote/rollback by the frozen map."""
    expected = {'exec release install', 'exec release promote', 'exec release rollback'}
    for _ in range(4):
        rc, heading, body = _ctl(ctl, 'exec', 'intervene', 'unclassified')
        lines = _lines(body) if rc == 0 and heading == OK_HEADING else []
        if not lines:
            raise _Failure('hot upgrade operator audit 讀回失敗')
        if lines[0] == _UNCLASSIFIED_NONE:
            return
        found = False
        for line in lines[1:]:
            if line == _IDLE_HEADER or _IDLE_ROW.fullmatch(line):
                continue
            parts = line.split('\t')
            fields = dict(part.split('=', 1) for part in parts[1:] if '=' in part)
            command, op_id = fields.get('command'), parts[0]
            if command not in expected:
                continue
            if op_id not in owned_ids:
                raise _Failure('hot upgrade operator audit 含非本 fixture 的 release 動作')
            candidates = set(filter(None, fields.get('candidates', '').split(',')))
            if not re.fullmatch(r'[A-Za-z0-9][A-Za-z0-9._:-]{0,127}', op_id) \
                    or candidates != {'manual_git_fix', 'bypass_override'}:
                raise _Failure('hot upgrade release 動作與 command_map/kinds 不符：' + json.dumps(
                    {'command': command, 'candidates': sorted(candidates)}, ensure_ascii=False))
            found = True
            code, result_heading, result_body = _ctl(ctl, 'exec', 'intervene', 'unclassified',
                '--classify', op_id, '--claim', claim, '--as', 'manual_git_fix',
                '--reason', f'WP18 B-3 hot upgrade fixture 已驗證的 {command}')
            if code or result_heading != OK_HEADING:
                raise _Failure(f'hot upgrade operator action {command} 分類失敗：' + json.dumps(
                    {'rc': code, 'heading': result_heading, 'op_id': op_id,
                     'output': result_body[:800]}, ensure_ascii=False))
        if not found:
            return
    raise _Failure('hot upgrade operator audit 在四輪分類後仍未收斂')


def _classify_recovery_ops(ctl: str, claim: str, *, owned_ids: set[str], signoff: str) -> None:
    """Classify this recovery case's approval and runtime retry by the frozen command map."""
    classify_as = {'exec decide': 'final_approval', 'up': 'manual_retry'}
    for _ in range(4):
        rc, heading, body = _ctl(ctl, 'exec', 'intervene', 'unclassified')
        lines = _lines(body) if rc == 0 and heading == OK_HEADING else []
        if not lines:
            raise _Failure('recovery operator audit 讀回失敗')
        if lines[0] == _UNCLASSIFIED_NONE:
            return
        found = False
        for line in lines[1:]:
            parts = line.split('\t')
            fields = dict(part.split('=', 1) for part in parts[1:] if '=' in part)
            command, op_id = fields.get('command'), parts[0]
            if command not in classify_as or op_id not in owned_ids:
                continue
            found = True
            kind = classify_as[command]
            candidates = set(filter(None, fields.get('candidates', '').split(',')))
            if not re.fullmatch(r'[A-Za-z0-9][A-Za-z0-9._:-]{0,127}', op_id) or kind not in candidates:
                raise _Failure('recovery operator action 與 command_map/kinds 不符：' + json.dumps(
                    {'command': command, 'candidates': sorted(candidates)}, ensure_ascii=False))
            classify_args = ['exec', 'intervene', 'unclassified', '--classify', op_id]
            if command == 'up':
                classify_args += ['--claim', claim]
            classify_args += ['--as', kind]
            if kind == 'final_approval':
                classify_args += ['--signoff', signoff]
            classify_args += ['--reason', f'WP18 B-3 fixture 已驗證的 {command}']
            before_classify = _unclassified_ops(ctl)
            code, result_heading, result_body = _ctl(ctl, *classify_args)
            if code or result_heading != OK_HEADING:
                raise _Failure(f'recovery operator action {command} 分類失敗：' + json.dumps(
                    {'rc': code, 'heading': result_heading, 'op_id': op_id,
                     'kind': kind, 'output': result_body[:800]}, ensure_ascii=False))
            after_classify = _unclassified_ops(ctl)
            owned_ids.update(op for op, actual in after_classify.items()
                             if actual in classify_as and op not in before_classify)
        if not found:
            return
    raise _Failure('recovery operator audit 在四輪分類後仍未收斂')


def _apply_convergence(ctl: str, lost_jobs: int, *, ready: bool,
                       before_operator_audit=None) -> tuple[dict, str | None]:
    """情境自己的檢查與 exit-gate 都已通過才讀 witness／ops。否則沿用未查核的紀錄。"""
    if not ready:
        return dict(NO_FACTS, lost_jobs=lost_jobs), None
    facts = {"lost_jobs": lost_jobs, "witness_consistent": _witness_consistent(ctl)}
    if facts["witness_consistent"] and before_operator_audit is not None:
        try:
            before_operator_audit()
        except (_Failure, OSError, subprocess.SubprocessError) as error:
            facts["operator_audit_clean"] = False
            return facts, str(error)
    facts["operator_audit_clean"] = _operator_audit_clean(ctl)
    if facts["lost_jobs"] == 0 and facts["witness_consistent"] and facts["operator_audit_clean"]:
        return facts, None
    return facts, "收斂檢查未通過"


def _job_rows(data: dict) -> list:
    """一次 readback 的 job 列；INJ-04／05 的 readback 依 claim 分在 members 底下。"""
    return [row for member in data.get("members", [data]) for row in member["jobs"]]


def _tamper_lost_job(expected: dict) -> None:
    """F-INJ-11 反例：只在 fixture 設定時，於注入後讀回前直連 sqlite 刪一筆注入前就有的 job 列。不是 CLI 旗標。

    jobs_no_delete（V1）擋 DELETE，所以在同一 transaction 內拿掉再原樣建回。
    """
    if os.environ.get("THALA_M5_INJ11_TAMPER") != "job":
        return
    container = os.environ.get("THALA_CONTAINER", "")
    if not re.fullmatch(r"[A-Za-z0-9][A-Za-z0-9_.-]{0,80}", container):
        raise _Failure("job 直連刪列缺少容器")
    script = (
        "import sqlite3, sys\n"
        "db = sqlite3.connect('/state/state.db', isolation_level=None)\n"
        "db.execute('BEGIN IMMEDIATE')\n"
        "sql, = db.execute(\"SELECT sql FROM sqlite_master WHERE name = 'jobs_no_delete'\").fetchone()\n"
        "db.execute('DROP TRIGGER jobs_no_delete')\n"
        "cur = db.execute('DELETE FROM jobs WHERE job_id = ? AND attempt = ?', (sys.argv[1], int(sys.argv[2])))\n"
        "if cur.rowcount != 1:\n"
        "    raise SystemExit(2)\n"
        "db.execute(sql)\n"
        "db.execute('COMMIT')\n"
    )
    job, attempt = min(expected)
    result = subprocess.run(
        ["docker", "exec", "-i", "--user", "0", container, "python3", "-I", "-c", script, job, str(attempt)],
        stdin=subprocess.DEVNULL, capture_output=True, check=False, timeout=30)
    if result.returncode:
        raise _Failure("job 直連刪列失敗")
    print("OK jobs 刪列完成", flush=True)


def _lost_jobs(before, read_after) -> tuple[list, str | None]:
    """F-INJ-11 丟 job：注入前 readback 有、注入後讀回沒有的 (job, attempt)，每筆回傳所屬 claim。

    before 為 None＝沒有注入，不讀回。讀不回來就無法證明 job 還在：全數計入並回報失敗，不能當 0。
    此時情境已結束、JSONL 還沒寫，任何例外都收斂成這筆失敗紀錄。
    """
    if before is None:
        return [], None
    expected = {(row["job_id"], row["attempt"]): row["claim_id"] for row in _job_rows(before)}
    try:
        _tamper_lost_job(expected)
        current = {(row["job_id"], row["attempt"]) for row in _job_rows(read_after())}
    except Exception as error:  # 含 INJ-09 helpers 另載模組的 _Failure
        return list(expected.values()), f"注入後 job 集合讀回失敗：{error}"
    return [claim for key, claim in expected.items() if key not in current], None


def _claim_view(status: dict, claim: str):
    for view in status["claims"]:
        if isinstance(view, dict) and view.get("claim") == claim:
            return view
    return None


def _inj02_converged(readback: dict, drain: dict) -> bool:
    """Use durable closure and drain facts, while requiring every owned job collected."""
    jobs = readback.get("jobs", [])
    return (readback.get("closure") == "reject"
            and bool(jobs)
            and all(row.get("state") == "terminal" and row.get("terminal_collected") == 1
                    for row in jobs)
            and drain.get("active_jobs") == 0
            and drain.get("pending_git_operations") == 0)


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
    # Persona-only readback for the generic orchestration tests; INJ-01 uses
    # _core_builder plus trial reservation audit before destructive injection.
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
    input = freeze.get("measurement_input")
    if not isinstance(input, dict):
        raise _Failure("凍結缺少 measurement_input")
    manifest_path = directory / "manifest.json"
    manifest = _read_json(manifest_path) if manifest_path.exists() else {}
    return Bundle(Path(host_root), freeze, signoffs, input, manifest)


def _active_freeze(ctl: str):
    rc, heading, body = _ctl(ctl, "exec", "trial", "freeze", "status")
    lines = [line for line in _lines(body) if line == "none" or line.startswith("freeze=")]
    if rc != 0 or heading != OK_HEADING or len(lines) != 1:
        raise _Failure("凍結狀態讀回失敗")
    if lines[0] == "none":
        return None
    return lines[0].split()[0][len("freeze="):]


def _ensure_intake_open(ctl: str) -> None:
    rc, heading, _ = _ctl(ctl, "exec", "intake", "open")
    if rc != 0 or heading != OK_HEADING:
        raise _Failure("intake 開啟失敗")

    def read_gates() -> list[dict]:
        runtime = _status(ctl).get("runtime")
        gates = runtime.get("gates") if isinstance(runtime, dict) else None
        if not isinstance(gates, list) or any(not isinstance(gate, dict) for gate in gates):
            raise _Failure("intake／drain 閘門讀回失敗")
        return gates

    gates = read_gates()
    if any(gate.get("reason") == "drain" and gate.get("closed_seq") is None for gate in gates):
        rc, heading, _ = _ctl(ctl, "exec", "drain", "--reopen", "--reason", "operator")
        if rc != 0 or heading != OK_HEADING:
            raise _Failure("drain 閘門依正式流程重開失敗")
        gates = read_gates()
    if any(gate.get("reason") in ("intake_closed", "drain") and gate.get("closed_seq") is None
           for gate in gates):
        raise _Failure("intake／drain 閘門讀回仍為關閉")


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
    if fake:
        _ensure_intake_open(ctl)


def _open_lane(ctl: str, bundle: Bundle, scenario: str, run_id: str) -> str:
    if os.environ.get('THALA_M5_TEST_IMAGE') and scenario in (
            'INJ-01', 'INJ-02', 'INJ-03', 'INJ-04', 'INJ-05', 'INJ-06',
            'INJ-07', 'INJ-08', 'INJ-10'):
        container = _ci_test_container(precondition_only=True)
        if container is not None and not _t0_injection():
            _container(container, 'seed-gate', {}, support=INJECTION_SUPPORT)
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


def _fi_models(bundle, scenario, provider_control=False):
    data = bundle.measurement_input or bundle.freeze["measurement_input"]
    harness = "pi" if scenario == "INJ-05" and not provider_control else "claude"
    role = "control" if provider_control else "primary"
    configured = (bundle.manifest or {}).get("fi_routes", {}).get(scenario, {}).get(role)
    if configured is None:
        builders = [m for m in data["builders"] if m["harness"] == harness]
        reviewers = [m for m in data["reviewers"] if m["harness"] == "claude"]
        if not builders or not reviewers:
            raise _Failure("FI 缺少已凍結角色")
        configured = [builders[0], reviewers[0]]
    tiers = {(e["agent_model"]["harness"], e["agent_model"]["model"]): int(e["tier"].removeprefix("tier")) for e in data["tier_set"]["entries"]}
    if not isinstance(configured, list) or len(configured) != 2 or not all(isinstance(model, dict) for model in configured):
        raise _Failure("FI 路由必須有一位 builder 與一位 reviewer")
    builder, reviewer = configured
    if builder.get("harness") != harness or reviewer.get("harness") != "claude":
        raise _Failure("FI 此情境僅支援指定 builder harness 與 Claude reviewer")
    key = lambda m: (m["harness"], m["model"])
    if builder not in data["builders"] or reviewer not in data["reviewers"] or key(builder) == key(reviewer) or tiers[key(reviewer)] <= tiers[key(builder)]:
        raise _Failure("FI 角色／tier 不符凍結")
    return configured


def _fi_model(harness, role="builders", scenario=None, provider_control=False):
    bundle = _load_bundle(True)
    if scenario is None:
        scenario = "INJ-05" if harness == "pi" or provider_control else ("INJ-02" if role == "reviewers" else "INJ-01")
    models = _fi_models(bundle, scenario, provider_control)
    model = models[1 if role == "reviewers" else 0]
    if model["harness"] != harness:
        raise _Failure("FI 情境的 harness 不符已支援的執行路徑")
    return model["model"]


def _submit_claim(ctl: str, bundle: Bundle, scenario: str, lane: str, run_id: str, *, provider_control=False) -> str:
    claim = f"inject-{scenario.lower()}-{run_id}"
    record = _read_json(CLAIM_TEMPLATE)
    try:
        record["claim"] = claim
        record["issue"] = f"inject/{scenario}"
        record["repo"] = bundle.freeze["target_repo"]
        record["target_branch"] = bundle.freeze["inject_branch"]
        record["spec"]["id"] = f"spec-{claim}"
        if scenario in ("INJ-01", "INJ-02", "INJ-03", "INJ-04", "INJ-05", "INJ-06", "INJ-07", "INJ-08", "INJ-09", "INJ-10"):
            record["spec"]["goal"] = claim
            if "create_candidate_ref" not in record["authorization"]["allowed_git_operations"]:
                record["authorization"]["allowed_git_operations"].append("create_candidate_ref")
        route_models = _fi_models(bundle, scenario, provider_control)
        record["authorization"]["allowed_agent_models"] = route_models
        record["authorization"]["api_fallback"] = "allowed_after_subscriptions"
        record["spec"]["jev_fields"]["agent_model_context"] = route_models
        if scenario in ("INJ-02", "INJ-03"):
            # Workspace capacity is derived from this authorization limit; keep
            # four sequential stage worktrees while the runtime config stays serial.
            record["authorization"]["max_concurrent_jobs_global"] = 4
            record["authorization"]["max_concurrent_jobs_per_subscription"] = 1
        if scenario == "INJ-09":
            record["authorization"]["allowed_git_operations"] = ["form_ship_candidate","merge","resync","create_candidate_ref","delete_branch"]
            record["spec"]["acceptance_criteria"].append(dict(id="AC-3",statement="integration gate passes",verification={"machine_gate":{"gate":"integration"}},gherkin=[]))
        if scenario == "INJ-05":
            record["authorization"].update(max_concurrent_jobs_global=2,
                                           max_concurrent_jobs_per_subscription=2)
            record["spec"]["scope"] = "one fake provider job on the inject branch; never pushed"
        if scenario == "INJ-04":
            record["authorization"]["max_concurrent_jobs_global"] = 3
            record["authorization"]["max_concurrent_jobs_per_subscription"] = 3
        if scenario == "INJ-03":
            record["authorization"]["allowed_git_operations"] = ["form_ship_candidate", "merge", "create_candidate_ref", "delete_branch"]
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
    last_status = None
    while True:
        last_status = _status(ctl)
        if scenario.precondition(Readback(ctl, claim, last_status)):
            return True
        if time.monotonic() >= deadline:
            view = _claim_view(last_status, claim) if isinstance(last_status, dict) else None
            runtime = last_status.get('runtime', {}) if isinstance(last_status, dict) else {}
            agents = runtime.get('agents', []) if isinstance(runtime, dict) else []
            summary = {
                'claim': {'closed': view.get('closed'), 'lane': view.get('lane'),
                          'running_jobs': view.get('running_jobs')} if isinstance(view, dict) else None,
                'active_jobs': last_status.get('active_jobs') if isinstance(last_status, dict) else None,
                'agents': [{'harness': (row.get('agent_model') or {}).get('harness'),
                            'model': (row.get('agent_model') or {}).get('model'),
                            'decision': row.get('decision'),
                            'login': (row.get('discovery') or {}).get('login')}
                           for row in agents if isinstance(row, dict)],
            }
            print('precondition readback ' + json.dumps(summary, ensure_ascii=False), flush=True)
            return False
        time.sleep(POLL_INTERVAL_S)


# Implemented injections use only the ci-test harness. Product state is always read-only here.
INJECTION_SUPPORT = CLAIM_TEMPLATE.with_name('injection.py')
PROVIDER_SUPPORT = CLAIM_TEMPLATE.with_name('provider_config.py')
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


WORKTREE_EXEC_PASS_PROBE = (
    'import sys\n'
    'sys.modules["m5_inj_candidate"] = sys.modules["__main__"]\n'
)


def _injection_plan(claim):
    plan = _read_json(CLAIM_TEMPLATE.parent.parent / 'wp9-plan.json')
    plan.update(claim=claim, id='plan-' + claim,
                required_closing_operations=['create_candidate_ref'])
    plan['gate_pins'] = [p for p in plan['gate_pins'] if p['gate'] == 'unit']
    plan['acceptance_mapping'].pop('AC-3')
    plan['stages'] = [stage for stage in plan['stages'] if stage['id'] != 'integration-gate']
    if _t0_injection():
        # Bind the planner response to this run's actual J2 skill generation.
        container = os.environ['THALA_CONTAINER']
        result = subprocess.run(['docker', 'exec', '--user', '0', container, 'cat',
                                 '/claim/m5-t0/plans/m5-t0-cohort-1.json'],
                                capture_output=True, check=True, timeout=30)
        current = json.loads(result.stdout)
        plan['skill_list_digest'] = current['skill_list_digest']
        plan['workflow'] = current['workflow']
    return plan


def _t0_injection() -> bool:
    run_id = os.environ.get('THALA_M5_T0_RUN_ID')
    if run_id is None:
        return False
    if not RUN_ID.fullmatch(run_id) or os.environ.get('THALA_CONTAINER') != f'thala-m5-t0-{run_id}-runtime':
        raise _Failure('T0 fault 必須指向本 run 的獨立 runtime')
    return True


def _injection_source(support):
    source = support.read_text()
    if support == INJECTION_SUPPORT and _t0_injection():
        # Only the harness fixture's transport changes. The real mismatch,
        # history-only acceptance and convergence oracle are unchanged.
        old = "assert wrapper == ROOT / 'claude',"
        restore = "    wrapper = ROOT / 'claude'\n"
        if source.count(old) != 1 or source.count(restore) != 1:
            raise _Failure('T0 injection fixture wrapper contract changed')
        source = source.replace(old, "assert wrapper == Path('/claim/m5-t0/bin/claude'),")
        source = source.replace(restore, "    wrapper = Path('/claim/m5-t0/bin/claude')\n")
    return source


def _ci_test_container(*, precondition_only=False):
    container = os.environ.get('THALA_CONTAINER', 'thala-runtime')
    result = subprocess.run(['docker', 'inspect', container], capture_output=True, check=False,
                            stdin=subprocess.DEVNULL, timeout=30)
    try:
        flavor = json.loads(result.stdout)[0]['Config']['Labels']['thala.flavor']
    except (ValueError, KeyError, IndexError, TypeError):
        raise _Failure('ci-test 容器讀回失敗') from None
    if not result.returncode and precondition_only and flavor == 'ci-release':
        return None  # F-INJ-12 observes only; never installs a shim or injects.
    if result.returncode or flavor != 'ci-test':
        raise _Failure('注入只允許 ci-test 容器')
    return container


def _container(container, operation, value, *, support=INJECTION_SUPPORT):
    result = subprocess.run(['docker', 'exec', '-i', '--user', '0', container,
                             'python3', '-I', '-c', _injection_source(support), operation],
                            input=json.dumps(value).encode(), capture_output=True, check=False, timeout=30)
    if result.returncode:
        # Keep container-side fixture failures actionable without echoing the
        # submitted payload, environment, or arbitrary subprocess output.
        detail = next((line.strip() for line in reversed(result.stderr.decode(
            'utf-8', errors='replace').splitlines())
            if re.match(r'^(?:AssertionError|OSError|PermissionError|ProcessLookupError|'
                        r'FileNotFoundError|KeyError|TypeError|ValueError|RuntimeError)(?::|$)',
                        line.strip())), '')
        if operation == 'kill-core' and not detail:
            tail = result.stderr.decode('utf-8', errors='replace').strip().splitlines()[-1:]
            detail = tail[0][:240] if tail else f'exit={result.returncode}, stderr empty'
        suffix = f'：{detail[:240]}' if detail else f'（exit={result.returncode}）'
        raise _Failure(f'注入 {operation} 失敗{suffix}')
    try:
        body = json.loads(result.stdout)
    except ValueError:
        raise _Failure(f'注入 {operation} 輸出無法判讀') from None
    if not isinstance(body, dict):
        raise _Failure(f'注入 {operation} 輸出無法判讀')
    return body


def _trial_usage_diagnostic(container):
    """Read-only fake-runtime summary for post-freeze envelope attribution failures."""
    source = r'''import json, sqlite3
db = sqlite3.connect('file:/state/state.db?mode=ro', uri=True, timeout=5)
db.row_factory = sqlite3.Row
freeze = db.execute('SELECT installed_seq FROM measurement_freezes ORDER BY installed_seq DESC LIMIT 1').fetchone()
rows = []
if freeze:
 for row in db.execute(
     'SELECT j.claim_id,j.job_id,j.attempt,j.persona,j.agent_harness AS job_harness,j.agent_model AS job_model,'
     'u.agent_harness AS usage_harness,u.agent_model AS usage_model,u.source,r.profile,'
     'u.input_tokens,u.output_tokens,u.cache_read_tokens,u.cache_write_tokens '
     'FROM job_usage u JOIN jobs j USING(job_id,attempt) '
     'LEFT JOIN job_api_reservations r USING(job_id,attempt) '
     'WHERE j.created_seq>? ORDER BY j.created_seq', (freeze['installed_seq'],)):
  rows.append(dict(row))
print(json.dumps(rows, separators=(',',':')))
'''
    try:
        result = subprocess.run(['docker', 'exec', '--user', '0', container,
                                 'python3', '-I', '-c', source], capture_output=True,
                                check=False, timeout=15)
        if result.returncode:
            return {'unavailable': True}
        rows = json.loads(result.stdout)
        return rows if isinstance(rows, list) else {'unavailable': True}
    except (OSError, subprocess.TimeoutExpired, ValueError):
        return {'unavailable': True}


def _injection_job(scenario, claim, status, data):
    view = _claim_view(status, claim)
    running = view.get('running_jobs', []) if view else []
    if scenario == 'INJ-10':
        reviewers = [j for j in data.get('jobs', [])
                     if j.get('claim_id') == claim and j.get('persona') == 'reviewer'
                     and (j.get('agent_harness'), j.get('agent_model')) != ('local', 'gate')]
        # A local/gate reviewer is the candidate-test job under test, so it must
        # remain launched with its lease held. Any separate model reviewer must
        # already be durably collected before the fixture enters the fence.
        if any(j.get('state') != 'terminal' or j.get('terminal_collected') != 1
               or {'job': j.get('job_id'), 'attempt': j.get('attempt')} in running
               for j in reviewers):
            return None
    for job in data.get('jobs', []):
        if job.get('claim_id') != claim or job.get('state') != 'launched' \
                or {'job': job['job_id'], 'attempt': job['attempt']} not in running:
            continue
        if scenario == 'INJ-06' and job.get('persona') == 'builder' \
                and (job.get('agent_harness'), job.get('agent_model')) == ('claude', _fi_model('claude', scenario=scenario)):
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


def _precondition_diagnostic(scenario, claim, status, data):
    """Bounded fake-fixture facts for explaining why an injection never became safe."""
    view = _claim_view(status, claim) or {}
    jobs = []
    results = []
    members = data.get('members') if isinstance(data, dict) else None
    sources = members if isinstance(members, list) else [data]
    for source in sources:
        if not isinstance(source, dict):
            continue
        for job in source.get('jobs', []):
            if not isinstance(job, dict) or job.get('claim_id') not in (None, claim):
                continue
            key = f"{job.get('job_id')}@{job.get('attempt')}"
            log = source.get('logs', {}).get(key, '')
            runner_errors = [re.sub(r"/(?:home|tmp|claim)/[^\s:'\"]+", '<path>', line)[:400]
                             for line in log.splitlines()
                             if any(marker in line for marker in
                                    ('Traceback', 'runner failed:', 'runner result:',
                                     'WorktreeExec', 'Error:', 'Exception:'))][-8:]
            jobs.append({k: job.get(k) for k in ('claim_id', 'job_id', 'attempt', 'persona',
                         'agent_harness', 'agent_model', 'state', 'terminal_collected',
                         'expected_build_id', 'failure_class')}
                        | {'running': {'job': job.get('job_id'), 'attempt': job.get('attempt')}
                                      in view.get('running_jobs', []),
                           'fixture_lines': [line[:200] for line in log.splitlines()
                                             if line.startswith('M5 INJ-')],
                           'runner_errors': runner_errors})
        for row in source.get('results', []):
            if isinstance(row, dict) and row.get('claim_id') in (None, claim):
                results.append({'job_id': row.get('job_id'), 'attempt': row.get('attempt'),
                                'outcome': row.get('outcome'), 'acceptance': row.get('acceptance'),
                                'failure_class': row.get('failure_class'), 'terminal_exit': row.get('terminal_exit'),
                                'mismatch_json': (row.get('mismatch_json') or '')[:1000]})
    return {
        'scenario': scenario,
        'claim': {'closed': view.get('closed'), 'lane': view.get('lane'),
                  'running_jobs': view.get('running_jobs'),
                  'pending_answers': view.get('pending_answers')},
        'active_jobs': status.get('active_jobs'),
        'gates': [{'reason': row.get('reason'), 'origin': row.get('origin'),
                   'open': row.get('closed_seq') is None}
                  for row in (status.get('runtime') or {}).get('gates', [])
                  if isinstance(row, dict)],
        'jobs': jobs,
        'results': results,
        'leases': [{'pool': row.get('pool'), 'job_id': row.get('job_id'),
                    'attempt': row.get('attempt'), 'released': row.get('released_seq') is not None}
                   for row in data.get('leases', []) if isinstance(row, dict)],
        'member_count': len(members) if isinstance(members, list) else None,
        'operations': [{'kind': row.get('kind'), 'result_kind': row.get('result_kind'),
                        'claim_id': row.get('claim_id')}
                       for row in data.get('git_operations', []) if isinstance(row, dict)],
    }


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


def _release_command_owned(ctl, args, command, owned_ids, *, require_owned=False):
    before = _host_operator_ops()
    if before is None:
        if not require_owned:
            _release_command(ctl, *args)
            return
        before = _unclassified_ops(ctl)
    _release_command(ctl, *args)
    after = _host_operator_ops()
    if after is None:
        after = _unclassified_ops(ctl)
    added = {op_id for op_id, actual in after.items()
             if actual == command and op_id not in before}
    if len(added) != 1:
        raise _Failure('release 操作的 owned op-id 數量不符：' + json.dumps(
            {'command': command, 'count': len(added), 'before': sorted(before),
             'after': sorted(after)}, ensure_ascii=False))
    owned_ids.update(added)


def _wait_build(container, value, expected, operation='build-state'):
    deadline = time.monotonic() + CONVERGENCE_TIMEOUT_S
    while True:
        state = _container(container, operation, value)
        if state.get('healthy') is True and state.get('build') == expected:
            return
        if time.monotonic() >= deadline:
            raise _Failure('Core build／release 尚未收斂')
        time.sleep(POLL_INTERVAL_S)


def _provider_members(data, claim, control, lane):
    members=data.get('members',[])
    if len(members)!=2 or {m.get('claim') for m in members}!={claim,control}:
        return None
    if any(m.get('lane')!=lane or m.get('target')!='m5-inject' for m in members):
        return None
    return tuple(next(m for m in members if m['claim']==c) for c in (claim,control))


def _provider_ready(data, status, claim, control, lane):
    members=_provider_members(data,claim,control,lane)
    if members is None:
        return None
    jobs=[]
    for member,expected in zip(members,(('pi',_fi_model('pi',scenario='INJ-05')),('claude',_fi_model('claude',scenario='INJ-05',provider_control=True)))):
        view=_claim_view(status,member['claim'])
        if not view or view.get('lane')!=lane or view.get('closed') is not False:
            return None
        matches=[j for j in member.get('jobs',[]) if j.get('claim_id')==member['claim']
                 and j.get('state')=='launched' and j.get('persona')=='builder'
                 and (j.get('agent_harness'),j.get('agent_model'))==expected
                 and {'job':j['job_id'],'attempt':j['attempt']} in view.get('running_jobs',[])
                 and f"M5 INJ-05 ready {j['job_id']}@{j['attempt']}" in
                     member.get('logs',{}).get(f"{j['job_id']}@{j['attempt']}",'').splitlines()]
        if len(matches)!=1:
            return None
        jobs.append(matches[0])
    job=jobs[0]
    if not any((r.get('job_id'),r.get('attempt'),r.get('profile'))==
               (job['job_id'],job['attempt'],_fi_profile()['profile']) for r in members[0].get('api',[])):
        return None
    return jobs


def _provider_failed(member, job):
    key=(job['job_id'],job['attempt'])
    return (any((j.get('job_id'),j.get('attempt'),j.get('claim_id'),j.get('agent_harness'),j.get('agent_model'))==
                (*key,job['claim_id'],'pi',_fi_model('pi')) for j in member.get('jobs',[]))
            and any((r.get('job_id'),r.get('attempt'),r.get('outcome'),r.get('failure_class'),
                     r.get('acceptance'),r.get('terminal_exit'))==
                    (*key,'failed','executor_config','applied',78) for r in member.get('results',[]))
            and f'M5 INJ-05 corrupt {key[0]}@{key[1]}' in
                member.get('logs',{}).get(f'{key[0]}@{key[1]}','').splitlines())


def _provider_progress_facts(member, job):
    key=(job['job_id'],job['attempt'])
    evidence = [e for e in member.get('evidence',[]) if e.get('claim_id')==job['claim_id']
                and e.get('accepted')==1 and e.get('producer_kind')=='gate'
                and e.get('subject_kind')=='candidate' and e.get('gate_identity')
                and e.get('verdict')=='pass'
                and any((j.get('job_id'),j.get('attempt'),j.get('claim_id'),j.get('agent_harness'),j.get('agent_model'))==
                        (e.get('origin_job_id'),e.get('origin_attempt'),job['claim_id'],'local','gate')
                        for j in member.get('jobs',[]))]
    return {
        'no_failed_results': not any(r.get('outcome')=='failed' for r in member.get('results',[])),
        'builder_completed': any((r.get('job_id'),r.get('attempt'),r.get('outcome'),r.get('failure_class'),
                                  r.get('acceptance'),r.get('terminal_exit'))==
                                 (*key,'completed',None,'applied',0) for r in member.get('results',[])),
        'accepted_candidate_gate': bool(evidence),
    }


def _provider_progress(member, job):
    # Require the control builder to finish and produce accepted candidate-gate evidence.
    return all(_provider_progress_facts(member, job).values())


def _run_provider_corruption(args, ctl):
    if not args.fake:
        print('FAILED INJ-05 注入只允許 --fake',file=sys.stderr)
        return 4
    bundle=_load_bundle(True)
    container=_ci_test_container()
    if any(not c.get('closed',False) for c in _status(ctl)['claims']):
        raise _Failure('注入的 drain 前置要求沒有其他 active claim')
    if bundle.freeze['inject_branch']!='m5-inject':
        raise _Failure('INJ-05 target 必須為 m5-inject')
    _ensure_freeze(ctl,bundle,True)
    lane=_open_lane(ctl,bundle,'INJ-05',args.run_id)
    claim='inject-inj-05-'+args.run_id
    control=claim+'-claude'
    value=dict(scenario='INJ-05',claim=claim,control=control,plan=_injection_plan(claim),
               plans={claim:_injection_plan(claim),control:_injection_plan(control)},
               probe=WORKTREE_EXEC_PASS_PROBE,material_source=INJECTION_SUPPORT.read_text(),
               pi_model=_fi_models(bundle,'INJ-05')[0]['model'], pi_profile=_fi_profile(),
               wrapper_source=Path(__file__).resolve().parents[1].joinpath('harness/pi-wrapper.sh').read_text())
    installed,met,injected,converged,failure,before=False,False,0,None,None,None
    owned_cleanup_ops:set[str]=set()
    def call(operation):
        return _container(container,operation,value,support=PROVIDER_SUPPORT)
    try:
        call('install')
        installed=True
        _submit_claim(ctl,bundle,'INJ-05',lane,args.run_id)
        _submit_claim(ctl,bundle,'INJ-05',lane,args.run_id+'-claude',provider_control=True)
        deadline=time.monotonic()+PRECONDITION_TIMEOUT_S
        while True:
            before=call('readback')
            status=_status(ctl)
            jobs=_provider_ready(before,status,claim,control,lane)
            if jobs:
                break
            if time.monotonic()>=deadline:
                print('INJ-05 precondition summary ' + json.dumps({
                    'primary': _precondition_diagnostic('INJ-05', claim, status, before),
                    'control': _precondition_diagnostic('INJ-05', control, status, before),
                }, ensure_ascii=False, sort_keys=True), flush=True)
                raise _Failure('precondition 未滿足，未注入')
            time.sleep(POLL_INTERVAL_S)
        value['job']=f"{jobs[0]['job_id']}@{jobs[0]['attempt']}"
        met=True
        call('corrupt')
        injected=int(time.time())
        deadline=time.monotonic()+CONVERGENCE_TIMEOUT_S
        released=False
        while True:
            members=_provider_members(call('readback'),claim,control,lane)
            if members and _provider_failed(members[0],jobs[0]):
                if not released:
                    call('release-control')
                    released=True
                    deadline=time.monotonic()+CONVERGENCE_TIMEOUT_S
                    continue
                elif _provider_progress(members[1],jobs[1]):
                    converged=int(time.time())
                    break
            if time.monotonic()>=deadline:
                status=_status(ctl)
                current=members or _provider_members(call('readback'),claim,control,lane)
                print('INJ-05 convergence summary ' + json.dumps({
                    'released_control': released,
                    'primary_failed': bool(current and _provider_failed(current[0],jobs[0])),
                    'control_progress': (_provider_progress_facts(current[1],jobs[1])
                                         if current else None),
                    'primary': _precondition_diagnostic('INJ-05',claim,status,
                        {'members':list(current)} if current else {}),
                    'control': _precondition_diagnostic('INJ-05',control,status,
                        {'members':list(current)} if current else {}),
                }, ensure_ascii=False, sort_keys=True), flush=True)
                raise _Failure('provider 隔離或 job 收斂未通過')
            time.sleep(POLL_INTERVAL_S)
    except (_Failure,OSError,ValueError,KeyError,TypeError,subprocess.SubprocessError) as error:
        failure=str(error)
    finally:
        if installed:
            try:
                call('restore')
            except (_Failure,OSError,subprocess.SubprocessError) as error:
                failure=str(error)
    if converged is not None and failure is None:
        try:
            closure=_provider_members(call('readback'),claim,control,lane)
            for own in (claim,control):
                member=next((row for row in closure or () if row.get('claim')==own),None)
                if member is None:
                    raise _Failure('注入 claim durable 結案讀回失敗')
                if member.get('closed') is True:
                    continue  # The control claim can complete naturally after its gate.
                rc,heading,_,cancel_ops=_cleanup_command(
                    ctl,['exec','cancel',own,'--reason','故障注入 job 收斂已驗證'],'exec cancel')
                owned_cleanup_ops.update(cancel_ops)
                if rc or heading!=OK_HEADING:
                    # Core may have closed it between the readback and cancel.
                    latest=_provider_members(call('readback'),claim,control,lane)
                    member=next((row for row in latest or () if row.get('claim')==own),None)
                    if not member or member.get('closed') is not True:
                        raise _Failure('注入 claim 結案失敗')
            deadline=time.monotonic()+CONVERGENCE_TIMEOUT_S
            while True:
                drain_status=_drain_status(ctl)
                closure=_provider_members(call('readback'),claim,control,lane)
                closed=bool(closure) and all(member.get('closed') is True and all(
                    job.get('state')=='terminal' and job.get('terminal_collected')==1
                    for job in member.get('jobs',[])) for member in closure)
                if drain_status['active_jobs']==0 and closed and _verdict(ctl)=='pass':
                    break
                if time.monotonic()>=deadline:
                    status=_status(ctl)
                    print('INJ-05 closure summary ' + json.dumps({
                        'status_active_jobs':status.get('active_jobs'),
                        'drain_active_jobs':drain_status.get('active_jobs'),
                        'status_claims':[dict(claim=own,
                            closed=(_claim_view(status,own) or {}).get('closed'),
                            view_stale=(_claim_view(status,own) or {}).get('view_stale'))
                            for own in (claim,control)],
                        'durable_claims':[dict(claim=member.get('claim'),closed=member.get('closed'),
                            jobs=[dict(job=job.get('job_id'),state=job.get('state'),
                                       terminal_collected=job.get('terminal_collected'))
                                  for job in member.get('jobs',[])]) for member in closure or []],
                        'exit_gate':_verdict(ctl),
                    }, ensure_ascii=False, sort_keys=True), flush=True)
                    raise _Failure('注入 claim 尚未結案／收取')
                time.sleep(POLL_INTERVAL_S)
        except (_Failure,OSError,subprocess.SubprocessError) as error:
            failure=str(error)
    rc,heading,_,drain_ops=_cleanup_command(
        ctl,['exec','drain','--reason','operator'],'exec drain')
    owned_cleanup_ops.update(drain_ops)
    if rc or heading!=OK_HEADING:
        failure=failure or 'drain 未完成'
    try:
        _classify_core_cleanup_ops(ctl,claim,owned_ids=owned_cleanup_ops)
    except (_Failure,OSError,subprocess.SubprocessError) as error:
        failure=failure or str(error)
    gate=_verdict(ctl)
    lost,read_failure=_lost_jobs(before if met else None,lambda:call('readback'))
    failure=failure or read_failure
    facts, audit_failure = _apply_convergence(ctl, len(lost), ready=not failure and gate == 'pass')
    if audit_failure:
        failure = failure or audit_failure
    _append(args.out,args.run_id,_record(args.run_id,CASES['INJ-05'],lane,claim,
                                       injected,met,converged,gate,facts))
    if failure or gate!='pass':
        print('FAILED INJ-05 '+(failure or 'exit-gate 未通過')+'，現場已保留',file=sys.stderr)
        return 3 if not met and failure=='precondition 未滿足，未注入' else 4
    print('OK INJ-05 provider 隔離與 Claude job 收斂')
    return 0


T0_FAULT_IDLE_READBACK = """import json,sqlite3,sys
with sqlite3.connect('file:'+sys.argv[1]+'?mode=ro',uri=True) as db:
    print(json.dumps({
        'active_claims':[r[0] for r in db.execute(
            'SELECT claim_id FROM claims WHERE closure_kind IS NULL AND claim_id <> ? ORDER BY claim_id',
            (sys.argv[2],))],
        'uncollected_jobs':[list(r) for r in db.execute(
            \"SELECT job_id,attempt FROM jobs WHERE claim_id <> ? AND (state <> 'terminal' OR terminal_collected <> 1) ORDER BY job_id,attempt\",
            (sys.argv[2],))]}))
"""


def _injection_runtime_idle(ctl, container, claim):
    status = _status(ctl)
    projected = [row.get('claim') for row in status['claims']
                 if not row.get('closed', False) and row.get('claim') != claim]
    if not _t0_injection():
        return not projected
    # A shared T0 run already has closed cohort/coverage projections. Read the
    # same runtime's durable closure and job facts; never reopen/cancel those
    # claims or relax the precondition for an actually active claim/job.
    run_id = os.environ['THALA_M5_T0_RUN_ID']
    host = Path(os.environ['THALA_HOST_ROOT'])
    if not host.is_absolute() or host.name != 'host' or host.parent.name != 'thala-m5-t0-'+run_id:
        raise _Failure('T0 precondition evidence 目錄不屬於本 run')
    done = subprocess.run(['docker','exec','--user','thala-core',container,'python3','-I','-c',
                           T0_FAULT_IDLE_READBACK,'/state/state.db',claim],
                          capture_output=True,text=True,timeout=30,check=False)
    if done.returncode:
        raise _Failure('T0 fault 前置的唯讀 store facts 無法讀回')
    try:
        facts = json.loads(done.stdout)
        if (set(facts) != {'active_claims','uncollected_jobs'}
                or not isinstance(facts['active_claims'],list)
                or not isinstance(facts['uncollected_jobs'],list)):
            raise ValueError('invalid facts')
    except (ValueError,TypeError):
        raise _Failure('T0 fault 前置的唯讀 store facts 格式錯誤') from None
    (host.parent/'j22-precondition.json').write_text(json.dumps({
        'source':'t0-readonly-product-store-not-simulated-results',
        'status_stale':status.get('stale'),'status_active_claims':projected,
        'store':facts},ensure_ascii=False,indent=2)+'\n')
    return not facts['active_claims'] and not facts['uncollected_jobs']


def _run_fake_injection(args, ctl):
    if not args.fake:
        print(f'FAILED {args.scenario} 注入只允許 --fake', file=sys.stderr)
        return 4
    bundle = _load_bundle(True)
    container = _ci_test_container()  # before freeze/lane/submit mutations
    claim = f'inject-{args.scenario.lower()}-{args.run_id}'
    if not _injection_runtime_idle(ctl, container, claim):
        raise _Failure('注入的 drain 前置要求沒有其他 active claim')
    _ensure_freeze(ctl, bundle, True)
    lane = _open_lane(ctl, bundle, args.scenario, args.run_id)
    value = dict(claim=claim, scenario=args.scenario, plan=_injection_plan(claim),
                 probe=_probe_source(args.scenario))
    installed, met, injected, converged, failure = False, False, 0, None, None
    build, paused, promoted, cancelled, drained, before = None, False, False, False, False, None
    owned_cleanup_ops: set[str] = set()
    owned_release_ops: set[str] = set()
    try:
        _container(container, 'install', value)
        installed = True
        _submit_claim(ctl, bundle, args.scenario, lane, args.run_id)
        deadline = time.monotonic() + PRECONDITION_TIMEOUT_S
        while True:
            data = _container(container, 'readback', value)
            status = _status(ctl)
            job = _injection_job(args.scenario, claim, status, data)
            if job:
                break
            if time.monotonic() >= deadline:
                print(args.scenario + ' precondition summary ' + json.dumps(
                    _precondition_diagnostic(args.scenario, claim, status, data),
                    ensure_ascii=False, sort_keys=True), flush=True)
                raise _Failure('precondition 未滿足，未注入')
            time.sleep(POLL_INTERVAL_S)
        before = data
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
            _release_command_owned(
                ctl, ('install', '--from', build['path'], '--expect-source-tree', build['source_tree']),
                'exec release install', owned_release_ops, require_owned=True)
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
            _release_command_owned(
                ctl, ('promote', 'build-' + build['release'], '--approve-sha256', build['sha256']),
                'exec release promote', owned_release_ops, require_owned=True)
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
            rc, heading, _, owned = _cleanup_command(
                ctl, ['exec', 'cancel', claim, '--reason', '故障注入 job 收斂已驗證'], 'exec cancel')
            owned_cleanup_ops.update(owned)
            if rc or heading != OK_HEADING:
                raise _Failure('注入 claim 結案失敗')
            cancelled = True
            deadline = time.monotonic() + CONVERGENCE_TIMEOUT_S
            while True:
                closure = _container(container, 'readback', value)
                drain_status = _drain_status(ctl)
                collected = bool(closure.get('jobs')) and all(
                    job.get('state') == 'terminal' and job.get('terminal_collected') == 1
                    for job in closure['jobs'])
                if closure.get('closed') is True and collected and drain_status['active_jobs'] == 0:
                    break
                if time.monotonic() >= deadline:
                    status = _status(ctl)
                    view = _claim_view(status, claim) or {}
                    print('INJ-08/10 closure summary ' + json.dumps({
                        'durable_closed': closure.get('closed'),
                        'durable_jobs': [{'job': row.get('job_id'), 'state': row.get('state'),
                                          'terminal_collected': row.get('terminal_collected')}
                                         for row in closure.get('jobs', [])],
                        'drain_active_jobs': drain_status.get('active_jobs'),
                        'status_active_jobs': status.get('active_jobs'),
                        'status_closed': view.get('closed'),
                        'status_running_jobs': view.get('running_jobs'),
                    }, ensure_ascii=False, sort_keys=True), flush=True)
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
                    _release_command_owned(
                        ctl, ('rollback',), 'exec release rollback', owned_release_ops, require_owned=True)
                _wait_build(container, value, build['previous_build'], operation='restore-build')
            except (_Failure, OSError, subprocess.SubprocessError) as error:
                failure = str(error)
        if installed and not failure:
            try:
                _container(container, 'restore', value)
            except (_Failure, OSError, subprocess.SubprocessError) as error:
                failure = str(error)
    # Drain while the claim is open when the scenario has not already closed it.
    # This preserves the association needed to classify the fixture-owned action.
    if converged is not None and not failure and not cancelled:
        rc, heading, _, owned = _cleanup_command(
            ctl, ['exec', 'drain', '--reason', 'operator'], 'exec drain')
        owned_cleanup_ops.update(owned)
        if rc or heading != OK_HEADING:
            failure = 'drain 未完成'
        else:
            drained = True
    # Implemented scenarios always run exit-gate and write evidence, including failures.
    # Witness and ops are read only after that exit-gate is already pass.
    # INJ-06/07 have no claim-closure requirement. Keep the completed claim
    # open in this disposable runtime to avoid a post-closure cleanup action.
    if not failure and not drained:
        rc, heading, _, owned = _cleanup_command(
            ctl, ['exec', 'drain', '--reason', 'operator'], 'exec drain')
        owned_cleanup_ops.update(owned)
        if rc or heading != OK_HEADING:
            failure = 'drain 未完成'
    if not failure:
        failure = _wait_drained(ctl)
    gate = _verdict(ctl)
    lost, read_failure = _lost_jobs(before if met else None, lambda: _container(container, 'readback', value))
    failure = failure or read_failure
    if args.scenario == 'INJ-08' and owned_release_ops:
        try:
            _classify_hot_upgrade_ops(ctl, claim, owned_ids=owned_release_ops)
        except (_Failure, OSError, subprocess.SubprocessError) as error:
            failure = failure or str(error)
    facts, audit_failure = _apply_convergence(
        ctl, len(lost), ready=not failure and gate == 'pass',
        before_operator_audit=lambda: _classify_core_cleanup_ops(
            ctl, claim, owned_ids=owned_cleanup_ops))
    if audit_failure:
        failure = failure or audit_failure
    _append(args.out, args.run_id, _record(args.run_id, CASES[args.scenario], lane, claim,
                                          injected, met, converged, gate, facts))
    if failure or gate != 'pass':
        print(f"FAILED {args.scenario} {failure or 'exit-gate 未通過'}，現場已保留", file=sys.stderr)
        return 4 if met or failure != 'precondition 未滿足，未注入' else 3
    print(f'OK {args.scenario} job 收斂')
    return 0


RECOVERY_SUPPORT = CLAIM_TEMPLATE.with_name('recovery.py')


def _recovery_ready(scenario, claim, status, data):
    view = _claim_view(status, claim)
    if not view or view.get('closed') is not False or not data.get('instance') \
            or not isinstance(data.get('daemon'), dict):
        return False
    if scenario == 'INJ-02':
        daemon_runtime_id = data['daemon'].get('runtime_instance_id')
        return isinstance(daemon_runtime_id, str) and bool(daemon_runtime_id) and any(
                   j.get('claim_id') == claim and j.get('persona') == 'reviewer'
                   and j.get('agent_harness') == 'claude'
                   and j.get('agent_model') == _fi_model('claude', 'reviewers', scenario=scenario)
                   and j.get('state') == 'launched'
                   and j.get('runtime_instance_id') == daemon_runtime_id
                   and all(j.get(k) is not None for k in ('pid','generation','process_start_time','nonce'))
                   and {'job':j['job_id'],'attempt':j['attempt']} in view.get('running_jobs', [])
                   for j in data.get('jobs', []))
    intents = data.get('intents', [])
    merges = [op for op in data.get('git_operations', []) if op.get('kind') == 'merge']
    if len(intents) != 1 or len(merges) != 1:
        return False
    intent, op = intents[0], merges[0]
    return (op.get('claim_id') == claim and op.get('target_branch') == 'm5-inject'
            and op.get('operation_id') == intent.get('operation_id')
            and op.get('result_kind') is None and data.get('target') == intent.get('expected_old')
            and intent.get('planned_commit') != data.get('target')
            and data.get('cas') == dict(operation=op['operation_id'], instance=data['instance']))


def _recovery_converged(scenario, claim, before, after):
    try:
        # Use the existing M4 identity and confirmed-absence assertions, on this
        # claim's readback, rather than executing an unrelated M4 fixture.
        m4 = _fixture_module('m5_recovery_m4', Path(__file__).with_name('wp14.py'))
        jobs = after['jobs']
        if any(j['claim_id'] != claim for j in jobs):
            return False
        if scenario == 'INJ-02':
            if before['instance'] != after['instance'] \
                    or before['daemon']['daemon_pid'] == after['daemon']['daemon_pid'] \
                    or before['daemon'].get('runtime_instance_id') != \
                       after['daemon'].get('runtime_instance_id'):
                return False
            review = next(j for j in before['jobs'] if j['state'] == 'launched' and j['persona'] == 'reviewer')
            current = [j for j in jobs if j['job_id'] == review['job_id']]
            if len(current) != 1:
                return False
            m4.same_job(review, current[0])
            results = [r for r in after['results'] if (r['job_id'],r['attempt']) == (review['job_id'],review['attempt'])]
            return (current[0]['terminal_collected'] == 1 and len(results) == 1
                    and results[0]['acceptance'] == 'applied' and results[0]['outcome'] == 'completed'
                    and not json.loads(results[0].get('mismatch_json') or '[]')
                    and any(e.get('origin_job_id') == review['job_id']
                            and e.get('origin_attempt') == review['attempt'] and e.get('accepted') == 1
                            and e.get('verdict') == 'pass' for e in after.get('evidence', [])))
        if before['instance'] == after['instance'] or after['closure'] != 'done' \
                or after['intents'] != before['intents']:
            return False
        originals = {(j['job_id'],j['attempt']):j for j in before['jobs']}
        for key, old in originals.items():
            current = [j for j in jobs if (j['job_id'],j['attempt']) == key]
            if len(current) != 1:
                return False  # no lost job
        for new in jobs:
            if (new['job_id'],new['attempt']) in originals:
                continue
            old = originals.get((new['job_id'],new['attempt']-1))
            if not old or old['state'] != 'launched':
                return False
            exit_row = next(e for e in after['exits'] if (e['job_id'],e['attempt']) == (old['job_id'],old['attempt']))
            lease = next(e for e in after['leases'] if (e['job_id'],e['attempt']) == (old['job_id'],old['attempt']))
            m4.confirm_retry(old, new, exit_row, lease)
            if new['generation'] != old['generation']+1 or exit_row['runtime_instance_id'] != old['runtime_instance_id']:
                return False
        merges = [op for op in after['git_operations'] if op['kind'] == 'merge']
        intent = before['intents'][0]
        return (len(merges) == 1 and merges[0]['claim_id'] == claim
                and merges[0]['operation_id'] == intent['operation_id']
                and merges[0]['result_kind'] == 'succeeded'
                and merges[0]['receipt_commit'] == intent['planned_commit']
                and merges[0]['receipt_tree'] == intent['planned_tree']
                and merges[0]['receipt_strategy'] == intent['strategy']
                and after['target'] == intent['planned_commit']
                and after['first_parent'] == [intent['planned_commit']])
    except (AssertionError, KeyError, TypeError, ValueError, StopIteration):
        return False


# up uses fixed product volume names. Redirect only those names to the volumes
# of the inspected disposable container, without changing product CLI code.
RESTART_DOCKER = '''#!@PYTHON@
import os, sys
a = sys.argv[1:]
mapping = @MAPPING@
def remap(value):
 if value in mapping:
  return mapping[value]
 for source, target in mapping.items():
  value = value.replace('src=' + source + ',', 'src=' + target + ',')
 return value
if a[:1] == ['volume']:
 if a[1] not in ('inspect',):
  raise SystemExit('fixture refuses volume mutations during up')
 a = [remap(v) for v in a]
if a[:1] == ['run']:
 a = [remap(v) for v in a]
 # up's preflight may launch a read-only probe, but it must never recreate a
 # missing runtime against the canonical volumes.
 allowed = set(mapping.values())
 canonical = [part for value in a for part in value.split(',')
              if part.startswith('src=thala-') and part[4:] not in allowed]
 if canonical:
  raise SystemExit('fixture refuses canonical volume mounts: ' + repr(canonical))
os.execv(@DOCKER@, [@DOCKER@, *a])
'''


def _restart_container(ctl, container):
    import shutil
    import tempfile
    result = subprocess.run(['docker','inspect',container], capture_output=True, check=True, timeout=30)
    record, = json.loads(result.stdout)
    labels = record['Config']['Labels']
    label = labels.get('thala.installer-run')
    if labels.get('thala.flavor') != 'ci-test' or not label or record['Image'] != os.environ.get('THALA_IMAGE'):
        raise _Failure('restart 需要專用 ci-test 容器與 image')
    mapping = {}
    for kind in ('state','git','claim','releases'):
        mount, = [m for m in record['Mounts'] if m['Destination'] == '/' + kind and m['Type'] == 'volume']
        if not mount['Name'].startswith(label + '-'):
            raise _Failure('restart volume 不是本注入案例的暫存 volume')
        mapping['thala-' + kind] = mount['Name']
    for mount in record['Mounts']:
        if mount['Type'] != 'volume':
            continue
        if not mount['Name'].startswith(label + '-'):
            raise _Failure('restart volume 不是本注入案例的暫存 volume')
        mapping[mount['Name']] = mount['Name']
    docker = shutil.which('docker')
    if not docker:
        raise _Failure('找不到 docker')
    with tempfile.TemporaryDirectory(prefix='m5-restart-') as directory:
        proxy = Path(directory) / 'docker'
        proxy.write_text(RESTART_DOCKER.replace('@PYTHON@',sys.executable)
                         .replace('@MAPPING@',repr(mapping)).replace('@DOCKER@',repr(docker)))
        proxy.chmod(0o700)
        subprocess.run(['docker','kill',container], capture_output=True, check=True, timeout=30)
        env = dict(os.environ, PATH=directory + os.pathsep + os.environ.get('PATH',os.defpath),
                   THALA_CLAUDE_BIN='/claim/m5-inj/claude', THALA_PI_BIN='/claim/m5-inj/pi')
        result = subprocess.run([ctl,'up','--resume-fresh','--installer-run',label], env=env,
                                 capture_output=True, text=True, check=False, timeout=180)
        if result.returncode or not result.stdout.startswith('OK '):
            raise _Failure('thala-ctl up 未恢復容器：'
                           f'rc={result.returncode} stdout={result.stdout[-1200:]!r} '
                           f'stderr={result.stderr[-1200:]!r}')


def _run_recovery(args, ctl):
    bundle = _load_bundle(True)
    container = _ci_test_container()
    _ensure_freeze(ctl, bundle, True)
    lane = _open_lane(ctl, bundle, args.scenario, args.run_id)
    case_signoffs = [row.get('signoff_id') for row in bundle.signoffs
                     if isinstance(row, dict) and row.get('subject') == 'lane_open'
                     and row.get('subject_ref') == args.scenario]
    if len(case_signoffs) != 1 or not isinstance(case_signoffs[0], str):
        raise _Failure(f'{args.scenario} 沒有唯一 owner 簽註供 case 操作分類')
    case_signoff = case_signoffs[0]
    claim = f'inject-{args.scenario.lower()}-{args.run_id}'
    plan = _injection_plan(claim)
    if args.scenario == 'INJ-03':
        plan['required_closing_operations'] = ['create_candidate_ref','delete_branch']
    value = dict(claim=claim,scenario=args.scenario,plan=plan,probe=WORKTREE_EXEC_PASS_PROBE,
                 material_source=INJECTION_SUPPORT.read_text())
    def call(operation):
        return _container(container, operation, value, support=RECOVERY_SUPPORT)
    installed, met, injected, converged, failure, rc, before = False, False, 0, None, None, 4, None
    drained = False
    owned_cleanup_ops: set[str] = set()
    try:
        call('install'); installed = True
        _submit_claim(ctl, bundle, args.scenario, lane, args.run_id)
        deadline = time.monotonic() + PRECONDITION_TIMEOUT_S
        approved = False
        while True:
            before = call('readback')
            status = _status(ctl)
            if _recovery_ready(args.scenario, claim, status, before):
                break
            if args.scenario == 'INJ-03' and not approved:
                for index, question in enumerate(before.get('questions', [])):
                    if isinstance(question,dict) and 'final_approval' in question:
                        answer = f'/claim/m5-inj/{args.scenario}/{claim}/approve.json'
                        ops_before_decide = _host_operator_ops()
                        code, heading, _ = _ctl(ctl,'exec','decide','--claim',claim,'--question',str(index),'--answer',answer)
                        if code or heading != OK_HEADING:
                            raise _Failure('注入 claim 的 final approval 失敗')
                        if ops_before_decide is not None:
                            ops_after_decide = _host_operator_ops()
                            if ops_after_decide is None:
                                raise _Failure('final approval 後 host operator log 消失')
                            owned_cleanup_ops.update(
                                op_id for op_id, command in ops_after_decide.items()
                                if op_id not in ops_before_decide and command == 'exec decide')
                        approved = True
                        break
            if time.monotonic() >= deadline:
                rc = 3
                if args.scenario == 'INJ-03':
                    current_view = _claim_view(status, claim) or {}
                    intents = before.get('intents', [])
                    merges = [op for op in before.get('git_operations', [])
                              if op.get('kind') == 'merge']
                    print('INJ-03 precondition summary ' + json.dumps({
                        'usage_since_freeze': (_trial_usage_diagnostic(container)
                                               if container.startswith('thala-m5-') else None),
                        'claim': {'closed': current_view.get('closed'),
                                  'running_jobs': current_view.get('running_jobs'),
                                  'pending_answers': current_view.get('pending_answers')},
                        'intents': [{'operation_id': row.get('operation_id'),
                                     'planned_commit': row.get('planned_commit'),
                                     'expected_old': row.get('expected_old')}
                                    for row in intents if isinstance(row, dict)],
                        'merges': [{'operation_id': row.get('operation_id'),
                                    'claim_id': row.get('claim_id'),
                                    'target_branch': row.get('target_branch'),
                                    'result_kind': row.get('result_kind')}
                                   for row in merges],
                        'cas': before.get('cas'), 'target': before.get('target'),
                        'approvals': [{'kind': row.get('kind'), 'claim_id': row.get('claim_id'),
                                       'created_seq': row.get('created_seq')}
                                      for row in before.get('approvals', []) if isinstance(row, dict)],
                        'questions': [{'kind': next(iter(row), None)} for row in before.get('questions', [])
                                      if isinstance(row, dict)],
                        'dispatch_gates': [{'reason': row.get('reason'), 'origin': row.get('origin'),
                                            'open': row.get('closed_seq') is None}
                                           for row in (status.get('runtime') or {}).get('gates', [])
                                           if isinstance(row, dict)],
                        'active_jobs': status.get('active_jobs'),
                    }, ensure_ascii=False, sort_keys=True), flush=True)
                if args.scenario == 'INJ-02':
                    current_view = _claim_view(status, claim)
                    print('INJ-02 precondition summary ' + json.dumps({
                        'claim': {'closed': current_view.get('closed'),
                                  'running_jobs': current_view.get('running_jobs'),
                                  'pending_answers': current_view.get('pending_answers')},
                        'jobs': [{'job_id': row.get('job_id'), 'attempt': row.get('attempt'),
                                  'stage': row.get('stage_id'),
                                  'candidate_input': (json.loads(row.get('input_manifest_json') or '{}')
                                                      .get('candidate_input')),
                                  'expected_build_id': row.get('expected_build_id'),
                                  'persona': row.get('persona'), 'harness': row.get('agent_harness'),
                                  'model': row.get('agent_model'), 'state': row.get('state'),
                                  'runtime_matches': row.get('runtime_instance_id') ==
                                      (before.get('daemon') or {}).get('runtime_instance_id'),
                                  'identity_complete': all(row.get(k) is not None for k in
                                      ('pid', 'generation', 'process_start_time', 'nonce'))}
                                 for row in before.get('jobs', []) if row.get('claim_id') == claim],
                        'reviewer_log_diagnostics': [
                            {'job': f"{row.get('job_id')}@{row.get('attempt')}",
                             'lines': [line[:240] for line in
                                       before.get('logs', {}).get(
                                           f"{row.get('job_id')}@{row.get('attempt')}", '').splitlines()
                                       if re.search(r'(?i)(error|failed|traceback|exception|M5 INJ)'
                                                    , line)][:8]}
                            for row in before.get('jobs', [])
                            if row.get('claim_id') == claim and row.get('persona') == 'reviewer'
                            and row.get('agent_harness') == 'pi'],
                        'results': [{'job_id': row.get('job_id'), 'attempt': row.get('attempt'),
                                     'acceptance': row.get('acceptance'), 'outcome': row.get('outcome'),
                                     'terminal_exit': row.get('terminal_exit'),
                                     'actual_build_id': row.get('actual_build_id'),
                                     'mismatch_json': row.get('mismatch_json')}
                                    for row in before.get('results', [])],
                        'usage_since_freeze': (_trial_usage_diagnostic(container)
                                               if container.startswith('thala-m5-') else None),
                        'runtime_identity_matches': bool((before.get('daemon') or {}).get('runtime_instance_id')),
                        'selection': {key: {
                            'reason': ((current_view.get('rendered') or {}).get('selection_traces') or {}).get(key, {}).get('reason'),
                            'selected': ((current_view.get('rendered') or {}).get('selection_traces') or {}).get(key, {}).get('selected'),
                            'refusal': ((current_view.get('rendered') or {}).get('selection_traces') or {}).get(key, {}).get('refusal'),
                            'candidates': ((current_view.get('rendered') or {}).get('selection_traces') or {}).get(key, {}).get('candidates'),
                            'api_budget_remaining': ((current_view.get('rendered') or {}).get('selection_traces') or {}).get(key, {}).get('api_budget_remaining'),
                            'api_estimate': ((current_view.get('rendered') or {}).get('selection_traces') or {}).get(key, {}).get('api_estimate'),
                            'tier': (((current_view.get('rendered') or {}).get('selection_traces') or {}).get(key, {}).get('tier') or {}),
                            'excluded': [{'harness': item[0].get('harness'), 'model': item[0].get('model'),
                                          'reason': item[1]}
                                         for item in (((current_view.get('rendered') or {}).get('selection_traces') or {}).get(key, {}).get('excluded') or [])]}
                            for key in ('build', 'review')},
                        'actions': (current_view.get('rendered') or {}).get('actions'),
                        'active_jobs': status.get('active_jobs'),
                        'runtime_tick': {key: ((status.get('runtime') or {}).get('tick') or {}).get(key)
                                         for key in ('open_claims', 'live_jobs', 'live_worktrees')},
                        'dispatch_gates': [{'reason': row.get('reason'), 'origin': row.get('origin'),
                                            'open': row.get('closed_seq') is None}
                                           for row in (status.get('runtime') or {}).get('gates', [])],
                        'pending_launch': current_view.get('pending_launch'),
                        'launch_refusals': current_view.get('launch_refusals'),
                        'runtime_keys': sorted((status.get('runtime') or {}).keys()),
                        'runtime_doctors': (status.get('runtime') or {}).get('doctors'),
                        'runtime_uid_leases': (status.get('runtime') or {}).get('uid_leases'),
                        'runtime_uid_pools': (status.get('runtime') or {}).get('uid_pools'),
                        'candidate_refs': before.get('candidate_refs'),
                        'api_budgets': [{'profile': row.get('profile'), 'limit': row.get('limit'),
                                         'remaining': row.get('remaining')}
                                        for row in (status.get('runtime') or {}).get('api_budgets', [])
                                        if isinstance(row, dict)],
                        'agent_availability': [
                            {'harness': (row.get('agent_model') or {}).get('harness'),
                             'model': (row.get('agent_model') or {}).get('model'),
                             'decision': row.get('decision'),
                             'login': (row.get('discovery') or {}).get('login'),
                             'models': (row.get('discovery') or {}).get('available_models')}
                            for row in (status.get('runtime') or {}).get('agents', []) if isinstance(row, dict)]},
                        ensure_ascii=False, sort_keys=True), flush=True)
                raise _Failure('precondition 未滿足，未注入')
            time.sleep(POLL_INTERVAL_S)
        # Global faults must also check at the destructive boundary.
        if _cohort_active(_status(ctl)):
            rc = 3
            raise _Failure('cohort active，未注入')
        value['before'] = before
        if args.scenario == 'INJ-02':
            reviewer = next(j for j in before['jobs'] if j['persona']=='reviewer' and j['state']=='launched'
                            and {'job':j['job_id'],'attempt':j['attempt']} in _claim_view(status,claim)['running_jobs'])
            value.update(reviewer=reviewer,job=f"{reviewer['job_id']}@{reviewer['attempt']}")
        met, injected = True, int(time.time())
        # Record the fixture's drain while its claim is guaranteed active. The
        # recovery may itself complete and close the claim before convergence.
        drain_status = _status(ctl)
        drain_claim_view = _claim_view(drain_status, claim) or {}
        print('recovery pre-drain ' + json.dumps({
            'scenario': args.scenario, 'closed': drain_claim_view.get('closed'),
            'lane': drain_claim_view.get('lane'), 'running_jobs': drain_claim_view.get('running_jobs'),
            'active_jobs': drain_status.get('active_jobs'),
            'lane_id': lane,
        }, ensure_ascii=False, sort_keys=True), flush=True)
        code, heading, _, owned = _cleanup_command(
            ctl, ['exec', 'drain', '--reason', 'operator'], 'exec drain')
        owned_cleanup_ops.update(owned)
        if code or heading != OK_HEADING:
            raise _Failure('drain 未完成')
        drained = True
        if args.scenario == 'INJ-03':
            ops_before_up = _host_operator_ops()
            _restart_container(ctl, container)
            if ops_before_up is not None:
                ops_after_up = _host_operator_ops()
                if ops_after_up is None:
                    raise _Failure('container restart 後 host operator log 消失')
                new_up_ops = {op_id for op_id, command in ops_after_up.items()
                              if op_id not in ops_before_up and command == 'up'}
                if len(new_up_ops) != 1:
                    raise _Failure('restart operator action 無法唯一對應到本案例的 up')
                owned_cleanup_ops.update(new_up_ops)
        else:
            call('kill-daemon')
            deadline = time.monotonic() + CONVERGENCE_TIMEOUT_S
            while True:
                after = call('readback')
                if after['instance'] != before['instance']:
                    raise _Failure('daemon 重啟改變 instance')
                if after['daemon'] and after['daemon']['daemon_pid'] != before['daemon']['daemon_pid']:
                    break
                if time.monotonic() >= deadline:
                    raise _Failure('thala-init 未重啟 daemon')
                time.sleep(POLL_INTERVAL_S)
            call('release')
        deadline = time.monotonic() + CONVERGENCE_TIMEOUT_S
        while True:
            if _recovery_converged(args.scenario,claim,before,call('readback')):
                converged = int(time.time())
                break
            if time.monotonic() >= deadline:
                if args.scenario == 'INJ-02':
                    final = call('readback')
                    review = next((j for j in before.get('jobs', []) if j.get('persona') == 'reviewer'
                                   and j.get('agent_harness') == 'pi'), {})
                    current = next((j for j in final.get('jobs', [])
                                    if j.get('job_id') == review.get('job_id')
                                    and j.get('attempt') == review.get('attempt')), {})
                    key = f"{review.get('job_id')}@{review.get('attempt')}"
                    print('INJ-02 convergence summary ' + json.dumps({
                        'instance_same': final.get('instance') == before.get('instance'),
                        'daemon_pid_changed': (final.get('daemon') or {}).get('daemon_pid')
                                              != (before.get('daemon') or {}).get('daemon_pid'),
                        'runtime_id_same': (final.get('daemon') or {}).get('runtime_instance_id')
                                           == (before.get('daemon') or {}).get('runtime_instance_id'),
                        'reviewer': {name: current.get(name) for name in
                                     ('state', 'terminal_collected', 'generation', 'runtime_instance_id',
                                      'stage_id', 'input_manifest_json', 'result_candidate_id')},
                        'results': [{name: row.get(name) for name in
                                     ('job_id', 'attempt', 'acceptance', 'outcome', 'terminal_exit',
                                      'mismatch_json', 'payload_json')}
                                    for row in final.get('results', [])
                                    if row.get('job_id') == review.get('job_id')
                                    and row.get('attempt') == review.get('attempt')],
                        'evidence': [{name: row.get(name) for name in
                                      ('accepted', 'verdict', 'origin_job_id', 'origin_attempt')}
                                     for row in final.get('evidence', [])
                                     if row.get('origin_job_id') == review.get('job_id')
                                     and row.get('origin_attempt') == review.get('attempt')],
                        'candidates': final.get('candidates'),
                        'candidate_refs': final.get('candidate_refs'),
                        'reviewer_log_diagnostics': [line[:240] for line in
                                                     final.get('logs', {}).get(key, '').splitlines()
                                                     if re.search(r'(?i)(error|failed|traceback|exception|M5 INJ)',
                                                                  line)][:8],
                        'reviewer_log_tail': [line[:300] for line in
                                              final.get('logs', {}).get(key, '').splitlines()[-8:] ]},
                        ensure_ascii=False, sort_keys=True), flush=True)
                raise _Failure('本注入 claim 的 job／merge 未通過收斂檢查')
            time.sleep(POLL_INTERVAL_S)
        if args.scenario == 'INJ-02':
            current = _claim_view(_status(ctl), claim) or {}
            if current.get('closed') is not True:
                code, heading, _, owned = _cleanup_command(
                    ctl, ['exec', 'cancel', claim, '--reason', '故障注入 job 收斂已驗證'], 'exec cancel')
                owned_cleanup_ops.update(owned)
                if code or heading != OK_HEADING:
                    raise _Failure('注入 claim 結案失敗')
        deadline = time.monotonic() + CONVERGENCE_TIMEOUT_S
        while True:
            status = _status(ctl)
            view = _claim_view(status,claim)
            if args.scenario == 'INJ-02':
                final = call('readback')
                if _recovery_converged(args.scenario, claim, before, final) \
                        and _verdict(ctl) == 'pass':
                    break
            elif args.scenario == 'INJ-03':
                # The SQLite claim closure and terminal rows are authoritative; the
                # status projection can lag the already-durable merge receipt.
                final = call('readback')
                if final.get('closure') == 'done' and final.get('jobs') and all(
                        row.get('state') == 'terminal' and row.get('terminal_collected') == 1
                        for row in final.get('jobs', [])):
                    break
            elif view and view.get('closed') is True and not view.get('running_jobs') \
                    and status.get('active_jobs') == 0:
                break
            if time.monotonic() >= deadline:
                if args.scenario == 'INJ-02':
                    final = call('readback')
                    current = _claim_view(status, claim) or {}
                    print('INJ-02 closure summary ' + json.dumps({
                        'claim': {name: current.get(name) for name in
                                  ('closed', 'running_jobs', 'pending_answers')},
                        'active_jobs': status.get('active_jobs'),
                        'jobs': [{name: row.get(name) for name in
                                  ('job_id', 'attempt', 'persona', 'stage_id', 'state', 'terminal_collected')}
                                 for row in final.get('jobs', [])],
                        'closure': final.get('closure'),
                        'questions': final.get('questions'),
                        'results': [{name: row.get(name) for name in
                                     ('job_id', 'attempt', 'outcome', 'acceptance', 'payload_json',
                                      'mismatch_json')}
                                    for row in final.get('results', [])],
                        'evidence': [{name: row.get(name) for name in
                                      ('evidence_id', 'accepted', 'verdict', 'origin_job_id',
                                       'origin_attempt', 'producer_json', 'subject_json')}
                                     for row in final.get('evidence', [])],
                    }, ensure_ascii=False, sort_keys=True), flush=True)
                elif args.scenario == 'INJ-03':
                    final = call('readback')
                    print('INJ-03 closure summary ' + json.dumps({
                        'claim': {name: view.get(name) for name in
                                  ('closed', 'running_jobs', 'pending_answers')} if view else None,
                        'active_jobs': status.get('active_jobs'),
                        'instance_changed': final.get('instance') != before.get('instance'),
                        'jobs': [{name: row.get(name) for name in
                                  ('job_id', 'attempt', 'persona', 'stage_id', 'state', 'terminal_collected')}
                                 for row in final.get('jobs', [])],
                        'closure': final.get('closure'),
                        'questions': [{'kind': next(iter(row), None)} for row in final.get('questions', [])
                                      if isinstance(row, dict)],
                        'git_operations': [{name: row.get(name) for name in
                                            ('operation_id', 'kind', 'result_kind', 'receipt_commit', 'receipt_tree')}
                                           for row in final.get('git_operations', [])],
                        'intents': [{name: row.get(name) for name in
                                     ('operation_id', 'planned_commit', 'expected_old')}
                                    for row in final.get('intents', [])],
                        'target': final.get('target'), 'first_parent': final.get('first_parent'),
                    }, ensure_ascii=False, sort_keys=True), flush=True)
                raise _Failure('注入 claim 尚未結案／收取')
            time.sleep(POLL_INTERVAL_S)
        rc = 0
    except (_Failure, OSError, ValueError, KeyError, TypeError, StopIteration, AssertionError, subprocess.SubprocessError) as error:
        failure = str(error)
        converged = None
    finally:
        if installed and not failure:
            try:
                call('restore')
            except (_Failure, OSError, subprocess.SubprocessError) as error:
                failure, rc = str(error), 4
    if not failure and not drained:
        code, heading, _, owned = _cleanup_command(
            ctl, ['exec', 'drain', '--reason', 'operator'], 'exec drain')
        owned_cleanup_ops.update(owned)
        if code or heading != OK_HEADING:
            failure, rc = 'drain 未完成', 4
    gate = _verdict(ctl)
    lost, read_failure = _lost_jobs(before if met else None, lambda: call('readback'))
    failure = failure or read_failure
    def classify_owned_ops():
        _classify_recovery_ops(ctl, claim, owned_ids=owned_cleanup_ops, signoff=case_signoff)
        _classify_core_cleanup_ops(ctl, claim, owned_ids=owned_cleanup_ops)
    facts, audit_failure = _apply_convergence(
        ctl, len(lost), ready=not failure and gate == 'pass',
        before_operator_audit=classify_owned_ops)
    if audit_failure:
        failure = failure or audit_failure
    _append(args.out,args.run_id,_record(args.run_id,CASES[args.scenario],lane,claim,injected,met,converged,gate,facts))
    if failure or gate != 'pass':
        print(f'FAILED {args.scenario} {failure or "exit-gate 未通過"}，現場已保留',file=sys.stderr)
        return rc or 4
    print(f'OK {args.scenario} job 收斂')
    return 0


# INJ-01 uses the same ci-test shim protocol as INJ-02, but kills only Core.
CORE_KILL_SUPPORT = CLAIM_TEMPLATE.with_name('core_kill.py')


def _reservation_audit(ctl, *, drained=False):
    code, heading, body = _ctl(ctl, 'exec', 'trial', 'reservation', 'audit')
    rows = _json_body(body) if code == 0 and heading == OK_HEADING else None
    if not isinstance(rows, list) or not rows:
        raise _Failure('reservation audit 讀回失敗')
    numbers = ('reserved_total', 'settled_total', 'released_total', 'open_total', 'slots_peak', 'limit')
    lists = ('double_settled', 'orphan_reservations', 'budgets_over_limit', 'open_holds', 'stale_holds')
    for row in rows:
        if not isinstance(row, dict) or not isinstance(row.get('scope'), str) \
                or any(type(row.get(k)) is not int or row[k] < 0 for k in numbers) \
                or any(not isinstance(row.get(k), list) for k in lists):
            raise _Failure('reservation audit 輸出無法判讀')
        if row['double_settled'] or row['budgets_over_limit'] or row['slots_peak'] > row['limit'] \
                or (drained and (row['open_total'] or any(row[k] for k in lists))):
            print('reservation audit rows ' + json.dumps(rows, ensure_ascii=False), file=sys.stderr)
            raise _Failure('reservation audit 未通過')
    return rows


def _core_builder(claim, status, data):
    view = _claim_view(status, claim)
    if not view or view.get('closed') is not False or not data.get('instance') \
            or not isinstance(data.get('core'), dict) or not isinstance(data.get('daemon'), dict):
        return None
    core = data['core']
    if any(core.get(k) is None for k in ('pid','process_start_time','nonce','build')) \
            or core.get('runtime_instance_id') != data['daemon'].get('runtime_instance_id'):
        return None
    for job in data.get('jobs', []):
        if job.get('claim_id') != claim or job.get('persona') != 'builder' \
                or job.get('state') != 'launched' \
                or (job.get('agent_harness'),job.get('agent_model')) != ('claude',_fi_model('claude')) \
                or job.get('runtime_instance_id') != data['daemon'].get('runtime_instance_id') \
                or any(job.get(k) is None for k in ('pid','process_start_time','nonce','generation')) \
                or {'job':job['job_id'],'attempt':job['attempt']} not in view.get('running_jobs', []):
            continue
        rows = [r for r in data.get('ledger', []) if r.get('reservation_id') == job.get('reservation_id')]
        reserve = [r for r in rows if r.get('kind') == 'reserve']
        bind = [r for r in rows if r.get('kind') == 'bind'
                and (r.get('job_id'),r.get('attempt')) == (job['job_id'],job['attempt'])]
        if len(reserve) == 1 and reserve[0].get('amount',0) > 0 and len(bind) == 1 \
                and not any(r.get('kind') in ('settle','release') for r in rows):
            return job
    return None


def _core_reattached(claim, before, after):
    try:
        if before['instance'] != after['instance'] or before['daemon'] != after['daemon']:
            return False
        old, new = before['core'], after['core']
        runtime_instance_id = before['daemon'].get('runtime_instance_id')
        if old['pid'] == new['pid'] or old['nonce'] == new['nonce'] \
                or old['build'] != new['build'] or not runtime_instance_id \
                or old['runtime_instance_id'] != runtime_instance_id \
                or new['runtime_instance_id'] != runtime_instance_id:
            return False
        m4 = _fixture_module('m5_core_kill_m4', Path(__file__).with_name('wp14.py'))
        for job in before['jobs']:
            if job['claim_id'] != claim:
                return False
            current = [j for j in after['jobs'] if j['job_id'] == job['job_id']]
            if len(current) != 1 or current[0]['attempt'] != job['attempt']:
                return False  # neither loss nor another attempt is acceptable
            if job['state'] == 'launched':
                m4.same_job(job, current[0])
        return True
    except (AssertionError, KeyError, TypeError):
        return False


def _core_settled(claim, before, after, builder):
    if not _core_reattached(claim, before, after):
        return False
    key = (builder['job_id'],builder['attempt'])
    jobs = [j for j in after['jobs'] if (j['job_id'],j['attempt']) == key]
    results = [r for r in after.get('results',[]) if (r.get('job_id'),r.get('attempt')) == key]
    rows = [r for r in after.get('ledger',[]) if r.get('reservation_id') == builder['reservation_id']]
    settles = [r for r in rows if r.get('kind') == 'settle']
    releases = [r for r in rows if r.get('kind') == 'release']
    return (len(jobs) == 1 and jobs[0].get('terminal_collected') == 1
            and len(results) == 1 and results[0].get('acceptance') == 'applied'
            and results[0].get('outcome') == 'completed'
            and not json.loads(results[0].get('mismatch_json') or '[]')
            and len(settles) == 1 and len(releases) == 1
            and (settles[0].get('job_id'),settles[0].get('attempt')) == key
            and settles[0].get('settlement_key') == f'{key[0]}:{key[1]}:terminal')


def _run_core_kill(args, ctl):
    bundle = _load_bundle(True)
    _ensure_freeze(ctl,bundle,True)
    lane = _open_lane(ctl,bundle,args.scenario,args.run_id)
    container = _ci_test_container(precondition_only=True)
    claim = f'inject-{args.scenario.lower()}-{args.run_id}'
    if container is None:
        # Preserve F-INJ-12's ci-release-only negative fixture. It deliberately
        # has no usable builder harness, and may never reach a destructive step.
        _submit_claim(ctl,bundle,args.scenario,lane,args.run_id)
        if _wait_precondition(ctl,SCENARIOS[args.scenario],claim):
            raise _Failure('注入只允許 ci-test 容器')
        _append(args.out,args.run_id,_record(args.run_id,CASES[args.scenario],lane,claim,0,False,None,
                {'fail':{'reasons':['precondition 未滿足']}},NO_FACTS))
        print(f'NOT_COUNTED {args.scenario} precondition 未滿足，未注入',file=sys.stderr)
        return 3
    value = dict(claim=claim,scenario=args.scenario,plan=_injection_plan(claim),
                 probe=WORKTREE_EXEC_PASS_PROBE,material_source=INJECTION_SUPPORT.read_text())
    def call(operation):
        return _container(container,operation,value,support=CORE_KILL_SUPPORT)
    met, injected, converged, failure, rc = False, 0, None, None, 4
    before, after = None, None
    try:
        call('install')
        _submit_claim(ctl,bundle,args.scenario,lane,args.run_id)
        deadline = time.monotonic()+PRECONDITION_TIMEOUT_S
        while True:
            before = call('readback')
            status = _status(ctl)
            builder = _core_builder(claim,status,before)
            if builder:
                audit = _reservation_audit(ctl)
                if not any(row['open_total'] > 0 for row in audit):
                    raise _Failure('reservation audit 缺少未結算的 Reserve')
                break
            if time.monotonic() >= deadline:
                rc = 3
                runtime = status.get('runtime', {}) if isinstance(status, dict) else {}
                current_view = _claim_view(status, claim)
                summary = {
                    'jobs': before.get('jobs', []),
                    'logs': before.get('logs', {}),
                    'core': before.get('core'),
                    'daemon': before.get('daemon'),
                    'instance': before.get('instance'),
                    'ledger': [{'reservation_id': row.get('reservation_id'),
                                'job_id': row.get('job_id'), 'attempt': row.get('attempt'),
                                'kind': row.get('kind'), 'amount': row.get('amount'),
                                'settlement_key': row.get('settlement_key')}
                               for row in before.get('ledger', []) if isinstance(row, dict)],
                    'skills': {key: before.get(key) for key in
                               ('skill_root_exists', 'skill_root_entries',
                                'skill_current_target', 'skill_marker')},
                    'claim': current_view,
                    'discovery': before.get('discovery'),
                    'budgets': before.get('budgets'),
                    'actions': ((current_view.get('rendered') or {}).get('actions')
                                if isinstance(current_view, dict) else None),
                    'active_jobs': status.get('active_jobs'),
                    'runtime_tick': {key: (runtime.get('tick') or {}).get(key)
                                     for key in ('open_claims', 'live_jobs', 'live_worktrees')},
                    'dispatch_gates': [{'reason': row.get('reason'), 'origin': row.get('origin'),
                                        'open': row.get('closed_seq') is None}
                                       for row in runtime.get('gates', [])],
                    'pending_launch': current_view.get('pending_launch') if isinstance(current_view, dict) else None,
                    'launch_refusals': current_view.get('launch_refusals') if isinstance(current_view, dict) else None,
                    'api_budgets': [{'profile': row.get('profile'), 'limit': row.get('limit'),
                                     'remaining': row.get('remaining')}
                                    for row in runtime.get('api_budgets', [])
                                    if isinstance(row, dict)],
                    'agent_availability': [
                        {'harness': (row.get('agent_model') or {}).get('harness'),
                         'model': (row.get('agent_model') or {}).get('model'),
                         'decision': row.get('decision'),
                         'login': (row.get('discovery') or {}).get('login'),
                         'models': (row.get('discovery') or {}).get('available_models')}
                        for row in runtime.get('agents', []) if isinstance(row, dict)],
                }
                print('INJ precondition readback ' + json.dumps(summary, ensure_ascii=False), flush=True)
                raise _Failure('precondition 未滿足，未注入')
            time.sleep(POLL_INTERVAL_S)
        value.update(before=before,builder=builder,job=f"{builder['job_id']}@{builder['attempt']}")
        met, injected = True, int(time.time())
        call('kill-core')
        deadline = time.monotonic()+CONVERGENCE_TIMEOUT_S
        while True:
            after = call('readback')
            if _core_reattached(claim,before,after):
                # Verify that the held builder itself is still launched before
                # allowing it to finish; terminal history cannot prove reattach.
                current = [j for j in after['jobs'] if j['job_id'] == builder['job_id']]
                if current[0].get('state') == 'launched':
                    break
            if time.monotonic() >= deadline:
                raise _Failure('Core 未以同 generation 接回本注入 claim 的 job')
            time.sleep(POLL_INTERVAL_S)
        call('release')
        deadline = time.monotonic()+CONVERGENCE_TIMEOUT_S
        while True:
            after = call('readback')
            if _core_settled(claim,before,after,builder):
                break
            if time.monotonic() >= deadline:
                raise _Failure('本注入 claim 的 job／budget 未通過收斂檢查')
            time.sleep(POLL_INTERVAL_S)
        # Drain while the claim is still active so its claim-less operator
        # action can be assigned to this fixture's ManualRetry record.
        code, heading, _ = _ctl(ctl,'exec','drain','--reason','operator')
        if code or heading != OK_HEADING:
            raise _Failure('drain 未完成')
        # A dispatched but unlaunched follow-up keeps its reservation until the
        # claim closes; the drained audit is therefore taken after closure.
        _classify_core_cleanup_ops(ctl, claim)
        after = call('readback')
        if not _core_settled(claim,before,after,builder):
            raise _Failure('drain 後本注入 claim 的 job／budget 不符')
        code, heading, _ = _ctl(ctl,'exec','cancel',claim,'--reason','故障注入 job 收斂已驗證')
        if code or heading != OK_HEADING:
            raise _Failure('注入 claim 結案失敗')
        deadline = time.monotonic()+CONVERGENCE_TIMEOUT_S
        while True:
            status = _status(ctl)
            view = _claim_view(status,claim)
            state = call('readback')
            closure = state.get('claim_closure')
            active_jobs = state.get('active_jobs')
            if view and not view.get('running_jobs') and isinstance(closure, dict) \
                    and closure.get('closure_kind') == 'reject' and active_jobs == 0:
                break
            if time.monotonic() >= deadline:
                summary = {'active_jobs': active_jobs, 'claim_closure': closure,
                           'claim': {'closed': view.get('closed'),
                                     'running_jobs': view.get('running_jobs')}} if view else {
                                         'active_jobs': active_jobs, 'claim_closure': closure,
                                         'claim': None}
                raise _Failure('注入 claim 尚未結案／收取 ' +
                               json.dumps(summary, ensure_ascii=False, sort_keys=True))
        # Claim-bound cancel auto-binds to its recorded claim; no post-close
        # owner-claim validation is needed to classify the cleanup operation.
        _classify_core_cleanup_ops(ctl, claim)
        _reservation_audit(ctl,drained=True)
        if _verdict(ctl) != 'pass':
            raise _Failure('exit-gate 未通過')
        call('restore')
        converged, rc = int(time.time()), 0
    except (_Failure,OSError,ValueError,KeyError,TypeError,AssertionError,subprocess.SubprocessError) as error:
        failure = str(error)
    lost, read_failure = _lost_jobs(before if met else None, lambda: call('readback'))
    if read_failure and not failure:
        failure, rc = read_failure, 4
    gate = ({'fail': {'reasons': [failure]}} if not injected else _verdict(ctl)) if failure else 'pass'
    facts, audit_failure = _apply_convergence(ctl, len(lost), ready=not failure and gate == 'pass')
    if audit_failure:
        failure, rc = audit_failure, 4
    _append(args.out,args.run_id,_record(args.run_id,CASES[args.scenario],lane,claim,injected,met,converged,gate,facts))
    if failure:
        label = 'NOT_COUNTED' if rc == 3 else 'FAILED'
        print(f'{label} {args.scenario} {failure}，現場已保留',file=sys.stderr)
        return rc
    print(f'OK {args.scenario} job／budget 收斂')
    return 0


HOT_UPGRADE_SUPPORT = CLAIM_TEMPLATE.with_name('hot_upgrade.py')
CZ6_FIXTURE = 'm5_cz6_exit_gate_after_release_switch_waits_for_git_effects_gate'


def _hot_value(claim, claims):
    return dict(claim=claim, claims=claims, scenario='INJ-04', probe=WORKTREE_EXEC_PASS_PROBE,
                plan=_injection_plan(claim), plans={c:_injection_plan(c) for c in claims},
                material_source=INJECTION_SUPPORT.read_text())


def _hot_call(container, operation, value):
    return _container(container, operation, value, support=HOT_UPGRADE_SUPPORT)


def _hot_jobs(value, lane, status, data):
    members = data.get('members', [])
    if len(value['claims']) != 3 or {m.get('claim') for m in members} != set(value['claims']) \
            or len(members) != 3 or _cohort_active(status):
        return None
    jobs = []
    for member in members:
        claim = member['claim']
        view = _claim_view(status, claim)
        if member.get('lane') != lane or member.get('target') != 'm5-inject' \
                or member.get('closed') is not False or not view or view.get('lane') != lane \
                or view.get('closed') is not False:
            return None
        own = [j for j in member.get('jobs', []) if j.get('claim_id') == claim
               and j.get('state') == 'launched' and j.get('terminal_collected') == 0
               and (j.get('agent_harness'),j.get('agent_model'),j.get('persona')) ==
                   ('claude',_fi_model('claude',scenario='INJ-04'),'builder')
               and {'job':j.get('job_id'),'attempt':j.get('attempt')} in view.get('running_jobs', [])
               and all(j.get(k) is not None for k in
                       ('generation','runtime_instance_id','pid','nonce','process_start_time'))
               and ('M5 INJ-04 ready ' + j['job_id'] + '@' + str(j['attempt'])) in
                   member.get('logs', {}).get(j['job_id'] + '@' + str(j['attempt']), '').splitlines()]
        if len(own) != 1 or sum(j.get('persona') == 'builder' for j in member.get('jobs',[])) != 1 \
                or own[0]['runtime_instance_id'] != data['core']['runtime_instance_id']:
            return None
        jobs.append(own[0])
    if len({j['job_id'] for j in jobs}) != 3:
        return None
    return jobs


def _hot_same_jobs(jobs, data, *, collected=False):
    members = data.get('members', [])
    if len(members) != 3 or {m.get('claim') for m in members} != {j['claim_id'] for j in jobs}:
        return False
    for job in jobs:
        member = next(m for m in members if m['claim'] == job['claim_id'])
        current = [j for j in member.get('jobs', []) if j.get('job_id') == job['job_id']]
        if sum(j.get('persona') == 'builder' for j in member.get('jobs',[])) != 1 \
                or len(current) != 1 or any(current[0].get(k) != job[k] for k in
                ('claim_id','attempt','generation','runtime_instance_id','pid','nonce','process_start_time')):
            return False
        if not collected:
            if current[0].get('state') != 'launched' or current[0].get('terminal_collected') != 0:
                return False
        else:
            results = [r for r in member.get('results', []) if
                       (r.get('job_id'),r.get('attempt')) == (job['job_id'],job['attempt'])]
            if current[0].get('terminal_collected') != 1 or len(results) != 1 \
                    or results[0].get('acceptance') != 'applied' or results[0].get('outcome') != 'completed' \
                    or results[0].get('terminal_exit') != 0 or json.loads(results[0].get('mismatch_json') or '[]'):
                return False
    return True


def _hot_wait(container, value, description, check):
    deadline = time.monotonic() + CONVERGENCE_TIMEOUT_S
    while True:
        data = _hot_call(container, 'readback', value)
        if check(data):
            return data
        if time.monotonic() >= deadline:
            promotion = data.get('promotion') or {}
            core = data.get('core') or {}
            print('hot wait timeout ' + json.dumps({
                'description': description,
                'switched': data.get('switched'),
                'git_effects_open': data.get('git_effects_open'),
                'pending_git_operations': data.get('pending_git_operations'),
                'schema': data.get('schema'),
                'promotion_state': promotion.get('state'),
                'promotion_to_release': promotion.get('to_release'),
                'core_build': core.get('build'),
                'member_count': len(data.get('members', [])),
            }, sort_keys=True), flush=True)
            raise _Failure(description)
        time.sleep(POLL_INTERVAL_S)


def _hot_build(container, value):
    build = _hot_call(container, 'build-info', value)
    checks = {
        'path': build.get('path') == '/claim/m5-inj/INJ-04/' + value['claim'] + '/thala-core',
        'source_tree': bool(re.fullmatch(r'[0-9a-f]{40}|[0-9a-f]{64}', build.get('source_tree',''))),
        'release': bool(re.fullmatch(r'[0-9a-f]{16}', build.get('release',''))),
        'digests': all(DIGEST.fullmatch(build.get(k,'')) for k in ('build','previous_build','sha256')),
        'different_build': build.get('build') != build.get('previous_build'),
        'schema_compatible': type(build.get('schema')) is int
                             and build.get('schema') == build.get('current_schema'),
    }
    if not all(checks.values()):
        print('hot build validation ' + json.dumps({
            'checks': checks, 'source_tree': build.get('source_tree'),
            'release': build.get('release'), 'build': build.get('build'),
            'previous_build': build.get('previous_build'), 'schema': build.get('schema'),
            'current_schema': build.get('current_schema'),
            'sha256_present': bool(build.get('sha256')),
        }, sort_keys=True), flush=True)
        raise _Failure('hot upgrade 只接受相容且無 migration 的不同 build')
    return build


def _hot_switch(ctl, container, value, build, before, jobs, *, owned_ids=None):
    if owned_ids is None:
        _release_command(ctl, 'install', '--from', build['path'], '--expect-source-tree', build['source_tree'])
        _release_command(ctl, 'promote', 'build-' + build['release'], '--approve-sha256', build['sha256'])
    else:
        _release_command_owned(ctl, ('install', '--from', build['path'], '--expect-source-tree',
                                     build['source_tree']), 'exec release install', owned_ids)
        _release_command_owned(ctl, ('promote', 'build-' + build['release'], '--approve-sha256',
                                     build['sha256']), 'exec release promote', owned_ids)
    switched = _hot_wait(container, value, '未觀察到 release switch 關閉 Git gate', lambda d:
        d.get('switched') is True and d.get('git_effects_open') is False
        and (d.get('promotion') or {}).get('to_release') == build['release']
        and d['promotion'].get('state') == 'switched')
    if jobs and not _hot_same_jobs(jobs, switched):
        raise _Failure('release switch 期間本注入 claim 的 job 中斷')
    early = _verdict(ctl)
    if jobs:
        if early != 'refused_active_jobs':
            raise _Failure('release switch 期間 active job 的 exit-gate 判定不符')
    elif early != {'fail': {'reasons': ['git_effects_gate_closed']}}:
        raise _Failure('release switch 期間 exit-gate 提早 Pass 或未讀回 Git gate')
    _hot_call(container, 'continue', value)
    healthy = _hot_wait(container, value, '新 build／Git gate／reconcile 尚未收斂', lambda d:
        (d.get('promotion') or {}).get('to_release') == build['release']
        and d['promotion'].get('state') == 'healthy' and d.get('git_effects_open') is True
        and d.get('pending_git_operations') == 0 and d.get('schema') == build['schema']
        and (d.get('core') or {}).get('build') == build['build'])
    core = healthy['core']
    if healthy.get('daemon') != before.get('daemon') \
            or core.get('runtime_instance_id') != before['core'].get('runtime_instance_id') \
            or core.get('pid') == before['core'].get('pid') or core.get('nonce') == before['core'].get('nonce') \
            or healthy.get('exe_sha256') != build['sha256'] \
            or healthy.get('exe') != '/releases/build-' + build['release'] + '/thala-core' \
            or (jobs and not _hot_same_jobs(jobs, healthy)):
        raise _Failure('新 Core 或本注入 claim 的 job 身分／generation 不符')


def _hot_rc_subset(build, previous, out, fixtures):
    # INJ-04 is --fake only, so this is the F-RC4 test mode: the frozen list is read from the
    # running container, the entries are scenario results, and nothing lands in the report's
    # <out>/rc-subset/. Test-driver inputs, not product flags. The container entry pins both images.
    release, test = (os.environ.get(k) for k in ('THALA_M5_RELEASE_IMAGE','THALA_M5_TEST_IMAGE'))
    if not release or not test:
        raise _Failure('rc-subset 缺少已 pin 的測試 image')
    root = Path(out) / 'rc-subset-test'
    root.mkdir(parents=True, exist_ok=True)
    scenario = root / 'scenario.json'
    freeze_status, freeze_error = _target_helpers()._rc_read_freeze(None)
    if freeze_error or freeze_status is None:
        raise _Failure('rc-subset 讀不到凍結狀態')
    scenario.write_text(json.dumps(dict(freeze_status=freeze_status,
                                        promote=dict(build=build, previous_build=previous),
                                        entry_rc={name: 0 for name in fixtures})))
    result = subprocess.run(['bash', str(Path(__file__).with_name('m5.sh')), release, test,
                             '--case', 'F-RC4'], capture_output=True, text=True,
                            env=dict(os.environ, THALA_M5_EXIT_DIR=str(out),
                                     THALA_M5_RC_SCENARIO=str(scenario)),
                            stdin=subprocess.DEVNULL, check=False, timeout=600)
    print(result.stdout + result.stderr, end='', flush=True)
    if result.returncode:
        raise _Failure('rc-subset 未通過')
    if _read_json(root / 'rc-subset' / (build + '.json')) != dict(build=build, passed=True):
        raise _Failure('rc-subset 結果檔不符')


def _run_cz6(ctl):
    if _cohort_active(_status(ctl)):
        raise _Failure('cohort active claim 存在，未注入')
    container = _ci_test_container()
    bundle = _load_bundle(True)
    _ensure_freeze(ctl, bundle, True)
    value = _hot_value('m5-cz6', [])
    _hot_call(container, 'install', value)
    before = _hot_call(container, 'readback', value)
    status = _drain_status(ctl)
    if status['active_jobs'] != 0:
        print('F-CZ6 active-job readback ' + json.dumps({
            'active_jobs': status['active_jobs'],
            'pending_git_operations': status['pending_git_operations'],
        }, sort_keys=True), flush=True)
        raise _Failure('F-CZ6 要求沒有 active job')
    build = _hot_build(container, value)
    _hot_switch(ctl, container, value, build, before, [])
    if _verdict(ctl) != 'pass':
        raise _Failure('release switch 完成後 exit-gate 未通過')
    _hot_call(container, 'restore', value)
    print('OK F-CZ6 ' + CZ6_FIXTURE)


def _run_hot_upgrade(args, ctl):
    bundle = _load_bundle(True)
    container = _ci_test_container()
    _ensure_freeze(ctl, bundle, True)
    lane = _open_lane(ctl, bundle, 'INJ-04', args.run_id)
    base = 'inject-inj-04-' + args.run_id
    claims = [base, base+'-2', base+'-3']
    value = _hot_value(base, claims)
    met, injected, converged, failure, rc = False, 0, None, None, 4
    jobs, before = [], None
    owned_ops: set[str] = set()
    try:
        _hot_call(container, 'install', value)
        for n, claim in enumerate(claims):
            run = args.run_id if n == 0 else args.run_id+'-'+str(n+1)
            if _submit_claim(ctl, bundle, 'INJ-04', lane, run) != claim:
                raise _Failure('注入 claim id 不符')
        deadline = time.monotonic() + PRECONDITION_TIMEOUT_S
        while True:
            before = _hot_call(container, 'readback', value)
            status = _status(ctl)
            jobs = _hot_jobs(value, lane, status, before)
            if jobs:
                break
            if time.monotonic() >= deadline:
                rc = 3
                print('INJ-04 precondition summary ' + json.dumps({
                    'claims': [_precondition_diagnostic('INJ-04', claim, status, before)
                               for claim in claims],
                    'member_claims': [row.get('claim') for row in before.get('members', [])],
                    'core': {k: (before.get('core') or {}).get(k)
                             for k in ('build', 'runtime_instance_id')},
                }, ensure_ascii=False, sort_keys=True), flush=True)
                raise _Failure('precondition 未滿足，未注入')
            time.sleep(POLL_INTERVAL_S)
        # Recheck owner-49 immediately before the container-wide effect.
        if _cohort_active(_status(ctl)):
            rc = 3
            raise _Failure('cohort active claim 出現，未注入')
        build = _hot_build(container, value)
        met, injected = True, int(time.time())
        _hot_switch(ctl, container, value, build, before, jobs, owned_ids=owned_ops)
        try:
            _hot_rc_subset(build['build'], build['previous_build'], args.out,
                           bundle.freeze.get('rc_subset_fixtures') or [])
        except (_Failure, OSError, subprocess.SubprocessError):
            # §5.7(f): a failed subset stops the run and restores the old build.
            _release_command(ctl, 'rollback')
            restored = _hot_wait(container, value, 'rc-subset 失敗後 rollback 尚未收斂', lambda d:
                (d.get('core') or {}).get('build') == build['previous_build']
                and (d.get('promotion') or {}).get('state') == 'rolled_back'
                and d.get('git_effects_open') is True and d.get('exe_sha256') == before.get('exe_sha256'))
            if not _hot_same_jobs(jobs, restored):
                raise _Failure('rc-subset 失敗後 rollback 的 job 身分不符')
            raise
        rc0, heading, _, drain_ops = _cleanup_command(
            ctl, ['exec', 'drain', '--reason', 'operator'], 'exec drain')
        owned_ops.update(drain_ops)
        if rc0 or heading != OK_HEADING:
            raise _Failure('drain 未完成')
        _hot_call(container, 'release', value)
        _hot_wait(container, value, '本注入 claim 的 job 未正常收取',
                  lambda d: _hot_same_jobs(jobs, d, collected=True))
        for claim in claims:
            r, h, _, cancel_ops = _cleanup_command(
                ctl, ['exec', 'cancel', claim, '--reason', '故障注入 job 收斂已驗證'], 'exec cancel')
            owned_ops.update(cancel_ops)
            if r or h != OK_HEADING:
                raise _Failure('注入 claim 結案失敗')
        deadline = time.monotonic() + CONVERGENCE_TIMEOUT_S
        while True:
            drain_status = _drain_status(ctl)
            closure = _hot_call(container, 'readback', value)
            members = closure.get('members', [])
            closed = len(members) == len(claims) \
                and {member.get('claim') for member in members} == set(claims) \
                and all(member.get('closed') is True for member in members)
            if drain_status['active_jobs'] == 0 and closed \
                    and _verdict(ctl) == 'pass':
                break
            if time.monotonic() >= deadline:
                status = _status(ctl)
                print('INJ-04 close summary ' + json.dumps({
                    'status_active_jobs': status.get('active_jobs'),
                    'drain_active_jobs': drain_status.get('active_jobs'),
                    'pending_git_operations': drain_status.get('pending_git_operations'),
                    'status_claims': [dict(claim=c,
                        closed=(_claim_view(status, c) or {}).get('closed'),
                        view_stale=(_claim_view(status, c) or {}).get('view_stale')) for c in claims],
                    'durable_claims': [dict(claim=m.get('claim'), closed=m.get('closed'),
                        lane=m.get('lane'), target=m.get('target')) for m in members],
                    'exit_gate': _verdict(ctl),
                }, ensure_ascii=False, sort_keys=True), flush=True)
                raise _Failure('drain／結案後 exit-gate 尚未收斂')
            time.sleep(POLL_INTERVAL_S)
        after = _hot_call(container, 'readback', value)
        if not _hot_same_jobs(jobs, after, collected=True) or after.get('pending_git_operations') != 0 \
                or after.get('git_effects_open') is not True:
            raise _Failure('結案後本注入 claim 的 job／Git gate 不符')
        _hot_call(container, 'restore', value)
        converged, rc = int(time.time()), 0
    except (_Failure,OSError,ValueError,KeyError,TypeError,AssertionError,subprocess.SubprocessError) as error:
        failure = str(error)
    lost, read_failure = _lost_jobs(before if met else None, lambda: _hot_call(container, 'readback', value))
    if read_failure and not failure:
        failure, rc = read_failure, 4
    gate = {'fail': {'reasons':[failure]}} if failure else 'pass'
    def classify_hot_upgrade_ops():
        _classify_hot_upgrade_ops(ctl, claims[0], owned_ids=owned_ops)
        _classify_core_cleanup_ops(ctl, claims[0], owned_ids=owned_ops)
    facts, audit_failure = _apply_convergence(ctl, len(lost), ready=gate == 'pass',
                                              before_operator_audit=classify_hot_upgrade_ops)
    if audit_failure:
        failure, rc = audit_failure, 4
    for claim in claims:
        _append(args.out,args.run_id,_record(args.run_id,CASES['INJ-04'],lane,claim,injected,met,converged,gate,
                                            dict(facts, lost_jobs=lost.count(claim))))
    if failure:
        print(('NOT_COUNTED' if rc == 3 else 'FAILED')+' INJ-04 '+failure+'，現場已保留',file=sys.stderr)
    else:
        print('OK INJ-04 三個 claim 的 job／generation 收斂')
    return rc


def _target_helpers():
    return _fixture_module('m5_target_helpers',Path(__file__).with_name('m5_fault_gate.py'))


def _target_value(claim):
    plan=_read_json(CLAIM_TEMPLATE.parent.parent/'wp9-plan.json')
    plan.update(claim=claim,id='plan-'+claim)
    return dict(claim=claim,scenario='INJ-09',plan=plan,probe='EXPECTED = \"M5 injection candidate\"\n',
                recovery_source=RECOVERY_SUPPORT.read_text(),material_source=INJECTION_SUPPORT.read_text())


def _target_ready(claim,status,data):
    try:
        view=_claim_view(status,claim)
        merges=[r for r in data['git_operations'] if r['kind']=='merge']
        if not view or view.get('closed') is not False or len(merges)!=1 or not data['jobs']:
            return False
        op=merges[0]
        ship=next(s for s in data['ships'] if s['ship_candidate_id']==op['ship_candidate_id'])
        intent=next(i for i in data['intents'] if i['operation_id']==op['operation_id'])
        approvals=data['approvals']
        return (op['claim_id']==ship['claim_id']==claim and op['target_branch']=='m5-inject'
                and op['result_kind'] is None and data['cas']['operation']==op['operation_id']
                and ship['expected_target_commit']==op['expected_target_commit']==intent['expected_old']==data['target']
                and intent['planned_commit']!=data['target'] and len(approvals)==1
                and approvals[0]['kind']=='final_approval' and approvals[0]['claim_id']==claim
                and ship['created_seq']<approvals[0]['created_seq']<op['requested_seq'])
    except (KeyError,TypeError,StopIteration):
        return False


def _target_closed_and_collected(data,drain):
    jobs=data.get('jobs')
    return (data.get('closure')=='done' and isinstance(jobs,list) and bool(jobs)
            and all(row.get('state')=='terminal' and row.get('terminal_collected')==1
                    for row in jobs if isinstance(row,dict))
            and all(isinstance(row,dict) for row in jobs)
            and drain.get('active_jobs')==0 and drain.get('pending_git_operations')==0)


def _target_converged(claim,before,after,moved):
    try:
        if after.get('target_marker')!='M5 target movement' or after['closure']!='done' or after['trial']!=before['trial'] or after['main']!=before['main'] \
                or after['approvals']!=before['approvals']:
            return False
        ops=after['git_operations']
        if any(r['claim_id']!=claim for r in ops+after['ships']+after['candidates']+after['jobs']):
            return False
        if {(j['job_id'],j['attempt']) for j in before['jobs']}-{(j['job_id'],j['attempt']) for j in after['jobs']}:
            return False
        first=next(r for r in ops if r['operation_id']==before['cas']['operation'])
        if first['result_kind']!='failed' or json.loads(first['failure_json'])!={'expected_target_mismatch':{'actual':moved}}:
            return False
        merges=[r for r in ops if r['kind']=='merge']
        if len(merges)!=2:
            return False
        last=next(r for r in merges if r['operation_id']!=first['operation_id'])
        ship=next(s for s in after['ships'] if s['ship_candidate_id']==last['ship_candidate_id'])
        if (last['result_kind']!='succeeded' or last['target_branch']!='m5-inject'
                or last['expected_target_commit']!=moved or ship['expected_target_commit']!=moved
                or ship['ship_candidate_id']==first['ship_candidate_id']
                or ship['created_seq']<=first['completed_seq']
                or last['receipt_commit']!=after['target'] or after['parents'][0]!=moved
                or last['receipt_tree']!=ship['result_tree'] or last['receipt_strategy']!='merge_commit'):
            return False
        source=next(c for c in after['candidates'] if c['candidate_id']==ship['source_candidate_id'])
        old_ship=next(s for s in before['ships'] if s['ship_candidate_id']==first['ship_candidate_id'])
        old=next(c for c in after['candidates'] if c['candidate_id']==old_ship['source_candidate_id'])
        origin=json.loads(source['lineage_json'])['origin']
        if source['base_commit']!=moved or source['work_diff_id']!=old['work_diff_id'] \
                or origin!={'kind':'resync','data':{'from':old['candidate_id'],'new_base':moved}}:
            return False
        resync=next(r for r in ops if r['kind']=='resync' and r['result_kind']=='succeeded'
                    and r['result_candidate_id']==source['candidate_id'] and r['expected_target_commit']==moved)
        if not first['completed_seq']<resync['completed_seq']<=ship['created_seq']:
            return False
        for e in after['evidence']:
            if e['claim_id']==claim and e['producer_kind']=='gate' and e['subject_kind']=='ship_candidate' \
                    and e['subject_id']==ship['ship_candidate_id'] and e['gate_identity']==hashlib.sha256(b'["integration",1]').hexdigest() \
                    and e['accepted']==1 and e['verdict']=='pass' \
                    and ship['created_seq']<e['created_seq']<last['requested_seq']:
                key=(e['origin_job_id'],e['origin_attempt'])
                job=next(j for j in after['jobs'] if (j['job_id'],j['attempt'])==key)
                result=next(r for r in after['results'] if (r['job_id'],r['attempt'])==key)
                if job['terminal_collected']==1 and result['acceptance']=='applied' and result['outcome']=='completed':
                    return True
        return False
    except (KeyError,ValueError,TypeError,StopIteration,IndexError):
        return False


def _advance_heading(result):
    # advance-target 的首行就是腳本自己的判定行，不是 exec 內層命令的包裝首行。
    return result.stdout.partition('\n')[0]


def _advance_moved(result,old,commit):
    return result.returncode==0 \
        and _advance_heading(result)==f'OK advance-target branch=m5-inject old={old} new={commit}'


def _run_target_movement(args,ctl):
    if not args.fake:
        print('FAILED INJ-09 注入只允許 --fake',file=sys.stderr)
        return 4
    helpers=_target_helpers()
    bundle=_load_bundle(True)
    container=_ci_test_container()
    if any(not row.get('closed',False) for row in _status(ctl)['claims']):
        raise _Failure('INJ-09 要求沒有其他 active claim')
    _ensure_freeze(ctl,bundle,True)
    lane=_open_lane(ctl,bundle,'INJ-09',args.run_id)
    case_signoffs=[row.get('signoff_id') for row in bundle.signoffs
                   if isinstance(row,dict) and row.get('subject')=='lane_open'
                   and row.get('subject_ref')=='INJ-09']
    if len(case_signoffs)!=1 or not isinstance(case_signoffs[0],str):
        raise _Failure('INJ-09 沒有唯一 owner 簽註供 final approval 分類')
    owned_ops:set[str]=set()
    claim=f'inject-inj-09-{args.run_id}'
    value=_target_value(claim)
    def call(operation):
        return helpers._target_call(container,operation,value)
    met,injected,converged,failure,before=False,0,None,None,None
    try:
        initial=call('readback')
        seed=call('seed')
        result=helpers.target_advance(ctl,container,bundle.host_root,seed['commit'])
        if not _advance_moved(result,seed['old'],seed['commit']):
            raise _Failure('INJ-09 gate 素材未準備')
        call('install')
        _submit_claim(ctl,bundle,'INJ-09',lane,args.run_id)
        deadline=time.monotonic()+PRECONDITION_TIMEOUT_S
        approved=False
        while True:
            before=call('readback')
            if before['trial']!=initial['trial'] or before['main']!=initial['main']:
                raise _Failure('INJ-09 trial／main 在準備或 approval 期間改變')
            if _target_ready(claim,_status(ctl),before):
                if before['target']!=seed['commit']:
                    raise _Failure('INJ-09 approval 的 target 不是準備 commit')
                break
            if not approved:
                for index,q in enumerate(before.get('questions',[])):
                    if isinstance(q,dict) and 'final_approval' in q:
                        code,heading,_,owned=_cleanup_command(ctl,
                            ['exec','decide','--claim',claim,'--question',str(index),
                             '--answer',f'/claim/m5-inj/INJ-09/{claim}/approve.json'],
                            'exec decide')
                        owned_ops.update(owned)
                        if code or heading!=OK_HEADING:
                            raise _Failure('INJ-09 final approval 失敗')
                        approved=True
                        break
            if time.monotonic()>=deadline:
                raise _Failure('precondition 未滿足，未注入')
            time.sleep(POLL_INTERVAL_S)
        commits=call('commits')
        if commits.get('old')!=before['target'] or not re.fullmatch(r'[0-9a-f]{40}|[0-9a-f]{64}',commits.get('commit','')) \
                or commits['commit']==before['target']:
            raise _Failure('INJ-09 fixture commit 不符')
        met=True
        # Product command, not a direct fixture update-ref. The same helper also
        # checks this invocation's ops record in the container acceptance run.
        result=helpers.target_advance(ctl,container,bundle.host_root,commits['commit'])
        if not _advance_moved(result,commits['old'],commits['commit']):
            raise _Failure('INJ-09 advance-target 失敗')
        injected=int(time.time())
        call('release')
        deadline=time.monotonic()+CONVERGENCE_TIMEOUT_S
        while True:
            after=call('readback')
            if after['trial']!=initial['trial'] or after['main']!=initial['main']:
                raise _Failure('INJ-09 trial／main 在收斂期間改變')
            if _target_converged(claim,before,after,commits['commit']):
                converged=int(time.time());break
            if time.monotonic()>=deadline:
                raise _Failure('INJ-09 CAS／resync／verify／rebind 未收斂')
            time.sleep(POLL_INTERVAL_S)
        deadline=time.monotonic()+CONVERGENCE_TIMEOUT_S
        while True:
            after=call('readback')
            drain=_drain_status(ctl)
            if _target_closed_and_collected(after,drain):
                break
            if time.monotonic()>=deadline:
                status=_status(ctl);view=_claim_view(status,claim)
                print('INJ-09 closure wait ' + json.dumps({
                    'durable_closure': after.get('closure'),
                    'status_closed': view.get('closed') if view else None,
                    'status_view_stale': view.get('view_stale') if view else None,
                    'status_active_jobs': status.get('active_jobs'),
                    'drain_active_jobs': drain.get('active_jobs'),
                    'pending_git_operations': drain.get('pending_git_operations'),
                    'jobs': [{'persona': row.get('persona'), 'state': row.get('state'),
                              'terminal_collected': row.get('terminal_collected')}
                             for row in after.get('jobs', [])],
                    'operations': [{'kind': row.get('kind'), 'result_kind': row.get('result_kind'),
                                   'failure_json': row.get('failure_json')}
                                  for row in after.get('git_operations', [])],
                    'questions': [row.get('kind') for row in after.get('questions', [])
                                 if isinstance(row, dict)],
                }, ensure_ascii=False, sort_keys=True), flush=True)
                raise _Failure('INJ-09 尚未完成結案／job 收取')
            time.sleep(POLL_INTERVAL_S)
        call('restore')
    except (helpers._Failure,_Failure,OSError,ValueError,KeyError,TypeError,subprocess.SubprocessError) as error:
        failure=str(error);converged=None
    # Keep a failed claim and its shim for diagnosis, matching other drivers.
    if not failure:
        rc,heading,_=_ctl(ctl,'exec','drain','--reason','operator')
        if rc or heading!=OK_HEADING:
            failure='drain 未完成'
    gate=_verdict(ctl)
    lost,read_failure=_lost_jobs(before if met else None,lambda:call('readback'))
    failure=failure or read_failure
    def classify_injection_ops():
        _classify_recovery_ops(ctl,claim,owned_ids=owned_ops,signoff=case_signoffs[0])
    facts, audit_failure = _apply_convergence(
        ctl, len(lost), ready=not failure and gate=='pass', before_operator_audit=classify_injection_ops)
    if audit_failure:
        failure = failure or audit_failure
    _append(args.out,args.run_id,_record(args.run_id,CASES['INJ-09'],lane,claim,injected,met,converged,gate,facts))
    if failure or gate!='pass':
        print(f'FAILED INJ-09 {failure or "exit-gate 未通過"}，現場已保留',file=sys.stderr)
        return 3 if not met and failure=='precondition 未滿足，未注入' else 4
    print('OK INJ-09 CAS／resync／verify／rebind 收斂')
    return 0


def _run_target_refusals(helpers,run,case):
    ctl=str(helpers.THALA_CTL)
    bundle=_load_bundle(True)
    _ci_test_container()
    _ensure_freeze(ctl,bundle,True)
    value=_target_value('inject-inj-09-refusal')
    def call(operation):
        return helpers._target_call(run.name,operation,value)
    before=call('readback');commits=call('commits')
    branches=('m5-inject',) if case=='F-C7R3' else ('m5-trial','main')
    for branch in branches:
        result=helpers.target_advance(ctl,run.name,run.host_root,commits['commit'],branch=branch,
                                     race=commits if case=='F-C7R3' else None)
        # 拒絕理由要對：沒有 active 凍結等其他 REFUSED 不能算 CAS 或 inject_branch 擋下。
        reason=f"old={commits['old']} " if case=='F-C7R3' else '不是凍結的 inject_branch='
        if result.returncode!=3 \
                or not _advance_heading(result).startswith(f'REFUSED advance-target branch={branch} {reason}'):
            raise _Failure('advance-target 未拒絕')
        after=call('readback')
        expected=commits['race'] if case=='F-C7R3' else before['target']
        if after['target']!=expected or after['trial']!=before['trial'] or after['main']!=before['main']:
            raise _Failure('advance-target 拒絕後 ref 改變')


def _run_fault(args, ctl: str) -> int:
    if _t0_injection() and (not args.fake or args.scenario != 'INJ-06'):
        raise _Failure('共用 T0 runtime fault adapter 只接受 --fake INJ-06')
    if args.scenario == "INJ-09":
        return _run_target_movement(args,ctl)
    if args.scenario == "INJ-05":
        return _run_provider_corruption(args, ctl)
    if args.scenario in ("INJ-06", "INJ-07", "INJ-08", "INJ-10"):
        return _run_fake_injection(args, ctl)
    case, scenario = CASES[args.scenario], SCENARIOS[args.scenario]
    upgrade = args.scenario == "INJ-04"
    if upgrade and not args.fake:
        print("FAILED INJ-04 注入只允許 --fake", file=sys.stderr)
        return 4
    if args.scenario == "INJ-01" and args.fake and scenario.inject is None:
        return _run_core_kill(args, ctl)
    recovery = args.scenario in ("INJ-02", "INJ-03")
    if (not recovery and not upgrade and scenario.precondition is None) or (scenario.inject is None and not args.fake):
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
    if upgrade:
        return _run_hot_upgrade(args, ctl)
    if recovery:
        return _run_recovery(args, ctl)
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


def _run_rehearsal(args, ctl: str) -> int:
    # T0 uses a disposable ci-test volume and the image-generated fake freeze.
    # Never install a fake freeze in the real trial path.
    if args.fake:
        sys.path.insert(0, str(Path(__file__).resolve().parent))
        from m5_t0 import main as t0_main
        command = ['--case', 'F-T0-1', '--release', args.release_image,
                   '--test', args.test_image, '--run-id', args.run_id, '--out', str(args.out),
                   '--parallel-window-secs', str(args.parallel_window_secs)]
        for flag, value in (('--prod', args.prod_image), ('--source-tree', args.source_tree),
                            ('--upgrade-release', args.upgrade_release), ('--upgrade-test', args.upgrade_test),
                            ('--upgrade-prod', args.upgrade_prod)):
            if value:
                command += [flag, value]
        if args.smoke:
            command.append('--smoke')
        return t0_main(command)
    return _run_observe(args, ctl)


def _run_id(value: str) -> str:
    if not RUN_ID.fullmatch(value):
        raise argparse.ArgumentTypeError("run id 只能用英數與 . _ -，最長 64 字")
    return value


def _fi_profile(config=None, model=None):
    if config is None:
        config = _read_json(_load_bundle(True).host_root / "config" / "daemon.json")
    if model is None:
        model = _fi_model("pi")
    profiles = [p for p in config["api_profiles"] if model in p["models"]]
    if len(profiles) != 1:
        raise _Failure("FI pi 模型缺少唯一 profile")
    profile = profiles[0]
    expected_key = {"anthropic": "pi/key", "google_vertex": "pi/vertex-key"}.get(profile.get("endpoint"))
    if expected_key is None or profile.get("key_file") != expected_key:
        raise _Failure("FI profile 端點或憑證路徑不受支援")
    return profile


def _provider_config(config):
    # Retain the complete configured profiles and shared budgets.
    tables = [t for t in config['harness_tables'] if t['harness'] == 'pi']
    if len(tables) != 1:
        raise _Failure('缺少 pi 出貨表')
    tables[0]['dispatch_enabled'] = True
    config['harness_executables']['pi'] = '/claim/m5-inj/pi'
    config['concurrency_limits'] = {'global':2, 'default_per_subscription':2,
                                  'per_subscription':{}, 'per_provider':{}}
    # R105-F10：pi profile 的共享預算與 Vertex 假環境改由 fixture 包絡推導（F10 前寫死
    # google-vertex 10000）。image 預設只帶 anthropic 預算，缺額的 profile 在派工交易回
    # BudgetExhausted 而被靜默略過。
    template = json.loads((Path(__file__).with_name('fixtures') / 'm5-fault-gate'
                           / 'freeze-template.json').read_text(encoding='utf-8'))
    limits = config.setdefault('api_budget_limits', {})
    for row in template['envelope']['per_harness']:
        if row['harness'] == 'pi' and row.get('profile'):
            limits.setdefault(row['profile'], row['limit']['value'])
    for profile in config['api_profiles']:
        if profile.get('endpoint') == 'google_vertex' and not profile.get('provider_env'):
            profile['provider_env'] = {'GOOGLE_CLOUD_PROJECT': 'm5-fake',
                                       'GOOGLE_CLOUD_LOCATION': 'global'}


def _configure_injection_runtime(config, scenario):
    config['harness_executables']['claude'] = '/claim/m5-inj/claude'
    if scenario in ('INJ-01', 'INJ-02', 'INJ-03', 'INJ-04', 'INJ-05',
                    'INJ-06', 'INJ-07', 'INJ-08', 'INJ-09', 'INJ-10'):
        _provider_config(config)
    if scenario == 'INJ-04':
        # Three live claims are a precondition of the hot-upgrade injection.
        # Apply this after _provider_config, which supplies the default of two.
        config['concurrency_limits'] = {'global':3, 'default_per_subscription':3,
                                        'per_subscription':{}, 'per_provider':{}}
        config['job_timeout_secs'] = dict(planner=180, builder=900, reviewer=180)
    elif scenario in ('INJ-02', 'INJ-03'):
        # Authorization carries workspace slots; runtime concurrency remains one.
        config['concurrency_limits']['global'] = 1


def container_fixture(release, test, case, *, evidence=None, tamper=False):
    """m5.sh entry. Disposable ci-test runtime; never starts the release image.

    Reuse WP17-15's volume initialization, source pack and fake-freeze generator.
    Always retire owned Docker resources; failures retain only host-side evidence.
    """
    import shutil
    import tempfile
    helpers = _fixture_module('m5_fault_gate_host', Path(__file__).with_name('m5_fault_gate.py'))
    scenario = ({'F-CZ6':'INJ-04', **{c:'INJ-09' for c in helpers.C7_CASES}} | {('F-' + key): key for key in
                ('INJ-01', 'INJ-02', 'INJ-03', 'INJ-04', 'INJ-05', 'INJ-06', 'INJ-07', 'INJ-08', 'INJ-09', 'INJ-10')})[case]
    if tamper and scenario != 'INJ-06':
        raise ValueError('tamper 僅限 INJ-06')  # True＝改 witness 列，'job'＝刪 job 列
    directory = Path(tempfile.mkdtemp(prefix='thala-m5-injection-', dir=os.environ.get('TMPDIR')))
    evidence_dir = Path(tempfile.mkdtemp(prefix='thala-m5-injection-evidence-', dir=directory.parent))
    if evidence is not None:
        evidence.update(records=[], driver_returncode=None, output='', directory=str(evidence_dir))
    env = {key: value for key, value in os.environ.items() if key in helpers.DOCKER_ENVIRONMENT}
    env.update(HOME=str(directory), LANG='C.UTF-8', PYTHONDONTWRITEBYTECODE='1')
    run = helpers._Inj12Run('docker', env, 'F-INJ-12', directory)
    run.evidence = evidence_dir
    succeeded = False
    preserve_evidence = False
    failure = None
    success_line = None
    try:
        release_id, release_labels = helpers._pin_image('docker', env, release, 'ci-release', 'release')
        test_id, test_labels = helpers._pin_image('docker', env, test, 'ci-test', 'test')
        tree = helpers._source_tree(release_labels, test_labels)
        pack = helpers._source_pack(tree, directory)
        result = run.dock('run', '--rm', '--name', run.name + '-config', '--network', 'none',
                          '--read-only', '--cap-drop=ALL', '--security-opt=no-new-privileges',
                          '--entrypoint', 'cat', test_id, '/opt/thala/daemon.default.json')
        run.check(result, '讀取測試設定')
        config = json.loads(result.stdout)
        _configure_injection_runtime(config, scenario)
        helpers.align_capability_tiers(config)
        if scenario in ('INJ-03','INJ-09'):
            config.setdefault('inherited_env',{})['THALA_GIT_BIN'] = '/claim/m5-inj/git'
        config.setdefault('inherited_env',{})['THALA_FAKE_SCENARIO'] = '/claim/m5-inj/discovery.json'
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
        if scenario == 'INJ-03':
            for kind in helpers.VOLUMES:
                run.check(run.dock('volume','create','--label','thala.installer-run='+run.name,run.name+'-'+kind), '建立 restart 暫存 volume')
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
        recovery = scenario in ('INJ-02','INJ-03')
        setup = helpers.TARGET_SUPPORT if scenario == 'INJ-09' else (HOT_UPGRADE_SUPPORT if scenario == 'INJ-04' else CORE_KILL_SUPPORT if scenario == 'INJ-01' else RECOVERY_SUPPORT if recovery else PROVIDER_SUPPORT if scenario == 'INJ-05' else INJECTION_SUPPORT).read_text()
        setup_value = {'material_source':INJECTION_SUPPORT.read_text()} if recovery or scenario in ('INJ-01','INJ-04','INJ-05') else {}
        if scenario == 'INJ-09':
            setup_value=_target_value('inject-inj-09-fixture')
        if scenario == 'INJ-05':
            data = helpers._fixture('freeze-template.json')['measurement_input']
            builders = [model for model in data['builders'] if model['harness'] == 'pi']
            if not builders:
                raise _Failure('INJ-05 fixture 缺少 pi builder')
            setup_value.update(pi_model=builders[0]['model'],
                               pi_profile=_fi_profile(config, builders[0]['model']))
        name = run.name + '-inputs'
        run.containers.append(name)
        setup_result = run.dock('run', '--rm', '-i', '--name', name, '--network', 'none', '--read-only',
                                '--user', '0', '--cap-drop=ALL', *helpers.CAPABILITIES,
                                '--security-opt=no-new-privileges', *run.mounts, *input_mounts,
                                '--entrypoint', 'python3', test_id, '-I', '-c', setup, 'prepare',
                                stdin=json.dumps(setup_value).encode())
        run.check(setup_result, '準備注入素材')
        run.write_bundle(run.generate(test_id))
        if scenario == 'INJ-03':
            # The existing container is resumed by up; its mounts stay intact.
            run.containers.append(run.name)
            run.check(run.dock('run','-d','--name',run.name,'--label','thala.installer-run='+run.name,
                               '--network','none','--read-only','--cap-drop=ALL',*helpers.CAPABILITIES,
                               '--security-opt=no-new-privileges','--pids-limit','4096',
                               '--tmpfs','/run/thala:rw,nosuid,nodev,mode=0755',
                               '--tmpfs','/tmp:rw,exec,nosuid,nodev,mode=1777',*run.mounts,*run.binds,
                               '--env','THALA_CONFIG=/etc/thala/daemon.json',
                               '--env','THALA_CLAUDE_BIN=/claim/m5-inj/claude',
                               '--env','THALA_PI_BIN=/claim/m5-inj/pi',test_id), '啟動 restart 注入容器')
            run.ctl_env.update(THALA_IMAGE=test_id,THALA_CONTAINER_TEST_IMAGE='1',
                               THALA_HOST_DISK_CRITICAL_GIB='0',THALA_HOST_DISK_HYSTERESIS_GIB='0')
        elif scenario == 'INJ-04':
            # thala-init deliberately filters test handshake env. Keep this ci-test-only
            # daemon entry after normal volume initialization, but preserve the deployed
            # PID-1 supervisor contract so daemon-ready.json never records PID 1.
            run.containers.append(run.name)
            run.check(run.dock('run','-d','--name',run.name,'--network','none','--read-only',
                               '--cap-drop=ALL',*helpers.CAPABILITIES,'--security-opt=no-new-privileges',
                               '--pids-limit','4096','--tmpfs','/run/thala:rw,nosuid,nodev,mode=0755',
                               '--tmpfs','/tmp:rw,exec,nosuid,nodev,mode=1777',*run.mounts,*run.binds,
                               '--env','THALA_CONFIG=/etc/thala/daemon.json',
                               '--env','THALA_RUNTIME_INSTANCE_ID='+run.name,
                               '--env','THALA_CLAUDE_BIN=/claim/m5-inj/claude',
                               '--env','THALA_PI_BIN=/claim/m5-inj/pi',
                               '--env','THALA_TEST_RELEASE_PAUSE=switched',
                               '--env','THALA_TEST_RELEASE_PAUSE_DIR=/claim/m5-inj/INJ-04/switch',
                               '--entrypoint','/usr/bin/tini',test_id,'-s','--',
                               '/opt/thala/bin/thala-daemon'), '啟動 hot upgrade 測試容器')
        else:
            # thala-daemon resolves harness executables from its process environment at
            # startup, replacing config.harness_executables. Point only this disposable
            # ci-test runtime at the injected wrappers; keep the M5 dispatch/tier tables.
            run.boot_env += ('--env', 'THALA_CLAUDE_BIN=/claim/m5-inj/claude')
            run.boot_env += ('--env', 'THALA_PI_BIN=/claim/m5-inj/pi')
            run.boot(test_id)
        run.wait('core-ready', case=case)
        run.ctl_env.update(THALA_M5_RELEASE_IMAGE=release_id, THALA_M5_TEST_IMAGE=test_id)
        if tamper:
            run.ctl_env['THALA_M5_INJ11_TAMPER'] = 'job' if tamper == 'job' else '1'
        if case in ('F-CZ6','F-C7R3','F-C7R7'):
            # Test infrastructure entry, no additional product CLI flag.
            saved = dict(os.environ)
            try:
                os.environ.clear()
                os.environ.update(run.ctl_env)
                if case == 'F-CZ6':
                    _run_cz6(str(helpers.THALA_CTL))
                else:
                    _run_target_refusals(helpers,run,case)
            finally:
                os.environ.clear()
                os.environ.update(saved)
            success_line = 'PASS '+case+' '+(CZ6_FIXTURE if case=='F-CZ6' else helpers.C7_CASES[case])
            succeeded = True
        else:
            result = subprocess.run([sys.executable, '-I', str(Path(__file__).resolve()), '--mode', 'fault',
                                     '--fake', '--scenario', scenario, '--out', str(run.evidence),
                                     '--run-id', 'fixture', '--thala-ctl', str(helpers.THALA_CTL)],
                                    env=run.ctl_env, text=True, capture_output=True, check=False,
                                    timeout=1200 if scenario == 'INJ-04' else 600 if scenario in ('INJ-05','INJ-08') else 360)
            driver_output = result.stdout + result.stderr
            if evidence is not None:
                evidence.update(driver_returncode=result.returncode, output=driver_output)
            print(driver_output, end='', flush=True)
            path = run.evidence / 'faults/fixture.jsonl'
            if path.is_file():
                jsonl = path.read_text()
                if evidence is not None:
                    evidence['jsonl'] = jsonl
                print(jsonl, end='', flush=True)
                records = [json.loads(line) for line in jsonl.splitlines()]
                if evidence is not None:
                    evidence['records'] = records
            else:
                records = []
            if tamper:
                preserve_evidence = True
                succeeded = True
            else:
                if result.returncode:
                    raise _Failure(f'driver 退出碼 {result.returncode}')
                expected_records = 3 if scenario == 'INJ-04' else 1
                if len(records) != expected_records or any(
                        not isinstance(record, dict)
                        or record.get('scenario') != CASES[scenario].kind
                        or not isinstance(record.get('claim'), str) or not record['claim']
                        or not isinstance(record.get('lane_id'), str) or not record['lane_id']
                        or type(record.get('precondition_met')) is not bool
                        or record['precondition_met'] is not True
                        or type(record.get('converged_unix')) is not int
                        or record['converged_unix'] <= 0
                        or type(record.get('exit_gate')) is not str
                        or record['exit_gate'] != 'pass'
                        or type(record.get('lost_jobs')) is not int
                        or record['lost_jobs'] != 0
                        or type(record.get('witness_consistent')) is not bool
                        or record['witness_consistent'] is not True
                        or type(record.get('operator_audit_clean')) is not bool
                        or record['operator_audit_clean'] is not True
                        for record in records):
                    raise _Failure('注入 JSONL 無法判讀')
                succeeded = True
    except (helpers._Failure, _Failure, OSError, ValueError, KeyError, subprocess.SubprocessError,
            KeyboardInterrupt) as error:
        failure = str(error)
    finally:
        if not succeeded:
            run.diagnostics()
        cleanup_errors = run.cleanup()
        if cleanup_errors:
            succeeded = False
            failure = '；'.join(filter(None, [failure, *cleanup_errors]))
        shutil.rmtree(directory, ignore_errors=True)
        if succeeded and not preserve_evidence:
            shutil.rmtree(evidence_dir, ignore_errors=True)

    if not succeeded:
        print(f'FAIL {case} {failure or "fixture failed"}；現場保留於 {evidence_dir}', flush=True)
        return 1
    if success_line is not None:
        print(success_line, flush=True)
    elif not tamper:
        print(f'PASS {case} {helpers.C7_CASES.get(case, CASES[scenario].fixture)}', flush=True)
    return 0


def _inj11_scenarios(release, test, *, evidence=None):
    """Run the ten independent fault scenarios in order and retain their evidence."""
    aggregate = evidence if evidence is not None else {}
    aggregate.setdefault('scenarios', [])
    aggregate.setdefault('records', [])
    claims = set()
    for number in range(1, 11):
        case = f'F-INJ-{number:02d}'
        scene = {}
        result = container_fixture(release, test, case, evidence=scene)
        item = {'case': case, **scene}
        aggregate['scenarios'].append(item)
        records = scene.get('records')
        if isinstance(records, list):
            aggregate['records'].extend(records)
        scenario = f'INJ-{number:02d}'
        expected_count = 3 if scenario == 'INJ-04' else 1
        if result != 0 or scene.get('driver_returncode') != 0 \
                or not isinstance(records, list) or len(records) != expected_count:
            return 1
        for record in records:
            if not isinstance(record, dict) or record.get('scenario') != CASES[scenario].kind \
                    or not isinstance(record.get('claim'), str) or not record['claim'] \
                    or record['claim'] in claims \
                    or not isinstance(record.get('lane_id'), str) or not record['lane_id'] \
                    or type(record.get('precondition_met')) is not bool \
                    or record['precondition_met'] is not True \
                    or type(record.get('converged_unix')) is not int \
                    or record['converged_unix'] <= 0 \
                    or record.get('exit_gate') != 'pass' \
                    or type(record.get('lost_jobs')) is not int or record['lost_jobs'] != 0 \
                    or record.get('witness_consistent') is not True \
                    or record.get('operator_audit_clean') is not True:
                return 1
            claims.add(record['claim'])
    return 0


INJ11_FIXTURE = 'm5_inj11_each_scenario_converges_exit_gate_witness_ops'


def inj11_fixture(release, test, case, *, evidence=None):
    if case != 'F-INJ-11':
        print(f'FAIL {case} inj11_fixture 僅支援 F-INJ-11', flush=True)
        return 1
    aggregate = evidence if evidence is not None else {}
    aggregate.setdefault('scenarios', [])
    aggregate.setdefault('records', [])

    # 1. 跑十個正例情境
    pos_evidence = {}
    rc = _inj11_scenarios(release, test, evidence=pos_evidence)
    aggregate['positive'] = pos_evidence
    if isinstance(pos_evidence.get('scenarios'), list):
        aggregate['scenarios'].extend(pos_evidence['scenarios'])
    if isinstance(pos_evidence.get('records'), list):
        aggregate['records'].extend(pos_evidence['records'])
    if rc != 0:
        print(f'FAIL {case} 正例情境收斂未通過', flush=True)
        return 1

    # 2. 執行獨立反例（刻意直連 sqlite 改一列）
    tamper_scene = {}
    tamper_result = container_fixture(release, test, 'F-INJ-06', evidence=tamper_scene, tamper=True)
    aggregate['counterexample'] = tamper_scene
    aggregate['scenarios'].append({'case': 'F-INJ-11-counterexample', **tamper_scene})
    if tamper_result != 0:
        print(f'FAIL {case} 反例容器啟動或執行失敗；現場保留於 {tamper_scene.get("directory", "")}', flush=True)
        return 1

    # 3. 驗收反例證據
    driver_rc = tamper_scene.get('driver_returncode')
    output = tamper_scene.get('output', '')
    records = tamper_scene.get('records')

    if driver_rc != 4:
        print(f'FAIL {case} 反例 driver 退出碼為 {driver_rc}（預期 4）；現場保留於 {tamper_scene.get("directory", "")}', flush=True)
        return 1

    if '收斂檢查未通過' not in output:
        print(f'FAIL {case} 反例缺少收斂失敗訊息；現場保留於 {tamper_scene.get("directory", "")}', flush=True)
        return 1

    if 'OK state_witness 改列完成' not in output:
        print(f'FAIL {case} 反例缺少成功改列標記；現場保留於 {tamper_scene.get("directory", "")}', flush=True)
        return 1

    if 'state_witness_mismatch' not in output:
        print(f'FAIL {case} 反例缺少實際 state_witness_mismatch 證據；現場保留於 {tamper_scene.get("directory", "")}', flush=True)
        return 1

    if not isinstance(records, list) or len(records) != 1:
        print(f'FAIL {case} 反例 JSONL 紀錄不存在或筆數不符；現場保留於 {tamper_scene.get("directory", "")}', flush=True)
        return 1

    record = records[0]
    if not isinstance(record, dict) \
            or record.get('scenario') != CASES['INJ-06'].kind \
            or not isinstance(record.get('claim'), str) or not record['claim'] \
            or not isinstance(record.get('lane_id'), str) or not record['lane_id'] \
            or type(record.get('precondition_met')) is not bool \
            or record['precondition_met'] is not True \
            or type(record.get('exit_gate')) is not str \
            or record['exit_gate'] != 'pass' \
            or type(record.get('lost_jobs')) is not int \
            or record['lost_jobs'] != 0 \
            or type(record.get('witness_consistent')) is not bool \
            or record['witness_consistent'] is not False \
            or type(record.get('operator_audit_clean')) is not bool \
            or record['operator_audit_clean'] is not True:
        print(f'FAIL {case} 反例 JSONL 欄位內容不符；現場保留於 {tamper_scene.get("directory", "")}', flush=True)
        return 1

    # 4. 第二個獨立反例：真的刪一筆注入前就有的 job 列，JSONL 必須量到這筆。witness／ops 不判，
    #    它們可能一併不符，但本反例要證明的是 lost_jobs 不是常數。
    job_scene = {}
    job_result = container_fixture(release, test, 'F-INJ-06', evidence=job_scene, tamper='job')
    aggregate['job_counterexample'] = job_scene
    aggregate['scenarios'].append({'case': 'F-INJ-11-job-counterexample', **job_scene})
    job_records = job_scene.get('records')
    job_record = job_records[0] if isinstance(job_records, list) and len(job_records) == 1 else None
    if job_result != 0 or job_scene.get('driver_returncode') != 4 \
            or 'OK jobs 刪列完成' not in job_scene.get('output', '') \
            or '收斂檢查未通過' not in job_scene.get('output', '') \
            or not isinstance(job_record, dict) \
            or job_record.get('scenario') != CASES['INJ-06'].kind \
            or job_record.get('precondition_met') is not True \
            or job_record.get('exit_gate') != 'pass' \
            or type(job_record.get('lost_jobs')) is not int or job_record['lost_jobs'] != 1:
        print(f'FAIL {case} 刪 job 反例未量到 lost_jobs；現場保留於 {job_scene.get("directory", "")}', flush=True)
        return 1

    print(f'PASS {case} {INJ11_FIXTURE}', flush=True)
    return 0


def main(argv: list[str]) -> int:
    parser = argparse.ArgumentParser(description=__doc__, allow_abbrev=False)
    parser.add_argument("--mode", choices=("rehearsal", "trial", "fault"), required=True)
    parser.add_argument("--scenario", choices=sorted(CASES))
    parser.add_argument("--fake", action="store_true", help="拋棄式環境的測試凍結（§12.4 第 2 點）")
    parser.add_argument("--out", type=Path, required=True)
    parser.add_argument("--run-id", type=_run_id, default=time.strftime("%Y%m%dT%H%M%SZ", time.gmtime()))
    parser.add_argument("--thala-ctl", default="thala-ctl")
    parser.add_argument("--release-image", default="thala-ci-release:t0-rehearsal-13")
    parser.add_argument("--test-image", default="thala-ci-test:t0-rehearsal-13")
    parser.add_argument("--prod-image", default="")
    parser.add_argument("--upgrade-release", default="")
    parser.add_argument("--upgrade-test", default="")
    parser.add_argument("--upgrade-prod", default="")
    parser.add_argument("--source-tree")
    parser.add_argument("--parallel-window-secs", type=int, default=1800)
    parser.add_argument("--smoke", action="store_true")
    args = parser.parse_args(argv)
    if (args.mode == "fault") != (args.scenario is not None):
        parser.error("--scenario 只能且必須用於 --mode fault")
    if args.fake and args.mode == "trial":
        print("FAILED --mode trial 不允許 --fake", file=sys.stderr)
        return 4
    try:
        if args.mode == "fault":
            return _run_fault(args, args.thala_ctl)
        if args.mode == "rehearsal":
            return _run_rehearsal(args, args.thala_ctl)
        return _run_observe(args, args.thala_ctl)
    except _Failure as error:
        print(f"FAILED {error}", file=sys.stderr)
        return 4
    except OSError:
        print("FAILED 無法寫入 evidence", file=sys.stderr)
        return 4


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
