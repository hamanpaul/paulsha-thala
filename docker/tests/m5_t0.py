#!/usr/bin/env python3
"""Four named M5 T0 container cases (formal 1800s or explicit short-window smoke)."""
from __future__ import annotations

import argparse
from datetime import datetime, timezone
import os
from pathlib import Path
import sys
import uuid

# m5.sh invokes isolated Python; load only repository-owned sibling modules.
sys.path.insert(0, str(Path(__file__).resolve().parent))
from m5_t0_journey import Config, Journey, JourneyError, REHEARSAL_BRANCH


def m5_t0_1_rehearsal_full_pipeline_green(journey):
    return journey.full_pipeline()


def m5_t0_2_rehearsal_report_deterministic_twice(journey):
    return journey.deterministic()


def m5_t0_3_rehearsal_blockers_trigger_refused(journey):
    return journey.blockers()


def m5_t0_4_rehearsal_envelope_suspend_resume_path(journey):
    return journey.envelope()


CASES = {"F-T0-1": m5_t0_1_rehearsal_full_pipeline_green,
         "F-T0-2": m5_t0_2_rehearsal_report_deterministic_twice,
         "F-T0-3": m5_t0_3_rehearsal_blockers_trigger_refused,
         "F-T0-4": m5_t0_4_rehearsal_envelope_suspend_resume_path}


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__, allow_abbrev=False)
    parser.add_argument("--case", choices=CASES, required=True)
    parser.add_argument("--release", required=True)
    parser.add_argument("--test", required=True)
    parser.add_argument("--prod", default=os.environ.get("THALA_M5_PROD_IMAGE", ""))
    parser.add_argument("--upgrade-release", default=os.environ.get("THALA_M5_T0_UPGRADE_RELEASE", ""))
    parser.add_argument("--upgrade-test", default=os.environ.get("THALA_M5_T0_UPGRADE_TEST", ""))
    parser.add_argument("--upgrade-prod", default=os.environ.get("THALA_M5_T0_UPGRADE_PROD", ""))
    parser.add_argument("--run-id", default=os.environ.get("THALA_M5_T0_RUN_ID"))
    parser.add_argument("--source-tree", default=os.environ.get("THALA_M5_T0_SOURCE_TREE"))
    parser.add_argument("--rehearsal-branch", default=os.environ.get("THALA_T0_REHEARSAL_BRANCH", REHEARSAL_BRANCH))
    parser.add_argument("--parallel-window-secs", type=int,
                        default=int(os.environ.get("THALA_M5_T0_WINDOW_SECS", "1800")))
    parser.add_argument("--smoke", action="store_true", default=os.environ.get("THALA_M5_T0_SMOKE") == "1")
    parser.add_argument("--out", type=Path)
    args = parser.parse_args(argv)
    run_id = args.run_id or ("13-" + args.case[-1] + "-" + datetime.now(timezone.utc).strftime("%Y%m%dT%H%M%SZ")
                              + "-" + uuid.uuid4().hex[:6])
    config = Config(run_id, args.release, args.test, args.prod, args.source_tree,
                    args.rehearsal_branch, args.parallel_window_secs, args.smoke,
                    args.upgrade_release, args.upgrade_test, args.upgrade_prod,
                    args.out or (Config.__dataclass_fields__["output"].default / run_id))
    try:
        journey = Journey(config, args.case)
        result = journey.execute(CASES[args.case])
    except JourneyError as error:
        print("REFUSED " + str(error), file=sys.stderr)
        return 3
    print(("PASS " if result["passed"] else "FAIL ") + args.case + " " + CASES[args.case].__name__
          + " evidence=" + str(config.output / (run_id + ".json")))
    return 0 if result["passed"] else 4


if __name__ == "__main__":
    raise SystemExit(main())
