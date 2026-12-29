"""核對 Cargo 每次執行的目標、測試名稱、重複次數與忽略狀態。"""

from __future__ import annotations

import json
import math
import re
import time
from bisect import bisect_left
from collections import Counter
from pathlib import Path

from .build import executable, fake_harness
from .monitor import memory
from .process import Run, Sample, check

TARGET = re.compile(
    r"^     Running (.*) \((.*)\)\s*$|^   Doc-tests (\S+)\s*$", re.MULTILINE
)
RESULT = re.compile(
    r"^test result: (ok|FAILED)\. (\d+) passed; (\d+) failed; (\d+) ignored; (\d+) measured; (\d+) filtered out;",
    re.MULTILINE,
)
PASSED_CASE = re.compile(r"^test (\S+) \.\.\. ok\s*$", re.MULTILINE)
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


def observed_intervals(
    data: bytes, offsets: list[tuple[int, int]], failed: list | None = None
) -> list:
    """用單執行緒 libtest 各行完成時的輸出長度定位時間。"""
    start = re.search(rb"^running (\d+) tests?\r?\n", data, re.MULTILINE)
    check(start is not None, "找不到 libtest 開始列")

    def stamp(length: int) -> int:
        pos = bisect_left(offsets, (length,))
        check(pos < len(offsets), "測試輸出的取樣不完整")
        return offsets[pos][1]

    last = stamp(start.end())
    rows = []
    total = 0
    # 隔離子程序會在父項的「... 」和單獨一行「ok」之間印出自己的測試摘要。
    for line in re.finditer(
        rb"^test (\S+) \.\.\. (?:(ok|FAILED|ignored(?:, [^\n]*)?)\r?\n|[^\n]*\n(?s:.*?)^(ok|FAILED)\r?\n)",
        data,
        re.MULTILINE,
    ):
        if line.start() < start.end():
            continue
        total += 1
        now = stamp(line.end())
        status = line[2] or line[3]
        if status == b"ok":
            rows.append([line[1].decode(), now - last])
        elif status == b"FAILED":
            check(failed is not None, "測試有失敗項目")
            failed.append([line[1].decode(), now - last])
        last = now
    check(total == int(start[1]), "單項測試與 libtest 宣告數不符")
    return rows


def lib_test_child(parent: int, binary: Path, proc=Path("/proc")) -> int | None:
    # GNU time → Cargo → 函式庫測試。只取 Cargo 這次實際建出的檔案。
    for _ in range(2):
        children = (
            (proc / str(parent) / "task" / str(parent) / "children").read_text().split()
        )
        if len(children) != 1:
            return None
        parent = int(children[0])
    return parent if (proc / str(parent) / "exe").samefile(binary) else None


def daemon_memory(run: Run, args: tuple[str, ...]) -> dict:
    build = run.run(*args, "--no-run", "--message-format=json-render-diagnostics")
    binary = executable(build, "thala_daemon")
    stdout = run.next_stdout
    rows = []
    start = time.perf_counter_ns()

    def sample(parent):
        try:
            pid = lib_test_child(parent, binary)
            if pid is None:
                return
            stats = memory(pid)
            # 持續保留新的峰值。Linux 的執行緒名稱可能被截短。
            if rows and stats["VmHWM"] <= rows[-1]["VmHWM"]:
                return
            row = dict(
                stats,
                elapsed_ns=time.perf_counter_ns() - start,
                output_bytes=stdout.stat().st_size,
                names=[],
            )
            rows.append(row)
            for name in Path(f"/proc/{pid}/task").glob("*/comm"):
                try:
                    row["names"].append(name.read_text(errors="replace").strip())
                except (ProcessLookupError, FileNotFoundError):
                    pass
        except (ProcessLookupError, FileNotFoundError):
            pass

    try:
        result = run.run(*args, merge=True, observe=sample)
    finally:
        (run.out / "peaks.json").write_text(json.dumps(rows, indent=2) + "\n")
    check(rows and rows[-1]["VmHWM"] > 0, "未取樣到本次 daemon 函式庫測試")
    return dict(summary(result), daemon_peak_kib=rows[-1]["VmHWM"], peaks=len(rows))


def daemon_lib(run: Run, mode: str = "all") -> dict:
    check(mode in {"all", "intervals", "memory"}, "未知的 daemon 函式庫測試方式")
    # --lib 不會自動建置 discovery 測試依賴的獨立執行檔。
    fake_harness(run)
    args = (
        "cargo",
        "test",
        "-p",
        "thala-daemon",
        "--features",
        "test-support",
        "--lib",
    )
    if mode == "memory":
        return daemon_memory(run, args)
    if mode == "all":
        return summary(run.run(*args, merge=True))

    stdout = run.next_stdout
    offsets = []

    def sample(_pid):
        size = stdout.stat().st_size
        if not offsets or size != offsets[-1][0]:
            offsets.append((size, time.perf_counter_ns()))

    result = run.run(
        *args,
        "--",
        "--test-threads=1",
        "--format=pretty",
        merge=True,
        require_success=False,
        observe=sample,
    )
    sample(None)
    (run.out / "offsets.json").write_text(json.dumps(offsets) + "\n")
    metrics = summary(result)
    failed = []
    rows = observed_intervals(stdout.read_bytes(), offsets, failed)
    check(len(rows) == metrics["passed"], "單項測試與 libtest 通過數不符")
    check(len(failed) == metrics["failed"], "單項測試與 libtest 失敗數不符")
    check(rows or failed, "未計時任何測試")
    (run.out / "intervals.json").write_text(json.dumps(rows, indent=2) + "\n")
    return dict(
        metrics,
        timed=len(rows),
        failed_ns=failed,
        longest_ns=sorted(rows, key=lambda r: -r[1])[:20],
    )


