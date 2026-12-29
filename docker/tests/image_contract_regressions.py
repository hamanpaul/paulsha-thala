import json
import os
import shutil
import tempfile
import pathlib
import subprocess
import sys
import unittest

TOOL = pathlib.Path(__file__).resolve().parents[2] / 'scripts/container/thala-ctl.d/image-contract.py'


def build_info():
    return {'daemon_protocol': 1, 'monitor_wire': 3, 'schema_contract': {
        'range': {'readable_min': 5, 'readable_max': 6, 'writable_min': 5,
                  'writable_max': 6, 'migrates_to': None}, 'migration_target': 6}}


def invoke(command, *values):
    return subprocess.run([sys.executable, '-I', str(TOOL), command,
                           *(json.dumps(value) for value in values)],
                          capture_output=True, text=True, check=False)


class ImageContractTests(unittest.TestCase):
    def test_labels_release_and_test_support(self):
        info = build_info()
        result = invoke('labels', info)
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(result.stdout, 'thala.daemon-protocol=1\nthala.monitor-wire=3\nthala.schema-range=5..=6\n')
        info['schema_contract']['range']['writable_max'] = 7
        self.assertIn('thala.schema-range=5..=7\n', invoke('labels', info).stdout)

    def test_invalid_build_info(self):
        for key in ('daemon_protocol', 'monitor_wire'):
            for value in (None, True, 0, -1, 4294967296, '1'):
                info = build_info()
                if value is None:
                    del info[key]
                else:
                    info[key] = value
                with self.subTest(key=key, value=value):
                    result = invoke('labels', info)
                    self.assertEqual(result.returncode, 3)
                    self.assertEqual(result.stdout, '')
                    self.assertIn(key, result.stderr)
        for mutation in ('missing', 'range', 'target', 'readable'):
            info = build_info()
            if mutation == 'missing':
                del info['schema_contract']
            elif mutation == 'range':
                info['schema_contract']['range']['writable_min'] = 7
            elif mutation == 'target':
                info['schema_contract']['migration_target'] = 7
            else:
                info['schema_contract']['range']['readable_min'] = True
            with self.subTest(mutation=mutation):
                result = invoke('labels', info)
                self.assertEqual(result.returncode, 3)
                self.assertEqual(result.stdout, '')

    def test_verify_labels(self):
        info = build_info()
        labels = {'thala.daemon-protocol': '1', 'thala.monitor-wire': '3', 'thala.schema-range': '5..=6'}
        manifest = {'daemon_protocol': 1, 'monitor_wire': 3, 'schema_version': 6}
        self.assertEqual(invoke('verify', labels, info, manifest).returncode, 0)
        old = dict(zip(labels, ('2', '2', '5..=5')))
        result = invoke('verify', old, info, manifest)
        self.assertEqual(result.returncode, 3)
        self.assertEqual(len(result.stderr.splitlines()), 3)
        for key in labels:
            self.assertIn(key, result.stderr)
        for key in labels:
            for missing in (False, True):
                changed = labels.copy()
                if missing:
                    del changed[key]
                else:
                    changed[key] = 'wrong'
                result = invoke('verify', changed, info)
                self.assertEqual(result.returncode, 3)
                self.assertEqual(len(result.stderr.splitlines()), 1)
                self.assertIn(key, result.stderr)
        for key in manifest:
            changed = manifest.copy()
            changed[key] = 9
            result = invoke('verify', labels, info, changed)
            self.assertEqual(result.returncode, 3)
            self.assertIn(key, result.stderr)
        del info['daemon_protocol']
        self.assertEqual(invoke('verify', labels, info).returncode, 3)


