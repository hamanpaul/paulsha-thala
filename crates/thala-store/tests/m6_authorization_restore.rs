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

#[test]
fn event_failure_rolls_back_and_retry_restores() {
    use thala_domain::authorization::{AuthorizationExpiryRecord, AuthorizationRestoreKind};
    use thala_store::write::{restore_expired_authorization, AuthorizationRestoreOutcome};
    use thala_testkit::builders::{
        write_claim_facts_fixture, write_expiring_authorization_fixture, ClaimFactsBuilder,
    };
    let connection = open_in_memory().unwrap();
    let facts = ClaimFactsBuilder::new("expiry-rollback").build();
    write_claim_facts_fixture(&connection, &facts).unwrap();
    let mut authorization = facts.authorization.clone();
    authorization.version = 2;
    authorization.expiry = Some(AuthorizationExpiryRecord {
        expires_at_unix: 42,
        restore: AuthorizationRestoreKind::Version(1),
    });
    write_expiring_authorization_fixture(&connection, &facts.claim.id, &authorization).unwrap();
    let snapshot = || -> (i64, i64, i64, i64) {
        connection.query_row("SELECT (SELECT count(*) FROM authorization), (SELECT count(*) FROM scheduling_events), (SELECT count(*) FROM notifications), (SELECT next FROM sequence WHERE name='facts')", [], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?))).unwrap()
    };
    let before = snapshot();
    connection.execute_batch("CREATE TEMP TRIGGER fail_restore BEFORE INSERT ON scheduling_events BEGIN SELECT RAISE(ABORT, 'test'); END;").unwrap();
    assert!(restore_expired_authorization(&connection, &facts.claim.id, 2, 42).is_err());
    assert_eq!(snapshot(), before);
    connection
        .execute_batch("DROP TRIGGER fail_restore")
        .unwrap();
    assert_eq!(
        restore_expired_authorization(&connection, &facts.claim.id, 2, 42).unwrap(),
        AuthorizationRestoreOutcome::Restored(3)
    );
}

#[test]
fn superseded_expiry_is_skipped_once() {
    use thala_domain::authorization::{AuthorizationExpiryRecord, AuthorizationRestoreKind};
    use thala_store::write::{
        insert_authorization_version, restore_expired_authorization, AuthorizationRestoreOutcome,
    };
    use thala_testkit::builders::{
        write_claim_facts_fixture, write_expiring_authorization_fixture, ClaimFactsBuilder,
    };
    let connection = open_in_memory().unwrap();
    let facts = ClaimFactsBuilder::new("expiry-skipped").build();
    write_claim_facts_fixture(&connection, &facts).unwrap();
    let mut authorization = facts.authorization.clone();
    authorization.version = 2;
    authorization.expiry = Some(AuthorizationExpiryRecord {
        expires_at_unix: 42,
        restore: AuthorizationRestoreKind::Version(1),
    });
    write_expiring_authorization_fixture(&connection, &facts.claim.id, &authorization).unwrap();
    authorization.version = 3;
    authorization.expiry = None;
    insert_authorization_version(&connection, &facts.claim.id, 3, &authorization).unwrap();
    assert_eq!(
        restore_expired_authorization(&connection, &facts.claim.id, 2, 42).unwrap(),
        AuthorizationRestoreOutcome::Skipped(3)
    );
    assert_eq!(
        restore_expired_authorization(&connection, &facts.claim.id, 2, 42).unwrap(),
        AuthorizationRestoreOutcome::Unchanged
    );
    let events: i64 = connection.query_row("SELECT count(*) FROM scheduling_events WHERE kind = 'authorization_restore_skipped' AND authorization_version = 3 AND json_extract(detail_json, '$.expired_version') = 2", [], |row| row.get(0)).unwrap();
    assert_eq!(events, 1);
}

