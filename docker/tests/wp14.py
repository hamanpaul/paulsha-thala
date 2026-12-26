#!/usr/bin/env python3
"""WP14a fake container acceptance; no result seeding or production credentials.

host: pins both input images, builds test-only derivatives, drives real
Docker/CLI transitions and prints every failure before removing owned resources.
inside: prepares temporary input, observes SQLite read-only, and runs image tests.
No Docker executable/socket is installed or mounted inside a container.
"""

import codecs
import collections
import copy
import hashlib
import json
import os
from pathlib import Path
import re
import shlex
import shutil
import signal
import sqlite3
import subprocess
import sys
import tempfile
import threading
import time
import uuid

def assert_schema(connection, manifest=Path('/opt/thala/builtin-release/manifest.json')):
    try:
        target = json.loads(manifest.read_text())['schema_version']
        if type(target) is not int or target < 5:
            raise ValueError('schema_version 必須是至少為 5 的整數')
    except (OSError, ValueError, KeyError, TypeError) as error:
        print(f'無法取得 manifest 目標版本（{error}）；改檢查資料庫內部一致性')
        target = connection.execute('SELECT MAX(version) FROM schema_compat').fetchone()[0]
    assert type(target) is int and target >= 5
    assert connection.execute('PRAGMA user_version').fetchone()[0] == target
    assert connection.execute('SELECT version, min_reader, min_writer FROM schema_compat ORDER BY version').fetchall() == [(v, v, v) for v in range(5, target + 1)]


CORE = 23003
CONFIG = '/etc/thala/daemon.json'
FIXTURE = Path('/claim/wp14')
SUITES = ('c5', 'c6', 'c8', 'lifecycle', 'uid', 'uid_daemon', 'trust',
          'skills', 'monitor', 'worktree')
LIVE = ('c4_1302_live_target_dir_inside_worktree_gives_build_id',
        'c4_1302_live_shared_target_dir_is_history_only',
        'c4_1302_live_ship_candidate_uses_temp_ref_integration_tree',
        'c4_1302_live_installed_binary_on_path_is_history_only')
TEST_TARGETS = (*SUITES, 'harvest_1302', 'wp14_candidate', 'wp14_release', 'wp14_r7', 'wp14_upgrade')
# This existing UID fixture clones a Command without its stdout redirection;
# its one libtest wrapper child therefore prints into the parent's stdout.
# Keep an explicit invocation manifest, rather than accepting arbitrary summaries.
NESTED_INVOCATIONS = {
    'uid': {'s11_6_wrapper_logs_follow_core_readable_runtime_permissions':
            ('common::ci_wrapper_child_runs_wrapper',)},
}
FIXTURES = {
    'F-C8B1': 'c8_b_container_daemon_sigkill_instance_pid_generation_unchanged',
    'F-C8A1': 'c8_a_container_core_kill_reattaches_same_generation',
    'F-C8C1': 'c8_c_container_recreate_new_instance_attempt_after_confirmed_absent',
    'F-C8C2': 'c8_c_finished_before_stop_collected_not_retried',
    'F-DR4': 's17c_10_image_upgrade_full_flow',
    'F-CT6': 'c4_1302_container_parity_candidate_binary_executed',
    'F-REL1': 'c8_d_container_hot_switch_running_job_same_generation',
    'F-C6S3': 'c6_subset_executor_config_corruption_in_container',
    'F-C6S5': 'c6_subset_timeout_classified_in_container',
    'F-X1a': 'c5_container_suite_fake_harness',
}
# Inner libtest deadline stays 1800s. The outer docker run has to outlive it:
# an equal timeout kills the container before a hung suite can flush its
# running-test line, logfile tail and process snapshot. 300s covers image
# start plus that diagnostic flush. Do not retry the suite.
LIBTEST_TIMEOUT_SECS = 1800
SUITE_OUTER_MARGIN_SECS = 300
SUITE_OUTER_TIMEOUT_SECS = LIBTEST_TIMEOUT_SECS + SUITE_OUTER_MARGIN_SECS
_OUTPUT_LOCK = threading.Lock()
_TEST_START = re.compile(r'test (\S+) \.\.\.')


def _stream_text(value):
    if value is None:
        return ''
    if isinstance(value, bytes):
        return value.decode('utf-8', errors='replace')
    return str(value)


def proc_snapshot(proc_root=Path('/proc')):
    """Return a bounded process identity list without exposing command arguments."""
    rows = ['PID PPID UID STATE COMM']
    try:
        entries = sorted((entry for entry in proc_root.iterdir() if entry.name.isdigit()),
                         key=lambda entry: int(entry.name))
    except OSError as error:
        return f'<process list unavailable: {error}>'
    for entry in entries[:256]:
        try:
            comm = (entry / 'comm').read_text().strip().replace('\n', ' ')
            status = (entry / 'status').read_text()
        except OSError:
            continue
        values = {}
        for line in status.splitlines():
            key, separator, value = line.partition(':')
            if separator and key in ('PPid', 'Uid', 'State'):
                values[key] = value.strip().split()[0] if value.strip() else '?'
        rows.append(f'{entry.name} {values.get("PPid", "?")} {values.get("Uid", "?")} '
                    f'{values.get("State", "?")} {comm}')
    if len(rows) == 1:
        rows.append('<no readable processes>')
    return '\n'.join(rows)


def _last_running_test(output):
    events = list(re.finditer(r'^test ([^\s]+) \.\.\.([^\r\n]*)$', output, re.MULTILINE))
    for event in reversed(events):
        result = event.group(2).strip()
        if result in ('ok', 'FAILED', 'ignored') or result.startswith('bench:'):
            continue
        return event.group(1)
    return None


def _emit_text(text, target):
    if not text:
        return
    print(text, end='', flush=True, file=target)
    target.flush()


def _forward_progress(text, announced, target):
    """Tee child output now and name each libtest body as soon as it starts."""
    if not text:
        return
    with _OUTPUT_LOCK:
        extra = []
        prefix = 'WP14 libtest '
        for line in text.splitlines():
            if line.startswith(prefix):
                announced.add(line[len(prefix):])
        for match in _TEST_START.finditer(text):
            name = match.group(1)
            if name not in announced:
                announced.add(name)
                extra.append(f'{prefix}{name}\n')
        _emit_text(''.join(extra) + text, target)


def _pump_pipe(pipe, chunks, announced, target):
    decoder = codecs.getincrementaldecoder('utf-8')(errors='replace')
    try:
        while True:
            data = pipe.read(4096)
            if not data:
                break
            chunks.append(data)
            _forward_progress(decoder.decode(data), announced, target)
        _forward_progress(decoder.decode(b'', final=True), announced, target)
    finally:
        pipe.close()


def _decode_chunks(chunks):
    return b''.join(chunks).decode('utf-8', errors='replace')


def _run_streaming(command, *, env, cwd, timeout, check, on_timeout):
    """Run a command while forwarding output before it exits."""
    process = subprocess.Popen(
        command, env=env, cwd=cwd, stdin=subprocess.DEVNULL,
        stdout=subprocess.PIPE, stderr=subprocess.PIPE, bufsize=0)
    stdout_chunks, stderr_chunks = [], []
    announced = set()
    threads = (
        threading.Thread(target=_pump_pipe, args=(
            process.stdout, stdout_chunks, announced, sys.stdout), daemon=True),
        threading.Thread(target=_pump_pipe, args=(
            process.stderr, stderr_chunks, announced, sys.stderr), daemon=True),
    )
    for thread in threads:
        thread.start()
    try:
        returncode = process.wait(timeout=timeout)
    except subprocess.TimeoutExpired as error:
        process.kill()
        try:
            process.wait(timeout=5)
        except subprocess.TimeoutExpired:
            pass
        for thread in threads:
            thread.join(timeout=5)
        stdout, stderr = _decode_chunks(stdout_chunks), _decode_chunks(stderr_chunks)
        error.stdout = stdout
        error.stderr = stderr
        error.output = stdout
        diagnostic_error = ''
        if on_timeout is not None:
            try:
                on_timeout(error)
            except Exception as callback_error:  # diagnostics must not hide the timeout
                diagnostic_error = f'\ntimeout diagnostics failed: {callback_error}'
        sys.stdout.flush()
        sys.stderr.flush()
        raise AssertionError(
            f'command timed out after {error.timeout}s: {shlex.join(command)}'
            f'\npartial stdout:\n{stdout or "<empty>"}'
            f'\npartial stderr:\n{stderr or "<empty>"}{diagnostic_error}') from error
    for thread in threads:
        thread.join(timeout=5)
    result = subprocess.CompletedProcess(
        command, returncode, _decode_chunks(stdout_chunks), _decode_chunks(stderr_chunks))
    if check and result.returncode:
        raise AssertionError(f'command failed ({result.returncode}): {shlex.join(command)}'
                             f'\n{result.stdout}\n{result.stderr}')
    return result


def _suite_timeout_diagnostics(suite, selection, result_log, error):
    output = _stream_text(getattr(error, 'stdout', None) or getattr(error, 'output', None))
    current = _last_running_test(output) or '<not present in captured libtest output>'
    with _OUTPUT_LOCK:
        print(f'WP14 timeout suite={suite} selection={selection} '
              f'last_running_test={current}', flush=True)
        if result_log.is_file():
            try:
                completed = result_log.read_text(errors='replace').splitlines()
            except OSError as read_error:
                completed = [f'<libtest logfile unavailable: {read_error}>']
            print('WP14 completed libtest records before timeout:\n' +
                  ('\n'.join(completed[-20:]) or '<none>'), flush=True)
        print('WP14 /proc process snapshot:\n' + proc_snapshot(), flush=True)
        sys.stdout.flush()
        sys.stderr.flush()


def run(args, *, env=None, timeout=120, check=True, on_timeout=None, stream=False, **kwargs):
    command = [str(arg) for arg in args]
    if stream:
        cwd = kwargs.pop('cwd', None)
        if kwargs:
            raise AssertionError('unsupported streaming run kwargs: ' + ', '.join(sorted(kwargs)))
        return _run_streaming(command, env=env, cwd=cwd, timeout=timeout,
                              check=check, on_timeout=on_timeout)
    try:
        result = subprocess.run(command, env=env, timeout=timeout,
                                text=True, capture_output=True, **kwargs)
    except subprocess.TimeoutExpired as error:
        diagnostic_error = ''
        if on_timeout is not None:
            try:
                on_timeout(error)
            except Exception as callback_error:  # diagnostics must not hide the timeout
                diagnostic_error = f'\ntimeout diagnostics failed: {callback_error}'
        stdout = _stream_text(getattr(error, 'stdout', None) or getattr(error, 'output', None))
        stderr = _stream_text(getattr(error, 'stderr', None))
        raise AssertionError(
            f'command timed out after {error.timeout}s: {shlex.join(command)}'
            f'\npartial stdout:\n{stdout or "<empty>"}'
            f'\npartial stderr:\n{stderr or "<empty>"}{diagnostic_error}') from error
    if check and result.returncode:
        raise AssertionError(f'command failed ({result.returncode}): {shlex.join(map(str, args))}'
                             f'\n{result.stdout}\n{result.stderr}')
    return result


