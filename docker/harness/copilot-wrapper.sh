#!/bin/sh
# 憑證只從 job HOME 讀取，以環境變數交付，不寫入 argv 或 log。
# copilot 必須經本 wrapper 啟動（映像以此檔作為 /opt/harness/bin/copilot）：
# 出貨表 launch_argv 的 {prompt} 是檔案路徑，直接執行真 CLI 會把路徑當 prompt，
# 也會跳過憑證交付。本文改由 stdin 交付（thala 以 root 讀 prompt.md 後轉交）；
# -p 之後的路徑只作佔位，wrapper 不讀取它。
set -eu
# 由本檔自身實際位置定位同一產物（symlink 先解析）：<root>/bin/<wrapper>，不依賴固定安裝路徑。
self="$(readlink -f -- "$0")"
bin_dir="${self%/*}"
harness_root="${bin_dir%/*}"

config_invalid() {
  printf 'thala copilot wrapper: config invalid: %s\n' "$1" >&2
  exit 78
}

deliver_prompt() {
  # m5-owner-32：launch 紀錄只存檔案路徑；本文只在最後 exec 時交給 -p。
  # 本文由 thala 以 root 開啟 prompt.md 後經 stdin 交付；租約 UID 讀不到該檔，
  # 因此 -p 之後的路徑只作佔位，不 open、不 stat、不檢查可讀。
  [ "$#" -ge 2 ] && [ "$1" = "-p" ] || config_invalid "missing -p prompt file"
  shift 2
  # 尾端標記保留本文的結尾換行；不 eval、不輸出本文。
  if ! prompt="$(cat && printf '.')"; then
    config_invalid "cannot read prompt on stdin"
  fi
  prompt="${prompt%.}"
  [ -n "$prompt" ] || config_invalid "empty prompt on stdin"
  # Linux 單一 argv 上限 128 KiB（含結尾 NUL）；超過 exec 會 E2BIG，先明確拒絕。
  prompt_size="$(printf '%s' "$prompt" | wc -c | tr -d ' ')"
  [ "$prompt_size" -lt 131072 ] ||
    config_invalid "prompt exceeds the 131071-byte single argument limit"
  exec "$copilot_bin" -p "$prompt" --no-auto-update "$@"
}

# 真入口位於同一產物的 node_modules；版本由打包產物鎖定。
copilot_bin="$harness_root/node_modules/.bin/copilot"
# 出貨表的免費版本命令不需要憑證或 prompt，也不建立 job HOME 狀態。
if [ "$#" -eq 1 ] && [ "$1" = "--version" ]; then
  export COPILOT_AUTO_UPDATE=false
  exec "$copilot_bin" --no-auto-update "$@"
fi

home="${HOME:-/nonexistent}"
token_file="$home/copilot/token"
if [ ! -f "$token_file" ] || [ -L "$token_file" ]; then
  config_invalid "copilot/token is not a regular file"
fi
if ! COPILOT_GITHUB_TOKEN="$(tr -d '\r\n' < "$token_file")"; then
  config_invalid "cannot read copilot/token"
fi
if [ -z "$COPILOT_GITHUB_TOKEN" ]; then
  config_invalid "copilot/token is empty"
fi
export COPILOT_GITHUB_TOKEN

COPILOT_HOME="$home/.copilot"
COPILOT_AUTO_UPDATE=false
umask 077
# R54：1.0.92 的內建 task 預設使用另一模型；頂層 --model 不會覆寫它。
# 使用 CLI help config 的 session inheritance，涵蓋內建子工作；每次啟動重建
# job 專屬設定，不沿用舊 model override。Core 仍核對所有回答（含子工作）。
[ ! -L "$COPILOT_HOME" ] || config_invalid "COPILOT_HOME is a symlink"
mkdir -p "$COPILOT_HOME"
settings_tmp="$(mktemp "$COPILOT_HOME/.settings.XXXXXX")"
printf '%s\n' '{"subagents":{"agents":{"task":{"model":"inherit"},"explore":{"model":"inherit"},"general-purpose":{"model":"inherit"},"code-review":{"model":"inherit"}}}}' > "$settings_tmp"
mv -f "$settings_tmp" "$COPILOT_HOME/settings.json"
# 每次建立空目錄，避免沿用 gh 的設定或登入狀態。
GH_CONFIG_DIR="$(mktemp -d "$home/.gh-empty.XXXXXX")"
export COPILOT_HOME COPILOT_AUTO_UPDATE GH_CONFIG_DIR

deliver_prompt "$@"
