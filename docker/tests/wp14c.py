#!/usr/bin/env python3
"""WP14c: host-only real jobs on an immutable, source-pinned prod image.

No build, direct AI invocation, credential reads other than the in-memory
value comparison set (never printed or written), or result injection. The only
credential delivery is thala-ctl sync-creds. Raw subprocess output is captured,
scanned and never printed. Container output is scanned before projection; all
owned containers, volumes, and delivered credential copies are removed in finally.
Four one-job claim budgets bound cost; this driver never retries a real job.
"""
import collections
import json
import math
import os
from pathlib import Path
import re
import shutil
import signal
import subprocess
import sys
import tempfile
import time
import uuid

FIXTURES = {
    'F-X4a': ('x4_real_four_harness_discover_evidence', ('codex', 'claude', 'pi')),
    'F-X1b': ('c5_container_real_codex_claude_observed_equals_selected', ('codex', 'claude')),
    'F-Q5': ('x5_real_quota_change_reflected_container', ('claude',)),
    'F-X6a': ('s9_6_container_new_skill_visible_real_job', ()),
    'F-CRED7': ('x5_real_credential_removal_container', ('claude',)),
    'F-B7': ('x7_real_pi_fallback_evidence', ('pi',)),
}
CREDENTIALS = {'codex': '.codex/auth.json', 'claude': '.claude/.credentials.json', 'pi': 'pi/key'}
# Same primary/alternate source layouts as thala-ctl sync-creds (primary first).
CREDENTIAL_ALTERNATES = {'codex': ('codex/auth.json',), 'claude': ('claude/.credentials.json',), 'pi': ()}
MODEL = {'codex': 'gpt-6-luna', 'claude': 'claude-haiku-5-5', 'pi': 'claude-haiku-5-5'}
# Code <-> TOKEN branch table (codes T01..T10 are the only scan labels that leave
# the container; their names would match TOKEN, so the table lives only here):
#   T01 sk-ant-          T02 sk-proj-        T03 sk-<16+ chars>   T04 bearer
#   T05 access token     T06 refresh token   T07 authorization header
#   T08 api-key/auth-token/client-secret assignment
#   T09 JSON key api_key/apikey/id_token     T10 JWT-like eyJ... value
TOKEN = re.compile(rb'(?i)(sk-ant-|sk-proj-|sk-[a-z0-9_-]{16,}|\bbearer\b|'
                   rb'access[_-]?token|refresh[_-]?token|authorization\s*[:=]|'
                   rb'(?:api[_-]?key|auth[_-]?token|client[_-]?secret)\s*["\x27]?\s*[:=]|'
                   rb'"(?:api_key|apikey|id_token)"\s*:|eyJ[a-zA-Z0-9_-]{12,}\.[a-zA-Z0-9_-]+\.)')
# Planner job_timeout_secs (also written to the daemon config in setup()).
# The collection wait must cover launch scheduling + the whole job timeout +
# stragglers reaping, terminal collection and the separate plan adoption tick;
# 120 s of margin is that bounded allowance (derived, not open-ended).
PLANNER_JOB_TIMEOUT_SECS = 180
COLLECTION_MARGIN_SECS = 120
COLLECTION_WAIT_SECS = PLANNER_JOB_TIMEOUT_SECS + COLLECTION_MARGIN_SECS
CONFIG = '/etc/thala/daemon.json'
PROBE = '/wp14c/wp14c_probe.py'
# Upper bound for the host output bytes piped into the scan-final container.
# Shared with the probe (contract.SCAN_FINAL_STDIN_MAX); over the limit is fail-closed.
SCAN_FINAL_STDIN_MAX = 32 * 1024 * 1024


def mount_dst(spec):
    """Extract destination path from a Docker --mount parameter specification."""
    for part in spec.split(','):
        for prefix in ('dst=', 'target=', 'destination='):
            if part.startswith(prefix):
                return part[len(prefix):]
    return None


def deduplicate_mounts(*mount_lists):
    """Combine and deduplicate --mount parameter sequences by destination.
    Preserves order; only the first appearance of each destination is kept.
    """
    combined = []
    seen = set()
    for ml in mount_lists:
        it = iter(ml)
        for item in it:
            if item == '--mount':
                spec = next(it, None)
                if spec is None:
                    combined.append(item)
                    break
                dst = mount_dst(spec)
                if dst is not None:
                    if dst in seen:
                        continue
                    seen.add(dst)
                combined.extend(['--mount', spec])
            else:
                combined.append(item)
    return combined


def extract_subcommand(args):
    """Extract clean command/subcommand identifiers without arguments or path contents."""
    str_args = [str(a) for a in args]
    if not str_args:
        return 'unknown'
    for i, a in enumerate(str_args):
        if Path(a).name == 'thala-ctl':
            sub = 'thala-ctl'
            for next_arg in str_args[i + 1:]:
                if not next_arg.startswith('-'):
                    sub = f'thala-ctl {next_arg}'
                    break
            return sub
    if str_args[0] == 'docker':
        if len(str_args) > 1:
            c1 = str_args[1]
            if c1 in ('volume', 'image', 'container', 'network', 'system') and len(str_args) > 2:
                c2 = str_args[2]
                if not c2.startswith('-'):
                    return f'docker {c1} {c2}'
            return f'docker {c1}'
        return 'docker'
    if str_args[0] == 'git':
        it = iter(str_args[1:])
        for a in it:
            if a == '-C':
                next(it, None)
                continue
            if not a.startswith('-'):
                return f'git {a}'
        return 'git'
    return Path(str_args[0]).name


class Failure(Exception):
    """Only fixed driver diagnostics belong in this exception (never raw data)."""


class DetailedFailure(Failure):
    """A Failure that also carries safe structured details for the fixture row."""

    def __init__(self, reason, details):
        super().__init__(reason)
        self.details = details


