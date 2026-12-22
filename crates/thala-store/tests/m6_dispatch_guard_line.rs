mod common;

use common::m3::{dispatch_record, seeded_m3};
use thala_domain::ids::{NonEmptyString, Seq};
use thala_domain::resource::SubscriptionAvailability;
use thala_domain::scheduling::{ProfileNameKind, SchedulingPolicyRecord};
use thala_domain::snapshot::{Snapshot, SnapshotBody, SnapshotKind};
use thala_store::write::{self, DispatchOutcome};
use thala_testkit::builders::builder_model;

fn check(
    guard: Option<u8>,
    remaining: Option<u8>,
    expected: DispatchOutcome,
    activate: bool,
    omit_subscription: bool,
    prior: bool,
) {
    let (conn, facts, budget) = seeded_m3(4);
    let mut policy =
        SchedulingPolicyRecord::parse(include_str!("../../../config/scheduling.json")).unwrap();
    policy.subscriptions.get_mut("codex").unwrap().max_used_pct = guard;
    if omit_subscription {
        policy.subscriptions.remove("codex");
    }
    let mut active_seq = None;
    if activate {
        write::record_scheduling_policy_version(&conn, &policy, 1).unwrap();
        let outcome = write::activate_scheduling_policy(
            &conn,
            &policy.revision,
            ProfileNameKind::Fast,
            None,
            &NonEmptyString::new("測試").unwrap(),
            2,
        )
        .unwrap();
        if let thala_domain::scheduling::SchedulingEventOutcome::Inserted(seq) = outcome {
            active_seq = Some(seq);
        }
    }
    if guard == Some(90) && activate {
        policy.revision = "switch-test".into();
        policy.subscriptions.get_mut("codex").unwrap().max_used_pct = Some(85);
        write::record_scheduling_policy_version(&conn, &policy, 3).unwrap();
        write::activate_scheduling_policy(
            &conn,
            &policy.revision,
            ProfileNameKind::Fast,
            active_seq,
            &NonEmptyString::new("測試切換").unwrap(),
            4,
        )
        .unwrap();
    }
    let now = 1_700_000_000;
    let quota = SubscriptionAvailability {
        subscription: "codex".into(),
        agent_model: builder_model(),
        weekly_remaining_pct: remaining,
        five_hour_exhausted: false,
        rate_limited_retry_after_secs: None,
        credential_ok: true,
        cli_present: true,
        weekly_reset_unix: Some(now + 1_000_000),
        five_hour_reset_unix: None,
        observed_unix: Some(now),
        valid_until_unix: None,
        weekly_observed_unix: Some(now),
        five_hour_observed_unix: None,
    };
    write::insert_snapshot(
        &conn,
        &Snapshot::new(SnapshotKind::Quota, Seq(now), SnapshotBody::Quota(quota)).unwrap(),
    )
    .unwrap();
    if prior {
        let first = dispatch_record(&facts, &budget, "guard-first", 1);
        assert_eq!(
            write::dispatch_job(&conn, &first, 4, now).unwrap(),
            DispatchOutcome::Dispatched
        );
    }
    let record = dispatch_record(&facts, &budget, "guard-boundary", 1);
    let counts = || {
        ["jobs", "budget_ledger", "subscription_reservations"].map(|table| {
            conn.query_row(&format!("SELECT count(*) FROM {table}"), [], |row| {
                row.get::<_, i64>(0)
            })
            .unwrap()
        })
    };
    let before = counts();
    let outcome = write::dispatch_job(&conn, &record, 4, now).unwrap();
    if outcome == DispatchOutcome::CapacityFull {
        assert_eq!(counts(), before);
    }
    assert_eq!(outcome, expected);
}

#[test]
fn guard_boundaries_and_missing_values() {
    check(
        Some(85),
        Some(20),
        DispatchOutcome::CapacityFull,
        true,
        false,
        false,
    );
    check(
        Some(85),
        Some(21),
        DispatchOutcome::Dispatched,
        true,
        false,
        false,
    );
    check(
        None,
        Some(20),
        DispatchOutcome::Dispatched,
        true,
        false,
        false,
    );
    check(
        Some(85),
        None,
        DispatchOutcome::Dispatched,
        true,
        false,
        false,
    );
    check(
        Some(85),
        Some(20),
        DispatchOutcome::Dispatched,
        false,
        false,
        false,
    );
    check(
        Some(85),
        Some(20),
        DispatchOutcome::Dispatched,
        true,
        true,
        false,
    );
    check(
        Some(85),
        Some(25),
        DispatchOutcome::CapacityFull,
        true,
        false,
        true,
    );
    check(
        Some(85),
        Some(26),
        DispatchOutcome::Dispatched,
        true,
        false,
        true,
    );
}

#[test]
fn switched_policy_uses_new_guard() {
    check(
        Some(90),
        Some(20),
        DispatchOutcome::CapacityFull,
        true,
        false,
        false,
    );
}

#[test]
fn corrupt_active_policy_aborts_dispatch_without_writes() {
    let (conn, facts, budget) = seeded_m3(4);
    let policy =
        SchedulingPolicyRecord::parse(include_str!("../../../config/scheduling.json")).unwrap();
    write::record_scheduling_policy_version(&conn, &policy, 1).unwrap();
    write::activate_scheduling_policy(
        &conn,
        &policy.revision,
        ProfileNameKind::Fast,
        None,
        &NonEmptyString::new("測試").unwrap(),
        2,
    )
    .unwrap();
    conn.execute_batch("DROP TRIGGER scheduling_policy_versions_immutable; UPDATE scheduling_policy_versions SET content_json = '{}'").unwrap();
    let counts = || {
        ["jobs", "budget_ledger", "subscription_reservations"].map(|table| {
            conn.query_row(&format!("SELECT count(*) FROM {table}"), [], |row| {
                row.get::<_, i64>(0)
            })
            .unwrap()
        })
    };
    let before = counts();
    let record = dispatch_record(&facts, &budget, "corrupt-policy", 1);
    assert!(write::dispatch_job(&conn, &record, 4, 1_700_000_000).is_err());
    assert_eq!(counts(), before);
}
