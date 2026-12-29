"""以相同的 snapshot 比對交易可見範圍、讀取授權及回復後的資料。"""

from __future__ import annotations

import hashlib
import json
import os
import shutil
import sqlite3
import statistics
import tempfile
from contextlib import closing
from pathlib import Path

from .build import PROBES, compile_probe, digest
from .compare import baseline
from .domain import functions
from .measure import create_snapshots
from .process import Run, check
from .timings import build_pair, record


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


READER_COUNTS = (
    ("readers-1", 6, 3),
    ("readers-2", 6, 5),
    ("readers-4", 6, 5),
    ("readers-5", 6, 3),
)


def transactions(run: Run, group: str = "transactions") -> dict:
    check(group in ("transactions", "readers"), "未知的讀取模式")
    modes = READER_COUNTS if group == "readers" else TRANSACTIONS
    before, rev = baseline(run)
    source = run.work / "entry.db"
    create_snapshots(run, compile_probe(run, "snapshots"), source, "30000")
    variants = build_pair(run, before, "transactions")
    rows = []
    for mode, count, rounds in modes:
        expected = None
        for trial in range(rounds):
            for label, ctx, tool in variants[::-1] if trial % 2 else variants:
                with tempfile.TemporaryDirectory(dir=run.work) as d:
                    db = Path(d) / "copy.db"
                    shutil.copyfile(source, db)
                    args = ["default"] if group == "readers" else []
                    sample = ctx.run(tool, db, str(count), mode, *args)
                    values = list(map(int, sample.text().split()))
                    details = {"schema": schema(db, mode, count)}
                    if group == "readers":
                        check(sample.stderr.stat().st_size > 0, "缺少 facts 和觀測")
                        details["sha256"] = digest(sample.stderr)
                    if expected is None:
                        expected = details
                    check(details == expected, "同組資料庫結構或讀取內容不同")
                    cpu = {}
                    if group == "readers":
                        cpu["cpu_ns"] = values.pop(0)
                        check(cpu["cpu_ns"] > 0, "缺少程序 CPU 計時")
                    first, ns, n, h, q = values
                    check(
                        (n, h, q) == (count, 1, 1) and min(first, ns) > 0,
                        "重讀次數或 snapshot 筆數不符",
                    )
                    rows.append(
                        {
                            "workload": mode,
                            "version": label,
                            "round": trial + 1,
                            "iterations": n,
                            "first_ns": first,
                            "ns": ns,
                            **details,
                            **cpu,
                            **sample.metrics(),
                        }
                    )
    return {"baseline": rev, **record(run, rows)}


def ledger_store(run: Run) -> dict:
    before, rev = baseline(run)
    variants = build_pair(run, before, "ledger_store")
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


def statement_cache(run: Run) -> dict:
    capacities = ("default", "0", "8", "16", "24", "48", "96")
    source = run.work / "entry.db"
    create_snapshots(run, compile_probe(run, "snapshots"), source, "64")
    tool = compile_probe(run, "transactions")
    cpu = str(min(os.sched_getaffinity(0)))
    rows = []
    count = 128
    modes = ("checked", "ro", "immediate")
    for mode in modes:
        expected = None
        for offset in range(len(capacities)):
            for cap in capacities[offset:] + capacities[:offset]:
                with tempfile.TemporaryDirectory(dir=run.work) as d:
                    db = Path(d) / "copy.db"
                    shutil.copyfile(source, db)
                    sample = run.run(
                        "taskset", "-c", cpu, tool, db, str(count), mode, cap
                    )
                    first, ns, n, h, q = map(int, sample.text().split())
                    check(
                        (n, h, q) == (count, 1, 1) and min(first, ns) > 0,
                        "重讀或觀測筆數不符",
                    )
                    current = (schema(db, mode, count), digest(sample.stderr))
                    if expected is None:
                        expected = current
                    check(
                        current == expected and sample.stderr.stat().st_size > 0,
                        "調整陳述式快取後觀測、claim 或資料庫結構不同",
                    )
                    rows.append(
                        {
                            "workload": mode,
                            "capacity": cap,
                            "round": offset + 1,
                            "iterations": n,
                            "first_ns": first,
                            "ns": ns,
                            "schema": current[0],
                            "sha256": current[1],
                            **sample.metrics(),
                        }
                    )
    (run.out / "samples.json").write_text(json.dumps(rows, indent=2) + "\n")
    return {
        "cpu": int(cpu),
        "median": {
            mode: {
                cap: {
                    key: statistics.median(
                        r[key]
                        for r in rows
                        if r["workload"] == mode and r["capacity"] == cap
                    )
                    for key in ("ns", "first_ns", "peak_rss_kib")
                }
                for cap in capacities
            }
            for mode in modes
        },
        "capacities": len(capacities),
        "samples": len(rows),
        "reads": count * len(rows),
    }