def redact_tokens(value):
    """Recursively mask any string that matches the TOKEN pattern."""
    if isinstance(value, str):
        return '<redacted>' if token_hit(value.encode('utf-8', errors='replace')) else value
    if isinstance(value, dict):
        return {redact_tokens(k) if isinstance(k, str) else k: redact_tokens(v) for k, v in value.items()}
    if isinstance(value, (list, tuple)):
        return [redact_tokens(v) for v in value]
    return value


def related_doctor_entries(doctor, claim, job_ids):
    """Doctor entries about this claim/job: kind and token-masked detail only."""
    entries = doctor.get('entries', []) if isinstance(doctor, dict) else doctor
    related = []
    for entry in entries if isinstance(entries, list) else []:
        if not isinstance(entry, dict):
            continue
        job = entry.get('job')
        job_id = job.get('job') if isinstance(job, dict) else job
        if entry.get('claim') == claim or (job_id and job_id in job_ids):
            kind = entry.get('kind')
            related.append({'kind': redact_tokens(kind) if isinstance(kind, str) else None,
                            'detail': redact_tokens(str(entry.get('detail', ''))[:300])})
    return related[:20]


def collection_diagnostics(state, doctor):
    """details.collection_state: probe DB facts plus claim/job related doctor entries."""
    job_ids = {j.get('job_id') for j in state.get('jobs', [])}
    return redact_tokens(dict(state, doctor=related_doctor_entries(doctor, state.get('claim'), job_ids)))


def require(value, reason):
    if not value:
        raise Failure(reason)


# Real credential values read in memory from THALA_WP14C_CRED_SOURCE with the
# probe's field whitelist. Never printed, written, or put in evidence.
_HOST_VALUES = []


def load_host_values(source):
    """Read only sync-creds credential files; keep selected values in memory."""
    if source is None:
        return []
    import stat
    import wp14c_probe

    source = Path(source)
    values = set()
    for harness, relative in CREDENTIALS.items():
        candidates = (relative,) + CREDENTIAL_ALTERNATES[harness]
        if harness == 'pi' and '.pi/key' not in candidates:
            candidates += ('.pi/key',)
        for candidate in candidates:
            path = source / candidate
            try:
                mode = path.lstat().st_mode
            except FileNotFoundError:
                continue
            except OSError as error:
                raise Failure(f'{harness} credential value load failed ({type(error).__name__})') from None
            if not stat.S_ISREG(mode):
                continue
            try:
                # _file_values intentionally treats I/O errors as an empty result
                # for in-container scans, so verify readability before using it.
                path.read_bytes()
                for value in wp14c_probe._file_values(path):
                    wp14c_probe._add_value(values, value)
            except Exception as error:
                raise Failure(f'{harness} credential value load failed ({type(error).__name__})') from None
            break
    return sorted(values)


def token_hit(raw):
    """TOKEN pattern or any known real credential value in the captured bytes."""
    if TOKEN.search(raw):
        return True
    return any(v in raw for v in _HOST_VALUES)


def credential_inventory(source):
    # Existence only. Never read bytes, fall back to HOME, or enumerate host config.
    return {h: relative for h, relative in CREDENTIALS.items()
            if source is None or not any((source / candidate).is_file()
                                         for candidate in (relative,) + CREDENTIAL_ALTERNATES[h])}


def case(rows, fixture, missing, body):
    name, needs = FIXTURES[fixture]
    if fixture == 'F-X6a':
        needs = () if any(h not in missing for h in ('codex', 'claude')) else ('codex', 'claude')
    absent = [missing[h] for h in needs if h in missing]
    row = {'fixture': fixture, 'name': name, 'result': 'DEFERRED' if absent else 'FAIL'}
    if absent:
        row['missing'] = absent
        row['reason'] = 'credential source unset or required file missing'
    else:
        try:
            row['details'] = body()
            row['result'] = 'PASS'
        except Exception as error:
            if isinstance(error, DetailedFailure):
                row['details'] = error.details
            # subprocess/JSON/OSError strings can contain credential bytes/paths.
            row['reason'] = str(error) if isinstance(error, Failure) else type(error).__name__
    rows.append(row)


def overall(rows, leaked):
    if leaked or not rows or any(row['result'] == 'FAIL' for row in rows):
        return 'FAIL'
    return 'DEFERRED' if any(row['result'] == 'DEFERRED' for row in rows) else 'PASS'


class JobLimit:
    def __init__(self):
        self.submitted = 0
        self.seen = set()

    def reserve(self):
        require(self.submitted < 6, 'real job submission limit exceeded')
        self.submitted += 1

    def observe(self, rows):
        self.seen.update((r['job_id'], r['attempt']) for r in rows)
        require(len(self.seen) <= 6, 'real job attempt limit exceeded')


def check_image(record, source_tree):
    labels = record['Config'].get('Labels') or {}
    require(labels.get('thala.flavor') == 'prod', 'input is not prod')
    require(labels.get('org.opencontainers.image.revision') == source_tree, 'image source tree mismatch')
    require(labels.get('thala.harness-absent') == '', 'prod must contain all five harnesses')
    require(re.fullmatch(r'sha256:[0-9a-f]{64}', record['Id']), 'invalid immutable image id')
    require(record['Config'].get('Entrypoint') == [
        '/usr/bin/tini', '-s', '--', '/opt/thala/bin/thala-init'], 'unexpected prod entrypoint')


