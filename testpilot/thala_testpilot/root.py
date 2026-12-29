"""在隔離的容器內跑原 CI root 清單與另列的 Linux 忽略測試。"""

from __future__ import annotations

import re
import shlex
from pathlib import Path

from .build import BINS, PROBES, artifacts
from .containers import images, key
from .process import Run, check

CI = ("uid", "uid_daemon", "trust", "worktree", "skills", "monitor")
MORE = {
    "core_loop",
    "e7",
    "m6_monitor_consumer",
    "m5_fixpkg_permissions",
    "wp14_r7",
    "wp14_release",
}


def test_executables(run: Run, *names: str) -> dict[str, Path]:
    build = run.run(
        "cargo",
        "test",
        "--locked",
        "-p",
        "thala-daemon",
        "--features",
        "test-support",
        *(
            arg
            for name in names
            for arg in (("--lib",) if name == "thala_daemon" else ("--test", name))
        ),
        "--no-run",
        "--message-format=json-render-diagnostics",
    )
    result = {}
    for row in artifacts(build):
        target = row["target"]
        if not (
            row["profile"]["test"]
            and row["executable"]
            and set(target["kind"]) & {"test", "lib"}
        ):
            continue
        name, exe = target["name"], Path(row["executable"]).resolve()
        check(
            exe.parent == run.target / "debug/deps" and exe.is_file(),
            "測試執行檔不在這次建置的目錄",
        )
        check(name not in result, f"{name} 有多個同名執行檔")
        result[name] = exe
    required = set(names) if names else set(CI) | MORE | {"thala_daemon"}
    check(required <= result.keys(), "未建齊測試執行檔")
    return result


def workflow_script(root: Path) -> str:
    text = (root / ".github/workflows/tests.yml").read_text()
    matches = re.findall(
        r'^          uid_list_status=0\n.*?^          echo "Executed root-mode tests:[^\n]*\n',
        text,
        re.MULTILINE | re.DOTALL,
    )
    check(len(matches) == 1, "找不到唯一的 CI root 測試步驟")
    return (PROBES / "container-root.sh").read_text() + re.sub(
        r"\bsudo ", "", matches[0]
    )


def ci_root(run: Run, base: list, image: str, tests: dict) -> dict:
    run.run("cargo", "build", "--locked", "-p", "thala-init")
    check(
        all((run.target / "debug" / b).is_file() for b in BINS),
        "未建齊安裝測試需要的程式",
    )
    script = run.work / "root.sh"
    script.write_text(workflow_script(run.root))
    cargo = run.run("rustup", "which", "cargo").text().strip()
    env = {f"{name}_exe": tests[name] for name in CI}
    env.update(
        cred_grant_exe=tests["thala_daemon"],
        HOST_CARGO=cargo,
        RUST_TEST_THREADS="1",
        PROPTEST_CASES="512",
    )
    result = run.run(
        *base,
        "--cgroupns=host",
        "--entrypoint",
        "/bin/bash",
        "--tmpfs",
        "/opt/thala:rw,exec,nosuid,size=512m",
        "-v",
        f"{script}:/tmp/root.sh:ro",
        *(arg for k, value in env.items() for arg in ("-e", f"{k}={value}")),
        image,
        "/tmp/root.sh",
        *BINS,
        merge=True,
    )
    counts = re.findall(
        r"^Executed root-mode tests: [0-9+]+=(\d+) \(matches --ignored --list\)$",
        result.text(),
        re.MULTILINE,
    )
    check(len(counts) == 1, "CI 未核對 root 清單")
    return {**result.metrics(), "passed": int(counts[0])}


