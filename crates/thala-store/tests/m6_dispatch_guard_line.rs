mod common;

use common::m3::{dispatch_record, seeded_m3};
use thala_domain::ids::{NonEmptyString, Seq};
use thala_domain::resource::SubscriptionAvailability;
use thala_domain::scheduling::{ProfileNameKind, SchedulingPolicyRecord};
use thala_domain::snapshot::{Snapshot, SnapshotBody, SnapshotKind};
use thala_store::write::{self, DispatchOutcome};
use thala_testkit::builders::builder_model;

#[test]
fn active_guard_line_rejects_boundary() {
    let (conn, facts, budget) = seeded_m3(4);
    let mut policy =
        SchedulingPolicyRecord::parse(include_str!("../../../config/scheduling.json")).unwrap();
    policy.subscriptions.get_mut("codex").unwrap().max_used_pct = Some(85);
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
    let now = 1_700_000_000;
    let quota = SubscriptionAvailability {
        subscription: "codex".into(),
        agent_model: builder_model(),
        weekly_remaining_pct: Some(20),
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
    let record = dispatch_record(&facts, &budget, "guard-boundary", 1);
    assert_eq!(
        write::dispatch_job(&conn, &record, 4, now).unwrap(),
        DispatchOutcome::CapacityFull
    );
}
