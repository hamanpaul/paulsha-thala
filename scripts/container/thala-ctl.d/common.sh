# thala-ctl 共用函式。子命令檔只定義 thala_ctl_<命令>，由入口 source。
thala_ctl_is_shared() { [[ "${THALA_DEPLOYMENT:-container}" == container-shared ]]; }
thala_ctl_ok() { printf 'OK %s\n' "$*"; }
thala_ctl_refused() { printf 'REFUSED %s\n' "$*"; exit 3; }
thala_ctl_failed() { printf 'FAILED %s\n' "$*"; exit 4; }
thala_ctl_timeout() { printf 'FAILED %s\n' "$*"; exit 5; }
thala_ctl_usage() { printf 'FAILED %s\n' "$*"; exit 2; }

# Image transitions print their sole verdict on the first stdout line (§3.5);
# nested command output is buffered by callers and appended indented below it.
thala_ctl_image_result() {
  local status="$1" detail="$2" diagnostic verdict
  shift 2
  case "$status" in 0) verdict=OK;; 3) verdict=REFUSED;; *) verdict=FAILED;; esac
  printf '%s %s\n' "$verdict" "$detail"
  for diagnostic in "$@"; do
    [[ -z "$diagnostic" ]] || printf '%s\n' "$diagnostic" | sed 's/^/  /'
  done
}

# worktree 現場掃描可能在啟動後短暫競爭；其他錯誤立即回傳。
thala_ctl_doctor_strict_settle() {
  local output rc elapsed wait_time start=$SECONDS
  local interval=${THALA_CTL_DOCTOR_SETTLE_INTERVAL:-3} limit=${THALA_CTL_DOCTOR_SETTLE_SECS:-60}
  if [[ ! "$interval" =~ ^[0-9]+$ || ! "$limit" =~ ^[0-9]+$ ]]; then
    printf '%s\n' 'doctor 等待時間設定無效'
    return 4
  fi
  while :; do
    if output=$("$ctl" exec doctor --strict 2>&1); then
      printf '%s\n' "$output"
      return 0
    else
      rc=$?
    fi
    elapsed=$((SECONDS - start))
    if [[ "$output" != *'無法完成 worktree 檢查'* ]] || (( elapsed >= limit )); then
      printf '%s\n' "$output"
      return "$rc"
    fi
    printf 'doctor --strict 重試：%s\n' "$output" >&2
    wait_time=$interval
    (( wait_time > limit - elapsed )) && wait_time=$((limit - elapsed))
    (( wait_time > 0 )) && sleep "$wait_time"
  done
}

# M5 §5.7 (f)：rc-subset 是「試跑凍結下的子集重跑」，清單來自 active 凍結。沒有 active 凍結時沒有清單可跑，
# 一般（非試跑）的 image 升級／回滾不得因此失敗（M4 F-DR4）。
# 參數是 `thala-ctl exec trial freeze status` 的輸出。只有明確回報 none 才回傳 0（略過）；
# 有凍結或輸出無法判讀一律回傳 1（必須跑 rc-subset）。查詢本身失敗由呼叫端在動手前拒絕。
thala_ctl_trial_freeze_absent() {
  printf '%s\n' "$1" | grep -Eqx '[[:space:]]*none[[:space:]]*'
}

# v8：受管 repo 的共用物件（<repo_dir>/.git/objects）必須是一般檔 0444、目錄 0755，否則 daemon 的啟動檢查
# 拒絕啟動。舊版 `m5 gc-readback` 以 root 執行 git gc 後只還原擁有者，會留下 0440／0640。替換容器
# （upgrade-image／rollback-image）之前，在仍在執行的容器內以 Core 身分正規化；repo 路徑取自 daemon 設定。
# 腳本經 stdin 寫入容器內的暫存檔，核對 SHA-256 後才執行：輸入被截斷或為空時雜湊不符，不會被當成成功。
# 任何失敗都回非 0，呼叫端不得停止容器。
thala_ctl_normalize_shared_objects() {
  local script sum
  script="$(dirname "${BASH_SOURCE[0]}")/normalize-shared-objects.py"
  sum="$(sha256sum < "$script" | cut -d' ' -f1)" && [[ "$sum" =~ ^[0-9a-f]{64}$ ]] || return 4
  # shellcheck disable=SC2016
  docker exec -i --user thala-core -e THALA_CONFIG=/etc/thala/daemon.json \
    "${THALA_CONTAINER:-thala-runtime}" sh -c \
    'set -eu; f=$(mktemp /tmp/thala-normalize.XXXXXXXX); trap '"'"'rm -f "$f"'"'"' EXIT; cat > "$f"; printf "%s  %s\n" "$1" "$f" | sha256sum -c --status; python3 -I "$f"' \
    thala-normalize "$sum" < "$script"
}

