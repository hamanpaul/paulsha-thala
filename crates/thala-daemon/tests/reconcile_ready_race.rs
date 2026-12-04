#![cfg(feature = "test-support")]

mod common;

#[test]
fn core_reloads_stale_ready_facts_without_duplicate_dispatch() {
    use std::sync::{
        atomic::{AtomicBool, Ordering},
        Arc,
    };
    use thala_domain::job::{JobIsolation, RuntimeEnvelope};

    let (runtime, config, connection, job) = common::launch_recovery::ready_launch_fixture();
    let mut git = thala_git::cli::GitCli::open(runtime.repo_dir.clone()).unwrap();
    let injected = Arc::new(AtomicBool::new(false));
    let observed = injected.clone();
    let expected = job.r#ref.clone();
    thala_daemon::core_loop::process_claim_with_supersede_hook_for_test(
        &connection,
        &config,
        &mut git,
        &job.claim,
        1_800_000_002,
        move |connection, old| {
            assert_eq!(old, &expected);
            observed.store(true, Ordering::SeqCst);
            assert!(
                thala_store::write::begin_launch(connection, old, JobIsolation::SameUidOptIn)
                    .unwrap()
            );
            thala_store::write::launch_job(
                connection,
                old,
                &RuntimeEnvelope {
                    runtime_instance_id: "race-runtime".into(),
                    pid: 1,
                    process_start_time: 1,
                    process_group_id: 1,
                    nonce: "race-nonce".into(),
                },
                1_800_000_001,
            )
            .unwrap();
        },
    )
    .unwrap();
    assert!(injected.load(Ordering::SeqCst), "必須抵達 supersede 注入點");
    assert!(
        thala_store::facts::load_derived_view(&connection, &job.claim)
            .unwrap()
            .is_none()
    );
    let after = thala_store::facts::load_claim_facts(&connection, &job.claim).unwrap();
    assert_eq!(after.jobs.len(), 1);
    assert!(after
        .jobs
        .iter()
        .any(|found| found.r#ref == job.r#ref && found.current));
    thala_daemon::core_loop::process_claim_with_supersede_hook_for_test(
        &connection,
        &config,
        &mut git,
        &job.claim,
        1_800_000_003,
        |_, _| panic!("已啟動的 job 不得再次 supersede"),
    )
    .unwrap();
    assert!(
        thala_store::facts::load_derived_view(&connection, &job.claim)
            .unwrap()
            .is_some()
    );
    let next = thala_store::facts::load_claim_facts(&connection, &job.claim).unwrap();
    assert_eq!(next.jobs.len(), 1);
    assert!(next
        .jobs
        .iter()
        .any(|found| found.r#ref == job.r#ref && found.current));
}
