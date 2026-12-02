#!/usr/bin/env python3
"""Container-side WP14c input preparation and read-only observation.

Never run this on the host. No AI CLI is called here: all jobs enter through
the real thala submit command. SQLite is opened mode=ro, including during setup.
"""
import errno
import json
import os
from pathlib import Path
import re
import sqlite3
import stat
import subprocess
import sys
import time

import wp14c as contract

FIXTURE = Path('/claim/wp14c')
SOURCE = Path(__file__).parent


def read_json(path):
    path = Path(path)
    return json.loads(path.read_text()) if path.is_file() else None


def config():
    return read_json(contract.CONFIG)


def inventory():
    builds = {}
    for name in ('thala', 'thala-core', 'thala-daemon', 'thala-init', 'thala-installer'):
        output = subprocess.run(['/opt/thala/bin/' + name, '--build-info'],
                                check=True, capture_output=True)
        contract.require(not contract.token_hit(output.stdout + output.stderr), 'build output scan failed')
        builds[name] = json.loads(output.stdout)
    print(json.dumps({'config': read_json('/opt/thala/daemon.default.json'), 'build_info': builds,
                      'versions': read_json('/opt/thala/harness-versions.json')}))


def prepare():
    cfg = config()
    uid, gid = cfg['core_uid']
    FIXTURE.mkdir(mode=0o755)
    os.chown(FIXTURE, uid, gid)
    repo = Path(cfg['repo_dir'])
    repo.mkdir(mode=0o755, exist_ok=True)
    os.chown(repo, uid, gid)
    env = {'PATH': cfg['inherited_env']['PATH'], 'HOME': str(FIXTURE),
           'GIT_CONFIG_NOSYSTEM': '1', 'GIT_CONFIG_GLOBAL': '/dev/null'}
    def git(*args):
        result = subprocess.run(['/usr/bin/git', '-C', str(repo), *args], env=env,
                                user=uid, group=gid, extra_groups=[], capture_output=True)
        contract.require(result.returncode == 0, 'fixture repo initialization failed')
    git('init', '-q', '-b', 'main')
    git('config', 'user.name', 'Thala fixture')
    git('config', 'user.email', 'fixture@example.invalid')
    (repo / 'input.txt').write_text('WP14c temporary planning repository\n')
    gates = repo / '.thala/gates'
    gates.mkdir(parents=True)
    for name in ('unit', 'integration'):
        gate = read_json(SOURCE / 'fixtures' / ('wp9-gate-' + name + '.json'))
        gate.update(how_to_execute='python3 gate.py', implementation_paths=['gate.py'])
        (gates / (name + '.json')).write_text(json.dumps(gate))
    (repo / 'gate.py').write_text('raise SystemExit(0)\n')
    for path in repo.rglob('*'):
        os.chown(path, uid, gid)
    git('add', '.')
    git('commit', '-qm', 'WP14c temporary fixture')
    for name in ('worktrees', 'logs'):
        path = repo / '.git' / name
        path.mkdir(exist_ok=True)
        os.chown(path, uid, gid)


CRED_DIRS = ('/run/thala-cred-src', '/run/thala/cred')
MIN_CRED_VALUE = 12
# VENDOR_CACHE: static vendor content that a harness CLI fetches from the
# network or installs by itself into a job HOME. It is API documentation or
# tool-definition text (e.g. "authorization:", "Bearer", "api_key=") and would
# trip the TOKEN pattern scan. Rules match the exact path relative to the scan
# root, never a name anywhere, and symlinks are never followed. A job that
# fabricates such a path only skips the pattern scan: every excluded file is
# still byte-compared against the real credential values, so a leaked
# credential there is still caught.
VENDOR_CACHE = (
    # codex CLI: system skills installed into the job HOME (documentation text).
    re.compile(r'^job-homes/[^/]+/\.codex/skills/\.system/'),
    # codex CLI: model list fetched from the network.
    re.compile(r'^job-homes/[^/]+/\.codex/models_cache\.json$'),
    # codex CLI: whole cache tree, e.g. cache/codex_apps_tools/<sha>.json, the
    # tool definitions fetched from the network (contain Bearer/Authorization).
    re.compile(r'^job-homes/[^/]+/\.codex/cache/'),
    # codex CLI: official remote plugins fetched from the network into the job
    # HOME (SKILL.md/.mjs/.py of google-drive, hugging-face, sites, ...). Their
    # documentation text mentions Bearer/access token/authorization.
    re.compile(r'^job-homes/[^/]+/\.codex/plugins/cache/'),
    # pi CLI: Node.js V8 bytecode cache (NODE_COMPILE_CACHE) under the job tmp,
    # derived from the vendor JS (its text mentions bearer/refresh token).
    # Value comparison against real credentials still applies.
    re.compile(r'^tmp/[^/]+/node-compile-cache/'),
)
# PROTOCOL_LOG: runtime stdout/stderr of a job only. Harness CLIs print remote
# MCP plugin errors there: a WWW-Authenticate style challenge
# ("Bearer resource_metadata=...", "realm=", "error=") or a vendor message with
# a fixed placeholder ("Authorization: Bearer fco_...", "...").
# These are protocol/vendor text, not secrets. Reason this exception is safe:
# the byte-wise value comparison already covers every known token (credential
# sources plus the current job HOME credential files, including tokens refreshed
# inside the container), and it still runs on these files. Only these exact
# shapes are removed before the pattern scan; any other bearer (for example
# "Bearer " plus an opaque string), any other label, and any text left after the
# removal still count as a pattern hit.
PROTOCOL_LOG = re.compile(r'^runtime/[^/]+/(?:stdout|stderr)\.log$')
_PLACEHOLDER = (r'(?:resource_metadata=|realm=|error=|fco_\.\.\.(?![A-Za-z0-9_-])|'
                r'\.\.\.(?![A-Za-z0-9_-]))')
