"""預設忽略目標的同名、再執行與失敗紀錄。"""

import unittest
from pathlib import Path

from thala_testpilot.ignored import LAYOUT, PARENTS, IgnoredReview
from thala_testpilot.process import CheckFailed


class IgnoredTests(unittest.TestCase):
    def setUp(self):
        self.review = IgnoredReview()
        self.manifest = {"revision": "a" * 40, "attempts": [{"passed": True}]}

    def test_count_each_target_once_and_keep_failures(self):
        self.review.entries = {
            ("tests/a.rs", "a", LAYOUT),
            ("tests/b.rs", "b", LAYOUT),
            ("unittests src/lib.rs", "lib", "example"),
        }
        self.review.note("root-ci", LAYOUT)
        script = f"/work/a-1111111111111111 --exact {LAYOUT} --ignored"
        text = f"test {LAYOUT} ... ok\ntest result: ok. 1 passed; 0 failed; 0 ignored; 0 measured; 7 filtered out;\n"
        self.review.root("root-layout", script, text)
        self.review.note("root-more", "example", False, "lib")
        self.review.note("docker-wp14", "example")
        self.manifest["attempts"].append({"passed": False})
        _, m = self.review.render(self.manifest)
        self.assertEqual(
            (m["cases"], m["passed"], m["failed"], m["missing"], m["failed_sources"]),
            (3, 1, 1, 1, 1),
        )
        self.assertEqual(len(self.manifest["ignored"][-1]["sources"]), 2)
        with self.assertRaises(CheckFailed):
            self.review.root("root-layout", script, text.replace(LAYOUT, "other"))
        with self.assertRaises(CheckFailed):
            self.review.root("root-layout", script, "")

    def test_identify_children_by_the_parent_executable(self):
        child, parent = next(iter(PARENTS.items()))
        self.review.entries = {("src", "a", child), ("src", "b", child)}
        self.review.parents(
            f"     Running src (dir/a-0123456789abcdef)\ntest {parent} ... ok\n     Running src (dir/b-2222222222222222)\ntest {child} ... ignored\n",
            "test-workspace-inventory",
        )
        _, m = self.review.render(self.manifest)
        self.assertEqual((m["passed"], m["missing"]), (1, 1))

    def test_root_failure_and_incomplete_replays(self):
        log = Path("run")

        def read(path, *, lines=False, plain=False):
            if lines:
                return [
                    {
                        "argv": [
                            "docker",
                            "run",
                            "/work/a-1111111111111111 --exact e --ignored",
                        ],
                        "stdout": "005.out",
                        "exit_code": 1,
                    }
                ]
            if plain:
                self.assertEqual(path, log / "005.out")
                return "test e ... \nerror\nFAILED\ntest result: FAILED. 0 passed; 1 failed; 0 ignored; 0 measured; 1 filtered out;\n"
            raise AssertionError

        self.review.inspect("root-more", False, log, read)
        with self.assertRaises(CheckFailed):
            self.review.render(self.manifest)
        self.review.entries = {("src", "a", "e")}
        _, m = self.review.render(self.manifest)
        self.assertEqual(m["failed"], 1)

    def test_ignore_list_and_output_must_be_valid(self):
        def duplicate(*_args, **_kwargs):
            return {"ignored": [[["src", "a", "e"], 1]] * 2}

        def untrusted(*_args, **_kwargs):
            return [{"argv": ["cargo", "test"], "stdout": "../006.out", "exit_code": 0}]

        with self.assertRaises(CheckFailed):
            self.review.inspect(
                "test-workspace-inventory", True, Path("run"), duplicate
            )
        with self.assertRaises(CheckFailed):
            self.review.inspect("docker-images", True, Path("run"), untrusted)
