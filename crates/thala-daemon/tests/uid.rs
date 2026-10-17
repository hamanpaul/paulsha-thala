#![cfg(feature = "test-support")]

mod common;

#[cfg(unix)]
use std::path::Path;
use std::path::PathBuf;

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
        assert!(
            thala_daemon::platform::unix::is_root(),
            "run through CI root-mode step"
        );
        let runtime = common::TestRuntime::new_root_mode().unwrap();
        let mut config = common::daemon_config(&runtime).unwrap();
        config.deployment = DeploymentKind::Container;
        config.same_uid_execution_enabled = false;
        config.straggler_grace_secs = 0;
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
        object_layout(&runtime.repo_dir.join(".git/objects"));
        mode(&runtime.repo_dir.join(".git/HEAD"), 0o644);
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

    fn run_as(uid: u32, operation: impl FnOnce() -> std::io::Result<bool>) -> bool {
        thala_daemon::platform::unix::run_as_uid(uid, uid, operation).unwrap()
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
        let (_runtime, config, connection) = setup();
        let job = seed(&connection, 1, 24100, "builder");
        thala_daemon::uid_lease::lease_apply(&connection, &config, &job).unwrap();
        let unique = format!("wp8-{}", std::process::id());
        let leftovers = [
            Path::new("/tmp").join(&unique),
            Path::new("/dev/shm").join(&unique),
        ];
        for path in &leftovers {
            assert!(run_as(24100, || {
                fs::write(path, b"residual")?;
                Ok(true)
            }));
        }
        let socket_path = Path::new("/tmp").join(format!("{unique}.sock"));
        assert!(run_as(24100, || {
            let _socket = std::os::unix::net::UnixListener::bind(&socket_path)?;
            Ok(true)
        }));
        let mq_name = format!("/{unique}");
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
assert address != ctypes.c_void_p(-1).value, ctypes.get_errno()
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
        let result = thala_daemon::uid_lease::tick(&connection, &config);
        let files_removed = leftovers.iter().all(|path| !path.exists()) && !socket_path.exists();
        let mq_removed = !Path::new("/dev/mqueue").join(&unique).exists();
        let table = fs::read_to_string("/proc/sysvipc/shm").unwrap();
        let shm_removed = !table
            .lines()
            .skip(1)
            .any(|line| line.split_whitespace().nth(1) == Some(shmid.to_string().as_str()));
        // Clean the isolated test UID's IPC even if a broken reaper made this assertion fail.
        let mut cleanup = Command::new("python3");
        cleanup.env_clear().args(["-c", "import ctypes,sys; l=ctypes.CDLL(None); l.mq_unlink(sys.argv[1].encode()); l.shmctl(int(sys.argv[2]),0,None)", &mq_name, &shmid.to_string()]);
        thala_daemon::platform::unix::apply_container_job_credentials(&mut cleanup, 24100, 24100);
        assert!(cleanup.status().unwrap().success());
        result.unwrap();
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

    #[test]
    #[ignore = "requires root and CI UID pools"]
    fn s11_6_uid_lease_not_reused_while_process_with_uid_alive() {
        let (_runtime, mut config, connection) = setup();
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
        config.straggler_grace_secs = 0;
        thala_daemon::uid_lease::tick(&connection, &config).unwrap();
        assert!(
            unrelated_worker.wait().unwrap().success(),
            "UID reaper stole another worker's child"
        );
        // The test process plays the tini/init parent here; the dedicated UID reaper must not
        // wait for another parent's child. A production orphan is adopted by tini instead.
        let _ = child.wait();
        thala_daemon::uid_lease::tick(&connection, &config).unwrap();
        assert!(thala_store::facts::load_uid_leases(&connection, false)
            .unwrap()
            .is_empty());
    }

    #[test]
    #[ignore = "requires root and CI UID pools"]
    fn s11_6_straggler_killed_by_uid_then_lease_released() {
        s11_6_uid_lease_not_reused_while_process_with_uid_alive();
    }

    fn builder_roundtrip(
        case: &str,
    ) -> (
        common::TestRuntime,
        DaemonConfig,
        StoreConnectionReceipt,
        thala_domain::ids::CommitId,
    ) {
        use thala_domain::snapshot::{SnapshotBody, SnapshotKind};
        let (runtime, mut config, connection) = setup();
        let mut facts = thala_testkit::builders::ClaimFactsBuilder::new("wp8-builder").build();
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
                r#"; object=$(git rev-parse HEAD:first.txt); prefix=$(printf %.2s "$object"); suffix=${object#??}; printf malformed > "$GIT_OBJECT_DIRECTORY/$prefix/$suffix""#
            }
            "preplant" => {
                r#"; object=$(git rev-parse HEAD:README.md); prefix=$(printf %.2s "$object"); suffix=${object#??}; mkdir -p "$GIT_OBJECT_DIRECTORY/$prefix"; printf malformed > "$GIT_OBJECT_DIRECTORY/$prefix/$suffix""#
            }
            "dangling" => {
                r#"; object=$(git rev-parse HEAD:first.txt); prefix=$(printf %.2s "$object"); suffix=${object#??}; rm "$GIT_OBJECT_DIRECTORY/$prefix/$suffix""#
            }
            "repack" => "; git repack -a -d -l",
            "valid" => "",
            _ => panic!("unknown WP8 case"),
        };
        let action = format!("alias.wp8=!cat /proc/self/status > \"$HOME/status.txt\"; printf first > first.txt; printf second > second.txt; git add first.txt second.txt && git commit -q -m wp8{mutation}");
        let scenario = runtime
            .write_scenario(&serde_json::json!({
                "paid_call":false,"model":model,"skill_usage_reported":true,
                "git_actions":[["-c",action,"wp8"]]
            }))
            .unwrap();
        let binary = runtime.fake_harness_dir.join("wp8-fake-harness");
        fs::copy(env!("CARGO_BIN_EXE_thala-fake-harness"), &binary).unwrap();
        mode(&binary, 0o755);
        let shim = runtime.fake_harness_dir.join("wp8-codex");
        fs::write(&shim, format!("#!/bin/sh\nexport THALA_FAKE_AS=codex\nexport THALA_FAKE_SCENARIO='{}'\nexec '{}' \"$@\"\n", scenario.display(), binary.display())).unwrap();
        mode(&shim, 0o755);
        mode(&scenario, 0o644);
        config
            .harness_executables
            .insert(HarnessKind::Codex, shim.display().to_string());
        config
            .inherited_env
            .insert("THALA_FAKE_AS".into(), "codex".into());
        let git = thala_git::cli::GitCli::open(&runtime.repo_dir).unwrap();
        let head = git.head_commit(&runtime.repo_dir).unwrap().unwrap();
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_secs();
        let discovery = DiscoveryRecord {
            harness: HarnessKind::Codex,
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
            head,
            discovery.clone(),
            None,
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
            common::wait_for_child(child, Duration::from_secs(30)).unwrap();
        }
        let directory = Path::new(&config.paths.runtime_root)
            .join(format!("job-{}@{}", job.r#ref.job, job.r#ref.attempt));
        let terminal: TerminalRecord =
            thala_daemon::envelope_io::read_json(directory.join("terminal.json")).unwrap();
        let launch: thala_domain::job::LaunchRecord =
            thala_daemon::envelope_io::read_json(directory.join("launch.json")).unwrap();
        let status = fs::read_to_string(Path::new(&launch.job_home).join("status.txt")).unwrap();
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
        let check = terminal.workspace_check.unwrap();
        assert!(
            check.head_descends_from_launch,
            "{}",
            common::wp7::runtime_directory_diagnostic(&directory)
        );
        let commit = check.head_commit.unwrap();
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
        let deadline = Instant::now() + Duration::from_secs(20);
        let collected = loop {
            let collected: bool = connection
                .query_row(
                    "SELECT terminal_collected FROM jobs WHERE job_id=?1 AND attempt=?2",
                    rusqlite::params![job.r#ref.job.as_ref(), job.r#ref.attempt],
                    |row| row.get(0),
                )
                .unwrap();
            if collected {
                break true;
            }
            if core.try_wait().unwrap().is_some() || Instant::now() >= deadline {
                break false;
            }
            std::thread::sleep(Duration::from_millis(20));
        };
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
        assert_eq!(candidates > 0, accepted);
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
