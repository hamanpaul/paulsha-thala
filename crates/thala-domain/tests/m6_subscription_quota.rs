use thala_domain::projection::subscription_quota_views;

#[test]
fn empty_subscriptions_have_explicit_unknown_fields() {
    let views = subscription_quota_views(&[], 100);
    assert_eq!(views.len(), 4);
    assert_eq!(
        views
            .iter()
            .map(|v| v.subscription.as_str())
            .collect::<Vec<_>>(),
        ["agy", "claude", "codex", "copilot"]
    );
    for view in views {
        let json = serde_json::to_value(view).unwrap();
        let object = json.as_object().unwrap();
        assert_eq!(object.len(), 6);
        for key in [
            "agent_model",
            "weekly_remaining_pct",
            "weekly_reset_unix",
            "weekly_observed_unix",
            "source",
        ] {
            assert!(object[key].is_null());
        }
    }
}

fn availability(harness: &str, model: &str) -> thala_domain::resource::SubscriptionAvailability {
    thala_domain::resource::SubscriptionAvailability {
        subscription: harness.into(),
        agent_model: thala_domain::authorization::AgentModel {
            harness: harness.into(),
            model: model.into(),
        },
        weekly_remaining_pct: None,
        five_hour_exhausted: false,
        rate_limited_retry_after_secs: None,
        credential_ok: true,
        cli_present: true,
        weekly_reset_unix: None,
        five_hour_reset_unix: None,
        observed_unix: None,
        valid_until_unix: None,
        weekly_observed_unix: None,
        five_hour_observed_unix: None,
    }
}

#[test]
fn quota_expiry_and_sources() {
    use thala_domain::resource::{
        merge_quota_windows, QuotaSourceKind, QuotaWindowKind, QuotaWindowRecord,
    };
    let base = availability("claude", "a");
    let window = QuotaWindowRecord {
        window: QuotaWindowKind::Weekly,
        used_pct: Some(37),
        resets_at_unix: Some(100_000),
        source: QuotaSourceKind::RealJobEvent,
        observed_unix: 1000,
    };
    let current = merge_quota_windows(&base, std::slice::from_ref(&window), 1000, 21_600);
    let views = subscription_quota_views(std::slice::from_ref(&current), 1000);
    let quota = views.iter().find(|v| v.subscription == "claude").unwrap();
    assert_eq!(
        (
            quota.weekly_remaining_pct,
            quota.weekly_reset_unix,
            quota.weekly_observed_unix,
            quota.source
        ),
        (
            Some(63),
            Some(100_000),
            Some(1000),
            Some(QuotaSourceKind::RealJobEvent)
        )
    );
    let expired = merge_quota_windows(&current, &[], 22_600, 21_600);
    let quota = subscription_quota_views(&[expired], 22_600)
        .into_iter()
        .find(|v| v.subscription == "claude")
        .unwrap();
    assert_eq!(
        (
            quota.weekly_remaining_pct,
            quota.weekly_reset_unix,
            quota.weekly_observed_unix
        ),
        (None, Some(100_000), Some(1000))
    );
    let mut copilot = availability("copilot", "x");
    copilot.weekly_remaining_pct = Some(0);
    copilot.observed_unix = Some(10);
    let quota = subscription_quota_views(std::slice::from_ref(&copilot), 10)
        .into_iter()
        .find(|v| v.subscription == "copilot")
        .unwrap();
    assert_eq!(
        (quota.weekly_observed_unix, quota.source),
        (Some(10), Some(QuotaSourceKind::FreeCommand))
    );
    copilot.five_hour_observed_unix = Some(10);
    assert_eq!(
        subscription_quota_views(&[copilot], 10)
            .into_iter()
            .find(|v| v.subscription == "copilot")
            .unwrap()
            .weekly_observed_unix,
        None
    );
    let mut agy = availability("agy", "x");
    agy.weekly_remaining_pct = Some(63);
    let quota = subscription_quota_views(&[agy], 10)
        .into_iter()
        .find(|v| v.subscription == "agy")
        .unwrap();
    assert_eq!(quota.source, Some(QuotaSourceKind::RealJobEvent));
}

#[test]
fn models_are_sorted_and_pi_is_excluded() {
    let mut discovery = availability("agy", "a");
    discovery.observed_unix = Some(100);
    let views = subscription_quota_views(
        &[
            availability("codex", "z"),
            availability("pi", "p"),
            availability("codex", "a"),
            discovery,
        ],
        100,
    );
    assert_eq!(
        views
            .iter()
            .map(|v| v.subscription.as_str())
            .collect::<Vec<_>>(),
        ["agy", "claude", "codex", "codex", "copilot"]
    );
    assert_eq!(views[2].agent_model.as_ref().unwrap().model, "a");
    assert_eq!(
        (
            views[0].weekly_remaining_pct,
            views[0].weekly_observed_unix,
            views[0].source
        ),
        (None, None, None)
    );
}

