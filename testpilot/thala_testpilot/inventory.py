"""核對 Cargo 每次執行的目標、測試名稱、重複次數與忽略狀態。"""

from __future__ import annotations

import json
import re
from collections import Counter
from pathlib import Path

from .process import Run, Sample, check

TARGET = re.compile(
    r"^     Running (.*) \((.*)\)\s*$|^   Doc-tests (\S+)\s*$", re.MULTILINE
)
RESULT = re.compile(
    r"^test result: (ok|FAILED)\. (\d+) passed; (\d+) failed; (\d+) ignored; (\d+) measured; (\d+) filtered out;",
    re.MULTILINE,
)
FINISHED = re.compile(r" finished in (\d+(?:\.\d+)?)s\b")


def target_name(path: str) -> str:
    return re.sub(r"-[0-9a-f]{16}$", "", Path(path).name)


def reports(data: str, *, times=None):
    parts = TARGET.split(data)
    # 故障隔離的子測試可以自己輸出摘要。最後一列才是這個執行檔的總計。
    for target, path, doc, block in zip(*[iter(parts[1:])] * 4):
        results = list(RESULT.finditer(block))
        check(bool(results), f"{target or doc} 缺少測試摘要")
        final = results[-1]
        if times is not None and (match := FINISHED.match(block, final.end())):
            name = f"Doc-tests {doc}" if doc else target_name(path)
            times.append([name, float(match[1])])
        yield target, path, doc, final.groups()


def summary(result: Sample) -> dict:
    data = result.text()
    times = []
    totals = [row for *_, row in reports(data, times=times)]
    return dict(
        result.metrics(),
        target_seconds=sorted(times, key=lambda record: -record[1]),
        passed=sum(int(r[1]) for r in totals),
        failed=sum(int(r[2]) for r in totals),
        ignored=sum(int(r[3]) for r in totals),
        python_tests=sum(
            int(n) for n in re.findall(r"^Ran (\d+) tests? in ", data, re.MULTILINE)
        ),
        gates=len(re.findall(r"^GATE \S+ rc=0$", data, re.MULTILINE)),
    )


def inventory(run: Run) -> tuple[dict[str, Counter], dict]:
    result = run.run("bash", "scripts/gates.sh", ".", "test", merge=True)
    data = result.text()
    check("ALL_GATES_OK" in data.splitlines(), "測試 gate 未回報完成")
    return inventory_result(run, result)


def inventory_result(run: Run, result: Sample) -> tuple[dict[str, Counter], dict]:
    data = result.text()
    counts = {"targets": Counter(), "tests": Counter(), "ignored": Counter()}
    for label, path, doc, row in reports(data):
        status, passed, failed, skipped, measured, filtered = row
        check(
            status == "ok" and failed == measured == filtered == "0",
            f"{label or doc} 失敗或過濾了測試",
        )
        target = ("doc", doc) if doc else (label, target_name(path))
        counts["targets"][target] += 1
        if doc:
            check(passed == skipped == "0", "有待比對的文件測試")
            continue
        exe = (run.root / path).resolve()
        # 日誌只是證據。只列出本次 Cargo target 內的 libtest 執行檔。
        check(
            exe.parent == (run.target / "debug/deps").resolve()
            and re.fullmatch(r"[\w-]+-[0-9a-f]{16}", exe.name) is not None,
            "測試執行檔不在本次建置目錄",
        )

        def listing(*args: str, exe: Path = exe, target: tuple = target) -> Counter:
            lines = run.run(exe, "--list", *args).text().splitlines()
            return Counter((*target, s[:-6]) for s in lines if s.endswith(": test"))

        tests, ignored = listing(), listing("--ignored")
        check(
            tests.total() == int(passed) + int(skipped)
            and ignored.total() == int(skipped)
            and ignored <= tests,
            f"{label} 測試清單與實際執行數不同",
        )
        counts["tests"].update(tests)
        counts["ignored"].update(ignored)
    check(counts["tests"].total() > 0, "沒有執行測試")
    save(run.out / "inventory.json", counts)
    return counts, summary(result)


def save(path: Path, counts: dict) -> None:
    path.write_text(
        json.dumps(
            {k: sorted(v.items()) for k, v in counts.items()},
            ensure_ascii=False,
            indent=1,
        )
        + "\n"
    )


def compare_inventory(run: Run, before: Run) -> dict:
    old, old_time = inventory(before)
    new, new_time = inventory(run)
    diff = {}
    for key, cases in old.items():
        diff[key + "_removed"] = cases - new[key]
        diff[key + "_added"] = new[key] - cases
    # 將原本有跑的測試挪成 ignored 也會造成覆蓋率下降。
    diff["active_removed"] = (old["tests"] - old["ignored"]) - (
        new["tests"] - new["ignored"]
    )
    save(run.out / "differences.json", diff)
    return {
        **{k: v.total() for k, v in diff.items()},
        **{
            k: v
            for k, v in new_time.items()
            if k in ("passed", "ignored", "failed", "gates")
        },
        "baseline_passed": old_time["passed"],
        "baseline_ignored": old_time["ignored"],
        "baseline_target_seconds": old_time.get("target_seconds", []),
        "target_seconds": new_time.get("target_seconds", []),
        "baseline_elapsed_ns": old_time["elapsed_ns"],
        "elapsed_ns": new_time["elapsed_ns"],
        "time_ratio": old_time["elapsed_ns"] / new_time["elapsed_ns"],
    }
