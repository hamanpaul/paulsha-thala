"""驗證專用交接產物；所有 docker 呼叫均由暫存假程式接收。"""
import hashlib
import json
import os
import pathlib
import re
import subprocess
import tempfile
import unittest

ROOT = pathlib.Path(__file__).resolve().parents[2]
TREE = 'a' * 40
DATA = b'installer fixture\n'
DIGEST = hashlib.sha256(DATA).hexdigest()

FAKE_DOCKER = r'''#!/usr/bin/python3
import hashlib, json, os, pathlib, sys
args = sys.argv[1:]
with open(os.environ['CALLS'], 'a') as f: f.write(json.dumps(args) + '\n')
info = {'daemon_protocol':1,'monitor_wire':3,'schema_contract':{'range':{'readable_min':5,'readable_max':6,'writable_min':5,'writable_max':6,'migrates_to':None},'migration_target':6}}
if args[0] == 'build':
    target = args[args.index('--target') + 1]
    if target == 'replacement-installer':
        if os.environ['MODE'] == 'export': sys.exit(1)
        dest = pathlib.Path(next(x.split('dest=', 1)[1] for x in args if x.startswith('type=local,dest=')))
        data = b'installer fixture\n'
        (dest / 'thala-installer').write_bytes(data)
        manifest = {'format_version':1,'binary':'thala-installer','binary_sha256':hashlib.sha256(data).hexdigest(),'build_info':{'build_flavor':'replacement_install','source_tree':os.environ['TREE']}}
        mode = os.environ['MODE']
        if mode == 'sha': manifest['binary_sha256'] = '0' * 64
        if mode == 'flavor': manifest['build_info']['build_flavor'] = 'release'
        if mode == 'tree': manifest['build_info']['source_tree'] = 'wrong'
        if mode == 'missing': del manifest['binary']
        (dest / 'manifest.json').write_text(json.dumps(manifest))
    elif '--output' in args:
        dest = pathlib.Path(next(x.split('dest=', 1)[1] for x in args if x.startswith('type=local,dest=')))
        (dest / 'build-info.json').write_text(json.dumps(info))
    else: pathlib.Path(args[args.index('--iidfile') + 1]).write_text('sha256:fixture\n')
elif args[0] == 'image': print(json.dumps({'thala.daemon-protocol':'1','thala.monitor-wire':'3','thala.schema-range':'5..=6'}))
elif args[0] == 'run': print(json.dumps(info if '--build-info' in args else {'daemon_protocol':1,'monitor_wire':3,'schema_version':6}))
'''

class ReplacementArtifact(unittest.TestCase):
    def test_dockerfile_stages(self):
        text = (ROOT / 'docker/Dockerfile').read_text()
        stages = {m.group(2): m.group(1) for m in re.finditer(r'(?ms)^FROM ([^\n]+?) AS ([\w-]+)\n(.*?)(?=^FROM |\Z)', text) for _ in [0]}
        builder = text.split(' AS replacement-builder\n', 1)[1].split('\nFROM ', 1)[0]
        self.assertIn('--features replacement-install', builder)
        self.assertIn('--bin thala-installer', builder)
        self.assertNotIn('test-support', builder)
        self.assertEqual(stages['replacement-installer'], 'scratch')
        for name in ('prod', 'ci-release', 'ci-test'):
            section = text.split(' AS ' + name + '\n', 1)[1].split('\nFROM ', 1)[0]
            self.assertNotRegex(section, r'COPY\s+--from=(replacement-builder|replacement-installer-source)\b')

    def run_build(self, target='prod', mode='ok', option=True, exists=False):
        with tempfile.TemporaryDirectory() as tmp:
            root = pathlib.Path(tmp)
            bin_dir = root / 'bin'; bin_dir.mkdir()
            docker = bin_dir / 'docker'; docker.write_text(FAKE_DOCKER); docker.chmod(0o755)
            git = bin_dir / 'git'; git.write_text('#!/bin/sh\ncase "$*" in *status*) exit 0;; *HEAD^*) printf "%s\\n" "$TREE";; esac\n'); git.chmod(0o755)
            agy = root / 'agy'; agy.write_text('fixture')
            calls = root / 'calls'; out = root / 'artifact'
            if exists: out.mkdir()
            env = {'PATH':str(bin_dir) + ':/usr/bin:/bin', 'HOME':str(root), 'TMPDIR':str(root), 'THALA_AGY_FILE':str(agy) if target == 'prod' else '', 'TREE':TREE, 'CALLS':str(calls), 'MODE':mode}
            args = ['bash', str(ROOT / 'docker/build.sh'), '--target', target, '--tag', 'fixture']
            if option: args += ['--replacement-installer-out', str(out)]
            result = subprocess.run(args, env=env, capture_output=True, text=True)
            recorded = [json.loads(x) for x in calls.read_text().splitlines()] if calls.exists() else []
            present = out.exists()
            contents = sorted(x.name for x in out.iterdir()) if present else []
            permissions = out.stat().st_mode & 0o777 if present else None
            leftovers = [p.name for p in root.iterdir() if p.name.startswith('.artifact.')]
            return result, recorded, present, contents, permissions, leftovers

    def test_reject_invalid_target_and_existing_destination(self):
        for target in ('ci-release', 'ci-test'):
            result, calls, *_ = self.run_build(target=target)
            self.assertEqual(result.returncode, 2, result.stderr); self.assertEqual(calls, [])
        result, calls, *_ = self.run_build(exists=True)
        self.assertEqual(result.returncode, 2, result.stderr); self.assertEqual(calls, [])

    def test_success(self):
        result, calls, present, contents, permissions, leftovers = self.run_build()
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertTrue(present); self.assertEqual(contents, ['manifest.json', 'thala-installer'])
        self.assertEqual(permissions, 0o700); self.assertEqual(leftovers, [])
        self.assertIn(f'replacement-installer sha256={DIGEST} source_tree={TREE} dir=', result.stdout)
        tag = next(i for i, c in enumerate(calls) if c[0] == 'tag')
        replacement = next(i for i, c in enumerate(calls) if 'replacement-installer' in c)
        self.assertGreater(replacement, tag)
        prod = next(c for c in calls if '--target' in c and c[c.index('--target') + 1] == 'prod')
        self.assertIn('THALA_BUILD_SOURCE_TREE=' + TREE, calls[replacement]); self.assertIn('THALA_BUILD_SOURCE_TREE=' + TREE, prod)
        self.assertEqual(calls[replacement][calls[replacement].index('--platform') + 1], prod[prod.index('--platform') + 1])

    def test_failures_cleanup(self):
        for mode in ('sha', 'flavor', 'tree', 'missing', 'export'):
            with self.subTest(mode=mode):
                result, _, present, _, _, leftovers = self.run_build(mode=mode)
                self.assertEqual(result.returncode, 3, result.stderr); self.assertFalse(present); self.assertEqual(leftovers, [])

    def test_without_option(self):
        result, calls, *_ = self.run_build(option=False)
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertFalse(any('replacement-installer' in c for c in calls))

if __name__ == '__main__': unittest.main()
