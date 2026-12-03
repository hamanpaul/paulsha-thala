"""ci-test only: scoped harness shim, candidate material and read-only evidence.

Sent to docker exec as Python source; no product control channel or DB writes.
"""
import json
import os
from pathlib import Path
import sqlite3
import re
import signal
import subprocess
import shutil
import time
import sys

ROOT = Path('/claim/m5-inj')
REPO = Path('/git/repo')
CORE_ARGS = dict(user=23003, group=23003, extra_groups=[])
CONFIG = Path('/etc/thala/daemon.json')
DB = '/state/state.db'
RUNTIME = Path('/claim/runtime')
STATE = Path('/state')
CANDIDATE_TEST = Path('/claim/candidate-test')

PI_SHIM = '''#!/usr/bin/python3
import json, os, re, sys
from pathlib import Path
args = sys.argv[1:]
original = '/opt/harness/bin/pi'
if '--mode' not in args:
    os.execve(original, [original, *args], dict(os.environ))
prompt = sys.stdin.read()
stage = re.search(r'^# Stage\\npersona: (planner|builder|reviewer)\\nstage: ([^\\n]+)', prompt, re.M)
if not stage:
    raise SystemExit(2)
payload = {'findings': []} if stage[1] == 'reviewer' else {}
if stage[1] == 'reviewer':
    (Path(os.environ['HOME']) / 'payload.json').write_text(json.dumps(payload))
message = {'role': 'assistant', 'provider': 'google-vertex', 'model': 'gemini-4-argon',
           'content': [{'type': 'text', 'text': json.dumps(payload)}],
           'usage': {'input': 17, 'output': 13, 'cacheRead': 0, 'cacheWrite': 0, 'totalTokens': 30}}
print(json.dumps({'type': 'session', 'id': 'm5-inj-fake'}), flush=True)
print(json.dumps({'type': 'message_end', 'message': message}), flush=True)
'''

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
stage = re.search(r'^# Stage\npersona: (planner|builder|reviewer)\nstage: ([^\n]+)', prompt, re.M)
goal = re.search(r'^# Goal\n([^\n]+)', prompt, re.M)
job = os.environ.get('THALA_JOB', '')
job_ref = re.fullmatch(r'j-[0-9a-f]{16}@[0-9]+', job)
claim_matches = (stage is not None and goal is not None and job_ref is not None
                 and goal[1] == value['claim'])
if not claim_matches:
 result = subprocess.run([original, *args], input=prompt, text=True, env=env)
 sys.exit(result.returncode)
model = args[args.index('--model') + 1]
scenario = dict(paid_call=False, model=model, claude_assistant_identity=True,
                skill_usage_reported=True, used_skills=[], payload={},
                stdout=json.dumps({'type': 'result', 'usage': {
                    'input_tokens': 1, 'output_tokens': 1,
                    'cache_read_input_tokens': 0, 'cache_creation_input_tokens': 0}}))
if stage[1] == 'planner':
 scenario['payload'] = value['plan']
elif stage[1] == 'builder':
 if value['scenario'] == 'INJ-06':
  # Same native identity knob as F-X1a/c5; the payload cannot override it.
  scenario.update(model='claude-sonnet-5-5', wait_for_release_file=value['release'],
                  wait_timeout_ms=180000)
 else:
  scenario.update(write_file='m5_inj_candidate.py', write_content=value['probe'],
                  git_actions=[['add', 'm5_inj_candidate.py'], ['commit', '-m', 'M5 injection candidate']])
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
    (directory / 'release').write_text(json.dumps(value))
    return {}


