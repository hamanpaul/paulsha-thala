"""INJ-05: job-local configured API profile corruption, real WP9 validation, no store writes.

Only the final pi endpoint is replaced (WP9 wiring fixture precedent). Both
wrappers and all credentials live in disposable ci-test volumes.
"""
import json
import os
from pathlib import Path
import re
import sqlite3
import sys

ROOT = Path('/claim/m5-inj')
CONFIG = Path('/etc/thala/daemon.json')
DB = '/state/state.db'


def material(value):
    scope = {'__name__': 'm5_provider_material'}
    exec(compile(value['material_source'], 'm5-injection-material', 'exec'), scope)
    return scope


def _expand_multi_claim_shim(shim):
    marker = "and goal[1] == value['claim'])"
    if shim.count(marker) != 1:
        raise AssertionError('provider fixture Claude claim guard changed')
    return shim.replace(marker, "and goal[1] in value['plans'])")


PI_SHIM = r'''#!/usr/bin/python3
import json, os, re, subprocess, sys, time
from pathlib import Path
original = '/opt/harness/bin/pi'
args = sys.argv[1:]
env = dict(os.environ)
env.pop('THALA_FAKE_SCENARIO', None)
if '--mode' not in args:
 os.execve(original, [original, *args], env)
prompt = sys.stdin.read()
value = json.loads(Path(@SCENARIO@).read_text())
goal = re.search(r'^# Goal\n([^\n]+)$', prompt, re.M)
stage = re.search(r'^# Stage\npersona: (planner|builder|reviewer)\nstage: ([^\n]+)', prompt, re.M)
job = os.environ.get('THALA_JOB', '')
if (not goal or goal[1] != value['claim'] or not stage
    or not re.fullmatch(r'[A-Za-z0-9._-]+@[0-9]+', job)
    or '--provider' not in args or args[args.index('--provider')+1] != value['pi_profile']['endpoint'].replace('_','-')
    or '--model' not in args or args[args.index('--model')+1] != value['pi_model']):
 result = subprocess.run([original,*args],input=prompt,text=True,env=env)
 sys.exit(result.returncode)
scenario = dict(paid_call=False, model=value['pi_model'], skill_usage_reported=True,
                used_skills=[], payload=value['plans'][value['claim']] if stage[1]=='planner' else {})
path = Path(os.environ['HOME']) / 'm5-inj-scenario.json'
path.write_text(json.dumps(scenario)); path.chmod(0o600)
env['THALA_FAKE_SCENARIO'] = str(path)
validator = str(Path(@SCENARIO@).parent / 'pi-validate')
# Establish actual model/usage through the fake native stream while the granted
# key is still valid, before holding this exact running job for corruption.
result = subprocess.run([validator,*args], input=prompt, text=True, env=env)
payload = Path(os.environ['HOME']) / 'payload.json'
if payload.is_file():
 body=json.loads(payload.read_text()); body.pop('observed_agent_model',None)
 payload.write_text(json.dumps(body))
if result.returncode or stage[1] != 'builder':
 sys.exit(result.returncode)
print('M5 INJ-05 ready '+job,flush=True)
deadline=time.monotonic()+600
while not Path(value['release']).is_file():
 assert time.monotonic()<deadline, 'provider injection timed out'
 time.sleep(.05)
assert json.loads(Path(value['release']).read_text())['job']==job
# The unchanged WP9 validation must reject the corrupted job-local key. Never
# synthesize the config-invalid message or the exit code in this shim.
result=subprocess.run([validator,*args],input=prompt,text=True,env=env)
if result.returncode==78:
 print('M5 INJ-05 corrupt '+job,flush=True)
sys.exit(result.returncode)
'''


def prepare(value):
    material(value)['prepare'](value)
    wrapper = ROOT / 'pi'
    wrapper.write_text('#!/bin/sh\nexec /opt/harness/bin/pi "$@"\n')
    wrapper.chmod(0o755)
    key = Path('/run/thala-cred-src') / value['pi_profile']['key_file']
    key.parent.mkdir(mode=0o700, exist_ok=True)
    key.write_text('fixture-provider-key-00000001' if value['pi_profile']['endpoint'] == 'anthropic' else '{"type":"service_account","project_id":"m5-fake"}')
    key.chmod(0o600)
    os.chown(key, 65530, 65530)
    return {}


