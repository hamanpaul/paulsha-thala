#!/usr/bin/env bash
# 輪詢 Codex 任務：codex-poll.sh <worktree> <jobId> [maxSeconds=540]
# 終態（completed／failed／cancelled）印 STATUS=<state> 並 exit 0；超過 maxSeconds 仍在跑則印 STATUS=running 並 exit 3。
set -uo pipefail
WT="$1"; JOB="$2"; MAX="${3:-540}"
C="$HOME/.claude/plugins/cache/openai-codex/codex/1.0.5/scripts/codex-companion.mjs"
t=0
while :; do
  ST=$(node "$C" status "$JOB" --cwd "$WT" --json 2>/dev/null | python3 -c 'import sys,json; print(json.load(sys.stdin)["job"]["status"])' 2>/dev/null || echo unknown)
  case "$ST" in completed|failed|cancelled) echo "STATUS=$ST"; exit 0;; esac
  if [ "$t" -ge "$MAX" ]; then echo "STATUS=running ELAPSED=${t}s LAST=$ST"; exit 3; fi
  sleep 30; t=$((t+30))
done
