"""依固定的 Linux CPU 比對兩個版本的輸出與內部計時。"""

from __future__ import annotations

import os
import sqlite3
from contextlib import closing

from .build import PROBES, compile_probe, digest
from .compare import baseline
from .process import Run, check
from .timings import build_pair, record


def gate_paths(run: Run) -> dict:
    before, rev = baseline(run)
    tools = build_pair(
        run, before, "gate_paths", support=(PROBES / "cpu.rs").read_text()
    )
    a, b = (ctx.run(tool).stdout for _, ctx, tool in tools)
    cases = 3 * 1024 * 1025
    paths = sum(4**n for n in range(10))
    check(
        a.stat().st_size == cases + paths and a.read_bytes() == b.read_bytes(),
        "gate 變更或路徑驗證結果不同",
    )
    args = [
        (1, 1, 80000),
        (4, 16, 18000),
        (16, 8192, 32),
        (8192, 16, 32),
        (1024, 1024, 8),
    ]
    cpu = str(min(os.sched_getaffinity(0)))
    rows = []
    for count, files, miss_loops in args:
        for mode, loops in (("miss", miss_loops), ("hit", 200000)):
            for trial in range(8):
                for label, ctx, tool in tools[::-1] if trial % 2 else tools:
                    sample = ctx.run(
                        "taskset",
                        "-c",
                        cpu,
                        tool,
                        str(count),
                        str(files),
                        str(loops),
                        mode,
                    )
                    rows.append(
                        {
                            "workload": f"{mode}-{count}-{files}",
                            "round": trial + 1,
                            "version": label,
                            "ns": int(sample.text()),
                            "clock": "thread_cpu",
                            "iterations": loops,
                            **sample.metrics(),
                        }
                    )
    return {
        "baseline": rev,
        "cpu": int(cpu),
        "sha256": digest(a),
        "cases": cases,
        "paths": paths,
        **record(run, rows),
    }


def acceptances(run: Run) -> dict:
    before, rev = baseline(run)
    original = """
    fn visit(
        db:&Connection,claim:&ClaimId,
        f:&mut dyn FnMut(thala_domain::job::JobRef,thala_domain::ids::Seq,bool,Option<&str>)
    )->Result<(),thala_store::connection::StoreError> {
        for (job,seq,applied,mismatch) in facts::load_job_result_acceptances(db,claim)? {
            f(job,seq,applied,mismatch.as_deref());
        }
        Ok(())
    }
    """
    tools = [
        ("baseline", before, compile_probe(before, "acceptances", support=original)),
        (
            "candidate",
            run,
            compile_probe(
                run,
                "acceptances",
                support="use facts::visit_job_result_acceptances as visit;",
            ),
        ),
    ]
    a, b = (ctx.run(tool).stdout for _, ctx, tool in tools)
    reference = a.read_bytes()
    checks = reference.splitlines()
    errors = sum(line.startswith(b"Err(") for line in checks)
    check(
        reference == b.read_bytes() and 0 < errors < len(checks),
        "job result 分類、資料或讀取錯誤不同",
    )
    cpu = str(min(os.sched_getaffinity(0)))
    rows = []
    for n, width in [(32, 0), (50000, 40), (150000, 512)]:
        path = run.work / f"accept-{n}.db"
        expected = seed_acceptances(path, n, width)
        for trial in range(4):
            for label, ctx, tool in tools[::-1] if trial % 2 else tools:
                sample = ctx.run("taskset", "-c", cpu, tool, path)
                count, ns = map(int, sample.text().split())
                check(count == expected, "已套用且含 build_id 的 job result 筆數不同")
                rows.append(
                    {
                        "workload": f"{n}-{width}",
                        "round": trial + 1,
                        "version": label,
                        "ns": ns,
                        "matches": count,
                        **sample.metrics(),
                    }
                )
    return {
        "baseline": rev,
        "cpu": int(cpu),
        "sha256": digest(a),
        "checks": len(checks),
        "errors": errors,
        **record(run, rows),
    }


def seed_acceptances(path, n: int, width: int) -> int:
    with closing(sqlite3.connect(path)) as db, db:
        db.executescript("""
        CREATE TABLE jobs(job_id,attempt,claim_id);
        INSERT INTO jobs VALUES ('j',1,'x'),('other',2,'y');
        CREATE TABLE job_results(job_id,attempt,result_seq,acceptance,mismatch_json);
        INSERT INTO job_results VALUES ('other',2,0,'applied','"build_id"');
        """)
        db.execute(
            """
        WITH RECURSIVE ids(i) AS (VALUES(1) UNION ALL SELECT i+1 FROM ids WHERE i<?)
        INSERT INTO job_results SELECT 'j',1,i,
            CASE WHEN i%2=0 THEN 'applied' ELSE 'history_only' END,
            CASE WHEN i%3=0 THEN '"build_id"' || ? WHEN i%5=0 THEN NULL ELSE ? END
        FROM ids
        """,
            (n, "x" * width, "y" * width),
        )
    return n // 6


def migrations(run: Run) -> dict:
    before, rev = baseline(run)
    tools = build_pair(run, before, "migrations")
    cpu = str(min(os.sched_getaffinity(0)))
    rows = []
    expected = None
    path = run.out / "schema.json"
    for mode in ("plain", "nul"):
        for trial in range(3):
            for label, ctx, tool in tools[::-1] if trial % 2 else tools:
                iterations = 24
                sample = ctx.run("taskset", "-c", cpu, tool, mode, str(iterations))
                head, schema = sample.stdout.read_bytes().split(b"\n", 1)
                ns, count = map(int, head.split())
                if expected is None:
                    expected = schema
                    path.write_bytes(schema)
                check(
                    count > 0 and expected == schema,
                    "migration 套用後的主資料庫或暫存 schema 不同",
                )
                rows.append(
                    {
                        "workload": mode,
                        "version": label,
                        "iterations": iterations,
                        "objects": count,
                        "round": trial + 1,
                        "ns": ns,
                        **sample.metrics(),
                    }
                )
    return {
        "baseline": rev,
        "cpu": int(cpu),
        "sha256": digest(path),
        "objects": rows[0]["objects"],
        **record(run, rows),
    }
