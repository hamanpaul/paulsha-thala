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
  local repo_name bundle=0
  repo_name="$(basename "$source")"
  repo_name="${repo_name%.git}"
  repo_name="${repo_name%.bundle}"
  [[ -n "$repo_name" && "$repo_name" != "/" && "$repo_name" != "." ]] || thala_ctl_usage "無法從來源得到 repo 名稱"
  local -a mounts=(--mount type=volume,src=thala-git,dst=/git)
  local -a net=()
  if [[ -f "$source" ]]; then
    bundle=1
    mounts+=(--mount "type=bind,src=${source},dst=/bundle,readonly")
    net=(--network none)
  elif [[ -n "${THALA_DOCKER_NETWORK:-}" ]]; then
    net=(--network "$THALA_DOCKER_NETWORK")
  fi
  local out="" status=0
  out="$(docker run --rm -i --entrypoint bash "${net[@]+"${net[@]}"}" "${mounts[@]}" "$THALA_IMAGE" -s -- "$repo_name" "$if_same" "$bundle" "$source" <<'SH'
set -eu
repo="$1"
if_same="$2"
bundle="$3"
remote="$4"
dest="/git/$repo"
if [ -e "$dest" ]; then
  if [ "$if_same" != 1 ]; then
    echo REFUSED
    exit 3
  fi
  existing="$(git -C "$dest" rev-parse HEAD)"
  if [ "$bundle" = 1 ]; then
    wanted="$(git bundle list-heads /bundle | awk 'NR==1 { print $1 }')"
  else
    wanted="$(git ls-remote "$remote" HEAD | awk 'NR==1 { print $1 }')"
  fi
  if [ "$existing" = "$wanted" ] && [ -n "$existing" ]; then
    echo SAME
    exit 0
  fi
  echo REFUSED
  exit 3
fi
mkdir -p /git
if [ "$bundle" = 1 ]; then
  git clone /bundle "$dest"
else
  git clone "$remote" "$dest"
fi
echo CLONED
SH
)" || status=$?
  if (( status == 3 )); then
    thala_ctl_refused "repo 已存在且 HEAD 不同"
  fi
  if (( status != 0 )); then
    thala_ctl_failed "seed-repo 失敗"
  fi
  thala_ctl_ok "repo=${repo_name}"
}
