"""INJ-02/03 ci-test material. No product state writes; reuse the scoped shim."""
import json
import os
from pathlib import Path
import signal
import sqlite3
import subprocess
import sys

ROOT = Path('/claim/m5-inj')
STATE = Path('/state')
INSTANCE = Path('/run/thala/instance-id')
REPO = Path('/git/repo')


def material(value):
    namespace = {'__name__': 'm5_injection_material'}
    exec(compile(value['material_source'], 'm5-injection-material', 'exec'), namespace)
    return namespace


# THALA_GIT_BIN is an existing adapter input, set only in this fixture's config.
# Only the first CAS for the injection claim's durable intent waits. On a new
# runtime instance the very same command executes real Git normally.
GIT_SHIM = r'''#!/usr/bin/python3
import json, os, sqlite3, sys, time
from pathlib import Path
args = sys.argv[1:]
control = Path('/claim/m5-inj/merge-control.json')
if control.is_file() and 'update-ref' in args:
 i = args.index('update-ref')
 cas = args[i+1:]
 if cas[:1] == ['--no-deref']:
  cas = cas[1:]
 if len(cas) == 3 and cas[0] == 'refs/heads/m5-inject' and Path.cwd() == Path('/git/repo'):
  value = json.loads(control.read_text())
  with sqlite3.connect('file:/state/state.db?mode=ro', uri=True) as db:
   row = db.execute('SELECT i.operation_id FROM merge_intents i JOIN git_operations g '
                    'ON g.operation_id=i.operation_id WHERE g.claim_id=? AND g.kind=\'merge\' '
                    'AND g.target_branch=\'m5-inject\' AND g.result_kind IS NULL '
                    'AND i.planned_commit=? AND i.expected_old=?', (value['claim'],cas[1],cas[2])).fetchall()
  if len(row) == 1:
   marker = Path(value['directory']) / 'cas-ready.json'
   instance = Path('/run/thala/instance-id').read_text().strip()
   try:
    marker.with_suffix('.lock').mkdir()
    temporary = marker.with_suffix('.tmp')
    temporary.write_text(json.dumps(dict(operation=row[0][0], instance=instance)))
    temporary.replace(marker)
    deadline = time.monotonic()+180
    while True:
     assert time.monotonic() < deadline, 'merge CAS injection timed out'
     time.sleep(.05)
   except FileExistsError:
    previous = json.loads(marker.read_text())
    assert previous['operation'] == row[0][0] and previous['instance'] != instance, 'CAS repeated before restart'
os.execv('/usr/bin/git', ['/usr/bin/git', *args])
'''


def prepare(value):
    support = material(value)
    support['prepare'](value)
    (ROOT / 'git').write_text(GIT_SHIM)
    (ROOT / 'git').chmod(0o555)
    return {}


def install(value):
    support = material(value)
    support['install'](value)
    # INJ-02/03 inject during the routed Pi/Argon review. Hold that reviewer
    # after the Claude builder and local gate have completed; holding Claude
    # here cannot satisfy the precondition because Claude is not the reviewer route.
    scenario_path = ROOT / value['scenario'] / value['claim'] / 'scenario.json'
    support['PI_SHIM'] = support['PI_SHIM'].replace(
        "payload = {'findings': []} if stage[1] == 'reviewer' else {}",
        "payload = {'findings': []} if stage[1] == 'reviewer' else {}\n"
        "if stage[1] == 'reviewer':\n"
        " scenario = json.loads(Path(" + repr(str(scenario_path)) + ").read_text())\n"
        " if scenario.get('scenario') in ('INJ-02', 'INJ-03'):\n"
        "  deadline = time.monotonic() + 180\n"
        "  while not Path(scenario['release']).exists():\n"
        "   assert time.monotonic() < deadline, 'review injection release timed out'\n"
        "   time.sleep(.05)")
    support['PI_SHIM'] = support['PI_SHIM'].replace(
        "import json, os, re, sys", "import json, os, re, sys, time\nfrom pathlib import Path")
    # prepare() installed the initial PI shim before this recovery-specific
    # hold was added; write the modified source into the disposable harness path.
    pi_wrapper = ROOT / 'pi'
    pi_wrapper.write_text(support['PI_SHIM'])
    pi_wrapper.chmod(0o755)
    directory = ROOT / value['scenario'] / value['claim']
    (directory / 'approve.json').write_text('"approve"\n')
    (directory / 'approve.json').chmod(0o644)
    (directory / 'reject.json').write_text(
        json.dumps({'reject': {'reason': 'INJ-02 recovery does not require a ship candidate'}}) + '\n')
    (directory / 'reject.json').chmod(0o644)
    if value['scenario'] == 'INJ-03':
        merge = directory / 'merge'
        merge.mkdir(mode=0o700)
        os.chown(merge, 23003, 23003)
        (ROOT / 'merge-control.json').write_text(json.dumps(dict(claim=value['claim'],directory=str(merge))))
        (ROOT / 'merge-control.json').chmod(0o644)
    return {}


