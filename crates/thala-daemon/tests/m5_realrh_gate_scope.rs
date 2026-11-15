#![cfg(feature = "test-support")]
mod common;
use std::{
    collections::BTreeMap,
    fs,
    path::{Path, PathBuf},
};
use thala_domain::{agent::GateRunnerKind, digest::Digest, gate::GateIdentity, job::LaunchKind};

fn fixture(
    path: &str,
) -> (
    common::TestRuntime,
    thala_daemon::config::DaemonConfig,
    thala_domain::job::LaunchRecord,
    PathBuf,
) {
    let runtime = common::TestRuntime::new().unwrap();
    for (name, test) in [
        ("alpha", "#[test] fn pass() {}"),
        (
            "beta",
            "#[test] fn must_not_run_in_unit() { panic!(\"unselected package executed\"); }",
        ),
    ] {
        let directory = runtime.repo_dir.join(format!("members/{name}"));
        fs::create_dir_all(directory.join("src")).unwrap();
        fs::write(
            directory.join("Cargo.toml"),
            format!("[package]\nname = \"{name}\"\nversion = \"0.1.0\"\nedition = \"2021\"\n"),
        )
        .unwrap();
        fs::write(directory.join("src/lib.rs"), test).unwrap();
    }
    fs::write(
        runtime.repo_dir.join("Cargo.toml"),
        "[workspace]\nmembers = [\"members/alpha\", \"members/beta\"]\nresolver = \"2\"\n",
    )
    .unwrap();
    fs::write(runtime.repo_dir.join("Cargo.lock"), "version = 3\n[[package]]\nname = \"alpha\"\nversion = \"0.1.0\"\n[[package]]\nname = \"beta\"\nversion = \"0.1.0\"\n").unwrap();
    runtime.git_fixture(&["add", "."]).unwrap();
    runtime
        .git_fixture(&["commit", "-qm", "workspace base"])
        .unwrap();
    let base = thala_git::cli::GitCli::open(runtime.repo_dir.clone())
        .unwrap()
        .head_commit(&runtime.repo_dir)
        .unwrap()
        .unwrap()
        .to_string();
    fs::write(
        runtime.repo_dir.join(path),
        "// candidate change\n#[test] fn candidate_pass() {}\n",
    )
    .unwrap();
    runtime.git_fixture(&["add", "."]).unwrap();
    runtime
        .git_fixture(&["commit", "-qm", "candidate change"])
        .unwrap();
    let git = thala_git::cli::GitCli::open(runtime.repo_dir.clone()).unwrap();
    let baseline = git.tracked_file_baseline(&runtime.repo_dir).unwrap();
    let runtime_dir = Path::new(&runtime.paths.runtime_root).join("scope-job");
    fs::create_dir_all(&runtime_dir).unwrap();
    thala_daemon::envelope_io::write_json_atomic(runtime_dir.join("baseline.json"), &baseline)
        .unwrap();
    let mut launch = common::launch_record(
        &runtime,
        LaunchKind::Gate {
            gate: GateIdentity(Digest::of(&"scope-gate")),
            command: "cargo test --locked --lib".into(),
            required_environment: "runner=cargo-test\nscope=changed-crates".into(),
            runner: Some(GateRunnerKind::CargoTest),
        },
        Vec::new(),
        BTreeMap::new(),
        None,
    );
    launch.worktree_path = Some(runtime.repo_dir.to_string_lossy().into_owned());
    launch.launch_commit = git.head_commit(&runtime.repo_dir).unwrap();
    launch.checkout_baseline_digest = Some(Digest::of(&baseline));
    launch.env.insert("CARGO_GATE_BASE_COMMIT".into(), base);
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
    (runtime, config, launch, runtime_dir)
}

#[test]
fn m5_realrh_r39_runner_selects_real_changed_package_and_records_evidence() {
    let (_runtime, config, launch, directory) = fixture("members/alpha/src/lib.rs");
    let (exit, timed_out, _, built, verified, _) =
        common::run_gate(&launch, &config, &directory).unwrap();
    assert_eq!(exit, Some(0), "{}", common::gate_diagnostics(&directory));
    assert!(!timed_out);
    assert_eq!((built, verified), (Some(true), Some(true)));
    let scope: serde_json::Value =
        thala_daemon::envelope_io::read_json(directory.join("gate-scope.json")).unwrap();
    assert_eq!(scope["selection"], "packages");
    assert_eq!(scope["packages"], serde_json::json!(["alpha"]));
    assert!(scope["fallback_reason"].is_null());
}

#[test]
fn m5_realrh_r39_docs_only_falls_back_and_executes_failing_workspace_test() {
    let (_runtime, config, launch, directory) = fixture("README.md");
    let (exit, _, _, built, verified, _) = common::run_gate(&launch, &config, &directory).unwrap();
    assert_ne!(exit, Some(0), "empty scope must never pass");
    assert_eq!(
        (built, verified),
        (Some(true), Some(true)),
        "{}",
        common::gate_diagnostics(&directory)
    );
    let scope: serde_json::Value =
        thala_daemon::envelope_io::read_json(directory.join("gate-scope.json")).unwrap();
    assert_eq!(scope["selection"], "workspace");
    assert_eq!(scope["packages"], serde_json::json!(["alpha", "beta"]));
    assert!(scope["fallback_reason"].is_string());
}

#[test]
fn m5_realrh_r39_missing_base_is_rejected_without_running_tests() {
    let (_runtime, config, mut launch, directory) = fixture("members/alpha/src/lib.rs");
    launch.env.remove("CARGO_GATE_BASE_COMMIT");
    assert!(common::run_gate(&launch, &config, &directory).is_err());
    assert!(!directory.join("gate-build.jsonl").exists());
}

#[test]
fn m5_realrh_r39_scope_passes_wrapper_validation_and_persists_payload() {
    let (runtime, config, mut launch, directory) = fixture("members/alpha/src/lib.rs");
    launch.build_input = Some(thala_domain::agent::BuildInputKind::CurrentCandidate);
    launch.worktrees_before = thala_git::cli::GitCli::open(runtime.repo_dir.clone())
        .unwrap()
        .worktree_list()
        .unwrap()
        .into_iter()
        .map(|record| record.path)
        .collect();
    let path = common::write_launch(&directory, &launch).unwrap();
    let terminal = common::run_wrapper(path, &config).unwrap();
    assert_eq!(terminal.exit_code, Some(0), "{terminal:#?}");
    assert!(!terminal
        .failure_markers
        .contains(&thala_domain::agent::FailureMarker::ConfigInvalid));
    assert_eq!(
        terminal.payload.as_ref().unwrap()["gate_scope"]["packages"],
        serde_json::json!(["alpha"])
    );
    assert!(
        directory.join("runtime.json").is_file(),
        "wrapper validation must publish a runtime"
    );
}
