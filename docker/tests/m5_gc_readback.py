#!/usr/bin/env python3
"""M5 §11.5 host 前置檢查與 evidence 保存；只經 thala-ctl 操作。"""

import argparse
from datetime import datetime, timezone
import json
import os
from pathlib import Path
import re
import subprocess
import sys


class _Refused(Exception):
    pass


class _Failure(Exception):
    pass


class _MissingObjects(_Failure):
    """GC readback lost objects (T4 FAIL): carries the report line so it can be kept."""

    def __init__(self, raw: bytes):
        super().__init__("GC 讀回缺少物件")
        self.raw = raw


_MISSING_MARKER = "診斷：GC 讀回：缺少物件".encode()


def _missing_report_line(stdout: bytes) -> bytes | None:
    """Pick the report JSON out of exec-root's FAILED output when the missing marker is present."""
    if _MISSING_MARKER not in stdout:
        return None
    for line in stdout.splitlines():
        try:
            document = json.loads(line)
        except (ValueError, UnicodeError):
            continue
        if isinstance(document, dict) and "scenarios" in document and "missing" in document:
            return line + b"\n"
    return None


def _refusal_reason(stdout: bytes) -> str:
    """Name the product refusal (doctor --exit-gate verdict) so callers can tell it apart."""
    # The product's refusal path can be a plain, stable reason token rather
    # than a JSON payload. Preserve that evidence before trying the OK-path
    # JSON shape below.
    lines = {line.strip().decode("utf-8", errors="ignore") for line in stdout.splitlines()}
    if "active_jobs" in lines:
        return "（active_jobs）"
    if "exit_gate_not_pass" in lines:
        return "（exit_gate_not_pass）"
    # thala-ctl adds its own refusal heading and CLI error after the command's
    # JSON view. Parse the standalone JSON line instead of requiring the entire
    # remaining output to be JSON.
    for line in stdout.splitlines():
        try:
            document = json.loads(line)
        except (ValueError, UnicodeError):
            continue
        if not isinstance(document, dict):
            continue
        verdict = document.get("verdict")
        if verdict == "refused_active_jobs":
            return "（active_jobs）"
        if isinstance(verdict, dict) and "fail" in verdict:
            return "（exit_gate_not_pass）"
    return ""


def _ctl_json(ctl: str, *args: str, report_on_missing: bool = False) -> tuple[bytes, dict]:
    result = subprocess.run(
        [ctl, *args], stdin=subprocess.DEVNULL,
        stdout=subprocess.PIPE, stderr=subprocess.PIPE, check=False,
    )
    if result.returncode == 3:
        # Safe refusal tokens may be emitted by either the CLI wrapper or the
        # product command. The parser only returns a small fixed vocabulary.
        raise _Refused("thala-ctl 拒絕命令" + _refusal_reason(result.stdout + b"\n" + result.stderr))
    if result.returncode != 0:
        if result.returncode == 4 and report_on_missing:
            line = _missing_report_line(result.stdout)
            if line is not None:
                raise _MissingObjects(line)
        raise _Failure("thala-ctl 命令失敗")
    heading, separator, raw = result.stdout.partition(b"\n")
    if not separator or heading != "OK thala 命令完成".encode():
        raise _Failure("thala-ctl 缺少 OK")
    try:
        document = json.loads(raw)
    except (ValueError, UnicodeError):
        raise _Failure("thala-ctl 未回傳有效 JSON") from None
    if not isinstance(document, dict):
        raise _Failure("thala-ctl JSON 形狀無效")
    return raw, document


def _precheck(ctl: str) -> None:
    _, status = _ctl_json(ctl, "exec", "drain", "status", "--json")
    # Do not let missing fields, false or string "0" stand in for a job count.
    if type(status.get("active_jobs")) is not int:
        raise _Refused("active_jobs 計數無效")
    if status["active_jobs"] != 0:
        raise _Refused("（active_jobs）")
    if type(status.get("pending_git_operations")) is not int:
        raise _Refused("pending_git_operations 計數無效")
    if status["pending_git_operations"] != 0:
        raise _Refused("pending_git_operations")
    gates = status.get("gates")
    if not isinstance(gates, list) or not any(
        isinstance(gate, dict) and gate.get("reason") == "drain"
        and "closed_seq" in gate and gate["closed_seq"] is None
        for gate in gates
    ):
        raise _Refused("drain 尚未生效")
    _, gate = _ctl_json(ctl, "exec", "doctor", "--exit-gate")
    if gate.get("verdict") != "pass":
        raise _Refused("（exit_gate_not_pass）")


def _snapshot_managed_repo(ctl: str) -> tuple[bytes, dict]:
    # The fixed exec-root host entry takes an atomic snapshot of /git/repo into
    # the host backup directory before invoking the container readback command.
    # Keep snapshot and GC under one audited CLI operation so callers cannot
    # accidentally run the destructive half without the backup step.
    return _ctl_json(ctl, "exec-root", "m5", "gc-readback", report_on_missing=True)


