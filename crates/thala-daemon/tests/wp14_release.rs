#![cfg(all(target_os = "linux", feature = "test-support"))]

mod common;

use std::{
    fs,
    os::unix::fs::{MetadataExt, PermissionsExt},
    path::Path,
    process::{Child, Command},
    time::{Duration, Instant},
};
use thala_daemon::release;
use thala_domain::{
    ids::Seq,
    release::{
        PromotionStateKind, ReleaseManifestRecord, ReleaseRequestKind, ReleaseRequestRecord,
    },
};

struct Core(Option<Child>);
impl Drop for Core {
    fn drop(&mut self) {
        if let Some(mut child) = self.0.take() {
            let _ = child.kill();
            let _ = child.wait();
        }
    }
}

/// With the container's six capabilities, root cannot open another UID's
/// /proc/PID/exe. Health still has to verify its bytes as the Core principal.
#[test]
#[ignore = "root inside WP14's six-capability ci-test container"]
fn c8_d_container_hot_switch_verifies_executable_as_core_uid() {
    assert!(thala_daemon::platform::unix::is_root());
    let status = fs::read_to_string("/proc/self/status").unwrap();
    let capabilities = u64::from_str_radix(
        status
            .lines()
            .find_map(|s| s.strip_prefix("CapEff:\t"))
            .unwrap(),
        16,
    )
    .unwrap();
    if capabilities & (1 << 19) != 0 {
        // Host root may have SYS_PTRACE. Re-run this exact body with it removed,
        // so the host --ignored subset exercises the same /proc denial as Docker.
        let output = Command::new("setpriv")
            .args([
                "--bounding-set=-sys_ptrace",
                "--inh-caps=-sys_ptrace",
                "--ambient-caps=-sys_ptrace",
                "--",
            ])
            .arg(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "c8_d_container_hot_switch_verifies_executable_as_core_uid",
                "--ignored",
                "--nocapture",
            ])
            .output()
            .unwrap();
        assert!(output.status.success(), "{output:?}");
        return;
    }
    let runtime = common::TestRuntime::new().unwrap();
    let mut config = common::daemon_config(&runtime).unwrap();
    config.paths.release_root = runtime
        .root
        .path()
        .join("releases")
        .to_string_lossy()
        .into_owned();
    fs::create_dir(&config.paths.release_root).unwrap();
    // The fixture test-support Core only uses its isolated state directory.
    config.release_health_secs = 5;
    config.core_uid = Some((23003, 23003));
    config.deployment = thala_daemon::config::DeploymentKind::Container;
    let path = runtime.root.path().join("daemon.json");
    fs::write(&path, serde_json::to_vec(&config).unwrap()).unwrap();
    fs::set_permissions(runtime.root.path(), fs::Permissions::from_mode(0o755)).unwrap();
    thala_daemon::platform::unix::set_owner(Path::new(&config.paths.state_dir), 23003, 23003)
        .unwrap();
    fs::set_permissions(&config.paths.state_dir, fs::Permissions::from_mode(0o700)).unwrap();
    // D-25: the Core principal creates both the database and its maintenance
    // lock. Root must not create the initial lock, even in a fixture.
    // Host root-mode may build below a private home; copy the executable into
    // the traversable fixture root before switching UID.
    let initializer = runtime.root.path().join("thala-core-init");
    fs::copy(env!("CARGO_BIN_EXE_thala-core"), &initializer).unwrap();
    fs::set_permissions(&initializer, fs::Permissions::from_mode(0o555)).unwrap();
    use std::os::unix::process::CommandExt;
    let output = Command::new(&initializer)
        .env_clear()
        .arg("--config")
        .arg(&path)
        .args([
            "--init",
            "--volume-set-key",
            "14141414141414141414141414141414",
        ])
        .uid(23003)
        .gid(23003)
        .output()
        .unwrap();
    assert!(output.status.success(), "Core initialization: {output:?}");
    for file in [
        config.paths.state_db.clone(),
        format!("{}.maint", config.paths.state_db),
    ] {
        assert_eq!(fs::metadata(file).unwrap().uid(), 23003);
    }
    let mut connection =
        Some(thala_store::connection::open_path(Path::new(&config.paths.state_db)).unwrap());
    let mut manifests = Vec::new();
    for mode in ["healthy5", "healthy5-b"] {
        let source = runtime.root.path().join(mode);
        release::write_fixture_release(Path::new(env!("CARGO_BIN_EXE_thala-core")), &source, mode)
            .unwrap();
        let output = Command::new(&source)
            .arg("--release-manifest")
            .output()
            .unwrap();
        assert!(output.status.success(), "{output:?}");
        let manifest: ReleaseManifestRecord = serde_json::from_slice(&output.stdout).unwrap();
        let directory =
            Path::new(&config.paths.release_root).join(format!("build-{}", manifest.release.0));
        fs::create_dir(&directory).unwrap();
        fs::copy(&source, directory.join("thala-core")).unwrap();
        fs::write(
            directory.join("manifest.json"),
            serde_json::to_vec(&manifest).unwrap(),
        )
        .unwrap();
        fs::set_permissions(
            directory.join("thala-core"),
            fs::Permissions::from_mode(0o555),
        )
        .unwrap();
        fs::set_permissions(
            directory.join("manifest.json"),
            fs::Permissions::from_mode(0o444),
        )
        .unwrap();
        fs::set_permissions(&directory, fs::Permissions::from_mode(0o555)).unwrap();
        thala_store::write::record_release_manifest(connection.as_ref().unwrap(), &manifest)
            .unwrap();
        manifests.push(manifest);
    }
    std::os::unix::fs::symlink(
        format!("build-{}", manifests[0].release.0),
        Path::new(&config.paths.release_root).join("current"),
    )
    .unwrap();
    let candidate = &manifests[1];
    thala_store::write::insert_release_request(
        connection.as_ref().unwrap(),
        &ReleaseRequestRecord {
            kind: ReleaseRequestKind::Promote,
            release: Some(candidate.release.clone()),
            source_path: None,
            expect_source_tree: None,
            approved_sha256: Some(candidate.binary_sha256),
            origin: "wp14".into(),
            requested_seq: Seq(0),
        },
        1,
    )
    .unwrap();
    let mut child = Core(None);
    let deadline = Instant::now() + Duration::from_secs(15);
    loop {
        release::tick(
            &config,
            &path,
            &mut connection,
            &mut child.0,
            "uid_separated",
            "wp14-release",
        )
        .unwrap();
        let records =
            thala_store::facts::load_release_promotions(connection.as_ref().unwrap()).unwrap();
        if records
            .last()
            .is_some_and(|p| p.state == PromotionStateKind::Healthy)
        {
            break;
        }
        assert!(
            !records.iter().any(|p| matches!(
                p.state,
                PromotionStateKind::Refused
                    | PromotionStateKind::RollingBack
                    | PromotionStateKind::RolledBack
            )),
            "{records:#?}"
        );
        assert!(Instant::now() < deadline, "{records:#?}");
        std::thread::sleep(Duration::from_millis(40));
    }
    let pid = child.0.as_ref().unwrap().id();
    assert!(
        fs::read(format!("/proc/{pid}/exe")).is_err(),
        "regression must exercise inaccessible cross-UID executable"
    );
    let identity: serde_json::Value = serde_json::from_slice(
        &fs::read(Path::new(&config.paths.state_dir).join("core-runtime.json")).unwrap(),
    )
    .unwrap();
    assert_eq!(
        identity["build"],
        serde_json::to_value(candidate.source_tree).unwrap()
    );
    assert_eq!(
        fs::metadata(Path::new(&config.paths.state_dir).join("core-runtime.json"))
            .unwrap()
            .uid(),
        23003
    );
}
