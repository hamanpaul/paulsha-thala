"""成對量測需正確排除子程序摘要，保留失敗證據。"""

from __future__ import annotations

import json
import tempfile
import unittest
from collections import Counter
from pathlib import Path
from unittest.mock import Mock, patch

from thala_testpilot.ci import python_checks, successful_programs
from thala_testpilot.compare import BASE, baseline, paired
from thala_testpilot.inventory import (
    compare_inventory,
    daemon_lib,
    executable_costs,
    lib_test_child,
    observed_intervals,
    reports,
    summary,
    workspace_cpu,
)
from thala_testpilot.process import CheckFailed, Run, Sample
from thala_testpilot.workloads import forge_phases, forge_suite


class ForgeTimingTests(unittest.TestCase):
    def test_complete_forge_timings_require_correct_case_and_order_within_each(self):
        def section(name, count, measured=14_000_000):
            rows = [["setup", 4, None], ["baseline", 30_000_000, 4_000_000]]
            rows += [
                ["response", 8, None],
                ["monitor", 50_000_000, measured],
                ["claims", 13, None],
                ["deadline", 5, None],
            ] * count
            return f"---- c6_subset_{name} stdout ----\nforge_timings_ns={json.dumps(rows)}\n"

        a = section("github_403_backoff_monitor_responsive", 3)
        b = section("github_429_waits_only_dependent_claim", 1)
        c = section("malformed_pr_observation_isolated", 1)
        self.assertEqual(forge_suite(c + a + b)["phases"], 26)
        for bad in (
            a + b,
            a + a + b + c,
            a + c + c,
            a + b + section("malformed_pr_observation_isolated", 1, 40_000_000),
            a + b + c + "forge_timings_ns=[]",
        ):
            with self.assertRaises(CheckFailed):
                forge_suite(bad)

    def test_forge_phases_require_all_three_deadlines_and_p95(self):
        def capture(data):
            return "forge_timings_ns=" + json.dumps(data) + "\n"

        one = [
            ["response", 12, None],
            ["monitor", 110_000_000, 100_000_000],
            ["claims", 11, None],
            ["deadline", 3, None],
        ]
        rows = [["setup", 4, None], ["baseline", 60_000_000, 50_000_000]] + one * 3
        text = capture(rows)
        metrics = forge_phases(text)
        self.assertEqual(metrics["phase_ns"]["deadline"], [3] * 3)
        self.assertEqual(metrics["monitor_p95_ns"], [50_000_000] + [100_000_000] * 3)
        for bad in (
            "",
            text * 2,
            "forge_timings_ns=[",
            capture([[]]),
            capture(rows[:-1]),
            capture(rows[:1] + [["baseline", 60_000_000, 49_000_000]] + rows[2:]),
            capture(rows[:-1] + [["deadline", -1, None]]),
        ):
            with self.assertRaises(CheckFailed):
                forge_phases(bad)


def commit_state(run):
    run.run("git", "add", "state")
    run.run(
        "git",
        "-c",
        "user.name=Test",
        "-c",
        "user.email=test@example.invalid",
        "commit",
        "--quiet",
        "-m",
        "test",
    )


