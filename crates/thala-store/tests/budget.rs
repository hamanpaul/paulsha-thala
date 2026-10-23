mod common;

use common::m3::{dispatch_record, seeded_m3};
use thala_domain::budget::{ledger_apply, LedgerEntry, LedgerKind, SettlementKey, Units};
use thala_domain::ids::{LedgerEntryId, Seq};
use thala_domain::job::{JobIsolation, JobOutcome, JobResult, JobResultBinding, RuntimeEnvelope};
use thala_store::facts::{load_budgets, load_ledger};
use thala_store::write::{
    begin_launch, cancel_claim, dispatch_job, harvest_job_result, launch_job, supersede_ready_job,
    DispatchOutcome, HarvestOutcome, HarvestRecord,
};

#[test]
fn dispatch_overspend_returns_budget_exhausted_without_job_or_ledger() {
    let (connection, facts, budget) = seeded_m3(2);
    let mut record = dispatch_record(&facts, &budget, "overspend-dispatch", 1);
    record.estimate.amount = thala_domain::budget::Units(101);
    record.reserve.amount = thala_domain::budget::Units(101);
    let before: i64 = connection
        .query_row(
            "SELECT count(*) FROM notifications WHERE kind = 'next_step_changed'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(
        dispatch_job(&connection, &record, 8, 10).unwrap(),
        DispatchOutcome::BudgetExhausted
    );
    let after: (i64, i64, i64) = connection
        .query_row(
            "SELECT (SELECT count(*) FROM jobs WHERE job_id = 'overspend-dispatch'),
                    (SELECT count(*) FROM budget_ledger),
                    (SELECT count(*) FROM notifications WHERE kind = 'next_step_changed')",
            [],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        )
        .unwrap();
    assert_eq!(after, (0, 0, before + 1));
}

