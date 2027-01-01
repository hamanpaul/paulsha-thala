#!/usr/bin/env python3
"""重跑 intent.py 的離線驗證。案例是公開 repo 的 PR 編號，內容執行時才取得。

intent-eval.py --key-file FILE [--split dev|test]   會把公開的 issue 與 PR 送到判斷服務。
"""
import argparse
import concurrent.futures
import importlib.util
import json
from pathlib import Path
import subprocess
import sys

HERE = Path(__file__).resolve().parent
SPEC = importlib.util.spec_from_file_location("intent", HERE / "direct/intent.py")
intent = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(intent)
memory = {}


def gh(*argv):
    if argv not in memory:
        memory[argv] = subprocess.run(["gh", *argv], check=True, capture_output=True, text=True).stdout
    return memory[argv]


def state(kind, repo, number, issue):
    pr = json.loads(gh("pr", "view", str(number), "-R", repo, "--json", "title,body"))
    files = intent.files_of(gh("pr", "diff", str(number), "-R", repo))
    if kind == "hollow":
        files = [row for row in files if intent.AUXILIARY.search(row[0])]
    source = json.loads(gh("issue", "view", str(issue), "-R", repo, "--json", "title,body"))
    return intent.payload(source, pr["title"], pr["body"], files)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--key-file", required=True)
    parser.add_argument("--split", choices=("dev", "test"))
    args = parser.parse_args()
    cases = [line.split() for line in (HERE / "intent-cases.txt").read_text().splitlines() if line and line[0] != "#"]
    cases = [case for case in cases if args.split in (None, case[0])]
    key = intent.read_key(args.key_file)
    states = [state(kind, repo, int(number), int(issue)) for _, kind, repo, number, issue in cases]
    with concurrent.futures.ThreadPoolExecutor(4) as pool:
        scores = list(pool.map(lambda value: intent.ask(value, key), states))
    passed, wrong = {}, []
    for case, score in zip(cases, scores):
        kind, matched = case[1], intent.verdict(score) == "match"
        passed.setdefault(kind, []).append(matched)
        if matched and kind != "match":
            wrong.append((case, score))
    for kind, rows in sorted(passed.items()):
        print(f"{kind}：{len(rows)} 件，判為相符 {sum(rows)} 件")
    for case, score in wrong:
        print("誤放行", *case, score)
    rows = passed.get("match", [])
    good = not wrong and sum(rows) * 2 >= len(rows)
    print("符合標準" if good else "未達標準：誤放行須為 0，相符至少一半通過")
    return 0 if good else 1


if __name__ == "__main__":
    sys.exit(main())
