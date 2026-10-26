#!/usr/bin/env python3
"""Generate physical, identity-pinned harness wrappers for CI images."""

import argparse
import pathlib
import re
import shlex


def read_env(path: pathlib.Path) -> dict[str, str]:
    values: dict[str, str] = {}
    for raw_line in path.read_text(encoding="utf-8").splitlines():
        line = raw_line.strip()
        if not line or line.startswith("#"):
            continue
        key, separator, value = line.partition("=")
        if not separator or not re.fullmatch(r"[A-Z][A-Z0-9_]*", key):
            raise ValueError(f"invalid versions.env assignment: {raw_line}")
        values[key] = value
    return values


def wrapper(name: str, version: str) -> str:
    if not re.fullmatch(r"[A-Za-z0-9.+_-]+", version):
        raise ValueError(f"unsafe version string for {name}: {version!r}")
    rendered_version = shlex.quote(version)
    if name == "codex":
        version_output = f"printf 'codex-cli %s\\n' {rendered_version}"
    elif name == "claude":
        version_output = f"printf '%s (Claude Code)\\n' {rendered_version}"
    else:
        version_output = f"printf '%s %s\\n' {shlex.quote(name)} {rendered_version}"
    claude_auth = ""
    if name == "claude":
        claude_auth = """if [ "${1-}" = "auth" ] && [ "${2-}" = "status" ]; then
  if [ -n "${THALA_FAKE_SCENARIO:-}" ] && [ -f "${THALA_FAKE_SCENARIO}" ]; then
    export THALA_FAKE_AS="$name"
    exec /opt/harness/libexec/thala-fake-harness "$@"
  fi
  if [ -f "${HOME:-}/.claude/.credentials.json" ]; then
    printf '{"loggedIn": true}\\n'
  else
    printf '{"loggedIn": false}\\n'
  fi
  exit 0
fi
"""
    return f"""#!/bin/sh
set -eu
name={shlex.quote(name)}
if [ "${{1-}}" = "--version" ]; then
  {version_output}
  exit 0
fi
{claude_auth}export THALA_FAKE_AS="$name"
exec /opt/harness/libexec/thala-fake-harness "$@"
"""


def main() -> int:
    parser = argparse.ArgumentParser()
    parser.add_argument("--versions-env", required=True, type=pathlib.Path)
    parser.add_argument("--bin-dir", required=True, type=pathlib.Path)
    args = parser.parse_args()
    versions = read_env(args.versions_env)
    for name, variable in (
        ("codex", "CODEX_VERSION"),
        ("claude", "CLAUDE_VERSION"),
        ("agy", "AGY_VERSION"),
        ("pi", "PI_VERSION"),
        ("copilot", "COPILOT_VERSION"),
    ):
        version = versions.get(variable, "unknown")
        destination = args.bin_dir / name
        destination.write_text(wrapper(name, version), encoding="utf-8")
        destination.chmod(0o555)
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
