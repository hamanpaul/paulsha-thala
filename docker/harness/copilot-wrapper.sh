#!/bin/sh
# 憑證只從 job HOME 讀取，以環境變數交付，不寫入 argv 或 log。
# copilot 必須經本 wrapper 啟動（映像以此檔作為 /opt/harness/bin/copilot）：
# 出貨表 launch_argv 的 {prompt} 是檔案路徑，直接執行真 CLI 會把路徑當 prompt，
# 也會跳過憑證交付。
set -eu

config_invalid() {
  printf 'thala copilot wrapper: config invalid: %s\n' "$1" >&2
  exit 78
}

deliver_prompt() {
  # m5-owner-32：launch 紀錄只存檔案路徑；本文只在最後 exec 時交給 -p。
  [ "$#" -ge 2 ] && [ "$1" = "-p" ] || config_invalid "missing -p prompt file"
  prompt_file="$2"
  case "$prompt_file" in
    /*) ;;
    *) config_invalid "prompt file path must be absolute" ;;
  esac
  [ -f "$prompt_file" ] && [ -r "$prompt_file" ] && [ ! -L "$prompt_file" ] ||
    config_invalid "prompt file is not a readable regular file"
  # Linux 單一 argv 上限 128 KiB（含結尾 NUL）；超過 exec 會 E2BIG，先明確拒絕。
  prompt_size="$(wc -c < "$prompt_file" 2>/dev/null | tr -d ' ')" ||
    config_invalid "cannot read prompt file"
  [ -n "$prompt_size" ] && [ "$prompt_size" -lt 131072 ] ||
    config_invalid "prompt exceeds the 131071-byte single argument limit"
  # 尾端標記保留本文的結尾換行；不 eval、不輸出本文。
  if ! prompt="$(cat -- "$prompt_file" 2>/dev/null && printf '.')"; then
    config_invalid "cannot read prompt file"
  fi
  prompt="${prompt%.}"
  shift 2
  exec "$copilot_bin" -p "$prompt" --no-auto-update "$@"
}

# 真入口與映像鎖版由編排者在容器內確認。
copilot_bin=/opt/harness/node_modules/.bin/copilot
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
# 每次建立空目錄，避免沿用 gh 的設定或登入狀態。
GH_CONFIG_DIR="$(mktemp -d "$home/.gh-empty.XXXXXX")"
export COPILOT_HOME COPILOT_AUTO_UPDATE GH_CONFIG_DIR

deliver_prompt "$@"
