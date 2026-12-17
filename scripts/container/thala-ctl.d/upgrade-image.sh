#!/usr/bin/env bash
set -euo pipefail
# R101-F15：新 session 必須完整且身分與啟動時相符；否則保留 Drain，不得接續同一凍結。
thala_ctl_upgrade_capture_ready() {
  local session="$1"
  thala_ctl_egress_capture_complete "$THALA_HOST_ROOT/audit/egress/$session.jsonl" "$session" || {
    echo 'REFUSED 新 capture session 不完整或身分／IP 與啟動時不符；保留 Drain，不得接續同一凍結'; return 3;
  }
}

thala_ctl_upgrade_image() {
  if [[ "${1:-}" == --help || "${1:-}" == -h ]]; then
    echo 'OK upgrade-image <tag> [--force]：drain、備份、替換 image，保留回退資訊'
    return 0
  fi
  local image="${1:-}" force=false previous backup output report rc=0 ctl directory run_label
  local labels metadata old_versions new_versions versions owned_drain=false capture_session="" freeze_status=""
  local chain=none chain_hint=""
  [[ $# -gt 0 ]] && shift
  if [[ "${1:-}" == --force ]]; then force=true; shift; fi
  if [[ $# -ne 0 || -z "$image" || "$image" == -* || -z "${THALA_HOST_ROOT:-}" ]]; then
    echo 'FAILED 需要 image tag 與 THALA_HOST_ROOT'; return 2
  fi
  ctl="${THALA_CTL:-$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)/thala-ctl}"
  output=$("$ctl" disk-guard 2>&1) || { rc=$?; thala_ctl_image_result "$rc" 'host 磁碟檢查未通過' "$output"; return "$rc"; }
  output=$(docker image inspect --format '{{ index .Config.Labels "thala.control-evidence" }}' "$image") || return 4
  thala_ctl_control_evidence_compatible "$output" || return 3
  output=$(THALA_IMAGE="$image" "$ctl" preflight 2>&1) || { rc=$?; thala_ctl_image_result "$rc" '新 image preflight 未通過' "$output"; return "$rc"; }
  previous=$(docker inspect --format '{{.Config.Image}}' "${THALA_CONTAINER:-thala-runtime}") || { echo 'FAILED 無法讀取前一 image'; return 4; }
  run_label=$(docker inspect --format '{{ index .Config.Labels "thala.installer-run" }}' "${THALA_CONTAINER:-thala-runtime}") || { echo 'FAILED 無法讀取 volume 歸屬'; return 4; }
  [[ -n "$run_label" && "$run_label" != '<no value>' ]] || { echo 'REFUSED 容器缺少 installer-run label'; return 3; }
  labels=$(docker image inspect --format '{{json .Config.Labels}}' "$image") || { echo 'FAILED 無法讀取新 image label'; return 4; }
  metadata=$(python3 - "$labels" <<'PY_LABELS'
import json, re, sys
labels = json.loads(sys.argv[1])
source = labels.get('org.opencontainers.image.revision', '')
assert re.fullmatch(r'[0-9a-f]{40}|[0-9a-f]{64}', source), 'source tree label 缺少或無效'
assert labels.get('thala.flavor') in ('prod', 'ci-release'), '只接受 prod 或 ci-release image'
for key in ('thala.daemon-protocol', 'thala.monitor-wire'):
    assert re.fullmatch(r'[1-9][0-9]*', labels.get(key, '')), key + ' label 缺少或無效'
schema = re.fullmatch(r'([0-9]+)\.\.=([0-9]+)', labels.get('thala.schema-range', ''))
assert schema and int(schema[1]) <= int(schema[2]), 'schema range label 缺少或無效'
print('image labels=' + json.dumps(labels, sort_keys=True))
PY_LABELS
) || { echo 'REFUSED 新 image 契約 label 不完整或無效'; return 3; }
  thala_ctl_verify_image_contract "$image" || { rc=$?; return "$rc"; }
  old_versions=$(docker run --rm --network none --read-only --entrypoint /bin/cat "$previous" /opt/thala/harness-versions.json) || { echo 'FAILED 無法讀取前一 image harness 版本'; return 4; }
  new_versions=$(docker run --rm --network none --read-only --entrypoint /bin/cat "$image" /opt/thala/harness-versions.json) || { echo 'FAILED 無法讀取新 image harness 版本'; return 4; }
  versions=$(python3 - "$old_versions" "$new_versions" <<'PY_VERSIONS'
import json, sys
previous, current = map(json.loads, sys.argv[1:])
assert isinstance(previous, dict) and isinstance(current, dict), 'harness 版本表無效'
print('harness versions previous=' + json.dumps(previous, sort_keys=True))
print('harness versions current=' + json.dumps(current, sort_keys=True))
PY_VERSIONS
) || { echo 'REFUSED image harness 版本表無效'; return 3; }
  freeze_status=$("$ctl" exec trial freeze status 2>&1) || { echo 'REFUSED 無法核對凍結狀態；未停止容器'; return 3; }
  if [[ -f "$THALA_HOST_ROOT/audit/egress/.state" && -f "$THALA_HOST_ROOT/audit/egress/.chain-pending.json" ]]; then
    # 新 session 已啟動但串接紀錄沒寫成：再封存會停掉 successor 並破壞可 chain-resume 的狀態。
    thala_ctl_image_result 3 "上一次串接尚未完成（.chain-pending.json 與 active capture session 並存）；未停止容器、未再次封存。下一步：thala-ctl m5 egress-capture chain-resume 補完串接（Drain 保持關閉），再重試"; return 3
  elif [[ -f "$THALA_HOST_ROOT/audit/egress/.state" ]]; then
    capture_session=$(sed -n 's/^session=//p' "$THALA_HOST_ROOT/audit/egress/.state")
    chain=seal
  elif [[ -f "$THALA_HOST_ROOT/audit/egress/.chain-pending.json" ]]; then
    # 前一次升級／回滾已封存舊 session 但尚未接續：重試時不再封存，成功後補完串接。
    chain=pending
  fi
  if [[ "$freeze_status" == *freeze=* && "$chain" == none ]]; then
    echo 'REFUSED 凍結期間缺少 active capture；未停止容器'; return 3
  fi
  if [[ "$chain" != none ]]; then
    declare -F thala_ctl_egress_chain_seal >/dev/null || . "$(dirname "${BASH_SOURCE[0]}")/egress-capture.sh"
    chain_hint='；capture 已封存待接續（.chain-pending.json）：新容器就緒後以 thala-ctl m5 egress-capture chain-resume 接續，成功前不得 drain --reopen'
  fi
  if [[ "$force" == false ]]; then
    output=$("$ctl" exec drain --reason upgrade --wait --timeout "${THALA_DRAIN_TIMEOUT:-120}" 2>&1) || { rc=$?; thala_ctl_image_result "$rc" '排空未完成；未停止容器' "$output"; return "$rc"; }
  else
    output=$("$ctl" exec drain --reason upgrade 2>&1) || { rc=$?; thala_ctl_image_result "$rc" '無法關閉升級派工閘門；未停止容器' "$output"; return "$rc"; }
  fi
  if [[ "$output" == *opened=true* ]]; then owned_drain=true; fi
  if [[ "$chain" == seal ]]; then
    # 停止任何東西之前先確認：session 仍完整、已排空（active job＝0）。
    output=$(thala_ctl_egress_chain_precheck "$ctl" "$capture_session") || { rc=$?; printf '%s\n' "$output"; return "$rc"; }
  fi
  # v8：停止舊容器前先正規化受管 repo 的共用物件權限（見 common.sh；舊版 gc-readback 留下的 0440／0640 會讓
  # 新容器的 daemon 拒絕啟動）。沒有偏差時不做任何事；失敗則不停止容器。
  output=$(thala_ctl_normalize_shared_objects 2>&1) \
    || { thala_ctl_image_result 4 '無法正規化受管 repo 的共用物件權限；未停止容器（若訊息指出非 Core 擁有的物件檔，先由 root 修正其擁有者）' "$output"; return 4; }
  backup="image-upgrade-$(date -u +%Y%m%dT%H%M%S)-${RANDOM}.sqlite"
  output=$(docker exec --user thala-core -e THALA_CONFIG=/etc/thala/daemon.json \
    "${THALA_CONTAINER:-thala-runtime}" /releases/current/thala-core --backup-to "/state/backups/$backup" 2>&1) || { thala_ctl_image_result 4 '升級前備份失敗；未停止容器' "$output"; return 4; }
  directory="$THALA_HOST_ROOT"
  mkdir -p "$directory"
  python3 - "$directory/image-upgrade.json" "$previous" "$image" "$backup" "$force" <<'PY'
import json, os, sys, tempfile
path, previous, image, backup, force = sys.argv[1:]
fd, temporary = tempfile.mkstemp(prefix='.image-upgrade-', dir=os.path.dirname(path))
with os.fdopen(fd, 'w') as target:
    json.dump(dict(previous_image=previous, image=image, backup=backup, force=force == 'true'), target)
    target.flush(); os.fsync(target.fileno())
os.replace(temporary, path)
fd = os.open(os.path.dirname(path), os.O_RDONLY); os.fsync(fd); os.close(fd)
PY
  # R101-F15d：替換容器前寫入操作紀錄（容器 id、Drain 歸屬與 gate、capture session）。
  local op_old_id="" op_seq=""
  op_old_id="$(docker inspect --format '{{.Id}}' "${THALA_CONTAINER:-thala-runtime}" 2>/dev/null)" || op_old_id=""
  [[ "$owned_drain" != true || "$chain" == none ]] || op_seq="$(thala_ctl_image_op_open_drain_seq "$ctl")"
  thala_ctl_image_op begin upgrade-image "$image" "$op_old_id" "$owned_drain" "$op_seq" "$THALA_HOST_ROOT/audit/egress" || {
    echo 'FAILED 無法寫入操作紀錄（audit/image-op-pending.json）；未停止容器'; return 4; }
  if [[ "$chain" == seal ]]; then
    # 容器仍執行中、Drain 生效：正常停止舊 session（不標 invalid），再替換容器。
    output=$(thala_ctl_egress_chain_seal "$ctl" upgrade-image) || { rc=$?; printf '%s\n' "$output"; return "$rc"; }
  fi
  docker stop -t 60 "${THALA_CONTAINER:-thala-runtime}" >/dev/null || { echo "FAILED 停止容器失敗${chain_hint}"; return 4; }
  docker rm "${THALA_CONTAINER:-thala-runtime}" >/dev/null || { echo "FAILED 移除已停止容器失敗${chain_hint}"; return 4; }
  output=$(THALA_IMAGE="$image" "$ctl" up --resume-fresh --installer-run "$run_label" 2>&1) || { rc=$?; thala_ctl_image_result "$rc" "新 image 啟動失敗；備份=$backup${chain_hint}" "$output"; return "$rc"; }
  thala_ctl_image_op set new_container_id "$(docker inspect --format '{{.Id}}' "${THALA_CONTAINER:-thala-runtime}" 2>/dev/null || true)" || true
  output=$("$ctl" exec doctor --strict 2>&1) || {
    rc=$?
    # Strict can fail before rendering its report. Fetch the read-only doctor
    # view separately; this exposes kind/detail, never credential file contents.
    report=$("$ctl" exec doctor --json 2>&1) || true
    printf '%s\n' "$report" | sed 's/^/  /' >&2
    # doctor errors (including thala exit 3) are container-command failures: FAILED/4, never REFUSED.
    rc=4
    thala_ctl_image_result 4 "新 image doctor 檢查未通過；備份=$backup；下一步：thala-ctl rollback-image $previous，或修正後重試 thala-ctl upgrade-image $image${chain_hint}" "$output"
    return "$rc"
  }
  # 替換容器前取得的凍結狀態可能已過期（排空等待期間有人安裝了凍結）：doctor 通過後重新查一次再決定。
  freeze_status=$("$ctl" exec trial freeze status 2>&1) || { thala_ctl_image_result 4 "無法確認試跑凍結狀態；保留 Drain，下一步 rollback-image${chain_hint}" "$freeze_status"; return 4; }
  if thala_ctl_trial_freeze_absent "$freeze_status"; then
    echo '無 active 試跑凍結：略過 rc-subset' >&2
  else
    output=$(THALA_M5_RUNTIME_IMAGE="$image" "$ctl" m5 rc-subset 2>&1) || { thala_ctl_image_result 4 "新 image rc-subset 未通過；保留 Drain，下一步 rollback-image${chain_hint}" "$output"; return 4; }
  fi
  if [[ "$chain" != none ]]; then
    # R101-F15：新容器 doctor 與 rc-subset 都通過後，才為新容器身分啟動新 session 並寫串接紀錄；
    # 新 session 就緒之前不解除 Drain。
    output=$(thala_ctl_egress_chain_resume "$ctl") || { rc=$?; printf '%s\n' "$output"; return "$rc"; }
    capture_session=$(sed -n 's/^session=//p' "$THALA_HOST_ROOT/audit/egress/.state")
    thala_ctl_upgrade_capture_ready "$capture_session" || return 3
  fi
  if [[ "$owned_drain" == true ]]; then
    local reopen_timeout="${THALA_UPGRADE_REOPEN_TIMEOUT:-150}" reopen_poll="${THALA_UPGRADE_REOPEN_POLL:-3}"
    local reopen_start=$SECONDS reopen_elapsed=0 reopen_wait reopen_output=""
    if [[ ! "$reopen_timeout" =~ ^[0-9]+$ || ! "$reopen_poll" =~ ^[1-9][0-9]*$ ]]; then
      thala_ctl_image_result 4 '重開等待時間設定無效'; return 4
    fi
    reopen_timeout=$((10#$reopen_timeout))
    reopen_poll=$((10#$reopen_poll))
    while :; do
      rc=0
      output=$("$ctl" exec drain --reopen 2>&1) || rc=$?
      if [[ -n "$reopen_output" ]]; then reopen_output+=$'\n'; fi
      reopen_output+="$output"
      if [[ "$rc" == 0 ]]; then output="$reopen_output"; break; fi
      if [[ "$rc" != 3 || "$output" != *維護中* ]]; then
        thala_ctl_image_result "$rc" "新 image 尚未通過重開檢查；備份=$backup" "$reopen_output"; return "$rc"
      fi
      reopen_elapsed=$((SECONDS - reopen_start))
      if (( reopen_elapsed >= reopen_timeout )); then
        thala_ctl_image_result 3 "新 image 尚未通過重開檢查；已重試 ${reopen_elapsed} 秒；下一步：thala-ctl exec drain --reopen；備份=$backup" "$reopen_output"; return 3
      fi
      reopen_wait=$((reopen_timeout - reopen_elapsed))
      (( reopen_wait > reopen_poll )) && reopen_wait=$reopen_poll
      sleep "$reopen_wait"
    done
  fi

  rm -f -- "$(thala_ctl_image_op_file)"
  if [[ "$force" == true ]]; then
    thala_ctl_image_result 0 "image=$image；--force 以 C8-C 語意處理執行中 job；備份=$backup" "$metadata" "$versions" "$output"
  else
    thala_ctl_image_result 0 "image=$image；備份=$backup" "$metadata" "$versions" "$output"
  fi
}
if [[ "${BASH_SOURCE[0]}" == "$0" ]]; then
  . "$(dirname "${BASH_SOURCE[0]}")/common.sh"
  [[ -z "${THALA_HOST_ENV:-}" ]] || . "$THALA_HOST_ENV"
  thala_ctl_upgrade_image "$@"
fi
