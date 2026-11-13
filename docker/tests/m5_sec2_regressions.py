#!/usr/bin/env python3
"""Offline F-SEC2 regressions for explicit, inspect-verified T0 volume mapping."""

import contextlib
import importlib.util
import io
import json
from pathlib import Path
import tempfile
import unittest
from unittest.mock import patch


ROOT = Path(__file__).resolve().parents[2]
SCRIPT = Path(__file__).with_name("m5_sec2.py")
BASELINE_FILE = ROOT / "docker" / "tests" / "fixtures" / "m5-rc" / "sec2-baseline.json"
spec = importlib.util.spec_from_file_location("m5_sec2_t0", SCRIPT)
m5_sec2 = importlib.util.module_from_spec(spec)
spec.loader.exec_module(m5_sec2)


class M5Sec2T0MountRegressions(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.baseline = json.loads(BASELINE_FILE.read_text(encoding="utf-8"))
        cls.run_id = "regression-123"
        cls.mapping = {
            canonical: f"thala-m5-t0-{cls.run_id}-{canonical.removeprefix('thala-')}"
            for canonical in m5_sec2.CANONICAL_VOLUMES
        }
        cls.args = [f"{source}={target}" for source, target in cls.mapping.items()]

    def mapped_snapshot(self):
        snapshot = json.loads(json.dumps(self.baseline["snapshot"]))
        for mount in snapshot["Mounts"]:
            if mount["Type"] == "volume":
                mount["Source"] = self.mapping[mount["Source"]]
        return snapshot

    def test_t0_mapping_accepts_only_all_four_volumes_for_one_run(self):
        parsed = m5_sec2._parse_volume_maps(self.args)
        self.assertEqual(parsed, self.mapping)
        self.assertEqual(m5_sec2._parse_volume_maps([]), {})
        for invalid in (self.args[:-1],
                        self.args[:-1] + ["thala-releases=thala-m5-t0-other-releases"],
                        self.args[:-1] + ["thala-releases=thala-releases"],
                        self.args + [self.args[0]]):
            with self.subTest(invalid=invalid):
                with self.assertRaises(ValueError):
                    m5_sec2._parse_volume_maps(invalid)

    def test_t0_mapping_passes_only_when_inspected_mounts_match_exactly(self):
        actual = self.mapped_snapshot()
        self.assertTrue(m5_sec2.snapshot_passes(
            actual, self.baseline, self.mapping))
        actual["Mounts"][0]["Destination"] = "/unexpected-state"
        differences = m5_sec2.compare_snapshot(actual, self.baseline, self.mapping)
        self.assertIn("Mounts", differences)

    def test_t0_run_container_must_match_mapped_volume_run(self):
        for container in (None, "thala-runtime", "thala-m5-t0-other-runtime"):
            with self.subTest(container=container), tempfile.TemporaryDirectory() as out_dir:
                stdout = io.StringIO()
                invocation = ["--release", "thala-rc:406c6ad"]
                if container is not None:
                    invocation.extend(["--container", container])
                invocation.extend(["--out", out_dir])
                invocation.extend(sum((["--volume-map", entry] for entry in self.args), []))
                with patch.object(m5_sec2, "_docker_inspect") as inspect, \
                        contextlib.redirect_stdout(stdout):
                    result = m5_sec2.main(invocation)
                self.assertNotEqual(result, 0)
                inspect.assert_not_called()

    def test_formal_thala_runtime_invocation_remains_read_only_and_passes(self):
        out = io.StringIO()
        with tempfile.TemporaryDirectory() as out_dir, \
                patch.object(m5_sec2, "_docker_inspect", return_value=(
                    "sha256:" + "a" * 64, self.baseline["snapshot"])) as inspect, \
                patch.object(m5_sec2, "_start_throwaway") as launch, \
                patch.object(m5_sec2, "_remove_throwaway") as remove, \
                contextlib.redirect_stdout(out):
            result = m5_sec2.main([
                "--release", "thala-rc:406c6ad", "--container", "thala-runtime",
                "--out", out_dir,
            ])
        self.assertEqual(result, 0, out.getvalue())
        inspect.assert_called_once_with("thala-runtime")
        launch.assert_not_called()
        remove.assert_not_called()

    def test_t0_cli_mapping_requires_matching_runtime_and_inspected_mounts(self):
        out = io.StringIO()
        with tempfile.TemporaryDirectory() as out_dir, \
                patch.object(m5_sec2, "_docker_inspect", return_value=(
                    "sha256:" + "b" * 64, self.mapped_snapshot())) as inspect, \
                contextlib.redirect_stdout(out):
            result = m5_sec2.main([
                "--release", "ci-test:t0", "--container",
                f"thala-m5-t0-{self.run_id}-runtime", "--out", out_dir,
                *sum((["--volume-map", entry] for entry in self.args), []),
            ])
        self.assertEqual(result, 0, out.getvalue())
        inspect.assert_called_once_with(f"thala-m5-t0-{self.run_id}-runtime")


if __name__ == "__main__":
    unittest.main()
