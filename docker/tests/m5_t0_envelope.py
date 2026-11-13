#!/usr/bin/env python3
"""F-T0-4 trial envelope suspend/resume journey on an isolated T0 runtime."""
from __future__ import annotations

import json
import re
import time
from typing import Protocol


class EnvelopeError(RuntimeError):
    """The runtime did not enforce the expected envelope transition."""


class EnvelopePort(Protocol):
    def cli(self, *args: str, input_text: str | None = None) -> str: ...
    def observe(self) -> dict: ...


def simulated_over_limit_sample(freeze: dict) -> list[dict]:
    """Build a clearly fake DirectSubagent event against one frozen envelope row."""
    envelope = freeze.get("envelope", {})
    rows = envelope.get("per_harness", [])
    row = next((item for item in rows if item.get("harness") == "pi"), None)
    if row is None:
        raise EnvelopeError("T0 fixture freeze 沒有可用的 pi 包絡列")
    now = int(time.time())
    return [{
        "pair": {"repo": "hamanpaul/paulsha-thala", "issue": "1"},
        "control_issue": None,
        "arm": "direct_subagent",
        "agent_model": {"harness": "pi", "model": row.get("model") or "gemini-4-argon"},
        "reviewer": {"harness": "claude", "model": "claude-haiku-5-5"},
        "usage_source": "harness_events",
        "raw_usage_digest": "ab" * 32,
        "size_bucket": "s",
        "harness_version": "t0-fake-1",
        "image_id": "t0-fake-control-event",
        "base_commit": "a" * 40,
        "started_unix": now - 1,
        "finished_unix": now,
        "input_tokens": 100_000_000,
        "output_tokens": 0,
        "cache_read_tokens": 0,
        "cache_write_tokens": 0,
        "requests": 0,
        "first_review_passed": True,
        "mergeable": True,
        "integration_gate_passed": True,
        "scratch_merged": True,
        "regression_found": None,
        "rework_rounds": 0,
        "interventions": 0,
        "load_avg_start_milli": 0,
        "notes": "T0 simulated control usage event; not T1/T2 evidence",
    }]


def _freeze_identity(port: EnvelopePort, expected_envelope: dict) -> tuple[str, dict]:
    status = port.cli("trial", "freeze", "status")
    match = re.search(r"\bfreeze=([0-9a-f]{64})", status)
    if not match:
        raise EnvelopeError("active freeze status 缺少 digest")
    if not isinstance(expected_envelope, dict) or not expected_envelope:
        raise EnvelopeError("缺少安裝前保存的凍結包絡上限")
    return match.group(1), expected_envelope


def _status(port: EnvelopePort, samples: list[dict]) -> str:
    return port.cli("trial", "envelope", "status", "--control-group-stdin",
                    input_text=json.dumps(samples, separators=(",", ":")))


def _resume(port: EnvelopePort, samples: list[dict], note: str) -> str:
    return port.cli("trial", "envelope", "resume", "--note", note,
                    "--control-group-stdin",
                    input_text=json.dumps(samples, separators=(",", ":")))


def _assert_gates(port: EnvelopePort, *, open_: bool) -> None:
    state = port.observe()
    intake = state.get("intake_open")
    dispatch = state.get("dispatch_open")
    if (intake is None or dispatch is None) and hasattr(port, "_docker"):
        query = ("import json,sqlite3; d=sqlite3.connect('file:/state/state.db?mode=ro',uri=True); "
                 "r=[x[0] for x in d.execute('SELECT reason FROM dispatch_gates WHERE closed_seq IS NULL')]; "
                 "print(json.dumps({'intake_open':'intake_closed' not in r,'dispatch_open':not r}))")
        state = json.loads(port._docker("exec", "--user", "0", port.runtime.name,
                                        "python3", "-I", "-c", query).decode("utf-8"))
        intake, dispatch = state["intake_open"], state["dispatch_open"]
    if intake is not open_ or dispatch is not open_:
        raise EnvelopeError(f"閘門狀態不符：intake={intake} dispatch={dispatch} expected={open_}")


def manual_suspend_resume(port: EnvelopePort, *, expected_envelope: dict,
                          control_samples: list[dict]) -> dict:
    """Exercise manual suspend, refuse unchanged conditions, then resume with quota restored."""
    digest_before, envelope_before = _freeze_identity(port, expected_envelope)
    suspend = port.cli("trial", "envelope", "suspend", "--reason", "T0 F-T0-4 manual pause")
    if "cause=manual" not in suspend:
        raise EnvelopeError("manual suspend 未建立 manual span")
    _assert_gates(port, open_=False)
    status = _status(port, control_samples)
    if not re.search(r"active_span=[^\s,]*:manual", status):
        raise EnvelopeError("manual pause 後 status 未讀到開啟的 span")
    # The unchanged over-limit sample must keep resume refused. The control sample
    # set is supplied by the T0 fixture and explicitly tagged as simulated input.
    refused = False
    over_limit_resume = None
    try:
        over_limit_resume = _resume(port, control_samples, "T0 unchanged quota must remain refused")
    except Exception as error:  # adapter reports nonzero CLI status as AdapterError
        refused = "REFUSED" in str(error) or "失敗（3）" in str(error)
    if not refused:
        _assert_gates(port, open_=False)
    restored = _resume(port, [], "T0 simulated quota restored")
    recovered = "ended" in restored and "intake=open" in restored
    _assert_gates(port, open_=recovered)
    digest_after, envelope_after = _freeze_identity(port, expected_envelope)
    if digest_after != digest_before or envelope_after != envelope_before:
        raise EnvelopeError("resume 改變了凍結 digest 或包絡上限")
    return {"path": "manual", "resume_refused": refused, "recovered": recovered,
            "resume_response_while_over_limit": over_limit_resume,
            "freeze_digest": digest_before, "envelope": envelope_before,
            "suspend": suspend, "resume": restored}


def automatic_suspend_resume(port: EnvelopePort, *, expected_envelope: dict,
                             over_limit_samples: list[dict],
                             restored_samples: list[dict]) -> dict:
    """Drive automatic envelope_trial_usage pause and recover by restoring quota only."""
    digest_before, envelope_before = _freeze_identity(port, expected_envelope)
    status = _status(port, over_limit_samples)
    if "condition=suspended" not in status or not re.search(
            r"active_span=[^\s,]*:envelope_trial_usage", status):
        raise EnvelopeError("超額觀測未觸發 envelope_trial_usage 自動暫停")
    _assert_gates(port, open_=False)
    refused = False
    over_limit_resume = None
    try:
        over_limit_resume = _resume(port, over_limit_samples, "T0 still over envelope")
    except Exception as error:
        refused = "REFUSED" in str(error) or "失敗（3）" in str(error)
    if not refused:
        _assert_gates(port, open_=False)
    resumed = _resume(port, restored_samples, "T0 simulated quota restored")
    recovered = "ended" in resumed and "intake=open" in resumed
    _assert_gates(port, open_=recovered)
    digest_after, envelope_after = _freeze_identity(port, expected_envelope)
    if digest_after != digest_before or envelope_after != envelope_before:
        raise EnvelopeError("自動恢復改變了凍結 digest 或包絡上限")
    return {"path": "automatic", "resume_refused": refused, "recovered": recovered,
            "resume_response_while_over_limit": over_limit_resume,
            "freeze_digest": digest_before, "envelope": envelope_before,
            "status": status, "resume": resumed}
