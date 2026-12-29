"""驗證合成資料的輸入摘要與完整邊界，不依賴外部服務。"""

from __future__ import annotations

import json
import tempfile
import unittest
from pathlib import Path

from thala_testpilot.build import digest
from thala_testpilot.closures import matrix
from thala_testpilot.distribution import SHAPES, capture, events
from thala_testpilot.monitor import LIMIT, request, status_cases
from thala_testpilot.plugin import Plugin


class FixtureTests(unittest.TestCase):
    def test_every_shape_is_sealed_and_reproducible(self):
        cases = {c["id"]: c for c in Plugin().discover_cases()}
        with tempfile.TemporaryDirectory(dir="/tmp") as d:
            path = Path(d) / "input.json"
            for name, (count, gap, _seconds, _rounds, per_job) in SHAPES.items():
                with self.subTest(name=name):
                    data = events(name, count, gap, per_job)
                    self.assertEqual(len(data), count * per_job)
                    capture(path, data)
                    expected = cases["egress-" + name]["pass_criteria"][0]["equals"]
                    self.assertEqual(digest(path), expected["input_sha256"])
            capture(path, [], invalid=True)
            self.assertEqual(
                json.loads(path.read_bytes())["integrity"]["events_digest"], "a" * 64
            )

    def test_wire_boundaries_and_pagination(self):
        self.assertEqual(
            request("status", claim=None),
            b'{"protocol":3,"query":{"query":"status","claim":null}}\n',
        )
        self.assertEqual(LIMIT, 4194304)
        statuses = list(status_cases("status"))
        self.assertEqual(len(statuses), 34)
        self.assertEqual(len(list(status_cases("history"))), 11)
        for key in ("status", "runtime_status"):
            limits = [
                version
                for name, _, _, kind, version, _ in statuses
                if name == key and kind in ("below", "exact", "above")
            ]
            self.assertEqual(limits, list(range(limits[0], limits[0] + 3)))
        pages = list(matrix())
        self.assertEqual(len(set(pages)), 476)
        self.assertIn(("nulls", 2**32 - 1, (2**64 - 1, 2**64 - 1), 1, 1), pages)

    def test_monitor_table_inputs_include_typed_filters_and_cursor_edges(self):
        from thala_testpilot.tables import page_inputs, query

        rows = set(page_inputs())
        self.assertEqual(len(rows), 178)
        self.assertIn(query("choice", 2**32 - 1, 2**63 - 1), rows)
        self.assertIn(query("normal", 0, -1), rows)
        for value in (None, 0, True, "", "中文"):
            self.assertIn(query("choice", filters={'field"\n': value}), rows)
