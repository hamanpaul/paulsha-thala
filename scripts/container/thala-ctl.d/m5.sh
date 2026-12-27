# M5 host 子命令（規格 §1.7、§5.2、§4.14、§9.8）：preflight、watch、pair-run、egress-capture。
# HostFacts 經 stdin 交給容器內 `thala trial preflight --format json`。
# thala_ctl_exec 沒有 docker exec -i，stdin 到不了容器；這裡自行附上 -i，不改 exec.sh。
thala_ctl_m5_work_dir() {
  if [[ -n "${THALA_HOST_ROOT:-}" ]]; then
    mktemp -d "${THALA_HOST_ROOT}/m5.XXXXXX"
  else
    mktemp -d
  fi
}

# 只遮罩已知憑證形狀與環境中的 token 值。不把原文字印到錯誤訊息。
thala_ctl_m5_redact() {
  python3 -c 'import os,re,sys
text=sys.stdin.read()
for key in ("GH_TOKEN","GITHUB_TOKEN","GH_ENTERPRISE_TOKEN","GOOGLE_APPLICATION_CREDENTIALS","GOOGLE_CLOUD_API_KEY","VERTEX_API_KEY"):
    value=os.environ.get(key)
    if value:
        text=text.replace(value,"[REDACTED]")
text=re.sub(r"sk-[A-Za-z0-9_\-]{4,}","[REDACTED]",text)
text=re.sub(r"ghp_[A-Za-z0-9]{4,}","[REDACTED]",text)
text=re.sub(r"github_pat_[A-Za-z0-9_]{4,}","[REDACTED]",text)
text=re.sub(r"AIza[A-Za-z0-9_\-]{35}","[REDACTED]",text)
text=re.sub(r"-----BEGIN [A-Z0-9 ]+-----","[REDACTED]",text)
sys.stdout.write(text)'
}

thala_ctl_m5_disk_free() {
  local target="$1" host_out=""
  if [[ -n "${THALA_TEST_FREE_BYTES:-}" ]]; then
    printf '%s\n' "$THALA_TEST_FREE_BYTES"
    return 0
  fi
  host_out="$(df -B1 --output=avail -- "$target" 2>/dev/null | awk 'NR==2 { print $1 }' || true)"
  if [[ "$host_out" =~ ^[0-9]+$ ]]; then
    printf '%s\n' "$host_out"
    return 0
  fi
  return 1
}

thala_ctl_m5_min_disk() {
  local path="" free="" min=""
  while IFS= read -r path; do
    [[ -n "$path" ]] || continue
    free="$(thala_ctl_m5_disk_free "$path" || true)"
    if [[ "$free" =~ ^[0-9]+$ ]]; then
      if [[ -z "$min" || "$free" -lt "$min" ]]; then
        min="$free"
      fi
    fi
  done < <(thala_ctl_disk_paths)
  [[ -n "$min" ]] || return 1
  printf '%s\n' "$min"
}

thala_ctl_m5_container_count() {
  local name="" count=0
  while IFS= read -r name; do
    [[ -n "$name" && "$name" != "${THALA_CONTAINER:-thala-runtime}" ]] || continue
    count=$((count + 1))
  done < <(docker ps --filter status=running --format '{{.Names}}' 2>/dev/null || true)
  printf '%s\n' "$count"
}

# 與 thala_ctl_exec_user 相同的 100+ 退出碼，但保留 stdin。
thala_ctl_m5_exec_stdin() {
  local payload="$1"
  shift
  local status=0
  THALA_M5_EXEC_OUT="$(printf '%s' "$payload" | docker exec -i --user thala-core "${THALA_CONTAINER:-thala-runtime}" sh -c '
    if [ -f /etc/thala/daemon.json ]; then
      THALA_CONFIG=/etc/thala/daemon.json
    else
      THALA_CONFIG=/opt/thala/daemon.default.json
    fi
    export THALA_CONFIG
    "$@"
    status=$?
    case "$status" in
      0|1|2|3|4|5) exit $((100 + status)) ;;
      *) exit 106 ;;
    esac
  ' thala-ctl thala "$@")" || status=$?
  if (( status >= 100 && status <= 105 )); then
    return $((status - 100))
  fi
  if (( status == 0 )); then
    return 0
  fi
  return 4
}

thala_ctl_m5_capture_label() {
  local image="$1" key="$2"
  docker image inspect --format "{{ index .Config.Labels \"${key}\" }}" "$image" 2>/dev/null || true
}

thala_ctl_m5_build_id() {
  local source_tree="$1"
  [[ "$source_tree" =~ ^[0-9a-f]{40}$ ]] || return 1
  # Mirror BuildId::of_integration_tree: Digest::of(("git-tree", TreeId)).
  python3 - "$source_tree" <<'PY'
import hashlib, json, re, sys
tree = sys.argv[1]
if not re.fullmatch(r"[0-9a-f]{40}", tree):
    raise SystemExit(1)
payload = json.dumps(("git-tree", tree), separators=(",", ":")).encode("utf-8")
print(hashlib.sha256(payload).hexdigest())
PY
}

