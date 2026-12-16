# 直接部署共用介面：
# thala_ctl_is_direct：判斷目前是否為直接部署。
# thala_ctl_direct_require_env：驗證直接部署所需的設定，失敗時退出 2。
# thala_ctl_config_value <點分隔鍵>：從目前部署的 daemon 設定讀取值。
# thala_ctl_direct_systemctl <參數...>：以 user 層 systemctl 執行。
thala_ctl_is_direct() { [[ "${THALA_DEPLOYMENT:-container}" == direct ]]; }

thala_ctl_direct_require_env() {
  local name
  for name in THALA_HOST_ROOT THALA_DIRECT_RUNTIMES THALA_DIRECT_RUN_DIR THALA_DIRECT_CONFIG; do
    [[ "${!name:-}" == /* ]] || thala_ctl_usage "${name} 必須為絕對路徑"
  done
  [[ -f "$THALA_DIRECT_CONFIG" ]] || thala_ctl_usage "THALA_DIRECT_CONFIG 必須為一般檔"
  [[ "${THALA_DIRECT_UNIT:-}" =~ ^thala-[a-z0-9][a-z0-9-]{0,31}\.service$ ]] || thala_ctl_usage "THALA_DIRECT_UNIT 無效"
}

thala_ctl_config_path() {
  if thala_ctl_is_direct; then printf '%s\n' "${THALA_DIRECT_CONFIG:-}"; else printf '%s\n' "${THALA_HOST_ROOT:-}/config/daemon.json"; fi
}

thala_ctl_config_value() {
  python3 -I - "$(thala_ctl_config_path)" "$1" <<'PY'
import json, sys
try:
    with open(sys.argv[1], encoding="utf-8") as f:
        value = json.load(f)
    for key in sys.argv[2].split('.'):
        value = value[key]
    if not isinstance(value, str) or not value:
        raise ValueError()
    print(value)
except (OSError, ValueError, KeyError, TypeError):
    raise SystemExit(1)
PY
}

thala_ctl_direct_systemctl() { systemctl --user "$@"; }
