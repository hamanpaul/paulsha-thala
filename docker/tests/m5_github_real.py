#!/usr/bin/env python3
"""F-GHR4～F-GHR6 真 token 驗收（RC 容器；需 root 與真憑證，由編排者實跑）。

本檔只準備證據腳本與 --self-test。self-test 注入假命令執行器，不呼叫 docker、
不讀 token 檔、不發 GitHub 請求。實機 PASS 由編排者取得，證據寫入 --out。
WP15-14 會在此檔續寫 F-GHR7。
"""

import argparse
import json
import os
from pathlib import Path
import re
import subprocess
import sys
import time


FIXTURES = (
    's8_real_conditional_refresh_304_reuses_snapshot',
    's8_real_budget_exhausted_defers_only_dependent',
    's8_real_monitor_queries_zero_api_calls',
)
ESTIMATE = {
    's8_real_conditional_refresh_304_reuses_snapshot': 2,
    's8_real_budget_exhausted_defers_only_dependent': 0,
    's8_real_monitor_queries_zero_api_calls': 0,
}
HOUR_LIMIT = 20
STATUS_CALLS = 100
SERVICE_POLLS = 120
BUDGET_WATCH_POLLS = 24
BUDGET_WATCH_SECS = 5
FORGE_WAIT_ACTION = '等待外部 snapshot'
TOKEN_SHAPES = (
    re.compile('gh[pousr]' + '_'),
    re.compile('github' + '_pat_'),
)
OBSERVE_SOURCE = r'''
import json, sqlite3, time
from pathlib import Path
connection = sqlite3.connect('file:/state/state.db?mode=ro', uri=True, timeout=5)
try:
    connection.execute('PRAGMA query_only=ON')
    now = int(time.time())
    window = (now // 3600) * 3600
    row = connection.execute(
        'SELECT requests, not_modified FROM forge_api_windows WHERE window_start_unix = ?',
        (window,)).fetchone()
    snapshots = connection.execute('SELECT COUNT(*) FROM snapshots').fetchone()[0]
    manual = connection.execute(
        "SELECT requested_seq, served_seq FROM forge_refresh_requests "
        "WHERE object_key = 'provider:github' AND reason = 'manual' "
        "ORDER BY requested_seq DESC LIMIT 1").fetchone()
    dependency = connection.execute(
        "SELECT DISTINCT claim_id FROM forge_refresh_requests "
        "WHERE served_seq IS NULL AND reason = 'dependency' AND claim_id IS NOT NULL "
        "ORDER BY claim_id").fetchall()
finally:
    connection.close()
account = ''
login = re_login = __import__('re').compile(r'^[A-Za-z0-9](?:[A-Za-z0-9-]{0,38})$')
for candidate in (Path('/etc/thala/daemon.json'), Path('/opt/thala/daemon.default.json')):
    if candidate.is_file() and not candidate.is_symlink():
        forge = json.loads(candidate.read_text(encoding='utf-8')).get('forge') or {}
        slug = forge.get('repo_slug') or ''
        if isinstance(slug, str) and slug.count('/') == 1:
            owner, repo = slug.split('/', 1)
            if login.fullmatch(owner) and not owner.endswith('-') and repo and '/' not in repo:
                account = owner
        break
print(json.dumps({
    'requests': 0 if row is None else int(row[0]),
    'not_modified': 0 if row is None else int(row[1]),
    'snapshots': int(snapshots),
    'window_start_unix': window,
    'manual_seq': None if manual is None else int(manual[0]),
    'manual_served': bool(manual is not None and manual[1] is not None),
    'account': account,
    'forge_dependency_claims': [row[0] for row in dependency],
}, sort_keys=True))
'''
NO_304_NOTE = (
    '未觀測到 304：第二次 refresh 的 not_modified 沒有增加 1，或 snapshots 列數增加。'
    'refresh --forge 只建立 provider:github 請求，端點是 rate_limit；'
    'SP4 只驗證過 repos 與 pulls 端點的 304。'
    '本腳本不改用其他 key，留給編排者裁決。'
)


class SecretLeak(Exception):
    pass


class ObserveError(Exception):
    pass


class CommandResult:
    def __init__(self, returncode, stdout, stderr):
        self.returncode = returncode
        self.stdout = stdout
        self.stderr = stderr


