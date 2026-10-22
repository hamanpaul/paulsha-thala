#!/usr/bin/env python3
"""Fake-only WP14 inputs and stage selection; no production state writes."""

import json
import os
from pathlib import Path
import re
import subprocess
import sys


def gate_inputs(source):
    gates = {name: json.loads((source / ('wp9-gate-' + name + '.json')).read_text())
             for name in ('unit', 'integration')}
    # Ship gates must name their implementation; otherwise live bootstrap rejects
    # the definition and every planner output pins an unresolved integration gate.
    gates['integration']['implementation_paths'] = ['gate.py', 'wp9_candidate.py']
    return gates


def inputs(source, short):
    claim = 'wp14-' + short
    submit = json.loads((source / 'wp9-submit.json').read_text())
    submit['claim'] = claim
    submit['spec'].update(id='spec-' + claim, goal='WP14_' + short.upper() + ' execution')
    submit['authorization']['max_concurrent_jobs_per_subscription'] = 4
    if short in ('main', 'cancel'):
        # C6 A depends only on Codex; B's local gate and C's Claude review must
        # keep progressing when A loses its sole executor.
        submit['authorization']['allowed_agent_models'] = [
            {'harness': 'codex', 'model': 'gpt-6-luna'}]
        submit['authorization']['independence'] = 'none'
    submit['budget'].update(id='budget-' + claim, owner={'claim': claim})
    plan = json.loads((source / 'wp9-plan.json').read_text())
    plan.update(claim=claim, id='plan-' + claim)
    return submit, plan


def scenario(prompt, harness, fixture, case):
    goal = re.search(r'^# Goal\nWP14_(MAIN|B|C|CANCEL) execution$', prompt, re.MULTILINE)
    assert goal, 'unrecognized WP14 goal in prompt'
    stage = re.search(r'^# Stage\npersona: (planner|builder|reviewer)\nstage: [^\n]+', prompt,
                      re.MULTILINE)
    assert stage, 'unrecognized WP14 stage in prompt'
    short, persona = goal[1].lower(), stage[1]
    model = 'claude-haiku-5-5' if harness == 'claude' else 'gpt-6-luna'
    result = dict(paid_call=False, model=model, skill_usage_reported=True, used_skills=[],
                  codex_rollout_models=[model], codex_thread_id='wp14-' + short,
                  claude_assistant_identity=True, payload={},
                  stdout='WP14 stdout complete\n', stderr='WP14 stderr complete\n')
    if persona == 'planner':
        result['payload'] = json.loads((fixture / (short + '-plan.json')).read_text())
    elif persona == 'builder':
        result.update(write_file='wp9-output.txt', write_content='WP9 candidate\n',
                      git_actions=[['add', 'wp9-output.txt'], ['commit', '-m', 'WP14 candidate']])
        if short in ('main', 'cancel'):
            result.update(wait_for_release_file=str(fixture / 'control/release'),
                          wait_timeout_ms=180000)
            if case == 'F-C6S3':
                result.update(stderr='config invalid\n', exit_code=101)
            elif case == 'F-C6S5':
                result.pop('wait_for_release_file')
                result['sleep_ms'] = 3000
    else:
        result['payload'] = {'findings': []}
        if short == 'c' and case in ('F-C6S3', 'F-C6S5'):
            # This must be a top-level scenario field: the image's fake harness
            # does not copy wait_for_release_file from launch_sequence entries.
            result.update(wait_for_release_file=str(fixture / 'control/c6-release'),
                          wait_timeout_ms=180000)
    return result


def launch(harness, case, fixture, executable, args):
    prompt = sys.stdin.read()
    value = scenario(prompt, harness, fixture, case)
    path = Path(os.environ['HOME']) / 'wp14-scenario.json'
    path.write_text(json.dumps(value))
    path.chmod(0o600)
    environment = dict(os.environ, THALA_FAKE_AS=harness, THALA_FAKE_SCENARIO=str(path))
    result = subprocess.run([executable, *args], input=prompt, text=True, env=environment,
                            check=False)
    # The fake's model knob emits real stream/rollout identity AND adds a legacy
    # payload identity hint. Plan denies unknown fields; retain identity only in
    # its actual collection channel, as production harness prompts require.
    payload = Path(os.environ['HOME']) / 'payload.json'
    if payload.is_file():
        value = json.loads(payload.read_text())
        value.pop('observed_agent_model', None)
        payload.write_text(json.dumps(value))
    return result.returncode


if __name__ == '__main__':
    if sys.argv[1] == 'inputs':
        print(json.dumps(inputs(Path(sys.argv[2]), sys.argv[3])))
    elif sys.argv[1] == 'gates':
        print(json.dumps(gate_inputs(Path(sys.argv[2]))))
    else:
        assert sys.argv[1] == 'launch', sys.argv
        sys.exit(launch(sys.argv[2], sys.argv[3], Path(sys.argv[4]), sys.argv[5], sys.argv[6:]))