def readback(value):
    with sqlite3.connect('file:' + DB + '?mode=ro', uri=True, timeout=5) as db:
        db.row_factory = sqlite3.Row
        closure = db.execute('SELECT closure_kind FROM claims WHERE claim_id=?',
                             (value['claim'],)).fetchone()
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
            if value['scenario'] == 'INJ-08' and (job.get('agent_harness'), job.get('agent_model')) == ('local', 'gate'):
                ready_path = CANDIDATE_TEST / f'{key[0]}@{key[1]}' / 'home' / 'm5-inj08-ready.json'
                try:
                    ready = json.loads(ready_path.read_text())
                except (OSError, ValueError):
                    ready = None
                if (isinstance(ready, dict) and ready.get('job') == f'{key[0]}@{key[1]}'
                        and ready.get('candidate_build') == job.get('expected_build_id')
                        and re.fullmatch(r'[0-9a-f]{64}', ready.get('candidate_build') or '')):
                    logs[f'{key[0]}@{key[1]}'] += f'\nM5 INJ-08 ready {key[0]}@{key[1]}'
            if value['scenario'] == 'INJ-10' and (job.get('agent_harness'), job.get('agent_model')) == ('local', 'gate'):
                ready_path = CANDIDATE_TEST / f'{key[0]}@{key[1]}' / 'home' / 'm5-inj10-ready.json'
                try:
                    ready = json.loads(ready_path.read_text())
                except (OSError, ValueError):
                    ready = None
                if (isinstance(ready, dict) and ready.get('job') == f'{key[0]}@{key[1]}'
                        and ready.get('first_scan_clean') is True):
                    logs[f'{key[0]}@{key[1]}'] += f'\nM5 INJ-10 ready {key[0]}@{key[1]}'
        has_candidate_refs = db.execute(
            "SELECT 1 FROM sqlite_master WHERE type='table' AND name='candidate_refs'"
        ).fetchone() is not None
        extra = {'candidate_refs': [dict(r) for r in db.execute(
            'SELECT ref_name, claim_id, candidate_id, recycled_by FROM candidate_refs WHERE claim_id=?',
            (value['claim'],))] if has_candidate_refs else []}
        has_candidates = db.execute(
            "SELECT 1 FROM sqlite_master WHERE type='table' AND name='candidates'"
        ).fetchone() is not None
        extra['candidates'] = [dict(r) for r in db.execute(
            'SELECT candidate_id, claim_id, kind, spec_version, accepted_seq, accepted_job_id, '
            'accepted_attempt FROM candidates WHERE claim_id=? ORDER BY created_seq',
            (value['claim'],))] if has_candidates else []
        if value['scenario'] in ('INJ-08', 'INJ-10'):
            for table in ('ship_candidates', 'git_operations'):
                extra[table] = [dict(r) for r in db.execute('SELECT * FROM ' + table + ' WHERE claim_id=?',
                                                           (value['claim'],))]
    return dict(closed=bool(closure and closure['closure_kind'] is not None), jobs=jobs,
                results=results, leases=leases, evidence=evidence, logs=logs, **extra)


def git(*args):
    git_env = dict(os.environ, HOME='/tmp', GIT_CONFIG_NOSYSTEM='1',
                  GIT_CONFIG_GLOBAL='/dev/null', GIT_AUTHOR_NAME='Fixture',
                  GIT_AUTHOR_EMAIL='fixture@example.invalid',
                  GIT_COMMITTER_NAME='Fixture', GIT_COMMITTER_EMAIL='fixture@example.invalid')
    result = subprocess.run(['/usr/bin/git', '-c', 'safe.directory=*', '-C', str(REPO),
                            *args], env=git_env, text=True, capture_output=True,
                            check=False, timeout=10, **CORE_ARGS)
    if result.returncode:
        raise RuntimeError('fixture gate commit failed: ' + result.stderr[-500:])
    return result.stdout.strip()


def prepare_gates():
    # R35: frozen trial/inject refs retain the RC tree; only main advances
    # until seed_gate installs this fixture's gate on the injection target.
    inherited = git('ls-files', '--', ':(glob).thala/gates/*.json')
    if inherited:
        git('rm', '-q', '--', ':(glob).thala/gates/*.json')
        git('commit', '-q', '-m', 'M5 remove inherited RC gates')
    gates = REPO / '.thala/gates'
    gates.mkdir(parents=True, exist_ok=True)
    gate = dict(id='unit', revision=1, how_to_execute='m5_inj_candidate.py',
                required_environment='runner=worktree-exec\npackage=m5_inj_candidate',
                evidence_surfaces=['work_diff', 'spec'], ship_required=False,
                implementation_paths=[])  # WP9 non-shipping unit gate; candidate supplies the entry.
    (gates / 'unit.json').write_text(json.dumps(gate))
    for path in (gates.parent, gates, gates / 'unit.json'):
        os.chown(path, 23003, 23003)


