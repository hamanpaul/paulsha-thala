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

# m5-owner-34：沿用 owner 登入，不限制 token 前綴或權限；只驗可交付的單行檔。
thala_ctl_cred_check_copilot() {
  local src="$1" token="" LC_ALL=C
  [[ -f "$src" && -r "$src" && ! -L "$src" && ! -L "${src%/*}" ]] ||
    thala_ctl_refused "copilot 憑證來源不是可讀的一般檔"
  # read 到 NUL 代表非文字檔；不能用 command substitution，避免 NUL 被靜默刪掉。
  if IFS= read -r -d '' token < "$src"; then
    thala_ctl_refused "copilot 憑證格式無效"
  fi
  while [[ "$token" == *$'\n' ]]; do
    token="${token%$'\n'}"
  done
  token="${token%$'\r'}"
  [[ "$token" =~ ^[[:graph:]]+$ ]] || thala_ctl_refused "copilot 憑證格式無效"
}

thala_ctl_sync_creds() {
  local -a harnesses=() remove=""
  local sync_all=0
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
  local -a names=(codex claude pi forge copilot)
  declare -A primary=(
    [codex]="codex/auth.json"
    [claude]="claude/.credentials.json"
    [pi]="pi/key"
    [forge]="forge/token"
    [copilot]="copilot/token"
  )
  declare -A alternate=(
    [codex]=".codex/auth.json"
    [claude]=".claude/.credentials.json"
    [pi]=".pi/key"
    [forge]=".forge/token"
    [copilot]=".copilot/token"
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
    sync_all=1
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
      if [[ "$name" == copilot && "$sync_all" == 0 ]]; then
        thala_ctl_refused "copilot 憑證來源不存在"
      fi
      continue
    fi
    case "$src" in
      *.claude.json|*/config.toml) thala_ctl_refused "不複製 $src" ;;
    esac
    if [[ "$name" == copilot ]]; then
      thala_ctl_cred_check_copilot "$src"
    fi
    thala_ctl_cred_copy "$src" "$dest_root/${primary[$name]}"
  done
  thala_ctl_ok "creds=${dest_root}"
}