CAPACITIES = ("default", "0", "16", "17", "32", "48")


def egress_cache(run: Run) -> dict:
    daemon = run.root / "crates/thala-daemon/src"
    source = (daemon / "cli_m5/egress.rs").read_text()
    helpers = [
        functions((PROBES / "connection_memory.rs").read_text(), "used"),
        functions((daemon / "cli.rs").read_text(), "current_schema_range"),
        functions(source, "release_read_cache"),
    ]
    tool = compile_probe(run, "egress_cache", support="\n".join(helpers))
    sample = run.run(tool, run.work / "state.db")
    return {**sample.metrics(), **json.loads(sample.text())}


def dispatch_tool(run: Run):
    source = (run.root / "crates/thala-store/tests/common/m3.rs").read_text()
    used = functions((PROBES / "connection_memory.rs").read_text(), "used")
    return compile_probe(
        run,
        "dispatch",
        support="#[allow(dead_code)] mod m3 {\n" + source + "\n}\n" + used,
    )


def statement_inventory(run: Run) -> dict:
    tool = dispatch_tool(run)
    cpu = min(os.sched_getaffinity(0))
    data = []
    for mode in ("read", "dispatch"):
        expected = None
        for capacity in CAPACITIES:
            sample = run.run(
                "taskset", "-c", str(cpu), tool, "20", "40", capacity, mode, "inventory"
            )
            elapsed, p50, p99 = map(int, sample.stderr.read_text().split())
            header, *rows, summary = sample.text().splitlines()
            prefix, total = header.split()
            check(
                prefix == "total"
                and int(total) >= 0
                and 0 < p50 <= p99
                and elapsed >= p99,
                "陳述式量測欄位錯誤",
            )
            if expected is None:
                expected = summary
            check(
                summary == expected and len(summary.split()) == 4, "派送結果因容量改變"
            )
            statements = []
            for row in rows:
                size, sql = row.split(" ", 1)
                check(int(size) > 0 and sql, "陳述式清單格式錯誤")
                statements.append({"bytes": int(size), "sql": sql})
            check(
                sum(item["bytes"] for item in statements) == int(total),
                "陳述式的個別與總用量不符",
            )
            if capacity != "default":
                check(len(statements) <= int(capacity), "超過預備陳述式的容量")
            data.append(
                {
                    "mode": mode,
                    "capacity": capacity,
                    "bytes": int(total),
                    "statements": statements,
                    "elapsed_ns": elapsed,
                    "p50_ns": p50,
                    "p99_ns": p99,
                    "facts": summary,
                }
            )
    (run.out / "statements.json").write_text(json.dumps(data, indent=2) + "\n")
    return {"cpu": cpu, "samples": len(data), "capacities": len(CAPACITIES)}


