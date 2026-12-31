# 單一帳號容器（THALA_DEPLOYMENT=container-shared）。
# 布局與直接部署相同：設定、資料都屬於部署帳號，在主機和容器內使用同一個絕對路徑，
# 因此啟停、種入、備份、升級與退回沿用直接部署的流程。
# 這裡只把 systemd 與主機執行檔換成 Docker 操作，runtime 目錄只留 image 識別與出貨資料。
thala_ctl_shared_name() { printf '%s\n' "${THALA_DIRECT_UNIT%.service}"; }

# 省略 runtime 時使用 current。以完整 image Id 啟動，tag 改指別處也不受影響。
thala_ctl_shared_image() {
  python3 -I - "$THALA_DIRECT_RUNTIMES/${1:-current}/export.json" <<'PY'
import json, re, sys
try:
    with open(sys.argv[1], encoding='utf-8') as f:
        image = json.load(f)['Id']
    if not re.fullmatch(r'sha256:[0-9a-f]{64}', image):
        raise ValueError()
    print(image)
except (OSError, ValueError, KeyError, TypeError):
    raise SystemExit(1)
PY
}

thala_ctl_shared_args() {
  # ctl.env 與操作紀錄留在設定目錄的上一層，不掛進容器，job 改不到主機會讀取的內容。
  local config="${THALA_DIRECT_CONFIG%/*}" state data passwd="$THALA_DIRECT_RUNTIMES/passwd" entry
  state="$(thala_ctl_config_value paths.state_dir)" || return 1
  data="$(dirname -- "$state")"
  # 部署帳號不在 image 的帳號表。agent CLI 與 git 查不到自己的帳號時會失敗。
  entry="root:x:0:0:root:/root:/usr/sbin/nologin"$'\n'"thala:x:$(id -u):$(id -g):Thala:/tmp:/bin/sh"
  if [[ "$(cat -- "$passwd" 2>/dev/null)" != "$entry" ]]; then
    mkdir -p -- "$THALA_DIRECT_RUNTIMES" && printf '%s\n' "$entry" > "$passwd.tmp" && chmod 0444 "$passwd.tmp" && mv -fT -- "$passwd.tmp" "$passwd" || return 1
  fi
  thala_ctl_run_args
  THALA_CTL_RUN_ARGS+=(
    -e "THALA_CONFIG=$THALA_DIRECT_CONFIG" -e "THALA_RUN_DIR=$THALA_DIRECT_RUN_DIR" -e HOME=/tmp
    --mount "type=bind,src=$config,dst=$config"
    --mount "type=bind,src=$data,dst=$data"
    --mount "type=bind,src=$passwd,dst=/etc/passwd,readonly"
  )
}

# 以指定 runtime 的 image 執行一次性程式，資料與設定的路徑不變。
thala_ctl_shared_run() {
  local runtime="$1" image
  shift
  image="$(thala_ctl_shared_image "$runtime")" && THALA_DOCKER_NETWORK="" thala_ctl_shared_args || return 125
  docker run --rm --network none "${THALA_CTL_RUN_ARGS[@]}" --entrypoint "$1" "$image" "${@:2}"
}

# 印出容器狀態，不存在時為空。Docker 沒有回應或同名容器屬於別的部署時失敗，不可當成已停止。
thala_ctl_shared_state() {
  local name found
  name="$(thala_ctl_shared_name)"
  found="$(docker ps -a --filter "name=^/$name\$" --format '{{.State}}|{{.Label "thala.config"}}')" || return 1
  [[ -n "$found" ]] || return 0
  if [[ "${found#*|}" != "$THALA_DIRECT_CONFIG" ]]; then
    printf '容器 %s 屬於其他部署\n' "$name" >&2
    return 1
  fi
  printf '%s\n' "${found%%|*}"
}

thala_ctl_shared_systemctl() {
  local verb="$1" name state image signal=TERM quiet=0 property=""
  shift
  [[ "$verb" != cat ]] || return 0 # 沒有需要另外安裝的 unit。
  name="$(thala_ctl_shared_name)"
  while (($# > 0)); do
    case "$1" in
      --quiet) quiet=1 ;;
      -s) shift; signal="$1" ;;
      -p) shift; property="$1" ;;
      --property=*) property="${1#*=}" ;;
    esac
    shift
  done
  state="$(thala_ctl_shared_state)" || { [[ "$verb" != is-active ]] || (( quiet )) || echo unknown; return 4; }
  case "$verb" in
    is-active)
      case "$state" in
        running) (( quiet )) || echo active ;;
        restarting) (( quiet )) || echo activating; return 3 ;;
        paused) (( quiet )) || echo unknown; return 4 ;;
        *) (( quiet )) || echo inactive; return 3 ;;
      esac ;;
    start)
      [[ "$state" != running && "$state" != restarting ]] || return 0
      image="$(thala_ctl_shared_image)" && thala_ctl_shared_args || return 1
      if [[ -n "$state" ]]; then
        # 移除容器會連同紀錄一起刪掉，先留下來供查明上次為何停止。
        (umask 077; docker logs --tail 5000 "$name" > "$THALA_HOST_ROOT/previous-container.log" 2>&1) || true
        docker rm "$name" >/dev/null || return 1
      fi
      docker run -d --name "$name" --restart unless-stopped --label "thala.config=$THALA_DIRECT_CONFIG" \
        --health-cmd 'thala health --quiet; status=$?; [ "$status" -eq 0 ] || [ "$status" -eq 2 ]' \
        "${THALA_CTL_RUN_ARGS[@]}" "$image" >/dev/null ;;
    stop) [[ -z "$state" ]] || docker stop -t 60 "$name" >/dev/null ;;
    kill) docker kill -s "$signal" "$name" >/dev/null ;;
    show)
      case "$property" in
        ActiveState) case "$state" in running) echo active ;; restarting) echo activating ;; paused) echo unknown ;; *) echo inactive ;; esac ;;
        ControlGroup) echo ;;
        Environment) printf 'Environment=%s\n' "$(docker inspect --format '{{range .Config.Env}}{{printf "%q " .}}{{end}}' "$name")" ;;
        *) docker inspect --format 'State={{.State.Status}}{{"\n"}}NRestarts={{.RestartCount}}{{"\n"}}Image={{.Image}}' "$name" ;;
      esac ;;
    *) return 1 ;;
  esac
}