def wait_for(description, probe, timeout=120):
    deadline = time.monotonic() + timeout
    while True:
        value = probe()
        if value:
            return value
        assert time.monotonic() < deadline, f'timed out: {description}'
        time.sleep(0.1)


def check_libtest(expected, output):
    """Fail closed on filtering, ignored bodies, duplicate/missing test results."""
    assert expected and len(expected) == len(set(expected)), expected
    summaries = re.findall(
        r'^test result: (ok|FAILED)\. (\d+) passed; (\d+) failed; (\d+) ignored; '
        r'(\d+) measured; (\d+) filtered out;', output, re.MULTILINE)
    assert len(summaries) == 1, ('missing/duplicate libtest summary', summaries)
    status, passed, failed, ignored, measured, filtered = summaries[0]
    assert status == 'ok' and (int(passed), int(failed), int(ignored), int(measured)) == (
        len(expected), 0, 0, 0), summaries[0]
    observed = re.findall(r'^test (\S+) \.\.\. ok$', output, re.MULTILINE)
    assert collections.Counter(observed) == collections.Counter(expected), (
        'test body missing or substituted', expected, observed, filtered)


def check_libtest_invocation(expected, output, result_log, total, children=()):
    """Validate exactly the declared invocations and the parent's own result file."""
    summaries = list(re.finditer(r'^test result: .*$', output, re.MULTILINE))
    assert len(summaries) == 1 + len(children), ('missing/duplicate libtest summary', summaries)
    for names, summary in zip(children, summaries[:-1]):
        starts = list(re.finditer(r'^running \d+ tests?$', output[:summary.start()], re.MULTILINE))
        assert starts, 'nested libtest start missing'
        check_libtest(names, output[starts[-1].start():summary.end()])
        filtered = re.search(r'; (\d+) filtered out;', summary.group())
        assert filtered and int(filtered[1]) == total - len(names), summary.group()
    # --logfile is written by this libtest process alone. Child output can
    # interrupt pretty lines, so use the actual logfile statuses for body names.
    records = [line.split(' ', 1) for line in result_log.splitlines()]
    assert records and all(len(record) == 2 and record[0] == 'ok' for record in records), records
    body = '\n'.join(f'test {name} ... {status}' for status, name in records)
    parent = summaries[-1].group()
    check_libtest(expected, body + '\n' + parent)
    filtered = re.search(r'; (\d+) filtered out;', parent)
    assert filtered and int(filtered[1]) == total - len(expected), parent


def same_job(before, after):
    for key in ('job_id', 'attempt', 'generation', 'runtime_instance_id',
                'pid', 'process_start_time', 'nonce'):
        assert before[key] == after[key], (key, before, after)


def check_planning(data, claim):
    jobs = [row for row in data['jobs']
            if row['claim_id'] == claim and row['stage_id'] == 'planning']
    results = [row for row in data['job_results']
               if any(row['job_id'] == job['job_id'] for job in jobs)]
    plans = [row for row in data['plans'] if row['claim_id'] == claim]
    assert (len(jobs) == 1 and jobs[0]['attempt'] == 1 and jobs[0]['terminal_collected']
            and len(results) == 1 and results[0]['outcome'] == 'completed'
            and results[0]['acceptance'] == 'applied'
            and len(plans) == 1 and plans[0]['adopted_decision_id']), (
                'planning must complete and be adopted once before injection', jobs, results, plans,
                data.get('core.log'), data.get('daemon-doctor'))


def confirm_retry(before, after, exit_row, lease):
    assert before['runtime_instance_id'] != after['runtime_instance_id'], (before, after)
    assert before['job_id'] == after['job_id'] and after['attempt'] == before['attempt'] + 1
    assert exit_row['reason'] == 'runtime_instance_changed', exit_row
    # Other UIDs in the pool may be leased before old-directory cleanup finishes;
    # the required boundary is confirmed absence and UID zero before retry.
    cleared = lease['processes_cleared_seq']
    assert cleared is not None and cleared < after['created_seq'], (lease, after)
    assert exit_row['observed_seq'] < after['created_seq'], (exit_row, after)


def launched_retry_on_new_runtime(runtime, before):
    after = runtime.launched()
    if not after:
        return None
    if (after['job_id'] != before['job_id']
            or after['attempt'] != before['attempt'] + 1
            or not after.get('runtime_instance_id')
            or after['runtime_instance_id'] == before.get('runtime_instance_id')):
        return None
    return after


def write_json(path, value, mode=0o644):
    path = Path(path)
    path.write_text(json.dumps(value, sort_keys=True, indent=2) + '\n')
    path.chmod(mode)


def core(*args, check=True):
    return run(args, check=check, user=CORE, group=CORE, extra_groups=[], env={
        'PATH': '/opt/harness/bin:/opt/node/bin:/opt/rust/cargo/bin:/opt/thala/bin:/usr/bin:/bin',
        'HOME': str(FIXTURE / 'home'), 'LANG': 'C.UTF-8', 'THALA_CONFIG': CONFIG,
        'GIT_CONFIG_NOSYSTEM': '1', 'GIT_CONFIG_GLOBAL': '/dev/null',
        'RUSTUP_HOME': '/opt/rust/rustup',
    })


def inside_repo_inputs(repo, case):
    """Use the known WP9 plan, gates and closing operations for every workload."""
    from wp14_harness import gate_inputs, inputs
    source = Path('/wp14/source/docker/tests/fixtures')
    gates = repo / '.thala/gates'
    gates.mkdir(parents=True)
    for name, gate in gate_inputs(source).items():
        if case == 'F-CT6' and name == 'unit':
            gate.update(how_to_execute='cargo test --offline --lib -- --nocapture',
                        required_environment='runner=cargo-test',
                        implementation_paths=['Cargo.toml', 'src/lib.rs'])
        write_json(gates / (name + '.json'), gate)
    (repo / 'wp9_candidate.py').write_text("EXPECTED = 'WP9 candidate'\n")
    waiting = (
        "deadline = time.monotonic() + 180\n"
        "while not Path('/claim/wp14/control/c6-release').exists():\n"
        " assert time.monotonic() < deadline, 'C6 fixture release timed out'\n"
        " time.sleep(.02)\n") if case in ('F-C6S3', 'F-C6S5') else ''
    (repo / 'gate.py').write_text(
        "import sys\nsys.dont_write_bytecode = True\n"
        "from pathlib import Path\nimport time, wp9_candidate\n" + waiting +
        "assert Path('wp9-output.txt').read_text().strip() == wp9_candidate.EXPECTED\n")
    if case == 'F-CT6':
        (repo / 'src').mkdir()
        (repo / '.gitignore').write_text('/target/\n')
        (repo / 'Cargo.toml').write_text(
            '[package]\nname="wp14-candidate"\nversion="0.1.0"\nedition="2021"\n')
        (repo / 'src/lib.rs').write_text(r'''
#[test]
fn candidate_runs() {
    use std::{fs, thread, time::{Duration, Instant}};
    assert_eq!(include_str!("../wp9-output.txt").trim(), "WP9 candidate");
    let executable = std::env::current_exe().unwrap();
    let path = executable.strip_prefix(std::env::current_dir().unwrap()).unwrap();
    fs::write("target/wp14-executed.json", format!(
        "{{\"path\":\"{}\",\"pid\":{}}}", path.display(), std::process::id())).unwrap();
    println!("WP14 candidate binary executed");
    let deadline = Instant::now() + Duration::from_secs(120);
    while !std::path::Path::new("/claim/wp14/control/ct6-release").exists() {
        assert!(Instant::now() < deadline, "WP14 candidate measurement timed out");
        thread::sleep(Duration::from_millis(20));
    }
}
''')
    for short in ('main', 'cancel', 'b', 'c'):
        submit, plan = inputs(source, short)
        if case == 'F-C6S5' and short == 'main':
            submit['authorization']['retry_limit'] = 1
        write_json(FIXTURE / (short + '-submit.json'), submit)
        write_json(FIXTURE / (short + '-plan.json'), plan)
    for path in repo.rglob('*'):
        if '.git' not in path.parts:
            os.chown(path, CORE, CORE)


def inside_configure(case):
    """Configure external inputs while all four persistent volumes are still empty."""
    for name in ('thala-init', 'thala-daemon', 'thala-core', 'thala'):
        assert json.loads(run(['/opt/thala/bin/' + name, '--build-info']).stdout)[
            'build_flavor'] == 'release', name
    control = FIXTURE / 'control'
    skills = Path('/skills/gen-smoke')
    skills.mkdir()
    (skills / '.complete').touch()
    skills_owner = Path('/skills').stat().st_uid
    os.chown(skills, skills_owner, skills_owner)
    os.chown(skills / '.complete', skills_owner, skills_owner)
    Path('/skills/current').symlink_to('gen-smoke')
    config = json.loads(Path('/opt/thala/daemon.default.json').read_text())
    config.update(repo_id='repo', tick_interval_ms=100, retention_secs=3600,
                  kill_grace_secs=1, straggler_grace_secs=2,
                  discovery_interval_secs=1, credential_poll_secs=1, skill_scan_interval_secs=1)
    # Test timeouts do not alter result classification or retry expectations.
    config['job_timeout_secs'] = dict(planner=180, builder=180, reviewer=180)
    if case == 'F-C6S5':
        config['job_timeout_secs']['builder'] = 1
    # M4 容器回歸沿用 M4 的派工語意。M5 的預設設定在 codex 驗收（m5-owner-69）登記前會關掉 codex 派工，
    # 容器部署還會啟用 reviewer tier 規則（m5-owner-63）；這兩項由 M5 套件（m5_codex_rc、m5_tier_selection）另外測。
    # M4 fixture 以 codex fake 當 planner，所以這裡改回 M4 相容的 Disabled，並開啟 codex 派工。
    config['reviewer_tier_rule'] = 'disabled'
    for table in config.get('harness_tables', []):
        if table['harness'] == 'codex':
            table['dispatch_enabled'] = True
    for name in ('codex', 'claude'):
        # Discovery uses the image's default free scenario. Only launch loads
        # controls, after the production environment whitelist has run.
        shim = Path('/etc/thala') / ('wp14-' + name)
        condition = '[ "${1-}" = exec ]' if name == 'codex' else '[ "${1-}" = -p ]'
        shim.write_text('#!/bin/sh\nset -eu\nunset THALA_FAKE_SCENARIO\n'
                        f'if {condition}; then\n'
                        ' export THALA_FAKE_DEBUG=1\n'
                        f' export THALA_FAKE_PAID_COUNT={control}/paid\n'
                        f' export THALA_FAKE_EXEC_COUNT={control}/exec\n'
                        ' printf "WP14 before stdout\\n"\n'
                        ' printf "WP14 before stderr\\n" >&2\n'
                        f' exec python3 /etc/thala/wp14-harness.py launch {name} {case} {FIXTURE} /opt/harness/bin/{name} "$@"\nfi\n'
                        f'exec /opt/harness/bin/{name} "$@"\n')
        shim.chmod(0o555)
        config['harness_executables'][name] = str(shim)
        config['inherited_env']['THALA_' + name.upper() + '_BIN'] = str(shim)
    write_json(CONFIG, config)
    credentials = Path('/run/thala-cred-src')
    credential_owner = credentials.stat().st_uid
    container_uids = {int(line.split(':')[2]) for line in Path('/etc/passwd').read_text().splitlines()}
    file_owner = credential_owner if credential_owner not in container_uids else 65530
    assert file_owner not in container_uids, 'fake credential owner must be absent from image'
    credentials.chmod(0o700)
    for relative in ('codex/auth.json', 'claude/.credentials.json'):
        target = credentials / relative
        target.parent.mkdir(mode=0o700, exist_ok=True)
        write_json(target, {'fixture': 'wp14-fake-only'}, 0o600)
        os.chown(target.parent, credential_owner, credential_owner)
        os.chown(target, file_owner, file_owner)