def job_history(run: Run) -> dict:
    before, rev = baseline(run)
    variants = build_pair(run, before, "job_history")
    db = run.work / "history.db"
    with closing(sqlite3.connect(db)) as c, c:
        c.executescript("""
            CREATE TABLE uid_leases(lease_id TEXT PRIMARY KEY, pool TEXT, uid INTEGER,
                gid INTEGER, job_id TEXT, attempt INTEGER, leased_seq INTEGER,
                processes_cleared_seq INTEGER, released_seq INTEGER);
            CREATE UNIQUE INDEX uid_leases_one_active_per_uid ON uid_leases(uid)
                WHERE released_seq IS NULL;
            CREATE TABLE credential_grants(grant_id TEXT PRIMARY KEY, job_id TEXT,
                attempt INTEGER, harness TEXT, files_json TEXT, state TEXT,
                refreshed_in_attempt INTEGER, seq INTEGER);
            WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i+1 FROM n WHERE i<32768)
                INSERT INTO uid_leases SELECT 'lease-'||i,'builder',3000+i%8,3000+i%8,
                    'job-'||i,1,3*i,CASE WHEN i<=32760 THEN 3*i+1 END,
                    CASE WHEN i<=32760 THEN 3*i+2 END FROM n;
            INSERT INTO credential_grants SELECT 'grant-'||lease_id,job_id,attempt,'codex',
                '["設定/'||job_id||'","config/'||job_id||'"]',
                CASE WHEN released_seq IS NULL THEN 'materialized' ELSE 'revoked' END,
                uid%2,leased_seq FROM uid_leases;
        """)
    workloads = [(key, db, key) for key in ("leases", "active", "grants", "attempt")]
    return history_pairs(rev, run, variants, workloads)


def cohort_interventions(run: Run) -> dict:
    before, rev = baseline(run)
    from .shadow import fixture

    support = fixture(
        run, "sample_freeze submission frozen submit repo registry installed"
    )
    workflow = (
        run.root / "crates/thala-domain/tests/fixtures/workflow/satisfy_until_done.json"
    )
    support += f'\nconst WORKFLOW:&str=include_str!(r#"{workflow}"#);'
    variants = build_pair(run, before, "cohort", support=support)
    workloads = []
    for items, total, size in (
        (0, 8192, 1024),
        (1, 8, 16),
        (1, 8192, 1024),
        (128, 0, 16),
        (512, 32768, 128),
    ):
        key = f"{items}-{total}-{size}"
        db = run.work / f"{key}.db"
        run.run(variants[1][2], db, str(items), str(total), str(size))
        workloads.append((key, db, str(items)))
    return history_pairs(rev, run, variants, workloads)


def history_pairs(rev, run: Run, variants, workloads) -> dict:
    cpu = str(min(os.sched_getaffinity(0)))
    samples = []
    for mode, db, argument in workloads:
        results = set()
        for i in range(5):
            for label, ctx, tool in variants[::-1] if i % 2 else variants:
                result = ctx.run("taskset", "-c", cpu, tool, db, argument)
                results.add(result.text())
                samples.append(
                    {
                        "workload": mode,
                        "version": label,
                        "ns": int(result.stderr.read_text()),
                        "round": i,
                        **result.metrics(),
                    }
                )
        check(len(results) == 1, f"讀取內容及順序不同 {mode}")
    return {"baseline": rev, "cpu": int(cpu), **record(run, samples)}


