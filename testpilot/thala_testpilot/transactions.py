"""以相同的 snapshot 比對交易可見範圍、讀取授權及回復後的資料。"""

from __future__ import annotations

import hashlib
import json
import shutil
import sqlite3
import tempfile
from contextlib import closing
from pathlib import Path

from .build import compile_probe, digest
from .compare import baseline
from .measure import create_snapshots
from .process import Run, check
from .timings import record


def authorizer(run: Run) -> dict:
    before, rev = baseline(run)
    expected = [
        f"{writable} {table} {mode} true true"
        for writable in ("false", "true")
        for table in ("snapshots", "isolated_snapshots")
        for mode in (
            "plain",
            "flush",
            "uncached",
            "deferred",
            "rollback",
            "ignored-pragma",
        )
    ]
    for ctx in (before, run):
        tool = compile_probe(ctx, "authorizer")
        result = ctx.run(tool, ctx.work / "access.db")
        check(result.text().splitlines() == expected, "讀取權限撤銷或恢復結果不符")
    return {"baseline": rev, "checks": len(expected), "sha256": digest(result.stdout)}


def schema(db: Path, mode: str, count: int) -> str:
    with closing(sqlite3.connect(db.as_uri() + "?mode=ro", uri=True)) as conn:
        check(
            conn.execute("PRAGMA quick_check").fetchall() == [("ok",)],
            "交易後資料庫檢查失敗",
        )
        items = conn.execute("SELECT * FROM sqlite_master ORDER BY rowid").fetchall()
        if mode in ("self", "cross"):
            check(
                conn.execute("SELECT count(*) FROM perf").fetchone() == (count,),
                "交易寫入筆數不符",
            )
        return hashlib.sha256(json.dumps(items).encode()).hexdigest()


TRANSACTIONS = (
    ("checked", 25, 9),
    ("ro", 25, 7),
    ("empty-write", 8, 5),
    ("self", 5, 5),
    ("cross", 5, 5),
    ("deferred", 5, 5),
    ("immediate", 5, 5),
)


def transactions(run: Run) -> dict:
    before, rev = baseline(run)
    source = run.work / "entry.db"
    create_snapshots(run, compile_probe(run, "snapshots"), source, "30000")
    variants = [
        (label, ctx, compile_probe(ctx, "transactions"))
        for label, ctx in (("baseline", before), ("candidate", run))
    ]
    rows = []
    for mode, count, rounds in TRANSACTIONS:
        expected = None
        for trial in range(rounds):
            for label, ctx, tool in variants[::-1] if trial % 2 else variants:
                with tempfile.TemporaryDirectory(dir=run.work) as d:
                    db = Path(d) / "copy.db"
                    shutil.copyfile(source, db)
                    sample = ctx.run(tool, db, str(count), mode)
                    first, ns, n, h, q = map(int, sample.text().split())
                    check(
                        (n, h, q) == (count, 1, 1) and min(first, ns) > 0,
                        "重讀次數或 snapshot 筆數不符",
                    )
                    current = schema(db, mode, count)
                    if expected is None:
                        expected = current
                    check(current == expected, "同組交易的資料庫結構不同")
                    rows.append(
                        {
                            "workload": mode,
                            "version": label,
                            "round": trial + 1,
                            "iterations": n,
                            "first_ns": first,
                            "ns": ns,
                            "schema": current,
                            **sample.metrics(),
                        }
                    )
    return {"baseline": rev, **record(run, rows)}


def ledger_store(run: Run) -> dict:
    before, rev = baseline(run)
    variants = [
        (label, ctx, compile_probe(ctx, "ledger_store"))
        for label, ctx in (("baseline", before), ("candidate", run))
    ]
    errors = ("negative", "type", "broken", "invalid", "utf8key")
    modes = (
        "ok",
        *errors,
        "duplicate",
        "low",
        "forward",
        "wrong",
        "released",
        "trigger",
        "missing",
    )
    checks = 0
    rows = []
    inputs = [(29, mode, 1) for mode in modes] + [
        (size, "ok", 4 if size == 1_200_000 else 6)
        for size in (4, 1500, 120_000, 1_200_000)
    ]
    for size, mode, rounds in inputs:
        with tempfile.TemporaryDirectory(dir=run.work) as d:
            source = Path(d) / "ledger.db"
            run.run(variants[1][2], source, "new", str(size), mode)
            for action in ("all", "supersede", "launch"):
                expected = None
                for trial in range(rounds):
                    for label, ctx, tool in variants[::-1] if trial % 2 else variants:
                        with tempfile.TemporaryDirectory(dir=d) as base:
                            db = Path(base) / "ledger.db"
                            shutil.copyfile(source, db)
                            sample = ctx.run(tool, db, action)
                            wal = Path(str(db) + "-wal")
                            check(
                                not wal.exists() or not wal.stat().st_size,
                                "關閉連線後仍有未寫回的帳本資料",
                            )
                        data = sample.stdout.read_bytes()
                        if expected is None:
                            expected = data
                        check(
                            len(data.splitlines()) == 3 and data == expected,
                            f"帳本重播有差異 {action} {mode} {size}",
                        )
                        if mode == "ok":
                            check(data.startswith(b"Ok("), "合法帳本重播失敗")
                        if mode in errors or (
                            mode == "trigger" and action == "supersede"
                        ):
                            check(data.startswith(b"Err("), "異常帳本未被拒絕")
                        if rounds > 1:
                            rows.append(
                                {
                                    "workload": f"{action}-{size}",
                                    "round": trial + 1,
                                    "version": label,
                                    "ns": sample.elapsed_ns,
                                    "sha256": digest(sample.stdout),
                                    **sample.metrics(),
                                }
                            )
                if rounds == 1:
                    checks += 1
    return {"baseline": rev, "checks": checks, **record(run, rows)}
