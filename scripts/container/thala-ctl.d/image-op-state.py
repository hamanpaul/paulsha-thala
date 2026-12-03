#!/usr/bin/env python3
"""R101-F15d host operation record for upgrade-image / rollback-image (audit/image-op-pending.json).

Written atomically (0600) before the container is replaced and removed only when the whole operation
succeeded. A resumed rollback is accepted only when this record matches the leftovers exactly, and a Drain
is released only when this record says the operation opened it and the same gate is still open.
"""
import json
import os
from pathlib import Path
import sys

FIELDS = ("operation", "target_image", "old_container_id", "new_container_id", "owned_drain",
          "drain_opened_seq", "capture_at_start", "previous_session", "new_session")


def load(path):
    return json.loads(Path(path).read_text())


def save(path, data):
    path = Path(path)
    path.parent.mkdir(parents=True, exist_ok=True)
    temporary = path.with_name(path.name + ".new")
    fd = os.open(temporary, os.O_WRONLY | os.O_CREAT | os.O_TRUNC, 0o600)
    with os.fdopen(fd, "w") as stream:
        json.dump(data, stream, sort_keys=True)
        stream.flush()
        os.fsync(stream.fileno())
    os.replace(temporary, path)


def state_session(egress):
    state = Path(egress) / ".state"
    if not state.is_file():
        return None
    for line in state.read_text().splitlines():
        if line.startswith("session="):
            return line.split("=", 1)[1] or None
    return None


def capture_context(egress):
    """(capture present, session the chain continues from)."""
    pending = Path(egress) / ".chain-pending.json"
    if pending.is_file():
        return True, load(pending).get("previous_session")
    active = state_session(egress)
    return (active is not None), active


def begin(path, operation, image, old_id, owned, seq, egress):
    owned = owned == "true"
    seq = int(seq) if seq else None
    try:
        previous = load(path)
    except (OSError, ValueError):
        previous = {}
    if (not owned and seq is not None and previous.get("owned_drain") is True
            and previous.get("drain_opened_seq") == seq):
        owned = True  # the same Drain an interrupted earlier operation had opened
    present, session = capture_context(egress)
    save(path, dict(version=1, operation=operation, target_image=image, old_container_id=old_id,
                    new_container_id=None, owned_drain=owned, drain_opened_seq=seq,
                    capture_at_start=present, previous_session=session, new_session=None))


def link_previous(egress, session):
    try:
        return load(Path(egress) / f"{session}.jsonl.chain.json").get("previous_session")
    except (OSError, ValueError):
        return None


def verify_capture(record, egress):
    """Chain completed and bound to this operation's sessions (independent of any freeze)."""
    if not record.get("capture_at_start"):
        return True
    if (Path(egress) / ".chain-pending.json").exists():
        return False
    session = state_session(egress)
    if session is None or link_previous(egress, session) != record.get("previous_session"):
        return False
    return record.get("new_session") in (None, session)


def match_resume(record, operation, image, preserved_id, running_id, egress):
    if (record.get("version") != 1 or record.get("operation") != operation
            or record.get("target_image") != image
            or not preserved_id or preserved_id != record.get("old_container_id")):
        return False
    # The new container's id must have been recorded right after `up`; a missing id is never "any container
    # with this image" (it could be a different container that replaced the real one): manual recovery.
    recorded_new = record.get("new_container_id")
    if not recorded_new or recorded_new != running_id:
        return False
    if not running_id or running_id == record.get("old_container_id"):
        return False
    if not record.get("capture_at_start"):
        return False  # resume exists for capture chains only; other leftovers keep the manual path
    pending = Path(egress) / ".chain-pending.json"
    if pending.is_file():
        return load(pending).get("previous_session") == record.get("previous_session")
    return verify_capture(record, egress)


def main(argv):
    action, path = argv[1], argv[2]
    if action == "begin":
        begin(path, *argv[3:9])
    elif action == "set":
        record = load(path)
        if argv[3] not in FIELDS:
            raise ValueError("unknown field")
        record[argv[3]] = argv[4]
        save(path, record)
    elif action == "get":
        value = load(path).get(argv[3])
        print("" if value is None else json.dumps(value) if isinstance(value, bool) else value)
    elif action == "match-resume":
        return 0 if match_resume(load(path), *argv[3:9]) else 1
    elif action == "bind-check":
        # argv[3]: id of the running container, argv[4]: egress dir. The record must belong to the container
        # and the chained capture session that exist right now.
        record = load(path)
        recorded = record.get("new_container_id")
        ok = bool(recorded) and recorded == argv[3] and verify_capture(record, argv[4])
        return 0 if ok else 1
    elif action == "verify-capture":
        return 0 if verify_capture(load(path), argv[3]) else 1
    elif action == "drain-matches":
        # argv[3]: drain status JSON text. Owned AND the very same gate still open.
        record = load(path)
        text = argv[3]
        status = json.loads(text[text.index("{"):])
        seq = record.get("drain_opened_seq")
        ok = (record.get("owned_drain") is True and seq is not None
              and any(g.get("reason") == "drain" and g.get("closed_seq") is None
                      and g.get("opened_seq") == seq for g in status.get("gates", [])))
        return 0 if ok else 1
    else:
        raise ValueError("unknown action")
    return 0


if __name__ == "__main__":
    try:
        sys.exit(main(sys.argv))
    except (OSError, ValueError, KeyError, IndexError, TypeError) as error:
        print("image op state unavailable: " + type(error).__name__, file=sys.stderr)
        sys.exit(2)
