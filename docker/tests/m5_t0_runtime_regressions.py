#!/usr/bin/env python3
"""Focused regressions for M5 T0 runtime resource isolation."""

from __future__ import annotations

import importlib.util
import json
import os
from pathlib import Path
import tempfile
import unittest


HERE = Path(__file__).resolve().parent
SPEC = importlib.util.spec_from_file_location("m5_t0_runtime", HERE / "m5_t0_runtime.py")
runtime_mod = importlib.util.module_from_spec(SPEC)
assert SPEC.loader is not None
SPEC.loader.exec_module(runtime_mod)


FAKE_DOCKER = r'''#!/usr/bin/env python3
import json, os, sys
from pathlib import Path
a = sys.argv[1:]
calls = Path("@CALLS@")
fail_run = Path("@FAIL_RUN@")
with calls.open("a", encoding="utf-8") as f:
    f.write(json.dumps(a) + "\n")
if fail_run.exists() and a[:1] == ["run"]:
    print("simulated run failure", file=sys.stderr)
    raise SystemExit(1)
if a[:2] == ["volume", "create"]:
    print(a[-1])
elif a[:1] == ["run"]:
    print("container-id")
elif a[:1] == ["inspect"] and "--format" in a:
    print("true")
elif a[:1] == ["inspect"]:
    name = a[-1]
    mounts = []
    for index, value in enumerate(a):
        if value == "--mount":
            parts = dict(part.split("=", 1) for part in a[index + 1].split(","))
            mounts.append({"Type": parts["type"], "Name": parts["src"], "Destination": parts["dst"]})
    if not mounts:
        # Runtime.inspect is called after run. The mount names follow the run id.
        run_id = name.removeprefix("thala-m5-t0-").removesuffix("-runtime")
        mounts = [{"Type": "volume", "Name": f"thala-m5-t0-{run_id}-{kind}",
                   "Destination": f"/{kind}"}
                  for kind in ("state", "git", "claim", "releases")]
    record = {"Name": "/" + name,
              "Config": {"Labels": {"thala.m5-t0.run": name.removeprefix("thala-m5-t0-").removesuffix("-runtime"),
                                     "thala.flavor": "ci-test"},
                         "Image": "thala-ci-test:406c6ad"},
              "HostConfig": {"NetworkMode": "none"}, "Mounts": mounts}
    print(json.dumps([record]))
elif a[:1] == ["exec"]:
    print("healthy")
elif a[:1] in (["rm"], ["volume"]):
    pass
else:
    print("unsupported fake docker request: " + repr(a), file=sys.stderr)
    raise SystemExit(2)
'''


class RuntimeIsolationRegressions(unittest.TestCase):
    def setUp(self):
        self.temp = tempfile.TemporaryDirectory()
        self.root = Path(self.temp.name)
        self.home = self.root / "user-home"
        self.home.mkdir()
        self.calls = self.root / "calls.jsonl"
        self.fail_run = self.root / "fail-run"
        self.fake = self.root / "docker"
        self.fake.write_text(FAKE_DOCKER.replace("@CALLS@", str(self.calls)).replace(
            "@FAIL_RUN@", str(self.fail_run)), encoding="utf-8")
        self.fake.chmod(0o700)
        self.env = {"PATH": os.environ.get("PATH", "")}

    def tearDown(self):
        self.temp.cleanup()

    def runtime(self, run_id="regression-01", **kwargs):
        return runtime_mod.Runtime(run_id, temp_root=self.root / "tmp",
                                   docker=str(self.fake), user_home=self.home,
                                   env=self.env, ready_timeout_s=1, **kwargs)

    def calls_json(self):
        if not self.calls.exists():
            return []
        return [json.loads(line) for line in self.calls.read_text(encoding="utf-8").splitlines()]

    def test_create_initializes_and_inspects_only_run_scoped_resources(self):
        runtime = self.runtime()
        runtime.create()
        self.assertEqual(runtime.inspect()["Name"], "/" + runtime.name)
        self.assertTrue(Path(runtime.temporary_environment()["THALA_HOST_ROOT"]).is_dir())
        self.assertTrue(any(call[:1] == ["exec"] for call in self.calls_json()))
        self.assertEqual(runtime.cleanup(), [])
        calls = self.calls_json()
        self.assertFalse(any(call[:1] == ["volume"] and "prune" in call for call in calls))
        self.assertEqual(sum(call[:2] == ["volume", "rm"] for call in calls), 4)

    def test_formal_container_and_each_formal_volume_are_refused_before_docker(self):
        runtime = self.runtime()
        for name in ("thala-runtime", runtime.name + "-not-registered"):
            with self.subTest(name=name), self.assertRaises(runtime_mod.IsolationError):
                runtime.remove_container(name)
        for name in sorted(runtime_mod.FORMAL_VOLUMES | {runtime.name + "-unregistered"}):
            with self.subTest(name=name), self.assertRaises(runtime_mod.IsolationError):
                runtime.remove_volume(name)
        self.assertEqual(self.calls_json(), [])

    def test_formal_host_roots_are_refused(self):
        runtime = self.runtime()
        for path in (self.home / "thala-host", self.home / ".thala-cred-src"):
            with self.subTest(path=path), self.assertRaises(runtime_mod.IsolationError):
                runtime._check_host_root(path)
        nested = runtime_mod.Runtime("nested-formal-root", temp_root=self.home / "thala-host",
                                     docker=str(self.fake), user_home=self.home, env=self.env)
        with self.assertRaises(runtime_mod.IsolationError):
            nested._check_host_root(nested.host_root)
        home_nested = runtime_mod.Runtime("nested-home", temp_root=self.home,
                                          docker=str(self.fake), user_home=self.home, env=self.env)
        with self.assertRaises(runtime_mod.IsolationError):
            home_nested._check_host_root(home_nested.host_root)
        self.assertEqual(self.calls_json(), [])

    def test_run_failure_cleans_registered_resources_one_by_one(self):
        self.fail_run.touch()
        runtime = runtime_mod.Runtime("exception-cleanup", temp_root=self.root / "tmp",
                                      docker=str(self.fake), user_home=self.home, env=self.env,
                                      ready_timeout_s=1)
        with self.assertRaisesRegex(RuntimeError, "啟動 T0 runtime"):
            runtime.create()
        self.assertEqual(runtime.registered_containers, set())
        self.assertEqual(runtime.registered_volumes, set())
        calls = self.calls_json()
        self.assertEqual(sum(call[:2] == ["volume", "rm"] for call in calls), 4)
        self.assertEqual(sum(call[:2] == ["rm", "-f"] for call in calls), 1)
        self.assertFalse(any("prune" in call for call in calls))

    def test_non_t0_image_is_refused(self):
        with self.assertRaises(runtime_mod.IsolationError):
            self.runtime(image="thala-runtime:latest")
        self.assertEqual(self.calls_json(), [])


if __name__ == "__main__":
    unittest.main(verbosity=2)
