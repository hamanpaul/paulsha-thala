use thala_store::{connection::open_in_memory, facts::load_due_authorization_expiries};

#[test]
fn empty_database_has_no_due_authorization_expiries() {
    let connection = open_in_memory().unwrap();
    assert!(load_due_authorization_expiries(&connection, 42)
        .unwrap()
        .is_empty());
}

#[test]
fn due_query_ignores_invalid_json_and_parent_expiry() {
    use thala_domain::authorization::{AuthorizationExpiryRecord, AuthorizationRestoreKind};
    use thala_testkit::builders::{write_claim_facts_fixture, ClaimFactsBuilder};
    let connection = open_in_memory().unwrap();
    let facts = ClaimFactsBuilder::new("expiry-query").build();
    write_claim_facts_fixture(&connection, &facts).unwrap();
    let mut authorization = facts.authorization.clone();
    authorization.version = 2;
    authorization.expiry = Some(AuthorizationExpiryRecord {
        expires_at_unix: 42,
        restore: AuthorizationRestoreKind::Version(1),
    });
    let insert = |version, content: &str| {
        connection.execute("INSERT INTO authorization (claim_id, version, content_json, content_digest, created_seq) VALUES (?1, ?2, ?3, 'fixture', 1)", rusqlite::params![facts.claim.id.as_ref(), version, content]).unwrap()
    };
    insert(2, &serde_json::to_string(&authorization).unwrap());
    insert(3, "not json");
    authorization.expiry.as_mut().unwrap().restore = AuthorizationRestoreKind::WithParent;
    insert(4, &serde_json::to_string(&authorization).unwrap());
    assert!(load_due_authorization_expiries(&connection, 41)
        .unwrap()
        .is_empty());
    assert_eq!(
        load_due_authorization_expiries(&connection, 42).unwrap(),
        vec![(facts.claim.id, 2)]
    );
}

#[test]
fn due_authorization_restores_once() {
    use thala_domain::authorization::{AuthorizationExpiryRecord, AuthorizationRestoreKind};
    use thala_store::write::{restore_expired_authorization, AuthorizationRestoreOutcome};
    use thala_testkit::builders::{write_claim_facts_fixture, ClaimFactsBuilder};
    let connection = open_in_memory().unwrap();
    let facts = ClaimFactsBuilder::new("expiry-restore").build();
    write_claim_facts_fixture(&connection, &facts).unwrap();
    let mut authorization = facts.authorization.clone();
    authorization.version = 2;
    authorization.expiry = Some(AuthorizationExpiryRecord {
        expires_at_unix: 42,
        restore: AuthorizationRestoreKind::Version(1),
    });
    connection.execute("INSERT INTO authorization (claim_id, version, content_json, content_digest, created_seq) VALUES (?1, 2, ?2, 'fixture', 1)", rusqlite::params![facts.claim.id.as_ref(), serde_json::to_string(&authorization).unwrap()]).unwrap();
    assert_eq!(
        restore_expired_authorization(&connection, &facts.claim.id, 2, 41).unwrap(),
        AuthorizationRestoreOutcome::Unchanged
    );
    assert_eq!(
        restore_expired_authorization(&connection, &facts.claim.id, 2, 42).unwrap(),
        AuthorizationRestoreOutcome::Restored(3)
    );
    assert_eq!(
        restore_expired_authorization(&connection, &facts.claim.id, 2, 42).unwrap(),
        AuthorizationRestoreOutcome::Unchanged
    );
}
