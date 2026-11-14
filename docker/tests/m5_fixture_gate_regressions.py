#!/usr/bin/env python3
"""R35: execute fixture gate seeding against real pre/post-G18 source trees."""
import contextlib
import importlib.util
import io
import json
import os
from pathlib import Path
import shutil
import subprocess
import sys
import tempfile
import unittest
from unittest.mock import patch

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE))
import m5_fault_gate as fault


def load_injection():
    spec = importlib.util.spec_from_file_location('g18_injection', HERE / 'fixtures/m5-fault-gate/injection.py')
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


class FixtureGateSeedTests(unittest.TestCase):
    def setUp(self):
        temporary = tempfile.TemporaryDirectory()
        self.addCleanup(temporary.cleanup)
        self.root = Path(temporary.name)
        self.env = dict(PATH=os.defpath, HOME=str(self.root), GIT_CONFIG_NOSYSTEM='1',
                        GIT_CONFIG_GLOBAL=os.devnull, GIT_AUTHOR_NAME='Fixture',
                        GIT_AUTHOR_EMAIL='fixture@example.invalid', GIT_COMMITTER_NAME='Fixture',
                        GIT_COMMITTER_EMAIL='fixture@example.invalid')

    def git(self, repo, *args, stdin=None):
        return subprocess.run(['git', '-C', str(repo), *args], env=self.env,
                              input=stdin, capture_output=True, check=True).stdout.decode().strip()

    def seed(self, ref):
        repo = self.root / ref
        repo.mkdir()
        self.git(repo, 'init', '-q', '-b', 'main')
        self.git(repo, 'config', 'user.name', 'Fixture')
        self.git(repo, 'config', 'user.email', 'fixture@example.invalid')
        tree = self.git(HERE.parents[1], 'rev-parse', ref + '^{tree}')
        pack = fault._source_pack(tree, self.root)
        self.git(repo, 'index-pack', '--stdin', stdin=pack)
        base = self.git(repo, 'commit-tree', tree, '-m', 'RC fixture base')
        self.git(repo, 'reset', '-q', '--hard', base)
        for branch in ('m5-trial', 'm5-inject'):
            self.git(repo, 'branch', branch)
        original = self.gates(repo)
        self.assertEqual(original, {'unit.json', 'integration.json'} if ref == '3894eb3' else set())
        # A future RC gate must not silently join the fixture either.
        gates = repo / '.thala/gates'
        gates.mkdir(parents=True, exist_ok=True)
        (gates / 'future.json').write_text('{"id":"future","ship_required":true}\n')
        (gates / 'README').write_text('Non-JSON material is preserved.\n')
        self.git(repo, 'add', '.thala')
        self.git(repo, 'commit', '-qm', 'additional inherited gate')
        base = self.git(repo, 'rev-parse', 'HEAD')
        for branch in ('m5-trial', 'm5-inject'):
            self.git(repo, 'update-ref', 'refs/heads/' + branch, base)
        return repo, base

    def gates(self, repo, ref='HEAD'):
        return {Path(name).name for name in self.git(repo, 'ls-tree', '-r', '--name-only', ref,
                                                     '--', '.thala/gates').splitlines()
                if name.endswith('.json')}

    def assert_material(self, repo, ref, names):
        self.assertEqual(self.gates(repo, ref), {name + '.json' for name in names})
        for name in names:
            actual = json.loads(self.git(repo, 'show', ref + ':.thala/gates/' + name + '.json'))
            self.assertEqual(actual['id'], name)
        self.assertEqual(self.git(repo, 'show', ref + ':.thala/gates/README'),
                         'Non-JSON material is preserved.')

    @contextlib.contextmanager
    def injection_environment(self, injection, repo):
        inputs = self.root / ('inputs-' + repo.name)
        inputs.mkdir()
        skills, creds = inputs / 'skills', inputs / 'creds'
        skills.mkdir()
        creds.mkdir()
        paths = {'/git/repo': repo, '/skills': skills, '/run/thala-cred-src': creds}
        def fixture_path(value):
            candidate = Path(value)
            if candidate.is_relative_to('/git/repo'):
                return repo / candidate.relative_to('/git/repo')
            return paths.get(str(value), candidate)
        with patch.multiple(injection, ROOT=inputs / 'm5-inj', REPO=repo, CORE_ARGS={},
                            Path=fixture_path, create=True), \
                patch.object(os, 'chown'), patch.object(os, 'lchown'):
            yield

    def test_injection_has_only_declared_unit_gate_for_both_rc_trees(self):
        for ref in ('3894eb3', '406c6ad'):
            with self.subTest(ref=ref):
                repo, base = self.seed(ref)
                injection = load_injection()
                with self.injection_environment(injection, repo):
                    injection.prepare({})
                    result = injection.seed_gate({})
                self.assert_material(repo, result['gate_commit'], ['unit'])
                self.assertFalse(json.loads(self.git(repo, 'show', 'HEAD:.thala/gates/unit.json'))['ship_required'])
                self.assertEqual(self.git(repo, 'rev-parse', 'm5-trial'), base)
                self.assertEqual(self.git(repo, 'rev-parse', 'm5-inject'), result['gate_commit'])
                self.assertEqual(self.git(repo, 'status', '--porcelain'), '')

    def test_target_seed_keeps_its_own_integration_and_frozen_refs(self):
        for ref in ('3894eb3', '406c6ad'):
            with self.subTest(ref=ref):
                repo, base = self.seed(ref)
                injection = load_injection()
                namespace = {'__name__': 'g18_target'}
                exec(compile(fault.TARGET_SUPPORT, 'g18-target', 'exec'), namespace)
                namespace.update(REPO=repo, CORE_ARGS={})
                namespace['material'] = lambda value: {
                    'GIT_SHIM': 'while True:', 'prepare': lambda value: injection.prepare({})}
                with self.injection_environment(injection, repo):
                    namespace['prepare']({})
                    result = namespace['seed']({})
                self.assert_material(repo, result['commit'], ['unit', 'integration'])
                integration = json.loads(self.git(repo, 'show', result['commit'] + ':.thala/gates/integration.json'))
                self.assertTrue(integration['ship_required'])
                self.assertEqual(integration['implementation_paths'], ['m5_gate.py'])
                for branch in ('m5-trial', 'm5-inject'):
                    self.assertEqual(self.git(repo, 'rev-parse', branch), base)

    def test_gc_material_has_only_declared_unit_gate_for_both_rc_trees(self):
        for ref in ('3894eb3', '406c6ad'):
            with self.subTest(ref=ref):
                repo, _ = self.seed(ref)
                gate = json.loads((HERE / 'fixtures/wp9-gate-unit.json').read_text())
                payload = json.dumps(dict(claim='g18-gc', plan={}, gate=gate))
                directory = self.root / ('gc-' + ref)
                with patch.multiple(fault, REPO=repo, CLI_USER=None, CLI_HOME=str(self.root),
                                    GC_DIR=directory, GC_SKILLS=self.root / ('skills-' + ref),
                                    GC_CREDENTIALS=self.root / ('creds-' + ref)), \
                        patch.object(fault, '_own_uid'), patch.object(sys, 'stdin', io.StringIO(payload)), \
                        contextlib.redirect_stdout(io.StringIO()) as output:
                    self.assertEqual(fault.gc_material('F-GC2'), 0, output.getvalue())
                for branch in ('main', 'm5-trial', 'm5-inject'):
                    self.assert_material(repo, branch, ['unit'])
                self.assertEqual(json.loads(self.git(repo, 'show', 'HEAD:.thala/gates/unit.json')), gate)
                self.assertEqual(self.git(repo, 'status', '--porcelain'), '')

    def test_t0_rehearsal_replaces_all_inherited_gates_for_both_rc_trees(self):
        for ref in ('3894eb3', '406c6ad'):
            with self.subTest(ref=ref):
                repo, base = self.seed(ref)
                fixtures = repo / 'docker/tests/fixtures/m5-t0'
                shutil.copytree(HERE / 'fixtures/m5-t0', fixtures, dirs_exist_ok=True)
                script = HERE / 'm5_t0_rehearsal_base.sh'
                subprocess.run(['bash', str(script), base, 'wt/m5-core/m5-t0-rehearsal-g18fix',
                                'thala-ci-test:t0-rehearsal-g18fix'], cwd=repo, env=self.env,
                               check=True, capture_output=True)
                tip = 'wt/m5-core/m5-t0-rehearsal-g18fix'
                self.assert_material(repo, tip, ['unit', 'integration'])
                for name in ('unit', 'integration'):
                    actual = json.loads(self.git(repo, 'show', tip + ':.thala/gates/' + name + '.json'))
                    self.assertEqual(actual, json.loads((HERE / 'fixtures/m5-t0/gates' / (name + '.json')).read_text()))
                self.assertEqual(self.git(repo, 'rev-parse', 'HEAD'), base)


if __name__ == '__main__':
    unittest.main()
