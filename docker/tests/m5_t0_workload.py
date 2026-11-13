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
    def stage_json(self, container_path: str, value: object) -> None: ...
    def cli(self, *args: str, input_text: str | None = None) -> str: ...
    def record_empty_control_group(self) -> str: ...
    def observe(self) -> dict: ...
    def release_harness(self) -> None: ...
    def release_model_window(self) -> None: ...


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
        item["spec"]["goal"] = f"T0 cohort claim {index}"
        item["budget"]["id"] = "budget-" + claim_id
        item["budget"]["owner"]["claim"] = claim_id
        # T0 must hold all three submitted roots open together. This is a
        # T0-only authorization limit; the shipped T1 fixture remains frozen.
        item["authorization"]["max_concurrent_jobs_global"] = 8
        item["authorization"]["max_concurrent_jobs_per_subscription"] = 6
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


def _json_array_payload(output: str, action: str) -> list[dict]:
    start = output.find("[")
    if start < 0:
        raise WorkloadError(f"{action} 缺少 JSON array")
    try:
        value, _ = json.JSONDecoder().raw_decode(output[start:])
    except json.JSONDecodeError as error:
        raise WorkloadError(f"{action} JSON array 無效") from error
    if not isinstance(value, list) or any(not isinstance(row, dict) for row in value):
        raise WorkloadError(f"{action} JSON array 必須只包含 object")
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


def assert_parallel_builders(snapshot: dict) -> None:
    assert_shared_active(snapshot)
    launched = {row.get("claim_id") for row in _require_rows(snapshot, "jobs")
                if row.get("state") == "launched" and row.get("persona") == "builder"}
    if not set(COHORT_IDS).issubset(launched):
        raise WorkloadError("1800 秒並行視窗內三個 cohort builder 未全部保持 launched")


def hold_parallel_window(port: WorkloadPort, parallel_window_secs: int,
                         poll_interval_s: float, refresh_interval_s: int = 600) -> dict:
    """Keep builders active and refresh the formal empty control report before its 1200s TTL."""
    if parallel_window_secs < 0:
        raise WorkloadError("parallel window 不得為負值")
    if refresh_interval_s <= 0 or refresh_interval_s >= 1200:
        raise WorkloadError("control-group refresh interval 必須小於 1200 秒")
    started = time.monotonic()
    next_refresh = refresh_interval_s
    last = {}
    while True:
        elapsed = time.monotonic() - started
        if elapsed >= parallel_window_secs:
            # Read the exact final observation while all three builders are
            # still launched. Formal certification follows after they finish,
            # when the product has both isolation checkpoints and digests.
            last = port.observe()
            assert_parallel_builders(last)
            return last
        if elapsed >= next_refresh:
            port.record_empty_control_group()
            next_refresh += refresh_interval_s
        last = port.observe()
        assert_parallel_builders(last)
        remaining = parallel_window_secs - (time.monotonic() - started)
        until_refresh = next_refresh - (time.monotonic() - started)
        time.sleep(min(poll_interval_s, max(0, remaining), max(0, until_refresh)))


def certify_parallel_window(port: WorkloadPort, parallel_window_secs: int) -> list[dict]:
    """Read and validate the product certification after all cohort jobs finish."""
    certification = _json_array_payload(
        port.cli("trial", "parallel-window", "certify"), "正式 parallel-window certify")
    matching = []
    for row in certification:
        claims = row.get("claims")
        if (row.get("repo") == "hamanpaul/paulsha-thala" and isinstance(claims, list)
                and all(isinstance(claim, str) for claim in claims)
                and set(claims) >= set(COHORT_IDS)
                and isinstance(row.get("start_unix"), int)
                and isinstance(row.get("end_unix"), int)
                and row["end_unix"] - row["start_unix"] >= parallel_window_secs):
            matching.append(row)
    if not any(row.get("certified") is True and row.get("isolation_violations") == 0
               and row.get("min_concurrent_claims", 0) >= 3 for row in matching):
        raise WorkloadError(
            "正式 parallel-window certification 未證明三 cohort、完整時長與零 isolation violations; "
            + json.dumps(certification, ensure_ascii=False, sort_keys=True))
    return matching


def assert_target_tip_ready(snapshot: dict) -> None:
    if snapshot.get("target_tip_ready") is not True:
        raise WorkloadError("Core 尚未建立 hamanpaul/paulsha-thala/m5-trial target branch snapshot")