def token_hit(text):
    return any(pattern.search(text or '') for pattern in TOKEN_SHAPES)


def account_hit(text, account):
    return bool(account) and account in (text or '')


def refuse_secret(text, account, scan_account=True):
    if token_hit(text) or (scan_account and account_hit(text, account)):
        raise SecretLeak()


def stamp(clock):
    return time.strftime('%Y-%m-%dT%H:%M:%SZ', time.gmtime(clock()))


def counts_of(payload):
    counted = {}
    for key in ('requests', 'not_modified', 'snapshots', 'window_start_unix'):
        value = payload[key]
        if isinstance(value, bool) or not isinstance(value, int) or value < 0:
            raise ObserveError(key)
        counted[key] = value
    return counted


def observe_argv(container):
    return ['docker', 'exec', '-i', '--user', 'thala-core', container,
            'python3', '-c', 'import sys; exec(sys.stdin.read())']


def image_argv(container):
    return ['docker', 'inspect', '--format', '{{.Image}}', container]


def build_argv(container):
    return ['docker', 'exec', '--user', 'thala-core', container,
            'cat', '/opt/thala/builtin-release/image-build-id']


def command_allowed(argv):
    if not argv or argv[0] not in ('docker', 'thala-ctl'):
        return False
    return 'token' not in ' '.join(argv).lower()


def make_executor(container):
    control = Path(__file__).resolve().parents[2] / 'scripts' / 'container' / 'thala-ctl'

    def execute(argv, input=None, timeout=180):
        if not command_allowed(argv):
            raise RuntimeError('command refused')
        if argv[0] == 'thala-ctl':
            command = [str(control), *argv[1:]]
        else:
            command = list(argv)
        env = os.environ.copy()
        env['THALA_CONTAINER'] = container
        completed = subprocess.run(
            command, input=input, text=True, capture_output=True,
            timeout=timeout, env=env, check=False)
        return CommandResult(completed.returncode, completed.stdout, completed.stderr)

    return execute


def read_observe(executor, container):
    result = executor(observe_argv(container), input=OBSERVE_SOURCE, timeout=30)
    refuse_secret(result.stdout, '', scan_account=False)
    refuse_secret(result.stderr, '', scan_account=False)
    if result.returncode != 0:
        raise ObserveError('observe failed')
    try:
        payload = json.loads(result.stdout)
    except json.JSONDecodeError as error:
        raise ObserveError('observe json') from error
    if not isinstance(payload, dict):
        raise ObserveError('observe shape')
    account = payload.get('account') or ''
    if not isinstance(account, str):
        raise ObserveError('account')
    counts_of(payload)
    seq = payload.get('manual_seq')
    if seq is not None and (isinstance(seq, bool) or not isinstance(seq, int)):
        raise ObserveError('manual_seq')
    if not isinstance(payload.get('manual_served'), bool):
        raise ObserveError('manual_served')
    claims = payload.get('forge_dependency_claims')
    if not isinstance(claims, list) or not all(isinstance(item, str) for item in claims):
        raise ObserveError('forge_dependency_claims')
    return payload


def checked_output(result, account):
    refuse_secret(result.stdout, account)
    refuse_secret(result.stderr, account)
    return result


def read_identity(executor, container, account):
    image = checked_output(executor(image_argv(container), timeout=30), account)
    build = checked_output(executor(build_argv(container), timeout=30), account)
    image_id = image.stdout.strip() if image.returncode == 0 else ''
    build_id = build.stdout.strip() if build.returncode == 0 else ''
    if not re.fullmatch(r'sha256:[0-9a-f]{64}', image_id):
        image_id = ''
    if not re.fullmatch(r'[0-9a-f]{64}', build_id):
        build_id = ''
    return image_id, build_id, bool(image_id and build_id)


def unwrap_json(result):
    if result.returncode != 0:
        return None
    text = result.stdout
    marker = 'OK thala 命令完成\n'
    if text.startswith(marker):
        text = text[len(marker):]
    try:
        return json.loads(text.strip())
    except json.JSONDecodeError:
        return None


def run_thala(executor, argv, account):
    if not command_allowed(argv):
        raise RuntimeError('command refused')
    return checked_output(executor(argv, timeout=120), account)


