//! R4 J9-N4: status identifies the release withdrawn by real automatic rollback.
#![cfg(all(unix, feature = "test-support"))]
mod common;
use std::{
    fs,
    os::unix::fs::PermissionsExt,
    path::Path,
    process::{Child, Command},
    time::{Duration, Instant},
};
use thala_daemon::release;
use thala_domain::{digest::Digest, ids::BuildId, release::*};

struct Fixture {
    runtime: common::TestRuntime,
    config: thala_daemon::config::DaemonConfig,
    child: Option<Child>,
}
impl Drop for Fixture {
    fn drop(&mut self) {
        if let Some(mut child) = self.child.take() {
            let _ = child.kill();
            let _ = child.wait();
        }
        for entry in fs::read_dir(&self.config.paths.release_root)
            .unwrap()
            .flatten()
        {
            if entry.file_type().unwrap().is_dir() {
                fs::set_permissions(entry.path(), fs::Permissions::from_mode(0o755)).unwrap();
            }
        }
    }
}
impl Fixture {
    fn new() -> Self {
        let runtime = common::TestRuntime::new().unwrap();
        let mut config = common::cli::config(&runtime).unwrap();
        config.paths.release_root = runtime
            .root
            .path()
            .join("releases")
            .to_str()
            .unwrap()
            .into();
        config.release_health_secs = 120;
        fs::create_dir_all(&config.paths.release_root).unwrap();
        drop(thala_store::connection::open_path(Path::new(&config.paths.state_db)).unwrap());
        Self {
            runtime,
            config,
            child: None,
        }
    }
    fn install(&self, mode: &str) -> ReleaseManifestRecord {
        self.install_with_probe(mode, |binary| {
            Command::new(binary).arg("--release-manifest").output()
        })
    }

    fn install_with_probe(
        &self,
        mode: &str,
        mut probe: impl FnMut(&Path) -> std::io::Result<std::process::Output>,
    ) -> ReleaseManifestRecord {
        let binary = self.runtime.root.path().join(mode);
        release::write_fixture_release(Path::new(env!("CARGO_BIN_EXE_thala-core")), &binary, mode)
            .unwrap();
        let out = common::skills::retry_text_file_busy(|| probe(&binary)).unwrap();
        assert!(out.status.success(), "{out:?}");
        let m: ReleaseManifestRecord = serde_json::from_slice(&out.stdout).unwrap();
        let dir = Path::new(&self.config.paths.release_root).join(format!("build-{}", m.release.0));
        fs::create_dir(&dir).unwrap();
        let installed_binary = dir.join("thala-core");
        fs::copy(&binary, &installed_binary).unwrap();
        fs::write(dir.join("manifest.json"), serde_json::to_vec(&m).unwrap()).unwrap();
        let installed_out =
            common::skills::retry_text_file_busy(|| probe(&installed_binary)).unwrap();
        assert!(installed_out.status.success(), "{installed_out:?}");
        let installed_manifest: ReleaseManifestRecord =
            serde_json::from_slice(&installed_out.stdout).unwrap();
        assert_eq!(
            installed_manifest, m,
            "installed release manifest differs from source"
        );
        fs::set_permissions(&installed_binary, fs::Permissions::from_mode(0o555)).unwrap();
        fs::set_permissions(dir.join("manifest.json"), fs::Permissions::from_mode(0o444)).unwrap();
        fs::set_permissions(&dir, fs::Permissions::from_mode(0o555)).unwrap();
        let c = thala_store::connection::open_path(Path::new(&self.config.paths.state_db)).unwrap();
        thala_store::write::record_release_manifest(&c, &m).unwrap();
        m
    }
    fn cli(&self, args: &[&str]) -> std::process::Output {
        common::cli::run(&self.runtime, &self.config, args).unwrap()
    }
}
#[test]
fn s17c_9_r4_install_recovers_from_transient_etxtbsy() {
    let f = Fixture::new();
    // 主機忙碌時真的 ETXTBSY 也會發生並被重試，總呼叫次數不固定；
    // 改分別記錄「已注入一次」與「成功執行次數」（來源與安裝後各一次）。
    let mut injected = false;
    let mut successes = 0;
    let manifest = f.install_with_probe("healthy5", |binary| {
        if !injected {
            injected = true;
            return Err(std::io::Error::from_raw_os_error(libc::ETXTBSY));
        }
        let out = Command::new(binary).arg("--release-manifest").output();
        if out.is_ok() {
            successes += 1;
        }
        out
    });

    assert!(injected, "the injected ETXTBSY must have been raised once");
    assert_eq!(
        successes, 2,
        "source probe succeeds after the retry and installed probe runs once"
    );
    let installed_binary = Path::new(&f.config.paths.release_root)
        .join(format!("build-{}", manifest.release.0))
        .join("thala-core");
    let output = Command::new(&installed_binary)
        .arg("--release-manifest")
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
    let installed_manifest: ReleaseManifestRecord = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(installed_manifest, manifest);

    let connection =
        thala_store::connection::open_path(Path::new(&f.config.paths.state_db)).unwrap();
    assert_eq!(
        thala_store::facts::load_release_manifests(&connection).unwrap(),
        vec![manifest]
    );
}

