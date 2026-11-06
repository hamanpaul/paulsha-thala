#!/usr/bin/env python3
"""F-GHR4～F-GHR7 真 token 驗收（RC 容器；需 root 與真憑證，由編排者實跑）。

F-GHR4 走 `pr:` key（repos／pulls 端點，SP4 已驗會回 304）：需要一個相依既有 PR 的 claim
（--pr-claim），由 Core 對該 claim 產生的 dependency 請求觸發，腳本只觀測、不呼叫 refresh。
F-GHR7 需要 owner 事先在凍結的 source_repo 建立內文含 `thala-int:<id>` 標記、註明 agent
與模型的真 issue，並登記 follow-up；命令參數為 `--intervention` 與 `--issue`。腳本觸發兩次
report，檢查每次都有 fetched 讀回、report 判為 Verified，並檢查 report 程序環境。

本檔只準備證據腳本與 --self-test。self-test 注入假命令執行器，不呼叫 docker、
不讀 token 檔、不發 GitHub 請求。實機 PASS 由編排者取得，證據寫入 --out。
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
    's8_real_follow_up_issue_readback_verified',
)
ESTIMATE = {
    's8_real_conditional_refresh_304_reuses_snapshot': 2,
    's8_real_budget_exhausted_defers_only_dependent': 0,
    's8_real_monitor_queries_zero_api_calls': 0,
    's8_real_follow_up_issue_readback_verified': 2,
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
import json, sqlite3, sys, time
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
    pr_claim = sys.argv[1] if len(sys.argv) > 1 else ''
    pr_served = connection.execute(
        "SELECT COUNT(*) FROM forge_refresh_requests "
        "WHERE claim_id = ? AND object_key LIKE 'pr:%' AND served_seq IS NOT NULL",
        (pr_claim,)).fetchone()[0]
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
    'pr_served': int(pr_served),
    'window_start_unix': window,
    'manual_seq': None if manual is None else int(manual[0]),
    'manual_served': bool(manual is not None and manual[1] is not None),
    'account': account,
    'forge_dependency_claims': [row[0] for row in dependency],
}, sort_keys=True))
'''
ISSUE_OBSERVE_SOURCE = r'''
import json, sqlite3, sys
connection = sqlite3.connect('file:/state/state.db?mode=ro', uri=True, timeout=5)
try:
    connection.execute('PRAGMA query_only=ON')
    intervention, issue = sys.argv[1:3]
    follow_up = connection.execute(
        'SELECT repo, issue FROM intervention_follow_ups WHERE intervention_id = ?',
        (intervention,)).fetchone()
    if follow_up is None:
        result = {'registered': False, 'repo': '', 'issue': '', 'checks': []}
    else:
        repo, registered_issue = follow_up
        checks = connection.execute(
            'SELECT fetch, http_status FROM follow_up_issue_checks '
            'WHERE repo = ? AND issue = ? ORDER BY recorded_seq',
            (repo, registered_issue)).fetchall()
        result = {'registered': registered_issue == issue, 'repo': repo,
                  'issue': registered_issue, 'checks': checks}
finally:
    connection.close()
print(json.dumps(result, sort_keys=True))
'''
REPORT_SOURCE = r'''
import os, sys
suffix = '_' + ''.join(('T', 'O', 'K', 'E', 'N'))
names = ('GH' + suffix, 'GITHUB' + suffix, 'GH_ENTERPRISE' + suffix)
if any(name in os.environ for name in names):
    raise SystemExit(41)
sys.stderr.write('REPORT_ENV_CLEAN\n')
executable = '/opt/thala/bin/thala'
os.execv(executable, [executable, '--config', '/etc/thala/daemon.json',
    'report', '--cohort', '--format', 'json', '--forge-wait-secs', '30'])
'''
NO_304_NOTE = (
    '未觀測到 304：第二次 refresh 的 not_modified 沒有增加 1，或 snapshots 列數增加。'
    '本驗收只看相依 claim 的 pr: 請求（repos／pulls 端點，SP4 已驗會回 304），'
    '不使用 provider:github 的 rate_limit 端點。'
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


def observe_argv(container, pr_claim=''):
    return ['docker', 'exec', '-i', '--user', 'thala-core', container,
            'python3', '-c', 'import sys; exec(sys.stdin.read())', pr_claim]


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


def read_observe(executor, container, pr_claim=''):
    result = executor(observe_argv(container, pr_claim), input=OBSERVE_SOURCE, timeout=30)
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
    served = payload.get('pr_served')
    if isinstance(served, bool) or not isinstance(served, int) or served < 0:
        raise ObserveError('pr_served')
    seq = payload.get('manual_seq')
    if seq is not None and (isinstance(seq, bool) or not isinstance(seq, int)):
        raise ObserveError('manual_seq')
    if not isinstance(payload.get('manual_served'), bool):
        raise ObserveError('manual_served')
    claims = payload.get('forge_dependency_claims')
    if not isinstance(claims, list) or not all(isinstance(item, str) for item in claims):
        raise ObserveError('forge_dependency_claims')
    return payload


def issue_observe_argv(container, intervention, issue):
    return ['docker', 'exec', '--user', 'thala-core', container,
            'python3', '-c', ISSUE_OBSERVE_SOURCE, intervention, issue]


def read_issue_observe(executor, container, intervention, issue):
    result = executor(issue_observe_argv(container, intervention, issue), timeout=30)
    refuse_secret(result.stdout, '', scan_account=False)
    refuse_secret(result.stderr, '', scan_account=False)
    if result.returncode != 0:
        raise ObserveError('issue observe failed')
    try:
        payload = json.loads(result.stdout)
    except json.JSONDecodeError as error:
        raise ObserveError('issue observe json') from error
    if not isinstance(payload, dict) or not isinstance(payload.get('registered'), bool):
        raise ObserveError('issue observe shape')
    if not isinstance(payload.get('repo'), str) or not isinstance(payload.get('issue'), str):
        raise ObserveError('issue observe registration')
    checks = payload.get('checks')
    if not isinstance(checks, list) or any(
            not isinstance(row, list) or len(row) != 2 or not isinstance(row[0], str)
            or (row[1] is not None and (isinstance(row[1], bool) or not isinstance(row[1], int)))
            for row in checks):
        raise ObserveError('issue observe checks')
    return payload


def checked_output(result, account):
    refuse_secret(result.stdout, account)
    refuse_secret(result.stderr, account)
    return result


def report_has_verified(payload, intervention, issue):
    def is_verified(value):
        return str(value).replace('_', '').replace('-', '').lower() == 'verified'

    def visit(value):
        if isinstance(value, dict):
            intervention_value = value.get('intervention_id', value.get('intervention'))
            issue_value = value.get('issue')
            if isinstance(issue_value, dict):
                issue_value = issue_value.get('number', issue_value.get('issue'))
            matching_intervention = str(intervention_value or '') == intervention
            matching_issue = str(issue_value or '') == issue
            verdicts = [str(item).replace('_', '').replace('-', '').lower()
                        for key, item in value.items() if 'verdict' in str(key).lower()]
            if matching_intervention and matching_issue and 'verified' in verdicts:
                return True
            return any(visit(item) for item in value.values())
        if isinstance(value, list):
            if len(value) >= 3 and str(value[0]) == intervention:
                issue_value = value[1]
                if isinstance(issue_value, dict):
                    issue_value = issue_value.get('issue', issue_value.get('number'))
                if str(issue_value or '') == issue and is_verified(value[2]):
                    return True
            return any(visit(item) for item in value)
        return False

    return visit(payload)


def run_issue_report(executor, container, account):
    argv = ['docker', 'exec', '--user', 'thala-core', container,
            'python3', '-c', REPORT_SOURCE]
    if not command_allowed(argv):
        raise RuntimeError('command refused')
    result = checked_output(executor(argv, timeout=180), account)
    if result.returncode != 0 or 'REPORT_ENV_CLEAN' not in result.stderr:
        return None
    return unwrap_json(result)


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


def wait_pr_served(executor, container, pr_claim, target, sleep):
    # 相依 claim 的 pr: dependency 請求被服務的累計數達 target 才算完成一次 pr: 刷新。
    for _ in range(SERVICE_POLLS):
        current = read_observe(executor, container, pr_claim)
        if current['pr_served'] >= target:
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
    observed = read_observe(executor, args.container, getattr(args, 'pr_claim', ''))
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
    if fixture == 's8_real_follow_up_issue_readback_verified':
        return run_issue_readback(args, executor, sleep, clock, account, image_id, build_id, started, before)
    return run_monitor(args, executor, clock, account, image_id, build_id, started, before)


def run_refresh(args, executor, sleep, clock, account, image_id, build_id, started, observed):
    fixture = args.fixture
    base = observed['pr_served']
    first = wait_pr_served(executor, args.container, args.pr_claim, base + 1, sleep)
    if first is None:
        after = counts_of(observed)
        return emit(args.out, evidence_for(
            fixture, image_id, build_id, started, clock, after, after, 'FAIL',
            'forge worker 未在時限內服務相依 claim 的第一次 pr: 請求。不改用 provider:github key。'), account)
    second = wait_pr_served(executor, args.container, args.pr_claim, base + 2, sleep)
    before = counts_of(observed)
    mid = counts_of(first)
    if second is None:
        return emit(args.out, evidence_for(
            fixture, image_id, build_id, started, clock, before, mid, 'FAIL',
            'forge worker 未在時限內服務相依 claim 的第二次 pr: 請求。不改用 provider:github key。', mid), account)
    after = counts_of(second)
    if after['not_modified'] == mid['not_modified'] + 1 and after['snapshots'] == mid['snapshots']:
        note = '第二次 pr: 刷新的 not_modified 增加 1，snapshots 列數不變。'
        verdict = 'PASS'
    else:
        note = NO_304_NOTE
        verdict = 'FAIL'
    return emit(args.out, evidence_for(
        fixture, image_id, build_id, started, clock, before, after, verdict, note, mid), account)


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


def run_issue_readback(args, executor, sleep, clock, account, image_id, build_id, started, before):
    issue_before = read_issue_observe(executor, args.container, args.intervention, args.issue)
    if not issue_before['registered'] or issue_before['issue'] != args.issue:
        return emit(args.out, evidence_for(
            args.fixture, image_id, build_id, started, clock, before, before, 'FAIL',
            '指定的 follow-up issue 未登記或 issue 號碼不符。'), account)
    checkpoints = [len(issue_before['checks'])]
    current = issue_before
    for index in range(2):
        report_payload = run_issue_report(executor, args.container, account)
        if report_payload is None or not report_has_verified(
                report_payload, args.intervention, args.issue):
            after_payload = read_observe(executor, args.container)
            after = counts_of(after_payload)
            return emit(args.out, evidence_for(
                args.fixture, image_id, build_id, started, clock, before, after, 'FAIL',
                f'第 {index + 1} 次 report 未回報此 follow-up issue 為 Verified。'), account)
        target_count = checkpoints[-1] + 1
        for _ in range(SERVICE_POLLS):
            current = read_issue_observe(executor, args.container, args.intervention, args.issue)
            if len(current['checks']) >= target_count:
                break
            sleep(1)
        if len(current['checks']) != target_count or current['checks'][-1] != ['fetched', 200]:
            after_payload = read_observe(executor, args.container)
            after = counts_of(after_payload)
            return emit(args.out, evidence_for(
                args.fixture, image_id, build_id, started, clock, before, after, 'FAIL',
                f'第 {index + 1} 次 issue 讀回沒有恰好新增一列 fetched。'), account)
        checkpoints.append(len(current['checks']))

    after_payload = read_observe(executor, args.container)
    after = counts_of(after_payload)
    if checkpoints[1] == checkpoints[0] + 1 and checkpoints[2] == checkpoints[1] + 1:
        verdict = 'PASS'
        note = '兩次 report 均判定 Verified，且每次都新增一列 fetched issue 讀回。'
    else:
        verdict = 'FAIL'
        note = 'issue 讀回列數未逐次增加。'
    evidence = evidence_for(
        args.fixture, image_id, build_id, started, clock, before, after, verdict, note)
    evidence['issue_checks'] = checkpoints
    evidence['intervention'] = args.intervention
    evidence['issue'] = args.issue
    return emit(args.out, evidence, account)


def run_monitor(args, executor, clock, account, image_id, build_id, started, before):
    for _ in range(STATUS_CALLS):
        result = run_thala(executor, ['thala-ctl', 'exec', 'status'], account)
        if result.returncode != 0:
            after_payload = read_observe(executor, args.container)
            return emit(args.out, evidence_for(
                args.fixture, image_id, build_id, started, clock, before,
                counts_of(after_payload), 'FAIL', 'status 命令失敗。'), account)
    after = counts_of(read_observe(executor, args.container))
    if after['window_start_unix'] != before['window_start_unix']:
        verdict = 'REFUSED'
        note = '連續 100 次 status 期間跨小時窗（前後 window_start_unix 不同），前後計數不可比，不判 PASS。'
    elif after['requests'] == before['requests']:
        verdict = 'PASS'
        note = '連續 100 次 status 之後，本小時 forge_api_windows.requests 不變。'
    else:
        verdict = 'FAIL'
        note = '連續 100 次 status 之後，本小時 forge_api_windows.requests 有變化。'
    return emit(args.out, evidence_for(
        args.fixture, image_id, build_id, started, clock, before, after, verdict, note), account)


def build_parser():
    parser = argparse.ArgumentParser(description=(
        'F-GHR4～F-GHR7 真 token 驗收腳本。實機需 root、RC 容器與真憑證，由編排者執行；'
        '本程序不讀 token 檔，也不對 GitHub 發出寫入請求。'))
    parser.add_argument('--self-test', action='store_true',
                        help='以假命令執行器跑四支子命令的正反例，不呼叫 docker')
    common = argparse.ArgumentParser(add_help=False)
    common.add_argument('--container', required=True)
    common.add_argument('--out', required=True, type=Path)
    commands = parser.add_subparsers(dest='fixture')
    refresh = commands.add_parser('s8_real_conditional_refresh_304_reuses_snapshot', parents=[common],
                                  help='F-GHR4：相依既有 PR 的 claim 觸發兩次 pr: 刷新，期望第二次 304 重用 snapshot')
    refresh.add_argument('--pr-claim', required=True, help='相依既有 PR 的 claim id')
    budget = commands.add_parser('s8_real_budget_exhausted_defers_only_dependent', parents=[common],
                                 help='F-GHR5：額度耗盡只讓相依 claim waiting')
    budget.add_argument('--dependent-claim', required=True)
    budget.add_argument('--unrelated-claim', required=True)
    commands.add_parser('s8_real_monitor_queries_zero_api_calls', parents=[common],
                        help='F-GHR6：連續 100 次 status 不增加 forge 請求計數')
    follow_up = commands.add_parser('s8_real_follow_up_issue_readback_verified', parents=[common],
                                    help='F-GHR7：兩次唯讀 follow-up issue 讀回均為 Verified')
    follow_up.add_argument('--intervention', required=True, help='已登記的 break-glass 介入 ID')
    follow_up.add_argument('--issue', required=True, help='真 follow-up issue 十進位號碼')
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
    if args.fixture == FIXTURES[0] and not re.fullmatch(r'[A-Za-z0-9_.~-]{1,128}', args.pr_claim):
        parser.print_usage(sys.stderr)
        return 2
    if args.fixture == 's8_real_follow_up_issue_readback_verified':
        if not re.fullmatch(r'int-[1-9][0-9]*', args.intervention) or not re.fullmatch(
                r'[1-9][0-9]{0,9}', args.issue):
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
        self.pr_polls = 0
        self.window = 1_700_000_000
        self.calls = []
        self.issue_checks = 0
        self.issue_reports = 0

    def pr_state(self):
        # 每次帶 pr claim 的觀測推進一格：第 2 次起第一個 pr: 請求被服務（200，新 snapshot），
        # 第 4 次起第二個被服務（pass：304；fail：又下載一份 snapshot；never：永不服務）。
        self.pr_polls += 1
        served = 0
        if self.mode != 'ghr4-never' and self.pr_polls >= 2:
            served = 1
            if self.pr_polls == 2:
                self.requests += 1
                self.snapshots += 1
        if self.mode != 'ghr4-never' and self.pr_polls >= 4:
            served = 2
            if self.pr_polls == 4:
                self.requests += 1
                if self.mode == 'ghr4-pass':
                    self.not_modified += 1
                else:
                    self.snapshots += 1
        return served

    def payload(self, served, pr_served=0):
        return {
            'pr_served': pr_served,
            'account': self.account,
            'manual_seq': self.manual_seq,
            'manual_served': served,
            'not_modified': self.not_modified,
            'requests': self.requests,
            'snapshots': self.snapshots,
            'window_start_unix': self.window,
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
        if argv[:2] == ['docker', 'exec'] and ISSUE_OBSERVE_SOURCE in argv:
            registered = self.mode != 'ghr7-unregistered'
            checks = [['fetched', 200]] * self.issue_checks
            payload = {'registered': registered, 'repo': 'fixture/repo' if registered else '',
                       'issue': argv[-1] if registered else '', 'checks': checks}
            return CommandResult(0, json.dumps(payload), '')
        if argv[:2] == ['docker', 'exec'] and REPORT_SOURCE in argv:
            self.issue_reports += 1
            if self.mode == 'ghr7-env':
                return CommandResult(41, '', '')
            self.issue_checks += 1
            self.requests += 1
            verdict = 'AuthorNotAllowed' if self.mode == 'ghr7-unverified' else 'Verified'
            payload = {'follow_up_issues': [['int-1', {'repo': 'fixture/repo', 'issue': '4242'},
                                             verdict, None]]}
            return CommandResult(0, 'OK thala 命令完成\n' + json.dumps(payload),
                                 'REPORT_ENV_CLEAN\n')
        if argv[:2] == ['docker', 'exec'] and 'python3' in argv:
            served = self.manual_served
            if self.pending:
                self.pending -= 1
                served = self.pending == 0
                self.manual_served = served
            pr_served = 0
            if self.mode.startswith('ghr4') and argv[-1] == 'pr-claim-1':
                pr_served = self.pr_state()
            return CommandResult(0, json.dumps(self.payload(served, pr_served)), '')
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
        if self.mode == 'ghr6-window' and self.status_calls == STATUS_CALLS:
            self.window += 3600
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
        if 's8_real_follow_up_issue_readback_verified' not in FIXTURES:
            failures.append('ghr7-fixture')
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
        with redirect_stdout(io.StringIO()), redirect_stderr(io.StringIO()):
            pr_usage = main([FIXTURES[0], '--container', 'fixture-container', '--out', 'unused-out'])
        if pr_usage != 2:
            failures.append('missing-pr-claim')
        with redirect_stdout(io.StringIO()), redirect_stderr(io.StringIO()):
            issue_usage = main(['s8_real_follow_up_issue_readback_verified', '--container',
                                'fixture-container', '--out', 'unused-out'])
        if issue_usage != 2:
            failures.append('missing-issue-args')
        cases = (
            ('ghr4-pass', 's8_real_conditional_refresh_304_reuses_snapshot', 0, ('--pr-claim', 'pr-claim-1'), 0, 'PASS', False),
            ('ghr4-fail', 's8_real_conditional_refresh_304_reuses_snapshot', 0, ('--pr-claim', 'pr-claim-1'), 1, 'FAIL', False),
            ('ghr4-never', 's8_real_conditional_refresh_304_reuses_snapshot', 0, ('--pr-claim', 'pr-claim-1'), 1, 'FAIL', False),
            ('ghr4-pass', 's8_real_conditional_refresh_304_reuses_snapshot', 18, ('--pr-claim', 'pr-claim-1'), 0, 'PASS', False),
            ('ghr4-pass', 's8_real_conditional_refresh_304_reuses_snapshot', 19, ('--pr-claim', 'pr-claim-1'), 3, 'REFUSED', False),
            ('ghr5-pass', 's8_real_budget_exhausted_defers_only_dependent', 20,
             ('--dependent-claim', 'dep-claim', '--unrelated-claim', 'other-claim'), 0, 'PASS', True),
            ('ghr5-fail', 's8_real_budget_exhausted_defers_only_dependent', 0,
             ('--dependent-claim', 'dep-claim', '--unrelated-claim', 'other-claim'), 1, 'FAIL', True),
            ('ghr5-pass', 's8_real_budget_exhausted_defers_only_dependent', 21,
             ('--dependent-claim', 'dep-claim', '--unrelated-claim', 'other-claim'), 3, 'REFUSED', False),
            ('ghr6-pass', 's8_real_monitor_queries_zero_api_calls', 2, (), 0, 'PASS', True),
            ('ghr6-fail', 's8_real_monitor_queries_zero_api_calls', 2, (), 1, 'FAIL', True),
            ('ghr6-window', 's8_real_monitor_queries_zero_api_calls', 2, (), 3, 'REFUSED', True),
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
            if mode.startswith('ghr4') and verdict != 'REFUSED':
                # 退化防線：F-GHR4 不得再走 provider:github（refresh --forge／rate_limit）。
                if executor.refresh_calls != 0 or any('refresh' in call for call in executor.calls):
                    failures.append(mode + '-refresh-forge')
                observes = [call for call in executor.calls if 'python3' in call]
                if not observes or any(call[-1] != 'pr-claim-1' for call in observes):
                    failures.append(mode + '-pr-claim-arg')
            if mode == 'ghr4-fail':
                if 'pr:' not in body['note'] or 'rate_limit' not in body['note']:
                    failures.append('ghr4-note')
            if mode == 'ghr4-never' and 'pr:' not in body['note']:
                failures.append('ghr4-never-note')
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
            if mode == 'ghr6-window' and '跨小時窗' not in body['note']:
                failures.append('ghr6-window-note')
            if mode == 'ghr6-window' and body['before']['window_start_unix'] == body['after']['window_start_unix']:
                failures.append('ghr6-window-delta')
            if mode == 'ghr6-pass' and body['before']['window_start_unix'] != body['after']['window_start_unix']:
                failures.append('ghr6-same-window')
            if verdict == 'REFUSED' and mode != 'ghr6-window' and '20' not in body['note']:
                failures.append(mode + '-limit')
        issue_fixture = 's8_real_follow_up_issue_readback_verified'
        issue_args = ('--intervention', 'int-1', '--issue', '4242')
        for mode, expect, verdict, reports in (
                ('ghr7-pass', 0, 'PASS', 2),
                ('ghr7-unverified', 1, 'FAIL', 1),
                ('ghr7-env', 1, 'FAIL', 1),
                ('ghr7-unregistered', 1, 'FAIL', 0)):
            code, visible, files, executor = run_scripted(
                mode, issue_fixture, 0, issue_args)
            name = issue_fixture + '.json'
            if code != expect or verdict not in visible or name not in files:
                failures.append(mode + '-exit')
                continue
            body = json.loads(files[name])
            if body.get('verdict') != verdict or executor.issue_reports != reports:
                failures.append(mode + '-verdict')
            if any(not command_allowed(call) for call in executor.calls):
                failures.append(mode + '-allowed')
            if mode == 'ghr7-pass' and body.get('issue_checks') != [0, 1, 2]:
                failures.append('ghr7-check-history')
            if mode == 'ghr7-env' and executor.issue_checks != 0:
                failures.append('ghr7-env-checked-before-report')

        same = io.StringIO()
        with redirect_stdout(io.StringIO()), redirect_stderr(same):
            same_code = main([FIXTURES[1], '--container', 'fixture-container', '--out', 'unused-out',
                              '--dependent-claim', 'x', '--unrelated-claim', 'x'],
                             executor=Scripted('ghr5-pass', 0), sleep=lambda _s: None,
                             clock=lambda: 1_700_000_000)
        if same_code != 2:
            failures.append('same-claim-args')
        code, visible, files, executor = run_scripted('leak-token', FIXTURES[2], 0)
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
