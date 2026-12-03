"""INJ-01 ci-test material: scoped builder wait and read-only recovery evidence."""
import json
import os
from pathlib import Path
import signal
import sqlite3
import sys

STATE = Path('/state')
INSTANCE = Path('/run/thala/instance-id')
PROC = Path('/proc')
ROOT = Path('/claim/m5-inj')
CREDENTIALS = Path('/run/thala-cred-src')
PI_SHIM = '''#!/usr/bin/python3
import json, re, sys
from pathlib import Path
args = sys.argv[1:]
if not args or args[0] == '--version' or '--provider' not in args:
    import os
    original = '/opt/harness/bin/pi'
    os.execve(original, [original, *args], dict(os.environ))
if ('--provider' not in args or args[args.index('--provider') + 1] != 'google-vertex'
        or '--model' not in args or args[args.index('--model') + 1] != 'gemini-4-argon'):
    raise SystemExit(2)
prompt = sys.stdin.read()
goal = re.search(r'^# Goal\\n([A-Za-z0-9._-]+)$', prompt, re.M)
stage = re.search(r'^# Stage\\npersona: (planner|builder|reviewer)\\nstage: ([^\\n]+)', prompt, re.M)
if not goal or not stage:
    raise SystemExit(2)
scenario = Path('/claim/m5-inj/INJ-01') / goal[1] / 'scenario.json'
value = json.loads(scenario.read_text())
payload = value['plan'] if stage[1] == 'planner' else {'findings': []}
message = {'role': 'assistant', 'provider': 'google-vertex', 'model': 'gemini-4-argon',
           'content': [{'type': 'text', 'text': json.dumps(payload)}],
           'usage': {'input': 0, 'output': 0, 'cacheRead': 0, 'cacheWrite': 0, 'totalTokens': 0}}
print(json.dumps({'type': 'session', 'id': 'm5-inj-fake'}), flush=True)
print(json.dumps({'type': 'message_end', 'message': message}), flush=True)
'''


def material(value):
    namespace = {'__name__': 'm5_injection_material'}
    exec(compile(value['material_source'], 'm5-injection-material', 'exec'), namespace)
    return namespace


def prepare(value):
    material(value)['prepare'](value)
    wrapper = ROOT / 'pi'
    wrapper.write_text(PI_SHIM.replace('/claim/m5-inj', str(ROOT)))
    wrapper.chmod(0o755)
    source = CREDENTIALS / 'pi' / 'vertex-key'
    source.parent.mkdir(mode=0o700, parents=True, exist_ok=True)
    source.write_text('{"type":"service_account","project_id":"m5-fake"}')
    source.chmod(0o600)
    os.chown(source, 65530, 65530)
    return {}


def install(value):
    support = material(value)
    support['SHIM'] = support['SHIM'].replace(
        "elif stage[1] == 'builder':",
        "elif stage[1] == 'builder':\n"
        " if value['scenario'] == 'INJ-01':\n"
        "  scenario.update(wait_for_release_file=value['release'], wait_timeout_ms=180000)")
    return support['install'](value)


def readback(value):
    data = material(value)['readback'](value)
    data['instance'] = INSTANCE.read_text().strip()
    for key, name in (('core', 'core-runtime.json'), ('daemon', 'daemon-ready.json')):
        path = STATE / name
        data[key] = json.loads(path.read_text()) if path.is_file() else None
    with sqlite3.connect('file:' + str(STATE / 'state.db') + '?mode=ro', uri=True) as db:
        db.row_factory = sqlite3.Row
        # Reserve rows need not have a job. Bind supplies the reservation-to-job
        # relation; select its whole ledger, never another claim's reservation.
        data['ledger'] = [dict(r) for r in db.execute(
            'SELECT l.* FROM budget_ledger l WHERE l.reservation_id IN '
            '(SELECT b.reservation_id FROM budget_ledger b JOIN jobs j '
            'ON j.job_id=b.job_id AND j.attempt=b.attempt WHERE j.claim_id=?) '
            'ORDER BY l.seq', (value['claim'],))]
        closure = db.execute(
            'SELECT closure_kind, closure_seq FROM claims WHERE claim_id=?',
            (value['claim'],)).fetchone()
        data['claim_closure'] = dict(closure) if closure else None
        data['active_jobs'] = db.execute(
            "SELECT count(*) FROM jobs WHERE state IN ('queued','launched')").fetchone()[0]
    return data


def process_identity(pid):
    proc = PROC / str(pid)
    # /proc/stat field 22; command names can contain spaces and parentheses.
    start = int((proc / 'stat').read_text().rsplit(')', 1)[1].split()[19])
    # Reading /proc/<pid>/exe requires CAP_SYS_PTRACE in this hardened
    # container. comm and stat remain readable while still pinning PID reuse.
    name = (proc / 'comm').read_text().strip()
    return name, start


def kill_core(value):
    data = readback(value)
    before = value['before']
    assert data['instance'] == before['instance'] and data['core'] == before['core']
    own = [j for j in data['jobs'] if f"{j['job_id']}@{j['attempt']}" == value['job']]
    assert len(own) == 1 and own[0] == value['builder']
    assert own[0]['state'] == 'launched' and own[0]['persona'] == 'builder'
    assert data['ledger'] and data['ledger'] == before['ledger'], 'reservation changed before kill'
    core = data['core']
    pid = core['pid']
    assert type(pid) is int and pid > 1
    assert process_identity(pid) == ('thala-core', core['process_start_time']), 'Core PID changed'
    os.kill(pid, signal.SIGKILL)
    return {}


if __name__ == '__main__':
    value = json.load(sys.stdin)
    operations = {'prepare': prepare, 'install': install,
                  'readback': readback, 'kill-core': kill_core,
                  'release': lambda v: material(v)['release'](v),
                  'restore': lambda v: material(v)['restore'](v)}
    print(json.dumps(operations[sys.argv[1]](value)))