def served_since(previous, current):
    seq = current.get('manual_seq')
    if not current.get('manual_served') or seq is None:
        return False
    if previous.get('manual_seq') != seq:
        return True
    return not previous.get('manual_served')


def wait_served(executor, container, previous, _account, sleep):
    # 帳號取自這次觀測 JSON，不能拿該欄位跟自己比對。
    for _ in range(SERVICE_POLLS):
        current = read_observe(executor, container)
        if served_since(previous, current):
            return current
        sleep(1)
    return None


def find_claim(status, claim_id):
    claims = status.get('claims') if isinstance(status, dict) else None
    if not isinstance(claims, list):
        return None
    for claim in claims:
        if isinstance(claim, dict) and claim.get('claim') == claim_id:
            return claim
    return None


def actions_of(claim):
    actions = (claim.get('rendered') or {}).get('actions') if isinstance(claim, dict) else None
    return actions if isinstance(actions, list) else []


def is_waiting(claim):
    # 等待必須是整個 claim 的狀態：closed 必為 False，每個 action 都是等待，沒有執行中或待啟動的 job。
    if not isinstance(claim, dict) or claim.get('closed') is not False:
        return False
    actions = actions_of(claim)
    if not actions or not all(isinstance(item, str) and item.startswith('等待') for item in actions):
        return False
    return not (claim.get('running_jobs') or claim.get('pending_launch'))


def is_forge_waiting(claim, claim_id, dependency_claims):
    # 相依 claim 必須同時符合：rendered 為外部 snapshot 等待，且 store 有屬於它、仍未服務的
    # dependency forge 請求。只看等待文字分不出 forge 耗盡與授權、容量等其他等待，兩者缺一不可。
    return is_waiting(claim) and FORGE_WAIT_ACTION in actions_of(claim) and claim_id in dependency_claims


def progress_mark(claim):
    jobs = (claim.get('running_jobs') or []) + (claim.get('pending_launch') or [])
    return [claim.get('facts_seq'), sorted(json.dumps(job, sort_keys=True) for job in jobs)]


def progressed(claims):
    # 無關 claim 必須在整個觀測窗內保持未結案，且 facts_seq 或 job 集合至少變動一次。
    # 全域停派時 ready job 會留在 pending_launch、facts 不變，這裡判定為沒有進展。
    if not claims:
        return False
    for claim in claims:
        if not isinstance(claim, dict) or claim.get('closed') is not False:
            return False
        if not all(isinstance(claim.get(key) or [], list) for key in ('running_jobs', 'pending_launch')):
            return False
    return len({json.dumps(progress_mark(claim)) for claim in claims}) > 1


def budget_exhausted(body):
    entries = body.get('entries') if isinstance(body, dict) else None
    if not isinstance(entries, list):
        return False
    return any(isinstance(entry, dict) and entry.get('kind') in (
        'forge_budget_exhausted', 'ForgeBudgetExhausted') for entry in entries)


def emit(out_dir, evidence, account):
    text = json.dumps(evidence, ensure_ascii=False, indent=2, sort_keys=True) + '\n'
    line = evidence['verdict'] + ' ' + evidence['fixture'] + '\n'
    refuse_secret(text, account)
    refuse_secret(line, account)
    out_dir.mkdir(parents=True, exist_ok=True)
    target = out_dir / (evidence['fixture'] + '.json')
    if target.is_symlink():
        raise SecretLeak()
    temporary = out_dir / ('.' + evidence['fixture'] + '.json.tmp')
    temporary.write_text(text, encoding='utf-8')
    os.chmod(temporary, 0o644)
    temporary.replace(target)
    sys.stdout.write(line)
    return {'PASS': 0, 'FAIL': 1, 'REFUSED': 3}[evidence['verdict']]


def evidence_for(fixture, image_id, build_id, started, clock, before, after, verdict, note, mid=None):
    body = {
        'fixture': fixture,
        'image_id': image_id,
        'build_id': build_id,
        'started_at': started,
        'finished_at': stamp(clock),
        'before': before,
        'after': after,
        'verdict': verdict,
        'note': note,
    }
    if mid is not None:
        body['mid'] = mid
    return body


