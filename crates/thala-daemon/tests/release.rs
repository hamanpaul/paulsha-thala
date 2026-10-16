//! WP11 fixtures. Ordinary Linux cases run with cargo test; process cases use test-support.
#[cfg(unix)]
static RELEASE_TESTS: std::sync::Mutex<()> = std::sync::Mutex::new(());
#[cfg(all(unix, feature = "test-support"))]
mod common;
#[cfg(all(unix, feature = "test-support"))]
mod lifecycle {
    use std::fs;
    use std::os::unix::fs::PermissionsExt;
    use std::path::{Path, PathBuf};
    use std::process::{Child, Command};
    use std::time::{Duration, Instant};
    use thala_daemon::{config::DaemonConfig, release};
    use thala_domain::ids::Seq;
    use thala_domain::release::*;
    use thala_store::connection::StoreConnectionReceipt;

    struct Fixture {
        _serial: std::sync::MutexGuard<'static, ()>,
        root: tempfile::TempDir,
        config: DaemonConfig,
        path: PathBuf,
        connection: Option<StoreConnectionReceipt>,
        child: Option<Child>,
    }
    impl Drop for Fixture {
        fn drop(&mut self) {
            if let Some(mut child) = self.child.take() {
                let _ = child.kill();
                let _ = child.wait();
            }
            if let Ok(entries) = fs::read_dir(&self.config.paths.release_root) {
                for entry in entries.flatten() {
                    if entry.file_type().is_ok_and(|t| t.is_dir()) {
                        let _ =
                            fs::set_permissions(entry.path(), fs::Permissions::from_mode(0o755));
                    }
                }
            }
        }
    }
    impl Fixture {
        fn new() -> Self {
            let serial = super::RELEASE_TESTS
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let root = tempfile::tempdir().unwrap();
            let r = root.path().to_str().unwrap();
            let config:DaemonConfig=serde_json::from_value(serde_json::json!({"paths":{"state_dir":r,"state_db":format!("{r}/state.db"),"runtime_root":format!("{r}/runtime"),"worktree_root":format!("{r}/worktrees"),"isolation_root":format!("{r}/isolation"),"job_home_root":format!("{r}/homes"),"skill_mount_root":r,"skills_root":r,"skill_cache_root":r,"credential_source_home":r,"monitor_endpoint":format!("{r}/monitor.sock"),"release_root":format!("{r}/releases"),"release_probe_root":format!("{r}/claim/release-probe")},"repo_dir":r,"harness_tables":[],"persona_uids":{},"core_uid":null,"same_uid_execution_enabled":true,"discovery_concurrency":1,"launch_quota_max_age_secs":3600,"job_timeout_secs":{},"gate_timeout_secs":1,"straggler_grace_secs":1,"kill_grace_secs":1,"retention_secs":1,"tick_interval_ms":25,"worktree_capacity":1,"job_git_identity":["Fixture","fixture@example.invalid"],"powershell_bin":"pwsh","inherited_env":{},"toolchain_executables":{},"release_health_secs":5})).unwrap();
            fs::create_dir(&config.paths.release_root).unwrap();
            let connection = Some(
                thala_store::connection::open_path(Path::new(&config.paths.state_db)).unwrap(),
            );
            let path = root.path().join("daemon.json");
            fs::write(&path, serde_json::to_vec(&config).unwrap()).unwrap();
            Self {
                _serial: serial,
                root,
                config,
                path,
                connection,
                child: None,
            }
        }
        fn install(&self, mode: &str) -> ReleaseManifestRecord {
            let binary = self.root.path().join(format!("core-{mode}"));
            release::write_fixture_release(
                Path::new(env!("CARGO_BIN_EXE_thala-core")),
                &binary,
                mode,
            )
            .unwrap();
            let output = Command::new(&binary)
                .arg("--release-manifest")
                .output()
                .unwrap();
            assert!(
                output.status.success(),
                "{}",
                String::from_utf8_lossy(&output.stderr)
            );
            let manifest: ReleaseManifestRecord = serde_json::from_slice(&output.stdout).unwrap();
            let installed = Path::new(&self.config.paths.release_root)
                .join(format!("build-{}", manifest.release.0));
            fs::create_dir(&installed).unwrap();
            fs::copy(&binary, installed.join("thala-core")).unwrap();
            fs::set_permissions(
                installed.join("thala-core"),
                fs::Permissions::from_mode(0o555),
            )
            .unwrap();
            fs::write(
                installed.join("manifest.json"),
                serde_json::to_vec(&manifest).unwrap(),
            )
            .unwrap();
            fs::set_permissions(
                installed.join("manifest.json"),
                fs::Permissions::from_mode(0o444),
            )
            .unwrap();
            fs::set_permissions(&installed, fs::Permissions::from_mode(0o555)).unwrap();
            thala_store::write::record_release_manifest(
                self.connection.as_ref().unwrap(),
                &manifest,
            )
            .unwrap();
            manifest
        }
        fn seed(&self, manifest: &ReleaseManifestRecord) {
            std::os::unix::fs::symlink(
                format!("build-{}", manifest.release.0),
                Path::new(&self.config.paths.release_root).join("current"),
            )
            .unwrap();
        }
        fn request(&self, m: &ReleaseManifestRecord) {
            thala_store::write::insert_release_request(
                self.connection.as_ref().unwrap(),
                &ReleaseRequestRecord {
                    kind: ReleaseRequestKind::Promote,
                    release: Some(m.release.clone()),
                    source_path: None,
                    expect_source_tree: None,
                    approved_sha256: Some(m.binary_sha256),
                    origin: "fixture-operator".into(),
                    requested_seq: Seq(0),
                },
                1,
            )
            .unwrap();
        }
        fn drive(&mut self, state: PromotionStateKind) -> ReleasePromotionRecord {
            let start = Instant::now();
            loop {
                release::tick(
                    &self.config,
                    &self.path,
                    &mut self.connection,
                    &mut self.child,
                    "same_uid_opt_in",
                    "fixture-runtime",
                )
                .unwrap();
                let records =
                    thala_store::facts::load_release_promotions(self.connection.as_ref().unwrap())
                        .unwrap();
                if let Some(p) = records.last() {
                    if p.state == state {
                        return p.clone();
                    }
                    assert!(!matches!(p.state, PromotionStateKind::Refused), "{p:?}");
                }
                assert!(
                    start.elapsed() < Duration::from_secs(45),
                    "waiting for {state:?}: {records:?}"
                );
                std::thread::sleep(Duration::from_millis(30));
            }
        }
    }
    #[test]
    fn c8_d3_committed_migration_unhealthy_core_restores_backup_bytes() {
        let mut f = Fixture::new();
        let old = f.install("healthy5");
        f.seed(&old);
        let new = f.install("idle6");
        thala_store::write::set_dispatch_gate(
            f.connection.as_ref().unwrap(),
            DispatchGateReason::Drain,
            "operator",
            "release",
            true,
        )
        .unwrap();
        f.request(&new);
        let switched = f.drive(PromotionStateKind::Switched);
        let start = Instant::now();
        loop {
            let version: u32 = f
                .connection
                .as_ref()
                .unwrap()
                .pragma_query_value(None, "user_version", |r| r.get(0))
                .unwrap();
            if version == 6 {
                break;
            }
            assert!(start.elapsed() < Duration::from_secs(5));
            std::thread::sleep(Duration::from_millis(10));
        }
        f.connection
            .as_ref()
            .unwrap()
            .execute(
                "INSERT INTO volume_identity VALUES (1,'after-backup',1)",
                [],
            )
            .unwrap();
        let restored = f.drive(PromotionStateKind::RolledBack);
        assert_eq!(restored.reason.as_deref(), Some("restored_from_backup"));
        assert_eq!(
            f.connection
                .as_ref()
                .unwrap()
                .pragma_query_value(None, "user_version", |r| r.get::<_, u32>(0))
                .unwrap(),
            5
        );
        assert_eq!(
            f.connection
                .as_ref()
                .unwrap()
                .query_row("SELECT count(*) FROM volume_identity", [], |r| r
                    .get::<_, u32>(0))
                .unwrap(),
            0
        );
        assert_eq!(
            fs::read_link(Path::new(&f.config.paths.release_root).join("current")).unwrap(),
            PathBuf::from(format!("build-{}", old.release.0))
        );
        assert_eq!(
            release::sha256(&f.root.path().join(switched.backup.unwrap())).unwrap(),
            switched.backup_sha256.unwrap()
        );
        let gates =
            thala_store::facts::load_dispatch_gates(f.connection.as_ref().unwrap()).unwrap();
        assert!(gates
            .iter()
            .any(|g| g.reason == DispatchGateReason::Drain && g.closed_seq.is_none()));
        assert!(!gates
            .iter()
            .any(|g| g.reason == DispatchGateReason::ReleaseSwitch && g.closed_seq.is_none()));
    }
    #[test]
    fn c8_d3_rollback_after_healthy_migration_uses_verified_backup() {
        let mut f = Fixture::new();
        let old = f.install("healthy5");
        f.seed(&old);
        let new = f.install("healthy6");
        thala_store::write::set_dispatch_gate(
            f.connection.as_ref().unwrap(),
            DispatchGateReason::Drain,
            "operator",
            "release",
            true,
        )
        .unwrap();
        f.config.release_health_secs = 15;
        f.request(&new);
        f.drive(PromotionStateKind::Healthy);
        thala_store::write::set_dispatch_gate(
            f.connection.as_ref().unwrap(),
            DispatchGateReason::Drain,
            "operator",
            "release",
            true,
        )
        .unwrap();
        thala_store::write::insert_release_request(
            f.connection.as_ref().unwrap(),
            &ReleaseRequestRecord {
                kind: ReleaseRequestKind::Rollback,
                release: None,
                source_path: None,
                expect_source_tree: None,
                approved_sha256: None,
                origin: "fixture-operator".into(),
                requested_seq: Seq(0),
            },
            1,
        )
        .unwrap();
        release::process_requests(f.connection.as_ref().unwrap(), &f.config).unwrap();
        assert_eq!(
            thala_store::facts::load_release_promotions(f.connection.as_ref().unwrap())
                .unwrap()
                .last()
                .unwrap()
                .state,
            PromotionStateKind::RollingBack
        );
        f.drive(PromotionStateKind::RolledBack);
        assert_eq!(
            f.connection
                .as_ref()
                .unwrap()
                .pragma_query_value(None, "user_version", |r| r.get::<_, u32>(0))
                .unwrap(),
            5
        );
    }

