#!/usr/bin/env bash
# 把受管分支經 GitHub PR 送進上游。在主機上以目前帳號的 git 與 gh 登入執行，不經過 daemon。
thala_ctl_direct_deliver() {
  local repo="" title="" body="" branch="" from="" ref="" arg
  local -a rest=()
  while (($# > 0)); do
    arg="$1"; shift
    case "$arg" in
      --help|-h)
        thala_ctl_ok "deliver --repo ID --branch NAME --title TEXT --body FILE [--from DIR --ref BRANCH] [--merge] [--timeout SECS] [--preflight-timeout SECS]：併入上游、preflight、push、PR、等 CI 與審查。預設停在可以合併，中斷後重跑會接續"
        return ;;
      --merge) rest+=("$arg") ;;
      --repo|--title|--body|--branch|--from|--ref|--timeout|--preflight-timeout)
        [[ -n "${1:-}" ]] || thala_ctl_usage "deliver $arg 需要值"
        case "$arg" in
          --repo) repo="$1" ;; --title) title="$1" ;; --body) body="$1" ;; --branch) branch="$1" ;;
          --from) from="$1" ;; --ref) ref="$1" ;; --timeout|--preflight-timeout) rest+=("$arg" "$1") ;;
        esac
        shift ;;
      *) thala_ctl_usage "deliver 未知參數 $arg" ;;
    esac
  done
  [[ -n "$repo" && -n "$title" && -n "$body" && -n "$branch" ]] || thala_ctl_usage "deliver 需要 --repo、--branch、--title 與 --body"
  if [[ -z "$from" || -z "$ref" ]]; then
    local managed
    managed="$(python3 -I - "$THALA_DIRECT_CONFIG" "$repo" <<'PY'
import json, sys
config = json.load(open(sys.argv[1], encoding="utf-8"))
for row in config.get("repos") or [config]:
    if row.get("repo_id") == sys.argv[2]:
        print(row["repo_dir"]); print(row.get("target_branch") or "")
        break
else:
    raise SystemExit(1)
PY
)" || thala_ctl_refused "沒有登記 repo $repo，或設定缺少 checkout 路徑。請用 --from 與 --ref 指定來源"
    from="${from:-${managed%%$'\n'*}}"
    [[ -n "$ref" || "$managed" != *$'\n'* ]] || ref="${managed#*$'\n'}"
    [[ -n "$ref" ]] || thala_ctl_usage "這個 repo 沒有固定的受管分支，請用 --ref 指定"
  fi
  local instance="${THALA_DIRECT_UNIT#thala-}" state claims status=0
  state="${XDG_CACHE_HOME:-$HOME/.cache}/thala/${instance%.service}/deliver"
  (umask 077; mkdir -p -- "$state") || thala_ctl_failed "無法建立 $state"
  claims="$(mktemp -- "$state/claims.XXXXXX")" || thala_ctl_failed "無法建立暫存檔"
  # 只用來在 PR 內文列出 claim，查不到時照常交付。
  (thala_ctl_exec_raw status --json) >"$claims" 2>/dev/null || : >"$claims"
  [[ ! -s "$claims" ]] || rest+=(--claims "$claims")
  (trap 'rm -f -- "$claims"' EXIT; umask 022; python3 -I "$THALA_CTL_DIR/../direct/deliver.py" --config "$(dirname -- "$THALA_DIRECT_CONFIG")/deliver.json" \
    --state "$state" --repo "$repo" --source "$from" --ref "$ref" --branch "$branch" --title "$title" --body "$body" "${rest[@]}") || status=$?
  return "$status"
}
