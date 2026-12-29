use thala_store::{connection::open_fixture_in_memory, facts::load_due_authorization_expiries};

#[test]
fn empty_database_has_no_due_authorization_expiries() {
    let connection = open_fixture_in_memory().unwrap();
    assert!(load_due_authorization_expiries(&connection, 42)
        .unwrap()
        .is_empty());
}

#[test]
fn due_query_ignores_invalid_json_and_parent_expiry() {
    use thala_domain::authorization::{AuthorizationExpiryRecord, AuthorizationRestoreKind};
    use thala_testkit::builders::{write_claim_facts_fixture, ClaimFactsBuilder};
    let connection = open_fixture_in_memory().unwrap();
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
    let connection = open_fixture_in_memory().unwrap();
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
    let connection = open_fixture_in_memory().unwrap();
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
    let connection = open_fixture_in_memory().unwrap();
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
        let connection = open_fixture_in_memory().unwrap();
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
        let before = write_counts(&connection);
        assert!(
            matches!(restore_expired_authorization(&connection, &facts.claim.id, authorization.version, 42), Err(StoreError::InvalidData(message)) if message.starts_with("REFUSED") && message.contains("還原目標"))
        );
        let after = write_counts(&connection);
        assert_eq!(before, after);
    }
}

fn write_counts(connection: &rusqlite::Connection) -> (i64, i64, i64, i64) {
    connection.query_row("SELECT (SELECT count(*) FROM authorization), (SELECT count(*) FROM scheduling_events), (SELECT count(*) FROM notifications), (SELECT next FROM sequence WHERE name='facts')", [], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?))).unwrap()
}

#[test]
fn restored_contents_events_and_retry_are_atomic() {
    use thala_domain::authorization::{AuthorizationExpiryRecord, AuthorizationRestoreKind};
    use thala_store::write::{restore_expired_authorization, AuthorizationRestoreOutcome};
    use thala_testkit::builders::{
        write_claim_facts_fixture, write_expiring_authorization_fixture, ClaimFactsBuilder,
    };
    let connection = open_fixture_in_memory().unwrap();
    let facts = ClaimFactsBuilder::new("restore-content").build();
    write_claim_facts_fixture(&connection, &facts).unwrap();
    let mut temporary = facts.authorization.clone();
    temporary.version = 2;
    temporary.expiry = Some(AuthorizationExpiryRecord {
        expires_at_unix: 42,
        restore: AuthorizationRestoreKind::Version(1),
    });
    write_expiring_authorization_fixture(&connection, &facts.claim.id, &temporary).unwrap();
    let before = write_counts(&connection);
    assert!(load_due_authorization_expiries(&connection, 41)
        .unwrap()
        .is_empty());
    assert_eq!(
        restore_expired_authorization(&connection, &facts.claim.id, 2, 41).unwrap(),
        AuthorizationRestoreOutcome::Unchanged
    );
    assert_eq!(write_counts(&connection), before);
    assert_eq!(
        restore_expired_authorization(&connection, &facts.claim.id, 2, 42).unwrap(),
        AuthorizationRestoreOutcome::Restored(3)
    );
    let contents = |v| -> serde_json::Value {
        connection
            .query_row(
                "SELECT content_json FROM authorization WHERE claim_id=?1 AND version=?2",
                rusqlite::params![facts.claim.id.as_ref(), v],
                |r| r.get::<_, String>(0),
            )
            .map(|s| serde_json::from_str(&s).unwrap())
            .unwrap()
    };
    assert_eq!(contents(2), serde_json::to_value(&temporary).unwrap());
    let mut expected = facts.authorization.clone();
    expected.version = 3;
    assert_eq!(contents(3), serde_json::to_value(&expected).unwrap());
    assert_eq!(
        thala_store::facts::load_claim_facts(&connection, &facts.claim.id)
            .unwrap()
            .latest_authorization,
        Some(expected)
    );
    let event: (String, String, u32, String, u64) = connection.query_row("SELECT kind, reason, authorization_version, detail_json, recorded_unix FROM scheduling_events", [], |r| Ok((r.get(0)?,r.get(1)?,r.get(2)?,r.get(3)?,r.get(4)?))).unwrap();
    assert_eq!(
        (event.0.as_str(), event.1.as_str(), event.2, event.4),
        ("authorization_restored", "authorization_expired", 3, 42)
    );
    assert_eq!(
        serde_json::from_str::<serde_json::Value>(&event.3).unwrap(),
        serde_json::json!({"expired_version": 2, "restored_from": 1})
    );
    let shape: (String, i64) = connection.query_row("SELECT claim_id, length(input_digest) FROM scheduling_events WHERE job_id IS NULL AND attempt IS NULL AND successor_job_id IS NULL AND successor_attempt IS NULL AND policy_digest IS NULL AND profile IS NULL", [], |r| Ok((r.get(0)?, r.get(1)?))).unwrap();
    assert_eq!(shape, (facts.claim.id.as_ref().to_owned(), 64));
    let after = write_counts(&connection);
    assert_eq!(after.0, before.0 + 1);
    assert_eq!(after.1, before.1 + 1);
    assert_eq!(after.2, before.2 + 1);
    assert_eq!(
        restore_expired_authorization(&connection, &facts.claim.id, 2, 42).unwrap(),
        AuthorizationRestoreOutcome::Unchanged
    );
    assert_eq!(write_counts(&connection), after);
    assert!(thala_store::facts::witness_check(&connection)
        .unwrap()
        .is_empty());
}

