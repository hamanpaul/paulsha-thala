# M5 試跑 target 推進骨架（規格 §4.14：thala-ctl advance-target --repo R --branch B --commit C [--introduce-break]）。
# 實作（CAS 與只接受 inject_branch）由 WP17（m5-fault-gate）交付。
# 主流程先讀容器內 active 凍結，--branch 不等於凍結的 inject_branch 即拒絕（fail-closed）；
# CAS 本體可單獨 source 呼叫。
if ! declare -F thala_ctl_usage >/dev/null 2>&1; then
  thala_ctl_usage() {
    printf 'FAILED %s\n' "$*" >&2
    exit 2
  }
fi

thala_ctl_advance_target_usage() {
  printf 'FAILED advance-target --repo R --branch B --commit C [--introduce-break]\n'
  return 2
}

thala_ctl_advance_target_help() {
  printf 'OK advance-target --repo R --branch B --commit C [--introduce-break]\n'
  return 0
}

# 經 docker exec 讀容器內 `thala trial freeze status`（空白或換行分隔的 key=value），成功時
# stdout 印出凍結的 inject_branch。命令失敗、無 active 凍結、欄位缺漏或重複不一致、
# inject_branch 等於 trial_branch 一律回 1（fail-closed）。
thala_ctl_advance_target_inject_branch() {
  local container="${THALA_CONTAINER:-thala-runtime}"
  local output line word value
  local inject="" trial="" active="" conflict=0
  local -a words=()

  if ! output="$(docker exec --user thala-core "$container" sh -c '
    if [ -f /etc/thala/daemon.json ]; then
      THALA_CONFIG=/etc/thala/daemon.json
    else
      THALA_CONFIG=/opt/thala/daemon.default.json
    fi
    export THALA_CONFIG
    exec thala trial freeze status
  ' 2>/dev/null)"; then
    return 1
  fi

  while IFS= read -r line; do
    read -r -a words <<<"${line//$'\r'/}"
    for word in "${words[@]}"; do
      value="${word#*=}"
      case "$word" in
        inject_branch=*)
          [[ -z "$inject" || "$inject" == "$value" ]] || conflict=1
          inject="$value"
          ;;
        trial_branch=*)
          [[ -z "$trial" || "$trial" == "$value" ]] || conflict=1
          trial="$value"
          ;;
        active=*)
          [[ -z "$active" || "$active" == "$value" ]] || conflict=1
          active="$value"
          ;;
      esac
    done
  done <<<"$output"

  (( conflict == 0 )) || return 1
  [[ -z "$active" || "$active" == 1 || "$active" == true ]] || return 1
  [[ -n "$inject" && -n "$trial" && "$inject" != "$trial" ]] || return 1
  printf '%s\n' "$inject"
}

