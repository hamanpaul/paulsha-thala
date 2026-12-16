#!/usr/bin/env bash
# 等某張 claim 需要主 agent 處理（下一步含「主 agent」、問題、事故或 owner），或結案，然後印出最後一次的狀態摘要。
# 用法：wait-claim.sh <claim> [最長等待分鐘，預設 300] [輪詢秒數，預設 30]
# THALA_STATUS 指定查狀態的命令（預設 `thala status`；容器部署可設為 `thala-ctl exec status`）。
# 請放在背景執行；送件後先確認 claim 已出現在 status 再開始等待。
set -uo pipefail
claim="${1:?用法：wait-claim.sh <claim> [分鐘] [秒]}"
max_min="${2:-300}"
interval="${3:-30}"
read -r -a status_cmd <<< "${THALA_STATUS:-thala status}"
deadline=$(( $(date +%s) + max_min * 60 ))
summary=""
while :; do
  summary=$("${status_cmd[@]}" 2>/dev/null | python3 -I -c '
import json, sys
text = sys.stdin.read()
start = text.find("{")
data = json.loads(text[start:]) if start >= 0 else {}
claim = sys.argv[1]
for entry in data.get("claims") or []:
    if entry.get("claim") != claim:
        continue
    actions = (entry.get("rendered") or {}).get("actions") or []
    needs = entry.get("closed") or any(
        word in action for action in actions for word in ("主 agent", "問題", "事故", "owner"))
    print(("ACT " if needs else "WAIT ") + json.dumps({"closed": entry.get("closed"), "actions": actions}, ensure_ascii=False))
    break
else:
    print("MISSING")
' "$claim")
  case "$summary" in
    ACT*) break ;;
    MISSING) summary="MISSING 找不到 claim（可能尚未出現或已不在清單）"; break ;;
  esac
  if (( $(date +%s) >= deadline )); then
    summary="TIMEOUT ${summary}"
    break
  fi
  sleep "$interval"
done
printf '%s %s %s\n' "$(date '+%F %T')" "$claim" "$summary"
