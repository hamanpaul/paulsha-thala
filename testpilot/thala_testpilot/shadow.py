"""用同一個測試目錄比對 shadow export 的內容、邊界與峰值記憶體。"""

from __future__ import annotations

import json
import os
import re
import tempfile
from pathlib import Path

from .build import PROBES, compile_probe, digest, executable, release
from .compare import baseline, checkout
from .domain import functions
from .process import Run, check
from .timings import record


def shadow(run: Run) -> dict:
    before, rev = baseline(run)
    variants = [
        (label, ctx, release(ctx, "thala")["thala"])
        for label, ctx in (("baseline", before), ("candidate", run))
    ]
    seed = compile_probe(run, "shadow")
    rows = []
    for count, size in ((16, 0), (512, 1024), (4096, 196608)):
        with tempfile.TemporaryDirectory(dir=run.work) as tmp:
            obs = run.run(seed, str(count), str(size), env={"TMPDIR": tmp})
            data = json.loads(obs.text())
            root = Path(data["root"]).resolve()
            check(
                root.parent == Path(tmp).resolve() and (root / "config.json").is_file(),
                "shadow 合成資料目錄不符",
            )
            bounds = data["bounds"]
            check(
                len(bounds) == 14
                and bounds == sorted(set(bounds))
                and bounds[-1] == 2**64 - 1,
                "缺少 shadow 邊界",
            )
            # 只對小型輸入匯出整份檔案。大型資料沿用結尾各事件的 seq。
            if count < 4096:
                bounds.append(0)
            for trial in range(3):
                for i, since in enumerate(bounds):
                    expected = None
                    for label, ctx, cli in (
                        variants[::-1] if (i + trial) % 2 else variants
                    ):
                        sample = ctx.run(
                            "/usr/bin/env",
                            "-i",
                            f"HOME={root / 'operator-home'}",
                            f"THALA_HOST_ROOT={root / 'host-root'}",
                            "SHADOW_TEST_ENV=process-env-sentinel-77",
                            "SHADOW_TEST_SHORT_ENV=e",
                            cli,
                            "--config",
                            root / "config.json",
                            "shadow",
                            "export",
                            "--since",
                            str(since),
                            cwd=root,
                        )
                        current = (
                            sample.stdout.read_bytes(),
                            sample.stderr.read_bytes(),
                        )
                        if expected is None:
                            expected = current
                        check(
                            current == expected
                            and json.loads(current[0])["since"] == since,
                            f"shadow 匯出不符 {count} {since}",
                        )
                        rows.append(
                            {
                                "workload": f"{count}-{size}",
                                "version": label,
                                "round": trial + 1,
                                "since": since,
                                "ns": sample.elapsed_ns,
                                "sha256": digest(sample.stdout),
                                **sample.metrics(),
                            }
                        )
    return {"baseline": rev, **record(run, rows)}


def fixture(ctx: Run, names: str) -> str:
    return functions(
        (ctx.root / "crates/thala-store/tests/m5_store_api.rs").read_text(), names
    )


def shadow_commit(run: Run) -> dict:
    before, rev = baseline(run)
    tools = []
    for label, ctx in (("baseline", before), ("candidate", run)):
        support = fixture(ctx, "shadow_input provider_call qualification")
        tool = compile_probe(ctx, "shadow_commit", support=support)
        tools.append((label, ctx, tool))
    a, b = (ctx.run(tool) for _, ctx, tool in tools)
    check(
        len(a.text().splitlines()) == 64 and digest(a.stdout) == digest(b.stdout),
        "shadow 輸入或回覆不同",
    )
    cpu = str(min(os.sched_getaffinity(0)))
    rows = []
    for params in (
        "3072 32",
        "768 4096",
        "96 196608",
        "192 4096 dense",
        "48 32768 dense",
    ):
        expected = None
        for trial in range(10):
            for label, ctx, tool in tools[::-1] if trial % 2 else tools:
                sample = ctx.run("taskset", "-c", cpu, tool, *params.split())
                if expected is None:
                    expected = int(sample.text())
                check(
                    int(sample.text()) == expected and expected > 0,
                    "shadow 寫入序號不符",
                )
                ns = list(map(int, sample.stderr.read_text().split()))
                check(
                    len(ns) == 4 and 0 < ns[1] <= ns[0] and 0 < ns[3] <= ns[2],
                    "交易計時不完整",
                )
                for key, elapsed in zip(("input", "input_tx", "reply", "reply_tx"), ns):
                    rows.append(
                        {
                            "workload": key + "-" + params.replace(" ", "-"),
                            "version": label,
                            "round": trial + 1,
                            "ns": elapsed,
                            **sample.metrics(),
                        }
                    )
    return {
        "baseline": rev,
        "checks": 64,
        "sha256": digest(a.stdout),
        "cpu": int(cpu),
        **record(run, rows),
    }


