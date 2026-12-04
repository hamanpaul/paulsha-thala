#!/usr/bin/env python3
"""Record the version strings returned by the shipped harness binaries."""

import argparse
import json
import pathlib
import subprocess


def read_env(path: pathlib.Path) -> dict[str, str]:
    values: dict[str, str] = {}
    for raw_line in path.read_text(encoding="utf-8").splitlines():
        line = raw_line.strip()
        if not line or line.startswith("#"):
            continue
        key, separator, value = line.partition("=")
        if not separator or not key.isidentifier():
            raise ValueError(f"invalid env assignment: {raw_line}")
        values[key] = value
    return values


def main() -> int:
    parser = argparse.ArgumentParser()
    parser.add_argument("--versions-env", required=True, type=pathlib.Path)
    parser.add_argument("--bin-dir", required=True, type=pathlib.Path)
    parser.add_argument("--output", required=True, type=pathlib.Path)
    parser.add_argument("--production", action="store_true")
    args = parser.parse_args()
    expected = read_env(args.versions_env)
    versions: dict[str, str] = {}
    for name, variable in (
        ("codex", "CODEX_VERSION"),
        ("claude", "CLAUDE_VERSION"),
        ("agy", "AGY_VERSION"),
        ("pi", "PI_VERSION"),
        ("copilot", "COPILOT_VERSION"),
    ):
        bin_path = args.bin_dir / name
        if not bin_path.exists():
            # copilot (M5) is omitted only when versions.env does not lock it; other harnesses stay fail-closed.
            if name == "copilot" and variable not in expected:
                continue
            # agy is the only optional harness: O-02 vendor file absent (thala.harness-absent).
            # production 的 agent CLI 在建置時安裝當下最新版；CI 仍依 docker/harness/package-lock.json 的固定版本。
            if name != "agy" or args.production:
                raise SystemExit(f"required harness binary missing: {bin_path}")
            continue
        completed = subprocess.run(
            [str(bin_path), "--version"],
            check=False,
            capture_output=True,
            text=True,
            timeout=15,
        )
        output = "\n".join(
            part.strip() for part in (completed.stdout, completed.stderr) if part.strip()
        ).strip()
        if completed.returncode != 0 or not output:
            raise SystemExit(
                f"{name} --version failed with exit {completed.returncode}: {output}"
            )
        locked_version = expected.get(variable)
        if not args.production and locked_version and locked_version not in output:
            raise SystemExit(
                f"{name} --version did not report locked version {locked_version}: {output}"
            )
        versions[name] = output
    args.output.parent.mkdir(parents=True, exist_ok=True)
    args.output.write_text(
        json.dumps(versions, ensure_ascii=False, indent=2, sort_keys=True) + "\n",
        encoding="utf-8",
    )
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