def dispatch_gates(run: Run) -> dict:
    before, revision = baseline(run)
    original = """
fn open_gates(db: &Connection) -> Result<Vec<thala_domain::release::DispatchGateRecord>, thala_store::connection::StoreError> {
    Ok(load_dispatch_gates(db)?.into_iter().filter(|g| g.closed_seq.is_none()).collect())
}"""
    current = "use thala_store::facts::load_open_dispatch_gates as open_gates;"
    variants = [
        (version, ctx, compile_probe(ctx, "dispatch_gates", support=support))
        for version, ctx, support in (
            ("baseline", before, original),
            ("candidate", run, current),
        )
    ]
    reference, actual = [ctx.run(tool, "check").text() for _, ctx, tool in variants]
    checks = len(reference.splitlines())
    check(checks == 169 and actual == reference, "派工 gate 順序或錯誤不符")
    cpu = str(min(os.sched_getaffinity(0)))
    samples = []
    for count, width, reps in (
        (0, 0, 1000),
        (128, 64, 100),
        (16384, 128, 5),
        (8192, 4096, 1),
    ):
        db = run.work / f"gates-{count}.db"
        with closing(sqlite3.connect(db)) as c, c:
            c.executescript("""
                CREATE TABLE dispatch_gates(gate_id TEXT PRIMARY KEY,reason TEXT NOT NULL,
                    origin TEXT NOT NULL,detail TEXT NOT NULL,opened_seq INTEGER NOT NULL,closed_seq INTEGER);
                CREATE UNIQUE INDEX dispatch_gates_one_open_per_reason ON dispatch_gates(reason) WHERE closed_seq IS NULL;
                INSERT INTO dispatch_gates VALUES ('b','drain','down','查核',5,NULL),('a','intake_closed','manual','',5,NULL);""")
            c.execute(
                """WITH RECURSIVE n(i) AS (SELECT 1 WHERE ?1>0 UNION ALL SELECT i+1 FROM n WHERE i<?1)
                INSERT INTO dispatch_gates SELECT 'c'||i,'disk_critical','daemon',?2,2*i,2*i+1 FROM n""",
                (count, "x" * width),
            )
            check(
                c.execute("SELECT count(*) FROM dispatch_gates").fetchone()[0]
                == count + 2,
                "gate 歷史筆數不符",
            )
        expected = None
        for i in range(5):
            for label, ctx, tool in variants[::-1] if i % 2 else variants:
                result = ctx.run("taskset", "-c", cpu, tool, db, str(reps))
                value = result.text()
                if expected is None:
                    expected = value
                check(value == expected, "尚未關閉的 gate 不符")
                samples.append(
                    {
                        "workload": f"closed-{count}-{width}",
                        "version": label,
                        "repetitions": reps,
                        "ns": int(result.stderr.read_text()),
                        "round": i,
                        **result.metrics(),
                    }
                )
    return {
        "baseline": revision,
        "checks": checks,
        "cpu": int(cpu),
        **record(run, samples),
    }


def dispatch_cache(run: Run) -> dict:
    before, rev = baseline(run)
    variants = [
        (label, ctx, dispatch_tool(ctx))
        for label, ctx in (("baseline", before), ("candidate", run))
    ]
    cpu = str(min(os.sched_getaffinity(0)))
    rows = []
    capacities = CAPACITIES
    for mode, count, reps in (
        ("read", 0, 250),
        ("read", 30, 120),
        ("dispatch", 0, 40),
        ("dispatch", 20, 40),
    ):
        expected = None
        for i in range(8):
            offset = i % len(capacities)
            for cap in capacities[offset:] + capacities[:offset]:
                for label, ctx, tool in variants[::-1] if i % 2 else variants:
                    result = ctx.run(
                        "taskset", "-c", cpu, tool, str(count), str(reps), cap, mode
                    )
                    actual = result.text().split()
                    if expected is None:
                        expected = actual
                    check(
                        len(actual) == 4
                        and expected == actual
                        and int(actual[0])
                        == count + (reps + 1 if mode == "dispatch" else 0),
                        "派工後的 job、帳本或 claim 摘要不符",
                    )
                    ns, p50, p99 = map(int, result.stderr.read_text().split())
                    check(0 < p50 <= p99 <= ns, "派工或讀取計時不合理")
                    rows.append(
                        {
                            "workload": f"{mode}-{count}-{cap}",
                            "iterations": reps,
                            "version": label,
                            "round": i + 1,
                            "ns": ns,
                            "p50_ns": p50,
                            "p99_ns": p99,
                            "digest": actual[-1],
                            **result.metrics(),
                        }
                    )
    return {"baseline": rev, "cpu": int(cpu), **record(run, rows)}


