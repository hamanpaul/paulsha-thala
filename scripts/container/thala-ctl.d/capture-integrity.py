#!/usr/bin/env python3
"""Private host capture receipts; failures are sticky across stop/restart."""
import hashlib
import json
import os
from pathlib import Path
import sys
import time


BLOCK_BYTES = 32 * 1024


def process_start(pid):
    return Path(f"/proc/{int(pid)}/stat").read_text().rsplit(") ", 1)[1].split()[19]


def save(path, receipt):
    temporary = path.with_suffix(path.suffix + ".new")
    with temporary.open("w") as stream:
        os.chmod(temporary, 0o600)
        json.dump(receipt, stream, sort_keys=True)
        stream.flush()
        os.fsync(stream.fileno())
    os.replace(temporary, path)


def file_sha256(path):
    digest = hashlib.sha256()
    with path.open('rb') as stream:
        for block in iter(lambda: stream.read(BLOCK_BYTES), b''):
            digest.update(block)
    return digest.hexdigest()


def event_blocks(stream):
    # 在 LF 處切批，保留原始位元組和完整 UTF-8。其餘分行符號仍由 splitlines 辨認。
    for block in iter(lambda: stream.read(BLOCK_BYTES), b''):
        if not block.endswith(b'\n'):
            block += stream.readline()
        yield block


def scan_events(path, data, invalid):
    raw = hashlib.sha256() if data.get('ended_unix_ms') is not None else None
    canonical = hashlib.sha256(b'[')
    have_events = malformed = mismatch = False
    session_error = encoding_error = None
    with path.open('rb') as stream:
        for block in event_blocks(stream):
            if raw is not None:
                raw.update(block)
            if malformed:
                continue
            try:
                events = [json.loads(line) for line in block.decode().splitlines() if line.strip()]
            except ValueError:
                malformed = True
                continue
            if not events:
                continue
            # 原本先解析全部事件，再依次檢查 session、編碼陣列。後面一筆解析
            # 失敗時，前面批次的 session、編碼錯誤和已累積的摘要都必須捨棄。
            if not mismatch and session_error is None:
                try:
                    mismatch = any(event.get('session') != data['session'] for event in events)
                except (AttributeError, KeyError) as error:
                    session_error = error.with_traceback(None)
            if encoding_error is None:
                try:
                    encoded = json.dumps(events, sort_keys=True, ensure_ascii=False,
                                         separators=(',', ':')).encode()
                except (ValueError, RecursionError) as error:
                    encoding_error = error.with_traceback(None)
                    continue
                if have_events:
                    canonical.update(b',')
                canonical.update(memoryview(encoded)[1:-1])
                have_events = True
                del encoded
            del events
    if raw is not None and data.get('events_sha256') != raw.hexdigest():
        invalid('sealed capture changed')
    if malformed:
        invalid('capture event parse failed')
        return hashlib.sha256(b'[]').hexdigest()
    if session_error is not None:
        raise session_error
    if mismatch:
        invalid('event session mismatch')
    if encoding_error is not None:
        raise encoding_error
    canonical.update(b']')
    return canonical.hexdigest()


def receipt(action, jsonl, identity, pids=()):
    path = Path(str(jsonl) + ".integrity.json")
    if action == "verify":
        data = json.loads(path.read_text())
        if data["ended_unix_ms"] is None or data["invalid"]:
            return False
        if data.get("events_sha256") != file_sha256(jsonl):
            return False
        return all(Path(str(jsonl) + f".{source}.stderr").is_file()
                   and not Path(str(jsonl) + f".{source}.stderr").stat().st_size
                   and not Path(str(jsonl) + f".{source}.stderr.pending").exists()
                   for source in ("conntrack", "docker0"))
    boot = Path("/proc/sys/kernel/random/boot_id").read_text().strip()
    now = time.time_ns() // 1_000_000
    pending = False
    if action == "start":
        if path.exists():
            raise ValueError("capture receipt already exists")
        data = dict(version=1, session=jsonl.stem, boot_id=boot,
                    container_id=identity[0], container_ip=identity[1],
                    processes=[[int(pid), process_start(pid)] for pid in pids],
                    started_unix_ms=now, checked_unix_ms=now,
                    ended_unix_ms=None, invalid=[])
        if not data["processes"] or not all(identity) or "unavailable" in identity:
            raise ValueError("missing capture identity")
    else:
        data = json.loads(path.read_text())
        def invalid(reason):
            if reason not in data["invalid"]:
                data["invalid"].append(reason)
        if data["boot_id"] != boot or [data["container_id"], data["container_ip"]] != list(identity):
            invalid("capture identity changed")
        if data["ended_unix_ms"] is None and action != "seal":
            for pid, start in data["processes"]:
                try:
                    if process_start(pid) != start:
                        invalid("capture process identity changed")
                except (OSError, ValueError):
                    invalid("capture process missing")
        for source in ("conntrack", "docker0"):
            stderr = Path(str(jsonl) + f".{source}.stderr")
            if not stderr.is_file() or stderr.stat().st_size:
                invalid("capture source incomplete: " + source)
            if Path(str(stderr) + ".pending").exists():
                pending = True
                if action == "seal":
                    invalid("unterminated capture stderr: " + source)
        data["events_digest"] = scan_events(jsonl, data, invalid)
        if action != "seal" and not data["invalid"] and not pending and data["ended_unix_ms"] is None:
            data["checked_unix_ms"] = now
        if action == "seal" and data["ended_unix_ms"] is None:
            # A seal cannot extend coverage past the last live, valid observation.
            for source in ("conntrack", "docker0"):
                drained = Path(str(jsonl) + f".{source}.drained")
                if not drained.is_file() or drained.read_text() != "complete\n":
                    invalid("capture drain unproven: " + source)
            data["ended_unix_ms"] = data["checked_unix_ms"]
            data["events_sha256"] = file_sha256(jsonl)
    save(path, data)
    return not data["invalid"] and not pending


if __name__ == "__main__":
    try:
        ok = receipt(sys.argv[1], Path(sys.argv[2]), sys.argv[3:5], sys.argv[5:])
    except (OSError, ValueError, KeyError, IndexError) as error:
        print("capture integrity unavailable: " + type(error).__name__, file=sys.stderr)
        sys.exit(1)
    sys.exit(0 if ok else 1)
