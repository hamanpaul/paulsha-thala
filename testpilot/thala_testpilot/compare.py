"""以指定的本機 Git 版本重建基準，用相同輸入與相同量測程式做成對驗證。"""

from __future__ import annotations

import json
import os
import re
import shutil
import time
from pathlib import Path

from .build import digest
from .inventory import compare_inventory
from .measure import egress, measure, snapshot
from .process import Run, check
from .release import inspect_bins

BASE = "c3e5bb0b1bef2f79de677d3847c54babdca30ef8"


def baseline(run: Run) -> tuple[Run, str]:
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
    repo = run.work / "baseline"
    run.run("git", "clone", "--shared", "--quiet", "--no-checkout", run.root, repo)
    run.run("git", "checkout", "--quiet", "--detach", revision, cwd=repo)
    before = Run(
        repo, run.work / "original", run.out / "baseline", run.end - time.monotonic()
    )
    before.target = run.target / "testpilot-base" / revision
    before.env["CARGO_TARGET_DIR"] = str(before.target)
    return before, revision


def compare(run: Run, kind: str, *args: str) -> dict:
    before, revision = baseline(run)
    meta = {"baseline": revision}
    if kind == "inventory":
        return {**meta, **compare_inventory(run, before)}
    if kind in {"measure", "egress"}:
        # 基準版尚無此範例。僅在暫存 checkout 補入同一份量測程式。
        example = Path("crates/thala-daemon/examples/measure.rs")
        path = before.root / example
        path.parent.mkdir(exist_ok=True)
        shutil.copyfile(run.root / example, path)
        meta["example_sha256"] = digest(path)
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
