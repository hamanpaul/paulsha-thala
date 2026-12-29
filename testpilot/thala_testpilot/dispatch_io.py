"""記錄 Linux 的 JPV8 寫入鎖及同步要求。追蹤期間仍用原測試門檻。"""

from __future__ import annotations

import json
import math
import re
import tempfile
from statistics import median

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


def dispatch_batches(output: str) -> list:
    lines = re.findall(r"jpv8_timings=([^\r\n]+)", output)
    check(len(lines) == 1, "JPV8 必須有一份交錯派工紀錄")
    records = json.loads(lines[0])
    check(isinstance(records, list) and 1 <= len(records) <= 3, "JPV8 批次數無效")
    for number, (baseline, loaded, a, b, rate, passed) in enumerate(records, 1):
        for samples, p99 in [(baseline, a), (loaded, b)]:
            check(len(samples) == 120, "JPV8 取樣數不符")
            for ns, rows in samples:
                check(
                    type(ns) is int
                    and len(rows) == 2
                    and all(
                        len(row) == 4 and all(type(n) is int and n >= 0 for n in row)
                        for row in rows
                    )
                    and ns >= sum(sum(row[:3]) for row in rows),
                    "JPV8 派工交易的計數或時間不符",
                )
            check(
                type(p99) is int and dispatch_costs(samples)["p99_ns"] == p99,
                "JPV8 p99 與樣本不符",
            )
        check(
            type(rate) in (float, int)
            and math.isfinite(rate)
            and rate >= 0
            and passed is (rate >= 50 and b - a <= max(a // 10, 20_000_000)),
            "JPV8 派工速率或延遲判定不符",
        )
        check(not passed or number == len(records), "JPV8 成功後不得另取樣")
    return records


def dispatch_costs(samples: list) -> dict:
    # 同一筆 p99 樣本的兩筆交易才能和它的派工延遲對照。相同耗時按取樣順序。
    ns, rows = sorted(samples, key=lambda item: item[0])[118]
    return {
        "p99_ns": ns,
        "transactions": rows,
        "median_lock_ns": [
            median(row[1][index][0] for row in samples) for index in range(2)
        ],
    }


def jpv8_phases(run: Run) -> dict:
    result = run.run(
        "cargo",
        "test",
        "--locked",
        "-p",
        "thala-daemon",
        "--features",
        "test-support",
        "--lib",
        "--",
        "--show-output",
        "--exact",
        "core_loop::m5_wp14_tests::m5_jpv8_provider_unavailable_records_missing_never_blocks_dispatch",
        env={"THALA_TEST_JPV8_TIMINGS": "1"},
        merge=True,
        require_success=False,
    )
    output = result.text()
    rows = dispatch_batches(output)
    (run.out / "dispatch.json").write_text(json.dumps(rows) + "\n")
    summaries = RESULT.findall(output)
    check(bool(summaries), "JPV8 缺少測試摘要")
    _, passed, failed, ignored, _, _ = summaries[-1]
    return dict(
        result.metrics(),
        passed=int(passed),
        failed=int(failed),
        ignored=int(ignored),
        batches=len(rows),
        samples=240 * len(rows),
        met=rows[-1][-1],
        costs=[
            {"baseline": dispatch_costs(row[0]), "worker": dispatch_costs(row[1])}
            for row in rows
        ],
        writes_per_second=[r[4] for r in rows],
    )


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
