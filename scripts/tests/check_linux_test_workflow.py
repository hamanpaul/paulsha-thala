#!/usr/bin/env python3
"""確認 linux 測試工作在 test-support 步驟之後的執行條件。

GitHub Actions 計費（12-04 owner）：test-support 失敗後，只有短的診斷步驟（root-mode uid tests、
兩個 cargo tree 檢查）繼續執行；其餘昂貴步驟（crash points 的 release 建置、mingw 下載、Windows
交叉檢查）只在前面全部成功時執行，且 mingw 下載必須排在 test-support 步驟之後。
"""

from pathlib import Path
import re
import sys


WORKFLOW = Path(__file__).resolve().parents[2] / ".github/workflows/tests.yml"
START = "daemon test-support and Linux test execution count"
END = "thala-daemon production tree 不啟用 fixtures"
CONTINUE_CONDITION = "${{ !cancelled() }}"
CONTINUE_STEPS = {
    "root-mode uid tests",
    "thala-domain 禁字依賴檢查",
    "thala-daemon production tree 不啟用 fixtures",
}
MINGW_PREFIX = "Install mingw"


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

    errors = []
    later = steps[first + 1 : last + 1]
    for step in later:
        if step["name"] in CONTINUE_STEPS:
            if step["if"] != CONTINUE_CONDITION:
                errors.append(f"第 {step['line']} 行步驟 {step['name']} 必須設定 if: {CONTINUE_CONDITION}")
        elif step["if"] is not None:
            errors.append(f"第 {step['line']} 行步驟 {step['name']} 不得設定 if（前面失敗時不執行）：目前為 {step['if']}")
    missing = CONTINUE_STEPS - {step["name"] for step in later}
    errors.extend(f"test-support 步驟之後缺少診斷步驟 {name}" for name in sorted(missing))
    mingw = [index for index, step in enumerate(steps) if step["name"].startswith(MINGW_PREFIX)]
    if len(mingw) != 1 or mingw[0] <= first:
        errors.append(f"{MINGW_PREFIX} 必須恰好一個，且排在 {START} 之後")
    if errors:
        for error in errors:
            print(error, file=sys.stderr)
        return 1

    print(f"linux 工作 test-support 之後 {len(later)} 個步驟：{len(CONTINUE_STEPS)} 個診斷步驟設定 {CONTINUE_CONDITION}，其餘只在成功時執行；mingw 下載在 test-support 之後")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
