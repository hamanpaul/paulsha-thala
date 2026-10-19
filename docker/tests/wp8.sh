#!/usr/bin/env bash
set -euo pipefail

if (($# != 2)); then
  echo 'usage: wp8.sh CI_RELEASE_IMAGE CI_TEST_IMAGE' >&2
  exit 2
fi
release_image="$1"
test_image="$2"
repo_root="$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")/../.." && pwd)"
work_dir="$(mktemp -d)"
trap 'rm -rf -- "$work_dir"' EXIT
chmod 0755 "$work_dir"
mkdir "$work_dir/target"
for pair in "$release_image:ci-release" "$test_image:ci-test"; do
  expected="${pair##*:}"
  image="${pair%:*}"
  actual="$(docker inspect --format '{{index .Config.Labels "thala.flavor"}}' "$image")"
  [[ "$actual" == "$expected" ]] || { echo "WP8 expected $expected, got $actual" >&2; exit 1; }
done

# Build on the host, then mount the exact artifacts at their compiled paths. No
# container build or registry download is needed; ci-release supplies the runtime toolchain.
(
  cd "$repo_root"
  CARGO_TARGET_DIR="$work_dir/target" CARGO_INCREMENTAL=0 CARGO_PROFILE_DEV_DEBUG=0 \
    cargo test --locked -p thala-daemon --features test-support --test uid \
      --no-run --message-format=json > "$work_dir/target/artifacts.jsonl"
)
python3 - "$work_dir/target" <<'PY_ARTIFACTS'
import json, pathlib, sys
target = pathlib.Path(sys.argv[1])
artifacts = [json.loads(line) for line in (target / "artifacts.jsonl").read_text().splitlines()]
matches = [record["executable"] for record in artifacts if record.get("reason") == "compiler-artifact"
           and record.get("target", {}).get("name") == "uid" and record.get("executable")]
assert len(matches) == 1, matches
(target / "uid-executable").write_text(matches[0])
PY_ARTIFACTS

docker run --rm --network none --read-only --user 0 \
  --security-opt=no-new-privileges --cap-drop=ALL \
  --cap-add=DAC_OVERRIDE --cap-add=SETUID --cap-add=SETGID \
  --cap-add=CHOWN --cap-add=FOWNER --cap-add=KILL \
  --tmpfs /tmp:rw,exec,nosuid,nodev,mode=1777 \
  --mount "type=bind,src=$repo_root,dst=$repo_root,readonly" \
  --mount "type=bind,src=$work_dir/target,dst=$work_dir/target,readonly" \
  --env "WP8_REPO_ROOT=$repo_root" --env "WP8_TARGET=$work_dir/target" \
  --env CARGO=/opt/rust/cargo/bin/cargo \
  --entrypoint /usr/bin/tini "$release_image" -s -- /bin/bash -euc '
    executable="$(cat "$WP8_TARGET/uid-executable")"
    "$executable" m4_wp8:: --ignored --list > /tmp/wp8.list
    python3 - <<"PY"
import os, pathlib
required = (pathlib.Path(os.environ["WP8_REPO_ROOT"]) / "docker/tests/wp8-required-tests.txt").read_text().splitlines()
found = {line.removesuffix(": test") for line in pathlib.Path("/tmp/wp8.list").read_text().splitlines() if line.endswith(": test")}
assert required and len(required) == len(set(required)), "WP8 required test manifest is empty or duplicated"
missing = set(required) - found
assert not missing, f"WP8 required test bodies missing: {sorted(missing)}"
PY
    expected=$(grep -c ": test$" /tmp/wp8.list)
    ((expected >= 20))
    "$executable" m4_wp8:: --ignored --test-threads=1 --format pretty > /tmp/wp8.log 2>&1 || {
      cat /tmp/wp8.log
      exit 1
    }
    cat /tmp/wp8.log
    WP8_EXPECTED="$expected" python3 - /tmp/wp8.log <<"PY_RESULTS"
import os, pathlib, re, sys
expected = int(os.environ["WP8_EXPECTED"])
summaries = re.findall(
    r"^test result: (ok|FAILED)\. (\d+) passed; (\d+) failed; (\d+) ignored; (\d+) measured; \d+ filtered out;",
    pathlib.Path(sys.argv[1]).read_text(), re.MULTILINE)
assert len(summaries) == 1, f"WP8 expected one libtest summary, got {summaries}"
status, passed, failed, ignored, measured = summaries[0]
assert status == "ok" and (int(passed), int(failed), int(ignored), int(measured)) == (expected, 0, 0, 0), summaries[0]
print(f"WP8 ci-release root fixtures: {passed}/{expected}")
PY_RESULTS
  '

# Ordinary Linux fixtures execute grants -> wrapper -> fake harness, with actual argv/env
# capture and byte scans. Keep their temporary state owned by Core even in this root container.
docker run --rm --network none --read-only --user 23003:23003 \
  --tmpfs /tmp:rw,exec,nosuid,nodev,mode=1777 \
  --mount "type=bind,src=$repo_root,dst=$repo_root,readonly" \
  --mount "type=bind,src=$work_dir/target,dst=$work_dir/target,readonly" \
  --env "WP8_REPO_ROOT=$repo_root" --env "WP8_TARGET=$work_dir/target" \
  --env CARGO=/opt/rust/cargo/bin/cargo \
  --entrypoint /usr/bin/tini "$release_image" -s -- /bin/bash -euc '
    executable="$(cat "$WP8_TARGET/uid-executable")"
    for name in s17c_5_credential_bytes_absent_from_state_and_envelope s17_1_pi_key_never_in_launch_json_or_sqlite; do
      test_name="m4_wp8_credentials::$name"
      "$executable" "$test_name" --exact --list | grep -Fx "$test_name: test"
      "$executable" "$test_name" --exact --test-threads=1
    done
  '

# The WP4a-2 driver supplies the candidate process-port probe and enables WP8_READY=1.
# This is part of WP8 acceptance: F-VOL5(b), F-INIT2, F-C8B3 and F-IMG10 must actually run.
bash "$repo_root/docker/tests/wp4a2.sh" "$release_image" "$test_image"
