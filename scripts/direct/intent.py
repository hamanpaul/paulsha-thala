#!/usr/bin/env python3
"""核對 PR 是否做到 issue 原本的要求。stdin 是 JSON，stdout 是判斷結果。

結果有三種：match（相符）、mismatch（不符）、unsure（不確定）。逾時、格式不符與模型版本不同一律是 unsure。
match 只代表沒有看出問題，離線驗證未達標準，不能取代核准。
題目、門檻與驗證結果見 docs/intent-check.md。改題目、門檻、節錄方式或模型，都要重跑 scripts/intent-eval.py。
"""
import argparse
import hashlib
import http.client
import json
from pathlib import Path
import re
import sys
import time
import urllib.error
import urllib.parse
import urllib.request

ENDPOINT = "https://api.typesafe.ai/v1/systemone"
MODEL = "jev-1.14.0"
SAME_GOAL, IMPLEMENTED, MISSES_CORE = 0.80, 0.85, 0.50
QUESTIONS = {
    "same_goal": {
        "type": "noul",
        "instructions": "`pull_request` 要解決的問題，是否就是 `issue` 提出的那個問題？只看目標是否相同，不評論程式品質。",
        "criteria": {"true": "處理的是同一個問題或需求", "false": "處理的是另一個問題，或只有順帶提到 issue 的主題"},
    },
    "implemented": {
        "type": "noul",
        "instructions": "依 `pull_request.files` 與 `diff_excerpt`，issue 要求的主要行為是否真的有實作？PR 說明只是作者的說法，要以實際變更的檔案為準。檔案清單依實作、文件與測試、產生檔的順序排列，diff 只節錄前面的檔案。",
        "criteria": {"true": "檔案清單與 diff 含有達成主要要求的實作變更", "false": "只有文件、測試或變更紀錄，或變更的檔案與主要要求無關"},
    },
    "misses_core": {
        "type": "noul",
        "instructions": "issue 的核心要求中，是否有明顯沒有處理到、或做法與要求相反的部分？次要項目、明確寫在不做範圍的項目不算。",
        "criteria": {"true": "核心要求有明顯缺漏或方向相反", "false": "核心要求都有對應的變更"},
    },
}
SECRET = re.compile(
    r"gh[pousr]_[A-Za-z0-9]{20,}|github_pat_\w{20,}|sk-[A-Za-z0-9_-]{16,}|AKIA[0-9A-Z]{16}|AIza[\w-]{30,}|xox[a-z]-[\w-]{10,}"
    r"|eyJ[\w-]{20,}\.[\w.-]+|(?i:bearer|basic)\s+[\w.+/=-]{8,}|\b[0-9a-f]{32,}\b"
    r"|-----BEGIN[^-]+PRIVATE KEY-----[\s\S]*?(?:-----END[^-]+-----|\Z)"
    r"|(?i:api[_-]?key|token|secret|passw(?:or)?d|credential)\w{0,20}[\"']?\s{0,3}[:=]\s{0,3}[\"']?[^\s\"',;]{4,}"
)
# Linux、macOS 與 Windows 的使用者目錄，diff 與 JSON 中的反斜線可能重複。
HOME = re.compile(r"(?<![\w.~-])(?:/home|(?:/[A-Za-z]|[A-Za-z]:)?[\\/]+Users)[\\/]+[^\\/\s\"':;,]+")
CLOSES = r"(?i:close[sd]?|fix(?:e[sd])?|resolve[sd]?)"
GENERATED = re.compile(r"\.(html|lock|svg|png)$")
AUXILIARY = re.compile(r"(?i)^docs/|\.md$|changelog|(^|/)tests?/|_test\.|test_|\.ya?ml$|^openspec/|VERSION$")


def clean(text, limit):
    """遮蔽憑證與使用者目錄，並移除編號。留著編號就能直接對出答案，不必看內容。"""
    # 先切再處理，內容很長時不會拖慢。多留一段給被移除的部分。
    text = SECRET.sub("［已遮蔽］", (text or "")[:limit + 2000])
    text = re.sub(rf"(?m)^[ \t]*{CLOSES}[ \t]+\S*#?\d+.*$", "", text)
    text = re.sub(rf"{CLOSES}[ \t]+#\d+|https?://github\.com/\S+/(?:issues|pull)/\d+\S*|(?i:issue|pr)[ \t]*#?\d+|#\d{{1,5}}\b", "", text)
    text = re.sub(r"🤖 Generated.*|https://claude\.ai/\S+|agent（harness）.*", "", text)
    return re.sub(r"\n{3,}", "\n\n", HOME.sub("~", text)).strip()[:limit]


