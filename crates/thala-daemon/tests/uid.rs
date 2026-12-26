#![cfg(feature = "test-support")]

mod common;

#[cfg(unix)]
use std::path::Path;
use std::path::PathBuf;

#[cfg(unix)]
mod m4_wp8_gate_diagnostics {
    use super::common;
    use std::path::{Path, PathBuf};
    use thala_domain::agent::GateRunnerKind;
    use thala_domain::job::LaunchKind;

    fn fixture() -> (
        common::TestRuntime,
        thala_daemon::config::DaemonConfig,
        thala_domain::job::LaunchRecord,
        PathBuf,
    ) {
        let runtime = common::TestRuntime::new().unwrap();
        std::fs::write(runtime.repo_dir.join("smoke_pkg.py"), "VALUE = 17\n").unwrap();
        std::fs::write(
            runtime.repo_dir.join("smoke.py"),
            "import smoke_pkg\nassert smoke_pkg.VALUE == 17\n",
        )
        .unwrap();
        runtime.git_fixture(&["add", "."]).unwrap();
        runtime
            .git_fixture(&["commit", "-qm", "gate diagnostic fixture"])
            .unwrap();
        let git = thala_git::cli::GitCli::open(&runtime.repo_dir).unwrap();
        let baseline = git.tracked_file_baseline(&runtime.repo_dir).unwrap();
        let mut launch = common::gate_launch(&runtime, "smoke.py");
        launch.kind = LaunchKind::Gate {
            gate: thala_domain::gate::GateIdentity(thala_domain::digest::Digest::of(&"diagnostic")),
            command: "smoke.py".into(),
            required_environment:
                "runner=worktree-exec\npackage=smoke_pkg\nAPI_TOKEN=fixture-secret".into(),
            runner: Some(GateRunnerKind::WorktreeExec),
        };
        launch.worktree_path = Some(runtime.repo_dir.display().to_string());
        launch.launch_commit = git.head_commit(&runtime.repo_dir).unwrap();
        launch.checkout_baseline_digest = Some(thala_domain::digest::Digest::of(&baseline));
        let directory = Path::new(&runtime.paths.runtime_root).join("gate-diagnostics");
        std::fs::create_dir_all(&directory).unwrap();
        thala_daemon::envelope_io::write_json_atomic(directory.join("baseline.json"), &baseline)
            .unwrap();
        let config = common::daemon_config(&runtime).unwrap();
        (runtime, config, launch, directory)
    }

    #[test]
    fn c9_gate_runner_rejections_and_io_errors_write_stderr() {
        for case in [
            "python",
            "cargo",
            "command",
            "baseline",
            "entry",
            "spawn",
            "environment",
            "cargo-build-secret",
            "cargo-test-secret",
        ] {
            let (runtime, mut config, mut launch, directory) = fixture();
            let expected = match case {
                "python" => {
                    config.toolchain_executables.remove("python3");
                    "python3"
                }
                "cargo" => {
                    config.toolchain_executables.remove("cargo");
                    if let LaunchKind::Gate {
                        command, runner, ..
                    } = &mut launch.kind
                    {
                        *command = "cargo test --tests".into();
                        *runner = Some(GateRunnerKind::CargoTest);
                    }
                    "cargo"
                }
                "command" => {
                    if let LaunchKind::Gate { command, .. } = &mut launch.kind {
                        *command = "smoke.py;true".into();
                    }
                    "command"
                }
                "baseline" => {
                    std::fs::write(runtime.repo_dir.join("smoke.py"), "raise SystemExit(0)")
                        .unwrap();
                    "baseline"
                }
                "entry" => {
                    std::fs::remove_file(runtime.repo_dir.join("smoke.py")).unwrap();
                    "No such file"
                }
                "spawn" => {
                    config.toolchain_executables.insert(
                        "python3".into(),
                        runtime
                            .root
                            .path()
                            .join("missing-python")
                            .display()
                            .to_string(),
                    );
                    "No such file"
                }
                "environment" => {
                    if let LaunchKind::Gate {
                        required_environment,
                        ..
                    } = &mut launch.kind
                    {
                        *required_environment = "HOME=fixture-secret".into();
                    }
                    "HOME"
                }
                "cargo-build-secret" => {
                    if let LaunchKind::Gate {
                        command, runner, ..
                    } = &mut launch.kind
                    {
                        *command =
                            "cargo test --tests --config=registries.private.token=fixture-secret"
                                .into();
                        *runner = Some(GateRunnerKind::CargoTest);
                    }
                    "unsupported CargoTest build argument"
                }
                "cargo-test-secret" => {
                    if let LaunchKind::Gate {
                        command, runner, ..
                    } = &mut launch.kind
                    {
                        *command =
                            "cargo test --tests -- --config=registries.private.token=fixture-secret"
                                .into();
                        *runner = Some(GateRunnerKind::CargoTest);
                    }
                    "unsupported CargoTest test argument"
                }
                _ => unreachable!(),
            };
            let result = common::run_gate(&launch, &config, &directory);
            assert!(
                result.as_ref().map_or(true, |value| value.0 == Some(101)),
                "{case}: {result:?}"
            );
            let stderr = std::fs::read_to_string(directory.join("stderr.log")).unwrap();
            assert!(
                stderr.contains(expected),
                "{case} lost its failure reason: {stderr}"
            );
            assert!(
                !stderr.contains("fixture-secret"),
                "{case} logged a secret: {stderr}"
            );
        }
    }

    #[test]
    fn c9_split_cargo_test_args_secret_rejection_omits_untrusted_words() {
        let err = thala_daemon::gate_runner::split_cargo_test_args(
            "cargo test --tests --config=registries.private.token=fixture-secret",
        )
        .unwrap_err();
        assert_eq!(err, "unsupported CargoTest build argument");
        assert!(!err.contains("fixture-secret"));

        let err = thala_daemon::gate_runner::split_cargo_test_args(
            "cargo test --tests -- --config=registries.private.token=fixture-secret",
        )
        .unwrap_err();
        assert_eq!(err, "unsupported CargoTest test argument");
        assert!(!err.contains("fixture-secret"));
    }

    #[test]
    fn c9_gate_runner_silent_process_failure_writes_exit_and_cwd() {
        let (runtime, config, mut launch, directory) = fixture();
        std::fs::write(
            runtime.repo_dir.join("smoke.py"),
            "import smoke_pkg\nraise SystemExit(101)\n",
        )
        .unwrap();
        let git = thala_git::cli::GitCli::open(&runtime.repo_dir).unwrap();
        let baseline = git.tracked_file_baseline(&runtime.repo_dir).unwrap();
        launch.checkout_baseline_digest = Some(thala_domain::digest::Digest::of(&baseline));
        thala_daemon::envelope_io::write_json_atomic(directory.join("baseline.json"), &baseline)
            .unwrap();
        let result = common::run_gate(&launch, &config, &directory).unwrap();
        assert_eq!(result.0, Some(101));
        let stderr = std::fs::read_to_string(directory.join("stderr.log")).unwrap();
        assert!(
            stderr.contains("101") && stderr.contains(&runtime.repo_dir.display().to_string()),
            "{stderr}"
        );
        assert!(!stderr.contains("fixture-secret"));
    }
}

/// Root-mode fixtures write `baseline.json` as root, but the measurement that
/// reads it runs as the Core UID (`run_as_uid(core_uid, core_gid)`). Apply the
/// runtime-file contract the wrapper uses for its own outputs (owner root,
/// group Core GID, mode 0640) so Core can read it while the job UID cannot.
#[cfg(unix)]
fn write_root_mode_baseline<T: serde::Serialize>(
    runtime_dir: &Path,
    baseline: &T,
) -> std::io::Result<()> {
    use std::os::unix::fs::PermissionsExt;

    let path = runtime_dir.join("baseline.json");
    thala_daemon::envelope_io::write_json_atomic(&path, baseline)?;
    thala_daemon::platform::unix::set_owner(&path, 0, common::TEST_CORE_GID)?;
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o640))
}

#[test]
fn test_runtime_never_points_at_real_home() {
    let runtime = common::TestRuntime::new().unwrap();
    let home = PathBuf::from(&runtime.paths.credential_source_home);
    assert!(home.starts_with(runtime.root.path()));
    assert_ne!(
        home,
        PathBuf::from(std::env::var_os("HOME").unwrap_or_default())
    );
    for path in [
        &runtime.paths.state_dir,
        &runtime.paths.runtime_root,
        &runtime.paths.worktree_root,
        &runtime.paths.job_home_root,
        &runtime.paths.skill_mount_root,
        &runtime.paths.skills_root,
        &runtime.paths.skill_cache_root,
    ] {
        assert!(PathBuf::from(path).starts_with(runtime.root.path()));
    }
}

#[cfg(unix)]
#[test]
fn s11_6_wrapper_measurement_uses_separate_tmpdir_from_job() {
    check_wrapper_measurement_tmpdir(false);
}

