use thala_domain::digest::Digest;
use thala_domain::ids::{JobId, ReservationId};
use thala_domain::job::JobState;
use thala_store::connection::{open_in_memory, StoreError};
use thala_testkit::builders::{write_claim_facts_fixture, ClaimFactsBuilder};

fn claim_with_job(skill_list_digest: Digest) -> (rusqlite::Connection, thala_domain::job::Job) {
    let facts = ClaimFactsBuilder::t0();
    let connection = open_in_memory().unwrap();
    write_claim_facts_fixture(&connection, &facts).unwrap();

    let mut job = facts.jobs[0].clone();
    job.r#ref.job = JobId::from("skill-list-lookup-job");
    job.reservation = ReservationId::from("skill-list-lookup-reservation");
    job.input.skill_list_digest = skill_list_digest;
    job.state = JobState::Ready;
    job.last_runtime_envelope = None;
    job.current = true;
    (connection, job)
}

#[test]
fn insert_job_rejects_missing_skill_list_snapshot_for_valid_claim() {
    let (connection, job) = claim_with_job(Digest([2; 32]));

    let error = thala_store::write::insert_job(&connection, &job).unwrap_err();
    assert!(matches!(
        error,
        StoreError::InvalidData(message) if message.contains("skill_list")
    ));
    let count: i64 = connection
        .query_row(
            "SELECT count(*) FROM jobs WHERE job_id = 'skill-list-lookup-job'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(count, 0);
}

#[test]
fn insert_job_accepts_digest_with_skill_list_snapshot() {
    let facts = ClaimFactsBuilder::t0();
    let digest = facts.jobs[0].input.skill_list_digest;
    let (connection, job) = claim_with_job(digest);

    thala_store::write::insert_job(&connection, &job).unwrap();
}