def check_discover(data, manifest, config):
    records = data['discovered']
    require(collections.Counter(r['harness'] for r in records) == collections.Counter(
        ('codex', 'claude', 'agy', 'pi', 'copilot')), 'discover must include exactly five harnesses')
    tables = {t['harness']: t for t in config['harness_tables']}
    require(set(tables) == {'codex', 'claude', 'agy', 'pi', 'copilot'},
            'default config must include exactly five harness tables')
    require(tables['copilot']['dispatch_enabled'] is False,
            'copilot dispatch must remain disabled by default')
    require(set(manifest) == {'codex', 'claude', 'agy', 'pi', 'copilot'},
            'harness versions must include exactly five harnesses')
    for record in records:
        h = record['harness']
        expected_models = config['api_profiles'][0]['models'] if h == 'pi' else tables[h]['models']
        owner_disabled = h == 'copilot' and record.get('unavailable_reason') == 'owner_disabled'
        if owner_disabled:
            require(check_copilot_owner_disabled(record), 'copilot owner-disabled discovery mismatch')
            expected_models = []
        else:
            require(record.get('unavailable_reason') is None, 'unexpected harness unavailable reason')
            require(record['cli_present'] and record['version'] == manifest[h],
                    'discover installation/version mismatch')
        require(record['available_models'] == expected_models, 'discover model declarations mismatch')
        require(record['login'] == ('unknown' if h in ('agy', 'copilot') else 'logged_in'),
                'discover login mismatch')
        require(record['quota_readable'] is False, 'discover quota readability mismatch')
        require(record['skill_support'] == tables[h]['skill_support'], 'discover skill support mismatch')
    require(tables['agy']['dispatch_enabled'] is False, 'agy dispatch must remain disabled')
    return {'discovered': records}


def check_copilot_owner_disabled(record):
    return (record.get('unavailable_reason') == 'owner_disabled'
            and record.get('cli_present') is True
            and record.get('version') is None
            and record.get('available_models') == []
            and record.get('login') == 'unknown'
            and record.get('quota_readable') is False)


def check_planning(record, require_skills):
    job, result = record['job'], record['result']
    launch, runtime, terminal = (record[k] for k in ('launch', 'runtime', 'terminal'))
    selected = {'harness': job['agent_harness'], 'model': job['agent_model']}
    require(job['stage_id'] == 'planning' and job['persona'] == 'planner'
            and job['attempt'] == 1 and job['terminal_collected'], 'planning job not collected once')
    require(result['outcome'] == 'completed' and result['acceptance'] == 'applied'
            and not json.loads(result['mismatch_json'] or '[]') and record['adopted'], 'planning result not adopted')
    require(terminal['exit_code'] == 0 and not terminal['timed_out'], 'harness exited unsuccessfully')
    require(launch['agent_model'] == selected == terminal['observed_agent_model'], 'C5 observed model mismatch')
    require(launch['isolation'] == runtime['isolation'] == 'uid_separated'
            and launch['uid_gid'][0] == record['lease_uid']
            and record['lease_uid'] not in (0, record['core_uid']), 'job lacks UID separation')
    pinned = sorted([e['name'], e['digest']] for e in record['pinned']['entries'] if e['validation'] == 'valid')
    require(launch['skill_list_digest'] == record['pinned']['body_digest']
            and sorted(launch['materialized_skills']) == sorted(terminal['skills_after']) == pinned,
            'pinned/materialized skill mismatch')
    if require_skills:
        used = terminal['used_skills']
        require(pinned and terminal['skill_usage_reported'] and used
                and all(pair in pinned for pair in used)
                and sorted(used) == sorted(json.loads(result['used_skills_json']))
                and all(pair[0] in record['skill_reads'] for pair in used), 'skill usage evidence incomplete')
    return {'job': job['job_id'], 'attempt': job['attempt'], 'harness': job['agent_harness'],
            'selected': selected['model'], 'observed': terminal['observed_agent_model']['model'],
            'launched_unix': runtime['launched_unix'], 'isolation': launch['isolation'],
            'skill_list_digest': launch['skill_list_digest'], 'pinned': pinned,
            'materialized': len(launch['materialized_skills']), 'used': terminal['used_skills'],
            'usage': record.get('usage')}


def check_quota(events, quota, launched):
    windows = {}
    for event in events:
        if event.get('type') == 'rate_limit_event':
            for key, value in event.get('rate_limit_info', {}).get('unifiedWindows', {}).items():
                if key in ('seven_day', 'five_hour'):
                    windows[key] = value
    require(set(windows) == {'seven_day', 'five_hour'}, 'real quota event lacks weekly or 5h window')
    for kind, field in (('seven_day', 'weekly'), ('five_hour', 'five_hour')):
        value = windows[kind]
        used = value.get('utilization')
        require(isinstance(used, (int, float)) and math.isfinite(used) and used >= 0,
                'quota event utilization invalid')
        pct = min(100, math.floor(used * 100 + .5))
        require(quota.get(field + '_observed_unix', 0) >= launched, 'quota observation predates real job')
        require(value.get('resetsAt') is not None
                and quota.get(field + '_reset_unix') == int(value['resetsAt']), 'quota reset mismatch')
        require(quota.get('weekly_remaining_pct') == 100 - pct if field == 'weekly'
                else quota.get('five_hour_exhausted') == (pct >= 100), 'quota event/snapshot mismatch')
    return {'windows': windows, 'snapshot': quota}


def check_new_skill(before, after, probe):
    old, new = before['launch'], after['launch']
    require(old['skill_list_digest'] != new['skill_list_digest'], 'new skill digest unchanged')
    require(len(new['materialized_skills']) == len(old['materialized_skills']) + 1
            and all(pair in new['materialized_skills'] for pair in old['materialized_skills'])
            and probe in [p[0] for p in new['materialized_skills']]
            and probe in [e['name'] for e in after['pinned']['entries'] if e['validation'] == 'valid']
            and sorted(new['materialized_skills']) == sorted(after['terminal']['skills_after']),
            'next real job lacks exactly one additional materialized skill')