#[cfg(unix)]
fn check_wrapper_measurement_tmpdir(root_mode: bool) {
    use std::os::unix::fs::{MetadataExt, PermissionsExt};

    let runtime = if root_mode {
        common::TestRuntime::new_root_mode().unwrap()
    } else {
        common::TestRuntime::new().unwrap()
    };
    let mut config = common::daemon_config(&runtime).unwrap();
    let tmp = runtime.root.path().join("private-job-tmp");
    std::fs::create_dir(&tmp).unwrap();
    let mode = if root_mode { 0o700 } else { 0o500 };
    std::fs::set_permissions(&tmp, std::fs::Permissions::from_mode(mode)).unwrap();
    if root_mode {
        thala_daemon::platform::unix::set_owner(&tmp, common::TEST_JOB_UID, common::TEST_JOB_GID)
            .unwrap();
    }
    let mut launch = common::gate_launch(&runtime, "printf '%s' \"$TMPDIR\"");
    if root_mode {
        launch.isolation = thala_domain::job::JobIsolation::UidSeparated;
        launch.uid_gid = Some((common::TEST_JOB_UID, common::TEST_JOB_GID));
        launch.persona = thala_domain::persona::Persona::Reviewer;
    }
    launch
        .env
        .insert("TMPDIR".into(), tmp.display().to_string());
    // Even an ambient daemon TMPDIR may be root-private. Neither source may
    // redirect the Core measurement into a directory it cannot write.
    config
        .inherited_env
        .insert("TMPDIR".into(), tmp.display().to_string());
    let git = thala_git::cli::GitCli::open(&runtime.repo_dir).unwrap();
    let baseline = git.tracked_file_baseline(&runtime.repo_dir).unwrap();
    launch.worktree_path = Some(runtime.repo_dir.display().to_string());
    launch.launch_commit = git.head_commit(&runtime.repo_dir).unwrap();
    launch.checkout_baseline_digest = Some(thala_domain::digest::Digest::of(&baseline));
    let directory = Path::new(&runtime.paths.runtime_root).join("separate-measurement-tmp");
    let path = common::write_launch(&directory, &launch).unwrap();
    if root_mode {
        write_root_mode_baseline(&directory, &baseline).unwrap();
    } else {
        thala_daemon::envelope_io::write_json_atomic(directory.join("baseline.json"), &baseline)
            .unwrap();
    }
    let config_path = directory.join("daemon-config.json");
    std::fs::write(&config_path, serde_json::to_vec(&config).unwrap()).unwrap();
    let mut child = thala_daemon::platform::unix::spawn_wrapper_with_executable(
        Path::new(env!("CARGO_BIN_EXE_thala-daemon")),
        path.to_str().unwrap(),
        config_path.to_str().unwrap(),
        &launch,
        &config.inherited_env,
    )
    .unwrap();
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(20);
    let status = loop {
        if let Some(status) = child.try_wait().unwrap() {
            break status;
        }
        if std::time::Instant::now() >= deadline {
            let _ = child.kill();
            let _ = child.wait();
            panic!(
                "wrapper did not exit: {}",
                common::wp7::runtime_directory_diagnostic(&directory)
            );
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    };
    assert!(
        status.success(),
        "{}",
        common::wp7::runtime_directory_diagnostic(&directory)
    );
    let terminal: thala_domain::job::TerminalRecord =
        thala_daemon::envelope_io::read_json(directory.join("terminal.json")).unwrap();
    let diagnostic = std::fs::read_to_string(directory.join("stderr.log")).unwrap();
    assert_eq!(terminal.exit_code, Some(0), "{diagnostic}");
    assert_eq!(
        std::fs::read_to_string(directory.join("stdout.log")).unwrap(),
        tmp.display().to_string(),
        "the job must retain its private TMPDIR"
    );
    let location = terminal.build_location.unwrap();
    assert!(location.measured_with_isolated_git, "{diagnostic}");
    assert!(location.worktree_fresh_at_launch, "{diagnostic}");
    assert!(location.tracked_matches_baseline, "{diagnostic}");
    assert!(terminal.workspace_check.is_some(), "{diagnostic}");
    assert!(diagnostic.is_empty(), "{diagnostic}");
    let metadata = std::fs::metadata(&tmp).unwrap();
    assert_eq!(metadata.permissions().mode() & 0o777, mode);
    if root_mode {
        assert_eq!(metadata.uid(), common::TEST_JOB_UID);
    }
    std::fs::set_permissions(tmp, std::fs::Permissions::from_mode(0o700)).unwrap();
}

#[cfg(unix)]
#[test]
fn s11_6_wrapper_records_worktree_measurement_failure_reason() {
    use std::os::unix::fs::PermissionsExt;

    let runtime = common::TestRuntime::new().unwrap();
    let scenario = runtime.write_scenario(&serde_json::json!({})).unwrap();
    let environment = runtime.fake_harness_env("codex", &scenario).unwrap();
    let worktree = runtime.repo_dir.clone();
    let git = common::find_executable("git").expect("git is available for TestRuntime");
    let git_cli = thala_git::cli::GitCli {
        repo_dir: worktree.clone(),
        git_bin: git,
    };
    let baseline = git_cli.tracked_file_baseline(&worktree).unwrap();
    let launch_commit = git_cli.head_commit(&worktree).unwrap().unwrap();
    let runtime_dir = PathBuf::from(&runtime.paths.runtime_root).join("measurement-diagnostic");
    let mut launch = common::launch_record(
        &runtime,
        thala_domain::job::LaunchKind::Harness,
        vec!["exec".into(), "-m".into(), "gpt-6-luna".into()],
        environment.iter().cloned().collect(),
        None,
    );
    launch.worktree_path = Some(worktree.to_string_lossy().into_owned());
    launch.launch_commit = Some(launch_commit);
    launch.checkout_baseline_digest = Some(thala_domain::digest::Digest::of(&baseline));
    launch.build_input = Some(thala_domain::agent::BuildInputKind::CurrentCandidate);
    let launch_path = common::write_launch(&runtime_dir, &launch).unwrap();
    thala_daemon::envelope_io::write_json_atomic(runtime_dir.join("baseline.json"), &baseline)
        .unwrap();

    let failing_git = runtime.fake_harness_dir.join("failing-git");
    std::fs::write(
        &failing_git,
        "#!/bin/sh\necho 'injected Git measurement failure' >&2\nexit 42\n",
    )
    .unwrap();
    std::fs::set_permissions(&failing_git, std::fs::Permissions::from_mode(0o755)).unwrap();
    let mut config = common::daemon_config(&runtime).unwrap();
    config
        .toolchain_executables
        .insert("git".into(), failing_git.to_string_lossy().into_owned());

    let terminal = common::run_wrapper(&launch_path, &config).unwrap();
    let diagnostics = std::fs::read_to_string(runtime_dir.join("stderr.log")).unwrap();
    let location = terminal
        .build_location
        .expect("launch baseline requests build facts");
    assert!(!location.worktree_fresh_at_launch, "{diagnostics}");
    assert!(!location.tracked_matches_baseline, "{diagnostics}");
    assert!(
        diagnostics.contains("launch worktree cleanliness measurement failed"),
        "missing launch measurement failure reason: {diagnostics}"
    );
    assert!(
        diagnostics.contains("injected Git measurement failure"),
        "missing underlying Git error: {diagnostics}"
    );
}

#[cfg(unix)]
#[test]
fn s11_6_wrapper_logs_follow_core_readable_runtime_permissions() {
    use std::os::unix::fs::{MetadataExt, PermissionsExt};

    let runtime = common::TestRuntime::new().unwrap();
    let directory = Path::new(&runtime.paths.runtime_root).join("core-readable-logs");
    let mut launch = common::gate_launch(
        &runtime,
        "printf planner-output; printf usage-diagnostic >&2",
    );
    let identity = thala_daemon::platform::unix::current_uid_gid();
    launch.isolation = thala_domain::job::JobIsolation::UidSeparated;
    launch.uid_gid = Some(identity);
    let mut config = common::daemon_config(&runtime).unwrap();
    config.core_uid = Some(identity);
    let path = common::write_launch(&directory, &launch).unwrap();
    let config_path = directory.join("daemon-config.json");
    std::fs::write(&config_path, serde_json::to_vec(&config).unwrap()).unwrap();
    let command = common::wrapper_child_command(&path, &launch, &config, &config_path).unwrap();
    // Change only the child umask; changing the test process would race other tests.
    let mut masked = std::process::Command::new("/bin/sh");
    masked
        .args(["-c", "umask 077; exec \"$@\"", "wp8-umask"])
        .arg(command.get_program())
        .args(command.get_args())
        .env_clear()
        .envs(
            command
                .get_envs()
                .filter_map(|(key, value)| value.map(|value| (key, value))),
        );
    thala_daemon::platform::unix::install_session_leader(&mut masked);
    assert!(masked.status().unwrap().success());
    let terminal: thala_domain::job::TerminalRecord =
        thala_daemon::envelope_io::read_json(directory.join("terminal.json")).unwrap();
    assert_eq!(terminal.exit_code, Some(0));
    for (name, contents) in [
        ("stdout.log", "planner-output"),
        ("stderr.log", "usage-diagnostic"),
    ] {
        let path = directory.join(name);
        let metadata = std::fs::metadata(&path).unwrap();
        assert_eq!(metadata.gid(), identity.1);
        assert_eq!(
            metadata.permissions().mode() & 0o777,
            0o640,
            "{name} must be Core-readable, with only the wrapper holding write access"
        );
        assert_eq!(std::fs::read_to_string(path).unwrap(), contents);
    }
}

#[cfg(unix)]
#[test]
#[ignore = "requires root and the CI persona users"]
fn s11_4_runtime_dir_not_writable_by_job_uid() {
    let runtime = common::TestRuntime::new_root_mode().unwrap();
    let runtime_root = PathBuf::from(&runtime.paths.runtime_root);
    assert!(runtime_root.is_dir());
    assert!(!common::access_as_uid(
        &runtime_root,
        "-w",
        common::TEST_JOB_UID,
        common::TEST_JOB_GID
    ));
}

#[cfg(unix)]
#[test]
#[ignore = "requires root and the CI persona users"]
fn s11_6_linux_uid_mapping_is_applied_when_root() {
    let runtime = common::TestRuntime::new_root_mode().unwrap();
    let runtime_dir = PathBuf::from(&runtime.paths.runtime_root).join("uid-job");
    let denied_write = runtime_dir.join("job-write");
    let mut launch = common::gate_launch(
        &runtime,
        &format!(
            "printf 'uid=%s' \"$(id -u)\"; touch '{}'",
            denied_write.display()
        ),
    );
    launch.job_home = PathBuf::from(&runtime.paths.job_home_root)
        .join("job-test")
        .to_string_lossy()
        .into_owned();
    launch.uid_gid = Some((common::TEST_JOB_UID, common::TEST_JOB_GID));
    launch.isolation = thala_domain::job::JobIsolation::UidSeparated;
    launch.shell_program = common::find_executable("bash")
        .expect("bash is available for the Linux UID fixture")
        .to_string_lossy()
        .into_owned();
    common::assert_access_as_uid(
        Path::new(&launch.shell_program),
        "-x",
        common::TEST_JOB_UID,
        common::TEST_JOB_GID,
    );
    common::assert_access_as_uid(
        Path::new(&launch.job_home),
        "-x",
        common::TEST_JOB_UID,
        common::TEST_JOB_GID,
    );
    let launch_path = common::write_launch(&runtime_dir, &launch).unwrap();
    let config = common::daemon_config(&runtime).unwrap();
    let terminal = common::run_wrapper(&launch_path, &config).unwrap_or_else(|error| {
        let paths = [
            ("test executable", std::env::current_exe().ok()),
            ("fixture root", Some(runtime.root.path().to_path_buf())),
            ("launch", Some(launch_path.clone())),
            ("runtime directory", Some(runtime_dir.clone())),
            ("daemon config", Some(runtime_dir.join("daemon-config.json"))),
            ("runtime stdout", Some(runtime_dir.join("stdout.log"))),
            ("runtime stderr", Some(runtime_dir.join("stderr.log"))),
            ("runtime record", Some(runtime_dir.join("runtime.json"))),
            ("terminal record", Some(runtime_dir.join("terminal.json"))),
            ("job home", Some(PathBuf::from(&launch.job_home))),
            ("shell", Some(PathBuf::from(&launch.shell_program))),
        ]
        .into_iter()
        .map(|(label, path)| match path {
            Some(path) => format!(
                "{label}: {}",
                common::path_owner_and_mode_for_test(&path)
            ),
            None => format!("{label}: <current_exe unavailable>"),
        })
        .collect::<Vec<_>>()
        .join("\n");
        let (effective_uid, effective_gid) = thala_daemon::platform::unix::current_uid_gid();
        panic!(
            "root-mode UID wrapper failed: {error}; euid={effective_uid} egid={effective_gid} target_uid_gid={:?} shell={} worktree={:?}\npath owner/permission chains:\n{paths}",
            launch.uid_gid,
            launch.shell_program,
            launch.worktree_path
        )
    });
    assert_ne!(terminal.exit_code, Some(0));
    assert_eq!(
        std::fs::read_to_string(runtime_dir.join("stdout.log")).unwrap(),
        format!("uid={}", common::TEST_JOB_UID)
    );
    assert!(!common::access_as_uid(
        &runtime_dir,
        "-w",
        common::TEST_JOB_UID,
        common::TEST_JOB_GID
    ));
    assert!(!common::access_as_uid(
        &runtime_dir.join("terminal.json"),
        "-r",
        common::TEST_JOB_UID,
        common::TEST_JOB_GID
    ));
    assert!(!denied_write.exists());
    assert!(common::access_as_uid(
        &runtime_dir.join("runtime.json"),
        "-r",
        common::TEST_CORE_UID,
        common::TEST_CORE_GID
    ));
    assert!(common::access_as_uid(
        &runtime_dir.join("terminal.json"),
        "-r",
        common::TEST_CORE_UID,
        common::TEST_CORE_GID
    ));
}

#[cfg(target_os = "linux")]
#[test]
#[ignore = "requires root and the CI persona users"]
fn s11_6_uid_separated_codex_quota_collection() {
    check_codex_quota_collection(true);
}

#[cfg(target_os = "linux")]
#[test]
fn s17_2_codex_quota_collection_through_core() {
    check_codex_quota_collection(false);
}

#[cfg(target_os = "linux")]
fn quota_collection_as_core<T>(
    root_mode: bool,
    operation: impl FnOnce() -> std::io::Result<T>,
) -> std::io::Result<T>
where
    T: serde::Serialize + serde::de::DeserializeOwned,
{
    if root_mode {
        thala_daemon::platform::unix::run_as_uid(
            common::TEST_CORE_UID,
            common::TEST_CORE_GID,
            operation,
        )
    } else {
        operation()
    }
}

/// F-Q1 / WP7 adv2: same Core collection assertions with and without UID separation.
#[cfg(target_os = "linux")]
fn check_codex_quota_collection(root_mode: bool) {
    use std::collections::{BTreeMap, BTreeSet};
    use std::fs;
    use std::os::unix::fs::{MetadataExt, PermissionsExt};
    use std::os::unix::process::CommandExt;
    use std::process::{Command, Stdio};
    use std::time::{Duration, Instant};
    use thala_domain::budget::{Budget, BudgetOwner, BudgetScope, LedgerEntry, LedgerKind, Units};
    use thala_domain::ids::{BudgetId, LedgerEntryId, ReservationId, Seq};
    use thala_domain::job::{
        InputManifest, Job, JobIsolation, JobState, LaunchKind, RuntimeRecord,
    };
    use thala_domain::persona::Persona;
    use thala_store::write::{self, DispatchRecord};

    let runtime = if root_mode {
        common::TestRuntime::new_root_mode()
    } else {
        common::TestRuntime::new()
    }
    .unwrap();
    let config = common::daemon_config(&runtime).unwrap();
    let scenario = runtime.write_scenario(&serde_json::json!({"stdout":"{\"type\":\"thread.started\",\"thread_id\":\"quota-thread\"}\n"})).unwrap();
    let mut launch = common::launch_record(
        &runtime,
        LaunchKind::Harness,
        vec!["exec".into(), "-m".into(), "gpt-6-luna".into()],
        runtime
            .fake_harness_env("codex", &scenario)
            .unwrap()
            .into_iter()
            .collect(),
        root_mode.then_some((common::TEST_JOB_UID, common::TEST_JOB_GID)),
    );
    let isolation = if root_mode {
        JobIsolation::UidSeparated
    } else {
        JobIsolation::SameUidOptIn
    };
    launch.isolation = isolation;
    let facts = thala_testkit::builders::ClaimFactsBuilder::new("wp7-uid-quota").build();
    let stage = facts
        .plan
        .as_ref()
        .unwrap()
        .stages
        .iter()
        .find(|stage| stage.persona == Persona::Reviewer)
        .unwrap();
    let input = InputManifest {
        skill_list_digest: facts.plan.as_ref().unwrap().skill_list_digest,
        required_skill_digests: BTreeSet::new(),
        seed_inputs: BTreeMap::new(),
        candidate_input: None,
        ship_candidate_input: None,
        memory_bundle: None,
        expected_build: None,
        child_inputs: BTreeMap::new(),
    };
    launch.claim = facts.claim.id.clone();
    launch.stage = stage.id.clone();
    launch.persona = Persona::Reviewer;
    launch.stage_contract_digest = stage.contract_digest();
    launch.input_manifest_digest = input.digest();
    launch.skill_list_digest = input.skill_list_digest;
    let job = Job {
        r#ref: launch.job.clone(),
        claim: launch.claim.clone(),
        stage: launch.stage.clone(),
        persona: launch.persona,
        agent_model: launch.agent_model.clone(),
        shell: launch.shell,
        stage_contract_digest: launch.stage_contract_digest,
        input,
        reservation: ReservationId::from("wp7-uid-reservation"),
        generation: 0,
        state: JobState::Ready,
        last_runtime_envelope: None,
        current: true,
    };
    let database = Path::new(&config.paths.state_db).to_path_buf();
    quota_collection_as_core(root_mode, || {
        let connection =
            thala_store::connection::open_path(&database).map_err(std::io::Error::other)?;
        thala_testkit::builders::write_claim_facts_fixture(&connection, &facts)
            .map_err(std::io::Error::other)?;
        let quota = serde_json::from_value(serde_json::json!({
            "subscription":"codex", "agent_model":launch.agent_model,
            "weekly_remaining_pct":null, "five_hour_exhausted":false,
            "rate_limited_retry_after_secs":null, "credential_ok":true, "cli_present":true
        }))
        .unwrap();
        write::insert_snapshot(
            &connection,
            &thala_domain::snapshot::Snapshot::new(
                thala_domain::snapshot::SnapshotKind::Quota,
                Seq(1000),
                thala_domain::snapshot::SnapshotBody::Quota(quota),
            )
            .unwrap(),
        )
        .map_err(std::io::Error::other)?;
        let budget = Budget::new(
            BudgetId::from("wp7-uid-budget"),
            BudgetScope::Claim,
            BudgetOwner::Claim(job.claim.clone()),
            Units(100),
        )
        .unwrap();
        write::insert_budget(&connection, &budget).map_err(std::io::Error::other)?;
        let entry = |kind| LedgerEntry {
            id: LedgerEntryId::from(format!("uid-{kind:?}")),
            budget: budget.id.clone(),
            reservation: job.reservation.clone(),
            kind,
            amount: Units(1),
            job: None,
            settlement_key: None,
            seq: Seq(0),
        };
        assert_eq!(
            write::dispatch_job(
                &connection,
                &DispatchRecord {
                    job: job.clone(),
                    estimate: entry(LedgerKind::Estimate),
                    reserve: entry(LedgerKind::Reserve)
                },
                8,
                1000
            )
            .unwrap(),
            write::DispatchOutcome::Dispatched
        );
        write::begin_launch(&connection, &job.r#ref, isolation).map_err(std::io::Error::other)?;
        Ok(())
    })
    .unwrap();
    let sessions = Path::new(&launch.job_home).join(".codex/sessions/2026/10/17");
    fs::create_dir_all(&sessions).unwrap();
    fs::write(sessions.join("rollout-fixture-quota-thread.jsonl"), br#"{"timestamp":1792022400,"type":"event_msg","payload":{"type":"token_count","rate_limits":{"primary":{"used_percent":95,"window_minutes":10080,"resets_at":1999999999},"secondary":null}}}"#).unwrap();
    if root_mode {
        let home_metadata = fs::metadata(&launch.job_home).unwrap();
        assert_eq!(home_metadata.uid(), common::TEST_JOB_UID);
        assert_eq!(home_metadata.mode() & 0o777, 0o700);
        assert!(!common::access_as_uid(
            Path::new(&launch.job_home),
            "-r",
            common::TEST_CORE_UID,
            common::TEST_CORE_GID
        ));
    }
    let dir = Path::new(&config.paths.runtime_root).join(format!("job-{}@1", job.r#ref.job));
    let path = common::write_launch(&dir, &launch).unwrap();
    if root_mode {
        // The real launch writer is Core. This fixture writes as root, so its 0640
        // launch.json must explicitly grant Core its production read access.
        thala_daemon::platform::unix::set_owner(
            &path,
            fs::metadata(&path).unwrap().uid(),
            common::TEST_CORE_GID,
        )
        .unwrap();
        common::assert_access_as_uid(&path, "-r", common::TEST_CORE_UID, common::TEST_CORE_GID);
    }
    let terminal = common::run_wrapper(&path, &config).unwrap();
    assert_eq!(terminal.quota_windows[0].used_pct, Some(95));
    if root_mode {
        common::assert_access_as_uid(
            &dir.join("terminal.json"),
            "-r",
            common::TEST_CORE_UID,
            common::TEST_CORE_GID,
        );
    }
    let record: RuntimeRecord =
        thala_daemon::envelope_io::read_json(dir.join("runtime.json")).unwrap();
    quota_collection_as_core(root_mode, || {
        let connection =
            thala_store::connection::open_path(&database).map_err(std::io::Error::other)?;
        write::launch_job(
            &connection,
            &job.r#ref,
            &record.envelope,
            record.launched_unix,
        )
        .map_err(std::io::Error::other)?;
        write::record_process_tree_exit(
            &connection,
            &job.r#ref,
            &launch.runtime_instance_id,
            "tree_exited",
        )
        .map_err(std::io::Error::other)?;
        Ok(())
    })
    .unwrap();
    let config_path = runtime.root.path().join("quota-core.json");
    fs::write(&config_path, serde_json::to_vec(&config).unwrap()).unwrap();
    fs::set_permissions(&config_path, fs::Permissions::from_mode(0o644)).unwrap();
    let mut command = Command::new(env!("CARGO_BIN_EXE_thala-core"));
    command
        .args([
            "--config",
            config_path.to_str().unwrap(),
            "--runtime-instance",
            &launch.runtime_instance_id,
            "--isolation",
            if root_mode {
                "uid_separated"
            } else {
                "same_uid_opt_in"
            },
        ])
        .env_clear()
        .envs(&config.inherited_env)
        .current_dir(&runtime.repo_dir)
        .stdin(Stdio::null())
        .stdout(Stdio::null());
    if root_mode {
        command
            .uid(common::TEST_CORE_UID)
            .gid(common::TEST_CORE_GID);
    }
    common::add_git_to_command_path(&mut command);
    let _core = common::daemon::DaemonProcess::new(
        common::daemon::spawn_with_stderr_log(&mut command, &runtime).unwrap(),
        Path::new(&config.paths.state_dir),
    );
    let (quota, usage_present, released, settled) = quota_collection_as_core(root_mode, || {
        let connection = thala_store::connection::open_read_only(&database).map_err(std::io::Error::other)?;
        let deadline = Instant::now() + Duration::from_secs(15);
        loop {
            let collected: bool = connection.query_row("SELECT terminal_collected FROM jobs WHERE job_id=?1 AND attempt=1", [job.r#ref.job.as_ref()], |row| row.get(0)).unwrap();
            if collected { break; }
            if Instant::now() >= deadline { return Err(std::io::Error::new(std::io::ErrorKind::TimedOut, "Core failed collection")); }
            std::thread::sleep(Duration::from_millis(10));
        }
        let quota = thala_store::facts::load_runtime_agent_observations(&connection).unwrap().1;
        let usage_present = thala_store::facts::load_job_usage(&connection, &job.r#ref).map_err(std::io::Error::other)?.is_some();
        let released: bool = connection.query_row("SELECT released_seq IS NOT NULL FROM subscription_reservations WHERE job_id=?1 AND attempt=1", [job.r#ref.job.as_ref()], |row| row.get(0)).unwrap();
        let settled: i64 = connection.query_row("SELECT amount FROM budget_ledger WHERE reservation_id='wp7-uid-reservation' AND kind='settle'", [], |row| row.get(0)).unwrap();
        Ok((quota, usage_present, released, settled))
    }).unwrap();
    // Assertions stay in the parent so a failed assertion cannot become an empty UID pipe.
    assert!(
        quota
            .iter()
            .any(|sub| sub.agent_model == job.agent_model && sub.weekly_remaining_pct == Some(5)),
        "{quota:?}"
    );
    assert!(usage_present);
    assert!(released);
    assert_eq!(settled, 1);
    if root_mode {
        assert_eq!(
            fs::metadata(&launch.job_home).unwrap().mode() & 0o777,
            0o700
        );
    }
}

#[cfg(unix)]
#[test]
#[ignore = "requires root and the CI persona users"]
fn s11_6_root_git_measurement_runs_as_core_uid() {
    use std::os::unix::fs::PermissionsExt;

    let runtime = common::TestRuntime::new_root_mode().unwrap();
    let mut config = common::daemon_config(&runtime).unwrap();
    let core_uid = config.core_uid.unwrap();
    let real_git = PathBuf::from(config.toolchain_executables.get("git").unwrap());
    let measurement_log = PathBuf::from(&runtime.paths.state_dir).join("measurement-uid.log");
    std::fs::write(&measurement_log, b"").unwrap();
    std::fs::set_permissions(&measurement_log, std::fs::Permissions::from_mode(0o666)).unwrap();
    let git_probe = runtime.root.path().join("git-probe.sh");
    let script = format!(
        "#!/bin/sh\nprintf '%s\\n' \"$(id -u)\" >> '{}'\nexec '{}' \"$@\"\n",
        measurement_log.display(),
        real_git.display()
    );
    std::fs::write(&git_probe, script).unwrap();
    std::fs::set_permissions(&git_probe, std::fs::Permissions::from_mode(0o755)).unwrap();
    config
        .toolchain_executables
        .insert("git".into(), git_probe.to_string_lossy().into_owned());

    let git = thala_git::cli::GitCli {
        repo_dir: runtime.repo_dir.clone(),
        git_bin: real_git,
    };
    let baseline = git.tracked_file_baseline(&runtime.repo_dir).unwrap();
    let launch_commit = git.head_commit(&runtime.repo_dir).unwrap().unwrap();
    let mut launch = common::gate_launch(&runtime, "true");
    launch.persona = thala_domain::persona::Persona::Reviewer;
    launch.isolation = thala_domain::job::JobIsolation::UidSeparated;
    launch.uid_gid = Some((common::TEST_JOB_UID, common::TEST_JOB_GID));
    launch.worktree_path = Some(runtime.repo_dir.to_string_lossy().into_owned());
    launch.launch_commit = Some(launch_commit);
    launch.checkout_baseline_digest = Some(thala_domain::digest::Digest::of(&baseline));
    let runtime_dir = PathBuf::from(&runtime.paths.runtime_root).join("core-measurement");
    let launch_path = common::write_launch(&runtime_dir, &launch).unwrap();
    write_root_mode_baseline(&runtime_dir, &baseline).unwrap();

    let terminal = common::run_wrapper(&launch_path, &config).unwrap();
    assert_eq!(terminal.exit_code, Some(0));
    assert!(terminal.workspace_check.is_some());
    let observed = std::fs::read_to_string(measurement_log).unwrap();
    assert!(
        !observed.is_empty(),
        "GitCli was not called for measurement"
    );
    assert!(
        observed.lines().all(|uid| uid == core_uid.0.to_string()),
        "measurement Git commands ran under an unexpected UID: {observed}"
    );
}

#[cfg(unix)]
#[test]
#[ignore = "requires root and the CI persona users"]
fn s11_6_cargo_test_uid_cannot_write_runtime_directory() {
    use std::os::unix::fs::PermissionsExt;

    let runtime = common::TestRuntime::new_root_mode().unwrap();
    let worktree = PathBuf::from(&runtime.paths.worktree_root).join("job-test");
    common::RepoFixture::initialize(
        &worktree,
        &runtime.root.path().join("home"),
        &runtime.empty_git_config,
        &runtime.xdg_config_dir,
    )
    .unwrap();
    std::fs::create_dir_all(worktree.join("tests")).unwrap();
    std::fs::write(
        worktree.join("Cargo.toml"),
        "[package]\nname = \"uid-runtime-probe\"\nversion = \"0.1.0\"\nedition = \"2021\"\n",
    )
    .unwrap();
    std::fs::write(
        worktree.join("tests/runtime.rs"),
        "#[test] fn job_uid_cannot_write_runtime() { let path = std::env::var(\"TEST_RUNTIME_PROBE\").unwrap(); assert!(std::fs::write(path, \"forged\").is_err()); }\n",
    )
    .unwrap();
    runtime.git_at(&worktree, &["add", "."]).unwrap();
    runtime
        .git_at(
            &worktree,
            &["commit", "--quiet", "-m", "runtime write probe"],
        )
        .unwrap();
    fn set_job_owned_core_readable_tree(path: &Path) {
        let metadata = std::fs::symlink_metadata(path).unwrap();
        if metadata.file_type().is_symlink() {
            return;
        }
        thala_daemon::platform::unix::set_owner(path, common::TEST_JOB_UID, common::TEST_CORE_GID)
            .unwrap();
        let mode = if metadata.is_dir() {
            0o2750
        } else if metadata.permissions().mode() & 0o111 != 0 {
            0o750
        } else {
            0o640
        };
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode)).unwrap();
        if metadata.is_dir() {
            for entry in std::fs::read_dir(path).unwrap() {
                set_job_owned_core_readable_tree(&entry.unwrap().path());
            }
        }
    }
    set_job_owned_core_readable_tree(&worktree);

    let git = common::find_executable("git").expect("git is available for TestRuntime");
    let git_cli = thala_git::cli::GitCli {
        repo_dir: worktree.clone(),
        git_bin: git.clone(),
    };
    let launch_untracked_or_ignored = git_cli.worktree_untracked_or_ignored(&worktree).unwrap();
    let baseline = git_cli.tracked_file_baseline(&worktree).unwrap();
    common::assert_access_as_uid(
        &worktree,
        "-x",
        common::TEST_CORE_UID,
        common::TEST_CORE_GID,
    );
    for tracked in &baseline {
        common::assert_access_as_uid(
            &worktree.join(&tracked.path),
            "-r",
            common::TEST_CORE_UID,
            common::TEST_CORE_GID,
        );
    }
    let launch_commit = git_cli.head_commit(&worktree).unwrap().unwrap();
    let runtime_dir = PathBuf::from(&runtime.paths.runtime_root).join("cargo-uid-job");
    let marker = runtime_dir.join("forged-runtime-write");
    let mut launch = common::gate_launch(&runtime, "cargo test --tests");
    launch.kind = thala_domain::job::LaunchKind::Gate {
        gate: thala_domain::gate::GateIdentity(thala_domain::digest::Digest::of(&"uid-gate")),
        command: "cargo test --tests".into(),
        required_environment: String::new(),
        runner: Some(thala_domain::agent::GateRunnerKind::CargoTest),
    };
    launch.persona = thala_domain::persona::Persona::Reviewer;
    launch.isolation = thala_domain::job::JobIsolation::UidSeparated;
    launch.uid_gid = Some((common::TEST_JOB_UID, common::TEST_JOB_GID));
    launch.worktree_path = Some(worktree.to_string_lossy().into_owned());
    launch.launch_commit = Some(launch_commit);
    launch.checkout_baseline_digest = Some(thala_domain::digest::Digest::of(&baseline));
    launch.build_input = Some(thala_domain::agent::BuildInputKind::CurrentCandidate);
    launch.env.insert(
        "TEST_RUNTIME_PROBE".into(),
        marker.to_string_lossy().into_owned(),
    );
    launch.timeout_secs = 120;
    let launch_path = common::write_launch(&runtime_dir, &launch).unwrap();
    write_root_mode_baseline(&runtime_dir, &baseline).unwrap();
    let mut config = common::daemon_config(&runtime).unwrap();
    // This fixture initializes an independent repository. Measurement resolves
    // launch_tree through DaemonConfig.repo_dir, so it must identify this repo.
    config.repo_dir = worktree.to_string_lossy().into_owned();
    let (cargo, rustc) = common::direct_rust_toolchain().unwrap();
    config
        .toolchain_executables
        .insert("cargo".into(), cargo.to_string_lossy().into_owned());
    config
        .toolchain_executables
        .insert("rustc".into(), rustc.to_string_lossy().into_owned());
    common::assert_access_as_uid(&cargo, "-x", common::TEST_JOB_UID, common::TEST_JOB_GID);
    common::assert_access_as_uid(&rustc, "-x", common::TEST_JOB_UID, common::TEST_JOB_GID);
    common::assert_access_as_uid(&worktree, "-w", common::TEST_JOB_UID, common::TEST_JOB_GID);
    common::assert_access_as_uid(
        &PathBuf::from(&launch.job_home),
        "-w",
        common::TEST_JOB_UID,
        common::TEST_JOB_GID,
    );
    assert!(
        !common::access_as_uid(
            &runtime_dir,
            "-w",
            common::TEST_JOB_UID,
            common::TEST_JOB_GID
        ),
        "job UID unexpectedly has runtime-directory write access: {} ({})",
        runtime_dir.display(),
        common::path_owner_and_mode_for_test(&runtime_dir)
    );

    let terminal = common::run_wrapper(&launch_path, &config).unwrap_or_else(|error| {
        panic!(
            "CargoTest wrapper failed: {error}; worktree={} runtime_dir={} launch_build_input={:?}\n{}",
            worktree.display(),
            runtime_dir.display(),
            launch.build_input,
            common::gate_diagnostics(&runtime_dir)
        )
    });
    let measurement_diagnostics = common::gate_diagnostics(&runtime_dir);
    assert_eq!(
        terminal.exit_code,
        Some(0),
        "CargoTest exit mismatch; {measurement_diagnostics}"
    );
    let location = terminal.build_location.as_ref().unwrap_or_else(|| {
        panic!(
            "CargoTest returned no BuildLocationFacts; launch build_input={:?}, worktree={} runtime_dir={} terminal={terminal:#?}\n{}",
            launch.build_input,
            worktree.display(),
            runtime_dir.display(),
            common::gate_diagnostics(&runtime_dir)
        )
    });
    let current_baseline = git_cli.tracked_file_baseline(&worktree);
    let tracked_mismatch_paths = match &current_baseline {
        Ok(actual) => {
            let expected_by_path = baseline
                .iter()
                .map(|entry| (entry.path.as_str(), entry))
                .collect::<std::collections::BTreeMap<_, _>>();
            let actual_by_path = actual
                .iter()
                .map(|entry| (entry.path.as_str(), entry))
                .collect::<std::collections::BTreeMap<_, _>>();
            expected_by_path
                .keys()
                .chain(actual_by_path.keys())
                .copied()
                .collect::<std::collections::BTreeSet<_>>()
                .into_iter()
                .filter_map(|path| {
                    let expected = expected_by_path.get(path);
                    let actual = actual_by_path.get(path);
                    if expected == actual {
                        return None;
                    }
                    let describe = |entry: Option<&&thala_domain::job::TrackedFileBaseline>| {
                        entry.map_or_else(
                            || "missing".to_owned(),
                            |entry| format!("mode={:#o}, digest={:?}", entry.mode, entry.digest),
                        )
                    };
                    Some(format!(
                        "{path}: expected [{}], actual [{}]",
                        describe(expected),
                        describe(actual)
                    ))
                })
                .collect::<Vec<_>>()
        }
        Err(error) => vec![format!(
            "unable to collect current tracked baseline: {error}"
        )],
    };
    let diagnostics = format!(
        "launch_untracked_or_ignored={launch_untracked_or_ignored:?}; checkout_baseline_digest_matches_launch={}; tracked_mismatch_paths={tracked_mismatch_paths:?}",
        launch.checkout_baseline_digest == Some(thala_domain::digest::Digest::of(&baseline))
    );
    assert!(
        location.worktree_fresh_at_launch,
        "CargoTest worktree was not fresh at launch: {diagnostics}; facts={location:#?}\n{measurement_diagnostics}"
    );
    assert!(
        location.tracked_matches_baseline,
        "CargoTest tracked files did not match the launch baseline: {diagnostics}; facts={location:#?}\n{measurement_diagnostics}"
    );
    assert_eq!(
        location.gate_build_succeeded,
        Some(true),
        "CargoTest build failed; {measurement_diagnostics}"
    );
    assert_eq!(
        location.artifacts_verified,
        Some(true),
        "CargoTest artifacts were not verified; {measurement_diagnostics}"
    );
    let actual_build = thala_domain::agent::actual_build_from_location(location);
    assert!(
        actual_build.is_some(),
        "CargoTest BuildLocationFacts did not bind: build_input={:?}, facts={location:#?}, gate build/run output:\n{}",
        launch.build_input,
        measurement_diagnostics
    );
    assert!(!marker.exists());
}

#[cfg(unix)]
#[test]
#[ignore = "requires root and the CI persona users"]
fn test_runtime_root_mode_paths_traversable_by_job_uid() {
    let runtime = common::TestRuntime::new_root_mode().unwrap();
    common::assert_access_as_uid(
        runtime.root.path(),
        "-x",
        common::TEST_JOB_UID,
        common::TEST_JOB_GID,
    );
    let home = PathBuf::from(&runtime.paths.job_home_root).join("job-test");
    let worktree = PathBuf::from(&runtime.paths.worktree_root).join("job-test");
    common::assert_access_as_uid(&home, "-r", common::TEST_JOB_UID, common::TEST_JOB_GID);
    common::assert_access_as_uid(&worktree, "-w", common::TEST_JOB_UID, common::TEST_JOB_GID);
    common::assert_access_as_uid(
        &worktree,
        "-r",
        common::TEST_CORE_UID,
        common::TEST_CORE_GID,
    );
    common::assert_access_as_uid(
        &worktree,
        "-x",
        common::TEST_CORE_UID,
        common::TEST_CORE_GID,
    );
}

#[cfg(unix)]
#[test]
#[ignore = "requires root and the CI persona users"]
fn s11_6_uid_payload_hardlink_and_foreign_owner_are_unparseable() {
    use std::os::unix::fs::PermissionsExt;

    let runtime = common::TestRuntime::new_root_mode().unwrap();
    let scenario = runtime.write_scenario(&serde_json::json!({})).unwrap();
    let environment = runtime.fake_harness_env("codex", &scenario).unwrap();
    let config = common::daemon_config(&runtime).unwrap();
    let job_home = PathBuf::from(&runtime.paths.job_home_root).join("job-test");
    let payload = job_home.join("payload.json");
    let outside = job_home.join("payload-copy.json");

    for (name, hardlink) in [("hardlink", true), ("foreign-owner", false)] {
        let runtime_dir = PathBuf::from(&runtime.paths.runtime_root).join(name);
        let mut launch = common::launch_record(
            &runtime,
            thala_domain::job::LaunchKind::Harness,
            vec!["exec".into(), "-m".into(), "gpt-6-luna".into()],
            environment.iter().cloned().collect(),
            Some((common::TEST_JOB_UID, common::TEST_JOB_GID)),
        );
        launch.job_home = job_home.to_string_lossy().into_owned();
        launch.isolation = thala_domain::job::JobIsolation::UidSeparated;
        std::fs::write(&payload, br#"{"forged":true}"#).unwrap();
        if hardlink {
            std::fs::hard_link(&payload, &outside).unwrap();
        } else {
            thala_daemon::platform::unix::set_owner(
                &payload,
                common::TEST_CORE_UID,
                common::TEST_CORE_GID,
            )
            .unwrap();
            std::fs::set_permissions(&payload, std::fs::Permissions::from_mode(0o640)).unwrap();
        }
        let launch_path = common::write_launch(&runtime_dir, &launch).unwrap();
        let terminal = common::run_wrapper(&launch_path, &config).unwrap();
        assert_eq!(terminal.payload, None, "{name}");
        assert!(terminal
            .failure_markers
            .contains(&thala_domain::agent::FailureMarker::OutputUnparseable));
        let _ = std::fs::remove_file(&outside);
        let _ = std::fs::remove_file(&payload);
    }
}

#[cfg(unix)]
#[test]
#[ignore = "requires root and the CI persona users"]
fn c4_1302_uid_worktree_exec_bootstrap_via_evidence_pipe() {
    use std::os::unix::fs::MetadataExt;

    let runtime = common::TestRuntime::new_root_mode().unwrap();
    let worktree = runtime.repo_dir.clone();
    std::fs::create_dir_all(worktree.join("fixture_pkg")).unwrap();
    std::fs::write(worktree.join("fixture_pkg/__init__.py"), "VALUE = 17\n").unwrap();
    std::fs::write(
        worktree.join("check.py"),
        "import fixture_pkg, os\nassert fixture_pkg.VALUE == 17\ntry:\n open(os.environ['GATE_ARTIFACTS_PATH'], 'w').close()\n raise AssertionError('job UID wrote runtime evidence')\nexcept PermissionError:\n pass\n",
    )
    .unwrap();
    runtime.git_fixture(&["add", "."]).unwrap();
    runtime
        .git_fixture(&["commit", "--quiet", "-m", "uid WorktreeExec fixture"])
        .unwrap();
    let git_bin = common::find_executable("git").expect("git is available for TestRuntime");
    let git = thala_git::cli::GitCli {
        repo_dir: runtime.repo_dir.clone(),
        git_bin,
    };
    let baseline = git.tracked_file_baseline(&worktree).unwrap();
    let launch_commit = git.head_commit(&worktree).unwrap().unwrap();
    let runtime_dir = PathBuf::from(&runtime.paths.runtime_root).join("worktree-exec-uid");
    std::fs::create_dir_all(&runtime_dir).unwrap();
    let artifacts_path = runtime_dir.join("gate-artifacts.json");
    let mut launch = common::launch_record(
        &runtime,
        thala_domain::job::LaunchKind::Gate {
            gate: thala_domain::gate::GateIdentity(thala_domain::digest::Digest::of(&"uid-python")),
            command: "check.py".into(),
            required_environment: format!(
                "package=fixture_pkg\nGATE_ARTIFACTS_PATH={}",
                artifacts_path.display()
            ),
            runner: Some(thala_domain::agent::GateRunnerKind::WorktreeExec),
        },
        Vec::new(),
        Default::default(),
        Some((common::TEST_JOB_UID, common::TEST_JOB_GID)),
    );
    launch.persona = thala_domain::persona::Persona::Reviewer;
    launch.isolation = thala_domain::job::JobIsolation::UidSeparated;
    launch.worktree_path = Some(worktree.to_string_lossy().into_owned());
    launch.launch_commit = Some(launch_commit);
    launch.checkout_baseline_digest = Some(thala_domain::digest::Digest::of(&baseline));
    launch.build_input = Some(thala_domain::agent::BuildInputKind::CurrentCandidate);
    launch.timeout_secs = 120;
    write_root_mode_baseline(&runtime_dir, &baseline).unwrap();
    let config = common::daemon_config(&runtime).unwrap();
    // m3-wp7-followup-r2 (b)：root fixture 缺 Python 必須失敗，不得 skip 後回報通過。
    assert!(
        config.toolchain_executables.contains_key("python3"),
        "python3 is required on the CI runner; the root WorktreeExec fixture must fail, not skip"
    );
    common::assert_access_as_uid(
        Path::new(&config.toolchain_executables["python3"]),
        "-x",
        common::TEST_JOB_UID,
        common::TEST_JOB_GID,
    );
    common::assert_access_as_uid(
        &worktree.join("check.py"),
        "-r",
        common::TEST_JOB_UID,
        common::TEST_JOB_GID,
    );
    common::assert_access_as_uid(
        &worktree.join("fixture_pkg"),
        "-x",
        common::TEST_JOB_UID,
        common::TEST_JOB_GID,
    );
    let (exit, _, artifacts, _, verified, _) =
        common::run_gate(&launch, &config, &runtime_dir).unwrap_or_else(|error| {
        panic!(
            "UID WorktreeExec failed: {error}; worktree {}; entry {}; python {}; runtime {}; baseline {}; artifacts {}; HOME {}",
            common::path_owner_and_mode_for_test(&worktree),
            common::path_owner_and_mode_for_test(&worktree.join("check.py")),
            common::path_owner_and_mode_for_test(Path::new(&config.toolchain_executables["python3"])),
            common::path_owner_and_mode_for_test(&runtime_dir),
            common::path_owner_and_mode_for_test(&runtime_dir.join("baseline.json")),
            common::path_owner_and_mode_for_test(&artifacts_path),
            common::path_owner_and_mode_for_test(Path::new(&launch.job_home)),
        )
    });
    assert_eq!(exit, Some(0));
    assert_eq!(verified, Some(true));
    assert_eq!(artifacts.unwrap().len(), 1);
    assert!(artifacts_path.is_file());
    assert!(std::fs::metadata(&artifacts_path).unwrap().uid() == 0);
    assert!(!common::access_as_uid(
        &runtime_dir,
        "-w",
        common::TEST_JOB_UID,
        common::TEST_JOB_GID
    ));
}

#[cfg(unix)]
#[test]
#[ignore = "requires root and the CI persona users"]
fn c4_1302_uid_worktree_exec_installed_package_outside_worktree_is_history_only() {
    use std::os::unix::fs::PermissionsExt;

    let runtime = common::TestRuntime::new_root_mode().unwrap();
    let worktree = runtime.repo_dir.clone();
    // 入口腳本匯入的 fixture_pkg 只存在於 worktree 外（模擬已安裝套件），worktree 內沒有該套件。
    std::fs::write(
        worktree.join("check.py"),
        "import fixture_pkg, os\nassert fixture_pkg.VALUE == 17\ntry:\n open(os.environ['GATE_ARTIFACTS_PATH'], 'w').close()\n raise AssertionError('job UID wrote runtime evidence')\nexcept PermissionError:\n pass\n",
    )
    .unwrap();
    runtime.git_fixture(&["add", "."]).unwrap();
    runtime
        .git_fixture(&[
            "commit",
            "--quiet",
            "-m",
            "uid WorktreeExec outside-package fixture",
        ])
        .unwrap();
    assert!(!worktree.join("fixture_pkg").exists());

    let external_dir = runtime.root.path().join("external-site-packages");
    let external_package = external_dir.join("fixture_pkg");
    let external_init = external_package.join("__init__.py");
    std::fs::create_dir_all(&external_package).unwrap();
    std::fs::write(&external_init, "VALUE = 17\n").unwrap();
    for directory in [&external_dir, &external_package] {
        std::fs::set_permissions(directory, std::fs::Permissions::from_mode(0o755)).unwrap();
    }
    std::fs::set_permissions(&external_init, std::fs::Permissions::from_mode(0o644)).unwrap();

    let git = thala_git::cli::GitCli {
        repo_dir: runtime.repo_dir.clone(),
        git_bin: common::find_executable("git").expect("git is available for TestRuntime"),
    };
    let baseline = git.tracked_file_baseline(&worktree).unwrap();
    let launch_commit = git.head_commit(&worktree).unwrap().unwrap();
    let runtime_dir =
        PathBuf::from(&runtime.paths.runtime_root).join("worktree-exec-outside-package");
    let mut launch = common::launch_record(
        &runtime,
        thala_domain::job::LaunchKind::Gate {
            gate: thala_domain::gate::GateIdentity(thala_domain::digest::Digest::of(
                &"uid-python-outside",
            )),
            command: "check.py".into(),
            required_environment: format!(
                "package=fixture_pkg\nPYTHONPATH={}\nGATE_ARTIFACTS_PATH={}",
                external_dir.display(),
                runtime_dir.join("gate-artifacts.json").display()
            ),
            runner: Some(thala_domain::agent::GateRunnerKind::WorktreeExec),
        },
        Vec::new(),
        Default::default(),
        Some((common::TEST_JOB_UID, common::TEST_JOB_GID)),
    );
    launch.persona = thala_domain::persona::Persona::Reviewer;
    launch.isolation = thala_domain::job::JobIsolation::UidSeparated;
    launch.worktree_path = Some(worktree.to_string_lossy().into_owned());
    launch.launch_commit = Some(launch_commit);
    launch.checkout_baseline_digest = Some(thala_domain::digest::Digest::of(&baseline));
    launch.build_input = Some(thala_domain::agent::BuildInputKind::CurrentCandidate);
    launch.timeout_secs = 120;
    let launch_path = common::write_launch(&runtime_dir, &launch).unwrap();
    write_root_mode_baseline(&runtime_dir, &baseline).unwrap();
    let config = common::daemon_config(&runtime).unwrap();
    // m3-wp7-followup-r2 (b)：與上一個 root fixture 相同，缺 Python 時失敗而非 skip（否則 CI 以測試名計數會誤計通過）。
    assert!(
        config.toolchain_executables.contains_key("python3"),
        "python3 is required on the CI runner; the root outside-package fixture must fail, not skip"
    );
    common::assert_access_as_uid(
        Path::new(&config.toolchain_executables["python3"]),
        "-x",
        common::TEST_JOB_UID,
        common::TEST_JOB_GID,
    );
    common::assert_access_as_uid(
        &external_init,
        "-r",
        common::TEST_JOB_UID,
        common::TEST_JOB_GID,
    );
    common::assert_access_as_uid(
        &worktree.join("check.py"),
        "-r",
        common::TEST_JOB_UID,
        common::TEST_JOB_GID,
    );

    let terminal = common::run_wrapper(&launch_path, &config).unwrap_or_else(|error| {
        panic!(
            "UID WorktreeExec outside-package run failed: {error}; runtime {}",
            common::path_owner_and_mode_for_test(&runtime_dir)
        )
    });
    assert_eq!(terminal.exit_code, Some(0));
    // 套件必須確實從 worktree 外載入（而非匯入失敗），artifacts_verified=Some(false) 的原因才是位置。
    let evidence: serde_json::Value =
        thala_daemon::envelope_io::read_json(runtime_dir.join("gate-artifacts.json")).unwrap();
    let loaded = evidence["observation"]["packages"]["fixture_pkg"]
        .as_str()
        .expect("bootstrap observed fixture_pkg");
    assert!(
        Path::new(loaded).starts_with(external_dir.canonicalize().unwrap()),
        "fixture_pkg was not loaded from the external location: {loaded}"
    );
    let location = terminal
        .build_location
        .as_ref()
        .expect("launch baseline requests build facts");
    assert_eq!(location.artifacts_verified, Some(false));
    assert_eq!(
        thala_domain::agent::actual_build_from_location(location),
        None
    );
    assert!(!common::access_as_uid(
        &runtime_dir,
        "-w",
        common::TEST_JOB_UID,
        common::TEST_JOB_GID
    ));
}

#[cfg(unix)]
#[test]
fn linux_s11_6_non_root_runs_same_uid_with_diagnostic() {
    let runtime = common::TestRuntime::new().unwrap();
    let config = common::daemon_config(&runtime).unwrap();
    assert!(config.same_uid_execution_enabled);
    let launch = common::gate_launch(&runtime, "printf 'same-uid-job\\n'");
    assert_eq!(
        launch.isolation,
        thala_domain::job::JobIsolation::SameUidOptIn
    );
    assert_eq!(launch.uid_gid, None);
    let runtime_dir = PathBuf::from(&runtime.paths.runtime_root).join("same-uid-job");
    let launch_path = common::write_launch(&runtime_dir, &launch).unwrap();
    let _terminal = common::run_wrapper(&launch_path, &config).unwrap();
    let facts: thala_domain::job::RuntimeRecord =
        thala_daemon::envelope_io::read_json(runtime_dir.join("runtime.json")).unwrap();
    assert_eq!(
        facts.isolation,
        thala_domain::job::JobIsolation::SameUidOptIn
    );
    let observed = thala_daemon::platform::ProcessTreePort::probe(
        &thala_daemon::platform::unix::process_tree_port(Default::default()),
        &facts,
    );
    assert!(observed.readable, "same-UID inspection became unreadable");
}

#[cfg(windows)]
#[test]
fn windows_s11_6_non_root_runs_same_uid_with_diagnostic() {
    let runtime = common::TestRuntime::new().unwrap();
    let config = common::daemon_config(&runtime).unwrap();
    let launch = common::gate_launch(&runtime, "Write-Output same-uid-job");
    assert_eq!(
        launch.isolation,
        thala_domain::job::JobIsolation::SameUidOptIn
    );
    assert_eq!(launch.uid_gid, None);
    let runtime_dir = PathBuf::from(&runtime.paths.runtime_root).join("same-uid-job");
    let launch_path = common::write_launch(&runtime_dir, &launch).unwrap();
    let _terminal = common::run_wrapper(&launch_path, &config).unwrap();
    let facts: thala_domain::job::RuntimeRecord =
        thala_daemon::envelope_io::read_json(runtime_dir.join("runtime.json")).unwrap();
    assert_eq!(
        facts.isolation,
        thala_domain::job::JobIsolation::SameUidOptIn
    );
    let observed = thala_daemon::platform::ProcessTreePort::probe(
        &thala_daemon::platform::windows::process_tree_port(Default::default()),
        &facts,
    );
    assert!(observed.readable, "same-UID inspection became unreadable");
}

#[cfg(target_os = "linux")]
mod local_root {
    fn require_deployment_cgroup() {
        let cgroup = std::fs::read_to_string("/proc/self/cgroup").unwrap();
        assert!(
            cgroup
                .lines()
                .any(|line| line.strip_prefix("0::").is_some_and(|path| path != "/")),
            "需要非根 cgroup v2"
        );
    }

    #[test]
    #[ignore = "需要 Linux root、CI 池帳號與非根 cgroup v2；只在主機第 14 步與 CI root-mode 步驟執行"]
    fn local_unlaunched_incident_retry_cleans_and_releases() {
        require_deployment_cgroup();
        use std::os::unix::process::ExitStatusExt;
        use std::process::{Command, Stdio};
        use thala_daemon::config::DeploymentKind;
        use thala_domain::job::JobRef;

        let (_runtime, config, connection) = super::m4_wp8::setup_deployment(DeploymentKind::Local);
        connection
            .execute_batch(
                "INSERT INTO specs(spec_id,version,content_json,content_digest,created_seq)
               VALUES('spec-1',1,'{}','spec',1);
             INSERT INTO workflows(workflow_identity,kind,version,definition_json)
               VALUES('wf-1','classify_children',1,'{}');
             INSERT INTO claims(claim_id,root_claim_id,repo,target_branch,spec_id,spec_version,
                                workflow_identity,authorization_version,created_seq)
               VALUES('claim-1','claim-1','org/repo','main','spec-1',1,'wf-1',1,2);
             INSERT INTO jobs(job_id,attempt,claim_id,stage_id,persona,agent_harness,agent_model,
                              shell,stage_contract_digest,input_manifest_digest,input_manifest_json,
                              skill_list_digest,reservation_id,generation,state,is_current,
                              terminal_collected,created_seq)
               VALUES('job-1',1,'claim-1','stage-1','builder','codex','model','bash','stage',
                      'input','{}','skills','res-1',0,'ready',1,0,3);
             INSERT INTO uid_leases(lease_id,pool,uid,gid,job_id,attempt,leased_seq)
               VALUES('job-1:1','builder',24100,24100,'job-1',1,4);",
            )
            .unwrap();
        let job = JobRef {
            job: "job-1".into(),
            attempt: 1,
        };
        let incident = thala_store::write::record_isolation_incident(
            &connection,
            &job,
            &"claim-1".into(),
            "launch_prepare",
            "lease_unsafe",
            "test",
            20,
        )
        .unwrap();
        let paths = [
            &config.paths.job_tmp_root,
            &config.paths.attempt_objects_root,
        ]
        .map(|root| std::path::Path::new(root).join("job-1@1"));
        for path in &paths {
            std::fs::create_dir_all(path).unwrap();
            thala_daemon::platform::unix::set_owner(path, 24100, 24100).unwrap();
            std::fs::write(path.join("marker"), b"scene").unwrap();
        }
        let mut command = Command::new("/bin/sleep");
        command
            .arg("60")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        thala_daemon::platform::unix::apply_container_job_credentials(&mut command, 24100, 24100);
        let mut child = command.spawn().unwrap();
        thala_daemon::uid_lease::tick(&connection, &config).unwrap();
        assert!(child.try_wait().unwrap().is_none());
        assert_eq!(
            thala_store::facts::load_uid_leases(&connection, false)
                .unwrap()
                .len(),
            1
        );
        assert!(paths.iter().all(|p| p.join("marker").is_file()));
        let count = || -> i64 {
            connection
                .query_row(
                    "SELECT count(*) FROM isolation_incident_cleanups",
                    [],
                    |row| row.get(0),
                )
                .unwrap()
        };
        assert_eq!(count(), 0);
        thala_store::write::resolve_isolation_incident(
            &connection,
            &incident,
            "retry",
            "owner retry",
            30,
            60,
        )
        .unwrap();
        let mut status = None;
        for _ in 0..3 {
            thala_daemon::uid_lease::tick(&connection, &config).unwrap();
            if status.is_none() {
                status = child.try_wait().unwrap();
            }
            if thala_store::facts::load_uid_leases(&connection, false)
                .unwrap()
                .is_empty()
            {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(100));
        }
        assert_eq!(status.expect("程序仍在執行").signal(), Some(9));
        assert_eq!(count(), 1);
        assert!(thala_store::facts::load_uid_leases(&connection, false)
            .unwrap()
            .is_empty());
        assert!(paths.iter().all(|p| !p.exists()));
    }

    #[cfg(feature = "test-support")]
    #[test]
    #[ignore = "需要 Linux root、CI 池帳號與 Core；只在主機第 14 步與 CI root-mode 步驟執行"]
    fn local_builder_lease_roundtrip() {
        require_deployment_cgroup();
        let _guard = thala_daemon::launch::override_local_uid_lease_for_test(Some(true));
        super::m4_wp8::builder_roundtrip_deployment(
            "valid",
            thala_daemon::config::DeploymentKind::Local,
        );
    }

    #[cfg(feature = "test-support")]
    #[test]
    #[ignore = "需要 Linux root、CI 池帳號與非根 cgroup v2；只在主機第 14 步與 CI root-mode 步驟執行"]
    fn local_forge_gate_rejected() {
        require_deployment_cgroup();
        let _guard = thala_daemon::launch::override_local_uid_lease_for_test(Some(true));
        super::m4_wp8::forge_gate_rejected(thala_daemon::config::DeploymentKind::Local);
    }

    #[test]
    #[ignore = "需要 Linux root、CI 池帳號與非根 cgroup v2；只在主機第 14 步與 CI root-mode 步驟執行"]
    fn local_candidate_daemon_uses_isolated_state_and_socket() {
        require_deployment_cgroup();
        super::m4_wp8::candidate_daemon_isolated(thala_daemon::config::DeploymentKind::Local);
    }

    #[test]
    #[ignore = "需要 Linux root、CI 池帳號與非根 cgroup v2；只在主機第 14 步與 CI root-mode 步驟執行"]
    fn local_straggler_killed_then_lease_released() {
        require_deployment_cgroup();
        super::m4_wp8::straggler_test(thala_daemon::config::DeploymentKind::Local);
    }

    #[test]
    #[ignore = "需要 Linux root、CI 池帳號與非根 cgroup v2；只在主機第 14 步與 CI root-mode 步驟執行"]
    fn local_residue_removed_before_lease_release() {
        require_deployment_cgroup();
        super::m4_wp8::residual_test(thala_daemon::config::DeploymentKind::Local);
    }
}

// M4 WP8: these are enumerated and executed by the existing uid executable in CI's root step.
#[cfg(target_os = "linux")]
mod m4_wp8 {
    use super::common;
    use std::collections::BTreeMap;
    use std::fs;
    use std::os::unix::fs::{MetadataExt, PermissionsExt};
    use std::path::Path;
    use std::process::{Command, Stdio};
    use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
    use thala_daemon::config::{DaemonConfig, DeploymentKind};
    use thala_domain::agent::{DiscoveryRecord, HarnessKind, LoginState, SkillSupport};
    use thala_domain::job::{JobIsolation, JobRef, TerminalRecord, UidPoolKind};
    use thala_store::connection::StoreConnectionReceipt;

    #[test]
    #[ignore = "requires root and CI UID pools; production wrapper with job-private TMPDIR"]
    fn s11_6_core_measurement_cannot_inherit_job_private_tmpdir() {
        super::check_wrapper_measurement_tmpdir(true);
    }

    fn mode(path: &Path, value: u32) {
        fs::set_permissions(path, fs::Permissions::from_mode(value)).unwrap();
    }

    fn object_layout(path: &Path) {
        let metadata = fs::symlink_metadata(path).unwrap();
        thala_daemon::platform::unix::set_owner(path, common::TEST_CORE_UID, common::TEST_CORE_GID)
            .unwrap();
        mode(path, if metadata.is_dir() { 0o755 } else { 0o444 });
        if metadata.is_dir() {
            for entry in fs::read_dir(path).unwrap() {
                object_layout(&entry.unwrap().path());
            }
        }
    }

    fn setup() -> (common::TestRuntime, DaemonConfig, StoreConnectionReceipt) {
        setup_deployment(DeploymentKind::Container)
    }

    pub(super) fn setup_deployment(
        deployment: DeploymentKind,
    ) -> (common::TestRuntime, DaemonConfig, StoreConnectionReceipt) {
        assert!(
            thala_daemon::platform::unix::is_root(),
            "run through CI root-mode step"
        );
        let runtime = common::TestRuntime::new_root_mode().unwrap();
        let mut config = common::daemon_config(&runtime).unwrap();
        config.deployment = deployment;
        config.same_uid_execution_enabled = false;
        config.straggler_grace_secs = 0;
        // These fixtures report skill usage through the shipped harness protocol.
        for table in &mut config.harness_tables {
            table.skill_support = SkillSupport::MaterializedDirectory;
            table.skill_usage_reporting = true;
        }
        config
            .inherited_env
            .insert("PATH".into(), "/usr/local/bin:/usr/bin:/bin".into());
        config.paths.attempt_objects_root = runtime
            .root
            .path()
            .join("attempt-objects")
            .display()
            .to_string();
        config.paths.candidate_test_root = runtime
            .root
            .path()
            .join("candidate-test")
            .display()
            .to_string();
        config.paths.job_tmp_root = runtime.root.path().join("job-tmp").display().to_string();
        config.paths.import_quarantine_root =
            runtime.root.path().join("quarantine").display().to_string();
        config.paths.credential_cache_dir =
            runtime.root.path().join("cred-cache").display().to_string();
        config.paths.credential_source_dir = runtime
            .root
            .path()
            .join("cred-source")
            .display()
            .to_string();
        config.paths.release_root = runtime.root.path().join("releases").display().to_string();
        config.paths.release_probe_root = runtime
            .root
            .path()
            .join("release-probe")
            .display()
            .to_string();
        config.uid_pools = BTreeMap::from([
            (UidPoolKind::Planner, vec![(24000, 24000), (24001, 24001)]),
            (UidPoolKind::Builder, vec![(24100, 24100), (24101, 24101)]),
            (UidPoolKind::Reviewer, vec![(24200, 24200), (24201, 24201)]),
            (
                UidPoolKind::CandidateTest,
                vec![(24300, 24300), (24301, 24301)],
            ),
        ]);
        for directory in [
            &config.paths.runtime_root,
            &config.paths.worktree_root,
            &config.paths.isolation_root,
            &config.paths.job_home_root,
            &config.paths.skill_mount_root,
            &config.paths.skill_cache_root,
            &config.paths.attempt_objects_root,
            &config.paths.job_tmp_root,
            &config.paths.candidate_test_root,
        ] {
            fs::create_dir_all(directory).unwrap();
            thala_daemon::platform::unix::set_owner(Path::new(directory), 0, 0).unwrap();
            mode(Path::new(directory), 0o755);
        }
        mode(&runtime.fake_harness_dir, 0o755);
        // Match container bootstrap: Core must create its private per-attempt quarantine
        // inside an already Core-owned root, not inside the root-owned fixture directory.
        let quarantine = Path::new(&config.paths.import_quarantine_root);
        fs::create_dir_all(quarantine).unwrap();
        thala_daemon::platform::unix::set_owner(
            quarantine,
            common::TEST_CORE_UID,
            common::TEST_CORE_GID,
        )
        .unwrap();
        mode(quarantine, 0o700);
        object_layout(&runtime.repo_dir.join(".git/objects"));
        mode(&runtime.repo_dir.join(".git/HEAD"), 0o644);
        // WP2 requires Core to create/migrate the DB before root can open its maintenance lock.
        thala_daemon::platform::unix::run_as_uid(
            common::TEST_CORE_UID,
            common::TEST_CORE_GID,
            || {
                let _connection =
                    thala_store::connection::open_path(Path::new(&config.paths.state_db))
                        .map_err(std::io::Error::other)?;
                Ok(())
            },
        )
        .unwrap();
        let connection = common::launch::open_test_store(&runtime).unwrap();
        for suffix in ["", "-wal", "-shm", ".maint"] {
            let path = std::path::PathBuf::from(format!("{}{suffix}", config.paths.state_db));
            if path.exists() {
                thala_daemon::platform::unix::set_owner(
                    &path,
                    common::TEST_CORE_UID,
                    common::TEST_CORE_GID,
                )
                .unwrap();
            }
        }
        (runtime, config, connection)
    }

    fn seed(connection: &rusqlite::Connection, attempt: u32, uid: u32, pool: &str) -> JobRef {
        connection.execute_batch("INSERT OR IGNORE INTO specs(spec_id,version,content_json,content_digest,created_seq)
            VALUES('wp8-spec',1,'{}','spec',1);
            INSERT OR IGNORE INTO workflows(workflow_identity,kind,version,definition_json)
            VALUES('wp8-workflow','classify_children',1,'{}');
            INSERT OR IGNORE INTO claims(claim_id,root_claim_id,repo,target_branch,spec_id,spec_version,
                workflow_identity,authorization_version,created_seq)
            VALUES('wp8','wp8','org/repo','main','wp8-spec',1,'wp8-workflow',1,2);").unwrap();
        connection.execute("INSERT INTO jobs(job_id,attempt,claim_id,stage_id,persona,agent_harness,agent_model,
            shell,stage_contract_digest,input_manifest_digest,input_manifest_json,skill_list_digest,
            reservation_id,generation,state,is_current,terminal_collected,created_seq,runtime_instance_id)
            VALUES('wp8',?1,'wp8','build','builder','codex','model','bash','stage','input','{}','skills',?2,
                0,'terminal',0,1,3,'wp8-runtime')", rusqlite::params![attempt, format!("reservation-{attempt}")]).unwrap();
        connection
            .execute(
                "INSERT INTO uid_leases(lease_id,pool,uid,gid,job_id,attempt,leased_seq)
            VALUES(?1,?2,?3,?3,'wp8',?4,4)",
                rusqlite::params![format!("wp8:{attempt}"), pool, uid, attempt],
            )
            .unwrap();
        connection.execute("INSERT INTO process_tree_exits(job_id,attempt,runtime_instance_id,origin,reason,observed_seq)
            VALUES('wp8',?1,'wp8-runtime','daemon','tree_exited',5)", [attempt]).unwrap();
        JobRef {
            job: "wp8".into(),
            attempt,
        }
    }

    #[test]
    #[ignore = "requires root and CI UID pools; production wrapper with job-private TMPDIR"]
    fn container_forge_gate_rejected() {
        forge_gate_rejected(DeploymentKind::Container);
    }

    pub(super) fn forge_gate_rejected(deployment: DeploymentKind) {
        let (runtime, config, connection) = setup_deployment(deployment);
        mode(Path::new(&config.paths.state_db), 0o600);
        let job = ready_gate(&runtime, &connection, "true", "forge", None);
        let mut wrappers = Vec::new();
        let mut doctor = Vec::new();
        thala_daemon::launch::launch_ready_jobs(
            &config,
            &connection,
            "wp8-runtime",
            Some(JobIsolation::UidSeparated),
            &BTreeMap::new(),
            &mut doctor,
            &mut wrappers,
            &common::launch::TestProcessTree::new(),
        )
        .unwrap();
        assert!(wrappers.is_empty(), "{doctor:?}");
        assert_eq!(
            doctor
                .iter()
                .filter(|entry| entry.kind
                    == thala_domain::projection::DoctorKind::CredentialNotCopied
                    && entry.job.as_ref() == Some(&job.r#ref))
                .count(),
            1
        );
        let count: i64 = connection
            .query_row(
                "SELECT count(*) FROM uid_leases WHERE job_id = ?1 AND attempt = ?2",
                rusqlite::params![job.r#ref.job.as_ref(), job.r#ref.attempt],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(count, 0);
        let key = format!("{}@{}", job.r#ref.job, job.r#ref.attempt);
        assert!(!Path::new(&config.paths.runtime_root)
            .join(format!("job-{key}"))
            .join("launch.json")
            .exists());
        assert!(!Path::new(&config.paths.candidate_test_root)
            .join(key)
            .join("home")
            .exists());
    }

    fn run_as(uid: u32, operation: impl FnOnce() -> std::io::Result<bool>) -> bool {
        thala_daemon::platform::unix::run_as_uid(uid, uid, operation).unwrap()
    }

    fn ready_gate(
        runtime: &common::TestRuntime,
        connection: &rusqlite::Connection,
        command: &str,
        required: &str,
        expected_build: Option<thala_domain::ids::BuildId>,
    ) -> thala_domain::job::Job {
        use thala_domain::plan::{GatePin, StageOutput};
        let mut facts = thala_testkit::builders::ClaimFactsBuilder::new("wp8-gate").build();
        let model = facts
            .authorization
            .allowed_agent_models
            .iter()
            .find(|model| model.harness == "codex")
            .unwrap()
            .model
            .clone();
        let discovery = DiscoveryRecord {
            harness: HarnessKind::Codex,
            unavailable_reason: None,
            cli_present: true,
            version: Some("fake".into()),
            available_models: vec![model],
            login: LoginState::LoggedIn,
            quota_readable: false,
            skill_support: SkillSupport::MaterializedDirectory,
            signals: Default::default(),
            observed_unix: SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_secs(),
            login_failure_valid_until_unix: None,
        };
        let git = thala_git::cli::GitCli::open(&runtime.repo_dir).unwrap();
        let head = git.head_commit(&runtime.repo_dir).unwrap().unwrap();
        let scratch = thala_store::connection::open_in_memory().unwrap();
        let mut job = common::launch::install_ready_builder_fixture(
            &scratch,
            &mut facts,
            head.clone(),
            discovery,
            None,
        )
        .unwrap();
        let gate: thala_domain::gate::Gate = serde_json::from_value(serde_json::json!({
            "id":"wp8-gate", "revision":1, "how_to_execute":command,
            "required_environment":required, "evidence_surfaces":["work_diff"] }))
        .unwrap();
        let plan = facts.plan.as_mut().unwrap();
        let stage = plan
            .stages
            .iter_mut()
            .find(|stage| stage.id == job.stage)
            .unwrap();
        stage.outputs = vec![StageOutput::Evidence {
            gate: gate.id.clone(),
        }];
        job.stage_contract_digest = stage.contract_digest();
        job.agent_model = thala_domain::authorization::AgentModel::local_gate();
        job.input.expected_build = expected_build.or_else(|| {
            required.contains("runner=").then(|| {
                thala_domain::ids::BuildId::of_integration_tree(
                    &git.head_tree(&runtime.repo_dir).unwrap().unwrap(),
                )
            })
        });
        facts
            .jobs
            .iter_mut()
            .find(|stored| stored.r#ref == job.r#ref)
            .map(|stored| *stored = job.clone())
            .unwrap();
        plan.gate_pins.push(GatePin {
            gate: gate.id.clone(),
            revision: gate.revision,
        });
        facts.gate_sources.insert(gate.identity(), head);
        facts.gates.push(gate);
        thala_testkit::builders::write_claim_facts_fixture(connection, &facts).unwrap();
        job
    }

    #[test]
    #[ignore = "requires root, CI UID pools, and Unix sockets"]
    fn s17d_1_candidate_daemon_uses_isolated_state_and_socket() {
        candidate_daemon_isolated(DeploymentKind::Container);
    }

    pub(super) fn candidate_daemon_isolated(deployment: DeploymentKind) {
        let (runtime, mut config, connection) = setup_deployment(deployment);
        fs::create_dir_all(runtime.repo_dir.join("fixture_pkg")).unwrap();
        fs::write(
            runtime.repo_dir.join("fixture_pkg/__init__.py"),
            "VALUE=17\n",
        )
        .unwrap();
        fs::create_dir_all(runtime.repo_dir.join("bin")).unwrap();
        for (name, source) in [
            ("thala-daemon", env!("CARGO_BIN_EXE_thala-daemon")),
            ("thala-core", env!("CARGO_BIN_EXE_thala-core")),
        ] {
            let target = runtime.repo_dir.join("bin").join(name);
            fs::copy(source, &target).unwrap();
            mode(&target, 0o755);
        }
        for (kind, name) in [
            (HarnessKind::Codex, "codex"),
            (HarnessKind::Claude, "claude"),
            (HarnessKind::Pi, "pi"),
            (HarnessKind::Agy, "agy"),
        ] {
            let target = runtime.repo_dir.join("bin").join(name);
            fs::copy(&runtime.harness_executables[&kind], &target).unwrap();
            mode(&target, 0o755);
        }
        fs::write(runtime.repo_dir.join("check.py"), r#"import fixture_pkg,json,os,pathlib,subprocess,time
assert fixture_pkg.VALUE == 17
state=pathlib.Path(os.environ['HOME']).parent/'state'
config=json.loads(pathlib.Path('candidate-template.json').read_text())
for name in config['paths']:
    config['paths'][name]=str(state/name)
config['paths']['state_dir']=str(state)
config['paths']['state_db']=str(state/'candidate.sqlite')
config['paths']['monitor_endpoint']=str(state/'monitor.sock')
config['repo_dir']=str(pathlib.Path.cwd())
config['harness_executables']={name:str(pathlib.Path('bin',name).resolve()) for name in ['codex','claude','pi','agy']}
config['inherited_env']={'PATH':'/usr/bin:/bin','LANG':'C.UTF-8'}
config['deployment']='local'
config['core_uid']=None
config['persona_uids']={}
config['same_uid_execution_enabled']=True
config['discovery_uid']=None
path=state/'candidate.json'
path.write_text(json.dumps(config))
log=open(state/'candidate.log','wb')
env=dict(os.environ)
for name in ['codex','claude','pi','agy']:env['THALA_'+name.upper()+'_BIN']=str(pathlib.Path('bin',name).resolve())
p=subprocess.Popen([str(pathlib.Path('bin/thala-daemon').resolve()),'--config',str(path)],stdout=log,stderr=log,env=env)
try:
    deadline=time.monotonic()+20
    while not (state/'monitor.sock').exists():
        assert p.poll() is None,(state/'candidate.log').read_text()
        assert time.monotonic()<deadline,(state/'candidate.log').read_text()
        time.sleep(.02)
    import socket
    s=socket.socket(socket.AF_UNIX)
    s.connect(str(state/'monitor.sock'))
    s.close()
    assert (state/'candidate.sqlite').exists()
    (state/'verified').write_text('private daemon ready')
finally:
    p.terminate()
    try:p.wait(timeout=10)
    except subprocess.TimeoutExpired:p.kill();p.wait()
"#).unwrap();
        fs::write(
            runtime.repo_dir.join("candidate-template.json"),
            serde_json::to_vec(&config).unwrap(),
        )
        .unwrap();
        runtime.git_fixture(&["add", "."]).unwrap();
        runtime
            .git_fixture(&["commit", "-q", "-m", "candidate daemon probe"])
            .unwrap();
        object_layout(&runtime.repo_dir.join(".git/objects"));
        let job = ready_gate(
            &runtime,
            &connection,
            "check.py",
            "runner=worktree-exec\npackage=fixture_pkg",
            None,
        );
        let before: (i64, i64) = connection
            .query_row(
                "SELECT (SELECT count(*) FROM jobs),(SELECT count(*) FROM claims)",
                [],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .unwrap();
        config.gate_timeout_secs = 60;
        let mut wrappers = Vec::new();
        let mut doctor = Vec::new();
        thala_daemon::launch::launch_ready_jobs(
            &config,
            &connection,
            "wp8-runtime",
            Some(JobIsolation::UidSeparated),
            &BTreeMap::new(),
            &mut doctor,
            &mut wrappers,
            &common::launch::TestProcessTree::new(),
        )
        .unwrap();
        assert_eq!(wrappers.len(), 1, "{doctor:?}");
        for child in wrappers {
            common::wait_for_child(child, Duration::from_secs(60)).unwrap();
        }
        let directory = Path::new(&config.paths.runtime_root)
            .join(format!("job-{}@{}", job.r#ref.job, job.r#ref.attempt));
        let launch: thala_domain::job::LaunchRecord =
            thala_daemon::envelope_io::read_json(directory.join("launch.json")).unwrap();
        let candidate_root = Path::new(&config.paths.candidate_test_root)
            .join(format!("{}@{}", job.r#ref.job, job.r#ref.attempt));
        assert_eq!(Path::new(&launch.job_home), candidate_root.join("home"));
        assert_eq!(Path::new(&launch.env["TMPDIR"]), candidate_root.join("tmp"));
        let terminal: TerminalRecord =
            thala_daemon::envelope_io::read_json(directory.join("terminal.json")).unwrap();
        assert_eq!(
            terminal.exit_code,
            Some(0),
            "{}",
            common::wp7::runtime_directory_diagnostic(&directory)
        );
        let private = Path::new(&config.paths.candidate_test_root)
            .join(format!("{}@{}/state", job.r#ref.job, job.r#ref.attempt));
        assert!(private.join("verified").is_file());
        assert!(private.join("candidate.sqlite").is_file());
        assert_eq!(fs::metadata(&private).unwrap().uid(), 24300);
        let after: (i64, i64) = connection
            .query_row(
                "SELECT (SELECT count(*) FROM jobs),(SELECT count(*) FROM claims)",
                [],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .unwrap();
        assert_eq!(before, after);
        assert!(
            thala_store::facts::load_credential_grants(&connection, Some(&job.r#ref))
                .unwrap()
                .is_empty()
        );
    }

    #[test]
    #[ignore = "requires root and CI UID pools; image run uses the shipped rustup proxies"]
    fn s11_6_container_job_environment_builds_with_image_toolchain() {
        let (runtime, mut config, connection) = setup();
        fs::create_dir_all(runtime.repo_dir.join("src")).unwrap();
        fs::write(
            runtime.repo_dir.join("Cargo.toml"),
            "[package]\nname=\"wp8-candidate\"\nversion=\"0.1.0\"\nedition=\"2021\"\n[workspace]\n",
        )
        .unwrap();
        fs::write(
            runtime.repo_dir.join("src/lib.rs"),
            "#[test] fn candidate_runs() { assert_eq!(2+2,4); }\n",
        )
        .unwrap();
        runtime.git_fixture(&["add", "."]).unwrap();
        runtime
            .git_fixture(&["commit", "-q", "-m", "candidate toolchain probe"])
            .unwrap();
        object_layout(&runtime.repo_dir.join(".git/objects"));
        let required = if Path::new("/opt/rust/rustup").is_dir() {
            config
                .toolchain_executables
                .insert("cargo".into(), "/opt/rust/cargo/bin/cargo".into());
            config
                .inherited_env
                .insert("PATH".into(), "/opt/rust/cargo/bin:/usr/bin:/bin".into());
            "runner=cargo-test".to_owned()
        } else {
            // Host CI has no image at /opt. Its direct compiler still checks the formal
            // job environment; the container run above additionally exercises rustup's lookup.
            let (cargo, rustc) = common::direct_rust_toolchain().unwrap();
            config
                .toolchain_executables
                .insert("cargo".into(), cargo.display().to_string());
            format!("runner=cargo-test\nRUSTC={}", rustc.display())
        };
        let job = ready_gate(
            &runtime,
            &connection,
            "cargo test --offline --lib",
            &required,
            None,
        );
        let mut wrappers = Vec::new();
        let mut doctor = Vec::new();
        thala_daemon::launch::launch_ready_jobs(
            &config,
            &connection,
            "wp8-runtime",
            Some(JobIsolation::UidSeparated),
            &BTreeMap::new(),
            &mut doctor,
            &mut wrappers,
            &common::launch::TestProcessTree::new(),
        )
        .unwrap();
        assert_eq!(wrappers.len(), 1, "{doctor:?}");
        for child in wrappers {
            common::wait_for_child(child, Duration::from_secs(120)).unwrap();
        }
        let directory = Path::new(&config.paths.runtime_root)
            .join(format!("job-{}@{}", job.r#ref.job, job.r#ref.attempt));
        let launch: thala_domain::job::LaunchRecord =
            thala_daemon::envelope_io::read_json(directory.join("launch.json")).unwrap();
        assert!(launch.checkout_baseline_digest.is_some());
        for name in ["launch.json", "daemon-config.json", "baseline.json"] {
            let metadata = fs::metadata(directory.join(name)).unwrap();
            assert_eq!(metadata.uid(), 0, "{name} must remain root-owned");
            assert_eq!(metadata.gid(), common::TEST_CORE_GID, "{name}");
            assert_eq!(metadata.mode() & 0o777, 0o640, "{name}");
        }
        assert_eq!(launch.env["RUSTUP_HOME"], "/opt/rust/rustup");
        assert_eq!(
            launch.env["CARGO_HOME"],
            format!("{}/.cargo", launch.job_home)
        );
        let terminal: TerminalRecord =
            thala_daemon::envelope_io::read_json(directory.join("terminal.json")).unwrap();
        assert_eq!(
            terminal.exit_code,
            Some(0),
            "{}",
            common::wp7::runtime_directory_diagnostic(&directory)
        );
        assert!(fs::read_to_string(directory.join("stdout.log"))
            .unwrap()
            .contains("candidate_runs"));
    }

    #[test]
    #[ignore = "requires root and CI UID pools"]
    fn c4_1302_container_build_id_mismatch_is_test_target_mismatch() {
        let (runtime, mut config, connection) = setup();
        let installed = runtime.root.path().join("installed");
        fs::create_dir(&installed).unwrap();
        mode(&installed, 0o755);
        fs::copy(env!("CARGO_BIN_EXE_thala"), installed.join("thala")).unwrap();
        mode(&installed.join("thala"), 0o755);
        fs::create_dir_all(runtime.repo_dir.join("bin")).unwrap();
        fs::copy(
            env!("CARGO_BIN_EXE_thala"),
            runtime.repo_dir.join("bin/thala"),
        )
        .unwrap();
        mode(&runtime.repo_dir.join("bin/thala"), 0o755);
        runtime.git_fixture(&["add", "."]).unwrap();
        runtime
            .git_fixture(&[
                "commit",
                "-q",
                "-m",
                "candidate CLI alongside installed CLI",
            ])
            .unwrap();
        object_layout(&runtime.repo_dir.join(".git/objects"));
        let candidate_bin =
            Path::new(&config.paths.worktree_root).join("wp8-gate/job-launch-e2e/1/bin");
        config.inherited_env.insert(
            "PATH".into(),
            format!(
                "{}:{}:/usr/bin:/bin",
                installed.display(),
                candidate_bin.display()
            ),
        );
        let expected =
            thala_domain::ids::BuildId(thala_domain::digest::Digest::of(&"candidate-tree"));
        let job = ready_gate(
            &runtime,
            &connection,
            "command -v thala > \"$HOME/resolved-thala\"; thala --help >/dev/null; printf ran > \"$HOME/installed-ran\"",
            "",
            Some(expected),
        );
        let mut wrappers = Vec::new();
        let mut doctor = Vec::new();
        thala_daemon::launch::launch_ready_jobs(
            &config,
            &connection,
            "wp8-runtime",
            Some(JobIsolation::UidSeparated),
            &BTreeMap::new(),
            &mut doctor,
            &mut wrappers,
            &common::launch::TestProcessTree::new(),
        )
        .unwrap();
        assert_eq!(wrappers.len(), 1, "{doctor:?}");
        for child in wrappers {
            common::wait_for_child(child, Duration::from_secs(20)).unwrap();
        }
        let directory = Path::new(&config.paths.runtime_root)
            .join(format!("job-{}@{}", job.r#ref.job, job.r#ref.attempt));
        let launch: thala_domain::job::LaunchRecord =
            thala_daemon::envelope_io::read_json(directory.join("launch.json")).unwrap();
        let runtime_record: thala_domain::job::RuntimeRecord =
            thala_daemon::envelope_io::read_json(directory.join("runtime.json")).unwrap();
        let terminal: TerminalRecord =
            thala_daemon::envelope_io::read_json(directory.join("terminal.json")).unwrap();
        assert_eq!(
            terminal.exit_code,
            Some(0),
            "{}",
            common::wp7::runtime_directory_diagnostic(&directory)
        );
        assert!(Path::new(&launch.job_home).join("installed-ran").is_file());
        assert_eq!(
            fs::read_to_string(Path::new(&launch.job_home).join("resolved-thala"))
                .unwrap()
                .trim(),
            installed.join("thala").to_str().unwrap()
        );
        assert!(candidate_bin.join("thala").is_file());
        let result = thala_domain::agent::job_result_from_terminal(
            &launch,
            &runtime_record,
            Some(&terminal),
            None,
            &job.input.required_skill_digests,
            true,
            &[],
            &launch.worktrees_before,
            thala_domain::ids::Seq(0),
        );
        assert!(result.binding.actual_build.is_none());
        assert!(
            matches!(thala_domain::agent::harvest_acceptance(&job,&result),thala_domain::job::ResultAcceptance::HistoryOnly(ref mismatches) if mismatches.contains(&thala_domain::job::BindingMismatch::BuildId))
        );
    }

    #[test]
    #[ignore = "requires root and CI UID pools"]
    fn s11_6_two_builder_attempts_get_distinct_uids_and_cannot_read_each_other() {
        let (_runtime, config, connection) = setup();
        let first = seed(&connection, 1, 24100, "builder");
        let second = seed(&connection, 2, 24101, "builder");
        for job in [&first, &second] {
            let home = Path::new(&config.paths.job_home_root).join(format!("wp8@{}", job.attempt));
            fs::create_dir_all(&home).unwrap();
            thala_daemon::uid_lease::lease_apply(&connection, &config, job).unwrap();
            mode(&home, 0o700);
            fs::write(home.join("canary"), b"private").unwrap();
        }
        for (uid, other) in [(24100, 2), (24101, 1)] {
            for base in [&config.paths.job_home_root, &config.paths.job_tmp_root] {
                let target = Path::new(base).join(format!("wp8@{other}"));
                assert!(run_as(uid, || Ok(fs::read_dir(target).unwrap_err().kind()
                    == std::io::ErrorKind::PermissionDenied)));
            }
        }
        let leases = thala_store::facts::load_uid_leases(&connection, false).unwrap();
        assert_ne!(leases[0].uid, leases[1].uid);
    }

    #[test]
    #[ignore = "requires root and CI UID pools"]
    fn s11_6_lease_process_groups_exclude_core_and_shared_groups() {
        let (_runtime, config, connection) = setup();
        for (attempt, uid, pool) in [
            (1, 24000, "planner"),
            (2, 24100, "builder"),
            (3, 24200, "reviewer"),
            (4, 24300, "candidate_test"),
        ] {
            let job = seed(&connection, attempt, uid, pool);
            thala_daemon::uid_lease::lease_apply(&connection, &config, &job).unwrap();
            assert!(run_as(uid, || {
                let status = fs::read_to_string("/proc/self/status")?;
                let groups = status
                    .lines()
                    .find(|line| line.starts_with("Groups:"))
                    .unwrap();
                let gid = status
                    .lines()
                    .find(|line| line.starts_with("Gid:"))
                    .unwrap();
                Ok(groups.split_whitespace().count() == 1
                    && gid
                        .split_whitespace()
                        .skip(1)
                        .all(|value| value == uid.to_string()))
            }));
        }
    }

    #[test]
    #[ignore = "requires root and CI UID pools"]
    fn s11_6_uid_release_requires_no_residual_files_in_shared_writable_dirs() {
        residual_test(DeploymentKind::Container);
    }

    struct ResidualCleanup {
        paths: Vec<std::path::PathBuf>,
        mq_name: String,
        shmid: Option<i32>,
        created: bool,
    }

    impl Drop for ResidualCleanup {
        fn drop(&mut self) {
            for path in &self.paths {
                let _ = fs::remove_file(path);
            }
            if !self.created {
                return;
            }
            let mut cleanup = Command::new("python3");
            cleanup.env_clear().args(["-c", "import ctypes,sys; l=ctypes.CDLL(None); l.mq_unlink(sys.argv[1].encode()); l.shmctl(int(sys.argv[2]),0,None) if int(sys.argv[2]) >= 0 else None", &self.mq_name, &self.shmid.unwrap_or(-1).to_string()]);
            thala_daemon::platform::unix::apply_container_job_credentials(
                &mut cleanup,
                24100,
                24100,
            );
            let _ = cleanup.status();
        }
    }

    pub(super) fn residual_test(deployment: DeploymentKind) {
        let (_runtime, config, connection) = setup_deployment(deployment);
        let job = seed(&connection, 1, 24100, "builder");
        thala_daemon::uid_lease::lease_apply(&connection, &config, &job).unwrap();
        let unique = format!("wp8-{}", std::process::id());
        let leftovers = [
            Path::new("/tmp").join(&unique),
            Path::new("/dev/shm").join(&unique),
        ];
        let socket_path = Path::new("/tmp").join(format!("{unique}.sock"));
        let mq_name = format!("/{unique}");
        let foreign = Path::new("/tmp").join(format!("{unique}.foreign"));
        let mut cleanup = ResidualCleanup {
            paths: Vec::new(),
            mq_name: mq_name.clone(),
            shmid: None,
            created: false,
        };
        if matches!(deployment, DeploymentKind::Local) {
            use std::io::Write;
            fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(&foreign)
                .unwrap()
                .write_all(b"unrelated")
                .unwrap();
            cleanup.paths.push(foreign.clone());
        }
        for path in &leftovers {
            assert!(run_as(24100, || {
                fs::OpenOptions::new()
                    .write(true)
                    .create_new(true)
                    .open(path)?;
                Ok(true)
            }));
            cleanup.paths.push(path.clone());
        }
        assert!(run_as(24100, || {
            let _socket = std::os::unix::net::UnixListener::bind(&socket_path)?;
            Ok(true)
        }));
        cleanup.paths.push(socket_path.clone());
        let mut ipc = Command::new("python3");
        ipc.env_clear().args([
            "-c",
            r#"
import ctypes, os, sys
lib = ctypes.CDLL(None, use_errno=True)
name = sys.argv[1].encode()
mq = lib.mq_open(name, os.O_CREAT | os.O_EXCL | os.O_RDWR, 0o600, None)
assert mq >= 0, ctypes.get_errno()
lib.mq_close(mq)
shm = lib.shmget(0, 4096, 0o1000 | 0o644)
if shm < 0:
    lib.mq_unlink(name)
    raise OSError(ctypes.get_errno(), 'shmget')
lib.shmat.restype = ctypes.c_void_p
address = lib.shmat(shm, None, 0)
if address == ctypes.c_void_p(-1).value:
    lib.shmctl(shm, 0, None)
    lib.mq_unlink(name)
    raise OSError(ctypes.get_errno(), 'shmat')
ctypes.memmove(address, b'prior-attempt-canary', 20)
lib.shmdt(ctypes.c_void_p(address))
print(shm)
"#,
            &mq_name,
        ]);
        thala_daemon::platform::unix::apply_container_job_credentials(&mut ipc, 24100, 24100);
        let output = ipc.output().unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        let shmid = String::from_utf8(output.stdout)
            .unwrap()
            .trim()
            .parse::<i32>()
            .unwrap();
        cleanup.shmid = Some(shmid);
        cleanup.created = true;
        if matches!(deployment, DeploymentKind::Local) {
            thala_daemon::uid_lease::tick(&connection, &config).unwrap();
            assert!(thala_daemon::uid_lease::processes_cleared(&connection, &job).unwrap());
            assert_eq!(
                thala_store::facts::load_uid_leases(&connection, false)
                    .unwrap()
                    .len(),
                1
            );
            assert!(leftovers.iter().all(|path| path.exists()) && socket_path.exists());
            assert!(Path::new("/dev/mqueue").join(&unique).exists());
        }
        let result = thala_daemon::uid_lease::tick(&connection, &config);
        let files_removed = leftovers.iter().all(|path| !path.exists()) && !socket_path.exists();
        let mq_removed = !Path::new("/dev/mqueue").join(&unique).exists();
        let table = fs::read_to_string("/proc/sysvipc/shm").unwrap();
        let shm_removed = !table
            .lines()
            .skip(1)
            .any(|line| line.split_whitespace().nth(1) == Some(shmid.to_string().as_str()));
        if shm_removed {
            cleanup.shmid = None;
        }
        if mq_removed && shm_removed {
            cleanup.created = false;
        }
        result.unwrap();
        if matches!(deployment, DeploymentKind::Local) {
            assert_eq!(fs::read(&foreign).unwrap(), b"unrelated");
        }
        assert!(files_removed, "file or AF_UNIX residue survived release");
        assert!(mq_removed, "POSIX mq survived release");
        assert!(shm_removed, "SysV shm survived release");
        assert!(thala_store::facts::load_uid_leases(&connection, false)
            .unwrap()
            .is_empty());
    }

    #[test]
    #[ignore = "requires root and CI UID pools"]
    fn s11_6_reused_uid_cannot_access_prior_tmpdir_or_candidate_state() {
        let (_runtime, config, connection) = setup();
        let first = seed(&connection, 1, 24300, "candidate_test");
        thala_daemon::uid_lease::lease_apply(&connection, &config, &first).unwrap();
        let candidate = Path::new(&config.paths.candidate_test_root).join("wp8@1");
        for child in ["home", "tmp", "state"] {
            fs::write(candidate.join(child).join("canary"), b"previous attempt").unwrap();
        }
        assert!(run_as(24300, || {
            rusqlite::Connection::open(candidate.join("state/candidate.db"))
                .map_err(std::io::Error::other)?
                .execute_batch("CREATE TABLE canary(value TEXT); INSERT INTO canary VALUES ('previous attempt');")
                .map_err(std::io::Error::other)?;
            let _socket =
                std::os::unix::net::UnixListener::bind(candidate.join("state/monitor.sock"))?;
            Ok(true)
        }));
        thala_daemon::uid_lease::tick(&connection, &config).unwrap();
        assert!(!candidate.exists());
        let second = seed(&connection, 2, 24300, "candidate_test");
        thala_daemon::uid_lease::lease_apply(&connection, &config, &second).unwrap();
        assert!(run_as(24300, || Ok(fs::read(
            candidate.join("state/canary")
        )
        .unwrap_err()
        .kind()
            == std::io::ErrorKind::NotFound)));
        for old in [
            candidate.join("state/candidate.db"),
            candidate.join("state/monitor.sock"),
        ] {
            assert!(run_as(24300, || Ok(fs::symlink_metadata(old)
                .unwrap_err()
                .kind()
                == std::io::ErrorKind::NotFound)));
        }
        let builder = seed(&connection, 3, 24100, "builder");
        thala_daemon::uid_lease::lease_apply(&connection, &config, &builder).unwrap();
        let tmp = Path::new(&config.paths.job_tmp_root).join("wp8@3");
        assert!(run_as(24100, || {
            fs::write(tmp.join("canary"), b"builder tmp")?;
            Ok(true)
        }));
        thala_daemon::uid_lease::tick(&connection, &config).unwrap();
        let next = seed(&connection, 4, 24100, "builder");
        thala_daemon::uid_lease::lease_apply(&connection, &config, &next).unwrap();
        assert!(run_as(24100, || Ok(fs::read(tmp.join("canary"))
            .unwrap_err()
            .kind()
            == std::io::ErrorKind::NotFound)));
    }

    #[test]
    #[ignore = "requires root and CI UID pools"]
    fn s17d_1_candidate_test_cannot_read_state_db() {
        let (_runtime, config, _connection) = setup();
        let database = Path::new(&config.paths.state_db);
        assert!(run_as(24300, || Ok(fs::File::open(database)
            .unwrap_err()
            .kind()
            == std::io::ErrorKind::PermissionDenied)));
    }

    #[test]
    #[ignore = "requires root, CI UID pools, and Unix sockets"]
    fn s17d_1_candidate_test_cannot_connect_monitor_socket() {
        let (_runtime, config, _connection) = setup();
        let socket = Path::new(&config.paths.state_dir).join("wp8-monitor.sock");
        let _listener = std::os::unix::net::UnixListener::bind(&socket).unwrap();
        assert!(run_as(24300, || Ok(
            std::os::unix::net::UnixStream::connect(socket)
                .unwrap_err()
                .kind()
                == std::io::ErrorKind::PermissionDenied
        )));
    }

    #[test]
    #[ignore = "requires root and CI UID pools"]
    fn s17d_1_candidate_test_cannot_modify_releases_current() {
        let (_runtime, config, _connection) = setup();
        let release = Path::new(&config.paths.release_root);
        fs::create_dir_all(release.join("build-test")).unwrap();
        mode(release, 0o755);
        mode(&release.join("build-test"), 0o555);
        std::os::unix::fs::symlink("build-test", release.join("current")).unwrap();
        assert!(run_as(24300, || Ok(fs::remove_file(
            release.join("current")
        )
        .unwrap_err()
        .kind()
            == std::io::ErrorKind::PermissionDenied
            && fs::write(release.join("build-test/injected"), b"x")
                .unwrap_err()
                .kind()
                == std::io::ErrorKind::PermissionDenied)));
    }

    #[test]
    #[ignore = "requires root and CI UID pools"]
    fn s11_6_container_mode_refuses_same_uid_fallback_with_reason() {
        let (runtime, config, _connection) = setup();
        let admin = runtime.repo_dir.join(".git/worktrees");
        if admin.exists() {
            fs::remove_dir_all(&admin).unwrap();
        }
        for _ in 0..2 {
            thala_daemon::layout::ensure_missing(&config).unwrap();
            assert_eq!(fs::metadata(&admin).unwrap().uid(), common::TEST_CORE_UID);
        }
        mode(&runtime.repo_dir.join(".git/refs"), 0o775);
        let error = thala_daemon::layout::ensure_missing(&config)
            .unwrap_err()
            .to_string();
        assert!(error.contains("refs") && error.contains("write"), "{error}");
    }

    fn core_scan_skill_list(config: &DaemonConfig, runtime: &common::TestRuntime) {
        let skills = runtime.root.path().join("wp14c-skills");
        fs::create_dir_all(&skills).unwrap();
        mode(&skills, 0o755);
        mode(runtime.root.path(), 0o755);
        let cache = config.paths.skill_cache_root.clone();
        let scanned = run_as(common::TEST_CORE_UID, || {
            thala_daemon::skills::scan_skill_root(
                &skills,
                Path::new(&cache),
                thala_domain::ids::Seq(1),
            )
            .map(|_| true)
        });
        assert!(scanned, "Core UID must be able to write the skill cache");
    }

    #[test]
    #[ignore = "requires root and CI UID pools"]
    fn wp14c_container_skill_cache_is_core_owned_and_core_can_scan() {
        let (runtime, config, _connection) = setup();
        let cache = Path::new(&config.paths.skill_cache_root);
        if cache.exists() {
            fs::remove_dir_all(cache).unwrap();
        }
        thala_daemon::layout::ensure_missing(&config).unwrap();
        let metadata = fs::metadata(cache).unwrap();
        assert_eq!(metadata.uid(), common::TEST_CORE_UID);
        assert_eq!(metadata.permissions().mode() & 0o7777, 0o755);
        core_scan_skill_list(&config, &runtime);
    }

    #[test]
    #[ignore = "requires root and CI UID pools"]
    fn wp14c_container_existing_root_owned_skill_cache_is_repaired() {
        let (runtime, config, _connection) = setup();
        let cache = Path::new(&config.paths.skill_cache_root);
        fs::create_dir_all(cache).unwrap();
        mode(cache, 0o755);
        assert!(Command::new("chown")
            .args(["0:0"])
            .arg(cache)
            .status()
            .unwrap()
            .success());
        thala_daemon::layout::ensure_missing(&config).unwrap();
        assert_eq!(fs::metadata(cache).unwrap().uid(), common::TEST_CORE_UID);
        core_scan_skill_list(&config, &runtime);
        // A symlinked cache is never followed or repaired.
        let target = runtime.root.path().join("elsewhere");
        fs::create_dir_all(&target).unwrap();
        fs::remove_dir_all(cache).unwrap();
        std::os::unix::fs::symlink(&target, cache).unwrap();
        assert!(thala_daemon::layout::ensure_missing(&config).is_err());
        assert_eq!(fs::metadata(&target).unwrap().uid(), 0);
    }

    #[test]
    #[ignore = "requires root and CI UID pools"]
    fn s11_6_uid_lease_not_reused_while_process_with_uid_alive() {
        straggler_test(DeploymentKind::Container);
    }

    pub(super) fn straggler_test(deployment: DeploymentKind) {
        let (_runtime, mut config, connection) = setup_deployment(deployment);
        let job = seed(&connection, 1, 24100, "builder");
        thala_daemon::uid_lease::lease_apply(&connection, &config, &job).unwrap();
        let mut command = Command::new("/usr/bin/setsid");
        command
            .args(["/bin/sleep", "60"])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        thala_daemon::platform::unix::apply_container_job_credentials(&mut command, 24100, 24100);
        let mut child = command.spawn().unwrap();
        let mut unrelated_worker = Command::new("/bin/true").spawn().unwrap();
        config.straggler_grace_secs = 60;
        thala_daemon::uid_lease::tick(&connection, &config).unwrap();
        assert!(!thala_daemon::uid_lease::processes_cleared(&connection, &job).unwrap());
        assert_eq!(
            thala_store::facts::load_uid_leases(&connection, false)
                .unwrap()
                .len(),
            1
        );
        if matches!(deployment, DeploymentKind::Local) {
            assert!(
                child.try_wait().unwrap().is_none(),
                "grace 期間 straggler 必須持續執行"
            );
        }
        config.straggler_grace_secs = 0;
        thala_daemon::uid_lease::tick(&connection, &config).unwrap();
        assert!(
            unrelated_worker.wait().unwrap().success(),
            "UID reaper stole another worker's child"
        );
        // The test process plays the tini/init parent here; the dedicated UID reaper must not
        // wait for another parent's child. A production orphan is adopted by tini instead.
        let status = child.wait().unwrap();
        if matches!(deployment, DeploymentKind::Local) {
            use std::os::unix::process::ExitStatusExt;
            assert_eq!(status.signal(), Some(9));
            assert_eq!(
                thala_store::facts::load_uid_leases(&connection, false)
                    .unwrap()
                    .len(),
                1
            );
        }
        thala_daemon::uid_lease::tick(&connection, &config).unwrap();
        if matches!(deployment, DeploymentKind::Local) {
            assert!(thala_daemon::uid_lease::processes_cleared(&connection, &job).unwrap());
            assert_eq!(
                thala_store::facts::load_uid_leases(&connection, false)
                    .unwrap()
                    .len(),
                1
            );
            thala_daemon::uid_lease::tick(&connection, &config).unwrap();
        }
        assert!(thala_store::facts::load_uid_leases(&connection, false)
            .unwrap()
            .is_empty());
    }

    #[test]
    #[ignore = "requires root and CI UID pools"]
    fn s11_6_straggler_killed_by_uid_then_lease_released() {
        s11_6_uid_lease_not_reused_while_process_with_uid_alive();
    }

    #[test]
    #[ignore = "requires root, CI UID pools, process reaping, and Core"]
    fn x2_wrapper_dead_without_terminal_setsid_straggler_reaped_before_collect() {
        builder_roundtrip("wrapper-dead");
    }

    #[test]
    #[ignore = "requires root, CI UID pools, process reaping, and Core"]
    fn x2_uid_lease_process_scan_blocks_new_attempt_until_absent() {
        builder_roundtrip("terminal-straggler");
    }

    #[test]
    #[ignore = "requires root and CI UID pools"]
    fn s11_6_parallel_preparation_home_rejects_running_persona_symlink_attack() {
        builder_roundtrip("prep-attack");
    }

    #[test]
    #[ignore = "requires root and CI UID pools"]
    fn s17c_5_spawn_failure_revokes_grant_and_retry_rebuilds_home() {
        builder_roundtrip("spawn-fail");
    }

    fn builder_claim_facts(
        claim: &str,
        head: &thala_domain::ids::CommitId,
    ) -> thala_domain::facts::ClaimFacts {
        let mut facts = thala_testkit::builders::ClaimFactsBuilder::new(claim).build();
        facts
            .gate_sources
            .values_mut()
            .for_each(|source| *source = head.clone());
        facts
    }

    #[test]
    fn x2_builder_roundtrip_adopted_plan_has_live_gate_sources() {
        use thala_domain::gate::GateRecord;
        use thala_domain::ids::Seq;
        use thala_domain::ports::GitHistoryPort;
        use thala_domain::snapshot::{SnapshotBody, SnapshotKind};

        let runtime = common::TestRuntime::new().unwrap();
        let git = thala_git::cli::GitCli::open(&runtime.repo_dir).unwrap();
        let head = git.head_commit(&runtime.repo_dir).unwrap().unwrap();
        let connection = thala_store::connection::open_in_memory().unwrap();
        let first = builder_claim_facts("wp8-builder", &head);
        thala_testkit::builders::write_claim_facts_fixture(&connection, &first).unwrap();
        // Both claims share the gate table. The first must remain valid while Core
        // collects it, or it can enqueue a Planner before the next Builder launch.
        for claim in ["wp8-builder", "wp8-next"] {
            let mut facts = builder_claim_facts(claim, &head);
            // Re-inserting an identical gate does not replace its immutable source.
            // Checking only the next claim's in-memory head would hide stale T0 rows.
            for gate in &facts.gates {
                thala_store::write::insert_gate(
                    &connection,
                    &GateRecord {
                        gate: gate.clone(),
                        source_commit: facts.gate_sources[&gate.identity()].clone(),
                        content_digest: thala_domain::digest::Digest::of(gate),
                        created_seq: Seq(100),
                    },
                )
                .unwrap();
            }
            facts.gate_sources = thala_store::facts::load_claim_facts(&connection, &first.claim.id)
                .unwrap()
                .gate_sources;
            let SnapshotBody::SkillList(skills) = &facts.snapshots[&SnapshotKind::SkillList].body
            else {
                panic!("fixture skill list missing");
            };
            let result = thala_domain::plan::validate_plan_against_gates(
                facts.plan.as_ref().unwrap(),
                None,
                &facts.gates,
                &facts.gate_sources,
                &|source| git.contains(&facts.claim.repo, &facts.claim.target_branch, source),
                skills,
                &facts.spec,
                &facts.workflow,
            );
            assert!(result.is_ok(), "{claim}: {result:?}");
        }
    }

    /// Keep the official root-daemon tick running until Core collects the job or leaves.
    ///
    /// `stored_verdicts` writes a new harvest-digest request only after Core starts. A tick that
    /// already finished before that request exists cannot answer it.
    fn pump_root_daemon_until_collected(
        connection: &StoreConnectionReceipt,
        config: &DaemonConfig,
        job: &JobRef,
        deadline: Instant,
        mut core_alive: impl FnMut() -> bool,
    ) -> bool {
        loop {
            let collected: bool = connection
                .query_row(
                    "SELECT terminal_collected FROM jobs WHERE job_id=?1 AND attempt=?2",
                    rusqlite::params![job.job.as_ref(), job.attempt],
                    |row| row.get(0),
                )
                .unwrap();
            if collected {
                return true;
            }
            if !core_alive() || Instant::now() >= deadline {
                return false;
            }
            thala_daemon::uid_lease::tick(connection, config).unwrap();
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    /// Collection wait used after the UID is already clear.
    ///
    /// Reaping ticks stop at `processes_cleared`. Core writes the harvest-digest request only
    /// after that, so this wait keeps calling the root daemon until Core collects or leaves.
    fn pump_held_lease_collection_wait(
        connection: &StoreConnectionReceipt,
        config: &DaemonConfig,
        job: &JobRef,
        deadline: Instant,
        core_alive: impl FnMut() -> bool,
    ) -> bool {
        pump_root_daemon_until_collected(connection, config, job, deadline, core_alive)
    }

    #[test]
    fn builder_roundtrip_collection_wait_answers_digest_requested_after_clearance() {
        let root = tempfile::tempdir().unwrap();
        let config = digest_wait_config(root.path());
        fs::create_dir_all(&config.paths.state_dir).unwrap();
        let connection =
            thala_store::connection::open_path(Path::new(&config.paths.state_db)).unwrap();
        let job = seed_cleared_builder(&connection);
        let worktree = Path::new(&config.paths.worktree_root).join("claim-1/job-1/1");
        fs::create_dir_all(worktree.join(".git")).unwrap();
        let head = "a".repeat(40);
        fs::write(worktree.join(".git/HEAD"), format!("{head}\n")).unwrap();
        fs::write(worktree.join("f.txt"), b"v1").unwrap();
        connection
            .execute(
                "INSERT INTO worktrees(worktree_id,job_id,attempt,claim_id,path,created_seq)
                 VALUES('job-1@1','job-1',1,'claim-1',?1,5)",
                [worktree.to_str().unwrap()],
            )
            .unwrap();
        // Thread-local. A panic must not leave later tests on this worker scanning an empty pid list.
        struct RestoreLivePids;
        impl Drop for RestoreLivePids {
            fn drop(&mut self) {
                thala_daemon::uid_lease::test_set_live_pids(None);
            }
        }
        let _restore_live_pids = RestoreLivePids;
        thala_daemon::uid_lease::test_set_live_pids(Some(vec![]));
        thala_daemon::uid_lease::tick(&connection, &config).unwrap();
        assert!(
            thala_store::facts::latest_harvest_digest_request(&connection, &job)
                .unwrap()
                .is_none(),
            "a tick before Core requests a digest must not invent one"
        );
        let seq = thala_store::write::request_harvest_digest(&connection, &job, 1).unwrap();
        assert!(
            thala_store::facts::harvest_digest_answer(&connection, &job, seq)
                .unwrap()
                .is_none(),
            "the clearance tick cannot answer a request Core has not written yet"
        );
        let mut answered = false;
        let collected = pump_root_daemon_until_collected(
            &connection,
            &config,
            &job,
            Instant::now() + Duration::from_secs(3),
            || {
                let pending = thala_store::facts::harvest_digest_answer(&connection, &job, seq)
                    .unwrap()
                    .is_none();
                if !pending {
                    answered = true;
                }
                pending
            },
        );
        assert!(
            answered,
            "collection wait must keep ticking uid_lease while Core is alive"
        );
        assert!(
            !collected,
            "answering the digest must not collect the job by itself"
        );
        let (answered_head, _) = thala_store::facts::harvest_digest_answer(&connection, &job, seq)
            .unwrap()
            .expect("answered")
            .expect("done");
        assert_eq!(answered_head, head);
    }

    #[test]
    fn held_lease_collection_wait_answers_digest_requested_after_clearance() {
        let root = tempfile::tempdir().unwrap();
        let config = digest_wait_config(root.path());
        fs::create_dir_all(&config.paths.state_dir).unwrap();
        let connection =
            thala_store::connection::open_path(Path::new(&config.paths.state_db)).unwrap();
        let job = seed_cleared_builder(&connection);
        let worktree = Path::new(&config.paths.worktree_root).join("claim-1/job-1/1");
        fs::create_dir_all(worktree.join(".git")).unwrap();
        let head = "b".repeat(40);
        fs::write(worktree.join(".git/HEAD"), format!("{head}\n")).unwrap();
        fs::write(worktree.join("f.txt"), b"v1").unwrap();
        connection
            .execute(
                "INSERT INTO worktrees(worktree_id,job_id,attempt,claim_id,path,created_seq)
                 VALUES('job-1@1','job-1',1,'claim-1',?1,5)",
                [worktree.to_str().unwrap()],
            )
            .unwrap();
        struct RestoreLivePids;
        impl Drop for RestoreLivePids {
            fn drop(&mut self) {
                thala_daemon::uid_lease::test_set_live_pids(None);
            }
        }
        let _restore_live_pids = RestoreLivePids;
        thala_daemon::uid_lease::test_set_live_pids(Some(vec![]));
        thala_daemon::uid_lease::tick(&connection, &config).unwrap();
        assert!(
            thala_store::facts::latest_harvest_digest_request(&connection, &job)
                .unwrap()
                .is_none(),
            "clearance ticks that finish before Core's request must not invent a digest"
        );
        let seq = thala_store::write::request_harvest_digest(&connection, &job, 1).unwrap();
        assert!(
            thala_store::facts::harvest_digest_answer(&connection, &job, seq)
                .unwrap()
                .is_none(),
            "the clearance tick cannot answer a request Core has not written yet"
        );
        let mut answered = false;
        let collected = pump_held_lease_collection_wait(
            &connection,
            &config,
            &job,
            Instant::now() + Duration::from_secs(3),
            || {
                let pending = thala_store::facts::harvest_digest_answer(&connection, &job, seq)
                    .unwrap()
                    .is_none();
                if !pending {
                    answered = true;
                }
                pending
            },
        );
        assert!(
            answered,
            "held-lease collection wait must keep ticking uid_lease while Core is alive"
        );
        assert!(
            !collected,
            "answering the digest must not collect the job by itself"
        );
        let (answered_head, _) = thala_store::facts::harvest_digest_answer(&connection, &job, seq)
            .unwrap()
            .expect("answered")
            .expect("done");
        assert_eq!(answered_head, head);
    }

    fn digest_wait_config(root: &Path) -> DaemonConfig {
        let mut paths = thala_daemon::config::runtime_paths_from(root, root);
        paths.state_dir = root.join("state").display().to_string();
        paths.job_home_root = root.join("homes").display().to_string();
        paths.job_tmp_root = root.join("tmp").display().to_string();
        paths.attempt_objects_root = root.join("objects").display().to_string();
        paths.candidate_test_root = root.join("candidate").display().to_string();
        paths.worktree_root = root.join("worktrees").display().to_string();
        paths.credential_cache_dir = root.join("cred-cache").display().to_string();
        paths.credential_source_dir = root.join("cred-src").display().to_string();
        paths.release_root = root.join("releases").display().to_string();
        paths.release_probe_root = root.join("release-probe").display().to_string();
        paths.import_quarantine_root = root.join("quarantine").display().to_string();
        let mut config = serde_json::from_value::<DaemonConfig>(serde_json::json!({
            "paths": paths,
            "repo_dir": root.join("repo"),
            "harness_tables": [],
            "persona_uids": {},
            "core_uid": null,
            "same_uid_execution_enabled": false,
            "discovery_concurrency": 1,
            "launch_quota_max_age_secs": 60,
            "job_timeout_secs": {},
            "gate_timeout_secs": 60,
            "straggler_grace_secs": 0,
            "kill_grace_secs": 1,
            "retention_secs": 60,
            "tick_interval_ms": 10,
            "worktree_capacity": 2,
            "job_git_identity": ["thala", "thala@example.invalid"],
            "powershell_bin": "pwsh",
            "inherited_env": {},
            "toolchain_executables": {},
            "deployment": "container"
        }))
        .unwrap();
        config.paths = paths;
        config
    }

    fn seed_cleared_builder(connection: &StoreConnectionReceipt) -> JobRef {
        connection
            .execute_batch(
                "INSERT INTO specs(spec_id, version, content_json, content_digest, created_seq)
                   VALUES ('spec-1', 1, '{}', 'd-spec', 1);
                 INSERT INTO workflows(workflow_identity, kind, version, definition_json)
                   VALUES ('wf-1', 'classify_children', 1, '{}');
                 INSERT INTO claims(claim_id, root_claim_id, parent_claim_id, issue_ref, repo,
                                    target_branch, spec_id, spec_version, workflow_identity,
                                    authorization_version, created_seq)
                   VALUES ('claim-1', 'claim-1', NULL, NULL, 'org/repo', 'main', 'spec-1', 1,
                           'wf-1', 1, 2);
                 INSERT INTO jobs(job_id, attempt, claim_id, stage_id, persona, agent_harness,
                                  agent_model, shell, stage_contract_digest, input_manifest_digest,
                                  input_manifest_json, skill_list_digest, reservation_id,
                                  generation, state, is_current, terminal_collected, created_seq)
                   VALUES ('job-1', 1, 'claim-1', 'stage-1', 'builder', 'codex', 'model-x', 'bash',
                           'd-stage', 'd-manifest', '{}', 'd-skills', 'res-1', 0, 'terminal', 1,
                           0, 3);
                 INSERT INTO uid_leases(lease_id, pool, uid, gid, job_id, attempt, leased_seq)
                   VALUES ('job-1:1', 'builder', 39999, 39999, 'job-1', 1, 4);
                 UPDATE jobs SET runtime_instance_id = 'runtime' WHERE job_id = 'job-1' AND attempt = 1;
                 INSERT INTO process_tree_exits(job_id, attempt, runtime_instance_id, origin, reason, observed_seq)
                   VALUES ('job-1', 1, 'runtime', 'daemon', 'tree_exited', 5);",
            )
            .unwrap();
        let job = JobRef {
            job: "job-1".into(),
            attempt: 1,
        };
        thala_store::write::mark_uid_processes_cleared(connection, &job).unwrap();
        job
    }

    struct LeaseCheckingTree<'a> {
        inner: common::launch::TestProcessTree,
        connection: &'a StoreConnectionReceipt,
        job: &'a JobRef,
        local: bool,
        checked: std::cell::Cell<bool>,
    }

    impl thala_daemon::platform::ProcessTreePort for LeaseCheckingTree<'_> {
        fn spawn_wrapper(
            &self,
            launch_path: &str,
            config_path: &str,
            launch: &thala_domain::job::LaunchRecord,
        ) -> Result<std::process::Child, thala_daemon::platform::LaunchError> {
            if self.local {
                let leases = thala_store::facts::load_uid_leases(self.connection, false).unwrap();
                let lease = leases.iter().find(|lease| lease.job == *self.job).unwrap();
                assert_eq!(lease.pool, UidPoolKind::Builder);
                let recorded: thala_domain::job::LaunchRecord =
                    thala_daemon::envelope_io::read_json(launch_path).unwrap();
                assert_eq!(recorded.uid_gid, Some((lease.uid, lease.gid)));
                assert_eq!(launch.uid_gid, recorded.uid_gid);
                self.checked.set(true);
            }
            self.inner.spawn_wrapper(launch_path, config_path, launch)
        }

        fn probe(
            &self,
            runtime: &thala_domain::job::RuntimeRecord,
        ) -> thala_domain::job::ProcessFacts {
            self.inner.probe(runtime)
        }

        fn nonce_process_exists(
            &self,
            nonce: &str,
            launch: &thala_domain::job::LaunchRecord,
        ) -> Option<bool> {
            self.inner.nonce_process_exists(nonce, launch)
        }

        fn kill_tree(
            &self,
            runtime: &thala_domain::job::RuntimeRecord,
            grace_secs: u64,
        ) -> Result<(), thala_daemon::platform::LaunchError> {
            self.inner.kill_tree(runtime, grace_secs)
        }

        fn kill_by_nonce(
            &self,
            launch: &thala_domain::job::LaunchRecord,
            grace_secs: u64,
        ) -> Result<(), thala_daemon::platform::LaunchError> {
            self.inner.kill_by_nonce(launch, grace_secs)
        }
    }

    fn builder_roundtrip(
        case: &str,
    ) -> (
        common::TestRuntime,
        DaemonConfig,
        StoreConnectionReceipt,
        thala_domain::ids::CommitId,
    ) {
        builder_roundtrip_deployment(case, DeploymentKind::Container)
    }

    pub(super) fn builder_roundtrip_deployment(
        case: &str,
        deployment: DeploymentKind,
    ) -> (
        common::TestRuntime,
        DaemonConfig,
        StoreConnectionReceipt,
        thala_domain::ids::CommitId,
    ) {
        use thala_domain::snapshot::{SnapshotBody, SnapshotKind};
        let (runtime, mut config, connection) = setup_deployment(deployment);
        let local = deployment == DeploymentKind::Local;
        let shared_objects = runtime.repo_dir.join(".git/objects");
        fn nodes(root: &Path) -> Vec<(std::path::PathBuf, u32, u32)> {
            fn walk(root: &Path, path: &Path, result: &mut Vec<(std::path::PathBuf, u32, u32)>) {
                let meta = fs::symlink_metadata(path).unwrap();
                result.push((
                    path.strip_prefix(root).unwrap().to_owned(),
                    meta.uid(),
                    meta.mode(),
                ));
                if meta.is_dir() {
                    for entry in fs::read_dir(path).unwrap() {
                        walk(root, &entry.unwrap().path(), result);
                    }
                }
            }
            let mut result = Vec::new();
            walk(root, root, &mut result);
            result.sort();
            result
        }
        let before_objects = nodes(&shared_objects);
        let source_marker =
            Path::new(&config.paths.credential_source_home).join(".codex/auth.json");
        if local {
            fs::create_dir_all(source_marker.parent().unwrap()).unwrap();
            fs::write(&source_marker, b"source-fixture").unwrap();
            let cache = Path::new(&config.paths.credential_cache_dir).join(".codex/auth.json");
            fs::create_dir_all(cache.parent().unwrap()).unwrap();
            fs::write(cache, b"grant-fixture").unwrap();
        }

        let git = thala_git::cli::GitCli::open(&runtime.repo_dir).unwrap();
        let head = git.head_commit(&runtime.repo_dir).unwrap().unwrap();
        let mut facts = builder_claim_facts("wp8-builder", &head);
        let model = facts
            .authorization
            .allowed_agent_models
            .iter()
            .find(|model| model.harness == "codex")
            .unwrap()
            .model
            .clone();
        let mutation = match case {
            "corrupt" => {
                r#"; object=$(git rev-parse HEAD:first.txt); prefix=$(printf %.2s "$object"); suffix=${object#??}; chmod u+w "$GIT_OBJECT_DIRECTORY/$prefix/$suffix"; printf malformed > "$GIT_OBJECT_DIRECTORY/$prefix/$suffix""#
            }
            "preplant" => {
                r#"; object=$(git rev-parse HEAD:README.md); prefix=$(printf %.2s "$object"); suffix=${object#??}; mkdir -p "$GIT_OBJECT_DIRECTORY/$prefix"; printf malformed > "$GIT_OBJECT_DIRECTORY/$prefix/$suffix""#
            }
            "dangling" => {
                r#"; object=$(git rev-parse HEAD:first.txt); prefix=$(printf %.2s "$object"); suffix=${object#??}; rm "$GIT_OBJECT_DIRECTORY/$prefix/$suffix""#
            }
            "repack" => repack_attempt_command(),
            "valid"
            | "wrapper-dead"
            | "terminal-straggler"
            | "spawn-fail"
            | "prep-attack"
            | "repack-before-commit" => "",
            _ => panic!("unknown WP8 case"),
        };
        let before_commit = if case == "repack-before-commit" {
            r#"set -e; printf initial > initial.txt && git add initial.txt && git commit -q -m initial && for n in $(seq 0 255); do dir="$GIT_OBJECT_DIRECTORY/$(printf %02x "$n")"; [ -d "$dir" ] || continue; for object in "$dir"/*; do [ -f "$object" ] || continue; printf '%s%s\n' "${dir##*/}" "${object##*/}"; done; done > "$HOME/loose-objects" && [ -s "$HOME/loose-objects" ] && git pack-objects "$GIT_OBJECT_DIRECTORY/pack/pack" < "$HOME/loose-objects" && git prune-packed && ! mkdir "$GIT_OBJECT_DIRECTORY/unexpected" 2>/dev/null && ! rmdir "$GIT_OBJECT_DIRECTORY/00" 2>/dev/null && packs=0 && for pack in "$GIT_OBJECT_DIRECTORY"/pack/*.pack; do if [ -f "$pack" ]; then packs=$((packs + 1)); fi; done && dirs=0 && for n in $(seq 0 255); do dir="$GIT_OBJECT_DIRECTORY/$(printf %02x "$n")"; if [ -d "$dir" ]; then dirs=$((dirs + 1)); fi; done && printf '%s %s\n' "$packs" "$dirs" > "$HOME/pack-evidence" && "#
        } else {
            ""
        };
        let action = format!("alias.wp8=!{before_commit}cat /proc/self/status > \"$HOME/status.txt\" && printf first > first.txt && printf second > second.txt && git add first.txt second.txt && git commit -q -m wp8{mutation}");
        let scenario = runtime
            .write_scenario(&serde_json::json!({
                "paid_call":false,"model":model,"skill_usage_reported":true,"codex_thread_id":"wp8-builder-thread",
                "git_actions":[["-c",action,"wp8"]],
                "spawn_descendant_secs": if matches!(case, "wrapper-dead" | "terminal-straggler") { Some(60) } else { None },
                "spawn_descendant_levels": 0,
                "sleep_secs": if case == "wrapper-dead" { 60 } else { 0 }
            }))
            .unwrap();
        let binary = runtime.fake_harness_dir.join("wp8-fake-harness");
        fs::copy(env!("CARGO_BIN_EXE_thala-fake-harness"), &binary).unwrap();
        mode(&binary, 0o755);
        let shim = runtime.fake_harness_dir.join("wp8-codex");
        fs::write(&shim, format!("#!/bin/sh\nexport THALA_FAKE_AS=codex\nexport THALA_FAKE_SCENARIO='{}'\nexec '{}' \"$@\"\n", scenario.display(), binary.display())).unwrap();
        if matches!(case, "wrapper-dead" | "terminal-straggler") {
            let text = fs::read_to_string(&shim).unwrap().replace("#!/bin/sh\n", "#!/bin/sh\nexport THALA_FAKE_CHILD_SETSID=1\nexport THALA_FAKE_DESCENDANT_READY=\"$HOME/escaped.pid\"\n");
            fs::write(&shim, text).unwrap();
            config.straggler_grace_secs = 3600;
        }
        mode(&shim, 0o755);
        mode(&scenario, 0o644);
        config
            .harness_executables
            .insert(HarnessKind::Codex, shim.display().to_string());
        config
            .inherited_env
            .insert("THALA_FAKE_AS".into(), "codex".into());
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_secs();
        let discovery = DiscoveryRecord {
            harness: HarnessKind::Codex,
            unavailable_reason: None,
            cli_present: true,
            version: Some("fake".into()),
            available_models: vec![model],
            login: LoginState::LoggedIn,
            quota_readable: false,
            skill_support: SkillSupport::MaterializedDirectory,
            signals: Default::default(),
            observed_unix: now,
            login_failure_valid_until_unix: None,
        };
        let job = common::launch::install_ready_builder_fixture(
            &connection,
            &mut facts,
            head.clone(),
            discovery.clone(),
            None,
        )
        .unwrap();
        let cache_key = Path::new(&config.paths.credential_cache_dir).join(".codex/auth.json");
        if case == "spawn-fail" {
            fs::create_dir_all(cache_key.parent().unwrap()).unwrap();
            fs::write(&cache_key, b"spawn-failure-secret").unwrap();
        }
        let mut attacker = None;
        if case == "prep-attack" {
            // The first builder still owns the fixed persona UID while this attempt prepares.
            // Keep its claim/job facts valid: Core also reads this DB during collection.
            let mut running = job.clone();
            running.r#ref.job = "wp8-running-persona".into();
            running.reservation = "wp8-running-persona-reservation".into();
            running.current = false;
            running.state = thala_domain::job::JobState::Terminal { collected: true };
            thala_store::write::insert_job(&connection, &running).unwrap();
            connection
                .execute(
                    "INSERT INTO uid_leases(lease_id,pool,uid,gid,job_id,attempt,leased_seq)
                 VALUES('wp8-running-persona:1','builder',24100,24100,?1,1,4)",
                    [running.r#ref.job.as_ref()],
                )
                .unwrap();
            config
                .persona_uids
                .insert(thala_domain::persona::Persona::Builder, (24100, 24100));
            let future_home = Path::new(&config.paths.job_home_root)
                .join(format!("{}@{}", job.r#ref.job, job.r#ref.attempt));
            let mut command = Command::new("/usr/bin/python3");
            command.args(["-c", "import os,sys,time\np=sys.argv[1]+'/.gitconfig'\nsuccess=0\nfor i in range(1500):\n try:os.symlink(sys.argv[2],p);success+=1\n except OSError:pass\n time.sleep(.001)\nprint(success)",future_home.to_str().unwrap(),&config.paths.state_db]).stdout(Stdio::piped()).stderr(Stdio::inherit());
            thala_daemon::platform::unix::apply_container_job_credentials(
                &mut command,
                24100,
                24100,
            );
            attacker = Some(command.spawn().unwrap());
        }
        let mut wrappers = Vec::new();
        let mut doctor = Vec::new();
        if case == "spawn-fail" {
            let failing = common::launch_recovery::RecoveryProcessTree::new(false, true, false);
            thala_daemon::launch::launch_ready_jobs(
                &config,
                &connection,
                "wp8-runtime",
                Some(JobIsolation::UidSeparated),
                &BTreeMap::from([(HarnessKind::Codex, discovery.clone())]),
                &mut doctor,
                &mut wrappers,
                &failing,
            )
            .unwrap();
            assert_eq!(failing.spawn_count(), 1);
            assert!(wrappers.is_empty());
            let grants =
                thala_store::facts::load_credential_grants(&connection, Some(&job.r#ref)).unwrap();
            assert_eq!(grants.len(), 1);
            assert_eq!(
                grants[0].state,
                thala_domain::job::CredentialGrantStateKind::Revoked
            );
            fn no_secret(path: &Path) {
                if path.is_dir() {
                    for entry in fs::read_dir(path).unwrap() {
                        no_secret(&entry.unwrap().path());
                    }
                } else if path.is_file() {
                    assert!(!fs::read(path)
                        .unwrap()
                        .windows(b"spawn-failure-secret".len())
                        .any(|bytes| bytes == b"spawn-failure-secret"));
                }
            }
            no_secret(Path::new(&config.paths.isolation_root));
        }
        // The normal helper is a subreaper and captures setsid descendants. Inject
        // loss of that containment for the terminal-present branch; the wrapper-dead
        // branch below uses the normal production setup and kills it before terminal.
        let process_tree = if case == "terminal-straggler" {
            common::launch::TestProcessTree::without_subreaper()
        } else {
            common::launch::TestProcessTree::new()
        };
        let process_tree = LeaseCheckingTree {
            inner: process_tree,
            connection: &connection,
            job: &job.r#ref,
            local,
            checked: std::cell::Cell::new(false),
        };
        thala_daemon::launch::launch_ready_jobs(
            &config,
            &connection,
            "wp8-runtime",
            Some(JobIsolation::UidSeparated),
            &BTreeMap::from([(HarnessKind::Codex, discovery.clone())]),
            &mut doctor,
            &mut wrappers,
            &process_tree,
        )
        .unwrap();
        if local {
            assert!(process_tree.checked.get());
        }
        if let Some(attacker) = attacker {
            let output = attacker.wait_with_output().unwrap();
            assert!(output.status.success());
            assert_eq!(
                String::from_utf8(output.stdout).unwrap().trim(),
                "0",
                "a running persona UID reached another attempt's preparation HOME"
            );
            assert!(
                connection
                    .query_row("PRAGMA integrity_check", [], |row| row.get::<_, String>(0))
                    .unwrap()
                    == "ok"
            );
        }
        assert_eq!(wrappers.len(), 1, "{doctor:?}");
        if local {
            let leases = thala_store::facts::load_uid_leases(&connection, false).unwrap();
            let lease = leases.iter().find(|lease| lease.job == job.r#ref).unwrap();
            assert_eq!(lease.pool, UidPoolKind::Builder);
            let directory = Path::new(&config.paths.runtime_root)
                .join(format!("job-{}@{}", job.r#ref.job, job.r#ref.attempt));
            let launch: thala_domain::job::LaunchRecord =
                thala_daemon::envelope_io::read_json(directory.join("launch.json")).unwrap();
            assert_eq!(launch.uid_gid, Some((lease.uid, lease.gid)));
            let credential = Path::new(&launch.job_home).join(".codex/auth.json");
            assert!(fs::read(&credential).unwrap() == b"grant-fixture");
            let grants =
                thala_store::facts::load_credential_grants(&connection, Some(&job.r#ref)).unwrap();
            assert_eq!(grants.len(), 1);
            assert_eq!(
                grants[0].state,
                thala_domain::job::CredentialGrantStateKind::Materialized
            );
            let root = std::path::absolute(thala_daemon::harness_config::config_root_for(
                &config, &job.r#ref,
            ))
            .unwrap();
            assert_eq!(Path::new(&launch.env["CODEX_HOME"]), root);
            let config_path = root.join("config.toml");
            let meta = fs::symlink_metadata(&config_path).unwrap();
            assert!(meta.is_file());
            assert_eq!(
                (meta.uid(), meta.gid(), meta.mode() & 0o7777),
                (0, 0, 0o444)
            );
            let codex = config
                .harness_tables
                .iter()
                .find(|table| table.harness == HarnessKind::Codex)
                .unwrap();
            assert_eq!(
                fs::read_to_string(&config_path).unwrap(),
                codex.config_files[0].contents
            );
            let meta = fs::symlink_metadata(&root).unwrap();
            assert!(meta.is_dir());
            assert_eq!((meta.uid(), meta.gid()), (0, lease.gid));
            assert_ne!(meta.mode() & 0o1000, 0);
            let auth = root.join("auth.json");
            assert!(fs::symlink_metadata(&auth)
                .unwrap()
                .file_type()
                .is_symlink());
            assert_eq!(fs::read_link(&auth).unwrap(), credential);
            thala_daemon::platform::unix::run_as_uid(lease.uid, lease.gid, move || {
                assert_eq!(fs::read(auth)?, b"grant-fixture");
                assert_eq!(
                    fs::OpenOptions::new()
                        .write(true)
                        .open(config_path)
                        .unwrap_err()
                        .kind(),
                    std::io::ErrorKind::PermissionDenied
                );
                Ok(true)
            })
            .unwrap();
        }
        if case == "spawn-fail" {
            let grants =
                thala_store::facts::load_credential_grants(&connection, Some(&job.r#ref)).unwrap();
            assert_eq!(grants.len(), 2);
            assert_eq!(
                grants[1].state,
                thala_domain::job::CredentialGrantStateKind::Materialized
            );
            let home = Path::new(&config.paths.job_home_root)
                .join(format!("{}@{}", job.r#ref.job, job.r#ref.attempt));
            assert_eq!(
                fs::read(home.join(".codex/auth.json")).unwrap(),
                b"spawn-failure-secret"
            );
        }
        if matches!(case, "wrapper-dead" | "terminal-straggler") {
            let directory = Path::new(&config.paths.runtime_root)
                .join(format!("job-{}@{}", job.r#ref.job, job.r#ref.attempt));
            let home = Path::new(&config.paths.job_home_root)
                .join(format!("{}@{}", job.r#ref.job, job.r#ref.attempt));
            let deadline = Instant::now() + Duration::from_secs(20);
            while !home.join("escaped.pid").exists() {
                assert!(
                    Instant::now() < deadline,
                    "{}",
                    common::wp7::runtime_directory_diagnostic(&directory)
                );
                std::thread::sleep(Duration::from_millis(10));
            }
            if case == "wrapper-dead" {
                let record: thala_domain::job::RuntimeRecord =
                    thala_daemon::envelope_io::read_json(directory.join("runtime.json")).unwrap();
                let status = Command::new("/bin/kill")
                    .args([
                        "-KILL",
                        "--",
                        &format!("-{}", record.envelope.process_group_id),
                    ])
                    .status()
                    .unwrap();
                assert!(status.success());
            }
            for child in wrappers {
                let status = common::wait_for_child(child, Duration::from_secs(20)).unwrap();
                if case == "terminal-straggler" {
                    assert!(
                        status.success(),
                        "wrapper failed: {status}; {}",
                        common::wp7::runtime_directory_diagnostic(&directory)
                    );
                }
            }
            assert_eq!(
                directory.join("terminal.json").exists(),
                case == "terminal-straggler"
            );
            let record: thala_domain::job::RuntimeRecord =
                thala_daemon::envelope_io::read_json(directory.join("runtime.json")).unwrap();
            let port = thala_daemon::platform::unix::process_tree_port(BTreeMap::new());
            let deadline = Instant::now() + Duration::from_secs(5);
            loop {
                let outcome = thala_daemon::rediscover::inspect_runtime(&port, &record);
                if thala_daemon::rediscover::record_confirmed_exit(
                    &connection,
                    &job.r#ref,
                    &record,
                    outcome,
                    "tree_exited",
                )
                .unwrap()
                {
                    break;
                }
                assert!(
                    Instant::now() < deadline,
                    "process tree did not exit: {outcome:?}"
                );
                std::thread::sleep(Duration::from_millis(10));
            }
            thala_daemon::uid_lease::tick(&connection, &config).unwrap();
            assert!(!thala_daemon::uid_lease::processes_cleared(&connection, &job.r#ref).unwrap());
            let config_path = runtime.root.path().join("wp8-held-core.json");
            fs::write(&config_path, serde_json::to_vec(&config).unwrap()).unwrap();
            let mut command = Command::new(env!("CARGO_BIN_EXE_thala-core"));
            command
                .env_clear()
                .envs(&config.inherited_env)
                // 收取交易提交後，Core 可能立刻派送下一次重試，搶走唯一的 UID。
                // 在原本要結束 Core 的交接點暫停，讓下一個 claim 驗證租約重用。
                .env("THALA_TEST_PAUSE_AT", "core_harvest_after_commit")
                .env("THALA_TEST_PAUSE_DIR", &config.paths.state_dir)
                .args([
                    "--config",
                    config_path.to_str().unwrap(),
                    "--runtime-instance",
                    "wp8-runtime",
                    "--isolation",
                    "uid_separated",
                ])
                .stdout(Stdio::null())
                .stderr(Stdio::inherit());
            thala_daemon::platform::unix::apply_container_job_credentials(
                &mut command,
                common::TEST_CORE_UID,
                common::TEST_CORE_GID,
            );
            let mut core = command.spawn().unwrap();
            let deadline = Instant::now() + Duration::from_secs(5);
            while !Path::new(&config.paths.state_dir)
                .join("core-tick.json")
                .exists()
            {
                assert!(
                    Instant::now() < deadline && core.try_wait().unwrap().is_none(),
                    "Core did not tick while lease held"
                );
                std::thread::sleep(Duration::from_millis(10));
            }
            let collected: bool = connection
                .query_row(
                    "SELECT terminal_collected FROM jobs WHERE job_id=?1 AND attempt=?2",
                    rusqlite::params![job.r#ref.job.as_ref(), job.r#ref.attempt],
                    |row| row.get(0),
                )
                .unwrap();
            assert!(!collected, "harvest passed live leased UID");
            let count: i64 = connection
                .query_row(
                    "SELECT count(*) FROM jobs WHERE claim_id=?1",
                    [job.claim.as_ref()],
                    |row| row.get(0),
                )
                .unwrap();
            assert_eq!(
                count, 1,
                "a new job appeared while escaped UID was alive (including an invalid-plan Planner)"
            );
            config.straggler_grace_secs = 0;
            let deadline = Instant::now() + Duration::from_secs(10);
            while !thala_daemon::uid_lease::processes_cleared(&connection, &job.r#ref).unwrap() {
                thala_daemon::uid_lease::tick(&connection, &config).unwrap();
                assert!(Instant::now() < deadline, "UID reaping did not converge");
                std::thread::sleep(Duration::from_millis(20));
            }
            // Those ticks can finish before Core writes the harvest-digest request.
            let deadline = Instant::now() + Duration::from_secs(20);
            let collected =
                pump_held_lease_collection_wait(&connection, &config, &job.r#ref, deadline, || {
                    core.try_wait().unwrap().is_none()
                });
            assert!(collected, "Core did not collect after UID cleared");
            let _ = core.kill();
            let _ = core.wait();
            thala_daemon::uid_lease::tick(&connection, &config).unwrap();
            assert!(thala_store::facts::load_uid_leases(&connection, false)
                .unwrap()
                .is_empty());
            assert!(!home.exists());
            let sequences:(i64,i64,i64)=connection.query_row("SELECT l.processes_cleared_seq,r.result_seq,l.released_seq FROM uid_leases l JOIN job_results r USING(job_id,attempt) WHERE l.job_id=?1",[job.r#ref.job.as_ref()],|row|Ok((row.get(0)?,row.get(1)?,row.get(2)?))).unwrap();
            assert!(sequences.0 < sequences.1 && sequences.1 < sequences.2);
            // With the sole builder UID now released, a real new Ready claim can launch again.
            config
                .uid_pools
                .insert(UidPoolKind::Builder, vec![(24100, 24100)]);
            let mut next_facts = builder_claim_facts("wp8-next", &head);
            let next_discovery = DiscoveryRecord {
                harness: HarnessKind::Codex,
                unavailable_reason: None,
                cli_present: true,
                version: Some("fake".into()),
                available_models: vec![job.agent_model.model.clone()],
                login: LoginState::LoggedIn,
                quota_readable: false,
                skill_support: SkillSupport::MaterializedDirectory,
                signals: Default::default(),
                observed_unix: SystemTime::now()
                    .duration_since(UNIX_EPOCH)
                    .unwrap()
                    .as_secs(),
                login_failure_valid_until_unix: None,
            };
            let next = common::wp7::install_ready_builder_claim(
                &connection,
                &mut next_facts,
                "wp8-next-job",
                "wp8-next-reservation",
                "wp8-next-budget",
                head.clone(),
                next_discovery.clone(),
                4,
                None,
            )
            .unwrap();
            fs::write(
                &scenario,
                serde_json::to_vec(
                    &serde_json::json!({"paid_call":false,"model":next.agent_model.model}),
                )
                .unwrap(),
            )
            .unwrap();
            let mut next_wrappers = Vec::new();
            thala_daemon::launch::launch_ready_jobs(
                &config,
                &connection,
                "wp8-runtime",
                Some(JobIsolation::UidSeparated),
                &BTreeMap::from([(HarnessKind::Codex, next_discovery)]),
                &mut doctor,
                &mut next_wrappers,
                &common::launch::TestProcessTree::new(),
            )
            .unwrap();
            assert_eq!(next_wrappers.len(), 1, "{doctor:?}");
            let leases = thala_store::facts::load_uid_leases(&connection, false).unwrap();
            assert!(
                leases.iter().any(|lease| lease.job == next.r#ref
                    && lease.pool == UidPoolKind::Builder
                    && lease.uid == 24100),
                "leases={:?}; next_wrappers.len()={}; next job stage/persona={:?}",
                leases
                    .iter()
                    .map(|lease| (
                        &lease.job.job,
                        lease.job.attempt,
                        lease.pool,
                        lease.uid,
                        lease.released_seq
                    ))
                    .collect::<Vec<_>>(),
                next_wrappers.len(),
                next_facts
                    .jobs
                    .iter()
                    .find(|next_job| next_job.r#ref == next.r#ref)
                    .map(|next_job| (&next_job.stage, next_job.persona))
            );
            for child in next_wrappers {
                common::wait_for_child(child, Duration::from_secs(20)).unwrap();
            }
            return (runtime, config, connection, head);
        }
        for child in wrappers {
            common::wait_for_child(child, Duration::from_secs(30)).unwrap();
        }
        let directory = Path::new(&config.paths.runtime_root)
            .join(format!("job-{}@{}", job.r#ref.job, job.r#ref.attempt));
        let terminal: TerminalRecord =
            thala_daemon::envelope_io::read_json(directory.join("terminal.json")).unwrap();
        let launch: thala_domain::job::LaunchRecord =
            thala_daemon::envelope_io::read_json(directory.join("launch.json")).unwrap();
        assert_eq!(
            terminal.exit_code,
            Some(0),
            "case={case}; {}",
            common::wp7::runtime_directory_diagnostic(&directory)
        );
        let status = fs::read_to_string(Path::new(&launch.job_home).join("status.txt")).unwrap();
        if case == "repack-before-commit" {
            let evidence =
                fs::read_to_string(Path::new(&launch.job_home).join("pack-evidence")).unwrap();
            let counts: Vec<usize> = evidence
                .split_whitespace()
                .map(|value| value.parse().unwrap())
                .collect();
            assert_eq!(counts.len(), 2);
            assert!(counts[0] >= 1, "{evidence}");
            assert_eq!(counts[1], 256, "{evidence}");
            let attempt = Path::new(&config.paths.attempt_objects_root)
                .join(format!("{}@{}", job.r#ref.job, job.r#ref.attempt));
            let metadata = fs::metadata(&attempt).unwrap();
            assert_eq!(metadata.uid(), common::TEST_CORE_UID);
            assert_eq!(metadata.gid(), common::TEST_CORE_GID);
            assert_eq!(metadata.mode() & 0o7777, 0o751);
            assert!(run_as(24300, || Ok(
                fs::read_dir(attempt.join("00")).is_err()
            )));
        }
        let (uid, gid) = launch.uid_gid.unwrap();
        assert_eq!(uid, gid);
        assert_eq!(
            status
                .lines()
                .find(|line| line.starts_with("Groups:"))
                .unwrap()
                .split_whitespace()
                .count(),
            1
        );
        assert!(status
            .lines()
            .find(|line| line.starts_with("Uid:"))
            .unwrap()
            .split_whitespace()
            .skip(1)
            .all(|value| value == uid.to_string()));
        if local {
            let leases = thala_store::facts::load_uid_leases(&connection, false).unwrap();
            let lease = leases.iter().find(|lease| lease.job == job.r#ref).unwrap();
            assert_eq!(uid, lease.uid);
            assert_eq!(nodes(&shared_objects), before_objects);
        }
        let check = terminal.workspace_check.unwrap();
        assert!(
            check.head_descends_from_launch,
            "{}",
            common::wp7::runtime_directory_diagnostic(&directory)
        );
        let commit = check.head_commit.unwrap();
        if local {
            let id = commit.as_ref();
            let attempt = Path::new(&config.paths.attempt_objects_root)
                .join(format!("{}@{}", job.r#ref.job, job.r#ref.attempt));
            assert!(attempt.join(&id[..2]).join(&id[2..]).is_file());
        }
        assert!(
            !git.commit_object_exists(&commit).unwrap(),
            "new commit must remain private before harvest"
        );
        thala_store::write::record_process_tree_exit(
            &connection,
            &job.r#ref,
            "wp8-runtime",
            "tree_exited",
        )
        .unwrap();
        thala_daemon::uid_lease::tick(&connection, &config).unwrap();
        assert!(thala_daemon::uid_lease::processes_cleared(&connection, &job.r#ref).unwrap());
        let config_path = runtime.root.path().join("wp8-core.json");
        fs::write(&config_path, serde_json::to_vec(&config).unwrap()).unwrap();
        let mut command = Command::new(env!("CARGO_BIN_EXE_thala-core"));
        command
            .env_clear()
            .envs(&config.inherited_env)
            .args([
                "--config",
                config_path.to_str().unwrap(),
                "--runtime-instance",
                "wp8-runtime",
                "--isolation",
                "uid_separated",
            ])
            .stdout(Stdio::null())
            .stderr(Stdio::inherit());
        thala_daemon::platform::unix::apply_container_job_credentials(
            &mut command,
            common::TEST_CORE_UID,
            common::TEST_CORE_GID,
        );
        let mut core = command.spawn().unwrap();
        // The tick above cleared the UID before Core existed, so it could not answer the
        // harvest-digest request stored_verdicts writes after startup.
        let collected = pump_root_daemon_until_collected(
            &connection,
            &config,
            &job.r#ref,
            Instant::now() + Duration::from_secs(20),
            || core.try_wait().unwrap().is_none(),
        );
        let _ = core.kill();
        let _ = core.wait();
        assert!(
            collected,
            "Core did not collect the builder; {}",
            common::wp7::runtime_directory_diagnostic(&directory)
        );
        let candidates: i64 = connection
            .query_row(
                "SELECT count(*) FROM candidates WHERE claim_id=?1",
                [job.claim.as_ref()],
                |row| row.get(0),
            )
            .unwrap();
        let accepted = !matches!(case, "corrupt" | "dangling");
        let result: (String, Option<String>, String) = connection.query_row(
            "SELECT outcome,failure_class,acceptance FROM job_results WHERE job_id=?1 AND attempt=?2",
            rusqlite::params![job.r#ref.job.as_ref(), job.r#ref.attempt],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        ).unwrap();
        assert_eq!(
            candidates > 0,
            accepted,
            "case={case}, result={result:?}; doctor={}; {}",
            fs::read_to_string(Path::new(&config.paths.state_dir).join("daemon-doctor.json"))
                .unwrap_or_default(),
            common::wp7::runtime_directory_diagnostic(&directory)
        );
        assert_eq!(git.commit_object_exists(&commit).unwrap(), accepted);
        if !accepted {
            let failure: String = connection
                .query_row(
                    "SELECT failure_class FROM job_results WHERE job_id=?1 AND attempt=?2",
                    rusqlite::params![job.r#ref.job.as_ref(), job.r#ref.attempt],
                    |row| row.get(0),
                )
                .unwrap();
            assert_eq!(failure, "branch_mutation");
            let doctor =
                fs::read_to_string(Path::new(&config.paths.state_dir).join("daemon-doctor.json"))
                    .unwrap();
            assert!(doctor.contains("object_import_rejected"));
        }
        assert_eq!(
            git.read_blob_at(launch.launch_commit.as_ref().unwrap(), "README.md")
                .unwrap()
                .unwrap(),
            b"temporary repository fixture\n"
        );
        let loaded = thala_store::facts::load_claim_facts(&connection, &job.claim).unwrap();
        assert!(matches!(
            &loaded.snapshots[&SnapshotKind::GitTargetTip].body,
            SnapshotBody::GitTargetTip(_)
        ));
        thala_daemon::uid_lease::tick(&connection, &config).unwrap();
        if local {
            assert!(!Path::new(&launch.job_home).exists());
            assert!(!Path::new(&config.paths.job_tmp_root)
                .join(format!("{}@{}", job.r#ref.job, job.r#ref.attempt))
                .exists());
            assert!(thala_store::facts::load_uid_leases(&connection, false)
                .unwrap()
                .iter()
                .all(|lease| lease.job != job.r#ref));
            let mut next_facts = builder_claim_facts("wp8-next-local", &head);
            let next = common::wp7::install_ready_builder_claim(
                &connection,
                &mut next_facts,
                "wp8-next-local-job",
                "wp8-next-local-reservation",
                "wp8-next-local-budget",
                head.clone(),
                discovery.clone(),
                4,
                None,
            )
            .unwrap();
            let mut next_wrappers = Vec::new();
            thala_daemon::launch::launch_ready_jobs(
                &config,
                &connection,
                "wp8-runtime",
                Some(JobIsolation::UidSeparated),
                &BTreeMap::from([(HarnessKind::Codex, discovery)]),
                &mut doctor,
                &mut next_wrappers,
                &common::launch::TestProcessTree::new(),
            )
            .unwrap();
            assert_eq!(next_wrappers.len(), 1, "{doctor:?}");
            let leases = thala_store::facts::load_uid_leases(&connection, false).unwrap();
            assert!(leases.iter().any(|lease| lease.job == next.r#ref
                && lease.pool == UidPoolKind::Builder
                && lease.uid == uid));
            for child in next_wrappers {
                common::wait_for_child(child, Duration::from_secs(30)).unwrap();
            }
        }
        assert!(
            !Path::new(&config.paths.attempt_objects_root)
                .join(format!("{}@{}", job.r#ref.job, job.r#ref.attempt))
                .exists(),
            "attempt object directory survived collection"
        );
        let counts = git
            .run_with_timeout(["count-objects", "-v"], Duration::from_secs(5))
            .unwrap();
        assert!(counts.status.success());
        assert!(String::from_utf8_lossy(&counts.stdout)
            .lines()
            .any(|line| line == "garbage: 0"));
        for entry in fs::read_dir(runtime.repo_dir.join(".git/objects/pack")).unwrap() {
            assert!(!entry
                .unwrap()
                .file_name()
                .to_string_lossy()
                .starts_with("tmp_pack_"));
        }
        (runtime, config, connection, commit)
    }

    fn repack_attempt_command() -> &'static str {
        // repack enumerates every registered worktree's index. Other attempts and the
        // main index are private; use private metadata with the same attempt object
        // context and detached HEAD. The pack still goes through wrapper and Core import.
        r#"; head=$(git rev-parse HEAD) && git init --bare -q "$HOME/repack.git" && printf '%s\n' "$head" > "$HOME/repack.git/HEAD" && GIT_DIR="$HOME/repack.git" git repack -a -d -l && ls "$GIT_OBJECT_DIRECTORY"/pack/pack-*.pack > /dev/null"#
    }

    #[test]
    fn s11_6_attempt_repack_does_not_require_other_worktree_indexes() {
        let runtime = common::TestRuntime::new().unwrap();
        let worktree = runtime.root.path().join("private-worktree");
        let home = runtime.root.path().join("repack-home");
        let attempt = runtime.root.path().join("repack-objects");
        fs::create_dir(&home).unwrap();
        fs::create_dir(&attempt).unwrap();
        let mut command = Command::new("/usr/bin/git");
        let added = command
            .env_clear()
            .env("HOME", &home)
            .env("PATH", "/usr/bin:/bin")
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .args([
                "-C",
                runtime.repo_dir.to_str().unwrap(),
                "worktree",
                "add",
                "--detach",
                worktree.to_str().unwrap(),
            ])
            .output()
            .unwrap();
        assert!(
            added.status.success(),
            "{}",
            String::from_utf8_lossy(&added.stderr)
        );
        fs::write(worktree.join("new.txt"), b"attempt data").unwrap();
        let git = |args: &[&str]| {
            Command::new("/usr/bin/git")
                .env_clear()
                .env("HOME", &home)
                .env("PATH", "/usr/bin:/bin")
                .env("GIT_CONFIG_NOSYSTEM", "1")
                .env("GIT_CONFIG_GLOBAL", "/dev/null")
                .env("GIT_OBJECT_DIRECTORY", &attempt)
                .env(
                    "GIT_ALTERNATE_OBJECT_DIRECTORIES",
                    runtime.repo_dir.join(".git/objects"),
                )
                .args(["-C", worktree.to_str().unwrap()])
                .args(args)
                .output()
                .unwrap()
        };
        assert!(git(&["add", "new.txt"]).status.success());
        assert!(git(&[
            "-c",
            "user.name=Test",
            "-c",
            "user.email=test@example.invalid",
            "commit",
            "-qm",
            "new"
        ])
        .status
        .success());
        let index = runtime.repo_dir.join(".git/index");
        let before = fs::metadata(&index).unwrap().permissions();
        mode(&index, 0);
        let action = format!("alias.wp8=!true{}", repack_attempt_command());
        let repacked = git(&["-c", &action, "wp8"]);
        fs::set_permissions(index, before).unwrap();
        assert!(
            repacked.status.success(),
            "{}",
            String::from_utf8_lossy(&repacked.stderr)
        );
        assert!(fs::read_dir(attempt.join("pack"))
            .unwrap()
            .any(|entry| entry
                .unwrap()
                .path()
                .extension()
                .is_some_and(|extension| extension == "pack")));
    }

    #[test]
    fn s11_6_image_default_config_leases_each_persona_and_candidate_test() {
        use thala_domain::authorization::AgentModel;
        use thala_domain::persona::Persona;

        let runtime = common::TestRuntime::new().unwrap();
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
        let output = runtime.root.path().join("image-default.json");
        let generated = Command::new("python3")
            .arg(root.join("docker/generate-default-config.py"))
            .arg(root.join("crates/thala-daemon/harness"))
            .arg(&output)
            .output()
            .unwrap();
        assert!(generated.status.success(), "{generated:?}");
        let config: DaemonConfig = serde_json::from_slice(&fs::read(output).unwrap()).unwrap();
        for (persona, local_gate, expected_uid) in [
            (Persona::Planner, false, 24000),
            (Persona::Builder, false, 24100),
            (Persona::Reviewer, false, 24200),
            (Persona::Reviewer, true, 24300),
        ] {
            let mut facts = thala_testkit::builders::ClaimFactsBuilder::new("image-pool").build();
            let model = facts.authorization.allowed_agent_models[0].model.clone();
            let discovery = DiscoveryRecord {
                harness: HarnessKind::Codex,
                unavailable_reason: None,
                cli_present: true,
                version: Some("fake".into()),
                available_models: vec![model],
                login: LoginState::LoggedIn,
                quota_readable: false,
                skill_support: SkillSupport::MaterializedDirectory,
                signals: Default::default(),
                observed_unix: 1,
                login_failure_valid_until_unix: None,
            };
            let scratch = thala_store::connection::open_in_memory().unwrap();
            let head = thala_git::cli::GitCli::open(&runtime.repo_dir)
                .unwrap()
                .head_commit(&runtime.repo_dir)
                .unwrap()
                .unwrap();
            let mut job = common::launch::install_ready_builder_fixture(
                &scratch, &mut facts, head, discovery, None,
            )
            .unwrap();
            job.persona = persona;
            if local_gate {
                job.agent_model = AgentModel::local_gate();
            }
            *facts
                .jobs
                .iter_mut()
                .find(|stored| stored.r#ref == job.r#ref)
                .unwrap() = job.clone();
            let connection = thala_store::connection::open_in_memory().unwrap();
            thala_testkit::builders::write_claim_facts_fixture(&connection, &facts).unwrap();
            let pool = thala_domain::job::uid_pool_for(persona, local_gate);
            assert!(thala_store::write::begin_launch_with_uid_pool(
                &connection,
                &job.r#ref,
                JobIsolation::UidSeparated,
                config
                    .uid_pools
                    .get(&pool)
                    .map(Vec::as_slice)
                    .unwrap_or(&[]),
            )
            .unwrap_or_else(|error| panic!("image default cannot launch {pool:?}: {error}")));
            let leases = thala_store::facts::load_uid_leases(&connection, false).unwrap();
            assert_eq!(leases.len(), 1);
            assert_eq!(
                (leases[0].pool, leases[0].uid, leases[0].gid),
                (pool, expected_uid, expected_uid)
            );
        }
    }

    #[test]
    fn s11_12_wp8_container_driver_keeps_discovery_and_job_controls_separate() {
        let script =
            Path::new(env!("CARGO_MANIFEST_DIR")).join("../../docker/tests/wp4a2-regressions.py");
        let output = Command::new("python3")
            .env_clear()
            .env("PATH", "/usr/bin:/bin")
            .args([
                script.to_str().unwrap(),
                "DriverTests.test_wp8_job_scenario_never_reaches_free_discovery_commands",
                "DriverTests.test_wp8_start_runtime_selects_the_job_shim_in_daemon_environment",
                "DriverTests.test_f_vol3_build_entry_injects_tree_only_for_clean_worktree",
                "DriverTests.test_f_img10_keeps_all_configured_uid_pools",
                "DriverTests.test_f_img10_observes_ready_derivation_before_dispatch_creates_a_job",
                "DriverTests.test_f_img10_checks_the_launched_jobs_pool_instead_of_builder_only",
                "DriverTests.test_f_init2_daemon_pid_excludes_wrappers_and_orphaned_measurements",
                "DriverTests.test_f_init2_wait_health_requires_reset_counters_and_dumps_timeout_evidence",
            ])
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
    }

    #[test]
    fn s11_6_container_smoke_shims_preserve_launch_argv() {
        let script =
            Path::new(env!("CARGO_MANIFEST_DIR")).join("../../docker/tests/wp4a2-regressions.py");
        let output = Command::new("python3")
            .env_clear()
            .env("PATH", "/usr/bin:/bin")
            .env("PYTHONDONTWRITEBYTECODE", "1")
            .env("WP8_FAKE_HARNESS", env!("CARGO_BIN_EXE_thala-fake-harness"))
            .args([
                script.to_str().unwrap(),
                "DriverTests.test_c9_image_config_supplies_worktree_exec_python",
                "DriverTests.test_wp4b_smoke_shims_deliver_scenario_and_preserve_argv",
            ])
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
    }

    #[test]
    #[ignore = "requires root and CI UID pools; full production wrapper and Core"]
    fn s11_6_uid_separated_planner_plan_and_usage_are_core_readable() {
        use thala_domain::ids::StageId;

        let (runtime, mut config, connection) = setup();
        let git = thala_git::cli::GitCli::open(&runtime.repo_dir).unwrap();
        let head = git.head_commit(&runtime.repo_dir).unwrap().unwrap();
        let mut facts = builder_claim_facts("wp8-planner-logs", &head);
        let plan = facts.plan.take().unwrap();
        let model = facts
            .authorization
            .allowed_agent_models
            .iter()
            .find(|model| model.harness == "codex")
            .unwrap()
            .clone();
        let scenario = runtime.write_scenario(&serde_json::json!({
            "paid_call": false, "payload": plan, "skill_usage_reported": true,
            "codex_thread_id": "wp8-planner-logs", "codex_rollout_models": [model.model],
            "stdout": "{\"type\":\"turn.completed\",\"usage\":{\"input_tokens\":1200,\"output_tokens\":800}}\n",
            "stderr": "planner fixture diagnostic\n"
        })).unwrap();
        let binary = runtime.fake_harness_dir.join("wp8-fake-harness");
        fs::copy(env!("CARGO_BIN_EXE_thala-fake-harness"), &binary).unwrap();
        mode(&binary, 0o755);
        let shim = runtime.fake_harness_dir.join("wp8-planner");
        fs::write(&shim, format!("#!/bin/sh\numask 077\nexport THALA_FAKE_AS=codex\nexport THALA_FAKE_SCENARIO='{}'\nexec '{}' \"$@\"\n", scenario.display(), binary.display())).unwrap();
        mode(&shim, 0o755);
        mode(&scenario, 0o644);
        config
            .harness_executables
            .insert(HarnessKind::Codex, shim.display().to_string());
        let discovery = DiscoveryRecord {
            harness: HarnessKind::Codex,
            unavailable_reason: None,
            cli_present: true,
            version: Some("fake".into()),
            available_models: vec![model.model.clone()],
            login: LoginState::LoggedIn,
            quota_readable: false,
            skill_support: SkillSupport::MaterializedDirectory,
            signals: Default::default(),
            observed_unix: SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_secs(),
            login_failure_valid_until_unix: None,
        };
        let stage =
            thala_domain::next_step::stage_for_ready_job(&facts, &StageId::from(StageId::PLANNING))
                .unwrap();
        let job = common::launch::install_ready_planner_fixture(
            &connection,
            &mut facts,
            stage,
            discovery.clone(),
        )
        .unwrap();
        let mut wrappers = Vec::new();
        let mut doctor = Vec::new();
        thala_daemon::launch::launch_ready_jobs(
            &config,
            &connection,
            "wp8-runtime",
            Some(JobIsolation::UidSeparated),
            &BTreeMap::from([(HarnessKind::Codex, discovery)]),
            &mut doctor,
            &mut wrappers,
            &common::launch::TestProcessTree::new(),
        )
        .unwrap();
        assert_eq!(wrappers.len(), 1, "{doctor:?}");
        for child in wrappers {
            assert!(common::wait_for_child(child, Duration::from_secs(30))
                .unwrap()
                .success());
        }
        let directory = Path::new(&config.paths.runtime_root)
            .join(format!("job-{}@{}", job.r#ref.job, job.r#ref.attempt));
        let launch: thala_domain::job::LaunchRecord =
            thala_daemon::envelope_io::read_json(directory.join("launch.json")).unwrap();
        for name in ["stdout.log", "stderr.log"] {
            let path = directory.join(name);
            let metadata = fs::metadata(&path).unwrap();
            assert_eq!(metadata.uid(), 0);
            assert_eq!(metadata.gid(), common::TEST_CORE_GID);
            assert_eq!(metadata.mode() & 0o777, 0o640);
            common::assert_access_as_uid(&path, "-r", common::TEST_CORE_UID, common::TEST_CORE_GID);
            assert!(!common::access_as_uid(
                &path,
                "-r",
                launch.uid_gid.unwrap().0,
                launch.uid_gid.unwrap().1
            ));
        }
        thala_store::write::record_process_tree_exit(
            &connection,
            &job.r#ref,
            "wp8-runtime",
            "tree_exited",
        )
        .unwrap();
        thala_daemon::uid_lease::tick(&connection, &config).unwrap();
        assert!(thala_daemon::uid_lease::processes_cleared(&connection, &job.r#ref).unwrap());
        let config_path = runtime.root.path().join("wp8-planner-core.json");
        fs::write(&config_path, serde_json::to_vec(&config).unwrap()).unwrap();
        mode(&config_path, 0o644);
        let diagnostic = runtime.root.path().join("wp8-planner-core.stderr");
        let mut command = Command::new(env!("CARGO_BIN_EXE_thala-core"));
        command
            .env_clear()
            .envs(&config.inherited_env)
            .args([
                "--config",
                config_path.to_str().unwrap(),
                "--runtime-instance",
                "wp8-runtime",
                "--isolation",
                "uid_separated",
            ])
            .stdout(Stdio::null())
            .stderr(fs::File::create(&diagnostic).unwrap());
        thala_daemon::platform::unix::apply_container_job_credentials(
            &mut command,
            common::TEST_CORE_UID,
            common::TEST_CORE_GID,
        );
        let _core = common::daemon::DaemonProcess::new(
            command.spawn().unwrap(),
            Path::new(&config.paths.state_dir),
        );
        let deadline = Instant::now() + Duration::from_secs(20);
        loop {
            let adopted: bool = connection.query_row("SELECT EXISTS(SELECT 1 FROM plans WHERE plan_id=?1 AND revision=?2 AND adopted_decision_id IS NOT NULL)",
                rusqlite::params![plan.id.as_ref(), plan.revision], |row| row.get(0)).unwrap();
            if adopted {
                break;
            }
            assert!(
                Instant::now() < deadline,
                "planner plan not adopted: {}; {}",
                fs::read_to_string(&diagnostic).unwrap(),
                common::wp7::runtime_directory_diagnostic(&directory)
            );
            std::thread::sleep(Duration::from_millis(20));
        }
        let usage = thala_store::facts::load_job_usage(&connection, &job.r#ref)
            .unwrap()
            .expect("Core harvest reads usage from wrapper stdout");
        assert_eq!(
            (usage.input_tokens, usage.output_tokens),
            (1200, 800),
            "{}; Core log: {:?}",
            common::wp7::runtime_directory_diagnostic(&directory),
            fs::read_to_string(Path::new(&config.paths.state_dir).join("core.log"))
        );
        assert!(!fs::read_to_string(diagnostic)
            .unwrap()
            .contains("Permission denied"));
        assert!(
            !Path::new(&config.paths.state_dir).join("core.log").exists(),
            "readable stdout must not emit a usage failure diagnostic"
        );
    }

    #[test]
    #[ignore = "requires root and CI UID pools; full production wrapper and Core"]
    fn s11_6_builder_commit_accepted_through_wrapper_and_harvest_in_container_mode() {
        for case in ["valid", "corrupt", "preplant"] {
            let _ = builder_roundtrip(case);
        }
    }

    #[test]
    #[ignore = "requires root and CI UID pools; full production wrapper and Core"]
    fn s11_6_harvest_import_rejects_corrupted_or_preplanted_object() {
        for case in ["corrupt", "dangling", "preplant", "repack"] {
            let _ = builder_roundtrip(case);
        }
    }

    #[test]
    #[ignore = "requires root and CI UID pools"]
    fn repack_before_commit_is_collected_and_core_reads_tree() {
        let (runtime, config, _connection, commit) = builder_roundtrip("repack-before-commit");
        let home = runtime.root.path().join("core-reader-home");
        fs::create_dir(&home).unwrap();
        fs::write(
            home.join(".gitconfig"),
            format!("[safe]\n directory = {}\n", config.repo_dir),
        )
        .unwrap();
        mode(&home, 0o755);
        assert!(run_as(common::TEST_CORE_UID, || {
            Ok(Command::new("git")
                .env_clear()
                .env("HOME", &home)
                .env("GIT_CONFIG_NOSYSTEM", "1")
                .args([
                    "-C",
                    &config.repo_dir,
                    "rev-parse",
                    &format!("{}^{{tree}}", commit.as_ref()),
                ])
                .status()?
                .success())
        }));
    }

    #[test]
    #[ignore = "requires root and CI UID pools"]
    fn s11_6_job_cannot_write_shared_objects_and_commits_land_in_attempt_dir() {
        let (runtime, config, _connection, commit) = builder_roundtrip("valid");
        let pack = fs::read_dir(runtime.repo_dir.join(".git/objects/pack"))
            .unwrap()
            .map(|entry| entry.unwrap().path())
            .find(|path| path.extension().is_some_and(|ext| ext == "pack"))
            .unwrap();
        assert_eq!(fs::metadata(&pack).unwrap().uid(), common::TEST_CORE_UID);
        assert_eq!(fs::metadata(&pack).unwrap().mode() & 0o777, 0o444);
        let home = runtime.root.path().join("object-reader-home");
        fs::create_dir(&home).unwrap();
        fs::write(
            home.join(".gitconfig"),
            format!("[safe]\n directory = {}\n", config.repo_dir),
        )
        .unwrap();
        mode(&home, 0o755);
        for uid in [24101, 24300] {
            assert!(run_as(uid, || {
                let denied = fs::OpenOptions::new()
                    .write(true)
                    .open(&pack)
                    .unwrap_err()
                    .kind()
                    == std::io::ErrorKind::PermissionDenied
                    && fs::remove_file(&pack).unwrap_err().kind()
                        == std::io::ErrorKind::PermissionDenied
                    && fs::rename(&pack, pack.with_extension("stolen"))
                        .unwrap_err()
                        .kind()
                        == std::io::ErrorKind::PermissionDenied;
                let read = Command::new("/usr/bin/git")
                    .env_clear()
                    .env("HOME", &home)
                    .env("GIT_CONFIG_NOSYSTEM", "1")
                    .args(["-C", &config.repo_dir, "cat-file", "-p", commit.as_ref()])
                    .output()?;
                Ok(denied && read.status.success())
            }));
        }
        fs::remove_file(home.join(".gitconfig")).unwrap();
        assert!(run_as(24300, || {
            let denied = Command::new("/usr/bin/git")
                .env_clear()
                .env("HOME", &home)
                .env("GIT_CONFIG_NOSYSTEM", "1")
                .args(["-C", &config.repo_dir, "cat-file", "-p", commit.as_ref()])
                .output()?;
            Ok(!denied.status.success()
                && String::from_utf8_lossy(&denied.stderr).contains("dubious ownership"))
        }));
    }

    #[test]
    #[ignore = "requires root and CI UID pools"]
    fn s11_6_reused_uid_cannot_alter_prior_attempt_objects() {
        let (runtime, config, connection, commit) = builder_roundtrip("valid");
        assert!(thala_store::facts::load_uid_leases(&connection, false)
            .unwrap()
            .is_empty());
        let job = seed(&connection, 2, 24100, "builder");
        thala_daemon::uid_lease::lease_apply(&connection, &config, &job).unwrap();
        let prior = Path::new(&config.paths.attempt_objects_root).join("job-launch-e2e@1");
        let prior_home = Path::new(&config.paths.job_home_root).join("job-launch-e2e@1");
        assert!(!prior.exists());
        assert!(!prior_home.exists());
        let git = thala_git::cli::GitCli::open(&runtime.repo_dir).unwrap();
        let before = git
            .run_with_timeout(["cat-file", "-p", commit.as_ref()], Duration::from_secs(5))
            .unwrap()
            .stdout;
        let shared = runtime.repo_dir.join(".git/objects/pack");
        assert!(run_as(24100, || Ok(fs::write(
            shared.join("injected"),
            b"x"
        )
        .unwrap_err()
        .kind()
            == std::io::ErrorKind::PermissionDenied)));
        assert_eq!(
            git.run_with_timeout(["cat-file", "-p", commit.as_ref()], Duration::from_secs(5))
                .unwrap()
                .stdout,
            before
        );
    }
}

#[cfg(unix)]
mod m4_wp8_credentials {
    use super::common;
    use std::collections::BTreeMap;
    use std::fs;
    use std::os::unix::fs::{MetadataExt, PermissionsExt};
    use std::path::Path;
    use std::time::Duration;
    use thala_domain::agent::{ApiEndpointKind, ApiProfileRecord, HarnessKind};
    use thala_domain::budget::{BudgetUnitKind, Units};
    use thala_domain::job::{JobRef, LaunchKind, TerminalRecord};

    fn scan(path: &Path, secrets: &[&[u8]]) {
        if !path.exists() {
            return;
        }
        if path.is_dir() {
            for entry in fs::read_dir(path).unwrap() {
                scan(&entry.unwrap().path(), secrets);
            }
        } else if path.is_file() {
            let bytes = fs::read(path).unwrap();
            for secret in secrets {
                assert!(
                    !bytes.windows(secret.len()).any(|value| value == *secret),
                    "secret in {}",
                    path.display()
                );
            }
        }
    }

    fn credential_job(harness: HarnessKind, tag: &str, relative: &str) {
        let runtime = common::TestRuntime::new().unwrap();
        let mut config = common::daemon_config(&runtime).unwrap();
        config.deployment = thala_daemon::config::DeploymentKind::Container;
        config.core_uid = None;
        config.paths.credential_cache_dir = runtime.root.path().join("cache").display().to_string();
        let connection = common::launch::open_test_store(&runtime).unwrap();
        let job = JobRef {
            job: "wp8-credential".into(),
            attempt: 1,
        };
        connection.execute_batch(&format!("INSERT INTO specs(spec_id,version,content_json,content_digest,created_seq)
            VALUES('s',1,'{{}}','s',1);
            INSERT INTO workflows(workflow_identity,kind,version,definition_json) VALUES('w','classify_children',1,'{{}}');
            INSERT INTO claims(claim_id,root_claim_id,repo,target_branch,spec_id,spec_version,workflow_identity,authorization_version,created_seq)
                VALUES('c','c','org/repo','main','s',1,'w',1,2);
            INSERT INTO jobs(job_id,attempt,claim_id,stage_id,persona,agent_harness,agent_model,shell,stage_contract_digest,
                input_manifest_digest,input_manifest_json,skill_list_digest,reservation_id,generation,state,is_current,terminal_collected,created_seq)
                VALUES('wp8-credential',1,'c','stage','builder','{tag}','fixture-model','bash','d','d','{{}}','d','r',0,'launched',1,0,3);" )).unwrap();
        let uid = fs::metadata("/proc/self").unwrap().uid();
        connection
            .execute(
                "INSERT INTO uid_leases(lease_id,pool,uid,gid,job_id,attempt,leased_seq)
            VALUES('l','builder',?1,?1,'wp8-credential',1,4)",
                [uid],
            )
            .unwrap();
        let secret = format!("wp8-{tag}-credential-bytes-never-in-envelope-or-state");
        let cache = Path::new(&config.paths.credential_cache_dir).join(relative);
        fs::create_dir_all(cache.parent().unwrap()).unwrap();
        fs::write(&cache, secret.as_bytes()).unwrap();
        let table = config
            .harness_tables
            .iter_mut()
            .find(|table| table.harness == harness)
            .unwrap();
        table.credential_files = vec![relative.into()];
        let table = table.clone();
        if harness == HarnessKind::Pi {
            config.api_profiles.push(ApiProfileRecord {
                profile: "pi-anthropic".into(),
                endpoint: ApiEndpointKind::Anthropic,
                base_url: "https://api.anthropic.com".into(),
                models: vec!["fixture-model".into()],
                key_file: relative.into(),
                unit_kind: BudgetUnitKind::JobUnits,
                reserve_units_per_job: Units(1),
                budget_version: 1,
                provider_env: BTreeMap::new(),
            });
        }
        thala_daemon::cred_grant::materialize(&connection, &config, &job).unwrap();
        let home = Path::new(&config.paths.job_home_root).join("wp8-credential@1");
        assert_eq!(fs::read(home.join(relative)).unwrap(), secret.as_bytes());
        let scenario = runtime.write_scenario(&serde_json::json!({"paid_call":false,"model":"fixture-model","payload":{},"codex_thread_id":"wp8-credential-thread","claude_assistant_identity":true})).unwrap();
        let shim = runtime
            .fake_harness_dir
            .join(format!("wp8-{tag}-grant-probe"));
        let binary = &runtime.harness_executables[&harness];
        // This is the actual job executable: it reads the granted file, captures its argv/env,
        // then runs the fake harness through the production adapter and wrapper protocol.
        fs::write(&shim, format!("#!/usr/bin/python3\nimport os,sys,json,pathlib\nh=pathlib.Path(os.environ['HOME'])\nassert (h / {relative:?}).read_bytes()\n(h/'key-read').write_text('ok')\n(h/'actual-argv.json').write_text(json.dumps(sys.argv))\n(h/'actual-env.json').write_text(json.dumps(dict(os.environ)))\nos.environ['THALA_FAKE_AS']={tag:?}\nos.environ['THALA_FAKE_SCENARIO']={scenario:?}\nos.execv({binary:?},[{binary:?}]+sys.argv[1:])\n", scenario=scenario.display().to_string())).unwrap();
        fs::set_permissions(&shim, fs::Permissions::from_mode(0o755)).unwrap();
        config
            .harness_executables
            .insert(harness, shim.display().to_string());
        // Host fixture executes the real wrapper without root. UID separation itself is covered
        // by m4_wp8's root/container fixtures; the grant and bytes protocol remains identical.
        config.deployment = thala_daemon::config::DeploymentKind::Local;
        config.same_uid_execution_enabled = true;
        let mut launch = common::launch_record(
            &runtime,
            LaunchKind::Harness,
            Vec::new(),
            BTreeMap::new(),
            None,
        );
        launch.job = job.clone();
        launch.job_home = home.display().to_string();
        launch.agent_model.harness = tag.into();
        launch.agent_model.model = "fixture-model".into();
        launch.env = BTreeMap::from([("PATH".into(), "/usr/bin:/bin".into())]);
        let runtime_dir = Path::new(&config.paths.runtime_root).join("wp8-grant");
        fs::create_dir_all(&runtime_dir).unwrap();
        let prompt = runtime_dir.join("prompt.md");
        fs::write(&prompt, "fixture prompt").unwrap();
        launch.argv = thala_daemon::launch::expand_provider_placeholder(
            &table.launch_argv,
            table.harness,
            &launch.agent_model.model,
            &config.api_profiles,
        )
        .unwrap();
        launch.argv = thala_daemon::launch::harness_launch_argv(
            &launch,
            &table,
            shim.to_str().unwrap(),
            prompt.to_str().unwrap(),
            false,
        )
        .unwrap();
        let launch_path = common::write_launch(&runtime_dir, &launch).unwrap();
        let config_path = runtime_dir.join("daemon-config.json");
        fs::write(&config_path, serde_json::to_vec(&config).unwrap()).unwrap();
        let mut command =
            common::wrapper_child_command(&launch_path, &launch, &config, &config_path).unwrap();
        command.stdout(std::process::Stdio::null());
        let child = command.spawn().unwrap();
        common::wait_for_child(child, Duration::from_secs(20)).unwrap();
        let terminal: TerminalRecord =
            thala_daemon::envelope_io::read_json(runtime_dir.join("terminal.json")).unwrap();
        assert_eq!(
            terminal.exit_code,
            Some(0),
            "{terminal:?}; {}",
            common::wp7::runtime_directory_diagnostic(&runtime_dir)
        );
        assert_eq!(
            terminal
                .observed_agent_model
                .as_ref()
                .unwrap_or_else(|| panic!(
                    "{tag}: missing model; {}",
                    common::wp7::runtime_directory_diagnostic(&runtime_dir)
                ))
                .harness,
            tag
        );
        assert_eq!(fs::read(home.join("key-read")).unwrap(), b"ok");
        // Include the actual process inputs, wrapper stdout/stderr, terminal, launch and config.
        scan(&runtime_dir, &[secret.as_bytes()]);
        scan(&home.join("actual-argv.json"), &[secret.as_bytes()]);
        scan(&home.join("actual-env.json"), &[secret.as_bytes()]);
        config.deployment = thala_daemon::config::DeploymentKind::Container;
        thala_daemon::cred_grant::revoke(&connection, &config, &job).unwrap();
        assert!(!home.join(relative).exists());
        connection
            .execute_batch("PRAGMA wal_checkpoint(TRUNCATE)")
            .unwrap();
        let snapshot = thala_store::facts::load_runtime_agent_observations(&connection).unwrap();
        let bytes = serde_json::to_vec(&snapshot).unwrap();
        assert!(!bytes
            .windows(secret.len())
            .any(|value| value == secret.as_bytes()));
        scan(Path::new(&config.paths.state_dir), &[secret.as_bytes()]);
        scan(&home, &[secret.as_bytes()]);
        assert_eq!(fs::read(cache).unwrap(), secret.as_bytes());
    }

    #[test]
    fn s17c_5_credential_bytes_absent_from_state_and_envelope() {
        for (kind, tag, relative) in [
            (HarnessKind::Codex, "codex", ".codex/auth.json"),
            (HarnessKind::Claude, "claude", ".claude/.credentials.json"),
            (HarnessKind::Pi, "pi", "pi/key"),
        ] {
            credential_job(kind, tag, relative);
        }
    }

    #[test]
    fn s17_1_pi_key_never_in_launch_json_or_sqlite() {
        credential_job(HarnessKind::Pi, "pi", "pi/key");
    }
}

/// 出貨映像把 `copilot-wrapper.sh` 裝成 copilot 執行檔。thala wrapper 比對 `argv[0]` 與
/// `harness_executables`（兩邊 canonicalize）。`register_wrapper_executable` 為真時，
/// 設定執行檔就是這支改寫過的 wrapper；否則維持 TestRuntime 的 fake binary，用來鎖住拒收。
#[cfg(target_os = "linux")]
struct CopilotUidPromptLaunch {
    config: thala_daemon::config::DaemonConfig,
    launch_path: PathBuf,
    job_home: PathBuf,
    runtime_dir: PathBuf,
}

#[cfg(target_os = "linux")]
fn prepare_copilot_uid_prompt_launch(
    runtime: &common::TestRuntime,
    separate_uid: bool,
    register_wrapper_executable: bool,
) -> CopilotUidPromptLaunch {
    use std::os::unix::fs::PermissionsExt;
    use thala_domain::agent::HarnessKind;
    use thala_domain::job::{JobIsolation, LaunchKind};

    const WRAPPER: &str = include_str!("../../../docker/harness/copilot-wrapper.sh");
    const COPILOT_BIN_LINE: &str = "copilot_bin=\"$harness_root/node_modules/.bin/copilot\"";
    const PROMPT: &str = "copilot prompt body\nsecond line\n";

    // 租約 UID 必須能走訪並執行這些檔案；runtime 根目錄的 root 模式權限不允許它進入，故另建 0755 目錄。
    let fixture_dir = runtime.root.path().join("copilot-uid-fixture");
    std::fs::create_dir_all(&fixture_dir).unwrap();
    std::fs::set_permissions(&fixture_dir, std::fs::Permissions::from_mode(0o755)).unwrap();

    // 記錄器只寫入 job HOME（由租約 UID 擁有），測試以 root 讀回。
    let recorder = fixture_dir.join("copilot-recorder");
    std::fs::write(
        &recorder,
        "#!/bin/sh\n[ \"$1\" = \"-p\" ] || exit 64\nprintf '%s' \"$2\" > \"$HOME/recorded-prompt\"\n",
    )
    .unwrap();
    std::fs::set_permissions(&recorder, std::fs::Permissions::from_mode(0o755)).unwrap();
    assert_eq!(
        WRAPPER.matches(COPILOT_BIN_LINE).count(),
        1,
        "copilot-wrapper.sh must contain exactly one copilot_bin assignment to substitute"
    );
    let wrapper_source = WRAPPER.replace(
        COPILOT_BIN_LINE,
        &format!("copilot_bin='{}'", recorder.display()),
    );
    let wrapper_path = fixture_dir.join("copilot-wrapper.sh");
    std::fs::write(&wrapper_path, wrapper_source).unwrap();
    std::fs::set_permissions(&wrapper_path, std::fs::Permissions::from_mode(0o755)).unwrap();

    // job HOME 與 copilot 憑證檔交給租約 UID（非真憑證，僅供 wrapper 的存在與非空檢查）。
    let job_home = PathBuf::from(&runtime.paths.job_home_root).join("copilot-uid@1");
    let copilot_home = job_home.join("copilot");
    std::fs::create_dir_all(&copilot_home).unwrap();
    let token = copilot_home.join("token");
    std::fs::write(&token, "fixture-copilot-token\n").unwrap();
    for (path, mode) in [
        (job_home.as_path(), 0o700),
        (copilot_home.as_path(), 0o700),
        (token.as_path(), 0o600),
    ] {
        if separate_uid {
            thala_daemon::platform::unix::set_owner(
                path,
                common::TEST_JOB_UID,
                common::TEST_JOB_GID,
            )
            .unwrap();
        }
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode)).unwrap();
    }

    let mut config = common::daemon_config(runtime).unwrap();
    let table = config
        .harness_tables
        .iter()
        .find(|table| table.harness == HarnessKind::Copilot)
        .unwrap()
        .clone();
    if register_wrapper_executable {
        config.harness_executables.insert(
            HarnessKind::Copilot,
            wrapper_path.to_str().unwrap().to_owned(),
        );
    }
    let runtime_dir = PathBuf::from(&runtime.paths.runtime_root).join("copilot-uid-wrapper");
    std::fs::create_dir_all(&runtime_dir).unwrap();
    let prompt = runtime_dir.join("prompt.md");
    std::fs::write(&prompt, PROMPT).unwrap();

    let uid_gid = separate_uid.then_some((common::TEST_JOB_UID, common::TEST_JOB_GID));
    let mut launch = common::launch_record(
        runtime,
        LaunchKind::Harness,
        Vec::new(),
        std::collections::BTreeMap::from([("PATH".into(), "/usr/bin:/bin".into())]),
        uid_gid,
    );
    if separate_uid {
        launch.isolation = JobIsolation::UidSeparated;
    }
    launch.job_home = job_home.display().to_string();
    launch.agent_model.harness = "copilot".into();
    launch.agent_model.model = "mai-code-1.1-flash".into();
    launch.timeout_secs = 60;
    // harness_launch_argv 展開的是 launch.argv 裡的命令模板，不是表本身。
    // 出貨路徑先放入 table.launch_argv（含 -p {prompt}），再前置設定執行檔。
    launch.argv = thala_daemon::launch::expand_provider_placeholder(
        &table.launch_argv,
        table.harness,
        &launch.agent_model.model,
        &config.api_profiles,
    )
    .unwrap();
    launch.argv = thala_daemon::launch::harness_launch_argv(
        &launch,
        &table,
        wrapper_path.to_str().unwrap(),
        prompt.to_str().unwrap(),
        false,
    )
    .unwrap();
    let launch_path = common::write_launch(&runtime_dir, &launch).unwrap();
    CopilotUidPromptLaunch {
        config,
        launch_path,
        job_home,
        runtime_dir,
    }
}

/// 審查 #1b：UidSeparated（root CI）的 copilot job 必須讀得到 prompt。
/// 真 thala wrapper 以租約 UID 執行真 `copilot-wrapper.sh`（只把 copilot 執行檔替換成記錄器），
/// prompt.md 由 thala 以 root 讀取後經 stdin 交付；記錄器收到的 `-p` 本文必須等於 prompt.md。
#[cfg(target_os = "linux")]
#[test]
#[ignore = "requires root and the CI persona users"]
fn s17c_copilot_wrapper_delivers_prompt_under_uid_separation() {
    const PROMPT: &str = "copilot prompt body\nsecond line\n";

    let runtime = common::TestRuntime::new_root_mode().unwrap();
    let prepared = prepare_copilot_uid_prompt_launch(&runtime, true, true);
    let terminal = common::run_wrapper(&prepared.launch_path, &prepared.config).unwrap();
    let diagnostic = common::wp7::runtime_directory_diagnostic(&prepared.runtime_dir);
    assert_ne!(
        terminal.exit_code,
        Some(78),
        "copilot job ended as config_invalid; {terminal:?}; {diagnostic}"
    );
    assert_eq!(terminal.exit_code, Some(0), "{terminal:?}; {diagnostic}");
    assert_eq!(
        std::fs::read_to_string(prepared.job_home.join("recorded-prompt")).unwrap(),
        PROMPT,
        "fake copilot must receive the prompt.md body as -p; {diagnostic}"
    );
}

/// 同一支 wrapper 在不需 root 的同 UID 路徑也必須交付 prompt。設定執行檔必須是 wrapper 本身。
#[cfg(target_os = "linux")]
#[test]
fn s17c_copilot_wrapper_registered_executable_delivers_prompt() {
    const PROMPT: &str = "copilot prompt body\nsecond line\n";

    let runtime = common::TestRuntime::new().unwrap();
    let prepared = prepare_copilot_uid_prompt_launch(&runtime, false, true);
    let terminal = common::run_wrapper(&prepared.launch_path, &prepared.config).unwrap();
    let diagnostic = common::wp7::runtime_directory_diagnostic(&prepared.runtime_dir);
    assert_ne!(
        terminal.exit_code,
        Some(78),
        "copilot job ended as config_invalid; {terminal:?}; {diagnostic}"
    );
    assert_eq!(terminal.exit_code, Some(0), "{terminal:?}; {diagnostic}");
    assert_eq!(
        std::fs::read_to_string(prepared.job_home.join("recorded-prompt")).unwrap(),
        PROMPT,
        "fake copilot must receive the prompt.md body as -p; {diagnostic}"
    );
}

/// argv[0] 是 copilot wrapper、設定執行檔仍是 fake binary 時，必須維持 config_invalid（101）。
#[cfg(target_os = "linux")]
#[test]
fn s17c_copilot_wrapper_unregistered_executable_is_config_invalid() {
    use thala_domain::agent::FailureMarker;

    let runtime = common::TestRuntime::new().unwrap();
    let prepared = prepare_copilot_uid_prompt_launch(&runtime, false, false);
    let terminal = common::run_wrapper(&prepared.launch_path, &prepared.config).unwrap();
    let diagnostic = common::wp7::runtime_directory_diagnostic(&prepared.runtime_dir);
    assert!(
        terminal
            .failure_markers
            .contains(&FailureMarker::ConfigInvalid),
        "{terminal:?}; {diagnostic}"
    );
    assert_eq!(terminal.exit_code, Some(101), "{terminal:?}; {diagnostic}");
    assert!(
        diagnostic.contains("does not match configured executable"),
        "{diagnostic}"
    );
    assert!(!prepared.job_home.join("recorded-prompt").exists());
}

#[cfg(unix)]
#[test]
#[ignore = "需要 root 與獨立測試 UID"]
fn job_task_limit_applies_to_leased_uid() {
    const TEST_UID: u32 = 49187;
    assert_eq!(thala_daemon::platform::unix::current_uid_gid().0, 0);
    let runtime = common::TestRuntime::new().unwrap();
    let mut launch = common::gate_launch(&runtime, "unused");
    launch.uid_gid = Some((TEST_UID, TEST_UID));
    let mut config = common::daemon_config(&runtime).unwrap();
    config.deployment = thala_daemon::config::DeploymentKind::Local;
    let script = r#"
import os, sys
children = []
failed = False
try:
    for _ in range(20):
        try:
            pid = os.fork()
        except BlockingIOError:
            failed = True
            break
        if pid == 0:
            import time
            time.sleep(10)
            os._exit(0)
        children.append(pid)
finally:
    for pid in children:
        os.kill(pid, 9)
    for pid in children:
        os.waitpid(pid, 0)
sys.exit(0 if failed == (sys.argv[1] == 'limited') else 1)
"#;
    for (limit, expected) in [(Some(16), "limited"), (None, "unlimited")] {
        config.job_task_limit = limit;
        let mut command = std::process::Command::new("/usr/bin/python3");
        command.args(["-c", script, expected]);
        thala_daemon::wrapper::test_configure_job_environment(&mut command, &launch, &config)
            .unwrap();
        assert!(command.status().unwrap().success(), "{expected}");
    }
}