def run_fixture(args, executor, sleep, clock):
    fixture = args.fixture
    started = stamp(clock)
    observed = read_observe(executor, args.container)
    account = observed.get('account') or ''
    image_id, build_id, identity_ok = read_identity(executor, args.container, account)
    before = counts_of(observed)
    if not identity_ok:
        return emit(args.out, evidence_for(
            fixture, image_id, build_id, started, clock, before, before, 'FAIL',
            '無法讀取 image_id 或 build_id。'), account)
    if before['requests'] + ESTIMATE[fixture] > HOUR_LIMIT:
        return emit(args.out, evidence_for(
            fixture, image_id, build_id, started, clock, before, before, 'REFUSED',
            '本小時 requests 加上本子命令預估請求數超過 20，拒絕執行。'), account)
    if fixture == 's8_real_conditional_refresh_304_reuses_snapshot':
        return run_refresh(args, executor, sleep, clock, account, image_id, build_id, started, observed)
    if fixture == 's8_real_budget_exhausted_defers_only_dependent':
        return run_budget(args, executor, sleep, clock, account, image_id, build_id, started, before)
    return run_monitor(args, executor, clock, account, image_id, build_id, started, before)


def run_refresh(args, executor, sleep, clock, account, image_id, build_id, started, observed):
    fixture = args.fixture
    first = refresh_once(executor, args.container, observed, account, sleep)
    if first is None:
        after = counts_of(observed)
        return emit(args.out, evidence_for(
            fixture, image_id, build_id, started, clock, after, after, 'FAIL',
            'forge worker 未在時限內服務完 refresh --forge。不改用其他 key。'), account)
    second = refresh_once(executor, args.container, first, account, sleep)
    before = counts_of(observed)
    mid = counts_of(first)
    if second is None:
        return emit(args.out, evidence_for(
            fixture, image_id, build_id, started, clock, before, mid, 'FAIL',
            'forge worker 未在時限內服務完第二次 refresh --forge。不改用其他 key。', mid), account)
    after = counts_of(second)
    if after['not_modified'] == mid['not_modified'] + 1 and after['snapshots'] == mid['snapshots']:
        note = '第二次 refresh 的 not_modified 增加 1，snapshots 列數不變。'
        verdict = 'PASS'
    else:
        note = NO_304_NOTE
        verdict = 'FAIL'
    return emit(args.out, evidence_for(
        fixture, image_id, build_id, started, clock, before, after, verdict, note, mid), account)


def refresh_once(executor, container, previous, account, sleep):
    result = run_thala(executor, ['thala-ctl', 'exec', 'refresh', '--forge'], account)
    if unwrap_json(result) is None:
        return None
    return wait_served(executor, container, previous, account, sleep)


def run_budget(args, executor, sleep, clock, account, image_id, build_id, started, before):
    doctor = run_thala(executor, ['thala-ctl', 'exec', 'doctor', '--json'], account)
    doctor_body = unwrap_json(doctor)
    bodies = []
    for index in range(BUDGET_WATCH_POLLS):
        if index:
            sleep(BUDGET_WATCH_SECS)
        body = unwrap_json(run_thala(executor, ['thala-ctl', 'exec', 'status', '--json'], account))
        if body is None:
            break
        bodies.append(body)
    complete = len(bodies) == BUDGET_WATCH_POLLS
    after_payload = read_observe(executor, args.container)
    after = counts_of(after_payload)
    dependency_claims = after_payload['forge_dependency_claims']
    exhausted = budget_exhausted(doctor_body)
    dependent_views = [find_claim(body, args.dependent_claim) for body in bodies]
    unrelated_views = [find_claim(body, args.unrelated_claim) for body in bodies]
    waiting = complete and all(is_waiting(view) for view in dependent_views) and is_forge_waiting(
        dependent_views[-1], args.dependent_claim, dependency_claims)
    progressing = complete and progressed(unrelated_views)
    if exhausted and waiting and progressing:
        verdict, note = 'PASS', (
            'doctor 出現 ForgeBudgetExhausted；相依 claim 在整個觀測窗為 waiting，且有屬於它、仍未服務的 '
            'dependency forge 請求；無關 claim 在觀測窗內未結案且有進展。')
    else:
        parts = []
        if doctor_body is None or not complete:
            parts.append('doctor 或 status 不是 JSON。')
        if not exhausted:
            parts.append('doctor 未出現 ForgeBudgetExhausted。')
        if not waiting:
            parts.append('相依 claim 不是 forge 相依的 waiting（需整個觀測窗 open 且只等待、'
                         '無 running／pending job，rendered 含外部 snapshot 等待，且 store 有屬於它的 '
                         'pending dependency forge 請求）。')
        if not progressing:
            parts.append('無關 claim 在觀測窗內沒有進展（需未結案，且 facts_seq 或 job 集合有變動）；'
                         '可能是全域停派。')
        verdict, note = 'FAIL', ''.join(parts)
    return emit(args.out, evidence_for(
        args.fixture, image_id, build_id, started, clock, before, after, verdict, note), account)


