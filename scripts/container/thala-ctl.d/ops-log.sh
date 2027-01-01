# M5 ops 稽核 hook（規格 §4.14、§6.4、§13.4「ops hook」）。
# thala-ctl main() 在分派前呼叫 thala_ctl_ops_hook "$cmd" "$@"。
# WP5（m5-interventions-audit）：追加 OperatorActionRecord 至 $THALA_HOST_ROOT/audit/ops.jsonl，
# 並傳遞 THALA_OP_ID 給 exec 類命令。
# WP5-11：每行追加後以內部 docker exec 呼叫 `thala ops receipt`（不經 main，避免 hook 遞迴）。
# 簽收前先做能力握手 `thala ops receipt --capabilities`。exit 0 且 stdout 恰為 `ops-receipt/v1`
# 才執行簽收；否則把 op_id 與 hash 追加到 $THALA_HOST_ROOT/audit/ops.pending（0600）並讓原命令繼續
# （容器不在、舊 release、stub 的任意輸出都走這條）。得到 token 後：0 成功、3 且帶拒絕文案為 head 不符，
# 其餘失敗中止原命令並保留待簽。下一個 exec／exec-root 開始前依序補簽。
#
# hash 定義：sha256(prev_hash + "\n" + 不含 hash 欄的 JSON 行文字)

# clap 的 --config 是全域旗標，可出現在兩個子命令前後。
# 只為 ops 匯入改接 stdin；receipt 與其他命令保留原本的輸入。
thala_ctl_ops_stdin_required() {
  local -a pos=()
  local report_mode=0
  while (( $# > 0 )); do
    case "$1" in
      --config)
        shift
        (( $# > 0 )) || return 1
        shift
        ;;
      --config=*) shift ;;
      --cohort|--finalize) report_mode=1; shift ;;
      *)
        if ((${#pos[@]} < 2)); then pos+=("$1"); fi
        shift
        ;;
    esac
  done
  [[ "${pos[0]:-}" == "intervene" && "${pos[1]:-}" == "unclassified" ]] \
    || [[ "${pos[0]:-}" == "report" && "$report_mode" -eq 1 ]]
}

# 判定是否為不帶值的布林旗標；其餘非 `=` 形式的旗標視為帶值旗標，解析時跳過下一個 token（旗標值）。
thala_ctl_ops_is_bool_flag() {
  case "$1" in
    -h|--help|-V|--version|--json|--text|--quiet|--smoke|--from-template|--runtime|--strict|--exit-gate|--agents|--skills|--forge|--repair|--wait|--reopen|--accept-loss|--restore-backup|--force|--cohort|--evidence-draft|--ops-stdin|--finalize|--bypass-audit|--fresh|--resume-fresh|--intake-closed|--crash|--if-same|--dry-run|--recover|--introduce-break|--rc-subset|--fake)
      return 0
      ;;
    *)
      return 1
      ;;
  esac
}

thala_ctl_is_readonly() {
  local cmd="${1:-help}"
  shift || true
  case "$cmd" in
    repo) [[ "${1:-}" == list || "${1:-}" == --help || "${1:-}" == -h ]] && return 0 ;;
    pause|resume) [[ "${1:-}" == --help || "${1:-}" == -h ]] && return 0 ;;
    help|-h|--help|health|logs|doctor|disk-guard)
      return 0
      ;;
  esac

  local -a pos=()
  local has_finalize=0 has_dry_run=0
  while [[ $# -gt 0 ]]; do
    local tok="$1"
    shift
    if [[ "$tok" == "--" ]]; then
      break
    fi
    if [[ "$tok" == -* ]]; then
      local flag_name="${tok%%=*}"
      if [[ "$flag_name" == "--finalize" ]]; then
        has_finalize=1
      elif [[ "$tok" == "--dry-run" ]]; then
        has_dry_run=1
      fi
      if [[ "$tok" != *=* ]] && ! thala_ctl_ops_is_bool_flag "$tok"; then
        if [[ $# -gt 0 ]]; then
          shift
        fi
      fi
    else
      pos+=("$tok")
    fi
  done

  case "$cmd" in
    exec)
      local sub="${pos[0]:-}"
      case "$sub" in
        submit)
          # 直接部署的預覽不送件。維持容器與正式送件的簽收規則。
          if [[ "$has_dry_run" -eq 1 ]] && thala_ctl_is_direct; then
            return 0
          fi
          ;;
        status|inspect|events|decision-queue|next-step)
          return 0
          ;;
        report)
          if [[ "$has_finalize" -eq 1 ]]; then
            return 1
          fi
          return 0
          ;;
        trial)
          if [[ "${pos[1]:-}" == "preflight" ]]; then
            return 0
          fi
          local n="${#pos[@]}"
          if (( n >= 2 )); then
            local last_idx=$((n - 1))
            if [[ "${pos[last_idx]}" == "status" ]]; then
              return 0
            fi
          fi
          return 1
          ;;
      esac
      ;;
    m5)
      local sub="${pos[0]:-}"
      case "$sub" in
        watch|preflight)
          return 0
          ;;
        egress-capture)
          if [[ "${pos[1]:-}" == "status" ]]; then
            return 0
          fi
          ;;
      esac
      ;;
  esac
  return 1
}

