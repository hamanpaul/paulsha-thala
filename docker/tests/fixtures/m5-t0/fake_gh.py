#!/usr/bin/env python3
"""Offline, fixture-backed GitHub CLI for the M5 T0 rehearsal."""

import json
import os
from pathlib import Path
import re
import sys
import time


DEFAULT_FIXTURE = Path(__file__).with_name("gh-fixture.json")
PROTECTED_NAMES = {"thala-runtime", "thala-state", "thala-git", "thala-claim", "thala-releases", "thala-host", ".thala-cred-src"}
T0_SCENARIO_PREFIX = "m5-t0:"


def _run_id():
    scenario = os.environ.get("THALA_FAKE_GH_SCENARIO", "")
    if not scenario.startswith(T0_SCENARIO_PREFIX):
        return None
    run_id = scenario[len(T0_SCENARIO_PREFIX):]
    return run_id if re.fullmatch(r"[A-Za-z0-9][A-Za-z0-9._-]*", run_id) else None


def _fixture_path():
    raw = os.environ.get("M5_T0_FAKE_GH_FIXTURE")
    if raw is None:
        resolved = DEFAULT_FIXTURE.resolve(strict=True)
        if any(part in PROTECTED_NAMES for part in resolved.parts):
            raise ValueError("bundled fixture resolves to a protected path")
        return resolved

    run_id = _run_id()
    path = Path(raw)
    if run_id is None or not path.is_absolute():
        raise ValueError("fixture path is outside the T0 run")
    scope = f"thala-m5-t0-{run_id}"
    if scope not in path.parts or any(part in PROTECTED_NAMES for part in path.parts):
        raise ValueError("fixture path is outside the T0 run")
    # Check each component before resolving so a link into protected state is rejected
    # before read_text can follow it.
    cursor = Path(path.anchor)
    for part in path.parts[1:]:
        cursor /= part
        if cursor.is_symlink():
            raise ValueError("fixture path contains a symlink")
    resolved = path.resolve(strict=True)
    if scope not in resolved.parts or any(part in PROTECTED_NAMES for part in resolved.parts):
        raise ValueError("fixture path resolves outside the T0 run")
    return resolved


def _load_fixture():
    path = _fixture_path()
    value = json.loads(path.read_text(encoding="utf-8"))
    if not isinstance(value, dict):
        raise ValueError("fixture must be an object")
    if not isinstance(value.get("repository"), str):
        raise ValueError("fixture repository is invalid")
    issues = value.get("issues")
    commits = value.get("commits")
    if not isinstance(issues, dict) or not isinstance(commits, dict):
        raise ValueError("fixture issues and commits must be objects")
    return value


def _issue_list(argv, fixture):
    if len(argv) != 12 or argv[:2] != ["issue", "list"]:
        return None
    expected = ["--repo", fixture.get("repository"), "--label"]
    if argv[2] != expected[0] or argv[3] != expected[1] or argv[4] != expected[2]:
        return None
    label = argv[5]
    if label == "m5-cohort":
        if argv[6:] != ["--state", "open", "--limit", "100", "--json", "number"]:
            return None
        key = "cohort"
    elif label == "m5-control":
        if argv[6:] != ["--state", "all", "--limit", "100", "--json", "number"]:
            return None
        key = "control"
    else:
        return None
    rows = fixture.get(key)
    if not isinstance(rows, list) or any(
        not isinstance(row, dict)
        or isinstance(row.get("number"), bool)
        or not isinstance(row.get("number"), int)
        or row["number"] <= 0
        for row in rows
    ):
        raise ValueError("fixture list is invalid")
    return json.dumps(rows, separators=(",", ":"))


