#!/usr/bin/env python3
"""F-GHR1 and F-INT14 container acceptance (rootful Docker; operator/CI runs it).

Usage: python3 docker/tests/m5_github.py CI_RELEASE_IMAGE [--int14] [--self-test-mutation]
Host pins the ci-release image and syncs a temporary sentinel with --harness forge
(the existing command name, despite §11.1 saying github). Inside prepares only
temporary inputs; the shipped init/daemon/Core startup chain remains in use.
Root reads the synced source and the root-owned cache (both mode 0600, parent
directories mode 0700). The forge, Core and job UIDs must be denied on both
paths; the gh child receives the token only as GH_TOKEN. Then the real Core
launches a real job (WP14 fake-harness inputs, blocked on a release file) and
the scan covers that job's recorded launch env, its actual HOME and
/proc/<pid>/environ of every process of its process group that the job UID can
inspect.
No real credentials, host HOME, GitHub responses or paid API calls are needed.
Owner of wiring this entry point into docker/tests/m5.sh: WP17 (this package does
not edit m5.sh). WP18 runs acceptance. Needs rootful Docker; skipped elsewhere.
"""

import argparse
import json
import os
from pathlib import Path
import re
import shutil
import signal
import sqlite3
import stat
import subprocess
import sys
import tempfile
import time
import uuid


FIXTURE = 's8_forge_token_readonly_delivered_to_forge_uid_only'
CONFIG = '/etc/thala/daemon.json'
PROBE = '/m5-github/m5_github.py'
TOKEN = '/run/thala-cred-src/forge/token'
CACHE_TOKEN = '/run/thala/cred/forge/token'
FORBIDDEN_ENV = (b'GH_TOKEN', b'GITHUB_TOKEN', b'GH_ENTERPRISE_TOKEN')
FORGE_CASE = 'F-GHR1'
POOLS = ('THALA_PLANNER_UIDS', 'THALA_BUILDER_UIDS', 'THALA_REVIEWER_UIDS',
         'THALA_CANDIDATE_TEST_UIDS')