def prepare_build_fixture(temp):
    # 共用候選版建置腳本、實際映像契約檢查和 Docker 呼叫紀錄。各案例自行準備 Git 狀態。
    root = TOOL.parents[3]
    repo = temp / 'repo'
    for name in ('docker/build.sh', 'docker/versions.env', 'scripts/container/thala-ctl.d/image-contract.py'):
        destination = repo / name
        destination.parent.mkdir(parents=True, exist_ok=True)
        shutil.copy(root / name, destination)
    env = dict(os.environ, HOME=str(temp), XDG_CONFIG_HOME=str(temp), TMPDIR=str(temp),
               PATH=str(temp) + ':/usr/bin:/bin', THALA_AGY_FILE='', THALA_PI_URL='',
               THALA_PI_SHA256='', THALA_BUILD_SOURCE_TREE='', LOG=str(temp / 'calls'), INFO=str(temp / 'info'))
    docker = temp / 'docker'
    docker.write_text(r"""#!/usr/bin/python3
import json, os, pathlib, sys
args = sys.argv[1:]
with open(os.environ['LOG'], 'a') as out: out.write(json.dumps(args) + '\n')
if '--output' in args:
    if os.environ.get('FAIL_EXPORT'): sys.exit(9)
    dest = args[args.index('--output') + 1].split('dest=', 1)[1]
    pathlib.Path(dest, 'build-info.json').write_text(pathlib.Path(os.environ['INFO']).read_text())
elif args[0] == 'build':
    pathlib.Path(args[args.index('--iidfile') + 1]).write_text('sha256:fixture')
    labels = dict(args[i + 1].split('=', 1) for i, arg in enumerate(args) if arg == '--label')
    pathlib.Path(os.environ['LOG'] + '.labels').write_text(json.dumps(labels))
elif args[:2] == ['image', 'inspect']:
    if os.environ.get('FAIL_INSPECT'): sys.exit(9)
    print('invalid' if os.environ.get('BAD_INSPECT') else pathlib.Path(os.environ['LOG'] + '.labels').read_text())
elif args[0] == 'run':
    if os.environ.get('FAIL_RUN'): sys.exit(9)
    if os.environ.get('BAD_RUN'): print('invalid')
    elif '--build-info' in args:
        info = json.loads(pathlib.Path(os.environ['INFO']).read_text())
        if os.environ.get('BAD_BINARY'): info['monitor_wire'] = 4
        print(json.dumps(info))
    else:
        if os.environ.get('FAIL_MANIFEST'): sys.exit(9)
        if os.environ.get('BAD_MANIFEST_JSON'):
            print('invalid')
            sys.exit(0)
        print(json.dumps({'daemon_protocol': 1, 'monitor_wire': 4 if os.environ.get('BAD_MANIFEST') else 3, 'schema_version': 6}))
""")
    docker.chmod(0o755)
    return repo, env


