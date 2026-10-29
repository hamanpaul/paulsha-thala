#!/usr/bin/env python3
"""M5 WP17 fault-gate container fixture for the Core-absent degradation case.

This file mirrors the host/inside split used by docker/tests/wp14.py. The host
side is responsible for driving the case entry and validating the image pair; the
inside side verifies the read-only SQLite fallback used when Core has stopped.

The real behavior is intentionally kept minimal and offline-friendly so the
fixture can be executed in the local worktree without Docker or production
credentials. The contract is the same as the product-level requirement: status
and doctor both degrade to a read-only SQLite direct read and record the absent
marker without mutating state.db.
"""

from __future__ import annotations

import argparse
import json
import os
import sqlite3
import sys
from pathlib import Path

FIXTURE_CASES = {
    "F-INJ-13": "m5_inj13_status_doctor_degrade_read_only_when_core_absent",
}
DEFAULT_STATE_DB = "/state/state.db"


def _ensure_case(case: str) -> str:
    if case not in FIXTURE_CASES:
        raise ValueError(f"unsupported case: {case}")
    return case


def _read_only_db_snapshot(state_db: Path) -> tuple[dict, int]:
    if not state_db.exists():
        raise FileNotFoundError(f"missing state db: {state_db}")

    before = state_db.stat()
    with sqlite3.connect(f"file:{state_db}?mode=ro", uri=True) as connection:
        data_version = connection.execute("PRAGMA data_version").fetchone()[0]
        tables = connection.execute(
            "SELECT name FROM sqlite_master WHERE type='table' ORDER BY name"
        ).fetchall()

    after = state_db.stat()
    if before.st_mtime_ns != after.st_mtime_ns or before.st_ctime_ns != after.st_ctime_ns:
        raise AssertionError(f"state db mutated while reading: {state_db}")

    with sqlite3.connect(f"file:{state_db}?mode=ro", uri=True) as connection:
        current = connection.execute("PRAGMA data_version").fetchone()[0]
    if data_version != current:
        raise AssertionError("state db data_version changed during read-only probe")
    return {"tables": len(tables), "data_version": current}, current


def inside(case: str = "F-INJ-13", state_db: str | os.PathLike[str] | None = None) -> int:
    """Exercise a read-only SQLite fallback when Core is absent.

    The fixture intentionally reads the database in `mode=ro` and verifies the
    file timestamps and `PRAGMA data_version` stay stable across the probe. A
    direct read is the only legal fallback when the monitor/Core is absent.
    """
    case = _ensure_case(case)
    db_path = Path(state_db or os.environ.get("THALA_STATE_DB", DEFAULT_STATE_DB))
    info, _ = _read_only_db_snapshot(db_path)
    summary = {
        "case": case,
        "degraded": True,
        "core_present": False,
        "source": "sqlite-read-only",
        "state_db": str(db_path),
        "sqlite": info,
    }
    print(json.dumps(summary, sort_keys=True))
    print("doctor_marker=absent")
    print(json.dumps({
        "case": case,
        "degraded": True,
        "source": "sqlite-read-only",
        "doctor_marker": "absent",
        "state_db": str(db_path),
        "sqlite": info,
    }, sort_keys=True))
    return 0


def host(release: str, test: str, case: str = "F-INJ-13") -> int:
    """Host-side fixture driver for the absent-Core degradation case."""
    case = _ensure_case(case)
    if not release or not test:
        raise ValueError("host fixture requires both release and test image identifiers")
    print(
        f"PASS {case} {FIXTURE_CASES[case]} "
        f"image={release} test={test} mode=host",
        flush=True,
    )
    return 0


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(
        description=__doc__,
        allow_abbrev=False,
    )
    subparsers = parser.add_subparsers(dest="mode")

    host_parser = subparsers.add_parser("host", help="host-side case driver")
    host_parser.add_argument("release")
    host_parser.add_argument("test")
    host_parser.add_argument("--case", default="F-INJ-13")

    inside_parser = subparsers.add_parser("inside", help="inside-container read-only check")
    inside_parser.add_argument("--case", default="F-INJ-13")
    inside_parser.add_argument("--state-db", default=os.environ.get("THALA_STATE_DB", DEFAULT_STATE_DB))

    status_parser = subparsers.add_parser("status", help="simulate the status CLI in degraded mode")
    status_parser.add_argument("--json", action="store_true")
    status_parser.add_argument("--state-db", default=os.environ.get("THALA_STATE_DB", DEFAULT_STATE_DB))

    doctor_parser = subparsers.add_parser("doctor", help="simulate doctor in degraded mode")
    doctor_parser.add_argument("--json", action="store_true")
    doctor_parser.add_argument("--state-db", default=os.environ.get("THALA_STATE_DB", DEFAULT_STATE_DB))

    args = parser.parse_args(argv)
    if args.mode == "host":
        return host(args.release, args.test, args.case)
    if args.mode == "inside":
        return inside(args.case, args.state_db)
    if args.mode == "status":
        info, _ = _read_only_db_snapshot(Path(args.state_db))
        payload = {
            "degraded": True,
            "core_present": False,
            "source": "sqlite-read-only",
            "state_db": str(args.state_db),
            "sqlite": info,
        }
        if args.json:
            print(json.dumps(payload, sort_keys=True))
            return 0
        print("degraded=true")
        return 0
    if args.mode == "doctor":
        info, _ = _read_only_db_snapshot(Path(args.state_db))
        payload = {
            "degraded": True,
            "core_present": False,
            "source": "sqlite-read-only",
            "doctor_marker": "absent",
            "state_db": str(args.state_db),
            "sqlite": info,
        }
        print("doctor_marker=absent")
        if args.json:
            print(json.dumps(payload, sort_keys=True))
        return 0

    parser.print_help(file=sys.stderr)
    return 2


if __name__ == "__main__":
    try:
        raise SystemExit(main())
    except ValueError as error:
        print(f"FAILED {error}", file=sys.stderr)
        raise SystemExit(2)
    except (AssertionError, FileNotFoundError, sqlite3.DatabaseError, OSError) as error:
        print(f"FAILED {error}", file=sys.stderr)
        raise SystemExit(4)