# 只取出換版比對需要的出貨資料。程式留在 image 內，不匯出到主機。
thala_ctl_shared_export() {
  local id="$1" build="$2" root="$THALA_DIRECT_RUNTIMES" staging
  thala_ctl_verify_image_contract "$id" || return
  if [[ -e "$root/$build" ]]; then thala_ctl_runtime_validate "$build"; return; fi
  mkdir -p -- "$root" && staging="$(mktemp -d -- "$root/.staging-XXXXXX")" || return
  # 較早的 image 沒有直接部署的出貨預設，設定比對會改用容器預設。
  # shellcheck disable=SC2016
  THALA_DOCKER_NETWORK="" thala_ctl_run_args
  if docker run --rm --network none "${THALA_CTL_RUN_ARGS[@]}" --entrypoint sh "$id" \
      -c 'cd /opt && exec tar -cf - thala/builtin-release thala/harness-versions.json thala/daemon*.json' \
      | tar -x --no-same-owner -C "$staging" \
    && printf '{"Id": "%s"}\n' "$id" > "$staging/export.json" \
    && chmod -R u+w "$staging" && mv -T -- "$staging" "$root/$build"; then return 0; fi
  chmod -R u+w "$staging"; rm -rf -- "$staging"
  return 1
}

# 容器看不到主機上的其他檔案。把參數指定的檔案或 repo 複製到資料目錄，命令結束後刪除。
# 設定 THALA_CTL_SHARED_COMMAND 與 THALA_CTL_SHARED_INBOX。
thala_ctl_shared_import() {
  local state previous="" arg source option index=0 target
  local -a args=("$@")
  THALA_CTL_SHARED_COMMAND=("$@"); THALA_CTL_SHARED_INBOX=""
  for arg in "${args[@]}"; do
    source="" option=""
    # 選項與路徑可分開寫，也可用等號連接。
    case "$arg" in
      --file=*|--answer=*|--forge-config=*) option="${arg%%=*}="; previous="${arg%%=*}"; arg="${arg#*=}" ;;
    esac
    case "$previous" in
      --file|--answer|--forge-config) [[ ! -f "$arg" ]] || source=file ;;
      --repo|--target-branch|--branch|--timeout|--config) ;;
      *)
        # 只有含斜線的才是主機路徑，避免把 origin 之類的 remote 名稱當成同名資料夾。
        if [[ "$arg" != -* && "$arg" == */* && -e "$arg" ]] && { [[ "${args[0]}" == sync-target && $index -gt 0 ]] || [[ "${args[0]} ${args[1]:-}" == 'repo add' && $index -gt 1 ]]; }; then
          if [[ -d "$arg" ]]; then source=repo; else source=file; fi
        fi ;;
    esac
    if [[ -n "$source" ]]; then
      if [[ -z "$THALA_CTL_SHARED_INBOX" ]]; then
        state="$(thala_ctl_config_value paths.state_dir)" || return 1
        THALA_CTL_SHARED_INBOX="$(mktemp -d -- "$(dirname -- "$state")/.inbox-XXXXXX")" || return 1
      fi
      target="$THALA_CTL_SHARED_INBOX/$index"
      if [[ "$source" == repo ]]; then
        git -C "$arg" bundle create --quiet "$target" HEAD --branches >&2 || return 1
      else
        cp -- "$arg" "$target" || return 1
      fi
      THALA_CTL_SHARED_COMMAND[index]="$option$target"
    fi
    previous="$arg"; index=$((index + 1))
  done
}

# 執行 thala 指令，退出碼由 receipt 標示。以子 shell 執行，被中斷時也會刪除帶進容器的複本。
thala_ctl_shared_exec() (
  local receipt="$1" input="$2" count="$3" image state
  shift 3
  local -a options=("${@:1:count}")
  shift "$count"
  THALA_CTL_SHARED_INBOX=""
  trap '[[ -z "$THALA_CTL_SHARED_INBOX" ]] || rm -rf -- "$THALA_CTL_SHARED_INBOX"' EXIT
  thala_ctl_shared_import "$@" || exit 1
  # 查不到狀態或正在重啟時不可另開一次性容器，否則會與執行中的服務同時使用同一份資料。
  state="$(thala_ctl_shared_state)" || exit 1
  if [[ "$state" == running ]]; then
    docker exec "${options[@]}" "$(thala_ctl_shared_name)" sh -c "$receipt" thala-ctl thala "${THALA_CTL_SHARED_COMMAND[@]}" <&"$input"
  elif [[ "$state" == restarting || "$state" == paused ]]; then
    printf '容器狀態為 %s，請稍後重試或先執行 down --crash\n' "$state" >&2
    exit 1
  else
    image="$(thala_ctl_shared_image)" && THALA_DOCKER_NETWORK="" thala_ctl_shared_args || exit 1
    docker run --rm --network none "${THALA_CTL_RUN_ARGS[@]}" "${options[@]}" --entrypoint sh "$image" -c "$receipt" thala-ctl thala "${THALA_CTL_SHARED_COMMAND[@]}" <&"$input"
  fi
)
