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
