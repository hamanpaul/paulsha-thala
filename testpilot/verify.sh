#!/usr/bin/env bash
# 安裝正式 core 和本次建出的 wheel，從 repo 外執行測試。
set -euo pipefail
root="$(cd -- "$(dirname -- "$0")/.." && pwd)"
dest="$root/target/testpilot"
mkdir -p "$dest"
venv="$dest/venv"
if [[ ! -x "$venv/bin/python" ]]; then python3 -m venv "$venv"; fi
python="$venv/bin/python"
core='https://github.com/hamanpaul/testpilot-core/releases/download/v1.0.0/testpilot_core-1.0.0-py3-none-any.whl#sha256=06eac66753fccbe0e22dc2b06459c0c2b444ede9253d59a077fc68bd1435233a'
"$python" -m pip install --disable-pip-version-check --quiet "$core"
work="$(mktemp -d)"
trap 'rm -rf -- "$work"' EXIT
cd "$work"
"$python" -m pip wheel --quiet --no-deps -w "$work" "$root/testpilot"
"$python" -m pip install --quiet --no-deps --force-reinstall "$work"/thala_testpilot-*.whl
"$python" -m pip check
"$python" -I -B -m unittest discover -s "$root/testpilot/tests" -v