#[test]
fn extended_expiry_is_skipped_then_restored() {
    use thala_domain::authorization::{AuthorizationExpiryRecord, AuthorizationRestoreKind};
    use thala_store::write::{restore_expired_authorization, AuthorizationRestoreOutcome};
    use thala_testkit::builders::{
        write_claim_facts_fixture, write_expiring_authorization_fixture, ClaimFactsBuilder,
    };
    let connection = open_fixture_in_memory().unwrap();
    let facts = ClaimFactsBuilder::new("expiry-extended").build();
    write_claim_facts_fixture(&connection, &facts).unwrap();
    let mut temporary = facts.authorization.clone();
    for (version, deadline) in [(2, 42), (3, 142)] {
        temporary.version = version;
        temporary.expiry = Some(AuthorizationExpiryRecord {
            expires_at_unix: deadline,
            restore: AuthorizationRestoreKind::Version(1),
        });
        write_expiring_authorization_fixture(&connection, &facts.claim.id, &temporary).unwrap();
    }
    assert_eq!(
        load_due_authorization_expiries(&connection, 42).unwrap(),
        vec![(facts.claim.id.clone(), 2)]
    );
    assert_eq!(
        restore_expired_authorization(&connection, &facts.claim.id, 2, 42).unwrap(),
        AuthorizationRestoreOutcome::Skipped(3)
    );
    let after_skip = write_counts(&connection);
    assert_eq!(
        restore_expired_authorization(&connection, &facts.claim.id, 2, 42).unwrap(),
        AuthorizationRestoreOutcome::Unchanged
    );
    assert_eq!(write_counts(&connection), after_skip);
    assert_eq!(
        restore_expired_authorization(&connection, &facts.claim.id, 3, 142).unwrap(),
        AuthorizationRestoreOutcome::Restored(4)
    );
    let mut expected = facts.authorization.clone();
    expected.version = 4;
    assert_eq!(
        thala_store::facts::load_claim_facts(&connection, &facts.claim.id)
            .unwrap()
            .latest_authorization,
        Some(expected)
    );
}

#[test]
fn notification_failure_rolls_back_restoration() {
    use thala_domain::authorization::{AuthorizationExpiryRecord, AuthorizationRestoreKind};
    use thala_store::write::{restore_expired_authorization, AuthorizationRestoreOutcome};
    use thala_testkit::builders::{
        write_claim_facts_fixture, write_expiring_authorization_fixture, ClaimFactsBuilder,
    };
    let connection = open_fixture_in_memory().unwrap();
    let facts = ClaimFactsBuilder::new("notification-rollback").build();
    write_claim_facts_fixture(&connection, &facts).unwrap();
    let mut temporary = facts.authorization.clone();
    temporary.version = 2;
    temporary.expiry = Some(AuthorizationExpiryRecord {
        expires_at_unix: 42,
        restore: AuthorizationRestoreKind::Version(1),
    });
    write_expiring_authorization_fixture(&connection, &facts.claim.id, &temporary).unwrap();
    let before = write_counts(&connection);
    connection.execute_batch("CREATE TEMP TRIGGER fail_notification BEFORE INSERT ON notifications BEGIN SELECT RAISE(ABORT, 'test'); END;").unwrap();
    assert!(restore_expired_authorization(&connection, &facts.claim.id, 2, 42).is_err());
    assert_eq!(write_counts(&connection), before);
    connection
        .execute_batch("DROP TRIGGER fail_notification")
        .unwrap();
    assert_eq!(
        restore_expired_authorization(&connection, &facts.claim.id, 2, 42).unwrap(),
        AuthorizationRestoreOutcome::Restored(3)
    );
}