# ops.pending 每行：`<op_id> <hash>`。只記這兩欄。
thala_ctl_ops_pending_path() {
  printf '%s\n' "${THALA_HOST_ROOT}/audit/ops.pending"
}

thala_ctl_ops_pending_lock_path() {
  printf '%s\n' "${THALA_HOST_ROOT}/audit/ops.pending.lock"
}

thala_ctl_ops_append_pending() {
  local op_id="$1" head="$2" path dir lock
  path="$(thala_ctl_ops_pending_path)"
  dir="$(dirname -- "$path")"
  mkdir -p -m 0700 -- "$dir"
  lock="$(thala_ctl_ops_pending_lock_path)"
  (
    flock -x 200
    chmod 0600 -- "$lock" 2>/dev/null || true
    printf '%s %s\n' "$op_id" "$head" >> "$path"
    chmod 0600 -- "$path"
  ) 200>>"$lock"
}

thala_ctl_ops_rewrite_pending() {
  local path="$1"
  shift
  if [[ "$#" -eq 0 ]]; then
    rm -f -- "$path"
    return 0
  fi
  local tmp="${path}.tmp" line
  : > "$tmp"
  chmod 0600 -- "$tmp"
  for line in "$@"; do
    printf '%s\n' "$line" >> "$tmp"
  done
  mv -f -- "$tmp" "$path"
  chmod 0600 -- "$path"
}

# 直接走 thala_ctl_exec_user（docker exec），不呼叫 thala-ctl main。
# 能力握手必須 exit 0 且 stdout 恰為一行 ops-receipt/v1。少了 token 就延後，不看 inspect／ps。
thala_ctl_ops_receipt_capable() {
  local status=0 output=""
  output="$(thala_ctl_exec_user thala-core ops receipt --capabilities 2>&1)" || status=$?
  [[ "$status" -eq 0 && "$output" == "ops-receipt/v1" ]]
}

# M5 出關修正（A-02）：目標容器的 /etc/thala bind 來源必須等於目前 $THALA_HOST_ROOT/config，
# 否則這份 ops.jsonl 不是該容器的稽核鏈，簽收會在正式 DB 留下對不到 host ops.jsonl 的列
# （OpsReceiptMismatch，無法沖銷）。不相符或 inspect 失敗一律回非 0，由呼叫端延後（比照能力握手失敗）。
# 只在能力握手成功之後才呼叫，所以容器不在或舊 release 的既有路徑不會多出 inspect。
thala_ctl_ops_receipt_host_root_matches() {
  local expected actual
  if thala_ctl_is_direct; then
    local environment
    environment="$(thala_ctl_direct_systemctl show -p Environment "$THALA_DIRECT_UNIT" 2>/dev/null)" || return 1
    actual="$(python3 -I -c 'import shlex,sys
for item in shlex.split(sys.argv[1].removeprefix("Environment=")):
 if item.startswith("THALA_CONFIG="):
  print(item[len("THALA_CONFIG="):]); break' "$environment")" || return 1
    [[ -n "$actual" ]] || return 1
    actual="$(realpath -e -- "$actual" 2>/dev/null)" || return 1
    expected="$(realpath -e -- "$THALA_DIRECT_CONFIG" 2>/dev/null)" || return 1
    [[ "$actual" == "$expected" ]]
    return $?
  fi
  expected="${THALA_HOST_ROOT%/}/config"
  actual="$(docker inspect --format '{{range .Mounts}}{{if eq .Destination "/etc/thala"}}{{.Source}}{{end}}{{end}}' "${THALA_CONTAINER:-thala-runtime}" 2>/dev/null)" || return 1
  actual="${actual%/}"
  [[ -n "$actual" ]] || return 1
  [[ "$actual" == "$expected" ]] && return 0
  [[ "$(realpath -m -- "$actual" 2>/dev/null)" == "$(realpath -m -- "$expected" 2>/dev/null)" ]]
}

