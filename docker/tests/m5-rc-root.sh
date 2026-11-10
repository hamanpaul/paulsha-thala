#!/usr/bin/env bash
# WP18 root／容器 fixture 統一入口（M5 §13.1 第 5 點標〔容器〕〔root〕者）。
# 每支 fixture 先以 --list 核對存在，再 --exact --ignored 執行，並要求 executed == expected；
# 0 執行即 FAILED。輸出 `PASS|FAILED|SKIP <fixture>`，evidence 寫入 <out>/root-fixtures-<ts>.json。
# SKIP 不計 PASS；總結行列出全部非 PASS。需 root 與 docker；本入口不拉取 image。
# bash docker/tests/m5-rc-root.sh PROD_IMAGE CI_RELEASE_IMAGE CI_TEST_IMAGE --out DIR
# 測試用覆寫：THALA_RC_UIDS_ENV 指向替代的 uids.env（預設 docker/uids.env）。
set -uo pipefail

usage() {
  echo 'usage: m5-rc-root.sh PROD_IMAGE CI_RELEASE_IMAGE CI_TEST_IMAGE --out DIR' >&2
  exit 2
}
if (( $# != 5 )) || [[ -z "$1" || -z "$2" || -z "$3" || "$4" != --out || -z "$5" ]]; then
  usage
fi
prod_image="$1" release_image="$2" test_image="$3" out_dir="$5"
repo_root="$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")/../.." && pwd)"
uids_env="${THALA_RC_UIDS_ENV:-$repo_root/docker/uids.env}"
cd "$repo_root" || exit 1
mkdir -p -- "$out_dir" || exit 1
work_dir="$(mktemp -d "${TMPDIR:-/tmp}/thala-m5-rc-root.XXXXXX")"
trap 'rm -rf -- "$work_dir"' EXIT

# 容器 root 場次：[目標|名稱|說明]；host 場次另列。名稱必須與測試原始碼的 fn 名稱一致。
#   目標 lib＝thala_daemon 單元測試。
container_rows=(
  'm5_isolation_egress|s12a_three_claims_concurrent_no_crosstalk_fs_probe|F-PAR2'
  'm5_isolation_egress|s12a_three_harness_credentials_granted_concurrently|F-PAR9'
  'm5_isolation_egress|m5_iso3_uid_reuse_after_lease_release_no_residue|F-ISO3'
  'm5_isolation_egress|m5_iso2_four_concurrent_leased_uids_danger_full_access_argv_cannot_read_peers|F-ISO2'
  'm5_isolation_egress|m5_iso5_before_agent_leak_never_spawns_wrapper|F-ISO5'
  'm5_isolation_egress|m5_iso5_nonroot_core_reads_agent_exited_row_written_by_root_daemon|F-ISO5'
  'm5_isolation_egress|m5_iso_mount_two_leased_uids_cannot_read_each_others_skill_mount|F-ISO2'
  'thala_daemon|m5_iso10_root_peer_launch_and_release_keep_checkpoint_comparable|F-ISO10'
  'thala_daemon|m5_iso4_root_unlaunched_cleanup_kills_uid_processes_and_releases_lease|F-ISO4'
  'm5_codex_hardening|m5_cdx1_job_config_written_root_owned_readonly_before_launch|F-CDX1'
)
# host root 場次（直接在 host 執行測試執行檔）。provider 半邊待 WP14 的三支另行判斷。
host_rows=(
  'm5_isolation_egress|m5_egr10_provider_egress_attributed_to_daemon_not_job|F-EGR10|provider'
  'm5_isolation_egress|m5_egr11_provider_host_without_proxy_event_is_flagged|F-EGR11|provider'
  'm5_isolation_egress|m5_egr12_daemon_egress_outside_provider_host_detected|F-EGR12|provider'
  'm5_copilot|s11_12_copilot_locked_dependencies_install_in_docker_image|S11-12|'
  'm5_egress_capture_scripts|m5_egr8_ipv6_target_refuses_host_capture|F-EGR8|'
)
# 由既有腳本執行的 fixture：[腳本說明|F-EGR8／F-ISO11 實際 fixture 名稱]。
#   m5-isolation-egress.sh 內執行 m5_egr8_short_connection_and_quic_caught_by_host_capture
#   與 m5_iso11_image_contains_isolation_probe_0555。

fail_listing=0
declare -A exe_of=()
echo "build: cargo test --no-run" >&2
cargo test -p thala-daemon --features test-support --no-run --message-format=json \
  --lib --test m5_isolation_egress --test m5_codex_hardening --test m5_copilot \
  --test m5_egress_capture_scripts > "$work_dir/artifacts.jsonl" || {
  echo 'build failed: expected test executables from cargo' >&2
  exit 1
}
for target in thala_daemon m5_isolation_egress m5_codex_hardening m5_copilot m5_egress_capture_scripts; do
  exe="$(python3 -I - "$work_dir/artifacts.jsonl" "$target" <<'PY'
import json, pathlib, sys
found = set()
for line in pathlib.Path(sys.argv[1]).read_text().splitlines():
    try:
        a = json.loads(line)
    except ValueError:
        continue
    if a.get('reason') != 'compiler-artifact' or not a.get('executable'):
        continue
    t = a['target']
    if t['name'] == sys.argv[2] and ('test' in t['kind'] or a.get('profile', {}).get('test')):
        found.add(a['executable'])
if len(found) != 1:
    sys.exit(1)
print(found.pop())
PY
)" || { echo "expected exactly one test executable for $target" >&2; fail_listing=1; continue; }
  exe_of[$target]="$exe"
