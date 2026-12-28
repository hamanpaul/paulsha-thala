"""驗證 Docker 身分比對與工作區 root 清單。"""

from __future__ import annotations

import unittest
from pathlib import Path
from unittest.mock import Mock

from thala_testpilot.containers import FLAVORS, inspect, tag
from thala_testpilot.process import CheckFailed
from thala_testpilot.root import workflow_script

ROOT = Path(__file__).resolve().parents[2]


class ContainerTests(unittest.TestCase):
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
