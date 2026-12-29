//! WP11 fixtures. Ordinary Linux cases run with cargo test; process cases use test-support.
#[cfg(unix)]
struct ReleaseTests {
    fixtures: std::sync::RwLock<()>,
}

#[cfg(unix)]
impl ReleaseTests {
    // monitor 會改動程序共用的維護旗標，這些案例仍獨占整個測試程序。
    fn lock(&self) -> std::sync::LockResult<std::sync::RwLockWriteGuard<'_, ()>> {
        self.fixtures.write()
    }
}

#[cfg(unix)]
static RELEASE_TESTS: ReleaseTests = ReleaseTests {
    fixtures: std::sync::RwLock::new(()),
};
#[cfg(all(unix, feature = "test-support"))]
mod common;
#[cfg(all(unix, feature = "test-support"))]
mod lifecycle {
    use std::fs::{self, File};
    use std::os::unix::fs::{MetadataExt, PermissionsExt};
    use std::path::{Path, PathBuf};
    use std::process::{Child, Command, Stdio};
    use std::time::{Duration, Instant};
    use thala_daemon::{config::DaemonConfig, release};
    use thala_domain::ids::Seq;
    use thala_domain::release::*;
    use thala_store::connection::StoreConnectionReceipt;

    struct Fixture {
        _guard: std::sync::RwLockReadGuard<'static, ()>,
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
            // 每份資料庫、目錄和 Core 都屬於單一案例，可同時使用不同的資料庫。
            let guard = super::RELEASE_TESTS
                .fixtures
                .read()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let root = tempfile::tempdir().unwrap();
            let r = root.path().to_str().unwrap();
            let config:DaemonConfig=serde_json::from_value(serde_json::json!({"paths":{"state_dir":r,"state_db":format!("{r}/state.db"),"runtime_root":format!("{r}/runtime"),"worktree_root":format!("{r}/worktrees"),"isolation_root":format!("{r}/isolation"),"job_home_root":format!("{r}/homes"),"skill_mount_root":format!("{r}/skill-mounts"),"skills_root":format!("{r}/skills"),"skill_cache_root":format!("{r}/skill-cache"),"credential_source_home":r,"monitor_endpoint":format!("{r}/monitor.sock"),"release_root":format!("{r}/releases"),"release_probe_root":format!("{r}/claim/release-probe")},"repo_dir":r,"harness_tables":[],"persona_uids":{},"core_uid":null,"same_uid_execution_enabled":true,"discovery_concurrency":1,"launch_quota_max_age_secs":3600,"job_timeout_secs":{},"gate_timeout_secs":1,"straggler_grace_secs":1,"kill_grace_secs":1,"retention_secs":1,"tick_interval_ms":25,"worktree_capacity":1,"job_git_identity":["Fixture","fixture@example.invalid"],"powershell_bin":"pwsh","inherited_env":{},"toolchain_executables":{},"release_health_secs":120})).unwrap();
            fs::create_dir(&config.paths.release_root).unwrap();
            for path in [
                &config.paths.skill_mount_root,
                &config.paths.skills_root,
                &config.paths.skill_cache_root,
            ] {
                fs::create_dir(path).unwrap();
            }
            let connection = Some(
                thala_store::connection::open_path(Path::new(&config.paths.state_db)).unwrap(),
            );
            let path = root.path().join("daemon.json");
            fs::write(&path, serde_json::to_vec(&config).unwrap()).unwrap();
            Self {
                _guard: guard,
                root,
                config,
                path,
                connection,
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
            let binary = self.root.path().join(format!("core-{mode}"));
            release::write_fixture_release(
                Path::new(env!("CARGO_BIN_EXE_thala-core")),
                &binary,
                mode,
            )
            .unwrap();
            let output = super::common::skills::retry_text_file_busy(|| probe(&binary)).unwrap();
            assert!(
                output.status.success(),
                "{}",
                String::from_utf8_lossy(&output.stderr)
            );
            let manifest: ReleaseManifestRecord = serde_json::from_slice(&output.stdout).unwrap();
            let installed = Path::new(&self.config.paths.release_root)
                .join(format!("build-{}", manifest.release.0));
            fs::create_dir(&installed).unwrap();
            let installed_binary = installed.join("thala-core");
            fs::copy(&binary, &installed_binary).unwrap();
            let installed_output =
                super::common::skills::retry_text_file_busy(|| probe(&installed_binary)).unwrap();
            assert!(installed_output.status.success(), "{installed_output:?}");
            let installed_manifest: ReleaseManifestRecord =
                serde_json::from_slice(&installed_output.stdout).unwrap();
            assert_eq!(
                installed_manifest, manifest,
                "installed release manifest differs from source"
            );
            fs::set_permissions(&installed_binary, fs::Permissions::from_mode(0o555)).unwrap();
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
        fn wait_for_core_tick(&mut self, phase: &str) {
            let started = Instant::now();
            let state = Path::new(&self.config.paths.state_dir);
            loop {
                let identity = fs::read(state.join("core-runtime.json"))
                    .ok()
                    .and_then(|bytes| serde_json::from_slice::<serde_json::Value>(&bytes).ok());
                let tick = fs::read(state.join("core-tick.json"))
                    .ok()
                    .and_then(|bytes| {
                        serde_json::from_slice::<thala_domain::projection::TickStatsView>(&bytes)
                            .ok()
                    });
                let child = self.child.as_mut().expect("Core was spawned");
                let status = child.try_wait().unwrap();
                assert!(
                    status.is_none() && started.elapsed() < Duration::from_secs(60),
                    "{phase}: status={status:?}, identity={identity:?}, tick={tick:?}, stderr={}",
                    fs::read_to_string(self.root.path().join("real-core-stderr.log"))
                        .unwrap_or_default()
                );
                if identity
                    .as_ref()
                    .is_some_and(|identity| identity["pid"] == child.id())
                    && tick.is_some()
                {
                    return;
                }
                std::thread::sleep(Duration::from_millis(10));
            }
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
                    start.elapsed() < Duration::from_secs(180),
                    "waiting for {state:?}: {records:?}"
                );
                std::thread::sleep(Duration::from_millis(30));
            }
        }
    }
    #[test]
    fn separate_release_databases_can_be_prepared_together() {
        // 單獨啟動這個測試，排除同一測試程式中的 monitor 獨占期間。
        if crate::common::isolated_release_probe() {
            return;
        }
        let first = Fixture::new();
        let (sender, receiver) = std::sync::mpsc::channel();
        let other = std::thread::spawn(move || {
            let second = Fixture::new();
            sender.send(second.config.paths.state_db.clone()).unwrap();
        });
        let result = receiver.recv_timeout(Duration::from_secs(10));
        assert!(matches!(
            super::RELEASE_TESTS.fixtures.try_write(),
            Err(std::sync::TryLockError::WouldBlock)
        ));
        let first_db = first.config.paths.state_db.clone();
        drop(first);
        other.join().unwrap();
        assert_ne!(result.expect("獨立的 release 資料庫應能同時準備"), first_db);
        let _exclusive = super::RELEASE_TESTS.lock().unwrap();
        assert!(matches!(
            super::RELEASE_TESTS.fixtures.try_read(),
            Err(std::sync::TryLockError::WouldBlock)
        ));
    }

    #[test]
    fn s17c_9_lifecycle_install_recovers_from_transient_etxtbsy() {
        if crate::common::isolated_release_probe() {
            return;
        }
        let f = Fixture::new();
        let mut attempts = 0;
        let manifest = f.install_with_probe("healthy5", |binary| {
            attempts += 1;
            if attempts == 1 {
                return Err(std::io::Error::from_raw_os_error(libc::ETXTBSY));
            }
            Command::new(binary).arg("--release-manifest").output()
        });

        assert_eq!(
            attempts, 3,
            "source probe retries once and installed probe runs once"
        );
        let installed_binary = Path::new(&f.config.paths.release_root)
            .join(format!("build-{}", manifest.release.0))
            .join("thala-core");
        let output = Command::new(&installed_binary)
            .arg("--release-manifest")
            .output()
            .unwrap();
        assert!(output.status.success(), "{output:?}");
        let installed_manifest: ReleaseManifestRecord =
            serde_json::from_slice(&output.stdout).unwrap();
        assert_eq!(installed_manifest, manifest);
        assert_eq!(
            thala_store::facts::load_release_manifests(f.connection.as_ref().unwrap()).unwrap(),
            vec![manifest]
        );
    }

    #[test]
    fn c8_d3_release_fixture_skills_do_not_include_runtime_artifacts() {
        let f = Fixture::new();
        fs::write(
            f.root.path().join("releases/runtime-artifact"),
            b"not a skill",
        )
        .unwrap();
        let skills = thala_daemon::skills::scan_skill_root(
            Path::new(&f.config.paths.skills_root),
            Path::new(&f.config.paths.skill_cache_root),
            Seq(1),
        )
        .unwrap();
        assert!(
            skills.entries.is_empty(),
            "release artifacts were scanned as skills: {skills:?}"
        );
    }

    /// F-REL30: B passes the absent-target check, then A completes before B runs VACUUM.
    #[test]
    fn s17c_9_bundled_sqlite_vacuum_into_concurrent_backup_preserves_winner() {
        let mut f = Fixture::new();
        let pause = f.root.path().join("backup-pause");
        fs::create_dir(&pause).unwrap();
        let backup = f.root.path().join("backups/shared.sqlite");
        f.child = Some(
            Command::new(env!("CARGO_BIN_EXE_thala-core"))
                .arg("--config")
                .arg(&f.path)
                .arg("--backup-to")
                .arg(&backup)
                .env("THALA_TEST_RELEASE_PAUSE", "backup_before_vacuum")
                .env("THALA_TEST_RELEASE_PAUSE_DIR", &pause)
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .spawn()
                .unwrap(),
        );
        let start = Instant::now();
        while !pause.join("backup_before_vacuum.reached").exists() {
            assert!(f.child.as_mut().unwrap().try_wait().unwrap().is_none());
            assert!(
                start.elapsed() < Duration::from_secs(15),
                "backup did not pause"
            );
            std::thread::sleep(Duration::from_millis(10));
        }
        let winner = Command::new(env!("CARGO_BIN_EXE_thala-core"))
            .arg("--config")
            .arg(&f.path)
            .arg("--backup-to")
            .arg(&backup)
            .output()
            .unwrap();
        assert!(
            winner.status.success(),
            "{}",
            String::from_utf8_lossy(&winner.stderr)
        );
        let digest = release::sha256(&backup).unwrap();
        let bytes = fs::read(&backup).unwrap();
        fs::write(pause.join("backup_before_vacuum.continue"), b"continue").unwrap();
        let start = Instant::now();
        let status = loop {
            if let Some(status) = f.child.as_mut().unwrap().try_wait().unwrap() {
                break status;
            }
            assert!(
                start.elapsed() < Duration::from_secs(15),
                "backup did not finish"
            );
            std::thread::sleep(Duration::from_millis(10));
        };
        assert!(
            !status.success(),
            "the second backup must not overwrite the first"
        );
        assert_eq!(
            release::sha256(&backup).unwrap(),
            digest,
            "loser deleted the completed backup"
        );
        assert_eq!(fs::read(&backup).unwrap(), bytes);
        let copy = thala_store::connection::open_read_only(&backup).unwrap();
        assert_eq!(
            copy.pragma_query_value(None, "integrity_check", |r| r.get::<_, String>(0))
                .unwrap(),
            "ok"
        );
        assert!(!fs::read_dir(backup.parent().unwrap())
            .unwrap()
            .any(|entry| entry
                .unwrap()
                .file_name()
                .to_string_lossy()
                .starts_with(".backup-")));
    }

    /// F-REL33: initialized image A crashes before its first Core; image B owns the next spawn.
    /// Run the UID assertion through release/accept-core-lock.sh in the root ci-test container.
    #[cfg(target_os = "linux")]
    #[test]
    fn s17c_9_image_upgrade_before_first_core_uses_core_owned_lock() {
        use thala_daemon::config::DeploymentKind;
        use thala_domain::{digest::Digest, ids::BuildId};
        let separated =
            thala_daemon::platform::unix::is_root() && Path::new("/.dockerenv").exists();
        if !separated {
            eprintln!("UID separation DEFERRED: root ci-test container required; exercising same-UID lifecycle here");
        }
        let mut f = Fixture::new();
        let a = f.install("healthy5");
        f.seed(&a);
        let b = f.install("healthy5-b");
        let c = f.connection.as_ref().unwrap();
        release::consider_fixture_image(c, &f.config, &a, BuildId(Digest([1; 32]))).unwrap();
        release::consider_fixture_image(c, &f.config, &b, BuildId(Digest([2; 32]))).unwrap();
        assert!(release::owns_core(c).unwrap());
        assert!(!f.root.path().join("core.lock").exists());

        // Only the fixture state is re-owned. The root supervisor retains the release tree.
        let owner = fs::metadata(f.root.path()).unwrap();
        let (uid, gid) = if separated {
            (23000, 23000)
        } else {
            (owner.uid(), owner.gid())
        };
        f.config.deployment = if separated {
            DeploymentKind::Container
        } else {
            DeploymentKind::Local
        };
        f.config.core_uid = Some((uid, gid));
        fs::write(&f.path, serde_json::to_vec(&f.config).unwrap()).unwrap();
        f.connection.take();
        for name in ["state.db", "state.db.maint"] {
            thala_daemon::platform::unix::set_owner(&f.root.path().join(name), uid, gid).unwrap();
        }
        thala_daemon::platform::unix::set_owner(f.root.path(), uid, gid).unwrap();
        f.connection =
            Some(thala_store::connection::open_path(Path::new(&f.config.paths.state_db)).unwrap());
        f.drive(PromotionStateKind::Healthy);
        let lock = fs::symlink_metadata(f.root.path().join("core.lock")).unwrap();
        assert!(lock.is_file());
        assert_eq!(
            (lock.uid(), lock.gid(), lock.mode() & 0o777),
            (uid, gid, 0o600)
        );
        let runtime = fs::metadata(f.root.path().join("core-runtime.json")).unwrap();
        assert_eq!(
            runtime.uid(),
            uid,
            "Core really ran under its configured UID"
        );
        if separated {
            assert_ne!(
                runtime.uid(),
                owner.uid(),
                "UID separation was not exercised"
            );
        }
        let promotion = thala_store::facts::load_release_promotions(f.connection.as_ref().unwrap())
            .unwrap()
            .pop()
            .unwrap();
        assert_eq!(promotion.to, b.release);
        assert_eq!(promotion.state, PromotionStateKind::Healthy);
    }

    #[test]
    fn c8_d3_release_switch_pauses_git_effects_rollback_converges() {
        use thala_domain::candidate::{CandidateIdentity, Surface};
        use thala_domain::decision::{Decision, DecisionKind, FinalApproval};
        use thala_domain::evidence::{EvidenceProducer, EvidenceSubject};
        use thala_domain::git_operation::{ExpectedResult, GitOperation, GitOperationKind};
        use thala_domain::ids::{
            AcceptanceCriterionId, ClaimId, DecisionId, EvidenceId, OperationId,
        };
        use thala_domain::ports::GitOperationPort;
        use thala_domain::ship_candidate::{MergeStrategy, ShipCandidate, TargetTip};
        use thala_domain::snapshot::{Snapshot, SnapshotBody, SnapshotKind};
        use thala_testkit::builders::{write_claim_facts_fixture, ClaimFactsBuilder};

        let mut f = Fixture::new();
        let mut git = thala_git::fixture::RepoFixture::init(false);
        let target = git.cli.resolve_ref("refs/heads/main").unwrap().unwrap();
        let source = git.commit_file("release.txt", b"release fixture\n", "candidate");
        git.branch("source", &source);
        git.branch("main", &target);
        let identity = git
            .cli
            .candidate_identity_of(&ClaimId::from("wp11"), &source, &target)
            .unwrap();
        let mut facts = ClaimFactsBuilder::new("wp11")
            .accepted_candidate_identity(identity)
            .queue_position(0, &[])
            .build();
        facts.merge_queue.current_tip = target.clone();
        facts
            .gate_sources
            .values_mut()
            .for_each(|tip| *tip = target.clone());
        let tip = TargetTip {
            repo: facts.claim.repo.clone(),
            branch: facts.claim.target_branch.clone(),
            commit: target.clone(),
        };
        facts.snapshots.insert(
            SnapshotKind::GitTargetTip,
            Snapshot::new(
                SnapshotKind::GitTargetTip,
                Seq(100),
                SnapshotBody::GitTargetTip(tip.clone()),
            )
            .unwrap(),
        );
        let (tree, conflict) = git
            .cli
            .form_ship_candidate_preview_with_conflicts(&source, &target)
            .unwrap();
        let ship = ShipCandidate::new(
            facts.claim.id.clone(),
            facts.candidates[0].id.clone(),
            tip.clone(),
            MergeStrategy::MergeCommit,
            tree.clone(),
            conflict,
            Seq(101),
        );
        let mut form = GitOperation {
            id: OperationId::from("wp11-form"),
            claim: facts.claim.id.clone(),
            kind: GitOperationKind::FormShipCandidate,
            expected_source: Some(source),
            expected_target: Some(tip),
            strategy: Some(ship.strategy),
            expected_result: Some(ExpectedResult::ResultTree(tree)),
            ship_candidate: Some(ship.id.clone()),
            candidate: Some(ship.source.clone()),
            child_candidate: None,
            requested_seq: Seq(101),
            result: None,
        };
        form.result = Some(git.cli.execute(&form).unwrap());
        facts.git_operations.push(form);
        let mut evidence = facts.evidence[0].clone();
        evidence.id = EvidenceId::from("wp11-integration");
        evidence.subject = EvidenceSubject::ShipCandidate(ship.id.clone());
        evidence.producer = EvidenceProducer::Gate {
            identity: facts
                .gates
                .iter()
                .find(|gate| gate.evidence_surfaces.contains(&Surface::IntegrationTree))
                .unwrap()
                .identity(),
        };
        evidence.criteria = [AcceptanceCriterionId::from("AC-3")].into();
        evidence.required_surfaces = ship
            .surfaces(&facts.candidates[0], facts.spec.content_digest())
            .surfaces;
        evidence.origin.job = "wp11-integration-job".into();
        facts.evidence.push(evidence);
        let CandidateIdentity::Git { work_diff, .. } = &facts.candidates[0].identity else {
            unreachable!()
        };
        facts.decisions.push(Decision {
            id: DecisionId::from("wp11-approval"),
            claim: Some(facts.claim.id.clone()),
            seq: Seq(102),
            kind: DecisionKind::FinalApproval(FinalApproval {
                work_diff: work_diff.clone(),
                spec_version: facts.spec.version,
                source_candidate: facts.candidates[0].id.clone(),
                ship_candidate_id: Some(ship.id.clone()),
            }),
        });
        facts.ship_candidates.push(ship.clone());
        let ready = thala_domain::next_step::derive_next_step(
            &facts,
            &git.cli,
            &thala_domain::ports::DeterministicFallback,
        );
        assert!(
            matches!(&ready, thala_domain::next_step::Derivation::Continue(step)
            if step.actions().iter().any(|action| matches!(action,
                thala_domain::next_step::NextAction::GitOperation(
                    thala_domain::next_step::GitOperationIntent::Merge(_))))),
            "fixture must already derive Merge before promotion: {ready:?}"
        );
        write_claim_facts_fixture(f.connection.as_ref().unwrap(), &facts).unwrap();
        assert!(!thala_store::facts::load_claim_facts(
            f.connection.as_ref().unwrap(),
            &facts.claim.id
        )
        .unwrap()
        .git_operations
        .iter()
        .any(|operation| operation.kind == GitOperationKind::Merge));
        let reference = format!("refs/thala/ship/{}/{}", facts.claim.id, ship.id);
        let planned = git.cli.resolve_ref(&reference).unwrap().unwrap();
        f.config.repo_dir = git.dir.path().to_string_lossy().into_owned();
        f.config.repo_id = facts.claim.repo.to_string();
        let runtime = super::common::TestRuntime::new().unwrap();
        let isolated = super::common::daemon_config(&runtime).unwrap();
        f.config.inherited_env = isolated.inherited_env;
        let cas_log = f.root.path().join("merge-cas.log");
        let git_wrapper = f.root.path().join("trace-git");
        let quote = |value: &str| format!("'{}'", value.replace('\'', "'\\''"));
        fs::write(&git_wrapper, format!("#!/bin/sh\ncase \"$*\" in *'update-ref --no-deref refs/heads/main '*) printf '%s\\n' \"$*\" >> {};; esac\nexec {} \"$@\"\n", quote(cas_log.to_str().unwrap()), quote(&isolated.toolchain_executables["git"]))).unwrap();
        fs::set_permissions(&git_wrapper, fs::Permissions::from_mode(0o700)).unwrap();
        f.config.inherited_env.insert(
            "THALA_GIT_BIN".into(),
            git_wrapper.to_string_lossy().into_owned(),
        );
        f.config.release_health_secs = 120;
        fs::write(&f.path, serde_json::to_vec(&f.config).unwrap()).unwrap();
        let old = f.install("loop5");
        f.seed(&old);
        let new = f.install("loop7");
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
        f.wait_for_core_tick("migrated Core behind ReleaseSwitch");
        let connection = f.connection.as_ref().unwrap();
        assert_eq!(
            connection
                .pragma_query_value(None, "user_version", |r| r.get::<_, u32>(0))
                .unwrap(),
            thala_store::migrate::fixture_schema_version()
        );
        assert_eq!(
            git.cli.resolve_ref("refs/heads/main").unwrap(),
            Some(target.clone())
        );
        assert_eq!(
            git.cli.resolve_ref(&reference).unwrap(),
            Some(planned.clone())
        );
        assert_eq!(
            connection
                .query_row("SELECT count(*) FROM merge_intents", [], |r| r
                    .get::<_, u32>(0))
                .unwrap(),
            0
        );
        assert!(
            !cas_log.exists(),
            "execute(Merge) must not reach CAS during ReleaseSwitch"
        );
        assert!(thala_store::facts::load_ship_refs(connection, false)
            .unwrap()
            .iter()
            .all(|reference| reference.recycled_seq.is_none()));
        {
            use thala_daemon::config::ForgeAccessRecord;
            use thala_daemon::github::{ForgeError, ForgeFetchRecord, ForgePort};
            use thala_domain::forge::{ForgeObjectKey, ForgeRefreshIntent, ForgeRefreshReason};
            struct NoForge;
            impl ForgePort for NoForge {
                fn fetch(
                    &self,
                    _: &ForgeObjectKey,
                    _: Option<&str>,
                ) -> Result<ForgeFetchRecord, ForgeError> {
                    panic!("ReleaseSwitch allowed a forge call");
                }
            }
            thala_store::write::request_forge_refresh(
                connection,
                &ForgeRefreshIntent {
                    key: ForgeObjectKey("pr:fixture/repo#1".into()),
                    reason: ForgeRefreshReason::Manual,
                    claim: None,
                    requested_seq: Seq(0),
                },
            )
            .unwrap();
            thala_daemon::github::service_pending(
                connection,
                &ForgeAccessRecord {
                    repo_slug: "fixture/repo".into(),
                    token_file: "fixture-token".into(),
                    hourly_request_limit: 10,
                    periodic_secs: 60,
                },
                1,
                &NoForge,
            )
            .unwrap();
            assert_eq!(
                thala_store::facts::load_forge_refresh_requests(connection, true)
                    .unwrap()
                    .len(),
                1,
                "forge request must remain pending"
            );
        }
        assert!(
            !thala_store::facts::load_claim_facts(connection, &facts.claim.id)
                .unwrap()
                .git_operations
                .iter()
                .any(|operation| operation.kind == GitOperationKind::Merge)
        );
        // No supervisor health samples were accepted. Expire its deadline to exercise the
        // actual rollback/restore path while the schema-6 Core is ticking behind the gate.
        std::thread::sleep(Duration::from_secs(1));
        f.config.release_health_secs = 1;
        let rolled_back = f.drive(PromotionStateKind::RolledBack);
        assert_eq!(rolled_back.id, switched.id);
        assert_eq!(
            f.connection
                .as_ref()
                .unwrap()
                .pragma_query_value(None, "user_version", |row| row.get::<_, u32>(0))
                .unwrap(),
            thala_store::migrate::MIGRATIONS.last().unwrap().0
        );
        let start = Instant::now();
        loop {
            let current = thala_store::facts::load_claim_facts(
                f.connection.as_ref().unwrap(),
                &facts.claim.id,
            )
            .unwrap();
            if current.claim.closure.is_some() {
                assert!(matches!(
                    current.claim.closure,
                    Some(thala_domain::closure::Closure::Done(_))
                ));
                break;
            }
            assert!(
                start.elapsed() < Duration::from_secs(15),
                "rollback Core did not finish: {current:?}"
            );
            std::thread::sleep(Duration::from_millis(20));
        }
        assert_eq!(
            git.cli.resolve_ref("refs/heads/main").unwrap(),
            Some(planned)
        );
        assert_eq!(
            fs::read_to_string(cas_log).unwrap().lines().count(),
            1,
            "execute(Merge) must issue exactly one CAS after rollback"
        );
        let connection = f.connection.as_ref().unwrap();
        assert_eq!(
            connection
                .query_row("SELECT count(*) FROM merge_intents", [], |r| r
                    .get::<_, u32>(0))
                .unwrap(),
            1
        );
        assert_eq!(
            connection
                .query_row(
                    "SELECT count(*) FROM git_operations WHERE kind='merge'",
                    [],
                    |r| r.get::<_, u32>(0)
                )
                .unwrap(),
            1
        );
        assert_eq!(
            connection
                .query_row("SELECT count(*) FROM merge_queue", [], |r| r
                    .get::<_, u32>(0))
                .unwrap(),
            0,
            "HeadMerged removes the single queue entry"
        );
    }

    #[test]
    fn c8_d3_registered_migration_real_core_reopens_committed_schema() {
        let mut f = Fixture::new();
        let runtime = super::common::TestRuntime::new().unwrap();
        let isolated = super::common::daemon_config(&runtime).unwrap();
        f.config.repo_dir = isolated.repo_dir;
        f.config.inherited_env = isolated.inherited_env;
        f.config.release_health_secs = 120;
        fs::write(&f.path, serde_json::to_vec(&f.config).unwrap()).unwrap();
        let old = f.install("healthy5");
        f.seed(&old);
        let new = f.install("healthy7");
        thala_store::write::set_dispatch_gate(
            f.connection.as_ref().unwrap(),
            DispatchGateReason::Drain,
            "operator",
            "release",
            true,
        )
        .unwrap();
        f.request(&new);
        f.drive(PromotionStateKind::Healthy);
        let mut fixture_core = f.child.take().unwrap();
        fixture_core.kill().unwrap();
        fixture_core.wait().unwrap();
        let version: u32 = f
            .connection
            .as_ref()
            .unwrap()
            .pragma_query_value(None, "user_version", |row| row.get(0))
            .unwrap();
        assert_eq!(
            version,
            thala_store::migrate::fixture_schema_version(),
            "the promotion committed the fixture migration"
        );
        for name in ["core-runtime.json", "core-tick.json"] {
            fs::remove_file(f.root.path().join(name)).unwrap();
        }
        let log = f.root.path().join("real-core-stderr.log");
        f.child = Some(
            Command::new(env!("CARGO_BIN_EXE_thala-core"))
                .env_clear()
                .envs(&f.config.inherited_env)
                .arg("--config")
                .arg(&f.path)
                .args([
                    "--isolation",
                    "same_uid_opt_in",
                    "--runtime-instance",
                    "fixture-runtime",
                ])
                .stderr(fs::File::create(&log).unwrap())
                .spawn()
                .unwrap(),
        );
        f.wait_for_core_tick("real Core reopening committed schema 6");
    }

    /// 實際 migration 流程跑到 retain_backups：只刪「有 promotion 紀錄、非進行中、超過保存數」的備份。
    #[test]
    fn migration_retain_backups_deletes_only_recorded_finished_backups() {
        use std::time::SystemTime;
        let mut f = Fixture::new();
        let runtime = super::common::TestRuntime::new().unwrap();
        let isolated = super::common::daemon_config(&runtime).unwrap();
        f.config.repo_dir = isolated.repo_dir;
        f.config.inherited_env = isolated.inherited_env;
        f.config.release_health_secs = 120;
        // 保存數 0：本次 promotion 自己的備份（進行中、已超過保存數）必須因被引用而保留。
        f.config.backup_keep = 0;
        fs::write(&f.path, serde_json::to_vec(&f.config).unwrap()).unwrap();
        let old = f.install("healthy5");
        f.seed(&old);
        let new = f.install("healthy7");

        let backups = Path::new(&f.config.paths.state_dir).join("backups");
        fs::create_dir_all(&backups).unwrap();
        let base = SystemTime::now() - Duration::from_secs(100 * 86_400);
        let aged = |name: &str, day: u64| {
            let path = backups.join(name);
            fs::write(&path, name.as_bytes()).unwrap();
            fs::File::options()
                .write(true)
                .open(&path)
                .unwrap()
                .set_modified(base + Duration::from_secs(day * 86_400))
                .unwrap();
            path
        };
        // 比所有備份更舊的非備份檔與沒有紀錄的 sqlite 檔。
        let notes = aged("notes.txt", 0);
        let orphan = aged("orphan.sqlite", 0);
        // 目錄外的檔案與指向它的 symlink（名稱以 sqlite 結尾）。
        let outside = f.root.path().join("outside-target.bin");
        fs::write(&outside, b"outside").unwrap();
        let link = backups.join("link.sqlite");
        std::os::unix::fs::symlink(&outside, &link).unwrap();
        // 真實備份：皆由已結束 promotion 引用。
        let names: Vec<String> = (0..5).map(|i| format!("old-{i}.sqlite")).collect();
        let paths: Vec<_> = names
            .iter()
            .enumerate()
            .map(|(i, n)| aged(n, 1 + i as u64))
            .collect();
        let connection = f.connection.as_ref().unwrap();
        for (i, name) in names.iter().enumerate() {
            let state = if i % 2 == 0 { "healthy" } else { "rolled_back" };
            connection
                .execute(
                    "INSERT INTO release_promotions(promotion_id, from_release, to_release,
                       approved_sha256, origin, state, backup_path, requested_seq, updated_seq)
                     VALUES (?1, NULL, ?2, ?3, 'operator', ?4, ?5, 0, 0)",
                    rusqlite::params![
                        format!("seed-{i}"),
                        old.release.0,
                        thala_domain::digest::Digest::of("approved").to_string(),
                        state,
                        format!("backups/{name}"),
                    ],
                )
                .unwrap();
        }
        thala_store::write::set_dispatch_gate(
            f.connection.as_ref().unwrap(),
            DispatchGateReason::Drain,
            "operator",
            "release",
            true,
        )
        .unwrap();
        f.request(&new);
        f.drive(PromotionStateKind::Healthy);

        let fresh = fs::read_dir(&backups)
            .unwrap()
            .flatten()
            .map(|e| e.path())
            .filter(|p| p.extension().is_some_and(|x| x == "sqlite"))
            .filter(|p| !names.iter().any(|n| p.file_name().unwrap() == n.as_str()))
            .filter(|p| p != &orphan && p != &link)
            .count();
        assert_eq!(fresh, 1, "進行中 promotion 引用的備份即使超過保存數也保留");
        for path in &paths {
            assert!(!path.exists(), "超過保存數的已結束備份被刪除：{path:?}");
        }
        assert!(notes.exists(), "非備份檔保留");
        assert!(orphan.exists(), "沒有紀錄的 sqlite 檔保留");
        assert!(
            fs::symlink_metadata(&link)
                .unwrap()
                .file_type()
                .is_symlink(),
            "symlink 保留"
        );
        assert_eq!(fs::read(&outside).unwrap(), b"outside");
    }

    /// 跑一次實際 migration 流程（到 retain_backups），回傳結束後 backups 目錄中預先放入的檔名集合。
    /// `layout` 為（檔名、第幾天、有無 promotion 紀錄）；本次 promotion 自己的備份最新且進行中。
    fn migrate_with_backups(
        keep: u32,
        layout: &[(&str, u64, bool)],
    ) -> std::collections::BTreeSet<String> {
        use std::time::SystemTime;
        let mut f = Fixture::new();
        let runtime = super::common::TestRuntime::new().unwrap();
        let isolated = super::common::daemon_config(&runtime).unwrap();
        f.config.repo_dir = isolated.repo_dir;
        f.config.inherited_env = isolated.inherited_env;
        f.config.release_health_secs = 120;
        f.config.backup_keep = keep;
        fs::write(&f.path, serde_json::to_vec(&f.config).unwrap()).unwrap();
        let old = f.install("healthy5");
        f.seed(&old);
        let new = f.install("healthy7");
        let backups = Path::new(&f.config.paths.state_dir).join("backups");
        fs::create_dir_all(&backups).unwrap();
        let base = SystemTime::now() - Duration::from_secs(100 * 86_400);
        for (i, (name, day, recorded)) in layout.iter().enumerate() {
            let path = backups.join(name);
            fs::write(&path, name.as_bytes()).unwrap();
            fs::File::options()
                .write(true)
                .open(&path)
                .unwrap()
                .set_modified(base + Duration::from_secs(day * 86_400))
                .unwrap();
            if *recorded {
                f.connection
                    .as_ref()
                    .unwrap()
                    .execute(
                        "INSERT INTO release_promotions(promotion_id, from_release, to_release,
                           approved_sha256, origin, state, backup_path, requested_seq, updated_seq)
                         VALUES (?1, NULL, ?2, ?3, 'operator', 'healthy', ?4, 0, 0)",
                        rusqlite::params![
                            format!("seed-{i}"),
                            old.release.0,
                            thala_domain::digest::Digest::of("approved").to_string(),
                            format!("backups/{name}"),
                        ],
                    )
                    .unwrap();
            }
        }
        thala_store::write::set_dispatch_gate(
            f.connection.as_ref().unwrap(),
            DispatchGateReason::Drain,
            "operator",
            "release",
            true,
        )
        .unwrap();
        f.request(&new);
        f.drive(PromotionStateKind::Healthy);
        layout
            .iter()
            .filter(|(name, _, _)| backups.join(name).exists())
            .map(|(name, _, _)| (*name).to_owned())
            .collect()
    }

    /// 沒有紀錄且最舊的 sqlite 檔算已處理：retention 判定會保留的真實備份全部保留。
    #[test]
    fn migration_retain_backups_orphan_consumes_keep_budget() {
        let left = migrate_with_backups(
            3,
            &[
                ("orphan.sqlite", 0, false),
                ("r1.sqlite", 1, true),
                ("r2.sqlite", 2, true),
            ],
        );
        let all = ["orphan.sqlite", "r1.sqlite", "r2.sqlite"].map(str::to_owned);
        assert_eq!(left, all.into_iter().collect(), "orphan、R1、R2 都保留");
    }

    /// 判定選中的檔同時含無紀錄與有紀錄：只刪有紀錄的，且停在 retention 相同的位置。
    #[test]
    fn migration_retain_backups_mixed_selection_deletes_only_recorded() {
        let left = migrate_with_backups(
            2,
            &[
                ("o1.sqlite", 0, false),
                ("r1.sqlite", 1, true),
                ("o2.sqlite", 2, false),
                ("r2.sqlite", 3, true),
            ],
        );
        let expected = ["o1.sqlite", "o2.sqlite", "r2.sqlite"].map(str::to_owned);
        assert_eq!(left, expected.into_iter().collect());
    }

    #[test]
    fn c8_d3_committed_migration_unhealthy_core_restores_backup_bytes() {
        let mut f = Fixture::new();
        let old = f.install("healthy5");
        f.seed(&old);
        let new = f.install("crash7");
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
            if version == thala_store::migrate::fixture_schema_version() {
                break;
            }
            assert!(start.elapsed() < Duration::from_secs(30));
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
            thala_store::migrate::MIGRATIONS.last().unwrap().0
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
        let new = f.install("healthy7");
        thala_store::write::set_dispatch_gate(
            f.connection.as_ref().unwrap(),
            DispatchGateReason::Drain,
            "operator",
            "release",
            true,
        )
        .unwrap();
        f.config.release_health_secs = 120;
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
            thala_store::migrate::MIGRATIONS.last().unwrap().0
        );
    }

    #[test]
    fn c8_d3_migration_failure_restores_backup_and_previous_release() {
        let mut f = Fixture::new();
        let old = f.install("healthy5");
        f.seed(&old);
        let new = f.install("fail7");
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
            thala_store::migrate::MIGRATIONS.last().unwrap().0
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
        let new = f.install("healthy7");
        thala_store::write::set_dispatch_gate(
            f.connection.as_ref().unwrap(),
            DispatchGateReason::Drain,
            "operator",
            "release",
            true,
        )
        .unwrap();
        f.config.release_health_secs = 120;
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
    fn image_failure_stops_automatic_retry() {
        use thala_domain::{digest::Digest, ids::BuildId};
        let mut f = Fixture::new();
        let a = f.install("healthy5");
        f.seed(&a);
        let b = f.install("crash5");
        let image_a = BuildId(Digest([1; 32]));
        let image_b = BuildId(Digest([2; 32]));
        release::consider_fixture_image(f.connection.as_ref().unwrap(), &f.config, &a, image_a)
            .unwrap();
        release::consider_fixture_image(f.connection.as_ref().unwrap(), &f.config, &b, image_b)
            .unwrap();
        f.drive(PromotionStateKind::RolledBack);
        let c = f.connection.as_ref().unwrap();
        let count = thala_store::facts::load_release_promotions(c)
            .unwrap()
            .len();
        let gates: i64 = c
            .query_row(
                "SELECT count(*) FROM dispatch_gates WHERE reason='release_switch'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        for _ in 0..3 {
            release::consider_fixture_image(c, &f.config, &b, image_b).unwrap();
        }
        assert_eq!(
            thala_store::facts::load_release_promotions(c)
                .unwrap()
                .len(),
            count
        );
        assert_eq!(
            c.query_row(
                "SELECT count(*) FROM dispatch_gates WHERE reason='release_switch'",
                [],
                |r| r.get::<_, i64>(0)
            )
            .unwrap(),
            gates
        );
        let detail = release::doctor_entry(c).unwrap().unwrap().detail;
        assert!(detail.contains("停止自動重試"));
        assert!(
            detail.contains("rollback-image")
                && detail.contains("rollback-runtime")
                && detail.contains("adopt-image")
        );
    }

    #[test]
    fn image_retry_guard_respects_explicit_request_and_adoption_sequence() {
        use thala_domain::{digest::Digest, ids::BuildId};
        let f = Fixture::new();
        let a = f.install("healthy5");
        f.seed(&a);
        let b = f.install("healthy5-b");
        let x = f.install("healthy5-x");
        let image_a = BuildId(Digest([1; 32]));
        let image_b = BuildId(Digest([2; 32]));
        let image_x = BuildId(Digest([3; 32]));
        let c = f.connection.as_ref().unwrap();
        release::consider_fixture_image(c, &f.config, &a, image_a).unwrap();
        release::consider_fixture_image(c, &f.config, &b, image_b).unwrap();
        c.execute("UPDATE release_promotions SET state='refused'", [])
            .unwrap();
        release::consider_fixture_image(c, &f.config, &b, image_b).unwrap();
        assert_eq!(
            thala_store::facts::load_release_promotions(c)
                .unwrap()
                .len(),
            1
        );
        release::consider_fixture_image(c, &f.config, &x, image_x).unwrap();
        assert_eq!(
            thala_store::facts::load_release_promotions(c)
                .unwrap()
                .len(),
            2
        );
        c.execute("UPDATE release_promotions SET state='refused'", [])
            .unwrap();
        release::consider_fixture_image_explicit(c, &f.config, &b, image_b).unwrap();
        assert_eq!(
            thala_store::facts::load_release_promotions(c)
                .unwrap()
                .len(),
            3
        );
        c.execute("UPDATE release_promotions SET state='refused'", [])
            .unwrap();
        thala_store::write::record_image_adoption(c, &image_a, &a.release, None).unwrap();
        release::consider_fixture_image(c, &f.config, &b, image_b).unwrap();
        assert_eq!(
            thala_store::facts::load_release_promotions(c)
                .unwrap()
                .len(),
            4
        );
    }

    #[test]
    fn startup_processes_adopt_image_ahead_of_other_requests() {
        use thala_daemon::config::DeploymentKind;
        use thala_domain::{digest::Digest, ids::BuildId};
        let mut f = Fixture::new();
        f.config.deployment = DeploymentKind::Local;
        f.config.managed_release = true;
        let a = f.install("healthy7");
        f.seed(&a);
        let b = f.install("healthy5-b");
        let image_a = BuildId(Digest([1; 32]));
        let image_b = BuildId(Digest([2; 32]));
        let c = f.connection.as_ref().unwrap();
        thala_store::write::record_image_adoption(c, &image_a, &a.release, None).unwrap();
        release::consider_fixture_image(c, &f.config, &b, image_b).unwrap();
        c.execute("UPDATE release_promotions SET state='refused'", [])
            .unwrap();
        f.request(&b);
        thala_store::write::insert_release_request(
            c,
            &ReleaseRequestRecord {
                kind: ReleaseRequestKind::AdoptImage,
                release: None,
                source_path: None,
                expect_source_tree: None,
                approved_sha256: None,
                origin: "fixture".into(),
                requested_seq: Seq(0),
            },
            1,
        )
        .unwrap();
        let program = f.root.path().join("program");
        fs::create_dir_all(program.join("bin")).unwrap();
        fs::create_dir_all(program.join("builtin-release")).unwrap();
        fs::copy(
            f.root.path().join("core-healthy5-b"),
            program.join("bin/thala-core"),
        )
        .unwrap();
        fs::write(
            program.join("builtin-release/manifest.json"),
            serde_json::to_vec(&b).unwrap(),
        )
        .unwrap();
        fs::write(
            program.join("builtin-release/image-build-id"),
            image_b.0.to_string(),
        )
        .unwrap();
        f.config.paths.program_root = program.to_string_lossy().into_owned();
        assert!(!release::current_compatible(&f.config));
        release::startup(&f.config, c).unwrap();
        let promotions = thala_store::facts::load_release_promotions(c).unwrap();
        assert_eq!(promotions.len(), 2);
        assert_eq!(promotions[1].to, b.release);
        let pending = thala_store::facts::load_release_requests(c, true).unwrap();
        assert_eq!(pending.len(), 1);
        assert_eq!(pending[0].kind, ReleaseRequestKind::Promote);
    }

    #[test]
    fn local_managed_restore_readopts_previous_image() {
        use thala_daemon::config::DeploymentKind;
        use thala_domain::{digest::Digest, ids::BuildId};
        let mut f = Fixture::new();
        f.config.deployment = DeploymentKind::Local;
        f.config.managed_release = true;
        let a = f.install("healthy5");
        f.seed(&a);
        let image_a = BuildId(Digest([1; 32]));
        let image_b = BuildId(Digest([2; 32]));
        release::consider_fixture_image(f.connection.as_ref().unwrap(), &f.config, &a, image_a)
            .unwrap();
        let backup = f.root.path().join("before-upgrade.db");
        release::backup_database(Path::new(&f.config.paths.state_db), &backup).unwrap();
        let b = f.install("healthy5-b");
        release::consider_fixture_image(f.connection.as_ref().unwrap(), &f.config, &b, image_b)
            .unwrap();
        assert_eq!(f.drive(PromotionStateKind::Healthy).to, b.release);
        if let Some(mut child) = f.child.take() {
            child.kill().unwrap();
            child.wait().unwrap();
        }
        f.connection.take();
        let database = Path::new(&f.config.paths.state_db);
        release::restore_database(
            database,
            &backup,
            None,
            true,
            "fixture",
            Duration::from_secs(2),
        )
        .unwrap();
        f.connection = Some(thala_store::connection::open_path(database).unwrap());
        let c = f.connection.as_ref().unwrap();
        assert!(!thala_store::facts::load_release_manifests(c)
            .unwrap()
            .iter()
            .any(|m| m.release == b.release));
        assert_eq!(
            fs::read_link(f.root.path().join("releases/current")).unwrap(),
            PathBuf::from(format!("build-{}", b.release.0))
        );
        release::consider_fixture_image(c, &f.config, &a, image_a).unwrap();
        let promotion = f.drive(PromotionStateKind::Healthy);
        assert_eq!(
            (promotion.from, promotion.to),
            (Some(b.release), a.release.clone())
        );
        assert_eq!(
            fs::read_link(f.root.path().join("releases/current")).unwrap(),
            PathBuf::from(format!("build-{}", a.release.0))
        );
    }

    #[test]
    fn s17c_9_image_return_a_b_a_reevaluates_current() {
        use thala_domain::{digest::Digest, ids::BuildId};
        let mut f = Fixture::new();
        f.config.release_health_secs = 120;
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
    fn s17c_9_image_return_a_b_a_reevaluates_current_after_schema_restore() {
        use thala_domain::{digest::Digest, ids::BuildId};
        let mut f = Fixture::new();
        let a = f.install("healthy5");
        f.seed(&a);
        let b = f.install("healthy7");
        let image_a = BuildId(Digest([1; 32]));
        let image_b = BuildId(Digest([2; 32]));
        release::consider_fixture_image(f.connection.as_ref().unwrap(), &f.config, &a, image_a)
            .unwrap();
        thala_store::write::set_dispatch_gate(
            f.connection.as_ref().unwrap(),
            DispatchGateReason::Drain,
            "operator",
            "image upgrade",
            true,
        )
        .unwrap();
        release::consider_fixture_image(f.connection.as_ref().unwrap(), &f.config, &b, image_b)
            .unwrap();
        let healthy = f.drive(PromotionStateKind::Healthy);
        assert_eq!(healthy.to, b.release);
        if let Some(mut child) = f.child.take() {
            child.kill().unwrap();
            child.wait().unwrap();
        }
        f.connection.take();
        let database = Path::new(&f.config.paths.state_db);
        release::restore_database(
            database,
            &f.root.path().join(healthy.backup.unwrap()),
            None,
            true,
            "fixture-operator",
            Duration::from_secs(2),
        )
        .unwrap();
        f.connection = Some(thala_store::connection::open_path(database).unwrap());
        let c = f.connection.as_ref().unwrap();
        assert_eq!(
            c.pragma_query_value(None, "user_version", |r| r.get::<_, u32>(0))
                .unwrap(),
            thala_store::migrate::MIGRATIONS.last().unwrap().0
        );
        assert_eq!(
            thala_store::facts::load_release_promotions(c)
                .unwrap()
                .last()
                .unwrap()
                .state,
            PromotionStateKind::RolledBack
        );
        assert_eq!(
            thala_store::facts::load_image_adoptions(c)
                .unwrap()
                .last()
                .unwrap()
                .1,
            image_a.0.to_string()
        );
        assert_eq!(
            fs::read_link(f.root.path().join("releases/current")).unwrap(),
            PathBuf::from(format!("build-{}", b.release.0))
        );

        // The restored adoption says A, but the on-disk pointer is B6: startup must re-evaluate.
        release::consider_fixture_image(c, &f.config, &a, image_a).unwrap();
        let adopted = f.drive(PromotionStateKind::Healthy);
        assert_eq!(
            (adopted.from, adopted.to),
            (Some(b.release), a.release.clone())
        );
        assert!(adopted.backup.is_none());
        assert!(adopted.backup_sha256.is_none());
        assert_eq!(
            fs::read_link(f.root.path().join("releases/current")).unwrap(),
            PathBuf::from(format!("build-{}", a.release.0))
        );
        let c = f.connection.as_ref().unwrap();
        assert_eq!(
            c.pragma_query_value(None, "user_version", |r| r.get::<_, u32>(0))
                .unwrap(),
            thala_store::migrate::MIGRATIONS.last().unwrap().0
        );
        assert_eq!(
            thala_store::facts::load_image_adoptions(c)
                .unwrap()
                .last()
                .unwrap()
                .1,
            image_a.0.to_string()
        );
        let runtime: serde_json::Value =
            serde_json::from_slice(&fs::read(f.root.path().join("core-runtime.json")).unwrap())
                .unwrap();
        assert_eq!(
            runtime["pid"].as_u64(),
            Some(u64::from(f.child.as_ref().unwrap().id()))
        );
        assert_eq!(
            serde_json::from_value::<Option<BuildId>>(runtime["build"].clone()).unwrap(),
            a.source_tree
        );
    }

    #[test]
    fn c8_d3_automatic_restore_with_periodic_workers_resumes_refresh() {
        restore_with_periodic_workers(true);
    }

    #[test]
    fn s17c_ctl_manual_restore_after_periodic_workers_stop_resumes_refresh() {
        restore_with_periodic_workers(false);
    }

    // A poll is pending while restore/SQLite maintenance prevents a readable snapshot.
    // Each poll owns a fresh connection so it never pins the old DB between observations.
    fn observe_release_promotions(
        database: &Path,
    ) -> Result<Option<(Vec<ReleasePromotionRecord>, u32)>, thala_store::connection::StoreError>
    {
        let observation = (|| {
            let connection = thala_store::connection::open_read_only(database)?;
            // open_read_only already uses the product's BUSY_TIMEOUT_MS. The restore may
            // still be transitioning its journal when that wait expires under host load.
            let records = thala_store::facts::load_release_promotions(&connection)?;
            let version = connection.pragma_query_value(None, "user_version", |row| row.get(0))?;
            Ok((records, version))
        })();
        match observation {
            Err(thala_store::connection::StoreError::MaintenanceInProgress) => Ok(None),
            Err(thala_store::connection::StoreError::Sqlite(rusqlite::Error::SqliteFailure(
                error,
                _,
            ))) if error.code == rusqlite::ErrorCode::DatabaseBusy => Ok(None),
            result => result.map(Some),
        }
    }

    #[test]
    fn c8_d3_automatic_restore_observer_waits_for_sqlite_lock_and_releases_connection() {
        let mut f = Fixture::new();
        f.connection.take();
        let database = Path::new(&f.config.paths.state_db);
        let writer = rusqlite::Connection::open(database).unwrap();
        writer
            .pragma_update(None, "journal_mode", "DELETE")
            .unwrap();
        writer.execute_batch("BEGIN EXCLUSIVE").unwrap();
        assert!(
            observe_release_promotions(database).unwrap().is_none(),
            "an exclusive SQLite writer means the observation is still pending"
        );
        writer.execute_batch("ROLLBACK").unwrap();
        drop(writer);
        assert!(observe_release_promotions(database)
            .unwrap()
            .unwrap()
            .0
            .is_empty());
        let exclusive = thala_store::connection::try_lock_maintenance_exclusive(database)
            .expect("the pending and successful observations must release their shared lock");
        drop(exclusive);
        assert!(
            observe_release_promotions(&f.root.path().join("missing.db")).is_err(),
            "unrelated errors must still fail the observation"
        );
    }

    /// F-REL34 / F-CTL3: use real daemon threads and reopen each reader across DB replacement.
    fn restore_with_periodic_workers(automatic: bool) {
        let mut f = Fixture::new();
        let runtime = super::common::TestRuntime::new().unwrap();
        let paths = f.config.paths.clone();
        f.config = super::common::daemon_config(&runtime).unwrap();
        f.config.core_uid = None;
        f.config.persona_uids.clear();
        f.config.paths.state_dir = paths.state_dir;
        f.config.paths.state_db = paths.state_db;
        f.config.paths.release_root = paths.release_root;
        f.config.paths.release_probe_root = paths.release_probe_root;
        f.config.paths.monitor_endpoint = f
            .root
            .path()
            .join("monitor.sock")
            .to_string_lossy()
            .into_owned();
        f.config.credential_poll_secs = 1;
        f.config.discovery_interval_secs = 1;
        f.config.discovery_concurrency = 3;
        f.config.tick_interval_ms = 10;
        // 還原前每個 tick 都要對約 234 MB 的 debug Core 計算 SHA-256，期限取決於主機速度。
        // 健康逾時必須比還原期限長：Core 連續崩潰的偵測失效時，健康逾時也會觸發還原，
        // 若不拉長，改壞偵測後測試仍會通過。
        f.config.release_health_secs = 600;
        let restore_deadline = Duration::from_secs(180);
        super::common::cli::configure_fake_discovery(
            &runtime,
            &mut f.config,
            &serde_json::json!({
                "codex_login_status": "Logged in using ChatGPT",
                "claude_login_status": "{\"loggedIn\":true}",
                "discovery_log_per_invocation": true,
                "discovery_log_dir": runtime.root.path().join("discovery-argv"),
            }),
        )
        .unwrap();
        let credential_source = Path::new(&f.config.paths.credential_source_dir).join(".codex");
        fs::create_dir_all(&credential_source).unwrap();
        fs::write(credential_source.join("auth.json"), b"fake credential").unwrap();
        fs::set_permissions(f.root.path(), fs::Permissions::from_mode(0o700)).unwrap();
        let old = f.install("healthy5");
        f.seed(&old);
        let candidate = automatic.then(|| f.install("crash7"));
        let backup = f.root.path().join("manual.sqlite");
        release::backup_database(Path::new(&f.config.paths.state_db), &backup).unwrap();
        let mut daemon = super::common::daemon::spawn_daemon(&runtime, &f.config).unwrap();
        let wait_for_refresh = |daemon: &mut Child, phase: &str| {
            let start = Instant::now();
            loop {
                assert!(
                    daemon.try_wait().unwrap().is_none(),
                    "daemon exited: {}",
                    super::common::daemon::stderr_text(daemon)
                );
                let connection =
                    thala_store::connection::open_read_only(Path::new(&f.config.paths.state_db))
                        .unwrap();
                let observed = thala_store::facts::load_runtime_agent_observations(&connection)
                    .unwrap()
                    .0;
                let freshness = thala_store::facts::load_refresh_freshness(&connection).unwrap();
                if !observed.is_empty()
                    && [RefreshKind::AgentDiscovery, RefreshKind::CredentialPoll]
                        .iter()
                        .all(|kind| {
                            freshness.iter().any(|row| {
                                row.kind == *kind
                                    && row.last_ok_unix.is_some()
                                    && row.last_error.is_none()
                            })
                        })
                {
                    break;
                }
                assert!(
                    start.elapsed() < Duration::from_secs(45),
                    "worker refresh did not complete {phase}; observations: {observed:#?}; freshness: {freshness:#?}; fake argv: {:#?}; daemon stderr:\n{}",
                    super::common::discovery::argv_log(&runtime),
                    super::common::daemon::stderr_text(daemon)
                );
                std::thread::sleep(Duration::from_millis(20));
            }
        };
        wait_for_refresh(daemon.child(), "before restore");
        if let Some(candidate) = candidate {
            thala_store::write::set_dispatch_gate(
                f.connection.as_ref().unwrap(),
                DispatchGateReason::Drain,
                "operator",
                "migration",
                true,
            )
            .unwrap();
            f.request(&candidate);
            f.connection.take();
            let start = Instant::now();
            loop {
                assert!(
                    daemon.child().try_wait().unwrap().is_none(),
                    "daemon exited: {}",
                    super::common::daemon::stderr_text(daemon.child())
                );
                // Busy/maintenance is a pending observation within the SAME restore
                // deadline. Every poll drops its reader, including on DatabaseBusy;
                // a leaked product lock still fails with diagnostics instead of being hidden.
                let records = observe_release_promotions(Path::new(&f.config.paths.state_db))
                    .unwrap_or_else(|error| panic!("cannot observe restore: {error}"));
                if records.is_none() {
                    assert!(
                        start.elapsed() < restore_deadline,
                        "restore never became readable (SQLite busy or maintenance):\n{}",
                        super::common::daemon::stderr_text(daemon.child())
                    );
                    std::thread::sleep(Duration::from_millis(20));
                    continue;
                }
                let (records, version) = records.unwrap();
                if records
                    .last()
                    .is_some_and(|p| p.state == PromotionStateKind::RolledBack)
                {
                    assert_eq!(
                        records.last().unwrap().reason.as_deref(),
                        Some("restored_from_backup")
                    );
                    assert_eq!(version, thala_store::migrate::MIGRATIONS.last().unwrap().0);
                    break;
                }
                // observe_release_promotions already released its shared maintenance lock.
                assert!(
                    start.elapsed() < restore_deadline,
                    "restore blocked by worker: {records:?}\n{}",
                    super::common::daemon::stderr_text(daemon.child())
                );
                std::thread::sleep(Duration::from_millis(20));
            }
        } else {
            f.connection.take();
            // A live daemon (including its workers) must still prevent a manual restore.
            assert!(release::restore_database(
                Path::new(&f.config.paths.state_db),
                &backup,
                None,
                true,
                "operator",
                Duration::ZERO
            )
            .is_err());
            drop(daemon);
            release::restore_database(
                Path::new(&f.config.paths.state_db),
                &backup,
                None,
                true,
                "operator",
                Duration::from_secs(5),
            )
            .unwrap();
            daemon = super::common::daemon::spawn_daemon(&runtime, &f.config).unwrap();
        }
        let connection = thala_store::connection::open_checked(
            Path::new(&f.config.paths.state_db),
            &release::daemon_schema_range(),
            true,
        )
        .unwrap();
        for kind in [RefreshKind::AgentDiscovery, RefreshKind::CredentialPoll] {
            thala_store::write::record_refresh_freshness(
                &connection,
                kind,
                0,
                Some("refresh after restore requested"),
            )
            .unwrap();
        }
        drop(connection);
        wait_for_refresh(daemon.child(), "after restore");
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
            f.config.release_health_secs = 120;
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
            let new = f.install(if rollback { "crash7" } else { "healthy7" });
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
                    "restart failed at {point}: {}",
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
                        if rollback {
                            thala_store::migrate::MIGRATIONS.last().unwrap().0
                        } else {
                            thala_store::migrate::fixture_schema_version()
                        }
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
        f.config.release_health_secs = 5;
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
    fn c8_d_new_core_crashloop_with_one_tick_per_process_restores_backup() {
        let mut f = Fixture::new();
        let old = f.install("healthy5");
        f.seed(&old);
        let new = f.install("tickcrash7");
        thala_store::write::set_dispatch_gate(
            f.connection.as_ref().unwrap(),
            DispatchGateReason::Drain,
            "operator",
            "migration",
            true,
        )
        .unwrap();
        f.request(&new);
        let started = Instant::now();
        let mut instances = std::collections::BTreeMap::new();
        let mut verified_backup = None;
        let mut last_progress = Instant::now();
        let mut previous_progress = None;
        loop {
            release::tick(
                &f.config,
                &f.path,
                &mut f.connection,
                &mut f.child,
                "same_uid_opt_in",
                "fixture-runtime",
            )
            .unwrap();
            let promotion =
                thala_store::facts::load_release_promotions(f.connection.as_ref().unwrap())
                    .unwrap()
                    .pop()
                    .unwrap();
            assert_ne!(
                promotion.state,
                PromotionStateKind::Healthy,
                "three ticks from different Core instances must never satisfy health"
            );
            if promotion.state == PromotionStateKind::Switched && verified_backup.is_none() {
                verified_backup = Some((
                    promotion
                        .backup
                        .clone()
                        .expect("migration requires a backup"),
                    promotion
                        .backup_sha256
                        .expect("migration requires a backup digest"),
                ));
            }
            if promotion.state == PromotionStateKind::RolledBack {
                assert_eq!(promotion.reason.as_deref(), Some("restored_from_backup"));
                break;
            }
            if let Ok(bytes) = fs::read(f.root.path().join("core-runtime.json")) {
                let runtime: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
                let pid = runtime["pid"].as_u64().unwrap();
                let seen = instances
                    .entry((pid, runtime["process_start_time"].as_u64().unwrap()))
                    .or_insert(0);
                if f.root.path().join("core-tick.json").exists() {
                    *seen += 1;
                    if *seen >= 2 {
                        // Let the supervisor observe this instance's only tick before it exits.
                        fs::write(
                            f.root.path().join(format!("fixture-tick-exit-{pid}")),
                            b"exit",
                        )
                        .unwrap();
                    }
                }
            }
            let gates =
                thala_store::facts::load_dispatch_gates(f.connection.as_ref().unwrap()).unwrap();
            assert!(gates
                .iter()
                .any(|g| g.reason == DispatchGateReason::ReleaseSwitch && g.closed_seq.is_none()));
            // Backup, migration and three independently verified executables can
            // consume the old 30-second total before the third process even starts.
            // Bound lack of progress between state/process/exit-ack events instead.
            let progress = (
                promotion.state,
                f.child.as_ref().map(Child::id),
                instances.values().filter(|seen| **seen >= 2).count(),
            );
            if previous_progress != Some(progress) {
                last_progress = Instant::now();
                previous_progress = Some(progress);
            }
            assert!(
                last_progress.elapsed() < Duration::from_secs(60)
                    && started.elapsed() < Duration::from_secs(240),
                "crashloop stopped progressing: {promotion:?}; progress={progress:?}; instances={instances:?}; gates={gates:?}"
            );
            std::thread::sleep(Duration::from_millis(20));
        }
        assert!(
            instances.len() >= 3,
            "the crash threshold must observe three different Core instances"
        );
        // VACUUM's snapshot predates BackupWritten, so the restored terminal row has no backup
        // metadata. Verify the backup identity captured before restore against the retained file.
        let (backup, digest) = verified_backup.expect("migration backup was never recorded");
        assert_eq!(
            release::sha256(&f.root.path().join(backup)).unwrap(),
            digest
        );
        assert_eq!(
            f.connection
                .as_ref()
                .unwrap()
                .pragma_query_value(None, "user_version", |r| r.get::<_, u32>(0))
                .unwrap(),
            thala_store::migrate::MIGRATIONS.last().unwrap().0
        );
        assert_eq!(
            fs::read_link(f.root.path().join("releases/current")).unwrap(),
            PathBuf::from(format!("build-{}", old.release.0))
        );
    }
    #[test]
    fn c8_d2_incompatible_manifest_refused_requires_drain() {
        let mut f = Fixture::new();
        let old = f.install("healthy5");
        f.seed(&old);
        let new = f.install("healthy7");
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
        f.config.release_health_secs = 120;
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

    fn rewrite_release_binary(root: &Path, release: &ReleaseId) {
        let directory = root.join(format!("releases/build-{}", release.0));
        let binary = directory.join("thala-core");
        // A live Core keeps the executable inode mapped, so an in-place write returns ETXTBSY.
        // Unlink replaces the directory entry while the old inode continues running.
        fs::set_permissions(&directory, fs::Permissions::from_mode(0o755)).unwrap();
        fs::remove_file(&binary).unwrap();
        fs::write(&binary, b"rewritten candidate").unwrap();
        fs::set_permissions(&binary, fs::Permissions::from_mode(0o555)).unwrap();
        fs::set_permissions(&directory, fs::Permissions::from_mode(0o555)).unwrap();
    }

    #[test]
    fn c8_d_health_window_digest_mismatch_rolls_back() {
        let mut f = Fixture::new();
        f.config.release_health_secs = 120;
        let old = f.install("healthy5");
        f.seed(&old);
        let new = f.install("healthy5-b");
        f.request(&new);
        let start = Instant::now();
        loop {
            release::tick(
                &f.config,
                &f.path,
                &mut f.connection,
                &mut f.child,
                "same_uid_opt_in",
                "fixture-runtime",
            )
            .unwrap();
            let records =
                thala_store::facts::load_release_promotions(f.connection.as_ref().unwrap())
                    .unwrap();
            let state = records.last().map(|record| record.state);
            if state == Some(PromotionStateKind::Switched) && f.child.is_some() {
                break;
            }
            assert!(
                !matches!(
                    state,
                    Some(
                        PromotionStateKind::Refused
                            | PromotionStateKind::RollingBack
                            | PromotionStateKind::RolledBack
                    )
                ),
                "switch did not reach a live candidate: {records:?}"
            );
            assert!(start.elapsed() < Duration::from_secs(180), "{records:?}");
            std::thread::sleep(Duration::from_millis(30));
        }
        rewrite_release_binary(f.root.path(), &new.release);
        let start = Instant::now();
        loop {
            release::tick(
                &f.config,
                &f.path,
                &mut f.connection,
                &mut f.child,
                "same_uid_opt_in",
                "fixture-runtime",
            )
            .expect("candidate verification failure must stay inside the supervisor");
            let records =
                thala_store::facts::load_release_promotions(f.connection.as_ref().unwrap())
                    .unwrap();
            let record = records.last().cloned();
            if record
                .as_ref()
                .is_some_and(|item| item.state == PromotionStateKind::RollingBack)
            {
                let reason = record.unwrap().reason.unwrap_or_default();
                assert!(
                    reason.contains("immutable identity"),
                    "health-window rewrite must persist the digest failure, got {reason}"
                );
                break;
            }
            assert!(
                record
                    .as_ref()
                    .is_none_or(|item| item.state != PromotionStateKind::RolledBack),
                "rolled back before recording the digest failure: {record:?}"
            );
            assert!(start.elapsed() < Duration::from_secs(20), "{record:?}");
            std::thread::sleep(Duration::from_millis(20));
        }
        let rolled = f.drive(PromotionStateKind::RolledBack);
        assert_eq!(rolled.from.as_ref(), Some(&old.release));
        assert_eq!(
            fs::read_link(f.root.path().join("releases/current")).unwrap(),
            PathBuf::from(format!("build-{}", old.release.0))
        );
    }

    #[test]
    fn c8_d_switched_restart_digest_mismatch_rolls_back() {
        restart_digest_mismatch("switched");
    }

    #[test]
    fn c8_d_backed_up_restart_digest_mismatch_rolls_back() {
        restart_digest_mismatch("backed_up");
    }

    fn restart_digest_mismatch(point: &str) {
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
        f.config.release_health_secs = 120;
        fs::set_permissions(f.root.path(), fs::Permissions::from_mode(0o700)).unwrap();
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
        let new = f.install("healthy7");
        let mut daemon = super::common::daemon::spawn_daemon_with_env(
            &runtime,
            &f.config,
            &[
                ("THALA_TEST_RELEASE_PAUSE", point),
                ("THALA_TEST_RELEASE_PAUSE_DIR", pause.to_str().unwrap()),
            ],
        )
        .unwrap();
        let wait_marker = |child: &mut Child, marker: &Path| {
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
        wait_marker(daemon.child(), &f.root.path().join("daemon-ready.json"));
        thala_store::write::set_dispatch_gate(
            f.connection.as_ref().unwrap(),
            DispatchGateReason::Drain,
            "operator",
            "release",
            true,
        )
        .unwrap();
        let config_path = runtime
            .root
            .path()
            .read_dir()
            .unwrap()
            .filter_map(Result::ok)
            .map(|entry| entry.path())
            .find(|path| {
                path.file_name()
                    .unwrap()
                    .to_string_lossy()
                    .starts_with("daemon-test-config-")
            })
            .unwrap();
        let output = Command::new(env!("CARGO_BIN_EXE_thala"))
            .arg("--config")
            .arg(&config_path)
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
        wait_marker(daemon.child(), &pause.join(format!("{point}.reached")));
        daemon.kill().unwrap();
        daemon.wait().unwrap();
        rewrite_release_binary(f.root.path(), &new.release);
        fs::write(pause.join(format!("{point}.continue")), b"continue").unwrap();
        let mut resumed = super::common::daemon::spawn_daemon(&runtime, &f.config).unwrap();
        let start = Instant::now();
        loop {
            assert!(
                resumed.try_wait().unwrap().is_none(),
                "restart exited: {}",
                super::common::daemon::stderr_text(&resumed)
            );
            let connection =
                thala_store::connection::open_read_only(Path::new(&f.config.paths.state_db));
            let Ok(connection) = connection else {
                assert!(
                    start.elapsed() < Duration::from_secs(180),
                    "restart did not converge"
                );
                std::thread::sleep(Duration::from_millis(30));
                continue;
            };
            let records = thala_store::facts::load_release_promotions(&connection).unwrap();
            if records
                .last()
                .is_some_and(|record| record.state == PromotionStateKind::RolledBack)
            {
                assert_eq!(
                    connection
                        .pragma_query_value(None, "user_version", |row| row.get::<_, u32>(0))
                        .unwrap(),
                    thala_store::migrate::MIGRATIONS.last().unwrap().0
                );
                break;
            }
            assert!(
                start.elapsed() < Duration::from_secs(180),
                "{point} digest failure stayed stuck: {records:?}\n{}",
                super::common::daemon::stderr_text(&resumed)
            );
            drop(connection);
            std::thread::sleep(Duration::from_millis(30));
        }
        assert_eq!(
            fs::read_link(f.root.path().join("releases/current")).unwrap(),
            PathBuf::from(format!("build-{}", old.release.0))
        );
    }

    fn core_allow_migration(binary: &Path, config: &Path, promotion: &str, stderr: &Path) -> Child {
        let mut command = Command::new(binary);
        command
            .args([
                "--config",
                config.to_str().unwrap(),
                "--isolation",
                "same_uid_opt_in",
                "--runtime-instance",
                "ri-migration-guard",
                "--allow-migration",
                promotion,
            ])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::from(File::create(stderr).unwrap()));
        command.spawn().unwrap()
    }

    fn wait_child(child: &mut Child, limit: Duration, stderr: &Path) -> std::process::ExitStatus {
        let start = Instant::now();
        loop {
            if let Some(status) = child.try_wait().unwrap() {
                return status;
            }
            assert!(
                start.elapsed() < limit,
                "core still running\n{}",
                fs::read_to_string(stderr).unwrap_or_default()
            );
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    #[test]
    fn c8_d_allow_migration_binds_running_binary_to_promotion_schemas() {
        let mut f = Fixture::new();
        let old = f.install("healthy5");
        f.seed(&old);
        let new = f.install("healthy7");
        let backup = Path::new(&f.config.paths.state_dir).join("backups/migration-guard.sqlite");
        fs::create_dir_all(backup.parent().unwrap()).unwrap();
        fs::write(&backup, b"guard-backup").unwrap();
        let digest = release::sha256(&backup).unwrap();
        thala_store::write::set_dispatch_gate(
            f.connection.as_ref().unwrap(),
            DispatchGateReason::Drain,
            "operator",
            "release",
            true,
        )
        .unwrap();
        thala_store::write::set_dispatch_gate(
            f.connection.as_ref().unwrap(),
            DispatchGateReason::ReleaseSwitch,
            "operator",
            "release",
            true,
        )
        .unwrap();
        let stored = thala_store::write::insert_release_promotion(
            f.connection.as_ref().unwrap(),
            &ReleasePromotionRecord {
                id: PromotionId("promo-bind".into()),
                from: Some(old.release.clone()),
                to: new.release.clone(),
                approved_sha256: new.binary_sha256,
                origin: "fixture".into(),
                state: PromotionStateKind::Requested,
                backup: None,
                backup_sha256: None,
                reason: None,
                requested_seq: Seq(0),
                updated_seq: Seq(0),
            },
        )
        .unwrap();
        f.connection
            .as_ref()
            .unwrap()
            .execute(
                "UPDATE release_promotions
                 SET state = 'switched', backup_path = ?1, backup_sha256 = ?2
                 WHERE promotion_id = ?3",
                rusqlite::params![
                    "backups/migration-guard.sqlite",
                    digest.to_string(),
                    stored.id.0
                ],
            )
            .unwrap();
        f.connection.take();
        let old_binary = f
            .root
            .path()
            .join(format!("releases/build-{}/thala-core", old.release.0));
        let new_binary = f
            .root
            .path()
            .join(format!("releases/build-{}/thala-core", new.release.0));
        let old_stderr = f.root.path().join("old-core.stderr");
        let mut old_core = core_allow_migration(&old_binary, &f.path, "promo-bind", &old_stderr);
        let status = wait_child(&mut old_core, Duration::from_secs(20), &old_stderr);
        assert!(
            !status.success(),
            "schema-6 core must not pass a 6→7 promotion\n{}",
            fs::read_to_string(&old_stderr).unwrap_or_default()
        );
        let version = |path: &Path| {
            let connection = thala_store::connection::open_read_only(path).unwrap();
            connection
                .pragma_query_value(None, "user_version", |row| row.get::<_, u32>(0))
                .unwrap()
        };
        assert_eq!(
            version(Path::new(&f.config.paths.state_db)),
            thala_store::migrate::MIGRATIONS.last().unwrap().0
        );

        let new_stderr = f.root.path().join("new-core.stderr");
        let mut new_core = core_allow_migration(&new_binary, &f.path, "promo-bind", &new_stderr);
        let start = Instant::now();
        loop {
            assert!(
                new_core.try_wait().unwrap().is_none(),
                "schema-7 core exited before migration\n{}",
                fs::read_to_string(&new_stderr).unwrap_or_default()
            );
            if version(Path::new(&f.config.paths.state_db))
                == thala_store::migrate::fixture_schema_version()
            {
                break;
            }
            assert!(start.elapsed() < Duration::from_secs(30));
            std::thread::sleep(Duration::from_millis(30));
        }
        fs::write(
            Path::new(&f.config.paths.state_dir).join("core-stop"),
            b"stop",
        )
        .unwrap();
        let status = wait_child(&mut new_core, Duration::from_secs(20), &new_stderr);
        assert!(
            status.success(),
            "{}",
            fs::read_to_string(&new_stderr).unwrap_or_default()
        );

        fs::remove_file(Path::new(&f.config.paths.state_dir).join("core-stop")).unwrap();
        let replay_stderr = f.root.path().join("replay-core.stderr");
        let mut replay = core_allow_migration(&new_binary, &f.path, "promo-bind", &replay_stderr);
        std::thread::sleep(Duration::from_millis(400));
        assert!(
            replay.try_wait().unwrap().is_none(),
            "idempotent --allow-migration exited\n{}",
            fs::read_to_string(&replay_stderr).unwrap_or_default()
        );
        assert_eq!(
            version(Path::new(&f.config.paths.state_db)),
            thala_store::migrate::fixture_schema_version()
        );
        fs::write(
            Path::new(&f.config.paths.state_dir).join("core-stop"),
            b"stop",
        )
        .unwrap();
        let status = wait_child(&mut replay, Duration::from_secs(20), &replay_stderr);
        assert!(
            status.success(),
            "{}",
            fs::read_to_string(&replay_stderr).unwrap_or_default()
        );
        let connection =
            thala_store::connection::open_read_only(Path::new(&f.config.paths.state_db)).unwrap();
        let state: String = connection
            .query_row(
                "SELECT state FROM release_promotions WHERE promotion_id = 'promo-bind'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(state, "switched");
        assert_eq!(
            version(Path::new(&f.config.paths.state_db)),
            thala_store::migrate::fixture_schema_version()
        );
    }

    fn file_identity(path: &Path) -> (u64, u64) {
        let metadata = fs::metadata(path).unwrap();
        (metadata.ino(), metadata.len())
    }

    fn process_fds(pid: u32) -> Vec<String> {
        let mut found = Vec::new();
        let Ok(entries) = fs::read_dir(format!("/proc/{pid}/fd")) else {
            return found;
        };
        for entry in entries.flatten() {
            if let Ok(target) = fs::read_link(entry.path()) {
                found.push(target.to_string_lossy().into_owned());
            }
        }
        found
    }

    fn holds_maintenance_lock(pid: u32) -> bool {
        process_fds(pid)
            .iter()
            .any(|path| path.contains("state.db.maint"))
    }

    fn descendant_pids(root: u32) -> Vec<u32> {
        let mut parents = Vec::new();
        if let Ok(entries) = fs::read_dir("/proc") {
            for entry in entries.flatten() {
                let Some(pid) = entry
                    .file_name()
                    .to_str()
                    .and_then(|text| text.parse().ok())
                else {
                    continue;
                };
                let Ok(status) = fs::read_to_string(entry.path().join("status")) else {
                    continue;
                };
                let Some(parent) = status.lines().find_map(|line| {
                    line.strip_prefix("PPid:")
                        .and_then(|value| value.trim().parse::<u32>().ok())
                }) else {
                    continue;
                };
                parents.push((pid, parent));
            }
        }
        let mut found = Vec::new();
        let mut frontier = vec![root];
        while let Some(parent) = frontier.pop() {
            for (pid, ppid) in &parents {
                if *ppid == parent {
                    found.push(*pid);
                    frontier.push(*pid);
                }
            }
        }
        found
    }

    fn wait_for_file(path: &Path, child: &mut Child, stderr: &Path) {
        let start = Instant::now();
        while !path.exists() {
            if let Some(status) = child.try_wait().unwrap() {
                panic!(
                    "process exited {status} before {}\n{}",
                    path.display(),
                    fs::read_to_string(stderr).unwrap_or_default()
                );
            }
            assert!(
                start.elapsed() < Duration::from_secs(15),
                "timed out waiting for {}\n{}",
                path.display(),
                fs::read_to_string(stderr).unwrap_or_default()
            );
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    fn wait_until_exit(child: &mut Child, limit: Duration) {
        let start = Instant::now();
        while child.try_wait().unwrap().is_none() {
            assert!(start.elapsed() < limit, "process did not exit");
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    // Subprocess for F-REL34: report what the real store entry reads, without taking a
    // SQLite transaction while paused. No alternate store open path is introduced.
    #[test]
    fn release_store_reader_child() {
        let Some(database) = std::env::var_os("THALA_REL34_DATABASE") else {
            return;
        };
        let connection = if std::env::var("THALA_REL34_ENTRY").unwrap() == "checked" {
            thala_store::connection::open_checked(
                Path::new(&database),
                &thala_daemon::cli::current_schema_range(),
                true,
            )
        } else {
            thala_store::connection::open_read_only(Path::new(&database))
        }
        .unwrap();
        let state: String = connection
            .query_row(
                "SELECT state FROM release_promotions ORDER BY requested_seq DESC LIMIT 1",
                [],
                |row| row.get(0),
            )
            .unwrap();
        let identity = file_identity(Path::new(&database));
        fs::write(
            std::env::var_os("THALA_REL34_RESULT").unwrap(),
            format!("{state}:{}", identity.0),
        )
        .unwrap();
        if let Some(marker) = std::env::var_os("THALA_REL34_IDLE") {
            fs::write(&marker, b"holding without a transaction").unwrap();
            let start = Instant::now();
            while Path::new(&marker).exists() {
                assert!(start.elapsed() < Duration::from_secs(60));
                std::thread::sleep(Duration::from_millis(10));
            }
        }
    }

    struct Reader {
        child: Child,
        marker: PathBuf,
        result: PathBuf,
        stderr: PathBuf,
    }
    impl Reader {
        fn spawn(f: &Fixture, entry: &str, idle: bool) -> Self {
            let marker = f.root.path().join(format!("reader-{entry}-{idle}"));
            let result = marker.with_extension("result");
            let stderr = marker.with_extension("stderr");
            let mut command = Command::new(std::env::current_exe().unwrap());
            command
                .args([
                    "--exact",
                    "lifecycle::release_store_reader_child",
                    "--nocapture",
                ])
                .env("THALA_REL34_DATABASE", &f.config.paths.state_db)
                .env("THALA_REL34_ENTRY", entry)
                .env("THALA_REL34_RESULT", &result)
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::from(File::create(&stderr).unwrap()));
            if idle {
                command.env("THALA_REL34_IDLE", &marker);
            } else {
                fs::write(&marker, b"pause before first SQL").unwrap();
                command.env("THALA_TEST_STORE_OPEN_PAUSE", &marker);
            }
            Self {
                child: command.spawn().unwrap(),
                marker,
                result,
                stderr,
            }
        }
        fn wait(&mut self, idle: bool) {
            let ready = if idle {
                self.marker.clone()
            } else {
                PathBuf::from(format!("{}.entered", self.marker.display()))
            };
            wait_for_file(&ready, &mut self.child, &self.stderr);
        }
        fn finish(&mut self) {
            fs::remove_file(&self.marker).unwrap();
            let status = wait_child(&mut self.child, Duration::from_secs(20), &self.stderr);
            assert!(
                status.success(),
                "{}",
                fs::read_to_string(&self.stderr).unwrap()
            );
        }
    }
    impl Drop for Reader {
        fn drop(&mut self) {
            let _ = fs::remove_file(&self.marker);
            let _ = self.child.kill();
            let _ = self.child.wait();
        }
    }

    struct ResumeRestore(PathBuf);
    impl Drop for ResumeRestore {
        fn drop(&mut self) {
            let _ = fs::write(self.0.join("restore_post_rename.continue"), b"continue");
        }
    }

    fn rolling_back_fixture() -> Fixture {
        let mut f = Fixture::new();
        let old = f.install("healthy5");
        f.seed(&old);
        let new = f.install("crash7");
        thala_store::write::set_dispatch_gate(
            f.connection.as_ref().unwrap(),
            DispatchGateReason::Drain,
            "fixture",
            "migration",
            true,
        )
        .unwrap();
        f.request(&new);
        f.drive(PromotionStateKind::RollingBack);
        assert_eq!(
            f.connection
                .as_ref()
                .unwrap()
                .pragma_query_value(None, "user_version", |row| row.get::<_, u32>(0))
                .unwrap(),
            thala_store::migrate::fixture_schema_version()
        );
        // Make the byte comparison independent of the last normal writer closing its WAL.
        f.connection
            .as_ref()
            .unwrap()
            .execute_batch("PRAGMA wal_checkpoint(TRUNCATE)")
            .unwrap();
        f
    }

    fn assert_restored(f: &Fixture, promotion: &ReleasePromotionRecord) {
        let connection = f.connection.as_ref().unwrap();
        assert_eq!(promotion.state, PromotionStateKind::RolledBack);
        assert_eq!(promotion.reason.as_deref(), Some("restored_from_backup"));
        assert_eq!(
            connection
                .pragma_query_value(None, "user_version", |row| row.get::<_, u32>(0))
                .unwrap(),
            thala_store::migrate::MIGRATIONS.last().unwrap().0
        );
        assert_eq!(
            fs::read_link(f.root.path().join("releases/current")).unwrap(),
            PathBuf::from(format!("build-{}", promotion.from.as_ref().unwrap().0))
        );
        assert!(!thala_store::facts::load_dispatch_gates(connection)
            .unwrap()
            .iter()
            .any(|gate| gate.reason == DispatchGateReason::ReleaseSwitch
                && gate.closed_seq.is_none()));
        assert_eq!(
            thala_store::facts::load_release_promotions(connection)
                .unwrap()
                .len(),
            1
        );
    }

    /// F-REL34(a): either entry losing its pre-open shared lock must make this fail.
    /// The actual automatic rollback must time out at 30s without touching the database.
    #[test]
    fn c8_d3_restore_maintenance_lock_blocks_open_before_first_access_automatic() {
        for entry in ["readonly", "checked"] {
            let mut f = rolling_back_fixture();
            let mut reader = Reader::spawn(&f, entry, false);
            reader.wait(false);
            let database_path = PathBuf::from(&f.config.paths.state_db);
            let database = database_path.as_path();
            let before = file_identity(database);
            let bytes = fs::read(database).unwrap();
            let wal = database.with_file_name("state.db-wal");
            let wal_before = fs::read(&wal).ok();
            let start = Instant::now();
            release::tick(
                &f.config,
                &f.path,
                &mut f.connection,
                &mut f.child,
                "same_uid_opt_in",
                "fixture-runtime",
            )
            .unwrap();
            assert!(
                start.elapsed() >= Duration::from_secs(30),
                "automatic restore did not wait for the shared lock"
            );
            assert_eq!(file_identity(database), before);
            assert_eq!(fs::read(database).unwrap(), bytes);
            assert_eq!(fs::read(&wal).ok(), wal_before);
            let promotions =
                thala_store::facts::load_release_promotions(f.connection.as_ref().unwrap())
                    .unwrap();
            assert_eq!(
                promotions.last().unwrap().state,
                PromotionStateKind::RollingBack
            );
            assert!(!f.root.path().join("state.db.restore-tmp").exists());
            reader.finish();
            assert_eq!(
                fs::read_to_string(&reader.result).unwrap(),
                format!("rolling_back:{}", before.0)
            );
            let restored = f.drive(PromotionStateKind::RolledBack);
            assert_restored(&f, &restored);
            assert_ne!(file_identity(database).0, before.0);
        }
    }

    /// F-REL34(b): even an idle connection without a SQLite transaction blocks restore.
    #[test]
    fn c8_d3_restore_maintenance_lock_waits_for_idle_reader_automatic() {
        let mut f = rolling_back_fixture();
        let mut reader = Reader::spawn(&f, "readonly", true);
        reader.wait(true);
        let marker = reader.marker.clone();
        let release_reader = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_secs(10));
            fs::remove_file(marker).unwrap();
        });
        let start = Instant::now();
        let restored = f.drive(PromotionStateKind::RolledBack);
        release_reader.join().unwrap();
        wait_until_exit(&mut reader.child, Duration::from_secs(20));
        assert!(start.elapsed() >= Duration::from_secs(10));
        assert!(reader.child.wait().unwrap().success());
        assert!(fs::read_to_string(&reader.result)
            .unwrap()
            .starts_with("rolling_back:"));
        assert_restored(&f, &restored);
    }

    /// F-REL34: both open entries pause before the first SQL, a restore killed after rename
    /// leaves only the new inode, and wrapper or job processes do not inherit the maintenance lock.
    #[test]
    fn c8_d3_restore_maintenance_lock_blocks_open_before_first_access() {
        let _serial = super::RELEASE_TESTS
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let root = tempfile::tempdir().unwrap();
        let r = root.path().to_str().unwrap();
        let config: DaemonConfig = serde_json::from_value(serde_json::json!({"paths":{"state_dir":r,"state_db":format!("{r}/state.db"),"runtime_root":format!("{r}/runtime"),"worktree_root":format!("{r}/worktrees"),"isolation_root":format!("{r}/isolation"),"job_home_root":format!("{r}/homes"),"skill_mount_root":format!("{r}/skill-mounts"),"skills_root":format!("{r}/skills"),"skill_cache_root":format!("{r}/skill-cache"),"credential_source_home":r,"monitor_endpoint":format!("{r}/missing-monitor.sock"),"release_root":format!("{r}/releases"),"release_probe_root":format!("{r}/claim/release-probe")},"repo_dir":r,"harness_tables":[],"persona_uids":{},"core_uid":null,"same_uid_execution_enabled":true,"discovery_concurrency":1,"launch_quota_max_age_secs":3600,"job_timeout_secs":{},"gate_timeout_secs":1,"straggler_grace_secs":1,"kill_grace_secs":1,"retention_secs":1,"tick_interval_ms":25,"worktree_capacity":1,"job_git_identity":["Fixture","fixture@example.invalid"],"powershell_bin":"pwsh","inherited_env":{},"toolchain_executables":{},"release_health_secs":120})).unwrap();
        fs::create_dir_all(&config.paths.runtime_root).unwrap();
        fs::create_dir_all(&config.paths.worktree_root).unwrap();
        let config_path = root.path().join("daemon.json");
        fs::write(&config_path, serde_json::to_vec(&config).unwrap()).unwrap();
        let database = Path::new(&config.paths.state_db);
        drop(thala_store::connection::open_path(database).unwrap());
        let backup = root.path().join("backup.sqlite");
        release::backup_database(database, &backup).unwrap();
        let doctor_marker = root.path().join("doctor-open");
        let cancel_marker = root.path().join("cancel-open");
        fs::write(&doctor_marker, b"hold").unwrap();
        fs::write(&cancel_marker, b"hold").unwrap();
        let doctor_stderr = root.path().join("doctor.stderr");
        let cancel_stderr = root.path().join("cancel.stderr");
        let mut doctor = Command::new(env!("CARGO_BIN_EXE_thala"))
            .args(["--config", config_path.to_str().unwrap(), "doctor"])
            .env("THALA_TEST_STORE_OPEN_PAUSE", &doctor_marker)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::from(File::create(&doctor_stderr).unwrap()))
            .spawn()
            .unwrap();
        let mut cancel = Command::new(env!("CARGO_BIN_EXE_thala"))
            .args([
                "--config",
                config_path.to_str().unwrap(),
                "cancel",
                "fixture-claim",
                "--reason",
                "release-lock",
            ])
            .env("THALA_TEST_STORE_OPEN_PAUSE", &cancel_marker)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::from(File::create(&cancel_stderr).unwrap()))
            .spawn()
            .unwrap();
        wait_for_file(
            &PathBuf::from(format!("{}.entered", doctor_marker.display())),
            &mut doctor,
            &doctor_stderr,
        );
        wait_for_file(
            &PathBuf::from(format!("{}.entered", cancel_marker.display())),
            &mut cancel,
            &cancel_stderr,
        );
        let before = file_identity(database);
        let bytes = fs::read(database).unwrap();
        let blocked = release::restore_database(
            database,
            &backup,
            None,
            true,
            "fixture",
            Duration::from_secs(2),
        )
        .unwrap_err();
        assert!(
            blocked.to_string().contains("維護"),
            "open-before-sql must hold the maintenance lock, got {blocked}"
        );
        assert_eq!(file_identity(database), before);
        assert_eq!(fs::read(database).unwrap(), bytes);
        assert!(!root.path().join("state.db.restore-tmp").exists());
        fs::remove_file(&doctor_marker).unwrap();
        fs::remove_file(&cancel_marker).unwrap();
        wait_until_exit(&mut doctor, Duration::from_secs(20));
        wait_until_exit(&mut cancel, Duration::from_secs(20));
        release::restore_database(
            database,
            &backup,
            None,
            true,
            "fixture",
            Duration::from_secs(5),
        )
        .unwrap();

        // F-REL34(c) uses the same complete 5→6 promotion as (a)/(b), including the
        // daemon supervisor's connection drain and automatic Core restore entry.
        drop(_serial);
        let mut f = rolling_back_fixture();
        let database = PathBuf::from(&f.config.paths.state_db);
        let previous = file_identity(&database);
        let pause = f.root.path().join("pause");
        fs::create_dir(&pause).unwrap();
        let mut config = f.config.clone();
        config.inherited_env.insert(
            "THALA_TEST_RELEASE_PAUSE".into(),
            "restore_post_rename".into(),
        );
        config.inherited_env.insert(
            "THALA_TEST_RELEASE_PAUSE_DIR".into(),
            pause.to_string_lossy().into_owned(),
        );
        let path = f.path.clone();
        let result = f.root.path().join("after-rename.result");
        let stderr = f.root.path().join("after-rename.stderr");
        let renamed = std::thread::scope(|scope| {
            let connection = &mut f.connection;
            let core = &mut f.child;
            let worker = scope.spawn(move || {
                release::tick(
                    &config,
                    &path,
                    connection,
                    core,
                    "same_uid_opt_in",
                    "fixture-runtime",
                )
            });
            let _resume_on_failure = ResumeRestore(pause.clone());
            let start = Instant::now();
            while !pause.join("restore_post_rename.reached").exists() {
                assert!(
                    !worker.is_finished(),
                    "automatic restore ended before rename"
                );
                assert!(start.elapsed() < Duration::from_secs(60));
                std::thread::sleep(Duration::from_millis(10));
            }
            let renamed = file_identity(&database);
            assert_ne!(
                renamed.0, previous.0,
                "rename must replace the database inode"
            );
            let temporary = f.root.path().join("state.db.restore-tmp");
            assert!(
                !temporary.exists(),
                "restore-tmp must have become the live DB"
            );
            let mut reader = Command::new(std::env::current_exe().unwrap())
                .args([
                    "--exact",
                    "lifecycle::release_store_reader_child",
                    "--nocapture",
                ])
                .env("THALA_REL34_DATABASE", &database)
                .env("THALA_REL34_ENTRY", "readonly")
                .env("THALA_REL34_RESULT", &result)
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::from(File::create(&stderr).unwrap()))
                .spawn()
                .unwrap();
            let start = Instant::now();
            // Seeing the lock fd proves the CLI is inside the shared-lock acquisition,
            // before it can open either database inode. A sleep alone cannot prove that.
            while !holds_maintenance_lock(reader.id()) {
                assert!(reader.try_wait().unwrap().is_none());
                assert!(start.elapsed() < Duration::from_secs(3));
                std::thread::sleep(Duration::from_millis(10));
            }
            assert!(
                !result.exists(),
                "reader bypassed the exclusive maintenance lock"
            );
            let restores: Vec<_> = descendant_pids(std::process::id())
                .into_iter()
                .filter(|pid| {
                    fs::read(format!("/proc/{pid}/cmdline")).is_ok_and(|argv| {
                        let text = String::from_utf8_lossy(&argv);
                        text.contains("--restore-from")
                            && text.contains(database.parent().unwrap().to_str().unwrap())
                    })
                })
                .collect();
            assert_eq!(
                restores.len(),
                1,
                "must identify the automatic restore child"
            );
            assert!(Command::new("/bin/kill")
                .args(["-KILL", &restores[0].to_string()])
                .status()
                .unwrap()
                .success());
            worker.join().unwrap().unwrap();
            let status = wait_child(&mut reader, Duration::from_secs(15), &stderr);
            assert!(status.success(), "{}", fs::read_to_string(&stderr).unwrap());
            assert_eq!(
                fs::read_to_string(&result).unwrap(),
                format!("rolled_back:{}", renamed.0)
            );
            renamed
        });
        assert_eq!(file_identity(&database), renamed);
        let restored = f.drive(PromotionStateKind::RolledBack);
        assert_restored(&f, &restored);
        assert_eq!(
            file_identity(&database),
            renamed,
            "replay must not restore a second time"
        );
        assert_eq!(
            thala_store::facts::load_release_promotions(f.connection.as_ref().unwrap())
                .unwrap()
                .len(),
            1
        );

        let (runtime, mut config, connection, job) =
            super::common::launch_recovery::ready_launch_fixture();
        config
            .inherited_env
            .insert("THALA_FAKE_CHILD".into(), "30".into());
        let job_release = runtime.root.path().join("release-lock-job");
        config.inherited_env.insert(
            "THALA_FAKE_CHILD_RELEASE_FILE".into(),
            job_release.to_string_lossy().into_owned(),
        );
        let instance = thala_store::write::record_runtime_instance(
            &connection,
            thala_domain::job::RuntimeInstanceSource::Injected,
            "ri-rel34-lock",
            1_800_000_000,
        )
        .unwrap();
        assert!(
            holds_maintenance_lock(std::process::id()),
            "the test process must hold state.db.maint or the inheritance check is invalid"
        );
        let mut wrappers = super::common::core_loop::launch_fake_ready_job(
            &config,
            &connection,
            &instance.runtime_instance_id,
            &job,
        )
        .unwrap();
        assert!(!wrappers.is_empty(), "wrapper was not spawned");
        let mut sleeper = Command::new("/bin/sleep").arg("30").spawn().unwrap();
        let start = Instant::now();
        let wrapper_pid = wrappers[0].id();
        let descendants = loop {
            assert!(
                wrappers[0].try_wait().unwrap().is_none(),
                "wrapper exited before the maintenance-lock scan"
            );
            let descendants = descendant_pids(wrapper_pid);
            if !descendants.is_empty() || start.elapsed() > Duration::from_secs(3) {
                break descendants;
            }
            std::thread::sleep(Duration::from_millis(20));
        };
        assert!(
            wrappers[0].try_wait().unwrap().is_none(),
            "wrapper exited before the maintenance-lock scan"
        );
        assert!(
            !descendants.is_empty(),
            "job process was not observed under the wrapper"
        );
        assert!(
            !holds_maintenance_lock(wrapper_pid),
            "wrapper inherited state.db.maint: {:?}",
            process_fds(wrapper_pid)
        );
        for pid in &descendants {
            assert!(
                !holds_maintenance_lock(*pid),
                "job descendant {pid} inherited state.db.maint: {:?}",
                process_fds(*pid)
            );
        }
        assert!(
            !holds_maintenance_lock(sleeper.id()),
            "CLOEXEC control child inherited state.db.maint: {:?}",
            process_fds(sleeper.id())
        );
        drop(connection);
        let lock = thala_store::connection::try_lock_maintenance_exclusive(Path::new(
            &config.paths.state_db,
        ))
        .expect(
            "live wrapper/job must not retain a maintenance lock after the daemon closes its DB",
        );
        drop(lock);
        let _ = sleeper.kill();
        let _ = sleeper.wait();
        fs::write(job_release, b"finish after lock assertions").unwrap();
        for wrapper in &mut wrappers {
            wait_until_exit(wrapper, Duration::from_secs(20));
            assert!(wrapper.wait().unwrap().success());
        }
        drop(runtime);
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
        protocol: thala_domain::projection::MonitorProtocolVersion(3),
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
            protocol: thala_domain::projection::MonitorProtocolVersion(3),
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