thala_ctl_m5_write_facts() {
  local work="$1"
  python3 - "$work" docs/m5-exit <<'PY'
import json, os, pathlib, re, sys
work = pathlib.Path(sys.argv[1])
exit_dir = pathlib.Path(sys.argv[2])
inbox = work / "in"

def read(name):
    path = inbox / name
    if not path.is_file():
        return ""
    return path.read_text(encoding="utf-8", errors="replace").strip()

def tainted(text):
    raw = "" if text is None else str(text)
    for key in ("GH_TOKEN", "GITHUB_TOKEN", "GH_ENTERPRISE_TOKEN", "GOOGLE_APPLICATION_CREDENTIALS", "GOOGLE_CLOUD_API_KEY", "VERTEX_API_KEY"):
        value = os.environ.get(key)
        if value and value in raw:
            return True
    credential_shapes = (
        r"sk-[A-Za-z0-9_-]{20,}",
        r"ghp_[A-Za-z0-9]{30,}",
        r"github_pat_[A-Za-z0-9_]{20,}",
        r"AIza[A-Za-z0-9_-]{35}",
        r"-----BEGIN [A-Z ]*PRIVATE KEY-----",
    )
    return any(re.search(pattern, raw) for pattern in credential_shapes)

def clean(text):
    text = (text or "").strip()
    if not text or text == "<no value>" or tainted(text):
        return None
    return text

facts = {}
source = clean(read("source_tree"))
if source:
    facts["source_tree"] = source
build = read("build_id").strip()
if re.fullmatch(r"[0-9a-f]{64}", build):
    facts["build_id"] = build
disk = read("disk_available_bytes")
if re.fullmatch(r"[0-9]+", disk):
    facts["disk_available_bytes"] = int(disk)
scheduled = read("disk_guard_scheduled")
if scheduled in ("true", "false"):
    facts["disk_guard_scheduled"] = scheduled == "true"
load = clean(read("loadavg"))
if load:
    facts["loadavg"] = load
count = read("other_long_running_containers")
if re.fullmatch(r"[0-9]+", count):
    facts["other_long_running_containers"] = int(count)
skew = read("clock_skew_secs")
if re.fullmatch(r"[0-9]+", skew):
    facts["clock_skew_secs"] = int(skew)

source_repo = None
freeze_path = exit_dir / "freeze.json"
if freeze_path.is_file() and not freeze_path.is_symlink():
    try:
        freeze = json.loads(freeze_path.read_text(encoding="utf-8"))
    except (OSError, json.JSONDecodeError):
        freeze = None
    candidate = freeze.get("source_repo") if isinstance(freeze, dict) else None
    if isinstance(candidate, str) and re.fullmatch(r"[A-Za-z0-9_.-]+/[A-Za-z0-9_.-]+", candidate):
        source_repo = candidate

def issue_keys(name):
    """gh issue list 的輸出轉成 issue 鍵；讀不到或不是 JSON 陣列 → None（不送該事實）。"""
    raw = read(name)
    if not source_repo or not raw or tainted(raw):
        return None
    try:
        rows = json.loads(raw)
    except json.JSONDecodeError:
        return None
    if not isinstance(rows, list):
        return None
    keys, seen = [], set()
    for row in rows:
        number = row.get("number") if isinstance(row, dict) else None
        if isinstance(number, bool):
            continue
        if isinstance(number, int) and number > 0:
            issue = str(number)
        elif isinstance(number, str) and number.isdigit() and int(number) > 0:
            issue = str(int(number))
        else:
            continue
        if issue in seen:
            continue
        seen.add(issue)
        keys.append({"repo": source_repo, "issue": issue})
    return keys

keys = issue_keys("gh_issues")
if keys:
    facts["open_cohort_issues"] = keys
# §1.7 第 10 項（m5-owner-43 連帶，WP4 review7）：m5-control 清單可為空陣列；gh 失敗則不送，preflight fail-closed。
keys = issue_keys("gh_control_issues")
if keys is not None:
    facts["control_issues"] = keys

registry_path = exit_dir / "issues.json"
if registry_path.is_file():
    try:
        registry = json.loads(registry_path.read_text(encoding="utf-8"))
    except (OSError, json.JSONDecodeError):
        registry = None
    if isinstance(registry, list) and registry and not tainted(json.dumps(registry, ensure_ascii=False)):
        facts["issue_registry"] = registry

home = pathlib.Path.home()
route_tokens_by_route = {}
has_route_tokens_by_route = False
for name in ("summary.json", "p90.json"):
    path = home / "prj_pri" / "thala-model-eval" / "v1" / name
    if not path.is_file() or path.is_symlink():
        continue
    try:
        data = json.loads(path.read_text(encoding="utf-8"))
    except (OSError, json.JSONDecodeError):
        continue
    if not isinstance(data, dict) or tainted(json.dumps(data, ensure_ascii=False)):
        continue
    jobs, tokens = data.get("jobs_per_item_p90"), data.get("tokens_per_job_p90")
    if isinstance(jobs, int) and not isinstance(jobs, bool) and jobs > 0 and isinstance(tokens, int) and not isinstance(tokens, bool) and tokens > 0:
        facts.setdefault("jobs_per_item_p90", jobs)
        facts.setdefault("tokens_per_job_p90", tokens)
    route_tokens = data.get("tokens_per_job_p90_by_route")
    if isinstance(route_tokens, dict):
        # Keep entries intact so the daemon can ignore invalid per-route values, fall back
        # to the global p90 and report which key was invalid. Summary and p90 may each add keys.
        route_tokens_by_route.update(route_tokens)
        has_route_tokens_by_route = True
if has_route_tokens_by_route:
    facts["tokens_per_job_p90_by_route"] = route_tokens_by_route

egress = read("egress_status")
start = egress.find("{")
if start >= 0 and not tainted(egress):
    try:
        obj, _ = json.JSONDecoder().raw_decode(egress[start:])
    except json.JSONDecodeError:
        obj = None
    if isinstance(obj, dict):
        for key in ("egress_capture_conntrack_observed_unix_ms", "egress_capture_sni_summary_observed_unix_ms"):
            value = obj.get(key)
            if isinstance(value, int) and not isinstance(value, bool) and value >= 0:
                facts[key] = value

for key in ("trial_branch_tip", "inject_branch_tip", "github_trial_tip"):
    value = clean(read(key))
    # 分支 tip 只收 git sha。gh 的其他輸出（含 issue 內文）不得進 HostFacts。
    if value and re.fullmatch(r"[0-9a-f]{7,64}", value):
        facts[key] = value

signoffs = exit_dir / "signoffs.json"
if signoffs.is_file() and not signoffs.is_symlink():
    try:
        rows = json.loads(signoffs.read_text(encoding="utf-8"))
    except (OSError, json.JSONDecodeError):
        rows = None
    if isinstance(rows, list) and not tainted(json.dumps(rows, ensure_ascii=False)):
        facts["branch_protection_signoffs"] = rows

# §1.7 第 18 項：凍結草稿只在 host 讀，容器內讀不到。讀得到但不可用時送非物件標記，daemon 判 Invalid（fail-closed），不轉送內容。
draft_path = exit_dir / "freeze.json"
if draft_path.is_file() and not draft_path.is_symlink():
    try:
        draft = json.loads(draft_path.read_text(encoding="utf-8"))
    except (OSError, json.JSONDecodeError):
        draft = None
    if isinstance(draft, dict) and not tainted(json.dumps(draft, ensure_ascii=False)):
        facts["freeze_draft"] = draft
    else:
        facts["freeze_draft"] = "invalid"

# WP10-10：登記載體僅在 host 讀。只傳七個契約欄位；壞檔傳標記，preflight fail-closed。
# Full／NoCopilot 不讀登記檔；路由以凍結選定，不因檔案出現動態改變。
if isinstance(facts.get("freeze_draft"), dict) and any(m.get("harness") == "codex" for m in (facts["freeze_draft"].get("measurement_input") or {}).get("required_routes", [])):
    acceptance_path = exit_dir / "codex-acceptance.json"
    if acceptance_path.exists():
        try:
            if acceptance_path.is_symlink():
                raise ValueError("symlink")
            acceptance = json.loads(acceptance_path.read_text(encoding="utf-8"))
        except (OSError, ValueError):
            acceptance = None
        keys = ("rc_build_id", "f_cdx4", "uid_recheck", "f_egr9", "evidence_digest", "registered_by", "registered_at")
        if isinstance(acceptance, dict) and not tainted(json.dumps(acceptance, ensure_ascii=False)):
            facts["codex_acceptance"] = {key: acceptance[key] for key in keys if key in acceptance}
        else:
            facts["codex_acceptance"] = "invalid"

status = read("follow_up_probe_status")
if re.fullmatch(r"[1-5][0-9]{2}", status):
    facts["follow_up_probe_status"] = int(status)

flaky = read("flaky_prerequisite_merged")
if flaky in ("true", "false"):
    facts["flaky_prerequisite_merged"] = flaky == "true"

try:
    profile_shapes = json.loads(read("profile_key_shape_ok"))
except ValueError:
    profile_shapes = {}
if isinstance(profile_shapes, dict) and all(isinstance(k, str) and isinstance(v, bool) for k, v in profile_shapes.items()):
    facts["profile_key_shape_ok"] = profile_shapes

vertex_shape = read("vertex_key_shape_ok")
if vertex_shape in ("true", "false"):
    facts["vertex_key_shape_ok"] = vertex_shape == "true"

judgment = read("judgment")
if judgment in ("true", "false"):
    facts["judgment"] = judgment == "true"

for name in (
    "judgment_endpoint_strict",
    "judgment_uid_present",
    "judgment_proxy_uid_present",
    "judgment_proxy_running",
):
    value = read(name)
    if value in ("true", "false"):
        facts[name] = value == "true"

upstream_text = read("judgment_upstream_addrs")
try:
    upstreams = json.loads(upstream_text)
except (TypeError, json.JSONDecodeError):
    upstreams = None
if isinstance(upstreams, list) and all(isinstance(addr, str) for addr in upstreams):
    facts["judgment_upstream_addrs"] = upstreams

json.dump(facts, sys.stdout, ensure_ascii=False, separators=(",", ":"))
sys.stdout.write("\n")
PY
}