class IntervalTests(unittest.TestCase):
    def test_only_count_the_current_library_test_child(self):
        with tempfile.TemporaryDirectory() as root:
            proc = Path(root)
            exe = proc / "daemon-lib"
            exe.touch()
            for pid in (1, 2):
                task = proc / str(pid) / "task" / str(pid)
                task.mkdir(parents=True)
                (task / "children").write_text(f"{pid + 1} ")
            (proc / "3").mkdir()
            (proc / "3" / "exe").symlink_to(exe)
            self.assertEqual(lib_test_child(1, exe, proc), 3)
            self.assertIsNone(lib_test_child(1, proc / "3", proc))
            for children in ("", "3 4 "):
                (task / "children").write_text(children)
                self.assertIsNone(lib_test_child(1, exe, proc))

    def test_exec_counts_only_comm_exec_and_rejects_lost_events(self):
        lines = [
            "0.001: PERF_RECORD_COMM exec: sh:123/123",
            "0.002: PERF_RECORD_COMM exec: sh:456/456",
            "0.003: PERF_RECORD_COMM exec: git:123/123",
            "0.004: PERF_RECORD_COMM: worker:123/123",
            "0.005: PERF_RECORD_EXIT(123:123):(12:12)",
        ]
        self.assertEqual(
            successful_programs(lines),
            {"execs": 3, "programs": {"sh": 2, "git": 1}},
        )
        with self.assertRaises(CheckFailed):
            successful_programs(lines[3:])
        with self.assertRaises(CheckFailed):
            successful_programs([*lines, "0.006: PERF_RECORD_LOST 32"])

    def test_rc_clock_only_changes_the_child_environment(self):
        for name, wall in (("rc", "0"), ("rc-wall", "1"), ("fault_gate", None)):
            with self.subTest(name=name):
                run = Mock(root=Path("repo"))
                run.run.return_value.text.return_value = "Ran 79 tests in 11s"
                run.run.return_value.metrics.return_value = {}
                self.assertEqual(python_checks(run, name)["python_tests"], 79)
                args, kwargs = run.run.call_args
                script = (
                    "m5_rc_regressions.py" if wall else "m5_fault_gate_regressions.py"
                )
                self.assertEqual(
                    args,
                    (
                        "python3",
                        "-I",
                        "scripts/run_regressions.py",
                        run.root / "docker/tests" / script,
                    ),
                )
                self.assertEqual(kwargs["env"].get("THALA_TEST_RC_WALL_CLOCK"), wall)

    def test_daemon_lib_builds_the_harness_before_either_run(self):
        for mode in ("all", "intervals", "memory"):
            with self.subTest(mode=mode):
                command = Mock()
                command.side_effect = CheckFailed("build")
                with self.assertRaisesRegex(CheckFailed, "build"):
                    daemon_lib(Mock(spec=Run, run=command), mode)
                command.assert_called_once()
                self.assertEqual(
                    command.call_args.args[:4], ("cargo", "build", "--profile", "test")
                )
                self.assertIn("thala-fake-harness", command.call_args.args)

    def test_uses_complete_lines_and_excludes_ignored(self):
        header = b"prefix\nrunning 4 tests\n"
        first = header + b"test foo ... ok\n"
        skip = first + b"test skip ... ignored, root only\n"
        full = skip + "test x::乙 ... ok\ntest x::丙 ... ok\n".encode()
        samples = [
            (len(header), 9),
            (len(first) - 1, 14),
            (len(first), 17),
            (len(skip), 19),
            (len(full), 23),
        ]
        self.assertEqual(
            observed_intervals(full, samples), [["foo", 8], ["x::乙", 4], ["x::丙", 0]]
        )

    def test_child_summaries_stay_in_the_parent_interval(self):
        head = b"running 1 test\ntest parent ... \n"
        child = b"running 1 test\ntest helper ... ok\ntest result: ok. 1 passed\n"
        body = head + child * 2
        self.assertEqual(
            observed_intervals(
                body + b"ok\n", [(len(head), 1), (len(body), 9), (len(body) + 3, 13)]
            ),
            [["parent", 12]],
        )

    def test_failed_intervals_keep_the_exit_code_and_child_output(self):
        with tempfile.TemporaryDirectory() as tmp:
            out = Path(tmp)
            path = out / "004.out"
            path.write_text(
                "     Running unittests src/lib.rs (target/debug/deps/thala_daemon)\n"
                "running 4 tests\ntest bad ... FAILED\ntest skip ... ignored\n"
                "test parent ... \nrunning 1 test\ntest child ... FAILED\n"
                "test result: FAILED. 0 passed; 1 failed; 0 ignored; 0 measured; 0 filtered out;\n"
                "FAILED\ntest last ... ok\n"
                "test result: FAILED. 1 passed; 2 failed; 1 ignored; 0 measured; 0 filtered out;\n"
            )
            run = Mock(out=out, next_stdout=path)
            run.run.return_value = Sample(101, 10, 0, 0, 1, path, out / "004.err")
            with patch("thala_testpilot.inventory.fake_harness"):
                result = daemon_lib(run, "intervals")
            self.assertFalse(run.run.call_args.kwargs["require_success"])
            self.assertEqual((result["exit_code"], result["failed"]), (101, 2))
            self.assertEqual(result["timed"], 1)
            self.assertEqual(
                json.loads((out / "intervals.json").read_text()), [["last", 0]]
            )
            self.assertEqual(result["failed_ns"], [["bad", 0], ["parent", 0]])

    def test_missing_or_truncated_output_is_not_a_valid_timing(self):
        for data, available in [
            (b"test foo ... ok\n", 100),
            (b"running 2 tests\ntest foo ... ok\n", 100),
            (b"running 1 test\ntest foo ... ok\n", 16),
        ]:
            with self.subTest(data=data), self.assertRaises(CheckFailed):
                observed_intervals(data, [(available, 1)])


