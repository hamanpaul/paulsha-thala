"""Raw runbook argv regressions for the T0 report journey."""

import json
from pathlib import Path
import re
import shlex
import unittest


RUNBOOK = Path(__file__).resolve().parents[2] / "docs" / "runbook" / "m5-t0.md"


def report_argv_for(journey: str) -> list[str]:
    text = RUNBOOK.read_text(encoding="utf-8")
    row = next(line for line in text.splitlines() if line.startswith(f"| {journey} "))
    command = re.search(r"`(thala-ctl exec report[^`]*)`", row)
    if command is None:
        raise AssertionError(f"{journey} must document a literal thala-ctl report argv")
    words = shlex.split(command.group(1))
    return words[3:]  # Remove `thala-ctl exec report` and retain the raw CLI arguments.


class T0RunbookReportArgvRegressions(unittest.TestCase):
    def test_r13_freeze_and_fake_gh_share_offline_source_identity_and_supply(self):
        fixtures = RUNBOOK.parents[2] / "docker/tests/fixtures/m5-t0"
        freeze = json.loads((fixtures / "freeze-template.json").read_text())
        gh = json.loads((fixtures / "gh-fixture.json").read_text())
        self.assertEqual(freeze["source_repo"], "hamanpaul/paulsha-thala")
        self.assertEqual(freeze["target_repo"], gh["repository"])
        cohort = {row["number"] for row in gh["cohort"]}
        self.assertGreaterEqual(len(cohort), freeze["min_cohort_items"] + freeze["skip_cap"])
        self.assertTrue(cohort.isdisjoint(row["number"] for row in gh["control"]))
        self.assertTrue(all(str(number) in gh["issues"] for number in cohort))

    def test_j21_raw_argv_selects_cohort_report_and_checks_clean_bypass(self):
        argv = report_argv_for("J21 push／bypass")

        self.assertIn("--cohort", argv)
        self.assertIn("--bypass-audit", argv)
        self.assertIn("--target-ref", argv)
        self.assertIn("m5-trial", argv)
        row = next(line for line in RUNBOOK.read_text(encoding="utf-8").splitlines()
                   if line.startswith("| J21 push／bypass "))
        self.assertRegex(row, r"命令必須成功.*bypass verdict 為 `Clean`")

    def test_j25_raw_argv_supplies_all_finalize_evidence_inputs(self):
        argv = report_argv_for("J25 定稿")

        self.assertIn("--finalize", argv)
        for option in ("--out", "--signoffs", "--bypass-audit", "--target-ref", "--host-egress"):
            self.assertIn(option, argv)
        for option in ("--out", "--signoffs", "--host-egress"):
            self.assertTrue(argv[argv.index(option) + 1].startswith("<"), option)
        self.assertEqual(argv[argv.index("--target-ref") + 1], "m5-trial")
        row = next(line for line in RUNBOOK.read_text(encoding="utf-8").splitlines()
                   if line.startswith("| J25 定稿 "))
        self.assertIn("兩次都使用相同簽註、bypass audit、target ref、host egress", row)


class T0J13J14DriverRegressions(unittest.TestCase):
    def test_driver_creates_artifact_directory_before_any_runtime_resource(self):
        """乾淨 checkout 沒有 target/m5-t0-03/：輸出目錄必須在 r.create() 之前建立。"""
        import ast
        driver = Path(__file__).resolve().parent / "m5_t0_j13_j14.py"
        source = driver.read_text(encoding="utf-8")
        tree = ast.parse(source)
        mkdir_line = next(node.lineno for node in ast.walk(tree)
                          if isinstance(node, ast.Call) and isinstance(node.func, ast.Attribute)
                          and node.func.attr == "mkdir"
                          and "artifact.parent" in ast.unparse(node.func.value))
        create_line = min(node.lineno for node in ast.walk(tree)
                          if isinstance(node, ast.Call) and isinstance(node.func, ast.Attribute)
                          and node.func.attr == "create")
        self.assertLess(mkdir_line, create_line)
        self.assertIn("parents=True", source.splitlines()[mkdir_line - 1])


if __name__ == "__main__":
    unittest.main()
