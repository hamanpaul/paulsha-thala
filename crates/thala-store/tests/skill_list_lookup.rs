use thala_domain::digest::Digest;
use thala_domain::ids::{JobId, ReservationId, SnapshotId};
use thala_domain::job::JobState;
use thala_domain::snapshot::{Snapshot, SnapshotBody, SnapshotKind};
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

#[test]
fn skill_list_history_readable_after_new_scan() {
    let facts = ClaimFactsBuilder::t0();
    let connection = open_in_memory().unwrap();
    let facts = write_claim_facts_fixture(&connection, &facts).unwrap();
    let old = match &facts.snapshots[&SnapshotKind::SkillList].body {
        SnapshotBody::SkillList(value) => value.clone(),
        _ => unreachable!(),
    };
    let new_scan = thala_domain::skill::SkillListSnapshot {
        entries: vec![thala_domain::skill::SkillListEntry {
            name: "new-skill".into(),
            description: "new scan only".into(),
            digest: Digest([99; 32]),
            validation: thala_domain::skill::SkillValidation::Valid,
        }],
        scanned_seq: thala_domain::ids::Seq(200),
        source: None,
    };
    let new_snapshot = Snapshot::new(
        SnapshotKind::SkillList,
        thala_domain::ids::Seq(200),
        SnapshotBody::SkillList(new_scan),
    )
    .unwrap();
    thala_store::write::insert_snapshot(&connection, &new_snapshot).unwrap();

    assert_eq!(
        thala_store::facts::load_skill_list_by_digest(&connection, &old.list_digest()).unwrap(),
        Some(old)
    );
}

#[test]
fn adopted_skill_digest_skips_isolated_newer_snapshot_and_returns_none_when_all_isolated() {
    let facts = ClaimFactsBuilder::t0();
    let connection = open_in_memory().unwrap();
    let facts = write_claim_facts_fixture(&connection, &facts).unwrap();
    let old = match &facts.snapshots[&SnapshotKind::SkillList].body {
        SnapshotBody::SkillList(value) => value.clone(),
        _ => unreachable!(),
    };
    let digest = old.list_digest();
    let old_snapshot_id: String = connection
        .query_row(
            "SELECT snapshot_id FROM snapshots WHERE kind = 'skill_list' AND body_digest = ?1",
            [digest.to_string()],
            |row| row.get(0),
        )
        .unwrap();
    connection
        .execute(
            "INSERT INTO snapshots(snapshot_id, kind, observed_seq, freshness_class, body_json, body_digest)
             VALUES ('broken-newer-skill-list', 'skill_list', 900, 'correctness', 'not-json', ?1)",
            [digest.to_string()],
        )
        .unwrap();

    let error = thala_store::facts::load_skill_list_by_digest(&connection, &digest).unwrap_err();
    assert!(error.to_string().contains("broken-newer-skill-list"));

    thala_store::write::isolate_snapshot(
        &connection,
        &SnapshotId::from("broken-newer-skill-list"),
        "malformed adopted snapshot",
    )
    .unwrap();
    assert_eq!(
        thala_store::facts::load_skill_list_by_digest(&connection, &digest).unwrap(),
        Some(old)
    );

    thala_store::write::isolate_snapshot(
        &connection,
        &SnapshotId::from(old_snapshot_id),
        "all adopted snapshots isolated",
    )
    .unwrap();
    assert_eq!(
        thala_store::facts::load_skill_list_by_digest(&connection, &digest).unwrap(),
        None
    );
}