thala_ctl_load_env() {
  if [[ -n "${THALA_HOST_ENV:-}" ]]; then
    set -a
    # shellcheck disable=SC1090
    . "$THALA_HOST_ENV"
    set +a
  fi
  : "${THALA_CONTAINER:=thala-runtime}"
}

thala_ctl_require() {
  local name="$1"
  if [[ -z "${!name:-}" ]]; then
    thala_ctl_usage "缺少 ${name}"
  fi
}

# 掛載根與目的地父目錄一次建立；逐元件檢查，不能穿過 symlink。
thala_ctl_stable_dir() {
  local path="$1" mode="${2:-0755}" current="/" part
  [[ "$path" == /* ]] || thala_ctl_usage "host 路徑必須為絕對路徑"
  local -a parts
  IFS=/ read -r -a parts <<< "$path"
  for part in "${parts[@]}"; do
    [[ -n "$part" ]] || continue
    [[ "$part" != . && "$part" != .. ]] || thala_ctl_refused "host 路徑含相對元件"
    current="${current%/}/$part"
    [[ ! -L "$current" ]] || thala_ctl_refused "穩定父目錄是 symlink"
    if [[ -e "$current" ]]; then
      [[ -d "$current" ]] || thala_ctl_refused "穩定父目錄不是目錄"
    else
      mkdir -m "$mode" -- "$current" || thala_ctl_failed "無法建立穩定父目錄"
    fi
  done
}

thala_ctl_volumes() {
  printf '%s\n' thala-state thala-git thala-claim thala-releases
}

thala_ctl_run_args() {
  local pids="${THALA_PIDS_LIMIT:-4096}"
  # 一項一行，供安全設定測試逐項核對。
  local -a identity=(
    --cap-add=DAC_OVERRIDE
    --cap-add=SETUID
    --cap-add=SETGID
    --cap-add=CHOWN
    --cap-add=FOWNER
    --cap-add=KILL
  )
  local run=mode=0755
  if thala_ctl_is_shared; then
    # 全部程序使用部署帳號，不需要切換身分，也就不需要任何 capability。
    identity=(--user "$(id -u):$(id -g)")
    run="mode=0700,uid=$(id -u),gid=$(id -g)"
  fi
  THALA_CTL_RUN_ARGS=(
    --read-only
    --tmpfs "/run/thala:rw,nosuid,nodev,$run"
    --tmpfs /tmp:rw,nosuid,nodev,exec,mode=1777
    --cap-drop=ALL
    "${identity[@]}"
    --security-opt no-new-privileges
    --pids-limit "$pids"
    --log-driver json-file
    --log-opt max-size=50m
    --log-opt max-file=5
  )
  if [[ -n "${THALA_MEMORY:-}" ]]; then
    THALA_CTL_RUN_ARGS+=(--memory "$THALA_MEMORY")
  fi
  if [[ -n "${THALA_DOCKER_NETWORK:-}" ]]; then
    THALA_CTL_RUN_ARGS+=(--network "$THALA_DOCKER_NETWORK")
  fi
}

thala_ctl_mount_args() {
  thala_ctl_require THALA_HOST_ROOT
  THALA_CTL_MOUNT_ARGS=(
    --mount "type=volume,src=thala-state,dst=/state"
    --mount "type=volume,src=thala-git,dst=/git"
    --mount "type=volume,src=thala-claim,dst=/claim"
    --mount "type=volume,src=thala-releases,dst=/releases"
    --mount "type=bind,src=${THALA_HOST_ROOT}/monitor-consumer,dst=/run/thala-consumer"
    --mount "type=bind,src=${THALA_HOST_ROOT}/skills,dst=/skills,readonly"
    --mount "type=bind,src=${THALA_HOST_ROOT}/creds,dst=/run/thala-cred-src,readonly"
    --mount "type=bind,src=${THALA_HOST_ROOT}/config,dst=/etc/thala,readonly"
  )
}

thala_ctl_container_running() {
  if thala_ctl_is_direct; then
    thala_ctl_direct_systemctl is-active --quiet "$THALA_DIRECT_UNIT"
    return $?
  fi
  local state
  state="$(docker inspect --format '{{.State.Running}}' "$THALA_CONTAINER" 2>/dev/null || true)"
  [[ "$state" == "true" ]]
}

thala_ctl_exec_raw() {
  thala_ctl_exec_user thala-core "$@"
}

# Envelope status and resume consume caller-provided control-group samples.
thala_ctl_caller_stdin_required() {
  local -a pos=()
  local has_control_group_stdin=0
  while (( $# > 0 )); do
    case "$1" in
      --config)
        shift
        (( $# > 0 )) || return 1
        shift
        ;;
      --config=*) shift ;;
      --control-group-stdin) has_control_group_stdin=1; shift ;;
      -*) shift ;;
      *)
        pos+=("$1")
        shift
        ;;
    esac
  done
  [[ "${pos[0]:-}" == "trial" \
    && "${pos[1]:-}" == "envelope" \
    && ( "${pos[2]:-}" == "status" || "${pos[2]:-}" == "resume" ) \
    && "$has_control_group_stdin" -eq 1 ]]
}

# 保留 100～105 作為命令已執行的收據；Docker 自身的退出 1 不會被誤認成 health=1。
thala_ctl_exec_user() {
  local user="$1" status=0
  shift
  if thala_ctl_is_direct && [[ "$user" != thala-core ]]; then return 4; fi
  local -a command_args=("$@")
  local -a exec_env=()
  if [[ -n "${THALA_OP_ID:-}" ]]; then
    exec_env+=(-e "THALA_OP_ID=${THALA_OP_ID}")
  fi
  local ops_fd
  if thala_ctl_ops_stdin_required "$@"; then
    # host owner 才能讀原檔；不掛入容器，也不接受 caller stdin／路徑覆寫。
    thala_ctl_require THALA_HOST_ROOT
    if ! exec {ops_fd}<"${THALA_HOST_ROOT}/audit/ops.jsonl"; then
      printf 'REFUSED 無法讀取 host ops.jsonl\n' >&2
      return 3
    fi
    exec_env+=(-i -e THALA_OPS_LOG=)
    if [[ "${command_args[0]:-}" == "report" ]]; then
      command_args+=(--ops-stdin)
    fi
  else
    exec {ops_fd}<&0
    if thala_ctl_caller_stdin_required "${command_args[@]}"; then
      exec_env+=(-i)
    fi
  fi
  # shellcheck disable=SC2016
  local receipt='"$@"; status=$?; case "$status" in 0|1|2|3|4|5) exit $((100 + status));; *) exit 106;; esac'
  if thala_ctl_is_shared; then
    thala_ctl_shared_exec "$receipt" "$ops_fd" "${#exec_env[@]}" "${exec_env[@]}" "${command_args[@]}" || status=$?
    exec {ops_fd}<&-
    if (( status >= 100 && status <= 105 )); then return "$((status - 100))"; fi
    return 4
  fi
  if thala_ctl_is_direct; then
    local program_root
    program_root="$(thala_ctl_config_value paths.program_root)" || { exec {ops_fd}<&-; return 4; }
    local -a direct_env=("THALA_CONFIG=$THALA_DIRECT_CONFIG" "THALA_RUN_DIR=$THALA_DIRECT_RUN_DIR" "PATH=$THALA_DIRECT_RUNTIMES/current/harness/bin:$THALA_DIRECT_RUNTIMES/current/node/bin:$THALA_DIRECT_RUNTIMES/current/rust/cargo/bin:$THALA_DIRECT_RUNTIMES/current/thala/bin:/usr/local/bin:/usr/bin:/bin" "LANG=C.UTF-8" "HOME=${HOME:-}" "USER=${USER:-}")
    if [[ "${command_args[0]:-}" == sync-target || "${command_args[0]:-}" == repo ]]; then
      local name
      for name in SSH_AUTH_SOCK XDG_CONFIG_HOME GIT_CONFIG_GLOBAL; do
        [[ ! -v "$name" ]] || direct_env+=("$name=${!name}")
      done
    fi
    [[ -z "${THALA_OP_ID:-}" ]] || direct_env+=("THALA_OP_ID=$THALA_OP_ID")
    if thala_ctl_ops_stdin_required "$@"; then direct_env+=("THALA_OPS_LOG="); fi
    if thala_ctl_ops_stdin_required "$@" || thala_ctl_caller_stdin_required "$@"; then
      env -i "${direct_env[@]}" "$program_root/bin/thala" "${command_args[@]}" <&"$ops_fd" || status=$?
    else
      env -i "${direct_env[@]}" "$program_root/bin/thala" "${command_args[@]}" </dev/null || status=$?
    fi
    exec {ops_fd}<&-
    case "$status" in 0|1|2|3|4|5) return "$status";; *) return 4;; esac
  fi
  docker exec "${exec_env[@]}" --user "$user" "$THALA_CONTAINER" sh -c '
    if [ -f /etc/thala/daemon.json ]; then
      THALA_CONFIG=/etc/thala/daemon.json
    else
      THALA_CONFIG=/opt/thala/daemon.default.json
    fi
    export THALA_CONFIG
    '"$receipt"'
  ' thala-ctl thala "${command_args[@]}" <&"$ops_fd" || status=$?
  exec {ops_fd}<&-
  if (( status >= 100 && status <= 105 )); then
    return "$((status - 100))"
  fi
  return 4
}

thala_ctl_exec_mapped() {
  local out="" status=0
  out="$(thala_ctl_exec_raw "$@" 2>&1)" || status=$?
  # health 的 1／2 只在 health 路徑保留；一般容器內失敗一律退出 4。
  if (( status == 1 )); then status=4; fi
  case "$status" in
    0) printf 'OK thala 命令完成\n%s\n' "$out" ;;
    3) printf 'REFUSED thala 命令拒絕\n%s\n' "$out" ;;
    5)
      if [[ "${1:-}" == pause ]]; then
        printf 'FAILED 暫停等待逾時\n%s\n' "$out"
      else
        printf 'FAILED 容器內命令等待逾時\n%s\n' "$out"
      fi ;;
    *) printf 'FAILED thala 或 Docker 命令失敗\n%s\n' "$out" ;;
  esac
  return "$status"
}

thala_ctl_probe_image() {
  if [[ -n "${THALA_IMAGE:-}" ]]; then
    printf '%s\n' "$THALA_IMAGE"
    return 0
  fi
  local img=""
  if declare -F thala_ctl_container_running >/dev/null 2>&1 && thala_ctl_container_running; then
    img="$(docker inspect --format '{{.Image}}' "${THALA_CONTAINER:-thala-runtime}" 2>/dev/null || true)"
    if [[ -n "$img" ]]; then
      printf '%s\n' "$img"
      return 0
    fi
  fi
  local cand
  for cand in thala-ci thala-ci:local thala thala:local; do
    if docker image inspect "$cand" >/dev/null 2>&1; then
      printf '%s\n' "$cand"
      return 0
    fi
  done
  return 1
}

if ! declare -F thala_disk_free_bytes >/dev/null 2>&1; then
  thala_disk_free_bytes() {
    local target="$1"
    if [[ -n "${THALA_TEST_FREE_BYTES:-}" ]]; then
      printf '%s\n' "$THALA_TEST_FREE_BYTES"
      return 0
    fi

    if thala_ctl_is_direct; then
      local direct_out
      direct_out="$(df -B1 --output=avail -- "$target" 2>/dev/null | awk 'NR==2 { print $1 }')" || true
      [[ "$direct_out" =~ ^[0-9]+$ ]] || thala_ctl_failed "無法取得路徑可用空間：$target"
      printf '%s\n' "$direct_out"
      return 0
    fi

    # 1. 若 target 為 Docker volume 或其掛載路徑，以唯讀掛載該 volume 的一次性容器量測
    local vol="" candidate=""
    if [[ "$target" =~ /volumes/([^/]+)/_data/?$ ]] || [[ "$target" =~ /volumes/([^/]+)/?$ ]]; then
      candidate="${BASH_REMATCH[1]}"
    elif [[ "$target" != /* ]]; then
      candidate="$target"
    fi

    if [[ -n "$candidate" ]] && docker volume inspect "$candidate" >/dev/null 2>&1; then
      vol="$candidate"
    fi

    if [[ -n "$vol" ]]; then
      local img="" vol_out=""
      img="$(thala_ctl_probe_image 2>/dev/null)" || true
      if [[ -n "$img" ]]; then
        vol_out="$(docker run --rm --network none --entrypoint df \
          --mount "type=volume,src=${vol},dst=/probe,readonly" \
          "$img" -B1 --output=avail /probe 2>/dev/null | awk 'NR==2 { print $1 }')" || true
        if [[ "$vol_out" =~ ^[0-9]+$ ]]; then
          printf '%s\n' "$vol_out"
          return 0
        fi
      fi
    fi

    # 2. 嘗試由 host df 讀取可用空間
    local host_out=""
    host_out="$(df -B1 --output=avail -- "$target" 2>/dev/null | awk 'NR==2 { print $1 }')" || true
    if [[ "$host_out" =~ ^[0-9]+$ ]]; then
      printf '%s\n' "$host_out"
      return 0
    fi

    # 3. 若 host df 失敗（例如非 root 對 Docker volume 目錄無讀取權限），比對 volume inspect 或以 bind 掛載量測
    if [[ "$target" == /* ]]; then
      if [[ -z "$vol" ]]; then
        local vname vmount
        while IFS= read -r vname; do
          [[ -n "$vname" ]] || continue
          vmount="$(docker volume inspect --format '{{.Mountpoint}}' "$vname" 2>/dev/null || true)"
          if [[ -n "$vmount" && ( "$target" == "$vmount" || "$target" == "$vmount/"* ) ]]; then
            vol="$vname"
            break
          fi
        done < <(docker volume ls --format '{{.Name}}' 2>/dev/null || true)
      fi

      local img="" container_out=""
      img="$(thala_ctl_probe_image 2>/dev/null)" || true
      if [[ -n "$img" ]]; then
        if [[ -n "$vol" ]]; then
          container_out="$(docker run --rm --network none --entrypoint df \
            --mount "type=volume,src=${vol},dst=/probe,readonly" \
            "$img" -B1 --output=avail /probe 2>/dev/null | awk 'NR==2 { print $1 }')" || true
        else
          container_out="$(docker run --rm --network none --entrypoint df \
            --mount "type=bind,src=${target},dst=/probe,readonly" \
            "$img" -B1 --output=avail /probe 2>/dev/null | awk 'NR==2 { print $1 }')" || true
        fi
        if [[ "$container_out" =~ ^[0-9]+$ ]]; then
          printf '%s\n' "$container_out"
          return 0
        fi
      fi
    fi

    thala_ctl_failed "無法取得路徑可用空間：$target"
  }
fi


thala_ctl_gib_bytes() {
  python3 - "$1" <<'PY'
from decimal import Decimal, InvalidOperation
import sys
try:
    value = Decimal(sys.argv[1])
    if not value.is_finite() or value < 0:
        raise ValueError()
    print(int(value * 1024**3))
except (InvalidOperation, ValueError):
    raise SystemExit(2)
PY
}

# 一行一個已驗證的絕對路徑。種入、啟動及磁碟守衛共用設定檢查。
thala_ctl_direct_repo_dirs() {
  python3 -I "$(dirname -- "${BASH_SOURCE[0]}")/seed-repo.py" --direct-paths "$THALA_DIRECT_CONFIG" "$@"
}

thala_ctl_disk_paths() {
  if [[ -n "${THALA_HOST_DISK_PATHS:-}" ]]; then
    # shellcheck disable=SC2086
    printf '%s\n' $THALA_HOST_DISK_PATHS
    return 0
  fi
  if thala_ctl_is_direct; then
    local path mount repos state runtime release
    local -a mounts=() dirs=()
    repos="$(thala_ctl_direct_repo_dirs --disk)" || return 1
    [[ -z "$repos" ]] || mapfile -t dirs <<< "$repos"
    state="$(thala_ctl_config_value paths.state_dir)" || return 1
    runtime="$(thala_ctl_config_value paths.runtime_root)" || return 1
    release="$(thala_ctl_config_value paths.release_root)" || return 1
    for path in "$state" "${dirs[@]}" "$runtime" "$release"; do
      [[ -n "$path" ]] || return 1
      mount="$(findmnt -n -o TARGET -T "$path")" || return 1
      [[ -n "$mount" ]] || return 1
      mounts+=("$mount")
    done
    printf '%s\n' "${mounts[@]}" | awk '!seen[$0]++'
    return
  fi
  findmnt -n -t 9p -o TARGET 2>/dev/null || true
  docker info --format '{{.DockerRootDir}}' 2>/dev/null || true
}

thala_ctl_ack_docker_api() {
  local config
  config="$(thala_ctl_config_path)"
  [[ -f "$config" ]] || { printf 'false\n'; return 0; }
  python3 - "$config" <<'PY'
import json, sys
try:
    data = json.load(open(sys.argv[1], encoding="utf-8"))
except Exception:
    print("false")
    raise SystemExit
print("true" if data.get("docker_api_reachable_ack") is True else "false")
PY
}

thala_ctl_cap_ok() {
  local cap="${1:-}"
  cap="$(printf '%s' "$cap" | tr 'A-F' 'a-f' | sed 's/^0x//; s/^0*//')"
  if thala_ctl_is_shared; then [[ "${cap:-0}" == 0 ]]; else [[ "${cap:-0}" == eb ]]; fi
}

# v7 host evidence parser compatibility is independent of SQLite schema.
thala_ctl_control_evidence_compatible() {
  [[ "$1" == m5-control-2 ]] || { printf 'REFUSED image 不支援 m5-control-2 證據契約\n' >&2; return 3; }
}

# 唯讀核對 image label 與 daemon 自報的契約；舊版例外只適用指定的 previous_image。
thala_ctl_verify_image_contract() {
  local image="$1" previous="${2:-}" labels info details legacy
  if ! labels="$(docker image inspect --format '{{json .Config.Labels}}' "$image" 2>/dev/null)"; then
    printf 'FAILED 無法讀取 image label\n' >&2; return 4
  fi
  local -a identity=()
  ! thala_ctl_is_shared || identity=(--user "$(id -u):$(id -g)" --cap-drop=ALL --security-opt no-new-privileges)
  if ! info="$(docker run --rm --network none --read-only "${identity[@]}" --entrypoint /opt/thala/bin/thala-daemon "$image" --build-info 2>/dev/null)"; then
    printf 'FAILED 無法讀取 image binary 契約\n' >&2; return 4
  fi
  if [[ -n "$previous" && "$image" == "$previous" ]] && legacy="$(python3 -I -c '
import json, sys
try:
    info = json.loads(sys.argv[1])
    if not isinstance(info, dict) or "daemon_protocol" in info or "monitor_wire" in info:
        sys.exit(1)
    try:
        labels = json.loads(sys.argv[2])
    except ValueError:
        labels = None
    if not isinstance(labels, dict):
        labels = {}
    print(" ".join(f"{key}={json.dumps(labels.get(key), ensure_ascii=True)}" for key in
                   ("thala.daemon-protocol", "thala.monitor-wire", "thala.schema-range")))
except (ValueError, TypeError):
    sys.exit(1)
' "$info" "$labels")"; then
    printf 'WARN image %s 是 a3label-a2 之前建的舊版 image；binary 未自報協定版本，未核對協定 label：%s\n' "$image" "$legacy" >&2
    return 0
  fi
  if details="$(python3 -I "$(dirname "${BASH_SOURCE[0]}")/image-contract.py" verify "$labels" "$info" 2>&1)"; then
    return 0
  fi
  printf 'REFUSED image 契約不符，未停止容器\n%s\n' "$details" >&2
  return 3
}

# R101-F15d：upgrade-image／rollback-image 的 host 端操作紀錄（替換容器前寫入，整個操作成功才移除）。
thala_ctl_image_op_file() { printf '%s\n' "$THALA_HOST_ROOT/audit/image-op-pending.json"; }
thala_ctl_image_op() {
  local action="$1"
  shift
  python3 "$(dirname "${BASH_SOURCE[0]}")/image-op-state.py" "$action" "$(thala_ctl_image_op_file)" "$@"
}
# 目前開著的 drain gate 的 opened_seq（沒有或讀不到則為空；讀取失敗不影響既有流程）。
thala_ctl_image_op_open_drain_seq() {
  local text=""
  text="$("$1" exec drain status --json 2>/dev/null)" || return 0
  python3 -c '
import json, sys
text = sys.argv[1]
try:
    gates = json.loads(text[text.index("{"):]).get("gates", [])
except (ValueError, TypeError):
    sys.exit(0)
for gate in gates:
    if gate.get("reason") == "drain" and gate.get("closed_seq") is None:
        print(gate.get("opened_seq"))
        break' "$text" || true
}

# 目前 daemon 的就緒紀錄，每次啟動都不同。未就緒時沒有輸出。
thala_ctl_daemon_ready() {
  if thala_ctl_is_direct; then
    cat -- "$(thala_ctl_config_value paths.state_dir)/daemon-ready.json" 2>/dev/null || true
  else
    docker exec --user 0 "$THALA_CONTAINER" cat /state/daemon-ready.json 2>/dev/null || true
  fi
}

# SIGHUP 會重新啟動 daemon。參數是送出訊號前的就緒紀錄，等新的 daemon 就緒才返回。
# 同 UID 的直接部署與單一帳號容器另外等 daemon 與 Core 載入 repo 登記，其餘部署沒有這項查詢。
thala_ctl_wait_reloaded() {
  local before="$1" timeout="${THALA_HEALTH_TIMEOUT_SECS:-120}" start=$SECONDS ready out stage
  while :; do
    stage='新的 daemon 尚未就緒'
    ready="$(thala_ctl_daemon_ready)"
    if [[ -n "$ready" && "$ready" != "$before" ]]; then
      thala_ctl_is_direct || return 0
      stage='daemon 與 Core 尚未載入 repo 登記'
      if out="$(thala_ctl_exec_raw repo list 2>&1)" || [[ "$out" == *'線上登記只支援'* ]]; then
        case "$out" in
          *'請先確認 daemon 與 Core'*|*'尚未取得 daemon 與 Core'*|*待載入*) ;;
          *) return 0 ;;
        esac
      fi
    fi
    (( SECONDS - start < timeout )) || thala_ctl_timeout "已送出 SIGHUP，但等待逾時：$stage"
    sleep 0.5
  done
}

