"""從已完成的 TestPilot 報告計算同版、同一工作量的中位數。"""

from __future__ import annotations

import hashlib
import json
import math
import os
import re
from collections import Counter, defaultdict
from pathlib import Path
from statistics import median

from .compare import BASE
from .ignored import IgnoredReview
from .inventory import PASSED_CASE, checked_counts, differences
from .process import CheckFailed, Run, check

# 欄位名稱、顯示單位、原始值除數與目標倍率。
FIELDS = {
    "elapsed_ns": ("全程秒數", 10**9, 100),
    "first_ns": ("首次讀取秒數", 10**9, 100),
    "ns": ("整批操作秒數", 10**9, 100),
    "cpu_ns": ("CPU 秒數", 10**9, 100),
    "cpu_per_record_ns": ("每筆 CPU 奈秒", 1, 100),
    "probe_ns": ("內部計時秒數", 10**9, 100),
    "read_ns": ("衍生告警秒數", 10**9, 100),
    "tick_ms": ("重讀秒數", 1000, 100),
    "peak_rss_kib": ("峰值 RSS (KiB)", 1, 50),
    "total_bytes": ("七檔合計 (bytes)", 1, 10),
}


# 左側案例使用系統時間，右側只推進該測試指定的時鐘。
CLOCKS = {
    "test-github-backoff-wall": "test-github-backoff-deadline",
    "test-stall-wall": "test-stall-deadline",
    "test-installer-process": "test-installer-process-clock",
    "test-installer-wall": "test-installer-clock",
    "test-shutdown-wall": "test-shutdown-clock",
    "test-regressions-rc-wall": "test-regressions-rc",
}


CLOCK_CASES = set(CLOCKS) | set(CLOCKS.values())


def clock_sample(case, metrics, folder, read):
    check(metrics["ignored"] == metrics["failed"] == 0, "時鐘案例有失敗或忽略項目")
    if case.startswith("test-regressions-"):
        check(
            metrics["python_tests"] > 0 and metrics["passed"] == 0, "缺少 RC 回歸摘要"
        )
        return {}
    check(
        len(metrics["target_seconds"]) == 1
        and re.fullmatch(r"\d+\.out", metrics["stdout"]),
        "時鐘案例需要單一 Rust 目標",
    )
    log = read(folder / metrics["stdout"], plain=True)
    names = sorted(PASSED_CASE.findall(log))
    check(len(names) == metrics["passed"] > 0, "Rust 測試名稱與通過數不符")
    target, seconds = metrics["target_seconds"][0]
    return {"names": names, "target": target, "seconds": seconds}


def longest_target(metrics):
    times = metrics.get("target_seconds", [])
    if not times:
        return ""
    for target, seconds in times:
        check(
            re.fullmatch(r"(?:Doc-tests )?[\w.-]+", target)
            and type(seconds) in (int, float)
            and math.isfinite(seconds)
            and seconds >= 0,
            "測試目標或時間不正確",
        )
    target, seconds = max(times, key=lambda item: item[1])
    return f"{target} ({seconds:.2f} s)"


def positive(value):
    check(
        type(value) in (int, float) and value > 0 and math.isfinite(value),
        "量測數字不正確",
    )
    return value