class BaselineTests(unittest.TestCase):
    def setUp(self):
        temp = tempfile.TemporaryDirectory(dir="/tmp")
        self.addCleanup(temp.cleanup)
        self.path = Path(temp.name)
        self.run_ctx = Run(self.path, self.path / "work", self.path / "out", 30)

    def test_checkout_state_detects_changes_without_moving_head(self):
        from thala_testpilot.plugin import checkout_state

        repo = self.path / "checkout"
        repo.mkdir()
        run = Run(repo, self.path / "scratch", self.path / "artifacts", 30)
        run.run("git", "init", "--quiet")
        source = repo / "state"
        source.write_text("a")
        commit_state(run)
        identity, clean = checkout_state(run)
        self.assertTrue(clean)
        extra = repo / "extra"
        extra.touch()
        self.assertEqual(checkout_state(run), (identity, False))
        extra.unlink()
        source.write_text("b")
        self.assertEqual(checkout_state(run), (identity, False))
        run.run("git", "add", "state")
        self.assertEqual(checkout_state(run), (identity, False))
        commit_state(run)
        new, clean = checkout_state(run)
        self.assertTrue(clean)
        self.assertNotEqual(identity, new)

    def test_local_git_revision_does_not_modify_checkout(self):
        run = self.run_ctx
        run.run("git", "init", "--quiet")
        source = self.path / "state"
        source.write_text("baseline")
        commit_state(run)
        rev = run.run("git", "rev-parse", "HEAD").text().strip()
        source.write_text("candidate")
        with patch.dict("os.environ", THALA_TESTPILOT_BASE=rev):
            before, sha = baseline(run)
            other = Run(self.path, self.path / "scratch", self.path / "second", 30)
            reused, _ = baseline(other)
            self.assertEqual(before.root, reused.root)
            self.assertNotEqual(before.work, reused.work)
            isolated, _ = baseline(other, isolated=True)
            self.assertNotEqual(isolated.root, before.root)
            self.assertTrue(isolated.root.is_relative_to(other.work))
            self.assertTrue((isolated.root / "target").samefile(isolated.target))
            self.assertFalse((before.root / "target").exists())
            self.assertNotEqual(isolated.target, other.target)
            self.assertFalse((other.root / "target").is_symlink())
            original = (before.root / "state").read_text()
            (before.root / "state").write_text("modified")
            with self.assertRaises(CheckFailed):
                baseline(run)
            (before.root / "state").write_text(original)
        self.assertEqual(sha, rev)
        self.assertEqual((before.root / "state").read_text(), "baseline")
        self.assertEqual(source.read_text(), "candidate")
        self.assertNotEqual(before.env["HOME"], run.env["HOME"])
        self.assertNotEqual(before.target, run.target)
        self.assertTrue(before.target.is_relative_to(run.target))
        with (
            patch.dict("os.environ", THALA_TESTPILOT_BASE=BASE + "^"),
            self.assertRaises(CheckFailed),
        ):
            baseline(run)

    def test_workspace_cpu_tracks_each_harness_and_excludes_docs(self):
        def entry(exe):
            return (
                f"     Running tests/case.rs (target/debug/deps/{exe})\n"
                "test result: ok. 1 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.04s\n"
            )

        a = "case-1122334455667788"
        b = "case-8877665544332211"
        data = (
            entry(a)
            + entry(b)
            + entry(a)
            + "   Doc-tests crate\n"
            + "test result: ok. 0 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.00s\n"
        )
        once = f"0.05|0.02|0.01|1560|0|/tmp/fake dir/{a}\n"
        longest = f"0.04|0.01|0.03|840|0|/tmp/work/{b}\n"
        result = executable_costs(data, once * 2 + longest)
        self.assertEqual([row["executable"] for row in result], [b, a, a])
        self.assertEqual([row["cpu_s"] for row in result], [0.04, 0.03, 0.03])
        self.assertEqual(result[1]["peak_kib"], 1560)
        for bad in [
            "",
            once + longest,
            once * 3,
            once * 2 + longest * 2,
            once * 2 + longest.replace("|0|", "|1|"),
            once * 2 + longest.replace("0.04", "nan"),
            "truncated",
        ]:
            with self.subTest(log=bad), self.assertRaises(CheckFailed):
                executable_costs(data, bad)

    def test_workspace_cpu_keeps_partial_timings_on_gate_failure(self):
        run = Mock(work=self.path, out=self.path / "test results", env={})
        run.out.mkdir()
        run.run.return_value.text.return_value = "host: aarch64-unknown-linux-gnu\n"
        key = "CARGO_TARGET_AARCH64_UNKNOWN_LINUX_GNU_RUNNER"

        def fail(ctx, env):
            self.assertIs(ctx, run)
            self.assertTrue(
                env[key].startswith(f"/usr/bin/env -u {key} /usr/bin/time ")
            )
            (ctx.work / "workspace.time").write_text("0.11|0.01|0.01|0|101|failure\n")
            raise CheckFailed("gate failed")

        with (
            patch("thala_testpilot.inventory.test_gate", side_effect=fail),
            self.assertRaisesRegex(CheckFailed, "gate failed"),
        ):
            workspace_cpu(run)
        self.assertIn("|101|", (run.out / "executables.time").read_text())
        self.assertFalse((run.out / "executables.json").exists())
        run.env[key] = "existing"
        with self.assertRaisesRegex(CheckFailed, "本機測試"):
            workspace_cpu(run)

    def test_nested_summary(self):
        output = self.path / "out.log"
        output.write_text(
            "     Running tests/ok.rs (target/debug/deps/ok-1122334455667788)\n"
            "test result: ok. 1 passed; 0 failed; 0 ignored; 0 measured; 1 filtered out; finished in 0.01s\n"
            "test result: ok. 2 passed; 0 failed; 1 ignored; 0 measured; 0 filtered out; finished in 0.03s\n"
            "   Doc-tests thala\n"
            "test result: ok. 0 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.00s\n"
            "GATE test rc=0\n"
        )
        result = summary(Sample(0, 23, 1.0, 0.5, 3000, output, output))
        self.assertEqual(
            (result["passed"], result["ignored"], result["gates"]), (2, 1, 1)
        )
        self.assertEqual(
            result["target_seconds"], [["ok", 0.03], ["Doc-tests thala", 0]]
        )
        with self.assertRaises(CheckFailed):
            list(reports("   Doc-tests thala\n"))

    def test_target_times_keep_repeats_without_creating_times_for_missing_data(self):
        output = self.path / "mixed.log"
        line = "     Running tests/a.rs (target/debug/deps/a-0123456789abcdef)\n"
        status = "test result: ok. 1 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out;"
        output.write_text(
            "".join(
                f"{line}{status}{suffix}\n"
                for suffix in (" finished in 0.76s", "", " finished in 31.12s")
            )
        )
        result = summary(Sample(0, 123, 1.0, 0.5, 3000, output, output))
        self.assertEqual(result["passed"], 3)
        self.assertEqual(result["target_seconds"], [["a", 31.12], ["a", 0.76]])

    def test_moved_to_ignored_and_duplicate(self):
        def counts(times, skipped):
            return {
                "targets": Counter(x=1),
                "tests": Counter(case=times),
                "ignored": Counter(case=skipped),
            }, {"elapsed_ns": 100, "passed": times - skipped, "ignored": skipped}

        with patch(
            "thala_testpilot.inventory.inventory",
            side_effect=[counts(2, 0), counts(1, 1)],
        ):
            result = compare_inventory(self.run_ctx, self.run_ctx)
        self.assertEqual(result["tests_removed"], 1)
        self.assertEqual(result["active_removed"], 2)
        self.assertEqual(result["ignored_added"], 1)

    def test_inconsistent_result_keeps_both_outputs(self):
        run = self.run_ctx
        a = {"elapsed_ns": 1000, "peak_rss_kib": 9000, "exit_code": 0, "sha256": "a"}
        b = {"elapsed_ns": 400, "peak_rss_kib": 3000, "exit_code": 0, "sha256": "b"}
        with self.assertRaises(CheckFailed):
            paired(run, {}, a, b)
        pair = json.loads((run.out / "pair.json").read_text())
        self.assertEqual(pair, {"before": a, "after": b})
        result = paired(run, {}, a, b | {"sha256": "a"})
        self.assertEqual(result["time_ratio"], 2.5)
        self.assertEqual(result["rss_ratio"], 3)
        self.assertEqual(result["equal_fields"], 2)
