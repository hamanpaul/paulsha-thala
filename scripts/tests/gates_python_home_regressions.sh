#!/usr/bin/env bash
# R101-E2 regression：check_python 不得污染呼叫者的 HOME，且須清除隔離用暫存目錄。
# 從 scripts/gates.sh 取出 check_python 定義，搭配假的 python3 在子 shell 內執行。
set -uo pipefail
here=$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)
gates="$here/../gates.sh"
work=$(mktemp -d) || exit 2
trap 'rm -rf "$work"' EXIT
mkdir -p "$work/bin" "$work/wt/scripts/tests" "$work/wt/docker/tests"
# 假 python3 記錄看到的 HOME；假 timeout 直接略過秒數執行。
cat >"$work/bin/python3" <<PY
#!/usr/bin/env bash
echo "\$HOME" >>"$work/seen_home"
PY
cat >"$work/bin/timeout" <<'TO'
#!/usr/bin/env bash
shift; exec "$@"
TO
chmod +x "$work/bin/python3" "$work/bin/timeout"
defn=$(awk '/^check_python\(\)/{p=1} p{print} p&&/^[})]$/{exit}' "$gates")
[ -n "$defn" ] || { echo "FAIL: 找不到 check_python 定義"; exit 1; }
orig_home="$work/orig-home"; mkdir -p "$orig_home"
out=$(cd "$work/wt" && PATH="$work/bin:$PATH" HOME="$orig_home" bash -c "
  $defn
  check_python
  echo \"AFTER_HOME=\$HOME\"
  echo \"AFTER_PYC=\${PYTHONDONTWRITEBYTECODE-unset}\"
" 2>&1) || { echo "FAIL: check_python 執行失敗: $out"; exit 1; }
rc=0
after=$(sed -n 's/^AFTER_HOME=//p' <<<"$out")
pyc=$(sed -n 's/^AFTER_PYC=//p' <<<"$out")
[ "$after" = "$orig_home" ] || { echo "FAIL: HOME 未還原（得到 $after）"; rc=1; }
[ "$pyc" = unset ] || { echo "FAIL: PYTHONDONTWRITEBYTECODE 洩漏（$pyc）"; rc=1; }
[ -s "$work/seen_home" ] || { echo "FAIL: 假 python3 未被呼叫"; rc=1; }
while read -r h; do
  [ "$h" != "$orig_home" ] || { echo "FAIL: python 子行程未使用隔離 HOME"; rc=1; }
  [ ! -e "$h" ] || { echo "FAIL: 暫存 HOME 未清除：$h"; rc=1; }
done <"$work/seen_home"
[ "$rc" -eq 0 ] && echo "PASS gates_python_home_regressions"
exit $rc