def files_of(diff):
    """回傳 (檔名, 新增行數, 刪除行數, 內容)。改名以新檔名為準。"""
    rows = []
    for part in re.split(r"(?m)^(?=diff --git )", diff):
        if not part.startswith("diff --git "):
            continue
        header, _, hunks = part.partition("\n@@")
        named = [re.search(pattern, header, re.M) for pattern in (r"^\+\+\+ b/(.+?)\t?$", r"^rename to (.+)$", r"^--- a/(.+?)\t?$")]
        # 沒有內容變更的檔案只有第一行，兩邊的檔名相同。
        named.append(re.match(r"diff --git a/(.+) b/\1$", header.splitlines()[0]))
        name = next((found[1] for found in named if found), "（無法辨識檔名）")
        lines = hunks.splitlines()[1:]
        rows.append((name, sum(line[:1] == "+" for line in lines), sum(line[:1] == "-" for line in lines), part))
    # 實作檔案排在前面，清單與節錄都先放它們。
    return sorted(rows, key=lambda row: (bool(GENERATED.search(row[0])), bool(AUXILIARY.search(row[0]))))


def payload(issue, title, body, files):
    """檔案清單與節錄都有上限，超過時註明還有多少檔案。"""
    listing = [f"{name} +{added} -{removed}" for name, added, removed, _ in files]
    if len(listing) > 40:
        listing[40:] = [f"另有 {len(listing) - 40} 個檔案未列出"]
    excerpt = ""
    for name, _, _, part in files:
        room = min(2500, 7000 - len(excerpt))
        if room < 200 or GENERATED.search(name):
            break
        excerpt += part[:room] + ("\n…（節錄）\n" if len(part) > room else "")
    return {
        "issue": {"title": clean(issue["title"], 300), "body": clean(issue["body"], 3500)},
        "pull_request": {
            "title": clean(title, 300), "description": clean(body, 2500),
            "files": clean("\n".join(listing), 4000), "diff_excerpt": clean(excerpt, 7000),
        },
    }


def verdict(scores):
    if scores["same_goal"] >= SAME_GOAL and scores["implemented"] >= IMPLEMENTED and scores["misses_core"] <= MISSES_CORE:
        return "match"
    return "mismatch" if scores["same_goal"] < 0.5 or scores["implemented"] < 0.5 else "unsure"


def read_key(path):
    text = Path(path).read_text(encoding="utf-8").strip()
    name, separator, value = text.partition("=")
    return (value if separator and name.isidentifier() else text).strip().strip("\"'")


class NoRedirect(urllib.request.HTTPRedirectHandler):
    """轉址會把金鑰一起送到新的位址，一律當成錯誤。"""

    def redirect_request(self, *_):
        return None


OPEN = urllib.request.build_opener(NoRedirect).open


def ask(state, key, endpoint=ENDPOINT, model=MODEL, timeout=30):
    """回傳三個機率。任何異常都以 ValueError 表示，訊息不含金鑰與送出的內容。"""
    data = json.dumps({"model": model, "state": state, "questions": QUESTIONS}, ensure_ascii=False).encode()
    for attempt in range(3):
        request = urllib.request.Request(endpoint, data=data, method="POST", headers={
            "Authorization": f"Bearer {key}", "Content-Type": "application/json", "User-Agent": "thala-intent",
        })
        try:
            with OPEN(request, timeout=timeout) as response:
                reply = json.loads(response.read(1 << 20))
            break
        except urllib.error.HTTPError as error:
            failure = f"HTTP {error.code}"
            if error.code not in (429, 500, 502, 503, 529):
                raise ValueError(failure) from None
        except (OSError, ValueError, http.client.HTTPException) as error:
            failure = type(error).__name__
        if attempt < 2:
            time.sleep(2 ** attempt)
    else:
        raise ValueError(failure)
    try:
        if reply["model"] != model:
            raise ValueError(f"模型是 {reply['model']}，門檻只對 {model} 驗證過")
        scores = {name: reply["answers"][name]["noul"] for name in QUESTIONS}
    except (KeyError, TypeError):
        raise ValueError("回覆格式不符") from None
    if any(isinstance(value, bool) or not isinstance(value, (int, float)) or not 0 <= value <= 1 for value in scores.values()):
        raise ValueError("回覆格式不符")
    return scores


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--key-file", required=True)
    parser.add_argument("--endpoint", default=ENDPOINT)
    parser.add_argument("--model", default=MODEL)
    parser.add_argument("--timeout", type=float, default=30)
    args = parser.parse_args()
    address = urllib.parse.urlsplit(args.endpoint)
    if address.scheme != "https" and address.hostname != "127.0.0.1":
        parser.error("endpoint 須為 https")
    value, key = json.load(sys.stdin), read_key(args.key_file)
    files, results = files_of(value["diff"]), []
    for issue in value["issues"]:
        state = payload(issue, value["title"], value["body"], files)
        row = {"issue": issue["number"], "sent": hashlib.sha256(json.dumps(state, ensure_ascii=False, sort_keys=True).encode()).hexdigest()}
        try:
            row["scores"] = ask(state, key, args.endpoint, args.model, args.timeout)
            row["verdict"] = verdict(row["scores"])
        except ValueError as error:
            row.update(verdict="unsure", error=str(error))
        results.append(row)
    # 每個要關閉的 issue 都相符才算相符。
    order = {"match": 0, "unsure": 1, "mismatch": 2}
    overall = max((row["verdict"] for row in results), key=order.get, default="unsure")
    json.dump({"model": args.model, "verdict": overall, "issues": results}, sys.stdout, ensure_ascii=False)


if __name__ == "__main__":
    main()
