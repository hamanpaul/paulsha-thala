"""工作區測試分批後仍要執行每個目標、保留失敗與文件測試。"""

import json
import os
from pathlib import Path
import subprocess
import time
from unittest.mock import patch

from scripts import run_workspace_tests as gate


def artifact(name, kind="test", test=True):
    return {
        "reason": "compiler-artifact",
        "executable": name,
        "profile": {"test": test},
        "target": {"name": name, "kind": [kind]},
    }


def test_each_workspace_target_is_selected_once():
    names = [f"case_{i}" for i in range(25)]
    targets = [artifact(name) for name in names] + [
        artifact("case_1"),  # 不同 crate 可以有同名目標，--workspace 會一次執行。
        artifact("lib", "lib"),
        artifact("cli", "bin"),
        artifact("helper", "bin", test=False),
        {"reason": "build-finished"},
    ]
    batches = gate.groups(targets, ["case_3", "missing", "case_3"])
    assert batches[:2] == [["--lib"], ["--bins"]]
    assert batches[2] == ["--test", "case_3"]
    assert batches[-1] == ["--doc"]
    selected = [name for args in batches[2:-1] for name in args[1::2]]
    assert sorted(selected) == sorted(names)
    assert gate.groups([artifact("new", "example"), *targets], []) == [[]]


def test_long_targets_get_their_own_batch_even_when_also_in_plan():
    names = ["lifecycle", "other", "wp7_r11_rulings", "wp12b_r6_rulings", "wp14d_r4_scripts"]
    batches = gate.groups([artifact(name) for name in names], ["wp7_r11_rulings"])
    assert batches[2] == ["--test", "wp7_r11_rulings"]
    assert sorted(batches[2:-1]) == sorted(["--test", name] for name in names)
    assert gate.groups([artifact("other")], []) == [
        ["--lib"], ["--bins"], ["--test", "other"], ["--doc"]
    ]


def test_slow_tail_starts_before_short_batches_without_duplicates():
    tail = ["m6_agy_quota", "trust", "wp5_periodic"]
    short = [f"case_{n}" for n in range(17)]
    names = [*short, *tail, "trust", "release"]
    batches = gate.groups([artifact(name) for name in names], ["release", "trust"])
    assert batches[2:4] == [["--test", "release"], ["--test", "trust"]]
    assert sorted(batches[4:6]) == [["--test", "m6_agy_quota"], ["--test", "wp5_periodic"]]
    assert sorted(name for batch in batches[6:-1] for name in batch[1::2]) == sorted(short)


def test_database_targets_remain_in_the_slow_queue_after_scripts():
    slow = ["release", "github_refresh", "m5_trial_gate", "m5_fault_gate_scripts", "m5_rc_scripts"]
    names = [*slow, "m5_egress_capture_scripts", "other"]
    batches = gate.groups([artifact(n) for n in names], slow)
    selected = [batch[1] for batch in batches[2:-1]]
    assert selected == ["release", "m5_fault_gate_scripts", "m5_rc_scripts",
                        "m5_egress_capture_scripts", "github_refresh", "m5_trial_gate", "other"]


def test_script_starts_early_and_installer_stays_in_the_full_suite():
    names = ["m5_pair_run_script", "c9_installer_process", "other", "github_refresh"]
    batches = gate.groups([artifact(name) for name in names], ["github_refresh"])
    assert batches[2:-1] == [
        ["--test", "m5_pair_run_script"],
        ["--test", "github_refresh"],
        ["--test", "c9_installer_process", "--test", "other"],
    ]


def test_parallel_batches_respect_cpu_affinity_and_limit(monkeypatch):
    monkeypatch.setattr(gate.sys, "platform", "linux")
    for cpus, batches in [(1, 1), (3, 1), (4, 2), (10, 6), (20, 12), (200, 12)]:
        monkeypatch.setattr(gate.os, "sched_getaffinity", lambda _, n=cpus: range(n), raising=False)
        assert gate.worker_count() == batches
    monkeypatch.setattr(gate.sys, "platform", "win32")
    assert gate.worker_count() == 1


