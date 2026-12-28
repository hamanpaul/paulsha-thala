"""驗證正式執行檔、CLI、ELF 區段與傳輸包。"""

from __future__ import annotations

import hashlib
import json
import platform
import re
import shlex
import tarfile

from .build import BINS, digest, release
from .process import Run, check


def inspect_bins(run: Run, arch: str) -> dict:
    target = None if arch == "native" else arch
    binaries = release(run, *BINS, target=target)
    tree = run.run("git", "rev-parse", "HEAD^{tree}").text().strip()
    runner = []
    if target:
        key = "CARGO_TARGET_" + target.replace("-", "_").upper() + "_RUNNER"
        runner = shlex.split(run.env.get(key, ""))
    info = {}
    for name, path in binaries.items():
        sections = run.run("size", "-A", "-d", path)
        sizes = {
            m[1]: int(m[2])
            for m in re.finditer(r"^(\.\S+)\s+(\d+)", sections.text(), re.MULTILINE)
        }
        check(".text" in sizes and ".rodata" in sizes, f"{name} 缺少 ELF 區段")
        info[name] = {
            "size": path.stat().st_size,
            "sha256": digest(path),
            "sections": sizes,
        }
    (run.out / "binaries.json").write_text(json.dumps(info, indent=2) + "\n")

    def metadata(name: str, option: str) -> dict:
        result = run.run(*runner, binaries[name], option, cwd=run.work)
        check(result.stderr.stat().st_size == 0, f"{name} {option} 有非預期錯誤輸出")
        return json.loads(result.text())

    for name in (
        "thala",
        "thala-core",
        "thala-daemon",
        "thala-init",
        "thala-installer",
    ):
        data = metadata(name, "--build-info")
        check(
            data["source_tree"] == tree and data["build_flavor"] == "release",
            f"{name} 來源或建置模式不符",
        )
    manifest = metadata("thala-core", "--release-manifest")
    sha = info["thala-core"]["sha256"]
    check(
        manifest.pop("binary_sha256") == sha and manifest.pop("release") == sha[:16],
        "Core 摘要不符",
    )
    check(
        re.fullmatch("[0-9a-f]{64}", manifest.pop("source_tree")) is not None,
        "Core 來源無效",
    )
    calls = []

    def cli(tool: str, *args: str) -> str:
        result = run.run(
            *runner, binaries[tool], *args, cwd=run.work, require_success=False
        )
        calls.append(
            [
                tool,
                *args,
                result.exit_code,
                digest(result.stdout),
                digest(result.stderr),
            ]
        )
        return result.text()

    top = cli("thala", "--help").partition("Commands:")[2].partition("Options:")[0]
    commands = re.findall(r"^  ([a-z][\w-]+)\s+", top, re.MULTILINE)
    for command in commands:
        cli("thala", command, "--help")
    for tool in ("thala-installer", "thala"):
        cli(tool, "--not-an-option")
    cli("thala-installer", "--help")
    cli_bytes = json.dumps(calls, sort_keys=True).encode()
    (run.out / "cli.json").write_bytes(cli_bytes)
    return {
        "count": len(info),
        "total_bytes": sum(v["size"] for v in info.values()),
        "text_bytes": sum(v["sections"][".text"] for v in info.values()),
        "commands": len(commands),
        "cli_sha256": hashlib.sha256(cli_bytes).hexdigest(),
        **manifest,
    }


def bundle(run: Run, *args: str) -> dict:
    paths = release(run, *BINS)
    folder = paths["thala"].parent.parent
    archives = []
    for options in args:
        order, filters = options.split()
        check(sorted(order) == list("0123456"), "傳輸包的檔案順序有遺漏或重複")
        files = ["release/" + BINS[int(i)] for i in order]
        package = run.run(
            "tar",
            "--mtime=@0",
            "--numeric-owner",
            "--owner=0",
            "--group=0",
            "--mode=0755",
            "--format=ustar",
            "-cf",
            "-",
            *files,
            cwd=folder,
        )
        command = ["xz", "-c", "-T1"]
        if filters != "plain":
            command.append("--arm64" if platform.machine() == "aarch64" else "--x86")
        preset = "--lzma2=preset=9e"
        if filters not in ("plain", "default"):
            lp, lc, pb, depth = map(int, filters.split(","))
            preset += f",lp={lp},lc={lc},pb={pb},depth={depth}"
        packed = run.run(*command, preset, stdin=package.stdout)
        restored = run.run("xz", "-cd", stdin=packed.stdout)
        check(digest(restored.stdout) == digest(package.stdout), "解壓後的傳輸包不同")
        with tarfile.open(restored.stdout, mode="r:") as archive:
            check(archive.getnames() == files, "傳輸包的成員或順序不同")
            for item in archive.getmembers():
                check(
                    item.isfile() and item.mode == 0o755, "傳輸包的成員類型或模式不同"
                )
                with archive.extractfile(item) as content:
                    check(
                        hashlib.file_digest(content, "sha256").hexdigest()
                        == digest(folder / item.name),
                        f"{item.name} 與候選版不同",
                    )
        archives.append(
            {
                "options": options,
                "bytes": packed.stdout.stat().st_size,
                "sha256": digest(packed.stdout),
                **packed.metrics(),
            }
        )
        package.stdout.unlink()
        restored.stdout.unlink()
    (run.out / "archives.json").write_text(json.dumps(archives, indent=2) + "\n")
    return {
        "archives": len(archives),
        "smallest_bytes": min(v["bytes"] for v in archives),
        "total_bytes": sum(p.stat().st_size for p in paths.values()),
    }