def sample_pairs(case, samples, metrics):
    count = metrics["samples"]
    check(len(samples) == count and count > 0, "成對量測清單不完整")
    rows = defaultdict(dict)
    for row in samples:
        key = (row["workload"], row["round"], row.get("since"))
        version = row["version"]
        check(version not in rows[key], "成對量測輪次重複")
        rows[key][version] = row
    modes = {key[0] for key in rows}
    check(
        modes == metrics["ratios"].keys() and len(modes) == metrics["workloads"],
        "工作量清單不一致",
    )
    pinned = {
        "compare-egress-pinned": ("dense", "evidence"),
        "compare-egress-frequent-pinned": ("frequent",),
    }.get(case)
    if pinned:
        check(
            set(rows) == {(m, i, None) for m in pinned for i in (1, 2, 3)},
            "同核量測輪次不符",
        )
    starts = case == "compare-snapshot-starts"
    if starts:
        cpus = metrics["cpus"]
        check(
            len(set(cpus)) == len(cpus) > 1
            and set(rows)
            == {(m, i, None) for m in ("single", "parallel") for i in range(1, 10)},
            "snapshot 程序對照的核心或輪次不符",
        )
    versions = {"baseline", "candidate"}
    doctor = case in ("compare-doctor-cycle", "compare-doctor-witness")
    if doctor:
        versions.add("read")
    for (mode, index, _), group in rows.items():
        check(group.keys() == versions, "基準與候選版沒有配對")
        a, b = group["baseline"], group["candidate"]
        if starts:
            expected = cpus[:1] if mode == "single" else cpus
            check(a["cpus"] == b["cpus"] == expected, "snapshot 處理器不符")
        if pinned:
            check(
                a["cpu"] == b["cpu"] == metrics["cpus"][index - 1], "同一輪的處理器不符"
            )
        check(a.get("iterations") == b.get("iterations"), "重複次數不同")
        label = f"{case}/{mode}"
        if case in ("compare-snapshot-readers", "compare-snapshot-transactions"):
            yield (
                label,
                "first_ns",
                positive(a.get("first_ns")),
                positive(b.get("first_ns")),
            )
        if case == "compare-installer-processes":
            for row in (a, b):
                check(
                    row.get("iterations") == 32
                    and type(row.get("records")) is int
                    and row["records"] >= 32,
                    "程序清查次數或筆數不符",
                )
            yield (
                label,
                "cpu_per_record_ns",
                positive(a.get("cpu_ns")) / a["records"],
                positive(b.get("cpu_ns")) / b["records"],
            )
        if doctor:
            check(
                len({row["sha256"] for row in group.values()}) == 1
                and len({row["entries"] for row in group.values()}) == 1,
                "三組 doctor 的輸出不符",
            )
            for row in group.values():
                check(
                    positive(row["read_ns"]) <= positive(row["ns"]),
                    "doctor 分段計時超出全程",
                )
            yield label, "read_ns", a["read_ns"], b["read_ns"]
        clock = a.get("clock", "wall")
        check(
            clock == b.get("clock", "wall") and clock in ("thread_cpu", "wall"),
            "同一輪計時方式不同",
        )
        yield label, "cpu_ns" if clock == "thread_cpu" else "ns", a["ns"], b["ns"]
        if "peak_rss_kib" in a or "peak_rss_kib" in b:
            yield label, "peak_rss_kib", a["peak_rss_kib"], b["peak_rss_kib"]
        if case == "compare-usage-cost" or "cpu_ns" in a or "cpu_ns" in b:
            check(
                clock == "wall" and "cpu_ns" in a and "cpu_ns" in b, "CPU 計時沒有配對"
            )
            yield label, "cpu_ns", positive(a["cpu_ns"]), positive(b["cpu_ns"])


