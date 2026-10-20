//! Exercise the private host engine with a virtual monotonic clock and costly queries.
#![cfg(all(unix, feature = "test-support"))]
#![allow(dead_code)]
#[path = "."]
mod installer {
    use thala_daemon::installer::{InstallTargetPort, InstallerError, LegacyAdapterPort};
    use thala_domain::{
        release::VolumeSetKey,
        replacement_fence::{InstallProgressRecord, LegacyScanRecord},
    };
    #[path = "../src/installer/fixture.rs"]
    mod fixture;
    use fixture::*;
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
                legacy_identity: fixture::rooted::Root::open(&legacy_root)
                    .unwrap()
                    .identity(&legacy_root)
                    .unwrap(),
                legacy_root,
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
            run.target = Some(engine.legacy_identity.clone());
            run.install_progress = Some(InstallProgressRecord {
                installer_run_label: "wp14d".into(),
                volume_set_key: Some(VolumeSetKey("wp14d".into())),
                container_started: true,
                repo_seeded: true,
                healthy: true,
                smoke_claim: Some(ClaimId("smoke-wp14d".into())),
                smoke_submitted: false,
                smoke_done: false,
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
}