def install(value):
    support = material(value)
    support['SHIM'] = _expand_multi_claim_shim(support['SHIM']).replace(
        "model = args[args.index('--model') + 1]",
        "value['plan'] = value['plans'][goal[1]]\nmodel = args[args.index('--model') + 1]").replace(
        "elif stage[1] == 'builder':",
        "elif stage[1] == 'builder':\n"
        " print('M5 INJ-05 ready '+job,flush=True)\n"
        " scenario.update(wait_for_release_file=value['control_release'],wait_timeout_ms=600000)")
    assert json.loads(CONFIG.read_text())['harness_executables']['pi'] == str(ROOT / 'pi')
    endpoint = 'exec "${harness_root%/*}/node/bin/node" "$harness_root/node_modules/@earendil-works/pi-coding-agent/dist/bundle/cli.js" "$@"'
    assert value['wrapper_source'].count(endpoint) == 1, 'WP9 wrapper endpoint changed'
    validator = value['wrapper_source'].replace(endpoint, 'exec /opt/harness/bin/pi "$@"')
    directory = ROOT / value['scenario'] / value['claim']
    value['control_release'] = str(directory / 'control-release')
    support['install'](value)  # existing exclusive injection lock and rollback
    try:
        (directory / 'pi.before').write_bytes((ROOT / 'pi').read_bytes())
        (directory / 'pi-validate').write_text(validator)
        (directory / 'pi-validate').chmod(0o555)
        (ROOT / 'pi').write_text(PI_SHIM.replace('@SCENARIO@', repr(str(directory / 'scenario.json'))))
        (ROOT / 'pi').chmod(0o755)
    except BaseException:
        restore(value)
        raise
    return {}


def restore(value):
    directory = ROOT / value['scenario'] / value['claim']
    backup = directory / 'pi.before'
    if backup.exists():
        (ROOT / 'pi').write_bytes(backup.read_bytes())
        (ROOT / 'pi').chmod(0o755)
    return material(value)['restore'](value)


def readback(value):
    support = material(value)
    members = []
    with sqlite3.connect('file:'+DB+'?mode=ro',uri=True,timeout=5) as db:
        db.row_factory=sqlite3.Row
        for claim in (value['claim'],value['control']):
            data=support['readback'](dict(value,claim=claim))
            row=db.execute('SELECT c.closure_kind,c.target_branch,l.lane_id FROM claims c LEFT JOIN claim_lanes l '
                           'ON l.claim_id=c.claim_id WHERE c.claim_id=?',(claim,)).fetchone()
            data.update(claim=claim,closed=row['closure_kind'] is not None if row else None,
                        target=row['target_branch'] if row else None,lane=row['lane_id'] if row else None)
            data['api']=[dict(r) for r in db.execute('SELECT a.* FROM job_api_reservations a JOIN jobs j '
                          'ON a.job_id=j.job_id AND a.attempt=j.attempt WHERE j.claim_id=?',(claim,))]
            members.append(data)
    return dict(members=members)


def corrupt(value):
    assert re.fullmatch(r'[A-Za-z0-9._-]+@[0-9]+',value['job'])
    own=readback(value)['members'][0]
    jobs=[j for j in own['jobs'] if f"{j['job_id']}@{j['attempt']}"==value['job']]
    assert len(jobs)==1 and jobs[0]['state']=='launched' and jobs[0]['persona']=='builder'
    assert (jobs[0]['agent_harness'],jobs[0]['agent_model'])==('pi',value['pi_model'])
    assert any(f"{r['job_id']}@{r['attempt']}"==value['job'] and r['profile']==value['pi_profile']['profile'] for r in own['api'])
    config=json.loads(CONFIG.read_text())
    home=Path(config['paths']['job_home_root']) / value['job']
    key=home / value['pi_profile']['key_file']
    assert not home.is_symlink() and not key.parent.is_symlink() and not key.is_symlink() and key.is_file()
    assert key.stat().st_size > 0, 'key was not valid before injection'
    # Only the granted copy for this job changes. Shared cache, profile and
    # source key stay valid, so discovery and other providers remain available.
    if value['pi_profile']['endpoint'] == 'anthropic':
        # Anthropic preserves its existing key handling. Its workspace header has
        # a real offline configuration validator; corrupt only this job's copy.
        workspace = home / 'pi/workspace-id'
        assert not workspace.is_symlink() and (not workspace.exists() or workspace.is_file())
        workspace.write_text('invalid workspace id')
    else:
        key.write_text('invalid key with spaces')
    return material(value)['release'](value)


def release_control(value):
    directory=ROOT / value['scenario'] / value['claim']
    (directory / 'control-release').write_text(json.dumps(value))
    return {}


if __name__ == '__main__':
    operations={'prepare':prepare,'install':install,'restore':restore,'readback':readback,
                'corrupt':corrupt,'release-control':release_control}
    print(json.dumps(operations[sys.argv[1]](json.load(sys.stdin))))
