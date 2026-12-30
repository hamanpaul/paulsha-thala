#![cfg(feature = "test-support")]

mod common;

use std::collections::BTreeMap;
use std::fs;
use std::path::Path;
use std::path::PathBuf;

use thala_domain::agent::GateRunnerKind;
use thala_domain::digest::Digest;
use thala_domain::gate::GateIdentity;
use thala_domain::job::LaunchKind;
use thala_domain::persona::Persona;

#[test]
fn m7_large_baseline_gate_and_wrapper_verify_the_same_checkout() {
    use thala_domain::agent::{actual_build_from_location, BuildInputKind};
    let runtime = common::TestRuntime::new().unwrap();
    let mut config = common::daemon_config(&runtime).unwrap();
    config.toolchain_executables.insert(
        "python3".into(),
        common::required_python().to_string_lossy().into_owned(),
    );
    let root = &runtime.repo_dir;
    fs::write(root.join("sample.py"), "VALUE = 1\n").unwrap();
    fs::write(
        root.join("check.py"),
        "import sample\nassert sample.VALUE == 1\n",
    )
    .unwrap();
    runtime.git_fixture(&["add", "."]).unwrap();
    runtime
        .git_fixture(&["commit", "--quiet", "-m", "gate"])
        .unwrap();
    let git = Path::new(&config.toolchain_executables["git"]);
    let (mut launch, dir, baseline) =
        worktree_exec_launch(&runtime, root, "check.py", "package=sample", git);
    launch.build_input = Some(BuildInputKind::CurrentCandidate);
    // 用合法的 JSON 空白擴大檔案，保留實際 checkout 與 launch 的相同 digest。
    let mut bytes = serde_json::to_vec(&baseline).unwrap();
    bytes.resize(thala_daemon::envelope_io::MAX_ENVELOPE_BYTES + 1, b' ');
    fs::write(dir.join("baseline.json"), bytes).unwrap();
    let path = common::write_launch(&dir, &launch).unwrap();
    let terminal = common::run_wrapper(&path, &config).unwrap();
    assert_eq!(
        terminal.exit_code,
        Some(0),
        "{}",
        common::gate_diagnostics(&dir)
    );
    let facts = terminal.build_location.unwrap();
    assert_eq!(facts.artifacts_verified, Some(true));
    assert!(actual_build_from_location(&facts).is_some(), "{facts:?}");
}

#[test]
fn c4_1302_cargo_test_args_forwarded_only_ignored_failure() {
    let (build, test) = thala_daemon::gate_runner::split_cargo_test_args(
        "cargo test -p fixture --tests -- --ignored",
    )
    .unwrap();
    assert_eq!(build, ["-p", "fixture", "--tests"]);
    assert_eq!(test, ["--ignored"]);
}

#[test]
fn c4_1302_split_cargo_test_args_rejects_unfaithful_commands() {
    for command in [
        "cargo test -p fixture",
        "cargo test --doc",
        "cargo test --tests -- --list",
        "cargo test --tests --target-dir x",
        "cargo test --tests; echo bad",
        "RUST_LOG=1 cargo test --tests",
        "cargo test --tests -- --format json",
        "cargo test --tests -j 0",
        "cargo test --tests --jobs 0",
        "cargo test --tests --jobs nope",
    ] {
        assert!(
            thala_daemon::gate_runner::split_cargo_test_args(command).is_err(),
            "unexpectedly accepted {command:?}"
        );
    }
}

#[cfg(unix)]
#[test]
fn c4_cargo_zero_exit_with_failed_build_finished_is_rejected() {
    use std::os::unix::fs::PermissionsExt;

    let runtime = common::TestRuntime::new().unwrap();
    let worktree = runtime.repo_dir.clone();
    let git = common::find_executable("git").expect("git is available for TestRuntime");
    let (mut launch, runtime_dir, _) =
        worktree_exec_launch(&runtime, &worktree, "cargo test --tests", "", &git);
    launch.kind = LaunchKind::Gate {
        gate: GateIdentity(Digest::of(&"failed-build-finished")),
        command: "cargo test --tests".into(),
        required_environment: String::new(),
        runner: Some(GateRunnerKind::CargoTest),
    };
    let python = common::required_python();
    let fake_cargo = runtime.root.path().join("fake-cargo");
    fs::write(
        &fake_cargo,
        format!(
            "#!{}\nimport json\nprint(json.dumps({{'reason':'build-finished','success':False}}))\n",
            python.display()
        ),
    )
    .unwrap();
    fs::set_permissions(&fake_cargo, fs::Permissions::from_mode(0o755)).unwrap();
    let mut config = common::daemon_config(&runtime).unwrap();
    config
        .toolchain_executables
        .insert("cargo".into(), fake_cargo.to_string_lossy().into_owned());

    let (exit, timed_out, artifacts, build_succeeded, verified, _) =
        common::run_gate(&launch, &config, &runtime_dir).unwrap();
    assert_eq!(exit, Some(101));
    assert!(!timed_out);
    assert_eq!(artifacts, Some(Vec::new()));
    assert_eq!(build_succeeded, Some(false));
    assert_eq!(verified, Some(true));
}

#[cfg(unix)]
#[test]
fn b4_cargo_no_fail_fast_keeps_failure_exit_and_accumulates_timeout() {
    use std::os::unix::fs::PermissionsExt;

    for (case, scripts, expected_exit, expected_timeout) in [
        (
            "failure-before-timeout",
            vec!["#!/bin/sh\nexit 1\n", "#!/bin/sh\nsleep 30\n"],
            Some(1),
            true,
        ),
        (
            "signal-is-not-timeout",
            vec!["#!/bin/sh\nkill -TERM $$\n"],
            None,
            false,
        ),
    ] {
        let runtime = common::TestRuntime::new().unwrap();
        let worktree = runtime.repo_dir.clone();
        let git = common::find_executable("git").expect("git is available for TestRuntime");
        let command = if case == "failure-before-timeout" {
            "cargo test --tests --no-fail-fast"
        } else {
            "cargo test --tests"
        };
        let (mut launch, runtime_dir, _) =
            worktree_exec_launch(&runtime, &worktree, command, "", &git);
        launch.kind = LaunchKind::Gate {
            gate: GateIdentity(Digest::of(&case)),
            command: command.into(),
            required_environment: String::new(),
            runner: Some(GateRunnerKind::CargoTest),
        };
        launch.build_input = Some(thala_domain::agent::BuildInputKind::CurrentCandidate);
        let artifacts = scripts
            .iter()
            .enumerate()
            .map(|(index, _)| {
                worktree
                    .join("target/debug/deps")
                    .join(format!("{index}-fixture"))
                    .to_string_lossy()
                    .into_owned()
            })
            .collect::<Vec<_>>();
        let python = common::required_python();
        let fake_cargo = runtime.root.path().join("fake-cargo");
        let paths_json = serde_json::to_string(&artifacts).unwrap();
        let paths_literal = serde_json::to_string(&paths_json).unwrap();
        let scripts_json = serde_json::to_string(&scripts).unwrap();
        let scripts_literal = serde_json::to_string(&scripts_json).unwrap();
        let source = format!(
            "#!{}\nimport json, os\npaths=json.loads({paths_literal})\nscripts=json.loads({scripts_literal})\nfor path, script in zip(paths, scripts):\n os.makedirs(os.path.dirname(path), exist_ok=True)\n with open(path, 'w') as output: output.write(script)\n os.chmod(path, 0o755)\n print(json.dumps({{'reason':'compiler-artifact','profile':{{'test':True}},'executable':path}}))\nprint(json.dumps({{'reason':'build-finished','success':True}}))\n",
            python.display()
        );
        fs::write(&fake_cargo, source).unwrap();
        fs::set_permissions(&fake_cargo, fs::Permissions::from_mode(0o755)).unwrap();
        let mut config = common::daemon_config(&runtime).unwrap();
        config
            .toolchain_executables
            .insert("cargo".into(), fake_cargo.to_string_lossy().into_owned());
        config.gate_timeout_secs = if case == "failure-before-timeout" {
            1
        } else {
            5
        };

        let (exit, timed_out, _, build_succeeded, verified, _) =
            common::run_gate(&launch, &config, &runtime_dir).unwrap();
        assert_eq!(build_succeeded, Some(true), "{case}");
        assert_eq!(exit, expected_exit, "{case}");
        assert_eq!(timed_out, expected_timeout, "{case}");
        assert_eq!(verified, Some(true), "{case}");
    }
}

#[test]
fn s8_2_command_tables_load_and_static_checks_are_callable() {
    let tables = thala_daemon::agents::load_harness_command_tables(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/harness"
    ))
    .unwrap();
    assert_eq!(tables.len(), 5);
    assert!(tables
        .iter()
        .all(thala_daemon::agents::harness_table_free_commands_valid));
}

#[test]
fn s8_2_every_free_command_argument_is_checked_and_paid_flags_are_normalized() {
    let mut table = thala_daemon::agents::load_harness_command_table(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/harness/claude.json"
    ))
    .unwrap();
    for argument in [
        "hi",
        "ping",
        "--print=hi",
        "-phi",
        "-p=hi",
        "--version=",
        "---version",
        "--_x",
    ] {
        table.commands.insert(
            thala_domain::agent::HarnessCommandKind::FreeQuota,
            vec![argument.to_owned()],
        );
        assert!(
            !thala_daemon::agents::harness_table_free_commands_valid(&table),
            "accepted unsafe free-command argument {argument:?}"
        );
    }
}

#[test]
fn config_paths_and_command_tables_round_trip_without_environment_expansion() {
    let runtime = common::TestRuntime::new().unwrap();
    let config = common::daemon_config(&runtime).unwrap();
    let path = runtime.root.path().join("daemon-config.json");
    fs::write(&path, serde_json::to_vec(&config).unwrap()).unwrap();
    let decoded = thala_daemon::config::load_config(&path).unwrap();
    assert_eq!(decoded, config);
    for value in [
        &decoded.paths.credential_source_home,
        &decoded.paths.state_dir,
        &decoded.paths.runtime_root,
        &decoded.paths.worktree_root,
        &decoded.paths.job_home_root,
        &decoded.paths.skill_mount_root,
    ] {
        assert!(Path::new(value).starts_with(runtime.root.path()));
    }
}

fn worktree_exec_records_loaded_package_and_raw_entry_digest() {
    let runtime = common::TestRuntime::new().unwrap();
    let worktree = runtime.repo_dir.clone();
    fs::create_dir_all(worktree.join("fixture_pkg")).unwrap();
    fs::write(worktree.join("fixture_pkg/__init__.py"), "VALUE = 17\n").unwrap();
    fs::write(
        worktree.join("check.py"),
        "import fixture_pkg\nassert fixture_pkg.VALUE == 17\n",
    )
    .unwrap();
    runtime.git_fixture(&["add", "."]).unwrap();
    runtime
        .git_fixture(&["commit", "--quiet", "-m", "worktree exec fixture"])
        .unwrap();
    let mut config = common::daemon_config(&runtime).unwrap();
    let python = common::required_python();
    config
        .toolchain_executables
        .insert("python3".into(), python.to_string_lossy().into_owned());
    let git = PathBuf::from(config.toolchain_executables.get("git").unwrap());
    let (launch, runtime_dir, baseline) =
        worktree_exec_launch(&runtime, &worktree, "check.py", "package=fixture_pkg", &git);
    let (exit, _, artifacts, _, verified, _) =
        common::run_gate(&launch, &config, &runtime_dir).unwrap();
    assert_eq!(exit, Some(0));
    assert_eq!(verified, Some(true));
    let artifact = artifacts.unwrap().pop().unwrap();
    let entry_bytes = fs::read(worktree.join("check.py")).unwrap();
    assert_eq!(artifact.path, "check.py");
    assert_eq!(
        artifact.digest,
        thala_git::worktree::raw_bytes_digest(&entry_bytes)
    );
    assert!(artifact.unchanged_after_run);
    assert_eq!(baseline[0].path, "README.md");
}

#[cfg(unix)]
#[test]
fn c4_1302_worktree_exec_records_loaded_package_and_raw_entry_digest() {
    worktree_exec_records_loaded_package_and_raw_entry_digest();
}

#[cfg(windows)]
#[test]
fn windows_1302_worktree_exec_evidence_pipe_round_trip() {
    worktree_exec_records_loaded_package_and_raw_entry_digest();
}

#[cfg(windows)]
#[test]
fn windows_c4_1302_pwsh_exe_child_is_detected_as_shell() {
    let runtime = common::TestRuntime::new().unwrap();
    let worktree = runtime.repo_dir.clone();
    fs::create_dir_all(worktree.join("fixture_pkg")).unwrap();
    fs::write(worktree.join("fixture_pkg/__init__.py"), "VALUE = 17\n").unwrap();
    let mut config = common::daemon_config(&runtime).unwrap();
    let python = common::required_python();
    config
        .toolchain_executables
        .insert("python3".into(), python.to_string_lossy().into_owned());
    let pwsh = serde_json::to_string(&config.powershell_bin).unwrap();
    fs::write(
        worktree.join("check.py"),
        format!(
            "import fixture_pkg, subprocess\nsubprocess.run([{pwsh}, '-NoProfile', '-Command', 'Write-Output thala-pwsh-child-ran'], check=True)\n"
        ),
    )
    .unwrap();
    runtime.git_fixture(&["add", "."]).unwrap();
    runtime
        .git_fixture(&["commit", "--quiet", "-m", "pwsh child fixture"])
        .unwrap();
    let git = PathBuf::from(config.toolchain_executables.get("git").unwrap());
    let (launch, runtime_dir, _) =
        worktree_exec_launch(&runtime, &worktree, "check.py", "package=fixture_pkg", &git);
    let (exit, _, _, _, verified, _) = common::run_gate(&launch, &config, &runtime_dir)
        .unwrap_or_else(|error| panic!("{error}\n{}", common::gate_diagnostics(&runtime_dir)));
    assert_eq!(exit, Some(0), "{}", common::gate_diagnostics(&runtime_dir));
    assert_eq!(
        verified,
        Some(false),
        "{}",
        common::gate_diagnostics(&runtime_dir)
    );
    let stdout = fs::read_to_string(runtime_dir.join("stdout.log")).unwrap();
    assert!(
        stdout.contains("thala-pwsh-child-ran"),
        "pwsh child did not emit its success marker\n{}",
        common::gate_diagnostics(&runtime_dir)
    );
    let evidence: serde_json::Value =
        thala_daemon::envelope_io::read_json(runtime_dir.join("gate-artifacts.json")).unwrap();
    assert_eq!(
        evidence["observation"]["python_child_spawned"],
        true,
        "{}",
        common::gate_diagnostics(&runtime_dir)
    );
}

