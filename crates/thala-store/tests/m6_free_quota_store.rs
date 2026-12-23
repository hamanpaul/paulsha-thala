use thala_domain::authorization::AgentModel;
use thala_domain::resource::{
    merge_free_quota_windows, QuotaSourceKind, QuotaWindowKind, QuotaWindowRecord,
    SubscriptionAvailability,
};

#[test]
fn free_quota_preserves_active_rate_limit_and_clears_expired() {
    let previous = SubscriptionAvailability {
        subscription: "copilot".into(),
        agent_model: AgentModel {
            harness: "copilot".into(),
            model: "synthetic".into(),
        },
        weekly_remaining_pct: None,
        five_hour_exhausted: false,
        rate_limited_retry_after_secs: Some(100),
        credential_ok: true,
        cli_present: true,
        weekly_reset_unix: None,
        five_hour_reset_unix: None,
        observed_unix: None,
        valid_until_unix: Some(200),
        weekly_observed_unix: None,
        five_hour_observed_unix: None,
    };
    let windows = [QuotaWindowRecord {
        window: QuotaWindowKind::Weekly,
        used_pct: Some(100),
        resets_at_unix: Some(1000),
        source: QuotaSourceKind::FreeCommand,
        observed_unix: 100,
    }];
    let active = merge_free_quota_windows(&previous, &windows, 100, 600);
    assert_eq!(active.valid_until_unix, Some(200));
    assert_eq!(active.rate_limited_retry_after_secs, Some(100));
    let expired = merge_free_quota_windows(&previous, &windows, 200, 600);
    assert_eq!(expired.valid_until_unix, Some(1000));
    assert_eq!(expired.rate_limited_retry_after_secs, None);
}
