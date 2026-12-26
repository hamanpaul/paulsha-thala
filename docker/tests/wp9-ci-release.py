#!/usr/bin/env python3
"""F-MQ7's real ci-release E0 driver; writes only temporary container volumes.

Prerequisites: WP4a-2 Core --init and layout, WP5 discovery, WP8 UID isolation
and builder object import. Run through wp9.sh; unavailable paths fail explicitly.
All claim progress is driven by shipped daemon/Core/CLI and fake harnesses.
SQLite is opened read-only for assertions; no jobs or results are inserted here.
"""

import json
import os
import shlex
from pathlib import Path
import sqlite3
import subprocess
import sys
import time
import uuid

from wp14_harness import gate_inputs

CORE = 23003
CONFIG = '/etc/thala/daemon.json'
FIXTURE = Path('/claim/e0')
REPO = Path('/git/repo')
CLAIM = 'wp9-e0'
ENV = {
    'PATH': '/opt/harness/bin:/opt/thala/bin:/usr/bin:/bin',
    'HOME': '/claim/e0/core-home',
    'LANG': 'C.UTF-8',
    'THALA_CONFIG': CONFIG,
    'GIT_CONFIG_NOSYSTEM': '1',
    'GIT_CONFIG_GLOBAL': '/dev/null',
}


def core(*args, check=True):
    return subprocess.run(args, user=CORE, group=CORE, extra_groups=[], env=ENV,
                          text=True, capture_output=True, check=check, timeout=30)


def cli(*args):
    return core('/opt/thala/bin/thala', '--config', CONFIG, *args).stdout


def git(*args):
    return core('/usr/bin/git', '-C', str(REPO), *args).stdout.strip()


def write_json(path, value, mode=0o644):
    path.write_text(json.dumps(value, indent=2) + '\n')
    path.chmod(mode)


