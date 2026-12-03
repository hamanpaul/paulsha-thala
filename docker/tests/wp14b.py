#!/usr/bin/env python3
"""M4 §12.3 prod rerun. Only the host invokes Docker. No prompt or credentials.

The input images must already have been built from this clean HEAD. Test
executables are added in a FROM-prod derivative, never substituted for shipping
executables. EVIDENCE is emitted even on failure, after owned-resource cleanup.
"""
import base64
import collections
import hashlib
import json
import os
from pathlib import Path
import re
import shutil
import signal
import stat
import sys
import tempfile
import uuid

import wp14

REQUIRED = ('F-INIT4', 'F-INIT5', 'F-IMG1', 'F-IMG2', 'F-IMG3', 'F-IMG4',
            'F-IMG5', 'F-IMG8', 'F-IMG9', 'F-C8A1', 'F-C8B1', 'F-C8B3',
            'F-C8C1', 'F-C8C2', 'F-VOL1', 'F-VOL3', 'F-REL1',
            'F-CT1', 'F-CT2', 'F-CT3', 'F-CT5', 'F-CT7',
            'F-ISO4', 'F-ISO12', 'F-ISO14', 'F-SNAP6')
ROOT_TESTS = {
    'F-ISO4': 'm4_wp8::s11_6_job_cannot_write_shared_objects_and_commits_land_in_attempt_dir',
    'F-ISO12': 'm4_wp8::s11_6_reused_uid_cannot_alter_prior_attempt_objects',
}
CONFIG = wp14.CONFIG
CORE = wp14.CORE
FIXTURE = wp14.FIXTURE
BUILD_INFO_EXECUTABLES = frozenset((
    'thala', 'thala-core', 'thala-daemon', 'thala-init', 'thala-installer'))
REQUIRED_HELPER_EXECUTABLES = frozenset((
    'thala-isolation-probe', 'thala-judgment-proxy'))


def check_image(record, flavor, source_tree):
    labels = record['Config'].get('Labels') or {}
    assert labels.get('thala.flavor') == flavor, ('image flavor mismatch', flavor, labels)
    assert labels.get('org.opencontainers.image.revision') == source_tree, (
        'image source tree mismatch', source_tree, labels)
    assert record['Id'], 'missing image id'
    if flavor == 'prod':
        assert 'thala.harness-absent' in labels, ('missing thala.harness-absent label', labels)
        absent = labels.get('thala.harness-absent', '')
        absent_set = set(absent.split(',')) if absent else set()
        assert absent_set <= {'agy', 'pi'}, ('unauthorized absent harness', absent_set)


def check_sha256(prod, release):
    assert prod and prod.keys() == release.keys(), ('shipping binary inventory mismatch', prod, release)
    assert all(re.fullmatch('[0-9a-f]{64}', value) for value in prod.values()), prod
    assert prod == release, ('shipping binary sha256 mismatch', prod, release)


def check_results(rows):
    assert collections.Counter(row['fixture'] for row in rows) == collections.Counter(REQUIRED), (
        'missing, duplicate or unexpected prod fixture', rows)
    assert all(row['result'] == 'PASS' and row['flavor'] == 'prod' and row['image_id']
               for row in rows), ('required prod fixture did not pass on prod', rows)


def check_x3_probe(rows):
    """M4 §1.3 X3 evidence: the docker API probe ran, and its gate never opened.

    Probe success is shown by a non-null last_ok_unix in at least one case (a short
    case may end before the first completed probe); the gate must be absent from
    every case, closed rows included. Fail closed on missing or unreadable rows.
    """
    assert rows, 'X3 docker_api_probe evidence is missing: no case recorded refresh_freshness'
    unreadable = [row.get('case') for row in rows if row.get('error')]
    assert not unreadable, ('X3 docker_api_probe evidence unreadable in case', unreadable)
    opened = {row['case']: row['docker_api_reachable_gate_rows'] for row in rows
              if row.get('docker_api_reachable_gate_rows') != 0}
    assert not opened, ('X3 incomplete: DockerApiReachable gate rows during evidence', opened)
    assert any(row.get('last_ok_unix') is not None for row in rows), (
        'X3 docker_api_probe never succeeded: no case has last_ok_unix', [row['case'] for row in rows])


