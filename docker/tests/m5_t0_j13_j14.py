"""Explicit T0-03 acceptance artifact; real Runtime, host preflight and container CLI."""
import json
import os
from pathlib import Path
import shutil
import subprocess
import sys
import time
import traceback

source = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(source / 'docker/tests'))
from m5_t0_runtime import Runtime

tree = subprocess.check_output(['git', 'rev-parse', 'HEAD^{tree}'], cwd=source, text=True).strip()
run_id = '03-' + time.strftime('%Y%m%dT%H%M%SZ', time.gmtime())
r = Runtime(run_id, image='thala-ci-test:t0-03', expected_source_tree=tree)
real_docker = shutil.which('docker')
result = {'source': 't0-fake-external-observations-not-t1-t2', 'run_id': run_id,
          'source_tree': tree, 'passed': False}
artifact = source / 'target/m5-t0-03/acceptance.json'
# 乾淨 checkout 沒有 target/：啟動任何資源前先建立輸出目錄，避免驗收成功卻無法交付證據。
artifact.parent.mkdir(parents=True, exist_ok=True)

def save(name, value):
    path = r.run_root / name
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_text(json.dumps(value, ensure_ascii=False, indent=2) + '\n')

def command(argv, *, stdin=None, env=None, cwd=None, code=0):
    out = subprocess.run([str(a) for a in argv], input=stdin, text=True,
                         capture_output=True, env=env or r.docker_env, cwd=cwd, timeout=120)
    with (r.run_root / 'commands.jsonl').open('a') as log:
        log.write(json.dumps({'argv': [str(a) for a in argv], 'returncode': out.returncode,
                              'stdout': out.stdout, 'stderr': out.stderr}) + '\n')
    assert out.returncode == code, (argv, code, out.returncode, out.stdout, out.stderr)
    return out

def dex(args, *, stdin=None, user='thala-core', code=0):
    r.verify_runtime_inspect()
    return command([real_docker, 'exec', '-i', '--user', user,
                    '-e', 'THALA_CONTAINER=' + r.name,
                    '-e', 'THALA_CONFIG=/etc/thala/daemon.json', r.name, *args],
                   stdin=stdin, code=code)

