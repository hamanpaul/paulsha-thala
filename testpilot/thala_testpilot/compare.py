"""以指定的本機 Git 版本重建基準，用相同輸入與相同量測程式做成對驗證。"""

from __future__ import annotations

import atexit
import json
import os
import re
import shutil
import tempfile
import time
from contextlib import ExitStack
from pathlib import Path

from .build import digest
from .inventory import compare_inventory
from .measure import egress, measure, snapshot
from .process import Run, check
from .release import compare_symbols, inspect_bins

BASE = "c3e5bb0b1bef2f79de677d3847c54babdca30ef8"


# TestPilot 在同一程序內逐案執行。只重用不可變的量測原始碼，保留每個
# 案例的暫存 HOME、資料庫和輸出。完整測試會寫入 checkout，必須獨立複製。
_sources: dict[tuple[Path, str, str], Path] = {}
_lifetime = ExitStack()
atexit.register(_lifetime.close)
EXAMPLE = Path("crates/thala-daemon/examples/measure.rs")


def checkout(run: Run, repo: Path, revision: str) -> None:
    run.run("git", "clone", "--shared", "--quiet", "--no-checkout", run.root, repo)
    run.run("git", "checkout", "--quiet", "--detach", revision, cwd=repo)


def baseline(
    run: Run, *, isolated: bool = False, example: bool = False
) -> tuple[Run, str]:
    revision = os.environ.get("THALA_TESTPILOT_BASE", BASE)
    check(
        re.fullmatch(r"[0-9a-f]{40}", revision) is not None,
        "基準版本需要完整的 commit SHA",
    )
    check(
        run.run("git", "rev-parse", "--verify", revision + "^{commit}").text().strip()
        == revision,
        "請先取得基準 commit",
    )
    sha = digest(run.root / EXAMPLE) if example else ""
    key = (run.root, revision, sha)
    repo = None if isolated else _sources.get(key)
    if repo is None:
        place = (
            run.work
            if isolated
            else Path(
                _lifetime.enter_context(
                    tempfile.TemporaryDirectory(prefix="thala-tp-base-", dir="/tmp")
                )
            )
        )
        repo = place / "baseline"
        checkout(run, repo, revision)
        if example:
            # 舊版本尚無量測範例。只在暫存目錄補入同一份程式碼。
            path = repo / EXAMPLE
            path.parent.mkdir(exist_ok=True)
            shutil.copyfile(run.root / EXAMPLE, path)
        if not isolated:
            _sources[key] = repo
    else:
        check(
            run.run("git", "rev-parse", "HEAD", cwd=repo).text().strip() == revision,
            "暫存的基準版本不同",
        )
        run.run(
            "git",
            "diff",
            "--quiet",
            "HEAD",
            "--",
            ".",
            *([":(exclude)" + str(EXAMPLE)] if example else []),
            cwd=repo,
        )
    if example:
        check(digest(repo / EXAMPLE) == sha, "基準版和候選版使用的量測工具不同")
    before = Run(
        repo, run.work / "original", run.out / "baseline", run.end - time.monotonic()
    )
    before.target = run.target / "testpilot-base" / revision
    before.env["CARGO_TARGET_DIR"] = str(before.target)
    if isolated:
        # 舊版 installer 測試會從 checkout 的 target/debug 取剛建置的執行檔。
        # 只在新複製的基準版建立連結，兩個版本的產物仍各自隔離。
        before.target.mkdir(parents=True, exist_ok=True)
        (repo / "target").symlink_to(before.target, target_is_directory=True)
    return before, revision


def compare(run: Run, kind: str, *args: str) -> dict:
    use_example = kind in {"measure", "egress"}
    before, revision = baseline(run, isolated=kind == "inventory", example=use_example)
    meta = {"baseline": revision}
    if kind == "symbols":
        return {**meta, **compare_symbols(run, before, *args)}
    if kind == "inventory":
        return {**meta, **compare_inventory(run, before)}
    if use_example:
        meta["example_sha256"] = digest(before.root / EXAMPLE)
    tools = {
        "measure": measure,
        "egress": egress,
        "release": inspect_bins,
        "snapshot": snapshot,
    }
    check(kind in tools, "未知的成對量測")
    action = tools[kind]
    old = action(before, *args)
    new = action(run, *args)
    return paired(run, meta, old, new)


def paired(run: Run, meta: dict, old: dict, new: dict) -> dict:
    (run.out / "pair.json").write_text(
        json.dumps({**meta, "before": old, "after": new}, indent=2, ensure_ascii=False)
        + "\n"
    )
    varying = {"stdout", "stderr", "user_s", "system_s"}
    result = {**meta}
    for field, symbol in {
        "elapsed_ns": "time",
        "peak_rss_kib": "rss",
        "total_bytes": "size",
        "text_bytes": "text",
        "tick_ms": "tick",
    }.items():
        if field not in old:
            continue
        check(
            field in new and new[field] > 0 and old[field] > 0, f"{field} 缺少有效量測"
        )
        result[symbol + "_ratio"] = old[field] / new[field]
        varying.add(field)
    check(old.keys() == new.keys(), "前後回報的量測項目不同")
    checked = sorted(old.keys() - varying)
    check(bool(checked), "沒有可比對的輸出")
    for key in checked:
        check(
            type(old[key]) is type(new[key]) and old[key] == new[key],
            f"{key} 與基準不符，請查閱 pair.json",
        )
    return {**result, **new, "equal_fields": len(checked)}
