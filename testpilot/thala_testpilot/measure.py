"""用新建的合成資料執行 CLI、領域範例和 snapshot 測試。"""

from __future__ import annotations

import hashlib
import json
import os
import shutil
import sqlite3
import tempfile
from collections import Counter
from contextlib import closing
from pathlib import Path

from .build import compile_probe, digest, executable, release
from .process import Run, Sample, check


def example(run: Run) -> Path:
    build = run.run(
        "cargo",
        "build",
        "--release",
        "--locked",
        "-p",
        "thala-daemon",
        "--example",
        "measure",
        "--message-format=json-render-diagnostics",
    )
    return executable(build, "measure")


def measure(run: Run, mode: str, *args: str) -> dict:
    tool = example(run)
    root = run.work / "fixture"
    if mode == "git":
        run.run("git", "init", "-q", root)
        with (root / "large").open("wb") as f:
            f.truncate(int(args[0]))
        run.run("git", "add", "large", cwd=root)
    elif mode == "doctor":
        run.run(tool, "prepare", root)
    else:
        check(mode in {"derive", "compare"}, "不支援的量測模式")
    sample = run.run(tool, mode, *([root] if root.exists() else []), cwd=run.work)
    with sample.stdout.open("rb") as f:
        lines = list(f)
    return {
        **sample.metrics(),
        "sha256": digest(sample.stdout),
        "lines": len(lines),
        "distinct": len(set(lines)),
    }


def verdicts(db: Path) -> tuple[int, str]:
    with closing(sqlite3.connect(db.as_uri() + "?mode=ro", uri=True)) as conn:
        check(
            conn.execute("PRAGMA quick_check").fetchall() == [("ok",)], "資料庫檢查失敗"
        )
        # recorded_unix 是執行當下時間。其餘欄位和順序都要相同。
        columns = [
            row[1]
            for row in conn.execute("PRAGMA table_info(egress_verdicts)")
            if row[1] != "recorded_unix"
        ]
        select = ",".join('"' + name.replace('"', '""') + '"' for name in columns)
        rows = conn.execute(
            f"SELECT {select} FROM egress_verdicts ORDER BY verdict_id"
        ).fetchall()
    content = json.dumps([columns, rows], separators=(",", ":")).encode()
    return len(rows), hashlib.sha256(content).hexdigest()


EGRESS_COMMANDS = {
    "dense": "prepare-dense",
    "evidence": "prepare",
    "frequent": "prepare-frequent",
}


def trial_expected() -> dict:
    from testpilot.api import load_cases_dir

    cases = {c["id"]: c for c in load_cases_dir(Path(__file__).with_name("cases"))}
    return {
        mode: cases[case]["pass_criteria"][0]["equals"]
        for mode, case in (
            ("dense", "measure-egress-dense"),
            ("evidence", "measure-egress-evidence"),
            ("frequent", "compare-egress-frequent"),
        )
    }


def egress(run: Run, mode: str) -> dict:
    binary = release(run, "thala")["thala"]
    root = run.work / "fixture"
    run.run(example(run), EGRESS_COMMANDS[mode], root)
    return trial(run, binary, root)


def trial(run: Run, binary: Path, root: Path, *, launcher=(), **options) -> dict:
    source = root / "input.json"
    sample = run.run(
        *launcher,
        binary,
        "--config",
        root / "config.json",
        "trial",
        "egress-verdict",
        cwd=root,
        stdin=source,
        **options,
    )
    count, sha = verdicts(root / "state/state.sqlite")
    return {
        **sample.metrics(),
        "input_sha256": digest(source),
        "stdout_sha256": digest(sample.stdout),
        "stderr_bytes": sample.stderr.stat().st_size,
        "verdicts": count,
        "verdict_sha256": sha,
    }


def create_snapshots(run: Run, tool: Path, db: Path, size: str) -> None:
    # 只把建立合成資料時的逐次同步寫入留在暫存檔案系統。關閉後先還原到
    # 工作目錄再計時，保持既有測試的副本、唯讀開啟與逐次重讀。
    ram = Path("/dev/shm")
    if (
        ram.is_dir()
        and os.access(ram, os.W_OK)
        and shutil.disk_usage(ram).free >= 128 * 1024 * 1024
    ):
        with tempfile.TemporaryDirectory(dir=ram, prefix="thala-tp-") as d:
            source = Path(d) / db.name
            run.run(tool, "init", source, size)
            wal = Path(str(source) + "-wal")
            check(
                not wal.exists() or not wal.stat().st_size, "合成資料仍有未寫回的觀測"
            )
            shutil.copyfile(source, db)
    else:
        run.run(tool, "init", db, size)