def selections(run: Run, mode: str) -> list[tuple[Path, str]]:
    script = (run.root / "docker/tests/m5-rc-root.sh").read_text()
    rows = re.search(r"^container_rows=\((.*?)^\)", script, re.MULTILINE | re.DOTALL)
    check(rows is not None, "缺少容器 root 清單")
    rc = set(re.findall(r"'(\w+)\|(\w+)\|", rows[1]))
    # layout 要找出所有專案裡重名的權限案例，仍由 Cargo 列出全部目標。
    if mode == "layout":
        tests = test_executables(run)
        targets = tests.keys() - set(CI)
    else:
        targets = {name for name, _ in rc} if mode == "rc" else MORE
        check(targets, "root 測試目標為空")
        tests = test_executables(run, *sorted(targets))
    selected = []
    for name in sorted(targets):
        tests_list = run.run(tests[name], "--ignored", "--list").text().splitlines()
        for line in tests_list:
            if not line.endswith(": test"):
                continue
            test = line[:-6]
            if test == "common::root_mode_worktrees_matches_layout_permissions":
                keep = mode == "layout"
            else:
                keep = mode == "more" or (
                    mode == "rc" and (name, test.split("::")[-1]) in rc
                )
            if keep:
                selected.append((tests[name], test))
    check(
        selected and (mode != "rc" or len(selected) == len(rc)),
        "root 測試清單與容器不符",
    )
    return selected


def root_suite(run: Run, mode: str) -> dict:
    check(mode in {"ci", "layout", "rc", "more"}, "不支援的 root 測試")
    flavor = "ci-release" if mode == "rc" else "ci-test"
    image = images(run, flavor)[key(flavor)]
    base = [
        "docker",
        "run",
        "--rm",
        "--pull",
        "never",
        "--network",
        "none",
        "--user",
        "0",
        "-v",
        f"{run.root}:{run.root}:ro",
        "-v",
        f"{run.target}/debug:{run.target}/debug:ro",
        "-e",
        f"CARGO_TARGET_DIR={run.target}",
    ]
    if mode == "ci":
        return ci_root(run, base, image, test_executables(run, *CI, "thala_daemon"))
    items = selections(run, mode)
    base.extend(
        (
            "--read-only",
            "--security-opt=no-new-privileges",
            "--cap-drop=ALL",
            *(
                "--cap-add=" + c
                for c in ("DAC_OVERRIDE", "SETUID", "SETGID", "CHOWN", "FOWNER", "KILL")
            ),
            "--tmpfs",
            "/claim:rw,exec,nosuid,nodev,mode=0755",
            "--tmpfs",
            "/tmp:rw,exec,nosuid,nodev,mode=1777",
            "--tmpfs",
            f"{run.target}/tmp:rw,exec,nosuid,nodev,mode=1777",
            "-e",
            "CARGO=/opt/rust/cargo/bin/cargo",
            "-e",
            f"CARGO_MANIFEST_DIR={run.root}/crates/thala-daemon",
            "-e",
            "HOME=/tmp/home",
            "-e",
            "GIT_CONFIG_GLOBAL=/dev/null",
            "-e",
            "GIT_CONFIG_NOSYSTEM=1",
        )
    )
    if mode == "rc":
        base.extend(("-e", "THALA_M5_ROOT_FIXTURES=1"))
    base.extend(("--entrypoint", "/usr/bin/tini", image, "-s", "--", "/bin/bash", "-c"))
    passed = elapsed = peak = 0
    errors = []
    for batch in [items] if mode == "layout" else [[item] for item in items]:
        commands = [
            "set -eu",
            "umask 022",
            "mkdir -m 0700 /tmp/home",
            "mkdir -m 0755 /tmp/cwd",
            "cd /tmp/cwd",
            "rc=0",
        ]
        for exe, name in batch:
            commands.append(
                shlex.join(
                    [
                        str(exe),
                        "--exact",
                        name,
                        "--ignored",
                        "--test-threads=1",
                        "--nocapture",
                    ]
                )
                + " || rc=1"
            )
        commands.append("exit $rc")
        result = run.run(
            *base, "\n".join(commands), limit=180, merge=True, require_success=False
        )
        count = result.text().count("test result: ok. 1 passed; 0 failed; 0 ignored")
        if count != len(batch) or result.exit_code:
            errors.append(result.stdout.name)
        passed += count
        elapsed += result.elapsed_ns
        peak = max(peak, result.peak_rss_kib)
    return {
        "passed": passed,
        "failed_batches": len(errors),
        "logs": errors,
        "elapsed_ns": elapsed,
        "peak_rss_kib": peak,
    }
