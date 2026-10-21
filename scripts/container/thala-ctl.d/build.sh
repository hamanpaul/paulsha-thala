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
  thala_ctl_require THALA_HOST_ROOT
  thala_ctl_disk_guard_check
  local repo_root tree
  repo_root="$(cd "$THALA_CTL_DIR/../.." && pwd)"
  if [[ -n "$(git -C "$repo_root" status --porcelain)" ]]; then
    thala_ctl_refused "工作樹不乾淨"
  fi
  if [[ -f "$repo_root/docker/vendor/SHA256SUMS" ]]; then
    (cd "$repo_root/docker/vendor" && sha256sum -c --status SHA256SUMS) || thala_ctl_failed "vendor sha256 不符"
  fi
  tree="$(git -C "$repo_root" rev-parse 'HEAD^{tree}')"
  local build_out="" release revision flavor image_id
  build_out="$(THALA_BUILD_SOURCE_TREE="$tree" "$repo_root/docker/build.sh" --target "$target" --tag "$tag" 2>&1)" \
    || { printf 'FAILED image build 失敗\n'; printf '%s\n' "$build_out" | tail -60; return 4; }
  image_id="$(docker image inspect --format '{{.Id}}' "$tag")" || thala_ctl_failed "image inspect 失敗"
  revision="$(docker image inspect --format '{{ index .Config.Labels "org.opencontainers.image.revision" }}' "$image_id")" \
    || thala_ctl_failed "image inspect 失敗"
  flavor="$(docker image inspect --format '{{ index .Config.Labels "thala.flavor" }}' "$image_id")" \
    || thala_ctl_failed "image flavor 無法讀取"
  [[ "$revision" == "$tree" && "$flavor" == "$target" ]] || thala_ctl_refused "image source 或 flavor 不符"
  release="$(docker run --rm --network none --entrypoint cat "$image_id" /opt/thala/builtin-release/image-build-id)" \
    || thala_ctl_failed "內建 release 無法讀取"
  thala_ctl_extract_installer "$image_id" "$tree" "$flavor"
  thala_ctl_ok "image=${tag} source=${tree} release=${release}"
  printf '%s\n' "$build_out"
}

thala_ctl_extract_installer() (
  local tag="$1" tree="$2" flavor="$3" tmp digest actual info
  thala_ctl_stable_dir "$THALA_HOST_ROOT/bin"
  tmp="$(mktemp "$THALA_HOST_ROOT/bin/.thala-installer.XXXXXX")"
  trap 'rm -f -- "$tmp"' EXIT
  docker run --rm --network none --entrypoint cat "$tag" /opt/thala/bin/thala-installer > "$tmp" \
    || thala_ctl_failed "installer 抽取失敗"
  digest="$(docker run --rm --network none --entrypoint sha256sum "$tag" /opt/thala/bin/thala-installer)" \
    || thala_ctl_failed "installer digest 無法讀取"
  actual="$(sha256sum "$tmp")"
  [[ "${digest%% *}" == "${actual%% *}" ]] || thala_ctl_refused "installer digest 不符"
  chmod 0700 "$tmp"
  info="$("$tmp" --build-info)" || thala_ctl_failed "host 無法執行 installer"
  python3 - "$info" "$tree" "$flavor" <<'PY' || thala_ctl_refused "installer flavor 或 source 不符"
import json, sys
info = json.loads(sys.argv[1])
expected = 'test_support' if sys.argv[3] == 'ci-test' else 'release'
raise SystemExit(0 if info['source_tree'] == sys.argv[2] and info['build_flavor'] == expected else 1)
PY
  mv -fT -- "$tmp" "$THALA_HOST_ROOT/bin/thala-installer"
)