class BuildScriptTests(unittest.TestCase):
    def test_build_exports_contract_and_rejects_failures(self):
        with tempfile.TemporaryDirectory() as directory:
            temp = pathlib.Path(directory)
            repo, env = prepare_build_fixture(temp)

            def git(*args):
                subprocess.run(['git', '-C', str(repo), *args], check=True, capture_output=True, env=env)

            git('init', '-q'); git('config', 'user.name', 'test'); git('config', 'user.email', 'test@example.invalid')
            git('add', '.'); git('commit', '-qm', 'fixture')
            agy = temp / 'agy'; agy.write_text('fixture')
            for target in ('prod', 'ci-release', 'ci-test'):
                info = build_info()
                if target == 'ci-test': info['schema_contract']['range']['writable_max'] = 7
                (temp / 'info').write_text(json.dumps(info))
                (temp / 'calls').write_text('')
                current = dict(env, THALA_AGY_FILE=str(agy) if target == 'prod' else '')
                result = subprocess.run(['bash', str(repo / 'docker/build.sh'), '--target', target, '--tag', 'fixture'], env=current, capture_output=True, text=True)
                self.assertEqual(result.returncode, 0, result.stderr)
                calls = [json.loads(line) for line in (temp / 'calls').read_text().splitlines()]
                self.assertEqual(len(calls), 6)
                self.assertNotIn('--tag', calls[1])
                self.assertEqual(calls[-1], ['tag', 'sha256:fixture', 'fixture'])
                self.assertEqual(calls[2][:2], ['image', 'inspect'])
                self.assertEqual(calls[0][calls[0].index('--target') + 1], 'test-build-info' if target == 'ci-test' else 'release-build-info')
                dest = calls[0][calls[0].index('--output') + 1].split('dest=', 1)[1]
                self.assertFalse(pathlib.Path(dest).exists())
                labels = [calls[1][i + 1] for i, arg in enumerate(calls[1]) if arg == '--label']
                self.assertIn('thala.daemon-protocol=1', labels)
                self.assertIn('thala.monitor-wire=3', labels)
                self.assertIn('thala.schema-range=5..=' + ('7' if target == 'ci-test' else '6'), labels)
            for mode in ('BAD_BINARY', 'BAD_MANIFEST', 'FAIL_INSPECT', 'BAD_INSPECT', 'FAIL_RUN', 'BAD_RUN', 'FAIL_MANIFEST', 'BAD_MANIFEST_JSON'):
                (temp / 'info').write_text(json.dumps(build_info()))
                (temp / 'calls').write_text('')
                result = subprocess.run(['bash', str(repo / 'docker/build.sh'), '--target', 'ci-release', '--tag', 'fixture'], env=dict(env, **{mode: '1'}), capture_output=True, text=True)
                self.assertEqual(result.returncode, 3, (mode, result.stderr))
                self.assertTrue(result.stderr)
                if mode == 'BAD_BINARY':
                    self.assertIn('thala.monitor-wire', result.stderr)
                    self.assertIn('3', result.stderr)
                    self.assertIn('4', result.stderr)
                calls = [json.loads(line) for line in (temp / 'calls').read_text().splitlines()]
                self.assertFalse(any(call[0] == 'tag' for call in calls))
            for mode in ('missing', 'invalid', 'export'):
                info = build_info()
                if mode == 'missing': del info['monitor_wire']
                (temp / 'info').write_text('invalid' if mode == 'invalid' else json.dumps(info))
                (temp / 'calls').write_text('')
                result = subprocess.run(['bash', str(repo / 'docker/build.sh'), '--target', 'ci-release', '--tag', 'fixture'], env=dict(env, FAIL_EXPORT='1' if mode == 'export' else ''), capture_output=True)
                self.assertNotEqual(result.returncode, 0)
                self.assertEqual(len((temp / 'calls').read_text().splitlines()), 1)

    def test_dockerfile_contract_sources(self):
        text = (TOOL.parents[3] / 'docker/Dockerfile').read_text()
        for name in ('daemon-protocol', 'monitor-wire', 'schema-range'):
            self.assertNotIn('thala.' + name + '=', text)
        for stage, path in (('builder', '/workspace/target/release/thala-daemon'), ('test-builder', '/workspace/target/test-support/release/thala-daemon')):
            source = 'release-info-source' if stage == 'builder' else 'test-info-source'
            export = 'release-build-info' if stage == 'builder' else 'test-build-info'
            self.assertIn('FROM ' + stage + ' AS ' + source + '\nRUN ' + path + ' --build-info > /build-info.json', text)
            self.assertIn('FROM scratch AS ' + export + '\nCOPY --from=' + source + ' /build-info.json /build-info.json', text)
            self.assertIn('COPY --from=' + stage + ' ' + path + ' /opt/thala/bin/thala-daemon', text)


