#![cfg(feature = "test-support")]

mod common;

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

use thala_domain::agent::GateRunnerKind;
use thala_domain::digest::Digest;
use thala_domain::gate::GateIdentity;
use thala_domain::job::LaunchKind;
use thala_domain::persona::Persona;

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
    ] {
        assert!(
            thala_daemon::gate_runner::split_cargo_test_args(command).is_err(),
            "unexpectedly accepted {command:?}"
        );
    }
}

#[test]
fn s8_2_command_tables_load_and_static_checks_are_callable() {
    let tables = thala_daemon::agents::load_harness_command_tables(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/harness"
    ))
    .unwrap();
    assert_eq!(tables.len(), 3);
    assert!(tables
        .iter()
        .all(thala_daemon::agents::harness_table_free_commands_valid));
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

#[cfg(unix)]
#[test]
fn c4_1302_worktree_exec_records_loaded_package_and_raw_entry_digest() {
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
    let (launch, runtime_dir, baseline) =
        worktree_exec_launch(&runtime, &worktree, "check.py", "package=fixture_pkg");
    let mut config = common::daemon_config(&runtime).unwrap();
    config
        .toolchain_executables
        .insert("python3".into(), "/usr/bin/python3".into());
    let mut stdout = thala_daemon::envelope_io::append_log(runtime_dir.join("stdout.log")).unwrap();
    let mut stderr = thala_daemon::envelope_io::append_log(runtime_dir.join("stderr.log")).unwrap();
    let (exit, artifacts, _, verified, _) = thala_daemon::gate_runner::run_gate(
        &launch,
        &config,
        &runtime_dir,
        &mut stdout,
        &mut stderr,
    )
    .unwrap();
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
fn c4_1302_worktree_exec_python_child_is_not_verified() {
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
    let (launch, runtime_dir, _) =
        worktree_exec_launch(&runtime, &worktree, "check.py", "package=fixture_pkg");
    let mut config = common::daemon_config(&runtime).unwrap();
    config
        .toolchain_executables
        .insert("python3".into(), "/usr/bin/python3".into());
    let mut stdout = thala_daemon::envelope_io::append_log(runtime_dir.join("stdout.log")).unwrap();
    let mut stderr = thala_daemon::envelope_io::append_log(runtime_dir.join("stderr.log")).unwrap();
    let (exit, _, _, verified, _) = thala_daemon::gate_runner::run_gate(
        &launch,
        &config,
        &runtime_dir,
        &mut stdout,
        &mut stderr,
    )
    .unwrap();
    assert_eq!(exit, Some(0));
    assert_eq!(verified, Some(false));
}

#[cfg(unix)]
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
    let (mut launch, runtime_dir, _) =
        worktree_exec_launch(&runtime, &worktree, "cargo test --tests -- --ignored", "");
    launch.kind = LaunchKind::Gate {
        gate: GateIdentity(Digest::of(&"cargo-test-gate")),
        command: "cargo test --tests -- --ignored".into(),
        required_environment: String::new(),
        runner: Some(GateRunnerKind::CargoTest),
    };
    launch.timeout_secs = 120;
    let mut config = common::daemon_config(&runtime).unwrap();
    config
        .toolchain_executables
        .insert("cargo".into(), env!("CARGO").to_owned());
    let mut stdout = thala_daemon::envelope_io::append_log(runtime_dir.join("stdout.log")).unwrap();
    let mut stderr = thala_daemon::envelope_io::append_log(runtime_dir.join("stderr.log")).unwrap();
    let (exit, artifacts, build_succeeded, verified, _) = thala_daemon::gate_runner::run_gate(
        &launch,
        &config,
        &runtime_dir,
        &mut stdout,
        &mut stderr,
    )
    .unwrap();
    assert_ne!(exit, Some(0));
    assert_eq!(build_succeeded, Some(true));
    assert_eq!(verified, Some(false));
    assert_eq!(artifacts.unwrap().len(), 1);
    let output = fs::read_to_string(runtime_dir.join("stdout.log")).unwrap();
    assert!(output.contains("ignored_failure"));
    assert!(output.contains("test result: FAILED"));
}

fn worktree_exec_launch(
    runtime: &common::TestRuntime,
    worktree: &Path,
    command: &str,
    required_environment: &str,
) -> (
    thala_domain::job::LaunchRecord,
    PathBuf,
    Vec<thala_domain::job::TrackedFileBaseline>,
) {
    let git = thala_git::cli::GitCli {
        repo_dir: worktree.to_path_buf(),
        git_bin: PathBuf::from("/usr/bin/git"),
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