def run_monitor(args, executor, clock, account, image_id, build_id, started, before):
    for _ in range(STATUS_CALLS):
        result = run_thala(executor, ['thala-ctl', 'exec', 'status'], account)
        if result.returncode != 0:
            after_payload = read_observe(executor, args.container)
            return emit(args.out, evidence_for(
                args.fixture, image_id, build_id, started, clock, before,
                counts_of(after_payload), 'FAIL', 'status 命令失敗。'), account)
    after = counts_of(read_observe(executor, args.container))
    if after['requests'] == before['requests']:
        verdict = 'PASS'
        note = '連續 100 次 status 之後，本小時 forge_api_windows.requests 不變。'
    else:
        verdict = 'FAIL'
        note = '連續 100 次 status 之後，本小時 forge_api_windows.requests 有變化。'
    return emit(args.out, evidence_for(
        args.fixture, image_id, build_id, started, clock, before, after, verdict, note), account)


def build_parser():
    parser = argparse.ArgumentParser(description=(
        'F-GHR4～F-GHR6 真 token 驗收腳本。實機需 root、RC 容器與真憑證，由編排者執行；'
        '本程序不讀 token 檔，也不對 GitHub 發出寫入請求。'))
    parser.add_argument('--self-test', action='store_true',
                        help='以假命令執行器跑三支子命令的正反例，不呼叫 docker')
    common = argparse.ArgumentParser(add_help=False)
    common.add_argument('--container', required=True)
    common.add_argument('--out', required=True, type=Path)
    commands = parser.add_subparsers(dest='fixture')
    commands.add_parser('s8_real_conditional_refresh_304_reuses_snapshot', parents=[common],
                        help='F-GHR4：兩次 refresh --forge，期望第二次 304 重用 snapshot')
    budget = commands.add_parser('s8_real_budget_exhausted_defers_only_dependent', parents=[common],
                                 help='F-GHR5：額度耗盡只讓相依 claim waiting')
    budget.add_argument('--dependent-claim', required=True)
    budget.add_argument('--unrelated-claim', required=True)
    commands.add_parser('s8_real_monitor_queries_zero_api_calls', parents=[common],
                        help='F-GHR6：連續 100 次 status 不增加 forge 請求計數')
    return parser


def main(argv=None, *, executor=None, sleep=None, clock=None):
    argv = list(sys.argv[1:] if argv is None else argv)
    sleep = time.sleep if sleep is None else sleep
    clock = time.time if clock is None else clock
    parser = build_parser()
    try:
        args = parser.parse_args(argv)
    except SystemExit as exc:
        return int(exc.code) if exc.code is not None else 0
    if args.self_test:
        return self_test()
    if args.fixture not in FIXTURES:
        parser.print_usage(sys.stderr)
        return 2
    if args.fixture == FIXTURES[1] and args.dependent_claim == args.unrelated_claim:
        parser.print_usage(sys.stderr)
        return 2
    if executor is None:
        executor = make_executor(args.container)
    try:
        return run_fixture(args, executor, sleep, clock)
    except SecretLeak:
        print('output_scan refused', file=sys.stderr)
        return 4
    except ObserveError:
        print('FAIL observe', file=sys.stderr)
        return 1


