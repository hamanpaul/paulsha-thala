import json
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


if __name__ == '__main__':
    unittest.main()