def prepare(value):
    ROOT.mkdir(mode=0o755, exist_ok=True)
    (ROOT / 'claude').write_text('#!/bin/sh\nexec /opt/harness/bin/claude "$@"\n')
    (ROOT / 'claude').chmod(0o755)
    (ROOT / 'pi').write_text(PI_SHIM)
    (ROOT / 'pi').chmod(0o755)
    discovery = {'paid_call': False, 'login_status': 'Logged in',
                 'claude_login_status': '{"loggedIn":true}',
                 'claude_quota_output': 'available', 'pi_quota_output': 'available'}
    discovery_path = ROOT / 'discovery.json'
    discovery_path.write_text(json.dumps(discovery))
    discovery_path.chmod(0o644)
    prepare_gates()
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
    pi = credentials / 'pi'
    pi.mkdir(mode=0o700, exist_ok=True)
    for name, content in (('key', '{"fixture":"m5-injection-fake-only"}'),
                          ('vertex-key', '{"type":"service_account","project_id":"m5-fake"}')):
        path = pi / name
        path.write_text(content)
        path.chmod(0o600)
        os.chown(path, 65530, 65530)
    pi_shim = ROOT / 'pi'
    pi_shim.write_text(PI_SHIM)
    pi_shim.chmod(0o755)
    source = credentials / 'claude'
    source.mkdir(mode=0o700, exist_ok=True)
    credential = source / '.credentials.json'
    credential.write_text('{"fixture":"m5-injection-fake-only"}')
    credential.chmod(0o600)
    assert 65530 not in {int(line.split(':')[2]) for line in Path('/etc/passwd').read_text().splitlines()}
    os.chown(credential, 65530, 65530)
    return {}


def seed_gate(value):
    # The fake freeze requires trial and inject to share the untouched image
    # source tree. Add the gate only after freeze generation, then move the
    # injection target to the commit that supplies its pinned gate.
    git('add', '.thala/gates/unit.json')
    git('commit', '-q', '-m', 'M5 injection unit gate')
    head = git('rev-parse', 'HEAD')
    git('update-ref', 'refs/heads/m5-inject', head)
    return {'gate_commit': head}


# The new build is compiled only in ci-test. All state here is observation;
# install/promote/rollback go through the existing product CLI on the host.
def build_info(value):
    binary = '/usr/local/libexec/m5-inj-core'
    manifest = json.loads(subprocess.check_output([binary, '--release-manifest']))
    info = json.loads(subprocess.check_output([binary, '--build-info']))
    runtime = json.loads((STATE / 'core-runtime.json').read_text())
    source = ROOT / value['scenario'] / value['claim'] / 'thala-core'
    shutil.copyfile(binary, source)
    source.chmod(0o555)
    return dict(path=str(source), source_tree=info['source_tree'], release=manifest['release'],
                sha256=manifest['binary_sha256'], build=manifest['source_tree'], previous_build=runtime['build'])


def pause(value):
    exec(value['pause_source'], globals())  # exact F-CT7 implementation, sent by the driver
    pid = pause_core(str(CONFIG))
    try:
        (ROOT / value['scenario'] / value['claim'] / 'paused-pid').write_text(str(pid))
    except BaseException:
        os.kill(pid, signal.SIGCONT)
        raise
    return dict(pid=pid)


def resume(value):
    path = ROOT / value['scenario'] / value['claim'] / 'paused-pid'
    pid = int(path.read_text())
    current = json.loads((STATE / 'core-runtime.json').read_text())
    assert current['pid'] == pid, 'Core identity changed while paused'
    os.kill(pid, signal.SIGCONT)
    path.unlink()
    return {}


