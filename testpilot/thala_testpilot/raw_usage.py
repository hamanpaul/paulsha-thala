"""比較相同原始用量與審查紀錄的結果，包含不合法的位元組與錯誤順序。"""

from __future__ import annotations

import hashlib
import json
import random
from collections import Counter
from pathlib import Path

from .build import compile_probe
from .compare import baseline
from .process import Run, check
from .timings import record

GOOD = b'{"type":"result","result":"PASS","num_turns":2,"usage":{"input_tokens":19,"output_tokens":7,"cache_read_input_tokens":11,"cache_creation_input_tokens":5}}'
EVENT = b'{"type":"progress","i":17,"content":[{"text":"observation"}],"ok":true}\n'
COMMIT = "a" * 40
UNITS = {
    "input_tokens": 19,
    "output_tokens": 7,
    "cache_read_tokens": 11,
    "cache_write_tokens": 5,
    "requests": 2,
}
EXPECTED = {
    "ok": 570,
    "(u) raw_usage_digest": 148,
    "control review usage mismatch": 697,
    "control review result invalid": 431,
    "control usage unobservable": 498,
    "control review result mismatch": 282,
    "control review raw digest mismatch": 269,
    "control usage mismatch": 177,
}


def fixture(root: Path, sample: bytes, review: bytes | None) -> dict:
    root.mkdir()
    item = dict(
        UNITS,
        pair={"repo": "owner/repo", "issue": "9"},
        control_issue=10,
        arm="direct_subagent",
        agent_model={"harness": "claude", "model": "haiku"},
        reviewer={"harness": "claude", "model": "haiku"},
        usage_source="harness_events",
        raw_usage_digest=hashlib.sha256(sample).hexdigest(),
        size_bucket="small",
        harness_version="synthetic",
        image_id="synthetic",
        base_commit=COMMIT,
        started_unix=100,
        finished_unix=200,
        first_review_passed=True,
        mergeable=True,
        integration_gate_passed=True,
        scratch_merged=True,
        regression_found=None,
        rework_rounds=0,
        interventions=0,
        load_avg_start_milli=0,
        notes="fixture",
    )
    (root / "owner#repo#9.direct-subagent.jsonl").write_bytes(sample)
    if review is not None:
        item["review"] = dict(
            UNITS,
            usage_source="harness_events",
            candidate_commit=COMMIT,
            reviewed_commit=COMMIT,
            started_unix=150,
            finished_unix=180,
            raw_usage_digest=hashlib.sha256(review).hexdigest(),
        )
        (root / "owner#repo#9.review.jsonl").write_bytes(review)
    return item


def corpus(root: Path, count: int) -> None:
    rng = random.Random(124)
    lines = [
        b" ",
        b"",
        b"\r",
        GOOD,
        GOOD[:-1] + b',"is_error":true}',
        GOOD.replace(b"PASS", b" FAIL "),
        GOOD.replace(b"PASS", b" PASS "),
        b"null",
        b"true",
        b"[]",
        b'"\xff"',
        b"{",
        b'{"type":"result"}',
        b'{"type":"result","result":"PASS"}',
        b'{"type":"result","result":"PASS","is_error":"false"}',
        b'{"type":0,"result":"FAIL"}',
        b'{"type":"other","text":"' + b"x" * 65536 + b'"}',
    ]

    def transcript():
        return rng.choice((b"\n", b"\r\n")).join(
            rng.choices(lines, k=rng.randint(0, 8))
        ) + rng.choice((GOOD, b"\r", b"\n", b""))

    for index in range(count):
        folder = root / str(index)
        a, b = (GOOD, transcript()) if index % 3 else (transcript(), GOOD)
        item = fixture(folder, a, b)
        for part in (item, item["review"]):
            if not rng.randrange(9):
                part["raw_usage_digest"] = "0" * 64
            if not rng.randrange(3):
                part.update(dict.fromkeys(UNITS, 0), usage_source="unobservable")
        if not rng.randrange(4):
            del item["review"]
        if not rng.randrange(3):
            item["first_review_passed"] = False
        for model in ("agent_model", "reviewer"):
            item[model]["harness"] = rng.choice(
                ["claude"] * 9 + ["pi", "copilot", "codex", "agy", "other"]
            )
        (folder / "input").write_text(json.dumps(item))


def workloads():
    for name, n, repeats in [
        ("single", 0, 2000),
        ("small", 256, 100),
        ("medium", 16384, 3),
        ("many", 300000, 1),
    ]:
        yield name, GOOD, b"\n  \r\n" + EVENT * n + GOOD, repeats
    yield "builder", EVENT * 300000 + GOOD + b"\r\n", None, 1
    yield (
        "longrow",
        GOOD,
        b'{"type":"text","data":"' + b"a" * (8 << 20) + b'"}\n' + GOOD,
        1,
    )
    big = b'{"type":"result","result":"' + b"b" * (8 << 20) + b'"}\n'
    yield "large-result", GOOD, big * 2 + GOOD, 1


def raw_usage(run: Run) -> dict:
    before, rev = baseline(run)
    variants = []
    for version, ctx in (("baseline", before), ("candidate", run)):
        path = ctx.root / "crates/thala-daemon/src/cli_m5/report/usage.rs"
        source = path.read_text().split("#[cfg(all(test, unix))]")[0]
        tool = compile_probe(
            ctx,
            "raw_usage",
            support="#[allow(dead_code)] mod usage {\n" + source + "\n}",
        )
        variants.append((version, ctx, tool))

    size = sum(EXPECTED.values())
    folder = run.work / "corpus"
    folder.mkdir()
    corpus(folder, size)
    first, second = (
        ctx.run(tool, "check", folder, str(size)).text() for _, ctx, tool in variants
    )
    check(first == second, "用量與審查結果逐筆比對不符")
    outcomes = Counter(json.loads(line) or "ok" for line in second.splitlines())
    check(outcomes == EXPECTED, "用量與審查的成功及錯誤次數不符")
    rows = []
    for name, raw, review, n in workloads():
        folder = run.work / name
        item = fixture(folder, raw, review)
        (folder / "input").write_text(json.dumps(item))
        for trial in range(9):
            for version, ctx, tool in variants[::-1] if trial % 2 else variants:
                result = ctx.run(tool, "measure", folder, str(n))
                rows.append(
                    {
                        "workload": name,
                        "iterations": n,
                        "round": trial + 1,
                        "version": version,
                        "ns": int(result.text()),
                        **result.metrics(),
                    }
                )
    return {
        "baseline": rev,
        "cases": size,
        "outcomes": dict(outcomes),
        **record(run, rows),
    }