#[test]
fn reset_boundary_and_zero_are_distinct_from_unknown() {
    use thala_domain::resource::{
        merge_quota_windows, QuotaSourceKind, QuotaWindowKind, QuotaWindowRecord,
    };
    let base = availability("codex", "model");
    let window = QuotaWindowRecord {
        window: QuotaWindowKind::Weekly,
        used_pct: Some(95),
        resets_at_unix: Some(2000),
        source: QuotaSourceKind::RealJobEvent,
        observed_unix: 1000,
    };
    for (now, remaining, reset) in [(1999, Some(5), Some(2000)), (2000, None, None)] {
        let merged = merge_quota_windows(&base, std::slice::from_ref(&window), now, 21_600);
        let view = subscription_quota_views(&[merged], now)
            .into_iter()
            .find(|q| q.subscription == "codex")
            .unwrap();
        assert_eq!(
            (view.weekly_remaining_pct, view.weekly_reset_unix),
            (remaining, reset)
        );
    }
    let full = QuotaWindowRecord {
        used_pct: Some(100),
        resets_at_unix: None,
        ..window
    };
    let merged = merge_quota_windows(&base, &[full], 1000, 21_600);
    let view = subscription_quota_views(&[merged], 1000)
        .into_iter()
        .find(|q| q.subscription == "codex")
        .unwrap();
    assert_eq!(view.weekly_remaining_pct, Some(0));
}

#[test]
fn agy_source_is_derived_from_observation_times() {
    use thala_domain::resource::{
        merge_free_quota_windows, merge_quota_windows, QuotaSourceKind, QuotaWindowKind,
        QuotaWindowRecord,
    };
    let record = |window, used, source, observed| QuotaWindowRecord {
        window,
        used_pct: Some(used),
        resets_at_unix: Some(200_000),
        source,
        observed_unix: observed,
    };
    let free = |observed| {
        [
            record(
                QuotaWindowKind::Weekly,
                10,
                QuotaSourceKind::FreeCommand,
                observed,
            ),
            record(
                QuotaWindowKind::FiveHour,
                0,
                QuotaSourceKind::FreeCommand,
                observed,
            ),
        ]
    };
    let source_of = |row: &thala_domain::resource::SubscriptionAvailability, now| {
        subscription_quota_views(std::slice::from_ref(row), now)
            .into_iter()
            .find(|v| v.agent_model.is_some())
            .unwrap()
            .source
    };
    let base = availability("agy", "gemini-4-neon-high");

    // 免費查詢為 FreeCommand，過期後仍是。
    let queried = merge_free_quota_windows(&base, &free(1000), 1000, 21_600);
    assert_eq!(
        source_of(&queried, 1000),
        Some(QuotaSourceKind::FreeCommand)
    );
    assert_eq!(
        source_of(&queried, 900_000),
        Some(QuotaSourceKind::FreeCommand)
    );

    // 只有 job 寫過週視窗。
    let job_week = |observed| {
        record(
            QuotaWindowKind::Weekly,
            100,
            QuotaSourceKind::RealJobEvent,
            observed,
        )
    };
    let only_job = merge_quota_windows(&base, &[job_week(1000)], 1000, 21_600);
    assert_eq!(
        source_of(&only_job, 1000),
        Some(QuotaSourceKind::RealJobEvent)
    );

    // 免費查詢之後 job 回報週用盡。
    let after = merge_quota_windows(&queried, &[job_week(2000)], 2000, 21_600);
    assert_eq!(source_of(&after, 2000), Some(QuotaSourceKind::RealJobEvent));
    // 較舊的免費觀測不改變它。
    let older = merge_free_quota_windows(&after, &free(1500), 2100, 21_600);
    assert_eq!(source_of(&older, 2100), Some(QuotaSourceKind::RealJobEvent));
    // 較新的免費觀測變回 FreeCommand。
    let newer = merge_free_quota_windows(&after, &free(3000), 3000, 21_600);
    assert_eq!(source_of(&newer, 3000), Some(QuotaSourceKind::FreeCommand));

    // 免費查詢之後 job 回報 5 小時用盡：分不出來。
    let five = record(
        QuotaWindowKind::FiveHour,
        100,
        QuotaSourceKind::RealJobEvent,
        2000,
    );
    let five_exhausted = merge_quota_windows(&queried, &[five], 2000, 21_600);
    assert_eq!(source_of(&five_exhausted, 2000), None);

    // 其他 harness 不變。
    let claude = merge_free_quota_windows(&availability("claude", "a"), &free(1000), 1000, 21_600);
    assert_eq!(
        source_of(&claude, 1000),
        Some(QuotaSourceKind::RealJobEvent)
    );
}