def inside_prepare(case):
    """Seed fixture inputs only after the real entrypoint completed fresh initialization."""
    markers = [json.loads((Path('/') / name / 'volume-set.json').read_text())
               for name in ('state', 'git', 'claim', 'releases')]
    assert all(marker['format_version'] == 1 and marker['state'] == 'complete'
               for marker in markers), markers
    assert len({marker['key'] for marker in markers}) == 1, markers
    assert Path('/releases/current/thala-core').is_file(), 'builtin release was not seeded'
    with sqlite3.connect('file:/state/state.db?mode=ro', uri=True) as connection:
        assert connection.execute('SELECT volume_set_key FROM volume_identity').fetchall() == [
            (markers[0]['key'],)], markers
        assert_schema(connection)
    FIXTURE.mkdir(mode=0o755)
    os.chown(FIXTURE, CORE, CORE)
    home = FIXTURE / 'home'
    home.mkdir(mode=0o700)
    os.chown(home, CORE, CORE)
    control = FIXTURE / 'control'
    control.mkdir(mode=0o1777)
    control.chmod(0o1777)
    for name in ('paid', 'exec'):
        (control / name).write_text('0')
        (control / name).chmod(0o666)
    repo = Path('/git/repo')
    repo.mkdir(mode=0o755)
    os.chown(repo, CORE, CORE)
    core('/usr/bin/git', '-C', repo, 'init', '-q', '-b', 'main')
    core('/usr/bin/git', '-C', repo, 'config', 'user.name', 'Thala fixture')
    core('/usr/bin/git', '-C', repo, 'config', 'user.email', 'fixture@example.invalid')
    (repo / 'input.txt').write_text('WP14 temporary fixture\n')
    os.chown(repo / 'input.txt', CORE, CORE)
    inside_repo_inputs(repo, case)
    core('/usr/bin/git', '-C', repo, 'add', '.')
    core('/usr/bin/git', '-C', repo, 'commit', '-q', '-m', 'WP14 fixture input')
    for name in ('worktrees', 'logs'):
        path = repo / '.git' / name
        path.mkdir(exist_ok=True)
        os.chown(path, CORE, CORE)
    shutil.copy2(FIXTURE / 'main-submit.json', FIXTURE / 'submit.json')


def inside_observe():
    tables = ('jobs', 'job_results', 'plans', 'decisions', 'gates', 'launch_refusals', 'worktrees',
              'process_tree_exits', 'uid_leases', 'runtime_instances',
              'release_records', 'release_promotions', 'image_adoptions', 'dispatch_gates',
              'derived_views', 'evidence', 'candidates')
    counts = ('claims', 'candidates', 'evidence', 'budget_ledger')
    data = {name: [] for name in tables}
    data['counts'] = {}
    data['quota'] = {}
    if Path('/state/state.db').is_file():
        with sqlite3.connect('file:/state/state.db?mode=ro', uri=True, timeout=5) as connection:
            connection.row_factory = sqlite3.Row
            present = {row[0] for row in connection.execute(
                "SELECT name FROM sqlite_master WHERE type='table'")}
            data.update({name: [dict(row) for row in connection.execute('SELECT * FROM ' + name)]
                         for name in tables if name in present})
            data['counts'] = {name: connection.execute('SELECT count(*) FROM ' + name).fetchone()[0]
                              for name in counts if name in present}
            if 'snapshots' in present:
                for (body,) in connection.execute(
                        "SELECT body_json FROM snapshots WHERE kind='quota' ORDER BY observed_seq DESC"):
                    quota = json.loads(body)['quota']
                    data['quota'].setdefault(quota['agent_model']['harness'], quota)
    data['credential_cache_ready'] = all(
        (Path('/run/thala/cred') / cached).is_file()
        and (Path('/run/thala/cred') / cached).read_bytes()
        == (Path('/run/thala-cred-src') / source).read_bytes()
        for source, cached in (('codex/auth.json', '.codex/auth.json'),
                               ('claude/.credentials.json', '.claude/.credentials.json')))
    for name in ('daemon-ready', 'core-runtime', 'core-tick', 'daemon-doctor'):
        path = Path('/state') / (name + '.json')
        data[name] = json.loads(path.read_text()) if path.is_file() else None
    instance = Path('/run/thala/instance-id')
    data['instance'] = instance.read_text().strip() if instance.is_file() else None
    current = Path('/releases/current')
    data['current'] = os.readlink(current) if current.is_symlink() else None
    data['builtin'] = json.loads(Path('/opt/thala/builtin-release/manifest.json').read_text())
    paid = FIXTURE / 'control/paid'
    data['paid'] = int(paid.read_text()) if paid.is_file() else None
    core_log = Path('/state/core.log')
    data['core.log'] = core_log.read_text(errors='replace')[-16384:] if core_log.is_file() else None
    data['logs'] = {}
    for row in data['jobs']:
        directory = Path('/claim/runtime') / f"job-{row['job_id']}@{row['attempt']}"
        entry = {}
        for name in ('launch.json', 'runtime.json', 'terminal.json'):
            path = directory / name
            entry[name] = json.loads(path.read_text()) if path.exists() else None
        for name in ('stdout.log', 'stderr.log', 'wrapper.stderr.log'):
            path = directory / name
            entry[name] = path.read_text(errors='replace')[-8192:] if path.is_file() else None
        data['logs'][f"{row['job_id']}@{row['attempt']}"] = entry
    print(json.dumps(data))


def inside_cancel_input():
    # The cancel claim has its own valid planner payload, selected from its goal.
    (FIXTURE / 'control/release').unlink()


def test_names(executable, *filters, required=True):
    listing = run([executable, *filters, '--list']).stdout
    names = [line.removesuffix(': test') for line in listing.splitlines() if line.endswith(': test')]
    assert names or not required, ('empty test suite', executable, filters, listing)
    return names


def prepare_uid_daemon_root_volumes():
    """Leave the uid_daemon root mounts blank and /state owned by Core.

    The mounts hide the image directories. A new volume is empty and root-owned,
    and an existing directory is not chowned by layout. Product identity writes
    volume-set.json only after it sees four empty roots and no database.
    """
    roots = [Path(root) for root in ('/state', '/git', '/claim', '/releases')]
    for path in roots:
        assert path.is_dir() and not path.is_symlink(), (
            'container volume is not a directory', path)
        names = {child.name for child in path.iterdir()}
        assert names <= {'lost+found'}, ('container volume is not blank', path, sorted(names))
        probe = path / '.wp14-writability-probe'
        try:
            probe.write_text('x', encoding='ascii')
        finally:
            if probe.exists():
                probe.unlink()
    state = roots[0]
    os.chown(state, CORE, CORE)
    state.chmod(0o700)
    for path in roots:
        assert not (path / 'volume-set.json').exists(), (
            'fixture must not write a volume marker', path)


def inside_suite(suite, selection='ordinary'):
    if selection == 'ordinary':
        assert os.getuid() == 40000, ('ordinary tests require a non-pool UID', os.getuid())
        image_uids = {int(line.split(':')[2]) for line in Path('/etc/passwd').read_text().splitlines()}
        assert 40000 not in image_uids, 'ordinary UID must not be an image service/pool account'
    elif selection == 'root':
        assert os.getuid() == 0, ('ignored root tests require root', os.getuid())
    if suite == 'uid_daemon' and selection == 'root':
        prepare_uid_daemon_root_volumes()
    manifest = json.loads(Path('/wp14/artifacts.json').read_text())
    executable = manifest[suite]
    filters = ['c4_1302_live_'] if selection == 'live' else (
        ['c4_1302_container_parity_candidate_binary_executed'] if selection == 'candidate' else [])
    if selection in ('live', 'candidate'):
        assert os.getuid() == 24300, ('parity must execute as candidate-test UID', os.getuid())
    all_names = test_names(executable)
    expected = test_names(executable, *filters) if filters else all_names
    ignored = test_names(executable, '--ignored', required=False)
    if selection == 'live':
        assert set(LIVE) <= set(expected), ('missing named live fixture', expected)
    elif selection == 'candidate':
        assert expected == ['c4_1302_container_parity_candidate_binary_executed'], expected
    elif selection == 'root':
        expected, filters = ignored, ['--ignored']
    else:
        expected = [name for name in expected if name not in ignored]
        filters = [arg for name in ignored for arg in ('--skip', name)]
    assert expected, ('empty selected suite', suite, selection)
    # M3 includes relative-root fixtures and child UIDs. / is read-only and a
    # root-only temporary cwd cannot be traversed after setuid. Keep cwd 0755,
    # HOME private, and every libtest invocation's output/summary independent.
    with tempfile.TemporaryDirectory(prefix='thala-wp14-suite-') as directory:
        work = Path(directory)
        work.chmod(0o755)
        home = work / 'home'
        home.mkdir(mode=0o700)
        cargo_home = work / 'cargo'
        cargo_home.mkdir()
        env = dict(os.environ, HOME=str(home), CARGO_HOME=str(cargo_home),
                   GIT_CONFIG_NOSYSTEM='1', GIT_CONFIG_GLOBAL='/dev/null')
        result_log = work / 'libtest.log'
        output = run([executable, *filters, '--test-threads=1',
                      '--format', 'pretty', '--logfile', result_log],
                     env=env, cwd=work, timeout=LIBTEST_TIMEOUT_SECS, check=False,
                     stream=True,
                     on_timeout=lambda error: _suite_timeout_diagnostics(
                         suite, selection, result_log, error))
        own_results = result_log.read_text() if result_log.is_file() else ''
    # stream=True already forwarded stdout, stderr and each running test name.
    assert output.returncode == 0, f'{suite}: libtest exited {output.returncode}'
    children = [NESTED_INVOCATIONS[suite][name] for name in expected
                if name in NESTED_INVOCATIONS.get(suite, {})]
    check_libtest_invocation(expected, output.stdout, own_results, len(all_names), children)
    print(f'WP14 verified test bodies {suite}: {len(expected)}/{len(expected)}', flush=True)


