# M5 pair-run 對照臂主體（規格 §7.4 第 1～4 點；r7 m5-owner-42：對照臂做配對表中的相鄰 issue）。
# 對照臂不經 Thala、不入 SQLite、不吃 UID 租約：一次性容器以 RC image id 起，只掛 scratch；host 端
# 先用既有 git 憑證把凍結 base_commit 取到 scratch，容器只用 /scratch/repo 跑 subagent、跑 base 釘住的
# 同一整合 gate、在 scratch clone 本機 merge。scratch clone 不留 remote，對受管 repo 與 GitHub 零寫入。
# m5.sh 已分派到 thala_ctl_m5_pair_run（出關整合修正包 C-04）。

# F-BM6：純判定（同一包絡單位的剩餘、Thala 臂估計、對照臂估計）。
# Python 整數避免 shell 有號加法溢位；不讀狀態、不呼叫 docker、不啟動任一臂。
thala_ctl_m5_pair_run_check_envelope() {
  python3 -I - "$@" <<'PY'
import re, sys
args = sys.argv[1:]
if len(args) != 3 or any(not re.fullmatch(r"[0-9]{1,20}", value) for value in args):
    print("REFUSED：包絡剩餘與兩臂估計必須為非負整數")
    sys.exit(3)
remaining, thala, control = map(int, args)
if max(remaining, thala, control) > 2**64 - 1 or remaining < thala + control:
    print("REFUSED：包絡剩餘不足兩臂估計")
    sys.exit(3)
PY
}

