"""固定輸入和執行順序。比較命令輸出及計時，並驗證 Linux 等候的退路。"""

from __future__ import annotations

import json
import os
import statistics

from .build import compile_probe, digest
from .compare import baseline
from .containers import images, key
from .process import Run, check

LEDGERS = (
    ("sorted", 16, 5000),
    ("sorted", 512, 256),
    ("sorted", 8192, 18),
    ("reverse", 1024, 128),
    ("tie", 1024, 128),
    ("mixed", 2048, 64),
    ("balance", 8192, 200),
)
WAITS = {"nss": 64, "true": 48, "shell": 48, "pipe": 8, "sleep": 12}


def record(run: Run, rows: list[dict]) -> dict:
    (run.out / "samples.json").write_text(json.dumps(rows, indent=2) + "\n")
    ratios = {}
    for workload in sorted({r["workload"] for r in rows}):
        first, second = (
            statistics.median(
                row["ns"]
                for row in rows
                if row["workload"] == workload and row["version"] == version
            )
            for version in ("baseline", "candidate")
        )
        check(first > 0 and second > 0, "缺少有效的內部計時")
        ratios[workload] = first / second
    return {"samples": len(rows), "ratios": ratios, "workloads": len(ratios)}


def ledger(run: Run) -> dict:
    before, rev = baseline(run)
    variants = [
        (label, ctx, compile_probe(ctx, "ledger"))
        for label, ctx in (("baseline", before), ("candidate", run))
    ]
    metrics = {"baseline": rev}
    for mode in ("diff", "hold"):
        a, b = (ctx.run(tool, mode) for _, ctx, tool in variants)
        check(a.stdout.read_bytes() == b.stdout.read_bytes(), "帳本重播輸出不符")
        metrics[mode + "_sha256"] = digest(b.stdout)
        metrics[mode + "_rows"] = len(b.text().splitlines())
    rows = []
    for mode, jobs, iterations in LEDGERS:
        expected = None
        for trial in range(7):
            for label, ctx, tool in variants[::-1] if trial % 2 else variants:
                result = ctx.run(tool, mode, str(jobs), str(iterations))
                value = result.text()
                if expected is None:
                    expected = value
                check(
                    value == expected
                    and value.startswith(f"{mode} {jobs} {iterations} "),
                    "帳本判定不一致",
                )
                rows.append(
                    {
                        "workload": f"{mode}-{jobs}",
                        "iterations": iterations,
                        "round": trial + 1,
                        "version": label,
                        "ns": int(result.stderr.read_text()),
                        **result.metrics(),
                    }
                )
    return {**metrics, **record(run, rows)}


def wait_errors(run: Run) -> dict:
    tool = compile_probe(run, "wait")
    errors = [
        "normal",
        "pidfd_open:EMFILE",
        "pidfd_open:ENOSYS",
        "pidfd_open:EPERM",
        "ppoll:EINTR",
        "ppoll:ENOSYS",
    ]
    results = {}
    for name in errors:
        trace = run.out / (name.replace(":", "-") + ".trace")
        args = []
        if name != "normal":
            method, code = name.split(":")
            condition = ":when=2+" if method == "ppoll" else ""
            args = ["-e", f"inject={method}:error={code}{condition}"]
        sample = run.run(
            "strace",
            "-q",
            "-e",
            "trace=pidfd_open,ppoll,poll,clock_nanosleep,wait4",
            *args,
            "-o",
            trace,
            tool,
            "sleep",
            "5",
            limit=4,
        )
        output = sample.text().split()
        check(
            output[:3] == ["sleep", "5", "0"] and len(output) == 4,
            "關閉管線後的等待結果不符",
        )
        data = trace.read_text()
        injected = data.count("INJECTED")
        check(bool(injected) == bool(args), f"{name} 未執行預期的錯誤注入")
        results[name] = {
            "injected": injected,
            "ns": int(output[3]),
            "sleeps": data.count("clock_nanosleep("),
            "ppoll": data.count("ppoll("),
        }
    return {
        "runs": len(results),
        "injected": sum(bool(x["injected"]) for x in results.values()),
        "traces": results,
    }


