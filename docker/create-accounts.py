#!/usr/bin/env python3
"""Create the image's fixed and pooled private UID/GID accounts."""

import argparse
import pathlib
import re
import subprocess


def read_values(path: pathlib.Path) -> dict[str, str]:
    values: dict[str, str] = {}
    for raw_line in path.read_text(encoding="utf-8").splitlines():
        line = raw_line.strip()
        if not line or line.startswith("#"):
            continue
        key, separator, value = line.partition("=")
        if not separator or not re.fullmatch(r"[A-Z][A-Z0-9_]*", key):
            raise ValueError(f"invalid UID assignment: {raw_line}")
        values[key] = value.strip()
    return values


def read_uid(value: str, key: str) -> int:
    if not re.fullmatch(r"[0-9]+", value):
        raise ValueError(f"{key} must be a decimal UID")
    uid = int(value)
    if not 1 <= uid <= 2**31 - 1:
        raise ValueError(f"{key} is outside the supported UID range")
    return uid


def main() -> int:
    parser = argparse.ArgumentParser()
    parser.add_argument(
        "--uids-env", type=pathlib.Path, default=pathlib.Path("/usr/share/thala/uids.env")
    )
    parser.add_argument("--print-core-uid", action="store_true")
    args = parser.parse_args()
    values = read_values(args.uids_env)
    accounts = [
        ("THALA_CORE_UID", "thala-core"),
        ("THALA_DISCOVERY_UID", "thala-discovery"),
        ("THALA_FORGE_UID", "thala-forge"),
        ("THALA_RELEASE_PROBE_UID", "thala-release-probe"),
        ("THALA_JUDGMENT_UID", "thala-judgment"),
        ("THALA_JUDGMENT_PROXY_UID", "thala-judgment-proxy"),
    ]
    pools = (
        ("THALA_PLANNER_UIDS", "thala-planner"),
        ("THALA_BUILDER_UIDS", "thala-builder"),
        ("THALA_REVIEWER_UIDS", "thala-reviewer"),
        ("THALA_CANDIDATE_TEST_UIDS", "thala-candidate-test"),
    )
    entries = [(name, read_uid(values[key], key)) for key, name in accounts]
    for key, prefix in pools:
        pool = values[key].split()
        if not pool:
            raise ValueError(f"{key} must contain at least one UID")
        entries.extend(
            (f"{prefix}-{read_uid(uid, key)}", read_uid(uid, key)) for uid in pool
        )
    uids = [uid for _, uid in entries]
    if len(uids) != len(set(uids)):
        raise SystemExit("docker/uids.env contains duplicate UIDs")
    if args.print_core_uid:
        print(read_uid(values["THALA_CORE_UID"], "THALA_CORE_UID"))
        return 0
    for name, uid in entries:
        subprocess.run(["groupadd", "--gid", str(uid), name], check=True)
        subprocess.run(
            [
                "useradd",
                "--uid",
                str(uid),
                "--gid",
                str(uid),
                "--no-create-home",
                "--shell",
                "/usr/sbin/nologin",
                name,
            ],
            check=True,
        )
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