    #[test]
    fn c8_d3_migration_failure_restores_backup_and_previous_release() {
        let mut f = Fixture::new();
        let old = f.install("healthy5");
        f.seed(&old);
        let new = f.install("fail6");
        thala_store::write::set_dispatch_gate(
            f.connection.as_ref().unwrap(),
            DispatchGateReason::Drain,
            "operator",
            "release",
            true,
        )
        .unwrap();
        f.request(&new);
        f.drive(PromotionStateKind::RolledBack);
        assert_eq!(
            f.connection
                .as_ref()
                .unwrap()
                .pragma_query_value(None, "user_version", |r| r.get::<_, u32>(0))
                .unwrap(),
            5
        );
        assert_eq!(
            fs::read_link(f.root.path().join("releases/current")).unwrap(),
            PathBuf::from(format!("build-{}", old.release.0))
        );
    }

    #[test]
    fn c8_d3_restore_automatic_guard_rejects_healthy_but_manual_entry_succeeds() {
        let mut f = Fixture::new();
        let old = f.install("healthy5");
        f.seed(&old);
        let new = f.install("healthy6");
        thala_store::write::set_dispatch_gate(
            f.connection.as_ref().unwrap(),
            DispatchGateReason::Drain,
            "operator",
            "release",
            true,
        )
        .unwrap();
        f.config.release_health_secs = 15;
        f.request(&new);
        let healthy = f.drive(PromotionStateKind::Healthy);
        if let Some(mut child) = f.child.take() {
            child.kill().unwrap();
            child.wait().unwrap();
        }
        f.connection.take();
        let backup = f.root.path().join(healthy.backup.unwrap());
        let db = Path::new(&f.config.paths.state_db);
        let before = fs::read(db).unwrap();
        let output = Command::new(
            f.root
                .path()
                .join(format!("releases/build-{}/thala-core", old.release.0)),
        )
        .arg("--config")
        .arg(&f.path)
        .arg("--restore-from")
        .arg(&backup)
        .arg("--promotion")
        .arg(&healthy.id.0)
        .output()
        .unwrap();
        assert!(!output.status.success());
        assert_eq!(fs::read(db).unwrap(), before);
        assert!(!f.root.path().join("state.db.restore-tmp").exists());
        release::restore_database(db, &backup, None, true, "fixture", Duration::from_secs(2))
            .unwrap();
        let c = thala_store::connection::open_read_only(db).unwrap();
        assert_eq!(
            c.query_row(
                "SELECT state FROM release_promotions WHERE promotion_id=?1",
                [healthy.id.0],
                |r| r.get::<_, String>(0)
            )
            .unwrap(),
            "rolled_back"
        );
        assert_eq!(c.query_row("SELECT count(*) FROM release_requests WHERE kind='manual_restore' AND outcome='done'",[],|r|r.get::<_,u32>(0)).unwrap(),1);
        assert_eq!(
            fs::read_link(f.root.path().join("releases/current")).unwrap(),
            PathBuf::from(format!("build-{}", new.release.0))
        );
    }

