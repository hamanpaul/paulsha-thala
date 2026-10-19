#!/usr/bin/env bash
# M4 WP14a: fake-only acceptance. All Docker work stays on the host.
set -euo pipefail
if (($# != 2)); then
  echo 'usage: wp14.sh CI_RELEASE_IMAGE CI_TEST_IMAGE' >&2
  exit 2
fi
script_dir="$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd)"
export PYTHONDONTWRITEBYTECODE=1
exec python3 "$script_dir/wp14.py" host "$1" "$2"
