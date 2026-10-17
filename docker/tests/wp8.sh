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

# Compile the current candidate, offline, in its pinned toolchain. The runtime check below uses
# ci-release: no test-support marker or binary is installed into the release image.
docker run --rm --network none --read-only --user 0 \
  --tmpfs /tmp:rw,exec,nosuid,nodev,mode=1777 \
  --mount "type=bind,src=$repo_root,dst=/workspace,readonly" \
  --mount "type=bind,src=$work_dir/target,dst=/wp8-target" \
  --env "WP8_OUTPUT_UID=$(id -u)" --env "WP8_OUTPUT_GID=$(id -g)" \
  --entrypoint /bin/bash "$test_image" -euc '
    cleanup_output() { chown -R "$WP8_OUTPUT_UID:$WP8_OUTPUT_GID" /wp8-target; }
    trap cleanup_output EXIT
    mkdir /tmp/cargo
    cp -a /opt/rust/cargo/registry /tmp/cargo/registry
    export CARGO_HOME=/tmp/cargo CARGO_TARGET_DIR=/wp8-target CARGO_INCREMENTAL=0 CARGO_PROFILE_DEV_DEBUG=0
    cd /workspace
    cargo test --locked --offline -p thala-daemon --features test-support --test uid \
      --no-run --message-format=json > /wp8-target/artifacts.jsonl
    python3 - <<"PY"
import json, pathlib
artifacts = [json.loads(line) for line in pathlib.Path("/wp8-target/artifacts.jsonl").read_text().splitlines()]
matches = [record["executable"] for record in artifacts if record.get("reason") == "compiler-artifact"
           and record.get("target", {}).get("name") == "uid" and record.get("executable")]
assert len(matches) == 1, matches
pathlib.Path("/wp8-target/uid-executable").write_text(matches[0])
PY
  '

docker run --rm --network none --read-only --user 0 \
  --security-opt=no-new-privileges --cap-drop=ALL \
  --cap-add=DAC_OVERRIDE --cap-add=SETUID --cap-add=SETGID \
  --cap-add=CHOWN --cap-add=FOWNER --cap-add=KILL \
  --tmpfs /tmp:rw,exec,nosuid,nodev,mode=1777 \
  --mount "type=bind,src=$repo_root,dst=/workspace,readonly" \
  --mount "type=bind,src=$work_dir/target,dst=/wp8-target,readonly" \
  --entrypoint /usr/bin/tini "$release_image" -s -- /bin/bash -euc '
    executable="$(cat /wp8-target/uid-executable)"
    "$executable" m4_wp8:: --ignored --list > /tmp/wp8.list
    python3 - <<"PY"
import pathlib
required = pathlib.Path("/workspace/docker/tests/wp8-required-tests.txt").read_text().splitlines()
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
    actual=$(grep -c "^test m4_wp8::.* \.\.\. ok$" /tmp/wp8.log)
    [[ "$actual" == "$expected" ]]
    echo "WP8 ci-release root fixtures: $actual/$expected"
  '

# Ordinary Linux fixtures execute grants -> wrapper -> fake harness, with actual argv/env
# capture and byte scans. Keep their temporary state owned by Core even in this root container.
docker run --rm --network none --read-only --user 23003:23003 \
  --tmpfs /tmp:rw,exec,nosuid,nodev,mode=1777 \
  --mount "type=bind,src=$repo_root,dst=/workspace,readonly" \
  --mount "type=bind,src=$work_dir/target,dst=/wp8-target,readonly" \
  --entrypoint /usr/bin/tini "$release_image" -s -- /bin/bash -euc '
    executable="$(cat /wp8-target/uid-executable)"
    for name in s17c_5_credential_bytes_absent_from_state_and_envelope s17_1_pi_key_never_in_launch_json_or_sqlite; do
      test_name="m4_wp8_credentials::$name"
      "$executable" "$test_name" --exact --list | grep -Fx "$test_name: test"
      "$executable" "$test_name" --exact --test-threads=1
    done
  '
