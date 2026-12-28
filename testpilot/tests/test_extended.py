"""核對隨 wheel 發布的來賓腳本、測試清單與輸入邊界。"""

import subprocess
import unittest

from thala_testpilot.build import PROBES
from thala_testpilot.monitor import LIMIT, request, wire_inputs
from thala_testpilot.timings import LEDGERS, WAITS, record


class ExtendedTests(unittest.TestCase):
    def test_guest_manifests_are_complete(self):
        for path in PROBES.glob("*.sh"):
            with self.subTest(path=path.name):
                subprocess.run(["bash", "-n", path], check=True)
        pairs = [
            line.split()
            for line in (PROBES / "network-tests.txt").read_text().splitlines()
        ]
        self.assertEqual(len(pairs), 6)
        self.assertEqual(len({name for _, name in pairs}), 6)
        self.assertEqual(sum("ipv6" in name for _, name in pairs), 1)
        targets = (PROBES / "x86-targets.txt").read_text().splitlines()
        self.assertEqual(len(set(targets)), 13)
        self.assertEqual(len(targets), 13)
        for line in (PROBES / "x86-packages.sha256").read_text().splitlines():
            self.assertRegex(line, r"^[a-f0-9]{64}  [^/ ]+_amd64\.deb$")

    def test_wire_inputs_include_exact_boundaries(self):
        cases = dict(wire_inputs())
        self.assertEqual(len(cases), 32)
        for side in ["left", "right"]:
            for size in [LIMIT - 1, LIMIT, LIMIT + 1]:
                first, _, second = cases[f"{side}-{size}"].partition(b"\n")
                self.assertEqual(len(first) + 1, size)
                self.assertEqual(
                    second, request("decision_queue") if size <= LIMIT else b""
                )
        self.assertNotEqual(cases["eof-blank"], cases["empty"])

    def test_interleaving_uses_per_mode_medians(self):
        import tempfile
        from pathlib import Path
        from types import SimpleNamespace

        with tempfile.TemporaryDirectory(dir="/tmp") as directory:
            rows = [
                {"workload": mode, "version": version, "ns": cost}
                for mode in WAITS
                for version, values in [
                    ("baseline", [3, 6, 3000]),
                    ("candidate", [1, 2, 8]),
                ]
                for cost in values
            ]
            totals = record(SimpleNamespace(out=Path(directory)), rows)
            self.assertEqual(totals["ratios"], dict.fromkeys(WAITS, 3))
            self.assertEqual(len(set(LEDGERS)), 7)
