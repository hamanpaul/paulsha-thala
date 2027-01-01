#!/usr/bin/env bash
# 直接部署升級：停止服務前保留備份與退回所需紀錄。
thala_ctl_direct_upgrade_runtime() {
  if [[ "${1:-}" == --help || "${1:-}" == -h ]]; then
    echo 'OK upgrade-runtime <image> [--force]：備份並升級 runtime，提示設定差異'
    return 0
  fi
  local image="${1:-}" force=false ctl output rc previous runtime image_id release old_versions new_versions versions labels freeze seq=0 owned=false state_root release_root previous_release backup builtin note
  [[ $# -gt 0 ]] && shift
  if [[ "${1:-}" == --force ]]; then force=true; shift; fi
  if [[ $# != 0 || -z "$image" || "$image" == -* ]]; then echo 'FAILED 需要 image'; return 2; fi
  thala_ctl_runtime_lock || { echo 'REFUSED 另一個升級、退回或清理正在進行'; return 3; }
  ctl="${THALA_CTL:-$THALA_CTL_DIR/thala-ctl}"
  output=$("$ctl" disk-guard 2>&1) || { rc=$?; thala_ctl_image_result "$rc" '磁碟檢查未通過' "$output"; return "$rc"; }
  output=$(THALA_IMAGE="$image" thala_ctl_direct_preflight_check 2>&1) || { rc=$?; thala_ctl_image_result "$rc" '主機檢查未通過' "$output"; return "$rc"; }
  runtime=$(thala_ctl_runtime_build_id "$image" 2>&1) || { thala_ctl_image_result 4 '無法讀取 image Id' "$runtime"; return 4; }
  previous=$(thala_ctl_runtime_current) || { echo 'FAILED 無法讀取現役 runtime'; return 4; }
  [[ "$runtime" != "$previous" ]] || { echo 'REFUSED 已是現役 runtime'; return 3; }
  image_id=$(docker image inspect --format '{{.Id}}' "$image") || { echo 'FAILED 無法讀取 image Id'; return 4; }
  output=$(thala_ctl_runtime_export "$image" 2>&1) || { thala_ctl_image_result 4 'runtime 匯出失敗' "$output"; return 4; }
  [[ "$output" == "$runtime" ]] && thala_ctl_runtime_validate "$runtime" || { echo 'FAILED runtime 驗證失敗'; return 4; }
  builtin=$(thala_ctl_runtime_builtin_release "$runtime") || { echo 'FAILED 無法讀取 builtin release'; return 4; }
  old_versions=$(cat "$THALA_DIRECT_RUNTIMES/$previous/thala/harness-versions.json") || { echo 'FAILED 無法讀取現役 harness 版本'; return 4; }
  new_versions=$(cat "$THALA_DIRECT_RUNTIMES/$runtime/thala/harness-versions.json") || { echo 'FAILED 無法讀取新 harness 版本'; return 4; }
  versions=$(python3 -I - "$old_versions" "$new_versions" <<'PY'
import json, sys
try:
    old, new = map(json.loads, sys.argv[1:])
    assert isinstance(old, dict) and isinstance(new, dict)
    print('harness versions previous=' + json.dumps(old, sort_keys=True))
    print('harness versions current=' + json.dumps(new, sort_keys=True))
except (ValueError, AssertionError):
    raise SystemExit(1)
PY
) || { echo 'REFUSED harness 版本表無效'; return 3; }
  labels=$(docker image inspect --format '{{json .Config.Labels}}' "$image") || { echo 'FAILED 無法讀取 image labels'; return 4; }
  freeze=$("$ctl" exec trial freeze status 2>&1) || { echo 'REFUSED 無法核對凍結狀態'; return 3; }
  thala_ctl_trial_freeze_absent "$freeze" || { echo 'REFUSED 試跑凍結期間不可升級'; return 3; }
  # 排空前先比對，避免延長停機。切換後才提示，包含新版因缺少欄位而無法啟動的情況。
  local changes
  changes=$(python3 -I "${BASH_SOURCE[0]%/*}/../../direct/config-diff.py" \
    "$THALA_DIRECT_CONFIG" "$THALA_DIRECT_RUN_DIR" "$THALA_DIRECT_RUNTIMES" "$previous" "$runtime" 2>/dev/null) \
    || changes='無法比對設定，請手動核對 daemon.json 與出貨預設。'
  local -a drain=(exec drain --reason upgrade)
  [[ "$force" == true ]] || drain+=(--wait --timeout "${THALA_DRAIN_TIMEOUT:-120}")
  output=$("$ctl" "${drain[@]}" 2>&1) || { rc=$?; thala_ctl_image_result "$rc" '排空失敗；未停止服務' "$output"; return "$rc"; }
  # 只接受開啟結果緊接的序號，不能從事後狀態推測歸屬。
  local first second
  # thala-ctl exec 先印結論，原始輸出縮排兩格。
  if [[ "$output" == OK*$'\n'* ]]; then
    output=${output#*$'\n'}
    output=$(printf '%s\n' "$output" | sed 's/^  //')
  fi
  first=${output%%$'\n'*}
  if [[ "$first" == opened=true && "$output" == *$'\n'* ]]; then
    second=${output#*$'\n'}; second=${second%%$'\n'*}
    [[ "$second" =~ ^opened_seq=([0-9]+)$ ]] || { echo 'FAILED 無法確認 Drain 序號；未停止服務'; return 4; }
    owned=true; seq=${BASH_REMATCH[1]}
  elif [[ "$first" != opened=false ]]; then
    echo 'FAILED 無法確認 Drain 歸屬；未停止服務'; return 4
  fi
  state_root=$(thala_ctl_config_value paths.state_dir) && release_root=$(thala_ctl_config_value paths.release_root) || { echo 'FAILED 無法讀取設定路徑'; return 4; }
  previous_release=$(readlink "$release_root/current") || { echo 'FAILED 無法讀取現役 release'; return 4; }
  previous_release=${previous_release##*/}
  mkdir -m 700 -p "$state_root/backups" || { echo 'FAILED 無法建立備份目錄'; return 4; }
  backup="runtime-upgrade-$(date -u +%Y%m%dT%H%M%SZ)-${RANDOM}.sqlite"
  output=$(THALA_CONFIG="$THALA_DIRECT_CONFIG" thala_ctl_direct_program "$release_root/current/thala-core" --backup-to "$state_root/backups/$backup" 2>&1) || { thala_ctl_image_result 4 '備份失敗；未停止服務' "$output"; return 4; }
  thala_ctl_runtime_upgrade_record write "$previous" "$runtime" "$image" "$image_id" "$backup" "$previous_release" "$owned" "$seq" "$force" "$(date +%s)" || { echo 'FAILED 無法寫入升級紀錄；未停止服務'; return 4; }
  note="備份=$backup；下一步：thala-ctl rollback-runtime；Drain 保持"
  output=$(thala_ctl_direct_systemctl stop "$THALA_DIRECT_UNIT" 2>&1) || { thala_ctl_image_result 4 "停止服務失敗；$note" "$output"; return 4; }
  output=$(thala_ctl_direct_wait_stopped 2>&1) || { thala_ctl_image_result 4 "等待服務停止失敗；$note" "$output"; return 4; }
  output=$(thala_ctl_runtime_switch "$runtime" 2>&1) || { thala_ctl_image_result 4 "切換 runtime 失敗；$note" "$output"; return 4; }
  output=$("$ctl" up --resume-fresh 2>&1) || { thala_ctl_image_result 4 "啟動失敗；$note" "$output" "$changes"; return 4; }
  output=$(thala_ctl_wait_release_settled "$builtin" 2>&1) || { thala_ctl_image_result 4 "release 未收斂；$note" "$output" "$changes"; return 4; }
  output=$(thala_ctl_doctor_strict_settle) || {
    local report
    report=$("$ctl" exec doctor --json 2>&1) || true
    printf '%s\n' "$report" | sed 's/^/  /' >&2
    thala_ctl_image_result 4 "doctor 失敗；$note" "$output" "$changes"; return 4
  }
  note='Drain 非本次開啟，保留'
  if [[ "$owned" == true ]]; then
    rc=0
    output=$("$ctl" exec drain --reopen --expect-seq "$seq" 2>&1) || {
      rc=$?
      if [[ "$rc" == 3 ]]; then
        note='Drain 身分已變更或已關閉，保留現狀'
      else
        thala_ctl_image_result 4 "重開 Drain 失敗；備份=$backup；下一步：thala-ctl rollback-runtime；Drain 保持" "$output" "$changes"; return 4
      fi
    }
    [[ "$rc" == 3 ]] || note='Drain 已重開'
  fi
  thala_ctl_image_result 0 "runtime=$runtime；備份=$backup；$note" "image labels=$labels" "$versions" "$changes" "$output"
}