def check_cancel_collection(results, requests):
    # JobOutcome has Completed and Failed; cancellation is a durable request,
    # not a third result variant (M1/M3 job_cancel_requests contract). A rejected
    # claim's result is history-only, including a terminal collected as Completed.
    assert len(results) == 1 and results[0]['outcome'] in ('completed', 'failed'), results
    assert results[0].get('acceptance') == 'history_only', results
    assert requests == [('claim_rejected',)], requests


def check_versions(manifest, actual, lock, absent=(), locked_versions=None,
                   flavor="ci", agy_record=None, agy_actual=None):
    absent_set = set(absent) if isinstance(absent, (list, tuple, set)) else (set(absent.split(',')) if absent else set())
    assert absent_set <= {'agy', 'pi'}, ('only agy and pi may be absent', absent_set)
    expected_present = {'codex', 'claude', 'agy', 'pi', 'copilot'} - absent_set
    assert set(manifest) == expected_present, (
        'harness-versions manifest mismatch with absent label', set(manifest), expected_present, absent_set)
    assert set(actual) == expected_present, (
        'actual binaries mismatch with absent label', set(actual), expected_present, absent_set)
    assert manifest == actual and all(manifest.values()), ('harness version drift', manifest, actual)
    if flavor == 'prod':
        assert not absent_set, ('production requires every harness', absent_set)
        assert agy_record and re.fullmatch(r'[0-9a-f]{64}', agy_record), 'invalid agy digest'
        assert agy_record == agy_actual, 'agy sha256 drift'
        return
    assert flavor == 'ci', ('unknown flavor', flavor)
    packages = lock['packages']
    dependencies = packages['']['dependencies']
    for name, package in (('codex', '@openai/codex'), ('claude', '@anthropic-ai/claude-code')):
        version = packages['node_modules/' + package]['version']
        assert dependencies[package] == version, ('package-lock root drift', package)
        found = re.findall(r'(?<![\w.])\d+\.\d+\.\d+(?:-[\w.-]+)?(?![\w.])', actual[name])
        assert found == [version], ('locked harness version mismatch', name, version, actual[name])
        native = packages['node_modules/' + package + '-linux-x64']['version']
        assert native == version + ('-linux-x64' if name == 'codex' else ''), (
            'native package version drift', name, native, version)
    copilot_version = (locked_versions or {}).get('COPILOT_VERSION')
    assert copilot_version and re.search(
        r'(?<![\w.])' + re.escape(copilot_version) + r'(?![\w])(?!\.\d)', actual['copilot']), (
        'locked copilot version mismatch', copilot_version, actual['copilot'])


def supports_build_info(path):
    return Path(path).name in BUILD_INFO_EXECUTABLES


def inventory_elf(paths):
    hashes, builds = {}, {}
    for path in sorted(paths):
        if path.is_file() and os.access(path, os.X_OK):
            raw = path.read_bytes()
            if raw.startswith(b'\x7fELF'):
                hashes[str(path)] = hashlib.sha256(raw).hexdigest()
                if supports_build_info(path):
                    builds[str(path)] = json.loads(wp14.run([path, '--build-info']).stdout)
    return hashes, builds


def check_helper_executables(directory):
    for name in REQUIRED_HELPER_EXECUTABLES:
        path = Path(directory) / name
        assert path.is_file() and stat.S_IMODE(path.stat().st_mode) == 0o555, (name, path)


def inventory():
    """All shipping ELF executables under /opt/thala, including builtin copies."""
    check_helper_executables('/opt/thala/bin')
    hashes, builds = inventory_elf(Path('/opt/thala').rglob('*'))
    required = {'/opt/thala/bin/' + name for name in (
        'thala', 'thala-core', 'thala-daemon', 'thala-init', 'thala-installer',
        *REQUIRED_HELPER_EXECUTABLES)}
    assert required <= hashes.keys(), ('missing shipping executables', required - hashes.keys())
    print(json.dumps({'sha256': hashes, 'build_info': builds}))