fn worktree_exec_python_child_is_not_verified() {
    let runtime = common::TestRuntime::new().unwrap();
    let worktree = runtime.repo_dir.clone();
    fs::create_dir_all(worktree.join("fixture_pkg")).unwrap();
    fs::write(worktree.join("fixture_pkg/__init__.py"), "VALUE = 17\n").unwrap();
    fs::write(
        worktree.join("check.py"),
        "import fixture_pkg, subprocess, sys\nsubprocess.run([sys.executable, '-c', 'pass'], check=True)\n",
    )
    .unwrap();
    runtime.git_fixture(&["add", "."]).unwrap();
    runtime
        .git_fixture(&["commit", "--quiet", "-m", "python child fixture"])
        .unwrap();
    let mut config = common::daemon_config(&runtime).unwrap();
    let python = common::required_python();
    config
        .toolchain_executables
        .insert("python3".into(), python.to_string_lossy().into_owned());
    let git = PathBuf::from(config.toolchain_executables.get("git").unwrap());
    let (launch, runtime_dir, _) =
        worktree_exec_launch(&runtime, &worktree, "check.py", "package=fixture_pkg", &git);
    let (exit, _, _, _, verified, _) = common::run_gate(&launch, &config, &runtime_dir).unwrap();
    assert_eq!(exit, Some(0));
    assert_eq!(verified, Some(false));
}

#[cfg(unix)]
#[test]
fn c4_1302_worktree_exec_resolves_empty_and_relative_path_entries_from_relative_cwd() {
    use std::os::unix::fs::PermissionsExt;

    let runtime = common::TestRuntime::new().unwrap();
    let worktree = runtime.repo_dir.clone();
    fs::create_dir_all(worktree.join("fixture_pkg")).unwrap();
    fs::write(worktree.join("fixture_pkg/__init__.py"), "VALUE = 17\n").unwrap();
    fs::create_dir_all(worktree.join("bin")).unwrap();
    fs::create_dir_all(worktree.join("tools")).unwrap();
    for path in [
        worktree.join("bin/empty-path-command"),
        worktree.join("bin/local-path-command"),
        worktree.join("tools/relative-path-command"),
    ] {
        fs::write(&path, "#!/bin/sh\nexit 0\n").unwrap();
        fs::set_permissions(path, fs::Permissions::from_mode(0o755)).unwrap();
    }
    fs::write(
        worktree.join("check.py"),
        "import fixture_pkg, os, subprocess\nsubprocess.run(['empty-path-command'], cwd='bin', env={'PATH': ''}, check=True)\nenv = {'PATH': os.pathsep.join(['', '../tools'])}\nsubprocess.run(['local-path-command'], cwd='bin', env=env, check=True)\nsubprocess.run(['relative-path-command'], cwd='bin', env=env, check=True)\n",
    )
    .unwrap();
    runtime.git_fixture(&["add", "."]).unwrap();
    runtime
        .git_fixture(&["commit", "--quiet", "-m", "relative child PATH fixture"])
        .unwrap();
    let mut config = common::daemon_config(&runtime).unwrap();
    let python = common::required_python();
    config
        .toolchain_executables
        .insert("python3".into(), python.to_string_lossy().into_owned());
    let git = PathBuf::from(config.toolchain_executables.get("git").unwrap());
    let (launch, runtime_dir, _) =
        worktree_exec_launch(&runtime, &worktree, "check.py", "package=fixture_pkg", &git);

    let (exit, _, _, _, verified, _) = common::run_gate(&launch, &config, &runtime_dir)
        .unwrap_or_else(|error| panic!("{error}\n{}", common::gate_diagnostics(&runtime_dir)));
    assert_eq!(exit, Some(0), "{}", common::gate_diagnostics(&runtime_dir));
    assert_eq!(
        verified,
        Some(true),
        "{}",
        common::gate_diagnostics(&runtime_dir)
    );
    let evidence: serde_json::Value =
        thala_daemon::envelope_io::read_json(runtime_dir.join("gate-artifacts.json")).unwrap();
    assert_eq!(evidence["observation"]["python_child_spawned"], false);
}

#[cfg(unix)]
#[test]
fn c4_1302_worktree_exec_bytes_os_spawn_and_shell_children_are_unverified() {
    use std::os::unix::fs::symlink;

    let runtime = common::TestRuntime::new().unwrap();
    let worktree = runtime.repo_dir.clone();
    fs::create_dir_all(worktree.join("fixture_pkg")).unwrap();
    fs::write(worktree.join("fixture_pkg/__init__.py"), "VALUE = 17\n").unwrap();
    let native_child =
        "import fixture_pkg, subprocess\nsubprocess.run(['true'], cwd='/usr', env={'PATH': 'bin'}, check=True)\n";
    let alias_dir = worktree.join("bin");
    fs::create_dir_all(&alias_dir).unwrap();
    symlink(common::required_python(), alias_dir.join("python-alias")).unwrap();
    let python_alias = format!(
        "import fixture_pkg, subprocess\nsubprocess.run(['python-alias', '-B', '-c', 'pass'], cwd={}, env={{'PATH': 'bin'}}, check=True)\n",
        serde_json::to_string(&worktree.to_string_lossy()).unwrap()
    );
    let cases = [
        (
            "bytes-executable",
            "import fixture_pkg, os, subprocess, sys\nsubprocess.run([os.fsencode(sys.executable), b'-B', b'-c', b'pass'], check=True)\n",
            false,
        ),
        (
            "os-spawn-python",
            "import fixture_pkg, os, sys\nos.spawnv(os.P_WAIT, sys.executable, [sys.executable, '-B', '-c', 'pass'])\n",
            false,
        ),
        (
            "shell-true",
            "import fixture_pkg, subprocess\nsubprocess.run('true', shell=True, check=True)\n",
            false,
        ),
        ("child-env-cwd-native", native_child, true),
        ("same-name-python-alias", python_alias.as_str(), false),
    ];
    for (case, source, expected_verified) in cases {
        fs::write(worktree.join("check.py"), source).unwrap();
        runtime.git_fixture(&["add", "."]).unwrap();
        runtime
            .git_fixture(&["commit", "--quiet", "-m", case])
            .unwrap();
        let mut config = common::daemon_config(&runtime).unwrap();
        let python = common::required_python();
        config
            .toolchain_executables
            .insert("python3".into(), python.to_string_lossy().into_owned());
        let git = PathBuf::from(config.toolchain_executables.get("git").unwrap());
        let (launch, runtime_dir, _) =
            worktree_exec_launch(&runtime, &worktree, "check.py", "package=fixture_pkg", &git);
        let (exit, _, _, _, verified, _) =
            common::run_gate(&launch, &config, &runtime_dir).unwrap();
        assert_eq!(exit, Some(0), "{case}");
        assert_eq!(verified, Some(expected_verified), "{case}");
    }
}

#[cfg(target_os = "linux")]
#[test]
fn linux_c4_1302_worktree_exec_shell_alias_child_is_treated_as_python_capable() {
    use std::os::unix::fs::symlink;

    // The alias name is not a shell name, so only the resolved target identifies bash.
    let bash = common::find_executable("bash")
        .expect("bash is required for the shell-alias fixture but was not found on PATH");
    let runtime = common::TestRuntime::new().unwrap();
    let worktree = runtime.repo_dir.clone();
    fs::create_dir_all(worktree.join("fixture_pkg")).unwrap();
    fs::write(worktree.join("fixture_pkg/__init__.py"), "VALUE = 17\n").unwrap();
    let alias = runtime.root.path().join("thala-shell-alias");
    symlink(&bash, &alias).unwrap();
    let python = common::required_python();
    let alias_source = format!(
        "import fixture_pkg, subprocess\nsubprocess.run([{}, '-c', {}], check=True)\n",
        serde_json::to_string(&alias.to_string_lossy()).unwrap(),
        serde_json::to_string(&format!("'{}' -B -c pass", python.display())).unwrap(),
    );
    let cases = [
        (
            "shell-alias-launches-python",
            alias_source,
            true,
            Some(false),
        ),
        (
            "git-native-control",
            "import fixture_pkg, subprocess\nsubprocess.run(['git', '--version'], check=True)\n"
                .to_owned(),
            false,
            Some(true),
        ),
    ];
    for (case, source, expected_python_child, expected_verified) in cases {
        fs::write(worktree.join("check.py"), source).unwrap();
        runtime.git_fixture(&["add", "."]).unwrap();
        runtime
            .git_fixture(&["commit", "--quiet", "-m", case])
            .unwrap();
        let mut config = common::daemon_config(&runtime).unwrap();
        config
            .toolchain_executables
            .insert("python3".into(), python.to_string_lossy().into_owned());
        let git = PathBuf::from(config.toolchain_executables.get("git").unwrap());
        let (launch, runtime_dir, _) =
            worktree_exec_launch(&runtime, &worktree, "check.py", "package=fixture_pkg", &git);
        let (exit, _, _, _, verified, _) = common::run_gate(&launch, &config, &runtime_dir)
            .unwrap_or_else(|error| {
                panic!(
                    "{case}: {error}\n{}",
                    common::gate_diagnostics(&runtime_dir)
                )
            });
        assert_eq!(
            exit,
            Some(0),
            "{case}\n{}",
            common::gate_diagnostics(&runtime_dir)
        );
        assert_eq!(
            verified,
            expected_verified,
            "{case}\n{}",
            common::gate_diagnostics(&runtime_dir)
        );
        let evidence: serde_json::Value =
            thala_daemon::envelope_io::read_json(runtime_dir.join("gate-artifacts.json")).unwrap();
        assert_eq!(
            evidence["observation"]["python_child_spawned"],
            expected_python_child,
            "{case}\n{}",
            common::gate_diagnostics(&runtime_dir)
        );
    }
}

#[cfg(unix)]
#[test]
fn c4_1302_worktree_exec_python_child_is_not_verified() {
    worktree_exec_python_child_is_not_verified();
}

#[test]
fn c4_1302_worktree_exec_requires_loaded_and_declared_packages() {
    for (case, source, required_environment) in [
        ("not-loaded", "pass\n", "package=fixture_pkg"),
        ("not-declared", "import fixture_pkg\n", ""),
    ] {
        let runtime = common::TestRuntime::new().unwrap();
        let worktree = runtime.repo_dir.clone();
        fs::create_dir_all(worktree.join("fixture_pkg")).unwrap();
        fs::write(worktree.join("fixture_pkg/__init__.py"), "VALUE = 17\n").unwrap();
        fs::write(worktree.join("check.py"), source).unwrap();
        runtime.git_fixture(&["add", "."]).unwrap();
        runtime
            .git_fixture(&["commit", "--quiet", "-m", "package declaration fixture"])
            .unwrap();
        let mut config = common::daemon_config(&runtime).unwrap();
        let python = common::required_python();
        config
            .toolchain_executables
            .insert("python3".into(), python.to_string_lossy().into_owned());
        let git = PathBuf::from(config.toolchain_executables.get("git").unwrap());
        let (launch, runtime_dir, _) =
            worktree_exec_launch(&runtime, &worktree, "check.py", required_environment, &git);
        let (exit, _, _, _, verified, _) =
            common::run_gate(&launch, &config, &runtime_dir).unwrap();
        assert_eq!(verified, Some(false), "{case}");
        if case == "not-loaded" {
            assert_eq!(exit, Some(0));
            let artifacts: serde_json::Value =
                thala_daemon::envelope_io::read_json(runtime_dir.join("gate-artifacts.json"))
                    .unwrap();
            assert_eq!(
                artifacts["observation"]["diagnostic"]["fixture_pkg"],
                common::canonical_path_for_display(&worktree.join("fixture_pkg/__init__.py"))
                    .unwrap()
                    .to_string_lossy()
                    .as_ref()
            );
        } else {
            assert_eq!(exit, Some(101));
        }
    }
}

#[test]
fn b2_gate_runner_reap_error_does_not_publish_artifacts() {
    let runtime = common::TestRuntime::new().unwrap();
    let worktree = runtime.repo_dir.clone();
    fs::create_dir_all(worktree.join("fixture_pkg")).unwrap();
    fs::write(worktree.join("fixture_pkg/__init__.py"), "VALUE = 17\n").unwrap();
    fs::write(worktree.join("check.py"), "import fixture_pkg\n").unwrap();
    runtime.git_fixture(&["add", "."]).unwrap();
    runtime
        .git_fixture(&["commit", "--quiet", "-m", "reaper failure fixture"])
        .unwrap();
    let config = common::daemon_config(&runtime).unwrap();
    let python = common::required_python();
    let git = PathBuf::from(config.toolchain_executables.get("git").unwrap());
    let (mut launch, runtime_dir, _) =
        worktree_exec_launch(&runtime, &worktree, "check.py", "package=fixture_pkg", &git);
    launch.env.insert("TEST_REAPER_FAILURE".into(), "1".into());
    let mut config = config;
    config
        .toolchain_executables
        .insert("python3".into(), python.to_string_lossy().into_owned());
    let error = common::run_gate(&launch, &config, &runtime_dir).unwrap_err();
    assert!(error
        .to_string()
        .contains("injected process-tree reap failure"));
    assert!(!runtime_dir.join("gate-artifacts.json").exists());
}

