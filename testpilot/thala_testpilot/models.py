"""以兩版各自的 SQL 和 SQLite 連結庫核對模型紀錄，再對同一個唯讀資料庫交錯計時。"""

from __future__ import annotations

import json
import os
import re

from .build import compile_probe, digest
from .compare import baseline
from .process import Run, check
from .timings import record

QUERIES = {
    "model_performance": ("performance", "WITH relevant AS (", 4096, 752),
    "model_evidence": (
        "m5",
        "SELECT q.evidence_id, e.verdict FROM review_quality q",
        8192,
        0,
    ),
}
SIZES = {
    "model_performance": [
        (32, 0, 2),
        (16384, 0, 64),
        (8192, 16384, 64),
        (8192, 16384, 8192),
        (32768, 4096, 32),
    ],
    "model_evidence": [
        (128, 8, 2, 1, 1),
        (32768, 128, 4, 2048, 32),
        (2048, 1, 4, 1, 1),
        (4096, 1, 8, 1, 1),
    ],
}


def model_queries(run: Run, name: str) -> dict:
    check(name in QUERIES, "未知的模型查詢")
    before, rev = baseline(run)
    module, prefix, count, errors = QUERIES[name]
    variants = []
    hashes = []
    for version, ctx in (("baseline", before), ("candidate", run)):
        src = (ctx.root / "crates/thala-store/src/facts" / (module + ".rs")).read_text()
        found = re.findall('"(' + re.escape(prefix) + '[^"]*)"', src)
        check(len(found) == 1 and "\\" not in found[0], "無法取得唯一的模型查詢")
        tool = compile_probe(
            ctx,
            name,
            support="const QUERY:&str="
            + json.dumps(found[0], ensure_ascii=False)
            + ";",
        )
        variants.append((version, ctx, tool))
        cases = ctx.run(tool)
        lines = cases.text().splitlines()
        check(
            len(lines) == count
            and sum(line.startswith('{"Err":') for line in lines) == errors,
            "模型查詢成功與錯誤數目不符",
        )
        hashes.append(digest(cases.stdout))
    check(hashes[0] == hashes[1], "模型查詢結果、順序或第一個錯誤不同")

    cpu = str(min(os.sched_getaffinity(0)))
    rows = []
    for size in SIZES[name]:
        label = "-".join(map(str, size))
        path = run.work / (label + ".db")
        run.run(variants[1][2], "seed", path, *map(str, size))
        trials = 9 if name == "model_performance" else 3 if size[0] >= 2048 else 11
        expected = None
        for index in range(trials):
            for version, ctx, tool in variants[::-1] if index % 2 else variants:
                sample = ctx.run("taskset", "-c", cpu, tool, "measure", path)
                if expected is None:
                    expected = sample.stdout.read_bytes()
                check(
                    expected.startswith(b"[")
                    and sample.stdout.read_bytes() == expected,
                    "模型量測的內容不一致",
                )
                if index or name != "model_performance":
                    rows.append(
                        {
                            "version": version,
                            "workload": label,
                            "round": index
                            if name == "model_performance"
                            else index + 1,
                            "ns": int(sample.stderr.read_text()),
                            **sample.metrics(),
                        }
                    )
        path.unlink()
    return {
        "baseline": rev,
        "cases": count,
        "errors": errors,
        "sha256": hashes[0],
        "cpu": int(cpu),
        **record(run, rows),
    }