def write_json(run: Run) -> dict:
    tool = compile_probe(
        run,
        "write_json",
        support=fixture(run, "shadow_input") + "\n" + (PROBES / "cpu.rs").read_text(),
    )
    cpu = str(min(os.sched_getaffinity(0)))
    sample = run.run("taskset", "-c", cpu, tool)
    rows = []
    for line in sample.text().splitlines():
        key, size, trial, new, elapsed = line.split()
        check(new in ("true", "false") and int(size) > 0, "無效的 JSON 比對")
        rows.append(
            {
                "workload": key,
                "version": "candidate" if new == "true" else "baseline",
                "round": int(trial) + 1,
                "clock": "thread_cpu",
                "ns": int(elapsed),
                "bytes": int(size),
            }
        )
    return {"cpu": int(cpu), "checks": 3, **record(run, rows)}


def worker_history(run: Run) -> dict:
    before, rev = baseline(run, isolated=True)
    candidate = run.run("git", "rev-parse", "HEAD").text().strip()
    other = run.work / "candidate"
    checkout(run, other, candidate)
    source = "crates/thala-daemon/tests/m5_wp14/core_loop_tests.rs"
    probe = PROBES / "worker_history.rs"
    extra = b"\n" + probe.read_bytes()
    tools = []
    # worker_tick 只對 crate 內部可見。兩版均在私有副本追加同一個測試，
    # 核對測試的原始部分與其他受版本控制的檔案完全未變。
    for name, ctx, repo, sha in (
        ("baseline", before, before.root, rev),
        ("candidate", run, other, candidate),
    ):
        original = ctx.run(
            "git", "show", f"{sha}:{source}", cwd=repo
        ).stdout.read_bytes()
        file = repo / source
        check(
            not file.is_symlink() and file.read_bytes() == original,
            "worker 原有測試有差異",
        )
        file.write_bytes(original + extra)
        build = ctx.run(
            "cargo",
            "test",
            "--locked",
            "--no-run",
            "--lib",
            "-p",
            "thala-daemon",
            "--features",
            "test-support",
            "--message-format=json-render-diagnostics",
            cwd=repo,
            env={"CARGO_TARGET_DIR": str(run.target / "testpilot-worker" / sha)},
        )
        check(file.read_bytes() == original + extra, "worker 量測內容有差異")
        ctx.run(
            "git", "diff", "--quiet", sha, "--", ".", ":(exclude)" + source, cwd=repo
        )
        tools.append((name, ctx, repo, executable(build, "thala_daemon")))

    cpu = str(min(os.sched_getaffinity(0)))
    rows = []
    checks = {}
    for ix, mode in enumerate(("append", "active", "removed")):
        for name, ctx, repo, tool in tools[::-1] if ix % 2 else tools:
            result = ctx.run(
                "taskset",
                "-c",
                cpu,
                tool,
                "--exact",
                "core_loop::m5_wp14_tests::testpilot_worker_history",
                "--nocapture",
                env={"THALA_TESTPILOT_WORKER_HISTORY": mode},
                cwd=repo,
            )
            rows.extend(worker_samples(name, mode, result.text(), checks))
    return {
        "baseline": rev,
        "cpu": int(cpu),
        "probe_sha256": digest(probe),
        "checks": len(checks),
        **record(run, rows),
    }


def worker_samples(name: str, mode: str, output: str, checks: dict) -> list[dict]:
    rows = []
    check(
        "test result: ok. 1 passed; 0 failed;" in output,
        "worker 量測未執行",
    )
    expected = (
        {(f"append-{n}", i) for n in (32, 256, 1024, 4096) for i in range(1, 12)}
        if mode == "append"
        else {(mode, i) for i in range(1, 4)}
    )
    for key, index, ns, notices in re.findall(
        r"TPWORK (\S+) (\d+) (\d+) (\d+)", output
    ):
        k = (key, int(index))
        check(
            k in expected and int(ns) > 0 and checks.setdefault(k, notices) == notices,
            "worker 結果或輪次不符",
        )
        expected.remove(k)
        rows.append(
            {
                "workload": key,
                "round": int(index),
                "version": name,
                "ns": int(ns),
                "notices": int(notices),
            }
        )
    check(not expected, "worker 量測不完整")
    return rows
