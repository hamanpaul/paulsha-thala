# 直接部署共用介面：
# thala_ctl_is_direct：判斷目前是否為直接部署。
# thala_ctl_direct_require_env：驗證直接部署所需的設定，失敗時退出 2。
# thala_ctl_config_value <點分隔鍵>：從目前部署的 daemon 設定讀取值。
# thala_ctl_direct_systemctl <參數...>：以 user 層 systemctl 執行。
# thala_ctl_direct_export_script：印出匯出腳本路徑，成功回傳 0。
# thala_ctl_runtime_build_id <image>：印出映像 build-id；失敗回傳非 0。
# thala_ctl_runtime_export <image>：匯出並印出 build-id；失敗回傳非 0。
# thala_ctl_runtime_current：印出 current 的相對目標；無效時回傳非 0。
# thala_ctl_runtime_validate <build-id>：驗證匯出所需檔案；失敗回傳非 0。
# thala_ctl_runtime_switch <build-id>：印出先前目標，回傳切換腳本的退出碼。
# thala_ctl_runtime_builtin_release <build-id>：印出 release；無效時回傳非 0。
# thala_ctl_runtime_upgrade_record write <previous_runtime> <runtime> <image> <image_id> <backup> <previous_release> <drain_owned> <drain_opened_seq> <force> <created_unix>：前六項為字串，drain_owned、force 為 true／false，序號及時間為非負整數。
# thala_ctl_runtime_upgrade_record get <欄位>：僅接受上述十個欄位；不存在、格式錯誤或缺欄位回傳非 0。
# thala_ctl_runtime_upgrade_record consume：封存紀錄，成功回傳 0；檔案不存在或封存失敗回傳非 0。
# 單一帳號容器沿用同一套布局與流程，差異集中在 shared.sh。
thala_ctl_is_direct() { [[ "${THALA_DEPLOYMENT:-container}" == direct ]] || thala_ctl_is_shared; }

thala_ctl_direct_require_env() {
  local name
  for name in THALA_HOST_ROOT THALA_DIRECT_RUNTIMES THALA_DIRECT_RUN_DIR THALA_DIRECT_CONFIG; do
    [[ "${!name:-}" == /* ]] || thala_ctl_usage "${name} 必須為絕對路徑"
  done
  [[ -f "$THALA_DIRECT_CONFIG" ]] || thala_ctl_usage "THALA_DIRECT_CONFIG 必須為一般檔；請先執行 python3 -I docker/generate-default-config.py <harness 目錄> <C/daemon.json> --same-uid-root S --same-uid-run R --managed-release --program-prefix P/current --docker-api-reachable-ack，並加上部署選項"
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

thala_ctl_direct_systemctl() {
  if thala_ctl_is_shared; then thala_ctl_shared_systemctl "$@"; else systemctl --user "$@"; fi
}

# 直接部署在主機執行程式；單一帳號容器在執行中的容器內執行，已停止時改用一次性容器。
thala_ctl_direct_program() {
  if ! thala_ctl_is_shared; then "$@"; return; fi
  if thala_ctl_container_running; then docker exec "$(thala_ctl_shared_name)" "$@"; else thala_ctl_shared_run '' "$@"; fi
}

thala_ctl_direct_export_script() {
  if [[ -n "${THALA_DIRECT_EXPORT_SCRIPT:-}" ]]; then
    printf '%s\n' "$THALA_DIRECT_EXPORT_SCRIPT"
  else
    printf '%s/../../direct/export-runtime.py\n' "$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd)"
  fi
}

thala_ctl_direct_unit_script() {
  if [[ -n "${THALA_DIRECT_UNIT_SCRIPT:-}" ]]; then
    printf '%s\n' "$THALA_DIRECT_UNIT_SCRIPT"
  else
    printf '%s/../../direct/user-unit.py\n' "$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd)"
  fi
}

thala_ctl_runtime_build_id() {
  local id
  id=$(docker image inspect --format '{{.Id}}' "$1") || return
  [[ "$id" =~ ^sha256:([0-9a-f]{64})$ ]] || { echo 'image Id 格式不符' >&2; return 1; }
  printf 'img-%s\n' "${BASH_REMATCH[1]:0:16}"
}

thala_ctl_runtime_export() {
  local id build output script
  id=$(docker image inspect --format '{{.Id}}' "$1") || return
  [[ "$id" =~ ^sha256:([0-9a-f]{64})$ ]] || { echo 'image Id 格式不符' >&2; return 1; }
  build="img-${BASH_REMATCH[1]:0:16}"
  if thala_ctl_is_shared; then
    thala_ctl_shared_export "$id" "$build" && printf '%s\n' "$build"
    return
  fi
  script=$(thala_ctl_direct_export_script) || return
  # 保留結尾換行，才能檢查完整 stdout。
  output=$(python3 -I "$script" export --image "$1" --runtimes-dir "$THALA_DIRECT_RUNTIMES"; rc=$?; printf '\001'; exit "$rc") || return
  output=${output%$'\001'}
  [[ "$output" == *$'\n' && "${output%$'\n'}" != *$'\n'* && "${output%$'\n'}" != */ ]] || { echo '匯出 stdout 必須恰好一行路徑' >&2; return 1; }
  output=${output%$'\n'}
  [[ "${output##*/}" == "$build" ]] || { echo '匯出路徑的 build-id 不符' >&2; return 1; }
  python3 -I - "$THALA_DIRECT_RUNTIMES/$build/export.json" "$id" <<'PYCODE' || return
import json, sys
try:
    with open(sys.argv[1], encoding='utf-8') as f:
        assert json.load(f)['Id'] == sys.argv[2]
except (OSError, ValueError, KeyError, TypeError, AssertionError):
    print('export.json 的 Id 不符或無法讀取', file=sys.stderr)
    raise SystemExit(1)
PYCODE
  printf '%s\n' "$build"
}