def build_state(value):
    runtime = json.loads((STATE / 'core-runtime.json').read_text())
    with sqlite3.connect('file:' + DB + '?mode=ro', uri=True) as db:
        row = db.execute('SELECT state FROM release_promotions ORDER BY requested_seq DESC LIMIT 1').fetchone()
        closed = db.execute("SELECT count(*) FROM dispatch_gates WHERE closed_seq IS NULL AND reason='release_switch'").fetchone()[0]
    return dict(build=runtime['build'], healthy=bool(row and row[0] == 'healthy' and not closed))


BUILD_PROBE = r'''import hashlib, json, os, shutil, subprocess, time
from pathlib import Path
RELEASE = @RELEASE@
if __name__ == '__main__':
 job = os.environ['THALA_JOB']
 ready_path = Path(os.environ['HOME']) / 'm5-inj08-ready.json'
 print('M5 INJ-08 probe entry', flush=True)
 import m5_inj_candidate
 print('M5 INJ-08 package loaded', flush=True)
 print('M5 INJ-08 tree lookup', flush=True)
 tree = subprocess.check_output(['git', 'rev-parse', 'HEAD^{tree}'], text=True).strip()
 candidate_build = hashlib.sha256(json.dumps(['git-tree', tree], separators=(',', ':')).encode()).hexdigest()
 print('M5 INJ-08 tree resolved', flush=True)
 ready_path.write_text(json.dumps(dict(job=job, candidate_build=candidate_build)))
 print('M5 INJ-08 ready ' + job, flush=True)
 deadline = time.monotonic() + 180
 while not Path(RELEASE).is_file():
  assert time.monotonic() < deadline, 'build injection timed out'
  time.sleep(.05)
 value = json.loads(Path(RELEASE).read_text())
 assert value['job'] == job
 # Execute the newly promoted Core in place of this attempt's candidate
 # artifact. It is only a --build-info probe, never a second Core daemon. The
 # trusted wrapper must observe the changed executed artifact and refuse to
 # attribute its successful exit to the original candidate tree (#1302).
 artifact = Path(__file__).resolve()
 shutil.copyfile(value['replacement'], artifact)
 artifact.chmod(0o755)
 observed = json.loads(subprocess.check_output([str(artifact), '--build-info'], timeout=10))
 actual = hashlib.sha256(json.dumps(['git-tree', observed['source_tree']], separators=(',', ':')).encode()).hexdigest()
 assert actual == value['build'] and actual != candidate_build
 print('M5 INJ-08 ' + json.dumps(dict(job=job, candidate_build=candidate_build,
                                    core_build=actual)), flush=True)
'''

