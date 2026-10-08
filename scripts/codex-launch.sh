#!/usr/bin/env bash
# 啟動 Codex 背景任務：codex-launch.sh <worktree> <prompt-file> [fresh|resume]
# 輸出一行 JOB=<jobId>。模型／effort 由 CODEX_MODEL／CODEX_EFFORT 覆寫（預設 gpt-6-luna／xhigh）。
set -euo pipefail
WT="$1"; PF="$2"; MODE="${3:-fresh}"
MODEL="${CODEX_MODEL:-gpt-6-luna}"; EFFORT="${CODEX_EFFORT:-xhigh}"
C="$HOME/.claude/plugins/cache/openai-codex/codex/1.0.5/scripts/codex-companion.mjs"
case "$MODE" in resume) R=--resume-last;; *) R=--fresh;; esac
OUT=$(node "$C" task --background --json --cwd "$WT" --model "$MODEL" --effort "$EFFORT" --write $R --prompt-file "$PF")
echo "$OUT" | python3 -c 'import sys,json; d=json.load(sys.stdin); print("JOB="+d["jobId"])'