class Driver(wp14.Driver):
    def __init__(self, prod, release, root):
        assert shutil.which('docker'), 'Docker is required for WP14b acceptance'
        super().__init__(prod, release, root)
        self.evidence = {'prod': {}, 'ci_release': {}, 'fixtures': [], 'errors': [],
                         'x3_docker_api_probe': []}
        self.x3_wait_pending = True

    def verify_inputs(self):
        status = wp14.run(['git', '-C', self.root, 'status', '--porcelain',
                          '--untracked-files=normal'], env=self.env).stdout
        assert not status, 'WP14b requires a clean worktree; harvest/commit before building and rerunning'
        self.source_tree = wp14.run(['git', '-C', self.root, 'rev-parse', 'HEAD^{tree}'],
                                    env=self.env).stdout.strip()
        assert re.fullmatch('[0-9a-f]{40}|[0-9a-f]{64}', self.source_tree), self.source_tree
        self.evidence['source_tree'] = self.source_tree
        for key, tag, flavor in (('prod', self.release_tag, 'prod'),
                                  ('ci_release', self.test_tag, 'ci-release')):
            record = json.loads(self.dock('image', 'inspect', tag).stdout)[0]
            labels = record['Config'].get('Labels') or {}
            self.evidence[key] = {'image_id': record['Id'], 'labels': labels, 'sha256': {}}
            print('IMAGE ' + json.dumps(self.evidence[key], sort_keys=True), flush=True)
            check_image(record, flavor, self.source_tree)
            result = self.once(record['Id'], 'python3', '/wp14b/wp14b.py', 'inventory',
                               mounts=self.source_mounts())
            data = json.loads(result.stdout)
            self.evidence[key].update(data)
            for path, info in data['build_info'].items():
                assert info.get('source_tree') == self.source_tree, (path, info)
                assert info.get('build_flavor') == 'release', (path, info)
            if key == 'prod':
                self.release, self.labels = record['Id'], labels
                self.prod_entrypoint = record['Config']['Entrypoint']
                self.harness_absent = labels.get('thala.harness-absent', '')
            else:
                self.test = record['Id']
        check_sha256(self.evidence['prod']['sha256'], self.evidence['ci_release']['sha256'])
        print('PASS input identity and every shipping sha256', flush=True)

    def source_mounts(self):
        return ['--mount', f'type=bind,src={self.root / "docker/tests"},dst=/wp14b,readonly',
                '--mount', f'type=bind,src={self.root / "docker/harness"},dst=/wp14b-input,readonly']

    def once(self, image, *args, mounts=(), user='0', env=(), timeout=120, check=True):
        name = self.prefix + '-once-' + uuid.uuid4().hex[:8]
        self.containers.append(name)
        extra_env = ['--env', 'PYTHONDONTWRITEBYTECODE=1', *env]
        if hasattr(self, 'harness_absent') and self.harness_absent:
            extra_env.extend(['--env', 'THALA_HARNESS_ABSENT=' + self.harness_absent])
        return self.dock('run', '--rm', '--name', name, '--network', 'none', '--read-only',
                         '--user', user, '--cap-drop=ALL', '--cap-add=DAC_OVERRIDE',
                         '--cap-add=SETUID', '--cap-add=SETGID', '--cap-add=CHOWN',
                         '--cap-add=FOWNER', '--cap-add=KILL', '--security-opt=no-new-privileges',
                         '--tmpfs', '/tmp:rw,exec,nosuid,nodev,mode=1777',
                         *extra_env,
                         *mounts, '--entrypoint', args[0], image, *args[1:], timeout=timeout, check=check)

    def build_images(self):
        context = self.work / 'source'
        context.mkdir()
        # Exactly the reviewed tracked snapshot, with no host config or credentials.
        archive = self.work / 'source.tar'
        wp14.run(['git', '-C', self.root, 'archive', '--format=tar', '-o', archive, self.source_tree], env=self.env)
        wp14.run(['tar', '-xf', archive, '-C', context], env=self.env)
        base = self.prefix + '-prod-base'
        self.images.append(base)
        self.dock('tag', self.release, base)
        dockerfile = self.work / 'suite.Dockerfile'
        dockerfile.write_text(f'''FROM {base} AS build
USER root
WORKDIR /wp14/source
COPY . .
ENV PYTHONDONTWRITEBYTECODE=1 CARGO_HOME=/tmp/cargo CARGO_TARGET_DIR=/wp14/target CARGO_INCREMENTAL=0 CARGO_PROFILE_DEV_DEBUG=0 THALA_BUILD_SOURCE_TREE={self.source_tree}
RUN mkdir -p /tmp/cargo && cp -a /opt/rust/cargo/registry /tmp/cargo/registry && chmod -R u+w /tmp/cargo && cargo test --locked -p thala-daemon --features test-support --test uid --test wp14b --test wp14b_c8c1 --no-run --message-format=json > /wp14/artifacts.jsonl
RUN python3 docker/tests/wp14b.py stage-artifacts
FROM {base}
ENV PYTHONDONTWRITEBYTECODE=1
ARG THALA_HARNESS_ABSENT="{self.harness_absent}"
LABEL thala.flavor="prod"
LABEL thala.harness-absent="{self.harness_absent}"
COPY --from=build /wp14 /wp14
RUN python3 /wp14/source/docker/tests/wp14.py use-shipped-binaries && python3 /wp14/source/docker/tests/wp14.py own-test-artifacts
''')
        self.suite = self.prefix + '-prod-suite'
        self.images.append(self.suite)
        result = self.dock('build', '--network', 'default', '-t', self.suite,
                           '-f', dockerfile, context, timeout=1800)
        print(result.stdout + result.stderr, flush=True)
        self.suite, labels = self.inspect_image(self.suite, 'prod')
        data = json.loads(self.once(self.suite, 'python3', '/wp14/source/docker/tests/wp14b.py',
                                   'inventory').stdout)
        check_sha256(self.evidence['prod']['sha256'], data['sha256'])
        self.evidence['derived'] = {'image_id': self.suite, 'labels': labels, **data}
        print('PASS FROM prod derivative preserves every shipping sha256', flush=True)

    def build_candidate(self):
        context = self.work / 'candidate-source'
        context.mkdir()
        wp14.run(['tar', '-xf', self.work / 'source.tar', '-C', context], env=self.env)
        git_env = dict(self.env, GIT_CONFIG_NOSYSTEM='1', GIT_CONFIG_GLOBAL='/dev/null',
                       GIT_AUTHOR_NAME='Thala fixture', GIT_AUTHOR_EMAIL='fixture@example.invalid',
                       GIT_COMMITTER_NAME='Thala fixture', GIT_COMMITTER_EMAIL='fixture@example.invalid')
        wp14.run(['git', 'init', '-q', context], env=git_env)
        wp14.run(['git', '-C', context, 'add', '-f', '.'], env=git_env)
        assert wp14.run(['git', '-C', context, 'write-tree'], env=git_env).stdout.strip() == self.source_tree
        wp14.run(['git', '-C', context, 'commit', '-qm', 'Reviewed WP14b source'], env=git_env)
        path = context / 'crates/thala-daemon/src/bin/thala-core.rs'
        with path.open('a') as stream:
            stream.write('\n// WP14b F-REL1 compatible second release.\n')
        wp14.run(['git', '-C', context, 'add', 'crates/thala-daemon/src/bin/thala-core.rs'], env=git_env)
        wp14.run(['git', '-C', context, 'commit', '-qm', 'F-REL1 comment only'], env=git_env)
        self.candidate_tree = wp14.run(['git', '-C', context, 'rev-parse', 'HEAD^{tree}'], env=git_env).stdout.strip()
        assert self.candidate_tree != self.source_tree
        shutil.rmtree(context / '.git')
        dockerfile = self.work / 'candidate.Dockerfile'
        dockerfile.write_text(f'''FROM {self.prefix}-prod-base AS build
WORKDIR /source
COPY . .
ENV PYTHONDONTWRITEBYTECODE=1 CARGO_HOME=/tmp/cargo CARGO_TARGET_DIR=/tmp/target THALA_BUILD_SOURCE_TREE={self.candidate_tree}
RUN mkdir -p /tmp/cargo && cp -a /opt/rust/cargo/registry /tmp/cargo/registry && chmod -R u+w /tmp/cargo && cargo build --offline --release --locked -p thala-daemon --bin thala-core
FROM {self.prefix}-prod-base
COPY --from=build /tmp/target/release/thala-core /wp14b-candidate/thala-core
''')
        tag = self.prefix + '-candidate'
        self.images.append(tag)
        result = self.dock('build', '--network', 'none', '-t', tag, '-f', dockerfile, context, timeout=1800)
        print(result.stdout + result.stderr, flush=True)
        candidate_id = json.loads(self.dock('image', 'inspect', tag).stdout)[0]['Id']
        shipping = json.loads(self.once(candidate_id, 'python3', '/wp14b/wp14b.py', 'inventory',
                                        mounts=self.source_mounts()).stdout)
        check_sha256(self.evidence['prod']['sha256'], shipping['sha256'])
        raw = base64.b64decode(self.once(candidate_id, 'base64', '-w0', '/wp14b-candidate/thala-core').stdout,
                               validate=True)
        self.candidate_path = self.work / 'thala-core'
        self.candidate_path.write_bytes(raw)
        self.candidate_path.chmod(0o555)
        self.candidate_sha = hashlib.sha256(raw).hexdigest()
        self.candidate_manifest = json.loads(self.once(candidate_id, '/wp14b-candidate/thala-core',
                                                        '--release-manifest').stdout)
        info = json.loads(self.once(candidate_id, '/wp14b-candidate/thala-core', '--build-info').stdout)
        assert info['source_tree'] == self.candidate_tree and info['build_flavor'] == 'release', info
        assert self.candidate_manifest['binary_sha256'] == self.candidate_sha
        expected = hashlib.sha256(json.dumps(['git-tree', self.candidate_tree], separators=(',', ':')).encode()).hexdigest()
        assert self.candidate_manifest['source_tree'] == expected, self.candidate_manifest
        assert self.candidate_sha != self.evidence['prod']['sha256']['/opt/thala/bin/thala-core']
        self.evidence['second_release'] = {'image_id': candidate_id, 'source_tree': self.candidate_tree,
                                           'sha256': self.candidate_sha}

    def case(self, fixture, function, image=None):
        image = image or self.release
        row = {'fixture': fixture, 'result': 'FAIL', 'image_id': image, 'flavor': 'prod'}
        try:
            function()
            row['result'] = 'PASS'
        except Exception as error:
            row['reason'] = type(error).__name__ + ': ' + str(error)
        self.evidence['fixtures'].append(row)
        print(row['result'] + ' ' + fixture + ' ' + json.dumps(row, sort_keys=True), flush=True)

    def root_test(self, name):
        output = self.once(self.suite, 'python3', '/wp14/source/docker/tests/wp14b.py',
                           'root-test', name, timeout=300)
        print(output.stdout + output.stderr, flush=True)


