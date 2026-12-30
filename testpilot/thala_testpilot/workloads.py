"""共用原有的 gate、測試選項與測試結果，拒絕零案例的空跑。"""

from __future__ import annotations

import json
import os
import re
import tempfile
from pathlib import Path

from .build import probe_case
from .ci import policy, python_checks, source_tree_contract, t0, workspace
from .closures import closures
from .compare import checkout, compare
from .containers import build_image, container_suite, harness_dependencies
from .cross_checks import (
    fixture_threads,
    fixture_triggers,
    gate_paths,
    migrations,
    plans,
    result_rows,
)
from .dispatch_io import jpv8_io, jpv8_phases, tmpfs
from .distribution import distribution
from .doctor import doctor_cycle, doctor_output, history
from .domain import daemon_pair, domain, next_steps, order_pair, snapshot_encoding
from .evidence import evidence
from .files import (
    files,
    forge_log,
    host_audit,
    installer_locks,
    skill_directory,
    tracked_paths,
)
from .footprint import evidence_heap, memory
from .gate_findings import gate_findings, gate_streams
from .inventory import daemon_lib, inventory, summary, workspace_cpu
from .measure import egress, measure, sample_cpu, save_cpu_symbols, snapshot
from .models import model_queries
from .monitor import (
    connection_memory,
    events,
    monitor_input,
    monitor_open,
    readonly_open,
    status,
    status_latency,
    subscriptions,
)
from .process import CheckFailed, Run, check
from .profiles import profiles, sqlite_counters, test_profiles
from .randomized import randomized
from .raw_usage import raw_usage
from .release import bundle, inspect_bins, symbol_sizes, test_binaries
from .report import report
from .report_inputs import report_inputs
from .root import root_suite
from .shadow import shadow, shadow_commit, worker_history, write_json
from .store_rows import (
    deadlines,
    gate_records,
    job_rows,
    ledger_joins,
    merge_queue,
    proxy_lookup,
    reservations,
)
from .tables import tables
from .timings import (
    capture_receipts,
    host_verdict,
    installer_processes,
    job_windows,
    ledger,
    pinned,
    probe_child,
    process_start,
    ship_paths,
    snapshot_starts,
    startup,
    usage_cost,
    wait_errors,
    wait_pair,
    workflow_cycles,
)
from .transactions import (
    authorizer,
    cohort_interventions,
    dispatch_cache,
    dispatch_gates,
    egress_cache,
    job_history,
    ledger_store,
    snapshot_filters,
    statement_cache,
    statement_inventory,
    transactions,
)
from .trial_rows import trial_rows
from .virtual import locked_install, network, prepare_arm, prepare_x86, x86_linux


def gate(run: Run, name: str) -> dict:
    check(
        name in {"all", "fmt", "clippy", "test", "python", "windows", "domain-deps"},
        "未知 gate",
    )
    result = run.run("bash", "scripts/gates.sh", ".", name, merge=True)
    with result.stdout.open(errors="replace") as log:
        check(any(line.strip() == "ALL_GATES_OK" for line in log), "gate 未回報完成")
    return summary(result)


def cargo(run: Run, subcommand: str, *args: str) -> dict:
    check(
        subcommand in {"test", "check", "fmt", "clippy", "build"}, "不支援的 Cargo 命令"
    )
    return summary(run.run("cargo", subcommand, *args, merge=True))


def process_scope(run: Run, proc: Path = Path("/proc")) -> dict:
    # 隔離 PID 時若沿用外層的 procfs，/proc/self 會指向外層 PID。
    # 只計數，毋須開啟其他程序的資料或記錄命令列。
    cpus = sorted(os.sched_getaffinity(0))
    return {
        "same_pid": os.readlink(proc / "self") == str(os.getpid()),
        "pid_namespace": os.readlink(proc / "self/ns/pid"),
        "visible_processes": sum(name.isdecimal() for name in os.listdir(proc)),
        "cpus": cpus,
        "cpu_count": len(cpus),
    }


def device_status(block: Path, ext4: Path, mounts: str) -> dict:
    # 只讀 Linux 核心提供的資訊。裝置離線後，掛載列仍可能同時列出 rw 和 emergency_ro。
    dev = (block / "dev").read_text().strip()
    disk = block.parent if (block / "partition").exists() else block
    device = disk / "device"
    state = (device / "state").read_text().strip()
    options = [
        (fields[5].split(","), fields[-1].split(","))
        for fields in map(str.split, mounts.splitlines())
        if len(fields) >= 10 and fields[2] == dev
    ]
    emergency = any("emergency_ro" in fs for _, fs in options)
    writable = any("rw" in mount and "rw" in fs for mount, fs in options)
    read_only = int((block / "ro").read_text()) != 0

    def counter(path):
        return int(path.read_text().strip(), 0) if path.is_file() else None

    return {
        "device": block.name,
        "state": state,
        "io_errors": counter(device / "ioerr_cnt"),
        "ext4_errors": counter(ext4 / block.name / "errors_count"),
        "read_only": read_only,
        "emergency_ro": emergency,
        "mounted_rw": writable,
        "ready": state in {"live", "running"}
        and writable
        and not (emergency or read_only),
    }


