#!/usr/bin/env bash
# WP11 non-root acceptance, including the CI-only test-support gates and loaded lifecycle run.
# Run from any directory. Root/container acceptance remains in accept-root.sh.
set -uo pipefail
repo_root=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")/../../../.." && pwd) || exit 2
cd "$repo_root" || exit 2
logs=$(mktemp -d "${TMPDIR:-/tmp}/thala-wp11-accept.XXXXXX") || exit 2
failed=0
run() {
    local name=$1 rc
    shift
    "$@" >"$logs/$name.log" 2>&1
    rc=$?
    printf '%s rc=%s log=%s\n' "$name" "$rc" "$logs/$name.log"
    if ((rc != 0)); then failed=1; fi
}

# Keep feature sets sequential: Cargo writes CARGO_BIN_EXE_thala-core to the same path
# for default/test-support builds. Rebuilding it mid-lifecycle would change the candidate.
run gates scripts/gates.sh "$repo_root" all
run daemon-clippy cargo clippy -q -p thala-daemon --features test-support --all-targets -- -D warnings
run workspace-clippy cargo clippy -q --workspace --all-targets --features thala-daemon/test-support -- -D warnings
run windows-clippy cargo clippy -p thala-daemon --features test-support --all-targets --target x86_64-pc-windows-gnu -- -D warnings

# Both runs use exactly the same feature set and real binaries. The extra release suite
# exercises lifecycle health checks concurrently with the rest of the daemon tests.
RUST_TEST_THREADS=16 cargo test -p thala-daemon --features test-support --no-fail-fast >"$logs/daemon-test.log" 2>&1 &
daemon_pid=$!
RUST_TEST_THREADS=16 cargo test -p thala-daemon --features test-support --test release --no-fail-fast >"$logs/release-load.log" 2>&1 &
release_pid=$!
for job in "daemon-test:$daemon_pid" "release-load:$release_pid"; do
    name=${job%%:*}
    wait "${job#*:}"
    rc=$?
    printf '%s rc=%s log=%s\n' "$name" "$rc" "$logs/$name.log"
    if ((rc != 0)); then failed=1; fi
done
exit "$failed"
