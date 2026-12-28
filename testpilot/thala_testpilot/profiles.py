"""比較編譯設定時隔離各自的產物，對同一組輸入跑三種建置的所有排列。"""

from __future__ import annotations

import json
import os
import shutil
import statistics
import time
from itertools import permutations

from .build import BINS, release
from .compare import paired
from .measure import example, trial
from .process import Run, check
from .release import inspect_bins
from .timings import build_meter, read_clock

SMALL = tuple(
    f'profile.release.package.{name}.opt-level="z"'
    for name in (
        "thala-domain",
        "thala-git",
        "clap_builder",
        "clap",
        "thiserror",
        "unicode-normalization",
    )
)
SQLITE = ('profile.release.package.libsqlite3-sys.opt-level="s"',)
OPTIONS = {
    "default": (),
    "code": SMALL,
    "sql": SQLITE,
    "combined": (*SMALL, *SQLITE),
    "deps": (*SMALL, 'profile.release.package.thala-store.opt-level="z"'),
    "daemon": ('profile.release.package.thala-daemon.opt-level="z"',),
    "cold": (
        'profile.release.opt-level="z"',
        *(
            f'profile.release.package.{name}.opt-level="s"'
            for name in ("thala-domain", "thala-store", "serde_json")
        ),
        "profile.release.package.libsqlite3-sys.opt-level=2",
    ),
}


def profiles(run: Run, first: str, second: str) -> dict:
    labels = ("default", first, second)
    check(
        len(set(labels)) == 3 and all(name in OPTIONS for name in labels),
        "需要互異的建置設定",
    )
    cpu = str(min(os.sched_getaffinity(0)))
    timer = build_meter(run)
    envs = {}
    builds = {}
    for name in labels:
        ctx = Run(run.root, run.work / name, run.out / name, run.end - time.monotonic())
        target = ctx.target / "testpilot-profiles" / name
        tools = release(
            ctx, *BINS, env={"CARGO_TARGET_DIR": str(target)}, settings=OPTIONS[name]
        )
        builds[name] = inspect_bins(ctx, "native", binaries=tools)
        if name != "default":
            paired(ctx, {}, builds["default"], builds[name])
        envs[name] = (ctx, tools["thala"])
    seed = example(run)
    rows = []
    summary = {}
    for mode, command in (("dense", "prepare-dense"), ("evidence", "prepare")):
        root = run.work / mode
        original = run.work / (mode + "-original")
        run.run(seed, command, root)
        root.rename(original)
        expected = None
        for index, order in enumerate(permutations(labels), 1):
            for name in order:
                ctx, cli = envs[name]
                shutil.copytree(original, root)
                result = trial(ctx, cli, root, launcher=("taskset", "-c", cpu, timer))
                observed = read_clock(root)
                shutil.rmtree(root)
                keys = (
                    "input_sha256",
                    "verdicts",
                    "verdict_sha256",
                    "stdout_sha256",
                    "stderr_bytes",
                    "exit_code",
                )
                outcome = {key: result[key] for key in keys}
                if expected is None:
                    expected = outcome
                check(
                    outcome == expected
                    and result["stderr_bytes"] == 0
                    and result["verdicts"] == (129 if mode == "dense" else 513),
                    "不同設定的外連判定有差異",
                )
                rows.append(
                    {
                        **result,
                        **observed,
                        "profile": name,
                        "round": index,
                        "workload": mode,
                    }
                )
        summary[mode] = {
            name: {
                key: statistics.median(
                    row[key]
                    for row in rows
                    if row["workload"] == mode and row["profile"] == name
                )
                for key in ("ns", "peak_rss_kib")
            }
            for name in labels
        }
    (run.out / "profiles.json").write_text(
        json.dumps(
            {name: {"settings": OPTIONS[name], **builds[name]} for name in labels},
            indent=2,
        )
        + "\n"
    )
    (run.out / "samples.json").write_text(json.dumps(rows, indent=2) + "\n")
    return {
        "cpu": int(cpu),
        "profiles": len(builds),
        "files": sum(item["count"] for item in builds.values()),
        "samples": len(rows),
        "median": summary,
        "bytes": {name: result["total_bytes"] for name, result in builds.items()},
    }
