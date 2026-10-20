#!/bin/sh
# Thala 的 pi 入口（m4-wp14-vendor-rulings；規格 §7.1）。
# 憑證只來自 job HOME 下由 Thala 授予的 0600 檔 `pi/key`（host 以 `thala-ctl sync-creds`
# 放入憑證來源目錄）；本 wrapper 只在 exec pi 前把它設進 pi 程序的環境
# （ANTHROPIC_AUTH_TOKEN，Anthropic Bearer 驗證），不寫入任何檔案、argv 或 log。
set -eu
key_file="${HOME:-/nonexistent}/pi/key"
if [ -f "$key_file" ] && [ ! -L "$key_file" ]; then
  ANTHROPIC_AUTH_TOKEN="$(tr -d '\r\n' < "$key_file")"
  export ANTHROPIC_AUTH_TOKEN
fi
# 停用 pi 的自動網路活動（版本檢查、模型目錄更新）；模型呼叫本身不受影響。
: "${PI_OFFLINE:=1}"
export PI_OFFLINE
exec /opt/node/bin/node /opt/harness/node_modules/@earendil-works/pi-coding-agent/dist/bundle/cli.js "$@"
