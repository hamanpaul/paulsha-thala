#!/usr/bin/env bash
set -euo pipefail
# R101-F15d：前次 rollback 在新容器已啟動後中斷（例如串接紀錄寫入失敗）。只有 host 操作紀錄
# （audit/image-op-pending.json，替換容器前寫入）存在且逐項相符才可冪等接續收尾：operation、目標 image、
# 保留容器 id＝紀錄的替換前容器 id、執行中容器 id＝紀錄的新容器 id（尚未記錄時須 image 相符且已在執行）、
# 保留容器已停止、capture session 相符。其餘一律維持拒絕；不再憑 .state 或 Drain detail 推定。
thala_ctl_rollback_tail_resumable() {
  local container="$1" image="$2" preserved="$1-rollback-previous" egress="$THALA_HOST_ROOT/audit/egress"
  local running_id preserved_id
  [[ -f "$(thala_ctl_image_op_file)" ]] || return 1
  [[ "$(docker inspect --format '{{.State.Running}}' "$container" 2>/dev/null)" == true ]] || return 1
  [[ "$(docker inspect --format '{{.Config.Image}}' "$container" 2>/dev/null)" == "$image" ]] || return 1
  [[ "$(docker inspect --format '{{.State.Running}}' "$preserved" 2>/dev/null)" == false ]] || return 1
  running_id="$(docker inspect --format '{{.Id}}' "$container" 2>/dev/null)" || return 1
  preserved_id="$(docker inspect --format '{{.Id}}' "$preserved" 2>/dev/null)" || return 1
  thala_ctl_image_op match-resume rollback-image "$image" "$preserved_id" "$running_id" "$egress"
}

