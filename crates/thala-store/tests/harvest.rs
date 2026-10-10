mod common;

use common::m3::{dispatch_record, seeded_m3};
use thala_domain::budget::{LedgerEntry, LedgerKind, SettlementKey, Units};
use thala_domain::ids::{LedgerEntryId, Seq};
use thala_domain::job::{
    JobIsolation, JobOutcome, JobResult, JobResultBinding, ResultAcceptance, RuntimeEnvelope,
};
use thala_store::write::{
    begin_launch, dispatch_job, harvest_job_result, launch_job, DispatchOutcome, HarvestOutcome,
    HarvestRecord,
};

fn launched_job() -> (
    thala_store::connection::Connection,
    thala_domain::facts::ClaimFacts,
    HarvestRecord,
) {
    let (connection, facts, budget) = seeded_m3(2);
    let dispatch = dispatch_record(&facts, &budget, "harvest-once", 1);
    assert_eq!(
        dispatch_job(&connection, &dispatch, 10).unwrap(),
        DispatchOutcome::Dispatched
    );
    assert!(begin_launch(&connection, &dispatch.job.r#ref, JobIsolation::UidSeparated).unwrap());
    let envelope = RuntimeEnvelope {
        runtime_instance_id: "runtime-harvest".into(),
        pid: 201,
        process_start_time: 202,
        process_group_id: 203,
        nonce: "nonce-harvest".into(),
    };
    launch_job(&connection, &dispatch.job.r#ref, &envelope, 12).unwrap();
    let result = JobResult {
        binding: JobResultBinding {
            job: dispatch.job.r#ref.clone(),
            stage_contract_digest: dispatch.job.stage_contract_digest,
            input_manifest_digest: dispatch.job.input.digest(),
            runtime_instance_id: envelope.runtime_instance_id,
            resolved_agent_model: dispatch.job.agent_model.clone(),
            actual_build: None,
        },
        outcome: JobOutcome::Completed {
            payload: serde_json::json!({"status": "ok"}),
        },
        used_skills: Vec::new(),
        result_seq: Seq(0),
        terminal_exit: Some(0),
    };
    let settle = LedgerEntry {
        id: LedgerEntryId::from("harvest-settle"),
        budget: budget.id.clone(),
        reservation: dispatch.job.reservation.clone(),
        kind: LedgerKind::Settle,
        amount: Units(2),
        job: Some(dispatch.job.r#ref.clone()),
        settlement_key: Some(SettlementKey::new("harvest-once:1:terminal")),
        seq: Seq(0),
    };
    let release = LedgerEntry {
        id: LedgerEntryId::from("harvest-release"),
        budget: budget.id,
        reservation: dispatch.job.reservation.clone(),
        kind: LedgerKind::Release,
        amount: Units(8),
        job: None,
        settlement_key: None,
        seq: Seq(0),
    };
    (
        connection,
        facts,
        HarvestRecord {
            job: dispatch.job.r#ref,
            result,
            isolation: JobIsolation::UidSeparated,
            candidate: None,
            evidence: None,
            settle: Some(settle),
            release: Some(release),
            quota: None,
        },
    )
}

#[test]
fn harvest_job_result_is_idempotent() {
    let (connection, _facts, record) = launched_job();
    assert!(matches!(
        harvest_job_result(&connection, &record, 20).unwrap(),
        HarvestOutcome::Collected(ResultAcceptance::Applied)
    ));
    assert_eq!(
        harvest_job_result(&connection, &record, 21).unwrap(),
        HarvestOutcome::AlreadyCollected
    );
    let rows: (i64, i64, Option<String>) = connection
        .query_row(
            "SELECT count(*), max(result_seq), max(isolation) FROM job_results",
            [],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        )
        .unwrap();
    assert_eq!(rows.0, 1);
    assert!(rows.1 > 0);
    assert_eq!(rows.2, Some("uid_separated".into()));
    let ledger: i64 = connection
        .query_row("SELECT count(*) FROM budget_ledger", [], |row| row.get(0))
        .unwrap();
    assert_eq!(ledger, 5);
}

#[test]
fn harvest_rejects_result_for_ready_job() {
    let (connection, facts, budget) = seeded_m3(2);
    let dispatch = dispatch_record(&facts, &budget, "ready-harvest", 1);
    dispatch_job(&connection, &dispatch, 10).unwrap();
    let (_, _, record) = launched_job();
    let mut ready_record = record;
    ready_record.job = dispatch.job.r#ref;
    let error = harvest_job_result(&connection, &ready_record, 20).unwrap_err();
    assert!(error.to_string().contains("只有已 launch 且尚未收取的 job"));
}
