#!/usr/bin/env python3
"""Run F-T0-4 on one disposable runtime; retain failure evidence and clean resources."""
from __future__ import annotations

import json
import copy
import os
from pathlib import Path
import subprocess
import sys
import time
import traceback

source = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(source / "docker/tests"))
from m5_t0_adapter import RuntimeAdapter
from m5_t0_envelope import (automatic_suspend_resume, external_exhaustion_resume,
                            manual_suspend_resume, simulated_over_limit_sample)
from m5_t0_runtime import Runtime
from m5_t0_workload import run_workload

REHEARSAL_IMAGE = "thala-ci-test:t0-rehearsal-11"
REHEARSAL_BRANCH = "wt/m5-core/m5-t0-rehearsal-11"
SHORT_WINDOW_SECS = 120


def _assert_gates(port: RuntimeAdapter, *, open_: bool) -> None:
    query = '''import json, sqlite3
db = sqlite3.connect("file:/state/state.db?mode=ro", uri=True)
rows = db.execute("""SELECT
  NOT EXISTS(SELECT 1 FROM dispatch_gates WHERE reason='intake_closed' AND closed_seq IS NULL),
  NOT EXISTS(SELECT 1 FROM dispatch_gates WHERE reason<>'intake_closed' AND closed_seq IS NULL)
""").fetchone()
print(json.dumps({"intake_open": bool(rows[0]), "dispatch_open": bool(rows[1])}))
'''
    state = json.loads(port._docker("exec", "--user", "0", port.runtime.name,
                                    "python3", "-I", "-c", query).decode("utf-8"))
    if state["intake_open"] is not open_ or state["dispatch_open"] is not open_:
        raise RuntimeError("閘門狀態與 external_exhaustion journey 預期不符")


def install_freeze_with_snapshot(adapter: RuntimeAdapter, *, source_tree: str,
                                 stamp: str, parallel_window_secs: int = 1800
                                 ) -> tuple[dict, dict]:
    """Capture the exact freeze input immediately before the real install argv."""
    original_cli = adapter.cli
    snapshots: list[dict] = []

    def capture_cli(*args: str, input_text: str | None = None) -> str:
        if args[:3] == ("trial", "freeze", "install"):
            path = adapter.runtime.config_dir / "m5-exit/freeze.json"
            snapshots.append(json.loads(path.read_text(encoding="utf-8")))
        return original_cli(*args, input_text=input_text)

    adapter.cli = capture_cli
    try:
        installed = adapter.install_fake_freeze(
            source_tree=source_tree, stamp=stamp,
            parallel_window_secs=parallel_window_secs)
    finally:
        adapter.cli = original_cli
    if len(snapshots) != 1:
        raise RuntimeError("未能在正式 freeze install argv 前保存唯一凍結快照")
    return installed, snapshots[0]


def preserve_failure_evidence(runtime: Runtime, result: dict) -> None:
    errors = runtime._save_failure_evidence()
    result["failure_evidence_errors"] = errors
    if errors:
        runtime.preserve_volumes_on_cleanup = True


def preserve_owned_failure_evidence(runtime: Runtime, result: dict, *,
                                    runtime_owned: bool) -> bool:
    """A rejected create grants no ownership of run_root and permits no writes."""
    if not runtime_owned:
        return False
    preserve_failure_evidence(runtime, result)
    return True


def cleanup_acceptance(runtime: Runtime, result: dict) -> None:
    """Use Runtime's preservation decision; never override it from the caller."""
    result["cleanup"] = runtime.cleanup()
    result["cleanup_ok"] = not result["cleanup"]
    if not result["cleanup_ok"]:
        result["passed"] = False


def _budget_api_create(adapter: RuntimeAdapter, limit: int) -> str:
    """Use the product CLI to model the fake Vertex account fact; keep Docker guarded."""
    adapter._verify()
    env = dict(adapter.runtime.docker_env)
    env.update(adapter.runtime.temporary_environment())
    env["PATH"] = f"{adapter._guard_dir()}:{env.get('PATH', '/usr/bin:/bin')}"
    command = [adapter.thala_ctl, "exec", "budget", "api", "create",
               "--profile", "google-vertex", "--limit", str(limit)]
    output = subprocess.run(command, env=env, capture_output=True, text=True,
                            encoding="utf-8", timeout=60)
    if output.returncode:
        raise RuntimeError("T0 fake Vertex quota CLI failed: " + output.stderr[-800:])
    return output.stdout


