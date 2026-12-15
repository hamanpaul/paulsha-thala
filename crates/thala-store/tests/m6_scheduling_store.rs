use thala_domain::ids::NonEmptyString;
use thala_domain::scheduling::{ProfileNameKind, SchedulingEventOutcome, SchedulingPolicyRecord};
use thala_store::{connection::open_in_memory, facts, write};

#[test]
fn policy_versions_and_activation_are_idempotent() {
    let conn = open_in_memory().unwrap();
    let policy =
        SchedulingPolicyRecord::parse(include_str!("../../../config/scheduling.json")).unwrap();
    assert!(write::record_scheduling_policy_version(&conn, &policy, 1).unwrap());
    assert!(!write::record_scheduling_policy_version(&conn, &policy, 2).unwrap());
    assert_eq!(
        facts::load_scheduling_policy_version(&conn, &policy.revision)
            .unwrap()
            .unwrap()
            .policy,
        policy
    );
    let reason = NonEmptyString::new("測試").unwrap();
    let first = write::activate_scheduling_policy(
        &conn,
        &policy.revision,
        ProfileNameKind::Fast,
        None,
        &reason,
        3,
    )
    .unwrap();
    assert!(matches!(first, SchedulingEventOutcome::Inserted(_)));
    let duplicate = write::activate_scheduling_policy(
        &conn,
        &policy.revision,
        ProfileNameKind::Fast,
        None,
        &reason,
        4,
    )
    .unwrap();
    assert_eq!(
        duplicate,
        match first {
            SchedulingEventOutcome::Inserted(seq) => SchedulingEventOutcome::Duplicate(seq),
            _ => unreachable!(),
        }
    );
    assert!(facts::witness_check(&conn).unwrap().is_empty());
    assert!(facts::mutation_audit_findings(&conn).unwrap().is_empty());
}

#[test]
fn version_validation_tampering_and_activation_sequence() {
    let conn = open_in_memory().unwrap();
    let a = SchedulingPolicyRecord::parse(include_str!("../../../config/scheduling.json")).unwrap();
    let mut invalid = a.clone();
    invalid.schema_version = 2;
    assert!(write::record_scheduling_policy_version(&conn, &invalid, 1).is_err());
    assert!(facts::load_scheduling_policy_versions(&conn)
        .unwrap()
        .is_empty());
    write::record_scheduling_policy_version(&conn, &a, 1).unwrap();
    let mut changed = a.clone();
    changed
        .subscriptions
        .values_mut()
        .next()
        .unwrap()
        .max_used_pct = Some(1);
    assert!(write::record_scheduling_policy_version(&conn, &changed, 1).is_err());
    let mut b = a.clone();
    b.revision = "另一版本".into();
    write::record_scheduling_policy_version(&conn, &b, 1).unwrap();
    let reason = NonEmptyString::new("測試切換").unwrap();
    let activate = |revision: &str, profile, expected| match write::activate_scheduling_policy(
        &conn, revision, profile, expected, &reason, 2,
    )
    .unwrap()
    {
        SchedulingEventOutcome::Inserted(seq) => seq,
        _ => panic!("應插入"),
    };
    let s1 = activate(&a.revision, ProfileNameKind::Fast, None);
    let s2 = activate(&b.revision, ProfileNameKind::Fast, Some(s1));
    let s3 = activate(&a.revision, ProfileNameKind::Fast, Some(s2));
    let active = facts::load_active_scheduling_policy(&conn)
        .unwrap()
        .unwrap();
    assert_eq!(
        (
            active.version.policy,
            active.profile,
            active.activated_seq,
            active.previous_activated_seq
        ),
        (a.clone(), ProfileNameKind::Fast, s3, Some(s2))
    );
    assert!(write::activate_scheduling_policy(
        &conn,
        &b.revision,
        ProfileNameKind::Stable,
        Some(s1),
        &reason,
        2
    )
    .is_err());
    assert!(write::activate_scheduling_policy(
        &conn,
        "不存在",
        ProfileNameKind::Fast,
        Some(s3),
        &reason,
        2
    )
    .is_err());
    activate(&a.revision, ProfileNameKind::Stable, Some(s3));
    assert!(facts::witness_check(&conn).unwrap().is_empty());
    assert!(facts::mutation_audit_findings(&conn).unwrap().is_empty());
    conn.execute_batch("DROP TRIGGER scheduling_policy_versions_immutable")
        .unwrap();
    conn.execute(
        "UPDATE scheduling_policy_versions SET content_json = ?1 WHERE revision = ?2",
        rusqlite::params![serde_json::to_string(&changed).unwrap(), a.revision],
    )
    .unwrap();
    assert!(matches!(
        facts::load_scheduling_policy_version(&conn, &a.revision),
        Err(thala_store::connection::StoreError::InvalidData(_))
    ));
}

