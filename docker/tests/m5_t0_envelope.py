#!/usr/bin/env python3
"""F-T0-4 trial envelope suspend/resume journey on an isolated T0 runtime."""
from __future__ import annotations

import json
import re
import time
from typing import Protocol


class EnvelopeError(RuntimeError):
    """The runtime did not enforce the expected envelope transition."""


_GATE_STATE_SQL = """
SELECT
  NOT EXISTS(SELECT 1 FROM dispatch_gates
             WHERE reason = 'intake_closed' AND closed_seq IS NULL) AS intake_open,
  NOT EXISTS(SELECT 1 FROM dispatch_gates
             WHERE reason <> 'intake_closed' AND closed_seq IS NULL) AS dispatch_open,
  EXISTS(SELECT 1 FROM dispatch_gates
         WHERE reason = 'intake_closed' AND origin = 'trial_envelope'
           AND closed_seq IS NULL) AS trial_envelope_intake_closed,
  EXISTS(SELECT 1 FROM dispatch_gates
         WHERE reason = 'drain' AND origin = 'trial_envelope'
           AND closed_seq IS NULL) AS trial_envelope_drain_closed
"""


def gate_state_from_connection(connection) -> dict[str, bool]:
    """Read gates using the same SQL as the container acceptance path."""
    row = connection.execute(_GATE_STATE_SQL).fetchone()
    if row is None:
        raise EnvelopeError("無法讀取 dispatch gate 狀態")
    intake_open, dispatch_open, envelope_intake_closed, envelope_drain_closed = row
    if bool(envelope_intake_closed) != bool(envelope_drain_closed):
        raise EnvelopeError("trial_envelope 來源必須同時關閉 IntakeClosed 與 Drain")
    return {
        "intake_open": bool(intake_open),
        "dispatch_open": bool(dispatch_open),
        "trial_envelope_intake_closed": bool(envelope_intake_closed),
        "trial_envelope_drain_closed": bool(envelope_drain_closed),
    }


class EnvelopePort(Protocol):
    def cli(self, *args: str, input_text: str | None = None) -> str: ...
    def observe(self) -> dict: ...
    def active_freeze(self) -> tuple[str, str]: ...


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


def _active_freeze(port: EnvelopePort) -> tuple[str, str]:
    reader = getattr(port, "active_freeze", None)
    if reader is not None:
        return reader()
    docker = getattr(port, "_docker", None)
    runtime = getattr(port, "runtime", None)
    if docker is None or runtime is None:
        raise EnvelopeError("無法唯讀讀取產品 active freeze")
    query = ("import json,sqlite3; d=sqlite3.connect('file:/state/state.db?mode=ro',uri=True); "
             "r=d.execute('SELECT freeze_digest,content_json FROM measurement_freezes "
             "WHERE active=1').fetchone(); "
             "print(json.dumps({'freeze_digest':r[0],'content_json':r[1]} if r else None))")
    raw = docker("exec", "--user", "0", runtime.name, "python3", "-I", "-c", query)
    row = json.loads(raw.decode("utf-8"))
    if not isinstance(row, dict):
        raise EnvelopeError("產品 store 沒有唯一 active freeze")
    return row["freeze_digest"], row["content_json"]


def _freeze_identity(port: EnvelopePort, expected_freeze: dict) -> tuple[str, dict]:
    status = port.cli("trial", "freeze", "status")
    match = re.search(r"\bfreeze=([0-9a-f]{64})", status)
    if not match:
        raise EnvelopeError("active freeze status 缺少 digest")
    if not isinstance(expected_freeze, dict) or not expected_freeze:
        raise EnvelopeError("缺少安裝前保存的凍結內容")
    active_digest, active_raw = _active_freeze(port)
    try:
        active = json.loads(active_raw)
    except (TypeError, json.JSONDecodeError) as error:
        raise EnvelopeError("active freeze content_json 無效") from error
    if active_digest != match.group(1):
        raise EnvelopeError("freeze status digest 與唯讀 active freeze 不一致")
    if active.get("freeze_digest") != active_digest:
        raise EnvelopeError("active freeze 內容 digest 與 store 列不一致")
    if active != expected_freeze:
        raise EnvelopeError("產品 active freeze 與安裝前凍結快照不同")
    envelope = active.get("envelope")
    if not isinstance(envelope, dict) or not envelope:
        raise EnvelopeError("active freeze 缺少包絡上限")
    return active_digest, envelope


def _status(port: EnvelopePort, samples: list[dict]) -> str:
    return port.cli("trial", "envelope", "status", "--control-group-stdin",
                    input_text=json.dumps(samples, separators=(",", ":")))