# The vendor sentence "OAuth access token (Authorization: Bearer fco_...)":
# access token (T05) and authorization (T07) are exempt only when they form
# this placeholder phrase directly in front of the Bearer placeholder.
PLACEHOLDER_BEARER = re.compile(
    rb'(?i)(?:access[_-]?token\s*\(\s*)?(?:authorization\s*[:=]\s*)?'
    rb'\bbearer\b[\s"\'\\]*' + _PLACEHOLDER.encode())
# Fixed label table: one code per TOKEN branch (code table: see wp14c.TOKEN).
# Codes are neutral on purpose (names would match TOKEN themselves). Only these
# codes ever leave the container, never matched content.
PATTERN_LABELS = (
    ('T01', re.compile(rb'(?i)sk-ant-')),
    ('T02', re.compile(rb'(?i)sk-proj-')),
    ('T03', re.compile(rb'(?i)sk-[a-z0-9_-]{16,}')),
    ('T04', re.compile(rb'(?i)\bbearer\b')),
    ('T05', re.compile(rb'(?i)access[_-]?token')),
    ('T06', re.compile(rb'(?i)refresh[_-]?token')),
    ('T07', re.compile(rb'(?i)authorization\s*[:=]')),
    ('T08', re.compile(rb'(?i)(?:api[_-]?key|auth[_-]?token|client[_-]?secret)\s*["\x27]?\s*[:=]')),
    ('T09', re.compile(rb'(?i)"(?:api_key|apikey|id_token)"\s*:')),
    ('T10', re.compile(rb'(?i)eyJ[a-zA-Z0-9_-]{12,}\.[a-zA-Z0-9_-]+\.')),
)
MAX_HITS = 200


def pattern_labels(window, protocol_log=False):
    if protocol_log:
        window = PLACEHOLDER_BEARER.sub(b' ', window)
    return [name for name, rx in PATTERN_LABELS if rx.search(window)]


SECRET_FIELD = re.compile(r'(?:token|secret|password|api[_-]?key)', re.IGNORECASE)
SECRET_FIELD_EXCLUSION = re.compile(r'(?:id|expires|type|scope|uuid)$', re.IGNORECASE)
CLAUDE_FIELD_EXCLUSION = re.compile(r'(?:id|expires|scope|type)', re.IGNORECASE)


def _json_string_leaves(value, key=None):
    if isinstance(value, str):
        yield key, value
    elif isinstance(value, dict):
        for child_key, item in value.items():
            yield from _json_string_leaves(item, str(child_key))
    elif isinstance(value, list):
        for item in value:
            yield from _json_string_leaves(item, key)


def _json_credential_strings(path, value):
    """Select credential fields without treating account metadata as secrets."""
    parts = Path(path).parts
    codex_auth = len(parts) >= 2 and parts[-2:] == ('.codex', 'auth.json')
    claude_auth = len(parts) >= 2 and parts[-2:] == ('.claude', '.credentials.json')

    if (codex_auth and isinstance(value, dict)
            and (isinstance(value.get('tokens'), dict) or 'OPENAI_API_KEY' in value)):
        tokens = value.get('tokens')
        if isinstance(tokens, dict):
            for key in ('access_token', 'refresh_token', 'id_token'):
                item = tokens.get(key)
                if isinstance(item, str):
                    yield item
        api_key = value.get('OPENAI_API_KEY')
        if isinstance(api_key, str):
            yield api_key
        return

    if claude_auth and isinstance(value, dict):
        oauth = value.get('claudeAiOauth')
        if isinstance(oauth, dict):
            for key in ('accessToken', 'refreshToken'):
                item = oauth.get(key)
                if isinstance(item, str):
                    yield item
            for key, item in oauth.items():
                name = str(key)
                if (isinstance(item, str) and SECRET_FIELD.search(name)
                        and not CLAUDE_FIELD_EXCLUSION.search(name)):
                    yield item
            return

    for key, item in _json_string_leaves(value):
        if (key is not None and SECRET_FIELD.search(key)
                and not SECRET_FIELD_EXCLUSION.search(key)):
            yield item


