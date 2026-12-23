mod common;

use common::m3::{dispatch_record, seeded_m3};
use thala_domain::ids::Seq;
use thala_domain::resource::SubscriptionAvailability;
use thala_domain::snapshot::{Snapshot, SnapshotBody, SnapshotKind};
use thala_store::write::{self, DispatchOutcome};
use thala_testkit::builders::builder_model;

#[test]
fn other_model_quota_blocks_dispatch_without_writes_until_reset() {
    let (conn, facts, budget) = seeded_m3(4);
    let now = 1_700_000_000;
    let mut other = builder_model();
    other.model = "other-model".into();
    let quota = SubscriptionAvailability {
        subscription: "codex".into(),
        agent_model: other,
        weekly_remaining_pct: Some(5),
        five_hour_exhausted: false,
        rate_limited_retry_after_secs: None,
        credential_ok: true,
        cli_present: true,
        weekly_reset_unix: Some(now + 100),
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
    let counts = || {
        ["jobs", "budget_ledger", "subscription_reservations"].map(|table| {
            conn.query_row(&format!("SELECT count(*) FROM {table}"), [], |row| {
                row.get::<_, i64>(0)
            })
            .unwrap()
        })
    };
    let before = counts();
    let record = dispatch_record(&facts, &budget, "shared-quota", 1);
    assert_eq!(
        write::dispatch_job(&conn, &record, 4, now).unwrap(),
        DispatchOutcome::CapacityFull
    );
    assert_eq!(counts(), before);
    assert_eq!(
        write::dispatch_job(&conn, &record, 4, now + 100).unwrap(),
        DispatchOutcome::Dispatched
    );
}