#[test]
fn closed_and_parent_expiry_are_unchanged() {
    use thala_domain::authorization::{AuthorizationExpiryRecord, AuthorizationRestoreKind};
    use thala_store::write::{restore_expired_authorization, AuthorizationRestoreOutcome};
    use thala_testkit::builders::{
        write_claim_facts_fixture, write_expiring_authorization_fixture, ClaimFactsBuilder,
    };
    for closed in [false, true] {
        let connection = open_fixture_in_memory().unwrap();
        let facts = ClaimFactsBuilder::new("no-restore").build();
        write_claim_facts_fixture(&connection, &facts).unwrap();
        let mut temporary = facts.authorization.clone();
        temporary.version = 2;
        temporary.expiry = Some(AuthorizationExpiryRecord {
            expires_at_unix: 42,
            restore: if closed {
                AuthorizationRestoreKind::Version(1)
            } else {
                AuthorizationRestoreKind::WithParent
            },
        });
        write_expiring_authorization_fixture(&connection, &facts.claim.id, &temporary).unwrap();
        if closed {
            connection.execute("UPDATE claims SET closure_kind='reject', closure_json='{\"reason\":\"test\"}', closure_seq=1 WHERE claim_id=?1", [facts.claim.id.as_ref()]).unwrap();
        }
        let before = write_counts(&connection);
        assert!(load_due_authorization_expiries(&connection, 42)
            .unwrap()
            .is_empty());
        assert_eq!(
            restore_expired_authorization(&connection, &facts.claim.id, 2, 42).unwrap(),
            AuthorizationRestoreOutcome::Unchanged
        );
        assert_eq!(write_counts(&connection), before);
    }
}

#[test]
fn release_switch_refuses_without_writes() {
    use thala_domain::{
        authorization::{AuthorizationExpiryRecord, AuthorizationRestoreKind},
        release::DispatchGateReason,
    };
    use thala_store::{
        connection::StoreError,
        write::{restore_expired_authorization, set_dispatch_gate, AuthorizationRestoreOutcome},
    };
    use thala_testkit::builders::{
        write_claim_facts_fixture, write_expiring_authorization_fixture, ClaimFactsBuilder,
    };
    let connection = open_fixture_in_memory().unwrap();
    let facts = ClaimFactsBuilder::new("restore-release-switch").build();
    write_claim_facts_fixture(&connection, &facts).unwrap();
    let mut temporary = facts.authorization.clone();
    temporary.version = 2;
    temporary.expiry = Some(AuthorizationExpiryRecord {
        expires_at_unix: 42,
        restore: AuthorizationRestoreKind::Version(1),
    });
    write_expiring_authorization_fixture(&connection, &facts.claim.id, &temporary).unwrap();
    set_dispatch_gate(
        &connection,
        DispatchGateReason::ReleaseSwitch,
        "測試",
        "切換中",
        true,
    )
    .unwrap();
    let before = write_counts(&connection);
    assert!(matches!(
        restore_expired_authorization(&connection, &facts.claim.id, 2, 42),
        Err(StoreError::ReleaseSwitchInProgress)
    ));
    assert_eq!(write_counts(&connection), before);
    set_dispatch_gate(
        &connection,
        DispatchGateReason::ReleaseSwitch,
        "測試",
        "切換中",
        false,
    )
    .unwrap();
    assert_eq!(
        restore_expired_authorization(&connection, &facts.claim.id, 2, 42).unwrap(),
        AuthorizationRestoreOutcome::Restored(3)
    );
}

