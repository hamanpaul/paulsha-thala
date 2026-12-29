"""在兩版間比較 job、帳本、預留和 merge queue，保留讀取時的錯誤及列順序。"""

from __future__ import annotations

import hashlib
import json
import os
import sqlite3
from contextlib import closing

from .build import PROBES, compile_probe, digest
from .compare import baseline
from .domain import extract, functions
from .process import Run, check
from .timings import build_pair, record


def job_rows(run: Run) -> dict:
    before, rev = baseline(run)
    tools = build_pair(run, before, "job_rows")
    cpu = str(min(os.sched_getaffinity(0)))
    sizes = [
        ("job", 16, 7500),
        ("job", 4000, 40),
        ("ledger", 50, 3500),
        ("ledger", 8000, 48),
    ]
    ready = [
        (18, 3, 3, 500),
        (12000, 1, 1, 3),
        (40000, 250, 1, 1),
        (5000, 100, 50, 6),
        (400000, 250, 1, 1),
    ]
    rows = []

    def compare(name, args, loops, count):
        hashes = []
        for version, ctx, tool in tools:
            result = ctx.run(tool, *args("0"), cwd=run.work)
            with result.stdout.open("rb") as stream:
                check(sum(1 for line in stream) == count, "job 或帳本列數不符")
            hashes.append(digest(result.stdout))
        check(hashes[0] == hashes[1], "job、帳本內容或順序不符")
        for trial in range(5):
            for label, ctx, tool in tools[::-1] if trial % 2 else tools:
                sample = ctx.run(
                    "taskset", "-c", cpu, tool, *args(str(loops)), cwd=run.work
                )
                rows.append(
                    {
                        "workload": name,
                        "round": trial + 1,
                        "version": label,
                        "ns": int(sample.text()),
                        "iterations": loops,
                        "sha256": hashes[0],
                        **sample.metrics(),
                    }
                )

    for mode, n, loops in sizes:
        compare(f"{mode}-{n}", lambda reps, m=mode, n=n: (m, str(n), reps), loops, n)
    for n, claims, per, loops in ready:
        params = tuple(map(str, (n, claims, per)))
        before.run(tools[0][2], "seed", *params, cwd=run.work)
        compare(
            f"ready-{n}-{claims}-{per}",
            lambda reps, p=params: (reps, *p),
            loops,
            claims * per,
        )
    return {
        "baseline": rev,
        "cpu": int(cpu),
        "checks": len(sizes) + len(ready),
        **record(run, rows),
    }


def merge_queue(run: Run) -> dict:
    before, rev = baseline(run)
    src = "crates/thala-store/src/merge_queue.rs"
    support = "mod facts {use std::borrow::Cow;use rusqlite::Row;\n"
    support += (
        functions(
            (run.root / "crates/thala-store/src/facts.rs").read_text(), "text_column"
        )
        + "\n}\n"
    )
    support += functions((before.root / src).read_text(), "load") + "\n"
    support += functions((run.root / src).read_text(), "load_through") + "\n"
    support += (PROBES / "cpu.rs").read_text()
    tool = compile_probe(run, "merge_queue", support=support)
    checks = int(run.run(tool).text())
    rows = []
    for n in (0, 1, 128, 32768, 100000):
        path = run.work / f"queue-{n}.db"
        with closing(sqlite3.connect(path)) as db, db:
            db.execute(
                "CREATE TABLE merge_queue(repo,target_branch,claim_id,ready_seq)"
            )
            db.execute(
                "CREATE INDEX queue_sequence ON merge_queue(repo,target_branch,ready_seq)"
            )
            extra = "a" * (512 if n >= 100000 else 40)
            db.executemany(
                "INSERT INTO merge_queue VALUES ('r','b',?,?)",
                ((f"{i:06}{extra}", i) for i in range(n)),
            )
        if n == 100000:
            for mode in ("before", "after"):
                sample = run.run(tool, path, str(n), mode)
                check(sample.text().strip() == f"{n} true", "merge queue 首項位置不符")
                rows.append(
                    {
                        "workload": f"head-{n}",
                        "round": 1,
                        "version": "baseline" if mode == "before" else "candidate",
                        "ns": sample.elapsed_ns,
                        **sample.metrics(),
                    }
                )
        else:
            sample = run.run(tool, path, str(n))
            for line in sample.text().splitlines():
                label, old, new = line.split()
                for version, t in (("baseline", old), ("candidate", new)):
                    rows.append(
                        {
                            "workload": label,
                            "version": version,
                            "ns": int(t),
                            "clock": "thread_cpu",
                            "round": 1,
                        }
                    )
    return {"baseline": rev, "checks": checks, **record(run, rows)}


