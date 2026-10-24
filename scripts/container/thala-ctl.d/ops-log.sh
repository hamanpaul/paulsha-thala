# M5 ops 稽核 hook（規格 §4.14、§6.4、§13.4「ops hook」）。
# thala-ctl main() 在分派前呼叫 thala_ctl_ops_hook "$cmd" "$@"。
# WP5（m5-interventions-audit）：追加 OperatorActionRecord 至 $THALA_HOST_ROOT/audit/ops.jsonl，
# 並傳遞 THALA_OP_ID 給 exec 類命令。
#
# hash 定義：sha256(prev_hash + "\n" + 不含 hash 欄的 JSON 行文字)

thala_ctl_is_readonly() {
  local cmd="${1:-help}"
  shift || true
  case "$cmd" in
    help|-h|--help|health|logs|doctor)
      return 0
      ;;
    exec)
      local sub="${1:-}"
      case "$sub" in
        status|inspect|events)
          return 0
          ;;
        report)
          for arg in "$@"; do
            if [[ "$arg" == "--finalize" ]]; then
              return 1
            fi
          done
          return 0
          ;;
        trial)
          shift || true
          for arg in "$@"; do
            if [[ "$arg" == "status" || "$arg" == "preflight" ]]; then
              return 0
            fi
          done
          return 1
          ;;
      esac
      ;;
    m5)
      local sub="${1:-}"
      case "$sub" in
        watch|preflight)
          return 0
          ;;
        egress-capture)
          if [[ "${2:-}" == "status" ]]; then
            return 0
          fi
          ;;
      esac
      ;;
  esac
  return 1
}

thala_ctl_ops_hook() {
  local cmd="${1:-help}"
  shift || true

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
  local op_id=""

  if ! op_id="$(python3 - "$ops_file" "$cmd" "$@" <<'PY'
import fcntl
import hashlib
import json
import os
import sys
import time

# hash 定義：sha256(prev_hash + "\n" + 不含 hash 欄的 JSON 行文字)
GENESIS_HASH = "0" * 64

ops_file = sys.argv[1]
cmd = sys.argv[2]
args = sys.argv[3:]
all_tokens = [cmd] + args

# 1. 抽取 flag_names 與 claim
flag_names = []
claim = None
i = 0
while i < len(all_tokens):
    tok = all_tokens[i]
    if tok.startswith("-"):
        if "=" in tok:
            name, val = tok.split("=", 1)
            flag_names.append(name)
            if name in ("--claim", "--claim-id") and claim is None:
                claim = val
        else:
            flag_names.append(tok)
            if tok in ("--claim", "--claim-id") and claim is None and i + 1 < len(all_tokens):
                claim = all_tokens[i + 1]
    i += 1

# 2. 抽取 command
pos = [t for t in all_tokens if not t.startswith("-")]
if not pos:
    command = cmd
elif pos[0] == "exec":
    if len(pos) >= 2:
        sub = pos[1]
        if sub == "release" and len(pos) >= 3:
            command = f"exec release {pos[2]}"
        elif sub == "trial":
            if len(pos) >= 4 and pos[2] == "lane" and pos[3] == "open":
                command = "exec trial lane open"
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

# 3. declared_purpose 固定對應
if command == "exec-root m5 gc-readback":
    declared_purpose = "gc_readback"
elif command == "exec-root m5 uid-probe":
    declared_purpose = "uid_probe"
elif command == "advance-target":
    declared_purpose = "c7_injection"
else:
    declared_purpose = None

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
    lines = [line.strip() for line in f if line.strip()]

    last_record = None
    if lines:
        try:
            last_record = json.loads(lines[-1])
        except Exception:
            last_record = None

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

sys.stdout.write(op_id)
PY
  )"; then
    printf 'FAILED ops hook 無法寫入 audit 紀錄\n' >&2
    exit 4
  fi

  # 3. 對 exec 類命令以環境變數帶入 THALA_OP_ID
  if [[ "$cmd" == "exec" || "$cmd" == "exec-root" ]]; then
    export THALA_OP_ID="$op_id"
  fi
}
