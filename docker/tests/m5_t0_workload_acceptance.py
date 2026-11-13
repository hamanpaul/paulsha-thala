#!/usr/bin/env python3
"""Run one isolated T0-04 container acceptance and preserve its evidence."""
from __future__ import annotations

import argparse
from datetime import datetime, timezone
import json
import hashlib
from pathlib import Path
import sys
import threading
import time
import traceback

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE))
from m5_t0_adapter import RuntimeAdapter
from m5_t0_runtime import Runtime
from m5_t0_workload import COHORT_IDS, COVERAGE_ID, run_workload

REPO = HERE.parents[1]
PROGRESS = REPO / "target" / "m5-t0-04" / "progress.md"
RESULT = REPO / "target" / "m5-t0-04" / "acceptance.json"


def utc_now() -> str:
    return datetime.now(timezone.utc).isoformat()


def write_progress(run_id: str, stage: str, *, started: float | None = None,
                   detail: str = "") -> None:
    elapsed = int(time.monotonic() - started) if started is not None else 0
    PROGRESS.parent.mkdir(parents=True, exist_ok=True)
    PROGRESS.write_text(
        f"# T0-04 acceptance progress\n\n"
        f"- run_id: `{run_id}`\n- updated: `{utc_now()}`\n"
        f"- stage: `{stage}`\n- elapsed_seconds: `{elapsed}`\n"
        f"- detail: {detail or 'none'}\n",
        encoding="utf-8")