#[cfg(unix)]
#[test]
fn c4_1302_worktree_exec_rejects_external_symlink_entry() {
    use std::os::unix::fs::{symlink, PermissionsExt};

    let runtime = common::TestRuntime::new().unwrap();
    let worktree = runtime.repo_dir.clone();
    let outside = runtime.root.path().join("installed-thala");
    let marker = runtime.root.path().join("external-entry-ran");
    fs::write(
        &outside,
        format!("#!/bin/sh\nprintf ran > '{}'\n", marker.display()),
    )
    .unwrap();
    fs::set_permissions(&outside, fs::Permissions::from_mode(0o755)).unwrap();
    fs::create_dir_all(worktree.join("target/debug")).unwrap();
    symlink(&outside, worktree.join("target/debug/thala")).unwrap();

    let git = common::find_executable("git").expect("git is available for TestRuntime");
    let (launch, runtime_dir, _) =
        worktree_exec_launch(&runtime, &worktree, "target/debug/thala", "", &git);
    let config = common::daemon_config(&runtime).unwrap();
    let (exit, _, _, _, verified, _) = common::run_gate(&launch, &config, &runtime_dir).unwrap();
    assert_eq!(exit, Some(101));
    assert_eq!(verified, Some(false));
    assert!(!marker.exists(), "external symlink target was executed");
}

#[cfg(unix)]
#[test]
#[ignore = "requires root and the CI persona users"]
fn c4_1302_uid_worktree_exec_rejects_external_symlink_entry() {
    use std::os::unix::fs::{symlink, PermissionsExt};

    let runtime = common::TestRuntime::new_root_mode().unwrap();
    let worktree = runtime.repo_dir.clone();
    let external = runtime.fake_harness_dir.join("installed-thala");
    let marker = Path::new(&runtime.paths.job_home_root)
        .join("job-test")
        .join("external-entry-ran");
    fs::write(
        &external,
        format!("#!/bin/sh\nprintf ran > '{}'\n", marker.display()),
    )
    .unwrap();
    fs::set_permissions(&external, fs::Permissions::from_mode(0o755)).unwrap();
    let entry = worktree.join("target/debug/thala");
    fs::create_dir_all(entry.parent().unwrap()).unwrap();
    symlink(&external, &entry).unwrap();

    let git = common::find_executable("git").expect("git is available for TestRuntime");
    let (mut launch, runtime_dir, _) =
        worktree_exec_launch(&runtime, &worktree, "target/debug/thala", "", &git);
    launch.isolation = thala_domain::job::JobIsolation::UidSeparated;
    launch.uid_gid = Some((common::TEST_JOB_UID, common::TEST_JOB_GID));
    launch.build_input = Some(thala_domain::agent::BuildInputKind::CurrentCandidate);
    let config = common::daemon_config(&runtime).unwrap();
    let (exit, _, _, _, verified, _) = common::run_gate(&launch, &config, &runtime_dir).unwrap();
    assert_eq!(exit, Some(101));
    assert_eq!(verified, Some(false));
    assert!(
        !marker.exists(),
        "external symlink target was executed as the job UID"
    );
}

#[cfg(unix)]
#[test]
fn c4_1302_cargo_test_rejects_external_compiler_artifact() {
    use std::os::unix::fs::PermissionsExt;

    let runtime = common::TestRuntime::new().unwrap();
    let worktree = runtime.repo_dir.clone();
    fs::create_dir_all(worktree.join("target/debug/deps")).unwrap();
    let outside = runtime.root.path().join("installed-test-artifact");
    let marker = runtime.root.path().join("external-artifact-ran");
    fs::write(
        &outside,
        format!("#!/bin/sh\nprintf ran > '{}'\n", marker.display()),
    )
    .unwrap();
    fs::set_permissions(&outside, fs::Permissions::from_mode(0o755)).unwrap();
    let python = common::find_python().expect("Python 3 was not found on the runner PATH");
    let fake_cargo = runtime.root.path().join("fake-cargo");
    fs::write(
        &fake_cargo,
        format!(
            "#!{}\nimport json\nprint(json.dumps({{'reason':'compiler-artifact','profile':{{'test':True}},'executable':{}}}))\nprint(json.dumps({{'reason':'build-finished','success':True}}))\n",
            python.display(),
            serde_json::to_string(&outside.to_string_lossy()).unwrap()
        ),
    )
    .unwrap();
    fs::set_permissions(&fake_cargo, fs::Permissions::from_mode(0o755)).unwrap();

    let git = common::find_executable("git").expect("git is available for TestRuntime");
    let (mut launch, runtime_dir, _) =
        worktree_exec_launch(&runtime, &worktree, "cargo test --tests", "", &git);
    launch.kind = LaunchKind::Gate {
        gate: GateIdentity(Digest::of(&"external-cargo-artifact")),
        command: "cargo test --tests".into(),
        required_environment: String::new(),
        runner: Some(GateRunnerKind::CargoTest),
    };
    launch.build_input = Some(thala_domain::agent::BuildInputKind::CurrentCandidate);
    let mut config = common::daemon_config(&runtime).unwrap();
    config
        .toolchain_executables
        .insert("cargo".into(), fake_cargo.to_string_lossy().into_owned());
    let (exit, _, _, build_succeeded, verified, _) =
        common::run_gate(&launch, &config, &runtime_dir).unwrap();
    assert_eq!(exit, Some(101));
    assert_eq!(build_succeeded, Some(true));
    assert_eq!(verified, Some(false));
    assert!(!marker.exists(), "outside Cargo artifact was executed");
}

#[cfg(unix)]
#[test]
fn c2_cargo_artifact_outside_target_or_in_baseline_cannot_bind() {
    use std::os::unix::fs::PermissionsExt;

    for case in ["outside-target", "in-baseline"] {
        let runtime = common::TestRuntime::new().unwrap();
        let worktree = runtime.repo_dir.clone();
        let artifact = if case == "outside-target" {
            worktree.join("tracked-artifact")
        } else {
            worktree.join("target/debug/deps/baseline-artifact")
        };
        let marker = runtime.root.path().join("artifact-executed");
        fs::create_dir_all(artifact.parent().unwrap()).unwrap();
        fs::write(
            &artifact,
            format!("#!/bin/sh\nprintf ran > '{}'\n", marker.display()),
        )
        .unwrap();
        fs::set_permissions(&artifact, fs::Permissions::from_mode(0o755)).unwrap();
        runtime
            .git_fixture(&[
                "add",
                "-f",
                artifact.strip_prefix(&worktree).unwrap().to_str().unwrap(),
            ])
            .unwrap();
        runtime
            .git_fixture(&["commit", "--quiet", "-m", case])
            .unwrap();
        let python = common::required_python();
        let fake_cargo = runtime.root.path().join("fake-cargo");
        fs::write(
            &fake_cargo,
            format!(
                "#!{}\nimport json, os\nos.makedirs('target', exist_ok=True)\nprint(json.dumps({{'reason':'compiler-artifact','profile':{{'test':True}},'executable':{}}}))\nprint(json.dumps({{'reason':'build-finished','success':True}}))\n",
                python.display(),
                serde_json::to_string(&artifact.to_string_lossy()).unwrap()
            ),
        )
        .unwrap();
        fs::set_permissions(&fake_cargo, fs::Permissions::from_mode(0o755)).unwrap();
        let git = common::find_executable("git").expect("git is available for TestRuntime");
        let (mut launch, runtime_dir, _) =
            worktree_exec_launch(&runtime, &worktree, "cargo test --tests", "", &git);
        launch.kind = LaunchKind::Gate {
            gate: GateIdentity(Digest::of(&case)),
            command: "cargo test --tests".into(),
            required_environment: String::new(),
            runner: Some(GateRunnerKind::CargoTest),
        };
        launch.build_input = Some(thala_domain::agent::BuildInputKind::CurrentCandidate);
        let mut config = common::daemon_config(&runtime).unwrap();
        config
            .toolchain_executables
            .insert("cargo".into(), fake_cargo.to_string_lossy().into_owned());
        let launch_path = common::write_launch(&runtime_dir, &launch).unwrap();
        let terminal = common::run_wrapper(&launch_path, &config).unwrap();
        assert_eq!(terminal.exit_code, Some(101), "{case}");
        assert!(!marker.exists(), "rejected artifact executed: {case}");
        let location = terminal.build_location.unwrap();
        assert_eq!(location.artifacts_verified, Some(false), "{case}");
        assert_eq!(
            thala_domain::agent::actual_build_from_location(&location),
            None,
            "{case}"
        );
    }
}

#[test]
fn c4_1302_worktree_exec_installed_package_loaded_outside_is_history_only() {
    let runtime = common::TestRuntime::new().unwrap();
    let worktree = runtime.repo_dir.clone();
    fs::write(
        worktree.join("check.py"),
        "import fixture_pkg\nassert fixture_pkg.VALUE == 17\n",
    )
    .unwrap();
    runtime.git_fixture(&["add", "."]).unwrap();
    runtime
        .git_fixture(&["commit", "--quiet", "-m", "external package fixture"])
        .unwrap();
    let external = runtime.root.path().join("external-site");
    fs::create_dir_all(external.join("fixture_pkg")).unwrap();
    fs::write(external.join("fixture_pkg/__init__.py"), "VALUE = 17\n").unwrap();
    let mut config = common::daemon_config(&runtime).unwrap();
    let python = common::required_python();
    config
        .toolchain_executables
        .insert("python3".into(), python.to_string_lossy().into_owned());
    let git = PathBuf::from(config.toolchain_executables.get("git").unwrap());
    let (mut launch, runtime_dir, _) =
        worktree_exec_launch(&runtime, &worktree, "check.py", "package=fixture_pkg", &git);
    launch
        .env
        .insert("PYTHONPATH".into(), external.to_string_lossy().into_owned());
    launch.build_input = Some(thala_domain::agent::BuildInputKind::CurrentCandidate);
    let launch_path = common::write_launch(&runtime_dir, &launch).unwrap();
    let terminal = common::run_wrapper(&launch_path, &config).unwrap();
    assert_eq!(terminal.exit_code, Some(0));
    let location = terminal.build_location.unwrap();
    assert_eq!(location.artifacts_verified, Some(false));
    assert_eq!(
        thala_domain::agent::actual_build_from_location(&location),
        None
    );
    let evidence: serde_json::Value =
        thala_daemon::envelope_io::read_json(runtime_dir.join("gate-artifacts.json")).unwrap();
    assert_eq!(
        evidence["observation"]["packages"]["fixture_pkg"],
        common::canonical_path_for_display(&external.join("fixture_pkg/__init__.py"))
            .unwrap()
            .to_string_lossy()
            .as_ref()
    );
}