#[test]
fn concurrent_activation_accepts_only_one_expected_sequence() {
    use std::sync::{Arc, Barrier};
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("state.db");
    let conn = thala_store::connection::open_path(&path).unwrap();
    let a = SchedulingPolicyRecord::parse(include_str!("../../../config/scheduling.json")).unwrap();
    let mut b = a.clone();
    b.revision = "第二版".into();
    write::record_scheduling_policy_version(&conn, &a, 1).unwrap();
    write::record_scheduling_policy_version(&conn, &b, 1).unwrap();
    let barrier = Arc::new(Barrier::new(2));
    let threads: Vec<_> = [a.revision, b.revision]
        .into_iter()
        .map(|revision| {
            let path = path.clone();
            let barrier = barrier.clone();
            std::thread::spawn(move || {
                let conn = thala_store::connection::open_path(&path).unwrap();
                barrier.wait();
                write::activate_scheduling_policy(
                    &conn,
                    &revision,
                    ProfileNameKind::Fast,
                    None,
                    &NonEmptyString::new("並行測試").unwrap(),
                    2,
                )
            })
        })
        .collect();
    let outcomes: Vec<_> = threads.into_iter().map(|t| t.join().unwrap()).collect();
    assert_eq!(
        outcomes
            .iter()
            .filter(|v| matches!(v, Ok(SchedulingEventOutcome::Inserted(_))))
            .count(),
        1
    );
    assert_eq!(
        outcomes
            .iter()
            .filter(|v| matches!(v, Err(thala_store::connection::StoreError::InvalidData(_))))
            .count(),
        1
    );
    assert!(facts::witness_check(&conn).unwrap().is_empty());
    assert!(facts::mutation_audit_findings(&conn).unwrap().is_empty());
}

#[test]
fn release_switch_blocks_scheduling_writes() {
    use thala_domain::release::DispatchGateReason;
    let conn = open_in_memory().unwrap();
    let policy =
        SchedulingPolicyRecord::parse(include_str!("../../../config/scheduling.json")).unwrap();
    write::record_scheduling_policy_version(&conn, &policy, 1).unwrap();
    write::set_dispatch_gate(
        &conn,
        DispatchGateReason::ReleaseSwitch,
        "測試",
        "切換中",
        true,
    )
    .unwrap();
    assert!(matches!(
        write::record_scheduling_policy_version(&conn, &policy, 2),
        Err(thala_store::connection::StoreError::ReleaseSwitchInProgress)
    ));
    assert!(matches!(
        write::activate_scheduling_policy(
            &conn,
            &policy.revision,
            ProfileNameKind::Fast,
            None,
            &NonEmptyString::new("測試").unwrap(),
            2
        ),
        Err(thala_store::connection::StoreError::ReleaseSwitchInProgress)
    ));
    let count: i64 = conn
        .query_row("SELECT count(*) FROM scheduling_events", [], |r| r.get(0))
        .unwrap();
    assert_eq!(count, 0);
}