# 狀態 0＝已簽收、3＝head 不符、6＝沒有能力 token 或容器掛載的 host root 不是目前的（可延後）。其他狀態皆失敗。
# exit 3 必須帶 `thala ops receipt` 的拒絕文案才算 head 不符。
thala_ctl_ops_receipt_status() {
  local op_id="$1" head="$2" status=0 output=""
  if ! thala_ctl_ops_receipt_capable; then
    printf '%s\n' 6
    return 0
  fi
  if ! thala_ctl_ops_receipt_host_root_matches; then
    printf '%s\n' 6
    return 0
  fi
  output="$(thala_ctl_exec_user thala-core ops receipt --op "$op_id" --head "$head" 2>&1)" || status=$?
  if [[ "$status" -eq 3 && "$output" != *"ops receipt 簽收被拒"* ]]; then
    status=4
  fi
  printf '%s\n' "$status"
}

thala_ctl_ops_check_receipt_status() {
  local status="$1"
  case "$status" in
    0|6) return 0 ;;
    3) thala_ctl_failed "ops receipt 簽收被拒（head 不符）" ;;
    *) thala_ctl_failed "ops receipt 簽收失敗，已保留待簽紀錄" ;;
  esac
}

thala_ctl_ops_receipt_or_defer() {
  local op_id="$1" head="$2" status
  status="$(thala_ctl_ops_receipt_status "$op_id" "$head")"
  if [[ "$status" == "0" ]]; then
    return 0
  fi
  thala_ctl_ops_append_pending "$op_id" "$head"
  thala_ctl_ops_check_receipt_status "$status"
}

_thala_ctl_ops_replay_pending_locked() {
  local path="$1"
  [[ -f "$path" ]] || return 0

  local -a lines=()
  local line=""
  while IFS= read -r line || [[ -n "$line" ]]; do
    [[ -n "${line//[[:space:]]/}" ]] || continue
    lines+=("$line")
  done < "$path"

  if [[ "${#lines[@]}" -eq 0 ]]; then
    rm -f -- "$path"
    return 0
  fi

  local -a kept=()
  local halt=0 failure_status=0 index=0 op_id="" head="" status=""
  while [[ "$index" -lt "${#lines[@]}" ]]; do
    line="${lines[$index]}"
    index=$((index + 1))
    if [[ "$halt" -eq 1 ]]; then
      kept+=("$line")
      continue
    fi
    op_id="${line%% *}"
    head="${line#* }"
    head="${head%% *}"
    status="$(thala_ctl_ops_receipt_status "$op_id" "$head")"
    if [[ "$status" == "0" ]]; then
      continue
    fi
    kept+=("$line")
    halt=1
    failure_status="$status"
  done

  if [[ "${#kept[@]}" -eq 0 ]]; then
    thala_ctl_ops_rewrite_pending "$path"
  else
    thala_ctl_ops_rewrite_pending "$path" "${kept[@]}"
  fi

  return "$failure_status"
}

# 依序補簽。遇到失敗即停止，後面的列保留原順序、不再呼叫。
# 寫回剩餘列後，只有能力握手沒有得到 ops-receipt/v1 才讓原命令繼續。
# 使用 ops.pending.lock 穩定排他鎖保護讀取、補簽、替換全過程，避免並行追加遺失。
thala_ctl_ops_replay_pending() {
  local path lock dir
  path="$(thala_ctl_ops_pending_path)"
  lock="$(thala_ctl_ops_pending_lock_path)"
  dir="$(dirname -- "$path")"
  mkdir -p -m 0700 -- "$dir"

  local lock_fd
  exec {lock_fd}>>"$lock"
  chmod 0600 -- "$lock" 2>/dev/null || true
  flock -x "$lock_fd"

  local rc=0
  _thala_ctl_ops_replay_pending_locked "$path" || rc=$?

  flock -u "$lock_fd" 2>/dev/null || true
  exec {lock_fd}>&-

  thala_ctl_ops_check_receipt_status "$rc"
}