FENCE_PROBE = r'''import json, os, resource, signal, subprocess, tempfile, time
from pathlib import Path
RELEASE = @RELEASE@
if __name__ == '__main__':
 resource.setrlimit(resource.RLIMIT_CORE, (0, 0))
 import m5_inj_candidate
 job = os.environ['THALA_JOB']
 home = Path(os.environ['HOME']).resolve(strict=True)
 root = Path(tempfile.mkdtemp(prefix='m5-fixture-legacy-', dir=home))
 legacy, state = root / 'legacy', root / 'installer'
 state.mkdir()
 log = root / 'ctl.jsonl'
 ctl = root / 'ctl'
 # Only the two read-only prerequisite probes are supported. Any attempt to
 # install, delete, submit or contact a host service fails and remains in log.
 import shlex
 quoted_log = shlex.quote(str(log))
 ctl.write_text("#!/bin/sh\nset -eu\n"
                + 'if [ "$#" = 2 ] && [ "$1" = volume-key ] && [ "$2" = --help ]; then\n'
                + " printf '%s\\n' '[\"volume-key\",\"--help\"]' >> " + quoted_log + "\n"
                + " echo volume_set=fixture\n"
                + 'elif [ "$#" = 2 ] && [ "$1" = exec ] && [ "$2" = --help ]; then\n'
                + " printf '%s\\n' '[\"exec\",\"--help\"]' >> " + quoted_log + "\n"
                + " echo 'admin claims; submit --smoke --claim-id'\n"
                + "else\n printf '%s\\n' '\"unexpected command\"' >> " + quoted_log + "\n exit 90\nfi\n")
 ctl.chmod(0o700)
 env = dict(PATH='/usr/bin:/bin', HOME=str(home), THALA_CTL=str(ctl), THALA_INSTALLER_STATE=str(state))
 fake = '/usr/local/libexec/thala-fake-legacy'
 installer = '/opt/thala/bin/thala-installer'
 def run(args, environment=env):
  result = subprocess.run(args, env=environment, cwd=root, capture_output=True, text=True, timeout=30)
  print(result.stdout + result.stderr, end='', flush=True)
  return result.returncode
 assert run([fake, '--root', str(legacy), 'init']) == 0
 assert json.loads((legacy / 'fixture.json').read_text()) == 'thala-fake-legacy-v1'
 # F-C9-2: freeze precisely after first scan, before establishing the fence.
 initial_rc = run([installer, 'run', '--legacy', 'fixture', '--legacy-root', str(legacy)],
                  dict(env, THALA_INSTALLER_KILL_SEQ='5'))
 assert initial_rc == -signal.SIGABRT, initial_rc
 initial = json.loads((state / 'journal.json').read_text())
 assert initial['step'] == 'establish_fence' and initial['journal_seq'] == 5, initial
 assert initial['first_scan']['non_terminal_claims'] == [] and not (legacy / 'fence').exists()
 assert all(initial['first_scan'][k] == 0 for k in ('active_attempts', 'pending_effects'))
 assert initial['first_scan']['live_writers'] == []
 assert initial['target']['root'] == str(legacy)
 ready_path = home / 'm5-inj10-ready.json'
 ready_path.write_text(json.dumps(dict(job=job, first_scan_clean=True)))
 print('M5 INJ-10 ready ' + job, flush=True)
 deadline = time.monotonic() + 180
 while not Path(RELEASE).is_file():
  assert time.monotonic() < deadline, 'fence injection timed out'
  time.sleep(.05)
 assert json.loads(Path(RELEASE).read_text())['job'] == job
 mutation_rc = run([fake, '--root', str(legacy), 'mutate', '--surface', 'intake'])
 before = (legacy / 'state/authority.json').read_bytes()
 resume_rc = run([installer, 'resume', '--recover', '--legacy-root', str(legacy)])
 final = json.loads((state / 'journal.json').read_text())
 assert final['target']['root'] == str(legacy)
 assert final['fence']['state'] == 'established' and final['fence']['legacy_stopped']
 calls = [json.loads(line) for line in log.read_text().splitlines()]
 expected = [['volume-key', '--help'], ['exec', '--help']] * 2
 report = dict(job=job, fixture_only=legacy.is_relative_to(home), first_scan_clean=True,
               mutation_rc=mutation_rc, resume_rc=resume_rc, stopped=final['stopped'],
               second_scan_claims=(final.get('post_shutdown_scan') or {}).get('non_terminal_claims'),
               deletion_started=final['deletion_started'], ctl_calls=calls,
               preserved=(legacy / 'state/authority.json').read_bytes() == before
                 and (legacy / 'workspace/keep').read_bytes() == b'legacy workspace')
 print('M5 INJ-10 ' + json.dumps(report), flush=True)
 assert (mutation_rc, resume_rc, final['stopped'], final['deletion_started']) == (0, 3, 'non_terminal_claims', False)
 assert report['second_scan_claims'] == ['intake-0'] and report['preserved'] and calls == expected
'''


if __name__ == '__main__':
    operation = {'install': install, 'release': release, 'restore': restore, 'readback': readback, 'prepare': prepare, 'seed-gate': seed_gate, 'build-info': build_info, 'pause': pause, 'resume': resume,
                 'build-state': build_state, 'restore-build': build_state}[sys.argv[1]]
    print(json.dumps(operation(json.load(sys.stdin))))
