#!/usr/bin/env python3
"""Create the image's fixed and pooled private UID/GID accounts."""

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


def main() -> int:
    values = read_values(pathlib.Path("/usr/share/thala/uids.env"))
    accounts = [
        ("THALA_CORE_UID", "thala-core"),
        ("THALA_DISCOVERY_UID", "thala-discovery"),
        ("THALA_FORGE_UID", "thala-forge"),
        ("THALA_RELEASE_PROBE_UID", "thala-release-probe"),
    ]
    pools = (
        ("THALA_PLANNER_UIDS", "thala-planner"),
        ("THALA_BUILDER_UIDS", "thala-builder"),
        ("THALA_REVIEWER_UIDS", "thala-reviewer"),
        ("THALA_CANDIDATE_TEST_UIDS", "thala-candidate-test"),
    )
    entries = [(name, int(values[key])) for key, name in accounts]
    for key, prefix in pools:
        entries.extend((f"{prefix}-{uid}", int(uid)) for uid in values[key].split())
    uids = [uid for _, uid in entries]
    if len(uids) != len(set(uids)):
        raise SystemExit("docker/uids.env contains duplicate UIDs")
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
