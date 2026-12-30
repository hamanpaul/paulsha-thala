#!/usr/bin/env bash
# 六個 gate：gates.sh <worktree> [fmt|clippy|test|python|windows|domain-deps|all]
# 按順序印 GATE <name> rc=<n>；全部通過印 ALL_GATES_OK 並 exit 0，否則 exit 1。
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
# wp4a2 只有 smoke shims 需要 cargo 產物，由 uid.rs 設定 WP8_FAKE_HARNESS 另跑。
# 以 subshell 執行：HOME／PYTHONDONTWRITEBYTECODE 只在此函式內生效，EXIT trap 清除暫存 HOME，
# 不影響之後的 windows／windows-clippy／domain-deps gate（R101-E2：曾洩漏已刪除的 HOME）。
check_python() (
  local home rc=0 pat i
  local -a pids=()
  home=$(mktemp -d) || return $?
  trap 'rm -rf "$home"' EXIT
  export PYTHONDONTWRITEBYTECODE=1
  # 保留每組原有的探索條件和 900 秒期限。各組獨用 HOME，依原順序顯示結果。
  for pat in 'scripts/tests/p13_batch*.py' 'docker/tests/m5_t0_*_regressions.py' \
             'docker/tests/m5_fixture_gate_regressions.py' 'docker/tests/m5_rc_uid_held_lease_regressions.py' \
             'docker/tests/m5_sec2_regressions.py' 'docker/tests/wp14c_regressions.py' \
             'docker/tests/wp4a2-regressions.py'; do
    i=${#pids[@]}
    (
      export HOME="$home/$i"
      mkdir "$HOME" || exit 1
      # unittest discover 會跳過檔名含連字號的測試，改由該檔的 unittest.main() 執行。
      if [[ "${pat##*/}" == *-* ]]; then
        exec timeout 900 python3 -IB "$pat" </dev/null
      fi
      exec timeout 900 python3 -I -m unittest discover -s "${pat%/*}" -p "${pat##*/}" </dev/null
    ) >"$home/$i.log" 2>&1 &
    pids+=("$!")
    if (( ${workers:-1} == 1 )); then wait "${pids[i]}" || rc=1; fi
  done
  for i in "${!pids[@]}"; do
    if (( ${workers:-1} > 1 )); then wait "${pids[i]}" || rc=1; fi
    cat "$home/$i.log" || rc=1
  done
  return "$rc"
)
# 舊 worktree 或無 Python 的環境沿用 Cargo 的單次執行。
test_driver=()
if [[ -r scripts/run_workspace_tests.py ]] && command -v python3 >/dev/null; then
  test_driver=(python3 -I scripts/run_workspace_tests.py)
fi
workers=1
if [[ "$OSTYPE" == linux* && "${RUST_TEST_THREADS:-}" != 1 ]] && command -v nproc >/dev/null; then
  workers=$(nproc) || workers=1
fi
check_gate() {
  local rc=0
  case "$1" in
    fmt) run fmt cargo fmt --all -- --check ;;
    clippy) run clippy cargo clippy --workspace --all-targets -- -D warnings ;;
    # WP14 and other lifecycle regressions are cfg(feature = "test-support").
    test) (
      # 權限案例的暫存目錄應只有擁有者可寫。保留呼叫端更嚴格的限制。
      umask g-w,o-w || exit 1
      run test "${test_driver[@]}" cargo test --workspace --features thala-daemon/test-support --no-fail-fast
    ) ;;
    python) run python check_python ;;
    windows)
      run windows cargo check --workspace --all-targets --target x86_64-pc-windows-gnu || rc=1
      run windows-clippy cargo clippy -p thala-daemon --target x86_64-pc-windows-gnu --all-targets -- -D warnings || rc=1
      return "$rc" ;;
    domain-deps) run domain-deps check_domain_deps ;;
  esac
}

fail=0
gates=("$WHICH")
if [[ "$WHICH" == all ]]; then gates=(fmt clippy test python windows domain-deps); fi
if [[ "$WHICH" == all ]] && (( workers >= 8 )); then
  # 將 Python 與跨平台檢查和本機工作重疊。Cargo 自行協調同一 target 目錄的鎖。
  logs=$(mktemp -d) || exit 1
  trap 'rm -rf "$logs"' EXIT
  pids=()
  for gate in "${gates[@]}"; do
    check_gate "$gate" >"$logs/$gate" 2>&1 &
    pids+=("$!")
  done
  for i in "${!gates[@]}"; do
    wait "${pids[i]}" || fail=1
    cat "$logs/${gates[i]}" || fail=1
  done
else
  for gate in "${gates[@]}"; do check_gate "$gate" || fail=1; done
fi
if [ "$fail" -eq 0 ]; then echo ALL_GATES_OK; exit 0; else echo GATES_FAILED; exit 1; fi
