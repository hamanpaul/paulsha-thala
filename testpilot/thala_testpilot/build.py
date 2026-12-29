"""依 Cargo 本次回報的產物建置與連結，避免選到舊的 rlib 或先前的執行檔。"""

from __future__ import annotations

import hashlib
import json
import re
import time
import tomllib
from contextlib import contextmanager
from pathlib import Path

from .process import Run, Sample, check

PROBES = Path(__file__).with_name("probes")
BINS = (
    "thala",
    "thala-core",
    "thala-daemon",
    "thala-init",
    "thala-installer",
    "thala-isolation-probe",
    "thala-judgment-proxy",
)


def digest(path: Path) -> str:
    with path.open("rb") as f:
        return hashlib.file_digest(f, "sha256").hexdigest()


def artifacts(output: Sample) -> list[dict]:
    with output.stdout.open() as stream:
        return [
            item
            for line in stream
            if (item := json.loads(line)).get("reason") == "compiler-artifact"
        ]


def executable(output: Sample, name: str) -> Path:
    paths = {
        a["executable"]
        for a in artifacts(output)
        if a.get("executable") and a["target"]["name"] == name
    }
    check(len(paths) == 1, f"找不到唯一的 {name} 執行檔")
    return Path(paths.pop())


def fake_harness(run: Run) -> Path:
    build = run.run(
        "cargo",
        "build",
        "--profile",
        "test",
        "--locked",
        "-p",
        "thala-daemon",
        "--features",
        "test-support",
        "--bin",
        "thala-fake-harness",
        "--message-format=json-render-diagnostics",
    )
    return executable(build, "thala-fake-harness")


def release(
    run: Run,
    *bins: str,
    target: str | None = None,
    env: dict | None = None,
    settings: tuple[str, ...] = (),
) -> dict[str, Path]:
    args = [
        "cargo",
        "build",
        "--release",
        "--locked",
        "--message-format=json-render-diagnostics",
    ]
    for setting in settings:
        args.extend(("--config", setting))
    if target:
        args.extend(("--target", target))
    if "thala-init" in bins:
        args.extend(("-p", "thala-init"))
    if set(bins) - {"thala-init"}:
        args.extend(("-p", "thala-daemon"))
    for name in bins:
        args.extend(("--bin", name))
    tree = run.run("git", "rev-parse", "HEAD^{tree}").text().strip()
    build = run.run(*args, env={**(env or {}), "THALA_BUILD_SOURCE_TREE": tree})
    return {name: executable(build, name) for name in bins}


@contextmanager
def probe_build(target: Path, end: float):
    # Cargo 會將不同 features 的 rlib 連到同一個未帶雜湊的檔名。連結量測程式
    # 前若另一個案例覆寫它，rustc 會同時載入兩份不同的領域型別。
    import fcntl

    target.mkdir(parents=True, exist_ok=True)
    with (target / ".thala-testpilot-probe.lock").open("a") as file:
        while True:
            try:
                fcntl.flock(file, fcntl.LOCK_EX | fcntl.LOCK_NB)
                break
            except BlockingIOError:
                remaining = end - time.monotonic()
                if remaining <= 0:
                    raise TimeoutError("等待同一建置目錄的量測程式逾時") from None
                time.sleep(min(0.05, remaining))
        yield


def compile_probe(
    run: Run, name: str, *, support: str = "", symbols: bool = False
) -> Path:
    with probe_build(run.target, run.end):
        return _compile_probe(run, name, support, symbols)