class Scripted:
    def __init__(self, mode, requests):
        self.mode = mode
        self.requests = requests
        self.not_modified = 0
        self.snapshots = 2
        self.manual_seq = None
        self.manual_served = False
        self.account = 'fixture-owner'
        self.refresh_calls = 0
        self.status_calls = 0
        self.pending = 0
        self.calls = []

    def payload(self, served):
        return {
            'account': self.account,
            'manual_seq': self.manual_seq,
            'manual_served': served,
            'not_modified': self.not_modified,
            'requests': self.requests,
            'snapshots': self.snapshots,
            'window_start_unix': 1_700_000_000,
            'forge_dependency_claims': [] if self.mode == 'ghr5-authz' else ['dep-claim'],
        }

    def __call__(self, argv, input=None, timeout=180):
        del input, timeout
        self.calls.append(list(argv))
        if argv[:2] == ['docker', 'inspect']:
            if self.mode == 'bad-identity':
                return CommandResult(1, '', 'inspect failed')
            return CommandResult(0, 'sha256:' + ('a' * 64) + '\n', '')
        if argv[:2] == ['docker', 'exec'] and str(argv[-1]).endswith('image-build-id'):
            return CommandResult(0, ('b' * 64) + '\n', '')
        if argv[:2] == ['docker', 'exec'] and 'python3' in argv:
            served = self.manual_served
            if self.pending:
                self.pending -= 1
                served = self.pending == 0
                self.manual_served = served
            return CommandResult(0, json.dumps(self.payload(served)), '')
        if argv[:3] == ['thala-ctl', 'exec', 'refresh']:
            return self.refresh()
        if argv[:3] == ['thala-ctl', 'exec', 'doctor']:
            return self.doctor()
        if argv[:3] == ['thala-ctl', 'exec', 'status']:
            return self.status()
        return CommandResult(1, '', 'unexpected command')

    def refresh(self):
        if self.mode == 'leak-token':
            self.refresh_calls += 1
            sample = 'gh' + 'p_' + 'selftest'
            return CommandResult(0, 'OK thala 命令完成\n' + sample + '\n', '')
        self.refresh_calls += 1
        self.requests += 1
        self.manual_seq = self.refresh_calls
        self.manual_served = False
        self.pending = 1
        if self.refresh_calls == 1:
            self.snapshots += 1
        if self.mode == 'ghr4-pass' and self.refresh_calls == 2:
            self.not_modified += 1
        if self.mode == 'ghr4-fail' and self.refresh_calls == 2:
            self.snapshots += 1
        body = json.dumps({'訊息': '已完成刷新', 'agent數量': 0, 'skill數量': 0, 'forge請求數': 1},
                          ensure_ascii=False)
        return CommandResult(0, 'OK thala 命令完成\n' + body + '\n', '')

    def doctor(self):
        if self.mode == 'leak-account':
            return CommandResult(0, 'OK thala 命令完成\n' + self.account + '\n', '')
        present = self.mode != 'ghr5-fail'
        body = {'entries': []}
        if present:
            body['entries'].append({
                'kind': 'forge_budget_exhausted',
                'claim': None,
                'job': None,
                'detail': 'forge request budget exhausted until 1',
            })
        return CommandResult(0, 'OK thala 命令完成\n' + json.dumps(body) + '\n', '')

    def status(self):
        self.status_calls += 1
        if self.mode == 'ghr6-fail' and self.status_calls == STATUS_CALLS:
            self.requests += 1
        if self.mode == 'leak-token':
            return CommandResult(0, 'OK thala 命令完成\n' + ('github' + '_pat_' + 'selftest') + '\n', '')
        dependent = {'claim': 'dep-claim', 'closed': False, 'facts_seq': 7,
                     'rendered': {'actions': ['等待外部 snapshot']},
                     'running_jobs': [], 'pending_launch': []}
        other = {'claim': 'other-claim', 'closed': False, 'facts_seq': 20,
                 'rendered': {'actions': ['啟動 job planning']},
                 'running_jobs': [{'job': 'job-1', 'attempt': 1}], 'pending_launch': []}
        if self.mode == 'ghr5-authz':
            dependent['rendered'] = {'actions': ['等待 agent 容量']}
        if self.mode == 'ghr5-pass':
            other['facts_seq'] = 20 + self.status_calls
        if self.mode == 'ghr5-closed':
            other = {'claim': 'other-claim', 'closed': True, 'facts_seq': 20,
                     'rendered': {'actions': []}, 'running_jobs': [], 'pending_launch': []}
        if self.mode == 'ghr5-global-stop':
            other = {'claim': 'other-claim', 'closed': False, 'facts_seq': 20,
                     'rendered': {'actions': ['啟動 job planning']}, 'running_jobs': [],
                     'pending_launch': [{'job': 'job-2', 'attempt': 1}]}
        body = {'claims': [dependent, other], 'degraded': False}
        return CommandResult(0, 'OK thala 命令完成\n' + json.dumps(body, ensure_ascii=False) + '\n', '')


