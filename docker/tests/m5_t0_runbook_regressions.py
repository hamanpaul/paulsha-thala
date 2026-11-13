"""Raw runbook argv regressions for the T0 report journey."""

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


if __name__ == "__main__":
    unittest.main()