#[test]
fn restore_never_overrides_a_concurrent_owner_revision() {
    use std::sync::{Arc, Barrier};
    use thala_domain::authorization::{
        AgentModel, Authorization, AuthorizationExpiryRecord, AuthorizationRestoreKind,
    };
    use thala_domain::ids::ClaimId;
    use thala_store::write::{
        insert_authorization_version, restore_expired_authorization, AuthorizationRestoreOutcome,
    };
    use thala_testkit::builders::{
        write_claim_facts_fixture, write_expiring_authorization_fixture, ClaimFactsBuilder,
    };

    #[derive(Clone, Copy, Debug)]
    enum Order {
        RestoreFirst,
        OwnerFirst,
        Simultaneous,
    }

    fn latest(connection: &rusqlite::Connection, claim: &ClaimId) -> (u32, Authorization) {
        let (version, content): (u32, String) = connection
            .query_row(
                "SELECT version, content_json FROM authorization WHERE claim_id = ?1 ORDER BY version DESC LIMIT 1",
                [claim.as_ref()],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .unwrap();
        (version, serde_json::from_str(&content).unwrap())
    }

    let runs: Vec<Order> = [Order::RestoreFirst, Order::OwnerFirst]
        .into_iter()
        .chain(std::iter::repeat_n(Order::Simultaneous, 8))
        .collect();
    for order in runs {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("state.db");
        let connection = thala_store::connection::open_path(&path).unwrap();
        let facts = ClaimFactsBuilder::new("owner-race").build();
        write_claim_facts_fixture(&connection, &facts).unwrap();
        let claim = facts.claim.id.clone();
        let mut temporary = facts.authorization.clone();
        temporary.version = 2;
        temporary.expiry = Some(AuthorizationExpiryRecord {
            expires_at_unix: 42,
            restore: AuthorizationRestoreKind::Version(1),
        });
        write_expiring_authorization_fixture(&connection, &claim, &temporary).unwrap();
        let mut owner = facts.authorization.clone();
        owner.allowed_agent_models.push(AgentModel {
            harness: "synthetic".into(),
            model: "owner-choice".into(),
        });
        owner.expiry = None;

        let owner_write = |connection: &rusqlite::Connection, version: u32| {
            let mut revision = owner.clone();
            revision.version = version;
            insert_authorization_version(connection, &claim, version, &revision)
        };
        let restore = |connection: &rusqlite::Connection| {
            restore_expired_authorization(connection, &claim, 2, 42).unwrap()
        };
        let second = thala_store::connection::open_path(&path).unwrap();
        let (restore_outcome, owner_first_failed) = match order {
            Order::RestoreFirst => {
                let outcome = restore(&connection);
                (outcome, owner_write(&second, 3).is_err())
            }
            Order::OwnerFirst => {
                owner_write(&second, 3).unwrap();
                (restore(&connection), false)
            }
            Order::Simultaneous => {
                let barrier = Arc::new(Barrier::new(2));
                let restorer = {
                    let barrier = barrier.clone();
                    let path = path.clone();
                    let claim = claim.clone();
                    std::thread::spawn(move || {
                        let connection = thala_store::connection::open_path(&path).unwrap();
                        barrier.wait();
                        restore_expired_authorization(&connection, &claim, 2, 42).unwrap()
                    })
                };
                barrier.wait();
                let failed = owner_write(&second, 3).is_err();
                (restorer.join().unwrap(), failed)
            }
        };
        // 還原先提交時 owner 的 v3 被拒、改為 v4 成功；owner 先提交時還原回 Skipped(3)。
        match restore_outcome {
            AuthorizationRestoreOutcome::Restored(3) => {
                assert!(
                    owner_first_failed,
                    "{order:?}：還原先提交，owner 的 v3 應被拒"
                );
                owner_write(&second, 4).unwrap();
            }
            AuthorizationRestoreOutcome::Skipped(3) => {
                assert!(!owner_first_failed, "{order:?}：owner 先提交，v3 應成功");
            }
            other => panic!("{order:?}：非預期的還原結果 {other:?}"),
        }
        match order {
            Order::RestoreFirst => {
                assert_eq!(restore_outcome, AuthorizationRestoreOutcome::Restored(3))
            }
            Order::OwnerFirst => {
                assert_eq!(restore_outcome, AuthorizationRestoreOutcome::Skipped(3))
            }
            Order::Simultaneous => {}
        }
        let (version, mut latest_content) = latest(&connection, &claim);
        let expected_version = if restore_outcome == AuthorizationRestoreOutcome::Restored(3) {
            4
        } else {
            3
        };
        assert_eq!(version, expected_version, "{order:?}");
        latest_content.version = owner.version;
        assert_eq!(
            latest_content, owner,
            "{order:?}：最新授權必須等於 owner 的內容"
        );
        let events: Vec<(String, u32)> = connection
            .prepare(
                "SELECT kind, authorization_version FROM scheduling_events WHERE claim_id = ?1",
            )
            .unwrap()
            .query_map([claim.as_ref()], |r| Ok((r.get(0)?, r.get(1)?)))
            .unwrap()
            .collect::<Result<_, _>>()
            .unwrap();
        let expected_event = match restore_outcome {
            AuthorizationRestoreOutcome::Restored(v) => ("authorization_restored".to_owned(), v),
            _ => ("authorization_restore_skipped".to_owned(), 3),
        };
        assert_eq!(events, vec![expected_event], "{order:?}");
        assert_eq!(
            restore_expired_authorization(&connection, &claim, 2, 42).unwrap(),
            AuthorizationRestoreOutcome::Unchanged,
            "{order:?}"
        );
    }
}
