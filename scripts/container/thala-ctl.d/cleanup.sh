#!/usr/bin/env bash
# 清理升級後不再需要的執行檔目錄與映像。
thala_ctl_direct_cleanup() {
  local -a rest=()
  while (($# > 0)); do
    case "$1" in
      --help|-h)
        thala_ctl_ok "cleanup [--apply] [--min-age HOURS]：列出舊版的執行檔目錄與映像，加上 --apply 才刪除。現役與退回目標一律保留，現役版本上線滿 24 小時才清更舊的"
        return ;;
      --apply) rest+=("$1") ;;
      --min-age)
        [[ "${2:-}" =~ ^[0-9]+$ ]] || thala_ctl_usage "cleanup --min-age 需要小時數"
        rest+=("$1" "$2"); shift ;;
      *) thala_ctl_usage "cleanup 未知參數 $1" ;;
    esac
    shift
  done
  local directory
  directory="$(dirname -- "$THALA_DIRECT_CONFIG")"
  (umask 077; python3 -I "$THALA_CTL_DIR/../direct/cleanup.py" --runtimes "$THALA_DIRECT_RUNTIMES" \
    --record "$directory/runtime-upgrade.json" --log "$directory/cleanup.jsonl" "${rest[@]}")
}