def _add_value(found, text):
    text = text.strip()
    if len(text) >= MIN_CRED_VALUE:
        found.add(text.encode('utf-8', errors='replace'))
        escaped = json.dumps(text)[1:-1]
        if escaped != text:
            found.add(escaped.encode('utf-8', errors='replace'))


def _file_values(path):
    try:
        if not stat.S_ISREG(path.lstat().st_mode):
            return []
        text = path.read_bytes().decode('utf-8', errors='replace')
    except OSError:
        return []
    try:
        values = list(_json_credential_strings(path, json.loads(text)))
    except ValueError:
        values = [text] + text.splitlines()
    if path.parts[-2:] == ('pi', 'workspace-id'):
        values = []
    return values


def credential_values(cred_dirs=CRED_DIRS):
    """Real credential values (bytes, len >= 12), read as root in the container.

    Known Codex and Claude JSON files contribute only credential fields;
    unknown JSON structures use secret-like field names. Plain-text credential
    files contribute the complete content and individual lines. Values never
    leave this process.
    """
    found = set()
    for root in cred_dirs:
        for directory, dirs, files in os.walk(root, followlinks=False):
            dirs[:] = [d for d in dirs if not (Path(directory) / d).is_symlink()]
            for name in files:
                for value in _file_values(Path(directory) / name):
                    _add_value(found, value)
    return sorted(found)


JOB_HOME_CREDENTIAL_FILES = ('.codex/auth.json', '.claude/.credentials.json', 'pi/key')
# The only places a credential grant may live: job HOME root and the discovery
# temporary HOME, each at an exact relative path. Discovery homes are under
# /claim/tmp/discovery-<seq>/ (m4-spec.md §6.2 L2297; F-SNAP9 §6.7 L2346), and
# their files are removed when the task ends. The same file name anywhere else
# (including /state/tmp, worktrees, runtime, or nested directories) is ordinary
# output and is fully scanned.
CREDENTIAL_GRANT = re.compile(
    r'^(?:job-homes/[^/]+/(?:\.codex/auth\.json|\.claude/\.credentials\.json|pi/key|pi/workspace-id)|'
    r'tmp/discovery-[0-9]+/(?:\.codex/auth\.json|\.claude/\.credentials\.json|pi/key|pi/workspace-id))$')
# Container-only accumulation of every job HOME secret value ever seen, so a
# refreshed token stays comparable after HOME deletion and runtime replacement.
# Root 0600 on the shared state volume, including in the final scan container;
# hex only, never copied out or written to evidence, deleted with the volume.
SEEN_VALUES = Path('/state/.wp14c-seen-values')
REDACTED_PATH = '<redacted-path>'


class SeenValuesError(Exception):
    """Accumulator failure; the message is an error class only, never a value."""


def _error_class(error):
    code = getattr(error, 'errno', None)
    name = errno.errorcode.get(code) if isinstance(code, int) else None
    return name or type(error).__name__


def load_seen_values(path):
    """Read the accumulator. Only a missing file is the empty set; every other
    failure (open, type, read, malformed line) raises SeenValuesError."""
    if path is None:
        return []
    try:
        fd = os.open(str(path), os.O_RDONLY | os.O_NOFOLLOW)
    except FileNotFoundError:
        return []
    except OSError as error:
        raise SeenValuesError('read:' + _error_class(error)) from None
    try:
        if not stat.S_ISREG(os.fstat(fd).st_mode):
            raise SeenValuesError('read:not_regular')
        with os.fdopen(fd, 'rb', closefd=False) as stream:
            data = stream.read()
    except OSError as error:
        raise SeenValuesError('read:' + _error_class(error)) from None
    finally:
        os.close(fd)
    result = set()
    for line in data.splitlines():
        try:
            result.add(bytes.fromhex(line.decode('ascii')))
        except ValueError:
            raise SeenValuesError('read:malformed') from None
    if data and not data.endswith(b'\n'):
        raise SeenValuesError('read:truncated')
    return sorted(result)


