mod common;

use common::m3::{dispatch_record, seeded_m3};
use common::seeded;
use thala_domain::budget::{Budget, BudgetOwner, BudgetScope, Units};
use thala_domain::ids::{BudgetId, ClaimId};
use thala_domain::job::{CancelIntent, CancelReason};
use thala_domain::projection::SubmitRecord;
use thala_store::write::{cancel_claim, request_job_cancel, submit_claim};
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
