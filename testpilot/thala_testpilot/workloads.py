"""共用原有的 gate、測試選項與測試結果，拒絕零案例的空跑。"""

from __future__ import annotations

import re

from .build import probe_case
from .ci import policy, python_checks, source_tree_contract, t0, workspace
from .closures import closures
from .compare import compare
from .containers import build_image, container_suite, harness_dependencies
from .cross_checks import fixture_triggers, gate_paths, migrations, plans, result_rows
from .dispatch_io import jpv8_io, tmpfs
from .distribution import distribution
from .doctor import doctor_cycle, doctor_output, history
from .domain import daemon_pair, domain, next_steps, order_pair, snapshot_encoding
from .evidence import evidence
from .files import files, forge_log, skill_directory
from .footprint import memory
from .gate_findings import gate_findings, gate_streams
from .inventory import daemon_lib, inventory, summary, workspace_cpu
from .measure import egress, measure, snapshot
from .models import model_queries
from .monitor import (
    connection_memory,
    events,
    monitor_input,
    status,
    status_latency,
    subscriptions,
)
from .process import Run, check
from .profiles import profiles, test_profiles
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
    job_windows,
    ledger,
    pinned,
    probe_child,
    process_start,
    ship_paths,
    startup,
    usage_cost,
    wait_errors,
    wait_pair,
)
from .transactions import (
    authorizer,
    dispatch_cache,
    dispatch_gates,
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
    "process-start": process_start,
    "probe-child": probe_child,
    "pinned": pinned,
    "profiles": profiles,
    "test-profiles": test_profiles,
    "startup": startup,
    "symbols": symbol_sizes,
    "ship-paths": ship_paths,
    "domain": domain,
    "next-steps": next_steps,
    "evidence": evidence,
    "files": files,
    "forge-log": forge_log,
    "skill-directory": skill_directory,
    "doctor-cycle": doctor_cycle,
    "doctor-output": doctor_output,
    "history": history,
    "job-rows": job_rows,
    "gate-records": gate_records,
    "dispatch-gates": dispatch_gates,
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
    "fixture-triggers": fixture_triggers,
    "acceptances": result_rows,
    "job-results": result_rows,
    "harness-dependencies": harness_dependencies,
    "mappings": memory,
    "shadow": shadow,
    "shadow-commit": shadow_commit,
    "worker-history": worker_history,
    "write-json": write_json,
    "ledger-store": ledger_store,
    "dispatch-cache": dispatch_cache,
    "job-windows": job_windows,
    "statement-cache": statement_cache,
    "statement-inventory": statement_inventory,
    "authorizer": authorizer,
    "transactions": transactions,
    "snapshot-filters": snapshot_filters,
    "prepare-x86": prepare_x86,
    "linux-x86": x86_linux,
    "locked-install": locked_install,
    "monitor-input": monitor_input,
    "monitor-latency": status_latency,
    "table-rows": tables,
    "prepare-arm": prepare_arm,
    "network": network,
    "connection-memory": connection_memory,
    "ledger": ledger,
    "wait-errors": wait_errors,
    "jpv8-io": jpv8_io,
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
    "regressions": regressions,
}