def _external_probe_claims(adapter: RuntimeAdapter, freeze: dict,
                           skill_list_digest: str) -> tuple[str, str]:
    """Stage two real, isolated claims with separate fake harness barriers."""
    fixtures = source / "docker/tests/fixtures/m5-t0"
    template = json.loads((fixtures / "cohort-claim.json").read_text(encoding="utf-8"))
    plan_template = json.loads((source / "docker/tests/fixtures/wp9-plan.json").read_text(encoding="utf-8"))
    from m5_t0_adapter import SATISFY_UNTIL_DONE_IDENTITY

    ids = ("m5-t0-external-exhaustion", "m5-t0-external-recovery")
    for suffix, claim_id, issue in zip(("exhaustion", "recovery"), ids, ("4", "5"),
                                       strict=True):
        claim = copy.deepcopy(template)
        claim["claim"] = claim_id
        # Workload consumes registered items 1-3; continue the frozen registry
        # sequence with items 4-5 so the product submit validator accepts them.
        claim["issue"] = issue
        claim["spec"]["id"] = "spec-" + claim_id
        claim["spec"]["goal"] = f"T0 external exhaustion probe {suffix}"
        claim["authorization"]["measurement_freeze"] = freeze["freeze_digest"]
        claim["authorization"]["max_concurrent_jobs_global"] = 8
        claim["authorization"]["max_concurrent_jobs_per_subscription"] = 8
        claim["budget"]["id"] = "budget-" + claim_id
        claim["budget"]["owner"]["claim"] = claim_id
        adapter.stage_json(f"/claim/m5-t0/{claim_id}.json", claim)

        plan = copy.deepcopy(plan_template)
        plan.update(claim=claim_id, id="plan-" + claim_id,
                    workflow=SATISFY_UNTIL_DONE_IDENTITY,
                    skill_list_digest=skill_list_digest)
        plan["acceptance_mapping"]["AC-3"] = {"stage": "integration-gate"}
        adapter.stage_json(f"/claim/m5-t0/plans/m5-t0-external-{suffix}.json", plan)
    return ids


def _latest_claude_quota(adapter: RuntimeAdapter) -> dict | None:
    query = '''import json, sqlite3
db = sqlite3.connect("file:/state/state.db?mode=ro", uri=True)
rows = db.execute("SELECT body_json FROM snapshots WHERE kind='quota' ORDER BY observed_seq DESC").fetchall()
for (raw,) in rows:
    try:
        body = json.loads(raw).get("quota", {})
    except (TypeError, json.JSONDecodeError):
        continue
    model = body.get("agent_model", {})
    if model.get("harness") == "claude" and model.get("model") == "claude-haiku-5-5":
        print(json.dumps(body, sort_keys=True)); break
'''
    raw = adapter._docker("exec", "--user", "0", adapter.runtime.name,
                          "python3", "-I", "-c", query).decode("utf-8").strip()
    return json.loads(raw) if raw else None


def _probe_job_facts(adapter: RuntimeAdapter, claim_ids: tuple[str, ...]) -> list[dict]:
    query = '''import json, sqlite3
claim_ids = __CLAIM_IDS__
db = sqlite3.connect("file:/state/state.db?mode=ro", uri=True)
marks = ",".join("?" for _ in claim_ids)
rows = db.execute(
    f"SELECT claim_id,job_id,attempt,stage_id,state,launched_unix "
    f"FROM jobs WHERE claim_id IN ({marks}) ORDER BY claim_id,job_id,attempt", claim_ids
).fetchall()
print(json.dumps([dict(zip(("claim_id","job_id","attempt","stage_id","state","launched_unix"), row))
                  for row in rows], sort_keys=True))
'''.replace("__CLAIM_IDS__", json.dumps(claim_ids))
    raw = adapter._docker("exec", "--user", "0", adapter.runtime.name,
                          "python3", "-I", "-c", query)
    rows = json.loads(raw.decode("utf-8"))
    if not isinstance(rows, list) or any(not isinstance(row, dict) for row in rows):
        raise RuntimeError("probe claim job facts 格式無效")
    return rows