def pairs(case: str, folder: Path, metrics: dict, read):
    if case == "compare-test-inventory":
        yield case, "elapsed_ns", metrics["baseline_elapsed_ns"], metrics["elapsed_ns"]
    elif case.startswith("compare-") and isinstance(metrics.get("samples"), dict):
        # 同一個測試程式內交錯呼叫兩版的函式。只比較明確標示基準的資料。
        samples = metrics["samples"]
        clock = metrics["clock"]
        check(
            "baseline" in metrics and clock in ("thread_cpu", "wall"),
            "缺少比較基準或計時方式",
        )
        check(
            samples and len(samples) == metrics["workloads"], "函式量測工作量清單不完整"
        )
        field = "cpu_ns" if clock == "thread_cpu" else "probe_ns"
        for name, value in samples.items():
            yield f"{case}/{name}", field, value["reference_ns"], value["candidate_ns"]
    elif case.startswith("compare-") and "ratios" in metrics:
        yield from sample_pairs(case, read(folder / "samples.json"), metrics)
    elif case.startswith("compare-") and "equal_fields" in metrics:
        check((folder / "pair.json").is_file(), "成對量測資料遺失")
        pair = read(folder / "pair.json")
        check(metrics["baseline"] == pair["baseline"], "量測基準不一致")
        a, b = pair["before"], pair["after"]
        # 排除編譯成本和執行檔檢查工具自身的記憶體。
        fields = (
            ["total_bytes"]
            if case.startswith("compare-release-")
            else ["elapsed_ns", "peak_rss_kib"]
        )
        if case == "compare-snapshot-tick":
            fields.append("tick_ms")
        for field in fields:
            check(metrics[field] == b[field], "成對量測與案例結果不一致")
            yield case, field, a[field], b[field]


def collect(
    roots: list[Path],
    revision: str,
    tree: str,
    base: str,
    *,
    archive: Path | None = None,
    inspect=None,
    clocks: bool = False,
):
    attempts = []
    data = defaultdict(list)
    files = {}
    seen = set()
    wheels = set()
    case_hashes = {}
    for root in roots:
        listing = root / "plugins/thala/reports"
        dirs = sorted(p.parent for p in listing.glob("*/run.json"))
        check(bool(dirs), "輸入目錄找不到 thala 的 TestPilot 報告")
        for directory in dirs:
            hashes = {}

            def read(
                path, *, lines=False, plain=False, hashes=hashes, directory=directory
            ):
                raw = path.read_bytes()
                relative = path.relative_to(directory)
                hashes[str(relative)] = hashlib.sha256(raw).hexdigest()
                # 只保存重建報告實際用到的資料。摘要和副本取自同一次讀取。
                if archive is not None:
                    copy = archive / "plugins/thala/reports" / directory.name / relative
                    copy.parent.mkdir(parents=True, exist_ok=True)
                    with copy.open("xb") as f:
                        f.write(raw)
                if plain:
                    return raw.decode()
                return (
                    [json.loads(s) for s in raw.splitlines()]
                    if lines
                    else json.loads(raw)
                )

            info = read(directory / "run.json")
            rid = info["run_id"]
            check(
                info["plugin_name"] == "thala"
                and rid == directory.name
                and rid not in seen,
                "重複或不符的執行識別",
            )
            seen.add(rid)
            check(
                info["status"] == "ok" and not info["unfinished_case_ids"],
                "來源報告尚未完整結束",
            )
            p = info["provenance"]
            check(
                p["source_fixed"] is True
                and p["sdk"] == "2.0"
                and p["core"]["version"] == "1.0.0",
                "來源有異動或 Core 與 SDK 版本不同",
            )
            wheels.add((p["core"]["sha256"], p["plugin"]["sha256"]))
            entries = read(directory / "results.jsonl", lines=True)
            check(
                Counter(x["case_id"] for x in entries)
                == Counter(info["selected_case_ids"])
                and entries,
                "案例清單與實際結果不一致",
            )
            check(
                all(x["result"] == "Pass" for x in entries)
                == (info["overall"] == "PASS"),
                "來源報告的總結果不一致",
            )
            for x in entries:
                case = x["case_id"]
                check(
                    re.fullmatch("[a-z0-9-]+", case)
                    and case
                    not in (
                        "report-performance",
                        "report-ignored",
                        "report-test-clocks",
                    ),
                    "來源案例識別無效",
                )
                fingerprint = p["cases"][case]
                check(
                    case_hashes.setdefault(case, fingerprint) == fingerprint,
                    "同名案例定義已改變",
                )
                case_dir = directory / "artifacts" / case
                steps = sorted(f.parent for f in case_dir.glob("*/001.out"))
                ok = x["result"] == "Pass"
                check(bool(steps) or not ok, "通過的案例缺少版本紀錄")
                tests = []
                for folder in steps:
                    identity = read(folder / "001.out", plain=True).split()
                    check(
                        identity == [revision, tree], "報告與目前候選版本或來源樹不符"
                    )
                    m = read(folder / "metrics.json") if ok else None
                    if inspect is not None:
                        inspect(case, ok, folder, read, m)
                    if not ok:
                        continue
                    check(
                        (m["revision"], m["tree"]) == (revision, tree), "來源版本不一致"
                    )
                    # 舊的封存結果未記錄這個欄位，保留重播能力。
                    check(m.get("checkout_clean", True) is True, "候選版有未提交的變更")
                    if case.startswith("compare-") and "baseline" in m:
                        check(m["baseline"] == base, "混用了不同的比較基準")
                    if "passed" in m and "elapsed_ns" in m:
                        tests.append(
                            {
                                "step": folder.name,
                                "passed": m["passed"],
                                "ignored": m.get("ignored"),
                                "python": m.get("python_tests"),
                                "ns": positive(m["elapsed_ns"]),
                                "longest": longest_target(m),
                            }
                        )
                        if clocks and case in CLOCK_CASES:
                            tests[-1].update(clock_sample(case, m, folder, read))
                    for label, field, old, new in pairs(case, folder, m, read):
                        data[label, field].append((positive(old), positive(new)))
                attempts.append(
                    {
                        "run": rid,
                        "case": case,
                        "passed": ok,
                        "attempts": x["attempts_used"],
                        "round": x["round"],
                        "identified": bool(steps),
                        "tests": tests,
                    }
                )
            files[rid] = hashes
    check(len(wheels) == 1, "同一份比較需要相同的 Core 和 plugin 內容")
    attempts.sort(key=lambda x: (x["run"], x["round"], x["case"]))
    core, plugin = wheels.pop()
    return data, {
        "revision": revision,
        "tree": tree,
        "baseline": base,
        "core_sha256": core,
        "plugin_sha256": plugin,
        "files": files,
        "attempts": attempts,
    }


