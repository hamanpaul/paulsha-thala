#![cfg(all(feature = "test-support", unix))]

mod common;

use common::monitor::Fixture;
use thala_domain::projection::{InspectTarget, InspectView, MonitorQuery, MonitorReply};

fn inspect(fixture: &Fixture) -> serde_json::Value {
    let MonitorReply::Inspect(view) = fixture.request(MonitorQuery::Inspect {
        claim: fixture.claim.clone(),
        target: InspectTarget::Job(fixture.job.clone()),
    }) else {
        panic!("inspect reply")
    };
    serde_json::to_value(view).unwrap()
}

#[test]
fn job_terminal_clock_and_legacy_json() {
    let fixture = Fixture::new();
    let db = fixture.open_database();
    let _server = fixture.start_server();
    let mut old = inspect(&fixture);
    old["job"].as_object_mut().unwrap().remove("terminal_unix");
    let _: InspectView = serde_json::from_value(old).unwrap();
    let clock: u64 = db
        .query_row(
            "SELECT terminal_unix FROM job_result_clock WHERE job_id = ?1 AND attempt = ?2",
            rusqlite::params![fixture.job.job.as_ref(), fixture.job.attempt],
            |row| row.get(0),
        )
        .unwrap();
    let value = inspect(&fixture);
    assert_eq!(value["job"]["terminal_unix"], clock);
}

#[test]
fn no_witness_and_uncollected_job_omit_clock() {
    use thala_domain::ids::{JobId, ReservationId};
    use thala_domain::job::JobState;

    let fixture = Fixture::new();
    let db = fixture.open_database();
    let mut job = fixture.job_record.clone();
    job.r#ref.job = JobId::from("uncollected-job");
    job.reservation = ReservationId::from("uncollected-reservation");
    job.state = JobState::Ready;
    job.last_runtime_envelope = None;
    job.current = false;
    thala_store::write::insert_job(&db, &job).unwrap();
    let _server = fixture.start_server();
    let query = || {
        let MonitorReply::Inspect(view) = fixture.request(MonitorQuery::Inspect {
            claim: fixture.claim.clone(),
            target: InspectTarget::Job(job.r#ref.clone()),
        }) else {
            panic!("inspect reply")
        };
        serde_json::to_value(view).unwrap()
    };
    assert!(query()["job"].get("terminal_unix").is_none());
    db.execute_batch("DROP TABLE state_witness").unwrap();
    let mut result = fixture.job_result.clone();
    result.binding.job = job.r#ref.clone();
    thala_store::write::accept_job_result(&db, &job, &result).unwrap();
    assert!(query()["job"].get("terminal_unix").is_none());
}