def check_pi(data):
    usage, trace = data['usage'], data['trace']
    require(data['selected'] == {'harness': 'pi', 'model': 'claude-haiku-5-5'}, 'fallback did not select pi Haiku')
    require(usage['source'] == 'api_response', 'pi usage is not API response usage')
    totals = [0, 0, 0, 0]
    count = 0
    for event in data['events']:
        message = event.get('message', {})
        if event.get('type') != 'message_end' or message.get('role') not in ('assistant', 'toolResult'):
            continue
        if message.get('role') == 'toolResult' and message.get('usage') is None:
            continue
        raw = message.get('usage', {})
        values = [raw.get(k) for k in ('input', 'output', 'cacheRead', 'cacheWrite')]
        require(all(type(v) is int and v >= 0 for v in values)
                and raw.get('totalTokens') == sum(values), 'native pi usage invalid')
        totals = [a + b for a, b in zip(totals, values)]
        count += 1
    require(count and sum(totals) > 0 and totals == [usage[k] for k in (
        'input_tokens', 'output_tokens', 'cache_read_tokens', 'cache_write_tokens')], 'pi native/store usage mismatch')
    require(trace.get('selected') == data['selected'] and trace.get('entered_api') is True
            and trace.get('api_budget_remaining', 0) >= trace.get('api_estimate', 0) > 0
            and trace.get('refusal') is None and trace.get('reason') is not None
            and trace.get('candidates') and all(k in trace for k in ('skipped',)), 'FallbackTrace incomplete')
    # The product trace contains the authorization candidates and the decision
    # for each skipped subscription; do not accept a naked entered_api boolean.
    explained = {s['subscription'] for s in trace['skipped']}
    explained.update(pair[0]['harness'] for pair in trace.get('excluded', []))
    # With only pi authorized, an empty subscription set is the specified API
    # lane (§7.2 D-23). In that case the config itself must prove all three
    # subscriptions disabled; do not invent quota failures or trace entries.
    disabled = data.get('dispatch_enabled') == {
        'codex': False, 'claude': False, 'agy': False, 'pi': True, 'copilot': False}
    require({'codex', 'claude', 'agy'} <= explained or (
        disabled and trace['candidates'] == [data['selected']] and not trace['skipped']
        and not trace.get('excluded')), 'FallbackTrace missing subscription explanations')
    ledger = [r for r in data['ledger'] if r['reservation_id'] == data['reservation']['reservation_id']]
    by_kind = {k: [r for r in ledger if r['kind'] == k] for k in ('reserve', 'bind', 'usage', 'settle')}
    # 0005 job_api_reservations has identity/profile columns, no mutable
    # status columns. Its lifecycle state is the associated ledger (§7.5).
    kinds = [r['kind'] for r in ledger]
    details = {'api_budget': {
        'kind_counts': dict(dict.fromkeys(('estimate', 'reserve', 'bind', 'usage', 'settle', 'release'), 0),
                            **collections.Counter(kinds)), 'kinds': kinds,
        'reservation': {k: data['reservation'][k] for k in (
            'job_id', 'attempt', 'budget_id', 'reservation_id', 'profile') if k in data['reservation']},
        'state': {k: k in kinds for k in ('bind', 'usage', 'settle', 'release')},
    }}
    if not all(len(rows) == 1 for rows in by_kind.values()):
        raise DetailedFailure('API budget reserve/bind/usage/settle incomplete', redact_tokens(details))
    expected = min(math.ceil(sum(totals) / 1000), by_kind['reserve'][0]['amount'])
    if not (usage['settled_units'] == by_kind['settle'][0]['amount'] == expected
            and by_kind['usage'][0]['amount'] == math.ceil(sum(totals) / 1000)):
        raise DetailedFailure('API settle amount mismatch', redact_tokens(details))


# Fixed neutral codes allowed in output_scan_hits (see wp14c_probe.PATTERN_LABELS and
# the table at TOKEN); they never match TOKEN, so no scan exemption is needed.
SCAN_LABELS = frozenset('T%02d' % i for i in range(1, 11))


def emit(evidence, sensitive_paths=()):
    raw = json.dumps(evidence, sort_keys=True)
    if token_hit(raw.encode('utf-8', errors='replace')) or any(p and p in raw for p in sensitive_paths):
        evidence = {'result': 'FAIL', 'fixtures': [], 'errors': ['output disclosure suppressed']}
    for row in evidence['fixtures']:
        print(row['result'] + ' ' + row['fixture'] + ' ' + json.dumps(row, sort_keys=True), flush=True)
    print('EVIDENCE ' + json.dumps(evidence, sort_keys=True), flush=True)
    return int(evidence['result'] == 'FAIL')


def wait_for(description, probe, timeout=120):
    deadline = time.monotonic() + timeout
    while True:
        result = probe()
        if result:
            return result
        require(time.monotonic() < deadline, 'timeout: ' + description)
        time.sleep(.5)