def stage_artifacts():
    targets = ('uid', 'wp14b', 'wp14b_c8c1')
    paths = {}
    Path('/wp14/tests').mkdir()
    for line in Path('/wp14/artifacts.jsonl').read_text().splitlines():
        record = json.loads(line)
        if record.get('reason') == 'compiler-artifact' and record.get('executable'):
            name = record['target']['name']
            if name in targets and record['profile']['test']:
                path = Path('/wp14/tests') / name
                shutil.copy2(record['executable'], path)
                paths[name] = str(path)
    assert set(paths) == set(targets), paths
    wp14.write_json('/wp14/artifacts.json', paths)
    keep = Path('/wp14/keep')
    keep.mkdir()
    for name in ('thala', 'thala-core', 'thala-daemon', 'thala-installer', 'thala-fake-harness'):
        shutil.copy2(Path('/wp14/target/debug') / name, keep / name)
    shutil.rmtree('/wp14/target')
    Path('/wp14/target/debug').mkdir(parents=True)
    for path in keep.iterdir():
        shutil.move(path, Path('/wp14/target/debug') / path.name)
    keep.rmdir()


def root_test(name):
    assert name in ROOT_TESTS.values(), name
    executable = '/wp14/tests/uid'
    assert wp14.test_names(executable, name, '--exact', '--ignored') == [name]
    with tempfile.TemporaryDirectory(prefix='thala-wp14-root-') as directory:
        env = dict(os.environ, HOME=directory, GIT_CONFIG_NOSYSTEM='1', GIT_CONFIG_GLOBAL='/dev/null')
        result = wp14.run([executable, name, '--exact', '--ignored', '--test-threads=1'],
                          env=env, cwd=directory, check=False, timeout=240)
    print(result.stdout + result.stderr)
    assert result.returncode == 0, result.stderr
    wp14.check_libtest([name], result.stdout)


