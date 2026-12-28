#!/bin/sh
# 只在拋棄式來賓的非特權帳號執行。
export PATH=/usr/bin:/bin HOME=/home/check RUST_TEST_THREADS=2 PROPTEST_CASES=512
umask 022
cd /work || exit 31
echo GUEST_BEGIN
id || exit 32
git --version || exit 33
uname -smr
rc=0
for f in /tests/worktree_refs /tests/*; do
  [ -x "$f" ] || continue
  if [ "$f" = /tests/worktree_refs ]; then
    [ -z "${first_done:-}" ] || continue
    first_done=yes
  fi
  echo "BINARY=${f##*/}"
  "$f" || rc=1
done
echo "GUEST_DONE=$rc"
exit "$rc"