def assert_dispatchable(snapshot: dict) -> None:
    blocked = []
    for view in snapshot.get("derived_views", []):
        if view.get("claim_id") not in COHORT_IDS:
            continue
        try:
            value = json.loads(view.get("view_json", "{}"))
        except json.JSONDecodeError:
            continue
        questions = value.get("questions", []) if isinstance(value, dict) else []
        rendered = value.get("rendered", {}) if isinstance(value, dict) else {}
        actions = rendered.get("actions", []) if isinstance(rendered, dict) else []
        if any(question.get("resolve_blocked") == "no_eligible_agent_model"
               or isinstance(question.get("resolve_blocked"), dict)
               and question["resolve_blocked"].get("retry_exhausted") == "planning"
               for question in questions if isinstance(question, dict)) or any(
                   isinstance(action, str) and "planner plan 採納失敗" in action
                   for action in actions):
            blocked.append(view["claim_id"])
    if blocked:
        raise WorkloadError("Core planning 未能完成，builder jobs 無法啟動：" + ",".join(sorted(blocked)))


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

    if coverage.get("closure_kind") != "done":
        raise WorkloadError("coverage 尚未達到 done closure")
    jobs = _require_rows(snapshot, "jobs")
    for claim_id in (*COHORT_IDS, COVERAGE_ID):
        own_jobs = [job for job in jobs if job.get("claim_id") == claim_id]
        if not own_jobs or not any(job.get("state") == "terminal" and job.get("terminal_collected") for job in own_jobs):
            raise WorkloadError(f"{claim_id} 缺少已收集的真實 terminal job")
    coverage_jobs = [job for job in jobs if job.get("claim_id") == COVERAGE_ID]
    for persona in ("builder", "reviewer"):
        if not any(job.get("persona") == persona and job.get("state") == "terminal"
                   and job.get("terminal_collected") and job.get("result_outcome") == "completed"
                   for job in coverage_jobs):
            raise WorkloadError(f"coverage 缺少成功且已收集的 {persona} job")
    coverage_evidence = _require_rows(snapshot, "coverage_evidence")
    if not any(row.get("producer_kind") == "reviewer" and row.get("persona") == "reviewer"
               and row.get("verdict") == "pass" and row.get("accepted") == 1
               and '"AC-1"' in row.get("criteria_json", "")
               for row in coverage_evidence):
        raise WorkloadError("coverage 缺少 AC-1 對應的 accepted reviewer pass evidence")

    if any(cohort[claim_id].get("closure_kind") != "done" for claim_id in COHORT_IDS):
        raise WorkloadError("cohort 尚未全部達到 done closure")
    if any(job.get("state") != "terminal" or not job.get("terminal_collected") for job in jobs):
        raise WorkloadError("workload 尚有未收集的 job")
    operations = _require_rows(snapshot, "git_operations")
    merged = {row.get("claim_id") for row in operations
              if row.get("kind") == "merge" and row.get("result_kind") == "succeeded"}
    if set(COHORT_IDS) - merged:
        raise WorkloadError("cohort claim 未全部經正式 merge operation")
    assert_successful_gates(snapshot)

    report = snapshot.get("cohort_report")
    if not isinstance(report, dict):
        raise WorkloadError("缺少正式 cohort report 讀回")
    counted = report.get("claim_ids")
    if isinstance(counted, list) and COVERAGE_ID in counted:
        raise WorkloadError("coverage claim 被錯誤納入 cohort 分母")
    if not isinstance(counted, list) or set(counted) != set(COHORT_IDS):
        raise WorkloadError("cohort report 分母必須恰為三個 cohort claim")