class ShellContractTests(unittest.TestCase):
    def test_contract_cases(self):
        labels = {'thala.daemon-protocol': '1', 'thala.monitor-wire': '3', 'thala.schema-range': '5..=6'}
        old_labels = dict(zip(labels, ('2', '2', '5..=5')))
        old = {'build_flavor': 'release', 'schema_contract': {'range': {'writable_min': 5, 'writable_max': 6}}, 'source_tree': 'fixture'}
        cases = [('ok', labels, build_info(), 'image', 0)]
        for key, value in labels.items():
            changed = labels.copy(); changed[key] = 'wrong'
            cases.append((key, changed, build_info(), 'image', 3))
        missing = labels.copy(); del missing['thala.monitor-wire']
        info = build_info(); del info['schema_contract']
        partial = dict(old, daemon_protocol=1)
        cases += [('null', None, build_info(), 'image', 3), ('missing', missing, build_info(), 'image', 3),
                  ('schema', labels, info, 'image', 3), ('old', old_labels, old, 'image', 0),
                  ('other', old_labels, old, 'other', 3), ('absent', old_labels, old, None, 3),
                  ('partial', old_labels, partial, 'image', 3), ('array', old_labels, [], 'image', 3),
                  ('invalid', old_labels, 'INVALID', 'image', 3), ('inspect', labels, build_info(), 'image', 4),
                  ('run', labels, build_info(), 'image', 4)]
        with tempfile.TemporaryDirectory() as directory:
            root = pathlib.Path(directory)
            for name in ('home', 'host', 'bin'): (root / name).mkdir()
            docker = root / 'bin/docker'
            docker.write_text(r"""#!/usr/bin/python3
import json, os, sys
args = sys.argv[1:]
with open(os.environ['CALLS'], 'a') as f: f.write(json.dumps(args) + '\n')
if args[:2] == ['image', 'inspect']:
    if os.environ['MODE'] == 'inspect': sys.exit(1)
    print(os.environ['LABELS'])
elif args[0] == 'run':
    if os.environ['MODE'] == 'run': sys.exit(1)
    print(os.environ['INFO'])
else: sys.exit(9)
""")
            docker.chmod(0o755)
            for name, current_labels, current_info, previous, expected in cases:
                with self.subTest(name=name):
                    calls = root / 'calls'; calls.write_text('')
                    env = dict(os.environ, HOME=str(root / 'home'), THALA_HOST_ROOT=str(root / 'host'),
                               PATH=str(root / 'bin') + ':/usr/bin:/bin', CALLS=str(calls), MODE=name,
                               LABELS=json.dumps(current_labels), INFO=current_info if current_info == 'INVALID' else json.dumps(current_info))
                    args = ['bash', '-c', 'source "$1"; shift; thala_ctl_verify_image_contract "$@"', 'bash', str(TOOL.with_name('common.sh')), 'image']
                    if previous is not None: args.append(previous)
                    result = subprocess.run(args, env=env, text=True, capture_output=True)
                    self.assertEqual(result.returncode, expected, result.stderr)
                    self.assertEqual(result.stdout, '')
                    logged = [json.loads(line) for line in calls.read_text().splitlines()]
                    self.assertEqual(logged[0], ['image', 'inspect', '--format', '{{json .Config.Labels}}', 'image'])
                    if name != 'inspect':
                        self.assertEqual(logged[1], ['run', '--rm', '--network', 'none', '--read-only', '--entrypoint', '/opt/thala/bin/thala-daemon', 'image', '--build-info'])
                    self.assertEqual(len(logged), 1 if name == 'inspect' else 2)
                    self.assertEqual(list((root / 'home').iterdir()), [])
                    self.assertEqual(list((root / 'host').iterdir()), [])
                    if expected == 3: self.assertTrue(result.stderr.startswith('REFUSED'), result.stderr)
                    if expected == 4: self.assertTrue(result.stderr.startswith('FAILED'), result.stderr)
                    if name == 'old':
                        self.assertEqual(len(result.stderr.splitlines()), 1)
                        for value in ('WARN', 'image', '2', '5..=5'): self.assertIn(value, result.stderr)
                    else: self.assertNotIn('WARN', result.stderr)
                    if name in labels:
                        for value in (name, 'wrong', labels[name]): self.assertIn(value, result.stderr)