#[test]
fn c8_d_new_core_crashloop_rolls_back_pointer_and_status_retains_withdrawn_release() {
    let mut f = Fixture::new();
    let a = f.install("healthy5");
    std::os::unix::fs::symlink(
        format!("build-{}", a.release.0),
        Path::new(&f.config.paths.release_root).join("current"),
    )
    .unwrap();
    let config_path = f.runtime.root.path().join("daemon.json");
    fs::write(&config_path, serde_json::to_vec(&f.config).unwrap()).unwrap();
    let mut connection =
        Some(thala_store::connection::open_path(Path::new(&f.config.paths.state_db)).unwrap());
    thala_store::write::record_image_adoption(
        connection.as_ref().unwrap(),
        &BuildId(Digest([1; 32])),
        &a.release,
        None,
    )
    .unwrap();
    let b = f.install("healthy5-b");
    let crash = f.install("crash5");
    for (candidate, terminal, current, previous) in [
        (&b, PromotionStateKind::Healthy, &b.release, &a.release),
        (
            &crash,
            PromotionStateKind::RolledBack,
            &b.release,
            &crash.release,
        ),
    ] {
        thala_store::write::insert_release_request(
            connection.as_ref().unwrap(),
            &ReleaseRequestRecord {
                kind: ReleaseRequestKind::Promote,
                release: Some(candidate.release.clone()),
                source_path: None,
                expect_source_tree: None,
                approved_sha256: Some(candidate.binary_sha256),
                origin: "r4-operator".into(),
                requested_seq: thala_domain::ids::Seq(0),
            },
            1,
        )
        .unwrap();
        let deadline = Instant::now() + Duration::from_secs(180);
        loop {
            release::tick(
                &f.config,
                &config_path,
                &mut connection,
                &mut f.child,
                "same_uid_opt_in",
                "r4-runtime",
            )
            .unwrap();
            let promotions =
                thala_store::facts::load_release_promotions(connection.as_ref().unwrap()).unwrap();
            if promotions
                .last()
                .is_some_and(|p| p.to == candidate.release && p.state == terminal)
            {
                break;
            }
            assert!(Instant::now() < deadline, "{promotions:?}");
            std::thread::sleep(Duration::from_millis(25));
        }
        assert_eq!(
            fs::read_link(Path::new(&f.config.paths.release_root).join("current")).unwrap(),
            std::path::PathBuf::from(format!("build-{}", current.0))
        );
        let output = f.cli(&["release", "status"]);
        assert!(output.status.success(), "{output:?}");
        let status: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
        assert_eq!(status["current"], current.0, "{status}");
        assert_eq!(status["previous"], previous.0, "{status}");
        assert_eq!(status["promotion"], serde_json::to_value(terminal).unwrap());
        let runtime = f.cli(&["status", "--runtime"]);
        assert!(runtime.status.success(), "{runtime:?}");
        let runtime: serde_json::Value = serde_json::from_slice(&runtime.stdout).unwrap();
        assert_eq!(runtime["release"]["current"], current.0, "{runtime}");
        assert_eq!(runtime["release"]["previous"], previous.0, "{runtime}");
    }
}
