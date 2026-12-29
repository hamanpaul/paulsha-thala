"""固定輸入和執行順序。比較命令輸出及計時，並驗證 Linux 等候的退路。"""

from __future__ import annotations

import hashlib
import json
import os
import statistics
from collections.abc import Callable

from .build import PROBES, compile_probe, digest
from .compare import baseline, paired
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


def build_pair(
    run: Run, before: Run, name: str, *, support: str | Callable[[Run], str] = ""
) -> list:
    return [
        (
            label,
            ctx,
            compile_probe(
                ctx, name, support=support(ctx) if callable(support) else support
            ),
        )
        for label, ctx in (("baseline", before), ("candidate", run))
    ]


def snapshot_starts(run: Run) -> dict:
    from .measure import create_snapshots

    cpus = sorted(os.sched_getaffinity(0))[:8]
    check(len(cpus) > 1, "單核與平行讀取對照至少要兩個可用的 CPU")
    before, rev = baseline(run)
    variants = build_pair(run, before, "snapshots")
    db = run.work / "snapshot.sqlite"
    create_snapshots(run, variants[1][2], db, "30000")
    source = digest(db)
    timer = build_meter(run)
    outputs = set()
    rows = []
    # 每次都從新程序開啟同一份資料庫，避免連線內的重讀快取掩蓋首次成本。
    for index in range(9):
        for mode, group in (("single", cpus[:1]), ("parallel", cpus)):
            mask = ",".join(map(str, group))
            for label, ctx, tool in variants[::-1] if index % 2 else variants:
                sample = ctx.run(
                    "taskset", "-c", mask, timer, tool, "tick", db, "3", cwd=ctx.work
                )
                measured = read_clock(ctx.work)
                outputs.add(digest(sample.stdout))
                rows.append(
                    {
                        "workload": mode,
                        "round": index + 1,
                        "version": label,
                        "cpus": group,
                        "cpu_ns": round(
                            (measured["user_s"] + measured["system_s"]) * 1e9
                        ),
                        **measured,
                    }
                )
    check(len(outputs) == 1 and digest(db) == source, "snapshot 輸入或輸出不一致")
    return {"baseline": rev, "cpus": cpus, "sha256": outputs.pop(), **record(run, rows)}


def ledger(run: Run) -> dict:
    before, rev = baseline(run)
    variants = build_pair(run, before, "ledger")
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
    variants = build_pair(run, before, "ship_paths")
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


STARTUP = (
    ("thala", "--help"),
    ("thala", "trial", "--help"),
    ("thala", "--build-info"),
    ("thala-installer", "--help"),
    ("thala-core", "--release-manifest"),
    ("thala-daemon", "--build-info"),
    ("thala", "--not-an-option"),
)


def build_meter(run: Run):

    timer = run.work / "timer"
    run.run(
        "cc",
        "-std=c11",
        "-Wall",
        "-Wextra",
        "-Werror",
        "-O2",
        PROBES / "meter.c",
        "-o",
        timer,
    )
    return timer


def read_clock(directory) -> dict:
    path = directory / "clock.json"
    measured = json.loads(path.read_text())
    path.unlink()
    check(
        measured["ns"] > 0 and measured["peak_rss_kib"] > 0,
        "缺少有效的 CLI 計時或記憶體資訊",
    )
    return measured


def trial_commands():
    paths = [(), ("judgment-status",), ("preflight",), ("egress-verdict",)]
    for name, leaves in {
        "freeze": ("install", "status", "supersede"),
        "lane": ("open", "close"),
        "issue": ("skip", "add-rc-defect"),
        "envelope": ("status", "suspend", "resume"),
        "throttle": ("status",),
        "parallel-window": ("certify",),
        "reservation": ("audit",),
        "isolation": ("resolve", "list"),
    }.items():
        paths.append((name,))
        paths.extend((name, part) for part in leaves)
    for path in paths:
        yield "thala", "trial", *path, "--help"
        yield "thala", "help", "trial", *path
        yield "thala", "--config", "unused", "trial", *path, "--help"
        yield "thala", "trial", *path, "--not-an-option"