# 來源 URL：正式環境保留 https://github.com/<source_repo>.git；彩排可覆寫為本機 bare 替身。
# 這個變數只影響 source URL，不影響 v7 command_map 的命令/旗標分類；它不是正式路由參數。
thala_ctl_m5_pair_run_source_url() {
  local source_repo="$1" source_path="${THALA_M5_PAIR_SOURCE_URL:-}"
  if [[ -n "${THALA_M5_PAIR_SOURCE_URL:-}" ]]; then
    # 不回顯覆寫值，避免拒絕訊息洩漏憑證；只接受本機目錄或無 host 的 file:// URL。
    # 無 host 的 file:// URL 先還原成本機路徑。以絕對路徑指定的既存目錄直接接受：路徑本身可含 @（Thala job 的
    # 暫存目錄就是 …/j-<id>@<attempt>/tmp，gate 在其下執行本檔的測試）。其餘的值（含相對路徑）照舊檢查 URL 形式，
    # 所以 `user:token@host:path` 這類值即使剛好有同名目錄也會被拒絕。
    case "$source_path" in file:///*) source_path="${source_path#file://}" ;; esac
    if [[ "$source_path" != /* || ! -d "$source_path" ]]; then
      case "$source_path" in
        *@*) printf 'FAILED source 覆寫不得含認證資訊\n' >&2; return 4 ;;
        *://*) printf 'FAILED source 覆寫只接受本機路徑或 file:// URL\n' >&2; return 4 ;;
      esac
    fi
    # 轉成絕對路徑，避免 git 把含冒號的相對路徑解釋為 SSH 或 remote helper。
    source_path="$(cd -- "$source_path" 2>/dev/null && pwd -P)" \
      || { printf 'FAILED source 覆寫不是本機目錄\n' >&2; return 4; }
    printf '%s\n' "$source_path"
  else
    printf 'https://github.com/%s.git\n' "$source_repo"
  fi
}

# freeze 是產品驗過的 active 快照；依角色、tier 與獨立性檢查兩個模型。
thala_ctl_m5_pair_run_route_ok() {
  python3 -I - "$@" <<'PY_ROUTE'
import json, sys
try:
    freeze, builder, reviewer = json.loads(sys.argv[1]), sys.argv[2], sys.argv[3]
    data = freeze["measurement_input"]
    key = lambda m: m["harness"] + "/" + m["model"]
    tiers = {key(e["agent_model"]): int(e["tier"].removeprefix("tier")) for e in data["tier_set"]["entries"]}
    assert builder in map(key, data["builders"])
    assert reviewer in map(key, data["reviewers"])
    assert builder != reviewer and tiers[reviewer] > tiers[builder]
except (ValueError, KeyError, TypeError, AssertionError, IndexError):
    sys.exit(1)
PY_ROUTE
}

# claude 長期 token（docs/runbook/m5-claude-long-lived-token.md）：優先於複製 OAuth 登入檔。
# 來源依序為環境變數 CLAUDE_CODE_OAUTH_TOKEN，再來是 sync-creds 同一來源目錄
# （THALA_CREDENTIAL_SOURCE）的 claude/long-lived-token（或 .claude/long-lived-token）。
# 只在此處讀 token 值並印到 stdout 給呼叫端放進環境變數；形狀不合退出 3（不回顯內容）。
# 沒有任何來源時不輸出、退出 0。
thala_ctl_m5_pair_run_long_lived_token() {
  local token="${CLAUDE_CODE_OAUTH_TOKEN:-}" file=""
  if [[ -z "$token" && -n "${THALA_CREDENTIAL_SOURCE:-}" ]]; then
    local candidate
    for candidate in "$THALA_CREDENTIAL_SOURCE/claude/long-lived-token" "$THALA_CREDENTIAL_SOURCE/.claude/long-lived-token"; do
      if [[ -e "$candidate" || -L "$candidate" ]]; then
        file="$candidate"
        break
      fi
    done
    if [[ -n "$file" ]]; then
      [[ -f "$file" && ! -L "$file" && -r "$file" ]] || return 3
      token="$(< "$file")" || return 3
    fi
  fi
  [[ -n "$token" ]] || return 0
  [[ "$token" =~ ^[A-Za-z0-9._~+/=-]{16,512}$ ]] || return 3
  printf '%s' "$token"
}

# host 憑證來源（sync-creds 的 §3.3 路徑）與 scratch HOME 內 harness wrapper 讀取的位置。
thala_ctl_m5_pair_run_cred() {
  case "$1" in
    claude) printf '%s %s\n' claude/.credentials.json .claude/.credentials.json ;;
    copilot) printf '%s %s\n' copilot/token copilot/token ;;
  esac
}

# evidence 的 freeze.json 必須就是 active 凍結（digest、build-id 與三分支相同）。
# 印出 source_repo、base_commit、route_version；不符退出 3，讀不到或格式不符退出 4。
thala_ctl_m5_pair_run_freeze() {
  python3 -I - "$@" <<'PY'
import json, os, re, sys
path, digest, build, trial, inject, evidence = sys.argv[1:]
try:
    if os.path.islink(path) or not os.path.isfile(path):
        raise ValueError("freeze.json")
    with open(path, encoding="utf-8") as handle:
        data = json.load(handle)
except (OSError, ValueError):
    sys.exit(4)
if not isinstance(data, dict):
    sys.exit(4)
repo, base, route = data.get("source_repo"), data.get("base_commit"), data.get("route_version")
if not (
    isinstance(repo, str)
    and re.fullmatch(r"[A-Za-z0-9_.-]+/[A-Za-z0-9_.-]+", repo)
    and isinstance(base, str)
    and re.fullmatch(r"[0-9a-f]{40}", base)
    and route in ("full", "full_with_codex", "no_copilot")
):
    sys.exit(4)
frozen = tuple(data.get(key) for key in ("freeze_digest", "rc_build_id", "trial_branch", "inject_branch", "evidence_branch"))
if frozen != (digest, build, trial, inject, evidence):
    sys.exit(3)
print(repo)
print(base)
print(route)
PY
}

# host 端把 base_commit 內容放進 scratch：用 host 的 git 設定與憑證 clone/fetch，不把 token 傳入容器或 argv。
# 只在彩排時覆寫 THALA_M5_PAIR_SOURCE_URL；正式環境不得設。
thala_ctl_m5_pair_run_prepare_source_repo() {
  local source_url="$1" repo_dir="$2" base_commit="$3" tree="$4"
  rm -rf -- "$repo_dir"
  if [[ -n "${THALA_M5_PAIR_SOURCE_URL:-}" ]]; then
    # 覆寫來源時不回顯 git 的錯誤輸出：訊息會帶出覆寫的路徑（呼叫端只印固定的失敗結論）。
    git clone --quiet --no-checkout -- "$source_url" "$repo_dir" 2>/dev/null || return 4
    git -C "$repo_dir" fetch --quiet origin "$base_commit" 2>/dev/null || return 4
    git -C "$repo_dir" checkout --quiet --detach "$base_commit" 2>/dev/null || return 4
  else
    git clone --quiet --no-checkout -- "$source_url" "$repo_dir" || return 4
    git -C "$repo_dir" fetch --quiet origin "$base_commit" || return 4
    git -C "$repo_dir" checkout --quiet --detach "$base_commit" || return 4
  fi
  [[ "$(git -C "$repo_dir" rev-parse "$base_commit^{tree}")" == "$tree" ]] || return 3
  git -C "$repo_dir" remote remove origin || true
  return 0
}

# 一次性容器以 host uid 執行；正式 job 的 uid 都在 image 的 passwd 內，host uid 不在時，測試子行程在
# 沒有 HOME 的環境下無法解析家目錄（R104-PE）。取 image 原檔，缺這個 uid／gid 才補一行，再唯讀掛入；
# 檔案放在 scratch 之外，容器內的 subagent 改不到。
thala_ctl_m5_pair_run_account_files() {
  local image="$1" dir="$2" uid="" gid=""
  uid="$(id -u)" gid="$(id -g)"
  mkdir -p "$dir" || return 4
  docker run --rm --network none --entrypoint cat "$image" /etc/passwd > "$dir/passwd" || return 4
  docker run --rm --network none --entrypoint cat "$image" /etc/group > "$dir/group" || return 4
  awk -F: -v id="$uid" '$3 == id { found = 1 } END { exit !found }' "$dir/passwd" \
    || printf 'thala-m5-control:x:%s:%s:thala m5 control arm:/scratch/home:/bin/bash\n' "$uid" "$gid" >> "$dir/passwd" \
    || return 4
  awk -F: -v id="$gid" '$3 == id { found = 1 } END { exit !found }' "$dir/group" \
    || printf 'thala-m5-control:x:%s:\n' "$gid" >> "$dir/group" \
    || return 4
  chmod 0644 "$dir/passwd" "$dir/group" || return 4
  return 0
}

# gh issue view 的 JSON → subagent 的任務文字（只取 title、body）。
thala_ctl_m5_pair_run_prompt() {
  python3 -I - "$@" <<'PY'
import json, sys
issue, source, dest = sys.argv[1:]
with open(source, encoding="utf-8") as handle:
    data = json.load(handle)
title, body = data.get("title"), data.get("body")
if not isinstance(title, str) or not isinstance(body, str):
    sys.exit(4)
with open(dest, "w", encoding="utf-8") as handle:
    handle.write(
        "你是 M5 對照臂的 direct subagent。目前目錄是停在 base commit 的 git repo。\n"
        f"請完成下列 GitHub issue #{issue}，把變更 commit 在目前分支；不要新增 remote，也不要推送。\n\n"
        f"標題：{title}\n\n{body}\n"
    )
PY
}

# 容器內命令。參數：scratch、host 端已備妥的 repo 路徑、base、RC source tree、harness、model、merge strategy、
# 映像內 harness 定義、harness 版本檔、pi provider。退出 3＝base 與 RC image 不符，4＝基礎設施失敗。
# repo 已在 host 端以既有 git 憑證準備好，容器只使用 /scratch 內的工作樹，不再連 GitHub。
thala_ctl_m5_pair_run_container_script() {
  cat <<'SH'
set -euo pipefail
scratch="$1" repo="$2" base="$3" tree="$4" harness="$5" model="$6" strategy="$7"
definition="$8" versions="$9" provider="${10}" reviewer_model="${11}" cargo_vendor="${12}"
out="$scratch/out"
export HOME="$scratch/home" GIT_TERMINAL_PROMPT=0
export CARGO_INCREMENTAL=0 CARGO_PROFILE_DEV_DEBUG=0 CARGO_PROFILE_TEST_DEBUG=0
# Cargo 環境比照正式 job（wrapper 的 configure_cargo_vendor）：每次執行自己的 CARGO_HOME，只放指向
# image vendor 目錄的離線設定。image 內的 /opt/rust/cargo 唯讀，不能當 CARGO_HOME（R104-PE）。
[[ -d "$cargo_vendor" ]] || exit 4
export CARGO_HOME="$scratch/cargo-home"
mkdir -p "$CARGO_HOME"
configure_cargo_vendor() {
  python3 -I - "$CARGO_HOME/config.toml" "$cargo_vendor" <<'PY'
import json, sys
with open(sys.argv[1], "w", encoding="utf-8") as handle:
    handle.write('[source.crates-io]\nreplace-with = "thala-vendored"\n\n'
                 '[source.thala-vendored]\ndirectory = ' + json.dumps(sys.argv[2], ensure_ascii=False) +
                 '\n\n[net]\noffline = true\n')
PY
}
configure_cargo_vendor || exit 4
export GIT_AUTHOR_NAME=thala-m5-control GIT_AUTHOR_EMAIL=m5-control@thala.invalid
export GIT_COMMITTER_NAME=thala-m5-control GIT_COMMITTER_EMAIL=m5-control@thala.invalid
mkdir -p "$out" "$scratch/skills"

# 1. repo 已由 host 端準備好；base 的 tree 必須等於 RC image 的 source tree（同凍結 (i)）。
git -C "$repo" checkout --quiet --detach "$base" || exit 4
[[ "$(git -C "$repo" rev-parse "$base^{tree}")" == "$tree" ]] || exit 3
# 不留 remote：scratch clone 無處可寫回，也不 fetch 回受管 repo。
git -C "$repo" remote remove origin || true
# 整合 gate 定義在 builder 前從 base 讀入 shell 陣列；不把可執行內容寫進 scratch。
# Python 在完成驗證前不輸出；git 或解析失敗一律退出 4。
gate_definition="$(git --no-replace-objects -C "$repo" show "$base:.thala/gates/integration.json")" || exit 4
mapfile -d '' -t gate_argv < <(
  printf '%s' "$gate_definition" | python3 -I -c '
import json, shlex, sys
try:
    data = json.load(sys.stdin)
    if data["id"] != "integration" or data["required_environment"] != "runner=cargo-test":
        sys.exit(4)
    if not isinstance(data["how_to_execute"], str):
        sys.exit(4)
    argv = shlex.split(data["how_to_execute"])
    if argv[:2] != ["cargo", "test"] or any("\0" in item for item in argv):
        sys.exit(4)
except (KeyError, TypeError, ValueError, AttributeError):
    sys.exit(4)
sys.stdout.write("\0".join(argv) + "\0")
'
)
[[ "${#gate_argv[@]}" -ge 2 ]] || exit 4
version="$(python3 -I - "$versions" "$harness" <<'PY'
import json, sys
with open(sys.argv[1], encoding="utf-8") as handle:
    value = json.load(handle).get(sys.argv[2])
if not isinstance(value, str) or not value.strip():
    sys.exit(4)
print(value.strip())
PY
)" || exit 4
git -C "$repo" checkout --quiet -b m5-control-work

# 2. subagent：argv 取自映像內與 Thala 相同的 harness 定義（launch_argv）。
python3 -I - "$definition" "$harness" "$model" "$scratch/skills" "$provider" "$scratch/prompt.md" > "$scratch/argv" <<'PY' || exit 4
import json, re, sys
definition, harness, model, skills, provider, prompt_path = sys.argv[1:]
with open(definition, encoding="utf-8") as handle:
    data = json.load(handle)
if data.get("harness") != harness:
    sys.exit(4)
with open(prompt_path, encoding="utf-8") as handle:
    prompt = handle.read()
values = {"model": model, "skills": skills, "provider": provider, "prompt": prompt}
placeholder = re.compile(r"\{([a-z_]+)\}")
template = data["launch_argv"]
names = {name for item in template for name in placeholder.findall(item)}
if not names <= values.keys() or ("provider" in names and not provider):
    sys.exit(4)
argv = [placeholder.sub(lambda match: values[match.group(1)], item) for item in template]
mode = "argv" if "prompt" in names else "stdin"
sys.stdout.write("\0".join([mode] + argv) + "\0")
PY
mapfile -d '' -t argv < "$scratch/argv"
mode="${argv[0]}"
argv=("${argv[@]:1}")
harness_exit=0
if [[ "$mode" == argv ]]; then
  (cd "$repo" && exec setsid "$harness" "${argv[@]}") < /dev/null > "$out/events.jsonl" 2> "$out/harness.stderr" &
else
  (cd "$repo" && exec setsid "$harness" "${argv[@]}") < "$scratch/prompt.md" > "$out/events.jsonl" 2> "$out/harness.stderr" &
fi
builder_pgid=$!
wait "$builder_pgid" || harness_exit=$?
# 只清除此 builder 的 process group；禁止波及 host 上其他 job。
kill -KILL -- "-$builder_pgid" 2>/dev/null || true

# 3. 整合 gate 與 4. scratch merge：以相同 strategy 合進停在 base 的 target，gate 不過就退回 base。
git -c core.hooksPath=/dev/null -C "$repo" add -A
git -c core.hooksPath=/dev/null -C "$repo" diff --cached --quiet || git -c core.hooksPath=/dev/null -C "$repo" commit --quiet --no-verify -m "m5 control arm"
work="$(git -C "$repo" rev-parse HEAD)"
changed=false mergeable=false gate=false merged=false lines=0 files=0
if [[ "$work" != "$base" ]]; then
  changed=true
  # m5-size-1 的分層輸入：對照臂相對 base 的變更行數（新增＋刪除）與變更檔數；二進位檔只計檔數。
  read -r lines files < <(git -c core.hooksPath=/dev/null -C "$repo" diff --numstat "$base" "$work" | python3 -I -c '
import sys
lines = files = 0
for row in sys.stdin:
    parts = row.split("\t")
    files += 1
    for value in parts[:2]:
        if value.isdigit():
            lines += int(value)
print(lines, files)
') || exit 4
  git -c core.hooksPath=/dev/null -C "$repo" checkout --quiet -B m5-control-target "$base"
  case "$strategy" in
    merge_commit)
      git -c core.hooksPath=/dev/null -C "$repo" merge --quiet --no-ff --no-edit "$work" && mergeable=true
      ;;
    squash)
      git -c core.hooksPath=/dev/null -C "$repo" merge --quiet --squash "$work" \
        && git -c core.hooksPath=/dev/null -C "$repo" commit --quiet --no-verify -m "m5 control arm (squash)" && mergeable=true
      ;;
    rebase)
      if git -c core.hooksPath=/dev/null -C "$repo" rebase --quiet "$base" "$work"; then
        rebased="$(git -C "$repo" rev-parse HEAD)"
        git -c core.hooksPath=/dev/null -C "$repo" checkout --quiet -B m5-control-target "$base" \
          && git -c core.hooksPath=/dev/null -C "$repo" merge --quiet --ff-only "$rebased" && mergeable=true
      fi
      ;;
  esac
  if [[ "$mergeable" == true ]]; then
    # builder 結束且殘留子行程已終止，才配置 gate 專用的新 Cargo home 與 target。
    CARGO_HOME="$(mktemp -d "$scratch/gate-cargo-home.XXXXXX")" || exit 4
    CARGO_TARGET_DIR="$(mktemp -d "$scratch/gate-target.XXXXXX")" || exit 4
    export CARGO_HOME CARGO_TARGET_DIR
    configure_cargo_vendor || exit 4
    if (cd "$repo" && timeout 7200 "${gate_argv[@]}") > "$out/gate.log" 2>&1; then
      gate=true merged=true
    else
      : # Preserve the failed candidate and gate output for independent review.
    fi
  fi
fi


# Independent review sees the exact merged candidate and the pinned base diff.
candidate="$(git -C "$repo" rev-parse HEAD)"
review_started="$(date +%s)"
printf 'Review candidate %s against base %s. Do not modify files. Return only PASS or FAIL.\n' "$candidate" "$base" > "$scratch/review-prompt.md"
git -c core.hooksPath=/dev/null -C "$repo" diff "$base" HEAD >> "$scratch/review-prompt.md"
python3 -I - "$definition" claude "$reviewer_model" "$scratch/skills" "$provider" "$scratch/review-prompt.md" > "$scratch/argv" <<'PY' || exit 4
import json, re, sys
definition, harness, model, skills, provider, prompt_path = sys.argv[1:]
with open(definition, encoding="utf-8") as handle:
    data = json.load(handle)
if data.get("harness") != harness:
    sys.exit(4)
with open(prompt_path, encoding="utf-8") as handle:
    prompt = handle.read()
values = {"model": model, "skills": skills, "provider": provider, "prompt": prompt}
placeholder = re.compile(r"\{([a-z_]+)\}")
template = data["launch_argv"]
names = {name for item in template for name in placeholder.findall(item)}
if not names <= values.keys() or ("provider" in names and not provider):
    sys.exit(4)
argv = [placeholder.sub(lambda match: values[match.group(1)], item) for item in template]
mode = "argv" if "prompt" in names else "stdin"
sys.stdout.write("\0".join([mode] + argv) + "\0")
PY
mapfile -d '' -t argv < "$scratch/argv"
mode="${argv[0]}"
argv=("${argv[@]:1}")
review_exit=0
if [[ "$mode" == argv ]]; then
  (cd "$repo" && claude "${argv[@]}") < /dev/null > "$out/review.jsonl" 2> "$out/review.stderr" || review_exit=$?
else
  (cd "$repo" && claude "${argv[@]}") < "$scratch/review-prompt.md" > "$out/review.jsonl" 2> "$out/review.stderr" || review_exit=$?
fi

review_finished="$(date +%s)"
reviewed="$(git -C "$repo" rev-parse HEAD)"
[[ -z "$(git -C "$repo" status --porcelain)" ]] || reviewed=dirty
python3 -I - "$out/review.jsonl" "$out/review-result.json" "$candidate" "$reviewed" "$review_started" "$review_finished" "$review_exit" <<'PY_REVIEW'
import json, sys
raw, dest, candidate, reviewed, start, end, code = sys.argv[1:]
try:
    rows = [json.loads(line) for line in open(raw) if line.strip()]
    last = [row for row in rows if row.get('type') == 'result'][-1]
    passed = int(code) == 0 and not last.get('is_error', False) and last.get('result', '').strip() == 'PASS' and candidate == reviewed
except (ValueError, IndexError, OSError, AttributeError):
    passed = False
with open(dest, 'w') as handle:
    json.dump(dict(candidate_commit=candidate, reviewed_commit=reviewed, started_unix=int(start), finished_unix=int(end), passed=passed), handle)
PY_REVIEW

python3 -I - "$out/result.json" "$version" "$harness_exit" "$changed" "$mergeable" "$gate" "$merged" "$lines" "$files" <<'PY'
import json, sys
path, version, code, changed, mergeable, gate, merged, lines, files = sys.argv[1:]
with open(path, "w", encoding="utf-8") as handle:
    json.dump({
        "harness_version": version,
        "harness_exit": int(code),
        "changed": changed == "true",
        "mergeable": mergeable == "true",
        "integration_gate_passed": gate == "true",
        "scratch_merged": merged == "true",
        "lines_changed": int(lines),
        "files_changed": int(files),
    }, handle)
PY
SH
}

# 容器結果 → raw 事件檔（原樣）與 ControlSampleRecord 樣本；已存在退出 3，結果不完整退出 4。
# 用量：claude 的 raw 依與定稿 `report/usage.rs::parse_claude_stream_json` 相同的規則解析（最後一個
# type=result 事件的 usage 四欄與 num_turns，全是非負整數；任一非空行不是合法 JSON 即整份不可解析），
# 解析得到才填 token 與 requests 並標 HarnessEvents；否則（含非 claude harness）標 Unobservable、全 0，
# 與定稿「無 parser 只接受 Unobservable」一致。兩者一致由 usage.rs 的
# m5_pair_run_record_matches_finalize_usage_parsing 守護。
thala_ctl_m5_pair_run_record() {
  python3 -I - "$@" <<'PY'
import hashlib, json, os, sys
(out, evidence, sample_rel, raw_rel, repo, pair_issue, control_issue, harness, model,
 image, base, started, finished, load_milli, reviewer, first_review) = sys.argv[1:]

U64_MAX = 2**64 - 1


def _reject_constant(_name):
    raise ValueError("non-finite number")


def _u64(value):
    # serde_json 的 as_u64：只有落在 u64 的非負整數（布林、浮點、字串都不是）。
    if type(value) is int and 0 <= value <= U64_MAX:
        return value
    raise ValueError("not u64")


def parse_claude_stream_json(data):
    last = None
    for line in data.split(b"\n"):
        if not line.strip(b" \t\r\x0b\x0c"):
            continue
        try:
            value = json.loads(line.decode("utf-8"), parse_constant=_reject_constant)
        except ValueError:
            return None
        if isinstance(value, dict) and value.get("type") == "result":
            last = value
    if last is None:
        return None
    try:
        usage = last["usage"]
        return (
            _u64(usage["input_tokens"]),
            _u64(usage["output_tokens"]),
            _u64(usage["cache_read_input_tokens"]),
            _u64(usage["cache_creation_input_tokens"]),
            _u64(last["num_turns"]),
        )
    except (KeyError, TypeError, ValueError):
        return None


def size_bucket(lines, files):
    # m5-size-1：行數 ≤50／≤300／>300 × 檔數 ≤3／>3（同 shadow.rs 的 SIZE_LEVELS）。
    row = "le50" if lines <= 50 else "le300" if lines <= 300 else "gt300"
    return f"lines_{row}_files_{'le3' if files <= 3 else 'gt3'}"


def regular(path):
    return os.path.isfile(path) and not os.path.islink(path)

result_path = os.path.join(out, "result.json")
events_path = os.path.join(out, "events.jsonl")
if not (regular(result_path) and regular(events_path)):
    sys.exit(4)
try:
    with open(result_path, encoding="utf-8") as handle:
        result = json.load(handle)
    with open(events_path, "rb") as handle:
        raw = handle.read()
except (OSError, ValueError):
    sys.exit(4)
flags = ("changed", "mergeable", "integration_gate_passed", "scratch_merged")
if (
    not isinstance(result, dict)
    or not isinstance(result.get("harness_version"), str)
    or type(result.get("harness_exit")) is not int
    or any(type(result.get(flag)) is not bool for flag in flags)
    or any(type(result.get(key)) is not int or result[key] < 0 for key in ("lines_changed", "files_changed"))
):
    sys.exit(4)
reviewer_harness, _, reviewer_model = reviewer.partition("/")
if not reviewer_harness or not reviewer_model or (first_review not in ("true", "false") and not regular(os.path.join(out, "review-result.json"))):
    sys.exit(4)
usage = parse_claude_stream_json(raw) if harness == "claude" else None
tokens = usage or (0, 0, 0, 0, 0)

sample = {
    "pair": {"repo": repo, "issue": pair_issue},
    "control_issue": int(control_issue) if control_issue else None,
    "arm": "direct_subagent",
    "agent_model": {"harness": harness, "model": model},
    "reviewer": {"harness": reviewer_harness, "model": reviewer_model},
    "usage_source": "harness_events" if usage else "unobservable",
    "raw_usage_digest": hashlib.sha256(raw).hexdigest(),
    "size_bucket": size_bucket(result["lines_changed"], result["files_changed"]),
    "harness_version": result["harness_version"],
    "image_id": image,
    "base_commit": base,
    "started_unix": int(started),
    "finished_unix": int(finished),
    "input_tokens": tokens[0],
    "output_tokens": tokens[1],
    "cache_read_tokens": tokens[2],
    "cache_write_tokens": tokens[3],
    "requests": tokens[4],
    "first_review_passed": first_review == "true",
    "mergeable": result["mergeable"],
    "integration_gate_passed": result["integration_gate_passed"],
    "scratch_merged": result["scratch_merged"],
    "regression_found": None,
    "rework_rounds": 0,
    "interventions": 0,
    "load_avg_start_milli": int(load_milli),
    "notes": (
        f"pair-run：harness_exit={result['harness_exit']}、changed={str(result['changed']).lower()}；"
        f"用量{'取自 raw 的 claude result 事件' if usage else '無法解析，記 unobservable'}；"
        "reviewer 與 first_review_passed 為執行時明確提供的複驗結果；"
        f"size_bucket 依 m5-size-1 由對照臂變更（{result['lines_changed']} 行、{result['files_changed']} 檔）產生"
    ),
}
review_path = os.path.join(out, "review-result.json")
review_raw = None
if regular(review_path):
    with open(review_path, encoding="utf-8") as handle:
        review = json.load(handle)
    with open(os.path.join(out, "review.jsonl"), "rb") as handle:
        review_raw = handle.read()
    parsed_review = parse_claude_stream_json(review_raw)
    review_source = "harness_events" if parsed_review else "unobservable"
    parsed_review = parsed_review or (0, 0, 0, 0, 0)
    sample["first_review_passed"] = review.pop("passed")
    sample["review"] = dict(review, raw_usage_digest=hashlib.sha256(review_raw).hexdigest(), usage_source=review_source,
        **dict(zip(("input_tokens", "output_tokens", "cache_read_tokens", "cache_write_tokens", "requests"), parsed_review)))
    sample["notes"] = "pair-run：獨立 reviewer 實際結果；失敗樣本亦保留"

group = os.path.join(evidence, "control-group")
private = evidence + ".private-raw"
raw_path = os.path.join(private, os.path.basename(raw_rel)) if review_raw is not None else os.path.join(evidence, raw_rel)
sample_path = os.path.join(evidence, sample_rel)
try:
    for directory in (group, private) if review_raw is not None else (group, os.path.join(group, "raw")):
        if os.path.islink(directory):
            sys.exit(4)
        os.makedirs(directory, mode=0o700, exist_ok=True)
    if review_raw is not None:
        os.chmod(private, 0o700)
    with open(raw_path, "xb") as handle:
        handle.write(raw)
    if review_raw is not None:
        with open(raw_path.replace('.direct-subagent.jsonl', '.review.jsonl'), 'xb') as handle:
            handle.write(review_raw)
    try:
        # A hard link publishes the fully flushed sample atomically without overwriting.
        temporary = sample_path + ".pending"
        with open(temporary, "x", encoding="utf-8") as handle:
            handle.write(json.dumps(sample, ensure_ascii=False, indent=2) + "\n")
            handle.flush()
            os.fsync(handle.fileno())
        os.link(temporary, sample_path)
        os.unlink(temporary)
    except BaseException:
        os.unlink(raw_path)
        raise
except FileExistsError:
    sys.exit(3)
except OSError:
    sys.exit(4)
print(
    f"raw={raw_rel} integration_gate_passed={str(result['integration_gate_passed']).lower()}"
    f" scratch_merged={str(result['scratch_merged']).lower()}"
)
PY
}

thala_ctl_m5_pair_run() {
  local issue="" pair_of="" harness="" model="" strategy="merge_commit" reviewer="" first_review=""
  while (($# > 0)); do
    case "$1" in
      -h | --help)
        printf 'OK m5 pair-run --issue N [--pair-of M] --harness H --model M --reviewer H/M [--merge-strategy merge_commit|squash|rebase]\n'
        printf 'NOTE: THALA_M5_PAIR_SOURCE_URL 是彩排專用覆寫，正式環境不可設；它不影響 v7 command_map 的命令/旗標分類。\n'
        return 0
        ;;
      --issue | --pair-of | --harness | --model | --merge-strategy | --reviewer | --first-review-passed)
        (($# >= 2)) || thala_ctl_usage "pair-run $1 需要值"
        case "$1" in
          --issue) issue="$2" ;;
          --pair-of) pair_of="$2" ;;
          --harness) harness="$2" ;;
          --model) model="$2" ;;
          --merge-strategy) strategy="$2" ;;
          --reviewer) reviewer="$2" ;;
          --first-review-passed) first_review="$2" ;;
        esac
        shift 2
        ;;
      *) thala_ctl_usage "pair-run 參數未知" ;;
    esac
  done
  [[ "$issue" =~ ^[1-9][0-9]{0,9}$ ]] || thala_ctl_usage "pair-run 需要 --issue N（正整數）"
  [[ -z "$pair_of" || "$pair_of" =~ ^[1-9][0-9]{0,9}$ ]] || thala_ctl_usage "pair-run --pair-of 必須是正整數"
  [[ "$harness" == claude && "$reviewer" == claude/* ]] || thala_ctl_usage "本版 control 僅支援 Claude builder 與 Claude reviewer（--harness claude）"
  [[ "$model" =~ ^[A-Za-z0-9._-]+$ ]] || thala_ctl_usage "pair-run 需要 --model"
  case "$strategy" in
    merge_commit | squash | rebase) ;;
    *) thala_ctl_usage "pair-run --merge-strategy 只接受 merge_commit、squash、rebase" ;;
  esac
  [[ -z "$first_review" ]] || thala_ctl_usage "不得預填品質結果；由獨立 reviewer 產生"
  # 品質面不得有預設值：reviewer 與 first_review_passed 由人工或獨立 reviewer 複驗後明確提供。
  [[ "$reviewer" =~ ^[A-Za-z0-9._-]+/[A-Za-z0-9._-]+$ ]] || thala_ctl_usage "pair-run 需要 --reviewer harness/model（複驗者）"
  [[ -n "${THALA_M5_EVIDENCE_DIR:-}" ]] || thala_ctl_usage "缺少 THALA_M5_EVIDENCE_DIR（evidence 根目錄）"
  local evidence="${THALA_M5_EVIDENCE_DIR%/}"
  [[ -d "$evidence" && ! -L "$evidence" ]] || thala_ctl_usage "THALA_M5_EVIDENCE_DIR 不是目錄"
  thala_ctl_require THALA_HOST_ROOT
  # Host-wide exclusive arm lock; held through private archive and publication.
  exec {pair_lock}>"$THALA_HOST_ROOT/.m5-control.lock"
  flock -n "$pair_lock" || thala_ctl_refused "另一個 control arm 執行中"
  [[ -n "${THALA_M5_ENVELOPE_REMAINING:-}" && -n "${THALA_M5_THALA_RESERVE:-}" && -n "${THALA_M5_CONTROL_RESERVE:-}" ]] || thala_ctl_refused "需要最新共用包絡剩餘與兩臂預留（含 reviewer）"
  thala_ctl_m5_pair_run_check_envelope "$THALA_M5_ENVELOPE_REMAINING" "$THALA_M5_THALA_RESERVE" "$THALA_M5_CONTROL_RESERVE" || return 3

  # 1. 凍結：active 凍結取自 trial freeze status；base_commit 與路由取自同 digest 的 evidence freeze.json。
  local status_out="" rc=0
  status_out="$(thala_ctl_exec_raw trial freeze status 2>/dev/null)" || rc=$?
  ((rc == 0)) || thala_ctl_failed "讀不到凍結（trial freeze status 退出 ${rc}）"
  [[ "$status_out" != none ]] || thala_ctl_refused "沒有 active 凍結"
  # 逐欄 key=value 解析：必要欄位須齊全、不重複、格式正確；唯一允許的額外欄位是行尾的
  # rc_subset_fixtures=（產品 CLI 自 6009052a 起輸出，逗號分隔，可為空）。其餘未知欄位一律 fail-closed。
  local -a status_words=()
  local status_word status_key status_val
  local -A status_seen=()
  [[ "$status_out" != *$'\n'* ]] || thala_ctl_failed "凍結狀態格式不符"
  read -r -a status_words <<<"$status_out"
  local status_count=${#status_words[@]} status_index=0
  ((status_count >= 6 && status_count <= 7)) || thala_ctl_failed "凍結狀態格式不符"
  for status_word in "${status_words[@]}"; do
    status_index=$((status_index + 1))
    status_key="${status_word%%=*}"
    [[ "$status_word" == *=* ]] || thala_ctl_failed "凍結狀態格式不符"
    status_val="${status_word#*=}"
    [[ -z "${status_seen[$status_key]:-}" ]] || thala_ctl_failed "凍結狀態格式不符"
    status_seen[$status_key]=1
    case "$status_key" in
      freeze|rc_build_id) [[ "$status_val" =~ ^[0-9a-f]{64}$ ]] || thala_ctl_failed "凍結狀態格式不符" ;;
      trial_branch|inject_branch|evidence_branch) [[ -n "$status_val" ]] || thala_ctl_failed "凍結狀態格式不符" ;;
      installed_unix) [[ "$status_val" =~ ^[0-9]+$ ]] || thala_ctl_failed "凍結狀態格式不符" ;;
      rc_subset_fixtures)
        ((status_index == status_count)) || thala_ctl_failed "凍結狀態格式不符"
        [[ "$status_val" =~ ^[A-Za-z0-9_.,-]*$ ]] || thala_ctl_failed "凍結狀態格式不符" ;;
      *) thala_ctl_failed "凍結狀態格式不符" ;;
    esac
  done
  local required_key
  for required_key in freeze rc_build_id trial_branch inject_branch evidence_branch installed_unix; do
    [[ -n "${status_seen[$required_key]:-}" ]] || thala_ctl_failed "凍結狀態格式不符"
  done
  local f_freeze="" f_build="" f_trial="" f_inject="" f_evidence=""
  for status_word in "${status_words[@]}"; do
    case "$status_word" in
      freeze=*) f_freeze="${status_word#*=}" ;;
      rc_build_id=*) f_build="${status_word#*=}" ;;
      trial_branch=*) f_trial="${status_word#*=}" ;;
      inject_branch=*) f_inject="${status_word#*=}" ;;
      evidence_branch=*) f_evidence="${status_word#*=}" ;;
    esac
  done
  local rc_build_id="$f_build" frozen_out=""
  rc=0
  frozen_out="$(thala_ctl_m5_pair_run_freeze "$evidence/freeze.json" "$f_freeze" "$rc_build_id" \
    "$f_trial" "$f_inject" "$f_evidence" 2>/dev/null)" || rc=$?
  case "$rc" in
    0) ;;
    3) thala_ctl_refused "evidence 的 freeze.json 與 active 凍結不符" ;;
    *) thala_ctl_failed "evidence 的 freeze.json 讀不到或格式不符" ;;
  esac
  local -a frozen=()
  mapfile -t frozen <<< "$frozen_out"
  ((${#frozen[@]} == 3)) || thala_ctl_failed "evidence 的 freeze.json 格式不符"
  local source_repo="${frozen[0]}" base_commit="${frozen[1]}" route="${frozen[2]}"
  local source_url=""
  source_url="$(thala_ctl_m5_pair_run_source_url "$source_repo")" || return 4
  local active_json=""
  active_json="$(thala_ctl_exec_raw trial freeze status --format json)" || return 3
  python3 -I - "$evidence/freeze.json" "$active_json" <<'PY_ACTIVE' || return 3
import json, sys
with open(sys.argv[1], encoding="utf-8") as handle:
    if json.load(handle) != json.loads(sys.argv[2]):
        sys.exit(3)
PY_ACTIVE
  thala_ctl_m5_pair_run_route_ok "$active_json" "$harness/$model" "$reviewer" \
    || thala_ctl_refused "builder／reviewer 不符合凍結角色或 tier"

  [[ "$harness" == claude && "$reviewer" == claude/* && "$reviewer" != "$harness/$model" ]] || thala_ctl_usage "本版需要 Claude builder 與不同模型的 Claude reviewer"
  # RC image：執行中容器的 image id（不是 tag），其 source tree 推得的 build-id 必須等於凍結。
  local image="" tree="" build=""
  image="${THALA_M5_FROZEN_IMAGE:-}"
  [[ "$image" =~ ^sha256:[0-9a-f]{64}$ ]] || thala_ctl_failed "取不到執行中容器的 RC image id"
  tree="$(thala_ctl_m5_capture_label "$image" org.opencontainers.image.revision)"
  [[ "$tree" =~ ^[0-9a-f]{40}$ ]] || thala_ctl_failed "RC image 缺 source tree label"
  build="$(thala_ctl_m5_build_id "$tree" 2>/dev/null)" || thala_ctl_failed "無法計算 RC build-id"
  [[ "$build" == "$rc_build_id" ]] || thala_ctl_refused "執行中容器的 image 不是凍結的 RC build"

  # <pair> 與 report 讀回的檔名相同（repo 的 / 換成 #）；同一配對只跑一次，不覆寫、不挑選。
  local pair_issue="${pair_of:-$issue}" control_issue=""
  [[ -z "$pair_of" ]] || control_issue="$issue"
  local pair="${source_repo//\//#}#${pair_issue}"
  local sample_rel="control-group/${pair}.json" raw_rel="control-group/raw/${pair}.direct-subagent.jsonl"
  if [[ -e "$evidence/$sample_rel" || -L "$evidence/$sample_rel" || -e "$evidence/$raw_rel" || -L "$evidence/$raw_rel" ]]; then
    thala_ctl_refused "對照樣本 ${sample_rel} 已存在（不覆寫、不重跑）"
  fi
  # Refresh both arms from complete published samples and refuse current closed envelopes.
  local control_samples envelope_status
  control_samples=$(python3 -I - "$evidence/control-group" <<'PY_ENVELOPE'
import json, pathlib, sys
root = pathlib.Path(sys.argv[1])
paths = sorted(root.glob('*.json')) if root.is_dir() else []
if any(path.is_symlink() for path in paths):
    raise SystemExit(3)
print(json.dumps([json.loads(path.read_text()) for path in paths]))
PY_ENVELOPE
) || thala_ctl_refused "無法核對完整對照樣本"
  envelope_status=$(thala_ctl_m5_deadline thala_ctl_m5_exec_stdin "$control_samples" trial envelope status --control-group-stdin) || thala_ctl_refused "目前包絡覆核未通過"
  [[ "$envelope_status" == *harness=* && "$envelope_status" != *condition=suspended* && "$envelope_status" == *active_span=none* ]] || thala_ctl_refused "目前包絡不允許啟動 control arm"
  # claude 優先用長期 token（不複製 OAuth 登入檔，避免 refresh 輪替讓正式容器的憑證失效）。
  local long_lived="" token_rc=0 cred_src="" cred_dest=""
  if [[ "$harness" == claude ]]; then
    long_lived="$(thala_ctl_m5_pair_run_long_lived_token 2>/dev/null)" || token_rc=$?
    ((token_rc == 0)) || thala_ctl_refused "claude 長期 token 形狀不合或來源不是一般檔"
  fi
  if [[ -z "$long_lived" ]]; then
    read -r cred_src cred_dest < <(thala_ctl_m5_pair_run_cred "$harness")
    [[ -f "$THALA_HOST_ROOT/creds/$cred_src" && ! -L "$THALA_HOST_ROOT/creds/$cred_src" ]] \
      || thala_ctl_refused "缺少 ${harness} 憑證（先執行 sync-creds；claude 建議改用長期 token）"
  fi

  # scratch：任務文字、暫置憑證與容器輸出；結束即刪。
  local work="" scratch=""
  work="$(thala_ctl_m5_work_dir)" || thala_ctl_failed "無法建立 scratch"
  # shellcheck disable=SC2064
  THALA_M5_PAIR_WORK="$work"
  THALA_M5_PAIR_EVIDENCE="$evidence"
  # Keep every attempt privately, including infrastructure failures; never archive HOME.
  trap 'pair_rc=$?; work="$THALA_M5_PAIR_WORK"; evidence="$THALA_M5_PAIR_EVIDENCE"; archive="$evidence.private-raw/attempts/$(basename "$work")"; mkdir -p "$archive"; chmod 0700 "$evidence.private-raw" "$evidence.private-raw/attempts" "$archive"; cp -a "$work/scratch/out" "$archive/" 2>/dev/null || true; cp "$work/container.log" "$work/record.stderr" "$archive/" 2>/dev/null || true; rm -rf -- "$work"; exit "$pair_rc"' EXIT
  scratch="$work/scratch"
  mkdir -p "$scratch/home" "$scratch/out"
  gh issue view "$issue" --repo "$source_repo" --json title,body > "$work/issue.json" 2>/dev/null \
    || thala_ctl_failed "讀不到 issue #${issue}"
  thala_ctl_m5_pair_run_prompt "$issue" "$work/issue.json" "$scratch/prompt.md" 2>/dev/null \
    || thala_ctl_failed "issue #${issue} 的內容格式不符"
  if [[ -z "$long_lived" ]]; then
    mkdir -p "$scratch/home/$(dirname "$cred_dest")"
    cp -- "$THALA_HOST_ROOT/creds/$cred_src" "$scratch/home/$cred_dest" 2>/dev/null \
      || thala_ctl_failed "無法暫置 ${harness} 憑證"
    chmod 0600 "$scratch/home/$cred_dest"
  fi

  local load="" load_milli=""
  if [[ -r /proc/loadavg ]]; then
    read -r load _ < /proc/loadavg || true
  fi
  [[ "$load" =~ ^[0-9]+(\.[0-9]+)?$ ]] || thala_ctl_failed "讀不到 /proc/loadavg"
  load_milli="$(python3 -I -c 'import sys; print(min(round(float(sys.argv[1]) * 1000), 4294967295))' "$load")"

  # 2. host 端先以 host 的 git 設定與憑證從來源 repo 取出 base_commit，放進 scratch；容器只用 /scratch/repo。
  if thala_ctl_m5_pair_run_prepare_source_repo "$source_url" "$scratch/repo" "$base_commit" "$tree"; then
    :
  else
    local prepare_rc=$?
    case "$prepare_rc" in
      3) thala_ctl_refused "base_commit 的 tree 與 RC image 的 source tree 不符" ;;
      *) thala_ctl_failed "host 端取得 base_commit 失敗" ;;
    esac
  fi

  # 3. 一次性容器：只掛 scratch（另唯讀掛帳號檔）；不掛受管 repo、state 或其他 volume。
  thala_ctl_m5_pair_run_account_files "$image" "$work/etc" \
    || thala_ctl_failed "無法由 RC image 取得帳號檔"
  local provider=""
  local -a run_args=(
    run --rm
    --entrypoint bash
    --user "$(id -u):$(id -g)"
    --read-only
    --tmpfs /tmp:rw,nosuid,nodev,exec,mode=1777
    --cap-drop=ALL
    --security-opt no-new-privileges
    --mount "type=bind,src=${scratch},dst=/scratch"
    --mount "type=bind,src=${work}/etc/passwd,dst=/etc/passwd,readonly"
    --mount "type=bind,src=${work}/etc/group,dst=/etc/group,readonly"
    --workdir /scratch
  )
  if [[ -n "${THALA_DOCKER_NETWORK:-}" ]]; then
    run_args+=(--network "$THALA_DOCKER_NETWORK")
  fi
  # 長期 token 只以 `-e NAME`（不帶值）交給容器，值從 docker client 的環境繼承，不進 argv。
  if [[ -n "$long_lived" ]]; then
    run_args=("${run_args[@]:0:1}" -e CLAUDE_CODE_OAUTH_TOKEN "${run_args[@]:1}")
  fi
  run_args+=(
    "$image" -c "$(thala_ctl_m5_pair_run_container_script)" thala-m5-pair-run
    /scratch /scratch/repo "$base_commit" "$tree" "$harness" "$model" "$strategy"
    "/usr/share/thala/harness/${harness}.json" /opt/thala/harness-versions.json "$provider" "${reviewer#*/}"
    /opt/thala/cargo-vendor
  )
  local started="" finished="" run_rc=0
  started="$(date +%s)"
  CLAUDE_CODE_OAUTH_TOKEN="$long_lived" docker "${run_args[@]}" > "$work/container.log" 2>&1 || run_rc=$?
  finished="$(date +%s)"
  case "$run_rc" in
    0) ;;
    3) thala_ctl_refused "base_commit 的 tree 與 RC image 的 source tree 不符" ;;
    *) thala_ctl_failed "一次性容器失敗（退出碼 ${run_rc}）" ;;
  esac

  # 5～6. raw 事件檔原樣存證、digest 與樣本。
  local summary=""
  rc=0
  summary="$(thala_ctl_m5_pair_run_record "$scratch/out" "$evidence" "$sample_rel" "$raw_rel" \
    "$source_repo" "$pair_issue" "$control_issue" "$harness" "$model" "$image" "$base_commit" \
    "$started" "$finished" "$load_milli" "$reviewer" "$first_review" 2>"$work/record.stderr")" || rc=$?
  case "$rc" in
    0) ;;
    3) thala_ctl_refused "對照樣本 ${sample_rel} 已存在（不覆寫）" ;;
    *) thala_ctl_failed "一次性容器的結果不完整，未寫樣本" ;;
  esac
  printf 'OK pair-run %s\n%s\n' "$sample_rel" "$summary"
}
