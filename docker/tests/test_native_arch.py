"""驗證原生架構選擇與 Ubuntu snapshot 來源。"""
import os
import pathlib
import re
import subprocess
import tempfile
import unittest

ROOT = pathlib.Path(__file__).resolve().parents[2]
DOCKERFILE = (ROOT / 'docker/Dockerfile').read_text()


class NativeArchitecture(unittest.TestCase):
    def test_snapshot_sources(self):
        expression = re.search(r'sed -i "([^"]+)" /etc/apt/sources.list.d/ubuntu.sources', DOCKERFILE).group(1)
        expression = expression.replace('${UBUNTU_SNAPSHOT}', '20260920T000000Z')
        for host in ('ports.ubuntu.com/ubuntu-ports', 'archive.ubuntu.com/ubuntu', 'security.ubuntu.com/ubuntu'):
            for scheme in ('http', 'https'):
                source = f'URIs: {scheme}://{host}/\nURIs: {scheme}://{host}/\n'
                result = subprocess.run(['sed', expression], input=source, text=True, capture_output=True, check=True).stdout
                self.assertEqual(result, 'URIs: https://snapshot.ubuntu.com/ubuntu/20260920T000000Z/\n' * 2)

    def test_build_platform(self):
        with tempfile.TemporaryDirectory() as directory:
            path = pathlib.Path(directory)
            for arch, expected in (('x86_64', 'linux/amd64'), ('aarch64', 'linux/arm64'), ('other', None)):
                (path / 'uname').write_text('#!/bin/sh\nprintf "%s\\n" ' + arch + '\n')
                (path / 'uname').chmod(0o755)
                (path / 'docker').write_text("""#!/bin/sh
for arg in "$@"; do
  case "$arg" in type=local,dest=*) dest="${arg#type=local,dest=}"; printf '%s\n' '{"daemon_protocol":1,"monitor_wire":3,"schema_contract":{"range":{"readable_min":5,"readable_max":6,"writable_min":5,"writable_max":6,"migrates_to":null},"migration_target":6}}' > "$dest/build-info.json"; exit 0;; esac
done
case "$1" in
  image) printf '%s\n' '{"thala.daemon-protocol":"1","thala.monitor-wire":"3","thala.schema-range":"5..=6"}'; exit 0;;
  run) case "$*" in *--build-info*) printf '%s\n' '{"daemon_protocol":1,"monitor_wire":3,"schema_contract":{"range":{"readable_min":5,"readable_max":6,"writable_min":5,"writable_max":6,"migrates_to":null},"migration_target":6}}';; *) printf '%s\n' '{"daemon_protocol":1,"monitor_wire":3,"schema_version":6}';; esac; exit 0;;
  tag) exit 0;;
esac
previous=""
for arg in "$@"; do
  if [ "$previous" = --iidfile ]; then printf 'sha256:fixture\n' > "$arg"; fi
  previous="$arg"
done
printf '%s\\n' \"$@\"
""")
                (path / 'docker').chmod(0o755)
                env = dict(os.environ, PATH=str(path) + ':/usr/bin:/bin', THALA_AGY_FILE='', THALA_PI_URL='', THALA_PI_SHA256='', THALA_BUILD_SOURCE_TREE='')
                result = subprocess.run(['bash', str(ROOT / 'docker/build.sh'), '--target', 'ci-release', '--tag', 'test'], env=env, text=True, capture_output=True)
                if expected:
                    self.assertEqual(result.returncode, 0, result.stderr)
                    self.assertIn('--platform\n' + expected + '\n', result.stdout)
                else:
                    self.assertNotEqual(result.returncode, 0)
                    self.assertIn('other', result.stderr)

    def test_architecture_cases(self):
        for stage, end in (('runtime-base', 'real-harness'), ('real-harness', 'real-tools'), ('real-tools', 'prod')):
            part = DOCKERFILE.split(' AS ' + stage, 1)[1].split(' AS ' + end, 1)[0]
            self.assertIn('ARG TARGETARCH', part)
            self.assertRegex(part, r'amd64\)')
            self.assertRegex(part, r'arm64\)')
            self.assertIn('exit 1', part)
        for value in ('NODE_LINUX_ARM64_SHA256', 'GH_LINUX_ARM64_SHA256', 'claude-code-linux-${', 'copilot-linux-${'):
            self.assertIn(value, DOCKERFILE)


if __name__ == '__main__':
    unittest.main()