def _check_evidence(report: dict, *, failed: bool = False) -> None:
    # Consume the gc_readback.rs JSON contract: scenarios, missing and the explicit empty flag.
    if set(report) != {"scenarios", "missing", "empty"} or type(report["empty"]) is not bool:
        raise _Failure("GC 讀回 evidence 形狀無效")
    missing = report["missing"]
    if not isinstance(missing, list) or bool(missing) != failed:
        raise _Failure("GC 讀回 evidence 缺少物件")
    scenarios = report["scenarios"]
    if not isinstance(scenarios, dict) or set(scenarios) != {"reject", "squash_merge", "child_closed"}:
        raise _Failure("GC 讀回 evidence 缺少情境")
    sensitive = re.compile(
        r"access[_-]?token|refresh[_-]?token|authorization|api[_-]?key|bearer\s"
        r"|sk-(?:ant-|proj-)?[a-z0-9_-]+|gh[pousr]_[a-z0-9_]+|github_pat_[a-z0-9_]+"
        r"|/(?:home|users)/|[a-z]:[\\/]users[\\/]", re.IGNORECASE,
    )
    groups = list(scenarios.values()) + [missing]
    if report["empty"] != (not any(scenarios.values())):
        raise _Failure("GC 讀回 evidence empty 旗標與情境不符")
    for rows in groups:
        if not isinstance(rows, list):
            raise _Failure("GC 讀回 evidence 情境形狀無效")
        for row in rows:
            # An unresolvable ref has tree null; only the missing list may carry that.
            tree_ok = isinstance(row, dict) and (
                (isinstance(row.get("tree"), str)
                 and re.fullmatch(r"[0-9a-f]{40}|[0-9a-f]{64}", row["tree"]))
                or (rows is missing and row.get("tree") is None))
            if (not isinstance(row, dict) or set(row) != {"ref", "tree"}
                    or not isinstance(row["ref"], str)
                    or not re.fullmatch(r"refs/thala/candidates/[A-Za-z0-9._/-]+", row["ref"])
                    or sensitive.search(row["ref"]) or not tree_ok):
                raise _Failure("GC 讀回 evidence 含無效或敏感資料")


def _save_evidence(out: Path, raw: bytes) -> None:
    directory = out / "gc-readback"
    directory.mkdir(parents=True, exist_ok=True, mode=0o700)
    timestamp = datetime.now(timezone.utc).strftime("%Y%m%dT%H%M%S%fZ")
    target = directory / (timestamp + ".json")
    # Exclusive creation never overwrites earlier evidence or follows a file
    # symlink. fchmod also guarantees 0600 under an unusually restrictive umask.
    fd = os.open(target, os.O_WRONLY | os.O_CREAT | os.O_EXCL, 0o600)
    try:
        with os.fdopen(fd, "wb") as evidence:
            os.fchmod(evidence.fileno(), 0o600)
            evidence.write(raw)
            evidence.flush()
            os.fsync(evidence.fileno())
    except OSError:
        target.unlink(missing_ok=True)
        raise


def main(argv: list[str]) -> int:
    parser = argparse.ArgumentParser(description=__doc__, allow_abbrev=False)
    parser.add_argument("--out", type=Path, required=True, help="evidence 目錄")
    parser.add_argument("--thala-ctl", default="thala-ctl", help="thala-ctl 執行檔")
    parser.add_argument("--require-nonempty", action="store_true",
                        help="三種情境全空時視為失敗（T4 runbook 會帶）")
    args = parser.parse_args(argv)
    try:
        _precheck(args.thala_ctl)
        raw, report = _snapshot_managed_repo(args.thala_ctl)
        _check_evidence(report)
        _save_evidence(args.out, raw)
        if report["empty"] and args.require_nonempty:
            raise _Failure("GC 讀回三種情境皆空（已保存 evidence）")
    except _Refused as error:
        print(f"REFUSED {error}", file=sys.stderr)
        return 3
    except _MissingObjects as error:
        # Missing objects are T4's real FAIL: keep the report (with the missing list) as evidence.
        try:
            _check_evidence(json.loads(error.raw), failed=True)
            _save_evidence(args.out, error.raw)
        except (_Failure, ValueError, OSError):
            print("FAILED GC 讀回缺少物件，但報告無效或無法保存", file=sys.stderr)
            return 4
        print("FAILED GC 讀回缺少物件（報告已保存）", file=sys.stderr)
        return 4
    except _Failure as error:
        print(f"FAILED {error}", file=sys.stderr)
        return 4
    except OSError:
        # Do not echo command output, credentials or host paths from exceptions.
        print("FAILED 無法執行 thala-ctl 或寫入 evidence", file=sys.stderr)
        return 4
    print("OK GC 讀回 evidence 已保存")
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