def stage_artifacts():
    artifacts = {}
    destination = Path('/wp14/tests')
    destination.mkdir()
    for line in Path('/wp14/artifacts.jsonl').read_text().splitlines():
        record = json.loads(line)
        if record.get('reason') != 'compiler-artifact' or not record.get('executable'):
            continue
        name = record['target']['name']
        if name in TEST_TARGETS and record['profile']['test']:
            target = destination / name
            shutil.copy2(record['executable'], target)
            artifacts[name] = str(target)
    assert set(artifacts) == set(TEST_TARGETS), artifacts
    write_json('/wp14/artifacts.json', artifacts)
    # M3 tests depend on daemon/Core test-support barriers. Preserve the binaries
    # compiled with these tests at their exact CARGO_BIN_EXE paths. Only the
    # separate release-acceptance image substitutes shipped release binaries.
    keep = ('thala', 'thala-core', 'thala-daemon', 'thala-installer', 'thala-fake-harness')
    temporary = Path('/wp14/bin')
    temporary.mkdir()
    for name in keep:
        source = Path('/wp14/target/debug') / name
        shutil.copy2(source, temporary / name)
    shutil.rmtree('/wp14/target')
    Path('/wp14/target/debug').mkdir(parents=True)
    for name in keep:
        shutil.move(temporary / name, Path('/wp14/target/debug') / name)


def own_test_artifacts(root=None):
    # M3 current_owner() reads current_exe metadata. Match host Cargo's ownership
    # so ordinary tests never request chown to root. Product binaries stay intact.
    root = Path('/wp14') if root is None else root
    for path in json.loads((root / 'artifacts.json').read_text()).values():
        os.chown(Path(path), 40000, 40000)


def use_shipped_binaries(root=None, shipped=None):
    root = Path('/wp14') if root is None else root
    shipped = Path('/opt/thala/bin') if shipped is None else shipped
    for name in ('thala', 'thala-core', 'thala-daemon', 'thala-installer'):
        target = root / 'target/debug' / name
        target.unlink()
        shutil.copy2(shipped / name, target)


def image_name(value):
    assert re.fullmatch(r'thala-(?:ci|wp14)-[a-zA-Z0-9_.:-]+', value), (
        'WP14 accepts only thala-ci-* / thala-wp14-* image names', value)
    return value


def check_runtime_base_proof(release, test):
    required = {'passwd', 'group', 'packages', 'opt_layout', 'scripts', 'entrypoint'}
    assert release.keys() == test.keys() == required, ('incomplete runtime-base proof', release, test)
    for toolchain in ('node', 'rust'):
        assert any(key.startswith(toolchain + '/') for key in release['opt_layout']), (
            f'missing {toolchain} toolchain in runtime-base proof', release['opt_layout'].keys())
    differences = {key: {'ci-release': release.get(key), 'ci-test': test.get(key)}
                   for key in release.keys() | test.keys() if release.get(key) != test.get(key)}
    assert not differences, ('runtime-base mismatch', differences)


class Driver:
    def __init__(self, release, test, root):
        self.root = root
        self.release_tag, self.test_tag = image_name(release), image_name(test)
        self.work = Path(tempfile.mkdtemp(prefix='thala-wp14-'))
        self.prefix = 'thala-wp14-' + uuid.uuid4().hex[:12]
        self.containers, self.volumes, self.images = [], [], []
        self.results = []
        self.docker = shutil.which('docker')
        assert self.docker, 'Docker is required for WP14 acceptance'
        self.env = {key: value for key, value in os.environ.items()
                    if key in ('PATH', 'DOCKER_HOST', 'DOCKER_CONTEXT', 'XDG_RUNTIME_DIR')}
        self.env.update(HOME=str(self.work), LANG='C.UTF-8', PYTHONDONTWRITEBYTECODE='1')

    def dock(self, *args, **kwargs):
        return run([self.docker, *args], env=self.env, **kwargs)

    def inspect_image(self, tag, flavor):
        record = json.loads(self.dock('image', 'inspect', tag).stdout)[0]
        assert record['Config']['Labels']['thala.flavor'] == flavor, record['Config']['Labels']
        print(f'IMAGE image={tag} id={record["Id"]} flavor={flavor} '
              f'labels={json.dumps(record["Config"]["Labels"], sort_keys=True)}', flush=True)
        return record['Id'], record['Config']['Labels']

    def verify_runtime_base(self):
        # Match docker/build.sh: only a clean HEAD tree can identify these
        # sources. Do not let an input image choose the identity of test code.
        status = run(['git', '-C', self.root, 'status', '--porcelain',
                      '--untracked-files=normal'], env=self.env).stdout
        assert not status, 'WP14 requires a clean worktree; commit the reviewed changes before building images'
        self.source_tree = run(['git', '-C', self.root, 'rev-parse', 'HEAD^{tree}'],
                               env=self.env).stdout.strip()
        assert re.fullmatch(r'[0-9a-f]{40}|[0-9a-f]{64}', self.source_tree), self.source_tree
        self.release, self.labels = self.inspect_image(self.release_tag, 'ci-release')
        self.test, test_labels = self.inspect_image(self.test_tag, 'ci-test')
        for image, labels in ((self.release, self.labels), (self.test, test_labels)):
            assert labels.get('org.opencontainers.image.revision') == self.source_tree, (
                'image source tree mismatch', image, self.source_tree, labels)
        for image in (self.release, self.test):
            for binary in ('thala-core', 'thala-daemon'):
                info = json.loads(self.once(image, '/opt/thala/bin/' + binary, '--build-info').stdout)
                assert info.get('source_tree') == self.source_tree, (
                    'build-info source tree mismatch', image, binary, self.source_tree, info)
        print('PASS input images and shipping binaries source_tree=' + self.source_tree, flush=True)
        # Equivalent-content proof on the pinned input images, before derivatives
        # add M3 accounts or replace executables. builtin-release contains the
        # deliberately different release/test-support manifests, not base files.
        script = r'''
import hashlib, json, os, pathlib, stat, subprocess
def sha(path):
    return hashlib.sha256(path.read_bytes()).hexdigest()
def tree(root, excluded=()):
    result = {}
    for path in [root, *sorted(root.rglob('*'))]:
        relative = str(path.relative_to(root))
        if any(relative == name or relative.startswith(name + '/') for name in excluded):
            continue
        info = path.lstat()
        result[relative] = [stat.S_IMODE(info.st_mode), info.st_uid, info.st_gid,
                            ['link', os.readlink(path)] if path.is_symlink() else
                            ['file', sha(path)] if path.is_file() else ['directory']]
    return result
print(json.dumps(dict(
    passwd=sha(pathlib.Path('/etc/passwd')), group=sha(pathlib.Path('/etc/group')),
    packages=subprocess.check_output(['dpkg-query', '-W', '-f=${Package} ${Version} ${Architecture}\n'], text=True),
    opt_layout=tree(pathlib.Path('/opt'), ('thala/bin', 'thala/builtin-release')),
    scripts=tree(pathlib.Path('/usr/share/thala')),
    entrypoint={name: sha(pathlib.Path(name)) for name in
                ('/usr/bin/tini', '/opt/thala/bin/thala-init')}
), sort_keys=True))
'''
        release = json.loads(self.once(self.release, 'python3', '-c', script).stdout)
        test = json.loads(self.once(self.test, 'python3', '-c', script).stdout)
        check_runtime_base_proof(release, test)
        for path_suffix in ('rustc', 'node'):
            target_key = next((k for k in test['opt_layout'] if k.endswith('/' + path_suffix) or k == path_suffix), None)
            assert target_key, f'toolchain binary {path_suffix} not found in opt_layout'
            tampered_test = copy.deepcopy(test)
            tampered_test['opt_layout'][target_key] = [0o755, 0, 0, ['file', '0' * 64]]
            try:
                check_runtime_base_proof(release, tampered_test)
                raise AssertionError(f'verify_runtime_base failed to reject tampered {path_suffix}')
            except AssertionError as error:
                assert f'verify_runtime_base failed to reject tampered {path_suffix}' not in str(error)
        digest = hashlib.sha256(json.dumps(release, sort_keys=True).encode()).hexdigest()
        print('PASS runtime-base equivalent-content sha256=' + digest
              + ' basis=passwd,group,dpkg-packages,opt-layout,base-scripts,tini,thala-init'
              + ' excluded=variant-bin,builtin-release', flush=True)

    def once(self, image, *args, mounts=(), user='0', timeout=120, stream=False,
             deployment_cgroup=False):
        # local_root 需從 /proc/self/cgroup 讀到實際的非根路徑。遮蔽主機 cgroup 目錄。
        cgroup_args = ()
        if deployment_cgroup:
            cgroup_args = ('--cgroupns=host', '--tmpfs', '/sys/fs/cgroup:ro,nosuid,nodev,noexec')
        name = self.prefix + '-once-' + uuid.uuid4().hex[:8]
        self.containers.append(name)
        return self.dock('run', '--rm', '--name', name, '--network', 'none', '--read-only',
                         '--user', user, '--cap-drop=ALL', '--cap-add=DAC_OVERRIDE',
                         '--cap-add=SETUID', '--cap-add=SETGID', '--cap-add=CHOWN',
                         '--cap-add=FOWNER', '--cap-add=KILL', '--security-opt=no-new-privileges',
                         '--tmpfs', '/tmp:rw,exec,nosuid,nodev,mode=1777',
                         *cgroup_args, *mounts, '--entrypoint', args[0], image, *args[1:],
                         timeout=timeout, stream=stream)

    def build_images(self):
        base_tag = self.prefix + '-base'
        self.images.append(base_tag)
        self.dock('tag', self.release, base_tag)
        test_base_tag = self.prefix + '-test-base'
        self.images.append(test_base_tag)
        self.dock('tag', self.test, test_base_tag)
        context = self.work / 'source'
        context.mkdir()
        # Explicit source allowlist: never copy .git, HOME, dot-config, or secrets.
        inputs = ('Cargo.toml', 'Cargo.lock', 'rust-toolchain.toml', 'crates',
                  'docs', 'scripts', 'docker', 'config/scheduling.json')
        for name in inputs:
            source = self.root / name
            if source.is_dir():
                shutil.copytree(source, context / name, symlinks=True,
                                ignore=shutil.ignore_patterns('target', '__pycache__', '.git'))
            else:
                (context / name).parent.mkdir(exist_ok=True)
                shutil.copy2(source, context / name)
        cargo_args = ' '.join('--test ' + name for name in TEST_TARGETS)
        source_tree = self.source_tree
        assert re.fullmatch('[0-9a-f]{40}|[0-9a-f]{64}', source_tree), source_tree
        suite_file = self.work / 'suite.Dockerfile'
        suite_file.write_text(f'''FROM {base_tag} AS build
USER root
WORKDIR /wp14/source
COPY . .
ENV CARGO_HOME=/tmp/cargo CARGO_TARGET_DIR=/wp14/target CARGO_INCREMENTAL=0 CARGO_PROFILE_DEV_DEBUG=0 THALA_BUILD_SOURCE_TREE={source_tree}
RUN mkdir -p /tmp/cargo && cp -a /opt/rust/cargo/registry /tmp/cargo/registry && chmod -R u+w /tmp/cargo && cargo test --locked -p thala-daemon --features test-support {cargo_args} --no-run --message-format=json > /wp14/artifacts.jsonl
RUN python3 docker/tests/wp14.py stage-artifacts
FROM {test_base_tag} AS m3-suite
COPY --from=build /wp14 /wp14
RUN groupadd --gid 23004 thala-m3-jobs && useradd --uid 23001 --gid 23004 --no-create-home thala-m3-a && useradd --uid 23002 --gid 23004 --no-create-home thala-m3-b && python3 /wp14/source/docker/tests/wp14.py own-test-artifacts
FROM {base_tag} AS release-suite
COPY --from=build /wp14 /wp14
RUN python3 /wp14/source/docker/tests/wp14.py use-shipped-binaries && python3 /wp14/source/docker/tests/wp14.py own-test-artifacts
''')
        self.suite = self.prefix + '-suite'
        self.images.append(self.suite)
        # Cargo.lock pins test dependencies; a release-only builder cache need
        # not contain dev-dependencies. Only this build step may fetch crates.
        # Every test execution and production runtime uses --network none.
        result = self.dock('build', '--network', 'default', '--target', 'release-suite', '-t', self.suite,
                           '-f', suite_file, context, timeout=1800)
        print(result.stdout + result.stderr, flush=True)
        self.suite, _ = self.inspect_image(self.suite, 'ci-release')
        self.m3_suite = self.prefix + '-m3-suite'
        self.images.append(self.m3_suite)
        result = self.dock('build', '--network', 'default', '--target', 'm3-suite', '-t', self.m3_suite,
                           '-f', suite_file, context, timeout=1800)
        print(result.stdout + result.stderr, flush=True)
        self.m3_suite, _ = self.inspect_image(self.m3_suite, 'ci-test')
        # A real second release with different compiled source identity; no test
        # hooks, script wrappers, manifest patching, or schema changes.
        source = context / 'crates/thala-daemon/src/bin/thala-core.rs'
        with source.open('a') as target:
            target.write('\n// WP14 compatible second release fixture.\n')
        git_env = dict(self.env, GIT_CONFIG_NOSYSTEM='1', GIT_CONFIG_GLOBAL='/dev/null')
        run(['git', 'init', '-q', context], env=git_env)
        run(['git', '-C', context, 'add', '--', *inputs], env=git_env)
        tree = run(['git', '-C', context, 'write-tree'], env=git_env).stdout.strip()
        self.candidate_tree = tree
        shutil.rmtree(context / '.git')
        candidate_file = self.work / 'candidate.Dockerfile'
        candidate_file.write_text(f'''FROM {base_tag} AS build
USER root
WORKDIR /wp14/source
COPY . .
ENV CARGO_HOME=/tmp/cargo CARGO_TARGET_DIR=/tmp/target THALA_BUILD_SOURCE_TREE={tree}
RUN mkdir -p /tmp/cargo && cp -a /opt/rust/cargo/registry /tmp/cargo/registry && chmod -R u+w /tmp/cargo && cargo build --offline --release --locked -p thala-daemon --bin thala-core
FROM {base_tag}
LABEL org.opencontainers.image.revision="{tree}"
COPY --from=build /tmp/target/release/thala-core /opt/thala/bin/thala-core
RUN chmod 0555 /opt/thala/bin/thala-core && rm -rf /opt/thala/builtin-release && python3 /usr/local/libexec/thala-builtin-release.py /opt/thala
''')
        self.candidate_tag = self.prefix + '-candidate'
        self.images.append(self.candidate_tag)
        result = self.dock('build', '--network', 'none', '-t', self.candidate_tag,
                           '-f', candidate_file, context, timeout=1800)
        print(result.stdout + result.stderr, flush=True)
        self.candidate, _ = self.inspect_image(self.candidate_tag, 'ci-release')
        # Extract artifact bytes to a temporary host file for release install.
        artifact = self.once(self.candidate, '/usr/bin/base64', '-w0', '/opt/thala/bin/thala-core')
        import base64
        self.candidate_path = self.work / 'thala-core'
        self.candidate_path.write_bytes(base64.b64decode(artifact.stdout, validate=True))
        self.candidate_path.chmod(0o555)
        self.candidate_sha = hashlib.sha256(self.candidate_path.read_bytes()).hexdigest()
        info = json.loads(self.once(self.candidate, '/opt/thala/bin/thala-core', '--release-manifest').stdout)
        assert info['binary_sha256'] == self.candidate_sha and info['build_flavor'] == 'release', info
        build = json.loads(self.once(self.candidate, '/opt/thala/bin/thala-core', '--build-info').stdout)
        assert build['source_tree'] == tree, ('candidate compiled source identity', tree, build)
        expected = hashlib.sha256(json.dumps(['git-tree', tree], separators=(',', ':')).encode()).hexdigest()
        assert info['source_tree'] == expected, ('candidate manifest BuildId', info, build)
        self.candidate_manifest = info

    def execute_case(self, label, function, image=None, flavor='ci-release'):
        try:
            function()
            self.results.append((label, True))
            print(f'PASS {label} {FIXTURES.get(label, label)} '
                  f'image_id={image or self.release} flavor={flavor}', flush=True)
        except (AssertionError, OSError, subprocess.SubprocessError, ValueError) as error:
            self.results.append((label, False))
            print(f'FAIL {label} {FIXTURES.get(label, label)}: {error}', flush=True)

    def uid_daemon_root_mounts(self):
        # Independent of lifecycle Runtime volumes. docker volume create yields an
        # empty mount; the in-container suite restores /state and the fixture
        # calls product bootstrap. Nothing here writes volume-set.json.
        label = self.prefix + '-uid-daemon-root'
        mounts = []
        for kind in ('state', 'git', 'claim', 'releases'):
            volume = label + '-' + kind
            self.dock('volume', 'create', '--label', 'thala.installer-run=' + label, volume)
            self.volumes.append(volume)
            mounts.extend(['--mount', f'type=volume,src={volume},dst=/{kind}'])
        return mounts

    def suite_case(self, suite, selection='ordinary', user=None, image=None):
        user = user or ('0:0' if selection == 'root' else '40000:40000')
        mounts = self.uid_daemon_root_mounts() if suite == 'uid_daemon' and selection == 'root' else ()
        # Outer deadline includes the inner libtest deadline plus startup and
        # diagnostic margin. stream=True keeps libtest names and timeout
        # diagnostics on the host console before this docker run returns.
        self.once(image or self.suite, '/usr/bin/tini', '-s', '--', 'python3', '/wp14/source/docker/tests/wp14.py',
                  'suite', suite, selection, mounts=mounts, user=user,
                  deployment_cgroup=(suite, selection) == ('uid', 'root'),
                  timeout=SUITE_OUTER_TIMEOUT_SECS, stream=True)

    def close(self):
        errors = []
        for path in self.work.glob('*/docker-trace.jsonl'):
            for line in path.read_text().splitlines():
                args = json.loads(line)
                if args and args[0] == 'run' and '--name' in args:
                    name = args[args.index('--name') + 1]
                    assert name.startswith(self.prefix + '-'), name
                    self.containers.append(name)
        for name in reversed(list(dict.fromkeys(self.containers))):
            result = self.dock('rm', '-f', name, check=False)
            if result.returncode and 'No such container' not in result.stderr:
                errors.append(result.stderr)
        for volume in reversed(self.volumes):
            result = self.dock('volume', 'rm', volume, check=False)
            if result.returncode:
                errors.append(result.stderr)
        for image in reversed(self.images):
            result = self.dock('image', 'rm', image, check=False)
            if result.returncode and 'No such image' not in result.stderr:
                errors.append(result.stderr)
        shutil.rmtree(self.work)
        assert not errors, ('WP14 cleanup failed', errors)