class Driver:
    def __init__(self, image, root, source):
        require(not image.startswith('-'), 'invalid image argument')
        self.image_arg, self.root, self.source = image, root, source
        _HOST_VALUES[:] = load_host_values(source)
        self.work = Path(tempfile.mkdtemp(prefix='thala-wp14-'))
        self.prefix = 'thala-wp14-' + uuid.uuid4().hex[:12]
        self.containers, self.volumes, self.outputs = [], [], []
        self.running, self.leaked, self.jobs = False, False, JobLimit()
        self.scan_complete = False
        self.scan_hits = []
        self.cleanup_errors = []
        self.step = 'init'
        self.env = {k: v for k, v in os.environ.items() if k in (
            'PATH', 'DOCKER_HOST', 'DOCKER_CONTEXT', 'XDG_RUNTIME_DIR')}
        self.env.update(HOME=str(self.work), LANG='C.UTF-8', PYTHONDONTWRITEBYTECODE='1')
        self.host_root = self.work / 'host'
        for name in ('config', 'creds', 'skills', 'skill-source'):
            (self.host_root / name).mkdir(parents=True)
        self.records, self.job_errors = {}, {}
        self.observed_jobs, self.observed_records = [], {}
        self.evidence = {'prod': {}, 'fixtures': [], 'errors': []}

    def run(self, args, *, env=None, timeout=120, check=True, step=None, stdin=None):
        step_name = step or getattr(self, 'step', 'driver')
        subcmd = extract_subcommand(args)
        # Explicit payload only: without stdin the child inherits nothing from this process's input.
        piped = {} if stdin is None else {'input': stdin}
        try:
            result = subprocess.run([str(a) for a in args], env=env or self.env,
                                    capture_output=True, timeout=timeout, **piped)
        except subprocess.TimeoutExpired as error:
            for raw in (error.stdout, error.stderr):
                if raw:
                    self.outputs.append(raw)
                    self.leaked |= token_hit(raw)
            raise Failure(f'{step_name} {subcmd} timed out; raw output suppressed') from None
        self.outputs.extend((result.stdout, result.stderr))
        hit = token_hit(result.stdout) or token_hit(result.stderr)
        self.leaked |= hit
        require(not hit, f'{step_name} {subcmd} output secret scan failed; raw output suppressed')
        if check and result.returncode != 0:
            # Fixed diagnostics only: raw stderr never enters a Failure message.
            raise Failure(f'{step_name} {subcmd} exit code {result.returncode}')
        return result

    def dock(self, *args, **kwargs):
        return self.run(['docker', *args], **kwargs)

    def once_argv(self, *args, mounts=(), interactive=False):
        name = self.prefix + '-once-' + uuid.uuid4().hex[:8]
        self.containers.append(name)
        mounts_list = list(mounts)
        has_wp14c = any(
            mount_dst(mounts_list[i + 1]) == '/wp14c'
            for i in range(len(mounts_list) - 1)
            if mounts_list[i] == '--mount'
        ) if '--mount' in mounts_list else False
        base = [] if has_wp14c else [
            '--mount', f'type=bind,src={self.root / "docker/tests"},dst=/wp14c,readonly'
        ]
        all_mounts = deduplicate_mounts(base, mounts_list)
        stdin_flag = ['-i'] if interactive else []
        return ['docker', 'run', '--rm', *stdin_flag, '--name', name, '--network', 'none',
                *self.security(), '--env', 'PYTHONDONTWRITEBYTECODE=1',
                '--tmpfs', '/tmp:rw,exec,nosuid,nodev,mode=1777',
                *all_mounts, '--entrypoint', args[0], self.image, *args[1:]]

    def once(self, *args, mounts=(), stdin=None, **kwargs):
        argv = self.once_argv(*args, mounts=mounts, interactive=stdin is not None)
        return self.run(argv, stdin=stdin, **kwargs)

    @staticmethod
    def security():
        return ['--read-only', '--cap-drop=ALL', '--cap-add=DAC_OVERRIDE', '--cap-add=SETUID',
                '--cap-add=SETGID', '--cap-add=CHOWN', '--cap-add=FOWNER', '--cap-add=KILL',
                '--security-opt=no-new-privileges', '--pids-limit', '4096']

    def verify(self):
        self.step = 'verify'
        require(shutil.which('docker'), 'Docker executable unavailable')
        require(not self.run(['git', '-C', self.root, 'status', '--porcelain',
                              '--untracked-files=normal']).stdout, 'clean committed worktree required')
        tree = self.run(['git', '-C', self.root, 'rev-parse', 'HEAD^{tree}']).stdout.decode().strip()
        image = json.loads(self.dock('image', 'inspect', self.image_arg).stdout)[0]
        check_image(image, tree)
        self.image = image['Id']
        self.evidence.update(source_tree=tree, prod={'image_id': self.image, 'labels': image['Config']['Labels']})
        data = json.loads(self.once('python3', PROBE, 'inventory').stdout)
        require(all(info['source_tree'] == tree and info['build_flavor'] == 'release'
                    for info in data['build_info'].values()), 'shipping binary build identity mismatch')
        self.manifest, self.config = data['versions'], data['config']
        self.core_uid = self.config['core_uid'][0]
        require(self.config['deployment'] == 'container' and not self.config['same_uid_execution_enabled'],
                'prod config lacks UID separation')
        self.evidence['prod']['build_info'] = data['build_info']
        self.evidence['prod']['harness_versions'] = self.manifest

    def ctl(self, *args):
        env = dict(self.env, THALA_HOST_ROOT=str(self.host_root), THALA_CONTAINER=self.name,
                   THALA_HOST_DISK_PATHS=str(self.work))
        if self.source is not None:
            env['THALA_CREDENTIAL_SOURCE'] = str(self.source)
        return self.run(['bash', self.root / 'scripts/container/thala-ctl', *args], env=env)

    def setup(self, missing):
        self.step = 'setup'
        self.name = self.prefix + '-runtime'
        self.mounts = []
        for kind in ('state', 'git', 'claim', 'releases'):
            volume = self.prefix + '-' + kind
            self.volumes.append(volume)
            self.dock('volume', 'create', volume)
            self.mounts.extend(['--mount', f'type=volume,src={volume},dst=/{kind}'])
        for directory, target in (('config', '/etc/thala'), ('skills', '/skills'), ('creds', '/run/thala-cred-src')):
            self.mounts.extend(['--mount', f'type=bind,src={self.host_root / directory},dst={target},readonly'])
        self.mounts.extend(['--mount', f'type=bind,src={self.root / "docker/tests"},dst=/wp14c,readonly'])
        self.config.update(repo_id='repo', tick_interval_ms=200, skill_scan_interval_secs=2,
                           credential_poll_secs=2, discovery_interval_secs=600)
        # Actual deadlines remain product configuration, not wrapper substitutions.
        self.config['job_timeout_secs'] = dict(planner=PLANNER_JOB_TIMEOUT_SECS, builder=180, reviewer=180)
        self.write_config()
        self.add_skill('wp14c-baseline')
        self.ctl('sync-skills', '--src', str(self.host_root / 'skill-source'))
        for h in CREDENTIALS:
            if h not in missing:
                self.ctl('sync-creds', '--harness', h)
        self.start()
        self.stop()
        self.once('python3', PROBE, 'prepare', mounts=self.mounts)
        self.start()
        self.cli('intake', 'open')

    def write_config(self):
        path = self.host_root / 'config/daemon.json'
        path.write_text(json.dumps(self.config))
        path.chmod(0o644)

    def add_skill(self, name):
        target = self.host_root / 'skill-source' / name
        target.mkdir()
        (target / 'SKILL.md').write_text('---\nname: ' + name + '\ndescription: WP14c tiny planning probe.\n---\n'
                                       'Read this file. Write only the requested plan; finish with OK.\n')

    def start(self):
        self.containers.append(self.name)
        self.dock('run', '-d', '--name', self.name, '--network', 'bridge', *self.security(),
                  '--tmpfs', '/run/thala:rw,nosuid,nodev,mode=0755',
                  '--tmpfs', '/tmp:rw,exec,nosuid,nodev,mode=1777',
                  '--env', 'PYTHONDONTWRITEBYTECODE=1', '--env', 'THALA_CONFIG=' + CONFIG,
                  *self.mounts, self.image)
        self.running = True
        wait_for('healthy prod daemon', lambda: self.cli('health', '--quiet', check=False).returncode == 0)

    def stop(self):
        self.dock('stop', '-t', '30', self.name)
        self.running = False
        self.dock('logs', self.name)
        self.dock('rm', self.name)

    def exec(self, *args, user='0', **kwargs):
        return self.dock('exec', '--user', user, self.name, *args, **kwargs)

    def cli(self, *args, **kwargs):
        return self.exec('/opt/thala/bin/thala', '--config', CONFIG, *args,
                         user=f'{self.core_uid}:{self.core_uid}', **kwargs)

    def note_scan(self, data):
        """Keep safe hit lists (paths and fixed labels only) before any require."""
        self.leaked |= not data['scan_clean']
        if not data['scan_clean']:
            for hit in data.get('scan_hits', []):
                safe = {'path': str(hit.get('path', '')), 'kind': str(hit.get('kind', '')),
                        'labels': sorted(str(x) for x in hit.get('labels', []) if str(x) in SCAN_LABELS)}
                if token_hit(safe['path'].encode()) or safe['kind'] not in ('pattern', 'value', 'path', 'incomplete'):
                    safe['path'] = '<redacted-path>'
                if safe['kind'] == 'incomplete':
                    code = str(hit.get('error', ''))
                    safe['error'] = code if re.fullmatch(r'(?:read|create|write):[A-Za-z0-9_]{1,24}', code) else 'invalid'
                if safe not in self.scan_hits and len(self.scan_hits) < 50:
                    self.scan_hits.append(safe)

    def observe(self):
        data = json.loads(self.exec('python3', PROBE, 'observe').stdout)
        self.note_scan(data)
        require(not self.leaked, 'container output secret scan failed')
        self.jobs.observe(data['jobs'])
        self.observed_jobs = data['jobs']
        self.observed_records.update(data['records'])
        return data

    def ensure_job(self, key, harness):
        if key in self.job_errors:
            raise Failure('earlier real job failed; no automatic retry')
        if key not in self.records:
            # Record the attempt before submit, so an ambiguous timeout cannot resubmit.
            self.job_errors[key] = True
            def ready():
                data = self.observe()
                login_ok = any(r['harness'] == harness and r['login'] == 'logged_in'
                               for r in data['discovered'])
                skills_ok = bool(data.get('skills', {}).get('body_digest'))
                return login_ok and skills_ok
            wait_for('credential login and skill list snapshot', ready, 45)
            # Count only a job that is really about to be submitted.
            self.jobs.reserve()
            self.exec('python3', PROBE, 'submit-input', key, harness)
            self.cli('submit', '--file', '/claim/wp14c/' + key + '.json')
            def collected():
                observed = self.observe()
                jobs = [j for j in observed['jobs'] if j['claim_id'] == 'wp14c-' + key]
                require(len(jobs) <= 1, 'one-job claim budget violated')
                if not jobs or not jobs[0]['terminal_collected']:
                    return None
                record = observed['records'].get(jobs[0]['job_id'] + '@1')
                # Planner collection and plan adoption are separate durable
                # transitions. Wait for adoption rather than failing in between.
                if record and (record['result']['outcome'] != 'completed' or record['adopted']):
                    return record
                return None
            try:
                record = wait_for('real planning collection ' + key, collected, COLLECTION_WAIT_SECS)
            except Failure as error:
                raise DetailedFailure(str(error), {'collection_state': {key: self.collection_state(key)}})
            require(record['job']['agent_harness'] == harness and record['job']['agent_model'] == MODEL[harness],
                    'real job differs from authorized model')
            # No further claim can advance: one budget unit is consumed by planning.
            check_planning(record, require_skills=harness != 'pi')
            self.records[key] = record
            del self.job_errors[key]
        return self.records[key]

    def collection_state(self, key):
        """Best-effort safe diagnostics after a collection timeout (never raises)."""
        try:
            state = json.loads(self.exec('python3', PROBE, 'collection-state', key).stdout)
            try:
                doctor = json.loads(self.cli('doctor', '--json', check=False).stdout)
            except Exception:
                doctor = []
            return collection_diagnostics(state, doctor)
        except Exception as error:
            return {'unavailable': type(error).__name__}

    def discover(self):
        self.step = 'discover'
        expected = collections.Counter(('codex', 'claude', 'agy', 'pi', 'copilot'))
        login = {'codex': 'logged_in', 'claude': 'logged_in', 'agy': 'unknown',
                 'pi': 'logged_in', 'copilot': 'unknown'}
        data = wait_for('five harness login discovery', lambda: (lambda d: d if
            collections.Counter(r['harness'] for r in d['discovered']) == expected
            and all(r['login'] == login[r['harness']] for r in d['discovered']) else None)(self.observe()), 45)
        return check_discover(data, self.manifest, self.config)

    def planning(self):
        self.step = 'planning'
        jobs, tables = [], {}
        # Try both once even if the other harness failed; retain per-harness
        # evidence instead of losing a successful codex job to a claude error.
        errors, states = [], {}
        for h in ('codex', 'claude'):
            # Codex 真實工作需有效 acceptance；由 B-13 codex-acceptance 範圍處理。
            table = next(t for t in self.config['harness_tables'] if t['harness'] == h)
            try:
                require(table['skill_support'] == 'materialized_directory'
                        and table['skill_usage_reporting'] is True, 'shipping skill capability mismatch')
                jobs.append(check_planning(self.ensure_job(h, h), True))
                tables[h] = {k: table[k] for k in ('skill_support', 'skill_usage_reporting', 'launch_argv')}
            except Failure as error:
                errors.append(h + ': ' + str(error))
                states.update(getattr(error, 'details', {}).get('collection_state', {}))
        if errors:
            raise DetailedFailure('; '.join(errors), {'collection_state': states} if states else {})
        status = json.loads(self.cli('status', '--json').stdout)['runtime']
        require(status['isolation'] == 'uid_separated' and status['skills'] is not None,
                'status lacks UID-separated skill inventory')
        require(status['skills']['list_digest'] == jobs[-1]['skill_list_digest']
                and sorted(status['skills']['valid']) == jobs[-1]['pinned'], 'status skill list differs from pinned list')
        require(all(any(a['agent_model']['harness'] == h and (a.get('discovery') or {}).get('login') == 'logged_in'
                        for a in status['agents']) for h in ('codex', 'claude')), 'status lacks logged-in harnesses')
        return {'jobs': jobs, 'shipping_tables': tables,
                'status': {'isolation': status['isolation'], 'skills': status['skills']}}

    def quota(self):
        self.step = 'quota'
        record = self.ensure_job('claude', 'claude')
        return check_quota(record['events'], self.observe()['quota']['claude'], record['runtime']['launched_unix'])

    def new_skill(self, missing):
        self.step = 'new_skill'
        h = next(h for h in ('codex', 'claude') if h not in missing)
        before = self.ensure_job(h, h)
        before_data = self.observe()
        count = len(before_data['jobs'])
        self.add_skill('wp14c-probe')
        self.ctl('sync-skills', '--src', str(self.host_root / 'skill-source'))
        def scanned():
            data = self.observe()
            require(len(data['jobs']) == count, 'unexpected job during periodic skill scan')
            return data if any(e['name'] == 'wp14c-probe' and e['validation'] == 'valid'
                               for e in data['skills'].get('entries', [])) else None
        # No refresh, submit, ReadyJob or daemon restart between sync and this observation.
        fresh = wait_for('periodic skill scan without job launch', scanned, 15)
        after = self.ensure_job('probe', h)
        require(after['launch']['skill_list_digest'] == fresh['skills']['body_digest'],
                'next job did not pin the periodically observed snapshot')
        check_new_skill(before, after, 'wp14c-probe')
        return {'before': check_planning(before, True), 'after': check_planning(after, True),
                'periodic_source': fresh['skills'].get('source')}

    def remove_credential(self):
        self.step = 'remove_credential'
        delivered = self.host_root / 'creds/claude/.credentials.json'
        require(delivered.is_file(), 'claude credential was not delivered')
        wait_for('claude logged in before removal', lambda: any(r['harness'] == 'claude' and r['login'] == 'logged_in'
                 for r in self.observe()['discovered']), 45)
        count = len(self.observe()['jobs'])
        start = time.monotonic()
        self.ctl('sync-creds', '--remove', 'claude')
        require(not delivered.exists(), 'claude credential removal did not unlink the copy')
        def removed():
            data = self.observe()
            require(len(data['jobs']) == count, 'unexpected job during credential removal')
            record = next((r for r in data['discovered'] if r['harness'] == 'claude'), None)
            return data if record and record['login'] != 'logged_in' and data['quota'].get(
                'claude', {}).get('credential_ok') is False else None
        data = wait_for('credential removal snapshot', removed, max(.1, 30 - (time.monotonic() - start)))
        elapsed = time.monotonic() - start
        require(elapsed <= 30, 'credential removal exceeded 30 seconds')
        return {'elapsed_secs': round(elapsed, 3), 'quota': data['quota']['claude']}

    def pi(self):
        self.step = 'pi'
        self.stop()
        for table in self.config['harness_tables']:
            table['dispatch_enabled'] = table['harness'] == 'pi'
        self.write_config()
        self.start()
        record = self.ensure_job('pi', 'pi')
        check_pi(record['pi'])
        return {'job': check_planning(record, False), 'fallback': record['pi']['trace'],
                'dispatch_enabled': record['pi']['dispatch_enabled'],
                'usage': record['pi']['usage'], 'api_budget_limits': self.config['api_budget_limits']}

    def close(self):
        errors = []
        self.step = 'cleanup'
        self.scan_complete = not self.volumes
        # Stop all writers before the final scan. docker logs is captured as well.
        if self.running:
            for args in (('stop', '-t', '30', self.name), ('logs', self.name)):
                try:
                    self.dock(*args)
                except Exception:
                    sub = extract_subcommand(['docker', *args])
                    errors.append(f'container {sub} failed for {self.name}')
            self.running = False
        if self.volumes:
            try:
                # Host bytes gathered so far go to the container; the probe bounds the read.
                payload = b''.join(self.outputs)[:SCAN_FINAL_STDIN_MAX + 1]
                scanned = json.loads(self.once('python3', PROBE, 'scan-final', mounts=self.mounts,
                                               stdin=payload).stdout)
                self.note_scan(scanned)
                self.scan_complete = True
            except Exception as e:
                detail = str(e) if isinstance(e, Failure) else type(e).__name__
                errors.append(f'final output scan incomplete ({detail})')
        # Delete delivered sources first, even if the Docker transport is gone.
        # Each cleanup is independent: a scan hit or transport error cannot stop
        # removal of the remaining resources. Native error strings stay private.
        try:
            shutil.rmtree(self.host_root / 'creds')
        except OSError:
            errors.append('delivered credential cleanup failed')
        deletions = [('rm', '-f', name) for name in reversed(list(dict.fromkeys(self.containers)))]
        deletions += [('volume', 'rm', name) for name in reversed(self.volumes)]
        try:
            for args in deletions:
                try:
                    result = subprocess.run(['docker', *args], env=self.env, capture_output=True, timeout=30)
                    self.outputs.extend((result.stdout, result.stderr))
                    if result.returncode and b'No such container' not in result.stderr and b'no such volume' not in result.stderr.lower():
                        item = ('container ' + args[2]) if args[0] == 'rm' else ('volume ' + args[2])
                        errors.append(f'owned resource cleanup failed: {item} (exit code {result.returncode})')
                except (OSError, subprocess.SubprocessError) as error:
                    if isinstance(error, subprocess.TimeoutExpired):
                        self.outputs.extend(raw for raw in (error.stdout, error.stderr) if raw)
                    item = ('container ' + args[2]) if args[0] == 'rm' else ('volume ' + args[2])
                    errors.append(f'owned resource cleanup transport failed: {item}')
        finally:
            self.leaked |= any(token_hit(raw) for raw in self.outputs)
            try:
                shutil.rmtree(self.work)
            except OSError:
                errors.append('work directory removal failed')
        self.cleanup_errors = list(errors)
        require(not errors, '; '.join(errors))


