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
# 經由正式的輔助函式執行（common.sh 的 thala_ctl_normalize_shared_objects）。docker 替身丟掉 exec 的選項與容器名稱，
# 在本機執行其後的命令（stdin 照樣接上）；THALA_CONFIG 由測試環境提供。{stdin} 用來模擬輸入被截斷。
HELPER = r'''
source "{ctl}/common.sh"
docker() {{
  echo "docker $*" >> "{calls}"
  shift
  while [[ "$1" == -* ]]; do case "$1" in --user|-e) shift 2;; *) shift;; esac; done
  shift
  {stdin} "$@"
}}
thala_ctl_normalize_shared_objects
'''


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

    def run_script(self, config=None, stdin='', environment=None):
        body = HELPER.format(ctl=CTL, calls=self.root / 'calls', stdin=stdin)
        # 容器名稱固定為測試值：執行 gates 的環境可能已設定 THALA_CONTAINER（例如 thala-build-none）。
        environment = environment if environment is not None else dict(os.environ, THALA_CONFIG=str(config or self.config))
        environment = dict(environment, THALA_CONTAINER='fixture-runtime')
        return subprocess.run(['bash', '-c', body], capture_output=True, text=True, env=environment, timeout=60)

    def seed(self):
        files = {'pack/pack-1.pack': 0o440, 'pack/pack-1.idx': 0o440, 'pack/pack-1.rev': 0o440,
                 'info/packs': 0o640, 'info/commit-graph': 0o644, 'ab/cdef': 0o444}
        for name, bits in files.items():
            path = self.objects / name
            path.parent.mkdir(parents=True, exist_ok=True)
            path.write_bytes(b'x')
            path.chmod(bits)
        # 只有 info 需要修正，其他目錄的初始權限與呼叫端的 umask 無關。
        for name in ('', 'pack', 'info', 'ab'):
            (self.objects / name).chmod(0o750 if name == 'info' else 0o755)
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
        self.assertNotEqual(self.run_script(environment=environment).returncode, 0)

    def test_objects_path_that_is_not_a_directory_is_refused(self):
        self.objects.parent.mkdir(parents=True)
        self.objects.write_bytes(b'x')
        result = self.run_script()
        self.assertNotEqual(result.returncode, 0)
        self.assertIn('not a directory', result.stderr)

    def test_truncated_or_empty_input_is_not_a_successful_run(self):
        # 合法的 python 前綴（函式都定義了、但沒有執行）或空輸入，直接交給 python 會以 0 結束而什麼都沒做；
        # 輔助函式先核對雜湊，這些情況必須回非 0，物件檔維持原狀。
        self.seed()
        text = SCRIPT.read_text()
        cut = len(text[:text.index("if __name__ == '__main__':")].encode())
        self.assertEqual(subprocess.run([sys.executable, '-I', '-'], input=text[:cut], capture_output=True, text=True,
                                        env=dict(os.environ, THALA_CONFIG=str(self.config))).returncode, 0, '前提：前綴本身是合法的 python')
        for label, stdin in (('prefix', f'head -c {cut} |'), ('empty', ': |'), ('garbage-appended', '{ cat; echo "# x"; } |')):
            result = self.run_script(stdin=stdin)
            self.assertNotEqual(result.returncode, 0, label)
            self.assertNotIn('normalized=', result.stdout, label)
            self.assertEqual(mode(self.objects / 'info/packs'), 0o640, label)
        # 呼叫形式：以 Core 身分、帶 daemon 設定路徑、附上腳本的 SHA-256。
        call = (self.root / 'calls').read_text().splitlines()[0]
        self.assertTrue(call.startswith('docker exec -i --user thala-core -e THALA_CONFIG=/etc/thala/daemon.json fixture-runtime sh -c '), call)
        self.assertRegex(call, r' thala-normalize [0-9a-f]{64}$')
        self.assertEqual(list(Path('/tmp').glob('thala-normalize.*')), [], '暫存檔必須清除')

    def test_a_directory_that_cannot_be_listed_is_a_failure(self):
        self.seed()
        spec = importlib.util.spec_from_file_location('normalize_shared_objects_scan', SCRIPT)
        module = importlib.util.module_from_spec(spec)
        spec.loader.exec_module(module)
        real = os.scandir

        def scandir(path):
            if str(path).endswith('/pack'):
                raise PermissionError(13, 'Permission denied')
            return real(path)
        with mock.patch.object(module.os, 'scandir', scandir):
            changed, failures = module.normalize(str(self.objects))
        self.assertEqual(failures, [str(self.objects / 'pack')], '列不出內容的目錄必須回報，不能當成沒有偏差')
        self.assertEqual(mode(self.objects / 'pack/pack-1.pack'), 0o440)
        self.assertEqual(mode(self.objects / 'info/packs'), 0o444, '其餘子樹照常修正')
        self.assertEqual(changed, 3)  # info 目錄、info/packs、info/commit-graph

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
        self.assertIn('cannot read or correct 1 shared object(s)', str(raised.exception))
        self.assertIn('info/packs', str(raised.exception))


if __name__ == '__main__':
    unittest.main()
