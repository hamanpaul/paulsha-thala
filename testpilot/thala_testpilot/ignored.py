"""以候選版的清單及實際輸出核對預設忽略測試。保留失敗與尚未執行的項目。"""

from __future__ import annotations

import re
from collections import Counter, defaultdict
from pathlib import Path

from .inventory import RESULT, TARGET
from .process import check
from .root import CI

LAYOUT = "common::root_mode_worktrees_matches_layout_permissions"
CHILD = "installer::rooted::in_directory_surface::inventory_"
PARENTS = {
    CHILD + tag + "fd_limit_child": CHILD + "many_" + kind + "_under_fd_limit"
    for tag, kind in (("", "files"), ("directories_", "directories"))
}
INVENTORIES = {
    "compare-test-inventory",
    "test-workspace-inventory",
    "test-workspace-tmpfs",
}
CARGO = {"test-locked-install", "test-t0", "docker-images"}
ROOT = {"root-rc", "root-more", "root-layout"}
GUEST = {"test-ipv4", "test-ipv6"}


class IgnoredReview:
    def __init__(self):
        self.entries = set()
        self.observed = defaultdict(set)

    def note(self, case, name, passed=True, target=None):
        self.observed[target, name].add((case, "pass" if passed else "fail"))

    def parents(self, text, case):
        parts = TARGET.split(text)
        for _, path, doc, block in zip(*[iter(parts[1:])] * 4):
            if doc:
                continue
            target = re.sub(r"-[0-9a-f]{16}$", "", Path(path).name)
            for child, parent in PARENTS.items():
                if "test " + parent + " ... ok" in block.splitlines():
                    self.note(case, child, target=target)

    def root(self, case, script, text):
        # 額外的 root 測試會分批執行。以每一條 --exact 和對應摘要配對，
        # 不把相同名稱的 93 個 layout 目標混在一起。
        items = re.findall(r"([\w-]+)-[0-9a-f]{16} --exact (\S+) --ignored\b", script)
        results = list(RESULT.finditer(text))
        check(items and len(items) == len(results), "root 測試與結果數量不同")
        start = 0
        for (target, name), result in zip(items, results):
            check(
                "test " + name + " ... " in text[start : result.start()],
                "root 測試名稱與結果不符",
            )
            status, passed, failed, skipped, measured, _ = result.groups()
            check(
                (status, passed, failed) in (("ok", "1", "0"), ("FAILED", "0", "1"))
                and skipped == measured == "0",
                "root 測試結果不完整",
            )
            self.note(case, name, status == "ok", target)
            start = result.end()

    def inspect(self, case, ok, folder, read):
        if case not in INVENTORIES | CARGO | ROOT | GUEST | {
            "compare-snapshot-tick",
            "measure-snapshot-tick",
            "root-ci",
            "docker-wp14",
        }:
            return
        if not ok and case not in ROOT:
            return
        if case in INVENTORIES:
            rows = read(folder / "inventory.json")["ignored"]
            entries = {tuple(row) for row, _ in rows}
            check(
                entries
                and len(entries) == len(rows)
                and all(len(k) == 3 and n == 1 for k, n in rows),
                "忽略項目無法唯一識別",
            )
            check(not self.entries or self.entries == entries, "忽略清單不一致")
            self.entries = entries
        for command in read(folder / "commands.jsonl", lines=True):
            args = command["argv"]
            first = Path(args[0]).name
            if not (
                (case in INVENTORIES and args[:2] == ["bash", "scripts/gates.sh"])
                or (case in CARGO and args[:2] == ["cargo", "test"])
                or (
                    case in ROOT | GUEST | {"root-ci"} and args[:2] == ["docker", "run"]
                )
                or (
                    case == "docker-wp14"
                    and args[:2] == ["bash", "docker/tests/wp14.sh"]
                )
                or (
                    case.endswith("-snapshot-tick")
                    and first.startswith("prod_snapshot_tick_bench-")
                )
            ):
                continue
            filename = command["stdout"]
            check(re.fullmatch(r"\d+\.out", filename), "無效的測試輸出檔名")
            text = read(folder / filename, plain=True)
            if case in ROOT:
                self.root(case, args[-1], text)
                continue
            check(command["exit_code"] == 0, "測試輸出未正常完成")
            if case in INVENTORIES:
                self.parents(text, case)
            elif case in GUEST:
                check("VM_DONE=0" in text, "來賓未完成測試")
                for name in re.findall(r"^VM_PASS (\S+)", text, re.MULTILINE):
                    self.note(case, name)
            elif case == "docker-wp14":
                check(
                    "WP14 verified test bodies uid:" in text
                    and re.search(r"^WP14 passed=\d+ failed=0\b", text, re.MULTILINE),
                    "WP14 未完整驗證",
                )
                for name in re.findall(r"^test (\S+) \.\.\. ", text, re.MULTILINE):
                    if name != LAYOUT:
                        self.note(case, name)
            else:
                names = re.findall(r"^test (\S+) \.\.\. ok\s*$", text, re.MULTILINE)
                if case == "root-ci":
                    check(names.count(LAYOUT) == len(CI), "CI root 的 layout 數量不符")
                    for target in CI:
                        self.note(case, LAYOUT, target=target)
                for name in names:
                    if name != LAYOUT:
                        self.note(case, name)

    def render(self, manifest):
        check(self.entries, "缺少候選版的忽略清單")
        count = Counter(name for _, _, name in self.entries)
        report = []
        for label, target, name in sorted(self.entries):
            results = set(self.observed[target, name])
            if count[name] == 1:
                results.update(self.observed[None, name])
            status = (
                "fail"
                if any(v == "fail" for _, v in results)
                else ("pass" if results else "missing")
            )
            report.append(
                {
                    "target": [label, target],
                    "name": name,
                    "status": status,
                    "sources": sorted(results),
                }
            )
        manifest["ignored"] = report
        total = Counter(row["status"] for row in report)
        failed_sources = sum(not row["passed"] for row in manifest["attempts"])
        lines = [
            "# 預設忽略測試核對",
            "",
            f"候選版 `{manifest['revision']}`。共 {len(report)} 項，{total['pass']} 項通過，{total['fail']} 項失敗，{total['missing']} 項缺少紀錄。輸入中有 {failed_sources} 筆案例未通過。",
            "",
            "同一個測試目標與名稱只計一次。安裝測試的子程序以同一執行檔中負責呼叫它的父案例為準。曾失敗的項目會保留所有結果。",
            "",
            "| 目標 | 測試 | 結果 | TestPilot 案例 |",
            "|:---|:---|:---|:---|",
        ]
        labels = {"pass": "通過", "fail": "失敗", "missing": "缺少紀錄"}
        for row in report:
            sources = "、".join(
                f"{case}（{labels[status]}）" for case, status in row["sources"]
            )
            lines.append(
                f"| {row['target'][1]} | `{row['name']}` | {labels[row['status']]} | {sources} |"
            )
        return "\n".join(lines) + "\n", {
            "cases": len(report),
            "passed": total["pass"],
            "failed": total["fail"],
            "missing": total["missing"],
            "failed_sources": failed_sources,
        }
