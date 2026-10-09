#!/usr/bin/env bash
# 啟動 Codex 唯讀對抗審查背景任務：codex-review.sh <worktree> <prompt-file>
# 輸出一行 JOB=<jobId>。模型／effort 由 CODEX_MODEL／CODEX_EFFORT 覆寫（預設 gpt-6-astra／high）。
# 與 codex-launch.sh 的差異：不帶 --write（審查者不得修改任何檔案），一律 --fresh。
# owner 10-09 裁決：複雜或反覆卡關的工作包加 astra 對抗 review，每個問題最多 8 輪。
set -euo pipefail
WT="$1"; PF="$2"
MODEL="${CODEX_MODEL:-gpt-6-astra}"; EFFORT="${CODEX_EFFORT:-high}"
C="$HOME/.claude/plugins/cache/openai-codex/codex/1.0.5/scripts/codex-companion.mjs"
OUT=$(node "$C" task --background --json --cwd "$WT" --model "$MODEL" --effort "$EFFORT" --fresh --prompt-file "$PF")
echo "$OUT" | python3 -c 'import sys,json; d=json.load(sys.stdin); print("JOB="+d["jobId"])'
