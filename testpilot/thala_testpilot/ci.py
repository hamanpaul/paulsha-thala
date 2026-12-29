"""執行工作區、CI、權限與政策回歸。各案例沿用 repo 的正式入口。"""

from __future__ import annotations

import os
import re
import shutil
import sys
from pathlib import Path

from .build import executable, release
from .inventory import summary
from .process import Run, check


def workspace(run: Run, *options: str) -> dict:
    return summary(
        run.run(
            "python3",
            "-I",
            "scripts/run_workspace_tests.py",
            "cargo",
            "test",
            *options,
            merge=True,
        )
    )


def python_checks(run: Run, name: str) -> dict:
    if name in {"fault_gate", "rc"}:
        script = run.root / "docker/tests" / f"m5_{name}_regressions.py"
        return summary(
            run.run(
                "python3",
                "-I",
                "scripts/run_regressions.py",
                script,
                merge=True,
            )
        )
    if name == "pytest":
        result = run.run(
            "python3",
            "-m",
            "pytest",
            "-q",
            "-p",
            "no:cacheprovider",
            "tests",
            merge=True,
        )
        match = re.search(r"^(\d+) passed in ", result.text(), re.MULTILINE)
        check(match is not None, "pytest 缺少完整的通過摘要")
        return {**result.metrics(), "passed": int(match[1])}
    if name == "home":
        # 此案例量測 gate 是否留下環境變數，必須從未設定的狀態開始。
        run.env.pop("PYTHONDONTWRITEBYTECODE", None)
        result = run.run(
            "bash", "scripts/tests/gates_python_home_regressions.sh", merge=True
        )
        check(
            "PASS gates_python_home_regressions" in result.text(),
            "gate 未完成 HOME 隔離驗證",
        )
        return result.metrics()
    if name == "workflow":
        return run.run(
            "python3", "-IB", "scripts/tests/check_linux_test_workflow.py"
        ).metrics()
    if name == "plugin":
        result = run.run(
            sys.executable,
            "-I",
            "-B",
            "-m",
            "unittest",
            "discover",
            "-s",
            run.root / "testpilot/tests",
            "-v",
            cwd=run.work,
            merge=True,
        )
        return summary(result)
    check(name == "wp4a2", "未支援的 Python 測試")
    build = run.run(
        "cargo",
        "build",
        "--locked",
        "-p",
        "thala-daemon",
        "--features",
        "test-support",
        "--bin",
        "thala-fake-harness",
        "--message-format=json-render-diagnostics",
    )
    harness = executable(build, "thala-fake-harness")
    return summary(
        run.run(
            "python3",
            "-IB",
            "docker/tests/wp4a2-regressions.py",
            "-v",
            env={"WP8_FAKE_HARNESS": str(harness)},
            merge=True,
        )
    )


def source_tree_contract(run: Run) -> dict:
    # 只改暫存副本。先確認控制組會通過，再檢查三個變異都被相同的測試抓到。
    for name in (
        "docker/build.sh",
        "docker/versions.env",
        "docker/tests/wp4a2-regressions.py",
        "docker/tests/wp4a1-deferred.sh",
        "docker/tests/image_contract_regressions.py",
        "scripts/container/thala-ctl.d/image-contract.py",
    ):
        dest = run.work / name
        dest.parent.mkdir(parents=True, exist_ok=True)
        shutil.copy2(run.root / name, dest)
    build = run.work / "docker/build.sh"
    source = build.read_text()
    caught = 0
    for old, new in (
        ("", ""),
        ("THALA_BUILD_SOURCE_TREE=$source_tree", "THALA_BUILD_SOURCE_TREE=unknown"),
        (
            'if [[ "$target" == prod && "$source_tree" == unknown ]]; then',
            "if false; then",
        ),
        ('&& [[ -z "$source_status" ]]', "&& true"),
    ):
        check(not old or source.count(old) == 1, "建置入口的待測條件已變更")
        build.write_text(source.replace(old, new))
        result = run.run(
            "python3",
            "-IB",
            "docker/tests/wp4a2-regressions.py",
            "DriverTests.test_f_vol3_build_entry_injects_tree_only_for_clean_worktree",
            cwd=run.work,
            require_success=False,
            merge=True,
            limit=20,
        )
        if old:
            check(
                result.exit_code == 1
                and "FAIL: test_f_vol3" in result.text()
                and "AssertionError" in result.text(),
                "來源版本錯誤未被測試發現",
            )
            caught += 1
        else:
            check(
                result.exit_code == 0 and "Ran 1 test" in result.text(),
                "乾淨工作目錄的控制組未通過",
            )
    return {"controls": 1, "caught": caught}


def t0(run: Run) -> dict:
    tool = release(run, "thala")["thala"]
    return summary(
        run.run(
            "cargo",
            "test",
            "--locked",
            "-p",
            "thala-testkit",
            "--test",
            "m5_t0_fixture_cli",
            "--",
            "--include-ignored",
            env={"THALA_T0_THALA": str(tool)},
            merge=True,
        )
    )


def policy(run: Run) -> dict:
    base = os.environ.get("THALA_TESTPILOT_PR_BASE", "main")
    head = run.run("git", "branch", "--show-current").text().strip()
    check(bool(head) and head != base, "政策檢查需要本機 PR 分支")
    check(
        not run.run("git", "status", "--porcelain").text(),
        "政策檢查需要乾淨的 checkout",
    )
    run.run("git", "diff", "--check", base + "...HEAD")
    for item in ("AGENTS.md", "GEMINI.md", ".github/copilot-instructions.md"):
        path = run.root / item
        check(
            path.is_symlink() and path.resolve() == run.root / "CLAUDE.md",
            "agent 規範連結錯誤",
        )
    engine = Path(os.environ["THALA_TESTPILOT_POLICY_SRC"]).resolve()
    version = (engine / "VERSION").read_text().strip()
    declared = re.search(
        r"^policy_version:\s*['\"]?([\d.]+)",
        (run.root / ".project-policy.yml").read_text(),
        re.MULTILINE,
    )
    check(declared is not None and declared[1] == version, "政策引擎版本與 repo 不同")
    result = run.run(
        "python3",
        "-B",
        "-m",
        "policy_check",
        "--repo",
        run.root,
        "--pr-title",
        os.environ["THALA_TESTPILOT_PR_TITLE"],
        "--pr-body",
        os.environ["THALA_TESTPILOT_PR_BODY"],
        "--pr-labels",
        os.environ.get("THALA_TESTPILOT_PR_LABELS", ""),
        "--pr-base-ref",
        base,
        "--pr-head-ref",
        head,
        env={"PYTHONPATH": str(engine)},
        merge=True,
    )
    counts = {
        k: int(v)
        for k, v in re.findall(
            r"^- (pass|fail|warn): (\d+)", result.text(), re.MULTILINE
        )
    }
    return {**result.metrics(), "engine": version, **counts}
