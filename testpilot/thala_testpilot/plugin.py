"""TestPilot SDK 2.0 的 thala 測試與效能量測。"""

from __future__ import annotations

import json
import os
import re
import shutil
import sys
import tempfile
from pathlib import Path

from testpilot.api import (
    CaseValidationError,
    PluginBase,
    fail,
    load_cases_dir,
    validate_string_list,
)

from .process import CheckFailed, Run
from .workloads import actions


def repository() -> Path:
    if value := os.environ.get("THALA_TESTPILOT_REPO"):
        return Path(value).resolve()
    for path in (Path.cwd(), Path(__file__).resolve().parents[2]):
        if (path / "crates/thala-daemon/Cargo.toml").is_file():
            return path
    return Path.cwd()


def checkout_state(run: Run) -> tuple[list[str], bool]:
    # 第一份輸出保留 commit 和 tree，供 report-performance 核對。
    revision = run.run("git", "rev-parse", "HEAD", "HEAD^{tree}").text().splitlines()
    status = run.run(
        "git",
        "--no-optional-locks",
        "status",
        "--porcelain",
        "-z",
        "--untracked-files=normal",
    )
    return revision, status.stdout.stat().st_size == 0


class Plugin(PluginBase):
    api_version = "2.0"
    name = "thala"
    version = "0.1.0"

    def discover_cases(self) -> list[dict]:
        return load_cases_dir(self.cases_dir)

    def validate_case(self, case: dict) -> None:
        source = case["id"]
        validate_string_list(
            case.get("tools", []), source=source, field="tools", allow_empty=True
        )
        steps = set()
        for step in case["steps"]:
            key = step["id"]
            if not re.fullmatch(r"[a-z0-9][a-z0-9_-]*", key) or key in steps:
                raise CaseValidationError(f"{source} 步驟名稱無效")
            steps.add(key)
            cmd = validate_string_list(
                step.get("command"), source=source, field="command"
            )
            if (
                cmd[0] not in actions
                or type(step.get("timeout")) is not int
                or step["timeout"] <= 0
            ):
                raise CaseValidationError(f"{source} 未知命令或無效期限")
        for criterion in case["pass_criteria"]:
            if not isinstance(criterion, dict) or set(criterion) - {
                "step",
                "equals",
                "at_least",
                "at_most",
            }:
                raise CaseValidationError(f"{source} 判定條件無效")
            key = criterion.get("step")
            if key not in steps or len(criterion) == 1:
                raise CaseValidationError(f"{source} 每個步驟需要一組判定條件")
            steps.remove(key)
            for op, expected in criterion.items():
                if op == "step":
                    continue
                if (
                    not isinstance(expected, dict)
                    or not expected
                    or any(
                        not isinstance(k, str)
                        or type(v)
                        not in (
                            (int, float, bool, str) if op == "equals" else (int, float)
                        )
                        for k, v in expected.items()
                    )
                ):
                    raise CaseValidationError(f"{source} {op} 需要非空的判定條件")
        if steps:
            raise CaseValidationError(f"{source} 有步驟缺少判定條件")

    def verify_env(self, case: dict, topology) -> bool:
        if sys.platform != "linux":
            return fail(case, "FailEnv", "需要 Linux 與 GNU time")
        root = repository()
        if not all(
            (root / item).is_file()
            for item in (
                "Cargo.lock",
                "crates/thala-daemon/Cargo.toml",
                "scripts/gates.sh",
            )
        ):
            return fail(
                case, "FailEnv", "請在 thala checkout 執行，或設定 THALA_TESTPILOT_REPO"
            )
        if any(step["command"][0] == "policy" for step in case["steps"]):
            for key in ("POLICY_SRC", "PR_TITLE", "PR_BODY"):
                field = "THALA_TESTPILOT_" + key
                if not os.environ.get(field):
                    return fail(case, "FailEnv", f"缺少 {field}")
        for tool in ("git", "/usr/bin/time", *case.get("tools", [])):
            if not shutil.which(tool):
                return fail(case, "FailEnv", f"缺少 {Path(tool).name}")
        return True

    def execute_step(self, case: dict, step: dict, topology) -> dict:
        cmd, *args = step["command"]
        try:
            with tempfile.TemporaryDirectory(
                prefix="thala-tp-", dir="/tmp"
            ) as directory:
                work = Path(directory)
                out = Path(case.get("_artifact_dir", directory)) / step["id"]
                run = Run(repository(), work, out, step["timeout"])
                revision, clean = checkout_state(run)
                metrics = actions[cmd](run, *args)
                after, still_clean = checkout_state(run)
                if revision != after:
                    raise CheckFailed("案例執行中切換了候選版本")
                evidence = {
                    **metrics,
                    "revision": revision[0],
                    "tree": revision[1],
                    "checkout_clean": clean and still_clean,
                }
                (out / "metrics.json").write_text(
                    json.dumps(evidence, indent=2, ensure_ascii=False) + "\n"
                )
                return {
                    "success": True,
                    "output": json.dumps(evidence, ensure_ascii=False),
                    "metrics": metrics,
                }
        except CheckFailed as exc:
            message = str(exc)
            fail(case, "FailTest", message)
        except (OSError, TimeoutError) as exc:
            message = f"執行環境錯誤 {type(exc).__name__}，請檢查工具與目錄"
            fail(case, "FailEnv", message)
        return {"success": False, "output": message}

    def evaluate(self, case: dict, results: dict) -> bool:
        for condition in case["pass_criteria"]:
            step = condition["step"]
            result = results["steps"].get(step)
            if not result or result.get("success") is not True:
                return fail(case, "FailTest", f"{step} 沒有成功結果")
            metrics = result["metrics"]
            for op in ("equals", "at_least", "at_most"):
                for key, expected in condition.get(op, {}).items():
                    measured = metrics.get(key)
                    if op == "equals":
                        ok = type(measured) is type(expected) and measured == expected
                    elif type(measured) not in (int, float):
                        ok = False
                    else:
                        ok = (
                            measured >= expected
                            if op == "at_least"
                            else measured <= expected
                        )
                    if not ok:
                        return fail(
                            case,
                            "FailTest",
                            f"{step} {key} 實測 {measured}，預期 {op} {expected}",
                        )
        return True
