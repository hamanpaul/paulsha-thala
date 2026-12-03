#!/usr/bin/env python3
"""m5_wp18_probe_sampler_smoke: rc-subset smoke of the new binaries inside the container.

Checks (owner ruling 2026-11-08, option B, no new CLI):
  1. thala-isolation-probe fed {"peers":[],"self_dirs":[]} on stdin: rc 0 and a JSON
     object with exactly attempts/denied/leaked/residue_found, attempts == 0.
  2. `thala health --quiet` (thala has no --version): rc 0 (healthy, empty output) or 2
     (degraded) proves the binary runs; rc 1 or an exec failure fails. Stands in for the
     sampler self-check, which has no entry; a dedicated one is an M6 item.
  3. `thala doctor --exit-gate`: output parses as JSON with a `verdict` key (rc 0 or 3).
One JSON line goes to --out. Any failed check: passed=false, exit 4.
"""

import argparse
import json
from pathlib import Path
import subprocess
import sys

FIXTURE = "m5_wp18_probe_sampler_smoke"
PROBE_BINARY = "/opt/thala/bin/thala-isolation-probe"
PROBE_INPUT = '{"peers":[],"self_dirs":[]}'
PROBE_KEYS = {"attempts", "denied", "leaked", "residue_found"}
STEP_TIMEOUT_S = 60
HEALTH_OK_RCS = (0, 2)
FAILED_EXIT = 4
USAGE_EXIT = 2
THALA_SHELL = (
    'if [ -f /etc/thala/daemon.json ]; then THALA_CONFIG=/etc/thala/daemon.json; '
    'else THALA_CONFIG=/opt/thala/daemon.default.json; fi; export THALA_CONFIG; exec "$@"'
)


def _exec(container, argv, stdin_text=None):
    command = ["docker", "exec", "-i", "--user", "thala-core", container, *argv]
    try:
        done = subprocess.run(command, input=stdin_text or "", capture_output=True, text=True,
                              check=False, timeout=STEP_TIMEOUT_S)
    except (OSError, subprocess.SubprocessError):
        return None, ""
    return done.returncode, done.stdout


def _thala(container, *args):
    return _exec(container, ["sh", "-c", THALA_SHELL, "thala", "thala", *args])


def _json(text):
    try:
        return json.loads(text)
    except ValueError:
        return None


def run_smoke(container):
    probe_rc, probe_out = _exec(container, [PROBE_BINARY], PROBE_INPUT)
    probe = _json(probe_out)
    probe_keys_ok = (probe_rc == 0 and isinstance(probe, dict)
                     and set(probe) == PROBE_KEYS and probe.get("attempts") == 0)
    health_rc, _health_out = _thala(container, "health", "--quiet")
    health_ok = health_rc in HEALTH_OK_RCS
    _doctor_rc, doctor_out = _thala(container, "doctor", "--exit-gate")
    doctor = _json(doctor_out)
    doctor_json_ok = _doctor_rc in (0, 3) and isinstance(doctor, dict) and "verdict" in doctor
    return {
        "fixture": FIXTURE,
        "probe_rc": probe_rc,
        "probe_keys_ok": bool(probe_keys_ok),
        "health_rc": health_rc,
        "doctor_json_ok": bool(doctor_json_ok),
        "passed": bool(probe_keys_ok and health_ok and doctor_json_ok),
    }


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--release", required=True)
    parser.add_argument("--container", required=True)
    parser.add_argument("--out", required=True, help="file that receives the one-line JSON result")
    try:
        args = parser.parse_args(argv)
    except SystemExit as error:
        return USAGE_EXIT if error.code else 0
    result = run_smoke(args.container)
    out = Path(args.out)
    out.parent.mkdir(parents=True, exist_ok=True)
    out.write_text(json.dumps(result, separators=(",", ":")) + "\n", encoding="utf-8")
    if result["passed"]:
        print(f"PASS {FIXTURE}")
        return 0
    print(f"FAILED {FIXTURE}", file=sys.stderr)
    return FAILED_EXIT


if __name__ == "__main__":
    sys.exit(main())
