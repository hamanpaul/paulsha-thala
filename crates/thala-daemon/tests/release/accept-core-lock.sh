#!/usr/bin/env bash
# Run the prebuilt test-support release test executable inside a disposable ci-test container.
# Build with: cargo test -p thala-daemon --features test-support --test release --no-run
set -euo pipefail
if [[ ${1:-} == --help ]]; then
    echo 'Usage: accept-core-lock.sh <release-test-executable>'
    exit 0
fi
[[ $(id -u) == 0 && -f /.dockerenv && $# == 1 && -x $1 ]] || {
    echo 'REFUSED requires root in a disposable ci-test container and a prebuilt release test executable'
    exit 3
}
fixture=lifecycle::s17c_9_image_upgrade_before_first_core_uses_core_owned_lock
# libtest succeeds when a filter selects no tests; refuse a mismatched executable explicitly.
"$1" --list | grep -Fx "$fixture: test" >/dev/null
exec "$1" --exact "$fixture" --nocapture
