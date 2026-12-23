use thala_domain::authorization::AgentModel;
use thala_domain::resource::{
    merge_quota_windows, share_subscription_quota, SubscriptionAvailability,
};

fn row(model: &str, value: Option<u8>, observed: Option<u64>) -> SubscriptionAvailability {
    SubscriptionAvailability {
        subscription: "claude".into(),
        agent_model: AgentModel {
            harness: "claude".into(),
            model: model.into(),
        },
        weekly_remaining_pct: value,
        five_hour_exhausted: false,
        rate_limited_retry_after_secs: None,
        credential_ok: true,
        cli_present: true,
        weekly_reset_unix: Some(200),
        five_hour_reset_unix: None,
        observed_unix: None,
        valid_until_unix: None,
        weekly_observed_unix: observed,
        five_hour_observed_unix: None,
    }
}

#[test]
fn shares_latest_before_expiry_in_either_order() {
    for reverse in [false, true] {
        let mut rows = vec![row("sonnet", Some(5), Some(100)), row("opus", None, None)];
        if reverse {
            rows.reverse();
        }
        share_subscription_quota(&mut rows);
        for row in rows {
            assert_eq!(
                merge_quota_windows(&row, &[], 199, 21600).weekly_remaining_pct,
                Some(5)
            );
            assert_eq!(
                merge_quota_windows(&row, &[], 200, 21600).weekly_remaining_pct,
                None
            );
        }
    }
}