class Runtime:
    def __init__(self, driver, case):
        self.driver, self.case = driver, case
        self.name = driver.prefix + '-' + case.lower()
        self.host = driver.work / case
        for name in ('config', 'creds', 'skills'):
            (self.host / name).mkdir(parents=True)
        shutil.copy2(driver.root / 'docker/tests/wp14.py', self.host / 'config/wp14-observe.py')
        shutil.copy2(driver.root / 'docker/tests/wp14_harness.py', self.host / 'config/wp14-harness.py')
        self.volumes = {kind: driver.prefix + '-' + case.lower() + '-' + kind
                        for kind in ('state', 'git', 'claim', 'releases')}
        self.label = driver.prefix + '-' + case.lower()
        for volume in self.volumes.values():
            driver.dock('volume', 'create', '--label', 'thala.installer-run=' + self.label, volume)
            driver.volumes.append(volume)
        self.mounts = []
        for kind, volume in self.volumes.items():
            self.mounts.extend(['--mount', f'type=volume,src={volume},dst=/{kind}'])
        for directory, destination in (('config', '/etc/thala'), ('creds', '/run/thala-cred-src'),
                                       ('skills', '/skills')):
            self.mounts.extend(['--mount', f'type=bind,src={self.host / directory},dst={destination}'])
        try:
            driver.once(driver.suite, 'python3', '/wp14/source/docker/tests/wp14.py',
                        'configure', case, mounts=self.mounts)
            # Run the image entrypoint on truly empty volumes, as J2 requires.
            # The product owns VolumeSetRecord serialization, Core --init, and
            # builtin release seeding. Seed the repository only after this boot.
            self.start()
            driver.dock('stop', '-t', '55', self.name)
            driver.dock('rm', self.name)
            driver.once(driver.suite, 'python3', '/wp14/source/docker/tests/wp14.py',
                        'prepare', case, mounts=self.mounts)
            self.start()
        except (AssertionError, OSError, subprocess.SubprocessError):
            self.diagnostics()
            raise

    def start(self, image=None):
        driver = self.driver
        image = image or driver.release
        driver.containers.append(self.name)
        mounts = [arg + ',readonly' if arg.startswith('type=bind,') else arg for arg in self.mounts]
        driver.dock('run', '-d', '--name', self.name, '--label', 'thala.installer-run=' + self.label,
                    '--network', 'none', '--read-only', '--cap-drop=ALL',
                    '--cap-add=DAC_OVERRIDE', '--cap-add=SETUID', '--cap-add=SETGID',
                    '--cap-add=CHOWN', '--cap-add=FOWNER', '--cap-add=KILL',
                    '--security-opt=no-new-privileges', '--pids-limit', '4096',
                    '--tmpfs', '/run/thala:rw,nosuid,nodev,mode=0755',
                    '--tmpfs', '/tmp:rw,exec,nosuid,nodev,mode=1777',
                    *mounts, '--env', 'THALA_CONFIG=' + CONFIG,
                    '--env', 'THALA_CODEX_BIN=/etc/thala/wp14-codex',
                    '--env', 'THALA_CLAUDE_BIN=/etc/thala/wp14-claude', image)
        self.ready()

    def exec(self, *args, user='0', check=True, timeout=120):
        return self.driver.dock('exec', '--user', user, self.name, *args, check=check, timeout=timeout)

    def cli(self, *args, check=True):
        return self.exec('/opt/thala/bin/thala', '--config', CONFIG, *args,
                         user=f'{CORE}:{CORE}', check=check)

    def ready(self):
        def probe():
            result = self.exec('test', '-s', '/state/daemon-ready.json', check=False)
            if result.returncode:
                return None
            release = self.exec('test', '-x', '/releases/current/thala-core', check=False)
            if release.returncode:
                return None
            health = self.cli('health', '--quiet', check=False)
            assert health.returncode in (0, 1, 2), health.stderr
            return health.returncode == 0
        wait_for('healthy real daemon ' + self.case, probe)

    def observe(self):
        return json.loads(self.exec('python3', '/etc/thala/wp14-observe.py', 'observe').stdout)

    def wait_for(self, description, probe, timeout=120):
        try:
            return wait_for(description, probe, timeout)
        except AssertionError as error:
            # Includes mismatch_json, exact stderr, terminal facts and Core log.
            raise AssertionError(f'{error}\nWP14 diagnostics: '
                                 + json.dumps(self.observe(), sort_keys=True)) from error

    def credentials_ready(self):
        def discovered():
            data = self.observe()
            return data['credential_cache_ready'] and all(
                data['quota'].get(name, {}).get('credential_ok')
                and data['quota'][name]['cli_present'] for name in ('codex', 'claude'))
        self.wait_for('fake credentials cached and both harnesses discovered', discovered, timeout=45)

    def submit(self):
        self.credentials_ready()
        self.cli('intake', 'open')
        self.cli('submit', '--file', str(FIXTURE / 'submit.json'))
        job = self.wait_for('launched job ' + self.case, self.launched)
        check_planning(self.observe(), 'wp14-main')
        def started():
            data = self.observe()
            logs = data['logs'][f"{job['job_id']}@{job['attempt']}"]
            return all(logs[stream + '.log'] and 'WP14 before ' + stream in logs[stream + '.log']
                       for stream in ('stdout', 'stderr'))
        self.wait_for('job produced both streams before injection', started)
        return job

    def launched(self, claim='wp14-main'):
        rows = self.observe()['jobs']
        return next((row for row in reversed(rows)
                     if row['claim_id'] == claim and row['stage_id'] == 'build'
                     and row['state'] == 'launched'), None)

    def release_job(self):
        self.exec('touch', str(FIXTURE / 'control/release'))

    def collected(self, job):
        data = self.observe()
        row = next((row for row in data['jobs']
                    if (row['job_id'], row['attempt']) == (job['job_id'], job['attempt'])), None)
        return data if row and row['terminal_collected'] else None

    def finish(self, before, outcome='completed', same=True):
        self.release_job()
        data = self.wait_for('durable collection ' + self.case, lambda: self.collected(before))
        jobs = [row for row in data['jobs'] if row['job_id'] == before['job_id']]
        assert len(jobs) == before['attempt'], ('unexpected retry', jobs)
        after = next(row for row in jobs if row['attempt'] == before['attempt'])
        if same:
            same_job(before, after)
        results = [row for row in data['job_results'] if row['job_id'] == before['job_id']
                   and row['attempt'] == before['attempt']]
        assert len(results) == 1 and results[0]['outcome'] == outcome, results
        assert results[0]['acceptance'] == 'applied', results
        assert not json.loads(results[0]['mismatch_json'] or '[]'), results
        assert data['paid'] == 0, data['paid']
        if outcome == 'completed':
            logs = data['logs'][f"{before['job_id']}@{before['attempt']}"]
            assert logs['terminal.json']['exit_code'] == 0, logs
            for stream in ('stdout', 'stderr'):
                assert 'WP14 before ' + stream in logs[stream + '.log'], logs
                assert 'WP14 ' + stream + ' complete' in logs[stream + '.log'], logs
            result_seq = results[0]['result_seq']
            def advanced():
                observed = self.observe()
                attempts = [row for row in observed['jobs'] if row['job_id'] == before['job_id']]
                assert len(attempts) == before['attempt'], ('unexpected retry after collection', attempts)
                accepted = any(row['claim_id'] == before['claim_id']
                               and row['accepted_job_id'] == before['job_id']
                               and row['accepted_attempt'] == before['attempt']
                               and row['accepted_seq'] is not None for row in observed['candidates'])
                view = next((row for row in observed['derived_views']
                             if row['claim_id'] == before['claim_id'] and row['facts_seq'] >= result_seq), None)
                if not accepted or not view or not observed.get('core-tick'):
                    return None
                actions = json.loads(view['view_json'])['rendered']['actions']
                # A drain may keep the next stage Ready until image replacement.
                # Prove build advanced without requiring downstream jobs to finish.
                next_stages = ('unit-gate', 'review', 'integration-gate')
                downstream = any(row['claim_id'] == before['claim_id']
                                 and row['stage_id'] in next_stages
                                 and row['created_seq'] > result_seq for row in observed['jobs'])
                progressed = downstream or any(action == '等待 merge queue 輪次' or
                                              action.startswith('請主 agent 核准 ship candidate ') or
                                              action in ['啟動 job ' + stage for stage in next_stages]
                                              for action in actions)
                return observed if progressed and not any(
                                           action.startswith('目前受阻：') or action == '啟動 job build'
                                           for action in actions) else None
            data = self.wait_for('claim adopted build and advanced without retry ' + self.case, advanced)
            adopted_tick = data['core-tick']['tick_unix']
            def later_tick():
                observed = advanced()
                return observed if observed and observed['core-tick']['tick_unix'] > adopted_tick else None
            data = self.wait_for('later Core tick without retry ' + self.case, later_tick)
        return data, results[0]

    def diagnostics(self):
        logs = self.driver.dock('logs', '--tail', '120', self.name, check=False)
        print(logs.stdout + logs.stderr, flush=True)
        for arguments in (('/opt/thala/bin/thala', '--config', CONFIG, 'doctor', '--json'),
                          ('cat', '/run/thala/init-health.json')):
            result = self.exec(*arguments, check=False)
            print(result.stdout + result.stderr, flush=True)
        result = self.exec('python3', '/etc/thala/wp14-observe.py', 'observe', check=False)
        print(result.stdout + result.stderr, flush=True)