READ_PROBE = '''
import errno, sys
try:
    with open(sys.argv[1], 'rb') as token:
        token.read()
except PermissionError as error:
    if error.errno != errno.EACCES:
        raise SystemExit(2)
    print('EACCES')
except OSError:
    raise SystemExit(2)
else:
    raise SystemExit(3)
'''
READ_OK_PROBE = '''
import sys
with open(sys.argv[1], 'rb') as token:
    raise SystemExit(0 if token.read() == sys.stdin.buffer.read() else 4)
'''
STAT_PROBE = '''
import json, os, stat, sys
path = sys.argv[1]
info = os.lstat(path)
parent = os.lstat(os.path.dirname(path))
accounts = set()
with open('/etc/passwd', encoding='utf-8') as handle:
    for line in handle:
        fields = line.split(':')
        if len(fields) > 2 and fields[2].isdigit():
            accounts.add(int(fields[2]))
print(json.dumps({
    'mode': stat.S_IMODE(info.st_mode),
    'uid': info.st_uid,
    'symlink': stat.S_ISLNK(info.st_mode),
    'regular': stat.S_ISREG(info.st_mode),
    'owner_in_image': info.st_uid in accounts,
    'parent_mode': stat.S_IMODE(parent.st_mode),
    'parent_symlink': stat.S_ISLNK(parent.st_mode),
}))
'''
INT14_DB_PROBE = r'''
import hashlib, json, sqlite3, sys, tempfile
from pathlib import Path
from datetime import datetime, timezone

mode = sys.argv[1]
connection = sqlite3.connect('file:/state/state.db?mode=rw', uri=True, timeout=10)
if mode == 'seed':
    source_repo = 'fixture/repo'
    record = {
        'freeze_digest': '0' * 64, 'schema_version': 1, 'source_repo': source_repo,
        'rc_build_id': '1' * 64, 'target_repo': 'repo', 'trial_branch': 'm5-trial',
        'inject_branch': 'm5-inject', 'evidence_branch': 'm5-evidence',
        'base_commit': 'a' * 40, 'issue_registry_digest': '2' * 64,
        'taxonomy_revision': 'm5-taxonomy-1',
        'counted_kinds': ['manual_retry','manual_agent_switch','takeover','manual_git_fix',
            'data_supplement','break_glass','forced_reconcile','bypass_override','malfunction_decision'],
        'min_cohort_items': 8, 'wall_limit_secs': 172800,
        'wall_clock_policy': 'exclude_final_approval_wait', 'suspension_clock': 'exclude_suspended',
        'approval_wait_cap_secs': 43200, 'deduction_total_cap_secs': 86400,
        'mean_intervention_max_milli': 1000, 'zero_intervention_min_milli': 750,
        'cost_ratio_max_milli': 1500, 'statistic': 'nearest_rank',
        'regression_window_secs': 604800, 'parallel_window_secs': 1800,
        'parallel_min_active_claims': 3, 'parallel_gap_tolerance_secs': 300,
        'price_table_digest': '3' * 64, 'control_group_schema_revision': 'm5-control-1',
        'size_rule_revision': 'm5-size-1', 'route_version': 'full',
        'tier_set_revision': 'tier-1', 'tier_set_digest': '4' * 64, 'command_map': [],
        'envelope': {'claude_kilo_tokens_per_basis_point': [], 'per_harness': [],
            'per_claim_job_max': 24, 'warn_basis_points': 8000, 'suspend_basis_points': 10000,
            'max_consecutive_429': 6, 'cooldown_secs': 300, 'throttle_suspend_secs': 7200},
        'lane_caps': {'coverage': 6, 'fault_injection': 14}, 'skip_cap': 1,
        'break_glass_readiness_threshold': 2, 'rc_subset_fixtures': [],
        'follow_up_issue_authors': ['fixture-owner'], 'follow_up_check_max_age_secs': 86400,
        'break_glass_event_gap_secs': 1800, 'child_allowance_cap': None,
        'judgment_outbound_revision': 'm5-outbound-1',
    }
    material = dict(record)
    material.pop('freeze_digest')
    canonical = json.dumps(material, ensure_ascii=False, sort_keys=True,
                           separators=(',', ':')).encode()
    digest = hashlib.sha256(canonical).hexdigest()
    record['freeze_digest'] = digest
    connection.execute(
        'INSERT INTO measurement_freezes(freeze_digest,rc_build_id,taxonomy_revision,'
        'price_table_digest,target_repo,trial_branch,inject_branch,base_commit,content_json,'
        'installed_unix,installed_seq,active) VALUES(?,?,?,?,?,?,?,?,?,?,?,1)',
        (digest, record['rc_build_id'], record['taxonomy_revision'], record['price_table_digest'],
         record['target_repo'], record['trial_branch'], record['inject_branch'], record['base_commit'],
         json.dumps(record, ensure_ascii=False, separators=(',', ':')), int(datetime.now(timezone.utc).timestamp()), 1))
    connection.commit()
    print(digest)
elif mode == 'verify':
    issue = sys.argv[2]
    expected_marker, title, body = sys.stdin.buffer.read().decode().split('\n', 2)
    requests = connection.execute(
        'SELECT request_id,object_key,reason,served_seq FROM forge_refresh_requests '
        'WHERE object_key=? ORDER BY requested_seq', ('issue:fixture/repo#' + issue,)).fetchall()
    checks = connection.execute(
        'SELECT fetch,http_status,markers_json,body_digest,request_id FROM follow_up_issue_checks '
        'WHERE repo=? AND issue=? ORDER BY recorded_seq', ('fixture/repo', issue)).fetchall()
    assert len(requests) >= 2 and all(row[2] == 'manual' for row in requests), requests
    assert all(row[3] is not None for row in requests), requests
    assert len(checks) >= 2 and all(row[0] == 'fetched' and row[1] == 200 for row in checks), checks
    assert all(expected_marker in json.loads(row[2]) and len(row[3]) == 64 for row in checks), checks
    assert all(row[4] in {request[0] for request in requests} for row in checks), checks
    dump = '\n'.join(connection.iterdump()).encode()
    assert title.encode() not in dump and body.encode() not in dump, 'issue source text was persisted'
    # Test both registered-only and exact request-key guards against a private DB copy.
    with tempfile.TemporaryDirectory(prefix='m5-int14-trigger-') as directory:
        clone = sqlite3.connect(str(Path(directory) / 'state.db'))
        connection.backup(clone)
        actual = issue
        def rejected(case_issue, request_key, check_issue):
            clone.execute('SAVEPOINT int14_negative')
            request_id = 'int14-negative-' + case_issue + '-' + str(check_issue)
            clone.execute('INSERT INTO forge_refresh_requests(request_id,object_key,reason,claim_id,requested_seq) '
                          'VALUES(?,?,?,NULL,?)',
                          (request_id, request_key, 'manual', 999999 + int(case_issue)))
            marker = json.dumps([expected_marker])
            try:
                clone.execute('INSERT INTO follow_up_issue_checks(check_id,repo,issue,request_id,fetch,http_status,'
                    'is_pull_request,created_unix,author_login,state,markers_json,body_digest,etag,checked_unix,recorded_seq) '
                    'VALUES(?,?,?,?,?,200,0,1,?,?,?, ?,NULL,1,1)',
                    ('int14-' + request_id, 'fixture/repo', check_issue, request_id,
                     'fetched', 'fixture-owner', 'open', marker, '5' * 64))
            except sqlite3.IntegrityError as error:
                assert 'issue' in str(error).lower(), 'wrong trigger rejected negative fixture'
            else:
                raise AssertionError('negative issue-check trigger case was accepted')
            finally:
                clone.execute('ROLLBACK TO int14_negative')
                clone.execute('RELEASE int14_negative')
        rejected('99991', 'issue:fixture/repo#99991', '99991')
        rejected('99992', 'issue:fixture/repo#99992', actual)
        clone.close()
    print('INT14_DB_OK')
elif mode == 'status':
    issue = sys.argv[2]
    counts = connection.execute(
        'SELECT count(*),coalesce((SELECT served_seq IS NOT NULL FROM forge_refresh_requests '
        'WHERE object_key=? ORDER BY requested_seq DESC LIMIT 1),0) FROM forge_refresh_requests '
        'WHERE object_key=?', ('issue:fixture/repo#' + issue, 'issue:fixture/repo#' + issue)).fetchone()
    checks = connection.execute(
        'SELECT count(*) FROM follow_up_issue_checks WHERE repo=? AND issue=?',
        ('fixture/repo', issue)).fetchone()[0]
    print(json.dumps({'requests': int(counts[0]), 'latest_served': bool(counts[1]),
                      'checks': int(checks)}, sort_keys=True))
else:
    raise SystemExit(2)
connection.close()
'''
INT14_FIXTURE_ISSUE = 424242
INT14_TOKEN = b'm5-int14-fake-forge-token'
INT14_STATE_DB = '/state/state.db'
# 0005 inserts (5, 5, 5) and 0006 inserts (6, 6, 6). The release migrator sets
# PRAGMA user_version to 6 in that same transaction. ci-release has no schema 7.
INT14_SCHEMA_ROWS = ((5, 5, 5), (6, 6, 6))
INSIDE_ACTIONS = (
    'prepare', 'ready', 'home', 'job-scan', 'locate', 'seed', 'mutation-prepare',
    'int14-seed', 'int14-ready', 'int14-status', 'int14-verify',
)


def require(condition, reason):
    if not condition:
        raise AssertionError(reason)


def read_uids(path):
    values = {}
    for raw in path.read_text().splitlines():
        line = raw.strip()
        if not line or line.startswith('#'):
            continue
        key, separator, value = line.partition('=')
        require(separator and key not in values, 'invalid or duplicate UID assignment')
        parts = value.split()
        require(parts and all(re.fullmatch(r'[0-9]+', item) for item in parts),
                'UID assignment is empty or nonnumeric')
        values[key] = [int(item) for item in parts]
        require(all(0 < uid < 2**31 for uid in values[key]), 'UID outside supported range')
    for key in ('THALA_CORE_UID', 'THALA_FORGE_UID', *POOLS):
        require(key in values, 'uids.env missing required key: ' + key)
        if key not in POOLS:
            require(len(values[key]) == 1, 'service UID must be a singleton: ' + key)
    flattened = [uid for group in values.values() for uid in group]
    require(len(set(flattened)) == len(flattened), 'uids.env contains duplicate UIDs')
    return values


