mod common;

use common::m3::{dispatch_record, seeded_m3};
use common::seeded;
use thala_domain::budget::{Budget, BudgetOwner, BudgetScope, Units};
use thala_domain::ids::{BudgetId, ClaimId};
use thala_domain::job::{CancelIntent, CancelReason, JobIsolation, RuntimeEnvelope};
use thala_domain::projection::SubmitRecord;
use thala_store::connection::StoreError;
use thala_store::write::{
    begin_launch, cancel_claim, launch_job, request_job_cancel, submit_claim,
};
use thala_testkit::builders::ClaimFactsBuilder;

#[test]
fn submit_claim_writes_authority_and_hint_atomically() {
    let connection = thala_store::connection::open_in_memory().unwrap();
    let facts = ClaimFactsBuilder::new("submit-wp4").build();
    let budget = Budget::new(
        BudgetId::from("submit-budget"),
        BudgetScope::Claim,
        BudgetOwner::Claim(facts.claim.id.clone()),
        Units(50),
    )
    .unwrap();
    let record = SubmitRecord {
        claim: facts.claim.id.clone(),
        issue: Some("#123".into()),
        repo: facts.claim.repo.to_string(),
        target_branch: facts.claim.target_branch.to_string(),
        spec: facts.spec.clone(),
        authorization: facts.authorization.clone(),
        budget,
        workflow: facts.workflow.kind,
    };

    let claim = submit_claim(&connection, &record, &facts.workflow).unwrap();
    assert_eq!(claim, record.claim);
    let rows: (i64, i64, i64, i64, i64) = connection
        .query_row(
            "SELECT (SELECT count(*) FROM specs), (SELECT count(*) FROM workflows),
                    (SELECT count(*) FROM claims), (SELECT count(*) FROM authorization),
                    (SELECT count(*) FROM budgets)",
            [],
            |row| {
                Ok((
                    row.get(0)?,
                    row.get(1)?,
                    row.get(2)?,
                    row.get(3)?,
                    row.get(4)?,
                ))
            },
        )
        .unwrap();
    assert_eq!(rows, (1, 1, 1, 1, 1));
    let event: (String, String) = connection
        .query_row("SELECT kind, claim_id FROM notifications", [], |row| {
            Ok((row.get(0)?, row.get(1)?))
        })
        .unwrap();
    assert_eq!(event, ("claim_submitted".into(), claim.to_string()));
}

#[test]
fn submit_claim_runs_domain_validation_before_any_writes() {
    let connection = thala_store::connection::open_in_memory().unwrap();
    let facts = ClaimFactsBuilder::new("invalid-submit").build();
    let workflow = facts.workflow.clone();
    let invalid_claim = ClaimId::from("../invalid");
    let budget = Budget::new(
        BudgetId::from("invalid-submit-budget"),
        BudgetScope::Claim,
        BudgetOwner::Claim(invalid_claim.clone()),
        Units(50),
    )
    .unwrap();
    let record = SubmitRecord {
        claim: invalid_claim,
        issue: None,
        repo: facts.claim.repo.to_string(),
        target_branch: facts.claim.target_branch.to_string(),
        spec: facts.spec,
        authorization: facts.authorization,
        budget,
        workflow: workflow.kind,
    };
    assert!(matches!(
        submit_claim(&connection, &record, &workflow),
        Err(StoreError::InvalidData(message)) if message == "必要文字不可為空"
    ));
    let rows: (i64, i64, i64, i64) = connection
        .query_row(
            "SELECT (SELECT count(*) FROM claims), (SELECT count(*) FROM specs),
                    (SELECT count(*) FROM authorization), (SELECT count(*) FROM budgets)",
            [],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)),
        )
        .unwrap();
    assert_eq!(rows, (0, 0, 0, 0));
}

