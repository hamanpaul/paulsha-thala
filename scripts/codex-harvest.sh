#!/usr/bin/env bash
# 回收 Codex 任務結果：codex-harvest.sh <worktree> <jobId> <pkg>
# 印出 Codex 回覆、清掉 prompt 檔、把未提交變更收成一個 commit，再印 git log／status。
# git log 的基底分支由 THALA_FEATURE 指定（例：feature/m2-core），未設則為 feature/m1-core。
set -uo pipefail
WT="$1"; JOB="$2"; PKG="${3:-pkg}"
BASE="${THALA_FEATURE:-feature/m1-core}"
C="$HOME/.claude/plugins/cache/openai-codex/codex/1.0.5/scripts/codex-companion.mjs"
echo "=== RESULT ==="; node "$C" result "$JOB" --cwd "$WT" 2>&1
cd "$WT" || exit 2
rm -f .codex-prompt-*.md
if [ -n "$(git status --short)" ]; then git add -A && git commit -q -m "feat($PKG): codex 產出（Codex sandbox 不可寫 .git，由回收腳本提交）"; fi
echo "=== LOG ==="; git log --oneline "$BASE..HEAD"
echo "=== STATUS ==="; git status --short