def self_test_fake_gh():
    fake = Path(__file__).with_name('m5_fake_gh.py')
    fixture = {
        'number': 4242,
        'created_at': '2026-01-02T03:04:05Z',
        'user': {'login': 'fixture-owner'},
        'state': 'open',
        'repository_url': 'https://api.github.com/repos/fixture/repo',
        'title': 'fixture title sentinel',
        'body': 'fixture body sentinel',
    }
    with tempfile.TemporaryDirectory(prefix='m5-fake-gh-test-') as folder:
        root = Path(folder)
        fixture_path, log_path = root / 'fixture.json', root / 'calls.jsonl'
        fixture_path.write_text(json.dumps(fixture), encoding='utf-8')
        log_path.touch()
        env = dict(os.environ, M5_FAKE_GH_FIXTURE=str(fixture_path), M5_FAKE_GH_LOG=str(log_path))
        result = subprocess.run(
            [sys.executable, str(fake), 'api', '--include', 'repos/fixture/repo/issues/4242'],
            env=env, capture_output=True, timeout=10, check=False)
        response = result.stdout.split(b'\r\n\r\n', 1)
        require(result.returncode == 0 and len(response) == 2
                and json.loads(response[1]) == fixture,
                'fake gh did not return the issue fixture')
        rows = [json.loads(line) for line in log_path.read_text(encoding='utf-8').splitlines()]
        require(len(rows) == 1 and rows[0].get('uid') == os.getuid()
                and rows[0].get('argv') == ['api', '--include', 'repos/fixture/repo/issues/4242']
                and isinstance(rows[0].get('ts'), (int, float)), 'fake gh call log is incomplete')
        result = subprocess.run(
            [sys.executable, str(fake), 'api', '--method', 'POST', 'repos/fixture/repo/issues/4242'],
            env=env, capture_output=True, timeout=10, check=False)
        rows = [json.loads(line) for line in log_path.read_text(encoding='utf-8').splitlines()]
        require(result.returncode != 0 and len(rows) == 2 and rows[1]['argv'][2] == 'POST',
                'fake gh accepted a non-GET call or failed to log it')
    print('PASS F-INT14 fake gh offline contract', flush=True)


def image_id(records):
    require(isinstance(records, list) and len(records) == 1, 'image inspect is incomplete')
    record = records[0]
    require(isinstance(record, dict), 'image inspect is incomplete')
    config = record.get('Config')
    require(isinstance(config, dict), 'image configuration is missing')
    labels = config.get('Labels') or {}
    require(isinstance(labels, dict), 'image labels are missing')
    require(labels.get('thala.flavor') == 'ci-release', 'F-GHR1 requires a ci-release image')
    digest = record.get('Id', '')
    require(isinstance(digest, str) and re.fullmatch(r'sha256:[0-9a-f]{64}', digest),
            'image inspect lacks a content ID')
    return digest


def scan_output(secret, *outputs):
    require(secret and all(secret not in output for output in outputs),
            'output_scan found sentinel disclosure (content suppressed)')


def check_denied(result):
    require(result.returncode == 0 and result.stdout == b'EACCES\n' and not result.stderr,
            'token open must fail with PermissionError/EACCES')


def assert_official_forge_token_acl(run, secret, denied_uids):
    """Root must read both official forge token paths; every listed UID must be denied.

    `run(uid, code, path, input=None)` returns a CompletedProcess. The source file
    stays owned by a UID absent from image accounts. The cache copy stays root-owned.
    Mode stays 0600 under a 0700 directory. This does not widen either path.
    """
    require(denied_uids, 'forge token denial set is empty')
    for path, owner in ((TOKEN, 'foreign'), (CACHE_TOKEN, 'root')):
        stat_result = run(0, STAT_PROBE, path)
        require(stat_result.returncode == 0 and not stat_result.stderr, 'forge token stat failed')
        info = json.loads(stat_result.stdout)
        require(info['regular'] and not info['symlink'] and not info['parent_symlink'],
                'forge token is not a regular file under a real directory')
        require(info['mode'] == 0o600, 'forge token mode must stay 0600')
        require(info['parent_mode'] == 0o700, 'forge token directory must stay 0700')
        if owner == 'foreign':
            require(not info['owner_in_image'], 'forge token owner matches a container account')
        else:
            require(info['uid'] == 0 and info['owner_in_image'],
                    'forge token cache must stay owned by root')
        read = run(0, READ_OK_PROBE, path, input=secret)
        require(read.returncode == 0 and not read.stdout and not read.stderr,
                'root daemon reader could not read the official forge token')
        for uid in denied_uids:
            check_denied(run(uid, READ_PROBE, path))


def scan_home(home, secret):
    require(home.is_dir(), 'job HOME is missing or inaccessible')
    # Pattern goes over stdin, never argv. -l avoids emitting matching contents.
    result = subprocess.run(['grep', '-r', '-l', '-F', '-f', '-', str(home)],
                            input=secret + b'\n', capture_output=True, timeout=30)
    require(result.returncode == 1 and not result.stdout and not result.stderr,
            'job HOME contains sentinel or grep scan is incomplete')


def scan_job_processes(group, secret):
    """Scan /proc/<pid>/environ of every same-UID process in the job's process group."""
    group = os.getpgrp() if group == 'self' else int(group)
    scanned = 0
    for entry in os.listdir('/proc'):
        if not entry.isdigit():
            continue
        try:
            stat_text = Path('/proc', entry, 'stat').read_text()
            # Field 5 (pgrp) follows the parenthesized command name.
            if int(stat_text.rsplit(')', 1)[1].split()[2]) != group:
                continue
            # Other-UID processes (the Core-side wrapper) are not the job's own
            # environment and cannot be read without CAP_SYS_PTRACE.
            if Path('/proc', entry).stat().st_uid != os.geteuid():
                continue
            environ = Path('/proc', entry, 'environ').read_bytes()
        except (FileNotFoundError, ProcessLookupError):
            continue
        names = {item.split(b'=', 1)[0] for item in environ.split(b'\0') if item}
        require(not names.intersection(FORBIDDEN_ENV), 'job process environment contains a token variable')
        scan_output(secret, environ)
        scanned += 1
    require(scanned > 0, 'no inspectable job process found; environment scan incomplete')


def locate_job(secret):
    """Root-side: find the launched job and scan the LaunchRecord env Core wrote."""
    with sqlite3.connect('file:/state/state.db?mode=ro', uri=True, timeout=5) as connection:
        rows = connection.execute("SELECT job_id, attempt FROM jobs WHERE stage_id = 'build' "
                                  "AND state = 'launched' ORDER BY rowid DESC").fetchall()
    require(rows, 'no launched build job yet')
    directory = Path('/claim/runtime') / f'job-{rows[0][0]}@{rows[0][1]}'
    launch = json.loads((directory / 'launch.json').read_text())
    runtime = json.loads((directory / 'runtime.json').read_text())
    env = launch['env']
    require(not {name.encode() for name in env}.intersection(FORBIDDEN_ENV),
            'LaunchRecord.env contains a token variable')
    scan_output(secret, json.dumps(env).encode())
    uid, gid = launch['uid_gid']
    require(uid and Path(launch['job_home']).is_dir(), 'job HOME or job UID missing from launch record')
    print(json.dumps(dict(uid=uid, gid=gid, home=launch['job_home'],
                          group=runtime['envelope']['process_group_id'])))


