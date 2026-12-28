"""共用原有的 gate、測試選項與測試結果，拒絕零案例的空跑。"""

from __future__ import annotations

import re

from .build import probe_case
from .measure import egress, measure, snapshot
from .process import Run, Sample, check
from .release import bundle, inspect_bins


def summary(result: Sample) -> dict:
    metrics = result.metrics()
    passed = failed = ignored = python = gates = 0
    with result.stdout.open(errors="replace") as log:
        for line in log:
            if tests := re.match(
                r"test result: \w+\. (\d+) passed; (\d+) failed; (\d+) ignored;", line
            ):
                ok, bad, skipped = map(int, tests.groups())
                passed += ok
                failed += bad
                ignored += skipped
            elif tests := re.match(r"Ran (\d+) tests? in ", line):
                python += int(tests.group(1))
            elif re.fullmatch(r"GATE \S+ rc=0\n?", line):
                gates += 1
    return dict(
        metrics,
        passed=passed,
        failed=failed,
        ignored=ignored,
        python_tests=python,
        gates=gates,
    )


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