#[test]
fn c4_1302_worktree_exec_git_child_is_observed_and_unloaded_exit_is_unverified() {
    let cases = [
        (
            "git-native-child",
            "import fixture_pkg, subprocess\nsubprocess.run(['git', '--version'], check=True)\n",
            Some(true),
        ),
        (
            "no-evidence",
            "import fixture_pkg, os\nos._exit(0)\n",
            Some(false),
        ),
    ];
    let cases = cases.into_iter().chain([
        (
            "synthetic-createprocess-pair",
            "import fixture_pkg, sys\nsys.audit('subprocess.Popen', 'git', ['git', '--version'], None, None)\nsys.audit('os.listdir', '.')\nsys.audit('_winapi.CreateProcess', None, '\\x02', None)\n",
            Some(true),
        ),
        (
            "synthetic-createprocess-unpaired",
            "import fixture_pkg, sys\nsys.audit('_winapi.CreateProcess', None, '\\x02', None)\n",
            Some(false),
        ),
    ]);
    #[cfg(windows)]
    let cases = cases.chain([
        (
            "python-child",
            "import fixture_pkg, subprocess\nsubprocess.run(['python', '-c', 'pass'], check=True)\n",
            Some(false),
        ),
        (
            "string-git-native-child",
            "import fixture_pkg, subprocess\nsubprocess.run('git --version', check=True)\n",
            Some(true),
        ),
        (
            "string-python-child",
            "import fixture_pkg, subprocess\nsubprocess.run('python -c pass', check=True)\n",
            Some(false),
        ),
        (
            "direct-createprocess",
            "import _winapi, fixture_pkg, subprocess, sys\nstartup = subprocess.STARTUPINFO()\nprocess, thread, _, _ = _winapi.CreateProcess(None, subprocess.list2cmdline([sys.executable, '-c', 'pass']), None, None, False, 0, None, None, startup)\n_winapi.CloseHandle(thread)\ntry:\n    _winapi.WaitForSingleObject(process, _winapi.INFINITE)\nfinally:\n    _winapi.CloseHandle(process)\n",
            Some(false),
        ),
    ]);
    for (case, source, expected) in cases {
        let runtime = common::TestRuntime::new().unwrap();
        let worktree = runtime.repo_dir.clone();
        fs::create_dir_all(worktree.join("fixture_pkg")).unwrap();
        fs::write(worktree.join("fixture_pkg/__init__.py"), "VALUE = 17\n").unwrap();
        fs::write(worktree.join("check.py"), source).unwrap();
        runtime.git_fixture(&["add", "."]).unwrap();
        runtime
            .git_fixture(&["commit", "--quiet", "-m", case])
            .unwrap();
        let mut config = common::daemon_config(&runtime).unwrap();
        let python = common::required_python();
        config
            .toolchain_executables
            .insert("python3".into(), python.to_string_lossy().into_owned());
        #[cfg(windows)]
        config
            .toolchain_executables
            .insert("python".into(), python.to_string_lossy().into_owned());
        let git = PathBuf::from(config.toolchain_executables.get("git").unwrap());
        let (launch, runtime_dir, _) =
            worktree_exec_launch(&runtime, &worktree, "check.py", "package=fixture_pkg", &git);
        let (exit, _, _, _, verified, _) = common::run_gate(&launch, &config, &runtime_dir)
            .unwrap_or_else(|error| {
                panic!(
                    "{case}: {error}\n{}",
                    common::gate_diagnostics(&runtime_dir)
                )
            });
        assert_eq!(
            exit,
            Some(0),
            "{case}\n{}",
            common::gate_diagnostics(&runtime_dir)
        );
        assert_eq!(
            verified,
            expected,
            "{case}\n{}",
            common::gate_diagnostics(&runtime_dir)
        );
        if case == "git-native-child"
            || case == "python-child"
            || case == "string-git-native-child"
            || case == "string-python-child"
            || case == "synthetic-createprocess-pair"
            || case == "synthetic-createprocess-unpaired"
            || case == "direct-createprocess"
        {
            let evidence: serde_json::Value =
                thala_daemon::envelope_io::read_json(runtime_dir.join("gate-artifacts.json"))
                    .unwrap();
            let observation = &evidence["observation"];
            let events = observation["child_events"]
                .as_array()
                .unwrap_or_else(|| panic!("{case}: child_events missing\n{evidence:#}"));
            let event_diagnostics = serde_json::to_string_pretty(events).unwrap();
            #[cfg(windows)]
            {
                // Only children started through subprocess.Popen emit a Popen audit
                // event. direct-createprocess and synthetic-createprocess-unpaired call
                // _winapi.CreateProcess without one; their CreateProcess event is
                // unpaired and must fail closed (see the unpaired assertions below).
                let started_via_popen = matches!(
                    case,
                    "git-native-child"
                        | "python-child"
                        | "string-git-native-child"
                        | "string-python-child"
                        | "synthetic-createprocess-pair"
                );
                let has_popen = events
                    .iter()
                    .any(|event| event["audit_event"] == "subprocess.Popen");
                if started_via_popen {
                    assert!(
                        has_popen,
                        "{case}: Windows child did not produce a Popen audit event: {event_diagnostics}"
                    );
                    assert!(
                        events
                            .iter()
                            .any(|event| event["audit_event"] == "_winapi.CreateProcess"),
                        "{case}: Windows Popen did not produce a CreateProcess audit event: {event_diagnostics}"
                    );
                } else {
                    assert!(
                        !has_popen,
                        "{case}: standalone CreateProcess must not pair with a Popen audit event: {event_diagnostics}"
                    );
                }
            }
            if let (Some(popen), Some(create_process)) = (
                events
                    .iter()
                    .find(|event| event["audit_event"] == "subprocess.Popen"),
                events
                    .iter()
                    .find(|event| event["audit_event"] == "_winapi.CreateProcess"),
            ) {
                assert_eq!(
                    popen["decision_id"], create_process["decision_id"],
                    "Popen and CreateProcess for one child must share one decision: {event_diagnostics}"
                );
                assert_eq!(
                    create_process["paired_event"], "subprocess.Popen",
                    "CreateProcess must reuse the immediately preceding Popen decision: {event_diagnostics}"
                );
                assert_eq!(
                    popen["aggregate_python_child"], create_process["aggregate_python_child"],
                    "paired audit events must not overwrite the aggregate: {event_diagnostics}"
                );
                assert_eq!(
                    popen["classification"], create_process["classification"],
                    "CreateProcess must retain the Popen classification: {event_diagnostics}"
                );
                #[cfg(windows)]
                if case == "string-git-native-child" || case == "string-python-child" {
                    let expected_token = if case == "string-git-native-child" {
                        "git"
                    } else {
                        "python"
                    };
                    assert_eq!(
                        popen["command_line_first_token"], expected_token,
                        "Windows Popen string args were not parsed as a command line: {event_diagnostics}"
                    );
                }
            }
            if case == "synthetic-createprocess-unpaired" || case == "direct-createprocess" {
                let create_process = events
                    .iter()
                    .find(|event| event["audit_event"] == "_winapi.CreateProcess")
                    .unwrap_or_else(|| {
                        panic!("{case}: CreateProcess audit event missing: {event_diagnostics}")
                    });
                assert_eq!(
                    create_process["paired_event"],
                    serde_json::Value::Null,
                    "standalone CreateProcess must not inherit an unrelated Popen decision: {event_diagnostics}"
                );
                assert_eq!(
                    create_process["classification"], "python",
                    "standalone CreateProcess must fail closed: {event_diagnostics}"
                );
                assert_eq!(
                    observation["python_child_spawned"],
                    true,
                    "standalone CreateProcess must make artifact verification fail closed: {event_diagnostics}"
                );
            }
            if case == "git-native-child"
                || case == "string-git-native-child"
                || case == "synthetic-createprocess-pair"
            {
                assert_eq!(
                    observation["python_child_spawned"],
                    false,
                    "native git child was classified as Python; events={event_diagnostics}\n{}",
                    common::gate_diagnostics(&runtime_dir)
                );
                assert!(
                    events.iter().any(|event| {
                        event["classification"] == "native"
                            && event["resolved_executable"].as_str().is_some()
                    }),
                    "git child has no native event with a resolved executable: {event_diagnostics}\n{}",
                    common::gate_diagnostics(&runtime_dir)
                );
            } else {
                assert_eq!(
                    observation["python_child_spawned"],
                    true,
                    "Python child was not classified as Python; events={event_diagnostics}\n{}",
                    common::gate_diagnostics(&runtime_dir)
                );
                assert!(
                    events
                        .iter()
                        .any(|event| event["classification"] == "python"),
                    "no event explains the Python-child result: {event_diagnostics}\n{}",
                    common::gate_diagnostics(&runtime_dir)
                );
            }
        }
        if case == "no-evidence" {
            let evidence: serde_json::Value =
                thala_daemon::envelope_io::read_json(runtime_dir.join("gate-artifacts.json"))
                    .unwrap();
            assert_eq!(evidence["diagnostic"], "missing or oversized evidence");
        }
    }
}

#[test]
fn c4_1302_crlf_checkout_unmodified_is_not_flagged() {
    let runtime = common::TestRuntime::new().unwrap();
    let worktree = runtime.repo_dir.clone();
    fs::write(
        worktree.join(".gitattributes"),
        "tracked.txt text eol=crlf\n",
    )
    .unwrap();
    fs::write(worktree.join("tracked.txt"), "baseline bytes\n").unwrap();
    runtime.git_fixture(&["add", "."]).unwrap();
    runtime
        .git_fixture(&["commit", "--quiet", "-m", "CRLF baseline"])
        .unwrap();
    fs::remove_file(worktree.join("tracked.txt")).unwrap();
    runtime
        .git_fixture(&["checkout", "--", "tracked.txt"])
        .unwrap();
    let bytes = fs::read(worktree.join("tracked.txt")).unwrap();
    assert!(bytes.windows(2).any(|window| window == b"\r\n"));

    let config = common::daemon_config(&runtime).unwrap();
    let git = thala_git::cli::GitCli {
        repo_dir: runtime.repo_dir.clone(),
        git_bin: PathBuf::from(config.toolchain_executables.get("git").unwrap()),
    };
    let baseline = git.tracked_file_baseline(&worktree).unwrap();
    let launch_commit = git.head_commit(&worktree).unwrap().unwrap();
    let scenario = runtime.write_scenario(&serde_json::json!({})).unwrap();
    let environment = runtime.fake_harness_env("codex", &scenario).unwrap();
    let mut launch = common::launch_record(
        &runtime,
        LaunchKind::Harness,
        vec!["exec".into(), "-m".into(), "gpt-6-luna".into()],
        environment.into_iter().collect(),
        None,
    );
    launch.persona = Persona::Reviewer;
    launch.worktree_path = Some(worktree.to_string_lossy().into_owned());
    launch.launch_commit = Some(launch_commit);
    launch.checkout_baseline_digest = Some(Digest::of(&baseline));
    launch.build_input = Some(thala_domain::agent::BuildInputKind::CurrentCandidate);
    let runtime_dir = Path::new(&runtime.paths.runtime_root).join("crlf-job");
    let launch_path = common::write_launch(&runtime_dir, &launch).unwrap();
    thala_daemon::envelope_io::write_json_atomic(runtime_dir.join("baseline.json"), &baseline)
        .unwrap();

    let terminal = common::run_wrapper(&launch_path, &config).unwrap();
    let location = terminal.build_location.unwrap();
    assert!(location.tracked_matches_baseline);
    assert!(location.worktree_fresh_at_launch);
    assert_eq!(
        thala_domain::agent::actual_build_from_location(&location),
        Some(thala_domain::ids::BuildId::of_integration_tree(
            location.launch_tree.as_ref().unwrap()
        ))
    );
}

#[cfg(unix)]
#[test]
fn s11_6_builder_wrapper_measurement_does_not_run_planted_git_config_programs() {
    let runtime = common::TestRuntime::new().unwrap();
    let worktree = runtime.repo_dir.clone();
    fs::write(worktree.join(".gitattributes"), "tracked.txt filter=x\n").unwrap();
    fs::write(worktree.join("tracked.txt"), "seed\n").unwrap();
    runtime.git_fixture(&["add", "."]).unwrap();
    runtime
        .git_fixture(&["commit", "--quiet", "-m", "planted Git config fixture"])
        .unwrap();

    let marker = runtime.root.path().join("planted-git-program-ran");
    let malicious = runtime.root.path().join("planted-git-program.sh");
    fs::write(
        &malicious,
        format!("#!/bin/sh\nprintf ran >> '{}'\n", marker.display()),
    )
    .unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&malicious, fs::Permissions::from_mode(0o755)).unwrap();
    }
    let hook = worktree.join(".git/hooks/post-checkout");
    fs::write(
        &hook,
        format!("#!/bin/sh\nprintf hook >> '{}'\n", marker.display()),
    )
    .unwrap();
    let reference_hook = worktree.join(".git/hooks/reference-transaction");
    fs::write(
        &reference_hook,
        format!("#!/bin/sh\nprintf ref >> '{}'\n", marker.display()),
    )
    .unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&hook, fs::Permissions::from_mode(0o755)).unwrap();
        fs::set_permissions(&reference_hook, fs::Permissions::from_mode(0o755)).unwrap();
    }
    let config_path = worktree.join(".git/config");
    use std::io::Write as _;
    let mut repo_config = fs::OpenOptions::new()
        .append(true)
        .open(&config_path)
        .unwrap();
    writeln!(
        repo_config,
        "\n[filter \"x\"]\n clean = {}\n smudge = {}\n process = {}\n[diff]\n external = {}",
        malicious.display(),
        malicious.display(),
        malicious.display(),
        malicious.display()
    )
    .unwrap();

    let scenario = runtime.write_scenario(&serde_json::json!({})).unwrap();
    let environment = runtime.fake_harness_env("codex", &scenario).unwrap();
    let mut launch = common::launch_record(
        &runtime,
        LaunchKind::Harness,
        vec!["exec".into(), "-m".into(), "gpt-6-luna".into()],
        environment.into_iter().collect(),
        None,
    );
    launch.worktree_path = Some(worktree.to_string_lossy().into_owned());
    launch.seed_digests.insert(
        config_path.to_string_lossy().into_owned(),
        Digest::of(&"config-before-launch"),
    );
    launch.seed_digests.insert(
        worktree.join(".git/hooks").to_string_lossy().into_owned(),
        Digest::of(&"hooks-before-launch"),
    );
    let runtime_dir = Path::new(&runtime.paths.runtime_root).join("planted-git-config");
    let launch_path = common::write_launch(&runtime_dir, &launch).unwrap();
    let config = common::daemon_config(&runtime).unwrap();
    let terminal = common::run_wrapper(&launch_path, &config).unwrap();
    assert!(terminal.workspace_check.is_some());
    assert_ne!(
        terminal.workspace_check.unwrap().seed_digests_after,
        launch.seed_digests,
        "the planted repo config must be measured as input mutation"
    );
    assert!(!marker.exists(), "wrapper invoked planted Git config code");
}

#[cfg(unix)]
#[test]
#[ignore = "requires root and the CI persona users"]
fn s11_6_builder_wrapper_measurement_core_uid_cannot_be_reconfigured_by_job() {
    let runtime = common::TestRuntime::new_root_mode().unwrap();
    let worktree = runtime.repo_dir.clone();
    fs::write(worktree.join(".gitattributes"), "tracked.txt filter=x\n").unwrap();
    fs::write(worktree.join("tracked.txt"), "seed\n").unwrap();
    runtime.git_fixture(&["add", "."]).unwrap();
    runtime
        .git_fixture(&["commit", "--quiet", "-m", "root Git execution fixture"])
        .unwrap();

    let marker = Path::new(&runtime.paths.state_dir).join("root-planted-git-program-ran");
    let malicious = runtime.fake_harness_dir.join("root-planted-git-program.sh");
    fs::write(
        &malicious,
        format!("#!/bin/sh\nprintf ran >> '{}'\n", marker.display()),
    )
    .unwrap();
    use std::os::unix::fs::PermissionsExt;
    fs::set_permissions(&malicious, fs::Permissions::from_mode(0o755)).unwrap();

    let config_path = runtime.repo_dir.join(".git/config");
    let hooks = runtime.repo_dir.join(".git/hooks");
    let post_checkout = hooks.join("post-checkout");
    let reference_hook = hooks.join("reference-transaction");
    for hook in [&post_checkout, &reference_hook] {
        fs::write(
            hook,
            format!("#!/bin/sh\nprintf hook >> '{}'\n", marker.display()),
        )
        .unwrap();
        fs::set_permissions(hook, fs::Permissions::from_mode(0o750)).unwrap();
        thala_daemon::platform::unix::set_owner(hook, common::TEST_CORE_UID, common::TEST_CORE_GID)
            .unwrap();
    }
    let mut repo_config = fs::OpenOptions::new()
        .append(true)
        .open(&config_path)
        .unwrap();
    use std::io::Write as _;
    writeln!(
        repo_config,
        "\n[filter \"x\"]\n clean = {}\n smudge = {}\n process = {}\n[diff]\n external = {}",
        malicious.display(),
        malicious.display(),
        malicious.display(),
        malicious.display()
    )
    .unwrap();

    let config_write = config_path.clone();
    let hook_write = post_checkout.clone();
    let marker_copy = marker.clone();
    let wrote = thala_daemon::platform::unix::run_as_uid(
        common::TEST_JOB_UID,
        common::TEST_JOB_GID,
        move || {
            let config = fs::OpenOptions::new().append(true).open(config_write);
            let hook = fs::write(
                hook_write,
                format!("#!/bin/sh\nprintf ran > '{}'\n", marker_copy.display()),
            );
            Ok((config.is_ok(), hook.is_ok()))
        },
    )
    .unwrap();
    assert_eq!(wrote, (false, false));

    let scenario = runtime.write_scenario(&serde_json::json!({})).unwrap();
    let environment = runtime.fake_harness_env("codex", &scenario).unwrap();
    let mut launch = common::launch_record(
        &runtime,
        LaunchKind::Harness,
        vec!["exec".into(), "-m".into(), "gpt-6-luna".into()],
        environment.into_iter().collect(),
        Some((common::TEST_JOB_UID, common::TEST_JOB_GID)),
    );
    launch.isolation = thala_domain::job::JobIsolation::UidSeparated;
    launch.worktree_path = Some(runtime.repo_dir.to_string_lossy().into_owned());
    launch.seed_digests.insert(
        config_path.to_string_lossy().into_owned(),
        thala_git::worktree::raw_bytes_digest(&fs::read(&config_path).unwrap()),
    );
    for path in [&post_checkout, &reference_hook] {
        launch.seed_digests.insert(
            path.to_string_lossy().into_owned(),
            thala_git::worktree::raw_bytes_digest(&fs::read(path).unwrap()),
        );
    }
    for path in [
        worktree.join(".gitattributes"),
        worktree.join("tracked.txt"),
    ] {
        launch.seed_digests.insert(
            path.to_string_lossy().into_owned(),
            thala_git::worktree::raw_bytes_digest(&fs::read(&path).unwrap()),
        );
    }
    let runtime_dir = Path::new(&runtime.paths.runtime_root).join("root-planted-git-programs");
    let launch_path = common::write_launch(&runtime_dir, &launch).unwrap();
    let config = common::daemon_config(&runtime).unwrap();
    let terminal = common::run_wrapper(&launch_path, &config).unwrap();
    assert_eq!(terminal.exit_code, Some(0));
    assert!(terminal.workspace_check.is_some());
    assert_eq!(
        terminal.workspace_check.unwrap().seed_digests_after,
        launch.seed_digests
    );
    assert!(!marker.exists());
}