def seed():
    """After the first real boot: git repo, WP14 fake-only plan/gate/submit inputs."""
    import wp14
    for name in ('state', 'git', 'claim', 'releases'):
        marker = json.loads((Path('/') / name / 'volume-set.json').read_text())
        require(marker['state'] == 'complete', 'volume set is not initialized')
    wp14.FIXTURE.mkdir(mode=0o755)
    os.chown(wp14.FIXTURE, wp14.CORE, wp14.CORE)
    home = wp14.FIXTURE / 'home'
    home.mkdir(mode=0o700)
    os.chown(home, wp14.CORE, wp14.CORE)
    control = wp14.FIXTURE / 'control'
    control.mkdir(mode=0o1777)
    control.chmod(0o1777)
    for name in ('paid', 'exec'):
        (control / name).write_text('0')
        (control / name).chmod(0o666)
    repo = Path('/git/repo')
    repo.mkdir(mode=0o755)
    os.chown(repo, wp14.CORE, wp14.CORE)
    wp14.core('/usr/bin/git', '-C', repo, 'init', '-q', '-b', 'main')
    wp14.core('/usr/bin/git', '-C', repo, 'config', 'user.name', 'Thala fixture')
    wp14.core('/usr/bin/git', '-C', repo, 'config', 'user.email', 'fixture@example.invalid')
    (repo / 'input.txt').write_text('F-GHR1 temporary fixture\n')
    os.chown(repo / 'input.txt', wp14.CORE, wp14.CORE)
    wp14.inside_repo_inputs(repo, FORGE_CASE)
    wp14.core('/usr/bin/git', '-C', repo, 'add', '.')
    wp14.core('/usr/bin/git', '-C', repo, 'commit', '-q', '-m', 'F-GHR1 fixture input')
    for name in ('worktrees', 'logs'):
        path = repo / '.git' / name
        path.mkdir(exist_ok=True)
        os.chown(path, wp14.CORE, wp14.CORE)
    shutil.copy2(wp14.FIXTURE / 'main-submit.json', wp14.FIXTURE / 'submit.json')


def run_int14_probe(mode, *args, input=None):
    result = subprocess.run([sys.executable, '-c', INT14_DB_PROBE, mode, *args],
                            input=input, capture_output=True, timeout=30, check=False)
    require(result.returncode == 0, 'F-INT14 database assertion failed')
    return result.stdout.decode().strip()


def int14_schema_status(connection):
    """READY only when this connection sees a committed M5 release schema.

    A version=6 count is not enough. Init writes schema_compat (5, 5, 5) and
    (6, 6, 6) and then sets user_version to 6 in one transaction. A missing
    table means init has not finished and stays WAIT. Any other schema stays WAIT.
    """
    try:
        user_version = connection.execute('PRAGMA user_version').fetchone()[0]
        rows = connection.execute(
            'SELECT version, min_reader, min_writer FROM schema_compat ORDER BY version'
        ).fetchall()
    except sqlite3.OperationalError:
        return 'WAIT'
    observed = tuple(tuple(row) for row in rows)
    if user_version == 6 and observed == INT14_SCHEMA_ROWS:
        return 'READY'
    return 'WAIT'


def read_int14_schema_status(path=None):
    """Read the release schema marker. A missing database is WAIT, not an error.

    URI mode=rw does not create the file. Callers that are still waiting for
    thala-init must not leave an empty database behind.
    """
    target = INT14_STATE_DB if path is None else path
    uri = 'file:' + Path(target).as_posix() + '?mode=rw'
    try:
        connection = sqlite3.connect(uri, uri=True, timeout=10)
    except sqlite3.Error:
        return 'WAIT'
    try:
        return int14_schema_status(connection)
    finally:
        connection.close()


def format_int14_ready_timeout(result):
    """Keep the probe status visible. The wait loop used to drop stderr."""

    def clip(blob):
        if isinstance(blob, (bytes, bytearray)):
            text = blob.decode('utf-8', 'replace')
        else:
            text = str(blob)
        text = re.sub(r'/home/[^/\s]+', '<home>', text)
        text = re.sub(r'/Users/[^/\s]+', '<home>', text)
        return ' '.join(text.split())[:240]

    return (
        'timed out waiting for M5 schema initialization '
        f'(exit={result.returncode} stdout={clip(result.stdout)!r} stderr={clip(result.stderr)!r})'
    )


def build_parser():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('image', nargs='?', metavar='CI_RELEASE_IMAGE')
    parser.add_argument('--self-test-mutation', action='store_true',
                        help='require 0644 and job HOME copy mutations to be rejected in temporary copies')
    parser.add_argument('--self-test-int14', action='store_true',
                        help='run the offline fake-gh contract test; no Docker or credentials')
    parser.add_argument('--int14', action='store_true',
                        help='run the F-INT14 ci-release container fixture with test-only fake gh')
    parser.add_argument('--inside', choices=INSIDE_ACTIONS, help=argparse.SUPPRESS)
    parser.add_argument('--group', help=argparse.SUPPRESS)
    return parser