#[test]
fn cancel_claim_marks_reject_origin_and_closes_claim_in_one_transaction() {
    let connection = seeded();
    let claim = ClaimId::from("claim-2");
    cancel_claim(&connection, &claim, "operator cancelled", 100, 60).unwrap();
    let values: (String, String, String, i64) = connection
        .query_row(
            "SELECT c.closure_kind, json_extract(c.closure_json, '$.reason'),
                    d.origin, count(n.notification_seq)
             FROM claims c JOIN decisions d ON d.claim_id = c.claim_id
             JOIN notifications n ON n.claim_id = c.claim_id
             WHERE c.claim_id = ?1 AND d.origin = 'main_agent_cli'
               AND n.kind = 'claim_closed'
             GROUP BY c.claim_id, d.decision_id",
            [claim.as_ref()],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)),
        )
        .unwrap();
    assert_eq!(
        values,
        (
            "reject".into(),
            "operator cancelled".into(),
            "main_agent_cli".into(),
            1
        )
    );
}

#[test]
fn cancel_claim_marks_jobs_not_current_and_supersedes_ready() {
    let (connection, facts, budget) = seeded_m3(2);
    let record = dispatch_record(&facts, &budget, "cancel-ready", 1);
    thala_store::write::dispatch_job(&connection, &record, 8, 10).unwrap();
    cancel_claim(&connection, &facts.claim.id, "operator cancelled", 100, 60).unwrap();

    let current: i64 = connection
        .query_row(
            "SELECT is_current FROM jobs WHERE job_id = 'cancel-ready' AND attempt = 1",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(current, 0);
    let ledger = thala_store::facts::load_ledger(&connection, &facts.claim.id).unwrap();
    assert_eq!(ledger.len(), 5);
    assert_eq!(ledger[2].kind, thala_domain::budget::LedgerKind::Bind);
    assert_eq!(ledger[3].kind, thala_domain::budget::LedgerKind::Settle);
    assert_eq!(ledger[4].kind, thala_domain::budget::LedgerKind::Release);
}

#[test]
fn cancel_claim_invalidates_a_current_launched_job_and_records_cli_origin() {
    let (connection, facts, budget) = seeded_m3(2);
    let record = dispatch_record(&facts, &budget, "cancel-current-launched", 1);
    thala_store::write::dispatch_job(&connection, &record, 8, 10).unwrap();
    assert!(begin_launch(&connection, &record.job.r#ref, JobIsolation::UidSeparated).unwrap());
    launch_job(
        &connection,
        &record.job.r#ref,
        &RuntimeEnvelope {
            runtime_instance_id: "cancel-current-runtime".into(),
            pid: 551,
            process_start_time: 552,
            process_group_id: 553,
            nonce: "cancel-current-nonce".into(),
        },
        12,
    )
    .unwrap();
    cancel_claim(&connection, &facts.claim.id, "operator cancelled", 13, 60).unwrap();
    let row: (i64, String, String) = connection
        .query_row(
            "SELECT j.is_current, c.reason_kind, c.origin FROM jobs j
             JOIN job_cancel_requests c USING(job_id, attempt)
             WHERE j.job_id = ?1 AND j.attempt = ?2",
            rusqlite::params![record.job.r#ref.job.as_ref(), record.job.r#ref.attempt],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        )
        .unwrap();
    assert_eq!(row, (0, "claim_rejected".into(), "main_agent_cli".into()));
}

#[test]
fn done_close_invalidates_a_current_launched_job() {
    let (connection, facts, record) = {
        let (connection, facts, budget) = seeded_m3(2);
        let record = dispatch_record(&facts, &budget, "done-current-launched", 1);
        thala_store::write::dispatch_job(&connection, &record, 8, 10).unwrap();
        assert!(begin_launch(&connection, &record.job.r#ref, JobIsolation::UidSeparated).unwrap());
        launch_job(
            &connection,
            &record.job.r#ref,
            &RuntimeEnvelope {
                runtime_instance_id: "done-current-runtime".into(),
                pid: 561,
                process_start_time: 562,
                process_group_id: 563,
                nonce: "done-current-nonce".into(),
            },
            12,
        )
        .unwrap();
        (connection, facts, record)
    };
    thala_store::write::close_claim_with_retention(
        &connection,
        &facts.claim.id,
        &thala_domain::closure::Closure::Done(thala_domain::closure::DoneRecord {
            ship_candidate: thala_domain::ids::ShipCandidateId::from("done-current-ship"),
            merge_operation: thala_domain::ids::OperationId::from("done-current-merge"),
            merge_commit: "done-current-commit".into(),
            closing_operations: Vec::new(),
        }),
        13,
        60,
    )
    .unwrap();
    let current: i64 = connection
        .query_row(
            "SELECT is_current FROM jobs WHERE job_id = ?1 AND attempt = ?2",
            rusqlite::params![record.job.r#ref.job.as_ref(), record.job.r#ref.attempt],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(current, 0);
}

#[test]
fn request_job_cancel_timeout_preserves_current_and_noncurrent_cancel_is_idempotent() {
    let (connection, facts, budget) = seeded_m3(3);
    let timeout = dispatch_record(&facts, &budget, "cancel-timeout", 1);
    thala_store::write::dispatch_job(&connection, &timeout, 8, 10).unwrap();
    let timeout_intent = CancelIntent {
        job: timeout.job.r#ref.clone(),
        reason: CancelReason::Timeout,
        detail: thala_domain::ids::NonEmptyString::new("timed out").unwrap(),
        origin: thala_domain::decision::DecisionOrigin::Core,
    };
    request_job_cancel(&connection, &timeout_intent).unwrap();
    let timeout_current: i64 = connection
        .query_row(
            "SELECT is_current FROM jobs WHERE job_id = ?1 AND attempt = ?2",
            rusqlite::params![timeout.job.r#ref.job.as_ref(), timeout.job.r#ref.attempt],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(timeout_current, 1);

    let noncurrent = dispatch_record(&facts, &budget, "cancel-noncurrent", 1);
    thala_store::write::dispatch_job(&connection, &noncurrent, 8, 11).unwrap();
    connection
        .execute(
            "UPDATE jobs SET is_current = 0 WHERE job_id = ?1 AND attempt = ?2",
            rusqlite::params![
                noncurrent.job.r#ref.job.as_ref(),
                noncurrent.job.r#ref.attempt
            ],
        )
        .unwrap();
    let stale = CancelIntent {
        job: noncurrent.job.r#ref.clone(),
        reason: CancelReason::StaleAttempt,
        detail: thala_domain::ids::NonEmptyString::new("stale attempt").unwrap(),
        origin: thala_domain::decision::DecisionOrigin::Core,
    };
    request_job_cancel(&connection, &stale).unwrap();
    let before: (i64, i64) = connection
        .query_row(
            "SELECT (SELECT count(*) FROM job_cancel_requests),
                    (SELECT count(*) FROM notifications WHERE kind = 'job_cancel_requested')",
            [],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .unwrap();
    request_job_cancel(&connection, &stale).unwrap();
    let after: (i64, i64) = connection
        .query_row(
            "SELECT (SELECT count(*) FROM job_cancel_requests),
                    (SELECT count(*) FROM notifications WHERE kind = 'job_cancel_requested')",
            [],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .unwrap();
    assert_eq!(before, after);
    let current: i64 = connection
        .query_row(
            "SELECT is_current FROM jobs WHERE job_id = ?1 AND attempt = ?2",
            rusqlite::params![
                noncurrent.job.r#ref.job.as_ref(),
                noncurrent.job.r#ref.attempt
            ],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(current, 0);
}

#[test]
fn request_job_cancel_keeps_first_reason_but_applies_later_invalidation() {
    for (job_id, first_reason, second_reason, expected_reason) in [
        (
            "cancel-tightened-after-timeout",
            Some(CancelReason::Timeout),
            CancelReason::AuthorizationTightened,
            "timeout",
        ),
        (
            "cancel-claim-rejected",
            Some(CancelReason::Timeout),
            CancelReason::ClaimRejected,
            "timeout",
        ),
        (
            "cancel-stale-attempt",
            Some(CancelReason::Timeout),
            CancelReason::StaleAttempt,
            "timeout",
        ),
    ] {
        let (connection, facts, budget) = seeded_m3(3);
        let record = dispatch_record(&facts, &budget, job_id, 1);
        thala_store::write::dispatch_job(&connection, &record, 8, 10).unwrap();
        assert!(begin_launch(&connection, &record.job.r#ref, JobIsolation::UidSeparated).unwrap());
        launch_job(
            &connection,
            &record.job.r#ref,
            &RuntimeEnvelope {
                runtime_instance_id: format!("runtime-{job_id}"),
                pid: 900,
                process_start_time: 901,
                process_group_id: 902,
                nonce: format!("nonce-{job_id}"),
            },
            11,
        )
        .unwrap();

        if let Some(reason) = first_reason {
            request_job_cancel(
                &connection,
                &CancelIntent {
                    job: record.job.r#ref.clone(),
                    reason,
                    detail: thala_domain::ids::NonEmptyString::new("first cancellation").unwrap(),
                    origin: thala_domain::decision::DecisionOrigin::Core,
                },
            )
            .unwrap();
        }
        request_job_cancel(
            &connection,
            &CancelIntent {
                job: record.job.r#ref.clone(),
                reason: second_reason,
                detail: thala_domain::ids::NonEmptyString::new("later cancellation").unwrap(),
                origin: thala_domain::decision::DecisionOrigin::Core,
            },
        )
        .unwrap();

        let row: (i64, String, i64) = connection
            .query_row(
                "SELECT j.is_current, c.reason_kind,
                        (SELECT count(*) FROM notifications n
                         WHERE n.claim_id = j.claim_id AND n.kind = 'job_cancel_requested')
                 FROM jobs j JOIN job_cancel_requests c
                   ON c.job_id = j.job_id AND c.attempt = j.attempt
                 WHERE j.job_id = ?1 AND j.attempt = ?2",
                rusqlite::params![job_id, record.job.r#ref.attempt],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
            )
            .unwrap();
        assert_eq!(row, (0, expected_reason.to_owned(), 1));
    }
}

fn launch_pending_rows(connection: &rusqlite::Connection) -> i64 {
    connection
        .query_row(
            "SELECT count(*) FROM jobs WHERE launch_pending_seq IS NOT NULL",
            [],
            |row| row.get(0),
        )
        .unwrap()
}

#[test]
fn begin_launch_commits_on_its_own() {
    let (connection, facts, budget) = seeded_m3(2);
    let record = dispatch_record(&facts, &budget, "begin-launch-own", 1);
    thala_store::write::dispatch_job(&connection, &record, 8, 10).unwrap();
    assert!(begin_launch(&connection, &record.job.r#ref, JobIsolation::UidSeparated).unwrap());
    assert!(connection.is_autocommit());
    assert_eq!(launch_pending_rows(&connection), 1);
}

#[test]
fn begin_launch_in_leaves_no_row_when_caller_rolls_back() {
    let (connection, facts, budget) = seeded_m3(2);
    let record = dispatch_record(&facts, &budget, "begin-launch-in", 1);
    thala_store::write::dispatch_job(&connection, &record, 8, 10).unwrap();
    let tx =
        rusqlite::Transaction::new_unchecked(&connection, rusqlite::TransactionBehavior::Immediate)
            .unwrap();
    assert!(thala_store::write::begin_launch_in(
        &tx,
        &record.job.r#ref,
        JobIsolation::UidSeparated
    )
    .unwrap());
    assert_eq!(launch_pending_rows(&tx), 1);
    drop(tx);
    assert_eq!(launch_pending_rows(&connection), 0);
}
