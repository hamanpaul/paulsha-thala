#!/bin/sh
# 提示由 Core 開啟後經 stdin 交付，避免 job UID 讀取其他執行檔案。
set -eu
# 由本檔自身實際位置定位同一產物（symlink 先解析）：<root>/bin/<wrapper>，不依賴固定安裝路徑。
self="$(readlink -f -- "$0")"
bin_dir="${self%/*}"
harness_root="${bin_dir%/*}"
agy_bin="$bin_dir/agy-real"
if [ "$#" -eq 1 ] && { [ "$1" = "--version" ] || [ "$1" = "models" ]; }; then
  exec "$agy_bin" "$@"
fi
if ! prompt="$(cat && printf '.')"; then
  printf '%s\n' 'agy wrapper: cannot read prompt' >&2
  exit 78
fi
prompt="${prompt%.}"
[ -n "$prompt" ] || { printf '%s\n' 'agy wrapper: empty prompt' >&2; exit 78; }
size="$(printf '%s' "$prompt" | wc -c | tr -d ' ')"
[ "$size" -lt 131072 ] || { printf '%s\n' 'agy wrapper: prompt too large' >&2; exit 78; }
exec "$agy_bin" "$@" "$prompt"
