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

#[test]
fn latest_and_ties_are_order_independent() {
    for reverse in [false, true] {
        let mut a = row("a", Some(65), Some(100));
        a.five_hour_observed_unix = Some(90);
        a.five_hour_reset_unix = Some(180);
        let mut b = row("b", Some(5), Some(100));
        b.five_hour_observed_unix = Some(90);
        b.five_hour_exhausted = true;
        b.five_hour_reset_unix = Some(180);
        b.rate_limited_retry_after_secs = Some(20);
        let mut rows = vec![a, b, row("c", None, Some(100))];
        if reverse {
            rows.reverse();
        }
        share_subscription_quota(&mut rows);
        for item in &rows {
            assert_eq!(item.weekly_remaining_pct, Some(5));
            assert!(item.five_hour_exhausted);
            assert!(!merge_quota_windows(item, &[], 180, 21600).five_hour_exhausted);
            assert_eq!(
                item.rate_limited_retry_after_secs,
                (item.agent_model.model == "b").then_some(20)
            );
        }
        let mut newer = row("new", None, Some(101));
        newer.weekly_reset_unix = None;
        rows.push(newer);
        share_subscription_quota(&mut rows);
        assert!(rows.iter().all(|r| r.weekly_remaining_pct.is_none()));
    }
}

#[test]
fn legacy_observations_expire_and_other_harnesses_stay_separate() {
    for reverse in [false, true] {
        let mut legacy = row("legacy", Some(5), None);
        legacy.observed_unix = Some(100);
        legacy.five_hour_exhausted = true;
        let mut agy = row("agy", Some(80), Some(200));
        agy.agent_model.harness = "agy".into();
        let original = agy.clone();
        let mut rows = vec![legacy, row("other", None, None), agy];
        if reverse {
            rows.reverse();
        }
        share_subscription_quota(&mut rows);
        assert_eq!(
            rows.iter().find(|r| r.agent_model.model == "agy"),
            Some(&original)
        );
        let other = rows
            .iter()
            .find(|r| r.agent_model.model == "other")
            .unwrap();
        assert_eq!(other.weekly_remaining_pct, Some(5));
        assert!(other.five_hour_exhausted);
        assert!(!merge_quota_windows(other, &[], 3700, 21600).five_hour_exhausted);
    }
}
