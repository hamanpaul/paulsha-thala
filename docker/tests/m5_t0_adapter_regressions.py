#!/usr/bin/env python3
"""Owner and command-boundary regressions for the T0-04 adapter."""
from __future__ import annotations

import importlib.util
import hashlib
import json
from pathlib import Path
import sys
import tempfile
import unittest
from unittest.mock import patch

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE))
SPEC = importlib.util.spec_from_file_location("m5_t0_adapter", HERE / "m5_t0_adapter.py")
adapter_module = importlib.util.module_from_spec(SPEC)
assert SPEC.loader is not None
SPEC.loader.exec_module(adapter_module)


class FakeRuntime:
    run_id = "regression-01"
    name = "thala-m5-t0-regression-01-runtime"
    docker = "docker"
    image_ref = "thala-ci-test:406c6ad"
    owner_token = "owner-token"
    registered_containers = {name: "container-id"}
    volumes = {"git": "thala-m5-t0-regression-01-git"}
    docker_env = {"PATH": "/usr/bin"}
    run_root = Path(tempfile.gettempdir()) / "thala-m5-t0-adapter-regression"
    host_root = run_root / "host"

    def _check_container_name(self, name):
        if name != self.name or name not in self.registered_containers:
            raise RuntimeError("unregistered target")

    def _inspect_container_owned(self, name, container_id):
        return {"Config": {"Labels": {
            adapter_module.OWNER_LABEL: self.owner_token,
            adapter_module.RUN_LABEL: self.run_id,
        }}}

    def verify_runtime_inspect(self):
        return self._inspect_container_owned(self.name, self.registered_containers[self.name])

    def temporary_environment(self):
        return {"THALA_CONTAINER": self.name, "THALA_HOST_ROOT": str(self.host_root)}


class AdapterRegressions(unittest.TestCase):
    def setUp(self):
        self.runtime = FakeRuntime()
        self.adapter = adapter_module.RuntimeAdapter(self.runtime, thala_ctl="/bin/true")

    def test_docker_actions_require_registered_owner_before_dispatch(self):
        with patch.object(self.runtime, "verify_runtime_inspect", side_effect=RuntimeError("bad owner")):
            with patch.object(adapter_module.subprocess, "run") as run:
                with self.assertRaisesRegex(RuntimeError, "bad owner"):
                    self.adapter._docker("exec", self.runtime.name, "true")
                run.assert_not_called()

    def test_stage_rejects_paths_outside_t0_claim_directory(self):
        for path in ("/claim/production.json", "/claim/m5-t0/../escape.json", "/tmp/input.json"):
            with self.subTest(path=path):
                with self.assertRaises(adapter_module.AdapterError):
                    self.adapter.stage_json(path, {})

    def test_skill_list_digest_hashes_name_sorted_entries_only(self):
        entries = [
            {"name": "z", "description": "last", "digest": "b" * 64,
             "validation": "valid"},
            {"name": "a", "description": "first", "digest": "a" * 64,
             "validation": "valid"},
        ]
        canonical = json.dumps(sorted(entries, key=lambda entry: entry["name"]),
                               sort_keys=True, separators=(",", ":")).encode()
        self.assertEqual(adapter_module._skill_list_digest(entries), hashlib.sha256(canonical).hexdigest())
        self.assertNotEqual(adapter_module._skill_list_digest(entries),
                            hashlib.sha256(json.dumps({"entries": entries}, sort_keys=True,
                                                      separators=(",", ":")).encode()).hexdigest())

    def test_cli_rejects_unapproved_host_entrypoint(self):
        with self.assertRaisesRegex(adapter_module.AdapterError, "allowlist"):
            self.adapter.cli("down")

    def test_guard_requires_exact_registered_runtime_target(self):
        with tempfile.TemporaryDirectory(prefix="m5-t0-adapter-") as root:
            self.runtime.run_root = Path(root)
            guard_dir = Path(self.adapter._guard_dir())
            source = (guard_dir / "docker").read_text(encoding="utf-8")
            self.assertIn(self.runtime.name, source)
            self.assertIn(self.runtime.owner_token, source)
            self.assertIn("no exact runtime target", source)
            self.assertIn("scoped git volume ownership mismatch", source)
            self.assertIn("replace(\"src=thala-git\", \"src=\" + git_volume, 1)", source)
            self.assertIn("seed-repo-", source)
            self.assertIn("formal deployment target refused", source)
            adapter_source = (HERE / "m5_t0_adapter.py").read_text(encoding="utf-8")
            # 重建改走 Runtime.recreate_runtime()：env 以 (name, value) 交給 runtime 組 argv。
            self.assertIn('("THALA_CLAUDE_BIN", "/claim/m5-t0/bin/claude")', adapter_source)
            self.assertNotIn('"docker", "run"', adapter_source)


if __name__ == "__main__":
    unittest.main()
