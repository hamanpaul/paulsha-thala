"""比較編譯設定時隔離各自的產物，對同一組輸入跑三種建置的所有排列。"""

from __future__ import annotations

import json
import os
import re
import shutil
import statistics
import time
from itertools import permutations
from pathlib import Path

from .build import BINS, artifacts, release
from .compare import paired
from .inventory import inventory_result
from .measure import example, trial
from .process import Run, check
from .release import binary_sizes, inspect_bins, size_totals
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
    "domain": (
        'profile.release.package.thala-domain.opt-level="z"',
        'profile.release.package.thala-git.opt-level="s"',
        'profile.release.package.clap_builder.opt-level="s"',
    ),
    "tools": tuple(
        f'profile.release.package.{name}.opt-level="z"'
        for name in (
            "thala-init",
            "thala-git",
            "clap",
            "clap_builder",
            "clap_lex",
            "anstream",
            "anstyle",
            "walkdir",
            "unicode-normalization",
        )
    ),
    # 明列的套件仍採用 Cargo.toml 設定，包含 SQLite。
    "libraries": ('profile.release.package."*".opt-level="z"',),
    "rusqlite": ('profile.release.package.rusqlite.opt-level="z"',),
    "serde_json": ('profile.release.package.serde_json.opt-level="z"',),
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


def options(run: Run, name: str) -> tuple[str, ...]:
    if name in OPTIONS:
        return OPTIONS[name]
    # 使用工具鏈自帶的 ld.lld，避免安裝系統 linker，並只在這份建置啟用。
    flags = []
    if name == "relr":
        flags.append("-Clink-arg=-Wl,-z,pack-relative-relocs")
    if name in ("outline", "outline-ir"):
        flags.append("-Cllvm-args=-enable-machine-outliner=always")
        if name == "outline-ir":
            flags.append("-Cllvm-args=-ir-outliner")
    if name in ("merge", "merge-lld", "merge-safe"):
        flags.append("-Cllvm-args=-enable-merge-functions")
    if name in ("lld", "relr", "safe", "merge-lld", "merge-safe"):
        lib = Path(run.run("rustc", "--print", "target-libdir").text().strip())
        tools = lib.parent / "bin" / "gcc-ld"
        check(os.access(tools / "ld.lld", os.X_OK), "需要工具鏈的 ld.lld")
        flags.extend((f"-Clink-arg=-B{tools}", "-Clink-arg=-fuse-ld=lld"))
        if name.endswith("safe"):
            flags.append("-Clink-arg=-Wl,--icf=safe")
    check(bool(flags), "未知的建置設定")
    return ("build.rustflags=" + json.dumps(flags, ensure_ascii=False),)


def loader_info(output: str) -> dict:
    """取 readelf 的載入器、相依庫、版本需求與相對重定位表。"""
    interp = re.findall(r"Requesting program interpreter: ([^\]]+)\]", output)
    needed = re.findall(r"\(NEEDED\)\s+Shared library: \[([^\]]+)\]", output)
    versions = {}
    remaining = 0
    for line in output.splitlines():
        if file := re.search(r"\bFile: (\S+)\s+Cnt: (\d+)", line):
            check(remaining == 0, "前一個相依庫的版本需求不完整")
            library = file[1]
            check(
                library in needed and library not in versions, "無法配對 ELF 版本需求"
            )
            versions[library] = []
            remaining = int(file[2])
        elif version := re.search(r"\bName: (\S+)\s+Flags:", line):
            check(remaining > 0, "相依庫的版本需求超過宣告數量")
            versions[library].append(version[1])
            remaining -= 1
    check(
        len(interp) == 1 and needed and versions and remaining == 0,
        "ELF 載入資訊不完整",
    )
    return {
        "interpreter": interp[0],
        "needed": needed,
        "versions": {k: sorted(v) for k, v in versions.items()},
        "relr": "(RELR)" in output,
    }


