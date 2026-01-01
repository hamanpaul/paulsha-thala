#!/bin/sh
# Thala 的 pi 入口（m4-wp14-vendor-rulings；m4-wp14-vendor-r1-rulings (6)；規格 §7.1、§9.4、SP2）。
# 憑證只來自 job HOME 下由 Thala 授予的 0600 檔（host 以 `thala-ctl sync-creds` 放入憑證來源目錄）：
#   anthropic 分支：
#     pi/key           Anthropic Bearer token → 只在 exec pi 前設進 pi 程序環境 ANTHROPIC_AUTH_TOKEN
#     pi/workspace-id  選用；token 未綁 workspace 時，寫進 pi 的 models.json 作為 anthropic provider
#                      的自訂 header `anthropic-workspace-id`。缺檔就不帶 header；內容不合法拒絕執行。
#   google-vertex 分支：
#     pi/vertex-key    服務帳號 JSON（首字元 `{`，且含 type=service_account，否則拒絕）→ GOOGLE_APPLICATION_CREDENTIALS 指向該檔；
#                      GOOGLE_CLOUD_PROJECT 與 GOOGLE_CLOUD_LOCATION 必須已由 launch.env 提供。
#                      或 express API key（單行 [A-Za-z0-9._~+/=-]{16,512}）→ GOOGLE_CLOUD_API_KEY；
#                      此模式不需 project，只移除 GOOGLE_CLOUD_PROJECT 與 GOOGLE_APPLICATION_CREDENTIALS；
#                      launch.env 若提供 GOOGLE_CLOUD_LOCATION（例如 us-central1 再現 404 時的 global）則原樣保留（m5-owner-40）。
# 不寫入 argv 或 log；M4 只支援 Anthropic 官方端點（profile 的 base_url 不傳給 pi）。
set -eu
# 由本檔自身實際位置定位同一產物（symlink 先解析）：<root>/bin/<wrapper>，不依賴固定安裝路徑。
self="$(readlink -f -- "$0")"
bin_dir="${self%/*}"
harness_root="${bin_dir%/*}"
config_invalid() {
  printf 'thala pi wrapper: config invalid: %s\n' "$1" >&2
  exit 78
}
home="${HOME:-/nonexistent}"

provider=""
prev=""
for arg in "$@"; do
  if [ "$prev" = "--provider" ]; then
    provider="$arg"
    prev=""
  elif [ "$arg" = "--provider" ]; then
    prev="--provider"
  elif [ "${arg#--provider=}" != "$arg" ]; then
    provider="${arg#--provider=}"
  fi
done

if [ "$provider" = "google-vertex" ]; then
  # Vertex job 不得設 ANTHROPIC_AUTH_TOKEN、不得讀 pi/key、不寫 models.json 的 workspace header
  unset ANTHROPIC_AUTH_TOKEN || true
  vertex_key_file="$home/pi/vertex-key"
  if [ ! -f "$vertex_key_file" ] || [ -L "$vertex_key_file" ]; then
    config_invalid "pi/vertex-key must be a regular file"
  fi

  first_char="$(head -c 1 "$vertex_key_file" 2>/dev/null || cut -c 1 "$vertex_key_file" | head -n 1)"
  if [ "$first_char" = "{" ] || [ "$first_char" = "[" ]; then
    # 服務帳號 JSON：不得讀進環境變數；以路徑提供給 SDK；project 與 location 必須已提供。
    # Parse the complete document so nested or duplicate type keys cannot pass validation.
    if ! python3 -I -c '
import json
import sys

def unique_object(pairs):
    result = {}
    for key, value in pairs:
        if key in result:
            raise ValueError("duplicate key")
        result[key] = value
    return result

try:
    with open(sys.argv[1], "r", encoding="utf-8") as credential_file:
        credential = json.load(credential_file, object_pairs_hook=unique_object)
except (OSError, UnicodeError, ValueError):
    sys.exit(1)

if not isinstance(credential, dict) or credential.get("type") != "service_account":
    sys.exit(1)
' "$vertex_key_file"; then
      config_invalid "pi/vertex-key JSON must be a service_account credential (type=service_account); authorized_user ADC is refused"
    fi
    export GOOGLE_APPLICATION_CREDENTIALS="$vertex_key_file"
    if [ -z "${GOOGLE_CLOUD_PROJECT:-}" ] || [ -z "${GOOGLE_CLOUD_LOCATION:-}" ]; then
      config_invalid "GOOGLE_CLOUD_PROJECT and GOOGLE_CLOUD_LOCATION must be set for vertex service account"
    fi
    unset GOOGLE_CLOUD_API_KEY || true
  else
    # express API key：單行、字元集 [A-Za-z0-9._~+/=-]{16,512}
    raw_key="$(cat -- "$vertex_key_file")"
    raw_key="${raw_key%"$(printf '\r')"}"
    if [ "$(printf '%s' "$raw_key" | wc -l)" -ne 0 ] \
      || ! printf '%s' "$raw_key" | grep -Eqx '[A-Za-z0-9._~+/=-]{16,512}'; then
      config_invalid "pi/vertex-key must be a valid API key ([A-Za-z0-9._~+/=-]{16,512})"
    fi
    GOOGLE_CLOUD_API_KEY="$(tr -d '\r\n' < "$vertex_key_file")"
    export GOOGLE_CLOUD_API_KEY
    # API key 模式不需 project；owner 設定的 GOOGLE_CLOUD_LOCATION 保留（審查 #6；m5-owner-40）
    unset GOOGLE_CLOUD_PROJECT GOOGLE_APPLICATION_CREDENTIALS || true
  fi
else
  # 既有 Anthropic 行為（逐字不改）
  unset GOOGLE_CLOUD_API_KEY GOOGLE_APPLICATION_CREDENTIALS || true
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
fi

# 停用 pi 的自動網路活動（版本檢查、模型目錄更新）；模型呼叫本身不受影響。
: "${PI_OFFLINE:=1}"
export PI_OFFLINE
# Node 與 harness 為同一產物的兄弟目錄：<prefix>/node、<prefix>/harness。
exec "${harness_root%/*}/node/bin/node" "$harness_root/node_modules/@earendil-works/pi-coding-agent/dist/bundle/cli.js" "$@"
