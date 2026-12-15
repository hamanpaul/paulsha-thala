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