thala_ctl_m5_store_view() {
  local src="$1" dest="$2" remedy="$3"
  python3 - "$src" "$dest" "$remedy" <<'PY'
import json, pathlib, sys
src, dest, remedy = map(pathlib.Path, sys.argv[1:])
text = src.read_text(encoding="utf-8", errors="replace")
start = text.find("{")
if start < 0:
    raise SystemExit(1)
try:
    view, _ = json.JSONDecoder().raw_decode(text[start:])
except json.JSONDecodeError:
    raise SystemExit(1)
if not isinstance(view, dict) or not isinstance(view.get("checks"), list):
    raise SystemExit(1)

def scrub(value):
    if isinstance(value, str):
        for key in ("GH_TOKEN", "GITHUB_TOKEN", "GH_ENTERPRISE_TOKEN", "GOOGLE_APPLICATION_CREDENTIALS", "GOOGLE_CLOUD_API_KEY", "VERTEX_API_KEY"):
            secret = __import__("os").environ.get(key)
            if secret:
                value = value.replace(secret, "[REDACTED]")
        import re
        value = re.sub(r"sk-[A-Za-z0-9_\-]{4,}", "[REDACTED]", value)
        value = re.sub(r"ghp_[A-Za-z0-9]{4,}", "[REDACTED]", value)
        value = re.sub(r"github_pat_[A-Za-z0-9_]{4,}", "[REDACTED]", value)
        value = re.sub(r"AIza[A-Za-z0-9_\-]{35}", "[REDACTED]", value)
        value = re.sub(r"-----BEGIN [A-Z0-9 ]+-----", "[REDACTED]", value)
        return value
    if isinstance(value, list):
        return [scrub(item) for item in value]
    if isinstance(value, dict):
        return {key: scrub(item) for key, item in value.items()}
    return value

view = scrub(view)
dest.parent.mkdir(parents=True, exist_ok=True)
dest.write_text(json.dumps(view, ensure_ascii=False, indent=2) + "\n", encoding="utf-8")
remedies = {
    "rc_build_id": "thala-ctl build（不 prune 共用 build cache）",
    "schema_version": "不得啟動：schema_compat 須為 (6,6,6)",
    "credentials": "thala-ctl sync-creds --harness <name>",
    "copilot_state": "啟用 copilot，或凍結改 route_version=no_copilot 並附 owner 豁免簽註",
    "harness_discovery": "檢查 claude、pi、copilot 的 discovery 為 available",
    "quota_snapshot": "補足額度；不得放寬已安裝包絡",
    "disk": "handoff：D 槽須 ≥120 GiB；disk-guard 排程須設定 THALA_HOST_ROOT，且最近兩個排程間隔內有完成執行紀錄",
    "load": "負載只記，不操作",
    "flaky_prerequisite": "先合併 WP-F（D-44／D-46）",
    "issue_supply": "以唯讀 token 對齊 m5-cohort open issue 與 docs/m5-exit/issues.json（≥ min_cohort_items＋skip_cap，登記不得含 m5-control issue）",
    "clock_skew": "對齊 host 與容器時鐘（差須 ≤2 秒）",
    "egress_sampler": "確認容器內 egress 取樣器最近 60 秒有樣本",
    "trial_branch": "專用 m5-trial：把 trial／inject／GitHub m5-trial 三個 tip 對齊凍結的 base_commit（免簽註）；既有分支：除 tip 對齊外，另需 subject_ref 為該分支名的 BranchProtection 簽註",
    "host_egress_capture": "thala-ctl m5 egress-capture status（最近 60 秒須有 conntrack 與 SNI）",
    "tier_coverage": "補齊 tier 表與合格 reviewer",
    "credential_scope": "thala-ctl sync-creds 離線形狀檢查，並補 CredentialScope 簽註",
    "judgment_provider": "檢查 judgment provider 註冊與最近一次 answer",
    "follow_up_policy": "修正 freeze.json 的 follow-up 三欄，並確認唯讀 token 有 issues:read",
}
lines = []
failed = False
for item in view["checks"]:
    if not isinstance(item, list) or len(item) < 2:
        continue
    kind, outcome = item[0], item[1]
    if outcome == "fail":
        failed = True
        lines.append(f"補救 {kind}：{remedies.get(kind, '見 docs/m5-exit 證據')}")
ready = view.get("ready") is True and not failed
remedy.write_text("\n".join(lines) + ("\n" if lines else ""), encoding="utf-8")
print("ready" if ready else "fail")
PY
}

thala_ctl_m5_check_flaky() {
  # 不設固定歷史深度：只列出 merge commit，且只以「主旨」比對 WP-F 名稱（內文提及不算），
  # 逐一以 merge-base --is-ancestor 確認在 HEAD 祖先鏈上。host 與容器兩側規則一致。
  local merged="false" sha="" subject="" out="" managed_repo="/git/repo"

  while IFS=' ' read -r sha subject; do
    [[ -n "$sha" ]] || continue
    case "$subject" in
      *m5-flaky-carryover*WP-F* | *WP-F*m5-flaky-carryover*)
        if git merge-base --is-ancestor "$sha" HEAD 2>/dev/null; then
          merged="true"
          break
        fi
        ;;
    esac
  done < <(git log --all --merges --format='%H %s' 2>/dev/null || true)

  if [[ "$merged" != "true" ]]; then
    # 容器側以輸出內容（merged 字樣）判定，不依賴 docker exec 退出碼。
    out="$(docker exec --user thala-core "${THALA_CONTAINER:-thala-runtime}" sh -c '
      managed_repo="$1"
      git -C "$managed_repo" log --all --merges --format="%H %s" 2>/dev/null | while read -r sha subject; do
        case "$subject" in
          *m5-flaky-carryover*WP-F* | *WP-F*m5-flaky-carryover*)
            if git -C "$managed_repo" merge-base --is-ancestor "$sha" HEAD 2>/dev/null; then echo merged; break; fi
            ;;
        esac
      done
    ' sh "$managed_repo" 2>/dev/null || true)"
    if [[ "$(printf '%s' "$out" | tail -n 1)" == "merged" ]]; then
      merged="true"
    fi
  fi
  printf '%s' "$merged"
}

thala_ctl_m5_check_judgment() {
  local root="${THALA_HOST_ROOT:-}" key_path="" key_val=""
  # 1. JEV 金鑰檢查 (host creds/jev/key 或容器內路徑)
  if [[ -n "$root" && -f "$root/creds/jev/key" ]]; then
    key_path="$root/creds/jev/key"
  elif [[ -f "/etc/thala/creds/jev/key" ]]; then
    key_path="/etc/thala/creds/jev/key"
  fi

  if [[ -n "$key_path" ]]; then
    key_val="$(tr -d ' \t\r\n' < "$key_path" 2>/dev/null || true)"
    if ! [[ "$key_val" =~ ^[A-Za-z0-9._~+/=-]{16,512}$ ]]; then
      printf 'false'
      return 0
    fi
  else
    key_val="$(docker exec --user thala-core "${THALA_CONTAINER:-thala-runtime}" sh -c '
      for p in /run/thala/cred/jev/key /run/thala-cred-src/jev/key; do
        if [ -f "$p" ]; then
          tr -d " \t\r\n" < "$p"
          exit 0
        fi
      done
      exit 1
    ' 2>/dev/null || true)"
    if ! [[ "$key_val" =~ ^[A-Za-z0-9._~+/=-]{16,512}$ ]]; then
      printf 'false'
      return 0
    fi
  fi

  # 2. 第 3 項只檢查 daemon 設定；第 17 項的 DB answer／拒絕／繞過由 daemon 的 store facts 判定。
  local result=""
  result="$(docker exec -i --user thala-core "${THALA_CONTAINER:-thala-runtime}" python3 - 2>/dev/null <<'PY' || true
import json, os, sys

cfg_path = "/etc/thala/daemon.json" if os.path.exists("/etc/thala/daemon.json") else "/opt/thala/daemon.default.json"
if not os.path.isfile(cfg_path):
    print("fail")
    sys.exit(0)

try:
    with open(cfg_path, "r", encoding="utf-8") as f:
        cfg = json.load(f)
except Exception:
    print("fail")
    sys.exit(0)

providers = cfg.get("judgment_providers", [])
if not isinstance(providers, list) or len(providers) != 1:
    print("fail")
    sys.exit(0)

jev = providers[0]
if not isinstance(jev, dict):
    print("fail")
    sys.exit(0)

cap = jev.get("monthly_cost_cap_micros")
if cap == "unlimited":
    pass  # m5-owner-58：明示無上限（缺欄、0、其他字串仍拒絕）
elif not isinstance(cap, int) or isinstance(cap, bool) or cap <= 0:
    print("fail")
    sys.exit(0)

routes = cfg.get("shadow_routes", {})
if not isinstance(routes, dict):
    print("fail")
    sys.exit(0)

expected_points = (
    "agent_model_selection",
    "sizing_and_usage_forecast",
    "cost_control_option_evaluation",
    "model_capability_evidence",
)
if not all(routes.get(p) == "jev" for p in expected_points):
    print("fail")
    sys.exit(0)

print("ok")
PY
)"

  if [[ "$result" == "ok" ]]; then
    printf 'true'
  else
    printf 'false'
  fi
}

