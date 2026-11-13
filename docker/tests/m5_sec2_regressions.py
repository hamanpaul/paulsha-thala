#!/usr/bin/env python3
"""Offline F-SEC2 regressions for explicit, inspect-verified T0 volume mapping."""

import contextlib
import importlib.util
import io
import json
import os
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

    def raw_inspect(self, host_root):
        baseline = self.baseline["snapshot"]
        mounts = []
        for mount in baseline["Mounts"]:
            item = dict(mount)
            if item["Type"] == "volume":
                item["Name"] = self.mapping[item.pop("Source")]
                item.update(RW=True, Mode="rw")
            else:
                relative = item.pop("Source").removeprefix("$THALA_HOST_ROOT/")
                item["Source"] = str(Path(host_root) / relative)
                # Moby reports --mount readonly binds with RW=false and Mode="".
                item.update(RW=False, Mode="")
            mounts.append(item)
        return {
            "Id": "a" * 64,
            "Name": f"/thala-m5-t0-{self.run_id}-runtime",
            "Image": "sha256:" + "b" * 64,
            "HostConfig": {key: baseline[key] for key in (
                "Privileged", "ReadonlyRootfs", "CapDrop", "CapAdd", "SecurityOpt",
                "PidMode", "PidsLimit", "Devices")},
            "Config": {"User": baseline["User"]},
            "Mounts": mounts,
        }

    def run_t0_cli_with_raw_inspect(self, raw, out_dir, host_root):
        completed = m5_sec2.subprocess.CompletedProcess(
            args=["docker", "inspect"], returncode=0,
            stdout=json.dumps([raw]).encode("utf-8"), stderr=b"")
        with patch.object(m5_sec2.subprocess, "run", return_value=completed) as docker_run:
            result = m5_sec2.main(self.t0_argv(out_dir, host_root))
        docker_run.assert_called_once()
        self.assertEqual(docker_run.call_args.args[0][:4],
                         ["docker", "inspect", "--type", "container"])
        return result

    def t0_argv(self, out_dir, host_root):
        return [
            "--release", "ci-test:t0", "--container",
            f"thala-m5-t0-{self.run_id}-runtime", "--out", str(out_dir),
            "--host-root", str(host_root),
            *sum((["--volume-map", entry] for entry in self.args), []),
        ]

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
                    "sha256:" + "a" * 64,
                    {**self.baseline["snapshot"], "Name": "/thala-runtime"})) as inspect, \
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

    def test_inspected_t0_identity_rejects_id_and_slash_name_without_mapping(self):
        """Raw inspect identity must trigger the T0 guard regardless of CLI selector."""
        with tempfile.TemporaryDirectory() as temp_root:
            host_root = Path(temp_root) / f"thala-m5-t0-{self.run_id}" / "host"
            raw = self.raw_inspect(host_root)
            inspect_result = m5_sec2.subprocess.CompletedProcess(
                args=["docker", "inspect"], returncode=0,
                stdout=json.dumps([raw]).encode("utf-8"), stderr=b"")
            for selector in (raw["Id"], f"/{raw['Name'].lstrip('/')}"):
                with self.subTest(selector=selector), tempfile.TemporaryDirectory() as out_dir:
                    output = io.StringIO()
                    with patch.object(m5_sec2.subprocess, "run", return_value=inspect_result) as docker_run, \
                            contextlib.redirect_stdout(output):
                        result = m5_sec2.main([
                            "--release", "ci-test:t0", "--container", selector,
                            "--out", out_dir,
                        ])
                    self.assertNotEqual(result, 0, output.getvalue())
                    self.assertIn("container inspection error", output.getvalue())
                    docker_run.assert_called_once_with(
                        ["docker", "inspect", "--type", "container", selector],
                        stdin=m5_sec2.subprocess.DEVNULL, capture_output=True,
                        timeout=30, check=False)

    def test_slash_t0_name_with_explicit_mapping_still_checks_raw_mounts(self):
        output = io.StringIO()
        with tempfile.TemporaryDirectory() as temp_root:
            host_root = Path(temp_root) / f"thala-m5-t0-{self.run_id}" / "host"
            raw = self.raw_inspect(host_root)
            inspect_result = m5_sec2.subprocess.CompletedProcess(
                args=["docker", "inspect"], returncode=0,
                stdout=json.dumps([raw]).encode("utf-8"), stderr=b"")
            argv = self.t0_argv(temp_root, host_root)
            argv[argv.index("--container") + 1] = f"/{raw['Name'].lstrip('/')}"
            with patch.object(m5_sec2.subprocess, "run", return_value=inspect_result), \
                    contextlib.redirect_stdout(output):
                result = m5_sec2.main(argv)
        self.assertEqual(result, 0, output.getvalue())

    def test_t0_runtime_without_mapping_or_host_root_is_rejected_from_raw_inspect_identity(self):
        with tempfile.TemporaryDirectory() as temp_home, \
                tempfile.TemporaryDirectory() as out_dir:
            host_root = Path(temp_home) / f"thala-m5-t0-{self.run_id}" / "host"
            raw = self.raw_inspect(host_root)
            for mount in raw["Mounts"]:
                if mount.get("Type") == "volume":
                    canonical = next(
                        name for name, target in self.mapping.items()
                        if target == mount["Name"]
                    )
                    mount["Name"] = canonical
                elif mount.get("Type") == "bind":
                    suffix = {
                        "/skills": "skills",
                        "/run/thala-cred-src": "creds",
                        "/etc/thala": "config",
                    }[mount["Destination"]]
                    mount["Source"] = str(Path(temp_home) / "thala-host" / suffix)
            inspect_result = m5_sec2.subprocess.CompletedProcess(
                args=["docker", "inspect"], returncode=0,
                stdout=json.dumps([raw]).encode("utf-8"), stderr=b"")
            stdout = io.StringIO()
            with patch.object(m5_sec2.subprocess, "run", return_value=inspect_result) as docker_run, \
                    contextlib.redirect_stdout(stdout):
                result = m5_sec2.main([
                    "--release", "ci-test:t0", "--container",
                    f"thala-m5-t0-{self.run_id}-runtime", "--out", out_dir,
                ])
        self.assertNotEqual(result, 0, stdout.getvalue())
        self.assertIn("container inspection error", stdout.getvalue())
        docker_run.assert_called_once()

    def test_t0_original_inspect_json_accepts_explicit_run_binds_readonly(self):
        out = io.StringIO()
        with tempfile.TemporaryDirectory() as temp_root:
            host_root = Path(temp_root) / f"thala-m5-t0-{self.run_id}" / "host"
            with tempfile.TemporaryDirectory() as out_dir, \
                    contextlib.redirect_stdout(out):
                result = self.run_t0_cli_with_raw_inspect(
                    self.raw_inspect(host_root), out_dir, host_root)
        self.assertEqual(result, 0, out.getvalue())

    def test_t0_cli_rejects_cross_run_or_formal_bind_source_from_raw_inspect(self):
        cases = (
            ("cross-run", lambda data, root: data["Mounts"][4].update(
                Source=str(Path(root).parent.parent / "thala-m5-t0-other" / "host" / "skills"))),
            ("formal-root", lambda data, root: data["Mounts"][4].update(
                Source=str(Path(root).parent.parent / "thala-host" / "skills"))),
        )
        for label, mutate in cases:
            with self.subTest(label=label), tempfile.TemporaryDirectory() as temp_root:
                host_root = Path(temp_root) / f"thala-m5-t0-{self.run_id}" / "host"
                raw = self.raw_inspect(host_root)
                mutate(raw, host_root)
                out = io.StringIO()
                with tempfile.TemporaryDirectory() as out_dir, \
                        contextlib.redirect_stdout(out):
                    result = self.run_t0_cli_with_raw_inspect(raw, out_dir, host_root)
                self.assertNotEqual(result, 0, out.getvalue())
                self.assertIn("container inspection error", out.getvalue())

    def test_t0_cli_rejects_protected_home_roots_and_subpaths_from_raw_inspect(self):
        cases = (
            ("host-root", "thala-host"),
            ("credential-root", ".thala-cred-src"),
        )
        for label, protected_name in cases:
            with self.subTest(label=label), tempfile.TemporaryDirectory() as temp_home:
                host_root = Path(temp_home) / protected_name / f"thala-m5-t0-{self.run_id}" / "host"
                raw = self.raw_inspect(host_root)
                out = io.StringIO()
                with tempfile.TemporaryDirectory() as out_dir, \
                        patch.dict(os.environ, {"HOME": temp_home}), \
                        contextlib.redirect_stdout(out):
                    result = self.run_t0_cli_with_raw_inspect(raw, out_dir, host_root)
                self.assertNotEqual(result, 0, out.getvalue())
                self.assertIn("container inspection error", out.getvalue())

    def test_t0_cli_rejects_writable_bind_from_raw_inspect_json(self):
        for change in ({"RW": True, "Mode": "ro"}, {"RW": False, "Mode": "rw"}):
            with self.subTest(change=change), tempfile.TemporaryDirectory() as temp_root:
                host_root = Path(temp_root) / f"thala-m5-t0-{self.run_id}" / "host"
                raw = self.raw_inspect(host_root)
                raw["Mounts"][4].update(change)
                out = io.StringIO()
                with tempfile.TemporaryDirectory() as out_dir, \
                        contextlib.redirect_stdout(out):
                    result = self.run_t0_cli_with_raw_inspect(raw, out_dir, host_root)
                self.assertNotEqual(result, 0, out.getvalue())

    def test_t0_cli_rejects_each_readonly_data_volume_from_raw_inspect_json(self):
        for volume_name in self.mapping.values():
            with self.subTest(volume=volume_name), tempfile.TemporaryDirectory() as temp_root:
                host_root = Path(temp_root) / f"thala-m5-t0-{self.run_id}" / "host"
                raw = self.raw_inspect(host_root)
                volume_mount = next(mount for mount in raw["Mounts"]
                                    if mount.get("Name") == volume_name)
                volume_mount.update(RW=False, Mode="ro")
                out = io.StringIO()
                with tempfile.TemporaryDirectory() as out_dir, \
                        contextlib.redirect_stdout(out):
                    result = self.run_t0_cli_with_raw_inspect(raw, out_dir, host_root)
                self.assertNotEqual(result, 0, out.getvalue())
                self.assertIn("container inspection error", out.getvalue())

    def test_t0_cli_rejects_explicit_readonly_mode_on_writable_data_volume(self):
        with tempfile.TemporaryDirectory() as temp_root:
            host_root = Path(temp_root) / f"thala-m5-t0-{self.run_id}" / "host"
            raw = self.raw_inspect(host_root)
            raw["Mounts"][0].update(RW=True, Mode="ro")
            out = io.StringIO()
            with tempfile.TemporaryDirectory() as out_dir, \
                    contextlib.redirect_stdout(out):
                result = self.run_t0_cli_with_raw_inspect(raw, out_dir, host_root)
            self.assertNotEqual(result, 0, out.getvalue())
            self.assertIn("container inspection error", out.getvalue())


if __name__ == "__main__":
    unittest.main()
