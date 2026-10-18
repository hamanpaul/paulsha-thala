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
  for volume in skills config; do thala_ctl_stable_dir "$THALA_HOST_ROOT/$volume"; done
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