thala_ctl_rollback_image() {
  if [[ "${1:-}" == --help || "${1:-}" == -h ]]; then
    echo 'OK rollback-image <tag> [--accept-loss] [--force]：drain、保留最新 DB、替換相容 image'
    return 0
  fi
  local image="${1:-}" accept=() force=false output rc=0 backup ctl running run_label volume_key volume previous_container container owned_drain=false
  local chain=none chain_hint="" capture_session="" manual_tail restore=false release_manifest release retry_restore=false source_container
  [[ $# -gt 0 ]] && shift
  while [[ $# -gt 0 ]]; do case "$1" in --accept-loss) accept=(--accept-loss);; --restore-backup) restore=true;; --force) force=true;; *) echo 'FAILED 未知旗標'; return 2;; esac; shift; done
  if [[ "$restore" == true && ${#accept[@]} -eq 0 ]]; then echo 'REFUSED Q23 還原會放棄換版後寫入的資料；需要 --accept-loss'; return 3; fi
  if [[ "$restore" == true && ( -e "${THALA_HOST_ROOT:-}/audit/egress/.state" || -e "${THALA_HOST_ROOT:-}/audit/egress/.chain-pending.json" ) ]]; then echo 'REFUSED 還原會中斷試跑凍結的連續性'; return 3; fi
  if [[ -z "$image" || "$image" == -* || -z "${THALA_HOST_ROOT:-}" || ! -f "$THALA_HOST_ROOT/image-upgrade.json" ]]; then echo 'REFUSED 需要 image tag 與升級前的 host 狀態檔'; return 3; fi
  backup=$(python3 - "$THALA_HOST_ROOT/image-upgrade.json" "$image" <<'PY'
import json, sys
state=json.load(open(sys.argv[1]))
if state['previous_image'] != sys.argv[2]: raise SystemExit(3)
print(state['backup'])
PY
  ) || { echo 'REFUSED 舊 image 與備份紀錄不符'; return 3; }
  ctl="${THALA_CTL:-$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)/thala-ctl}"
  container="${THALA_CONTAINER:-thala-runtime}"
  previous_container="$container-rollback-previous"
  source_container="$container"
  if [[ "$restore" == true ]] && docker inspect "$previous_container" >/dev/null 2>&1; then
    [[ "$(docker inspect --format '{{.State.Running}}' "$previous_container" 2>/dev/null)" == false ]] || { echo 'REFUSED 保留容器仍在執行'; return 3; }
    if docker inspect "$container" >/dev/null 2>&1; then
      [[ "$(docker inspect --format '{{.State.Running}}' "$container" 2>/dev/null)" == false ]] || { echo 'REFUSED 替換容器仍在執行'; return 3; }
      [[ "$(docker inspect --format '{{.Config.Image}}' "$container" 2>/dev/null)" == "$image" ]] || { echo 'REFUSED 替換容器 image 不符'; return 3; }
      docker rm "$container" >/dev/null || { echo 'FAILED 無法清除已停止的替換容器'; return 4; }
    fi
    source_container="$previous_container"
    retry_restore=true
  fi
  # Resolve every resume prerequisite before stopping/restoring/removing anything.
  run_label=$(docker inspect --format '{{ index .Config.Labels "thala.installer-run" }}' "$source_container") || { echo 'FAILED 無法讀取 volume 歸屬'; return 4; }
  [[ -n "$run_label" && "$run_label" != '<no value>' ]] || { echo 'REFUSED 容器缺少 installer-run label'; return 3; }
  docker image inspect "$image" >/dev/null || { echo 'FAILED 舊 image 不存在'; return 4; }
  output=$(docker image inspect --format '{{ index .Config.Labels "thala.control-evidence" }}' "$image") || return 4
  thala_ctl_control_evidence_compatible "$output" || return 3
  local previous_image
  previous_image=$(python3 - "$THALA_HOST_ROOT/image-upgrade.json" <<'PYJSON' 2>/dev/null
import json, sys
value = json.load(open(sys.argv[1])).get('previous_image')
if isinstance(value, str): print(value)
PYJSON
  ) || previous_image=""
  if [[ -n "$previous_image" ]]; then
    thala_ctl_verify_image_contract "$image" "$previous_image" || { rc=$?; return "$rc"; }
  else
    thala_ctl_verify_image_contract "$image" || { rc=$?; return "$rc"; }
  fi
  output=$(THALA_IMAGE="$image" "$ctl" preflight 2>&1) || { rc=$?; thala_ctl_image_result "$rc" '舊 image preflight 未通過' "$output"; return "$rc"; }
  output=$("$ctl" disk-guard 2>&1) || { rc=$?; thala_ctl_image_result "$rc" 'host 磁碟檢查未通過' "$output"; return "$rc"; }
  for volume in "${THALA_STATE_VOLUME:-thala-state}" thala-git thala-claim thala-releases; do
    output=$(docker volume inspect --format '{{ index .Labels "thala.installer-run" }}' "$volume") || { echo 'REFUSED rollback 所需 volume 不存在'; return 3; }
    [[ "$output" == "$run_label" ]] || { echo 'REFUSED volume installer-run label 不符'; return 3; }
  done
  output=$(THALA_IMAGE="$image" "$ctl" volume-key 2>&1) || { rc=$?; thala_ctl_image_result "$rc" '無法讀取 volume-set key' "$output"; return "$rc"; }
  volume_key=$(printf '%s\n' "$output" | sed -n 's/^OK volume_set=\([^ ]*\) state=complete$/\1/p')
  [[ -n "$volume_key" ]] || { echo 'REFUSED volume-set 尚未完成或 key 無效'; return 3; }
  local resume_tail=false resume_status=""
  if [[ "$retry_restore" == false ]] && docker inspect "$previous_container" >/dev/null 2>&1; then
    if thala_ctl_rollback_tail_resumable "$container" "$image"; then
      resume_tail=true
    else
      echo "REFUSED 前次 rollback 保留容器仍存在（$previous_container），且新容器不符接續條件（須為執行中、image=$image，且 capture 有待接續狀態）；人工確認後 docker rm -f $container && docker rename $previous_container $container 復原，或確認新容器健康後 docker rm $previous_container"
      return 3
    fi
  fi
  if [[ "$resume_tail" == true ]]; then
    # 冪等接續：不停止、不改名、不重新啟動容器；從 doctor／rc-subset 往後核對並收尾。
    declare -F thala_ctl_egress_chain_seal >/dev/null || . "$(dirname "${BASH_SOURCE[0]}")/egress-capture.sh"
    if [[ -f "$THALA_HOST_ROOT/audit/egress/.chain-pending.json" ]]; then chain=pending; fi
    # Drain 只在紀錄顯示本操作建立（owned）且同一道 gate（opened_seq 相同）仍開著時才解除。
    if [[ "$(thala_ctl_image_op get owned_drain)" == true ]]; then
      resume_status="$("$ctl" exec drain status --json 2>/dev/null)" || resume_status=""
      if thala_ctl_image_op drain-matches "$resume_status"; then
        owned_drain=true
      else
        echo "REFUSED 操作紀錄顯示 Drain 由本次 rollback 建立，但同一道 drain gate 已不在或已改變；保持 Drain、不刪保留容器 $previous_container。下一步：確認目前的 Drain 來源後，人工 docker rm $previous_container 與 thala-ctl exec drain --reopen"
        return 3
      fi
    fi
    chain_hint="；收尾未完成：修正後重跑 thala-ctl rollback-image $image（冪等，會接續串接、保留容器清除與 Drain 解除）"
  fi
  if [[ "$resume_tail" == false ]]; then
  running=$(docker inspect --format '{{.State.Running}}' "$source_container") || { echo 'FAILED 無法確認容器狀態'; return 4; }
  if [[ "$running" == true ]]; then
    if [[ "$force" == false ]]; then
      output=$("$ctl" exec drain --reason upgrade --wait --timeout "${THALA_DRAIN_TIMEOUT:-120}" 2>&1) || { rc=$?; thala_ctl_image_result "$rc" '排空未完成；未停止容器' "$output"; return "$rc"; }
    else
      output=$("$ctl" exec drain --reason upgrade 2>&1) || return 4
    fi
    [[ "$output" != *opened=true* ]] || owned_drain=true
    if [[ "$restore" == true && ( -e "$THALA_HOST_ROOT/audit/egress/.state" || -e "$THALA_HOST_ROOT/audit/egress/.chain-pending.json" ) ]]; then
      echo 'REFUSED 還原會中斷試跑凍結的連續性；未停止容器'; return 3
    elif [[ -f "$THALA_HOST_ROOT/audit/egress/.state" && -f "$THALA_HOST_ROOT/audit/egress/.chain-pending.json" ]]; then
      thala_ctl_image_result 3 "上一次串接尚未完成（.chain-pending.json 與 active capture session 並存）；未停止容器、未再次封存。下一步：thala-ctl m5 egress-capture chain-resume 補完串接（Drain 保持關閉），再重試"; return 3
    elif [[ -f "$THALA_HOST_ROOT/audit/egress/.state" ]]; then
      chain=seal
      capture_session=$(sed -n 's/^session=//p' "$THALA_HOST_ROOT/audit/egress/.state")
    elif [[ -f "$THALA_HOST_ROOT/audit/egress/.chain-pending.json" ]]; then
      chain=pending
    fi
    if [[ "$chain" != none ]]; then
      declare -F thala_ctl_egress_chain_seal >/dev/null || . "$(dirname "${BASH_SOURCE[0]}")/egress-capture.sh"
      chain_hint='；capture 已封存待接續（.chain-pending.json）：新容器就緒後以 thala-ctl m5 egress-capture chain-resume 接續，成功前不得 drain --reopen'
    fi
    if [[ "$chain" == seal ]]; then
      # R101-F15：已排空（Drain 生效、active job＝0）且容器仍執行中，正常停止舊 session 後才替換容器。
      output=$(thala_ctl_egress_chain_precheck "$ctl" "$capture_session") || { rc=$?; printf '%s\n' "$output"; return "$rc"; }
    fi
    # v8：與 upgrade-image 相同，停止容器前先正規化受管 repo 的共用物件權限；失敗則不停止容器。
    output=$(thala_ctl_normalize_shared_objects 2>&1) \
      || { thala_ctl_image_result 4 '無法正規化受管 repo 的共用物件權限；未停止容器（若訊息指出非 Core 擁有的物件檔，先由 root 修正其擁有者）' "$output"; return 4; }
    # R101-F15d：替換容器前寫入操作紀錄（容器 id、Drain 歸屬與 gate、capture session）。
    local op_old_id="" op_seq=""
    op_old_id="$(docker inspect --format '{{.Id}}' "$container" 2>/dev/null)" || op_old_id=""
    [[ "$owned_drain" != true || "$chain" == none ]] || op_seq="$(thala_ctl_image_op_open_drain_seq "$ctl")"
    thala_ctl_image_op begin rollback-image "$image" "$op_old_id" "$owned_drain" "$op_seq" "$THALA_HOST_ROOT/audit/egress" || {
      echo 'FAILED 無法寫入操作紀錄（audit/image-op-pending.json）；未停止容器'; return 4; }
    if [[ "$chain" == seal ]]; then
      output=$(thala_ctl_egress_chain_seal "$ctl" rollback-image) || { rc=$?; printf '%s\n' "$output"; return "$rc"; }
    fi
    docker stop -t 60 "${THALA_CONTAINER:-thala-runtime}" >/dev/null || { echo "FAILED 停止容器失敗${chain_hint}"; return 4; }
  elif [[ "$running" == false ]]; then
    # A normal down Drain is automatically cleared by the next Core. Starting
    # either image to obtain a CLI would already expose Ready jobs to dispatch.
    if [[ "$restore" == false ]]; then
      echo 'REFUSED 停機容器無法證明持久維護 Drain；未啟動或替換容器，須先以獨立授權建立維護 Drain'
      return 3
    fi
  else echo 'REFUSED 容器狀態未知'; return 3; fi
  # Image rollback preserves the latest state volume, usage and ops receipts.
  # Disaster restore is a separate command and invalidates freeze continuity.
  # Keep the original stopped container until the replacement is healthy.
  if [[ "$restore" == true ]]; then
    declare -F thala_ctl_restore_backup >/dev/null || . "$(dirname "${BASH_SOURCE[0]}")/restore-backup.sh"
    output=$(THALA_CONTAINER="$source_container" THALA_IMAGE="$image" USER=operator thala_ctl_restore_backup "$backup" --accept-loss 2>&1) || { thala_ctl_image_result 4 '備份還原失敗；容器保持停止' "$output"; return 4; }
    owned_drain=true
  fi
  if [[ "$retry_restore" == false ]]; then
    docker rename "$container" "$previous_container" || { echo "FAILED 保留原容器失敗${chain_hint}"; return 4; }
  fi
  manual_tail='thala-ctl exec doctor --strict，確認後 thala-ctl exec drain --reopen'
  if [[ "$chain" != none ]]; then
    manual_tail='thala-ctl exec doctor --strict；thala-ctl m5 egress-capture chain-resume（為仍在執行的原容器接續新 session）；確認後 thala-ctl exec drain --reopen'
  fi
  output=$(THALA_IMAGE="$image" "$ctl" up --resume-fresh --installer-run "$run_label" --expect-volume-key "$volume_key" 2>&1) || {
    rc=$?
    docker rm -f "$container" >/dev/null 2>&1 || true
    if [[ "$restore" == true ]]; then
      thala_ctl_image_result 4 "舊 image 啟動失敗；容器保持停止。修正後重跑 rollback-image $image --restore-backup --accept-loss，或依 runbook 最後手段處理" "$output"; return 4
    fi
    docker rename "$previous_container" "$container" || { thala_ctl_image_result 4 "舊 image 啟動失敗，且原容器名稱還原失敗；人工步驟：docker rm -f $container; docker rename $previous_container $container; docker start $container" "$output"; return 4; }
    # Restore the original container to running and wait for the Docker HEALTHCHECK
    # (it accepts a daemon degraded by the Drain gate; host `health` does not).
    # The Drain gate is deliberately left closed.
    local deadline=$((SECONDS + ${THALA_RESTORE_HEALTH_TIMEOUT:-120})) restored=false health=""
    if docker start "$container" >/dev/null 2>&1; then
      while :; do
        health=$(docker inspect --format '{{if .State.Health}}{{.State.Health.Status}}{{else}}none{{end}}' "$container" 2>/dev/null || true)
        if [[ "$health" == healthy ]]; then restored=true; break; fi
        (( SECONDS < deadline )) || break
        sleep "${THALA_RESTORE_HEALTH_POLL:-2}"
      done
    fi
    # Rollback did not complete: the verdict is always FAILED (never REFUSED).
    (( rc != 3 )) || rc=4
    if [[ "$restored" == true ]]; then
      thala_ctl_image_result 4 '舊 image 啟動失敗，rollback 未完成；原容器已恢復為執行中且 Docker health 為 healthy，Drain 閘門仍關閉；人工步驟：'"$manual_tail" "$output" "docker health=$health"
    else
      thala_ctl_image_result 4 "舊 image 啟動失敗，且原容器未能恢復為 healthy；人工步驟：docker start $container；docker inspect 確認 State.Health.Status；$manual_tail" "$output" "docker health=$health"
      return 4
    fi
    return "$rc"
  }
  thala_ctl_image_op set new_container_id "$(docker inspect --format '{{.Id}}' "$container" 2>/dev/null || true)" || true
  fi
  if [[ "$restore" == true ]]; then
    release_manifest=$(docker run --rm --network none --entrypoint cat "$image" /opt/thala/builtin-release/manifest.json 2>&1) &&
      release=$(python3 -c 'import json,sys; print(json.load(sys.stdin)["release"])' <<< "$release_manifest" 2>/dev/null) &&
      output=$(thala_ctl_wait_release_settled "$release" 2>&1) || {
        docker stop -t 60 "$container" >/dev/null 2>&1 || true
        thala_ctl_image_result 4 '舊 release 未收斂；容器保持停止，請依 runbook 處理' "${output:-$release_manifest}"; return 4
      }
  fi
  output=$("$ctl" exec doctor --strict 2>&1) || {
    rc=$?
    docker stop -t 60 "$container" >/dev/null 2>&1 || true
    # doctor errors (including thala exit 3) are container-command failures: FAILED/4.
    rc=4
    if [[ "$restore" == true ]]; then thala_ctl_image_result 4 '舊 image doctor 未通過；容器保持停止，請依 runbook 處理' "$output"; return 4; fi
    thala_ctl_image_result 4 "舊 image doctor 檢查未通過；已停止替換容器，原容器保留為 $previous_container（可重試，或以 docker rm -f $container && docker rename $previous_container $container 復原）${chain_hint}" "$output"
    return "$rc"
  }
  if [[ "$chain" != none ]]; then
    # 新容器通過 doctor：之後任何失敗，重跑本命令即可冪等接續（新容器與保留容器維持現狀）。
    chain_hint="；收尾未完成：修正後重跑 thala-ctl rollback-image $image（冪等，會接續串接、保留容器清除與 Drain 解除）"
  fi
  local freeze_status
  freeze_status=$("$ctl" exec trial freeze status 2>&1) || { thala_ctl_image_result 4 "無法確認試跑凍結狀態；保留 Drain${chain_hint}" "$freeze_status"; return 4; }
  if thala_ctl_trial_freeze_absent "$freeze_status"; then
    echo '無 active 試跑凍結：略過 rc-subset' >&2
  else
    output=$(THALA_M5_RUNTIME_IMAGE="$image" "$ctl" m5 rc-subset 2>&1) || { thala_ctl_image_result 4 "舊 image rc-subset 未通過；保留 Drain${chain_hint}" "$output"; return 4; }
  fi
  if [[ "$chain" != none ]]; then
    # R101-F15：doctor 與 rc-subset 都通過後，為新容器身分啟動新 session 並寫串接紀錄；之前不解除 Drain。
    output=$(thala_ctl_egress_chain_resume "$ctl") || { rc=$?; printf '%s\n' "$output"; echo "  收尾未完成：修正後重跑 thala-ctl rollback-image $image（冪等；新容器與保留容器維持現狀）"; return "$rc"; }
  else
  freeze_status=$("$ctl" exec trial freeze status 2>&1) || { echo 'REFUSED 無法核對回滾後凍結；保留 Drain'; return 3; }
  if [[ "$freeze_status" == *freeze=* ]]; then
    capture_session=$(sed -n 's/^session=//p' "$THALA_HOST_ROOT/audit/egress/.state" 2>/dev/null || true)
    [[ -n "$capture_session" ]] || { echo 'REFUSED 回滾後缺少 capture；保留 Drain'; return 3; }
    . "$(dirname "${BASH_SOURCE[0]}")/egress-capture.sh"
    thala_ctl_egress_capture_complete "$THALA_HOST_ROOT/audit/egress/$capture_session.jsonl" "$capture_session" || { echo 'REFUSED 回滾後 capture 不完整；保留 Drain'; return 3; }
  fi
  fi
  if [[ -f "$(thala_ctl_image_op_file)" && "$(thala_ctl_image_op get capture_at_start)" == true ]]; then
    # R101-F15d：不論有無 active freeze、pending 是否已刪，串接都必須已完成並綁定本次操作，活躍 capture 必須完整。
    local op_session
    op_session=$(sed -n 's/^session=//p' "$THALA_HOST_ROOT/audit/egress/.state" 2>/dev/null || true)
    if ! thala_ctl_image_op verify-capture "$THALA_HOST_ROOT/audit/egress" \
        || ! thala_ctl_egress_capture_complete "$THALA_HOST_ROOT/audit/egress/$op_session.jsonl" "$op_session"; then
      echo "REFUSED 串接未完成或活躍 capture 不完整（session=${op_session:-無}）；保持 Drain、不刪保留容器 $previous_container。下一步：thala-ctl m5 egress-capture status 查原因，修正後重跑 thala-ctl rollback-image $image"
      return 3
    fi
    thala_ctl_image_op set new_session "$op_session" || true
  fi
  if [[ "$owned_drain" == true ]]; then
  output=$("$ctl" exec drain --reopen 2>&1) || {
    rc=$?
    docker stop -t 60 "$container" >/dev/null 2>&1 || true
    if [[ "$restore" == true ]]; then thala_ctl_image_result 4 '舊 image 重開檢查未通過；容器保持停止，請依 runbook 處理' "$output"; return 4; fi
    thala_ctl_image_result "$rc" "舊 image 尚未通過重開檢查；已停止替換容器，原容器保留為 $previous_container（可重試，或以 docker rm -f $container && docker rename $previous_container $container 復原）" "$output"
    return "$rc"
  }
  fi
  docker rm "$previous_container" >/dev/null || { echo 'FAILED 清除已停止原容器失敗'; return 4; }
  rm -f -- "$(thala_ctl_image_op_file)"
  if [[ "$restore" == true ]]; then
    mv -- "$THALA_HOST_ROOT/image-upgrade.json" "$THALA_HOST_ROOT/image-upgrade.restored-$(date -u +%Y%m%dT%H%M%SZ).json" || { echo 'FAILED 無法封存升級紀錄'; return 4; }
  fi
  if [[ "$force" == true ]]; then
    thala_ctl_image_result 0 "image=$image；--force 以 C8-C 語意處理執行中 job" "$output"
  else
    thala_ctl_image_result 0 "image=$image" "$output"
  fi
}
if [[ "${BASH_SOURCE[0]}" == "$0" ]]; then
  . "$(dirname "${BASH_SOURCE[0]}")/common.sh"
  [[ -z "${THALA_HOST_ENV:-}" ]] || . "$THALA_HOST_ENV"
  thala_ctl_rollback_image "$@"
fi