#[test]
fn s11_6_builder_head_descends_from_launch_is_measured() {
    let runtime = common::TestRuntime::new().unwrap();
    let worktree = runtime.repo_dir.clone();
    fs::write(worktree.join("tracked.txt"), "before\n").unwrap();
    runtime.git_fixture(&["add", "tracked.txt"]).unwrap();
    runtime
        .git_fixture(&["commit", "--quiet", "-m", "builder launch commit"])
        .unwrap();
    let git = common::find_executable("git").expect("git is available for TestRuntime");
    let git_cli = thala_git::cli::GitCli {
        repo_dir: runtime.repo_dir.clone(),
        git_bin: git,
    };
    let baseline = git_cli.tracked_file_baseline(&worktree).unwrap();
    let launch_commit = git_cli.head_commit(&worktree).unwrap().unwrap();
    let scenario = runtime
        .write_scenario(&serde_json::json!({
            "write_file": worktree.join("tracked.txt").to_string_lossy(),
            "write_content": "after\n",
            "git_actions": [["add", "tracked.txt"], ["commit", "--quiet", "-m", "builder descendant"]]
        }))
        .unwrap();
    let environment = runtime.fake_harness_env("codex", &scenario).unwrap();
    let mut launch = common::launch_record(
        &runtime,
        LaunchKind::Harness,
        vec!["exec".into(), "-m".into(), "gpt-6-luna".into()],
        environment.into_iter().collect(),
        None,
    );
    launch.persona = Persona::Builder;
    launch.worktree_path = Some(worktree.to_string_lossy().into_owned());
    launch.launch_commit = Some(launch_commit);
    launch.checkout_baseline_digest = Some(Digest::of(&baseline));
    launch.build_input = Some(thala_domain::agent::BuildInputKind::CurrentCandidate);
    let runtime_dir = Path::new(&runtime.paths.runtime_root).join("builder-head-descendant");
    let launch_path = common::write_launch(&runtime_dir, &launch).unwrap();
    thala_daemon::envelope_io::write_json_atomic(runtime_dir.join("baseline.json"), &baseline)
        .unwrap();
    let config = common::daemon_config(&runtime).unwrap();

    let terminal = common::run_wrapper(&launch_path, &config).unwrap();
    let check = terminal.workspace_check.unwrap();
    assert!(check.head_descends_from_launch);
    assert_ne!(check.head_commit, launch.launch_commit);
    let build_location = terminal.build_location.unwrap();
    assert!(!build_location.tracked_matches_baseline);
}

#[test]
fn c2_harness_tracked_file_mutation_is_not_bindable() {
    let runtime = common::TestRuntime::new().unwrap();
    let worktree = runtime.repo_dir.clone();
    fs::write(worktree.join("tracked.txt"), "launch bytes\n").unwrap();
    runtime.git_fixture(&["add", "tracked.txt"]).unwrap();
    runtime
        .git_fixture(&["commit", "--quiet", "-m", "tracked mutation baseline"])
        .unwrap();
    let config = common::daemon_config(&runtime).unwrap();
    let git = thala_git::cli::GitCli {
        repo_dir: worktree.clone(),
        git_bin: PathBuf::from(config.toolchain_executables.get("git").unwrap()),
    };
    let baseline = git.tracked_file_baseline(&worktree).unwrap();
    let launch_commit = git.head_commit(&worktree).unwrap().unwrap();
    let scenario = runtime
        .write_scenario(&serde_json::json!({
            "write_file": worktree.join("tracked.txt").to_string_lossy(),
            "write_content": "changed by harness\n"
        }))
        .unwrap();
    let environment = runtime.fake_harness_env("codex", &scenario).unwrap();
    let mut launch = common::launch_record(
        &runtime,
        LaunchKind::Harness,
        vec!["exec".into(), "-m".into(), "gpt-6-luna".into()],
        environment.into_iter().collect(),
        None,
    );
    launch.persona = Persona::Reviewer;
    launch.worktree_path = Some(worktree.to_string_lossy().into_owned());
    launch.launch_commit = Some(launch_commit);
    launch.checkout_baseline_digest = Some(Digest::of(&baseline));
    launch.build_input = Some(thala_domain::agent::BuildInputKind::CurrentCandidate);
    let runtime_dir = Path::new(&runtime.paths.runtime_root).join("harness-tracked-mutation");
    let launch_path = common::write_launch(&runtime_dir, &launch).unwrap();
    thala_daemon::envelope_io::write_json_atomic(runtime_dir.join("baseline.json"), &baseline)
        .unwrap();

    let terminal = common::run_wrapper(&launch_path, &config).unwrap();
    assert_eq!(terminal.exit_code, Some(0));
    let location = terminal.build_location.unwrap();
    assert!(!location.tracked_matches_baseline);
    assert_eq!(
        thala_domain::agent::actual_build_from_location(&location),
        None
    );
}

#[test]
fn c2_builder_head_on_unrelated_commit_is_measured() {
    let runtime = common::TestRuntime::new().unwrap();
    let worktree = runtime.repo_dir.clone();
    fs::write(worktree.join("tracked.txt"), "launch state\n").unwrap();
    runtime.git_fixture(&["add", "tracked.txt"]).unwrap();
    runtime
        .git_fixture(&["commit", "--quiet", "-m", "launch ancestry root"])
        .unwrap();
    let config = common::daemon_config(&runtime).unwrap();
    let git = thala_git::cli::GitCli {
        repo_dir: worktree.clone(),
        git_bin: PathBuf::from(config.toolchain_executables.get("git").unwrap()),
    };
    let baseline = git.tracked_file_baseline(&worktree).unwrap();
    let launch_commit = git.head_commit(&worktree).unwrap().unwrap();
    let scenario = runtime
        .write_scenario(&serde_json::json!({
            "git_actions": [
                ["checkout", "--orphan", "unrelated-wp6-test"],
                ["add", "--all"],
                ["commit", "--quiet", "-m", "unrelated root"]
            ]
        }))
        .unwrap();
    let environment = runtime.fake_harness_env("codex", &scenario).unwrap();
    let mut launch = common::launch_record(
        &runtime,
        LaunchKind::Harness,
        vec!["exec".into(), "-m".into(), "gpt-6-luna".into()],
        environment.into_iter().collect(),
        None,
    );
    launch.persona = Persona::Builder;
    launch.worktree_path = Some(worktree.to_string_lossy().into_owned());
    launch.launch_commit = Some(launch_commit);
    launch.checkout_baseline_digest = Some(Digest::of(&baseline));
    launch.build_input = Some(thala_domain::agent::BuildInputKind::CurrentCandidate);
    let runtime_dir = Path::new(&runtime.paths.runtime_root).join("builder-unrelated-head");
    let launch_path = common::write_launch(&runtime_dir, &launch).unwrap();
    thala_daemon::envelope_io::write_json_atomic(runtime_dir.join("baseline.json"), &baseline)
        .unwrap();
    let terminal = common::run_wrapper(&launch_path, &config).unwrap();
    let check = terminal.workspace_check.unwrap();
    assert!(!check.head_descends_from_launch);
    let build_location = terminal.build_location.unwrap();
    assert!(build_location.measured_with_isolated_git);
}

#[test]
fn c2_worktree_with_preseeded_ignored_output_is_not_fresh_or_bindable() {
    let runtime = common::TestRuntime::new().unwrap();
    let worktree = runtime.repo_dir.clone();
    fs::write(worktree.join(".gitignore"), "ignored-output.bin\n").unwrap();
    fs::write(worktree.join("tracked.txt"), "tracked\n").unwrap();
    runtime
        .git_fixture(&["add", ".gitignore", "tracked.txt"])
        .unwrap();
    runtime
        .git_fixture(&["commit", "--quiet", "-m", "ignored output fixture"])
        .unwrap();
    fs::write(worktree.join("ignored-output.bin"), "preseeded\n").unwrap();
    let config = common::daemon_config(&runtime).unwrap();
    let git = thala_git::cli::GitCli {
        repo_dir: worktree.clone(),
        git_bin: PathBuf::from(config.toolchain_executables.get("git").unwrap()),
    };
    let baseline = git.tracked_file_baseline(&worktree).unwrap();
    let launch_commit = git.head_commit(&worktree).unwrap().unwrap();
    let scenario = runtime.write_scenario(&serde_json::json!({})).unwrap();
    let environment = runtime.fake_harness_env("codex", &scenario).unwrap();
    let mut launch = common::launch_record(
        &runtime,
        LaunchKind::Harness,
        vec!["exec".into(), "-m".into(), "gpt-6-luna".into()],
        environment.into_iter().collect(),
        None,
    );
    launch.persona = Persona::Builder;
    launch.worktree_path = Some(worktree.to_string_lossy().into_owned());
    launch.launch_commit = Some(launch_commit);
    launch.checkout_baseline_digest = Some(Digest::of(&baseline));
    launch.build_input = Some(thala_domain::agent::BuildInputKind::CurrentCandidate);
    let runtime_dir = Path::new(&runtime.paths.runtime_root).join("builder-preseeded-output");
    let launch_path = common::write_launch(&runtime_dir, &launch).unwrap();
    thala_daemon::envelope_io::write_json_atomic(runtime_dir.join("baseline.json"), &baseline)
        .unwrap();
    let terminal = common::run_wrapper(&launch_path, &config).unwrap();
    let build_location = terminal.build_location.unwrap();
    assert!(!build_location.worktree_fresh_at_launch);
    assert_eq!(
        thala_domain::agent::actual_build_from_location(&build_location),
        None
    );
}

#[cfg(windows)]
#[test]
fn windows_1302_worktree_exec_python_child_is_not_verified() {
    worktree_exec_python_child_is_not_verified();
}

#[test]
fn c4_1302_cargo_runner_forwards_ignored_test_arguments() {
    let runtime = common::TestRuntime::new().unwrap();
    let worktree = runtime.repo_dir.clone();
    fs::create_dir_all(worktree.join("tests")).unwrap();
    fs::write(
        worktree.join("Cargo.toml"),
        "[package]\nname = \"fixture\"\nversion = \"0.1.0\"\nedition = \"2021\"\n",
    )
    .unwrap();
    fs::write(
        worktree.join("tests/ignored.rs"),
        "#[test]\n#[ignore]\nfn ignored_failure() { panic!(\"ignored test executed\"); }\n#[test]\nfn ordinary_pass() {}\n",
    )
    .unwrap();
    runtime.git_fixture(&["add", "."]).unwrap();
    runtime
        .git_fixture(&["commit", "--quiet", "-m", "cargo runner fixture"])
        .unwrap();
    let git = common::find_executable("git").expect("git is available for TestRuntime");
    let (mut launch, runtime_dir, _) = worktree_exec_launch(
        &runtime,
        &worktree,
        "cargo test --tests -- --ignored",
        "",
        &git,
    );
    launch.kind = LaunchKind::Gate {
        gate: GateIdentity(Digest::of(&"cargo-test-gate")),
        command: "cargo test --tests -- --ignored".into(),
        required_environment: String::new(),
        runner: Some(GateRunnerKind::CargoTest),
    };
    launch.timeout_secs = 120;
    launch.build_input = Some(thala_domain::agent::BuildInputKind::CurrentCandidate);
    let mut config = common::daemon_config(&runtime).unwrap();
    config.toolchain_executables.insert(
        "cargo".into(),
        common::direct_rust_toolchain()
            .unwrap()
            .0
            .to_string_lossy()
            .into_owned(),
    );
    let (exit, _, artifacts, build_succeeded, verified, _) =
        common::run_gate(&launch, &config, &runtime_dir).unwrap();
    assert_ne!(exit, Some(0), "{}", common::gate_diagnostics(&runtime_dir));
    assert_eq!(
        build_succeeded,
        Some(true),
        "{}",
        common::gate_diagnostics(&runtime_dir)
    );
    assert_eq!(
        verified,
        Some(true),
        "{}",
        common::gate_diagnostics(&runtime_dir)
    );
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(
            fs::metadata(runtime_dir.join("gate-build.jsonl"))
                .unwrap()
                .permissions()
                .mode()
                & 0o777,
            0o640
        );
    }
    let artifacts = artifacts.unwrap_or_else(|| {
        panic!(
            "cargo test did not record built artifacts\n{}",
            common::gate_diagnostics(&runtime_dir)
        )
    });
    assert_eq!(artifacts.len(), 1);
    let artifact_path = worktree.join(&artifacts[0].path);
    let artifact_bytes = fs::read(&artifact_path).unwrap_or_else(|error| {
        panic!(
            "could not read actual test artifact {}: {error}\n{}",
            artifact_path.display(),
            common::gate_diagnostics(&runtime_dir)
        )
    });
    assert_eq!(
        artifacts[0].digest,
        thala_git::worktree::raw_bytes_digest(&artifact_bytes)
    );
    let output = fs::read_to_string(runtime_dir.join("stdout.log")).unwrap();
    assert!(output.contains("ignored_failure"));
    assert!(output.contains("test result: FAILED"));

    fs::remove_dir_all(worktree.join("target")).unwrap();
    let generated_lock = worktree.join("Cargo.lock");
    if generated_lock.exists() {
        fs::remove_file(generated_lock).unwrap();
    }
    common::write_launch(&runtime_dir, &launch).unwrap();
    let terminal = common::run_wrapper(runtime_dir.join("launch.json"), &config).unwrap();
    assert_ne!(
        terminal.exit_code,
        Some(0),
        "{}",
        common::gate_diagnostics(&runtime_dir)
    );
    let build_location = terminal.build_location.unwrap();
    assert_eq!(build_location.artifacts_verified, Some(true));
    assert!(
        thala_domain::agent::actual_build_from_location(&build_location).is_some(),
        "build location cannot bind: {build_location:#?}"
    );
}