def execute_fixture(driver, fixture):
    from wp14b_cases import execute_fixture as execute
    execute(driver, fixture)


def ctl_docker():
    """Name and record real preflight containers; never fabricate probe output."""
    args = sys.argv[2:]
    assert args and args[0] == 'run', args
    assert not any(arg in ('--privileged', '--pid=host', '--network=host') for arg in args)
    args[1:1] = ['--name', os.environ['WP14B_PREFIX'] + '-ctl-' + uuid.uuid4().hex[:8]]
    with open(os.environ['WP14B_TRACE'], 'a') as stream:
        stream.write(json.dumps(args) + '\n')
    os.execv(os.environ['WP14B_DOCKER'], [os.environ['WP14B_DOCKER'], *args])


def host(prod, release):
    driver = None
    evidence = {'prod': {}, 'ci_release': {}, 'fixtures': [], 'errors': [],
                'x3_docker_api_probe': []}
    # Success is earned only after every required body and owned-resource cleanup.
    failed = True
    fixtures_complete = cleanup_complete = False
    def interrupted(signum, frame):
        raise KeyboardInterrupt('WP14b interrupted by signal ' + str(signum))
    previous = signal.signal(signal.SIGTERM, interrupted)
    try:
        driver = Driver(prod, release, Path(__file__).resolve().parents[2])
        evidence = driver.evidence
        driver.verify_inputs()
        driver.build_images()
        for fixture in REQUIRED:
            if fixture in ROOT_TESTS:
                driver.case(fixture, lambda f=fixture: driver.root_test(ROOT_TESTS[f]), driver.suite)
            else:
                driver.case(fixture, lambda f=fixture: execute_fixture(driver, f),
                            driver.suite if fixture == 'F-C8B3' else driver.release)
        check_results(driver.evidence['fixtures'])
        check_x3_probe(driver.evidence.get('x3_docker_api_probe', []))
        fixtures_complete = True
    except (Exception, KeyboardInterrupt) as error:
        evidence['errors'].append(type(error).__name__ + ': ' + str(error))
        print('FAIL F-X0a ' + str(error), flush=True)
    finally:
        try:
            if driver is not None:
                driver.close()
            cleanup_complete = True
        except (Exception, KeyboardInterrupt) as error:
            failed = True
            evidence['errors'].append('cleanup: ' + str(error))
            print('FAIL cleanup: ' + str(error), flush=True)
        signal.signal(signal.SIGTERM, previous)
        observed = {row['fixture'] for row in evidence['fixtures']}
        for fixture in REQUIRED:
            if fixture not in observed:
                evidence['fixtures'].append({'fixture': fixture, 'result': 'FAIL',
                    'image_id': evidence['prod'].get('image_id'),
                    'flavor': evidence['prod'].get('labels', {}).get('thala.flavor'),
                    'reason': 'not run: prerequisites failed'})
        try:
            check_results(evidence['fixtures'])
        except Exception as error:
            failed = True
            evidence['errors'].append(type(error).__name__ + ': ' + str(error))
        failed = not (fixtures_complete and cleanup_complete) or bool(evidence['errors'])
        evidence['result'] = 'FAIL' if failed else 'PASS'
        if not failed:
            print('PASS F-X0a x0_prod_image_rerun_evidence image_id='
                  + evidence['prod']['image_id'] + ' flavor=prod', flush=True)
        print('EVIDENCE ' + json.dumps(evidence, sort_keys=True), flush=True)
    return int(failed)


if __name__ == '__main__':
    action = sys.argv[1]
    if action == 'host':
        raise SystemExit(host(*sys.argv[2:]))
    elif action == 'inventory':
        inventory()
    elif action == 'stage-artifacts':
        stage_artifacts()
    elif action == 'root-test':
        root_test(sys.argv[2])
    elif action == 'ctl-docker':
        ctl_docker()