def inside(action, group=None):
    if action == 'home':
        scan_home(Path(os.environ['HOME']), sys.stdin.buffer.read())
        print('HOME_CLEAN')
        return
    if action == 'job-scan':
        secret = sys.stdin.buffer.read()
        scan_home(Path(os.environ['HOME']), secret)
        scan_job_processes(group, secret)
        print('JOB_CLEAN')
        return
    if action == 'locate':
        locate_job(sys.stdin.buffer.read())
        return
    if action == 'seed':
        seed()
        return
    if action in ('int14-seed', 'int14-ready', 'int14-status', 'int14-verify'):
        require(os.geteuid() == 0, 'F-INT14 database probe requires container root')
        # Ready is in-process. The old python -c branch only counted version=6
        # and never ran: argparse rejected --inside int14-ready before inside().
        if action == 'int14-ready':
            print(read_int14_schema_status())
            return
        mode = {'int14-seed': 'seed', 'int14-status': 'status', 'int14-verify': 'verify'}[action]
        extra = (group,) if action in ('int14-status', 'int14-verify') and group else ()
        payload = sys.stdin.buffer.read() if action == 'int14-verify' else None
        print(run_int14_probe(mode, *extra, input=payload))
        return
    require(os.geteuid() == 0, 'inside setup requires container root')
    uids = read_uids(Path('/usr/share/thala/uids.env'))
    core = uids['THALA_CORE_UID'][0]
    job = uids['THALA_BUILDER_UIDS'][0]
    if action == 'prepare':
        for binary in ('thala-init', 'thala-daemon', 'thala-core', 'thala'):
            result = subprocess.run(['/opt/thala/bin/' + binary, '--build-info'],
                                    capture_output=True, check=True, timeout=30)
            require(json.loads(result.stdout).get('build_flavor') == 'release',
                    'fixture requires shipped release binaries')
        token = Path(TOKEN)
        require(token.is_file() and not token.is_symlink(), 'synced token is not a regular file')
        require(stat.S_IMODE(token.stat().st_mode) == 0o600, 'synced token must have mode 0600')
        require(token.read_bytes() == sys.stdin.buffer.read(), 'sync-creds token mismatch')
        # As in WP14, credential source files must have an owner absent from
        # image accounts. A root host runner otherwise supplies UID 0, which
        # container preflight correctly rejects. Keep the synced bytes/mode.
        accounts = {int(line.split(':')[2]) for line in Path('/etc/passwd').read_text().splitlines()}
        if token.stat().st_uid in accounts:
            available = [uid for uid in range(65530, 65500, -1) if uid not in accounts]
            require(available, 'no foreign credential owner UID is available')
            owner = available[0]
            os.chown(token, owner, owner)
        import wp14
        # Same fake shims and fake codex/claude credentials as WP14, so Core can
        # launch a real (fake-harness) job; forge settings are layered on below.
        wp14.inside_configure(FORGE_CASE)
        config = json.loads(Path(CONFIG).read_text())
        require(config['deployment'] == 'container' and config['core_uid'] == [core, core],
                'image Core UID or deployment differs from uids.env')
        require(config['forge_uid'] == [uids['THALA_FORGE_UID'][0]] * 2,
                'image forge UID differs from uids.env')
        for name, key in zip(('planner', 'builder', 'reviewer', 'candidate_test'), POOLS):
            require(config['uid_pools'][name] == [[uid, uid] for uid in uids[key]],
                    'image job UID pool differs from uids.env')
        require(config['paths']['job_home_root'] == '/claim/job-homes', 'unexpected job HOME root')
        require(config['paths']['credential_source_dir'] == '/run/thala-cred-src',
                'unexpected credential source root')
        require(config['paths']['credential_cache_dir'] == str(Path(CACHE_TOKEN).parents[1]),
                'unexpected credential cache root')
        config.update(repo_id='repo', tick_interval_ms=100)
        # Only this external temporary config enables forge. F-INT14's fake serves
        # follow-up issue GETs only, so that mode disables periodic provider refresh
        # (its unrelated startup request would fail and back off the shared forge
        # worker before the F-INT14 request is registered). F-GHR1 relies on the
        # periodic refresh reserving a request, so it keeps the hourly period.
        periodic_secs = 0 if os.environ.get('M5_GITHUB_MODE') == 'int14' else 3600
        config['forge'] = dict(repo_slug='fixture/repo', token_file='forge/token',
                               hourly_request_limit=20, periodic_secs=periodic_secs)
        # This credential fixture writes only tiny temporary volumes. Production
        # disk watermarks would otherwise hold forge on a small CI filesystem.
        config['disk'].update(warn_bytes=10 * 1024**2, critical_bytes=1024**2)
        Path(CONFIG).write_text(json.dumps(config) + '\n')
        Path(CONFIG).chmod(0o644)
        print(json.dumps(uids, sort_keys=True))
    elif action == 'ready':
        # A reserved request proves daemon's real forge path read the token;
        # the shipped exit-70 gh stub need not supply a GitHub response.
        with sqlite3.connect('file:/state/state.db?mode=ro', uri=True) as connection:
            count = connection.execute('SELECT COALESCE(SUM(requests), 0) FROM forge_api_windows').fetchone()[0]
        raise SystemExit(0 if count > 0 else 1)
    elif action == 'mutation-prepare':
        root = Path(tempfile.mkdtemp(prefix='f-ghr1-mutation-', dir='/tmp'))
        root.chmod(0o755)
        shutil.copyfile(TOKEN, root / 'token')
        (root / 'token').chmod(0o600)
        home = root / 'job-home'
        home.mkdir(mode=0o700)
        os.chown(home, job, job)
        print(str(root))
    else:
        raise AssertionError('unknown inside action')


class Driver:
    def __init__(self, root, work, secret):
        self.root, self.work, self.secret = root, work, secret
        self.prefix = 'thala-f-ghr1-' + uuid.uuid4().hex[:12]
        self.containers, self.volumes = [], []
        self.name = self.prefix + '-runtime'
        self.env = {key: value for key, value in os.environ.items() if key in
                    ('PATH', 'DOCKER_HOST', 'DOCKER_CONTEXT', 'XDG_RUNTIME_DIR')}
        self.env.update(HOME=str(work), DOCKER_CONFIG=str(work / 'docker'),
                        LANG='C.UTF-8', PYTHONDONTWRITEBYTECODE='1',
                        THALA_HOST_DISK_PATHS=str(work), THALA_HOST_DISK_CRITICAL_GIB='1',
                        THALA_HOST_DISK_HYSTERESIS_GIB='0')

    def run(self, args, label, *, check=True, **kwargs):
        result = subprocess.run([str(arg) for arg in args], env=self.env,
                                capture_output=True, timeout=60, **kwargs)
        scan_output(self.secret, result.stdout, result.stderr)
        require(not check or result.returncode == 0,
                f'{label} exit code {result.returncode} (output suppressed)')
        return result

    def dock(self, *args, check=True, **kwargs):
        return self.run(['docker', *args], 'docker ' + args[0], check=check, **kwargs)

    def exec(self, uid, *args, home=None, **kwargs):
        environment = ['--env', 'HOME=' + home] if home else []
        return self.dock('exec', '-i', '--user', f'{uid}:{uid}', *environment,
                         self.name, *args, **kwargs)

    def probe_home(self, uid, home):
        result = self.exec(uid, 'python3', PROBE, '--inside', 'home', home=home,
                           input=self.secret)
        require(result.stdout == b'HOME_CLEAN\n' and not result.stderr,
                'job HOME scan did not complete')

    def job_scan(self, uid, home, group, **kwargs):
        return self.exec(uid, 'python3', PROBE, '--inside', 'job-scan', '--group', str(group),
                         home=home, input=self.secret, **kwargs)

    def mutations(self, core, job):
        result = self.exec(0, 'python3', PROBE, '--inside', 'mutation-prepare')
        root = result.stdout.decode().strip()
        require(re.fullmatch(r'/tmp/f-ghr1-mutation-[a-z0-9_]+', root),
                'invalid mutation temporary path')
        # Parents are traversable in this separate copy so chmod 0644 really
        # makes open succeed; source-directory 0700 cannot mask the mutation.
        for uid in (core, job):
            check_denied(self.exec(uid, 'python3', '-c', READ_PROBE, root + '/token'))
        self.probe_home(job, root + '/job-home')
        self.exec(0, 'chmod', '0644', root + '/token')
        for uid in (core, job):
            result = self.exec(uid, 'python3', '-c', READ_PROBE, root + '/token', check=False)
            require(result.returncode == 3, '0644 mutation did not make token readable')
            try:
                check_denied(result)
            except AssertionError:
                continue
            raise AssertionError('0644 mutation escaped the permission assertion')
        self.exec(0, 'python3', '-c',
                  "import pathlib, sys; pathlib.Path(sys.argv[1]).write_bytes(sys.stdin.buffer.read())",
                  root + '/job-home/.copied-token', input=self.secret)
        self.exec(0, 'chown', f'{job}:{job}', root + '/job-home/.copied-token')
        result = self.exec(job, 'python3', PROBE, '--inside', 'home',
                           home=root + '/job-home', input=self.secret, check=False)
        require(result.returncode == 1 and b'job HOME contains sentinel' in result.stderr,
                'job HOME copy mutation escaped the scan assertion')
        # Process-environment mutation: a job-UID process whose own environment
        # carries GH_TOKEN must fail the same scan used on the real job.
        result = self.dock('exec', '-i', '--user', f'{job}:{job}', '--env', 'HOME=' + root + '/job-home',
                           '--env', 'GH_TOKEN=mutation', self.name, 'python3', PROBE, '--inside',
                           'job-scan', '--group', 'self', input=self.secret, check=False)
        require(result.returncode == 1 and b'token variable' in result.stderr,
                'job environment GH_TOKEN mutation escaped the scan assertion')
        self.exec(0, 'rm', '-rf', '--', root)
        print('MUTATION F-GHR1 rejected=0644,job-home-copy,job-env-token', flush=True)

    def close(self):
        errors = []
        for kind, names in (('container', self.containers), ('volume', self.volumes)):
            for name in reversed(names):
                try:
                    args = ('rm', '-f', name) if kind == 'container' else ('volume', 'rm', name)
                    result = self.dock(*args, check=False)
                    absent = b'no such container' if kind == 'container' else b'no such volume'
                    if result.returncode and absent not in result.stderr.lower():
                        errors.append(kind)
                except (AssertionError, OSError, subprocess.SubprocessError):
                    errors.append(kind)
        require(not errors, 'owned Docker resource cleanup failed')


