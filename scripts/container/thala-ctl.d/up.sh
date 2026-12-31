thala_ctl_refuse_9p() {
  local fstype="${THALA_HOST_ROOT_FSTYPE:-}"
  if [[ -z "$fstype" && -n "${THALA_HOST_ROOT:-}" ]]; then
    fstype="$(findmnt -n -o FSTYPE --target "$THALA_HOST_ROOT" 2>/dev/null || true)"
  fi
  if [[ "$fstype" == "9p" ]]; then
    thala_ctl_refused "THALA_HOST_ROOT 在 9p 上"
  fi
}

thala_ctl_refuse_test_image() {
  thala_ctl_require THALA_IMAGE
  local flavor
  flavor="$(docker image inspect --format '{{ index .Config.Labels "thala.flavor" }}' "$THALA_IMAGE" 2>/dev/null || true)"
  if [[ "$flavor" == "ci-test" && -z "${THALA_CONTAINER_TEST_IMAGE:-}" ]]; then
    thala_ctl_refused "image label thala.flavor=ci-test"
  fi
}

thala_ctl_volume_label() {
  docker volume inspect --format '{{ index .Labels "thala.installer-run" }}' "$1" 2>/dev/null || true
}

thala_ctl_wait_healthy() {
  local timeout="${THALA_HEALTH_TIMEOUT_SECS:-120}" deadline status
  deadline=$((SECONDS + timeout))
  while (( SECONDS <= deadline )); do
    status="$(docker inspect --format '{{if .State.Health}}{{.State.Health.Status}}{{else}}none{{end}}' "$THALA_CONTAINER" 2>/dev/null || true)"
    if [[ "$status" == "healthy" ]]; then
      return 0
    fi
    if (( SECONDS >= deadline )); then
      break
    fi
    sleep 1
  done
  thala_ctl_timeout "等待 healthy 逾時"
}

thala_ctl_up_body() {
  local mode="" intake=0 run_label="" expect=""
  while (($# > 0)); do
    case "$1" in
      --fresh) mode=fresh ;;
      --resume-fresh) mode=resume ;;
      --intake-closed) intake=1 ;;
      --installer-run)
        shift
        run_label="${1:-}"
        [[ -n "$run_label" ]] || thala_ctl_usage "up --installer-run 需要 id"
        ;;
      --expect-volume-key)
        shift
        expect="${1:-}"
        [[ -n "$expect" ]] || thala_ctl_usage "up --expect-volume-key 需要 key"
        ;;
      *) thala_ctl_usage "up 未知參數 $1" ;;
    esac
    shift
  done
  if [[ -z "$mode" ]]; then
    thala_ctl_usage "up 需要 --fresh 或 --resume-fresh"
  fi
  : "$intake"
  thala_ctl_require THALA_HOST_ROOT
  thala_ctl_require THALA_IMAGE
  thala_ctl_preflight_check
  thala_ctl_disk_guard_check
  thala_ctl_refuse_9p
  thala_ctl_refuse_test_image
  if [[ -z "$run_label" ]]; then
    run_label="manual-$(date +%s)"
  fi
  local volume exists label
  if [[ "$mode" == "fresh" ]]; then
    if docker inspect "$THALA_CONTAINER" >/dev/null 2>&1; then
      thala_ctl_refused "容器已存在"
    fi
    while IFS= read -r volume; do
      if docker volume inspect "$volume" >/dev/null 2>&1; then
        thala_ctl_refused "volume ${volume} 已存在"
      fi
    done < <(thala_ctl_volumes)
  else
    if docker inspect "$THALA_CONTAINER" >/dev/null 2>&1; then
      label="$(docker inspect --format '{{ index .Config.Labels "thala.installer-run" }}' "$THALA_CONTAINER")"
      if [[ "$label" != "$run_label" ]]; then
        thala_ctl_refused "容器 installer-run label 不符"
      fi
      local image_id container_image
      image_id="$(docker image inspect --format '{{.Id}}' "$THALA_IMAGE")"
      container_image="$(docker inspect --format '{{.Image}}' "$THALA_CONTAINER")"
      if [[ "$image_id" != "$container_image" ]]; then
        thala_ctl_refused "容器 image 與 THALA_IMAGE 不同"
      fi
    fi
    while IFS= read -r volume; do
      if docker volume inspect "$volume" >/dev/null 2>&1; then
        label="$(thala_ctl_volume_label "$volume")"
        if [[ "$label" != "$run_label" ]]; then
          thala_ctl_refused "volume ${volume} 的 installer-run label 不符"
        fi
      fi
    done < <(thala_ctl_volumes)
    if [[ -n "$expect" ]]; then
      local parsed key
      parsed="$(thala_ctl_read_volume_key)" || thala_ctl_failed "無法讀取 volume-set key"
      key="$(printf '%s\n' "$parsed" | sed -n '1p')"
      if [[ "$key" != "$expect" ]]; then
        thala_ctl_refused "volume-set key 不符"
      fi
    fi
  fi
  while IFS= read -r volume; do
    if ! docker volume inspect "$volume" >/dev/null 2>&1; then
      docker volume create --label "thala.installer-run=${run_label}" "$volume" >/dev/null
    fi
  done < <(thala_ctl_volumes)
  for volume in skills config monitor-consumer; do thala_ctl_stable_dir "$THALA_HOST_ROOT/$volume"; done
  thala_ctl_stable_dir "$THALA_HOST_ROOT/creds" 0700
  chmod 0700 "$THALA_HOST_ROOT/creds"
  if docker inspect "$THALA_CONTAINER" >/dev/null 2>&1; then
    if ! thala_ctl_container_running; then
      docker start "$THALA_CONTAINER" >/dev/null
    fi
  else
    thala_ctl_run_args
    thala_ctl_mount_args
    docker run -d --name "$THALA_CONTAINER" \
      --restart unless-stopped \
      --label "thala.installer-run=${run_label}" \
      "${THALA_CTL_RUN_ARGS[@]}" \
      "${THALA_CTL_MOUNT_ARGS[@]}" \
      "$THALA_IMAGE" >/dev/null
  fi
  thala_ctl_wait_healthy
  local parsed key state
  parsed="$(thala_ctl_read_volume_key)" || thala_ctl_failed "容器已啟動但讀不到 volume-set key"
  key="$(printf '%s\n' "$parsed" | sed -n '1p')"
  state="$(printf '%s\n' "$parsed" | sed -n '2p')"
  if [[ -n "$expect" && "$key" != "$expect" ]]; then
    thala_ctl_refused "volume-set key 不符"
  fi
  thala_ctl_ok "container=${THALA_CONTAINER} volume_set=${key} state=${state}"
}