def reservations(run: Run) -> dict:
    before, rev = baseline(run)
    tools = build_pair(run, before, "reservations")
    left, right = (ctx.run(tool) for _, ctx, tool in tools)
    check(digest(left.stdout) == digest(right.stdout), "預留判斷或錯誤結果不同")
    lines = left.text().splitlines()
    errors = sum(" error=" in line for line in lines)
    check(0 < errors < len(lines), "預留組合須同時覆蓋成功與資料損壞")
    cpu = str(min(os.sched_getaffinity(0)))
    rows = []
    for n, subs, budgets, repeats, mode in RESERVATIONS:
        key = f"{mode}-{n}-{subs}-{budgets}-{repeats}"
        path = run.work / (key + ".db")
        with closing(sqlite3.connect(path)) as db, db:
            seed_reservations(db, n, subs, budgets, repeats, mode)
        expected = None
        for trial in range(4):
            for label, ctx, tool in tools[::-1] if trial % 2 else tools:
                sample = ctx.run("taskset", "-c", cpu, tool, path)
                elapsed, out = sample.stdout.read_bytes().split(b"\n", 1)
                if expected is None:
                    check(bool(json.loads(out)), "預留查詢回傳空值")
                    expected = out
                check(expected == out, "預留、用量及順序不符")
                if trial:
                    rows.append(
                        {
                            "workload": key,
                            "version": label,
                            "round": trial,
                            "ns": int(elapsed),
                            "sha256": hashlib.sha256(out).hexdigest(),
                            **sample.metrics(),
                        }
                    )
    return {
        "baseline": rev,
        "checks": len(lines),
        "errors": errors,
        "cpu": int(cpu),
        **record(run, rows),
    }


RESERVATIONS = [
    (12, 8, 1, 2, "settled"),
    (16384, 0, 1, 2, "settled"),
    (6144, 6144, 1, 2, "settled"),
    (8192, 8192, 1, 1, "open"),
    (16384, 0, 1, 1, "open"),
    (49152, 0, 1, 4, "settled"),
    (12288, 0, 128, 1, "open"),
    (8192, 0, 1, 2, "hold"),
]


def seed_reservations(c, n, subs, budgets, repeats, mode):
    c.executescript((PROBES / "reservations.sql").read_text())
    c.executemany(
        "INSERT INTO budgets VALUES(?,?,?,?)",
        ((str(i), "claim", None, 300000) for i in range(budgets)),
    )
    if mode != "hold":
        c.executemany(
            "INSERT INTO jobs VALUES(?,1,?,?,?)",
            (
                (f"job-{i}", "launched" if i % 7 else "terminal", "c", i % 150)
                for i in range(n)
            ),
        )
        c.executemany(
            "INSERT INTO job_result_clock VALUES(?,1,?)",
            ((f"job-{i}", i % 150 + 10) for i in range(n)),
        )
        c.executemany(
            "INSERT INTO job_results VALUES(?,1)",
            ((f"job-{i}",) for i in range(0, n, 5)),
        )
        c.executemany(
            "INSERT INTO subscription_reservations VALUES(?,1,?,?,?)",
            (
                (f"job-{i}", "q" + str(i % 8), f"r-{i}", i if i % 5 else None)
                for i in range(subs)
            ),
        )

        def ledger():
            for i in range(n):
                for j in range(repeats):
                    kind = (
                        "reserve"
                        if j == 0
                        else "release"
                        if j == repeats - 1
                        else "settle"
                        if j == 1
                        else "usage"
                    )
                    yield (
                        f"e-{i}-{j}",
                        str(i % budgets),
                        f"r-{i}",
                        kind,
                        3 if j == 0 else 1,
                        f"job-{i}",
                        1,
                        i * repeats + j,
                    )

        c.executemany("INSERT INTO budget_ledger VALUES(?,?,?,?,?,?,?,?)", ledger())
    else:
        c.executemany(
            "INSERT INTO budget_holds VALUES('0',?,'hold',10,?)",
            ((f"hold:{i}", i) for i in range(n)),
        )


