"""記錄 Linux 的 JPV8 寫入鎖及同步要求。追蹤期間仍用原測試門檻。"""

from __future__ import annotations

import json
import re
import tempfile

from .build import executable
from .inventory import RESULT, inventory
from .process import Run, check

# SQLite WAL 的第一個鎖位元組是寫入鎖。只配對同一執行緒、同一檔案的成功上鎖與解鎖。
LOCK = re.compile(
    r"(\d+)\.(\d{6}) fcntl(?:64)?\((\d+<.+/state\.db-shm>), F_SETLK(?:64)?, "
    r"\{l_type=(F_WRLCK|F_UNLCK), l_whence=SEEK_SET, l_start=120, l_len=1\}\) += (0|-1 EAGAIN)"
)
SYNC = re.compile(r"f(?:data)?sync\(\d+<.+/state\.db-wal>\) += 0 <(\d+)\.(\d{6})>$")

SLEEP = re.compile(
    r"(?:clock_)?nanosleep\(.*?\{tv_sec=0, tv_nsec=(\d+)\}.*?\) += 0 <(\d+)\.(\d{6})>$"
)


def io_times(lines):
    held = {}
    writes = []
    syncs = []
    sleeps = []
    busy = 0
    for line in lines:
        if match := SYNC.search(line):
            syncs.append(int(match[1]) * 1_000_000 + int(match[2]))
        elif match := SLEEP.search(line):
            # 這些是執行緒要求的短暫等待。不能把它們一律歸因於 SQLite。
            if 1_000_000 <= int(match[1]) <= 100_000_000:
                sleeps.append(
                    [int(match[1]), int(match[2]) * 1_000_000 + int(match[3])]
                )
        elif match := LOCK.match(line):
            seconds, micros, key, operation, result = match.groups()
            now = int(seconds) * 1_000_000 + int(micros)
            if result != "0":
                busy += int(operation == "F_WRLCK")
            elif operation == "F_WRLCK":
                held[key] = now
            elif (start := held.pop(key, None)) is not None and now >= start:
                writes.append(now - start)
    return {"busy": busy, "sync_us": syncs, "write_us": writes, "sleeps_ns_us": sleeps}


def jpv8_io(run: Run) -> dict:
    build = run.run(
        "cargo",
        "test",
        "--locked",
        "-p",
        "thala-daemon",
        "--features",
        "test-support",
        "--lib",
        "--no-run",
        "--message-format=json-render-diagnostics",
    )
    result = run.run(
        "strace",
        "--seccomp-bpf",
        "-ff",
        "-qq",
        "-T",
        "-ttt",
        "-y",
        "-e",
        "trace=fcntl,fdatasync,fsync,clock_nanosleep,nanosleep",
        "-o",
        run.work / "io",
        executable(build, "thala_daemon"),
        "jpv8",
        cwd=run.root / "crates/thala-daemon",
        merge=True,
        require_success=False,
    )
    stats = []
    for file in sorted(run.work.glob("io.*")):
        with file.open(errors="replace") as lines:
            data = io_times(lines)
        if data["write_us"] or data["sync_us"] or data["busy"]:
            stats.append({"tid": file.suffix[1:], **data})
    # 即使原測試失敗也留下數據，方便分辨鎖競爭與落盤尖峰。
    (run.out / "io.json").write_text(json.dumps(stats, indent=2) + "\n")
    reports = RESULT.findall(result.text())
    check(bool(reports), "JPV8 未回報測試結果")
    _, passed, failed, ignored, _, _ = reports[-1]
    return dict(
        result.metrics(),
        passed=int(passed),
        failed=int(failed),
        ignored=int(ignored),
        writes=sum(len(r["write_us"]) for r in stats),
        syncs=sum(len(r["sync_us"]) for r in stats),
        busy=sum(r["busy"] for r in stats),
    )


def tmpfs(run: Run, what: str) -> dict:
    check(what in {"jpv8", "workspace"}, "未定義的暫存目錄測試")
    fs = (
        run.run("findmnt", "-n", "-T", "/dev/shm", "-o", "FSTYPE,OPTIONS")
        .text()
        .split()
    )
    check(
        len(fs) == 2 and fs[0] == "tmpfs" and "noexec" not in fs[1].split(","),
        "/dev/shm 需要可執行的 tmpfs",
    )
    with tempfile.TemporaryDirectory(dir="/dev/shm", prefix="thala-tp-") as tmp:
        original = run.env["TMPDIR"]
        try:
            run.env["TMPDIR"] = tmp
            results = jpv8_io(run) if what == "jpv8" else inventory(run)[1]
            return {**results, "tmpfs": True}
        finally:
            run.env["TMPDIR"] = original