def remember_values(path, values):
    """Append new values (hex lines) to the 0600 file; never follow a symlink.

    Any failure to create, verify or completely write raises SeenValuesError
    (error class only); a short write is continued until complete.
    """
    if path is None or not values:
        return
    known = set(load_seen_values(path))
    fresh = [v for v in values if v not in known]
    if not fresh:
        return
    try:
        Path(path).parent.mkdir(mode=0o700, parents=True, exist_ok=True)
        fd = os.open(str(path), os.O_WRONLY | os.O_APPEND | os.O_CREAT | os.O_NOFOLLOW, 0o600)
    except OSError as error:
        raise SeenValuesError('create:' + _error_class(error)) from None
    try:
        info = os.fstat(fd)
        if not stat.S_ISREG(info.st_mode) or info.st_uid != os.geteuid():
            raise SeenValuesError('write:not_owned_regular')
        os.fchmod(fd, 0o600)
        payload = memoryview(b''.join(v.hex().encode('ascii') + b'\n' for v in fresh))
        while payload:
            written = os.write(fd, payload)
            if written <= 0:
                raise SeenValuesError('write:short')
            payload = payload[written:]
    except OSError as error:
        raise SeenValuesError('write:' + _error_class(error)) from None
    finally:
        os.close(fd)


def job_home_values(roots):
    """Credential fields of every job HOME under the scan roots, as of now.

    Covers tokens a harness refreshed inside the container, which are not in
    the credential sources. Only the two known credential files are read, with
    the same field selection as credential_values; symlinks are not followed.
    """
    found = set()
    for root in roots:
        base = Path(root) / 'job-homes'
        try:
            homes = [h for h in base.iterdir() if h.is_dir() and not h.is_symlink()]
        except OSError:
            continue
        for home in homes:
            for name in JOB_HOME_CREDENTIAL_FILES:
                path = home / name
                if path.is_symlink():
                    continue
                for value in _file_values(path):
                    _add_value(found, value)
    return sorted(found)


def scan_detail(roots, cred_values=None, seen_path=None, final=False):
    """Scan all output bytes with overlap; return (clean, scan_hits).

    scan_hits entries are {"path", "kind", "labels"} with the path relative to
    the root and prefixed by the root directory name. They never contain file
    content or credential values; a file or directory path that itself matches
    a token pattern or credential value records a redacted kind="path" hit.

    Credential inputs/grants are deliberately excluded (their own files are
    not scanned). Discovery grants apply only under the /claim scan root. With
    final=True, any remaining discovery-* entry directly under /claim/tmp is
    reported as a path hit, as F-SNAP9 requires the temporary HOME to be gone.
    Files reached by symlink are not followed. Runtime manifests,
    CLI sessions, stdout/stderr, SQLite and its sidecars are outputs and are
    scanned in full for TOKEN patterns, except VENDOR_CACHE paths, which skip
    only the pattern scan. Every scanned file, excluded or not, is also
    compared byte-wise with the real credential values; any hit is unclean.
    """
    values = credential_values() if cred_values is None else list(cred_values)
    current = job_home_values(roots)
    incomplete = None
    seen = []
    try:
        # Monotonic union of source values and job HOME values: a value seen
        # once stays comparable after its source or HOME is gone.
        remember_values(seen_path, sorted(set(values) | set(current)))
        seen = load_seen_values(seen_path)
    except SeenValuesError as error:
        incomplete = str(error)
    values = sorted(set(values) | set(current) | set(seen))
    overlap = max([1024] + [len(v) for v in values])
    hits = {}
    for root in roots:
        for directory, dirs, files in os.walk(root, followlinks=False):
            for name in dirs + files:
                path = Path(directory) / name
                # Exclude only the exact private accumulator, never same-name
                # files in other directories or neighboring copies.
                if seen_path is not None and path == Path(seen_path):
                    continue
                relative = path.relative_to(root).as_posix()
                shown = Path(root).name + '/' + relative
                shown_bytes = shown.encode('utf-8', errors='replace')
                labels = pattern_labels(shown_bytes)
                if labels or any(v in shown_bytes for v in values):
                    shown = REDACTED_PATH
                    hits.setdefault((shown, 'path'), set()).update(labels)
                if name in dirs:
                    continue
                discovery_grant = relative.startswith('tmp/discovery-')
                grant_root = not discovery_grant or Path(root).name == 'claim'
                if (CREDENTIAL_GRANT.match(relative) and grant_root
                        and not path.is_symlink()):
                    continue
                pattern_scan = not any(rule.match(relative) for rule in VENDOR_CACHE)
                protocol_log = bool(PROTOCOL_LOG.match(relative))
                try:
                    if not stat.S_ISREG(path.lstat().st_mode):
                        continue
                    with path.open('rb') as stream:
                        previous = b''
                        while True:
                            # Protocol logs are read whole so a Bearer and its
                            # placeholder can never be split across windows.
                            chunk = stream.read(-1 if protocol_log else 65536)
                            if not chunk:
                                break
                            window = previous + chunk
                            if pattern_scan:
                                for label in pattern_labels(window, protocol_log):
                                    hits.setdefault((shown, 'pattern'), set()).add(label)
                            if any(v in window for v in values):
                                hits.setdefault((shown, 'value'), set())
                            previous = window[-overlap:]
                except FileNotFoundError:
                    # Live scans can race deletion; final scan runs after stop.
                    continue
            dirs[:] = [d for d in dirs if not (Path(directory) / d).is_symlink()]
    if final:
        for root in roots:
            root_path = Path(root)
            if root_path.name != 'claim':
                continue
            temporary = root_path / 'tmp'
            try:
                remaining = any(entry.name.startswith('discovery-') and entry.is_dir()
                                for entry in temporary.iterdir())
            except FileNotFoundError:
                remaining = False
            except OSError as error:
                incomplete = incomplete or ('read:' + _error_class(error))
                remaining = False
            if remaining:
                hits.setdefault(('claim/tmp/discovery-*', 'path'), set())
    listing = [{'path': p, 'kind': k, 'labels': sorted(l)} for (p, k), l in sorted(hits.items())]
    listing = listing[:MAX_HITS]
    if incomplete is not None:
        # Scan is incomplete, never clean; only an error class leaves here.
        listing.append({'path': '<seen-values>', 'kind': 'incomplete', 'labels': [], 'error': incomplete})
    return not hits and incomplete is None, listing


