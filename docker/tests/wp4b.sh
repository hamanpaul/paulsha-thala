#!/usr/bin/env bash
# Real candidate-image acceptance. No production volumes may exist on this dockerd.
# WP8_READY=1 enables every launch assertion; otherwise these halves exit DEFERRED (77).
set -euo pipefail
if (($# != 2)); then echo 'usage: wp4b.sh CI_RELEASE_IMAGE CI_TEST_IMAGE' >&2; exit 2; fi
export WP4B_READY=1
script_dir="$(cd "$(dirname "$0")" && pwd)"
exec python3 "$script_dir/wp4b-container.py" "$@"