def prepare():
    for name in ('thala-init', 'thala-daemon', 'thala-core', 'thala'):
        info = json.loads(subprocess.check_output(['/opt/thala/bin/' + name, '--build-info']))
        assert info['build_flavor'] == 'release', (name, info)
    FIXTURE.mkdir(mode=0o755)
    os.chown(FIXTURE, CORE, CORE)
    for name in ('core-home', 'skills'):
        path = FIXTURE / name
        path.mkdir(mode=0o700)
        os.chown(path, CORE, CORE)
    shared = FIXTURE / 'fake'
    shared.mkdir(mode=0o1777)
    shared.chmod(0o1777)
    for name in ('sequence', 'paid', 'exec'):
        (shared / name).write_text('0')
        (shared / name).chmod(0o666)
    config = json.loads(Path('/opt/thala/daemon.default.json').read_text())
    assert config['deployment'] == 'container'
    assert config['core_uid'] == [CORE, CORE] and config['persona_uids']
    assert config['same_uid_execution_enabled'] is False
    # M4 容器回歸沿用 M4 的派工語意。M5 的預設設定在 codex 驗收（m5-owner-69）登記前會關掉 codex 派工，
    # 容器部署還會啟用 reviewer tier 規則（m5-owner-63）；這兩項由 M5 套件（m5_codex_rc、m5_tier_selection）另外測。
    # M4 fixture 以 codex fake 當 planner，所以這裡改回 M4 相容的 Disabled，並開啟 codex 派工。
    config['reviewer_tier_rule'] = 'disabled'
    for table in config.get('harness_tables', []):
        if table['harness'] == 'codex':
            table['dispatch_enabled'] = True
    config.update(repo_id='repo', tick_interval_ms=100, retention_secs=0)
    config['paths']['skills_root'] = str(FIXTURE / 'skills')
    config['inherited_env'].update({
        'THALA_FAKE_SCENARIO': str(FIXTURE / 'scenario.json'),
        'THALA_FAKE_PAID_COUNT': str(shared / 'paid'),
        'THALA_FAKE_EXEC_COUNT': str(shared / 'exec'),
        'GIT_CONFIG_NOSYSTEM': '1', 'GIT_CONFIG_GLOBAL': '/dev/null',
    })
    # Fake-only wrappers export their own scenario after the production environment
    # whitelist. The actual fake harness/version protocol still comes from this image.
    # No test-support environment bypass is required in daemon, Core, or launch.
    harnesses = FIXTURE / 'harness'
    harnesses.mkdir(mode=0o755)
    for name in ('codex', 'claude', 'agy'):
        wrapper = harnesses / name
        exports = '\n'.join('export ' + key + '=' + shlex.quote(config['inherited_env'][key])
                            for key in ('THALA_FAKE_SCENARIO', 'THALA_FAKE_PAID_COUNT', 'THALA_FAKE_EXEC_COUNT'))
        wrapper.write_text('#!/bin/sh\nset -eu\n' + exports + '\nexec /opt/harness/bin/' + name + ' "$@"\n')
        wrapper.chmod(0o555)
        config['harness_executables'][name] = str(wrapper)
        config['inherited_env']['THALA_' + name.upper() + '_BIN'] = str(wrapper)
    credentials = Path('/run/thala-cred-src')
    # 比照 WP14，模擬容器外擁有者交付的唯讀測試檔。正式檢查會拒絕容器內的 UID。
    file_owner = 65530
    assert file_owner not in {int(line.split(':')[2]) for line in Path('/etc/passwd').read_text().splitlines()}
    credentials.chmod(0o700)
    for relative in ('codex/auth.json', 'claude/.credentials.json'):
        target = credentials / relative
        target.parent.mkdir(mode=0o700, exist_ok=True)
        write_json(target, {'fixture': True}, 0o600)
        os.chown(target, file_owner, file_owner)
    write_json(Path(CONFIG), config)
    REPO.mkdir(mode=0o755)
    os.chown(REPO, CORE, CORE)
    git('init', '-q', '-b', 'main')
    git('config', 'user.name', 'Thala fixture')
    git('config', 'user.email', 'fixture@example.invalid')
    gates = REPO / '.thala/gates'
    gates.mkdir(parents=True)
    for name, gate in gate_inputs(Path('/wp9/fixtures')).items():
        write_json(gates / (name + '.json'), gate)
    (REPO / 'gate.py').write_text("from pathlib import Path\nimport wp9_candidate\nassert Path('wp9-output.txt').read_text().strip() == wp9_candidate.EXPECTED\n")
    (REPO / 'wp9_candidate.py').write_text("EXPECTED = 'WP9 candidate'\n")
    for path in REPO.rglob('*'):
        # Core owns the managed repo. Job access is configured by production launch.
        if '.git' not in path.parts:
            os.chown(path, CORE, CORE)
    git('add', '.thala', 'gate.py', 'wp9_candidate.py')
    git('commit', '-q', '-m', 'E0 gate definitions')
    for name in ('worktrees', 'logs'):
        path = REPO / '.git' / name
        path.mkdir(exist_ok=True)
        os.chown(path, CORE, CORE)
    plan = json.loads(Path('/wp9/fixtures/wp9-plan.json').read_text())
    write_json(FIXTURE / 'scenario.json', {
        'harness_from_executable': True, 'paid_call': False,
        'login_status': 'Logged in', 'claude_login_status': '{"loggedIn":true}',
        'claude_assistant_identity': True, 'codex_quota_output': 'available',
        'claude_quota_output': 'available', 'codex_rollout_models': ['gpt-6-luna'],
        'codex_thread_id': CLAIM, 'launch_sequence_state': str(shared / 'sequence'),
        'launch_sequence': [
            {'status': 'success', 'payload': plan},
            {'status': 'success', 'model': 'gpt-6-luna', 'payload': {},
             'write_file': 'wp9-output.txt', 'write_content': 'WP9 candidate\n',
             'git_actions': [['add', 'wp9-output.txt'], ['commit', '-m', 'E0 candidate']]},
            {'status': 'success', 'model': 'claude-haiku-5-5', 'payload': {'findings': []},
             'write_file': None, 'git_actions': []},
        ],
    })
    (FIXTURE / 'submit.json').write_bytes(Path('/wp9/fixtures/wp9-submit.json').read_bytes())
    write_json(FIXTURE / 'approve.json', 'approve')
    key = uuid.uuid4().hex
    created_unix = int(time.time())
    for name in ('state', 'git', 'claim', 'releases'):
        root = Path('/') / name
        if name == 'state':
            os.chown(root, CORE, CORE)
            root.chmod(0o700)
        write_json(root / 'volume-set.json', {'format_version': 1, 'key': key, 'state': 'initializing', 'created_unix': created_unix})
        if name == 'state':
            os.chown(root / 'volume-set.json', CORE, CORE)
            (root / 'volume-set.json').chmod(0o600)
    result = core('/opt/thala/bin/thala-core', '--config', CONFIG, '--init', '--volume-set-key', key, check=False)
    assert result.returncode == 0, 'WP4a-2 Core --init/layout required: ' + result.stderr
    (FIXTURE / 'old-tip').write_text(git('rev-parse', 'main'))


