use rusqlite::Connection;
use thala_domain::projection::{MonitorCursor, NotificationRecord};
use thala_store::facts::events_after;

#[test]
fn notification_job_follows_claim_and_result_sequence() {
    let db = Connection::open_in_memory().unwrap();
    db.execute_batch("CREATE TABLE notifications (notification_seq INTEGER PRIMARY KEY AUTOINCREMENT, event_id TEXT, claim_id TEXT, kind TEXT, cursor_seq INTEGER, created_at_core INTEGER);
        CREATE TABLE jobs (job_id TEXT, attempt INTEGER, claim_id TEXT);
        CREATE TABLE job_results (job_id TEXT, attempt INTEGER, result_seq INTEGER);
        INSERT INTO jobs VALUES ('a', 1, 'one'), ('b', 2, 'one'), ('c', 1, 'two');
        INSERT INTO job_results VALUES ('a', 1, 10), ('c', 1, 15), ('b', 2, 20);
        INSERT INTO notifications (event_id, claim_id, kind, cursor_seq) VALUES
        ('first', 'one', 'job_terminal_collected', 10),
        ('other', 'one', 'snapshot_changed', 12),
        ('second-claim', 'two', 'job_terminal_collected', 15),
        ('second', 'one', 'job_terminal_collected', 20),
        ('missing', 'none', 'job_terminal_collected', 25);").unwrap();
    let (events, _) = events_after(&db, MonitorCursor(0), 20).unwrap();
    let values: Vec<_> = events
        .iter()
        .map(|event| serde_json::to_value(event).unwrap())
        .collect();
    assert_eq!(
        values[0]["job"],
        serde_json::json!({"job":"a", "attempt":1})
    );
    assert!(values[1].get("job").is_none());
    assert_eq!(
        values[2]["job"],
        serde_json::json!({"job":"c", "attempt":1})
    );
    assert_eq!(
        values[3]["job"],
        serde_json::json!({"job":"b", "attempt":2})
    );
    assert!(values[4].get("job").is_none());
    let old: NotificationRecord = serde_json::from_value(values[1].clone()).unwrap();
    assert_eq!(old.event_id, "other");
    assert!(serde_json::to_value(old).unwrap().get("job").is_none());
}

mod common;
use common::m3::{dispatch_record, seeded_m3};
use thala_domain::budget::{Budget, LedgerEntry, LedgerKind, SettlementKey, Units};
use thala_domain::ids::{LedgerEntryId, Seq};
use thala_domain::job::{JobIsolation, JobOutcome, JobResult, JobResultBinding, RuntimeEnvelope};
use thala_store::write::{
    begin_launch, dispatch_job, harvest_job_result_with_usage, launch_job, DispatchRecord,
    HarvestRecord,
};

fn launched_harvest(
    connection: &thala_store::connection::Connection,
    record: &DispatchRecord,
    budget: &Budget,
    runtime_id: &str,
    settle_units: u64,
    release_units: u64,
) -> HarvestRecord {
    assert!(begin_launch(connection, &record.job.r#ref, JobIsolation::UidSeparated).unwrap());
    let envelope = RuntimeEnvelope {
        runtime_instance_id: runtime_id.into(),
        pid: 201,
        process_start_time: 202,
        process_group_id: 203,
        nonce: format!("nonce-{runtime_id}"),
    };
    launch_job(connection, &record.job.r#ref, &envelope, 12).unwrap();
    let job = record.job.r#ref.clone();
    HarvestRecord {
        job: job.clone(),
        result: JobResult {
            binding: JobResultBinding {
                job: job.clone(),
                stage_contract_digest: record.job.stage_contract_digest,
                input_manifest_digest: record.job.input.digest(),
                runtime_instance_id: envelope.runtime_instance_id,
                resolved_agent_model: record.job.agent_model.clone(),
                actual_build: None,
            },
            outcome: JobOutcome::Completed {
                payload: serde_json::json!({"status": "ok"}),
            },
            used_skills: Vec::new(),
            result_seq: Seq(0),
            terminal_exit: Some(0),
        },
        isolation: JobIsolation::UidSeparated,
        candidate: None,
        evidence: None,
        settle: Some(LedgerEntry {
            id: LedgerEntryId::from(format!("settle-{}", job.job)),
            budget: budget.id.clone(),
            reservation: record.job.reservation.clone(),
            kind: LedgerKind::Settle,
            amount: Units(settle_units),
            job: Some(job.clone()),
            settlement_key: Some(SettlementKey::new(format!(
                "{}:{}:terminal",
                job.job, job.attempt
            ))),
            seq: Seq(0),
        }),
        release: Some(LedgerEntry {
            id: LedgerEntryId::from(format!("release-{}", job.job)),
            budget: budget.id.clone(),
            reservation: record.job.reservation.clone(),
            kind: LedgerKind::Release,
            amount: Units(release_units),
            job: None,
            settlement_key: None,
            seq: Seq(0),
        }),
        quota: None,
        quality: None,
    }
}

#[test]
fn collected_result_and_notification_share_transaction_sequence() {
    let (connection, facts, budget) = seeded_m3(4);
    let mut record = dispatch_record(&facts, &budget, "notification-real-job", 1);
    record.estimate.amount = Units(1);
    record.reserve.amount = Units(1);
    dispatch_job(&connection, &record, 8, 10).unwrap();
    let harvest = launched_harvest(&connection, &record, &budget, "notification-runtime", 0, 1);
    harvest_job_result_with_usage(&connection, &harvest, None, 20).unwrap();
    let (count, result_seq): (i64, i64) = connection
        .query_row(
            "SELECT count(*), max(result_seq) FROM job_results WHERE job_id = ?1",
            [record.job.r#ref.job.as_ref()],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .unwrap();
    assert_eq!(count, 1);
    let (events, _) = events_after(&connection, MonitorCursor(0), 1000).unwrap();
    let event = events
        .iter()
        .find(|event| event.job.as_ref() == Some(&record.job.r#ref))
        .unwrap();
    assert!(result_seq <= event.facts_seq.0 as i64);
}