thala_ctl_runtime_current() {
  local target
  [[ -L "$THALA_DIRECT_RUNTIMES/current" ]] || return 1
  target=$(readlink -- "$THALA_DIRECT_RUNTIMES/current") || return
  [[ -n "$target" && "$target" != */* && "$target" != . && "$target" != .. ]] || return 1
  printf '%s\n' "$target"
}

thala_ctl_runtime_validate() {
  local dir="$THALA_DIRECT_RUNTIMES/$1" file
  local -a programs=(thala/bin/thala thala/bin/thala-core)
  [[ "$1" =~ ^img-[0-9a-f]{16}$ ]] || return 1
  if thala_ctl_is_shared; then
    programs=()
    docker image inspect "$(thala_ctl_shared_image "$1")" >/dev/null 2>&1 || return 1
  fi
  for file in export.json "${programs[@]}" thala/builtin-release/manifest.json thala/harness-versions.json; do
    [[ -f "$dir/$file" ]] || return 1
  done
  python3 -I - "$dir/export.json" <<'PYCODE'
import json, sys
try:
    with open(sys.argv[1], encoding='utf-8') as f:
        json.load(f)
except (OSError, ValueError):
    raise SystemExit(1)
PYCODE
}

thala_ctl_runtime_switch() {
  local script
  script=$(thala_ctl_direct_export_script) || return
  python3 -I "$script" switch-current --runtimes-dir "$THALA_DIRECT_RUNTIMES" "$1"
}

thala_ctl_runtime_builtin_release() {
  [[ "$1" =~ ^img-[0-9a-f]{16}$ ]] || return 1
  python3 -I - "$THALA_DIRECT_RUNTIMES/$1/thala/builtin-release/manifest.json" <<'PYCODE'
import json, re, sys
try:
    with open(sys.argv[1], encoding='utf-8') as f:
        release = json.load(f)['release']
    if not isinstance(release, str) or not re.fullmatch(r'[0-9a-f]{16}', release):
        raise ValueError()
    print(release)
except (OSError, ValueError, KeyError, TypeError):
    raise SystemExit(1)
PYCODE
}

# 升級紀錄保存在設定檔旁。單一帳號容器會掛載設定目錄，改放在 job 碰不到的上一層。
thala_ctl_runtime_record_directory() {
  if thala_ctl_is_shared; then printf '%s\n' "$THALA_HOST_ROOT"; else dirname -- "${THALA_DIRECT_CONFIG:?}"; fi
}

# 升級、退回與清理不可同時進行。鎖在命令結束時釋放。
thala_ctl_runtime_lock() {
  exec 8>"$(thala_ctl_runtime_record_directory)/.runtime.lock" && flock -n 8
}

thala_ctl_runtime_upgrade_record() {
  python3 -I - "$(thala_ctl_runtime_record_directory)/ctl.env" "$@" <<'PYCODE'
import datetime, json, os, sys, tempfile

config, *args = sys.argv[1:]
path = os.path.join(os.path.dirname(config), 'runtime-upgrade.json')
keys = ('previous_runtime', 'runtime', 'image', 'image_id', 'backup',
        'previous_release', 'drain_owned', 'drain_opened_seq', 'force', 'created_unix')
tmp = None
try:
    if args[0] == 'write' and len(args) == 11:
        values = args[1:]
        for i in (6, 8):
            if values[i] not in ('true', 'false'):
                raise ValueError('無效的布林值')
            values[i] = values[i] == 'true'
        for i in (7, 9):
            if not values[i].isascii() or not values[i].isdigit():
                raise ValueError('無效的整數')
            values[i] = int(values[i])
        fd, tmp = tempfile.mkstemp(prefix='.runtime-upgrade.', dir=os.path.dirname(path))
        with os.fdopen(fd, 'w', encoding='utf-8') as f:
            os.fchmod(f.fileno(), 0o600)
            json.dump(dict(zip(keys, values)), f, ensure_ascii=False, indent=2)
            f.write('\n')
        os.replace(tmp, path)
        tmp = None
    elif args[0] == 'get' and len(args) == 2 and args[1] in keys:
        with open(path, encoding='utf-8') as f:
            record = json.load(f)
        if not isinstance(record, dict) or any(k not in record for k in keys):
            raise ValueError('紀錄缺少欄位')
        for i, key in enumerate(keys):
            value = record[key]
            if (i < 6 and not isinstance(value, str) or
                i in (6, 8) and type(value) is not bool or
                i in (7, 9) and (type(value) is not int or value < 0)):
                raise ValueError('紀錄欄位型別錯誤')
        value = record[args[1]]
        print(str(value).lower() if isinstance(value, bool) else value)
    elif args == ['consume']:
        stamp = datetime.datetime.now(datetime.timezone.utc).strftime('%Y%m%dT%H%M%S%fZ')
        destination = os.path.join(os.path.dirname(path), 'runtime-upgrade.rolled-back-' + stamp + '.json')
        os.rename(path, destination)
    else:
        raise ValueError('無效的升級紀錄操作')
except (OSError, ValueError, TypeError, IndexError) as e:
    print(str(e), file=sys.stderr)
    raise SystemExit(1)
finally:
    if tmp is not None:
        try:
            os.unlink(tmp)
        except FileNotFoundError:
            pass
PYCODE
}

# 以共同期限限制 systemctl；逾時不能再開始新的查詢。
thala_ctl_direct_systemctl_until() {
  local remaining=$((stop_deadline - SECONDS))
  (( remaining > 0 )) || return 1
  if thala_ctl_is_shared; then thala_ctl_shared_systemctl "$@"; return; fi
  timeout --kill-after=1s "${remaining}s" systemctl --user "$@"
}

# 等待 unit 停止且其 cgroup 不再有行程，供停止、升級及退回共用。
thala_ctl_direct_wait_stopped() {
  local timeout="${THALA_STOP_TIMEOUT_SECS:-120}" state group processes root="${THALA_TEST_CGROUP_ROOT:-/sys/fs/cgroup}"
  [[ "$timeout" =~ ^[0-9]+$ ]] || return 1
  local stop_deadline="${stop_deadline:-$((SECONDS + timeout))}"
  while :; do
    state="$(thala_ctl_direct_systemctl_until show -p ActiveState --value "$THALA_DIRECT_UNIT")" || return 1
    group="$(thala_ctl_direct_systemctl_until show -p ControlGroup --value "$THALA_DIRECT_UNIT")" || return 1
    if [[ "$state" != active && "$state" != deactivating && -n "$state" ]]; then
      if [[ -z "$group" ]]; then return 0; fi
      if [[ "$group" == /* && "$group" != *..* ]]; then
        if [[ ! -d "$root$group" ]]; then return 0; fi
        processes="$(cat -- "$root$group/cgroup.procs")" || return 1
        [[ -z "$processes" ]] && return 0
      fi
    fi
    (( SECONDS < stop_deadline )) || return 1
    sleep 1
  done
}
