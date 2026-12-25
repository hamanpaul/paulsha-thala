thala_ctl_seed_repo() {
  local if_same=0 source=""
  while (($# > 0)); do
    case "$1" in
      --help|-h)
        printf 'OK seed-repo <url|bundle> [--if-same]\n'
        return 0
        ;;
      --if-same) if_same=1 ;;
      --*) thala_ctl_usage "seed-repo 未知參數 $1" ;;
      *)
        if [[ -n "$source" ]]; then
          thala_ctl_usage "seed-repo 只接受一個來源"
        fi
        source="$1"
        ;;
    esac
    shift
  done
  [[ -n "$source" ]] || thala_ctl_usage "seed-repo 需要 url 或 bundle"
  thala_ctl_require THALA_IMAGE
  thala_ctl_require THALA_HOST_ROOT
  docker volume inspect thala-git >/dev/null 2>&1 || thala_ctl_refused "git volume 不存在"
  thala_ctl_stable_dir "$THALA_HOST_ROOT/config"
  local bundle=0
  local -a mounts=(--mount type=volume,src=thala-git,dst=/git
    --mount "type=bind,src=${THALA_HOST_ROOT}/config,dst=/etc/thala,readonly")
  local -a net=()
  if [[ -f "$source" ]]; then
    bundle=1
    source="$(realpath -- "$source")"
    mounts+=(--mount "type=bind,src=${source},dst=/bundle,readonly")
    net=(--network none)
  elif [[ -n "${THALA_DOCKER_NETWORK:-}" ]]; then
    net=(--network "$THALA_DOCKER_NETWORK")
  fi
  local out="" status=0
  out="$(docker run --rm -i --entrypoint python3 "${net[@]+"${net[@]}"}" "${mounts[@]}" "$THALA_IMAGE" - "$if_same" "$bundle" "$source" 2>&1 < "$(dirname -- "${BASH_SOURCE[0]}")/seed-repo.py"
)" || status=$?
  if (( status == 3 )); then
    thala_ctl_refused "repo 已存在且 HEAD 不同"
  fi
  if (( status != 0 )); then
    thala_ctl_failed "seed-repo 失敗"
  fi
  thala_ctl_ok "$out"
}

thala_ctl_direct_seed_repo() {
  local if_same=0 source="" bundle=0 out="" status=0
  while (($# > 0)); do
    case "$1" in
      --help|-h) printf 'OK seed-repo <url|bundle> [--if-same]\n'; return 0 ;;
      --if-same) if_same=1 ;;
      --*) thala_ctl_usage "seed-repo 未知參數 $1" ;;
      *) [[ -z "$source" ]] || thala_ctl_usage "seed-repo 只接受一個來源"; source="$1" ;;
    esac
    shift
  done
  [[ -n "$source" ]] || thala_ctl_usage "seed-repo 需要 url 或 bundle"
  thala_ctl_direct_require_env
  [[ ! -f "$source" ]] || bundle=1
  out="$(python3 -I "$(dirname -- "${BASH_SOURCE[0]}")/seed-repo.py" "$if_same" "$bundle" "$source" "$THALA_DIRECT_CONFIG" 2>&1)" || status=$?
  if (( status == 3 )); then thala_ctl_refused "repo 已存在且 HEAD 不同"; fi
  if (( status != 0 )); then thala_ctl_failed "seed-repo 失敗"; fi
  thala_ctl_ok "$out"
}