def cleanup_with_evidence_policy(runtime: Runtime, evidence_errors: list[str]) -> tuple[list[str], str]:
    """Keep volumes when the failure snapshot is incomplete and report FAIL."""
    if evidence_errors:
        runtime.preserve_volumes_on_cleanup = True
    cleanup_failures = runtime.cleanup()
    status = "passed" if (not evidence_errors and not cleanup_failures
                           and not runtime.preserve_volumes_on_cleanup) else "failed"
    return cleanup_failures, status


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--run-id", required=True)
    parser.add_argument("--temp-root", default="/tmp")
    parser.add_argument("--image", default="thala-ci-test:t0-rehearsal")
    parser.add_argument("--parallel-window-secs", type=int, default=1800)
    parser.add_argument("--timeout-secs", type=int, default=900)
    args = parser.parse_args()
    if args.parallel_window_secs <= 0:
        parser.error("parallel window 必須為正值")
    smoke = args.parallel_window_secs < 1800
    result_path = RESULT.with_name("smoke.json") if smoke else RESULT

    started = time.monotonic()
    runtime = Runtime(args.run_id, temp_root=args.temp_root, image=args.image)
    result = {
        "run_id": args.run_id,
        "started_at": utc_now(),
        "image_ref": args.image,
        "parallel_window_secs_required": args.parallel_window_secs,
        "source_tree": None,
        "image_id": None,
        "stages": {},
        "cleanup_failures": [],
        "status": "running",
        "executed": True,
        "mode": "smoke" if smoke else "formal",
        "formal_1800s_acceptance": not smoke,
        "driver_source_sha256": {
            str(path.relative_to(REPO)): hashlib.sha256(path.read_bytes()).hexdigest()
            for path in [HERE / name for name in (
                "m5_t0_workload_acceptance.py", "m5_t0_adapter.py", "m5_t0_workload.py",
                "m5_t0_runtime.py", "m5_t0_rehearsal_base.sh",
                "fixtures/m5-t0/harness.py", "fixtures/m5-t0/fake_jev_curl.py",
                "fixtures/m5-t0/cohort-claim.json", "fixtures/m5-t0/coverage-claim.json")]
        },
        "judgment_fixture": {"source": "fixtures/m5-t0/fake_jev_curl.py",
                             "http_status": 503, "expected_reply": "unavailable",
                             "successful_answer_proven": False},
    }
    log_path: Path | None = None
    runtime_created = False
    failure_evidence_errors: list[str] = []
    heartbeat_stop = threading.Event()

    def log(message: str) -> None:
        line = f"[{utc_now()}] {message}"
        print(line, flush=True)
        if log_path is not None:
            with log_path.open("a", encoding="utf-8") as stream:
                stream.write(line + "\n")

    def heartbeat() -> None:
        while not heartbeat_stop.wait(30):
            write_progress(args.run_id, "container workload running", started=started,
                           detail="heartbeat; acceptance process is active")

    try:
        write_progress(args.run_id, "creating isolated runtime", started=started)
        runtime.create()
        runtime_created = True
        log_path = runtime.run_root / "acceptance.log"
        result.update(source_tree=runtime.source_tree, image_id=runtime.image_id,
                      runtime=runtime.name, volumes=runtime.volumes,
                      run_root=str(runtime.run_root))
        log(f"runtime created and inspect-verified: {runtime.name}; image={runtime.image_id}; "
            f"source_tree={runtime.source_tree}")

        adapter = RuntimeAdapter(runtime, thala_ctl=str(REPO / "scripts" / "container" / "thala-ctl"))
        write_progress(args.run_id, "installing fake harness and J2/freeze", started=started)
        adapter.install_harness_scenario()
        stamp = datetime.now(timezone.utc).strftime("%Y%m%dT%H%M%SZ")
        setup = adapter.install_fake_freeze(source_tree=runtime.source_tree, stamp=stamp,
                                            parallel_window_secs=args.parallel_window_secs)
        result["stages"]["j2_and_fake_freeze"] = {
            "status": "passed",
            "base_commit": setup["base_commit"],
            "branch_tips": setup["j2"]["branch_tips"],
            "skill_generation_complete": setup["j2"]["skill_generation_complete"],
            "skill_snapshot_id": setup["j2"]["skill_snapshot_id"],
            "freeze_status": setup["freeze_status"].strip(),
            "generated_files": setup["files"],
            "gates": setup["gates"],
        }
        log("J2-equivalent fixture repo, skill generation, fake freeze, and formal gate fixtures verified")

        write_progress(args.run_id, "running three-cohort workload", started=started,
                       detail=f"waiting for {args.parallel_window_secs}s real overlap window")
        heartbeat_thread = threading.Thread(target=heartbeat, daemon=True)
        heartbeat_thread.start()
        workload = run_workload(adapter, run_id=args.run_id, timeout_s=args.timeout_secs,
                                parallel_window_secs=args.parallel_window_secs, smoke=smoke)
        heartbeat_stop.set()
        heartbeat_thread.join(timeout=2)
        result["stages"]["workload"] = {
            "status": "passed",
            "cohort_claims": list(COHORT_IDS),
            "coverage_claim": COVERAGE_ID,
            "cohort_report_claim_ids": workload["cohort_report"]["claim_ids"],
            "terminal_jobs": [
                {key: job.get(key) for key in ("claim_id", "job_id", "stage_id", "state", "terminal_collected")}
                for job in workload["jobs"] if job.get("state") == "terminal"
            ],
            "successful_merges": [
                {key: operation.get(key) for key in ("claim_id", "kind", "result_kind")}
                for operation in workload["git_operations"]
                if operation.get("kind") == "merge" and operation.get("result_kind") == "succeeded"
            ],
            "coverage_workflow_kind": next(
                row.get("workflow_kind") for row in workload["claims"]
                if row.get("claim_id") == COVERAGE_ID),
            "parallel_window_secs_observed": args.parallel_window_secs,
            "parallel_window_certification": workload["parallel_window_certification"],
            "model_window": workload["model_window"],
            "coverage_closure": next(row["closure_kind"] for row in workload["claims"]
                                     if row["claim_id"] == COVERAGE_ID),
            "pi_argon_jobs": [job for job in workload["jobs"]
                              if job.get("agent_harness") == "pi" and job.get("agent_model") == "gemini-4-argon"],
            "egress_resolutions": workload["egress_resolutions"],
            "shadow": workload["shadow"],
        }
        result["status"] = "passed"
        log("workload passed: three cohort roots completed jobs/gates/merges; coverage excluded from denominator")
    except BaseException as error:
        heartbeat_stop.set()
        result["status"] = "failed"
        result["failure"] = {"type": type(error).__name__, "message": str(error),
                             "traceback": traceback.format_exc()}
        log(f"acceptance failed: {type(error).__name__}: {error}")
        if log_path is not None:
            log(traceback.format_exc())
        write_progress(args.run_id, "acceptance failed; preserving evidence", started=started,
                       detail=f"{type(error).__name__}: {error}")
        # Runtime.create owns preservation/cleanup of its own partial failures.
        # A rejected existing root never grants this caller permission to write.
        if runtime_created:
            try:
                evidence_errors = runtime._save_failure_evidence()
                failure_evidence_errors = list(evidence_errors)
                if failure_evidence_errors:
                    runtime.preserve_volumes_on_cleanup = True
                result["failure_evidence"] = str(runtime.run_root / "failure-evidence")
                result["failure_evidence_errors"] = evidence_errors
            except BaseException as evidence_error:
                failure_evidence_errors = [f"{type(evidence_error).__name__}: {evidence_error}"]
                runtime.preserve_volumes_on_cleanup = True
                result["failure_evidence_errors"] = failure_evidence_errors
    finally:
        heartbeat_stop.set()
        failures, cleanup_status = cleanup_with_evidence_policy(runtime, failure_evidence_errors)
        result["cleanup_failures"] = failures
        result["ended_at"] = utc_now()
        result["elapsed_seconds"] = round(time.monotonic() - started, 3)
        if failures or failure_evidence_errors or runtime.preserve_volumes_on_cleanup:
            result["status"] = "failed"
            result["cleanup_status"] = cleanup_status
        else:
            result["cleanup_status"] = cleanup_status
        if runtime_created:
            run_result = runtime.run_root / "acceptance.json"
            result["run_result"] = str(run_result)
            run_result.write_text(json.dumps(result, ensure_ascii=False, sort_keys=True, indent=2) + "\n",
                                  encoding="utf-8")
        result_path.parent.mkdir(parents=True, exist_ok=True)
        result_path.write_text(json.dumps(result, ensure_ascii=False, sort_keys=True, indent=2) + "\n",
                          encoding="utf-8")
        write_progress(args.run_id, result["status"], started=started,
                       detail=f"cleanup={result['cleanup_status']}; result={result_path}")
        if log_path is not None:
            log(f"result={result_path}; cleanup={result['cleanup_status']}; status={result['status']}")
    return 0 if result["status"] == "passed" else 1


if __name__ == "__main__":
    raise SystemExit(main())
