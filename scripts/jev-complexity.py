#!/usr/bin/env python3
"""工作包複雜度評分（owner 10-09：不等 reviewer 退回，直接用 JEV 評分決定是否加 astra 對抗審查）。

jev-complexity.py --spec <spec.md> --id <pkg> --title <title> --brief-file <file>

- 以 TypeSafe System One（Jev）做一個 Score（複雜度五級）＋三個 Noul（M1 回歸風險／規格缺口風險／跨 crate）。
- 判定：score ≥ ADVERSARIAL_SCORE 或任一 Noul ≥ ADVERSARIAL_NOUL → adversarial=true。
- 輸出一行 `JEV_RESULT={json}`；任何失敗以非零 exit 結束（呼叫端視為複雜，fail-closed）。
- API key 只從環境 TYPESAFE_API_KEY 讀；若環境沒有，退回讀 ~/.agents/core/runtime/cortex-manager.env 的同名變數。永不印出 key。
"""
from __future__ import annotations

import argparse
import json
import os
import re
import sys
import time
import urllib.error
import urllib.request
from pathlib import Path

ENDPOINT = "https://api.typesafe.ai/v1/systemone"
MODEL = "jev-latest"
ADVERSARIAL_SCORE = 2.5
ADVERSARIAL_NOUL = 0.6
LEVELS = [
    "機械性：單一 crate、只新增檔案或追加測試，不碰既有語意，無跨模組依賴",
    "普通：單一 crate 內的 additive 型別／欄位／純函式；M1 既有構造點只需機械補欄位",
    "中等：跨兩個 crate 協調，或改既有函式簽名；需要調整 M1 測試的 seed 但不改期望",
    "複雜：改動核心推導、不變式或持久化語意（derive_next_step、lineage、merge queue、migration 重建），多個 M1 呼叫點需要語意修補",
    "高風險：規格本身可能矛盾或留白（資料來源不明）、涉及 fake-green 防線（C2／C4／#1302）、同時跨三個以上 crate，很可能需要編排者裁決",
]
CONTEXT = (
    "paulsha-thala：Rust＋SQLite 的 AI agent 工作編排核心，取代 paulsha-cortex。M1 已完成（thala-domain 零 I/O domain＋七段 "
    "derive_next_step、thala-store rusqlite 直寫、thala-testkit SimGit／builders／proptest，369 測試）。M2 新增 thala-git（system git CLI）、"
    "migration 0002／0003、candidate surface、gate 權威、evidence applicability、worktree schema。工作包在各自 worktree 由 Codex 實作、"
    "Sonnet 審查；既有 M1 測試的期望值不得修改。"
)


def load_key() -> str:
    key = os.environ.get("TYPESAFE_API_KEY", "")
    if key:
        return key
    env_file = Path.home() / ".agents/core/runtime/cortex-manager.env"
    if env_file.exists():
        for line in env_file.read_text(encoding="utf-8").splitlines():
            if line.startswith("TYPESAFE_API_KEY="):
                value = line.split("=", 1)[1].strip()
                if len(value) >= 2 and value[0] == value[-1] and value[0] in "\"'":
                    value = value[1:-1]
                return value
    return ""


def spec_row(spec: Path, pkg_id: str) -> str:
    if not spec.exists():
        return ""
    pattern = re.compile(r"^\|\s*WP\d+\s*\|\s*`" + re.escape(pkg_id) + r"`")
    for line in spec.read_text(encoding="utf-8").splitlines():
        if pattern.match(line):
            return line[:4000]
    return ""


def post(payload: dict, key: str) -> dict:
    data = json.dumps(payload, ensure_ascii=False).encode("utf-8")
    headers = {"Authorization": f"Bearer {key}", "Content-Type": "application/json"}
    for attempt in range(1, 4):
        request = urllib.request.Request(ENDPOINT, data=data, headers=headers, method="POST")
        try:
            with urllib.request.urlopen(request, timeout=40) as response:
                return json.loads(response.read().decode("utf-8"))
        except urllib.error.HTTPError as error:
            if error.code in (429, 529) and attempt < 3:
                time.sleep(min(2.0 ** attempt, 10.0))
                continue
            body = error.read().decode("utf-8", "replace")[:300]
            raise SystemExit(f"JEV HTTP {error.code}: {body}")
    raise SystemExit("JEV retries exhausted")


def main() -> int:
    parser = argparse.ArgumentParser()
    parser.add_argument("--spec", required=True)
    parser.add_argument("--id", required=True)
    parser.add_argument("--title", required=True)
    parser.add_argument("--brief-file", required=True)
    args = parser.parse_args()

    key = load_key()
    if not key:
        print("JEV_ERROR=缺 TYPESAFE_API_KEY", file=sys.stderr)
        return 2
    brief = Path(args.brief_file).read_text(encoding="utf-8")[:6000]
    state = {
        "project_context": CONTEXT,
        "work_package": {"id": args.id, "title": args.title, "brief": brief},
        "spec_work_package_row": spec_row(Path(args.spec), args.id),
    }
    questions = {
        "complexity": {
            "type": "score",
            "instructions": "依 `work_package.brief` 與 `spec_work_package_row`，評估這個工作包的實作複雜度與出錯風險。只看它要改動的語意範圍、跨 crate 程度、與 M1 既有程式的糾纏程度，以及規格是否可能留白或矛盾。",
            "criteria": LEVELS,
        },
        "m1_regression_risk": {
            "type": "noul",
            "instructions": "這個工作包是否很可能改變 M1 既有行為、需要修補多個 M1 呼叫點，或讓 M1 既有測試需要調整？",
            "criteria": {"true": "會動到既有推導、不變式、持久化語意或多個 M1 構造點", "false": "只新增檔案或 additive 欄位，M1 行為不變"},
        },
        "spec_gap_risk": {
            "type": "noul",
            "instructions": "規格對這個工作包的要求是否可能有矛盾、留白，或要求 store／domain 計算它拿不到的資料（例如沒有 git 卻要重新計算 diff）？",
            "criteria": {"true": "要求之間可能互斥，或資料來源未定義", "false": "要求明確且自洽，輸入來源清楚"},
        },
        "cross_crate": {
            "type": "noul",
            "instructions": "完成這個工作包是否需要同時修改兩個以上的 crate（thala-domain／thala-store／thala-testkit／thala-git）並讓它們彼此一致？",
            "criteria": {"true": "必須跨 crate 協調簽名或資料形狀", "false": "可在單一 crate 內完成"},
        },
    }
    body = post({"model": MODEL, "state": state, "questions": questions}, key)
    answers = body.get("answers") or {}
    score_answer = answers.get("complexity") or {}
    score = float(score_answer.get("score", 0.0))
    nouls = {k: round(float((answers.get(k) or {}).get("noul", 0.0)), 3) for k in ("m1_regression_risk", "spec_gap_risk", "cross_crate")}
    adversarial = score >= ADVERSARIAL_SCORE or any(v >= ADVERSARIAL_NOUL for v in nouls.values())
    result = {
        "package": args.id,
        "level": round(score, 2),
        "probabilities": score_answer.get("probabilities"),
        "confidence": score_answer.get("confidence"),
        "nouls": nouls,
        "adversarial": adversarial,
        "thresholds": {"score": ADVERSARIAL_SCORE, "noul": ADVERSARIAL_NOUL},
        "model": body.get("model"),
        "usage": body.get("usage"),
    }
    print("JEV_RESULT=" + json.dumps(result, ensure_ascii=False))
    return 0


if __name__ == "__main__":
    sys.exit(main())
