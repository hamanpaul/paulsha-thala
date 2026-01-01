#!/usr/bin/env python3
"""驗證 monitor consumer 旗標與預設輸出。"""
import hashlib
import json
from pathlib import Path
import subprocess
import tempfile
import unittest

ROOT = Path(__file__).resolve().parents[2]


class MonitorConsumerConfig(unittest.TestCase):
    def generate(self, flags):
        with tempfile.TemporaryDirectory() as directory:
            output = Path(directory) / "config.json"
            result = subprocess.run(["python3", str(ROOT / "docker/generate-default-config.py"),
                                     str(ROOT / "crates/thala-daemon/harness"), str(output), *flags],
                                    capture_output=True, text=True)
            return result, output.read_bytes() if output.exists() else b""

    def test_default_hash(self):
        result, data = self.generate([])
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(hashlib.sha256(data).hexdigest(), "b39f4c6e077130c2004cd57be41a48dace5262091c9d49745ca74eae9e3937ea")

    def test_modes(self):
        for flags in ([], ["--root-prefix", "/synthetic/data"],
                      ["--same-uid-root", "/synthetic/data", "--same-uid-run", "/synthetic/run"]):
            with self.subTest(flags=flags):
                result, data = self.generate(flags + ["--monitor-consumer-endpoint", "/synthetic/consumer/monitor.sock", "--monitor-consumer-gid", "12345"])
                self.assertEqual(result.returncode, 0, result.stderr)
                self.assertEqual(json.loads(data)["monitor_consumer"], {"endpoint": "/synthetic/consumer/monitor.sock", "gid": 12345})

    def test_invalid(self):
        for flags, expected in ((["--monitor-consumer-endpoint", "/x"], "--monitor-consumer-gid"),
                                (["--monitor-consumer-gid", "1"], "--monitor-consumer-endpoint"),
                                (["--monitor-consumer-endpoint", "relative", "--monitor-consumer-gid", "1"], "--monitor-consumer-endpoint"),
                                (["--monitor-consumer-endpoint", "/x", "--monitor-consumer-gid", "0"], "--monitor-consumer-gid"),
                                (["--monitor-consumer-endpoint", "/x", "--monitor-consumer-gid", "bad"], "--monitor-consumer-gid")):
            with self.subTest(flags=flags):
                result, _ = self.generate(flags)
                self.assertEqual(result.returncode, 2)
                self.assertIn(expected, result.stderr)


if __name__ == "__main__":
    unittest.main()
