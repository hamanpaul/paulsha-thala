"""同一份合成資料，逐位元組核對 monitor 的 TableRows 回覆與後續請求。"""

from __future__ import annotations

import hashlib
import json
import os
import random
import sqlite3
from contextlib import closing
from itertools import product

from .compare import baseline
from .monitor import LIMIT, exchange, memory, request, server
from .process import Run, check
from .timings import build_pair, record


def quote(value):
    return '"' + value.replace('"', '""') + '"'


def size(value):
    return len(json.dumps(value, ensure_ascii=False, separators=(",", ":")).encode())


def fill(db: sqlite3.Connection):
    def table(name, columns, rows):
        db.execute(f"CREATE TABLE {quote(name)} ({','.join(map(quote, columns))})")
        if rows:
            params = ",".join("?" for _ in columns)
            db.executemany(f"INSERT INTO {quote(name)} VALUES ({params})", rows)

    rng = random.Random(1337)
    fields = ["index", "t\\x", "類別", 'field"\n', "value", "BLOB", "kind", "data"]
    values = [
        "",
        None,
        7,
        -42,
        0.0,
        -(2**62),
        b"blob",
        3.2345,
        float("inf"),
        "key",
        False,
        "試\\t\n",
        "é😃",
        '\x00x\t"\\',
    ]
    table(
        "choice",
        fields,
        [[i, *rng.choices(values, k=len(fields) - 1)] for i in range(236)],
    )
    db.execute(
        "INSERT INTO choice VALUES(333,CAST(X'C3' AS TEXT),?,?,?,null,?,?)",
        ("中文", 1, "b", 2, "尾"),
    )
    for name, cols, unit, n in [
        ("plain", 96, "a", 262144),
        ("large", 1, "\x01", 8 * 1024**2),
        ("escaped", 64, "\n", 72000),
        ("tied", 18, "\t", 130000),
        ("wide", 512, "q", 11520),
        ("binary", 24, "\0", 50000),
    ]:
        fields = [f"file{i:03d}" for i in range(cols)]
        table(name, fields, [[unit * n] * cols])
    table(
        "overlap",
        ["a", "b", "c", "d"],
        [
            ["abc", 2.5, 4, " "],
            ["\x01" * 1050000, "🙂" * 380000, "\n" * 1050000, b"x"],
            ["e", 0, b"", -33],
        ],
    )
    table(
        "unicode",
        ['a"b', "\tkey", "其它"],
        [["\n" * 1300000, "z" * 1300000, "😀" * 325000]],
    )
    for i in range(3):
        name = f"edge{i}"
        header = {"table_rows": {"table": name, "columns": ["field"], "rows": []}}
        count = (
            LIMIT - size(header) - 30 - size({"rowid": 1, "values": [""]}) - 1 + i - 1
        )
        table(name, ["field"], [["a" * count]])
    table(
        "normal",
        ["id", "body", "empty", "small"],
        [[i, f"row {i} number {i + 1}", "", "\\\n"] for i in range(1000)],
    )
    db.commit()


def long_columns(db):
    # 過長欄名會讓空頁也超過上限。使用另一份資料庫，避免影響其他量測的解析成本。
    for n in (1, 4):
        fields = [quote(f"col{k}" + "\x01" * (n * 8192)) for k in range(256)]
        db.execute(f"CREATE TABLE long{n} ({','.join(fields)})")
    db.commit()


def query(table, limit=100, before=None, filters=None):
    return request(
        "table_rows", table=table, limit=limit, before=before, filter=filters or {}
    )


def page_inputs():
    for args in product(
        ("choice", "normal"),
        (0, 1, 2, 8, 98, 100, 101, 4294967295),
        (None, -1, 1, 8, 211, 400, 2**63 - 1),
    ):
        yield query(*args)
    for key, value in product(
        ("missing", "kind", 'field"\n', "BLOB", "index", "data"),
        (2, 0, "", None, True, "中文", "b", -1, 3.2),
    ):
        yield query("choice", filters={key: value})
    for name in ("unknown", "edge0", "edge1", "edge2", "unicode", "tied", "large"):
        yield query(name)
    for cursor in (None, 2, 3, 4):
        yield query("overlap", before=cursor)
    yield query("volume_identity", filters={"volume_set_key": "hidden"})


def tables(run: Run) -> dict:
    before, rev = baseline(run)
    variants = build_pair(run, before, "monitor")
    root = run.work / "tables"
    root.mkdir(mode=0o700)
    cpu = str(min(os.sched_getaffinity(0)))
    rows = []
    replies = []
    for seed, rounds, names in [
        (
            fill,
            7,
            (
                "normal",
                "choice",
                "tied",
                "unicode",
                "large",
                "escaped",
                "plain",
                "binary",
                "wide",
            ),
        ),
        (long_columns, 8, ("long1", "long4")),
    ]:
        data = root / seed.__name__
        data.mkdir(mode=0o700)
        run.run(variants[1][2], "empty", data)
        with closing(sqlite3.connect(data / "db")) as db:
            seed(db)
        if seed == fill:
            for label, ctx, tool in variants:
                with server(ctx, tool, data):
                    for idx, line in enumerate(page_inputs()):
                        reply, more, _ = exchange(data, line)
                        value = {
                            "input": json.loads(line),
                            "bytes": len(reply),
                            "kept_open": bool(more),
                            "sha256": hashlib.sha256(reply).hexdigest(),
                        }
                        if label == "baseline":
                            replies.append(value)
                        else:
                            check(
                                replies[idx] == value,
                                f"TableRows 第 {idx + 1} 筆回覆或後續請求不同",
                            )
        for name in names:
            expected = None
            for trial in range(rounds):
                for label, ctx, tool in variants[::-1] if trial % 2 else variants:
                    with server(
                        ctx, tool, data, launcher=("taskset", "-c", cpu)
                    ) as pid:
                        reply, more, ns = exchange(
                            data, query(name, 0 if seed == long_columns else 100)
                        )
                        peak = memory(pid)["VmHWM"]
                    result = json.loads(reply)
                    check(
                        ("error" if seed == long_columns else "table_rows") in result,
                        "TableRows 回覆類型不符",
                    )
                    key = hashlib.sha256(reply + more).hexdigest()
                    if expected is None:
                        expected = key
                    check(expected == key, f"TableRows {name} 回覆內容不同")
                    rows.append(
                        {
                            "workload": name,
                            "version": label,
                            "round": trial + 1,
                            "ns": ns,
                            "peak_rss_kib": peak,
                            "bytes": len(reply),
                            "sha256": key,
                        }
                    )
    (run.out / "pages.json").write_text(
        json.dumps(replies, ensure_ascii=False, indent=2) + "\n"
    )
    return {
        "baseline": rev,
        "checks": len(replies),
        "cpu": int(cpu),
        **record(run, rows),
    }