def host(image):
    source_text = os.environ.get('THALA_WP14C_CRED_SOURCE')
    driver = None
    evidence = {'prod': {}, 'fixtures': [], 'errors': []}
    def interrupted(signum, frame):
        raise KeyboardInterrupt()
    handlers = {s: signal.signal(s, interrupted) for s in (signal.SIGTERM, signal.SIGINT)}
    try:
        source = Path(source_text).absolute() if source_text else None
        missing = credential_inventory(source)
        driver = Driver(image, Path(__file__).resolve().parents[2], source)
        evidence = driver.evidence
        driver.verify()
        if len(missing) != 3:
            driver.setup(missing)
        bodies = {'F-X4a': driver.discover, 'F-X1b': driver.planning, 'F-Q5': driver.quota,
                  'F-X6a': lambda: driver.new_skill(missing), 'F-CRED7': driver.remove_credential,
                  'F-B7': driver.pi}
        for fixture in FIXTURES:
            case(evidence['fixtures'], fixture, missing, bodies[fixture])
    except (Exception, KeyboardInterrupt) as error:
        evidence['errors'].append(str(error) if isinstance(error, Failure) else type(error).__name__)
    finally:
        # A second signal must not interrupt credential/resource removal.
        for s in handlers:
            signal.signal(s, signal.SIG_IGN)
        if driver is not None:
            try:
                driver.close()
                evidence['cleanup'] = 'PASS'
            except Exception as error:
                evidence['cleanup'] = 'FAIL'
                cleanup_items = getattr(driver, 'cleanup_errors', None) or [str(error)]
                evidence['cleanup_errors'] = cleanup_items
                evidence['cleanup_pending'] = cleanup_items
                msg = 'cleanup: ' + '; '.join(cleanup_items)
                if msg not in evidence['errors']:
                    evidence['errors'].append(msg)
        for s, previous in handlers.items():
            signal.signal(s, previous)
        observed = {r['fixture'] for r in evidence['fixtures']}
        for fixture in FIXTURES:
            if fixture not in observed:
                evidence['fixtures'].append({'fixture': fixture, 'name': FIXTURES[fixture][0],
                                             'result': 'FAIL', 'reason': 'prerequisite failed; not run'})
        require(len(evidence['fixtures']) == 6, 'fixture inventory mismatch')
        evidence['jobs_submitted'] = driver.jobs.submitted if driver else 0
        evidence['job_attempts_observed'] = len(driver.jobs.seen) if driver else 0
        evidence['jobs'] = []
        if driver:
            for row in evidence['fixtures']:
                row.update(image_id=evidence['prod'].get('image_id'), flavor='prod')
            for job in driver.observed_jobs:
                ref = job['job_id'] + '@' + str(job['attempt'])
                record = driver.observed_records.get(ref, {})
                evidence['jobs'].append({'job': job['job_id'], 'attempt': job['attempt'],
                    'harness': job['agent_harness'], 'selected': job['agent_model'],
                    'observed': record.get('terminal', {}).get('observed_agent_model'),
                    'outcome': record.get('result', {}).get('outcome'),
                    'failure_class': record.get('result', {}).get('failure_class'),
                    'launched_unix': record.get('runtime', {}).get('launched_unix'), 'usage': record.get('usage')})
            evidence['output_scan'] = 'PASS' if driver.scan_complete and not driver.leaked else 'FAIL'
            if evidence['output_scan'] == 'FAIL' and driver.scan_hits:
                evidence['output_scan_hits'] = driver.scan_hits
        evidence['result'] = overall(evidence['fixtures'], bool(evidence['errors']) or bool(driver and driver.leaked))
        return emit(evidence, [source_text])


if __name__ == '__main__':
    if len(sys.argv) != 3 or sys.argv[1] != 'host':
        raise SystemExit(2)
    raise SystemExit(host(sys.argv[2]))