def build_device(run: Run) -> dict:
    name = os.environ.get("THALA_TESTPILOT_STORAGE_DEVICE")
    if name is None:
        dev = run.root.stat().st_dev
        block = Path(f"/sys/dev/block/{os.major(dev)}:{os.minor(dev)}")
    else:
        check(
            re.fullmatch(r"[a-zA-Z0-9][a-zA-Z0-9_-]*", name) is not None,
            "請指定 Linux 區塊裝置名稱",
        )
        block = Path("/sys/class/block") / name
    return device_status(
        block.resolve(strict=True),
        Path("/sys/fs/ext4"),
        Path("/proc/self/mountinfo").read_text(errors="replace"),
    )


def build_storage(run: Run) -> dict:
    # Cargo 的回報須與這份 checkout 的專屬目錄一致。禁止以另一份建置的結果充數。
    meta = run.run(
        "cargo", "metadata", "--locked", "--offline", "--no-deps", "--format-version=1"
    )
    target = Path(json.loads(meta.text())["target_directory"]).resolve()
    check(target == run.target.resolve(), "Cargo 實際建置目錄和指定目錄不符")
    target.mkdir(parents=True, exist_ok=True)
    storage = {}
    for key, path in (
        ("root", Path("/")),
        ("repo", run.root),
        ("target", target),
        ("scratch", run.work),
        ("tmp", Path(run.env["TMPDIR"])),
    ):
        device = path.stat().st_dev
        if key in {"target", "scratch", "tmp"}:
            with tempfile.TemporaryFile(dir=path) as probe:
                check(
                    os.fstat(probe.fileno()).st_dev == device, f"{key} 暫存檔裝置不符"
                )
                # 空檔能開啟時，寫入錯誤仍可能延到同步時才回報。
                probe.write(b"testpilot")
                probe.flush()
                os.fsync(probe.fileno())
                probe.seek(0)
                check(probe.read() == b"testpilot", f"{key} 暫存檔讀回不符")
        stats = os.statvfs(path)
        storage[key] = {
            "device": device,
            "total_bytes": stats.f_blocks * stats.f_frsize,
            "available_bytes": stats.f_bavail * stats.f_frsize,
        }
    return {**meta.metrics(), "storage": storage, "locations": len(storage)}


def fixture_cleanup(run: Run) -> dict:
    scratch = run.work / "fixtures"
    scratch.mkdir()
    sample = run.run(
        "cargo",
        "test",
        "--locked",
        "-p",
        "thala-daemon",
        "--features",
        "test-support",
        "--test",
        "skills",
        "--test",
        "m5_dockerfile_lint",
        "--",
        "--exact",
        "runtime_removes_readonly_directories_without_changing_link_targets",
        "m5_iso11_builtin_release_includes_isolation_probe_digest",
        "builtin_schema_follows_daemon_contract",
        "builtin_schema_rejects_invalid_contracts_and_core",
        env={"TMPDIR": str(scratch)},
        merge=True,
        require_success=False,
    )
    return {**summary(sample), "remaining": sum(1 for _ in scratch.iterdir())}


def installer_probes(run: Run) -> dict:
    # 只修改暫存 checkout，同一個測試目標先驗候選版本身，再跑兩種錯誤版本。
    repo = run.work / "candidate"
    checkout(run, repo, run.run("git", "rev-parse", "HEAD").text().strip())
    path = repo / "crates/thala-daemon/src/installer/host.rs"
    source = path.read_text()
    minimum = "legacy.restart_period_secs().saturating_mul(2).max(30)"
    probes = "for tick in 0..=window.saturating_mul(10)"
    check(
        source.count(minimum) == source.count(probes) == 1,
        "找不到唯一的 C9 觀察窗和探測迴圈",
    )
    prefix = "c9_restart_check_window_"
    full = prefix + "observes_full_thirty_seconds"
    last = prefix + "checks_last_probe"
    writer = prefix + "uses_adapter_period_other_process"
    results = {}
    for scenario, code, failures in [
        ("candidate", source, set()),
        ("29s", source.replace(minimum, minimum.replace("(30)", "(29)")), {full, last}),
        ("no_final_probe", source.replace(probes, probes.replace("..=", "..")), {last}),
    ]:
        if scenario != "candidate":
            path.write_text(code)
        sample = run.run(
            "cargo",
            "test",
            "--locked",
            "-p",
            "thala-daemon",
            "--features",
            "test-support",
            "--test",
            "c9_installer_process",
            "--",
            prefix,
            cwd=repo,
            merge=True,
            require_success=False,
            env={"CARGO_TARGET_DIR": str(run.work / "target")},
        )
        stats = summary(sample)
        tests = re.findall(
            r"^test (\S+) \.\.\. (ok|FAILED)$", sample.text(), re.MULTILINE
        )
        expected = {
            name: "FAILED" if name in failures else "ok"
            for name in (full, last, writer)
        }
        check(
            len(tests) == 3
            and dict(tests) == expected
            and stats["ignored"] == 0
            and stats["failed"] == len(failures)
            and stats["passed"] == 3 - len(failures)
            and stats["exit_code"] == (101 if failures else 0),
            f"C9 {scenario} 的通過與失敗項目不符，請檢查 {sample.stdout.name}",
        )
        results[scenario] = dict(tests)
    return {"candidate_passed": 3, "detected": 2, "scenarios": results}


