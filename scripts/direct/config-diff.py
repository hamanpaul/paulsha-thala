#!/usr/bin/env python3
"""為 upgrade-runtime 比對兩版出貨預設與已安裝設定。只讀取 JSON。"""
import json
from pathlib import Path
import re
import sys


MISSING = object()
TABLES = {"harness_tables": "harness", "api_profiles": "profile", "judgment_providers": "provider_id"}
REPO_FIELDS = {"repo_id", "repo_dir", "repos", "target_branch", "forge"}


def load(path, expand=None):
    config = json.loads(path.read_text(encoding="utf-8"), object_hook=expand)
    if not isinstance(config, dict):
        raise ValueError
    return config


def by_name(rows, key):
    # 操作者可調整出貨表的順序，不能用陣列位置配對。
    if not isinstance(rows, list):
        raise ValueError
    result = {}
    for row in rows:
        name = row[key]
        if not isinstance(name, str) or name in result:
            raise ValueError
        result[name] = row
    return result


def display(name, value):
    # 字串、命令與集合都可能帶有帳號或憑證位置。只顯示安全的純量。
    if value is MISSING:
        return "未設定"
    if value is None or isinstance(value, bool) or value in ([], {}):
        return json.dumps(value)
    if isinstance(value, (int, float)) and not re.search(
        r"uid|gid|user|account|token|key|secret|password|credential", name, re.I
    ):
        return str(value)
    if isinstance(value, list):
        return f"（清單 {len(value)} 項，內容隱藏）"
    return "（已隱藏）"


def changes(name, old, new, current):
    added = old is MISSING and current is MISSING
    if name in TABLES and not (added and new == []):
        old, new, current = (
            by_name(rows, TABLES[name]) if rows is not MISSING else MISSING
            for rows in (old, new, current)
        )
    if isinstance(new, dict) and (new or not added) and all(
        v is MISSING or isinstance(v, dict) for v in (old, current)
    ):
        old = {} if old is MISSING else old
        current = {} if current is MISSING else current
        for key in sorted(new):
            if not name and key in REPO_FIELDS:
                continue
            if not re.fullmatch(r"[a-zA-Z0-9_.-]+", key):
                raise ValueError
            if name in TABLES and key in old and key not in current:
                continue  # 已移除的整張表不提示更新。
            field = f"{name}.{key}" if name else key
            yield from changes(field, old.get(key, MISSING), new[key], current.get(key, MISSING))
        return
    if added:
        kind = "新增"
    elif (type(current) is type(old) and current == old
          and (type(old) is not type(new) or old != new)):
        kind = "預設值變更"
    else:
        return
    yield f"設定{kind} {name} {display(name, old)} → {display(name, new)}"


def main(config, run_dir, runtimes, previous, runtime):
    installed = load(Path(config))
    root = Path(runtimes)
    before, after = (root / build / "thala" for build in (previous, runtime))
    copilot = by_name(installed.get("harness_tables", []), "harness").get("copilot", {})
    filename = "daemon.direct.copilot.json" if copilot.get("dispatch_enabled") else "daemon.direct.default.json"
    # 早期 runtime 只有容器預設，兩邊必須用同一種設定，避免誤報同 UID 專用欄位。
    if not (before / filename).exists():
        filename = "daemon.default.json"
    paths = {
        "/__data__/": Path(installed["paths"]["state_dir"]).parent,
        "/__run__/": Path(run_dir),
        "/__program__/": Path(installed["paths"].get("program_root", root / "current/thala")).parent,
    }

    def expand(fields):
        # 只替換出貨資料中的路徑前綴，不改動操作者的設定。
        for key, value in fields.items():
            if isinstance(value, str):
                fields[key] = re.sub(r"/__(?:data|run|program)__/", lambda m: str(paths[m[0]]) + "/", value)
        return fields

    old, new = (load(directory / filename, expand) for directory in (before, after))
    lines = list(changes("", old, new, installed))
    if lines:
        print("\n".join(lines))


if __name__ == "__main__":
    main(*sys.argv[1:])