def check_candidate_execution(data, job, measurement):
    results = [row for row in data['job_results']
               if (row['job_id'], row['attempt']) == (job['job_id'], job['attempt'])]
    assert len(results) == 1, results
    result = results[0]
    assert (result['outcome'], result['acceptance']) == ('completed', 'applied'), result
    assert not json.loads(result['mismatch_json'] or '[]'), result
    assert json.loads(result['binding_json'])['actual_build'] == job['expected_build_id'] \
        and job['expected_build_id'], result
    logs = data['logs'][f"{job['job_id']}@{job['attempt']}"]
    launch, terminal = logs['launch.json'], logs['terminal.json']
    assert launch['kind']['gate']['runner'] == 'cargo_test', launch
    assert terminal['exit_code'] == 0 and not terminal['timed_out'], terminal
    lease = next(row for row in data['uid_leases']
                 if (row['job_id'], row['attempt']) == (job['job_id'], job['attempt']))
    assert lease['pool'] == 'candidate_test' and measurement['uid'] == lease['uid'] \
        == launch['uid_gid'][0], (lease, launch, measurement)
    assert measurement['wrapper_exe'] == '/opt/thala/bin/thala-daemon' \
        and measurement['wrapper_sha256'] == measurement['shipped_sha256'], measurement
    location = terminal['build_location']
    assert location['gate_build_succeeded'] and location['artifacts_verified'], location
    artifacts = location['executed_artifacts']
    digest = hashlib.sha256(json.dumps(['raw', measurement['sha256']], separators=(',', ':')).encode()).hexdigest()
    assert len(artifacts) == 1 and artifacts[0]['path'] == measurement['path'] \
        and artifacts[0]['digest'] == digest and artifacts[0]['unchanged_after_run'], (artifacts, measurement)
    assert 'WP14 candidate binary executed' in logs['stdout.log'], logs
    evidence = [row for row in data['evidence'] if row['origin_job_id'] == job['job_id']
                and row['origin_attempt'] == job['attempt'] and row['accepted']
                and row['verdict'] == 'pass' and row['subject_kind'] == 'candidate']
    assert len(evidence) == 1, data['evidence']
    candidate = next(row for row in data['candidates']
                     if row['candidate_id'] == evidence[0]['subject_id'])
    assert candidate['accepted_seq'] is not None, candidate
    expected = hashlib.sha256(json.dumps(['git-tree', candidate['tree_id']], separators=(',', ':')).encode()).hexdigest()
    assert job['expected_build_id'] == expected, (candidate, job, result)


def check_rel1_core_execution(core_exe, expected_path, approved_sha):
    assert core_exe['uid'] == CORE, core_exe
    assert core_exe['path'] == expected_path, (core_exe, expected_path)
    assert core_exe['sha256'] == approved_sha, (core_exe, approved_sha)


def candidate_parity(driver):
    runtime = Runtime(driver, 'F-CT6')
    try:
        builder = runtime.submit()
        runtime.release_job()
        def executing():
            data = runtime.observe()
            gate = next((row for row in data['jobs'] if row['claim_id'] == 'wp14-main'
                         and row['stage_id'] == 'unit-gate' and row['state'] == 'launched'), None)
            if not gate:
                return None
            launch = data['logs'][f"{gate['job_id']}@{gate['attempt']}"]['launch.json']
            if not launch:
                return None
            uid, gid = launch['uid_gid']
            worktree = launch['worktree_path']
            marker = runtime.exec('cat', worktree + '/target/wp14-executed.json',
                                  user=f'{uid}:{gid}', check=False)
            if marker.returncode:
                return None
            measured = json.loads(marker.stdout)
            assert measured['path'].startswith('target/'), measured
            path = worktree + '/' + measured['path']
            # Measure the running test executable and the actual wrapper process,
            # independently of the runner's eventual terminal/digest report.
            script = r'''
import hashlib, json, os, pathlib, sys
def sha(path): return hashlib.sha256(pathlib.Path(path).read_bytes()).hexdigest()
path, pid = sys.argv[1:]
assert os.readlink('/proc/' + pid + '/exe') == path
print(json.dumps(dict(sha256=sha(path), uid=os.getuid())))
'''
            observed = runtime.exec('python3', '-c', script, path, str(measured['pid']),
                                    user=f'{uid}:{gid}')
            measured.update(json.loads(observed.stdout))
            # The wrapper remains root and launches the test with its lease UID.
            # Measure each /proc executable as its own principal (no ptrace cap).
            wrapper_script = r'''
import hashlib, json, os, pathlib, sys
def sha(path): return hashlib.sha256(pathlib.Path(path).read_bytes()).hexdigest()
path = '/proc/' + sys.argv[1] + '/exe'
print(json.dumps(dict(wrapper_sha256=sha(path), wrapper_exe=os.readlink(path),
    shipped_sha256=sha('/opt/thala/bin/thala-daemon'))))
'''
            measured.update(json.loads(runtime.exec('python3', '-c', wrapper_script, str(gate['pid'])).stdout))
            return gate, measured
        gate, measured = runtime.wait_for('shipped CargoTest runner executing candidate-test binary', executing)
        runtime.exec('touch', str(FIXTURE / 'control/ct6-release'))
        runtime.finish(builder)
        data = runtime.wait_for('shipped Core collected CargoTest result', lambda: runtime.collected(gate))
        check_candidate_execution(data, gate, measured)
    finally:
        runtime.diagnostics()
        driver.dock('rm', '-f', runtime.name, check=False)


