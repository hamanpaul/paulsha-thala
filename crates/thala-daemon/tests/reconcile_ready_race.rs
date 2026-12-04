#![cfg(feature = "test-support")]

mod common;

#[test]
fn stale_ready_facts_do_not_fail_reconcile_or_lose_job() {
    use thala_domain::job::{JobIsolation, RuntimeEnvelope};

    let (_runtime, _config, connection, job) = common::launch_recovery::ready_launch_fixture();
    let facts = thala_store::facts::load_claim_facts(&connection, &job.claim).unwrap();
    let outcome = thala_domain::job::reconcile_pending_ready(&facts, &[], &[]);
    assert_eq!(outcome.supersede, vec![job.r#ref.clone()]);
    assert!(
        thala_store::write::begin_launch(&connection, &job.r#ref, JobIsolation::SameUidOptIn)
            .unwrap()
    );
    thala_store::write::launch_job(
        &connection,
        &job.r#ref,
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
    assert!(!thala_store::write::supersede_ready_job_if_current(
        &connection,
        &outcome.supersede[0],
        1_800_000_002
    )
    .unwrap());
    let after = thala_store::facts::load_claim_facts(&connection, &job.claim).unwrap();
    assert_eq!(after.jobs.len(), facts.jobs.len());
    let fresh = thala_domain::job::reconcile_pending_ready(&after, &[], &[]);
    assert!(fresh.supersede.is_empty());
    assert!(fresh.dispatch.is_empty());
    assert!(after
        .jobs
        .iter()
        .any(|found| found.r#ref == job.r#ref && found.current));
}