def m5_int14_follow_up_readback_via_forge_worker_only(image):
    """F-INT14 container flow; WP18 runs it on ci-release, never with a real token."""
    require(os.geteuid() == 0, 'F-INT14 needs root to bind the fake gh and forge-owned log')
    root = Path(__file__).resolve().parents[2]
    uids = read_uids(root / 'docker/uids.env')
    require(shutil.which('docker'), 'Docker is required (rootful daemon with UID switching)')
    require(image and not image.startswith('-'), 'CI_RELEASE_IMAGE is required')
    secret = INT14_TOKEN
    forge = uids['THALA_FORGE_UID'][0]
    core = uids['THALA_CORE_UID'][0]
    issue = str(INT14_FIXTURE_ISSUE)
    title = 'm5-int14-title-' + uuid.uuid4().hex
    body = 'm5-int14-body-' + uuid.uuid4().hex
    with tempfile.TemporaryDirectory(prefix='thala-f-int14-') as folder:
        work = Path(folder)
        driver = Driver(root, work, secret)
        previous = signal.signal(signal.SIGTERM, lambda *_: sys.exit(1))
        try:
            pinned = image_id(json.loads(driver.dock('image', 'inspect', image).stdout))
            print(f'IMAGE F-INT14 image_id={pinned} flavor=ci-release', flush=True)
            host_root, source = work / 'host', work / 'source'
            for path in (host_root / 'config', host_root / 'skills', source / 'forge'):
                path.mkdir(parents=True)
            shutil.copy2(root / 'docker/tests/wp14_harness.py', host_root / 'config/wp14-harness.py')
            (source / 'forge/token').write_bytes(secret)
            (source / 'forge/token').chmod(0o600)
            fixture_path, log_path = work / 'fixture.json', work / 'calls.jsonl'
            initial_issue = {'number': INT14_FIXTURE_ISSUE, 'created_at': '2026-01-02T03:04:05Z',
                             'user': {'login': 'fixture-owner'}, 'state': 'open',
                             'repository_url': 'https://api.github.com/repos/fixture/repo',
                             'title': title, 'body': 'placeholder'}
            fixture_path.write_text(json.dumps(initial_issue), encoding='utf-8')
            log_path.touch()
            os.chown(log_path, forge, forge)
            log_path.chmod(0o600)
            driver.env.update(THALA_HOST_ROOT=str(host_root), THALA_CREDENTIAL_SOURCE=str(source),
                              THALA_CONTAINER=driver.name)
            driver.run([root / 'scripts/container/thala-ctl', 'sync-creds', '--harness', 'forge'],
                       'sync-creds --harness forge')
            require((host_root / 'creds/forge/token').read_bytes() == secret,
                    'sync-creds did not deliver fake token')
            volumes = []
            for kind in ('state', 'git', 'claim', 'releases'):
                volume = driver.prefix + '-' + kind
                driver.volumes.append(volume)
                driver.dock('volume', 'create', volume)
                volumes += ['--mount', f'type=volume,src={volume},dst=/{kind}']
            common = ['--network', 'none', '--read-only', '--security-opt=no-new-privileges',
                      '--cap-drop=ALL']
            for capability in ('DAC_OVERRIDE', 'SETUID', 'SETGID', 'CHOWN', 'FOWNER', 'KILL'):
                common += ['--cap-add=' + capability]
            common += ['--tmpfs', '/tmp:rw,nosuid,nodev,mode=1777',
                       '--tmpfs', '/run/thala:rw,nosuid,nodev,mode=0755', *volumes,
                       '--mount', f'type=bind,src={root / "docker/tests"},dst=/m5-github,readonly',
                       '--mount', f'type=bind,src={root / "docker"},dst=/wp14/source/docker,readonly',
                       '--mount', f'type=bind,src={root / "docker/tests/m5_fake_gh.py"},'
                       'dst=/usr/share/thala/ci-fake-gh,readonly',
                       '--mount', f'type=bind,src={fixture_path},dst=/tmp/m5-fake-gh-fixture.json,readonly',
                       '--mount', f'type=bind,src={log_path},dst=/tmp/m5-fake-gh-log.jsonl']
            binds = [('config', '/etc/thala'), ('skills', '/skills'),
                     ('creds', '/run/thala-cred-src')]
            prep_mounts = [item for name, dest in binds for item in
                           ('--mount', f'type=bind,src={host_root / name},dst={dest}')]
            setup = driver.prefix + '-prepare'
            driver.containers.append(setup)
            result = driver.dock('run', '--rm', '-i', '--name', setup, *common, *prep_mounts,
                                 '--env', 'M5_GITHUB_MODE=int14',
                                 '--entrypoint', 'python3', pinned, PROBE, '--inside', 'prepare',
                                 input=secret)
            require(json.loads(result.stdout) == uids, 'host/image uids.env mismatch')
            runtime_mounts = [item for name, dest in binds for item in
                              ('--mount', f'type=bind,src={host_root / name},dst={dest},readonly')]
            driver.containers.append(driver.name)

            def start():
                driver.dock('run', '-d', '--name', driver.name, *common, *runtime_mounts,
                            '--env', 'THALA_CONFIG=' + CONFIG,
                            '--env', 'THALA_CODEX_BIN=/etc/thala/wp14-codex',
                            '--env', 'THALA_CLAUDE_BIN=/etc/thala/wp14-claude',
                            '--env', 'M5_FAKE_GH_FIXTURE=/tmp/m5-fake-gh-fixture.json',
                            '--env', 'M5_FAKE_GH_LOG=/tmp/m5-fake-gh-log.jsonl', pinned)
            start()
            deadline = time.monotonic() + 120
            while True:
                result = driver.exec(0, 'python3', PROBE, '--inside', 'int14-ready', check=False)
                if result.returncode == 0 and result.stdout == b'READY\n':
                    break
                require(time.monotonic() < deadline, format_int14_ready_timeout(result))
                time.sleep(0.2)
            driver.exec(0, 'python3', PROBE, '--inside', 'int14-seed')
            cli = ('/opt/thala/bin/thala', '--config', CONFIG)
            now = int(time.time())
            record = driver.exec(core, *cli, 'intervene', 'record', '--kind', 'break_glass',
                                 '--detail', 'F-INT14 temporary fixture', '--action', 'cli_only',
                                 '--occurred', str(now - 30))
            match = re.search(r'已記錄介入 (int-[0-9]+)', record.stdout.decode())
            require(match is not None, 'break-glass fixture was not registered')
            intervention = match.group(1)
            marker = 'thala-int:' + intervention
            initial_issue.update(created_at=time.strftime('%Y-%m-%dT%H:%M:%SZ', time.gmtime(now)),
                                 title=title, body=marker + '\n' + body)
            fixture_path.write_text(json.dumps(initial_issue, ensure_ascii=False), encoding='utf-8')
            driver.exec(core, *cli, 'intervene', 'follow-up', '--intervention', intervention,
                        '--issue', issue)
            token_probe = driver.exec(core, 'python3', '-c', READ_PROBE, TOKEN, check=False)
            check_denied(token_probe)

            def db_status():
                result = driver.exec(0, 'python3', PROBE, '--inside', 'int14-status',
                                     '--group', issue, check=False)
                if result.returncode:
                    return None
                try:
                    return json.loads(result.stdout)
                except json.JSONDecodeError:
                    return None

            def wait_for(predicate, description):
                until = time.monotonic() + 60
                while time.monotonic() < until:
                    status = db_status()
                    if status and predicate(status):
                        return status
                    time.sleep(0.2)
                raise AssertionError('timed out: ' + description)

            wait_for(lambda state: state['checks'] >= 1 and state['latest_served'],
                     'forge worker did not serve follow-up registration')
            log_before = [line for line in log_path.read_text(encoding='utf-8').splitlines() if line]
            report = driver.exec(core, *cli, 'report', '--cohort', '--format', 'json',
                                 '--forge-wait-secs', '30', check=False)
            scan_output(title.encode(), report.stdout, report.stderr)
            scan_output(body.encode(), report.stdout, report.stderr)
            require(report.returncode == 0, 'Core report command failed (output suppressed)')
            wait_for(lambda state: state['requests'] >= 2 and state['checks'] >= 2
                     and state['latest_served'], 'report refresh was not served by forge worker')
            rows = [json.loads(line) for line in log_path.read_text(encoding='utf-8').splitlines() if line]
            issue_calls = [row for row in rows if any(
                isinstance(arg, str) and arg.endswith('/issues/' + issue) for arg in row['argv'])]
            old_issue_calls = [row for line in log_before if (row := json.loads(line)) and any(
                isinstance(arg, str) and arg.endswith('/issues/' + issue) for arg in row['argv'])]
            require(len(issue_calls) >= len(old_issue_calls) + 1,
                    'report did not cause a second issue readback')
            require(all(row.get('uid') == forge for row in rows),
                    'fake gh was invoked by a non-forge UID')
            require(all(not any('if-none-match' in str(arg).lower() for arg in row['argv'])
                        for row in issue_calls), 'issue readback sent If-None-Match')
            probe = driver.exec(0, 'python3', PROBE, '--inside', 'int14-verify',
                                '--group', issue,
                                input=(marker + '\n' + title + '\n' + body).encode())
            require(probe.stdout == b'INT14_DB_OK\n', 'F-INT14 store or trigger assertion failed')
            print('output_scan=PASS sources=report,sqlite-dump', flush=True)
            print('PASS F-INT14 m5_int14_follow_up_readback_via_forge_worker_only', flush=True)
        finally:
            try:
                driver.close()
            finally:
                signal.signal(signal.SIGTERM, previous)


