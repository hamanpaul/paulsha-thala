#![cfg(unix)]

use std::path::Path;
use thala_daemon::config::DeploymentKind;
use thala_daemon::storage_fault::fault_path_for;

#[test]
fn local_and_container_fault_paths() {
    for value in [None, Some(""), Some("relative"), Some("/run/example")] {
        assert_eq!(
            fault_path_for(DeploymentKind::Container, value.map(AsRef::as_ref)),
            Some(Path::new("/run/thala/storage-fault.json").to_path_buf())
        );
    }
    assert_eq!(
        fault_path_for(DeploymentKind::Local, Some("/run/example".as_ref())),
        Some(Path::new("/run/example/storage-fault.json").to_path_buf())
    );
    for value in [None, Some(""), Some("relative")] {
        assert_eq!(
            fault_path_for(DeploymentKind::Local, value.map(AsRef::as_ref)),
            None
        );
    }
}

fn config(root: &Path) -> thala_daemon::config::DaemonConfig {
    let r = root.to_str().unwrap();
    serde_json::from_value(serde_json::json!({"paths":{"state_dir":r,"state_db":format!("{r}/state.db"),"runtime_root":r,"worktree_root":r,"isolation_root":r,"job_home_root":r,"skill_mount_root":r,"skills_root":r,"skill_cache_root":r,"credential_source_home":r,"monitor_endpoint":r},"repo_dir":r,"harness_tables":[],"persona_uids":{},"core_uid":null,"same_uid_execution_enabled":true,"discovery_concurrency":1,"launch_quota_max_age_secs":1,"job_timeout_secs":{},"gate_timeout_secs":1,"straggler_grace_secs":1,"kill_grace_secs":1,"retention_secs":1,"tick_interval_ms":1,"worktree_capacity":1,"job_git_identity":["Fixture","fixture@example.invalid"],"powershell_bin":"pwsh","inherited_env":{},"toolchain_executables":{},"storage_probe_secs":1})).unwrap()
}

#[test]
fn local_fault_and_core_environment() {
    use std::{ffi::OsStr, io, thread, time::Duration};
    use thala_daemon::{release, storage_fault};
    let dir = tempfile::tempdir().unwrap();
    std::env::set_var("THALA_RUN_DIR", dir.path());
    let mut config = config(dir.path());
    let command = release::test_core_command(&config, Path::new("config"), Path::new("core"));
    assert!(command
        .get_envs()
        .any(|(k, v)| k == "THALA_RUN_DIR" && v == Some(dir.path().as_os_str())));
    config.deployment = DeploymentKind::Container;
    let command = release::test_core_command(&config, Path::new("config"), Path::new("core"));
    assert!(!command
        .get_envs()
        .any(|(k, _)| k == OsStr::new("THALA_RUN_DIR")));
    config.deployment = DeploymentKind::Local;
    assert!(storage_fault::daemon_result::<()>(
        Err(io::Error::from_raw_os_error(libc::EIO)),
        &config
    )
    .unwrap()
    .is_none());
    let path = dir.path().join("storage-fault.json");
    assert!(path.exists());
    assert!(!storage_fault::launch_allowed(&config));
    let db = rusqlite::Connection::open_in_memory().unwrap();
    storage_fault::probe_tick(&db, &config).unwrap();
    assert!(path.exists());
    thread::sleep(Duration::from_millis(1100));
    storage_fault::probe_tick(&db, &config).unwrap();
    assert!(!path.exists());
    assert!(storage_fault::launch_allowed(&config));
    std::env::remove_var("THALA_RUN_DIR");
}
