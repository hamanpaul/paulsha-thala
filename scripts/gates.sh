#!/usr/bin/env bash
# 六個 gate：gates.sh <worktree> [fmt|clippy|test|python|windows|domain-deps|all]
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
# python regression（no-docker、隔離 HOME）：scripts/tests 與 docker/tests 中
# 不由 cargo test 以 python3 子行程執行的 *_regressions.py。
# 已由 cargo test 完整執行者不重複跑：m5_fault_gate、m5_rc、m5_rc_iso4_daemon_fixture、wp14、wp14b。
# wp4a2-regressions.py 需 WP8_FAKE_HARNESS（cargo 產物），僅由 uid.rs 以具名子集執行，不納入。
# 以 subshell 執行：HOME／PYTHONDONTWRITEBYTECODE 只在此函式內生效，EXIT trap 清除暫存 HOME，
# 不影響之後的 windows／windows-clippy／domain-deps gate（R101-E2：曾洩漏已刪除的 HOME）。
check_python() (
  local home rc=0 pat
  home=$(mktemp -d) || return $?
  trap 'rm -rf "$home"' EXIT
  export HOME="$home" PYTHONDONTWRITEBYTECODE=1
  timeout 900 python3 -I -m unittest discover -s scripts/tests -p 'p13_batch*.py' </dev/null || rc=1
  for pat in 'm5_t0_*_regressions.py' 'm5_fixture_gate_regressions.py' 'm5_rc_uid_held_lease_regressions.py' \
             'm5_sec2_regressions.py' 'wp14c_regressions.py'; do
    timeout 900 python3 -I -m unittest discover -s docker/tests -p "$pat" </dev/null || rc=1
  done
  return $rc
)
# 舊 worktree 或無 Python 的環境沿用 Cargo 的單次執行。
test_driver=()
if [[ -r scripts/run_workspace_tests.py ]] && command -v python3 >/dev/null; then
  test_driver=(python3 -I scripts/run_workspace_tests.py)
fi
fail=0
case "$WHICH" in
  fmt|all)     run fmt cargo fmt --all -- --check || fail=1 ;;&
  clippy|all)  run clippy cargo clippy --workspace --all-targets -- -D warnings || fail=1 ;;&
  # WP14 and other lifecycle regressions are cfg(feature = "test-support").
  test|all)    run test "${test_driver[@]}" cargo test --workspace --features thala-daemon/test-support --no-fail-fast || fail=1 ;;&
  python|all)  run python check_python || fail=1 ;;&
  windows|all)
    run windows cargo check --workspace --all-targets --target x86_64-pc-windows-gnu || fail=1
    run windows-clippy cargo clippy -p thala-daemon --target x86_64-pc-windows-gnu --all-targets -- -D warnings || fail=1
    ;;&
  domain-deps|all) run domain-deps check_domain_deps || fail=1 ;;
esac
if [ "$fail" -eq 0 ]; then echo ALL_GATES_OK; exit 0; else echo GATES_FAILED; exit 1; fi
