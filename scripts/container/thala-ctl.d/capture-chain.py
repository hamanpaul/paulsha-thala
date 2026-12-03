#!/usr/bin/env python3
"""R101-F15 host capture chain records (upgrade-image / rollback-image).

`pending` is written right after the old session is sealed; `link` consumes it once the new session
exists. The link only declares continuity. The daemon re-proves the gap from its database when the
evidence is read, so nothing written here is trusted as the proof itself.
"""
import json
import os
from pathlib import Path
import sys
import time

REASONS = ("upgrade-image", "rollback-image")
PENDING = ".chain-pending.json"


def load(path):
    return json.loads(Path(path).read_text())


def save_new(path, data, replace=False):
    """Atomic, private write; `replace=False` never overwrites an existing record."""
    path = Path(path)
    temporary = path.with_name(path.name + ".new")
    flags = os.O_WRONLY | os.O_CREAT | os.O_TRUNC
    fd = os.open(temporary, flags, 0o600)
    with os.fdopen(fd, "w") as stream:
        json.dump(data, stream, sort_keys=True)
        stream.flush()
        os.fsync(stream.fileno())
    if replace:
        os.replace(temporary, path)
    else:
        try:
            os.link(temporary, path)
        finally:
            temporary.unlink()


def drain_basis(text):
    try:
        return json.loads(text) if text.strip() else None
    except ValueError:
        return None


def sealed_receipt(directory, session):
    jsonl = directory / f"{session}.jsonl"
    receipt = load(str(jsonl) + ".integrity.json")
    if receipt.get("session") != session or receipt.get("ended_unix_ms") is None or receipt.get("invalid"):
        raise ValueError("previous session is not a valid sealed capture")
    return receipt


def pending(directory, session, reason, drain_text):
    if reason not in REASONS:
        raise ValueError("unknown chain reason")
    receipt = sealed_receipt(directory, session)
    path = directory / PENDING
    data = dict(version=1, reason=reason, previous_session=session,
                previous_ended_unix_ms=receipt["ended_unix_ms"],
                previous_container_id=receipt["container_id"],
                sealed_unix_ms=time.time_ns() // 1_000_000,
                drain_sealed=drain_basis(drain_text))
    if path.exists():
        # A retried seal of the same session is idempotent; a different one is a conflict.
        if load(path).get("previous_session") != session:
            raise ValueError("a different chain is already pending")
        return
    save_new(path, data)


def link(directory, session, drain_text):
    path = directory / PENDING
    data = load(path)
    previous = sealed_receipt(directory, data["previous_session"])
    current = load(str(directory / f"{session}.jsonl") + ".integrity.json")
    if (current.get("session") != session or current.get("invalid")
            or current.get("boot_id") != previous.get("boot_id")
            or current["started_unix_ms"] < previous["ended_unix_ms"]
            or previous["ended_unix_ms"] != data["previous_ended_unix_ms"]):
        raise ValueError("new session cannot continue the sealed one")
    record = dict(version=1, reason=data["reason"],
                  previous_session=data["previous_session"],
                  previous_ended_unix_ms=previous["ended_unix_ms"],
                  previous_container_id=previous["container_id"],
                  session=session, started_unix_ms=current["started_unix_ms"],
                  container_id=current["container_id"],
                  drain_basis=dict(sealed=data.get("drain_sealed"), resumed=drain_basis(drain_text)),
                  recorded_unix_ms=time.time_ns() // 1_000_000)
    target = directory / f"{session}.jsonl.chain.json"
    if target.exists():
        existing = load(target)
        if existing.get("previous_session") != record["previous_session"]:
            raise ValueError("a different chain record already exists")
    else:
        save_new(target, record)
    path.unlink()


def main(argv):
    action, directory = argv[1], Path(argv[2])
    if action == "pending":
        pending(directory, argv[3], argv[4], os.environ.get("THALA_CHAIN_DRAIN", ""))
    elif action == "link":
        link(directory, argv[3], os.environ.get("THALA_CHAIN_DRAIN", ""))
    else:
        raise ValueError("unknown action")


if __name__ == "__main__":
    try:
        main(sys.argv)
    except (OSError, ValueError, KeyError, IndexError) as error:
        print("capture chain unavailable: " + type(error).__name__, file=sys.stderr)
        sys.exit(1)
