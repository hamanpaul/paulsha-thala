mod common;

use common::seeded;
use thala_domain::budget::{Budget, BudgetOwner, BudgetScope, Units};
use thala_domain::ids::{BudgetId, ClaimId};
use thala_domain::projection::SubmitRecord;
use thala_store::write::{cancel_claim, submit_claim};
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