def run_scripted(mode, fixture, requests, extra=()):
    import io
    from contextlib import redirect_stderr, redirect_stdout
    import tempfile
    executor = Scripted(mode, requests)
    stdout, stderr = io.StringIO(), io.StringIO()
    with tempfile.TemporaryDirectory(prefix='m5-github-real-') as directory:
        argv = [fixture, '--container', 'fixture-container', '--out', directory, *extra]
        with redirect_stdout(stdout), redirect_stderr(stderr):
            code = main(argv, executor=executor, sleep=lambda _seconds: None, clock=lambda: 1_700_000_000)
        files = {}
        for path in Path(directory).rglob('*'):
            if path.is_file():
                files[path.name] = path.read_text(encoding='utf-8')
    visible = stdout.getvalue() + stderr.getvalue()
    return code, visible, files, executor


def self_test():
    import io
    from contextlib import redirect_stderr, redirect_stdout
    import subprocess
    compile(OBSERVE_SOURCE, 'observe.py', 'exec')
    lowered = OBSERVE_SOURCE.lower()
    if 'token' in lowered or not OBSERVE_SOURCE.count("mode=ro"):
        print('FAIL observe source', file=sys.stderr)
        return 1
    original = subprocess.run

    def bomb(*_args, **_kwargs):
        raise AssertionError('self-test invoked a real process')

    subprocess.run = bomb
    failures = []
    try:
        help_out = io.StringIO()
        with redirect_stdout(help_out), redirect_stderr(io.StringIO()):
            help_code = main(['--help'])
        help_text = help_out.getvalue()
        if help_code != 0 or any(name not in help_text for name in FIXTURES):
            failures.append('help')
        usage = io.StringIO()
        with redirect_stdout(io.StringIO()), redirect_stderr(usage):
            usage_code = main(['s8_real_budget_exhausted_defers_only_dependent',
                               '--container', 'fixture-container', '--out', 'unused-out'])
        if usage_code != 2:
            failures.append('missing-claim-args')
        cases = (
            ('ghr4-pass', 's8_real_conditional_refresh_304_reuses_snapshot', 0, (), 0, 'PASS', True),
            ('ghr4-fail', 's8_real_conditional_refresh_304_reuses_snapshot', 0, (), 1, 'FAIL', True),
            ('ghr4-pass', 's8_real_conditional_refresh_304_reuses_snapshot', 18, (), 0, 'PASS', True),
            ('ghr4-pass', 's8_real_conditional_refresh_304_reuses_snapshot', 19, (), 3, 'REFUSED', False),
            ('ghr5-pass', 's8_real_budget_exhausted_defers_only_dependent', 20,
             ('--dependent-claim', 'dep-claim', '--unrelated-claim', 'other-claim'), 0, 'PASS', True),
            ('ghr5-fail', 's8_real_budget_exhausted_defers_only_dependent', 0,
             ('--dependent-claim', 'dep-claim', '--unrelated-claim', 'other-claim'), 1, 'FAIL', True),
            ('ghr5-pass', 's8_real_budget_exhausted_defers_only_dependent', 21,
             ('--dependent-claim', 'dep-claim', '--unrelated-claim', 'other-claim'), 3, 'REFUSED', False),
            ('ghr6-pass', 's8_real_monitor_queries_zero_api_calls', 2, (), 0, 'PASS', True),
            ('ghr6-fail', 's8_real_monitor_queries_zero_api_calls', 2, (), 1, 'FAIL', True),
            ('ghr5-closed', 's8_real_budget_exhausted_defers_only_dependent', 0,
             ('--dependent-claim', 'dep-claim', '--unrelated-claim', 'other-claim'), 1, 'FAIL', True),
            ('ghr5-global-stop', 's8_real_budget_exhausted_defers_only_dependent', 0,
             ('--dependent-claim', 'dep-claim', '--unrelated-claim', 'other-claim'), 1, 'FAIL', True),
            ('ghr5-authz', 's8_real_budget_exhausted_defers_only_dependent', 0,
             ('--dependent-claim', 'dep-claim', '--unrelated-claim', 'other-claim'), 1, 'FAIL', True),
        )
        for mode, fixture, requests, extra, expect, verdict, allows_thala in cases:
            code, visible, files, executor = run_scripted(mode, fixture, requests, extra)
            thala = [call for call in executor.calls if call[0] == 'thala-ctl']
            name = fixture + '.json'
            if code != expect or verdict not in visible or name not in files:
                failures.append(mode + '-exit')
                continue
            body = json.loads(files[name])
            if body.get('verdict') != verdict or body.get('fixture') != fixture:
                failures.append(mode + '-verdict')
                continue
            if not {'image_id', 'build_id', 'started_at', 'finished_at', 'before', 'after', 'note'} <= set(body):
                failures.append(mode + '-fields')
                continue
            if allows_thala != bool(thala):
                failures.append(mode + '-thala')
                continue
            if any(not command_allowed(call) for call in executor.calls):
                failures.append(mode + '-allowed')
            if mode == 'ghr4-pass' and expect == 0:
                if body['after']['not_modified'] != body['mid']['not_modified'] + 1:
                    failures.append('ghr4-delta')
                if body['after']['snapshots'] != body['mid']['snapshots']:
                    failures.append('ghr4-snapshots')
                if executor.refresh_calls != 2:
                    failures.append('ghr4-refresh-count')
            if mode == 'ghr4-fail':
                if 'rate_limit' not in body['note'] or '不改用其他 key' not in body['note']:
                    failures.append('ghr4-note')
            if mode == 'ghr5-fail' and 'ForgeBudgetExhausted' not in body['note']:
                failures.append('ghr5-note')
            if mode in ('ghr5-closed', 'ghr5-global-stop') and '無關 claim' not in body['note']:
                failures.append(mode + '-note')
            if mode == 'ghr5-authz' and '相依 claim' not in body['note']:
                failures.append('ghr5-authz-note')
            if mode == 'ghr6-pass' and executor.status_calls != STATUS_CALLS:
                failures.append('ghr6-count')
            if mode == 'ghr6-fail' and body['after']['requests'] == body['before']['requests']:
                failures.append('ghr6-delta')
            if verdict == 'REFUSED' and '20' not in body['note']:
                failures.append(mode + '-limit')
        same = io.StringIO()
        with redirect_stdout(io.StringIO()), redirect_stderr(same):
            same_code = main([FIXTURES[1], '--container', 'fixture-container', '--out', 'unused-out',
                              '--dependent-claim', 'x', '--unrelated-claim', 'x'],
                             executor=Scripted('ghr5-pass', 0), sleep=lambda _s: None,
                             clock=lambda: 1_700_000_000)
        if same_code != 2:
            failures.append('same-claim-args')
        code, visible, files, executor = run_scripted('leak-token', FIXTURES[0], 0)
        sample = 'gh' + 'p_' + 'selftest'
        if code != 4 or files or sample in visible or 'output_scan refused' not in visible:
            failures.append('redact-token')
        if any(call[:3] == ['thala-ctl', 'exec', 'refresh'] for call in executor.calls[1:]):
            pass
        code, visible, files, _executor = run_scripted(
            'leak-account', FIXTURES[1], 0,
            ('--dependent-claim', 'dep-claim', '--unrelated-claim', 'other-claim'))
        if code != 4 or files or 'fixture-owner' in visible or 'output_scan refused' not in visible:
            failures.append('redact-account')
        code, _visible, files, executor = run_scripted('bad-identity', FIXTURES[2], 0)
        if code != 1 or any(call[0] == 'thala-ctl' for call in executor.calls):
            failures.append('bad-identity')
        elif json.loads(files[FIXTURES[2] + '.json'])['verdict'] != 'FAIL':
            failures.append('bad-identity-verdict')
    finally:
        subprocess.run = original
    if failures:
        print('FAIL self-test ' + ','.join(failures), file=sys.stderr)
        return 1
    print('PASS self-test')
    return 0


if __name__ == '__main__':
    sys.exit(main())
