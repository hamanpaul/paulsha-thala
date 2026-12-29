"""依固定的 Linux CPU 比對兩個版本的輸出與內部計時。"""

from __future__ import annotations

import json
import os
import sqlite3
import statistics
from contextlib import closing

from .build import PROBES, compile_probe, digest
from .compare import baseline
from .domain import functions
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


def result_rows(run: Run, name: str = "acceptances") -> dict:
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
    if name == "job_results":
        original = """
        fn visit(
            db:&Connection,claim:&ClaimId,
            f:&mut dyn FnMut(thala_domain::job::JobResult)
        )->Result<(),thala_store::connection::StoreError> {
            for row in facts::load_job_results(db,claim)? { f(row); }
            Ok(())
        }
        """
        visitor = "visit_job_results"
        settings = [(32, 0), (32768, 128), (16384, 4096)]
    else:
        check(name == "acceptances", "未知的 job result 比較")
        visitor = "visit_job_result_acceptances"
        settings = [(32, 0), (50000, 40), (150000, 512)]
    tools = [
        ("baseline", before, compile_probe(before, name, support=original)),
        (
            "candidate",
            run,
            compile_probe(run, name, support=f"use facts::{visitor} as visit;"),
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
    for n, width in settings:
        path = run.work / f"{name}-{n}.db"
        if name == "job_results":
            run.run(tools[1][2], path, str(n), str(width))
            expected = 3 * n + (n - n // 7) * width
        else:
            expected = seed_acceptances(path, n, width)
        for trial in range(4):
            for label, ctx, tool in tools[::-1] if trial % 2 else tools:
                sample = ctx.run("taskset", "-c", cpu, tool, path)
                count, ns = map(int, sample.text().split())
                check(count == expected, "job result 彙總不同")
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


def plans(run: Run, name: str) -> dict:
    before, rev = baseline(run)
    check(
        name in ("plan_gates", "authorizations", "planner_outputs"),
        "未知的 plan 或授權比較",
    )
    tools = build_pair(run, before, name)
    a, b = (ctx.run(tool).stdout for _, ctx, tool in tools)
    entries = a.read_bytes().splitlines()
    checks = len(entries)
    check(
        checks == 4096
        and all(line.startswith(f"{i} ".encode()) for i, line in enumerate(entries))
        and digest(a) == digest(b),
        "plan、授權結果或回呼順序不符",
    )
    cpu = str(min(os.sched_getaffinity(0)))
    if name == "plan_gates":
        settings = [
            (mode, n, repeat)
            for mode in ("boot", "plan", "skill")
            for n, repeat in ((4, 100), (128, 3), (1024, 1))
        ]
    elif name == "planner_outputs":
        settings = [
            (n, width, mode, repeat)
            for mode in (
                "all",
                "latest",
                "review",
                "stage",
                "unmatched",
                "tail-invalid",
            )
            for n, width, repeat in ((16, 32, 32), (1024, 512, 1))
        ]
    else:
        settings = [
            (1, 1, "plain", 500),
            (32, 35, "derived", 50),
            (512, 512, "many", 3),
            (8192, 256, "plain", 1),
            (256, 8192, "derived", 1),
            (48, 64, "unrelated", 8),
        ]
    rows = []
    for *conditions, loops in settings:
        args = tuple(map(str, conditions))
        expected = None
        for trial in range(4):
            for label, ctx, tool in tools[::-1] if trial % 2 else tools:
                sample = ctx.run("taskset", "-c", cpu, tool, *args, str(loops))
                observed, ns = map(int, sample.text().split())
                if expected is None:
                    expected = observed
                check(
                    observed == expected
                    and ns > 0
                    and (observed == 0 if "unmatched" in args else observed > 0),
                    "plan 或授權筆數不符",
                )
                rows.append(
                    {
                        "workload": "-".join(args),
                        "round": trial + 1,
                        "version": label,
                        "ns": ns,
                        "iterations": loops,
                        "results": observed,
                        **sample.metrics(),
                    }
                )
    return {
        "baseline": rev,
        "cpu": int(cpu),
        "checks": checks,
        "sha256": digest(a),
        **record(run, rows),
    }


def fixture_threads(run: Run) -> dict:
    before, rev = baseline(run)
    variants = []
    openers = {}
    for label, ctx in (("baseline", before), ("candidate", run)):
        source = (ctx.root / "crates/thala-store/src/connection.rs").read_text()
        name = (
            "open_fixture_in_memory"
            if "pub fn open_fixture_in_memory(" in source
            else "open_in_memory"
        )
        openers[label] = name
        support = f"use thala_store::connection::{name} as open_fixture;"
        variants.append(
            (label, ctx, compile_probe(ctx, "fixture_threads", support=support))
        )
    rows = []
    for threads in (1, 4, 10):
        for trial in range(4):
            for label, ctx, tool in variants[::-1] if trial % 2 else variants:
                sample = ctx.run(tool, str(threads), "8")
                count, migrations, ns = map(int, sample.text().split())
                check(
                    count == threads * 8 and 0 <= migrations <= count and ns > 0,
                    "測試連線數或耗時不符",
                )
                rows.append(
                    {
                        "workload": f"fixtures-{threads}",
                        "round": trial + 1,
                        "version": label,
                        "connections": count,
                        "migrations": migrations,
                        "ns": ns,
                        **sample.metrics(),
                    }
                )
    return {"baseline": rev, "openers": openers, **record(run, rows)}


def fixture_triggers(run: Run) -> dict:
    source = (run.root / "crates/thala-store/src/connection.rs").read_text()
    code = functions(
        source, "install_mutation_attest configure assert_foreign_keys_enabled"
    )
    tool = compile_probe(
        run, "fixture_triggers", support=code + "\n" + (PROBES / "cpu.rs").read_text()
    )
    cpu = min(os.sched_getaffinity(0))
    samples = run.run("taskset", "-c", str(cpu), tool, cwd=run.work)
    modes = ("plain", "transaction", "copy-temp")
    versions = {}
    rows = {}
    for row in samples.text().splitlines():
        kind, mode, index, value = row.split()
        method = modes[int(mode)]
        if kind == "fixture":
            check(method not in versions and int(value) > 0, "稽核觸發器副本的筆數有誤")
            versions[method] = {"temp_schema": int(index), "triggers": int(value)}
        else:
            k = (method, int(index))
            check(
                kind == "sample" and k not in rows and int(value) > 0,
                "稽核觸發器計時有誤",
            )
            rows[k] = int(value)
    check(
        set(versions) == set(modes)
        and set(rows) == {(mode, index) for mode in modes for index in range(1, 10)},
        "副本量測不完整",
    )
    (run.out / "fixtures.json").write_text(json.dumps(versions, indent=2) + "\n")
    (run.out / "samples.json").write_text(
        json.dumps(
            [{"method": m, "round": r, "cpu_ns": v} for (m, r), v in rows.items()],
            indent=2,
        )
        + "\n"
    )
    return {
        "cpu": cpu,
        "methods": len(versions),
        "samples": len(rows),
        "median_cpu_ns": {
            m: statistics.median(rows[m, i] for i in range(1, 10)) for m in modes
        },
    }