def state_probe(root, src: str) -> str:
    appendix = (root / "crates/thala-daemon/src/cli_m5/report/appendix.rs").read_text()
    code = (PROBES / "provider_states.rs").read_text()
    code += "\n" + functions(
        (PROBES / "provider_throttle.rs").read_text(), "throttle_envelope"
    )
    code += "\n#[derive(Default,Debug)]\n" + extract(
        appendix, r"^struct ThrottleTally \{.*?^\}$", "限流計數"
    )
    code += "\n" + functions(appendix, "throttles")
    derive = functions(src, "derive_throttle_state")
    if "events_for_provider: &[ProviderThrottleRecord]" in derive:
        code += "\nuse derive_from_slice as previous_derive;"
    else:
        code += "\nuse derive_throttle_state as previous_derive;"
    if "fn provider_throttle_states(" in src:
        return code + "\n" + functions(src, "provider_throttle_states")
    return code + "\nuse previous_states as provider_throttle_states;"


def deadlines(run: Run, mode: str = "deadlines") -> dict:
    check(mode in {"states", "deadlines"}, "未知的限流量測")
    before, rev = baseline(run)
    tools = []
    for label, ctx in (("baseline", before), ("candidate", run)):
        src = (ctx.root / "crates/thala-daemon/src/harvest/throttle.rs").read_text()
        names = "throttle_observed_by derive_throttle_state provider_throttle_deadlines provider_throttle_deadlines_in provider_successes classified_provider"
        if "fn derive_sorted_throttle_state(" in src:
            names += " derive_sorted_throttle_state"
        code = "\n".join(
            line
            for line in src.splitlines()
            if line.startswith(
                ("const RETRY_AFTER_CAP_SECS:", "const THROTTLE_CLOCK_SKEW_SECS:")
            )
        )
        tools.append(
            (
                label,
                ctx,
                compile_probe(
                    ctx,
                    "provider_deadlines",
                    support=code
                    + "\n"
                    + functions(src, names)
                    + "\n"
                    + (
                        state_probe(ctx.root, src)
                        if mode == "states"
                        else "use provider_throttle_deadlines as read_provider;"
                    ),
                ),
            )
        )
    a, b = (ctx.run(tool) for _, ctx, tool in tools)
    check(digest(a.stdout) == digest(b.stdout), "provider 限流結果或錯誤內容不符")
    checks = a.text().splitlines()
    errors = sum(" Err(" in line for line in checks)
    rows = []
    cpu = str(min(os.sched_getaffinity(0)))
    for n, size, successes in [
        (8, 24, 4),
        (16384, 24, 2048),
        (262144, 24, 0),
        (32768, 2048, 0),
        (16384, 24, 30000),
    ]:
        key = f"events-{n}-bytes-{size}-completed-{successes}"
        params = (str(n), str(size), str(successes), run.work / (key + ".db"))
        before.run(tools[0][2], "seed", *params)
        expected = None
        for trial in range(8):
            for label, ctx, tool in tools[::-1] if trial % 2 else tools:
                sample = ctx.run("taskset", "-c", cpu, tool, "read", *params)
                if expected is None:
                    expected = sample.text()
                check(expected and sample.text() == expected, "provider 限流結果不一致")
                if trial:
                    rows.append(
                        {
                            "workload": key,
                            "round": trial,
                            "version": label,
                            "ns": int(sample.stderr.read_text()),
                            **sample.metrics(),
                        }
                    )
    return {
        "baseline": rev,
        "cpu": int(cpu),
        "checks": len(checks),
        "errors": errors,
        **record(run, rows),
    }


