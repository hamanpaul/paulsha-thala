"""用 Linux smaps 分解 RSS。峰值仍以獨立行程的 GNU time 為準。"""

from __future__ import annotations

import json
import os
import re
import shutil
import statistics
import time
from collections import Counter
from pathlib import Path

from .build import compile_probe, release
from .measure import create_snapshots, example, tick, tick_tool, trial, trial_expected
from .process import Run, check
from .release import symbol_build


def mappings(data: str) -> dict:
    totals = Counter()
    name = "anon"
    for line in data.splitlines():
        if line.startswith("Rss:"):
            totals[name] += int(line.split()[1])
        elif "-" in line.split(" ", 1)[0]:
            fields = line.split(maxsplit=5)
            name = Path(fields[5]).name if len(fields) == 6 else "anon"
            if name.startswith(("ld-linux", "lib")):
                name = "dynamic"
    return {"total": sum(totals.values()), **totals}


def memory(run: Run) -> dict:
    cli = release(run, "thala")["thala"]
    tick_bin = tick_tool(run)
    source = run.work / "source.sqlite"
    create_snapshots(run, compile_probe(run, "snapshots"), source, "30000")
    demo = example(run)
    cases = trial_expected()
    modes = ("true", "info", "help", "tick-help", "evidence", "dense", "tick")
    groups = {}
    for mode in modes:
        root = run.work / mode
        original = run.work / (mode + "-original")
        if mode in ("dense", "evidence"):
            run.run(demo, "prepare" if mode == "evidence" else "prepare-dense", root)
            root.rename(original)
        group = groups[mode] = []
        for index in range(3):
            samples = []

            def observe(pid, samples=samples):
                # GNU time 的直屬子程序才是受測程式。短命令可能在取樣間隔內結束。
                try:
                    child = Path(f"/proc/{pid}/task/{pid}/children").read_text().split()
                    if child:
                        data = Path(f"/proc/{int(child[0])}/smaps").read_text()
                        if data:
                            samples.append(mappings(data))
                except (ProcessLookupError, FileNotFoundError):
                    pass

            base = f"{mode}-{index + 1}"
            ctx = Run(
                run.root, run.work / base, run.out / base, run.end - time.monotonic()
            )
            if mode in ("dense", "evidence"):
                shutil.copytree(original, root)
                result = trial(ctx, cli, root, observe=observe)
                shutil.rmtree(root)
                expected = cases[mode]
                check(
                    all(result[k] == v for k, v in expected.items()),
                    "外連判定或摘要不符",
                )
            elif mode == "tick":
                result = tick(ctx, tick_bin, source, "25", observe=observe)
                check(
                    result["replays"] == 25 and result["open_claims"] == 1,
                    "tick 重讀次數或 claim 數量不符",
                )
            else:
                args = {
                    "true": ["/usr/bin/true"],
                    "info": [cli, "--build-info"],
                    "help": [cli, "--help"],
                    "tick-help": [tick_bin, "--help"],
                }
                result = ctx.run(*args[mode], observe=observe).metrics()
            group.append(
                {
                    **result,
                    "observations": len(samples),
                    "largest_kib": max(samples, key=lambda x: x["total"], default={}),
                }
            )
        if mode in ("dense", "evidence", "tick"):
            check(
                any(r["largest_kib"].get("total") for r in group),
                "無法讀取受測程式的 smaps",
            )
    (run.out / "mappings.json").write_text(json.dumps(groups, indent=2) + "\n")
    return {
        "workloads": len(groups),
        "samples": sum(map(len, groups.values())),
        "median_peak_rss_kib": {
            k: statistics.median(row["peak_rss_kib"] for row in v)
            for k, v in groups.items()
        },
    }


def peak_heap(data: str) -> dict:
    snapshots = re.split(r"^snapshot=\d+$", data, flags=re.MULTILINE)[1:]
    peaks = [item for item in snapshots if "\nheap_tree=peak\n" in item]
    check(len(peaks) == 1, "需要唯一的 Massif 尖峰")
    fields = re.findall(r"^mem_(heap|heap_extra)_B=(\d+)$", peaks[0], re.MULTILINE)
    values = {k + "_bytes": int(v) for k, v in fields}
    check(
        len(fields) == len(values) == 2 and values["heap_bytes"] > 0,
        "缺少 Massif 尖峰位元組數",
    )
    return values


def evidence_heap(run: Run) -> dict:
    cli = symbol_build(run, "thala")["thala"]
    root = run.work / "evidence"
    run.run(example(run), "prepare", root)
    trace = run.out / "massif.out"
    result = trial(
        run,
        cli,
        root,
        launcher=(
            "valgrind",
            "--tool=massif",
            "--peak-inaccuracy=0.1",
            f"--log-file={run.out / 'massif.log'}",
            f"--massif-out-file={trace}",
        ),
        env={k: os.environ[k] for k in ("VALGRIND_LIB",) if k in os.environ},
    )
    expected = trial_expected()["evidence"]
    check(all(result[k] == v for k, v in expected.items()), "外連判定或摘要不符")
    return {
        **peak_heap(trace.read_text(errors="replace")),
        **{k: result[k] for k in expected},
    }
