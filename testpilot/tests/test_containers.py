"""驗證 Docker 身分比對與工作區 root 清單。"""

from __future__ import annotations

import unittest
from pathlib import Path
from unittest.mock import Mock

from thala_testpilot.containers import (
    FLAVORS,
    harness_dependencies,
    harness_packages,
    inspect,
    tag,
)
from thala_testpilot.process import CheckFailed
from thala_testpilot.root import workflow_script

ROOT = Path(__file__).resolve().parents[2]


class ContainerTests(unittest.TestCase):
    def test_real_harness_uses_dockerfile_packages_without_running_its_commands(self):
        source = (ROOT / "docker/Dockerfile").read_text()
        for arch in ("x64", "arm64"):
            items = harness_packages(source, arch)
            self.assertIn(f"@github/copilot-linux-{arch}@latest", items)
            self.assertIn(f"@anthropic-ai/claude-code-linux-{arch}@latest", items)
            self.assertIn("@openai/codex@latest", items)
            self.assertEqual(len(items), len(set(items)))
        for bad in (
            "",
            source + "\n" + source,
            "cd /opt/harness && npm install ./local",
        ):
            with self.assertRaises(CheckFailed):
                harness_packages(bad, "x64")

    def test_harness_resolution_requires_every_platform_package(self):
        import json
        from tempfile import TemporaryDirectory

        def install(*args, cwd, **kwargs):
            manifest = json.loads((cwd / "package.json").read_bytes())
            self.assertIn("--ignore-scripts", args)
            self.assertIn("--package-lock-only", args)
            self.assertTrue(manifest["optionalDependencies"])
            packages = {
                "node_modules/" + key: {"version": "1.0.0"}
                for key in manifest["dependencies"]
            }
            (cwd / "package-lock.json").write_text(json.dumps({"packages": packages}))
            return Mock(exit_code=0)

        with TemporaryDirectory() as directory:
            run = Mock(root=ROOT, work=Path(directory))
            run.run.side_effect = install
            with self.assertRaisesRegex(CheckFailed, "缺少"):
                harness_dependencies(run)

    def test_reuse_requires_matching_tree_and_flavor(self):
        run = Mock()
        tree = "a" * 40
        self.assertEqual(len({tag(f, tree) for f in FLAVORS}), 3)
        for flavor in FLAVORS:
            image = tag(flavor, tree)
            run.run.return_value.text.return_value = f"sha256:1 127 {flavor} {tree}\n"
            self.assertEqual(inspect(run, flavor, tree, image)["bytes"], 127)
            with self.assertRaises(CheckFailed):
                inspect(run, flavor, "b" * 40, image)
            wrong = "ci-test" if flavor != "ci-test" else "prod"
            with self.assertRaises(CheckFailed):
                inspect(run, wrong, tree, image)
            with self.assertRaises(CheckFailed):
                inspect(run, flavor, tree, "--help")

    def test_root_uses_workflow_in_disposable_container(self):
        script = workflow_script(ROOT)
        self.assertIn("uid_list_status=0", script)
        self.assertIn("Executed root-mode tests:", script)
        self.assertIn(
            "m5_iso4_daemon_loop_keeps_unlaunched_hold_until_cleanup_succeeds", script
        )
        self.assertNotIn("sudo env", script)
        self.assertNotIn("docker run", script)
