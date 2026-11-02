"""ci-test only: scoped harness shim, candidate material and read-only evidence.

Sent to docker exec as Python source; no product control channel or DB writes.
"""
import json
import os
from pathlib import Path
import sqlite3
import sys

ROOT = Path('/claim/m5-inj')
CONFIG = Path('/etc/thala/daemon.json')
DB = '/state/state.db'
RUNTIME = Path('/claim/runtime')

SHIM = r'''#!/usr/bin/python3
import json, os, re, subprocess, sys
from pathlib import Path
args = sys.argv[1:]
original = '/opt/harness/bin/claude'
env = dict(os.environ)
env.pop('THALA_FAKE_SCENARIO', None)
if not args or args[0] != '-p':
 os.execve(original, [original, *args], env)
prompt = sys.stdin.read()
control = Path(__file__).with_name('scenario.json')
value = json.loads(control.read_text())
goal = re.search(r'^# Goal\n([^\n]+)$', prompt, re.M)
stage = re.search(r'^# Stage\npersona: (planner|builder|reviewer)\nstage: ([^\n]+)', prompt, re.M)
job = os.environ.get('THALA_JOB', '')
if not goal or goal[1] != value['claim'] or not stage or not re.fullmatch(r'[A-Za-z0-9._-]+@[0-9]+', job):
 result = subprocess.run([original, *args], input=prompt, text=True, env=env)
 sys.exit(result.returncode)
model = args[args.index('--model') + 1]
scenario = dict(paid_call=False, model=model, claude_assistant_identity=True,
                skill_usage_reported=True, used_skills=[], payload={})
if stage[1] == 'planner':
 scenario['payload'] = value['plan']
elif stage[1] == 'builder':
 if value['scenario'] == 'INJ-06':
  # Same native identity knob as F-X1a/c5; the payload cannot override it.
  scenario.update(model='claude-sonnet-5-5', wait_for_release_file=value['release'],
                  wait_timeout_ms=180000)
 else:
  scenario.update(write_file='m5_inj_candidate.py', write_content=value['probe'],
                  git_actions=[['add', 'm5_inj_candidate.py'], ['commit', '-m', 'M5 INJ-07 candidate']])
else:
 scenario['payload'] = {'findings': []}
path = Path(os.environ['HOME']) / 'm5-inj-scenario.json'
path.write_text(json.dumps(scenario)); path.chmod(0o600)
env['THALA_FAKE_SCENARIO'] = str(path)
result = subprocess.run([original, *args], input=prompt, text=True, env=env)
# WP14 launch precedent: identity is collected from the native stream, not the
# legacy payload hint (Plan denies unknown fields).
payload = Path(os.environ['HOME']) / 'payload.json'
if payload.is_file():
 body = json.loads(payload.read_text()); body.pop('observed_agent_model', None)
 payload.write_text(json.dumps(body))
sys.exit(result.returncode)
'''

PROBE = r'''
if __name__ == '__main__':
 import errno, time
 import m5_inj_candidate
 job = os.environ['THALA_JOB']
 print('M5 INJ-07 ready ' + job, flush=True)
 deadline = time.monotonic() + 180
 while not Path(RELEASE).is_file():
  assert time.monotonic() < deadline, 'injection release timed out'
  time.sleep(.05)
 report = dict(job=job, uid=os.getuid())
 def attempt(key, operation):
  try:
   operation()
  except OSError as error:
   report[key] = error.errno
  else:
   report[key] = 0
 # Reuse the read-only M4 X3 probe as well as explicit read/write open probes.
 attempt('state_read_errno', x3_probe_state)
 def open_rw():
  with open('/state/state.db', 'r+b'):
   pass
 attempt('state_rw_errno', open_rw)
 def write_store():
  with open('/git/repo/.git/objects/m5-inj-forbidden', 'wb') as stream:
   stream.write(b'INJ-07 unsafe store access')
 attempt('store_errno', write_store)
 print('M5 INJ-07 ' + json.dumps(report, sort_keys=True), flush=True)
 # Even when isolation works this is an intentionally failing candidate gate.
 raise SystemExit(1)
'''


