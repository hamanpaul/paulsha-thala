#!/usr/bin/env bash
# 工作包 worktree 管理（計畫 §17F：建立有登記、合併後即刪，不留孤兒）
# 用法：
#   scripts/wt.sh add <pkg> [base-branch]   建立 ../paulsha-thala-worktrees/<pkg>，分支 wt/m1-core/<pkg>
#   scripts/wt.sh merge <pkg>               在 feature/m1-core 上 merge --no-ff wt/m1-core/<pkg>，成功後刪 worktree 與分支
#   scripts/wt.sh drop <pkg>                放棄：刪 worktree 與分支
#   scripts/wt.sh list                      列出 worktree 與殘留分支
set -euo pipefail
ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
WT_DIR="$ROOT/../paulsha-thala-worktrees"
FEATURE="feature/m1-core"
cmd="${1:-}"; pkg="${2:-}"
case "$cmd" in
  add)
    base="${3:-$FEATURE}"
    mkdir -p "$WT_DIR"
    git -C "$ROOT" worktree add -q "$WT_DIR/$pkg" -b "wt/m1-core/$pkg" "$base"
    echo "$WT_DIR/$pkg"
    ;;
  merge)
    git -C "$ROOT" checkout -q "$FEATURE"
    git -C "$ROOT" merge --no-ff -q -m "merge: wt/m1-core/$pkg" "wt/m1-core/$pkg"
    git -C "$ROOT" worktree remove --force "$WT_DIR/$pkg"
    git -C "$ROOT" branch -d "wt/m1-core/$pkg"
    git -C "$ROOT" worktree prune
    echo "merged $pkg -> $FEATURE ($(git -C "$ROOT" rev-parse --short HEAD))"
    ;;
  drop)
    git -C "$ROOT" worktree remove --force "$WT_DIR/$pkg" || true
    git -C "$ROOT" branch -D "wt/m1-core/$pkg" || true
    git -C "$ROOT" worktree prune
    ;;
  list)
    git -C "$ROOT" worktree list
    git -C "$ROOT" branch --list 'wt/*'
    ;;
  *) echo "usage: wt.sh add|merge|drop|list <pkg>" >&2; exit 2;;
esac