def scan_files(roots, cred_values=None):
    return scan_detail(roots, cred_values)[0]


def scan(final=False):
    clean, hits = scan_detail(('/state', '/claim'), seen_path=SEEN_VALUES, final=final)
    data = {'scan_clean': clean}
    if not clean:
        data['scan_hits'] = hits
    return data


HOST_OUTPUT = '<host-output>'


class HostOutputLimit(Exception):
    """stdin exceeded contract.SCAN_FINAL_STDIN_MAX; the message is never shown."""
    error_class = 'stdin_limit'


def read_host_output(stream):
    """Read host-captured bytes from a binary stream, failing past the limit."""
    chunks, total = [], 0
    while True:
        chunk = stream.read(65536)
        if not chunk:
            return b''.join(chunks)
        total += len(chunk)
        if total > contract.SCAN_FINAL_STDIN_MAX:
            raise HostOutputLimit()
        chunks.append(chunk)


def host_output_hits(raw, values):
    """One fixed value hit when any known value occurs in the host bytes."""
    if any(value in raw for value in values):
        return [{'path': HOST_OUTPUT, 'kind': 'value', 'labels': []}]
    return []


def scan_host_output(stream):
    """Compare stdin host bytes (text wrapper) with credential, seen and job HOME values.

    Returns hits (empty when clean). Any failure is incomplete with an error
    class only, never the exception text or a value.
    """
    try:
        raw = read_host_output(stream.buffer)
        values = set(credential_values())
        values.update(load_seen_values(SEEN_VALUES))
        values.update(job_home_values(('/state', '/claim')))
        return host_output_hits(raw, sorted(values))
    except Exception as error:
        if isinstance(error, SeenValuesError):
            code = str(error)
        else:
            code = 'read:' + (getattr(error, 'error_class', None) or _error_class(error))
        return [{'path': HOST_OUTPUT, 'kind': 'incomplete', 'labels': [], 'error': code}]


def events(path):
    result = []
    if path.is_file():
        for line in path.read_text(errors='replace').splitlines():
            try:
                value = json.loads(line)
                if isinstance(value, dict):
                    result.append(value)
            except ValueError:
                pass
    return result


def skill_reads(raw_events, launch):
    commands, reads, successes = [], {}, set()
    for value in raw_events:
        item = value.get('item', {})
        if value.get('type') == 'item.completed' and item.get('type') == 'command_execution' \
                and item.get('exit_code') == 0:
            command = item.get('command', '')
            if re.search(r'\b(cat|head|sed|less|more)\b', command):
                commands.append(command)
        for block in value.get('message', {}).get('content', []) if isinstance(
                value.get('message', {}).get('content'), list) else []:
            if block.get('type') == 'tool_use' and block.get('name') == 'Read':
                reads[block['id']] = block.get('input', {}).get('file_path', '')
            if block.get('type') == 'tool_result' and not block.get('is_error', False):
                successes.add(block.get('tool_use_id'))
    commands.extend(path for key, path in reads.items() if key in successes)
    return sorted(name for name, _ in launch['materialized_skills'] if any(
        str(Path(launch['skill_mount']) / name / 'SKILL.md') in command for command in commands))