#[test]
fn concurrent_restore_and_skip_are_exactly_once() {
    use std::sync::{Arc, Barrier};
    use thala_domain::authorization::{AuthorizationExpiryRecord, AuthorizationRestoreKind};
    use thala_store::write::{
        insert_authorization_version, restore_expired_authorization, AuthorizationRestoreOutcome,
    };
    use thala_testkit::builders::{
        write_claim_facts_fixture, write_expiring_authorization_fixture, ClaimFactsBuilder,
    };
    for superseded in [false, true] {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("state.db");
        let connection = thala_store::connection::open_path(&path).unwrap();
        let facts = ClaimFactsBuilder::new("expiry-concurrent").build();
        write_claim_facts_fixture(&connection, &facts).unwrap();
        let mut authorization = facts.authorization.clone();
        authorization.version = 2;
        authorization.expiry = Some(AuthorizationExpiryRecord {
            expires_at_unix: 42,
            restore: AuthorizationRestoreKind::Version(1),
        });
        write_expiring_authorization_fixture(&connection, &facts.claim.id, &authorization).unwrap();
        if superseded {
            authorization.version = 3;
            authorization.expiry = None;
            insert_authorization_version(&connection, &facts.claim.id, 3, &authorization).unwrap();
        }
        let barrier = Arc::new(Barrier::new(2));
        let threads: Vec<_> = (0..2)
            .map(|_| {
                let path = path.clone();
                let barrier = barrier.clone();
                let claim = facts.claim.id.clone();
                std::thread::spawn(move || {
                    let connection = thala_store::connection::open_path(&path).unwrap();
                    barrier.wait();
                    restore_expired_authorization(&connection, &claim, 2, 42).unwrap()
                })
            })
            .collect();
        let outcomes: Vec<_> = threads.into_iter().map(|t| t.join().unwrap()).collect();
        assert_eq!(
            outcomes
                .iter()
                .filter(|outcome| **outcome == AuthorizationRestoreOutcome::Unchanged)
                .count(),
            1
        );
        let expected = if superseded {
            AuthorizationRestoreOutcome::Skipped(3)
        } else {
            AuthorizationRestoreOutcome::Restored(3)
        };
        assert_eq!(
            outcomes
                .iter()
                .filter(|outcome| **outcome == expected)
                .count(),
            1
        );
        let counts: (u32,u32) = connection.query_row("SELECT (SELECT count(*) FROM authorization), (SELECT count(*) FROM scheduling_events)", [], |r| Ok((r.get(0)?,r.get(1)?))).unwrap();
        assert_eq!(counts, (3, 1));
    }
}

#[test]
fn invalid_restore_targets_are_refused_without_writes() {
    use thala_domain::authorization::{AuthorizationExpiryRecord, AuthorizationRestoreKind};
    use thala_store::{connection::StoreError, write::restore_expired_authorization};
    use thala_testkit::builders::{
        write_claim_facts_fixture, write_expiring_authorization_fixture, ClaimFactsBuilder,
    };
    for target_has_expiry in [false, true] {
        let connection = open_in_memory().unwrap();
        let facts = ClaimFactsBuilder::new("expiry-invalid-target").build();
        write_claim_facts_fixture(&connection, &facts).unwrap();
        let mut authorization = facts.authorization.clone();
        if target_has_expiry {
            authorization.version = 2;
            authorization.expiry = Some(AuthorizationExpiryRecord {
                expires_at_unix: 100,
                restore: AuthorizationRestoreKind::Version(1),
            });
            write_expiring_authorization_fixture(&connection, &facts.claim.id, &authorization)
                .unwrap();
        }
        authorization.version = if target_has_expiry { 3 } else { 2 };
        authorization.expiry = Some(AuthorizationExpiryRecord {
            expires_at_unix: 42,
            restore: AuthorizationRestoreKind::Version(if target_has_expiry { 2 } else { 9 }),
        });
        write_expiring_authorization_fixture(&connection, &facts.claim.id, &authorization).unwrap();
        let before: (i64, i64) = connection.query_row("SELECT (SELECT count(*) FROM authorization), (SELECT next FROM sequence WHERE name='facts')", [], |r| Ok((r.get(0)?, r.get(1)?))).unwrap();
        assert!(
            matches!(restore_expired_authorization(&connection, &facts.claim.id, authorization.version, 42), Err(StoreError::InvalidData(message)) if message.starts_with("REFUSED") && message.contains("還原目標"))
        );
        let after: (i64, i64) = connection.query_row("SELECT (SELECT count(*) FROM authorization), (SELECT next FROM sequence WHERE name='facts')", [], |r| Ok((r.get(0)?, r.get(1)?))).unwrap();
        assert_eq!(before, after);
    }
}