def _resume(port: EnvelopePort, samples: list[dict], note: str) -> str:
    return port.cli("trial", "envelope", "resume", "--note", note,
                    "--control-group-stdin",
                    input_text=json.dumps(samples, separators=(",", ":")))


def _spans(port: EnvelopePort) -> list[dict]:
    """Read suspension history through a read-only connection when available."""
    reader = getattr(port, "suspension_spans", None)
    if reader is not None:
        return reader()
    docker = getattr(port, "_docker", None)
    runtime = getattr(port, "runtime", None)
    if docker is None or runtime is None:
        return []
    query = ("import json,sqlite3; d=sqlite3.connect('file:/state/state.db?mode=ro',uri=True); "
             "print(json.dumps([dict(zip(('span_id','cause','started_unix','ended_unix'),r)) "
             "for r in d.execute('SELECT span_id,cause,started_unix,ended_unix "
             "FROM suspension_spans ORDER BY started_unix,span_id')]))")
    raw = docker("exec", "--user", "0", runtime.name, "python3", "-I", "-c", query)
    return json.loads(raw.decode("utf-8"))


_GATE_FIELDS = ("intake_open", "dispatch_open",
                "trial_envelope_intake_closed", "trial_envelope_drain_closed")


def _as_bool(name: str, value) -> bool:
    """SQLite 讀回是 0/1 整數；observe() 可能已是 bool。其他型別一律拒絕。"""
    if isinstance(value, bool):
        return value
    if isinstance(value, int) and value in (0, 1):
        return bool(value)
    raise EnvelopeError(f"閘門欄位 {name} 不是布林值：{value!r}")


def _read_gate_state(port: EnvelopePort) -> dict:
    """兩條讀回路徑（容器 SQLite 唯讀查詢、port.observe()）統一正規化為 bool。"""
    if hasattr(port, "_docker"):
        query = ("import json,sqlite3; d=sqlite3.connect('file:/state/state.db?mode=ro',uri=True); "
                 f"r=d.execute({json.dumps(_GATE_STATE_SQL)}).fetchone(); "
                 f"print(json.dumps(dict(zip({_GATE_FIELDS!r},r))))")
        raw = json.loads(port._docker("exec", "--user", "0", port.runtime.name,
                                      "python3", "-I", "-c", query).decode("utf-8"))
    else:
        raw = port.observe()
    state = {name: _as_bool(name, raw.get(name)) for name in _GATE_FIELDS}
    if state["trial_envelope_intake_closed"] != state["trial_envelope_drain_closed"]:
        raise EnvelopeError("trial_envelope 來源必須同時關閉 IntakeClosed 與 Drain")
    return state


def _assert_gates(port: EnvelopePort, *, open_: bool) -> None:
    state = _read_gate_state(port)
    if not open_ and not (state["trial_envelope_intake_closed"]
                          and state["trial_envelope_drain_closed"]):
        raise EnvelopeError("暫停時缺少 trial_envelope 來源的 IntakeClosed／Drain")
    if state["intake_open"] is not open_ or state["dispatch_open"] is not open_:
        raise EnvelopeError(f"閘門狀態不符：intake={state['intake_open']} "
                            f"dispatch={state['dispatch_open']} expected={open_}")


def _gates_open(port: EnvelopePort) -> bool:
    state = _read_gate_state(port)
    return state["intake_open"] and state["dispatch_open"]


def manual_suspend_resume(port: EnvelopePort, *, expected_envelope: dict,
                          control_samples: list[dict],
                          expected_freeze: dict | None = None) -> dict:
    """Manual pause restores the pre-pause gates after a signed resume."""
    expected = expected_freeze or {"envelope": expected_envelope}
    digest_before, envelope_before = _freeze_identity(port, expected)
    if not _gates_open(port):
        raise EnvelopeError("manual 暫停前 intake／dispatch 必須都已開啟")
    suspend = port.cli("trial", "envelope", "suspend", "--reason", "T0 F-T0-4 manual pause")
    if "cause=manual" not in suspend:
        raise EnvelopeError("manual suspend 未建立 manual span")
    _assert_gates(port, open_=False)
    status = _status(port, control_samples)
    if not re.search(r"active_span=[^\s,]*:manual", status):
        raise EnvelopeError("manual pause 後 status 未讀到開啟的 span")
    restored = port.cli("trial", "envelope", "resume", "--note", "T0 manual resume",
                        "--signoff", "T0 rehearsal owner signoff",
                        "--control-group-stdin",
                        input_text=json.dumps(control_samples, separators=(",", ":")))
    recovered = "ended" in restored and "intake=open" in restored
    _assert_gates(port, open_=recovered)
    digest_after, envelope_after = _freeze_identity(port, expected)
    if digest_after != digest_before or envelope_after != envelope_before:
        raise EnvelopeError("resume 改變了凍結 digest 或包絡上限")
    if not recovered:
        raise EnvelopeError("manual resume 未恢復暫停前已開啟的 intake")
    return {"path": "manual", "recovered": recovered,
            "freeze_digest": digest_before, "envelope": envelope_before,
            "suspend": suspend, "resume": restored}