def startup(run: Run, group: str = "default") -> dict:
    from .build import release
    from .release import validate_manifest

    check(group in ("default", "trial"), "未知的 CLI 量測組合")
    commands = STARTUP if group == "default" else tuple(trial_commands())
    before, rev = baseline(run)
    timer = build_meter(run)
    variants = []
    rounds = 51 if group == "default" else 7
    for label, ctx in (("baseline", before), ("candidate", run)):
        tools = release(ctx, *sorted({args[0] for args in commands}))
        tree = ctx.run("git", "rev-parse", "HEAD^{tree}").text().strip()
        variants.append(
            (
                label,
                ctx,
                tools,
                tree,
                digest(tools["thala-core"]) if "thala-core" in tools else None,
            )
        )
    rows = []
    for exe, *args in commands:
        reference = None
        for index in range(rounds + 1):
            for label, ctx, tools, tree, sha in (
                variants[::-1] if index % 2 else variants
            ):
                sample = ctx.run(
                    timer,
                    tools[exe],
                    *args,
                    cwd=ctx.work,
                    require_success=False,
                    limit=15,
                )
                check(
                    sample.exit_code == (2 if args[-1] == "--not-an-option" else 0),
                    "CLI 結束狀態不符",
                )
                output = sample.stdout.read_bytes()
                if args[-1] == "--build-info":
                    output = json.loads(output)
                    check(
                        output.pop("source_tree") == tree
                        and output["build_flavor"] == "release",
                        "執行檔來源不符",
                    )
                elif args[-1] == "--release-manifest":
                    output = json.loads(output)
                    validate_manifest(output, sha)
                outcome = (output, sample.stderr.read_bytes())
                if reference is None:
                    reference = outcome
                check(reference == outcome, f"{exe} {args} 輸出或錯誤訊息不一致")
                measured = read_clock(ctx.work)
                if index:
                    rows.append(
                        {
                            "version": label,
                            "round": index,
                            "workload": " ".join([exe, *args]),
                            "exit_code": sample.exit_code,
                            "stdout": sample.stdout.name,
                            "stderr": sample.stderr.name,
                            **measured,
                        }
                    )
    return {"baseline": rev, **record(run, rows)}


