use thala_domain::{
    authorization::AgentModel,
    resource::SubscriptionAvailability,
    snapshot::{SnapshotBody, SnapshotKind},
};
use thala_store::{
    connection::open_in_memory, facts::load_runtime_status, write::insert_snapshot_if_changed,
};

#[test]
fn stored_quota_is_projected_and_expires_without_jobs() {
    let connection = open_in_memory().unwrap();
    let quota = SubscriptionAvailability {
        subscription: "claude".into(),
        agent_model: AgentModel {
            harness: "claude".into(),
            model: "test-model".into(),
        },
        weekly_remaining_pct: Some(63),
        five_hour_exhausted: false,
        rate_limited_retry_after_secs: None,
        credential_ok: true,
        cli_present: true,
        weekly_reset_unix: Some(100_000),
        five_hour_reset_unix: None,
        observed_unix: Some(1000),
        valid_until_unix: None,
        weekly_observed_unix: Some(1000),
        five_hour_observed_unix: None,
    };
    insert_snapshot_if_changed(
        &connection,
        SnapshotKind::Quota,
        SnapshotBody::Quota(quota),
        1000,
    )
    .unwrap();
    let current = load_runtime_status(&connection, 1000).unwrap();
    let quota = current
        .subscription_quotas
        .iter()
        .find(|q| q.subscription == "claude")
        .unwrap();
    assert_eq!(quota.weekly_remaining_pct, Some(63));
    assert_eq!(quota.weekly_observed_unix, Some(1000));
    let expired = load_runtime_status(&connection, 22_600).unwrap();
    let quota = expired
        .subscription_quotas
        .iter()
        .find(|q| q.subscription == "claude")
        .unwrap();
    assert_eq!(quota.weekly_remaining_pct, None);
    assert_eq!(quota.weekly_observed_unix, Some(1000));
}