def test_gate(run: Run, env=None) -> Sample:
    result = run.run("bash", "scripts/gates.sh", ".", "test", merge=True, env=env)
    check("ALL_GATES_OK" in result.text().splitlines(), "測試 gate 未回報完成")
    return result


def inventory(run: Run) -> tuple[dict[str, Counter], dict]:
    return inventory_result(run, test_gate(run))


def executable_costs(log: str, timings: str) -> list[dict]:
    expected = Counter(Path(path).name for _, path, doc, _ in reports(log) if not doc)
    records = []
    for line in timings.splitlines():
        parts = line.split("|", 5)
        check(len(parts) == 6 and parts[4] == "0", "測試計時缺漏或程序失敗")
        wall, user, system = map(float, parts[:3])
        peak = int(parts[3])
        check(
            all(math.isfinite(v) and v >= 0 for v in (wall, user, system, peak)),
            "測試計時或記憶體數值無效",
        )
        records.append(
            {
                "executable": Path(parts[5]).name,
                "elapsed_s": wall,
                "user_s": user,
                "system_s": system,
                "cpu_s": round(user + system, 2),
                "peak_kib": peak,
            }
        )
    check(
        bool(expected) and Counter(r["executable"] for r in records) == expected,
        "執行檔計時與 Cargo 清單不符",
    )
    return sorted(records, key=lambda r: (-r["cpu_s"], r["executable"]))


def workspace_cpu(run: Run) -> dict:
    host = re.search(
        r"^host: ([a-zA-Z0-9_-]+)$", run.run("rustc", "-vV").text(), re.MULTILINE
    )
    check(host is not None, "找不到 rustc 主機平台")
    runner = "CARGO_TARGET_" + host[1].upper().replace("-", "_") + "_RUNNER"
    check(runner not in run.env, "計時需要直接執行本機測試")
    path = run.work / "workspace.time"
    # Cargo 只為測試執行檔套用 runner。路徑使用獨立暫存目錄，容許輸出路徑含空白。
    # 文件測試仍須通過 gate 和清單檢查。任何目標失敗也保留已完成的計時。
    # 測試會另建暫存專案檢查 Cargo 失敗傳播。先清除外層 runner，避免帶進子測試。
    try:
        result = test_gate(
            run,
            {
                runner: f"/usr/bin/env -u {runner} /usr/bin/time -a -q -o {path} -f %e|%U|%S|%M|%x|%C"
            },
        )
    finally:
        if path.is_file():
            (run.out / "executables.time").write_bytes(path.read_bytes())
    _, metrics = inventory_result(run, result)
    rows = executable_costs(result.text(), path.read_text())
    (run.out / "executables.json").write_text(json.dumps(rows, indent=2) + "\n")
    return dict(metrics, timed=len(rows), highest_cpu=rows[:20])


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
    return {
        **differences(run.out, old, new),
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


def differences(folder: Path, old: dict, new: dict) -> dict:
    diff = {}
    for key, cases in old.items():
        diff[key + "_removed"] = cases - new[key]
        diff[key + "_added"] = new[key] - cases
    # 將原本有跑的測試挪成 ignored 也會造成覆蓋率下降。
    diff["active_removed"] = (old["tests"] - old["ignored"]) - (
        new["tests"] - new["ignored"]
    )
    save(folder / "differences.json", diff)
    return {k: v.total() for k, v in diff.items()}


def checked_counts(raw: dict, passed: int, ignored: int) -> dict:
    check(set(raw) == {"targets", "tests", "ignored"}, "測試清單種類不符")
    counts = {}
    for key, pairs in raw.items():
        entries = Counter()
        for parts, amount in pairs:
            check(
                isinstance(parts, list)
                and len(parts) == (2 if key == "targets" else 3)
                and all(isinstance(name, str) and name for name in parts)
                and type(amount) is int
                and amount > 0
                and tuple(parts) not in entries,
                "測試清單格式錯誤或重複列出同一筆",
            )
            entries[tuple(parts)] = amount
        counts[key] = entries
    check(
        passed > 0
        and counts["tests"].total() == passed + ignored
        and counts["ignored"].total() == ignored
        and counts["ignored"] <= counts["tests"]
        and all(test[:2] in counts["targets"] for test in counts["tests"]),
        "測試清單與結果不符",
    )
    return counts
