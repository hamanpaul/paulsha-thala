#!/usr/bin/env bash
# F-X0a: host driver; no Docker socket or credentials enter a container.
set -euo pipefail
if (($# != 2)); then
  echo 'usage: wp14b.sh PROD_IMAGE CI_RELEASE_IMAGE' >&2
  exit 2
fi
script_dir="$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd)"
export PYTHONDONTWRITEBYTECODE=1
exec python3 "$script_dir/wp14b.py" host "$1" "$2"
