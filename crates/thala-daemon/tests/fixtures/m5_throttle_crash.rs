// F-THR1：test-only process crash fixture, included by harvest::throttle::tests.
#[test]
#[cfg(all(unix, feature = "test-support"))]
fn m5_thr1_committed_event_survives_harvest_crash_and_replays_once() {
    let directory = std::env::current_dir().unwrap();
    if directory.join("throttle-crash-child").is_file() {
        let (connection, config, budget, facts) = harvest_fixture(&directory);
        seed_throttle_threshold(&connection);
        crate::crash_point::arm(Some(
            crate::crash_point::CrashPoint::CoreHarvestBeforeCommit,
        ));
        harvest_429(&connection, &config, &budget, &facts).unwrap();
        panic!("harvest crash point was not reached");
    }
    let root = tempfile::tempdir().unwrap();
    fs::write(root.path().join("throttle-crash-child"), b"").unwrap();
    let output = std::process::Command::new("/bin/sh")
        .args(["-c", "ulimit -c 0\nexec \"$@\"", "throttle-crash"])
        .arg(std::env::current_exe().unwrap())
        .args(["--exact", "harvest::throttle::tests::m5_thr1_committed_event_survives_harvest_crash_and_replays_once", "--nocapture"])
        .env_clear().env("PATH", "/usr/bin:/bin").env("HOME", root.path())
        .current_dir(root.path()).output().unwrap();
    use std::os::unix::process::ExitStatusExt;
    assert_eq!(output.status.signal(), Some(libc::SIGABRT), "{output:?}");
    let (connection, config, _) = throttle_fixture(root.path());
    assert_pending_harvest(&connection);
    assert_eq!(
        thala_store::facts::load_provider_throttle_events(&connection)
            .unwrap()
            .len(),
        150,
        "event must already be durable when harvest reaches its commit boundary"
    );
    let freeze = thala_store::facts::load_active_measurement_freeze(&connection)
        .unwrap()
        .unwrap()
        .0;
    assert_eq!(
        thala_store::facts::load_suspension_spans(&connection, &freeze.freeze_digest)
            .unwrap()
            .len(),
        1
    );
    retry_harvest(&connection, &config).unwrap();
    assert!(
        thala_store::facts::load_uncollected_launched_jobs(&connection)
            .unwrap()
            .is_empty()
    );
    assert_eq!(
        thala_store::facts::load_provider_throttle_events(&connection)
            .unwrap()
            .len(),
        150
    );
    assert_eq!(
        thala_store::facts::load_suspension_spans(&connection, &freeze.freeze_digest)
            .unwrap()
            .len(),
        1
    );
}