def claim_progress_advanced(before: list[dict], after: list[dict]) -> bool:
    """Require a new launch, a launch transition, or a changed claim stage."""
    prior = {(row.get("claim_id"), row.get("job_id"), row.get("attempt")): row
             for row in before}
    for row in after:
        key = (row.get("claim_id"), row.get("job_id"), row.get("attempt"))
        old = prior.get(key)
        if old is None:
            if row.get("launched_unix") is not None:
                return True
        elif ((old.get("launched_unix") is None and row.get("launched_unix") is not None)
              or row.get("stage_id") != old.get("stage_id")):
            return True
    return False


def wait_for_claim_progress(adapter: RuntimeAdapter, claim_ids: tuple[str, ...],
                            before: list[dict], *, timeout_s: float = 120) -> list[dict]:
    deadline = time.monotonic() + timeout_s
    latest = before
    while time.monotonic() < deadline:
        latest = _probe_job_facts(adapter, claim_ids)
        if claim_progress_advanced(before, latest):
            return latest
        time.sleep(1)
    raise RuntimeError("external_exhaustion 恢復後 probe claim 在期限內沒有 job launch 或階段進展")


def run_external_exhaustion_journey(adapter: RuntimeAdapter, freeze: dict,
                                    skill_list_digest: str) -> dict:
    """Harvest exhausted and recovered fake account events around formal suspend/resume."""
    exhaustion_id, recovery_id = _external_probe_claims(
        adapter, freeze, skill_list_digest)
    # The frozen NoCopilot roster has both Claude Haiku and Pi builders. Claude is
    # exhausted through the fake harness's harvested rate_limit_event; Pi's fake
    # account fact is the formally versioned T0 API budget observation.
    vertex_exhausted = _budget_api_create(adapter, 0)
    if "剩餘：0" not in vertex_exhausted:
        raise RuntimeError("T0 Vertex fake account fact was not recorded as exhausted")
    for claim_id in (exhaustion_id, recovery_id):
        adapter.cli("submit", "--file", f"/claim/m5-t0/{claim_id}.json")

    adapter._docker("exec", "--user", "0", adapter.runtime.name,
                    "touch", "/claim/m5-t0/external-exhaustion-release")
    deadline = time.monotonic() + 180
    exhausted_status = ""
    exhausted_quota = None
    while time.monotonic() < deadline:
        exhausted_quota = _latest_claude_quota(adapter)
        if exhausted_quota and exhausted_quota.get("weekly_remaining_pct") == 0:
            exhausted_status = adapter.cli("trial", "envelope", "status",
                                           "--control-group-stdin", input_text="[]")
            if "condition=suspended" in exhausted_status and "external_exhaustion" in exhausted_status:
                break
        time.sleep(1)
    else:
        raise RuntimeError("harvest 後未由完整凍結 builder roster 觸發 external_exhaustion")
    _assert_gates(adapter, open_=False)

    vertex_restored = _budget_api_create(adapter, 72000)
    if "剩餘：72000" not in vertex_restored:
        raise RuntimeError("T0 Vertex fake account restoration was not recorded")
    adapter._docker("exec", "--user", "0", adapter.runtime.name,
                    "touch", "/claim/m5-t0/external-recovery-release")
    deadline = time.monotonic() + 180
    restored_quota = None
    while time.monotonic() < deadline:
        restored_quota = _latest_claude_quota(adapter)
        if restored_quota and restored_quota.get("weekly_remaining_pct", 0) > 0:
            break
        time.sleep(1)
    else:
        raise RuntimeError("recovery rate_limit_event 未經 harvest 寫入 quota snapshot")

    progress_before = _probe_job_facts(adapter, (exhaustion_id, recovery_id))
    path = external_exhaustion_resume(
        adapter, expected_envelope=freeze["envelope"], exhausted_samples=[],
        restored_samples=[], expected_freeze=freeze, observed_status=exhausted_status)
    progress_after = wait_for_claim_progress(
        adapter, (exhaustion_id, recovery_id), progress_before)
    path.update({"exhaustion_claim": exhaustion_id, "recovery_claim": recovery_id,
                 "fake_vertex_exhaustion": vertex_exhausted.strip(),
                 "fake_vertex_restoration": vertex_restored.strip(),
                 "harvested_exhausted_quota": exhausted_quota,
                 "harvested_restored_quota": restored_quota,
                 "claim_progress_before_resume": progress_before,
                 "claim_progress_after_resume": progress_after,
                 "source": "t0-fake-account-quota-not-t1-t2"})
    return path


