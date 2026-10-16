#!/usr/bin/env python3
"""Host-only checks of acceptance-driver behavior; no Docker or root required."""
import contextlib
import hashlib
import io
import json
import os
from pathlib import Path
import subprocess
import tempfile
import unittest
from unittest.mock import patch

SCRIPT = Path(__file__).with_name('wp4a1-deferred.sh').read_text()


class DriverTests(unittest.TestCase):
    def test_f_vol3_image_metadata_matches_core(self):
        dockerfile = Path(__file__).resolve().parents[1] / 'Dockerfile'
        generator = dockerfile.read_text().split("cat > /usr/local/libexec/thala-builtin-release.py <<'PY'\n", 1)[1].split('\nPY', 1)[0]
        for flavor in ('release', 'test_support'):
            with self.subTest(flavor=flavor), tempfile.TemporaryDirectory() as directory:
                root = Path(directory)
                (root / 'bin').mkdir()
                binary = root / 'bin/thala-core'
                binary.write_text('#!/bin/sh\nprintf \'%s\\n\' \'{"build_flavor":"' + flavor + '","source_tree":"unknown"}\'\n')
                binary.chmod(0o555)
                (root / 'harness-versions.json').write_text('{}')
                with patch('sys.argv', ['generator', directory]):
                    exec(compile(generator, 'image-metadata-generator', 'exec'), {})
                manifest = json.loads((root / 'builtin-release/manifest.json').read_text())
                self.assertEqual(manifest['binary_sha256'], hashlib.sha256(binary.read_bytes()).hexdigest())
                self.assertEqual(manifest['daemon_protocol'], 1)
                self.assertEqual(manifest['monitor_wire'], 2)
                self.assertEqual(manifest['build_flavor'], flavor)
                self.assertRegex((root / 'builtin-release/image-build-id').read_text(), r'^[0-9a-f]{64}\n$')
                # Builtin contains metadata only; the product must use bin/thala-core.
                self.assertFalse((root / 'builtin-release/thala-core').exists())
                for path in (root / 'builtin-release').iterdir():
                    path.chmod(0o644)
                (root / 'builtin-release').chmod(0o755)

    def test_f_vol4_control_directory_has_one_mount(self):
        function = SCRIPT.split('start_runtime() {', 1)[1].split('\ndocker_bridge_gateway()', 1)[0]
        with tempfile.TemporaryDirectory() as directory:
            capture = Path(directory) / 'argv'
            program = '''set -eu
release_image=release test_image=test repo_volume=''
state_volume=state git_volume=git claim_volume=claim releases_volume=releases
cleanup_runtime() { :; }
docker() { printf '%s\\n' "$@" > "$CAPTURE"; }
start_runtime() {''' + function + '\nstart_runtime runtime release /config /credentials none /control\n'
            subprocess.run(['bash', '-c', program], check=True,
                           env={**os.environ, 'CAPTURE': str(capture)})
            arguments = capture.read_text().splitlines()
            mounts = [value for value in arguments if
                      'dst=/run/wp4a2-control' in value or value.startswith('/run/wp4a2-control:')]
            self.assertEqual(len(mounts), 1, mounts)

    def test_f_c8c3_new_identity_is_saved_separately(self):
        source = SCRIPT.split('cat > "$c8c3_script" <<\'PY\'\n', 1)[1].split('\nPY', 1)[0]
        with tempfile.TemporaryDirectory() as directory:
            source = source.replace("'/claim/", "'" + directory + '/')
            # Keep /proc real; only the persisted volume path is relocated into a tempdir.
            previous = {'pid': os.getpid(), 'start_time': 0}
            old_path = Path(directory) / 'c8c3-process.json'
            old_path.write_text(json.dumps(previous))
            with patch('sys.argv', ['fixture', 'new']), patch('os.fork', return_value=os.getpid()), \
                    patch('signal.pause', side_effect=SystemExit), contextlib.redirect_stdout(io.StringIO()):
                with self.assertRaises(SystemExit):
                    exec(compile(source, 'c8c3-fixture', 'exec'), {})
            self.assertEqual(json.loads(old_path.read_text()), previous)
            new_path = Path(directory) / 'c8c3-process-new.json'
            self.assertTrue(new_path.is_file(), 'new process identity was never persisted')
            actual = json.loads(new_path.read_text())
            self.assertEqual(actual['pid'], previous['pid'])
            self.assertGreater(actual['start_time'], previous['start_time'])


if __name__ == '__main__':
    unittest.main()
