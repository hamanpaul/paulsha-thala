"""M5 v8：thala-ctl.d/normalize-shared-objects.py（替換容器前正規化受管 repo 的共用物件權限）。"""
import importlib.util
import json
import os
from pathlib import Path
import stat
import subprocess
import sys
import tempfile
import unittest
from unittest import mock

CTL = Path(__file__).resolve().parents[1] / 'container/thala-ctl.d'
SCRIPT = CTL / 'normalize-shared-objects.py'


def mode(path):
    return stat.S_IMODE(os.lstat(path).st_mode)


class NormalizeSharedObjects(unittest.TestCase):
    def setUp(self):
        self.tmp = tempfile.TemporaryDirectory()
        self.addCleanup(self.tmp.cleanup)
        self.root = Path(self.tmp.name)
        # 自訂路徑：不是預設的 /git/repo，路徑只能來自 daemon 設定。
        self.repo = self.root / 'git/other'
        self.objects = self.repo / '.git/objects'
        self.config = self.root / 'daemon.json'
        self.config.write_text(json.dumps({'repo_dir': str(self.repo), 'repo_id': 'owner/name'}))

    def run_script(self, config=None):
        # 與正式呼叫相同：腳本經 stdin 交給 python3 -I -。
        with SCRIPT.open('rb') as source:
            return subprocess.run([sys.executable, '-I', '-'], stdin=source, capture_output=True, text=True,
                                  env=dict(os.environ, THALA_CONFIG=str(config or self.config)), timeout=60)

    def seed(self):
        files = {'pack/pack-1.pack': 0o440, 'pack/pack-1.idx': 0o440, 'pack/pack-1.rev': 0o440,
                 'info/packs': 0o640, 'info/commit-graph': 0o644, 'ab/cdef': 0o444}
        for name, bits in files.items():
            path = self.objects / name
            path.parent.mkdir(parents=True, exist_ok=True)
            path.write_bytes(b'x')
            path.chmod(bits)
        (self.objects / 'info').chmod(0o750)
        return files

    def test_restores_modes_under_the_configured_repository(self):
        files = self.seed()
        outside = self.root / 'outside'
        outside.write_bytes(b'x')
        outside.chmod(0o600)
        (self.objects / 'pack/link').symlink_to(outside)
        (self.objects / 'linked-dir').symlink_to(self.root)
        result = self.run_script()
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
        # 5 個檔案（ab/cdef 本來就是 0444）加上 info 目錄。
        self.assertEqual(result.stdout.strip(), 'normalized=6')
        for name in files:
            self.assertEqual(mode(self.objects / name), 0o444, name)
        for name in ('', 'pack', 'info', 'ab'):
            self.assertEqual(mode(self.objects / name), 0o755, name)
        self.assertEqual(mode(outside), 0o600, 'symlink 目標不得被改')
        self.assertEqual(mode(self.config), mode(self.config))
        # 再跑一次：沒有偏差時不做任何事。
        self.assertEqual(self.run_script().stdout.strip(), 'normalized=0')

    def test_repository_without_objects_is_not_an_error(self):
        result = self.run_script()
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(result.stdout.strip(), 'normalized=0 objects=absent')

    def test_refuses_without_a_usable_configuration(self):
        self.seed()
        cases = {'missing-file': None, 'not-json': 'not json', 'no-repo-dir': json.dumps({'repo_id': 'x'}),
                 'relative': json.dumps({'repo_dir': 'git/repo'}), 'not-object': json.dumps(['x'])}
        for label, body in cases.items():
            config = self.root / f'{label}.json'
            if body is not None:
                config.write_text(body)
            result = self.run_script(config)
            self.assertNotEqual(result.returncode, 0, label)
            self.assertEqual(result.stdout, '', label)
            self.assertEqual(mode(self.objects / 'info/packs'), 0o640, f'{label}: 不得猜測路徑去修改')
        environment = {key: value for key, value in os.environ.items() if key != 'THALA_CONFIG'}
        with SCRIPT.open('rb') as source:
            result = subprocess.run([sys.executable, '-I', '-'], stdin=source, capture_output=True, text=True,
                                    env=environment, timeout=60)
        self.assertNotEqual(result.returncode, 0)

    def test_objects_path_that_is_not_a_directory_is_refused(self):
        self.objects.parent.mkdir(parents=True)
        self.objects.write_bytes(b'x')
        result = self.run_script()
        self.assertNotEqual(result.returncode, 0)
        self.assertIn('not a directory', result.stderr)

    def test_reports_objects_it_cannot_correct(self):
        self.seed()
        spec = importlib.util.spec_from_file_location('normalize_shared_objects', SCRIPT)
        module = importlib.util.module_from_spec(spec)
        spec.loader.exec_module(module)
        real = os.chmod

        def chmod(path, bits, **kwargs):
            if str(path).endswith('info/packs'):
                raise PermissionError(1, 'Operation not permitted')
            return real(path, bits, **kwargs)
        with mock.patch.object(module.os, 'chmod', chmod):
            changed, failures = module.normalize(str(self.objects))
            self.assertEqual(failures, [str(self.objects / 'info/packs')])
            self.assertEqual(changed, 5)  # 其餘照常修正，不因一個失敗而中斷
            with mock.patch.dict(os.environ, {'THALA_CONFIG': str(self.config)}):
                (self.objects / 'pack/pack-1.pack').chmod(0o440)
                with self.assertRaises(SystemExit) as raised:
                    module.main()
        self.assertIn('cannot correct 1 shared object(s)', str(raised.exception))
        self.assertIn('info/packs', str(raised.exception))


if __name__ == '__main__':
    unittest.main()