#[cfg(unix)]
#[test]
fn c4_1302_cargo_cancel_stops_before_starting_later_artifacts() {
    let runtime = common::TestRuntime::new().unwrap();
    let worktree = runtime.repo_dir.clone();
    let git = common::find_executable("git").unwrap();
    let (mut launch, runtime_dir, _) = worktree_exec_launch(
        &runtime,
        &worktree,
        "cargo test --tests --no-fail-fast",
        "",
        &git,
    );
    launch.kind = LaunchKind::Gate {
        gate: GateIdentity(Digest::of(&"cancel-between-artifacts")),
        command: "cargo test --tests --no-fail-fast".into(),
        required_environment: String::new(),
        runner: Some(GateRunnerKind::CargoTest),
    };
    let cancel = runtime_dir.join("cancel.json");
    let later_marker = runtime.root.path().join("later-artifact-started");
    let cancel_script = format!(
        "#!/bin/sh\nprintf '%s' '{{}}' > {}\nexit 0\n",
        cancel.display()
    );
    let later_script = format!(
        "#!/bin/sh\nprintf started > {}\nexit 0\n",
        later_marker.display()
    );
    let cargo = fake_cargo_emitting_artifacts(
        &runtime,
        &worktree,
        &[("a_cancel", cancel_script), ("b_later", later_script)],
    );
    let mut config = common::daemon_config(&runtime).unwrap();
    config
        .toolchain_executables
        .insert("cargo".into(), cargo.to_string_lossy().into_owned());
    let (exit, timed_out, artifacts, build_succeeded, verified, _) =
        common::run_gate(&launch, &config, &runtime_dir)
            .unwrap_or_else(|error| panic!("{error}\n{}", common::gate_diagnostics(&runtime_dir)));
    assert_eq!(exit, Some(0), "{}", common::gate_diagnostics(&runtime_dir));
    assert!(!timed_out);
    assert_eq!(build_succeeded, Some(true));
    assert_eq!(verified, Some(true));
    assert_eq!(artifacts.unwrap().len(), 2);
    assert!(
        !later_marker.exists(),
        "second artifact ran after cancel.json appeared"
    );
}

#[cfg(unix)]
#[test]
fn linux_c4_1302_cargo_cancel_before_first_artifact_starts_no_artifact() {
    use std::os::unix::fs::PermissionsExt;

    let runtime = common::TestRuntime::new().unwrap();
    let worktree = runtime.repo_dir.clone();
    let git = thala_git::cli::GitCli {
        repo_dir: worktree.clone(),
        git_bin: common::find_executable("git").unwrap(),
    };
    let baseline = git.tracked_file_baseline(&worktree).unwrap();
    let runtime_dir = Path::new(&runtime.paths.runtime_root).join("gate-job");
    fs::create_dir_all(&runtime_dir).unwrap();
    thala_daemon::envelope_io::write_json_atomic(runtime_dir.join("baseline.json"), &baseline)
        .unwrap();
    let mut launch = common::launch_record(
        &runtime,
        LaunchKind::Gate {
            gate: GateIdentity(Digest::of(&"cancel-before-first-artifact")),
            command: "cargo test --tests --no-fail-fast".into(),
            required_environment: String::new(),
            runner: Some(GateRunnerKind::CargoTest),
        },
        Vec::new(),
        BTreeMap::new(),
        None,
    );
    launch.persona = Persona::Reviewer;
    launch.worktree_path = Some(worktree.to_string_lossy().into_owned());
    launch.launch_commit = Some(git.head_commit(&worktree).unwrap().unwrap());
    launch.checkout_baseline_digest = Some(Digest::of(&baseline));

    let marker = runtime.root.path().join("first-artifact-started");
    let deps = worktree.join("target/debug/deps");
    fs::create_dir_all(&deps).unwrap();
    let executable = deps.join("a_first");
    fs::write(
        &executable,
        format!(
            "#!/bin/sh\nprintf started > '{}'\nexit 0\n",
            marker.display()
        ),
    )
    .unwrap();
    fs::set_permissions(&executable, fs::Permissions::from_mode(0o755)).unwrap();
    let cancel = runtime_dir.join("cancel.json");
    let messages = [
        serde_json::json!({
            "reason": "compiler-artifact",
            "profile": {"test": true},
            "executable": executable.to_string_lossy(),
        }),
        serde_json::json!({"reason": "build-finished", "success": true}),
    ];
    let mut source = format!("#!{}\n", common::required_python().display());
    for message in messages {
        source.push_str(&format!(
            "print({})\n",
            serde_json::to_string(&serde_json::to_string(&message).unwrap()).unwrap()
        ));
    }
    // cancel.json appears after the build finishes and before any artifact is started.
    source.push_str(&format!(
        "with open({}, 'w') as stream:\n    stream.write('{{}}')\n",
        serde_json::to_string(&cancel.to_string_lossy()).unwrap()
    ));
    let cargo = runtime.root.path().join("fake-cargo");
    fs::write(&cargo, source).unwrap();
    fs::set_permissions(&cargo, fs::Permissions::from_mode(0o755)).unwrap();
    let mut config = common::daemon_config(&runtime).unwrap();
    config
        .toolchain_executables
        .insert("cargo".into(), cargo.to_string_lossy().into_owned());
    let (exit, timed_out, artifacts, build_succeeded, _verified, _) =
        common::run_gate(&launch, &config, &runtime_dir)
            .unwrap_or_else(|error| panic!("{error}\n{}", common::gate_diagnostics(&runtime_dir)));
    assert_eq!(
        build_succeeded,
        Some(true),
        "{}",
        common::gate_diagnostics(&runtime_dir)
    );
    assert!(!timed_out);
    assert_eq!(artifacts.map(|items| items.len()), Some(1));
    assert_eq!(exit, Some(0));
    assert!(
        !marker.exists(),
        "artifact started although cancel.json already existed"
    );
}

#[cfg(unix)]
#[test]
fn c4_1302_cargo_artifact_replaced_by_symlink_is_recorded_unverified() {
    let runtime = common::TestRuntime::new().unwrap();
    let worktree = runtime.repo_dir.clone();
    let git = common::find_executable("git").unwrap();
    let (mut launch, runtime_dir, _) =
        worktree_exec_launch(&runtime, &worktree, "cargo test --tests", "", &git);
    launch.kind = LaunchKind::Gate {
        gate: GateIdentity(Digest::of(&"artifact-symlink-replacement")),
        command: "cargo test --tests".into(),
        required_environment: String::new(),
        runner: Some(GateRunnerKind::CargoTest),
    };
    let mutate_script = "#!/bin/sh\nrm -f \"$0\"\nln -s /bin/true \"$0\"\nexit 0\n".to_owned();
    let cargo = fake_cargo_emitting_artifacts(&runtime, &worktree, &[("a_mutate", mutate_script)]);
    let mut config = common::daemon_config(&runtime).unwrap();
    config
        .toolchain_executables
        .insert("cargo".into(), cargo.to_string_lossy().into_owned());
    let (exit, timed_out, artifacts, build_succeeded, verified, _) =
        common::run_gate(&launch, &config, &runtime_dir)
            .unwrap_or_else(|error| panic!("{error}\n{}", common::gate_diagnostics(&runtime_dir)));
    assert_eq!(exit, Some(0), "{}", common::gate_diagnostics(&runtime_dir));
    assert!(!timed_out);
    assert_eq!(build_succeeded, Some(true));
    assert_eq!(verified, Some(false));
    let artifacts = artifacts.unwrap();
    assert_eq!(artifacts.len(), 1);
    assert!(!artifacts[0].unchanged_after_run);
}

#[test]
fn b3_cargo_fail_fast_rechecks_unrun_artifacts_and_keeps_build_binding() {
    let runtime = common::TestRuntime::new().unwrap();
    let worktree = runtime.repo_dir.clone();
    fs::create_dir_all(worktree.join("src")).unwrap();
    fs::create_dir_all(worktree.join("tests")).unwrap();
    fs::write(
        worktree.join("Cargo.toml"),
        "[package]\nname = \"fixture\"\nversion = \"0.1.0\"\nedition = \"2021\"\n",
    )
    .unwrap();
    fs::write(worktree.join("src/lib.rs"), "pub fn fixture() {}\n").unwrap();
    fs::write(
        worktree.join("tests/a_fail.rs"),
        "#[test] fn fail_first() { panic!(\"expected fail-fast\"); }\n",
    )
    .unwrap();
    fs::write(
        worktree.join("tests/b_pass.rs"),
        "#[test] fn must_not_run() { std::fs::write(std::env::var(\"TEST_B_PASS_MARKER\").unwrap(), \"ran\").unwrap(); }\n",
    )
    .unwrap();
    runtime.git_fixture(&["add", "."]).unwrap();
    runtime
        .git_fixture(&["commit", "--quiet", "-m", "multiple cargo artifacts"])
        .unwrap();
    let git = common::find_executable("git").expect("git is available for TestRuntime");
    let (mut launch, runtime_dir, _) =
        worktree_exec_launch(&runtime, &worktree, "cargo test --tests", "", &git);
    launch.kind = LaunchKind::Gate {
        gate: GateIdentity(Digest::of(&"cargo-fail-fast-artifacts")),
        command: "cargo test --tests".into(),
        required_environment: String::new(),
        runner: Some(GateRunnerKind::CargoTest),
    };
    launch.build_input = Some(thala_domain::agent::BuildInputKind::CurrentCandidate);
    let marker = runtime.root.path().join("b-pass-ran");
    launch.env.insert(
        "TEST_B_PASS_MARKER".into(),
        marker.to_string_lossy().into_owned(),
    );
    launch.timeout_secs = 120;
    let mut config = common::daemon_config(&runtime).unwrap();
    config.toolchain_executables.insert(
        "cargo".into(),
        common::direct_rust_toolchain()
            .unwrap()
            .0
            .to_string_lossy()
            .into_owned(),
    );
    let launch_path = common::write_launch(&runtime_dir, &launch).unwrap();
    let terminal = common::run_wrapper(&launch_path, &config).unwrap();
    assert_ne!(
        terminal.exit_code,
        Some(0),
        "{}",
        common::gate_diagnostics(&runtime_dir)
    );
    assert!(!marker.exists(), "default fail-fast still executed b_pass");
    let location = terminal.build_location.unwrap();
    assert_eq!(location.gate_build_succeeded, Some(true));
    assert_eq!(
        location.artifacts_verified,
        Some(true),
        "{}",
        common::gate_diagnostics(&runtime_dir)
    );
    assert!(location.executed_artifacts.as_ref().unwrap().len() >= 2);
    assert!(
        thala_domain::agent::actual_build_from_location(&location).is_some(),
        "unchanged, unrun Cargo artifacts should retain build binding: {location:#?}"
    );
}

#[test]
fn b3_cargo_rechecks_earlier_artifact_after_later_test_mutates_it() {
    let runtime = common::TestRuntime::new().unwrap();
    let worktree = runtime.repo_dir.clone();
    fs::create_dir_all(worktree.join("src")).unwrap();
    fs::create_dir_all(worktree.join("tests")).unwrap();
    fs::write(
        worktree.join("Cargo.toml"),
        "[package]\nname = \"fixture\"\nversion = \"0.1.0\"\nedition = \"2021\"\n",
    )
    .unwrap();
    fs::write(worktree.join("src/lib.rs"), "pub fn fixture() {}\n").unwrap();
    fs::write(
        worktree.join("tests/a_record_path.rs"),
        "#[test] fn record_path() { std::fs::write(std::env::var(\"TEST_ARTIFACT_RECORD\").unwrap(), std::env::current_exe().unwrap().to_string_lossy().as_bytes()).unwrap(); }\n",
    )
    .unwrap();
    fs::write(
        worktree.join("tests/z_mutate_earlier.rs"),
        "#[test] fn mutate_earlier_artifact() { let path = std::fs::read_to_string(std::env::var(\"TEST_ARTIFACT_RECORD\").unwrap()).unwrap(); std::fs::write(path, b\"mutated after earlier test\").unwrap(); }\n",
    )
    .unwrap();
    runtime.git_fixture(&["add", "."]).unwrap();
    runtime
        .git_fixture(&[
            "commit",
            "--quiet",
            "-m",
            "later test mutates earlier artifact",
        ])
        .unwrap();
    let git = common::find_executable("git").expect("git is available for TestRuntime");
    let (mut launch, runtime_dir, _) =
        worktree_exec_launch(&runtime, &worktree, "cargo test --tests", "", &git);
    launch.kind = LaunchKind::Gate {
        gate: GateIdentity(Digest::of(&"cargo-mutated-earlier-artifact")),
        command: "cargo test --tests".into(),
        required_environment: String::new(),
        runner: Some(GateRunnerKind::CargoTest),
    };
    launch.build_input = Some(thala_domain::agent::BuildInputKind::CurrentCandidate);
    let marker = runtime.root.path().join("artifact-record.txt");
    launch.env.insert(
        "TEST_ARTIFACT_RECORD".into(),
        marker.to_string_lossy().into_owned(),
    );
    launch.timeout_secs = 120;
    let mut config = common::daemon_config(&runtime).unwrap();
    config.toolchain_executables.insert(
        "cargo".into(),
        common::direct_rust_toolchain()
            .unwrap()
            .0
            .to_string_lossy()
            .into_owned(),
    );
    let launch_path = common::write_launch(&runtime_dir, &launch).unwrap();
    let terminal = common::run_wrapper(&launch_path, &config).unwrap();
    assert_eq!(
        terminal.exit_code,
        Some(0),
        "{}",
        common::gate_diagnostics(&runtime_dir)
    );
    let location = terminal.build_location.unwrap();
    assert_eq!(
        location.artifacts_verified,
        Some(false),
        "{}",
        common::gate_diagnostics(&runtime_dir)
    );
    assert_eq!(
        thala_domain::agent::actual_build_from_location(&location),
        None
    );
    let artifacts = location.executed_artifacts.unwrap();
    assert!(artifacts.len() >= 2);
    assert!(!artifacts[0].unchanged_after_run);
}