def c6_ready(runtime):
    runtime.credentials_ready()
    runtime.cli('intake', 'open')
    for short in ('b', 'c'):
        runtime.cli('submit', '--file', str(FIXTURE / (short + '-submit.json')))
    def simultaneous():
        data = runtime.observe()
        b = any(row['claim_id'] == 'wp14-b' and row['stage_id'] == 'unit-gate'
                and row['state'] == 'launched' for row in data['jobs'])
        c = any(row['claim_id'] == 'wp14-c' and row['stage_id'] == 'review'
                and row['agent_harness'] == 'claude' and row['state'] == 'launched'
                for row in data['jobs'])
        return b and c
    runtime.wait_for('C6 independent local gate B and Claude review C are running', simultaneous)
    for short in ('b', 'c'):
        check_planning(runtime.observe(), 'wp14-' + short)


def c6_finished(runtime):
    def completed():
        data = runtime.observe()
        for claim, stage in (('wp14-b', 'unit-gate'), ('wp14-c', 'review')):
            jobs = [row for row in data['jobs'] if row['claim_id'] == claim and row['stage_id'] == stage]
            if not jobs or not all(row['terminal_collected'] for row in jobs):
                return None
            for job in jobs:
                results = [row for row in data['job_results']
                           if (row['job_id'], row['attempt']) == (job['job_id'], job['attempt'])]
                assert len(results) == 1 and results[0]['outcome'] == 'completed', (job, results)
                assert results[0]['acceptance'] == 'applied', results
                if claim == 'wp14-b':
                    lease = next(row for row in data['uid_leases']
                                 if (row['job_id'], row['attempt']) == (job['job_id'], job['attempt']))
                    assert lease['pool'] == 'candidate_test', lease
            view = next((row for row in data['derived_views'] if row['claim_id'] == claim), None)
            if not view:
                return None
            actions = json.loads(view['view_json'])['rendered']['actions']
            # These jobs finish before the main agent approves a ship candidate.
            # Neither claim needs to close to prove executor failure isolation.
            if any(action.startswith('目前受阻：') for action in actions) or not any(
                    action == '等待 merge queue 輪次' or
                    action.startswith('請主 agent 核准 ship candidate ') for action in actions):
                return None
        if runtime.case == 'F-C6S3':
            view = next((row for row in data['derived_views'] if row['claim_id'] == 'wp14-main'), None)
            # ExecutorConfig routes to JobRecoveryBlocked, not NoEligibleAgentModel.
            if not view or '目前受阻：job recovery 受阻' not in json.loads(
                    view['view_json'])['rendered']['actions']:
                return None
        return data
    data = runtime.wait_for('C6 independent jobs complete and views advance after executor failure', completed)
    assert data['paid'] == 0
    main_jobs = [row for row in data['jobs'] if row['claim_id'] == 'wp14-main'
                 and row['stage_id'] == 'build']
    if runtime.case == 'F-C6S3':
        assert len(main_jobs) == 1, ('executor config error must not retry', main_jobs)
        job = main_jobs[0]
        results = [row for row in data['job_results']
                   if (row['job_id'], row['attempt']) == (job['job_id'], job['attempt'])]
        assert len(results) == 1 and (results[0]['outcome'], results[0]['failure_class'],
                                     results[0]['acceptance']) == (
                                         'failed', 'executor_config', 'applied'), results


def lifecycle(driver, case):
    runtime = Runtime(driver, case)
    try:
        if case in ('F-C6S3', 'F-C6S5'):
            c6_ready(runtime)
        before = runtime.submit()
        initial = runtime.observe()
        if case in ('F-C8A1', 'F-C8B1'):
            identity = 'daemon-ready' if case == 'F-C8B1' else 'core-runtime'
            key = 'daemon_pid' if case == 'F-C8B1' else 'pid'
            old_pid = initial[identity][key]
            runtime.exec('/bin/kill', '-KILL', str(old_pid))
            def restarted():
                data = runtime.observe()
                current = data[identity]
                return data if current and current[key] != old_pid else None
            current = wait_for('replacement ' + identity, restarted)
            runtime.ready()
            assert current['instance'] == initial['instance']
            same_job(before, runtime.launched())
            # The real CLI inspect path must remain usable after rediscovery.
            inspected = runtime.cli('inspect', '--claim', 'wp14-main',
                                    f"{before['job_id']}@{before['attempt']}")
            assert inspected.stdout.strip(), inspected.stderr
            probe = runtime.cli('doctor', '--confirm-absent',
                                f"{before['job_id']}@{before['attempt']}",
                                '--reason', 'WP14 live rediscovery probe', check=False)
            assert probe.returncode == 3 and '程序樹仍存活' in probe.stderr, probe
            runtime.finish(before)
            if case == 'F-C8B1':
                # A separate job proves that the replacement daemon's cancel
                # and collect paths work, without cancelling the identity probe.
                runtime.exec('python3', '/etc/thala/wp14-observe.py', 'cancel-input')
                runtime.cli('submit', '--file', str(FIXTURE / 'cancel-submit.json'))
                cancel_job = wait_for('job for replacement daemon cancel',
                                      lambda: runtime.launched('wp14-cancel'))
                runtime.cli('cancel', 'wp14-cancel', '--reason', 'WP14 replacement daemon cancel')
                wait_for('replacement daemon cancelled and collected job',
                         lambda: runtime.collected(cancel_job))
        elif case == 'F-C8C1':
            driver.dock('rm', '-f', runtime.name)
            runtime.start()
            after = wait_for('new attempt after confirmed absence',
                             lambda: launched_retry_on_new_runtime(runtime, before))
            data = runtime.observe()
            assert initial['instance'] != data['instance']
            exit_row = next(row for row in data['process_tree_exits']
                            if (row['job_id'], row['attempt']) == (before['job_id'], before['attempt']))
            lease = next(row for row in data['uid_leases']
                         if (row['job_id'], row['attempt']) == (before['job_id'], before['attempt']))
            confirm_retry(before, after, exit_row, lease)
            for table, count in initial['counts'].items():
                assert data['counts'][table] >= count, (table, count, data['counts'])
            runtime.finish(after)
        elif case == 'F-C8C2':
            # Freeze Core only, ensuring terminal exists and has NOT already
            # been collected before the stop boundary. No durable facts are seeded.
            runtime.exec('/bin/kill', '-STOP', str(initial['core-runtime']['pid']))
            runtime.release_job()
            def terminal_written():
                data = runtime.observe()
                entry = data['logs'][f"{before['job_id']}@{before['attempt']}"]
                return data if entry['terminal.json'] else None
            terminal_data = wait_for('terminal before container stop', terminal_written)
            assert not runtime.collected(before), 'Core collected before controlled stop'
            driver.dock('stop', '-t', '1', runtime.name)
            driver.dock('rm', runtime.name)
            runtime.start()
            data, result = runtime.finish(before, same=False)
            assert data['instance'] != terminal_data['instance']
            assert result['failure_class'] is None, result
        elif case == 'F-REL1':
            # Copy the candidate through a transient volume container; production
            # rootfs stays read-only and install traverses the real release probe.
            driver.once(driver.release, 'sh', '-ec',
                        'cp /candidate /claim/wp14/thala-core; chmod 0555 /claim/wp14/thala-core',
                        mounts=['--mount', f'type=volume,src={runtime.volumes["claim"]},dst=/claim',
                                '--mount', f'type=bind,src={driver.candidate_path},dst=/candidate,readonly'])
            manifest = driver.candidate_manifest
            assert manifest['binary_sha256'] != initial['builtin']['binary_sha256']
            assert manifest['source_tree'] != initial['builtin']['source_tree']
            runtime.cli('release', 'install', '--from', str(FIXTURE / 'thala-core'),
                        '--expect-source-tree', driver.candidate_tree)
            wait_for('candidate installed', lambda: any(
                row['binary_sha256'] == driver.candidate_sha for row in runtime.observe()['release_records']))
            runtime.cli('release', 'promote', manifest['release'], '--approve-sha256', driver.candidate_sha)
            def healthy():
                data = runtime.observe()
                return data if any(row['to_release'] == manifest['release'] and row['state'] == 'healthy'
                                   for row in data['release_promotions']) else None
            current = runtime.wait_for('healthy hot release', healthy, timeout=180)
            assert current['instance'] == initial['instance']
            assert current['core-runtime']['pid'] != initial['core-runtime']['pid']
            assert current['core-runtime']['build'] == manifest['source_tree'], current['core-runtime']
            assert current['current'] != initial['current']
            core_pid = current['core-runtime']['pid']
            expected_exe = str(Path('/releases') / current['current'] / 'thala-core')
            proc_script = r'''
import hashlib, json, os, pathlib, sys
pid = sys.argv[1]
exe = '/proc/' + pid + '/exe'
target = os.readlink(exe)
digest = hashlib.sha256(pathlib.Path(exe).read_bytes()).hexdigest()
print(json.dumps(dict(path=target, sha256=digest, uid=os.getuid())))
'''
            core_exe = json.loads(runtime.exec(
                'python3', '-c', proc_script, str(core_pid), user=f'{CORE}:{CORE}').stdout)
            check_rel1_core_execution(core_exe, expected_exe, driver.candidate_sha)
            for bad_path in ('/opt/thala/bin/thala-core', '/releases/wrong/thala-core'):
                try:
                    check_rel1_core_execution({**core_exe, 'path': bad_path}, expected_exe, driver.candidate_sha)
                    raise AssertionError('F-REL1 accepted wrong executable path')
                except AssertionError as error:
                    assert 'F-REL1 accepted wrong executable path' not in str(error)
            try:
                check_rel1_core_execution({**core_exe, 'sha256': '0' * 64}, expected_exe, driver.candidate_sha)
                raise AssertionError('F-REL1 accepted wrong executable digest')
            except AssertionError as error:
                assert 'F-REL1 accepted wrong executable digest' not in str(error)
            same_job(before, runtime.launched())
            runtime.finish(before)
        elif case in ('F-C6S3', 'F-C6S5'):
            _, result = runtime.finish(before, outcome='failed')
            expected = 'executor_config' if case == 'F-C6S3' else 'timeout'
            assert result['failure_class'] == expected and result['acceptance'] == 'applied', result
            runtime.exec('touch', str(FIXTURE / 'control/c6-release'))
            c6_finished(runtime)
            runtime.cli('status', '--claim', 'wp14-main')
        elif case == 'F-DR4':
            image_upgrade(driver, runtime, before, initial)
    finally:
        runtime.diagnostics()
        driver.dock('rm', '-f', runtime.name, check=False)


