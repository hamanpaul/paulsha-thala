"""同一筆資料逐頁比較，包含跨過序號上限、重複時間、損壞資料與分段傳送。"""

from __future__ import annotations

import hashlib
import json
import sqlite3
import tempfile
from collections import Counter
from contextlib import closing
from pathlib import Path

from .build import compile_probe
from .compare import baseline
from .measure import example
from .process import Run, check

SIZES = {
    "empty": (0, 0),
    "small": (101, 15),
    "two": (2, 2200000),
    "medium": (101, 99000),
    "huge": (101, 1048576),
    "quote": (101, 524288),
    "oversize": (101, 4194304),
}


def fixture(run: Run, seed: Path, name: str) -> Path:
    root = run.work / name
    count, width = SIZES.get(name, (105, 0))
    run.run(seed, "prepare-jobs", root, str(max(1, count)), "5", "2400", "claude")
    path = root / "db"
    pattern = '\n\t"\\中文🙂\x01' if name == "quote" else "x"
    text = pattern * (width // len(pattern.encode()))
    with closing(sqlite3.connect(path)) as db, db:
        for i in range(1, count + 1):
            kind = "reject"
            if name in SIZES:
                stamp = i // 4 if name == "medium" else 3000 + i
                payload = json.dumps(
                    {"reason": f"{i}-{text}", "decided_by": f"decision-{i}"},
                    ensure_ascii=False,
                )
            else:
                stamp = i // 7 if name != "nulls" or i % 2 == 0 else None
                if i % 3 == 1:
                    kind = "done"
                    payload = json.dumps(
                        {
                            "done": {
                                "ship_candidate": f"sc-{i}",
                                "merge_operation": "op",
                                "merge_commit": "00" * 20,
                                "closing_operations": ["op2"],
                            }
                        }
                    )
                elif name == "dupe":
                    payload = (
                        '{"reason":"a","reason":"b","decided_by":"d","extra":"text"}'
                    )
                else:
                    payload = json.dumps(
                        {
                            "reason": f"z\u0000\t{i}🙂中文",
                            "decided_by": f"decision-{i}",
                        },
                        ensure_ascii=i % 2 == 0,
                    )
                if name == "malformed" and i in (8, 51, 95):
                    kind, payload = "done", "{}"
            db.execute(
                "UPDATE claims SET closure_unix=?,closure_seq=?,closure_kind=?,closure_json=? WHERE claim_id=?",
                (stamp, i, kind, payload, f"claim-{i}"),
            )
        check(
            db.execute(
                "SELECT count(*) FROM claims WHERE closure_kind IS NOT NULL"
            ).fetchone()
            == (count,),
            "分頁資料筆數不符",
        )
    return path


def matrix():
    for name in (
        "empty",
        "small",
        "two",
        "medium",
        "mixed",
        "malformed",
        "nulls",
        "dupe",
    ):
        for pair in (
            None,
            (0, 0),
            (0, 90),
            (4, 32),
            (14, 99),
            (3004, 4),
            (3101, 101),
            (2**64 - 1, 2**64 - 1),
        ):
            if name == "two" and pair not in (None, (3004, 4), (0, 0)):
                continue
            if name == "medium" and pair not in (None, (3004, 4), (3101, 101)):
                continue
            for limit in (0, 1, 2, 3, 50, 99, 100, 101, 2**32 - 1):
                if name == "medium" and pair is not None and limit > 3:
                    continue
                yield name, limit, pair, 1, 1


def requests(mode: str):
    if mode == "pages":
        yield from matrix()
    elif mode == "stream":
        for name, loops, parts in (
            ("empty", 128, 1),
            ("small", 48, 1),
            ("empty", 24, 4),
            ("small", 24, 4),
            ("two", 6, 1),
        ):
            yield name, 100, None, loops, parts
    else:
        check(mode == "large", "未知的分頁模式")
        for name in SIZES:
            yield name, 100, None, 1, 1


def closures(run: Run, mode: str) -> dict:
    seed = example(run)
    tool = compile_probe(run, "closures")
    meta = {}
    if mode == "pages":
        before, meta["baseline"] = baseline(run)
        original = compile_probe(before, "closures")
    digest = hashlib.sha256()
    totals = Counter()
    peak = 0
    sources = {}
    with (run.out / "closures.jsonl").open("w") as out:
        for name, limit, pair, loops, parts in requests(mode):
            if name not in sources:
                sources[name] = fixture(run, seed, name)
            options = [str(limit), str(loops), str(parts)]
            if pair is not None:
                options.append(
                    json.dumps({"closure_unix": pair[0], "closure_seq": pair[1]})
                )
            with tempfile.TemporaryDirectory(dir=run.work) as d:
                if mode == "pages":
                    ref = before.run(
                        original, sources[name], d, *options, cwd=Path(d)
                    ).stdout
                result = run.run(tool, sources[name], d, *options, cwd=Path(d))
            data = result.stdout.read_bytes()
            if mode == "pages":
                check(
                    ref.read_bytes() == data,
                    f"{name} limit={limit} before={pair} 分頁結果與基準不同",
                )
            body = json.loads(data)
            check("error" in body or "recent_closures" in body, "回覆類型錯誤")
            group = (
                "error"
                if "error" in body
                else ("page" if body["recent_closures"]["closures"] else "empty")
            )
            nanos, length = map(int, result.stderr.read_text().split())
            check(length == len(data), "回覆長度不同")
            digest.update(data)
            totals[group] += 1
            totals["requests"] += loops
            totals["elapsed_ns"] += nanos
            peak = max(peak, result.peak_rss_kib)
            print(
                json.dumps(
                    {
                        "name": name,
                        "limit": limit,
                        "before": pair,
                        "loops": loops,
                        "parts": parts,
                        "elapsed_ns": nanos,
                        "bytes": length,
                        "peak_rss_kib": result.peak_rss_kib,
                        "sha256": hashlib.sha256(data).hexdigest(),
                    }
                ),
                file=out,
                flush=True,
            )
    return {**meta, **totals, "sha256": digest.hexdigest(), "peak_rss_kib": peak}