def render_clocks(manifest):
    rows = defaultdict(list)
    for item in manifest["attempts"]:
        if item["passed"] and item["case"] in CLOCK_CASES:
            check(len(item["tests"]) == 1, "時鐘案例缺少唯一的測試摘要")
            rows[item["case"]].append(item["tests"][0])
    md = [
        "",
        "## 實等與快速測試",
        "",
        "輪數與中位秒數都先列系統時間，再列快速版。命令時間含建置，Rust 測試時間只取測試框架的摘要。若測試框架報告零秒，該列不計算倍率。",
        "",
        "| 系統時間案例 | 快速版案例 | 計時範圍 | 輪數 | 系統時間（秒） | 快速版（秒） | 倍率 |",
        "|:---|:---|:---|---:|---:|---:|---:|",
    ]
    results = []
    for wall, fast in CLOCKS.items():
        if wall not in rows and fast not in rows:
            continue
        check(rows[wall] and rows[fast], f"{wall} 與 {fast} 必須同時提供")
        both = (rows[wall], rows[fast])
        signatures = {
            (t["passed"], t["python"], t.get("target"), tuple(t.get("names", ())))
            for group in both
            for t in group
        }
        check(len(signatures) == 1, f"{wall} 與 {fast} 的測試內容不符")
        counts = list(map(len, both))
        for field, label, scale in (("ns", "命令", 1e9), ("seconds", "Rust 測試", 1)):
            if field not in rows[wall][0]:
                continue
            a, b = (median(t[field] for t in group) / scale for group in both)
            ratio = a / b if a and b else None
            value = f"{ratio:.2f}×" if ratio is not None else "—"
            md.append(
                f"| {wall} | {fast} | {label} | {counts[0]} / {counts[1]} | {a:.3f} | {b:.3f} | {value} |"
            )
            results.append(
                {
                    "wall": wall,
                    "fast": fast,
                    "scope": label,
                    "counts": counts,
                    "wall_s": a,
                    "fast_s": b,
                    "ratio": ratio,
                }
            )
    manifest["clock_results"] = results
    return md


