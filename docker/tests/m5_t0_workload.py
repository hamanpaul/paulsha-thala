#!/usr/bin/env python3
"""T0-04 three-cohort and coverage workload contract.

The caller owns the Runtime and supplies host CLI, read-only observation, and
barrier release adapters. That keeps all product state changes on the audited
thala-ctl path and lets the later journey driver share the same disposable run.
"""
from __future__ import annotations

import copy
import json
from pathlib import Path
import re
import time
from typing import Protocol


HERE = Path(__file__).resolve().parent
FIXTURES = HERE / "fixtures" / "m5-t0"
COHORT_IDS = ("m5-t0-cohort-1", "m5-t0-cohort-2", "m5-t0-cohort-3")
COVERAGE_ID = "m5-t0-coverage"
RUN_ID_RE = re.compile(r"[A-Za-z0-9][A-Za-z0-9._-]{0,63}\Z")


class WorkloadError(RuntimeError):
    """The workload did not satisfy its product-state contract."""


class WorkloadPort(Protocol):
    def stage_json(self, container_path: str, value: dict) -> None: ...
    def cli(self, *args: str, input_text: str | None = None) -> str: ...
    def observe(self) -> dict: ...
    def release_harness(self) -> None: ...


def claim_inputs() -> tuple[list[dict], dict]:
    """Load the authored claim fixtures and create three distinct roots."""
    template = json.loads((FIXTURES / "cohort-claim.json").read_text(encoding="utf-8"))
    coverage = json.loads((FIXTURES / "coverage-claim.json").read_text(encoding="utf-8"))
    cohort = []
    for index, claim_id in enumerate(COHORT_IDS, start=1):
        item = copy.deepcopy(template)
        item["claim"] = claim_id
        item["issue"] = str(index)
        item["spec"]["id"] = "spec-" + claim_id
        item["budget"]["id"] = "budget-" + claim_id
        item["budget"]["owner"]["claim"] = claim_id
        # T0 must hold all three submitted roots open together. This is a
        # T0-only authorization limit; the shipped T1 fixture remains frozen.
        item["authorization"]["max_concurrent_jobs_global"] = 3
        item["authorization"]["max_concurrent_jobs_per_subscription"] = 3
        cohort.append(item)
    return cohort, coverage


def validate_claim_inputs(cohort: list[dict], coverage: dict) -> None:
    ids = [item.get("claim") for item in cohort]
    if ids != list(COHORT_IDS) or len(set(ids)) != 3:
        raise WorkloadError("cohort 必須恰有三個不同的根 claim")
    if any(item.get("workflow") != "satisfy_until_done" for item in cohort):
        raise WorkloadError("三個 cohort 根 claim 必須使用 SatisfyUntilDone")
    if coverage.get("claim") != COVERAGE_ID:
        raise WorkloadError("coverage claim ID 不符")
    workflow = coverage.get("workflow", {})
    if (workflow == "satisfy_until_done"
            or isinstance(workflow, dict) and workflow.get("kind") == "satisfy_until_done"):
        raise WorkloadError("coverage claim 不得使用 SatisfyUntilDone")


def _require_rows(snapshot: dict, key: str) -> list[dict]:
    rows = snapshot.get(key)
    if not isinstance(rows, list) or any(not isinstance(row, dict) for row in rows):
        raise WorkloadError(f"唯讀觀測缺少有效的 {key}")
    return rows


def _json_payload(output: str, action: str) -> dict:
    """Parse JSON from thala-ctl's documented verdict wrapper output."""
    start = output.find("{")
    if start < 0:
        raise WorkloadError(f"{action} 缺少 JSON payload")
    try:
        value, _ = json.JSONDecoder().raw_decode(output[start:])
    except json.JSONDecodeError as error:
        raise WorkloadError(f"{action} JSON payload 無效") from error
    if not isinstance(value, dict):
        raise WorkloadError(f"{action} JSON payload 必須是 object")
    return value


def assert_shared_active(snapshot: dict) -> None:
    """Prove the required overlap before releasing fake jobs to finish."""
    claims = _require_rows(snapshot, "claims")
    roots = {row.get("claim_id"): row for row in claims
             if row.get("root_claim_id") == row.get("claim_id")}
    if set(COHORT_IDS) - roots.keys():
        raise WorkloadError("三個 cohort 根 claim 未全部提交")
    if any(roots[item].get("closure_kind") is not None for item in COHORT_IDS):
        raise WorkloadError("cohort 根 claim 未共同保持 active")