thala_ctl_up() {
  if [[ "${1:-}" == "--help" || "${1:-}" == "-h" ]]; then
    printf 'OK up --fresh|--resume-fresh [--intake-closed] [--installer-run ID] [--expect-volume-key KEY]\n'
    return 0
  fi
  thala_ctl_up_body "$@"
}

thala_ctl_restart() {
  if [[ "${1:-}" == "--help" || "${1:-}" == "-h" ]]; then
    printf 'OK restart [--crash]\n'
    return 0
  fi
  local crash=()
  if [[ "${1:-}" == "--crash" ]]; then
    crash=(--crash)
  elif (($# > 0)); then
    thala_ctl_usage "restart 未知參數 $1"
  fi
  thala_ctl_down "${crash[@]+"${crash[@]}"}"
  local label
  label="$(docker inspect --format '{{ index .Config.Labels "thala.installer-run" }}' "$THALA_CONTAINER" 2>/dev/null || true)"
  if [[ -n "$label" ]]; then
    thala_ctl_up --resume-fresh --installer-run "$label"
  else
    thala_ctl_up --resume-fresh
  fi
}

# 首次直接部署的各步驟各自可重跑；不覆寫既有設定或 unit。
thala_ctl_direct_up_bootstrap() {
  local current build script instance
  if [[ ! -e "$THALA_DIRECT_RUNTIMES/current" && ! -L "$THALA_DIRECT_RUNTIMES/current" ]]; then
    [[ -n "${THALA_IMAGE:-}" ]] || thala_ctl_refused "缺少 THALA_IMAGE，無法匯出 runtime"
    build="$(thala_ctl_runtime_export "$THALA_IMAGE")" || thala_ctl_failed "runtime 匯出失敗"
    thala_ctl_runtime_switch "$build" >/dev/null || thala_ctl_failed "runtime 切換失敗"
  else
    current="$(thala_ctl_runtime_current)" || thala_ctl_refused "current runtime 無效"
    if [[ -n "${THALA_IMAGE:-}" ]]; then
      build="$(thala_ctl_runtime_build_id "$THALA_IMAGE")" || thala_ctl_failed "無法讀取 image build-id"
      [[ "$current" == "$build" ]] || thala_ctl_refused "runtime 與 THALA_IMAGE 不同；換版請用 upgrade-runtime"
    fi
  fi
  local repos
  local -a dirs=()
  repos="$(thala_ctl_direct_repo_dirs)" || thala_ctl_refused "repo 設定或目錄不符合隔離條件"
  [[ -z "$repos" ]] || mapfile -t dirs <<< "$repos"
  python3 -I - "$THALA_DIRECT_CONFIG" "${dirs[@]}" <<'PYCODE' || thala_ctl_refused "S 目錄無效或無法建立"
import json, os, stat, sys
os.umask(0o077)
try:
    with open(sys.argv[1], encoding='utf-8') as f:
        config = json.load(f)
    paths = config['paths']
    state = paths['state_dir']
    def prepare(path, *, checkout=False):
        if not isinstance(path, str) or not os.path.isabs(path):
            raise ValueError('目錄必須是絕對路徑')
        os.makedirs(path, mode=0o700, exist_ok=True)
        if checkout:
            # 舊版種入把根目錄設為 0755。只收緊已確認由目前帳號擁有的目錄。
            fd = os.open(path, os.O_RDONLY | os.O_DIRECTORY | os.O_NOFOLLOW)
            try:
                info = os.fstat(fd)
                if info.st_uid != os.geteuid():
                    raise ValueError('repo 目錄擁有者不符')
                if info.st_mode & 0o077:
                    os.fchmod(fd, 0o700)
            finally:
                os.close(fd)
            return
        info = os.stat(path, follow_symlinks=False)
        if not stat.S_ISDIR(info.st_mode) or info.st_uid != os.geteuid() or info.st_mode & 0o077:
            raise ValueError('目錄擁有者或權限不符')
    for path in (state, os.path.join(state, 'backups'), paths['credential_source_dir'],
                 paths['runtime_root'], paths['release_root']):
        prepare(path)
    for path in sys.argv[2:]:
        try:
            prepare(path, checkout='repos' in config)
        except (OSError, ValueError) as error:
            if 'repos' not in config:
                raise
            print(f'repo 目錄無法建立，略過：{error}', file=sys.stderr)
except (OSError, ValueError, KeyError, TypeError) as e:
    print(str(e), file=sys.stderr)
    raise SystemExit(1)
PYCODE
  if ! thala_ctl_direct_systemctl cat "$THALA_DIRECT_UNIT" >/dev/null 2>&1; then
    instance="${THALA_DIRECT_UNIT#thala-}"
    instance="${instance%.service}"
    script="$(thala_ctl_direct_unit_script)" || thala_ctl_failed "無法定位 unit 安裝腳本"
    python3 -I "$script" install --instance "$instance" --runtimes-dir "$THALA_DIRECT_RUNTIMES" --config "$THALA_DIRECT_CONFIG" --enable || thala_ctl_failed "unit 安裝失敗"
  fi
}

thala_ctl_direct_up() {
  if [[ "${1:-}" == --help || "${1:-}" == -h ]]; then
    printf 'OK up --fresh|--resume-fresh [--intake-closed] [--installer-run ID] [--expect-volume-key KEY]\n'
    return 0
  fi
  local mode="" run_label="" expect="" state_dir state_db marker parsed key state active=0
  while (($#)); do
    case "$1" in
      --fresh|--resume-fresh)
        [[ -z "$mode" ]] || thala_ctl_usage "up 只能指定一種模式"
        mode="$1" ;;
      --intake-closed) ;;
      --installer-run|--expect-volume-key)
        local option="$1"
        shift
        [[ -n "${1:-}" ]] || thala_ctl_usage "up ${option} 需要值"
        if [[ "$option" == --installer-run ]]; then run_label="$1"; else expect="$1"; fi ;;
      *) thala_ctl_usage "up 未知參數 $1" ;;
    esac
    shift
  done
  [[ -n "$mode" ]] || thala_ctl_usage "up 需要 --fresh 或 --resume-fresh"
  # 沒有識別時，之後的 --resume-fresh、重啟與升級都會被拒絕。
  [[ "$mode" != --fresh || -n "$run_label" ]] || run_label="manual-$(date +%s)"
  [[ "$mode" != --fresh ]] || thala_ctl_direct_up_bootstrap
  thala_ctl_direct_systemctl cat "$THALA_DIRECT_UNIT" >/dev/null 2>&1 || thala_ctl_refused "unit 尚未安裝；首次安裝請使用 up --fresh（a4ctl-boot）或 scripts/direct/user-unit.py install"
  thala_ctl_direct_preflight_check
  thala_ctl_disk_guard_check
  state_dir="$(thala_ctl_config_value paths.state_dir)" || thala_ctl_failed "無法讀取 state 目錄"
  state_db="$(thala_ctl_config_value paths.state_db)" || thala_ctl_failed "無法讀取 state database 路徑"
  marker="$state_dir/volume-set.json"
  if thala_ctl_direct_systemctl is-active --quiet "$THALA_DIRECT_UNIT"; then active=1; fi
  if [[ "$mode" == --fresh ]]; then
    [[ ! -e "$state_db" && ! -e "$marker" && "$active" == 0 ]] || thala_ctl_refused "部署已有狀態或 unit 已啟動"
  else
    if [[ ! -e "$THALA_HOST_ROOT/installer-run" && ( -e "$state_db" || -e "$marker" || -n "$run_label" ) ]]; then
      thala_ctl_refused "installer-run 不存在"
    fi
    if [[ -n "$run_label" ]]; then
      [[ "$(cat -- "$THALA_HOST_ROOT/installer-run")" == "$run_label" ]] || thala_ctl_refused "installer-run 不符"
    fi
    if [[ -n "$expect" && -e "$marker" ]]; then
      parsed="$(thala_ctl_read_volume_key)" || thala_ctl_failed "無法讀取 volume-set key"
      key="$(printf '%s\n' "$parsed" | sed -n '1p')"
      [[ "$key" == "$expect" ]] || thala_ctl_refused "volume-set key 不符"
    fi
  fi
  if [[ "$mode" == --fresh && -n "$run_label" ]]; then
    local temp
    temp="$(mktemp "$THALA_HOST_ROOT/.installer-run.XXXXXX")" || thala_ctl_failed "無法建立 installer-run 暫存檔"
    if ! (umask 077; printf '%s\n' "$run_label" > "$temp" && chmod 0600 "$temp" && mv -f -- "$temp" "$THALA_HOST_ROOT/installer-run"); then
      rm -f -- "$temp"
      thala_ctl_failed "無法寫入 installer-run"
    fi
  fi
  if (( ! active )); then
    thala_ctl_direct_systemctl start "$THALA_DIRECT_UNIT" || thala_ctl_failed "無法啟動 unit"
  fi
  local timeout="${THALA_HEALTH_TIMEOUT_SECS:-120}" deadline status
  [[ "$timeout" =~ ^[0-9]+$ ]] || thala_ctl_usage "健康等待時間無效"
  deadline=$((SECONDS + timeout))
  while :; do
    status=0
    thala_ctl_exec_raw health >/dev/null 2>&1 || status=$?
    if [[ "$status" == 0 || "$status" == 2 ]]; then break; fi
    (( SECONDS < deadline )) || thala_ctl_timeout "等待 health 逾時"
    sleep 1
  done
  parsed="$(thala_ctl_read_volume_key)" || thala_ctl_failed "unit 已啟動但讀不到 volume-set key"
  key="$(printf '%s\n' "$parsed" | sed -n '1p')"
  state="$(printf '%s\n' "$parsed" | sed -n '2p')"
  [[ -z "$expect" || "$key" == "$expect" ]] || thala_ctl_refused "volume-set key 不符"
  thala_ctl_ok "unit=${THALA_DIRECT_UNIT} volume_set=${key} state=${state}"
}

thala_ctl_direct_restart() {
  if [[ "${1:-}" == --help || "${1:-}" == -h ]]; then
    printf 'OK restart [--crash]\n'
    return 0
  fi
  local crash=()
  if [[ "${1:-}" == --crash && $# == 1 ]]; then crash=(--crash)
  elif (($#)); then thala_ctl_usage "restart 未知參數 $1"; fi
  thala_ctl_direct_down "${crash[@]}"
  if [[ -f "$THALA_HOST_ROOT/installer-run" ]]; then
    thala_ctl_direct_up --resume-fresh --installer-run "$(cat -- "$THALA_HOST_ROOT/installer-run")"
  else
    thala_ctl_direct_up --resume-fresh
  fi
}