def render(data, manifest, *, clocks=False):
    attempts = manifest["attempts"]
    failed = sum(not x["passed"] for x in attempts)
    if clocks:
        md = [
            "# Linux 測試時鐘對照",
            "",
            f"候選版 `{manifest['revision']}`，來源樹 `{manifest['tree']}`。",
            "",
            f"TestPilot Core 1.0.0，SDK 2.0。共 {len(attempts)} 筆案例結果，其中 {failed} 筆未通過。只比較同一候選版通過的案例。",
            *render_clocks(manifest),
        ]
    else:
        md = [
            "# Linux 效能與驗證紀錄",
            "",
            f"基準 `{manifest['baseline']}`，候選版 `{manifest['revision']}`，來源樹 `{manifest['tree']}`。",
            "",
            f"TestPilot Core 1.0.0，SDK 2.0。共 {len(attempts)} 筆案例結果，其中 {failed} 筆未通過。只取通過的成對量測，兩版各取中位數，再以基準除以候選版。倍率只適用於表列的工作量。",
            "",
            "| 案例 | 項目 | 量測組數 | 基準 | 候選版 | 倍率 | 目標 | 達標 |",
            "|:---|:---|---:|---:|---:|---:|---:|:---|",
        ]
    results = []
    for (case, field), values in sorted(data.items()) if not clocks else ():
        label, scale, goal = FIELDS[field]
        a, b = map(median, zip(*values))
        ratio = a / b
        met = ratio >= goal
        results.append(
            {
                "case": case,
                "field": field,
                "pairs": len(values),
                "before": a,
                "after": b,
                "ratio": ratio,
                "goal": goal,
                "met": met,
            }
        )
        md.append(
            f"| {case} | {label} | {len(values)} | {a / scale:,.9g} | {b / scale:,.9g} | {ratio:,.2f}× | {goal}× | {'是' if met else '否'} |"
        )
    tests = [(x, t) for x in attempts for t in x.get("tests", ())]
    if tests:
        md += [
            "",
            "## 通過的測試流程",
            "",
            "每列保留當次命令的完整時間，包括建置。最久的目標採 Rust 測試框架回報的時間，不含建置。平行目標會重疊，不可加總。不同命令可能執行相同測試，數目分列。空白表示該步驟未提供數值。",
            "",
            "| 執行識別 | 案例 | 步驟 | 通過 | 忽略 | Python | 秒 | 最久的目標 |",
            "|:---|:---|:---|---:|---:|---:|---:|:---|",
        ]
        for x, t in tests:
            ignored = t["ignored"] if t["ignored"] is not None else ""
            python = t["python"] if t["python"] is not None else ""
            md.append(
                f"| {x['run']} | {x['case']} | {t['step']} | {t['passed']} | {ignored} | {python} | {t['ns'] / 1e9:.3f} | {t['longest']} |"
            )
    md += [
        "",
        "## 各輪結果",
        "",
        "| 執行識別 | 案例 | 輪次 | 嘗試次數 | 版本已核對 | 結果 |",
        "|:---|:---|---:|---:|:---|:---|",
    ]
    for x in attempts:
        md.append(
            f"| {x['run']} | {x['case']} | {x['round']} | {x['attempts']} | {'是' if x['identified'] else '否'} | {'通過' if x['passed'] else '未通過'} |"
        )
    manifest["measurements"] = results
    return "\n".join(md) + "\n", {
        "cases": len(attempts),
        "failed": failed,
        "measurements": len(results),
        "goals_met": sum(x["met"] for x in results),
    }