    #[test]
    fn s17c_9_image_return_a_b_a_reevaluates_current() {
        use thala_domain::{digest::Digest, ids::BuildId};
        let mut f = Fixture::new();
        f.config.release_health_secs = 20;
        let a = f.install("healthy5");
        f.seed(&a);
        let b = f.install("healthy5-b");
        let x = f.install("healthy5-x");
        let image_a = BuildId(Digest([1; 32]));
        let image_b = BuildId(Digest([2; 32]));
        release::consider_fixture_image(f.connection.as_ref().unwrap(), &f.config, &a, image_a)
            .unwrap();
        f.request(&x);
        f.drive(PromotionStateKind::Healthy);
        release::consider_fixture_image(f.connection.as_ref().unwrap(), &f.config, &a, image_a)
            .unwrap();
        assert_eq!(
            fs::read_link(f.root.path().join("releases/current")).unwrap(),
            PathBuf::from(format!("build-{}", x.release.0))
        );
        release::consider_fixture_image(f.connection.as_ref().unwrap(), &f.config, &b, image_b)
            .unwrap();
        f.drive(PromotionStateKind::Healthy);
        release::consider_fixture_image(f.connection.as_ref().unwrap(), &f.config, &a, image_a)
            .unwrap();
        f.drive(PromotionStateKind::Healthy);
        let images = thala_store::facts::load_image_adoptions(f.connection.as_ref().unwrap())
            .unwrap()
            .into_iter()
            .map(|a| a.1)
            .collect::<Vec<_>>();
        assert_eq!(
            images,
            vec![
                image_a.0.to_string(),
                image_b.0.to_string(),
                image_a.0.to_string()
            ]
        );
        assert_eq!(
            fs::read_link(f.root.path().join("releases/current")).unwrap(),
            PathBuf::from(format!("build-{}", a.release.0))
        );
    }