done
(( fail_listing == 0 )) || exit 1

# 以 --list 把短名稱解析成完整 libtest 名稱；必須恰好一個。
resolve_name() {
  local exe="$1" name="$2" matches
  matches="$("$exe" "$name" --ignored --list 2>/dev/null \
    | grep -E "^(.*::)?${name}: test$" | sed 's/: test$//')"
  if [[ -z "$matches" || "$(wc -l <<<"$matches")" != 1 ]]; then
    echo "expected exactly one ignored test named $name, got: ${matches:-none}" >&2
    return 1
  fi
  printf '%s\n' "$matches"
}

declare -A full_of=()
for row in "${container_rows[@]}" "${host_rows[@]}"; do
  IFS='|' read -r target name _ <<<"$row"
  full="$(resolve_name "${exe_of[$target]}" "$name")" || { fail_listing=1; continue; }
  full_of[$name]="$full"
done
(( fail_listing == 0 )) || exit 1

if [[ "$(id -u)" != 0 ]]; then
  echo 'm5-rc-root.sh: root required (expected uid 0)' >&2
  exit 2
fi
command -v docker >/dev/null || { echo 'docker not found' >&2; exit 2; }

image_id() { docker image inspect --format '{{.Id}}' "$1" 2>/dev/null | head -n1; }
release_id="$(image_id "$release_image")"
test_id="$(image_id "$test_image")"

results_tsv="$work_dir/results.tsv"
: > "$results_tsv"
non_pass=()
# record NAME MODE RESULT EXECUTED EXPECTED IMAGE_ID
record() {
  printf '%s\t%s\t%s\t%s\t%s\t%s\n' "$1" "$2" "$3" "$4" "$5" "$6" >> "$results_tsv"
  echo "$3 $1"
  [[ "$3" == PASS ]] || non_pass+=("$3 $1")
}

# 解析 libtest 輸出；回傳 passed 數（無 summary 或有失敗回 0）。
executed_count() {
  python3 -I - "$1" <<'PY'
import pathlib, re, sys
text = pathlib.Path(sys.argv[1]).read_text(errors='replace')
r = re.findall(r'^test result: (ok|FAILED)\. (\d+) passed; (\d+) failed; (\d+) ignored; (\d+) measured;',
               text, re.MULTILINE)
print(int(r[0][1]) if len(r) == 1 and r[0][0] == 'ok' and r[0][2] == '0' else 0)
PY
}

target_dir_of() { python3 -I -c 'import pathlib,sys; print(pathlib.Path(sys.argv[1]).parents[2])' "$1"; }

run_container() {
  local target="$1" name="$2" fixture="$3" exe log executed tdir
  exe="${exe_of[$target]}"
  tdir="$(target_dir_of "$exe")"
  log="$work_dir/c-$name.log"
  if ! mkdir -p -- "$tdir/tmp"; then
    echo "failed to prepare writable CARGO_TARGET_TMPDIR for $name" >&2
    record "$fixture $name" container FAILED 0 1 "$release_id"
    return
  fi
  docker run --rm --network none --read-only --user 0 \
    --security-opt=no-new-privileges --cap-drop=ALL \
    --cap-add=DAC_OVERRIDE --cap-add=SETUID --cap-add=SETGID \
    --cap-add=CHOWN --cap-add=FOWNER --cap-add=KILL \
    --tmpfs /tmp:rw,exec,nosuid,nodev,mode=1777 \
    --mount "type=bind,src=$repo_root,dst=$repo_root,readonly" \
    --mount "type=bind,src=$tdir,dst=$tdir,readonly" \
    --mount "type=bind,src=$tdir/tmp,dst=$tdir/tmp" \
    --env THALA_M5_ROOT_FIXTURES=1 --env CARGO=/opt/rust/cargo/bin/cargo \
    --env "CARGO_MANIFEST_DIR=$repo_root/crates/thala-daemon" \
    --entrypoint /usr/bin/tini "$release_image" -s -- \
    "$exe" "${full_of[$name]}" --exact --ignored --nocapture --test-threads=1 > "$log" 2>&1
  executed="$(executed_count "$log")"
  if [[ "$executed" == 1 ]]; then
    record "$fixture $name" container PASS "$executed" 1 "$release_id"
  else
    echo "expected 1 executed test for $name, got $executed" >&2
    tail -n 40 "$log" >&2
    record "$fixture $name" container FAILED "$executed" 1 "$release_id"
  fi
}

