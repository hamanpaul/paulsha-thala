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

#[test]
fn shared_quota_window_ordering_and_isolation() {
    for reverse in [false, true] {
        for harness in ["claude", "codex"] {
            let mut old = row("old", Some(5), Some(100));
            old.agent_model.harness = harness.into();
            old.weekly_reset_unix = Some(900);
            old.five_hour_exhausted = true;
            old.five_hour_observed_unix = Some(100);
            old.five_hour_reset_unix = Some(500);
            let mut new = row("new", Some(50), Some(200));
            new.agent_model.harness = harness.into();
            new.weekly_reset_unix = Some(300);
            new.five_hour_observed_unix = Some(200);
            new.five_hour_reset_unix = Some(400);
            new.credential_ok = false;
            new.cli_present = false;
            let mut inventory = row("inventory", None, None);
            inventory.agent_model.harness = harness.into();
            inventory.observed_unix = Some(250);
            let mut rows = vec![old, new, inventory];
            if reverse {
                rows.reverse();
            }
            share_subscription_quota(&mut rows);
            for item in &rows {
                assert_eq!(
                    (
                        item.weekly_remaining_pct,
                        item.weekly_reset_unix,
                        item.weekly_observed_unix
                    ),
                    (Some(50), Some(300), Some(200))
                );
                assert_eq!(
                    (
                        item.five_hour_exhausted,
                        item.five_hour_reset_unix,
                        item.five_hour_observed_unix
                    ),
                    (false, Some(400), Some(200))
                );
                assert_eq!(item.credential_ok, item.agent_model.model != "new");
                assert_eq!(item.cli_present, item.agent_model.model != "new");
                assert_eq!(
                    merge_quota_windows(item, &[], 299, 21600).weekly_remaining_pct,
                    Some(50)
                );
                assert_eq!(
                    merge_quota_windows(item, &[], 300, 21600).weekly_remaining_pct,
                    None
                );
            }
        }
        let mut a = row("a", Some(5), Some(100));
        a.weekly_reset_unix = Some(300);
        a.five_hour_observed_unix = Some(110);
        a.five_hour_exhausted = true;
        a.five_hour_reset_unix = Some(200);
        let mut b = row("b", Some(5), Some(100));
        b.weekly_reset_unix = Some(400);
        b.five_hour_observed_unix = Some(110);
        b.five_hour_exhausted = true;
        b.five_hour_reset_unix = Some(250);
        let mut rows = vec![a, b];
        for harness in ["agy", "copilot", "pi", "unknown", "codex"] {
            let mut isolated = row(harness, Some(80), Some(500));
            isolated.agent_model.harness = harness.into();
            rows.push(isolated);
        }
        let mut other_subscription = row("other-subscription", Some(70), Some(500));
        other_subscription.subscription = "another".into();
        rows.push(other_subscription);
        let originals = rows[2..].to_vec();
        if reverse {
            rows.reverse();
        }
        share_subscription_quota(&mut rows);
        for original in originals {
            assert_eq!(
                rows.iter()
                    .find(|r| r.agent_model.model == original.agent_model.model),
                Some(&original)
            );
        }
        for item in rows
            .iter()
            .filter(|r| ["a", "b"].contains(&r.agent_model.model.as_str()))
        {
            assert_eq!(
                (
                    item.weekly_remaining_pct,
                    item.weekly_reset_unix,
                    item.weekly_observed_unix
                ),
                (Some(5), Some(400), Some(100))
            );
            assert_eq!(
                (
                    item.five_hour_exhausted,
                    item.five_hour_reset_unix,
                    item.five_hour_observed_unix
                ),
                (true, Some(250), Some(110))
            );
        }
    }
}

#[test]
fn shared_quota_selects_each_window_independently_for_both_harnesses() {
    for harness in ["claude", "codex"] {
        for reverse in [false, true] {
            let mut newest = row("newest", Some(5), Some(150));
            newest.agent_model.harness = harness.into();
            newest.weekly_reset_unix = Some(300);
            newest.five_hour_observed_unix = Some(100);
            let mut older = row("older", Some(50), Some(100));
            older.agent_model.harness = harness.into();
            older.weekly_reset_unix = Some(400);
            older.five_hour_exhausted = true;
            older.five_hour_observed_unix = Some(160);
            older.five_hour_reset_unix = Some(250);
            let mut inventory = row("inventory", None, None);
            inventory.agent_model.harness = harness.into();
            inventory.observed_unix = Some(200);
            let mut rows = vec![newest, older, inventory];
            if reverse {
                rows.reverse();
            }
            share_subscription_quota(&mut rows);
            for item in rows {
                assert_eq!(
                    (
                        item.weekly_remaining_pct,
                        item.weekly_reset_unix,
                        item.weekly_observed_unix
                    ),
                    (Some(5), Some(300), Some(150))
                );
                assert_eq!(
                    (
                        item.five_hour_exhausted,
                        item.five_hour_reset_unix,
                        item.five_hour_observed_unix
                    ),
                    (true, Some(250), Some(160))
                );
                let before = merge_quota_windows(&item, &[], 249, 21600);
                assert_eq!(before.weekly_remaining_pct, Some(5));
                assert!(before.five_hour_exhausted);
                assert!(!merge_quota_windows(&item, &[], 250, 21600).five_hour_exhausted);
                assert_eq!(
                    merge_quota_windows(&item, &[], 299, 21600).weekly_remaining_pct,
                    Some(5)
                );
                assert_eq!(
                    merge_quota_windows(&item, &[], 300, 21600).weekly_remaining_pct,
                    None
                );
            }
        }
    }
}