# §1.7 第 16 項（實作期修訂，WP4 review7）：只在 host 以 sync-creds 的離線形狀檢查判定 sync-creds 交付的 Vertex 憑證檔，
# 只印 true／false，找不到憑證檔不印。原值不進 shell 變數、暫存檔或 HostFacts，也不經 docker exec 讀容器內憑證
# （§2.2：Core 對 Vertex 憑證檔為「—」）；host 環境變數不是交付路徑，不代替憑證檔。
thala_ctl_m5_check_profiles() {
  local freeze="${THALA_M5_EVIDENCE_DIR:-docs/m5-exit}/freeze.json" config="${THALA_HOST_ROOT:-}/config/daemon.json"
  # 設定只含非 secret profile；僅對本輪使用的 profile 執行既有形狀檢查，回傳 booleans。
  local rows profile key endpoint value first=true
  rows="$(python3 -I - "$freeze" "$config" <<'PY_PROFILES'
import json, sys
try:
    freeze, config = [json.load(open(p, encoding="utf-8")) for p in sys.argv[1:]]
    required = freeze["measurement_input"]["required_routes"]
    profiles = config["api_profiles"]
    selected = {}
    for model in required:
        if model["harness"] != "pi": continue
        matches = [p for p in profiles if model["model"] in p["models"]]
        if len(matches) != 1: raise ValueError("profile")
        p = matches[0]
        if p["endpoint"] not in ("anthropic", "google_vertex"): raise ValueError("endpoint")
        if p["key_file"] != ("pi/key" if p["endpoint"] == "anthropic" else "pi/vertex-key"): raise ValueError("key")
        selected[p["profile"]] = p
    for name, p in selected.items():
        if not name or not all(c.isalnum() or c in "-_." for c in name): raise ValueError("name")
        print(name, p["key_file"], p["endpoint"], sep="\t")
except (OSError, ValueError, KeyError, TypeError):
    sys.exit(3)
PY_PROFILES
)" || { printf '{}'; return 0; }
  printf '{'
  while IFS=$'\t' read -r profile key endpoint; do
    [[ -n "$profile" ]] || continue
    value=false
    local kind=pi
    [[ "$endpoint" != google_vertex ]] || kind=pi-vertex
    if (thala_ctl_cred_shape_check "$kind" "${THALA_HOST_ROOT:-}/creds/$key") >/dev/null 2>&1; then value=true; fi
    $first || printf ','
    first=false
    printf '"%s":%s' "$profile" "$value"
  done <<< "$rows"
  printf '}'
}

# WP18 G7: collect only raw, non-secret JEV host facts. Provider URL validation mirrors
# strict_endpoint_check's complete allowlist; UID and listener checks run in the container.
thala_ctl_m5_collect_judgment_host_facts() {
  local work="$1" raw="" root="${THALA_HOST_ROOT:-}" egress_dir=""
  if [[ -n "$root" ]]; then
    egress_dir="$root/audit/egress"
  fi
  raw="$(docker exec --user 23014 "${THALA_CONTAINER:-thala-runtime}" python3 -c '
# WP18_JUDGMENT_HOST_FACTS
import json, os, pathlib, pwd

def judgment_proxy_running(proc_root, port, expected_uid):
    try:
        port_hex = f"{port:04X}"
        listeners = []
        # Read /proc/net/tcp and /proc/net/tcp6 through proc_root for fixture substitution.
        for table_name in ("tcp", "tcp6"):
            lines = (proc_root / "net" / table_name).read_text(encoding="ascii").splitlines()[1:]
            for line in lines:
                fields = line.split()
                if len(fields) < 10:
                    return False
                local = fields[1].rsplit(":", 1)
                if len(local) != 2 or local[1].upper() != port_hex or fields[3] != "0A":
                    continue
                listeners.append((table_name, local[0].upper(), int(fields[7]), fields[9]))

        # Exactly one IPv4 listener must own the configured port, and it must bind loopback.
        if len(listeners) != 1:
            return False
        table_name, local_address, socket_uid, inode = listeners[0]
        if (table_name != "tcp" or local_address != "0100007F"
                or socket_uid != expected_uid or not inode.isdigit()):
            return False

        def proc_status(pid_path):
            values = {}
            for line in (pid_path / "status").read_text(encoding="ascii").splitlines():
                key, separator, value = line.partition(":")
                if separator:
                    values[key] = value.strip()
            return values

        daemon_pids = set()
        matching_pids = set()
        socket_link = f"socket:[{inode}]"
        for pid_path in proc_root.glob("[0-9]*"):
            if not pid_path.name.isdigit():
                continue
            try:
                process_name = (pid_path / "comm").read_text(encoding="ascii").strip()
            except OSError:
                # A process may exit while /proc is enumerated; it is not a live match.
                continue

            if process_name == "thala-daemon":
                status = proc_status(pid_path)
                if set(map(int, status["Uid"].split())) == {0}:
                    daemon_pids.add(pid_path.name)
                continue

            if not process_name.startswith("thala-judgment"):
                continue
            status = proc_status(pid_path)
            if set(map(int, status["Uid"].split())) != {expected_uid}:
                continue
            executable = os.path.basename(os.readlink(pid_path / "exe")).removesuffix(" (deleted)")
            if executable != "thala-judgment-proxy" or status.get("State", "").startswith("Z"):
                continue
            owns_listener = False
            for fd_path in (pid_path / "fd").glob("*"):
                try:
                    owns_listener = os.readlink(fd_path) == socket_link
                except FileNotFoundError:
                    # A concurrent connection may close while descriptors are enumerated.
                    continue
                if owns_listener:
                    break
            if owns_listener:
                matching_pids.add((pid_path.name, int(status["PPid"])))

        if len(daemon_pids) != 1 or len(matching_pids) != 1:
            return False
        _pid, parent_pid = next(iter(matching_pids))
        return str(parent_pid) in daemon_pids
    except (OSError, ValueError, KeyError, IndexError):
        # Missing, malformed, or unreadable proc evidence is not evidence of a live proxy.
        return False

facts = {}
config = None
for path in ("/etc/thala/daemon.json", "/opt/thala/daemon.default.json"):
    try:
        if pathlib.Path(path).is_file():
            config = json.loads(pathlib.Path(path).read_text(encoding="utf-8"))
            break
    except Exception:
        config = None
        break

if isinstance(config, dict):
    providers = config.get("judgment_providers")
    jev = [p for p in providers if isinstance(p, dict)
           and p.get("provider_id") == "jev" and p.get("kind") == "jev"] \
          if isinstance(providers, list) else []
    if len(jev) == 1:
        endpoint = jev[0].get("endpoint_url")
        facts["judgment_endpoint_strict"] = (
            endpoint is None or endpoint in (
                "https://api.typesafe.ai/v1/systemone",
                "https://api.typesafe.ai:443/v1/systemone",
            )
        )
    port = config.get("judgment_proxy_port")
    if isinstance(port, int) and not isinstance(port, bool) and port == 39443:
        facts["judgment_proxy_running"] = judgment_proxy_running(
            pathlib.Path("/proc"), port, 23014)

for key, uid in (("judgment_uid_present", 23013),
                 ("judgment_proxy_uid_present", 23014)):
    try:
        pwd.getpwuid(uid)
        facts[key] = True
    except KeyError:
        facts[key] = False

print(json.dumps(facts, separators=(",", ":")))
' 2>/dev/null || true)"

  if [[ -n "$raw" ]]; then
    python3 - "$work/in" "$raw" <<'PY'
import json, pathlib, sys

out = pathlib.Path(sys.argv[1])
try:
    facts = json.loads(sys.argv[2])
except json.JSONDecodeError:
    raise SystemExit(0)
if not isinstance(facts, dict):
    raise SystemExit(0)
for key in (
    "judgment_endpoint_strict",
    "judgment_uid_present",
    "judgment_proxy_uid_present",
    "judgment_proxy_running",
):
    value = facts.get(key)
    if isinstance(value, bool):
        (out / key).write_text("true" if value else "false", encoding="ascii")
PY
  fi

  python3 - "$egress_dir" "$work/in/judgment_upstream_addrs" <<'PY'
import ipaddress, json, pathlib, sys, time

root_text = sys.argv[1]
output = pathlib.Path(sys.argv[2])
addresses = set()
cutoff_ms = int(time.time() * 1000) - 24 * 60 * 60 * 1000

def valid_address(value):
    if not isinstance(value, str):
        return False
    if value.startswith("["):
        host, sep, port = value[1:].partition("]:")
        if not sep:
            return False
    else:
        host, sep, port = value.rpartition(":")
        if not sep or ":" in host:
            return False
    try:
        ipaddress.ip_address(host)
        return port.isascii() and port.isdigit() and 0 < int(port) <= 65535
    except ValueError:
        return False

try:
    root = pathlib.Path(root_text) if root_text else None
    files = sorted(root.glob("*.jsonl")) if root and not root.is_symlink() else []
except OSError:
    files = []
for path in files:
    if path.is_symlink() or not path.is_file():
        continue
    try:
        with path.open(encoding="utf-8") as handle:
            for line in handle:
                try:
                    record = json.loads(line)
                except (TypeError, json.JSONDecodeError):
                    continue
                sni = record.get("sni") if isinstance(record, dict) else None
                observed = record.get("observed_unix_ms") if isinstance(record, dict) else None
                if (isinstance(sni, str) and sni.lower() == "api.typesafe.ai"
                        and isinstance(observed, int) and not isinstance(observed, bool)
                        and observed >= cutoff_ms):
                    addr = record.get("remote_addr")
                    if valid_address(addr):
                        addresses.add(addr)
    except (OSError, UnicodeError):
        continue
output.write_text(json.dumps(sorted(addresses), separators=(",", ":")), encoding="ascii")
PY
}