def gate_records(run: Run) -> dict:
    before, rev = baseline(run)
    schema = (run.root / "crates/thala-store/migrations/0002_m2.sql").read_text()
    ddl = extract(schema, r"^CREATE TABLE gates \(.*?^\);$", "gate 定義")
    parts = [f'const SCHEMA: &str=r#"{ddl}"#;']
    for label, ctx in (("previous", before), ("current", run)):
        text = (ctx.root / "crates/thala-store/src/facts.rs").read_text()
        parts += [
            "mod " + label + " {use super::*;",
            extract(
                text,
                r"^trait FromJson: Sized \{.*?^macro_rules! impl_from_json \{.*?^\}$",
                "JSON 欄位解碼",
            ),
            "impl_from_json!(Digest,BTreeSet<Surface>,BTreeSet<String>);",
        ]
        names = "decode digest seq"
        if "fn decode_quoted" in text:
            names += " decode_quoted"
        if label == "previous":
            names += " load_gate_records"
        else:
            parts.append(
                extract(text, r"^type VisitGateRow<'a>[^\n]+;$", "gate 資料列")
            )
            names += (
                " text_column load_evidence_gate visit_gate_records visit_gate_rows"
            )
        parts += [
            functions(text, names).replace(
                "fn visit_gate_records(", "pub(super) fn visit_gate_records("
            ),
            "}",
        ]
    tool = compile_probe(run, "gate_records", support="\n".join(parts))
    checks = int(run.run(tool).text())
    cpu = str(min(os.sched_getaffinity(0)))
    rows = []
    for n, size, repeats in [(16, 128, 256), (4096, 128, 2), (2048, 16384, 1)]:
        db = run.work / f"gates-{n}.db"
        run.run(tool, db, "init", str(n), str(size))
        for name, key, expected in (
            ("first", 1, size),
            ("review", 0, 0),
            ("all", n, n),
        ):
            modes = ("all0", "all1") if name == "all" else ("old", "new")
            options = list(zip(("baseline", "candidate"), modes, strict=True))
            for trial in range(4):
                for label, mode in options[::-1] if trial % 2 else options:
                    result = run.run(
                        "taskset", "-c", cpu, tool, db, mode, str(key), str(repeats)
                    )
                    value, ns = map(int, result.text().split())
                    check(
                        value == expected * repeats and ns > 0,
                        "gate 的內容長度或總數不符",
                    )
                    rows.append(
                        {
                            "workload": f"{name}-{n}-{size}",
                            "round": trial + 1,
                            "version": label,
                            "ns": ns,
                            "iterations": repeats,
                            **result.metrics(),
                        }
                    )
    return {"baseline": rev, "checks": checks, "cpu": int(cpu), **record(run, rows)}