def _compile_probe(run: Run, name: str, support: str, symbols: bool) -> Path:
    check(re.fullmatch(r"[a-z][a-z0-9_]*", name) is not None, "無效的量測程式名稱")
    probe = PROBES / f"{name}.rs"
    source = probe.read_text()
    if name == "shadow":
        # 與 repo 原有的 Fixture 一起編譯，不修改原始測試或替換斷言。
        fixture = run.root / "crates/thala-daemon/tests/m5_shadow.rs"
        source = fixture.read_text() + "\n" + source
    if support:
        source += "\n" + support
    if support or name == "shadow":
        probe = run.work / probe.name
        probe.write_text(source)
    crates = set(
        re.findall(
            r"\b(thala_\w+|serde_json|serde|rusqlite|libc|memchr|sha2|tempfile|rustix)::",
            source,
        )
    )
    packages = sorted(c.replace("_", "-") for c in crates if c.startswith("thala_"))
    args = [
        "cargo",
        "build",
        "--release",
        "--locked",
        "--lib",
        "--message-format=json-render-diagnostics",
    ]
    for package in packages:
        args.extend(("-p", package))
    if name in {"gate_streams", "gate_findings", "probe_child", "installer_files"}:
        args.extend(("-p", "thala-daemon"))
    if name in {"raw_usage", "snapshot_encoding", "snapshot_filters", "snapshot_scan"}:
        args.extend(("-p", "thala-store"))
    if "rustix" in crates:
        # 沿用 repo 已鎖定的 rustix，安全讀取執行緒 CPU 時鐘。
        args.extend(("-p", "thala-daemon", "--features", "rustix/time"))
    if name in {
        "authorizer",
        "egress_cache",
        "transactions",
        "dispatch",
        "dispatch_inputs",
        "harvest_ledger",
    }:
        args.extend(("--features", "test-support"))
    if name == "fixture_threads":
        # 只建置 thala-store 時，直接啟用本身的 feature，避免選到同名開發依賴。
        args.extend(("--features", "fixtures"))
    if name == "fixture_triggers":
        args.extend(("--features", "thala-store/fixtures"))
    if name == "shadow_commit":
        args.extend(("--features", "rusqlite/trace"))
    if name == "authorizer":
        # 基準版需要同樣的 rusqlite 授權回呼介面，僅這項測試啟用。
        args.extend(("--features", "rusqlite/hooks"))
    if "thala_daemon" in crates and name not in {
        "monitor",
        "installer_locks",
        "closures",
        "wait",
        "process_start",
    }:
        args.extend(("--features", "thala-daemon/test-support"))
    if name == "shadow":
        args = [
            "cargo",
            "build",
            "--release",
            "--locked",
            "-p",
            "thala-daemon",
            "--test",
            "m5_shadow",
            "--message-format=json-render-diagnostics",
        ]
    build = run.run(*args) if crates else None
    deps = run.target / "release" / "deps"
    binary = run.work / name
    # 沿用各版本自己的 release 設定。沒有 LTO 的依賴不一定有 LLVM bitcode。
    profile = (
        tomllib.loads((run.root / "Cargo.toml").read_text())
        .get("profile", {})
        .get("release", {})
    )
    flags = ["-Copt-level=" + str(profile.get("opt-level", 3))]
    if "codegen-units" in profile:
        flags.append("-Ccodegen-units=" + str(profile["codegen-units"]))
    if lto := profile.get("lto"):
        flags.append("-Clto=" + ("fat" if lto is True else lto))
    rust = [
        "rustc",
        "--edition=2021",
        *flags,
        "-C",
        "strip=none" if symbols else "strip=symbols",
        "-L",
        f"dependency={deps}",
        "-o",
        binary,
    ]
    libraries = artifacts(build) if build else []
    for crate in sorted(crates):
        files = {
            f
            for item in libraries
            if item["target"]["name"] == crate
            for f in item["filenames"]
            if f.endswith(".rlib")
        }
        check(len(files) == 1, f"缺少或無法區分 {crate} 的候選版函式庫")
        rust.extend(("--extern", f"{crate}={files.pop()}"))
    env = (
        {"CARGO_BIN_EXE_thala": str(executable(build, "thala"))}
        if name == "shadow"
        else {}
    )
    run.run(*rust, probe, env=env)
    return binary


def probe_case(run: Run, name: str, *inputs: str) -> dict:
    binary = compile_probe(run, name)
    data = run.run(binary, cwd=run.work)
    with data.stdout.open("rb") as stream:
        lines = sum(1 for _ in stream)
    samples = []
    for config in inputs:
        args = config.split()
        sample = run.run(binary, *args, cwd=run.work)
        fields = sample.text().split()
        if name == "skill_lookup":
            per_op = int(fields[0])
        else:
            check(
                fields[:3]
                == ([args[1], args[0], args[2]] if name == "ship_paths" else args),
                "量測輸入不同",
            )
            per_op = int(fields[3]) / int(args[2])
        samples.append(dict(inputs=args, ns_per_op=per_op, **sample.metrics()))
    (run.out / "samples.json").write_text(json.dumps(samples, indent=2) + "\n")
    return {
        **data.metrics(),
        "lines": lines,
        "sha256": digest(data.stdout),
        "samples": len(samples),
    }
