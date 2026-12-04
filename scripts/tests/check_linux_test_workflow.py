#!/usr/bin/env python3
"""確認 linux 測試工作在 test-support 失敗後仍會執行所有診斷步驟。"""

from pathlib import Path
import re
import sys


WORKFLOW = Path(__file__).resolve().parents[2] / ".github/workflows/tests.yml"
START = "daemon test-support and Linux test execution count"
END = "thala-daemon production tree 不啟用 fixtures"
CONTINUE_CONDITION = "${{ !cancelled() }}"


def main() -> int:
    lines = WORKFLOW.read_text(encoding="utf-8").splitlines()
    in_linux = False
    steps = []
    current = None

    for line_number, line in enumerate(lines, start=1):
        if re.match(r"^  linux:\s*$", line):
            in_linux = True
            continue
        if in_linux and re.match(r"^  [A-Za-z0-9_-]+:\s*$", line):
            break
        if not in_linux:
            continue
        if re.match(r"^      - name:", line):
            if current is not None:
                steps.append(current)
            current = {"name": line.split(":", 1)[1].strip(), "line": line_number, "if": None}
        elif current is not None and re.match(r"^        if:", line):
            current["if"] = line.split(":", 1)[1].strip()

    if current is not None:
        steps.append(current)

    names = [step["name"] for step in steps]
    try:
        first = names.index(START)
        last = names.index(END, first)
    except ValueError as error:
        print(f"linux workflow 缺少預期步驟：{error}", file=sys.stderr)
        return 1

    failures = [
        step for step in steps[first + 1 : last + 1]
        if step["if"] != CONTINUE_CONDITION
    ]
    if failures:
        for step in failures:
            print(f"第 {step['line']} 行步驟 {step['name']} 缺少 if: {CONTINUE_CONDITION}", file=sys.stderr)
        return 1

    print(f"linux 工作的 {last - first} 個後續步驟皆設定 {CONTINUE_CONDITION}")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