def proxy_lookup(run: Run) -> dict:
    before, rev = baseline(run)
    tools = []
    for label, ctx in (("baseline", before), ("candidate", run)):
        text = (
            ctx.root / "crates/thala-daemon/src/judgment_provider/worker.rs"
        ).read_text()
        names = "matching_proxy_event"
        if "initial_version(" in functions(text, names):
            names += " input_version initial_version"
        tools.append(
            (
                label,
                ctx,
                compile_probe(ctx, "proxy_lookup", support=functions(text, names)),
            )
        )
    migration = (run.root / "crates/thala-store/migrations/0006_m5.sql").read_text()
    schema = extract(
        migration,
        r"^CREATE TABLE judgment_proxy_events \(.*?^CREATE INDEX judgment_proxy_events_peer [^\n]+;$",
        "判斷代理事件",
    )
    small = [
        [],
        ["ok"],
        ["ok", "ok"],
        ["ok", "bad"],
        ["ok", "ok", "bad"],
        ["3999", "6021"],
        ["4000"],
        ["6020"],
        ["refuse"],
        ["bad"],
    ]
    sizes = [(f"short-{i}", i * 8, entries, 1) for i, entries in enumerate(small)]
    sizes += [
        ("unique", 131072, ["ok"], 5),
        ("ambiguous", 131072, ["ok", "ok"], 5),
        ("wait-4096", 4096, [], 6),
        ("wait-32768", 32768, [], 5),
        ("million", 1048576, ["ok"], 5),
        ("damaged", 1048576, ["ok", "ok", "bad"], 3),
        ("window", 1048576, ["4000", "6021"], 3),
    ]
    cpu = str(min(os.sched_getaffinity(0)))
    rows = []
    waits = 0
    db = run.work / "events.db"
    for name, size, spec, reps in sizes:
        mode = "wait" if name.startswith("wait-") else "once"
        with closing(sqlite3.connect(db)) as conn, conn:
            conn.executescript(schema)
            proxy_events(conn, size, spec)
        expected = None
        for trial in range(reps):
            for version, ctx, tool in tools[::-1] if trial % 2 else tools:
                sample = ctx.run("taskset", "-c", cpu, tool, db, mode)
                ns = int(sample.stderr.read_text())
                value = sample.text().strip()
                if expected is None:
                    expected = value
                check(
                    expected == value and value.startswith(("Ok(", "Err(")),
                    "判斷代理事件不符",
                )
                if mode == "wait":
                    check(
                        ns >= 1_000_000_000 and value == "Ok(None)",
                        "代理無符合事件時提早結束",
                    )
                    waits += 1
                rows.append(
                    {
                        "workload": name,
                        "round": trial + 1,
                        "version": version,
                        "ns": ns,
                        "answer": value,
                        **sample.metrics(),
                    }
                )
        db.unlink()
    return {"baseline": rev, "cpu": int(cpu), "waits": waits, **record(run, rows)}


def proxy_events(conn, size, rowspec):
    if size:
        conn.execute(
            """WITH RECURSIVE rows(i) AS (VALUES(1) UNION ALL SELECT i+1 FROM rows WHERE i<?1)
            INSERT INTO judgment_proxy_events SELECT 'evt-'||i,'127.0.0.1:11880',23013,'api.typesafe.ai:443',NULL,
              '127.0.0.1:44330','203.0.113.5:443',4021,5020,32,15,i FROM rows""",
            (size,),
        )
    for i, item in enumerate(rowspec):
        t = 5000 if item in ("ok", "bad", "refuse") else int(item)
        conn.execute(
            "insert into judgment_proxy_events values(?,?,?,?,?,?,?,?,?,?,?,?)",
            (
                f"new-{i}",
                "127.0.0.1:43210",
                2**32 if item == "bad" else 23013,
                None if item == "refuse" else "api.typesafe.ai:443",
                "peer_uid_not_allowed" if item == "refuse" else None,
                None,
                None,
                t,
                t,
                0,
                0,
                size + i + 1,
            ),
        )