run_host() {
  local target="$1" name="$2" fixture="$3" exe log executed host_root
  exe="${exe_of[$target]}"
  log="$work_dir/h-$name.log"
  host_root="$(mktemp -d "$work_dir/host-root.XXXXXX")" || {
    record "$fixture $name" host FAILED 0 1 "$test_id"
    return
  }
  if ! mkdir -m 0700 -p -- "$host_root/audit"; then
    rm -rf -- "$host_root"
    record "$fixture $name" host FAILED 0 1 "$test_id"
    return
  fi
  : > "$host_root/audit/ops.jsonl"
  chmod 0600 "$host_root/audit/ops.jsonl"
  THALA_HOST_ROOT="$host_root" HOME="$host_root" \
    THALA_EGRESS_ROOT_ACCEPTANCE=1 THALA_EGRESS_TEST_IMAGE="$test_image" \
    "$exe" "${full_of[$name]}" --exact --ignored --nocapture --test-threads=1 > "$log" 2>&1
  executed="$(executed_count "$log")"
  if [[ "$executed" == 1 ]]; then
    record "$fixture $name" host PASS "$executed" 1 "$test_id"
  else
    echo "expected 1 executed test for $name, got $executed" >&2
    tail -n 40 "$log" >&2
    record "$fixture $name" host FAILED "$executed" 1 "$test_id"
  fi
  rm -rf -- "$host_root"
}

# 腳本型 fixture：以結束碼與成功標記判定；executed 取標記對應的 fixture 數。
run_script() {
  local label="$1" expected="$2" marker="$3"; shift 3
  local log="$work_dir/s-${label//[^A-Za-z0-9]/_}.log" executed=0
  if "$@" > "$log" 2>&1 && grep -q -- "$marker" "$log"; then
    executed="$expected"
    record "$label" host PASS "$executed" "$expected" ""
  else
    echo "expected $expected executed fixtures for $label; script failed or marker missing" >&2
    tail -n 40 "$log" >&2
    record "$label" host FAILED 0 "$expected" ""
  fi
}

for row in "${container_rows[@]}"; do
  IFS='|' read -r target name fixture <<<"$row"
  run_container "$target" "$name" "$fixture"
done

# (b) host root
run_script 'F-EGR8+F-ISO11 m5_egr8_short_connection_and_quic_caught_by_host_capture m5_iso11_image_contains_isolation_probe_0555' 2 'PASS F-EGR8' \
  bash "$repo_root/docker/tests/m5-isolation-egress.sh" "$prod_image" "$release_image" "$test_image"
run_script 'F-AUD1+F-AUD8 m5_ops_stdin.sh' 2 'ROOT_CONTAINER_OK' \
  bash "$repo_root/docker/tests/m5_ops_stdin.sh" "$release_image"

judgment_present=0
grep -q '^THALA_JUDGMENT_UID=' "$uids_env" 2>/dev/null && judgment_present=1
for row in "${host_rows[@]}"; do
  IFS='|' read -r target name fixture kind <<<"$row"
  if [[ "$kind" == provider && "$judgment_present" == 0 ]]; then
    echo "SKIP（待 WP14）: $fixture 缺 THALA_JUDGMENT_UID"
    record "$fixture $name" host SKIP 0 1 "$test_id"
    continue
  fi
  run_host "$target" "$name" "$fixture"
done

ts="$(date -u +%Y%m%dT%H%M%SZ)"
evidence="$out_dir/root-fixtures-$ts.json"
python3 -I - "$results_tsv" "$evidence" <<'PY'
import json, pathlib, sys
rows = []
for line in pathlib.Path(sys.argv[1]).read_text().splitlines():
    name, mode, result, executed, expected, image = line.split('\t')
    rows.append({'name': name, 'mode': mode, 'result': result,
                 'executed': int(executed), 'expected': int(expected), 'image_id': image})
pathlib.Path(sys.argv[2]).write_text(json.dumps({'fixtures': rows}, ensure_ascii=False, indent=2) + '\n')
PY
echo "evidence: $evidence"

if (( ${#non_pass[@]} == 0 )); then
  echo 'PASS 全部 WP18 root／容器 fixture'
  exit 0
fi
echo "非 PASS：$(printf '%s; ' "${non_pass[@]}")"
for item in "${non_pass[@]}"; do
  [[ "$item" == FAILED* ]] && exit 1
done
exit 3
