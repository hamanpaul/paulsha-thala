"""INJ-01 ci-test material: scoped builder wait and read-only recovery evidence."""
import json
import os
from pathlib import Path
import signal
import sqlite3
import sys

STATE = Path('/state')
INSTANCE = Path('/run/thala/instance-id')


def material(value):
    namespace = {'__name__': 'm5_injection_material'}
    exec(compile(value['material_source'], 'm5-injection-material', 'exec'), namespace)
    return namespace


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
    return data


def process_identity(pid):
    proc = Path('/proc') / str(pid)
    # /proc/stat field 22; command names can contain spaces and parentheses.
    start = int((proc / 'stat').read_text().rsplit(')', 1)[1].split()[19])
    return (proc / 'exe').resolve().name, start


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
    operations = {'prepare': lambda v: material(v)['prepare'](v), 'install': install,
                  'readback': readback, 'kill-core': kill_core,
                  'release': lambda v: material(v)['release'](v),
                  'restore': lambda v: material(v)['restore'](v)}
    print(json.dumps(operations[sys.argv[1]](value)))
