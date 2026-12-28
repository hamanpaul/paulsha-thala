"""共用原有的 gate、測試選項與測試結果，拒絕零案例的空跑。"""

from __future__ import annotations

import re

from .build import probe_case
from .ci import policy, python_checks, source_tree_contract, t0, workspace
from .closures import closures
from .compare import compare
from .containers import build_image, container_suite
from .distribution import distribution
from .inventory import summary
from .measure import egress, measure, snapshot
from .monitor import events, status, subscriptions
from .process import Run, check
from .randomized import randomized
from .release import bundle, inspect_bins
from .root import root_suite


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
    "archive": bundle,
    "measure": measure,
    "egress": egress,
    "snapshot": snapshot,
    "probe": probe_case,
    "gate": gate,
    "cargo": cargo,
    "regressions": regressions,
}
