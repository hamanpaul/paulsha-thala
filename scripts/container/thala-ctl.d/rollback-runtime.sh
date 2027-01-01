#!/usr/bin/env bash
# 以升級前備份退回直接部署 runtime。
thala_ctl_direct_rollback_runtime() {
  if [[ "${1:-}" == --help || "${1:-}" == -h ]]; then echo 'OK rollback-runtime [--force]：還原升級前備份'; return 0; fi
  local force=false previous runtime backup owned current state rc=0 state_dir release_root builtin output ctl seq note
  if [[ "${1:-}" == --force ]]; then force=true; shift; fi
  [[ $# == 0 ]] || { echo 'FAILED 無效參數'; return 2; }
  thala_ctl_runtime_lock || { echo 'REFUSED 另一個升級、退回或清理正在進行'; return 3; }
  previous=$(thala_ctl_runtime_upgrade_record get previous_runtime 2>/dev/null) &&
    runtime=$(thala_ctl_runtime_upgrade_record get runtime 2>/dev/null) &&
    backup=$(thala_ctl_runtime_upgrade_record get backup 2>/dev/null) &&
    owned=$(thala_ctl_runtime_upgrade_record get drain_owned 2>/dev/null) || { echo 'REFUSED 缺少或無效的升級紀錄'; return 3; }
  thala_ctl_runtime_validate "$previous" || { echo 'REFUSED 舊 runtime 無效'; return 3; }
  [[ "$backup" =~ ^[a-zA-Z0-9][a-zA-Z0-9._-]*\.sqlite$ ]] || { echo 'REFUSED 備份名稱無效'; return 3; }
  state_dir=$(thala_ctl_config_value paths.state_dir) && release_root=$(thala_ctl_config_value paths.release_root) && builtin=$(thala_ctl_runtime_builtin_release "$previous") || { echo 'REFUSED 設定或舊 release 無效'; return 3; }
  [[ -f "$state_dir/backups/$backup" ]] || { echo 'REFUSED 備份不存在'; return 3; }
  current=$(thala_ctl_runtime_current) || { echo 'REFUSED 無法讀取現役 runtime'; return 3; }
  [[ "$current" == "$runtime" || "$current" == "$previous" ]] || { echo 'REFUSED 現役 runtime 與紀錄不符'; return 3; }
  state=$(thala_ctl_direct_systemctl is-active "$THALA_DIRECT_UNIT" 2>/dev/null) || rc=$?
  case "$state:$rc" in
    active:0) [[ "$current" != "$previous" ]] || { echo 'REFUSED 舊版已執行，請先 down'; return 3; } ;;
    inactive:3|failed:3|inactive:0|failed:0) ;;
    *) echo 'REFUSED 無法確認服務狀態'; return 3 ;;
  esac
  ctl="${THALA_CTL:-$THALA_CTL_DIR/thala-ctl}"
  note="備份=$backup；保留 Drain；人工步驟：檢查備份與服務，依 runbook 還原；備份損壞時先匯出受管 repo 的 git bundle，再以整套重裝作為最後手段"
  if [[ "$state" == active ]]; then
    local -a drain=(exec drain --reason upgrade)
    [[ "$force" == true ]] || drain+=(--wait --timeout "${THALA_DRAIN_TIMEOUT:-120}")
    output=$("$ctl" "${drain[@]}" 2>&1) || { thala_ctl_image_result 4 "排空失敗；$note" "$output"; return 4; }
    output=$(thala_ctl_direct_systemctl stop "$THALA_DIRECT_UNIT" 2>&1) || { thala_ctl_image_result 4 "停止失敗；$note" "$output"; return 4; }
    output=$(thala_ctl_direct_wait_stopped 2>&1) || { thala_ctl_image_result 4 "等待停止失敗；$note" "$output"; return 4; }
  fi
  output=$(THALA_RESTORE_PROGRAM_ROOT="$THALA_DIRECT_RUNTIMES/$previous/thala" USER=operator "$ctl" restore-backup "$backup" --accept-loss 2>&1) || { thala_ctl_image_result 4 "還原失敗；服務維持停止；$note" "$output"; return 4; }
  output=$(thala_ctl_runtime_switch "$previous" 2>&1) || { thala_ctl_image_result 4 "切換失敗；$note" "$output"; return 4; }
  output=$("$ctl" up --resume-fresh 2>&1) || { thala_ctl_image_result 4 "啟動失敗；$note" "$output"; return 4; }
  output=$(thala_ctl_wait_release_settled "$builtin" 2>&1) || { thala_ctl_image_result 4 "release 未收斂；$note" "$output"; return 4; }
  [[ "$(readlink -- "$release_root/current")" == "build-$builtin" ]] || { echo "FAILED release 指標不符；$note"; return 4; }
  output=$(thala_ctl_doctor_strict_settle) || { thala_ctl_image_result 4 "doctor 失敗；$note" "$output"; return 4; }
  thala_ctl_runtime_upgrade_record consume || { echo 'FAILED 無法封存升級紀錄；人工檢查 Drain 與紀錄，依 runbook 處置，最後手段為整套重裝'; return 4; }
  note='Drain 保留'
  if [[ "$owned" == true ]]; then
    # status 不提供 origin；唯讀查詢並以序號保護重開時的競態。
    seq=$(python3 -I - "$THALA_DIRECT_CONFIG" <<'PY'
import json, sqlite3, sys
try:
    with open(sys.argv[1], encoding='utf-8') as f:
        path = json.load(f)['paths']['state_db']
    db = sqlite3.connect('file:' + __import__('urllib.parse', fromlist=['quote']).quote(path, safe='/') + '?mode=ro', uri=True)
    rows = db.execute("SELECT opened_seq, origin FROM dispatch_gates WHERE reason='drain' AND closed_seq IS NULL").fetchall()
    if len(rows) == 1 and rows[0][1] == 'upgrade' and isinstance(rows[0][0], int) and rows[0][0] >= 0:
        print(rows[0][0])
except (OSError, ValueError, KeyError, sqlite3.Error, TypeError):
    pass
PY
) || seq=''
    if [[ "$seq" =~ ^[0-9]+$ ]]; then
      rc=0
      output=$("$ctl" exec drain --reopen --expect-seq "$seq" 2>&1) || rc=$?
      if [[ "$rc" == 3 ]]; then note='Drain 身分已變更，保留'; elif [[ "$rc" != 0 ]]; then thala_ctl_image_result 4 "重開 Drain 失敗；$note；人工處置請依 runbook，最後手段為整套重裝" "$output"; return 4; else note='Drain 已重開'; fi
    fi
  fi
  echo "OK runtime=$previous；還原備份=$backup；升級後寫入的資料已放棄；$note"
}
