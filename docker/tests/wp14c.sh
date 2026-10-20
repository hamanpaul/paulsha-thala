#!/usr/bin/env bash
# Real harness acceptance. Run only on the orchestrator host with a clean commit.
set -euo pipefail
if (($# != 1)); then
  echo 'usage: wp14c.sh PROD_IMAGE' >&2
  exit 2
fi
script_dir="$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd)"
export PYTHONDONTWRITEBYTECODE=1
exec python3 "$script_dir/wp14c.py" host "$1"