#[test]
fn supersede_ready_job_ledger_sequence_passes_ledger_apply() {
    let (connection, facts, budget) = seeded_m3(2);
    let record = dispatch_record(&facts, &budget, "supersede-ledger-replay", 1);
    assert_eq!(
        dispatch_job(&connection, &record, 8, 10).unwrap(),
        DispatchOutcome::Dispatched
    );
    supersede_ready_job(&connection, &record.job.r#ref, 11).unwrap();
    replay_ledger(&connection, &facts.claim.id, &budget.id);
}

fn replay_ledger(
    connection: &thala_store::connection::Connection,
    claim: &thala_domain::ids::ClaimId,
    budget_id: &thala_domain::ids::BudgetId,
) {
    let ledger = load_ledger(connection, claim).unwrap();
    let budgets = load_budgets(connection, claim).unwrap();
    let budget = budgets.iter().find(|value| &value.id == budget_id).unwrap();
    let mut history = Vec::new();
    for entry in ledger {
        ledger_apply(budget, &history, &entry).unwrap();
        history.push(entry);
    }
}

#[test]
fn ledger_chain_dispatch_supersede_close_pass_ledger_apply() {
    // dispatch -> supersede
    let (connection, facts, budget) = seeded_m3(2);
    let dispatch = dispatch_record(&facts, &budget, "chain-supersede", 1);
    dispatch_job(&connection, &dispatch, 8, 10).unwrap();
    supersede_ready_job(&connection, &dispatch.job.r#ref, 11).unwrap();
    replay_ledger(&connection, &facts.claim.id, &budget.id);

    // dispatch -> launch -> harvest
    let (connection, facts, budget) = seeded_m3(2);
    let dispatch = dispatch_record(&facts, &budget, "chain-harvest", 1);
    dispatch_job(&connection, &dispatch, 8, 10).unwrap();
    let envelope = launch(&connection, &dispatch, "chain-harvest-runtime", 11);
    let result = harvest_record(&dispatch, &envelope, &budget);
    assert!(matches!(
        harvest_job_result(&connection, &result, 12).unwrap(),
        HarvestOutcome::Collected(_)
    ));
    replay_ledger(&connection, &facts.claim.id, &budget.id);

    // dispatch -> close
    let (connection, facts, budget) = seeded_m3(2);
    let dispatch = dispatch_record(&facts, &budget, "chain-close", 1);
    dispatch_job(&connection, &dispatch, 8, 10).unwrap();
    cancel_claim(&connection, &facts.claim.id, "cancelled", 11, 60).unwrap();
    replay_ledger(&connection, &facts.claim.id, &budget.id);

    // dispatch -> supersede -> racing launch -> harvest
    let (connection, facts, budget) = seeded_m3(2);
    let dispatch = dispatch_record(&facts, &budget, "chain-racing-launch", 1);
    dispatch_job(&connection, &dispatch, 8, 10).unwrap();
    assert!(begin_launch(&connection, &dispatch.job.r#ref, JobIsolation::UidSeparated).unwrap());
    supersede_ready_job(&connection, &dispatch.job.r#ref, 11).unwrap();
    let before_launch: i64 = connection
        .query_row("SELECT count(*) FROM budget_ledger", [], |row| row.get(0))
        .unwrap();
    let envelope = RuntimeEnvelope {
        runtime_instance_id: "chain-race-runtime".into(),
        pid: 112,
        process_start_time: 13,
        process_group_id: 212,
        nonce: "nonce-chain-race-runtime".into(),
    };
    launch_job(&connection, &dispatch.job.r#ref, &envelope, 12).unwrap();
    let after_launch: i64 = connection
        .query_row("SELECT count(*) FROM budget_ledger", [], |row| row.get(0))
        .unwrap();
    assert_eq!(after_launch, before_launch);
    let cancellation: (String, String) = connection
        .query_row(
            "SELECT reason_kind, origin FROM job_cancel_requests WHERE job_id = ?1 AND attempt = ?2",
            rusqlite::params![dispatch.job.r#ref.job.as_ref(), dispatch.job.r#ref.attempt],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .unwrap();
    assert_eq!(cancellation, ("stale_attempt".into(), "core".into()));
    let mut record = harvest_record(&dispatch, &envelope, &budget);
    record.settle = None;
    record.release = None;
    assert!(matches!(
        harvest_job_result(&connection, &record, 13).unwrap(),
        HarvestOutcome::Collected(_)
    ));
    assert_eq!(
        connection
            .query_row("SELECT count(*) FROM budget_ledger", [], |row| row
                .get::<_, i64>(0))
            .unwrap(),
        before_launch
    );
    replay_ledger(&connection, &facts.claim.id, &budget.id);
}

#[test]
fn ledger_dispatch_supersede_and_close_roll_back_when_hint_insert_fails() {
    for phase in ["dispatch", "supersede", "close"] {
        let (connection, facts, budget) = seeded_m3(3);
        let record = dispatch_record(&facts, &budget, &format!("rollback-{phase}"), 1);
        let hint_kind = match phase {
            "dispatch" => "job_dispatched",
            "supersede" => {
                dispatch_job(&connection, &record, 8, 10).unwrap();
                "next_step_changed"
            }
            _ => {
                dispatch_job(&connection, &record, 8, 10).unwrap();
                "claim_closed"
            }
        };
        connection
            .execute_batch(&format!(
                "CREATE TRIGGER fail_{phase}_hint BEFORE INSERT ON notifications
                 WHEN NEW.kind = '{hint_kind}'
                 BEGIN SELECT RAISE(ABORT, 'forced {phase} hint failure'); END;"
            ))
            .unwrap();
        let before: (i64, i64, i64) = connection
            .query_row(
                "SELECT (SELECT count(*) FROM jobs), (SELECT count(*) FROM budget_ledger),
                        (SELECT count(*) FROM notifications)",
                [],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
            )
            .unwrap();
        match phase {
            "dispatch" => assert!(dispatch_job(&connection, &record, 8, 10).is_err()),
            "supersede" => {
                assert!(supersede_ready_job(&connection, &record.job.r#ref, 11).is_err())
            }
            _ => assert!(
                cancel_claim(&connection, &facts.claim.id, "rollback close", 11, 60).is_err()
            ),
        }
        let after: (i64, i64, i64) = connection
            .query_row(
                "SELECT (SELECT count(*) FROM jobs), (SELECT count(*) FROM budget_ledger),
                        (SELECT count(*) FROM notifications)",
                [],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
            )
            .unwrap();
        assert_eq!(
            after, before,
            "{phase} must roll back all rows and ledger entries"
        );
        if phase == "supersede" {
            let current: i64 = connection
                .query_row(
                    "SELECT is_current FROM jobs WHERE job_id = ?1 AND attempt = ?2",
                    rusqlite::params![record.job.r#ref.job.as_ref(), record.job.r#ref.attempt],
                    |row| row.get(0),
                )
                .unwrap();
            assert_eq!(current, 1);
        }
        if phase == "close" {
            assert!(thala_store::facts::load_open_claims(&connection)
                .unwrap()
                .iter()
                .any(|claim| claim.id == facts.claim.id));
        }
    }
}

#[test]
fn launch_after_supersede_does_not_bind_released_reservation() {
    let (connection, facts, budget) = seeded_m3(2);
    let dispatch = dispatch_record(&facts, &budget, "launch-after-supersede", 1);
    dispatch_job(&connection, &dispatch, 8, 10).unwrap();
    assert!(begin_launch(&connection, &dispatch.job.r#ref, JobIsolation::UidSeparated).unwrap());
    supersede_ready_job(&connection, &dispatch.job.r#ref, 11).unwrap();
    let before: i64 = connection
        .query_row("SELECT count(*) FROM budget_ledger", [], |row| row.get(0))
        .unwrap();
    let before_bind: i64 = connection
        .query_row(
            "SELECT count(*) FROM budget_ledger WHERE kind = 'bind'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    let envelope = RuntimeEnvelope {
        runtime_instance_id: "launch-after-supersede-runtime".into(),
        pid: 112,
        process_start_time: 13,
        process_group_id: 212,
        nonce: "nonce-launch-after-supersede".into(),
    };
    launch_job(&connection, &dispatch.job.r#ref, &envelope, 12).unwrap();
    assert_eq!(
        connection
            .query_row(
                "SELECT count(*) FROM budget_ledger WHERE kind = 'bind'",
                [],
                |row| row.get::<_, i64>(0),
            )
            .unwrap(),
        before_bind
    );
    assert_eq!(
        connection
            .query_row("SELECT count(*) FROM budget_ledger", [], |row| row
                .get::<_, i64>(0))
            .unwrap(),
        before
    );
    let cancel: (String, String) = connection
        .query_row(
            "SELECT reason_kind, origin FROM job_cancel_requests WHERE job_id = ?1 AND attempt = ?2",
            rusqlite::params![dispatch.job.r#ref.job.as_ref(), dispatch.job.r#ref.attempt],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .unwrap();
    assert_eq!(cancel, ("stale_attempt".into(), "core".into()));

    let mut record = harvest_record(&dispatch, &envelope, &budget);
    record.settle = None;
    record.release = None;
    assert!(matches!(
        harvest_job_result(&connection, &record, 13).unwrap(),
        HarvestOutcome::Collected(_)
    ));
    assert_eq!(
        connection
            .query_row("SELECT count(*) FROM budget_ledger", [], |row| row
                .get::<_, i64>(0))
            .unwrap(),
        before
    );
    replay_ledger(&connection, &facts.claim.id, &budget.id);
}

#[test]
fn launch_racing_claim_close_is_cancelled_without_binding_released_reservation() {
    let (connection, facts, budget) = seeded_m3(2);
    let dispatch = dispatch_record(&facts, &budget, "launch-after-close", 1);
    dispatch_job(&connection, &dispatch, 8, 10).unwrap();
    assert!(begin_launch(&connection, &dispatch.job.r#ref, JobIsolation::UidSeparated).unwrap());
    cancel_claim(&connection, &facts.claim.id, "closed during spawn", 11, 60).unwrap();
    let before: i64 = connection
        .query_row("SELECT count(*) FROM budget_ledger", [], |row| row.get(0))
        .unwrap();
    let envelope = RuntimeEnvelope {
        runtime_instance_id: "launch-after-close-runtime".into(),
        pid: 112,
        process_start_time: 13,
        process_group_id: 212,
        nonce: "nonce-launch-after-close".into(),
    };
    launch_job(&connection, &dispatch.job.r#ref, &envelope, 12).unwrap();
    let cancellation: (String, String, String) = connection
        .query_row(
            "SELECT reason_kind, origin, detail FROM job_cancel_requests WHERE job_id = ?1 AND attempt = ?2",
            rusqlite::params![dispatch.job.r#ref.job.as_ref(), dispatch.job.r#ref.attempt],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        )
        .unwrap();
    assert_eq!(
        cancellation,
        (
            "claim_rejected".into(),
            "core".into(),
            "launch 與取消競態".into()
        )
    );
    assert_eq!(
        connection
            .query_row("SELECT count(*) FROM budget_ledger", [], |row| row
                .get::<_, i64>(0))
            .unwrap(),
        before
    );
    let mut record = harvest_record(&dispatch, &envelope, &budget);
    record.settle = None;
    record.release = None;
    assert!(matches!(
        harvest_job_result(&connection, &record, 13).unwrap(),
        HarvestOutcome::Collected(_)
    ));
    assert_eq!(
        connection
            .query_row("SELECT count(*) FROM budget_ledger", [], |row| row
                .get::<_, i64>(0))
            .unwrap(),
        before
    );
    replay_ledger(&connection, &facts.claim.id, &budget.id);
}

fn launch(
    connection: &thala_store::connection::Connection,
    dispatch: &thala_store::write::DispatchRecord,
    runtime_instance_id: &str,
    now: u64,
) -> RuntimeEnvelope {
    let envelope = RuntimeEnvelope {
        runtime_instance_id: runtime_instance_id.into(),
        pid: now + 100,
        process_start_time: now + 1,
        process_group_id: now + 200,
        nonce: format!("nonce-{runtime_instance_id}"),
    };
    assert!(begin_launch(connection, &dispatch.job.r#ref, JobIsolation::UidSeparated).unwrap());
    launch_job(connection, &dispatch.job.r#ref, &envelope, now).unwrap();
    envelope
}

fn harvest_record(
    dispatch: &thala_store::write::DispatchRecord,
    envelope: &RuntimeEnvelope,
    budget: &thala_domain::budget::Budget,
) -> HarvestRecord {
    HarvestRecord {
        job: dispatch.job.r#ref.clone(),
        result: JobResult {
            binding: JobResultBinding {
                job: dispatch.job.r#ref.clone(),
                stage_contract_digest: dispatch.job.stage_contract_digest,
                input_manifest_digest: dispatch.job.input.digest(),
                runtime_instance_id: envelope.runtime_instance_id.clone(),
                resolved_agent_model: dispatch.job.agent_model.clone(),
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
            id: LedgerEntryId::from(format!("settle-{}", dispatch.job.r#ref.job)),
            budget: budget.id.clone(),
            reservation: dispatch.job.reservation.clone(),
            kind: LedgerKind::Settle,
            amount: Units(2),
            job: Some(dispatch.job.r#ref.clone()),
            settlement_key: Some(SettlementKey::new(format!(
                "{}:{}:terminal",
                dispatch.job.r#ref.job, dispatch.job.r#ref.attempt
            ))),
            seq: Seq(0),
        }),
        release: Some(LedgerEntry {
            id: LedgerEntryId::from(format!("release-{}", dispatch.job.r#ref.job)),
            budget: budget.id.clone(),
            reservation: dispatch.job.reservation.clone(),
            kind: LedgerKind::Release,
            amount: Units(8),
            job: None,
            settlement_key: None,
            seq: Seq(0),
        }),
        quota: None,
        quality: None,
    }
}
