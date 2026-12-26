"""工作區測試分批後仍要執行每個目標、保留失敗與文件測試。"""

import json
import subprocess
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