#[test]
fn c4_1302_cargo_partial_artifacts_with_compile_failure_is_not_pass() {
    let runtime = common::TestRuntime::new().unwrap();
    let worktree = runtime.repo_dir.clone();
    fs::write(
        worktree.join("Cargo.toml"),
        "[workspace]\nmembers = [\"a\", \"b\"]\nresolver = \"2\"\n",
    )
    .unwrap();
    fs::create_dir_all(worktree.join("a/tests")).unwrap();
    fs::create_dir_all(worktree.join("b/src")).unwrap();
    fs::write(
        worktree.join("a/Cargo.toml"),
        "[package]\nname = \"a\"\nversion = \"0.1.0\"\nedition = \"2021\"\n",
    )
    .unwrap();
    fs::write(worktree.join("a/src.rs"), "pub fn fixture() {}\n").unwrap();
    fs::write(
        worktree.join("a/tests/marker.rs"),
        "#[test] fn must_not_run() { let marker = std::env::var(\"TEST_PARTIAL_BUILD_MARKER\").unwrap(); std::fs::write(marker, \"ran\").unwrap(); }\n",
    )
    .unwrap();
    fs::write(
        worktree.join("b/Cargo.toml"),
        "[package]\nname = \"b\"\nversion = \"0.1.0\"\nedition = \"2021\"\n",
    )
    .unwrap();
    fs::write(worktree.join("b/src/lib.rs"), "pub fn broken( {\n").unwrap();
    runtime.git_fixture(&["add", "."]).unwrap();
    runtime
        .git_fixture(&["commit", "--quiet", "-m", "partial build fixture"])
        .unwrap();

    let git = common::find_executable("git").expect("git is available for TestRuntime");
    let (mut launch, runtime_dir, _) = worktree_exec_launch(
        &runtime,
        &worktree,
        "cargo test --workspace --tests",
        "",
        &git,
    );
    launch.kind = LaunchKind::Gate {
        gate: GateIdentity(Digest::of(&"partial-cargo-build-gate")),
        command: "cargo test --workspace --tests".into(),
        required_environment: String::new(),
        runner: Some(GateRunnerKind::CargoTest),
    };
    launch.build_input = Some(thala_domain::agent::BuildInputKind::CurrentCandidate);
    launch.env.insert(
        "TEST_PARTIAL_BUILD_MARKER".into(),
        runtime
            .root
            .path()
            .join("partial-test-ran")
            .to_string_lossy()
            .into_owned(),
    );
    launch.timeout_secs = 120;
    let mut config = common::daemon_config(&runtime).unwrap();
    config.toolchain_executables.insert(
        "cargo".into(),
        common::direct_rust_toolchain()
            .unwrap()
            .0
            .to_string_lossy()
            .into_owned(),
    );
    let launch_path = common::write_launch(&runtime_dir, &launch).unwrap();

    let terminal = common::run_wrapper(&launch_path, &config).unwrap();
    let location = terminal.build_location.unwrap();
    assert_eq!(terminal.exit_code, Some(101));
    assert_eq!(location.gate_build_succeeded, Some(false));
    assert_eq!(location.executed_artifacts, Some(Vec::new()));
    assert_eq!(location.artifacts_verified, Some(true));
    assert!(thala_domain::agent::actual_build_from_location(&location).is_some());
    assert!(!runtime.root.path().join("partial-test-ran").exists());
}

#[cfg(unix)]
#[test]
fn ci_cargo_wrapper_child_runs_wrapper() {
    let (Some(launch), Some(config)) = (
        std::env::var_os("THALA_CARGO_CHILD_LAUNCH"),
        std::env::var_os("THALA_CARGO_CHILD_CONFIG"),
    ) else {
        return;
    };
    let launch_record: thala_domain::job::LaunchRecord =
        thala_daemon::envelope_io::read_json(&launch).unwrap();
    thala_daemon::platform::unix::authorize_test_wrapper_reaper(&launch_record.nonce);
    let config = thala_daemon::config::load_config(config).unwrap();
    common::run_wrapper(launch, &config).unwrap();
}

#[cfg(unix)]
fn cargo_straggler_fixture(runtime: &common::TestRuntime, root_mode: bool) {
    use std::os::unix::fs::MetadataExt;
    use std::os::unix::fs::PermissionsExt;

    let worktree = if root_mode {
        let path = PathBuf::from(&runtime.paths.worktree_root).join("job-test");
        fs::remove_dir(&path).unwrap();
        runtime
            .git_fixture(&[
                "worktree",
                "add",
                "--detach",
                path.to_str().unwrap(),
                "HEAD",
            ])
            .unwrap();
        fn set_job_tree(path: &Path) {
            let metadata = fs::symlink_metadata(path).unwrap();
            if metadata.is_dir() {
                thala_daemon::platform::unix::set_owner(
                    path,
                    common::TEST_JOB_UID,
                    common::TEST_CORE_GID,
                )
                .unwrap();
                fs::set_permissions(path, fs::Permissions::from_mode(0o750)).unwrap();
                for entry in fs::read_dir(path).unwrap() {
                    set_job_tree(&entry.unwrap().path());
                }
            } else {
                thala_daemon::platform::unix::set_owner(
                    path,
                    common::TEST_JOB_UID,
                    common::TEST_CORE_GID,
                )
                .unwrap();
                let mode = if metadata.permissions().mode() & 0o111 != 0 {
                    0o750
                } else {
                    0o640
                };
                fs::set_permissions(path, fs::Permissions::from_mode(mode)).unwrap();
            }
        }
        set_job_tree(&path);
        thala_daemon::platform::unix::set_owner(&path, common::TEST_JOB_UID, common::TEST_CORE_GID)
            .unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o710)).unwrap();
        path
    } else {
        runtime.repo_dir.clone()
    };
    let git = common::find_executable("git").expect("git is available for TestRuntime");
    let (mut launch, runtime_dir, baseline) =
        worktree_exec_launch(runtime, &worktree, "cargo test --tests", "", &git);
    launch.kind = LaunchKind::Gate {
        gate: GateIdentity(Digest::of(&"cargo-straggler-gate")),
        command: "cargo test --tests".into(),
        required_environment: String::new(),
        runner: Some(GateRunnerKind::CargoTest),
    };
    launch.build_input = Some(thala_domain::agent::BuildInputKind::CurrentCandidate);
    if root_mode {
        launch.isolation = thala_domain::job::JobIsolation::UidSeparated;
        launch.uid_gid = Some((common::TEST_JOB_UID, common::TEST_JOB_GID));
    }
    let python = common::find_python().expect("Python 3 was not found on the runner PATH");
    let sleep = common::find_executable("sleep").expect("sleep is available on Linux");
    let fake_cargo = runtime.fake_harness_dir.join("cargo-straggler-fixture");
    let artifacts_path = runtime_dir.join("gate-artifacts.json");
    let python_source = format!(
        r###"#!{}
import json, os, pathlib, subprocess
artifact = pathlib.Path.cwd() / "target/debug/deps/fixture-test"
artifact.parent.mkdir(parents=True, exist_ok=True)
artifact.write_bytes(b"#!/bin/sh\nprintf '# changed\\n' > \"$0\"\nexit 0\n")
os.chmod(artifact, 0o755)
subprocess.Popen([{}, "30"], stdin=subprocess.DEVNULL, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
denied = False
try:
    open({}, "w").write("forged")
except PermissionError:
    denied = True
print(json.dumps({{"reason":"compiler-artifact","profile":{{"test":True}},"executable":str(artifact)}}, separators=(",", ":")))
print(json.dumps({{"reason":"build-finished","success":True,"runtime_write_denied":denied}}, separators=(",", ":")))
"###,
        python.display(),
        serde_json::to_string(&sleep.to_string_lossy()).unwrap(),
        serde_json::to_string(&artifacts_path.to_string_lossy()).unwrap(),
    );
    fs::write(&fake_cargo, python_source).unwrap();
    fs::set_permissions(&fake_cargo, fs::Permissions::from_mode(0o755)).unwrap();
    let mut config = common::daemon_config(runtime).unwrap();
    config
        .toolchain_executables
        .insert("cargo".into(), fake_cargo.to_string_lossy().into_owned());
    let launch_path = common::write_launch(&runtime_dir, &launch).unwrap();
    thala_daemon::envelope_io::write_json_atomic(runtime_dir.join("baseline.json"), &baseline)
        .unwrap();
    let config_path = runtime.root.path().join("cargo-straggler-config.json");
    fs::write(&config_path, serde_json::to_vec(&config).unwrap()).unwrap();

    let mut child = std::process::Command::new(std::env::current_exe().unwrap());
    child
        .args(["--exact", "ci_cargo_wrapper_child_runs_wrapper"])
        .env_clear()
        .env("THALA_CARGO_CHILD_LAUNCH", &launch_path)
        .env("THALA_CARGO_CHILD_CONFIG", &config_path)
        .env("HOME", &runtime.paths.credential_source_home)
        .env("USERPROFILE", &runtime.paths.credential_source_home)
        .env("PATH", "/usr/bin:/bin");
    thala_daemon::platform::unix::install_session_leader(&mut child);
    // The child is itself a test binary. Its harness output must not reach this test's stdout: under
    // `--test-threads=1` it would split this test's `test ... ok` line that CI counts.
    let child_log_path = runtime.root.path().join("cargo-straggler-child.log");
    let child_log = fs::File::create(&child_log_path).unwrap();
    child
        .stdout(child_log.try_clone().unwrap())
        .stderr(child_log);
    let mut child = child.spawn().unwrap();
    // A wrapper that never finishes must fail this test with evidence instead of hanging CI.
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(300);
    let status = loop {
        if let Some(status) = child.try_wait().unwrap() {
            break status;
        }
        if std::time::Instant::now() >= deadline {
            let processes = std::process::Command::new("ps")
                .args(["-eo", "pid,ppid,pgid,sid,uid,stat,etime,args"])
                .output()
                .map(|output| String::from_utf8_lossy(&output.stdout).into_owned())
                .unwrap_or_else(|error| format!("<ps failed: {error}>"));
            let listing = fs::read_dir(&runtime_dir)
                .map(|entries| {
                    entries
                        .filter_map(Result::ok)
                        .map(|entry| entry.file_name().to_string_lossy().into_owned())
                        .collect::<Vec<_>>()
                        .join(", ")
                })
                .unwrap_or_default();
            let stderr = fs::read_to_string(runtime_dir.join("stderr.log")).unwrap_or_default();
            let wrapper_stderr =
                fs::read_to_string(runtime_dir.join("wrapper.stderr.log")).unwrap_or_default();
            let build =
                fs::read_to_string(runtime_dir.join("gate-build.jsonl")).unwrap_or_default();
            // The child is a session leader, so its process group holds the wrapper's descendants.
            let _ = std::process::Command::new("kill")
                .args(["-KILL", &format!("-{}", child.id())])
                .status();
            let _ = child.wait();
            panic!(
                "wrapper child did not finish within 300 s\nruntime dir: {listing}\nstderr.log: {stderr}\nwrapper.stderr.log: {wrapper_stderr}\ngate-build.jsonl: {build}\nchild output: {}\nprocesses:\n{processes}",
                fs::read_to_string(&child_log_path).unwrap_or_default()
            );
        }
        std::thread::sleep(std::time::Duration::from_millis(50));
    };
    assert!(
        status.success(),
        "wrapper child failed: {status}; child output: {}",
        fs::read_to_string(&child_log_path).unwrap_or_default()
    );

    let terminal: thala_domain::job::TerminalRecord =
        thala_daemon::envelope_io::read_json(runtime_dir.join("terminal.json")).unwrap();
    assert_eq!(
        terminal.stragglers_killed,
        1,
        "build log: {}; stderr: {}",
        fs::read_to_string(runtime_dir.join("gate-build.jsonl")).unwrap_or_default(),
        fs::read_to_string(runtime_dir.join("stderr.log")).unwrap_or_default()
    );
    assert_eq!(terminal.exit_code, Some(0));
    let location = terminal.build_location.unwrap();
    assert_eq!(location.artifacts_verified, Some(false));
    assert!(
        thala_domain::agent::actual_build_from_location(&location).is_none(),
        "mutated test executable cannot retain its build identity"
    );
    let artifacts: Vec<thala_domain::agent::ExecutedArtifact> =
        thala_daemon::envelope_io::read_json(artifacts_path).unwrap();
    assert_eq!(artifacts.len(), 1);
    assert!(!artifacts[0].unchanged_after_run);
    if root_mode {
        let build_log = fs::read_to_string(runtime_dir.join("gate-build.jsonl")).unwrap();
        let result: serde_json::Value =
            serde_json::from_str(build_log.lines().last().unwrap()).unwrap();
        assert_eq!(result["runtime_write_denied"], true);
        assert_eq!(
            fs::metadata(runtime_dir.join("gate-artifacts.json"))
                .unwrap()
                .uid(),
            0
        );
    }
}