def s8_forge_token_readonly_delivered_to_forge_uid_only(image, self_test_mutation=False):
    root = Path(__file__).resolve().parents[2]
    uids = read_uids(root / 'docker/uids.env')
    require(shutil.which('docker'), 'Docker is required (rootful daemon with UID switching)')
    require(image and not image.startswith('-'), 'CI_RELEASE_IMAGE is required')
    secret = ('f-ghr1-sentinel-' + uuid.uuid4().hex).encode()
    with tempfile.TemporaryDirectory(prefix='thala-f-ghr1-') as folder:
        work = Path(folder)
        driver = Driver(root, work, secret)
        previous = signal.signal(signal.SIGTERM, lambda *_: sys.exit(1))
        try:
            pinned = image_id(json.loads(driver.dock('image', 'inspect', image).stdout))
            print(f'IMAGE F-GHR1 image_id={pinned} flavor=ci-release', flush=True)
            host_root, source = work / 'host', work / 'source'
            for path in (host_root / 'config', host_root / 'skills', source / 'forge'):
                path.mkdir(parents=True)
            # The wp14 fake-harness shims call this helper from /etc/thala.
            shutil.copy2(root / 'docker/tests/wp14_harness.py', host_root / 'config/wp14-harness.py')
            (source / 'forge/token').write_bytes(secret)
            (source / 'forge/token').chmod(0o600)
            driver.env.update(THALA_HOST_ROOT=str(host_root), THALA_CREDENTIAL_SOURCE=str(source),
                              THALA_CONTAINER=driver.name)
            driver.run([root / 'scripts/container/thala-ctl', 'sync-creds', '--harness', 'forge'],
                       'sync-creds --harness forge')
            require((host_root / 'creds/forge/token').read_bytes() == secret,
                    'sync-creds did not deliver sentinel')
            mounts = []
            for kind in ('state', 'git', 'claim', 'releases'):
                volume = driver.prefix + '-' + kind
                driver.volumes.append(volume)
                driver.dock('volume', 'create', volume)
                mounts += ['--mount', f'type=volume,src={volume},dst=/{kind}']
            common = ['--network', 'none', '--read-only', '--security-opt=no-new-privileges',
                      '--cap-drop=ALL']
            for capability in ('DAC_OVERRIDE', 'SETUID', 'SETGID', 'CHOWN', 'FOWNER', 'KILL'):
                common += ['--cap-add=' + capability]
            common += ['--tmpfs', '/tmp:rw,nosuid,nodev,mode=1777',
                       '--tmpfs', '/run/thala:rw,nosuid,nodev,mode=0755', *mounts,
                       '--mount', f'type=bind,src={root / "docker/tests"},dst=/m5-github,readonly',
                       '--mount', f'type=bind,src={root / "docker"},dst=/wp14/source/docker,readonly']
            binds = [('config', '/etc/thala'), ('skills', '/skills'),
                     ('creds', '/run/thala-cred-src')]
            prepare_mounts = [item for name, dest in binds for item in
                              ('--mount', f'type=bind,src={host_root / name},dst={dest}')]
            setup = driver.prefix + '-prepare'
            driver.containers.append(setup)
            result = driver.dock('run', '--rm', '-i', '--name', setup, *common, *prepare_mounts,
                                 '--entrypoint', 'python3', pinned, PROBE, '--inside', 'prepare',
                                 input=secret)
            require(json.loads(result.stdout) == uids, 'host/image uids.env mismatch')
            runtime_mounts = [item for name, dest in binds for item in
                              ('--mount', f'type=bind,src={host_root / name},dst={dest},readonly')]
            driver.containers.append(driver.name)

            def start():
                driver.dock('run', '-d', '--name', driver.name, *common, *runtime_mounts,
                            '--env', 'THALA_CONFIG=' + CONFIG,
                            '--env', 'THALA_CODEX_BIN=/etc/thala/wp14-codex',
                            '--env', 'THALA_CLAUDE_BIN=/etc/thala/wp14-claude', pinned)

            core, job = uids['THALA_CORE_UID'][0], uids['THALA_BUILDER_UIDS'][0]
            forge = uids['THALA_FORGE_UID'][0]

            def wait_for(description, probe, seconds=120):
                deadline = time.monotonic() + seconds
                while True:
                    value = probe()
                    if value:
                        return value
                    require(time.monotonic() < deadline, 'timed out: ' + description)
                    time.sleep(0.2)

            # First boot on empty volumes (init chain), then seed the repo/inputs
            # as WP14 does and boot again so Core can launch a real job.
            start()
            wait_for('daemon forge path reserved a request', lambda: not driver.exec(
                0, 'python3', PROBE, '--inside', 'ready', check=False).returncode, 60)
            driver.dock('stop', '-t', '55', driver.name)
            driver.dock('rm', driver.name)
            driver.dock('run', '--rm', '--name', setup, *common, *runtime_mounts,
                        '--entrypoint', 'python3', pinned, PROBE, '--inside', 'seed')
            start()
            # The second boot's /run/thala tmpfs starts empty. Wait until root has
            # the cache copy, then check both official paths. Forge, Core and job
            # must be denied. Nothing here changes mode or owner.

            def cache_copied():
                result = driver.exec(0, 'python3', '-c', STAT_PROBE, CACHE_TOKEN, check=False)
                if result.returncode != 0 or result.stderr:
                    return None
                try:
                    info = json.loads(result.stdout)
                except json.JSONDecodeError:
                    return None
                return info if info.get('regular') and not info.get('symlink') else None

            wait_for('daemon copied forge token into the root cache', cache_copied, 60)

            def run_probe(uid, code, path, input=None):
                return driver.exec(uid, 'python3', '-c', code, path, input=input, check=False)

            assert_official_forge_token_acl(run_probe, secret, (forge, core, job))

            def quota_ready():
                data = json.loads(driver.exec(0, 'python3', '/m5-github/wp14.py', 'observe').stdout)
                return data['credential_cache_ready'] and all(
                    data['quota'].get(name, {}).get('credential_ok')
                    and data['quota'][name]['cli_present'] for name in ('codex', 'claude'))
            wait_for('fake credentials cached and harnesses discovered', quota_ready, 60)
            cli = ('/opt/thala/bin/thala', '--config', CONFIG)
            driver.exec(core, *cli, 'intake', 'open')
            driver.exec(core, *cli, 'submit', '--file', '/claim/wp14/submit.json')

            def located():
                result = driver.exec(0, 'python3', PROBE, '--inside', 'locate', input=secret,
                                     check=False)
                return json.loads(result.stdout) if result.returncode == 0 else None
            launched = wait_for('Core launched a real build job', located, 120)
            # Scan the real job: its actual HOME and every inspectable process in
            # its process group, as the job UID. The job is held by the fake
            # harness release file, so these processes are alive here.
            result = driver.job_scan(launched['uid'], launched['home'], launched['group'])
            require(result.stdout == b'JOB_CLEAN\n' and not result.stderr,
                    'real job HOME/process environment scan did not complete')
            if self_test_mutation:
                driver.mutations(core, job)
            # Scan both streams before inspecting status; never print raw
            # diagnostics even on failure (WP14c output_scan/F-SEC1 convention).
            doctor = driver.exec(core, '/opt/thala/bin/thala', '--config', CONFIG,
                                  'doctor', '--json', check=False)
            require(doctor.returncode == 0, 'thala doctor failed; output scan incomplete')
            json.loads(doctor.stdout)
            driver.dock('stop', '-t', '30', driver.name)
            driver.dock('logs', driver.name)
            print('output_scan=PASS sources=container-logs,thala-doctor', flush=True)
        finally:
            try:
                driver.close()
            finally:
                signal.signal(signal.SIGTERM, previous)
    print(f'PASS F-GHR1 {FIXTURE}', flush=True)


def main():
    args = build_parser().parse_args()
    try:
        if args.self_test_int14:
            self_test_fake_gh()
        elif args.inside:
            inside(args.inside, args.group)
        else:
            require(args.image, 'CI_RELEASE_IMAGE is required')
            if args.int14:
                m5_int14_follow_up_readback_via_forge_worker_only(args.image)
            else:
                s8_forge_token_readonly_delivered_to_forge_uid_only(args.image, args.self_test_mutation)
    except (AssertionError, OSError, ValueError, sqlite3.Error, subprocess.SubprocessError) as error:
        # No captured output, argv, environment or credential values in errors.
        print(f'FAIL F-GHR1 {error}', file=sys.stderr, flush=True)
        return 1
    return 0


if __name__ == '__main__':
    sys.exit(main())
