#!/usr/bin/env bash
set -euo pipefail

if (($# != 2)); then
  echo "usage: wp4a2.sh CI_RELEASE_IMAGE CI_TEST_IMAGE" >&2
  exit 2
fi

release_image="$1"
test_image="$2"
script_dir="$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd)"
repo_root="$(cd -- "$script_dir/../.." && pwd)"
work_dir="$(mktemp -d)"
helper_lock="$repo_root/docker/tests/wp4a2-process-probe/Cargo.lock"
remove_helper_lock=0
[[ -e "$helper_lock" ]] || remove_helper_lock=1

cleanup() {
  chmod -R u+w "$work_dir" 2>/dev/null || true
  rm -rf "$work_dir"
  if (( remove_helper_lock )); then rm -f "$helper_lock"; fi
}
trap cleanup EXIT

command -v docker >/dev/null || { echo 'docker is required for WP4a-2 container acceptance' >&2; exit 2; }
docker info >/dev/null

check_flavor() {
  local image="$1" expected="$2" actual
  actual="$(docker image inspect --format '{{ index .Config.Labels "thala.flavor" }}' "$image")"
  [[ "$actual" == "$expected" ]] || {
    echo "$image has flavor $actual, expected $expected" >&2
    return 1
  }
}

prepare_cutpoint_builtin() {
  local source="$1" directory="$2"
  mkdir -p "$directory"
  cp "$source/thala-core" "$directory/thala-core.real"
  cat > "$directory/thala-core" <<'SH'
#!/bin/sh
set -eu
init_flag=0
for argument do
  if [ "$argument" = --init ]; then init_flag=1; fi
done
if [ "$init_flag" = 1 ]; then
  : > /run/wp4a2-control/core-init-started
  while [ ! -e /run/wp4a2-control/allow-core-init ]; do sleep 0.01; done
  /opt/thala/builtin-release/thala-core.real "$@"
  : > /run/wp4a2-control/core-init-committed
  while [ ! -e /run/wp4a2-control/allow-core-return ]; do sleep 0.01; done
  exit 0
fi
exec /opt/thala/builtin-release/thala-core.real "$@"
SH
  chmod 0555 "$directory/thala-core"
  python3 - "$source/manifest.json" "$directory" "$(cat "$source/image-build-id")" <<'PY'
import hashlib
import json
import pathlib
import sys

source_manifest, destination, image_build_id = sys.argv[1:]
destination = pathlib.Path(destination)
manifest = json.loads(pathlib.Path(source_manifest).read_text())
digest = hashlib.sha256((destination / 'thala-core').read_bytes()).hexdigest()
manifest['release'] = digest[:16]
manifest['binary_sha256'] = digest
(destination / 'manifest.json').write_text(json.dumps(manifest, sort_keys=True) + '\n')
(destination / 'image-build-id').write_text(image_build_id + '\n')
for path in destination.iterdir():
    path.chmod(0o555 if path.name in ('thala-core', 'thala-core.real') else 0o444)
destination.chmod(0o555)
PY
}

check_flavor "$release_image" ci-release
check_flavor "$test_image" ci-test
bash "$script_dir/wp4a2-local-root.sh" "$release_image"
# Normal startup uses the candidate image's own immutable metadata and Core binary.
# Only the two crash-injection cases replace Core with a controlled wrapper.
mkdir -p "$work_dir/builtin-test"
docker run --rm --network none --entrypoint /bin/cat "$test_image" \
  /opt/thala/bin/thala-core > "$work_dir/builtin-test/thala-core"
for name in manifest.json image-build-id; do
  docker run --rm --network none --entrypoint /bin/cat "$test_image" \
    "/opt/thala/builtin-release/$name" > "$work_dir/builtin-test/$name"
done
prepare_cutpoint_builtin "$work_dir/builtin-test" "$work_dir/builtin-test-cutpoint"

helper_target="$work_dir/process-probe-target"
cargo build --offline --release \
  --manifest-path "$repo_root/docker/tests/wp4a2-process-probe/Cargo.toml" \
  --target-dir "$helper_target"
process_probe="$helper_target/release/wp4a2-process-probe"
[[ -x "$process_probe" ]] || { echo 'production process-probe helper was not built' >&2; exit 1; }

export WP4A2_READY=1
export WP4A2_CUTPOINT_BUILTIN_DIR="$work_dir/builtin-test-cutpoint"
export WP4A2_PROCESS_PROBE="$process_probe"
bash "$script_dir/wp4a1-deferred.sh" "$release_image" "$test_image" "$work_dir"