def profiles(run: Run, first: str, second: str) -> dict:
    labels = ("merge" if first == "merge-lld" else "default", first, second)
    check(
        len(set(labels)) == 3,
        "需要互異的建置設定",
    )
    settings = {name: options(run, name) for name in labels}
    cpu = str(min(os.sched_getaffinity(0)))
    timer = build_meter(run)
    envs = {}
    builds = {}
    loaders = {}
    for name in labels:
        ctx = Run(run.root, run.work / name, run.out / name, run.end - time.monotonic())
        target = ctx.target / "testpilot-profiles" / name
        tools = release(
            ctx, *BINS, env={"CARGO_TARGET_DIR": str(target)}, settings=settings[name]
        )
        builds[name] = inspect_bins(ctx, "native", binaries=tools)
        if "relr" in labels:
            loaders[name] = {
                key: loader_info(
                    ctx.run("readelf", "-W", "-l", "-d", "-V", path).text()
                )
                for key, path in tools.items()
            }
            if name == "relr":
                check(
                    all(info["relr"] for info in loaders[name].values()), "未啟用 RELR"
                )
        if name != labels[0]:
            paired(ctx, {}, builds[labels[0]], builds[name])
        envs[name] = (ctx, tools["thala"])
    extra = {}
    if loaders:
        extra["loader_changes"] = {
            name: [tool for tool in BINS if info[tool] != loaders[labels[0]][tool]]
            for name, info in loaders.items()
        }
        (run.out / "loaders.json").write_text(json.dumps(loaders, indent=2) + "\n")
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
                        "cpu_s": observed["user_s"] + observed["system_s"],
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
                for key in ("ns", "cpu_s", "peak_rss_kib")
            }
            for name in labels
        }
    (run.out / "profiles.json").write_text(
        json.dumps(
            {name: {"settings": settings[name], **builds[name]} for name in labels},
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
        **extra,
        "bytes": {name: result["total_bytes"] for name, result in builds.items()},
    }


def test_profiles(run: Run) -> dict:
    # 與正式執行檔分開，以相同的四個 libtest 目標比較冷建置與完整執行。
    selected = {"thala_daemon", "lifecycle", "release", "m5_trial_gate"}
    profiles = {}
    reference = None
    for label, flags in (
        ("default", ()),
        ("opt1", ("--config", "profile.test.package.thala-daemon.opt-level=1")),
    ):
        ctx = Run(
            run.root, run.work / label, run.out / label, run.end - time.monotonic()
        )
        ctx.target = ctx.work / "target"
        ctx.env["CARGO_TARGET_DIR"] = str(ctx.target)
        cargo = (
            "cargo",
            "test",
            "--locked",
            "-p",
            "thala-daemon",
            "--features",
            "test-support",
            "--lib",
            "--test",
            "lifecycle",
            "--test",
            "release",
            "--test",
            "m5_trial_gate",
            *flags,
        )
        build = ctx.run(*cargo, "--no-run", "--message-format=json-render-diagnostics")
        targets = {}
        for item in artifacts(build):
            if not item["profile"]["test"] or not item["executable"]:
                continue
            name = item["target"]["name"]
            check(name not in targets, "重複的測試執行檔")
            targets[name] = Path(item["executable"])
        check(set(targets) == selected, "測試建置清單不同")
        sizes = size_totals(binary_sizes(ctx, targets))
        outcome = ctx.run(*cargo, "--no-fail-fast", merge=True)
        counts, execution = inventory_result(ctx, outcome)
        if reference is None:
            reference = counts
        check(
            reference == counts and counts["targets"].total() == len(selected),
            "測試名稱、次數或忽略狀態不同",
        )
        profiles[label] = {
            "settings": flags,
            "build": build.metrics(),
            "test": execution,
            "sizes": sizes,
        }
    (run.out / "test-profiles.json").write_text(json.dumps(profiles, indent=2) + "\n")
    return {
        "profiles": len(profiles),
        "targets": len(selected),
        "tests": reference["tests"].total(),
        "skipped": reference["ignored"].total(),
    }


def sqlite_counters(run: Run) -> dict:
    # 僅比較獨立的測試產物，避免改變正式版的統計介面或沿用其他 profile 的快取。
    cargo = ("cargo", "test", "--locked", "-p", "thala-testkit", "--lib")
    contexts = {}
    for setting in (1, 0):
        label = f"memstatus-{setting}"
        ctx = Run(
            run.root, run.work / label, run.out / label, run.end - time.monotonic()
        )
        ctx.target = ctx.work / "target"
        ctx.env["CARGO_TARGET_DIR"] = str(ctx.target)
        ctx.env["LIBSQLITE3_FLAGS"] = f"-DSQLITE_DEFAULT_MEMSTATUS={setting}"
        ctx.run(*cargo, "--no-run")
        libs = list(ctx.target.glob("debug/build/libsqlite3-sys-*/out/libsqlite3.a"))
        check(len(libs) == 1, "找不到唯一的 SQLite 靜態程式庫")
        disabled = b"DEFAULT_MEMSTATUS=0\x00" in libs[0].read_bytes()
        check(disabled == (setting == 0), "SQLite 的記憶體統計選項不符")
        contexts[setting] = ctx
    reference = None
    samples = []
    for threads in (1, 4, 10):
        for round_id in range(4):
            for setting in (1, 0) if round_id % 2 == 0 else (0, 1):
                ctx = contexts[setting]
                outcome = ctx.run(*cargo, "--", f"--test-threads={threads}", merge=True)
                counts, execution = inventory_result(ctx, outcome)
                if reference is None:
                    reference = counts
                check(counts == reference, "測試名稱、次數或忽略狀態不同")
                samples.append(
                    dict(
                        memstatus=setting,
                        threads=threads,
                        round=round_id + 1,
                        **execution,
                    )
                )
                (run.out / "samples.json").write_text(
                    json.dumps(samples, indent=2) + "\n"
                )
    return {
        "profiles": len(contexts),
        "samples": len(samples),
        "tests": reference["tests"].total(),
        "skipped": reference["ignored"].total(),
    }
