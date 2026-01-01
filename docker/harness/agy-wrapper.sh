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
# 免費用量查詢（agents/agy.rs 的 AGY_USAGE_ARGV），沒有提示內容，直接轉交。
if [ "$#" -eq 4 ] && [ "$1" = "-p" ] && [ "$2" = "/usage" ] && [ "$3" = "--output-format" ] && [ "$4" = "json" ]; then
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