def test_failed_batch_does_not_skip_later_targets(monkeypatch):
    monkeypatch.setattr(gate.sys, "platform", "linux")
    monkeypatch.setattr(gate.os, "sched_getaffinity", lambda _: range(8), raising=False)
    monkeypatch.setenv("RUST_TEST_THREADS", "4")
    cargo = ["cargo", "test", "--workspace", "--no-fail-fast"]
    build = subprocess.CompletedProcess([], 0, json.dumps(artifact("case")).encode())
    calls = []

    def execute(args, **kwargs):
        assert kwargs["env"]["RUST_TEST_THREADS"] == "4"
        calls.append(args)
        return 101 if "--lib" in args else 0

    with patch.object(subprocess, "run", return_value=build), patch.object(subprocess, "call", execute):
        assert gate.main(cargo) == 101
        assert [*cargo, "--bins"] in calls
        assert [*cargo, "--test", "case"] in calls
        assert [*cargo, "--doc"] in calls
        calls.clear()
        build.returncode = 101
        assert gate.main(cargo) == 101
        assert not calls


def test_no_plan_or_explicit_serial_run(monkeypatch, tmp_path):
    monkeypatch.chdir(tmp_path)
    assert gate.slow_tests() == []
    monkeypatch.setenv("RUST_TEST_THREADS", "1")
    cargo = ["cargo", "test", "--workspace", "--no-fail-fast"]
    with patch.object(subprocess, "call", return_value=101) as execute:
        assert gate.main(cargo) == 101
        execute.assert_called_once_with(cargo)


def test_all_reports_every_failure_and_restores_python_homes(tmp_path):
    def stub(name, body):
        tool = tmp_path / name
        tool.write_text("#!/bin/bash\n" + body)
        tool.chmod(0o755)

    stub("nproc", "echo 20")
    stub("cargo", """
case "$1" in
  fmt) exit 10 ;;
  test) exit 11 ;;
  check) exit 12 ;;
esac
""")
    stub("python3", """
[[ -d "$HOME" && "$PYTHONDONTWRITEBYTECODE" == 1 ]] || exit 8
printf '%s\n' "$HOME" >> homes
if [[ "$*" == "-IB docker/tests/wp4a2-regressions.py" ]]; then echo wp4a2; fi
[[ "${!#}" != "$FAIL_SUITE" ]]
""")
    for threads, failure in (
        ("1", "m5_fixture_gate_regressions.py"),
        ("4", "m5_fixture_gate_regressions.py"),
        ("4", "docker/tests/wp4a2-regressions.py"),
    ):
        result = subprocess.run(
            ["bash", Path(gate.__file__).with_name("gates.sh"), tmp_path, "all"],
            env=dict(os.environ, PATH=f"{tmp_path}:{os.environ['PATH']}",
                     HOME=str(tmp_path), RUST_TEST_THREADS=threads, FAIL_SUITE=failure),
            text=True, capture_output=True, timeout=30,
        )
        assert result.returncode == 1, result
        assert [line for line in result.stdout.splitlines() if line.startswith("GATE ")] == [
            "GATE fmt rc=10", "GATE clippy rc=0", "GATE test rc=11", "GATE python rc=1",
            "GATE windows rc=12", "GATE windows-clippy rc=0", "GATE domain-deps rc=0",
        ]
        assert result.stdout.endswith("GATES_FAILED\n")
        homes = tmp_path / "homes"
        paths = homes.read_text().splitlines()
        assert result.stdout.splitlines().count("wp4a2") == 1
        assert len(paths) == len(set(paths)) == 7
        assert all(not Path(path).exists() for path in paths)
        homes.unlink()


def test_linux_ci_passes_pretty_only_to_libtest(monkeypatch):
    monkeypatch.setattr(gate.sys, "platform", "linux")
    monkeypatch.setattr(gate.os, "sched_getaffinity", lambda _: range(4), raising=False)
    monkeypatch.delenv("RUST_TEST_THREADS", raising=False)
    cargo = ["cargo", "test", "-p", "thala-daemon", "--features", "test-support", "--no-fail-fast"]
    harness = ["--", "--format", "pretty"]
    build = subprocess.CompletedProcess([], 0, json.dumps(artifact("case")).encode())
    with patch.object(subprocess, "run", return_value=build) as compile_tests, \
            patch.object(subprocess, "call", return_value=0) as execute:
        assert gate.main(cargo + harness) == 0
        assert compile_tests.call_args.args[0] == [*cargo, "--no-run", "--message-format=json-render-diagnostics"]
        assert sorted(call.args[0] for call in execute.call_args_list) == sorted(
            [*cargo, *batch, *harness] for batch in (["--lib"], ["--bins"], ["--test", "case"], ["--doc"])
        )


