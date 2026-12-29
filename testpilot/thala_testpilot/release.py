"""驗證正式執行檔、CLI、ELF 區段與傳輸包。"""

from __future__ import annotations

import hashlib
import json
import platform
import re
import shlex
import tarfile
from pathlib import Path

from .build import BINS, artifacts, digest, release
from .process import Run, check


def validate_manifest(manifest: dict, sha: str) -> None:
    check(
        manifest.pop("binary_sha256") == sha and manifest.pop("release") == sha[:16],
        "Core 摘要不符",
    )
    check(
        re.fullmatch("[0-9a-f]{64}", manifest.pop("source_tree")) is not None,
        "Core 來源無效",
    )


def binary_sizes(run: Run, binaries: dict) -> dict:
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
    return info


def size_totals(info: dict) -> dict:
    return {
        "count": len(info),
        "total_bytes": sum(v["size"] for v in info.values()),
        "text_bytes": sum(v["sections"][".text"] for v in info.values()),
    }


def test_binaries(run: Run) -> dict:
    # Cargo 同時回報單元測試入口和整合測試使用的二進位檔。只取後者。
    build = run.run(
        "cargo",
        "test",
        "--locked",
        "--workspace",
        "--features",
        "thala-daemon/test-support",
        "--no-run",
        "--message-format=json-render-diagnostics",
    )
    executables = {}
    for item in artifacts(build):
        name = item["target"]["name"]
        if (
            name in BINS
            and item["target"]["kind"] == ["bin"]
            and item["executable"]
            and not item["profile"]["test"]
        ):
            path = Path(item["executable"])
            check(executables.setdefault(name, path) == path, "同名測試執行檔不只一份")
    check(
        set(executables) == set(BINS),
        "測試建置缺少 " + ", ".join(sorted(set(BINS) - set(executables))),
    )
    return size_totals(binary_sizes(run, executables))


def inspect_bins(run: Run, arch: str, *, binaries=None) -> dict:
    target = None if arch == "native" else arch
    if binaries is None:
        binaries = release(run, *BINS, target=target)
    tree = run.run("git", "rev-parse", "HEAD^{tree}").text().strip()
    runner = []
    if target:
        key = "CARGO_TARGET_" + target.replace("-", "_").upper() + "_RUNNER"
        runner = shlex.split(run.env.get(key, ""))
    info = binary_sizes(run, binaries)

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
    validate_manifest(manifest, sha)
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
        **size_totals(info),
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


def symbol_build(run: Run, *bins: str, target: str | None = None) -> dict[str, Path]:
    # 用另一份 target 保留 Rust 函式名稱。不可將這份額外建置當成正式檔案大小。
    return release(
        run,
        *bins,
        target=target,
        env={
            "CARGO_TARGET_DIR": str(run.target / "testpilot-symbols"),
            "CARGO_PROFILE_RELEASE_STRIP": "none",
            "RUSTFLAGS": "-Csymbol-mangling-version=v0",
        },
    )


def generic_symbols(symbols: dict[str, int]) -> list[list]:
    groups = {}
    for symbol, size in symbols.items():
        prefix, separator, _ = symbol.partition("::<")
        if separator:
            group = groups.setdefault(prefix, [0, 0, prefix])
            group[0] += size
            group[1] += 1
    return sorted(
        (row for row in groups.values() if row[1] > 1),
        key=lambda row: (-row[0], row[2]),
    )


def symbol_sizes(run: Run, *, target: str | None = None, sizes=None) -> dict:
    from collections import Counter, defaultdict

    binaries = symbol_build(run, *BINS, target=target)
    shared = defaultdict(dict)
    results = {}
    pattern = re.compile(r"serde_json::read::(StrRead|SliceRead|IoRead)")
    for name, path in binaries.items():
        listing = run.run(
            "nm", "-S", "-C", "-t", "d", "--size-sort", "--reverse-sort", path
        )
        seen = set()
        sums = Counter()
        named = Counter()
        if sizes is not None:
            sizes[name] = named
        split = defaultdict(dict)
        with listing.stdout.open(errors="replace") as stream:
            for line in stream:
                fields = line.rstrip().split(maxsplit=3)
                if len(fields) != 4:
                    continue
                addr, length, kind, symbol = fields
                if (
                    kind.lower() not in ("t", "r")
                    or not addr.isdecimal()
                    or addr in seen
                ):
                    continue
                seen.add(addr)
                size = int(length)
                sums["all"] += size
                shared[symbol][name] = size
                # 同名但位址不同的本機符號都佔空間。別名已由 seen 排除。
                named[symbol] += size
                readers = set(pattern.findall(symbol))
                for key in readers:
                    sums[key] += size
                if len(readers) == 1:
                    split[pattern.sub("Reader", symbol)][readers.pop()] = size
                for key in ("serde_json::value", "serde_json::ser", "rusqlite::"):
                    if key in symbol:
                        sums[key] += size
        check(seen and sums["all"] > 0, "找不到 ELF 程式或唯讀資料符號")
        pairs = sorted(
            (
                (min(item["StrRead"], item["SliceRead"]), symbol)
                for symbol, item in split.items()
                if "StrRead" in item and "SliceRead" in item
            ),
            reverse=True,
        )
        with (run.out / (name + ".pairs")).open("w") as file:
            for size, symbol in pairs:
                print(size, symbol, file=file)
        results[name] = {
            "symbols": len(seen),
            "generic_symbols": generic_symbols(named),
            "bytes": sums,
            "pairs": len(pairs),
            "pair_bytes": sum(size for size, _ in pairs),
        }
    counts = Counter()
    for files in shared.values():
        counts[",".join(sorted(files))] += min(files.values())
    (run.out / "symbols.json").write_text(
        json.dumps({"binaries": results, "groups": counts}, indent=2) + "\n"
    )
    return {
        "files": len(binaries),
        "unique_symbols": len(shared),
        "pair_bytes": sum(item["pair_bytes"] for item in results.values()),
    }


def symbol_changes(before: dict, after: dict) -> dict:
    check(bool(before) and before.keys() == after.keys(), "兩版 ELF 執行檔集合不同")
    changes = {}
    for name, a in before.items():
        b = after[name]
        keys = a.keys() | b.keys()
        changes[name] = sorted(
            ([delta, key] for key in keys if (delta := b.get(key, 0) - a.get(key, 0))),
            key=lambda row: (-abs(row[0]), row[1]),
        )
        check(
            sum(delta for delta, _ in changes[name])
            == sum(b.values()) - sum(a.values()),
            "符號差異總數不符",
        )
    return changes


def compare_symbols(run: Run, before: Run, arch: str) -> dict:
    check(arch in {"native", "x86_64-unknown-linux-gnu"}, "不支援的符號比較平台")
    target = None if arch == "native" else arch
    a, b = {}, {}
    symbol_sizes(before, target=target, sizes=a)
    symbol_sizes(run, target=target, sizes=b)
    changes = symbol_changes(a, b)
    (run.out / "changes.json").write_text(
        json.dumps(changes, ensure_ascii=False) + "\n"
    )
    return {
        "files": len(changes),
        "arch": arch,
        "delta_bytes": {
            n: sum(size for size, _ in items) for n, items in changes.items()
        },
    }