thala_ctl_m5_disk_guard_recent() {
  local root="${THALA_HOST_ROOT:-}"
  [[ -n "$root" ]] || return 1
  python3 - "$root/audit/disk-guard.json" "$root" <<'PY'
import json
import os
import pathlib
import re
import shlex
import subprocess
import sys
import time

marker_path = pathlib.Path(sys.argv[1])
expected_root = os.path.normpath(sys.argv[2])
entries = []
try:
    cron = subprocess.run(["crontab", "-l"], check=True, capture_output=True,
                          text=True, encoding="utf-8").stdout
except (OSError, subprocess.CalledProcessError, UnicodeError):
    raise SystemExit(1)
for raw in cron.splitlines():
    line = raw.strip()
    if not line or line.startswith("#"):
        continue
    try:
        fields = shlex.split(line)
    except ValueError:
        continue
    if len(fields) < 6 or "disk-guard" not in fields[5:]:
        continue
    command = fields[5:]
    roots = [part.split("=", 1)[1] for part in command
             if part.startswith("THALA_HOST_ROOT=")]
    has_root = (len(roots) == 1 and bool(roots[0])
                and os.path.normpath(roots[0]) == expected_root)
    entries.append((fields[:5], has_root))

def interval_minutes(schedule):
    minute, hour, day, month, weekday = schedule
    if day != "*" or month != "*" or weekday != "*":
        return None
    match = re.fullmatch(r"\*/([1-9][0-9]*)", minute)
    if match and hour == "*":
        value = int(match.group(1))
        return value if value < 60 else None
    if minute.isdigit():
        match = re.fullmatch(r"\*/([1-9][0-9]*)", hour)
        if match:
            value = int(match.group(1))
            return value * 60 if value < 24 else None
        if hour.isdigit():
            return 24 * 60
    return None

if not entries or not all(has_root for _, has_root in entries):
    raise SystemExit(1)
intervals = [interval_minutes(schedule) for schedule, _ in entries]
if any(value is None for value in intervals):
    raise SystemExit(1)
max_age = 2 * min(intervals) * 60
try:
    if marker_path.is_symlink() or not marker_path.is_file():
        raise SystemExit(1)
    record = json.loads(marker_path.read_text(encoding="utf-8"))
    recorded = record.get("recorded_unix") if isinstance(record, dict) else None
    status = record.get("exit_status") if isinstance(record, dict) else None
    if (isinstance(recorded, bool) or not isinstance(recorded, int)
            or isinstance(status, bool) or status not in (0, 3)):
        raise SystemExit(1)
except (OSError, UnicodeError, json.JSONDecodeError):
    raise SystemExit(1)
age = int(time.time()) - recorded
raise SystemExit(0 if 0 <= age <= max_age else 1)
PY
}

