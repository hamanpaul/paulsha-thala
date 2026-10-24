# 來源優先 §3.3 布局，否則 dotted HOME。目的地是 $THALA_HOST_ROOT/creds 的 §3.3 路徑。
thala_ctl_cred_copy() {
  local src="$1" dest="$2" dir tmp
  dir="$(dirname "$dest")"
  thala_ctl_stable_dir "$dir" 0700
  [[ ! -L "$dest" && ( ! -e "$dest" || -f "$dest" ) ]] || thala_ctl_refused "憑證目的地不是一般檔"
  tmp="$(mktemp -p "$dir" ".thala-cred.XXXXXX")"
  if ! cp -f -- "$src" "$tmp"; then
    rm -f -- "$tmp"
    thala_ctl_failed "sync-creds 複製失敗"
  fi
  chmod 0600 "$tmp"
  mv -fT -- "$tmp" "$dest"
}

thala_ctl_cred_source() {
  local primary="$1" alternate="$2" root="$3"
  if [[ -f "$root/$primary" ]]; then
    printf '%s\n' "$root/$primary"
  elif [[ -f "$root/$alternate" ]]; then
    printf '%s\n' "$root/$alternate"
  fi
}

# Vertex express API key 切換點（依 Q-E7(a) 與編排者裁決項 1：預設 0 不放行，只收服務帳號）
readonly THALA_CTL_ALLOW_VERTEX_EXPRESS_API_KEY=0

thala_ctl_cred_shape_check() {
  local harness="$1" src="$2"
  case "$harness" in
    pi-vertex)
      if [[ ! -s "$src" ]]; then
        thala_ctl_refused "Vertex 憑證檔為空"
      fi
      local first_char
      first_char="$(head -c 1 "$src")"
      if [[ "$first_char" != "{" ]]; then
        if (( THALA_CTL_ALLOW_VERTEX_EXPRESS_API_KEY )); then
          # express API key 預留切換點（裁決項 1）
          thala_ctl_refused "Vertex express API key 未啟用"
        else
          thala_ctl_refused "Vertex 憑證非服務帳號 JSON（依 Q-E7(a) 拒絕使用者 ADC 或非服務帳號憑證）"
        fi
      fi
      if ! python3 -I - "$src" <<'PY' >/dev/null 2>&1
import json
import sys

try:
    with open(sys.argv[1], "rb") as f:
        data = json.load(f)
    if not isinstance(data, dict):
        sys.exit(1)
    if data.get("type") != "service_account":
        sys.exit(1)
    for field in ("client_email", "private_key", "project_id"):
        val = data.get(field)
        if not isinstance(val, str) or not val.strip():
            sys.exit(1)
    sys.exit(0)
except Exception:
    sys.exit(1)
PY
      then
        thala_ctl_refused "Vertex 憑證不是有效的 service_account JSON（需含 client_email、private_key、project_id）"
      fi
      ;;
  esac
}

thala_ctl_sync_creds() {
  local -a harnesses=() remove=""
  while (($# > 0)); do
    case "$1" in
      --help|-h)
        printf 'OK sync-creds [--harness H]... [--remove H]：同目錄暫存後 mv -f，不替換父目錄\n'
        return 0
        ;;
      --harness)
        shift
        harnesses+=("${1:-}")
        [[ -n "${harnesses[-1]}" ]] || thala_ctl_usage "sync-creds --harness 需要名稱"
        ;;
      --remove)
        shift
        remove="${1:-}"
        [[ -n "$remove" ]] || thala_ctl_usage "sync-creds --remove 需要 harness"
        ;;
      *) thala_ctl_usage "sync-creds 未知參數 $1" ;;
    esac
    shift
  done
  thala_ctl_require THALA_HOST_ROOT
  thala_ctl_disk_guard_check
  local dest_root="$THALA_HOST_ROOT/creds"
  thala_ctl_stable_dir "$dest_root" 0700
  chmod 0700 "$dest_root"
  local -a names=(codex claude pi pi-vertex forge)
  declare -A primary=(
    [codex]="codex/auth.json"
    [claude]="claude/.credentials.json"
    [pi]="pi/key"
    [pi-vertex]="pi/vertex-key"
    [forge]="forge/token"
  )
  declare -A alternate=(
    [codex]=".codex/auth.json"
    [claude]=".claude/.credentials.json"
    [pi]=".pi/key"
    [pi-vertex]=".pi/vertex-key"
    [forge]=".forge/token"
  )
  # 選用的附加檔：pi 的 Anthropic workspace ID（token 未綁 workspace 時需要；不是密鑰，但同樣只經此目錄交付）。
  declare -A extra_primary=(
    [pi]="pi/workspace-id"
  )
  declare -A extra_alternate=(
    [pi]=".pi/workspace-id"
  )
  local name dest
  if [[ -n "$remove" ]]; then
    if [[ "$remove" == "agy" ]]; then
      thala_ctl_ok "agy 沒有 credential_files"
      return 0
    fi
    dest="$dest_root/${primary[$remove]:-}"
    if [[ -z "$dest" || "$dest" == "$dest_root/" ]]; then
      thala_ctl_usage "未知 harness $remove"
    fi
    thala_ctl_stable_dir "$(dirname "$dest")" 0700
    [[ ! -L "$dest" && ( ! -e "$dest" || -f "$dest" ) ]] || thala_ctl_refused "憑證目的地不是一般檔"
    if [[ -e "$dest" || -L "$dest" ]]; then
      unlink -- "$dest"
    fi
    if [[ -n "${extra_primary[$remove]:-}" ]]; then
      dest="$dest_root/${extra_primary[$remove]}"
      [[ ! -L "$dest" && ( ! -e "$dest" || -f "$dest" ) ]] || thala_ctl_refused "憑證目的地不是一般檔"
      if [[ -e "$dest" ]]; then
        unlink -- "$dest"
      fi
    fi
    thala_ctl_ok "removed=${remove}"
    return 0
  fi
  thala_ctl_require THALA_CREDENTIAL_SOURCE
  if ((${#harnesses[@]} == 0)); then
    harnesses=("${names[@]}")
  fi
  for name in "${harnesses[@]}"; do
    if [[ "$name" == "agy" ]]; then
      continue
    fi
    if [[ -z "${primary[$name]:-}" ]]; then
      thala_ctl_usage "未知 harness $name"
    fi
    local src
    if [[ -n "${extra_primary[$name]:-}" ]]; then
      src="$(thala_ctl_cred_source "${extra_primary[$name]}" "${extra_alternate[$name]}" "$THALA_CREDENTIAL_SOURCE")"
      if [[ -n "$src" ]]; then
        thala_ctl_cred_copy "$src" "$dest_root/${extra_primary[$name]}"
      fi
    fi
    src="$(thala_ctl_cred_source "${primary[$name]}" "${alternate[$name]}" "$THALA_CREDENTIAL_SOURCE")"
    if [[ -z "$src" ]]; then
      continue
    fi
    case "$src" in
      *.claude.json|*/config.toml) thala_ctl_refused "不複製 $src" ;;
    esac
    thala_ctl_cred_shape_check "$name" "$src"
    thala_ctl_cred_copy "$src" "$dest_root/${primary[$name]}"
  done
  thala_ctl_ok "creds=${dest_root}"
}