    #[test]
    fn c8_d_daemon_crash_mid_switch_resumes_or_rolls_back() {
        crash_matrix(&["backed_up", "switched", "migration_committed"]);
    }
    #[test]
    fn c8_d3_restore_rename_crash_points_converge_to_single_rollback() {
        crash_matrix(&[
            "restore_pre_rename",
            "restore_journal_finalized",
            "restore_post_rename",
            "rollback_complete",
        ]);
    }
    fn crash_matrix(points: &[&str]) {
        for &point in points {
            let mut f = Fixture::new();
            let runtime = super::common::TestRuntime::new().unwrap();
            let original = f.config.clone();
            f.config = super::common::daemon_config(&runtime).unwrap();
            f.config.core_uid = None;
            f.config.persona_uids.clear();
            f.config.paths.state_dir = original.paths.state_dir;
            f.config.paths.state_db = original.paths.state_db;
            f.config.paths.release_root = original.paths.release_root;
            f.config.paths.release_probe_root = original.paths.release_probe_root;
            f.config.paths.monitor_endpoint = f
                .root
                .path()
                .join("monitor.sock")
                .to_string_lossy()
                .into_owned();
            fs::set_permissions(f.root.path(), fs::Permissions::from_mode(0o700)).unwrap();
            let rollback = point.starts_with("restore_") || point == "rollback_complete";
            f.config.release_health_secs = if rollback { 2 } else { 30 };
            let pause = f.root.path().join("pause");
            fs::create_dir(&pause).unwrap();
            f.config
                .inherited_env
                .insert("THALA_TEST_RELEASE_PAUSE".into(), point.into());
            f.config.inherited_env.insert(
                "THALA_TEST_RELEASE_PAUSE_DIR".into(),
                pause.to_string_lossy().into_owned(),
            );
            let old = f.install("healthy5");
            f.seed(&old);
            let new = f.install(if rollback { "idle6" } else { "healthy6" });
            let mut daemon = super::common::daemon::spawn_daemon_with_env(
                &runtime,
                &f.config,
                &[
                    ("THALA_TEST_RELEASE_PAUSE", point),
                    ("THALA_TEST_RELEASE_PAUSE_DIR", pause.to_str().unwrap()),
                ],
            )
            .unwrap();
            let wait = |child: &mut Child, marker: &Path| {
                let start = Instant::now();
                while !marker.exists() {
                    assert!(
                        child.try_wait().unwrap().is_none(),
                        "daemon exited: {}",
                        super::common::daemon::stderr_text(child)
                    );
                    assert!(
                        start.elapsed() < Duration::from_secs(90),
                        "timeout at {}: {}",
                        marker.display(),
                        super::common::daemon::stderr_text(child)
                    );
                    std::thread::sleep(Duration::from_millis(10));
                }
            };
            wait(daemon.child(), &f.root.path().join("daemon-ready.json"));
            thala_store::write::set_dispatch_gate(
                f.connection.as_ref().unwrap(),
                DispatchGateReason::Drain,
                "operator",
                "release",
                true,
            )
            .unwrap();
            // Use the real CLI request entry, never a pre-seeded promotion state.
            let output = Command::new(env!("CARGO_BIN_EXE_thala"))
                .arg("--config")
                .arg(
                    runtime
                        .root
                        .path()
                        .read_dir()
                        .unwrap()
                        .filter_map(Result::ok)
                        .map(|e| e.path())
                        .find(|p| {
                            p.file_name()
                                .unwrap()
                                .to_string_lossy()
                                .starts_with("daemon-test-config-")
                        })
                        .unwrap(),
                )
                .args([
                    "release",
                    "promote",
                    &format!("build-{}", new.release.0),
                    "--approve-sha256",
                    &new.binary_sha256.to_string(),
                ])
                .output()
                .unwrap();
            assert!(
                output.status.success(),
                "{}",
                String::from_utf8_lossy(&output.stderr)
            );
            f.connection.take();
            wait(daemon.child(), &pause.join(format!("{point}.reached")));
            daemon.kill().unwrap();
            daemon.wait().unwrap();
            // A restore/probe Core is independent of the crashed daemon. Kill only this fixture's
            // paused maintenance process; normal running Core survives the daemon crash.
            for entry in fs::read_dir("/proc").unwrap().flatten() {
                let Some(pid) = entry
                    .file_name()
                    .to_str()
                    .and_then(|s| s.parse::<u32>().ok())
                else {
                    continue;
                };
                let Ok(args) = fs::read(entry.path().join("cmdline")) else {
                    continue;
                };
                let text = String::from_utf8_lossy(&args);
                if text.contains("--restore-from") && text.contains(f.root.path().to_str().unwrap())
                {
                    let status = Command::new("/bin/kill")
                        .args(["-KILL", &pid.to_string()])
                        .status()
                        .unwrap();
                    assert!(status.success());
                }
            }
            fs::write(pause.join(format!("{point}.continue")), b"continue").unwrap();
            let mut resumed = super::common::daemon::spawn_daemon(&runtime, &f.config).unwrap();
            let start = Instant::now();
            let expected = if rollback {
                PromotionStateKind::RolledBack
            } else {
                PromotionStateKind::Healthy
            };
            loop {
                assert!(
                    resumed.try_wait().unwrap().is_none(),
                    "restart failed: {}",
                    super::common::daemon::stderr_text(&resumed)
                );
                let c =
                    thala_store::connection::open_read_only(Path::new(&f.config.paths.state_db))
                        .unwrap();
                let records = thala_store::facts::load_release_promotions(&c).unwrap();
                if records.last().is_some_and(|p| p.state == expected) {
                    assert_eq!(
                        c.pragma_query_value(None, "user_version", |r| r.get::<_, u32>(0))
                            .unwrap(),
                        if rollback { 5 } else { 6 }
                    );
                    assert_eq!(records.len(), 1, "replay must not create another promotion");
                    break;
                }
                assert!(
                    start.elapsed() < Duration::from_secs(90),
                    "restart at {point}: {records:?}"
                );
                drop(c);
                std::thread::sleep(Duration::from_millis(30));
            }
            assert_eq!(
                fs::read_link(f.root.path().join("releases/current")).unwrap(),
                PathBuf::from(format!(
                    "build-{}",
                    if rollback {
                        old.release.0
                    } else {
                        new.release.0
                    }
                ))
            );
        }
    }

