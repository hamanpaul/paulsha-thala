#!/bin/sh
# Thala 的 pi 入口（m4-wp14-vendor-rulings；m4-wp14-vendor-r1-rulings (6)；規格 §7.1）。
# 憑證只來自 job HOME 下由 Thala 授予的 0600 檔（host 以 `thala-ctl sync-creds` 放入憑證來源目錄）：
#   pi/key           Anthropic Bearer token → 只在 exec pi 前設進 pi 程序環境 ANTHROPIC_AUTH_TOKEN
#   pi/workspace-id  選用；token 未綁 workspace 時，寫進 pi 的 models.json 作為 anthropic provider
#                    的自訂 header `anthropic-workspace-id`。缺檔就不帶 header；內容不合法拒絕執行。
# 不寫入 argv 或 log；M4 只支援 Anthropic 官方端點（profile 的 base_url 不傳給 pi）。
set -eu
config_invalid() {
  printf 'thala pi wrapper: config invalid: %s\n' "$1" >&2
  exit 78
}
home="${HOME:-/nonexistent}"
key_file="$home/pi/key"
if [ -f "$key_file" ] && [ ! -L "$key_file" ]; then
  ANTHROPIC_AUTH_TOKEN="$(tr -d '\r\n' < "$key_file")"
  export ANTHROPIC_AUTH_TOKEN
fi
workspace_file="$home/pi/workspace-id"
if [ -e "$workspace_file" ] || [ -L "$workspace_file" ]; then
  if [ -L "$workspace_file" ] || [ ! -f "$workspace_file" ]; then
    config_invalid "pi/workspace-id is not a regular file"
  fi
  # 只去掉結尾換行（含 CRLF）；內容必須是單行的 workspace ID。
  workspace_id="$(cat -- "$workspace_file")"
  workspace_id="${workspace_id%"$(printf '\r')"}"
  if [ "$(printf '%s' "$workspace_id" | wc -l)" -ne 0 ] \
    || ! printf '%s' "$workspace_id" | grep -Eqx 'wrkspc_[A-Za-z0-9_-]{1,128}'; then
    config_invalid "pi/workspace-id must be a workspace ID (wrkspc_...)"
  fi
  agent_dir="${PI_CODING_AGENT_DIR:-$home/.pi/agent}"
  umask 077
  mkdir -p "$agent_dir"
  printf '{"providers":{"anthropic":{"headers":{"anthropic-workspace-id":"%s"}}}}\n' "$workspace_id" > "$agent_dir/models.json.thala-tmp"
  mv -f "$agent_dir/models.json.thala-tmp" "$agent_dir/models.json"
fi
# 停用 pi 的自動網路活動（版本檢查、模型目錄更新）；模型呼叫本身不受影響。
: "${PI_OFFLINE:=1}"
export PI_OFFLINE
exec /opt/node/bin/node /opt/harness/node_modules/@earendil-works/pi-coding-agent/dist/bundle/cli.js "$@"
