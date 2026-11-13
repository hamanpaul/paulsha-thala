#!/usr/bin/env python3
"""Emit deterministic scenario input for the ci-test fake harness.

The runtime wrapper must call this helper for each fake harness invocation and
pass its JSON output as THALA_FAKE_SCENARIO. It never contacts a provider.
"""
from __future__ import annotations

import json
from pathlib import Path
import re
import sys


ZERO_USAGE = json.dumps({
    "type": "result",
    "usage": {"input_tokens": 0, "output_tokens": 0,
              "cache_read_input_tokens": 0, "cache_creation_input_tokens": 0},
    "total_cost_usd": 0,
}, separators=(",", ":"))


def scenario(harness: str, prompt: str, plan_path: str | None = None) -> dict:
    if harness not in {"claude", "codex", "pi"}:
        raise ValueError("unsupported fake harness")
    if harness == "claude" and "persona: planner" in prompt:
        if not plan_path:
            plan_path = plan_path_for_prompt(prompt)
        if not plan_path:
            raise ValueError("planner invocation requires a fixture plan")
        plan = json.loads(Path(plan_path).read_text(encoding="utf-8"))
        return {"paid_call": False, "model": "claude-haiku-5-5",
                "claude_assistant_identity": True, "payload": plan,
                "skill_usage_reported": True, "used_skills": [], "stdout": ZERO_USAGE}
    if harness == "pi" and "persona: reviewer" in prompt:
        return {"paid_call": False, "model": "gemini-4-argon", "payload": {"findings": []},
                "wait_for_release_file": "/claim/m5-t0/release-final", "wait_timeout_ms": 2400000,
                "skill_usage_reported": False, "used_skills": []}
    if harness == "claude" and "persona: reviewer" in prompt and "T0 cohort claim" in prompt:
        return {"paid_call": False, "model": "claude-sonnet-5-5", "payload": {"findings": []},
                "wait_for_release_file": "/claim/m5-t0/release-final", "wait_timeout_ms": 2400000,
                "claude_assistant_identity": True, "skill_usage_reported": True, "used_skills": [],
                "stdout": ZERO_USAGE}
    if harness == "claude" and "persona: reviewer" in prompt:
        return {"paid_call": False, "model": "claude-sonnet-5-5", "payload": {"findings": []},
                "claude_assistant_identity": True,
                "skill_usage_reported": True, "used_skills": [], "stdout": ZERO_USAGE}
    if harness == "claude" and "persona: builder" in prompt and "T0 coverage lane smoke claim" in prompt:
        return {
            "paid_call": False,
            "model": "claude-haiku-5-5",
            "claude_assistant_identity": True,
            "write_file": "m5-t0-coverage-result.txt",
            "write_content": "T0 coverage candidate\n",
            "git_actions": [["add", "m5-t0-coverage-result.txt"],
                            ["commit", "-m", "T0 coverage candidate"]],
            "skill_usage_reported": True,
            "used_skills": [],
            "stdout": ZERO_USAGE,
        }
    if harness == "claude" and "persona: builder" in prompt:
        return {
            "paid_call": False,
            "model": "claude-haiku-5-5",
            "claude_assistant_identity": True,
            "wait_for_release_file": ("/claim/m5-t0/release-final" if "T0 cohort claim 3" in prompt
                                      else "/claim/m5-t0/release"),
            "wait_timeout_ms": 2400000,
            "write_file": "m5-t0-result.txt",
            "write_content": "T0 fake candidate\n",
            "git_actions": [["add", "m5-t0-result.txt"], ["commit", "-m", "T0 fake candidate"]],
            "skill_usage_reported": True,
            "used_skills": [],
            "stdout": ZERO_USAGE,
        }
    return {"paid_call": False, "model": "gpt-6-luna", "payload": {}}


def plan_path_for_prompt(prompt: str) -> str | None:
    for index in range(1, 4):
        if f"T0 cohort claim {index}" in prompt:
            return f"/claim/m5-t0/plans/m5-t0-cohort-{index}.json"
    if "T0 coverage lane smoke claim" in prompt:
        return "/claim/m5-t0/plans/m5-t0-coverage.json"
    return None


def main(argv: list[str]) -> int:
    if len(argv) not in (1, 2):
        print("usage: harness.py HARNESS [PLAN.json]", file=sys.stderr)
        return 2
    value = scenario(argv[0], sys.stdin.read(), argv[1] if len(argv) == 2 else None)
    json.dump(value, sys.stdout, sort_keys=True, separators=(",", ":"))
    sys.stdout.write("\n")
    return 0


if __name__ == "__main__":
    raise SystemExit(main(sys.argv[1:]))