def native_events(raw):
    """Only quota/usage fields escape the container; tool text never does."""
    result = []
    for event in raw:
        value = event.get('payload', event)
        if isinstance(value, dict) and value.get('type') == 'rate_limit_event':
            windows = value.get('rate_limit_info', {}).get('unifiedWindows', {})
            result.append({'type': 'rate_limit_event', 'rate_limit_info': {'unifiedWindows': {
                k: {f: v[f] for f in ('utilization', 'resetsAt') if f in v}
                for k, v in windows.items() if k in ('seven_day', 'five_hour') and isinstance(v, dict)}}})
        if event.get('type') == 'message_end':
            message = event.get('message', {})
            if message.get('role') in ('assistant', 'toolResult'):
                result.append({'type': 'message_end', 'message': {k: message[k] for k in (
                    'role', 'model', 'responseModel', 'usage') if k in message}})
    return result


def observe():
    data = scan()
    if not data['scan_clean']:
        return data
    cfg = config()
    with sqlite3.connect('file:/state/state.db?mode=ro', uri=True, timeout=5) as db:
        db.row_factory = sqlite3.Row
        def rows(table):
            return [dict(r) for r in db.execute('SELECT * FROM ' + table)]
        data.update(jobs=rows('jobs'), records={}, discovered=[], quota={}, skills={})
        snapshots = list(db.execute('SELECT * FROM snapshots WHERE snapshot_id NOT IN '
            '(SELECT snapshot_id FROM isolated_snapshots) ORDER BY observed_seq DESC'))
        discoveries = {}
        pinned = {}
        for snapshot in snapshots:
            body = json.loads(snapshot['body_json'])
            if snapshot['kind'] == 'agent_capability':
                for record in body['agent_capability'].get('discovered', []):
                    discoveries.setdefault(record['harness'], record)
            if snapshot['kind'] == 'quota':
                quota = body['quota']
                data['quota'].setdefault(quota['agent_model']['harness'], quota)
            if snapshot['kind'] == 'skill_list':
                skill_data = body.get('skill_list', body) if isinstance(body, dict) else {}
                skill = dict(skill_data, body_digest=snapshot['body_digest'])
                pinned.setdefault(snapshot['body_digest'], skill)
                if not data['skills']:
                    data['skills'] = skill
        data['discovered'] = [discoveries[h] for h in sorted(discoveries)]
        results, usage, leases, plans = (rows(t) for t in ('job_results', 'job_usage', 'uid_leases', 'plans'))
        reservations, traces, ledger = (rows(t) for t in ('job_api_reservations', 'job_selection_traces', 'budget_ledger'))
        for job in data['jobs']:
            directory = Path(cfg['paths']['runtime_root']) / f"job-{job['job_id']}@{job['attempt']}"
            launch = read_json(directory / 'launch.json')
            runtime = read_json(directory / 'runtime.json')
            terminal = read_json(directory / 'terminal.json')
            result = next((r for r in results if (r['job_id'], r['attempt']) == (job['job_id'], job['attempt'])), None)
            if not all((launch, runtime, terminal, result)):
                continue
            raw = events(directory / 'stdout.log')
            ref = (job['job_id'], job['attempt'])
            def matching(values):
                return next((r for r in values if (r['job_id'], r['attempt']) == ref), None)
            observed_usage = matching(usage)
            record = {'job': job, 'result': {k: result[k] for k in (
                'outcome', 'acceptance', 'mismatch_json', 'used_skills_json', 'failure_class')},
                'launch': {k: launch[k] for k in ('agent_model', 'isolation', 'uid_gid',
                    'materialized_skills', 'skill_list_digest')},
                'runtime': {k: runtime[k] for k in ('isolation', 'launched_unix')},
                'terminal': {k: terminal[k] for k in ('observed_agent_model', 'exit_code', 'timed_out',
                    'skill_usage_reported', 'used_skills', 'skills_after')},
                'pinned': pinned.get(job['skill_list_digest'], {}), 'events': native_events(raw),
                'core_uid': cfg['core_uid'][0], 'lease_uid': (matching(leases) or {}).get('uid'),
                'adopted': any(p['claim_id'] == job['claim_id'] and p['adopted_decision_id'] for p in plans),
                'usage': observed_usage, 'skill_reads': skill_reads(raw, launch)}
            if job['agent_harness'] == 'pi':
                trace = matching(traces)
                reservation = matching(reservations)
                record['pi'] = {'selected': launch['agent_model'], 'usage': observed_usage,
                    'events': record['events'], 'reservation': reservation,
                    # Estimate/Reserve/Release deliberately have no job binding (§7.5).
                    # Follow the API reservation, not job_id (which also mixes claim budget rows).
                    'ledger': [r for r in ledger if reservation
                               and r['reservation_id'] == reservation['reservation_id']
                               and r['budget_id'] == reservation['budget_id']],
                    'trace': json.loads(trace['trace_json']) if trace else {},
                    'dispatch_enabled': {t['harness']: t['dispatch_enabled'] for t in cfg['harness_tables']}}
            data['records'][job['job_id'] + '@' + str(job['attempt'])] = record
    return data