def snapshot(run: Run, mode: str, size: str, count: str) -> dict:
    tool = compile_probe(run, "snapshots", symbols=mode == "samples")
    db = run.work / "snapshot.sqlite"
    if mode == "open":
        return run.run(tool, "open", db, count).metrics()
    create_snapshots(run, tool, db, size)
    with closing(sqlite3.connect(db.as_uri() + "?mode=ro", uri=True)) as conn:
        rows = dict(conn.execute("SELECT kind, count(*) FROM snapshots GROUP BY kind"))
    if mode == "samples":
        return {**rows, **sample_facts(run, tool, db, count)}
    if mode == "facts":
        sample = run.run(tool, "tick", db, count)
        with sample.stdout.open("rb") as f:
            checks = sum(1 for _ in f)
        return {
            **sample.metrics(),
            **rows,
            "checks": checks,
            "sha256": digest(sample.stdout),
        }
    check(mode == "tick", "未知的 snapshot 量測")
    return {**rows, **tick(run, tick_tool(run), db, count)}


def cpu_symbols(lines) -> Counter:
    symbols = Counter()
    for line in lines:
        check("PERF_RECORD_LOST" not in line, "取樣期間遺失 CPU 事件")
        event = line.strip()
        if not event or event.startswith("#"):
            continue
        address, *name = event.split(maxsplit=1)
        check(
            all(c in "0123456789abcdefABCDEF" for c in address), "CPU 樣本位址格式錯誤"
        )
        symbols[name[0] if name else "[unknown]"] += 1
    check(symbols, "未收到 CPU 樣本")
    return symbols


def sample_cpu(
    run: Run, *command, comm: str | None = None, **options
) -> tuple[Sample, Counter]:
    trace = run.work / "cpu.data"
    sample = run.run(
        "perf",
        "record",
        "-q",
        "-B",
        "-N",
        "-e",
        "cpu-clock:u",
        "-F",
        "1999",
        "-o",
        trace,
        "--",
        *command,
        **options,
    )
    selected = ("--comms", comm) if comm else ()
    events = run.run(
        "perf",
        "script",
        "--show-lost-events",
        *selected,
        "-F",
        "ip,sym",
        "-i",
        trace,
    )
    with events.stdout.open(errors="replace") as lines:
        symbols = cpu_symbols(lines)
    trace.unlink()
    return sample, symbols


def save_cpu_symbols(run: Run, symbols: Counter) -> int:
    check(any("sqlite3" in name for name in symbols), "找不到 SQLite 的 CPU 樣本")
    (run.out / "symbols.json").write_text(
        json.dumps(symbols.most_common(), indent=2) + "\n"
    )
    return symbols.total()


def sample_facts(run: Run, tool: Path, db: Path, count: str) -> dict:
    # 每輪新開一條連線，僅對候選版讀取程序取樣。保留符號的建置不列入正式計時。
    symbols = Counter()
    outputs = set()
    checks = 0
    for _ in range(5):
        sample, observed = sample_cpu(run, tool, "tick", db, count)
        outputs.add(digest(sample.stdout))
        checks += len(sample.text().splitlines())
        symbols.update(observed)
    check(len(outputs) == 1, "重複載入的 snapshot 結果不同")
    return {
        "checks": checks,
        "sha256": outputs.pop(),
        "samples": save_cpu_symbols(run, symbols),
    }


def tick_tool(run: Run) -> Path:
    target = "prod_snapshot_tick_bench"
    build = run.run(
        "cargo",
        "test",
        "--release",
        "--locked",
        "-p",
        "thala-store",
        "--test",
        target,
        "--no-run",
        "--message-format=json-render-diagnostics",
    )
    return executable(build, target)


def tick(run: Run, binary: Path, db: Path, count: str, **options) -> dict:
    sample = run.run(
        binary,
        "--ignored",
        "--nocapture",
        cwd=run.work,
        env={
            "THALA_PROD_SNAPSHOT_DB": str(db),
            "THALA_PROD_SNAPSHOT_COPY": str(run.work / "copy.sqlite"),
            "THALA_PROD_TICK_REPLAY_COUNT": count,
            "THALA_PROD_TICK_NOW": "1700000000",
        },
        **options,
    )
    lines = [s for s in sample.text().splitlines() if '"total_ms"' in s]
    check(len(lines) == 1, "tick 未輸出唯一的計時結果")
    tick = json.loads(lines[0][lines[0].index("{") :])
    return {
        **sample.metrics(),
        "replays": tick["replays"],
        "open_claims": tick["open_claims"],
        "tick_ms": tick["total_ms"],
    }
