"""驗收 SDK 2.0 的安裝、探索、判定與計時邊界。"""

from __future__ import annotations

import copy
import json
import os
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path
from unittest.mock import patch

from testpilot.api import API_VERSION, CaseValidationError, OutcomeUnknown

from thala_testpilot.plugin import Plugin
from thala_testpilot.process import Run, cargo_target, environment

ROOT = Path(__file__).resolve().parents[2]
CLI = Path(sys.executable).with_name("testpilot")


class PluginTests(unittest.TestCase):
    def setUp(self):
        self.plugin = Plugin()
        self.tmp = tempfile.TemporaryDirectory(dir="/tmp")
        self.addCleanup(self.tmp.cleanup)
        self.path = Path(self.tmp.name)
        (self.path / "results").mkdir()
        self.env = environment(self.path / "home")
        self.env["THALA_TESTPILOT_REPO"] = str(ROOT)

    def test_cases_are_packaged_and_well_formed(self):
        self.assertEqual(API_VERSION, "2.0")
        self.assertEqual(self.plugin.api_version, API_VERSION)
        cases = self.plugin.discover_cases()
        names = {c["id"] for c in cases}
        self.assertEqual(len(names), len(cases))
        self.assertSetEqual(
            names,
            {p.stem for p in (ROOT / "testpilot/thala_testpilot/cases").glob("*.yaml")},
        )
        self.assertTrue(
            {
                "gate-all",
                "gate-test",
                "test-workspace",
                "test-runtime-batches",
                "test-registry-order",
                "test-runtime-readers",
                "test-snapshot-digests",
                "test-snapshot-scans",
                "compare-snapshot-starts",
                "compare-snapshot-readers",
                "test-regressions-fault-gate",
                "measure-fault-exec",
                "test-regressions-rc",
                "test-regressions-rc-wall",
                "test-fault-gate-scripts",
                "test-rc-scripts",
                "report-test-clocks",
                "compare-test-coverage",
                "measure-jpv8-phases",
                "test-github-backoff",
                "test-github-backoff-deadline",
                "measure-github-backoff",
                "measure-github-refresh",
                "sample-monitor-cpu",
                "probe-sqlite-memory",
                "test-github-backoff-wall",
                "compare-dispatch-gates",
                "compare-job-history",
                "compare-workflow-cycles",
                "compare-tracked-paths",
                "test-host-audit",
                "test-ops-scripts",
                "compare-host-ops",
                "compare-host-manifest",
                "compare-provider-states",
                "test-throttle-suspension",
                "test-provider-throttle",
                "test-trial-gate",
                "test-stall-deadline",
                "test-stall-wall",
                "test-release-restore",
                "test-release-fixtures",
                "test-fixture-cleanup",
                "measure-build-storage",
                "probe-build-device",
                "probe-process-scope",
                "test-daemon-lib",
                "measure-daemon-intervals",
                "measure-daemon-memory",
                "test-daemon-fixtures",
                "test-daemon-services",
                "test-directory-inputs",
                "test-gate-cargo",
                "test-trial-sampler",
                "test-daemon-seeds",
                "test-harvest-recovery",
                "test-cleanup-flow",
                "test-wp14d-r4",
                "test-pair-run",
                "compare-fixture-threads",
                "test-fixture-main",
                "test-memory-fixtures",
                "test-scheduling-fixtures",
                "test-facts-fixtures",
                "test-lease-fixtures",
                "compare-sqlite-counters",
                "measure-workspace-cpu",
                "measure-monitor-open",
                "probe-snapshot-pages",
                "probe-readonly-open",
                "compare-cohort-interventions",
                "compare-capture-receipts",
                "compare-host-verdict",
                "test-host-verdict",
                "test-egress-capture",
                "test-capture-receipts",
                "probe-egress-cache",
                "compare-symbols-native",
                "compare-symbols-x86-64",
                "test-install-lock-writers",
                "test-install-lock-churn",
                "test-installer-clock",
                "test-installer-wall",
                "test-shutdown-clock",
                "test-shutdown-wall",
                "test-install-host",
                "compare-installer-processes",
                "test-installer-pid",
                "test-isolated-group",
                "test-process-tree",
                "test-installer-process",
                "test-installer-process-clock",
                "test-installer-probes",
                "release-native",
                "measure-egress-dense",
                "measure-egress-evidence",
                "compare-egress-frequent",
                "compare-egress-frequent-pinned",
                "measure-snapshot-tick",
                "measure-snapshot-cpu",
                "measure-egress-heap",
                "probe-ship-paths",
            }
            <= names
        )
        for case in cases:
            with self.subTest(case=case["id"]):
                self.plugin.validate_case(case)
        self.assertEqual(
            {
                f.name
                for f in (self.plugin.plugin_root / "probes").iterdir()
                if f.is_file()
            },
            {
                f.name
                for f in (ROOT / "testpilot/thala_testpilot/probes").iterdir()
                if f.is_file()
            },
        )

    def test_rejects_invalid_steps_and_missing_or_mistyped_thresholds(self):
        case = next(c for c in self.plugin.discover_cases() if c["id"] == "gate-test")
        for changes in (
            {"id": "../other"},
            {"timeout": 0},
            {"timeout": True},
            {"command": ["unknown"]},
        ):
            bad = copy.deepcopy(case)
            bad["steps"][0].update(changes)
            with self.assertRaises(CaseValidationError):
                self.plugin.validate_case(bad)
        for criteria in (
            [],
            [{"step": "run"}],
            [{"step": "run", "at_least": {"passed": "1"}}],
        ):
            with self.assertRaises(CaseValidationError):
                self.plugin.validate_case({**case, "pass_criteria": criteria})
        good = {"exit_code": 0, "gates": 1, "failed": 0, "passed": 1}
        for metrics in (good, good | {"passed": 0}, good | {"exit_code": False}, {}):
            result = {"steps": {"run": {"success": True, "metrics": metrics}}}
            self.assertIs(self.plugin.evaluate(dict(case), result), metrics is good)
        self.assertIs(self.plugin.evaluate(dict(case), {"steps": {}}), False)

    def test_local_and_linked_cargo_targets(self):
        first, second, shared = (
            self.path / name for name in ("first", "second", "shared")
        )
        first.mkdir()
        second.mkdir()
        shared.mkdir()
        with patch.dict(os.environ, {"THALA_TESTPILOT_TARGET": ""}):
            self.assertEqual(cargo_target(first), first / "target")
            for root in (first, second):
                (root / "target").symlink_to(shared, target_is_directory=True)
            self.assertNotEqual(cargo_target(first), cargo_target(second))
            alias = self.path / "alias"
            alias.symlink_to(first, target_is_directory=True)
            self.assertEqual(cargo_target(alias), cargo_target(first))
        with patch.dict(os.environ, {"THALA_TESTPILOT_TARGET": str(shared)}):
            self.assertTrue(cargo_target(first).is_relative_to(shared))
            self.assertNotEqual(cargo_target(first), cargo_target(second))

    def test_cargo_does_not_reuse_another_checkout_with_older_sources(self):
        with patch.dict(
            os.environ, {"THALA_TESTPILOT_TARGET": str(self.path / "builds")}
        ):
            for idx, name in enumerate(("left", "right")):
                repo = self.path / name
                (repo / "src").mkdir(parents=True)
                (repo / "Cargo.toml").write_text(
                    '[package]\nname="demo"\nversion="0.1.0"\nedition="2021"\n'
                )
                src = repo / "src/main.rs"
                src.write_text('fn main(){println!("' + name + '");}\n')
                timestamp = 1700000000 - idx
                os.utime(src, (timestamp, timestamp))
                work = self.path / ("run-" + name)
                run = Run(repo, work, work / "artifacts", 120)
                result = run.run("cargo", "run", "--offline", "--quiet")
                self.assertEqual(result.text().strip(), name)

    def test_process_scope_detects_a_mismatched_proc_mount(self):
        from thala_testpilot.workloads import process_scope

        proc = self.path / "proc"
        (proc / "1").mkdir(parents=True)
        (proc / "23" / "ns").mkdir(parents=True)
        (proc / "23" / "ns" / "pid").symlink_to("pid:[1234]")
        (proc / "self").symlink_to("23")
        (proc / "stat").touch()
        with (
            patch("os.sched_getaffinity", return_value={2, 6}),
            patch("os.getpid", return_value=23),
        ):
            info = process_scope(None, proc)
        self.assertTrue(info["same_pid"])
        self.assertEqual(info["visible_processes"], 2)
        self.assertEqual(info["pid_namespace"], "pid:[1234]")
        self.assertEqual(info["cpus"], [2, 6])
        self.assertEqual(info["cpu_count"], 2)
        with patch("os.getpid", return_value=113):
            self.assertFalse(process_scope(None, proc)["same_pid"])

    def test_build_device_offline_and_emergency_read_only(self):
        from thala_testpilot.workloads import device_status

        disk = self.path / "disk"
        device = disk / "device"
        part = disk / "disk1"
        device.mkdir(parents=True)
        part.mkdir()
        (part / "partition").write_text("1")
        (part / "dev").write_text("8:17")
        (part / "ro").write_text("0")
        (device / "state").write_text("live")
        (device / "ioerr_cnt").write_text("0x4")
        fs = self.path / "ext4" / part.name
        fs.mkdir(parents=True)
        (fs / "errors_count").write_text("19")
        mounts = "1 0 8:17 / / rw - ext4 /dev/disk1 rw"

        def read(info):
            return device_status(part, self.path / "ext4", info)

        self.assertTrue(read(mounts)["ready"])
        self.assertFalse(read(mounts.replace("8:17", "8:1"))["ready"])
        self.assertFalse(read(mounts.replace(" / rw ", " / ro "))["ready"])
        (part / "ro").write_text("1")
        self.assertFalse(read(mounts)["ready"])
        (part / "ro").write_text("0")
        (device / "state").write_text("running")
        self.assertTrue(read(mounts)["ready"])
        fault = read(mounts + ",emergency_ro")
        self.assertTrue(fault["emergency_ro"])
        self.assertFalse(fault["ready"])
        (device / "state").write_text("offline")
        fault = read(mounts)
        self.assertFalse(fault["ready"])
        self.assertEqual((fault["io_errors"], fault["ext4_errors"]), (4, 19))

    def test_build_storage_checks_real_cargo_output_and_free_space(self):
        from thala_testpilot.process import CheckFailed
        from thala_testpilot.workloads import build_storage

        with patch.dict(
            os.environ, {"THALA_TESTPILOT_TARGET": str(self.path / "builds")}
        ):
            run = Run(ROOT, self.path, self.path / "results", 120)
            result = build_storage(run)
            for key, path in (
                ("root", Path("/")),
                ("repo", ROOT),
                ("target", run.target),
                ("scratch", run.work),
                ("tmp", Path(run.env["TMPDIR"])),
            ):
                row = result["storage"][key]
                self.assertEqual(row["device"], path.stat().st_dev)
                self.assertGreater(row["total_bytes"], 0)
                self.assertLessEqual(0, row["available_bytes"])
                self.assertLessEqual(row["available_bytes"], row["total_bytes"])
            self.assertEqual(list(run.target.iterdir()), [])
            run.env["CARGO_TARGET_DIR"] = str(self.path / "different")
            with self.assertRaisesRegex(CheckFailed, "Cargo"):
                build_storage(run)

    def test_build_storage_detects_delayed_write_errors(self):
        from thala_testpilot.workloads import build_storage

        with patch.dict(
            os.environ, {"THALA_TESTPILOT_TARGET": str(self.path / "builds")}
        ):
            run = Run(ROOT, self.path, self.path / "results", 120)
            with (
                patch("os.fsync", side_effect=OSError("同步寫入失敗")),
                self.assertRaisesRegex(OSError, "同步寫入失敗"),
            ):
                build_storage(run)
            self.assertEqual(list(run.target.iterdir()), [])
            synced = []
            sync = os.fsync

            def check_write(fd):
                self.assertGreater(os.fstat(fd).st_size, 0)
                sync(fd)
                synced.append(os.fstat(fd).st_dev)

            with patch("os.fsync", side_effect=check_write):
                metrics = build_storage(run)
            self.assertEqual(
                synced,
                [
                    metrics["storage"][key]["device"]
                    for key in ("target", "scratch", "tmp")
                ],
            )
            self.assertEqual(list(run.target.iterdir()), [])

    def test_isolated_home_and_deadline(self):
        with patch.dict(
            os.environ,
            {
                "THALA_TEST_SKIP_WALL_CLOCK": "1",
                "THALA_BUILD_SOURCE_TREE": "invalid",
                "THALA_STATE_DIR": "invalid",
                "GH_TOKEN": "unused",
            },
        ):
            run = Run(ROOT, self.path, self.path / "artifacts", 60)
        self.assertNotEqual(run.env["HOME"], str(Path.home()))
        for key in (
            "THALA_TEST_SKIP_WALL_CLOCK",
            "THALA_BUILD_SOURCE_TREE",
            "THALA_STATE_DIR",
            "GH_TOKEN",
        ):
            self.assertNotIn(key, run.env)
        result = run.run(
            "python3",
            "-I",
            "-c",
            "import sys;print('first');print('second',file=sys.stderr)",
        )
        self.assertEqual(result.text(), "first\n")
        self.assertEqual(result.stderr.read_text(), "second\n")
        self.assertGreater(result.elapsed_ns, 0)
        self.assertGreater(result.peak_rss_kib, 0)
        self.assertEqual(run.run("false", require_success=False).exit_code, 1)
        with self.assertRaises(OutcomeUnknown):
            Run(ROOT, self.path, self.path / "timeout", 0.15).run("sleep", "10")

    def cli(self, *args, expected=0):
        proc = subprocess.run(
            [CLI, "--root", self.path / "results", *args],
            cwd=self.path,
            env=self.env,
            stdout=subprocess.PIPE,
            stderr=subprocess.STDOUT,
            timeout=600,
            check=False,
            text=True,
        )
        self.assertEqual(proc.returncode, expected, proc.stdout[-1000:])
        return proc.stdout

    def rows(self):
        files = [
            p
            for p in (self.path / "results").rglob("results.jsonl")
            if (p.parent / "run.json").is_file()
        ]
        return [json.loads(line) for f in files for line in f.read_text().splitlines()]

    def test_wheel_and_repeat(self):
        self.assertIn("thala", self.cli("list-plugins"))
        self.assertIn("gate-domain-deps", self.cli("list-cases", "thala"))
        self.cli("run", "thala", "--case", "gate-domain-deps", "--repeat", "2")
        self.assertEqual(
            sorted((r["round"], r["result"]) for r in self.rows()),
            [(1, "Pass"), (2, "Pass")],
        )
        metrics = [
            json.loads(p.read_text())
            for p in (self.path / "results").rglob("metrics.json")
        ]
        self.assertEqual(len(metrics), 2)
        tree = subprocess.check_output(
            ["git", "rev-parse", "HEAD^{tree}"],
            cwd=ROOT,
            env=self.env,
            timeout=10,
            text=True,
        )
        self.assertTrue(all(item["tree"] == tree.strip() for item in metrics))

    def test_missing_repo_is_environment_failure(self):
        self.env["THALA_TESTPILOT_REPO"] = str(self.path / "absent")
        self.cli("run", "thala", "--case", "gate-fmt", expected=1)
        self.assertEqual([r["result_type"] for r in self.rows()], ["FailEnv"])

    def test_failed_gate_is_reported_once(self):
        # 測試失敗回報本身，使用隔離的失敗命令，不改候選版任何案例。
        bad = self.path / "bad"
        (bad / "scripts").mkdir(parents=True)
        (bad / "crates/thala-daemon").mkdir(parents=True)
        (bad / "Cargo.lock").touch()
        (bad / "crates/thala-daemon/Cargo.toml").touch()
        (bad / "scripts/gates.sh").write_text("echo ALL_GATES_OK\nexit 7\n")
        for args in (
            ["init", "-q"],
            ["add", "."],
            [
                "-c",
                "user.name=Test",
                "-c",
                "user.email=test@example.invalid",
                "commit",
                "-qm",
                "test",
            ],
        ):
            subprocess.run(
                ["git", *args], cwd=bad, env=self.env, timeout=15, check=True
            )
        self.env["THALA_TESTPILOT_REPO"] = str(bad)
        self.cli("run", "thala", "--case", "gate-fmt", expected=1)
        self.assertEqual(
            [(r["result_type"], r["attempts_used"]) for r in self.rows()],
            [("FailTest", 1)],
        )


if __name__ == "__main__":
    unittest.main()
