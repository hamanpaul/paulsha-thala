#!/usr/bin/env python3
"""Emit deterministic scenario input for the ci-test fake harness.

The runtime wrapper must call this helper for each fake harness invocation and
pass its JSON output as THALA_FAKE_SCENARIO. It never contacts a provider.
"""
from __future__ import annotations

import json
from pathlib import Path
import sys


def scenario(harness: str, prompt: str, plan_path: str | None = None) -> dict:
    if harness not in {"claude", "codex"}:
        raise ValueError("unsupported fake harness")
    if harness == "claude" and "persona: planner" in prompt:
        if not plan_path:
            raise ValueError("planner invocation requires a fixture plan")
        plan = json.loads(Path(plan_path).read_text(encoding="utf-8"))
        return {"paid_call": False, "model": "claude-haiku-5-5", "payload": plan}
    if harness == "claude" and "persona: reviewer" in prompt:
        return {"paid_call": False, "model": "claude-sonnet-5-5", "payload": {"findings": []}}
    if harness == "claude" and "persona: builder" in prompt:
        return {
            "paid_call": False,
            "model": "claude-haiku-5-5",
            "wait_for_release_file": "/claim/m5-t0/release",
            "wait_timeout_ms": 180000,
            "write_file": "m5-t0-result.txt",
            "write_content": "T0 fake candidate\n",
            "git_actions": [["add", "m5-t0-result.txt"], ["commit", "-m", "T0 fake candidate"]],
        }
    return {"paid_call": False, "model": "gpt-6-luna", "payload": {}}


def main(argv: list[str]) -> int:
    if len(argv) not in (2, 3):
        print("usage: harness.py HARNESS [PLAN.json]", file=sys.stderr)
        return 2
    value = scenario(argv[1], sys.stdin.read(), argv[2] if len(argv) == 3 else None)
    json.dump(value, sys.stdout, sort_keys=True, separators=(",", ":"))
    sys.stdout.write("\n")
    return 0


if __name__ == "__main__":
    raise SystemExit(main(sys.argv[1:]))
