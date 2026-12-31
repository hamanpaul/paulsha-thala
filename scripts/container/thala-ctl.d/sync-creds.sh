# 來源優先 §3.3 布局，否則 dotted HOME。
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

thala_ctl_cred_shape_check() {
  local harness="$1" src="$2"
  case "$harness" in
    agy)
      [[ -f "$src" && -r "$src" && ! -L "$src" && ! -L "${src%/*}" && -s "$src" ]] ||
        thala_ctl_refused "agy 登入檔須為可讀且非空的一般檔"
      ;;
    pi-vertex)
      if [[ ! -s "$src" ]]; then
        thala_ctl_refused "Vertex 憑證檔為空"
      fi
      # m5-owner-31／40：同時支援 express API key 與專屬服務帳號。
      # key 形狀沿用 pi wrapper；允許文字檔的單一 LF / CRLF 結尾。
      if ! python3 -I - "$src" <<'PY' >/dev/null 2>&1
import json
import re
import sys

try:
    with open(sys.argv[1], "rb") as f:
        raw = f.read()
    if not raw.startswith(b"{"):
        sys.exit(0 if re.fullmatch(rb"[A-Za-z0-9._~+/=-]{16,512}(?:\r?\n)?", raw) else 1)
    data = json.loads(raw)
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
        thala_ctl_refused "Vertex 憑證須為有效的 express API key 或 service_account JSON（需含 client_email、private_key、project_id）"
      fi
      ;;
    jev)
      # F-JPV3／§10.5 第 5 點：離線形狀檢查，不連網、不回顯內容。
      # 單行（容許單一 LF 或 CRLF 結尾）、16～512 字元、僅 [A-Za-z0-9._~+/=-]。
      if ! python3 -I - "$src" <<'PY' >/dev/null 2>&1
import re
import sys

with open(sys.argv[1], "rb") as f:
    raw = f.read()
sys.exit(0 if re.fullmatch(rb"[A-Za-z0-9._~+/=-]{16,512}(?:\r?\n)?", raw) else 1)
PY
      then
        thala_ctl_refused "jev 金鑰形狀不合（須為單行、16～512 字元、僅含 [A-Za-z0-9._~+/=-]）"
      fi
      ;;
  esac
}

# m5-owner-34：沿用 owner 登入，只驗存在且非空，不檢查內容或權限範圍。
thala_ctl_cred_check_copilot() {
  local src="$1"
  [[ -f "$src" && -r "$src" && ! -L "$src" && ! -L "${src%/*}" ]] ||
    thala_ctl_refused "copilot 憑證來源不是可讀的一般檔"
  [[ -s "$src" ]] || thala_ctl_refused "copilot 憑證來源是空檔"
}

# Thala 會把 job 內換新的 Codex 登入存回目的地。同一帳號的來源較舊時，它的 refresh token 已不能再用。
thala_ctl_cred_codex_outdated() {
  python3 -I - "$1" "$2" <<'PY' >/dev/null 2>&1
import json
import sys


def login(path):
    with open(path, encoding="utf-8") as f:
        data = json.load(f)
    seconds, _, fraction = data["last_refresh"].removesuffix("Z").partition(".")
    return data["tokens"]["account_id"], (seconds, fraction.ljust(9, "0"))


source, saved = login(sys.argv[1]), login(sys.argv[2])
sys.exit(0 if source[0] == saved[0] and source[1] < saved[1] else 1)
PY
}

thala_ctl_sync_creds() {
  thala_ctl_sync_creds_to container "$@"
}

thala_ctl_direct_sync_creds() {
  thala_ctl_sync_creds_to direct "$@"
}

thala_ctl_sync_creds_to() {
  local deployment="$1"
  shift
  local -a harnesses=() remove=""
  local sync_all=0 kept=""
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
  local dest_root="$THALA_HOST_ROOT/creds" name
  if [[ "$deployment" == direct ]]; then
    dest_root="$(thala_ctl_config_value paths.credential_source_dir)" || thala_ctl_refused "缺少 credential_source_dir"
    [[ "$dest_root" == /* ]] || thala_ctl_refused "credential_source_dir 必須為絕對路徑"
    if [[ -z "$remove" ]]; then
      for name in "${harnesses[@]}"; do
        [[ "$name" != jev ]] || thala_ctl_refused "直接部署不交付 jev 金鑰"
      done
      [[ ! -e "$dest_root/jev/key" && ! -L "$dest_root/jev/key" ]] || thala_ctl_refused "請先執行 thala-ctl sync-creds --remove jev"
      thala_ctl_require THALA_CREDENTIAL_SOURCE
      local source_resolved dest_resolved
      source_resolved="$(realpath -m -- "$THALA_CREDENTIAL_SOURCE")" || thala_ctl_refused "憑證來源路徑無效"
      dest_resolved="$(realpath -m -- "$dest_root")" || thala_ctl_refused "憑證目的地路徑無效"
      [[ "$dest_resolved" != "$source_resolved" && "$dest_resolved" != "$source_resolved"/* && "$source_resolved" != / ]] || thala_ctl_refused "憑證目的地不可位於來源目錄內"
    fi
  fi
  thala_ctl_stable_dir "$dest_root" 0700
  chmod 0700 "$dest_root"
  local -a names=(codex claude pi pi-vertex forge copilot agy)
  declare -A primary=(
    [agy]="gemini/antigravity-cli/antigravity-oauth-token"
    [codex]="codex/auth.json"
    [claude]="claude/.credentials.json"
    [pi]="pi/key"
    [pi-vertex]="pi/vertex-key"
    [forge]="forge/token"
    [copilot]="copilot/token"
    [jev]="jev/key"
  )
  declare -A alternate=(
    [agy]=".gemini/antigravity-cli/antigravity-oauth-token"
    [codex]=".codex/auth.json"
    [claude]=".claude/.credentials.json"
    [pi]=".pi/key"
    [pi-vertex]=".pi/vertex-key"
    [forge]=".forge/token"
    [copilot]=".copilot/token"
    [jev]=".jev/key"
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
      # jev 不在預設清單內，只會明確指定；缺來源時拒絕，避免回報假成功。
      if [[ "$name" == jev || ( "$name" == agy && "$sync_all" == 0 ) ]]; then
        thala_ctl_refused "$name 憑證來源不存在"
      fi
      continue
    fi
    case "$src" in
      *.claude.json|*/config.toml) thala_ctl_refused "不複製 $src" ;;
    esac
    thala_ctl_cred_shape_check "$name" "$src"
    if [[ "$name" == copilot ]]; then
      thala_ctl_cred_check_copilot "$src"
    fi
    if [[ "$name" == codex ]] && thala_ctl_cred_codex_outdated "$src" "$dest_root/${primary[$name]}"; then
      kept=" codex=保留較新的登入"
      printf '來源的 Codex 登入較舊，未覆寫。要改用來源的登入，請先執行 sync-creds --remove codex\n' >&2
      continue
    fi
    thala_ctl_cred_copy "$src" "$dest_root/${primary[$name]}"
  done
  thala_ctl_ok "creds=${dest_root}${kept}"
}