def snapshot_filters(run: Run, group: str = "predicates") -> dict:
    groups = {
        "predicates": ("current", "join", "empty", "inverse"),
        "ordering": ("current", "sort", "table", "empty", "empty-sort", "empty-table"),
        "ascending": ("empty", "checked", "by-seq", "checked-reverse"),
        "pages": (
            "by-seq",
            "cache64",
            "cache256",
            "cache1024",
            "cache32768",
            "map512",
            "map1024",
            "map2048",
            "map4096",
            "map32768",
        ),
    }
    check(group in groups, "未知的 snapshot 查詢組合")
    variants = groups[group]
    ordered = group in {"ascending", "pages"}
    modes = ("ids",) if ordered else ("ids", "body")
    support = (PROBES / "cpu.rs").read_text()
    if ordered:
        # 直接驗證候選版的排序檢查。其他兩組仍可用於先前的版本。
        source = run.root / "crates/thala-store/tests/common/snapshot_scan.rs"
        tool = compile_probe(
            run, "snapshot_scan", support=support + "\n" + source.read_text()
        )
    else:
        tool = compile_probe(run, "snapshot_filters", support=support)
    original = run.work / "seed.db"
    create_snapshots(run, compile_probe(run, "snapshots"), original, "30000")
    cpu = str(min(os.sched_getaffinity(0)))
    rows = []
    checks = 0
    for isolated in (False, True):
        db = run.work / ("some.db" if isolated else "none.db")
        shutil.copyfile(original, db)
        with closing(sqlite3.connect(db)) as conn, conn:
            if isolated:
                conn.execute("""INSERT INTO isolated_snapshots
                    SELECT snapshot_id,'test',observed_seq FROM snapshots WHERE observed_seq%17=0""")
            skip = conn.execute("SELECT count(*) FROM isolated_snapshots").fetchone()[0]
            check(bool(skip) == isolated, "隔離資料不符")
            counts = [
                conn.execute(
                    "SELECT count(*) FROM snapshots WHERE NOT EXISTS (SELECT 1 FROM isolated_snapshots i WHERE i.snapshot_id=snapshots.snapshot_id)"
                    + clause
                ).fetchone()[0]
                for clause in ("", " AND kind='quota'", " AND kind='agent_capability'")
            ]
            check(counts[0] >= 28000 and min(counts[1:]) > 0, "觀測筆數不符")
        expected = {}
        for index in (False,) if group == "pages" else (False, True):
            if index:
                with closing(sqlite3.connect(db)) as conn, conn:
                    conn.executescript("""
                        CREATE INDEX snapshot_order ON snapshots(observed_seq,snapshot_id);
                        CREATE INDEX snapshot_kind_order ON snapshots(kind,observed_seq,snapshot_id);""")
            for variant in variants:
                for mode in modes:
                    repeats = "7" if group == "pages" else "3"
                    sample = run.run(
                        "taskset", "-c", cpu, tool, db, variant, mode, repeats
                    )
                    values = []
                    for line in sample.text().splitlines():
                        slot, n, sha, ns, cpu_ns = line.split()
                        check(
                            int(n) == counts[int(slot)]
                            and int(ns) > 0
                            and int(cpu_ns) > 0,
                            "觀測列數或時間不符",
                        )
                        values.append(
                            {
                                "slot": int(slot),
                                "count": int(n),
                                "sha256": sha,
                                "cpu_ns": int(cpu_ns),
                                "ns": int(ns),
                            }
                        )
                    check(
                        [row["slot"] for row in values]
                        == ([0, 1, 2] if mode == "ids" else [1, 2]),
                        "掃描項目不完整",
                    )
                    hashes = [row["sha256"] for row in values]
                    check(
                        hashes == expected.setdefault(mode, hashes),
                        "隔離篩選或索引影響了輸出順序或內容",
                    )
                    checks += len(hashes)
                    rows.append(
                        {
                            "indexed": index,
                            "isolated": skip,
                            "variant": variant,
                            "mode": mode,
                            "bytes": db.stat().st_size,
                            "queries": values,
                            **sample.metrics(),
                        }
                    )
    (run.out / "scans.json").write_text(json.dumps(rows, indent=2) + "\n")
    return {"checks": checks, "samples": len(rows), "cpu": int(cpu)}