thala_ctl_m5_collect() {
  local work="$1" image="" value="" build_id="" path="" host_now="" ctr_now="" repo="" trial_branch="" inject_branch="" number="" line="" code=""
  local -a freeze_fields=()
  mkdir -p "$work/in" docs/m5-exit
  mapfile -t freeze_fields < <(python3 - docs/m5-exit/freeze.json 2>/dev/null <<'PY' || true
import json, pathlib, re, sys

path = pathlib.Path(sys.argv[1])
try:
    if path.is_symlink() or not path.is_file():
        raise SystemExit(0)
    data = json.loads(path.read_text(encoding="utf-8"))
except (OSError, json.JSONDecodeError):
    raise SystemExit(0)

if not isinstance(data, dict):
    raise SystemExit(0)
repo = data.get("source_repo")
trial_branch = data.get("trial_branch")
inject_branch = data.get("inject_branch")
if not isinstance(repo, str) or not re.fullmatch(r"[A-Za-z0-9_.-]+/[A-Za-z0-9_.-]+", repo):
    raise SystemExit(0)
for branch in (trial_branch, inject_branch):
    if not isinstance(branch, str) or not branch or any(ord(char) < 32 or ord(char) == 127 for char in branch):
        raise SystemExit(0)
print(repo)
print(trial_branch)
print(inject_branch)
PY
  )
  if (( ${#freeze_fields[@]} == 3 )); then
    repo="${freeze_fields[0]}"
    trial_branch="${freeze_fields[1]}"
    inject_branch="${freeze_fields[2]}"
  fi
  image="${THALA_IMAGE:-}"
  if [[ -z "$image" ]]; then
    image="$(thala_ctl_probe_image 2>/dev/null || true)"
  fi
  if [[ -n "$image" ]]; then
    value="$(thala_ctl_m5_capture_label "$image" org.opencontainers.image.revision)"
    if [[ "$value" =~ ^[0-9a-f]{40}$ ]]; then
      printf '%s' "$value" > "$work/in/source_tree"
      build_id="$(thala_ctl_m5_build_id "$value" || true)"
      if [[ "$build_id" =~ ^[0-9a-f]{64}$ ]]; then
        printf '%s' "$build_id" > "$work/in/build_id"
      fi
    fi
  fi
  if value="$(thala_ctl_m5_min_disk)"; then
    printf '%s' "$value" > "$work/in/disk_available_bytes"
  fi
  # 不輸出／保存 crontab 內容；排程必須帶 root，且執行紀錄須在兩個間隔內。
  if thala_ctl_m5_disk_guard_recent; then
    printf true > "$work/in/disk_guard_scheduled"
  else
    printf false > "$work/in/disk_guard_scheduled"
  fi
  if [[ -r /proc/loadavg ]]; then
    IFS= read -r value < /proc/loadavg || true
    printf '%s' "$value" > "$work/in/loadavg"
  fi
  thala_ctl_m5_deadline thala_ctl_m5_container_count > "$work/in/other_long_running_containers" || true
  host_now="$(date +%s 2>/dev/null || true)"
  ctr_now="$(docker exec --user thala-core "${THALA_CONTAINER:-thala-runtime}" date +%s 2>/dev/null || true)"
  if [[ "$host_now" =~ ^[0-9]+$ && "$ctr_now" =~ ^[0-9]+$ ]]; then
    python3 -c 'import sys; print(abs(int(sys.argv[1]) - int(sys.argv[2])))' "$host_now" "$ctr_now" > "$work/in/clock_skew_secs"
  fi
  if [[ -n "$repo" ]]; then
    gh issue list --repo "$repo" --label m5-cohort --state open --limit 100 --json number > "$work/in/gh_issues" 2>/dev/null || true
    # 對照臂（m5-owner-43）含已關閉者；只取編號。
    gh issue list --repo "$repo" --label m5-control --state all --limit 100 --json number > "$work/in/gh_control_issues" 2>/dev/null || true
  fi
  number="$(python3 -c '
import json, sys
path = sys.argv[1]
try:
    rows = json.load(open(path, encoding="utf-8"))
except Exception:
    raise SystemExit(0)
if not isinstance(rows, list):
    raise SystemExit(0)
for row in rows:
    issue = row.get("issue") if isinstance(row, dict) else None
    number = issue.get("issue") if isinstance(issue, dict) else None
    if isinstance(number, str) and number.isdigit() and int(number) > 0:
        print(int(number))
        break
' docs/m5-exit/issues.json 2>/dev/null || true)"
  if [[ -n "$repo" && "$number" =~ ^[0-9]+$ ]]; then
    # 只留狀態列。issue 內文不落檔。
    line="$(gh api -i "repos/${repo}/issues/${number}" 2>/dev/null | awk 'NR==1 { print; exit }' || true)"
    code="$(printf '%s\n' "$line" | awk '{ print $2 }')"
    if [[ "$code" =~ ^[0-9]{3}$ ]]; then
      printf '%s' "$code" > "$work/in/follow_up_probe_status"
    fi
  fi
  # 受管 repo 在容器內為 /git/repo（Dockerfile 的 /git 只是其父目錄）。
  local managed_repo="/git/repo"
  if [[ -n "$trial_branch" ]]; then
    value="$(docker exec --user thala-core "${THALA_CONTAINER:-thala-runtime}" git -C "$managed_repo" rev-parse "$trial_branch" 2>/dev/null || true)"
    printf '%s' "$value" > "$work/in/trial_branch_tip"
  fi
  if [[ -n "$inject_branch" ]]; then
    value="$(docker exec --user thala-core "${THALA_CONTAINER:-thala-runtime}" git -C "$managed_repo" rev-parse "$inject_branch" 2>/dev/null || true)"
    printf '%s' "$value" > "$work/in/inject_branch_tip"
  fi
  if [[ -n "$repo" && -n "$trial_branch" ]]; then
    value="$(gh api "repos/${repo}/commits/${trial_branch}" --jq .sha 2>/dev/null || true)"
    printf '%s' "$value" > "$work/in/github_trial_tip"
  fi
  thala_ctl_egress_capture status > "$work/in/egress_status" 2>/dev/null || true
  thala_ctl_m5_check_flaky > "$work/in/flaky_prerequisite_merged" || true
  thala_ctl_m5_check_judgment > "$work/in/judgment" || true
  thala_ctl_m5_collect_judgment_host_facts "$work"
  thala_ctl_m5_check_profiles > "$work/in/profile_key_shape_ok" || true
}

thala_ctl_m5_preflight() {
  local work="" cleanup="" facts="" view_raw="" ready="" ts="" dest="" bind_copy="" status=0
  work="$(thala_ctl_m5_work_dir)"
  # ready 會 return；EXIT 發生時 local work 已失效，故設定時即固定並引用路徑。
  printf -v cleanup 'rm -rf -- %q' "$work"
  trap "$cleanup" EXIT
  thala_ctl_m5_collect "$work"
  facts="$(thala_ctl_m5_write_facts "$work")"
  thala_ctl_m5_exec_stdin "$facts" trial preflight --format json || status=$?
  view_raw="$work/view.txt"
  printf '%s\n' "$THALA_M5_EXEC_OUT" | thala_ctl_m5_redact > "$view_raw"
  ts="$(date -u +%Y%m%dT%H%M%SZ)"
  dest="docs/m5-exit/preflight-${ts}.json"
  if ! ready="$(thala_ctl_m5_store_view "$view_raw" "$dest" "$work/remedy.txt")"; then
    printf 'FAILED preflight 沒有可解析的 ReadinessView\n'
    exit 4
  fi
  chmod 0644 "$dest"
  # §5.2、J14（實作期修訂，WP4 review7 #4）：同一份證據另寫進 config bind（容器內 /etc/thala/m5-exit/），
  # FAIL 也照寫；freeze install 與 ops hook 都取該目錄檔名最大的 preflight-*.json。正本仍在 docs/m5-exit/。
  if [[ -n "${THALA_HOST_ROOT:-}" ]]; then
    bind_copy="${THALA_HOST_ROOT}/config/m5-exit/preflight-${ts}.json"
    if ! { mkdir -p "${THALA_HOST_ROOT}/config/m5-exit" && cp -- "$dest" "$bind_copy" && chmod 0644 "$bind_copy"; }; then
      printf 'FAILED preflight 證據無法寫進 config/m5-exit\n'
      exit 4
    fi
  fi
  if [[ "$ready" == "ready" && "$status" -eq 0 ]]; then
    printf 'OK preflight %s\n' "$dest"
    return 0
  fi
  printf 'REFUSED preflight 有 FAIL 項\n'
  if [[ -s "$work/remedy.txt" ]]; then
    cat "$work/remedy.txt"
  fi
  printf '證據 %s\n' "$dest"
  if [[ "$status" -eq 2 ]]; then
    exit 2
  fi
  if [[ "$status" -eq 4 ]]; then
    exit 4
  fi
  exit 3
}

# disk-guard 低於門檻時開 HostDiskLow，但會吞掉 drain 失敗。這裡讀回閘門，沒開就不繼續巡檢。
thala_ctl_m5_host_disk_gate_open() {
  local status_out="" status=0
  status_out="$(thala_ctl_exec_raw drain status --json)" || status=$?
  if (( status != 0 )); then
    return 1
  fi
  printf '%s' "$status_out" | python3 -c '
import json, sys
raw = sys.stdin.read()
start = raw.find("{")
if start < 0:
    raise SystemExit(1)
try:
    data = json.loads(raw[start:])
except json.JSONDecodeError:
    raise SystemExit(1)
gates = data.get("gates")
if not isinstance(gates, list):
    raise SystemExit(1)
raise SystemExit(0 if any(
    isinstance(gate, dict)
    and gate.get("reason") == "host_disk_low"
    and gate.get("closed_seq") is None
    for gate in gates
) else 1)
'
}

# Bound every external operation. Fixture/helper functions reach the child bash as
# `declare -f` source in a temp file, not `export -f`: bash's env-function import fails on
# heredoc bodies (thala_ctl_cred_shape_check) and prints import errors in front of the output.
# bash 5.2 also mis-prints `cmd <<EOF || x` heredocs in `declare -f` (here-strings `<<<` are
# fine), so heredoc-bearing functions are not serialised; the child re-sources the file that
# defines them (extdebug gives the file) first, then the serialised functions override it,
# so test fixtures that redefine functions still win.
thala_ctl_m5_deadline() {
  # 只信任 watch_sample 自己的區域陣列，環境變數不能提供陣列的第二項。
  if [[ "${FUNCNAME[1]:-}" == thala_ctl_m5_watch_sample ||
        ( "${FUNCNAME[1]:-}" == thala_ctl_m5_watch_low_disk && "${FUNCNAME[2]:-}" == thala_ctl_m5_watch_sample ) ]]; then
    thala_ctl_m5_timed "${thala_m5_sample_defs[1]:-}" "$@"
  else
    thala_ctl_m5_timed "" "$@"
  fi
}

thala_ctl_m5_deadline_defs() {
  local name src dir="$1" defs="$1/defs"
  declare -f | awk -v hd="$dir/hd" '
    function flush() {
      if (blk != "" && blk !~ /(^|[^<])<<-?[ ]*[\047"\\A-Za-z_]/) printf "%s", blk
      else if (blk != "") print name >> hd
      blk = ""
    }
    /^[^ \t{}][^ ]* \(\) $/ { flush(); name = $1 }
    { blk = blk $0 "\n" }
    END { flush() }' > "$dir/body" || return 1
  : > "$defs" || return 1
  if [[ -s "$dir/hd" ]]; then
    # 共用一次 extdebug，以 NUL 分隔各筆來源。read 只去掉 declare 行尾的換行，保留路徑中的空白和換行。
    {
      shopt -s extdebug
      while read -r name; do
        declare -F "$name"
        printf '\0'
      done < "$dir/hd"
    } | while IFS=$'\n' read -r -d '' src; do
      src="${src#* [0-9]* }"
      # Only library files (*.sh): the thala-ctl entry script would run main when sourced.
      [[ "$src" == *.sh && -f "$src" ]] && printf 'source %q\n' "$src"
    done | sort -u > "$defs"
    [[ "${PIPESTATUS[2]}" -eq 0 ]] || return 1
  fi
  cat "$dir/body" >> "$defs" || return 1
}

# 不帶參數時只準備這輪 watch 的函式定義。帶參數時第一項為已準備的定義，
# 空字串表示單次執行，當場收集。限時與私人目錄仍以個別指令為單位。
thala_ctl_m5_timed() (
  local dir defs name
  # Private 0700 directory: every temp file lives inside it, so no predictable sibling name in a
  # shared TMPDIR can be pre-created (symlink / planted body) by another local user.
  dir="$(mktemp -d "${TMPDIR:-/tmp}/thala-m5-deadline.XXXXXX")" || return 1
  [[ -n "$dir" && -d "$dir" ]] || return 1
  trap 'rm -rf -- "$dir"' EXIT
  chmod 700 -- "$dir" || return 1
  defs="$dir/defs"
  if [[ -n "${1:-}" ]]; then
    printf '%s\n' "$1" > "$defs" || return 1
  else
    thala_ctl_m5_deadline_defs "$dir" || return 1
    if (($# == 0)); then
      cat "$defs"
      return
    fi
  fi
  shift
  for name in ${!THALA_@}; do export "$name"; done
  timeout --kill-after=1s "${THALA_M5_DEADLINE_SECS:-10}s" bash -c '
    source "$1" || exit 1; shift
    rc=0; "$@" || rc=$?
    [[ -z "${THALA_M5_EXEC_OUT:-}" ]] || printf "%s\n" "$THALA_M5_EXEC_OUT"
    exit "$rc"
  ' _ "$defs" "$@"
)

# 必須 exit。watch 若只 return，外層會繼續睡下一輪，派工不會停。
thala_ctl_m5_watch_low_disk() {
  local guard_status=0
  if ! thala_ctl_m5_deadline thala_ctl_container_running; then
    printf 'FAILED 無法開啟 HostDiskLow：容器未運行\n' >&2
    printf 'WARN disk handoff\n' >&2
    return 4
  fi
  # 子 shell 接住 disk-guard 的 exit。直接呼叫會連同 watch 一起結束，來不及核對閘門。
  ( thala_ctl_m5_deadline thala_ctl_disk_guard_check >/dev/null 2>&1 ) || guard_status=$?
  if (( guard_status != 0 && guard_status != 3 )); then
    printf 'FAILED disk-guard 失敗（退出碼 %s）\n' "$guard_status" >&2
    printf 'WARN disk handoff\n' >&2
    return 4
  fi
  if ! thala_ctl_m5_deadline thala_ctl_m5_host_disk_gate_open; then
    if ! thala_ctl_m5_deadline thala_ctl_exec_raw drain --reason host-disk >/dev/null; then
      printf 'FAILED 無法開啟 HostDiskLow\n' >&2
      printf 'WARN disk handoff\n' >&2
      return 4
    fi
    if ! thala_ctl_m5_deadline thala_ctl_m5_host_disk_gate_open; then
      printf 'FAILED HostDiskLow 未開啟，派工未阻擋\n' >&2
      printf 'WARN disk handoff\n' >&2
      return 4
    fi
  fi
  printf 'REFUSED host 磁碟低於門檻\n' >&2
  printf 'WARN disk handoff\n' >&2
  return 0
}

thala_ctl_m5_watch_sample() {
  local work="" line="" disk="" load="" warn="" control_samples=""
  work="$(thala_ctl_m5_work_dir)"
  mkdir -p "$work" docs/m5-exit
  # 對照臂留在 host 的 m5-evidence checkout；每輪重讀，只經 stdin 交給容器。
  if ! control_samples="$(python3 - docs/m5-exit/control-group <<'PY'
import json, pathlib, sys
try:
    paths = sorted(pathlib.Path(sys.argv[1]).iterdir())
    samples = [json.loads(path.read_text(encoding="utf-8")) for path in paths
               if path.suffix == ".json" and not path.is_dir()]
except (OSError, ValueError):
    raise SystemExit(1)
print(json.dumps(samples, ensure_ascii=False, separators=(",", ":")))
PY
)"; then
    # 缺目錄或壞樣本不得當作空回報刷新期限；交由 envelope 的驗證失敗路徑關閘。
    control_samples="null"
  fi
  # 每輪收集一次呼叫端的函式。僅重用定義文字，避免子行程共用可寫的檔案。
  # 準備失敗時，逐一依原方式建立。以陣列傳入，定義不匯出到子行程的環境。
  local -a thala_m5_sample_defs=()
  thala_m5_sample_defs[1]="$(thala_ctl_m5_timed)" || thala_m5_sample_defs[1]=""
  thala_ctl_m5_deadline thala_ctl_m5_exec_stdin "$control_samples" trial envelope status --control-group-stdin > "$work/envelope" 2>&1 || printf 'WARN envelope 回報失敗或逾時\n' >&2
  thala_ctl_m5_deadline thala_ctl_exec status --runtime > "$work/runtime" 2>&1 || printf 'WARN runtime status 失敗或逾時\n' >&2
  thala_ctl_m5_deadline thala_ctl_exec trial throttle status > "$work/throttle" 2>&1 || printf 'WARN throttle status 失敗或逾時\n' >&2
  thala_ctl_m5_deadline thala_ctl_exec trial judgment-status > "$work/jev" 2>&1 || printf 'WARN JEV 運行期檢查失敗或缺少當期 answer\n' >&2
  if disk="$(thala_ctl_m5_deadline thala_ctl_m5_min_disk)"; then
    printf '%s\n' "$disk" > "$work/disk"
  else
    printf 'WARN disk 取樣失敗或逾時\n' >&2
  fi
  if [[ -r /proc/loadavg ]]; then
    IFS= read -r load < /proc/loadavg || true
    printf '%s\n' "$load" > "$work/loadavg"
  fi
  thala_ctl_m5_deadline docker system df > "$work/df" 2>/dev/null || printf 'WARN docker df 失敗或逾時\n' >&2
  thala_ctl_m5_deadline thala_ctl_m5_container_count > "$work/containers" || true
  line="$(python3 - "$work" <<'PY'
import json, os, pathlib, re, sys
work = pathlib.Path(sys.argv[1])

def read(name):
    path = work / name
    if not path.is_file():
        return ""
    return path.read_text(encoding="utf-8", errors="replace").strip()

def scrub(text):
    for key in ("GH_TOKEN", "GITHUB_TOKEN", "GH_ENTERPRISE_TOKEN", "GOOGLE_APPLICATION_CREDENTIALS"):
        value = os.environ.get(key)
        if value:
            text = text.replace(value, "[REDACTED]")
    text = re.sub(r"sk-[A-Za-z0-9_\-]{4,}", "[REDACTED]", text)
    text = re.sub(r"ghp_[A-Za-z0-9]{4,}", "[REDACTED]", text)
    text = re.sub(r"github_pat_[A-Za-z0-9_]{4,}", "[REDACTED]", text)
    text = re.sub(r"-----BEGIN [A-Z0-9 ]+-----", "[REDACTED]", text)
    return text[:4000]

disk = read("disk")
row = {
    "envelope": scrub(read("envelope")),
    "runtime": scrub(read("runtime")),
    "throttle": scrub(read("throttle")),
    "jev": scrub(read("jev")),
    "loadavg": scrub(read("loadavg")),
    "docker_system_df": scrub(read("df")),
}
if re.fullmatch(r"[0-9]+", disk):
    row["disk_free_bytes"] = int(disk)
count = read("containers")
if re.fullmatch(r"[0-9]+", count):
    row["other_long_running_containers"] = int(count)
gib120 = 120 * 1024 * 1024 * 1024
gib100 = 100 * 1024 * 1024 * 1024
if "disk_free_bytes" in row and row["disk_free_bytes"] < gib100:
    row["disk_warn"] = "handoff"
elif "disk_free_bytes" in row and row["disk_free_bytes"] < gib120:
    row["disk_warn"] = "disk"
print(row.get("disk_warn", ""))
print(json.dumps(row, ensure_ascii=False, separators=(",", ":")))
PY
)"
  # 首行是固定的磁碟警示代碼，其餘為單行 JSON。只寫入原本的 JSON。
  warn="${line%%$'\n'*}"
  line="${line#*$'\n'}"
  printf '%s\n' "$line" >> docs/m5-exit/watch.jsonl
  chmod 0644 docs/m5-exit/watch.jsonl
  if [[ -n "${THALA_HOST_ROOT:-}" ]]; then
    mkdir -p "${THALA_HOST_ROOT}/audit"
    printf '%s\n' "$line" >> "${THALA_HOST_ROOT}/audit/watch.jsonl"
    chmod 0600 "${THALA_HOST_ROOT}/audit/watch.jsonl"
  fi
  rm -rf "$work"
  if [[ "$warn" == "handoff" ]]; then
    thala_ctl_m5_watch_low_disk
  elif [[ "$warn" == "disk" ]]; then
    printf 'WARN disk\n'
  fi
}

thala_ctl_m5_watch() {
  local worker="" sleeper="" interval=30 watch_pid="$BASHPID"
  trap '[[ -z "$sleeper" ]] || kill "$sleeper" 2>/dev/null || true; [[ -z "$worker" ]] || kill "$worker" 2>/dev/null || true; exit 4' USR1
  trap '[[ -z "$sleeper" ]] || kill "$sleeper" 2>/dev/null || true; [[ -z "$worker" ]] || kill "$worker" 2>/dev/null || true; exit 0' INT TERM
  while true; do
    # Heartbeat is independent of slow diagnostic commands.
    if [[ -n "${THALA_HOST_ROOT:-}" ]]; then
      mkdir -p "$THALA_HOST_ROOT/audit"
      date -u +%s > "$THALA_HOST_ROOT/audit/watch-heartbeat"
    fi
    if [[ -z "$worker" ]] || ! kill -0 "$worker" 2>/dev/null; then
      [[ -z "$worker" ]] || wait "$worker" || printf 'WARN watch sample 失敗\n' >&2
      (thala_ctl_m5_watch_sample || { printf 'FAILED watch sample；派工閘門無法確認\n' >&2; kill -USR1 "$watch_pid"; }) & worker=$!
    fi
    sleep "$interval" & sleeper=$!
    wait "$sleeper" || true
    sleeper=""
  done
}

thala_ctl_m5() {
  local sub="${1:-}"
  shift || true
  case "$sub" in
    help|-h|--help)
      printf 'OK m5 preflight|watch|pair-run|egress-capture\n'
      ;;
    preflight)
      if (($# > 0)); then
        thala_ctl_usage "preflight 不接受參數"
      fi
      thala_ctl_m5_preflight
      ;;
    watch)
      if (($# > 0)); then
        thala_ctl_usage "watch 不接受參數"
      fi
      thala_ctl_m5_watch
      ;;
    finalize)
      python3 -I "$(dirname "${BASH_SOURCE[0]}")/m5-finalize.py" "$@"
      ;;
    rc-subset)
      local release="${THALA_M5_RC_RELEASE:-}" test="${THALA_M5_RC_TEST:-}"
      local runtime="${THALA_M5_RUNTIME_IMAGE:-}" prod="${THALA_M5_PROD_IMAGE:-}" flavor
      local release_id test_id rc_tree rc_build running_image
      if [[ -n "$runtime" ]]; then
        # Pin the actual runtime independently of the CI harness images. The
        # driver's _rc_pin_images checks all flavors and their common build.
        runtime=$(docker image inspect --format '{{.Id}}' "$runtime") || return 4
        running_image=$(docker inspect --format '{{.Image}}' "${THALA_CONTAINER:-thala-runtime}") || return 4
        [[ "$running_image" == "$runtime" ]] || thala_ctl_refused "runtime image 與現役容器不符"
        flavor=$(thala_ctl_m5_capture_label "$runtime" thala.flavor) || return 4
        case "$flavor" in
          prod) prod="$runtime" ;;
          # ci-release runtime：只替換 release；保留呼叫端提供的 THALA_M5_PROD_IMAGE，
          # 交由 driver 核對 prod flavor 與 source tree（F-EGR8 需要三個非空 image）。
          ci-release) release="$runtime" ;;
          *) thala_ctl_refused "runtime image 必須為 prod 或 ci-release" ;;
        esac
      fi
      [[ -n "$release" && -n "$test" ]] || thala_ctl_refused "需要 rc-subset release/test/build"
      release_id=$(docker image inspect --format '{{.Id}}' "$release") || return 4
      test_id=$(docker image inspect --format '{{.Id}}' "$test") || return 4
      rc_tree=$(thala_ctl_m5_capture_label "$release_id" org.opencontainers.image.revision)
      rc_build=$(thala_ctl_m5_build_id "$rc_tree") || return 4
      [[ -z "${THALA_M5_RC_BUILD:-}" || "$THALA_M5_RC_BUILD" == "$rc_build" ]] || thala_ctl_refused "rc-subset build 與 image 不符"
      THALA_M5_PROD_IMAGE="$prod" THALA_M5_EXIT_DIR="$THALA_M5_EVIDENCE_DIR" python3 -I "${THALA_M5_FAULT_DRIVER:?}" rc-subset --release "$release_id" --test "$test_id" --release-id "$release_id" --test-id "$test_id" --build "$rc_build"
      ;;
    pair-run)
      thala_ctl_m5_pair_run "$@"
      ;;
    egress-capture)
      thala_ctl_egress_capture "$@"
      ;;
    "")
      thala_ctl_usage "m5 需要子命令"
      ;;
    *)
      thala_ctl_usage "m5 子命令未知"
      ;;
  esac
}
