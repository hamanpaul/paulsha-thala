#!/usr/bin/env python3
"""Private host capture receipts; failures are sticky across stop/restart."""
import json
import os
import stat
import sys
import time


BLOCK_BYTES = 32 * 1024


def process_start(pid):
    from pathlib import Path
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
    import hashlib
    digest = hashlib.sha256()
    with open(path, 'rb') as stream:
        for block in iter(lambda: stream.read(BLOCK_BYTES), b''):
            digest.update(block)
    return digest.hexdigest()


def event_blocks(stream, newline=b'\n'):
    # 在 LF 處切批，保留原始位元組和完整 UTF-8。其餘分行符號仍由 splitlines 辨認。
    while True:
        block = stream.read(BLOCK_BYTES)
        if not block:
            break
        if not block.endswith(newline):
            block += stream.readline()
        yield block


def request_events(path, name, output):
    try:
        stream = path.open()
    except FileNotFoundError:
        return
    # 原本依序讀完整份文字、解析所有 JSON，最後才核對 session。保留這個錯誤順序。
    first = True
    mismatch = False
    malformed = None
    with stream:
        try:
            for block in event_blocks(stream, '\n'):
                if malformed is not None:
                    continue
                try:
                    events = [json.loads(line) for line in block.splitlines() if line.strip()]
                except ValueError as error:
                    malformed = error.with_traceback(None)
                    continue
                if not events or mismatch:
                    continue
                mismatch = any(not isinstance(event, dict) or event.get('session') != name
                               for event in events)
                if output and not mismatch:
                    if not first:
                        output.write(', ')
                    output.write(json.dumps(events)[1:-1])
                    first = False
        except UnicodeDecodeError:
            # 分段解碼只有區塊內的位置。錯誤路徑以同一個檔案取得完整偏移。
            stream.seek(0)
            stream.read()
            raise
    if malformed is not None:
        raise malformed
    if mismatch:
        raise ValueError('session mismatch')


def verdict_request(directory, complete, names, output):
    if not names:
        raise ValueError('no capture session')
    from pathlib import Path
    import shutil
    import tempfile
    # 沿用從舊到新的讀取順序，但請求先列本次資料。只暫存較早的 session。
    with tempfile.SpooledTemporaryFile(max_size=BLOCK_BYTES, mode='w+', encoding='ascii') as previous:
        for name in reversed(names):
            if name == '!':
                continue
            path = directory / f'{name}.jsonl'
            if not complete:
                request_events(path, name, None)
                continue
            part = output if name == names[0] else previous
            if part is previous and previous.tell():
                previous.write(', ')
            part.write('{"session": ' + json.dumps(name) + ', "events": [')
            request_events(path, name, part)
            receipt = json.loads(Path(f'{path}.integrity.json').read_text())
            part.write('], "integrity": ' + json.dumps(receipt))
            link = Path(f'{path}.chain.json')
            if link.is_file():
                part.write(', "link": ' + json.dumps(json.loads(link.read_text())))
            if part is previous:
                previous.write('}')
        if not complete:
            # 即使不送出部分證據，也必須讀完並驗證所有事件。
            print(json.dumps(dict(session=names[0], events=[], integrity=None)), file=output)
            return
        if previous.tell():
            output.write(', "previous": [')
            previous.seek(0)
            shutil.copyfileobj(previous, output, BLOCK_BYTES)
            output.write(']')
        output.write('}\n')


def scan_events(path, data, invalid):
    import hashlib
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


def source_mode(path):
    # 驗證收據時省去載入 pathlib。沿用 Path.is_file 與 exists 的錯誤判定，
    # 僅查詢一次，避免重試時掩蓋權限或 I/O 錯誤。
    try:
        return os.stat(path).st_mode
    except (FileNotFoundError, ValueError):
        return None
    except OSError as error:
        import errno
        if sys.version_info < (3, 14) and error.errno not in (errno.ENOTDIR, errno.EBADF, errno.ELOOP):
            raise
        return None


def receipt(action, jsonl, identity, pids=()):
    if action == "verify":
        with open(f"{jsonl}.integrity.json") as stream:
            data = json.load(stream)
        if data["ended_unix_ms"] is None or data["invalid"]:
            return False
        if data.get("events_sha256") != file_sha256(jsonl):
            return False
        for source in ("conntrack", "docker0"):
            stderr = f"{jsonl}.{source}.stderr"
            if not stat.S_ISREG(source_mode(stderr) or 0) or os.stat(stderr).st_size:
                return False
            if source_mode(stderr + ".pending") is not None:
                return False
        return True

    from pathlib import Path
    jsonl = Path(jsonl)
    path = Path(f"{jsonl}.integrity.json")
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
    if sys.argv[1:2] == ['request']:
        from pathlib import Path
        try:
            verdict_request(Path(sys.argv[2]), sys.argv[3] == 'true', sys.argv[4:], sys.stdout)
            sys.stdout.flush()
        except (OSError, ValueError) as error:
            print('host egress evidence unreadable: ' + str(error), file=sys.stderr)
            sys.exit(4)
        sys.exit(0)
    try:
        ok = receipt(sys.argv[1], sys.argv[2], sys.argv[3:5], sys.argv[5:])
    except (OSError, ValueError, KeyError, IndexError) as error:
        print("capture integrity unavailable: " + type(error).__name__, file=sys.stderr)
        sys.exit(1)
    sys.exit(0 if ok else 1)
