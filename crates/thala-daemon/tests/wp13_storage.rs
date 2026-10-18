#![cfg(feature = "test-support")]
mod common;

use std::collections::BTreeMap;
use std::path::Path;
use std::time::Duration;
use thala_domain::agent::HarnessKind;
use thala_domain::job::JobIsolation;

#[test]
fn s17f_5_storage_fault_preserves_ready_isolates_preparation_and_relaunches() {
    let (_runtime, config, connection, job) = common::launch_recovery::ready_launch_fixture();
    let process_tree = common::launch_recovery::RecoveryProcessTree::new(false, true, false);
    let facts = thala_store::facts::load_claim_facts(&connection, &job.claim).unwrap();
    let discovery = facts
        .snapshots
        .values()
        .find_map(|snapshot| match &snapshot.body {
            thala_domain::snapshot::SnapshotBody::AgentCapability { discovered, .. } => discovered
                .iter()
                .find(|record| record.harness == HarnessKind::Codex)
                .cloned(),
            _ => None,
        })
        .unwrap();
    let discoveries = BTreeMap::from([(HarnessKind::Codex, discovery)]);
    let launch = || {
        thala_daemon::launch::launch_ready_jobs_with_runtime_timeout(
            &config,
            &connection,
            "ri-wp7-test",
            Some(JobIsolation::SameUidOptIn),
            &discoveries,
            &mut Vec::new(),
            &mut Vec::new(),
            &process_tree,
            Duration::from_millis(50),
        )
        .unwrap();
    };
    let failure = Err::<(), _>(std::io::Error::other("disk I/O error"));
    thala_daemon::storage_fault::daemon_result(failure, &config).unwrap();
    launch();
    assert_eq!(process_tree.spawn_count(), 0);
    let (pending, state): (Option<i64>, String) = connection
        .query_row(
            "SELECT launch_pending_seq, state FROM jobs WHERE job_id = ?1 AND attempt = ?2",
            rusqlite::params![job.r#ref.job.as_ref(), job.r#ref.attempt],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .unwrap();
    assert_eq!(pending, None, "the latch must prevent begin_launch");
    assert_eq!(state, "ready");
    assert!(!Path::new(&config.paths.runtime_root)
        .join(format!("job-{}@{}", job.r#ref.job, job.r#ref.attempt))
        .exists());
    assert!(!Path::new(&config.paths.job_home_root)
        .join(format!("{}@{}", job.r#ref.job, job.r#ref.attempt))
        .exists());
    assert!(std::fs::read_dir(&config.paths.isolation_root)
        .unwrap()
        .any(|entry| entry
            .unwrap()
            .file_name()
            .to_string_lossy()
            .starts_with("launch-abandoned-")));
    // Two actual writable probes recover the process latch. Each is explicitly due.
    let mut probe_config = config.clone();
    probe_config.storage_probe_secs = 1;
    thala_daemon::storage_fault::probe_tick(&connection, &probe_config).unwrap();
    std::thread::sleep(Duration::from_millis(1010));
    thala_daemon::storage_fault::probe_tick(&connection, &probe_config).unwrap();
    assert!(thala_daemon::storage_fault::launch_allowed(&config));
    launch();
    assert_eq!(
        process_tree.spawn_count(),
        1,
        "same Ready attempt reaches wrapper spawn after recovery"
    );
}