def coverage(roots, out, revision, tree, base):
    # 舊報告只提供基準清單。兩次執行可以用不同版本的外掛，不跨報告比較耗時。
    check(len(roots) == 2, "依序提供基準清單與候選清單的兩個執行目錄")
    identities = list(
        (roots[0] / "plugins/thala/reports").glob(
            "*/artifacts/compare-test-inventory/run/001.out"
        )
    )
    check(len(identities) == 1, "需要一份成功的原版清單")
    inventories = []
    manifests = []
    for previous, root, identity in [
        (True, roots[0], identities[0].read_text().split()),
        (False, roots[1], [revision, tree]),
    ]:

        def inspect(case, ok, folder, read, m, previous=previous):
            check(ok and folder.name == "run", "測試清單來源執行失敗")
            if previous:
                check(case == "compare-test-inventory", "缺少原版清單")
                source, prefix = folder / "baseline", "baseline_"
            else:
                check(
                    case in {"test-workspace-inventory", "measure-workspace-cpu"},
                    "缺少候選版清單",
                )
                source, prefix = folder, ""
            check(
                m["gates"] == 1 and m["failed"] == 0 and m["checkout_clean"] is True,
                "需要乾淨版本通過完整測試",
            )
            if previous:
                check(m["baseline"] == base, "原版清單的基準不同")
            inventories.append(
                checked_counts(
                    read(source / "inventory.json"),
                    m[prefix + "passed"],
                    m[prefix + "ignored"],
                )
            )

        rev, source_tree = identity
        _, manifest = collect(
            [root],
            rev,
            source_tree,
            base,
            archive=out / ("reference" if previous else "candidate"),
            inspect=inspect,
        )
        check(len(manifest["attempts"]) == 1, "每個執行目錄只能有一份測試清單")
        manifests.append(manifest)
    check(len(inventories) == 2, "測試清單缺漏或重複")
    (out / "manifest.json").write_text(
        json.dumps(manifests, indent=2, sort_keys=True) + "\n"
    )
    old, new = inventories
    return {
        "baseline": base,
        "baseline_tests": old["tests"].total(),
        "tests": new["tests"].total(),
        "ignored": new["ignored"].total(),
        "targets": new["targets"].total(),
        **differences(out, old, new),
    }


def report(run: Run, mode: str = "performance") -> dict:
    check(mode in {"performance", "ignored", "clocks", "coverage"}, "報告種類無效")
    review = IgnoredReview() if mode == "ignored" else None
    paths = os.environ.get("THALA_TESTPILOT_REPORTS", "").split(os.pathsep)
    if not all(paths):
        raise FileNotFoundError("THALA_TESTPILOT_REPORTS")
    roots = [Path(x).resolve(strict=True) for x in paths]
    revision, tree = run.run("git", "rev-parse", "HEAD", "HEAD^{tree}").text().split()
    base = os.environ.get("THALA_TESTPILOT_BASE", BASE)
    check(re.fullmatch("[0-9a-f]{40}", base), "比較基準無效")
    try:
        if mode == "coverage":
            return coverage(roots, run.out, revision, tree, base)
        data, manifest = collect(
            roots,
            revision,
            tree,
            base,
            archive=run.out / "sources",
            inspect=review.inspect if review else None,
            clocks=mode == "clocks",
        )
        text, metrics = (
            review.render(manifest)
            if review is not None
            else render(data, manifest, clocks=mode == "clocks")
        )
        if mode == "clocks":
            metrics["clock_pairs"] = len({x["wall"] for x in manifest["clock_results"]})
    except (
        KeyError,
        ValueError,
        TypeError,
        AttributeError,
        IndexError,
        OverflowError,
    ) as exc:
        raise CheckFailed("量測報告格式無效或遺失必要資料") from exc
    (run.out / "RESULTS.md").write_text(text)
    (run.out / "manifest.json").write_text(
        json.dumps(manifest, indent=2, sort_keys=True) + "\n"
    )
    return {"baseline": base, **metrics}