def assert_successful_gates(snapshot: dict) -> None:
    """Bind successful gate results and accepted evidence to each merged ship."""
    jobs = _require_rows(snapshot, "jobs")
    evidence = _require_rows(snapshot, "gate_evidence")
    ships = _require_rows(snapshot, "ship_candidates")
    operations = _require_rows(snapshot, "git_operations")
    for claim_id in COHORT_IDS:
        merged_ids = {op.get("ship_candidate_id") for op in operations
                      if op.get("claim_id") == claim_id and op.get("kind") == "merge"
                      and op.get("result_kind") == "succeeded" and op.get("ship_candidate_id")}
        merged_ships = [ship for ship in ships if ship.get("claim_id") == claim_id
                        and ship.get("ship_candidate_id") in merged_ids
                        and ship.get("source_candidate_id")]
        for stage_id, kind, subject_key, criterion in (
                ("unit-gate", "candidate", "source_candidate_id", "AC-1"),
                ("integration-gate", "ship_candidate", "ship_candidate_id", "AC-3")):
            valid_ships = set()
            for job in jobs:
                if (job.get("claim_id") != claim_id or job.get("stage_id") != stage_id
                        or job.get("state") != "terminal" or not job.get("terminal_collected")
                        or job.get("result_outcome") != "completed" or job.get("terminal_exit") != 0
                        or not job.get("job_id") or not isinstance(job.get("attempt"), int)):
                    continue
                try:
                    manifest = json.loads(job.get("input_manifest_json", ""))
                except (TypeError, ValueError):
                    continue
                if not isinstance(manifest, dict):
                    continue
                subject = manifest.get("candidate_input" if kind == "candidate" else "ship_candidate_input")
                if not subject or not any(ship[subject_key] == subject for ship in merged_ships):
                    continue
                for row in evidence:
                    if (row.get("claim_id") != claim_id or row.get("origin_job_id") != job["job_id"]
                            or row.get("origin_attempt") != job["attempt"]
                            or row.get("producer_kind") != "gate" or not row.get("gate_identity")
                            or row.get("accepted") != 1 or row.get("verdict") != "pass"
                            or row.get("subject_kind") != kind or row.get("subject_id") != subject):
                        continue
                    try:
                        criteria = json.loads(row.get("criteria_json", ""))
                    except (TypeError, ValueError):
                        continue
                    if isinstance(criteria, list) and criterion in criteria:
                        valid_ships.update(ship["ship_candidate_id"] for ship in merged_ships
                                           if ship[subject_key] == subject)
            if not valid_ships:
                raise WorkloadError(f"{claim_id} 缺少成功且綁定 merge candidate 的正式 {stage_id} gate job／accepted pass evidence")
            merged_ships = [ship for ship in merged_ships if ship["ship_candidate_id"] in valid_ships]


def approve_ready_ship_candidates(port: WorkloadPort, snapshot: dict,
                                  approved: set[str]) -> None:
    """Answer only Core-rendered final approvals through the formal CLI."""
    views = snapshot.get("derived_views", [])
    if not isinstance(views, list):
        return
    for row in views:
        if not isinstance(row, dict) or row.get("claim_id") not in (*COHORT_IDS, COVERAGE_ID):
            continue
        try:
            view = json.loads(row.get("view_json", "{}"))
        except (TypeError, json.JSONDecodeError):
            continue
        questions = view.get("questions", []) if isinstance(view, dict) else []
        if not isinstance(questions, list):
            continue
        for index, question in enumerate(questions):
            if isinstance(question, dict) and "final_approval" in question:
                claim_id = row["claim_id"]
                if claim_id not in approved:
                    port.cli("decide", "--claim", claim_id, "--question", str(index),
                             "--answer", "/claim/m5-t0/approve.json")
                    approved.add(claim_id)
                break


def model_window_jobs(snapshot: dict) -> list[dict]:
    """Find all actually launched models, including dynamically selected Sonnet."""
    running = [job for job in _require_rows(snapshot, "jobs")
               if job.get("state") == "launched" and job.get("uid") is not None
               and job.get("stage_id") in {"build", "review"}]
    models = {(job.get("agent_harness"), job.get("agent_model")) for job in running}
    required = {("claude", "claude-haiku-5-5"), ("pi", "gemini-4-argon")}
    if not required.issubset(models):
        raise WorkloadError("q 共同視窗缺少 launched Haiku／pi argon")
    # Include every live Sonnet model instead of assuming a fixed roster.
    if not any(harness == "claude" and "sonnet" in model for harness, model in models):
        raise WorkloadError("q 共同視窗缺少實際派出的 Sonnet")
    if len({job["uid"] for job in running}) != len(running):
        raise WorkloadError("q 共同視窗的 UID 必須彼此不同")
    return running


def hold_model_window(port: WorkloadPort, timeout_s: int, poll_interval_s: float) -> dict:
    deadline = time.monotonic() + timeout_s
    while time.monotonic() < deadline:
        snapshot = port.observe()
        try:
            jobs = model_window_jobs(snapshot)
        except WorkloadError:
            time.sleep(poll_interval_s)
            continue
        start = int(time.time())
        time.sleep(3)
        after = model_window_jobs(port.observe())
        after_keys = {(j["job_id"], j["attempt"], j["uid"]) for j in after}
        jobs = [j for j in jobs if (j["job_id"], j["attempt"], j["uid"]) in after_keys]
        # Short-lived unrelated jobs may finish between samples. The common
        # jobs themselves must still cover the full required model roster.
        model_window_jobs({"jobs": jobs})
        return {"start_unix": start, "end_unix": int(time.time()), "jobs": jobs,
                "source": "T0 fake harness; product launch and UID facts"}
    raise WorkloadError("等待 q 的 Haiku／pi argon／Sonnet 共同視窗逾時")


