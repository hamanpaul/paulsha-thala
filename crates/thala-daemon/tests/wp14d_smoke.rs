//! Exercise the private host engine with a virtual monotonic clock and costly queries.
#![cfg(all(unix, feature = "test-support"))]
#![allow(dead_code)]
use thala_daemon::config;
use thala_daemon::platform;

mod cli {
    #[derive(Debug)]
    pub(crate) enum CliError {
        Store,
        IoAt { stage: &'static str, detail: String },
    }
}
#[path = "."]
mod cli_m4 {
    #[path = "../src/cli_m4/retire_inventory.rs"]
    pub(crate) mod retire_inventory;
}

#[path = "."]
mod installer {
    use thala_daemon::installer::{InstallTargetPort, InstallerError, LegacyAdapterPort};
    use thala_domain::{
        release::VolumeSetKey,
        replacement_fence::{InstallProgressRecord, LegacyScanRecord},
    };
    #[path = "../src/installer/fixture.rs"]
    mod fixture;
    #[path = "../src/installer/rooted.rs"]
    mod rooted;
    use fixture::*;
    use thala_daemon::installer::{
        cortex_disable, cortex_disable_exec, cortex_freeze, cortex_git, cortex_git_exec,
        cortex_inventory, cortex_rehearse, cortex_removal, cortex_removal_exec, cortex_writers,
    };
    #[path = "../src/installer/cortex.rs"]
    mod cortex;
    use thala_daemon::installer::retire;
    #[path = "../src/installer/replacement_journal.rs"]
    mod replacement_journal;
    #[path = "../src/installer/retire_exec.rs"]
    mod retire_exec;
    #[path = "../src/installer/retire_ports.rs"]
    mod retire_ports;
    #[path = "../src/installer/retire_stage.rs"]
    mod retire_stage;
    use thala_daemon::installer::direct_target;
    use thala_daemon::installer::post_install;
    #[path = "../src/installer/host.rs"]
    mod host;
    use host::*;
    use std::{cell::Cell, time::Duration};
    thread_local! { static CLOCK: Cell<Duration> = const { Cell::new(Duration::ZERO) }; }
    fn now() -> Duration {
        CLOCK.get()
    }
    fn sleep(d: Duration) {
        CLOCK.set(CLOCK.get() + d);
    }
    struct Target {
        calls: Cell<u32>,
        late_done: bool,
    }
    impl InstallTargetPort for Target {
        fn install(&self, _: &InstallProgressRecord) -> Result<VolumeSetKey, InstallerError> {
            unreachable!()
        }
        fn seed_repo(&self) -> Result<(), InstallerError> {
            unreachable!()
        }
        fn initialize_clean_state(&self) -> Result<(), InstallerError> {
            unreachable!()
        }
        fn doctor_clean(&self) -> Result<bool, InstallerError> {
            unreachable!()
        }
        fn health(&self) -> Result<bool, InstallerError> {
            unreachable!()
        }
        fn submit_smoke(&self, _: &InstallProgressRecord) -> Result<(), InstallerError> {
            Ok(())
        }
        fn smoke_done(&self, _: &InstallProgressRecord) -> Result<bool, InstallerError> {
            self.calls.set(self.calls.get() + 1);
            sleep(Duration::from_secs(
                if self.calls.get() == 1 || self.late_done {
                    900
                } else {
                    899
                },
            ));
            Ok(self.late_done && self.calls.get() >= 2)
        }
        fn enable_intake(&self) -> Result<(), InstallerError> {
            panic!("timeout must keep intake closed")
        }
    }
    #[test]
    fn c9_j11_smoke_deadline_counts_query_time_and_preserves_submission() {
        for late_done in [false, true] {
            CLOCK.set(Duration::ZERO);
            let root = tempfile::tempdir().unwrap();
            let legacy_root = root.path().join("legacy");
            fixture_init(&legacy_root).unwrap();
            let legacy = FixtureLegacy::open(&legacy_root).unwrap();
            let target = Target {
                calls: Cell::new(0),
                late_done,
            };
            let state = root.path().join("installer");
            let mut diagnostic = Vec::new();
            let mut engine = Engine {
                state: state.clone(),
                formal: None,
                post_install: None,
                legacy_identity: Some(
                    rooted::Root::open(&legacy_root)
                        .unwrap()
                        .identity(&legacy_root)
                        .unwrap(),
                ),
                legacy_root: Some(legacy_root),
                legacy: &legacy,
                target: &target,
                sleep,
                now,
                kill_seq: None,
                kill_point: None,
                out: Box::new(&mut diagnostic),
            };
            let mut run = fresh_run();
            run.step = InstallerStepKind::ProductionSmoke;
            run.target = engine.legacy_identity.clone();
            run.install_progress = Some(InstallProgressRecord {
                installer_run_label: "wp14d".into(),
                volume_set_key: Some(VolumeSetKey("wp14d".into())),
                container_started: true,
                repo_seeded: true,
                healthy: true,
                smoke_claim: Some(ClaimId("smoke-wp14d".into())),
                smoke_submitted: false,
                smoke_done: false,
                deployment_sha256: None,
                db_identity: None,
                smoke_submit_sha256: None,
                post_install: None,
                handoff_marker_sha256: None,
            });
            let stopped = engine.drive(run).unwrap();
            drop(engine);
            let diagnostic = String::from_utf8(diagnostic).unwrap();
            assert!(diagnostic.contains("Thala smoke"), "{diagnostic}");
            assert!(!diagnostic.contains("legacy adapter"), "{diagnostic}");
            assert_eq!(stopped.stopped, Some(InstallerStopReason::SmokeFailed));
            let progress = stopped.install_progress.unwrap();
            assert!(progress.smoke_submitted && !progress.smoke_done);
            assert_eq!(
                target.calls.get(),
                2,
                "query time must count against the 1800s deadline"
            );
            let journal: InstallerRunRecord = read_json(&state.join("journal.json")).unwrap();
            assert!(journal.install_progress.unwrap().smoke_submitted);
        }
    }
    struct TimeoutTarget<'a> {
        inner: &'a host::CtlTarget,
        query_timeout: Duration,
    }
    impl InstallTargetPort for TimeoutTarget<'_> {
        fn install(&self, p: &InstallProgressRecord) -> Result<VolumeSetKey, InstallerError> {
            self.inner.install(p)
        }
        fn seed_repo(&self) -> Result<(), InstallerError> {
            self.inner.seed_repo()
        }
        fn initialize_clean_state(&self) -> Result<(), InstallerError> {
            self.inner.initialize_clean_state()
        }
        fn doctor_clean(&self) -> Result<bool, InstallerError> {
            self.inner.doctor_clean()
        }
        fn health(&self) -> Result<bool, InstallerError> {
            self.inner.health()
        }
        fn submit_smoke(&self, p: &InstallProgressRecord) -> Result<(), InstallerError> {
            self.inner.submit_smoke(p)
        }
        fn submit_smoke_timeout(
            &self,
            p: &InstallProgressRecord,
            remaining: Duration,
        ) -> Result<(), InstallerError> {
            self.inner
                .submit_smoke_timeout(p, remaining.min(self.query_timeout))
        }
        fn smoke_done(&self, p: &InstallProgressRecord) -> Result<bool, InstallerError> {
            self.inner.smoke_done(p)
        }
        fn smoke_done_timeout(
            &self,
            p: &InstallProgressRecord,
            remaining: Duration,
        ) -> Result<bool, InstallerError> {
            self.inner
                .smoke_done_timeout(p, remaining.min(self.query_timeout))
        }
        fn enable_intake(&self) -> Result<(), InstallerError> {
            self.inner.enable_intake()
        }
    }

    #[test]
    fn c9_j11_smoke_unresponsive_query_terminates_and_records_smoke_failed() {
        let root = tempfile::tempdir().unwrap();
        let legacy_root = root.path().join("legacy");
        fixture_init(&legacy_root).unwrap();
        let legacy = FixtureLegacy::open(&legacy_root).unwrap();
        let ctl = root.path().join("ctl");
        std::fs::write(
            &ctl,
            "#!/bin/sh\nif [ \"$1\" = \"exec\" ] && [ \"$2\" = \"submit\" ]; then exit 0; fi\nexec sleep 30\n",
        )
        .unwrap();
        std::fs::set_permissions(&ctl, std::os::unix::fs::PermissionsExt::from_mode(0o700))
            .unwrap();
        let state = root.path().join("installer");
        let raw_target = host::CtlTarget::from_environment(
            &state,
            &[("THALA_CTL".to_string(), ctl.to_str().unwrap().to_string())]
                .into_iter()
                .collect(),
        )
        .unwrap();
        let target = TimeoutTarget {
            inner: &raw_target,
            query_timeout: Duration::from_millis(50),
        };
        let mut diagnostic = Vec::new();
        CLOCK.set(Duration::ZERO);
        let mut engine = Engine {
            state: state.clone(),
            formal: None,
            post_install: None,
            legacy_identity: Some(
                rooted::Root::open(&legacy_root)
                    .unwrap()
                    .identity(&legacy_root)
                    .unwrap(),
            ),
            legacy_root: Some(legacy_root),
            legacy: &legacy,
            target: &target,
            sleep,
            now,
            kill_seq: None,
            kill_point: None,
            out: Box::new(&mut diagnostic),
        };
        let mut run = fresh_run();
        run.step = InstallerStepKind::ProductionSmoke;
        run.target = engine.legacy_identity.clone();
        run.install_progress = Some(InstallProgressRecord {
            installer_run_label: "wp14d".into(),
            volume_set_key: Some(VolumeSetKey("wp14d".into())),
            container_started: true,
            repo_seeded: true,
            healthy: true,
            smoke_claim: Some(ClaimId("smoke-wp14d".into())),
            smoke_submitted: false,
            smoke_done: false,
            deployment_sha256: None,
            db_identity: None,
            smoke_submit_sha256: None,
            post_install: None,
            handoff_marker_sha256: None,
        });
        let stopped = engine.drive(run).unwrap();
        drop(engine);
        let diagnostic = String::from_utf8(diagnostic).unwrap();
        assert!(diagnostic.contains("Thala smoke"), "{diagnostic}");
        assert_eq!(stopped.stopped, Some(InstallerStopReason::SmokeFailed));
        let progress = stopped.install_progress.unwrap();
        assert!(
            progress.smoke_submitted,
            "smoke submission must be preserved"
        );
        assert!(!progress.smoke_done);
        let journal: InstallerRunRecord = read_json(&state.join("journal.json")).unwrap();
        assert!(journal.install_progress.unwrap().smoke_submitted);
    }

    /// Submission that outlives the 1800s deadline (virtual clock) is SmokeFailed and never polls.
    struct SlowSubmit {
        polls: Cell<u32>,
        seen_timeout: Cell<Option<Duration>>,
    }
    impl InstallTargetPort for SlowSubmit {
        fn install(&self, _: &InstallProgressRecord) -> Result<VolumeSetKey, InstallerError> {
            unreachable!()
        }
        fn seed_repo(&self) -> Result<(), InstallerError> {
            unreachable!()
        }
        fn initialize_clean_state(&self) -> Result<(), InstallerError> {
            unreachable!()
        }
        fn doctor_clean(&self) -> Result<bool, InstallerError> {
            unreachable!()
        }
        fn health(&self) -> Result<bool, InstallerError> {
            unreachable!()
        }
        fn submit_smoke(&self, _: &InstallProgressRecord) -> Result<(), InstallerError> {
            sleep(Duration::from_secs(1900));
            Ok(())
        }
        fn submit_smoke_timeout(
            &self,
            p: &InstallProgressRecord,
            remaining: Duration,
        ) -> Result<(), InstallerError> {
            self.seen_timeout.set(Some(remaining));
            self.submit_smoke(p)
        }
        fn smoke_done(&self, _: &InstallProgressRecord) -> Result<bool, InstallerError> {
            self.polls.set(self.polls.get() + 1);
            Ok(true)
        }
        fn enable_intake(&self) -> Result<(), InstallerError> {
            panic!("timeout must keep intake closed")
        }
    }

    #[test]
    fn c9_j11_smoke_submit_counts_against_deadline_and_records_smoke_failed() {
        CLOCK.set(Duration::ZERO);
        let root = tempfile::tempdir().unwrap();
        let legacy_root = root.path().join("legacy");
        fixture_init(&legacy_root).unwrap();
        let legacy = FixtureLegacy::open(&legacy_root).unwrap();
        let target = SlowSubmit {
            polls: Cell::new(0),
            seen_timeout: Cell::new(None),
        };
        let state = root.path().join("installer");
        let mut diagnostic = Vec::new();
        let mut engine = Engine {
            state: state.clone(),
            formal: None,
            post_install: None,
            legacy_identity: Some(
                rooted::Root::open(&legacy_root)
                    .unwrap()
                    .identity(&legacy_root)
                    .unwrap(),
            ),
            legacy_root: Some(legacy_root),
            legacy: &legacy,
            target: &target,
            sleep,
            now,
            kill_seq: None,
            kill_point: None,
            out: Box::new(&mut diagnostic),
        };
        let mut run = fresh_run();
        run.step = InstallerStepKind::ProductionSmoke;
        run.target = engine.legacy_identity.clone();
        run.install_progress = Some(InstallProgressRecord {
            installer_run_label: "wp14d".into(),
            volume_set_key: Some(VolumeSetKey("wp14d".into())),
            container_started: true,
            repo_seeded: true,
            healthy: true,
            smoke_claim: Some(ClaimId("smoke-wp14d".into())),
            smoke_submitted: false,
            smoke_done: false,
            deployment_sha256: None,
            db_identity: None,
            smoke_submit_sha256: None,
            post_install: None,
            handoff_marker_sha256: None,
        });
        let stopped = engine.drive(run).unwrap();
        drop(engine);
        assert_eq!(
            target.seen_timeout.get(),
            Some(Duration::from_secs(1800)),
            "submission must receive the full remaining deadline"
        );
        assert_eq!(stopped.stopped, Some(InstallerStopReason::SmokeFailed));
        assert_eq!(target.polls.get(), 0, "no poll after the deadline expired");
        let progress = stopped.install_progress.unwrap();
        assert!(progress.smoke_submitted && !progress.smoke_done);
        assert_eq!(progress.smoke_claim, Some(ClaimId("smoke-wp14d".into())));
        let diagnostic = String::from_utf8(diagnostic).unwrap();
        assert!(diagnostic.contains("Thala smoke"), "{diagnostic}");
    }

    #[test]
    fn c9_j11_smoke_blocked_submit_process_is_terminated_and_records_smoke_failed() {
        let root = tempfile::tempdir().unwrap();
        let legacy_root = root.path().join("legacy");
        fixture_init(&legacy_root).unwrap();
        let legacy = FixtureLegacy::open(&legacy_root).unwrap();
        let ctl = root.path().join("ctl");
        std::fs::write(&ctl, "#!/bin/sh\nexec sleep 30\n").unwrap();
        std::fs::set_permissions(&ctl, std::os::unix::fs::PermissionsExt::from_mode(0o700))
            .unwrap();
        let state = root.path().join("installer");
        let raw_target = host::CtlTarget::from_environment(
            &state,
            &[("THALA_CTL".to_string(), ctl.to_str().unwrap().to_string())]
                .into_iter()
                .collect(),
        )
        .unwrap();
        let target = TimeoutTarget {
            inner: &raw_target,
            query_timeout: Duration::from_millis(50),
        };
        let mut diagnostic = Vec::new();
        CLOCK.set(Duration::ZERO);
        let mut engine = Engine {
            state: state.clone(),
            formal: None,
            post_install: None,
            legacy_identity: Some(
                rooted::Root::open(&legacy_root)
                    .unwrap()
                    .identity(&legacy_root)
                    .unwrap(),
            ),
            legacy_root: Some(legacy_root),
            legacy: &legacy,
            target: &target,
            sleep,
            now,
            kill_seq: None,
            kill_point: None,
            out: Box::new(&mut diagnostic),
        };
        let mut run = fresh_run();
        run.step = InstallerStepKind::ProductionSmoke;
        run.target = engine.legacy_identity.clone();
        run.install_progress = Some(InstallProgressRecord {
            installer_run_label: "wp14d".into(),
            volume_set_key: Some(VolumeSetKey("wp14d".into())),
            container_started: true,
            repo_seeded: true,
            healthy: true,
            smoke_claim: Some(ClaimId("smoke-wp14d".into())),
            smoke_submitted: false,
            smoke_done: false,
            deployment_sha256: None,
            db_identity: None,
            smoke_submit_sha256: None,
            post_install: None,
            handoff_marker_sha256: None,
        });
        let start = std::time::Instant::now();
        let stopped = engine.drive(run).unwrap();
        drop(engine);
        assert!(
            start.elapsed() < Duration::from_secs(10),
            "blocked submit must be bounded: {:?}",
            start.elapsed()
        );
        assert_eq!(stopped.stopped, Some(InstallerStopReason::SmokeFailed));
        let progress = stopped.install_progress.unwrap();
        assert!(
            !progress.smoke_submitted,
            "unconfirmed submit is retried idempotently"
        );
        assert_eq!(progress.smoke_claim, Some(ClaimId("smoke-wp14d".into())));
        let diagnostic = String::from_utf8(diagnostic).unwrap();
        assert!(diagnostic.contains("Thala smoke"), "{diagnostic}");
    }
}