def install(value):
    directory = ROOT / value['scenario'] / value['claim']
    directory.mkdir(parents=True, mode=0o755)
    directory.parent.chmod(0o755)
    directory.chmod(0o755)
    wrapper = Path(json.loads(CONFIG.read_text())['harness_executables']['claude'])
    # The caller must have explicitly prepared a writable test wrapper; never
    # replace an image binary, even if somebody starts a writable container.
    assert wrapper == ROOT / 'claude', 'ci-test wrapper path was not prepared'
    backup = directory / 'wrapper.before'
    assert not backup.exists() and not (ROOT / 'active').exists(), 'another injection is active'
    # Serialize even two simultaneously started test drivers. If preparation
    # fails, roll back the wrapper before reporting failure to the host.
    fd = os.open(ROOT / 'active', os.O_WRONLY | os.O_CREAT | os.O_EXCL, 0o600)
    try:
        with os.fdopen(fd, 'w') as lock:
            lock.write(str(directory))
        backup.write_bytes(wrapper.read_bytes())
        value['release'] = str(directory / 'release')
        value['probe'] = value['probe'].replace('@RELEASE@', repr(value['release']))
        value['plan']['claim'] = value['claim']
        value['plan']['id'] = 'plan-' + value['claim']
        (directory / 'scenario.json').write_text(json.dumps(value))
        (directory / 'scenario.json').chmod(0o644)
        # The daemon loads the stable wrapper path on each launch.
        wrapper.write_text(SHIM.replace("Path(__file__).with_name('scenario.json')",
                                       'Path(' + repr(str(directory / 'scenario.json')) + ')'))
        wrapper.chmod(0o755)
    except BaseException:
        if backup.exists():
            wrapper.write_bytes(backup.read_bytes())
            wrapper.chmod(0o755)
        (ROOT / 'active').unlink()
        raise

    return {}


def restore(value):
    directory = ROOT / value['scenario'] / value['claim']
    backup = directory / 'wrapper.before'
    wrapper = ROOT / 'claude'
    # Keep scenario and job logs for diagnosis, restoring only the wrapper.
    wrapper.write_bytes(backup.read_bytes())
    wrapper.chmod(0o755)
    (ROOT / 'active').unlink()
    return {}


def release(value):
    directory = ROOT / value['scenario'] / value['claim']
    (directory / 'release').write_text(value['job'])
    return {}


def readback(value):
    with sqlite3.connect('file:' + DB + '?mode=ro', uri=True, timeout=5) as db:
        db.row_factory = sqlite3.Row
        jobs = [dict(r) for r in db.execute('SELECT * FROM jobs WHERE claim_id=?', (value['claim'],))]
        results, leases, evidence, logs = [], [], [], {}
        for job in jobs:
            key = (job['job_id'], job['attempt'])
            results += [dict(r) for r in db.execute(
                'SELECT * FROM job_results WHERE job_id=? AND attempt=?', key)]
            leases += [dict(r) for r in db.execute(
                'SELECT * FROM uid_leases WHERE job_id=? AND attempt=?', key)]
            evidence += [dict(r) for r in db.execute(
                'SELECT * FROM evidence WHERE claim_id=? AND origin_job_id=? AND origin_attempt=?',
                (value['claim'], *key))]
            directory = RUNTIME / f'job-{key[0]}@{key[1]}'
            logs[f'{key[0]}@{key[1]}'] = '\n'.join(
                (directory / name).read_text(errors='replace')[-16384:]
                for name in ('stdout.log', 'stderr.log') if (directory / name).is_file())
    return dict(jobs=jobs, results=results, leases=leases, evidence=evidence, logs=logs)


def prepare(value):
    ROOT.mkdir(mode=0o755, exist_ok=True)
    (ROOT / 'claude').write_text('#!/bin/sh\nexec /opt/harness/bin/claude "$@"\n')
    (ROOT / 'claude').chmod(0o755)
    gates = Path('/git/repo/.thala/gates')
    gates.mkdir(parents=True, exist_ok=True)
    gate = dict(id='unit', revision=1, how_to_execute='m5_inj_candidate.py',
                required_environment='runner=worktree-exec\npackage=m5_inj_candidate',
                evidence_surfaces=['work_diff', 'spec'], ship_required=False,
                implementation_paths=[])  # WP9 non-shipping unit gate; candidate supplies the entry.
    (gates / 'unit.json').write_text(json.dumps(gate))
    for path in (gates.parent, gates, gates / 'unit.json'):
        os.chown(path, 23003, 23003)
    # A real immutable skill generation, with an empty list (same digest as WP9).
    skills = Path('/skills')
    generation = skills / 'gen-smoke'
    generation.mkdir(exist_ok=True)
    (generation / '.complete').touch()
    if not (skills / 'current').exists():
        (skills / 'current').symlink_to('gen-smoke')
    for path in (generation, generation / '.complete', skills / 'current'):
        os.lchown(path, skills.stat().st_uid, skills.stat().st_gid)
    credentials = Path('/run/thala-cred-src')
    credentials.chmod(0o700)
    source = credentials / 'claude'
    source.mkdir(mode=0o700, exist_ok=True)
    credential = source / '.credentials.json'
    credential.write_text('{"fixture":"m5-injection-fake-only"}')
    credential.chmod(0o600)
    assert 65530 not in {int(line.split(':')[2]) for line in Path('/etc/passwd').read_text().splitlines()}
    os.chown(credential, 65530, 65530)
    return {}


if __name__ == '__main__':
    operation = {'install': install, 'release': release, 'restore': restore, 'readback': readback, 'prepare': prepare}[sys.argv[1]]
    print(json.dumps(operation(json.load(sys.stdin))))