def ledger_joins(run: Run) -> dict:
    source = (run.root / "crates/thala-store/src/facts.rs").read_text()
    query = extract(
        source,
        r'"(SELECT entry_id, budget_id, reservation_id, kind, amount, job_id, attempt, settlement_key, seq FROM \([^"]+ORDER BY seq, entry_id)"',
        "帳本與 hold 合併查詢",
    )
    lookup = "SELECT budget_id FROM budgets WHERE claim_id = ?1 OR scope = 'api'"
    selected = f"WITH selected AS MATERIALIZED ({lookup}) {query}"
    parts = [query]
    variant = query
    for table in ("l", "h"):
        match = f"JOIN budgets b ON b.budget_id = {table}.budget_id WHERE b.claim_id = ?1 OR b.scope = 'api'"
        check(query.count(match) == 1, "帳本的查詢形式已改變")
        variant = variant.replace(match, f"WHERE {table}.budget_id IN ({lookup})")
        selected = selected.replace(
            match, f"JOIN selected b ON b.budget_id = {table}.budget_id"
        )
        parts.append(variant)
    parts.append(selected)
    # 比較先篩選與逐列比對。小帳本避免預先掃描大量 budget。
    ledger = "JOIN budgets b ON b.budget_id = l.budget_id WHERE b.claim_id = ?1 OR b.scope = 'api'"
    # 使用相同的篩選條件，逐一量測 count(*)、到第 64 筆即停止，以及共用預先查詢的成本。
    size = "(SELECT count(*) FROM budget_ledger)"
    budgets = "(SELECT count(*) FROM budgets)"
    at_least_64 = "EXISTS(SELECT 1 FROM budget_ledger LIMIT 1 OFFSET 63)"
    matching = "(b.claim_id=?1 OR b.scope='api')"
    join = f"JOIN budgets b ON b.budget_id=l.budget_id WHERE {matching}"
    test = f"CASE WHEN {size} < 64 THEN 1 WHEN {budgets} < 4 THEN 1 ELSE {size} < {budgets} END"

    def filter_rows(cheap):
        return query.replace(
            ledger, f"{join} AND ({cheap} OR l.budget_id IN ({lookup}))"
        )

    parts.append(filter_rows(test))
    parts.append(
        query.replace(
            ledger,
            f"WHERE CASE WHEN {test} THEN EXISTS(SELECT 1 FROM budgets b WHERE b.budget_id=l.budget_id AND {matching}) ELSE l.budget_id IN ({lookup}) END",
        )
    )
    parts.append(filter_rows(f"NOT {at_least_64}"))
    for few in (f"NOT {at_least_64}", f"{size} < 64"):
        parts.append(filter_rows(f"CASE WHEN {few} THEN 1 ELSE {size} < {budgets} END"))
    selected_join = f"JOIN ({lookup} LIMIT -1) b ON b.budget_id=l.budget_id"
    parts.append(query.replace(ledger, selected_join))
    prefix, rest = query.split("UNION ALL", 1)
    item = prefix[prefix.index("SELECT l.entry_id") :].split(ledger, 1)[0]
    for large in (f"{size} >= 64", at_least_64):
        parts.append(
            f"WITH prefilter AS MATERIALIZED (SELECT ({large} AND {size} >= {budgets}) AS enabled) "
            + prefix.replace(ledger, f"{join} AND NOT (SELECT enabled FROM prefilter)")
            + f" UNION ALL {item} {selected_join} WHERE (SELECT enabled FROM prefilter) UNION ALL"
            + rest
        )
    support = "\n".join(
        (
            functions((PROBES / "job_rows.rs").read_text(), "seed"),
            (PROBES / "cpu.rs").read_text(),
            f"const SQL: [&str; {len(parts)}] = " + json.dumps(parts) + ";",
        )
    )
    tool = compile_probe(run, "ledger_joins", support=support)
    cpu = str(min(os.sched_getaffinity(0)))
    result = run.run("taskset", "-c", cpu, tool)
    rows = [json.loads(line) for line in result.text().splitlines()]
    plans = [json.loads(line) for line in result.stderr.read_text().splitlines()]
    groups = {r["workload"] for r in rows}
    keys = {(key, i) for key in groups for i in range(len(parts))}
    check(
        {(r["workload"], r["variant"]) for r in plans} == keys
        and all(r["plan"] for r in plans),
        "缺少帳本查詢計畫",
    )
    check(
        {(r["workload"], r["variant"], r["round"]) for r in rows}
        == {(*k, j) for k in keys for j in range(1, 9)}
        and all(r["ns"] > 0 and r["cpu_ns"] > 0 for r in rows),
        "缺少帳本查詢量測",
    )
    (run.out / "ledger-joins.json").write_text(
        json.dumps({"sql": parts, "plans": plans, "samples": rows}, indent=2) + "\n"
    )
    return {
        "cpu": int(cpu),
        "workloads": len(groups),
        "plans": len(plans),
        "samples": len(rows),
        "columns": 9,
    }