class UpgradeContractTests(unittest.TestCase):
    def test_upgrade_contract_before_side_effects(self):
        labels = {'org.opencontainers.image.revision': 'ab' * 20, 'thala.flavor': 'prod',
                  'thala.daemon-protocol': '1', 'thala.monitor-wire': '3', 'thala.schema-range': '5..=6'}
        cases = [('ok', 0), ('thala.daemon-protocol', 3), ('thala.monitor-wire', 3),
                 ('thala.schema-range', 3), ('old', 3), ('missing', 3), ('run-fail', 4), ('force', 3),
                 ('settle', 0), ('doctor-error', 4), ('doctor-timeout', 4)]
        with tempfile.TemporaryDirectory() as directory:
            root = pathlib.Path(directory)
            docker = root / 'docker'
            docker.write_text(r"""#!/usr/bin/python3
import json, os, pathlib, sys
a = sys.argv[1:]; root = pathlib.Path(os.environ['THALA_HOST_ROOT'])
with (root / 'calls').open('a') as f: f.write(json.dumps(['docker'] + a) + '\n')
if a[0] == 'image':
    print('m5-control-2' if 'thala.control-evidence' in ' '.join(a) else os.environ['LABELS'])
elif a[0] == 'inspect': print('fixture-run' if 'installer-run' in ' '.join(a) else 'old:image')
elif a[0] == 'run':
    if '--build-info' in a:
        if os.environ['MODE'] == 'run-fail': sys.exit(1)
        print(os.environ['INFO'])
    else: print('{}')
elif a[0] == 'stop': (root / 'container').write_text('stopped')
elif a[0] == 'rm': (root / 'container').write_text('removed')
""")
            docker.chmod(0o755)
            ctl = root / 'ctl'
            ctl.write_text(r"""#!/usr/bin/python3
import json, os, pathlib, sys
root = pathlib.Path(os.environ['THALA_HOST_ROOT']); a = sys.argv[1:]
with (root / 'calls').open('a') as f: f.write(json.dumps(['ctl'] + a) + '\n')
if a[0] == 'up': (root / 'container').write_text('replacement')
if a == ['exec', 'doctor', '--strict']:
    calls = [json.loads(line) for line in (root / 'calls').read_text().splitlines()]
    count = calls.count(['ctl', 'exec', 'doctor', '--strict'])
    if os.environ['MODE'] == 'doctor-error': print('other doctor error'); sys.exit(3)
    if os.environ['MODE'] == 'doctor-timeout' or (os.environ['MODE'] == 'settle' and count <= 2):
        print('doctor --strict 無法完成 worktree 檢查：error: worktree scan: fixture'); sys.exit(3)
print('OK')
""")
            ctl.chmod(0o755)
            for mode, expected in cases:
                with self.subTest(mode=mode):
                    host = root / mode; host.mkdir()
                    (host / 'container').write_text('original')
                    current = labels.copy(); info = build_info()
                    if mode in labels: current[mode] = {'thala.daemon-protocol': '2', 'thala.monitor-wire': '2', 'thala.schema-range': '5..=5'}[mode]
                    if mode == 'force': current['thala.monitor-wire'] = '2'
                    if mode == 'missing': del current['thala.monitor-wire']
                    if mode == 'old':
                        current.update({'thala.daemon-protocol': '2', 'thala.monitor-wire': '2', 'thala.schema-range': '5..=5'})
                        info = {'build_flavor': 'prod', 'schema_contract': build_info()['schema_contract'], 'source_tree': 'ab' * 20}
                        (host / 'image-upgrade.json').write_text(json.dumps({'previous_image': 'old:image'}))
                    prior = (host / 'image-upgrade.json').read_bytes() if mode == 'old' else None
                    env = dict(os.environ, HOME=str(root), THALA_HOST_ROOT=str(host), THALA_CTL=str(ctl),
                               PATH=str(root) + ':/usr/bin:/bin', LABELS=json.dumps(current), INFO=json.dumps(info), MODE=mode,
                               THALA_CTL_DOCTOR_SETTLE_INTERVAL='0', THALA_CTL_DOCTOR_SETTLE_SECS='0' if mode == 'doctor-timeout' else '60')
                    env.pop('THALA_HOST_ENV', None)
                    args = ['bash', str(TOOL.with_name('upgrade-image.sh')), 'old:image']
                    if mode == 'force': args.append('--force')
                    result = subprocess.run(args, env=env, capture_output=True, text=True)
                    self.assertTrue((host / 'calls').exists(), (result.stdout, result.stderr))
                    calls = [json.loads(line) for line in (host / 'calls').read_text().splitlines()]
                    self.assertEqual(result.returncode, expected, (result.stdout, result.stderr, calls))
                    if mode == 'settle':
                        self.assertEqual(calls.count(['ctl', 'exec', 'doctor', '--strict']), 3)
                        self.assertIn('error: worktree scan: fixture', result.stderr)
                        self.assertTrue(any(c[:3] == ['ctl', 'exec', 'trial'] for c in calls))
                    if expected == 0:
                        self.assertTrue(any(c[:3] == ['ctl', 'exec', 'drain'] for c in calls))
                        self.assertTrue(any(c[:2] == ['docker', 'stop'] for c in calls))
                    elif mode in ('doctor-error', 'doctor-timeout'):
                        self.assertEqual(calls.count(['ctl', 'exec', 'doctor', '--strict']), 1)
                        self.assertIn('新 image doctor 檢查未通過', result.stdout)
                        self.assertIn('other doctor error' if mode == 'doctor-error' else 'error: worktree scan: fixture', result.stdout)
                    else:
                        for call in calls:
                            self.assertFalse(call[1:2] in (['stop'], ['rm'], ['rename'], ['up']) or 'drain' in call or '--backup-to' in call or '/bin/cat' in call, call)
                        self.assertEqual((host / 'container').read_text(), 'original')
                        self.assertFalse((host / 'audit/image-op-pending.json').exists())
                        if prior is None: self.assertFalse((host / 'image-upgrade.json').exists())
                        else: self.assertEqual((host / 'image-upgrade.json').read_bytes(), prior)
                        if mode in labels:
                            for value in (mode, current[mode], labels[mode]): self.assertIn(value, result.stderr)


