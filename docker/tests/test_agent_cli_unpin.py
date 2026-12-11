"""Production agent 版本紀錄不應依賴固定版本。"""
import json
import pathlib
import subprocess
import tempfile
import unittest

ROOT = pathlib.Path(__file__).resolve().parents[2]


class AgentCliVersions(unittest.TestCase):
    def test_records_changed_versions(self):
        with tempfile.TemporaryDirectory() as directory:
            root = pathlib.Path(directory)
            env = root / 'versions.env'
            env.write_text('CODEX_VERSION=1.0.0\nCLAUDE_VERSION=1.0.0\nPI_VERSION=1.0.0\nCOPILOT_VERSION=1.0.0\nAGY_VERSION=1.0.0\n')
            for name in ('codex', 'claude', 'pi', 'copilot', 'agy'):
                binary = root / name
                binary.write_text('#!/bin/sh\necho 9.8.7\n')
                binary.chmod(0o755)
            output = root / 'versions.json'
            subprocess.run(['python3', str(ROOT / 'docker/generate-harness-versions.py'),
                            '--versions-env', str(env), '--bin-dir', str(root),
                            '--output', str(output), '--production'], check=True)
            self.assertEqual(json.loads(output.read_text()), dict.fromkeys(
                ('codex', 'claude', 'pi', 'copilot', 'agy'), '9.8.7'))

class ProductionWiring(unittest.TestCase):
    def test_production_build_uses_latest_and_records_agy_digest(self):
        dockerfile = (ROOT / 'docker/Dockerfile').read_text()
        stage = dockerfile.split('FROM runtime-base AS real-harness', 1)[1].split('FROM runtime-base AS real-tools', 1)[0]
        self.assertNotIn('npm ci', stage)
        for package in ('@openai/codex', '@anthropic-ai/claude-code',
                        '@earendil-works/pi-coding-agent', '@github/copilot',
                        '@github/copilot-linux-${npm_arch}',
                        '@anthropic-ai/claude-code-linux-${npm_arch}'):
            self.assertIn(package + '@latest', stage)
        self.assertIn('amd64) npm_arch=x64', stage)
        self.assertIn('arm64) npm_arch=arm64', stage)
        prod = dockerfile.split('FROM runtime-base AS prod', 1)[1].split('FROM runtime-base AS ci-release', 1)[0]
        self.assertIn('--production', prod)
        self.assertIn('sha256sum', prod)

    def test_production_requires_host_agy_without_expected_digest(self):
        build = (ROOT / 'docker/build.sh').read_text()
        self.assertNotIn('requires THALA_AGY_SHA256', build)
        self.assertIn('THALA_AGY_FILE is required', build)


if __name__ == '__main__':
    unittest.main()
