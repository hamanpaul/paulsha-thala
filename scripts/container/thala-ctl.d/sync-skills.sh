thala_ctl_sync_skills() {
  thala_ctl_sync_skills_to container "$@"
}

thala_ctl_direct_sync_skills() {
  thala_ctl_sync_skills_to direct "$@"
}

thala_ctl_sync_skills_to() {
  local deployment="$1"
  shift
  local src="${THALA_SKILLS_SOURCE:-}"
  while (($# > 0)); do
    case "$1" in
      --help|-h)
        printf 'OK sync-skills [--src DIR]：entry 只解一層，rsync -a 不含 -L，mv -T 切換 current\n'
        return 0
        ;;
      --src)
        shift
        src="${1:-}"
        [[ -n "$src" ]] || thala_ctl_usage "sync-skills --src 需要目錄"
        ;;
      *) thala_ctl_usage "sync-skills 未知參數 $1" ;;
    esac
    shift
  done
  thala_ctl_require THALA_HOST_ROOT
  [[ -n "$src" ]] || thala_ctl_usage "sync-skills 需要 THALA_SKILLS_SOURCE 或 --src"
  [[ -d "$src" ]] || thala_ctl_refused "skill 來源不存在"
  thala_ctl_disk_guard_check
  local root="$THALA_HOST_ROOT/skills" n=0 gen name entry target dest path num
  if [[ "$deployment" == direct ]]; then
    local skills_root
    skills_root="$(thala_ctl_config_value paths.skills_root)" || thala_ctl_refused "缺少 skills_root"
    [[ "$skills_root" == /* && "${skills_root##*/}" == current ]] || thala_ctl_refused "skills_root 必須為以 current 結尾的絕對路徑"
    root="${skills_root%/*}"
    [[ -n "$root" ]] || root=/
  fi
  thala_ctl_stable_dir "$root"
  shopt -s nullglob
  for path in "$root"/gen-*; do
    num="${path##*-}"
    if [[ "$num" =~ ^[0-9]+$ ]] && (( num > n )); then
      n=$num
    fi
  done
  shopt -u nullglob
  n=$((n + 1))
  gen="$root/gen-$n"
  mkdir "$gen"
  local failed=0
  shopt -s nullglob
  for entry in "$src"/*; do
    name="$(basename "$entry")"
    dest="$gen/$name"
    if [[ -L "$entry" ]]; then
      if target="$(readlink -f -- "$entry" 2>/dev/null)" && [[ -d "$target" ]]; then
        mkdir "$dest"
        if ! rsync -a -- "$target"/ "$dest"/; then
          failed=1
          break
        fi
      else
        ln -s ".missing/$name" "$dest"
      fi
    elif [[ -d "$entry" ]]; then
      mkdir "$dest"
      if ! rsync -a -- "$entry"/ "$dest"/; then
        failed=1
        break
      fi
    else
      if ! rsync -a -- "$entry" "$dest"; then
        failed=1
        break
      fi
    fi
  done
  shopt -u nullglob
  if (( failed )); then
    thala_ctl_failed "sync-skills 複製失敗"
  fi
  printf 'ok\n' > "$gen/.complete"
  rm -f -- "$root/current.tmp"
  ln -s "gen-$n" "$root/current.tmp"
  mv -T "$root/current.tmp" "$root/current"
  local -a gens=()
  local path
  while IFS= read -r path; do
    gens+=("$path")
  done < <(find "$root" -mindepth 1 -maxdepth 1 -type d -name 'gen-*' | sort -V)
  local count="${#gens[@]}"
  local index
  if (( count > 3 )); then
    for ((index = 0; index < count - 3; index++)); do
      rm -rf -- "${gens[$index]}"
    done
  fi
  thala_ctl_ok "generation=gen-$n"
}