def test_gate_keeps_stricter_umask_for_permission_fixtures(tmp_path):
    cargo = tmp_path / "cargo"
    cargo.write_text("#!/bin/bash\numask\n")
    cargo.chmod(0o755)
    for initial, expected in (("0002", "0022"), ("0077", "0077")):
        result = subprocess.run(
            ["bash", "-c", 'umask "$1"; bash "$2" "$3" test', "gate",
             initial, Path(gate.__file__).with_name("gates.sh"), tmp_path],
            env=dict(os.environ, PATH=f"{tmp_path}:{os.environ['PATH']}", HOME=str(tmp_path)),
            text=True, capture_output=True, check=True,
        )
        assert expected in result.stdout.splitlines()


def test_regression_workers_keep_serial_mode_and_follow_cpu_affinity(monkeypatch):
    from scripts import run_regressions

    monkeypatch.delenv("RUST_TEST_THREADS", raising=False)
    monkeypatch.setattr(run_regressions.sys, "platform", "linux")
    for cpus, workers in [(1, 1), (7, 1), (8, 4), (13, 6), (16, 8), (64, 8)]:
        monkeypatch.setattr(run_regressions.os, "sched_getaffinity", lambda _, n=cpus: range(n), raising=False)
        assert run_regressions.worker_count() == workers
    monkeypatch.setenv("RUST_TEST_THREADS", "1")
    assert run_regressions.worker_count() == 1
    monkeypatch.delenv("RUST_TEST_THREADS")
    monkeypatch.setattr(run_regressions.sys, "platform", "win32")
    assert run_regressions.worker_count() == 1


def test_scenario_groups_start_early_without_consuming_cases():
    import unittest
    from scripts import run_regressions

    class Scenarios(unittest.TestCase):
        SCENARIOS = ("a", "b", "c")

        def test_loop(self):
            pass

    class Simple(unittest.TestCase):
        def test_a(self):
            pass

        def test_b(self):
            pass

    groups = [unittest.defaultTestLoader.loadTestsFromTestCase(t) for t in (Simple, Scenarios)]
    original = [list(group) for group in groups]
    assert sorted(groups, key=run_regressions.group_cost, reverse=True) == groups[::-1]
    assert [list(group) for group in groups] == original


def test_parallel_regression_methods_run_once_and_keep_other_classes_together():
    import unittest
    from scripts import run_regressions

    class Independent(unittest.TestCase):
        PARALLEL_METHODS = True

        def test_first(self):
            pass

        def test_second(self):
            pass

    class Together(Independent):
        @classmethod
        def setUpClass(cls):
            pass

    groups = [unittest.defaultTestLoader.loadTestsFromTestCase(t) for t in (Independent, Together)]
    first, second = groups[0]
    assert list(run_regressions.regression_groups(groups)) == [(first,), (second,), groups[1]]


def test_regression_classes_keep_all_cases_and_failures(tmp_path):
    script = tmp_path / "example.py"
    script.write_text("""
import os
import unittest

class First(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        print("first-home", os.environ["HOME"])

    def test_fail(self):
        self.fail("expected failure")

    def test_next(self):
        print("next case")

class Second(unittest.TestCase):
    def test_last(self):
        print("second-home", os.environ["HOME"])

if __name__ == "__main__":
    unittest.main()
""", encoding="utf-8")
    runner = Path(gate.__file__).with_name("run_regressions.py")
    for threads in ("1", "4"):
        result = subprocess.run(
            [gate.sys.executable, "-I", runner, script],
            env=dict(os.environ, HOME=str(tmp_path), RUST_TEST_THREADS=threads),
            text=True, capture_output=True, timeout=30,
        )
        assert result.returncode == 1, result
        assert "AssertionError: expected failure" in result.stderr
        lines = (result.stdout + result.stderr).splitlines()
        assert lines.count("next case") == 1
        homes = [line.split(" ", 1)[1] for line in lines if line.startswith(("first-home ", "second-home "))]
        if threads == "4" and gate.sys.platform == "linux" and len(os.sched_getaffinity(0)) >= 8:
            assert len(homes) == len(set(homes)) == 2
            assert not any(Path(home).exists() for home in homes)
        else:
            assert homes == [str(tmp_path)] * 2