def drive():
    connection = sqlite3.connect('file:/state/state.db?mode=ro', uri=True, timeout=5)
    connection.row_factory = sqlite3.Row
    deadline = time.monotonic() + 120
    while not Path('/state/monitor.sock').exists():
        assert time.monotonic() < deadline, 'daemon/monitor failed to start (WP4a-2)'
        time.sleep(0.1)
    cli('intake', 'open')
    for table in ('candidates', 'evidence', 'decisions', 'git_operations'):
        assert connection.execute(f'SELECT count(*) FROM {table}').fetchone()[0] == 0
    cli('submit', '--file', str(FIXTURE / 'submit.json'))
    approved = False
    while True:
        closure = connection.execute('SELECT closure_kind, closure_json FROM claims WHERE claim_id=?', (CLAIM,)).fetchone()
        if closure['closure_kind']:
            assert closure['closure_kind'] == 'done', dict(closure)
            break
        view = connection.execute('SELECT view_json FROM derived_views WHERE claim_id=?', (CLAIM,)).fetchone()
        if view and not approved:
            questions = json.loads(view[0])['questions']
            for index, question in enumerate(questions):
                if isinstance(question, dict) and 'final_approval' in question:
                    cli('decide', '--claim', CLAIM, '--question', str(index), '--answer', str(FIXTURE / 'approve.json'))
                    approved = True
                    break
        assert time.monotonic() < deadline, 'E0 did not reach Done (WP5 discovery / WP8 UID/job isolation required): ' + cli('status', '--claim', CLAIM)
        time.sleep(0.1)
    assert approved, 'must pass through CLI final approval'
    for stage in ('planning', 'build', 'unit-gate', 'review', 'integration-gate'):
        assert connection.execute("SELECT count(*) FROM jobs WHERE claim_id=? AND stage_id=? AND state='terminal' AND terminal_collected=1", (CLAIM, stage)).fetchone()[0] > 0, stage
    merges = connection.execute("SELECT * FROM git_operations WHERE claim_id=? AND kind='merge'", (CLAIM,)).fetchall()
    assert len(merges) == 1 and merges[0]['result_kind'] == 'succeeded'
    done = json.loads(closure['closure_json'])['done']
    merged = git('rev-parse', 'main')
    assert merged == done['merge_commit'] and merged != (FIXTURE / 'old-tip').read_text()
    intent = connection.execute('SELECT * FROM merge_intents WHERE operation_id=?', (merges[0]['operation_id'],)).fetchone()
    assert intent['planned_commit'] == merged
    assert git('rev-parse', merged + '^{tree}') == intent['planned_tree']
    assert connection.execute("SELECT count(*) FROM decisions WHERE claim_id=? AND kind='final_approval'", (CLAIM,)).fetchone()[0] > 0
    assert connection.execute("SELECT count(*) FROM evidence WHERE claim_id=? AND subject_kind='ship_candidate' AND subject_id=? AND verdict='pass' AND accepted=1", (CLAIM, done['ship_candidate'])).fetchone()[0] > 0
    assert connection.execute('SELECT count(*) FROM merge_queue WHERE claim_id=?', (CLAIM,)).fetchone()[0] == 0
    # Both ship-required gate results must have production UID-separated provenance.
    for stage in ('unit-gate', 'integration-gate'):
        rows = connection.execute('SELECT r.isolation FROM job_results r JOIN jobs j USING(job_id,attempt) WHERE j.claim_id=? AND j.stage_id=?', (CLAIM, stage)).fetchall()
        assert rows and all(row['isolation'] == 'uid_separated' for row in rows), (stage, rows)
    while True:
        doctor = json.loads(cli('doctor'))
        refs = connection.execute('SELECT recycled_seq FROM ship_refs WHERE claim_id=?', (CLAIM,)).fetchall()
        if refs and all(row[0] is not None for row in refs) and all(doctor[key] == 0 for key in ('orphan_worktrees', 'residual_local_branches', 'temporary_refs')):
            break
        assert time.monotonic() < deadline, ('Cleanup Zero', doctor, [tuple(row) for row in refs])
        time.sleep(0.1)
    assert not git('for-each-ref', '--format=%(refname)', 'refs/thala/ship/', 'refs/heads/thala/')
    assert (FIXTURE / 'fake/sequence').read_text() == '3'
    assert (FIXTURE / 'fake/paid').read_text() == '0'
    assert (FIXTURE / 'fake/exec').read_text() == '3'
    print('E0 Done + HeadMerged + Cleanup Zero; production UID-separated gates; paid calls=0')


if __name__ == '__main__':
    {'prepare': prepare, 'drive': drive}[sys.argv[1]]()