def paired_cpus(allowed):
    # 同一核的第二輪只能在第一輪結束後開始。
    cpus = sorted(allowed)
    return (cpus[0], cpus[len(cpus) // 2], cpus[-1])


def pinned(run: Run, *modes: str) -> dict:
    import shutil
    import time
    from concurrent.futures import ThreadPoolExecutor

    from .build import release
    from .measure import EGRESS_COMMANDS, example, trial, trial_expected

    before, rev = baseline(run)
    timer = build_meter(run)
    demo = example(run)
    tools = {
        version: release(ctx, "thala")["thala"]
        for version, ctx in (("baseline", before), ("candidate", run))
    }
    modes = modes or ("dense", "evidence")
    expected = trial_expected()
    for mode in modes:
        run.run(demo, EGRESS_COMMANDS[mode], run.work / mode)

    cpus = paired_cpus(os.sched_getaffinity(0))

    def measure_cpu(cpu):
        rows = []
        for index, assigned in enumerate(cpus):
            if assigned != cpu:
                continue
            label = f"round-{index + 1}"
            ctx = Run(
                run.root, run.work / label, run.out / label, run.end - time.monotonic()
            )
            for mode in modes[::-1] if index % 2 else modes:
                folder = ctx.work / mode
                source = run.work / mode
                order = list(tools)
                if bool(index % 2) != (mode == "dense"):
                    order.reverse()
                for version in order:
                    shutil.copytree(source, folder)
                    config = folder / "config.json"
                    config.write_text(
                        config.read_text().replace(str(source), str(folder))
                    )
                    result = trial(
                        ctx,
                        tools[version],
                        folder,
                        launcher=("taskset", "-c", str(cpu), timer),
                    )
                    measured = read_clock(folder)
                    check(
                        all(result[k] == v for k, v in expected[mode].items()),
                        f"{mode} 輸出、外連判定或輸入摘要不符",
                    )
                    rows.append(
                        {
                            **result,
                            **measured,
                            "cpu": cpu,
                            "version": version,
                            "round": index + 1,
                            "workload": mode,
                        }
                    )
                    shutil.rmtree(folder)
        return rows

    with ThreadPoolExecutor(max_workers=len(set(cpus))) as pool:
        rows = [
            entry
            for group in pool.map(measure_cpu, sorted(set(cpus)))
            for entry in group
        ]
    return {"baseline": rev, "cpus": list(cpus), **record(run, rows)}


COSTS = (
    ("sorted", 8, 120000),
    ("sorted", 128, 3000),
    ("sorted", 8192, 1),
    ("reverse", 8192, 1),
    ("shuffled", 8192, 1),
    ("mixed", 8192, 2),
    ("observed", 8192, 200),
    ("rare", 8192, 200),
    ("prices", 8192, 1),
    ("shuffled", 32768, 1),
    ("sorted", 32768, 1),
    ("prices", 32768, 1),
)


def usage_cost(run: Run) -> dict:
    before, rev = baseline(run)
    variants = build_pair(
        run, before, "usage_cost", support=(PROBES / "cpu.rs").read_text()
    )
    cpu = str(min(os.sched_getaffinity(0)))
    rows = []
    for mode, count, loops in COSTS:
        expected = None
        for index in range(7 if count == 32768 else 11):
            for label, ctx, tool in variants[::-1] if index % 2 else variants:
                sample = ctx.run(
                    "taskset", "-c", cpu, tool, mode, str(count), str(loops)
                )
                ns, cpu_ns, *totals = map(int, sample.text().split())
                if expected is None:
                    expected = totals
                check(
                    ns > 0 and cpu_ns > 0 and len(totals) == 3 and totals == expected,
                    "計價、估算或缺價筆數不一致",
                )
                rows.append(
                    {
                        "workload": f"{mode}-{count}",
                        "iterations": loops,
                        "round": index + 1,
                        "version": label,
                        "ns": ns,
                        "totals": totals,
                        "cpu_ns": cpu_ns,
                        **sample.metrics(),
                    }
                )
    return {"baseline": rev, "cpu": int(cpu), **record(run, rows)}


def statx_count(lines: list[str]) -> int:
    # 對開啟的檔案呼叫時，AT_EMPTY_PATH 的路徑是空字串。-y 提供描述元對應的檔名。
    return sum(
        s.startswith("statx(") and "/proc/" in s and ("/stat>" in s or '/stat"' in s)
        for s in lines
    )


def installer_processes(run: Run) -> dict:
    before, rev = baseline(run)
    variants = build_pair(run, before, "installer_processes")
    cpu = str(min(os.sched_getaffinity(0)))
    rows = []
    for index in range(8):
        for label, ctx, tool in variants[::-1] if index % 2 else variants:
            sample = ctx.run("taskset", "-c", cpu, tool, "32", "命令  參數", " ")
            scans, seen, elapsed, cpu_ns = map(int, sample.text().split())
            check(
                scans == 32 and seen >= scans and min(elapsed, cpu_ns) > 0,
                "程序清查次數、筆數或計時不符",
            )
            rows.append(
                {
                    "workload": "installer-process-cpu",
                    "version": label,
                    "round": index + 1,
                    "iterations": scans,
                    "records": seen,
                    "ns": elapsed,
                    "cpu_ns": cpu_ns,
                    **sample.metrics(),
                }
            )
    return {"baseline": rev, "cpu": int(cpu), **record(run, rows)}


def process_start(run: Run) -> dict:
    before, rev = baseline(run)
    variants = build_pair(run, before, "process_start")
    cpu = str(min(os.sched_getaffinity(0)))
    traces = {}
    for label, ctx, tool in variants:
        path = ctx.out / "statx.trace"
        result = ctx.run(
            "strace", "-qq", "-y", "-e", "trace=statx,openat", "-o", path, tool, "200"
        )
        lines = path.read_text().splitlines()
        check(
            result.text().split()[0] == "200"
            and sum("openat(" in s and '/stat"' in s for s in lines) == 201,
            "未逐次讀取程序的 stat",
        )
        traces[label] = statx_count(lines)
    rows = []
    for index in range(10):
        for label, ctx, tool in variants[::-1] if index % 2 else variants:
            sample = ctx.run("taskset", "-c", cpu, tool, "160000")
            calls, ns = map(int, sample.text().split())
            check(calls == 160000 and ns > 0, "程序啟動時間查詢次數或計時不符")
            rows.append(
                {
                    "workload": "procfs",
                    "version": label,
                    "round": index + 1,
                    "iterations": calls,
                    "ns": ns,
                    **sample.metrics(),
                }
            )
    return {
        "baseline": rev,
        "cpu": int(cpu),
        "statx": traces,
        "candidate_statx": traces["candidate"],
        **record(run, rows),
    }


def job_windows(run: Run) -> dict:
    return paired_outputs(run, "job_windows", "容器與 job 時窗", 8192, 30)


def workflow_cycles(run: Run) -> dict:
    return paired_outputs(run, "workflow_cycles", "工作流程依賴", 16807, 6)


def paired_outputs(
    run: Run,
    probe: str,
    title: str,
    checks: int,
    workloads: int,
    *,
    support: str | Callable[[Run], str] = "",
) -> dict:
    before, rev = baseline(run)
    variants = build_pair(run, before, probe, support=support)
    hashes = []
    for _, ctx, tool in variants:
        output = ctx.run(tool)
        with output.stdout.open("rb") as f:
            check(
                sum(1 for line in f if line.startswith(b"[")) == checks,
                f"{title}案例數不同",
            )
        hashes.append(digest(output.stdout))
    check(hashes[0] == hashes[1], f"{title}輸出或順序不同")
    cpu = str(min(os.sched_getaffinity(0)))
    rows = []
    expected = {}
    for trial in range(8):
        for version, ctx, tool in variants[::-1] if trial % 2 else variants:
            sample = ctx.run("taskset", "-c", cpu, tool, "measure")
            seen = set()
            for line in sample.text().splitlines():
                name, iterations, ns, answer = line.split(maxsplit=3)
                check(
                    name not in seen
                    and int(iterations) > 0
                    and int(ns) > 0
                    and answer.startswith("[")
                    and expected.setdefault(name, answer) == answer,
                    f"{title}計時輸出或判定不同",
                )
                seen.add(name)
                if trial:
                    rows.append(
                        {
                            "workload": name,
                            "version": version,
                            "round": trial,
                            "iterations": int(iterations),
                            "ns": int(ns),
                        }
                    )
            check(
                len(seen) == workloads and seen == expected.keys(),
                f"{title}的量測資料不完整",
            )
    return {
        "baseline": rev,
        "cpu": int(cpu),
        "checks": checks,
        "sha256": hashes[0],
        **record(run, rows),
    }


def probe_child(run: Run) -> dict:
    src = run.root / "crates/thala-daemon/src/platform/unix_probe_socket.rs"
    (run.work / "probe_socket.rs").write_bytes(src.read_bytes())
    tool = compile_probe(run, "probe_child", support="mod probe_socket;")
    sample = run.run(tool)
    return {
        "checks": int(sample.text()),
        "source_sha256": digest(src),
        **sample.metrics(),
    }


def capture_events(path) -> tuple[int, str]:
    session = path.stem
    for source in ("conntrack", "docker0"):
        path.with_suffix(f".jsonl.{source}.stderr").touch()
        path.with_suffix(f".jsonl.{source}.drained").write_bytes(b"complete\n")
    # 每一筆的時間、位址和連接埠都由序號決定，不依賴外部流量或容器。
    count = 524288
    events = hashlib.sha256(b"[")
    with path.open("wb") as stream:
        for n in range(count):
            event = {
                "observed_unix_ms": 1790812800000 + n,
                "container_addr": f"192.0.2.1:{10000 + n % 50000}",
                "remote_addr": f"198.51.100.{1 + n % 254}:443",
                "proto": "tcp",
                "sni": "test.example" if n % 2 else None,
                "dns_qname": None,
                "session": session,
            }
            stream.write(json.dumps(event).encode() + b"\n")
            if n:
                events.update(b",")
            events.update(
                json.dumps(event, sort_keys=True, separators=(",", ":")).encode()
            )
    events.update(b"]")
    return count, events.hexdigest()


def capture_receipts(run: Run) -> dict:
    """只產生一次輸入，兩版都核對原始內容、完整收據與封存後改動。"""
    before, revision = baseline(run)
    session = "20261001000000-0001"
    path = run.work / f"{session}.jsonl"
    count, events = capture_events(path)
    identity = ("test", "192.0.2.1")
    raw = digest(path)
    rows = []
    for version, ctx in (("baseline", before), ("candidate", run)):
        tool = ctx.root / "scripts/container/thala-ctl.d/capture-integrity.py"
        cmd = ("python3", "-I", "-B", tool)
        ctx.run(*cmd, "start", path, *identity, str(os.getpid()))
        receipt = path.with_suffix(".jsonl.integrity.json")
        started = json.loads(receipt.read_bytes())
        sealed = ctx.run(*cmd, "seal", path, *identity)
        expected = dict(
            started,
            events_sha256=raw,
            events_digest=events,
            ended_unix_ms=started["checked_unix_ms"],
        )
        check(json.loads(receipt.read_bytes()) == expected, "封存內容不同")
        verified = ctx.run(*cmd, "verify", path)
        for result in (sealed, verified):
            check(
                not result.text() and not result.stderr.stat().st_size, "有未預期的輸出"
            )
        with path.open("r+b") as stream:
            stream.seek(-1, os.SEEK_END)
            stream.write(b" ")
        changed = ctx.run(*cmd, "verify", path, require_success=False)
        check(
            changed.exit_code == 1
            and not changed.text()
            and not changed.stderr.stat().st_size,
            "未拒絕長度相同但位元組不同的外連紀錄",
        )
        check(json.loads(receipt.read_bytes()) == expected, "驗證改寫了收據")
        for workload, sample in (("seal", sealed), ("verify", verified)):
            rows.append(
                dict(
                    sample.metrics(),
                    workload=workload,
                    version=version,
                    round=1,
                    ns=sample.elapsed_ns,
                )
            )
        receipt.unlink()
        with path.open("r+b") as stream:
            stream.seek(-1, os.SEEK_END)
            stream.write(b"\n")
        check(digest(path) == raw, "外連紀錄未還原")
    return dict(
        baseline=revision,
        records=count,
        input_bytes=path.stat().st_size,
        input_sha256=raw,
        events_digest=events,
        **record(run, rows),
    )


def host_verdict(run: Run) -> dict:
    """共用一份已封存的事件，核對 Docker 接收到的完整請求和退出收據。"""
    before, revision = baseline(run)
    root = run.work / "host"
    directory = root / "audit/egress"
    directory.mkdir(parents=True)
    path = directory / "session.jsonl"
    count, events = capture_events(path)
    raw = digest(path)
    tool = run.root / "scripts/container/thala-ctl.d/capture-integrity.py"
    identity = (path, "test", "192.0.2.1")
    run.run("python3", "-I", "-B", tool, "start", *identity, str(os.getpid()))
    run.run("python3", "-I", "-B", tool, "seal", *identity)
    receipt = path.with_suffix(".jsonl.integrity.json")
    data = json.loads(receipt.read_bytes())
    check(
        data["events_digest"] == events and data["events_sha256"] == raw, "封存摘要不符"
    )
    expected = hashlib.sha256(b'{"session": "session", "events": [')
    with path.open("rb") as stream:
        for n, line in enumerate(stream):
            if n:
                expected.update(b", ")
            expected.update(line.rstrip(b"\n"))
    expected.update(b'], "integrity": ' + json.dumps(data).encode() + b"}\n")

    def measure(ctx: Run) -> dict:
        sample = ctx.run(
            "bash",
            "-c",
            r"""
set -euo pipefail
source "$1/common.sh"
source "$1/egress-capture.sh"
docker() {
    [[ "$1 $2 $3 $4 $5" == "exec -i --user thala-core test" ]] || return 1
    cat > "$THALA_HOST_ROOT/received" || return 1
    echo ok
    return 100
}
thala_ctl_egress_verdict --session session
""",
            "test",
            ctx.root / "scripts/container/thala-ctl.d",
            env={"THALA_HOST_ROOT": str(root), "THALA_CONTAINER": "test"},
        )
        check(
            sample.text() == "OK 外連判定完成\nok\n"
            and not sample.stderr.stat().st_size,
            "退出收據不符",
        )
        sent = root / "received"
        check(digest(sent) == expected.hexdigest(), "送入容器的位元組不符")
        check(
            digest(path) == raw and json.loads(receipt.read_bytes()) == data,
            "改寫了證據",
        )
        sent.unlink()
        return dict(
            sample.metrics(),
            input_bytes=path.stat().st_size,
            records=count,
            request_sha256=expected.hexdigest(),
        )

    return paired(run, {"baseline": revision}, measure(before), measure(run))
