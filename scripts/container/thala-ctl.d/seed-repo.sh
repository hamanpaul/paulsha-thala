thala_ctl_direct_seed_repo() {
  thala_ctl_seed_repo "$@"
}

thala_ctl_seed_repo() {
  local if_same=0 source="" repo="" bundle=0 out="" status=0
  while (($# > 0)); do
    case "$1" in
      --help|-h)
        printf 'OK seed-repo <url|bundle> [--repo ID] [--if-same]\n'
        return 0
        ;;
      --if-same) if_same=1 ;;
      --repo)
        shift
        [[ -z "$repo" && -n "${1:-}" && "$1" != --* ]] || thala_ctl_usage "seed-repo 需要一個 repo 識別"
        repo="$1"
        ;;
      --*) thala_ctl_usage "seed-repo 未知參數 $1" ;;
      *)
        [[ -z "$source" ]] || thala_ctl_usage "seed-repo 只接受一個來源"
        source="$1"
        ;;
    esac
    shift
  done
  [[ -n "$source" ]] || thala_ctl_usage "seed-repo 需要 url 或 bundle"
  local program
  program="$(dirname -- "${BASH_SOURCE[0]}")/seed-repo.py"
  [[ ! -f "$source" ]] || bundle=1
  if thala_ctl_is_direct; then
    thala_ctl_direct_require_env
    out="$(python3 -I "$program" "$if_same" "$bundle" "$source" "$THALA_DIRECT_CONFIG" "$repo" 2>&1)" || status=$?
  else
    thala_ctl_require THALA_IMAGE
    thala_ctl_require THALA_HOST_ROOT
    docker volume inspect thala-git >/dev/null 2>&1 || thala_ctl_refused "git volume 不存在"
    thala_ctl_stable_dir "$THALA_HOST_ROOT/config"
    local -a mounts=(--mount type=volume,src=thala-git,dst=/git
      --mount "type=bind,src=${THALA_HOST_ROOT}/config,dst=/etc/thala,readonly")
    local -a net=()
    if (( bundle )); then
      source="$(realpath -- "$source")"
      mounts+=(--mount "type=bind,src=${source},dst=/bundle,readonly")
      net=(--network none)
    elif [[ -n "${THALA_DOCKER_NETWORK:-}" ]]; then
      net=(--network "$THALA_DOCKER_NETWORK")
    fi
    out="$(docker run --rm -i --entrypoint python3 "${net[@]+"${net[@]}"}" "${mounts[@]}" "$THALA_IMAGE" - "$if_same" "$bundle" "$source" "" "$repo" 2>&1 < "$program")" || status=$?
  fi
  case "$status" in
    0) thala_ctl_ok "$out" ;;
    3) thala_ctl_refused "repo 已存在且 HEAD 不同" ;;
    6) thala_ctl_refused "請用 --repo 指定已登記的 repo" ;;
    7) thala_ctl_refused "repo 設定或目錄不符合隔離條件" ;;
    *) thala_ctl_failed "seed-repo 失敗" ;;
  esac
}