def automatic_suspend_resume(port: EnvelopePort, *, expected_envelope: dict,
                             over_limit_samples: list[dict],
                             restored_samples: list[dict],
                             expected_freeze: dict | None = None) -> dict:
    """Drive automatic envelope_trial_usage pause and recover by restoring quota only."""
    expected = expected_freeze or {"envelope": expected_envelope}
    digest_before, envelope_before = _freeze_identity(port, expected)
    status = _status(port, over_limit_samples)
    if "condition=suspended" not in status or not re.search(
            r"active_span=[^\s,]*:envelope_trial_usage", status):
        raise EnvelopeError("超額觀測未觸發 envelope_trial_usage 自動暫停")
    _assert_gates(port, open_=False)
    first = _spans(port)
    first_open = [row for row in first if row.get("ended_unix") is None]
    if len(first_open) != 1 or first_open[0].get("cause") != "envelope_trial_usage":
        raise EnvelopeError("超額狀態必須恰有一筆開啟中的 envelope_trial_usage span")
    original_span_id = first_open[0].get("span_id")
    if not original_span_id:
        raise EnvelopeError("原始超額 span 缺少 span_id")
    resumed = _resume(port, over_limit_samples, "T0 confirm still over envelope")
    if "ended" not in resumed:
        raise EnvelopeError("超額 resume 應成功結束原 span")
    _assert_gates(port, open_=False)
    second = _spans(port)
    same_cause = [row for row in second if row.get("cause") == "envelope_trial_usage"]
    open_again = [row for row in same_cause if row.get("ended_unix") is None]
    original = [row for row in same_cause if row.get("span_id") == original_span_id]
    if (len(same_cause) < 2 or len(original) != 1
            or original[0].get("ended_unix") is None
            or len(open_again) != 1
            or open_again[0].get("span_id") == original_span_id):
        raise EnvelopeError("超額 resume 必須留下已結束舊 span 並續開同 cause 新 span")
    digest_after, envelope_after = _freeze_identity(port, expected)
    if digest_after != digest_before or envelope_after != envelope_before:
        raise EnvelopeError("自動恢復改變了凍結 digest 或包絡上限")
    return {"path": "automatic_over_limit_resume", "resume_ends_old_span": True,
            "original_span_id": original_span_id,
            "continued_span_id": open_again[0].get("span_id"),
            "continued_span_count": len(same_cause), "gates_remain_closed": True,
            "freeze_digest": digest_before, "envelope": envelope_before,
            "status": status, "resume": resumed}


def external_exhaustion_resume(port: EnvelopePort, *, expected_envelope: dict,
                               exhausted_samples: list[dict],
                               restored_samples: list[dict],
                               expected_freeze: dict | None = None,
                               observed_status: str | None = None) -> dict:
    """Verify fake account exhaustion pauses independently of trial usage, then clears."""
    expected = expected_freeze or {"envelope": expected_envelope}
    digest_before, envelope_before = _freeze_identity(port, expected)
    # The caller may have held a fake recovery job behind a barrier: first observe
    # the exhausted account and close gates, then let harvest record restoration,
    # and only then call resume with that already captured suspension response.
    status = observed_status if observed_status is not None else _status(port, exhausted_samples)
    if "condition=suspended" not in status or not re.search(
            r"active_span=[^\s,]*:external_exhaustion", status):
        raise EnvelopeError("fake 帳號耗盡未觸發 external_exhaustion")
    _assert_gates(port, open_=False)
    resumed = _resume(port, restored_samples, "T0 fake account quota restored")
    recovered = "ended" in resumed and "intake=open" in resumed
    _assert_gates(port, open_=recovered)
    digest_after, envelope_after = _freeze_identity(port, expected)
    if digest_after != digest_before or envelope_after != envelope_before:
        raise EnvelopeError("external exhaustion 恢復改變凍結 digest 或包絡上限")
    if not recovered:
        raise EnvelopeError("fake 帳號事實恢復後閘門未重開")
    return {"path": "external_exhaustion", "recovered": True,
            "freeze_digest": digest_before, "envelope": envelope_before,
            "status": status, "resume": resumed}
