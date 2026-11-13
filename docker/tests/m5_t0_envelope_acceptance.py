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
        freeze = adapter.install_fake_freeze(source_tree=runtime.source_tree,
                                             stamp=time.strftime("%Y%m%dT%H%M%SZ", time.gmtime()))
        frozen = json.loads((runtime.config_dir / "m5-exit/freeze.json").read_text())
        # Submit and complete real fixture jobs through the product CLI before pausing.
        workload = run_workload(adapter, run_id=run_id, timeout_s=900,
                                parallel_window_secs=0, poll_interval_s=1)
        result["workload"] = {"claims": len(workload.get("claims", [])),
                              "jobs": len(workload.get("jobs", []))}
        over = simulated_over_limit_sample(frozen)
        result["paths"].append(manual_suspend_resume(
            adapter, expected_envelope=frozen["envelope"], control_samples=over))
        result["paths"].append(automatic_suspend_resume(
            adapter, expected_envelope=frozen["envelope"], over_limit_samples=over,
            restored_samples=[]))
        if not all(path["resume_refused"] and path["recovered"] for path in result["paths"]):
            raise RuntimeError("產品 CLI resume／恢復狀態與 T0-11 裁決不符")
        result["freeze"] = freeze
        result["passed"] = True
    except Exception as error:
        result["error"] = str(error)
        result["traceback"] = traceback.format_exc()
        result["run_root"] = str(runtime.run_root)
        result["failure_evidence_errors"] = runtime._save_failure_evidence()
    finally:
        result["cleanup"] = runtime.cleanup(preserve_volumes=False)
        result["cleanup_ok"] = not result["cleanup"]
        if not result["cleanup_ok"]:
            result["passed"] = False
        artifact.write_text(json.dumps(result, ensure_ascii=False, indent=2) + "\n",
                            encoding="utf-8")
    print(json.dumps(result, ensure_ascii=False, indent=2))
    return 0 if result["passed"] else 1


if __name__ == "__main__":
    raise SystemExit(main())