# 與 github_refresh.rs 的 F-C6S1 一致，40 毫秒約為監控改善前的基準。
GITHUB_MONITOR_P95_LIMIT_NS = 40_000_000


def forge_phases(output: str, rounds: int = 3) -> dict:
    lines = re.findall(r"^forge_timings_ns=(.+)$", output, re.MULTILINE)
    check(len(lines) == 1, "GitHub 更新須有一份分段計時")
    try:
        rows = json.loads(lines[0])
    except json.JSONDecodeError as exc:
        raise CheckFailed("GitHub 分段計時並非 JSON") from exc
    check(
        isinstance(rows, list)
        and all(isinstance(r, list) and len(r) == 3 for r in rows),
        "GitHub 分段計時欄位不完整",
    )
    expected = ["setup", "baseline"] + [
        "response",
        "monitor",
        "claims",
        "deadline",
    ] * rounds
    check([r[0] for r in rows] == expected, "GitHub 更新階段遺漏、重複或順序不符")
    durations = {}
    p95 = []
    for phase, elapsed, latency in rows:
        check(type(elapsed) is int and elapsed >= 0, "GitHub 階段耗時無效")
        durations.setdefault(phase, []).append(elapsed)
        if phase in ("baseline", "monitor"):
            check(
                type(latency) is int and 0 <= latency <= elapsed, "GitHub 監控 p95 無效"
            )
            p95.append(latency)
        else:
            check(latency is None, "非監控階段出現 p95")
    measured = max(p95[1:])
    check(
        measured <= 2 * p95[0] or measured < GITHUB_MONITOR_P95_LIMIT_NS,
        "GitHub 監控 p95 超過基準兩倍且未低於 40 毫秒",
    )
    return {"phase_ns": durations, "monitor_p95_ns": p95, "phases": len(rows)}


def forge_suite(output: str) -> dict:
    # Cargo --show-output 標明每筆測試的名稱，並行時完成順序不固定。
    cases = {
        "c6_subset_github_403_backoff_monitor_responsive": 3,
        "c6_subset_github_429_waits_only_dependent_claim": 1,
        "c6_subset_malformed_pr_observation_isolated": 1,
    }
    sections = re.split(r"^---- (\S+) stdout ----$", output, flags=re.MULTILINE)
    timings = {}
    for name, block in zip(sections[1::2], sections[2::2]):
        if name in cases:
            check(name not in timings, "GitHub 測試計時重複")
            timings[name] = forge_phases(block, cases[name])
    check(
        timings.keys() == cases.keys()
        and output.count("forge_timings_ns=") == len(cases),
        "GitHub 測試計時缺漏或重複",
    )
    return {
        "timings": timings,
        "phases": sum(row["phases"] for row in timings.values()),
    }


def forge_timing(run: Run, *args: str) -> dict:
    sample = run.run(
        "cargo", "test", *args, env={"THALA_TEST_FORGE_TIMINGS": "1"}, merge=True
    )
    parse = forge_phases if "--exact" in args else forge_suite
    return {**summary(sample), **parse(sample.text())}


def monitor_cpu(run: Run, *args: str) -> dict:
    # 取樣版保留符號，不列入正式計時。先建置，避免 perf 記錄整套工具鏈。
    env = {"CARGO_PROFILE_TEST_STRIP": "none", "THALA_TEST_FORGE_TIMINGS": "1"}
    run.run("cargo", "test", "--no-run", *args[: args.index("--")], env=env)
    # Linux comm 只保留 thala-monitor-connection 的前 15 個位元組。
    sample, symbols = sample_cpu(
        run,
        "cargo",
        "test",
        *args,
        comm="thala-monitor-c",
        env=env,
        merge=True,
        require_success=False,
    )
    count = save_cpu_symbols(run, symbols)
    check(sample.exit_code == 0, "取樣時 403 退避測試未通過")
    return {
        **summary(sample),
        **forge_phases(sample.text()),
        "samples": count,
    }


