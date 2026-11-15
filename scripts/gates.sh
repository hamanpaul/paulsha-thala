#!/usr/bin/env bash
# 五個 gate：gates.sh <worktree> [fmt|clippy|test|windows|domain-deps|all]
# 逐一執行並印 GATE <name> rc=<n>；全部通過印 ALL_GATES_OK 並 exit 0，否則 exit 1。
set -uo pipefail
WT="$1"; WHICH="${2:-all}"
cd "$WT" || exit 2
run() { local name="$1"; shift; echo "=== GATE $name ==="; "$@" 2>&1; local rc=$?; echo "GATE $name rc=$rc"; return $rc; }
check_domain_deps() {
  local tree
  tree=$(cargo tree -p thala-domain -e normal --target all) || return $?
  if grep -E "rusqlite|tokio|rand|chrono|thala-git|thala-store|thala-daemon" <<<"$tree"; then
    echo "thala-domain 出現禁用依賴"
    return 1
  fi

  local direct_tree
  direct_tree=$(cargo tree -p thala-domain -e normal --depth 1 --prefix none --target all) || return $?
  if grep -E '^(libc|windows-sys|getrandom) v' <<<"$direct_tree"; then
    echo "thala-domain 出現禁用的平台直接依賴"
    return 1
  fi

  local daemon_tree
  daemon_tree=$(cargo tree -p thala-daemon -e normal,features --target all) || return $?
  if grep -F 'thala-store feature "fixtures"' <<<"$daemon_tree"; then
    echo "thala-daemon production dependency tree 啟用了 fixtures"
    return 1
  fi

  echo "thala-domain 禁字與直接依賴檢查、daemon fixtures feature 檢查通過"
}
fail=0
case "$WHICH" in
  fmt|all)     run fmt cargo fmt --all -- --check || fail=1 ;;&
  clippy|all)  run clippy cargo clippy --workspace --all-targets -- -D warnings || fail=1 ;;&
  # WP14 and other lifecycle regressions are cfg(feature = "test-support").
  test|all)    run test cargo test --workspace --features thala-daemon/test-support --no-fail-fast || fail=1 ;;&
  windows|all)
    run windows cargo check --workspace --all-targets --target x86_64-pc-windows-gnu || fail=1
    run windows-clippy cargo clippy -p thala-daemon --target x86_64-pc-windows-gnu --all-targets -- -D warnings || fail=1
    ;;&
  domain-deps|all) run domain-deps check_domain_deps || fail=1 ;;
esac
if [ "$fail" -eq 0 ]; then echo ALL_GATES_OK; exit 0; else echo GATES_FAILED; exit 1; fi