def image_upgrade(driver, runtime, before, initial):
    # Route the unmodified host CLI through a Docker adapter that only namespaces
    # its four fixed volume names and names its temporary containers. All calls
    # reach the real daemon; trace records are observations, never fake replies.
    adapter = driver.work / 'bin'
    adapter.mkdir(exist_ok=True)
    wrapper = adapter / 'docker'
    wrapper.write_text('#!/usr/bin/env python3\nimport os,sys\nsys.path.insert(0, '
                       + repr(str(driver.root / 'docker/tests')) + ')\n'
                       'import wp14\nwp14.ctl_docker()\n')
    wrapper.chmod(0o755)
    env = dict(driver.env, PATH=str(adapter) + ':' + driver.env['PATH'],
               THALA_HOST_ROOT=str(runtime.host), THALA_CONTAINER=runtime.name,
               THALA_IMAGE=driver.release_tag, THALA_DOCKER_NETWORK='none',
               THALA_HOST_DISK_PATHS=str(driver.work), WP14_DOCKER=driver.docker,
               WP14_VOLUMES=json.dumps(runtime.volumes), WP14_PREFIX=driver.prefix,
               WP14_UPGRADE_JOB=json.dumps(before),
               WP14_BEFORE_STOP=str(runtime.host / 'before-stop.json'),
               WP14_TRACE=str(runtime.host / 'docker-trace.jsonl'))
    ctl = driver.root / 'scripts/container/thala-ctl'
    log = runtime.host / 'upgrade.log'
    with log.open('w') as output:
        process = subprocess.Popen([str(ctl), 'upgrade-image', driver.candidate_tag],
                                   env=env, stdout=output, stderr=subprocess.STDOUT)
        try:
            def drain_open():
                assert process.poll() is None, log.read_text()
                data = runtime.observe()
                return data if any(row['reason'] == 'drain' and row['closed_seq'] is None
                                   for row in data['dispatch_gates']) else None
            wait_for('J8 persistent drain while job is alive', drain_open)
            same_job(before, runtime.launched())
            runtime.release_job()
            result = process.wait(timeout=240)
            assert result == 0, log.read_text() + '\nWP14 diagnostics: ' + json.dumps(runtime.observe(), sort_keys=True)
        finally:
            if process.poll() is None:
                process.terminate()
                process.wait(timeout=10)
    print(log.read_text(), flush=True)
    runtime.ready()
    # The adapter records the real old Core's collection at the stop boundary;
    # stage advancement is checked after drain reopens on the new image.
    check_upgrade_collection(json.loads((runtime.host / 'before-stop.json').read_text()), before)
    data, _ = runtime.finish(before)
    assert data['instance'] != initial['instance']
    assert len([row for row in data['jobs'] if row['job_id'] == before['job_id']]) == 1
    assert data['builtin']['binary_sha256'] == driver.candidate_sha
    assert any(row['state'] == 'healthy' and row['to_release'] == data['builtin']['release']
               for row in data['release_promotions']), data['release_promotions']
    assert not any(row['reason'] in ('drain', 'release_switch') and row['closed_seq'] is None
                   for row in data['dispatch_gates']), data['dispatch_gates']
    state = json.loads((runtime.host / 'image-upgrade.json').read_text())
    assert state['previous_image'] == driver.release and state['image'] == driver.candidate_tag, state
    for table, count in initial['counts'].items():
        assert data['counts'][table] >= count, (table, count, data['counts'])
    trace = [json.loads(line) for line in (runtime.host / 'docker-trace.jsonl').read_text().splitlines()]
    stop_index = next(i for i, args in enumerate(trace) if args[0] == 'stop')
    assert any(args[0] == 'exec' and 'drain' in args for args in trace[:stop_index]), trace
    assert any(args[0] == 'exec' and '--strict' in args for args in trace[stop_index:]), trace
    # 重新派工時，daemon 先登記 worktree，最後才把權限交給租約 UID 與 Core。
    # 避開交付中的目錄。doctor 只跑一次，權限或其他檢查失敗都直接回報。
    runtime.wait_for('升級後的 worktree 完成交付', lambda: worktrees_handed_off(runtime.observe()))
    runtime.cli('doctor', '--strict')


def worktrees_handed_off(data):
    ready = {(job['job_id'], job['attempt']) for job in data['jobs'] if job['state'] == 'ready'}
    return not any(row['deleted_seq'] is None and (row['job_id'], row['attempt']) in ready
                   for row in data['worktrees'])


def check_upgrade_collection(data, before):
    jobs = [row for row in data['jobs'] if row['job_id'] == before['job_id']]
    assert len(jobs) == before['attempt'], ('upgrade retried job', jobs)
    assert next(row for row in jobs if row['attempt'] == before['attempt'])['terminal_collected'], jobs
    results = [row for row in data['job_results']
               if (row['job_id'], row['attempt']) == (before['job_id'], before['attempt'])]
    assert len(results) == 1 and (results[0]['outcome'], results[0]['acceptance']) \
        == ('completed', 'applied') and not json.loads(results[0]['mismatch_json'] or '[]'), results


def ctl_docker():
    args = sys.argv[1:]
    volumes = json.loads(os.environ['WP14_VOLUMES'])
    translated = []
    for arg in args:
        for key, name in volumes.items():
            if arg == 'thala-' + key:
                arg = name
            arg = arg.replace('src=thala-' + key + ',', 'src=' + name + ',')
        translated.append(arg)
    if translated and translated[0] == 'run' and '--name' not in translated:
        translated[1:1] = ['--name', os.environ['WP14_PREFIX'] + '-ctl-' + uuid.uuid4().hex[:8]]
    if translated and translated[0] == 'run':
        # Keep the fixture harness resolution identical after thala-ctl recreates
        # the container. These paths are in the existing fixture config mount.
        translated[1:1] = ['--env', 'THALA_CODEX_BIN=/etc/thala/wp14-codex',
                           '--env', 'THALA_CLAUDE_BIN=/etc/thala/wp14-claude']
    assert not any(arg in ('--privileged', '--pid=host', '--network=host') for arg in translated)
    if translated and translated[0] == 'stop' and os.environ['THALA_CONTAINER'] in translated[1:]:
        # Observe before forwarding the real stop, so a fast upgrade cannot race
        # the host's polling of the old container. No state or reply is seeded.
        data = json.loads(run([os.environ['WP14_DOCKER'], 'exec', '--user', '0',
                              os.environ['THALA_CONTAINER'], 'python3',
                              '/etc/thala/wp14-observe.py', 'observe']).stdout)
        check_upgrade_collection(data, json.loads(os.environ['WP14_UPGRADE_JOB']))
        write_json(os.environ['WP14_BEFORE_STOP'], data)
    with open(os.environ['WP14_TRACE'], 'a') as trace:
        trace.write(json.dumps(translated) + '\n')
    os.execv(os.environ['WP14_DOCKER'], [os.environ['WP14_DOCKER'], *translated])


def host(release, test):
    root = Path(__file__).resolve().parents[2]
    driver = Driver(release, test, root)
    # KeyboardInterrupt still executes cleanup. No global signal handlers survive.
    previous = signal.signal(signal.SIGTERM, lambda *_: (_ for _ in ()).throw(KeyboardInterrupt()))
    try:
        driver.dock('info')  # Missing Docker is an explicit nonzero prerequisite failure.
        driver.verify_runtime_base()
        driver.build_images()
        driver.execute_case('F-REL1-root-regression', lambda: driver.suite_case(
            'wp14_release', 'root', image=driver.m3_suite), image=driver.m3_suite, flavor='ci-test')
        driver.execute_case('F-DR4-doctor-failure-regression', lambda: driver.suite_case(
            'wp14_upgrade', image=driver.m3_suite), image=driver.m3_suite, flavor='ci-test')
        for selection in ('ordinary', 'root'):
            driver.execute_case('WP14-r7-' + selection, lambda selection=selection: driver.suite_case(
                'wp14_r7', selection, image=driver.m3_suite), image=driver.m3_suite, flavor='ci-test')
        for case in ('F-C8B1', 'F-C8A1', 'F-C8C1', 'F-C8C2', 'F-DR4', 'F-REL1',
                     'F-C6S3', 'F-C6S5'):
            driver.execute_case(case, lambda case=case: lifecycle(driver, case))
        def parity():
            driver.suite_case('harvest_1302', 'live', '24300:24300')
            driver.suite_case('wp14_candidate', 'candidate', '24300:24300')
            candidate_parity(driver)
        driver.execute_case('F-CT6', parity, image=driver.release)
        for suite in SUITES:
            label = 'F-X1a' if suite == 'c5' else 'M3-' + suite
            # C5 validates the release executables. M3's passive Core, crash
            # barriers and shortened restart deadlines require test-support;
            # execute those on ci-test, without changing any Rust expectation.
            image = driver.suite if suite == 'c5' else driver.m3_suite
            flavor = 'ci-release' if suite == 'c5' else 'ci-test'
            driver.execute_case(label, lambda suite=suite, image=image: driver.suite_case(
                suite, image=image), image=image, flavor=flavor)
            if suite in ('uid', 'uid_daemon', 'trust', 'skills', 'monitor', 'worktree'):
                driver.execute_case('M3-' + suite + '-root', lambda suite=suite: driver.suite_case(
                    suite, 'root', image=driver.m3_suite), image=driver.m3_suite, flavor='ci-test')
        for fixture, reason in (
                ('F-X0a', 'prod image acceptance belongs to the next subpackage'),
                ('F-X1b F-X4a F-X6a F-Q5 F-B7 F-CRED7',
                 'real credentials/harnesses belong to the next subpackage')):
            print(f'DEFERRED {fixture}: {reason}', flush=True)
        failed = [name for name, passed in driver.results if not passed]
        print(f'WP14 passed={len(driver.results) - len(failed)} failed={len(failed)} '
              f'failed_cases={json.dumps(failed)}', flush=True)
        return 1 if failed else 0
    finally:
        signal.signal(signal.SIGTERM, previous)
        driver.close()


if __name__ == '__main__':
    try:
        mode = sys.argv[1]
        if mode == 'host':
            sys.exit(host(*sys.argv[2:]))
        elif mode == 'configure':
            inside_configure(sys.argv[2])
        elif mode == 'prepare':
            inside_prepare(sys.argv[2])
        elif mode == 'observe':
            inside_observe()
        elif mode == 'cancel-input':
            inside_cancel_input()
        elif mode == 'suite':
            inside_suite(*sys.argv[2:])
        elif mode == 'stage-artifacts':
            stage_artifacts()
        elif mode == 'use-shipped-binaries':
            use_shipped_binaries()
        elif mode == 'own-test-artifacts':
            own_test_artifacts()
        else:
            raise AssertionError('unknown WP14 mode ' + mode)
    except (AssertionError, OSError, subprocess.SubprocessError, ValueError) as failure:
        print(f'FAIL WP14: {failure}', file=sys.stderr, flush=True)
        sys.exit(1)