def restore(value):
    material(value)['restore'](value)
    if value['scenario'] == 'INJ-03':
        (ROOT / 'merge-control.json').unlink()
    return {}


def readback(value):
    data = material(value)['readback'](value)
    data['instance'] = INSTANCE.read_text().strip()
    ready = STATE / 'daemon-ready.json'
    data['daemon'] = json.loads(ready.read_text()) if ready.is_file() else None
    directory = ROOT / value['scenario'] / value['claim']
    marker = directory / 'merge/cas-ready.json'
    data['cas'] = json.loads(marker.read_text()) if marker.is_file() else None
    with sqlite3.connect('file:' + str(STATE / 'state.db') + '?mode=ro', uri=True) as db:
        db.row_factory = sqlite3.Row
        data['git_operations'] = [dict(r) for r in db.execute(
            'SELECT * FROM git_operations WHERE claim_id=?', (value['claim'],))]
        data['intents'] = [dict(r) for r in db.execute(
            'SELECT i.* FROM merge_intents i JOIN git_operations g ON g.operation_id=i.operation_id '
            'WHERE g.claim_id=?', (value['claim'],))]
        data['exits'] = [dict(r) for r in db.execute(
            'SELECT e.* FROM process_tree_exits e JOIN jobs j ON j.job_id=e.job_id AND j.attempt=e.attempt '
            'WHERE j.claim_id=?', (value['claim'],))]
        tables = {row[0] for row in db.execute(
            "SELECT name FROM sqlite_master WHERE type='table'")}
        data['answer_requests'] = [dict(r) for r in db.execute(
            'SELECT request_id, origin, outcome, requested_seq, processed_seq FROM answer_requests '
            'WHERE claim_id=? ORDER BY requested_seq', (value['claim'],))] \
            if 'answer_requests' in tables else []
        data['decisions'] = [dict(r) for r in db.execute(
            'SELECT decision_id, kind, created_seq FROM decisions WHERE claim_id=? '
            'ORDER BY created_seq', (value['claim'],))] if 'decisions' in tables else []
        view = db.execute('SELECT view_json FROM derived_views WHERE claim_id=?', (value['claim'],)).fetchone()
        data['questions'] = json.loads(view[0])['questions'] if view else []
        claim = db.execute('SELECT closure_kind FROM claims WHERE claim_id=?', (value['claim'],)).fetchone()
        data['closure'] = claim[0] if claim else None
    def git(*args):
        return subprocess.run(['/usr/bin/git','-c','safe.directory=*','-C',str(REPO),*args],
                              text=True, capture_output=True, check=True, timeout=10).stdout.strip()
    data['target'] = git('rev-parse','refs/heads/m5-inject')
    if data['intents']:
        old = data['intents'][0]['expected_old']
        data['first_parent'] = git('rev-list','--first-parent',old+'..refs/heads/m5-inject').splitlines()
    return data


def kill_daemon(value):
    # Recheck both the reviewer envelope and the daemon immediately before kill.
    data = readback(value)
    assert data['instance'] == value['before']['instance'], 'instance_changed_before_kill'
    assert data['daemon'] == value['before']['daemon'], 'daemon_changed_before_kill'
    own = [j for j in data['jobs'] if f"{j['job_id']}@{j['attempt']}" == value['job']]
    assert len(own) == 1 and own[0]['state'] == 'launched' and own[0]['persona'] == 'reviewer', \
        'reviewer_not_running_at_injection_boundary'
    for key in ('runtime_instance_id','pid','generation','nonce','process_start_time'):
        assert own[0][key] == value['reviewer'][key], 'reviewer_identity_changed:' + key
    pid = data['daemon']['daemon_pid']
    assert isinstance(pid,int) and pid > 1, 'daemon_pid_invalid'
    # PID reuse would be destructive: verify that this PID is the daemon.
    assert Path('/proc/' + str(pid) + '/comm').read_text().strip() == 'thala-daemon', \
        'daemon_pid_not_thala_daemon'
    try:
        os.kill(pid, signal.SIGKILL)
    except OSError as error:
        raise RuntimeError('daemon_kill_oserror_errno:' + str(error.errno)) from None
    return {}


if __name__ == '__main__':
    value = json.load(sys.stdin)
    operations = {'prepare':prepare, 'install':install, 'restore':restore, 'readback':readback,
                  'kill-daemon':kill_daemon, 'release':lambda v: material(v)['release'](v)}
    print(json.dumps(operations[sys.argv[1]](value)))
