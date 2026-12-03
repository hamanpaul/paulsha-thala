#!/usr/bin/env bash
# WP18／CI root 驗收掛點（M5 §12.2 F-EGR8、F-ISO11）。
# 先建置候選版本的 prod、ci-release、ci-test image；本入口不拉取 image。
# host 需 conntrack、tshark、免密 sudo、docker0／eth0，且 bridge TCP 443 可綁定。
# bash docker/tests/m5-isolation-egress.sh PROD_IMAGE CI_RELEASE_IMAGE CI_TEST_IMAGE
set -euo pipefail
if (( $# != 3 )) || [[ -z "$1" || -z "$2" || -z "$3" ]]; then
  echo 'usage: m5-isolation-egress.sh PROD_IMAGE CI_RELEASE_IMAGE CI_TEST_IMAGE' >&2
  exit 2
fi
export THALA_IMAGE_PROD="$1" THALA_IMAGE_CI_RELEASE="$2" THALA_IMAGE_CI_TEST="$3"
export THALA_EGRESS_TEST_IMAGE="$3" # ci-test 含 Python3；只產生本地 bridge 測試流量。
repo_root="$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")/../.." && pwd)"
cd "$repo_root"
run_dir="$(mktemp -d "${TMPDIR:-/tmp}/thala-m5-wp8.XXXXXX")"
trap 'rm -rf -- "$run_dir"' EXIT

cargo test -p thala-daemon --features test-support --no-run --message-format=json \
  --test m5_egress_capture_scripts --test m5_dockerfile_lint > "$run_dir/artifacts.jsonl"
run_fixture() {
  local target="$1" fixture="$2" executable
  executable="$(python3 - "$run_dir/artifacts.jsonl" "$target" <<'PY'
import json, pathlib, sys
artifacts = [json.loads(line) for line in pathlib.Path(sys.argv[1]).read_text().splitlines()]
executables = {a['executable'] for a in artifacts
               if a.get('reason') == 'compiler-artifact'
               and a['target']['name'] == sys.argv[2]
               and 'test' in a['target']['kind'] and a.get('executable')}
assert len(executables) == 1, f'expected one test executable for {sys.argv[2]}: {executables}'
print(executables.pop())
PY
)"
  # --exact 選不到 fixture 時 libtest 仍 exit 0，所以另檢查實際執行數。
  "$executable" "$fixture" --ignored --exact --nocapture --test-threads=1 \
    | tee "$run_dir/$target.log"
  python3 - "$run_dir/$target.log" <<'PY'
import pathlib, re, sys
results = re.findall(
    r'^test result: (ok|FAILED)\. (\d+) passed; (\d+) failed; (\d+) ignored; (\d+) measured;',
    pathlib.Path(sys.argv[1]).read_text(), re.MULTILINE)
assert results == [('ok', '1', '0', '0', '0')], f'expected one executed acceptance test: {results}'
PY
}
run_fixture m5_egress_capture_scripts m5_egr8_short_connection_and_quic_caught_by_host_capture
run_fixture m5_dockerfile_lint m5_iso11_image_contains_isolation_probe_0555
echo 'PASS F-EGR8、F-ISO11 真實擷取與三種 image 驗收'
