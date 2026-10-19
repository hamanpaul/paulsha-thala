use std::{
    fs,
    os::unix::{
        fs::{MetadataExt, PermissionsExt},
        process::CommandExt,
    },
    path::Path,
    process::Command,
};

/// D-25: root fixtures must let the Core principal create the database and
/// maintenance lock through the product initializer before root opens either.
pub(super) fn initialize_store_as_core(
    runtime: &crate::common::TestRuntime,
    config: &thala_daemon::config::DaemonConfig,
    config_path: &Path,
) {
    assert!(thala_daemon::platform::unix::is_root());
    let (uid, gid) = config.core_uid.expect("root fixture has a Core UID");
    fs::set_permissions(runtime.root.path(), fs::Permissions::from_mode(0o755)).unwrap();
    thala_daemon::platform::unix::set_owner(Path::new(&config.paths.state_dir), uid, gid).unwrap();
    fs::set_permissions(&config.paths.state_dir, fs::Permissions::from_mode(0o700)).unwrap();
    // Host Cargo may live below a private HOME. Copy the binary into the
    // traversable fixture root before dropping to the Core principal.
    let initializer = runtime.root.path().join("thala-core-init");
    fs::copy(env!("CARGO_BIN_EXE_thala-core"), &initializer).unwrap();
    fs::set_permissions(&initializer, fs::Permissions::from_mode(0o555)).unwrap();
    let output = Command::new(&initializer)
        .env_clear()
        .arg("--config")
        .arg(config_path)
        .args([
            "--init",
            "--volume-set-key",
            "14141414141414141414141414141414",
        ])
        .uid(uid)
        .gid(gid)
        .output()
        .unwrap();
    assert!(output.status.success(), "Core initialization: {output:?}");
    for file in [
        config.paths.state_db.clone(),
        format!("{}.maint", config.paths.state_db),
    ] {
        let metadata = fs::metadata(file).unwrap();
        assert_eq!((metadata.uid(), metadata.gid()), (uid, gid));
    }
}
