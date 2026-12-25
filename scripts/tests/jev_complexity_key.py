#!/usr/bin/env python3
"""jev-complexity.py 的金鑰來源（M6 D1-11）：只認明確交付的 TYPESAFE_API_KEY，不讀 cortex 環境檔。

離線：暫存 HOME、合成金鑰，以假 urlopen 取代網路。
"""
import importlib.util
import io
import json
import os
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path
from unittest import mock

SCRIPT = Path(__file__).resolve().parents[1] / "jev-complexity.py"
SYNTH = "synthetic-key-0001"
CORTEX = "cortex-secret-9999"


def load_module():
    spec = importlib.util.spec_from_file_location("jev_complexity", SCRIPT)
    mod = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(mod)
    return mod


class FakeResponse(io.BytesIO):
    def __enter__(self):
        return self

    def __exit__(self, *a):
        return False


class KeyTests(unittest.TestCase):
    def setUp(self):
        self.tmp = tempfile.TemporaryDirectory()
        self.home = Path(self.tmp.name)
        env_dir = self.home / ".agents/core/runtime"
        env_dir.mkdir(parents=True)
        (env_dir / "cortex-manager.env").write_text(f"TYPESAFE_API_KEY={CORTEX}\n")
        (self.home / "brief.md").write_text("brief")
        self.argv = ["--spec", str(self.home / "none.md"), "--id", "X", "--title", "t",
                     "--brief-file", str(self.home / "brief.md")]

    def tearDown(self):
        self.tmp.cleanup()

    def run_script(self, extra_env):
        env = {"HOME": str(self.home), "PATH": os.environ.get("PATH", ""), **extra_env}
        return subprocess.run([sys.executable, "-I", str(SCRIPT), *self.argv],
                              env=env, capture_output=True, text=True)

    def test_missing_key_fails_without_leak(self):
        r = self.run_script({})
        self.assertEqual(r.returncode, 2)
        self.assertIn("TYPESAFE_API_KEY", r.stderr)
        self.assertNotIn(CORTEX, r.stdout + r.stderr)

    def test_empty_key_fails(self):
        self.assertEqual(self.run_script({"TYPESAFE_API_KEY": ""}).returncode, 2)

    def test_load_key_ignores_cortex_env_file(self):
        mod = load_module()
        with mock.patch.dict(os.environ, {"HOME": str(self.home)}, clear=True):
            self.assertEqual(mod.load_key(), "")

    def test_explicit_key_is_used(self):
        mod = load_module()
        seen = {}

        def fake_urlopen(request, timeout=0):
            seen["auth"] = request.get_header("Authorization")
            return FakeResponse(json.dumps({"answers": {}, "model": "m"}).encode())

        out = io.StringIO()
        with mock.patch.dict(os.environ, {"HOME": str(self.home), "TYPESAFE_API_KEY": SYNTH}, clear=True), \
                mock.patch.object(mod.urllib.request, "urlopen", fake_urlopen), \
                mock.patch.object(sys, "argv", ["x", *self.argv]), \
                mock.patch.object(sys, "stdout", out):
            self.assertEqual(mod.main(), 0)
        self.assertEqual(seen["auth"], f"Bearer {SYNTH}")
        self.assertIn("JEV_RESULT=", out.getvalue())
        self.assertNotIn(SYNTH, out.getvalue())

    def test_no_cortex_env_path_in_source(self):
        self.assertNotIn("cortex-manager.env", SCRIPT.read_text(encoding="utf-8").split('"""', 2)[2])


if __name__ == "__main__":
    unittest.main()
