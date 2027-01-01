#!/usr/bin/env bash
# 清理升級後不再需要的版本：匯出的執行檔目錄與對應的映像。
thala_ctl_direct_cleanup() {
  local -a rest=()
  while (($# > 0)); do
    case "$1" in
      --help|-h)
        thala_ctl_ok "cleanup [--apply] [--min-age HOURS]：列出這個部署的舊版本，加上 --apply 才刪除執行檔與映像。現役與退回目標一律保留，最近一次升級滿 24 小時才清更舊的"
        return ;;
      --apply) rest+=("$1") ;;
      --min-age)
        [[ "${2:-}" =~ ^[0-9]+$ ]] || thala_ctl_usage "cleanup --min-age 需要小時數"
        rest+=("$1" "$2"); shift ;;
      *) thala_ctl_usage "cleanup 未知參數 $1" ;;
    esac
    shift
  done
  thala_ctl_runtime_lock || thala_ctl_refused "另一個升級、退回或清理正在進行"
  local directory
  directory="$(thala_ctl_runtime_record_directory)"
  (umask 077; python3 -I "$THALA_CTL_DIR/../direct/cleanup.py" --runtimes "$THALA_DIRECT_RUNTIMES" \
    --record "$directory/runtime-upgrade.json" --log "$directory/cleanup.jsonl" "${rest[@]}")
}