def regressions(run: Run, script: str, *options: str) -> dict:
    check(
        re.fullmatch(r"(scripts|docker)/tests/[\w.-]+\.py", script) is not None,
        "Python 測試路徑無效",
    )
    return summary(run.run("python3", "-I", "-B", script, *options, merge=True))


actions = {
    "model-queries": model_queries,
    "report": report,
    "daemon-lib": daemon_lib,
    "workspace-cpu": workspace_cpu,
    "workspace-inventory": lambda run: inventory(run)[1],
    "report-inputs": report_inputs,
    "daemon-pair": daemon_pair,
    "order-pair": order_pair,
    "snapshot-encoding": snapshot_encoding,
    "raw-usage": raw_usage,
    "usage-cost": usage_cost,
    "trial-rows": trial_rows,
    "installer-processes": installer_processes,
    "process-start": process_start,
    "probe-child": probe_child,
    "pinned": pinned,
    "capture-receipts": capture_receipts,
    "host-verdict": host_verdict,
    "snapshot-starts": snapshot_starts,
    "profiles": profiles,
    "test-profiles": test_profiles,
    "sqlite-counters": sqlite_counters,
    "startup": startup,
    "symbols": symbol_sizes,
    "ship-paths": ship_paths,
    "domain": domain,
    "next-steps": next_steps,
    "evidence": evidence,
    "files": files,
    "forge-log": forge_log,
    "skill-directory": skill_directory,
    "tracked-paths": tracked_paths,
    "host-audit": host_audit,
    "doctor-cycle": doctor_cycle,
    "doctor-output": doctor_output,
    "history": history,
    "job-rows": job_rows,
    "gate-records": gate_records,
    "dispatch-gates": dispatch_gates,
    "cohort-interventions": cohort_interventions,
    "job-history": job_history,
    "merge-queue": merge_queue,
    "ledger-joins": ledger_joins,
    "reservations": reservations,
    "provider-deadlines": deadlines,
    "proxy-lookup": proxy_lookup,
    "gate-findings": gate_findings,
    "gate-streams": gate_streams,
    "gate-paths": gate_paths,
    "plans": plans,
    "migrations": migrations,
    "fixture-threads": fixture_threads,
    "fixture-triggers": fixture_triggers,
    "acceptances": result_rows,
    "job-results": result_rows,
    "harness-dependencies": harness_dependencies,
    "mappings": memory,
    "evidence-heap": evidence_heap,
    "shadow": shadow,
    "shadow-commit": shadow_commit,
    "worker-history": worker_history,
    "write-json": write_json,
    "ledger-store": ledger_store,
    "dispatch-cache": dispatch_cache,
    "job-windows": job_windows,
    "workflow-cycles": workflow_cycles,
    "statement-cache": statement_cache,
    "statement-inventory": statement_inventory,
    "authorizer": authorizer,
    "transactions": transactions,
    "snapshot-filters": snapshot_filters,
    "prepare-x86": prepare_x86,
    "linux-x86": x86_linux,
    "locked-install": locked_install,
    "installer-locks": installer_locks,
    "monitor-input": monitor_input,
    "monitor-latency": status_latency,
    "monitor-open": monitor_open,
    "readonly-open": readonly_open,
    "table-rows": tables,
    "prepare-arm": prepare_arm,
    "network": network,
    "connection-memory": connection_memory,
    "egress-cache": egress_cache,
    "ledger": ledger,
    "wait-errors": wait_errors,
    "jpv8-io": jpv8_io,
    "jpv8-phases": jpv8_phases,
    "tmpfs": tmpfs,
    "wait-pair": wait_pair,
    "root": root_suite,
    "docker-build": build_image,
    "docker": container_suite,
    "ci": workspace,
    "python": python_checks,
    "source-tree": source_tree_contract,
    "t0": t0,
    "policy": policy,
    "randomized": randomized,
    "distribution": distribution,
    "closures": closures,
    "monitor": status,
    "events": events,
    "subscriptions": subscriptions,
    "compare": compare,
    "release": inspect_bins,
    "test-binaries": test_binaries,
    "archive": bundle,
    "measure": measure,
    "egress": egress,
    "snapshot": snapshot,
    "probe": probe_case,
    "gate": gate,
    "cargo": cargo,
    "build-storage": build_storage,
    "build-device": build_device,
    "process-scope": process_scope,
    "fixture-cleanup": fixture_cleanup,
    "forge-timing": forge_timing,
    "monitor-cpu": monitor_cpu,
    "installer-probes": installer_probes,
    "regressions": regressions,
}
