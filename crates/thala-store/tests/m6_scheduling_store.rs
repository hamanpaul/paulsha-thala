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
