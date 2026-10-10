#!/usr/bin/env bash
# 工作包 worktree 管理（計畫 §17F：建立有登記、合併後即刪，不留孤兒）
# 用法：
#   scripts/wt.sh add <pkg> [base-branch]   建立 ../paulsha-thala-worktrees/<pkg>，分支 wt/<milestone>/<pkg>
#   scripts/wt.sh merge <pkg>               在 feature 分支上 merge --no-ff wt/<milestone>/<pkg>，成功後刪 worktree 與分支
#   scripts/wt.sh drop <pkg>                放棄：刪 worktree 與分支
#   scripts/wt.sh list                      列出 worktree 與殘留分支
# feature 分支由環境變數 THALA_FEATURE 指定（例：feature/m2-core），未設則取主 repo 當前分支；
# worktree 分支前綴為 wt/<feature 去掉 feature/ 的部分>/。
set -euo pipefail
ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
WT_DIR="$ROOT/../paulsha-thala-worktrees"
FEATURE="${THALA_FEATURE:-$(git -C "$ROOT" rev-parse --abbrev-ref HEAD)}"
PREFIX="wt/${FEATURE#feature/}"
cmd="${1:-}"; pkg="${2:-}"
case "$cmd" in
  add)
    base="${3:-$FEATURE}"
    mkdir -p "$WT_DIR"
    git -C "$ROOT" worktree add -q "$WT_DIR/$pkg" -b "$PREFIX/$pkg" "$base"
    echo "$WT_DIR/$pkg"
    ;;
  merge)
    git -C "$ROOT" checkout -q "$FEATURE"
    git -C "$ROOT" merge --no-ff -q -m "merge: $PREFIX/$pkg" "$PREFIX/$pkg"
    git -C "$ROOT" worktree remove --force "$WT_DIR/$pkg"
    git -C "$ROOT" branch -d "$PREFIX/$pkg"
    git -C "$ROOT" worktree prune
    echo "merged $pkg -> $FEATURE ($(git -C "$ROOT" rev-parse --short HEAD))"
    ;;
  drop)
    git -C "$ROOT" worktree remove --force "$WT_DIR/$pkg" || true
    git -C "$ROOT" branch -D "$PREFIX/$pkg" || true
    git -C "$ROOT" worktree prune
    ;;
  list)
    git -C "$ROOT" worktree list
    git -C "$ROOT" branch --list 'wt/*'
    ;;
  *) echo "usage: wt.sh add|merge|drop|list <pkg>" >&2; exit 2;;
esac