def _api(argv, fixture):
    if not argv or argv[0] != "api":
        return None
    endpoint = None
    include = False
    jq_sha = False
    index = 1
    while index < len(argv):
        item = argv[index]
        if item in ("-i", "--include"):
            if include:
                return None
            include = True
            index += 1
        elif item == "--jq":
            if index + 1 >= len(argv) or argv[index + 1] != ".sha" or jq_sha:
                return None
            jq_sha = True
            index += 2
        elif item.startswith("-") or endpoint is not None:
            return None
        else:
            endpoint = item
            index += 1

    repository = fixture.get("repository")
    if not isinstance(repository, str) or not re.fullmatch(
        r"[A-Za-z0-9_.-]+/[A-Za-z0-9_.-]+", repository
    ):
        raise ValueError("fixture repository is invalid")
    match = re.fullmatch(
        rf"repos/{re.escape(repository)}/issues/([1-9][0-9]*)", endpoint or ""
    )
    if match and include and not jq_sha:
        issue = fixture["issues"].get(match.group(1))
        if not isinstance(issue, dict) or issue.get("number") != int(match.group(1)):
            return None
        if issue.get("repository_url") != f"https://api.github.com/repos/{repository}":
            raise ValueError("fixture issue repository does not match")
        if (not isinstance(issue.get("created_at"), str)
                or not isinstance(issue.get("user"), dict)
                or not isinstance(issue["user"].get("login"), str)):
            raise ValueError("fixture issue is missing required GitHub fields")
        return (
            "HTTP/1.1 200 OK\r\n"
            "Content-Type: application/json\r\n"
            "ETag: \"m5-t0-fixture\"\r\n\r\n"
            + json.dumps(issue, ensure_ascii=False, separators=(",", ":"))
        )

    match = re.fullmatch(
        rf"repos/{re.escape(repository)}/commits/([A-Za-z0-9._/-]+)", endpoint or ""
    )
    if match and not include and jq_sha:
        sha = fixture["commits"].get(match.group(1))
        if isinstance(sha, str) and re.fullmatch(r"[0-9a-f]{40}", sha):
            return sha + "\n"
    return None


def _audit(argv, operation, accepted):
    row = {
        "accepted": accepted,
        "argv": argv,
        "operation": operation,
        "ts": time.time(),
        "uid": os.getuid(),
    }
    payload = (json.dumps(row, sort_keys=True, separators=(",", ":")) + "\n").encode()
    try:
        run_id = _run_id()
        if run_id is None:
            return False
        raw_path = Path(os.environ["THALA_FAKE_GH_LOG"])
        if not raw_path.is_absolute() or any(part in PROTECTED_NAMES for part in raw_path.parts):
            return False
        scope = f"thala-m5-t0-{run_id}"
        if scope not in raw_path.parts or raw_path.name in PROTECTED_NAMES:
            return False
        # Reject symlinked ancestors as well as a symlink at the log leaf.
        cursor = Path(raw_path.anchor)
        for part in raw_path.parts[1:]:
            cursor = cursor / part
            if cursor.is_symlink():
                return False
        resolved_parent = raw_path.parent.resolve(strict=True)
        path = resolved_parent / raw_path.name
        if scope not in path.parts or not resolved_parent.is_dir():
            return False
        descriptor = os.open(
            path, os.O_WRONLY | os.O_CREAT | os.O_APPEND | os.O_NOFOLLOW, 0o600
        )
    except (KeyError, OSError, RuntimeError):
        return False
    try:
        if os.write(descriptor, payload) != len(payload):
            return False
    finally:
        os.close(descriptor)
    return True


def main(argv):
    operation = argv[0] if argv else ""
    accepted = False
    output = None
    error = "fake gh rejected unknown or unsupported request"
    try:
        fixture = _load_fixture()
        if os.environ.get("GH_TOKEN") or os.environ.get("GITHUB_TOKEN") or os.environ.get(
            "GH_ENTERPRISE_TOKEN"
        ):
            output = _issue_list(argv, fixture)
            if output is None:
                output = _api(argv, fixture)
            accepted = output is not None
        else:
            error = "fake gh requires a scoped token in the forge worker environment"
    except (OSError, ValueError, json.JSONDecodeError):
        error = "fake gh fixture unavailable or invalid"

    if not _audit(argv, operation, accepted):
        print("fake gh audit log unavailable", file=sys.stderr)
        return 70
    if not accepted:
        print(error, file=sys.stderr)
        return 70
    sys.stdout.write(output)
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