def certify_model_window(snapshot: dict, window: dict) -> dict:
    """Bind the observed common interval back to terminal product facts."""
    if window["end_unix"] <= window["start_unix"]:
        raise WorkloadError("q 共同視窗必須為正長度")
    rows = {(row["job_id"], row["attempt"]): row for row in snapshot["jobs"]}
    for live in window["jobs"]:
        final = rows.get((live["job_id"], live["attempt"]))
        if (not final or final.get("uid") != live["uid"]
                or final.get("launched_unix") is None or final.get("terminal_unix") is None
                or final["launched_unix"] > window["start_unix"]
                or final["terminal_unix"] < window["end_unix"]):
            raise WorkloadError("q 視窗未對齊 job／attempt／UID／產品時間窗")
    return window


def assert_r20_complete(snapshot: dict) -> None:
    jobs = _require_rows(snapshot, "jobs")
    if not any(j.get("agent_harness") == "pi" and j.get("agent_model") == "gemini-4-argon"
               and j.get("state") == "terminal" and j.get("terminal_collected")
               and j.get("result_outcome") == "completed" for j in jobs):
        raise WorkloadError("缺少成功的 pi argon 真 job")
    agents = [j for j in jobs if j.get("launched_unix") is not None
              and j.get("stage_id") not in {"unit-gate", "integration-gate"}]
    resolutions = _require_rows(snapshot, "egress_resolutions")
    for job in agents:
        if not any(row.get("job_id") == job["job_id"] and row.get("attempt") == job["attempt"]
                   and json.loads(row.get("hosts_json", "[]")) for row in resolutions):
            raise WorkloadError("launch allowlist resolution 缺少 hosts")
    shadow = snapshot.get("shadow", {})
    if shadow.get("inputs", 0) <= 0 or shadow.get("results", 0) <= 0 or shadow.get("pending", 1) != 0:
        raise WorkloadError("shadow inputs／results 尚未收斂")


def run_workload(port: WorkloadPort, *, run_id: str, timeout_s: int = 900,
                 parallel_window_secs: int = 1800,
                 poll_interval_s: float = 1.0, smoke: bool = False) -> dict:
    """Submit claims through the real CLI, release the fake-harness barrier,
    and wait for externally observed jobs, gates, merges, and report facts.
    """
    if not isinstance(run_id, str) or not RUN_ID_RE.fullmatch(run_id):
        raise WorkloadError("run_id 格式不合法")
    if parallel_window_secs <= 0 or (parallel_window_secs < 1800 and not smoke):
        raise WorkloadError("正式 T0-04 parallel window 必須至少 1800 秒")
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

    # A fresh formal control-group report keeps the frozen envelope observable;
    # this fake rehearsal contributes no external usage samples.
    port.record_empty_control_group()
    port.stage_json("/claim/m5-t0/approve.json", "approve")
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
        if set(COHORT_IDS).issubset(active) and not set(COHORT_IDS).intersection(launched):
            if last.get("target_tip_ready") is not True:
                assert_target_tip_ready(last)
            assert_dispatchable(last)
        if (set(COHORT_IDS).issubset(active) and set(COHORT_IDS).issubset(launched)
                and last.get("target_tip_ready") is True):
            assert_shared_active(last)
            break
        time.sleep(poll_interval_s)
    else:
        raise WorkloadError("等待三個 active cohort、builder jobs 與 Core target branch snapshot 同時就緒逾時")

    hold_parallel_window(port, parallel_window_secs, poll_interval_s)

    port.release_harness()
    model_window = hold_model_window(port, timeout_s, poll_interval_s)
    port.release_model_window()
    completion_deadline = time.monotonic() + timeout_s
    approved: set[str] = set()
    last_error = "未取得觀測"
    stable_shadow = None
    stable_since = time.monotonic()
    while time.monotonic() < completion_deadline:
        last = port.observe()
        approve_ready_ship_candidates(port, last, approved)
        try:
            assert_workload_complete(last)
            assert_r20_complete(last)
            # The worker may derive a final input after the last job closes.
            # Require stable counts across several worker polls before cleanup.
            counts = (last["shadow"]["inputs"], last["shadow"]["results"])
            if counts != stable_shadow:
                stable_shadow = counts
                stable_since = time.monotonic()
            if time.monotonic() - stable_since < 3:
                time.sleep(poll_interval_s)
                continue
            last["model_window"] = certify_model_window(last, model_window)
            last["parallel_window_certification"] = certify_parallel_window(
                port, parallel_window_secs)
            return last
        except WorkloadError as error:
            stable_shadow = None
            last_error = str(error)
            time.sleep(poll_interval_s)
    raise WorkloadError("job/gate/merge/cohort report 驗收逾時；" + last_error)