def test_default_batch_threads_follow_worker_limit(monkeypatch):
    monkeypatch.delenv("RUST_TEST_THREADS", raising=False)
    monkeypatch.setattr(gate, "slow_tests", lambda: [])
    build = subprocess.CompletedProcess([], 0, json.dumps(artifact("case")).encode())
    for workers, lib_threads, other_threads in [(2, "2", "2"), (6, "6", "3"), (12, "10", "3")]:
        monkeypatch.setattr(gate, "worker_count", lambda n=workers: n)
        with patch.object(subprocess, "run", return_value=build), \
                patch.object(subprocess, "call", return_value=0) as execute:
            assert gate.main(["cargo", "test"]) == 0
            threads = {call.args[0][2]: call.kwargs["env"]["RUST_TEST_THREADS"]
                       for call in execute.call_args_list}
            assert threads == {"--lib": lib_threads, "--bins": other_threads,
                               "--test": other_threads, "--doc": other_threads}
    assert "RUST_TEST_THREADS" not in os.environ


def test_release_can_run_independent_databases_together(monkeypatch):
    monkeypatch.setattr(gate, "slow_tests", lambda: ["release"])
    out = b"\n".join(json.dumps(artifact(name)).encode() for name in ["release", "other"])
    build = subprocess.CompletedProcess([], 0, out)
    for workers, explicit, expected in [(12, None, "6"), (4, None, "4"), (12, "2", "2")]:
        monkeypatch.setattr(gate, "worker_count", lambda n=workers: n)
        if explicit:
            monkeypatch.setenv("RUST_TEST_THREADS", explicit)
        else:
            monkeypatch.delenv("RUST_TEST_THREADS", raising=False)
        with patch.object(subprocess, "run", return_value=build), \
                patch.object(subprocess, "call", return_value=0) as execute:
            assert gate.main(["cargo", "test", "--workspace", "--no-fail-fast"]) == 0
            batches = [(call.args[0][4:], call.kwargs["env"]["RUST_TEST_THREADS"])
                       for call in execute.call_args_list if "--test" in call.args[0]]
        assert sorted(batches) == [(["--test", "other"], explicit or "3"),
                                   (["--test", "release"], expected)]


def test_github_monitor_timing_runs_after_every_other_batch(monkeypatch):
    monkeypatch.delenv("RUST_TEST_THREADS", raising=False)
    monkeypatch.setattr(gate, "slow_tests", lambda: ["github_refresh"])
    monkeypatch.setattr(gate, "worker_count", lambda: 4)
    artifacts = "\n".join(json.dumps(artifact(name)) for name in ["other", "github_refresh"])
    build = subprocess.CompletedProcess([], 0, artifacts.encode())
    events = []

    def execute(args, **_):
        batch = args[2:]
        events.append(("start", batch))
        time.sleep(0.05)
        events.append(("end", batch))
        return 101 if "github_refresh" in batch else 0

    with patch.object(subprocess, "run", return_value=build), patch.object(subprocess, "call", execute):
        assert gate.main(["cargo", "test"]) == 101
    alone = ["--test", "github_refresh"]
    assert events[-2:] == [("start", alone), ("end", alone)]
    assert sorted(batch for kind, batch in events if kind == "end") == sorted(
        [["--lib"], ["--bins"], ["--test", "other"], ["--doc"], alone]
    )


def test_github_monitor_timing_limits_only_its_own_batch(monkeypatch):
    monkeypatch.setattr(gate, "slow_tests", lambda: ["github_refresh"])
    monkeypatch.setattr(gate, "worker_count", lambda: 12)
    artifacts = "\n".join(json.dumps(artifact(name)) for name in ["other", "github_refresh"])
    build = subprocess.CompletedProcess([], 0, artifacts.encode())
    for explicit in (None, "4"):
        if explicit:
            monkeypatch.setenv("RUST_TEST_THREADS", explicit)
        else:
            monkeypatch.delenv("RUST_TEST_THREADS", raising=False)
        with patch.object(subprocess, "run", return_value=build), \
                patch.object(subprocess, "call", return_value=0) as execute:
            assert gate.main(["cargo", "test"]) == 0
        batches = [(call.args[0][2:], call.kwargs["env"]["RUST_TEST_THREADS"])
                   for call in execute.call_args_list if "--test" in call.args[0]]
        assert sorted(batches) == [(["--test", "github_refresh"], explicit or "2"),
                                   (["--test", "other"], explicit or "3")]
