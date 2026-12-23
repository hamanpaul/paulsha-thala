use thala_domain::authorization::{AuthorizationExpiryRecord, AuthorizationRestoreKind};
use thala_domain::budget::{Budget, BudgetOwner, BudgetScope, Units};
use thala_domain::ids::BudgetId;
use thala_domain::projection::SubmitRecord;
use thala_store::{
    connection::{open_in_memory, StoreError},
    write,
};
use thala_testkit::builders::ClaimFactsBuilder;

#[test]
fn expiry_is_refused_atomically_at_all_authorization_entries() {
    let conn = open_in_memory().unwrap();
    let facts = ClaimFactsBuilder::new("expiry-test").build();
    let budget = Budget::new(
        BudgetId::from("expiry-budget"),
        BudgetScope::Claim,
        BudgetOwner::Claim(facts.claim.id.clone()),
        Units(50),
    )
    .unwrap();
    let mut record = SubmitRecord {
        claim: facts.claim.id.clone(),
        issue: None,
        repo: facts.claim.repo.to_string(),
        target_branch: facts.claim.target_branch.to_string(),
        spec: facts.spec.clone(),
        authorization: facts.authorization.clone(),
        budget,
        workflow: facts.workflow.kind,
    };
    let snapshot = || -> Vec<i64> {
        [
            "claims",
            "specs",
            "authorization",
            "budgets",
            "notifications",
        ]
        .iter()
        .map(|table| {
            conn.query_row(&format!("SELECT count(*) FROM {table}"), [], |row| {
                row.get(0)
            })
            .unwrap()
        })
        .chain(std::iter::once(
            conn.query_row(
                "SELECT next FROM sequence WHERE name = 'facts'",
                [],
                |row| row.get(0),
            )
            .unwrap(),
        ))
        .collect()
    };
    let refused = |result: Result<(), StoreError>| {
        assert!(
            matches!(result, Err(StoreError::InvalidData(s)) if s.starts_with("REFUSED") && s.contains("到期還原"))
        )
    };
    record.authorization.expiry = Some(AuthorizationExpiryRecord {
        expires_at_unix: 42,
        restore: AuthorizationRestoreKind::WithParent,
    });
    let before = snapshot();
    refused(write::submit_claim(&conn, &record, &facts.workflow).map(|_| ()));
    assert_eq!(snapshot(), before);
    record
        .authorization
        .expiry
        .as_mut()
        .unwrap()
        .expires_at_unix = 0;
    assert!(
        matches!(write::submit_claim(&conn, &record, &facts.workflow), Err(StoreError::InvalidData(s)) if !s.starts_with("REFUSED"))
    );
    assert_eq!(snapshot(), before);
    record.authorization.expiry = None;
    write::submit_claim(&conn, &record, &facts.workflow).unwrap();
    record.authorization.version = 2;
    record.authorization.expiry = Some(AuthorizationExpiryRecord {
        expires_at_unix: 42,
        restore: AuthorizationRestoreKind::Version(1),
    });
    let before = snapshot();
    refused(write::insert_authorization_version(
        &conn,
        &record.claim,
        2,
        &record.authorization,
    ));
    refused(write::insert_authorization(
        &conn,
        &record.claim,
        &record.authorization,
    ));
    assert_eq!(snapshot(), before);
    record.authorization.expiry = None;
    write::insert_authorization_version(&conn, &record.claim, 2, &record.authorization).unwrap();
}