try:
    r.create()
    result['image_id'] = r.image_id
    result['run_root'] = str(r.run_root)
    inspected_runtime = r.inspect()
    save('runtime-inspect.json', inspected_runtime)
    state_mountpoint = next(m['Source'] for m in inspected_runtime['Mounts']
                            if m.get('Destination') == '/state' and m.get('Type') == 'volume')
    config = json.loads(dex(['cat', '/opt/thala/daemon.default.json'], user='0').stdout)
    config['judgment_providers'][0]['monthly_cost_cap_micros'] = 'unlimited'
    (r.config_dir / 'daemon.json').write_text(json.dumps(config))
    (r.config_dir / 'daemon.json').chmod(0o644)
    dex(['test', '-x', '/usr/local/libexec/thala-m5-t0-fixture'])
    result['fixture_mode'] = dex(['stat', '-c', '%a', '/usr/local/libexec/thala-m5-t0-fixture']).stdout.strip()
    assert result['fixture_mode'] == '555'

    # Create a standalone fixture Git history from the pinned source archive, never bind a checkout.
    repo = r.run_root / 'repo'
    repo.mkdir()
    archive = r.run_root / 'source.tar'
    with archive.open('wb') as out:
        subprocess.run(['git', 'archive', 'HEAD'], cwd=source, stdout=out, check=True)
    command(['tar', '-xf', archive, '-C', repo])
    git_env = dict(r.docker_env, GIT_CONFIG_NOSYSTEM='1', GIT_CONFIG_GLOBAL='/dev/null',
                   GIT_AUTHOR_NAME='T0 fixture', GIT_COMMITTER_NAME='T0 fixture',
                   GIT_AUTHOR_EMAIL='fixture@example.invalid', GIT_COMMITTER_EMAIL='fixture@example.invalid')
    def git(*args):
        return command(['git', '-C', repo, *args], env=git_env).stdout.strip()
    git('init', '-q', '-b', 'main')
    git('add', '.')
    git('commit', '-qm', 'T0 fixture base')
    assert git('rev-parse', 'HEAD^{tree}') == tree
    git('checkout', '-qb', 'flaky')
    git('commit', '--allow-empty', '-qm', 'T0 fake flaky prerequisite')
    git('checkout', '-q', 'main')
    git('merge', '--no-ff', '-qm', 'Merge m5-flaky-carryover WP-F', 'flaky')
    tip = git('rev-parse', 'HEAD')
    for branch in ('m5-trial', 'm5-inject'):
        git('branch', branch, tip)
    r.verify_runtime_inspect()
    command([real_docker, 'cp', str(repo), r.name + ':/git/repo'])
    dex(['chown', '-R', 'thala-core:thala-core', '/git/repo'], user='0')
    assert dex(['git', '-C', '/git/repo', 'rev-parse', 'HEAD^{tree}']).stdout.strip() == tree

    fixtures = source / 'docker/tests/fixtures/m5-t0'
    templates = {k: json.loads((fixtures / v).read_text()) for k, v in
                 [('freeze', 'freeze-template.json'), ('price_table', 'price-table.json'), ('signoffs', 'signoffs.json')]}
    bundle = json.loads(dex(['/usr/local/libexec/thala-m5-fake-freeze', '--repo-dir', '/git/repo',
                             '--config', '/etc/thala/daemon.json', '--preflight-stamp', '20000101T000000Z'],
                            stdin=json.dumps(templates)).stdout)
    exit_dir = r.run_root / 'docs/m5-exit'
    bind = r.config_dir / 'm5-exit'
    exit_dir.mkdir(parents=True)
    bind.mkdir()
    for name, body in bundle.items():
        for folder in (exit_dir, bind):
            (folder / name).write_text(json.dumps(body))
    fixture_root = '/tmp/thala-m5-t0-' + run_id
    dex(['mkdir', '-p', fixture_root])
    dex(['cp', '/etc/thala/daemon.json', fixture_root + '/daemon.json'])
    raw = json.loads(dex(['/usr/local/libexec/thala-m5-t0-fixture', 'material', '--run-root', fixture_root,
                          '--config', fixture_root + '/daemon.json']).stdout)
    save('raw.json', raw)
    container_db = ['/usr/local/libexec/thala-m5-t0-fixture', '--db', '/state/state.db',
                    '--state-mountpoint', state_mountpoint]
    save('before-seed.json', json.loads(dex([container_db[0], 'readback', *container_db[1:]]).stdout))
    seed = json.loads(dex([container_db[0], 'seed-readiness', *container_db[1:]], stdin=json.dumps(raw)).stdout)
    assert seed['freezes'] == [] and seed['witness_findings'] == []
    save('after-seed.json', seed)

    # Explicit fake external host observations. Neither wrapper emits a ReadinessView.
    obs = raw['host_observations']
    for name, sentinel in [('jev/key', 't0-fake-jev-sentinel'),
                           ('pi/vertex-key', 'AIza' + 'T0FakeVertexSentinelForOfflineOnly000')]:
        path = r.host_root / 'creds' / name
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_text(sentinel)
        path.chmod(0o600)
    egress = r.host_root / 'audit/egress'
    egress.mkdir(parents=True)
    (r.host_root / 'audit/disk-guard.json').write_text(json.dumps(obs['disk_guard_record']))
    (egress / 'none.jsonl').write_text(''.join(json.dumps(e) + '\n' for e in obs['egress_events']))
    p90 = r.home / 'prj_pri/thala-model-eval/v1/p90.json'
    p90.parent.mkdir(parents=True)
    p90.write_text(json.dumps({k: obs[k] for k in ('jobs_per_item_p90', 'tokens_per_job_p90')}))
    gh = json.loads((fixtures / 'gh-fixture.json').read_text())
    gh['commits']['m5-trial'] = tip
    save('gh-fixture.json', gh)
    bin_dir = r.run_root / 'bin'
    bin_dir.mkdir()
    shutil.copyfile(fixtures / 'fake_gh.py', bin_dir / 'gh')
    (bin_dir / 'crontab').write_text('#!/bin/sh\nprintf "%s\\n" "*/5 * * * * THALA_HOST_ROOT=$THALA_HOST_ROOT thala-ctl disk-guard"\n')
    save('transport.json', {'docker': real_docker, 'docker_env': r.docker_env, 'name': r.name,
                            'container_id': r.registered_containers[r.name]})
    (bin_dir / 'docker').write_text('''#!/usr/bin/env python3
import json, os, pathlib, subprocess, sys
root = pathlib.Path(os.environ['T0_ROOT'])
info = json.loads((root/'transport.json').read_text())
a = sys.argv[1:]
with (root/'host-docker-calls.jsonl').open('a') as log: log.write(json.dumps(a)+'\\n')
if a[:1] == ['exec']:
    if info['name'] not in a: raise SystemExit('foreign container refused')
    if '# WP18_JUDGMENT_HOST_FACTS' in ' '.join(a):
        raw = json.loads((root/'raw.json').read_text())['host_observations']
        print(json.dumps({k:raw[k] for k in ('judgment_endpoint_strict','judgment_uid_present','judgment_proxy_uid_present','judgment_proxy_running')}))
        sys.exit(0)
    if 'trial preflight --format json' in ' '.join(a):
        text = sys.stdin.read()
        (root/'host-facts.json').write_text(text)
        out = subprocess.run([info['docker'],*a], input=text, text=True, env=info['docker_env'])
        sys.exit(out.returncode)
elif a[:1] == ['ps']:
    print(info['name']); sys.exit(0)
elif a[:2] != ['image','inspect']:
    raise SystemExit('unexpected docker operation refused')
sys.exit(subprocess.run([info['docker'],*a],env=info['docker_env']).returncode)
''')
    for p in bin_dir.iterdir(): p.chmod(0o755)
    env = dict(r.docker_env, **r.temporary_environment(), PATH=str(bin_dir)+':'+r.docker_env['PATH'],
               THALA_IMAGE='thala-ci-test:t0-03', THALA_HOST_DISK_PATHS=str(r.run_root),
               THALA_TEST_FREE_BYTES=str(obs['disk_available_bytes']), T0_ROOT=str(r.run_root),
               GH_TOKEN='t0-fake-github-sentinel', THALA_FAKE_GH_SCENARIO='m5-t0:'+run_id,
               THALA_FAKE_GH_LOG=str(r.run_root/'gh-calls.jsonl'), M5_T0_FAKE_GH_FIXTURE=str(r.run_root/'gh-fixture.json'))
    host = command([source/'scripts/container/thala-ctl', 'm5', 'preflight'], env=env, cwd=r.run_root)
    latest = sorted(exit_dir.glob('preflight-*.json'))[-1]
    ready = json.loads(latest.read_text())
    assert ready['ready'] and len(ready['checks']) == 18 and all(c[1] != 'fail' for c in ready['checks'])
    assert latest.read_bytes() == (bind/latest.name).read_bytes()
    assert not list(r.host_root.glob('m5.*'))
    facts = json.loads((r.run_root/'host-facts.json').read_text())
    cli = json.loads(dex(['thala', 'trial', 'preflight', '--format', 'json'], stdin=json.dumps(facts)).stdout)
    assert cli['ready'] and len(cli['checks']) == 18
    save('cli-readiness.json', cli)
    low = dict(facts, disk_available_bytes=1)
    refused = json.loads(dex(['thala', 'trial', 'preflight', '--format', 'json'], stdin=json.dumps(low), code=3).stdout)
    assert any(c[:2] == ['disk', 'fail'] for c in refused['checks'])
    newer = bind / 'preflight-99991231T235959Z.json'
    newer.write_text(json.dumps(refused))
    dex(['thala', 'trial', 'freeze', 'install', '--file', '/etc/thala/m5-exit/freeze.json'], code=3)
    newer.unlink()
    assert sorted(bind.glob('preflight-*.json'))[-1].name == latest.name
    installed = dex(['thala', 'trial', 'freeze', 'install', '--file', '/etc/thala/m5-exit/freeze.json'])
    readback = json.loads(dex([container_db[0], 'readback', *container_db[1:]]).stdout)
    save('j14-readback.json', readback)
    assert len(readback['freezes']) == 1 and readback['witness_findings'] == []
    assert readback['freezes'][0][0]['freeze_digest'] == bundle['freeze.json']['freeze_digest']
    calls = [json.loads(line) for line in (r.run_root/'gh-calls.jsonl').read_text().splitlines()]
    assert calls and all(c['accepted'] for c in calls)
    result.update(passed=True, host_stdout=host.stdout, checks=ready['checks'], latest_evidence=latest.name,
                  cli_ready=cli['ready'], latest_fail_refused=True, install_stdout=installed.stdout,
                  freeze_digest=bundle['freeze.json']['freeze_digest'])
except BaseException:
    result['error'] = traceback.format_exc()
    if r.run_root.exists(): result['failure_capture_errors'] = r._save_failure_evidence()
finally:
    result['cleanup_errors'] = r.cleanup()
    result['registered_containers_remaining'] = r.registered_containers
    result['registered_volumes_remaining'] = r.registered_volumes
    if result['cleanup_errors']: result['passed'] = False
    artifact.write_text(json.dumps(result, ensure_ascii=False, indent=2)+'\n')
    print(json.dumps(result, ensure_ascii=False, indent=2))
    sys.exit(0 if result['passed'] else 1)