thala_ctl_ops_hook() {
  local cmd="${1:-help}"
  shift || true

  # exec 類命令開始前先補簽上一輪留下的待簽（含唯讀 exec）。
  if [[ "$cmd" == "exec" || "$cmd" == "exec-root" ]]; then
    if [[ -n "${THALA_HOST_ROOT:-}" ]]; then
      thala_ctl_ops_replay_pending
    fi
  fi

  # 1. 唯讀白名單檢查：唯讀命令不追加 ops 紀錄
  if thala_ctl_is_readonly "$cmd" "$@"; then
    return 0
  fi

  # 2. mutating 命令必須能寫入 $THALA_HOST_ROOT/audit/ops.jsonl
  if [[ -z "${THALA_HOST_ROOT:-}" ]]; then
    printf 'FAILED ops hook 缺少 THALA_HOST_ROOT\n' >&2
    exit 4
  fi

  local ops_file="${THALA_HOST_ROOT}/audit/ops.jsonl"
  local captured=""

  if ! captured="$(python3 - "$ops_file" "$cmd" "$@" <<'PY'
import fcntl
import hashlib
import json
import os
import re
import sys
import time

# hash 定義：sha256(prev_hash + "\n" + 不含 hash 欄的 JSON 行文字)
GENESIS_HASH = "0" * 64

ops_file = sys.argv[1]
cmd = sys.argv[2]
args = sys.argv[3:]
all_tokens = [cmd] + args

# 不帶值的布林旗標集合；其餘非 `=` 形式的旗標皆視為帶值旗標，掃描時跳過其旗標值 token，
# 確保旗標值（如全域 `--config <PATH>`）不會進入 `pos`／`command`（§6.4(1)、F-AUD5）。
BOOLEAN_FLAGS = {
    "-h",
    "--help",
    "-V",
    "--version",
    "--json",
    "--text",
    "--quiet",
    "--smoke",
    "--from-template",
    "--runtime",
    "--strict",
    "--exit-gate",
    "--agents",
    "--skills",
    "--forge",
    "--repair",
    "--wait",
    "--reopen",
    "--accept-loss",
    "--force",
    "--merge",
    "--apply",
    "--cohort",
    "--evidence-draft",
    "--ops-stdin",
    "--finalize",
    "--bypass-audit",
    "--fresh",
    "--resume-fresh",
    "--intake-closed",
    "--crash",
    "--if-same",
    "--dry-run",
    "--recover",
    "--introduce-break",
    "--rc-subset",
    "--fake",
}

# 1. 依參數語法抽取 flag_names、claim，並跳過旗標值收集命令位置 token
#    `--file` 的值只在下方計算 preflight_digest 時使用，不寫入紀錄。
flag_names = []
claim = None
file_values = []
pos = []
i = 0
while i < len(all_tokens):
    tok = all_tokens[i]
    if tok == "--":
        break
    if tok.startswith("-"):
        if "=" in tok:
            name, val = tok.split("=", 1)
            flag_names.append(name)
            if name in ("--claim", "--claim-id") and claim is None:
                claim = val
            if name == "--file":
                file_values.append(val)
            i += 1
        else:
            flag_names.append(tok)
            if tok in BOOLEAN_FLAGS:
                i += 1
            elif i + 1 < len(all_tokens):
                val = all_tokens[i + 1]
                if tok in ("--claim", "--claim-id") and claim is None:
                    claim = val
                if tok == "--file":
                    file_values.append(val)
                i += 2
            else:
                i += 1
    else:
        pos.append(tok)
        i += 1

# 2. 抽取 command
if not pos:
    command = cmd
elif pos[0] == "exec":
    if len(pos) >= 2:
        sub = pos[1]
        if sub == "release" and len(pos) >= 3:
            command = f"exec release {pos[2]}"
        elif sub == "trial":
            if len(pos) >= 4 and pos[2] == "envelope":
                command = f"exec trial envelope {pos[3]}"
            elif len(pos) >= 4 and pos[2] == "lane" and pos[3] == "open":
                command = "exec trial lane open"
            # ISO-6：保留 isolation 的末層動作；其他位置參數不入命令名（旗標值與 --note 內容一律不記）。
            elif len(pos) >= 4 and pos[2] == "isolation" and pos[3] in ("resolve", "list"):
                command = f"exec trial isolation {pos[3]}"
            elif len(pos) >= 3:
                command = f"exec trial {pos[2]}"
            else:
                command = "exec trial"
        elif sub == "intervene" and len(pos) >= 3:
            command = f"exec intervene {pos[2]}"
        else:
            command = f"exec {sub}"
    else:
        command = "exec"
elif pos[0] == "repo" and len(pos) > 1 and pos[1] in ("add", "remove"):
    command = f"repo {pos[1]}"
elif pos[0] == "exec-root":
    if len(pos) >= 3 and pos[1] == "m5":
        command = f"exec-root m5 {pos[2]}"
    elif len(pos) >= 2:
        command = f"exec-root {pos[1]}"
    else:
        command = "exec-root"
elif pos[0] == "m5":
    if len(pos) >= 3 and pos[1] == "egress-capture":
        command = f"m5 egress-capture {pos[2]}"
    elif len(pos) >= 2:
        command = f"m5 {pos[1]}"
    else:
        command = "m5"
else:
    command = pos[0]

# 2b. 真實 CLI 的 claim 為位置參數（`thala-ctl exec cancel <CLAIM> --reason R`，cli.rs Cancel）；
#     未給 --claim 時取 exec cancel／exec inspect 的第一個位置參數。
if claim is None and command in ("exec cancel", "exec inspect") and len(pos) >= 3:
    claim = pos[2]

# 3. declared_purpose 固定對應
if command == "exec-root m5 gc-readback":
    declared_purpose = "gc_readback"
elif command == "exec-root m5 uid-probe":
    declared_purpose = "uid_probe"
elif command == "advance-target":
    declared_purpose = "c7_injection"
else:
    declared_purpose = None

# 3b. §5.2、J14（實作期修訂，WP4 review7 #4）：凍結安裝列帶凍結目錄最新 preflight 證據的 sha256。
#     只認 `/etc/thala/` 開頭的 `--file`，固定對應 `$THALA_HOST_ROOT/config/`（容器內 /etc/thala 的 bind 來源），
#     與容器內 install 讀同一份 bytes；最新＝檔名 preflight-YYYYMMDDTHHMMSSZ.json 字典序最大者（不用 mtime）。
PREFLIGHT_NAME = re.compile(r"preflight-[0-9]{8}T[0-9]{6}Z\.json")
CONFIG_BIND = "/etc/thala/"


def freeze_preflight_digest(value):
    if not value.startswith(CONFIG_BIND):
        return None
    parts = value[len(CONFIG_BIND):].split("/")
    if any(part in ("", ".", "..") or "\0" in part for part in parts):
        return None
    bundle_dir = os.path.join(os.environ["THALA_HOST_ROOT"], "config", *parts[:-1])
    try:
        names = [name for name in os.listdir(bundle_dir) if PREFLIGHT_NAME.fullmatch(name)]
    except OSError:
        return None
    if not names:
        return None
    try:
        with open(os.path.join(bundle_dir, max(names)), "rb") as evidence:
            digest = hashlib.sha256()
            for block in iter(lambda: evidence.read(64 * 1024), b''):
                digest.update(block)
            return digest.hexdigest()
    except OSError:
        return None


preflight_digest = None
if command == "exec trial freeze" and len(pos) >= 4 and pos[3] == "install" and len(file_values) == 1:
    preflight_digest = freeze_preflight_digest(file_values[0])

audit_dir = os.path.dirname(ops_file)
if audit_dir:
    os.makedirs(audit_dir, mode=0o700, exist_ok=True)

# 4. 讀取現有 ops.jsonl 最後一行並寫入新行
now_ms = int(time.time() * 1000)

with open(ops_file, "a+", encoding="utf-8") as f:
    fcntl.flock(f, fcntl.LOCK_EX)
    try:
        os.chmod(ops_file, 0o600)
    except OSError:
        pass
    f.seek(0)
    # 仍要從頭檢查 UTF-8。分別記住最後的非空紀錄及實際檔尾的換行。
    last_line = None
    line = ""
    for line in f:
        if not line.isspace():
            last_line = line

    last_record = None
    if last_line is not None:
        # 最後一行毀損或檔尾缺換行（例如中途崩潰只寫一半）：拒絕，不從 genesis 重開鏈
        if not line.endswith("\n"):
            sys.stderr.write("ops.jsonl 檔尾缺少換行，疑似寫入中斷\n")
            sys.exit(3)
        try:
            last_record = json.loads(last_line.strip())
        except Exception:
            last_record = None
        if not isinstance(last_record, dict) or "hash" not in last_record:
            sys.stderr.write("ops.jsonl 最後一行無法解析\n")
            sys.exit(3)

    if last_record and isinstance(last_record, dict) and "hash" in last_record:
        prev_hash = last_record["hash"]
        last_ms = last_record.get("at_unix_ms", 0)
        last_op_id = str(last_record.get("op_id", ""))
        last_seq = 0
        if "-" in last_op_id:
            try:
                last_seq = int(last_op_id.split("-")[-1])
            except ValueError:
                last_seq = 0
        if now_ms <= last_ms:
            at_unix_ms = last_ms
            seq = last_seq + 1
        else:
            at_unix_ms = now_ms
            seq = 0
    else:
        prev_hash = GENESIS_HASH
        at_unix_ms = now_ms
        seq = 0

    op_id = f"{at_unix_ms}-{seq}"

    payload = {
        "at_unix_ms": at_unix_ms,
        "claim": claim,
        "command": command,
        "declared_purpose": declared_purpose,
        "flag_names": flag_names,
        "mutating": True,
        "op_id": op_id,
        "prev_hash": prev_hash,
    }
    # 只有凍結安裝列寫此鍵；舊列與其他列的 payload 不變。
    if preflight_digest is not None:
        payload["preflight_digest"] = preflight_digest

    # 不含 hash 欄的 JSON 行文字
    json_without_hash = json.dumps(payload, separators=(',', ':'), sort_keys=True)
    to_hash = f"{prev_hash}\n{json_without_hash}"
    calc_hash = hashlib.sha256(to_hash.encode("utf-8")).hexdigest()

    full_record = dict(payload)
    full_record["hash"] = calc_hash
    line_to_write = json.dumps(full_record, separators=(',', ':'), sort_keys=True)

    f.seek(0, os.SEEK_END)
    f.write(line_to_write + "\n")
    f.flush()
    fcntl.flock(f, fcntl.LOCK_UN)

sys.stdout.write(op_id + "\n" + calc_hash)
PY
  )"; then
    printf 'FAILED ops hook 無法寫入 audit 紀錄\n' >&2
    exit 4
  fi

  local op_id="${captured%%$'\n'*}"
  local head="${captured#*$'\n'}"
  head="${head%%$'\n'*}"
  # 直接還原必須先檢查服務及指定的程式根目錄，且不能呼叫預設 runtime。
  if thala_ctl_is_direct && [[ "$cmd" == restore-backup ]]; then
    thala_ctl_ops_append_pending "$op_id" "$head"
  else
    thala_ctl_ops_receipt_or_defer "$op_id" "$head"
  fi

  # 3. 對 exec 類命令以環境變數帶入 THALA_OP_ID
  if [[ "$cmd" == "exec" || "$cmd" == "exec-root" ]]; then
    export THALA_OP_ID="$op_id"
  fi
}