thala_ctl_advance_target_validate_branch() {
  local branch="$1"
  [[ -n "$branch" ]] || return 1
  [[ "$branch" != refs/* ]] || return 1
  [[ "$branch" != *..* ]] || return 1
  git check-ref-format --branch "$branch" >/dev/null 2>&1
}

thala_ctl_advance_target_validate_commit() {
  local commit="$1"
  [[ "$commit" =~ ^[0-9A-Fa-f]{40}$ ]] || [[ "$commit" =~ ^[0-9A-Fa-f]{64}$ ]]
}

thala_ctl_advance_target_parse_args() {
  THALA_CTL_ADVANCE_TARGET_REPO=""
  THALA_CTL_ADVANCE_TARGET_BRANCH=""
  THALA_CTL_ADVANCE_TARGET_COMMIT=""
  THALA_CTL_ADVANCE_TARGET_INTRODUCE_BREAK=0

  local arg value name
  while (($# > 0)); do
    arg="$1"
    shift || true
    case "$arg" in
      --repo)
        [[ $# -gt 0 ]] || thala_ctl_usage "advance-target --repo 需要值"
        value="${1:-}"
        [[ -n "$value" ]] || thala_ctl_usage "advance-target --repo 不能為空"
        [[ -z "${THALA_CTL_ADVANCE_TARGET_REPO}" ]] || thala_ctl_usage "advance-target 重複 --repo"
        THALA_CTL_ADVANCE_TARGET_REPO="$value"
        shift || true
        ;;
      --branch)
        [[ $# -gt 0 ]] || thala_ctl_usage "advance-target --branch 需要值"
        value="${1:-}"
        [[ -n "$value" ]] || thala_ctl_usage "advance-target --branch 不能為空"
        [[ -z "${THALA_CTL_ADVANCE_TARGET_BRANCH}" ]] || thala_ctl_usage "advance-target 重複 --branch"
        THALA_CTL_ADVANCE_TARGET_BRANCH="$value"
        shift || true
        ;;
      --commit)
        [[ $# -gt 0 ]] || thala_ctl_usage "advance-target --commit 需要值"
        value="${1:-}"
        [[ -n "$value" ]] || thala_ctl_usage "advance-target --commit 不能為空"
        [[ -z "${THALA_CTL_ADVANCE_TARGET_COMMIT}" ]] || thala_ctl_usage "advance-target 重複 --commit"
        THALA_CTL_ADVANCE_TARGET_COMMIT="$value"
        shift || true
        ;;
      --introduce-break)
        (( THALA_CTL_ADVANCE_TARGET_INTRODUCE_BREAK == 0 )) || thala_ctl_usage "advance-target 重複 --introduce-break"
        THALA_CTL_ADVANCE_TARGET_INTRODUCE_BREAK=1
        ;;
      --repo=*|--branch=*|--commit=*)
        name="${arg%%=*}"
        value="${arg#*=}"
        [[ -n "$value" ]] || thala_ctl_usage "advance-target ${name} 不能為空"
        case "$name" in
          --repo)
            [[ -z "${THALA_CTL_ADVANCE_TARGET_REPO}" ]] || thala_ctl_usage "advance-target 重複 --repo"
            THALA_CTL_ADVANCE_TARGET_REPO="$value"
            ;;
          --branch)
            [[ -z "${THALA_CTL_ADVANCE_TARGET_BRANCH}" ]] || thala_ctl_usage "advance-target 重複 --branch"
            THALA_CTL_ADVANCE_TARGET_BRANCH="$value"
            ;;
          --commit)
            [[ -z "${THALA_CTL_ADVANCE_TARGET_COMMIT}" ]] || thala_ctl_usage "advance-target 重複 --commit"
            THALA_CTL_ADVANCE_TARGET_COMMIT="$value"
            ;;
          *)
            thala_ctl_usage "advance-target 未知參數：$arg"
            ;;
        esac
        ;;
      -h|--help)
        thala_ctl_advance_target_help
        return 0
        ;;
      *)
        thala_ctl_usage "advance-target 未知參數：$arg"
        ;;
    esac
  done

  [[ -n "${THALA_CTL_ADVANCE_TARGET_REPO}" ]] || thala_ctl_usage "advance-target 缺少 --repo"
  [[ -n "${THALA_CTL_ADVANCE_TARGET_BRANCH}" ]] || thala_ctl_usage "advance-target 缺少 --branch"
  [[ -n "${THALA_CTL_ADVANCE_TARGET_COMMIT}" ]] || thala_ctl_usage "advance-target 缺少 --commit"

  if ! thala_ctl_advance_target_validate_branch "${THALA_CTL_ADVANCE_TARGET_BRANCH}"; then
    thala_ctl_usage "advance-target branch 必須為合法短名"
  fi
  if ! thala_ctl_advance_target_validate_commit "${THALA_CTL_ADVANCE_TARGET_COMMIT}"; then
    thala_ctl_usage "advance-target commit 必須為 40 或 64 位十六進位"
  fi

  return 0
}

thala_ctl_advance_target_cas() {
  if ! thala_ctl_advance_target_parse_args "$@"; then
    return 2
  fi

  local repo="${THALA_CTL_ADVANCE_TARGET_REPO}"
  local branch="${THALA_CTL_ADVANCE_TARGET_BRANCH}"
  local commit="${THALA_CTL_ADVANCE_TARGET_COMMIT}"
  local introduce_break="${THALA_CTL_ADVANCE_TARGET_INTRODUCE_BREAK}"
  local container="${THALA_CONTAINER:-thala-runtime}"
  local repo_q commit_q tip output

  repo_q=$(printf '%q' "$repo")
  commit_q=$(printf '%q' "$commit")

  if ! output="$(docker exec --user thala-core "$container" sh -lc "git -C ${repo_q} cat-file -e ${commit_q}^{commit}" 2>&1)"; then
    printf 'REFUSED advance-target commit=%s 不存在\n' "$commit"
    return 3
  fi
  if ! output="$(docker exec --user thala-core "$container" sh -lc "git -C ${repo_q} rev-parse refs/heads/${branch}" 2>&1)"; then
    printf 'REFUSED advance-target branch=%s 不存在\n' "$branch"
    return 3
  fi
  tip="$(printf '%s\n' "$output" | head -n 1 | tr -d '\r')"
  if [[ -z "$tip" ]]; then
    tip="0000000000000000000000000000000000000000"
  fi

  if ! output="$(docker exec --user thala-core "$container" sh -lc "git -C ${repo_q} update-ref refs/heads/${branch} ${commit_q} ${tip}" 2>&1)"; then
    printf 'REFUSED advance-target branch=%s old=%s expected=%s\n' "$branch" "$tip" "$tip"
    return 3
  fi

  if (( introduce_break == 1 )); then
    printf 'OK advance-target branch=%s old=%s new=%s introduce_break=1\n' "$branch" "$tip" "$commit"
  else
    printf 'OK advance-target branch=%s old=%s new=%s\n' "$branch" "$tip" "$commit"
  fi
  return 0
}

thala_ctl_advance_target() {
  if [[ "${1:-}" == "--help" || "${1:-}" == "-h" ]]; then
    thala_ctl_advance_target_help
    return 0
  fi

  if ! thala_ctl_advance_target_parse_args "$@"; then
    return 2
  fi
  local inject_branch=""
  if ! inject_branch="$(thala_ctl_advance_target_inject_branch)"; then
    printf 'REFUSED advance-target 無 active 凍結或無法讀取凍結的 inject_branch\n'
    return 3
  fi
  if [[ "${THALA_CTL_ADVANCE_TARGET_BRANCH}" != "$inject_branch" ]]; then
    printf 'REFUSED advance-target branch=%s 不是凍結的 inject_branch=%s\n' "${THALA_CTL_ADVANCE_TARGET_BRANCH}" "$inject_branch"
    return 3
  fi

  local extra_args=()
  if (( THALA_CTL_ADVANCE_TARGET_INTRODUCE_BREAK == 1 )); then
    extra_args+=(--introduce-break)
  fi
  thala_ctl_advance_target_cas --repo "${THALA_CTL_ADVANCE_TARGET_REPO}" --branch "${THALA_CTL_ADVANCE_TARGET_BRANCH}" --commit "${THALA_CTL_ADVANCE_TARGET_COMMIT}" "${extra_args[@]}"
}

if [[ "${BASH_SOURCE[0]}" == "${0}" ]]; then
  set -euo pipefail
  thala_ctl_advance_target "$@"
  exit $?
fi