    #[test]
    fn c8_d3_new_core_health_timeout_rolls_back() {
        let mut f = Fixture::new();
        let old = f.install("healthy5");
        f.seed(&old);
        let new = f.install("idle5");
        f.request(&new);
        assert_eq!(
            f.drive(PromotionStateKind::RolledBack).from,
            Some(old.release)
        );
    }
    #[test]
    fn c8_d_new_core_crashloop_rolls_back_pointer() {
        let mut f = Fixture::new();
        f.config.release_health_secs = 120;
        let old = f.install("healthy5");
        f.seed(&old);
        let new = f.install("crash5");
        f.request(&new);
        f.drive(PromotionStateKind::RolledBack);
    }
    #[test]
    fn c8_d2_incompatible_manifest_refused_requires_drain() {
        let mut f = Fixture::new();
        let old = f.install("healthy5");
        f.seed(&old);
        let new = f.install("healthy6");
        // A schema advance alone requires an explicit Drain, even with no active jobs.
        f.request(&new);
        let waiting = f.drive(PromotionStateKind::WaitingDrain);
        assert!(waiting.backup.is_none());
        assert_eq!(
            fs::read_link(f.root.path().join("releases/current")).unwrap(),
            PathBuf::from(format!("build-{}", old.release.0))
        );
        thala_store::write::set_dispatch_gate(
            f.connection.as_ref().unwrap(),
            DispatchGateReason::Drain,
            "operator",
            "release",
            true,
        )
        .unwrap();
        f.config.release_health_secs = 10;
        let healthy = f.drive(PromotionStateKind::Healthy);
        assert!(healthy.backup.is_some());
        assert_eq!(healthy.to, new.release);
    }
    #[test]
    fn c8_d_promote_rechecks_digest_after_install_toctou() {
        let mut f = Fixture::new();
        let old = f.install("healthy5");
        f.seed(&old);
        let new = f.install("idle5");
        f.request(&new);
        let binary = f
            .root
            .path()
            .join(format!("releases/build-{}/thala-core", new.release.0));
        fs::set_permissions(&binary, fs::Permissions::from_mode(0o755)).unwrap();
        fs::write(&binary, b"changed after install").unwrap();
        fs::set_permissions(&binary, fs::Permissions::from_mode(0o555)).unwrap();
        release::tick(
            &f.config,
            &f.path,
            &mut f.connection,
            &mut f.child,
            "same_uid_opt_in",
            "fixture-runtime",
        )
        .unwrap();
        let outcome: String = f
            .connection
            .as_ref()
            .unwrap()
            .query_row("SELECT outcome FROM release_requests", [], |r| r.get(0))
            .unwrap();
        assert_eq!(outcome, "refused");
        assert_eq!(
            fs::read_link(f.root.path().join("releases/current")).unwrap(),
            PathBuf::from(format!("build-{}", old.release.0))
        );
    }
}