class RollbackContractTests(unittest.TestCase):
    def test_rollback_contract_before_side_effects(self):
        labels = {'thala.daemon-protocol': '1', 'thala.monitor-wire': '3', 'thala.schema-range': '5..=6'}
        cases = [('legacy', 0), ('other', 3), ('mismatch', 3), ('partial', 3),
                 ('ok', 0), ('run-fail', 4), ('resume', 3), ('settle', 0)]
        with tempfile.TemporaryDirectory() as directory:
            root = pathlib.Path(directory)
            docker = root / 'docker'
            docker.write_text(r"""#!/usr/bin/python3
import json, os, pathlib, sys
a = sys.argv[1:]; root = pathlib.Path(os.environ['THALA_HOST_ROOT'])
with (root / 'calls').open('a') as f: f.write(json.dumps(['docker'] + a) + '\n')
if a[0] == 'image': print('m5-control-2' if 'thala.control-evidence' in ' '.join(a) else os.environ['LABELS'])
elif a[0] == 'run':
    if os.environ['MODE'] == 'run-fail': sys.exit(1)
    print(os.environ['INFO'])
elif a[0] == 'inspect':
    if len(a) == 2 and a[1].endswith('-rollback-previous'):
        sys.exit(0 if os.environ['MODE'] == 'resume' else 1)
    query = ' '.join(a)
    preserved = a[-1].endswith('-rollback-previous')
    print('fixture-run' if 'installer-run' in query else ('false' if preserved else 'true') if 'State.Running' in query else 'old:image' if 'Config.Image' in query else 'old-id' if preserved else 'new-id')
elif a[0] == 'volume': print('fixture-run')
elif a[0] in ('stop', 'rename', 'rm'): (root / 'container').write_text(a[0])
""")
            docker.chmod(0o755)
            ctl = root / 'ctl'
            ctl.write_text(r"""#!/usr/bin/python3
import json, os, pathlib, sys
root = pathlib.Path(os.environ['THALA_HOST_ROOT']); a = sys.argv[1:]
with (root / 'calls').open('a') as f: f.write(json.dumps(['ctl'] + a) + '\n')
if a[0] == 'up': (root / 'container').write_text('replacement')
if a == ['exec', 'doctor', '--strict'] and os.environ['MODE'] == 'settle':
    calls = [json.loads(line) for line in (root / 'calls').read_text().splitlines()]
    if calls.count(['ctl', 'exec', 'doctor', '--strict']) == 1:
        print('doctor --strict 無法完成 worktree 檢查：error: worktree scan: fixture'); sys.exit(3)
print('OK volume_set=fixture state=complete' if a[0] == 'volume-key' else 'OK')
""")
            ctl.chmod(0o755)
            for mode, expected in cases:
                with self.subTest(mode=mode):
                    host = root / mode; host.mkdir()
                    (host / 'container').write_text('original')
                    state = host / 'image-upgrade.json'
                    state.write_text(json.dumps({'previous_image': 'different:image' if mode == 'other' else 'old:image', 'backup': 'fixture'}))
                    prior = state.read_bytes()
                    pending = host / 'audit/image-op-pending.json'
                    if mode == 'resume':
                        pending.parent.mkdir()
                        pending.write_text(json.dumps({'version': 1, 'operation': 'rollback-image', 'target_image': 'old:image',
                                                       'old_container_id': 'old-id', 'new_container_id': 'new-id',
                                                       'capture_at_start': True, 'previous_session': 'session'}))
                        egress = host / 'audit/egress'; egress.mkdir()
                        (egress / '.chain-pending.json').write_text(json.dumps({'previous_session': 'session'}))
                    prior_pending = pending.read_bytes() if pending.exists() else None
                    current = labels.copy(); info = build_info()
                    if mode in ('legacy', 'other'):
                        current.update({'thala.daemon-protocol': '2', 'thala.monitor-wire': '2', 'thala.schema-range': '5..=5'})
                        info = {'build_flavor': 'prod', 'schema_contract': build_info()['schema_contract'], 'source_tree': 'ab' * 20}
                    if mode in ('mismatch', 'resume'): info['monitor_wire'] = 2
                    if mode == 'partial': del info['monitor_wire']
                    env = dict(os.environ, HOME=str(root), THALA_HOST_ROOT=str(host), THALA_CTL=str(ctl),
                               PATH=str(root) + ':/usr/bin:/bin', LABELS=json.dumps(current), INFO=json.dumps(info), MODE=mode, THALA_CTL_DOCTOR_SETTLE_INTERVAL='0')
                    env.pop('THALA_HOST_ENV', None)
                    result = subprocess.run(['bash', str(TOOL.with_name('rollback-image.sh')), 'old:image'], env=env, capture_output=True, text=True)
                    calls = [json.loads(line) for line in (host / 'calls').read_text().splitlines()] if (host / 'calls').exists() else []
                    self.assertEqual(result.returncode, expected, (result.stdout, result.stderr, calls))
                    if expected == 0:
                        self.assertTrue(any(c[:3] == ['ctl', 'exec', 'drain'] for c in calls))
                        self.assertTrue(any(c[:2] == ['docker', 'stop'] for c in calls))
                        self.assertTrue(any(c[:2] == ['ctl', 'up'] for c in calls))
                    else:
                        for call in calls:
                            self.assertFalse(call[1:2] in (['stop'], ['rm'], ['rename'], ['up']) or 'drain' in call or '--backup-to' in call, call)
                        self.assertEqual(state.read_bytes(), prior)
                        self.assertEqual(pending.read_bytes() if pending.exists() else None, prior_pending)
                        self.assertEqual((host / 'container').read_text(), 'original')
                    if mode == 'settle':
                        self.assertEqual(calls.count(['ctl', 'exec', 'doctor', '--strict']), 2)
                        self.assertIn('error: worktree scan: fixture', result.stderr)
                    if mode == 'legacy':
                        self.assertIn('WARN', result.stderr)
                        self.assertIn('未核對協定 label', result.stderr)
                    else: self.assertNotIn('WARN', result.stderr)
                    if mode == 'other': self.assertIn('舊 image 與備份紀錄不符', result.stdout)
                    if mode == 'mismatch':
                        for value in ('thala.monitor-wire', '2', '3'): self.assertIn(value, result.stderr)


if __name__ == '__main__':
    unittest.main()
