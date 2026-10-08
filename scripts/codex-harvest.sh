#!/usr/bin/env bash
# 回收 Codex 任務結果：codex-harvest.sh <worktree> <jobId> <pkg>
# 印出 Codex 回覆、清掉 prompt 檔、把未提交變更收成一個 commit，再印 git log／status。
set -uo pipefail
WT="$1"; JOB="$2"; PKG="${3:-pkg}"
C="$HOME/.claude/plugins/cache/openai-codex/codex/1.0.5/scripts/codex-companion.mjs"
echo "=== RESULT ==="; node "$C" result "$JOB" --cwd "$WT" 2>&1
cd "$WT" || exit 2
rm -f .codex-prompt-*.md
if [ -n "$(git status --short)" ]; then git add -A && git commit -q -m "feat($PKG): codex 產出（Codex sandbox 不可寫 .git，由回收腳本提交）"; fi
echo "=== LOG ==="; git log --oneline feature/m1-core..HEAD
echo "=== STATUS ==="; git status --short
