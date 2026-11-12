"""INJ-04/CZ6 ci-test inputs and read-only observations; no store writes.

The existing test-support `switched` handshake holds the real release path.
Only the three named claims use the held claude-haiku builder scenario.
"""
import json
import os
from pathlib import Path
import sqlite3
import sys
import subprocess

ROOT = Path('/claim/m5-inj')
PAUSE = ROOT / 'INJ-04/switch'
STATE = Path('/state')


def material(value):
    namespace = {'__name__': 'm5_hot_upgrade_material'}
    exec(compile(value['material_source'], 'm5-injection-material', 'exec'), namespace)
    return namespace


def prepare(value):
    material(value)['prepare'](value)
    PAUSE.mkdir(parents=True, mode=0o700, exist_ok=True)
    return {}


def install(value):
    support = material(value)
    # One lock and one wrapper for the batch; select by the persisted claim for
    # the validated THALA_JOB before writing the per-job native fake scenario.
    support['SHIM'] = support['SHIM'].replace(
        "claim_matches = row is not None and row[0] == value['claim']",
        "claim_matches = row is not None and row[0] in value['plans']").replace(
        "model = args[args.index('--model') + 1]",
        "value['plan'] = value['plans'][row[0]]\nmodel = args[args.index('--model') + 1]").replace(
        "elif stage[1] == 'builder':",
        "elif stage[1] == 'builder':\n"
        " print('M5 INJ-04 ready ' + job, flush=True)\n"
        " scenario.update(wait_for_release_file=value['release'], wait_timeout_ms=600000)")
    return support['install'](value)


def readback(value):
    support = material(value)
    data = dict(members=[])
    with sqlite3.connect('file:' + str(STATE / 'state.db') + '?mode=ro', uri=True) as db:
        db.row_factory = sqlite3.Row
        for claim in value['claims']:
            own = support['readback'](dict(value, claim=claim))
            row = db.execute('SELECT c.closure_kind,c.target_branch,l.lane_id FROM claims c '
                             'LEFT JOIN claim_lanes l ON l.claim_id=c.claim_id WHERE c.claim_id=?',
                             (claim,)).fetchone()
            own.update(claim=claim, closed=row['closure_kind'] is not None if row else None,
                       target=row['target_branch'] if row else None, lane=row['lane_id'] if row else None)
            data['members'].append(own)
        row = db.execute('SELECT * FROM release_promotions ORDER BY requested_seq DESC LIMIT 1').fetchone()
        data['promotion'] = dict(row) if row else None
        data['git_effects_open'] = not db.execute(
            "SELECT 1 FROM dispatch_gates WHERE reason='release_switch' AND closed_seq IS NULL").fetchone()
        data['pending_git_operations'] = db.execute(
            'SELECT count(*) FROM git_operations WHERE result_kind IS NULL').fetchone()[0]
        data['schema'] = db.execute('PRAGMA user_version').fetchone()[0]
    for key, name in (('core', 'core-runtime.json'), ('daemon', 'daemon-ready.json')):
        data[key] = json.loads((STATE / name).read_text())
    data.update(core_exe(data['core']))
    data['switched'] = (PAUSE / 'switched.reached').is_file()
    return data


def core_exe(core):
    # /proc/<pid>/exe requires the Core's UID under cap-drop=ALL (F-REL1
    # precedent). Do not add CAP_SYS_PTRACE or relax container security.
    uid, gid = json.loads(Path('/etc/thala/daemon.json').read_text())['core_uid']
    script = """import hashlib,json,sys
from pathlib import Path
exe = Path('/proc') / sys.argv[1] / 'exe'
try:
 print(json.dumps(dict(exe=str(exe.resolve(strict=True)),exe_sha256=hashlib.sha256(exe.read_bytes()).hexdigest())))
except (FileNotFoundError,ProcessLookupError):
 print(json.dumps(dict(exe=None,exe_sha256=None)))
"""
    result = subprocess.run([sys.executable, '-I', '-c', script, str(core['pid'])],
                            user=uid, group=gid, extra_groups=[], check=True,
                            capture_output=True, text=True, timeout=10)
    return json.loads(result.stdout)


def build_info(value):
    data = material(value)['build_info'](value)
    manifest = json.loads(subprocess.check_output([data['path'], '--release-manifest']))
    with sqlite3.connect('file:' + str(STATE / 'state.db') + '?mode=ro', uri=True) as db:
        data.update(schema=manifest['schema_version'], current_schema=db.execute('PRAGMA user_version').fetchone()[0])
    return data


def continue_switch(value):
    assert (PAUSE / 'switched.reached').is_file(), 'release switch not paused'
    (PAUSE / 'switched.continue').touch()
    return {}


if __name__ == '__main__':
    value = json.load(sys.stdin)
    support = material(value)
    operations = {'prepare': prepare, 'install': install, 'readback': readback, 'build-info': build_info,
                  'continue': continue_switch, 'release': support['release'],
                  'restore': support['restore'], 'build-state': support['build_state']}
    print(json.dumps(operations[sys.argv[1]](value)))