#[cfg(unix)]
#[test]
fn c4_1302_build_straggler_reaped_and_artifact_digest_checked_after_run() {
    let runtime = common::TestRuntime::new().unwrap();
    cargo_straggler_fixture(&runtime, false);
}

#[cfg(unix)]
#[test]
#[ignore = "requires root and the CI persona users"]
fn c4_1302_uid_build_straggler_reaped_and_artifact_digest_checked_after_run() {
    let runtime = common::TestRuntime::new_root_mode().unwrap();
    cargo_straggler_fixture(&runtime, true);
}

fn worktree_exec_launch(
    runtime: &common::TestRuntime,
    worktree: &Path,
    command: &str,
    required_environment: &str,
    git_bin: &Path,
) -> (
    thala_domain::job::LaunchRecord,
    PathBuf,
    Vec<thala_domain::job::TrackedFileBaseline>,
) {
    let git = thala_git::cli::GitCli {
        repo_dir: worktree.to_path_buf(),
        git_bin: git_bin.to_path_buf(),
    };
    let baseline = git.tracked_file_baseline(worktree).unwrap();
    let launch_commit = git.head_commit(worktree).unwrap().unwrap();
    let runtime_dir = Path::new(&runtime.paths.runtime_root).join("gate-job");
    fs::create_dir_all(&runtime_dir).unwrap();
    thala_daemon::envelope_io::write_json_atomic(runtime_dir.join("baseline.json"), &baseline)
        .unwrap();
    let mut launch = common::launch_record(
        runtime,
        LaunchKind::Gate {
            gate: GateIdentity(Digest::of(&"worktree-exec-gate")),
            command: command.into(),
            required_environment: required_environment.into(),
            runner: Some(GateRunnerKind::WorktreeExec),
        },
        Vec::new(),
        BTreeMap::new(),
        None,
    );
    launch.persona = Persona::Reviewer;
    launch.worktree_path = Some(worktree.to_string_lossy().into_owned());
    launch.launch_commit = Some(launch_commit);
    launch.checkout_baseline_digest = Some(Digest::of(&baseline));
    (launch, runtime_dir, baseline)
}

#[cfg(unix)]
fn fake_cargo_emitting_artifacts(
    runtime: &common::TestRuntime,
    worktree: &Path,
    artifacts: &[(&str, String)],
) -> PathBuf {
    use std::os::unix::fs::PermissionsExt;

    let deps = worktree.join("target/debug/deps");
    fs::create_dir_all(&deps).unwrap();
    let mut messages = vec![serde_json::json!({"reason":"build-finished","success":true})];
    for (name, source) in artifacts {
        let executable = deps.join(name);
        fs::write(&executable, source).unwrap();
        fs::set_permissions(&executable, fs::Permissions::from_mode(0o755)).unwrap();
        messages.push(serde_json::json!({
            "reason":"compiler-artifact",
            "profile":{"test":true},
            "executable":executable.to_string_lossy(),
        }));
    }
    let python = common::required_python();
    let mut source = format!("#!{}\n", python.display());
    for message in messages {
        let line = serde_json::to_string(&message).unwrap();
        source.push_str(&format!(
            "print({})\n",
            serde_json::to_string(&line).unwrap()
        ));
    }
    let cargo = runtime.root.path().join("fake-cargo");
    fs::write(&cargo, source).unwrap();
    fs::set_permissions(&cargo, fs::Permissions::from_mode(0o755)).unwrap();
    cargo
}

#[test]
fn a3_13_cargo_test_parallelism_cap_defaults_keeps_and_rejects() {
    use thala_daemon::gate_runner::{split_cargo_test_args, with_parallelism_defaults};
    // 缺少時補 8。
    let (mut build, mut test) = split_cargo_test_args("cargo test --tests").unwrap();
    with_parallelism_defaults(&mut build, &mut test);
    assert_eq!(build, ["--tests", "-j", "8"]);
    assert_eq!(test, ["--test-threads", "8"]);
    // 顯式 1～8 保留。
    let (mut build, mut test) =
        split_cargo_test_args("cargo test --tests -j 2 -- --test-threads 1").unwrap();
    with_parallelism_defaults(&mut build, &mut test);
    assert_eq!(build, ["--tests", "-j", "2"]);
    assert_eq!(test, ["--test-threads", "1"]);
    let (_, test) = split_cargo_test_args("cargo test --tests -- --test-threads 8").unwrap();
    assert_eq!(test, ["--test-threads", "8"]);
    // 超過 8 在驗證時拒絕。
    for command in [
        "cargo test --tests -j 9",
        "cargo test --tests --jobs 16",
        "cargo test --tests -- --test-threads 9",
    ] {
        assert!(split_cargo_test_args(command).is_err(), "{command}");
    }
}

#[cfg(unix)]
#[test]
#[ignore = "requires root and the CI persona users"]
fn managed_local_uid_git_layout_preserves_objects_and_rejects_replacements() {
    use std::os::unix::fs::{symlink, MetadataExt, PermissionsExt};
    let runtime = common::TestRuntime::new_root_mode().unwrap();
    let mut config = common::daemon_config(&runtime).unwrap();
    config.managed_release = true;
    let git = runtime.repo_dir.join(".git");
    let worktrees = git.join("worktrees");
    let backups = Path::new(&runtime.paths.state_dir).join("backups");
    fs::remove_dir_all(&worktrees).unwrap();
    if backups.exists() {
        fs::remove_dir_all(&backups).unwrap();
    }
    let objects = git.join("objects");
    let before = fs::symlink_metadata(&objects).unwrap();
    let object = objects.join("layout-test-object");
    fs::write(&object, b"synthetic object").unwrap();
    fs::set_permissions(&object, fs::Permissions::from_mode(0o644)).unwrap();
    let object_before = fs::symlink_metadata(&object).unwrap();
    for _ in 0..2 {
        thala_daemon::layout::ensure_missing(&config).unwrap();
    }
    for (path, mode) in [(&worktrees, 0o755), (&backups, 0o700)] {
        let metadata = fs::symlink_metadata(path).unwrap();
        assert_eq!(
            (metadata.uid(), metadata.gid(), metadata.mode() & 0o7777),
            (common::TEST_CORE_UID, common::TEST_CORE_GID, mode)
        );
    }
    assert!(worktrees.join(".keep/locked").is_file());
    let after = fs::symlink_metadata(&objects).unwrap();
    assert_eq!(
        (before.uid(), before.gid(), before.mode()),
        (after.uid(), after.gid(), after.mode())
    );
    let object_after = fs::symlink_metadata(&object).unwrap();
    assert_eq!(
        (
            object_before.uid(),
            object_before.gid(),
            object_before.mode()
        ),
        (object_after.uid(), object_after.gid(), object_after.mode())
    );
    let refs = git.join("refs");
    fs::set_permissions(&refs, fs::Permissions::from_mode(0o775)).unwrap();
    assert!(thala_daemon::layout::ensure_missing(&config)
        .unwrap_err()
        .to_string()
        .contains("refs"));
    assert_eq!(fs::metadata(&refs).unwrap().mode() & 0o7777, 0o775);
    fs::set_permissions(&refs, fs::Permissions::from_mode(0o750)).unwrap();
    let hooks = git.join("hooks");
    thala_daemon::platform::unix::set_owner(&hooks, common::TEST_JOB_UID, common::TEST_JOB_GID)
        .unwrap();
    assert!(thala_daemon::layout::ensure_missing(&config)
        .unwrap_err()
        .to_string()
        .contains("hooks"));
    assert_eq!(fs::metadata(&hooks).unwrap().uid(), common::TEST_JOB_UID);
    thala_daemon::platform::unix::set_owner(&hooks, common::TEST_CORE_UID, common::TEST_CORE_GID)
        .unwrap();
    fs::remove_dir(&backups).unwrap();
    let target = runtime.root.path().join("backup-target");
    fs::create_dir(&target).unwrap();
    symlink(&target, &backups).unwrap();
    assert!(thala_daemon::layout::ensure_missing(&config)
        .unwrap_err()
        .to_string()
        .contains("backups"));
    assert!(fs::symlink_metadata(&backups)
        .unwrap()
        .file_type()
        .is_symlink());
    config.managed_release = false;
    fs::set_permissions(&refs, fs::Permissions::from_mode(0o775)).unwrap();
    thala_daemon::layout::ensure_missing(&config).unwrap();
    assert_eq!(fs::metadata(&refs).unwrap().mode() & 0o7777, 0o775);
    assert!(fs::symlink_metadata(&backups)
        .unwrap()
        .file_type()
        .is_symlink());
}

#[cfg(target_os = "linux")]
#[test]
#[ignore = "需要 Linux root 與 CI 的 Core／persona 帳號；只在主機第 14 步與 CI root-mode 步驟執行"]
fn managed_local_uid_database_mode_rejects_without_modification() {
    use std::os::unix::fs::{MetadataExt, PermissionsExt};
    let runtime = common::TestRuntime::new_root_mode().unwrap();
    let mut config = common::daemon_config(&runtime).unwrap();
    config.managed_release = true;
    fs::set_permissions(runtime.root.path(), fs::Permissions::from_mode(0o711)).unwrap();
    let state = Path::new(&runtime.paths.state_dir);
    thala_daemon::platform::unix::set_owner(state, common::TEST_CORE_UID, common::TEST_CORE_GID)
        .unwrap();
    let metadata = fs::metadata(state).unwrap();
    assert_eq!(
        (metadata.uid(), metadata.gid(), metadata.mode() & 0o7777),
        (common::TEST_CORE_UID, common::TEST_CORE_GID, 0o700)
    );
    let database = PathBuf::from(&config.paths.state_db);
    thala_daemon::platform::unix::run_as_uid(
        common::TEST_CORE_UID,
        common::TEST_CORE_GID,
        move || {
            thala_store::connection::open_path(&database)
                .map(drop)
                .map_err(std::io::Error::other)
        },
    )
    .unwrap();
    let db = Path::new(&config.paths.state_db);
    for suffix in ["", "-wal", "-shm", "-journal"] {
        let path = PathBuf::from(format!("{}{suffix}", db.display()));
        if path.exists() {
            let metadata = fs::metadata(path).unwrap();
            assert_eq!(
                (metadata.uid(), metadata.gid()),
                (common::TEST_CORE_UID, common::TEST_CORE_GID)
            );
        } else {
            assert!(!suffix.is_empty());
        }
    }
    fs::set_permissions(db, fs::Permissions::from_mode(0o644)).unwrap();
    let before = fs::metadata(db).unwrap();
    let run = |config: &thala_daemon::config::DaemonConfig| {
        thala_daemon::db::open_or_init(
            config,
            Path::new("unused"),
            &thala_domain::release::VolumeSetVerdict::Ready,
            None,
            &Default::default(),
        )
    };
    let error = run(&config).unwrap_err();
    assert_eq!(error.kind(), std::io::ErrorKind::PermissionDenied);
    assert!(error.to_string().contains("0600"));
    let after = fs::metadata(db).unwrap();
    assert_eq!(
        (before.mode(), before.uid(), before.gid(), before.ino()),
        (after.mode(), after.uid(), after.gid(), after.ino())
    );
    config.managed_release = false;
    run(&config).unwrap();
    let after = fs::metadata(db).unwrap();
    assert_eq!((after.mode() & 0o7777, after.ino()), (0o600, before.ino()));
}

#[cfg(target_os = "linux")]
#[test]
#[ignore = "需要 Linux root 與 CI 的 Core／persona 帳號；只在主機第 14 步與 CI root-mode 步驟執行"]
fn managed_local_uid_missing_marker_rejects_existing_database() {
    use std::os::unix::fs::{MetadataExt, PermissionsExt};
    let runtime = common::TestRuntime::new_root_mode().unwrap();
    let mut config = common::daemon_config(&runtime).unwrap();
    config.managed_release = true;
    fs::set_permissions(runtime.root.path(), fs::Permissions::from_mode(0o711)).unwrap();
    let state = Path::new(&runtime.paths.state_dir);
    thala_daemon::platform::unix::set_owner(state, common::TEST_CORE_UID, common::TEST_CORE_GID)
        .unwrap();
    let metadata = fs::metadata(state).unwrap();
    assert_eq!(
        (metadata.uid(), metadata.gid(), metadata.mode() & 0o7777),
        (common::TEST_CORE_UID, common::TEST_CORE_GID, 0o700)
    );
    let database = PathBuf::from(&config.paths.state_db);
    thala_daemon::platform::unix::run_as_uid(
        common::TEST_CORE_UID,
        common::TEST_CORE_GID,
        move || {
            thala_store::connection::open_path(&database)
                .map(drop)
                .map_err(std::io::Error::other)
        },
    )
    .unwrap();
    fs::set_permissions(&config.paths.state_db, fs::Permissions::from_mode(0o600)).unwrap();
    for suffix in ["", "-wal", "-shm", "-journal"] {
        let path = PathBuf::from(format!("{}{suffix}", config.paths.state_db));
        if path.exists() {
            let metadata = fs::metadata(path).unwrap();
            assert_eq!(
                (metadata.uid(), metadata.gid()),
                (common::TEST_CORE_UID, common::TEST_CORE_GID)
            );
            if suffix.is_empty() {
                assert_eq!(metadata.mode() & 0o7777, 0o600);
            }
        } else {
            assert!(!suffix.is_empty());
        }
    }
    let error = thala_daemon::volume::check_identity(&config).unwrap_err();
    assert_eq!(error.kind(), std::io::ErrorKind::PermissionDenied);
    assert!(error.to_string().contains("volume-set.json"));
    assert!(!state.join("volume-set.json").exists());
    let run = |config: &thala_daemon::config::DaemonConfig| {
        thala_daemon::db::open_or_init(
            config,
            Path::new("unused"),
            &thala_domain::release::VolumeSetVerdict::Ready,
            None,
            &Default::default(),
        )
    };
    assert!(run(&config)
        .unwrap_err()
        .to_string()
        .contains("volume-set.json"));
    config.managed_release = false;
    assert_eq!(
        thala_daemon::volume::check_identity(&config).unwrap(),
        thala_domain::release::VolumeSetVerdict::Ready
    );
    run(&config).unwrap();
}