def wait_pair(run: Run) -> dict:
    image = images(run, "ci-release")[key("ci-release")]
    before, rev = baseline(run)
    paths = {
        label: compile_probe(ctx, "wait")
        for label, ctx in (("baseline", before), ("candidate", run))
    }
    cpu = str(min(os.sched_getaffinity(0)))
    args = [
        "docker",
        "run",
        "--rm",
        "--pull",
        "never",
        "--network",
        "none",
        "--read-only",
        "--user",
        "65534:65534",
        "--cap-drop",
        "ALL",
        "--security-opt",
        "no-new-privileges",
        "--cpuset-cpus",
        cpu,
        "--entrypoint",
        "/bin/sh",
    ]
    for label, tool in paths.items():
        args.extend(("--mount", f"type=bind,src={tool},dst=/tmp/{label},ro"))
    # NSS 使用同一個映像的帳號資料。命令列全部來自固定清單。
    commands = []
    for mode, count in WAITS.items():
        for trial in range(9):
            for version in reversed(paths) if trial % 2 else paths:
                commands.append(
                    f"printf '{trial + 1} {version} '; /tmp/{version} {mode} {count}"
                )
    result = run.run(*args, image, "-ec", "\n".join(commands))
    rows = []
    outputs = {}
    keys = set()
    for line in result.text().splitlines():
        trial, version, mode, count, total, elapsed = line.split()
        identity = (int(trial), version, mode)
        check(
            identity not in keys
            and 1 <= int(trial) <= 9
            and version in paths
            and WAITS.get(mode) == int(count),
            "子程序測試清單不符",
        )
        keys.add(identity)
        check(outputs.setdefault(mode, total) == total, "子程序輸出長度不一致")
        rows.append(
            {
                "workload": mode,
                "iterations": int(count),
                "round": int(trial),
                "version": version,
                "ns": int(elapsed),
                "bytes": int(total),
            }
        )
    check(len(rows) == len(commands), "容器未執行所有測試")
    return {"baseline": rev, "cpu": int(cpu), **record(run, rows)}


SHIP_PATHS = (
    ("lineage", 16, 40000, 6),
    ("lineage", 128, 1000, 6),
    ("lineage", 4096, 2, 5),
    ("lineage", 32768, 1, 5),
    ("hunks", 16, 100000, 6),
    ("hunks", 128, 3500, 6),
    ("hunks", 4096, 2, 5),
    ("hunks", 32768, 1, 5),
    ("forward", 32768, 1, 5),
    ("repeated", 32768, 1, 5),
    ("grouped", 32768, 1, 5),
    ("shuffled", 32768, 1, 5),
    ("unique", 32768, 1, 5),
)


def ship_paths(run: Run) -> dict:
    before, rev = baseline(run)
    cpu = str(min(os.sched_getaffinity(0)))
    variants = [
        (label, ctx, compile_probe(ctx, "ship_paths"))
        for label, ctx in (("baseline", before), ("candidate", run))
    ]
    first, second = (ctx.run(tool) for _, ctx, tool in variants)
    check(
        first.stdout.read_bytes() == second.stdout.read_bytes(),
        "父節點或衝突區段核對失敗",
    )
    rows = []
    for mode, n, iterations, rounds in SHIP_PATHS:
        for trial in range(rounds):
            for label, ctx, tool in variants[::-1] if trial % 2 else variants:
                sample = ctx.run(
                    "taskset", "-c", cpu, tool, mode, str(n), str(iterations)
                )
                fields = sample.text().split()
                check(
                    len(fields) == 5
                    and fields[:3] == [str(n), mode, str(iterations)]
                    and fields[-1] == "ok",
                    "ship candidate 量測回覆有誤",
                )
                rows.append(
                    {
                        "workload": f"{mode}-{n}",
                        "version": label,
                        "round": trial + 1,
                        "iterations": iterations,
                        "ns": int(fields[3]),
                        **sample.metrics(),
                    }
                )
    return {
        "baseline": rev,
        "cpu": int(cpu),
        "lines": len(second.text().splitlines()),
        "sha256": digest(second.stdout),
        **record(run, rows),
    }