# Top-level key names of thala_domain::plan::Plan (deny_unknown_fields). Only
# these names may be echoed by collection_state; other keys are only counted.
PLAN_KEYS = ('id', 'claim', 'revision', 'spec_version', 'workflow', 'stages', 'gate_pins',
             'acceptance_mapping', 'merge_strategy', 'required_closing_operations', 'tasks',
             'planning_risk', 'skill_list_digest')
_CODE = re.compile(r'^[a-z][a-z0-9_]{0,63}$')


def _code(value):
    """Fixed enum-like code only (never free text)."""
    return value if isinstance(value, str) and _CODE.match(value) else None


def expected_plan(claim, fixture_path=None):
    """The plan JSON this fixture asked the harness to write (last line of spec.goal)."""
    try:
        path = fixture_path or FIXTURE / (claim.removeprefix('wp14c-') + '.json')
        goal = json.loads(Path(path).read_text())['spec']['goal']
        value = json.loads(goal.rsplit('\n', 1)[1])
        return value if isinstance(value, dict) else None
    except (OSError, ValueError, KeyError, IndexError):
        return None


def collection_state(claim, db_path='/state/state.db', fixture_path=None):
    """Safe diagnostics for a planner claim that is not collected/adopted.

    Emits ids, enum codes, booleans and counts only: no plan text, no harness
    output, no free-form reasons. The plan payload is described by which Plan
    top-level key names are present/missing and how many keys are unknown,
    which is what Plan's deny_unknown_fields adoption parse depends on.
    """
    expected = expected_plan(claim, fixture_path)
    with sqlite3.connect('file:' + str(db_path) + '?mode=ro', uri=True, timeout=5) as db:
        db.row_factory = sqlite3.Row
        def query(sql, *args):
            return [dict(r) for r in db.execute(sql, args)]
        state = {'claim': claim, 'jobs': [], 'plans': [], 'decisions': [], 'judgements': []}
        for job in query('SELECT job_id, attempt, state, terminal_collected, is_current FROM jobs '
                         'WHERE claim_id = ? ORDER BY attempt', claim):
            entry = {k: job[k] for k in ('job_id', 'attempt', 'state')}
            entry['terminal_collected'] = bool(job['terminal_collected'])
            entry['is_current'] = bool(job['is_current'])
            entry['results'] = []
            for result in query('SELECT outcome, failure_class, acceptance, payload_json, mismatch_json '
                                'FROM job_results WHERE job_id = ? AND attempt = ? ORDER BY result_seq',
                                job['job_id'], job['attempt']):
                shape = {'outcome': _code(result['outcome']), 'failure_class': _code(result['failure_class']),
                         'acceptance': _code(result['acceptance']),
                         'mismatch': bool(json.loads(result['mismatch_json'] or '[]'))}
                try:
                    payload = json.loads(result['payload_json']) if result['payload_json'] else None
                except ValueError:
                    payload = None
                if isinstance(payload, dict):
                    shape.update(payload_keys_present=[k for k in PLAN_KEYS if k in payload],
                                 payload_keys_missing=[k for k in PLAN_KEYS if k not in payload],
                                 payload_unknown_key_count=len([k for k in payload if k not in PLAN_KEYS]),
                                 payload_claim_matches=payload.get('claim') == claim,
                                 # Booleans only: does each Plan field equal what was asked for?
                                 # Adoption rejects a plan whose id/revision exists with other content.
                                 payload_equals_expected=None if expected is None else
                                 {k: payload.get(k) == expected.get(k) for k in PLAN_KEYS})
                else:
                    shape['payload_is_object'] = False
                entry['results'].append(shape)
            state['jobs'].append(entry)
        for plan in query('SELECT plan_id, revision, adopted_decision_id FROM plans '
                          'WHERE claim_id = ? ORDER BY revision', claim):
            state['plans'].append({'plan_id': plan['plan_id'], 'revision': plan['revision'],
                                   'adopted': bool(plan['adopted_decision_id'])})
        state['decisions'] = [_code(r['kind']) for r in query(
            'SELECT kind FROM decisions WHERE claim_id = ? ORDER BY created_seq', claim)]
        state['judgements'] = [{'point': _code(r['point']), 'outcome': _code(r['outcome']),
                                'ask_reason': _code(r['ask_reason'])} for r in query(
            'SELECT point, outcome, ask_reason FROM judgements WHERE claim_id = ? ORDER BY created_seq', claim)]
    return state


