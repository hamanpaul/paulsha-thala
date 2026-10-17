thala_ctl_build() {
  local tag="${THALA_IMAGE:-}" target="${THALA_IMAGE_TARGET:-prod}"
  while (($# > 0)); do
    case "$1" in
      --help|-h)
        printf 'OK build [--tag T]：乾淨工作樹、vendor sha256、注入 THALA_BUILD_SOURCE_TREE\n'
        return 0
        ;;
      --tag)
        shift
        tag="${1:-}"
        [[ -n "$tag" ]] || thala_ctl_usage "build --tag 需要 tag"
        ;;
      *) thala_ctl_usage "build 未知參數 $1" ;;
    esac
    shift
  done
  [[ -n "$tag" ]] || thala_ctl_usage "build 需要 --tag 或 THALA_IMAGE"
  thala_ctl_disk_guard_check
  local repo_root tree
  repo_root="$(cd "$THALA_CTL_DIR/../.." && pwd)"
  if [[ -n "$(git -C "$repo_root" status --porcelain)" ]]; then
    thala_ctl_refused "工作樹不乾淨"
  fi
  if [[ -f "$repo_root/docker/vendor/SHA256SUMS" ]]; then
    (cd "$repo_root/docker/vendor" && sha256sum -c SHA256SUMS) || thala_ctl_failed "vendor sha256 不符"
  fi
  tree="$(git -C "$repo_root" rev-parse 'HEAD^{tree}')"
  THALA_BUILD_SOURCE_TREE="$tree" "$repo_root/docker/build.sh" --target "$target" --tag "$tag"
  local release
  release="$(docker image inspect --format '{{ index .Config.Labels "org.opencontainers.image.revision" }}' "$tag" 2>/dev/null || true)"
  [[ -n "$release" && "$release" != "<no value>" ]] || release="$tree"
  thala_ctl_ok "image=${tag} source=${tree} release=${release}"
}