# disk-guard is read-only with respect to operator actions, but its completed
# invocations are recorded separately so M5 preflight can verify the schedule.
thala_ctl_ops_record_disk_guard() {
  local status="$1" root="${THALA_HOST_ROOT:-}"
  [[ -n "$root" ]] || return 0
  python3 - "$root" "$status" <<'PY'
import json
import os
import pathlib
import sys
import tempfile
import time

root = pathlib.Path(sys.argv[1])
status = int(sys.argv[2])
audit = root / "audit"
audit.mkdir(mode=0o700, parents=True, exist_ok=True)
if audit.is_symlink() or not audit.is_dir():
    raise SystemExit(1)
target = audit / "disk-guard.json"
fd, temporary = tempfile.mkstemp(prefix=".disk-guard.", dir=audit)
try:
    with os.fdopen(fd, "w", encoding="utf-8") as stream:
        json.dump({"recorded_unix": int(time.time()), "exit_status": status}, stream,
                  separators=(",", ":"), sort_keys=True)
        stream.write("\n")
        stream.flush()
        os.fsync(stream.fileno())
    os.chmod(temporary, 0o600)
    os.replace(temporary, target)
    directory = os.open(audit, os.O_RDONLY)
    try:
        os.fsync(directory)
    finally:
        os.close(directory)
except BaseException:
    try:
        os.unlink(temporary)
    except OSError:
        pass
    raise
PY
}