def wait_for_skill_digest(timeout_secs=30, poll_secs=0.2, observe_fn=None):
    if observe_fn is None:
        observe_fn = observe
    deadline = time.monotonic() + timeout_secs
    while True:
        observed = observe_fn()
        contract.require(observed.get('scan_clean', True), 'output secret scan failed')
        skills = observed.get('skills')
        if isinstance(skills, dict) and skills.get('body_digest'):
            return skills['body_digest'], observed
        if time.monotonic() >= deadline:
            raise KeyError('body_digest')
        time.sleep(poll_secs)


def submit_input(key, harness, timeout_secs=30, observe_fn=None):
    if isinstance(timeout_secs, str):
        try:
            timeout_secs = float(timeout_secs)
        except ValueError:
            timeout_secs = 30
    contract.require(key in ('codex', 'claude', 'probe', 'pi') and harness in contract.MODEL,
                     'invalid fixture job')
    body_digest, observed = wait_for_skill_digest(timeout_secs=timeout_secs, observe_fn=observe_fn)
    contract.require(observed['scan_clean'], 'output secret scan failed')
    claim = 'wp14c-' + key
    value = read_json(SOURCE / 'fixtures/wp9-submit.json')
    value.update(claim=claim)
    auth = value['authorization']
    auth.update(allowed_agent_models=[{'harness': harness, 'model': contract.MODEL[harness]}],
                api_fallback='allowed_after_subscriptions' if harness == 'pi' else 'forbidden',
                retry_limit=1, independence='none', max_concurrent_jobs_global=1,
                max_concurrent_jobs_per_subscription=1)
    # Exactly one job unit. A successful planner settles the entire budget;
    # a failed planner cannot retry (retry_limit=1). No builder is authorized by funds.
    value['budget'].update(id='budget-' + claim, owner={'claim': claim}, limit=1)
    plan = read_json(SOURCE / 'fixtures/wp9-plan.json')
    plan.update(claim=claim, id='plan-' + claim, skill_list_digest=body_digest)
    value['spec'].update(id='spec-' + claim, scope='temporary fixture plan only')
    report = '' if harness == 'pi' else (
        ' Also add skill_usage_reported=true and used_skills for wp14c-baseline, using its digest above.')
    value['spec']['goal'] = ('Read wp14c-baseline/SKILL.md from the Skills directory above. '
        'Write exactly this JSON to the Output file.' + report + ' Do no other work; final reply OK.\n'
        + json.dumps(plan, separators=(',', ':')))
    target = FIXTURE / (key + '.json')
    target.write_text(json.dumps(value))
    os.chown(target, *config()['core_uid'])
    target.chmod(0o600)


def main(argv=None):
    if argv is None:
        argv = sys.argv[1:]
    try:
        if not argv:
            raise contract.Failure('missing probe action')
        action = argv[0]
        if action == 'inventory':
            inventory()
        elif action == 'prepare':
            prepare()
        elif action == 'submit-input':
            submit_input(*argv[1:])
        elif action == 'collection-state':
            contract.require(len(argv) == 2 and argv[1] in ('codex', 'claude', 'probe', 'pi'),
                             'invalid fixture job')
            print(json.dumps(collection_state('wp14c-' + argv[1]), sort_keys=True))
        elif action in ('observe', 'scan', 'scan-final'):
            if action == 'observe':
                data = observe()
            elif action == 'scan-final':
                data = scan(final=True)
                host_hits = scan_host_output(sys.stdin)
                if host_hits:
                    data['scan_clean'] = False
                    data.setdefault('scan_hits', []).extend(host_hits)
            else:
                data = scan()
            rendered = json.dumps(data, sort_keys=True)
            try:
                output_values = set(credential_values())
                output_values.update(load_seen_values(SEEN_VALUES))
                output_values.update(job_home_values(('/state', '/claim')))
                rendered_bytes = rendered.encode('utf-8', errors='replace')
                leak_kind = ('value' if any(value and value in rendered_bytes
                                            for value in output_values) else None)
            except Exception:
                leak_kind = 'incomplete'
            if leak_kind is None:
                print(rendered)
            else:
                marker = {'scan_clean': False, 'scan_hits': [{
                    'path': '<probe-output>', 'kind': leak_kind, 'labels': []}]}
                print(json.dumps(marker))
        else:
            raise contract.Failure('unknown probe action')
    except Exception as error:
        # Native exception text and tracebacks may contain secrets. Host prints
        # only a fixed phase failure; the raw output never reaches the operator.
        detail = ''
        if isinstance(error, (KeyError, IndexError)) and error.args:
            target = str(error.args[0])
            if not contract.token_hit(target.encode('utf-8', errors='replace')):
                detail = ' ' + repr(target)
        print('FAIL WP14c container probe ' + type(error).__name__ + detail, file=sys.stderr)
        raise SystemExit(1)


if __name__ == '__main__':
    main()