# 等待 release 收斂：參數為預期 release 與可選逾時秒數；
# THALA_RELEASE_SETTLE_TIMEOUT 預設 300 秒，THALA_RELEASE_SETTLE_POLL 預設 2 秒。
# 回傳 0 表示收斂，4 表示已回滾或拒絕且 current 不符，5 表示逾時。
# 回傳前輸出 current、promotion 與 release_switch 的最後觀測結果；只讀取狀態。
thala_ctl_wait_release_settled() {
  local expected="${1:?}" timeout="${2:-${THALA_RELEASE_SETTLE_TIMEOUT:-300}}"
  local poll="${THALA_RELEASE_SETTLE_POLL:-2}" start=$SECONDS release drain parsed
  local current=unknown promotion=unknown gate=open result
  while :; do
    release="$(thala_ctl_exec_raw release status 2>/dev/null)" &&
      drain="$(thala_ctl_exec_raw drain status --json 2>/dev/null)" &&
      parsed="$(python3 -c '
import json, sys
try:
    release = json.loads(sys.argv[1])
    drain = json.loads(sys.argv[2])
    current = release["current"]
    promotion = release["promotion"]
    gates = drain["gates"]
    if (current is not None and not isinstance(current, str)) or (promotion is not None and not isinstance(promotion, str)) or not isinstance(gates, list):
        raise ValueError()
    opened = any(g["reason"] == "release_switch" and g["closed_seq"] is None for g in gates)
    print(current or "none", promotion or "none", "open" if opened else "closed")
except (ValueError, TypeError, KeyError):
    sys.exit(1)
' "$release" "$drain" 2>/dev/null)" && read -r current promotion gate <<< "$parsed" || { current=unknown; promotion=unknown; gate=open; }
    result=""
    if [[ "${current#build-}" == "${expected#build-}" && "$gate" == closed ]]; then
      case "$promotion" in requested|waiting_drain|backed_up|switched|rolling_back|unknown) ;; *) result=0;; esac
    elif [[ "${current#build-}" != "${expected#build-}" ]]; then
      case "$promotion" in rolled_back|refused) result=4;; esac
    fi
    if [[ -z "$result" ]] && (( SECONDS - start >= timeout )); then result=5; fi
    if [[ -n "$result" ]]; then
      printf 'release current=%s promotion=%s release_switch=%s\n' "$current" "$promotion" "$gate"
      return "$result"
    fi
    sleep "$poll"
  done
}
