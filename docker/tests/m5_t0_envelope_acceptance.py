#!/usr/bin/env python3
"""Run F-T0-4 on one disposable runtime; retain failure evidence and clean resources."""
from __future__ import annotations

import json
from pathlib import Path
import sys
import time
import traceback

source = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(source / "docker/tests"))
from m5_t0_adapter import RuntimeAdapter
from m5_t0_envelope import (automatic_suspend_resume, manual_suspend_resume,
                            simulated_over_limit_sample)
from m5_t0_runtime import Runtime
from m5_t0_workload import run_workload


def install_freeze_with_snapshot(adapter: RuntimeAdapter, *, source_tree: str,
                                 stamp: str) -> tuple[dict, dict]:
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
        installed = adapter.install_fake_freeze(source_tree=source_tree, stamp=stamp)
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


def cleanup_acceptance(runtime: Runtime, result: dict) -> None:
    """Use Runtime's preservation decision; never override it from the caller."""
    result["cleanup"] = runtime.cleanup()
    result["cleanup_ok"] = not result["cleanup"]
    if not result["cleanup_ok"]:
        result["passed"] = False


def main() -> int:
    run_id = "11-" + time.strftime("%Y%m%dT%H%M%SZ", time.gmtime())
    runtime = Runtime(run_id)
    artifact = source / "target/m5-t0-11/acceptance.json"
    artifact.parent.mkdir(parents=True, exist_ok=True)
    result = {"source": "t0-fake-external-observations-not-t1-t2", "run_id": run_id,
              "passed": False, "paths": []}
    try:
        runtime.create()
        adapter = RuntimeAdapter(runtime, thala_ctl=source / "scripts/container/thala-ctl")
        adapter.install_harness_scenario()
        freeze, frozen = install_freeze_with_snapshot(
            adapter, source_tree=runtime.source_tree,
            stamp=time.strftime("%Y%m%dT%H%M%SZ", time.gmtime()))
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
                                parallel_window_secs=0, poll_interval_s=1)
        result["workload_after_manual_resume"] = {
            "claims": len(workload.get("claims", [])),
            "jobs": len(workload.get("jobs", [])),
        }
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
        # T0-03 fixture only seeds readiness/available-quota observations. It has
        # no store API for a fake account-exhaustion signal, so do not synthesize
        # product state with direct SQL or claim this third path passed.
        result["external_exhaustion"] = {
            "passed": False,
            "blocked_by": "T0 fixture has no supported account-exhaustion fact injection API",
            "needed": "fixture store API to seed quota=0 or weekly_quota_exhausted, then restore it",
        }
        raise RuntimeError("F-T0-4 external_exhaustion 路徑缺少受支援的 fake 帳號事實注入介面")
    except Exception as error:
        result["error"] = str(error)
        result["traceback"] = traceback.format_exc()
        result["run_root"] = str(runtime.run_root)
        preserve_failure_evidence(runtime, result)
    finally:
        cleanup_acceptance(runtime, result)
        artifact.write_text(json.dumps(result, ensure_ascii=False, indent=2) + "\n",
                            encoding="utf-8")
    print(json.dumps(result, ensure_ascii=False, indent=2))
    return 0 if result["passed"] else 1


if __name__ == "__main__":
    raise SystemExit(main())