#[cfg(unix)]
mod host {
    use std::fs;
    use std::os::unix::fs::PermissionsExt;
    use std::process::Command;
    #[test]
    fn s17c_9_restore_backup_host_refuses_running_container_before_run() {
        let dir = tempfile::tempdir().unwrap();
        let docker = dir.path().join("docker");
        fs::write(
            &docker,
            "#!/bin/sh\ncase \"$1\" in inspect) echo true;; *) exit 99;; esac\n",
        )
        .unwrap();
        fs::set_permissions(&docker, fs::Permissions::from_mode(0o755)).unwrap();
        let output = Command::new("/bin/bash")
            .arg(concat!(
                env!("CARGO_MANIFEST_DIR"),
                "/../../scripts/container/thala-ctl.d/restore-backup.sh"
            ))
            .args(["fixture.sqlite", "--accept-loss"])
            .env("PATH", dir.path())
            .env_remove("THALA_HOST_ENV")
            .output()
            .unwrap();
        assert_eq!(output.status.code(), Some(3));
        assert!(String::from_utf8_lossy(&output.stderr).starts_with("REFUSED"));
    }
}

#[cfg(unix)]
#[test]
fn c8_d3_monitor_maintenance_closes_idle_socket_and_reopens() {
    use std::io::{Read, Write};
    use std::os::unix::net::UnixStream;
    use std::sync::{
        atomic::{AtomicBool, Ordering},
        Arc,
    };
    use std::time::{Duration, Instant};
    let _serial = RELEASE_TESTS
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let directory = tempfile::tempdir().unwrap();
    std::fs::set_permissions(
        directory.path(),
        std::os::unix::fs::PermissionsExt::from_mode(0o700),
    )
    .unwrap();
    let db = directory.path().join("state.db");
    drop(thala_store::connection::open_path(&db).unwrap());
    let socket = directory.path().join("monitor.sock");
    let stop = Arc::new(AtomicBool::new(false));
    let worker_stop = stop.clone();
    let worker_socket = socket.clone();
    let state = directory.path().to_owned();
    let worker = std::thread::spawn(move || {
        thala_daemon::monitor::server::serve(
            worker_socket.to_str().unwrap(),
            db.to_str().unwrap(),
            state.to_str().unwrap(),
            state.to_str().unwrap(),
            None,
            worker_stop,
        )
    });
    let start = Instant::now();
    while !socket.exists() && !worker.is_finished() {
        assert!(start.elapsed() < Duration::from_secs(3));
        std::thread::sleep(Duration::from_millis(10));
    }
    if worker.is_finished() {
        panic!(
            "monitor server could not start: {:?}",
            worker.join().unwrap()
        );
    }
    struct Cleanup(Arc<AtomicBool>);
    impl Drop for Cleanup {
        fn drop(&mut self) {
            thala_daemon::monitor::server::set_maintenance(false);
            self.0.store(true, Ordering::Release);
        }
    }
    let cleanup = Cleanup(stop);
    let mut stream = UnixStream::connect(&socket).unwrap();
    stream
        .set_read_timeout(Some(Duration::from_secs(2)))
        .unwrap();
    let request = thala_domain::projection::MonitorRequest {
        protocol: thala_domain::projection::MonitorProtocolVersion(2),
        query: thala_domain::projection::MonitorQuery::RuntimeStatus,
    };
    let mut bytes = serde_json::to_vec(&request).unwrap();
    bytes.push(b'\n');
    stream.write_all(&bytes).unwrap();
    let mut byte = [0u8; 1];
    let _ = stream.read(&mut byte).unwrap();
    thala_daemon::monitor::server::set_maintenance(true);
    assert!(thala_daemon::monitor::server::wait_for_connections_drained(
        Duration::from_secs(2)
    ));
    let opened =
        thala_store::connection::try_lock_maintenance_exclusive(&directory.path().join("state.db"));
    assert!(opened.is_ok());
    drop(opened);
    thala_daemon::monitor::server::set_maintenance(false);
    let reply = thala_daemon::monitor::client::request(
        socket.to_str().unwrap(),
        &thala_domain::projection::MonitorRequest {
            protocol: thala_domain::projection::MonitorProtocolVersion(2),
            query: thala_domain::projection::MonitorQuery::RuntimeStatus,
        },
    )
    .unwrap();
    assert!(matches!(
        reply,
        thala_domain::projection::MonitorReply::RuntimeStatus(_)
    ));
    drop(cleanup);
    worker.join().unwrap().unwrap();
}
