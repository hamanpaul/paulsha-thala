#![cfg(all(target_os = "linux", feature = "test-support"))]

mod common;
mod wp14_common;

use std::{
    fs,
    os::unix::fs::{MetadataExt, PermissionsExt},
    path::Path,
    process::{Child, Command, Output},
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

/// Runs the read-only release manifest probe of one fixture binary.
fn run_manifest_probe(binary: &Path) -> std::io::Result<Output> {
    Command::new(binary).arg("--release-manifest").output()
}

/// Reads one fixture manifest, retrying only a transient `ETXTBSY` from an inherited writer.
fn probe_manifest_retrying(
    binary: &Path,
    mut probe: impl FnMut(&Path) -> std::io::Result<Output>,
) -> Output {
    common::skills::retry_text_file_busy(|| probe(binary)).unwrap()
}

/// Confirms the installed copy reports the manifest already read from its source binary.
fn assert_installed_manifest(
    installed: &Path,
    manifest: &ReleaseManifestRecord,
    probe: impl FnMut(&Path) -> std::io::Result<Output>,
) {
    let output = probe_manifest_retrying(installed, probe);
    assert!(output.status.success(), "{output:?}");
    let installed_manifest: ReleaseManifestRecord = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(
        &installed_manifest, manifest,
        "installed release manifest differs from source"
    );
}

#[test]
fn s17c_9_container_fixture_recovers_from_transient_etxtbsy() {
    if crate::common::isolated_release_probe() {
        return;
    }
    let root = tempfile::tempdir().unwrap();
    let source = root.path().join("healthy5");
    release::write_fixture_release(
        Path::new(env!("CARGO_BIN_EXE_thala-core")),
        &source,
        "healthy5",
    )
    .unwrap();
    let mut attempts = 0;
    let mut probe = |binary: &Path| {
        attempts += 1;
        if attempts == 1 {
            return Err(std::io::Error::from_raw_os_error(libc::ETXTBSY));
        }
        run_manifest_probe(binary)
    };

    let output = probe_manifest_retrying(&source, &mut probe);
    assert!(output.status.success(), "{output:?}");
    let manifest: ReleaseManifestRecord = serde_json::from_slice(&output.stdout).unwrap();
    let installed = root.path().join("installed-thala-core");
    fs::copy(&source, &installed).unwrap();
    assert_installed_manifest(&installed, &manifest, &mut probe);

    assert_eq!(
        attempts, 3,
        "source probe retries once and installed probe runs once"
    );
}

/// Product health window for the F-REL1 hot-switch fixture (§9.4 default is 120).
/// Five seconds expires under RC load before the same Core records three new ticks.
fn hot_switch_release_health_secs() -> u64 {
    120
}

/// Outer observe bound for that fixture. It must stay strictly above the health window.
fn hot_switch_observe_deadline_secs() -> u64 {
    180
}

/// The hot-switch fixture may widen only its wait. Three ticks, binary identity
/// and the final Healthy result stay on the product path.
#[test]
fn c8_d_hot_switch_health_budget_covers_rc_load() {
    let health = hot_switch_release_health_secs();
    let deadline = hot_switch_observe_deadline_secs();
    assert_eq!(
        health, 120,
        "RC load uses the product health window; three ticks and binary identity stay required"
    );
    assert_eq!(
        deadline, 180,
        "outer deadline must outlast the health window and stay bounded"
    );
    assert!(
        deadline > health,
        "outer deadline must outlast the health window"
    );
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
    // Same acceptance as production: one live Core, matching binary, three new ticks.
    // The window is the product default so RC load does not roll back first.
    config.release_health_secs = hot_switch_release_health_secs();
    config.core_uid = Some((23003, 23003));
    config.deployment = thala_daemon::config::DeploymentKind::Container;
    let path = runtime.root.path().join("daemon.json");
    fs::write(&path, serde_json::to_vec(&config).unwrap()).unwrap();
    wp14_common::initialize_store_as_core(&runtime, &config, &path);
    let mut connection =
        Some(thala_store::connection::open_path(Path::new(&config.paths.state_db)).unwrap());
    let mut manifests = Vec::new();
    for mode in ["healthy5", "healthy5-b"] {
        let source = runtime.root.path().join(mode);
        release::write_fixture_release(Path::new(env!("CARGO_BIN_EXE_thala-core")), &source, mode)
            .unwrap();
        let output = probe_manifest_retrying(&source, run_manifest_probe);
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
        assert_installed_manifest(&directory.join("thala-core"), &manifest, run_manifest_probe);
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
    let deadline = Instant::now() + Duration::from_secs(hot_switch_observe_deadline_secs());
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