def assert_workload_complete(snapshot: dict) -> None:
    """Check observed SQLite/report facts; no state is written by this oracle."""
    claims = _require_rows(snapshot, "claims")
    cohort = {row.get("claim_id"): row for row in claims if row.get("root_claim_id") == row.get("claim_id")}
    if set(COHORT_IDS) - cohort.keys():
        raise WorkloadError("三個 cohort 根 claim 未全部提交")
    coverage = cohort.get(COVERAGE_ID)
    if not coverage:
        raise WorkloadError("coverage claim 未提交")
    if coverage.get("lane_kind") != "coverage":
        raise WorkloadError("coverage claim 未掛在 coverage lane")
    if coverage.get("workflow_kind") == "satisfy_until_done":
        raise WorkloadError("coverage claim workflow 不得為 SatisfyUntilDone")

    jobs = _require_rows(snapshot, "jobs")
    for claim_id in (*COHORT_IDS, COVERAGE_ID):
        own_jobs = [job for job in jobs if job.get("claim_id") == claim_id]
        if not own_jobs or not any(job.get("state") == "terminal" and job.get("terminal_collected") for job in own_jobs):
            raise WorkloadError(f"{claim_id} 缺少已收集的真實 terminal job")

    operations = _require_rows(snapshot, "git_operations")
    merged = {row.get("claim_id") for row in operations
              if row.get("kind") == "merge" and row.get("result_kind") == "succeeded"}
    if set(COHORT_IDS) - merged:
        raise WorkloadError("cohort claim 未全部經正式 merge operation")

    report = snapshot.get("cohort_report")
    if not isinstance(report, dict):
        raise WorkloadError("缺少正式 cohort report 讀回")
    counted = report.get("claim_ids")
    if isinstance(counted, list) and COVERAGE_ID in counted:
        raise WorkloadError("coverage claim 被錯誤納入 cohort 分母")
    if not isinstance(counted, list) or set(counted) != set(COHORT_IDS):
        raise WorkloadError("cohort report 分母必須恰為三個 cohort claim")


def run_workload(port: WorkloadPort, *, run_id: str, timeout_s: int = 900,
                 poll_interval_s: float = 1.0) -> dict:
    """Submit claims through the real CLI, release the fake-harness barrier,
    and wait for externally observed jobs, gates, merges, and report facts.
    """
    if not isinstance(run_id, str) or not RUN_ID_RE.fullmatch(run_id):
        raise WorkloadError("run_id 格式不合法")
    cohort, coverage = claim_inputs()
    validate_claim_inputs(cohort, coverage)
    freeze_output = port.cli("trial", "freeze", "status")
    freeze_match = re.search(r"\bfreeze=([0-9a-f]{64})", freeze_output)
    if not freeze_match:
        raise WorkloadError("未讀回有效的 active freeze digest")
    freeze_digest = freeze_match.group(1)
    for item in cohort:
        item["authorization"]["measurement_freeze"] = freeze_digest
    coverage["authorization"]["measurement_freeze"] = freeze_digest
    for item in cohort:
        port.stage_json(f"/claim/m5-t0/{item['claim']}.json", item)
    port.stage_json(f"/claim/m5-t0/{COVERAGE_ID}.json", coverage)

    port.cli("intake", "open")
    lane_result = port.cli("trial", "lane", "open", "--kind", "coverage",
                           "--reason", f"T0 {run_id} coverage workload",
                           "--signoff", "m5-t0-owner")
    lane_match = re.search(r"\blane=([A-Za-z0-9._-]+)", lane_result)
    lane_id = lane_match.group(1) if lane_match else None
    if not isinstance(lane_id, str) or not lane_id:
        raise WorkloadError("coverage lane open 未回報 lane_id")

    claims, _ = claim_inputs()
    # Submit all three before releasing the fake harness so their active
    # interval overlaps. The final report is read only after actual merge data.
    for item in claims:
        port.cli("submit", "--file", f"/claim/m5-t0/{item['claim']}.json")
    port.cli("submit", "--file", f"/claim/m5-t0/{COVERAGE_ID}.json", "--lane", lane_id)

    deadline = time.monotonic() + timeout_s
    last = {}
    while time.monotonic() < deadline:
        last = port.observe()
        rows = _require_rows(last, "claims")
        active = {row.get("claim_id") for row in rows
                  if row.get("root_claim_id") == row.get("claim_id") and row.get("closure_kind") is None}
        launched = {row.get("claim_id") for row in _require_rows(last, "jobs")
                    if row.get("state") == "launched" and row.get("persona") == "builder"}
        if set(COHORT_IDS).issubset(active) and set(COHORT_IDS).issubset(launched):
            assert_shared_active(last)
            break
        time.sleep(poll_interval_s)
    else:
        raise WorkloadError("等待三個 active cohort 與 builder jobs 同時就緒逾時")

    port.release_harness()
    while time.monotonic() < deadline:
        last = port.observe()
        try:
            assert_workload_complete(last)
            return last
        except WorkloadError:
            time.sleep(poll_interval_s)
    raise WorkloadError("job/gate/merge/cohort report 驗收逾時")
