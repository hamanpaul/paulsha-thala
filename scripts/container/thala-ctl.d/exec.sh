thala_ctl_exec() {
  if [[ "${1:-}" == "--help" || "${1:-}" == "-h" ]]; then
    printf 'OK exec <thala 參數>：可執行 status --runtime、admin claims 與 submit --smoke --claim-id\n'
    printf '  暫停與恢復也可直接用 thala-ctl pause 和 thala-ctl resume，各加 --help 查看用法。\n'
    return 0
  fi
  if (($# == 0)); then
    thala_ctl_usage "exec 需要 thala 參數"
  fi
  thala_ctl_exec_mapped "$@"
}

thala_ctl_snapshot_managed_repo() {
  [[ -n "${THALA_HOST_ROOT:-}" ]] || thala_ctl_refused "缺少受管 repo 快照目錄"
  local backup_dir="$THALA_HOST_ROOT/backups" running temporary basename final git_volume
  running="$(docker inspect --format '{{.State.Running}}' "$THALA_CONTAINER" 2>/dev/null)" \
    || thala_ctl_refused "無法確認受管 repo 快照來源"
  [[ "$running" == "true" ]] || thala_ctl_refused "受管 repo 快照來源未執行"
  # volume 名稱由容器的 /git mount 讀出，不寫死 thala-git（測試容器使用 <run>-git）。
  git_volume="$(docker inspect --format '{{range .Mounts}}{{if eq .Destination "/git"}}{{.Name}}{{end}}{{end}}' \
    "$THALA_CONTAINER" 2>/dev/null)" || thala_ctl_refused "無法讀出受管 repo volume"
  [[ -n "$git_volume" ]] || thala_ctl_refused "受管 repo volume 不存在"
  docker volume inspect "$git_volume" >/dev/null 2>&1 \
    || thala_ctl_refused "受管 repo volume 不存在"
  thala_ctl_stable_dir "$backup_dir" 0700
  chmod 0700 -- "$backup_dir" || thala_ctl_refused "無法保護受管 repo 快照目錄"
  temporary="$(mktemp -- "$backup_dir/.m5-gc-readback-$(date -u +%Y%m%dT%H%M%SZ).XXXXXX")" \
    || thala_ctl_refused "無法建立受管 repo 快照"
  if ! docker exec --user 0 "$THALA_CONTAINER" sh -ec \
    'test -d /git/repo && test ! -L /git/repo && test -d /git/repo/.git && test ! -L /git/repo/.git && exec tar -C /git -czf - repo' \
    >"$temporary" 2>/dev/null; then
    rm -f -- "$temporary"
    thala_ctl_refused "受管 repo 快照失敗"
  fi
  if [[ ! -s "$temporary" ]] || ! tar -tzf "$temporary" >/dev/null 2>&1; then
    rm -f -- "$temporary"
    thala_ctl_refused "受管 repo 快照無效"
  fi
  chmod 0600 -- "$temporary" || {
    rm -f -- "$temporary"
    thala_ctl_refused "無法保護受管 repo 快照"
  }
  basename="${temporary##*/}"
  final="$backup_dir/${basename#.}.tar.gz"
  if [[ -e "$final" || -L "$final" ]] || ! mv -T -- "$temporary" "$final"; then
    rm -f -- "$temporary"
    thala_ctl_refused "無法完成受管 repo 快照"
  fi
}

thala_ctl_exec_root() {
  if [[ "${1:-}" == "--help" || "${1:-}" == "-h" ]]; then
    printf 'OK exec-root：白名單 admin init-layout --repair、volume adopt 與 m5 gc-readback\n'
    return 0
  fi
  local allowed=0
  if [[ "${1:-}" == "admin" && "${2:-}" == "init-layout" && "${3:-}" == "--repair" && $# -eq 3 ]]; then
    allowed=1
  fi
  if [[ "${1:-}" == "volume" && "${2:-}" == "adopt" ]]; then
    allowed=1
  fi
  if [[ "${1:-}" == "m5" && "${2:-}" == "gc-readback" && $# -eq 2 ]]; then
    allowed=1
  fi
  if [[ "${1:-}" == "m5" && "${2:-}" == "uid-probe" && $# -eq 2 ]]; then
    allowed=1
  fi
  if (( allowed == 0 )); then
    thala_ctl_refused "不在 exec-root 白名單"
  fi
  # thala-ctl 正式入口先完成 ops hook 並設定 THALA_OP_ID；直接呼叫此內部函式的固定 argv fixture
  # 不屬於 host CLI。所有經稽核的 host CLI 呼叫都會先快照，再進入 Core。
  if [[ "${1:-}" == "m5" && "${2:-}" == "gc-readback" && $# -eq 2 \
      && -n "${THALA_OP_ID:-}" ]]; then
    thala_ctl_snapshot_managed_repo
  fi
  local out="" status=0
  out="$(thala_ctl_exec_user root "$@" 2>&1)" || status=$?
  if (( status == 0 )); then
    printf 'OK thala 命令完成\n%s\n' "$out"
    return 0
  fi
  if (( status == 3 )); then
    printf 'REFUSED thala 命令拒絕\n%s\n' "$out"
    exit 3
  fi
  printf 'FAILED thala 或 Docker 命令失敗\n%s\n' "$out"
  if (( status == 2 || status == 5 )); then exit "$status"; fi
  exit 4
}

thala_ctl_direct_repo() {
  local arg
  for arg in "$@"; do
    case "$arg" in
      --) break ;;
      --config|--config=*) thala_ctl_usage "repo 使用 THALA_DIRECT_CONFIG，不接受 --config" ;;
    esac
  done
  (umask 0022; thala_ctl_exec_mapped repo "$@")
}

thala_ctl_direct_sync_target() {
  local arg
  for arg in "$@"; do
    case "$arg" in
      --) break ;;
      --config|--config=*) thala_ctl_usage "sync-target 使用 THALA_DIRECT_CONFIG，不接受 --config" ;;
      --help|-h) thala_ctl_ok "sync-target [--repo ID] [--branch BRANCH] [--timeout SECS] [來源]，來源可用本機路徑、bundle、URL 或既有 remote，預設為 origin，只允許快轉。--timeout 預設 600 秒，0 表示只試一次，服務運作中很容易撞上短暫的共享鎖"; return ;;
    esac
  done
  (umask 0022; thala_ctl_exec_mapped sync-target "$@")
}