def main() -> int:
    run_id = "11-" + time.strftime("%Y%m%dT%H%M%SZ", time.gmtime())
    runtime = Runtime(run_id, image=REHEARSAL_IMAGE)
    artifact = source / "target/m5-t0-11/acceptance.json"
    artifact.parent.mkdir(parents=True, exist_ok=True)
    result = {"source": "t0-fake-external-observations-not-t1-t2", "run_id": run_id,
              "passed": False, "paths": [], "image": REHEARSAL_IMAGE,
              "rehearsal_branch": REHEARSAL_BRANCH}
    runtime_owned = False
    try:
        runtime.create()
        runtime_owned = True
        os.environ["THALA_T0_REHEARSAL_BRANCH"] = REHEARSAL_BRANCH
        adapter = RuntimeAdapter(runtime, thala_ctl=source / "scripts/container/thala-ctl")
        adapter.install_harness_scenario()
        freeze, frozen = install_freeze_with_snapshot(
            adapter, source_tree=runtime.source_tree,
            stamp=time.strftime("%Y%m%dT%H%M%SZ", time.gmtime()),
            parallel_window_secs=SHORT_WINDOW_SECS)
        # Capture J2 readiness before workload jobs advance the managed repo refs.
        skill_list_digest = adapter._verify_j2_readiness()["skill_list_digest"]
        # Open the intake explicitly and observe it before the workload and pause paths.
        adapter.cli("intake", "open")
        result["gates_before_pause"] = adapter._docker(
            "exec", "--user", "0", runtime.name, "python3", "-I", "-c",
            "import json,sqlite3; d=sqlite3.connect('file:/state/state.db?mode=ro',uri=True); "
            "r=[x[0] for x in d.execute('SELECT reason FROM dispatch_gates WHERE closed_seq IS NULL')]; "
            "print(json.dumps({'intake_open':'intake_closed' not in r,'dispatch_open':not r}))"
        ).decode("utf-8").strip()
        gates = json.loads(result["gates_before_pause"])
        if not gates["intake_open"] or not gates["dispatch_open"]:
            raise RuntimeError("F-T0-4 暫停前 intake／dispatch 沒有同時開啟")
        over = simulated_over_limit_sample(frozen)
        result["paths"].append(manual_suspend_resume(
            adapter, expected_envelope=frozen["envelope"], control_samples=[],
            expected_freeze=frozen))
        # Submit and complete real fixture jobs after manual recovery to prove
        # the reopened intake and dispatch gates allow forward progress.
        workload = run_workload(adapter, run_id=run_id, timeout_s=900,
                                parallel_window_secs=SHORT_WINDOW_SECS,
                                poll_interval_s=1, smoke=True)
        result["workload_after_manual_resume"] = {
            "claims": len(workload.get("claims", [])),
            "jobs": len(workload.get("jobs", [])),
        }
        result["paths"].append(run_external_exhaustion_journey(
            adapter, frozen, skill_list_digest))
        result["paths"].append(automatic_suspend_resume(
            adapter, expected_envelope=frozen["envelope"], over_limit_samples=over,
            restored_samples=[], expected_freeze=frozen))
        result["suspension_spans"] = adapter._docker(
            "exec", "--user", "0", runtime.name, "python3", "-I", "-c",
            "import json,sqlite3; d=sqlite3.connect('file:/state/state.db?mode=ro',uri=True); "
            "print(json.dumps([dict(zip(('span_id','cause','started_unix','ended_unix'),r)) "
            "for r in d.execute('SELECT span_id,cause,started_unix,ended_unix "
            "FROM suspension_spans ORDER BY started_unix,span_id')]))"
        ).decode("utf-8").strip()
        result["external_exhaustion"] = result["paths"][-2]
        result["passed"] = len(result["paths"]) == 3 and all(
            path.get("recovered", path.get("resume_ends_old_span")) for path in result["paths"])
    except Exception as error:
        result["error"] = str(error)
        result["traceback"] = traceback.format_exc()
        result["run_root"] = str(runtime.run_root)
        preserve_owned_failure_evidence(runtime, result, runtime_owned=runtime_owned)
    finally:
        if runtime_owned:
            cleanup_acceptance(runtime, result)
        artifact.write_text(json.dumps(result, ensure_ascii=False, indent=2) + "\n",
                            encoding="utf-8")
    print(json.dumps(result, ensure_ascii=False, indent=2))
    return 0 if result["passed"] else 1


if __name__ == "__main__":
    raise SystemExit(main())
