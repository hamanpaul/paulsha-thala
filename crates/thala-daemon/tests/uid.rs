#![cfg(feature = "test-support")]

mod common;

use std::path::PathBuf;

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
    let mut launch = common::gate_launch(&runtime, "printf 'uid=%s' \"$(id -u)\"");
    launch.job_home = PathBuf::from(&runtime.paths.job_home_root)
        .join("job-test")
        .to_string_lossy()
        .into_owned();
    launch.uid_gid = Some((common::TEST_JOB_UID, common::TEST_JOB_GID));
    launch.isolation = thala_domain::job::JobIsolation::UidSeparated;
    launch.shell_program = "/bin/bash".into();
    let launch_path = common::write_launch(&runtime_dir, &launch).unwrap();
    let config = common::daemon_config(&runtime).unwrap();
    let terminal = thala_daemon::wrapper::run_wrapper(&launch_path, &config).unwrap();
    assert_eq!(terminal.exit_code, Some(0));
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
}

#[cfg(unix)]
#[test]
#[ignore = "requires root and the CI persona users"]
fn test_runtime_root_mode_paths_traversable_by_job_uid() {
    let runtime = common::TestRuntime::new_root_mode().unwrap();
    assert!(common::access_as_uid(
        runtime.root.path(),
        "-x",
        common::TEST_JOB_UID,
        common::TEST_JOB_GID
    ));
    let home = PathBuf::from(&runtime.paths.job_home_root).join("job-test");
    let worktree = PathBuf::from(&runtime.paths.worktree_root).join("job-test");
    assert!(common::access_as_uid(
        &home,
        "-r",
        common::TEST_JOB_UID,
        common::TEST_JOB_GID
    ));
    assert!(common::access_as_uid(
        &worktree,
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
    let launch = common::launch_record(
        &runtime,
        thala_domain::job::LaunchKind::Harness,
        Vec::new(),
        Default::default(),
        None,
    );
    assert_eq!(
        launch.isolation,
        thala_domain::job::JobIsolation::SameUidOptIn
    );
    assert_eq!(launch.uid_gid, None);
}

#[cfg(windows)]
#[test]
fn windows_s11_6_non_root_runs_same_uid_with_diagnostic() {
    let runtime = common::TestRuntime::new().unwrap();
    let launch = common::launch_record(
        &runtime,
        thala_domain::job::LaunchKind::Harness,
        Vec::new(),
        Default::default(),
        None,
    );
    assert_eq!(
        launch.isolation,
        thala_domain::job::JobIsolation::SameUidOptIn
    );
    assert_eq!(launch.uid_gid, None);
}
